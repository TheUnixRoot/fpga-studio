//! Simulación: dos motores **independientes** con la misma semántica de eventos.
//!
//! * [`GateSim`] evalúa las tablas de verdad de la [`Netlist`](crate::netlist::Netlist) física.
//! * [`BehavioralSim`] interpreta el [`Design`](crate::design::Design) RTL sin pasar por la síntesis.
//!
//! # Semántica de eventos
//! `settle()` repite: (1) estabiliza por completo la lógica combinacional; (2) busca relojes con flanco
//! activo y resets asíncronos activos respecto al último estado estable observado; (3) muestrea las
//! entradas de todos los elementos disparados sobre ese estado; (4) los actualiza a la vez. Termina
//! cuando ya no cambia nada, o con [`SimError::Unstable`] si se agota el límite de iteraciones.
//! Los pulsos espurios dentro de (1) nunca se ven como flancos ni quedan capturados en un latch.
//!
//! En el encendido (construcción y `reset()`) no hay flancos: el valor «anterior» de cada reloj es el
//! que resulta de estabilizar el circuito con los registros en su valor inicial.

mod behavioral;
mod equivalence;
mod gate;
mod order;
mod trace;

#[cfg(test)]
mod tests;

pub use behavioral::{design_clock_ports, BehavioralSim};
pub use equivalence::{check_equivalence, EquivalenceMismatch, EquivalenceReport, Phase};
pub(crate) use gate::netlist_clock_bits;
pub use gate::{netlist_clock_ports, Activity, GateSim};
pub use trace::{Trace, TraceSignal, TraceWindow};

use crate::bits::Bits;
use crate::error::{Diagnostic, Loc, Stage};
use std::fmt;

/// Rondas de eventos (flancos encadenados) permitidas en un solo `settle()`.
const MAX_EVENT_ROUNDS: u32 = 4096;
/// Trabajo máximo (celdas o nodos de expresión evaluados) en un solo `settle()`.
const SETTLE_BUDGET: u64 = 20_000_000;
/// Nombres que se citan en un error de inestabilidad.
const MAX_REPORTED: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SimError {
    /// El circuito oscila; contiene algunas de las señales implicadas.
    Unstable {
        signals: Vec<String>,
    },
    /// La netlist o el diseño no son estructuralmente correctos.
    Invalid(String),
    /// No es una entrada de un solo bit del top.
    NotAClock(String),
    UnknownMemory(String),
    MemoryTooSmall {
        name: String,
        depth: u32,
        words: usize,
    },
}

impl SimError {
    /// Código estable para [`Diagnostic::code`].
    pub fn code(&self) -> &'static str {
        match self {
            SimError::Unstable { .. } => "UNSTABLE",
            SimError::Invalid(_) => "INVALID_NETLIST",
            SimError::NotAClock(_) => "NOT_A_CLOCK",
            SimError::UnknownMemory(_) => "UNKNOWN_MEMORY",
            SimError::MemoryTooSmall { .. } => "MEMORY_TOO_SMALL",
        }
    }
}

impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SimError::Unstable { signals } if signals.is_empty() => {
                write!(f, "el circuito no se estabiliza: hay una oscilación")
            }
            SimError::Unstable { signals } => {
                write!(f, "el circuito no se estabiliza: oscilan {}", signals.join(", "))
            }
            SimError::Invalid(m) => write!(f, "el circuito no se puede simular: {m}"),
            SimError::NotAClock(p) => {
                write!(f, "'{p}' no puede usarse como reloj: no es una entrada de un bit del módulo top")
            }
            SimError::UnknownMemory(m) => write!(f, "no existe ninguna memoria llamada '{m}'"),
            SimError::MemoryTooSmall { name, depth, words } => {
                write!(f, "la memoria '{name}' tiene {depth} palabras y se han intentado cargar {words}")
            }
        }
    }
}

impl std::error::Error for SimError {}

impl From<SimError> for Diagnostic {
    fn from(e: SimError) -> Self {
        Diagnostic::error(Stage::Sim, e.code(), e.to_string(), Loc::default())
    }
}

/// Interfaz común de los dos simuladores.
pub trait Simulator {
    /// Fija una entrada del top (truncando o extendiendo con ceros). `false` si no existe. No propaga.
    fn set_input(&mut self, port: &str, value: &Bits) -> bool;
    /// Propaga los cambios pendientes, incluidos los flancos de reloj que provoquen.
    fn settle(&mut self) -> Result<(), SimError>;
    /// Un ciclo completo: estabiliza, sube los puertos de reloj, estabiliza, los baja y estabiliza.
    fn step(&mut self) -> Result<(), SimError>;
    /// Valor de un puerto de salida del top.
    fn output(&self, port: &str) -> Option<Bits>;
    /// Contenido actual de una memoria lógica.
    fn read_memory(&self, name: &str) -> Option<Vec<u64>>;
    /// Sustituye la imagen de configuración de una memoria desde la dirección 0 (el resto queda a 0) y
    /// la aplica en el acto, propagando el cambio. Los bits que exceden el ancho de palabra se descartan.
    fn load_memory(&mut self, name: &str, words: &[u64]) -> Result<(), SimError>;
    /// Encendido: registros a su valor inicial, memorias a su imagen de configuración, `cycle = 0`.
    /// Las entradas conservan su valor.
    fn reset(&mut self);
    /// Ciclos completados desde el encendido.
    fn cycle(&self) -> u64;
}

/// Control de los relojes por semiciclos, común a los dos motores.
trait Clocked: Simulator {
    fn set_clocks(&mut self, level: bool);

    fn run_cycle(&mut self) -> Result<(), SimError> {
        self.settle()?;
        for level in [false, true, false] {
            self.set_clocks(level);
            self.settle()?;
        }
        Ok(())
    }
}

fn word_mask(width: u32) -> u64 {
    if width >= 64 {
        u64::MAX
    } else {
        (1 << width) - 1
    }
}

/// Imagen de `depth` palabras a partir de `words`, o error si no caben.
fn memory_image(name: &str, width: u32, depth: u32, words: &[u64]) -> Result<Vec<u64>, SimError> {
    if words.len() > depth as usize {
        return Err(SimError::MemoryTooSmall { name: name.to_string(), depth, words: words.len() });
    }
    let mut image: Vec<u64> = words.iter().map(|w| w & word_mask(width)).collect();
    image.resize(depth as usize, 0);
    Ok(image)
}
