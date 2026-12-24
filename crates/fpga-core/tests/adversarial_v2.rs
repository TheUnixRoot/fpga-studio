//! Regresiones de la revisión adversarial de la v2: capacidad, bucles, relojes, holgura y cruces de dominio.

use fpga_core::device::device;
use fpga_core::flow::{compile_with, CompileRequest, Compiled, FlowError, FlowOptions, SourceKind};
use fpga_core::workbench::Workbench;
use std::fmt::Write as _;
use std::sync::Arc;

fn flow_pcf(source: &str, chip: &str, pcf: &str, options: FlowOptions) -> Result<Compiled, FlowError> {
    let device = device(chip).expect("chip");
    compile_with(CompileRequest { source, kind: SourceKind::Verilog, pcf, device, top: None }, options)
}
fn flow(source: &str, chip: &str) -> Result<Compiled, FlowError> {
    flow_pcf(source, chip, "", FlowOptions::default())
}
fn has(c: &Compiled, code: &str) -> bool {
    c.diagnostics.iter().any(|d| d.code == code)
}

/// `n` productos registrados de 16×16 sobre un registro de desplazamiento realimentado.
fn products(n: usize) -> String {
    let mut s = String::from(
        "module m(input clk, output reg [15:0] led);\nreg [71:0] s = 1; always @(posedge clk) s <= {s[70:0], s[71] ^ \
         s[65]};\n",
    );
    let mut xor = String::from("32'd0");
    for i in 0..n {
        let _ =
            writeln!(s, "reg [31:0] p{i}; always @(posedge clk) p{i} <= s[{}:{i}] * s[{}:{}];", i + 15, 71 - i, 56 - i);
        let _ = write!(xor, " ^ p{i}");
    }
    let _ = writeln!(s, "wire [31:0] x = {xor}; always @(posedge clk) led <= x[31:16] ^ x[15:0];\nendmodule");
    s
}

#[test]
fn the_suggested_chip_counts_its_own_dsp_blocks() {
    for (n, from, want) in [(4, "tiny256", "edu1k"), (16, "tiny256", "lab4k"), (18, "edu1k", "lab4k")] {
        let e = flow(&products(n), from).expect_err("no cabe");
        let d = e.suggested_device.expect("cabe en otro");
        assert_eq!(d.id, want, "{n} productos");
        let text = &e.diagnostics.last().expect("error").message;
        assert!(text.contains(&format!("Prueba con el chip {}", d.name)), "{text}");
        assert!(flow(&products(n), want).is_ok());
    }
}

#[test]
fn carry_chains_never_make_a_design_too_big() {
    let src = "module t(input clk, output led);
        reg [95:0] s = 1; always @(posedge clk) s <= {s[94:0], s[95] ^ s[93] ^ s[48] ^ s[46]};
        wire [39:0] w; genvar i;
        generate for (i = 0; i < 40; i = i + 1) begin : g
            assign w[i] = s[i+31:i] < 32'h9e3779b1 - i * 32'd1234567;
        end endgenerate
        assign led = ^w;
        endmodule";
    let c = flow(src, "edu1k").expect("cabe sin cadenas");
    assert!(has(&c, "CARRY_OFF") && !c.options.use_carry_chains && c.netlist.carries.is_empty());
}

#[test]
fn a_loop_that_only_exists_inside_a_dsp_is_not_an_error() {
    let src = "module t(input [15:0] sw, output [15:0] led);
        wire [7:0] a = sw[7:0]; wire [7:0] b; wire [15:0] p;
        assign p = a * b;
        assign b = {p[3:0] ^ sw[15:12], sw[11:8]};
        assign led = p;
        endmodule";
    let c = flow(src, "edu1k").expect("compila");
    assert!(has(&c, "DSP_LOOP"));
    let mut w = Workbench::new(Arc::new(c)).expect("simula");
    w.set_inputs(Some(0x3579), None, None).expect("estable");
    assert_eq!(w.board().leds, 0x6C3D);
}

#[test]
fn half_cycle_paths_get_half_a_period() {
    let src = |edge: &str| {
        format!(
            "module t(input clk, output reg [15:0] led);
             reg [15:0] s = 1; always @(posedge clk) s <= {{s[14:0], s[15] ^ s[13] ^ s[12] ^ s[10]}};
             wire [15:0] q = s / {{8'd0, s[7:0] | 8'd1}};
             always @({edge} clk) led <= q;
             endmodule"
        )
    };
    let at = |edge: &str, mhz| {
        let o = FlowOptions { target_freq_mhz: mhz, ..FlowOptions::default() };
        flow_pcf(&src(edge), "edu1k", "", o).expect("compila").timing
    };
    let (full, half) = (at("posedge", 20.0), at("negedge", 20.0));
    assert!(!full.half_cycle && half.half_cycle);
    assert_eq!(half.path_kind, Some("reg→reg"));
    let (cp, fmax) = (half.critical_path_ns, half.fmax_mhz.expect("hay camino"));
    assert!((fmax * 2.0 * cp - 1000.0).abs() < 1e-6, "{cp} {fmax}");
    assert!((half.setup_slack_ns.expect("holgura") - (25.0 - cp)).abs() < 1e-9);
    assert_eq!(half.fmax_reg2reg_mhz, half.fmax_mhz);
    // El camino crítico cuadra con la suma de sus pasos.
    assert!((half.path.last().expect("pasos").arrival_ns - cp).abs() < 1e-9);
    // Justo por debajo y por encima de la Fmax.
    assert!(at("negedge", fmax * 0.999).timing_met && !at("negedge", fmax * 1.001).timing_met);
    assert!(half.worst_endpoints.windows(2).all(|w| w[0].slack_ns <= w[1].slack_ns));
}

const SYNC: &str = "module t(input clk, input clkb, input rst, input e, input p, input p2, output reg q);
    reg a, a2, m, n; always @(posedge clk) begin a <= p; a2 <= p2; end\n";

fn cdc(body: &str) -> (usize, usize) {
    let c = flow(&format!("{SYNC}{body}\nendmodule"), "tiny256").expect("compila");
    (c.timing.cdc.synchronized, c.timing.cdc.unsafe_crossings)
}

#[test]
fn synchronisers_may_have_reset_enable_or_inversions() {
    for body in [
        "always @(posedge clkb) begin m <= a; q <= m; end",
        "always @(posedge clkb) begin m <= a; if (rst) q <= 0; else q <= m; end",
        "always @(posedge clkb) if (rst) {q, m} <= 0; else {q, m} <= {m, a};",
        "always @(posedge clkb or posedge rst) if (rst) {q, m} <= 0; else {q, m} <= {m, a};",
        "always @(posedge clkb) if (e) begin m <= a; q <= m; end",
        "always @(posedge clkb) begin m <= ~a; q <= m; end",
        "always @(posedge clkb) begin m <= a; q <= ~m; end",
    ] {
        assert_eq!(cdc(body), (1, 0), "{body}");
    }
    for body in [
        "always @(posedge clkb) q <= a;",
        "always @(posedge clkb) begin m <= a & a2; q <= m; end",
        "always @(posedge clkb) begin m <= a; n <= ~m; q <= m ^ n; end",
        "always @(posedge clkb) begin m <= a; n <= a2; q <= m & n; end",
    ] {
        assert!(cdc(body).1 > 0, "{body}");
    }
}

#[test]
fn a_clock_used_as_data_is_a_crossing() {
    // `t` mantiene vivo el dominio de `clk`: sin registros propios sería una entrada cualquiera.
    let check = |body: &str| {
        let src = format!(
            "module t(input clk, input clkb, input e, output reg t, output reg q); reg m;
             always @(posedge clk) t <= ~t;\n{body}\nendmodule"
        );
        let cdc = flow(&src, "tiny256").expect("compila").timing.cdc;
        (cdc.synchronized, cdc.unsafe_crossings)
    };
    assert_eq!(check("always @(posedge clkb) q <= clk;"), (0, 1));
    assert_eq!(check("always @(posedge clkb) begin m <= clk; q <= m; end"), (1, 0));
    // En su propio dominio, no.
    assert_eq!(check("always @(posedge clkb) q <= clkb ^ e;"), (0, 0));
}

fn count(src: &str, pcf: &str, cycles: u64) -> (u16, Arc<Compiled>) {
    let c = Arc::new(flow_pcf(src, "tiny256", pcf, FlowOptions::default()).expect("compila"));
    let mut w = Workbench::new(c.clone()).expect("simula");
    w.run_burst(cycles, true, &mut || true).expect("avanza");
    (w.board().leds, c)
}

#[test]
fn any_clock_name_reaches_the_board_clock() {
    let (led, c) =
        count("module t(input ck, output reg [3:0] led); always @(posedge ck) led <= led + 1; endmodule", "", 5);
    assert!(led == 5 && c.pcf.contains("set_io ck CLK") && !has(&c, "CLOCK_PIN"), "{}", c.pcf);

    let two = "module t(input clk, input clkb, output reg [3:0] led, output reg [3:0] led2);
        always @(posedge clk) led <= led + 1;
        always @(posedge clkb) led2 <= led2 + 1; endmodule";
    let (led, c) = count(two, "", 5);
    assert_eq!(led, 5);
    let w: Vec<_> = c.diagnostics.iter().filter(|d| d.code == "CLOCK_PIN").collect();
    assert!(w.len() == 1 && w[0].message.contains("'clkb'") && w[0].message.contains("SW[0]"), "{w:?}");

    // Un pulsador puede ser un reloj manual: sigue en su sitio y no se avisa.
    let manual = "module t(input btn, output reg [3:0] led); always @(posedge btn) led <= led + 1; endmodule";
    let (_, c) = count(manual, "", 5);
    assert!(c.pcf.contains("set_io btn BTN[0]") && !has(&c, "CLOCK_PIN"), "{}", c.pcf);
}

#[test]
fn one_bit_of_a_vector_can_be_the_clock() {
    let src = "module t(input [1:0] clk, output reg [3:0] led); always @(posedge clk[0]) led <= led + 1 + clk[1];
        endmodule";
    let (led, c) = count(src, "set_io clk[0] CLK\nset_io clk[1] SW[0]\nset_io led[3:0] LED[3:0]", 5);
    assert_eq!(led, 5);
    let mut w = Workbench::new(c).expect("simula");
    w.set_inputs(Some(1), None, None).expect("estable");
    w.run_burst(3, true, &mut || true).expect("avanza");
    assert_eq!(w.board().leds, 6);
}

#[test]
fn an_edge_on_an_expression_is_explained() {
    for (clk, want) in [("(clk & en)", "no una expresión"), ("~clk", "no una expresión"), ("v", "esta tiene 2")] {
        let src = format!(
            "module t(input clk, input en, input [1:0] v, output reg q); always @(posedge {clk}) q <= ~q; endmodule"
        );
        let e = flow(&src, "tiny256").expect_err("no es una señal");
        assert!(e.diagnostics.iter().any(|d| d.code == "INVALID_SEQ" && d.message.contains(want)), "{e:?}");
    }
}
