//! Invariante de oro: `BehavioralSim` (RTL) y `GateSim` (LUT4 + DFF + BRAM) coinciden bit a bit.

use fpga_core::bits::Bits;
use fpga_core::design::Design;
use fpga_core::examples::{example, examples, programs};
use fpga_core::netlist::Netlist;
use fpga_core::sim::{check_equivalence, BehavioralSim, GateSim, Simulator};
use fpga_core::softcore_asm::{assemble, Isa};
use fpga_core::synth;
use fpga_core::techmap::Goal;
use fpga_core::verilog::compile_verilog;
use std::sync::Arc;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn bits(&mut self, width: u32) -> Bits {
        let v: Vec<bool> = (0..width).map(|_| self.next() >> 17 & 1 == 1).collect();
        Bits::from_bits_lsb(&v)
    }
}

fn build(src: &str, goal: Goal) -> (Arc<Design>, Arc<Netlist>) {
    let (design, _) = compile_verilog(src, None).unwrap_or_else(|e| panic!("Verilog: {e:#?}"));
    let out = synth::synthesize(&design, goal).unwrap_or_else(|e| panic!("síntesis: {e:#?}"));
    (Arc::new(design), Arc::new(out.netlist))
}

/// Estímulos aleatorios; `rst` se activa al principio y luego rara vez.
fn golden(name: &str, src: &str, cycles: u64) {
    for goal in [Goal::Speed, Goal::Area] {
        let (d, n) = build(src, goal);
        let mut rng = Rng(0xC0FF_EE00_1234_5678 ^ cycles);
        let mut stim = |cycle: u64, port: &str, width: u32| {
            if port.starts_with("rst") {
                Bits::from_u64(width, (cycle < 2 || rng.next() % 97 == 0) as u64)
            } else {
                rng.bits(width)
            }
        };
        let r = check_equivalence(&d, &n, cycles, &mut stim).unwrap_or_else(|e| panic!("{name} ({goal:?}): {e:?}"));
        assert_eq!(r.cycles, cycles, "{name}");
        assert!(r.comparisons > 0, "{name}");
    }
}

#[test]
fn six_examples_are_equivalent() {
    for e in examples() {
        golden(e.id, e.verilog, 400);
    }
}

#[test]
fn pipelined_variant_is_equivalent() {
    let src = example("03_pipeline_timing").map(|e| e.verilog).unwrap_or_default();
    let on = src.replace("localparam PIPELINED = 0;", "localparam PIPELINED = 1;");
    assert_ne!(src, on);
    golden("03 PIPELINED=1", &on, 400);
}

#[test]
fn combinational_sequential_fsm_and_memory_idioms() {
    let cases: &[(&str, &str)] = &[
        (
            "comb",
            "module t(input [7:0] a, b, input [2:0] s, output reg [8:0] y, output p, output [7:0] r);
             assign p = ^a ^ &b; assign r = (a << s) | (b >> s[1:0]);
             always @* case (s) 0: y = a + b; 1: y = a - b; 2: y = {1'b0, a & b}; 3: y = a * b;
               4: y = (a < b) ? 9'h1ff : {b, 1'b0}; 5: y = $signed(a) >>> s; default: y = {a[3:0], b[7:3]}; endcase
             endmodule",
        ),
        (
            "async-reset",
            "module t(input clk, input rst_n, input en, input [3:0] d, output reg [3:0] q, output reg [7:0] n);
             always @(posedge clk or negedge rst_n) if (!rst_n) begin q <= 4'd9; n <= 0; end
               else if (en) begin q <= d; n <= n + 8'd3; end
             endmodule",
        ),
        (
            "fsm",
            "module t(input clk, input rst, input x, output reg z, output [1:0] st);
             localparam A = 2'd0, B = 2'd1, C = 2'd2; reg [1:0] s, nx; assign st = s;
             always @(posedge clk) if (rst) s <= A; else s <= nx;
             always @* begin nx = s; z = 1'b0; case (s) A: if (x) nx = B; B: nx = x ? C : A;
               C: begin z = x; if (!x) nx = A; end default: nx = A; endcase end
             endmodule",
        ),
        (
            "memorias",
            "module t(input clk, input we, input [1:0] be, input [3:0] wa, ra, input [15:0] d,
                      output [15:0] async_q, output reg [15:0] sync_q, output [7:0] rom_q);
             reg [15:0] m [0:9]; reg [7:0] rom [0:15]; integer i;
             initial begin for (i = 0; i < 16; i = i + 1) rom[i] = i * 8'd17 + 3; m[2] = 16'hBEEF; end
             always @(posedge clk) begin
               if (we) begin if (be[0]) m[wa][7:0] <= d[7:0]; if (be[1]) m[wa][15:8] <= d[15:8]; end
               sync_q <= m[ra]; end
             assign async_q = m[ra]; assign rom_q = rom[ra];
             endmodule",
        ),
        (
            "banco de registros con reset síncrono",
            "module t(input clk, input rst, input we, input [2:0] wa, ra, rb, input [7:0] d, output [7:0] a, b);
             reg [7:0] r [0:7]; integer i; assign a = r[ra], b = r[rb];
             always @(posedge clk) if (rst) for (i = 0; i < 8; i = i + 1) r[i] <= i; else if (we) r[wa] <= d;
             endmodule",
        ),
        (
            "banco de registros con reset asíncrono",
            "module t(input clk, input rst_n, input we, input [2:0] wa, ra, input [4:0] d, output [4:0] a);
             reg [4:0] r [0:5]; integer i; assign a = (ra != 0) ? r[ra] : 5'd0;
             always @(posedge clk or negedge rst_n) if (!rst_n) for (i = 0; i < 6; i = i + 1) r[i] <= 5'd0;
               else if (we) r[wa] <= d;
             endmodule",
        ),
        (
            "línea de retardo y dos puertos de escritura",
            "module t(input clk, input w0, w1, input [1:0] a0, a1, input [5:0] d, output [5:0] q, output reg [7:0] s);
             reg [5:0] z [0:3], m [0:3]; integer i; initial m[2] = 6'h2a; assign q = z[3] ^ m[a0];
             always @(posedge clk) begin z[0] <= d; for (i = 1; i < 4; i = i + 1) z[i] <= z[i-1];
               if (w0) m[a0] <= d; if (w1) m[a1][3:0] <= ~d[3:0]; end
             always @* begin s = 0; for (i = 0; i < 4; i = i + 1) s = s + z[i]; end
             endmodule",
        ),
        (
            "división",
            "module t(input [9:0] n, input [4:0] d, input signed [6:0] sn, input signed [3:0] sd, output [3:0] c, x, u,
                      output [9:0] q, output [4:0] r, output signed [6:0] sq, sr, sk);
             assign c = n / 100, x = (n / 10) % 10, u = n % 10, q = n / d, r = n % d;
             assign sq = sn / sd, sr = sn % sd, sk = sn / 4;
             endmodule",
        ),
        (
            "jerarquía y generate",
            "module fa(input a, b, c, output s, co); assign {co, s} = a + b + c; endmodule
             module add #(parameter W = 4)(input [W-1:0] a, b, output [W:0] s); wire [W:0] c; assign c[0] = 1'b0;
               genvar i; generate for (i = 0; i < W; i = i + 1) begin : g
                 fa u(.a(a[i]), .b(b[i]), .c(c[i]), .s(s[i]), .co(c[i+1])); end endgenerate
               assign s[W] = c[W]; endmodule
             module t(input clk, input [11:0] a, b, output reg [12:0] q); wire [12:0] s;
               add #(.W(12)) u(.a(a), .b(b), .s(s)); always @(posedge clk) q <= s; endmodule",
        ),
        (
            "reloj derivado y negedge",
            "module t(input clk, input [3:0] d, output reg [3:0] q, output reg [3:0] n); reg [1:0] div;
             always @(posedge clk) div <= div + 2'd1; always @(posedge div[1]) q <= d; always @(negedge clk) n <= d ^ q;
             endmodule",
        ),
        (
            "latch",
            "module t(input g, input [3:0] d, output reg [3:0] q); initial q = 4'b0110; always @* if (g) q = d; endmodule",
        ),
    ];
    for (name, src) in cases {
        golden(name, src, 600);
    }
}

/// Ejecuta los cuatro programas en ambos simuladores y compara con el resultado esperado.
#[test]
fn softcore_programs_run_on_lut4() {
    for p in programs() {
        let id = match p.isa {
            Isa::Mips => "05_mini_mips32",
            Isa::Arm => "06_mini_arm32",
            Isa::Rv32i => "10_mini_rv32i",
        };
        let (design, netlist) = build(example(id).map(|e| e.verilog).unwrap_or_default(), Goal::Speed);
        let words: Vec<u64> =
            assemble(p.isa, p.source, 256).expect("ensambla").words.iter().map(|&w| w as u64).collect();
        let mut gate = GateSim::new(netlist, None).expect("GateSim");
        let mut rtl = BehavioralSim::new(&design, None).expect("BehavioralSim");
        for sim in [&mut gate as &mut dyn Simulator, &mut rtl] {
            sim.load_memory("imem", &words).expect("imem");
            sim.reset();
        }
        for c in 0..p.max_cycles {
            gate.step().expect("ciclo");
            rtl.step().expect("ciclo");
            for port in ["led", "seg_val"] {
                assert_eq!(gate.output(port), rtl.output(port), "{} ciclo {c} {port}", p.id);
            }
        }
        assert_eq!(gate.read_memory("dmem"), rtl.read_memory("dmem"), "{}", p.id);
        let shown = gate.output("seg_val").map(|b| b.to_u64());
        assert_eq!(shown, Some(p.expected_output as u64), "{} en 7 segmentos", p.id);
        assert_eq!(gate.output("led").map(|b| b.to_u64()), shown, "{} en LED", p.id);
        let dmem = gate.read_memory("dmem").expect("dmem");
        if p.id.ends_with("fibonacci") {
            let fib = |n: usize| (0..n).fold((0u64, 1u64), |(a, b), _| (b, a + b)).0;
            let start = dmem.windows(8).position(|w| (0..8).all(|i| w[i] == fib(i)));
            assert!(start.is_some(), "{}: la serie no está en dmem: {:?}", p.id, &dmem[..24]);
        } else {
            assert!(dmem.contains(&(p.expected_output as u64)), "{}: la suma no está en dmem", p.id);
        }
    }
}
