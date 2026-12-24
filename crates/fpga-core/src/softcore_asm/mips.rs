//! MIPS32: subconjunto de `05_mini_mips32.v`.

use super::*;

const MIPS_REGS: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2",
    "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];
const MIPS_OTHERS: [&str; 10] = ["nop", "addi", "li", "move", "lw", "sw", "beq", "bne", "b", "j"];
/// Cómo expresar las instrucciones habituales que quedan fuera (en mayúsculas).
const MIPS_HINTS: &[(&[&str], &str)] = &[
    (&["ADDU"], "usa add"),
    (&["ADDIU"], "usa addi"),
    (&["SUBU"], "usa sub"),
    (&["SUBI", "SUBIU"], "usa addi con el inmediato negativo"),
    (&["MOV"], "usa move"),
    (&["ORI", "ANDI", "XORI", "SLTI", "LUI"], "carga la constante con li en un registro y opera con él"),
    (&["LA"], "usa li con la dirección de memoria"),
    (&["SLL", "MUL", "MULT"], "suma repetidamente: add $t0, $t0, $t0 multiplica por 2"),
    (&["BLT", "BGE", "BGT", "BLE"], "combina slt con bne o beq: slt $at, $t0, $t1 y bne $at, $zero, destino"),
    (&["BEQZ", "BNEZ"], "compara con $zero mediante beq o bne"),
    (&["JAL", "JR"], "no hay llamadas a subrutinas: usa j y beq/bne"),
    (&["SYSCALL", "BREAK", "HALT"], "para terminar, salta siempre al mismo sitio: fin: j fin"),
];
/// Instrucciones de tipo R: nombre y campo `funct`.
pub(super) const MIPS_R: [(&str, u32); 5] = [("add", 0x20), ("sub", 0x22), ("and", 0x24), ("or", 0x25), ("slt", 0x2A)];

fn mips_reg(op: &Operand) -> R<u32> {
    let bad = |what: &str| {
        const NAMES: &str = "$zero $at $v0..$v1 $a0..$a3 $t0..$t9 $s0..$s7 $k0 $k1 $gp $sp $fp $ra, o $0..$31";
        op.err("ASM_UNKNOWN_REGISTER", format!("{what}: los registros son {NAMES}"))
    };
    let Some(word) = op.word() else { return Err(bad("se esperaba un registro")) };
    let Some(name) = word.strip_prefix('$') else {
        return Err(bad(&format!("'{}' no es un registro", quote(word))));
    };
    let name = name.to_ascii_lowercase();
    let by_number = || name.parse::<u32>().ok().filter(|&n| n < 32 && !name.starts_with('+'));
    MIPS_REGS
        .iter()
        .position(|r| *r == name)
        .map(|i| i as u32)
        .or_else(by_number)
        .ok_or_else(|| bad(&format!("registro desconocido '{}'", quote(word))))
}

fn mips_imm16(op: &Operand) -> R<u32> {
    let hint = "; el inmediato tiene 16 bits con signo";
    Ok(op.ranged(i16::MIN as i128, i16::MAX as i128, hint)? & 0xFFFF)
}

pub(super) fn is_mnemonic(w: &str) -> bool {
    MIPS_OTHERS.contains(&w) || MIPS_R.iter().any(|r| r.0 == w)
}

fn r_type(funct: u32, rd: u32, rs: u32, rt: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | funct
}

fn i_type(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | imm
}

impl Enc<'_, '_> {
    pub(super) fn mips(&self) -> R<u32> {
        let m = self.mnemonic.to_ascii_lowercase();
        if let Some(&(name, funct)) = MIPS_R.iter().find(|r| r.0 == m) {
            let [rd, rs, rt] = self.operands(&format!("{name} $rd, $rs, $rt"))?;
            let (rd, rs) = (mips_reg(&rd)?, mips_reg(&rs)?);
            if rt.word().is_none() {
                let msg = "el tercer operando debe ser un registro; con inmediatos solo existe addi";
                return Err(rt.err("ASM_UNKNOWN_REGISTER", msg));
            }
            return Ok(r_type(funct, rd, rs, mips_reg(&rt)?));
        }
        match m.as_str() {
            "nop" => self.operands::<0>("nop").map(|_| 0),
            "addi" => {
                let [rt, rs, imm] = self.operands("addi $rt, $rs, inmediato")?;
                Ok(i_type(0x08, mips_reg(&rs)?, mips_reg(&rt)?, mips_imm16(&imm)?))
            }
            "li" => {
                let [rt, imm] = self.operands("li $rt, inmediato")?;
                Ok(i_type(0x08, 0, mips_reg(&rt)?, mips_imm16(&imm)?))
            }
            "move" => {
                let [rd, rs] = self.operands("move $rd, $rs")?;
                Ok(r_type(0x20, mips_reg(&rd)?, mips_reg(&rs)?, 0))
            }
            "lw" | "sw" => {
                let [rt, mem] = self.operands(&format!("{m} $rt, desplazamiento($rs)"))?;
                let rt = mips_reg(&rt)?;
                let (base, off) = self.base_offset(&mem, "$registro), p. ej. 8($t0)")?;
                let rs = mips_reg(&base)?;
                let mut imm = 0;
                if let Some(off) = off {
                    imm = mips_imm16(&off)?;
                    self.check_aligned(&off)?;
                }
                Ok(i_type(if m == "lw" { 0x23 } else { 0x2B }, rs, rt, imm))
            }
            "beq" | "bne" => {
                let [rs, rt, dest] = self.operands(&format!("{m} $rs, $rt, destino"))?;
                let (rs, rt) = (mips_reg(&rs)?, mips_reg(&rt)?);
                let off = self.branch_offset(dest, self.addr.wrapping_add(4), 16)?;
                Ok(i_type(if m == "beq" { 0x04 } else { 0x05 }, rs, rt, off))
            }
            "b" => {
                let [dest] = self.operands("b destino")?;
                Ok(i_type(0x04, 0, 0, self.branch_offset(dest, self.addr.wrapping_add(4), 16)?))
            }
            "j" => {
                let [dest] = self.operands("j destino")?;
                let t = self.target(dest)?;
                if (t ^ self.addr.wrapping_add(4)) >> 28 != 0 {
                    return Err(dest.err("ASM_BRANCH_RANGE", "j solo alcanza la misma región de 256 MiB"));
                }
                Ok(0x02 << 26 | t >> 2 & 0x03FF_FFFF)
            }
            _ => Err(self.unsupported(MIPS_HINTS, "add sub and or slt addi lw sw beq bne j nop, li, move y b")),
        }
    }
}

pub(super) fn disassemble(w: u32, addr: u32) -> Option<String> {
    let reg = |sh: u32| format!("${}", MIPS_REGS[(w >> sh & 31) as usize]);
    let (rs, rt) = (reg(21), reg(16));
    let imm = w as u16 as i16;
    let branch = addr.wrapping_add(4).wrapping_add((imm as i32 as u32) << 2);
    Some(match w >> 26 {
        _ if w == 0 => "nop".into(),
        0 if w >> 6 & 31 == 0 => {
            let (name, _) = MIPS_R.iter().find(|r| r.1 == w & 63)?;
            format!("{name} {}, {rs}, {rt}", reg(11))
        }
        0x02 => format!("j 0x{:08x}", (addr.wrapping_add(4) & 0xF000_0000) | (w & 0x03FF_FFFF) << 2),
        0x04 => format!("beq {rs}, {rt}, 0x{branch:08x}"),
        0x05 => format!("bne {rs}, {rt}, 0x{branch:08x}"),
        0x08 => format!("addi {rt}, {rs}, {imm}"),
        0x23 if imm % 4 == 0 => format!("lw {rt}, {imm}({rs})"),
        0x2B if imm % 4 == 0 => format!("sw {rt}, {imm}({rs})"),
        _ => return None,
    })
}
