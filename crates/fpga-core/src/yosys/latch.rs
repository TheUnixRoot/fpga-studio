//! Reconocimiento de latches implementados como lazos combinacionales.
//!
//! `synth_ice40` materializa cada latch como una LUT realimentada (`q = en ? d : q`). Aquí se buscan
//! los ciclos del grafo y se corta cada uno por un cable cuya función siguiente sea **monótona
//! creciente** en su propio valor (nunca `q' = !q`, luego no puede oscilar) y que pueda escribirse.
//! Los demás ciclos se dejan intactos: `LogicDesign::resolve` los denuncia como `COMB_LOOP`.

use super::Wire;
use crate::logic::{LLatch, Lit, LogicNet, Node};
use std::collections::{HashMap, HashSet};

const NONE: u32 = u32::MAX;
/// Variables de las tablas de verdad del cono (la 0 es el propio latch).
const MAX_VARS: usize = 11;
const WORDS: usize = 1 << (MAX_VARS - 6);
const MAX_CONE: usize = 4096;
const MAX_ROUNDS: usize = 16;
/// Cota global de nodos visitados al analizar conos.
const FUEL: usize = 2_000_000;

type Table = [u64; WORDS];

fn var_table(v: usize) -> Table {
    const LOW: [u64; 6] = [
        0xAAAA_AAAA_AAAA_AAAA,
        0xCCCC_CCCC_CCCC_CCCC,
        0xF0F0_F0F0_F0F0_F0F0,
        0xFF00_FF00_FF00_FF00,
        0xFFFF_0000_FFFF_0000,
        0xFFFF_FFFF_0000_0000,
    ];
    match LOW.get(v) {
        Some(&w) => [w; WORDS],
        None => std::array::from_fn(|i| if i >> (v - 6) & 1 == 1 { u64::MAX } else { 0 }),
    }
}

struct Graph<'a> {
    net: &'a LogicNet,
    wires: &'a [Wire],
    /// Índice de cable de cada nodo `Wire`.
    wire_of: &'a HashMap<u32, usize>,
}

impl Graph<'_> {
    fn wire(&self, n: u32) -> Option<usize> {
        self.wire_of.get(&n).copied()
    }
    fn children(&self, n: u32) -> [Option<Lit>; 3] {
        match self.net.node(n) {
            Node::Wire(_) => [self.wire(n).and_then(|w| self.wires[w].driver), None, None],
            _ => self.net.operands(n),
        }
    }
    /// Componente fuertemente conexa de cada nodo que está en algún ciclo; 0 para el resto (Tarjan iterativo).
    fn cycles(&self) -> Vec<u32> {
        let n = self.net.len();
        let (mut index, mut low, mut comp) = (vec![0u32; n], vec![0u32; n], vec![NONE; n]);
        let (mut open, mut calls): (Vec<u32>, Vec<(u32, usize)>) = (Vec::new(), Vec::new());
        let (mut next, mut ncomp) = (1u32, 1u32);
        for root in 0..n as u32 {
            if index[root as usize] != 0 {
                continue;
            }
            calls.push((root, 0));
            while let Some(&mut (v, ref mut k)) = calls.last_mut() {
                let vi = v as usize;
                if *k == 0 {
                    index[vi] = next;
                    low[vi] = next;
                    next += 1;
                    open.push(v);
                }
                if let Some(&kid) = self.children(v).get(*k) {
                    *k += 1;
                    if let Some(c) = kid.map(|l| l.node()) {
                        if index[c as usize] == 0 {
                            calls.push((c, 0));
                        } else if comp[c as usize] == NONE {
                            low[vi] = low[vi].min(index[c as usize]);
                        }
                    }
                    continue;
                }
                calls.pop();
                if let Some(&(p, _)) = calls.last() {
                    low[p as usize] = low[p as usize].min(low[vi]);
                }
                if low[vi] == index[vi] {
                    let alone = open.last() == Some(&v) && !self.children(v).iter().flatten().any(|l| l.node() == v);
                    let id = if alone { 0 } else { ncomp };
                    ncomp += u32::from(!alone);
                    while let Some(m) = open.pop() {
                        comp[m as usize] = id;
                        if m == v {
                            break;
                        }
                    }
                }
            }
        }
        comp
    }
    /// ¿Se comporta el lazo a través de `w` como un latch? Con `shallow`, los demás cables del ciclo
    /// se tratan como entradas libres (lazo directo de una sola celda).
    fn is_latch(&self, comp: &[u32], w: usize, shallow: bool, fuel: &mut usize) -> bool {
        let Some(root) = self.wires[w].driver else { return false };
        let q = self.wires[w].lit.node();
        let mut tables: Vec<Table> = vec![var_table(0)];
        // `None` = abierto; `Some(i)` = calculado en `tables[i]`.
        let mut slot: HashMap<u32, Option<usize>> = HashMap::from([(q, Some(0))]);
        let mut vars = 1;
        let mut closed = root.node() == q;
        let mut stack = vec![root.node()];
        while let Some(&n) = stack.last() {
            let table = match slot.get(&n) {
                Some(Some(_)) => {
                    stack.pop();
                    continue;
                }
                Some(None) => {
                    let get = |l: Option<Lit>| -> Table {
                        let l = l.unwrap_or(Lit::TRUE);
                        let t = slot.get(&l.node()).copied().flatten().map_or([0; WORDS], |i| tables[i]);
                        t.map(|x| if l.inverted() { !x } else { x })
                    };
                    let [a, b, c] = self.children(n).map(get);
                    match self.net.node(n) {
                        Node::Carry { .. } => std::array::from_fn(|i| a[i] & c[i] | !a[i] & b[i]),
                        Node::Sum { .. } => std::array::from_fn(|i| a[i] ^ b[i]),
                        _ => std::array::from_fn(|i| a[i] & b[i]),
                    }
                }
                None => {
                    // Las entradas del cono son los cables y fuentes ajenos al ciclo: las puertas internas
                    // de una celda se expanden para no perder la correlación entre ellas.
                    let boundary = match self.net.node(n) {
                        Node::And(..) | Node::Carry { .. } | Node::Sum { .. } => false,
                        Node::Wire(_) => shallow || comp.get(n as usize) != comp.get(q as usize),
                        _ => true,
                    };
                    if !boundary {
                        if *fuel == 0 || slot.len() > MAX_CONE {
                            return false;
                        }
                        *fuel -= 1;
                        slot.insert(n, None);
                        for k in self.children(n).into_iter().flatten() {
                            closed |= k.node() == q;
                            match slot.get(&k.node()) {
                                Some(None) => return false,
                                Some(_) => {}
                                None => stack.push(k.node()),
                            }
                        }
                        continue;
                    }
                    if n == 0 {
                        [0; WORDS]
                    } else if vars == MAX_VARS {
                        return false;
                    } else {
                        vars += 1;
                        var_table(vars - 1)
                    }
                }
            };
            stack.pop();
            slot.insert(n, Some(tables.len()));
            tables.push(table);
        }
        let Some(t) = slot.get(&root.node()).copied().flatten().map(|i| tables[i]) else { return false };
        const EVEN: u64 = 0x5555_5555_5555_5555;
        let mut writable = false;
        for x in t {
            let x = if root.inverted() { !x } else { x };
            let (d0, d1) = (x & EVEN, x >> 1 & EVEN);
            if d0 & !d1 != 0 {
                return false;
            }
            writable |= d0 != d1 ^ EVEN;
        }
        closed && writable
    }
}

/// Sustituye los lazos con forma de latch por [`LLatch`]. Devuelve estos y el número de cables que siguen
/// formando parte de algún ciclo.
pub(super) fn cut_latch_loops(
    net: &mut LogicNet,
    wires: &mut [Wire],
    wire_of: &HashMap<u32, usize>,
) -> (Vec<LLatch>, usize) {
    let mut latches = Vec::new();
    let mut fuel = FUEL;
    let mut remaining = 0;
    for _ in 0..MAX_ROUNDS {
        let mut cut = Vec::new();
        {
            let g = Graph { net, wires, wire_of };
            let comp = g.cycles();
            let comp_of = |w: usize| comp[wires[w].lit.node() as usize];
            let mut cyclic: Vec<usize> = (0..wires.len()).filter(|&w| comp_of(w) != 0).collect();
            remaining = cyclic.len();
            // Se prefiere cortar por una señal con nombre del usuario.
            cyclic.sort_by_key(|&w| !wires[w].public);
            for shallow in [true, false] {
                let mut done = HashSet::new();
                for &w in &cyclic {
                    if (shallow || !done.contains(&comp_of(w))) && g.is_latch(&comp, w, shallow, &mut fuel) {
                        done.insert(comp_of(w));
                        cut.push(w);
                    }
                }
                if !cut.is_empty() {
                    break;
                }
            }
        }
        if cut.is_empty() {
            break;
        }
        cut.sort_unstable();
        for w in cut {
            let q = net.input();
            if let Some(d) = wires[w].driver.replace(q) {
                latches.push(LLatch { name: wires[w].name.clone(), d, q });
            }
        }
    }
    (latches, remaining)
}
