//! Placa de desarrollo virtual y fichero de restricciones de pines (`.pcf`).
//!
//! | Pin                 | Dirección | Significado                                                  |
//! |---------------------|-----------|--------------------------------------------------------------|
//! | `CLK`               | entrada   | reloj de la placa                                            |
//! | `RST`               | entrada   | botón de reset, vale 1 mientras se pulsa                     |
//! | `SW[0..15]`         | entrada   | interruptores                                                |
//! | `BTN[0..4]`         | entrada   | botones; alias `BTNC BTNU BTND BTNL BTNR` = 0..4             |
//! | `LED[0..15]`        | salida    | LED, encendido con 1                                         |
//! | `SEG_VAL[0..15]`    | salida    | valor que la placa muestra en hexadecimal en los 4 dígitos   |
//! | `AN[0..3]`          | salida    | selección de dígito, activa a **nivel bajo**; `AN[0]` = derecha |
//! | `SEG[0..6]`         | salida    | segmentos a..g, encendidos a **nivel bajo**                  |
//!
//! El visualizador se maneja con `SEG_VAL` (la placa decodifica) o, alternativamente, con `AN`/`SEG`
//! multiplexados: la placa memoriza los segmentos de cada dígito mientras su `AN` está activo, así que
//! basta con que el diseño los recorra a cualquier velocidad.

use crate::error::{DResult, Diagnostic, Loc, Stage};
use crate::netlist::{NetId, PortDir, TopPort};
use serde::{Serialize, Serializer};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Tamaño máximo de un `.pcf`.
pub const MAX_PCF_BYTES: usize = 256 * 1024;
/// A partir de este número de errores se deja de analizar.
const MAX_DIAGS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BoardPin {
    Clk,
    Rst,
    Sw(u8),
    Btn(u8),
    Led(u8),
    SegVal(u8),
    An(u8),
    Seg(u8),
}

/// Banco indexado: nombre, número de pines y constructor.
type Bank = (&'static str, u8, fn(u8) -> BoardPin);
const BANKS: [Bank; 6] = [
    ("SW", 16, BoardPin::Sw),
    ("BTN", 5, BoardPin::Btn),
    ("LED", 16, BoardPin::Led),
    ("SEG_VAL", 16, BoardPin::SegVal),
    ("AN", 4, BoardPin::An),
    ("SEG", 7, BoardPin::Seg),
];
const BUTTON_ALIASES: [&str; 5] = ["BTNC", "BTNU", "BTND", "BTNL", "BTNR"];
const PIN_HELP: &str =
    "CLK, RST, SW[0..15], BTN[0..4] (BTNC BTNU BTND BTNL BTNR), LED[0..15], SEG_VAL[0..15], AN[0..3], SEG[0..6]";

impl BoardPin {
    /// Acepta `SW[3]`, `SW3`, `BTNC`, `CLK`..., sin distinguir mayúsculas.
    pub fn parse(text: &str) -> Option<BoardPin> {
        match Self::parse_range(text)?.as_slice() {
            [p] => Some(*p),
            _ => None,
        }
    }

    /// Como [`parse`](Self::parse), pero admite además rangos `SW[7:0]` (en el orden escrito).
    fn parse_range(text: &str) -> Option<Vec<BoardPin>> {
        let up = text.to_ascii_uppercase();
        match up.as_str() {
            "CLK" => return Some(vec![BoardPin::Clk]),
            "RST" => return Some(vec![BoardPin::Rst]),
            _ => {}
        }
        if let Some(i) = BUTTON_ALIASES.iter().position(|a| *a == up) {
            return Some(vec![BoardPin::Btn(i as u8)]);
        }
        let split = up.find(|c: char| c == '[' || c.is_ascii_digit())?;
        let (bank, rest) = up.split_at(split);
        let &(_, count, make) = BANKS.iter().find(|b| b.0 == bank)?;
        let index = match rest.strip_prefix('[') {
            Some(r) => r.strip_suffix(']')?,
            None if rest.contains(':') => return None,
            None => rest,
        };
        let (hi, lo) = index.split_once(':').unwrap_or((index, index));
        let (hi, lo) = (parse_index(hi)?, parse_index(lo)?);
        if hi.max(lo) >= count as u32 {
            return None;
        }
        Some(range(hi, lo).map(|i| make(i as u8)).collect())
    }

    /// Dirección **vista desde el diseño**: los interruptores son entradas y los LED, salidas.
    pub fn dir(self) -> PortDir {
        match self {
            BoardPin::Clk | BoardPin::Rst | BoardPin::Sw(_) | BoardPin::Btn(_) => PortDir::Input,
            _ => PortDir::Output,
        }
    }
}

impl fmt::Display for BoardPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BoardPin::Clk => f.write_str("CLK"),
            BoardPin::Rst => f.write_str("RST"),
            BoardPin::Sw(i) => write!(f, "SW[{i}]"),
            BoardPin::Btn(i) => write!(f, "BTN[{i}]"),
            BoardPin::Led(i) => write!(f, "LED[{i}]"),
            BoardPin::SegVal(i) => write!(f, "SEG_VAL[{i}]"),
            BoardPin::An(i) => write!(f, "AN[{i}]"),
            BoardPin::Seg(i) => write!(f, "SEG[{i}]"),
        }
    }
}

/// Se serializa como texto: `"SW[3]"`.
impl Serialize for BoardPin {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Índice decimal pequeño, sin signo ni espacios.
fn parse_index(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Recorre `hi..=lo` en el orden escrito, sea ascendente o descendente.
fn range(hi: u32, lo: u32) -> impl Iterator<Item = u32> {
    let n = hi.abs_diff(lo);
    (0..=n).map(move |k| if hi >= lo { hi - k } else { hi + k })
}

/// Recorta texto del usuario para citarlo en un mensaje.
pub(crate) fn quote(s: &str) -> String {
    const MAX: usize = 40;
    let mut out: String = s.chars().take(MAX).collect();
    if s.chars().nth(MAX).is_some() {
        out.push('…');
    }
    out
}

/// Candidato más parecido a `name` (distancia de edición, sin distinguir mayúsculas), si lo hay.
pub(crate) fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    const MAX_LEN: usize = 48;
    const MAX_CANDIDATES: usize = 1000;
    let a: Vec<char> = name.chars().take(MAX_LEN + 1).flat_map(char::to_lowercase).collect();
    if a.len() > MAX_LEN {
        return None;
    }
    let limit = ((a.len() + 1) / 3).max(1);
    let mut best: Option<(usize, &str)> = None;
    for cand in candidates.take(MAX_CANDIDATES) {
        let b: Vec<char> = cand.chars().take(MAX_LEN + 1).flat_map(char::to_lowercase).collect();
        if b.len() > MAX_LEN || a.len().abs_diff(b.len()) > limit {
            continue;
        }
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut diag = i;
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let subst = diag + (ca != cb) as usize;
                diag = row[j + 1];
                row[j + 1] = subst.min(diag + 1).min(row[j] + 1);
            }
        }
        let dist = row[b.len()];
        if dist <= limit && best.is_none_or(|(d, _)| dist < d) {
            best = Some((dist, cand));
        }
    }
    best.map(|(_, c)| c)
}

/// Qué hacer si el diseño no tiene el puerto citado en una línea del `.pcf`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingPort {
    Error,
    /// `--warn-no-port`
    Warn,
    /// `-nowarn`
    Ignore,
}

/// Una línea `set_io`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcfEntry {
    pub port: String,
    /// Bits del puerto, emparejados uno a uno con `pins`. `None` = puerto completo, con `pins` del
    /// bit más significativo al menos significativo.
    pub bits: Option<Vec<u32>>,
    pub pins: Vec<BoardPin>,
    pub missing: MissingPort,
    /// Posición del nombre del puerto.
    pub loc: Loc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pcf {
    pub entries: Vec<PcfEntry>,
}

/// Divide una línea en palabras `(columna desde 1, texto)`, descartando el comentario.
fn words(line: &str) -> Vec<(u32, &str)> {
    let code = line.split('#').next().unwrap_or("");
    let mut out = Vec::new();
    let mut start: Option<(u32, usize)> = None;
    for (col, (at, c)) in (1u32..).zip(code.char_indices()) {
        match (c.is_whitespace(), start) {
            (true, Some((scol, s))) => {
                out.push((scol, &code[s..at]));
                start = None;
            }
            (false, None) => start = Some((col, at)),
            _ => {}
        }
    }
    if let Some((scol, s)) = start {
        out.push((scol, &code[s..]));
    }
    out
}

/// Separa `sw[7:0]` en nombre y rango; `sw` no tiene rango. `None` si el índice está mal escrito.
fn split_port(text: &str) -> Option<(&str, Option<(u32, u32)>)> {
    let (name, range) = match text.strip_suffix(']') {
        Some(t) => {
            let (name, index) = t.rsplit_once('[')?;
            let (hi, lo) = index.split_once(':').unwrap_or((index, index));
            (name, Some((parse_index(hi)?, parse_index(lo)?)))
        }
        None if text.contains('[') => return None,
        None => (text, None),
    };
    (!name.is_empty()).then_some((name, range))
}

fn parse_set_io(words: &[(u32, &str)], line: u32) -> Result<PcfEntry, Diagnostic> {
    let end = words.last().map_or(1, |(c, w)| c.saturating_add(w.chars().count() as u32));
    let syntax = |col: u32, msg: String| Diagnostic::error(Stage::Pcf, "PCF_SYNTAX", msg, Loc::new(line, col));
    let mut missing = MissingPort::Error;
    let mut args: Vec<(u32, &str)> = Vec::new();
    let mut it = words.iter().skip(1);
    while let Some(&(col, w)) = it.next() {
        match w {
            "-nowarn" => missing = MissingPort::Ignore,
            "--warn-no-port" => missing = MissingPort::Warn,
            // Opciones eléctricas de la herramienta real: sin efecto en la placa virtual.
            "-pullup" | "-pullup_resistor" => {
                if it.next().is_none() {
                    return Err(syntax(end, format!("falta el valor de la opción {w}")));
                }
            }
            _ if w.starts_with('-') => return Err(syntax(col, format!("opción desconocida '{}'", quote(w)))),
            _ => args.push((col, w)),
        }
    }
    let (port, pin) = match args[..] {
        [port, pin] => (port, pin),
        [_, _, (col, extra), ..] if extra.starts_with("//") => {
            return Err(syntax(col, "los comentarios de un .pcf empiezan por '#', no por '//'".into()));
        }
        [_, _, (col, extra), ..] => return Err(syntax(col, format!("sobra '{}' al final de la línea", quote(extra)))),
        _ => return Err(syntax(end, "se esperaba: set_io <puerto> <pin>, p. ej. set_io led[0] LED[0]".into())),
    };
    for (col, text) in [port, pin] {
        if let Some(c) = text.chars().last().filter(|c| matches!(c, ';' | ',')) {
            let col = col.saturating_add(text.chars().count() as u32 - 1);
            return Err(syntax(
                col,
                format!("sobra '{c}': puerto y pin se separan con espacios y la línea no lleva final"),
            ));
        }
    }
    let (name, bits) = split_port(port.1).ok_or_else(|| {
        syntax(port.0, format!("puerto mal escrito: '{}'; usa nombre, nombre[3] o nombre[7:0]", quote(port.1)))
    })?;
    let pins = BoardPin::parse_range(pin.1).ok_or_else(|| {
        let bank = BANKS.iter().find(|b| b.0.eq_ignore_ascii_case(pin.1));
        let msg = match bank {
            Some((name, n, _)) => {
                format!("falta el índice de '{name}': escribe {name}[0], o {name}[{}:0] para un bus", n - 1)
            }
            None => format!("pin desconocido '{}'; la placa tiene {PIN_HELP}", quote(pin.1)),
        };
        Diagnostic::error(Stage::Pcf, "PCF_UNKNOWN_PIN", msg, Loc::new(line, pin.0))
    })?;
    let bits = match bits {
        None => None,
        Some((hi, lo)) => {
            let n = u64::from(hi.abs_diff(lo)) + 1;
            if n != pins.len() as u64 {
                let msg =
                    format!("'{}' tiene {n} bits pero '{}' son {} pines", quote(port.1), quote(pin.1), pins.len());
                return Err(Diagnostic::error(Stage::Pcf, "PCF_WIDTH", msg, Loc::new(line, port.0)));
            }
            Some(range(hi, lo).collect())
        }
    };
    Ok(PcfEntry { port: name.to_string(), bits, pins, missing, loc: Loc::new(line, port.0) })
}

/// Analiza un `.pcf` con líneas `set_io [opciones] <puerto|puerto[bit]|puerto[a:b]> <pin|pin[a:b]>`.
///
/// Errores: `PCF_SYNTAX`, `PCF_UNKNOWN_PIN`, `PCF_WIDTH` (rangos de distinto tamaño) y `PCF_DUPLICATE`
/// (bit de puerto asignado dos veces, o dos puertos sobre el mismo pin de **salida**; un pin de
/// entrada sí puede alimentar varios puertos).
pub fn parse_pcf(text: &str) -> DResult<Pcf> {
    if text.len() > MAX_PCF_BYTES {
        let msg = format!("el fichero de pines supera el máximo de {} KiB", MAX_PCF_BYTES / 1024);
        return Err(vec![Diagnostic::error(Stage::Pcf, "PCF_SYNTAX", msg, Loc::default())]);
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut pcf = Pcf::default();
    let mut diags = Vec::new();
    let mut port_lines: HashMap<(String, Option<u32>), u32> = HashMap::new();
    let mut pin_lines: HashMap<BoardPin, u32> = HashMap::new();
    for (line, content) in (1u32..).zip(text.lines()) {
        if diags.len() >= MAX_DIAGS {
            break;
        }
        let words = words(content);
        let Some(&(col, cmd)) = words.first() else { continue };
        if cmd != "set_io" {
            let hint = match cmd {
                "set_property" | "create_clock" | "NET" => ": es un fichero de Vivado o ISE (.xdc/.ucf), no un .pcf",
                _ => "",
            };
            let msg = format!("orden desconocida '{}'{hint}; solo se admite set_io <puerto> <pin>", quote(cmd));
            diags.push(Diagnostic::error(Stage::Pcf, "PCF_SYNTAX", msg, Loc::new(line, col)));
            continue;
        }
        let entry = match parse_set_io(&words, line) {
            Ok(e) => e,
            Err(d) => {
                diags.push(d);
                continue;
            }
        };
        let mut dup = |msg: String| diags.push(Diagnostic::error(Stage::Pcf, "PCF_DUPLICATE", msg, entry.loc));
        let keys: Vec<Option<u32>> = entry.bits.as_ref().map_or(vec![None], |b| b.iter().map(|&i| Some(i)).collect());
        for bit in keys {
            if let Some(prev) = port_lines.insert((entry.port.clone(), bit), line) {
                let name = bit.map_or(quote(&entry.port), |b| format!("{}[{b}]", quote(&entry.port)));
                dup(format!("el puerto '{name}' ya se asignó en la línea {prev}"));
                break;
            }
        }
        for &pin in entry.pins.iter().filter(|p| p.dir() == PortDir::Output) {
            if let Some(prev) = pin_lines.insert(pin, line) {
                dup(format!("el pin de salida {pin} ya lo controla el puerto de la línea {prev}"));
                break;
            }
        }
        pcf.entries.push(entry);
    }
    if diags.is_empty() {
        Ok(pcf)
    } else {
        Err(diags)
    }
}

/// Un bit de puerto conectado a un pin de la placa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BoundPin {
    /// Índice del puerto en la lista pasada a [`bind`] (`Netlist::ports`).
    pub port: usize,
    /// Bit dentro del puerto, 0 = menos significativo.
    pub bit: usize,
    pub net: NetId,
    pub pin: BoardPin,
}

/// Correspondencia entre pads del diseño y pines de la placa, ordenada por puerto y bit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PinMap {
    pub pins: Vec<BoundPin>,
}

impl PinMap {
    /// Pines que la placa entrega al diseño (`CLK` incluido).
    pub fn inputs(&self) -> impl Iterator<Item = &BoundPin> {
        self.pins.iter().filter(|p| p.pin.dir() == PortDir::Input)
    }
    /// Pines que el diseño controla.
    pub fn outputs(&self) -> impl Iterator<Item = &BoundPin> {
        self.pins.iter().filter(|p| p.pin.dir() == PortDir::Output)
    }
    /// Nets conectados al reloj de la placa.
    pub fn clock_nets(&self) -> impl Iterator<Item = NetId> + '_ {
        self.pins.iter().filter(|p| p.pin == BoardPin::Clk).map(|p| p.net)
    }
    /// Pin asignado a un bit de puerto.
    pub fn pin_of(&self, port: usize, bit: usize) -> Option<BoardPin> {
        self.pins.iter().find(|p| p.port == port && p.bit == bit).map(|p| p.pin)
    }
    /// Cómo maneja el diseño el visualizador. `SEG_VAL` tiene prioridad sobre `AN`/`SEG`.
    pub fn seg_mode(&self) -> SegMode {
        let has = |f: fn(&BoardPin) -> bool| self.pins.iter().any(|p| f(&p.pin));
        if has(|p| matches!(p, BoardPin::SegVal(_))) {
            SegMode::Value
        } else if has(|p| matches!(p, BoardPin::An(_) | BoardPin::Seg(_))) {
            SegMode::Multiplexed
        } else {
            SegMode::Off
        }
    }
}

fn dir_name(d: PortDir) -> &'static str {
    match d {
        PortDir::Input => "entrada",
        PortDir::Output => "salida",
    }
}

/// `7:0` o `3`, para los tramos contiguos de una lista ascendente de bits.
fn bit_ranges(bits: &[usize]) -> String {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for &b in bits {
        match runs.last_mut() {
            Some((_, hi)) if *hi + 1 == b => *hi = b,
            _ => runs.push((b, b)),
        }
    }
    let text = |&(lo, hi): &(usize, usize)| if lo == hi { format!("{lo}") } else { format!("{hi}:{lo}") };
    let mut out: Vec<String> = runs.iter().rev().take(8).map(text).collect();
    if runs.len() > out.len() {
        out.push("…".into());
    }
    out.join(",")
}

/// Asocia las restricciones a los puertos del diseño. Los índices del `.pcf` cuentan desde 0 en el bit
/// menos significativo del puerto.
///
/// Errores: `PCF_UNKNOWN_PORT`, `PCF_DIRECTION`, `PCF_WIDTH`, `PCF_DUPLICATE`. Avisos:
/// `PCF_UNCONSTRAINED` (uno por puerto con bits sin pin), `PCF_SEG_CONFLICT` y, con `--warn-no-port`,
/// `PCF_UNKNOWN_PORT`.
pub fn bind(pcf: &Pcf, ports: &[TopPort]) -> DResult<(PinMap, Vec<Diagnostic>)> {
    let mut by_name: HashMap<&str, usize> = HashMap::new();
    for (i, p) in ports.iter().enumerate() {
        by_name.entry(p.name.as_str()).or_insert(i);
    }
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut map = PinMap::default();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for e in &pcf.entries {
        if errors.len() >= MAX_DIAGS {
            break;
        }
        let mut error = |code: &str, msg: String| errors.push(Diagnostic::error(Stage::Pcf, code, msg, e.loc));
        let found = by_name.get(e.port.as_str()).and_then(|&i| Some((i, ports.get(i)?)));
        let Some((index, port)) = found else {
            if e.missing == MissingPort::Ignore || (e.missing == MissingPort::Warn && warnings.len() >= MAX_DIAGS) {
                continue;
            }
            let hint = closest(&e.port, ports.iter().map(|p| p.name.as_str()))
                .map_or(String::new(), |c| format!("; ¿querías decir '{}'?", quote(c)));
            let msg = format!("el módulo superior no tiene ningún puerto '{}'{hint}", quote(&e.port));
            if e.missing == MissingPort::Warn {
                warnings.push(Diagnostic::warning(Stage::Pcf, "PCF_UNKNOWN_PORT", msg, e.loc));
            } else {
                error("PCF_UNKNOWN_PORT", msg);
            }
            continue;
        };
        let name = quote(&port.name);
        if let Some(pin) = e.pins.iter().find(|p| p.dir() != port.dir) {
            let (d, b) = (dir_name(port.dir), dir_name(pin.dir()));
            error(
                "PCF_DIRECTION",
                format!("'{name}' es una {d} del diseño, pero {pin} solo puede conectarse a una {b}"),
            );
            continue;
        }
        let width = port.nets.len();
        let bits: Vec<usize> = match &e.bits {
            Some(b) => b.iter().map(|&b| b as usize).collect(),
            None if e.pins.len() == width => (0..width).rev().collect(),
            None => {
                let n = e.pins.len();
                error("PCF_WIDTH", format!("el puerto '{name}' tiene {width} bits pero se le asignan {n} pines"));
                continue;
            }
        };
        for (&bit, &pin) in bits.iter().zip(&e.pins) {
            let Some(&net) = port.nets.get(bit) else {
                error("PCF_UNKNOWN_PORT", format!("'{name}' solo tiene {width} bits: no existe '{name}[{bit}]'"));
                break;
            };
            if !seen.insert((index, bit)) {
                error("PCF_DUPLICATE", format!("'{name}[{bit}]' ya tiene un pin asignado en otra línea"));
                break;
            }
            map.pins.push(BoundPin { port: index, bit, net, pin });
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    map.pins.sort_by_key(|p| (p.port, p.bit));
    for (i, p) in ports.iter().enumerate() {
        let free: Vec<usize> = (0..p.nets.len()).filter(|&b| !seen.contains(&(i, b))).collect();
        if free.is_empty() {
            continue;
        }
        let name = quote(&p.name);
        let what = if p.nets.len() == 1 { name } else { format!("{name}[{}]", bit_ranges(&free)) };
        let effect = match p.dir {
            PortDir::Input => "valdrá siempre 0",
            PortDir::Output => "no se verá en la placa",
        };
        let msg = format!("'{what}' no tiene pin en la placa: {effect}");
        warnings.push(Diagnostic::warning(Stage::Pcf, "PCF_UNCONSTRAINED", msg, Loc::default()));
    }
    let raw_seg = map.pins.iter().any(|p| matches!(p.pin, BoardPin::An(_) | BoardPin::Seg(_)));
    if raw_seg && map.seg_mode() == SegMode::Value {
        let msg = "se usan a la vez SEG_VAL y AN/SEG: el visualizador mostrará SEG_VAL";
        warnings.push(Diagnostic::warning(Stage::Pcf, "PCF_SEG_CONFLICT", msg, Loc::default()));
    }
    Ok((map, warnings))
}

/// Función que sugiere el nombre de un puerto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Clock,
    Reset,
    Button,
    Switch,
    Led,
    SegValue,
    Anode,
    Segments,
    Other,
}

/// Entradas de 1 bit cuyo nombre indica un reset activo a nivel bajo.
pub fn active_low_resets(ports: &[TopPort]) -> impl Iterator<Item = usize> + '_ {
    const NAMES: [&str; 8] = ["rst_n", "rstn", "reset_n", "resetn", "nrst", "nreset", "n_rst", "n_reset"];
    let matches = |p: &TopPort| {
        let lower = p.name.to_lowercase();
        let name = lower.strip_suffix("_i").unwrap_or(&lower);
        p.dir == PortDir::Input && p.nets.len() == 1 && NAMES.iter().any(|s| name.ends_with(s))
    };
    ports.iter().enumerate().filter(move |(_, p)| matches(p)).map(|(i, _)| i)
}

fn guess_role(port: &TopPort) -> Role {
    let lower = port.name.to_lowercase();
    let mut n = lower.as_str();
    n = n.strip_prefix("i_").or_else(|| n.strip_prefix("o_")).unwrap_or(n);
    for suffix in ["_i", "_o", "_in", "_out"] {
        n = n.strip_suffix(suffix).unwrap_or(n);
    }
    let starts = |v: &[&str]| v.iter().any(|p| n.starts_with(p));
    let single = port.nets.len() == 1;
    match port.dir {
        PortDir::Input => {
            if single && (starts(&["clk", "clock", "reloj"]) || n.ends_with("clk") || n.ends_with("clock")) {
                Role::Clock
            } else if active_low_resets(std::slice::from_ref(port)).next().is_some() {
                // No va al botón RST: suelto vale 0 y el diseño no arrancaría nunca.
                Role::Other
            } else if single && (starts(&["rst", "reset"]) || n.ends_with("rst") || n.ends_with("reset")) {
                Role::Reset
            } else if starts(&["btn", "button", "boton", "key", "push"]) {
                Role::Button
            } else if starts(&["sw", "interruptor"]) {
                Role::Switch
            } else {
                Role::Other
            }
        }
        PortDir::Output => match n {
            _ if (n == "an" || starts(&["anode", "anodo"])) && port.nets.len() <= 8 => Role::Anode,
            "seg" | "segs" | "sseg" | "segments" | "segmentos" | "cathodes" | "catodos" if port.nets.len() <= 8 => {
                Role::Segments
            }
            _ if starts(&["led"]) => Role::Led,
            _ if starts(&["seg", "value", "valor", "hex", "display"]) => Role::SegValue,
            _ => Role::Other,
        },
    }
}

/// Pines todavía libres, en orden de reparto.
struct FreePins(Vec<BoardPin>);

impl FreePins {
    fn new() -> Self {
        let banks = BANKS.iter().flat_map(|&(_, n, make)| (0..n).map(make));
        FreePins([BoardPin::Clk, BoardPin::Rst].into_iter().chain(banks).collect())
    }
    /// Da pines que cumplan `want` a los bits que aún no tengan.
    fn give(&mut self, slots: &mut [Option<BoardPin>], want: impl Fn(BoardPin) -> bool) {
        for s in slots.iter_mut().filter(|s| s.is_none()) {
            let Some(i) = self.0.iter().position(|&p| want(p)) else { return };
            *s = Some(self.0.remove(i));
        }
    }
}

/// Genera un `.pcf` razonable a partir de los nombres de los puertos. Lo que no se reconoce ocupa los
/// primeros pines libres (entradas: `SW` y después `BTN`; salidas: `LED` y después `SEG_VAL`); los
/// bits que no caben quedan anotados en un comentario.
pub fn auto_pcf(ports: &[TopPort]) -> String {
    let mut free = FreePins::new();
    let mut slots: Vec<Vec<Option<BoardPin>>> = ports.iter().map(|p| vec![None; p.nets.len()]).collect();
    let mut roles: Vec<Role> = ports.iter().map(guess_role).collect();
    if roles.contains(&Role::Anode) && !roles.contains(&Role::Segments) {
        // Con ánodos, los siete segmentos pueden llamarse de cualquier forma (`LED_out`, `display`...).
        if let Some(i) = ports.iter().position(|p| p.dir == PortDir::Output && p.nets.len() == 7) {
            roles[i] = Role::Segments;
        }
    }
    let mux = roles.contains(&Role::Anode) && roles.contains(&Role::Segments);
    for (role, slot) in roles.iter().zip(&mut slots) {
        match role {
            Role::Clock => free.give(slot, |p| p == BoardPin::Clk),
            Role::Reset => free.give(slot, |p| p == BoardPin::Rst),
            Role::Button => free.give(slot, |p| matches!(p, BoardPin::Btn(_))),
            Role::Switch => free.give(slot, |p| matches!(p, BoardPin::Sw(_))),
            Role::Led => free.give(slot, |p| matches!(p, BoardPin::Led(_))),
            Role::Anode if mux => free.give(slot, |p| matches!(p, BoardPin::An(_))),
            Role::Segments if mux => free.give(slot, |p| matches!(p, BoardPin::Seg(_))),
            Role::SegValue | Role::Segments if !mux => free.give(slot, |p| matches!(p, BoardPin::SegVal(_))),
            _ => {}
        }
    }
    for ((port, role), slot) in ports.iter().zip(&roles).zip(&mut slots) {
        if !representable(&port.name) {
            continue;
        }
        match port.dir {
            PortDir::Input => {
                free.give(slot, |p| matches!(p, BoardPin::Sw(_)));
                free.give(slot, |p| matches!(p, BoardPin::Btn(_)));
            }
            // Un octavo segmento es el punto decimal, que esta placa no tiene; tampoco más de 4 dígitos.
            PortDir::Output if mux && matches!(role, Role::Segments | Role::Anode) => {}
            PortDir::Output => {
                free.give(slot, |p| matches!(p, BoardPin::Led(_)));
                if !mux {
                    free.give(slot, |p| matches!(p, BoardPin::SegVal(_)));
                }
            }
        }
    }
    let mut out = String::from("# Asignación de pines generada automáticamente a partir de los nombres\n");
    for (port, slot) in ports.iter().zip(&slots) {
        if !representable(&port.name) {
            let name: String = port.name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            out.push_str(&format!("# puerto con un nombre no representable en .pcf: {}\n", quote(&name)));
            continue;
        }
        emit_port(&mut out, port, slot);
    }
    out
}

/// Si el nombre puede escribirse como puerto en un `.pcf` (los importados de Yosys pueden ser arbitrarios).
fn representable(name: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '#' | '[' | ']');
    !(name.is_empty() || name.starts_with('-') || name.contains(odd))
}

fn emit_port(out: &mut String, port: &TopPort, slot: &[Option<BoardPin>]) {
    let name = &port.name;
    let single = slot.len() == 1;
    // Tramos de bits consecutivos con pines consecutivos del mismo banco.
    let mut i = 0;
    while let Some(Some(first)) = slot.get(i) {
        let (bank, base) = bank_index(*first);
        let mut j = i;
        while let Some(Some(p)) = slot.get(j + 1) {
            if bank_index(*p) != (bank, base + j + 1 - i) {
                break;
            }
            j += 1;
        }
        let line = if single {
            format!("set_io {name} {first}\n")
        } else if i == j {
            format!("set_io {name}[{i}] {first}\n")
        } else {
            format!("set_io {name}[{j}:{i}] {bank}[{}:{base}]\n", base + j - i)
        };
        out.push_str(&line);
        i = j + 1;
    }
    let rest: Vec<usize> = (i..slot.len()).collect();
    if !rest.is_empty() {
        let what = if single { name.clone() } else { format!("{name}[{}]", bit_ranges(&rest)) };
        out.push_str(&format!("# sin pin libre: {what}\n"));
    }
}

fn bank_index(p: BoardPin) -> (&'static str, usize) {
    match p {
        BoardPin::Clk => ("CLK", 0),
        BoardPin::Rst => ("RST", 0),
        BoardPin::Sw(i) => ("SW", i as usize),
        BoardPin::Btn(i) => ("BTN", i as usize),
        BoardPin::Led(i) => ("LED", i as usize),
        BoardPin::SegVal(i) => ("SEG_VAL", i as usize),
        BoardPin::An(i) => ("AN", i as usize),
        BoardPin::Seg(i) => ("SEG", i as usize),
    }
}

/// Forma en que el diseño controla el visualizador de 7 segmentos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SegMode {
    /// Sin conectar: apagado.
    #[default]
    Off,
    /// `SEG_VAL`: la placa decodifica el valor en hexadecimal.
    Value,
    /// `AN`/`SEG` multiplexados por el diseño.
    Multiplexed,
}

/// Segmentos encendidos de un dígito hexadecimal: bit 0 = a ... bit 6 = g.
pub fn hex_segments(digit: u8) -> u8 {
    const FONT: [u8; 16] =
        [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F, 0x77, 0x7C, 0x39, 0x5E, 0x79, 0x71];
    FONT[(digit & 15) as usize]
}

/// Estado visible de la placa: mandos que mueve el usuario y salidas que muestra.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct BoardState {
    pub switches: u16,
    /// Bits 0..4 = `BTN[0..4]`, 1 = pulsado.
    pub buttons: u8,
    /// Botón de reset pulsado.
    pub reset: bool,
    pub leds: u16,
    /// Valor de `SEG_VAL` (0 en los demás modos).
    pub seg_value: u16,
    /// Segmentos **encendidos** (1 = luz) de cada dígito, sea cual sea el modo. Bit 0 = a ... bit 6 = g;
    /// `digits[0]` es el dígito de la derecha.
    pub digits: [u8; 4],
    pub seg_mode: SegMode,
}

impl BoardState {
    /// Nivel que la placa pone en un pin de entrada. `None` para las salidas y para `CLK`, que lo
    /// genera el simulador.
    pub fn input_value(&self, pin: BoardPin) -> Option<bool> {
        let bit = |v: u16, i: u8| v.checked_shr(i as u32).unwrap_or(0) & 1 == 1;
        match pin {
            BoardPin::Rst => Some(self.reset),
            BoardPin::Sw(i) => Some(bit(self.switches, i)),
            BoardPin::Btn(i) => Some(bit(self.buttons as u16, i)),
            _ => None,
        }
    }

    /// `(net, valor)` de todas las entradas del diseño conectadas a la placa, salvo el reloj.
    pub fn input_levels<'a>(&'a self, map: &'a PinMap) -> impl Iterator<Item = (NetId, bool)> + 'a {
        map.pins.iter().filter_map(|p| Some((p.net, self.input_value(p.pin)?)))
    }

    /// Actualiza LED y visualizador con los valores ya estabilizados de los nets. En modo multiplexado
    /// hay que llamarla cada vez que cambien las salidas (como mínimo una vez por ciclo de reloj), o se
    /// perderá el barrido de algún dígito.
    pub fn update_outputs(&mut self, map: &PinMap, net: impl Fn(NetId) -> bool) {
        self.leds = 0;
        self.seg_value = 0;
        // Los pines activos a nivel bajo sin conectar se quedan inactivos.
        let (mut anodes, mut lit) = (0u8, 0u8);
        let mask = |i: u8| 1u16.checked_shl(i as u32).unwrap_or(0);
        for p in map.outputs() {
            let v = net(p.net);
            match p.pin {
                BoardPin::Led(i) if v => self.leds |= mask(i),
                BoardPin::SegVal(i) if v => self.seg_value |= mask(i),
                BoardPin::An(i) if !v => anodes |= mask(i) as u8,
                BoardPin::Seg(i) if !v => lit |= mask(i) as u8,
                _ => {}
            }
        }
        self.seg_mode = map.seg_mode();
        for (i, d) in self.digits.iter_mut().enumerate() {
            match self.seg_mode {
                SegMode::Off => *d = 0,
                SegMode::Value => *d = hex_segments((self.seg_value >> (4 * i)) as u8),
                SegMode::Multiplexed if anodes >> i & 1 == 1 => *d = lit,
                SegMode::Multiplexed => {}
            }
        }
    }

    /// Apaga las salidas (al reconfigurar la FPGA) conservando la posición de los mandos.
    pub fn clear_outputs(&mut self) {
        *self =
            BoardState { switches: self.switches, buttons: self.buttons, reset: self.reset, ..BoardState::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, dir: PortDir, first: NetId, width: u32) -> TopPort {
        TopPort { name: name.into(), dir, nets: (first..first + width).collect() }
    }
    fn codes(d: &[Diagnostic]) -> Vec<(&str, Option<u32>, Option<u32>)> {
        d.iter().map(|d| (d.code.as_str(), d.line, d.col)).collect()
    }
    fn sample_ports() -> Vec<TopPort> {
        vec![port("clk", PortDir::Input, 2, 1), port("sw", PortDir::Input, 10, 8), port("led", PortDir::Output, 30, 4)]
    }

    #[test]
    fn pins_round_trip_and_reject_garbage() {
        for p in FreePins::new().0 {
            assert_eq!(BoardPin::parse(&p.to_string()), Some(p));
            assert_eq!(BoardPin::parse(&p.to_string().to_lowercase().replace(['[', ']'], "")), Some(p));
        }
        assert_eq!(BoardPin::parse("btnr"), Some(BoardPin::Btn(4)));
        for bad in ["", "SW", "SW[16]", "SW[", "SW]", "SW[]", "SW[-1]", "SW[1:0]", "SW7:0", "SW[3", "BTN5", "SEG7"] {
            assert_eq!(BoardPin::parse(bad), None, "{bad}");
        }
        for bad in ["SW99999999999999999999", "LED[1]x", "ñ[0]", "AN[4]", "CLK[0]", "SEG_VAL"] {
            assert_eq!(BoardPin::parse(bad), None, "{bad}");
        }
        assert_eq!(serde_json::to_string(&BoardPin::SegVal(3)).unwrap(), "\"SEG_VAL[3]\"");
    }

    #[test]
    fn parses_options_vectors_and_comments() {
        let text = "# cabecera\n\n  set_io -nowarn clk CLK # reloj\r\nset_io -pullup yes sw[7:0] sw[7:0]\n\
                    set_io --warn-no-port led LED[3:0]\nset_io a[0:1] BTN[1:0]\n";
        let p = parse_pcf(text).unwrap();
        assert_eq!(p.entries.len(), 4);
        assert_eq!(p.entries[0].missing, MissingPort::Ignore);
        assert_eq!(p.entries[0].loc, Loc::new(3, 18));
        assert_eq!(p.entries[1].bits.as_deref(), Some(&[7, 6, 5, 4, 3, 2, 1, 0][..]));
        assert_eq!(p.entries[2].bits, None);
        assert_eq!(p.entries[3].bits.as_deref(), Some(&[0, 1][..]));
        assert_eq!(p.entries[3].pins, vec![BoardPin::Btn(1), BoardPin::Btn(0)]);
    }

    #[test]
    fn reports_errors_with_position() {
        let text = "set_io a\nset_freq clk 12\nset_io b LED16\nset_io c[ SW0\nset_io -x d SW1\nset_io e SW2 f\n\
                    set_io g[1:0] SW[2:0]\nset_io -pullup\nset_io h[4294967295:0] SW[1:0]";
        let e = parse_pcf(text).unwrap_err();
        assert_eq!(
            codes(&e),
            vec![
                ("PCF_SYNTAX", Some(1), Some(9)),
                ("PCF_SYNTAX", Some(2), Some(1)),
                ("PCF_UNKNOWN_PIN", Some(3), Some(10)),
                ("PCF_SYNTAX", Some(4), Some(8)),
                ("PCF_SYNTAX", Some(5), Some(8)),
                ("PCF_SYNTAX", Some(6), Some(14)),
                ("PCF_WIDTH", Some(7), Some(8)),
                ("PCF_SYNTAX", Some(8), Some(15)),
                ("PCF_WIDTH", Some(9), Some(8)),
            ]
        );
    }

    #[test]
    fn student_mistakes_get_specific_advice() {
        let cases = [
            ("set_io clk CLK;", 15, "sobra ';'"),
            ("set_io clk, CLK", 11, "sobra ','"),
            ("set_io clk CLK // reloj", 16, "por '#'"),
            ("set_io sw SW", 11, "SW[15:0]"),
            ("set_property PACKAGE_PIN W5 [get_ports clk]", 1, "Vivado"),
        ];
        for (text, col, advice) in cases {
            let e = parse_pcf(text).unwrap_err();
            assert_eq!((e.len(), e[0].col), (1, Some(col)), "{text}: {}", e[0]);
            assert!(e[0].message.contains(advice), "{text}: {}", e[0]);
        }
    }

    #[test]
    fn auto_pcf_recognises_common_display_names() {
        // Nombres del ejemplo de Basys 3 más copiado.
        let ports = vec![
            port("clock_100Mhz", PortDir::Input, 2, 1),
            port("resetn", PortDir::Input, 3, 1),
            port("Anode_Activate", PortDir::Output, 10, 4),
            port("LED_out", PortDir::Output, 20, 7),
        ];
        let (map, warn) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
        assert!(warn.is_empty());
        assert_eq!(map.pin_of(0, 0), Some(BoardPin::Clk));
        assert_eq!(map.pin_of(2, 3), Some(BoardPin::An(3)));
        assert_eq!(map.pin_of(3, 6), Some(BoardPin::Seg(6)));
        assert_eq!(active_low_resets(&ports).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn duplicates() {
        let e = parse_pcf("set_io a[0] SW0\nset_io a[1:0] SW[1:0]\nset_io x LED0\nset_io y LED[0]").unwrap_err();
        assert_eq!(codes(&e), vec![("PCF_DUPLICATE", Some(2), Some(8)), ("PCF_DUPLICATE", Some(4), Some(8))]);
        // Un pin de entrada sí puede alimentar varios puertos.
        assert!(parse_pcf("set_io a SW0\nset_io b SW0").is_ok());
        // Puerto completo y bit suelto: solo se detecta al conocer el diseño.
        let p = parse_pcf("set_io sw SW[7:0]\nset_io sw[3] BTN0").unwrap();
        assert_eq!(codes(&bind(&p, &sample_ports()).unwrap_err()), vec![("PCF_DUPLICATE", Some(2), Some(8))]);
    }

    #[test]
    fn hostile_input_is_bounded() {
        assert!(parse_pcf(&"x".repeat(MAX_PCF_BYTES + 1)).is_err());
        assert_eq!(parse_pcf(&"basura\n".repeat(10_000)).unwrap_err().len(), MAX_DIAGS);
        let long = format!("set_io {} SW0", "ñ".repeat(100_000));
        let e = bind(&parse_pcf(&long).unwrap(), &sample_ports()).unwrap_err();
        assert!(e[0].message.len() < 200);
        let mut s = 7u32;
        let alphabet: Vec<char> = "set_io SW[]:0179LEDx#-\n\t ñ".chars().collect();
        for _ in 0..3000 {
            let text: String = (0..40)
                .map(|_| {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    alphabet[(s >> 16) as usize % alphabet.len()]
                })
                .collect();
            let _ = BoardPin::parse(&text);
            if let Ok(p) = parse_pcf(&format!("set_io {text}")) {
                let _ = bind(&p, &sample_ports());
            }
        }
    }

    #[test]
    fn binds_and_warns() {
        let p = parse_pcf("set_io clk CLK\nset_io sw[1:0] SW[4:3]\nset_io sw[5] BTNU\nset_io led LED[3:0]").unwrap();
        let (map, warn) = bind(&p, &sample_ports()).unwrap();
        assert_eq!(map.pins.len(), 8);
        assert_eq!(map.pins[0], BoundPin { port: 0, bit: 0, net: 2, pin: BoardPin::Clk });
        assert_eq!(map.pin_of(1, 0), Some(BoardPin::Sw(3)));
        assert_eq!(map.pin_of(1, 5), Some(BoardPin::Btn(1)));
        assert_eq!(map.pin_of(2, 3), Some(BoardPin::Led(3)));
        assert_eq!(map.clock_nets().collect::<Vec<_>>(), vec![2]);
        assert_eq!(map.inputs().count() + map.outputs().count(), 8);
        assert_eq!(warn.len(), 1);
        assert_eq!(warn[0].code, "PCF_UNCONSTRAINED");
        assert!(warn[0].message.contains("sw[7:6,4:2]"), "{}", warn[0].message);
    }

    #[test]
    fn bind_errors() {
        let text = "set_io ledd[0] LED0\nset_io sw[0] LED1\nset_io led[9] LED2\nset_io sw SW[3:0]\nset_io led SW0\n\
                    set_io -nowarn nada LED7";
        let e = bind(&parse_pcf(text).unwrap(), &sample_ports()).unwrap_err();
        assert_eq!(
            codes(&e),
            vec![
                ("PCF_UNKNOWN_PORT", Some(1), Some(8)),
                ("PCF_DIRECTION", Some(2), Some(8)),
                ("PCF_UNKNOWN_PORT", Some(3), Some(8)),
                ("PCF_WIDTH", Some(4), Some(8)),
                ("PCF_DIRECTION", Some(5), Some(8)),
            ]
        );
        assert!(e[0].message.contains("¿querías decir 'led'?"), "{}", e[0].message);
        let p = parse_pcf("set_io --warn-no-port nada LED0").unwrap();
        let (map, warn) = bind(&p, &sample_ports()).unwrap();
        assert!(map.pins.is_empty());
        assert_eq!(warn[0].code, "PCF_UNKNOWN_PORT");
    }

    #[test]
    fn auto_pcf_uses_names_then_free_pins() {
        let ports = vec![
            port("sys_clk", PortDir::Input, 2, 1),
            port("a", PortDir::Input, 3, 4),
            port("rst_n", PortDir::Input, 7, 1),
            port("switches", PortDir::Input, 8, 8),
            port("btn_i", PortDir::Input, 16, 2),
            port("reset", PortDir::Input, 18, 1),
            port("y", PortDir::Output, 20, 10),
            port("o_leds", PortDir::Output, 30, 8),
            port("raro\n#", PortDir::Output, 40, 1),
            port("seg_val", PortDir::Output, 41, 12),
            port("z", PortDir::Output, 60, 9),
        ];
        let text = auto_pcf(&ports);
        let expected = "\
# Asignación de pines generada automáticamente a partir de los nombres
set_io sys_clk CLK
set_io a[3:0] SW[11:8]
set_io rst_n SW[12]
set_io switches[7:0] SW[7:0]
set_io btn_i[1:0] BTN[1:0]
set_io reset RST
set_io y[7:0] LED[15:8]
set_io y[9:8] SEG_VAL[13:12]
set_io o_leds[7:0] LED[7:0]
# puerto con un nombre no representable en .pcf: raro #
set_io seg_val[11:0] SEG_VAL[11:0]
set_io z[1:0] SEG_VAL[15:14]
# sin pin libre: z[8:2]
";
        assert_eq!(text, expected);
        let (map, _) = bind(&parse_pcf(&text).unwrap(), &ports).unwrap();
        assert_eq!(map.pin_of(3, 7), Some(BoardPin::Sw(7)));
    }

    #[test]
    fn auto_pcf_multiplexed_display() {
        let ports = vec![port("an", PortDir::Output, 2, 4), port("seg", PortDir::Output, 6, 8)];
        let text = auto_pcf(&ports);
        assert!(text.contains("set_io an[3:0] AN[3:0]\nset_io seg[6:0] SEG[6:0]\n# sin pin libre: seg[7]\n"), "{text}");
        let (map, _) = bind(&parse_pcf(&text).unwrap(), &ports).unwrap();
        assert_eq!(map.seg_mode(), SegMode::Multiplexed);
    }

    #[test]
    fn board_inputs_and_value_display() {
        let ports = vec![
            port("clk", PortDir::Input, 2, 1),
            port("rst", PortDir::Input, 3, 1),
            port("sw", PortDir::Input, 4, 2),
            port("btn", PortDir::Input, 6, 1),
            port("led", PortDir::Output, 10, 2),
            port("seg_val", PortDir::Output, 20, 16),
        ];
        let (map, warn) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
        assert!(warn.is_empty());
        let mut st = BoardState { switches: 0b10, buttons: 1, ..Default::default() };
        let levels: Vec<_> = st.input_levels(&map).collect();
        assert_eq!(levels, vec![(3, false), (4, false), (5, true), (6, true)]);
        assert_eq!(st.input_value(BoardPin::Clk), None);
        st.update_outputs(&map, |n| n == 11 || (n >= 20 && 0xA0B3u32 >> (n - 20) & 1 == 1));
        assert_eq!((st.leds, st.seg_value, st.seg_mode), (2, 0xA0B3, SegMode::Value));
        assert_eq!(st.digits, [0x4F, 0x7C, 0x3F, 0x77]);
        st.clear_outputs();
        assert_eq!(st, BoardState { switches: 0b10, buttons: 1, ..Default::default() });
    }

    #[test]
    fn multiplexed_digits_are_latched() {
        let ports = vec![port("an", PortDir::Output, 0, 4), port("seg", PortDir::Output, 4, 7)];
        let (map, _) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
        let mut st = BoardState::default();
        for d in 0..4u32 {
            // Activos a nivel bajo: solo AN[d] a 0, segmentos invertidos.
            let word = (!(1 << d) & 0xF) | (!(hex_segments(d as u8 + 5) as u32) & 0x7F) << 4;
            st.update_outputs(&map, |n| word >> n & 1 == 1);
        }
        assert_eq!(st.digits, [5, 6, 7, 8].map(hex_segments));
        st.update_outputs(&map, |_| true);
        assert_eq!(st.digits, [5, 6, 7, 8].map(hex_segments), "sin AN activo se conserva la imagen");
    }
}
