//! Front-end Verilog-2001 sintetizable: texto → [`Design`] elaborado.
//!
//! `lexer` (con preprocesador) → `parser` → `ast` → `elab` (parámetros, jerarquía, generate,
//! desenrollado de bucles y reglas de ancho/signo del IEEE 1364-2001).
//!
//! Desviaciones deliberadas respecto al estándar, pensadas para un simulador de FPGA de dos estados:
//! * los dígitos `x`/`z` valen 0 (con aviso) salvo como comodines de `casez`/`casex`;
//! * no se crean nets implícitos: todo identificador debe declararse (`UNDECLARED`);
//! * los bits leídos fuera del rango de un vector valen 0 y los escritos se descartan;
//! * la dirección de una memoria se normaliza restando el límite inferior y se **trunca** a
//!   `addr_bits(depth)`: un índice demasiado grande da la vuelta, como el bus de direcciones de una RAM;
//! * la expresión conectada a un puerto se evalúa con su propio ancho y después se extiende (con signo si
//!   lo tiene), como hacen Yosys e Icarus: `.a(x + y)` no gana un bit de acarreo porque `a` sea más ancho;
//! * las funciones se expanden en cada llamada, con sus variables a 0 al empezar.

mod ast;
mod elab;
mod lexer;
mod parser;
#[cfg(test)]
mod tests;

use crate::design::{limits, Design};
use crate::error::{Diagnostic, Loc, Stage};
use std::collections::HashSet;

const MAX_ERRORS: usize = 50;
const MAX_WARNINGS: usize = 200;

/// Marca de «el error ya se ha anotado en [`Diags`]».
#[derive(Debug, Clone, Copy)]
struct Reported;
type R<T> = Result<T, Reported>;

/// Acumulador de diagnósticos sin duplicados (un módulo instanciado N veces avisa una sola vez).
#[derive(Default)]
struct Diags {
    list: Vec<Diagnostic>,
    errors: usize,
    warnings: usize,
    /// Un límite o el máximo de errores obliga a abandonar.
    fatal: bool,
    /// Macros definidas en el fuente: quien olvida el acento grave las usa como si fueran nombres.
    macros: HashSet<String>,
}

impl Diags {
    fn push(&mut self, d: Diagnostic) {
        let count = if d.is_error() { &mut self.errors } else { &mut self.warnings };
        let max = if d.is_error() { MAX_ERRORS } else { MAX_WARNINGS };
        if *count >= max || self.list.contains(&d) {
            return;
        }
        *count += 1;
        self.fatal |= self.errors >= MAX_ERRORS;
        self.list.push(d);
    }
    fn error<T>(&mut self, code: &str, msg: impl Into<String>, loc: Loc) -> R<T> {
        self.push(Diagnostic::error(Stage::Verilog, code, msg, loc));
        Err(Reported)
    }
    fn fatal<T>(&mut self, code: &str, msg: impl Into<String>, loc: Loc) -> R<T> {
        if !self.fatal {
            self.push(Diagnostic::error(Stage::Verilog, code, msg, loc));
        }
        self.fatal = true;
        Err(Reported)
    }
    fn warn(&mut self, code: &str, msg: impl Into<String>, loc: Loc) {
        self.push(Diagnostic::warning(Stage::Verilog, code, msg, loc));
    }
    fn info(&mut self, code: &str, msg: impl Into<String>, loc: Loc) {
        self.push(Diagnostic::info(Stage::Verilog, code, msg, loc));
    }
    /// Descarta lo anotado desde `len` (evaluación especulativa).
    fn rollback(&mut self, len: usize) {
        self.list.truncate(len);
        self.errors = self.list.iter().filter(|d| d.is_error()).count();
        self.warnings = self.list.len() - self.errors;
    }
    fn finish(mut self) -> Vec<Diagnostic> {
        self.list.sort_by_key(|d| (!d.is_error(), d.line, d.col));
        self.list
    }
}

/// Compila un fuente Verilog y elabora su módulo superior.
///
/// Con `top == None` se elige el módulo que nadie instancia; si hay varios, el que reúne más módulos y, a
/// igualdad, el último del fichero, con un aviso `TOP_AMBIGUOUS`. Los bancos de pruebas se ignoran. `Ok` lleva los avisos; `Err` contiene al menos un error, ordenados
/// errores primero y por posición.
pub fn compile_verilog(src: &str, top: Option<&str>) -> Result<(Design, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut diags = Diags::default();
    match compile(src, top, &mut diags) {
        Ok(design) if diags.errors == 0 => Ok((design, diags.finish())),
        _ => Err(diags.finish()),
    }
}

fn compile(src: &str, top: Option<&str>, diags: &mut Diags) -> R<Design> {
    if src.len() > limits::MAX_SOURCE_BYTES {
        let msg = format!("el fuente ocupa {} bytes y el máximo es {}", src.len(), limits::MAX_SOURCE_BYTES);
        return diags.fatal("LIMIT", msg, Loc::default());
    }
    let tokens = lexer::tokenize(src, diags);
    if diags.errors > 0 {
        return Err(Reported);
    }
    let modules = parser::parse(tokens, top, diags);
    if diags.errors > 0 {
        return Err(Reported);
    }
    elab::elaborate(&modules, top, diags)
}
