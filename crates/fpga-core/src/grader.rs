//! Evaluador automático de prácticas.
//!
//! Una *suite* es un JSON con las restricciones que debe cumplir el diseño (recursos, Fmax, latches) y una lista de
//! pruebas que puntúan. El diseño se compila entero (síntesis, P&R y STA) y cada prueba mueve los mandos de una placa
//! virtual recién encendida, sobre `GateSim`: se evalúa la netlist, nunca el RTL.
//!
//! ```json
//! {
//!   "name": "Contador", "device": "tiny256", "max_lut4": 40, "forbid_latches": true,
//!   "tests": [
//!     { "name": "Cuenta tras el reset", "points": 2, "steps": [
//!       { "reset": true },
//!       { "sw": "0x0001", "cycles": 10, "expect_led": 10, "expect_led_mask": "0xFF" }
//!     ] }
//!   ]
//! }
//! ```
//!
//! Dentro de un paso todo ocurre en el mismo orden: programa, reset, mandos, texto serie, ciclos y comprobaciones.
//! `"expect_uart_tx_contains": ""` exige que no se haya transmitido nada y que la línea esté en reposo.
//! Las claves de un paso escritas directamente en la prueba forman un último paso.

use crate::board::vga::{VGA_HEIGHT, VGA_WIDTH};
use crate::board::{hex_segments, uart, SegMode};
use crate::device::{self, Device};
use crate::error::{translate_serde, Diagnostic};
use crate::flow::{self, CompileRequest, Compiled, FlowError, FlowOptions, SourceKind};
use crate::sim::SimError;
use crate::softcore_asm::{self, Isa};
use crate::workbench::Workbench;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// Tamaño máximo del JSON de una suite.
pub const MAX_SUITE_BYTES: usize = 512 * 1024;
pub const MAX_TESTS: usize = 200;
/// Pasos de todas las pruebas juntas.
pub const MAX_STEPS: usize = 5_000;
/// Ciclos de todas las pruebas juntas.
pub const MAX_CYCLES: u64 = 2_000_000;
/// Comprobaciones de todas las pruebas juntas.
pub const MAX_CHECKS: usize = 20_000;
const MAX_POINTS: u64 = 1_000;
/// Ciclos con el botón de reset pulsado si no se indica otra cosa.
const RESET_CYCLES: u64 = 2;

/// Suite incluida en el programa.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    /// Nombre para `preset:<id>`.
    pub id: &'static str,
    /// Ejemplo del catálogo que la aprueba.
    pub example: &'static str,
    pub json: &'static str,
}

const PRESETS: [Preset; 4] = [
    Preset { id: "alu", example: "01_alu_8bit", json: include_str!("../suites/alu.json") },
    Preset { id: "traffic", example: "02_traffic_fsm", json: include_str!("../suites/traffic.json") },
    Preset { id: "uart", example: "08_uart_echo_fsm", json: include_str!("../suites/uart.json") },
    Preset { id: "rv32i", example: "10_mini_rv32i", json: include_str!("../suites/rv32i.json") },
];

pub fn presets() -> &'static [Preset] {
    &PRESETS
}

/// Busca una suite incluida por su nombre corto o por el del ejemplo.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id.eq_ignore_ascii_case(id) || p.example.eq_ignore_ascii_case(id))
}

#[derive(Debug, Clone, Default)]
pub struct Suite {
    pub name: String,
    pub description: String,
    /// Chip en el que se evalúa.
    pub device: Option<&'static Device>,
    /// Pines que se usan si no se indican otros.
    pub pcf: Option<String>,
    pub uart_cycles_per_bit: u32,
    pub max_lut4: Option<u64>,
    pub max_dff: Option<u64>,
    pub max_bram: Option<u64>,
    pub max_dsp: Option<u64>,
    pub min_fmax_mhz: Option<f64>,
    pub forbid_latches: bool,
    pub tests: Vec<Test>,
}

#[derive(Debug, Clone)]
pub struct Test {
    pub name: String,
    pub points: u64,
    steps: Vec<Step>,
}

#[derive(Debug, Clone, Default)]
struct Step {
    program: Option<Program>,
    reset: u64,
    sw: Option<u16>,
    btn: Option<u8>,
    uart: Option<String>,
    cycles: u64,
    expect: Vec<Expect>,
}

#[derive(Debug, Clone)]
struct Program {
    text: String,
    /// `None` = lo que ejecute el soft-core del diseño.
    language: Option<Language>,
    memory: Option<String>,
}

#[derive(Debug, Clone, Copy)]
enum Language {
    Asm(Isa),
    Hex,
}

#[derive(Debug, Clone)]
enum Expect {
    Led { value: u16, mask: u16 },
    Seg(u16),
    UartContains(String),
    Pixel { x: usize, y: usize, rgb: u16 },
}

/// Campos de un objeto JSON, con mensajes que dicen dónde está el error.
struct Fields<'a> {
    at: String,
    map: &'a Map<String, Value>,
    known: Vec<&'static str>,
}

type Parsed<T> = Result<T, String>;

impl<'a> Fields<'a> {
    fn new(at: impl Into<String>, v: &'a Value) -> Parsed<Self> {
        let at = at.into();
        match v {
            Value::Object(map) => Ok(Fields { at, map, known: Vec::new() }),
            _ => Err(format!("{at}: se esperaba un objeto {{ ... }}")),
        }
    }
    fn get(&mut self, key: &'static str) -> Option<&'a Value> {
        self.known.push(key);
        self.map.get(key).filter(|v| !v.is_null())
    }
    fn bad<T>(&self, key: &str, what: impl std::fmt::Display) -> Parsed<T> {
        Err(format!("{}: '{key}' debe ser {what}", self.at))
    }
    /// Entero de `lo` a `hi`, como número o como texto (`"0x1F"`, `"0b101"`, `"12"`).
    fn number(&mut self, key: &'static str, lo: u64, hi: u64) -> Parsed<Option<u64>> {
        let Some(v) = self.get(key) else { return Ok(None) };
        match integer(v).filter(|n| (lo..=hi).contains(n)) {
            Some(n) => Ok(Some(n)),
            None => self.bad(key, format_args!("un entero de {lo} a {hi}")),
        }
    }
    fn text(&mut self, key: &'static str, max: usize) -> Parsed<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some(Value::String(s)) if s.len() <= max => Ok(Some(s.clone())),
            Some(_) => self.bad(key, format_args!("un texto de {max} bytes como mucho")),
        }
    }
    fn flag(&mut self, key: &'static str) -> Parsed<bool> {
        match self.get(key) {
            None => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(_) => self.bad(key, "true o false"),
        }
    }
    fn list(&mut self, key: &'static str) -> Parsed<&'a [Value]> {
        match self.get(key) {
            None => Ok(&[]),
            Some(Value::Array(v)) => Ok(v),
            Some(_) => self.bad(key, "una lista [ ... ]"),
        }
    }
    /// Rechaza los campos que nadie ha pedido: casi siempre son erratas.
    fn finish(self) -> Parsed<()> {
        let unknown = self.map.keys().find(|k| !self.known.contains(&k.as_str()));
        unknown.map_or(Ok(()), |k| {
            let k: String = k.chars().take(40).collect();
            Err(format!("{}: campo desconocido '{k}' (se admiten {})", self.at, self.known.join(", ")))
        })
    }
}

fn integer(v: &Value) -> Option<u64> {
    let Value::String(s) = v else { return v.as_u64() };
    let s = s.trim().replace('_', "").to_ascii_lowercase();
    match (s.strip_prefix("0x"), s.strip_prefix("0b")) {
        (Some(d), _) => u64::from_str_radix(d, 16).ok(),
        (_, Some(d)) => u64::from_str_radix(d, 2).ok(),
        _ => s.parse().ok(),
    }
}

/// JSON que rechaza los campos repetidos: `Value` se queda con el último sin avisar.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Value;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("un valor JSON")
            }
            fn visit_unit<E>(self) -> Result<Value, E> {
                Ok(Value::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_str<E>(self, v: &str) -> Result<Value, E> {
                Ok(v.into())
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                let mut out = Vec::new();
                while let Some(Strict(v)) = seq.next_element()? {
                    out.push(v);
                }
                Ok(Value::Array(out))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
                let mut out = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if out.contains_key(&key) {
                        let key: String = key.chars().take(40).collect();
                        return Err(de::Error::custom(format_args!("campo repetido '{key}'")));
                    }
                    let Strict(v) = map.next_value()?;
                    out.insert(key, v);
                }
                Ok(Value::Object(out))
            }
        }
        d.deserialize_any(Any).map(Strict)
    }
}

impl Suite {
    pub fn parse(text: &str) -> Parsed<Suite> {
        if text.len() > MAX_SUITE_BYTES {
            return Err(format!("La suite supera el máximo de {} KB", MAX_SUITE_BYTES >> 10));
        }
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return Err("JSON no válido en la línea 1: la suite está vacía".into());
        }
        let Strict(v) = serde_json::from_str(text).map_err(|e| {
            format!(
                "JSON no válido en la línea {}, columna {}: {}",
                e.line(),
                e.column(),
                translate_serde(&e.to_string())
            )
        })?;
        Self::from_value(&v)
    }

    fn from_value(v: &Value) -> Parsed<Suite> {
        let mut f = Fields::new("suite", v)?;
        let device = match f.text("device", 100)? {
            None => None,
            Some(id) => match device::device(&id) {
                Some(d) => Some(d),
                None => return f.bad("device", "tiny256, edu1k o lab4k"),
            },
        };
        let min_fmax_mhz = match f.get("min_fmax_mhz") {
            None => None,
            Some(v) => match v.as_f64().filter(|m| m.is_finite() && *m > 0.0) {
                Some(m) => Some(m),
                None => return f.bad("min_fmax_mhz", "un número positivo"),
            },
        };
        let (lo, hi) = (*uart::CYCLES_PER_BIT_RANGE.start(), *uart::CYCLES_PER_BIT_RANGE.end());
        let cycles_per_bit = f.number("uart_cycles_per_bit", lo.into(), hi.into())?;
        let mut limit = |key| f.number(key, 0, 1_000_000);
        let (max_lut4, max_dff) = (limit("max_lut4")?, limit("max_dff")?);
        let (max_bram, max_dsp) = (limit("max_bram")?, limit("max_dsp")?);
        let mut suite = Suite {
            name: f.text("name", 200)?.unwrap_or_else(|| "Suite sin nombre".into()),
            description: f.text("description", 4000)?.unwrap_or_default(),
            device,
            pcf: f.text("pcf", 64 << 10)?,
            uart_cycles_per_bit: cycles_per_bit.map_or(uart::DEFAULT_CYCLES_PER_BIT, |n| n as u32),
            max_lut4,
            max_dff,
            max_bram,
            max_dsp,
            min_fmax_mhz,
            forbid_latches: f.flag("forbid_latches")?,
            tests: Vec::new(),
        };
        let tests = f.list("tests")?;
        if tests.len() > MAX_TESTS {
            return Err(format!("La suite tiene {} pruebas y el máximo es {MAX_TESTS}", tests.len()));
        }
        f.finish()?;
        for (i, t) in tests.iter().enumerate() {
            suite.tests.push(Test::parse(i + 1, t)?);
        }
        let steps: usize = suite.tests.iter().map(|t| t.steps.len()).sum();
        if steps > MAX_STEPS {
            return Err(format!("La suite tiene {steps} pasos y el máximo es {MAX_STEPS}"));
        }
        let checks: usize = suite.tests.iter().flat_map(|t| &t.steps).map(|s| s.expect.len()).sum();
        if checks > MAX_CHECKS {
            return Err(format!("La suite tiene {checks} comprobaciones y el máximo es {MAX_CHECKS}"));
        }
        let cycles = suite.tests.iter().flat_map(|t| &t.steps).map(|s| s.cycles + s.reset).sum::<u64>();
        if cycles > MAX_CYCLES {
            return Err(format!("La suite simula {cycles} ciclos en total y el máximo es {MAX_CYCLES}"));
        }
        if suite.tests.is_empty() && suite.limits().is_empty() {
            return Err("La suite no tiene ni pruebas ('tests') ni restricciones".into());
        }
        Ok(suite)
    }

    /// Restricciones activas.
    fn limits(&self) -> Vec<&'static str> {
        [
            ("device", self.device.is_some()),
            ("max_lut4", self.max_lut4.is_some()),
            ("max_dff", self.max_dff.is_some()),
            ("max_bram", self.max_bram.is_some()),
            ("max_dsp", self.max_dsp.is_some()),
            ("min_fmax_mhz", self.min_fmax_mhz.is_some()),
            ("forbid_latches", self.forbid_latches),
        ]
        .into_iter()
        .filter_map(|(k, on)| on.then_some(k))
        .collect()
    }

    pub fn max_score(&self) -> u64 {
        self.tests.iter().map(|t| t.points).sum()
    }
}

impl Test {
    fn parse(n: usize, v: &Value) -> Parsed<Test> {
        let mut f = Fields::new(format!("prueba {n}"), v)?;
        let name = f.text("name", 200)?.unwrap_or_else(|| format!("Prueba {n}"));
        let points = f.number("points", 0, MAX_POINTS)?.unwrap_or(1);
        let mut steps = Vec::new();
        for (i, s) in f.list("steps")?.iter().enumerate() {
            let mut s = Fields::new(format!("prueba {n}, paso {}", i + 1), s)?;
            steps.push(Step::parse(&mut s)?);
            s.finish()?;
        }
        let own = f.map.keys().any(|k| !["name", "points", "steps"].contains(&k.as_str()));
        if own {
            steps.push(Step::parse(&mut f)?);
        }
        f.finish()?;
        if steps.iter().all(|s| s.expect.is_empty()) {
            return Err(format!("prueba {n}: no comprueba nada (falta algún campo 'expect_...')"));
        }
        Ok(Test { name, points, steps })
    }
}

impl Step {
    fn parse(f: &mut Fields<'_>) -> Parsed<Step> {
        const WORD: u64 = 0xFFFF;
        // `reset` admite `true` o un número de ciclos.
        let reset = match f.map.get("reset") {
            Some(Value::Bool(_)) => u64::from(f.flag("reset")?) * RESET_CYCLES,
            _ => f.number("reset", 0, MAX_CYCLES)?.unwrap_or(0),
        };
        let mut step = Step {
            program: Program::parse(f)?,
            reset,
            sw: f.number("sw", 0, WORD)?.map(|n| n as u16),
            btn: f.number("btn", 0, 31)?.map(|n| n as u8),
            uart: f.text("uart_rx_text", uart::MAX_QUEUE)?,
            cycles: f.number("cycles", 0, MAX_CYCLES)?.unwrap_or(0),
            expect: Vec::new(),
        };
        let (led, mask) = (f.number("expect_led", 0, WORD)?, f.number("expect_led_mask", 0, WORD)?);
        match (led, mask) {
            (Some(v), m) => step.expect.push(Expect::Led { value: v as u16, mask: m.unwrap_or(WORD) as u16 }),
            (None, Some(_)) => return Err(format!("{}: 'expect_led_mask' necesita 'expect_led'", f.at)),
            _ => {}
        }
        step.expect.extend(f.number("expect_seg", 0, WORD)?.map(|v| Expect::Seg(v as u16)));
        step.expect.extend(f.text("expect_uart_tx_contains", uart::MAX_LOG)?.map(Expect::UartContains));
        let pixels = match f.get("expect_vga_pixel") {
            None => &[],
            Some(Value::Array(v)) => v.as_slice(),
            Some(v) => std::slice::from_ref(v),
        };
        for p in pixels {
            let mut p = Fields::new(format!("{}, 'expect_vga_pixel'", f.at), p)?;
            let need = |v: Option<u64>, k| v.ok_or_else(|| format!("{}: falta '{k}' en 'expect_vga_pixel'", f.at));
            let x = need(p.number("x", 0, VGA_WIDTH as u64 - 1)?, "x")?;
            let y = need(p.number("y", 0, VGA_HEIGHT as u64 - 1)?, "y")?;
            let rgb = match p.get("rgb").map(color) {
                Some(Some(c)) => c,
                Some(None) => return p.bad("rgb", "un color de 12 bits, como \"#F80\" o \"0xF80\""),
                None => return Err(format!("{}: falta 'rgb' en 'expect_vga_pixel'", f.at)),
            };
            p.finish()?;
            step.expect.push(Expect::Pixel { x: x as usize, y: y as usize, rgb });
        }
        Ok(step)
    }
}

/// `"#F80"`, `"0xF80"` o el número equivalente.
fn color(v: &Value) -> Option<u16> {
    let rgb = match v.as_str().and_then(|s| s.trim().strip_prefix('#')) {
        Some(hex) if hex.len() == 3 => u64::from_str_radix(hex, 16).ok(),
        Some(_) => None,
        None => integer(v),
    };
    rgb.filter(|&c| c <= 0xFFF).map(|c| c as u16)
}

impl Program {
    fn parse(f: &mut Fields<'_>) -> Parsed<Option<Program>> {
        const MAX: usize = 256 << 10;
        // Una lista de líneas se lee mejor que un texto con `\n`.
        let text = match f.map.get("bram_program") {
            Some(Value::Array(lines)) => {
                f.known.push("bram_program");
                let lines: Option<Vec<&str>> = lines.iter().map(Value::as_str).collect();
                match lines {
                    Some(l) if l.iter().map(|l| l.len() + 1).sum::<usize>() <= MAX => Some(l.join("\n")),
                    Some(_) => return f.bad("bram_program", format_args!("un programa de {MAX} bytes como mucho")),
                    None => return f.bad("bram_program", "un texto o una lista de líneas"),
                }
            }
            _ => f.text("bram_program", MAX)?,
        };
        let language = match f.text("isa", 20)?.as_deref() {
            None => None,
            Some("mips") => Some(Language::Asm(Isa::Mips)),
            Some("arm") => Some(Language::Asm(Isa::Arm)),
            Some("rv32i") => Some(Language::Asm(Isa::Rv32i)),
            Some("hex") => Some(Language::Hex),
            Some(_) => return f.bad("isa", "mips, arm, rv32i o hex"),
        };
        let memory = f.text("memory", 200)?;
        if text.is_none() && (language.is_some() || memory.is_some()) {
            return Err(format!("{}: 'isa' y 'memory' necesitan 'bram_program'", f.at));
        }
        Ok(text.map(|text| Program { text, language, memory }))
    }
}

/// Restricción comprobada.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConstraintResult {
    /// Nombre del campo de la suite.
    pub kind: &'static str,
    pub limit: Value,
    pub actual: Value,
    pub ok: bool,
}

/// Comprobación de una prueba.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    /// Nombre del campo de la suite.
    pub kind: &'static str,
    /// Paso de la prueba, desde 1.
    pub step: usize,
    /// Ciclos simulados desde el principio de la prueba.
    pub cycle: u64,
    pub expected: String,
    pub got: String,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TestResult {
    pub name: String,
    pub points: u64,
    /// `points` si se cumplen todas las comprobaciones; si no, 0.
    pub earned: u64,
    pub ok: bool,
    pub cycles: u64,
    pub checks: Vec<Check>,
    /// Por qué no se ha podido terminar la prueba.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GradeReport {
    pub suite: String,
    pub description: String,
    /// Módulo evaluado.
    pub design: String,
    pub device: &'static str,
    pub score: u64,
    pub max_score: u64,
    /// Pruebas superadas y falladas.
    pub passed: usize,
    pub failed: usize,
    /// Todas las pruebas y todas las restricciones.
    pub approved: bool,
    pub constraints: Vec<ConstraintResult>,
    pub tests: Vec<TestResult>,
    pub luts: usize,
    pub dffs: usize,
    pub brams: usize,
    pub dsps: usize,
    pub latches: usize,
    pub fmax_mhz: Option<f64>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Diseño que se evalúa.
#[derive(Debug, Clone, Copy)]
pub struct GradeRequest<'a> {
    pub source: &'a str,
    pub kind: SourceKind,
    /// Vacío = el de la suite o, si no trae, asignación automática.
    pub pcf: &'a str,
    /// `None` = el de la suite o, si no indica ninguno, Edu-1K.
    pub device: Option<&'static Device>,
    pub top: Option<&'a str>,
    pub options: FlowOptions,
}

/// Compila el diseño y lo somete a la suite. Si `keep_going` devuelve `false`, las pruebas que falten se dan por
/// falladas.
pub fn grade(
    req: &GradeRequest<'_>,
    suite: &Suite,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<GradeReport, FlowError> {
    let default = || device::device("edu1k").unwrap_or(&device::devices()[0]);
    let device = req.device.or(suite.device).unwrap_or_else(default);
    let pcf = if req.pcf.trim().is_empty() { suite.pcf.as_deref().unwrap_or("") } else { req.pcf };
    let compile = CompileRequest { source: req.source, kind: req.kind, pcf, device, top: req.top };
    let mut c = flow::compile_with(compile, req.options).map_err(|mut e| {
        // Los pines los pone la suite: una línea de su `.pcf` parecería una línea del diseño.
        let own = !pcf.trim().is_empty() && req.pcf.trim().is_empty();
        for d in e.diagnostics.iter_mut().filter(|d| own && d.code.starts_with("PCF_")) {
            (d.line, d.col) = (None, None);
            d.message = format!("Los pines que pide la suite no encajan con el diseño: {}", d.message);
        }
        e
    })?;
    c.design = None;
    let constraints = check_constraints(suite, &c);
    let c = Arc::new(c);
    let bench = Workbench::with_uart(c.clone(), suite.uart_cycles_per_bit).map_err(|d| FlowError::new(vec![d]))?;

    let tests: Vec<TestResult> = suite.tests.iter().map(|t| run_test(t, bench.clone(), keep_going)).collect();
    let passed = tests.iter().filter(|t| t.ok).count();
    Ok(GradeReport {
        suite: suite.name.clone(),
        description: suite.description.clone(),
        design: c.netlist.name.clone(),
        device: device.name,
        score: tests.iter().map(|t| t.earned).sum(),
        max_score: suite.max_score(),
        passed,
        failed: tests.len() - passed,
        approved: passed == tests.len() && constraints.iter().all(|c| c.ok),
        constraints,
        tests,
        luts: c.stats.luts,
        dffs: c.stats.dffs,
        brams: c.stats.brams,
        dsps: c.stats.dsps,
        latches: c.stats.latches,
        fmax_mhz: c.timing.fmax_mhz,
        diagnostics: c.diagnostics.clone(),
    })
}

fn check_constraints(suite: &Suite, c: &Compiled) -> Vec<ConstraintResult> {
    let mut out = Vec::new();
    if let Some(d) = suite.device {
        let ok = d.id == c.device.id;
        out.push(ConstraintResult { kind: "device", limit: json!(d.name), actual: json!(c.device.name), ok });
    }
    let maximum = [
        ("max_lut4", suite.max_lut4, c.stats.luts),
        ("max_dff", suite.max_dff, c.stats.dffs),
        ("max_bram", suite.max_bram, c.stats.brams),
        ("max_dsp", suite.max_dsp, c.stats.dsps),
        ("forbid_latches", suite.forbid_latches.then_some(0), c.stats.latches),
    ];
    for (kind, limit, actual) in maximum {
        if let Some(n) = limit {
            out.push(ConstraintResult { kind, limit: json!(n), actual: json!(actual), ok: actual as u64 <= n });
        }
    }
    if let Some(mhz) = suite.min_fmax_mhz {
        let fmax = c.timing.fmax_mhz;
        // Sin ningún camino que medir no hay límite de velocidad.
        let ok = fmax.is_none_or(|f| f >= mhz);
        let actual = json!(fmax.map(|f| (f * 100.0).round() / 100.0));
        out.push(ConstraintResult { kind: "min_fmax_mhz", limit: json!(mhz), actual, ok });
    }
    out
}

fn run_test(test: &Test, mut bench: Workbench, keep_going: &mut dyn FnMut() -> bool) -> TestResult {
    let mut checks = Vec::new();
    let mut cycles = 0;
    let mut run = || -> Result<(), String> {
        for (i, step) in test.steps.iter().enumerate() {
            let fail = |e: String| format!("Paso {}: {e}", i + 1);
            stimulate(step, &mut bench, &mut cycles, keep_going).map_err(fail)?;
            checks.extend(step.expect.iter().map(|e| {
                let (kind, expected, got, ok) = e.check(&bench);
                Check { kind, step: i + 1, cycle: cycles, expected, got, ok }
            }));
        }
        Ok(())
    };
    let error = run().err();
    let ok = error.is_none() && checks.iter().all(|c| c.ok);
    let earned = if ok { test.points } else { 0 };
    TestResult { name: test.name.clone(), points: test.points, earned, ok, cycles, checks, error }
}

fn stimulate(
    step: &Step,
    bench: &mut Workbench,
    cycles: &mut u64,
    keep_going: &mut dyn FnMut() -> bool,
) -> Result<(), String> {
    let sim = |e: SimError| e.to_string();
    if let Some(p) = &step.program {
        load(p, bench)?;
    }
    let mut advance = |bench: &mut Workbench, n: u64| {
        let ran = bench.run_burst(n, true, keep_going).map_err(sim)?;
        *cycles += ran;
        if ran < n || !keep_going() {
            return Err("se ha agotado el tiempo de simulación".to_string());
        }
        Ok(())
    };
    if step.reset > 0 {
        bench.set_inputs(None, None, Some(true)).map_err(sim)?;
        advance(bench, step.reset)?;
    }
    bench.set_inputs(step.sw, step.btn, Some(false)).map_err(sim)?;
    if let Some(t) = &step.uart {
        bench.uart_send(t.as_bytes()).map_err(|e| e.to_string())?;
    }
    advance(bench, step.cycles)
}

fn load(p: &Program, bench: &mut Workbench) -> Result<(), String> {
    let core = bench.compiled().softcore.as_ref();
    let language = p.language.or(core.map(|c| Language::Asm(c.isa)));
    let language = language.ok_or("el diseño no es un procesador conocido: indica 'isa' en la suite")?;
    let memory = p.memory.clone().or(core.map(|c| c.imem.clone())).unwrap_or_else(|| "imem".into());
    let Some((width, depth)) = bench.memory_shape(&memory) else {
        return Err(format!("el diseño no tiene ninguna memoria llamada '{memory}'"));
    };
    let program = match language {
        Language::Asm(_) if width != 32 => {
            return Err(format!("la memoria '{memory}' es de {width} bits y un programa necesita palabras de 32"));
        }
        Language::Asm(isa) => softcore_asm::assemble(isa, &p.text, depth as usize),
        Language::Hex => softcore_asm::parse_hex(&p.text, depth as usize),
    };
    let program = program.and_then(|p| p.check_loadable(width).map(|()| p)).map_err(|d| {
        let first = d.first().map(|d| (d.line.unwrap_or(0), d.message.as_str())).unwrap_or_default();
        format!("el programa no se puede cargar (línea {}): {}", first.0, first.1)
    })?;
    bench.load_program(&memory, &program.words).map_err(|e| e.to_string())
}

impl Expect {
    /// `(campo, esperado, obtenido, se cumple)`
    fn check(&self, bench: &Workbench) -> (&'static str, String, String, bool) {
        let (board, pins) = (bench.board(), &bench.compiled().pins);
        match self {
            Expect::Led { value, mask } => {
                let got = board.leds & mask;
                let note = if *mask == 0xFFFF { String::new() } else { format!(" (máscara 0x{mask:04X})") };
                let want = value & mask;
                ("expect_led", format!("0x{want:04X}{note}"), format!("0x{got:04X}{note}"), got == want)
            }
            Expect::Seg(value) => {
                let shown: String = match board.seg_mode {
                    SegMode::Off => "visualizador sin usar".into(),
                    SegMode::Value => format!("{:04X}", board.seg_value),
                    SegMode::Multiplexed => board.digits.iter().rev().map(|&d| digit(d)).collect(),
                };
                let want = format!("{value:04X}");
                let ok = shown == want;
                ("expect_seg", want, shown, ok)
            }
            Expect::UartContains(text) => {
                let u = bench.uart();
                let silent = u.received() == 0 && u.framing_errors() == 0;
                let ok = match text.as_bytes() {
                    [] => silent && u.is_idle(),
                    text => u.received_since(0).1.windows(text.len()).any(|w| w == text),
                };
                let got = match pins.has_uart() {
                    false => "puerto serie sin usar".into(),
                    true if text.is_empty() && silent && !ok => "línea sin reposo".into(),
                    true => quoted(&u.received_text()),
                };
                let want = if text.is_empty() { "nada, y la línea en reposo".into() } else { quoted(text) };
                ("expect_uart_tx_contains", want, got, ok)
            }
            Expect::Pixel { x, y, rgb } => {
                let got = bench.vga().pixel(*x, *y).unwrap_or(0);
                let shown = |c: u16| format!("#{c:03X} en ({x}, {y})");
                let used = pins.has_vga();
                let text = if used { shown(got) } else { "pantalla sin usar".into() };
                ("expect_vga_pixel", shown(*rgb), text, used && got == *rgb)
            }
        }
    }
}

/// Cifra que dibujan los segmentos encendidos.
fn digit(segments: u8) -> char {
    match (0..16).find(|&d| hex_segments(d) == segments) {
        Some(d) => char::from_digit(d.into(), 16).unwrap_or('?').to_ascii_uppercase(),
        None if segments == 0 => '_',
        None => '?',
    }
}

/// El final de un texto, entre comillas y con los caracteres de control visibles.
fn quoted(s: &str) -> String {
    const MAX: usize = 200;
    let n = s.chars().count();
    let tail: String = s.chars().skip(n.saturating_sub(MAX)).collect();
    format!("{}{tail:?}", if n > MAX { "…" } else { "" })
}
