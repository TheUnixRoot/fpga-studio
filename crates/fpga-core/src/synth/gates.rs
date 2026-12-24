//! Operadores vectoriales sobre el AIG: aritmética, comparaciones, desplazamientos y decodificadores.
//!
//! Los vectores son `&[Lit]` con el LSB primero. Además de construir lógica, [`Gates`] recuerda qué
//! literales son el resultado de un sumador, desplazador o comparador para que `select` pueda
//! compartir ese hardware entre ramas mutuamente excluyentes.

use crate::design::limits;
use crate::logic::{Lit, LogicNet, Node};
use std::collections::HashMap;
use std::rc::Rc;

/// Puertas solicitadas (creadas o no). Acota el tiempo aunque el *hashing* estructural las comparta todas.
/// Un soft-core pide unas 10 000, y un `case` de 18 000 ramas que llena el fuente máximo, 2,5 millones.
const MAX_WORK: usize = 12_000_000;
/// Cota de la comprobación exhaustiva de [`Gates::is_unsat`].
const UNSAT_MAX_INPUTS: usize = 12;
const UNSAT_MAX_NODES: usize = 16_384;

/// Motivo por el que se abandona la síntesis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    TooLarge,
    TooDeep,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpKind {
    /// `a + b + cin` (la resta es `a + ~b + 1`).
    Add { a: Vec<Lit>, b: Vec<Lit>, cin: Lit },
    /// Desplazamiento a la derecha de `input`; si `left`, entrada y salida están invertidas en orden.
    Shift { input: Vec<Lit>, amount: Vec<Lit>, fill: Lit, left: bool },
}

#[derive(Debug, Clone)]
pub(super) struct Op {
    pub kind: OpKind,
    pub out: Vec<Lit>,
}

/// `a < b`, calculado con la cadena de acarreo de `a + not_b + 1`.
#[derive(Debug, Clone)]
pub(super) struct Cmp {
    pub a: Vec<Lit>,
    pub not_b: Vec<Lit>,
    pub signed: bool,
}

/// El literal equivale a «`subject` vale alguno de `values`».
#[derive(Debug, Clone)]
pub(super) struct EqConst {
    pub subject: Rc<[Lit]>,
    pub values: Vec<u64>,
}

/// Posición de un operando en el cono de [`Gates::is_unsat`] y máscara que lo invierte.
type Place = (usize, u64);

#[derive(Clone, Copy)]
enum Gate {
    Leaf,
    And(Place, Place),
    Xor(Place, Place),
    /// `s ? t : e`
    Mux(Place, Place, Place),
}

pub(super) struct Gates {
    pub net: LogicNet,
    work: usize,
    ops: Vec<Rc<Op>>,
    op_of: HashMap<u32, (u32, u32)>,
    cmps: HashMap<Lit, Rc<Cmp>>,
    eqs: HashMap<Lit, EqConst>,
}

pub(super) fn reversed(v: &[Lit]) -> Vec<Lit> {
    v.iter().rev().copied().collect()
}

fn inverted(v: &[Lit]) -> Vec<Lit> {
    v.iter().map(|&l| !l).collect()
}

/// Valor de un vector totalmente constante de hasta 64 bits.
pub(super) fn const_u64(v: &[Lit]) -> Option<u64> {
    if v.len() > 64 {
        return None;
    }
    v.iter().enumerate().try_fold(0u64, |acc, (i, l)| l.const_value().map(|b| acc | (b as u64) << i))
}

fn within_limits(net: &LogicNet, work: usize) -> Result<(), Stop> {
    // Los productos para DSP cuentan como si ya fueran puertas: los que no quepan en el chip lo serán.
    if work > MAX_WORK || net.len() + net.deferred_nodes() > limits::MAX_LOGIC_NODES {
        Err(Stop::TooLarge)
    } else {
        Ok(())
    }
}

impl Gates {
    /// `net` es una red vacía ya configurada.
    pub fn with_net(net: LogicNet) -> Self {
        Gates { net, work: 0, ops: Vec::new(), op_of: HashMap::new(), cmps: HashMap::new(), eqs: HashMap::new() }
    }
    pub fn work(&self) -> usize {
        self.work
    }
    pub fn charge(&mut self, n: usize) {
        self.work = self.work.saturating_add(n);
    }
    /// Comprueba los límites de tamaño y de trabajo.
    pub fn check(&self) -> Result<(), Stop> {
        within_limits(&self.net, self.work)
    }

    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
        self.work += 1;
        self.net.and(a, b)
    }
    pub fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }
    pub fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        self.work += 3;
        self.net.xor(a, b)
    }
    pub fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
        match s.const_value() {
            Some(true) => t,
            Some(false) => e,
            None => {
                self.work += 3;
                self.net.mux(s, t, e)
            }
        }
    }
    pub fn and_many(&mut self, v: &[Lit]) -> Lit {
        self.work += v.len();
        self.net.and_many(v)
    }
    pub fn or_many(&mut self, v: &[Lit]) -> Lit {
        self.work += v.len();
        self.net.or_many(v)
    }
    pub fn xor_many(&mut self, v: &[Lit]) -> Lit {
        self.work += 3 * v.len();
        self.net.xor_many(v)
    }
    pub fn mux_vec(&mut self, s: Lit, t: &[Lit], e: &[Lit]) -> Vec<Lit> {
        t.iter().zip(e).map(|(&t, &e)| self.mux(s, t, e)).collect()
    }
    /// Multiplexor de 4 entradas. Con cuatro datos cualesquiera usa la forma de 2 LUT4 en lugar de 3.
    pub fn mux4(&mut self, s1: Lit, s0: Lit, d: [Lit; 4]) -> Lit {
        let distinct = (0..4).all(|i| !d[i].is_const() && (0..i).all(|j| d[i].node() != d[j].node()));
        if !distinct || s1.is_const() || s0.is_const() || s1.node() == s0.node() {
            let hi = self.mux(s0, d[3], d[2]);
            let lo = self.mux(s0, d[1], d[0]);
            return self.mux(s1, hi, lo);
        }
        let lo = self.mux(s0, d[1], d[0]);
        let first = self.mux(s1, s0, lo);
        let hi = self.mux(first, d[3], d[2]);
        self.mux(s1, hi, first)
    }

    // ---- Suma, resta y comparación ----

    /// Sumador con acarreo en cascada: `(suma, acarreo de salida)`.
    pub fn ripple(&mut self, a: &[Lit], b: &[Lit], cin: Lit) -> (Vec<Lit>, Lit) {
        self.work += 9 * a.len();
        let mut c = cin;
        let sum = a
            .iter()
            .zip(b)
            .map(|(&x, &y)| {
                let (s, co) = self.net.full_adder(x, y, c);
                c = co;
                s
            })
            .collect();
        (sum, c)
    }
    /// `a + b + cin`, recordado como operación compartible.
    pub fn add(&mut self, a: &[Lit], b: &[Lit], cin: Lit) -> Vec<Lit> {
        if cin == Lit::FALSE {
            if let Some((x, y, bit)) = self.carry_operand(a, b).or_else(|| self.carry_operand(b, a)) {
                return self.add(&x, &y, bit);
            }
        }
        let out = self.ripple(a, b, cin).0;
        self.record(OpKind::Add { a: a.to_vec(), b: b.to_vec(), cin }, &out);
        out
    }
    /// `(x + y) + z` con uno de los tres sumandos de un solo bit (`a + ~b + 1`, `a + b + cin`): ese bit
    /// entra como acarreo y sobra un sumador. Devuelve los otros dos y el bit.
    fn carry_operand(&self, inner: &[Lit], z: &[Lit]) -> Option<(Vec<Lit>, Vec<Lit>, Lit)> {
        let (op, _) = self.find_op(inner).filter(|(op, _)| op.out.len() == inner.len())?;
        let OpKind::Add { a: x, b: y, cin: Lit::FALSE } = &op.kind else { return None };
        let single_bit = |v: &[Lit]| match v.split_first() {
            Some((&b, high)) if b != Lit::FALSE && high.iter().all(|&l| l == Lit::FALSE) => Some(b),
            _ => None,
        };
        let split = |(p, q, r): (&[Lit], &[Lit], &[Lit])| single_bit(r).map(|b| (p.to_vec(), q.to_vec(), b));
        split((x, y, z)).or_else(|| split((x, z, y))).or_else(|| split((y, z, x)))
    }
    pub fn sub(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        self.add(a, &inverted(b), Lit::TRUE)
    }
    pub fn less(&mut self, a: &[Lit], b: &[Lit], signed: bool) -> Lit {
        self.work += 7 * a.len();
        let not_b = inverted(b);
        let mut c = Lit::TRUE;
        for (i, (&x, &y)) in a.iter().zip(&not_b).enumerate() {
            // En complemento a dos basta con invertir ambos signos.
            let flip = signed && i + 1 == a.len();
            let (x, y) = (x.xor_inv(flip), y.xor_inv(flip));
            // Misma estructura que `full_adder`, para que la cadena se comparta con la resta.
            c = self.net.carry_out(x, y, c);
        }
        let lt = !c;
        if !lt.is_const() && a.len() > 1 {
            self.cmps.entry(lt).or_insert_with(|| Rc::new(Cmp { a: a.to_vec(), not_b, signed }));
        }
        lt
    }
    pub fn equal(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let same: Vec<Lit> = a.iter().zip(b).map(|(&x, &y)| !self.xor(x, y)).collect();
        let r = self.and_many(&same);
        if !r.is_const() {
            for (subject, konst) in [(a, b), (b, a)] {
                if let Some(v) = const_u64(konst) {
                    self.eqs.entry(r).or_insert_with(|| EqConst { subject: subject.into(), values: vec![v] });
                }
            }
        }
        r
    }
    /// OR de un bit que conserva el conocimiento «`x == A || x == B`».
    pub fn or_cond(&mut self, a: Lit, b: Lit) -> Lit {
        let r = self.or(a, b);
        if let (Some(x), Some(y)) = (self.eqs.get(&a), self.eqs.get(&b)) {
            if x.subject == y.subject && x.values.len() + y.values.len() <= 64 && !r.is_const() {
                let mut values = x.values.clone();
                values.extend(&y.values);
                let rec = EqConst { subject: x.subject.clone(), values };
                self.eqs.entry(r).or_insert(rec);
            }
        }
        r
    }
    pub fn eq_const(&self, l: Lit) -> Option<&EqConst> {
        self.eqs.get(&l)
    }
    /// Comparador cuyo resultado es `l` (`false`) o su negado (`true`).
    pub fn cmp_of(&self, l: Lit) -> Option<(Rc<Cmp>, bool)> {
        self.cmps.get(&l).map(|c| (c.clone(), false)).or_else(|| self.cmps.get(&!l).map(|c| (c.clone(), true)))
    }

    fn record(&mut self, kind: OpKind, out: &[Lit]) {
        let Some(&msb) = out.last() else { return };
        if out.len() < 2 || msb.is_const() || self.find_op(out).is_some() {
            return;
        }
        let id = self.ops.len() as u32;
        for (i, l) in out.iter().enumerate().filter(|(_, l)| !l.is_const()) {
            self.op_of.entry(l.node()).or_insert((id, i as u32));
        }
        // El MSB identifica mejor la operación: el bit 0 de `a+b` y `a-b` es el mismo nodo.
        self.op_of.insert(msb.node(), (id, out.len() as u32 - 1));
        self.ops.push(Rc::new(Op { kind, out: out.to_vec() }));
    }
    /// Operación registrada tal que `val == out[offset..offset + val.len()]`.
    pub fn find_op(&self, val: &[Lit]) -> Option<(Rc<Op>, usize)> {
        let last = val.last().filter(|l| !l.is_const())?;
        let &(id, bit) = self.op_of.get(&last.node())?;
        let op = self.ops.get(id as usize)?;
        let end = bit as usize + 1;
        let off = end.checked_sub(val.len())?;
        (op.out.get(off..end)? == val).then(|| (op.clone(), off))
    }

    // ---- Producto ----

    /// Producto truncado al ancho de los operandos: en un DSP si el chip tiene y le va, o con puertas.
    pub fn mul(&mut self, a: &[Lit], b: &[Lit]) -> Result<Vec<Lit>, Stop> {
        if let Some(p) = self.net.dsp_multiply(a, b) {
            self.work += 10 * p.len();
            self.check()?;
            return Ok(p);
        }
        let (net, spent) = (&mut self.net, &mut self.work);
        net.array_multiply(a, b, |net, work| {
            *spent += work;
            within_limits(net, *spent)
        })
    }

    /// `(cociente, resto)` con un divisor de restauración: una resta y un multiplexor por bit.
    pub fn divide(&mut self, a: &[Lit], b: &[Lit], signed: bool) -> Result<(Vec<Lit>, Vec<Lit>), Stop> {
        let sign = |v: &[Lit]| v.last().copied().filter(|_| signed).unwrap_or(Lit::FALSE);
        let (na, nb) = (sign(a), sign(b));
        let (a, b) = (self.negate_if(na, a), self.negate_if(nb, b));
        // Un divisor constante acota el resto: cada resta solo necesita un bit más que él.
        let limit = match const_u64(&b) {
            Some(d @ 1..) => (64 - (d - 1).leading_zeros()) as usize,
            _ => a.len(),
        };
        let mut quotient = vec![Lit::FALSE; a.len()];
        let mut rem: Vec<Lit> = Vec::new();
        for (i, &bit) in a.iter().enumerate().rev() {
            rem.insert(0, bit);
            // El resto parcial tiene menos bits que `b` al principio: los que sobran de `b` deben ser 0.
            let (low, high) = b.split_at(rem.len());
            let (diff, no_borrow) = self.ripple(&rem, &inverted(low), Lit::TRUE);
            let too_big = self.or_many(high);
            let fits = self.and(no_borrow, !too_big);
            rem = self.mux_vec(fits, &diff, &rem);
            rem.truncate(limit);
            quotient[i] = fits;
            self.check()?;
        }
        rem.resize(a.len(), Lit::FALSE);
        let flip = self.xor(na, nb);
        Ok((self.negate_if(flip, &quotient), self.negate_if(na, &rem)))
    }
    fn negate_if(&mut self, c: Lit, v: &[Lit]) -> Vec<Lit> {
        if c == Lit::FALSE {
            return v.to_vec();
        }
        let flipped: Vec<Lit> = v.iter().map(|&l| self.xor(l, c)).collect();
        let mut one = vec![Lit::FALSE; v.len()];
        one[0] = c;
        self.ripple(&flipped, &one, Lit::FALSE).0
    }

    // ---- Desplazamientos, selección y decodificación dinámicos ----

    /// `w` bits de `base` a partir de `amount`; lo que cae fuera vale `fill`.
    ///
    /// Barril de etapas de mayor a menor peso que solo calcula las posiciones que se van a usar, de
    /// modo que con `w == 1` degenera en un árbol de multiplexores.
    pub fn extract(&mut self, base: &[Lit], amount: &[Lit], w: usize, fill: Lit) -> Vec<Lit> {
        let n = base.len();
        let len = n.max(w);
        let stages = (n.max(1).next_power_of_two().trailing_zeros() as usize).min(amount.len());
        let (amt, high) = amount.split_at(stages);
        // needs[s]: posiciones necesarias a la salida de la etapa s.
        let mut needs = vec![(0..len).map(|j| j < w).collect::<Vec<bool>>()];
        for (s, sel) in amt.iter().enumerate() {
            let out = &needs[s];
            let mut inp = vec![false; len];
            for j in (0..len).filter(|&j| out[j]) {
                if *sel != Lit::TRUE {
                    inp[j] = true;
                }
                if *sel != Lit::FALSE && j + (1 << s) < len {
                    inp[j + (1 << s)] = true;
                }
            }
            needs.push(inp);
        }
        self.work += len * (stages + 1);
        let count = |v: &[bool]| v.iter().filter(|&&b| b).count();
        let mut cur = base.to_vec();
        cur.resize(len, fill);
        let mut s = stages;
        while s > 0 {
            s -= 1;
            let at = |v: &[Lit], j: usize| v.get(j).copied().unwrap_or(fill);
            let step = 1usize << s;
            let radix4 =
                s > 0 && !amt[s].is_const() && !amt[s - 1].is_const() && count(&needs[s]) > count(&needs[s - 1]);
            if radix4 {
                s -= 1;
                let half = step / 2;
                let out = &needs[s];
                cur = (0..len)
                    .map(|j| {
                        if !out[j] {
                            return fill;
                        }
                        let d = [at(&cur, j), at(&cur, j + half), at(&cur, j + step), at(&cur, j + step + half)];
                        self.mux4(amt[s + 1], amt[s], d)
                    })
                    .collect();
            } else {
                let out = &needs[s];
                cur = (0..len)
                    .map(|j| if out[j] { self.mux(amt[s], at(&cur, j + step), at(&cur, j)) } else { fill })
                    .collect();
            }
        }
        let force = self.or_many(high);
        cur.truncate(w);
        cur.into_iter().map(|l| self.mux(force, fill, l)).collect()
    }
    /// Desplazador registrado como operación compartible. `input` ya viene invertido si `left`.
    pub fn shift_op(&mut self, input: Vec<Lit>, amount: &[Lit], fill: Lit, left: bool) -> Vec<Lit> {
        let core = self.extract(&input, amount, input.len(), fill);
        let out = if left { reversed(&core) } else { core };
        if amount.iter().any(|l| !l.is_const()) {
            self.record(OpKind::Shift { input, amount: amount.to_vec(), fill, left }, &out);
        }
        out
    }
    /// `result[p] = (sel == p)` para `p < n`.
    pub fn decode(&mut self, sel: &[Lit], n: usize) -> Vec<Lit> {
        let bits = n.max(1).next_power_of_two().trailing_zeros() as usize;
        let (low, high) = sel.split_at(bits.min(sel.len()));
        let high: Vec<Lit> = inverted(high);
        let enable = self.and_many(&high);
        let mut dec = self.decode_tree(low);
        dec.resize(n, Lit::FALSE);
        dec.into_iter().map(|l| self.and(enable, l)).collect()
    }
    fn decode_tree(&mut self, sel: &[Lit]) -> Vec<Lit> {
        match sel {
            [] => vec![Lit::TRUE],
            [s] => vec![!*s, *s],
            _ => {
                let (lo, hi) = sel.split_at(sel.len() / 2);
                let (lo, hi) = (self.decode_tree(lo), self.decode_tree(hi));
                hi.iter().flat_map(|&h| lo.iter().map(move |&l| (h, l))).map(|(h, l)| self.and(h, l)).collect()
            }
        }
    }
    /// Escritura de `v` a partir de `offset` en un vector de `n` bits: `(máscara, datos)` por bit.
    pub fn scatter(&mut self, offset: &[Lit], v: &[Lit], n: usize) -> (Vec<Lit>, Vec<Lit>) {
        let w = v.len().max(1);
        let lane = w.next_power_of_two();
        let (low, high) = offset.split_at((lane.trailing_zeros() as usize).min(offset.len()));
        if let Some(first) = const_u64(low).map(|c| c as usize).filter(|c| c + w <= lane) {
            // El dato cae siempre en el mismo sitio de su carril: basta decodificar el carril, sin moverlo.
            let lanes = self.decode(high, n.div_ceil(lane));
            let place = |j: usize| (j % lane).checked_sub(first).filter(|&i| i < w);
            let mask = (0..n).map(|j| if place(j).is_some() { lanes[j / lane] } else { Lit::FALSE }).collect();
            return (mask, (0..n).map(|j| place(j).map_or(Lit::FALSE, |i| v[i])).collect());
        }
        let mut shl = |v: Vec<Lit>| {
            let mut v = v;
            v.resize(n, Lit::FALSE);
            reversed(&self.extract(&reversed(&v), offset, n, Lit::FALSE))
        };
        (shl(vec![Lit::TRUE; w]), shl(v.to_vec()))
    }

    /// Comprueba de forma exhaustiva, si el cono es pequeño, que `l` nunca puede valer 1.
    pub fn is_unsat(&mut self, l: Lit) -> bool {
        if let Some(v) = l.const_value() {
            return !v;
        }
        let mut index: HashMap<u32, usize> = HashMap::new();
        let mut cone = vec![l.node()];
        let mut leaves = 0;
        index.insert(l.node(), 0);
        let mut head = 0;
        while head < cone.len() {
            let n = cone[head];
            head += 1;
            if matches!(self.net.node(n), Node::And(..) | Node::Carry { .. } | Node::Sum { .. }) {
                for k in self.net.operands(n).into_iter().flatten().map(Lit::node) {
                    index.entry(k).or_insert_with(|| {
                        cone.push(k);
                        cone.len() - 1
                    });
                }
            } else {
                leaves += 1;
            }
            if leaves > UNSAT_MAX_INPUTS || cone.len() > UNSAT_MAX_NODES {
                self.work += 4 * cone.len();
                return false;
            }
        }
        // Los hijos de una puerta siempre tienen índice menor: basta con ordenar.
        cone.sort_unstable();
        index.extend(cone.iter().enumerate().map(|(i, &n)| (n, i)));
        let place = |l: Lit| (index[&l.node()], if l.inverted() { u64::MAX } else { 0 });
        let gates: Vec<_> = cone
            .iter()
            .map(|&n| match self.net.node(n) {
                Node::And(a, b) => Gate::And(place(a), place(b)),
                Node::Carry { p, di, ci } => Gate::Mux(place(p), place(ci), place(di)),
                Node::Sum { p, ci } => Gate::Xor(place(p), place(ci)),
                _ => Gate::Leaf,
            })
            .collect();
        let (root, root_inv) = place(l);
        const VARS: [u64; 6] = [
            0xAAAA_AAAA_AAAA_AAAA,
            0xCCCC_CCCC_CCCC_CCCC,
            0xF0F0_F0F0_F0F0_F0F0,
            0xFF00_FF00_FF00_FF00,
            0xFFFF_0000_FFFF_0000,
            0xFFFF_FFFF_0000_0000,
        ];
        let rounds = 1usize << leaves.saturating_sub(VARS.len());
        self.work += cone.len() * (4 + rounds / 8);
        let mut val = vec![0u64; gates.len()];
        for r in 0..rounds {
            let mut var = 0;
            for (i, g) in gates.iter().enumerate() {
                let get = |(k, inv): Place| val[k] ^ inv;
                val[i] = match *g {
                    Gate::And(a, b) => get(a) & get(b),
                    Gate::Xor(a, b) => get(a) ^ get(b),
                    Gate::Mux(s, t, e) => get(s) & get(t) | !get(s) & get(e),
                    Gate::Leaf => {
                        var += 1;
                        VARS.get(var - 1).copied().unwrap_or_else(|| 0u64.wrapping_sub((r >> (var - 7) & 1) as u64))
                    }
                };
            }
            if val[root] ^ root_inv != 0 {
                return false;
            }
        }
        true
    }
}
