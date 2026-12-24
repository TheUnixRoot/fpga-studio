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
    let src =
        "# inicio\n\na: b2: addi $t0, $zero, 1 // uno\n  .word 1, -1, 0xFFFF_FFFF\nñu:\n bne $t0, $0, a\n j ñu\nfin:";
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

pub(super) fn xorshift(mut s: u32) -> impl FnMut() -> u32 {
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
                (0, _) | (_, Rv32i) => r,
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
