//! Mini-ensamblador y desensamblador para los *soft-cores* de los ejemplos.
//!
//! Las codificaciones son las reales de MIPS32 y ARM (A32), limitadas al subconjunto que ejecutan
//! `05_mini_mips32.v` y `06_mini_arm32.v`. El programa empieza en la dirección 0.
//!
//! **MIPS** (comentarios `#` y `//`; sin *delay slots*: la instrucción que sigue a un salto tomado no se
//! ejecuta):
//! `add sub and or slt rd, rs, rt` · `addi rt, rs, imm16` · `lw`/`sw rt, off(rs)` ·
//! `beq`/`bne rs, rt, destino` · `j destino` · `nop` · pseudo: `move rd, rs`, `li rt, imm16`, `b destino`.
//!
//! **ARM** (comentarios `;`, `@`, `//` y `#` a principio de línea; no distingue mayúsculas):
//! `ADD SUB AND ORR rd, rn, op2` · `MOV rd, op2` · `CMP rn, op2` · `LDR`/`STR rd, [rn{, #±imm12}]` ·
//! `B destino` · `NOP`, con `op2` = registro o `#0..#255`. Todas admiten la condición `EQ NE MI PL AL` y
//! las aritmético-lógicas y `MOV`, el sufijo `S` (`SUBS`, `ADDEQ`, `MOVSNE`...).
//!
//! En ambos: etiquetas `nombre:`, `.word v, v...`, números en decimal, `0x` o `0b`, y como destino de
//! salto una etiqueta, `.` (la propia instrucción) o una dirección absoluta en bytes. `.text` y `.globl`/`.global` se aceptan y se
//! ignoran: solo hay una sección de código.

use crate::board::{closest, quote};
use crate::error::{DResult, Diagnostic, Loc, Stage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tamaño máximo del fuente.
pub const MAX_ASM_BYTES: usize = 256 * 1024;
const MAX_DIAGS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Isa {
    Mips,
    Arm,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Program {
    pub words: Vec<u32>,
    /// Línea del fuente (desde 1) que generó cada palabra.
    pub lines: Vec<u32>,
    /// Columna, en esa línea, de la instrucción o del número que la generó.
    pub cols: Vec<u32>,
    /// Etiqueta → dirección en bytes.
    pub labels: BTreeMap<String, u32>,
}

impl Program {
    /// Comprueba que cargarlo en una memoria de `width` bits no la borra ni recorta ninguna palabra.
    /// Errores: `ASM_EMPTY` y `ASM_WIDTH`.
    pub fn check_loadable(&self, width: u32) -> DResult<()> {
        if self.words.is_empty() {
            let msg = "el programa está vacío: escribe al menos una palabra (la memoria no se ha modificado)";
            return Err(vec![err("ASM_EMPTY", 0, 0, msg)]);
        }
        let max = u32::try_from((1u64 << width.min(32)) - 1).unwrap_or(u32::MAX);
        let wide = self.words.iter().zip(self.lines.iter().zip(&self.cols)).filter(|(&w, _)| w > max);
        let diags: Vec<Diagnostic> = wide
            .take(MAX_DIAGS)
            .map(|(w, (&line, &col))| {
                let unit = if width == 1 { "bit" } else { "bits" };
                let msg = format!("0x{w:X} no cabe en una palabra de {width} {unit}: el máximo es 0x{max:X}");
                err("ASM_WIDTH", line, col, msg)
            })
            .collect();
        if diags.is_empty() {
            Ok(())
        } else {
            Err(diags)
        }
    }
}

type R<T> = Result<T, Diagnostic>;

fn err(code: &str, line: u32, col: u32, msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error(Stage::Asm, code, msg, Loc::new(line, col))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a> {
    /// Mnemónico, registro, etiqueta o directiva.
    Word(&'a str),
    Num(u64),
    /// Número mal escrito o que no cabe en 64 bits.
    BadNum(&'a str),
    Punct(char),
}

#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    tok: Tok<'a>,
    col: u32,
}

/// Parte de la línea anterior al comentario.
fn strip_comment(isa: Isa, line: &str) -> &str {
    if isa == Isa::Arm && line.trim_start().starts_with('#') {
        return "";
    }
    let marks: &[&str] = match isa {
        Isa::Mips => &["#", "//"],
        Isa::Arm => &[";", "@", "//"],
    };
    let cut = marks.iter().filter_map(|m| line.find(m)).min().unwrap_or(line.len());
    &line[..cut]
}

fn number(text: &str) -> Tok<'_> {
    let clean = text.replace('_', "").to_ascii_lowercase();
    let v = match (clean.strip_prefix("0x"), clean.strip_prefix("0b")) {
        (Some(h), _) => u64::from_str_radix(h, 16),
        (_, Some(b)) => u64::from_str_radix(b, 2),
        _ => clean.parse(),
    };
    v.map_or(Tok::BadNum(text), Tok::Num)
}

fn lex(code: &str) -> Vec<Token<'_>> {
    let is_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '$');
    let mut out = Vec::new();
    let mut it = (1u32..).zip(code.char_indices()).peekable();
    while let Some((col, (at, c))) = it.next() {
        if c.is_whitespace() {
            continue;
        }
        if !is_word(c) {
            out.push(Token { tok: Tok::Punct(c), col });
            continue;
        }
        let mut end = at + c.len_utf8();
        while let Some((_, (i, d))) = it.next_if(|&(_, (_, d))| is_word(d)) {
            end = i + d.len_utf8();
        }
        let text = &code[at..end];
        let tok = if c.is_ascii_digit() { number(text) } else { Tok::Word(text) };
        out.push(Token { tok, col });
    }
    out
}

/// Entero con signo explícito (`-0` es distinto de `0` en los desplazamientos de ARM).
#[derive(Debug, Clone, Copy)]
struct Imm {
    neg: bool,
    abs: u64,
}

impl Imm {
    fn value(self) -> i128 {
        let v = self.abs as i128;
        if self.neg {
            -v
        } else {
            v
        }
    }
}

/// Un operando: sus símbolos y la columna donde empieza.
#[derive(Debug, Clone, Copy)]
struct Operand<'a, 't> {
    toks: &'t [Token<'a>],
    line: u32,
    col: u32,
}

impl<'a, 't> Operand<'a, 't> {
    fn err(&self, code: &str, msg: impl Into<String>) -> Diagnostic {
        err(code, self.line, self.col, msg)
    }
    fn sub(&self, toks: &'t [Token<'a>]) -> Self {
        Operand { toks, line: self.line, col: toks.first().map_or(self.col, |t| t.col) }
    }
    fn word(&self) -> Option<&'a str> {
        match self.toks {
            [Token { tok: Tok::Word(w), .. }] => Some(w),
            _ => None,
        }
    }
    fn number(&self) -> R<Imm> {
        let (neg, rest) = match self.toks {
            [Token { tok: Tok::Punct('-'), .. }, rest @ ..] => (true, rest),
            [Token { tok: Tok::Punct('+'), .. }, rest @ ..] => (false, rest),
            all => (false, all),
        };
        match rest {
            [Token { tok: Tok::Num(abs), .. }] => Ok(Imm { neg, abs: *abs }),
            [Token { tok: Tok::BadNum(t), .. }] => {
                Err(self.err("ASM_SYNTAX", format!("número no válido: '{}'", quote(t))))
            }
            [Token { tok: Tok::Word(w), .. }] => {
                let msg =
                    format!("se esperaba un número y no '{}' (las etiquetas solo son destinos de salto)", quote(w));
                Err(self.err("ASM_SYNTAX", msg))
            }
            _ => Err(self.err("ASM_SYNTAX", "se esperaba un número")),
        }
    }
    /// Número dentro de `lo..=hi`, devuelto en complemento a dos.
    fn ranged(&self, lo: i128, hi: i128, hint: &str) -> R<u32> {
        let v = self.number()?.value();
        if v < lo || v > hi {
            return Err(self.err("ASM_IMM_RANGE", format!("{v} está fuera de rango ({lo} a {hi}){hint}")));
        }
        Ok(v as u32)
    }
}

/// Sentencia con su dirección ya asignada.
struct Stmt<'a> {
    toks: Vec<Token<'a>>,
    line: u32,
    addr: u32,
}

/// Contexto para codificar una sentencia.
struct Enc<'a, 't> {
    mnemonic: &'a str,
    col: u32,
    line: u32,
    addr: u32,
    ops: Vec<Operand<'a, 't>>,
    labels: &'t BTreeMap<String, u32>,
}

const ARM_SHIFTS: [&str; 4] = ["LSL", "LSR", "ASR", "ROR"];
const MISSING_COMMA: &str = "falta una coma antes de este operando";

/// Dos operandos seguidos sin nada en medio: falta una coma, o el texto es un comentario mal marcado.
fn check_separators(toks: &[Token], line: u32) -> R<()> {
    let atom = |t: Tok| matches!(t, Tok::Word(_) | Tok::Num(_) | Tok::BadNum(_));
    for (i, w) in toks.windows(2).enumerate() {
        let (left, right) = (w[0].tok, w[1]);
        let msg = match right.tok {
            Tok::Punct('#') if atom(left) && matches!(toks.get(i + 2).map(|t| t.tok), Some(Tok::Word(_))) => {
                "un comentario al final de la línea empieza por ';', '@' o '//'"
            }
            _ if matches!(left, Tok::Word(w) if ARM_SHIFTS.contains(&w.to_ascii_uppercase().as_str())) => {
                "los operandos con desplazamiento (LSL #n) no están disponibles: usa instrucciones ADD"
            }
            Tok::Punct('#') if atom(left) => MISSING_COMMA,
            Tok::Punct('[') if matches!(left, Tok::Word(_)) => MISSING_COMMA,
            t if atom(left) && atom(t) => MISSING_COMMA,
            _ => continue,
        };
        return Err(err("ASM_SYNTAX", line, right.col, msg));
    }
    Ok(())
}

/// Separa los operandos por las comas que no están entre corchetes o paréntesis.
fn split_operands<'a, 't>(toks: &'t [Token<'a>], line: u32) -> R<Vec<Operand<'a, 't>>> {
    let mut out = Vec::new();
    if toks.is_empty() {
        return Ok(out);
    }
    check_separators(toks, line)?;
    let mut depth = 0u32;
    let mut start = 0;
    for i in 0..=toks.len() {
        match toks.get(i).map(|t| t.tok) {
            Some(Tok::Punct('[' | '(')) => depth += 1,
            Some(Tok::Punct(']' | ')')) => depth = depth.saturating_sub(1),
            Some(Tok::Punct(',')) if depth == 0 => {}
            Some(_) => continue,
            None => {}
        }
        if i < toks.len() && toks[i].tok != Tok::Punct(',') {
            continue;
        }
        let part = &toks[start..i];
        let col = part.first().or(toks.get(i)).or(toks.last()).map_or(1, |t| t.col);
        if part.is_empty() {
            return Err(err("ASM_SYNTAX", line, col, "falta un operando junto a la coma"));
        }
        out.push(Operand { toks: part, line, col });
        start = i + 1;
    }
    Ok(out)
}

impl<'a, 't> Enc<'a, 't> {
    fn operands<const N: usize>(&self, usage: &str) -> R<[Operand<'a, 't>; N]> {
        <[Operand; N]>::try_from(self.ops.as_slice()).map_err(|_| {
            let n = self.ops.len();
            let plural = if N == 1 { "" } else { "s" };
            let msg = format!("'{}' lleva {N} operando{plural} y se han escrito {n}; uso: {usage}", self.mnemonic);
            err("ASM_OPERANDS", self.line, self.col, msg)
        })
    }
    /// Instrucción que no existe en el subconjunto: cómo hacer lo mismo o, si no se conoce, `list`.
    fn unsupported(&self, hints: &[(&[&str], &str)], list: &str) -> Diagnostic {
        let name = self.mnemonic.to_ascii_uppercase();
        if let Some((_, hint)) = hints.iter().find(|(names, _)| names.contains(&name.as_str())) {
            return self.unknown(&format!(": este procesador no la tiene; {hint}"));
        }
        self.unknown(&format!("; se admiten {list}"))
    }
    fn unknown(&self, extra: &str) -> Diagnostic {
        let msg = format!("instrucción desconocida '{}'{extra}", quote(self.mnemonic));
        err("ASM_UNKNOWN_MNEMONIC", self.line, self.col, msg)
    }
    /// Dirección absoluta en bytes de una etiqueta o un número, siempre múltiplo de 4.
    fn target(&self, op: Operand<'a, 't>) -> R<u32> {
        if let Some(name) = op.word() {
            if name == "." {
                return Ok(self.addr);
            }
            return self.labels.get(name).copied().ok_or_else(|| {
                let hint = closest(name, self.labels.keys().map(String::as_str))
                    .map_or(String::new(), |c| format!("; ¿querías decir '{}'?", quote(c)));
                op.err("ASM_UNDEFINED_LABEL", format!("la etiqueta '{}' no está definida{hint}", quote(name)))
            });
        }
        let v = op.ranged(0, u32::MAX as i128, "")?;
        if v % 4 != 0 {
            return Err(op.err("ASM_MISALIGNED", format!("la dirección de salto {v:#x} no es múltiplo de 4")));
        }
        Ok(v)
    }
    /// Desplazamiento en palabras de `op` respecto a `base`, comprobando que cabe en `bits` con signo.
    fn branch_offset(&self, op: Operand<'a, 't>, base: u32, bits: u32) -> R<u32> {
        let off = (self.target(op)?.wrapping_sub(base) as i32) >> 2;
        let limit = 1i32 << (bits - 1);
        if off < -limit || off >= limit {
            return Err(op.err("ASM_BRANCH_RANGE", format!("el destino está demasiado lejos ({off} instrucciones)")));
        }
        Ok(off as u32 & ((1 << bits) - 1))
    }
    fn check_aligned(&self, op: &Operand<'a, 't>) -> R<()> {
        let off = op.number()?.value();
        if off % 4 != 0 {
            let msg = format!("el desplazamiento {off} no es múltiplo de 4 (solo se accede a palabras completas)");
            return Err(op.err("ASM_MISALIGNED", msg));
        }
        Ok(())
    }
    fn encode(&self, isa: Isa) -> R<u32> {
        match isa {
            Isa::Mips => self.mips(),
            Isa::Arm => self.arm(),
        }
    }
}

// ---------------------------------------------------------------------------------------------- MIPS

const MIPS_REGS: [&str; 32] = [
    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2",
    "s3", "s4", "s5", "s6", "s7", "t8", "t9", "k0", "k1", "gp", "sp", "fp", "ra",
];
/// Instrucciones de tipo R: nombre y campo `funct`.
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
const MIPS_R: [(&str, u32); 5] = [("add", 0x20), ("sub", 0x22), ("and", 0x24), ("or", 0x25), ("slt", 0x2A)];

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

fn r_type(funct: u32, rd: u32, rs: u32, rt: u32) -> u32 {
    rs << 21 | rt << 16 | rd << 11 | funct
}

fn i_type(op: u32, rs: u32, rt: u32, imm: u32) -> u32 {
    op << 26 | rs << 21 | rt << 16 | imm
}

impl Enc<'_, '_> {
    fn mips(&self) -> R<u32> {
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
                let open = mem.toks.iter().position(|t| t.tok == Tok::Punct('('));
                let (Some(open), Some(Token { tok: Tok::Punct(')'), .. })) = (open, mem.toks.last()) else {
                    return Err(mem.err("ASM_SYNTAX", "se esperaba desplazamiento($registro), p. ej. 8($t0)"));
                };
                let rs = mips_reg(&mem.sub(&mem.toks[open + 1..mem.toks.len() - 1]))?;
                let off = mem.sub(&mem.toks[..open]);
                let mut imm = 0;
                if open > 0 {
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

fn mips_disassemble(w: u32, addr: u32) -> Option<String> {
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

// ----------------------------------------------------------------------------------------------- ARM

const ARM_REGS: [&str; 16] =
    ["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp", "lr", "pc"];
/// Proceso de datos: nombre y `opcode`.
const ARM_DP: [(&str, u32); 6] =
    [("AND", 0b0000), ("SUB", 0b0010), ("ADD", 0b0100), ("CMP", 0b1010), ("ORR", 0b1100), ("MOV", 0b1101)];
const ARM_OTHERS: [&str; 4] = ["LDR", "STR", "NOP", "B"];
const ARM_CONDS: [(&str, u32); 5] = [("EQ", 0), ("NE", 1), ("MI", 4), ("PL", 5), ("AL", 14)];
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
    fn arm(&self) -> R<u32> {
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

fn arm_disassemble(w: u32, addr: u32) -> Option<String> {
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

// ------------------------------------------------------------------------------------------- Interfaz

/// Los editores de Windows anteponen una marca invisible que contaría como columna o como palabra.
fn without_bom(src: &str) -> &str {
    src.strip_prefix('\u{feff}').unwrap_or(src)
}

fn check_size(src: &str) -> DResult<()> {
    if src.len() > MAX_ASM_BYTES {
        let msg = format!("el programa supera el máximo de {} KiB de texto", MAX_ASM_BYTES / 1024);
        return Err(vec![err("ASM_TOO_LONG", 0, 0, msg)]);
    }
    Ok(())
}

fn too_long(max_words: usize, line: u32, col: u32) -> Diagnostic {
    let msg = format!("el programa no cabe: la memoria de instrucciones tiene {max_words} palabras");
    err("ASM_TOO_LONG", line, col, msg)
}

/// Ensambla `src`. Errores: `ASM_SYNTAX`, `ASM_UNKNOWN_MNEMONIC`, `ASM_UNKNOWN_REGISTER`, `ASM_OPERANDS`,
/// `ASM_IMM_RANGE`, `ASM_MISALIGNED`, `ASM_BRANCH_RANGE`, `ASM_DUPLICATE_LABEL`, `ASM_UNDEFINED_LABEL` y
/// `ASM_TOO_LONG` (más de `max_words` palabras).
pub fn assemble(isa: Isa, src: &str, max_words: usize) -> DResult<Program> {
    check_size(src)?;
    let mut diags = Vec::new();
    let mut labels: BTreeMap<String, u32> = BTreeMap::new();
    let mut label_lines: BTreeMap<&str, u32> = BTreeMap::new();
    let mut stmts: Vec<Stmt> = Vec::new();
    // Primera pasada: etiquetas y direcciones. `count` no puede desbordar: el fuente está acotado.
    let mut count = 0usize;
    for (line, text) in (1u32..).zip(without_bom(src).lines()) {
        let mut toks = lex(strip_comment(isa, text));
        // Miles de etiquetas en una línea: se avanza un índice en vez de vaciar el vector por delante.
        let mut skip = 0;
        while let [Token { tok: first, col }, Token { tok: Tok::Punct(':'), .. }, ..] = toks[skip..] {
            if diags.len() >= MAX_DIAGS {
                break;
            }
            match first {
                Tok::Word(name) if !name.starts_with(['$', '.']) => {
                    if let Some(prev) = label_lines.insert(name, line) {
                        let msg = format!("la etiqueta '{}' ya se definió en la línea {prev}", quote(name));
                        diags.push(err("ASM_DUPLICATE_LABEL", line, col, msg));
                    } else {
                        labels.insert(name.to_string(), (count * 4) as u32);
                    }
                }
                _ => diags.push(err("ASM_SYNTAX", line, col, "nombre de etiqueta no válido")),
            }
            skip += 2;
        }
        toks.drain(..skip);
        let Some(first) = toks.first() else { continue };
        let is_directive =
            |names: &[&str]| matches!(first.tok, Tok::Word(w) if names.contains(&w.to_ascii_lowercase().as_str()));
        if is_directive(&[".text", ".globl", ".global"]) {
            continue;
        }
        if let (Isa::Mips, Some(t)) = (isa, toks.iter().find(|t| t.tok == Tok::Punct(';'))) {
            let msg = "sobra ';': las líneas no se terminan con él y los comentarios empiezan por '#'";
            diags.push(err("ASM_SYNTAX", line, t.col, msg));
            continue;
        }
        if let (Isa::Mips, Some(Tok::Punct(','))) = (isa, toks.last().map(|t| t.tok)) {
            if let Some(at) = text.find('#') {
                let msg = "los inmediatos se escriben sin '#', que en MIPS inicia un comentario";
                diags.push(err("ASM_SYNTAX", line, text[..at].chars().count() as u32 + 1, msg));
                continue;
            }
        }
        let is_data = is_directive(&[".word"]);
        let commas = toks.iter().filter(|t| t.tok == Tok::Punct(',')).count();
        let size = if is_data { commas + 1 } else { 1 };
        if count + size > max_words {
            diags.push(too_long(max_words, line, first.col));
            break;
        }
        if diags.len() >= MAX_DIAGS {
            break;
        }
        stmts.push(Stmt { toks, line, addr: (count * 4) as u32 });
        count += size;
    }

    let mut prog = Program::default();
    for st in &stmts {
        if diags.len() >= MAX_DIAGS {
            break;
        }
        match encode_stmt(isa, st, &labels) {
            Ok(words) => {
                let total = prog.words.len() + words.len();
                prog.lines.resize(total, st.line);
                prog.cols.resize(total, st.toks[0].col);
                prog.words.extend(words);
            }
            Err(d) => diags.push(d),
        }
    }
    if !diags.is_empty() {
        diags.sort_by_key(|d| (d.line, d.col));
        return Err(diags);
    }
    prog.labels = labels;
    Ok(prog)
}

fn is_mnemonic(isa: Isa, word: &str) -> bool {
    match isa {
        Isa::Mips => {
            let w = word.to_ascii_lowercase();
            MIPS_OTHERS.contains(&w.as_str()) || MIPS_R.iter().any(|r| r.0 == w)
        }
        Isa::Arm => {
            let w = word.to_ascii_uppercase();
            ARM_OTHERS.contains(&w.as_str()) || ARM_DP.iter().any(|d| d.0 == w)
        }
    }
}

fn encode_stmt(isa: Isa, st: &Stmt, labels: &BTreeMap<String, u32>) -> R<Vec<u32>> {
    let (mnemonic, col, rest) = match st.toks.as_slice() {
        [Token { tok: Tok::Word(m), col }, rest @ ..] => (*m, *col, rest),
        other => {
            let col = other.first().map_or(1, |t| t.col);
            return Err(err("ASM_SYNTAX", st.line, col, "se esperaba una instrucción o una etiqueta"));
        }
    };
    if let Some(Token { tok: Tok::Word(next), .. }) = rest.first() {
        // `bucle addi $t0, ...`; pero `beq add, ...` puede saltar a una etiqueta con ese nombre.
        if !is_mnemonic(isa, mnemonic) && !mnemonic.starts_with('.') && is_mnemonic(isa, next) && rest.len() > 1 {
            let msg = format!("falta ':' detrás de la etiqueta '{}'", quote(mnemonic));
            return Err(err("ASM_SYNTAX", st.line, col, msg));
        }
    }
    let ops = split_operands(rest, st.line)?;
    if mnemonic.eq_ignore_ascii_case(".word") {
        if ops.is_empty() {
            return Err(err("ASM_OPERANDS", st.line, col, ".word necesita al menos un valor"));
        }
        return ops.iter().map(|o| o.ranged(i32::MIN as i128, u32::MAX as i128, "; son 32 bits")).collect();
    }
    if mnemonic.starts_with('.') {
        let msg = format!("directiva desconocida '{}': no hay secciones de datos (la memoria de datos se rellena desde el programa); \
             solo existe .word", quote(mnemonic));
        return Err(err("ASM_UNKNOWN_MNEMONIC", st.line, col, msg));
    }
    let enc = Enc { mnemonic, col, line: st.line, addr: st.addr, ops, labels };
    Ok(vec![enc.encode(isa)?])
}

/// Texto de una instrucción situada en `addr`. Lo que queda fuera del subconjunto se muestra como
/// `.word 0x...`, de modo que volver a ensamblar el resultado da siempre la misma palabra.
pub fn disassemble(isa: Isa, word: u32, addr: u32) -> String {
    match isa {
        Isa::Mips => mips_disassemble(word, addr),
        Isa::Arm => arm_disassemble(word, addr),
    }
    .unwrap_or_else(|| format!(".word 0x{word:08x}"))
}

/// Lee código máquina en hexadecimal: palabras separadas por espacios, comas o saltos de línea, con `0x`,
/// `_` y `.word` opcionales y comentarios `#`, `//` y `;`.
pub fn parse_hex(src: &str, max_words: usize) -> DResult<Program> {
    check_size(src)?;
    let mut prog = Program::default();
    let mut diags = Vec::new();
    'lines: for (line, text) in (1u32..).zip(without_bom(src).lines()) {
        let cut = ["#", "//", ";"].iter().filter_map(|m| text.find(m)).min().unwrap_or(text.len());
        let mut col = 1u32;
        for raw in text[..cut].split(|c: char| c.is_whitespace() || c == ',') {
            let at = col;
            col = col.saturating_add(raw.chars().count() as u32 + 1);
            if raw.is_empty() || raw.eq_ignore_ascii_case(".word") {
                continue;
            }
            if prog.words.len() >= max_words {
                diags.push(too_long(max_words, line, at));
                break 'lines;
            }
            let clean = raw.replace('_', "");
            let digits = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")).unwrap_or(&clean);
            let ok = (1..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit());
            match u32::from_str_radix(digits, 16) {
                Ok(w) if ok => {
                    prog.words.push(w);
                    prog.lines.push(line);
                    prog.cols.push(at);
                }
                _ => {
                    let msg = format!("'{}' no es una palabra hexadecimal de hasta 8 dígitos", quote(raw));
                    diags.push(err("ASM_SYNTAX", line, at, msg));
                    if diags.len() >= MAX_DIAGS {
                        break 'lines;
                    }
                }
            }
        }
    }
    if diags.is_empty() {
        Ok(prog)
    } else {
        Err(diags)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Isa::*;

    fn one(isa: Isa, text: &str) -> u32 {
        let p = assemble(isa, text, 64).unwrap_or_else(|e| panic!("{text}: {}", e[0]));
        assert_eq!(p.words.len(), 1, "{text}");
        p.words[0]
    }
    /// `(código, línea, columna)` del primer error.
    fn fails(isa: Isa, text: &str) -> (String, u32, u32) {
        let e = assemble(isa, text, 64).expect_err(text);
        (e[0].code.clone(), e[0].line.unwrap_or(0), e[0].col.unwrap_or(0))
    }

    /// Palabras de referencia calculadas a mano con los formatos R/I/J del manual de MIPS32.
    #[test]
    fn mips_reference_encodings() {
        for (text, word) in [
            ("add $t0, $t1, $t2", 0x012A_4020),
            ("sub $s0, $s1, $s2", 0x0232_8022),
            ("and $v0, $a0, $a1", 0x0085_1024),
            ("or $t8, $t9, $ra", 0x033F_C025),
            ("slt $t0, $s3, $s4", 0x0274_402A),
            ("ADDI $29, $29, -8", 0x23BD_FFF8),
            ("addi $t0, $zero, 0x7fff", 0x2008_7FFF),
            ("lw $t0, 32($s3)", 0x8E68_0020),
            ("sw $t0, -4($sp)", 0xAFA8_FFFC),
            ("lw $1, ($2)", 0x8C41_0000),
            ("beq $t0, $t1, 0x0", 0x1109_FFFF),
            ("bne $zero, $at, 16", 0x1401_0003),
            ("j 0x0040", 0x0800_0010),
            ("nop", 0),
            ("li $a0, -1", 0x2004_FFFF),
            ("move $a0, $s0", 0x0200_2020),
            ("b 4", 0x1000_0000),
        ] {
            assert_eq!(one(Mips, text), word, "{text}: {:08x}", one(Mips, text));
        }
    }

    /// Palabras de referencia calculadas a mano con los formatos A32 del *ARM Architecture Reference Manual*.
    #[test]
    fn arm_reference_encodings() {
        for (text, word) in [
            ("ADD r0, r1, r2", 0xE081_0002),
            ("adds r3, r3, #1", 0xE293_3001),
            ("SUB sp, sp, #16", 0xE24D_D010),
            ("SUBS r2, r2, #1", 0xE252_2001),
            ("AND r4, r5, #0xFF", 0xE205_40FF),
            ("ORRS r6, r7, r8", 0xE197_6008),
            ("MOV pc, lr", 0xE1A0_F00E),
            ("MOVS r0, #0", 0xE3B0_0000),
            ("MOVNE r0, #1", 0x13A0_0001),
            ("ADDEQS r1, r1, r1", 0x0091_1001),
            ("ADDSEQ r1, r1, r1", 0x0091_1001),
            ("CMP r3, #10", 0xE353_000A),
            ("CMP r3, r12", 0xE153_000C),
            ("LDR r0, [r1]", 0xE591_0000),
            ("LDR r0, [r1, #4]", 0xE591_0004),
            ("STR r2, [sp, #-4]", 0xE50D_2004),
            ("strpl r2, [r0, #+4092]", 0x5580_2FFC),
            ("B 0", 0xEAFF_FFFE),
            ("BEQ 8", 0x0A00_0000),
            ("bne 0x10", 0x1A00_0002),
            ("BMI 0", 0x4AFF_FFFE),
            ("BPL 0", 0x5AFF_FFFE),
            ("NOP", 0xE1A0_0000),
        ] {
            assert_eq!(one(Arm, text), word, "{text}: {:08x}", one(Arm, text));
        }
    }

    #[test]
    fn labels_lines_and_comments() {
        let src = "# inicio\n\na: b2: addi $t0, $zero, 1 // uno\n  .word 1, -1, 0xFFFF_FFFF\nñu:\n bne $t0, $0, a\n j ñu\nfin:";
        let p = assemble(Mips, src, 6).unwrap();
        assert_eq!(p.words, vec![0x2008_0001, 1, u32::MAX, u32::MAX, 0x1500_FFFB, 0x0800_0004]);
        assert_eq!(p.lines, vec![3, 4, 4, 4, 6, 7]);
        let labels: Vec<_> = p.labels.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(labels, vec![("a", 0), ("b2", 0), ("fin", 24), ("ñu", 16)]);
        let p = assemble(Arm, "# nota\nx: MOV r0, #1 ; uno\n B x @ dos\n B y // tres\ny:", 8).unwrap();
        assert_eq!(p.words, vec![0xE3A0_0001, 0xEAFF_FFFD, 0xEAFF_FFFF]);
        assert_eq!(assemble(Arm, "", 0).unwrap(), Program::default());
    }

    #[test]
    fn errors_have_code_and_position() {
        let f = |isa, text: &str| {
            let (c, l, k) = fails(isa, text);
            format!("{c} {l}:{k}")
        };
        assert_eq!(f(Mips, "nop\n  mul $t0, $t1, $t2"), "ASM_UNKNOWN_MNEMONIC 2:3");
        assert_eq!(f(Mips, "add $t0, $t1"), "ASM_OPERANDS 1:1");
        assert_eq!(f(Mips, "add $t0, $t1, 5"), "ASM_UNKNOWN_REGISTER 1:15");
        assert_eq!(f(Mips, "add $t0, $x1, $t1"), "ASM_UNKNOWN_REGISTER 1:10");
        assert_eq!(f(Mips, "add $32, $t1, $t1"), "ASM_UNKNOWN_REGISTER 1:5");
        assert_eq!(f(Mips, "addi $t0, $t0, 32768"), "ASM_IMM_RANGE 1:16");
        assert_eq!(f(Mips, "addi $t0, $t0, 0xZZ"), "ASM_SYNTAX 1:16");
        assert_eq!(f(Mips, "addi $t0, , 1"), "ASM_SYNTAX 1:11");
        assert_eq!(f(Mips, "addi $t0, $t0, 1,"), "ASM_SYNTAX 1:17");
        assert_eq!(f(Mips, "lw $t0, 6($t1)"), "ASM_MISALIGNED 1:9");
        assert_eq!(f(Mips, "lw $t0, 4[$t1]"), "ASM_SYNTAX 1:9");
        assert_eq!(f(Mips, "lw $t0, )("), "ASM_SYNTAX 1:9");
        assert_eq!(f(Mips, "j 6"), "ASM_MISALIGNED 1:3");
        assert_eq!(f(Mips, "j 0x10000000"), "ASM_BRANCH_RANGE 1:3");
        assert_eq!(f(Mips, "b 0x100000"), "ASM_BRANCH_RANGE 1:3");
        assert_eq!(f(Mips, "bucle: j bucel"), "ASM_UNDEFINED_LABEL 1:10");
        assert_eq!(f(Mips, "a: nop\na: nop"), "ASM_DUPLICATE_LABEL 2:1");
        assert_eq!(f(Mips, "$t0: nop"), "ASM_SYNTAX 1:1");
        assert_eq!(f(Mips, "5"), "ASM_SYNTAX 1:1");
        assert_eq!(f(Mips, ".data"), "ASM_UNKNOWN_MNEMONIC 1:1");
        assert_eq!(f(Mips, ".word"), "ASM_OPERANDS 1:1");
        assert_eq!(f(Mips, ".word 0x100000000"), "ASM_IMM_RANGE 1:7");
        assert_eq!(f(Arm, "MOV r0, #256"), "ASM_IMM_RANGE 1:9");
        assert_eq!(f(Arm, "MOV r0, #-1"), "ASM_IMM_RANGE 1:9");
        assert_eq!(f(Arm, "MOV r0, 5"), "ASM_SYNTAX 1:9");
        assert_eq!(f(Arm, "LDR r0, =1000"), "ASM_SYNTAX 1:9");
        assert_eq!(f(Arm, "LDR r0, [r1, r2]"), "ASM_SYNTAX 1:9");
        assert_eq!(f(Arm, "LDR r0, [r1, #4]!"), "ASM_SYNTAX 1:9");
        assert_eq!(f(Arm, "LDR r0, [r1], #4"), "ASM_OPERANDS 1:1");
        assert_eq!(f(Arm, "LDR r0, [r1, #2]"), "ASM_MISALIGNED 1:14");
        assert_eq!(f(Arm, "LDR r0, [r1, #4096]"), "ASM_IMM_RANGE 1:14");
        assert_eq!(f(Arm, "CMPS r0, r1"), "ASM_UNKNOWN_MNEMONIC 1:1");
        assert_eq!(f(Arm, "BLT 0"), "ASM_UNKNOWN_MNEMONIC 1:1");
        assert_eq!(f(Arm, "ADD r0, r16, r1"), "ASM_UNKNOWN_REGISTER 1:9");
        let e = assemble(Arm, "BLT 0", 4).unwrap_err();
        assert!(e[0].message.contains("indicadores C o V"));
        let e = assemble(Mips, "bucle: j bucel", 4).unwrap_err();
        assert!(e[0].message.contains("¿querías decir 'bucle'?"));
    }

    #[test]
    fn student_mistakes_get_specific_advice() {
        let cases = [
            (Mips, "add $t0 $t1, $t2", "1:9", "falta una coma"),
            (Mips, "add $t0, $t1, $t2;", "1:18", "sobra ';'"),
            (Mips, "addi $t0, $zero, #5", "1:18", "sin '#'"),
            (Mips, "addiu $t0, $t0, 1", "1:1", "usa addi"),
            (Mips, "blt $t0, $t1, 0", "1:1", "slt"),
            (Mips, "loop addi $t0, $t0, 1", "1:1", "falta ':'"),
            (Mips, "lw $t0, v($zero)\nv: nop", "1:9", "no 'v'"),
            (Mips, "lw $t0, 4[$sp]", "1:9", "8($t0)"),
            (Mips, "j a b", "1:5", "falta una coma"),
            (Arm, "MOV r0 #1", "1:8", "falta una coma"),
            (Arm, "LDR r0 [r1]", "1:8", "falta una coma"),
            (Arm, "MOV r0, #1 # uno", "1:12", "';'"),
            (Arm, "ADD r0, r1, r2, LSL #2", "1:21", "desplazamiento"),
            (Arm, "LDR r0, =1000", "1:9", "=constante"),
            (Arm, "BL f\nf: NOP", "1:1", "MOV lr, pc"),
            (Arm, "B", "1:1", "lleva 1 operando y"),
        ];
        for (isa, src, pos, text) in cases {
            let e = assemble(isa, src, 9).unwrap_err();
            assert_eq!(format!("{}:{}", e[0].line.unwrap(), e[0].col.unwrap()), pos, "{src}: {}", e[0]);
            assert!(e.len() == 1 && e[0].message.contains(text), "{src}: {}", e[0]);
        }
        let p = assemble(Mips, ".text\n.globl main\nmain: nop\nj .", 9).unwrap();
        assert_eq!((p.words, p.labels["main"]), (vec![0, 0x0800_0001], 0));
        assert_eq!(assemble(Arm, ".global x\nx: NOP\nB .", 9).unwrap().words[1], 0xEAFF_FFFE);
    }

    #[test]
    fn length_limits() {
        assert_eq!(assemble(Mips, "nop\nnop\nnop", 3).unwrap().words.len(), 3);
        let e = assemble(Mips, "nop\nnop\n nop", 2).unwrap_err();
        assert_eq!((e[0].code.as_str(), e[0].line, e[0].col), ("ASM_TOO_LONG", Some(3), Some(2)));
        assert!(assemble(Arm, ".word 1,2,3", 2).is_err());
        assert_eq!(assemble(Arm, &" ".repeat(MAX_ASM_BYTES + 1), 9).unwrap_err()[0].line, None);
        assert_eq!(assemble(Arm, &"bad\n".repeat(5000), 9999).unwrap_err().len(), MAX_DIAGS);
        let deep = format!("LDR r0, {}", "[".repeat(200_000));
        assert!(assemble(Arm, &deep, 9).is_err());
    }

    fn xorshift(mut s: u32) -> impl FnMut() -> u32 {
        move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        }
    }

    /// Desensamblar y volver a ensamblar reproduce cualquier palabra, sea o no del subconjunto.
    #[test]
    fn disassembly_round_trips() {
        let mut rnd = xorshift(0x1234_5678);
        let mut known = [0usize; 2];
        for i in 0..40_000 {
            let r = rnd();
            for (k, isa) in [Mips, Arm].into_iter().enumerate() {
                // La mitad de las palabras se fuerzan a parecer del subconjunto.
                let w = match (i % 2, isa) {
                    (0, _) => r,
                    (_, Mips) => {
                        let op = [0u32, 2, 4, 5, 8, 0x23, 0x2B][rnd() as usize % 7];
                        let w = op << 26 | r & 0x03FF_FFFF;
                        if op == 0 {
                            w & !0x7FF | MIPS_R[rnd() as usize % 5].1
                        } else {
                            w
                        }
                    }
                    (_, Arm) => {
                        let cond = ARM_CONDS[rnd() as usize % 5].1 << 28;
                        match rnd() % 4 {
                            0 => cond | 0xA << 24 | r & 0xFF_FFFF,
                            1 => cond | 5 << 24 | r & 0x9F_FFFC,
                            2 => cond | 1 << 25 | ARM_DP[rnd() as usize % 6].1 << 21 | r & 0x1F_F0FF,
                            _ => cond | ARM_DP[rnd() as usize % 6].1 << 21 | r & 0x1F_F00F,
                        }
                    }
                };
                let at = rnd() as usize % 8;
                let text = disassemble(isa, w, at as u32 * 4);
                known[k] += !text.starts_with(".word") as usize;
                let src = format!("{}{text}", "nop\n".repeat(at));
                let p = assemble(isa, &src, 16).unwrap_or_else(|e| panic!("{text}: {}", e[0]));
                assert_eq!(p.words[at], w, "{w:08x} -> {text} -> {:08x}", p.words[at]);
            }
        }
        assert!(known.iter().all(|&k| k > 15_000), "{known:?}");
    }

    #[test]
    fn disassembly_text() {
        assert_eq!(disassemble(Mips, 0x1500_FFFB, 16), "bne $t0, $zero, 0x00000000");
        assert_eq!(disassemble(Mips, 0x0800_0010, 0), "j 0x00000040");
        assert_eq!(disassemble(Mips, 0xFFFF_FFFF, 0), ".word 0xffffffff");
        assert_eq!(disassemble(Arm, 0x0252_2001, u32::MAX), "SUBSEQ r2, r2, #1");
        assert_eq!(disassemble(Arm, 0xE50D_2000, 0), "STR r2, [sp, #-0]");
        assert_eq!(disassemble(Arm, 0xEAFF_FFFE, 0x20), "B 0x00000020");
    }

    #[test]
    fn hex_programs() {
        let p = parse_hex("0x2008_0001, FFFFFFFF # c\n\n.word 0xA // d\n 7;x", 4).unwrap();
        assert_eq!(p.words, vec![0x2008_0001, u32::MAX, 10, 7]);
        assert_eq!(p.lines, vec![1, 1, 3, 4]);
        let e = parse_hex("12 xyz\n123456789 0x +1", 9).unwrap_err();
        let pos: Vec<_> = e.iter().map(|d| (d.line.unwrap(), d.col.unwrap())).collect();
        assert_eq!(pos, vec![(1, 4), (2, 1), (2, 11), (2, 14)]);
        assert_eq!(parse_hex("1 2 3", 2).unwrap_err()[0].code, "ASM_TOO_LONG");
    }

    #[test]
    fn loadable_programs() {
        let p = parse_hex("7 8\n 0xFFFFFFFF", 4).unwrap();
        assert_eq!((p.check_loadable(32), p.check_loadable(64)), (Ok(()), Ok(())));
        let pos = |w| p.check_loadable(w).unwrap_err().iter().map(|d| (d.line, d.col)).collect::<Vec<_>>();
        assert_eq!(pos(3), vec![(Some(1), Some(3)), (Some(2), Some(2))]);
        assert_eq!(pos(31), vec![(Some(2), Some(2))]);
        let p = assemble(Mips, "a: nop\n  .word 1, 2", 8).unwrap();
        assert_eq!((p.lines, p.cols), (vec![1, 2, 2], vec![4, 3, 3]));
        assert_eq!(Program::default().check_loadable(8).unwrap_err()[0].code, "ASM_EMPTY");
    }

    #[test]
    fn random_text_never_panics() {
        let mut rnd = xorshift(99);
        let parts = [
            "add",
            "LDR",
            "b",
            "$t0",
            "r1",
            "[",
            "]",
            "(",
            ")",
            ",",
            "#",
            "-",
            "0x",
            "9",
            ":",
            ".word",
            " ",
            "\n",
            "ñ",
            "=",
            "99999999999999999999",
            "!",
            "$",
            "_",
            ".",
            "B",
            "S",
            "EQ",
        ];
        for _ in 0..20_000 {
            let text: String = (0..12).map(|_| parts[rnd() as usize % parts.len()]).collect();
            let _ = (assemble(Mips, &text, 8), assemble(Arm, &text, 8), parse_hex(&text, 8));
        }
    }
}
