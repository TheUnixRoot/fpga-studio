//! Puerto serie 8N1: 1 bit de inicio (0), 8 de datos empezando por el menos significativo y 1 de parada (1).
//!
//! La placa serializa y deserializa de verdad; cada bit dura [`Uart::cycles_per_bit`] ciclos (`N`) de su reloj.
//!
//! * **`UART_RX`** (placa → diseño): el nivel de cada ciclo se aplica y estabiliza **antes** de su flanco de
//!   subida, y se mantiene hasta el ciclo siguiente. Un byte ocupa exactamente `10·N` ciclos y el siguiente de
//!   la cola empieza sin pausa. En reposo vale 1.
//! * **`UART_TX`** (diseño → placa): se muestrea **una vez por ciclo**, con el valor estabilizado justo antes
//!   del flanco. Si `t` es el primer ciclo a 0 tras un reposo, el bit de inicio se confirma en `t + N/2` (si ha
//!   vuelto a 1 era un pulso espurio y se descarta), el bit `i` se lee en `t + N/2 + (i+1)·N` y el de parada en
//!   `t + N/2 + 9·N`. Un byte solo cuenta como recibido si su bit de parada vale 1; si no, es un error de trama.
//!
//! Un inicio exige un flanco de bajada: ni una línea a 0 desde el encendido ni la que se queda a 0 tras un
//! error de trama producen nada hasta que vuelve al reposo.

use super::{BoardPin, PinMap};
use crate::error::{Diagnostic, Loc, Stage};
use crate::netlist::NetId;
use std::collections::VecDeque;
use std::fmt;

pub const DEFAULT_CYCLES_PER_BIT: u32 = 8;
/// Con 1 ciclo por bit no habría dónde confirmar el inicio. El máximo cubre 1200 baudios a 78 MHz.
pub const CYCLES_PER_BIT_RANGE: std::ops::RangeInclusive<u32> = 2..=65535;
/// Bytes que pueden esperar a ser enviados al diseño.
pub const MAX_QUEUE: usize = 64 * 1024;
/// Últimos bytes recibidos que se conservan.
pub const MAX_LOG: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UartError {
    /// Se quiere enviar, pero el diseño no tiene nada en `UART_RX`.
    NotConnected,
    /// No caben `bytes` más; no se ha encolado ninguno.
    QueueFull {
        bytes: usize,
        free: usize,
    },
    CyclesPerBit(u32),
}

impl UartError {
    /// Código estable para [`Diagnostic::code`].
    pub fn code(&self) -> &'static str {
        match self {
            UartError::NotConnected => "UART_NOT_CONNECTED",
            UartError::QueueFull { .. } => "UART_QUEUE_FULL",
            UartError::CyclesPerBit(_) => "UART_CYCLES_PER_BIT",
        }
    }
}

impl fmt::Display for UartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UartError::NotConnected => {
                write!(f, "el diseño no escucha el puerto serie: ninguna entrada está conectada a UART_RX")
            }
            UartError::QueueFull { bytes, .. } if *bytes > MAX_QUEUE => {
                write!(f, "se quieren enviar {bytes} bytes de una vez y el máximo es {MAX_QUEUE}: divide el envío")
            }
            UartError::QueueFull { bytes, free } => write!(
                f,
                "la cola del puerto serie está llena: se quieren enviar {bytes} bytes y solo caben {free} (máximo \
                 {MAX_QUEUE}); avanza la simulación para que el diseño los lea"
            ),
            UartError::CyclesPerBit(n) => write!(
                f,
                "{n} ciclos por bit no es una velocidad válida del puerto serie: debe estar entre {} y {}",
                CYCLES_PER_BIT_RANGE.start(),
                CYCLES_PER_BIT_RANGE.end()
            ),
        }
    }
}

impl std::error::Error for UartError {}

impl From<UartError> for Diagnostic {
    fn from(e: UartError) -> Self {
        Diagnostic::error(Stage::Sim, e.code(), e.to_string(), Loc::default())
    }
}

/// Carácter que se está enviando al diseño.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sending {
    /// Bits que faltan, el actual en el 0.
    frame: u16,
    bits: u8,
    /// Ciclos que le quedan al bit actual.
    left: u32,
    /// Ciclos por bit con los que empezó.
    period: u32,
}

/// Estado del receptor de `UART_TX`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Receiver {
    /// Esperando ver la línea en reposo (encendido o error de trama).
    WaitIdle,
    Idle,
    Frame {
        /// Ciclos hasta la próxima lectura a mitad de bit.
        left: u32,
        period: u32,
        /// Bits leídos: 0 = falta confirmar el inicio, 1..=8 = datos, 9 = falta el de parada.
        bit: u8,
        data: u8,
    },
}

/// Lado de la placa del puerto serie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uart {
    cycles_per_bit: u32,
    queue: VecDeque<u8>,
    sending: Option<Sending>,
    sent: u64,
    receiver: Receiver,
    log: VecDeque<u8>,
    received: u64,
    framing_errors: u64,
}

impl Default for Uart {
    fn default() -> Self {
        Uart {
            cycles_per_bit: DEFAULT_CYCLES_PER_BIT,
            queue: VecDeque::new(),
            sending: None,
            sent: 0,
            receiver: Receiver::WaitIdle,
            log: VecDeque::new(),
            received: 0,
            framing_errors: 0,
        }
    }
}

impl Uart {
    pub fn new(cycles_per_bit: u32) -> Result<Uart, UartError> {
        let mut u = Uart::default();
        u.set_cycles_per_bit(cycles_per_bit)?;
        Ok(u)
    }

    pub fn cycles_per_bit(&self) -> u32 {
        self.cycles_per_bit
    }
    /// Los caracteres ya empezados, en ambos sentidos, terminan a la velocidad anterior.
    pub fn set_cycles_per_bit(&mut self, n: u32) -> Result<(), UartError> {
        if !CYCLES_PER_BIT_RANGE.contains(&n) {
            return Err(UartError::CyclesPerBit(n));
        }
        self.cycles_per_bit = n;
        Ok(())
    }

    /// Encola todos los bytes o, si no caben, ninguno.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), UartError> {
        let free = MAX_QUEUE.saturating_sub(self.queue.len());
        if bytes.len() > free {
            return Err(UartError::QueueFull { bytes: bytes.len(), free });
        }
        self.queue.extend(bytes);
        Ok(())
    }

    /// Bytes que faltan por entregar al diseño, contando el que está a medias.
    pub fn pending(&self) -> usize {
        self.queue.len() + self.sending.is_some() as usize
    }
    /// Bytes entregados por completo al diseño desde la configuración.
    pub fn sent(&self) -> u64 {
        self.sent
    }
    /// Bytes recibidos del diseño desde la configuración, incluidos los que el registro ya no conserva.
    pub fn received(&self) -> u64 {
        self.received
    }
    /// Caracteres descartados porque su bit de parada valía 0: casi siempre, velocidades distintas.
    pub fn framing_errors(&self) -> u64 {
        self.framing_errors
    }

    /// `UART_TX` está a 1 y sin ningún carácter a medias.
    pub fn is_idle(&self) -> bool {
        self.receiver == Receiver::Idle
    }

    /// Bytes recibidos a partir del número `from` (0 = el primero desde la configuración), precedidos del número
    /// del primero que se devuelve: es mayor que `from` si el registro ya ha descartado alguno.
    pub fn received_since(&self, from: u64) -> (u64, Vec<u8>) {
        let oldest = self.received - self.log.len() as u64;
        let start = from.clamp(oldest, self.received);
        (start, self.log.range((start - oldest) as usize..).copied().collect())
    }

    /// Texto recibido que conserva el registro. Lo que no es UTF-8 se sustituye por `�`.
    pub fn received_text(&self) -> String {
        let (start, bytes) = self.received_since(0);
        // El registro circular puede haber partido el primer carácter.
        let cut = if start > 0 { bytes.iter().take(3).take_while(|&&b| b & 0xC0 == 0x80).count() } else { 0 };
        String::from_utf8_lossy(&bytes[cut..]).into_owned()
    }

    /// Reconfiguración: vacía colas y contadores y corta los caracteres a medias. Conserva la velocidad.
    pub(crate) fn reset(&mut self) {
        *self = Uart { cycles_per_bit: self.cycles_per_bit, ..Uart::default() };
    }

    /// Nivel de `UART_RX` durante el ciclo que va a empezar. Se llama una vez por ciclo.
    pub(crate) fn next_level(&mut self) -> bool {
        if self.sending.is_none() {
            let Some(byte) = self.queue.pop_front() else { return true };
            let period = self.cycles_per_bit;
            self.sending = Some(Sending { frame: 1 << 9 | (byte as u16) << 1, bits: 10, left: period, period });
        }
        let Some(s) = &mut self.sending else { return true };
        let level = s.frame & 1 == 1;
        s.left -= 1;
        if s.left == 0 {
            s.left = s.period;
            s.frame >>= 1;
            s.bits -= 1;
            if s.bits == 0 {
                self.sending = None;
                self.sent += 1;
            }
        }
        level
    }

    /// Muestra de `UART_TX` en un ciclo.
    pub(crate) fn sample(&mut self, level: bool) {
        match &mut self.receiver {
            Receiver::WaitIdle if level => self.receiver = Receiver::Idle,
            Receiver::Idle if !level => {
                let period = self.cycles_per_bit;
                self.receiver = Receiver::Frame { left: period / 2, period, bit: 0, data: 0 };
            }
            Receiver::WaitIdle | Receiver::Idle => {}
            Receiver::Frame { left, period, bit, data } => {
                *left -= 1;
                if *left > 0 {
                    return;
                }
                *left = *period;
                match *bit {
                    0 if level => self.receiver = Receiver::Idle,
                    0 => *bit = 1,
                    1..=8 => {
                        *data = *data >> 1 | (level as u8) << 7;
                        *bit += 1;
                    }
                    _ => {
                        let byte = *data;
                        self.receiver = if level { Receiver::Idle } else { Receiver::WaitIdle };
                        if level {
                            self.record(byte);
                        } else {
                            self.framing_errors += 1;
                        }
                    }
                }
            }
        }
    }

    fn record(&mut self, byte: u8) {
        if self.log.len() == MAX_LOG {
            self.log.pop_front();
        }
        self.log.push_back(byte);
        self.received += 1;
    }
}

/// Nets conectados al puerto serie.
#[derive(Debug, Clone, Default)]
pub(crate) struct UartPins {
    /// Un pin de entrada puede alimentar varios puertos.
    pub rx: Vec<NetId>,
    pub tx: Option<NetId>,
}

impl UartPins {
    pub fn new(map: &PinMap) -> UartPins {
        let of = |pin| map.pins.iter().filter(move |p| p.pin == pin).map(|p| p.net);
        UartPins { rx: of(BoardPin::UartRx).collect(), tx: of(BoardPin::UartTx).next() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Muestras de un carácter con el bit de parada indicado.
    fn frame(byte: u8, stop: bool, n: usize) -> impl Iterator<Item = bool> {
        let bits = (stop as u16) << 9 | (byte as u16) << 1;
        (0..10 * n).map(move |i| bits >> (i / n) & 1 == 1)
    }
    fn feed(u: &mut Uart, levels: impl IntoIterator<Item = bool>) {
        levels.into_iter().for_each(|l| u.sample(l));
    }
    fn uart(n: u32) -> Uart {
        Uart::new(n).unwrap()
    }

    #[test]
    fn serialised_frames_are_exact_and_back_to_back() {
        for n in [2u32, 3, 8, 13] {
            let mut u = uart(n);
            u.send(b"\x55\xA3").unwrap();
            let line: Vec<bool> = (0..20 * n).map(|_| u.next_level()).collect();
            let want: Vec<bool> = frame(0x55, true, n as usize).chain(frame(0xA3, true, n as usize)).collect();
            assert_eq!(line, want, "{n} ciclos por bit");
            assert_eq!((u.pending(), u.sent()), (0, 2));
            assert!((0..50).all(|_| u.next_level()), "en reposo vale 1");
        }
    }

    #[test]
    fn loopback_recovers_every_byte_at_any_rate() {
        for n in [2u32, 3, 4, 5, 8, 31] {
            let (mut u, all): (_, Vec<u8>) = (uart(n), (0..=255).collect());
            u.sample(true);
            u.send(&all).unwrap();
            for _ in 0..256 * 10 * n {
                let l = u.next_level();
                u.sample(l);
            }
            assert_eq!(u.received_since(0), (0, all), "{n} ciclos por bit");
            assert_eq!(u.framing_errors(), 0);
        }
    }

    #[test]
    fn stuck_lines_and_breaks_do_not_produce_garbage() {
        let mut u = uart(8);
        feed(&mut u, (0..100_000).map(|_| false));
        assert_eq!((u.received(), u.framing_errors()), (0, 0), "nunca ha estado en reposo");
        feed(&mut u, [true]);
        feed(&mut u, (0..100_000).map(|_| false));
        assert_eq!((u.received(), u.framing_errors()), (0, 1), "un corte cuenta un solo error");
        feed(&mut u, [true]);
        feed(&mut u, frame(b'k', true, 8));
        assert_eq!((u.received_text().as_str(), u.framing_errors()), ("k", 1));
    }

    #[test]
    fn false_starts_are_rejected_and_bad_stops_counted() {
        let mut u = uart(8);
        // 4 ciclos a 0: en la mitad del bit la línea ya ha vuelto a 1.
        for low in 1..=4 {
            feed(&mut u, [true]);
            feed(&mut u, (0..low).map(|_| false));
            feed(&mut u, (0..200).map(|_| true));
        }
        assert_eq!((u.received(), u.framing_errors()), (0, 0));
        feed(&mut u, frame(b'x', false, 8));
        feed(&mut u, [true; 3]);
        feed(&mut u, frame(b'y', true, 8));
        assert_eq!((u.received_text().as_str(), u.framing_errors()), ("y", 1));
    }

    #[test]
    fn slightly_wrong_clocks_are_tolerated() {
        // El emisor va un 4 % rápido o lento: el muestreo a mitad de bit lo absorbe.
        for n in [96usize, 104] {
            let mut u = uart(100);
            feed(&mut u, [true]);
            "¡Hola!".bytes().for_each(|b| feed(&mut u, frame(b, true, n)));
            feed(&mut u, [true; 100]);
            assert_eq!((u.received_text().as_str(), u.framing_errors()), ("¡Hola!", 0));
        }
    }

    #[test]
    fn limits_are_errors_or_rings() {
        for bad in [0, 1, 65536, u32::MAX] {
            assert_eq!(Uart::new(bad), Err(UartError::CyclesPerBit(bad)));
        }
        let mut u = uart(65535);
        u.send(&vec![7; MAX_QUEUE - 1]).unwrap();
        assert_eq!(u.send(&[1, 2]), Err(UartError::QueueFull { bytes: 2, free: 1 }));
        assert_eq!(u.pending(), MAX_QUEUE - 1);
        u.send(&[1]).unwrap();
        assert!(Diagnostic::from(u.send(&[1]).unwrap_err()).message.contains("solo caben 0"));

        let mut u = uart(2);
        let euros = "€".repeat(MAX_LOG / 3 + 2);
        euros.bytes().for_each(|b| u.record(b));
        assert_eq!((u.received(), u.log.len()), (euros.len() as u64, MAX_LOG));
        let text = u.received_text();
        assert!(text.chars().all(|c| c == '€') && text.len() > MAX_LOG - 3, "sin caracteres partidos");
        let lost = u.received() - MAX_LOG as u64;
        assert_eq!(u.received_since(0).0, lost);
        assert_eq!(u.received_since(u.received() - 3), (u.received() - 3, "€".into()));
        assert_eq!(u.received_since(u64::MAX), (u.received(), vec![]));
        for b in [0xFF, b'a'] {
            u.record(b);
        }
        assert!(u.received_text().ends_with("\u{FFFD}a"));
    }

    #[test]
    fn rate_changes_apply_to_the_next_character() {
        let mut u = uart(4);
        u.send(b"AB").unwrap();
        let mut line = vec![u.next_level()];
        u.set_cycles_per_bit(6).unwrap();
        line.extend((0..99).map(|_| u.next_level()));
        assert_eq!(line, frame(b'A', true, 4).chain(frame(b'B', true, 6)).collect::<Vec<_>>());
        u.reset();
        assert_eq!(u.cycles_per_bit(), 6);
    }
}
