//! Lectura acotada de cuerpos JSON: tamaño, tiempo y memoria total de las peticiones en curso.

use crate::api::{ApiError, Shared};
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{FromRequest, Request};
use axum::http::{header, HeaderMap, StatusCode};
use fpga_core::error::translate_serde;
use serde::de::DeserializeOwned;
use std::future::poll_fn;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{timeout, timeout_at, Instant};

/// Hasta aquí un cuerpo no descuenta del presupuesto común: las peticiones normales no esperan nunca.
const SMALL: usize = 128 * 1024;
/// Memoria total para cuerpos grandes en vuelo.
const BUDGET: usize = 80 * 1024 * 1024;
const UNIT: usize = 1024;
const MAX_DISCARD: usize = 64 * 1024 * 1024;
/// Espera máxima por un fragmento y por el cuerpo completo.
const STALL: Duration = Duration::from_secs(10);
const TOTAL: Duration = Duration::from_secs(60);
/// Espera máxima a que otros cuerpos grandes liberen memoria.
const MEMORY_WAIT: Duration = Duration::from_secs(30);

/// Presupuesto común de memoria para los cuerpos grandes.
pub struct Budget(Arc<Semaphore>);

impl Default for Budget {
    fn default() -> Self {
        Budget(Arc::new(Semaphore::new(BUDGET / UNIT)))
    }
}

/// Cuerpo JSON de `MAX` bytes como mucho. `1` es la reserva de memoria: hay que conservarla mientras
/// vivan los datos.
pub struct Input<T, const MAX: usize>(pub T, pub Option<OwnedSemaphorePermit>);

impl<T: DeserializeOwned + Send + 'static, const MAX: usize> FromRequest<Shared> for Input<T, MAX> {
    type Rejection = ApiError;

    async fn from_request(req: Request, st: &Shared) -> Result<Self, ApiError> {
        if !is_json(req.headers()) {
            // Exigirlo obliga a un navegador a pedir permiso (CORS) antes de enviar datos desde otra página.
            return Err(ApiError::bad("Se esperaba un cuerpo JSON (Content-Type: application/json)"));
        }
        let length = req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<usize>().ok());
        let end = Instant::now() + TOTAL;
        let read = async {
            let mut body = req.into_body();
            if length.is_some_and(|n| n > MAX) {
                return Err(discard(&mut body, MAX).await);
            }
            read_all(&mut body, MAX, length.unwrap_or(MAX), &st.bodies).await
        };
        let (bytes, permit) = timeout_at(end, read).await.unwrap_or_else(|_| Err(too_slow()))?;
        // serde también rellena una petición con una lista, campo a campo: dependería del orden en que se declaran.
        if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
            return Err(ApiError::bad("Petición JSON no válida: se esperaba un objeto { ... }, no una lista"));
        }
        let parse = move || serde_json::from_slice(&bytes).map_err(|e| ApiError::bad(describe(&e)));
        let value = if permit.is_some() {
            tokio::task::spawn_blocking(parse).await.unwrap_or_else(|_| Err(ApiError::internal()))?
        } else {
            parse()?
        };
        Ok(Input(value, permit))
    }
}

fn is_json(h: &HeaderMap) -> bool {
    let mime = h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let mime = mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    mime == "application/json" || mime.starts_with("application/") && mime.ends_with("+json")
}

fn too_big(max: usize) -> ApiError {
    let size = if max >> 20 > 0 { format!("{} MB", max >> 20) } else { format!("{} KB", max >> 10) };
    ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("La petición supera el máximo de {size}"))
}

fn too_slow() -> ApiError {
    ApiError::new(StatusCode::REQUEST_TIMEOUT, "La petición ha tardado demasiado en llegar")
}

/// Siguiente fragmento de datos; `None` al terminar.
async fn chunk(body: &mut Body) -> Result<Option<Bytes>, ApiError> {
    loop {
        let next = poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx));
        let Some(frame) = timeout(STALL, next).await.map_err(|_| too_slow())? else { return Ok(None) };
        let frame = frame.map_err(|_| ApiError::bad("La petición se ha interrumpido antes de terminar"))?;
        if let Ok(data) = frame.into_data() {
            return Ok(Some(data));
        }
    }
}

/// Lee y tira el resto de un cuerpo excesivo: un navegador al que se le corta el envío a medias muestra
/// un error de red en lugar del 413.
async fn discard(body: &mut Body, max: usize) -> ApiError {
    let mut left = MAX_DISCARD;
    while let Ok(Some(data)) = chunk(body).await {
        if data.len() > left {
            break;
        }
        left -= data.len();
    }
    too_big(max)
}

/// `expected`: tamaño anunciado, o el máximo si se desconoce.
async fn read_all(
    body: &mut Body,
    max: usize,
    expected: usize,
    budget: &Budget,
) -> Result<(Vec<u8>, Option<OwnedSemaphorePermit>), ApiError> {
    let mut out = Vec::new();
    let mut permit: Option<OwnedSemaphorePermit> = None;
    while let Some(data) = chunk(body).await? {
        let len = out.len() + data.len();
        if len > max {
            drop((out, permit));
            return Err(discard(body, max).await);
        }
        if len > SMALL && permit.is_none() {
            // Todo de una vez: si cada cuerpo ampliara su reserva sobre la marcha, varios a medias se
            // bloquearían entre sí. El cuerpo y el texto que se extrae de él conviven en memoria.
            let units = (2 * expected).div_ceil(UNIT) as u32;
            match timeout(MEMORY_WAIT, budget.0.clone().acquire_many_owned(units)).await {
                Ok(Ok(p)) => permit = Some(p),
                _ => {
                    drop(out);
                    discard(body, max).await;
                    return Err(ApiError::busy());
                }
            }
        }
        out.extend_from_slice(&data);
    }
    Ok((out, permit))
}

/// Mensaje en español para un error de `serde_json`.
fn describe(e: &serde_json::Error) -> String {
    if !e.is_data() {
        let what = if e.is_eof() { "incompleto" } else { "mal formado" };
        return format!("JSON {what} en la línea {}, columna {}", e.line(), e.column());
    }
    format!("Petición JSON no válida: {}", translate_serde(&e.to_string()))
}
