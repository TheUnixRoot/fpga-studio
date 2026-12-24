//! Simulador de comportamiento: interpreta el RTL elaborado sin pasar por la síntesis.
//!
//! Cada `assign`/proceso se compila a un programa de pila lineal (sin recursión en ejecución ni en
//! compilación, de modo que la profundidad de las expresiones no importa).

use super::order::{DirtySet, Plan};
use super::{memory_image, word_mask, Clocked, SimError, Simulator, MAX_EVENT_ROUNDS, MAX_REPORTED, SETTLE_BUDGET};
use crate::bits::Bits;
use crate::design::{
    limits, BinaryOp, Design, Edge, Expr, ExprKind, LValue, MemId, Memory, ProcessKind, SigId, Stmt, UnaryOp,
};
use crate::netlist::PortDir;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Ancho máximo de un valor intermedio (las señales se limitan mucho antes, en la elaboración).
const MAX_VALUE_WIDTH: u32 = 1 << 20;
/// A partir de tantos escritores solapados con una lectura se usa un nodo agregador por señal.
const MAX_DIRECT_WRITERS: usize = 32;

/// Instrucción de la máquina de pila. Los destinos de salto son siempre hacia delante.
#[derive(Debug, Clone)]
enum Op {
    Const(Bits),
    /// Bits `[lsb +: width]` de una señal.
    Load {
        sig: SigId,
        lsb: u32,
        width: u32,
    },
    MemRead {
        mem: MemId,
        width: u32,
    },
    Slice {
        lsb: u32,
        width: u32,
    },
    DynSlice {
        width: u32,
    },
    Unary(UnaryOp),
    Binary(BinaryOp),
    Concat {
        parts: usize,
        width: u32,
    },
    Resize {
        width: u32,
        signed: bool,
    },
    Pop,
    Jump(usize),
    JumpIfZero(usize),
    /// Compara la cima (el sujeto del `case`, que no se consume) con un patrón constante o, si es
    /// `None`, con el que se acaba de apilar, y salta si coinciden.
    Match {
        value: Option<Bits>,
        mask: Option<Bits>,
        target: usize,
    },
    /// Pila: valor y, encima, los desplazamientos/direcciones de los destinos dinámicos, en orden.
    Store {
        targets: Vec<Target>,
        blocking: bool,
    },
}

#[derive(Debug, Clone, Copy)]
enum Place {
    Sig {
        sig: SigId,
        lsb: u32,
    },
    Dyn {
        sig: SigId,
    },
    /// `mask`: bits de la palabra que se escriben.
    Mem {
        mem: MemId,
        lsb: u32,
        mask: u64,
    },
}

/// Destino elemental de una asignación: recibe los bits `[from +: width]` del valor.
#[derive(Debug, Clone, Copy)]
struct Target {
    place: Place,
    from: u32,
    width: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BitRange {
    sig: SigId,
    lsb: u32,
    width: u32,
}

#[derive(Debug, Default)]
struct Program {
    code: Vec<Op>,
    reads: Vec<BitRange>,
    mem_reads: Vec<MemId>,
    writes: Vec<BitRange>,
    /// Señales con alguna asignación bloqueante.
    blocking: BTreeSet<SigId>,
    writes_mem: bool,
}

/// Unidad combinacional (`assign` o proceso `Comb`), o nodo agregador si `code` está vacío.
#[derive(Debug, Clone, Default)]
struct Unit {
    code: Vec<Op>,
    /// Señales que puede escribir, con la máscara de bits que controla.
    writes: Vec<(SigId, Bits)>,
    succ: Vec<u32>,
    in_loop: bool,
}

#[derive(Debug)]
struct Seq {
    clock: usize,
    posedge: bool,
    reset: Option<(Edge, Vec<Op>)>,
    body: Vec<Op>,
    /// Señales con asignaciones bloqueantes: hay que restaurarlas tras ejecutar el proceso.
    blocking: Vec<SigId>,
}

#[derive(Debug)]
struct SigInfo {
    name: String,
    init: Bits,
}

#[derive(Debug)]
struct MemInfo {
    name: String,
    width: u32,
    depth: u32,
}

/// Todo lo inmutable tras la construcción; se comparte entre clones.
#[derive(Debug)]
struct Compiled {
    signals: Vec<SigInfo>,
    memories: Vec<MemInfo>,
    units: Vec<Unit>,
    plan: Plan,
    /// Unidades combinacionales que leen cada señal / memoria.
    sig_readers: Vec<Vec<u32>>,
    mem_readers: Vec<Vec<u32>>,
    seqs: Vec<Seq>,
    /// Bits usados como reloj.
    clocks: Vec<(SigId, u32)>,
    names: HashMap<String, SigId>,
    inputs: HashMap<String, SigId>,
    outputs: HashMap<String, SigId>,
    clock_ports: Vec<String>,
    clock_inputs: Vec<SigId>,
}

#[derive(Debug, Clone)]
enum Write {
    Sig {
        sig: SigId,
        lsb: u32,
        value: Bits,
    },
    /// `bits` ya está en su sitio dentro de la palabra.
    Mem {
        mem: MemId,
        addr: usize,
        mask: u64,
        bits: u64,
    },
}

/// Estado visible más los registros de escritura del proceso en curso.
#[derive(Debug, Clone, Default)]
struct Machine {
    values: Vec<Bits>,
    mems: Vec<Vec<u64>>,
    stack: Vec<Bits>,
    /// Escrituras bloqueantes ya aplicadas a `values` (solo si se pide registrarlas).
    blocking: Vec<Write>,
    deferred: Vec<Write>,
    /// Palabras que tenía la memoria antes de cada escritura bloqueante del proceso en curso.
    undo: Vec<(MemId, usize, u64)>,
}

/// Intérprete del [`Design`] con la misma semántica de eventos que [`GateSim`](super::GateSim).
#[derive(Debug, Clone)]
pub struct BehavioralSim {
    c: Arc<Compiled>,
    m: Machine,
    dirty: DirtySet,
    image: Vec<Vec<u64>>,
    prev_clock: Vec<bool>,
    /// Valor de cada señal al comenzar el barrido combinacional `held_at`.
    held: Vec<Bits>,
    held_at: Vec<u64>,
    sweep: u64,
    cycle: u64,
}

fn write_bits(slot: &mut Bits, lsb: u32, value: &Bits) {
    if lsb == 0 && value.width() == slot.width() {
        slot.clone_from(value);
    } else {
        slot.write_slice(lsb, value);
    }
}

impl Machine {
    fn pop(&mut self) -> Bits {
        self.stack.pop().unwrap_or_else(|| Bits::zero(1))
    }

    /// Ejecuta un programa. Los saltos solo avanzan, así que siempre termina.
    fn run(&mut self, code: &[Op], log_blocking: bool) {
        self.stack.clear();
        self.undo.clear();
        let mut pc = 0;
        while let Some(op) = code.get(pc) {
            pc += 1;
            let result = match op {
                Op::Const(b) => b.clone(),
                Op::Load { sig, lsb, width } => {
                    let s = &self.values[*sig];
                    if *lsb == 0 && *width == s.width() {
                        s.clone()
                    } else {
                        s.slice(*lsb, *width)
                    }
                }
                Op::MemRead { mem, width } => {
                    let addr = self.pop().try_u64().and_then(|a| usize::try_from(a).ok());
                    let word = addr.and_then(|a| self.mems[*mem].get(a)).copied().unwrap_or(0);
                    Bits::from_u64(*width, word)
                }
                Op::Slice { lsb, width } => self.pop().slice(*lsb, *width),
                Op::DynSlice { width } => {
                    let offset = self.pop().try_u64().and_then(|o| u32::try_from(o).ok());
                    let base = self.pop();
                    offset.map_or_else(|| Bits::zero(*width), |o| base.slice(o, *width))
                }
                Op::Unary(op) => {
                    let a = self.pop();
                    match op {
                        UnaryOp::Not => a.not(),
                        UnaryOp::Neg => a.neg(),
                        UnaryOp::RedAnd => Bits::from_bool(a.reduce_and()),
                        UnaryOp::RedOr => Bits::from_bool(a.reduce_or()),
                        UnaryOp::RedXor => Bits::from_bool(a.reduce_xor()),
                    }
                }
                Op::Binary(op) => {
                    let b = self.pop();
                    let a = self.pop();
                    binary(*op, &a, &b)
                }
                Op::Concat { parts, width } => {
                    let mut r = Bits::zero(*width);
                    let mut lsb = 0;
                    for _ in 0..*parts {
                        let p = self.pop();
                        r.write_slice(lsb, &p);
                        lsb += p.width();
                    }
                    r
                }
                Op::Resize { width, signed } => self.pop().resize(*width, *signed),
                Op::Pop => {
                    self.stack.pop();
                    continue;
                }
                Op::Jump(target) => {
                    pc = *target;
                    continue;
                }
                Op::JumpIfZero(target) => {
                    if self.pop().is_zero() {
                        pc = *target;
                    }
                    continue;
                }
                Op::Match { value, mask, target } => {
                    let pushed = value.is_none().then(|| self.pop());
                    if let (Some(pattern), Some(subject)) = (value.as_ref().or(pushed.as_ref()), self.stack.last()) {
                        let equal = match mask {
                            Some(m) => subject.xor(pattern).and(m).is_zero(),
                            None => subject == pattern,
                        };
                        if equal {
                            pc = *target;
                        }
                    }
                    continue;
                }
                Op::Store { targets, blocking } => {
                    self.store(targets, *blocking, log_blocking);
                    continue;
                }
            };
            self.stack.push(result);
        }
    }

    fn store(&mut self, targets: &[Target], blocking: bool, log_blocking: bool) {
        let dynamic = targets.iter().filter(|t| !matches!(t.place, Place::Sig { .. })).count();
        let mut offsets = self.stack.split_off(self.stack.len().saturating_sub(dynamic)).into_iter();
        let value = self.pop();
        for t in targets {
            let mut index =
                || offsets.next().and_then(|o| o.try_u64()).and_then(|o| u32::try_from(o).ok()).unwrap_or(u32::MAX);
            let part = || {
                if t.from == 0 && t.width == value.width() {
                    value.clone()
                } else {
                    value.slice(t.from, t.width)
                }
            };
            let (sig, lsb) = match t.place {
                Place::Sig { sig, lsb } => (sig, lsb),
                Place::Dyn { sig } => (sig, index()),
                Place::Mem { mem, lsb, mask } => {
                    let addr = index() as usize;
                    if let Some(word) = self.mems[mem].get_mut(addr) {
                        let bits = part().to_u64().checked_shl(lsb).unwrap_or(0) & mask;
                        let write = Write::Mem { mem, addr, mask, bits };
                        if blocking {
                            self.undo.push((mem, addr, *word));
                            *word = *word & !mask | bits;
                            self.blocking.push(write);
                        } else {
                            self.deferred.push(write);
                        }
                    }
                    continue;
                }
            };
            if lsb >= self.values[sig].width() {
                continue;
            }
            let value = part();
            if blocking {
                write_bits(&mut self.values[sig], lsb, &value);
                if log_blocking {
                    self.blocking.push(Write::Sig { sig, lsb, value });
                }
            } else {
                self.deferred.push(Write::Sig { sig, lsb, value });
            }
        }
    }
}

fn binary(op: BinaryOp, a: &Bits, b: &Bits) -> Bits {
    use BinaryOp::*;
    let amount = || b.try_u64().unwrap_or(u64::MAX);
    let test = Bits::from_bool;
    match op {
        Add => a.add(b),
        Sub => a.sub(b),
        Mul => a.mul(b),
        Div => a.div_rem(b).0,
        Rem => a.div_rem(b).1,
        DivS => a.div_rem_signed(b).0,
        RemS => a.div_rem_signed(b).1,
        And => a.and(b),
        Or => a.or(b),
        Xor => a.xor(b),
        Shl => a.shl(amount()),
        Shr => a.shr(amount()),
        Sshr => a.sshr(amount()),
        Eq => test(a.cmp_unsigned(b) == Ordering::Equal),
        Ne => test(a.cmp_unsigned(b) != Ordering::Equal),
        Lt => test(a.cmp_unsigned(b) == Ordering::Less),
        Le => test(a.cmp_unsigned(b) != Ordering::Greater),
        Gt => test(a.cmp_unsigned(b) == Ordering::Greater),
        Ge => test(a.cmp_unsigned(b) != Ordering::Less),
        LtS => test(a.cmp_signed(b) == Ordering::Less),
        LeS => test(a.cmp_signed(b) != Ordering::Greater),
        GtS => test(a.cmp_signed(b) == Ordering::Greater),
        GeS => test(a.cmp_signed(b) != Ordering::Less),
    }
}

impl BehavioralSim {
    /// Compila el diseño y lo deja en el estado de encendido con todas las entradas a 0.
    /// `clock_ports = None` detecta los relojes con [`design_clock_ports`].
    pub fn new(design: &Design, clock_ports: Option<&[String]>) -> Result<BehavioralSim, SimError> {
        let c = compile(design, clock_ports)?;
        let image: Vec<Vec<u64>> = design
            .memories
            .iter()
            .map(|m| {
                let mut words: Vec<u64> = m.init.iter().map(|w| w & word_mask(m.width)).collect();
                words.resize(m.depth as usize, 0);
                words
            })
            .collect();
        let values: Vec<Bits> = c.signals.iter().map(|s| Bits::zero(s.init.width())).collect();
        let mut sim = BehavioralSim {
            held: values.clone(),
            held_at: vec![0; values.len()],
            m: Machine { values, mems: image.clone(), ..Default::default() },
            dirty: DirtySet::new(c.units.len()),
            image,
            prev_clock: vec![false; c.clocks.len()],
            sweep: 0,
            cycle: 0,
            c: Arc::new(c),
        };
        sim.power_on()?;
        Ok(sim)
    }

    /// Puertos que conmuta `step()`.
    pub fn clock_ports(&self) -> &[String] {
        &self.c.clock_ports
    }
    /// Valor de cualquier señal del diseño por su nombre jerárquico.
    pub fn signal(&self, name: &str) -> Option<Bits> {
        self.c.names.get(name).map(|&s| self.m.values[s].clone())
    }

    fn power_on(&mut self) -> Result<(), SimError> {
        let c = self.c.clone();
        let inputs: HashSet<SigId> = c.inputs.values().copied().collect();
        for (i, s) in c.signals.iter().enumerate().filter(|(i, _)| !inputs.contains(i)) {
            self.m.values[i].clone_from(&s.init);
        }
        self.m.mems.clone_from(&self.image);
        (0..c.units.len()).for_each(|u| self.dirty.insert(u));
        self.cycle = 0;
        let settled = self.run_events(&c, false);
        self.prev_clock = self.clock_levels(&c);
        settled
    }

    fn clock_levels(&self, c: &Compiled) -> Vec<bool> {
        c.clocks.iter().map(|&(sig, bit)| self.m.values[sig].bit(bit)).collect()
    }

    /// Bucle de eventos. Con `clocked = false` (encendido) solo actúan los resets asíncronos.
    fn run_events(&mut self, c: &Compiled, clocked: bool) -> Result<(), SimError> {
        let mut budget = SETTLE_BUDGET;
        let mut moving = Vec::new();
        for _ in 0..MAX_EVENT_ROUNDS {
            self.propagate(c, &mut budget)?;
            let now = self.clock_levels(c);
            for s in &c.seqs {
                let active = s.reset.as_ref().filter(|(e, _)| self.m.values[e.sig].bit(e.bit) == e.posedge);
                let edge = now[s.clock] != self.prev_clock[s.clock] && now[s.clock] == s.posedge;
                let code = match active {
                    Some((_, body)) => body,
                    None if clocked && edge => &s.body,
                    None => continue,
                };
                budget = budget.saturating_sub(code.len() as u64);
                let before: Vec<Bits> = s.blocking.iter().map(|&s| self.m.values[s].clone()).collect();
                self.m.run(code, true);
                for (&sig, v) in s.blocking.iter().zip(before) {
                    self.m.values[sig] = v;
                }
                while let Some((mem, addr, old)) = self.m.undo.pop() {
                    self.m.mems[mem][addr] = old;
                }
            }
            self.prev_clock = now;
            moving = self.commit(c);
            if moving.is_empty() {
                return Ok(());
            }
            if budget == 0 {
                break;
            }
        }
        moving.truncate(MAX_REPORTED);
        Err(SimError::Unstable { signals: moving })
    }

    /// Consolida las escrituras de los procesos disparados y devuelve los nombres de lo que ha cambiado.
    fn commit(&mut self, c: &Compiled) -> Vec<String> {
        let mut sigs = BTreeMap::new();
        let mut words = BTreeMap::new();
        let m = &mut self.m;
        for w in m.blocking.drain(..).chain(m.deferred.drain(..)) {
            match w {
                Write::Sig { sig, lsb, value } => {
                    sigs.entry(sig).or_insert_with(|| m.values[sig].clone());
                    write_bits(&mut m.values[sig], lsb, &value);
                }
                Write::Mem { mem, addr, mask, bits } => {
                    let word = &mut m.mems[mem][addr];
                    words.entry((mem, addr)).or_insert(*word);
                    *word = *word & !mask | bits;
                }
            }
        }
        let mut moved = Vec::new();
        for (sig, old) in sigs {
            if m.values[sig] != old {
                c.sig_readers[sig].iter().for_each(|&u| self.dirty.insert(u as usize));
                moved.push(c.signals[sig].name.clone());
            }
        }
        for ((mem, addr), old) in words {
            if m.mems[mem][addr] != old {
                c.mem_readers[mem].iter().for_each(|&u| self.dirty.insert(u as usize));
                moved.push(c.memories[mem].name.clone());
            }
        }
        moved
    }

    /// Estabiliza la lógica combinacional.
    fn propagate(&mut self, c: &Compiled, budget: &mut u64) -> Result<(), SimError> {
        self.sweep += 1;
        let BehavioralSim { m, dirty, held, held_at, sweep, .. } = self;
        c.plan
            .sweep(dirty, budget, |pos, dirty| {
                let unit = &c.units[pos];
                let before: Vec<Bits> = unit.writes.iter().map(|(s, _)| m.values[*s].clone()).collect();
                if unit.in_loop {
                    for ((sig, _), v) in unit.writes.iter().zip(&before) {
                        if std::mem::replace(&mut held_at[*sig], *sweep) != *sweep {
                            held[*sig].clone_from(v);
                        }
                    }
                }
                m.run(&unit.code, unit.in_loop);
                finish_unit(m, unit, held);
                let changed = unit.writes.iter().zip(&before).any(|((s, _), v)| m.values[*s] != *v);
                if changed || unit.code.is_empty() {
                    unit.succ.iter().for_each(|&s| dirty.insert(s as usize));
                }
                unit.code.len() as u64 + 1
            })
            .map_err(|units| {
                let mut signals: Vec<String> =
                    units.iter().flat_map(|&u| &c.units[u].writes).map(|(s, _)| c.signals[*s].name.clone()).collect();
                signals.dedup();
                signals.truncate(MAX_REPORTED);
                SimError::Unstable { signals }
            })
    }
}

/// Aplica las escrituras `<=` de una unidad y, si se está iterando un ciclo, devuelve los bits que no
/// ha asignado en esta pasada al valor que tenían antes del barrido: así un latch nunca retiene un
/// valor transitorio capturado en una pasada anterior.
fn finish_unit(m: &mut Machine, unit: &Unit, held: &[Bits]) {
    let mut assigned: BTreeMap<SigId, Bits> = BTreeMap::new();
    let Machine { values, blocking, deferred, .. } = m;
    let first_deferred = blocking.len();
    for (i, w) in blocking.drain(..).chain(deferred.drain(..)).enumerate() {
        let Write::Sig { sig, lsb, value } = w else { continue };
        if i >= first_deferred {
            write_bits(&mut values[sig], lsb, &value);
        }
        if unit.in_loop {
            let width = values[sig].width();
            assigned.entry(sig).or_insert_with(|| Bits::zero(width)).write_slice(lsb, &Bits::ones(value.width()));
        }
    }
    if unit.in_loop {
        for (sig, mask) in &unit.writes {
            let hold = assigned.get(sig).map_or_else(|| mask.clone(), |a| mask.and(&a.not()));
            if !hold.is_zero() {
                values[*sig] = values[*sig].and(&hold.not()).or(&held[*sig].and(&hold));
            }
        }
    }
}

impl Simulator for BehavioralSim {
    fn set_input(&mut self, port: &str, value: &Bits) -> bool {
        let Some(&sig) = self.c.inputs.get(port) else { return false };
        let value = value.resize(self.m.values[sig].width(), false);
        if self.m.values[sig] != value {
            self.m.values[sig] = value;
            self.c.sig_readers[sig].iter().for_each(|&u| self.dirty.insert(u as usize));
        }
        true
    }

    fn settle(&mut self) -> Result<(), SimError> {
        let c = self.c.clone();
        self.run_events(&c, true)
    }

    fn step(&mut self) -> Result<(), SimError> {
        self.run_cycle()?;
        self.cycle += 1;
        Ok(())
    }

    fn output(&self, port: &str) -> Option<Bits> {
        self.c.outputs.get(port).map(|&s| self.m.values[s].clone())
    }

    fn read_memory(&self, name: &str) -> Option<Vec<u64>> {
        self.c.memories.iter().position(|m| m.name == name).map(|i| self.m.mems[i].clone())
    }

    fn load_memory(&mut self, name: &str, words: &[u64]) -> Result<(), SimError> {
        let c = self.c.clone();
        let mem = c.memories.iter().position(|m| m.name == name);
        let mem = mem.ok_or_else(|| SimError::UnknownMemory(name.to_string()))?;
        let image = memory_image(name, c.memories[mem].width, c.memories[mem].depth, words)?;
        self.m.mems[mem].clone_from(&image);
        self.image[mem] = image;
        c.mem_readers[mem].iter().for_each(|&u| self.dirty.insert(u as usize));
        self.settle()
    }

    fn reset(&mut self) {
        // Si el circuito oscila, el siguiente `settle()` vuelve a detectarlo e informa del error.
        let _ = self.power_on();
    }

    fn cycle(&self) -> u64 {
        self.cycle
    }
}

impl Clocked for BehavioralSim {
    fn set_clocks(&mut self, level: bool) {
        let c = self.c.clone();
        for &sig in &c.clock_inputs {
            if self.m.values[sig].bit(0) != level {
                self.m.values[sig].set_bit(0, level);
                c.sig_readers[sig].iter().for_each(|&u| self.dirty.insert(u as usize));
            }
        }
    }
}

/// Trabajo pendiente del compilador; sustituye a la recursión.
enum Work<'a> {
    Expr(&'a Expr),
    Stmt(&'a Stmt),
    Assign {
        lhs: &'a LValue,
        rhs: &'a Expr,
        blocking: bool,
    },
    /// Los saltos de `Op` llevan aquí un número de etiqueta, que se resuelve al final.
    Op(Op),
    Label(usize),
}

struct Compiler<'a> {
    design: &'a Design,
    out: Program,
    work: Vec<Work<'a>>,
    labels: Vec<usize>,
}

impl<'a> Compiler<'a> {
    fn program(design: &'a Design, root: Work<'a>) -> Result<Program, String> {
        let mut c = Compiler { design, out: Program::default(), work: vec![root], labels: Vec::new() };
        while let Some(w) = c.work.pop() {
            match w {
                Work::Op(op) => c.out.code.push(op),
                Work::Label(l) => c.labels[l] = c.out.code.len(),
                Work::Expr(e) => c.expr(e)?,
                Work::Stmt(s) => c.stmt(s),
                Work::Assign { lhs, rhs, blocking } => c.assign(lhs, rhs, blocking)?,
            }
        }
        for op in &mut c.out.code {
            if let Op::Jump(t) | Op::JumpIfZero(t) | Op::Match { target: t, .. } = op {
                *t = c.labels[*t];
            }
        }
        for r in [&mut c.out.reads, &mut c.out.writes] {
            r.sort_unstable();
            r.dedup();
        }
        c.out.mem_reads.sort_unstable();
        c.out.mem_reads.dedup();
        Ok(c.out)
    }
    /// Encola trabajo para que se procese en el orden dado.
    fn then(&mut self, items: impl IntoIterator<Item = Work<'a>, IntoIter: DoubleEndedIterator>) {
        self.work.extend(items.into_iter().rev());
    }
    fn label(&mut self) -> usize {
        self.labels.push(0);
        self.labels.len() - 1
    }
    fn signal_width(&self, sig: SigId) -> Result<u32, String> {
        self.design.signals.get(sig).map(|s| s.width).ok_or_else(|| format!("señal {sig} inexistente"))
    }

    fn expr(&mut self, e: &'a Expr) -> Result<(), String> {
        use Work::{Expr as E, Op as O};
        let width = e.width;
        if width == 0 || width > MAX_VALUE_WIDTH {
            return Err(format!("expresión de {width} bits"));
        }
        match &e.kind {
            ExprKind::Const(b) => self.then([O(Op::Const(b.resize(width, false)))]),
            ExprKind::Signal(sig) => self.load(*sig, 0, width)?,
            ExprKind::Slice { base, lsb } => match base.kind {
                ExprKind::Signal(sig) => self.load(sig, *lsb, width)?,
                _ => self.then([E(base), O(Op::Slice { lsb: *lsb, width })]),
            },
            ExprKind::MemRead { mem, addr } => {
                self.memory(*mem)?;
                self.out.mem_reads.push(*mem);
                self.then([E(addr), O(Op::MemRead { mem: *mem, width })]);
            }
            ExprKind::DynSlice { base, offset } => self.then([E(base), E(offset), O(Op::DynSlice { width })]),
            ExprKind::Unary { op, arg } => self.then([E(arg), O(Op::Unary(*op))]),
            ExprKind::Binary { op, a, b } => self.then([E(a), E(b), O(Op::Binary(*op))]),
            ExprKind::Mux { cond, then_e, else_e } => {
                let (other, end) = (self.label(), self.label());
                self.then([
                    E(cond),
                    O(Op::JumpIfZero(other)),
                    E(then_e),
                    O(Op::Jump(end)),
                    Work::Label(other),
                    E(else_e),
                    Work::Label(end),
                ]);
            }
            ExprKind::Concat(parts) => {
                self.then([O(Op::Concat { parts: parts.len(), width })]);
                self.then(parts.iter().map(E));
            }
            ExprKind::Resize { arg, signed } => self.then([E(arg), O(Op::Resize { width, signed: *signed })]),
        }
        Ok(())
    }

    fn load(&mut self, sig: SigId, lsb: u32, width: u32) -> Result<(), String> {
        self.signal_width(sig)?;
        self.out.reads.push(BitRange { sig, lsb, width });
        self.out.code.push(Op::Load { sig, lsb, width });
        Ok(())
    }
    fn memory(&self, mem: MemId) -> Result<&'a Memory, String> {
        self.design.memories.get(mem).ok_or_else(|| format!("memoria {mem} inexistente"))
    }

    fn stmt(&mut self, s: &'a Stmt) {
        match s {
            Stmt::Block(v) => self.then(v.iter().map(Work::Stmt)),
            Stmt::Assign { lhs, rhs, blocking, .. } => self.then([Work::Assign { lhs, rhs, blocking: *blocking }]),
            Stmt::If { cond, then_s, else_s, .. } => {
                let (other, end) = (self.label(), self.label());
                let otherwise = else_s.iter().map(|s| Work::Stmt(s));
                let mut items = vec![Work::Expr(cond), Work::Op(Op::JumpIfZero(other)), Work::Stmt(then_s)];
                items.extend([Work::Op(Op::Jump(end)), Work::Label(other)]);
                items.extend(otherwise);
                items.push(Work::Label(end));
                self.then(items);
            }
            Stmt::Case { subject, arms, default, .. } => {
                let end = self.label();
                let mut items = vec![Work::Expr(subject)];
                let mut bodies = Vec::new();
                for arm in arms {
                    let hit = self.label();
                    for p in &arm.patterns {
                        let value = match &p.value.kind {
                            ExprKind::Const(b) => Some(b.resize(p.value.width, false)),
                            _ => {
                                items.push(Work::Expr(&p.value));
                                None
                            }
                        };
                        items.push(Work::Op(Op::Match { value, mask: p.mask.clone(), target: hit }));
                    }
                    bodies.extend([Work::Label(hit), Work::Op(Op::Pop), Work::Stmt(&arm.body)]);
                    bodies.push(Work::Op(Op::Jump(end)));
                }
                items.push(Work::Op(Op::Pop));
                items.extend(default.iter().map(|s| Work::Stmt(s)));
                items.push(Work::Op(Op::Jump(end)));
                items.extend(bodies);
                items.push(Work::Label(end));
                self.then(items);
            }
        }
    }

    fn assign(&mut self, lhs: &'a LValue, rhs: &'a Expr, blocking: bool) -> Result<(), String> {
        // `q = q;` no hace nada: retiene igual que si no se asignara.
        if let (LValue::Sig { sig, lsb, width }, true) = (lhs, blocking) {
            let same = |e: &Expr, at: u32| matches!(e.kind, ExprKind::Signal(s) if s == *sig) && at == *lsb;
            let hold = match &rhs.kind {
                ExprKind::Slice { base, lsb } => same(base, *lsb),
                _ => same(rhs, 0),
            };
            if hold && rhs.width == *width {
                self.signal_width(*sig)?;
                return Ok(());
            }
        }
        // Destinos elementales de LSB a MSB; sus índices dinámicos se evalúan después del valor.
        let mut targets = Vec::new();
        let mut indices = Vec::new();
        let mut from = 0u32;
        let mut pending = vec![lhs];
        while let Some(l) = pending.pop() {
            let (place, width) = match l {
                LValue::Concat(v) => {
                    pending.extend(v);
                    continue;
                }
                LValue::Sig { sig, lsb, width } => {
                    self.signal_width(*sig)?;
                    self.out.writes.push(BitRange { sig: *sig, lsb: *lsb, width: *width });
                    (Place::Sig { sig: *sig, lsb: *lsb }, *width)
                }
                LValue::Dyn { sig, offset, width } => {
                    let whole = self.signal_width(*sig)?;
                    self.out.writes.push(BitRange { sig: *sig, lsb: 0, width: whole });
                    indices.push(Work::Expr(offset));
                    (Place::Dyn { sig: *sig }, *width)
                }
                LValue::Mem { mem, addr, lsb, width } => {
                    let word = word_mask(self.memory(*mem)?.width);
                    let mask = word_mask(*width).checked_shl(*lsb).unwrap_or(0) & word;
                    self.out.writes_mem = true;
                    indices.push(Work::Expr(addr));
                    (Place::Mem { mem: *mem, lsb: *lsb, mask }, *width)
                }
            };
            targets.push(Target { place, from, width });
            from = from.checked_add(width).filter(|&w| w <= MAX_VALUE_WIDTH).ok_or("destino demasiado ancho")?;
        }
        if blocking {
            let sigs = targets.iter().filter_map(|t| match t.place {
                Place::Sig { sig, .. } | Place::Dyn { sig } => Some(sig),
                Place::Mem { .. } => None,
            });
            self.out.blocking.extend(sigs);
        }
        self.then([Work::Op(Op::Store { targets, blocking })]);
        self.then(indices);
        self.then([Work::Expr(rhs)]);
        Ok(())
    }
}

fn compile(d: &Design, clock_ports: Option<&[String]>) -> Result<Compiled, SimError> {
    validate(d).map_err(SimError::Invalid)?;
    let program = |w| Compiler::program(d, w).map_err(SimError::Invalid);
    let mut comb = Vec::new();
    for a in &d.assigns {
        comb.push(program(Work::Assign { lhs: &a.lhs, rhs: &a.rhs, blocking: true })?);
    }
    let mut seqs = Vec::new();
    let mut clocks: Vec<(SigId, u32)> = Vec::new();
    let mut clock_index = HashMap::new();
    for p in &d.processes {
        let mut body = program(Work::Stmt(&p.body))?;
        let ProcessKind::Seq { clock, async_reset } = &p.kind else {
            comb.push(body);
            continue;
        };
        let mut reset = None;
        if let Some(r) = async_reset {
            let prog = program(Work::Stmt(&r.body))?;
            body.blocking.extend(prog.blocking);
            reset = Some((r.edge, prog.code));
        }
        for e in std::iter::once(clock).chain(reset.iter().map(|(e, _)| e)) {
            if e.sig >= d.signals.len() {
                return Err(SimError::Invalid("proceso con un reloj o reset inexistente".into()));
            }
        }
        let clock_id = *clock_index.entry((clock.sig, clock.bit)).or_insert_with(|| {
            clocks.push((clock.sig, clock.bit));
            clocks.len() - 1
        });
        let blocking = body.blocking.into_iter().collect();
        seqs.push(Seq { clock: clock_id, posedge: clock.posedge, reset, body: body.code, blocking });
    }
    if comb.iter().any(|p| p.writes_mem) {
        return Err(SimError::Invalid("escritura en memoria fuera de un proceso con reloj".into()));
    }

    let mut sig_readers = vec![Vec::new(); d.signals.len()];
    let mut mem_readers = vec![Vec::new(); d.memories.len()];
    let (units, plan) = build_units(d, comb, &mut sig_readers, &mut mem_readers);
    let by_dir = |dir: PortDir| {
        let mut m = HashMap::new();
        for p in d.ports.iter().filter(|p| p.dir == dir) {
            m.entry(p.name.clone()).or_insert(p.signal);
        }
        m
    };
    let mut names = HashMap::new();
    for (i, s) in d.signals.iter().enumerate() {
        names.entry(s.name.clone()).or_insert(i);
    }
    let inputs = by_dir(PortDir::Input);
    let clock_ports = clock_ports.map_or_else(|| design_clock_ports(d), <[String]>::to_vec);
    let mut clock_inputs = Vec::new();
    for name in &clock_ports {
        match inputs.get(name) {
            Some(&s) if d.signals[s].width == 1 => clock_inputs.push(s),
            _ => return Err(SimError::NotAClock(name.clone())),
        }
    }
    Ok(Compiled {
        signals: d
            .signals
            .iter()
            .map(|s| SigInfo { name: s.name.clone(), init: s.init.resize(s.width, false) })
            .collect(),
        memories: d.memories.iter().map(|m| MemInfo { name: m.name.clone(), width: m.width, depth: m.depth }).collect(),
        units,
        plan,
        sig_readers,
        mem_readers,
        seqs,
        clocks,
        names,
        outputs: by_dir(PortDir::Output),
        inputs,
        clock_ports,
        clock_inputs,
    })
}

fn validate(d: &Design) -> Result<(), String> {
    if let Some(s) = d.signals.iter().find(|s| s.width == 0 || s.width > MAX_VALUE_WIDTH) {
        return Err(format!("la señal '{}' tiene {} bits", s.name, s.width));
    }
    let bad = |m: &&Memory| {
        m.width == 0
            || m.width > limits::MAX_MEM_WIDTH
            || m.depth > limits::MAX_MEM_DEPTH
            || m.init.len() > m.depth as usize
    };
    if let Some(m) = d.memories.iter().find(bad) {
        return Err(format!("la memoria '{}' tiene unas dimensiones no válidas", m.name));
    }
    match d.ports.iter().find(|p| p.signal >= d.signals.len()) {
        Some(p) => Err(format!("el puerto '{}' no tiene señal", p.name)),
        None => Ok(()),
    }
}

/// Construye el grafo de dependencias entre unidades a nivel de rango de bits y las ordena.
fn build_units(
    d: &Design,
    comb: Vec<Program>,
    sig_readers: &mut [Vec<u32>],
    mem_readers: &mut [Vec<u32>],
) -> (Vec<Unit>, Plan) {
    // Escritores de cada señal ordenados por `lsb`, con el máximo acumulado de su extremo superior.
    let mut writers: Vec<Vec<(BitRange, u32, u32)>> = vec![Vec::new(); d.signals.len()];
    for (u, p) in comb.iter().enumerate() {
        for &w in &p.writes {
            writers[w.sig].push((w, u as u32, 0));
        }
    }
    let end = |r: &BitRange| r.lsb.saturating_add(r.width);
    for v in &mut writers {
        v.sort_unstable();
        let mut top = 0;
        for (r, _, max_end) in v {
            top = top.max(end(r));
            *max_end = top;
        }
    }
    let mut succ: Vec<Vec<u32>> = vec![Vec::new(); comb.len()];
    let mut hubs: HashMap<SigId, u32> = HashMap::new();
    for (u, p) in comb.iter().enumerate() {
        for r in &p.reads {
            let v = &writers[r.sig];
            let first = v.partition_point(|(_, _, max_end)| *max_end <= r.lsb);
            let count = v[first..].partition_point(|(w, _, _)| w.lsb < end(r));
            let candidates = &v[first..first + count];
            if count <= MAX_DIRECT_WRITERS {
                for (_, w, _) in candidates.iter().filter(|(w, _, _)| end(w) > r.lsb) {
                    succ[*w as usize].push(u as u32);
                }
                continue;
            }
            let hub = *hubs.entry(r.sig).or_insert_with(|| {
                let hub = succ.len() as u32;
                v.iter().for_each(|(_, w, _)| succ[*w as usize].push(hub));
                succ.push(Vec::new());
                hub
            });
            succ[hub as usize].push(u as u32);
        }
    }
    for s in &mut succ {
        s.sort_unstable();
        s.dedup();
    }
    // Tras converger, cada pasada extra fija al menos un bit: los bits escritos acotan las pasadas.
    let weight = |n: usize| comb.get(n).map_or(1, |p| p.writes.iter().map(|w| w.width as u64).sum());
    let (plan, order) = Plan::new(&succ, weight);
    let mut position = vec![0u32; order.len()];
    for (pos, &n) in order.iter().enumerate() {
        position[n] = pos as u32;
    }
    let mut programs: Vec<Option<Program>> = comb.into_iter().map(Some).collect();
    let mut units = Vec::with_capacity(order.len());
    for (pos, &n) in order.iter().enumerate() {
        let p = programs.get_mut(n).and_then(Option::take).unwrap_or_default();
        let mut masks: BTreeMap<SigId, Bits> = BTreeMap::new();
        for w in &p.writes {
            let mask = masks.entry(w.sig).or_insert_with(|| Bits::zero(d.signals[w.sig].width));
            mask.write_slice(w.lsb, &Bits::ones(w.width));
        }
        for r in &p.reads {
            if sig_readers[r.sig].last() != Some(&(pos as u32)) {
                sig_readers[r.sig].push(pos as u32);
            }
        }
        p.mem_reads.iter().for_each(|&m| mem_readers[m].push(pos as u32));
        units.push(Unit {
            code: p.code,
            writes: masks.into_iter().collect(),
            succ: succ[n].iter().map(|&s| position[s as usize]).collect(),
            in_loop: plan.in_loop(pos),
        });
    }
    (units, plan)
}

/// Entradas de un bit que actúan directamente como reloj de algún proceso, siguiendo copias e
/// inversiones a través de `assign` y de la jerarquía. Se excluyen las que son reset asíncrono.
pub fn design_clock_ports(d: &Design) -> Vec<String> {
    let mut drivers: HashMap<SigId, Vec<(u32, u32, &Expr, u32)>> = HashMap::new();
    for a in &d.assigns {
        let mut from = 0u32;
        let mut pending = vec![&a.lhs];
        while let Some(l) = pending.pop() {
            match l {
                LValue::Concat(v) => pending.extend(v),
                LValue::Sig { sig, lsb, width } => {
                    drivers.entry(*sig).or_default().push((*lsb, *width, &a.rhs, from));
                    from = from.saturating_add(*width);
                }
                // Prohibidos en un `assign`.
                LValue::Dyn { .. } | LValue::Mem { .. } => break,
            }
        }
    }
    let inputs: HashSet<SigId> = d.ports.iter().filter(|p| p.dir == PortDir::Input).map(|p| p.signal).collect();
    let trace = |roots: Vec<Edge>| -> HashSet<SigId> {
        let mut seen = HashSet::new();
        for e in roots {
            let mut at = Some((e.sig, e.bit));
            while let Some((sig, bit)) = at.filter(|&k| seen.insert(k)) {
                let drv = drivers
                    .get(&sig)
                    .filter(|_| !inputs.contains(&sig))
                    .and_then(|v| v.iter().find(|(lsb, width, _, _)| bit >= *lsb && bit - lsb < *width));
                at = drv.and_then(|(lsb, _, rhs, from)| copied_bit(rhs, from.saturating_add(bit - lsb)));
            }
        }
        seen.into_iter().map(|(sig, _)| sig).collect()
    };
    let mut clocks = Vec::new();
    let mut resets = Vec::new();
    for p in &d.processes {
        if let ProcessKind::Seq { clock, async_reset } = &p.kind {
            clocks.push(*clock);
            resets.extend(async_reset.as_ref().map(|r| r.edge));
        }
    }
    let (clocks, resets) = (trace(clocks), trace(resets));
    let single = |s: SigId| d.signals.get(s).is_some_and(|x| x.width == 1);
    let is_clock = |s: SigId| single(s) && clocks.contains(&s) && !resets.contains(&s);
    let ports = d.ports.iter().filter(|p| p.dir == PortDir::Input && is_clock(p.signal));
    ports.map(|p| p.name.clone()).collect()
}

/// Si el bit `bit` de `e` es copia o inversión de un bit de una señal, cuál.
fn copied_bit(mut e: &Expr, mut bit: u32) -> Option<(SigId, u32)> {
    loop {
        match &e.kind {
            ExprKind::Signal(s) => return Some((*s, bit)),
            ExprKind::Slice { base, lsb } => {
                bit = bit.checked_add(*lsb)?;
                e = base;
            }
            ExprKind::Concat(parts) => {
                e = parts.iter().rev().find(|p| {
                    let here = bit < p.width;
                    if !here {
                        bit -= p.width;
                    }
                    here
                })?;
            }
            ExprKind::Resize { arg, signed } => {
                if bit >= arg.width {
                    if !signed {
                        return None;
                    }
                    bit = arg.width.checked_sub(1)?;
                }
                e = arg;
            }
            ExprKind::Unary { op: UnaryOp::Not, arg } => e = arg,
            ExprKind::Unary { op: UnaryOp::RedAnd | UnaryOp::RedOr | UnaryOp::RedXor, arg } if arg.width == 1 => {
                e = arg;
            }
            _ => return None,
        }
    }
}
