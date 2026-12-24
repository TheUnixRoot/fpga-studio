//! Evaluador: suites incluidas, puntuación, restricciones y suites malformadas.

use fpga_core::device::device;
use fpga_core::examples::example;
use fpga_core::flow::{FlowError, FlowOptions, SourceKind};
use fpga_core::grader::{grade, preset, presets, GradeReport, GradeRequest, Suite, MAX_CYCLES};

fn request<'a>(source: &'a str, pcf: &'a str) -> GradeRequest<'a> {
    let options = FlowOptions::default();
    GradeRequest { source, kind: SourceKind::Verilog, pcf, device: None, top: None, options }
}

fn try_run(source: &str, suite: &str) -> Result<GradeReport, FlowError> {
    let suite = Suite::parse(suite).unwrap_or_else(|e| panic!("{e}\n{suite}"));
    grade(&request(source, ""), &suite, &mut || true)
}

fn run(source: &str, suite: &str) -> GradeReport {
    try_run(source, suite).unwrap_or_else(|e| panic!("{:#?}", e.diagnostics))
}

const COUNTER: &str = "module c(input clk, input rst, input [15:0] sw, output reg [15:0] led, output [15:0] seg_val);
    always @(posedge clk) if (rst) led <= 0; else led <= led + sw;
    assign seg_val = ~led; endmodule";

#[test]
fn every_preset_is_passed_by_its_example() {
    assert_eq!(presets().len(), 4);
    for p in presets() {
        let e = example(p.example).expect("ejemplo");
        for pcf in ["", e.pcf] {
            for use_all in [true, false] {
                let suite = Suite::parse(p.json).unwrap_or_else(|e| panic!("{}: {e}", p.id));
                let options = if use_all { FlowOptions::default() } else { FlowOptions::LUT_ONLY };
                let req = GradeRequest { options, ..request(e.verilog, pcf) };
                let r = grade(&req, &suite, &mut || true).unwrap_or_else(|e| panic!("{}: {:#?}", p.id, e.diagnostics));
                assert!(r.approved && r.failed == 0 && r.score == r.max_score, "{}: {r:#?}", p.id);
                assert!(r.max_score >= 10 && r.constraints.len() >= 5);
            }
        }
        assert_eq!(preset(p.example).map(|q| q.id), Some(p.id));
    }
    assert!(preset("no").is_none());
}

/// Cada fallo sembrado en un ejemplo cuesta puntos, pero solo los de las pruebas que lo ejercitan.
#[test]
fn seeded_bugs_lose_only_their_points() {
    let bugs = [
        ("alu", "OP_OR:   y = a | b;", "OP_OR:   y = a + b;"),
        ("alu", "acarreo    = aritmetica && suma[9]", "acarreo    = suma[9]"),
        ("traffic", "(cuenta > T_CORTE)", "(cuenta > 8'd5)"),
        ("traffic", "T_ROJO   = 8'd6", "T_ROJO   = 8'd7"),
        ("uart", "rx_dato <= \"z\"", "rx_dato < \"z\""),
        ("rv32i", "OP_LUI  = 7'b0110111", "OP_LUI  = 7'b0010111"),
    ];
    for (id, from, to) in bugs {
        let p = preset(id).expect("suite");
        let good = example(p.example).expect("ejemplo").verilog;
        assert!(good.contains(from), "{id}: {from}");
        let r = run(&good.replace(from, to), p.json);
        assert!(!r.approved && r.failed > 0 && r.score < r.max_score && r.score > 0, "{to}: {r:#?}");
        assert_eq!(r.score, r.tests.iter().filter(|t| t.ok).map(|t| t.points).sum::<u64>());
        assert!(r.constraints.iter().all(|c| c.ok));
    }
}

#[test]
fn failed_checks_say_what_where_and_when() {
    let r = run(
        COUNTER,
        r#"{ "name": "Contador", "tests": [
            { "name": "bien", "points": 3, "steps": [
                { "reset": true, "expect_led": 0 },
                { "sw": "0b11", "cycles": 5, "expect_led": 15, "expect_seg": "0xFFF0" },
                { "sw": 0, "cycles": 100, "expect_led": "0xAB0F", "expect_led_mask": "0x00FF" }
            ] },
            { "name": "mal", "points": 7, "steps": [
                { "reset": 4 },
                { "sw": 1, "cycles": 10, "expect_led": 11, "expect_seg": 0 }
            ] },
            { "name": "sin pasos", "sw": 2, "cycles": 2, "expect_led": 4 }
        ] }"#,
    );
    assert_eq!((r.score, r.max_score, r.passed, r.failed, r.approved), (4, 11, 2, 1, false));
    let bad = &r.tests[1];
    assert_eq!((bad.earned, bad.cycles, bad.checks.len()), (0, 14, 2));
    let c = &bad.checks[0];
    assert_eq!((c.kind, c.step, c.cycle, c.ok), ("expect_led", 2, 14, false));
    assert_eq!((c.expected.as_str(), c.got.as_str()), ("0x000B", "0x000A"));
    assert_eq!((bad.checks[1].expected.as_str(), bad.checks[1].got.as_str()), ("0000", "FFF5"));
}

#[test]
fn constraints_are_measured_on_the_real_implementation() {
    let suite = r#"{ "device": "tiny256", "max_lut4": 5, "max_dff": 16, "max_bram": 0, "max_dsp": 0,
                     "min_fmax_mhz": 900, "forbid_latches": true }"#;
    let latch = "module c(input clk, input [15:0] sw, output reg [11:0] led, output reg [3:0] q);
        always @(posedge clk) led <= led + sw;
        always @* if (sw[0]) q = sw[7:4]; endmodule";
    let r = run(latch, suite);
    let failed: Vec<_> = r.constraints.iter().filter(|c| !c.ok).map(|c| c.kind).collect();
    assert_eq!(failed, ["max_lut4", "forbid_latches", "min_fmax_mhz"]);
    assert_eq!((r.latches, r.max_score, r.approved), (4, 0, false));

    // Evaluar en otro chip que el pedido incumple la suite.
    let suite = Suite::parse(suite).expect("suite");
    let req = GradeRequest { device: device("edu1k"), ..request(COUNTER, "") };
    let r = grade(&req, &suite, &mut || true).expect("cabe");
    assert!(r.constraints[0].kind == "device" && !r.constraints[0].ok);
}

#[test]
fn designs_that_do_not_build_return_their_diagnostics() {
    let suite = r#"{ "device": "tiny256", "max_lut4": 5 }"#;
    assert!(try_run("module m(", suite).is_err_and(|e| e.utilization.is_none()));
    let cpu = example("10_mini_rv32i").expect("ejemplo").verilog;
    assert!(try_run(cpu, suite).is_err_and(|e| e.utilization.is_some()));
}

/// Un diseño sin el periférico o la memoria que pide la prueba la suspende, sin más consecuencias.
#[test]
fn missing_peripherals_fail_the_test_only() {
    let r = run(
        COUNTER,
        r##"{ "tests": [
            { "uart_rx_text": "a", "expect_led": 0 },
            { "expect_uart_tx_contains": "x" },
            { "expect_vga_pixel": { "x": 1, "y": 2, "rgb": "#000" } },
            { "bram_program": "nop", "expect_led": 0 },
            { "bram_program": "nop", "isa": "mips", "expect_led": 0 },
            { "expect_led": 0 }
        ] }"##,
    );
    assert_eq!((r.passed, r.failed), (1, 5));
    let errors: Vec<_> = r.tests.iter().map(|t| t.error.as_deref().unwrap_or("")).collect();
    assert!(errors[0].contains("Paso 1") && errors[3].contains("isa") && errors[4].contains("imem"), "{errors:?}");
    assert_eq!(r.tests[2].checks[0].got, "pantalla sin usar");
    // Un programa con errores también se explica.
    let cpu = example("10_mini_rv32i").expect("ejemplo").verilog;
    let r = run(cpu, r#"{ "tests": [ { "bram_program": ["nop", "mul x1, x2, x3"], "expect_led": 0 } ] }"#);
    assert!(r.tests[0].error.as_deref().is_some_and(|e| e.contains("línea 2")), "{:?}", r.tests[0]);
}

#[test]
fn multiplexed_displays_are_read_digit_by_digit() {
    // Muestra «12A» y deja apagado el primer dígito.
    let src = "module d(input clk, output reg [3:0] an, output reg [6:0] seg);
        reg [1:0] n; initial n = 0;
        always @(posedge clk) begin
            n <= n + 1; an <= ~(4'b0001 << n);
            case (n) 0: seg <= ~7'h77; 1: seg <= ~7'h5B; 2: seg <= ~7'h06; default: seg <= 7'h7F; endcase
        end endmodule";
    let r = run(src, r#"{ "tests": [ { "cycles": 20, "expect_seg": "0x012A" } ] }"#);
    assert_eq!(r.tests[0].checks[0].got, "_12A");
}

#[test]
fn an_exhausted_budget_stops_the_suite() {
    let suite = format!(r#"{{ "tests": [ {{ "cycles": {MAX_CYCLES}, "expect_led": 0 }} ] }}"#);
    let suite = Suite::parse(&suite).expect("justo en el límite");
    let mut calls = 0;
    let r = grade(&request(COUNTER, ""), &suite, &mut || {
        calls += 1;
        calls < 100
    });
    let r = r.expect("compila");
    assert!(!r.approved && r.tests[0].cycles < 10_000);
    assert!(r.tests[0].error.as_deref().is_some_and(|e| e.contains("tiempo")));
}

#[test]
fn malformed_suites_are_explained() {
    let one = |t: &str| format!(r#"{{ "tests": [ {t} ] }}"#);
    let deep = "[".repeat(100_000);
    let cases: Vec<(String, &str)> = vec![
        ("".into(), "línea 1"),
        ("{ \"name\": \"x\",\n }".into(), "línea 2"),
        (deep, "JSON no válido"),
        ("[]".into(), "objeto"),
        ("{}".into(), "ni pruebas"),
        (r#"{ "tests": 3 }"#.into(), "'tests'"),
        (r#"{ "max_luts": 3, "tests": [] }"#.into(), "campo desconocido 'max_luts'"),
        (r#"{ "max_lut4": -3 }"#.into(), "'max_lut4'"),
        (r#"{ "min_fmax_mhz": 0 }"#.into(), "'min_fmax_mhz'"),
        (r#"{ "device": "ice40" }"#.into(), "'device'"),
        (r#"{ "uart_cycles_per_bit": 1, "max_lut4": 1 }"#.into(), "'uart_cycles_per_bit'"),
        (r#"{ "forbid_latches": 1 }"#.into(), "'forbid_latches'"),
        (one("7"), "prueba 1"),
        (one(r#"{ "cycles": 5 }"#), "no comprueba nada"),
        (one(r#"{ "cycles": 10000000, "expect_led": 1 }"#), "'cycles'"),
        (one(r#"{ "cycles": 1e9, "expect_led": 1 }"#), "'cycles'"),
        (one(r#"{ "cycles": -1, "expect_led": 1 }"#), "'cycles'"),
        (one(r#"{ "cycles": 1.5, "expect_led": 1 }"#), "'cycles'"),
        (one(r#"{ "points": 100000, "expect_led": 1 }"#), "'points'"),
        (one(r#"{ "expect_led": 70000 }"#), "'expect_led'"),
        (one(r#"{ "expect_led": "0xZZ" }"#), "'expect_led'"),
        (one(r#"{ "expect_led_mask": 1 }"#), "'expect_led_mask'"),
        (one(r#"{ "btn": 32, "expect_led": 1 }"#), "'btn'"),
        (one(r##"{ "expect_vga_pixel": { "x": 999, "y": 0, "rgb": "#FFF" } }"##), "'x'"),
        (one(r##"{ "expect_vga_pixel": { "x": 9, "rgb": "#FFF" } }"##), "falta 'y'"),
        (one(r##"{ "expect_vga_pixel": { "x": 9, "y": 1, "rgb": "#FFFFFF" } }"##), "'rgb'"),
        (one(r#"{ "isa": "mips", "expect_led": 1 }"#), "bram_program"),
        (one(r#"{ "bram_program": "nop", "isa": "x86", "expect_led": 1 }"#), "'isa'"),
        (one(r#"{ "bram_program": [1], "expect_led": 1 }"#), "'bram_program'"),
        (one(r#"{ "steps": [ { "leds": 1 } ], "expect_led": 1 }"#), "paso 1: campo desconocido 'leds'"),
        (format!(r#"{{ "tests": [{}] }}"#, [r#"{"cycles":1999999,"expect_led":0}"#; 2].join(",")), "ciclos en total"),
        (format!(r#"{{ "tests": [{}] }}"#, [r#"{"expect_led":0}"#; 201].join(",")), "201 pruebas"),
        (format!(r#"{{ "name": "{}" }}"#, "x".repeat(600_000)), "máximo"),
    ];
    for (text, expected) in cases {
        let e = Suite::parse(&text).expect_err(&text.chars().take(200).collect::<String>());
        assert!(e.contains(expected), "{e:?} debería contener {expected:?}");
    }
}

/// Una CPU con los interruptores sincronizados es correcta y aprueba; una que ignora el reset, no.
#[test]
fn rv32i_suite_accepts_synchronised_switches() {
    let good = example("10_mini_rv32i").expect("ejemplo").verilog;
    let suite = preset("rv32i").expect("suite").json;
    let sync = good.replacen("{16'b0, sw}", "{16'b0, sw_s}", 1).replacen(
        ");",
        "); reg [15:0] sw_m, sw_s; always @(posedge clk) begin sw_m <= sw; sw_s <= sw_m; end",
        1,
    );
    assert!(sync.contains("sw_s <= sw_m") && sync.contains("{16'b0, sw_s}"));
    let r = run(&sync, suite);
    assert!(r.approved && r.failed == 0, "{r:#?}");
    let stuck = good.replace("if (rst)", "if (1'b0)");
    assert_ne!(stuck, good);
    let r = run(&stuck, suite);
    assert!(!r.approved && r.failed == 1, "{r:#?}");
}
