//! Banco de trabajo: diseño compilado + `GateSim` + placa virtual + analizador lógico.
//!
//! Es lo que manejan tanto la CLI (`sim`) como cada sesión del servidor web.

use crate::board::BoardState;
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

#[derive(Debug, Clone)]
pub struct Workbench {
    compiled: Arc<Compiled>,
    sim: GateSim,
    board: BoardState,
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
        let mut w = Workbench { compiled, sim, board: BoardState::default(), trace };
        w.refresh()?;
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
        for i in 0..cycles {
            if i > 0 && !keep_going() {
                return Ok(i);
            }
            self.sim.step()?;
            self.observe();
        }
        Ok(cycles)
    }

    /// Reconfigura la FPGA: registros y memorias a su valor inicial (con el programa cargado).
    pub fn reset(&mut self) -> Result<(), SimError> {
        self.sim.reset();
        self.board.clear_outputs();
        self.trace.clear();
        self.refresh()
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

/// Puertos que recibe el reloj de la placa: los asignados a `CLK` o, si no hay ninguno, los que el
/// diseño usa como reloj y no están conectados a otro mando (un pulsador puede ser un reloj manual).
fn clock_ports(c: &Compiled) -> Result<Vec<String>, SimError> {
    let nl = &c.netlist;
    let bound: Vec<_> = c.pins.clock_nets().collect();
    let is_input = |name: &String| nl.port(name).filter(|p| p.dir == PortDir::Input);
    if !bound.is_empty() {
        let on_clk = |p: &&crate::netlist::TopPort| p.dir == PortDir::Input && p.nets.iter().any(|n| bound.contains(n));
        return Ok(nl.ports.iter().filter(on_clk).map(|p| p.name.clone()).collect());
    }
    let mut free = netlist_clock_ports(nl)?;
    free.retain(|name| is_input(name).is_some_and(|p| !c.pins.pins.iter().any(|b| p.nets.contains(&b.net))));
    Ok(free)
}
