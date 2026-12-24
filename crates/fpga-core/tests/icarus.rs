//! Regresión frente a Icarus Verilog: las salidas de `fixtures/icarus.v` simuladas en `BehavioralSim` y
//! en `GateSim` (ambos objetivos de mapeo) deben dar la misma huella que dio Icarus 12.0.
//!
//! La huella es el FNV-1a de las salidas en binario, un renglón por paso con los puertos separados por
//! espacios. No hace falta Icarus para ejecutar la prueba; para añadir un caso se reproduce [`stimulus`]
//! en un banco de pruebas y se calcula la huella de lo que imprime `$display("%b ...")`.

use fpga_core::bits::Bits;
use fpga_core::design::Design;
use fpga_core::netlist::{Netlist, PortDir};
use fpga_core::sim::{BehavioralSim, GateSim, Simulator};
use fpga_core::synth;
use fpga_core::techmap::Goal;
use fpga_core::verilog::compile_verilog;
use std::sync::Arc;

const STEPS: usize = 600;

const GOLDEN: &[(&str, u64)] = &[
    ("uart_tx", 0xf4a4_7ea2_763a_d0d6),
    ("fifo", 0x900d_6408_5370_8091),
    ("fifo_reg", 0x68c3_f504_f0a5_60bb),
    ("semaforo", 0x58f5_5ced_27ed_a453),
    ("barrel", 0x370d_d951_fc0f_a5d9),
    ("prio", 0xbac1_8cb2_ef52_2720),
    ("crc16", 0xc849_a070_d891_d43e),
    ("spi", 0x6704_5422_00d6_cb57),
    ("dabble", 0x840f_de46_a981_4bc1),
    ("alu12", 0xa7b6_176e_0ded_f62a),
    ("divider", 0x962c_b275_0649_a629),
    ("multipliers", 0x617e_3e41_e1a0_df37),
    ("regfile", 0x59c4_cabe_6a12_508f),
    ("beram", 0x0c4e_e33a_af73_b9e4),
    ("roms", 0xb968_cd63_c057_573e),
    ("gray", 0xc2d1_a2d9_2667_2a26),
    ("hamming", 0xd98a_9dd3_d0fa_720f),
    ("clocks", 0xbe10_ae9f_ef84_f8b6),
    ("latches", 0x3ef5_114a_670a_ca75),
    ("dynsel", 0xed9b_b19e_3ed6_cd1a),
    ("minicpu", 0x3d1f_1787_562c_677f),
    ("sort4", 0x3ba0_a61f_1241_13cf),
    ("sat", 0x82a4_5977_7965_ed3d),
    ("popc16", 0x4d83_9892_942b_b0e2),
    ("fir", 0xb159_64e2_2ab2_00b3),
    ("widemem", 0x0a24_108e_7d48_f4d6),
    ("afifo", 0x1554_f988_d015_27ac),
    ("onehot", 0x0d7d_a5cb_830a_ec89),
    ("pwm", 0x2500_a0d2_5b02_adba),
    ("cordic", 0xe106_1da5_0c1f_aa44),
    ("shifters", 0x35f5_59b7_d231_8f3f),
    ("mux7", 0xa545_db66_0226_f5c2),
    ("blocking", 0x55c0_3d27_c382_caf4),
    ("vga", 0x0086_3f41_3afe_a4f1),
    ("ramens", 0x47c4_cc6d_8f1c_8ab8),
    ("dupregs", 0x1b9f_5f09_db47_17f2),
    ("puertos", 0x4a54_8a45_2247_93f5),
    ("casos", 0xfaa1_4526_a404_e55b),
    ("parcial", 0xc7dd_71f9_8b9d_f89b),
    ("gcd", 0xb240_9f92_c36b_9c0f),
    ("sdiv", 0x402a_4714_0cf6_89de),
    ("regs4r", 0xb0b2_fb7b_459c_b3c2),
    ("be512", 0x892d_42a9_4b54_c8af),
    ("regmem", 0x769b_f613_efb2_c02d),
    ("memsigno", 0x6225_e7ed_f727_717a),
    ("latch2", 0x4951_a5a5_aa1c_5171),
    ("conexiones", 0x1ff1_f0bb_1a71_08fb),
    ("funcs", 0x40aa_0b19_ff4e_2a1b),
    ("membloq", 0xa883_a40b_67df_e92a),
    ("mediana", 0xc428_8f63_010a_7db5),
    ("adelanto", 0xc615_06d5_e122_e439),
    ("azar0", 0x91f8_2ae7_362a_a47a),
    ("azar1", 0xf38b_0ce7_61e8_9d9f),
    ("azar2", 0x0e7e_451d_7225_4285),
    ("azar3", 0x578d_9809_dedd_0ce3),
    ("azar4", 0x8e8e_eeb2_6cf9_3308),
    ("azar5", 0xc9c6_e899_b02c_7270),
    ("azar6", 0xad1d_0f43_d21c_dcec),
    ("azar7", 0xf6cc_b339_5bbe_7109),
    ("azar8", 0x64d9_d3c3_156f_2a16),
    ("azar9", 0xbf3c_40f2_c026_5425),
    ("azar10", 0xf628_57e7_30ae_cba5),
    ("azar11", 0x0e8c_29c5_f9ae_2b1f),
    ("azar12", 0x3891_94bf_245a_1566),
    ("azar13", 0x2acf_6fe3_fe24_c5ac),
];

/// Valores de las entradas en cada paso. En el paso `3n` cambian los datos y los resets; en los otros
/// dos conmutan los relojes, los secundarios al azar.
fn stimulus(inputs: &[(&str, u32)]) -> Vec<Vec<Bits>> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x >> 11
    };
    let mut now: Vec<Bits> = inputs.iter().map(|p| Bits::zero(p.1)).collect();
    let mut steps = Vec::new();
    for t in 0..STEPS {
        for (&(name, width), v) in inputs.iter().zip(&mut now) {
            let data = t % 3 == 0;
            if width == 1 && matches!(name, "clk" | "wc" | "rc") {
                if !data && (name == "clk" || rnd() % 2 == 1) {
                    *v = v.not();
                }
            } else if name.starts_with("rst") || name == "r1" {
                let on = t > 0 && data && rnd() % 12 == 0;
                if data {
                    *v = Bits::from_bool(on != name.ends_with("_n"));
                }
            } else if data {
                for lsb in (0..width).step_by(32) {
                    let n = (width - lsb).min(32);
                    v.write_slice(lsb, &Bits::from_u64(32, rnd() & 0xFFFF_FFFF).resize(n, false));
                }
            }
        }
        steps.push(now.clone());
    }
    steps
}

/// Huella de las salidas. Los relojes se manejan como entradas normales.
fn fingerprint(sim: &mut dyn Simulator, design: &Design) -> u64 {
    let ports = |dir| {
        let of = design.ports.iter().filter(move |p| p.dir == dir);
        of.map(|p| (p.name.as_str(), design.signals[p.signal].width)).collect::<Vec<_>>()
    };
    let (inputs, outputs) = (ports(PortDir::Input), ports(PortDir::Output));
    let mut lines = Vec::new();
    for (t, step) in stimulus(&inputs).iter().enumerate() {
        for (p, v) in inputs.iter().zip(step) {
            assert!(sim.set_input(p.0, v));
        }
        if t == 0 {
            // Encendido con las entradas ya en su valor: no hay flancos.
            sim.reset();
        }
        sim.settle().expect("se estabiliza");
        let bin = |p: &(&str, u32)| {
            let v = sim.output(p.0).expect("salida");
            (0..p.1).rev().map(|i| if v.bit(i) { '1' } else { '0' }).collect::<String>()
        };
        lines.push(outputs.iter().map(bin).collect::<Vec<_>>().join(" "));
    }
    let bytes = lines.join("\n").into_bytes();
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

fn check_probes(design: &Design, netlist: &Arc<Netlist>, name: &str) {
    let mut rtl = BehavioralSim::new(design, None).expect("rtl");
    let mut gate = GateSim::new(netlist.clone(), Some(rtl.clock_ports())).expect("netlist");
    for cycle in 0..40u64 {
        for sim in [&mut rtl as &mut dyn Simulator, &mut gate] {
            for (i, p) in design.ports.iter().enumerate().filter(|(_, p)| p.dir == PortDir::Input) {
                let v = (cycle + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15 >> i) >> 7;
                sim.set_input(&p.name, &Bits::from_u64(64, v));
            }
            sim.step().expect("ciclo");
        }
        for (i, s) in netlist.signals.iter().enumerate() {
            // Las palabras de una memoria hecha con biestables son señales `memoria[palabra]` de la netlist.
            let word = || {
                let (memory, index) = s.name.strip_suffix(']')?.rsplit_once('[')?;
                let words = rtl.read_memory(memory)?;
                Some(Bits::from_u64(s.bits.len() as u32, *words.get(index.parse::<usize>().ok()?)?))
            };
            let want = rtl.signal(&s.name).or_else(word);
            assert_eq!(gate.signal(i), want, "{name}: sonda '{}' en el ciclo {cycle}", s.name);
        }
    }
}

#[test]
fn matches_icarus_verilog() {
    let src = include_str!("fixtures/icarus.v");
    let mut wrong = Vec::new();
    for &(top, golden) in GOLDEN {
        let (design, _) = compile_verilog(src, Some(top)).unwrap_or_else(|e| panic!("{top}: {e:#?}"));
        let mut rtl = BehavioralSim::new(&design, Some(&[])).expect("rtl");
        if fingerprint(&mut rtl, &design) != golden {
            wrong.push(format!("{top}: BehavioralSim"));
        }
        for goal in [Goal::Speed, Goal::Area] {
            let out = synth::synthesize(&design, goal).unwrap_or_else(|e| panic!("{top}: {e:#?}"));
            let netlist = Arc::new(out.netlist);
            let mut gate = GateSim::new(netlist.clone(), Some(&[])).expect("netlist");
            if fingerprint(&mut gate, &design) != golden {
                wrong.push(format!("{top}: GateSim {goal:?}"));
            }
            check_probes(&design, &netlist, top);
        }
    }
    assert!(wrong.is_empty(), "no coincide con Icarus: {wrong:#?}");
}
