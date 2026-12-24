//! ARM (A32): subconjunto de `06_mini_arm32.v`.

use super::*;

const ARM_REGS: [&str; 16] =
    ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr", "pc"];
/// Proceso de datos: nombre y `opcode`.
pub(super) const ARM_DP: [(&str, u32); 6] =
    [("AND", 0b0000), ("SUB", 0b0010), ("ADD", 0b0100), ("CMP", 0b1010), ("ORR", 0b1100), ("MOV", 0b1101)];
const ARM_OTHERS: [&str; 4] = ["LDR", "STR", "NOP", "B"];
pub(super) const ARM_CONDS: [(&str, u32); 5] = [("EQ", 0), ("NE", 1), ("MI", 4), ("PL", 5), ("AL", 14)];
/// Condiciones reales que dependen de los indicadores C y V, ausentes en el mini-ARM.
const ARM_CONDS_CV: [&str; 12] = ["CS", "HS", "CC", "LO", "VS", "VC", "HI", "LS", "GE", "LT", "GT", "LE"];
/// Lo mismo que `MIPS_HINTS`.
const ARM_HINTS: &[(&[&str], &str)] = &[
    (&["CMPS"], "CMP ya actualiza los indicadores"),
    (&["MVN", "RSB"], "resta desde cero: MOV r1, #0 y SUB r0, r1, r0"),
    (&["LSL", "MUL"], "suma repetidamente: ADD r0, r0, r0 multiplica por 2"),
    (&["EOR"], "a EOR b es (a ORR b) - (a AND b)"),
    (&["TST", "TEQ", "CMN"], "usa CMP, o ANDS sobre un registro libre"),
    (&["LDRB", "STRB", "LDRH", "STRH"], "solo se accede a palabras completas con LDR y STR"),
    (&["BL", "BLX"], "para llamar escribe MOV lr, pc y, justo después, B destino"),
    (&["BX"], "para volver escribe MOV pc, lr"),
    (&["PUSH", "POP", "STMFD", "LDMFD"], "guarda y recupera cada registro con STR y LDR"),
    (&["SWI", "SVC", "HALT"], "para terminar, salta siempre al mismo sitio: fin: B fin"),
];
const ARM_AL: u32 = 14;
const NO_LITERAL: &str = "'=constante' no está disponible; usa MOV y ADD para construir constantes";
const ARM_NOP: u32 = 0x01A0_0000;

pub(super) fn is_mnemonic(w: &str) -> bool {
    ARM_OTHERS.contains(&w) || ARM_DP.iter().any(|d| d.0 == w)
}

fn arm_reg(op: &Operand) -> R<u32> {
    let bad = |what: String| op.err("ASM_UNKNOWN_REGISTER", format!("{what}: los registros son r0..r12, sp, lr y pc"));
    let Some(word) = op.word() else { return Err(bad("se esperaba un registro".into())) };
    let w = word.to_ascii_lowercase();
    let w = match w.as_str() {
        "r13" => "sp",
        "r14" => "lr",
        "r15" => "pc",
        "fp" => "r11",
        "ip" => "r12",
        other => other,
    };
    let found = ARM_REGS.iter().position(|r| *r == w);
    found.map(|i| i as u32).ok_or_else(|| bad(format!("registro desconocido '{}'", quote(word))))
}

/// Operando precedido de `#`.
fn arm_hash<'a, 't>(op: &Operand<'a, 't>) -> Option<Operand<'a, 't>> {
    match op.toks {
        [Token { tok: Tok::Punct('#'), .. }, rest @ ..] => Some(Operand { toks: rest, ..*op }),
        _ => None,
    }
}

/// Segundo operando de proceso de datos con el bit I: registro o `#0..#255`.
fn arm_op2(op: &Operand) -> R<u32> {
    if let Some(imm) = arm_hash(op) {
        let hint = if imm.number()?.neg {
            "; para valores negativos resta: MOV r0, #0 y después SUB r0, r0, #n"
        } else {
            "; construye constantes mayores con varias instrucciones, p. ej. 400 = MOV r0, #200 y ADD r0, r0, r0"
        };
        return Ok(1 << 25 | imm.ranged(0, 255, hint)?);
    }
    match op.toks.first().map(|t| t.tok) {
        Some(Tok::Num(_) | Tok::BadNum(_) | Tok::Punct('-' | '+')) => {
            Err(op.err("ASM_SYNTAX", "los inmediatos se escriben con '#', p. ej. #10"))
        }
        Some(Tok::Punct('=')) => Err(op.err("ASM_SYNTAX", NO_LITERAL)),
        _ => arm_reg(op),
    }
}

/// Descompone `ADDSEQ` en operación, sufijo S y condición (S y condición, en cualquier orden).
fn arm_suffix(rest: &str, allow_s: bool) -> Option<(bool, u32)> {
    let cond = |c: &str| ARM_CONDS.iter().find(|x| x.0 == c).map(|x| x.1);
    if rest.is_empty() {
        return Some((false, ARM_AL));
    }
    if let Some(c) = cond(rest) {
        return Some((false, c));
    }
    let other = rest.strip_prefix('S').or_else(|| rest.strip_suffix('S')).filter(|_| allow_s)?;
    if other.is_empty() {
        Some((true, ARM_AL))
    } else {
        cond(other).map(|c| (true, c))
    }
}

impl Enc<'_, '_> {
    pub(super) fn arm(&self) -> R<u32> {
        let m = self.mnemonic.to_ascii_uppercase();
        let bases = ARM_DP.iter().map(|d| d.0).chain(ARM_OTHERS);
        for base in bases {
            let Some(rest) = m.strip_prefix(base) else { continue };
            let is_dp = ARM_DP.iter().any(|d| d.0 == base);
            if let Some((s, cond)) = arm_suffix(rest, is_dp && base != "CMP") {
                return Ok(cond << 28 | self.arm_body(base, s)?);
            }
            if ARM_CONDS_CV.contains(&rest) {
                return Err(self.unknown(&format!(
                    ": la condición {rest} necesita los indicadores C o V, que no existen aquí; usa EQ, NE, MI o PL"
                )));
            }
        }
        let list = "ADD SUB AND ORR MOV CMP LDR STR B NOP con S y condiciones EQ NE MI PL";
        Err(self.unsupported(ARM_HINTS, list))
    }

    /// Todo salvo el campo de condición.
    fn arm_body(&self, base: &str, s: bool) -> R<u32> {
        let m = self.mnemonic;
        if let Some(&(_, opcode)) = ARM_DP.iter().find(|d| d.0 == base) {
            let (rd, rn, op2, s) = match base {
                "MOV" => {
                    let [rd, op2] = self.operands(&format!("{m} rd, op2"))?;
                    (arm_reg(&rd)?, 0, op2, s)
                }
                "CMP" => {
                    let [rn, op2] = self.operands(&format!("{m} rn, op2"))?;
                    (0, arm_reg(&rn)?, op2, true)
                }
                _ => {
                    let [rd, rn, op2] = self.operands(&format!("{m} rd, rn, op2"))?;
                    (arm_reg(&rd)?, arm_reg(&rn)?, op2, s)
                }
            };
            return Ok(opcode << 21 | (s as u32) << 20 | rn << 16 | rd << 12 | arm_op2(&op2)?);
        }
        match base {
            "NOP" => self.operands::<0>("NOP").map(|_| ARM_NOP),
            "B" => {
                let [dest] = self.operands(&format!("{m} destino"))?;
                Ok(0b1010 << 24 | self.branch_offset(dest, self.addr.wrapping_add(8), 24)?)
            }
            _ => {
                let [rd, mem] = self.operands(&format!("{m} rd, [rn, #desplazamiento]"))?;
                let rd = arm_reg(&rd)?;
                let shape =
                    || mem.err("ASM_SYNTAX", "se esperaba [rn] o [rn, #desplazamiento], sin '!' ni registro índice");
                if matches!(mem.toks.first(), Some(Token { tok: Tok::Punct('='), .. })) {
                    return Err(mem.err("ASM_SYNTAX", NO_LITERAL));
                }
                let [Token { tok: Tok::Punct('['), .. }, inner @ .., Token { tok: Tok::Punct(']'), .. }] = mem.toks
                else {
                    return Err(shape());
                };
                let parts = split_operands(inner, self.line)?;
                let (rn, imm) = match parts[..] {
                    [rn] => (rn, Imm { neg: false, abs: 0 }),
                    [rn, off] => {
                        let off = arm_hash(&off).ok_or_else(shape)?;
                        let imm = off.number()?;
                        off.ranged(-4095, 4095, "")?;
                        self.check_aligned(&off)?;
                        (rn, imm)
                    }
                    _ => return Err(shape()),
                };
                let up = !imm.neg as u32;
                let load = (base == "LDR") as u32;
                Ok(0b0101 << 24 | up << 23 | load << 20 | arm_reg(&rn)? << 16 | rd << 12 | imm.abs as u32)
            }
        }
    }
}

pub(super) fn disassemble(w: u32, addr: u32) -> Option<String> {
    let cond = match ARM_CONDS.iter().find(|c| c.1 == w >> 28)? {
        ("AL", _) => "",
        (name, _) => name,
    };
    let reg = |sh: u32| ARM_REGS[(w >> sh & 15) as usize];
    let (rn, rd) = (reg(16), reg(12));
    let s = w >> 20 & 1 == 1;
    if w & 0x0FFF_FFFF == ARM_NOP {
        return Some(format!("NOP{cond}"));
    }
    match w >> 24 & 15 {
        0b1010 => {
            let off = ((w << 8) as i32 >> 6) as u32;
            Some(format!("B{cond} 0x{:08x}", addr.wrapping_add(8).wrapping_add(off)))
        }
        0b0101 if w >> 21 & 3 == 0 && w & 3 == 0 => {
            let name = if s { "LDR" } else { "STR" };
            let off = match (w >> 23 & 1, w & 0xFFF) {
                (1, 0) => String::new(),
                (1, n) => format!(", #{n}"),
                (_, n) => format!(", #-{n}"),
            };
            Some(format!("{name}{cond} {rd}, [{rn}{off}]"))
        }
        0..=3 => {
            let &(name, _) = ARM_DP.iter().find(|d| d.1 == w >> 21 & 15)?;
            let op2 = match w >> 25 & 1 {
                1 if w >> 8 & 15 == 0 => format!("#{}", w & 255),
                0 if w >> 4 & 255 == 0 => reg(0).to_string(),
                _ => return None,
            };
            let suffix = if s && name != "CMP" { "S" } else { "" };
            match name {
                "MOV" if w >> 16 & 15 == 0 => Some(format!("MOV{suffix}{cond} {rd}, {op2}")),
                "CMP" if s && w >> 12 & 15 == 0 => Some(format!("CMP{cond} {rn}, {op2}")),
                "MOV" | "CMP" => None,
                _ => Some(format!("{name}{suffix}{cond} {rd}, {rn}, {op2}")),
            }
        }
        _ => None,
    }
}
