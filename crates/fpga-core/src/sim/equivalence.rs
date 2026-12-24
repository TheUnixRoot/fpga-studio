//! Invariante de oro: la netlist sintetizada se comporta exactamente como el RTL.

use super::{BehavioralSim, Clocked, GateSim, SimError, Simulator};
use crate::bits::Bits;
use crate::design::Design;
use crate::netlist::{Netlist, PortDir};
use serde::Serialize;
use std::fmt;
use std::sync::Arc;

/// Momento del ciclo en el que se comparan las salidas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Tras propagar las entradas nuevas.
    Inputs,
    /// Tras el flanco de subida.
    ClockHigh,
    /// Tras el flanco de bajada.
    ClockLow,
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Phase::Inputs => "tras aplicar las entradas",
            Phase::ClockHigh => "tras el flanco de subida",
            Phase::ClockLow => "tras el flanco de bajada",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EquivalenceReport {
    pub cycles: u64,
    /// Valores de salida comparados.
    pub comparisons: u64,
    pub clock_ports: Vec<String>,
    /// Memorias lógicas comparadas al final.
    pub memories: Vec<String>,
}

/// Primera discrepancia. `expected` es siempre el valor del RTL y `got` el de la netlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EquivalenceMismatch {
    Output {
        cycle: u64,
        phase: Phase,
        port: String,
        expected: Bits,
        got: Bits,
    },
    Memory {
        name: String,
        address: usize,
        expected: u64,
        got: u64,
    },
    /// Los puertos o las memorias no tienen la misma forma en ambos lados.
    Interface(String),
    /// Uno de los dos simuladores (`rtl` o `netlist`) ha fallado.
    Simulation {
        cycle: u64,
        engine: &'static str,
        error: SimError,
    },
}

impl fmt::Display for EquivalenceMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EquivalenceMismatch::Output { cycle, phase, port, expected, got } => {
                write!(f, "ciclo {cycle}, {phase}: la salida '{port}' vale {got:?} y se esperaba {expected:?}")
            }
            EquivalenceMismatch::Memory { name, address, expected, got } => {
                write!(f, "memoria '{name}', dirección {address}: contiene {got:#x} y se esperaba {expected:#x}")
            }
            EquivalenceMismatch::Interface(m) => f.write_str(m),
            EquivalenceMismatch::Simulation { cycle, engine, error } => write!(f, "ciclo {cycle}, {engine}: {error}"),
        }
    }
}

impl std::error::Error for EquivalenceMismatch {}

/// Simula `cycles` ciclos del RTL y de la netlist con el mismo estímulo y compara todas las salidas en
/// cada fase, y al final las memorias lógicas presentes en ambos.
///
/// `stimulus(ciclo, puerto, ancho)` se llama en cada ciclo para cada entrada que no sea reloj, en orden
/// de declaración.
pub fn check_equivalence(
    design: &Arc<Design>,
    netlist: &Arc<Netlist>,
    cycles: u64,
    stimulus: &mut dyn FnMut(u64, &str, u32) -> Bits,
) -> Result<EquivalenceReport, EquivalenceMismatch> {
    let mut ports = Vec::new();
    for p in &design.ports {
        let width = design.signals.get(p.signal).map_or(0, |s| s.width);
        let twin = netlist.ports.iter().find(|q| q.name == p.name && q.dir == p.dir);
        if twin.map(|q| q.nets.len()) != Some(width as usize) {
            return Err(EquivalenceMismatch::Interface(format!(
                "el puerto '{}' no tiene la misma dirección y anchura en el RTL y en la netlist",
                p.name
            )));
        }
        ports.push((p.name.as_str(), p.dir, width));
    }
    let failed = |engine, cycle| move |error| EquivalenceMismatch::Simulation { cycle, engine, error };
    // La síntesis puede eliminar un reloj sin uso o revelar uno a través de lógica: se usan todos.
    let mut clocks = super::design_clock_ports(design);
    for c in super::netlist_clock_ports(netlist).map_err(failed("netlist", 0))? {
        if !clocks.contains(&c) {
            clocks.push(c);
        }
    }
    let mut rtl = BehavioralSim::new(design, Some(&clocks)).map_err(failed("rtl", 0))?;
    let mut gate = GateSim::new(netlist.clone(), Some(&clocks)).map_err(failed("netlist", 0))?;

    let mut comparisons = 0;
    for cycle in 0..cycles {
        for phase in [Phase::Inputs, Phase::ClockHigh, Phase::ClockLow] {
            if phase == Phase::Inputs {
                let inputs = ports.iter().filter(|p| p.1 == PortDir::Input);
                for &(name, _, width) in inputs.filter(|p| !clocks.iter().any(|c| c == p.0)) {
                    let v = stimulus(cycle, name, width);
                    rtl.set_input(name, &v);
                    gate.set_input(name, &v);
                }
            } else {
                rtl.set_clocks(phase == Phase::ClockHigh);
                gate.set_clocks(phase == Phase::ClockHigh);
            }
            rtl.settle().map_err(failed("rtl", cycle))?;
            gate.settle().map_err(failed("netlist", cycle))?;
            for &(port, _, width) in ports.iter().filter(|p| p.1 == PortDir::Output) {
                let expected = rtl.output(port).unwrap_or_else(|| Bits::zero(width));
                let got = gate.output(port).unwrap_or_else(|| Bits::zero(width));
                if expected != got {
                    return Err(EquivalenceMismatch::Output { cycle, phase, port: port.to_string(), expected, got });
                }
                comparisons += 1;
            }
        }
    }

    let mut memories = Vec::new();
    for m in &netlist.memories {
        let (Some(expected), Some(got)) = (rtl.read_memory(&m.name), gate.read_memory(&m.name)) else { continue };
        if expected.len() != got.len() {
            return Err(EquivalenceMismatch::Interface(format!(
                "la memoria '{}' tiene {} palabras en el RTL y {} en la netlist",
                m.name,
                expected.len(),
                got.len()
            )));
        }
        if let Some(address) = (0..got.len()).find(|&a| expected[a] != got[a]) {
            let (expected, got) = (expected[address], got[address]);
            return Err(EquivalenceMismatch::Memory { name: m.name.clone(), address, expected, got });
        }
        memories.push(m.name.clone());
    }
    Ok(EquivalenceReport { cycles, comparisons, clock_ports: clocks, memories })
}
