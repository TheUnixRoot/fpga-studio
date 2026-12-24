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
use fpga_core::board::uart::{self, Uart};
use fpga_core::device::Device;
use fpga_core::error::{translate_serde, Diagnostic};
use fpga_core::flow::{self, CompileRequest, FlowError, FlowOptions, SourceKind};
use fpga_core::grader::{self, GradeRequest, Suite};
use fpga_core::sim::Simulator;
use fpga_core::workbench::Workbench;
use fpga_core::{device, examples, softcore_asm, sta};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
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
/// Ciclos máximos por petición `/api/sim/run-burst`.
pub const MAX_BURST: u64 = 50_000;
/// Tiempo máximo de simulación de una evaluación. Si se agota no hay nota: dependería de la carga del servidor.
const GRADE_BUDGET: Duration = Duration::from_secs(40);
/// A partir de aquí, una evaluación deja su hueco si otra lo espera.
const SHARED_GRADE_BUDGET: Duration = Duration::from_secs(12);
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
    /// Evaluaciones: hasta `GRADE_BUDGET`. Aparte, para que nunca dejen sin huecos a la síntesis.
    grade: Pool,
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
        let grades = cores.saturating_sub(1).clamp(1, 4);
        AppState {
            sessions: Sessions::default(),
            bodies: Budget::default(),
            synth: Pool::new(synths, synths * SYNTH_QUEUE_PER_SLOT),
            grade: Pool::new(grades, MAX_SIM_QUEUE),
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
            err.body["suggested_device"] = json!(e.suggested_device.map(|d| d.id));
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
        .route("/grade/presets", get(grade_presets))
        .route("/grade", post(grade))
        .route("/board/vga", get(board_vga))
        .route("/board/uart", get(board_uart))
        .route("/board/uart/send", post(uart_send).layer(axum::middleware::map_response(too_big_is_bad)))
        .route("/sim/run-burst", post(run_burst))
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

/// Un texto enorme para la cola serie es el mismo error (400) quepa o no en el cuerpo máximo.
async fn too_big_is_bad(mut r: Response) -> Response {
    if r.status() == StatusCode::PAYLOAD_TOO_LARGE {
        *r.status_mut() = StatusCode::BAD_REQUEST;
    }
    r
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

/// Declara una petición con sus campos y los de un grupo común, que se extrae con un método. Hace lo mismo que
/// `#[serde(flatten)]`, que además guardaría en memoria, multiplicados por 40, los campos que nadie ha pedido.
macro_rules! request {
    (
        $(#[$meta:meta])*
        struct $name:ident { $($(#[$own_meta:meta])* $own:ident: $own_ty:ty,)* }
        $get:ident -> $group:ident { $($(#[$field_meta:meta])* $field:ident: $ty:ty,)* }
    ) => {
        $(#[$meta])*
        #[derive(Deserialize)]
        struct $name {
            $($(#[$own_meta])* $own: $own_ty,)*
            $($(#[$field_meta])* $field: $ty,)*
        }
        impl $name {
            fn $get(&mut self) -> $group {
                $group { $($field: std::mem::take(&mut self.$field),)* }
            }
        }
    };
}

/// Diseño que se compila y cómo: común a la síntesis y a la evaluación.
struct DesignReq {
    source: String,
    /// `verilog`, `yosys` o ausente (autodetección).
    kind: Option<String>,
    pcf: String,
    top: Option<String>,
    /// Usar los bloques DSP del chip (por defecto, sí).
    use_dsp: Option<bool>,
    /// Usar las cadenas de acarreo (por defecto, sí).
    use_carry_chains: Option<bool>,
    /// Reloj objetivo, 50 MHz por defecto.
    target_freq_mhz: Option<f64>,
    /// Alternativa a `target_freq_mhz`: PLL virtual, `clk_in_mhz * mul / div`.
    pll: Option<sta::Pll>,
}

macro_rules! design_request {
    ($($own:tt)*) => {
        request! {
            $($own)*
            design -> DesignReq {
                source: String,
                kind: Option<String>,
                #[serde(default)]
                pcf: String,
                top: Option<String>,
                use_dsp: Option<bool>,
                use_carry_chains: Option<bool>,
                target_freq_mhz: Option<f64>,
                pll: Option<sta::Pll>,
            }
        }
    };
}

impl DesignReq {
    fn kind(&self) -> Result<SourceKind, ApiError> {
        match self.kind.as_deref() {
            None | Some("auto") => Ok(SourceKind::detect(&self.source)),
            Some("verilog") => Ok(SourceKind::Verilog),
            Some("yosys") => Ok(SourceKind::Yosys),
            Some(k) => Err(ApiError::bad(format!("Tipo de fuente desconocido: '{}'", view::clip(k, 40)))),
        }
    }
    fn options(&self) -> Result<FlowOptions, ApiError> {
        let defaults = FlowOptions::default();
        let target = match (&self.pll, self.target_freq_mhz) {
            (Some(_), Some(_)) => return Err(ApiError::bad("Indica 'target_freq_mhz' o 'pll', pero no los dos")),
            (Some(pll), None) => pll.output_mhz(),
            (None, mhz) => sta::check_target(mhz.unwrap_or(defaults.target_freq_mhz)),
        };
        Ok(FlowOptions {
            use_dsp: self.use_dsp.unwrap_or(defaults.use_dsp),
            use_carry_chains: self.use_carry_chains.unwrap_or(defaults.use_carry_chains),
            target_freq_mhz: target.map_err(ApiError::bad)?,
        })
    }
    fn top(&self) -> Option<&str> {
        self.top.as_deref().filter(|t| !t.is_empty())
    }
}

fn find_device(id: &str) -> Result<&'static Device, ApiError> {
    device::device(id).ok_or_else(|| ApiError::bad(format!("Chip desconocido: '{}'", view::clip(id, 40))))
}

design_request! {
    struct SynthReq {
        device_id: Option<String>,
        session: Option<String>,
        /// Velocidad del puerto serie de la placa, 8 ciclos por bit por defecto.
        uart_cycles_per_bit: Option<u32>,
        /// Texto del cliente que se devuelve en el informe, para que sepa de qué fuente salió.
        tag: Option<String>,
    }
}

async fn synthesize(State(st): State<Shared>, Input(mut req, memory): Input<SynthReq, MAX_BODY>) -> ApiResult {
    let id = session_id(&req.session)?;
    let dev =
        req.device_id.as_deref().ok_or_else(|| ApiError::bad("Falta el campo `device_id`")).and_then(find_device)?;
    let d = req.design();
    let (kind, options) = (d.kind()?, d.options()?);
    let cycles_per_bit = req.uart_cycles_per_bit.unwrap_or(uart::DEFAULT_CYCLES_PER_BIT);
    Uart::new(cycles_per_bit).map_err(|e| ApiError::bad(e.to_string()))?;
    let tag = req.tag.as_deref().map(|t| view::clip(t, 64));
    let (st2, design) = (st.clone(), st.sessions.ticket());
    let job = move || {
        let _memory = memory;
        let started = Instant::now();
        let compile = CompileRequest { source: &d.source, kind, pcf: &d.pcf, device: dev, top: d.top() };
        let mut compiled = flow::compile_with(compile, options)?;
        // El RTL ya no hace falta y puede ser mucho mayor que la netlist.
        compiled.design = None;
        let mut report = view::report(&compiled);
        report["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        report["session"] = json!(id);
        report["design"] = json!(design);
        report["tag"] = json!(tag);
        let bench = Workbench::with_uart(Arc::new(compiled), cycles_per_bit)
            .map_err(|d| ApiError::diagnostics("La placa no se ha podido preparar", &[d]))?;
        report["clocks"] = json!(bench.trace().clocks());
        let pins = &bench.compiled().pins;
        report["peripherals"] = json!({ "vga": pins.has_vga(), "uart": pins.has_uart() });
        let report = Encoded::new(&report)?;
        st2.sessions.insert(&id, Lab::new(design, bench, report.0.clone()));
        Ok(report)
    };
    st.synth.run(job).await?
}

async fn grade_presets() -> Json<Value> {
    let list: Vec<Value> = grader::presets()
        .iter()
        .map(|p| {
            let suite = Suite::parse(p.json).unwrap_or_default();
            json!({
                "id": p.id, "title": suite.name, "description": suite.description, "example": p.example,
                "device": suite.device.map(|d| d.id), "suite": p.json,
            })
        })
        .collect();
    Json(json!({ "presets": list }))
}

design_request! {
    struct GradeReq {
        /// Por defecto, el chip que pida la suite.
        device_id: Option<String>,
        /// Suite como objeto JSON o como texto que lo contiene.
        suite: Option<Box<RawValue>>,
        /// Suite incluida, en lugar de `suite`.
        preset: Option<String>,
    }
}

/// Avisa al soltarse: el cliente se ha ido y nadie leerá el resultado.
struct Gone(Arc<AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

async fn grade(State(st): State<Shared>, Input(mut req, memory): Input<GradeReq, MAX_BODY>) -> ApiResult {
    let device = req.device_id.as_deref().filter(|d| !d.is_empty()).map(find_device).transpose()?;
    let d = req.design();
    let (kind, options) = (d.kind()?, d.options()?);
    let suite = match (&req.suite, req.preset.as_deref()) {
        (Some(_), Some(_)) => return Err(ApiError::bad("Indica 'suite' o 'preset', pero no los dos")),
        // El texto original, y no un `Value`, para que rijan los mismos límites y se vean los campos repetidos.
        (Some(raw), None) => match serde_json::from_str::<String>(raw.get()) {
            Ok(text) => Suite::parse(&text),
            Err(_) => Suite::parse(raw.get()),
        },
        (None, Some(id)) => match grader::preset(id) {
            Some(p) => Suite::parse(p.json),
            None => Err(format!("No hay ninguna suite llamada '{}'", view::clip(id, 40))),
        },
        (None, None) => Err("Falta la suite: indica 'suite' o 'preset'".into()),
    };
    let suite = suite.map_err(ApiError::bad)?;
    let gone = Gone(Arc::default());
    let (abandoned, st2) = (gone.0.clone(), st.clone());
    let job = move || {
        let _memory = memory;
        let started = Instant::now();
        let request = GradeRequest { source: &d.source, kind, pcf: &d.pcf, device, top: d.top(), options };
        let mut simulating = None;
        // El plazo es para simular: empieza a contar cuando ya está compilado.
        let mut expired = false;
        let mut keep_going = || {
            let spent = simulating.get_or_insert_with(Instant::now).elapsed();
            expired = expired
                || spent >= GRADE_BUDGET
                || abandoned.load(Ordering::Relaxed)
                || (spent >= SHARED_GRADE_BUDGET && st2.grade.give_way());
            !expired
        };
        let report = grader::grade(&request, &suite, &mut keep_going)?;
        if expired {
            let msg = format!(
                "La evaluación no ha terminado tras {} s simulando: no es una nota. Repite cuando el servidor esté menos cargado, \
                 reduce los ciclos de la suite o usa la orden `fpga-studio grade`, que no tiene límite de tiempo",
                simulating.map_or(0, |s| s.elapsed().as_secs())
            );
            return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, msg));
        }
        let mut v = serde_json::to_value(&report).map_err(|_| ApiError::internal())?;
        v["ok"] = json!(true);
        v["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
        Encoded::new(&v)
    };
    st.grade.run(job).await?
}

#[derive(Deserialize)]
struct SessionQuery {
    session: Option<String>,
}

async fn report(State(st): State<Shared>, q: Result<Query<SessionQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    Ok(Encoded(find_lab(&st, &q.session)?.report.clone()))
}

struct ViewOpts {
    /// Muestras del visor de ondas que se devuelven (0..=1024).
    samples: Option<usize>,
    /// Índices de señal separados por comas; ausente = todas.
    signals: Option<String>,
    /// Memoria cuyo contenido se incluye.
    bram: Option<String>,
    /// Incluye la pantalla, con su imagen si ya no es la de esa revisión (`revision`).
    vga_since: Option<u64>,
    /// Incluye el puerto serie, con lo recibido a partir de ese byte.
    uart_since: Option<u64>,
}

macro_rules! view_request {
    ($($own:tt)*) => {
        request! {
            $($own)*
            view -> ViewOpts {
                samples: Option<usize>,
                signals: Option<String>,
                bram: Option<String>,
                vga_since: Option<u64>,
                uart_since: Option<u64>,
            }
        }
    };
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
        if let Some(n) = self.vga_since {
            v["vga"] = view::vga(bench, bench.vga().revision() != n);
        }
        if let Some(n) = self.uart_since {
            v["uart"] = view::uart(bench, n);
        }
        v
    }
}

view_request! {
    struct BramReq {
        session: Option<String>,
        memory: String,
        /// `mips`, `arm`, `rv32i` o `hex`.
        mode: Option<String>,
        /// Otro nombre de `mode`.
        isa: Option<String>,
        source: String,
    }
}

async fn bram_load(State(st): State<Shared>, Input(mut req, _): Small<BramReq>) -> ApiResult {
    let mode = match (req.mode.take(), req.isa.take()) {
        (Some(_), Some(_)) => return Err(ApiError::bad("Indica 'mode' o 'isa', pero no los dos")),
        (mode, isa) => mode.or(isa).ok_or_else(|| ApiError::bad("Falta el campo `mode`: mips, arm, rv32i o hex"))?,
    };
    let lab = find_lab(&st, &req.session)?;
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        let (width, depth) = bench
            .memory_shape(&req.memory)
            .ok_or_else(|| ApiError::bad(format!("No existe la memoria '{}'", view::clip(&req.memory, 80))))?;
        let isa = match mode.as_str() {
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
            "state": req.view().state(lab.design, &bench),
        }))
    };
    st.quick.run(job).await?
}

view_request! {
    struct InputsReq {
        session: Option<String>,
        switches: Option<u16>,
        buttons: Option<u8>,
        reset: Option<bool>,
    }
}

async fn sim_inputs(State(st): State<Shared>, Input(mut req, _): Small<InputsReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    if req.buttons.is_some_and(|b| b > 31) {
        return Err(ApiError::bad("'buttons' solo tiene 5 bits (0..31)"));
    }
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        bench.set_inputs(req.switches, req.buttons, req.reset).map_err(|e| ApiError::bad(e.to_string()))?;
        Encoded::new(&req.view().state(lab.design, &bench))
    };
    st.quick.run(job).await?
}

fn one() -> u64 {
    1
}

view_request! {
    struct StepReq {
        session: Option<String>,
        #[serde(default = "one")]
        cycles: u64,
    }
}

async fn sim_step(State(st): State<Shared>, Input(mut req, _): Small<StepReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    if req.cycles == 0 || req.cycles > MAX_CYCLES {
        return Err(ApiError::bad(format!("'cycles' debe estar entre 1 y {MAX_CYCLES}")));
    }
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let st2 = st.clone();
    let job = move || {
        let end = Instant::now() + (STEP_BUDGET / (1 + st2.step.pressure())).max(MIN_STEP_BUDGET);
        let ran = bench.step(req.cycles, &mut || Instant::now() < end).map_err(|e| ApiError::bad(e.to_string()))?;
        let mut v = req.view().state(lab.design, &bench);
        v["cycles_run"] = json!(ran);
        Encoded::new(&v)
    };
    st.step.run(job).await?
}

fn yes() -> bool {
    true
}

view_request! {
    struct BurstReq {
        session: Option<String>,
        cycles: u64,
        /// Sin grabar las ondas de cada ciclo.
        #[serde(default = "yes")]
        fast_mode: bool,
    }
}

/// Avanza muchos ciclos de una vez y devuelve la placa entera: mandos, LED, pantalla y puerto serie.
async fn run_burst(State(st): State<Shared>, Input(mut req, _): Small<BurstReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    if req.cycles == 0 || req.cycles > MAX_BURST {
        return Err(ApiError::bad(format!("'cycles' debe estar entre 1 y {MAX_BURST}")));
    }
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let st2 = st.clone();
    let job = move || {
        let started = Instant::now();
        let end = started + (STEP_BUDGET / (1 + st2.step.pressure())).max(MIN_STEP_BUDGET);
        let ran = bench
            .run_burst(req.cycles, req.fast_mode, &mut || Instant::now() < end)
            .map_err(|e| ApiError::bad(e.to_string()))?;
        let elapsed = started.elapsed().as_micros() as u64;
        let mut view = req.view();
        view.uart_since.get_or_insert(0);
        if view.vga_since.is_none() {
            // Quien no dice qué imagen tiene recibe la nueva si ha cambiado desde la última vez que no lo dijo.
            view.vga_since = Some(if bench.take_vga_dirty() { u64::MAX } else { bench.vga().revision() });
        }
        let mut v = view.state(lab.design, &bench);
        v["cycles_run"] = json!(ran);
        v["elapsed_us"] = json!(elapsed);
        Encoded::new(&v)
    };
    st.step.run(job).await?
}

#[derive(Deserialize)]
struct PeripheralsQuery {
    session: Option<String>,
    #[serde(default)]
    uart_since: u64,
}

/// La imagen completa, haya cambiado o no.
async fn board_vga(State(st): State<Shared>, q: Result<Query<SessionQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        let mut v = view::vga(&bench, true);
        (v["ok"], v["design"], v["cycle"]) = (json!(true), json!(lab.design), json!(bench.sim().cycle()));
        Encoded::new(&v)
    };
    st.quick.run(job).await?
}

async fn board_uart(State(st): State<Shared>, q: Result<Query<PeripheralsQuery>, QueryRejection>) -> ApiResult {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        let mut v = view::uart(&bench, q.uart_since);
        (v["ok"], v["design"]) = (json!(true), json!(lab.design));
        Encoded::new(&v)
    };
    st.quick.run(job).await?
}

#[derive(Deserialize)]
struct UartReq {
    session: Option<String>,
    /// Se envía en UTF-8.
    #[serde(default)]
    text: String,
    /// Se envían detrás de `text`.
    #[serde(default)]
    bytes: Vec<u8>,
    /// Cambia la velocidad antes de enviar.
    uart_cycles_per_bit: Option<u32>,
    #[serde(default)]
    uart_since: u64,
}

/// Escribe en el terminal serie. Los bytes entran en el diseño a medida que avanza el reloj.
async fn uart_send(State(st): State<Shared>, Input(req, _): Small<UartReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    let bytes = [req.text.as_bytes(), &req.bytes].concat();
    if bytes.is_empty() && req.uart_cycles_per_bit.is_none() {
        return Err(ApiError::bad("No hay nada que enviar: indica 'text' o 'bytes'"));
    }
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        let bad = |e: uart::UartError| ApiError::bad(e.to_string());
        let before = bench.uart_cycles_per_bit();
        if let Some(n) = req.uart_cycles_per_bit {
            bench.set_uart_cycles_per_bit(n).map_err(bad)?;
        }
        if !bytes.is_empty() {
            // Una petición rechazada no cambia nada.
            bench.uart_send(&bytes).or_else(|e| bench.set_uart_cycles_per_bit(before).and(Err(e))).map_err(bad)?;
        }
        let mut v = view::uart(&bench, req.uart_since);
        (v["ok"], v["design"], v["queued"]) = (json!(true), json!(lab.design), json!(bytes.len()));
        Encoded::new(&v)
    };
    st.quick.run(job).await?
}

view_request! {
    struct ResetReq {
        session: Option<String>,
    }
}

async fn sim_reset(State(st): State<Shared>, Input(mut req, _): Small<ResetReq>) -> ApiResult {
    let lab = find_lab(&st, &req.session)?;
    let mut bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || {
        bench.reset().map_err(|e| ApiError::bad(e.to_string()))?;
        Encoded::new(&req.view().state(lab.design, &bench))
    };
    st.quick.run(job).await?
}

view_request! {
    struct StateQuery {
        session: Option<String>,
    }
}

async fn sim_state(State(st): State<Shared>, q: Result<Query<StateQuery>, QueryRejection>) -> ApiResult {
    let Query(mut q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let view = q.view();
    let bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    st.quick.run(move || Encoded::new(&view.state(lab.design, &bench))).await?
}

async fn sim_vcd(
    State(st): State<Shared>,
    q: Result<Query<SessionQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(q) = q?;
    let lab = find_lab(&st, &q.session)?;
    let bench = lab.lock().await.ok_or_else(ApiError::busy)?;
    let job = move || (bench.compiled().netlist.name.clone(), bench.vcd());
    let (name, text) = st.quick.run(job).await?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(60).collect();
    let headers = [
        (header::CONTENT_TYPE, "text/x-vcd; charset=utf-8".to_string()),
        (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}.vcd\"")),
    ];
    Ok((headers, text).into_response())
}
