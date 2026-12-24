//! Diagnósticos con posición (línea/columna) compartidos por todo el flujo.

use serde::Serialize;
use std::fmt;

/// Posición en el texto fuente (línea y columna, ambas desde 1). `line == 0` significa «desconocida».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
pub struct Loc {
    pub line: u32,
    pub col: u32,
}

impl Loc {
    pub const fn new(line: u32, col: u32) -> Self {
        Loc { line, col }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

/// Etapa del flujo (y por tanto fichero) a la que se refiere un diagnóstico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Verilog,
    Yosys,
    Pcf,
    Asm,
    Synth,
    Pnr,
    Sta,
    Sim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub stage: Stage,
    /// Código estable en MAYÚSCULAS_CON_GUIONES_BAJOS, p. ej. `LATCH`, `COMB_LOOP`, `SYNTAX`.
    pub code: String,
    /// Mensaje en español dirigido al estudiante.
    pub message: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

impl Diagnostic {
    fn make(severity: Severity, stage: Stage, code: &str, message: String, loc: Loc) -> Self {
        let known = loc.line > 0;
        Diagnostic {
            severity,
            stage,
            code: code.to_string(),
            message,
            line: known.then_some(loc.line),
            col: known.then_some(loc.col),
        }
    }
    pub fn error(stage: Stage, code: &str, message: impl Into<String>, loc: Loc) -> Self {
        Self::make(Severity::Error, stage, code, message.into(), loc)
    }
    pub fn warning(stage: Stage, code: &str, message: impl Into<String>, loc: Loc) -> Self {
        Self::make(Severity::Warning, stage, code, message.into(), loc)
    }
    pub fn info(stage: Stage, code: &str, message: impl Into<String>, loc: Loc) -> Self {
        Self::make(Severity::Info, stage, code, message.into(), loc)
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "aviso",
            Severity::Info => "info",
        };
        write!(f, "{sev}[{}]", self.code)?;
        if let (Some(l), Some(c)) = (self.line, self.col) {
            write!(f, " {l}:{c}")?;
        }
        write!(f, ": {}", self.message)
    }
}

/// Resultado con lista de diagnósticos en caso de error (siempre al menos uno de severidad `Error`).
pub type DResult<T> = Result<T, Vec<Diagnostic>>;

/// Errores de sintaxis de `serde_json`.
fn json_syntax(m: &str) -> Option<&'static str> {
    Some(match m {
        _ if m.starts_with("EOF while parsing") => {
            "el texto termina antes de tiempo: falta cerrar una lista, un objeto o unas comillas"
        }
        _ if m.starts_with("control character") => {
            "hay un tabulador o un salto de línea dentro de un texto: cierra antes las comillas, o escribe \\t o \\n"
        }
        "expected `:`" => "falta ':' detrás del nombre del campo",
        "expected `,` or `]`" => "falta una coma o el corchete de cierre ']'",
        "expected `,` or `}`" => "falta una coma o la llave de cierre '}'; los números en 0x o 0b van entre comillas",
        "expected value" | "expected ident" => "valor no reconocido: los textos van entre comillas dobles",
        "key must be a string" => "los nombres de los campos van entre comillas dobles",
        "invalid number" | "number out of range" => "número no válido; en 0x o 0b, entre comillas",
        "trailing comma" => "sobra la última coma",
        "trailing characters" => "sobra texto detrás del final",
        "recursion limit exceeded" => "hay demasiadas listas u objetos unos dentro de otros",
        "invalid escape" | "invalid unicode code point" => "secuencia con '\\' no válida",
        "lone leading surrogate in hex escape" | "unexpected end of hex escape" => "secuencia '\\u' incompleta",
        _ => return None,
    })
}

/// Traduce los mensajes de `serde` (en inglés) que puede provocar una petición mal construida.
pub fn translate_serde(message: &str) -> String {
    let m = message.rsplit_once(" at line ").map_or(message, |(m, _)| m);
    if let Some(es) = json_syntax(m) {
        return es.into();
    }
    let mut m = m.chars().take(200).collect::<String>();
    for (en, es) in [
        ("missing field", "falta el campo"),
        ("duplicate field", "campo repetido"),
        ("invalid type:", "tipo incorrecto:"),
        ("invalid value:", "valor incorrecto:"),
        ("invalid digit found in string", "no es un número entero válido"),
        ("cannot parse integer from empty string", "falta el número"),
        ("number too large to fit in target type", "número demasiado grande"),
        (", expected one of ", ", se esperaba "),
        (", expected ", ", se esperaba "),
        ("a string", "una cadena"),
        ("a boolean", "true o false"),
        ("integer ", "el entero "),
        ("floating point ", "el decimal "),
        ("string ", "la cadena "),
        ("boolean ", "el booleano "),
        ("sequence", "una lista"),
        ("struct ", "un objeto "),
        ("map", "un objeto"),
        ("unknown variant", "valor desconocido:"),
        ("invalid length", "número de elementos incorrecto:"),
    ] {
        m = m.replacen(en, es, 1);
    }
    // Lo que se esperaba, sin nombres internos.
    if let Some((found, expected)) = m.split_once("se esperaba ") {
        let expected = match expected.split(' ').next().unwrap_or("") {
            "u8" => "un entero de 0 a 255",
            "u16" => "un entero de 0 a 65535",
            "u32" | "u64" | "usize" => "un entero positivo",
            "f64" => "un número",
            _ if expected.starts_with("un objeto ") => "un objeto",
            _ => expected,
        };
        m = format!("{found}se esperaba {expected}");
    }
    m
}

#[cfg(test)]
mod tests {
    use super::translate_serde;

    #[test]
    fn serde_messages_are_translated() {
        for (en, es) in [
            (
                "invalid value: integer `-1`, expected u16 at line 1 column 9",
                "valor incorrecto: el entero `-1`, se esperaba un entero de 0 a 65535",
            ),
            (
                "invalid type: null, expected struct SynthReq at line 1 column 4",
                "tipo incorrecto: null, se esperaba un objeto",
            ),
            (
                "invalid length 0, expected struct SynthReq with 6 elements",
                "número de elementos incorrecto: 0, se esperaba un objeto",
            ),
            ("unknown variant `z`, expected one of `a`, `b`", "valor desconocido: `z`, se esperaba `a`, `b`"),
            ("missing field `source`", "falta el campo `source`"),
            ("trailing comma at line 2 column 28", "sobra la última coma"),
            (
                "EOF while parsing a list at line 1 column 10",
                "el texto termina antes de tiempo: falta cerrar una lista, un objeto o unas comillas",
            ),
            ("key must be a string at line 1 column 2", "los nombres de los campos van entre comillas dobles"),
            ("samples: invalid digit found in string", "samples: no es un número entero válido"),
        ] {
            assert_eq!(translate_serde(en), es);
        }
    }
}
