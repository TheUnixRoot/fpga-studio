//! Jerarquía, procesos, memorias, generate y funciones.

use super::*;
use crate::design::*;
use crate::netlist::PortDir;

#[test]
fn carry_and_context_width() {
    let s = sim("module t(output [4:0] y, output [3:0] z, output [7:0] w, output c);
        wire [3:0] a = 4'hf, b = 4'h1, s; assign {c, s} = a + b; assign y = {c, s};
        assign z = (a + b) >> 1; assign w = (a + b) >> 1; endmodule");
    assert_eq!((s.get("y"), s.get("z"), s.get("w"), s.get("c")), (0x10, 0, 8, 1));
}

#[test]
fn counter_with_sync_reset_and_enable() {
    let mut s = sim("module counter #(parameter W = 4) (input clk, rst, en, output reg [W-1:0] q);
        always @(posedge clk) if (rst) q <= 0; else if (en) q <= q + 1;
        endmodule");
    s.set("en", 1);
    (0..19).for_each(|_| s.clock("clk"));
    assert_eq!(s.get("q"), 3);
    s.set("rst", 1);
    assert_eq!(s.get("q"), 3);
    s.clock("clk");
    assert_eq!(s.get("q"), 0);
}

#[test]
fn arithmetic_is_narrowed_to_the_target() {
    let d = clean("module t(input clk, output reg [3:0] q); always @(posedge clk) q <= q + 1; endmodule");
    let Stmt::Block(body) = &d.processes[0].body else { panic!() };
    let Stmt::Assign { rhs, .. } = &body[0] else { panic!() };
    assert!(matches!(&rhs.kind, ExprKind::Binary { op: BinaryOp::Add, a, .. } if a.width == 4));
}

#[test]
fn async_reset_styles() {
    let forms = [
        ("posedge rst", "rst", true),
        ("posedge rst", "rst == 1'b1", true),
        ("posedge rst", "1 == rst", true),
        ("posedge rst", "rst != 0", true),
        ("negedge rst", "!rst", false),
        ("negedge rst", "~rst", false),
        ("negedge rst", "rst == 1'b0", false),
        ("negedge rst", "(rst === 0)", false),
    ];
    for (edge, cond, active) in forms {
        for list in [format!("posedge clk or {edge}"), format!("{edge}, posedge clk")] {
            let d = clean(&format!(
                "module t(input clk, rst, d, output reg q);
                 always @({list}) begin if ({cond}) q <= 1'b1; else begin q <= d; end end endmodule"
            ));
            let ProcessKind::Seq { clock, async_reset: Some(r) } = &d.processes[0].kind else { panic!("{list}") };
            assert_eq!((d.signals[clock.sig].name.as_str(), clock.posedge), ("clk", true));
            assert_eq!((d.signals[r.edge.sig].name.as_str(), r.edge.posedge), ("rst", active));
            let mut s = Sim::new(d);
            s.set("rst", !active as u64);
            s.clock("clk");
            assert_eq!(s.get("q"), 0);
            s.set("rst", active as u64);
            assert_eq!(s.get("q"), 1);
            s.clock("clk");
            assert_eq!(s.get("q"), 1);
        }
    }
}

#[test]
fn hierarchy_names_and_ports() {
    let d = clean(
        "module add #(parameter W = 2, parameter signed K = -1) (input signed [W-1:0] a, b, output [W-1:0] y);
           assign y = a + b + K; endmodule
         module mid(input [7:0] x, output [7:0] y); add #(.W(8)) u_add (.y(y), .a(x), .b(8'd3)); endmodule
         module top(input [7:0] in, output [7:0] out, output [3:0] o2);
           mid m (in, out); add #(4, 0) n (.a(in[3:0]), .b(4'd1), .y(o2)); endmodule",
    );
    assert_eq!(d.top, "top");
    let ports: Vec<_> = d.ports.iter().map(|p| (p.name.as_str(), p.dir)).collect();
    assert_eq!(ports, [("in", PortDir::Input), ("out", PortDir::Output), ("o2", PortDir::Output)]);
    assert!(d.signals.iter().any(|s| s.name == "m.u_add.a"));
    let mut s = Sim::new(d);
    s.set("in", 10);
    assert_eq!((s.get("out"), s.get("o2")), (12, 11));
}

#[test]
fn classic_port_style() {
    let mut s = sim("module t(clk, a, q, n);
        parameter W = 3; input clk; input signed [W:0] a; output [W+1:0] q; output n;
        reg signed [W+1:0] q; wire n; assign n = ~clk;
        always @(posedge clk) q = a - 1; endmodule"
        .replace("q = a", "q <= a")
        .as_str());
    s.set("a", 8);
    s.clock("clk");
    assert_eq!((s.get("q"), s.get("n")), (0b10111, 1));
}

#[test]
fn part_selects_and_ranges() {
    let src = "module t(input [7:0] a, input [0:7] r, input [11:4] h, input [2:0] i,
            output [3:0] o0, o1, o2, o3, output b0, b1, b2, output [3:0] n0, n1);
        assign o0 = a[i +: 4]; assign o1 = a[i -: 4]; assign o2 = r[i +: 4]; assign o3 = r[i -: 4];
        assign b0 = a[i]; assign b1 = r[i]; assign b2 = h[i + 4];
        assign n0 = r[2:5]; assign n1 = h[9:6]; endmodule";
    let mut s = sim(src);
    let v = 0b1011_0010u64;
    ["a", "r", "h"].iter().for_each(|n| s.set(n, v));
    let bit = |k: i64| if (0..8).contains(&k) { v >> k & 1 } else { 0 };
    // `r` es ascendente: el índice k es el bit 7-k.
    let field = |lo: i64| (0..4).map(|j| bit(lo + j) << j).sum::<u64>();
    for i in 0..8i64 {
        s.set("i", i as u64);
        let want = [field(i), field(i - 3), field(7 - i - 3), field(7 - i), bit(i), bit(7 - i), bit(i)];
        let got = ["o0", "o1", "o2", "o3", "b0", "b1", "b2"].map(|n| s.get(n));
        assert_eq!(got, want, "i={i}");
    }
    assert_eq!((s.get("n0"), s.get("n1")), (field(2), field(2)));
}

#[test]
fn dynamic_writes() {
    let mut s = sim("module t(input clk, input [2:0] i, input [3:0] v, output reg [7:0] a, b, output reg [0:7] r);
        always @(posedge clk) begin a[i] <= v[0]; b[i -: 4] <= v; r[i +: 4] <= v; end endmodule");
    s.set("v", 0b1101);
    let (mut a, mut b, mut r) = (0u64, 0u64, 0u64);
    for i in [7i64, 0, 2, 5, 1] {
        s.set("i", i as u64);
        s.clock("clk");
        a |= 1 << i;
        for j in 0..4 {
            let bit = 0b1101u64 >> j & 1;
            for (reg, pos) in [(&mut b, i - 3 + j), (&mut r, 7 - i - 3 + j)] {
                if (0..8).contains(&pos) {
                    *reg = *reg & !(1 << pos) | bit << pos;
                }
            }
        }
        assert_eq!((s.get("a"), s.get("b"), s.get("r")), (a, b, r), "i={i}");
    }
}

#[test]
fn byte_lane_offsets_stay_narrow() {
    // `i*8 +: 8` no puede ser negativo ni salirse: basta un desplazamiento de 5 bits sin sumador.
    for sel in ["i*8 +: 8", "i*8+7 -: 8", "{i, 3'b111} -: 8"] {
        let d =
            clean(&format!("module t(input [31:0] w, input [1:0] i, output [7:0] y); assign y = w[{sel}]; endmodule"));
        let ExprKind::DynSlice { base, offset } = &d.assigns[0].rhs.kind else { panic!() };
        assert!(matches!(base.kind, ExprKind::Signal(_)), "{sel}");
        assert!(offset.width <= 5, "{sel}: {offset:?}");
    }
}

#[test]
fn memories() {
    let mut s = sim(
        "module t(input clk, we, input [3:0] a, input [7:0] d, output [7:0] q, output reg [7:0] r, output [3:0] h);
        reg [7:0] m [15:0]; reg [7:0] off [4:7]; integer i;
        initial begin for (i = 0; i < 16; i = i + 1) m[i] = i * 3; off[4] = 8'haa; off[7] = 8'h5; end
        assign q = m[a]; assign h = off[a][7:4];
        always @(posedge clk) begin if (we) begin m[a] <= d; m[a ^ 1][3:0] <= 4'hf; end r <= m[a]; end endmodule",
    );
    s.set("a", 5);
    assert_eq!(s.get("q"), 15);
    s.set("we", 1);
    s.set("d", 0x77);
    s.clock("clk");
    assert_eq!((s.get("r"), s.get("q"), s.mem("m", 4)), (15, 0x77, 0x0f));
    s.set("a", 4);
    assert_eq!(s.get("h"), 0xa);
    assert_eq!(s.mem("off", 3), 5);
}

#[test]
fn memory_with_only_init_is_rom() {
    let mut s = sim("module t(input [1:0] a, output [7:0] q, output [3:0] k);
        reg [7:0] rom [0:3]; reg [3:0] c; assign k = c;
        initial begin rom[0] = 8'h10; rom[1] = 8'h21; rom[2] = rom[1] + 1; {rom[3], c} = 12'habc; end
        assign q = rom[a]; endmodule");
    let got: Vec<u64> = (0..4)
        .map(|i| {
            s.set("a", i);
            s.get("q")
        })
        .collect();
    assert_eq!((got, s.get("k")), (vec![0x10, 0x21, 0x22, 0xab], 0xc));
}

#[test]
fn case_variants() {
    let mut s = sim("module t(input [3:0] a, output reg [2:0] y, z, output reg w);
        localparam [3:0] TOP = 4'b1???;
        always @* begin
          case (a) 4'd0, 4'd1: y = 1; 4'd2: y = 2; default: y = 7; endcase
          casez (a) TOP: z = 3; 4'b01??: z = 2; 4'b001z: z = 1; default z = 0; endcase
          case (1'b1) a[3]: w = 1; a[2]: w = 0; default: w = a[0]; endcase
        end endmodule");
    for a in 0..16u64 {
        s.set("a", a);
        let y = [1, 1, 2].get(a as usize).copied().unwrap_or(7);
        let z = 64 - (a >> 1).leading_zeros() as u64;
        let w = if a > 7 {
            1
        } else if a > 3 {
            0
        } else {
            a & 1
        };
        assert_eq!((s.get("y"), s.get("z"), s.get("w")), (y, z, w), "a={a}");
    }
}

#[test]
fn case_compares_with_common_signedness() {
    // Sujeto y patrón con signo se extienden con signo; basta uno sin signo para que no.
    let s = sim("module t(output reg p, q); wire signed [3:0] a = -4'sd1;
        always @* begin p = 0; q = 0;
          case (a) 8'shff: p = 1; default: ; endcase
          case (a) 8'shff: q = 1; 8'h00: q = 0; default: ; endcase end endmodule");
    assert_eq!((s.get("p"), s.get("q")), (1, 0));
}

#[test]
fn unrolled_loops() {
    let mut s =
        sim("module t(input [7:0] a, input clk, output reg [3:0] ones, output reg [7:0] rev, output reg [2:0] last,
            output reg [31:0] sh);
        integer i, j;
        always @* begin ones = 0; last = 0;
          for (i = 0; i < 8; i = i + 1) begin
            rev[i] = a[7 - i];
            if (a[i]) begin ones = ones + 1; last = i; end
          end
        end
        always @(posedge clk) begin for (j = 3; j > 0; j = j - 1) sh[j*8 +: 8] <= sh[j*8-1 -: 8]; sh[7:0] <= a; end
        endmodule");
    s.set("a", 0b0010_1101);
    s.clock("clk");
    s.set("a", 0x41);
    s.clock("clk");
    assert_eq!(s.get("sh"), 0x2d41);
    assert_eq!((s.get("ones"), s.get("rev"), s.get("last")), (2, 0x82, 6));
}

#[test]
fn loop_bodies_with_constant_guards() {
    // `x[i-1]` con i = 0 está fuera de rango, pero nunca se alcanza.
    let mut s = sim("module t(input [3:0] x, output reg [3:0] a, b, c);
        integer i; always @* for (i = 0; i < 4; i = i + 1) begin
          if (i == 0) a[i] = x[i]; else a[i] = a[i-1] ^ x[i];
          b[i] = i > 0 ? x[i-1] : 1'b0; c[i] = i > 0 && x[i-1]; end endmodule");
    s.set("x", 0b0110);
    assert_eq!((s.get("a"), s.get("b"), s.get("c")), (0b0010, 0b1100, 0b1100));
}

#[test]
fn generate_constructs() {
    let mut s = sim("module fa(input a, b, ci, output s, co); assign {co, s} = a + b + ci; endmodule
        module t #(parameter N = 4, MODE = 2) (input [N-1:0] a, b, output [N:0] s, output [3:0] m, output k);
        wire [N:0] c; assign c[0] = 1'b0; assign s[N] = c[N];
        genvar i;
        generate for (i = 0; i < N; i = i + 1) begin : bitn
          wire x; fa u (.a(a[i]), .b(b[i]), .ci(c[i]), .s(x), .co(c[i+1])); assign s[i] = x; end endgenerate
        if (MODE == 0) assign m = 0; else if (MODE == 2) begin : two localparam K = 9; assign m = K; end else assign m = 1;
        generate case (N) 1, 2: assign k = 0; 4: assign k = 1; default: assign k = 0; endcase endgenerate
        endmodule");
    s.set("a", 13);
    s.set("b", 11);
    assert_eq!((s.get("s"), s.get("m"), s.get("k")), (24, 9, 1));
    assert_eq!(s.get("bitn[3].u.co"), 1);
}

#[test]
fn recursive_module_with_parameter_guard() {
    let mut s = sim("module tree #(parameter N = 8) (input [N-1:0] x, output y);
        generate if (N == 1) assign y = x[0]; else begin : g wire a, b;
          tree #(N/2) l (x[N/2-1:0], a); tree #(N - N/2) h (x[N-1:N/2], b); assign y = a ^ b; end endgenerate endmodule");
    s.set("x", 0b0111_0110);
    assert_eq!(s.get("y"), 1);
}

#[test]
fn functions_constant_and_inlined() {
    let mut s = sim("module t(input clk, input [7:0] a, b, output [7:0] m, output reg [7:0] acc, output [3:0] w);
        function integer clog2; input integer v; begin v = v - 1; for (clog2 = 0; v > 0; clog2 = clog2 + 1) v = v >> 1; end
        endfunction
        localparam W = clog2(200); assign w = W;
        function [7:0] max(input [7:0] p, q); if (p > q) max = p; else max = q; endfunction
        function [7:0] rot(input [7:0] v, input [2:0] n); integer i; begin rot = v;
          for (i = 0; i < 8; i = i + 1) if (i < n) rot = {rot[6:0], rot[7]}; end endfunction
        assign m = max(a, max(b, 8'd20));
        always @(posedge clk) begin acc <= rot(max(acc, a), b[2:0]); end endmodule");
    s.set("a", 5);
    assert_eq!((s.get("w"), s.get("m")), (8, 20));
    s.set("b", 0x23);
    assert_eq!(s.get("m"), 0x23);
    s.set("a", 0x81);
    s.clock("clk");
    assert_eq!(s.get("acc"), 0b0000_1100);
}

#[test]
fn named_blocks_have_local_variables() {
    let mut s = sim("module t(input clk, input [3:0] a, output reg [3:0] q);
        always @(posedge clk) begin : p reg [3:0] tmp; integer i; tmp = a;
          for (i = 0; i < 2; i = i + 1) begin : inner reg [3:0] u; u = tmp + 1; tmp = u ^ i; end
          q <= tmp; end endmodule");
    s.set("a", 3);
    s.clock("clk");
    assert_eq!(s.get("q"), ((3 + 1) + 1) ^ 1);
}

#[test]
fn nonblocking_swap_and_blocking_chain() {
    let mut s = sim("module t(input clk, output [7:0] o); reg [3:0] a = 1, b = 2; assign o = {a, b};
        always @(posedge clk) begin a <= b; b <= a; end endmodule");
    s.clock("clk");
    assert_eq!(s.get("o"), 0x21);
}

#[test]
fn initial_values() {
    let s =
        sim("module t(output [7:0] o, output [3:0] p); reg [7:0] a = 8'h0f; reg [3:0] n; assign o = a; assign p = n;
        initial begin a[7:4] = 4'ha; if (a == 8'haf) n = 1; else n = 2; n <= 9; end endmodule");
    assert_eq!((s.get("o"), s.get("p")), (0xaf, 9));
}

#[test]
fn preprocessor() {
    let s = sim("`timescale 1ns/1ps\n`default_nettype none\n`define W 8 // ancho\n`define TWICE(`W*2)\n`define FAST\n
        module t(output wire [`W-1:0] y, output wire z, output wire [3:0] k);
        `ifdef FAST assign y = `W'hA5; `else assign y = error; `endif
        `ifndef FAST garbage 5'q `elsif FAST assign z = 1; `else assign z = 0; `endif
        `undef FAST
        `ifdef FAST nope `endif
        `define MULTI 4'd5 \\\n  + 4'd1
        assign k = `MULTI; endmodule"
        .replace("`define TWICE(`W*2)\n", "")
        .as_str());
    assert_eq!((s.get("y"), s.get("z"), s.get("k")), (0xa5, 1, 6));
}

#[test]
fn literals_strings_and_escapes() {
    let s = sim("(* keep = 1 *) module t(output [31:0] a, output [15:0] b, output [7:0] c, d, output e, output signed [7:0] f);
        wire \\odd+name = 1'b1; assign a = 32'hDEAD_beef; assign b = \"Hi\"; assign c = 8 'sb 1010_0101; assign d = 'o17;
        assign e = \\odd+name & (\"ab\" == 16'h6162); /* c */ assign f = -8'sd3; endmodule");
    assert_eq!((s.get("a"), s.get("b"), s.get("c")), (0xdeadbeef, 0x4869, 0xa5));
    assert_eq!((s.get("d"), s.get("e"), s.get("f")), (15, 1, 0xfd));
}

#[test]
fn gate_primitives() {
    let mut s =
        sim("module t(input a, b, c, output x, y, z); and (x, a, b, c); nor g(y, a, b); not n1(z, a); endmodule");
    assert_eq!((s.get("x"), s.get("y"), s.get("z")), (0, 1, 1));
    ["a", "b", "c"].iter().for_each(|p| s.set(p, 1));
    assert_eq!((s.get("x"), s.get("y"), s.get("z")), (1, 0, 0));
}

#[test]
fn power_of_two_division() {
    let mut s = sim("module t(input [7:0] a, output [7:0] q, r); assign q = a / 8; assign r = a % 8'd16; endmodule");
    s.set("a", 0xb7);
    assert_eq!((s.get("q"), s.get("r")), (0x16, 7));
}

#[test]
fn zero_replication_and_wide_values() {
    let s = sim("module t #(parameter N = 4) (output [3:0] y, output [99:0] w);
        assign y = {{(4-N){1'b0}}, 4'ha}; assign w = {{4{8'hf0}}, {68{1'b1}}}; endmodule");
    assert_eq!(s.get("y"), 10);
    assert_eq!(s.bits("w").to_hex(), "f0f0f0f0fffffffffffffffff");
}

#[test]
fn top_selection() {
    let two = "module a(output y); assign y = 0; endmodule module b(output y); assign y = 1; endmodule";
    assert_warning(two, "TOP_AMBIGUOUS", 1);
    assert_eq!(compile(two).0.top, "b");
    assert_eq!(compile_verilog(two, Some("a")).unwrap().0.top, "a");
    assert_eq!(compile_verilog(two, Some("zz")).unwrap_err()[0].code, "UNKNOWN_MODULE");
}

#[test]
fn deterministic() {
    let src = "module f(input [7:0] a, output [7:0] y); assign y = a ^ 8'h5a; endmodule
        module t(input [7:0] a, output [7:0] y); wire [7:0] p, q, z; f u1(a, p); f u2(p, q); assign y = q; endmodule";
    let run = || format!("{:?}", compile_verilog(src, None).unwrap());
    let first = run();
    assert!((0..5).all(|_| run() == first));
}

/// Diseños aleatorios (procesos, funciones, memorias, selecciones dinámicas) con la traza que
/// produce Icarus Verilog: tras `@stim`, los valores de `a b s u c rst` en cada ciclo; tras `@out`,
/// la salida antes y después de cada flanco de subida.
#[test]
fn random_modules_match_iverilog() {
    for m in include_str!("module_vectors.txt").split("@@").skip(1) {
        let (src, rest) = m.split_once('\n').unwrap().1.split_once("@stim\n").unwrap();
        let (stim, out) = rest.split_once("@out\n").unwrap();
        let mut s = Sim::new(compile(src).0);
        let mut expected = out.lines();
        for line in stim.lines() {
            for (name, v) in ["a", "b", "s", "u", "c", "rst"].iter().zip(line.split(' ')) {
                s.set(name, v.parse().unwrap());
            }
            for next_clk in [1, 0] {
                assert_eq!(s.bits("o").to_hex(), expected.next().unwrap(), "estímulo {line}\n{src}");
                s.set("clk", next_clk);
            }
        }
    }
}
