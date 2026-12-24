//! Traducción de cada celda de Yosys o iCE40 a lógica AIG, registros y latches.

use super::json::{Bit, Cell, Param};
use super::{clip, fail, too_large, Builder, Scope, MAX_NAME, R};
use crate::logic::{LLatch, LReg, Lit, LogicNet};

/// Entradas máximas de una celda `$lut`.
const MAX_LUT_WIDTH: usize = 12;

/// Celda en curso: da acceso validado a sus parámetros y conexiones.
pub(super) struct Ctx<'c, 'a> {
    pub b: &'c mut Builder<'a>,
    pub s: &'c mut Scope<'a>,
    pub cell: &'a Cell,
    /// Nombre jerárquico.
    pub name: String,
    used: Vec<bool>,
}

/// Control de un registro o latch, ya normalizado a activo alto y flanco de subida.
pub(super) struct Control {
    /// Reloj; en los latches, habilitación por nivel.
    pub clk: Lit,
    pub en: Lit,
    pub srst: Option<(Lit, Vec<bool>)>,
    /// El reset síncrono solo actúa si `en` está activo.
    pub ce_over_srst: bool,
    pub arst: Option<(Lit, Vec<bool>)>,
}

impl Control {
    pub fn new(clk: Lit) -> Self {
        Control { clk, en: Lit::TRUE, srst: None, ce_over_srst: false, arst: None }
    }
}

/// Extiende o trunca un vector.
pub(super) fn extend(v: &[Lit], width: usize, signed: bool) -> Vec<Lit> {
    let fill = if signed { v.last().copied().unwrap_or(Lit::FALSE) } else { Lit::FALSE };
    (0..width).map(|i| v.get(i).copied().unwrap_or(fill)).collect()
}

fn invert(v: &[Lit]) -> Vec<Lit> {
    v.iter().map(|&l| !l).collect()
}

/// Suma con acarreo: `(suma, acarreo de cada bit)`.
pub(super) fn add(net: &mut LogicNet, a: &[Lit], b: &[Lit], cin: Lit) -> (Vec<Lit>, Vec<Lit>) {
    let mut c = cin;
    a.iter()
        .zip(b)
        .map(|(&x, &y)| {
            let (s, co) = net.full_adder(x, y, c);
            c = co;
            (s, co)
        })
        .unzip()
}

pub(super) fn mux_vec(net: &mut LogicNet, s: Lit, t: &[Lit], e: &[Lit]) -> Vec<Lit> {
    t.iter().zip(e).map(|(&t, &e)| net.mux(s, t, e)).collect()
}

pub(super) fn equal(net: &mut LogicNet, a: &[Lit], b: &[Lit]) -> Lit {
    let v: Vec<Lit> = a.iter().zip(b).map(|(&x, &y)| !net.xor(x, y)).collect();
    net.and_many(&v)
}

/// `a < b`: no hay acarreo en `a + ~b + 1`.
fn less(net: &mut LogicNet, a: &[Lit], b: &[Lit], signed: bool) -> Lit {
    let flip = |v: &[Lit]| {
        let mut v = v.to_vec();
        if let (true, Some(m)) = (signed, v.last_mut()) {
            *m = !*m;
        }
        v
    };
    let (a, b) = (flip(a), invert(&flip(b)));
    !add(net, &a, &b, Lit::TRUE).1.last().copied().unwrap_or(Lit::TRUE)
}

/// Desplaza `v` (rellenando con `fill`) la cantidad sin signo `by`.
fn shift(net: &mut LogicNet, v: &[Lit], by: &[Lit], left: bool, fill: Lit) -> Vec<Lit> {
    let n = v.len();
    let mut v = v.to_vec();
    let stages = by.len().min((usize::BITS - n.leading_zeros()) as usize);
    for (k, &s) in by[..stages].iter().enumerate() {
        let d = 1usize << k;
        let moved: Vec<Lit> = (0..n)
            .map(|i| if left { i.checked_sub(d) } else { i.checked_add(d) })
            .map(|j| j.and_then(|j| v.get(j)).copied().unwrap_or(fill))
            .collect();
        v = mux_vec(net, s, &moved, &v);
    }
    let over = net.or_many(&by[stages..]);
    mux_vec(net, over, &vec![fill; n], &v)
}

/// Producto módulo `2^width` con árbol de sumadores completos (Baugh-Wooley si `signed`).
fn multiply(net: &mut LogicNet, a: &[Lit], b: &[Lit], width: usize, signed: bool) -> Vec<Lit> {
    let a = extend(a, width, signed);
    let b = &b[..b.len().min(width)];
    // Con signo, y salvo que el truncamiento lo haga irrelevante, el MSB de `b` pesa negativo.
    let neg_row = if signed { b.len().checked_sub(1) } else { None };
    let mut cols: Vec<Vec<Lit>> = vec![Vec::new(); width];
    for (i, &bi) in b.iter().enumerate() {
        for (j, &aj) in a[..width - i].iter().enumerate() {
            let p = net.and(aj, bi);
            cols[i + j].push(p.xor_inv(neg_row == Some(i)));
        }
        if neg_row == Some(i) {
            cols[i].push(Lit::TRUE);
        }
    }
    while cols.iter().any(|c| c.len() > 2) {
        let mut next: Vec<Vec<Lit>> = vec![Vec::new(); width + 1];
        for (i, c) in cols.iter().enumerate() {
            for t in c.chunks(3) {
                if let &[x, y, z] = t {
                    let (s, co) = net.full_adder(x, y, z);
                    next[i].push(s);
                    next[i + 1].push(co);
                } else {
                    next[i].extend(t);
                }
            }
        }
        next.truncate(width);
        cols = next;
    }
    let row = |k: usize| -> Vec<Lit> { cols.iter().map(|c| c.get(k).copied().unwrap_or(Lit::FALSE)).collect() };
    add(net, &row(0), &row(1), Lit::FALSE).0
}

/// `v`, o `-v` si `c`.
fn negate_if(net: &mut LogicNet, c: Lit, v: &[Lit]) -> Vec<Lit> {
    let flipped: Vec<Lit> = v.iter().map(|&l| net.xor(l, c)).collect();
    add(net, &flipped, &vec![Lit::FALSE; v.len()], c).0
}

/// `(cociente, resto)` truncando hacia cero, con divisor de restauración. Los operandos miden lo mismo.
/// Entre cero (`x` en Verilog) sale lo mismo que en el front-end de Verilog.
fn divide(net: &mut LogicNet, a: &[Lit], b: &[Lit], signed: bool) -> (Vec<Lit>, Vec<Lit>) {
    let sign = |v: &[Lit]| v.last().copied().filter(|_| signed).unwrap_or(Lit::FALSE);
    let (na, nb) = (sign(a), sign(b));
    let (a, b) = (negate_if(net, na, a), negate_if(net, nb, b));
    let mut quotient = vec![Lit::FALSE; a.len()];
    let mut rem: Vec<Lit> = Vec::new();
    for (i, &bit) in a.iter().enumerate().rev() {
        rem.insert(0, bit);
        // El resto parcial tiene menos bits que `b` al principio: los que sobran de `b` deben ser 0.
        let (low, high) = b.split_at(rem.len());
        let (diff, carry) = add(net, &rem, &invert(low), Lit::TRUE);
        let too_big = net.or_many(high);
        let fits = net.and(carry[carry.len() - 1], !too_big);
        rem = mux_vec(net, fits, &diff, &rem);
        quotient[i] = fits;
    }
    let flip = net.xor(na, nb);
    (negate_if(net, flip, &quotient), negate_if(net, na, &rem))
}

/// Selecciona `words[sel]` (`words.len() == width << sel.len()`).
pub(super) fn select(net: &mut LogicNet, words: &[Lit], sel: &[Lit]) -> Vec<Lit> {
    let mut v = words.to_vec();
    for &s in sel.iter().rev() {
        let (lo, hi) = v.split_at(v.len() / 2);
        v = mux_vec(net, s, hi, lo);
    }
    v
}

/// Tabla de verdad como árbol de multiplexores.
fn lut(net: &mut LogicNet, table: &[bool], inputs: &[Lit]) -> Lit {
    let t: Vec<Lit> = table.iter().map(|&b| Lit::constant(b)).collect();
    select(net, &t, inputs).first().copied().unwrap_or(Lit::FALSE)
}

impl<'c, 'a> Ctx<'c, 'a> {
    pub fn new(b: &'c mut Builder<'a>, s: &'c mut Scope<'a>, name: &str, cell: &'a Cell) -> Self {
        let name = format!("{}{}", s.prefix, clip(name, MAX_NAME));
        Ctx { b, s, name, used: vec![false; cell.connections.0.len()], cell }
    }
    pub fn net(&mut self) -> &mut LogicNet {
        &mut self.b.d.net
    }

    // --- Parámetros ---

    fn param(&self, name: &str) -> Option<&'a Param> {
        self.cell.parameters.get(name)
    }
    pub fn int_or(&self, name: &str, default: i128) -> R<i128> {
        match self.param(name).map(Param::int) {
            None => Ok(default),
            Some(Some(v)) => Ok(v),
            Some(None) => fail("BAD_PARAM", format!("el parámetro {name} no es un entero válido")),
        }
    }
    /// Parámetro obligatorio que da un tamaño.
    pub fn size(&self, name: &str) -> R<usize> {
        if self.param(name).is_none() {
            return fail("BAD_PARAM", format!("falta el parámetro {name}"));
        }
        match usize::try_from(self.int_or(name, 0)?) {
            Ok(v) if v <= 1 << 24 => Ok(v),
            _ => fail("BAD_PARAM", format!("el parámetro {name} está fuera de rango")),
        }
    }
    pub fn flag(&self, name: &str, default: bool) -> R<bool> {
        Ok(self.int_or(name, default.into())? != 0)
    }
    /// Bits de un parámetro (`x` = 0); si falta, todos valen `default`. `width` debe estar ya acotado.
    pub fn param_bits(&self, name: &str, width: usize, default: bool) -> R<Vec<bool>> {
        let Some(p) = self.param(name) else { return Ok(vec![default; width]) };
        match p.bits(width) {
            Some(v) => Ok(v.into_iter().map(|b| b == Some(true)).collect()),
            None => fail("BAD_PARAM", format!("el parámetro {name} no es un valor binario de {width} bits")),
        }
    }

    // --- Conexiones ---

    /// Conexión de un puerto con su ancho comprobado; `None` si está sin conectar.
    pub fn conn(&mut self, port: &str, width: usize) -> R<Option<&'a [Bit]>> {
        let cell = self.cell;
        let Some(i) = cell.connections.0.iter().position(|(p, _)| p == port) else { return Ok(None) };
        self.used[i] = true;
        let bits = &cell.connections.0[i].1;
        if bits.is_empty() {
            return Ok(None);
        }
        if bits.len() != width {
            let n = bits.len();
            return fail("WIDTH_MISMATCH", format!("el puerto {port} debe tener {width} bits y tiene {n}"));
        }
        Ok(Some(bits))
    }
    /// Entrada que vale `default` donde esté sin conectar.
    pub fn input_or(&mut self, port: &str, width: usize, default: bool) -> R<Vec<Lit>> {
        match self.conn(port, width)? {
            Some(bits) => bits.iter().map(|&b| self.b.read(self.s, b, default)).collect(),
            None => Ok(vec![Lit::constant(default); width]),
        }
    }
    pub fn input(&mut self, port: &str, width: usize) -> R<Vec<Lit>> {
        if width > 0 && self.conn(port, width)?.is_none() {
            return fail("MISSING_PORT", format!("el puerto {port} está sin conectar"));
        }
        self.input_or(port, width, false)
    }
    pub fn bit(&mut self, port: &str) -> R<Lit> {
        Ok(self.input(port, 1)?[0])
    }
    pub fn bit_or(&mut self, port: &str, default: bool) -> R<Lit> {
        Ok(self.input_or(port, 1, default)?[0])
    }
    /// Entrada de control cuya polaridad da el parámetro `<port>_POLARITY`.
    fn control(&mut self, port: &str) -> R<Lit> {
        let high = self.flag(&format!("{port}_POLARITY"), true)?;
        Ok(self.bit(port)?.xor_inv(!high))
    }
    pub fn drive(&mut self, bits: &[Bit], lits: &[Lit]) -> R<()> {
        bits.iter().zip(lits).try_for_each(|(&b, &l)| self.b.drive(self.s, b, l))
    }
    pub fn output(&mut self, port: &str, lits: &[Lit]) -> R<()> {
        match self.conn(port, lits.len())? {
            Some(bits) => self.drive(bits, lits),
            None => Ok(()),
        }
    }

    // --- Elementos con estado ---

    /// Nombre y valor inicial del registro que controla `q`; `None` si no está conectado a ningún net.
    fn state_bit(&mut self, q: Bit) -> R<Option<(String, Option<bool>)>> {
        match q {
            Bit::Net(id) => Ok(Some((self.s.net_name(id).0, self.s.info.inits.get(&id).copied()))),
            _ => self.b.drive(self.s, q, Lit::FALSE).map(|()| None),
        }
    }
    /// Registros con salida en `q`. El atributo `init` del net prevalece sobre `init`.
    pub fn registers(&mut self, q: &[Bit], c: &Control, d: &[Lit], init: Option<&[bool]>) -> R<()> {
        self.b.reserve(d.len().saturating_mul(8))?;
        for (i, (&qb, &d)) in q.iter().zip(d).enumerate() {
            let Some((name, attr)) = self.state_bit(qb)? else { continue };
            let reset = |r: &Option<(Lit, Vec<bool>)>| r.as_ref().map(|(l, v)| (*l, v.get(i) == Some(&true)));
            let net = &mut self.b.d.net;
            let q = net.input();
            let mut d = d;
            let srst = reset(&c.srst);
            if let (true, Some((r, v))) = (c.ce_over_srst, srst) {
                d = net.mux(r, Lit::constant(v), d);
            }
            d = net.mux(c.en, d, q);
            if let (false, Some((r, v))) = (c.ce_over_srst, srst) {
                d = net.mux(r, Lit::constant(v), d);
            }
            let (rst, rst_val) = reset(&c.arst).unzip();
            let init = attr.or(init.and_then(|v| v.get(i).copied())).unwrap_or(false);
            self.b.d.regs.push(LReg { name, clk: c.clk, rst, rst_val: rst_val.unwrap_or(false), d, q, init });
            self.b.drive(self.s, qb, q)?;
        }
        Ok(())
    }
    /// Latches transparentes mientras `c.clk` vale 1.
    fn latches(&mut self, q: &[Bit], c: &Control, d: &[Lit]) -> R<()> {
        self.b.reserve(d.len().saturating_mul(8))?;
        for (i, (&qb, &d)) in q.iter().zip(d).enumerate() {
            let Some((name, init)) = self.state_bit(qb)? else { continue };
            // El lazo arranca a 0: con valor inicial 1 se guarda el complemento.
            let inv = init == Some(true);
            let net = &mut self.b.d.net;
            let state = net.input();
            let q = state.xor_inv(inv);
            let mut d = net.mux(c.clk, d, q);
            if let Some((r, v)) = &c.arst {
                d = net.mux(*r, Lit::constant(v.get(i) == Some(&true)), d);
            }
            self.b.d.latches.push(LLatch { name, d: d.xor_inv(inv), q: state });
            self.b.drive(self.s, qb, q)?;
        }
        Ok(())
    }

    // --- Reparto por tipo de celda ---

    /// Importa la celda. `false` si su tipo no está admitido.
    pub fn import(mut self) -> R<bool> {
        let kind = self.cell.kind.as_str();
        let known = if let Some(gate) = kind.strip_prefix("$_").and_then(|k| k.strip_suffix('_')) {
            self.gate(gate)?
        } else if let Some(op) = kind.strip_prefix('$') {
            self.word(op)?
        } else if let Some(prim) = kind.strip_prefix("SB_") {
            self.ice40(prim)?
        } else {
            false
        };
        if known {
            if let Some(i) = self.used.iter().position(|u| !u) {
                let port = clip(&self.cell.connections.0[i].0, MAX_NAME);
                return fail("UNKNOWN_PORT", format!("puerto '{port}' desconocido para este tipo de celda"));
            }
        }
        Ok(known)
    }

    /// Puertas de un bit (`$_AND_`, `$_DFFE_PP_`...).
    fn gate(&mut self, kind: &str) -> R<bool> {
        if let Some((family, code)) = kind.split_once('_') {
            return self.gate_state(family, code.as_bytes());
        }
        let ports: &[&str] = match kind {
            "BUF" | "NOT" => &["A"],
            "AND" | "NAND" | "OR" | "NOR" | "XOR" | "XNOR" | "ANDNOT" | "ORNOT" => &["A", "B"],
            "MUX" | "NMUX" => &["A", "B", "S"],
            "AOI3" | "OAI3" => &["A", "B", "C"],
            "AOI4" | "OAI4" => &["A", "B", "C", "D"],
            "MUX4" => &["A", "B", "C", "D", "S", "T"],
            "MUX8" => &["A", "B", "C", "D", "E", "F", "G", "H", "S", "T", "U"],
            "MUX16" => {
                &["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "S", "T", "U", "V"]
            }
            _ => return Ok(false),
        };
        let v = ports.iter().map(|p| self.bit(p)).collect::<R<Vec<_>>>()?;
        let net = self.net();
        let y = match (kind, &v[..]) {
            ("BUF", &[a]) => a,
            ("NOT", &[a]) => !a,
            ("AND", &[a, b]) => net.and(a, b),
            ("NAND", &[a, b]) => !net.and(a, b),
            ("OR", &[a, b]) => net.or(a, b),
            ("NOR", &[a, b]) => !net.or(a, b),
            ("XOR", &[a, b]) => net.xor(a, b),
            ("XNOR", &[a, b]) => !net.xor(a, b),
            ("ANDNOT", &[a, b]) => net.and(a, !b),
            ("ORNOT", &[a, b]) => net.or(a, !b),
            ("MUX", &[a, b, s]) => net.mux(s, b, a),
            ("NMUX", &[a, b, s]) => !net.mux(s, b, a),
            ("AOI3", &[a, b, c]) => {
                let t = net.and(a, b);
                !net.or(t, c)
            }
            ("OAI3", &[a, b, c]) => {
                let t = net.or(a, b);
                !net.and(t, c)
            }
            ("AOI4", &[a, b, c, d]) => {
                let (t, u) = (net.and(a, b), net.and(c, d));
                !net.or(t, u)
            }
            ("OAI4", &[a, b, c, d]) => {
                let (t, u) = (net.or(a, b), net.or(c, d));
                !net.and(t, u)
            }
            _ => {
                let data = if v.len() > 11 { 16 } else { v.len() / 4 * 4 };
                select(net, &v[..data], &v[data..])[0]
            }
        };
        self.output("Y", &[y])?;
        Ok(true)
    }

    /// Biestables y latches de un bit. Cada letra del sufijo da una polaridad (`N`/`P`) o un valor (`0`/`1`).
    fn gate_state(&mut self, family: &str, code: &[u8]) -> R<bool> {
        // c = reloj, e = habilitación, r = reset, v = valor de reset.
        let layout = match (family, code.len()) {
            ("DFF", 1) => "c",
            ("DFFE", 2) => "ce",
            ("DFF" | "SDFF", 3) => "crv",
            ("DFFE" | "SDFFE" | "SDFFCE", 4) => "crve",
            ("DLATCH", 1) => "e",
            ("DLATCH", 3) => "erv",
            _ => return Ok(false),
        };
        let valid = |(l, c): (char, &u8)| if l == 'v' { matches!(c, b'0' | b'1') } else { matches!(c, b'N' | b'P') };
        if !layout.chars().zip(code).all(valid) {
            return Ok(false);
        }
        let at = |l: char| layout.find(l).map(|i| code[i]);
        let mut read = |port: &str, l: char| match at(l) {
            Some(c) => Ok(Some(self.bit(port)?.xor_inv(c == b'N'))),
            None => Ok(None),
        };
        let (clk, en, rst) = (read("C", 'c')?, read("E", 'e')?, read("R", 'r')?);
        let rst = rst.map(|r| (r, vec![at('v') == Some(b'1')]));
        let d = self.input("D", 1)?;
        let Some(q) = self.conn("Q", 1)? else { return Ok(true) };
        let sync = family.starts_with('S');
        let (srst, arst) = if sync { (rst, None) } else { (None, rst) };
        let en = en.unwrap_or(Lit::TRUE);
        let mut c = Control { clk: en, en, srst, ce_over_srst: family == "SDFFCE", arst };
        match clk {
            Some(clk) => {
                c.clk = clk;
                self.registers(q, &c, &d, None)?;
            }
            None => self.latches(q, &c, &d)?,
        }
        Ok(true)
    }

    /// Celdas de palabra (`$add`, `$dff`, `$mem_v2`...).
    fn word(&mut self, op: &str) -> R<bool> {
        match op {
            "not" | "pos" | "buf" | "neg" | "reduce_and" | "reduce_or" | "reduce_xor" | "reduce_xnor"
            | "reduce_bool" | "logic_not" => self.unary(op)?,
            "and" | "or" | "xor" | "xnor" | "add" | "sub" | "mul" | "div" | "mod" | "eq" | "ne" | "eqx" | "nex"
            | "lt" | "le" | "gt" | "ge" | "logic_and" | "logic_or" | "shl" | "sshl" | "shr" | "sshr" | "shift"
            | "shiftx" => self.binary(op)?,
            "alu" => self.alu()?,
            "fa" | "lcu" => self.carry(op)?,
            "mux" | "pmux" | "bmux" | "demux" | "bwmux" => self.mux(op)?,
            "lut" => {
                let w = self.size("WIDTH")?;
                if w > MAX_LUT_WIDTH {
                    return fail("BAD_PARAM", format!("la LUT tiene {w} entradas (máximo {MAX_LUT_WIDTH})"));
                }
                self.param_required("LUT")?;
                let table = self.param_bits("LUT", 1 << w, false)?;
                let a = self.input("A", w)?;
                self.b.reserve(4 << w)?;
                let y = lut(self.net(), &table, &a);
                self.output("Y", &[y])?;
            }
            "slice" => {
                let (a, w, off) = (self.operand("A")?, self.y_width()?, self.size("OFFSET")?);
                let y: Vec<Lit> = a.into_iter().skip(off).chain(std::iter::repeat(Lit::FALSE)).take(w).collect();
                self.output("Y", &y)?;
            }
            "concat" => {
                let y = [self.operand("A")?, self.operand("B")?].concat();
                self.output("Y", &y)?;
            }
            "dff" | "dffe" | "adff" | "adffe" | "sdff" | "sdffe" | "sdffce" => self.dff(op)?,
            "dlatch" | "adlatch" => {
                let w = self.size("WIDTH")?;
                let mut c = Control::new(self.control("EN")?);
                if op == "adlatch" {
                    c.arst = Some(self.reset("ARST", w)?);
                }
                let d = self.input("D", w)?;
                if let Some(q) = self.conn("Q", w)? {
                    self.latches(q, &c, &d)?;
                }
            }
            "mem" | "mem_v2" => self.mem(op == "mem_v2")?,
            "memrd" | "memrd_v2" | "memwr" | "memwr_v2" | "meminit" | "meminit_v2" => {
                return fail(
                    "MEM_NOT_COLLECTED",
                    "los puertos de la memoria están sueltos; ejecuta `memory_collect` (o `memory -nomap`) antes de \
                     `write_json`",
                )
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn param_required(&self, name: &str) -> R<()> {
        if self.param(name).is_none() {
            return fail("BAD_PARAM", format!("falta el parámetro {name}"));
        }
        Ok(())
    }
    /// Operando `A`/`B` con el ancho que declara `<port>_WIDTH`.
    fn operand(&mut self, port: &str) -> R<Vec<Lit>> {
        let w = self.size(&format!("{port}_WIDTH"))?;
        self.input(port, w)
    }
    /// Ancho de `Y`, comprobado contra su conexión para que ningún parámetro reserve memoria de más.
    fn y_width(&mut self) -> R<usize> {
        let w = self.size("Y_WIDTH")?;
        Ok(self.conn("Y", w)?.map_or(0, <[Bit]>::len))
    }
    fn unary(&mut self, op: &str) -> R<()> {
        let signed = self.flag("A_SIGNED", false)?;
        let a = self.operand("A")?;
        let w = self.y_width()?;
        self.b.reserve(a.len().saturating_add(w).saturating_mul(4))?;
        let net = &mut self.b.d.net;
        let ext = extend(&a, w, signed);
        let y = match op {
            "not" => invert(&ext),
            "pos" | "buf" => ext,
            "neg" => add(net, &invert(&ext), &vec![Lit::FALSE; w], Lit::TRUE).0,
            _ => {
                let l = match op {
                    "reduce_and" => net.and_many(&a),
                    "reduce_xor" => net.xor_many(&a),
                    "reduce_xnor" => !net.xor_many(&a),
                    "logic_not" => !net.or_many(&a),
                    _ => net.or_many(&a),
                };
                extend(&[l], w, false)
            }
        };
        self.output("Y", &y)
    }
    fn binary(&mut self, op: &str) -> R<()> {
        let (a_signed, b_signed) = (self.flag("A_SIGNED", false)?, self.flag("B_SIGNED", false)?);
        let signed = a_signed && b_signed;
        let (a, b) = (self.operand("A")?, self.operand("B")?);
        let w = self.y_width()?;
        let widest = a.len().max(b.len()).max(w);
        let per_bit = match op {
            "mul" => a.len().min(b.len()).min(w).saturating_mul(12),
            "div" | "mod" => widest.saturating_mul(16),
            "shl" | "sshl" | "shr" | "sshr" | "shift" | "shiftx" => 200,
            _ => 12,
        };
        self.b.reserve(widest.saturating_mul(per_bit))?;
        let net = &mut self.b.d.net;
        let cw = a.len().max(b.len());
        let mut cmp = |f: fn(&mut LogicNet, &[Lit], &[Lit], bool) -> Lit, swap: bool, inv: bool| {
            let (x, y) = (extend(&a, cw, signed), extend(&b, cw, signed));
            let l = if swap { f(net, &y, &x, signed) } else { f(net, &x, &y, signed) };
            extend(&[l.xor_inv(inv)], w, false)
        };
        let y = match op {
            "eq" | "eqx" => cmp(|n, a, b, _| equal(n, a, b), false, false),
            "ne" | "nex" => cmp(|n, a, b, _| equal(n, a, b), false, true),
            "lt" => cmp(less, false, false),
            "ge" => cmp(less, false, true),
            "gt" => cmp(less, true, false),
            "le" => cmp(less, true, true),
            "logic_and" | "logic_or" => {
                let (x, y) = (net.or_many(&a), net.or_many(&b));
                extend(&[if op == "logic_and" { net.and(x, y) } else { net.or(x, y) }], w, false)
            }
            "mul" if net.uses_dedicated() => net.product(&extend(&a, w, signed), &extend(&b, w, signed)),
            "mul" => {
                let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
                multiply(net, &a, &b, w, signed)
            }
            "div" | "mod" => {
                let (x, y) = (extend(&a, widest, signed), extend(&b, widest, signed));
                let (mut q, mut r) = divide(net, &x, &y, signed);
                q.truncate(w);
                r.truncate(w);
                if op == "div" {
                    q
                } else {
                    r
                }
            }
            "shl" | "sshl" => shift(net, &extend(&a, w, a_signed), &b, true, Lit::FALSE),
            "shr" | "sshr" | "shift" | "shiftx" => {
                let x = extend(&a, a.len().max(w), a_signed && op != "shiftx");
                let fill = if op == "sshr" && a_signed { x.last().copied().unwrap_or(Lit::FALSE) } else { Lit::FALSE };
                let mut y = shift(net, &x, &b, false, fill);
                if let (true, true, Some(&neg)) = (op.starts_with("shift"), b_signed, b.last()) {
                    let minus = add(net, &invert(&b), &vec![Lit::FALSE; b.len()], Lit::TRUE).0;
                    let left = shift(net, &x, &minus, true, Lit::FALSE);
                    y = mux_vec(net, neg, &left, &y);
                }
                y.truncate(w);
                y
            }
            _ => {
                let (x, y) = (extend(&a, w, signed), extend(&b, w, signed));
                match op {
                    "add" => add(net, &x, &y, Lit::FALSE).0,
                    "sub" => add(net, &x, &invert(&y), Lit::TRUE).0,
                    _ => x
                        .iter()
                        .zip(&y)
                        .map(|(&a, &b)| match op {
                            "and" => net.and(a, b),
                            "or" => net.or(a, b),
                            "xor" => net.xor(a, b),
                            _ => !net.xor(a, b),
                        })
                        .collect(),
                }
            }
        };
        self.output("Y", &y)
    }
    fn alu(&mut self) -> R<()> {
        let signed = self.flag("A_SIGNED", false)? && self.flag("B_SIGNED", false)?;
        let (a, b) = (self.operand("A")?, self.operand("B")?);
        let (ci, bi) = (self.bit("CI")?, self.bit("BI")?);
        let w = self.size("Y_WIDTH")?;
        // El ancho lo confirma cualquiera de las tres salidas que esté conectada.
        let mut width = 0;
        for port in ["X", "Y", "CO"] {
            width = width.max(self.conn(port, w)?.map_or(0, <[Bit]>::len));
        }
        self.b.reserve(width.saturating_mul(16))?;
        let net = self.net();
        let a = extend(&a, width, signed);
        let b: Vec<Lit> = extend(&b, width, signed).iter().map(|&l| net.xor(l, bi)).collect();
        let x: Vec<Lit> = a.iter().zip(&b).map(|(&a, &b)| net.xor(a, b)).collect();
        let (y, co) = add(net, &a, &b, ci);
        self.output("X", &x)?;
        self.output("Y", &y)?;
        self.output("CO", &co)
    }
    /// `$fa` (sumadores completos independientes) y `$lcu` (cadena de acarreo).
    fn carry(&mut self, op: &str) -> R<()> {
        let w = self.size("WIDTH")?;
        if op == "fa" {
            let (a, b, c) = (self.input("A", w)?, self.input("B", w)?, self.input("C", w)?);
            self.b.reserve(w.saturating_mul(16))?;
            let net = self.net();
            let (y, x): (Vec<Lit>, Vec<Lit>) = (0..w).map(|i| net.full_adder(a[i], b[i], c[i])).unzip();
            self.output("X", &x)?;
            return self.output("Y", &y);
        }
        let (p, g, mut c) = (self.input("P", w)?, self.input("G", w)?, self.bit("CI")?);
        self.b.reserve(w.saturating_mul(4))?;
        let net = self.net();
        let mut co = Vec::with_capacity(w);
        for (&p, &g) in p.iter().zip(&g) {
            c = net.propagate(p, g, c);
            co.push(c);
        }
        self.output("CO", &co)
    }
    fn mux(&mut self, op: &str) -> R<()> {
        let w = self.size("WIDTH")?;
        let sw = match op {
            "mux" => 1,
            "bwmux" => w,
            _ => self.size("S_WIDTH")?,
        };
        let sel = self.input("S", sw)?;
        let words = if matches!(op, "bmux" | "demux") {
            match u32::try_from(sw).ok().and_then(|s| 1usize.checked_shl(s)).filter(|&n| n <= 1 << 24) {
                Some(n) => n,
                None => return too_large("el multiplexor tiene demasiadas entradas"),
            }
        } else {
            sw
        };
        let many = w.saturating_mul(words);
        let y = match op {
            "bmux" => {
                let a = self.input("A", many)?;
                self.b.reserve(many.saturating_mul(4))?;
                select(self.net(), &a, &sel)
            }
            "demux" => {
                let a = self.input("A", w)?;
                if self.conn("Y", many)?.is_none() {
                    return Ok(());
                }
                self.b.reserve(many.saturating_mul(sw + 1))?;
                let net = self.net();
                let mut y = Vec::with_capacity(many);
                for i in 0..words {
                    let s: Vec<Lit> = sel.iter().enumerate().map(|(k, &s)| s.xor_inv(i >> k & 1 == 0)).collect();
                    let hit = net.and_many(&s);
                    y.extend(a.iter().map(|&a| net.and(hit, a)));
                }
                y
            }
            "bwmux" => {
                let (a, b) = (self.input("A", w)?, self.input("B", w)?);
                self.b.reserve(w.saturating_mul(4))?;
                let net = self.net();
                (0..w).map(|i| net.mux(sel[i], b[i], a[i])).collect()
            }
            _ => {
                let (a, b) = (self.input("A", w)?, self.input("B", many)?);
                self.b.reserve(many.saturating_mul(4))?;
                if let ("mux", &[s]) = (op, &sel[..]) {
                    // Una rama `x` es indiferente: elegir la otra evita lógica y deja ver las
                    // direcciones comunes de los puertos de memoria.
                    let undef = [self.conn("A", w)?, self.conn("B", w)?].map(|c| c.unwrap_or(&[]));
                    let net = self.net();
                    (0..w)
                        .map(|i| match undef.map(|c| c.get(i) == Some(&Bit::Undef)) {
                            [true, _] => b[i],
                            [_, true] => a[i],
                            _ => net.mux(s, b[i], a[i]),
                        })
                        .collect()
                } else {
                    let net = self.net();
                    // Selección one-hot; `A` si no hay ninguna activa.
                    let none = !net.or_many(&sel);
                    (0..w)
                        .map(|i| {
                            let mut t: Vec<Lit> =
                                sel.iter().enumerate().map(|(k, &s)| net.and(s, b[k * w + i])).collect();
                            t.push(net.and(none, a[i]));
                            net.or_many(&t)
                        })
                        .collect()
                }
            }
        };
        self.output("Y", &y)
    }
    fn reset(&mut self, port: &str, width: usize) -> R<(Lit, Vec<bool>)> {
        let r = self.control(port)?;
        // `D` acota el ancho antes de reservar el valor de reset.
        self.input("D", width)?;
        Ok((r, self.param_bits(&format!("{port}_VALUE"), width, false)?))
    }
    fn dff(&mut self, op: &str) -> R<()> {
        let w = self.size("WIDTH")?;
        let d = self.input("D", w)?;
        let mut c = Control::new(self.control("CLK")?);
        if op.ends_with('e') {
            c.en = self.control("EN")?;
        }
        if op.starts_with('a') {
            c.arst = Some(self.reset("ARST", w)?);
        }
        if op.starts_with('s') {
            c.srst = Some(self.reset("SRST", w)?);
            c.ce_over_srst = op == "sdffce";
        }
        match self.conn("Q", w)? {
            Some(q) => self.registers(q, &c, &d, None),
            None => Ok(()),
        }
    }

    /// Primitivas de iCE40 (`SB_*`).
    fn ice40(&mut self, prim: &str) -> R<bool> {
        if let Some(rest) = prim.strip_prefix("DFF") {
            return self.sb_dff(rest);
        }
        if let Some(edges) = prim.strip_prefix("RAM40_4K") {
            let (nr, nw) = match edges {
                "" => (false, false),
                "NR" => (true, false),
                "NW" => (false, true),
                "NRNW" => (true, true),
                _ => return Ok(false),
            };
            self.sb_ram(nr, nw)?;
            return Ok(true);
        }
        match prim {
            "LUT4" => {
                let table = self.param_bits("LUT_INIT", 16, false)?;
                let i = ["I0", "I1", "I2", "I3"].into_iter().map(|p| self.bit_or(p, false)).collect::<R<Vec<_>>>()?;
                let y = lut(self.net(), &table, &i);
                self.output("O", &[y])?;
            }
            "CARRY" => {
                let (a, b, c) = (self.bit_or("I0", false)?, self.bit_or("I1", false)?, self.bit_or("CI", false)?);
                let co = self.net().full_adder(a, b, c).1;
                self.output("CO", &[co])?;
            }
            "GB" => {
                let a = self.bit("USER_SIGNAL_TO_GLOBAL_BUFFER")?;
                self.output("GLOBAL_BUFFER_OUTPUT", &[a])?;
            }
            "MAC16" => return self.sb_mac16(),
            "IO" | "GB_IO" => self.sb_io(prim == "GB_IO")?,
            _ => return Ok(false),
        }
        Ok(true)
    }
    /// `SB_DFF[N][E][SR|R|SS|S]`.
    fn sb_dff(&mut self, rest: &str) -> R<bool> {
        let (neg, rest) = rest.strip_prefix('N').map_or((false, rest), |r| (true, r));
        let (has_en, rest) = rest.strip_prefix('E').map_or((false, rest), |r| (true, r));
        let (port, sync) = match rest {
            "" => (None, false),
            "SR" => (Some("R"), true),
            "R" => (Some("R"), false),
            "SS" => (Some("S"), true),
            "S" => (Some("S"), false),
            _ => return Ok(false),
        };
        let mut c = Control::new(self.bit("C")?.xor_inv(neg));
        if has_en {
            c.en = self.bit_or("E", true)?;
        }
        if let Some(p) = port {
            let rst = Some((self.bit_or(p, false)?, vec![p == "S"]));
            // En iCE40 la habilitación manda sobre el reset síncrono.
            (c.srst, c.arst, c.ce_over_srst) = if sync { (rst, None, true) } else { (None, rst, false) };
        }
        let d = self.bit_or("D", false)?;
        if let Some(q) = self.conn("Q", 1)? {
            self.registers(q, &c, &[d], None)?;
        }
        Ok(true)
    }
    /// `SB_IO`/`SB_GB_IO` sin registros ni triestado: conexión directa con el pin.
    fn sb_io(&mut self, global: bool) -> R<()> {
        let mode = self.param_bits("PIN_TYPE", 6, false)?;
        let mode = mode.iter().rev().fold(0u8, |a, &b| a << 1 | u8::from(b));
        // Puertos sin efecto en los modos admitidos.
        for p in ["LATCH_INPUT_VALUE", "CLOCK_ENABLE", "INPUT_CLK", "OUTPUT_CLK", "D_OUT_1"] {
            self.conn(p, 1)?;
        }
        let oe = self.bit_or("OUTPUT_ENABLE", false)?;
        let dout = self.bit_or("D_OUT_0", false)?;
        let pin = self.conn("PACKAGE_PIN", 1)?;
        let din = self.conn("D_IN_0", 1)?;
        let bad = |what: &str| fail("UNSUPPORTED_IO", format!("SB_IO con {what} (PIN_TYPE = {mode:06b})"));
        if self.conn("D_IN_1", 1)?.is_some() {
            return bad("entrada DDR");
        }
        if din.is_some() && mode & 3 != 1 {
            return bad("entrada registrada o retenida");
        }
        let Some(pin) = pin else { return fail("MISSING_PORT", "el puerto PACKAGE_PIN está sin conectar") };
        let value = match mode >> 2 {
            0 => self.b.read(self.s, pin[0], false)?,
            0b0110 => dout,
            0b1010 if oe == Lit::TRUE => dout,
            _ => return bad("salida registrada o triestado"),
        };
        if mode >> 2 != 0 {
            self.drive(pin, &[value])?;
        }
        if let Some(din) = din {
            self.drive(din, &[value])?;
        }
        if global {
            self.output("GLOBAL_BUFFER_OUTPUT", &[value])?;
        }
        Ok(())
    }
}
