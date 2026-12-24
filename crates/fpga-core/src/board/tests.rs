use super::auto::FreePins;
use super::pcf::MAX_DIAGS;
use super::vga::rgb888;
use super::*;
use crate::error::{Diagnostic, Loc};
use crate::netlist::TopPort;

fn port(name: &str, dir: PortDir, first: NetId, width: u32) -> TopPort {
    TopPort { name: name.into(), dir, nets: (first..first + width).collect() }
}
fn codes(d: &[Diagnostic]) -> Vec<(&str, Option<u32>, Option<u32>)> {
    d.iter().map(|d| (d.code.as_str(), d.line, d.col)).collect()
}
fn sample_ports() -> Vec<TopPort> {
    vec![port("clk", PortDir::Input, 2, 1), port("sw", PortDir::Input, 10, 8), port("led", PortDir::Output, 30, 4)]
}

#[test]
fn pins_round_trip_and_reject_garbage() {
    for p in FreePins::new().0 {
        assert_eq!(BoardPin::parse(&p.to_string()), Some(p));
        assert_eq!(BoardPin::parse(&p.to_string().to_lowercase().replace(['[', ']'], "")), Some(p));
    }
    assert_eq!(BoardPin::parse("btnr"), Some(BoardPin::Btn(4)));
    for bad in ["", "SW", "SW[16]", "SW[", "SW]", "SW[]", "SW[-1]", "SW[1:0]", "SW7:0", "SW[3", "BTN5", "SEG7"] {
        assert_eq!(BoardPin::parse(bad), None, "{bad}");
    }
    for bad in ["SW99999999999999999999", "LED[1]x", "ñ[0]", "AN[4]", "CLK[0]", "SEG_VAL"] {
        assert_eq!(BoardPin::parse(bad), None, "{bad}");
    }
    assert_eq!(serde_json::to_string(&BoardPin::SegVal(3)).unwrap(), "\"SEG_VAL[3]\"");
}

#[test]
fn parses_options_vectors_and_comments() {
    let text = "# cabecera\n\n  set_io -nowarn clk CLK # reloj\r\nset_io -pullup yes sw[7:0] sw[7:0]\n\
                set_io --warn-no-port led LED[3:0]\nset_io a[0:1] BTN[1:0]\n";
    let p = parse_pcf(text).unwrap();
    assert_eq!(p.entries.len(), 4);
    assert_eq!(p.entries[0].missing, MissingPort::Ignore);
    assert_eq!(p.entries[0].loc, Loc::new(3, 18));
    assert_eq!(p.entries[1].bits.as_deref(), Some(&[7, 6, 5, 4, 3, 2, 1, 0][..]));
    assert_eq!(p.entries[2].bits, None);
    assert_eq!(p.entries[3].bits.as_deref(), Some(&[0, 1][..]));
    assert_eq!(p.entries[3].pins, vec![BoardPin::Btn(1), BoardPin::Btn(0)]);
}

#[test]
fn reports_errors_with_position() {
    let text = "set_io a\nset_freq clk 12\nset_io b LED16\nset_io c[ SW0\nset_io -x d SW1\nset_io e SW2 f\n\
                set_io g[1:0] SW[2:0]\nset_io -pullup\nset_io h[4294967295:0] SW[1:0]";
    let e = parse_pcf(text).unwrap_err();
    assert_eq!(
        codes(&e),
        vec![
            ("PCF_SYNTAX", Some(1), Some(9)),
            ("PCF_SYNTAX", Some(2), Some(1)),
            ("PCF_UNKNOWN_PIN", Some(3), Some(10)),
            ("PCF_SYNTAX", Some(4), Some(8)),
            ("PCF_SYNTAX", Some(5), Some(8)),
            ("PCF_SYNTAX", Some(6), Some(14)),
            ("PCF_WIDTH", Some(7), Some(8)),
            ("PCF_SYNTAX", Some(8), Some(15)),
            ("PCF_WIDTH", Some(9), Some(8)),
        ]
    );
}

#[test]
fn student_mistakes_get_specific_advice() {
    let cases = [
        ("set_io clk CLK;", 15, "sobra ';'"),
        ("set_io clk, CLK", 11, "sobra ','"),
        ("set_io clk CLK // reloj", 16, "por '#'"),
        ("set_io sw SW", 11, "SW[15:0]"),
        ("set_property PACKAGE_PIN W5 [get_ports clk]", 1, "Vivado"),
    ];
    for (text, col, advice) in cases {
        let e = parse_pcf(text).unwrap_err();
        assert_eq!((e.len(), e[0].col), (1, Some(col)), "{text}: {}", e[0]);
        assert!(e[0].message.contains(advice), "{text}: {}", e[0]);
    }
}

#[test]
fn auto_pcf_recognises_common_display_names() {
    // Nombres del ejemplo de Basys 3 más copiado.
    let ports = vec![
        port("clock_100Mhz", PortDir::Input, 2, 1),
        port("resetn", PortDir::Input, 3, 1),
        port("Anode_Activate", PortDir::Output, 10, 4),
        port("LED_out", PortDir::Output, 20, 7),
    ];
    let (map, warn) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
    assert!(warn.is_empty());
    assert_eq!(map.pin_of(0, 0), Some(BoardPin::Clk));
    assert_eq!(map.pin_of(2, 3), Some(BoardPin::An(3)));
    assert_eq!(map.pin_of(3, 6), Some(BoardPin::Seg(6)));
    assert_eq!(active_low_resets(&ports).collect::<Vec<_>>(), [1]);
}

#[test]
fn duplicates() {
    let e = parse_pcf("set_io a[0] SW0\nset_io a[1:0] SW[1:0]\nset_io x LED0\nset_io y LED[0]").unwrap_err();
    assert_eq!(codes(&e), vec![("PCF_DUPLICATE", Some(2), Some(8)), ("PCF_DUPLICATE", Some(4), Some(8))]);
    // Un pin de entrada sí puede alimentar varios puertos.
    assert!(parse_pcf("set_io a SW0\nset_io b SW0").is_ok());
    // Puerto completo y bit suelto: solo se detecta al conocer el diseño.
    let p = parse_pcf("set_io sw SW[7:0]\nset_io sw[3] BTN0").unwrap();
    assert_eq!(codes(&bind(&p, &sample_ports()).unwrap_err()), vec![("PCF_DUPLICATE", Some(2), Some(8))]);
}

#[test]
fn hostile_input_is_bounded() {
    assert!(parse_pcf(&"x".repeat(MAX_PCF_BYTES + 1)).is_err());
    assert_eq!(parse_pcf(&"basura\n".repeat(10_000)).unwrap_err().len(), MAX_DIAGS);
    let long = format!("set_io {} SW0", "ñ".repeat(100_000));
    let e = bind(&parse_pcf(&long).unwrap(), &sample_ports()).unwrap_err();
    assert!(e[0].message.len() < 200);
    let mut s = 7u32;
    let alphabet: Vec<char> = "set_io SW[]:0179LEDx#-\n\t ñ".chars().collect();
    for _ in 0..3000 {
        let text: String = (0..40)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                alphabet[(s >> 16) as usize % alphabet.len()]
            })
            .collect();
        let _ = BoardPin::parse(&text);
        if let Ok(p) = parse_pcf(&format!("set_io {text}")) {
            let _ = bind(&p, &sample_ports());
        }
    }
}

#[test]
fn binds_and_warns() {
    let p = parse_pcf("set_io clk CLK\nset_io sw[1:0] SW[4:3]\nset_io sw[5] BTNU\nset_io led LED[3:0]").unwrap();
    let (map, warn) = bind(&p, &sample_ports()).unwrap();
    assert_eq!(map.pins.len(), 8);
    assert_eq!(map.pins[0], BoundPin { port: 0, bit: 0, net: 2, pin: BoardPin::Clk });
    assert_eq!(map.pin_of(1, 0), Some(BoardPin::Sw(3)));
    assert_eq!(map.pin_of(1, 5), Some(BoardPin::Btn(1)));
    assert_eq!(map.pin_of(2, 3), Some(BoardPin::Led(3)));
    assert_eq!(map.clock_nets().collect::<Vec<_>>(), vec![2]);
    assert_eq!(map.inputs().count() + map.outputs().count(), 8);
    assert_eq!(warn.len(), 1);
    assert_eq!(warn[0].code, "PCF_UNCONSTRAINED");
    assert!(warn[0].message.contains("sw[7:6,4:2]"), "{}", warn[0].message);
}

#[test]
fn bind_errors() {
    let text = "set_io ledd[0] LED0\nset_io sw[0] LED1\nset_io led[9] LED2\nset_io sw SW[3:0]\nset_io led SW0\n\
                set_io -nowarn nada LED7";
    let e = bind(&parse_pcf(text).unwrap(), &sample_ports()).unwrap_err();
    assert_eq!(
        codes(&e),
        vec![
            ("PCF_UNKNOWN_PORT", Some(1), Some(8)),
            ("PCF_DIRECTION", Some(2), Some(8)),
            ("PCF_UNKNOWN_PORT", Some(3), Some(8)),
            ("PCF_WIDTH", Some(4), Some(8)),
            ("PCF_DIRECTION", Some(5), Some(8)),
        ]
    );
    assert!(e[0].message.contains("¿querías decir 'led'?"), "{}", e[0].message);
    let p = parse_pcf("set_io --warn-no-port nada LED0").unwrap();
    let (map, warn) = bind(&p, &sample_ports()).unwrap();
    assert!(map.pins.is_empty());
    assert_eq!(warn[0].code, "PCF_UNKNOWN_PORT");
}

#[test]
fn auto_pcf_uses_names_then_free_pins() {
    let ports = vec![
        port("sys_clk", PortDir::Input, 2, 1),
        port("a", PortDir::Input, 3, 4),
        port("rst_n", PortDir::Input, 7, 1),
        port("switches", PortDir::Input, 8, 8),
        port("btn_i", PortDir::Input, 16, 2),
        port("reset", PortDir::Input, 18, 1),
        port("y", PortDir::Output, 20, 10),
        port("o_leds", PortDir::Output, 30, 8),
        port("raro\n#", PortDir::Output, 40, 1),
        port("seg_val", PortDir::Output, 41, 12),
        port("z", PortDir::Output, 60, 9),
    ];
    let text = auto_pcf(&ports);
    let expected = "\
# Asignación de pines generada automáticamente a partir de los nombres
set_io sys_clk CLK
set_io a[3:0] SW[11:8]
set_io rst_n SW[12]
set_io switches[7:0] SW[7:0]
set_io btn_i[1:0] BTN[1:0]
set_io reset RST
set_io y[7:0] LED[15:8]
set_io y[9:8] SEG_VAL[13:12]
set_io o_leds[7:0] LED[7:0]
# puerto con un nombre no representable en .pcf: raro #
set_io seg_val[11:0] SEG_VAL[11:0]
set_io z[1:0] SEG_VAL[15:14]
# sin pin libre: z[8:2]
";
    assert_eq!(text, expected);
    let (map, _) = bind(&parse_pcf(&text).unwrap(), &ports).unwrap();
    assert_eq!(map.pin_of(3, 7), Some(BoardPin::Sw(7)));
}

#[test]
fn auto_pcf_multiplexed_display() {
    let ports = vec![port("an", PortDir::Output, 2, 4), port("seg", PortDir::Output, 6, 8)];
    let text = auto_pcf(&ports);
    assert!(text.contains("set_io an[3:0] AN[3:0]\nset_io seg[6:0] SEG[6:0]\n# sin pin libre: seg[7]\n"), "{text}");
    let (map, _) = bind(&parse_pcf(&text).unwrap(), &ports).unwrap();
    assert_eq!(map.seg_mode(), SegMode::Multiplexed);
}

#[test]
fn board_inputs_and_value_display() {
    let ports = vec![
        port("clk", PortDir::Input, 2, 1),
        port("rst", PortDir::Input, 3, 1),
        port("sw", PortDir::Input, 4, 2),
        port("btn", PortDir::Input, 6, 1),
        port("led", PortDir::Output, 10, 2),
        port("seg_val", PortDir::Output, 20, 16),
    ];
    let (map, warn) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
    assert!(warn.is_empty());
    let mut st = BoardState { switches: 0b10, buttons: 1, ..Default::default() };
    let levels: Vec<_> = st.input_levels(&map).collect();
    assert_eq!(levels, vec![(3, false), (4, false), (5, true), (6, true)]);
    assert_eq!(st.input_value(BoardPin::Clk), None);
    st.update_outputs(&map, |n| n == 11 || (n >= 20 && 0xA0B3u32 >> (n - 20) & 1 == 1));
    assert_eq!((st.leds, st.seg_value, st.seg_mode), (2, 0xA0B3, SegMode::Value));
    assert_eq!(st.digits, [0x4F, 0x7C, 0x3F, 0x77]);
    st.clear_outputs();
    assert_eq!(st, BoardState { switches: 0b10, buttons: 1, ..Default::default() });
}

#[test]
fn multiplexed_digits_are_latched() {
    let ports = vec![port("an", PortDir::Output, 0, 4), port("seg", PortDir::Output, 4, 7)];
    let (map, _) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
    let mut st = BoardState::default();
    for d in 0..4u32 {
        // Activos a nivel bajo: solo AN[d] a 0, segmentos invertidos.
        let word = (!(1 << d) & 0xF) | (!(hex_segments(d as u8 + 5) as u32) & 0x7F) << 4;
        st.update_outputs(&map, |n| word >> n & 1 == 1);
    }
    assert_eq!(st.digits, [5, 6, 7, 8].map(hex_segments));
    st.update_outputs(&map, |_| true);
    assert_eq!(st.digits, [5, 6, 7, 8].map(hex_segments), "sin AN activo se conserva la imagen");
}

#[test]
fn peripheral_pins_parse_and_bind() {
    assert_eq!(BoardPin::parse("vga_rgb11"), Some(BoardPin::VgaRgb(11)));
    assert_eq!(BoardPin::parse("Uart_Rx"), Some(BoardPin::UartRx));
    for bad in ["VGA_X[6]", "VGA_RGB[12]", "VGA_WE[0]", "VGA_WE0", "UART_TX1", "VGA_X", "VGA", "UART"] {
        assert_eq!(BoardPin::parse(bad), None, "{bad}");
    }
    let ports = vec![
        port("x", PortDir::Output, 2, 6),
        port("y", PortDir::Output, 8, 6),
        port("color", PortDir::Output, 20, 12),
        port("we", PortDir::Output, 40, 1),
        port("rx", PortDir::Input, 50, 1),
        port("tx", PortDir::Output, 51, 1),
    ];
    let bound = |text: &str| bind(&parse_pcf(text).unwrap(), &ports);
    let text = "set_io x VGA_X[5:0]\nset_io y[0:5] VGA_Y[0:5]\nset_io color VGA_RGB[11:0]\nset_io we VGA_WE\n\
                set_io rx UART_RX\nset_io tx UART_TX\n";
    let (map, warn) = bound(text).unwrap();
    assert!(warn.is_empty(), "{warn:?}");
    assert!(map.has_vga() && map.has_uart());
    assert_eq!((map.pin_of(0, 5), map.pin_of(1, 5)), (Some(BoardPin::VgaX(5)), Some(BoardPin::VgaY(5))));
    assert_eq!((map.pin_of(2, 11), map.pin_of(3, 0)), (Some(BoardPin::VgaRgb(11)), Some(BoardPin::VgaWe)));
    assert_eq!(map.inputs().map(|p| p.pin).collect::<Vec<_>>(), [BoardPin::UartRx]);
    assert_eq!(BoardState::default().input_levels(&map).count(), 0, "UART_RX no es un mando");
    assert_eq!(serde_json::to_string(&map.pins[0].pin).unwrap(), "\"VGA_X[0]\"");

    // Una pantalla sin escritura o sin color no enseñaría nada.
    for (text, name) in [("set_io x VGA_X[5:0]", "VGA_WE"), ("set_io we VGA_WE", "VGA_RGB")] {
        let (map, warn) = bound(text).unwrap();
        assert!(map.has_vga() && !map.has_uart());
        let w = warn.iter().find(|w| w.code == "PCF_VGA_INCOMPLETE").unwrap();
        assert!(w.message.contains(name), "{w}");
    }
    // Lo típico: cruzar los nombres mirando el cable desde el ordenador.
    let e = bound("set_io rx UART_TX\nset_io tx UART_RX").unwrap_err();
    assert_eq!(codes(&e), [("PCF_DIRECTION", Some(1), Some(8)), ("PCF_DIRECTION", Some(2), Some(8))]);
    assert!(e[0].message.contains("recibe por UART_RX") && e[1].message.contains("transmite por UART_TX"));
    assert_eq!(codes(&parse_pcf("set_io a UART_TX\nset_io b UART_TX").unwrap_err())[0].0, "PCF_DUPLICATE");
}

#[test]
fn wrong_peripheral_names_get_advice() {
    for (pin, code, advice) in [
        ("VGA_X", "PCF_UNKNOWN_PIN", "escribe VGA_X[0], o VGA_X[5:0]"),
        ("VGA_Y[6:0]", "PCF_UNKNOWN_PIN", "VGA_Y tiene 6 pines, VGA_Y[5:0]"),
        ("VGA_WE[0]", "PCF_UNKNOWN_PIN", "'VGA_WE' es un solo pin"),
        ("VGA_R[3:0]", "PCF_UNKNOWN_PIN", "rojo [11:8]"),
        ("vga_hs", "PCF_UNKNOWN_PIN", "no usa sincronismos"),
        ("RsRx", "PCF_UNKNOWN_PIN", "UART_RX (entra en él)"),
        ("UART_TXD", "PCF_UNKNOWN_PIN", "UART_TX (sale del diseño)"),
        ("VGA_CLEER", "PCF_UNKNOWN_PIN", "¿querías decir VGA_CLEAR?"),
        ("W5", "PCF_UNKNOWN_PIN", "pin desconocido 'W5'; la placa tiene CLK"),
        ("LED16", "PCF_UNKNOWN_PIN", "LED tiene 16 pines, LED[15:0]"),
        ("VGA_X[5:0]", "PCF_WIDTH", "son 6 pines"),
    ] {
        let e = parse_pcf(&format!("set_io a[0] {pin}")).unwrap_err();
        assert_eq!((e.len(), e[0].code.as_str(), e[0].line), (1, code, Some(1)), "{pin}");
        assert!(e[0].message.contains(advice), "{pin}: {}", e[0]);
    }
}

#[test]
fn auto_pcf_connects_the_peripherals() {
    let out = |name: &str, first, width| port(name, PortDir::Output, first, width);
    let ports = vec![
        port("clk", PortDir::Input, 2, 1),
        port("i_Rx_Serial", PortDir::Input, 3, 1),
        out("o_Tx_Serial", 4, 1),
        out("vga_x", 10, 6),
        out("vga_y", 16, 7),
        out("vga_rgb", 30, 12),
        out("vga_we", 50, 1),
        out("vga_clear", 51, 1),
        out("led", 60, 8),
    ];
    let expected = "\
# Asignación de pines generada automáticamente a partir de los nombres
set_io clk CLK
set_io i_Rx_Serial UART_RX
set_io o_Tx_Serial UART_TX
set_io vga_x[5:0] VGA_X[5:0]
set_io vga_y[5:0] VGA_Y[5:0]
# sin pin libre: vga_y[6]
set_io vga_rgb[11:0] VGA_RGB[11:0]
set_io vga_we VGA_WE
set_io vga_clear VGA_CLEAR
set_io led[7:0] LED[7:0]
";
    assert_eq!(auto_pcf(&ports), expected);
    for (rx, tx) in [("rx", "tx"), ("rxd", "txd"), ("uart_rx", "uart_tx"), ("rx_i", "tx_o"), ("RsRx", "RsTx")] {
        let ports = [port(rx, PortDir::Input, 2, 1), out(tx, 3, 1)];
        let (map, _) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
        assert_eq!((map.pin_of(0, 0), map.pin_of(1, 0)), (Some(BoardPin::UartRx), Some(BoardPin::UartTx)), "{rx}");
    }
}

/// Lo que en la v1 iba a los LED o a los interruptores y no encaja del todo con un periférico sigue donde estaba.
#[test]
fn auto_pcf_keeps_v1_assignments() {
    let out = |name: &str, first, width| port(name, PortDir::Output, first, width);
    // Controlador VGA clásico: sin `vga_we` no hay forma de escribir en la pantalla.
    let ports = vec![out("vga_hs", 2, 1), out("vga_vs", 3, 1), out("vga_rgb", 4, 12), out("vga_x", 20, 10)];
    let text = auto_pcf(&ports);
    assert!(!text.contains("] VGA") && !text.contains(" VGA_"), "{text}");
    assert!(text.contains("set_io vga_rgb[11:0] LED[13:2]"), "{text}");
    // Buses y direcciones que no son un puerto serie.
    let ports = vec![port("rx", PortDir::Input, 2, 8), port("tx", PortDir::Input, 10, 1), out("rx_led", 11, 1)];
    let (map, _) = bind(&parse_pcf(&auto_pcf(&ports)).unwrap(), &ports).unwrap();
    assert!(!map.has_uart() && !map.has_vga());
}

#[test]
fn colours_expand_to_the_full_range() {
    assert_eq!([0x000, 0xFFF, 0xF80, 0x123].map(rgb888), [[0; 3], [255; 3], [255, 136, 0], [17, 34, 51]]);
}
