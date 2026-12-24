//! Diseños de ejemplo (Verilog + `.pcf`) y programas para los *soft-cores*.

use crate::softcore_asm::Isa;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Example {
    /// Nombre del fichero sin extensión, p. ej. `05_mini_mips32`.
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub verilog: &'static str,
    pub pcf: &'static str,
    /// Repertorio de instrucciones, si el diseño es un procesador.
    pub isa: Option<Isa>,
    /// Nombre de la memoria de instrucciones en la que se cargan los programas.
    pub imem: Option<&'static str>,
    /// Chip más pequeño en el que cabe.
    pub recommended_device: &'static str,
}

/// Programa de ejemplo en ensamblador.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ProgramPreset {
    pub id: &'static str,
    pub isa: Isa,
    pub title: &'static str,
    pub source: &'static str,
    /// Valor que queda en el registro de salida (`0xFC`: LED y visualizador) al terminar.
    pub expected_output: u16,
    /// Ciclos tras el reset en los que el programa ya ha terminado con seguridad.
    pub max_cycles: u32,
}

/// Palabras de la memoria de instrucciones de los procesadores.
pub const IMEM_WORDS: usize = 256;

const TINY: &str = "tiny256";
const EDU: &str = "edu1k";

macro_rules! hdl {
    ($file:literal) => {
        include_str!(concat!("../examples_hdl/", $file))
    };
}

const EXAMPLES: [Example; 10] = [
    Example {
        id: "01_alu_8bit",
        title: "ALU de 8 bits",
        description: "Lógica puramente combinacional: suma, resta, operaciones lógicas y desplazamientos con los \
                      operandos en los interruptores y la operación en los botones.",
        verilog: hdl!("01_alu_8bit.v"),
        pcf: hdl!("01_alu_8bit.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "02_traffic_fsm",
        title: "Semáforo con peatones",
        description: "Máquina de estados de Moore con cuenta atrás y un botón que memoriza la petición del peatón. \
                      Ideal para ejecutar ciclo a ciclo.",
        verilog: hdl!("02_traffic_fsm.v"),
        pcf: hdl!("02_traffic_fsm.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "03_pipeline_timing",
        title: "Segmentación y Fmax",
        description: "Cuatro sumadores encadenados por el acarreo. Cambia PIPELINED de 0 a 1 y compara la frecuencia \
                      máxima y la latencia.",
        verilog: hdl!("03_pipeline_timing.v"),
        pcf: hdl!("03_pipeline_timing.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "04_bram_counter_rom",
        title: "Tabla en memoria BRAM",
        description:
            "Un contador recorre 64 patrones de luces guardados en un bloque BRAM. SW[1:0] fija la velocidad, \
                      SW[2] el sentido y SW[3] detiene la animación.",
        verilog: hdl!("04_bram_counter_rom.v"),
        pcf: hdl!("04_bram_counter_rom.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "05_mini_mips32",
        title: "Procesador Mini-MIPS32",
        description: "CPU monociclo con instrucciones MIPS32 reales, 32 registros y E/S mapeada en memoria. Necesita \
                      3 bloques BRAM: no cabe en el chip más pequeño.",
        verilog: hdl!("05_mini_mips32.v"),
        pcf: hdl!("05_mini_mips32.pcf"),
        isa: Some(Isa::Mips),
        imem: Some("imem"),
        recommended_device: EDU,
    },
    Example {
        id: "06_mini_arm32",
        title: "Procesador Mini-ARM32",
        description: "CPU monociclo con instrucciones ARM (A32) reales: ejecución condicional, indicadores N y Z y \
                      r15 como contador de programa.",
        verilog: hdl!("06_mini_arm32.v"),
        pcf: hdl!("06_mini_arm32.pcf"),
        isa: Some(Isa::Arm),
        imem: Some("imem"),
        recommended_device: EDU,
    },
    Example {
        id: "07_vga_bouncing_box",
        title: "Caja que rebota en pantalla",
        description:
            "Genera la imagen píxel a píxel, sin memoria de vídeo: 4096 ciclos por cuadro. SW[1:0] fija la velocidad, \
                      SW[3:2] los colores y BTNC devuelve la caja al principio.",
        verilog: hdl!("07_vga_bouncing_box.v"),
        pcf: hdl!("07_vga_bouncing_box.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "08_uart_echo_fsm",
        title: "Eco serie (UART)",
        description:
            "Receptor y transmisor 8N1 con máquinas de estados y una FIFO entre ambos. Devuelve en mayúsculas lo que \
                      se escribe en el terminal, aunque los bytes lleguen pegados.",
        verilog: hdl!("08_uart_echo_fsm.v"),
        pcf: hdl!("08_uart_echo_fsm.pcf"),
        isa: None,
        imem: None,
        recommended_device: TINY,
    },
    Example {
        id: "09_mini_systolic_2x2",
        title: "Matriz sistólica 2x2",
        description:
            "Cuatro multiplicadores-acumuladores calculan C = A x W y lo pintan como mapa de calor. BTNC cambia de A, \
                      BTNU y BTND cargan las filas de W desde SW. Un bloque DSP por multiplicador.",
        verilog: hdl!("09_mini_systolic_2x2.v"),
        pcf: hdl!("09_mini_systolic_2x2.pcf"),
        isa: None,
        imem: None,
        recommended_device: EDU,
    },
    Example {
        id: "10_mini_rv32i",
        title: "Procesador Mini-RV32I",
        description: "CPU monociclo con instrucciones RISC-V (RV32I) reales, 32 registros y llamadas a función con \
                      JAL y JALR. Compara sus formatos de instrucción con los de MIPS.",
        verilog: hdl!("10_mini_rv32i.v"),
        pcf: hdl!("10_mini_rv32i.pcf"),
        isa: Some(Isa::Rv32i),
        imem: Some("imem"),
        recommended_device: EDU,
    },
];

const PROGRAMS: [ProgramPreset; 6] = [
    ProgramPreset {
        id: "mips_fibonacci",
        isa: Isa::Mips,
        title: "Sucesión de Fibonacci",
        source: hdl!("mips_fibonacci.asm"),
        expected_output: 6765,
        max_cycles: 200,
    },
    ProgramPreset {
        id: "mips_suma_vector",
        isa: Isa::Mips,
        title: "Suma de un vector",
        source: hdl!("mips_suma_vector.asm"),
        expected_output: 1234,
        max_cycles: 80,
    },
    ProgramPreset {
        id: "arm_fibonacci",
        isa: Isa::Arm,
        title: "Sucesión de Fibonacci",
        source: hdl!("arm_fibonacci.asm"),
        expected_output: 6765,
        max_cycles: 200,
    },
    ProgramPreset {
        id: "arm_suma_vector",
        isa: Isa::Arm,
        title: "Suma de un vector",
        source: hdl!("arm_suma_vector.asm"),
        expected_output: 1234,
        max_cycles: 80,
    },
    ProgramPreset {
        id: "rv32i_fibonacci",
        isa: Isa::Rv32i,
        title: "Sucesión de Fibonacci",
        source: hdl!("rv32i_fibonacci.asm"),
        expected_output: 6765,
        max_cycles: 200,
    },
    ProgramPreset {
        id: "rv32i_suma_vector",
        isa: Isa::Rv32i,
        title: "Suma de un vector",
        source: hdl!("rv32i_suma_vector.asm"),
        expected_output: 1234,
        max_cycles: 80,
    },
];

/// Todos los ejemplos, en orden didáctico.
pub fn examples() -> &'static [Example] {
    &EXAMPLES
}

/// Ejemplo por identificador.
pub fn example(id: &str) -> Option<&'static Example> {
    EXAMPLES.iter().find(|e| e.id == id)
}

/// Programas de ejemplo de los procesadores; el primero de cada `isa` es el que trae `imem` de serie.
pub fn programs() -> &'static [ProgramPreset] {
    &PROGRAMS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{bind, parse_pcf};
    use crate::netlist::{PortDir, TopPort};
    use crate::softcore_asm::{assemble, Program};

    fn assembled(p: &ProgramPreset) -> Program {
        assemble(p.isa, p.source, IMEM_WORDS).unwrap_or_else(|e| panic!("{}: {}", p.id, e[0]))
    }

    #[test]
    fn catalogue_is_consistent() {
        for e in examples() {
            assert_eq!(example(e.id), Some(e));
            assert!(parse_pcf(e.pcf).is_ok(), "{}", e.id);
            assert_eq!(e.isa.is_some(), e.imem.is_some());
        }
        assert!(example("nada").is_none());
        let pipeline = example("03_pipeline_timing").unwrap();
        assert_eq!(pipeline.verilog.lines().filter(|l| l.trim() == "localparam PIPELINED = 0;").count(), 1);
        assert_eq!(pipeline.verilog.matches("localparam PIPELINED = 0;").count(), 1);
    }

    /// Cada `.pcf` cubre todos los bits de los puertos declarados y el diseño cabe en 48 pines (el Tiny).
    #[test]
    fn pcfs_cover_every_port() {
        let cpu: &[(&str, u32)] = &[("clk", 1), ("rst", 1), ("sw", 16), ("led", 16), ("seg_val", 16)];
        let ports: [&[(&str, u32)]; 6] = [
            &[("a", 8), ("b", 8), ("op", 3), ("led", 12), ("seg_val", 16)],
            &[("clk", 1), ("rst", 1), ("peaton", 1), ("led", 8), ("seg_val", 16)],
            &[("clk", 1), ("sw", 16), ("led", 9), ("seg_val", 16)],
            &[("clk", 1), ("rst", 1), ("sw", 4), ("led", 16), ("seg_val", 16)],
            cpu,
            cpu,
        ];
        for (e, ports) in examples().iter().zip(ports) {
            let mut next = 2;
            let ports: Vec<TopPort> = ports
                .iter()
                .map(|&(name, width)| {
                    let out = matches!(name, "led" | "seg_val");
                    let nets = (next..next + width).collect();
                    next += width;
                    TopPort { name: name.into(), dir: if out { PortDir::Output } else { PortDir::Input }, nets }
                })
                .collect();
            let (map, warnings) =
                bind(&parse_pcf(e.pcf).unwrap(), &ports).unwrap_or_else(|d| panic!("{}: {}", e.id, d[0]));
            assert_eq!(warnings, vec![], "{}", e.id);
            assert_eq!(map.pins.len(), next as usize - 2);
            assert!(e.isa.is_some() || map.pins.len() <= 48, "{}", e.id);
        }
    }

    /// El `.pcf` del Mini-RV32I nombra todos sus puertos: la síntesis no deja ninguno sin pin.
    #[test]
    fn rv32i_pcf_covers_every_port() {
        let e = example("10_mini_rv32i").unwrap();
        let (design, _) = crate::verilog::compile_verilog(e.verilog, None).unwrap();
        let ports = crate::synth::synthesize(&design, crate::techmap::Goal::Speed).unwrap().netlist.ports;
        let (map, warnings) = bind(&parse_pcf(e.pcf).unwrap(), &ports).unwrap();
        assert_eq!(warnings, vec![]);
        assert_eq!(map.pins.len(), ports.iter().map(|p| p.nets.len()).sum::<usize>());
    }

    /// Las palabras escritas a mano en el bloque `initial` coinciden con el ensamblador.
    #[test]
    fn default_imem_matches_assembler() {
        for e in examples().iter().filter(|e| e.isa.is_some()) {
            let words: Vec<u32> = e
                .verilog
                .lines()
                .filter_map(|l| l.trim().strip_prefix("imem[")?.split_once(']'))
                .filter_map(|(i, rest)| Some((i.parse::<usize>().ok()?, rest.trim().strip_prefix("= 32'h")?)))
                .filter_map(|(i, rest)| Some((i, rest.split_once(';')?.0)))
                .enumerate()
                .map(|(n, (i, hex))| {
                    assert_eq!(n, i, "{}: direcciones consecutivas", e.id);
                    u32::from_str_radix(&hex.replace('_', ""), 16).unwrap()
                })
                .collect();
            let default = programs().iter().find(|p| Some(p.isa) == e.isa).unwrap();
            assert_eq!(words, assembled(default).words, "{}", e.id);
        }
    }

    /// Intérprete mínimo de referencia: devuelve (salida, memoria de datos).
    fn run(p: &ProgramPreset) -> (u16, Vec<u32>) {
        let prog = assembled(p);
        let (mut r, mut mem, mut pc, mut out) = ([0u32; 32], vec![0u32; 256], 0u32, 0u16);
        let (mut n, mut z) = (false, false);
        let mut halted = false;
        for _ in 0..p.max_cycles {
            let w = prog.words[pc as usize / 4];
            let f = |sh: u32, bits: u32| (w >> sh & ((1 << bits) - 1)) as usize;
            let mut next = pc + 4;
            let mut access = |addr: u32, store: Option<u32>| -> u32 {
                match store {
                    Some(v) if addr == 0xFC => out = v as u16,
                    Some(v) => mem[addr as usize / 4] = v,
                    None => {}
                }
                mem[addr as usize / 4]
            };
            match p.isa {
                Isa::Mips => {
                    let (rs, rt, rd) = (r[f(21, 5)], r[f(16, 5)], f(11, 5));
                    let imm = w as u16 as i16 as u32;
                    let addr = rs.wrapping_add(imm);
                    match w >> 26 {
                        0 => {
                            r[rd] = match w & 63 {
                                0x20 => rs.wrapping_add(rt),
                                0x2A => ((rs as i32) < rt as i32) as u32,
                                other => panic!("funct {other:#x}"),
                            }
                        }
                        2 => next = (w & 0x03FF_FFFF) << 2,
                        5 if rs != rt => next = next.wrapping_add(imm << 2),
                        5 => {}
                        8 => r[f(16, 5)] = addr,
                        0x23 => r[f(16, 5)] = access(addr, None),
                        0x2B => drop(access(addr, Some(rt))),
                        other => panic!("opcode {other:#x}"),
                    }
                    assert_eq!(r[0], 0);
                }
                Isa::Arm => {
                    let run = match w >> 28 {
                        1 => !z,
                        4 => n,
                        14 => true,
                        other => panic!("condición {other}"),
                    };
                    let (rn, rd) = (r[f(16, 4)], f(12, 4));
                    match f(24, 4) {
                        _ if !run => {}
                        0b1010 => next = pc.wrapping_add(8).wrapping_add(((w << 8) as i32 >> 6) as u32),
                        0b0101 => {
                            let addr = rn + f(0, 12) as u32;
                            let v = access(addr, (f(20, 1) == 0).then_some(r[rd]));
                            if f(20, 1) == 1 {
                                r[rd] = v;
                            }
                        }
                        _ => {
                            let op2 = if f(25, 1) == 1 { f(0, 8) as u32 } else { r[f(0, 4)] };
                            let v = match f(21, 4) {
                                0b0100 => rn.wrapping_add(op2),
                                0b0010 | 0b1010 => rn.wrapping_sub(op2),
                                0b1101 => op2,
                                other => panic!("opcode {other:#b}"),
                            };
                            if f(20, 1) == 1 {
                                (n, z) = ((v as i32) < 0, v == 0);
                            }
                            if f(21, 4) != 0b1010 {
                                r[rd] = v;
                            }
                        }
                    }
                }
                Isa::Rv32i => {
                    let (a, b, rd) = (r[f(15, 5)], r[f(20, 5)], f(7, 5));
                    let imm = (w as i32 >> 20) as u32;
                    let high = |bit: u32| ((w as i32 >> 31) << bit) as u32;
                    let written = match (w & 127, f(12, 3)) {
                        (0x33, 0) if w >> 25 == 0 => Some(a.wrapping_add(b)),
                        (0x33, 2) => Some(((a as i32) < b as i32) as u32),
                        (0x13, 0) => Some(a.wrapping_add(imm)),
                        (0x03, 2) => Some(access(a.wrapping_add(imm), None)),
                        (0x23, 2) => {
                            access(a.wrapping_add(imm & !31 | rd as u32), Some(b));
                            None
                        }
                        (0x63, 1) => {
                            if a != b {
                                let low = f(7, 1) << 11 | f(25, 6) << 5 | f(8, 4) << 1;
                                next = pc.wrapping_add(high(12) | low as u32);
                            }
                            None
                        }
                        (0x67, 0) => Some(std::mem::replace(&mut next, a.wrapping_add(imm))),
                        (0x6F, _) => {
                            let low = f(12, 8) << 12 | f(20, 1) << 11 | f(21, 10) << 1;
                            Some(std::mem::replace(&mut next, pc.wrapping_add(high(20) | low as u32)))
                        }
                        other => panic!("opcode {other:x?}"),
                    };
                    if let Some(v) = written.filter(|_| rd != 0) {
                        r[rd] = v;
                    }
                }
            }
            halted = next == pc;
            pc = next;
        }
        assert!(halted, "{} no ha terminado en {} ciclos", p.id, p.max_cycles);
        (out, mem)
    }

    #[test]
    fn programs_produce_expected_output() {
        for p in programs() {
            let (out, mem) = run(p);
            assert_eq!(out, p.expected_output, "{}", p.id);
            if p.id.ends_with("fibonacci") {
                assert_eq!(mem[..8], [0, 1, 1, 2, 3, 5, 8, 13], "{}", p.id);
                assert_eq!(mem[20], 6765);
            } else {
                assert_eq!(mem[16..25], [100, 250, 50u32.wrapping_neg(), 7, 400, 13, 514, 0, 1234], "{}", p.id);
            }
        }
    }
}
