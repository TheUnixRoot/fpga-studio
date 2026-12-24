//! API REST bajo `/api`.
//!
//! Todas las respuestas de error son JSON: `{ "ok": false, "error": "...", "diagnostics": [...] }`.

use crate::body::{Budget, Input};
use crate::pool::{Pool, PoolError};
use crate::session::{valid_id, Lab, Sessions};
use crate::{assets, view};
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use fpga_core::error::translate_serde;
use fpga_core::error::Diagnostic;
use fpga_core::flow::{self, CompileRequest, FlowError, FlowOptions, SourceKind};
use fpga_core::workbench::Workbench;
use fpga_core::{device, examples, softcore_asm, sta};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Tamaño máximo de una petición de síntesis (los JSON de Yosys son voluminosos).
const MAX_BODY: usize = 20 * 1024 * 1024;
/// Tamaño máximo de las demás peticiones: sobra para el programa ensamblador más largo.
const MAX_SMALL_BODY: usize = 2 * 1024 * 1024;
/// Ciclos máximos por petición `/api/sim/step`.
pub const MAX_CYCLES: u64 = 100_000;
/// Tiempo máximo de simulación por petición; si se agota se devuelve lo avanzado.
const STEP_BUDGET: Duration = Duration::from_millis(1500);
/// Con otras simulaciones en cola el turno se acorta para que todas las placas avancen, hasta este mínimo.
const MIN_STEP_BUDGET: Duration = Duration::from_millis(50);
/// Peticiones en cola a partir de las que se responde «servidor saturado». La de síntesis es por hueco.
const SYNTH_QUEUE_PER_SLOT: usize = 16;
const MAX_SIM_QUEUE: usize = 256;

pub struct AppState {
    sessions: Sessions,
    pub(crate) bodies: Budget,
    /// Síntesis: hasta varios segundos de CPU cada una.
    synth: Pool,
    /// `/api/sim/step`: hasta `STEP_BUDGET`.
    step: Pool,
    /// Lo demás: milisegundos.
    quick: Pool,
}

impl AppState {
    fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        // Siempre queda un núcleo para las placas; el tope limita la memoria.
        let synths = cores.saturating_sub(1).clamp(1, 6);
        AppState {
            sessions: Sessions::default(),
            bodies: Budget::default(),
            synth: Pool::new(synths, synths * SYNTH_QUEUE_PER_SLOT),
            step: Pool::new(cores.clamp(2, 8), MAX_SIM_QUEUE),
            quick: Pool::new(4, MAX_SIM_QUEUE),
        }
    }
}

pub(crate) type Shared = Arc<AppState>;

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    body: Value,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        ApiError { status, body: json!({ "ok": false, "error": message.into(), "diagnostics": [] }) }
    }
    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub(crate) fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Error interno del simulador")
    }
    pub(crate) fn busy() -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "El servidor está saturado: espera unos segundos y repite")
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

impl From<PoolError> for ApiError {
    fn from(e: PoolError) -> Self {
        match e {
            PoolError::Busy => Self::busy(),
            PoolError::Crashed => Self::internal(),
        }
    }
}

impl From<QueryRejection> for ApiError {
    fn from(e: QueryRejection) -> Self {
        let detail = e.body_text();
        let detail = detail.strip_prefix("Failed to deserialize query string: ").unwrap_or(&detail);
        Self::bad(format!("Parámetros de la URL no válidos: {}", translate_serde(detail)))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

type ApiResult = Result<Encoded, ApiError>;
type Small<T> = Input<T, MAX_SMALL_BODY>;

/// JSON ya serializado por el hilo de trabajo: hacerlo en el reactor detendría a las demás conexiones.
struct Encoded(Bytes);

impl Encoded {
    fn new(v: &Value) -> Result<Self, ApiError> {
        serde_json::to_vec(v).map(|b| Encoded(b.into())).map_err(|_| ApiError::internal())
    }
}

impl IntoResponse for Encoded {
    fn into_response(self) -> Response {
        ([(header::CONTENT_TYPE, "application/json")], self.0).into_response()
    }
}

pub fn router() -> Router {
    let state: Shared = Arc::new(AppState::new());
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
    // Ni las respuestas de la API ni la interfaz se comparten con otras páginas; el estado no se guarda.
    h.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    h.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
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

fn find_lab(st: &Shared, id: &Option<String>) -> Result<Arc<Lab>, ApiError> {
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
    /// Usar los bloques DSP del chip (por defecto, sí).
    use_dsp: Option<bool>,
    /// Usar las cadenas de acarreo (por defecto, sí).
    use_carry_chains: Option<bool>,
    /// Reloj objetivo, 50 MHz por defecto.
    target_freq_mhz: Option<f64>,
    /// Texto del cliente que se devuelve en el informe, para que sepa de qué fuente salió.
    tag: Option<String>,
}

async fn synthesize(State(st): State<Shared>, Input(req, memory): Input<SynthReq, MAX_BODY>) -> ApiResult {
    let id = session_id(&req.session)?;
    let dev = device::device(&req.device_id)
        .ok_or_else(|| ApiError::bad(format!("Chip desconocido: '{}'", view::clip(&req.device_id, 40))))?;
    let kind = match req.kind.as_deref() {
        None | Some("auto") => SourceKind::detect(&req.source),
        Some("verilog") => SourceKind::Verilog,
        Some("yosys") => SourceKind::Yosys,
        Some(k) => return Err(ApiError::bad(format!("Tipo de fuente desconocido: '{}'", view::clip(k, 40)))),
    };
    let defaults = FlowOptions::default();
    let options = FlowOptions {
        use_dsp: req.use_dsp.unwrap_or(defaults.use_dsp),
        use_carry_chains: req.use_carry_chains.unwrap_or(defaults.use_carry_chains),
        target_freq_mhz: req.target_freq_mhz.unwrap_or(defaults.target_freq_mhz),
    };
    sta::check_target(options.target_freq_mhz).map_err(ApiError::bad)?;
    let tag = req.tag.as_deref().map(|t| view::clip(t, 64));
    let (st2, design) = (st.clone(), st.sessions.ticket());
    let job = move || {
        let _memory = memory;
        let started = Instant::now();
        let top = req.top.as_deref().filter(|t| !t.is_empty());
        let mut compiled =
            flow::compile_with(CompileRequest { source: &req.source, kind, pcf: &req.pcf, device: dev, top }, options)?;
        // El RTL ya no hace falta y puede ser mucho mayor que la netlist.
        compiled.design = None;
        let mut report = view::report(&compiled);
        report["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        report["session"] = json!(id);
        report["design"] = json!(design);
        report["tag"] = json!(tag);
        let bench = Workbench::new(Arc::new(compiled)).map_err(|e| ApiError::bad(e.to_string()))?;
        report["clocks"] = json!(bench.trace().clocks());
        let report = Encoded::new(&report)?;
        st2.sessions.insert(&id, Lab::new(design, bench, report.0.clone()));
        Ok(report)
    };
    st.synth.run(job).await?
}

#[derive(Deserialize)]
struct SessionQuery {
    session: Option<String>,
}

async fn report(State(st): State<Shared>, q: Result<Query<SessionQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    Ok(Encoded(find_lab(&st, &q.session)?.report.clone()))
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
    /// `design` es el del informe al que corresponde el estado: el cliente puede tener a la vista otro anterior.
    fn state(&self, design: u64, bench: &Workbench) -> Value {
        let signals = self
            .signals
            .as_ref()
            .map(|s| s.split(',').take(4096).filter_map(|x| x.trim().parse().ok()).collect::<Vec<usize>>());
        let samples = self.samples.unwrap_or(0).min(1024);
        let mut v = view::state(bench, samples, signals.as_deref(), self.bram.as_deref());
        v["design"] = json!(design);
        v
    }
}

#[derive(Deserialize)]
struct BramReq {
    session: Option<String>,
    memory: String,
    /// `mips`, `arm`, `rv32i` o `hex`.
    mode: String,
    source: String,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn bram_load(State(st): State<Shared>, Input(req, _): Small<BramReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    let mut bench = lab.bench.clone().lock_owned().await;
    let job = move || {
        let (width, depth) = bench
            .memory_shape(&req.memory)
            .ok_or_else(|| ApiError::bad(format!("No existe la memoria '{}'", view::clip(&req.memory, 80))))?;
        let isa = match req.mode.as_str() {
            "mips" => Some(softcore_asm::Isa::Mips),
            "arm" => Some(softcore_asm::Isa::Arm),
            "rv32i" => Some(softcore_asm::Isa::Rv32i),
            "hex" => None,
            m => {
                return Err(ApiError::bad(format!(
                    "Modo desconocido: '{}' (use mips, arm, rv32i o hex)",
                    view::clip(m, 20)
                )))
            }
        };
        if isa.is_some() && width != 32 {
            return Err(ApiError::bad(format!(
                "La memoria '{}' es de {width} bits: un programa ensamblador necesita palabras de 32 bits",
                req.memory
            )));
        }
        if width > 32 {
            return Err(ApiError::bad(format!(
                "La memoria '{}' es de {width} bits: desde aquí solo se pueden cargar las de hasta 32 bits. Dale \
                 contenido en el Verilog, con un bloque initial",
                req.memory
            )));
        }
        let program = match isa {
            Some(isa) => softcore_asm::assemble(isa, &req.source, depth as usize),
            None => softcore_asm::parse_hex(&req.source, depth as usize),
        }
        .and_then(|p| p.check_loadable(width).map(|()| p))
        .map_err(|d| ApiError::diagnostics("El programa no se ha podido cargar", &d))?;
        bench.load_program(&req.memory, &program.words).map_err(|e| ApiError::bad(e.to_string()))?;
        // El código máquina cargado en la memoria de programa de un procesador también se desensambla.
        let core = bench.compiled().softcore.as_ref().filter(|s| s.imem == req.memory).map(|s| s.isa);
        Encoded::new(&json!({
            "ok": true,
            "memory": req.memory,
            "words": view::program(isa.or(core), &program, width),
            "state": req.view.state(lab.design, &bench),
        }))
    };
    st.quick.run(job).await?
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

async fn sim_inputs(State(st): State<Shared>, Input(req, _): Small<InputsReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    if req.buttons.is_some_and(|b| b > 31) {
        return Err(ApiError::bad("'buttons' solo tiene 5 bits (0..31)"));
    }
    let mut bench = lab.bench.clone().lock_owned().await;
    let job = move || {
        bench.set_inputs(req.switches, req.buttons, req.reset).map_err(|e| ApiError::bad(e.to_string()))?;
        Encoded::new(&req.view.state(lab.design, &bench))
    };
    st.quick.run(job).await?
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

async fn sim_step(State(st): State<Shared>, Input(req, _): Small<StepReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    if req.cycles == 0 || req.cycles > MAX_CYCLES {
        return Err(ApiError::bad(format!("'cycles' debe estar entre 1 y {MAX_CYCLES}")));
    }
    let mut bench = lab.bench.clone().lock_owned().await;
    let st2 = st.clone();
    let job = move || {
        let end = Instant::now() + (STEP_BUDGET / (1 + st2.step.pressure())).max(MIN_STEP_BUDGET);
        let ran = bench.step(req.cycles, &mut || Instant::now() < end).map_err(|e| ApiError::bad(e.to_string()))?;
        let mut v = req.view.state(lab.design, &bench);
        v["cycles_run"] = json!(ran);
        Encoded::new(&v)
    };
    st.step.run(job).await?
}

#[derive(Deserialize)]
struct ResetReq {
    session: Option<String>,
    #[serde(flatten)]
    view: ViewOpts,
}

async fn sim_reset(State(st): State<Shared>, Input(req, _): Small<ResetReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    let mut bench = lab.bench.clone().lock_owned().await;
    let job = move || {
        bench.reset().map_err(|e| ApiError::bad(e.to_string()))?;
        Encoded::new(&req.view.state(lab.design, &bench))
    };
    st.quick.run(job).await?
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
    let bench = lab.bench.clone().lock_owned().await;
    st.quick.run(move || Encoded::new(&view.state(lab.design, &bench))).await?
}

async fn sim_vcd(
    State(st): State<Shared>,
    q: Result<Query<SessionQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let bench = lab.bench.clone().lock_owned().await;
    let job = move || (bench.compiled().netlist.name.clone(), bench.vcd());
    let (name, text) = st.quick.run(job).await?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect();
    let headers = [
        (header::CONTENT_TYPE, "text/x-vcd; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}.vcd\"")),
    ];
    Ok((headers, text).into_response())
}
