//! Placa de desarrollo virtual y fichero de restricciones de pines (`.pcf`).
//!
//! | Pin                 | Dirección | Significado                                                  |
//! |---------------------|-----------|--------------------------------------------------------------|
//! | `CLK`               | entrada   | reloj de la placa                                            |
//! | `RST`               | entrada   | botón de reset, vale 1 mientras se pulsa                     |
//! | `SW[0..15]`         | entrada   | interruptores                                                |
//! | `BTN[0..4]`         | entrada   | botones; alias `BTNC BTNU BTND BTNL BTNR` = 0..4             |
//! | `LED[0..15]`        | salida    | LED, encendido con 1                                         |
//! | `SEG_VAL[0..15]`    | salida    | valor que la placa muestra en hexadecimal en los 4 dígitos   |
//! | `AN[0..3]`          | salida    | selección de dígito, activa a **nivel bajo**; `AN[0]` = derecha |
//! | `SEG[0..6]`         | salida    | segmentos a..g, encendidos a **nivel bajo**                  |
//! | `VGA_X[0..5]`, `VGA_Y[0..5]` | salida | píxel de la pantalla de 64×64; `(0, 0)` = arriba a la izquierda |
//! | `VGA_RGB[0..11]`    | salida    | color RGB444: `[11:8]` rojo, `[7:4]` verde, `[3:0]` azul      |
//! | `VGA_WE`            | salida    | escribe el píxel en el flanco de subida del reloj            |
//! | `VGA_CLEAR`         | salida    | pone la pantalla en negro; gana a `VGA_WE`. Opcional         |
//! | `UART_TX`           | salida    | puerto serie 8N1 del diseño a la placa; en reposo, 1         |
//! | `UART_RX`           | entrada   | puerto serie 8N1 de la placa al diseño; en reposo, 1         |
//!
//! El visualizador se maneja con `SEG_VAL` (la placa decodifica) o, alternativamente, con `AN`/`SEG`
//! multiplexados: la placa memoriza los segmentos de cada dígito mientras su `AN` está activo, así que
//! basta con que el diseño los recorra a cualquier velocidad.
//!
//! La temporización exacta de la pantalla está en [`vga`] y la del puerto serie, en [`uart`].

mod auto;
mod pcf;
#[cfg(test)]
mod tests;
pub mod uart;
pub mod vga;

pub use auto::{active_low_resets, auto_pcf, auto_pcf_with, stray_clocks};
pub use pcf::{bind, parse_pcf, MissingPort, Pcf, PcfEntry, MAX_PCF_BYTES};

use crate::netlist::{NetId, PortDir, NET1};
use serde::{Serialize, Serializer};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BoardPin {
    Clk,
    Rst,
    Sw(u8),
    Btn(u8),
    Led(u8),
    SegVal(u8),
    An(u8),
    Seg(u8),
    VgaX(u8),
    VgaY(u8),
    VgaRgb(u8),
    VgaWe,
    VgaClear,
    UartTx,
    UartRx,
}

/// Banco indexado: nombre, número de pines y constructor.
type Bank = (&'static str, u8, fn(u8) -> BoardPin);
const BANKS: [Bank; 9] = [
    ("SW", 16, BoardPin::Sw),
    ("BTN", 5, BoardPin::Btn),
    ("LED", 16, BoardPin::Led),
    ("SEG_VAL", 16, BoardPin::SegVal),
    ("AN", 4, BoardPin::An),
    ("SEG", 7, BoardPin::Seg),
    ("VGA_X", 6, BoardPin::VgaX),
    ("VGA_Y", 6, BoardPin::VgaY),
    ("VGA_RGB", 12, BoardPin::VgaRgb),
];
/// Pines sin índice.
const SINGLES: [(&str, BoardPin); 6] = [
    ("CLK", BoardPin::Clk),
    ("RST", BoardPin::Rst),
    ("VGA_WE", BoardPin::VgaWe),
    ("VGA_CLEAR", BoardPin::VgaClear),
    ("UART_TX", BoardPin::UartTx),
    ("UART_RX", BoardPin::UartRx),
];
const BUTTON_ALIASES: [&str; 5] = ["BTNC", "BTNU", "BTND", "BTNL", "BTNR"];
const PIN_HELP: &str =
    "CLK, RST, SW[0..15], BTN[0..4] (BTNC BTNU BTND BTNL BTNR), LED[0..15], SEG_VAL[0..15], AN[0..3], SEG[0..6], \
     VGA_X[0..5], VGA_Y[0..5], VGA_RGB[0..11], VGA_WE, VGA_CLEAR, UART_TX, UART_RX";

impl BoardPin {
    /// Acepta `SW[3]`, `SW3`, `BTNC`, `CLK`..., sin distinguir mayúsculas.
    pub fn parse(text: &str) -> Option<BoardPin> {
        match Self::parse_range(text)?.as_slice() {
            [p] => Some(*p),
            _ => None,
        }
    }

    /// Como [`parse`](Self::parse), pero admite además rangos `SW[7:0]` (en el orden escrito).
    fn parse_range(text: &str) -> Option<Vec<BoardPin>> {
        let up = text.to_ascii_uppercase();
        if let Some(&(_, pin)) = SINGLES.iter().find(|s| s.0 == up) {
            return Some(vec![pin]);
        }
        if let Some(i) = BUTTON_ALIASES.iter().position(|a| *a == up) {
            return Some(vec![BoardPin::Btn(i as u8)]);
        }
        let split = up.find(|c: char| c == '[' || c.is_ascii_digit())?;
        let (bank, rest) = up.split_at(split);
        let &(_, count, make) = BANKS.iter().find(|b| b.0 == bank)?;
        let index = match rest.strip_prefix('[') {
            Some(r) => r.strip_suffix(']')?,
            None if rest.contains(':') => return None,
            None => rest,
        };
        let (hi, lo) = index.split_once(':').unwrap_or((index, index));
        let (hi, lo) = (parse_index(hi)?, parse_index(lo)?);
        if hi.max(lo) >= count as u32 {
            return None;
        }
        Some(range(hi, lo).map(|i| make(i as u8)).collect())
    }

    /// Dirección **vista desde el diseño**: los interruptores son entradas y los LED, salidas.
    pub fn dir(self) -> PortDir {
        match self {
            BoardPin::Clk | BoardPin::Rst | BoardPin::Sw(_) | BoardPin::Btn(_) | BoardPin::UartRx => PortDir::Input,
            _ => PortDir::Output,
        }
    }

    /// Banco (o nombre completo, si no lleva índice) y posición dentro de él.
    fn bank_index(self) -> (&'static str, usize) {
        match self {
            BoardPin::Clk => ("CLK", 0),
            BoardPin::Rst => ("RST", 0),
            BoardPin::Sw(i) => ("SW", i as usize),
            BoardPin::Btn(i) => ("BTN", i as usize),
            BoardPin::Led(i) => ("LED", i as usize),
            BoardPin::SegVal(i) => ("SEG_VAL", i as usize),
            BoardPin::An(i) => ("AN", i as usize),
            BoardPin::Seg(i) => ("SEG", i as usize),
            BoardPin::VgaX(i) => ("VGA_X", i as usize),
            BoardPin::VgaY(i) => ("VGA_Y", i as usize),
            BoardPin::VgaRgb(i) => ("VGA_RGB", i as usize),
            BoardPin::VgaWe => ("VGA_WE", 0),
            BoardPin::VgaClear => ("VGA_CLEAR", 0),
            BoardPin::UartTx => ("UART_TX", 0),
            BoardPin::UartRx => ("UART_RX", 0),
        }
    }
}

impl fmt::Display for BoardPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, index) = self.bank_index();
        if SINGLES.iter().any(|s| s.0 == name) {
            f.write_str(name)
        } else {
            write!(f, "{name}[{index}]")
        }
    }
}

/// Se serializa como texto: `"SW[3]"`.
impl Serialize for BoardPin {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Índice decimal pequeño, sin signo ni espacios.
fn parse_index(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Recorre `hi..=lo` en el orden escrito, sea ascendente o descendente.
fn range(hi: u32, lo: u32) -> impl Iterator<Item = u32> {
    let n = hi.abs_diff(lo);
    (0..=n).map(move |k| if hi >= lo { hi - k } else { hi + k })
}

/// Recorta texto del usuario para citarlo en un mensaje.
pub(crate) fn quote(s: &str) -> String {
    const MAX: usize = 40;
    let mut out: String = s.chars().take(MAX).collect();
    if s.chars().nth(MAX).is_some() {
        out.push('…');
    }
    out
}

/// Candidato más parecido a `name` (distancia de edición, sin distinguir mayúsculas), si lo hay.
pub(crate) fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    const MAX_LEN: usize = 48;
    const MAX_CANDIDATES: usize = 1000;
    let a: Vec<char> = name.chars().take(MAX_LEN + 1).flat_map(char::to_lowercase).collect();
    if a.len() > MAX_LEN {
        return None;
    }
    let limit = ((a.len() + 1) / 3).max(1);
    let mut best: Option<(usize, &str)> = None;
    for cand in candidates.take(MAX_CANDIDATES) {
        let b: Vec<char> = cand.chars().take(MAX_LEN + 1).flat_map(char::to_lowercase).collect();
        if b.len() > MAX_LEN || a.len().abs_diff(b.len()) > limit {
            continue;
        }
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut diag = i;
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let subst = diag + (ca != cb) as usize;
                diag = row[j + 1];
                row[j + 1] = subst.min(diag + 1).min(row[j] + 1);
            }
        }
        let dist = row[b.len()];
        if dist <= limit && best.is_none_or(|(d, _)| dist < d) {
            best = Some((dist, cand));
        }
    }
    best.map(|(_, c)| c)
}

/// Un bit de puerto conectado a un pin de la placa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BoundPin {
    /// Índice del puerto en la lista pasada a [`bind`] (`Netlist::ports`).
    pub port: usize,
    /// Bit dentro del puerto, 0 = menos significativo.
    pub bit: usize,
    pub net: NetId,
    pub pin: BoardPin,
}

/// Correspondencia entre pads del diseño y pines de la placa, ordenada por puerto y bit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PinMap {
    pub pins: Vec<BoundPin>,
}

impl PinMap {
    /// Pines que la placa entrega al diseño (`CLK` incluido).
    pub fn inputs(&self) -> impl Iterator<Item = &BoundPin> {
        self.pins.iter().filter(|p| p.pin.dir() == PortDir::Input)
    }
    /// Pines que el diseño controla.
    pub fn outputs(&self) -> impl Iterator<Item = &BoundPin> {
        self.pins.iter().filter(|p| p.pin.dir() == PortDir::Output)
    }
    /// Nets conectados al reloj de la placa.
    pub fn clock_nets(&self) -> impl Iterator<Item = NetId> + '_ {
        self.pins.iter().filter(|p| p.pin == BoardPin::Clk).map(|p| p.net)
    }
    /// Pin asignado a un bit de puerto.
    pub fn pin_of(&self, port: usize, bit: usize) -> Option<BoardPin> {
        self.pins.iter().find(|p| p.port == port && p.bit == bit).map(|p| p.pin)
    }
    /// Cómo maneja el diseño el visualizador. `SEG_VAL` tiene prioridad sobre `AN`/`SEG`.
    pub fn seg_mode(&self) -> SegMode {
        let has = |f: fn(&BoardPin) -> bool| self.pins.iter().any(|p| f(&p.pin));
        if has(|p| matches!(p, BoardPin::SegVal(_))) {
            SegMode::Value
        } else if has(|p| matches!(p, BoardPin::An(_) | BoardPin::Seg(_))) {
            SegMode::Multiplexed
        } else {
            SegMode::Off
        }
    }
    /// Algún pin de la pantalla está conectado.
    pub fn has_vga(&self) -> bool {
        self.pins.iter().any(|p| p.pin.bank_index().0.starts_with("VGA_"))
    }
    /// Algún pin del puerto serie está conectado.
    pub fn has_uart(&self) -> bool {
        self.pins.iter().any(|p| matches!(p.pin, BoardPin::UartTx | BoardPin::UartRx))
    }
}

/// Pines `AN`/`SEG` del visualizador multiplexado. Es lo único de los mandos y luces de la placa que tiene memoria
/// y hay que mirar en todos los ciclos; el resto depende solo del estado final.
#[derive(Debug, Clone)]
pub(crate) struct SegScan {
    /// `AN[0..3]` y `SEG[0..6]`; los no conectados leen 1 (inactivos).
    nets: [NetId; 11],
}

impl SegScan {
    /// `None` si el diseño no multiplexa el visualizador.
    pub fn new(map: &PinMap) -> Option<SegScan> {
        let mut nets = [NET1; 11];
        for p in &map.pins {
            let slot = match p.pin {
                BoardPin::An(i) => nets.get_mut(i as usize),
                BoardPin::Seg(i) => nets.get_mut(4 + i as usize),
                _ => None,
            };
            if let Some(s) = slot {
                *s = p.net;
            }
        }
        (map.seg_mode() == SegMode::Multiplexed).then_some(SegScan { nets })
    }
    /// Niveles de todos los pines, para saber si han cambiado.
    pub fn levels(&self, net: impl Fn(NetId) -> bool) -> u16 {
        self.nets.iter().rev().fold(0, |w, &n| w << 1 | net(n) as u16)
    }
}

/// Forma en que el diseño controla el visualizador de 7 segmentos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SegMode {
    /// Sin conectar: apagado.
    #[default]
    Off,
    /// `SEG_VAL`: la placa decodifica el valor en hexadecimal.
    Value,
    /// `AN`/`SEG` multiplexados por el diseño.
    Multiplexed,
}

/// Segmentos encendidos de un dígito hexadecimal: bit 0 = a ... bit 6 = g.
pub fn hex_segments(digit: u8) -> u8 {
    const FONT: [u8; 16] =
        [0x3F, 0x06, 0x5B, 0x4F, 0x66, 0x6D, 0x7D, 0x07, 0x7F, 0x6F, 0x77, 0x7C, 0x39, 0x5E, 0x79, 0x71];
    FONT[(digit & 15) as usize]
}

/// Estado visible de la placa: mandos que mueve el usuario y salidas que muestra.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct BoardState {
    pub switches: u16,
    /// Bits 0..4 = `BTN[0..4]`, 1 = pulsado.
    pub buttons: u8,
    /// Botón de reset pulsado.
    pub reset: bool,
    pub leds: u16,
    /// Valor de `SEG_VAL` (0 en los demás modos).
    pub seg_value: u16,
    /// Segmentos **encendidos** (1 = luz) de cada dígito, sea cual sea el modo. Bit 0 = a ... bit 6 = g;
    /// `digits[0]` es el dígito de la derecha.
    pub digits: [u8; 4],
    pub seg_mode: SegMode,
}

impl BoardState {
    /// Nivel que la placa pone en un pin de entrada. `None` para las salidas, para `CLK`, que lo genera
    /// el simulador, y para `UART_RX`, que lo genera [`uart::Uart`].
    pub fn input_value(&self, pin: BoardPin) -> Option<bool> {
        let bit = |v: u16, i: u8| v.checked_shr(i as u32).unwrap_or(0) & 1 == 1;
        match pin {
            BoardPin::Rst => Some(self.reset),
            BoardPin::Sw(i) => Some(bit(self.switches, i)),
            BoardPin::Btn(i) => Some(bit(self.buttons as u16, i)),
            _ => None,
        }
    }

    /// `(net, valor)` de todas las entradas del diseño conectadas a la placa, salvo el reloj.
    pub fn input_levels<'a>(&'a self, map: &'a PinMap) -> impl Iterator<Item = (NetId, bool)> + 'a {
        map.pins.iter().filter_map(|p| Some((p.net, self.input_value(p.pin)?)))
    }

    /// Actualiza LED y visualizador con los valores ya estabilizados de los nets. En modo multiplexado
    /// hay que llamarla cada vez que cambien las salidas (como mínimo una vez por ciclo de reloj), o se
    /// perderá el barrido de algún dígito.
    pub fn update_outputs(&mut self, map: &PinMap, net: impl Fn(NetId) -> bool) {
        self.leds = 0;
        self.seg_value = 0;
        // Los pines activos a nivel bajo sin conectar se quedan inactivos.
        let (mut anodes, mut lit) = (0u8, 0u8);
        let mask = |i: u8| 1u16.checked_shl(i as u32).unwrap_or(0);
        for p in map.outputs() {
            let v = net(p.net);
            match p.pin {
                BoardPin::Led(i) if v => self.leds |= mask(i),
                BoardPin::SegVal(i) if v => self.seg_value |= mask(i),
                BoardPin::An(i) if !v => anodes |= mask(i) as u8,
                BoardPin::Seg(i) if !v => lit |= mask(i) as u8,
                _ => {}
            }
        }
        self.seg_mode = map.seg_mode();
        for (i, d) in self.digits.iter_mut().enumerate() {
            match self.seg_mode {
                SegMode::Off => *d = 0,
                SegMode::Value => *d = hex_segments((self.seg_value >> (4 * i)) as u8),
                SegMode::Multiplexed if anodes >> i & 1 == 1 => *d = lit,
                SegMode::Multiplexed => {}
            }
        }
    }

    /// Memoriza en los dígitos los niveles de [`SegScan::levels`]: lo mismo que hace
    /// [`update_outputs`](Self::update_outputs) en modo multiplexado.
    pub(crate) fn latch_digits(&mut self, levels: u16) {
        let lit = (!levels >> 4 & 0x7F) as u8;
        for (_, d) in self.digits.iter_mut().enumerate().filter(|(i, _)| levels >> i & 1 == 0) {
            *d = lit;
        }
    }

    /// Apaga las salidas (al reconfigurar la FPGA) conservando la posición de los mandos.
    pub fn clear_outputs(&mut self) {
        *self =
            BoardState { switches: self.switches, buttons: self.buttons, reset: self.reset, ..BoardState::default() };
    }
}
