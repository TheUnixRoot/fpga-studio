//! Mapeo tecnológico: AIG → `LUT4` por enumeración de cortes con prioridad.
//!
//! 1. Pasada orientada a **profundidad** (mínimo número de niveles LUT/BRAM).
//! 2. Dos pasadas de **flujo de área** y dos de **área local exacta** respetando el tiempo requerido.
//! 3. Emisión de celdas absorbiendo inversores en las tablas de verdad.
//!
//! Los nodos `Carry` y `Sum` son opacos para los cortes: sus cadenas se emiten como [`CarryChain`], con la LUT de
//! cada `p` en el mismo slot. Las memorias lógicas se reparten en bloques físicos de 8 Kbit con 2 lecturas + 1 escritura.

use crate::error::{Diagnostic, Loc, Stage};
use crate::logic::{CarrySlot, Chain, Lit, LogicDesign, Node};
use crate::netlist::*;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

const MAX_CUTS: usize = 8;
/// Retardo de una lectura asíncrona de BRAM en unidades de nivel LUT.
const BRAM_LEVELS: f32 = 2.5;
/// Factores → producto de un DSP sin registro de salida.
const DSP_LEVELS: f32 = 3.5;
/// Cadena de acarreo: entrada desde la LUT propia o desde el tejido general, salto y salida a la suma.
const CARRY_ENTRY_LEVELS: f32 = 0.15;
const CARRY_FABRIC_LEVELS: f32 = 0.5;
const CARRY_HOP_LEVELS: f32 = 0.07;
const CARRY_SUM_LEVELS: f32 = 0.55;
/// Cota de nodos AND: muy por encima de lo que cabe en el chip más grande.
pub const MAX_AIG_NODES: usize = 100_000;
/// Señales (y bits en total) que se ofrecen al analizador lógico. Con miles de señales generadas en bucle
/// la captura, su JSON y el VCD ocuparían cientos de MB.
pub const MAX_SIGNALS: usize = 4096;
pub const MAX_SIGNAL_BITS: usize = 1 << 16;
/// Trabajo máximo de las pasadas de área exacta. Un cono sin nodos compartidos (una cadena larga) se
/// recorre entero por cada uno de sus nodos: sin cota el coste es cuadrático.
const EXACT_FUEL: u64 = 30_000_000;
/// Capacidad de un bloque BRAM en bits.
pub const BRAM_BITS: u32 = 8192;
/// Puertos de lectura por bloque BRAM.
pub const BRAM_READ_PORTS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cut {
    leaves: [u32; 4],
    n: u8,
    tt: u16,
    arrival: f32,
    flow: f32,
}

const VAR_TT: [u16; 4] = [0xAAAA, 0xCCCC, 0xF0F0, 0xFF00];

impl Cut {
    fn trivial(node: u32) -> Self {
        Cut { leaves: [node, 0, 0, 0], n: 1, tt: VAR_TT[0], arrival: 0.0, flow: 0.0 }
    }
    fn leaves(&self) -> &[u32] {
        &self.leaves[..self.n as usize]
    }
    /// Reexpresa la tabla sobre las hojas de `to` (superconjunto ordenado).
    fn expand(&self, to: &[u32]) -> u16 {
        let mut pos = [0usize; 4];
        for (i, l) in self.leaves().iter().enumerate() {
            pos[i] = to.iter().position(|x| x == l).unwrap_or(0);
        }
        let mut out = 0u16;
        for idx in 0..16usize {
            let mut src = 0;
            for (i, p) in pos.iter().enumerate().take(self.n as usize) {
                src |= (idx >> p & 1) << i;
            }
            out |= (self.tt >> src & 1) << idx;
        }
        out
    }
    /// Elimina hojas de las que la función no depende.
    fn shrink(&mut self) {
        let mut i = 0;
        while i < self.n as usize {
            let v = VAR_TT[i];
            let sh = 1 << i;
            let hi = (self.tt & v) >> sh;
            if hi != self.tt & !v {
                i += 1;
                continue;
            }
            let old = *self;
            for k in i..self.n as usize - 1 {
                self.leaves[k] = self.leaves[k + 1];
            }
            self.n -= 1;
            self.leaves[self.n as usize] = 0;
            let mut out = 0u16;
            for idx in 0..16usize {
                let low = idx & (sh - 1);
                let src = low | (idx >> i << (i + 1)) & 15;
                out |= (old.tt >> src & 1) << idx;
            }
            self.tt = out;
        }
        // Normaliza las variables no usadas para que la tabla sea independiente de ellas.
        let m = 1usize << self.n;
        let mut out = 0u16;
        for idx in 0..16usize {
            out |= (self.tt >> (idx & (m - 1)) & 1) << idx;
        }
        self.tt = out;
    }
    fn is_alias(&self) -> bool {
        self.n <= 1
    }
}

fn merge_leaves(a: &Cut, b: &Cut) -> Option<([u32; 4], u8)> {
    let (mut i, mut j, mut n) = (0, 0, 0);
    let mut out = [0u32; 4];
    let (la, lb) = (a.leaves(), b.leaves());
    while i < la.len() || j < lb.len() {
        if n == 4 {
            return None;
        }
        let x = match (la.get(i), lb.get(j)) {
            (Some(&p), Some(&q)) if p == q => {
                i += 1;
                j += 1;
                p
            }
            (Some(&p), Some(&q)) if p < q => {
                i += 1;
                p
            }
            (_, Some(&q)) => {
                j += 1;
                q
            }
            (Some(&p), None) => {
                i += 1;
                p
            }
            (None, None) => break,
        };
        out[n] = x;
        n += 1;
    }
    Some((out, n as u8))
}

/// Objetivo del mapeo tecnológico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Goal {
    /// Mínima profundidad (máximo `Fmax`) y, a igualdad de profundidad, mínima área.
    #[default]
    Speed,
    /// Mínimo número de LUT4 aunque aumente la profundidad.
    Area,
}

struct Mapper<'a> {
    d: &'a LogicDesign,
    goal: Goal,
    n: usize,
    cuts: Vec<Vec<Cut>>,
    best: Vec<Cut>,
    refs: Vec<u32>,
    est_refs: Vec<f32>,
    required: Vec<f32>,
    /// Para cada dato de lectura asíncrona: (memoria, puerto).
    mem_src: HashMap<u32, (usize, usize)>,
    /// DSP sin registro de salida al que pertenece cada bit de producto.
    mul_src: HashMap<u32, usize>,
    chains: Vec<Chain>,
    roots: Vec<Lit>,
    /// Trabajo que queda para el área exacta (nodos visitados al referenciar cortes).
    fuel: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    Depth,
    Flow,
    Exact,
}

impl<'a> Mapper<'a> {
    fn new(d: &'a LogicDesign, goal: Goal) -> Self {
        let n = d.net.len();
        let mut mem_src = HashMap::new();
        for (m, mem) in d.mems.iter().enumerate() {
            for (p, r) in mem.reads.iter().enumerate() {
                if r.clk.is_none() {
                    mem_src.extend(r.data.iter().map(|b| (b.node(), (m, p))));
                }
            }
        }
        let mut roots = Vec::new();
        d.for_each_root(|l| roots.push(l));
        // Las sumas sueltas no llegan aquí: `LogicDesign::resolve` las devuelve a puertas.
        let chains = d.net.chains().0;
        chains.iter().for_each(|c| for_each_chain_pin(c, |l| roots.push(l)));
        let mut fan = vec![0u32; n];
        for i in 0..n {
            if let Node::And(a, b) = d.net.node(i as u32) {
                fan[a.node() as usize] += 1;
                fan[b.node() as usize] += 1;
            }
        }
        for r in &roots {
            fan[r.node() as usize] += 1;
        }
        Mapper {
            d,
            goal,
            n,
            cuts: vec![Vec::new(); n],
            best: (0..n as u32).map(Cut::trivial).collect(),
            refs: vec![0; n],
            est_refs: fan.iter().map(|&f| f.max(1) as f32).collect(),
            required: vec![f32::INFINITY; n],
            mem_src,
            mul_src: d.net.product_sources(),
            chains,
            roots,
            fuel: EXACT_FUEL,
        }
    }
    fn is_and(&self, n: u32) -> bool {
        matches!(self.d.net.node(n), Node::And(..))
    }
    /// Entradas de un nodo opaco y niveles que añade cada una. La `p` de un acarreo siempre pasa por una LUT.
    fn opaque_inputs(&self, i: u32, mut f: impl FnMut(Lit, f32)) {
        let in_chain = |ci: Lit| matches!(self.d.net.node(ci.node()), Node::Carry { .. });
        let entry = |ci: Lit| if in_chain(ci) { 0.0 } else { CARRY_FABRIC_LEVELS };
        let lut = |p: Lit| {
            let aliased = !self.is_and(p.node()) || self.best[p.node() as usize].is_alias();
            CARRY_ENTRY_LEVELS + if aliased { 1.0 } else { 0.0 }
        };
        match self.d.net.node(i) {
            Node::Carry { p, di, ci } => {
                f(p, lut(p) + CARRY_HOP_LEVELS);
                f(di, CARRY_FABRIC_LEVELS + CARRY_HOP_LEVELS);
                f(ci, entry(ci) + CARRY_HOP_LEVELS);
            }
            Node::Sum { p, ci } => {
                f(p, lut(p) + CARRY_SUM_LEVELS);
                f(ci, entry(ci) + CARRY_SUM_LEVELS);
            }
            _ => {
                if let Some(&(m, p)) = self.mem_src.get(&i) {
                    self.d.mems[m].reads[p].addr.iter().for_each(|&l| f(l, BRAM_LEVELS));
                } else if let Some(&m) = self.mul_src.get(&i) {
                    let m = &self.d.net.muls[m];
                    m.a.bits.iter().chain(&m.b.bits).for_each(|&l| f(l, DSP_LEVELS));
                }
            }
        }
    }
    fn eval_cost(&self, c: &mut Cut, node: u32) {
        let mut arr = 0f32;
        let mut flow = 0f32;
        for &l in c.leaves() {
            arr = arr.max(self.best[l as usize].arrival);
            flow += self.best[l as usize].flow;
        }
        let own = if c.is_alias() { 0.0 } else { 1.0 };
        c.arrival = arr + own;
        c.flow = (flow + own) / self.est_refs[node as usize];
    }
    fn ref_cut(&mut self, c: &Cut) -> u32 {
        let mut area = !c.is_alias() as u32;
        let mut stack: Vec<u32> = c.leaves().to_vec();
        while let Some(l) = stack.pop() {
            self.fuel = self.fuel.saturating_sub(1);
            self.refs[l as usize] += 1;
            if self.refs[l as usize] == 1 && self.is_and(l) {
                let b = self.best[l as usize];
                area += !b.is_alias() as u32;
                stack.extend_from_slice(b.leaves());
            }
        }
        area
    }
    fn deref_cut(&mut self, c: &Cut) -> u32 {
        let mut area = !c.is_alias() as u32;
        let mut stack: Vec<u32> = c.leaves().to_vec();
        while let Some(l) = stack.pop() {
            self.fuel = self.fuel.saturating_sub(1);
            self.refs[l as usize] -= 1;
            if self.refs[l as usize] == 0 && self.is_and(l) {
                let b = self.best[l as usize];
                area += !b.is_alias() as u32;
                stack.extend_from_slice(b.leaves());
            }
        }
        area
    }
    fn run_pass(&mut self, pass: Pass) {
        let mut cands: Vec<(Cut, u32, u32)> = Vec::new();
        for i in 1..self.n as u32 {
            let (a, b) = match self.d.net.node(i) {
                Node::And(a, b) => (a, b),
                _ => {
                    let mut c = Cut::trivial(i);
                    let mut arrival = 0f32;
                    self.opaque_inputs(i, |l, d| arrival = arrival.max(self.best[l.node() as usize].arrival + d));
                    c.arrival = arrival;
                    self.best[i as usize] = c;
                    self.cuts[i as usize] = vec![c];
                    continue;
                }
            };
            let prev = self.best[i as usize];
            let first = pass == Pass::Depth;
            cands.clear();
            let (ca, cb) = (&self.cuts[a.node() as usize], &self.cuts[b.node() as usize]);
            for (x, cx) in ca.iter().enumerate() {
                for (y, cy) in cb.iter().enumerate() {
                    if let Some((leaves, n)) = merge_leaves(cx, cy) {
                        if cands.iter().any(|c| c.0.n == n && c.0.leaves == leaves) {
                            continue;
                        }
                        cands.push((Cut { leaves, n, tt: 0, arrival: 0.0, flow: 0.0 }, x as u32, y as u32));
                    }
                }
            }
            let mut list: Vec<Cut> = Vec::with_capacity(cands.len() + 1);
            for &(mut c, x, y) in &cands {
                let ta = ca[x as usize].expand(c.leaves()) ^ if a.inverted() { 0xFFFF } else { 0 };
                let tb = cb[y as usize].expand(c.leaves()) ^ if b.inverted() { 0xFFFF } else { 0 };
                c.tt = ta & tb;
                c.shrink();
                list.push(c);
            }
            if !first {
                list.push(prev);
            }
            for c in &mut list {
                self.eval_cost(c, i);
            }
            let req = self.required[i as usize];
            match pass {
                Pass::Depth => list.sort_by(|p, q| {
                    (p.arrival, p.flow, p.n).partial_cmp(&(q.arrival, q.flow, q.n)).unwrap_or(std::cmp::Ordering::Equal)
                }),
                _ => list.sort_by(|p, q| {
                    ((p.arrival > req) as u8, p.flow, p.arrival, p.n)
                        .partial_cmp(&((q.arrival > req) as u8, q.flow, q.arrival, q.n))
                        .unwrap_or(std::cmp::Ordering::Equal)
                }),
            }
            list.dedup_by(|p, q| p.leaves == q.leaves && p.n == q.n);
            let mut best = list[0];
            if pass == Pass::Exact && self.fuel == 0 {
                // El corte anterior sigue siendo válido y no exige recontar referencias.
                best = prev;
                self.eval_cost(&mut best, i);
            } else if pass == Pass::Exact {
                let used = self.refs[i as usize] > 0;
                if used {
                    self.deref_cut(&prev);
                }
                let mut best_key = (u32::MAX, f32::INFINITY);
                for c in list.iter().filter(|c| c.arrival <= req) {
                    let area = self.ref_cut(c);
                    self.deref_cut(c);
                    let key = (area, c.arrival);
                    if key < best_key {
                        best_key = key;
                        best = *c;
                    }
                }
                if used {
                    self.ref_cut(&best);
                }
            }
            self.best[i as usize] = best;
            list.truncate(MAX_CUTS);
            list.push(Cut::trivial(i));
            self.cuts[i as usize] = list;
        }
    }
    /// Recalcula referencias y tiempos requeridos del mapeo actual.
    fn cover(&mut self) {
        self.refs.iter_mut().for_each(|r| *r = 0);
        self.required.iter_mut().for_each(|r| *r = f32::INFINITY);
        let relax = if self.goal == Goal::Area { f32::INFINITY } else { 0.0 };
        let depth = relax + self.roots.iter().map(|l| self.best[l.node() as usize].arrival).fold(0f32, f32::max);
        for i in 0..self.roots.len() {
            let n = self.roots[i].node() as usize;
            self.refs[n] += 1;
            self.required[n] = self.required[n].min(depth);
        }
        for i in (1..self.n as u32).rev() {
            let req = self.required[i as usize];
            if self.refs[i as usize] == 0 {
                continue;
            }
            if !self.is_and(i) {
                let mut need = Vec::new();
                self.opaque_inputs(i, |l, d| need.push((l.node() as usize, req - d)));
                for (n, t) in need {
                    self.required[n] = self.required[n].min(t);
                }
                continue;
            }
            let c = self.best[i as usize];
            let own = if c.is_alias() { 0.0 } else { 1.0 };
            for &l in c.leaves() {
                self.refs[l as usize] += 1;
                let r = &mut self.required[l as usize];
                *r = r.min(req - own);
            }
        }
        for i in 0..self.n {
            // Mezcla de la estimación anterior con el número real de referencias.
            self.est_refs[i] = ((self.est_refs[i] + 2.0 * self.refs[i] as f32) / 3.0).max(1.0);
        }
    }
    /// Sigue alias (cortes de 0/1 hojas) hasta un nodo realmente emitido o una constante.
    fn canonical(&self, mut l: Lit) -> Lit {
        while self.is_and(l.node()) {
            let c = &self.best[l.node() as usize];
            if !c.is_alias() {
                break;
            }
            let v = c.tt & 1 == 1;
            l = if c.n == 0 { Lit::constant(v) } else { Lit::new(c.leaves[0], v) }.xor_inv(l.inverted());
        }
        l
    }
}

/// Recorre los literales que consume una cadena de acarreo.
fn for_each_chain_pin(c: &Chain, mut f: impl FnMut(Lit)) {
    f(c.ci);
    for s in &c.slots {
        f(s.p);
        f(s.di);
    }
}

/// Convierte un [`LogicDesign`] ya resuelto en la netlist física.
pub fn map_to_netlist(d: &LogicDesign, goal: Goal) -> Result<Netlist, Diagnostic> {
    map_with_fuel(d, goal, EXACT_FUEL)
}

fn map_with_fuel(d: &LogicDesign, goal: Goal, fuel: u64) -> Result<Netlist, Diagnostic> {
    let too_big = |what: String| Diagnostic::error(Stage::Synth, "TOO_LARGE", what, Loc::default());
    if d.net.len() > MAX_AIG_NODES {
        return Err(too_big(format!(
            "el diseño genera {} nodos lógicos (máximo {MAX_AIG_NODES}); no cabe en ninguno de los chips",
            d.net.len()
        )));
    }
    let mut m = Mapper::new(d, goal);
    m.fuel = fuel;
    for p in [Pass::Depth, Pass::Flow, Pass::Flow, Pass::Exact, Pass::Exact] {
        m.run_pass(p);
        m.cover();
    }
    Emitter::new(d, &m).emit()
}

struct Emitter<'a> {
    d: &'a LogicDesign,
    m: &'a Mapper<'a>,
    out: Netlist,
    /// Net que transporta cada nodo en polaridad positiva / negativa.
    nets: Vec<[Option<NetId>; 2]>,
}

impl<'a> Emitter<'a> {
    fn new(d: &'a LogicDesign, m: &'a Mapper<'a>) -> Self {
        let mut nets = vec![[None, None]; m.n];
        nets[0] = [Some(NET0), Some(NET1)];
        let out = Netlist {
            name: d.name.clone(),
            num_nets: 2,
            net_names: vec!["0".into(), "1".into()],
            ..Default::default()
        };
        Emitter { d, m, out, nets }
    }
    fn fresh(&mut self, name: String) -> NetId {
        let id = self.out.num_nets;
        self.out.num_nets += 1;
        self.out.net_names.push(name);
        id
    }
    fn source(&mut self, l: Lit, name: String) -> NetId {
        let id = self.fresh(name);
        self.nets[l.node() as usize][0] = Some(id);
        id
    }
    fn sink(&self, l: Lit) -> NetId {
        let l = self.m.canonical(l);
        // `emit` garantiza que todo sumidero tiene su polaridad; NET0 solo como red de seguridad.
        self.nets[l.node() as usize][l.inverted() as usize].unwrap_or(NET0)
    }
    fn emit(mut self) -> Result<Netlist, Diagnostic> {
        let d = self.d;
        for p in &d.ports {
            if p.dir == PortDir::Input {
                for (i, &b) in p.bits.iter().enumerate() {
                    self.source(b, bit_name(&p.name, i, p.bits.len()));
                }
            }
        }
        for r in &d.regs {
            self.source(r.q, r.name.clone());
        }
        for l in &d.latches {
            self.source(l.q, l.name.clone());
        }
        for mem in &d.mems {
            for (p, r) in mem.reads.iter().enumerate() {
                for (b, &l) in r.data.iter().enumerate() {
                    self.source(l, format!("{}.rd{p}[{b}]", mem.name));
                }
            }
        }
        let mut names: HashMap<Lit, String> = HashMap::new();
        for (name, bits) in &d.probes {
            for (i, &b) in bits.iter().enumerate() {
                let c = self.m.canonical(b);
                let nm = bit_name(name, i, bits.len());
                let slot = names.entry(c).or_insert_with(|| nm.clone());
                // Prefiere el nombre con menos jerarquía.
                if nm.matches('.').count() < slot.matches('.').count() {
                    *slot = nm;
                }
            }
        }
        let name_of =
            |node: u32, id: u32| names.get(&Lit::new(node, false)).cloned().unwrap_or_else(|| format!("n{id}"));
        for (i, m) in d.net.muls.iter().enumerate() {
            for (b, &l) in m.p.iter().enumerate() {
                let name = names.get(&l).cloned().unwrap_or_else(|| format!("dsp{i}.p[{b}]"));
                self.source(l, name);
            }
        }
        for n in self.m.chains.iter().flat_map(|c| &c.slots).flat_map(|s| s.sum.into_iter().chain(s.co)) {
            let name = name_of(n, self.out.num_nets);
            self.source(Lit::new(n, false), name);
        }

        // Nodos necesarios y polaridades exigidas por los sumideros que no son LUT.
        let n = self.m.n;
        let mut need = vec![[false; 2]; n];
        let mut used = vec![false; n];
        let mut want = |l: Lit| {
            let c = self.m.canonical(l);
            need[c.node() as usize][c.inverted() as usize] = true;
            used[c.node() as usize] = true;
        };
        d.for_each_root(&mut want);
        self.m.chains.iter().for_each(|c| for_each_chain_pin(c, &mut want));
        // Con acarreo de entrada 1 la suma del primer bit es `!p`: la da la XOR del slot en vez de otra LUT.
        let mut first_sum = vec![None; self.m.chains.len()];
        for (i, c) in self.m.chains.iter().enumerate().filter(|(_, c)| c.ci == Lit::TRUE) {
            let not_p = self.m.canonical(!c.slots[0].p);
            let have = self.nets[not_p.node() as usize][not_p.inverted() as usize];
            if c.slots[0].sum.is_none() && need[not_p.node() as usize][not_p.inverted() as usize] && have.is_none() {
                let id = self.out.num_nets;
                let net = self.fresh(names.get(&not_p).cloned().unwrap_or_else(|| format!("n{id}")));
                self.nets[not_p.node() as usize][not_p.inverted() as usize] = Some(net);
                first_sum[i] = Some(net);
            }
        }
        for i in (1..n as u32).rev() {
            if used[i as usize] && self.m.is_and(i) {
                for &l in self.m.best[i as usize].leaves() {
                    used[self.m.canonical(Lit::new(l, false)).node() as usize] = true;
                }
            }
        }
        for i in 1..n as u32 {
            if !used[i as usize] {
                continue;
            }
            let [pos, neg] = need[i as usize];
            let (inputs, tt) = if self.m.is_and(i) {
                let c = self.m.best[i as usize];
                let mut tt = c.tt;
                let mut ins = [NET0; 4];
                for (k, &l) in c.leaves().iter().enumerate() {
                    let cl = self.m.canonical(Lit::new(l, false));
                    let have = self.nets[cl.node() as usize];
                    let want = cl.inverted() as usize;
                    let (net, flip) = match (have[want], have[1 - want]) {
                        (Some(x), _) => (x, false),
                        (None, Some(x)) => (x, true),
                        (None, None) => (NET0, false),
                    };
                    if flip {
                        tt = flip_var(tt, k);
                    }
                    ins[k] = net;
                }
                (ins, tt)
            } else if neg {
                // Fuente que solo hace falta invertida: LUT inversora.
                let src = self.nets[i as usize][0].unwrap_or(NET0);
                ([src, NET0, NET0, NET0], VAR_TT[0])
            } else {
                continue;
            };
            let is_and = self.m.is_and(i);
            for inv in [false, true] {
                let wanted = if inv { neg } else { is_and && (pos || !neg) };
                if !wanted || self.nets[i as usize][inv as usize].is_some() {
                    continue;
                }
                let id = self.out.num_nets;
                let name = names.get(&Lit::new(i, inv)).cloned().unwrap_or_else(|| format!("n{id}"));
                let output = self.fresh(name);
                let (inputs, truth_table) = simplify_lut(inputs, if inv { !tt } else { tt });
                self.out.luts.push(Lut4 { inputs, truth_table, output, latch: false });
                self.nets[i as usize][inv as usize] = Some(output);
            }
        }

        self.emit_carries(&first_sum);
        for (i, m) in d.net.muls.iter().enumerate() {
            let v = |x: &[Lit]| x.iter().map(|&l| self.sink(l)).collect::<Vec<_>>();
            let named = names.get(&m.p[0]).map(|n| n.strip_suffix("[0]").unwrap_or(n).to_string());
            let dsp = Dsp {
                name: named.unwrap_or_else(|| format!("dsp{i}")),
                a: v(&m.a.bits),
                b: v(&m.b.bits),
                a_signed: m.a.signed,
                b_signed: m.b.signed,
                p: v(&m.p),
                clk: m.clk.map(|c| self.sink(c)),
                rst: m.rst.map(|r| self.sink(r)).filter(|&r| r != NET0),
            };
            self.out.dsps.push(dsp);
        }
        for r in &d.regs {
            let dff = Dff {
                clk: self.sink(r.clk),
                rst: r.rst.map(|x| self.sink(x)),
                rst_val: r.rst_val,
                d: self.sink(r.d),
                q: self.sink(r.q),
                init: r.init,
            };
            self.out.dffs.push(dff);
        }
        for l in &d.latches {
            let lut = Lut4 {
                inputs: [self.sink(l.d), NET0, NET0, NET0],
                truth_table: VAR_TT[0],
                output: self.sink(l.q),
                latch: true,
            };
            self.out.luts.push(lut);
        }
        for mi in 0..d.mems.len() {
            self.emit_memory(mi)?;
        }
        for p in &d.ports {
            let nets: Vec<NetId> = p.bits.iter().map(|&b| self.sink(b)).collect();
            self.out.ports.push(TopPort { name: p.name.clone(), dir: p.dir, nets });
        }
        self.emit_signals();
        distinguish_names(&mut self.out);
        Ok(self.out)
    }
    /// Emite las cadenas en tramos de `max_carry` slots; cada tramo toma su acarreo del anterior por el tejido.
    fn emit_carries(&mut self, first_sum: &[Option<NetId>]) {
        let lut_of: HashMap<NetId, usize> = self.out.luts.iter().enumerate().map(|(i, l)| (l.output, i)).collect();
        let mut taken = HashSet::new();
        let net = |e: &Self, n: u32| e.nets[n as usize][0].unwrap_or(NET0);
        for (chain, &first) in self.m.chains.iter().zip(first_sum) {
            let mut ci = self.sink(chain.ci);
            for (k, part) in chain.slots.chunks(self.d.net.max_carry().max(1)).enumerate() {
                let mut bits = Vec::with_capacity(part.len());
                for CarrySlot { p, di, co, sum } in part {
                    let p = self.sink(*p);
                    // Una LUT solo puede estar en un slot y una fuente necesita atravesar la suya.
                    let own = lut_of.get(&p).copied();
                    let lut = own.filter(|&l| taken.insert(l)).unwrap_or_else(|| {
                        let output = self.fresh(format!("n{}", self.out.num_nets));
                        let copy = own.map(|l| &self.out.luts[l]);
                        let (inputs, truth_table) =
                            copy.map_or(([p, NET0, NET0, NET0], VAR_TT[0]), |l| (l.inputs, l.truth_table));
                        self.out.luts.push(Lut4 { inputs, truth_table, output, latch: false });
                        self.out.luts.len() - 1
                    });
                    let (sum, co) = (sum.map(|n| net(self, n)), co.map(|n| net(self, n)));
                    bits.push(CarryBit { lut, di: self.sink(*di), sum, co });
                }
                if let (0, Some(b)) = (k, bits.first_mut()) {
                    b.sum = b.sum.or(first);
                }
                let next = bits.last().and_then(|b| b.co);
                self.out.carries.push(CarryChain { ci, bits });
                ci = next.unwrap_or(NET0);
            }
        }
    }
    /// Señales del analizador lógico: los puertos y después las internas en orden de declaración, hasta
    /// los topes `MAX_SIGNALS` y `MAX_SIGNAL_BITS`.
    fn emit_signals(&mut self) {
        let d = self.d;
        let mut seen = HashSet::new();
        let mut room = MAX_SIGNAL_BITS;
        let ports = d.ports.iter().map(|p| (&p.name, &p.bits));
        for (name, bits) in ports.chain(d.probes.iter().map(|(n, b)| (n, b))) {
            if bits.is_empty() || !seen.insert(name) {
                continue;
            }
            let v: Option<Vec<Probe>> = bits
                .iter()
                .map(|&b| {
                    let c = self.m.canonical(b);
                    let have = self.nets[c.node() as usize];
                    let want = c.inverted() as usize;
                    match (have[want], have[1 - want]) {
                        (Some(net), _) => Some(Probe { net, inverted: false }),
                        (None, Some(net)) => Some(Probe { net, inverted: true }),
                        _ => None,
                    }
                })
                .collect();
            if let Some(bits) = v {
                if self.out.signals.len() == MAX_SIGNALS || bits.len() > room {
                    self.out.hidden_signals += 1;
                    continue;
                }
                room -= bits.len();
                self.out.signals.push(NamedSignal { name: name.clone(), bits });
            }
        }
    }
    fn emit_memory(&mut self, mi: usize) -> Result<(), Diagnostic> {
        let mem = &self.d.mems[mi];
        let depth = mem.depth.max(1);
        let slots = depth.next_power_of_two().max(256);
        if slots > BRAM_BITS {
            return Err(Diagnostic::error(
                Stage::Synth,
                "MEM_TOO_DEEP",
                format!("la memoria '{}' tiene {depth} palabras; el máximo por BRAM es {BRAM_BITS}", mem.name),
                Loc::default(),
            ));
        }
        let lane = (BRAM_BITS / slots).clamp(1, 32);
        let lanes = mem.width.div_ceil(lane);
        let groups = mem.reads.len().div_ceil(BRAM_READ_PORTS).max(1);
        let write = mem.write.as_ref().map(|w| {
            let v = |x: &[Lit]| x.iter().map(|&l| self.sink(l)).collect::<Vec<_>>();
            BramWritePort { clk: self.sink(w.clk), en: self.sink(w.en), addr: v(&w.addr), data: v(&w.data) }
        });
        let mut blocks = Vec::new();
        for g in 0..groups {
            for ln in 0..lanes {
                let off = ln * lane;
                let width = lane.min(mem.width - off);
                let rng = off as usize..(off + width) as usize;
                let read_ports = mem
                    .reads
                    .iter()
                    .skip(g * BRAM_READ_PORTS)
                    .take(BRAM_READ_PORTS)
                    .map(|r| BramReadPort {
                        addr: r.addr.iter().map(|&l| self.sink(l)).collect(),
                        data: r.data[rng.clone()].iter().map(|&l| self.sink(l)).collect(),
                        clk: r.clk.map(|c| self.sink(c)),
                    })
                    .collect();
                let mask = if width == 32 { u32::MAX } else { (1 << width) - 1 };
                let idx = self.out.brams.len();
                blocks.push(idx);
                let many = groups * lanes as usize > 1;
                self.out.brams.push(Bram {
                    name: if many { format!("{}#{}", mem.name, blocks.len() - 1) } else { mem.name.clone() },
                    width,
                    depth,
                    read_ports,
                    write_port: write
                        .as_ref()
                        .map(|w| BramWritePort { data: w.data[rng.clone()].to_vec(), ..w.clone() }),
                    init_data: (0..depth as usize)
                        .map(|a| (mem.init.get(a).copied().unwrap_or(0) >> off) as u32 & mask)
                        .collect(),
                    memory: self.out.memories.len(),
                    bit_offset: off,
                });
            }
        }
        self.out.memories.push(MemoryInfo { name: mem.name.clone(), width: mem.width, depth, blocks });
        Ok(())
    }
}

/// Deja un nombre distinto en cada net: quien los muestra los usa para identificarlos. El identificador
/// escapado `\x[0] ` se escribiría igual que el bit 0 de `x`, así que conserva su barra; en cualquier otra
/// repetición (un `n19` del usuario y otro generado) el segundo pasa a ser `n19~2`.
fn distinguish_names(n: &mut Netlist) {
    let mut seen = HashSet::new();
    if n.net_names.iter().all(|name| seen.insert(name.as_str())) {
        return;
    }
    let mut uses: HashMap<String, u32> = HashMap::new();
    for name in &n.net_names {
        *uses.entry(name.clone()).or_default() += 1;
    }
    for s in n.signals.iter().filter(|s| s.bits.len() == 1 && s.name.ends_with(']')) {
        let name = &mut n.net_names[s.bits[0].net as usize];
        if *name == s.name && uses.get(name.as_str()).is_some_and(|&n| n > 1) {
            name.insert(0, '\\');
        }
    }
    let mut seen = HashSet::new();
    for name in &mut n.net_names {
        let base = name.len();
        for k in 2.. {
            if seen.insert(name.clone()) {
                break;
            }
            name.truncate(base);
            let _ = write!(name, "~{k}");
        }
    }
}

fn bit_name(name: &str, bit: usize, width: usize) -> String {
    if width == 1 {
        name.to_string()
    } else {
        format!("{name}[{bit}]")
    }
}

/// Tabla con la variable `k` invertida.
fn flip_var(tt: u16, k: usize) -> u16 {
    let v = VAR_TT[k];
    let sh = 1 << k;
    (tt & v) >> sh | (tt & !v) << sh
}

/// Compacta entradas repetidas o constantes que hayan surgido al resolver alias.
fn simplify_lut(inputs: [NetId; 4], tt: u16) -> ([NetId; 4], u16) {
    let mut uniq: Vec<NetId> = Vec::new();
    for &i in &inputs {
        if i > NET1 && !uniq.contains(&i) {
            uniq.push(i);
        }
    }
    let mut out = 0u16;
    for idx in 0..16usize {
        let mut src = 0;
        for (k, &i) in inputs.iter().enumerate() {
            let v = match uniq.iter().position(|&u| u == i) {
                Some(p) => idx >> p & 1,
                None => (i == NET1) as usize,
            };
            src |= v << k;
        }
        out |= (tt >> src & 1) << idx;
    }
    let mut ins = [NET0; 4];
    ins[..uniq.len()].copy_from_slice(&uniq);
    (ins, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logic::*;

    /// Evalúa el AIG de referencia para una asignación de entradas.
    fn eval_aig(d: &LogicDesign, vals: &HashMap<u32, bool>) -> Vec<bool> {
        let mut v = vec![false; d.net.len()];
        for i in 1..d.net.len() as u32 {
            v[i as usize] = match d.net.node(i) {
                Node::And(a, b) => (v[a.node() as usize] ^ a.inverted()) && (v[b.node() as usize] ^ b.inverted()),
                _ => vals.get(&i).copied().unwrap_or(false),
            };
        }
        v
    }

    fn random_design(seed: u64) -> LogicDesign {
        let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut rnd = move |m: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s % m) as usize
        };
        let mut d = LogicDesign::new("rnd");
        let ins: Vec<Lit> = (0..8).map(|_| d.net.input()).collect();
        let mut pool = ins.clone();
        for _ in 0..60 {
            let a = pool[rnd(pool.len() as u64)].xor_inv(rnd(2) == 1);
            let b = pool[rnd(pool.len() as u64)].xor_inv(rnd(2) == 1);
            let c = pool[rnd(pool.len() as u64)];
            let r = match rnd(4) {
                0 => d.net.and(a, b),
                1 => d.net.xor(a, b),
                2 => d.net.mux(c, a, b),
                _ => d.net.or(a, b),
            };
            pool.push(r);
        }
        let outs: Vec<Lit> = pool.iter().rev().take(6).map(|l| l.xor_inv(rnd(2) == 1)).collect();
        d.ports.push(LPort { name: "i".into(), dir: PortDir::Input, bits: ins });
        d.ports.push(LPort { name: "o".into(), dir: PortDir::Output, bits: outs });
        d.resolve().expect("sin bucles").0
    }

    fn check_random(seed: u64, fuel: u64) {
        let d = random_design(seed);
        let nl = map_with_fuel(&d, if seed % 2 == 0 { Goal::Area } else { Goal::Speed }, fuel).expect("mapea");
        let order = nl.topo_order().expect("acíclica");
        for x in 0..256usize {
            let vals: HashMap<u32, bool> =
                d.ports[0].bits.iter().enumerate().map(|(i, l)| (l.node(), x >> i & 1 == 1)).collect();
            let v = eval_aig(&d, &vals);
            let mut nets = vec![false; nl.num_nets as usize];
            nets[1] = true;
            for (i, &n) in nl.ports[0].nets.iter().enumerate() {
                nets[n as usize] = x >> i & 1 == 1;
            }
            for c in &order {
                if let CombCell::Lut(i) = c {
                    let l = &nl.luts[*i];
                    let idx = l.inputs.iter().enumerate().fold(0, |s, (k, &n)| s | (nets[n as usize] as usize) << k);
                    nets[l.output as usize] = l.eval(idx);
                }
            }
            for (l, &n) in d.ports[1].bits.iter().zip(&nl.ports[1].nets) {
                assert_eq!(v[l.node() as usize] ^ l.inverted(), nets[n as usize], "semilla {seed} entrada {x}");
            }
        }
    }

    /// `expand` y `shrink` frente a la evaluación directa de la función sobre los valores de las hojas.
    #[test]
    fn cut_expand_and_shrink_preserve_the_function() {
        let value = |c: &Cut, leaf: &dyn Fn(u32) -> bool| {
            let idx = c.leaves().iter().enumerate().fold(0, |s, (i, &l)| s | (leaf(l) as usize) << i);
            c.tt >> idx & 1 == 1
        };
        let all = [10u32, 20, 30, 40];
        for subset in 0..16usize {
            let leaves: Vec<u32> = (0..4).filter(|i| subset >> i & 1 == 1).map(|i| all[i]).collect();
            let mut c = Cut { n: leaves.len() as u8, ..Cut::trivial(0) };
            c.leaves = [0; 4];
            c.leaves[..leaves.len()].copy_from_slice(&leaves);
            for seed in 0..500u32 {
                c.tt = (seed.wrapping_mul(0x9E37_79B1) >> 11) as u16;
                if seed % 5 == 0 {
                    c.tt = VAR_TT[seed as usize / 5 % 4] ^ if seed % 2 == 0 { 0xFFFF } else { 0 };
                }
                // Como todas las tablas del mapeador: independiente de las variables que no son hojas.
                c.tt = c.expand(&leaves);
                let wide = Cut { leaves: all, n: 4, tt: c.expand(&all), ..c };
                let mut small = c;
                small.shrink();
                for x in 0..16u32 {
                    let leaf = |l: u32| x >> (l / 10 - 1) & 1 == 1;
                    assert_eq!(value(&wide, &leaf), value(&c, &leaf));
                    assert_eq!(value(&small, &leaf), value(&c, &leaf));
                }
                // Queda lo mínimo, ordenado y con la tabla repetida en las variables libres.
                assert!(small.leaves().windows(2).all(|w| w[0] < w[1]));
                for (i, v) in VAR_TT.iter().enumerate() {
                    let depends = (small.tt & v) >> (1 << i) != small.tt & !v;
                    assert_eq!(depends, i < small.n as usize, "tabla {:04x}", small.tt);
                }
            }
        }
    }

    /// Las referencias que la pasada de área exacta mantiene de forma incremental son las reales.
    #[test]
    fn exact_area_keeps_reference_counts() {
        for seed in 1..40 {
            let d = random_design(seed);
            for goal in [Goal::Speed, Goal::Area] {
                let mut m = Mapper::new(&d, goal);
                m.run_pass(Pass::Depth);
                m.cover();
                for p in [Pass::Flow, Pass::Exact, Pass::Exact] {
                    m.run_pass(p);
                    let kept = m.refs.clone();
                    m.cover();
                    if p == Pass::Exact {
                        assert_eq!(kept, m.refs, "semilla {seed}");
                    }
                }
            }
        }
    }

    #[test]
    fn mapping_preserves_function() {
        (1..150).for_each(|seed| check_random(seed, EXACT_FUEL));
    }

    /// La pasada de área exacta puede quedarse sin combustible en cualquier nodo.
    #[test]
    fn running_out_of_fuel_keeps_function_and_references() {
        for seed in 1..100 {
            check_random(seed, seed * 37 % 1500);
        }
        for seed in 1..40 {
            let d = random_design(seed);
            for (goal, fuel) in [(Goal::Speed, 0), (Goal::Area, seed * 31)] {
                let mut m = Mapper::new(&d, goal);
                m.run_pass(Pass::Depth);
                m.cover();
                m.fuel = fuel;
                for _ in 0..2 {
                    m.run_pass(Pass::Exact);
                    let kept = m.refs.clone();
                    m.cover();
                    assert_eq!(kept, m.refs, "semilla {seed} combustible {fuel}");
                }
                assert_eq!(m.fuel, 0);
            }
        }
    }

    #[test]
    fn adder32_uses_two_luts_per_bit() {
        let mut d = LogicDesign::new("add");
        let a: Vec<Lit> = (0..32).map(|_| d.net.input()).collect();
        let b: Vec<Lit> = (0..32).map(|_| d.net.input()).collect();
        let sub = d.net.input();
        let mut c = sub;
        let mut s = Vec::new();
        for i in 0..32 {
            let y = d.net.xor(b[i], sub);
            let (x, co) = d.net.full_adder(a[i], y, c);
            s.push(x);
            c = co;
        }
        d.ports.push(LPort { name: "a".into(), dir: PortDir::Input, bits: a });
        d.ports.push(LPort { name: "b".into(), dir: PortDir::Input, bits: b });
        d.ports.push(LPort { name: "sub".into(), dir: PortDir::Input, bits: vec![sub] });
        d.ports.push(LPort { name: "s".into(), dir: PortDir::Output, bits: s });
        let (d, _) = d.resolve().expect("sin bucles");
        let area = map_to_netlist(&d, Goal::Area).expect("mapea").luts.len();
        let speed = map_to_netlist(&d, Goal::Speed).expect("mapea").luts.len();
        assert!(area <= 66, "{area} LUT4 en modo área");
        assert!(speed <= 100, "{speed} LUT4 en modo velocidad");
    }

    #[test]
    fn loop_and_undriven_are_reported() {
        let mut d = LogicDesign::new("loop");
        let w = d.net.wire("a", Loc::new(3, 1));
        assert!(d.net.connect(w, !w));
        assert!(!d.net.connect(w, Lit::TRUE));
        d.ports.push(LPort { name: "o".into(), dir: PortDir::Output, bits: vec![w] });
        let e = d.resolve().expect_err("debe detectar el bucle");
        assert_eq!(e.wires, vec![("a".to_string(), Loc::new(3, 1))]);
        let mut d = LogicDesign::new("und");
        let w = d.net.wire("x", Loc::new(1, 1));
        d.ports.push(LPort { name: "o".into(), dir: PortDir::Output, bits: vec![w] });
        let (_, r) = d.resolve().expect("sin bucles");
        assert_eq!(r.undriven.len(), 1);
    }
}
