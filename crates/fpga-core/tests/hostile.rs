//! Entradas hostiles o de otros sistemas: el trabajo, la memoria y los mensajes deben seguir acotados.

use fpga_core::device::device;
use fpga_core::error::Severity;
use fpga_core::examples::examples;
use fpga_core::flow::{compile, CompileRequest, Compiled, FlowError, SourceKind};
use fpga_core::softcore_asm::{assemble, parse_hex, Isa};
use fpga_core::workbench::Workbench;
use fpga_core::{board, techmap, verilog};
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn build(source: &str, pcf: &str, chip: &str) -> Result<Compiled, FlowError> {
    let device = device(chip).expect("chip");
    compile(CompileRequest { source, kind: SourceKind::detect(source), pcf, device, top: None })
}

/// Códigos de error de un diseño que debe rechazarse.
fn rejected(source: &str) -> Vec<String> {
    let all = build(source, "", "lab4k").expect_err("debía rechazarse").diagnostics;
    all.into_iter().filter(|d| d.severity == Severity::Error).map(|d| d.code).collect()
}

/// Los límites de tiempo dejan un margen de varias veces sobre lo medido; sin las cotas se superan con holgura.
fn within(limit: u64, f: impl FnOnce()) {
    let start = Instant::now();
    f();
    assert!(start.elapsed() < Duration::from_secs(limit), "ha tardado {:?}", start.elapsed());
}

/// `n` cables de un bit con nombre, todos distintos.
fn many_signals(n: usize) -> String {
    format!(
        "module t(input clk, input [15:0] sw, output [15:0] led);
           genvar i; generate for (i = 0; i < {n}; i = i + 1) begin : g wire w = sw[i % 16]; end endgenerate
           reg [15:0] r; always @(posedge clk) r <= r + sw; assign led = r;
         endmodule"
    )
}

/// El mapeo por área recorría todo el cono de cada nodo: cuadrático en una cadena (minutos).
#[test]
fn long_chains_map_in_linear_time() {
    let v = "module t(input clk, input d, output reg y);
        reg [1022:0] r; reg t; integer i; always @(posedge clk) r <= {r, d};
        always @(posedge clk) begin
          t = d; for (i = 0; i < 20000; i = i + 1) t = t ^ (r[i % 1023] & r[(i * 7 + 3) % 1021]);
          y <= t;
        end endmodule";
    within(12, || assert_eq!(rejected(v), ["RESOURCE_OVERFLOW"]));
}

/// Cada memoria convertida en registros descubre otra: hasta nueve síntesis que comparten presupuesto.
/// Con uno propio cada una, un diseño de 2 KB ocupaba la CPU más de medio minuto.
#[test]
fn memory_to_register_passes_share_the_work_budget() {
    let design = |busy: u32| {
        format!(
            "module t(input clk, input [15:0] sw, output reg [15:0] led);
               reg [3:0] a [0:15]; reg [3:0] b [0:15]; reg [3:0] q; reg [15:0] n; reg [1023:0] x, y; integer i;
               always @(posedge clk) begin n <= n + 1; a[sw[3:0]] <= sw; a[n[3:0]] <= n; end
               always @(posedge clk) begin
                 q = a[sw[7:4]];
                 if ((q[0] ^ q[1]) & q[2]) b[sw[3:0]] <= sw;
                 if (((q[0] & q[1]) | (~q[0] & ~q[1])) & ~q[3]) b[n[3:0]] <= n;
               end
               always @(posedge clk) begin
                 x = {{y[1007:0], sw}}; for (i = 0; i < {busy}; i = i + 1) x = x;
                 y <= x; led <= b[sw[11:8]] ^ y[1023:1008];
               end
             endmodule"
        )
    };
    let notes = build(&design(100), "", "lab4k").expect("cabe").diagnostics;
    assert_eq!(notes.iter().filter(|d| d.code == "MEM_AS_REGS").count(), 2);
    // Dos tercios del presupuesto en cada pasada.
    within(10, || assert_eq!(rejected(&design(15_000)), ["TOO_LARGE"]));
}

/// Un divisor de 1024 bits entre constantes costaba milisegundos por operación.
#[test]
fn wide_constant_divisions_are_fast() {
    let v = "module t(output [15:0] led);
        function [1023:0] f(input integer n); integer i; begin
          f = {1024{1'b1}}; for (i = 0; i < n; i = i + 1) f = ~(f / 1024'd3);
        end endfunction
        localparam [1023:0] K = f(1000000); assign led = K;
        endmodule";
    within(8, || assert_eq!(rejected(v), ["LIMIT"]));
}

#[test]
fn thousands_of_signals_keep_the_trace_small() {
    let c = build(&many_signals(6000), "", "lab4k").expect("cabe de sobra");
    assert_eq!(c.netlist.signals.len(), techmap::MAX_SIGNALS);
    assert!(c.netlist.hidden_signals > 1900, "{}", c.netlist.hidden_signals);
    assert!(c.diagnostics.iter().any(|d| d.code == "SIGNALS_HIDDEN"));
    let mut w = Workbench::new(Arc::new(c)).expect("simulable");
    assert!(w.trace().max_bytes() < 4 << 20, "{}", w.trace().max_bytes());
    for i in 0..1500u32 {
        w.set_inputs(Some(if i % 2 == 0 { 0xffff } else { 0 }), None, None).expect("entradas");
        w.step(1, &mut || true).expect("paso");
    }
    assert!(w.vcd().len() < 32 << 20, "{}", w.vcd().len());
}

/// El corte por tiempo se consulta en cada ciclo, y siempre se avanza al menos uno.
#[test]
fn step_can_be_interrupted_after_every_cycle() {
    let mut w = Workbench::new(Arc::new(build(&many_signals(1), "", "tiny256").expect("válido"))).expect("simulable");
    assert_eq!(w.step(1000, &mut || false).expect("paso"), 1);
    let mut left = 5;
    let mut go = || {
        left -= 1;
        left > 0
    };
    assert_eq!(w.step(1000, &mut go).expect("paso"), 5);
}

#[test]
fn hierarchical_names_are_bounded() {
    let long = "n".repeat(200);
    let mut v = String::from("module m0(input a, output o); assign o = ~a; endmodule\n");
    for k in 1..8 {
        let _ = writeln!(v, "module m{k}(input a, output o); m{} {long}(.a(a), .o(o)); endmodule", k - 1);
    }
    assert_eq!(rejected(&v), ["LIMIT"]);
}

#[test]
fn thousands_of_labels_on_one_line() {
    let src: String = (0..38_000).map(|i| format!("a{i:x}:")).collect();
    within(5, || assert_eq!(assemble(Isa::Arm, &src, 64).expect("solo etiquetas").labels.len(), 38_000));
    let errors = assemble(Isa::Mips, &"a:".repeat(100_000), 64).expect_err("repetidas");
    assert!(errors.len() <= 60, "{}", errors.len());
}

#[test]
fn windows_files_give_the_same_result_and_columns() {
    for e in examples() {
        let crlf = |s: &str| format!("\u{feff}{}", s.replace('\n', "\r\n"));
        let [a, b] = [(e.verilog.to_string(), e.pcf.to_string()), (crlf(e.verilog), crlf(e.pcf))]
            .map(|(v, pcf)| build(&v, &pcf, "lab4k").unwrap_or_else(|x| panic!("{}: {:?}", e.id, x.diagnostics)));
        assert_eq!(a.netlist, b.netlist, "{}", e.id);
        assert_eq!(a.pins, b.pins, "{}", e.id);
    }
    let at = |d: &[fpga_core::error::Diagnostic]| (d[0].line, d[0].col);
    let v = verilog::compile_verilog("\u{feff}module 3;\r\nendmodule", None).expect_err("nombre");
    assert_eq!(at(&v), (Some(1), Some(8)));
    let pcf = board::parse_pcf("\u{feff}set_io a[ LED[0]\r\n").expect_err("índice");
    assert_eq!(at(&pcf), (Some(1), Some(8)));
    let asm = assemble(Isa::Mips, "\u{feff}add $t0, $q, $t1\r\n", 8).expect_err("registro");
    assert_eq!(at(&asm), (Some(1), Some(10)));
    let hex = parse_hex("\u{feff}00000013\r\n  xyz\r\n", 8).expect_err("hexadecimal");
    assert_eq!(at(&hex), (Some(2), Some(3)));
}

#[test]
fn accented_identifiers_are_explained_once() {
    let e = verilog::compile_verilog("module año(input a); // señal\nendmodule", None).expect_err("eñe");
    assert_eq!((e[0].line, e[0].col), (Some(1), Some(9)));
    assert!(e[0].message.contains("eñe"), "{}", e[0]);
    assert_eq!(e.iter().filter(|d| d.message.contains("inesperado")).count(), 1);
}

/// La semilla de los `HashMap` cambia en cada uno: su orden no debe llegar al resultado.
#[test]
fn compilation_is_deterministic() {
    for e in examples() {
        let run = || {
            let c = build(e.verilog, e.pcf, "lab4k").unwrap_or_else(|x| panic!("{}: {:?}", e.id, x.diagnostics));
            format!("{:?}{:?}{:?}{:?}{:?}", c.netlist, c.pnr, c.timing, c.stats, c.diagnostics)
        };
        assert!(run() == run(), "{} no es determinista", e.id);
    }
}
