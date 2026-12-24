//! Flujo completo de compilación: fuente → síntesis → mapeo → colocación y enrutado → STA → pines.
//!
//! Lo comparten la CLI y el servidor para que ambos den exactamente los mismos resultados.

use crate::board::{self, PinMap};
use crate::design::Design;
use crate::device::Device;
use crate::error::{Diagnostic, Loc, Stage};
use crate::netlist::Netlist;
use crate::pnr::{self, PnrError, PnrResult, ResourceUsage};
use crate::softcore_asm::Isa;
use crate::sta::{self, TimingReport};
use crate::synth::{self, Lowered, SynthOutput, SynthStats};
use crate::techmap::Goal;
use crate::{verilog, yosys};
use std::sync::Arc;

/// Exceso de LUT4 (en veces la capacidad) a partir del cual remapear por área no puede salvar el diseño.
const AREA_RESCUE: usize = 2;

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
    pub softcore: Option<SoftCore>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct FlowError {
    /// Al menos uno de severidad `Error`.
    pub diagnostics: Vec<Diagnostic>,
    /// Presente si el fallo es de capacidad: uso de todos los recursos del chip elegido.
    pub utilization: Option<Vec<ResourceUsage>>,
}

impl FlowError {
    pub fn new(diagnostics: Vec<Diagnostic>) -> Self {
        FlowError { diagnostics, utilization: None }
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
    match kind {
        SourceKind::Verilog => {
            let (design, mut diagnostics) = verilog::compile_verilog(source, top)?;
            match synth::elaborate(&design) {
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
            let (logic, diagnostics) = yosys::import_yosys(source, top)?;
            Ok(FrontEnd { design: None, lowered: Lowered { logic, diagnostics, removed_regs: 0 } })
        }
    }
}

/// Ejecuta el flujo completo.
pub fn compile(req: CompileRequest<'_>) -> Result<Compiled, FlowError> {
    let FrontEnd { design, lowered } = front_end(req.source, req.kind, req.top)?;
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
    let SynthOutput { netlist, mut diagnostics, stats } = out;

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
    let pcf_text = if req.pcf.trim_start_matches('\u{feff}').trim().is_empty() {
        auto = board::auto_pcf(&netlist.ports);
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
            (pins, pnr)
        }
        (bound, pnr) => {
            let mut err = FlowError::new(diagnostics);
            if let Err(e) = bound {
                err.diagnostics.extend(e);
            }
            if let Err(e) = pnr {
                err.diagnostics.push(e.to_diagnostic());
                if let PnrError::Overflow(o) = e {
                    err.utilization = Some(o.resources);
                }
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
    let timing = match sta::analyze(&netlist, req.device, &pnr) {
        Ok(t) => t,
        Err(m) => {
            diagnostics.push(Diagnostic::error(Stage::Sta, "STA", m, Loc::default()));
            return Err(FlowError::new(diagnostics));
        }
    };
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
        softcore,
        diagnostics,
    })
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
