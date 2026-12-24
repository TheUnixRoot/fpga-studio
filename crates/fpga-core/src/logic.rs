//! Red lógica a nivel de bit (*And-Inverter Graph* con «cables» diferidos) y diseño lógico completo.
//!
//! Los dos front-ends (`synth` para Verilog y `yosys` para JSON) construyen un [`LogicDesign`]:
//! 1. crean literales de entrada para cada fuente (bits de puerto, `Q` de registros, datos de BRAM),
//! 2. usan [`LogicNet::wire`] para nombres cuyo controlador aún no se conoce y [`LogicNet::connect`] después,
//! 3. llaman a [`LogicDesign::resolve`], que detecta bucles combinacionales bit a bit, propaga
//!    constantes, elimina lógica muerta y fusiona registros redundantes,
//! 4. y pasan el resultado a `techmap::map_to_netlist`.

use crate::error::Loc;
use crate::netlist::PortDir;
use std::collections::{HashMap, HashSet};

mod carry;
mod mul;

pub use carry::{CarrySlot, Chain};
pub use mul::{Factor, LMul, DSP_WIDTH};

/// Literal: nodo + polaridad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lit(u32);

impl Lit {
    pub const FALSE: Lit = Lit(0);
    pub const TRUE: Lit = Lit(1);
    pub fn new(node: u32, inverted: bool) -> Self {
        Lit(node << 1 | inverted as u32)
    }
    pub fn constant(v: bool) -> Self {
        Lit(v as u32)
    }
    pub fn node(self) -> u32 {
        self.0 >> 1
    }
    pub fn inverted(self) -> bool {
        self.0 & 1 == 1
    }
    pub fn is_const(self) -> bool {
        self.0 < 2
    }
    /// `Some(valor)` si es constante.
    pub fn const_value(self) -> Option<bool> {
        self.is_const().then_some(self.0 == 1)
    }
    pub fn xor_inv(self, inv: bool) -> Self {
        Lit(self.0 ^ inv as u32)
    }
}

impl std::ops::Not for Lit {
    type Output = Lit;
    fn not(self) -> Lit {
        Lit(self.0 ^ 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    Const,
    /// Fuente: bit de puerto de entrada, `Q` de registro, dato de lectura de memoria o `Q` de latch.
    Input,
    And(Lit, Lit),
    /// Cable con nombre cuyo controlador se conecta más tarde.
    Wire(Option<Lit>),
    /// Multiplexor de la cadena de acarreo: `p ? ci : di`.
    Carry {
        p: Lit,
        di: Lit,
        ci: Lit,
    },
    /// XOR de suma de la cadena de acarreo: `p ^ ci`.
    Sum {
        p: Lit,
        ci: Lit,
    },
}

#[derive(Debug, Clone, Default)]
pub struct LogicNet {
    nodes: Vec<Node>,
    strash: HashMap<(Lit, Lit), u32>,
    /// Nodos `Carry` (`di` presente) y `Sum` ya creados.
    chained: HashMap<(Lit, Option<Lit>, Lit), u32>,
    /// Slots máximos por cadena de acarreo; 0 = solo LUT4.
    carry: usize,
    /// Bloques DSP disponibles; 0 = los productos se hacen con puertas.
    dsp: usize,
    /// Productos asignados a un DSP.
    pub muls: Vec<LMul>,
    /// Puertas que ocuparían los de `muls`.
    deferred: usize,
    /// Productos construidos con puertas porque sus factores no caben en un DSP.
    pub wide_muls: usize,
    /// Productos que podrían ir en un DSP, los haya disponibles o no.
    pub products: usize,
    wire_info: HashMap<u32, (String, Loc)>,
}

impl LogicNet {
    pub fn new() -> Self {
        LogicNet { nodes: vec![Node::Const], ..Default::default() }
    }
    /// Red vacía con los mismos recursos dedicados.
    fn like(other: &LogicNet) -> Self {
        LogicNet { carry: other.carry, dsp: other.dsp, products: other.products, ..LogicNet::new() }
    }
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }
    pub fn node(&self, n: u32) -> Node {
        self.nodes[n as usize]
    }
    fn push(&mut self, n: Node) -> Lit {
        self.nodes.push(n);
        Lit::new(self.nodes.len() as u32 - 1, false)
    }
    pub fn input(&mut self) -> Lit {
        self.push(Node::Input)
    }
    /// Cable sin controlador todavía. `name`/`loc` se usan en los diagnósticos de bucles y señales sin conectar.
    pub fn wire(&mut self, name: impl Into<String>, loc: Loc) -> Lit {
        let l = self.push(Node::Wire(None));
        self.wire_info.insert(l.node(), (name.into(), loc));
        l
    }
    /// Conecta un cable. Devuelve `false` si `wire` no es un cable o ya tenía controlador (multicontrolador).
    pub fn connect(&mut self, wire: Lit, driver: Lit) -> bool {
        match self.nodes.get_mut(wire.node() as usize) {
            Some(Node::Wire(slot @ None)) => {
                *slot = Some(driver.xor_inv(wire.inverted()));
                true
            }
            _ => false,
        }
    }
    fn simplify_and(a: Lit, b: Lit) -> Option<Lit> {
        if a == Lit::FALSE || b == Lit::FALSE || a == !b {
            Some(Lit::FALSE)
        } else if a == Lit::TRUE || a == b {
            Some(b)
        } else if b == Lit::TRUE {
            Some(a)
        } else {
            None
        }
    }
    /// Reglas de absorción de un nivel: `a & (a & x) = a & x`, `a & !(a & x) = a & !x`, `a & (!a & x) = 0`.
    fn absorb(&self, a: Lit, b: Lit) -> Option<Absorb> {
        for (p, q) in [(a, b), (b, a)] {
            if let Node::And(x, y) = self.nodes[q.node() as usize] {
                if !q.inverted() {
                    if x == p || y == p {
                        return Some(Absorb::Lit(q));
                    }
                    if x == !p || y == !p {
                        return Some(Absorb::Lit(Lit::FALSE));
                    }
                } else {
                    if x == !p || y == !p {
                        return Some(Absorb::Lit(p));
                    }
                    if x == p {
                        return Some(Absorb::And(p, !y));
                    }
                    if y == p {
                        return Some(Absorb::And(p, !x));
                    }
                }
            }
        }
        None
    }
    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let (mut a, mut b) = (a, b);
        loop {
            if let Some(l) = Self::simplify_and(a, b) {
                return l;
            }
            match self.absorb(a, b) {
                Some(Absorb::Lit(l)) => return l,
                Some(Absorb::And(x, y)) => (a, b) = (x, y),
                None => break,
            }
        }
        let key = if a < b { (a, b) } else { (b, a) };
        if let Some(&n) = self.strash.get(&key) {
            return Lit::new(n, false);
        }
        let l = self.push(Node::And(key.0, key.1));
        self.strash.insert(key, l.node());
        l
    }
    /// Como [`and`](Self::and) pero sin crear nodos: `None` si no existe ya.
    fn and_lookup(&self, a: Lit, b: Lit) -> Option<Lit> {
        let (mut a, mut b) = (a, b);
        loop {
            if let Some(l) = Self::simplify_and(a, b) {
                return Some(l);
            }
            match self.absorb(a, b) {
                Some(Absorb::Lit(l)) => return Some(l),
                Some(Absorb::And(x, y)) => (a, b) = (x, y),
                None => break,
            }
        }
        let key = if a < b { (a, b) } else { (b, a) };
        self.strash.get(&key).map(|&n| Lit::new(n, false))
    }
    pub fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }
    pub fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        // Normaliza polaridades para compartir estructura.
        let inv = a.inverted() ^ b.inverted();
        let (a, b) = (Lit::new(a.node(), false), Lit::new(b.node(), false));
        if a == b {
            return Lit::constant(inv);
        }
        if a.is_const() {
            return b.xor_inv(inv);
        }
        if b.is_const() {
            return a.xor_inv(inv);
        }
        let p = self.and(a, !b);
        let q = self.and(!a, b);
        self.or(p, q).xor_inv(inv)
    }
    /// Reconoce `l = s ? t : e` en la estructura del grafo.
    fn as_mux(&self, l: Lit) -> Option<(Lit, Lit, Lit)> {
        let and = |l: Lit| match self.nodes[l.node() as usize] {
            Node::And(x, y) if l.inverted() => Some([x, y]),
            _ => None,
        };
        let [p, q] = and(l).or_else(|| and(!l))?;
        let (p, q) = (and(p)?, and(q)?);
        for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            if p[i] == !q[j] {
                let pol = !l.inverted();
                return Some((p[i], p[1 - i].xor_inv(pol), q[1 - j].xor_inv(pol)));
            }
        }
        None
    }
    /// `s ? t : e`
    pub fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
        if t == e {
            return t;
        }
        if s.inverted() {
            return self.mux(!s, e, t);
        }
        if t == !e {
            return self.xor(s, e);
        }
        // `s ? q : (en ? d : q)` = `(!s & en) ? d : q`: los bits de un registro comparten así una sola
        // habilitación en lugar de repetir las condiciones en cada uno.
        if let Some((s2, a, b)) = self.as_mux(e) {
            if b == t {
                let en = self.and(!s, s2);
                return self.mux(en, a, t);
            }
            if a == t {
                let en = self.and(!s, !s2);
                return self.mux(en, b, t);
            }
        }
        if let Some((s2, a, b)) = self.as_mux(t) {
            if b == e {
                let en = self.and(s, s2);
                return self.mux(en, a, e);
            }
            if a == e {
                let en = self.and(s, !s2);
                return self.mux(en, b, e);
            }
        }
        let p = self.and(s, t);
        let q = self.and(!s, e);
        self.or(p, q)
    }
    /// Reducción AND en árbol equilibrado (`TRUE` si está vacía).
    pub fn and_many(&mut self, lits: &[Lit]) -> Lit {
        let mut v = lits.to_vec();
        if v.is_empty() {
            return Lit::TRUE;
        }
        while v.len() > 1 {
            v = v.chunks(2).map(|c| if c.len() == 2 { self.and(c[0], c[1]) } else { c[0] }).collect();
        }
        v[0]
    }
    pub fn or_many(&mut self, lits: &[Lit]) -> Lit {
        let inv: Vec<Lit> = lits.iter().map(|&l| !l).collect();
        !self.and_many(&inv)
    }
    pub fn xor_many(&mut self, lits: &[Lit]) -> Lit {
        let mut v = lits.to_vec();
        if v.is_empty() {
            return Lit::FALSE;
        }
        while v.len() > 1 {
            v = v.chunks(2).map(|c| if c.len() == 2 { self.xor(c[0], c[1]) } else { c[0] }).collect();
        }
        v[0]
    }
}

enum Absorb {
    Lit(Lit),
    And(Lit, Lit),
}

#[derive(Debug, Clone)]
pub struct LPort {
    pub name: String,
    pub dir: PortDir,
    /// LSB primero. En las entradas, literales creados con [`LogicNet::input`].
    pub bits: Vec<Lit>,
}

#[derive(Debug, Clone)]
pub struct LReg {
    /// Nombre del bit: `pc[3]`, `estado[0]`, `flag`.
    pub name: String,
    pub clk: Lit,
    /// Reset asíncrono activo a nivel alto.
    pub rst: Option<Lit>,
    pub rst_val: bool,
    pub d: Lit,
    /// Literal creado con [`LogicNet::input`].
    pub q: Lit,
    pub init: bool,
}

/// Latch transparente ya expresado como función de sí mismo (`d` depende de `q`).
#[derive(Debug, Clone)]
pub struct LLatch {
    pub name: String,
    pub d: Lit,
    /// Literal creado con [`LogicNet::input`]. Arranca siempre a 0: un latch con valor inicial 1 se
    /// representa almacenando el complemento.
    pub q: Lit,
}

#[derive(Debug, Clone)]
pub struct LRead {
    /// LSB primero, exactamente `addr_bits(depth)` bits.
    pub addr: Vec<Lit>,
    /// `width` literales creados con [`LogicNet::input`].
    pub data: Vec<Lit>,
    /// `None` = lectura asíncrona. Ver `netlist::BramReadPort`.
    pub clk: Option<Lit>,
}

#[derive(Debug, Clone)]
pub struct LWrite {
    pub clk: Lit,
    pub en: Lit,
    pub addr: Vec<Lit>,
    pub data: Vec<Lit>,
}

#[derive(Debug, Clone)]
pub struct LMem {
    pub name: String,
    pub width: u32,
    pub depth: u32,
    pub init: Vec<u64>,
    pub reads: Vec<LRead>,
    pub write: Option<LWrite>,
}

#[derive(Debug, Clone, Default)]
pub struct LogicDesign {
    pub name: String,
    pub net: LogicNet,
    pub ports: Vec<LPort>,
    pub regs: Vec<LReg>,
    pub latches: Vec<LLatch>,
    pub mems: Vec<LMem>,
    /// Señales con nombre que se intentará conservar para el analizador lógico (LSB primero).
    /// No impiden que la lógica muerta se elimine.
    pub probes: Vec<(String, Vec<Lit>)>,
}

/// Bucle combinacional: cables con nombre que lo forman, en orden.
#[derive(Debug, Clone)]
pub struct CombLoop {
    pub wires: Vec<(String, Loc)>,
}

#[derive(Debug, Clone, Default)]
pub struct ResolveReport {
    /// Cables usados por lógica viva que no tienen controlador (se fijan a 0).
    pub undriven: Vec<(String, Loc)>,
    /// Bits de registro eliminados por ser lógica muerta o constante.
    pub removed_regs: Vec<String>,
    /// Memorias eliminadas porque nadie lee su contenido.
    pub removed_mems: Vec<String>,
    /// Productos `(bits de a, bits de b)` que podrían ir en un DSP pero no caben en los del chip.
    pub spilled_muls: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Copy)]
enum Owner {
    Port,
    Reg(usize),
    Latch(usize),
    Mem { mem: usize, port: usize },
    Mul(usize),
}

struct Translator<'a> {
    old: &'a LogicNet,
    new: LogicNet,
    /// 0 = sin visitar, 1 = abierto, 2 = hecho.
    state: Vec<u8>,
    map: Vec<Lit>,
    owner: HashMap<u32, Owner>,
    subst: &'a HashMap<u32, Lit>,
    /// Nodos de acarreo que se traducen a puertas.
    unfold: &'a HashSet<u32>,
    mems: &'a [LMem],
    undriven: Vec<(String, Loc)>,
    /// Propietarios alcanzados, en orden de descubrimiento.
    reached: Vec<Owner>,
}

impl Translator<'_> {
    fn children(&self, n: u32, out: &mut Vec<u32>) {
        out.clear();
        if let Some(l) = self.subst.get(&n) {
            out.push(l.node());
            return;
        }
        match self.old.nodes[n as usize] {
            Node::Const | Node::Wire(None) => {}
            Node::Input => match self.owner.get(&n) {
                Some(Owner::Mem { mem, port }) => {
                    let r = &self.mems[*mem].reads[*port];
                    if r.clk.is_none() {
                        out.extend(r.addr.iter().map(|l| l.node()));
                    }
                }
                Some(Owner::Mul(i)) => {
                    let m = &self.old.muls[*i];
                    if m.clk.is_none() {
                        out.extend(m.a.bits.iter().chain(&m.b.bits).map(|l| l.node()));
                    }
                }
                _ => {}
            },
            _ => out.extend(self.old.operands(n).into_iter().flatten().map(|l| l.node())),
        }
    }
    fn lit(&self, l: Lit) -> Lit {
        self.map[l.node() as usize].xor_inv(l.inverted())
    }
    fn translate(&mut self, root: Lit) -> Result<Lit, CombLoop> {
        let mut stack = vec![root.node()];
        let mut kids = Vec::new();
        while let Some(&n) = stack.last() {
            match self.state[n as usize] {
                2 => {
                    stack.pop();
                }
                0 => {
                    self.state[n as usize] = 1;
                    self.children(n, &mut kids);
                    for &k in &kids {
                        match self.state[k as usize] {
                            0 => stack.push(k),
                            1 => return Err(self.describe_loop(&stack, k)),
                            _ => {}
                        }
                    }
                }
                _ => {
                    stack.pop();
                    self.state[n as usize] = 2;
                    self.map[n as usize] = if let Some(&l) = self.subst.get(&n) {
                        self.lit(l)
                    } else {
                        match self.old.nodes[n as usize] {
                            Node::Const => Lit::FALSE,
                            Node::Input => {
                                if let Some(&o) = self.owner.get(&n) {
                                    self.reached.push(o);
                                }
                                self.new.input()
                            }
                            Node::And(a, b) => {
                                let (a, b) = (self.lit(a), self.lit(b));
                                self.new.and(a, b)
                            }
                            Node::Carry { p, di, ci } => {
                                let (p, di, ci) = (self.lit(p), self.lit(di), self.lit(ci));
                                if self.unfold.contains(&n) {
                                    self.new.mux(p, ci, di)
                                } else {
                                    self.new.carry(p, di, ci)
                                }
                            }
                            Node::Sum { p, ci } => {
                                let (p, ci) = (self.lit(p), self.lit(ci));
                                if self.unfold.contains(&n) {
                                    self.new.xor(p, ci)
                                } else {
                                    self.new.sum(p, ci)
                                }
                            }
                            Node::Wire(Some(d)) => self.lit(d),
                            Node::Wire(None) => {
                                if let Some(i) = self.old.wire_info.get(&n) {
                                    self.undriven.push(i.clone());
                                }
                                Lit::FALSE
                            }
                        }
                    };
                }
            }
        }
        Ok(self.lit(root))
    }
    fn describe_loop(&self, stack: &[u32], back_to: u32) -> CombLoop {
        // Los nodos abiertos de la pila desde `back_to` forman el ciclo.
        // Un nodo puede estar repetido más abajo como hermano pendiente: vale la última aparición.
        let start = stack.iter().rposition(|&n| n == back_to).unwrap_or(0);
        let mut seen = HashSet::new();
        let mut wires: Vec<(String, Loc)> = Vec::new();
        for &n in &stack[start..] {
            if self.state[n as usize] == 1 && seen.insert(n) {
                wires.extend(self.old.wire_info.get(&n).cloned());
            }
        }
        CombLoop { wires }
    }
    /// Traduce un literal de sonda sin crear lógica nueva.
    fn probe(&mut self, root: Lit, memo: &mut HashMap<u32, Option<Lit>>) -> Option<Lit> {
        let mut stack = vec![(root.node(), false)];
        let mut kids = Vec::new();
        while let Some((n, expanded)) = stack.pop() {
            if self.state[n as usize] == 2 {
                continue;
            }
            if !expanded {
                if memo.contains_key(&n) {
                    continue;
                }
                memo.insert(n, None);
                let is_input = matches!(self.old.nodes[n as usize], Node::Input);
                if is_input && !self.subst.contains_key(&n) {
                    continue;
                }
                stack.push((n, true));
                self.children(n, &mut kids);
                stack.extend(kids.iter().map(|&k| (k, false)));
            } else {
                let get = |l: Lit| -> Option<Lit> {
                    if self.state[l.node() as usize] == 2 {
                        Some(self.lit(l))
                    } else {
                        memo.get(&l.node()).copied().flatten().map(|m| m.xor_inv(l.inverted()))
                    }
                };
                let v = if let Some(&l) = self.subst.get(&n) {
                    get(l)
                } else {
                    match self.old.nodes[n as usize] {
                        Node::Const => Some(Lit::FALSE),
                        Node::And(a, b) => match (get(a), get(b)) {
                            (Some(a), Some(b)) => self.new.and_lookup(a, b),
                            _ => None,
                        },
                        Node::Carry { p, di, ci } => match (get(p), get(di), get(ci)) {
                            (Some(p), Some(di), Some(ci)) => self.new.carry_lookup(p, di, ci),
                            _ => None,
                        },
                        Node::Sum { p, ci } => match (get(p), get(ci)) {
                            (Some(p), Some(ci)) => self.new.sum_lookup(p, ci),
                            _ => None,
                        },
                        Node::Wire(Some(d)) => get(d),
                        Node::Wire(None) => Some(Lit::FALSE),
                        Node::Input => None,
                    }
                };
                memo.insert(n, v);
            }
        }
        if self.state[root.node() as usize] == 2 {
            Some(self.lit(root))
        } else {
            memo.get(&root.node()).copied().flatten().map(|m| m.xor_inv(root.inverted()))
        }
    }
}

impl LogicDesign {
    pub fn new(name: impl Into<String>) -> Self {
        LogicDesign { name: name.into(), net: LogicNet::new(), ..Default::default() }
    }

    /// Resuelve cables, detecta bucles, propaga constantes y poda lógica muerta hasta el punto fijo.
    pub fn resolve(self) -> Result<(LogicDesign, ResolveReport), CombLoop> {
        let all_regs: Vec<String> = self.regs.iter().map(|r| r.name.clone()).collect();
        let all_mems: Vec<String> = self.mems.iter().map(|m| m.name.clone()).collect();
        let mut subst = HashMap::new();
        let keep = HashSet::new();
        // Primera pasada con todo el diseño como raíz: también delata bucles en lógica sin usar.
        let mut cur = self.pass(&subst, &keep, true)?.0;
        let undriven = self.pass(&subst, &keep, false)?.1;
        cur = cur.simplify()?;
        let mut spilled_muls = Vec::new();
        if !cur.net.muls.is_empty() {
            subst.clear();
            spilled_muls = cur.assign_dsps(&mut subst);
            if !subst.is_empty() {
                cur = cur.pass(&subst, &keep, true)?.0.simplify()?;
            }
        }
        if cur.net.max_carry() > 0 {
            cur = cur.settle_carries()?;
        }
        let mut absorbed = cur.absorb_read_registers();
        absorbed.extend(cur.absorb_product_registers());
        let live: HashSet<&str> =
            cur.regs.iter().map(|r| r.name.as_str()).chain(absorbed.iter().map(String::as_str)).collect();
        let live_mems: HashSet<&str> = cur.mems.iter().map(|m| m.name.as_str()).collect();
        let report = ResolveReport {
            undriven,
            removed_regs: all_regs.into_iter().filter(|n| !live.contains(n.as_str())).collect(),
            removed_mems: all_mems.into_iter().filter(|n| !live_mems.contains(n.as_str())).collect(),
            spilled_muls,
        };
        Ok((cur, report))
    }

    /// Propaga constantes y duplicados hasta el punto fijo y poda lo que ninguna salida usa.
    fn simplify(mut self) -> Result<LogicDesign, CombLoop> {
        let keep = HashSet::new();
        let mut subst = HashMap::new();
        // Las constantes se propagan antes de podar para que los bits fijos de un registro (p. ej.
        // `pc[1:0]`) se conozcan aunque nadie los lea. Los topes evitan patologías cuadráticas.
        let mut work = 0;
        for _ in 0..24 {
            subst.clear();
            self.find_redundant(&mut subst);
            self.simplify_muls(&mut subst);
            work += self.net.len();
            if subst.is_empty() || work > 3_000_000 {
                break;
            }
            self = self.pass(&subst, &keep, true)?.0;
        }
        subst.clear();
        Ok(self.pass(&subst, &keep, false)?.0)
    }

    /// Aprovecha las XOR dedicadas y devuelve a puertas las cadenas que no compensan.
    fn settle_carries(mut self) -> Result<LogicDesign, CombLoop> {
        let mut subst = HashMap::new();
        self.find_gate_sums(&mut subst);
        // Deshacer una cadena puede acortar otra: se repite hasta que todas compensen.
        loop {
            let unfold = self.unprofitable_carries();
            if subst.is_empty() && unfold.is_empty() {
                return Ok(self);
            }
            self = self.pass(&subst, &unfold, false)?.0;
            subst.clear();
        }
    }

    fn owners(&self) -> HashMap<u32, Owner> {
        let mut o = HashMap::new();
        for p in &self.ports {
            if p.dir == PortDir::Input {
                o.extend(p.bits.iter().map(|b| (b.node(), Owner::Port)));
            }
        }
        o.extend(self.regs.iter().enumerate().map(|(i, r)| (r.q.node(), Owner::Reg(i))));
        o.extend(self.latches.iter().enumerate().map(|(i, l)| (l.q.node(), Owner::Latch(i))));
        for (m, mem) in self.mems.iter().enumerate() {
            for (p, r) in mem.reads.iter().enumerate() {
                o.extend(r.data.iter().map(|b| (b.node(), Owner::Mem { mem: m, port: p })));
            }
        }
        for (i, m) in self.net.muls.iter().enumerate() {
            o.extend(m.p.iter().map(|b| (b.node(), Owner::Mul(i))));
        }
        o
    }

    /// Reconstruye el diseño aplicando sustituciones. Con `keep_all` conserva todos los registros,
    /// latches, memorias y productos; sin él, solo lo que alcanza alguna salida.
    #[allow(clippy::type_complexity)]
    fn pass(
        &self,
        subst: &HashMap<u32, Lit>,
        unfold: &HashSet<u32>,
        keep_all: bool,
    ) -> Result<(LogicDesign, Vec<(String, Loc)>), CombLoop> {
        let n = self.net.len();
        let mut t = Translator {
            old: &self.net,
            new: LogicNet::like(&self.net),
            state: vec![0; n],
            map: vec![Lit::FALSE; n],
            owner: self.owners(),
            subst,
            unfold,
            mems: &self.mems,
            undriven: Vec::new(),
            reached: Vec::new(),
        };
        // Todas las entradas top-level se conservan (son pines físicos).
        for p in &self.ports {
            for &b in &p.bits {
                t.translate(b)?;
            }
        }
        if keep_all {
            for n in 0..self.net.len() as u32 {
                if matches!(self.net.node(n), Node::Wire(_)) {
                    t.translate(Lit::new(n, false))?;
                }
            }
            // Lo que se acaba de sustituir por otra fuente ya no existe.
            let kept = |l: &Lit| !subst.contains_key(&l.node());
            t.reached.extend((0..self.regs.len()).filter(|&i| kept(&self.regs[i].q)).map(Owner::Reg));
            t.reached.extend((0..self.latches.len()).map(Owner::Latch));
            for (mem, m) in self.mems.iter().enumerate() {
                let ports = (0..m.reads.len()).filter(|&p| m.reads[p].data.iter().any(kept));
                t.reached.extend(ports.map(|port| Owner::Mem { mem, port }));
            }
            t.reached.extend((0..self.net.muls.len()).filter(|&i| self.net.muls[i].p.iter().any(kept)).map(Owner::Mul));
        }
        let mut reg_live = vec![false; self.regs.len()];
        let mut latch_live = vec![false; self.latches.len()];
        let mut read_live: Vec<Vec<bool>> = self.mems.iter().map(|m| vec![false; m.reads.len()]).collect();
        let mut mem_live = vec![false; self.mems.len()];
        let mut mul_live = vec![false; self.net.muls.len()];
        let mut head = 0;
        while head < t.reached.len() {
            let o = t.reached[head];
            head += 1;
            match o {
                Owner::Port => {}
                Owner::Reg(i) => {
                    if !std::mem::replace(&mut reg_live[i], true) {
                        let r = &self.regs[i];
                        t.translate(r.q)?;
                        t.translate(r.clk)?;
                        t.translate(r.d)?;
                        if let Some(x) = r.rst {
                            t.translate(x)?;
                        }
                    }
                }
                Owner::Latch(i) => {
                    if !std::mem::replace(&mut latch_live[i], true) {
                        t.translate(self.latches[i].q)?;
                        t.translate(self.latches[i].d)?;
                    }
                }
                Owner::Mem { mem, port } => {
                    let m = &self.mems[mem];
                    if !std::mem::replace(&mut read_live[mem][port], true) {
                        let r = &m.reads[port];
                        for &a in r.addr.iter().chain(&r.clk).chain(&r.data) {
                            t.translate(a)?;
                        }
                    }
                    if !std::mem::replace(&mut mem_live[mem], true) {
                        if let Some(w) = &m.write {
                            for &a in w.addr.iter().chain(&w.data).chain([&w.clk, &w.en]) {
                                t.translate(a)?;
                            }
                        }
                    }
                }
                Owner::Mul(i) => {
                    if !std::mem::replace(&mut mul_live[i], true) {
                        let m = &self.net.muls[i];
                        for &l in m.a.bits.iter().chain(&m.b.bits).chain(&m.clk).chain(&m.rst).chain(&m.p) {
                            t.translate(l)?;
                        }
                    }
                }
            }
        }
        let tr = |v: &[Lit]| -> Vec<Lit> { v.iter().map(|&l| t.lit(l)).collect() };
        let ports = self.ports.iter().map(|p| LPort { name: p.name.clone(), dir: p.dir, bits: tr(&p.bits) }).collect();
        let regs = self
            .regs
            .iter()
            .zip(&reg_live)
            .filter(|(_, &l)| l)
            .map(|(r, _)| LReg {
                name: r.name.clone(),
                clk: t.lit(r.clk),
                rst: r.rst.map(|x| t.lit(x)).filter(|&x| x != Lit::FALSE),
                rst_val: r.rst_val,
                d: t.lit(r.d),
                q: t.lit(r.q),
                init: r.init,
            })
            .collect();
        let latches = self
            .latches
            .iter()
            .zip(&latch_live)
            .filter(|(_, &l)| l)
            .map(|(r, _)| LLatch { name: r.name.clone(), d: t.lit(r.d), q: t.lit(r.q) })
            .collect();
        let mut mems = Vec::new();
        for (i, m) in self.mems.iter().enumerate() {
            if !mem_live[i] {
                continue;
            }
            mems.push(LMem {
                name: m.name.clone(),
                width: m.width,
                depth: m.depth,
                init: m.init.clone(),
                reads: m
                    .reads
                    .iter()
                    .zip(&read_live[i])
                    .filter(|(_, &l)| l)
                    .map(|(r, _)| LRead { addr: tr(&r.addr), data: tr(&r.data), clk: r.clk.map(|c| t.lit(c)) })
                    .collect(),
                write: m
                    .write
                    .as_ref()
                    .map(|w| LWrite { clk: t.lit(w.clk), en: t.lit(w.en), addr: tr(&w.addr), data: tr(&w.data) })
                    .filter(|w| w.en != Lit::FALSE),
            });
        }
        let factor = |f: &Factor| Factor { bits: tr(&f.bits), signed: f.signed };
        let muls = self
            .net
            .muls
            .iter()
            .zip(&mul_live)
            .filter(|(_, &l)| l)
            .map(|(m, _)| LMul {
                a: factor(&m.a),
                b: factor(&m.b),
                p: tr(&m.p),
                clk: m.clk.map(|c| t.lit(c)),
                rst: m.rst.map(|r| t.lit(r)),
            })
            .collect();
        t.new.muls = muls;
        let mut memo = HashMap::new();
        let mut probes = Vec::new();
        for (name, bits) in &self.probes {
            let v: Option<Vec<Lit>> = bits.iter().map(|&b| t.probe(b, &mut memo)).collect();
            if let Some(v) = v {
                probes.push((name.clone(), v));
            }
        }
        let undriven = std::mem::take(&mut t.undriven);
        let d = LogicDesign { name: self.name.clone(), net: t.new, ports, regs, latches, mems, probes };
        Ok((d, undriven))
    }

    /// Busca fuentes sustituibles: registros constantes o duplicados, lecturas duplicadas y ROM constantes.
    fn find_redundant(&self, subst: &mut HashMap<u32, Lit>) {
        let mut seen: HashMap<(Lit, Option<Lit>, bool, Lit, bool), Lit> = HashMap::new();
        for r in &self.regs {
            if r.rst == Some(Lit::TRUE) {
                subst.insert(r.q.node(), Lit::constant(r.rst_val));
                continue;
            }
            let rst_same = r.rst.is_none() || r.rst_val == r.init;
            let stuck = r.d == r.q || r.d == Lit::constant(r.init) || r.clk.is_const();
            if rst_same && stuck {
                subst.insert(r.q.node(), Lit::constant(r.init));
                continue;
            }
            let key = (r.clk, r.rst, r.rst.is_some() && r.rst_val, r.d, r.init);
            match seen.get(&key) {
                Some(&q) => {
                    subst.insert(r.q.node(), q);
                }
                None => {
                    seen.insert(key, r.q);
                }
            }
        }
        let mut products = HashMap::new();
        for m in &self.net.muls {
            let first: &LMul = products.entry((&m.a, &m.b, m.clk, m.rst)).or_insert(m);
            if !std::ptr::eq(first, m) {
                subst.extend(m.p.iter().zip(&first.p).map(|(l, &p)| (l.node(), p)));
            }
        }
        for m in &self.mems {
            let mut ports: HashMap<(&[Lit], Option<Lit>), usize> = HashMap::new();
            for (pi, r) in m.reads.iter().enumerate() {
                if m.write.is_none() && r.clk.is_none() && r.addr.iter().all(|a| a.is_const()) {
                    let a = r.addr.iter().enumerate().fold(0usize, |s, (i, l)| s | ((*l == Lit::TRUE) as usize) << i);
                    let word = m.init.get(a).copied().unwrap_or(0);
                    for (b, d) in r.data.iter().enumerate() {
                        subst.insert(d.node(), Lit::constant(word >> b & 1 == 1));
                    }
                    continue;
                }
                match ports.get(&(r.addr.as_slice(), r.clk)) {
                    Some(&p0) => {
                        for (d, d0) in r.data.iter().zip(&m.reads[p0].data) {
                            subst.insert(d.node(), *d0);
                        }
                    }
                    None => {
                        ports.insert((&r.addr, r.clk), pi);
                    }
                }
            }
        }
    }

    /// Llama a `f` con cada literal consumido por un elemento no combinacional (sumideros del AIG).
    pub fn for_each_root(&self, mut f: impl FnMut(Lit)) {
        for p in self.ports.iter().filter(|p| p.dir == PortDir::Output) {
            p.bits.iter().for_each(|&b| f(b));
        }
        for r in &self.regs {
            f(r.clk);
            f(r.d);
            if let Some(x) = r.rst {
                f(x);
            }
        }
        for l in &self.latches {
            f(l.d);
        }
        for m in &self.mems {
            for r in &m.reads {
                r.addr.iter().chain(&r.clk).for_each(|&a| f(a));
            }
            if let Some(w) = &m.write {
                w.addr.iter().chain(&w.data).for_each(|&a| f(a));
                f(w.clk);
                f(w.en);
            }
        }
        for m in &self.net.muls {
            m.a.bits.iter().chain(&m.b.bits).chain(&m.clk).chain(&m.rst).for_each(|&l| f(l));
        }
    }

    /// Consumidores de cada nodo, entre puertas y sumideros.
    fn fanout(&self) -> HashMap<u32, u32> {
        let mut fanout: HashMap<u32, u32> = HashMap::new();
        for n in 0..self.net.len() as u32 {
            for l in self.net.operands(n).into_iter().flatten() {
                *fanout.entry(l.node()).or_default() += 1;
            }
        }
        self.for_each_root(|l| *fanout.entry(l.node()).or_default() += 1);
        fanout
    }
    /// Elimina los registros marcados y devuelve sus nombres.
    fn remove_regs(&mut self, remove: &[bool]) -> Vec<String> {
        let mut names = Vec::new();
        let mut i = 0;
        self.regs.retain(|r| {
            i += 1;
            if remove[i - 1] {
                names.push(r.name.clone());
            }
            !remove[i - 1]
        });
        names
    }

    /// `always @(posedge clk) q <= mem[a];` → usa el registro de salida interno de la BRAM.
    fn absorb_read_registers(&mut self) -> Vec<String> {
        let fanout = self.fanout();
        let by_d: HashMap<Lit, usize> = self.regs.iter().enumerate().map(|(i, r)| (r.d, i)).collect();
        let mut remove = vec![false; self.regs.len()];
        for m in &mut self.mems {
            for r in m.reads.iter_mut().filter(|r| r.clk.is_none()) {
                let mut clk = None;
                let mut regs = Vec::new();
                let ok = r.data.iter().all(|d| match fanout.get(&d.node()) {
                    None => {
                        regs.push(None);
                        true
                    }
                    Some(1) => match by_d.get(d) {
                        Some(&ri) => {
                            let g = &self.regs[ri];
                            let same = *clk.get_or_insert(g.clk) == g.clk;
                            regs.push(Some(ri));
                            same && g.rst.is_none() && !g.init
                        }
                        None => false,
                    },
                    _ => false,
                });
                if let (true, Some(c)) = (ok, clk) {
                    r.clk = Some(c);
                    for (d, ri) in r.data.iter_mut().zip(regs) {
                        match ri {
                            Some(ri) => {
                                *d = self.regs[ri].q;
                                remove[ri] = true;
                            }
                            // Bit sin usar: nueva fuente para que ninguna sonda vea el dato registrado.
                            None => *d = self.net.input(),
                        }
                    }
                }
            }
        }
        self.remove_regs(&remove)
    }
}
