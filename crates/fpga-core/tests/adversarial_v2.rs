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

/// `n` relojes con los dos flancos y un camino largo de medio ciclo en el último.
#[test]
fn half_cycle_paths_are_found_with_any_number_of_clocks() {
    let fmax = |n: usize, long: usize| {
        let mut s = format!("module m(input [{}:0] c, input [7:0] d, output reg [{}:0] q);\n", n - 1, n - 1);
        for i in 0..n {
            let f =
                if i == long { "a{i}*a{i}*a{i} + (a{i} << 3)".replace("{i}", &i.to_string()) } else { format!("a{i}") };
            let _ = writeln!(
                s,
                "reg [7:0] a{i}; always @(posedge c[{i}]) a{i} <= d + {i}; wire [7:0] w{i} = {f};
                 always @(negedge c[{i}]) q[{i}] <= ^w{i};"
            );
        }
        let options = FlowOptions { use_dsp: false, ..FlowOptions::default() };
        let t = flow_pcf(&(s + "endmodule"), "edu1k", "", options).expect("compila").timing;
        assert!(t.half_cycle, "{n} relojes");
        assert!((t.fmax_mhz.expect("hay camino") * 2.0 * t.critical_path_ns - 1000.0).abs() < 1e-6);
    };
    fmax(3, 2);
    fmax(12, 11);
}

#[test]
fn slack_counts_every_path_of_an_endpoint() {
    // A `y` llegan un camino largo de periodo entero y otro corto de medio.
    let src = "module t(input clk, input [15:0] sw, output reg y); reg [15:0] p; reg n;
        always @(posedge clk) p <= sw; always @(negedge clk) n <= sw[0];
        wire [15:0] x = p / {8'd0, p[7:0] | 8'd1}; always @(posedge clk) y <= (^x) ^ n; endmodule";
    let o = FlowOptions { target_freq_mhz: 1.0, ..FlowOptions::default() };
    let t = flow_pcf(src, "edu1k", "", o).expect("compila").timing;
    assert!(!t.half_cycle && t.setup_slack_ns.is_some_and(|s| s < 500.0), "{:?}", t.setup_slack_ns);
    assert!(t.worst_endpoints.iter().any(|e| Some(e.setup_slack_ns) == t.setup_slack_ns));
}

#[test]
fn a_raw_crossing_next_to_its_synchroniser_is_reported() {
    for body in [
        "always @(posedge clkb) begin m <= a; n <= a & ~m; q <= n; end",
        "always @(posedge clkb) begin m <= a; n <= m ^ a2; q <= n; end",
    ] {
        assert!(cdc(body).1 > 0, "{body}");
    }
    let src = |clock: &str| {
        format!(
            "module t(input clk, input clkb, input p, input p2, output z, output reg q); reg a, a2, m, k;
             always @(posedge clk) begin a <= p; a2 <= p2; end wire c = a ^ a2; assign z = k;
             always @(posedge clkb) begin m <= c; q <= m; end always @(posedge {clock}) k <= ~k; endmodule"
        )
    };
    // Que una XOR sirva también de reloj no la convierte en la salida de un registro.
    for clock in ["clk", "c"] {
        assert!(flow(&src(clock), "tiny256").expect("compila").timing.cdc.unsafe_crossings > 0, "{clock}");
    }
    // Un inversor compartido no estropea el sincronizador.
    let shared = "module t(input clk, input clkb, input p, output zz, output reg q); reg a, m;
        always @(posedge clk) a <= p; assign zz = ~a; always @(posedge clkb) begin m <= ~a; q <= m; end endmodule";
    let t = flow(shared, "tiny256").expect("compila").timing.cdc;
    assert_eq!((t.synchronized, t.unsafe_crossings), (1, 0));
}

fn codes(e: &FlowError) -> Vec<&str> {
    e.diagnostics.iter().filter(|d| d.is_error()).map(|d| d.code.as_str()).collect()
}

/// `n` comparaciones con constantes: con acarreo gastan bastantes más LUT4.
fn comparisons(n: usize) -> String {
    format!(
        "module t(input clk, input d, output led); reg [31:0] s; always @(posedge clk) s <= {{s[30:0], d}};
         wire [{0}:0] w; genvar i; generate for (i = 0; i < {n}; i = i + 1) begin : g
         assign w[i] = (s ^ (s << (i % 31))) < 32'h9e3779b1 - i * 32'd1234567; end endgenerate
         assign led = ^w; endmodule",
        n - 1
    )
}

#[test]
fn retries_report_the_real_error() {
    let looped = "module t(input [15:0] sw, output [7:0] led); wire [15:0] p;
        assign p = {p[3:0], sw[3:0]} * {4'd3, sw[7:4]}; assign led = p[7:0]; endmodule";
    let e = flow_pcf(looped, "edu1k", "set_io led[7:0] LEDD[7:0]", FlowOptions::default()).expect_err("pin erróneo");
    assert_eq!(codes(&e)[0], "PCF_UNKNOWN_PIN", "{e:?}");
    assert!(!codes(&e).contains(&"COMB_LOOP"));
    let real = "module t(input [7:0] a, output [15:0] p); assign p = a * p[7:0]; endmodule";
    assert_eq!(codes(&flow(real, "edu1k").expect_err("bucle")), ["COMB_LOOP"]);
}

#[test]
fn the_suggestion_tries_what_the_other_chip_would_do() {
    for n in [40, 80, 120, 200] {
        let src = comparisons(n);
        for chip in ["tiny256", "edu1k"] {
            let Err(e) = flow(&src, chip) else { continue };
            assert_eq!(codes(&e), ["RESOURCE_OVERFLOW"], "{n} en {chip}");
            let want = ["tiny256", "edu1k", "lab4k"].into_iter().find(|&d| flow(&src, d).is_ok());
            assert_eq!(e.suggested_device.map(|d| d.id), want, "{n} en {chip}");
        }
    }
}

/// Diseños en los que lo que decide es el mapeo por área, o repetir la síntesis sin DSP.
#[test]
fn the_suggestion_tries_area_and_dsp_loops() {
    let adders = "module t(input clk,input d,output led); reg [31:0] s; always @(posedge clk) s<={s[30:0],d};
        wire [10:0] w; genvar i; generate for(i=0;i<11;i=i+1) begin:g
        wire [15:0] a = s[15:0] ^ (s[31:16]>>(i%15)) ^ i; reg [15:0] r; always @(posedge clk) r <= r + ((a[3:0]==i%16) ? (a<<s[i%28 +:4]) : (r ^ a)); assign w[i]=^r;
        end endgenerate assign led=^w; endmodule";
    let alus = "module t(input clk,input d,output led); reg [63:0] s; always @(posedge clk) s<={s[62:0],d};
        wire [11:0] w; genvar i; generate for(i=0;i<12;i=i+1) begin:g
        wire [7:0] a = s[i%50 +:8]; wire [7:0] b=s[(i*7+3)%50 +:8]; reg [7:0] y; always @* case(s[(i*5+11)%60 +:3]) 0:y=a+b;1:y=a-b;2:y=a&b;3:y=a|b;4:y=a^b;5:y=a<<b[2:0];6:y=a>>b[2:0];default:y={7'd0,a<b}; endcase
        reg [7:0] r; always @(posedge clk) r<=y; assign w[i]=^r; end endgenerate assign led=^w; endmodule";
    let looped = comparisons(40).replace(
        "assign led = ^w;",
        "wire [15:0] p; assign p = {p[3:0], s[3:0]} * {4'd3, s[7:4]}; assign led = ^w ^ ^p[7:0];",
    );
    for (src, use_carry_chains) in [(adders, true), (alus, false), (&looped, true)] {
        let o = FlowOptions { use_carry_chains, ..FlowOptions::default() };
        let e = flow_pcf(src, "tiny256", "", o).expect_err("no cabe");
        assert_eq!(codes(&e), ["RESOURCE_OVERFLOW"]);
        assert_eq!(e.suggested_device.map(|d| d.id), Some("edu1k"), "{src}");
        assert!(flow_pcf(src, "edu1k", "", o).is_ok(), "{src}");
    }
}

#[test]
fn enables_and_buttons_are_not_the_board_clock() {
    let gated = |clk: &str| {
        format!(
            "module t(input clk_en, input {clk}, output reg [7:0] led);
             always @(posedge {clk}) if (clk_en) led <= led + 1; endmodule"
        )
    };
    for clk in ["clk", "osc"] {
        let (_, c) = count(&gated(clk), "", 1);
        assert!(c.pcf.contains(&format!("set_io {clk} CLK")) && c.pcf.contains("set_io clk_en SW[0]"), "{}", c.pcf);
        assert_eq!((has(&c, "CLOCK_PIN"), has(&c, "CLOCK_AUTO")), (false, clk == "osc"));
    }
    // Un `clk` que pasa por una compuerta sigue siendo el reloj de la placa aunque haya otro directo.
    for g in ["clk & en", "en ? clk : strobe"] {
        let src = format!(
            "module t(input strobe, input clk, input en, output reg [7:0] led, output reg [7:0] v); wire g = {g};
             always @(posedge g) led <= led + 1; always @(posedge strobe) v <= v + 1; endmodule"
        );
        let (_, c) = count(&src, "", 1);
        assert!(c.pcf.contains("set_io clk CLK") && has(&c, "CLOCK_PIN"), "{}", c.pcf);
    }
    // Un nombre de reloj no basta: aquí es un dato y el reloj de verdad es otro.
    for (clk, data) in
        [("osc", "clock_set"), ("MAX10_CLK1_50", "ps2_clk"), ("ck", "sclk"), ("pulso", "clk_div"), ("xtal", "clk_rst")]
    {
        for use_as in ["posedge CK) if (D", "posedge CK or posedge D) if (D"] {
            let head = use_as.replace("CK", clk).replace('D', data);
            let src = format!(
                "module t(input {data}, input {clk}, output reg [7:0] led);
                 always @({head}) led <= 0; else led <= led + 1; endmodule"
            );
            let (led, c) = count(&src, "", 20);
            assert_eq!(led, 20, "{src}\n{}", c.pcf);
        }
    }
    let button = "module t(input pulsador, output reg [7:0] led); always @(posedge pulsador) led <= led + 1; endmodule";
    let (led, c) = count(button, "", 9);
    assert!(led == 0 && c.pcf.contains("set_io pulsador BTN[0]"), "{}", c.pcf);
    // Un reloj dentro de un vector no se conecta solo, pero se avisa.
    let vector = "module t(input [1:0] c, output reg [7:0] led); always @(posedge c[0]) led <= led + 1; endmodule";
    let (_, c) = count(vector, "", 1);
    assert!(c.diagnostics.iter().any(|d| d.code == "CLOCK_PIN" && d.message.contains("'c[0]'")), "{:?}", c.diagnostics);
}

/// El primer carácter llega entero aunque se envíe antes del primer ciclo; una línea a 0 desde el encendido, no cuenta.
#[test]
fn a_combinational_loopback_echoes_from_the_first_cycle() {
    let pcf = "set_io clk CLK\nset_io rx UART_RX\nset_io tx UART_TX";
    for (tx, want) in [("rx", "hola"), ("1'b0", "")] {
        let src = format!("module v(input clk, input rx, output tx); assign tx = {tx}; endmodule");
        let c = Arc::new(flow_pcf(&src, "tiny256", pcf, FlowOptions::default()).expect("compila"));
        for n in [2, 3, 8, 100] {
            let mut w = Workbench::with_uart(c.clone(), n).expect("placa");
            w.uart_send(b"hola").expect("cola");
            w.run_burst(u64::from(n) * 45, true, &mut || true).expect("simula");
            assert_eq!((w.uart().received_text().as_str(), w.uart().framing_errors()), (want, 0), "{tx} a {n}");
        }
    }
}
