//! Diagnósticos: código, posición y ausencia de ruido.

use super::*;

#[test]
fn syntax_errors_point_at_the_offending_token() {
    assert_error("module t(input a, output y);\n  assign y = a\n  assign z = a;\nendmodule", "SYNTAX", 3, 3);
    assert_error("module t(input a, output y);\n  assign y = a +;\nendmodule", "SYNTAX", 2, 17);
    assert_error("module t(input a);\n", "SYNTAX", 2, 1);
    assert_error("wire a;", "SYNTAX", 1, 1);
    assert_error("", "SYNTAX", 1, 1);
    assert_error("module t; reg [3:0] a; initial a = 4'b012; endmodule", "SYNTAX", 1, 36);
    assert_error("module t; /* sin cerrar", "SYNTAX", 1, 11);
    assert_error("module t; wire ñ; endmodule", "SYNTAX", 1, 16);
    assert_error("module t;\n`ifdef X\nendmodule", "SYNTAX", 2, 1);
    let e = errors("module t(input a, output y);\n  assign y = a\nendmodule");
    assert!(e[0].message.contains("línea 2"), "{}", e[0].message);
}

#[test]
fn several_independent_errors() {
    let e = errors(
        "module t(input a, output y, output z);\n assign y = ;\n assign z = b;\n wire [3 q;\n assign z = );\nendmodule",
    );
    assert_eq!(e.iter().map(|d| d.line.unwrap()).collect::<Vec<_>>(), [2, 4, 5]);
    let e = errors("module t(output y, z);\n assign y = p;\n assign z = q;\n assign w = 1;\nendmodule");
    assert_eq!(
        e.iter().map(|d| (d.code.as_str(), d.line.unwrap())).collect::<Vec<_>>(),
        [("UNDECLARED", 2), ("UNDECLARED", 3), ("UNDECLARED", 4)]
    );
}

#[test]
fn error_count_is_bounded() {
    let body: String = (0..500).map(|i| format!("assign y = u{i};\n")).collect();
    assert_eq!(errors(&format!("module t(output y); {body} endmodule")).len(), 50);
}

#[test]
fn declarations() {
    assert_error("module t(output y);\n assign y = foo; endmodule", "UNDECLARED", 2, 13);
    assert_error("module t(output y);\n wire a; reg a; assign y = a; endmodule", "REDECLARED", 2, 14);
    assert_error("module t(input a, a); endmodule", "REDECLARED", 1, 19);
    assert_error("module t; endmodule\nmodule t; endmodule", "REDECLARED", 2, 8);
    assert_error("module t(a); wire a; endmodule", "UNDECLARED", 1, 10);
    assert_error("module t(a); input a; input b; endmodule", "UNKNOWN_PORT", 1, 29);
    assert_error("module t(input [100000:0] a); endmodule", "WIDTH_LIMIT", 1, 27);
    assert_error("module t(output y); reg [99:0] m [0:3]; assign y = m[0]; endmodule", "WIDTH_LIMIT", 1, 32);
    assert_error("module t(output y); reg [7:0] m [0:8192]; assign y = m[0]; endmodule", "LIMIT", 1, 31);
    let e = errors("module t(input clk, output y); assign y = Clk; endmodule");
    assert!(e[0].message.contains("'clk'"));
}

#[test]
fn drivers() {
    let t = |body: &str| {
        format!("module t(input clk, a, b, output y);\n reg r; wire [3:0] w;\n assign y = r ^ ^w;\n {body}\nendmodule")
    };
    assert_error(&t("assign w[1:0] = 1; assign w[1] = a; assign w[3:2] = 0;"), "MULTIDRIVEN", 4, 28);
    clean(&t("assign w[1:0] = 1; assign w[3:2] = 0; always @* r = a;"));
    assert_error(&t("always @(posedge clk) r <= a;\n always @(posedge clk) r <= b;"), "MULTIDRIVEN", 5, 24);
    assert_error(&t("assign a = b;"), "MULTIDRIVEN", 4, 9);
    assert_error(&t("always @* w = a;"), "ASSIGN_TO_WIRE", 4, 12);
    assert_error(&t("always @* a = b;"), "ASSIGN_TO_WIRE", 4, 12);
    assert_error(&t("initial w = 1;"), "ASSIGN_TO_WIRE", 4, 10);
    assert_error(&t("assign r = a;"), "ASSIGN_TO_REG", 4, 9);
    assert_error(
        "module s(output q); assign q = 0; endmodule\nmodule t(output y); reg r; assign y = r; s u(r); endmodule",
        "ASSIGN_TO_REG",
        2,
        46,
    );
}

#[test]
fn unsupported_constructs() {
    let cases = [
        ("inout p;", 2),
        ("task f; endtask", 2),
        ("tri x;", 2),
        ("real x;", 2),
        ("initial begin while (1) ; end", 16),
        ("initial forever ;", 10),
        ("initial fork join", 10),
        ("initial #5 r = 1;", 10),
        ("always #5 r = 1;", 2),
        ("initial $readmemh(\"x\", r);", 10),
        ("always @(posedge a) r <= 2 ** b;", 29),
        ("defparam u.x = 1;", 2),
        ("logic x;", 2),
        ("always_ff @(posedge a) r <= b;", 2),
        ("integer i; always @* for (i = 0; i < 2; i++) r = 1;", 43),
        ("always @* r = u.x;", 17),
        ("specify endspecify", 2),
        ("wire [3:0] m [0:1];", 13),
        ("reg [3:0][1:0] x;", 11),
        ("always @* r = $random;", 16),
    ];
    for (body, col) in cases {
        assert_error(
            &format!("module t(input a, b, output y);\n reg r; assign y = r;\n {body}\nendmodule"),
            "UNSUPPORTED",
            3,
            col,
        );
    }
    assert_error("`include \"x.v\"\nmodule t; endmodule", "UNSUPPORTED", 1, 1);
    assert_error("module t(inout x); endmodule", "UNSUPPORTED", 1, 10);
}

#[test]
fn instances() {
    let t = |inst: &str| {
        format!("module s #(parameter P = 1) (input a, output q); assign q = a ^ P[0]; endmodule\nmodule t(input x, output y);\n {inst} endmodule")
    };
    assert_error(&t("foo u(x, y);"), "UNKNOWN_MODULE", 3, 2);
    assert_error(&t("s u(.a(x), .z(y));"), "UNKNOWN_PORT", 3, 14);
    assert_error(&t("s u(x, y, x);"), "UNKNOWN_PORT", 3, 12);
    assert_error(&t("s #(.Q(2)) u(x, y);"), "UNKNOWN_PORT", 3, 7);
    assert_error(&t("s u(.a(x), .a(x), .q(y));"), "REDECLARED", 3, 14);
    assert_error(&t("s u(.a(x), y);"), "SYNTAX", 3, 13);
    assert_error(&t("s u(.a(x), .q(x & y));"), "INVALID_LVALUE", 3, 18);
    assert_warning(&t("s u(.q(y));"), "PORT_UNCONNECTED", 3);
    assert_warning(&t("s u(.a(), .q(y));"), "PORT_UNCONNECTED", 3);
    clean(&t("wire n; s u(.a(x), .q()); s v(x, y);").replace("wire n; ", ""));
}

#[test]
fn recursion_is_reported() {
    assert_eq!(errors("module a; a u(); endmodule")[0].code, "RECURSION");
    assert_eq!(errors("module a; a u(); a v(); endmodule")[0].code, "RECURSION");
    assert_eq!(errors("module a; b u(); endmodule module b; a u(); endmodule")[0].code, "RECURSION");
    let e = compile_verilog("module a; b u(); endmodule module b; a u(); endmodule", Some("a")).unwrap_err();
    assert_eq!(e[0].code, "RECURSION");
}

#[test]
fn sequential_sensitivity() {
    let t = |s: &str| format!("module t(input clk, rst, d, input [1:0] v, output reg q);\n {s}\nendmodule");
    assert_error(&t("always @(posedge clk or rst) q <= d;"), "INVALID_SEQ", 2, 2);
    assert_error(&t("always @(posedge clk or posedge rst) q <= d;"), "INVALID_SEQ", 2, 39);
    assert_error(&t("always @(posedge clk or posedge rst) if (d) q <= 0; else q <= d;"), "INVALID_SEQ", 2, 43);
    assert_error(&t("always @(posedge clk or posedge rst) if (!rst) q <= 0; else q <= d;"), "INVALID_SEQ", 2, 43);
    assert_error(&t("always @(posedge clk or posedge rst or posedge d) if (rst) q <= 0;"), "INVALID_SEQ", 2, 2);
    assert_error(&t("always @(posedge v) q <= d;"), "INVALID_SEQ", 2, 19);
    clean(&t("always @(posedge v[1]) q <= d;"));
}

#[test]
fn indices() {
    let t = |e: &str| {
        format!("module t(input [7:0] a, input [0:3] b, input [2:0] i, output [7:0] y);\n reg [3:0] m [2:5]; assign y = {e}; endmodule")
    };
    assert_error(&t("a[8]"), "OUT_OF_RANGE", 2, 34);
    assert_error(&t("m[1]"), "OUT_OF_RANGE", 2, 34);
    assert_error(&t("b[3:0]"), "RANGE_ORDER", 2, 32);
    assert_error(&t("a[i:0]"), "NOT_CONSTANT", 2, 34);
    assert_error(&t("m"), "MEM_NO_INDEX", 2, 32);
    assert_error(&t("{1, a[3:0]}"), "UNSIZED_CONCAT", 2, 33);
    assert_error(&t("a / 0"), "DIV_ZERO", 2, 34);
    assert_error(&t("{2000{a}}"), "WIDTH_LIMIT", 2, 32);
    assert_error(&t("{a[0] {a}}"), "NOT_CONSTANT", 2, 33);
    assert_warning(&t("a[9:6]"), "OUT_OF_RANGE", 2);
}

#[test]
fn warnings() {
    let t = |s: &str| format!("module t(input clk, input [7:0] a, output reg [3:0] q);\n {s}\nendmodule");
    assert_warning(&t("always @(posedge clk) q <= a;"), "WIDTH_MISMATCH", 2);
    assert_warning(&t("always @(posedge clk) q <= 20;"), "WIDTH_MISMATCH", 2);
    assert_warning(&t("always @(posedge clk) q = a[3:0];"), "MIXED_ASSIGN", 2);
    assert_warning(&t("always @* q <= a[3:0];"), "MIXED_ASSIGN", 2);
    assert_warning(&t("always @(a) q = a[3:0] ^ {4{clk}};"), "INCOMPLETE_SENS", 2);
    assert_warning(&t("wire u = clk;\n always @* q = 0;"), "UNUSED", 2);
    assert_warning(&t("always @* q = 4'b1x0z;"), "XZ_VALUE", 2);
    assert_warning(&t("always @(posedge clk) q <= #1 a[3:0];"), "DELAY_IGNORED", 2);
    assert_warning(
        &t("always @(posedge clk) q <= a[3:0];\n initial begin $dumpfile(\"x\"); $dumpvars(0, t); end"),
        "SYSTASK_IGNORED",
        3,
    );
    assert_warning(
        &t("reg [3:0] m [0:3]; always @(posedge clk) begin\n m[a[1:0]] = 1; q <= m[0]; end"),
        "MIXED_ASSIGN",
        3,
    );
}

/// `=` en una memoria solo se conserva cuando su orden se nota dentro del propio proceso.
#[test]
fn blocking_memory_writes_keep_their_order_only_when_it_matters() {
    use crate::design::{LValue, Stmt};
    fn blocking(s: &Stmt) -> usize {
        match s {
            Stmt::Block(v) => v.iter().map(blocking).sum(),
            Stmt::Assign { lhs: LValue::Mem { .. }, blocking, .. } => *blocking as usize,
            Stmt::Assign { .. } => 0,
            Stmt::If { then_s, else_s, .. } => blocking(then_s) + else_s.as_deref().map_or(0, blocking),
            Stmt::Case { arms, default, .. } => {
                arms.iter().map(|a| blocking(&a.body)).sum::<usize>() + default.as_deref().map_or(0, blocking)
            }
        }
    }
    for (body, expected) in [
        ("q = m[a]; m[a] = d;", 0),
        ("m[a] = d; q = m[b];", 1),
        ("m[0] = d; q = m[1];", 0),
        ("m[0] = d; q = m[0];", 1),
        ("m[1] = d; q = m[b];", 1),
        ("if (d[0]) m[a] = d; else q = m[b];", 0),
        ("if (d[0]) m[a] = d; q = m[b];", 1),
        ("case (a) 0: m[a] = d; 1: q = m[b]; default: m[b] = d; endcase", 0),
        ("case (a) 0: m[a] = d; default: ; endcase if (m[b] == 0) q = 1;", 1),
        ("m[a] = d; m[m[b]] = 1;", 2),
        ("m[a] = d; m[a] <= 1;", 1),
        ("for (i = 3; i > 0; i = i - 1) m[i] = m[i-1]; m[0] = d;", 0),
        ("for (i = 1; i < 4; i = i + 1) m[i] = m[i-1];", 3),
    ] {
        let src = format!(
            "module t(input clk, input [1:0] a, b, input [3:0] d, output reg [3:0] q); reg [3:0] m [0:3]; integer i;
             always @(posedge clk) begin {body} end endmodule"
        );
        let (d, _) = crate::verilog::compile_verilog(&src, None).unwrap_or_else(|e| panic!("{body}: {e:?}"));
        assert_eq!(blocking(&d.processes[0].body), expected, "{body}");
    }
}

#[test]
fn common_idioms_are_silent() {
    clean("module t #(parameter N = 10) (input clk, input [3:0] a, input signed [7:0] s, output reg [3:0] q, output reg [7:0] w, output [7:0] z);
        reg [3:0] cnt = 0; integer i; reg [N-1:0] sh;
        always @(posedge clk) begin cnt <= cnt + 1; if (cnt == N - 1) cnt <= 0; q <= cnt - 1; sh <= {sh[N-2:0], a[0]}; end
        always @(cnt, sh, a) begin w = 0; for (i = 0; i < 4; i = i + 1) if (a == i) w = w + i; w = w << 1 | sh[N-1] | cnt * 2; end
        assign z = s >>> 1; endmodule");
}

#[test]
fn signals_of_a_branch_discarded_by_a_parameter_count_as_used() {
    clean(
        "module t #(parameter P = 0) (input clk, input [1:0] a, output [3:0] y); reg [3:0] r; reg [3:0] m [0:3];
        always @(posedge clk) begin r <= ~y; m[a] <= y; end assign y = P ? (r + 1) ^ {m[r[1:0]]} : a; endmodule",
    );
}

#[test]
fn a_repeated_submodule_warns_once() {
    let (_, w) = compile(
        "module s(input a, output y); wire dead = a; assign y = a; endmodule
        module t(input a, output [2:0] y); s u0(a, y[0]); s u1(a, y[1]); s u2(a, y[2]); endmodule",
    );
    assert_eq!(w.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(), ["UNUSED"]);
}

#[test]
fn loop_variable_rules() {
    let t = |s: &str| format!("module t(input [3:0] a, output reg [7:0] q);\n integer i;\n {s}\nendmodule");
    assert_error(&t("always @* begin for (i = 0; i < a; i = i + 1) q = i; end"), "NOT_CONSTANT", 3, 34);
    assert_error(&t("always @* for (i = 0; i < 4; i = i + 1) begin q = 0; i = 2; end"), "UNSUPPORTED", 3, 55);
    assert_error(
        &t("always @* begin q = 0; if (a[0]) for (i = 0; i < 4; i = i + 1) q[i] = 1; q = q + i; end"),
        "UNSUPPORTED",
        3,
        83,
    );
    // Justo después del bucle su valor final sigue siendo conocido.
    assert_eq!(Sim::new(clean(&t("always @* begin for (i = 0; i < 4; i = i + 1) q[i] = 1; q = i; end"))).get("q"), 4);
}
