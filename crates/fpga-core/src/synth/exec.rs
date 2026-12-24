//! Ejecución simbólica de expresiones y procesos.
//!
//! El estado de un proceso es un vector plano de literales dividido en *pistas*. Al ejecutar una rama
//! se anota en un diario el valor previo de cada bit modificado: al salir se deshace y solo los bits
//! tocados se mezclan con las demás ramas, sin copiar nunca el entorno completo.

use super::gates::{reversed, Stop};
use super::memregs::Reason;
use super::select::{constant_cube, Class, Switch};
use super::Lowerer;
use crate::design::*;
use crate::error::Loc;
use crate::logic::{Lit, Node};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

/// Recursión máxima (sentencias + expresiones). El front-end ya acota el anidamiento muy por debajo.
pub(super) const MAX_DEPTH: u32 = 700;

/// Señal escrita por el proceso en curso: bits `[lo, lo + len)` y desplazamiento de cada pista.
#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    pub sig: SigId,
    pub lo: u32,
    pub len: u32,
    /// Valor visible por las lecturas del propio proceso.
    pub read: Option<u32>,
    /// Valor de las asignaciones bloqueantes. Parte del valor retenido.
    pub block: Option<u32>,
    /// «Ninguna asignación bloqueante se ha ejecutado» (solo procesos combinacionales o mixtos).
    pub block_unset: Option<u32>,
    /// Valor pendiente de las asignaciones no bloqueantes.
    pub nonblock: Option<u32>,
    pub nonblock_unset: Option<u32>,
}

/// Escritura pendiente en una memoria.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct MemWrite {
    /// Habilitación por bit.
    pub en: Vec<Lit>,
    pub addr: Vec<Lit>,
    pub data: Vec<Lit>,
    /// Hecha con `=`: las lecturas posteriores del proceso ya la ven.
    pub blocking: bool,
}

impl MemWrite {
    fn enabled(&self) -> bool {
        self.en.iter().any(|&e| e != Lit::FALSE)
    }
}

#[derive(Default)]
pub(super) struct Env {
    pub slots: Vec<Slot>,
    /// Índice + 1 en `slots` de cada señal del diseño.
    slot_of: Vec<u32>,
    vals: Vec<Lit>,
    /// Marco de ejecución que ya guardó el valor previo de cada bit.
    stamp: Vec<u32>,
    /// Primer bit de cada pista.
    starts: Vec<bool>,
    journal: Vec<(u32, Lit, u32)>,
    pub mems: BTreeMap<MemId, Rc<MemWrite>>,
    mem_journal: Vec<(MemId, Option<Rc<MemWrite>>)>,
    frame: u32,
    last_frame: u32,
    /// Condición de ejecución del punto actual (solo se mantiene si el proceso escribe memorias).
    path: Option<Lit>,
}

/// Cambios producidos por una rama.
#[derive(Default)]
struct Effects {
    bits: Vec<(u32, Lit)>,
    mems: BTreeMap<MemId, Rc<MemWrite>>,
}

/// Resultado de una ejecución que no altera el entorno.
pub(super) struct Isolated {
    /// Valor final de cada bit `(señal, bit)`.
    pub finals: HashMap<(SigId, u32), Lit>,
    /// Memorias escritas.
    pub memories: Vec<MemId>,
}

#[derive(Clone, Copy)]
struct Frame {
    parent: u32,
    journal: usize,
    mem_journal: usize,
}

impl Env {
    pub fn new(signals: usize) -> Self {
        Env { slot_of: vec![0; signals], ..Default::default() }
    }
    /// Prepara el entorno para otro proceso.
    pub fn reset(&mut self, writes_memory: bool) {
        for s in self.slots.drain(..) {
            self.slot_of[s.sig] = 0;
        }
        self.vals.clear();
        self.stamp.clear();
        self.starts.clear();
        self.journal.clear();
        self.mem_journal.clear();
        self.mems.clear();
        (self.frame, self.last_frame) = (0, 0);
        self.path = writes_memory.then_some(Lit::TRUE);
    }
    pub fn add_slot(&mut self, s: Slot) {
        self.slots.push(s);
        self.slot_of[s.sig] = self.slots.len() as u32;
    }
    pub fn add_track(&mut self, init: impl IntoIterator<Item = Lit>) -> u32 {
        let base = self.vals.len();
        self.vals.extend(init);
        self.stamp.resize(self.vals.len(), 0);
        self.starts.resize(self.vals.len(), false);
        if let Some(s) = self.starts.get_mut(base) {
            *s = true;
        }
        base as u32
    }
    fn slot(&self, sig: SigId) -> Option<Slot> {
        (self.slot_of[sig] as usize).checked_sub(1).map(|i| self.slots[i])
    }
    pub fn get(&self, idx: u32) -> Lit {
        self.vals[idx as usize]
    }
    fn set(&mut self, idx: u32, l: Lit) {
        let i = idx as usize;
        if self.vals[i] != l {
            if self.stamp[i] != self.frame {
                self.journal.push((idx, self.vals[i], self.stamp[i]));
                self.stamp[i] = self.frame;
            }
            self.vals[i] = l;
        }
    }
    fn set_mem(&mut self, mem: MemId, w: MemWrite) {
        let old = self.mems.insert(mem, Rc::new(w));
        self.mem_journal.push((mem, old));
    }
    fn enter(&mut self) -> Frame {
        let f = Frame { parent: self.frame, journal: self.journal.len(), mem_journal: self.mem_journal.len() };
        self.last_frame += 1;
        self.frame = self.last_frame;
        f
    }
    /// Deshace lo hecho desde `enter` y devuelve los cambios.
    fn leave(&mut self, f: Frame) -> Effects {
        let mut e = Effects::default();
        for (idx, old, stamp) in self.journal.drain(f.journal..) {
            let i = idx as usize;
            e.bits.push((idx, self.vals[i]));
            self.vals[i] = old;
            self.stamp[i] = stamp;
        }
        for (mem, old) in self.mem_journal.drain(f.mem_journal..).rev() {
            let now = match old {
                Some(o) => self.mems.insert(mem, o),
                None => self.mems.remove(&mem),
            };
            if let Some(now) = now {
                e.mems.entry(mem).or_insert(now);
            }
        }
        self.frame = f.parent;
        e
    }
}

fn single(v: &[Lit]) -> Lit {
    v.first().copied().unwrap_or(Lit::FALSE)
}

impl Lowerer<'_> {
    // ---- Expresiones ----

    pub(super) fn eval(&mut self, e: &Expr) -> Result<Vec<Lit>, Stop> {
        self.descend()?;
        let mut v = match &e.kind {
            ExprKind::Const(b) => b.iter().map(Lit::constant).collect(),
            ExprKind::Signal(s) => self.read(*s, 0, e.width),
            ExprKind::MemRead { mem, addr } => {
                let a = self.eval(addr)?;
                self.read_written(*mem, a)
            }
            ExprKind::Slice { base, lsb } => self.eval_slice(base, *lsb, e.width)?,
            ExprKind::DynSlice { base, offset } => {
                let b = self.eval(base)?;
                let o = self.eval(offset)?;
                self.g.extract(&b, &o, e.width as usize, Lit::FALSE)
            }
            ExprKind::Unary { op, arg } => {
                let a = self.eval(arg)?;
                self.unary(*op, &a)
            }
            ExprKind::Binary { op, a, b } => {
                let x = self.eval(a)?;
                let y = self.eval(b)?;
                self.binary(*op, x, y)?
            }
            ExprKind::Mux { .. } => self.eval_mux(e)?,
            ExprKind::Concat(parts) => self.eval_concat(parts)?,
            ExprKind::Resize { arg, signed } => {
                let mut a = self.eval(arg)?;
                let fill = if *signed { a.last().copied().unwrap_or(Lit::FALSE) } else { Lit::FALSE };
                a.resize(e.width as usize, fill);
                a
            }
        };
        v.resize(e.width as usize, Lit::FALSE);
        self.g.charge(v.len() / 4 + 1);
        self.depth -= 1;
        self.g.check()?;
        Ok(v)
    }
    fn descend(&mut self) -> Result<(), Stop> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Stop::TooDeep);
        }
        Ok(())
    }
    fn eval_slice(&mut self, base: &Expr, lsb: u32, w: u32) -> Result<Vec<Lit>, Stop> {
        if let ExprKind::Signal(s) = base.kind {
            return Ok(self.read(s, lsb, w));
        }
        let v = self.eval(base)?;
        Ok(v.into_iter().skip(lsb as usize).take(w as usize).collect())
    }
    fn eval_concat(&mut self, parts: &[Expr]) -> Result<Vec<Lit>, Stop> {
        let mut out = Vec::new();
        for p in parts.iter().rev() {
            out.extend(self.eval(p)?);
        }
        Ok(out)
    }
    /// Una cadena `c0 ? a : c1 ? b : …` se trata como un único selector.
    fn eval_mux(&mut self, e: &Expr) -> Result<Vec<Lit>, Stop> {
        let (mut conds, mut vals) = (Vec::new(), Vec::new());
        let mut cur = e;
        let last = loop {
            let ExprKind::Mux { cond, then_e, else_e } = &cur.kind else { break self.eval(cur)? };
            let c = single(&self.eval(cond)?);
            match c.const_value() {
                Some(true) => break self.eval(then_e)?,
                Some(false) => {}
                None => {
                    vals.push(self.eval(then_e)?);
                    conds.push(c);
                }
            }
            cur = else_e;
        };
        if conds.is_empty() {
            return Ok(last);
        }
        let n = conds.len();
        let sw = Switch::from_conds(&mut self.g, conds);
        let mut classes: Vec<Class> = Vec::with_capacity(n + 1);
        for (i, val) in vals.into_iter().enumerate().filter(|(i, _)| sw.reachable(*i)) {
            classes.push(Class { arms: vec![i as u32], rest: false, val });
        }
        if sw.reachable(n) {
            classes.push(Class { arms: Vec::new(), rest: true, val: last });
        }
        Ok(self.g.select(&sw, classes))
    }
    fn unary(&mut self, op: UnaryOp, a: &[Lit]) -> Vec<Lit> {
        match op {
            UnaryOp::Not => a.iter().map(|&l| !l).collect(),
            UnaryOp::Neg => self.g.sub(&vec![Lit::FALSE; a.len()], a),
            UnaryOp::RedAnd => vec![self.g.and_many(a)],
            UnaryOp::RedOr => vec![self.g.or_many(a)],
            UnaryOp::RedXor => vec![self.g.xor_many(a)],
        }
    }
    fn binary(&mut self, op: BinaryOp, a: Vec<Lit>, b: Vec<Lit>) -> Result<Vec<Lit>, Stop> {
        use BinaryOp::*;
        let g = &mut self.g;
        let zip = |f: &mut dyn FnMut(Lit, Lit) -> Lit| a.iter().zip(&b).map(|(&x, &y)| f(x, y)).collect();
        let bit = |l: Lit| vec![l];
        Ok(match op {
            Add => g.add(&a, &b, Lit::FALSE),
            Sub => g.sub(&a, &b),
            Mul => g.mul(&a, &b)?,
            Div | DivS => g.divide(&a, &b, op == DivS)?.0,
            Rem | RemS => g.divide(&a, &b, op == RemS)?.1,
            And => zip(&mut |x, y| g.and(x, y)),
            Or if a.len() == 1 => bit(g.or_cond(single(&a), single(&b))),
            Or => zip(&mut |x, y| g.or(x, y)),
            Xor => zip(&mut |x, y| g.xor(x, y)),
            Shl => g.shift_op(reversed(&a), &b, Lit::FALSE, true),
            Shr => g.shift_op(a, &b, Lit::FALSE, false),
            Sshr => {
                let sign = a.last().copied().unwrap_or(Lit::FALSE);
                g.shift_op(a, &b, sign, false)
            }
            Eq => bit(g.equal(&a, &b)),
            Ne => bit(!g.equal(&a, &b)),
            Lt => bit(g.less(&a, &b, false)),
            Ge => bit(!g.less(&a, &b, false)),
            Gt => bit(g.less(&b, &a, false)),
            Le => bit(!g.less(&b, &a, false)),
            LtS => bit(g.less(&a, &b, true)),
            GeS => bit(!g.less(&a, &b, true)),
            GtS => bit(g.less(&b, &a, true)),
            LeS => bit(!g.less(&b, &a, true)),
        })
    }

    // ---- Lecturas ----

    /// Bits `[lsb +: w]` de una señal vistos por el proceso en curso.
    fn read(&mut self, sig: SigId, lsb: u32, w: u32) -> Vec<Lit> {
        let end = (lsb.saturating_add(w)).min(self.d.signals[sig].width);
        if let Some(Slot { lo, len, read: Some(t), .. }) = self.env.slot(sig) {
            let local = |i: u32| if i >= lo && i < lo + len { self.env.get(t + i - lo) } else { self.sig_lit(sig, i) };
            return (lsb..end).map(local).collect();
        }
        let v: Vec<Lit> = (lsb..end).map(|i| self.sig_lit(sig, i)).collect();
        self.named_operation(sig, &v).unwrap_or(v)
    }
    /// Atraviesa los cables de `wire [31:0] s = a + b;` o `wire es_add = op == ADD;` para que `select`
    /// reconozca la operación. Una suma con más de un lector no se toca: seguirá existiendo aparte.
    fn named_operation(&self, sig: SigId, v: &[Lit]) -> Option<Vec<Lit>> {
        let driver = |l: &Lit| match self.g.net.node(l.node()) {
            Node::Wire(Some(d)) => Some(d.xor_inv(l.inverted())),
            _ => None,
        };
        let shareable = self.uses[sig] == 1;
        if v.len() > 1 && !shareable {
            return None;
        }
        let d: Vec<Lit> = v.iter().map(driver).collect::<Option<_>>()?;
        let known = match d[..] {
            [l] => self.g.eq_const(l).is_some() || shareable && self.g.cmp_of(l).is_some(),
            _ => self.g.find_op(&d).is_some(),
        };
        known.then_some(d)
    }

    // ---- Sentencias ----

    pub(super) fn exec(&mut self, s: &Stmt) -> Result<(), Stop> {
        self.descend()?;
        match s {
            Stmt::Block(v) => {
                for s in v {
                    self.exec(s)?;
                }
            }
            Stmt::Assign { lhs, rhs, blocking, loc } => self.exec_assign(lhs, rhs, *blocking, *loc)?,
            Stmt::If { .. } => self.exec_if(s)?,
            Stmt::Case { subject, arms, default, loc } => self.exec_case(subject, arms, default.as_deref(), *loc)?,
        }
        self.depth -= 1;
        Ok(())
    }

    fn exec_assign(&mut self, lhs: &LValue, rhs: &Expr, blocking: bool, loc: Loc) -> Result<(), Stop> {
        self.loc = loc;
        let v = self.eval(rhs)?;
        // Primero se evalúan todos los índices y después se escribe.
        let mut writes = Vec::new();
        let mut stack = vec![lhs];
        let mut at = 0usize;
        while let Some(l) = stack.pop() {
            let w = l.width() as usize;
            let part = |v: &[Lit]| v.iter().copied().skip(at).chain(std::iter::repeat(Lit::FALSE)).take(w).collect();
            match l {
                LValue::Concat(parts) => {
                    stack.extend(parts);
                    continue;
                }
                LValue::Sig { sig, lsb, .. } => writes.push((l, vec![], *sig, *lsb, part(&v))),
                LValue::Dyn { sig, offset, .. } => writes.push((l, self.eval(offset)?, *sig, 0, part(&v))),
                LValue::Mem { mem, addr, lsb, .. } => writes.push((l, self.eval(addr)?, *mem, *lsb, part(&v))),
            }
            at += w;
        }
        for (l, index, id, lsb, v) in writes {
            let v: Vec<Lit> = v;
            match l {
                LValue::Sig { .. } => {
                    for (i, &x) in v.iter().enumerate() {
                        self.write_bit(id, lsb + i as u32, Lit::TRUE, x, blocking);
                    }
                }
                LValue::Dyn { .. } if !v.is_empty() => {
                    let (mask, data) = self.g.scatter(&index, &v, self.d.signals[id].width as usize);
                    for (i, (&m, &x)) in mask.iter().zip(&data).enumerate() {
                        if m != Lit::FALSE {
                            self.write_bit(id, i as u32, m, x, blocking);
                        }
                    }
                }
                LValue::Mem { .. } => self.write_memory(id, index, lsb as usize, &v, blocking),
                _ => {}
            }
            self.g.charge(v.len() / 4 + 1);
        }
        self.g.check()
    }
    fn write_bit(&mut self, sig: SigId, bit: u32, en: Lit, v: Lit, blocking: bool) {
        let Some(s) = self.env.slot(sig) else { return };
        let Some(i) = bit.checked_sub(s.lo).filter(|&i| i < s.len) else { return };
        let (value, unset) = if blocking { (s.block, s.block_unset) } else { (s.nonblock, s.nonblock_unset) };
        let read = s.read.filter(|_| blocking && s.read != s.block);
        for t in value.into_iter().chain(read) {
            let old = self.env.get(t + i);
            let new = self.g.mux(en, v, old);
            self.env.set(t + i, new);
        }
        if let Some(t) = unset {
            let old = self.env.get(t + i);
            let new = self.g.and(!en, old);
            self.env.set(t + i, new);
        }
    }
    /// Lectura de una palabra tal como la ve el proceso: si acaba de escribirla con `=`, un multiplexor
    /// adelanta el dato nuevo, que la memoria no tendrá hasta el flanco.
    fn read_written(&mut self, mem: MemId, addr: Vec<Lit>) -> Vec<Lit> {
        let old = self.read_memory(mem, addr.clone());
        let Some(w) = self.env.mems.get(&mem).filter(|w| w.blocking && w.enabled()).cloned() else { return old };
        let depth = self.d.memories[mem].depth;
        let mut hit = self.g.equal(&addr, &w.addr);
        if !depth.is_power_of_two() {
            // Fuera de la memoria no se escribe nada y se lee 0.
            let end: Vec<Lit> = (0..addr.len()).map(|i| Lit::constant(depth >> i & 1 == 1)).collect();
            let inside = self.g.less(&addr, &end, false);
            hit = self.g.and(hit, inside);
        }
        let forward = |(old, (&en, &new)): (Lit, (&Lit, &Lit))| {
            let take = self.g.and(hit, en);
            self.g.mux(take, new, old)
        };
        old.into_iter().zip(w.en.iter().zip(&w.data)).map(forward).collect()
    }
    fn write_memory(&mut self, mem: MemId, addr: Vec<Lit>, lsb: usize, v: &[Lit], blocking: bool) {
        let w = self.d.memories[mem].width as usize;
        let prev = self.env.mems.get(&mem).filter(|p| p.enabled()).cloned();
        let mut new = MemWrite { en: vec![Lit::FALSE; w], data: vec![Lit::FALSE; w], addr, blocking };
        if let Some(p) = prev {
            if p.addr == new.addr {
                new = (*p).clone();
            } else {
                let any = self.g.or_many(&p.en);
                let both = self.g.and(any, self.env.path.unwrap_or(Lit::TRUE));
                if !self.g.is_unsat(both) {
                    self.unmappable.entry(mem).or_insert((Reason::ManyWrites, self.loc));
                    return;
                }
            }
        }
        for (i, &x) in v.iter().enumerate().take_while(|(i, _)| lsb + i < w) {
            new.en[lsb + i] = Lit::TRUE;
            new.data[lsb + i] = x;
        }
        self.env.set_mem(mem, new);
    }
    /// `if … else if … else` se aplana en un único selector con prioridad.
    fn exec_if(&mut self, s: &Stmt) -> Result<(), Stop> {
        let (mut conds, mut bodies) = (Vec::new(), Vec::new());
        let mut cur = Some(s);
        let mut last = None;
        while let Some(s) = cur {
            match s {
                Stmt::Block(v) if v.len() == 1 => cur = v.first(),
                Stmt::If { cond, then_s, else_s, loc } => {
                    self.loc = *loc;
                    let c = single(&self.eval(cond)?);
                    cur = else_s.as_deref();
                    match c.const_value() {
                        Some(true) => {
                            last = Some(&**then_s);
                            break;
                        }
                        Some(false) => {}
                        None => {
                            conds.push(c);
                            bodies.push(Some(&**then_s));
                        }
                    }
                }
                other => {
                    last = Some(other);
                    break;
                }
            }
        }
        if conds.is_empty() {
            return last.map_or(Ok(()), |s| self.exec(s));
        }
        let sw = Switch::from_conds(&mut self.g, conds);
        bodies.push(last);
        self.exec_arms(&sw, &bodies)
    }

    fn exec_case(&mut self, subject: &Expr, arms: &[CaseArm], default: Option<&Stmt>, loc: Loc) -> Result<(), Stop> {
        self.loc = loc;
        let subj = self.eval(subject)?;
        let mut cubes = (subj.len() <= 64).then_some(Vec::new());
        let mut conds = Vec::new();
        let mut patterns = Vec::new();
        for (i, a) in arms.iter().enumerate() {
            for p in &a.patterns {
                let v = self.eval(&p.value)?;
                if let Some(c) = &mut cubes {
                    match constant_cube(i, &v, p.mask.as_ref().map(|m| m.to_u64())) {
                        Some(cube) => c.push(cube),
                        None => cubes = None,
                    }
                }
                patterns.push((i, v, p.mask.as_ref()));
            }
        }
        let sw = if let Some(cubes) = cubes {
            Switch::from_cubes(&mut self.g, &subj, &cubes, arms.len())
        } else {
            conds.resize(arms.len(), Lit::FALSE);
            for (i, v, mask) in patterns {
                let (x, y): (Vec<Lit>, Vec<Lit>) = subj
                    .iter()
                    .zip(&v)
                    .enumerate()
                    .filter(|(b, _)| mask.is_none_or(|m| m.bit(*b as u32)))
                    .map(|(_, (&x, &y))| (x, y))
                    .unzip();
                let m = self.g.equal(&x, &y);
                conds[i] = self.g.or_cond(conds[i], m);
                self.g.check()?;
            }
            Switch::from_conds(&mut self.g, conds)
        };
        let bodies: Vec<Option<&Stmt>> = arms.iter().map(|a| Some(&a.body)).chain([default]).collect();
        self.exec_arms(&sw, &bodies)
    }

    /// Ejecuta cada rama alcanzable y mezcla sus efectos. `bodies` incluye al final la rama por defecto.
    fn exec_arms(&mut self, sw: &Switch, bodies: &[Option<&Stmt>]) -> Result<(), Stop> {
        let reachable = (0..bodies.len()).filter(|&i| sw.reachable(i)).count();
        let path = self.env.path;
        let mut bits: Vec<(u32, u32, Lit)> = Vec::new();
        let mut mems: BTreeMap<MemId, Vec<(u32, Rc<MemWrite>)>> = BTreeMap::new();
        for (i, body) in bodies.iter().enumerate().filter(|(i, _)| sw.reachable(*i)) {
            let Some(body) = body else { continue };
            if let Some(p) = path {
                self.env.path = Some(self.g.and(p, sw.sels[i]));
            }
            let f = self.env.enter();
            self.exec(body)?;
            let e = self.env.leave(f);
            bits.extend(e.bits.into_iter().map(|(idx, l)| (idx, i as u32, l)));
            for (m, w) in e.mems {
                mems.entry(m).or_default().push((i as u32, w));
            }
        }
        self.env.path = path;
        self.g.charge(bits.len() + bodies.len());
        bits.sort_unstable_by_key(|&(idx, arm, _)| (idx, arm));
        let mut start = 0;
        while start < bits.len() {
            // Tramo de bits contiguos de una misma pista.
            let mut end = start + 1;
            while end < bits.len() {
                let (prev, next) = (bits[end - 1].0, bits[end].0);
                if next > prev + 1 || (next != prev && self.env.starts[next as usize]) {
                    break;
                }
                end += 1;
            }
            self.merge_run(sw, reachable, &bits[start..end])?;
            start = end;
        }
        for (m, legs) in mems {
            self.merge_memory(sw, reachable, m, &legs);
        }
        self.g.check()
    }
    /// Mezcla un tramo `(bit, rama, valor)` ordenado; las ramas ausentes conservan el valor previo.
    fn merge_run(&mut self, sw: &Switch, reachable: usize, run: &[(u32, u32, Lit)]) -> Result<(), Stop> {
        let (Some(first), Some(last)) = (run.first(), run.last()) else { return Ok(()) };
        let (lo, hi) = (first.0, last.0 + 1);
        let base: Vec<Lit> = (lo..hi).map(|i| self.env.get(i)).collect();
        let mut arms: Vec<u32> = run.iter().map(|r| r.1).collect();
        arms.sort_unstable();
        arms.dedup();
        self.g.charge(arms.len() * base.len() / 4);
        self.g.check()?;
        let mut classes: Vec<Class> =
            arms.iter().map(|&a| Class { arms: vec![a], rest: false, val: base.clone() }).collect();
        for &(idx, arm, l) in run {
            if let Ok(p) = arms.binary_search(&arm) {
                classes[p].val[(idx - lo) as usize] = l;
            }
        }
        if arms.len() < reachable {
            classes.push(Class { arms: Vec::new(), rest: true, val: base });
        }
        let merged = self.g.select(sw, classes);
        for (idx, l) in (lo..hi).zip(merged) {
            self.env.set(idx, l);
        }
        Ok(())
    }
    /// Mezcla escrituras en memoria. Dirección y dato son indiferentes en las ramas que no escriben.
    fn merge_memory(&mut self, sw: &Switch, reachable: usize, mem: MemId, legs: &[(u32, Rc<MemWrite>)]) {
        let w = self.d.memories[mem].width as usize;
        let base = self.env.mems.get(&mem).cloned();
        let mut all: Vec<(Vec<u32>, bool, Rc<MemWrite>)> =
            legs.iter().map(|(a, w)| (vec![*a], false, w.clone())).collect();
        if legs.len() < reachable {
            let idle = MemWrite { en: vec![Lit::FALSE; w], addr: Vec::new(), data: Vec::new(), blocking: false };
            all.push((Vec::new(), true, base.unwrap_or_else(|| Rc::new(idle))));
        }
        let class = |(arms, rest, _): &(Vec<u32>, bool, Rc<MemWrite>), val: Vec<Lit>| Class {
            arms: arms.clone(),
            rest: *rest,
            val,
        };
        let en = self.g.select(sw, all.iter().map(|l| class(l, l.2.en.clone())).collect());
        all.retain(|l| l.2.enabled());
        let addr = self.g.select(sw, all.iter().map(|l| class(l, l.2.addr.clone())).collect());
        // Un bit de dato no habilitado toma el valor de otra rama que sí lo escriba.
        let used: Vec<Option<Lit>> =
            (0..w).map(|b| all.iter().find(|l| l.2.en[b] != Lit::FALSE).map(|l| l.2.data[b])).collect();
        let fill = |m: &MemWrite| -> Vec<Lit> {
            (0..w).map(|b| if m.en[b] == Lit::FALSE { used[b].unwrap_or(Lit::FALSE) } else { m.data[b] }).collect()
        };
        let data = self.g.select(sw, all.iter().map(|l| class(l, fill(&l.2))).collect());
        if !all.is_empty() {
            let blocking = all.iter().any(|l| l.2.blocking);
            self.env.set_mem(mem, MemWrite { en, addr, data, blocking });
        }
    }

    /// Ejecuta `s` y devuelve el valor final de cada bit propio, dejando el entorno como estaba.
    pub(super) fn exec_isolated(&mut self, s: &Stmt) -> Result<Isolated, Stop> {
        let f = self.env.enter();
        self.exec(s)?;
        let mut out = HashMap::new();
        for s in self.env.slots.clone() {
            for i in 0..s.len {
                let (v, _) = self.final_value(&s, i);
                out.insert((s.sig, s.lo + i), v);
            }
        }
        let e = self.env.leave(f);
        Ok(Isolated { finals: out, memories: e.mems.into_keys().collect() })
    }
    /// Valor consolidado del bit `i` de la ranura y condición de «no asignado en ningún camino».
    pub(super) fn final_value(&mut self, s: &Slot, i: u32) -> (Lit, Lit) {
        let get = |t: Option<u32>| t.map(|t| self.env.get(t + i));
        let (b, bu) = (get(s.block), get(s.block_unset));
        let (n, nu) = (get(s.nonblock), get(s.nonblock_unset));
        match (b, n) {
            (Some(b), Some(n)) => {
                let nu = nu.unwrap_or(Lit::FALSE);
                (self.g.mux(nu, b, n), self.g.and(nu, bu.unwrap_or(Lit::TRUE)))
            }
            (Some(b), None) => (b, bu.unwrap_or(Lit::FALSE)),
            (None, Some(n)) => (n, nu.unwrap_or(Lit::FALSE)),
            (None, None) => (Lit::FALSE, Lit::FALSE),
        }
    }
}
