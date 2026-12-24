//! Diseños como los que entrega una clase de electrónica digital: compilan en el Edu-1K, no producen más
//! diagnósticos que los esperados y la netlist se comporta como el Verilog.

use fpga_core::bits::Bits;
use fpga_core::device::device;
use fpga_core::flow::{compile, CompileRequest, SourceKind};
use fpga_core::sim::check_equivalence;

macro_rules! design {
    ($name:literal, $codes:expr) => {
        ($name, include_str!(concat!("fixtures/alumnos/", $name, ".v")), &$codes)
    };
}

/// Nombre, fuente y códigos esperados, sin contar los que hablan del `.pcf` automático.
const DESIGNS: &[(&str, &str, &[&str])] = &[
    design!("uart_rx", []),
    design!("display_4_digitos", ["DIVISION", "XZ_VALUE"]),
    design!("regfile_reset_async", ["MEM_AS_REGS"]),
    design!("cpu8", []),
    design!("testbench_incluido", ["TESTBENCH"]),
    design!("dff_jk_tff", ["DERIVED_CLOCK", "DERIVED_CLOCK", "DERIVED_CLOCK"]),
    design!("sipo_mem_shift", ["MEM_AS_REGS"]),
    design!("ram_reset_init_rom", ["MEM_AS_REGS", "REMOVED"]),
    design!("dualport_wr", ["MEM_AS_REGS"]),
    design!("mem_raro", ["MEM_AS_REGS", "MEM_AS_REGS", "MEM_AS_REGS"]),
];

#[test]
fn class_designs_compile_quietly_and_match_their_rtl() {
    for (name, source, expected) in DESIGNS {
        let device = device("edu1k").expect("chip");
        let c = compile(CompileRequest { source, kind: SourceKind::Verilog, pcf: "", device, top: None })
            .unwrap_or_else(|e| panic!("{name}: {:#?}", e.diagnostics));
        let codes: Vec<&str> = c.diagnostics.iter().map(|d| d.code.as_str()).collect();
        let codes: Vec<&str> = codes.into_iter().filter(|c| !c.starts_with("PCF_") && *c != "RESET_LOW").collect();
        assert_eq!(codes, *expected, "{name}: {:#?}", c.diagnostics);

        let design = c.design.as_ref().expect("RTL");
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut stim = |cycle: u64, port: &str, width: u32| {
            let bits = (0..width).map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state >> 20 & 1 == 1
            });
            let value = Bits::from_bits_lsb(&bits.collect::<Vec<_>>());
            let port = port.to_lowercase();
            if !(port.contains("rst") || port.contains("reset") || port.contains("clr")) {
                return value;
            }
            // El reset, activo al principio y luego rara vez.
            let on = cycle < 3 || value.bit(0) && cycle % 61 == 0;
            Bits::from_u64(width, (on != port.ends_with('n')) as u64)
        };
        let r = check_equivalence(design, &c.netlist, 600, &mut stim).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(r.comparisons > 0, "{name}");
    }
}
