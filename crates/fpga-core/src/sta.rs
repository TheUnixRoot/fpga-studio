//! Análisis estático de tiempos (STA) sobre el resultado de place & route.
//!
//! Lanzan señal: Q de los DFF, entradas del top (salvo los puertos de reloj), lecturas registradas de
//! BRAM, el contenido de una BRAM escribible leída de forma asíncrona y las salidas de los latches.
//! Capturan: D de los DFF, pines síncronos de las BRAM, salidas del top y entradas de los latches.
//! Los resets asíncronos y los relojes no son caminos de datos.

use crate::device::{DelayModel, Device};
use crate::netlist::{CombCell, Driver, NetId, Netlist, PortDir};
use crate::pnr::{for_each_pin, Pin, PinMap, PinRole, PnrResult, Segment};
use serde::Serialize;
use std::ops::Range;

/// Extremos de captura incluidos en [`TimingReport::worst_endpoints`].
const WORST_ENDPOINTS: usize = 10;
const NONE: u32 = u32::MAX;

/// Elemento atravesado por el camino crítico, desde el lanzamiento hasta la captura.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PathStep {
    /// `DFF`, `LUT4`, `BRAM` o `IO`.
    pub kind: &'static str,
    /// Índice en `Netlist::{luts, dffs, brams}` o en `PnrResult::ios`.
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
    /// Holgura respecto al periodo mínimo (0 en el camino crítico).
    pub slack_ns: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimingReport {
    /// 0 si no hay ningún camino.
    pub critical_path_ns: f64,
    /// `1000 / critical_path_ns`; `None` si no hay ningún camino.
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
    /// Peor camino entre elementos secuenciales.
    pub critical_reg2reg_ns: Option<f64>,
    pub fmax_reg2reg_mhz: Option<f64>,
    pub endpoints: usize,
    /// Los peores extremos, de menor a mayor holgura.
    pub worst_endpoints: Vec<EndpointTiming>,
}

/// Conexión de datos: del controlador de `net` a un pin de celda.
pub(crate) struct Arc {
    pub net: NetId,
    pub from: Pin,
    pub to: Pin,
}

struct Launch {
    net: NetId,
    delay: f64,
    reg: bool,
}

struct CombNode {
    cell: CombCell,
    arcs: Range<usize>,
    delay: f64,
    /// Lectura asíncrona de una memoria escribible: su contenido también cambia con el reloj.
    stored: bool,
}

struct Endpoint {
    arc: usize,
    delay: f64,
    reg: bool,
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
            g.launches.extend(nets.map(|&net| Launch { net, delay: dm.t_io, reg: false }));
        }
        g.launches.extend(netlist.dffs.iter().map(|d| Launch { net: d.q, delay: dm.t_clk_q, reg: true }));
        let latches = netlist.luts.iter().filter(|l| l.latch);
        g.launches.extend(latches.map(|l| Launch { net: l.output, delay: dm.t_lut4, reg: true }));
        for r in netlist.brams.iter().flat_map(|b| &b.read_ports).filter(|r| r.clk.is_some()) {
            g.launches.extend(r.data.iter().map(|&net| Launch { net, delay: dm.t_bram, reg: true }));
        }

        for cell in order {
            let first = g.arcs.len();
            let (delay, stored) = match cell {
                CombCell::Lut(i) => {
                    let l = &netlist.luts[i];
                    for n in l.used_inputs() {
                        if l.latch {
                            g.endpoint(&pins, n, Pin::Lut(i), dm.t_setup, true);
                        } else {
                            g.arc(&pins, n, Pin::Lut(i));
                        }
                    }
                    if l.latch {
                        continue;
                    }
                    (dm.t_lut4, false)
                }
                CombCell::BramRead { bram, port } => {
                    let b = &netlist.brams[bram];
                    for (i, &n) in b.read_ports[port].addr.iter().enumerate() {
                        g.arc(&pins, n, Pin::bram_addr(bram, i));
                    }
                    (dm.t_bram, b.write_port.is_some())
                }
            };
            let arcs = first..g.arcs.len();
            g.nodes.push(CombNode { cell, arcs, delay, stored });
        }
        for_each_pin(netlist, |net, pin, role| match role {
            PinRole::Setup => g.endpoint(&pins, net, pin, dm.t_setup, true),
            PinRole::Output => g.endpoint(&pins, net, pin, dm.t_io, false),
            PinRole::Comb | PinRole::Clock | PinRole::Reset => {}
        });
        Ok(g)
    }

    /// Añade un arco si el net no es constante.
    fn arc(&mut self, pins: &PinMap, net: NetId, to: Pin) -> Option<usize> {
        let from = pins.driver(self.netlist, self.drivers[net as usize]?)?;
        self.arcs.push(Arc { net, from, to });
        Some(self.arcs.len() - 1)
    }

    fn endpoint(&mut self, pins: &PinMap, net: NetId, to: Pin, delay: f64, reg: bool) {
        if let Some(arc) = self.arc(pins, net, to) {
            self.endpoints.push(Endpoint { arc, delay, reg });
        }
    }

    fn outputs(&self, cell: CombCell) -> &'a [NetId] {
        match cell {
            CombCell::Lut(i) => std::slice::from_ref(&self.netlist.luts[i].output),
            CombCell::BramRead { bram, port } => &self.netlist.brams[bram].read_ports[port].data,
        }
    }

    /// Llegadas desde los lanzamientos de registro y/o de entrada.
    fn arrivals(&self, delay: &[f64], regs: bool, inputs: bool) -> Arrivals {
        let mut time = vec![f64::NEG_INFINITY; self.drivers.len()];
        let mut pred = vec![NONE; self.drivers.len()];
        for l in self.launches.iter().filter(|l| if l.reg { regs } else { inputs }) {
            time[l.net as usize] = l.delay;
        }
        for node in &self.nodes {
            let mut best = (if node.stored && regs { 0.0 } else { f64::NEG_INFINITY }, NONE);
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

    /// Celda a la que pertenece un pin: `(tipo, índice, nombre)`.
    fn describe(&self, pin: Pin) -> (&'static str, usize, String) {
        let net_name = |n: NetId| self.netlist.net_names.get(n as usize).cloned().unwrap_or_else(|| format!("n{n}"));
        match pin {
            Pin::Lut(i) => ("LUT4", i, net_name(self.netlist.luts[i].output)),
            Pin::Dff(i) => ("DFF", i, net_name(self.netlist.dffs[i].q)),
            Pin::Bram { bram, .. } => ("BRAM", bram, self.netlist.brams[bram].name.clone()),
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

/// Calcula el camino crítico y la frecuencia máxima del diseño ya rutado.
pub fn analyze(netlist: &Netlist, device: &Device, pnr: &PnrResult) -> Result<TimingReport, String> {
    let dm = &device.delays;
    let g = TimingGraph::build(netlist, dm)?;
    let place = |pin: Pin| pnr.locate(pin).ok_or_else(|| "el emplazamiento no corresponde a esta netlist".to_string());
    let mut delay = Vec::with_capacity(g.arcs.len());
    for a in &g.arcs {
        let (from, to) = (place(a.from)?, place(a.to)?);
        let hops = if pnr.is_global(a.net) {
            None
        } else {
            let hops = pnr.hops(a.net, to.0, to.1);
            Some(hops.ok_or_else(|| format!("el net {} no está rutado hasta ({}, {})", a.net, to.0, to.1))?)
        };
        let paired = matches!((a.from, a.to), (Pin::Lut(_), Pin::Dff(_))) && from == to;
        delay.push(wire_delay(dm, hops, g.fanout[a.net as usize], paired));
    }

    // Dos pasadas separadas (registros / entradas) para conocer el tipo exacto de cada camino.
    let passes = [(true, g.arrivals(&delay, true, false)), (false, g.arrivals(&delay, false, true))];
    let mut ends: Vec<(f64, usize, bool)> = Vec::new();
    let mut reg2reg = f64::NEG_INFINITY;
    for (i, e) in g.endpoints.iter().enumerate() {
        let [r, p] = [&passes[0].1, &passes[1].1].map(|arr| g.endpoint_arrival(e, arr, &delay));
        if e.reg {
            reg2reg = reg2reg.max(r);
        }
        if r.max(p).is_finite() {
            ends.push((r.max(p), i, r >= p));
        }
    }
    ends.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));

    let has_state = g.launches.iter().any(|l| l.reg) || g.endpoints.iter().any(|e| e.reg);
    let mut report = TimingReport {
        critical_path_ns: 0.0,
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
        fmax_reg2reg_mhz: reg2reg.is_finite().then(|| 1000.0 / reg2reg),
        endpoints: ends.len(),
        worst_endpoints: Vec::new(),
    };
    let Some(&(critical, worst, from_reg)) = ends.first() else {
        return Ok(report);
    };
    for &(arrival_ns, i, from_reg) in ends.iter().take(WORST_ENDPOINTS) {
        let e = &g.endpoints[i];
        let (kind, _, name) = g.describe(g.arcs[e.arc].to);
        let path_kind = path_kind(from_reg, e.reg);
        report.worst_endpoints.push(EndpointTiming {
            kind,
            name,
            path_kind,
            arrival_ns,
            slack_ns: critical - arrival_ns,
        });
    }

    let end = &g.endpoints[worst];
    let arr = &passes[usize::from(!from_reg)].1;
    let mut chain = vec![end.arc];
    let mut launch = g.arcs[end.arc].net;
    while let Some(&a) = arr.pred.get(launch as usize).filter(|&&a| a != NONE) {
        chain.push(a as usize);
        launch = g.arcs[a as usize].net;
    }
    chain.reverse();

    let mut step = |pin: Pin, net: NetId, wire_ns: f64, arrival_ns: f64, logic_ns: f64| -> Result<(), String> {
        let (kind, cell, name) = g.describe(pin);
        let (x, y, slot) = place(pin)?;
        report.logic_ns += logic_ns;
        report.routing_ns += wire_ns;
        report.path.push(PathStep { kind, cell, name, x, y, slot, net, logic_ns, wire_ns, arrival_ns });
        Ok(())
    };
    let t0 = arr.time[launch as usize];
    step(g.arcs[chain[0]].from, launch, 0.0, t0, t0)?;
    for (i, &a) in chain.iter().enumerate() {
        let arc = &g.arcs[a];
        let at_pin = arr.time[arc.net as usize] + delay[a];
        match chain.get(i + 1).map(|&next| &g.arcs[next]) {
            // El paso se sitúa en el pin por el que el camino sale de la celda.
            Some(next) => {
                let t = arr.time[next.net as usize];
                step(next.from, next.net, delay[a], t, t - at_pin)?;
            }
            None => step(arc.to, arc.net, delay[a], critical, end.delay)?,
        }
    }
    report.lut_levels = chain[..chain.len() - 1].iter().filter(|&&a| matches!(g.arcs[a].to, Pin::Lut(_))).count();
    for &a in &chain {
        let to = place(g.arcs[a].to)?;
        report.segments.extend(pnr.path_to(g.arcs[a].net, to.0, to.1));
    }
    report.critical_path_ns = critical;
    report.fmax_mhz = Some(1000.0 / critical);
    report.path_kind = Some(path_kind(from_reg, end.reg));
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
            }
        }
    }

    /// Peor llegada (a registro, a salida) × (desde registro, desde entrada).
    fn brute_force(nl: &Netlist, r: &PnrResult, dm: DelayModel) -> [[f64; 2]; 2] {
        let mut worst = [[f64::NEG_INFINITY; 2]; 2];
        let mut ends = Vec::new();
        for_each_pin(nl, |n, pin, role| match (role, pin) {
            (PinRole::Setup, _) => ends.push((n, pin, dm.t_setup, 0)),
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
