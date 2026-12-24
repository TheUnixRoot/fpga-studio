//! Análisis estático de tiempos (STA) sobre el resultado de place & route.
//!
//! Lanzan señal: Q de los DFF, entradas del top (salvo los puertos de reloj), lecturas registradas de
//! BRAM, el contenido de una BRAM escribible leída de forma asíncrona y las salidas de los latches.
//! Capturan: D de los DFF, pines síncronos de las BRAM, salidas del top y entradas de los latches.
//! Los resets asíncronos y los relojes no son caminos de datos.
//!
//! La holgura de *setup* compara el camino crítico con el periodo objetivo; la de *hold*, el camino más corto
//! entre elementos con reloj y `t_hold`. Ver también los cruces de dominio en [`cdc`].

use crate::device::{DelayModel, Device};
use crate::netlist::{CombCell, Driver, NetId, Netlist, PortDir};
use crate::pnr::{for_each_pin, Pin, PinMap, PinRole, PnrResult, Segment};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub mod cdc;

pub use cdc::CdcReport;

/// Reloj objetivo si no se indica otro.
pub const DEFAULT_TARGET_MHZ: f64 = 50.0;
/// Relojes objetivo admitidos, en MHz.
pub const TARGET_MHZ: std::ops::RangeInclusive<f64> = 0.1..=1000.0;

/// Valida un reloj objetivo.
pub fn check_target(mhz: f64) -> Result<f64, String> {
    if TARGET_MHZ.contains(&mhz) {
        return Ok(mhz);
    }
    let (lo, hi) = (TARGET_MHZ.start(), TARGET_MHZ.end());
    Err(format!("la frecuencia objetivo debe estar entre {lo} y {hi} MHz"))
}

/// PLL virtual: sintetiza el reloj objetivo a partir del oscilador de la placa.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, serde::Deserialize)]
pub struct Pll {
    pub clk_in_mhz: f64,
    pub mul: u32,
    pub div: u32,
}

impl Pll {
    /// Factores admitidos en `mul` y `div`.
    pub const FACTORS: std::ops::RangeInclusive<u32> = 1..=128;

    /// `clk_in * mul / div`, en MHz.
    pub fn output_mhz(&self) -> Result<f64, String> {
        if !Pll::FACTORS.contains(&self.mul) || !Pll::FACTORS.contains(&self.div) {
            let (lo, hi) = (Pll::FACTORS.start(), Pll::FACTORS.end());
            return Err(format!("los factores de la PLL deben estar entre {lo} y {hi}"));
        }
        if check_target(self.clk_in_mhz).is_err() {
            let (lo, hi) = (TARGET_MHZ.start(), TARGET_MHZ.end());
            return Err(format!("'clk_in_mhz' debe estar entre {lo} y {hi} MHz"));
        }
        check_target(self.clk_in_mhz * f64::from(self.mul) / f64::from(self.div))
    }
}

/// Extremos de captura incluidos en [`TimingReport::worst_endpoints`].
const WORST_ENDPOINTS: usize = 10;
/// Relojes cuyos caminos de medio ciclo se analizan uno a uno; los demás van juntos.
const MAX_HALF_CYCLE: usize = 8;
const NONE: u32 = u32::MAX;

/// Elemento atravesado por el camino crítico, desde el lanzamiento hasta la captura.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PathStep {
    /// `DFF`, `LUT4`, `BRAM`, `DSP`, `CARRY` (todos los bits seguidos de una cadena) o `IO`.
    pub kind: &'static str,
    /// Índice en `Netlist::{luts, dffs, brams, dsps, carries}` o en `PnrResult::ios`.
    pub cell: usize,
    /// Net de salida de la celda, nombre de la memoria o bit de puerto.
    pub name: String,
    pub x: u16,
    pub y: u16,
    pub slot: u8,
    /// Net por el que continúa el camino (en el último paso, por el que llega).
    pub net: NetId,
    /// Retardo añadido por la propia celda.
    pub logic_ns: f64,
    /// Retardo del cable que llega a la celda.
    pub wire_ns: f64,
    /// Tiempo acumulado tras este paso.
    pub arrival_ns: f64,
}

/// Resumen de un extremo de captura.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EndpointTiming {
    pub kind: &'static str,
    pub name: String,
    pub path_kind: &'static str,
    pub arrival_ns: f64,
    /// Periodo mínimo del diseño menos el que exige este extremo (0 en el camino crítico).
    pub slack_ns: f64,
    /// Holgura respecto al periodo objetivo.
    pub setup_slack_ns: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimingReport {
    /// Retardo del camino que fija la Fmax; 0 si no hay ningún camino.
    pub critical_path_ns: f64,
    /// El camino crítico va de un flanco al contrario del mismo reloj: solo dispone de medio periodo.
    pub half_cycle: bool,
    /// `1000 / critical_path_ns`, o la mitad si es de medio ciclo; `None` si no hay ningún camino.
    pub fmax_mhz: Option<f64>,
    pub logic_ns: f64,
    pub routing_ns: f64,
    pub logic_pct: f64,
    pub routing_pct: f64,
    /// LUT4 atravesadas por el camino crítico.
    pub lut_levels: usize,
    /// `reg→reg`, `entrada→reg`, `reg→salida` o `entrada→salida`.
    pub path_kind: Option<&'static str>,
    /// El diseño no tiene elementos con reloj ni latches: `fmax_mhz` solo es orientativa.
    pub combinational_only: bool,
    pub path: Vec<PathStep>,
    /// Segmentos rutados de los cables del camino crítico, en orden de recorrido.
    pub segments: Vec<Segment>,
    /// Periodo que exige el peor camino entre elementos secuenciales.
    pub critical_reg2reg_ns: Option<f64>,
    pub fmax_reg2reg_mhz: Option<f64>,
    pub endpoints: usize,
    /// Los peores extremos, de menor a mayor holgura.
    pub worst_endpoints: Vec<EndpointTiming>,
    pub target_freq_mhz: f64,
    pub target_period_ns: f64,
    /// Lo que le sobra al peor camino: `periodo objetivo - camino crítico`, contando la mitad del periodo en los
    /// caminos de medio ciclo. `None` si no hay ningún camino.
    pub setup_slack_ns: Option<f64>,
    /// `camino más corto entre elementos con reloj - t_hold`.
    pub hold_slack_ns: Option<f64>,
    /// Ninguna holgura es negativa.
    pub timing_met: bool,
    /// `TIMING PASS` o `TIMING VIOLATION`.
    pub status: &'static str,
    /// Relojes del diseño y señales que cruzan entre ellos.
    pub cdc: CdcReport,
}

/// Conexión de datos: del controlador de `net` a un pin de celda.
pub(crate) struct Arc {
    pub net: NetId,
    pub from: Pin,
    pub to: Pin,
    /// Conexión fija de la cadena de acarreo: no usa el tejido general.
    pub dedicated: bool,
    /// Retardo propio de la entrada, además del cable.
    pub entry: f64,
}

/// Flanco que mueve un elemento: fuente del reloj y si actúa en el de bajada.
type Edge = (NetId, bool);

struct Launch {
    net: NetId,
    delay: f64,
    reg: bool,
    /// Lo dispara un flanco de reloj (un registro que no es un latch).
    clocked: bool,
    edge: Option<Edge>,
}

struct CombNode {
    cell: CombCell,
    arcs: Range<usize>,
    delay: f64,
    /// Lectura asíncrona de una memoria escribible: su contenido también cambia con el reloj.
    stored: Option<Edge>,
}

struct Endpoint {
    arc: usize,
    delay: f64,
    reg: bool,
    /// Flanco que captura el dato; `None` en los latches y las salidas.
    edge: Option<Edge>,
}

/// DAG temporal de una netlist; los retardos de las conexiones se aportan en cada análisis.
pub(crate) struct TimingGraph<'a> {
    netlist: &'a Netlist,
    drivers: Vec<Option<Driver>>,
    pub arcs: Vec<Arc>,
    /// Sumideros de cada net.
    pub fanout: Vec<u32>,
    launches: Vec<Launch>,
    /// En orden topológico.
    nodes: Vec<CombNode>,
    endpoints: Vec<Endpoint>,
}

struct Arrivals {
    /// `-inf` si ningún lanzamiento alcanza el net.
    time: Vec<f64>,
    /// Arco que fija la llegada, o `NONE` si el net es un lanzamiento.
    pred: Vec<u32>,
}

impl<'a> TimingGraph<'a> {
    pub fn build(netlist: &'a Netlist, dm: &DelayModel) -> Result<Self, String> {
        let drivers = netlist.drivers()?;
        let order = netlist.topo_order()?;
        let pins = PinMap::new(netlist);
        let mut fanout = vec![0u32; drivers.len()];
        let mut is_clock = vec![false; drivers.len()];
        for_each_pin(netlist, |net, _, role| {
            fanout[net as usize] += 1;
            is_clock[net as usize] |= role == PinRole::Clock;
        });
        let mut g = TimingGraph {
            netlist,
            drivers,
            arcs: Vec::new(),
            fanout,
            launches: Vec::new(),
            nodes: Vec::with_capacity(order.len()),
            endpoints: Vec::new(),
        };

        for p in netlist.ports.iter().filter(|p| p.dir == PortDir::Input) {
            let nets = p.nets.iter().filter(|&&n| !is_clock[n as usize]);
            g.launches.extend(nets.map(|&net| Launch { net, delay: dm.t_io, reg: false, clocked: false, edge: None }));
        }
        let mut edges = HashMap::new();
        let mut edge = |clk: NetId| *edges.entry(clk).or_insert_with(|| cdc::clock_source(netlist, &g.drivers, clk));
        let clocked = |net, delay, edge| Launch { net, delay, reg: true, clocked: true, edge: Some(edge) };
        g.launches.extend(netlist.dffs.iter().map(|d| clocked(d.q, dm.t_clk_q, edge(d.clk))));
        let latches = netlist.luts.iter().filter(|l| l.latch);
        g.launches.extend(latches.map(|l| Launch {
            net: l.output,
            delay: dm.t_lut4,
            reg: true,
            clocked: false,
            edge: None,
        }));
        for r in netlist.brams.iter().flat_map(|b| &b.read_ports) {
            let Some(e) = r.clk.map(&mut edge) else { continue };
            g.launches.extend(r.data.iter().map(|&net| clocked(net, dm.t_bram, e)));
        }
        for d in &netlist.dsps {
            let Some(e) = d.clk.map(&mut edge) else { continue };
            g.launches.extend(d.p.iter().map(|&net| clocked(net, dm.t_dsp_clk_q, e)));
        }
        let writes: Vec<_> = netlist.brams.iter().map(|b| b.write_port.as_ref().map(|w| edge(w.clk))).collect();
        let mut ends = Vec::new();
        for_each_pin(netlist, |net, pin, role| match role {
            PinRole::Setup(clk) => {
                let delay = if matches!(pin, Pin::Dsp { .. }) { dm.t_dsp_setup } else { dm.t_setup };
                ends.push((net, pin, delay, Some(edge(clk))));
            }
            PinRole::Output => ends.push((net, pin, dm.t_io, None)),
            PinRole::Comb | PinRole::Clock | PinRole::Reset => {}
        });

        for cell in order {
            let first = g.arcs.len();
            let (delay, stored) = match cell {
                CombCell::Lut(i) => {
                    let l = &netlist.luts[i];
                    for n in l.used_inputs() {
                        if l.latch {
                            g.endpoint(&pins, n, Pin::Lut(i), dm.t_setup, true, None);
                        } else {
                            g.arc(&pins, n, Pin::Lut(i));
                        }
                    }
                    if l.latch {
                        continue;
                    }
                    (dm.t_lut4, None)
                }
                CombCell::BramRead { bram, port } => {
                    let b = &netlist.brams[bram];
                    for (i, &n) in b.read_ports[port].addr.iter().enumerate() {
                        g.arc(&pins, n, Pin::bram_addr(bram, i));
                    }
                    (dm.t_bram, writes[bram])
                }
                CombCell::Dsp(dsp) => {
                    for (i, &n) in netlist.dsps[dsp].a.iter().chain(&netlist.dsps[dsp].b).enumerate() {
                        g.arc(&pins, n, Pin::dsp_factor(&netlist.dsps[dsp], dsp, i));
                    }
                    (dm.t_dsp, None)
                }
                CombCell::CarrySum { chain, bit } | CombCell::CarryOut { chain, bit } => {
                    let c = &netlist.carries[chain];
                    let to = Pin::Carry { chain, lut: c.bits[bit].lut };
                    let sum = matches!(cell, CombCell::CarrySum { .. });
                    g.special_arc(&pins, netlist.luts[c.bits[bit].lut].output, to, true, dm.t_carry_in);
                    if !sum {
                        g.special_arc(&pins, c.bits[bit].di, to, false, dm.t_carry_in);
                    }
                    let entry = if bit == 0 { dm.t_carry_in } else { 0.0 };
                    g.special_arc(&pins, c.carry_in(bit), to, bit > 0, entry);
                    (if sum { dm.t_carry_sum } else { dm.t_carry_hop }, None)
                }
            };
            let arcs = first..g.arcs.len();
            g.nodes.push(CombNode { cell, arcs, delay, stored });
        }
        for (net, pin, delay, edge) in ends {
            g.endpoint(&pins, net, pin, delay, edge.is_some(), edge);
        }
        Ok(g)
    }

    /// Añade un arco si el net no es constante.
    fn arc(&mut self, pins: &PinMap, net: NetId, to: Pin) -> Option<usize> {
        self.special_arc(pins, net, to, false, 0.0)
    }
    fn special_arc(&mut self, pins: &PinMap, net: NetId, to: Pin, dedicated: bool, entry: f64) -> Option<usize> {
        let from = pins.driver(self.netlist, self.drivers[net as usize]?)?;
        self.arcs.push(Arc { net, from, to, dedicated, entry });
        Some(self.arcs.len() - 1)
    }

    fn endpoint(&mut self, pins: &PinMap, net: NetId, to: Pin, delay: f64, reg: bool, edge: Option<Edge>) {
        if let Some(arc) = self.arc(pins, net, to) {
            self.endpoints.push(Endpoint { arc, delay, reg, edge });
        }
    }

    fn outputs(&self, cell: CombCell) -> &'a [NetId] {
        self.netlist.comb_outputs(cell)
    }

    /// Retardo de una conexión. `hops == None`: red global dedicada. `same_slot`: ambos pines están en el mismo.
    pub fn arc_delay(&self, arc: &Arc, dm: &DelayModel, hops: Option<u32>, same_slot: bool) -> f64 {
        let from_slot = matches!((arc.from, arc.to), (Pin::Lut(_) | Pin::Carry { .. }, Pin::Dff(_)));
        let paired = arc.dedicated || from_slot && same_slot;
        arc.entry + wire_delay(dm, hops, self.fanout[arc.net as usize], paired)
    }

    /// Camino más corto entre elementos con reloj, sin contar el tiempo de *hold*.
    fn shortest(&self, delay: &[f64]) -> Option<f64> {
        let mut time = vec![f64::INFINITY; self.drivers.len()];
        for l in self.launches.iter().filter(|l| l.clocked) {
            time[l.net as usize] = l.delay;
        }
        for node in &self.nodes {
            let start = if node.stored.is_some() { 0.0 } else { f64::INFINITY };
            let first = node.arcs.clone().map(|a| time[self.arcs[a].net as usize] + delay[a]).fold(start, f64::min);
            for &out in self.outputs(node.cell) {
                time[out as usize] = first + node.delay;
            }
        }
        let ends = self.endpoints.iter().filter(|e| e.edge.is_some());
        let worst = ends.map(|e| time[self.arcs[e.arc].net as usize] + delay[e.arc]).fold(f64::INFINITY, f64::min);
        worst.is_finite().then_some(worst)
    }

    /// Relojes con elementos en los dos flancos, repartidos en grupos. Los [`MAX_HALF_CYCLE`] primeros van solos y el
    /// resto en uno común, donde los caminos entre relojes distintos cuentan también como de medio ciclo: se puede ser
    /// pesimista, nunca optimista.
    fn two_edged(&self) -> Vec<HashSet<NetId>> {
        let edges = || {
            let stored = self.nodes.iter().filter_map(|n| n.stored);
            self.launches
                .iter()
                .filter_map(|l| l.edge)
                .chain(stored)
                .chain(self.endpoints.iter().filter_map(|e| e.edge))
        };
        let fall: HashSet<NetId> = edges().filter(|e| e.1).map(|e| e.0).collect();
        let mut seen = HashSet::new();
        let mut out: Vec<HashSet<NetId>> = Vec::new();
        for (clk, _) in edges().filter(|e| !e.1 && fall.contains(&e.0)) {
            if !seen.insert(clk) {
                continue;
            }
            match out.get_mut(MAX_HALF_CYCLE) {
                Some(rest) => rest.extend([clk]),
                None => out.push(HashSet::from([clk])),
            }
        }
        out
    }

    /// Llegadas desde los lanzamientos de registro y/o de entrada.
    fn arrivals(&self, delay: &[f64], regs: bool, inputs: bool) -> Arrivals {
        self.arrivals_from(delay, |l| if l.reg { regs } else { inputs }, |_| regs)
    }
    /// Llegadas desde los lanzamientos que cumplen `launch` y las memorias escritas por un flanco que cumple `stored`.
    fn arrivals_from(
        &self,
        delay: &[f64],
        launch: impl Fn(&Launch) -> bool,
        stored: impl Fn(Edge) -> bool,
    ) -> Arrivals {
        let mut time = vec![f64::NEG_INFINITY; self.drivers.len()];
        let mut pred = vec![NONE; self.drivers.len()];
        for l in self.launches.iter().filter(|l| launch(l)) {
            time[l.net as usize] = l.delay;
        }
        for node in &self.nodes {
            let mut best = (if node.stored.is_some_and(&stored) { 0.0 } else { f64::NEG_INFINITY }, NONE);
            for a in node.arcs.clone() {
                let t = time[self.arcs[a].net as usize] + delay[a];
                if t > best.0 {
                    best = (t, a as u32);
                }
            }
            for &out in self.outputs(node.cell) {
                time[out as usize] = best.0 + node.delay;
                pred[out as usize] = best.1;
            }
        }
        Arrivals { time, pred }
    }

    fn endpoint_arrival(&self, e: &Endpoint, arr: &Arrivals, delay: &[f64]) -> f64 {
        arr.time[self.arcs[e.arc].net as usize] + delay[e.arc] + e.delay
    }

    /// Criticidad (0..=1) de cada arco: longitud del camino más largo que lo atraviesa entre la del crítico.
    pub fn criticality(&self, delay: &[f64], crit: &mut Vec<f32>) {
        let arr = self.arrivals(delay, true, true);
        let worst = self.endpoints.iter().map(|e| self.endpoint_arrival(e, &arr, delay)).fold(0f64, f64::max);
        crit.clear();
        crit.resize(self.arcs.len(), 0.0);
        if worst <= 0.0 {
            return;
        }
        let mut tail = vec![f64::NEG_INFINITY; self.drivers.len()];
        let mut visit = |a: usize, after: f64, tail: &mut [f64]| {
            let n = self.arcs[a].net as usize;
            let t = delay[a] + after;
            tail[n] = tail[n].max(t);
            crit[a] = ((arr.time[n] + t) / worst).clamp(0.0, 1.0) as f32;
        };
        for e in &self.endpoints {
            visit(e.arc, e.delay, &mut tail);
        }
        for node in self.nodes.iter().rev() {
            let after = self.outputs(node.cell).iter().map(|&n| tail[n as usize]).fold(f64::NEG_INFINITY, f64::max);
            for a in node.arcs.clone() {
                visit(a, node.delay + after, &mut tail);
            }
        }
    }

    /// Celda a la que pertenece un pin: `(tipo, índice, nombre)`. `net` es la que entra o sale por él.
    fn describe(&self, pin: Pin, net: NetId) -> (&'static str, usize, String) {
        let net_name = |n: NetId| self.netlist.net_names.get(n as usize).cloned().unwrap_or_else(|| format!("n{n}"));
        match pin {
            Pin::Lut(i) => ("LUT4", i, net_name(self.netlist.luts[i].output)),
            Pin::Dff(i) => ("DFF", i, net_name(self.netlist.dffs[i].q)),
            Pin::Bram { bram, .. } => ("BRAM", bram, self.netlist.brams[bram].name.clone()),
            Pin::Dsp { dsp, .. } => ("DSP", dsp, self.netlist.dsps[dsp].name.clone()),
            Pin::Carry { chain, .. } => ("CARRY", chain, net_name(net)),
            Pin::Io(i) => {
                let mut rest = i;
                for p in &self.netlist.ports {
                    if rest < p.nets.len() {
                        let name = if p.nets.len() == 1 { p.name.clone() } else { format!("{}[{rest}]", p.name) };
                        return ("IO", i, name);
                    }
                    rest -= p.nets.len();
                }
                ("IO", i, String::new())
            }
        }
    }
}

fn path_kind(from_reg: bool, to_reg: bool) -> &'static str {
    match (from_reg, to_reg) {
        (true, true) => "reg→reg",
        (false, true) => "entrada→reg",
        (true, false) => "reg→salida",
        (false, false) => "entrada→salida",
    }
}

/// Retardo de una conexión. `hops == None`: red global dedicada.
pub(crate) fn wire_delay(dm: &DelayModel, hops: Option<u32>, fanout: u32, paired: bool) -> f64 {
    match hops {
        _ if paired => 0.0,
        None => dm.t_global,
        Some(h) => dm.wire(h, fanout),
    }
}

/// Peor camino que llega a un extremo. Las dos primeras pasadas son las de registros y entradas; las demás, las de
/// medio ciclo.
struct End {
    arrival: f64,
    endpoint: usize,
    pass: usize,
    /// Menor holgura de todos los caminos que llegan al extremo.
    setup_slack: f64,
}

impl End {
    fn is_half(&self) -> bool {
        self.pass > 1
    }
    fn starts_in_reg(&self) -> bool {
        self.pass != 1
    }
    /// Periodo de reloj que necesita.
    fn period(&self) -> f64 {
        self.arrival * if self.is_half() { 2.0 } else { 1.0 }
    }
    fn slack(&self, period: f64) -> f64 {
        period / if self.is_half() { 2.0 } else { 1.0 } - self.arrival
    }
}

/// Calcula el camino crítico y la frecuencia máxima del diseño ya rutado, con el reloj objetivo por defecto.
pub fn analyze(netlist: &Netlist, device: &Device, pnr: &PnrResult) -> Result<TimingReport, String> {
    analyze_with(netlist, device, pnr, DEFAULT_TARGET_MHZ)
}

/// Como [`analyze`], para un reloj objetivo de `target_mhz` (un valor de [`check_target`]).
pub fn analyze_with(
    netlist: &Netlist,
    device: &Device,
    pnr: &PnrResult,
    target_mhz: f64,
) -> Result<TimingReport, String> {
    let target_period_ns = 1000.0 / check_target(target_mhz)?;
    let dm = &device.delays;
    let g = TimingGraph::build(netlist, dm)?;
    let place = |pin: Pin| pnr.locate(pin).ok_or_else(|| "el emplazamiento no corresponde a esta netlist".to_string());
    let mut delay = Vec::with_capacity(g.arcs.len());
    for a in &g.arcs {
        let (from, to) = (place(a.from)?, place(a.to)?);
        let hops = if a.dedicated || pnr.is_global(a.net) {
            None
        } else {
            let hops = pnr.hops(a.net, to.0, to.1);
            Some(hops.ok_or_else(|| format!("el net {} no está rutado hasta ({}, {})", a.net, to.0, to.1))?)
        };
        delay.push(g.arc_delay(a, dm, hops, from == to));
    }

    // Dos pasadas separadas (registros / entradas) para conocer el tipo exacto de cada camino.
    let mut passes = vec![(None, g.arrivals(&delay, true, false)), (None, g.arrivals(&delay, false, true))];
    // Y una por flanco de los relojes que usan los dos: de un flanco al contrario solo hay medio periodo.
    let two_edged = g.two_edged();
    for (clocks, fall) in two_edged.iter().flat_map(|c| [(c, false), (c, true)]) {
        let launched = |e: Edge| e.1 == fall && clocks.contains(&e.0);
        let arr = g.arrivals_from(&delay, |l| l.edge.is_some_and(launched), launched);
        passes.push((Some((clocks, !fall)), arr));
    }
    let mut ends: Vec<End> = Vec::new();
    let mut reg2reg = f64::NEG_INFINITY;
    for (i, e) in g.endpoints.iter().enumerate() {
        let mut worst: Option<End> = None;
        let mut slack = f64::MAX;
        for (pass, (capture, arr)) in passes.iter().enumerate() {
            if capture.is_some_and(|(clocks, fall)| !e.edge.is_some_and(|e| e.1 == fall && clocks.contains(&e.0))) {
                continue;
            }
            let end = End { arrival: g.endpoint_arrival(e, arr, &delay), endpoint: i, pass, setup_slack: f64::MAX };
            // El camino que exige más periodo no es siempre el que tiene menos holgura: uno de medio ciclo la pierde al
            // doble de velocidad.
            if end.arrival.is_finite() {
                slack = slack.min(end.slack(target_period_ns));
            }
            if e.reg && end.starts_in_reg() {
                reg2reg = reg2reg.max(end.period());
            }
            if end.arrival.is_finite() && worst.as_ref().is_none_or(|w| end.period() > w.period()) {
                worst = Some(end);
            }
        }
        ends.extend(worst.map(|w| End { setup_slack: slack, ..w }));
    }
    ends.sort_by(|a, b| b.period().total_cmp(&a.period()).then(a.endpoint.cmp(&b.endpoint)));

    let has_state = g.launches.iter().any(|l| l.reg) || g.endpoints.iter().any(|e| e.reg);
    let mut report = TimingReport {
        critical_path_ns: 0.0,
        half_cycle: false,
        fmax_mhz: None,
        logic_ns: 0.0,
        routing_ns: 0.0,
        logic_pct: 0.0,
        routing_pct: 0.0,
        lut_levels: 0,
        path_kind: None,
        combinational_only: !has_state,
        path: Vec::new(),
        segments: Vec::new(),
        critical_reg2reg_ns: reg2reg.is_finite().then_some(reg2reg),
        fmax_reg2reg_mhz: reg2reg.is_finite().then_some(1000.0 / reg2reg),
        endpoints: ends.len(),
        worst_endpoints: Vec::new(),
        target_freq_mhz: target_mhz,
        target_period_ns,
        setup_slack_ns: ends.iter().map(|e| e.setup_slack).min_by(f64::total_cmp),
        hold_slack_ns: g.shortest(&delay).map(|t| t - dm.t_hold),
        timing_met: true,
        status: "TIMING PASS",
        cdc: cdc::analyze(netlist, &g.drivers),
    };
    if [report.setup_slack_ns, report.hold_slack_ns].into_iter().flatten().any(|s| s < 0.0) {
        (report.timing_met, report.status) = (false, "TIMING VIOLATION");
    }
    let Some(worst) = ends.first() else {
        return Ok(report);
    };
    for end in ends.iter().take(WORST_ENDPOINTS) {
        let e = &g.endpoints[end.endpoint];
        let (kind, _, name) = g.describe(g.arcs[e.arc].to, g.arcs[e.arc].net);
        let path_kind = path_kind(end.starts_in_reg(), e.reg);
        report.worst_endpoints.push(EndpointTiming {
            kind,
            name,
            path_kind,
            arrival_ns: end.arrival,
            slack_ns: worst.period() - end.period(),
            setup_slack_ns: end.setup_slack,
        });
    }

    let critical = worst.arrival;
    let end = &g.endpoints[worst.endpoint];
    let arr = &passes[worst.pass].1;
    let mut chain = vec![end.arc];
    let mut launch = g.arcs[end.arc].net;
    while let Some(&a) = arr.pred.get(launch as usize).filter(|&&a| a != NONE) {
        chain.push(a as usize);
        launch = g.arcs[a as usize].net;
    }
    chain.reverse();

    let mut step = |pin: Pin, net: NetId, wire_ns: f64, arrival_ns: f64, logic_ns: f64| -> Result<(), String> {
        let (kind, cell, name) = g.describe(pin, net);
        let (x, y, slot) = place(pin)?;
        report.logic_ns += logic_ns;
        report.routing_ns += wire_ns;
        report.path.push(PathStep { kind, cell, name, x, y, slot, net, logic_ns, wire_ns, arrival_ns });
        Ok(())
    };
    let t0 = arr.time[launch as usize];
    step(g.arcs[chain[0]].from, launch, 0.0, t0, t0)?;
    // Los bits consecutivos de una cadena de acarreo forman un único paso.
    let (mut entered, mut wire) = (t0, 0.0);
    for (i, &a) in chain.iter().enumerate() {
        let arc = &g.arcs[a];
        wire += delay[a] - arc.entry;
        match chain.get(i + 1).map(|&next| &g.arcs[next]) {
            Some(next) if next.dedicated && matches!(next.from, Pin::Carry { .. }) => {}
            // El paso se sitúa en el pin por el que el camino sale de la celda.
            Some(next) => {
                let t = arr.time[next.net as usize];
                step(next.from, next.net, wire, t, t - entered - wire)?;
                (entered, wire) = (t, 0.0);
            }
            None => step(arc.to, arc.net, wire, critical, critical - entered - wire)?,
        }
    }
    report.lut_levels = chain[..chain.len() - 1].iter().filter(|&&a| matches!(g.arcs[a].to, Pin::Lut(_))).count();
    for &a in chain.iter().filter(|&&a| !g.arcs[a].dedicated) {
        let to = place(g.arcs[a].to)?;
        report.segments.extend(pnr.path_to(g.arcs[a].net, to.0, to.1));
    }
    report.critical_path_ns = critical;
    report.half_cycle = worst.is_half();
    report.fmax_mhz = Some(1000.0 / worst.period());
    report.path_kind = Some(path_kind(worst.starts_in_reg(), end.reg));
    report.logic_pct = 100.0 * report.logic_ns / critical;
    report.routing_pct = 100.0 * report.routing_ns / critical;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::device;
    use crate::netlist::{Lut4, NET0};
    use crate::pnr::place_and_route;
    use crate::pnr::testgen::{Gen, Shape};

    fn time(nl: &Netlist, chip: &str) -> TimingReport {
        let d = device(chip).expect("chip conocido");
        let r = place_and_route(nl, d).expect("se ruta");
        let t = analyze(nl, d, &r).expect("STA");
        check_report(&t);
        t
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    /// Coherencia interna: los incrementos suman el camino y los segmentos son contiguos por tramos.
    fn check_report(t: &TimingReport) {
        let mut acc = 0.0;
        for s in &t.path {
            acc += s.wire_ns + s.logic_ns;
            assert!(close(acc, s.arrival_ns), "{t:#?}");
        }
        assert!(close(acc, t.critical_path_ns) && close(t.logic_ns + t.routing_ns, acc));
        assert_eq!(t.fmax_mhz.is_some(), !t.path.is_empty());
        if let (Some(f), Some(first), Some(last)) = (t.fmax_mhz, t.path.first(), t.path.last()) {
            assert!(close(f * t.critical_path_ns, 1000.0) && close(t.logic_pct + t.routing_pct, 100.0));
            assert!(close(t.worst_endpoints[0].slack_ns, 0.0));
            if let (Some(a), Some(b)) = (t.segments.first(), t.segments.last()) {
                assert_eq!(a.0, (first.x, first.y));
                assert!(b.1 .0.abs_diff(last.x) + b.1 .1.abs_diff(last.y) <= 3);
            }
        }
        assert!(t.worst_endpoints.windows(2).all(|w| w[0].slack_ns <= w[1].slack_ns));
    }

    /// Enumera **todos** los caminos hacia atrás desde un pin. `out`: máximos (desde registro, desde entrada).
    struct Brute<'a> {
        nl: &'a Netlist,
        r: &'a PnrResult,
        dm: DelayModel,
        out: [f64; 2],
    }

    impl Brute<'_> {
        fn tile(&self, pin: Pin) -> (u16, u16, u8) {
            self.r.locate(pin).expect("emplazado")
        }
        fn walk(&mut self, net: NetId, to: Pin, after: f64) {
            if net <= 1 {
                return;
            }
            let (nl, dm) = (self.nl, self.dm);
            let mut fanout = 0;
            nl.for_each_sink(|n| fanout += u32::from(n == net));
            let clock =
                nl.dffs.iter().any(|d| d.clk == net) || nl.brams.iter().any(|b| b.read_ports[0].clk == Some(net));
            let driver = nl.drivers().expect("válida")[net as usize].expect("con controlador");
            let from = PinMap::new(nl).driver(nl, driver).expect("no constante");
            let (a, b) = (self.tile(from), self.tile(to));
            let paired = matches!((from, to), (Pin::Lut(_), Pin::Dff(_))) && a == b;
            let hops = self.r.hops(net, b.0, b.1).unwrap_or(0);
            assert!(hops >= u32::from(a.0.abs_diff(b.0) + a.1.abs_diff(b.1)));
            let wire = if paired {
                0.0
            } else if self.r.is_global(net) {
                dm.t_global
            } else {
                let penalty = (f64::from(fanout - 1) * dm.t_fanout_per_sink).min(dm.t_fanout_max);
                penalty + if hops == 0 { dm.t_local } else { f64::from(hops) * dm.t_wire_per_hop }
            };
            let after = after + wire;
            let mut launch = |k: usize, t: f64| self.out[k] = self.out[k].max(t + after);
            match driver {
                Driver::Const => {}
                Driver::Input { .. } if clock => {}
                Driver::Input { .. } => launch(1, dm.t_io),
                Driver::Dff(_) => launch(0, dm.t_clk_q),
                Driver::Lut(i) if nl.luts[i].latch => launch(0, dm.t_lut4),
                Driver::Lut(i) => {
                    for &n in &nl.luts[i].inputs {
                        self.walk(n, Pin::Lut(i), after + dm.t_lut4);
                    }
                }
                Driver::Bram { bram, port, .. } => {
                    launch(0, dm.t_bram);
                    if nl.brams[bram].read_ports[port].clk.is_none() {
                        for (i, &n) in nl.brams[bram].read_ports[port].addr.iter().enumerate() {
                            self.walk(n, Pin::bram_addr(bram, i), after + dm.t_bram);
                        }
                    }
                }
                _ => unreachable!("el generador no crea recursos dedicados"),
            }
        }
    }

    /// Peor llegada (a registro, a salida) × (desde registro, desde entrada).
    fn brute_force(nl: &Netlist, r: &PnrResult, dm: DelayModel) -> [[f64; 2]; 2] {
        let mut worst = [[f64::NEG_INFINITY; 2]; 2];
        let mut ends = Vec::new();
        for_each_pin(nl, |n, pin, role| match (role, pin) {
            (PinRole::Setup(_), _) => ends.push((n, pin, dm.t_setup, 0)),
            (PinRole::Output, _) => ends.push((n, pin, dm.t_io, 1)),
            (PinRole::Comb, Pin::Lut(i)) if nl.luts[i].latch => ends.push((n, pin, dm.t_setup, 0)),
            _ => {}
        });
        for (n, pin, delay, k) in ends {
            let mut b = Brute { nl, r, dm, out: worst[k] };
            b.walk(n, pin, delay);
            worst[k] = b.out;
        }
        worst
    }

    #[test]
    fn matches_exhaustive_path_enumeration() {
        let d = device("tiny256").expect("chip conocido");
        for seed in 0..60u64 {
            let k = seed as usize;
            let s = Shape {
                luts: 3 + k % 13,
                dffs: k % 7,
                brams: 0,
                inputs: 1 + k % 5,
                outputs: 1 + k % 4,
                window: 4 + k % 9,
            };
            let mut g = Gen::new(seed);
            g.nl = Gen::random(seed, s);
            let clk = g.nl.ports[0].nets[0];
            let some = |g: &mut Gen| {
                let i = g.below(g.nl.luts.len());
                g.nl.luts[i].output
            };
            if k % 3 == 0 {
                // Memoria (asíncrona o registrada) entre la lógica existente y dos LUT nuevas.
                let addr = (0..8).map(|_| some(&mut g)).collect();
                let data = (0..32).map(|_| some(&mut g)).collect();
                let rd = g.bram(clk, k % 2 == 0, addr, data);
                let x = g.lut(&[rd[0], rd[9], rd[31]]);
                let q = g.dff(clk, x);
                g.output("m", &[q, x]);
            }
            if k % 4 == 0 {
                let (q, d) = (g.net(), some(&mut g));
                let hold = g.lut(&[d, q]);
                g.nl.luts.push(Lut4 { inputs: [hold, NET0, NET0, NET0], truth_table: 0xAAAA, output: q, latch: true });
                let x = g.lut(&[q, d]);
                g.output("l", &[x]);
            }
            let r = place_and_route(&g.nl, d).expect("se ruta");
            let t = analyze(&g.nl, d, &r).expect("STA");
            check_report(&t);
            let [to_reg, to_out] = brute_force(&g.nl, &r, d.delays);
            let worst = to_reg.into_iter().chain(to_out).fold(0.0, f64::max);
            assert!(close(t.critical_path_ns, worst), "semilla {seed}: {} != {worst}", t.critical_path_ns);
            assert!(close(t.critical_reg2reg_ns.unwrap_or(0.0), to_reg[0].max(0.0)), "semilla {seed}");
            let kinds = [("reg→reg", to_reg[0]), ("entrada→reg", to_reg[1]), ("reg→salida", to_out[0])];
            let kind = kinds.into_iter().chain([("entrada→salida", to_out[1])]).find(|k| Some(k.0) == t.path_kind);
            assert!(worst == 0.0 || kind.is_some_and(|k| close(k.1, worst)), "semilla {seed}");
        }
    }

    #[test]
    fn a_register_in_the_middle_raises_fmax() {
        for n in [4, 12, 40] {
            let long = time(&Gen::lut_chain(n, false), "tiny256");
            let cut = time(&Gen::lut_chain(n, true), "tiny256");
            assert_eq!((long.path_kind, long.lut_levels), (Some("reg→reg"), n));
            assert!(cut.fmax_reg2reg_mhz > long.fmax_reg2reg_mhz);
            assert!(cut.fmax_mhz > long.fmax_mhz, "{:?} <= {:?}", cut.fmax_mhz, long.fmax_mhz);
        }
    }

    #[test]
    fn paths_without_clock_and_without_paths() {
        let t = time(&Netlist::default(), "edu1k");
        assert_eq!((t.fmax_mhz, t.path_kind, t.endpoints), (None, None, 0));

        let mut g = Gen::new(1);
        let a = g.input("a", 1);
        g.output("y", &a);
        let t = time(&g.nl, "tiny256");
        assert!(t.combinational_only && t.fmax_reg2reg_mhz.is_none());
        assert_eq!((t.path_kind, t.lut_levels, t.path.len()), (Some("entrada→salida"), 0, 2));
        assert_eq!((t.path[0].name.as_str(), t.path[1].name.as_str()), ("a", "y"));

        // Un contador de 1 bit: el reloj no lanza datos y el camino es Q -> LUT -> D.
        let mut g = Gen::new(1);
        let clk = g.input("clk", 1)[0];
        let q = g.net();
        let d = g.lut(&[q]);
        g.dff_to(clk, d, q);
        let t = time(&g.nl, "tiny256");
        let m = DelayModel::DEFAULT;
        assert!(!t.combinational_only);
        assert_eq!(t.path.iter().map(|s| s.kind).collect::<Vec<_>>(), ["DFF", "LUT4", "DFF"]);
        assert!(close(t.critical_path_ns, m.t_clk_q + m.t_local + m.t_lut4 + m.t_setup));
        assert!(serde_json::to_string(&t).expect("serializa").contains("\"fmax_mhz\""));
    }

    #[test]
    fn constants_never_launch() {
        let mut g = Gen::new(1);
        let clk = g.input("clk", 1)[0];
        let x = g.lut(&[]);
        let q = g.dff(clk, x);
        g.dff(clk, NET0);
        let y = g.lut(&[q]);
        g.output("y", &[y, NET0]);
        let t = time(&g.nl, "tiny256");
        assert_eq!((t.path_kind, t.endpoints), (Some("reg→salida"), 1));
        assert_eq!(t.critical_reg2reg_ns, None);
    }

    #[test]
    fn mismatched_placement_is_an_error() {
        let d = device("tiny256").expect("chip conocido");
        let r = place_and_route(&Gen::lut_chain(2, false), d).expect("se ruta");
        assert!(analyze(&Gen::lut_chain(9, true), d, &r).is_err());
    }
}
