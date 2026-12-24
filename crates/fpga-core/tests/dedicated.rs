//! Recursos dedicados de la v2: bloques DSP, cadenas de acarreo, holguras y cruces de reloj.

use fpga_core::bits::Bits;
use fpga_core::device::{device, devices, Device, BELS_PER_CLB};
use fpga_core::examples::{example, examples};
use fpga_core::flow::{compile_with, CompileRequest, Compiled, FlowError, FlowOptions, SourceKind};
use fpga_core::netlist::Netlist;
use fpga_core::sim::check_equivalence;
use fpga_core::sta::Pll;
use fpga_core::synth::{elaborate_with, SynthOptions};
use fpga_core::techmap::{map_to_netlist, Goal};
use fpga_core::verilog::compile_verilog;
use fpga_core::yosys::import_yosys_with;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::Arc;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }
    fn below(&mut self, n: usize) -> usize {
        self.next() as usize % n
    }
    /// Valor aleatorio con predominio de extremos, donde fallan los signos y los acarreos.
    fn bits(&mut self, width: u32) -> Bits {
        let kind = self.below(4);
        let v: Vec<bool> = (0..width)
            .map(|i| match kind {
                0 => true,
                1 => i + 1 == width,
                _ => self.next() & 1 == 1,
            })
            .collect();
        Bits::from_bits_lsb(&v)
    }
}

const ALL: [SynthOptions; 4] = [
    SynthOptions { dsp_blocks: 0, carry_slots: 0 },
    SynthOptions { dsp_blocks: 0, carry_slots: 32 },
    SynthOptions { dsp_blocks: 16, carry_slots: 0 },
    SynthOptions { dsp_blocks: 2, carry_slots: 7 },
];

/// Comprueba el invariante de oro con cada combinación de recursos y devuelve las netlists.
fn golden(src: &str, cycles: u64) -> Vec<Arc<Netlist>> {
    let (d, _) = compile_verilog(src, None).unwrap_or_else(|e| panic!("{e:#?}\n{src}"));
    let d = Arc::new(d);
    let mut out = Vec::new();
    for (i, o) in ALL.iter().enumerate() {
        let lowered = elaborate_with(&d, o).unwrap_or_else(|e| panic!("{e:#?}\n{src}"));
        let goal = if i % 2 == 0 { Goal::Speed } else { Goal::Area };
        let n = Arc::new(lowered.map(goal).unwrap_or_else(|e| panic!("{e:#?}\n{src}")).netlist);
        n.drivers().unwrap_or_else(|e| panic!("{e}\n{src}"));
        assert!(n.dsps.len() <= o.dsp_blocks, "{src}");
        assert!(n.carries.iter().all(|c| (1..=o.carry_slots).contains(&c.bits.len())), "{src}");
        let mut rng = Rng(0x1234_5678_9ABC_DEF1 ^ cycles);
        let mut stim = |cycle: u64, port: &str, width: u32| match port {
            "rst" => Bits::from_u64(1, (cycle < 2 || rng.below(60) == 0) as u64),
            _ => rng.bits(width),
        };
        check_equivalence(&d, &n, cycles, &mut stim).unwrap_or_else(|e| panic!("{o:?}: {e}\n{src}"));
        out.push(n);
    }
    out
}

fn flow(src: &str, chip: &str, options: FlowOptions) -> Result<Compiled, FlowError> {
    let device = device(chip).expect("chip conocido");
    compile_with(CompileRequest { source: src, kind: SourceKind::Verilog, pcf: "", device, top: None }, options)
}

fn flow_ok(src: &str, chip: &str, use_dsp: bool, use_carry_chains: bool) -> Compiled {
    let o = FlowOptions { use_dsp, use_carry_chains, ..FlowOptions::default() };
    let c = flow(src, chip, o).unwrap_or_else(|e| panic!("{:#?}", e.diagnostics));
    check_placement(&c.netlist, c.device, &c);
    let sum: f64 = c.timing.path.iter().map(|s| s.logic_ns + s.wire_ns).sum();
    assert!((sum - c.timing.critical_path_ns).abs() < 1e-6, "{sum} frente a {}", c.timing.critical_path_ns);
    c
}

/// Los bits de cada cadena ocupan slots consecutivos de una columna y cada DSP, un sitio distinto.
fn check_placement(n: &Netlist, d: &Device, c: &Compiled) {
    for chain in &n.carries {
        let at: Vec<_> = chain.bits.iter().map(|b| c.pnr.luts[b.lut]).collect();
        for (i, l) in at.iter().enumerate() {
            let slot = usize::from(at[0].slot) + i;
            let expected = (at[0].x, usize::from(at[0].y) + slot / BELS_PER_CLB, slot % BELS_PER_CLB);
            assert_eq!((l.x, usize::from(l.y), usize::from(l.slot)), expected);
        }
    }
    assert_eq!(c.pnr.dsps.len(), n.dsps.len());
    assert_eq!(c.pnr.dsps.iter().map(|l| l.site).collect::<HashSet<_>>().len(), n.dsps.len());
    assert!(c.pnr.dsps.iter().all(|l| (d.dsp_sites[l.site].x, d.dsp_sites[l.site].y) == (l.x, l.y)));
}

fn mul(aw: u32, bw: u32, pw: u32, signed: bool) -> String {
    let s = if signed { "signed" } else { "" };
    format!(
        "module m(input {s} [{}:0] a, input {s} [{}:0] b, output {s} [{}:0] p); assign p = a * b; endmodule",
        aw - 1,
        bw - 1,
        pw - 1
    )
}

/// Sumador entre registros, con los operandos cargados por turnos para no gastar pines.
fn adder(w: u32) -> String {
    format!(
        "module add(input clk, input load, input [15:0] d, output reg [15:0] y);
         reg [{0}:0] a, b, s;
         always @(posedge clk) begin
             if (load) a <= {{a, d}}; else b <= {{b, d}};
             s <= a + b;
             y <= load ? s[{0}:{1}] : s;
         end
         endmodule",
        w - 1,
        w.saturating_sub(16)
    )
}

#[test]
fn products_match_the_rtl_at_every_width() {
    for (aw, bw, pw) in [(18, 18, 36), (8, 8, 16), (18, 18, 20), (3, 17, 24), (2, 2, 4), (20, 9, 29), (12, 5, 9)] {
        for signed in [false, true] {
            let n = golden(&mul(aw, bw, pw, signed), 150);
            let dsps = usize::from(aw <= 18 || pw <= 18);
            assert_eq!(n.iter().map(|n| n.dsps.len()).collect::<Vec<_>>(), [0, 0, dsps, dsps], "{aw}x{bw}->{pw}");
        }
    }
}

#[test]
fn a_dsp_replaces_the_whole_multiplier() {
    let n = golden(&mul(8, 8, 16, false), 50);
    assert_eq!((n[2].dsps.len(), n[2].luts.len()), (1, 0));
    assert!(n[0].luts.len() > 80, "{}", n[0].luts.len());
}

#[test]
fn use_dsp_drastically_reduces_luts() {
    let src = "module mac(input clk, input [7:0] a, input [7:0] b, output reg [15:0] p);
               always @(posedge clk) p <= a * b; endmodule";
    let (on, off) = (flow_ok(src, "edu1k", true, true), flow_ok(src, "edu1k", false, true));
    assert_eq!((on.stats.dsps, off.stats.dsps), (1, 0));
    assert!(on.stats.luts * 10 < off.stats.luts, "{} frente a {}", on.stats.luts, off.stats.luts);
    assert!(on.timing.fmax_mhz > off.timing.fmax_mhz);
    // El registro de salida se absorbe en el DSP.
    assert!(on.stats.dffs == 0 && on.netlist.dsps[0].clk.is_some());
}

#[test]
fn carry_chains_strictly_improve_fmax_of_a_32_bit_adder() {
    let (on, off) = (flow_ok(&adder(32), "edu1k", true, true), flow_ok(&adder(32), "edu1k", true, false));
    let (a, b) = (on.timing.fmax_mhz.expect("hay caminos"), off.timing.fmax_mhz.expect("hay caminos"));
    assert!(a > 2.0 * b, "{a} MHz con acarreo dedicado y {b} MHz con LUT4");
    assert_eq!((on.netlist.carries.len(), on.stats.carry_bits), (1, 32));
    assert!(off.netlist.carries.is_empty() && on.stats.luts < off.stats.luts);
    let ripple = flow_ok(include_str!("../examples_hdl/03_pipeline_timing.v"), "tiny256", true, true);
    assert!(ripple.timing.path.iter().any(|s| s.kind == "CARRY"));
}

#[test]
fn adders_subtractors_and_comparators_are_equivalent() {
    for w in [16, 32] {
        golden(&adder(w), 300);
        let n = golden(
            &format!(
                "module alu(input clk, input rst, input [2:0] op, input [{0}:0] a, input signed [{0}:0] b,
                            output reg [{0}:0] y, output reg [{0}:0] n, output lt, ge);
                 wire signed [{0}:0] sa = a;
                 always @* case (op)
                     0: y = a + b;  1: y = a - b;  2: y = {{{0}'b0, a < b}};  3: y = {{{0}'b0, sa < b}};
                     4: y = a + b + op[2]; 5: y = -a; 6: y = a - 1; default: y = n;
                 endcase
                 always @(posedge clk or posedge rst) if (rst) n <= 0; else if (op[0]) n <= n + 1; else n <= n - 3;
                 assign lt = a <= b;
                 assign ge = sa > b;
                 endmodule",
                w - 1
            ),
            400,
        );
        assert!(n[1].carries.len() >= 4 && n[1].luts.len() < n[0].luts.len());
    }
}

/// El borrado síncrono de un producto registrado se hace anulando un factor, dentro del DSP.
#[test]
fn synchronously_cleared_products_stay_in_the_dsp() {
    for signed in ["", "signed"] {
        let n = golden(
            &format!(
                "module m(input clk, input clr, input {signed} [9:0] a, input {signed} [6:0] b,
                          output reg {signed} [16:0] p);
                 always @(posedge clk) if (clr) p <= 0; else p <= a * b; endmodule"
            ),
            300,
        );
        assert_eq!((n[2].luts.len(), n[2].dffs.len(), n[2].dsps.len()), (7, 0, 1));
    }
}

/// La extensión de signo no alarga la cadena de acarreo.
#[test]
fn sign_extension_does_not_lengthen_chains() {
    let src = "module m(input signed [7:0] a, input signed [7:0] b, output lt, output [31:0] s);
               wire signed [31:0] x = a, y = b; assign lt = x < y; assign s = x + y; endmodule";
    assert!(golden(src, 300)[1].carries.iter().all(|c| c.bits.len() <= 9));
}

/// Netlist real de `synth_ice40 -dsp`, con tres SB_MAC16 y cadenas de SB_CARRY.
#[test]
fn sb_mac16_cells_behave_like_the_original_rtl() {
    let (d, _) = compile_verilog(include_str!("fixtures/yosys/mac.v"), None).expect("Verilog");
    let d = Arc::new(d);
    for o in ALL {
        let json = include_str!("fixtures/yosys/mac.ice40.json");
        let (l, _) = import_yosys_with(json, None, &o).unwrap_or_else(|e| panic!("{e:#?}"));
        let n = Arc::new(map_to_netlist(&l, Goal::Speed).expect("mapea"));
        assert_eq!(n.dsps.len(), o.dsp_blocks.min(3));
        let mut rng = Rng(77);
        let mut stim =
            |c: u64, port: &str, w: u32| if port == "rst" { Bits::from_u64(1, (c < 3) as u64) } else { rng.bits(w) };
        check_equivalence(&d, &n, 500, &mut stim).unwrap_or_else(|e| panic!("{o:?}: {e}"));
    }
}

/// Expresiones aleatorias que mezclan productos, sumas y comparaciones con tamaños y signos cualesquiera.
#[test]
fn random_arithmetic_is_equivalent() {
    for seed in 1..60u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut src = String::from("module m(input clk, input rst");
        let mut names = Vec::new();
        for i in 0..4 {
            let signed = if r.below(2) == 0 { "signed " } else { "" };
            let _ = write!(src, ", input {signed}[{}:0] i{i}", r.below(20));
            names.push(format!("i{i}"));
        }
        let mut body = String::new();
        for k in 0..5 {
            let w = 1 + r.below(36);
            let signed = if r.below(2) == 0 { "signed " } else { "" };
            let _ = write!(src, ", output {}{signed}[{}:0] o{k}", if k % 2 == 0 { "" } else { "reg " }, w - 1);
            let mut pick = || names[r.below(names.len())].clone();
            let (a, b, c) = (pick(), pick(), pick());
            let e = match r.below(8) {
                0 => format!("{a} * {b}"),
                1 => format!("{a} * {b} + {c}"),
                2 => format!("{a} - {b} * {c}"),
                3 => format!("({a} < {b}) ? {a} * {b} : {c} - {a}"),
                4 => format!("$signed({a}) * $signed({b})"),
                5 => format!("({a} + {b}) * {}", r.below(40)),
                6 => format!("{{({a} >= {b}), ({b} > {c})}} + {a}"),
                _ => format!("{a} + {b} + {c} - 1"),
            };
            let _ = match k % 2 {
                0 => writeln!(body, "assign o{k} = {e};"),
                _ if r.below(2) == 0 => writeln!(body, "always @(posedge clk) o{k} <= {e};"),
                _ => writeln!(body, "always @(posedge clk or posedge rst) if (rst) o{k} <= 0; else o{k} <= {e};"),
            };
            names.push(format!("o{k}"));
        }
        golden(&format!("{src});\n{body}endmodule\n"), 60);
    }
}

#[test]
fn products_beyond_the_available_dsps_use_luts() {
    let mut src = String::from("module m(input clk, input [15:0] sw, output reg [15:0] led);\nreg [7:0] a [0:5];\n");
    src = src.replace("reg [7:0] a [0:5];\n", "");
    for i in 0..6 {
        let _ = writeln!(
            src,
            "reg [{0}:0] p{i}; always @(posedge clk) p{i} <= sw[{1}:0] * sw[15:{2}];",
            7 + i,
            3 + i,
            8 + i
        );
    }
    src += "always @(posedge clk) led <= p0 ^ p1 ^ p2 ^ p3 ^ p4 ^ p5;\nendmodule";
    let edu = flow_ok(&src, "edu1k", true, true);
    let usage = &edu.pnr.utilization.dsp;
    assert_eq!((edu.stats.dsps, usage.used, usage.available), (4, 4, 4));
    assert!(edu.diagnostics.iter().any(|d| d.code == "MUL_IN_LUTS"), "{:#?}", edu.diagnostics);
    let lab = flow_ok(&src, "lab4k", true, true);
    assert!(lab.stats.dsps == 6 && lab.stats.luts < edu.stats.luts);
}

#[test]
fn tiny_builds_products_from_luts_or_overflows() {
    let small = flow_ok(&mul(6, 6, 12, false), "tiny256", true, true);
    assert!(small.stats.dsps == 0 && small.stats.luts > 20);
    let e = flow(&mul(18, 18, 12, false), "tiny256", FlowOptions::default()).err();
    assert!(e.is_none() || e.is_some_and(|e| e.utilization.is_some()));
    let wide = "module m(input clk, input [35:0] a, output reg [35:0] p);
                always @(posedge clk) p <= a[17:0] * a[35:18]; endmodule";
    let e = flow(wide, "tiny256", FlowOptions::default()).expect_err("no cabe");
    let r = e.utilization.expect("detalle de recursos");
    assert!(r.iter().any(|r| r.kind == "LUT4" && r.overflow));
}

/// Un chip lleno de cadenas de longitudes incómodas sigue emplazándose, partiéndolas si hace falta.
#[test]
fn full_chips_split_their_chains() {
    for d in &devices()[..2] {
        for w in [5usize, 13, 21] {
            let n = d.lut4 * 9 / 10 / w;
            let mut src = format!("module m(input clk, input [{}:0] a, output y);\n", w - 1);
            for i in 0..n {
                let from = if i == 0 { "a".to_string() } else { format!("r{}", i - 1) };
                let _ = writeln!(src, "reg [{}:0] r{i}; always @(posedge clk) r{i} <= r{i} + {from};", w - 1);
            }
            let _ = writeln!(src, "assign y = ^r{};\nendmodule", n - 1);
            let c = flow_ok(&src, d.id, true, true);
            assert!(c.stats.carry_bits > n * (w - 2), "{w} bits en {}", d.id);
        }
    }
}

#[test]
fn covered_comparisons_do_not_infer_latches() {
    let src = "module m(input [3:0] a, input [3:0] b, output reg [1:0] y);
               always @* if (a < b) y = 0; else if (a == b) y = 1; else if (a > b) y = 2; endmodule";
    let n = golden(src, 100);
    assert!(n.iter().all(|n| n.luts.iter().all(|l| !l.latch)));
}

#[test]
fn slack_is_measured_against_the_target_clock() {
    let at = |mhz| FlowOptions { target_freq_mhz: mhz, ..FlowOptions::default() };
    let slow = flow(&adder(32), "edu1k", at(50.0)).expect("compila").timing;
    assert_eq!((slow.target_period_ns, slow.timing_met, slow.status), (20.0, true, "TIMING PASS"));
    let slack = slow.setup_slack_ns.expect("hay caminos");
    assert!((slack - (20.0 - slow.critical_path_ns)).abs() < 1e-9 && slack > 0.0);
    // Hasta el camino más corto tiene clk→q, un hilo y casi siempre una LUT.
    assert!(slow.hold_slack_ns.is_some_and(|h| h > 0.0));

    let fast = flow(&adder(32), "edu1k", at(900.0)).expect("compila");
    assert_eq!((fast.timing.timing_met, fast.timing.status), (false, "TIMING VIOLATION"));
    assert!(fast.timing.setup_slack_ns.is_some_and(|s| s < 0.0));
    assert!(fast.diagnostics.iter().any(|d| d.code == "TIMING"));
    for bad in [0.0, -5.0, f64::NAN, f64::INFINITY, 1e9] {
        assert_eq!(flow(&adder(4), "tiny256", at(bad)).expect_err("inválida").diagnostics[0].code, "TARGET_FREQ");
    }
}

#[test]
fn the_virtual_pll_derives_the_target() {
    let pll = |clk_in_mhz, mul, div| Pll { clk_in_mhz, mul, div }.output_mhz();
    assert_eq!(pll(12.0, 25, 4), Ok(75.0));
    for bad in [pll(12.0, 0, 1), pll(12.0, 1, 0), pll(f64::NAN, 1, 1), pll(500.0, 100, 1), pll(-1.0, 2, 1)] {
        assert!(bad.is_err());
    }
}

const TWO_CLOCKS: &str = "input clk, input clk_aux, input [3:0] d, output reg [3:0] q);
    reg [3:0] a; always @(posedge clk) a <= d;";

#[test]
fn unsynchronised_clock_crossings_are_reported() {
    let src = format!("module m({TWO_CLOCKS} always @(posedge clk_aux) q <= a + 1; endmodule");
    let c = flow(&src, "tiny256", FlowOptions::default()).expect("compila");
    assert_eq!(c.timing.cdc.clocks, ["clk", "clk_aux"]);
    let x = &c.timing.cdc.crossings;
    assert_eq!((x[0].from_clock.as_str(), x[0].to_clock.as_str()), ("clk", "clk_aux"));
    assert_eq!((x[0].from.as_str(), x[0].to.as_str(), x[0].bits), ("a", "q", 4));
    let w: Vec<_> = c.diagnostics.iter().filter(|d| d.code == "CDC").collect();
    assert!(w.len() == 1 && w[0].message.contains("'clk_aux'"), "{w:#?}");
}

#[test]
fn two_flip_flops_make_a_safe_crossing() {
    let sync =
        format!("module m({TWO_CLOCKS} reg [3:0] s; always @(posedge clk_aux) begin s <= a; q <= s; end endmodule");
    let c = flow(&sync, "tiny256", FlowOptions::default()).expect("compila");
    assert_eq!((c.timing.cdc.synchronized, c.timing.cdc.unsafe_crossings), (4, 0));
    // El primer biestable no puede alimentar nada más.
    let leaky = sync.replace("q <= s;", "q <= s ^ {s[0], s[3:1]};");
    let c = flow(&leaky, "tiny256", FlowOptions::default()).expect("compila");
    assert_eq!(c.timing.cdc.unsafe_crossings, 1);
}

#[test]
fn a_divided_clock_is_another_domain() {
    let src = "module m(input clk, input x, output reg y);
        reg [2:0] div; reg a;
        always @(posedge clk) begin div <= div + 1; a <= x; end
        always @(posedge div[2]) y <= a;
        endmodule";
    let c = flow(src, "tiny256", FlowOptions::default()).expect("compila");
    assert_eq!((c.timing.cdc.clocks.len(), c.timing.cdc.unsafe_crossings), (2, 1));
    // Los flancos contrarios de un mismo reloj no cruzan de dominio.
    let c = flow(&src.replace("posedge div[2]", "negedge clk"), "tiny256", FlowOptions::default()).expect("compila");
    assert_eq!((c.timing.cdc.clocks.len(), c.timing.cdc.unsafe_crossings), (1, 0));
}

#[test]
fn hostile_multipliers_and_clocks_never_panic() {
    let huge = "module m(input [63:0] a, input [63:0] b, output [127:0] p); assign p = a * b; endmodule";
    for chip in ["tiny256", "edu1k", "lab4k"] {
        let _ = flow(huge, chip, FlowOptions::default());
    }
    let mut many = String::from(
        "module m(input clk, input [15:0] s, output reg y);\nreg [99:0] t;\nalways @(posedge clk) t[0] <= ~t[0];\n",
    );
    for i in 1..100 {
        let _ = writeln!(many, "always @(posedge t[{}]) t[{i}] <= ~t[{i}] ^ s[{}];", i - 1, i % 16);
    }
    many += "always @(posedge t[99]) y <= ^t;\nendmodule";
    let c = flow(&many, "tiny256", FlowOptions::default()).expect("compila");
    assert!(c.timing.cdc.clocks.len() == 64 && c.timing.cdc.unsafe_crossings > 0);
    let self_loop = "module m(input [7:0] a, output [15:0] p); assign p = a * p[7:0]; endmodule";
    let e = flow(self_loop, "edu1k", FlowOptions::default()).expect_err("bucle");
    assert!(e.diagnostics.iter().any(|d| d.code == "COMB_LOOP"));
}

/// Los diez ejemplos, con todos los recursos del chip recomendado, se comportan como su RTL.
#[test]
fn examples_are_equivalent_with_dedicated_resources() {
    for e in examples() {
        let (d, _) = compile_verilog(e.verilog, None).expect("Verilog");
        let options = FlowOptions::default().synth(device(e.recommended_device).expect("chip"));
        let n = Arc::new(elaborate_with(&d, &options).and_then(|l| l.map(Goal::Speed)).expect("síntesis").netlist);
        let mut rng = Rng(0xFACE);
        let mut stim = |c: u64, port: &str, w: u32| match port {
            "rst" => Bits::from_u64(1, (c < 2 || rng.below(97) == 0) as u64),
            _ => rng.bits(w),
        };
        check_equivalence(&Arc::new(d), &n, 1000, &mut stim).unwrap_or_else(|x| panic!("{}: {x}", e.id));
    }
}

/// La matriz sistólica usa los cuatro DSP de Edu-1K, y cada multiplicador que no va a un DSP cuesta unas 75 LUT4.
#[test]
fn the_systolic_array_uses_every_dsp_of_edu1k() {
    let e = example("09_mini_systolic_2x2").expect("ejemplo");
    let run = |use_dsp| {
        let device = device("edu1k").expect("chip");
        let req = CompileRequest { source: e.verilog, kind: SourceKind::Verilog, pcf: e.pcf, device, top: None };
        compile_with(req, FlowOptions { use_dsp, ..FlowOptions::default() }).expect("cabe en Edu-1K")
    };
    let (on, off) = (run(true), run(false));
    assert_eq!((on.pnr.utilization.dsp.used, on.pnr.utilization.dsp.available, off.stats.dsps), (4, 4, 0));
    assert!(on.stats.luts + 4 * 60 < off.stats.luts, "{} y {}", on.stats.luts, off.stats.luts);
    assert!(on.timing.fmax_mhz > off.timing.fmax_mhz);
}
