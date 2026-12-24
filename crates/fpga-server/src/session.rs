//! Sesiones de laboratorio: una placa simulada independiente por pestaña o alumno.

use fpga_core::workbench::Workbench;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// Sesiones simultáneas; al superar el máximo se descarta la que lleva más tiempo sin usarse.
pub const MAX_SESSIONS: usize = 32;

pub struct Lab {
    pub bench: Workbench,
    /// Informe JSON de la última síntesis, para recuperar la interfaz al recargar la página.
    pub report: Arc<serde_json::Value>,
}

#[derive(Default)]
struct Inner {
    clock: u64,
    labs: HashMap<String, (u64, Arc<Mutex<Lab>>)>,
}

#[derive(Default)]
pub struct Sessions(Mutex<Inner>);

/// Un `panic` en otra petición no debe inutilizar el servidor: se ignora el envenenamiento.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Sessions {
    pub fn get(&self, id: &str) -> Option<Arc<Mutex<Lab>>> {
        let mut inner = lock(&self.0);
        inner.clock += 1;
        let now = inner.clock;
        let slot = inner.labs.get_mut(id)?;
        slot.0 = now;
        Some(slot.1.clone())
    }

    pub fn insert(&self, id: &str, lab: Lab) -> Arc<Mutex<Lab>> {
        let lab = Arc::new(Mutex::new(lab));
        let mut inner = lock(&self.0);
        inner.clock += 1;
        let now = inner.clock;
        inner.labs.insert(id.to_string(), (now, lab.clone()));
        while inner.labs.len() > MAX_SESSIONS {
            let Some(oldest) = inner.labs.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else {
                break;
            };
            inner.labs.remove(&oldest);
        }
        lab
    }

    pub fn count(&self) -> usize {
        lock(&self.0).labs.len()
    }
}
