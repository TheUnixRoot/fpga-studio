//! Cadena de acarreo dedicada: nodos `Carry`/`Sum`, sumadores y reparto en cadenas físicas.
//!
//! Cada bit de sumador ocupa un único slot de CLB: su LUT4 calcula `p = a ^ b`, un multiplexor dedicado da el
//! acarreo siguiente (`p ? ci : di`, con `di` uno de los sumandos) y una XOR dedicada la suma (`p ^ ci`).

use super::{Lit, LogicDesign, LogicNet, Node};
use std::collections::{HashMap, HashSet};

/// Slots con puerta a partir de los que compensa una cadena.
const MIN_SLOTS: usize = 4;

/// Un slot de la cadena: la LUT de `p`, el multiplexor de acarreo (`co`) y la XOR de suma (`sum`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarrySlot {
    pub p: Lit,
    pub di: Lit,
    /// Nodo `Carry`; solo puede faltar en el último slot.
    pub co: Option<u32>,
    /// Nodo `Sum`.
    pub sum: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    /// Acarreo que entra en el primer slot.
    pub ci: Lit,
    pub slots: Vec<CarrySlot>,
}

impl LogicNet {
    /// Activa las cadenas de acarreo, de `max_slots` slots como mucho (0 las desactiva).
    pub fn set_carry(&mut self, max_slots: usize) {
        self.carry = max_slots;
    }
    /// Slots máximos de una cadena, o 0 si no se usan.
    pub fn max_carry(&self) -> usize {
        self.carry
    }

    /// Sumador completo: `(suma, acarreo)`. Sin cadena de acarreo se mapea en 2 LUT4 (suma/resta incluida
    /// si `b` es `b ^ sub`); con ella, en 1.
    pub fn full_adder(&mut self, a: Lit, b: Lit, c: Lit) -> (Lit, Lit) {
        let p = self.xor(a, b);
        let sum = if self.carry > 0 { self.sum(p, c) } else { self.xor(p, c) };
        (sum, self.carry_out(a, b, c))
    }
    /// Acarreo de `a + b + c`.
    pub fn carry_out(&mut self, a: Lit, b: Lit, c: Lit) -> Lit {
        let p = self.xor(a, b);
        if self.carry > 0 {
            let di = if self.rank(b) < self.rank(a) { b } else { a };
            return self.carry(p, di, c);
        }
        let g = self.and(a, b);
        let t = self.and(p, c);
        self.or(g, t)
    }

    /// `g | p & c`, el acarreo de un bit que propaga con `p` y genera con `g`.
    pub fn propagate(&mut self, p: Lit, g: Lit, c: Lit) -> Lit {
        // Si `p = u ^ w` y `g = u & w`, es el acarreo de `u + w + c`.
        if let (Some((u, v, w)), Node::And(x, y), false) = (self.as_mux(p), self.node(g.node()), g.inverted()) {
            let same = |x: Lit, y: Lit| (x, y) == (u, w) || (x, y) == (!u, !w);
            if v == !w && (same(x, y) || same(y, x)) {
                return self.carry_out(x, y, c);
            }
        }
        let t = self.and(p, c);
        self.or(g, t)
    }

    /// Coste de llevar un literal a la entrada directa del acarreo: las constantes son gratis, una fuente ya
    /// tiene su net y una puerta o un complemento necesitarían su propia LUT.
    fn rank(&self, l: Lit) -> u8 {
        match self.nodes[l.node() as usize] {
            Node::Const => 0,
            Node::And(..) => 4,
            _ if l.inverted() => 3,
            Node::Wire(_) => 2,
            _ => 1,
        }
    }
    /// Si `p = di ^ o`, devuelve `o`.
    fn other_addend(&self, p: Lit, di: Lit) -> Option<Lit> {
        let (u, v, w) = self.as_mux(p)?;
        // p = u ? v : w, con v = !w: p = u ^ w.
        if v != !w {
            return None;
        }
        [(u, w), (w, u)]
            .into_iter()
            .find(|(x, _)| x.node() == di.node())
            .map(|(x, o)| o.xor_inv(x.inverted() ^ di.inverted()))
    }
    /// Forma normal de `p ? ci : di`: un literal ya existente o la clave `(p, di, ci)` y su polaridad.
    fn normal_carry(&self, p: Lit, mut di: Lit, mut ci: Lit) -> Result<Lit, (Lit, Lit, Lit, bool)> {
        if let Some(v) = p.const_value() {
            return Ok(if v { ci } else { di });
        }
        if di.node() == p.node() {
            di = Lit::constant(di != p);
        }
        if ci.node() == p.node() {
            ci = Lit::constant(ci == p);
        }
        // Con la misma `p` que el eslabón anterior ya se sabe qué eligió: la extensión de signo no alarga la cadena.
        if let Node::Carry { p: q, di: d, ci: c } = self.nodes[ci.node() as usize] {
            if q.node() == p.node() {
                let chosen = if q == p { c } else { d };
                return self.normal_carry(p, di, chosen.xor_inv(ci.inverted()));
            }
        }
        if di == ci {
            return Ok(di);
        }
        if let (Some(_), Some(one)) = (di.const_value(), ci.const_value()) {
            return Ok(p.xor_inv(!one));
        }
        // Dentro de la cadena el acarreo solo existe en positivo.
        let inv = ci.inverted() && matches!(self.nodes[ci.node() as usize], Node::Carry { .. });
        (di, ci) = (di.xor_inv(inv), ci.xor_inv(inv));
        if self.rank(di) > 1 {
            if let Some(o) = self.other_addend(p, di.xor_inv(inv)).map(|o| o.xor_inv(inv)) {
                if self.rank(o) < self.rank(di) {
                    di = o;
                }
            }
        }
        Err((p, di, ci, inv))
    }
    /// `p ? ci : di` en el multiplexor dedicado.
    pub(super) fn carry(&mut self, p: Lit, di: Lit, ci: Lit) -> Lit {
        let (p, di, ci, inv) = match self.normal_carry(p, di, ci) {
            Ok(l) => return l,
            Err(key) => key,
        };
        let node = match self.chained.get(&(p, Some(di), ci)) {
            Some(&n) => n,
            None => {
                let n = self.push(Node::Carry { p, di, ci }).node();
                self.chained.insert((p, Some(di), ci), n);
                n
            }
        };
        Lit::new(node, inv)
    }
    fn normal_sum(&self, p: Lit, ci: Lit) -> Result<Lit, (Lit, Lit, bool)> {
        match (p.const_value(), ci.const_value()) {
            (Some(v), _) => Ok(ci.xor_inv(v)),
            (_, Some(v)) => Ok(p.xor_inv(v)),
            _ if p.node() == ci.node() => Ok(Lit::constant(p != ci)),
            _ => {
                let inv = ci.inverted() && matches!(self.nodes[ci.node() as usize], Node::Carry { .. });
                Err((p, ci.xor_inv(inv), inv))
            }
        }
    }
    /// `p ^ ci` en la XOR dedicada.
    pub(super) fn sum(&mut self, p: Lit, ci: Lit) -> Lit {
        let (p, ci, inv) = match self.normal_sum(p, ci) {
            Ok(l) => return l,
            Err(key) => key,
        };
        let node = match self.chained.get(&(p, None, ci)) {
            Some(&n) => n,
            None => {
                let n = self.push(Node::Sum { p, ci }).node();
                self.chained.insert((p, None, ci), n);
                n
            }
        };
        Lit::new(node, inv)
    }
    /// Como [`carry`](Self::carry) sin crear nodos.
    pub(super) fn carry_lookup(&self, p: Lit, di: Lit, ci: Lit) -> Option<Lit> {
        match self.normal_carry(p, di, ci) {
            Ok(l) => Some(l),
            Err((p, di, ci, inv)) => self.chained.get(&(p, Some(di), ci)).map(|&n| Lit::new(n, inv)),
        }
    }
    /// Como [`sum`](Self::sum) sin crear nodos; también vale la XOR equivalente en puertas.
    pub(super) fn sum_lookup(&self, p: Lit, ci: Lit) -> Option<Lit> {
        match self.normal_sum(p, ci) {
            Ok(l) => Some(l),
            Err((p, ci, inv)) => {
                let node = self.chained.get(&(p, None, ci)).map(|&n| Lit::new(n, inv));
                node.or_else(|| self.xor_lookup(p, ci).map(|l| l.xor_inv(inv)))
            }
        }
    }
    fn xor_lookup(&self, a: Lit, b: Lit) -> Option<Lit> {
        let inv = a.inverted() ^ b.inverted();
        let (a, b) = (Lit::new(a.node(), false), Lit::new(b.node(), false));
        let (p, q) = (self.and_lookup(a, !b)?, self.and_lookup(!a, b)?);
        self.and_lookup(!p, !q).map(|l| (!l).xor_inv(inv))
    }

    /// Reparte los nodos `Carry` y `Sum` en cadenas. Devuelve también los `Sum` que no caben en ningún slot,
    /// porque el siguiente eslabón de su cadena tiene otra `p`.
    pub fn chains(&self) -> (Vec<Chain>, Vec<u32>) {
        let carry_in = |ci: Lit| matches!(self.nodes[ci.node() as usize], Node::Carry { .. });
        let mut length: HashMap<u32, usize> = HashMap::new();
        let mut next: HashMap<u32, u32> = HashMap::new();
        let mut slot_of: HashMap<(Lit, Lit), u32> = HashMap::new();
        let mut carries = Vec::new();
        // Los hijos tienen siempre índice menor: al llegar a un nodo ya se conocen todos sus sucesores.
        for n in (0..self.nodes.len() as u32).rev() {
            let Node::Carry { p, ci, .. } = self.nodes[n as usize] else { continue };
            carries.push(n);
            let len = 1 + next.get(&n).map_or(0, |s| length[s]);
            length.insert(n, len);
            if carry_in(ci) {
                let best = next.entry(ci.node()).or_insert(n);
                if length[best] <= len {
                    *best = n;
                }
            }
            slot_of.insert((p, ci), n);
        }
        let (mut sums, mut last, mut loose) = (HashMap::new(), HashMap::new(), Vec::new());
        for (n, node) in (0u32..).zip(&self.nodes) {
            let Node::Sum { p, ci } = *node else { continue };
            if let Some(c) = slot_of.get(&(p, ci)) {
                sums.insert(*c, n);
            } else if carry_in(ci) && !next.contains_key(&ci.node()) && !last.contains_key(&ci.node()) {
                last.insert(ci.node(), CarrySlot { p, di: Lit::FALSE, co: None, sum: Some(n) });
            } else {
                loose.push(n);
            }
        }
        let mut chains = Vec::new();
        for &head in carries.iter().rev() {
            let Node::Carry { ci, .. } = self.nodes[head as usize] else { continue };
            if carry_in(ci) && next.get(&ci.node()) == Some(&head) {
                continue;
            }
            let mut slots = Vec::new();
            let mut at = Some(head);
            while let Some(n) = at {
                if let Node::Carry { p, di, .. } = self.nodes[n as usize] {
                    slots.push(CarrySlot { p, di, co: Some(n), sum: sums.get(&n).copied() });
                }
                at = next.get(&n).copied();
                if at.is_none() {
                    slots.extend(last.remove(&n));
                }
            }
            chains.push(Chain { ci, slots });
        }
        (chains, loose)
    }
}

impl LogicDesign {
    /// Sumas en puertas (las importadas de Yosys) que coinciden con la XOR libre de un slot.
    pub(super) fn find_gate_sums(&mut self, subst: &mut HashMap<u32, Lit>) {
        for n in 0..self.net.len() as u32 {
            let Node::Carry { p, ci, .. } = self.net.node(n) else { continue };
            if ci.is_const() || self.net.chained.contains_key(&(p, None, ci)) {
                continue;
            }
            if let Some(x) = self.net.xor_lookup(p, ci).filter(|x| matches!(self.net.node(x.node()), Node::And(..))) {
                let s = self.net.sum(p, ci);
                subst.insert(x.node(), s.xor_inv(x.inverted()));
            }
        }
    }
    /// ¿Compensa la cadena? Un slot cuya `p` ya necesita una puerta ahorra otra LUT4. Los que solo dejan pasar una
    /// señal gastan una: los bits de un contador casi se pagan solos, pero los de una comparación con una constante
    /// se agruparían de tres en tres en puertas.
    fn profitable(&self, chain: &Chain) -> bool {
        let is_gate = |s: &&CarrySlot| matches!(self.net.node(s.p.node()), Node::And(..) | Node::Sum { .. });
        let gates = chain.slots.iter().filter(is_gate).count();
        let single = if chain.slots.iter().any(|s| s.sum.is_some()) { 3 } else { 2 };
        5 * gates + single * (chain.slots.len() - gates) >= 5 * MIN_SLOTS
    }
    /// Nodos que deben volver a puertas: cadenas que no compensan y sumas sin slot.
    pub(super) fn unprofitable_carries(&self) -> HashSet<u32> {
        let (chains, loose) = self.net.chains();
        let short = chains.iter().filter(|c| !self.profitable(c)).flat_map(|c| &c.slots);
        loose.into_iter().chain(short.flat_map(|s| s.co.into_iter().chain(s.sum))).collect()
    }
}
