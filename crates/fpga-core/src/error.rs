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
