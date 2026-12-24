//! Línea de comandos: `serve` (por defecto), `synth` y `sim`.

use crate::{api, view};
use clap::{Args, Parser, Subcommand, ValueEnum};
use fpga_core::device::{self, Device};
use fpga_core::error::Diagnostic;
use fpga_core::flow::{self, CompileRequest, Compiled, SourceKind};
use fpga_core::softcore_asm::{self, Isa};
use fpga_core::workbench::Workbench;
use serde_json::json;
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

fn parse_u16(s: &str) -> Result<u16, String> {
    let l = s.to_ascii_lowercase();
    let (digits, radix) = match (l.strip_prefix("0x"), l.strip_prefix("0b")) {
        (Some(d), _) => (d, 16),
        (_, Some(d)) => (d, 2),
        _ => (l.as_str(), 10),
    };
    u16::from_str_radix(digits, radix).map_err(|_| "se esperaba un número de 16 bits".to_string())
}

/// Error ya listo para mostrarse; `diagnostics` va además al JSON cuando se pide `--json`.
struct Failure {
    message: String,
    diagnostics: Vec<Diagnostic>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure { message, diagnostics: Vec::new() }
    }
}

pub fn run() -> ExitCode {
    let cli = Cli::parse();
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
        Command::Healthcheck { port } => {
            if healthcheck(port) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn report(r: Result<(), Failure>, json: bool) -> ExitCode {
    let Err(f) = r else { return ExitCode::SUCCESS };
    if json {
        println!("{:#}", json!({ "ok": false, "error": f.message, "diagnostics": f.diagnostics }));
    } else {
        f.diagnostics.iter().for_each(|d| eprintln!("{d}"));
        eprintln!("error: {}", f.message);
    }
    ExitCode::FAILURE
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
    let ctx = |e: std::io::Error| Failure::from(format!("no se puede leer '{}': {e}", path.display()));
    let meta = std::fs::metadata(path).map_err(ctx)?;
    if meta.len() > MAX_FILE {
        return Err(format!("'{}' supera el máximo de {} MB", path.display(), MAX_FILE >> 20).into());
    }
    std::fs::read_to_string(path).map_err(ctx)
}

fn compile(a: &DesignArgs) -> Result<Compiled, Failure> {
    let source = read(&a.file)?;
    let pcf = a.pcf.as_deref().map(read).transpose()?.unwrap_or_default();
    let is_json = a.file.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let kind = if is_json { SourceKind::Yosys } else { SourceKind::detect(&source) };
    flow::compile(CompileRequest { source: &source, kind, pcf: &pcf, device: a.device, top: a.top.as_deref() })
        .map_err(|e| Failure { message: "la síntesis ha fallado".into(), diagnostics: e.diagnostics })
}

fn synth(a: &SynthArgs) -> Result<(), Failure> {
    let c = compile(&a.design)?;
    if a.design.json {
        println!("{:#}", view::summary(&c));
    } else {
        c.diagnostics.iter().for_each(|d| eprintln!("{d}"));
        print!("{}", view::summary_text(&c));
    }
    Ok(())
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
            None => {
                core_isa.ok_or_else(|| "indique --isa mips|arm: el diseño no es un soft-core conocido".to_string())?
            }
        };
        let (_, depth) = bench
            .memory_shape(&a.memory)
            .ok_or_else(|| format!("el diseño no tiene ninguna memoria llamada '{}'", a.memory))?;
        let program = softcore_asm::assemble(isa, &read(p)?, depth as usize)
            .map_err(|diagnostics| Failure { message: "el programa no se puede ensamblar".into(), diagnostics })?;
        bench.load_program(&a.memory, &program.words).map_err(err)?;
    }
    if a.buttons > 31 {
        return Err("--buttons solo tiene 5 bits (0..31)".to_string().into());
    }
    bench.set_inputs(Some(a.switches), Some(a.buttons as u8), None).map_err(err)?;
    bench.step(a.cycles, &mut || true).map_err(err)?;
    if let Some(p) = &a.vcd {
        std::fs::write(p, bench.vcd()).map_err(|e| format!("no se puede escribir '{}': {e}", p.display()))?;
    }
    if a.design.json {
        println!("{:#}", view::sim_result(&bench));
    } else {
        bench.compiled().diagnostics.iter().for_each(|d| eprintln!("{d}"));
        print!("{}", view::sim_text(&bench));
        if let Some(p) = &a.vcd {
            println!("Ondas guardadas en {}", p.display());
        }
    }
    Ok(())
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
            .map_err(|e| format!("no se puede escuchar en {}:{}: {e}", a.host, a.port))?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let shown = if addr.ip().is_unspecified() { SocketAddr::from(([127, 0, 0, 1], addr.port())) } else { addr };
        let url = format!("http://{shown}/");
        println!("fpga-studio {} escuchando en {url}", env!("CARGO_PKG_VERSION"));
        if a.open {
            open_browser(&url);
        }
        axum::serve(listener, api::router())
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
        eprintln!("aviso: no se ha podido abrir el navegador; visite {url}");
    }
}

fn healthcheck(port: u16) -> bool {
    use std::io::{Read, Write};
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
