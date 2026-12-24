//! Fichero de restricciones de pines (`.pcf`): análisis y asociación a los puertos del diseño.

use super::{closest, parse_index, quote, range, BoardPin, BoundPin, PinMap, SegMode, BANKS, PIN_HELP, SINGLES};
use crate::error::{DResult, Diagnostic, Loc, Stage};
use crate::netlist::{PortDir, TopPort};
use std::collections::{HashMap, HashSet};

/// Tamaño máximo de un `.pcf`.
pub const MAX_PCF_BYTES: usize = 256 * 1024;
/// A partir de este número de errores se deja de analizar.
pub(super) const MAX_DIAGS: usize = 50;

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

/// Explica por qué `text` no es un pin de la placa.
fn unknown_pin(text: &str) -> String {
    let up = text.to_ascii_uppercase();
    let bank = |name: &str| BANKS.iter().find(|b| b.0 == name);
    if let Some((name, n, _)) = bank(&up) {
        return format!("falta el índice de '{name}': escribe {name}[0], o {name}[{}:0] para un bus", n - 1);
    }
    let name = up.split('[').next().unwrap_or("");
    let shown = quote(text);
    if let Some((name, _)) = SINGLES.iter().find(|s| s.0 == name) {
        return format!("'{name}' es un solo pin: se escribe sin índice, no '{shown}'");
    }
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if let Some((name, n, _)) = bank(stem) {
        return format!("'{shown}' no existe: {name} tiene {n} pines, {name}[{}:0]", n - 1);
    }
    let advice = match stem {
        "VGA_R" | "VGA_G" | "VGA_B" | "VGA_RED" | "VGA_GREEN" | "VGA_BLUE" => {
            "; el color va junto en VGA_RGB[11:0]: rojo [11:8], verde [7:4] y azul [3:0]".to_string()
        }
        "VGA_HS" | "VGA_VS" | "VGA_HSYNC" | "VGA_VSYNC" | "HSYNC" | "VSYNC" => {
            "; esta pantalla no usa sincronismos: cada ciclo con VGA_WE a 1 pinta VGA_RGB en (VGA_X, VGA_Y)".to_string()
        }
        "TX" | "TXD" | "UART_TXD" | "RSTX" | "RX" | "RXD" | "UART_RXD" | "RSRX" => {
            "; el puerto serie es UART_TX (sale del diseño) y UART_RX (entra en él)".to_string()
        }
        _ => closest(stem, BANKS.iter().map(|b| b.0).chain(SINGLES.iter().map(|s| s.0)).filter(|n| n.len() > 3))
            .map_or(String::new(), |c| format!("; ¿querías decir {c}?")),
    };
    format!("pin desconocido '{shown}'{advice}; la placa tiene {PIN_HELP}")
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
    let pins = BoardPin::parse_range(pin.1)
        .ok_or_else(|| Diagnostic::error(Stage::Pcf, "PCF_UNKNOWN_PIN", unknown_pin(pin.1), Loc::new(line, pin.0)))?;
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

fn dir_name(d: PortDir) -> &'static str {
    match d {
        PortDir::Input => "entrada",
        PortDir::Output => "salida",
    }
}

/// `7:0` o `3`, para los tramos contiguos de una lista ascendente de bits.
pub(super) fn bit_ranges(bits: &[usize]) -> String {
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
/// `PCF_UNCONSTRAINED` (uno por puerto con bits sin pin), `PCF_SEG_CONFLICT`, `PCF_VGA_INCOMPLETE` y, con `--warn-no-port`,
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
            let hint = match pin {
                BoardPin::UartTx => "; el diseño recibe por UART_RX",
                BoardPin::UartRx => "; el diseño transmite por UART_TX",
                _ => "",
            };
            error(
                "PCF_DIRECTION",
                format!("'{name}' es una {d} del diseño, pero {pin} solo puede conectarse a una {b}{hint}"),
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
    let uses = |f: fn(&BoardPin) -> bool| map.pins.iter().any(|p| f(&p.pin));
    if map.has_vga() {
        let missing = if !uses(|p| *p == BoardPin::VgaWe) {
            Some("VGA_WE: no se pintará ningún píxel")
        } else if !uses(|p| matches!(p, BoardPin::VgaRgb(_))) {
            Some("VGA_RGB: todos los píxeles serán negros")
        } else {
            None
        };
        if let Some(m) = missing {
            let msg = format!("se usa la pantalla, pero no hay nada conectado a {m}");
            warnings.push(Diagnostic::warning(Stage::Pcf, "PCF_VGA_INCOMPLETE", msg, Loc::default()));
        }
    }
    Ok((map, warnings))
}
