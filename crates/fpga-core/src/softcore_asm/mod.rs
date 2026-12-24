//! Mini-ensamblador y desensamblador para los *soft-cores* de los ejemplos.
//!
//! Las codificaciones son las reales de MIPS32, ARM (A32) y RISC-V (RV32I), limitadas al subconjunto que
//! ejecutan `05_mini_mips32.v`, `06_mini_arm32.v` y `10_mini_rv32i.v`. El programa empieza en la dirección 0.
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
//! **RV32I** (comentarios `#` y `//`; registros `x0..x31` o sus nombres del ABI):
//! `add sub and or slt rd, rs1, rs2` · `addi rd, rs1, imm12` · `lw rd, off(rs1)` · `sw rs2, off(rs1)` ·
//! `beq`/`bne rs1, rs2, destino` · `lui rd, imm20` · `jal rd, destino` · `jalr rd, off(rs1)` · pseudo: `nop`,
//! `mv rd, rs`, `li rd, imm32` (2 palabras si no cabe en 12 bits), `neg rd, rs`, `beqz`/`bnez rs, destino`,
//! `j destino`, `jal destino`, `call destino`, `jr rs`, `jalr rs`, `ret`.
//!
//! En todos: etiquetas `nombre:`, `.word v, v...`, números en decimal, `0x` o `0b`, y como destino de
//! salto una etiqueta, `.` (la propia instrucción) o una dirección absoluta en bytes. `.text` y `.globl`/`.global` se aceptan y se
//! ignoran: solo hay una sección de código.

use crate::board::{closest, quote};
use crate::error::{DResult, Diagnostic, Loc, Stage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod arm;
mod mips;
mod rv32i;

/// Tamaño máximo del fuente.
pub const MAX_ASM_BYTES: usize = 256 * 1024;
const MAX_DIAGS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Isa {
    Mips,
    Arm,
    Rv32i,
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
        Isa::Mips | Isa::Rv32i => &["#", "//"],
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
    /// Separa `desplazamiento(registro)`; el desplazamiento es opcional.
    fn base_offset(&self, mem: &Operand<'a, 't>, example: &str) -> R<(Operand<'a, 't>, Option<Operand<'a, 't>>)> {
        let open = mem.toks.iter().position(|t| t.tok == Tok::Punct('('));
        let (Some(open), Some(Token { tok: Tok::Punct(')'), .. })) = (open, mem.toks.last()) else {
            return Err(mem.err("ASM_SYNTAX", format!("se esperaba desplazamiento({example}")));
        };
        let reg = mem.sub(&mem.toks[open + 1..mem.toks.len() - 1]);
        Ok((reg, (open > 0).then(|| mem.sub(&mem.toks[..open]))))
    }
    fn encode(&self, isa: Isa) -> R<Vec<u32>> {
        match isa {
            Isa::Mips => Ok(vec![self.mips()?]),
            Isa::Arm => Ok(vec![self.arm()?]),
            Isa::Rv32i => self.rv32i(),
        }
    }
}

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
        if let (Isa::Mips | Isa::Rv32i, Some(t)) = (isa, toks.iter().find(|t| t.tok == Tok::Punct(';'))) {
            let msg = "sobra ';': las líneas no se terminan con él y los comentarios empiezan por '#'";
            diags.push(err("ASM_SYNTAX", line, t.col, msg));
            continue;
        }
        if let (Isa::Mips | Isa::Rv32i, Some(Tok::Punct(','))) = (isa, toks.last().map(|t| t.tok)) {
            if let Some(at) = text.find('#') {
                let arch = if isa == Isa::Mips { "MIPS" } else { "RISC-V" };
                let msg = format!("los inmediatos se escriben sin '#', que en {arch} inicia un comentario");
                diags.push(err("ASM_SYNTAX", line, text[..at].chars().count() as u32 + 1, msg));
                continue;
            }
        }
        let is_data = is_directive(&[".word"]);
        let commas = toks.iter().filter(|t| t.tok == Tok::Punct(',')).count();
        let size = match isa {
            _ if is_data => commas + 1,
            Isa::Rv32i => rv32i::size(&toks, line),
            Isa::Mips | Isa::Arm => 1,
        };
        if count + size > max_words {
            // Las etiquetas que quedan sin leer parecerían no estar definidas: no se sigue.
            diags.push(too_long(max_words, line, first.col));
            return Err(diags);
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
        Isa::Mips => mips::is_mnemonic(&word.to_ascii_lowercase()),
        Isa::Arm => arm::is_mnemonic(&word.to_ascii_uppercase()),
        Isa::Rv32i => rv32i::is_mnemonic(&word.to_ascii_lowercase()),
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
    enc.encode(isa)
}

/// Texto de una instrucción situada en `addr`. Lo que queda fuera del subconjunto se muestra como
/// `.word 0x...`, de modo que volver a ensamblar el resultado da siempre la misma palabra.
pub fn disassemble(isa: Isa, word: u32, addr: u32) -> String {
    match isa {
        Isa::Mips => mips::disassemble(word, addr),
        Isa::Arm => arm::disassemble(word, addr),
        Isa::Rv32i => rv32i::disassemble(word, addr),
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
use {
    arm::{ARM_CONDS, ARM_DP},
    mips::MIPS_R,
};

#[cfg(test)]
mod rv32i_tests;
#[cfg(test)]
mod tests;
