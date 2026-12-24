//! RISC-V (RV32I): subconjunto de `10_mini_rv32i.v`.

use super::*;

/// Nombres del ABI, por número de registro. `fp` es otro nombre de `s0`.
const REGS: [&str; 32] = [
    "zero", "ra", "sp", "gp", "tp", "t0", "t1", "t2", "s0", "s1", "a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "s2",
    "s3", "s4", "s5", "s6", "s7", "s8", "s9", "s10", "s11", "t3", "t4", "t5", "t6",
];
/// Instrucciones de tipo R: nombre, `funct7` y `funct3`.
const R_TYPE: [(&str, u32, u32); 5] =
    [("add", 0x00, 0), ("sub", 0x20, 0), ("slt", 0x00, 2), ("or", 0x00, 6), ("and", 0x00, 7)];
const OTHERS: [&str; 18] = [
    "nop", "addi", "li", "mv", "neg", "lw", "sw", "beq", "bne", "beqz", "bnez", "lui", "j", "jal", "jalr", "jr",
    "call", "ret",
];

const OP_LW: u32 = 0x03;
const OP_ADDI: u32 = 0x13;
const OP_SW: u32 = 0x23;
const OP_R: u32 = 0x33;
const OP_LUI: u32 = 0x37;
const OP_B: u32 = 0x63;
const OP_JALR: u32 = 0x67;
const OP_JAL: u32 = 0x6F;
const RA: u32 = 1;
/// `addi x0, x0, 0`.
const NOP: u32 = 0x0000_0013;

/// Lo mismo que `MIPS_HINTS`: instrucciones de RV32IM, pseudoinstrucciones y nombres de MIPS.
const HINTS: &[(&[&str], &str)] = &[
    (&["SUBI"], "usa addi con el inmediato negativo"),
    (&["MOVE", "MOV"], "usa mv"),
    (&["B"], "usa j"),
    (&["TAIL"], "usa j"),
    (&["ANDI", "ORI", "SLTI"], "carga la constante con li en un registro y opera con él"),
    (&["XOR", "XORI"], "a xor b es (a or b) - (a and b)"),
    (&["NOT"], "not a es -a - 1: usa neg y después addi con -1"),
    (&["SLL", "SLLI", "MUL", "MULH", "MULHU", "MULHSU"], "suma repetidamente: add t0, t0, t0 multiplica por 2"),
    (&["SRL", "SRLI", "SRA", "SRAI"], "no hay desplazamientos; hacia la izquierda, add t0, t0, t0 multiplica por 2"),
    (&["DIV", "DIVU", "REM", "REMU"], "resta repetidamente con sub"),
    (
        &["BLT", "BGE", "BGT", "BLE", "BLTZ", "BGEZ", "BGTZ", "BLEZ"],
        "combina slt con bnez o beqz: slt t0, a0, a1 y bnez t0, destino",
    ),
    (&["SLTU", "SLTIU", "BLTU", "BGEU", "BGTU", "BLEU"], "solo se compara con signo, mediante slt"),
    (&["SGT"], "usa slt con los operandos al revés"),
    (&["SLTZ", "SGTZ"], "usa slt con el registro zero"),
    (&["SEQZ", "SNEZ"], "salta según el valor con beqz o bnez"),
    (&["LB", "LBU", "LH", "LHU", "SB", "SH"], "solo se accede a palabras completas con lw y sw"),
    (&["AUIPC", "LA", "LLA"], "usa li con la dirección"),
    (&["PUSH", "POP"], "reserva pila con addi sp, sp, -4 y guarda y recupera cada registro con sw y lw"),
    (&["ECALL", "EBREAK", "HALT", "SYSCALL"], "para terminar, salta siempre al mismo sitio: fin: j fin"),
    (&["FENCE", "FENCE.I"], "no hace falta: los accesos a memoria ya van en orden"),
];
const LIST: &str = "add sub and or slt addi lw sw beq bne lui jal jalr nop, li, mv, neg, beqz, bnez, j, jr, call y ret";

pub(super) fn is_mnemonic(w: &str) -> bool {
    OTHERS.contains(&w) || R_TYPE.iter().any(|r| r.0 == w)
}

/// Palabras que ocupa una sentencia: todas una, salvo `li` con una constante de más de 12 bits.
pub(super) fn size(toks: &[Token], line: u32) -> usize {
    let [Token { tok: Tok::Word(m), .. }, _, Token { tok: Tok::Punct(','), .. }, imm @ ..] = toks else { return 1 };
    if !m.eq_ignore_ascii_case("li") {
        return 1;
    }
    // Un número incorrecto se explica al codificar la sentencia.
    li_value(&Operand { toks: imm, line, col: 1 }).map_or(1, |v| li_words(0, v).len())
}

fn li_value(op: &Operand) -> R<u32> {
    op.ranged(i32::MIN as i128, u32::MAX as i128, "; los registros tienen 32 bits")
}

/// `addi` si basta con 12 bits con signo; si no, `lui` + `addi`. Como `addi` extiende el signo, `lui` carga
/// `v + 0x800` redondeado: compensa los 4096 que resta un trozo bajo negativo.
fn li_words(rd: u32, v: u32) -> Vec<u32> {
    let low = v & 0xFFF;
    if (-2048..2048).contains(&(v as i32)) {
        return vec![i_type(OP_ADDI, 0, rd, 0, low)];
    }
    vec![v.wrapping_add(0x800) & 0xFFFF_F000 | rd << 7 | OP_LUI, i_type(OP_ADDI, 0, rd, rd, low)]
}

fn reg(op: &Operand) -> R<u32> {
    let bad = |what: &str| {
        const NAMES: &str = "zero ra sp gp tp t0..t6 s0..s11 a0..a7, o x0..x31";
        op.err("ASM_UNKNOWN_REGISTER", format!("{what}: los registros son {NAMES}"))
    };
    let Some(word) = op.word() else { return Err(bad("se esperaba un registro")) };
    let name = word.to_ascii_lowercase();
    if name.starts_with('$') {
        return Err(bad(&format!("'{}' no es un registro (en RISC-V se escriben sin '$')", quote(word))));
    }
    let by_number = || {
        let digits = name.strip_prefix('x')?;
        digits.parse::<u32>().ok().filter(|n| *n < 32 && n.to_string() == digits)
    };
    let name = if name == "fp" { "s0" } else { name.as_str() };
    let by_name = REGS.iter().position(|r| *r == name).map(|i| i as u32);
    by_name.or_else(by_number).ok_or_else(|| bad(&format!("registro desconocido '{}'", quote(word))))
}

fn imm12(op: &Operand) -> R<u32> {
    let hint = "; el inmediato tiene 12 bits con signo: las constantes mayores se cargan antes con li";
    Ok(op.ranged(-2048, 2047, hint)? & 0xFFF)
}

fn r_type(funct7: u32, funct3: u32, rd: u32, rs1: u32, rs2: u32) -> u32 {
    funct7 << 25 | rs2 << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | OP_R
}

fn i_type(op: u32, funct3: u32, rd: u32, rs1: u32, imm: u32) -> u32 {
    imm << 20 | rs1 << 15 | funct3 << 12 | rd << 7 | op
}

/// `imm[11:5] | rs2 | rs1 | funct3 | imm[4:0]`.
fn s_type(rs1: u32, rs2: u32, imm: u32) -> u32 {
    imm >> 5 << 25 | rs2 << 20 | rs1 << 15 | 2 << 12 | (imm & 31) << 7 | OP_SW
}

/// `imm[12|10:5] | rs2 | rs1 | funct3 | imm[4:1|11]`.
fn b_type(funct3: u32, rs1: u32, rs2: u32, imm: u32) -> u32 {
    let imm_hi = (imm >> 12 & 1) << 31 | (imm >> 5 & 63) << 25;
    let imm_lo = (imm >> 1 & 15) << 8 | (imm >> 11 & 1) << 7;
    imm_hi | rs2 << 20 | rs1 << 15 | funct3 << 12 | imm_lo | OP_B
}

/// `imm[20|10:1|11|19:12] | rd`.
fn j_type(rd: u32, imm: u32) -> u32 {
    let imm = (imm >> 20 & 1) << 31 | (imm >> 1 & 0x3FF) << 21 | (imm >> 11 & 1) << 20 | imm & 0xF_F000;
    imm | rd << 7 | OP_JAL
}

impl<'a, 't> Enc<'a, 't> {
    /// Salto condicional: 13 bits con signo relativos a la propia instrucción.
    fn rv_branch(&self, funct3: u32, rs1: u32, rs2: u32, dest: Operand<'a, 't>) -> R<u32> {
        Ok(b_type(funct3, rs1, rs2, self.branch_offset(dest, self.addr, 11)? << 2))
    }
    /// `jal`: 21 bits con signo relativos a la propia instrucción.
    fn rv_jal(&self, rd: u32, dest: Operand<'a, 't>) -> R<u32> {
        Ok(j_type(rd, self.branch_offset(dest, self.addr, 19)? << 2))
    }
    fn rv_offset(&self, off: Option<Operand<'a, 't>>) -> R<u32> {
        let Some(off) = off else { return Ok(0) };
        let imm = imm12(&off)?;
        self.check_aligned(&off)?;
        Ok(imm)
    }

    pub(super) fn rv32i(&self) -> R<Vec<u32>> {
        let m = self.mnemonic.to_ascii_lowercase();
        if m == "li" {
            let [rd, imm] = self.operands("li rd, constante")?;
            return Ok(li_words(reg(&rd)?, li_value(&imm)?));
        }
        Ok(vec![self.rv_word(&m)?])
    }

    fn rv_word(&self, m: &str) -> R<u32> {
        if let Some(&(name, funct7, funct3)) = R_TYPE.iter().find(|r| r.0 == m) {
            let [rd, rs1, rs2] = self.operands(&format!("{name} rd, rs1, rs2"))?;
            let (rd, rs1) = (reg(&rd)?, reg(&rs1)?);
            if rs2.word().is_none() {
                let msg = "el tercer operando debe ser un registro; con inmediatos solo existe addi";
                return Err(rs2.err("ASM_UNKNOWN_REGISTER", msg));
            }
            return Ok(r_type(funct7, funct3, rd, rs1, reg(&rs2)?));
        }
        match m {
            "nop" => self.operands::<0>("nop").map(|_| NOP),
            "addi" => {
                let [rd, rs1, imm] = self.operands("addi rd, rs1, inmediato")?;
                Ok(i_type(OP_ADDI, 0, reg(&rd)?, reg(&rs1)?, imm12(&imm)?))
            }
            "mv" => {
                let [rd, rs] = self.operands("mv rd, rs")?;
                Ok(i_type(OP_ADDI, 0, reg(&rd)?, reg(&rs)?, 0))
            }
            "neg" => {
                let [rd, rs] = self.operands("neg rd, rs")?;
                Ok(r_type(0x20, 0, reg(&rd)?, 0, reg(&rs)?))
            }
            "lui" => {
                let [rd, imm] = self.operands("lui rd, inmediato")?;
                let hint = "; son los 20 bits altos: para cargar una constante completa usa li";
                Ok(imm.ranged(0, 0xF_FFFF, hint)? << 12 | reg(&rd)? << 7 | OP_LUI)
            }
            "lw" | "sw" => {
                let data = if m == "lw" { "rd" } else { "rs2" };
                let [data, mem] = self.operands(&format!("{m} {data}, desplazamiento(rs1)"))?;
                let data = reg(&data)?;
                let (base, off) = self.base_offset(&mem, "registro), p. ej. 8(sp)")?;
                let (rs1, imm) = (reg(&base)?, self.rv_offset(off)?);
                Ok(if m == "lw" { i_type(OP_LW, 2, data, rs1, imm) } else { s_type(rs1, data, imm) })
            }
            "beq" | "bne" => {
                let [rs1, rs2, dest] = self.operands(&format!("{m} rs1, rs2, destino"))?;
                self.rv_branch((m == "bne") as u32, reg(&rs1)?, reg(&rs2)?, dest)
            }
            "beqz" | "bnez" => {
                let [rs, dest] = self.operands(&format!("{m} rs, destino"))?;
                self.rv_branch((m == "bnez") as u32, reg(&rs)?, 0, dest)
            }
            "j" => {
                let [dest] = self.operands("j destino")?;
                self.rv_jal(0, dest)
            }
            "call" => {
                let [dest] = self.operands("call destino")?;
                self.rv_jal(RA, dest)
            }
            "jal" => match self.ops[..] {
                [dest] => self.rv_jal(RA, dest),
                _ => {
                    let [rd, dest] = self.operands("jal rd, destino")?;
                    self.rv_jal(reg(&rd)?, dest)
                }
            },
            "jr" => {
                let [rs] = self.operands("jr rs")?;
                Ok(i_type(OP_JALR, 0, 0, reg(&rs)?, 0))
            }
            "ret" => self.operands::<0>("ret").map(|_| i_type(OP_JALR, 0, 0, RA, 0)),
            "jalr" => match self.ops[..] {
                [rs] => Ok(i_type(OP_JALR, 0, RA, reg(&rs)?, 0)),
                // Forma antigua, aún frecuente en apuntes.
                [rd, rs1, off] => Ok(i_type(OP_JALR, 0, reg(&rd)?, reg(&rs1)?, self.rv_offset(Some(off))?)),
                _ => {
                    let [rd, mem] = self.operands("jalr rd, desplazamiento(rs1)")?;
                    let rd = reg(&rd)?;
                    let (base, off) = self.base_offset(&mem, "registro), p. ej. 0(ra)")?;
                    Ok(i_type(OP_JALR, 0, rd, reg(&base)?, self.rv_offset(off)?))
                }
            },
            _ => Err(self.unsupported(HINTS, LIST)),
        }
    }
}

pub(super) fn disassemble(w: u32, addr: u32) -> Option<String> {
    let reg = |sh: u32| REGS[(w >> sh & 31) as usize];
    let (rd, rs1, rs2) = (reg(7), reg(15), reg(20));
    let (funct7, funct3) = (w >> 25, w >> 12 & 7);
    let sign = (w as i32 >> 31) as u32;
    let imm_i = w as i32 >> 20;
    let imm_s = imm_i & !31 | (w >> 7 & 31) as i32;
    let imm_b = sign << 12 | (w >> 7 & 1) << 11 | (w >> 25 & 63) << 5 | (w >> 8 & 15) << 1;
    let imm_j = sign << 20 | w & 0xF_F000 | (w >> 20 & 1) << 11 | (w >> 21 & 0x3FF) << 1;
    Some(match (w & 0x7F, funct3) {
        _ if w == NOP => "nop".into(),
        (OP_R, _) => {
            let (name, ..) = R_TYPE.iter().find(|r| (r.1, r.2) == (funct7, funct3))?;
            format!("{name} {rd}, {rs1}, {rs2}")
        }
        (OP_ADDI, 0) => format!("addi {rd}, {rs1}, {imm_i}"),
        (OP_LW, 2) if imm_i % 4 == 0 => format!("lw {rd}, {imm_i}({rs1})"),
        (OP_SW, 2) if imm_s % 4 == 0 => format!("sw {rs2}, {imm_s}({rs1})"),
        (OP_B, 0 | 1) if imm_b % 4 == 0 => {
            let name = if funct3 == 0 { "beq" } else { "bne" };
            format!("{name} {rs1}, {rs2}, 0x{:08x}", addr.wrapping_add(imm_b))
        }
        (OP_LUI, _) => format!("lui {rd}, 0x{:x}", w >> 12),
        (OP_JAL, _) if imm_j % 4 == 0 => format!("jal {rd}, 0x{:08x}", addr.wrapping_add(imm_j)),
        (OP_JALR, 0) if imm_i % 4 == 0 => format!("jalr {rd}, {imm_i}({rs1})"),
        _ => return None,
    })
}
