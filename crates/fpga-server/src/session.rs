//! Sesiones de laboratorio: una placa simulada independiente por pestaña o alumno.

use axum::body::Bytes;
use fpga_core::workbench::Workbench;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::OwnedMutexGuard;

/// Sesiones simultáneas (varias aulas); al superar el máximo se descarta la que lleva más tiempo sin usarse.
pub const MAX_SESSIONS: usize = 128;
/// Memoria aproximada de todas las sesiones: unos pocos diseños enormes desalojan a los menos usados.
const MAX_WEIGHT: usize = 384 << 20;

/// Pantalla, cola y registro del puerto serie, llenos.
const PERIPHERALS: usize = 256 << 10;

/// Sumado a la espera de `Pool` queda por debajo del plazo de inactividad de `net`: ver `pool::MAX_WAIT`.
const LOCK_WAIT: Duration = Duration::from_secs(40);

pub struct Lab {
    /// Con cerrojo asíncrono: las peticiones que esperan turno en una sesión no ocupan ningún hilo.
    bench: Arc<tokio::sync::Mutex<Workbench>>,
    /// Turno de la petición de síntesis que lo creó; identifica al diseño en las respuestas.
    pub design: u64,
    /// Informe JSON de la última síntesis, para recuperar la interfaz al recargar la página.
    pub report: Bytes,
    weight: usize,
}

impl Lab {
    pub fn new(design: u64, bench: Workbench, report: Bytes) -> Self {
        // La netlist y el P&R en memoria ocupan aproximadamente lo mismo que su JSON.
        let weight = 2 * report.len() + bench.trace().max_bytes() + PERIPHERALS;
        Lab { bench: Arc::new(tokio::sync::Mutex::new(bench)), design, report, weight }
    }

    /// Espera el turno en la placa; `None` si no llega a tiempo.
    pub async fn lock(&self) -> Option<OwnedMutexGuard<Workbench>> {
        tokio::time::timeout(LOCK_WAIT, self.bench.clone().lock_owned()).await.ok()
    }
}

struct Slot {
    last_use: u64,
    lab: Arc<Lab>,
}

#[derive(Default)]
struct Inner {
    clock: u64,
    labs: HashMap<String, Slot>,
}

#[derive(Default)]
pub struct Sessions(Mutex<Inner>);

/// Un `panic` en otra petición no debe inutilizar el servidor: se ignora el envenenamiento.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Sessions {
    pub fn get(&self, id: &str) -> Option<Arc<Lab>> {
        let mut inner = lock(&self.0);
        inner.clock += 1;
        let now = inner.clock;
        let slot = inner.labs.get_mut(id)?;
        slot.last_use = now;
        Some(slot.lab.clone())
    }

    /// Turno de una petición de síntesis, en orden de llegada.
    pub fn ticket(&self) -> u64 {
        let mut inner = lock(&self.0);
        inner.clock += 1;
        inner.clock
    }

    /// Instala un diseño, salvo que la sesión ya tenga el de una petición posterior: las síntesis
    /// concurrentes pueden terminar en cualquier orden y debe quedar la última pedida.
    pub fn insert(&self, id: &str, lab: Lab) {
        // Liberar un diseño enorme lleva milisegundos: se hace al salir, ya sin el cerrojo, que también
        // toman las peticiones atendidas en el reactor.
        let mut dropped = Vec::new();
        let mut inner = lock(&self.0);
        inner.clock += 1;
        let last_use = inner.clock;
        if inner.labs.get(id).is_some_and(|s| s.lab.design > lab.design) {
            return;
        }
        dropped.extend(inner.labs.insert(id.to_string(), Slot { last_use, lab: Arc::new(lab) }));
        // El recién llegado es el más reciente: nunca se desaloja a sí mismo.
        while inner.labs.len() > 1
            && (inner.labs.len() > MAX_SESSIONS
                || inner.labs.values().map(|s| s.lab.weight).sum::<usize>() > MAX_WEIGHT)
        {
            let Some(oldest) = inner.labs.iter().min_by_key(|(_, s)| s.last_use).map(|(k, _)| k.clone()) else {
                break;
            };
            dropped.extend(inner.labs.remove(&oldest));
        }
    }

    pub fn count(&self) -> usize {
        lock(&self.0).labs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fpga_core::{device, flow};

    fn lab(design: u64, weight: usize) -> Lab {
        let source = "module t(input a, output o); assign o = a; endmodule";
        let device = device::device("tiny256").expect("chip");
        let kind = flow::SourceKind::Verilog;
        let c = flow::compile(flow::CompileRequest { source, kind, pcf: "", device, top: None }).expect("válido");
        Lab { weight, ..Lab::new(design, Workbench::new(Arc::new(c)).expect("simulable"), Bytes::new()) }
    }

    #[test]
    fn heavy_sessions_evict_the_least_recently_used() {
        let s = Sessions::default();
        for id in ["a", "b", "c"] {
            s.insert(id, lab(s.ticket(), MAX_WEIGHT / 4));
        }
        assert!(s.get("a").is_some());
        s.insert("d", lab(s.ticket(), MAX_WEIGHT / 2));
        assert_eq!(["a", "b", "c", "d"].map(|id| s.get(id).is_some()), [true, false, true, true]);
        s.insert("e", lab(s.ticket(), 2 * MAX_WEIGHT));
        assert!(s.count() == 1 && s.get("e").is_some());
    }

    #[test]
    fn the_last_requested_design_wins() {
        let s = Sessions::default();
        let (first, second) = (s.ticket(), s.ticket());
        s.insert("a", lab(second, 2));
        s.insert("a", lab(first, 1));
        assert_eq!(s.get("a").map(|l| l.weight), Some(2));
    }
}
