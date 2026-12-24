use super::rv32i::is_mnemonic;
use super::*;
use Isa::Rv32i;

fn words(text: &str) -> Vec<u32> {
    assemble(Rv32i, text, 4096).unwrap_or_else(|e| panic!("{text}: {}", e[0])).words
}
fn first_error(text: &str) -> Diagnostic {
    assemble(Rv32i, text, 4096).expect_err(text).remove(0)
}

/// Palabras calculadas a mano con los formatos R/I/S/B/U/J del manual de RISC-V (vol. I, RV32I).
#[test]
fn reference_encodings() {
    for (text, word) in [
        ("add t0, t1, t2", 0x0073_02B3),
        ("add x31, x30, x29", 0x01DF_0FB3),
        ("ADD fp, S0, X8", 0x0084_0433),
        ("sub s0, s1, s2", 0x4124_8433),
        ("and a0, a1, a2", 0x00C5_F533),
        ("or t3, t4, ra", 0x001E_EE33),
        ("slt a0, s3, s4", 0x0149_A533),
        ("addi sp, sp, -16", 0xFF01_0113),
        ("addi t0, zero, 2047", 0x7FF0_0293),
        ("addi x5, x6, -2048", 0x8003_0293),
        ("lw a0, 32(s3)", 0x0209_A503),
        ("lw x1, (x2)", 0x0001_2083),
        ("sw a0, 32(s3)", 0x02A9_A023),
        ("sw t0, -4(sp)", 0xFE51_2E23),
        ("sw t6, 0xFC(zero)", 0x0FF0_2E23),
        ("beq t0, t1, .", 0x0062_8063),
        ("beq a0, a1, 16", 0x00B5_0863),
        ("bne x1, x2, 4092", 0x7E20_9EE3),
        ("bne s11, tp, 2048", 0x004D_90E3),
        ("lui a0, 0x12345", 0x1234_5537),
        ("lui t6, 0xFFFFF", 0xFFFF_FFB7),
        ("jal ra, 0", 0x0000_00EF),
        ("jal zero, 2048", 0x0010_006F),
        ("jal x1, 0xFF7FC", 0x7FCF_F0EF),
        ("jal 0", 0x0000_00EF),
        ("jalr ra, 8(t0)", 0x0082_80E7),
        ("jalr x0, -4(ra)", 0xFFC0_8067),
        ("jalr x0, ra, -4", 0xFFC0_8067),
        ("jalr t0", 0x0002_80E7),
        ("nop", 0x0000_0013),
        ("mv a0, s0", 0x0004_0513),
        ("li a0, -1", 0xFFF0_0513),
        ("li a0, 0xFFFFFFFF", 0xFFF0_0513),
        ("li t0, 0xFC", 0x0FC0_0293),
        ("neg a0, a1", 0x40B0_0533),
        ("beqz a0, 8", 0x0005_0463),
        ("bnez s1, 12", 0x0004_9663),
        ("j 4", 0x0040_006F),
        ("call 0", 0x0000_00EF),
        ("jr t0", 0x0002_8067),
        ("ret", 0x0000_8067),
    ] {
        assert_eq!(words(text), [word], "{text}: {:08x?}", words(text));
    }
    // Saltos hacia atrás: desplazamientos de -4 y -8.
    assert_eq!(words("a: nop\nbeq zero, zero, a\nj a")[1..], [0xFE00_0EE3, 0xFF9F_F06F]);
}

#[test]
fn abi_names_match_numbers() {
    let abi = "zero ra sp gp tp t0 t1 t2 s0 s1 a0 a1 a2 a3 a4 a5 a6 a7 s2 s3 s4 s5 s6 s7 s8 s9 s10 s11 t3 t4 t5 t6";
    for (n, name) in abi.split(' ').enumerate() {
        assert_eq!(words(&format!("mv {name}, x{n}")), [(n << 15 | n << 7 | 0x13) as u32], "{name}");
    }
    assert_eq!(words("mv fp, fp"), words("mv x8, s0"));
}

/// `li` deja el valor exacto, y las etiquetas que lo siguen cuentan sus dos palabras.
#[test]
fn li_expansion() {
    assert_eq!(words("li a0, 0x12345678"), [0x1234_5537, 0x6785_0513]);
    // Parte baja negativa: lui compensa con una unidad más.
    assert_eq!(words("li a0, 0x12345FFF"), [0x1234_6537, 0xFFF5_0513]);
    assert_eq!(words("li t0, 0x7FFFFFFF"), [0x8000_02B7, 0xFFF2_8293]);
    let mut rnd = tests::xorshift(7);
    let edges = [0, 1, 2047, 2048, 4095, 4096, 0x7FFF_F7FF, 0x7FFF_F800, 0x8000_0000, 0xFFFF_F7FF, 0xFFFF_F800];
    for v in edges.into_iter().chain((0..2000).map(|i| rnd() >> (i % 32))) {
        let text = if v % 2 == 0 { format!("li x9, {v:#x}") } else { format!("li x9, {}", v as i32) };
        let x9 = words(&text).iter().fold(0u32, |x9, w| match w & 0xFFF {
            0x4B7 => w & 0xFFFF_F000,
            0x493 => {
                let rs1 = if w >> 15 & 31 == 9 { x9 } else { 0 };
                rs1.wrapping_add((*w as i32 >> 20) as u32)
            }
            other => panic!("{other:x}"),
        });
        assert_eq!(x9, v, "{text}");
        assert_eq!(words(&text).len(), if (-2048..2048).contains(&(v as i32)) { 1 } else { 2 }, "{text}");
    }
    let src = "li t0, 5\nLI t1, 0xF_FFFF\nb: li t2, -2049 # dos\nc: j b\n.word 1, 2\nd: beqz t0, c";
    let p = assemble(Rv32i, src, 9).unwrap();
    assert_eq!((p.labels["b"], p.labels["c"], p.labels["d"]), (12, 20, 32));
    assert_eq!(p.lines, [1, 2, 2, 3, 3, 4, 5, 5, 6]);
    assert_eq!((p.words[5], p.words[8]), (0xFF9F_F06F, 0xFE02_8AE3));
    assert_eq!(assemble(Rv32i, src, 8).unwrap_err()[0].code, "ASM_TOO_LONG");
    assert_eq!(assemble(Rv32i, "nop\n li t0, 4096", 2).unwrap_err()[0].line, Some(2));
}

#[test]
fn branch_ranges() {
    let far = |jump: &str, n: usize| format!("{jump}\n{}fin: nop", "nop\n".repeat(n));
    // beq: hasta +4094 bytes, es decir, 1023 instrucciones hacia delante y 1024 hacia atrás.
    assert!(assemble(Rv32i, &far("beqz a0, fin", 1022), 4096).is_ok());
    assert_eq!(first_error(&far("beqz a0, fin", 1023)).code, "ASM_BRANCH_RANGE");
    let back = |n: usize| format!("a: {}bne a0, a1, a", "nop\n".repeat(n));
    assert!(assemble(Rv32i, &back(1024), 4096).is_ok());
    assert_eq!(first_error(&back(1025)).code, "ASM_BRANCH_RANGE");
    assert!(assemble(Rv32i, &far("j fin", 1023), 4096).is_ok());
    assert_eq!(words("j 0xFFFFC"), [0x7FDF_F06F]);
    assert_eq!(first_error("j 0x100000").code, "ASM_BRANCH_RANGE");
}

#[test]
fn errors_have_position_and_advice() {
    for (src, code, pos, text) in [
        ("nop\n  xor t0, t1, t2", "ASM_UNKNOWN_MNEMONIC", "2:3", "(a or b) - (a and b)"),
        ("andi t0, t0, 1", "ASM_UNKNOWN_MNEMONIC", "1:1", "con li"),
        ("slli t0, t0, 2", "ASM_UNKNOWN_MNEMONIC", "1:1", "multiplica por 2"),
        ("srai t0, t0, 2", "ASM_UNKNOWN_MNEMONIC", "1:1", "desplazamientos"),
        ("blt t0, t1, 0", "ASM_UNKNOWN_MNEMONIC", "1:1", "slt t0, a0, a1 y bnez"),
        ("bgeu t0, t1, 0", "ASM_UNKNOWN_MNEMONIC", "1:1", "con signo"),
        ("lb t0, 0(sp)", "ASM_UNKNOWN_MNEMONIC", "1:1", "palabras completas"),
        ("ecall", "ASM_UNKNOWN_MNEMONIC", "1:1", "fin: j fin"),
        ("mul t0, t0, t1", "ASM_UNKNOWN_MNEMONIC", "1:1", "suma repetidamente"),
        ("divu t0, t0, t1", "ASM_UNKNOWN_MNEMONIC", "1:1", "resta repetidamente"),
        ("la t0, datos", "ASM_UNKNOWN_MNEMONIC", "1:1", "usa li"),
        ("move t0, t1", "ASM_UNKNOWN_MNEMONIC", "1:1", "usa mv"),
        ("foo", "ASM_UNKNOWN_MNEMONIC", "1:1", "se admiten add sub"),
        ("add t0, t1", "ASM_OPERANDS", "1:1", "add rd, rs1, rs2"),
        ("jal", "ASM_OPERANDS", "1:1", "jal rd, destino"),
        ("add t0, t1, 5", "ASM_UNKNOWN_REGISTER", "1:13", "solo existe addi"),
        ("add $t0, t1, t1", "ASM_UNKNOWN_REGISTER", "1:5", "sin '$'"),
        ("add t0, x32, t1", "ASM_UNKNOWN_REGISTER", "1:9", "x0..x31"),
        ("add t0, x+1, t1", "ASM_UNKNOWN_REGISTER", "1:9", "registro"),
        ("mv s12, t0", "ASM_UNKNOWN_REGISTER", "1:4", "s0..s11"),
        ("addi t0, t0, 2048", "ASM_IMM_RANGE", "1:14", "con li"),
        ("addi t0, t0, -2049", "ASM_IMM_RANGE", "1:14", "12 bits"),
        ("li t0, 0x100000000", "ASM_IMM_RANGE", "1:8", "32 bits"),
        ("li t0, fin\nfin: nop", "ASM_SYNTAX", "1:8", "no 'fin'"),
        ("lui t0, 0x100000", "ASM_IMM_RANGE", "1:9", "20 bits"),
        ("lw t0, 6(t1)", "ASM_MISALIGNED", "1:8", "múltiplo de 4"),
        ("sw t0, 4096(t1)", "ASM_IMM_RANGE", "1:8", "12 bits"),
        ("lw t0, t1", "ASM_SYNTAX", "1:8", "8(sp)"),
        ("j 6", "ASM_MISALIGNED", "1:3", "múltiplo de 4"),
        ("bucle: j bucel", "ASM_UNDEFINED_LABEL", "1:10", "'bucle'"),
        ("a: nop\na: nop", "ASM_DUPLICATE_LABEL", "2:1", "línea 1"),
        ("add t0 t1, t2", "ASM_SYNTAX", "1:8", "falta una coma"),
        ("addi t0, zero, #5", "ASM_SYNTAX", "1:16", "en RISC-V inicia"),
        ("nop;", "ASM_SYNTAX", "1:4", "sobra ';'"),
        ("bucle addi t0, t0, 1", "ASM_SYNTAX", "1:1", "falta ':'"),
        (".data", "ASM_UNKNOWN_MNEMONIC", "1:1", ".word"),
    ] {
        let e = first_error(src);
        let at = format!("{}:{}", e.line.unwrap_or(0), e.col.unwrap_or(0));
        assert_eq!((e.code.as_str(), at.as_str()), (code, pos), "{src}: {e}");
        assert!(e.message.contains(text), "{src}: {e}");
    }
    assert_eq!(words(".text\n.globl main\nmain: nop // uno\nj . # dos"), [0x13, 0x6F]);
}

#[test]
fn disassembly_text() {
    for (word, addr, text) in [
        (0x0000_0013, 0, "nop"),
        (0xFE0E_12E3, 0x2C, "bne t3, zero, 0x00000010"),
        (0x0000_006F, 0x30, "jal zero, 0x00000030"),
        (0x0000_8067, 0, "jalr zero, 0(ra)"),
        (0x0E50_2E23, 0, "sw t0, 252(zero)"),
        (0xFFC1_2503, 0, "lw a0, -4(sp)"),
        (0x1234_5537, 0, "lui a0, 0x12345"),
        // mul, slli, y un destino que no es múltiplo de 4.
        (0x0273_02B3, 0, ".word 0x027302b3"),
        (0x0022_9293, 0, ".word 0x00229293"),
        (0x0020_006F, 0, ".word 0x0020006f"),
        (0, 0, ".word 0x00000000"),
    ] {
        assert_eq!(disassemble(Rv32i, word, addr), text);
    }
}

/// Desensamblar y volver a ensamblar reproduce cualquier palabra, sea o no del subconjunto.
#[test]
fn disassembly_round_trips() {
    let mut rnd = tests::xorshift(0x5EED_1234);
    let mut known = 0;
    for i in 0..40_000 {
        let mut w = rnd();
        if i % 2 == 1 {
            // Se fuerza a parecer del subconjunto.
            let (op, funct3) = [(0x33, 0), (0x13, 0), (3, 2), (0x23, 2), (0x63, 1), (0x37, 5), (0x6F, 3), (0x67, 0)]
                [rnd() as usize % 8];
            w = w & !0x707F | funct3 << 12 | op;
            if op == 0x33 {
                w &= 0x41FF_FFFF;
            }
        }
        let at = rnd() as usize % 8;
        let text = disassemble(Rv32i, w, at as u32 * 4);
        known += !text.starts_with(".word") as usize;
        assert_eq!(words(&format!("{}{text}", "nop\n".repeat(at)))[at], w, "{w:08x} -> {text}");
    }
    assert!(known > 10_000, "{known}");
}

#[test]
fn random_text_never_panics() {
    let mut rnd = tests::xorshift(41);
    let parts = [
        "add",
        "li",
        "LI",
        "jalr",
        "jal",
        "sw",
        "beqz",
        "t0",
        "x31",
        "zero",
        "(",
        ")",
        ",",
        "-",
        "+",
        "0x",
        "9",
        "4096",
        ":",
        ".word",
        " ",
        " ",
        "\n",
        "ñ",
        "#",
        "99999999999999999999",
        "$",
        "_",
        ".",
        "f",
    ];
    for _ in 0..20_000 {
        let text: String = (0..12).map(|_| parts[rnd() as usize % parts.len()]).collect();
        let _ = assemble(Rv32i, &text, 8);
    }
}

#[test]
fn every_mnemonic_is_known() {
    for m in "nop addi li mv neg lw sw beq bne beqz bnez lui j jal jalr jr call ret add sub and or slt".split(' ') {
        assert!(is_mnemonic(m), "{m}");
        assert!(!matches!(assemble(Rv32i, m, 8), Err(e) if e[0].code == "ASM_UNKNOWN_MNEMONIC"), "{m}");
    }
}
