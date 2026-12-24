//! Reparto de la CPU entre peticiones: grupos de trabajos con aforo y cola limitados.
//!
//! Las síntesis, las simulaciones y las consultas tienen grupos separados para que una cola de síntesis
//! largas no detenga las placas de los demás.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// Espera máxima en cola. Queda por debajo del plazo de inactividad de `net`: en un equipo lento el
/// cliente recibe un 503 que lo explica y no una conexión cortada.
const MAX_WAIT: Duration = Duration::from_secs(60);

pub struct Pool {
    slots: Arc<Semaphore>,
    size: usize,
    max_waiting: usize,
    waiting: AtomicUsize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolError {
    /// Cola llena, o espera agotada.
    Busy,
    /// El trabajo ha entrado en pánico.
    Crashed,
}

/// Descuenta una espera aunque el cliente se desconecte y se cancele la petición.
struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Pool {
    pub fn new(size: usize, max_waiting: usize) -> Self {
        Pool { slots: Arc::new(Semaphore::new(size)), size, max_waiting, waiting: AtomicUsize::new(0) }
    }

    /// Trabajos en cola por cada hueco.
    pub fn pressure(&self) -> u32 {
        (self.waiting.load(Ordering::Relaxed) / self.size) as u32
    }

    /// Hay trabajos esperando hueco.
    pub fn has_queue(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) > 0
    }

    /// Ejecuta trabajo de CPU fuera del reactor, esperando turno si el aforo está completo.
    pub async fn run<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Result<T, PoolError> {
        let permit = {
            if self.waiting.fetch_add(1, Ordering::Relaxed) >= self.max_waiting {
                self.waiting.fetch_sub(1, Ordering::Relaxed);
                return Err(PoolError::Busy);
            }
            let _waiting = Waiting(&self.waiting);
            let turn = tokio::time::timeout(MAX_WAIT, self.slots.clone().acquire_owned()).await;
            turn.map_err(|_| PoolError::Busy)?.map_err(|_| PoolError::Crashed)?
        };
        // El permiso viaja con el trabajo: si el cliente se desconecta, `spawn_blocking` no se puede
        // cancelar y liberarlo antes de tiempo dejaría superar el aforo a base de abandonar peticiones.
        let job = move || {
            let _permit = permit;
            f()
        };
        tokio::task::spawn_blocking(job).await.map_err(|_| PoolError::Crashed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn abandoned_jobs_keep_their_slot() {
        let pool = Arc::new(Pool::new(1, 8));
        let running = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let job = |ms: u64| {
            let (running, peak) = (running.clone(), peak.clone());
            move || {
                peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(ms));
                running.fetch_sub(1, Ordering::SeqCst);
            }
        };
        for _ in 0..3 {
            // El cliente se cansa de esperar con el trabajo ya en marcha.
            assert!(tokio::time::timeout(Duration::from_millis(10), pool.run(job(60))).await.is_err());
        }
        assert_eq!(pool.run(job(0)).await, Ok(()));
        assert_eq!(peak.load(Ordering::SeqCst), 1);
        assert_eq!(pool.waiting.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn queue_is_bounded_and_survives_panics() {
        let pool = Arc::new(Pool::new(1, 1));
        assert_eq!(pool.run(|| panic!("prueba")).await as Result<(), _>, Err(PoolError::Crashed));
        let busy = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.run(|| std::thread::sleep(Duration::from_millis(150))).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        let queued = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.run(|| ()).await })
        };
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(pool.pressure(), 1);
        assert_eq!(pool.run(|| ()).await, Err(PoolError::Busy));
        assert_eq!(queued.await.expect("tarea"), Ok(()));
        assert_eq!(busy.await.expect("tarea"), Ok(()));
    }
}
