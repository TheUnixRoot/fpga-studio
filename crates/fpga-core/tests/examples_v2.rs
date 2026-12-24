//! Ejemplos 07-09: vídeo, puerto serie y matriz sistólica, contra modelos de la pantalla y de la UART.
//!
//! No usan los `.pcf`: el banco se conecta directamente a los puertos del módulo.

use fpga_core::bits::Bits;
use fpga_core::design::Design;
use fpga_core::device::device;
use fpga_core::error::Severity;
use fpga_core::netlist::Netlist;
use fpga_core::pnr::place_and_route;
use fpga_core::sim::{check_equivalence, GateSim, Simulator};
use fpga_core::synth;
use fpga_core::techmap::Goal;
use fpga_core::verilog::compile_verilog;
use std::collections::VecDeque;
use std::sync::Arc;

const VGA: &str = include_str!("../examples_hdl/07_vga_bouncing_box.v");
const UART: &str = include_str!("../examples_hdl/08_uart_echo_fsm.v");
const SYSTOLIC: &str = include_str!("../examples_hdl/09_mini_systolic_2x2.v");

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }
    fn byte(&mut self) -> u8 {
        self.next() as u8
    }
}

fn build(src: &str, goal: Goal) -> (Arc<Design>, Arc<Netlist>) {
    let (design, notes) = compile_verilog(src, None).unwrap_or_else(|e| panic!("Verilog: {e:#?}"));
    let out = synth::synthesize(&design, goal).unwrap_or_else(|e| panic!("síntesis: {e:#?}"));
    let noise: Vec<_> = notes.iter().chain(&out.diagnostics).filter(|d| d.severity != Severity::Info).collect();
    assert!(noise.is_empty(), "{noise:?}");
    (Arc::new(design), Arc::new(out.netlist))
}

fn golden(src: &str, cycles: u64, stim: &mut dyn FnMut(u64, &str) -> u64) {
    for goal in [Goal::Speed, Goal::Area] {
        let (d, n) = build(src, goal);
        let r = check_equivalence(&d, &n, cycles, &mut |c, port, width| Bits::from_u64(width, stim(c, port)))
            .unwrap_or_else(|e| panic!("{goal:?}: {e}"));
        assert_eq!(r.cycles, cycles);
    }
}

/// Coloca y enruta en el chip; devuelve (LUT4, pads).
fn fit(src: &str, chip: &str) -> (usize, usize) {
    let (_, n) = build(src, Goal::Speed);
    place_and_route(&n, device(chip).expect("chip")).unwrap_or_else(|e| panic!("{chip}: {e:?}"));
    (n.luts.len(), n.ports.iter().map(|p| p.nets.len()).sum())
}

struct Bench(GateSim);
impl Bench {
    fn new(src: &str) -> Self {
        Bench(GateSim::new(build(src, Goal::Speed).1, None).expect("GateSim"))
    }
    fn set(&mut self, port: &str, v: u64) {
        assert!(self.0.set_input(port, &Bits::from_u64(16, v)), "{port}");
    }
    fn get(&self, port: &str) -> u64 {
        self.0.output(port).unwrap_or_else(|| panic!("{port}")).to_u64()
    }
    fn step(&mut self) {
        self.0.step().expect("ciclo");
    }
}

// ------------------------------------------------------------------------------------------ Pantalla

/// Pantalla de 64 x 64: en cada flanco de subida toma el valor que las salidas tenían justo antes.
struct Screen {
    pixels: Vec<u16>,
    writes: Vec<u32>,
}

impl Screen {
    fn new() -> Self {
        Screen { pixels: vec![0; 4096], writes: vec![0; 4096] }
    }
    fn run(&mut self, b: &mut Bench, cycles: u32) {
        for _ in 0..cycles {
            if b.get("vga_we") == 1 {
                let i = (b.get("vga_y") * 64 + b.get("vga_x")) as usize;
                self.pixels[i] = b.get("vga_rgb") as u16;
                self.writes[i] += 1;
            }
            b.step();
        }
    }
    /// Un cuadro completo: cada píxel se escribe exactamente una vez.
    fn frame(b: &mut Bench) -> Self {
        let mut s = Screen::new();
        s.run(b, 4096);
        assert!(s.writes.iter().all(|&w| w == 1));
        s
    }
    fn assert_is(&self, what: &str, color: impl Fn(i32, i32) -> u16) {
        for (i, &got) in self.pixels.iter().enumerate() {
            let (x, y) = (i as i32 % 64, i as i32 / 64);
            assert_eq!(got, color(x, y), "{what}: píxel ({x}, {y})");
        }
    }
}

// ------------------------------------------------------------------------------ 07 · Caja que rebota

/// Modelo de referencia, escrito a partir de la cabecera del ejemplo.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ball {
    x: i32,
    y: i32,
    vx: i32,
    vy: i32,
    bounces: u64,
}

impl Ball {
    const START: Ball = Ball { x: 3, y: 20, vx: 1, vy: 1, bounces: 0 };

    fn advance(&mut self, speed: i32) {
        let axis = |p: &mut i32, v: &mut i32, max: i32| {
            let next = *p + *v * speed;
            *p = next.clamp(0, max);
            let hit = next <= 0 && *v < 0 || next >= max && *v > 0;
            if hit {
                *v = -*v;
            }
            hit
        };
        let (hx, hy) = (axis(&mut self.x, &mut self.vx, 50), axis(&mut self.y, &mut self.vy, 54));
        self.bounces += (hx || hy) as u64;
    }

    fn color(&self, theme: u64, x: i32, y: i32) -> u16 {
        let (dx, dy) = (x - self.x, y - self.y);
        let inside = |x: i32, y: i32| (0..14).contains(&x) && (0..10).contains(&y);
        if inside(dx, dy) {
            let edge = dx == 0 || dx == 13 || dy == 0 || dy == 9;
            return if edge { 0xFFF } else { [0xFC2, 0xF3A, 0x3DF, 0xF62][theme as usize] };
        }
        let tile = (x / 8 + y / 8) as u16 % 2;
        let (rx, ry, base) = (x as u16 / 16 * 2 + tile, y as u16 / 16 * 2 + tile, 4 + 2 * tile);
        let (r, g, b) = [(rx, 1, base), (1, base, rx), (base, ry, 1), (0, ry, base)][theme as usize];
        let dim = inside(dx - 2, dy - 2) as u16;
        (r >> dim) << 8 | (g >> dim) << 4 | b >> dim
    }
}

/// Banco ya sincronizado con el barrido: la salida va un ciclo por detrás del contador.
fn vga_bench() -> Bench {
    let mut b = Bench::new(VGA);
    assert_eq!(b.get("vga_we"), 0);
    b.step();
    b
}

#[test]
fn box_frames_are_complete_and_exact() {
    let mut b = vga_bench();
    let (mut ball, mut theme) = (Ball::START, 0);
    for frame in 0..12u64 {
        // Los mandos cambian a mitad del cuadro sin que se note hasta el siguiente.
        let mut s = Screen::new();
        s.run(&mut b, 1000);
        assert_eq!((b.get("seg_x"), b.get("seg_y")), (ball.x as u64, ball.y as u64), "cuadro {frame}");
        let sw = (frame * 5 + 7) % 16;
        b.set("sw", sw);
        s.run(&mut b, 3096);
        assert!(s.writes.iter().all(|&w| w == 1), "cuadro {frame}");
        s.assert_is(&format!("cuadro {frame}"), |x, y| ball.color(theme, x, y));
        ball.advance((sw & 3) as i32 + 1);
        theme = sw >> 2;
    }
}

#[test]
fn box_bounces_inside_the_screen() {
    let mut b = vga_bench();
    let mut ball = Ball::START;
    let mut walls = [false; 4];
    for frame in 0..160u64 {
        let speed = frame / 40 % 4;
        b.set("sw", speed);
        for _ in 0..4096 {
            b.step();
        }
        ball.advance(speed as i32 + 1);
        let (x, y) = (b.get("seg_x"), b.get("seg_y"));
        assert_eq!((x, y, b.get("led")), (ball.x as u64, ball.y as u64, ball.bounces % 32), "cuadro {frame}");
        assert!(x + 14 <= 64 && y + 10 <= 64);
        for (seen, now) in walls.iter_mut().zip([x == 0, x == 50, y == 0, y == 54]) {
            *seen |= now;
        }
    }
    assert_eq!(walls, [true; 4]);
    assert!(ball.bounces > 10);
}

#[test]
fn box_restart_waits_for_the_end_of_the_frame() {
    let mut b = vga_bench();
    b.set("sw", 3);
    for _ in 0..3 {
        Screen::frame(&mut b);
    }
    let mut moved = Ball::START;
    (0..3).for_each(|_| moved.advance(4));
    let mut s = Screen::new();
    s.run(&mut b, 50);
    b.set("btnc", 1);
    s.run(&mut b, 1);
    b.set("btnc", 0);
    s.run(&mut b, 4045);
    s.assert_is("cuadro en curso", |x, y| moved.color(0, x, y));
    Screen::frame(&mut b).assert_is("tras el reinicio", |x, y| Ball::START.color(0, x, y));
    moved = Ball::START;
    moved.advance(4);
    Screen::frame(&mut b).assert_is("la pulsación cuenta una vez", |x, y| moved.color(0, x, y));
}

#[test]
fn box_golden() {
    let mut rng = Rng(7);
    let mut sw = 0;
    golden(VGA, 10_000, &mut |c, port| match port {
        "sw" => {
            if c % 700 == 0 {
                sw = rng.next();
            }
            sw
        }
        _ => (rng.next() % 3000 == 0) as u64,
    });
}

#[test]
fn box_fits_in_tiny() {
    let (luts, pads) = fit(VGA, "tiny256");
    assert!(luts <= 200, "{luts} LUT4");
    assert_eq!(pads, 48);
}

// ------------------------------------------------------------------------------------- 08 · Eco serie

/// Niveles de la línea, ciclo a ciclo, para una trama 8N1.
fn frame_bits(byte: u8, bit: usize, stop: usize) -> impl Iterator<Item = bool> {
    let data = (0..8).map(move |i| byte >> i & 1 == 1);
    let bits = std::iter::once(false).chain(data).flat_map(move |v| std::iter::repeat_n(v, bit));
    bits.chain(std::iter::repeat_n(true, stop))
}

/// Terminal conectado a la placa: envía una cola de niveles y decodifica lo que vuelve.
struct Terminal {
    bench: Bench,
    bit: usize,
    line: VecDeque<bool>,
    received: Vec<u8>,
    /// Ciclos desde el flanco de arranque de la trama en curso y bits ya leídos.
    rx: Option<(usize, u16)>,
}

impl Terminal {
    fn new(src: &str, bit: usize) -> Self {
        let mut bench = Bench::new(src);
        assert_eq!(bench.get("uart_tx"), 1);
        bench.set("uart_rx", 1);
        Terminal { bench, bit, line: VecDeque::new(), received: Vec::new(), rx: None }
    }
    fn send(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.line.extend(frame_bits(b, self.bit, self.bit));
        }
    }
    fn run(&mut self, cycles: usize) {
        for _ in 0..cycles {
            let level = self.line.pop_front().unwrap_or(true);
            self.bench.set("uart_rx", level as u64);
            let tx = self.bench.get("uart_tx") == 1;
            if self.rx.is_some() || !tx {
                let (t, mut bits) = self.rx.unwrap_or_default();
                if t % self.bit == self.bit / 2 {
                    bits |= (tx as u16) << (t / self.bit);
                }
                self.rx = Some((t + 1, bits));
                // La trama termina a mitad de la parada: la siguiente puede empezar justo después.
                if t == 9 * self.bit + self.bit / 2 {
                    assert_eq!(bits & 0x201, 0x200, "trama mal formada: {bits:010b}");
                    self.received.push((bits >> 1) as u8);
                    self.rx = None;
                }
            }
            self.bench.step();
        }
    }
    fn drain(&mut self) {
        let left = self.line.len() + 30 * 10 * self.bit;
        self.run(left);
    }
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut rng = Rng(0x5EED);
    (0..n).map(|_| rng.byte()).collect()
}

#[test]
fn uart_echoes_in_upper_case() {
    let mut t = Terminal::new(UART, 8);
    let text = "Hola, FPGA! [az] {AZ} `@~ 0123 \u{0}\u{7f}ñ";
    for (i, &b) in text.as_bytes().iter().enumerate() {
        t.send(&[b]);
        t.run(80 + 37 * (i % 3));
        assert_eq!(t.bench.get("led"), (i as u64 + 1) << 8 | b as u64);
        assert_eq!(t.bench.get("seg_val"), (b as u64) << 8 | b.to_ascii_uppercase() as u64);
    }
    t.drain();
    assert_eq!(t.received, text.to_ascii_uppercase().as_bytes());
}

#[test]
fn uart_sustains_200_contiguous_bytes() {
    let bytes = random_bytes(200);
    // Con la parada exacta y con una más corta: los bytes llegan más deprisa de lo que salen.
    for stop in [8, 7, 6] {
        let bytes = if stop == 6 { &bytes[..100] } else { &bytes[..] };
        let mut t = Terminal::new(UART, 8);
        for &b in bytes {
            t.line.extend(frame_bits(b, 8, stop));
        }
        t.drain();
        assert_eq!(t.received, bytes.to_ascii_uppercase(), "parada de {stop} ciclos");
        assert_eq!(t.bench.get("led") >> 8, bytes.len() as u64);
    }
}

/// El reloj del otro extremo puede desviarse un 3 % sin errores.
#[test]
fn uart_tolerates_clock_skew() {
    let bytes = random_bytes(60);
    for period in [7.76, 8.24] {
        let mut t = Terminal::new(UART, 8);
        let bits: Vec<bool> = bytes.iter().flat_map(|&b| frame_bits(b, 1, 1)).collect();
        let cycles = (bits.len() as f64 * period) as usize;
        t.line = (0..cycles).map(|c| bits[(c as f64 / period) as usize]).collect();
        t.drain();
        assert_eq!(t.received, bytes.to_ascii_uppercase(), "bit de {period} ciclos");
    }
}

#[test]
fn uart_rejects_noise_and_bad_frames() {
    let mut t = Terminal::new(UART, 8);
    // Pulso más corto que medio bit.
    t.line.extend([false, false]);
    t.run(200);
    // Parada a 0, línea cortada un buen rato y, al volver, un byte normal.
    t.line.extend(frame_bits(b'x', 8, 0).chain([false; 500]).chain([true; 20]));
    t.send(b"ok");
    t.drain();
    assert_eq!(t.received, b"OK");
    assert_eq!(t.bench.get("led") >> 8, 2);
    // Un reset en mitad de una trama deja la línea en reposo y el diseño listo para seguir.
    t.send(b"q");
    t.run(120);
    assert_eq!(t.received.len(), 2);
    t.bench.set("rst", 1);
    t.bench.step();
    t.bench.set("rst", 0);
    assert_eq!((t.bench.get("uart_tx"), t.bench.get("led")), (1, 0));
    t.rx = None;
    t.send(b"bien");
    t.drain();
    assert_eq!(t.received, b"OKBIEN");
}

#[test]
fn uart_works_with_other_bit_lengths() {
    for bit in [4usize, 13] {
        let src = UART.replacen("CYCLES_PER_BIT = 8 ", &format!("CYCLES_PER_BIT = {bit} "), 1);
        assert_ne!(src, UART);
        let mut t = Terminal::new(&src, bit);
        t.send(b"Otra velocidad");
        t.drain();
        assert_eq!(t.received, b"OTRA VELOCIDAD", "{bit}");
    }
}

#[test]
fn uart_golden() {
    let mut rng = Rng(8);
    let mut line = VecDeque::new();
    golden(UART, 8_000, &mut |c, port| {
        if port == "rst" {
            return (c < 2 || c % 3001 == 0) as u64;
        }
        if line.is_empty() {
            let stop = [0, 7, 8, 8, 40][rng.next() as usize % 5];
            line.extend(frame_bits(rng.byte(), 8, stop));
        }
        line.pop_front().unwrap_or(true) as u64
    });
}

#[test]
fn uart_fits_in_tiny() {
    let (luts, pads) = fit(UART, "tiny256");
    assert!(luts <= 220, "{luts} LUT4");
    assert_eq!(pads, 36);
}

// ------------------------------------------------------------------------------ 09 · Matriz sistólica

type Matrix = [[u64; 2]; 2];

fn product(a: &Matrix, w: &Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..2).map(|k| a[i][k] * w[k][j]).sum()))
}

/// Contenido de `mem_a` para la matriz 0.
fn a_words(a: &Matrix) -> [u64; 2] {
    std::array::from_fn(|k| a[1][k] << 8 | a[0][k])
}

/// Colormap documentado: azul, cian, verde, amarillo y rojo, en 64 niveles.
fn heat(c: u64) -> u16 {
    let level = (c >> 10).min(63) as u16;
    let (up, down) = (level % 16, 15 - level % 16);
    match level / 16 {
        0 => up << 4 | 0xF,
        1 => 0xF << 4 | down,
        2 => up << 8 | 0xF << 4,
        _ => 0xF << 8 | down << 4,
    }
}

fn press(b: &mut Bench, button: &str) {
    b.set(button, 1);
    b.step();
    b.set(button, 0);
}

/// Pulsa un botón de carga y espera los 7 ciclos exactos: 1 de carga, 5 de cálculo y listo.
fn recompute(b: &mut Bench, button: &str) {
    press(b, button);
    for state in [1, 2, 2, 2, 2, 2] {
        assert_eq!(b.get("led") & 15, state);
        b.step();
    }
    assert_eq!(b.get("led") & 15, 4, "listo");
}

/// Los cuatro resultados, recorridos con BTNR; deja elegido el mismo que al empezar.
fn results(b: &mut Bench) -> Matrix {
    let mut c = [[0; 2]; 2];
    for _ in 0..4 {
        let sel = (b.get("led") >> 4 & 15).trailing_zeros() as usize;
        c[sel / 2][sel % 2] = (b.get("led") >> 15) << 16 | b.get("seg_val");
        press(b, "btnr");
        b.step();
    }
    c
}

fn load_w(b: &mut Bench, w: &Matrix) {
    for (row, button) in w.iter().zip(["btnu", "btnd"]) {
        b.set("sw", row[0] << 8 | row[1]);
        recompute(b, button);
    }
}

#[test]
fn systolic_multiplies_exactly() {
    let mut b = Bench::new(SYSTOLIC);
    let mut rng = Rng(9);
    for round in 0..300 {
        let mut cell = || match round {
            0 => 255,
            1 => 0,
            _ => rng.byte() as u64,
        };
        let a: Matrix = std::array::from_fn(|_| std::array::from_fn(|_| cell()));
        let w: Matrix = std::array::from_fn(|_| std::array::from_fn(|_| cell()));
        b.0.load_memory("mem_a", &a_words(&a)).expect("mem_a");
        load_w(&mut b, &w);
        assert_eq!(results(&mut b), product(&a, &w), "{a:?} x {w:?}");
    }
}

/// Pulsar otra vez en mitad de un cálculo no deja restos del anterior.
#[test]
fn systolic_can_be_interrupted() {
    let mut b = Bench::new(SYSTOLIC);
    let w = [[255, 254], [253, 252]];
    for wait in 0..9 {
        load_w(&mut b, &w);
        press(&mut b, "btnc");
        (0..wait).for_each(|_| b.step());
        b.set("rst", 1);
        b.step();
        b.set("rst", 0);
        (0..6).for_each(|_| b.step());
        assert_eq!(results(&mut b), product(&[[255, 0], [0, 255]], &w), "interrumpido tras {wait} ciclos");
    }
}

#[test]
fn systolic_paints_the_heat_map() {
    let stored: [Matrix; 8] = [
        [[255, 0], [0, 255]],
        [[0, 255], [255, 0]],
        [[255, 255], [128, 128]],
        [[200, 100], [50, 25]],
        [[255, 128], [64, 32]],
        [[16, 32], [64, 128]],
        [[210, 15], [90, 240]],
        [[1, 2], [3, 4]],
    ];
    let mut b = Bench::new(SYSTOLIC);
    (0..6).for_each(|_| b.step());
    for (n, a) in stored.iter().enumerate() {
        let c = product(a, &[[180, 60], [40, 220]]);
        assert_eq!(b.get("led") >> 8 & 7, n as u64);
        assert_eq!(results(&mut b), c, "matriz {n}");
        if n % 2 == 1 {
            press(&mut b, "btnl");
        }
        let selected = (b.get("led") >> 4 & 15).trailing_zeros() as i32;
        // Dos cuadros desde cualquier punto del barrido: el segundo ya es homogéneo.
        let mut s = Screen::new();
        s.run(&mut b, 2 * 4096 + 2);
        s.assert_is(&format!("matriz {n}"), |x, y| {
            let (i, j) = (y / 32, x / 32);
            let border = |v: i32| !(2..30).contains(&(v % 32));
            match border(x) || border(y) {
                true if i * 2 + j == selected => 0xFFF,
                true => 0,
                false => heat(c[i as usize][j as usize]),
            }
        });
        recompute(&mut b, "btnc");
    }
    assert_eq!(b.get("led") >> 8 & 7, 0, "tras la octava vuelve a la primera");
}

/// La pantalla se borra una vez por cálculo y nunca a la vez que se escribe.
#[test]
fn systolic_clears_before_painting() {
    let mut b = Bench::new(SYSTOLIC);
    let mut clears = 0;
    for c in 0..12_000 {
        b.set("btnc", (c % 6000 > 5000) as u64);
        b.step();
        clears += b.get("vga_clear");
        assert!(b.get("vga_clear") & b.get("vga_we") == 0);
    }
    assert_eq!(clears, 3, "encendido y dos pulsaciones largas");
}

#[test]
fn systolic_golden() {
    let mut rng = Rng(10);
    golden(SYSTOLIC, 6_000, &mut |c, port| match port {
        "sw" => rng.next(),
        "rst" => (c % 2503 == 0) as u64,
        // Ráfagas de pulsaciones y, entre ellas, tiempo para calcular y pintar.
        _ => (c / 500 % 3 == 0 && rng.next() % 9 == 0) as u64,
    });
}

/// También cabe con los multiplicadores construidos con LUT4.
#[test]
fn systolic_fits_in_edu() {
    let (luts, pads) = fit(SYSTOLIC, "edu1k");
    assert!((600..=1000).contains(&luts), "{luts} LUT4");
    assert_eq!(pads, 81);
    let (_, n) = build(SYSTOLIC, Goal::Speed);
    assert_eq!(n.memories.len(), 2);
}
