//! Banco de trabajo: diseño compilado + `GateSim` + placa virtual + analizador lógico.
//!
//! Es lo que manejan tanto la CLI (`sim`) como cada sesión del servidor web.
//!
//! # Un ciclo
//! 1. El puerto serie pone en `UART_RX` el nivel de este ciclo y el circuito se estabiliza.
//! 2. La placa muestrea `UART_TX` y los pines de la pantalla: son los valores **previos** al flanco.
//! 3. El reloj sube y baja ([`GateSim::step`]).
//!
//! Los LED, el visualizador y la captura muestran el estado que queda después.

use crate::board::uart::{Uart, UartError, UartPins};
use crate::board::vga::{Vga, VgaPins};
use crate::board::{BoardState, SegScan};
use crate::error::Diagnostic;
use crate::flow::Compiled;
use crate::netlist::PortDir;
use crate::sim::{netlist_clock_ports, GateSim, SimError, Simulator, Trace};
use std::sync::Arc;

/// Muestras que conserva el analizador lógico.
pub const TRACE_DEPTH: usize = 4096;
/// Tamaño total de la captura: cada muestra cuesta sus bits más un fijo por señal (lo que ocupa al
/// exportarla). Los diseños con muchísimas señales guardan menos ciclos.
const TRACE_BITS: usize = 16 * 1024 * 1024;
const TRACE_SIGNAL_COST: usize = 3;

/// En las ráfagas rápidas de diseños pequeños, `keep_going` se consulta cada tantos ciclos: solo mirar la hora
/// costaría más de una décima parte del ciclo. Con más de [`SMALL_DESIGN`] celdas se consulta en todos.
const FAST_CHECK: u64 = 16;
const SMALL_DESIGN: usize = 1024;

/// Nets de los periféricos que hay que atender en cada ciclo.
#[derive(Debug, Clone)]
struct Taps {
    uart: UartPins,
    vga: Option<VgaPins>,
    scan: Option<SegScan>,
}

#[derive(Debug, Clone)]
pub struct Workbench {
    compiled: Arc<Compiled>,
    sim: GateSim,
    board: BoardState,
    vga: Vga,
    uart: Uart,
    /// Nivel actual de `UART_RX`.
    rx_level: bool,
    taps: Taps,
    trace: Trace,
}

impl Workbench {
    pub fn new(compiled: Arc<Compiled>) -> Result<Self, SimError> {
        let clocks = clock_ports(&compiled)?;
        let sim = GateSim::new(compiled.netlist.clone(), Some(&clocks))?;
        let signals: Vec<(String, u32)> =
            compiled.netlist.signals.iter().map(|s| (s.name.clone(), s.bits.len() as u32)).collect();
        let cost: usize = signals.iter().map(|s| s.1 as usize + TRACE_SIGNAL_COST).sum::<usize>().max(1);
        let mut trace = Trace::new(signals, TRACE_DEPTH.min(TRACE_BITS / cost));
        trace.set_clocks(&clocks);
        let pins = &compiled.pins;
        let taps = Taps { uart: UartPins::new(pins), vga: VgaPins::new(pins), scan: SegScan::new(pins) };
        let mut w = Workbench {
            compiled,
            sim,
            board: BoardState::default(),
            vga: Vga::default(),
            uart: Uart::default(),
            rx_level: false,
            taps,
            trace,
        };
        w.power_on()?;
        Ok(w)
    }

    /// Como [`new`](Self::new), con el puerto serie a otra velocidad.
    pub fn with_uart(compiled: Arc<Compiled>, cycles_per_bit: u32) -> Result<Self, Diagnostic> {
        let mut w = Self::new(compiled)?;
        w.set_uart_cycles_per_bit(cycles_per_bit)?;
        Ok(w)
    }

    pub fn compiled(&self) -> &Arc<Compiled> {
        &self.compiled
    }
    pub fn sim(&self) -> &GateSim {
        &self.sim
    }
    pub fn board(&self) -> &BoardState {
        &self.board
    }
    pub fn trace(&self) -> &Trace {
        &self.trace
    }
    pub fn vga(&self) -> &Vga {
        &self.vga
    }
    /// `true` si la imagen ha cambiado desde la última llamada.
    pub fn take_vga_dirty(&mut self) -> bool {
        self.vga.take_dirty()
    }
    pub fn uart(&self) -> &Uart {
        &self.uart
    }

    /// Encola bytes hacia `UART_RX`: todos o, si no caben, ninguno. Empiezan a salir en el siguiente ciclo.
    pub fn uart_send(&mut self, bytes: &[u8]) -> Result<(), UartError> {
        if self.taps.uart.rx.is_empty() {
            return Err(UartError::NotConnected);
        }
        self.uart.send(bytes)
    }
    pub fn uart_cycles_per_bit(&self) -> u32 {
        self.uart.cycles_per_bit()
    }
    /// Cambia la velocidad en ambos sentidos. Un carácter ya empezado termina con la anterior.
    pub fn set_uart_cycles_per_bit(&mut self, cycles_per_bit: u32) -> Result<(), UartError> {
        self.uart.set_cycles_per_bit(cycles_per_bit)
    }

    fn drive_rx(&mut self, level: bool) {
        self.rx_level = level;
        for &net in &self.taps.uart.rx {
            self.sim.set_input_net(net, level);
        }
    }

    /// Configura la FPGA y los periféricos. `UART_RX` está ya en reposo cuando arranca el circuito.
    fn power_on(&mut self) -> Result<(), SimError> {
        self.uart.reset();
        self.vga = Vga::default();
        self.drive_rx(true);
        self.sim.reset();
        self.board.clear_outputs();
        self.trace.clear();
        self.refresh()?;
        // Si `UART_TX` está ya en reposo, un inicio en el primer ciclo (`assign tx = rx`) es un inicio.
        if let Some(tx) = self.taps.uart.tx {
            self.uart.sample(self.sim.net(tx));
        }
        Ok(())
    }

    /// Lleva los mandos de la placa al diseño, estabiliza y refresca LED, visualizador y captura.
    fn refresh(&mut self) -> Result<(), SimError> {
        for (net, v) in self.board.input_levels(&self.compiled.pins) {
            self.sim.set_input_net(net, v);
        }
        self.sim.settle()?;
        self.observe();
        Ok(())
    }

    fn observe(&mut self) {
        let sim = &self.sim;
        self.board.update_outputs(&self.compiled.pins, |n| sim.net(n));
        self.trace.record(sim);
    }

    /// Cambia los mandos indicados; `None` los deja como están.
    pub fn set_inputs(
        &mut self,
        switches: Option<u16>,
        buttons: Option<u8>,
        reset: Option<bool>,
    ) -> Result<(), SimError> {
        self.board.switches = switches.unwrap_or(self.board.switches);
        self.board.buttons = buttons.unwrap_or(self.board.buttons) & 31;
        self.board.reset = reset.unwrap_or(self.board.reset);
        self.refresh()
    }

    /// Avanza hasta `cycles` ciclos mientras `keep_going` lo permita. Se consulta tras cada ciclo: en un
    /// contador de rizado enorme uno solo puede costar milisegundos. Devuelve los ciclos ejecutados.
    pub fn step(&mut self, cycles: u64, keep_going: &mut dyn FnMut() -> bool) -> Result<u64, SimError> {
        self.run_burst(cycles, false, keep_going)
    }

    /// Como [`step`](Self::step), pero con `fast_mode` no graba los ciclos intermedios en el analizador lógico.
    /// El estado final del circuito, la placa, la pantalla y el puerto serie es idéntico en ambos modos.
    ///
    /// Tras una ráfaga rápida la captura **vuelve a empezar** con una única muestra, la del último ciclo: lo que no
    /// se ha observado no se puede dibujar. Para ver las ondas del final, basta con terminar con una ráfaga lenta.
    ///
    /// En modo rápido `keep_going` se consulta cada 16 ciclos si el diseño es pequeño y, si no, en todos.
    pub fn run_burst(
        &mut self,
        cycles: u64,
        fast_mode: bool,
        keep_going: &mut dyn FnMut() -> bool,
    ) -> Result<u64, SimError> {
        let nl = &self.compiled.netlist;
        let small = nl.luts.len() + nl.dffs.len() <= SMALL_DESIGN;
        let check = if fast_mode && small { FAST_CHECK } else { 1 };
        // Los dígitos multiplexados solo cambian si lo hacen sus pines. Ninguna lectura vale `u16::MAX`.
        let mut scanned = u16::MAX;
        let mut done = 0;
        let mut result = Ok(());
        while done < cycles && (done == 0 || done % check != 0 || keep_going()) {
            result = self.cycle();
            if result.is_err() {
                break;
            }
            done += 1;
            if let Some(scan) = &self.taps.scan {
                let levels = scan.levels(|n| self.sim.net(n));
                if levels != scanned {
                    scanned = levels;
                    self.board.latch_digits(levels);
                }
            }
            if !fast_mode {
                self.trace.record(&self.sim);
            }
        }
        if done > 0 {
            let sim = &self.sim;
            self.board.update_outputs(&self.compiled.pins, |n| sim.net(n));
        }
        result?;
        if fast_mode && done > 0 {
            self.trace.record(&self.sim);
        }
        Ok(done)
    }

    #[inline]
    fn cycle(&mut self) -> Result<(), SimError> {
        if !self.taps.uart.rx.is_empty() {
            let level = self.uart.next_level();
            if level != self.rx_level {
                self.drive_rx(level);
                self.sim.settle()?;
            }
        }
        let sim = &self.sim;
        if let Some(tx) = self.taps.uart.tx {
            self.uart.sample(sim.net(tx));
        }
        if let Some(pins) = &self.taps.vga {
            self.vga.clock_edge(pins, |n| sim.net(n));
        }
        self.sim.step()
    }

    /// Reconfigura la FPGA: registros y memorias a su valor inicial (con el programa cargado), pantalla en negro y
    /// puerto serie en reposo, con las colas y los contadores vacíos. Se conservan los mandos y la velocidad serie.
    pub fn reset(&mut self) -> Result<(), SimError> {
        self.power_on()
    }

    /// `(ancho, profundidad)` de una memoria lógica.
    pub fn memory_shape(&self, name: &str) -> Option<(u32, u32)> {
        self.compiled.netlist.memories.iter().find(|m| m.name == name).map(|m| (m.width, m.depth))
    }

    /// Recarga una BRAM sin repetir P&R y reinicia el sistema desde el ciclo 0.
    pub fn load_program(&mut self, memory: &str, words: &[u32]) -> Result<(), SimError> {
        let words: Vec<u64> = words.iter().map(|&w| w as u64).collect();
        self.sim.load_memory(memory, &words)?;
        self.reset()
    }

    pub fn vcd(&self) -> String {
        self.trace.to_vcd(&self.compiled.netlist.name)
    }
}

/// Puertos, o bits `nombre[i]` de un puerto, que reciben el reloj de la placa: los asignados a `CLK` o, si no hay ninguno, los que el
/// diseño usa como reloj y no están conectados a otro mando (un pulsador puede ser un reloj manual).
fn clock_ports(c: &Compiled) -> Result<Vec<String>, SimError> {
    let nl = &c.netlist;
    let bound: Vec<_> = c.pins.clock_nets().collect();
    let is_input = |name: &String| nl.port(name).filter(|p| p.dir == PortDir::Input);
    if !bound.is_empty() {
        let inputs = nl.ports.iter().filter(|p| p.dir == PortDir::Input);
        let on_clk = inputs.flat_map(|p| {
            let bits = p.nets.iter().enumerate().filter(|(_, n)| bound.contains(n));
            bits.map(move |(i, _)| if p.nets.len() == 1 { p.name.clone() } else { format!("{}[{i}]", p.name) })
        });
        return Ok(on_clk.collect());
    }
    let mut free = netlist_clock_ports(nl)?;
    free.retain(|name| is_input(name).is_some_and(|p| !c.pins.pins.iter().any(|b| p.nets.contains(&b.net))));
    Ok(free)
}
