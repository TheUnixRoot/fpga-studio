//! Escucha TCP con número de conexiones y tiempo de inactividad acotados.
//!
//! `axum::serve` no cierra nunca una conexión parada: bastaría abrir unas cientos y no enviar nada (o un
//! byte de vez en cuando) para agotar los descriptores del proceso.

use axum::serve::Listener;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, Sleep};

const MAX_CONNECTIONS: usize = 512;
/// Tiempo sin progreso tras el que se cierra una conexión. Mayor que cualquier espera en cola.
const IDLE: Duration = Duration::from_secs(120);
/// Bytes recibidos que cuentan como progreso: enviar la petición byte a byte no alarga el plazo.
const PROGRESS: usize = 1024;

pub struct Guarded {
    inner: TcpListener,
    slots: Arc<Semaphore>,
    idle: Duration,
}

impl Guarded {
    pub fn new(inner: TcpListener) -> Self {
        Self::with_limits(inner, MAX_CONNECTIONS, IDLE)
    }
    pub fn with_limits(inner: TcpListener, connections: usize, idle: Duration) -> Self {
        Guarded { inner, slots: Arc::new(Semaphore::new(connections)), idle }
    }
}

impl Listener for Guarded {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Connection, SocketAddr) {
        // Con el cupo lleno los clientes nuevos esperan en la cola del sistema operativo.
        let slot = self.slots.clone().acquire_owned().await.ok();
        let (stream, addr) = Listener::accept(&mut self.inner).await;
        let _ = stream.set_nodelay(true);
        let timer = Box::pin(tokio::time::sleep(self.idle));
        (Connection { stream, idle: self.idle, timer, received: 0, _slot: slot }, addr)
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
}

pub struct Connection {
    stream: TcpStream,
    idle: Duration,
    timer: Pin<Box<Sleep>>,
    received: usize,
    _slot: Option<OwnedSemaphorePermit>,
}

impl Connection {
    fn progress(&mut self) {
        self.received = 0;
        self.timer.as_mut().reset(Instant::now() + self.idle);
    }
    /// La operación no avanza: error si además se ha agotado el plazo.
    fn stalled<T>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<T>> {
        ready!(self.timer.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncRead for Connection {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.stream).poll_read(cx, buf);
        if r.is_pending() {
            return self.stalled(cx);
        }
        self.received += buf.filled().len() - before;
        if self.received >= PROGRESS {
            self.progress();
        }
        r
    }
}

impl AsyncWrite for Connection {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.stream).poll_write(cx, buf);
        if r.is_pending() {
            return self.stalled(cx);
        }
        self.progress();
        r
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.stream).poll_write_vectored(cx, bufs);
        if r.is_pending() {
            return self.stalled(cx);
        }
        self.progress();
        r
    }
    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test]
    async fn idle_connections_are_closed_and_free_their_slot() {
        let tcp = TcpListener::bind("127.0.0.1:0").await.expect("puerto");
        let addr = tcp.local_addr().expect("dirección");
        let listener = Guarded::with_limits(tcp, 1, Duration::from_millis(200));
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "hola" }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let client = tokio::task::spawn_blocking(move || {
            let connect = |request: &str| {
                let mut c = std::net::TcpStream::connect(addr).expect("conectar");
                c.set_read_timeout(Some(Duration::from_secs(20))).expect("plazo");
                c.write_all(request.as_bytes()).expect("enviar");
                c
            };
            let _lazy = connect("GET / HT");
            // Con el único hueco ocupado, el segundo cliente espera a que caduque el primero.
            let mut answer = String::new();
            let mut second = connect("GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n");
            second.read_to_string(&mut answer).expect("sin respuesta");
            answer
        });
        let answer = client.await.expect("cliente");
        assert!(answer.ends_with("hola"), "{answer}");
        server.abort();
    }
}
