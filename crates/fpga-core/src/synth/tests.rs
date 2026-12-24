//! Pruebas de equivalencia entre un intérprete de referencia de `Design` (escrito directamente a partir
//! de la semántica documentada) y la netlist producida.

use super::*;
use crate::bits::Bits;
use BinaryOp::*;

// ---- Construcción de diseños ----

const CLK: SigId = 0;

fn c(w: u32, v: u64) -> Expr {
    Expr::constant(Bits::from_u64(w, v))
}
fn at(sig: SigId, lsb: u32, width: u32) -> LValue {
    LValue::Sig { sig, lsb, width }
}
fn set(lhs: LValue, rhs: Expr, blocking: bool) -> Stmt {
    assert_eq!(lhs.width(), rhs.width);
    Stmt::Assign { lhs, rhs, blocking, loc: Loc::new(20, 5) }
}
fn when(cond: Expr, then_s: Stmt, else_s: Option<Stmt>) -> Stmt {
    Stmt::If { cond, then_s: Box::new(then_s), else_s: else_s.map(Box::new), loc: Loc::new(21, 5) }
}
fn case(subject: Expr, arms: Vec<(Expr, Stmt)>, default: Option<Stmt>) -> Stmt {
    let arms = arms
        .into_iter()
        .map(|(value, body)| CaseArm { patterns: vec![CasePattern { value, mask: None }], body })
        .collect();
    Stmt::Case { subject, arms, default: default.map(Box::new), loc: Loc::new(22, 5) }
}

#[derive(Default)]
struct B(Design);

impl B {
    /// Con el reloj `clk` como señal 0.
    fn new() -> Self {
        let mut b = B(Design { top: "t".into(), ..Default::default() });
        b.input("clk", 1);
        b
    }
    fn sig(&mut self, name: &str, width: u32, is_reg: bool) -> SigId {
        let line = self.0.signals.len() as u32 + 1;
        let (init, loc) = (Bits::zero(width), Loc::new(line, 1));
        self.0.signals.push(Signal { name: name.into(), width, lsb: 0, is_reg, init, loc });
        self.0.signals.len() - 1
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let signal = self.sig(name, width, false);
        self.0.ports.push(DesignPort { name: name.into(), dir: PortDir::Input, signal });
        signal
    }
    fn output(&mut self, name: &str, width: u32) -> SigId {
        let signal = self.sig(name, width, true);
        self.0.ports.push(DesignPort { name: name.into(), dir: PortDir::Output, signal });
        signal
    }
    fn mem(&mut self, name: &str, width: u32, depth: u32) -> MemId {
        let init = vec![0; depth as usize];
        self.0.memories.push(Memory { name: name.into(), width, depth, init, loc: Loc::new(9, 1) });
        self.0.memories.len() - 1
    }
    fn e(&self, s: SigId) -> Expr {
        Expr::signal(s, self.0.signals[s].width)
    }
    fn all(&self, s: SigId) -> LValue {
        at(s, 0, self.0.signals[s].width)
    }
    fn assign(&mut self, lhs: LValue, rhs: Expr) {
        let loc = Loc::new(self.0.assigns.len() as u32 + 100, 1);
        self.0.assigns.push(Assign { lhs, rhs, loc });
    }
    fn comb(&mut self, body: Stmt) {
        self.0.processes.push(Process { kind: ProcessKind::Comb, body, loc: Loc::new(50, 1) });
    }
    fn seq_reset(&mut self, async_reset: Option<AsyncReset>, body: Stmt) {
        let kind = ProcessKind::Seq { clock: Edge { sig: CLK, bit: 0, posedge: true }, async_reset };
        self.0.processes.push(Process { kind, body, loc: Loc::new(60, 1) });
    }
    fn seq(&mut self, body: Stmt) {
        self.seq_reset(None, body);
    }
    fn synth(&self) -> SynthOutput {
        self.goal(Goal::Speed)
    }
    fn goal(&self, goal: Goal) -> SynthOutput {
        let out = synthesize(&self.0, goal).unwrap_or_else(|e| panic!("{e:?}"));
        out.netlist.topo_order().unwrap();
        out
    }
    fn error(&self) -> Diagnostic {
        synthesize(&self.0, Goal::Speed).expect_err("debe fallar").remove(0)
    }
}

fn codes(o: &SynthOutput) -> Vec<&str> {
    o.diagnostics.iter().map(|d| d.code.as_str()).collect()
}

// ---- Intérprete de referencia ----

#[derive(Clone)]
struct RefSim<'a> {
    d: &'a Design,
    sig: Vec<Bits>,
    mem: Vec<Vec<u64>>,
}

/// Escritura: destino (señal o memoria), máscara y dato.
enum Write {
    Sig(SigId, u64, Bits),
    Mem(MemId, usize, u32, Bits),
}

impl<'a> RefSim<'a> {
    fn new(d: &'a Design) -> Self {
        let mut s = RefSim {
            d,
            sig: d.signals.iter().map(|s| s.init.clone()).collect(),
            mem: d.memories.iter().map(|m| m.init.clone()).collect(),
        };
        s.settle();
        s
    }
    fn eval(&self, sig: &[Bits], e: &Expr) -> Bits {
        let ev = |e: &Expr| self.eval(sig, e);
        let r = match &e.kind {
            ExprKind::Const(b) => b.clone(),
            ExprKind::Signal(s) => sig[*s].clone(),
            ExprKind::MemRead { mem, addr } => {
                let w = self.mem[*mem].get(ev(addr).to_u64() as usize).copied().unwrap_or(0);
                Bits::from_u64(e.width, w)
            }
            ExprKind::Slice { base, lsb } => ev(base).slice(*lsb, e.width),
            ExprKind::DynSlice { base, offset } => match ev(offset).try_u64() {
                Some(o) if o < base.width as u64 => ev(base).slice(o as u32, e.width),
                _ => Bits::zero(e.width),
            },
            ExprKind::Unary { op, arg } => {
                let a = ev(arg);
                match op {
                    UnaryOp::Not => a.not(),
                    UnaryOp::Neg => a.neg(),
                    UnaryOp::RedAnd => Bits::from_bool(a.reduce_and()),
                    UnaryOp::RedOr => Bits::from_bool(a.reduce_or()),
                    UnaryOp::RedXor => Bits::from_bool(a.reduce_xor()),
                }
            }
            ExprKind::Binary { op, a, b } => {
                let (a, b) = (ev(a), ev(b));
                let n = b.try_u64().unwrap_or(u64::MAX);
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
                    Eq => Bits::from_bool(a == b),
                    Ne => Bits::from_bool(a != b),
                    Lt => Bits::from_bool(a.cmp_unsigned(&b).is_lt()),
                    Le => Bits::from_bool(a.cmp_unsigned(&b).is_le()),
                    Gt => Bits::from_bool(a.cmp_unsigned(&b).is_gt()),
                    Ge => Bits::from_bool(a.cmp_unsigned(&b).is_ge()),
                    LtS => Bits::from_bool(a.cmp_signed(&b).is_lt()),
                    LeS => Bits::from_bool(a.cmp_signed(&b).is_le()),
                    GtS => Bits::from_bool(a.cmp_signed(&b).is_gt()),
                    GeS => Bits::from_bool(a.cmp_signed(&b).is_ge()),
                }
            }
            ExprKind::Mux { cond, then_e, else_e } => ev(if ev(cond).is_zero() { else_e } else { then_e }),
            ExprKind::Concat(v) => v.iter().map(ev).reduce(|hi, lo| Bits::concat(&hi, &lo)).unwrap(),
            ExprKind::Resize { arg, signed } => ev(arg).resize(e.width, *signed),
        };
        assert_eq!(r.width(), e.width, "{e:?}");
        r
    }
    fn store(&self, sig: &[Bits], lhs: &LValue, v: &Bits, out: &mut Vec<Write>) {
        match lhs {
            LValue::Sig { sig, lsb, .. } => out.push(Write::Sig(*sig, *lsb as u64, v.clone())),
            LValue::Dyn { sig: s, offset, .. } => {
                out.push(Write::Sig(*s, self.eval(sig, offset).try_u64().unwrap_or(u64::MAX), v.clone()))
            }
            LValue::Mem { mem, addr, lsb, .. } => {
                out.push(Write::Mem(*mem, self.eval(sig, addr).to_u64() as usize, *lsb, v.clone()))
            }
            LValue::Concat(parts) => {
                let mut lo = 0;
                for p in parts.iter().rev() {
                    self.store(sig, p, &v.slice(lo, p.width()), out);
                    lo += p.width();
                }
            }
        }
    }
    fn apply(&mut self, w: &Write) {
        match w {
            Write::Sig(s, lsb, v) => {
                let width = self.sig[*s].width() as u64;
                for i in (0..v.width()).filter(|&i| lsb.saturating_add(i as u64) < width) {
                    self.sig[*s].set_bit(*lsb as u32 + i, v.bit(i));
                }
            }
            Write::Mem(m, a, lsb, v) => {
                let width = self.d.memories[*m].width;
                if let Some(word) = self.mem[*m].get_mut(*a) {
                    let mut b = Bits::from_u64(width, *word);
                    b.write_slice(*lsb, v);
                    *word = b.to_u64();
                }
            }
        }
    }
    /// Se ejecuta sobre una copia del estado: la visión del proceso. `done`: escrituras bloqueantes, que
    /// solo esa copia ve. `late`: no bloqueantes.
    fn exec(&mut self, s: &Stmt, done: &mut Vec<Write>, late: &mut Vec<Write>) {
        match s {
            Stmt::Block(v) => v.iter().for_each(|s| self.exec(s, done, late)),
            Stmt::Assign { lhs, rhs, blocking, .. } => {
                let v = self.eval(&self.sig, rhs);
                if *blocking {
                    let n = done.len();
                    self.store(&self.sig, lhs, &v, done);
                    done[n..].iter().for_each(|w| self.apply(w));
                } else {
                    self.store(&self.sig, lhs, &v, late);
                }
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                if !self.eval(&self.sig, cond).is_zero() {
                    self.exec(then_s, done, late);
                } else if let Some(e) = else_s {
                    self.exec(e, done, late);
                }
            }
            Stmt::Case { subject, arms, default, .. } => {
                let v = self.eval(&self.sig, subject);
                let hit = arms.iter().find(|a| {
                    a.patterns.iter().any(|p| {
                        let m = p.mask.clone().unwrap_or(Bits::ones(v.width()));
                        self.eval(&self.sig, &p.value).xor(&v).and(&m).is_zero()
                    })
                });
                if let Some(b) = hit.map(|a| &a.body).or(default.as_deref()) {
                    self.exec(b, done, late);
                }
            }
        }
    }
    fn run(&self, s: &Stmt) -> Vec<Write> {
        let (mut done, mut late) = (Vec::new(), Vec::new());
        self.clone().exec(s, &mut done, &mut late);
        done.extend(late);
        done
    }
    fn commit(&mut self, writes: Vec<Write>) {
        writes.iter().for_each(|w| self.apply(w));
    }
    fn active(&self, e: &Edge) -> bool {
        self.sig[e.sig].bit(e.bit) == e.posedge
    }
    fn settle(&mut self) {
        for _ in 0..50 {
            let before = self.sig.clone();
            for p in &self.d.processes {
                if let ProcessKind::Seq { async_reset: Some(r), .. } = &p.kind {
                    if self.active(&r.edge) {
                        let w = self.run(&r.body);
                        self.commit(w);
                    }
                }
            }
            for a in &self.d.assigns {
                let mut w = Vec::new();
                self.store(&self.sig, &a.lhs, &self.eval(&self.sig, &a.rhs), &mut w);
                self.commit(w);
            }
            for p in &self.d.processes {
                if let ProcessKind::Comb = p.kind {
                    let w = self.run(&p.body);
                    self.commit(w);
                }
            }
            if self.sig == before {
                return;
            }
        }
        panic!("el diseño de referencia no se estabiliza");
    }
    fn tick(&mut self) {
        let mut writes = Vec::new();
        for p in &self.d.processes {
            if let ProcessKind::Seq { async_reset, .. } = &p.kind {
                if !async_reset.as_ref().is_some_and(|r| self.active(&r.edge)) {
                    writes.extend(self.run(&p.body));
                }
            }
        }
        self.commit(writes);
        self.settle();
    }
}

// ---- Simulador de netlist ----

struct NetSim<'a> {
    nl: &'a Netlist,
    order: Vec<CombCell>,
    net: Vec<bool>,
    mem: Vec<Vec<u32>>,
}

impl<'a> NetSim<'a> {
    fn new(nl: &'a Netlist) -> Self {
        let mut net = vec![false; nl.num_nets as usize];
        net[1] = true;
        nl.dffs.iter().for_each(|d| net[d.q as usize] = d.init);
        let mem = nl.brams.iter().map(|b| b.init_data.clone()).collect();
        let mut s = NetSim { nl, order: nl.topo_order().unwrap(), net, mem };
        s.settle();
        s
    }
    fn word(&self, nets: &[u32]) -> usize {
        nets.iter().enumerate().fold(0, |a, (i, &n)| a | (self.net[n as usize] as usize) << i)
    }
    /// Los latches se abren cuando el resto de la lógica ya es estable: así un estado transitorio del
    /// cálculo (que la referencia no tiene) no queda atrapado en ellos.
    fn settle(&mut self) {
        self.relax(false);
        self.relax(true);
    }
    fn relax(&mut self, latches: bool) {
        for _ in 0..100 {
            let before = self.net.clone();
            for r in self.nl.dffs.iter().filter(|d| d.rst.is_some_and(|r| before[r as usize])) {
                self.net[r.q as usize] = r.rst_val;
            }
            for &cell in &self.order.clone() {
                match cell {
                    CombCell::Lut(i) => {
                        let l = &self.nl.luts[i];
                        if latches || !l.latch {
                            self.net[l.output as usize] = l.eval(self.word(&l.inputs));
                        }
                    }
                    CombCell::BramRead { bram, port } => {
                        let r = &self.nl.brams[bram].read_ports[port];
                        let v = self.mem[bram].get(self.word(&r.addr)).copied().unwrap_or(0);
                        r.data.iter().enumerate().for_each(|(i, &n)| self.net[n as usize] = v >> i & 1 == 1);
                    }
                    _ => unreachable!("sin opciones no se usan recursos dedicados"),
                }
            }
            if self.net == before {
                return;
            }
        }
        panic!("la netlist no se estabiliza");
    }
    fn set(&mut self, port: &str, v: &Bits) {
        for (i, &n) in self.nl.port(port).unwrap().nets.iter().enumerate() {
            self.net[n as usize] = v.bit(i as u32);
        }
    }
    fn get(&self, port: &str) -> Bits {
        let nets = &self.nl.port(port).unwrap().nets;
        Bits::from_bits_lsb(&nets.iter().map(|&n| self.net[n as usize]).collect::<Vec<_>>())
    }
    /// Flanco de subida simultáneo en todos los elementos de memoria.
    fn tick(&mut self) {
        let old = self.net.clone();
        for d in &self.nl.dffs {
            self.net[d.q as usize] = old[d.d as usize];
        }
        for (i, b) in self.nl.brams.iter().enumerate() {
            let word = |v: &[u32]| v.iter().enumerate().fold(0, |a, (i, &n)| a | (old[n as usize] as usize) << i);
            for r in b.read_ports.iter().filter(|r| r.clk.is_some()) {
                let v = self.mem[i].get(word(&r.addr)).copied().unwrap_or(0);
                r.data.iter().enumerate().for_each(|(k, &n)| self.net[n as usize] = v >> k & 1 == 1);
            }
            if let Some(w) = b.write_port.as_ref().filter(|w| old[w.en as usize]) {
                if let Some(slot) = self.mem[i].get_mut(word(&w.addr)) {
                    *slot = word(&w.data) as u32;
                }
            }
        }
        self.settle();
    }
}

struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 7
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn bits(&mut self, w: u32) -> Bits {
        let b = Bits::from_bits_lsb(&(0..w).map(|_| self.next() & 1 == 1).collect::<Vec<_>>());
        // Sesgo hacia los extremos, donde fallan acarreos y signos.
        match self.below(8) {
            0 => Bits::zero(w),
            1 => Bits::ones(w),
            2 => Bits::from_u64(w, self.below(4)),
            _ => b,
        }
    }
}

/// Aplica estímulos aleatorios a referencia y netlist y compara todas las salidas tras cada cambio.
fn check(d: &Design, cycles: usize, seed: u64) -> SynthOutput {
    let goal = if seed % 2 == 0 { Goal::Speed } else { Goal::Area };
    let out = synthesize(d, goal).unwrap_or_else(|e| panic!("semilla {seed}: {e:?}"));
    let mut rng = Rng::new(seed ^ 0xabcd);
    let mut a = RefSim::new(d);
    let mut b = NetSim::new(&out.netlist);
    for cycle in 0..cycles {
        for p in d.ports.iter().filter(|p| p.dir == PortDir::Input && p.signal != CLK) {
            let v = rng.bits(d.signals[p.signal].width);
            b.set(&p.name, &v);
            a.sig[p.signal] = v;
        }
        a.settle();
        b.settle();
        for phase in ["estable", "flanco"] {
            for p in d.ports.iter().filter(|p| p.dir == PortDir::Output) {
                assert_eq!(a.sig[p.signal], b.get(&p.name), "semilla {seed}, ciclo {cycle} ({phase}): '{}'", p.name);
            }
            if phase == "estable" {
                a.tick();
                b.tick();
            }
        }
    }
    out
}

// ---- Generador aleatorio ----

struct Gen {
    rng: Rng,
    /// Señales legibles y su ancho.
    readable: Vec<(SigId, u32)>,
    mems: Vec<(MemId, u32, u32)>,
}

impl Gen {
    fn expr(&mut self, w: u32, depth: u32) -> Expr {
        let r = &mut self.rng;
        if depth == 0 || r.chance(10) {
            if r.chance(25) || self.readable.is_empty() {
                return Expr::constant(r.bits(w));
            }
            let (s, sw) = self.readable[r.below(self.readable.len() as u64) as usize];
            let e = Expr::signal(s, sw);
            if sw > w && r.chance(70) {
                let lsb = r.below((sw - w + 1) as u64) as u32;
                return Expr::slice(e, lsb, w);
            }
            return e.resize(w, r.chance(50));
        }
        let d = depth - 1;
        let any = 1 + r.below(12) as u32;
        match r.below(if w == 1 { 22 } else { 16 }) {
            0..=6 => {
                let op = [Add, Sub, Mul, And, Or, Xor, Add, Sub, Div, Rem, DivS, RemS][r.below(12) as usize];
                Expr::binary(op, self.expr(w, d), self.expr(w, d))
            }
            7 | 8 => {
                let op = [Shl, Shr, Sshr][r.below(3) as usize];
                let n = 1 + r.below(6) as u32;
                Expr::binary(op, self.expr(w, d), self.expr(n, d))
            }
            9 => {
                let op = if r.chance(50) { UnaryOp::Not } else { UnaryOp::Neg };
                Expr::unary(op, self.expr(w, d))
            }
            10 => Expr::mux(self.expr(1, d), self.expr(w, d), self.expr(w, d)),
            11 => self.alu(w, d),
            12 => {
                let ow = 1 + r.below(7) as u32;
                let kind =
                    ExprKind::DynSlice { base: Box::new(self.expr(any + w, d)), offset: Box::new(self.expr(ow, d)) };
                Expr { kind, width: w }
            }
            13 if w > 1 => {
                let k = 1 + r.below(w as u64 - 1) as u32;
                Expr::concat(vec![self.expr(k, d), self.expr(w - k, d)])
            }
            14 if !self.mems.is_empty() => {
                let (mem, mw, depth) = self.mems[r.below(self.mems.len() as u64) as usize];
                let addr = Box::new(self.expr(addr_bits(depth), d));
                Expr { kind: ExprKind::MemRead { mem, addr }, width: mw }.resize(w, false)
            }
            13..=15 => {
                let signed = r.chance(50);
                self.expr(any, d).resize(w, signed)
            }
            16 | 17 => {
                let op = [UnaryOp::RedAnd, UnaryOp::RedOr, UnaryOp::RedXor][r.below(3) as usize];
                Expr::unary(op, self.expr(any, d))
            }
            _ => {
                let op = [Eq, Ne, Lt, Le, Gt, Ge, LtS, LeS, GtS, GeS][r.below(10) as usize];
                Expr::binary(op, self.expr(any, d), self.expr(any, d))
            }
        }
    }
    /// Cadena de `?:` con operaciones sobre operandos comunes: ejercita el reparto de hardware.
    fn alu(&mut self, w: u32, depth: u32) -> Expr {
        let x = self.expr(w, depth.min(1));
        let ys = [self.expr(w, 0), self.expr(w, 0)];
        let (n, sel) = (self.expr(3, 0), self.expr(2, 0));
        let mut e = self.expr(w, 0);
        for i in 0..2 + self.rng.below(4) {
            let op = [Add, Sub, Add, Sub, Lt, LtS, Ge, GtS, Shl, Shr, Sshr][self.rng.below(11) as usize];
            let y = if matches!(op, Shl | Shr | Sshr) { &n } else { &ys[self.rng.below(2) as usize] }.clone();
            let swap = self.rng.chance(20) && y.width == w;
            let (a, b) = if swap { (y, x.clone()) } else { (x.clone(), y) };
            let cond = if self.rng.chance(60) { Expr::binary(Eq, sel.clone(), c(2, i & 3)) } else { self.expr(1, 1) };
            let value = Expr::binary(op, a, b).resize(w, false);
            e = Expr::mux(cond, value, e);
        }
        e
    }
    fn lvalue(&mut self, targets: &[(SigId, u32)], depth: u32) -> LValue {
        let r = &mut self.rng;
        let (sig, sw) = targets[r.below(targets.len() as u64) as usize];
        match r.below(10) {
            0..=4 => at(sig, 0, sw),
            5 | 6 => {
                let w = 1 + r.below(sw as u64) as u32;
                at(sig, r.below((sw - w + 1) as u64) as u32, w)
            }
            7 if targets.len() > 1 && depth > 0 => {
                LValue::Concat(vec![self.lvalue(targets, depth - 1), self.lvalue(targets, 0)])
            }
            _ => {
                let width = 1 << r.below(3);
                let ow = 1 + r.below(5) as u32;
                let mut offset = self.expr(ow, 1);
                if self.rng.chance(50) {
                    // Índice de carril alineado: `x[i*8 +: 8]`.
                    offset = Expr::binary(Mul, offset.resize(8, false), c(8, width as u64));
                }
                LValue::Dyn { sig, offset, width }
            }
        }
    }
    fn stmt(&mut self, targets: &[(SigId, u32)], blocking: impl Fn(SigId) -> bool + Copy, depth: u32) -> Stmt {
        let n = self.rng.below(10);
        if depth == 0 || n < 3 {
            // Una concatenación mezcla destinos: se usa el modo del primero para todos.
            let mut l = self.lvalue(targets, 1);
            let mut mode = None;
            let mut mixed = false;
            lvalue_parts(&l, |p| {
                if let LValue::Sig { sig, .. } | LValue::Dyn { sig, .. } = p {
                    mixed |= *mode.get_or_insert(blocking(*sig)) != blocking(*sig);
                }
            });
            if mixed {
                l = at(targets[0].0, 0, targets[0].1);
                mode = Some(blocking(targets[0].0));
            }
            let e = self.expr(l.width(), 2);
            return set(l, e, mode.unwrap_or(true));
        }
        let d = depth - 1;
        match n {
            3 | 4 => Stmt::Block((0..1 + self.rng.below(3)).map(|_| self.stmt(targets, blocking, d)).collect()),
            5..=7 => {
                let other = self.rng.chance(60).then(|| self.stmt(targets, blocking, d));
                when(self.expr(1, 1), self.stmt(targets, blocking, d), other)
            }
            _ => {
                let w = 1 + self.rng.below(4) as u32;
                let casez = self.rng.chance(30);
                let dynamic = self.rng.chance(15);
                let n = 1 + self.rng.below((1 << w) + 1);
                let mut arms = Vec::new();
                for _ in 0..n {
                    let patterns = (0..1 + self.rng.below(2))
                        .map(|_| CasePattern {
                            value: if dynamic { self.expr(w, 1) } else { Expr::constant(self.rng.bits(w)) },
                            mask: casez.then(|| self.rng.bits(w)),
                        })
                        .collect();
                    arms.push(CaseArm { patterns, body: self.stmt(targets, blocking, d) });
                }
                let default = self.rng.chance(50).then(|| Box::new(self.stmt(targets, blocking, d)));
                Stmt::Case { subject: self.expr(w, 1), arms, default, loc: Loc::new(23, 1) }
            }
        }
    }
}

fn random_design(seed: u64) -> Design {
    let mut b = B::new();
    let mut g = Gen { rng: Rng::new(seed), readable: Vec::new(), mems: Vec::new() };
    let rst = b.input("rst", 1);
    for i in 0..4 {
        let w = 1 + g.rng.below(9) as u32;
        g.readable.push((b.input(&format!("i{i}"), w), w));
    }
    let mut regs = Vec::new();
    for i in 0..4 {
        let w = 1 + g.rng.below(10) as u32;
        let s = b.output(&format!("r{i}"), w);
        b.0.signals[s].init = g.rng.bits(w);
        regs.push((s, w));
    }
    g.readable.extend(&regs);
    if g.rng.chance(50) {
        let (w, depth) = (1 + g.rng.below(8) as u32, 2 + g.rng.below(9) as u32);
        let m = b.mem("m", w, depth);
        for word in &mut b.0.memories[m].init[..depth as usize] {
            *word = g.rng.below(1 << w);
        }
        g.mems.push((m, w, depth));
    }
    for i in 0..2 {
        let w = 1 + g.rng.below(9) as u32;
        let s = b.output(&format!("w{i}"), w);
        let e = g.expr(w, 3);
        b.assign(at(s, 0, w), e);
        g.readable.push((s, w));
    }
    for i in 0..2 {
        let own: Vec<(SigId, u32)> = (0..2)
            .map(|k| {
                let w = 1 + g.rng.below(9) as u32;
                (b.output(&format!("c{i}{k}"), w), w)
            })
            .collect();
        let mut body: Vec<Stmt> = own.iter().map(|&(s, w)| set(at(s, 0, w), g.expr(w, 2), true)).collect();
        g.readable.extend(&own);
        body.extend((0..2).map(|_| g.stmt(&own, |_| true, 3)));
        b.comb(Stmt::Block(body));
    }
    // Un proceso con latches, que solo leen señales de procesos anteriores.
    if g.rng.chance(40) {
        let w = 1 + g.rng.below(6) as u32;
        let s = b.output("l", w);
        let nonblocking = g.rng.chance(30);
        let body = g.stmt(&[(s, w)], |_| !nonblocking, 2);
        b.comb(body);
    }
    for pair in regs.chunks(2) {
        let modes = [g.rng.chance(35), g.rng.chance(35)];
        let first = pair[0].0;
        let mode = move |s: SigId| modes[(s != first) as usize];
        let mut body: Vec<Stmt> = (0..2).map(|_| g.stmt(pair, mode, 3)).collect();
        if let (Some(&(mem, mw, depth)), true) = (g.mems.first(), first == regs[0].0) {
            // Con `<=`, con `=` o mezclando.
            let style = g.rng.below(5);
            let write = |g: &mut Gen| {
                let width = 1 + g.rng.below(mw as u64) as u32;
                let lsb = g.rng.below((mw - width + 1) as u64) as u32;
                let addr = g.expr(addr_bits(depth), 1);
                let blocking = style > 2 || style == 2 && g.rng.chance(50);
                set(LValue::Mem { mem, addr, lsb, width }, g.expr(width, 2), blocking)
            };
            let (x, y) = (write(&mut g), write(&mut g));
            let y = when(g.expr(1, 1), y, None);
            body.push(when(g.expr(1, 1), x, Some(y)));
            // Otra escritura en el mismo flanco: la memoria se convierte en registros.
            if g.rng.chance(40) {
                body.push(write(&mut g));
            }
            if style >= 2 {
                let addr = Box::new(g.expr(addr_bits(depth), 1));
                let word = Expr { kind: ExprKind::MemRead { mem, addr }, width: mw };
                let (s, w) = pair[0];
                body.push(when(g.expr(1, 1), set(at(s, 0, w), word.resize(w, false), mode(s)), None));
            }
        }
        let reset = g.rng.chance(50).then(|| {
            let n = if g.rng.chance(50) { 1 } else { 2 };
            let body = pair.iter().take(n).map(|&(s, w)| set(at(s, 0, w), Expr::constant(g.rng.bits(w)), mode(s)));
            let mut body: Vec<Stmt> = body.collect();
            if let (Some(&(mem, width, depth)), true) = (g.mems.first(), first == regs[0].0 && g.rng.chance(30)) {
                let addr = c(addr_bits(depth), g.rng.below(depth as u64));
                let word = Expr::constant(g.rng.bits(width));
                body.push(set(LValue::Mem { mem, addr, lsb: 0, width }, word, false));
            }
            let body = Box::new(Stmt::Block(body));
            AsyncReset { edge: Edge { sig: rst, bit: 0, posedge: g.rng.chance(50) }, body }
        });
        b.seq_reset(reset, Stmt::Block(body));
    }
    b.0
}

#[test]
fn random_designs_match_reference() {
    for seed in 1..120 {
        check(&random_design(seed), 24, seed);
    }
}

// ---- Operadores ----

#[test]
fn every_operator_matches_bits() {
    let mut rng = Rng::new(7);
    let ops =
        [Add, Sub, Mul, Div, Rem, DivS, RemS, And, Or, Xor, Shl, Shr, Sshr, Eq, Ne, Lt, Le, Gt, Ge, LtS, LeS, GtS, GeS];
    for (k, w) in [1u32, 2, 3, 7, 16, 33, 70].into_iter().enumerate() {
        let mut b = B::new();
        let (x, y) = (b.input("x", w), b.input("y", w));
        let n = b.input("n", 8);
        let k9 = Expr::constant(rng.bits(w));
        let mut outs: Vec<Expr> = Vec::new();
        // Un divisor de 70 bits ya no cabe en ningún chip.
        for op in ops.into_iter().filter(|op| w < 70 || !matches!(op, Div | Rem | DivS | RemS)) {
            let shift = matches!(op, Shl | Shr | Sshr);
            outs.push(Expr::binary(op, b.e(x), if shift { b.e(n) } else { b.e(y) }));
            outs.push(Expr::binary(op, b.e(x), k9.clone()));
            outs.push(Expr::binary(op, k9.clone(), b.e(y)));
        }
        // Productos con signo: operandos extendidos.
        let half = |s| Expr::slice(b.e(s), 0, w.div_ceil(2)).resize(w, true);
        outs.push(Expr::binary(Mul, half(x), half(y)));
        for op in [UnaryOp::Not, UnaryOp::Neg, UnaryOp::RedAnd, UnaryOp::RedOr, UnaryOp::RedXor] {
            outs.push(Expr::unary(op, b.e(x)));
        }
        for width in [1, 3, w] {
            let kind = ExprKind::DynSlice { base: Box::new(b.e(x)), offset: Box::new(b.e(n)) };
            outs.push(Expr { kind, width });
        }
        for (i, e) in outs.into_iter().enumerate() {
            let o = b.output(&format!("o{i}"), e.width);
            b.assign(at(o, 0, e.width), e);
        }
        check(&b.0, 200, k as u64);
    }
}

// ---- Latches, bucles y lecturas anticipadas ----

#[test]
fn incomplete_paths_infer_one_latch_warning() {
    let mut b = B::new();
    let (en, a) = (b.input("en", 1), b.input("a", 8));
    let q = b.output("q", 8);
    b.comb(when(b.e(en), Stmt::Block(vec![set(at(q, 0, 8), b.e(a), true), set(at(q, 0, 2), c(2, 1), true)]), None));
    let out = check(&b.0, 50, 3);
    assert_eq!(codes(&out), ["LATCH"]);
    assert!(out.diagnostics[0].message.contains("'q'"), "{}", out.diagnostics[0]);
    assert_eq!(out.diagnostics[0].line, Some(50));
    assert_eq!(out.stats.latches, 8);

    // Solo algunos bits.
    let mut b = B::new();
    let (en, a) = (b.input("en", 1), b.input("a", 8));
    let q = b.output("q", 8);
    let part = Stmt::Block(vec![set(at(q, 2, 3), c(3, 0), true), set(at(q, 7, 1), c(1, 0), true)]);
    let fixed = [set(at(q, 0, 2), c(2, 0), true), set(at(q, 5, 2), Expr::slice(b.e(a), 0, 2), true)];
    b.comb(Stmt::Block(fixed.into_iter().chain([when(b.e(en), part, None)]).collect()));
    let out = b.synth();
    assert!(out.diagnostics[0].message.contains("'q[7,4:2]'"), "{}", out.diagnostics[0]);
}

#[test]
fn full_coverage_infers_no_latch() {
    let mut b = B::new();
    let (s, a) = (b.input("s", 2), b.input("a", 4));
    let outs: Vec<SigId> = (0..5).map(|i| b.output(&format!("y{i}"), 4)).collect();
    let val = |b: &B, i: u64| Expr::binary(Add, b.e(a), c(4, i * 3));
    let y = |b: &B, k: usize, i: u64| set(at(outs[k], 0, 4), val(b, i), true);
    // `case` completo sin default.
    b.comb(case(b.e(s), (0..4).map(|i| (c(2, i), y(&b, 0, i))).collect(), None));
    // `casez` completo.
    let arms = [(2, 2), (1, 3), (0, 3)].map(|(v, m)| CaseArm {
        patterns: vec![CasePattern { value: c(2, v), mask: Some(Bits::from_u64(2, m)) }],
        body: y(&b, 1, v),
    });
    b.comb(Stmt::Case { subject: b.e(s), arms: arms.into(), default: None, loc: Loc::default() });
    // Cadena de comparaciones exhaustiva.
    let is = |b: &B, i| Expr::binary(Eq, b.e(s), c(2, i));
    let chain = (0..4).rev().fold(None, |e, i| Some(when(is(&b, i), y(&b, 2, i), e))).unwrap();
    b.comb(chain);
    // Los mismos `if`, pero independientes, y con bits sueltos.
    b.comb(Stmt::Block((0..4).map(|i| when(is(&b, i), y(&b, 3, i), None)).collect()));
    let bit = |b: &B, i| Expr::slice(b.e(s), i, 1);
    let not = |e| Expr::unary(UnaryOp::Not, e);
    b.comb(Stmt::Block(vec![
        when(Expr::binary(And, bit(&b, 0), bit(&b, 1)), y(&b, 4, 0), None),
        when(not(bit(&b, 0)), y(&b, 4, 1), None),
        when(Expr::binary(And, bit(&b, 0), not(bit(&b, 1))), y(&b, 4, 2), None),
    ]));
    let out = check(&b.0, 60, 4);
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
}

#[test]
fn reading_before_assigning_is_a_plain_dependency() {
    // y = x; x = a;  =>  y = a
    let mut b = B::new();
    let a = b.input("a", 4);
    let (x, y) = (b.output("x", 4), b.output("y", 4));
    b.comb(Stmt::Block(vec![set(b.all(y), b.e(x), true), set(b.all(x), b.e(a), true)]));
    let out = check(&b.0, 20, 5);
    assert!(out.diagnostics.is_empty() && out.stats.luts == 0, "{:?}", out.diagnostics);
    // x = x + 1 sin asignación previa es un bucle, no un latch.
    let mut b = B::new();
    let x = b.output("x", 4);
    b.comb(set(b.all(x), Expr::binary(Add, b.e(x), c(4, 1)), true));
    assert_eq!(b.error().code, "COMB_LOOP");
}

#[test]
fn combinational_loop_is_explained() {
    let mut b = B::new();
    let i = b.input("i", 1);
    let (x, y) = (b.output("x", 1), b.output("y", 1));
    b.assign(b.all(x), Expr::binary(And, b.e(y), b.e(i)));
    b.assign(b.all(y), Expr::binary(Xor, b.e(x), b.e(i)));
    let e = b.error();
    assert_eq!((e.code.as_str(), e.line), ("COMB_LOOP", Some(3)));
    assert!(e.message.contains("x -> y -> x"), "{e}");
    // Un vector que se encadena bit a bit no es un bucle.
    let mut b = B::new();
    let i = b.input("i", 1);
    let x = b.output("x", 4);
    let inv = Expr::unary(UnaryOp::Not, Expr::slice(b.e(x), 0, 3));
    b.assign(b.all(x), Expr::concat(vec![inv, b.e(i)]));
    check(&b.0, 8, 6);
}

// ---- Registros y diagnósticos ----

/// Una escritura con `=` seguida de lecturas sigue cabiendo en BRAM: un multiplexor adelanta el dato.
#[test]
fn blocking_memory_writes_are_forwarded() {
    for (depth, seed) in [(2, 1), (5, 2), (6, 3), (16, 4), (200, 5), (1024, 6)] {
        let mut b = B::new();
        let bits = addr_bits(depth);
        let (we, part) = (b.input("we", 1), b.input("part", 1));
        let (a, r, d) = (b.input("a", bits), b.input("r", bits), b.input("d", 8));
        let (q, p) = (b.output("q", 8), b.output("p", 8));
        let m = b.mem("ram", 8, depth);
        let nibble = Expr::slice(b.e(d), 0, 3);
        let write = when(
            b.e(we),
            set(mem_at(m, b.e(a), 0, 8), b.e(d), true),
            Some(when(b.e(part), set(mem_at(m, b.e(a), 4, 3), nibble, true), None)),
        );
        let same = set(b.all(q), load(m, b.e(a), 8), false);
        let other = set(b.all(p), load(m, b.e(r), 8), false);
        b.seq(Stmt::Block(vec![write.clone(), same.clone(), other.clone()]));
        // Direcciones fuera de la memoria incluidas: ni se escriben ni se adelantan.
        let out = check(&b.0, 400, seed);
        assert!(out.stats.brams > 0 && out.diagnostics.is_empty(), "{depth}: {:?}", out.diagnostics);
    }
    // Mezclar `=` y `<=` en una memoria pide biestables, y un error si no caben.
    for depth in [8, 1024] {
        let mut b = B::new();
        let (a, d) = (b.input("a", addr_bits(depth)), b.input("d", 8));
        let q = b.output("q", 8);
        let m = b.mem("ram", 8, depth);
        let one = Expr::binary(Add, b.e(d), c(8, 1));
        b.seq(Stmt::Block(vec![
            set(mem_at(m, b.e(a), 0, 8), one, false),
            set(mem_at(m, b.e(a), 0, 8), b.e(d), true),
            set(b.all(q), load(m, b.e(a), 8), false),
        ]));
        if depth == 8 {
            assert_eq!(codes(&check(&b.0, 200, 7)), ["MEM_AS_REGS"]);
        } else {
            assert_eq!(b.error().code, "MEM_MIXED");
        }
    }
}

#[test]
fn async_reset_rules() {
    let mut b = B::new();
    let (rst, d) = (b.input("rst", 1), b.input("d", 4));
    let (q, h) = (b.output("q", 4), b.output("h", 4));
    let reset = |s| Some(AsyncReset { edge: Edge { sig: rst, bit: 0, posedge: false }, body: Box::new(s) });
    let body = Stmt::Block(vec![set(b.all(q), b.e(d), false), set(b.all(h), b.e(d), false)]);
    let mut bad = b.0.clone();
    b.seq_reset(reset(set(b.all(q), c(4, 9), false)), body.clone());
    let out = check(&b.0, 60, 8);
    assert_eq!(out.netlist.dffs.iter().filter(|f| f.rst.is_some()).count(), 4);
    std::mem::swap(&mut b.0, &mut bad);
    b.seq_reset(reset(set(b.all(q), b.e(d), false)), body);
    let e = b.error();
    assert_eq!((e.code.as_str(), e.line), ("ASYNC_RESET_NOT_CONST", Some(60)));
}

#[test]
fn driver_conflicts_are_errors() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let q = b.output("q", 4);
    b.assign(at(q, 0, 2), Expr::slice(b.e(a), 0, 2));
    let mut ok = B(b.0.clone());
    ok.seq(set(at(q, 2, 2), Expr::slice(b.e(a), 2, 2), false));
    assert!(codes(&check(&ok.0, 20, 1)).is_empty());
    b.seq(set(at(q, 1, 3), Expr::slice(b.e(a), 0, 3), false));
    let e = b.error();
    assert_eq!((e.code.as_str(), e.line), ("MULTIDRIVEN", Some(20)));
    assert!(e.message.contains("'q'") && e.message.contains("línea 100"), "{e}");
    let mut b = B::new();
    let a = b.input("a", 1);
    b.assign(b.all(a), c(1, 0));
    assert_eq!(b.error().code, "MULTIDRIVEN");
}

#[test]
fn warnings_name_the_signal_once() {
    let mut b = B::new();
    let u = b.sig("u", 8, false);
    let k = b.sig("k", 8, true);
    b.0.signals[k].init = Bits::from_u64(8, 0x5a);
    let (div, dead) = (b.sig("div", 4, true), b.sig("dead", 8, true));
    let o = b.output("o", 8);
    b.assign(b.all(o), Expr::binary(Xor, Expr::slice(b.e(u), 0, 8), b.e(k)));
    b.seq(set(b.all(div), Expr::binary(Add, b.e(div), c(4, 1)), false));
    b.seq(set(b.all(dead), Expr::binary(Add, b.e(dead), c(8, 1)), false));
    let q = b.output("q", 2);
    let kind = ProcessKind::Seq { clock: Edge { sig: div, bit: 1, posedge: true }, async_reset: None };
    let body = set(b.all(q), Expr::unary(UnaryOp::Not, b.e(q)), false);
    b.0.processes.push(Process { kind, body, loc: Loc::new(70, 1) });
    let out = b.synth();
    let text: Vec<String> = out.diagnostics.iter().map(|d| d.to_string()).collect();
    assert_eq!(codes(&out), ["DERIVED_CLOCK", "UNDRIVEN", "REMOVED", "REMOVED"], "{text:#?}");
    assert!(text[0].contains("'div[1]'") && text[0].contains("70:1"));
    assert!(text[1].contains("'u'") && text[2].contains("'div[3:2]'") && text[3].contains("'dead'"), "{text:#?}");
    assert_eq!(out.stats.removed_regs, 10);

    let mut b = B::new();
    let q = b.sig("q", 1, true);
    b.seq(set(b.all(q), c(1, 1), false));
    assert_eq!(codes(&b.synth()), ["NO_OUTPUTS", "REMOVED"]);
}

// ---- Memorias ----

fn mem_at(mem: MemId, addr: Expr, lsb: u32, width: u32) -> LValue {
    LValue::Mem { mem, addr, lsb, width }
}
fn load(mem: MemId, addr: Expr, width: u32) -> Expr {
    Expr { kind: ExprKind::MemRead { mem, addr: Box::new(addr) }, width }
}

#[test]
fn byte_enables_and_exclusive_writes_share_the_port() {
    let mut b = B::new();
    let (be, a, a2, d) = (b.input("be", 2), b.input("a", 4), b.input("a2", 4), b.input("d", 16));
    let q = b.output("q", 16);
    let m = b.mem("ram", 16, 16);
    let byte = |b: &B, i: u32| {
        when(Expr::slice(b.e(be), i, 1), set(mem_at(m, b.e(a), 8 * i, 8), Expr::slice(b.e(d), 8 * i, 8), false), None)
    };
    // Si no se habilita ningún byte se escribe la otra dirección: excluyente, aunque sea otro `if`.
    let idle = Expr::binary(Eq, b.e(be), c(2, 0));
    let clear = when(idle, set(mem_at(m, b.e(a2), 0, 16), c(16, 0xffff), false), None);
    let (b0, b1) = (byte(&b, 0), byte(&b, 1));
    b.seq(Stmt::Block(vec![b0, b1, clear]));
    b.assign(b.all(q), load(m, b.e(a), 16));
    let out = check(&b.0, 200, 9);
    assert_eq!(out.stats.brams, 1);
}

#[test]
fn small_memories_with_impossible_accesses_become_registers() {
    // Anchos que son o no potencia de dos y profundidades con direcciones que no existen.
    for (seed, (width, depth)) in [(8, 16), (1, 4), (5, 5), (11, 3), (3, 1)].into_iter().enumerate() {
        let mut b = B::new();
        let bits = addr_bits(depth);
        let (we, rst) = (b.input("we", 1), b.input("rst", 1));
        let (a, a2, d) = (b.input("a", bits), b.input("a2", bits), b.input("d", width));
        let (q, r) = (b.output("q", width), b.output("r", width));
        let m = b.mem("ram", width, depth);
        b.0.memories[m].init = (0..depth as u64).map(|i| (i * 7 + 1) & ((1 << width) - 1)).collect();
        b.assign(b.all(q), load(m, b.e(a), width));
        b.assign(b.all(r), load(m, Expr::binary(Xor, b.e(a2), load(m, b.e(a), width).resize(bits, false)), width));
        let clear = |k: u32| set(mem_at(m, c(bits, k as u64), 0, width), c(width, k as u64), false);
        let low = Expr::slice(b.e(d), 0, 1);
        let write = Stmt::Block(vec![
            when(b.e(we), set(mem_at(m, b.e(a), 0, width), b.e(d), false), None),
            set(mem_at(m, b.e(a2), width - 1, 1), low, false),
        ]);
        b.seq(when(b.e(rst), Stmt::Block((0..depth).map(clear).collect()), Some(write)));
        let out = check(&b.0, 300, seed as u64);
        assert_eq!((out.stats.brams, out.stats.dffs), (0, (width * depth) as usize));
        assert_eq!(codes(&out), ["MEM_AS_REGS"]);
        assert!(out.netlist.signals.iter().any(|s| s.name == "ram[0]" && s.bits.len() == width as usize));
    }
}

#[test]
fn only_the_memories_that_need_it_are_converted() {
    let mut b = B::new();
    let (we, a, d) = (b.input("we", 1), b.input("a", 4), b.input("d", 8));
    let (q, r) = (b.output("q", 8), b.output("r", 8));
    let (ram, line) = (b.mem("ram", 8, 16), b.mem("linea", 8, 4));
    b.assign(b.all(q), load(ram, b.e(a), 8));
    b.assign(b.all(r), load(line, c(2, 3), 8));
    let shift = |i: u64| set(mem_at(line, c(2, i), 0, 8), load(line, c(2, i - 1), 8), false);
    let first = set(mem_at(line, c(2, 0), 0, 8), b.e(d), false);
    let write = when(b.e(we), set(mem_at(ram, b.e(a), 0, 8), b.e(d), false), None);
    b.seq(Stmt::Block(vec![write, first, shift(1), shift(2), shift(3)]));
    let out = check(&b.0, 200, 3);
    assert_eq!((out.stats.brams, out.stats.dffs), (1, 32));
    assert!(out.diagnostics[0].message.contains("'linea'"));
}

#[test]
fn large_or_shared_memories_are_errors() {
    let design = |depth: u32| {
        let mut b = B::new();
        let bits = addr_bits(depth);
        let (we, a) = (b.input("we", 1), b.input("a", bits));
        let q = b.output("q", 8);
        let m = b.mem("ram", 8, depth);
        b.assign(b.all(q), load(m, b.e(a), 8));
        let first = when(b.e(we), set(mem_at(m, b.e(a), 0, 8), c(8, 1), false), None);
        (b, first, set(mem_at(m, c(bits, 3), 0, 8), c(8, 1), false))
    };
    let limit = MAX_REGISTER_MEMORY_BITS / 8;
    let (mut b, first, second) = design(limit);
    b.seq(Stmt::Block(vec![first, second]));
    assert_eq!(codes(&b.synth()), ["MEM_AS_REGS"]);
    let (mut b, first, second) = design(limit + 1);
    b.seq(Stmt::Block(vec![first, second]));
    let e = b.error();
    assert_eq!(e.code, "MULTI_WRITE");
    assert!(e.message.contains("2056 bits") && e.message.contains("máximo 2048"), "{}", e.message);
    // El orden entre dos `always` no está definido: no se puede hacer ni con registros.
    let (mut b, first, second) = design(16);
    b.seq(first);
    b.seq(second);
    let e = b.error();
    assert_eq!(e.code, "MULTI_WRITE");
    assert!(e.message.contains("dos bloques `always`"), "{}", e.message);
}

#[test]
fn registered_read_uses_the_bram_register() {
    let mut b = B::new();
    let (we, a, d) = (b.input("we", 1), b.input("a", 8), b.input("d", 8));
    let q = b.output("q", 8);
    let m = b.mem("ram", 8, 256);
    let write = when(b.e(we), set(mem_at(m, b.e(a), 0, 8), b.e(d), false), None);
    b.seq(Stmt::Block(vec![write, set(b.all(q), load(m, b.e(a), 8), false)]));
    let out = check(&b.0, 100, 10);
    assert_eq!((out.stats.luts, out.stats.dffs, out.stats.brams), (0, 0, 1));
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
}

// ---- Límites ----

#[test]
fn hostile_designs_are_rejected_not_hung() {
    let mut b = B::new();
    let (x, y) = (b.input("x", 1024), b.input("y", 1024));
    let o = b.output("o", 1024);
    b.assign(b.all(o), Expr::binary(Mul, b.e(x), b.e(y)));
    assert_eq!(b.error().code, "TOO_LARGE");

    let mut b = B::new();
    let x = b.input("x", 4);
    let o = b.output("o", 4);
    let deep = |n| (0..n).fold(b.e(x), |e, _| Expr::binary(Xor, Expr::binary(Add, b.e(x), e), c(4, 1)));
    let (ok, bad) = (deep(300), deep(2000));
    let mut b2 = B(b.0.clone());
    b.assign(at(o, 0, 4), ok);
    b.synth();
    b2.assign(at(o, 0, 4), bad);
    assert_eq!(b2.error().code, "TOO_DEEP");
}

#[test]
fn deep_statement_nesting_fits_in_the_test_stack() {
    let mut b = B::new();
    let (x, y) = (b.input("x", 16), b.input("y", 16));
    let o = b.output("o", 16);
    let mut s = set(b.all(o), b.e(x), false);
    for i in 0..300 {
        let cond = Expr::binary(Eq, Expr::binary(Xor, b.e(x), b.e(y)), c(16, i));
        s = Stmt::Block(vec![set(at(o, i as u32 % 16, 1), c(1, 1), false), when(cond, s, None)]);
    }
    b.seq(s);
    b.synth();
}

// ---- Calidad de resultados ----

fn alu(ops: &[(u64, BinaryOp)], w: u32, chain: bool) -> B {
    let mut b = B::new();
    let (op, x, y) = (b.input("op", 4), b.input("x", w), b.input("y", w));
    let o = b.output("o", w);
    let body = |b: &B, k: BinaryOp| {
        let amount = Expr::slice(b.e(y), 0, 31 - (w - 1).leading_zeros() + 1);
        let rhs = if matches!(k, Shl | Shr | Sshr) { amount } else { b.e(y) };
        set(b.all(o), Expr::binary(k, b.e(x), rhs).resize(w, false), true)
    };
    let zero = set(b.all(o), c(w, 0), true);
    let stmt = if chain {
        ops.iter().rev().fold(zero, |e, &(v, k)| when(Expr::binary(Eq, b.e(op), c(4, v)), body(&b, k), Some(e)))
    } else {
        case(b.e(op), ops.iter().map(|&(v, k)| (c(4, v), body(&b, k))).collect(), Some(zero))
    };
    b.comb(stmt);
    b
}

/// Comprueba la función y devuelve las LUT4 con objetivo de velocidad y de área.
fn luts(b: &B) -> [usize; 2] {
    [2, 3].map(|seed| check(&b.0, 100, seed).stats.luts)
}

#[test]
fn alu_shares_adder_and_shifter() {
    let cases: [(&[BinaryOp], [usize; 2]); 8] = [
        (&[Add], [90, 66]),
        (&[LtS], [44, 34]),
        (&[Add, Sub], [130, 100]),
        (&[Add, Sub, LtS], [125, 125]),
        (&[Add, Sub, LtS, Lt], [135, 135]),
        (&[Shr], [150, 150]),
        (&[Shl, Shr, Sshr], [250, 250]),
        // ALU completa de RV32I.
        (&[Add, Shl, LtS, Lt, Xor, Shr, Or, And, Sub, Sshr], [560, 560]),
    ];
    for (ops, max) in cases {
        let arms: Vec<_> = ops.iter().enumerate().map(|(i, &o)| (i as u64, o)).collect();
        for chain in [false, true] {
            let got = luts(&alu(&arms, 32, chain));
            assert!(got[0] <= max[0] && got[1] <= max[1], "{ops:?} (if: {chain}): {got:?} LUT4, máximo {max:?}");
        }
    }
    let small: Vec<_> =
        [Add, Sub, And, Or, Xor, LtS, Shl, Shr].into_iter().enumerate().map(|(i, o)| (i as u64, o)).collect();
    let got = luts(&alu(&small, 8, false));
    assert!(got[0] <= 110, "ALU de 8 bits: {got:?}");
}

#[test]
fn adder_is_shared_through_named_wires() {
    let mut b = B::new();
    let (s, x, y) = (b.input("s", 1), b.input("x", 32), b.input("y", 32));
    let (o, p) = (b.output("o", 32), b.output("p", 32));
    let (sum, diff) = (b.sig("sum", 32, false), b.sig("diff", 32, false));
    b.assign(b.all(sum), Expr::binary(Add, b.e(x), b.e(y)));
    b.assign(b.all(diff), Expr::binary(Sub, b.e(x), b.e(y)));
    b.assign(b.all(o), Expr::mux(b.e(s), b.e(diff), b.e(sum)));
    // El mismo sumador escrito a mano: a + (b ^ s) + s.
    let y2 = Expr::mux(b.e(s), Expr::unary(UnaryOp::Not, b.e(y)), b.e(y));
    b.assign(b.all(p), Expr::binary(Add, Expr::binary(Add, b.e(x), y2), b.e(s).resize(32, false)));
    let got = luts(&b);
    assert!(got[1] <= 66, "{got:?}");
}

#[test]
fn common_structures_are_compact() {
    // Banco de registros 32x32 con x0 a cero.
    let mut b = B::new();
    let (we, rd, wd) = (b.input("we", 1), b.input("rd", 5), b.input("wd", 32));
    let m = b.mem("regs", 32, 32);
    let zero = |e: Expr| Expr::binary(Eq, e, c(5, 0));
    for name in ["a", "b"] {
        let (r, o) = (b.input(&format!("r{name}"), 5), b.output(name, 32));
        b.assign(b.all(o), Expr::mux(zero(b.e(r)), c(32, 0), load(m, b.e(r), 32)));
    }
    let cond = Expr::binary(And, b.e(we), Expr::unary(UnaryOp::Not, zero(b.e(rd))));
    b.seq(when(cond, set(mem_at(m, b.e(rd), 0, 32), b.e(wd), false), None));
    let out = check(&b.0, 200, 3);
    assert_eq!(out.stats.brams, 1);
    assert!(out.stats.luts <= 72, "banco de registros: {} LUT4", out.stats.luts);

    // Multiplexor de 16 entradas: 5 mux4 de 2 LUT4.
    let mut b = B::new();
    let (s, x, o) = (b.input("s", 4), b.input("x", 16), b.output("o", 1));
    b.assign(
        b.all(o),
        Expr { kind: ExprKind::DynSlice { base: Box::new(b.e(x)), offset: Box::new(b.e(s)) }, width: 1 },
    );
    assert_eq!(luts(&b), [10, 10]);

    // Decodificador de 7 segmentos: una tabla por salida.
    let mut b = B::new();
    let (s, o) = (b.input("s", 4), b.output("o", 7));
    let font = [0x3f, 6, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 7, 0x7f, 0x6f, 0x77, 0x7c, 0x39, 0x5e, 0x79, 0x71];
    let arms = font.iter().enumerate().map(|(i, &v)| (c(4, i as u64), set(b.all(o), c(7, v), true))).collect();
    b.comb(case(b.e(s), arms, None));
    assert_eq!(luts(&b), [7, 7]);

    // `o[i*8 +: 8] <= x`: solo la habilitación por carril.
    let mut b = B::new();
    let (i, x, o) = (b.input("i", 2), b.input("x", 8), b.output("o", 32));
    let offset = Expr::binary(Mul, b.e(i).resize(32, false), c(32, 8));
    b.seq(set(LValue::Dyn { sig: o, offset, width: 8 }, b.e(x), false));
    assert_eq!(luts(&b), [32, 32]);
}
