//! Selección entre ramas mutuamente excluyentes (`if`/`case`/`?:`).
//!
//! Un [`Switch`] describe qué rama está activa; [`Gates::select`] mezcla los valores que cada rama
//! propone eligiendo entre cadena de multiplexores, árbol de decisión o suma de productos, después de
//! compartir sumadores y desplazadores entre ramas.

use super::gates::{const_u64, reversed, Cmp, EqConst, Gates, Op, OpKind};
use crate::logic::Lit;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Hasta este número de ramas se estudia por parejas si las condiciones son excluyentes.
const MAX_PAIRWISE: usize = 64;
const MAX_PAIRWISE_CUBES: usize = 1024;
const MAX_TREE_WORK: usize = 2_000_000;
/// Reparto recursivo de operandos (`a + (c ? x + y : x - y)`...).
const MAX_SHARE_LEVEL: u32 = 3;
/// A partir de aquí no merece la pena buscar operaciones compartibles.
const MAX_SHARE_CLASSES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TNode {
    Leaf(u32),
    Split { sel: Lit, lo: u32, hi: u32 },
}

/// Patrón constante de un `case` sobre un sujeto de hasta 64 bits.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cube {
    pub arm: u32,
    pub value: u64,
    /// Bits que se comparan.
    pub mask: u64,
}

impl Cube {
    fn overlaps(&self, o: &Cube) -> bool {
        (self.value ^ o.value) & self.mask & o.mask == 0
    }
}

/// Selector de `n` ramas más la rama por defecto (índice `n`).
#[derive(Debug)]
pub(super) struct Switch {
    /// Condición *one-hot* de cada rama; `FALSE` si es inalcanzable.
    pub sels: Vec<Lit>,
    /// Condiciones originales, en orden de prioridad.
    conds: Vec<Lit>,
    /// Diagrama de decisión sobre los bits del sujeto (los hijos preceden a los padres).
    tree: Option<Vec<TNode>>,
}

/// Conjunto de ramas que proponen el mismo valor.
#[derive(Debug, Clone)]
pub(super) struct Class {
    pub arms: Vec<u32>,
    /// Incluye además todas las ramas que no aparecen en ninguna clase. Si ninguna clase lo hace, esas
    /// ramas son «indiferentes».
    pub rest: bool,
    pub val: Vec<Lit>,
}

/// Participación de una clase en un sumador compartido.
struct AddMember {
    class: usize,
    b: Vec<Lit>,
    cin: Lit,
    /// Comparador que se obtendrá del acarreo: posición en el valor, polaridad y signo.
    cmp: Option<(usize, bool, bool)>,
}

impl Switch {
    pub fn reachable(&self, arm: usize) -> bool {
        self.sels.get(arm).is_some_and(|&s| s != Lit::FALSE)
    }

    /// Cadena de prioridad `if (c0) … else if (c1) … else …`.
    pub fn from_conds(g: &mut Gates, conds: Vec<Lit>) -> Self {
        let recs: Vec<Option<EqConst>> = conds.iter().map(|&c| g.eq_const(c).cloned()).collect();
        if conds.len() > 1 {
            if let Some(cubes) = same_subject(&recs) {
                if let Some(subject) = recs[0].as_ref().map(|r| r.subject.clone()) {
                    return Self::from_cubes(g, &subject, &cubes, conds.len());
                }
            }
        }
        let disjoint = |i: usize, j: usize| match (&recs[i], &recs[j]) {
            (Some(x), Some(y)) => x.subject == y.subject && !x.values.iter().any(|v| y.values.contains(v)),
            _ => false,
        };
        let pairwise = conds.len() <= MAX_PAIRWISE;
        let sels = priority(g, &conds, pairwise.then_some(|i, j| !disjoint(i, j)));
        Switch { sels, conds, tree: None }
    }

    /// `case` con patrones constantes. `subject.len() <= 64`.
    pub fn from_cubes(g: &mut Gates, subject: &[Lit], cubes: &[Cube], n: usize) -> Self {
        let tree = build_tree(g, subject, cubes, n as u32);
        let mut per_arm: Vec<Vec<Lit>> = vec![Vec::new(); n];
        for c in cubes {
            let bits: Vec<Lit> = (0..subject.len())
                .filter(|&i| c.mask >> i & 1 == 1)
                .map(|i| subject[i].xor_inv(c.value >> i & 1 == 0))
                .collect();
            let m = g.and_many(&bits);
            per_arm[c.arm as usize].push(m);
        }
        let conds: Vec<Lit> = per_arm.iter().map(|v| g.or_many(v)).collect();
        let mut first_owner: HashMap<u64, u32> = HashMap::new();
        let exact = cubes.iter().all(|c| {
            c.mask.count_ones() as usize == subject.len() && *first_owner.entry(c.value).or_insert(c.arm) == c.arm
        });
        let mut sels = if exact {
            let mut s = conds.clone();
            let any = g.or_many(&conds);
            s.push(!any);
            s
        } else {
            let mut of_arm: Vec<Vec<Cube>> = vec![Vec::new(); n];
            cubes.iter().for_each(|c| of_arm[c.arm as usize].push(*c));
            let overlap = |i: usize, j: usize| of_arm[i].iter().any(|x| of_arm[j].iter().any(|y| x.overlaps(y)));
            let pairwise = n <= MAX_PAIRWISE && cubes.len() <= MAX_PAIRWISE_CUBES;
            if pairwise {
                g.charge(cubes.len() * cubes.len() / 8);
            }
            priority(g, &conds, pairwise.then_some(overlap))
        };
        if let Some(t) = &tree {
            let live: HashSet<u32> =
                t.iter().filter_map(|n| if let TNode::Leaf(a) = n { Some(*a) } else { None }).collect();
            for (i, s) in sels.iter_mut().enumerate() {
                if !live.contains(&(i as u32)) {
                    *s = Lit::FALSE;
                }
            }
        }
        Switch { sels, conds, tree }
    }
}

/// Si todas las condiciones comparan el mismo sujeto con constantes, las reescribe como patrones.
fn same_subject(recs: &[Option<EqConst>]) -> Option<Vec<Cube>> {
    let subject = &recs.first()?.as_ref()?.subject;
    let mask = if subject.len() >= 64 { u64::MAX } else { (1u64 << subject.len()) - 1 };
    let mut out = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        let r = r.as_ref().filter(|r| r.subject == *subject)?;
        out.extend(r.values.iter().map(|&value| Cube { arm: i as u32, value, mask }));
    }
    Some(out)
}

/// Condiciones *one-hot* con prioridad (más la rama por defecto al final). `overlap(i, j)` indica si
/// dos condiciones pueden cumplirse a la vez; sin ella se supone que siempre.
fn priority(g: &mut Gates, conds: &[Lit], overlap: Option<impl Fn(usize, usize) -> bool>) -> Vec<Lit> {
    let mut sels = Vec::with_capacity(conds.len() + 1);
    let mut any = Lit::FALSE;
    for (i, &c) in conds.iter().enumerate() {
        let blocked = match &overlap {
            Some(f) => {
                let prev: Vec<Lit> = (0..i).filter(|&j| f(i, j)).map(|j| conds[j]).collect();
                g.or_many(&prev)
            }
            None => any,
        };
        sels.push(g.and(c, !blocked));
        if overlap.is_none() {
            any = g.or(any, c);
        }
    }
    sels.push(if overlap.is_some() { !g.or_many(conds) } else { !any });
    sels
}

struct TreeBuilder<'a> {
    subject: &'a [Lit],
    cubes: &'a [Cube],
    default: u32,
    nodes: Vec<TNode>,
    unique: HashMap<TNode, u32>,
    work: usize,
}

fn build_tree(g: &mut Gates, subject: &[Lit], cubes: &[Cube], default: u32) -> Option<Vec<TNode>> {
    let mut t = TreeBuilder { subject, cubes, default, nodes: Vec::new(), unique: HashMap::new(), work: 0 };
    let root = t.build((0..cubes.len() as u32).collect(), u64::MAX);
    // También se paga el árbol abandonado: miles de `case` con muchos comodines tardarían minutos.
    g.charge(t.work / 4);
    root.map(|_| t.nodes)
}

impl TreeBuilder<'_> {
    fn intern(&mut self, n: TNode) -> u32 {
        *self.unique.entry(n).or_insert_with(|| {
            self.nodes.push(n);
            self.nodes.len() as u32 - 1
        })
    }
    /// `pending`: bits del sujeto aún sin decidir. La profundidad está acotada por el ancho (64).
    /// La raíz es siempre el último nodo devuelto; `None` si se agota el presupuesto.
    fn build(&mut self, cands: Vec<u32>, pending: u64) -> Option<u32> {
        self.work += cands.len() + 1;
        if self.work > MAX_TREE_WORK || self.nodes.len() > 8 * self.cubes.len() + 64 {
            return None;
        }
        let Some(&first) = cands.first() else {
            return Some(self.intern(TNode::Leaf(self.default)));
        };
        let first = self.cubes[first as usize];
        if first.mask & pending == 0 {
            return Some(self.intern(TNode::Leaf(first.arm)));
        }
        let care = cands.iter().fold(0, |m, &c| m | self.cubes[c as usize].mask) & pending;
        let bit = 63 - care.leading_zeros();
        let pending = pending & !(1 << bit);
        let side = |v: u64| -> Vec<u32> {
            let keep = |c: &&u32| {
                let c = self.cubes[**c as usize];
                c.mask >> bit & 1 == 0 || c.value >> bit & 1 == v
            };
            cands.iter().filter(keep).copied().collect()
        };
        let sel = self.subject[bit as usize];
        if let Some(v) = sel.const_value() {
            return self.build(side(v as u64), pending);
        }
        let (lo, hi) = (side(0), side(1));
        drop(cands);
        let lo = self.build(lo, pending)?;
        let hi = self.build(hi, pending)?;
        Some(if lo == hi { lo } else { self.intern(TNode::Split { sel, lo, hi }) })
    }
}

/// Nodo del árbol tras fusionar las ramas de una misma clase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RNode {
    Any,
    Class(u32),
    Split(u32),
}

impl Gates {
    /// Valor de la rama activa. Las ramas sin clase son indiferentes.
    pub fn select(&mut self, sw: &Switch, classes: Vec<Class>) -> Vec<Lit> {
        self.select_level(sw, classes, 0)
    }

    fn select_level(&mut self, sw: &Switch, classes: Vec<Class>, level: u32) -> Vec<Lit> {
        let mut classes = dedup(classes);
        if classes.len() > 1 && level < MAX_SHARE_LEVEL && classes.len() <= MAX_SHARE_CLASSES {
            self.share_adders(sw, &mut classes, level);
            self.share_shifters(sw, &mut classes, level);
        }
        if classes.len() <= 1 {
            return classes.pop().map(|c| c.val).unwrap_or_default();
        }
        self.charge(classes.len() * classes[0].val.len());
        if sw.conds.len() <= 2 {
            return self.select_chain(sw, &classes);
        }
        if let Some(v) = self.select_tree(sw, &classes) {
            return v;
        }
        self.select_sum(sw, &classes)
    }

    fn select_chain(&mut self, sw: &Switch, classes: &[Class]) -> Vec<Lit> {
        let rest = classes.iter().find(|c| c.rest);
        let of = |arm: usize| classes.iter().find(|c| c.arms.contains(&(arm as u32))).or(rest).map(|c| &c.val);
        let n = sw.conds.len();
        let mut acc: Option<Vec<Lit>> = if sw.reachable(n) { of(n).cloned() } else { None };
        for i in (0..n).rev() {
            if let Some(v) = of(i).filter(|_| sw.reachable(i)) {
                acc = Some(match acc {
                    Some(e) => self.mux_vec(sw.conds[i], v, &e),
                    None => v.clone(),
                });
            }
        }
        acc.unwrap_or_else(|| classes[0].val.clone())
    }

    fn select_tree(&mut self, sw: &Switch, classes: &[Class]) -> Option<Vec<Lit>> {
        let tree = sw.tree.as_ref()?;
        self.charge(tree.len());
        let default = classes.iter().position(|c| c.rest).map_or(RNode::Any, |c| RNode::Class(c as u32));
        let mut class_of = vec![default; sw.sels.len()];
        for (ci, c) in classes.iter().enumerate() {
            for &a in &c.arms {
                class_of[a as usize] = RNode::Class(ci as u32);
            }
        }
        let mut red: Vec<RNode> = Vec::with_capacity(tree.len());
        let mut splits: Vec<(Lit, RNode, RNode)> = Vec::new();
        let mut unique: HashMap<(Lit, RNode, RNode), u32> = HashMap::new();
        for n in tree {
            red.push(match *n {
                TNode::Leaf(a) => class_of[a as usize],
                TNode::Split { sel, lo, hi } => match (red[lo as usize], red[hi as usize]) {
                    (RNode::Any, x) | (x, RNode::Any) => x,
                    (x, y) if x == y => x,
                    (x, y) => RNode::Split(*unique.entry((sel, x, y)).or_insert_with(|| {
                        splits.push((sel, x, y));
                        splits.len() as u32 - 1
                    })),
                },
            });
        }
        let root = match *red.last()? {
            RNode::Split(r) => r as usize,
            RNode::Class(c) => return Some(classes[c as usize].val.clone()),
            RNode::Any => return Some(classes[0].val.clone()),
        };
        // Con datos arbitrarios, el árbol solo compensa si es denso; con constantes casi siempre.
        let m = classes.len();
        let constant = classes.iter().all(|c| c.val.iter().all(|l| l.is_const()));
        if splits.len() > if constant { 2 * m + 2 } else { m + m / 4 } {
            return None;
        }
        // Un nodo cuyos dos hijos deciden sobre el mismo bit se resuelve como multiplexor de 4 entradas.
        let quad = |i: usize| match (splits[i].1, splits[i].2) {
            (RNode::Split(x), RNode::Split(y)) => {
                let (x, y) = (splits[x as usize], splits[y as usize]);
                (x.0 == y.0).then_some((x.0, [x.1, x.2, y.1, y.2]))
            }
            _ => None,
        };
        let mut needed = vec![false; splits.len()];
        needed[root] = true;
        for i in (0..splits.len()).rev().filter(|&i| i <= root) {
            if needed[i] {
                let kids = quad(i).map_or(vec![splits[i].1, splits[i].2], |(_, k)| k.to_vec());
                for k in kids {
                    if let RNode::Split(k) = k {
                        needed[k as usize] = true;
                    }
                }
            }
        }
        self.charge(splits.len() * classes[0].val.len());
        let mut vals: Vec<Vec<Lit>> = Vec::with_capacity(splits.len());
        for i in 0..splits.len() {
            let get = |r: RNode| match r {
                RNode::Split(s) => &vals[s as usize],
                RNode::Class(c) => &classes[c as usize].val,
                RNode::Any => &classes[0].val,
            };
            let v = if !needed[i] {
                Vec::new()
            } else if let Some((s0, k)) = quad(i) {
                let k = k.map(get);
                (0..k[0].len()).map(|b| self.mux4(splits[i].0, s0, k.map(|v| v[b]))).collect()
            } else {
                self.mux_vec(splits[i].0, get(splits[i].2), get(splits[i].1))
            };
            vals.push(v);
        }
        vals.into_iter().nth(root)
    }

    /// Suma de productos por bit, agrupando las ramas que aportan el mismo literal.
    fn select_sum(&mut self, sw: &Switch, classes: &[Class]) -> Vec<Lit> {
        let class_sel: Vec<Lit> = classes
            .iter()
            .map(|c| {
                let s: Vec<Lit> = c.arms.iter().map(|&a| sw.sels[a as usize]).collect();
                self.or_many(&s)
            })
            .collect();
        let mut memo: HashMap<Vec<u32>, Lit> = HashMap::new();
        let mut any_of = |g: &mut Gates, mut set: Vec<u32>| -> Lit {
            set.sort_unstable();
            if let Some(&l) = memo.get(&set) {
                return l;
            }
            let s: Vec<Lit> = set.iter().map(|&c| class_sel[c as usize]).collect();
            let l = g.or_many(&s);
            memo.insert(set, l);
            l
        };
        let w = classes[0].val.len();
        let mut out = Vec::with_capacity(w);
        for b in 0..w {
            let mut pairs: Vec<(Lit, u32)> = classes.iter().enumerate().map(|(i, c)| (c.val[b], i as u32)).collect();
            pairs.sort_unstable();
            let mut groups: Vec<(Lit, Vec<u32>)> = Vec::new();
            for (l, c) in pairs {
                match groups.last_mut() {
                    Some((g, set)) if *g == l => set.push(c),
                    _ => groups.push((l, vec![c])),
                }
            }
            // Una clase actúa como «en otro caso»: la que incluye el resto o, si no hay, la mayor.
            let other = groups
                .iter()
                .position(|(_, s)| s.iter().any(|&c| classes[c as usize].rest))
                .or_else(|| (0..groups.len()).max_by_key(|&i| (groups[i].1.len(), std::cmp::Reverse(i))))
                .unwrap_or(0);
            let (v_other, _) = groups.swap_remove(other);
            if let [(v, set)] = &groups[..] {
                let s = any_of(self, set.clone());
                out.push(self.mux(s, *v, v_other));
                continue;
            }
            let mut terms = Vec::with_capacity(groups.len() + 1);
            for (v, set) in groups.iter().filter(|(v, _)| *v != Lit::FALSE) {
                let s = any_of(self, set.clone());
                terms.push(self.and(s, *v));
            }
            if v_other != Lit::FALSE && !groups.is_empty() {
                let s = any_of(self, groups.iter().flat_map(|(_, s)| s.iter().copied()).collect());
                terms.push(self.and(!s, v_other));
            }
            out.push(if groups.is_empty() { v_other } else { self.or_many(&terms) });
        }
        out
    }

    /// `c ? a+b : a-b` (y variantes con `<`) → un único sumador con el segundo operando multiplexado.
    fn share_adders(&mut self, sw: &Switch, classes: &mut Vec<Class>, level: u32) {
        let mut done: Vec<Vec<Lit>> = Vec::new();
        let mut seed = 0;
        while seed < classes.len() {
            let ops: Vec<Option<(Rc<Op>, usize)>> = classes.iter().map(|c| self.find_op(&c.val)).collect();
            self.charge(classes.len() * classes[0].val.len());
            let Some((op, off)) = ops[seed].clone() else {
                seed += 1;
                continue;
            };
            let OpKind::Add { a, b, .. } = &op.kind else {
                seed += 1;
                continue;
            };
            let mut group: Vec<AddMember> = Vec::new();
            let mut common = a;
            for x in [a, b].into_iter().filter(|x| !done.contains(x)) {
                let g = self.adders_with(x, off, classes, &ops);
                if g.len() > group.len() {
                    (group, common) = (g, x);
                }
            }
            if group.len() < 2 {
                seed += 1;
                continue;
            }
            done.push(common.clone());
            let pick = |val: &dyn Fn(&AddMember) -> Vec<Lit>| -> Vec<Class> {
                group.iter().map(|m| Class { val: val(m), ..without_value(&classes[m.class]) }).collect()
            };
            let (bs, cins) = (pick(&|m| m.b.clone()), pick(&|m| vec![m.cin]));
            let b = self.select_level(sw, bs, level + 1);
            let cin = self.select_level(sw, cins, level + 1)[0];
            let sum = self.add(common, &b, cin);
            let len = classes[0].val.len();
            let mut merged = Class { arms: Vec::new(), rest: false, val: sum[off..off + len].to_vec() };
            for m in &group {
                match m.cmp {
                    Some((bit, inverted, signed)) => {
                        let lt = self.borrow_of(common, &b, cin, &sum, signed);
                        classes[m.class].val[bit] = lt.xor_inv(inverted);
                    }
                    None => {
                        let c = &mut classes[m.class];
                        merged.arms.append(&mut c.arms);
                        merged.rest |= c.rest;
                        c.val.clear();
                    }
                }
            }
            classes.retain(|c| !c.val.is_empty());
            classes.push(merged);
            let all = std::mem::take(classes);
            *classes = dedup(all);
            seed = 0;
            if classes.len() < 2 {
                return;
            }
        }
    }
    /// `a < ~b` a partir del sumador compartido `a + b + 1`.
    fn borrow_of(&mut self, a: &[Lit], b: &[Lit], cin: Lit, sum: &[Lit], signed: bool) -> Lit {
        match (a.last(), b.last(), sum.last()) {
            (Some(&sa), Some(&sb), Some(&ss)) if signed => {
                let same_sign = self.xor(sa, sb);
                self.mux(same_sign, ss, sa)
            }
            _ => !self.ripple(a, b, cin).1,
        }
    }
    /// Clases que pueden usar un sumador cuyo primer operando es `x`. Al menos una debe ser una suma.
    fn adders_with(&self, x: &[Lit], off: usize, classes: &[Class], ops: &[Option<(Rc<Op>, usize)>]) -> Vec<AddMember> {
        let mut out = Vec::new();
        for (class, op) in ops.iter().enumerate() {
            if let Some((op, o)) = op {
                if let (OpKind::Add { a, b, cin }, true) = (&op.kind, *o == off) {
                    if a == x {
                        out.push(AddMember { class, b: b.clone(), cin: *cin, cmp: None });
                    } else if b == x {
                        out.push(AddMember { class, b: a.clone(), cin: *cin, cmp: None });
                    }
                }
                continue;
            }
            // Resultado de `slt`: un único bit no constante que es un comparador.
            let mut live = classes[class].val.iter().enumerate().filter(|(_, l)| !l.is_const());
            if let (Some((bit, &l)), None) = (live.next(), live.next()) {
                if let Some((c, inverted)) = self.cmp_of(l) {
                    let Cmp { a, not_b, signed } = &*c;
                    if a == x {
                        let cmp = Some((bit, inverted, *signed));
                        out.push(AddMember { class, b: not_b.clone(), cin: Lit::TRUE, cmp });
                    }
                }
            }
        }
        out
    }

    /// Un único barril para los desplazamientos por la misma cantidad: el sentido se elige invirtiendo
    /// el orden de los bits de entrada y salida.
    fn share_shifters(&mut self, sw: &Switch, classes: &mut Vec<Class>, level: u32) {
        let mut done: Vec<Vec<Lit>> = Vec::new();
        loop {
            let ops: Vec<Option<Rc<Op>>> = classes
                .iter()
                .map(|c| self.find_op(&c.val).filter(|(op, off)| *off == 0 && op.out.len() == c.val.len()))
                .map(|f| f.map(|(op, _)| op))
                .collect();
            let amount_of = |op: &Option<Rc<Op>>| match op.as_ref().map(|o| &o.kind) {
                Some(OpKind::Shift { amount, .. }) => Some(amount.clone()),
                _ => None,
            };
            let Some(amount) = ops.iter().filter_map(amount_of).find(|a| !done.contains(a)) else { return };
            done.push(amount.clone());
            let members: Vec<(usize, &Op)> = ops
                .iter()
                .enumerate()
                .filter(|(_, o)| amount_of(o).as_ref() == Some(&amount))
                .filter_map(|(i, o)| o.as_deref().map(|o| (i, o)))
                .collect();
            if members.len() < 2 {
                continue;
            }
            let (mut inputs, mut fills) = (Vec::new(), Vec::new());
            let mut by_side = [false, true].map(|_| Class { arms: Vec::new(), rest: false, val: Vec::new() });
            for (i, op) in members {
                if let OpKind::Shift { input, fill, left, .. } = &op.kind {
                    let c = without_value(&classes[i]);
                    inputs.push(Class { val: input.clone(), ..c.clone() });
                    fills.push(Class { val: vec![*fill], ..c });
                    let side = &mut by_side[*left as usize];
                    side.arms.append(&mut classes[i].arms);
                    side.rest |= classes[i].rest;
                    classes[i].val.clear();
                }
            }
            let input = self.select_level(sw, inputs, level + 1);
            let fill = self.select_level(sw, fills, level + 1)[0];
            let core = self.extract(&input, &amount, input.len(), fill);
            classes.retain(|c| !c.val.is_empty());
            for (mut c, left) in by_side.into_iter().zip([false, true]) {
                if c.rest || !c.arms.is_empty() {
                    c.val = if left { reversed(&core) } else { core.clone() };
                    classes.push(c);
                }
            }
        }
    }
}

fn without_value(c: &Class) -> Class {
    Class { arms: c.arms.clone(), rest: c.rest, val: Vec::new() }
}

/// Une las clases con el mismo valor, conservando el orden de aparición.
fn dedup(classes: Vec<Class>) -> Vec<Class> {
    let mut seen: HashMap<Vec<Lit>, usize> = HashMap::with_capacity(classes.len());
    let mut out: Vec<Class> = Vec::with_capacity(classes.len());
    for mut c in classes {
        match seen.get(&c.val) {
            Some(&i) => {
                out[i].arms.append(&mut c.arms);
                out[i].rest |= c.rest;
            }
            None => {
                seen.insert(c.val.clone(), out.len());
                out.push(c);
            }
        }
    }
    out
}

/// Interpreta los patrones de un `case` como cubos si son constantes de hasta 64 bits.
pub(super) fn constant_cube(arm: usize, pattern: &[Lit], mask: Option<u64>) -> Option<Cube> {
    let full = if pattern.len() >= 64 { u64::MAX } else { (1u64 << pattern.len()) - 1 };
    const_u64(pattern).map(|value| Cube { arm: arm as u32, value, mask: mask.unwrap_or(full) & full })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Con comodines dispersos el árbol se abandona a medio construir, y ese trabajo también cuenta: miles
    /// de `casez` así tardaban 18 s sin llegar al límite.
    #[test]
    fn abandoned_trees_are_charged() {
        let subject: Vec<Lit> = (0..16).map(|i| Lit::new(i + 1, false)).collect();
        let mut x = 1u64;
        let mut random = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            x >> 48
        };
        let cubes: Vec<Cube> = (0..500)
            .map(|arm| {
                let mask = random();
                Cube { arm, value: random() & mask, mask }
            })
            .collect();
        let mut g = Gates::with_net(crate::logic::LogicNet::new());
        let before = g.work();
        assert!(build_tree(&mut g, &subject, &cubes, 500).is_none());
        assert!(g.work() - before > 10 * cubes.len(), "{}", g.work() - before);
    }
}
