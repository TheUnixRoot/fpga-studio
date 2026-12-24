//! Errores típicos de quien empieza: el mensaje debe señalar el sitio y decir cómo arreglarlo.

use super::*;

/// Compila `src`, que debe producir un único diagnóstico: `(código, línea, columna, parte del mensaje)`.
#[track_caller]
fn only(src: &str, code: &str, line: u32, col: u32, text: &str) {
    let d = match compile_verilog(src, None) {
        Ok((_, d)) | Err(d) => d,
    };
    let got: Vec<_> = d.iter().map(|d| (d.code.as_str(), d.line, d.col)).collect();
    assert_eq!(got, [(code, Some(line), Some(col))], "\n{}\n{src}", list(&d));
    assert!(d[0].message.contains(text), "falta «{text}» en:\n{}\n{src}", list(&d));
}

/// Cuerpo de un módulo con un puñado de señales; empieza en la línea 3.
fn body(s: &str) -> String {
    format!("module t(input clk, rst_n, a, b, input [3:0] v, output reg q, output reg [3:0] w, output y);\n assign y = a;\n{s}\nendmodule")
}

#[test]
fn block_structure() {
    only("module a(input x, output y);\n assign y = x;\nmodule b; endmodule", "SYNTAX", 3, 1, "'a' (línea 1)");
    only(&body("always @(posedge clk) begin\n q <= a;"), "SYNTAX", 5, 1, "el 'end' del 'begin' de la línea 3");
    only(
        &body("always @* begin\n case (v)\n 0: q = a;\n default: q = b;\n end"),
        "SYNTAX",
        7,
        2,
        "el 'endcase' del 'case' de la línea 4",
    );
    only(&body("always @(posedge clk)\n q <= a;\nend"), "SYNTAX", 5, 1, "sobra este 'end'");
    only(&body("always @(posedge clk)\n q <= a;\n w <= v;"), "SYNTAX", 5, 2, "le falta 'begin ... end'");
    only(
        &body("always @(posedge clk) begin\n if (a)\n q <= a; w <= v;\n else q <= b; end"),
        "SYNTAX",
        6,
        2,
        "sin su 'if'",
    );
    only(&body("always @(posedge clk) {\n q <= a;\n}"), "UNSUPPORTED", 3, 23, "'begin' y 'end'");
    // Una concatenación a la izquierda sigue siendo válida.
    clean(&body("always @(posedge clk) {q, w} <= {a, v};"));
}

#[test]
fn habits_from_other_languages() {
    only(&body("always @(posedge clk) w++;"), "SYNTAX", 3, 24, "'++' no existe");
    only(&body("always @(posedge clk) w += 1;"), "SYNTAX", 3, 25, "'+=' no existe");
    only(&body("always @(posedge clk) if (v = 3) q <= 1;"), "SYNTAX", 3, 29, "'=='");
    only(&body("always @(posedge clk) if (a) q <= 1; elif (b) q <= 0;"), "UNSUPPORTED", 3, 38, "'else if'");
    only(&body("always @* w = 0xF;"), "SYNTAX", 3, 15, "8'hF");
    only(&body("always @* q = a and b;"), "SYNTAX", 3, 17, "'&&'");
    only(&body("always @* q = 1’b1;"), "SYNTAX", 3, 16, "comilla tipográfica");
    only(&body("always @* w = 4'b0121;"), "SYNTAX", 3, 15, "solo 0 y 1");
    only(&body("function f(input x); return x; endfunction"), "UNSUPPORTED", 3, 22, "nombre de la función");
    only(
        &body("integer i; always @* for (int i = 0; i < 4; i = i + 1) w[i] = a;"),
        "UNSUPPORTED",
        3,
        27,
        "fuera del 'for'",
    );
    only(
        "module t(input logic a, input logic b, output logic y);\n assign y = a & b;\nendmodule",
        "UNSUPPORTED",
        1,
        16,
        "'reg'",
    );
    only(&body("wire [7:0] m [0:3];"), "UNSUPPORTED", 3, 12, "+: 8]");
    only(&body("task pon; input x; begin q = x; end endtask"), "UNSUPPORTED", 3, 1, "'function'");
}

#[test]
fn a_foreign_word_is_a_valid_module_name() {
    clean("module switch(input a, output y); assign y = a; endmodule\nmodule t(input a, output y); switch u(a, y); endmodule");
}

#[test]
fn assignments_out_of_place() {
    only(&body("w = v;"), "SYNTAX", 3, 1, "assign w = ...;");
    only(&body("wire [3:0] n; n[0] = a;"), "SYNTAX", 3, 15, "assign n = ...;");
    only(&body("always @(clk) q = a;").replace("(clk)", "(clk, a)"), "MISSING_EDGE", 3, 10, "@(posedge clk)");
    only(
        &body("always @(posedge clk or negedge rst_n) if (rst_n) q <= 0; else q <= a;"),
        "INVALID_SEQ",
        3,
        44,
        "if (!rst_n)",
    );
    only(&body("always @* w = !v;"), "LOGICAL_OP", 3, 11, "'~'");
    only(&body("always @* w = v && {a, b, a, b};"), "LOGICAL_OP", 3, 11, "'&'");
    // Un booleano de un solo bit, o de otro ancho, no da pie a confusión.
    clean(&body("always @* w = !a; always @* q = !v;"));
    only(&body("reg [7:0] m [0:3]; always @(posedge clk) m <= 0;"), "MEM_NO_INDEX", 3, 42, "m[i]");
}

#[test]
fn instances_and_names() {
    let t = |s: &str| {
        format!("module inv #(parameter N = 1) (input [3:0] a, output [3:0] y); assign y = ~a; endmodule\nmodule t(input [3:0] v, output [3:0] z);\n{s}\nendmodule")
    };
    only(&t("inv (v, z);"), "SYNTAX", 3, 5, "'inv u1 (...)'");
    only(&t("inv (4) u (v, z);"), "SYNTAX", 3, 5, "'inv #(...) nombre (...)'");
    only(&t("inv u(.a(v), .y(z),);"), "SYNTAX", 3, 20, "sobra la coma");
    only(&t("inv u(.entrada(v), .y(z));"), "UNKNOWN_PORT", 3, 8, "(tiene: a, y)");
    only(&t("inv #(.WIDTH(4)) u(v, z);"), "UNKNOWN_PORT", 3, 8, "(tiene: N)");
    only(&t("inv u(v[2:0], z);"), "WIDTH_MISMATCH", 3, 7, "'u.a' tiene 4 bits y se conecta a 3");
    only("module t(input a, output y,);\n assign y = a;\nendmodule", "SYNTAX", 1, 28, "sobra la coma");
    only(
        "module t(input a, output y);\n assign n1 = a;\n assign y = n1 & n1;\nendmodule",
        "UNDECLARED",
        2,
        9,
        "decláralo antes",
    );
    // El módulo mal escrito no debe hacer pasar por superior al que sí está bien.
    only(
        "module t(input a, output y);\n full_ader u(a, y);\nendmodule\nmodule full_adder(input a, output y); assign y = a; endmodule",
        "UNKNOWN_MODULE",
        2,
        2,
        "¿querías decir 'full_adder'?",
    );
}

#[test]
fn the_largest_hierarchy_is_the_top() {
    let (d, w) = compile(
        "module inv(input a, output y); assign y = ~a; endmodule
         module t(input a, output y); inv u(a, y); endmodule
         module suelto(input a, output y); assign y = a; endmodule",
    );
    assert_eq!((d.top.as_str(), w[0].code.as_str()), ("t", "TOP_AMBIGUOUS"));
    assert!(w[0].message.contains("suelto"));
}

#[test]
fn dont_care_and_high_impedance() {
    let (_, w) = compile(&body("always @* case (v) 0: q = a; default: q = 1'bx; endcase"));
    assert_eq!((w[0].code.as_str(), w[0].severity), ("XZ_VALUE", crate::error::Severity::Info));
    only(&body("wire n = a ? b : 1'bz; always @* q = n;"), "XZ_VALUE", 3, 18, "multiplexor");
}

#[test]
fn testbenches_are_skipped() {
    let dut = "module cnt(input clk, output reg [3:0] q); initial q = 0; always @(posedge clk) q <= q + 1; endmodule\n";
    let tb = "`timescale 1ns/1ps
module cnt_tb;
  reg clk; wire [3:0] q; real t; integer f;
  cnt dut(.clk(clk), .q(q));
  initial begin clk = 0; forever #5 clk = ~clk; end
  initial begin f = $fopen(\"x\"); #12.5; @(posedge clk); $monitor(\"%d\", q); wait (q == 3); $finish; end
  task espera(input integer n); repeat (n) @(posedge clk); endtask
endmodule\n";
    for (src, line) in [(format!("{dut}{tb}"), 3), (format!("{tb}{dut}"), 2)] {
        let (d, w) = compile(&src);
        assert_eq!(d.top, "cnt");
        assert_eq!(w.len(), 1, "{}", list(&w));
        assert_eq!((w[0].code.as_str(), w[0].line, w[0].col), ("TESTBENCH", Some(line), Some(8)));
        let e = compile_verilog(&src, Some("cnt_tb")).unwrap_err();
        assert!(e[0].is_error() && e[0].message.contains("módulo que prueba"), "{}", list(&e));
    }
    let e = errors(tb);
    assert!(
        e.iter().any(|d| d.is_error() && d.message.contains("falta el módulo que se quiere probar")),
        "{}",
        list(&e)
    );
    // Sin puertos pero sin nada propio de una simulación: es un módulo normal.
    assert_eq!(compile("module t; reg [3:0] a; initial a = $signed(3); wire b = ^a; endmodule").0.top, "t");
}

#[test]
fn comparisons_and_branches_that_never_happen() {
    let t = |s: &str| body(&format!("parameter MAX = 20; {s}"));
    only(&t("always @* q = v == MAX;"), "CONST_COMPARE", 3, 37, "solo llega a 15");
    only(&t("always @* q = v - 1 < 0;"), "CONST_COMPARE", 3, 41, "nunca es negativa");
    only(&t("always @* q = v >= 0;"), "CONST_COMPARE", 3, 37, "siempre cierta");
    only(&t("always @* case (v) 1: q = a; 2, 1: q = b; default: q = 0; endcase"), "CASE_REPEATED", 3, 53, "línea 3");
    // Comprobaciones genéricas, sumas que sí llegan, números con signo y decodificadores en un bucle.
    clean(&t("always @* q = v < MAX;"));
    clean(&t("always @* q = v + 1 == 16;"));
    clean(&t("wire signed [3:0] s = v; always @* q = s < 0 || s == -3;"));
    clean(&t("integer i; always @* begin q = 0; for (i = 0; i < 20; i = i + 1) if (v == i) q = a; end"));
    clean(&t("always @* casez (v) 4'b1???: q = a; 4'b01??: q = b; default: q = 0; endcase"));
}

#[test]
fn text_that_does_not_belong_in_a_module() {
    only("library ieee;\nuse ieee.std_logic_1164.all;", "SYNTAX", 1, 1, "VHDL");
    only("module t(input a, output y); assign y = a; endmodule;", "SYNTAX", 1, 53, "sobra este ';'");
    only("`define N 4\nmodule t(input [N-1:0] a, output y); assign y = ^a; endmodule", "UNDECLARED", 2, 17, "`N");
    only(&body("always @* w = 4b'0110;"), "SYNTAX", 3, 15, "4'b...");
    only(&body("reg [7:0] m [0:3]; initial $readmemh(\"m.hex\", m);"), "UNSUPPORTED", 3, 28, "en el 'initial'");
    only(&body("always @(posedge clk) begin inv u(a, q); end"), "SYNTAX", 3, 33, "fuera del bloque");
    only(&body("generate for (i = 0; i < 2; i = i + 1) begin : g end endgenerate"), "UNDECLARED", 3, 15, "'genvar i;'");
}

#[test]
fn division_is_noted_once() {
    let src = body("always @* begin w = v / 3; q = v % 10 > 4; end wire [3:0] n = v / 4; wire m = ^n;");
    let (_, w) = compile(&src);
    assert_eq!(w.iter().filter(|d| d.code == "DIVISION").count(), 1, "{}", list(&w));
    // Entre una potencia de dos no hay divisor, y el cociente cabe en menos bits.
    clean("module t(input [7:0] a, output [3:0] y, output [1:0] z); assign y = a / 16; assign z = a % 4; endmodule");
    let s = Sim::new(
        compile("module t(output [7:0] q, r); wire [7:0] a = 100, z = 0; assign q = a / z, r = a % z; endmodule").0,
    );
    assert_eq!((s.get("q"), s.get("r")), (255, 100));
}
