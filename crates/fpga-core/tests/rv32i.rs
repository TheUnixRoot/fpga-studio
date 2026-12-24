//! Mini-RV32I: recursos, y programas al azar en los dos simuladores frente a un modelo de referencia del
//! repertorio escrito aparte.

use fpga_core::bits::Bits;
use fpga_core::device::device;
use fpga_core::examples::{example, Example};
use fpga_core::flow::{compile, CompileRequest, SourceKind};
use fpga_core::sim::{BehavioralSim, GateSim, Simulator};
use fpga_core::softcore_asm::{assemble, Isa};
use fpga_core::synth;
use fpga_core::techmap::Goal;
use fpga_core::verilog::compile_verilog;
use std::sync::Arc;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.next() as usize % of.len()]
    }
}

fn core() -> &'static Example {
    example("10_mini_rv32i").expect("ejemplo")
}

/// Estado visible del procesador según el manual, con el pc de 10 bits y la E/S del diseño.
#[derive(Default)]
struct Model {
    pc: u32,
    x: [u32; 32],
    dmem: Vec<u32>,
    led: u16,
    /// Píxel presentado a la pantalla durante el ciclo siguiente.
    pixel: Option<u32>,
}

impl Model {
    fn step(&mut self, imem: &[u32], sw: u16) {
        self.pixel = None;
        let w = imem[self.pc as usize / 4];
        let field = |lsb: u32, bits: u32| w >> lsb & ((1 << bits) - 1);
        let (a, b, rd) = (self.x[field(15, 5) as usize], self.x[field(20, 5) as usize], field(7, 5));
        let sign = (w as i32 >> 31) as u32;
        let imm_i = (w as i32 >> 20) as u32;
        let is_io = |addr: u32| addr >> 4 & 0x3F == 0x0F;
        let mut next = self.pc + 4;
        let link = next & 0x3FF;
        let value = match (field(0, 7), field(12, 3), field(25, 7)) {
            (0x33, 0, 0x00) => Some(a.wrapping_add(b)),
            (0x33, 0, 0x20) => Some(a.wrapping_sub(b)),
            (0x33, 2, 0x00) => Some(((a as i32) < b as i32) as u32),
            (0x33, 6, 0x00) => Some(a | b),
            (0x33, 7, 0x00) => Some(a & b),
            (0x13, 0, _) => Some(a.wrapping_add(imm_i)),
            (0x03, 2, _) => {
                let addr = a.wrapping_add(imm_i);
                Some(if is_io(addr) { sw as u32 } else { self.dmem[addr as usize / 4 % 256] })
            }
            (0x23, 2, _) => {
                let addr = a.wrapping_add(imm_i & !31 | rd);
                match (is_io(addr), addr >> 2 & 3) {
                    (false, _) => self.dmem[addr as usize / 4 % 256] = b,
                    (true, 3) => self.led = b as u16,
                    (true, 2) => self.pixel = Some(b & 0xFF_FFFF),
                    _ => {}
                }
                None
            }
            (0x63, funct3 @ (0 | 1), _) => {
                if (a == b) == (funct3 == 0) {
                    let imm = sign << 12 | field(7, 1) << 11 | field(25, 6) << 5 | field(8, 4) << 1;
                    next = self.pc.wrapping_add(imm);
                }
                None
            }
            (0x37, ..) => Some(w & !0xFFF),
            (0x6F, ..) => {
                next = self.pc.wrapping_add(sign << 20 | field(12, 8) << 12 | field(20, 1) << 11 | field(21, 10) << 1);
                Some(link)
            }
            (0x67, 0, _) => {
                next = a.wrapping_add(imm_i);
                Some(link)
            }
            _ => None,
        };
        if let Some(v) = value.filter(|_| rd != 0) {
            self.x[rd as usize] = v;
        }
        self.pc = next & 0x3FC;
    }
}

/// Instrucciones del subconjunto con campos al azar y, de vez en cuando, codificaciones casi válidas (un bit
/// cambiado) o palabras cualesquiera, que deben comportarse como NOP.
fn random_program(rng: &mut Rng) -> Vec<u32> {
    let mut words = Vec::new();
    // Registros con valores variados: extremos con signo, direcciones y constantes grandes.
    for rd in 1..32 {
        let v = rng.next() as i32 >> rng.pick(&[0, 8, 20, 24]);
        words.extend(assemble(Isa::Rv32i, &format!("li x{rd}, {v}"), 2).expect("li").words);
    }
    while words.len() < 256 {
        let reg = |rng: &mut Rng| rng.pick(&[0u32, 1, 2, 5, 6, 7, 10, 31]);
        let (rd, rs1, rs2) = (reg(rng), reg(rng), reg(rng));
        let imm = rng.next() << 20;
        // Desplazamientos de salto pequeños y múltiplos de 4: hacia delante, salvo uno de cada cuatro.
        let skip = (rng.next() % 8 + 1) << 2;
        let branch = if rng.next() % 4 == 0 { 0xFE00_0080 } else { 0 } | (skip & 31) << 7 | (skip >> 5) << 25;
        let io = rng.pick(&[0xF0u32, 0xF4, 0xF8, 0xFC, 0x3FC, 0x40]);
        let mem = if rng.next() % 2 == 0 { (io, 0) } else { (imm >> 20, rs1) };
        let w = match rng.next() % 14 {
            0 => rs2 << 20 | rs1 << 15 | rd << 7 | 0x33,
            1 => 0x20 << 25 | rs2 << 20 | rs1 << 15 | rd << 7 | 0x33,
            2 => rs2 << 20 | rs1 << 15 | 2 << 12 | rd << 7 | 0x33,
            3 => rs2 << 20 | rs1 << 15 | 6 << 12 | rd << 7 | 0x33,
            4 => rs2 << 20 | rs1 << 15 | 7 << 12 | rd << 7 | 0x33,
            5 => imm | rs1 << 15 | rd << 7 | 0x13,
            6 => mem.0 << 20 | mem.1 << 15 | 2 << 12 | rd << 7 | 0x03,
            7 | 8 => mem.0 >> 5 << 25 | rs2 << 20 | mem.1 << 15 | 2 << 12 | (mem.0 & 31) << 7 | 0x23,
            9 => branch | rs2 << 20 | rs1 << 15 | 0x63,
            10 => branch | rs2 << 20 | rs1 << 15 | 1 << 12 | 0x63,
            11 => imm | rng.next() & 0xF_F000 | rd << 7 | 0x37,
            12 => skip << 20 | rd << 7 | 0x6F,
            _ => imm & 0x3FC << 20 | rs1 << 15 | rd << 7 | 0x67,
        };
        words.push(match rng.next() % 12 {
            0 => w ^ 1 << (rng.next() % 32),
            1 => rng.next(),
            _ => w,
        });
    }
    words
}

#[test]
fn random_programs_match_the_reference_model() {
    let (design, _) = compile_verilog(core().verilog, None).expect("Verilog");
    for (goal, seed) in [(Goal::Speed, 0xA5A5_1234_0F0F_7777u64), (Goal::Area, 0x1357_9BDF_0246_8ACE)] {
        let netlist = synth::synthesize(&design, goal).expect("síntesis").netlist;
        let mut gate = GateSim::new(Arc::new(netlist), None).expect("GateSim");
        let mut rtl = BehavioralSim::new(&design, None).expect("BehavioralSim");
        let mut rng = Rng(seed);
        for round in 0..12 {
            let program = random_program(&mut rng);
            let image: Vec<u64> = program.iter().map(|&w| w as u64).collect();
            let data: Vec<u64> = (0..256).map(|_| rng.next() as u64).collect();
            let mut model = Model { dmem: data.iter().map(|&w| w as u32).collect(), ..Model::default() };
            for sim in [&mut gate as &mut dyn Simulator, &mut rtl] {
                sim.load_memory("imem", &image).expect("imem");
                sim.load_memory("dmem", &data).expect("dmem");
                sim.reset();
            }
            for cycle in 0..500 {
                let at = format!("{goal:?} programa {round} ciclo {cycle}");
                let sw = rng.next() as u16;
                // Un reset a mitad de programa: pc y salida a cero, memorias intactas.
                let rst = cycle == 300;
                for sim in [&mut gate as &mut dyn Simulator, &mut rtl] {
                    sim.set_input("sw", &Bits::from_u64(16, sw as u64));
                    sim.set_input("rst", &Bits::from_bool(rst));
                    sim.step().expect("ciclo");
                }
                if rst {
                    (model.pc, model.led, model.pixel) = (0, 0, None);
                } else {
                    model.step(&program, sw);
                }
                assert_eq!(rtl.signal("pc").map(|b| b.to_u64()), Some(model.pc as u64), "{at}");
                for port in ["led", "seg_val"] {
                    assert_eq!(rtl.output(port).map(|b| b.to_u64()), Some(model.led as u64), "{at}");
                    assert_eq!(gate.output(port), rtl.output(port), "{at}");
                }
                for sim in [&gate as &dyn Simulator, &rtl] {
                    let out = |port: &str| sim.output(port).map_or(u32::MAX, |b| b.to_u64() as u32);
                    let word = out("vga_y") << 18 | out("vga_x") << 12 | out("vga_rgb");
                    assert_eq!((out("vga_we") == 1).then_some(word), model.pixel, "{at}");
                }
            }
            for (name, want) in [("regs", &model.x[..]), ("dmem", &model.dmem)] {
                let want: Vec<u64> = want.iter().map(|&w| w as u64).collect();
                assert_eq!(rtl.read_memory(name), Some(want.clone()), "{goal:?} programa {round}: {name}");
                assert_eq!(gate.read_memory(name), Some(want), "{goal:?} programa {round}: {name}");
            }
        }
    }
}

#[test]
fn fits_the_medium_chip_only() {
    let e = core();
    let run = |id: &str| {
        let device = device(id).expect("chip");
        compile(CompileRequest { source: e.verilog, kind: SourceKind::Verilog, pcf: e.pcf, device, top: None })
    };
    let c = run("edu1k").unwrap_or_else(|e| panic!("{:?}", e.diagnostics));
    assert!(c.netlist.luts.len() <= 450, "{} LUT4", c.netlist.luts.len());
    assert_eq!(c.netlist.memories.iter().map(|m| m.blocks.len()).sum::<usize>(), 3);
    assert_eq!(c.softcore.as_ref().map(|s| (s.isa, s.imem.as_str())), Some((Isa::Rv32i, "imem")));
    let overflow = run("tiny256").expect_err("no cabe").utilization.expect("uso de recursos");
    assert!(overflow.iter().filter(|r| r.overflow).count() >= 2, "{overflow:?}");
}

/// Llamadas anidadas con pila: JAL, JALR, LW y SW sobre `sp` y constantes de 32 bits.
#[test]
fn recursive_calls_and_large_constants() {
    let source = "
            li   sp, 0x3F0
            li   a0, 10
            call suma               # 10 + 9 + ... + 1 = 55
            li   t0, 0x12345FFF     # lui y addi con la parte baja negativa
            li   t1, -0x12345F00
            add  a0, a0, t0
            add  a0, a0, t1         # 55 + 0xFF
            sw   a0, 0xFC(zero)
    fin:    j    fin
    suma:   beqz a0, vuelve
            addi sp, sp, -8
            sw   ra, 4(sp)
            sw   a0, 0(sp)
            addi a0, a0, -1
            jal  suma
            lw   t0, 0(sp)
            lw   ra, 4(sp)
            addi sp, sp, 8
            add  a0, a0, t0
    vuelve: ret";
    let (design, _) = compile_verilog(core().verilog, None).expect("Verilog");
    let netlist = synth::synthesize(&design, Goal::Speed).expect("síntesis").netlist;
    let mut gate = GateSim::new(Arc::new(netlist), None).expect("GateSim");
    let program = assemble(Isa::Rv32i, source, 256).unwrap_or_else(|e| panic!("{}", e[0]));
    let words: Vec<u64> = program.words.iter().map(|&w| w as u64).collect();
    gate.load_memory("imem", &words).expect("imem");
    gate.reset();
    for _ in 0..150 {
        gate.step().expect("ciclo");
    }
    assert_eq!(gate.output("led").map(|b| b.to_u64()), Some(55 + 0xFF));
}
