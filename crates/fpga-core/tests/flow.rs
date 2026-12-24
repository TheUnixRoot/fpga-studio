//! Flujo completo sobre los tres chips.

use fpga_core::device::{device, devices, Device};
use fpga_core::error::Severity;
use fpga_core::examples::{example, examples};
use fpga_core::flow::{compile, CompileRequest, Compiled, FlowError, SourceKind};
use fpga_core::workbench::Workbench;
use std::sync::Arc;

fn dev(id: &str) -> &'static Device {
    device(id).expect("chip")
}

fn run(source: &str, pcf: &str, id: &str) -> Result<Compiled, FlowError> {
    compile(CompileRequest { source, kind: SourceKind::detect(source), pcf, device: dev(id), top: None })
}

#[test]
fn examples_fit_where_documented() {
    for e in &examples()[..6] {
        for d in devices() {
            let r = run(e.verilog, e.pcf, d.id);
            let cpu = e.isa.is_some();
            match r {
                Ok(c) => {
                    assert!(!(cpu && d.id == "tiny256"), "{} no debería caber en {}", e.id, d.id);
                    assert!(c.netlist.luts.len() < 650, "{}: {} LUT4", e.id, c.netlist.luts.len());
                    assert!(c.timing.fmax_mhz.is_some(), "{}", e.id);
                    assert_eq!(c.softcore.as_ref().map(|s| s.isa), e.isa, "{}", e.id);
                    let noise: Vec<_> = c.diagnostics.iter().filter(|d| d.severity != Severity::Info).collect();
                    assert!(noise.is_empty(), "{}: {noise:?}", e.id);
                }
                Err(err) => {
                    assert!(cpu && d.id == "tiny256", "{} en {}: {:?}", e.id, d.id, err.diagnostics);
                    assert!(err.diagnostics.iter().any(|d| d.code == "RESOURCE_OVERFLOW"));
                    let u = err.utilization.expect("uso de recursos");
                    assert!(u.iter().any(|r| r.kind == "LUT4" && r.overflow), "{}: {u:?}", e.id);
                    assert!(u.iter().any(|r| r.kind == "BRAM" && r.overflow), "{}: {u:?}", e.id);
                }
            }
        }
    }
}

/// Los ejemplos 07-09 caben desde el chip recomendado en adelante, sin avisos y con todos los pines asignados.
#[test]
fn v2_examples_fit_from_the_recommended_device() {
    for e in &examples()[6..] {
        let first = devices().iter().position(|d| d.id == e.recommended_device).expect("chip");
        for (i, d) in devices().iter().enumerate() {
            match run(e.verilog, e.pcf, d.id) {
                Ok(c) => {
                    assert!(i >= first, "{} no debería caber en {}", e.id, d.id);
                    assert_eq!(c.pins.pins.len(), c.netlist.ports.iter().map(|p| p.nets.len()).sum::<usize>());
                    let noise: Vec<_> = c.diagnostics.iter().filter(|d| d.severity != Severity::Info).collect();
                    assert!(noise.is_empty(), "{}: {noise:?}", e.id);
                }
                Err(err) => assert!(i < first, "{} en {}: {:?}", e.id, d.id, err.diagnostics),
            }
        }
    }
}

#[test]
fn pipelining_doubles_fmax() {
    let e = example("03_pipeline_timing").expect("ejemplo");
    let on = e.verilog.replace("localparam PIPELINED = 0;", "localparam PIPELINED = 1;");
    let fmax = |src: &str| run(src, e.pcf, "tiny256").expect("compila").timing.fmax_mhz.expect("Fmax");
    let (slow, fast) = (fmax(e.verilog), fmax(&on));
    assert!(fast >= 2.0 * slow, "{slow:.1} MHz → {fast:.1} MHz");
}

#[test]
fn workbench_runs_the_board() {
    let e = example("01_alu_8bit").expect("ejemplo");
    let mut w = Workbench::new(Arc::new(run(e.verilog, e.pcf, "tiny256").expect("compila"))).expect("banco");
    w.set_inputs(Some(0x1234), Some(0), None).expect("mandos");
    assert_eq!(w.board().seg_value & 0xFF, 0x12 + 0x34);
    let vcd = w.vcd();
    assert!(vcd.contains("$enddefinitions") && vcd.contains("$timescale"));
}

#[test]
fn yosys_netlist_goes_through_the_whole_flow() {
    let json = include_str!("fixtures/yosys/counter.ice40.json");
    let c = run(json, "", "tiny256").unwrap_or_else(|e| panic!("{:?}", e.diagnostics));
    assert!(c.design.is_none() && !c.netlist.dffs.is_empty());
    let mut w = Workbench::new(Arc::new(c)).expect("banco");
    w.step(20, &mut || true).expect("ciclos");
}
