//! Síntesis RTL → puertas: baja un [`Design`] a un [`LogicDesign`] mediante ejecución simbólica y lo
//! entrega al mapeo tecnológico.
//!
//! Cada bit de señal recibe un literal fuente: los puertos de entrada y los registros son entradas del
//! AIG y el resto son cables con nombre que se conectan al final. Los procesos se ejecutan una sola vez
//! sobre vectores de literales (ver `exec`); las ramas se mezclan en `select` y la aritmética vive en
//! `gates`.

mod exec;
mod gates;
mod memregs;
mod select;
#[cfg(test)]
mod tests;

use crate::design::*;
use crate::error::{Diagnostic, Loc, Stage};
use crate::logic::{
    CombLoop, LLatch, LMem, LPort, LRead, LReg, LWrite, Lit, LogicDesign, LogicNet, Node, ResolveReport, DSP_WIDTH,
};
use crate::netlist::{CombCell, Netlist, PortDir};
use crate::techmap::{self, Goal};
use exec::{Env, Slot};
use gates::{Gates, Stop};
pub use memregs::MAX_REGISTER_MEMORY_BITS;
use memregs::{Bank, Reason, Unmappable};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Lógica viva máxima antes de resolver: muy por encima de lo que admite el mapeo.
const MAX_LIVE_NODES: usize = 3 * techmap::MAX_AIG_NODES;
/// Señales que se citan como mucho al describir un bucle combinacional.
const MAX_LOOP_NAMES: usize = 8;

/// Alias (conexiones de puertos entre módulos) que se siguen hasta el origen de un reloj.
const MAX_CLOCK_HOPS: usize = 4 * limits::MAX_HIERARCHY_DEPTH;

/// Recursos dedicados que puede usar la síntesis. Por defecto ninguno: todo se hace con LUT4.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SynthOptions {
    /// Bloques DSP del chip; los productos que no quepan se construyen con LUT4.
    pub dsp_blocks: usize,
    /// Slots de una columna de CLB: longitud máxima de una cadena de acarreo (0 = sin cadenas).
    pub carry_slots: usize,
}

impl SynthOptions {
    /// Red vacía con estos recursos.
    pub(crate) fn new_net(&self) -> LogicNet {
        let mut net = LogicNet::new();
        net.set_dsp(self.dsp_blocks);
        net.set_carry(self.carry_slots);
        net
    }
}

/// Resumen numérico de la síntesis.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SynthStats {
    /// Nodos del AIG tras optimizar.
    pub aig_nodes: usize,
    /// LUT4 totales, incluidas las que cierran el lazo de los latches.
    pub luts: usize,
    pub dffs: usize,
    /// Bloques BRAM físicos.
    pub brams: usize,
    pub dsps: usize,
    /// Slots de CLB que usan su cadena de acarreo.
    pub carry_bits: usize,
    /// Bits de latch.
    pub latches: usize,
    /// Niveles de LUT del camino combinacional más largo.
    pub depth_levels: usize,
    /// Bits de registro eliminados (muertos, constantes o duplicados).
    pub removed_regs: usize,
}

#[derive(Debug, Clone)]
pub struct SynthOutput {
    pub netlist: Netlist,
    /// Avisos e información; nunca contiene errores.
    pub diagnostics: Vec<Diagnostic>,
    pub stats: SynthStats,
}

/// Diseño ya bajado a puertas y optimizado, listo para mapear con uno o varios objetivos.
#[derive(Debug, Clone)]
pub struct Lowered {
    pub logic: LogicDesign,
    pub diagnostics: Vec<Diagnostic>,
    pub removed_regs: usize,
}

impl Lowered {
    /// Mapeo tecnológico. Puede llamarse varias veces con objetivos distintos.
    pub fn map(&self, goal: Goal) -> Result<SynthOutput, Vec<Diagnostic>> {
        let netlist = techmap::map_to_netlist(&self.logic, goal).map_err(|e| vec![e])?;
        let stats = SynthStats {
            aig_nodes: self.logic.net.len(),
            luts: netlist.luts.len(),
            dffs: netlist.dffs.len(),
            brams: netlist.brams.len(),
            dsps: netlist.dsps.len(),
            carry_bits: netlist.carries.iter().map(|c| c.bits.len()).sum(),
            latches: self.logic.latches.len(),
            depth_levels: lut_depth(&netlist),
            removed_regs: self.removed_regs,
        };
        Ok(SynthOutput { netlist, diagnostics: self.diagnostics.clone(), stats })
    }
}

/// Síntesis completa: lógica, optimización y mapeo.
pub fn synthesize(design: &Design, goal: Goal) -> Result<SynthOutput, Vec<Diagnostic>> {
    elaborate(design)?.map(goal)
}

/// Como [`elaborate`], en forma de tupla `(diseño resuelto, avisos)`.
pub fn lower(design: &Design) -> Result<(LogicDesign, Vec<Diagnostic>), Vec<Diagnostic>> {
    elaborate(design).map(|l| (l.logic, l.diagnostics))
}

/// Baja el diseño a puertas y lo optimiza, sin mapearlo.
///
/// Las memorias pequeñas con accesos imposibles para una BRAM se convierten en registros (ver `memregs`).
pub fn elaborate(design: &Design) -> Result<Lowered, Vec<Diagnostic>> {
    elaborate_with(design, &SynthOptions::default())
}

/// Como [`elaborate`], aprovechando los recursos dedicados de `options`.
pub fn elaborate_with(design: &Design, options: &SynthOptions) -> Result<Lowered, Vec<Diagnostic>> {
    let mut pending = mixed_memories(design);
    let mut work = 0;
    if pending.is_empty() {
        let mut lw = Lowerer::new(design, &[], 0, options);
        lw.run()?;
        if lw.unmappable.is_empty() {
            return lw.finish();
        }
        pending = std::mem::take(&mut lw.unmappable);
        work = lw.g.work();
    }
    let mut converted = Unmappable::new();
    let mut notes = Vec::new();
    // Al convertir una memoria cambian las direcciones que dependen de ella y podría dejar de demostrarse
    // que las escrituras de otra son excluyentes: se repite hasta que no aparezca ninguna más.
    for _ in 0..memregs::MAX_PASSES {
        notes.extend(register_memories(design, &pending, &converted)?);
        converted.append(&mut pending);
        let (rewritten, banks) = memregs::to_registers(design, |m| converted.contains_key(&m));
        // El presupuesto de trabajo es común a todas las pasadas: si no, cada una podría agotarlo.
        let mut lw = Lowerer::new(&rewritten, &banks, work, options);
        lw.run()?;
        work = lw.g.work();
        if lw.unmappable.is_empty() {
            lw.diags = notes;
            return lw.finish();
        }
        // Los índices se refieren a las memorias que quedan en `rewritten`.
        let left: Vec<MemId> = (0..design.memories.len()).filter(|m| !converted.contains_key(m)).collect();
        pending = std::mem::take(&mut lw.unmappable).into_iter().map(|(m, why)| (left[m], why)).collect();
    }
    let msg = "las direcciones de escritura de las memorias dependen unas de otras de forma demasiado enrevesada";
    let loc = pending.values().next().map_or(Loc::default(), |w| w.1);
    Err(vec![Diagnostic::error(Stage::Synth, "MULTI_WRITE", msg, loc)])
}

/// Memorias que un mismo proceso escribe con `=` y con `<=`: hay dos versiones de cada palabra.
fn mixed_memories(d: &Design) -> Unmappable {
    let mut found = Unmappable::new();
    for p in &d.processes {
        let mut kind = BTreeMap::new();
        for_each_assign(&p.body, |lhs, blocking, loc| {
            lvalue_parts(lhs, |l| {
                if let LValue::Mem { mem, .. } = l {
                    if *kind.entry(*mem).or_insert(blocking) != blocking {
                        found.entry(*mem).or_insert((Reason::Mixed, loc));
                    }
                }
            });
        });
    }
    found
}

/// Aviso informativo de cada memoria que pasa a registros, o errores si alguna es demasiado grande.
fn register_memories(
    d: &Design,
    pending: &Unmappable,
    converted: &Unmappable,
) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    let bits = |m: &MemId| d.memories[*m].width.next_power_of_two() * d.memories[*m].depth;
    let mut total: u32 = converted.keys().map(bits).sum();
    let (mut notes, mut errors) = (Vec::new(), Vec::new());
    // Las copias de un mismo módulo comparten el aviso.
    let mut groups: BTreeMap<(u32, u32, Reason), Vec<MemId>> = BTreeMap::new();
    for (&id, &(reason, loc)) in pending {
        groups.entry((loc.line, loc.col, reason)).or_default().push(id);
    }
    for ((line, col, reason), ids) in groups {
        let loc = Loc::new(line, col);
        let m = ids.iter().map(|&i| &d.memories[i]).max_by_key(|m| m.width * m.depth).expect("grupo vacío");
        let size = m.width * m.depth;
        let name = match ids.len() {
            1 => format!("'{}'", m.name),
            n => format!("'{}' (y otras {} de la misma línea)", m.name, n - 1),
        };
        let (code, why) = match reason {
            Reason::ManyWrites => (
                "MULTI_WRITE",
                "se escribe en más de una dirección en el mismo ciclo (como al borrarla entera en el reset) y un \
                 bloque BRAM solo tiene un puerto de escritura",
            ),
            Reason::AsyncReset => (
                "MEM_RESET",
                "se escribe en el reset asíncrono y el contenido de un bloque BRAM no se puede borrar así",
            ),
            Reason::Mixed => (
                "MEM_MIXED",
                "se escribe con '=' y con '<=' en el mismo bloque y un bloque BRAM solo hace una escritura por flanco",
            ),
        };
        total = ids.iter().map(bits).fold(total, u32::saturating_add);
        if size <= MAX_REGISTER_MEMORY_BITS && total <= memregs::MAX_TOTAL_BITS {
            let msg = format!(
                "la memoria {name} no usa BRAM sino {size} biestables y sus multiplexores: {why}. Si quieres que \
                 ocupe BRAM, escribe una sola palabra por ciclo, fuera del reset, y dale contenido inicial con `initial`"
            );
            notes.push(Diagnostic::info(Stage::Synth, "MEM_AS_REGS", msg, loc));
        } else {
            let msg = format!(
                "la memoria {name} {why}. Con {size} bits tampoco se puede hacer con biestables (máximo \
                 {MAX_REGISTER_MEMORY_BITS}): usa un único `mem[dir] <= dato;` por flanco, multiplexando dirección y \
                 dato, y dale contenido inicial con un bloque `initial` en vez de borrarla en el reset"
            );
            errors.push(Diagnostic::error(Stage::Synth, code, msg, loc));
        }
    }
    if errors.is_empty() {
        Ok(notes)
    } else {
        Err(errors)
    }
}

fn lut_depth(nl: &Netlist) -> usize {
    let Ok(order) = nl.topo_order() else { return 0 };
    let mut level = vec![0usize; nl.num_nets as usize];
    let mut depth = 0;
    for c in order {
        match c {
            CombCell::Lut(i) => {
                let l = &nl.luts[i];
                if !l.latch {
                    let d = 1 + l.used_inputs().map(|n| level[n as usize]).max().unwrap_or(0);
                    level[l.output as usize] = d;
                    depth = depth.max(d);
                }
            }
            CombCell::BramRead { bram, port } => {
                let r = &nl.brams[bram].read_ports[port];
                let d = r.addr.iter().map(|&n| level[n as usize]).max().unwrap_or(0);
                r.data.iter().for_each(|&n| level[n as usize] = d);
            }
            _ => {
                let d = nl.comb_inputs(c).iter().map(|&n| level[n as usize]).max().unwrap_or(0);
                nl.comb_outputs(c).iter().for_each(|&n| level[n as usize] = d);
            }
        }
    }
    depth
}

/// Quién controla un bit de señal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Driver {
    None,
    Input,
    Assign(u32),
    Process(u32),
}

/// Uso de una señal por el proceso que la escribe.
#[derive(Debug, Clone, Copy, Default)]
struct Written {
    lo: u32,
    hi: u32,
    blocking: bool,
    nonblocking: bool,
}

struct Lowerer<'a> {
    d: &'a Design,
    g: Gates,
    diags: Vec<Diagnostic>,
    /// Primer bit de cada señal en `lits` y `driver`.
    base: Vec<usize>,
    lits: Vec<Lit>,
    driver: Vec<Driver>,
    /// Expresiones que leen cada señal (cuenta los puertos de salida).
    uses: Vec<u32>,
    env: Env,
    regs: Vec<LReg>,
    latches: Vec<LLatch>,
    reads: Vec<Vec<LRead>>,
    read_index: HashMap<(MemId, Vec<Lit>), usize>,
    writes: Vec<Option<LWrite>>,
    mem_writer: Vec<Option<(usize, Loc)>>,
    /// Memorias con un error ya notificado.
    bad_mems: BTreeSet<MemId>,
    unmappable: Unmappable,
    /// Señales que sustituyen a una memoria.
    banks: BTreeMap<SigId, Bank>,
    clocks: Vec<(Edge, Loc)>,
    loc: Loc,
    depth: u32,
}

fn bit_name(name: &str, bit: u32, width: u32) -> String {
    if width == 1 {
        name.to_string()
    } else {
        format!("{name}[{bit}]")
    }
}

/// `x`, `x[3]` o `x[7:4,1]`: forma compacta de un conjunto de bits.
fn bit_ranges(name: &str, width: u32, bits: &BTreeSet<u32>) -> String {
    if bits.len() as u32 >= width {
        return name.to_string();
    }
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for &b in bits.iter().rev() {
        match runs.last_mut() {
            Some((_, lo)) if *lo == b + 1 => *lo = b,
            _ => runs.push((b, b)),
        }
    }
    let text: Vec<String> =
        runs.iter().map(|&(hi, lo)| if hi == lo { hi.to_string() } else { format!("{hi}:{lo}") }).collect();
    format!("{name}[{}]", text.join(","))
}

/// Sentencias `Assign` alcanzables desde `s`, sin recursión.
fn for_each_assign<'s>(s: &'s Stmt, mut f: impl FnMut(&'s LValue, bool, Loc)) {
    let mut stack = vec![s];
    while let Some(s) = stack.pop() {
        match s {
            Stmt::Block(v) => stack.extend(v.iter().rev()),
            Stmt::Assign { lhs, blocking, loc, .. } => f(lhs, *blocking, *loc),
            Stmt::If { then_s, else_s, .. } => {
                stack.extend(else_s.as_deref());
                stack.push(then_s);
            }
            Stmt::Case { arms, default, .. } => {
                stack.extend(default.as_deref());
                stack.extend(arms.iter().rev().map(|a| &a.body));
            }
        }
    }
}

/// Expresiones contenidas directamente en `s` (condiciones, índices, datos), sin recursión.
fn for_each_expr<'s>(s: &'s Stmt, f: &mut impl FnMut(&'s Expr)) {
    let mut stack = vec![s];
    while let Some(s) = stack.pop() {
        match s {
            Stmt::Block(v) => stack.extend(v),
            Stmt::Assign { lhs, rhs, .. } => {
                f(rhs);
                lvalue_parts(lhs, |l| {
                    if let LValue::Dyn { offset: e, .. } | LValue::Mem { addr: e, .. } = l {
                        f(e);
                    }
                });
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                f(cond);
                stack.push(then_s);
                stack.extend(else_s.as_deref());
            }
            Stmt::Case { subject, arms, default, .. } => {
                f(subject);
                arms.iter().flat_map(|a| &a.patterns).for_each(|p| f(&p.value));
                stack.extend(arms.iter().map(|a| &a.body));
                stack.extend(default.as_deref());
            }
        }
    }
}

fn lvalue_parts<'l>(l: &'l LValue, mut f: impl FnMut(&'l LValue)) {
    let mut stack = vec![l];
    while let Some(l) = stack.pop() {
        match l {
            LValue::Concat(v) => stack.extend(v),
            _ => f(l),
        }
    }
}

fn count_uses(root: &Expr, uses: &mut [u32]) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        match &e.kind {
            ExprKind::Const(_) => {}
            ExprKind::Signal(s) => uses[*s] = uses[*s].saturating_add(1),
            ExprKind::MemRead { addr: a, .. }
            | ExprKind::Slice { base: a, .. }
            | ExprKind::Unary { arg: a, .. }
            | ExprKind::Resize { arg: a, .. } => stack.push(a),
            ExprKind::DynSlice { base: a, offset: b } | ExprKind::Binary { a, b, .. } => stack.extend([&**a, &**b]),
            ExprKind::Mux { cond, then_e, else_e } => stack.extend([&**cond, &**then_e, &**else_e]),
            ExprKind::Concat(v) => stack.extend(v),
        }
    }
}

impl<'a> Lowerer<'a> {
    /// `spent`: trabajo ya consumido por pasadas anteriores.
    fn new(d: &'a Design, banks: &[Bank], spent: usize, options: &SynthOptions) -> Self {
        let mut g = Gates::with_net(options.new_net());
        g.charge(spent);
        let mut base = Vec::with_capacity(d.signals.len());
        let mut total = 0usize;
        for s in &d.signals {
            base.push(total);
            total += s.width as usize;
        }
        Lowerer {
            d,
            g,
            diags: Vec::new(),
            base,
            lits: vec![Lit::FALSE; total],
            driver: vec![Driver::None; total],
            uses: vec![0; d.signals.len()],
            env: Env::new(d.signals.len()),
            regs: Vec::new(),
            latches: Vec::new(),
            reads: vec![Vec::new(); d.memories.len()],
            read_index: HashMap::new(),
            writes: vec![None; d.memories.len()],
            mem_writer: vec![None; d.memories.len()],
            bad_mems: BTreeSet::new(),
            unmappable: Unmappable::new(),
            banks: banks.iter().map(|b| (b.sig, *b)).collect(),
            clocks: Vec::new(),
            loc: Loc::default(),
            depth: 0,
        }
    }

    /// Todo salvo el resultado. Las memorias que no admiten BRAM quedan en `unmappable`.
    fn run(&mut self) -> Result<(), Vec<Diagnostic>> {
        self.claim_drivers();
        self.fail_on_errors()?;
        self.create_sources();
        if let Err(stop) = self.lower_all() {
            let d = self.stop_diagnostic(stop);
            self.diags.push(d);
        }
        self.fail_on_errors()
    }
    fn fail_on_errors(&mut self) -> Result<(), Vec<Diagnostic>> {
        if self.diags.iter().any(Diagnostic::is_error) {
            Err(std::mem::take(&mut self.diags))
        } else {
            Ok(())
        }
    }
    fn stop_diagnostic(&self, stop: Stop) -> Diagnostic {
        match stop {
            Stop::TooLarge => Diagnostic::error(
                Stage::Synth,
                "TOO_LARGE",
                "el diseño genera demasiada lógica y no cabría en ningún chip. Revisa multiplicaciones y \
                 desplazamientos muy anchos, bucles `for` largos y vectores grandes con índice variable (una memoria \
                 `reg [n:0] m [0:k]` usa BRAM en vez de LUT)",
                self.loc,
            ),
            Stop::TooDeep => Diagnostic::error(
                Stage::Synth,
                "TOO_DEEP",
                "expresión o sentencia con demasiados niveles de anidamiento; divídela en señales intermedias",
                self.loc,
            ),
        }
    }

    fn sig_lit(&self, sig: SigId, bit: u32) -> Lit {
        let i = self.base[sig] + bit as usize;
        if bit < self.d.signals[sig].width {
            self.lits[i]
        } else {
            Lit::FALSE
        }
    }
    fn is_padding(&self, sig: SigId, bit: u32) -> bool {
        self.banks.get(&sig).is_some_and(|b| b.is_padding(bit))
    }
    /// Nombre de un bit de registro: `q[3]`, o `regs[7][3]` si la señal es una memoria convertida.
    fn reg_name(&self, sig: SigId, bit: u32) -> String {
        let s = &self.d.signals[sig];
        match self.banks.get(&sig) {
            Some(b) => {
                let (word, bit) = b.split(bit);
                bit_name(&format!("{}[{word}]", s.name), bit, b.width)
            }
            None => bit_name(&s.name, bit, s.width),
        }
    }
    fn driver_of(&self, sig: SigId, bit: u32) -> Driver {
        self.driver[self.base[sig] + bit as usize]
    }

    // ---- Controladores ----

    /// Asigna a cada bit su único controlador; dos distintos son un error.
    fn claim_drivers(&mut self) {
        let d = self.d;
        let mut conflicts: BTreeMap<SigId, (Driver, Loc)> = BTreeMap::new();
        for p in d.ports.iter().filter(|p| p.dir == PortDir::Input) {
            self.claim(p.signal, 0, d.signals[p.signal].width, Driver::Input);
        }
        for (i, a) in d.assigns.iter().enumerate() {
            lvalue_parts(&a.lhs, |l| {
                if let LValue::Sig { sig, lsb, width } = l {
                    if let Some(prev) = self.claim(*sig, *lsb, *width, Driver::Assign(i as u32)) {
                        conflicts.entry(*sig).or_insert((prev, a.loc));
                    }
                }
            });
        }
        for (i, p) in d.processes.iter().enumerate() {
            let who = Driver::Process(i as u32);
            let mut last: HashMap<SigId, (u32, u32)> = HashMap::new();
            let mut visit = |lhs: &LValue, _: bool, loc: Loc| {
                lvalue_parts(lhs, |l| match l {
                    LValue::Sig { .. } | LValue::Dyn { .. } => {
                        let Some((sig, lo, hi)) = self.write_range(l) else { return };
                        let prev = last.entry(sig).or_insert((0, 0));
                        if lo >= prev.0 && hi <= prev.1 {
                            return;
                        }
                        *prev = (lo, hi);
                        if let Some(prev) = self.claim(sig, lo, hi - lo, who) {
                            conflicts.entry(sig).or_insert((prev, loc));
                        }
                    }
                    LValue::Mem { mem, .. } => self.claim_memory(*mem, i, &p.kind, loc),
                    LValue::Concat(_) => {}
                })
            };
            for_each_assign(&p.body, &mut visit);
            if let ProcessKind::Seq { async_reset: Some(r), .. } = &p.kind {
                for_each_assign(&r.body, &mut visit);
            }
        }
        for (sig, (prev, loc)) in conflicts {
            let first = match prev {
                Driver::Assign(i) => format!("el `assign` de la línea {}", d.assigns[i as usize].loc.line),
                Driver::Process(i) => format!("el `always` de la línea {}", d.processes[i as usize].loc.line),
                Driver::Input | Driver::None => "un puerto de entrada".to_string(),
            };
            self.diags.push(Diagnostic::error(
                Stage::Synth,
                "MULTIDRIVEN",
                format!(
                    "la señal '{}' tiene más de un controlador: ya la controla {first}. Asigna cada señal desde un \
                     único `always` o un único `assign`",
                    d.signals[sig].name
                ),
                loc,
            ));
        }
    }
    /// Devuelve el controlador previo si algún bit ya tenía otro.
    fn claim(&mut self, sig: SigId, lsb: u32, width: u32, who: Driver) -> Option<Driver> {
        let mut conflict = None;
        let end = lsb.saturating_add(width).min(self.d.signals[sig].width);
        for b in lsb..end {
            let slot = &mut self.driver[self.base[sig] + b as usize];
            if *slot == Driver::None {
                *slot = who;
            } else if *slot != who {
                conflict = conflict.or(Some(*slot));
            }
        }
        conflict
    }
    fn claim_memory(&mut self, mem: MemId, process: usize, kind: &ProcessKind, loc: Loc) {
        if matches!(kind, ProcessKind::Comb) && self.bad_mems.insert(mem) {
            self.diags.push(Diagnostic::error(
                Stage::Synth,
                "MEM_WRITE_COMB",
                format!(
                    "la memoria '{}' solo puede escribirse en un `always @(posedge clk)`: las BRAM tienen escritura \
                     síncrona",
                    self.d.memories[mem].name
                ),
                loc,
            ));
        }
        match self.mem_writer[mem] {
            Some((p, _)) if p != process => {
                if self.bad_mems.insert(mem) {
                    let msg = format!(
                        "la memoria '{}' se escribe desde dos bloques `always` distintos: reúne todas sus escrituras en \
                         uno solo",
                        self.d.memories[mem].name
                    );
                    self.diags.push(Diagnostic::error(Stage::Synth, "MULTI_WRITE", msg, loc));
                }
            }
            Some(_) => {}
            None => self.mem_writer[mem] = Some((process, loc)),
        }
    }
    /// Bits que puede tocar una asignación a señal: `(señal, desde, hasta)`.
    fn write_range(&self, l: &LValue) -> Option<(SigId, u32, u32)> {
        let (sig, lo, hi) = match l {
            LValue::Sig { sig, lsb, width } => (*sig, *lsb, lsb.saturating_add(*width)),
            LValue::Dyn { sig, offset, width } => {
                let max = match &offset.kind {
                    ExprKind::Const(b) => b.try_u64().unwrap_or(u64::MAX),
                    _ if offset.width >= 32 => u64::MAX,
                    _ => (1u64 << offset.width) - 1,
                };
                let lo = if matches!(offset.kind, ExprKind::Const(_)) { max.min(u32::MAX as u64) as u32 } else { 0 };
                (*sig, lo, max.saturating_add(*width as u64).min(u32::MAX as u64) as u32)
            }
            LValue::Mem { .. } | LValue::Concat(_) => return None,
        };
        let hi = hi.min(self.d.signals[sig].width);
        (lo < hi).then_some((sig, lo, hi))
    }

    fn create_sources(&mut self) {
        let d = self.d;
        for (si, s) in d.signals.iter().enumerate() {
            // Un `reg` con valor inicial que nadie escribe es una constante.
            let preset = self.banks.contains_key(&si) || s.is_reg && !s.init.is_zero();
            for b in 0..s.width {
                let l = match self.driver_of(si, b) {
                    _ if self.is_padding(si, b) => Lit::FALSE,
                    Driver::Input => self.g.net.input(),
                    Driver::Process(p) if matches!(d.processes[p as usize].kind, ProcessKind::Seq { .. }) => {
                        self.g.net.input()
                    }
                    Driver::None if preset => Lit::constant(s.init.bit(b)),
                    _ => self.g.net.wire(bit_name(&s.name, b, s.width), s.loc),
                };
                self.lits[self.base[si] + b as usize] = l;
            }
        }
        let mut uses = std::mem::take(&mut self.uses);
        let mut visit = |e: &Expr| count_uses(e, &mut uses);
        d.assigns.iter().for_each(|a| visit(&a.rhs));
        for p in &d.processes {
            for_each_expr(&p.body, &mut visit);
            if let ProcessKind::Seq { async_reset: Some(r), .. } = &p.kind {
                for_each_expr(&r.body, &mut visit);
            }
        }
        for p in d.ports.iter().filter(|p| p.dir == PortDir::Output) {
            uses[p.signal] = uses[p.signal].saturating_add(1);
        }
        self.uses = uses;
    }

    // ---- Construcción ----

    fn lower_all(&mut self) -> Result<(), Stop> {
        let d = self.d;
        for a in &d.assigns {
            self.loc = a.loc;
            let v = self.eval(&a.rhs)?;
            let mut at = 0usize;
            lvalue_parts(&a.lhs, |l| {
                if let LValue::Sig { sig, lsb, width } = l {
                    for i in 0..*width {
                        let x = v.get(at + i as usize).copied().unwrap_or(Lit::FALSE);
                        self.connect(*sig, lsb + i, x);
                    }
                }
                at += l.width() as usize;
            });
        }
        for (i, p) in d.processes.iter().enumerate() {
            self.loc = p.loc;
            self.lower_process(i, p)?;
        }
        Ok(())
    }
    /// La unicidad del controlador ya está garantizada por `claim_drivers`.
    fn connect(&mut self, sig: SigId, bit: u32, v: Lit) {
        let w = self.sig_lit(sig, bit);
        self.g.net.connect(w, v);
    }

    fn written_signals(&self, p: &Process) -> (BTreeMap<SigId, Written>, bool) {
        let mut out: BTreeMap<SigId, Written> = BTreeMap::new();
        let mut memory = false;
        let mut visit = |lhs: &LValue, blocking: bool, _: Loc| {
            lvalue_parts(lhs, |l| {
                memory |= matches!(l, LValue::Mem { .. });
                if let Some((sig, lo, hi)) = self.write_range(l) {
                    let w = out.entry(sig).or_insert(Written { lo, hi, ..Default::default() });
                    (w.lo, w.hi) = (w.lo.min(lo), w.hi.max(hi));
                    w.blocking |= blocking;
                    w.nonblocking |= !blocking;
                }
            })
        };
        for_each_assign(&p.body, &mut visit);
        if let ProcessKind::Seq { async_reset: Some(r), .. } = &p.kind {
            for_each_assign(&r.body, &mut visit);
        }
        (out, memory)
    }

    fn lower_process(&mut self, index: usize, p: &Process) -> Result<(), Stop> {
        let (written, writes_memory) = self.written_signals(p);
        self.env.reset(writes_memory);
        match &p.kind {
            ProcessKind::Comb => self.lower_comb(index, p, &written),
            ProcessKind::Seq { clock, async_reset } => self.lower_seq(index, p, &written, *clock, async_reset.as_ref()),
        }
    }

    fn lower_comb(&mut self, index: usize, p: &Process, written: &BTreeMap<SigId, Written>) -> Result<(), Stop> {
        // Por cada bit propio: cable «valor retenido» y cable «valor final leído antes de asignar».
        let mut holds: Vec<Vec<Option<(Lit, Lit)>>> = Vec::new();
        for (&sig, w) in written {
            let s = &self.d.signals[sig];
            let mut hold = Vec::with_capacity((w.hi - w.lo) as usize);
            for b in w.lo..w.hi {
                let own = self.driver_of(sig, b) == Driver::Process(index as u32);
                hold.push(own.then(|| {
                    let h = self.g.net.wire(String::new(), s.loc);
                    let early =
                        if w.blocking { self.g.net.wire(bit_name(&s.name, b, s.width), s.loc) } else { Lit::FALSE };
                    (h, early)
                }));
            }
            let global: Vec<Lit> = (w.lo..w.hi).map(|b| self.sig_lit(sig, b)).collect();
            let held = || hold.iter().zip(&global).map(|(h, &g)| h.map_or(g, |h| h.0));
            let early = hold.iter().zip(&global).map(|(h, &g)| h.map_or(g, |h| h.1));
            let ones = || std::iter::repeat_n(Lit::TRUE, hold.len());
            let env = &mut self.env;
            let slot = Slot {
                sig,
                lo: w.lo,
                len: w.hi - w.lo,
                read: w.blocking.then(|| env.add_track(early)),
                block: w.blocking.then(|| env.add_track(held())),
                block_unset: w.blocking.then(|| env.add_track(ones())),
                nonblock: w.nonblocking.then(|| env.add_track(held())),
                nonblock_unset: w.nonblocking.then(|| env.add_track(ones())),
            };
            env.add_slot(slot);
            holds.push(hold);
            self.g.check()?;
        }
        self.exec(&p.body)?;

        let mut never: HashMap<Lit, bool> = HashMap::new();
        for (slot, hold) in self.env.slots.clone().iter().zip(holds) {
            let s = &self.d.signals[slot.sig];
            for (i, h) in hold.into_iter().enumerate() {
                let Some((hold, early)) = h else { continue };
                let bit = slot.lo + i as u32;
                let (value, unset) = self.final_value(slot, i as u32);
                let complete = match never.get(&unset) {
                    Some(&c) => c,
                    None => {
                        self.g.check()?;
                        *never.entry(unset).or_insert(self.g.is_unsat(unset))
                    }
                };
                let (hold_to, early_to) = if complete || unset == Lit::TRUE {
                    // Bit nunca asignado (código inalcanzable): conserva su valor inicial.
                    let v = if complete { value } else { Lit::constant(s.init.bit(bit)) };
                    self.connect(slot.sig, bit, v);
                    (Lit::FALSE, self.sig_lit(slot.sig, bit))
                } else {
                    // `LLatch` arranca a 0: con valor inicial 1 se almacena el complemento.
                    let init = s.init.bit(bit);
                    let q = self.g.net.input().xor_inv(init);
                    self.latches.push(LLatch {
                        name: bit_name(&s.name, bit, s.width),
                        d: value.xor_inv(init),
                        q: q.xor_inv(init),
                    });
                    self.connect(slot.sig, bit, q);
                    (q, value)
                };
                self.g.net.connect(hold, hold_to);
                self.g.net.connect(early, early_to);
            }
            self.g.check()?;
        }
        Ok(())
    }

    fn lower_seq(
        &mut self,
        index: usize,
        p: &Process,
        written: &BTreeMap<SigId, Written>,
        clock: Edge,
        async_reset: Option<&AsyncReset>,
    ) -> Result<(), Stop> {
        for (&sig, w) in written {
            let q: Vec<Lit> = (w.lo..w.hi).map(|b| self.sig_lit(sig, b)).collect();
            let env = &mut self.env;
            let block = w.blocking.then(|| env.add_track(q.iter().copied()));
            let slot = Slot {
                sig,
                lo: w.lo,
                len: w.hi - w.lo,
                read: block,
                block,
                block_unset: None,
                nonblock: w.nonblocking.then(|| env.add_track(q.iter().copied())),
                nonblock_unset: (w.nonblocking && w.blocking)
                    .then(|| env.add_track(std::iter::repeat_n(Lit::TRUE, q.len()))),
            };
            env.add_slot(slot);
        }
        let clk = self.sig_lit(clock.sig, clock.bit).xor_inv(!clock.posedge);
        self.clocks.push((clock, p.loc));
        let mut reset = None;
        if let Some(r) = async_reset {
            let rst = self.sig_lit(r.edge.sig, r.edge.bit).xor_inv(!r.edge.posedge);
            let run = self.exec_isolated(&r.body)?;
            for mem in run.memories {
                self.unmappable.entry(mem).or_insert((Reason::AsyncReset, p.loc));
            }
            reset = Some((rst, run.finals));
        }
        self.exec(&p.body)?;

        for slot in self.env.slots.clone() {
            let s = &self.d.signals[slot.sig];
            let mut not_const = false;
            for i in 0..slot.len {
                let bit = slot.lo + i;
                if self.driver_of(slot.sig, bit) != Driver::Process(index as u32) || self.is_padding(slot.sig, bit) {
                    continue;
                }
                let q = self.sig_lit(slot.sig, bit);
                let (mut d, _) = self.final_value(&slot, i);
                let mut rst = None;
                let mut rst_val = false;
                if let Some((r, vals)) = &reset {
                    let v = vals.get(&(slot.sig, bit)).copied().unwrap_or(q);
                    match v.const_value() {
                        Some(v) => (rst, rst_val) = (Some(*r), v),
                        // El cuerpo de reset no lo toca: conserva su valor mientras dure el reset.
                        None if v == q => d = self.g.mux(*r, q, d),
                        None => not_const = true,
                    }
                }
                let name = self.reg_name(slot.sig, bit);
                self.regs.push(LReg { name, clk, rst, rst_val, d, q, init: s.init.bit(bit) });
            }
            if not_const {
                self.diags.push(Diagnostic::error(
                    Stage::Synth,
                    "ASYNC_RESET_NOT_CONST",
                    format!(
                        "el reset asíncrono debe cargar un valor constante en '{}': un biestable no puede cargar un \
                         dato variable de forma asíncrona. Usa una constante o un reset síncrono (`always @(posedge \
                         clk)`)",
                        s.name
                    ),
                    p.loc,
                ));
            }
            self.g.check()?;
        }
        for (mem, w) in std::mem::take(&mut self.env.mems) {
            self.finish_memory_write(mem, &w, clk, reset.as_ref().map(|r| r.0));
        }
        self.g.check()
    }

    // ---- Memorias ----

    /// Un puerto de lectura asíncrona por cada dirección distinta.
    fn read_memory(&mut self, mem: MemId, addr: Vec<Lit>) -> Vec<Lit> {
        let m = &self.d.memories[mem];
        let mut addr = addr;
        addr.resize(addr_bits(m.depth) as usize, Lit::FALSE);
        let ports = &mut self.reads[mem];
        let i = *self.read_index.entry((mem, addr.clone())).or_insert_with(|| {
            let data = (0..m.width).map(|_| self.g.net.input()).collect();
            ports.push(LRead { addr, data, clk: None });
            ports.len() - 1
        });
        ports[i].data.clone()
    }
    fn finish_memory_write(&mut self, mem: MemId, w: &exec::MemWrite, clk: Lit, rst: Option<Lit>) {
        let any = self.g.or_many(&w.en);
        let en = self.g.and(any, !rst.unwrap_or(Lit::FALSE));
        let mut addr = w.addr.clone();
        addr.resize(addr_bits(self.d.memories[mem].depth) as usize, Lit::FALSE);
        // Habilitación por bits: los no habilitados se reescriben con su contenido actual.
        let partial = w.en.iter().any(|&e| e != any);
        let data = if partial {
            let old = self.read_memory(mem, addr.clone());
            w.en.iter().zip(&w.data).zip(old).map(|((&e, &d), o)| self.g.mux(e, d, o)).collect()
        } else {
            w.data.clone()
        };
        self.writes[mem] = Some(LWrite { clk, en, addr, data });
    }

    // ---- Resultado ----

    fn finish(mut self) -> Result<Lowered, Vec<Diagnostic>> {
        let d = self.d;
        self.warn_clocks();
        let mut ld = LogicDesign::new(d.top.clone());
        let bits = |lw: &Self, s: SigId| (0..d.signals[s].width).map(|b| lw.sig_lit(s, b)).collect::<Vec<_>>();
        ld.ports =
            d.ports.iter().map(|p| LPort { name: p.name.clone(), dir: p.dir, bits: bits(&self, p.signal) }).collect();
        // Sin las señales que nadie controla (p. ej. variables de bucle ya desenrolladas).
        let driven = |i: SigId| (0..d.signals[i].width as usize).any(|b| self.driver[self.base[i] + b] != Driver::None);
        ld.probes = d
            .signals
            .iter()
            .enumerate()
            .filter(|&(i, _)| driven(i))
            .flat_map(|(i, s)| match self.banks.get(&i) {
                Some(b) => {
                    let all = bits(&self, i);
                    let word = |w: &[Lit]| w[..b.width as usize].to_vec();
                    (0u32..)
                        .zip(all.chunks(b.lane as usize))
                        .map(|(k, w)| (format!("{}[{k}]", s.name), word(w)))
                        .collect()
                }
                None => vec![(s.name.clone(), bits(&self, i))],
            })
            .collect();
        ld.regs = std::mem::take(&mut self.regs);
        ld.latches = std::mem::take(&mut self.latches);
        let ports = std::mem::take(&mut self.reads).into_iter().zip(std::mem::take(&mut self.writes));
        ld.mems = d
            .memories
            .iter()
            .zip(ports)
            .map(|(m, (reads, write))| LMem {
                name: m.name.clone(),
                width: m.width,
                depth: m.depth,
                init: m.init.clone(),
                reads,
                write,
            })
            .collect();
        ld.net = std::mem::take(&mut self.g.net);
        let wide_muls = ld.net.wide_muls;
        if live_nodes(&ld) > MAX_LIVE_NODES {
            self.loc = Loc::default();
            return Err(vec![self.stop_diagnostic(Stop::TooLarge)]);
        }
        if !d.ports.iter().any(|p| p.dir == PortDir::Output) {
            self.diags.push(Diagnostic::warning(
                Stage::Synth,
                "NO_OUTPUTS",
                format!(
                    "el módulo '{}' no tiene salidas: nada de lo que calcula es observable y toda su lógica se elimina. \
                     Añade algún puerto `output`",
                    d.top
                ),
                Loc::default(),
            ));
        }
        let (logic, report) = ld.resolve().map_err(|l| vec![loop_diagnostic(&l)])?;
        let index: HashMap<&str, SigId> = d.signals.iter().enumerate().map(|(i, s)| (s.name.as_str(), i)).collect();
        for (sig, bits) in group_bits(d, &index, report.undriven.iter().map(|(n, _)| n.as_str())) {
            let s = &d.signals[sig];
            let what = bit_ranges(&s.name, s.width, &bits);
            let msg = if d.ports.iter().any(|p| p.signal == sig) {
                format!("la salida '{what}' no recibe ningún valor: se fija a 0")
            } else {
                format!("'{what}' se usa pero nadie le asigna valor: se fija a 0")
            };
            self.diags.push(Diagnostic::warning(Stage::Synth, "UNDRIVEN", msg, s.loc));
        }
        for (sig, bits) in group_bits(d, &index, logic.latches.iter().map(|l| l.name.as_str())) {
            let s = &d.signals[sig];
            let what = bit_ranges(&s.name, s.width, &bits);
            let loc = bits
                .first()
                .and_then(|&b| match self.driver_of(sig, b) {
                    Driver::Process(p) => Some(d.processes[p as usize].loc),
                    _ => None,
                })
                .unwrap_or(s.loc);
            self.diags.push(Diagnostic::warning(
                Stage::Synth,
                "LATCH",
                format!(
                    "se infiere un latch para '{what}': hay caminos del `always` de la línea {} en los que no se le \
                     asigna valor y debe recordar el anterior. Dale un valor por defecto al principio del bloque, o \
                     completa el `else` o el `default` que falta",
                    loc.line
                ),
                loc,
            ));
        }
        for (sig, bits) in group_bits(d, &index, report.removed_regs.iter().map(String::as_str)) {
            let s = &d.signals[sig];
            let what = bit_ranges(&s.name, s.width, &bits);
            self.diags.push(Diagnostic::info(
                Stage::Synth,
                "REMOVED",
                format!("registro '{what}' eliminado: es constante, duplica a otro o ninguna salida depende de él"),
                s.loc,
            ));
        }
        self.diags.extend(multiplier_notes(&report, wide_muls));
        let gone: HashSet<&str> = report.removed_mems.iter().map(String::as_str).collect();
        for m in d.memories.iter().filter(|m| gone.contains(m.name.as_str())) {
            self.diags.push(Diagnostic::info(
                Stage::Synth,
                "REMOVED",
                format!("memoria '{}' eliminada: ninguna salida depende de su contenido", m.name),
                m.loc,
            ));
        }
        Ok(Lowered { logic, diagnostics: self.diags, removed_regs: report.removed_regs.len() })
    }

    /// Un reloj que no llega directamente de un pin se distribuye por rutas de datos y tiene desfase.
    fn warn_clocks(&mut self) {
        let mut inputs = HashSet::new();
        for p in self.d.ports.iter().filter(|p| p.dir == PortDir::Input) {
            inputs.extend((0..self.d.signals[p.signal].width).map(|b| self.sig_lit(p.signal, b).node()));
        }
        let mut seen = HashSet::new();
        for (edge, loc) in std::mem::take(&mut self.clocks) {
            if !seen.insert((edge.sig, edge.bit)) {
                continue;
            }
            let mut l = self.sig_lit(edge.sig, edge.bit);
            // Los alias en bucle (`a = b; b = a;`) no terminan: se acota y ya los detecta `resolve`.
            for _ in 0..MAX_CLOCK_HOPS {
                match self.g.net.node(l.node()) {
                    Node::Wire(Some(n)) => l = n,
                    _ => break,
                }
            }
            let undriven = l.is_const() || matches!(self.g.net.node(l.node()), Node::Wire(_));
            if inputs.contains(&l.node()) || undriven {
                continue;
            }
            let s = &self.d.signals[edge.sig];
            let name = bit_name(&s.name, edge.bit, s.width);
            self.diags.push(Diagnostic::warning(
                Stage::Synth,
                "DERIVED_CLOCK",
                format!(
                    "'{name}' se usa como reloj pero lo genera lógica interna, no un pin: puede tener glitches y \
                     desfase. Es preferible un único reloj con habilitación: `always @(posedge clk) if (tick) …`"
                ),
                loc,
            ));
        }
    }
}

/// Avisa de los productos que no han ido a un DSP pese a estar activados.
pub(crate) fn multiplier_notes(report: &ResolveReport, wide: usize) -> Vec<Diagnostic> {
    let info = |msg| Diagnostic::info(Stage::Synth, "MUL_IN_LUTS", msg, Loc::default());
    let count =
        |n: usize| if n == 1 { "una multiplicación se hace".into() } else { format!("{n} multiplicaciones se hacen") };
    let mut notes = Vec::new();
    if let Some((a, b)) = report.spilled_muls.first() {
        let n = count(report.spilled_muls.len());
        notes.push(info(format!("{n} con LUT4 (la mayor, de {a}×{b} bits) porque no quedan bloques DSP libres")));
    }
    if wide > 0 {
        let n = count(wide);
        notes
            .push(info(format!("{n} con LUT4 porque algún factor tiene más de los {DSP_WIDTH} bits de un bloque DSP")));
    }
    notes
}

fn loop_diagnostic(l: &CombLoop) -> Diagnostic {
    let loc = l.wires.first().map_or(Loc::default(), |w| w.1);
    // `resolve` da los cables del consumidor al productor; se muestran en el sentido de los datos.
    let mut names: Vec<&str> = Vec::new();
    for (n, _) in l.wires.first().into_iter().chain(l.wires.iter().skip(1).rev()) {
        if !n.is_empty() && !names.contains(&n.as_str()) {
            names.push(n);
        }
    }
    let chain = match names.first() {
        None => "una señal que depende de sí misma".to_string(),
        Some(first) => {
            let omitted = names.len() > MAX_LOOP_NAMES;
            let shown: Vec<&str> = names.iter().copied().take(MAX_LOOP_NAMES).collect();
            format!("{}{} -> {first}", shown.join(" -> "), if omitted { " -> …" } else { "" })
        }
    };
    Diagnostic::error(
        Stage::Synth,
        "COMB_LOOP",
        format!(
            "bucle combinacional: {chain}. Una señal no puede depender de sí misma sin pasar por un registro; rompe el \
             ciclo con un `always @(posedge clk)` o elimina la dependencia"
        ),
        loc,
    )
}

/// Agrupa nombres de bit (`pc[3]`) por señal.
fn group_bits<'n>(
    d: &Design,
    index: &HashMap<&str, SigId>,
    names: impl Iterator<Item = &'n str>,
) -> BTreeMap<SigId, BTreeSet<u32>> {
    let mut out: BTreeMap<SigId, BTreeSet<u32>> = BTreeMap::new();
    for n in names {
        let vector = || {
            let (name, bit) = n.strip_suffix(']')?.rsplit_once('[')?;
            Some((*index.get(name)?, bit.parse().ok()?))
        };
        let scalar = index.get(n).filter(|&&s| d.signals[s].width == 1).map(|&s| (s, 0));
        if let Some((sig, bit)) = scalar.or_else(vector) {
            out.entry(sig).or_default().insert(bit);
        }
    }
    out
}

/// Puertas alcanzables desde cualquier sumidero.
fn live_nodes(ld: &LogicDesign) -> usize {
    let mut seen = vec![false; ld.net.len()];
    let mut stack = Vec::new();
    ld.for_each_root(|l| stack.push(l.node()));
    let mut count = 0;
    while let Some(n) = stack.pop() {
        if std::mem::replace(&mut seen[n as usize], true) {
            continue;
        }
        count += usize::from(matches!(ld.net.node(n), Node::And(..) | Node::Carry { .. } | Node::Sum { .. }));
        stack.extend(ld.net.operands(n).into_iter().flatten().map(Lit::node));
    }
    count
}
