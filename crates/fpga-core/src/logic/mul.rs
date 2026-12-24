//! Multiplicadores: candidatos a bloque DSP y su equivalente en puertas.

use super::{LReg, Lit, LogicDesign, LogicNet, Node};
use std::collections::{HashMap, HashSet};

/// Ancho de cada operando de un bloque DSP.
pub const DSP_WIDTH: usize = 18;

/// Factor sin los bits altos redundantes (extensión de cero o de signo).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Factor {
    /// LSB primero; el resto de bits repiten el último si `signed` o valen 0.
    pub bits: Vec<Lit>,
    pub signed: bool,
}

impl Factor {
    /// Factor de un producto módulo `2^v.len()`: si los bits altos se repiten da igual leerlos como un signo.
    fn from_word(v: &[Lit]) -> Self {
        let repeated = matches!(v, [.., x, y] if x == y);
        Factor::trimmed(v, repeated)
    }
    fn trimmed(v: &[Lit], signed: bool) -> Self {
        let mut bits = v.to_vec();
        let signed = signed && bits.last().is_some_and(|&l| l != Lit::FALSE);
        while if signed { matches!(bits[..], [.., x, y] if x == y) } else { bits.last() == Some(&Lit::FALSE) } {
            bits.pop();
        }
        Factor { bits, signed }
    }
    fn is_const(&self) -> bool {
        self.bits.iter().all(|l| l.is_const())
    }
    fn extended(&self, width: usize) -> Vec<Lit> {
        let fill = if self.signed { self.bits.last().copied().unwrap_or(Lit::FALSE) } else { Lit::FALSE };
        let mut v = self.bits.clone();
        v.resize(width, fill);
        v
    }
}

/// Producto calculado por un bloque DSP.
#[derive(Debug, Clone)]
pub struct LMul {
    pub a: Factor,
    pub b: Factor,
    /// Producto completo: `a.bits.len() + b.bits.len()` literales creados con [`LogicNet::input`].
    pub p: Vec<Lit>,
    /// Registro de salida interno: flanco de subida de `clk`, arranca a 0.
    pub clk: Option<Lit>,
    /// Reset asíncrono (a 0) del registro de salida.
    pub rst: Option<Lit>,
}

impl LMul {
    /// Orden de preferencia para ocupar un DSP: lo que costaría en puertas.
    fn cost(&self) -> usize {
        self.a.bits.len() * self.b.bits.len()
    }
}

impl LogicNet {
    /// Bloques DSP disponibles: con 0 los productos se construyen con puertas.
    pub fn set_dsp(&mut self, blocks: usize) {
        self.dsp = blocks;
    }
    /// Producto módulo `2^w` (`w == a.len() == b.len()`) en un bloque DSP. `None` si el producto no es para un
    /// DSP: algún factor es constante, de un solo bit o demasiado ancho.
    pub fn dsp_multiply(&mut self, a: &[Lit], b: &[Lit]) -> Option<Vec<Lit>> {
        let w = a.len();
        let (a, b) = (Factor::from_word(a), Factor::from_word(b));
        let suitable = |f: &Factor| (2..=DSP_WIDTH).contains(&f.bits.len()) && !f.is_const();
        if !suitable(&a) || !suitable(&b) {
            let variable = |f: &Factor| f.bits.len() > 1 && !f.is_const();
            self.wide_muls += usize::from(self.dsp > 0 && variable(&a) && variable(&b));
            return None;
        }
        self.products += 1;
        if self.dsp == 0 {
            return None;
        }
        // Orden canónico para que `a * b` y `b * a` compartan bloque.
        let (a, b) = if a.bits <= b.bits { (a, b) } else { (b, a) };
        let signed = a.signed || b.signed;
        let p: Vec<Lit> = (0..a.bits.len() + b.bits.len()).map(|_| self.input()).collect();
        let mut out = p.clone();
        out.resize(w.max(p.len()), if signed { p[p.len() - 1] } else { Lit::FALSE });
        out.truncate(w);
        self.deferred += 10 * a.bits.len() * b.bits.len();
        self.muls.push(LMul { a, b, p, clk: None, rst: None });
        Some(out)
    }
    /// Producto truncado al ancho de los operandos con puertas (matriz de sumas desplazadas). `check` recibe el
    /// trabajo de cada fila y puede interrumpirlo.
    pub fn array_multiply<E>(
        &mut self,
        a: &[Lit],
        b: &[Lit],
        mut check: impl FnMut(&Self, usize) -> Result<(), E>,
    ) -> Result<Vec<Lit>, E> {
        let w = a.len();
        // Los bits altos iguales (extensión de cero o de signo) forman una única fila de peso -2^s.
        let tail = |m: &[Lit]| match m.last() {
            Some(&t) => m.iter().rposition(|&l| l != t).map_or(0, |p| p + 1),
            None => 0,
        };
        let rows = |m: &[Lit]| m.iter().take(tail(m) + 1).filter(|&&l| l != Lit::FALSE).count();
        let (x, m) = if rows(a) < rows(b) { (b, a) } else { (a, b) };
        let s = tail(m);
        let mut acc = vec![Lit::FALSE; w];
        for (i, &bit) in m.iter().enumerate().take(s + 1).filter(|(_, &l)| l != Lit::FALSE) {
            let negative = i == s;
            let mut c = Lit::constant(negative);
            for (j, &l) in x[..w - i].iter().enumerate() {
                let row = self.and(l, bit).xor_inv(negative);
                (acc[i + j], c) = self.full_adder(acc[i + j], row, c);
            }
            check(self, 10 * (w - i))?;
        }
        Ok(acc)
    }
}

impl LogicDesign {
    /// Sustituye los productos que la propagación de constantes ha simplificado.
    pub(super) fn simplify_muls(&mut self, subst: &mut HashMap<u32, Lit>) {
        for i in 0..self.net.muls.len() {
            let m = &self.net.muls[i];
            let (a, b) = (Factor::trimmed(&m.a.bits, m.a.signed), Factor::trimmed(&m.b.bits, m.b.signed));
            let trivial = |f: &Factor| f.bits.len() < 2 || f.is_const();
            if m.clk.is_some() || (a == m.a && b == m.b && !trivial(&a) && !trivial(&b)) {
                continue;
            }
            let p = m.p.clone();
            let (a, b) = (a.extended(p.len()), b.extended(p.len()));
            let new = self.net.product(&a, &b);
            subst.extend(p.iter().zip(new).map(|(l, n)| (l.node(), n)));
        }
    }
    /// Deja en DSP los productos más caros que caben en el chip y convierte los demás en puertas.
    /// Devuelve los tamaños de los segundos.
    pub(super) fn assign_dsps(&mut self, subst: &mut HashMap<u32, Lit>) -> Vec<(usize, usize)> {
        let mut order: Vec<usize> = (0..self.net.muls.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.net.muls[i].cost()));
        let mut spilled = Vec::new();
        for &i in order.iter().skip(self.net.dsp) {
            let m = self.net.muls[i].clone();
            let product = self.net.gate_product(&m.a.extended(m.p.len()), &m.b.extended(m.p.len()));
            subst.extend(m.p.iter().zip(product).map(|(l, n)| (l.node(), n)));
            spilled.push((m.a.bits.len(), m.b.bits.len()));
        }
        spilled
    }
    /// `always @(posedge clk) p <= a * b;` → usa el registro de salida interno del DSP. Con borrado síncrono
    /// (`p <= clr ? 0 : a * b`) se anula un factor, que es más barato que anular el producto.
    pub(super) fn absorb_product_registers(&mut self) -> Vec<String> {
        if self.net.muls.is_empty() {
            return Vec::new();
        }
        let fanout = self.fanout();
        let by_d: HashMap<Lit, usize> = self.regs.iter().enumerate().map(|(i, r)| (r.d, i)).collect();
        // Único `And` que usa cada bit de producto, con el otro operando.
        let mut gated: HashMap<Lit, (Lit, Lit)> = HashMap::new();
        let products: HashSet<u32> = self.net.muls.iter().flat_map(|m| m.p.iter().map(|l| l.node())).collect();
        for n in 0..self.net.len() as u32 {
            if let Node::And(a, b) = self.net.node(n) {
                for (p, k) in [(a, b), (b, a)] {
                    if products.contains(&p.node()) && fanout.get(&n) == Some(&1) {
                        gated.insert(p, (Lit::new(n, false), k));
                    }
                }
            }
        }
        let mut remove = vec![false; self.regs.len()];
        for i in 0..self.net.muls.len() {
            let m = &self.net.muls[i];
            let (mut control, mut enable) = (None, None);
            // Registro que captura el bit `d`, directamente o con el mismo `And` que los demás.
            let mut register = |d: &Lit| {
                let (at, k) = match (by_d.get(d), gated.get(d)) {
                    (Some(&r), _) => (r, Lit::TRUE),
                    (None, Some((and, k))) => (*by_d.get(and)?, *k),
                    _ => return None,
                };
                let same = *enable.get_or_insert(k) == k;
                Some(at).filter(|&r| same && absorbable(&self.regs[r], &mut control))
            };
            let regs: Option<Vec<Option<usize>>> =
                m.p.iter()
                    .map(|d| match fanout.get(&d.node()) {
                        None => Some(None),
                        Some(1) => register(d).map(Some),
                        _ => None,
                    })
                    .collect();
            let (Some(regs), Some((clk, rst)), None) = (regs, control, m.clk) else { continue };
            for (b, r) in regs.into_iter().enumerate() {
                self.net.muls[i].p[b] = match r {
                    Some(r) => {
                        remove[r] = true;
                        self.regs[r].q
                    }
                    // Bit sin usar: nueva fuente para que ninguna sonda vea el dato registrado.
                    None => self.net.input(),
                };
            }
            (self.net.muls[i].clk, self.net.muls[i].rst) = (Some(clk), rst);
            if let Some(k) = enable.filter(|&k| k != Lit::TRUE) {
                let m = &self.net.muls[i];
                let narrow = if m.b.bits.len() < m.a.bits.len() { &m.b.bits } else { &m.a.bits }.clone();
                let bits = narrow.iter().map(|&l| self.net.and(l, k)).collect();
                let m = &mut self.net.muls[i];
                if m.b.bits.len() < m.a.bits.len() { &mut m.b } else { &mut m.a }.bits = bits;
            }
        }
        self.remove_regs(&remove)
    }
}

/// ¿Puede este registro ser el de salida de un DSP y comparte control con los anteriores?
fn absorbable(r: &LReg, control: &mut Option<(Lit, Option<Lit>)>) -> bool {
    *control.get_or_insert((r.clk, r.rst)) == (r.clk, r.rst) && !r.init && !r.rst_val
}

impl LogicNet {
    /// ¿Hay cadenas de acarreo o bloques DSP?
    pub fn uses_dedicated(&self) -> bool {
        self.dsp > 0 || self.carry > 0
    }
    /// Producto módulo `2^w` en un DSP o, si no le va, con puertas.
    pub fn product(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        self.dsp_multiply(a, b).unwrap_or_else(|| self.gate_product(a, b))
    }
    fn gate_product(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        match self.array_multiply(a, b, |_, _| Ok::<(), std::convert::Infallible>(())) {
            Ok(p) => p,
            Err(e) => match e {},
        }
    }
    /// Nodos que ocuparían en puertas los productos que ahora son candidatos a DSP.
    pub fn deferred_nodes(&self) -> usize {
        self.deferred
    }
    /// Multiplicador y factores de cada bit de producto combinacional.
    pub(crate) fn product_sources(&self) -> HashMap<u32, usize> {
        let comb = self.muls.iter().enumerate().filter(|(_, m)| m.clk.is_none());
        comb.flat_map(|(i, m)| m.p.iter().map(move |l| (l.node(), i))).collect()
    }
    /// Hijos de un nodo combinacional propio de la red (sin memorias ni multiplicadores).
    pub fn operands(&self, n: u32) -> [Option<Lit>; 3] {
        match self.nodes[n as usize] {
            Node::And(a, b) => [Some(a), Some(b), None],
            Node::Wire(d) => [d, None, None],
            Node::Carry { p, di, ci } => [Some(p), Some(di), Some(ci)],
            Node::Sum { p, ci } => [Some(p), Some(ci), None],
            Node::Const | Node::Input => [None; 3],
        }
    }
}
