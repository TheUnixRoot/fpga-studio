//! Reparto de la CPU entre peticiones: grupos de trabajos con aforo y cola limitados.
//!
//! Las síntesis, las simulaciones y las consultas tienen grupos separados para que una cola de síntesis
//! largas no detenga las placas de los demás.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Espera máxima en cola. Queda por debajo del plazo de inactividad de `net`: en un equipo lento el
/// cliente recibe un 503 que lo explica y no una conexión cortada.
const MAX_WAIT: Duration = Duration::from_secs(60);

pub struct Pool {
    slots: Arc<Semaphore>,
    size: usize,
    max_waiting: usize,
    queue: Mutex<Queue>,
}

#[derive(Default)]
struct Queue {
    waiting: usize,
    /// Trabajos que han cedido ya su hueco a alguno de los que esperan; nunca más que estos.
    leaving: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolError {
    /// Cola llena, o espera agotada.
    Busy,
    /// El trabajo ha entrado en pánico.
    Crashed,
}

/// Descuenta una espera aunque el cliente se desconecte y se cancele la petición.
struct Waiting<'a>(&'a Pool);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        let mut q = self.0.queue();
        q.waiting -= 1;
        q.leaving = q.leaving.saturating_sub(1);
    }
}

impl Pool {
    pub fn new(size: usize, max_waiting: usize) -> Self {
        Pool { slots: Arc::new(Semaphore::new(size)), size, max_waiting, queue: Mutex::default() }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Trabajos en cola por cada hueco.
    pub fn pressure(&self) -> u32 {
        (self.queue().waiting / self.size) as u32
    }

    /// ¿Debe un trabajo largo dejar su hueco a otro que espera? Dice que sí a tantos como esperan, y no a todos: quien
    /// reciba el sí tiene que terminar.
    pub fn give_way(&self) -> bool {
        let mut q = self.queue();
        let yes = q.leaving < q.waiting;
        q.leaving += usize::from(yes);
        yes
    }

    /// Ejecuta trabajo de CPU fuera del reactor, esperando turno si el aforo está completo.
    pub async fn run<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Result<T, PoolError> {
        // Quien encuentra sitio no llega a estar en cola.
        let permit = match self.slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                {
                    let mut q = self.queue();
                    if q.waiting >= self.max_waiting {
                        return Err(PoolError::Busy);
                    }
                    q.waiting += 1;
                }
                let _waiting = Waiting(self);
                let turn = tokio::time::timeout(MAX_WAIT, self.slots.clone().acquire_owned()).await;
                turn.map_err(|_| PoolError::Busy)?.map_err(|_| PoolError::Crashed)?
            }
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
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        assert_eq!(pool.queue().waiting, 0);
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

    #[tokio::test]
    async fn only_as_many_jobs_give_way_as_are_waiting() {
        let pool = Arc::new(Pool::new(2, 8));
        let job = |ms: u64| {
            let pool = pool.clone();
            tokio::spawn(async move { pool.run(move || std::thread::sleep(Duration::from_millis(ms))).await })
        };
        let first = job(200);
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Con un hueco libre nadie espera.
        assert_eq!(pool.run(|| ()).await, Ok(()));
        assert!(!pool.give_way());
        let second = job(200);
        tokio::time::sleep(Duration::from_millis(30)).await;
        let queued = job(0);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!([pool.give_way(), pool.give_way()], [true, false]);
        for t in [first, second, queued] {
            assert_eq!(t.await.expect("tarea"), Ok(()));
        }
        let q = pool.queue();
        assert_eq!((q.waiting, q.leaving), (0, 0));
    }
}
