//! Intérprete mínimo de `Design` con la semántica de `design.rs`, solo para probar el front-end.

use crate::bits::Bits;
use crate::design::*;

pub struct Sim {
    d: Design,
    vals: Vec<Bits>,
    mems: Vec<Vec<u64>>,
}

enum Slot {
    Sig(SigId, u32, Bits),
    Mem(MemId, usize, u32, Bits),
}

impl Sim {
    pub fn new(d: Design) -> Self {
        let vals = d.signals.iter().map(|s| s.init.clone()).collect();
        let mems = d.memories.iter().map(|m| m.init.clone()).collect();
        let mut s = Sim { d, vals, mems };
        s.settle();
        // Un reset asíncrono ya activo al arrancar actúa de inmediato.
        s.fire(s.d.processes.iter().map(|_| (true, false)).collect());
        s
    }
    fn id(&self, name: &str) -> SigId {
        self.d.signals.iter().position(|s| s.name == name).unwrap_or_else(|| panic!("no existe la señal {name}"))
    }
    pub fn bits(&self, name: &str) -> Bits {
        self.vals[self.id(name)].clone()
    }
    pub fn get(&self, name: &str) -> u64 {
        self.bits(name).to_u64()
    }
    pub fn mem(&self, name: &str, addr: usize) -> u64 {
        self.mems[self.d.memories.iter().position(|m| m.name == name).unwrap()][addr]
    }
    pub fn set(&mut self, name: &str, v: u64) {
        let id = self.id(name);
        let before = self.edges();
        self.vals[id] = Bits::from_u64(self.d.signals[id].width, v);
        self.settle();
        self.fire(before);
    }
    pub fn clock(&mut self, name: &str) {
        self.set(name, 1);
        self.set(name, 0);
    }

    /// Nivel activo de cada (reloj, reset).
    fn edges(&self) -> Vec<(bool, bool)> {
        let level = |e: &Edge| self.vals[e.sig].bit(e.bit) == e.posedge;
        let of = |p: &Process| match &p.kind {
            ProcessKind::Comb => (false, false),
            ProcessKind::Seq { clock, async_reset } => {
                (level(clock), async_reset.as_ref().is_some_and(|r| level(&r.edge)))
            }
        };
        self.d.processes.iter().map(of).collect()
    }
    fn fire(&mut self, before: Vec<(bool, bool)>) {
        let now = self.edges();
        let d = self.d.clone();
        let mut writes = Vec::new();
        for ((p, b), n) in d.processes.iter().zip(before).zip(now) {
            let ProcessKind::Seq { async_reset, .. } = &p.kind else { continue };
            if !(n.0 && !b.0 || n.1 && !b.1) {
                continue;
            }
            let body = match async_reset {
                Some(r) if n.1 => &*r.body,
                _ => &p.body,
            };
            writes.extend(self.run(body));
        }
        for w in writes {
            self.store(w);
        }
        self.settle();
    }
    /// Ejecuta un proceso sobre una copia local; devuelve todas sus escrituras en orden.
    fn run(&mut self, body: &Stmt) -> Vec<Slot> {
        let saved = self.vals.clone();
        let mut late = Vec::new();
        self.stmt(body, &mut late);
        let local = std::mem::replace(&mut self.vals, saved);
        let changed = local.into_iter().enumerate().filter(|(i, v)| *v != self.vals[*i]);
        let mut out: Vec<Slot> = changed.map(|(i, v)| Slot::Sig(i, 0, v)).collect();
        out.extend(late);
        out
    }
    fn settle(&mut self) {
        let d = self.d.clone();
        for _ in 0..1000 {
            let before = self.vals.clone();
            for a in &d.assigns {
                let v = self.eval(&a.rhs);
                self.assign(&a.lhs, v, None);
            }
            for p in d.processes.iter().filter(|p| matches!(p.kind, ProcessKind::Comb)) {
                for w in self.run(&p.body) {
                    self.store(w);
                }
            }
            if self.vals == before {
                return;
            }
        }
        panic!("el diseño no se estabiliza");
    }
    fn store(&mut self, s: Slot) {
        match s {
            Slot::Sig(sig, lsb, v) => self.vals[sig].write_slice(lsb, &v),
            Slot::Mem(m, a, lsb, v) => {
                if let Some(w) = self.mems[m].get_mut(a) {
                    let mut b = Bits::from_u64(self.d.memories[m].width, *w);
                    b.write_slice(lsb, &v);
                    *w = b.to_u64();
                }
            }
        }
    }
    fn assign(&mut self, l: &LValue, v: Bits, mut late: Option<&mut Vec<Slot>>) {
        let slot = match l {
            LValue::Sig { sig, lsb, .. } => Slot::Sig(*sig, *lsb, v),
            LValue::Dyn { sig, offset, .. } => match self.eval(offset).try_u64() {
                Some(o) if o < 1 << 31 => Slot::Sig(*sig, o as u32, v),
                _ => return,
            },
            LValue::Mem { mem, addr, lsb, .. } => Slot::Mem(*mem, self.eval(addr).to_u64() as usize, *lsb, v),
            LValue::Concat(parts) => {
                let mut lsb = 0;
                for p in parts.iter().rev() {
                    self.assign(p, v.slice(lsb, p.width()), late.as_deref_mut());
                    lsb += p.width();
                }
                return;
            }
        };
        match late {
            Some(q) => q.push(slot),
            None => self.store(slot),
        }
    }
    fn stmt(&mut self, s: &Stmt, late: &mut Vec<Slot>) {
        match s {
            Stmt::Block(v) => v.iter().for_each(|s| self.stmt(s, late)),
            Stmt::Assign { lhs, rhs, blocking, .. } => {
                let v = self.eval(rhs);
                self.assign(lhs, v, (!blocking).then_some(late));
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                if self.eval(cond).bit(0) {
                    self.stmt(then_s, late)
                } else if let Some(e) = else_s {
                    self.stmt(e, late)
                }
            }
            Stmt::Case { subject, arms, default, .. } => {
                let v = self.eval(subject);
                let hit = arms.iter().find(|a| {
                    a.patterns.iter().any(|p| {
                        let diff = v.xor(&self.eval(&p.value));
                        p.mask.as_ref().map_or(diff.clone(), |m| diff.and(m)).is_zero()
                    })
                });
                if let Some(s) = hit.map(|a| &a.body).or(default.as_deref()) {
                    self.stmt(s, late)
                }
            }
        }
    }
    fn eval(&self, e: &Expr) -> Bits {
        use BinaryOp::*;
        match &e.kind {
            ExprKind::Const(b) => b.clone(),
            ExprKind::Signal(s) => self.vals[*s].clone(),
            ExprKind::MemRead { mem, addr } => {
                let a = self.eval(addr).to_u64() as usize;
                Bits::from_u64(e.width, self.mems[*mem].get(a).copied().unwrap_or(0))
            }
            ExprKind::Slice { base, lsb } => self.eval(base).slice(*lsb, e.width),
            ExprKind::DynSlice { base, offset } => match self.eval(offset).try_u64() {
                Some(o) if o < 1 << 31 => self.eval(base).slice(o as u32, e.width),
                _ => Bits::zero(e.width),
            },
            ExprKind::Unary { op, arg } => {
                let a = self.eval(arg);
                match op {
                    UnaryOp::Not => a.not(),
                    UnaryOp::Neg => a.neg(),
                    UnaryOp::RedAnd => Bits::from_bool(a.reduce_and()),
                    UnaryOp::RedOr => Bits::from_bool(a.reduce_or()),
                    UnaryOp::RedXor => Bits::from_bool(a.reduce_xor()),
                }
            }
            ExprKind::Binary { op, a, b } => {
                let (a, b) = (self.eval(a), self.eval(b));
                let n = b.try_u64().unwrap_or(u64::MAX);
                let (u, s) = (a.cmp_unsigned(&b), a.cmp_signed(&b));
                match op {
                    Add => a.add(&b),
                    Sub => a.sub(&b),
                    Mul => a.mul(&b),
                    Div => a.div_rem(&b).0,
                    Rem => a.div_rem(&b).1,
                    DivS => a.div_rem_signed(&b).0,
                    RemS => a.div_rem_signed(&b).1,
                    And => a.and(&b),
                    Or => a.or(&b),
                    Xor => a.xor(&b),
                    Shl => a.shl(n),
                    Shr => a.shr(n),
                    Sshr => a.sshr(n),
                    Eq => Bits::from_bool(u.is_eq()),
                    Ne => Bits::from_bool(u.is_ne()),
                    Lt => Bits::from_bool(u.is_lt()),
                    Le => Bits::from_bool(u.is_le()),
                    Gt => Bits::from_bool(u.is_gt()),
                    Ge => Bits::from_bool(u.is_ge()),
                    LtS => Bits::from_bool(s.is_lt()),
                    LeS => Bits::from_bool(s.is_le()),
                    GtS => Bits::from_bool(s.is_gt()),
                    GeS => Bits::from_bool(s.is_ge()),
                }
            }
            ExprKind::Mux { cond, then_e, else_e } => self.eval(if self.eval(cond).bit(0) { then_e } else { else_e }),
            ExprKind::Concat(v) => {
                let bits: Vec<bool> = v.iter().rev().flat_map(|p| self.eval(p).iter().collect::<Vec<_>>()).collect();
                Bits::from_bits_lsb(&bits)
            }
            ExprKind::Resize { arg, signed } => self.eval(arg).resize(e.width, *signed),
        }
    }
}
