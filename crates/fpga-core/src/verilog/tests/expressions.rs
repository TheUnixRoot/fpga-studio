//! Reglas de ancho y signo contrastadas con Icarus Verilog.

use super::*;

/// Operandos de `expr_vectors.txt`: nombre, signo, ancho y valor.
const OPERANDS: &[(&str, &str, u32, &str)] = &[
    ("a1", "", 1, "1"),
    ("a4", "", 4, "b"),
    ("s4", "signed", 4, "d"),
    ("a8", "", 8, "c5"),
    ("s8", "signed", 8, "9a"),
    ("p8", "signed", 8, "35"),
    ("a16", "", 16, "f00d"),
    ("s16", "signed", 16, "8421"),
    ("a33", "", 33, "1deadbeef"),
    ("s40", "signed", 40, "a5123456f0"),
    ("a70", "", 70, "2feedface012345678"),
    ("k", "", 3, "2"),
    ("n", "signed", 32, "fffffffb"),
];

fn module(kind: &str, width: u32, expr: &str) -> String {
    let mut s = String::from("module t(output [");
    s += &format!("{}:0] y);\n", width - 1);
    for (name, sign, w, v) in OPERANDS {
        s += &format!("{kind} {sign} [{}:0] {name} = {w}'h{v};\n", w - 1);
    }
    s + &format!("assign y = {expr};\nendmodule\n")
}

/// Cada línea es `ancho|V o C|expresión|valor según vvp`. Las `C` (división y potencia) se prueban con
/// señales solo si no hay potencias; las demás, siempre.
#[test]
fn matches_iverilog() {
    let mut failures = Vec::new();
    for line in include_str!("expr_vectors.txt").lines() {
        let f: Vec<&str> = line.split('|').collect();
        // `|` también es un operador: la expresión es todo lo que queda entre el 2.º y el último.
        let (width, class, value) = (f[0].parse().unwrap(), f[1], f[f.len() - 1]);
        let expr = f[2..f.len() - 1].join("|");
        for kind in ["localparam", "reg"] {
            if class == "C" && kind == "reg" && expr.contains("**") {
                continue;
            }
            let got = match compile_verilog(&module(kind, width, &expr), None) {
                Ok((d, _)) => {
                    check::check(&d).unwrap_or_else(|e| panic!("Design inválido: {e}\n{expr}"));
                    Sim::new(d).bits("y").to_hex()
                }
                Err(e) => list(&e),
            };
            if got != value {
                failures.push(format!("{kind} [{width}] {expr} = {value}, obtenido {got}"));
            }
        }
    }
    assert!(failures.is_empty(), "{} fallos:\n{}", failures.len(), failures[..failures.len().min(40)].join("\n"));
}
