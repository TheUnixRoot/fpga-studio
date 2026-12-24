//! Línea de comandos: `serve` (por defecto), `synth`, `sim` y `grade`.

use crate::{api, view};
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Args, Parser, Subcommand, ValueEnum};
use fpga_core::device::{self, Device};
use fpga_core::error::{Diagnostic, Severity};
use fpga_core::flow::{self, CompileRequest, Compiled, FlowOptions, SourceKind};
use fpga_core::grader::{self, GradeRequest, Suite};
use fpga_core::softcore_asm::{self, Isa};
use fpga_core::sta;
use fpga_core::workbench::Workbench;
use serde_json::json;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

/// Pila de los hilos de trabajo: los pases recursivos sobre expresiones tienen profundidad acotada,
/// pero así queda un margen amplio.
const STACK: usize = 64 * 1024 * 1024;
const MAX_FILE: u64 = 20 * 1024 * 1024;
const MAX_CLI_CYCLES: u64 = 50_000_000;

#[derive(Parser)]
#[command(
    name = "fpga-studio",
    version,
    about = "Simulador de FPGA: Verilog → LUT4 → place & route → STA → placa virtual"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Arranca el servidor web (acción por defecto)
    Serve(ServeArgs),
    /// Sintetiza, coloca, enruta y analiza tiempos de un diseño
    Synth(SynthArgs),
    /// Simula la netlist LUT4 sintetizada durante N ciclos
    Sim(SimArgs),
    /// Evalúa un diseño con una suite de pruebas (código 0 = aprueba, 1 = falla algo, 2 = error de sintaxis o de uso)
    Grade(GradeArgs),
    /// Comprueba que un servidor local responde (para HEALTHCHECK de Docker)
    #[command(hide = true)]
    Healthcheck {
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
}

#[derive(Args)]
struct ServeArgs {
    /// Dirección de escucha
    #[arg(long, default_value = "0.0.0.0")]
    host: String,
    #[arg(long, default_value_t = 8080)]
    port: u16,
    /// Abre el navegador al arrancar
    #[arg(long)]
    open: bool,
}

impl Default for ServeArgs {
    fn default() -> Self {
        ServeArgs { host: "0.0.0.0".into(), port: 8080, open: false }
    }
}

#[derive(Args)]
struct DesignArgs {
    /// Fuente Verilog (.v) o netlist JSON de Yosys (.json)
    file: PathBuf,
    /// Chip: tiny256, edu1k o lab4k
    #[arg(long, default_value = "edu1k", value_parser = parse_device)]
    device: &'static Device,
    /// Restricciones de pines; si falta, se asignan por nombre de puerto
    #[arg(long)]
    pcf: Option<PathBuf>,
    /// Módulo top; si falta, se deduce
    #[arg(long)]
    top: Option<String>,
    /// Salida JSON para otras herramientas
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    tech: TechArgs,
}

/// Recursos y reloj con los que se compila.
#[derive(Args)]
struct TechArgs {
    /// Hace las multiplicaciones con LUT4 aunque el chip tenga bloques DSP
    #[arg(long)]
    no_dsp: bool,
    /// No usa las cadenas de acarreo
    #[arg(long)]
    no_carry: bool,
    /// Reloj objetivo, en MHz
    #[arg(long, value_name = "MHZ", default_value_t = sta::DEFAULT_TARGET_MHZ, value_parser = parse_mhz)]
    target_mhz: f64,
}

impl TechArgs {
    fn options(&self) -> FlowOptions {
        FlowOptions { use_dsp: !self.no_dsp, use_carry_chains: !self.no_carry, target_freq_mhz: self.target_mhz }
    }
}

#[derive(Args)]
struct GradeArgs {
    /// Fuente Verilog (.v) o netlist JSON de Yosys (.json)
    file: PathBuf,
    /// Archivo JSON con la suite, o preset:alu, preset:traffic, preset:uart o preset:rv32i
    #[arg(long)]
    suite: String,
    /// Chip: tiny256, edu1k o lab4k; si falta, el que pida la suite
    #[arg(long, value_parser = parse_device)]
    device: Option<&'static Device>,
    /// Restricciones de pines; si faltan, las de la suite
    #[arg(long)]
    pcf: Option<PathBuf>,
    /// Módulo top; si falta, se deduce
    #[arg(long)]
    top: Option<String>,
    /// Salida JSON para otras herramientas
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    tech: TechArgs,
}

#[derive(Args)]
struct SynthArgs {
    #[command(flatten)]
    design: DesignArgs,
}

#[derive(Clone, Copy, ValueEnum)]
enum IsaArg {
    Mips,
    Arm,
    Rv32i,
}

#[derive(Args)]
struct SimArgs {
    #[command(flatten)]
    design: DesignArgs,
    /// Ciclos de reloj
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u64).range(0..=MAX_CLI_CYCLES))]
    cycles: u64,
    /// Programa ensamblador que se carga en la BRAM de instrucciones
    #[arg(long)]
    program: Option<PathBuf>,
    /// Repertorio del programa; si falta, se deduce del soft-core
    #[arg(long, value_enum)]
    isa: Option<IsaArg>,
    /// Memoria donde cargar el programa
    #[arg(long, default_value = "imem")]
    memory: String,
    /// Valor de los 16 interruptores (decimal, 0x… o 0b…)
    #[arg(long, default_value = "0", value_parser = parse_u16)]
    switches: u16,
    /// Valor de los 5 pulsadores
    #[arg(long, default_value = "0", value_parser = parse_u16)]
    buttons: u16,
    /// Exporta las formas de onda (últimos ciclos) en formato VCD
    #[arg(long)]
    vcd: Option<PathBuf>,
}

fn parse_device(s: &str) -> Result<&'static Device, String> {
    device::device(s).ok_or_else(|| "chip desconocido (use tiny256, edu1k o lab4k)".to_string())
}

fn parse_mhz(s: &str) -> Result<f64, String> {
    s.parse().map_err(|_| "se esperaba un número".to_string()).and_then(sta::check_target)
}

fn parse_u16(s: &str) -> Result<u16, String> {
    let l = s.to_ascii_lowercase();
    let (digits, radix) = match (l.strip_prefix("0x"), l.strip_prefix("0b")) {
        (Some(d), _) => (d, 16),
        (_, Some(d)) => (d, 2),
        _ => (l.as_str(), 10),
    };
    u16::from_str_radix(digits, radix).map_err(|_| "se esperaba un número de 16 bits".to_string())
}

/// Error ya listo para mostrarse; `diagnostics` va además al JSON cuando se pide `--json`. Sin mensaje, solo cambia
/// el código de salida.
#[derive(Default)]
struct Failure {
    message: String,
    diagnostics: Vec<Diagnostic>,
    /// 1, salvo en `grade`, que reserva el 2 para lo que no se ha podido evaluar.
    code: u8,
}

impl Failure {
    fn new(message: impl Into<String>, diagnostics: Vec<Diagnostic>) -> Self {
        Failure { message: message.into(), diagnostics, code: 1 }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure::new(message, Vec::new())
    }
}

pub fn run() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return usage(&e),
    };
    match cli.command.unwrap_or(Command::Serve(ServeArgs::default())) {
        Command::Serve(a) => report(serve(a), false),
        Command::Synth(a) => {
            let json = a.design.json;
            report(on_big_stack(move || synth(&a)), json)
        }
        Command::Sim(a) => {
            let json = a.design.json;
            report(on_big_stack(move || sim(&a)), json)
        }
        Command::Grade(a) => {
            let json = a.json;
            report(on_big_stack(move || grade(&a)), json)
        }
        Command::Healthcheck { port } => {
            if healthcheck(port) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

/// Argumentos incorrectos (código 2), ayuda o versión (código 0).
fn usage(e: &clap::Error) -> ExitCode {
    if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
        let _ = e.print();
        return ExitCode::SUCCESS;
    }
    let get = |k| match e.get(k) {
        Some(ContextValue::String(s)) => s.clone(),
        Some(ContextValue::Strings(v)) => v.join(", "),
        Some(ContextValue::StyledStrs(v)) => v.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    let (arg, value) = (get(ContextKind::InvalidArg), get(ContextKind::InvalidValue));
    let mut message = match e.kind() {
        ErrorKind::UnknownArgument => format!("argumento desconocido '{arg}'"),
        ErrorKind::InvalidSubcommand => format!("orden desconocida '{}'", get(ContextKind::InvalidSubcommand)),
        ErrorKind::MissingRequiredArgument => format!("falta {arg}"),
        ErrorKind::ArgumentConflict => format!("'{arg}' está repetido o es incompatible con otro argumento"),
        ErrorKind::InvalidValue if value.is_empty() => format!("falta el valor de '{arg}'"),
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => format!("valor '{value}' no válido para '{arg}'"),
        ErrorKind::InvalidUtf8 => "un argumento no es texto UTF-8".to_string(),
        _ => "argumentos no válidos".to_string(),
    };
    let valid = get(ContextKind::ValidValue);
    if !valid.is_empty() {
        message += &format!(" (use {valid})");
    } else if arg.starts_with("--cycles") {
        message += &format!(" (use 0 a {MAX_CLI_CYCLES})");
    } else if arg.starts_with("--target-mhz") {
        message += &format!(" (use {} a {})", sta::TARGET_MHZ.start(), sta::TARGET_MHZ.end());
    } else if arg.starts_with("--port") {
        message += " (use 0 a 65535)";
    } else if let Some(detail) = std::error::Error::source(e) {
        message += &format!(": {}", fpga_core::error::translate_serde(&detail.to_string()));
    }
    let json = std::env::args_os().any(|a| a == "--json");
    if !json {
        message += "\nUse --help para ver las opciones";
    }
    let _ = report(Err(message.into()), json);
    ExitCode::from(2)
}

/// Escribe en la salida estándar. Que el lector cierre antes (`| head -1`) no es un error.
fn emit(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            Err(format!("no se puede escribir la salida: {}", explain(&e)).into())
        }
        _ => Ok(()),
    }
}

/// `eprintln!` entra en pánico si la salida de error está cerrada; aquí simplemente se pierde el mensaje.
fn warn(text: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "{text}");
}

/// Descripción en español de los errores habituales del sistema.
fn explain(e: &io::Error) -> String {
    use io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "no existe".into(),
        K::PermissionDenied => "permiso denegado".into(),
        K::AddrInUse => "el puerto ya está en uso (pruebe otro con --port)".into(),
        K::AddrNotAvailable => "esa dirección no pertenece a este equipo".into(),
        K::IsADirectory => "es un directorio".into(),
        K::NotADirectory => "la ruta no es un directorio".into(),
        K::StorageFull => "no queda espacio en el disco".into(),
        K::ReadOnlyFilesystem => "el sistema de archivos es de solo lectura".into(),
        _ => e.to_string(),
    }
}

fn report(r: Result<(), Failure>, json: bool) -> ExitCode {
    let Err(f) = r else { return ExitCode::SUCCESS };
    if f.message.is_empty() {
        return ExitCode::FAILURE;
    }
    if json {
        let text = format!("{:#}\n", json!({ "ok": false, "error": f.message, "diagnostics": f.diagnostics }));
        if let Err(f) = emit(&text) {
            warn(format_args!("error: {}", f.message));
        }
    } else {
        f.diagnostics.iter().for_each(warn);
        warn(format_args!("error: {}", f.message));
    }
    ExitCode::from(f.code)
}

fn on_big_stack(f: impl FnOnce() -> Result<(), Failure> + Send + 'static) -> Result<(), Failure> {
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(f)
        .map_err(|e| format!("no se pudo crear el hilo de trabajo: {e}"))?
        .join()
        .unwrap_or_else(|_| Err("error interno del simulador".to_string().into()))
}

fn read(path: &Path) -> Result<String, Failure> {
    let ctx = |e: io::Error| Failure::from(format!("no se puede leer '{}': {}", path.display(), explain(&e)));
    // En Windows abrir un directorio da «acceso denegado», que despista.
    if std::fs::metadata(path).map_err(ctx)?.is_dir() {
        return Err(format!("no se puede leer '{}': es un directorio", path.display()).into());
    }
    // El tamaño se limita al leer: las tuberías y los dispositivos no lo anuncian.
    let mut bytes = Vec::new();
    std::fs::File::open(path).map_err(ctx)?.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(ctx)?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(format!("'{}' supera el máximo de {} MB", path.display(), MAX_FILE >> 20).into());
    }
    decode(bytes).ok_or_else(|| format!("'{}' no es un archivo de texto", path.display()).into())
}

/// Texto de un archivo en UTF-8, UTF-16 con marca (PowerShell) o Latin-1 (editores antiguos de Windows).
fn decode(bytes: Vec<u8>) -> Option<String> {
    let utf16 = |unit: fn([u8; 2]) -> u16| {
        let units = bytes[2..].chunks_exact(2).map(|c| unit([c[0], c[1]]));
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
    };
    let text: String = match bytes.as_slice() {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        _ => String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect()),
    };
    (!text.contains('\0')).then_some(text)
}

fn compile(a: &DesignArgs) -> Result<Compiled, Failure> {
    let source = read(&a.file)?;
    let pcf = a.pcf.as_deref().map(read).transpose()?.unwrap_or_default();
    let is_json = a.file.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let kind = if is_json { SourceKind::Yosys } else { SourceKind::detect(&source) };
    let req = CompileRequest { source: &source, kind, pcf: &pcf, device: a.device, top: a.top.as_deref() };
    flow::compile_with(req, a.tech.options()).map_err(|e| Failure::new("la síntesis ha fallado", e.diagnostics))
}

fn synth(a: &SynthArgs) -> Result<(), Failure> {
    let c = compile(&a.design)?;
    if a.design.json {
        emit(&format!("{:#}\n", view::summary(&c)))
    } else {
        c.diagnostics.iter().for_each(warn);
        emit(&view::summary_text(&c))
    }
}

fn sim(a: &SimArgs) -> Result<(), Failure> {
    let c = compile(&a.design)?;
    let err = |e: fpga_core::sim::SimError| Failure::from(e.to_string());
    let core_isa = c.softcore.as_ref().map(|s| s.isa);
    let mut bench = Workbench::new(Arc::new(c)).map_err(err)?;
    if let Some(p) = &a.program {
        let isa = match a.isa {
            Some(IsaArg::Mips) => Isa::Mips,
            Some(IsaArg::Arm) => Isa::Arm,
            Some(IsaArg::Rv32i) => Isa::Rv32i,
            None => core_isa
                .ok_or_else(|| "indique --isa mips|arm|rv32i: el diseño no es un soft-core conocido".to_string())?,
        };
        let (width, depth) = bench
            .memory_shape(&a.memory)
            .ok_or_else(|| format!("el diseño no tiene ninguna memoria llamada '{}'", a.memory))?;
        let program = softcore_asm::assemble(isa, &read(p)?, depth as usize)
            .and_then(|p| p.check_loadable(width).map(|()| p))
            .map_err(|d| Failure::new("el programa no se puede cargar", d))?;
        bench.load_program(&a.memory, &program.words).map_err(err)?;
    }
    if a.buttons > 31 {
        return Err("--buttons solo tiene 5 bits (0..31)".to_string().into());
    }
    bench.set_inputs(Some(a.switches), Some(a.buttons as u8), None).map_err(err)?;
    bench.step(a.cycles, &mut || true).map_err(err)?;
    if let Some(p) = &a.vcd {
        std::fs::write(p, bench.vcd())
            .map_err(|e| format!("no se puede escribir '{}': {}", p.display(), explain(&e)))?;
    }
    if a.design.json {
        emit(&format!("{:#}\n", view::sim_result(&bench)))
    } else {
        bench.compiled().diagnostics.iter().for_each(warn);
        let mut text = view::sim_text(&bench);
        if let Some(p) = &a.vcd {
            text += &format!("Ondas guardadas en {}\n", p.display());
        }
        emit(&text)
    }
}

fn grade(a: &GradeArgs) -> Result<(), Failure> {
    let unusable = |f: Failure| Failure { code: 2, ..f };
    let source = read(&a.file).map_err(unusable)?;
    let pcf = a.pcf.as_deref().map(read).transpose().map_err(unusable)?.unwrap_or_default();
    let suite = match a.suite.strip_prefix("preset:") {
        Some(id) => grader::preset(id).map(|p| p.json.to_string()).ok_or_else(|| {
            let ids: Vec<_> = grader::presets().iter().map(|p| p.id).collect();
            Failure::from(format!("no hay ninguna suite 'preset:{id}' (use {})", ids.join(", ")))
        }),
        None => read(Path::new(&a.suite)),
    };
    let suite = suite.and_then(|text| Suite::parse(&text).map_err(Failure::from)).map_err(unusable)?;
    let is_json = a.file.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let kind = if is_json { SourceKind::Yosys } else { SourceKind::detect(&source) };
    let options = a.tech.options();
    let req = GradeRequest { source: &source, kind, pcf: &pcf, device: a.device, top: a.top.as_deref(), options };
    // Que no quepa en el chip es suspender; que ni siquiera compile, un error.
    let r = grader::grade(&req, &suite, &mut || true).map_err(|e| Failure {
        code: if e.utilization.is_some() { 1 } else { 2 },
        ..Failure::new("el diseño no se puede evaluar", e.diagnostics)
    })?;
    if a.json {
        let mut v = json!(r);
        v["ok"] = json!(true);
        emit(&format!("{v:#}\n"))?;
    } else {
        r.diagnostics.iter().filter(|d| d.severity != Severity::Info).for_each(warn);
        emit(&view::grade_text(&r))?;
    }
    if r.approved {
        return Ok(());
    }
    // El informe ya está escrito: solo falta el código de salida.
    Err(Failure::default())
}

fn serve(a: ServeArgs) -> Result<(), Failure> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(STACK)
        .build()
        .map_err(|e| format!("no se pudo iniciar el servidor: {e}"))?;
    rt.block_on(async move {
        let listener = tokio::net::TcpListener::bind((a.host.as_str(), a.port))
            .await
            .map_err(|e| format!("no se puede escuchar en {}:{}: {}", a.host, a.port, explain(&e)))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let shown = if addr.ip().is_unspecified() { SocketAddr::from(([127, 0, 0, 1], addr.port())) } else { addr };
        let url = format!("http://{shown}/");
        emit(&format!("fpga-studio {} escuchando en {url}\n", env!("CARGO_PKG_VERSION")))?;
        if a.open {
            open_browser(&url);
        }
        axum::serve(crate::net::Guarded::new(listener), api::router())
            .with_graceful_shutdown(async {
                shutdown_signal().await;
                // Las conexiones keep-alive del navegador no deben retrasar la salida.
                tokio::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    std::process::exit(0);
                });
            })
            .await
            .map_err(|e| Failure::from(format!("error del servidor: {e}")))
    })
}

async fn shutdown_signal() {
    let ctrl_c = async {
        // Si no se puede instalar el manejador, el servidor sigue hasta que lo terminen.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        // PID 1 en Docker: sin manejador explícito, `docker stop` esperaría 10 s.
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
            return;
        }
    }
    ctrl_c.await;
}

fn open_browser(url: &str) {
    let (cmd, args): (&str, &[&str]) = if cfg!(windows) {
        ("cmd", &["/C", "start", ""])
    } else if cfg!(target_os = "macos") {
        ("open", &[])
    } else {
        ("xdg-open", &[])
    };
    if std::process::Command::new(cmd).args(args).arg(url).spawn().is_err() {
        warn(format_args!("aviso: no se ha podido abrir el navegador; visite {url}"));
    }
}

fn healthcheck(port: u16) -> bool {
    use std::time::Duration;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
        return false;
    };
    let timeout = Some(Duration::from_secs(2));
    if s.set_read_timeout(timeout).is_err()
        || s.write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").is_err()
    {
        return false;
    }
    let mut head = [0u8; 12];
    s.read_exact(&mut head).is_ok() && &head == b"HTTP/1.1 200"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_windows_text_files() {
        let text = "// año\r\nmodule m;";
        let le = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let be = [0xfe, 0xff].into_iter().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        let latin1 = text.chars().map(|c| c as u8).collect();
        for bytes in [text.as_bytes().to_vec(), le, be, latin1] {
            assert_eq!(decode(bytes).as_deref(), Some(text));
        }
        assert_eq!(decode(b"\x7fELF\0\0".to_vec()), None);
        assert_eq!(decode(vec![0xff, 0xfe, 0x41]).as_deref(), Some(""));
    }
}
