//! Flujo completo de compilación: fuente → síntesis → mapeo → colocación y enrutado → STA → pines.
//!
//! Lo comparten la CLI y el servidor para que ambos den exactamente los mismos resultados.

use crate::board::{self, PinMap};
use crate::design::Design;
use crate::device::{devices, Device, BELS_PER_CLB};
use crate::error::{Diagnostic, Loc, Stage};
use crate::netlist::Netlist;
use crate::pnr::{self, PnrError, PnrResult, ResourceUsage};
use crate::sim::netlist_clock_bits;
use crate::softcore_asm::Isa;
use crate::sta::{self, TimingReport};
use crate::synth::{self, Lowered, SynthOptions, SynthOutput, SynthStats};
use crate::techmap::Goal;
use crate::{verilog, yosys};
use serde::Serialize;
use std::sync::Arc;

/// Exceso de LUT4 (en veces la capacidad) a partir del cual remapear por área no puede salvar el diseño.
const AREA_RESCUE: usize = 2;
/// Lo mismo para prescindir de las cadenas de acarreo: comparar con constantes gasta con ellas hasta el triple de LUT4.
const CARRY_RESCUE: usize = 4;
/// Longitudes de cadena de acarreo que se prueban si las normales no caben en el chip.
const SHORTER_CHAINS: [usize; 3] = [16, 8, 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Verilog,
    Yosys,
}

impl SourceKind {
    /// Un fuente que empieza por `{` solo puede ser JSON: ningún fichero Verilog válido lo hace.
    pub fn detect(source: &str) -> Self {
        if source.trim_start_matches('\u{feff}').trim_start().starts_with('{') {
            SourceKind::Yosys
        } else {
            SourceKind::Verilog
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CompileRequest<'a> {
    pub source: &'a str,
    pub kind: SourceKind,
    /// Vacío: se generan restricciones automáticas por nombre de puerto.
    pub pcf: &'a str,
    pub device: &'static Device,
    pub top: Option<&'a str>,
}

/// Opciones de compilación de la v2. Por defecto se aprovecha todo lo que ofrece el chip.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FlowOptions {
    /// Llevar los productos a los bloques DSP.
    pub use_dsp: bool,
    /// Hacer sumas y comparaciones con las cadenas de acarreo.
    pub use_carry_chains: bool,
    /// Reloj objetivo para la holgura de *setup*; ver [`sta::check_target`].
    pub target_freq_mhz: f64,
}

impl Default for FlowOptions {
    fn default() -> Self {
        FlowOptions { use_dsp: true, use_carry_chains: true, target_freq_mhz: sta::DEFAULT_TARGET_MHZ }
    }
}

impl FlowOptions {
    /// Solo LUT4, DFF y BRAM, como en la v1.
    pub const LUT_ONLY: FlowOptions =
        FlowOptions { use_dsp: false, use_carry_chains: false, target_freq_mhz: sta::DEFAULT_TARGET_MHZ };

    /// Recursos dedicados de `device` que puede usar la síntesis.
    pub fn synth(&self, device: &Device) -> SynthOptions {
        SynthOptions {
            dsp_blocks: if self.use_dsp { device.dsp } else { 0 },
            carry_slots: if self.use_carry_chains { usize::from(device.clb_rows) * BELS_PER_CLB } else { 0 },
        }
    }
}

/// *Soft-core* reconocido por su estructura (memorias `imem`/`dmem` y señales `pc`/`instr`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoftCore {
    pub isa: Isa,
    /// Índices en `Netlist::signals`.
    pub pc: usize,
    pub instr: usize,
    pub imem: String,
    pub dmem: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Compiled {
    /// Solo para fuentes Verilog.
    pub design: Option<Arc<Design>>,
    pub netlist: Arc<Netlist>,
    pub device: &'static Device,
    pub pnr: PnrResult,
    pub timing: TimingReport,
    pub stats: SynthStats,
    pub pins: PinMap,
    /// `.pcf` efectivo (el del usuario o el generado).
    pub pcf: String,
    pub goal: Goal,
    pub options: FlowOptions,
    pub softcore: Option<SoftCore>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct FlowError {
    /// Al menos uno de severidad `Error`.
    pub diagnostics: Vec<Diagnostic>,
    /// Presente si el fallo es de capacidad: uso de todos los recursos del chip elegido.
    pub utilization: Option<Vec<ResourceUsage>>,
    /// En ese caso, el chip más pequeño en el que sí cabe.
    pub suggested_device: Option<&'static Device>,
}

impl FlowError {
    pub fn new(diagnostics: Vec<Diagnostic>) -> Self {
        FlowError { diagnostics, utilization: None, suggested_device: None }
    }
}

impl From<Vec<Diagnostic>> for FlowError {
    fn from(d: Vec<Diagnostic>) -> Self {
        FlowError::new(d)
    }
}

/// Resultado de la síntesis independiente del chip.
pub struct FrontEnd {
    pub design: Option<Arc<Design>>,
    pub lowered: Lowered,
}

/// Verilog o JSON de Yosys → lógica resuelta a nivel de bit.
pub fn front_end(source: &str, kind: SourceKind, top: Option<&str>) -> Result<FrontEnd, Vec<Diagnostic>> {
    front_end_with(source, kind, top, &SynthOptions::default())
}

/// Como [`front_end`], aprovechando los recursos dedicados de `options`.
pub fn front_end_with(
    source: &str,
    kind: SourceKind,
    top: Option<&str>,
    options: &SynthOptions,
) -> Result<FrontEnd, Vec<Diagnostic>> {
    match kind {
        SourceKind::Verilog => {
            let (design, mut diagnostics) = verilog::compile_verilog(source, top)?;
            match synth::elaborate_with(&design, options) {
                Ok(mut lowered) => {
                    diagnostics.append(&mut lowered.diagnostics);
                    lowered.diagnostics = diagnostics;
                    Ok(FrontEnd { design: Some(Arc::new(design)), lowered })
                }
                Err(errors) => {
                    diagnostics.extend(errors);
                    Err(diagnostics)
                }
            }
        }
        SourceKind::Yosys => {
            let (logic, diagnostics) = yosys::import_yosys_with(source, top, options)?;
            Ok(FrontEnd { design: None, lowered: Lowered { logic, diagnostics, removed_regs: 0 } })
        }
    }
}

/// Ejecuta el flujo completo solo con LUT4, DFF y BRAM ([`FlowOptions::LUT_ONLY`]).
pub fn compile(req: CompileRequest<'_>) -> Result<Compiled, FlowError> {
    compile_with(req, FlowOptions::LUT_ONLY)
}

/// Ejecuta el flujo completo.
pub fn compile_with(req: CompileRequest<'_>, options: FlowOptions) -> Result<Compiled, FlowError> {
    compile_inner(req, options, true)
}

/// `suggest`: si no cabe, buscar un chip en el que sí. Es caro, y en un reintento no hace falta.
fn compile_inner(req: CompileRequest<'_>, options: FlowOptions, suggest: bool) -> Result<Compiled, FlowError> {
    if let Err(m) = sta::check_target(options.target_freq_mhz) {
        return Err(FlowError::new(vec![Diagnostic::error(Stage::Sta, "TARGET_FREQ", m, Loc::default())]));
    }
    let front = front_end_with(req.source, req.kind, req.top, &options.synth(req.device));
    let FrontEnd { design, mut lowered } = match front {
        // En un bloque DSP todos los bits del producto dependen de todos los factores; en LUT4, solo de los que pesan
        // menos. Un bucle que solo exista en el primer caso no es un error del diseño.
        Err(errors) if options.use_dsp && req.device.dsp > 0 && errors.iter().any(|d| d.code == "COMB_LOOP") => {
            let msg =
                "Un producto se realimenta con sus bits bajos: se ha compilado sin bloques DSP, que no lo admiten";
            let note = Diagnostic::info(Stage::Synth, "DSP_LOOP", msg, Loc::default());
            return match compile_inner(req, FlowOptions { use_dsp: false, ..options }, suggest) {
                Ok(mut c) => {
                    c.diagnostics.push(note);
                    Ok(c)
                }
                Err(e) if e.diagnostics.iter().any(|d| d.code == "COMB_LOOP") => Err(errors.into()),
                Err(mut e) => {
                    e.diagnostics.push(note);
                    Err(e)
                }
            };
        }
        front => front?,
    };
    let mut goal = Goal::Speed;
    let mut out = lowered.map(goal).map_err(|e| [lowered.diagnostics.clone(), e].concat())?;
    // Si solo sobran LUT4, y no tantas que sea inútil, se intenta un mapeo que sacrifica velocidad por área.
    let only_luts =
        pnr::utilization(&out.netlist, req.device).resources.iter().all(|r| !r.overflow || r.kind == "LUT4");
    if only_luts && (req.device.lut4 + 1..=AREA_RESCUE * req.device.lut4).contains(&out.netlist.luts.len()) {
        if let Ok(small) = lowered.map(Goal::Area) {
            if small.netlist.luts.len() < out.netlist.luts.len() {
                (out, goal) = (small, Goal::Area);
            }
        }
    }
    let luts = out.netlist.luts.len();
    if only_luts && options.use_carry_chains && (req.device.lut4 + 1..=CARRY_RESCUE * req.device.lut4).contains(&luts) {
        let msg = "Con cadenas de acarreo el diseño no cabía en el chip: se ha compilado sin ellas";
        let note = Diagnostic::info(Stage::Synth, "CARRY_OFF", msg, Loc::default());
        match compile_inner(req, FlowOptions { use_carry_chains: false, ..options }, false) {
            Ok(mut c) => {
                c.diagnostics.push(note);
                return Ok(c);
            }
            // Cabe, pero los pines están mal: ese es el error, y no la falta de sitio.
            Err(mut e)
                if e.utilization.is_none() && e.diagnostics.iter().any(|d| d.is_error() && d.stage == Stage::Pcf) =>
            {
                e.diagnostics.push(note);
                return Err(e);
            }
            Err(_) => {}
        }
    }
    // Con el chip casi lleno las cadenas largas pueden no caber en sus columnas: se prueba a partirlas.
    for slots in SHORTER_CHAINS {
        let fits = pnr::check_capacity(&out.netlist, req.device).is_err() || pnr::carry_fits(&out.netlist, req.device);
        if fits || lowered.logic.net.max_carry() <= slots {
            continue;
        }
        lowered.logic.net.set_carry(slots);
        out = lowered.map(goal).map_err(|e| [lowered.diagnostics.clone(), e].concat())?;
    }
    if pnr::check_capacity(&out.netlist, req.device).is_ok() && !pnr::carry_fits(&out.netlist, req.device) {
        return compile_inner(req, FlowOptions { use_carry_chains: false, ..options }, suggest);
    }
    let SynthOutput { netlist, mut diagnostics, stats } = out;
    let products = lowered.logic.net.products > 0;

    if netlist.hidden_signals > 0 {
        diagnostics.push(Diagnostic::info(
            Stage::Synth,
            "SIGNALS_HIDDEN",
            format!(
                "El analizador lógico muestra las primeras {} señales; quedan fuera otras {}",
                netlist.signals.len(),
                netlist.hidden_signals
            ),
            Loc::default(),
        ));
    }

    let auto;
    let mut clocks = Vec::new();
    let pcf_text = if req.pcf.trim_start_matches('\u{feff}').trim().is_empty() {
        clocks = netlist_clock_bits(&netlist);
        auto = board::auto_pcf_with(&netlist.ports, &clocks);
        let info = |code, msg| Diagnostic::info(Stage::Pcf, code, msg, Loc::default());
        let msg = "No hay restricciones .pcf: los pines se han asignado automáticamente por nombre de puerto";
        diagnostics.push(info("PCF_AUTO", msg.to_string()));
        for i in board::active_low_resets(&netlist.ports) {
            let name = &netlist.ports[i].name;
            let msg = format!(
                "'{}' parece un reset activo a nivel bajo: sube su interruptor a 1 para que el diseño arranque",
                board::quote(name)
            );
            diagnostics.push(info("RESET_LOW", msg));
        }
        auto.as_str()
    } else {
        req.pcf
    };
    // Los errores de pines se acumulan con los de capacidad para mostrarlos todos a la vez.
    let bound = board::parse_pcf(pcf_text).and_then(|pcf| board::bind(&pcf, &netlist.ports));

    let pnr = pnr::place_and_route(&netlist, req.device);
    let (pins, pnr) = match (bound, pnr) {
        (Ok((pins, warns)), Ok(pnr)) => {
            diagnostics.extend(warns);
            diagnostics.extend(board::clock_notes(&netlist.ports, &clocks, &pins));
            (pins, pnr)
        }
        (bound, pnr) => {
            let mut err = FlowError::new(diagnostics);
            if let Err(e) = bound {
                err.diagnostics.extend(e);
            }
            if let Err(mut e) = pnr {
                if let PnrError::Overflow(o) = &mut e {
                    if suggest {
                        err.suggested_device = smallest_fit(&req, &options, &netlist, products);
                    }
                    o.suggestion = err.suggested_device.map(|d| d.name.to_string());
                    err.utilization = Some(o.resources.clone());
                }
                err.diagnostics.push(e.to_diagnostic());
            }
            return Err(err);
        }
    };
    if goal == Goal::Area {
        diagnostics.push(Diagnostic::info(
            Stage::Synth,
            "AREA_MODE",
            "El diseño no cabía con el mapeo rápido: se ha remapeado optimizando área (Fmax menor)",
            Loc::default(),
        ));
    }
    let timing = match sta::analyze_with(&netlist, req.device, &pnr, options.target_freq_mhz) {
        Ok(t) => t,
        Err(m) => {
            diagnostics.push(Diagnostic::error(Stage::Sta, "STA", m, Loc::default()));
            return Err(FlowError::new(diagnostics));
        }
    };
    diagnostics.extend(timing_warnings(&timing));
    let softcore = detect_softcore(&netlist);
    Ok(Compiled {
        design,
        netlist: Arc::new(netlist),
        device: req.device,
        pnr,
        timing,
        stats,
        pins,
        pcf: pcf_text.to_string(),
        goal,
        options,
        softcore,
        diagnostics,
    })
}

/// Chip más pequeño en el que [`compile_with`] encontraría sitio para un diseño que no cabe en `req.device`.
///
/// `netlist` lleva en LUT4 los productos que allí sobraban (`products`: hay alguno) y las cadenas de acarreo: se repite
/// la síntesis con los DSP del otro chip o sin cadenas solo si eso puede cambiar el resultado.
fn smallest_fit(
    req: &CompileRequest<'_>,
    options: &FlowOptions,
    netlist: &Netlist,
    products: bool,
) -> Option<&'static Device> {
    devices().iter().filter(|d| d.id != req.device.id).find(|d| {
        if pnr::check_capacity(netlist, d).is_ok() {
            return true;
        }
        let dsp_blocks = options.synth(d).dsp_blocks;
        let more_dsp = products && dsp_blocks > options.synth(req.device).dsp_blocks;
        // Un DSP también puede guardar los 36 bits de su producto.
        let spare_dffs = if more_dsp { 36 * dsp_blocks as u64 } else { 0 };
        let hopeless = |r: &ResourceUsage| match r.kind {
            "LUT4" => false,
            "DFF" => r.used as u64 > r.available as u64 + spare_dffs,
            _ => r.overflow,
        };
        if pnr::utilization(netlist, d).resources.iter().any(hopeless) {
            return false;
        }
        let mut luts = netlist.luts.len();
        if more_dsp || luts <= AREA_RESCUE * d.lut4 {
            match extra_luts(req, options, d) {
                Some(0) => return true,
                Some(n) => luts = n,
                None => return false,
            }
        }
        let bare = FlowOptions { use_carry_chains: false, ..*options };
        options.use_carry_chains && luts <= CARRY_RESCUE * d.lut4 && extra_luts(req, &bare, d) == Some(0)
    })
}

/// LUT4 del diseño sintetizado para `d`, o 0 si cabe; `None` si no puede caber por otro recurso.
fn extra_luts(req: &CompileRequest<'_>, options: &FlowOptions, d: &Device) -> Option<usize> {
    let front = match front_end_with(req.source, req.kind, req.top, &options.synth(d)) {
        Ok(front) => front,
        Err(e) if options.use_dsp && d.dsp > 0 && e.iter().any(|d| d.code == "COMB_LOOP") => {
            return extra_luts(req, &FlowOptions { use_dsp: false, ..*options }, d);
        }
        Err(_) => return None,
    };
    let mut luts = 0;
    for goal in [Goal::Speed, Goal::Area] {
        let netlist = front.lowered.map(goal).ok()?.netlist;
        if pnr::check_capacity(&netlist, d).is_ok() {
            return Some(0);
        }
        if pnr::utilization(&netlist, d).resources.iter().any(|r| r.overflow && r.kind != "LUT4") {
            return None;
        }
        luts = netlist.luts.len();
        if luts > AREA_RESCUE * d.lut4 {
            break;
        }
    }
    Some(luts)
}

/// Avisos de reloj objetivo incumplido y de cruces de dominio sin sincronizar.
fn timing_warnings(t: &TimingReport) -> Vec<Diagnostic> {
    let warning = |code, msg| Diagnostic::warning(Stage::Sta, code, msg, Loc::default());
    let mut out = Vec::new();
    if let (Some(slack), Some(fmax)) = (t.setup_slack_ns.filter(|&s| s < 0.0), t.fmax_mhz) {
        let msg = format!(
            "El diseño no llega a {} MHz: al peor camino le faltan {:.*} ns (Fmax {fmax:.1} MHz)",
            t.target_freq_mhz,
            if slack > -0.005 { 5 } else { 2 },
            -slack
        );
        out.push(Diagnostic::info(Stage::Sta, "TIMING", msg, Loc::default()));
    }
    if let Some(slack) = t.hold_slack_ns.filter(|&s| s < 0.0) {
        out.push(warning("HOLD", format!("Hay un camino demasiado corto: le faltan {:.2} ns de hold", -slack)));
    }
    for c in &t.cdc.crossings {
        let msg = format!(
            "'{}' pasa del reloj '{}' al reloj '{}' en '{}' sin sincronizador: puede capturarse a medio cambiar. \
             Pásalo antes por dos biestables seguidos del reloj de destino",
            c.from, c.from_clock, c.to_clock, c.to
        );
        out.push(warning("CDC", msg));
    }
    out
}

fn leaf(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

fn detect_softcore(n: &Netlist) -> Option<SoftCore> {
    let mem = |want: &str| n.memories.iter().find(|m| leaf(&m.name) == want && m.width == 32);
    let sig = |want: &str| n.signals.iter().position(|s| leaf(&s.name) == want);
    let imem = mem("imem")?;
    let instr = sig("instr").filter(|&i| n.signals[i].bits.len() == 32)?;
    let pc = sig("pc")?;
    let isa = match n.name.to_ascii_lowercase() {
        name if name.contains("rv32") || name.contains("riscv") => Isa::Rv32i,
        name if name.contains("arm") => Isa::Arm,
        _ => Isa::Mips,
    };
    Some(SoftCore { isa, pc, instr, imem: imem.name.clone(), dmem: mem("dmem").map(|m| m.name.clone()) })
}
