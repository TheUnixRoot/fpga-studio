//! Pruebas del front-end. `check` valida los invariantes de `design.rs` y `sim` interpreta el
//! `Design`; ambos se aplican a todo lo que compila.

mod check;
mod elaboration;
mod errors;
mod expressions;
mod hostile;
mod sim;
mod students;

use super::compile_verilog;
use crate::design::Design;
use crate::error::Diagnostic;
use sim::Sim;

fn compile(src: &str) -> (Design, Vec<Diagnostic>) {
    match compile_verilog(src, None) {
        Ok((d, w)) => {
            check::check(&d).unwrap_or_else(|e| panic!("Design inválido: {e}\n{src}"));
            (d, w)
        }
        Err(e) => panic!("no compila:\n{}\n{src}", list(&e)),
    }
}

/// Compila sin admitir ningún aviso.
fn clean(src: &str) -> Design {
    let (d, w) = compile(src);
    assert!(w.is_empty(), "avisos inesperados:\n{}\n{src}", list(&w));
    d
}

fn sim(src: &str) -> Sim {
    Sim::new(clean(src))
}

fn list(d: &[Diagnostic]) -> String {
    d.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n")
}

fn errors(src: &str) -> Vec<Diagnostic> {
    let e = compile_verilog(src, None).map(|_| ()).expect_err(src);
    assert!(e.iter().any(Diagnostic::is_error), "Err sin errores");
    assert!(e.iter().all(|d| d.message.len() > 5));
    e
}

/// El primer error debe tener este código y esta posición.
#[track_caller]
fn assert_error(src: &str, code: &str, line: u32, col: u32) {
    let e = errors(src);
    let first = &e[0];
    let got = (first.code.as_str(), first.line, first.col);
    assert_eq!(got, (code, Some(line), Some(col)), "\n{}\n{src}", list(&e));
}

#[track_caller]
fn assert_warning(src: &str, code: &str, line: u32) {
    let (_, w) = compile(src);
    assert!(w.iter().any(|d| d.code == code && d.line == Some(line)), "falta {code}:\n{}\n{src}", list(&w));
}
