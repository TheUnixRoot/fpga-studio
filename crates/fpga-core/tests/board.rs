//! Pantalla y puerto serie manejados por diseños Verilog compilados de verdad.

use fpga_core::board::uart::{UartError, MAX_QUEUE};
use fpga_core::device::device;
use fpga_core::flow::{compile, CompileRequest, Compiled, SourceKind};
use fpga_core::sim::Simulator;
use fpga_core::workbench::Workbench;
use std::sync::Arc;

const ECHO: &str = include_str!("fixtures/uart_eco.v");

fn build(source: &str, pcf: &str) -> Arc<Compiled> {
    let device = device("edu1k").expect("chip");
    let c = compile(CompileRequest { source, kind: SourceKind::Verilog, pcf, device, top: None });
    Arc::new(c.unwrap_or_else(|e| panic!("{:#?}", e.diagnostics)))
}
fn bench(source: &str, pcf: &str) -> Workbench {
    Workbench::new(build(source, pcf)).expect("banco")
}
fn run(w: &mut Workbench, cycles: u64) {
    assert_eq!(w.run_burst(cycles, true, &mut || true).expect("ciclos"), cycles);
}
fn codes(w: &Workbench) -> Vec<&str> {
    w.compiled().diagnostics.iter().map(|d| d.code.as_str()).collect()
}

/// Lápiz combinacional: los mandos eligen píxel, color y operación.
const PEN: &str = "module lapiz(input [15:0] sw, input [1:0] btn, output [5:0] vga_x, vga_y, output [11:0] vga_rgb,
    output vga_we, vga_clear);
  assign vga_x = sw[5:0];
  assign vga_y = sw[11:6];
  assign vga_rgb = {sw[15:12], 8'h5A};
  assign vga_we = btn[0];
  assign vga_clear = btn[1];
endmodule";

#[test]
fn pixels_clear_priority_and_dirty_flag() {
    let mut w = bench(PEN, "");
    assert!(w.compiled().pins.has_vga() && !w.compiled().pins.has_uart());
    assert_eq!(codes(&w), ["PCF_AUTO"]);
    assert!(w.take_vga_dirty() && !w.take_vga_dirty(), "la primera imagen siempre está por mostrar");
    let at = |x: u16, y: u16, r: u16| Some(r << 12 | y << 6 | x);

    w.set_inputs(at(63, 1, 0xC), Some(1), None).unwrap();
    assert_eq!((w.vga().pixel(63, 1), w.vga().pixel_writes()), (Some(0), 0), "sin flanco no se escribe");
    run(&mut w, 1);
    assert_eq!((w.vga().pixel(63, 1), w.vga().pixel_writes()), (Some(0xC5A), 1));
    assert_eq!(w.vga().pixels()[64 + 63], 0xC5A);
    assert_eq!(w.vga().pixels().iter().filter(|&&p| p != 0).count(), 1);
    assert!(w.take_vga_dirty());
    run(&mut w, 3);
    assert_eq!((w.vga().pixel_writes(), w.vga().is_dirty()), (4, false), "repetir el mismo color no cambia la imagen");

    w.set_inputs(at(2, 60, 0x3), Some(0), None).unwrap();
    run(&mut w, 5);
    assert_eq!((w.vga().pixel(2, 60), w.vga().is_dirty()), (Some(0), false));
    w.set_inputs(None, Some(3), None).unwrap();
    run(&mut w, 1);
    assert_eq!((w.vga().pixel(2, 60), w.vga().pixel(63, 1)), (Some(0), Some(0)), "el borrado gana a la escritura");
    assert_eq!((w.vga().pixel_writes(), w.take_vga_dirty()), (4, true));
    run(&mut w, 10);
    assert!(!w.vga().is_dirty(), "borrar una pantalla negra no la cambia");
    assert_eq!((w.vga().pixel(64, 0), w.vga().pixel(0, 64)), (None, None));

    w.set_inputs(None, Some(1), None).unwrap();
    run(&mut w, 1);
    assert_eq!(w.vga().pixel(2, 60), Some(0x35A));
    w.take_vga_dirty();
    w.reset().unwrap();
    assert_eq!((w.vga().pixel(2, 60), w.vga().pixel_writes(), w.take_vga_dirty()), (Some(0), 0, true));
}

/// Pinta un píxel por ciclo con salidas registradas.
const PAINTER: &str = "module pintor(input clk, output [5:0] vga_x, vga_y, output [11:0] vga_rgb, output vga_we);
  reg [12:0] n = 0;
  always @(posedge clk) n <= n + 1;
  assign {vga_y, vga_x} = n[11:0];
  assign vga_rgb = n[11:0] ^ 12'hF0F;
  assign vga_we = 1'b1;
endmodule";

#[test]
fn display_samples_what_was_settled_before_the_edge() {
    let mut w = bench(PAINTER, "");
    for n in 0..70usize {
        assert_eq!(w.vga().pixel_writes(), n as u64);
        assert_eq!(w.vga().pixels().iter().filter(|&&p| p != 0).count(), n);
        w.step(1, &mut || true).unwrap();
        // El contador valía `n` antes del flanco y ya vale `n + 1` después.
        assert_eq!(w.vga().pixel(n % 64, n / 64), Some(n as u16 ^ 0xF0F));
    }
    run(&mut w, 4096 - 70);
    assert!(w.vga().pixels().iter().enumerate().all(|(n, &p)| p == n as u16 ^ 0xF0F));
}

#[test]
fn echo_works_at_several_rates() {
    for div in [8u32, 4, 5, 33] {
        let c = build(&ECHO.replace("DIV = 8", &format!("DIV = {div}")), "");
        let mut w = Workbench::with_uart(c, div).unwrap();
        assert!(w.compiled().pins.has_uart());
        assert_eq!(codes(&w), ["PCF_AUTO"]);
        let text = "Hola, FPGA! 0123 ~\r\nadios";
        w.uart_send(text.as_bytes()).unwrap();
        assert_eq!(w.uart().pending(), text.len());
        run(&mut w, 10 * div as u64 * (text.len() as u64 + 2));
        assert_eq!(w.uart().received_text(), text.to_uppercase(), "{div} ciclos por bit");
        assert_eq!((w.uart().pending(), w.uart().framing_errors()), (0, 0));
        assert_eq!((w.uart().sent(), w.uart().received()), (text.len() as u64, text.len() as u64));
        assert_eq!(w.board().leds as usize, text.len());

        // Todos los valores posibles, y se conserva la velocidad tras reconfigurar.
        w.reset().unwrap();
        assert_eq!((w.uart().received(), w.uart().received_text().as_str(), w.board().leds), (0, "", 0));
        let all: Vec<u8> = (0..=255).collect();
        w.uart_send(&all).unwrap();
        run(&mut w, 10 * div as u64 * 258);
        assert_eq!(w.uart().received_since(0), (0, all.to_ascii_uppercase()));
    }
}

/// Un receptor escrito por otra persona, con otra máquina de estados y otro punto de muestreo.
#[test]
fn a_class_receiver_understands_the_board() {
    let mut w = Workbench::with_uart(build(include_str!("fixtures/alumnos/uart_rx.v"), ""), 4).unwrap();
    for byte in *b"\x00\xFFKz\x81" {
        w.uart_send(&[byte]).unwrap();
        run(&mut w, 45);
        assert_eq!(w.board().leds & 0xFF, byte as u16);
    }
}

/// Transmite `HOLA` sin parar. `STOP` es el nivel del bit de parada, al que siguen dos bits en reposo.
const SENDER: &str = "module emisor #(parameter DIV = 8, STOP = 1) (input clk, output reg tx);
  initial tx = 0; // como un registro sin valor inicial: no está en reposo hasta el primer flanco
  reg [7:0] cnt = 0; reg [3:0] pos = 11; reg [1:0] idx = 0; reg [7:0] ch;
  always @(*) case (idx) 0: ch = \"H\"; 1: ch = \"O\"; 2: ch = \"L\"; default: ch = \"A\"; endcase
  always @(posedge clk)
    if (cnt != 0) cnt <= cnt - 1;
    else begin
      cnt <= DIV - 1;
      tx <= pos == 0 ? 1'b0 : pos <= 8 ? ch[pos - 1] : pos == 9 ? STOP[0] : 1'b1;
      pos <= pos == 11 ? 0 : pos + 1;
      if (pos == 10) idx <= idx + 1;
    end
endmodule";

#[test]
fn transmitter_is_decoded_and_errors_are_counted() {
    let frame = 12 * 8;
    let mut w = bench(SENDER, "set_io clk CLK\nset_io tx UART_TX\n");
    run(&mut w, frame * 5 + 8);
    assert_eq!((w.uart().received_text().as_str(), w.uart().framing_errors()), ("HOLAH", 0));
    assert_eq!(w.uart_send(b"x"), Err(UartError::NotConnected));
    // El registro es acumulativo y se puede leer por tramos.
    assert_eq!(w.uart().received_since(3), (3, b"AH".to_vec()));

    let mut w = bench(&SENDER.replace("STOP = 1", "STOP = 0"), "");
    run(&mut w, frame * 5 + 8);
    assert_eq!((w.uart().received(), w.uart().framing_errors()), (0, 5));

    // Con la placa a otra velocidad no se inventa que todo va bien.
    let mut w = Workbench::with_uart(build(SENDER, ""), 5).unwrap();
    run(&mut w, frame * 40);
    assert!(w.uart().framing_errors() > 0);
    w.reset().unwrap();
    w.set_uart_cycles_per_bit(8).unwrap();
    assert_eq!((w.uart_cycles_per_bit(), w.uart().framing_errors()), (8, 0));
    run(&mut w, frame * 4 + 8);
    assert_eq!(w.uart().received_text(), "HOLA");
}

#[test]
fn stuck_line_queue_cap_and_rate_limits() {
    let stuck = "module m(input clk, uart_rx, output uart_tx, output reg [3:0] led);
      always @(posedge clk) led <= led + uart_rx; assign uart_tx = 1'b0; endmodule";
    let mut w = bench(stuck, "");
    run(&mut w, 20_000);
    assert_eq!((w.uart().received(), w.uart().framing_errors()), (0, 0));

    w.uart_send(&vec![0x55; MAX_QUEUE]).unwrap();
    assert_eq!(w.uart_send(b"ab"), Err(UartError::QueueFull { bytes: 2, free: 0 }));
    // El primer byte sale de la cola en cuanto empieza a enviarse.
    run(&mut w, 1);
    assert_eq!((w.uart().pending(), w.uart_send(b"a")), (MAX_QUEUE, Ok(())));
    assert!(matches!(w.uart_send(b"b"), Err(UartError::QueueFull { free: 0, .. })));
    w.reset().unwrap();
    assert_eq!(w.uart().pending(), 0);

    let error = Workbench::with_uart(w.compiled().clone(), 1).expect_err("velocidad imposible");
    assert_eq!(error.code, "UART_CYCLES_PER_BIT");
    assert!(error.message.contains("entre 2 y 65535"), "{error}");
    assert_eq!(w.set_uart_cycles_per_bit(70_000), Err(UartError::CyclesPerBit(70_000)));
    assert_eq!(w.uart_cycles_per_bit(), 8);
}

/// En el encendido `UART_RX` ya está en reposo: no hay ningún flanco que contar.
#[test]
fn idle_line_is_high_from_power_on() {
    let v = "module m(input uart_rx, output reg [3:0] led, seen);
      always @(posedge uart_rx) led <= led + 1; always @(negedge uart_rx) seen <= seen + 1; endmodule";
    let mut w = bench(v, "set_io uart_rx UART_RX\nset_io led LED[3:0]\nset_io seen LED[7:4]");
    assert_eq!(w.board().leds, 0);
    for _ in 0..2 {
        run(&mut w, 10);
        assert_eq!(w.board().leds, 0);
        w.uart_send(&[0x55, 0x00]).unwrap();
        run(&mut w, 83);
        // 0x55 tiene 5 flancos de cada tipo, contando el bit de parada; el inicio del 0x00 añade uno de bajada.
        assert_eq!(w.board().leds, 0x65);
        w.reset().unwrap();
        assert_eq!(w.board().leds, 0, "reconfigurar a mitad de un carácter tampoco produce flancos");
    }
}

/// Todo a la vez: pantalla, puerto serie, visualizador multiplexado, BRAM y LED.
const EVERYTHING: &str = "module todo(input clk, input [15:0] sw, input uart_rx, output uart_tx, output [15:0] led,
    output reg [3:0] an, output [6:0] seg, output [5:0] vga_x, vga_y, output [11:0] vga_rgb, output vga_we, vga_clear);
  reg [15:0] n = 0; reg [7:0] mem [0:255]; reg [7:0] q = 0;
  always @(posedge clk) begin
    n <= n + 1 + sw[1:0];
    an <= ~(4'b0001 << n[4:3]);
    if (uart_rx) mem[n[7:0]] <= n[9:2] ^ sw[7:0];
    q <= mem[n[11:4]];
  end
  assign seg = ~{n[4:3], q[4:0]};
  assign led = {q, n[15:8]};
  assign vga_x = n[5:0], vga_y = q[5:0], vga_rgb = {q, n[3:0]}, vga_we = n[1] ^ n[7], vga_clear = &n[11:0];
  wire [7:0] unused;
  uart_eco eco(.clk(clk), .uart_rx(uart_rx), .uart_tx(uart_tx), .led(unused));
endmodule
";

#[test]
fn fast_and_slow_bursts_reach_the_same_state() {
    let c = build(&format!("{EVERYTHING}{ECHO}"), "");
    let mut slow = Workbench::new(c.clone()).unwrap();
    let mut fast = slow.clone();
    let mut single = slow.clone();
    for (i, cycles) in [1u64, 2, 15, 16, 17, 333, 1, 5000, 4097, 9000].into_iter().enumerate() {
        for w in [&mut slow, &mut fast, &mut single] {
            w.set_inputs(Some(0x1235u16.wrapping_mul(i as u16)), None, None).unwrap();
            w.uart_send(b"rapido y lento").unwrap();
        }
        assert_eq!(slow.run_burst(cycles, false, &mut || true).unwrap(), cycles);
        run(&mut fast, cycles);
        (0..cycles).for_each(|_| run(&mut single, 1));
        for w in [&fast, &single] {
            assert_eq!(w.sim().cycle(), slow.sim().cycle());
            assert_eq!(w.board(), slow.board(), "ráfaga {i}");
            assert!(w.vga() == slow.vga() && w.uart() == slow.uart(), "ráfaga {i}");
            assert!((0..c.netlist.num_nets).all(|n| w.sim().net(n) == slow.sim().net(n)), "ráfaga {i}");
            assert_eq!(w.sim().read_memory("mem"), slow.sim().read_memory("mem"));
            assert_eq!(w.sim().activity(), slow.sim().activity());
        }
    }
    assert!(slow.vga().pixel_writes() > 5000 && slow.uart().received() > 100);
    assert!(slow.board().digits.iter().any(|&d| d != 0));
}

#[test]
fn trace_restarts_after_unobserved_cycles() {
    let mut w = bench(PAINTER, "");
    w.step(10, &mut || true).unwrap();
    assert_eq!(w.trace().window(99).cycles, (0..=10).collect::<Vec<u64>>());
    // Una ráfaga rápida de un solo ciclo no deja huecos.
    run(&mut w, 1);
    assert_eq!(w.trace().window(99).cycles, (0..=11).collect::<Vec<u64>>());
    run(&mut w, 1000);
    assert_eq!(w.trace().window(99).cycles, [1011]);
    w.step(3, &mut || true).unwrap();
    assert_eq!(w.trace().window(99).cycles, [1011, 1012, 1013, 1014]);
    let vcd = w.vcd();
    let times: Vec<&str> = vcd.lines().filter(|l| l.starts_with('#')).collect();
    assert_eq!((times[0], times[1], times.last()), ("#10110", "#10115", Some(&"#10150")));
    run(&mut w, 0);
    assert_eq!(w.trace().len(), 4);
}

/// `keep_going` corta las ráfagas rápidas como mucho 16 ciclos después, y siempre se avanza algo.
#[test]
fn fast_bursts_can_be_interrupted() {
    let mut w = bench(PAINTER, "");
    assert_eq!(w.run_burst(1000, true, &mut || false).unwrap(), 16);
    assert_eq!(w.run_burst(7, true, &mut || false).unwrap(), 7);
    assert_eq!(w.run_burst(1000, false, &mut || false).unwrap(), 1);
    assert_eq!((w.sim().cycle(), w.vga().pixel_writes()), (24, 24));
}
