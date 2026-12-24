//! Entradas hostiles: nada debe entrar en pánico, desbordar la pila ni eternizarse.

use super::*;

fn code_of(src: &str) -> String {
    match compile_verilog(src, None) {
        Ok((d, _)) => {
            check::check(&d).unwrap();
            "OK".into()
        }
        Err(e) => e.first().map(|d| d.code.clone()).unwrap_or_default(),
    }
}

fn expr(e: &str) -> String {
    format!("module t(input a, output y); assign y = {e}; endmodule")
}

/// El servidor compila en hilos de 2 MB: se exige la mitad para dejar margen a las fases siguientes.
fn small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 20).spawn(f).unwrap().join().unwrap();
}

#[test]
fn deep_nesting() {
    small_stack(|| {
        for n in [150, 5000, 100_000] {
            let want =
                |s: String| assert_eq!(code_of(&s), if n < 200 { "OK" } else { "LIMIT" }, "{}", &s[..s.len().min(90)]);
            want(expr(&("(".repeat(n) + "a" + &")".repeat(n))));
            want(expr(&("~".repeat(n) + "a")));
            want(expr(&("{".repeat(n) + "a" + &"}".repeat(n))));
            want(expr(&("a?a:".repeat(n) + "a")));
            want(expr(&("a+".repeat(n) + "a")));
            want(expr(&("a==".repeat(n) + "a")));
            want(expr(&("$signed(".repeat(n) + "a" + &")".repeat(n))));
            let body = |s: String| format!("module t(input a, output reg y); always @* {s} endmodule");
            want(body("begin ".repeat(n) + "y=a;" + &" end".repeat(n)));
            want(body("if(a) y=a; else ".repeat(n) + "y=0;"));
            want(body("case(a) 1: ".repeat(n) + "y=a;" + &" endcase".repeat(n)));
            want(format!("module t(input a); {} wire x; {} endmodule", "if(1) begin ".repeat(n), "end ".repeat(n)));
        }
        assert_eq!(code_of(&expr(&"(".repeat(300_000))), "LIMIT");
        assert_eq!(code_of(&expr(&"a[".repeat(100_000))), "LIMIT");
    });
}

#[test]
fn deepest_accepted_input_fits_in_half_the_stack() {
    small_stack(|| {
        // Sentencias y expresión al máximo a la vez, con una función expandida en el fondo.
        let deep = |leaf: &str| "(a^a^".repeat(60) + leaf + &")".repeat(60);
        let src = format!(
            "module t(input [3:0] a, output reg [3:0] y); function [3:0] f(input [3:0] a); f = {}; endfunction
             always @* {} y = {}; endmodule",
            deep("a"),
            "if (a) ".repeat(120),
            deep("f(a)")
        );
        assert_eq!(code_of(&src), "OK");
        let chain = "a+".repeat(190) + "a";
        let src = format!(
            "module t(input [3:0] a, output reg [3:0] y); always @* {} y = {chain}; endmodule",
            "if (a) ".repeat(190)
        );
        assert_eq!(code_of(&src), "OK");
        let rec = "module t(input a, output y); function f(input a); f = f(a); endfunction assign y = f(a); endmodule";
        assert_eq!(code_of(rec), "LIMIT");
        assert_eq!(code_of(&rec.replace("= f(a); endmodule", "= f(1'b1); endmodule")), "LIMIT");
    });
}

#[test]
fn unbounded_loops_and_blowups() {
    let w = "module t(input a, output y); integer i, j; reg r; assign y = r;";
    let cases = [
        (format!("{w} always @* for (i = 0; i < 2000000000; i = i + 1) r = a; endmodule"), "LIMIT"),
        (format!("{w} always @* for (i = 0; 1; i = i) ; endmodule"), "LIMIT"),
        (format!("{w} always @* for (i=0;i<9999;i=i+1) for (j=0;j<9999;j=j+1) r = a; endmodule"), "LIMIT"),
        (format!("{w} initial for (i = 0; 1; i = i + 1) r = i; endmodule"), "LIMIT"),
        (format!("{w} genvar g; for (g = 0; g >= 0; g = g + 1) begin wire x; end endmodule"), "LIMIT"),
        (format!("{w} genvar g; for (g = 0; g < 999; g = g + 1) wire [1023:0] x; endmodule"), "LIMIT"),
        (format!("{w} genvar g; for (g = 0; g < 9999; g = g + 1) reg [63:0] m [0:8191]; endmodule"), "LIMIT"),
        ("module s; endmodule module t; genvar g; for (g = 0; g < 5000; g = g + 1) s u(); endmodule".into(), "LIMIT"),
        (expr("{1000000000{a}}"), "WIDTH_LIMIT"),
        (expr("{2147483647{{2147483647{a}}}}"), "WIDTH_LIMIT"),
        (expr("99999999999999999999'h0"), "WIDTH_LIMIT"),
        ("module t(input [-5:99999999999] a); endmodule".into(), "WIDTH_LIMIT"),
        ("module t(input [2147483647:-2147483647] a); endmodule".into(), "WIDTH_LIMIT"),
        ("module t; reg x [2147483647:-2147483647]; endmodule".into(), "LIMIT"),
        ("`define A `B `B\n`define B `A `A\nmodule t; `A endmodule".into(), "LIMIT"),
        (format!("module {}; endmodule", "x".repeat(5000)), "LIMIT"),
        (" ".repeat(600 * 1024), "LIMIT"),
    ];
    for (src, code) in cases {
        assert_eq!(code_of(&src), code, "{}", &src[..src.len().min(200)]);
    }
    let mut macros = String::from("`define M0\n");
    (1..40).for_each(|i| macros += &format!("`define M{i} `M{0} `M{0}\n", i - 1));
    assert_eq!(code_of(&format!("{macros} module t; `M30 endmodule")), "LIMIT");
}

#[test]
fn replication_of_large_expressions_is_bounded() {
    let big = "a^b^".repeat(60) + "a";
    let e = format!("{{300{{{big}}}}}");
    let rows: String = (0..200).map(|i| format!("wire [599:0] w{i} = {e};\n")).collect();
    let src = format!("module t(input [1:0] a, b); {rows} endmodule");
    assert_eq!(code_of(&src), "LIMIT");
}

const SOURCES: [&str; 3] = [
    "`define W 4\nmodule sub #(parameter W = 2, parameter signed [3:0] K = -1) (input clk, input [W-1:0] a, output reg [W-1:0] q);
      always @(posedge clk) q <= a + K; endmodule
     module t(input clk, rst, input [7:0] a, input [2:0] i, output [7:0] y, output reg [`W-1:0] c);
      genvar g; wire [7:0] n; reg [7:0] m [0:15]; integer k;
      generate for (g = 0; g < 2; g = g + 1) begin : b sub #(.W(4)) u (.clk(clk), .a(a[g*4 +: 4]), .q(n[g*4 +: 4])); end endgenerate
      initial for (k = 0; k < 16; k = k + 1) m[k] = k * 3 ^ 8'h1x;
      always @(posedge clk or negedge rst) if (!rst) c <= 0; else begin if (i[0]) c <= c + 1'b1; m[i] <= n; end
      assign y = i > 3 ? m[a[3:0]] >>> 1 : {2{a[i -: 2], 2'sb10}} / 4;
     endmodule",
    "module t(a, s, y, z); input signed [7:0] a; input [1:0] s; output reg [9:0] y; output z; parameter P = 3;
      function [7:0] f; input [7:0] x; integer j; begin f = 0; for (j = 0; j < 8; j = j + 1) f[7-j] = x[j]; end endfunction
      localparam L = $clog2(P * 100); wire [L-1:0] t = {L{a[0]}}; and g1(z, a[1], ~s[0]);
      always @* begin : blk reg [3:0] v; v = f(a) >> s; casez ({s, v[0]}) 3'b1?0: y = $signed(a) + t; 3'b0z1, 3'd3: y = -a;
       default: begin y = 10'd5 % 3; y[s +: 3] = v[2:0] & &a; end endcase end endmodule",
    "`ifdef X\n`else\nmodule m(input [0:3] p, output [3:0] q); if (1) begin : g assign q = p ^ 4'o17; end else assign q = 0; endmodule\n`endif
     module t(input [3:0] x, output [3:0] y, output [3:0] w); m u1(x, y); m #() u2(.p(~x), .q(w)); /* fin */ endmodule // z",
];

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

#[test]
fn seeds_compile() {
    SOURCES.iter().for_each(|s| assert_eq!(code_of(s), "OK", "{:?}", compile_verilog(s, None).err()));
}

#[test]
fn truncated_sources() {
    for s in SOURCES {
        for n in (0..s.len()).filter(|&n| s.is_char_boundary(n)) {
            code_of(&s[..n]);
        }
    }
}

#[test]
fn byte_mutations() {
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for round in 0..6000 {
        let mut b = SOURCES[round % 3].as_bytes().to_vec();
        for _ in 0..=r.below(4) {
            let at = r.below(b.len());
            match r.below(4) {
                0 => b[at] = r.below(256) as u8,
                1 => b[at] = b" ;()[]{}'\"`0123456789:=<>?~&|^+-*/%#@.,\\$xzbhd\n"[r.below(47)],
                2 => {
                    b.remove(at);
                }
                _ => {
                    let from = r.below(b.len());
                    let part = b[from..(from + r.below(30)).min(b.len())].to_vec();
                    b.splice(at..at, part);
                }
            }
        }
        code_of(&String::from_utf8_lossy(&b));
    }
}

#[test]
fn token_mutations() {
    let mut r = Rng(0xdead_beef_1234_5678);
    let split = |s: &'static str| -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            let n = if word(c) { rest.find(|c| !word(c)).unwrap_or(rest.len()) } else { c.len_utf8() };
            out.push(&rest[..n]);
            rest = &rest[n..];
        }
        out
    };
    let pools: Vec<Vec<&str>> = SOURCES.iter().map(|s| split(s)).collect();
    let extra =
        ["99999999999", "-1", "4294967296", "-2147483648", "1024'd1", "0", "1'bz", "{0{a}}", "posedge", "begin", "end"];
    for round in 0..6000 {
        let mut t = pools[round % 3].clone();
        for _ in 0..=r.below(4) {
            let at = r.below(t.len());
            let other = &pools[r.below(3)];
            match r.below(4) {
                0 => t[at] = other[r.below(other.len())],
                1 => t[at] = extra[r.below(extra.len())],
                2 => {
                    t.remove(at);
                }
                _ => {
                    let to = r.below(t.len());
                    t.swap(at, to);
                }
            }
        }
        code_of(&t.concat());
    }
}

/// Cada operación paga según su coste real: ni las más caras alargan la compilación.
#[test]
fn work_budget_covers_expensive_operations() {
    let forever =
        |body: &str| format!("module t; reg [1023:0] x = 3; integer i; initial for (i = 0; 1; i = i) {body} endmodule");
    let list = |n: usize, f: fn(usize) -> String| (0..n).map(f).collect::<Vec<_>>();
    let copies = |body: String, inst: String| {
        format!("module s {body} endmodule module t; genvar g; for (g = 0; g < 4000; g = g + 1) {inst} endmodule")
    };
    let params = list(9000, |i| format!("parameter p{i} = 1;")).concat();
    let overrides = list(9000, |i| format!(".p{i}(1)")).join(",");
    let sources = [
        forever(";"),
        forever("x = x * x + 3;"),
        forever("x = ~x / {500{2'b10}};"),
        forever("x = x ** {1024{1'b1}};"),
        forever("x = {x[1000:0], x[1023:1001]};"),
        copies(format!("; {params}"), "s u();".into()),
        copies(format!("; {params}"), format!("s #({overrides}) u();")),
        copies(";".into(), "if (1) begin : b s u(); end".into()).replace("4000", "4200"),
    ];
    for s in sources {
        assert_eq!(code_of(&s), "LIMIT", "{}", &s[..s.len().min(200)]);
    }
}
