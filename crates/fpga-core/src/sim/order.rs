//! Orden de evaluación de un grafo de nodos combinacionales y barrido dirigido por eventos.

use std::ops::Range;

const NO_LOOP: u32 = u32::MAX;

/// Conjunto de posiciones pendientes de evaluar.
#[derive(Debug, Clone, Default)]
pub(super) struct DirtySet {
    words: Vec<u64>,
}

impl DirtySet {
    pub fn new(len: usize) -> Self {
        DirtySet { words: vec![0; len.div_ceil(64)] }
    }
    pub fn insert(&mut self, i: usize) {
        self.words[i / 64] |= 1 << (i % 64);
    }
    fn remove(&mut self, i: usize) {
        self.words[i / 64] &= !(1 << (i % 64));
    }
    /// Primera posición pendiente `>= from`.
    pub fn next(&self, from: usize) -> Option<usize> {
        let mut w = from / 64;
        let mut cur = self.words.get(w)? & (u64::MAX << (from % 64));
        while cur == 0 {
            w += 1;
            cur = *self.words.get(w)?;
        }
        Some(w * 64 + cur.trailing_zeros() as usize)
    }
}

#[derive(Debug, Clone)]
struct Loop {
    range: Range<usize>,
    max_passes: u64,
}

/// Componentes fuertemente conexas en orden topológico. Las posiciones de una componente cíclica son
/// contiguas y se iteran hasta el punto fijo antes de continuar con las siguientes.
#[derive(Debug, Clone, Default)]
pub(super) struct Plan {
    loops: Vec<Loop>,
    /// Bucle al que pertenece cada posición, o `NO_LOOP`.
    loop_of: Vec<u32>,
}

impl Plan {
    /// Devuelve el plan y la permutación `posición -> nodo`. Dentro de un ciclo se respeta el orden de
    /// los índices originales. `weight(n)` acota las pasadas necesarias para que converja.
    pub fn new(succ: &[Vec<u32>], weight: impl Fn(usize) -> u64) -> (Plan, Vec<usize>) {
        let mut plan = Plan::default();
        let mut order = Vec::with_capacity(succ.len());
        for mut comp in components(succ).into_iter().rev() {
            comp.sort_unstable();
            let start = order.len();
            let cyclic = comp.len() > 1 || comp.iter().any(|&n| succ[n].contains(&(n as u32)));
            let tag = if cyclic {
                let bound: u64 = comp.iter().map(|&n| weight(n)).sum();
                plan.loops.push(Loop { range: start..start + comp.len(), max_passes: 2 * bound + 16 });
                plan.loops.len() as u32 - 1
            } else {
                NO_LOOP
            };
            order.extend_from_slice(&comp);
            plan.loop_of.resize(order.len(), tag);
        }
        (plan, order)
    }

    pub fn in_loop(&self, pos: usize) -> bool {
        self.loop_of[pos] != NO_LOOP
    }

    /// Evalúa todo lo pendiente en orden. `eval` marca los sucesores afectados y devuelve su coste, que
    /// se descuenta de `budget`. `Err` contiene posiciones que no llegan a estabilizarse.
    pub fn sweep(
        &self,
        dirty: &mut DirtySet,
        budget: &mut u64,
        mut eval: impl FnMut(usize, &mut DirtySet) -> u64,
    ) -> Result<(), Vec<usize>> {
        let mut pos = 0;
        while let Some(p) = dirty.next(pos) {
            let Some(l) = self.loops.get(self.loop_of[p] as usize) else {
                dirty.remove(p);
                *budget = budget.saturating_sub(eval(p, dirty));
                pos = p + 1;
                continue;
            };
            let pending = |d: &DirtySet, from: usize| d.next(from).filter(|&q| q < l.range.end);
            let mut cur = p;
            let mut passes = 0;
            loop {
                if let Some(q) = pending(dirty, cur) {
                    dirty.remove(q);
                    *budget = budget.saturating_sub(eval(q, dirty));
                    cur = q + 1;
                    continue;
                }
                cur = l.range.start;
                if pending(dirty, cur).is_none() {
                    break;
                }
                passes += 1;
                if passes > l.max_passes || *budget == 0 {
                    let mut bad = Vec::new();
                    while let Some(q) = pending(dirty, cur).filter(|_| bad.len() < super::MAX_REPORTED) {
                        bad.push(q);
                        cur = q + 1;
                    }
                    return Err(bad);
                }
            }
            pos = l.range.end;
        }
        Ok(())
    }
}

/// Algoritmo de Tarjan sin recursión: componentes en orden topológico inverso.
fn components(succ: &[Vec<u32>]) -> Vec<Vec<usize>> {
    const UNSEEN: u32 = u32::MAX;
    let n = succ.len();
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut out = Vec::new();
    let mut next = 0;
    let mut calls: Vec<(usize, usize)> = Vec::new();
    // Las raíces se recorren al revés para que, tras invertir el resultado, los nodos
    // independientes queden en su orden original.
    for root in (0..n).rev() {
        if index[root] != UNSEEN {
            continue;
        }
        calls.push((root, 0));
        while let Some((v, edge)) = calls.last_mut() {
            let v = *v;
            if *edge == 0 {
                index[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = succ[v].get(*edge) {
                *edge += 1;
                let w = w as usize;
                if index[w] == UNSEEN {
                    calls.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            calls.pop();
            if let Some(&(parent, _)) = calls.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut comp = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                out.push(comp);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn components_are_ordered_and_loops_contiguous() {
        // 3 -> 0 -> {1 <-> 4} -> 2, y 5 con lazo propio.
        let succ = vec![vec![1], vec![4], vec![], vec![0], vec![1, 2], vec![5]];
        let (plan, order) = Plan::new(&succ, |_| 1);
        let pos = |n: usize| order.iter().position(|&x| x == n).unwrap();
        assert!(pos(3) < pos(0) && pos(0) < pos(1) && pos(4) == pos(1) + 1 && pos(4) < pos(2));
        let looped: Vec<bool> = (0..6).map(|n| plan.in_loop(pos(n))).collect();
        assert_eq!(looped, [false, true, false, false, true, true]);
    }

    #[test]
    fn long_chains_do_not_recurse() {
        let n = 300_000;
        let succ: Vec<Vec<u32>> = (0..n).map(|i| if i + 1 < n { vec![i as u32 + 1] } else { vec![] }).collect();
        let (_, order) = Plan::new(&succ, |_| 1);
        assert!(order.iter().copied().eq(0..n));
    }

    #[test]
    fn sweep_detects_oscillation_and_converges_otherwise() {
        let (plan, _) = Plan::new(&[vec![1], vec![0]], |_| 1);
        let mut dirty = DirtySet::new(2);
        dirty.insert(0);
        let mut budget = 1_000_000;
        let bad = plan.sweep(&mut dirty, &mut budget, |p, d| {
            d.insert(1 - p);
            1
        });
        assert!(bad.is_err());
        let mut left = 5;
        let ok = plan.sweep(&mut dirty, &mut budget, |p, d| {
            left -= 1;
            if left > 0 {
                d.insert(1 - p);
            }
            1
        });
        assert_eq!((ok, left), (Ok(()), 0));
    }
}
