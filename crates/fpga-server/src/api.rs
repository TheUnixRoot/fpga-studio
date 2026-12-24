//! API REST bajo `/api`.
//!
//! Todas las respuestas de error son JSON: `{ "ok": false, "error": "...", "diagnostics": [...] }`.

use crate::session::{lock, valid_id, Lab, Sessions};
use crate::{assets, view};
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use fpga_core::error::Diagnostic;
use fpga_core::flow::{self, CompileRequest, FlowError, SourceKind};
use fpga_core::workbench::Workbench;
use fpga_core::{device, examples, softcore_asm};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

/// Tamaño máximo de una petición (los JSON de Yosys son voluminosos).
const MAX_BODY: usize = 20 * 1024 * 1024;
/// Ciclos máximos por petición `/api/sim/step`.
pub const MAX_CYCLES: u64 = 100_000;
/// Tiempo máximo de simulación por petición; si se agota se devuelve lo avanzado.
const STEP_BUDGET: Duration = Duration::from_millis(1500);
/// Trabajos pesados simultáneos.
const MAX_JOBS: usize = 4;

pub struct AppState {
    sessions: Sessions,
    jobs: Semaphore,
}

type Shared = Arc<AppState>;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    body: Value,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError { status, body: json!({ "ok": false, "error": message.into(), "diagnostics": [] }) }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    fn diagnostics(title: &str, diags: &[Diagnostic]) -> Self {
        let first = diags.iter().find(|d| d.is_error());
        let error = first.map_or_else(|| title.to_string(), |d| d.message.clone());
        ApiError { status: StatusCode::BAD_REQUEST, body: json!({ "ok": false, "error": error, "diagnostics": diags }) }
    }
}

impl From<FlowError> for ApiError {
    fn from(e: FlowError) -> Self {
        let mut err = Self::diagnostics("La síntesis ha fallado", &e.diagnostics);
        if let Some(u) = e.utilization {
            err.body["utilization"] = json!(u);
        }
        err
    }
}

impl From<JsonRejection> for ApiError {
    fn from(e: JsonRejection) -> Self {
        let status = if e.status() == StatusCode::PAYLOAD_TOO_LARGE { e.status() } else { StatusCode::BAD_REQUEST };
        Self::new(status, format!("Petición JSON no válida: {}", e.body_text()))
    }
}

impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        Self::bad(format!("Parámetros no válidos: {}", e.body_text()))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

type ApiResult = Result<Json<Value>, ApiError>;
type Body<T> = Result<Json<T>, JsonRejection>;

pub fn router() -> Router {
    let state: Shared = Arc::new(AppState { sessions: Sessions::default(), jobs: Semaphore::new(MAX_JOBS) });
    let api = Router::new()
        .route("/health", get(health))
        .route("/devices", get(devices))
        .route("/examples", get(list_examples))
        .route("/synthesize", post(synthesize))
        .route("/report", get(report))
        .route("/bram/load", post(bram_load))
        .route("/sim/inputs", post(sim_inputs))
        .route("/sim/step", post(sim_step))
        .route("/sim/reset", post(sim_reset))
        .route("/sim/state", get(sim_state))
        .route("/sim/vcd", get(sim_vcd))
        .fallback(|| async { ApiError::new(StatusCode::NOT_FOUND, "Ruta de API desconocida") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "Método HTTP no permitido en esta ruta")
        });
    Router::new()
        .nest("/api", api)
        .fallback(get(assets::serve))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::map_response(security_headers))
        .with_state(state)
}

async fn security_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; object-src 'none'",
        ),
    );
    r
}

/// Ejecuta trabajo de CPU fuera del reactor. Un `panic` se convierte en un 500 con JSON.
async fn heavy<T: Send + 'static>(
    st: &Shared,
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let internal = |_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Error interno del simulador");
    let permit = st.jobs.acquire().await.map_err(|_| internal(()))?;
    let r = tokio::task::spawn_blocking(f).await.map_err(|_| internal(()))?;
    drop(permit);
    r
}

fn session_id(id: &Option<String>) -> Result<String, ApiError> {
    let id = id.as_deref().unwrap_or("default");
    if valid_id(id) {
        Ok(id.to_string())
    } else {
        Err(ApiError::bad("Identificador de sesión no válido"))
    }
}

fn find_lab(st: &Shared, id: &Option<String>) -> Result<Arc<Mutex<Lab>>, ApiError> {
    st.sessions
        .get(&session_id(id)?)
        .ok_or_else(|| ApiError::new(StatusCode::CONFLICT, "Todavía no hay ningún diseño sintetizado en esta sesión"))
}

async fn health(State(st): State<Shared>) -> Json<Value> {
    Json(json!({
        "ok": true, "status": "ok", "name": "fpga-studio",
        "version": env!("CARGO_PKG_VERSION"), "sessions": st.sessions.count(),
    }))
}

async fn devices() -> Json<Value> {
    Json(json!({ "devices": device::devices() }))
}

async fn list_examples() -> Json<Value> {
    Json(view::examples(examples::examples(), examples::programs()))
}

#[derive(Deserialize)]
struct SynthReq {
    source: String,
    /// `verilog`, `yosys` o ausente (autodetección).
    kind: Option<String>,
    #[serde(default)]
    pcf: String,
    device_id: String,
    top: Option<String>,
    session: Option<String>,
}

async fn synthesize(State(st): State<Shared>, body: Body<SynthReq>) -> ApiResult {
    let Json(req) = body?;
    let id = session_id(&req.session)?;
    let dev = device::device(&req.device_id)
        .ok_or_else(|| ApiError::bad(format!("Chip desconocido: '{}'", view::clip(&req.device_id, 40))))?;
    let kind = match req.kind.as_deref() {
        None | Some("auto") => SourceKind::detect(&req.source),
        Some("verilog") => SourceKind::Verilog,
        Some("yosys") => SourceKind::Yosys,
        Some(k) => return Err(ApiError::bad(format!("Tipo de fuente desconocido: '{}'", view::clip(k, 40)))),
    };
    let st2 = st.clone();
    heavy(&st, move || {
        let started = Instant::now();
        let top = req.top.as_deref().filter(|t| !t.is_empty());
        let compiled = flow::compile(CompileRequest { source: &req.source, kind, pcf: &req.pcf, device: dev, top })?;
        let mut report = view::report(&compiled);
        report["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        report["session"] = json!(id);
        let bench = Workbench::new(Arc::new(compiled)).map_err(|e| ApiError::bad(e.to_string()))?;
        let report = Arc::new(report);
        st2.sessions.insert(&id, Lab { bench, report: report.clone() });
        Ok(Json((*report).clone()))
    })
    .await
}

#[derive(Deserialize)]
struct SessionQuery {
    session: Option<String>,
}

async fn report(State(st): State<Shared>, q: Result<Query<SessionQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let r = lock(&lab).report.clone();
    Ok(Json((*r).clone()))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ViewOpts {
    /// Muestras del visor de ondas que se devuelven (0..=1024).
    samples: Option<usize>,
    /// Índices de señal separados por comas; ausente = todas.
    signals: Option<String>,
    /// Memoria cuyo contenido se incluye.
    bram: Option<String>,
}

impl ViewOpts {
    fn state(&self, lab: &Lab) -> Value {
        let signals = self
            .signals
            .as_ref()
            .map(|s| s.split(',').take(4096).filter_map(|x| x.trim().parse().ok()).collect::<Vec<usize>>());
        view::state(&lab.bench, self.samples.unwrap_or(0).min(1024), signals.as_deref(), self.bram.as_deref())
    }
}

#[derive(Deserialize)]
struct BramReq {
    session: Option<String>,
    memory: String,
    /// `mips`, `arm` o `hex`.
    mode: String,
    source: String,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn bram_load(State(st): State<Shared>, body: Body<BramReq>) -> ApiResult {
    let Json(req) = body?;
    let lab = find_lab(&st, &req.session)?;
    heavy(&st, move || {
        let mut lab = lock(&lab);
        let (width, depth) = lab
            .bench
            .memory_shape(&req.memory)
            .ok_or_else(|| ApiError::bad(format!("No existe la memoria '{}'", view::clip(&req.memory, 80))))?;
        let isa = match req.mode.as_str() {
            "mips" => Some(softcore_asm::Isa::Mips),
            "arm" => Some(softcore_asm::Isa::Arm),
            "hex" => None,
            m => return Err(ApiError::bad(format!("Modo desconocido: '{}' (use mips, arm o hex)", view::clip(m, 20)))),
        };
        if isa.is_some() && width != 32 {
            return Err(ApiError::bad(format!(
                "La memoria '{}' es de {width} bits: un programa ensamblador necesita palabras de 32 bits",
                req.memory
            )));
        }
        let program = match isa {
            Some(isa) => softcore_asm::assemble(isa, &req.source, depth as usize),
            None => softcore_asm::parse_hex(&req.source, depth as usize),
        }
        .map_err(|d| ApiError::diagnostics("El programa no se ha podido ensamblar", &d))?;
        lab.bench.load_program(&req.memory, &program.words).map_err(|e| ApiError::bad(e.to_string()))?;
        Ok(Json(json!({
            "ok": true,
            "memory": req.memory,
            "words": view::program(isa, &program),
            "state": req.view.state(&lab),
        })))
    })
    .await
}

#[derive(Deserialize)]
struct InputsReq {
    session: Option<String>,
    switches: Option<u16>,
    buttons: Option<u8>,
    reset: Option<bool>,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn sim_inputs(State(st): State<Shared>, body: Body<InputsReq>) -> ApiResult {
    let Json(req) = body?;
    let lab = find_lab(&st, &req.session)?;
    if req.buttons.is_some_and(|b| b > 31) {
        return Err(ApiError::bad("'buttons' solo tiene 5 bits (0..31)"));
    }
    heavy(&st, move || {
        let mut lab = lock(&lab);
        lab.bench.set_inputs(req.switches, req.buttons, req.reset).map_err(|e| ApiError::bad(e.to_string()))?;
        Ok(Json(req.view.state(&lab)))
    })
    .await
}

fn one() -> u64 {
    1
}

#[derive(Deserialize)]
struct StepReq {
    session: Option<String>,
    #[serde(default = "one")]
    cycles: u64,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn sim_step(State(st): State<Shared>, body: Body<StepReq>) -> ApiResult {
    let Json(req) = body?;
    let lab = find_lab(&st, &req.session)?;
    if req.cycles == 0 || req.cycles > MAX_CYCLES {
        return Err(ApiError::bad(format!("'cycles' debe estar entre 1 y {MAX_CYCLES}")));
    }
    heavy(&st, move || {
        let mut lab = lock(&lab);
        let end = Instant::now() + STEP_BUDGET;
        let ran = lab.bench.step(req.cycles, &mut || Instant::now() < end).map_err(|e| ApiError::bad(e.to_string()))?;
        let mut v = req.view.state(&lab);
        v["cycles_run"] = json!(ran);
        Ok(Json(v))
    })
    .await
}

#[derive(Deserialize)]
struct ResetReq {
    session: Option<String>,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn sim_reset(State(st): State<Shared>, body: Body<ResetReq>) -> ApiResult {
    let Json(req) = body?;
    let lab = find_lab(&st, &req.session)?;
    heavy(&st, move || {
        let mut lab = lock(&lab);
        lab.bench.reset().map_err(|e| ApiError::bad(e.to_string()))?;
        Ok(Json(req.view.state(&lab)))
    })
    .await
}

#[derive(Deserialize)]
struct StateQuery {
    session: Option<String>,
    samples: Option<usize>,
    signals: Option<String>,
    bram: Option<String>,
}

async fn sim_state(State(st): State<Shared>, q: Result<Query<StateQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let view = ViewOpts { samples: q.samples, signals: q.signals, bram: q.bram };
    let v = view.state(&lock(&lab));
    Ok(Json(v))
}

async fn sim_vcd(
    State(st): State<Shared>,
    q: Result<Query<SessionQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let (name, text) = heavy(&st, move || {
        let lab = lock(&lab);
        Ok((lab.bench.compiled().netlist.name.clone(), lab.bench.vcd()))
    })
    .await?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect();
    let headers = [
        (header::CONTENT_TYPE, "text/x-vcd; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}.vcd\"")),
    ];
    Ok((headers, text).into_response())
}
