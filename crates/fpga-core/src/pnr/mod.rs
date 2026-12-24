//! Empaquetado, emplazamiento (*simulated annealing* guiado por tiempos) y rutado (PathFinder).
//!
//! Todo el proceso es determinista: semilla fija, presupuesto de movimientos (no de reloj) y ninguna
//! iteración sobre tablas hash.

mod pack;
mod place;
mod route;
#[cfg(test)]
pub(crate) mod testgen;
#[cfg(test)]
mod tests;

use crate::device::{devices, Device, BRAM_ROWS};
use crate::error::{Diagnostic, Loc, Stage};
use crate::netlist::{Driver, Dsp, NetId, Netlist, PortDir, NET1};
use crate::sta::TimingGraph;
use serde::Serialize;
use std::fmt;

/// Tramo entre dos *tiles* vecinos, orientado del origen hacia los sumideros.
pub type Segment = ((u16, u16), (u16, u16));

/// Uso de un tipo de recurso.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceUsage {
    /// `LUT4`, `DFF`, `BRAM`, `IO` o `DSP`.
    pub kind: &'static str,
    pub used: usize,
    pub available: usize,
    pub percent: f64,
    pub overflow: bool,
}

/// Ocupación del chip, siempre en el orden `LUT4`, `DFF`, `BRAM`, `IO`, `DSP`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Utilization {
    pub device: String,
    pub resources: Vec<ResourceUsage>,
    /// Bloques DSP. Van aparte porque nunca desbordan: los productos que no caben se hacen con LUT4.
    pub dsp: ResourceUsage,
}

/// El diseño necesita más recursos de los que tiene el chip.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResourceOverflow {
    /// Nombre visible del chip.
    pub device: String,
    /// Todos los recursos, también los que sí caben.
    pub resources: Vec<ResourceUsage>,
    /// Chip más pequeño del catálogo en el que cabe.
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum PnrError {
    Overflow(ResourceOverflow),
    /// Quedan canales con más nets que pistas tras agotar las iteraciones.
    Unroutable {
        device: String,
        congested_channels: usize,
        max_usage: u32,
        capacity: u32,
        iterations: u32,
    },
    /// Las cadenas de acarreo no caben en las columnas de CLB del chip; ver [`carry_fits`].
    CarryColumns {
        device: String,
    },
    /// La netlist incumple los invariantes de [`Netlist`].
    InvalidNetlist(String),
}

impl fmt::Display for ResourceOverflow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let over: Vec<String> = self
            .resources
            .iter()
            .filter(|r| r.overflow)
            .map(|r| {
                let name = if r.kind == "IO" { "E/S" } else { r.kind };
                format!("{name} {}/{} ({:.0} %)", r.used, r.available, r.percent.max(101.0))
            })
            .collect();
        write!(f, "El diseño no cabe en {}: {}. ", self.device, over.join(", "))?;
        match &self.suggestion {
            Some(s) => write!(f, "Prueba con el chip {s}"),
            None => write!(f, "Tampoco cabe en ningún otro chip disponible: reduce el diseño"),
        }
    }
}

impl fmt::Display for PnrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PnrError::Overflow(o) => o.fmt(f),
            PnrError::Unroutable { device, congested_channels, max_usage, capacity, iterations } => write!(
                f,
                "No se ha podido rutar el diseño en {device}: tras {iterations} iteraciones quedan \
                 {congested_channels} canales saturados (hasta {max_usage} nets en {capacity} pistas). \
                 Prueba con un chip mayor o reduce las conexiones del diseño"
            ),
            PnrError::CarryColumns { device } => {
                write!(
                    f,
                    "Las cadenas de acarreo no caben en las columnas de {device}: desactívalas o usa un chip mayor"
                )
            }
            PnrError::InvalidNetlist(m) => write!(f, "La netlist no es válida: {m}"),
        }
    }
}

impl std::error::Error for PnrError {}

impl PnrError {
    pub fn to_diagnostic(&self) -> Diagnostic {
        let code = match self {
            PnrError::Overflow(_) => "RESOURCE_OVERFLOW",
            PnrError::Unroutable { .. } => "UNROUTABLE",
            PnrError::CarryColumns { .. } => "CARRY_COLUMNS",
            PnrError::InvalidNetlist(_) => "INVALID_NETLIST",
        };
        Diagnostic::error(Stage::Pnr, code, self.to_string(), Loc::default())
    }
}

/// Posición de una LUT4 o un DFF: *tile* CLB y slot 0..=3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BelLoc {
    pub x: u16,
    pub y: u16,
    pub slot: u8,
}

/// Bloque BRAM en `device.bram_sites[site]`; `(x, y)` es su *tile* superior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BramLoc {
    pub site: usize,
    pub x: u16,
    pub y: u16,
}

/// Bloque DSP en `device.dsp_sites[site]`; `(x, y)` es su *tile* superior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DspLoc {
    pub site: usize,
    pub x: u16,
    pub y: u16,
}

/// Pad asignado a un bit de puerto del top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct IoLoc {
    /// Índice en `Netlist::ports`.
    pub port: usize,
    pub bit: usize,
    pub net: NetId,
    /// Índice en `Device::pads`.
    pub pad: usize,
    pub x: u16,
    pub y: u16,
    pub slot: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RouteSink {
    pub x: u16,
    pub y: u16,
    /// Segmentos entre el origen y este *tile* siguiendo el árbol.
    pub hops: u32,
}

/// Árbol de rutado de un net.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Route {
    pub net: NetId,
    pub source: (u16, u16),
    /// Cada *tile* del árbol salvo el origen es destino de exactamente un segmento, que aparece
    /// después del segmento que lo alimenta. Vacío si el net no sale de su *tile*.
    pub segments: Vec<Segment>,
    /// *Tiles* de destino distintos.
    pub sinks: Vec<RouteSink>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Congestion {
    /// `horizontal[y][x]`: nets que cruzan entre `(x, y)` y `(x + 1, y)`.
    pub horizontal: Vec<Vec<u16>>,
    /// `vertical[y][x]`: nets que cruzan entre `(x, y)` y `(x, y + 1)`.
    pub vertical: Vec<Vec<u16>>,
    /// Pistas por canal.
    pub capacity: u16,
    pub max_percent: f64,
    pub avg_percent: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PnrResult {
    /// `Device::id`.
    pub device: String,
    /// Paralelo a `Netlist::luts`.
    pub luts: Vec<BelLoc>,
    /// Paralelo a `Netlist::dffs`.
    pub dffs: Vec<BelLoc>,
    /// Paralelo a `Netlist::brams`.
    pub brams: Vec<BramLoc>,
    /// Paralelo a `Netlist::dsps`.
    pub dsps: Vec<DspLoc>,
    /// Un elemento por bit de puerto, en orden de puerto y bit.
    pub ios: Vec<IoLoc>,
    /// Un árbol por net con carga que usa el tejido general, en orden creciente de net.
    pub routes: Vec<Route>,
    /// Nets servidos por la red dedicada (constantes y relojes), en orden creciente.
    pub global_nets: Vec<NetId>,
    pub congestion: Congestion,
    /// Segmentos ocupados en total.
    pub wirelength: usize,
    /// Semiperímetro total antes y después del *annealing*. En diseños pequeños puede crecer: el coste
    /// también pondera los caminos críticos y a veces cambia cable por frecuencia.
    pub hpwl_initial: u64,
    pub hpwl_final: u64,
    pub route_iterations: u32,
    pub utilization: Utilization,
}

impl PnrResult {
    pub fn is_global(&self, net: NetId) -> bool {
        self.global_nets.binary_search(&net).is_ok()
    }

    pub fn route(&self, net: NetId) -> Option<&Route> {
        self.routes.binary_search_by_key(&net, |r| r.net).ok().and_then(|i| self.routes.get(i))
    }

    /// Saltos rutados desde el controlador de `net` hasta el *tile* sumidero `(x, y)`.
    pub fn hops(&self, net: NetId, x: u16, y: u16) -> Option<u32> {
        self.route(net)?.sinks.iter().find(|s| (s.x, s.y) == (x, y)).map(|s| s.hops)
    }

    /// Segmentos de `net` entre su origen y el *tile* `(x, y)`, en orden de recorrido.
    pub fn path_to(&self, net: NetId, x: u16, y: u16) -> Vec<Segment> {
        let mut path = Vec::new();
        if let Some(r) = self.route(net) {
            let mut at = (x, y);
            for s in r.segments.iter().rev() {
                if s.1 == at {
                    path.push(*s);
                    at = s.0;
                }
            }
            path.reverse();
        }
        path
    }

    /// *Tile* y slot en los que ha quedado un pin.
    pub(crate) fn locate(&self, pin: Pin) -> Option<(u16, u16, u8)> {
        match pin {
            Pin::Lut(i) => self.luts.get(i).map(|l| (l.x, l.y, l.slot)),
            Pin::Dff(i) => self.dffs.get(i).map(|l| (l.x, l.y, l.slot)),
            Pin::Bram { bram, row } => self.brams.get(bram).map(|l| (l.x, l.y + u16::from(row), 0)),
            Pin::Dsp { dsp, row } => self.dsps.get(dsp).map(|l| (l.x, l.y + u16::from(row), 0)),
            Pin::Carry { lut, .. } => self.luts.get(lut).map(|l| (l.x, l.y, l.slot)),
            Pin::Io(i) => self.ios.get(i).map(|l| (l.x, l.y, l.slot)),
        }
    }
}

/// Punto de conexión física de una celda.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pin {
    Lut(usize),
    Dff(usize),
    /// Los pines de una BRAM se reparten entre sus cuatro filas.
    Bram {
        bram: usize,
        row: u8,
    },
    /// Los pines de un DSP se reparten entre sus cuatro filas.
    Dsp {
        dsp: usize,
        row: u8,
    },
    /// Multiplexor de acarreo del slot de la LUT `lut`.
    Carry {
        chain: usize,
        lut: usize,
    },
    /// Índice en [`PnrResult::ios`].
    Io(usize),
}

impl Pin {
    pub fn bram_addr(bram: usize, bit: usize) -> Pin {
        Pin::Bram { bram, row: (bit % BRAM_ROWS as usize) as u8 }
    }
    /// Bit `bit` de `a` seguido de `b`.
    pub fn dsp_factor(d: &Dsp, dsp: usize, bit: usize) -> Pin {
        let bit = bit.checked_sub(d.a.len()).unwrap_or(bit);
        Pin::Dsp { dsp, row: (bit * BRAM_ROWS as usize / 18).min(BRAM_ROWS as usize - 1) as u8 }
    }
    fn dsp_product(dsp: usize, bit: usize) -> Pin {
        Pin::Dsp { dsp, row: (bit * BRAM_ROWS as usize / 36).min(BRAM_ROWS as usize - 1) as u8 }
    }
    fn bram_data(bram: usize, bit: usize, width: usize) -> Pin {
        let rows = BRAM_ROWS as usize;
        Pin::Bram { bram, row: (bit * rows / width.max(rows)).min(rows - 1) as u8 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinRole {
    /// Entrada de LUT o dirección de lectura asíncrona.
    Comb,
    /// Entrada muestreada por el reloj que se indica.
    Setup(NetId),
    Output,
    Clock,
    Reset,
}

/// Recorre todos los pines sumidero del tejido general (sin las conexiones fijas de las cadenas de acarreo;
/// también los conectados a constantes) en orden determinista.
pub(crate) fn for_each_pin(netlist: &Netlist, mut f: impl FnMut(NetId, Pin, PinRole)) {
    for (i, l) in netlist.luts.iter().enumerate() {
        l.used_inputs().for_each(|n| f(n, Pin::Lut(i), PinRole::Comb));
    }
    for (i, d) in netlist.dffs.iter().enumerate() {
        f(d.d, Pin::Dff(i), PinRole::Setup(d.clk));
        f(d.clk, Pin::Dff(i), PinRole::Clock);
        if let Some(r) = d.rst {
            f(r, Pin::Dff(i), PinRole::Reset);
        }
    }
    for (i, b) in netlist.brams.iter().enumerate() {
        let clock_pin = Pin::Bram { bram: i, row: 0 };
        for r in &b.read_ports {
            let role = r.clk.map_or(PinRole::Comb, PinRole::Setup);
            r.addr.iter().enumerate().for_each(|(k, &n)| f(n, Pin::bram_addr(i, k), role));
            if let Some(c) = r.clk {
                f(c, clock_pin, PinRole::Clock);
            }
        }
        if let Some(w) = &b.write_port {
            let role = PinRole::Setup(w.clk);
            f(w.clk, clock_pin, PinRole::Clock);
            f(w.en, clock_pin, role);
            w.addr.iter().enumerate().for_each(|(k, &n)| f(n, Pin::bram_addr(i, k), role));
            let width = w.data.len();
            w.data.iter().enumerate().for_each(|(k, &n)| f(n, Pin::bram_data(i, k, width), role));
        }
    }
    for (i, d) in netlist.dsps.iter().enumerate() {
        let role = d.clk.map_or(PinRole::Comb, PinRole::Setup);
        d.a.iter().chain(&d.b).enumerate().for_each(|(k, &n)| f(n, Pin::dsp_factor(d, i, k), role));
        let control = Pin::Dsp { dsp: i, row: 0 };
        d.clk.iter().for_each(|&n| f(n, control, PinRole::Clock));
        d.rst.iter().for_each(|&n| f(n, control, PinRole::Reset));
    }
    for (chain, c) in netlist.carries.iter().enumerate() {
        for (k, b) in c.bits.iter().enumerate() {
            let pin = Pin::Carry { chain, lut: b.lut };
            f(b.di, pin, PinRole::Comb);
            if k == 0 {
                f(c.ci, pin, PinRole::Comb);
            }
        }
    }
    let mut io = 0;
    for p in &netlist.ports {
        if p.dir == PortDir::Output {
            p.nets.iter().enumerate().for_each(|(k, &n)| f(n, Pin::Io(io + k), PinRole::Output));
        }
        io += p.nets.len();
    }
}

/// Traduce controladores de net a pines físicos.
pub(crate) struct PinMap {
    /// Índice de E/S del bit 0 de cada puerto.
    io_base: Vec<usize>,
}

impl PinMap {
    pub fn new(netlist: &Netlist) -> Self {
        let mut next = 0;
        let io_base = netlist
            .ports
            .iter()
            .map(|p| {
                next += p.nets.len();
                next - p.nets.len()
            })
            .collect();
        PinMap { io_base }
    }
    /// `None` para las constantes.
    pub fn driver(&self, netlist: &Netlist, d: Driver) -> Option<Pin> {
        Some(match d {
            Driver::Const => return None,
            Driver::Input { port, bit } => Pin::Io(self.io_base[port] + bit),
            Driver::Lut(i) => Pin::Lut(i),
            Driver::Dff(i) => Pin::Dff(i),
            Driver::Bram { bram, port, bit } => {
                Pin::bram_data(bram, bit, netlist.brams[bram].read_ports[port].data.len())
            }
            Driver::Dsp { dsp, bit } => Pin::dsp_product(dsp, bit),
            Driver::CarrySum { chain, bit } | Driver::CarryOut { chain, bit } => {
                Pin::Carry { chain, lut: netlist.carries[chain].bits[bit].lut }
            }
        })
    }
}

/// Nets del tejido general con todos sus pines físicos; el primero de cada uno es el controlador.
struct PhysNets {
    /// En orden creciente de net.
    nets: Vec<(NetId, Vec<Pin>)>,
    global: Vec<NetId>,
}

impl PhysNets {
    fn build(netlist: &Netlist, drivers: &[Option<Driver>]) -> Self {
        let mut sinks: Vec<Vec<Pin>> = vec![Vec::new(); drivers.len()];
        let mut clocks = vec![0usize; drivers.len()];
        for_each_pin(netlist, |net, pin, role| {
            sinks[net as usize].push(pin);
            clocks[net as usize] += usize::from(role == PinRole::Clock);
        });
        let pins = PinMap::new(netlist);
        let mut out = PhysNets { nets: Vec::new(), global: Vec::new() };
        for (net, (mut sinks, clocks)) in (0..).zip(sinks.into_iter().zip(clocks)) {
            if sinks.is_empty() {
                continue;
            }
            // Un net que alimenta sobre todo pines de reloj usa la red dedicada, igual que las constantes.
            if net <= NET1 || clocks * 2 >= sinks.len() {
                out.global.push(net);
            } else if let Some(d) = drivers[net as usize].and_then(|d| pins.driver(netlist, d)) {
                sinks.insert(0, d);
                out.nets.push((net, sinks));
            }
        }
        out
    }
}

/// Recursos que ocupa la netlist en `device`, quepa o no.
pub fn utilization(netlist: &Netlist, device: &Device) -> Utilization {
    let entry = |kind, used: usize, available: usize| ResourceUsage {
        kind,
        used,
        available,
        percent: 100.0 * used as f64 / available.max(1) as f64,
        overflow: used > available,
    };
    Utilization {
        device: device.name.to_string(),
        resources: vec![
            entry("LUT4", netlist.luts.len(), device.lut4),
            entry("DFF", netlist.dffs.len(), device.dff),
            entry("BRAM", netlist.brams.len(), device.bram),
            entry("IO", netlist.io_count(), device.io),
        ],
        dsp: entry("DSP", netlist.dsps.len(), device.dsp),
    }
}

/// Comprueba que la netlist cabe en `device`.
pub fn check_capacity(netlist: &Netlist, device: &Device) -> Result<Utilization, ResourceOverflow> {
    let fits = |u: &Utilization| u.resources.iter().all(|r| !r.overflow);
    let u = utilization(netlist, device);
    if fits(&u) {
        return Ok(u);
    }
    let suggestion = devices().iter().find(|d| fits(&utilization(netlist, d))).map(|d| d.name.to_string());
    Err(ResourceOverflow { device: u.device, resources: u.resources, suggestion })
}

/// ¿Caben las cadenas de acarreo en las columnas de CLB? Puede fallar aunque haya LUT4 de sobra.
pub fn carry_fits(netlist: &Netlist, device: &Device) -> bool {
    place::stack_chains(netlist, device).is_some()
}

/// Empaqueta, emplaza y ruta la netlist en `device`.
pub fn place_and_route(netlist: &Netlist, device: &Device) -> Result<PnrResult, PnrError> {
    let utilization = check_capacity(netlist, device).map_err(PnrError::Overflow)?;
    let drivers = netlist.drivers().map_err(PnrError::InvalidNetlist)?;
    let graph = TimingGraph::build(netlist, &device.delays).map_err(PnrError::InvalidNetlist)?;
    let phys = PhysNets::build(netlist, &drivers);

    let packed = pack::pack(netlist, &drivers, device.lut4);
    let Some(stack) = place::stack_chains(netlist, device) else {
        return Err(PnrError::CarryColumns { device: device.name.to_string() });
    };
    let placement = place::place(netlist, device, &packed, &phys, &graph, &stack);
    let mut result = PnrResult {
        device: device.id.to_string(),
        luts: placement.luts,
        dffs: placement.dffs,
        brams: placement.brams,
        dsps: placement.dsps,
        ios: placement.ios,
        routes: Vec::new(),
        global_nets: phys.global,
        congestion: Congestion {
            horizontal: Vec::new(),
            vertical: Vec::new(),
            capacity: device.channel_capacity,
            max_percent: 0.0,
            avg_percent: 0.0,
        },
        wirelength: 0,
        hpwl_initial: placement.hpwl_initial,
        hpwl_final: placement.hpwl_final,
        route_iterations: 0,
        utilization,
    };

    let tile = |p: Pin| result.locate(p).map(|(x, y, _)| (x, y));
    let mut requests: Vec<route::Request> = phys
        .nets
        .iter()
        .filter_map(|(net, pins)| {
            let mut tiles = pins.iter().filter_map(|&p| tile(p));
            let source = tiles.next()?;
            let mut sinks: Vec<_> = tiles.map(|t| (t, 0.0)).collect();
            sinks.sort_unstable_by_key(|s| s.0);
            sinks.dedup_by_key(|s| s.0);
            Some(route::Request { net: *net, source, sinks })
        })
        .collect();
    for (arc, &crit) in graph.arcs.iter().zip(&placement.criticality) {
        let request = requests.binary_search_by_key(&arc.net, |r| r.net).ok().and_then(|i| requests.get_mut(i));
        if let (Some(r), Some(to)) = (request, tile(arc.to)) {
            if let Ok(i) = r.sinks.binary_search_by_key(&to, |s| s.0) {
                r.sinks[i].1 = r.sinks[i].1.max(crit);
            }
        }
    }
    let routed = route::route(device, &requests)?;
    result.routes = routed.routes;
    result.congestion = routed.congestion;
    result.wirelength = result.routes.iter().map(|r| r.segments.len()).sum();
    result.route_iterations = routed.iterations;
    Ok(result)
}
