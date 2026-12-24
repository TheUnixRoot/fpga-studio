//! Comprobación estática de cruces de dominio de reloj (CDC).
//!
//! Dos elementos están en el mismo dominio si su reloj procede de la misma fuente, aunque sea por flancos
//! contrarios. Un dato que cruza de dominio puede llegar en pleno flanco del destino: el único cruce que se da por
//! bueno es el sincronizador clásico, un DFF que toma directamente la salida de un registro y alimenta solo a otro
//! DFF de su mismo dominio.

use crate::netlist::{CombCell, Driver, NetId, Netlist};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Dominios que se distinguen; un diseño con más (cada bit de un contador usado como reloj) agrupa el resto.
const MAX_DOMAINS: usize = 64;
/// Cruces que se detallan.
pub const MAX_CROSSINGS: usize = 32;

/// Dato que pasa de un dominio a otro sin sincronizador.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Crossing {
    pub from_clock: String,
    pub to_clock: String,
    /// Registro o memoria de origen, sin índice de bit.
    pub from: String,
    /// Registro, memoria o DSP que captura el dato, sin índice de bit.
    pub to: String,
    /// Bits de destino afectados.
    pub bits: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CdcReport {
    /// Nombre del net que origina cada dominio.
    pub clocks: Vec<String>,
    /// Cruces sin sincronizar, los [`MAX_CROSSINGS`] primeros.
    pub crossings: Vec<Crossing>,
    /// Total de cruces sin sincronizar.
    pub unsafe_crossings: usize,
    /// Bits que cruzan con un sincronizador de dos DFF.
    pub synchronized: usize,
}

/// Net del que procede un reloj siguiendo buffers e inversores.
fn clock_source(nl: &Netlist, drivers: &[Option<Driver>], mut net: NetId) -> NetId {
    for _ in 0..nl.luts.len() {
        match drivers[net as usize] {
            Some(Driver::Lut(l)) if !nl.luts[l].latch => match nl.luts[l].single_input() {
                Some(n) => net = n,
                None => break,
            },
            _ => break,
        }
    }
    net
}

struct Domains<'a> {
    nl: &'a Netlist,
    drivers: &'a [Option<Driver>],
    index: HashMap<NetId, u8>,
    clocks: Vec<NetId>,
}

impl Domains<'_> {
    fn of(&mut self, clk: NetId) -> u8 {
        let source = clock_source(self.nl, self.drivers, clk);
        if let Some(&d) = self.index.get(&source) {
            return d;
        }
        let d = self.clocks.len().min(MAX_DOMAINS - 1) as u8;
        if self.clocks.len() < MAX_DOMAINS {
            self.clocks.push(source);
        }
        self.index.insert(source, d);
        d
    }
}

/// `cuenta[3]` → `cuenta`
fn base(name: &str) -> &str {
    name.strip_suffix(']').and_then(|n| n.rsplit_once('[')).map_or(name, |(b, _)| b)
}

/// Lista los cruces de dominio. `drivers` es el resultado de [`Netlist::drivers`].
pub(super) fn analyze(nl: &Netlist, drivers: &[Option<Driver>]) -> CdcReport {
    let mut dom = Domains { nl, drivers, index: HashMap::new(), clocks: Vec::new() };
    let dff_domain: Vec<u8> = nl.dffs.iter().map(|d| dom.of(d.clk)).collect();
    let dsp_domain: Vec<Option<u8>> = nl.dsps.iter().map(|d| d.clk.map(|c| dom.of(c))).collect();
    let write_domain: Vec<Option<u8>> = nl.brams.iter().map(|b| b.write_port.as_ref().map(|w| dom.of(w.clk))).collect();
    let read_domain: Vec<Vec<Option<u8>>> =
        nl.brams.iter().map(|b| b.read_ports.iter().map(|r| r.clk.map(|c| dom.of(c))).collect()).collect();
    let name = |n: NetId| nl.net_names.get(n as usize).cloned().unwrap_or_else(|| format!("n{n}"));
    let mut report = CdcReport { clocks: dom.clocks.iter().map(|&c| name(c)).collect(), ..Default::default() };
    if dom.clocks.len() < 2 {
        return report;
    }
    let Ok(order) = nl.topo_order() else { return report };

    // Dominios que alcanzan cada net por lógica combinacional, y un net de origen por dominio.
    let mut reach = vec![0u64; drivers.len()];
    let mut origin: Vec<BTreeMap<u8, NetId>> = vec![BTreeMap::new(); drivers.len()];
    let mut launch = |net: NetId, d: u8| {
        reach[net as usize] = 1 << d;
        origin[net as usize].insert(d, net);
    };
    nl.dffs.iter().zip(&dff_domain).for_each(|(f, &d)| launch(f.q, d));
    for (m, d) in nl.dsps.iter().zip(&dsp_domain) {
        d.iter().for_each(|&d| m.p.iter().for_each(|&n| launch(n, d)));
    }
    for (b, ports) in nl.brams.iter().zip(&read_domain) {
        for (r, d) in b.read_ports.iter().zip(ports) {
            d.iter().for_each(|&d| r.data.iter().for_each(|&n| launch(n, d)));
        }
    }
    for cell in order {
        let mut from: BTreeMap<u8, NetId> = BTreeMap::new();
        for n in nl.comb_inputs(cell) {
            origin[n as usize].iter().for_each(|(&d, &o)| {
                from.entry(d).or_insert(o);
            });
        }
        if let CombCell::BramRead { bram, port } = cell {
            // El contenido cambia con el reloj de escritura.
            if let (Some(d), Some(&n)) = (write_domain[bram], nl.brams[bram].read_ports[port].data.first()) {
                from.entry(d).or_insert(n);
            }
        }
        let mask = from.keys().fold(0u64, |m, &d| m | 1 << d);
        for &out in nl.comb_outputs(cell) {
            reach[out as usize] = mask;
            origin[out as usize].clone_from(&from);
        }
    }

    // Sumideros de cada net: cuántos y, si son `D` de un DFF, cuál.
    let mut sinks = vec![0u32; drivers.len()];
    nl.for_each_sink(|n| sinks[n as usize] += 1);
    let mut next: HashMap<NetId, usize> = HashMap::new();
    nl.dffs.iter().enumerate().for_each(|(i, d)| {
        next.insert(d.d, i);
    });
    let launched_by_register = |n: NetId| match drivers[n as usize] {
        Some(Driver::Dff(_)) => true,
        Some(Driver::Dsp { dsp, .. }) => nl.dsps[dsp].clk.is_some(),
        Some(Driver::Bram { bram, port, .. }) => nl.brams[bram].read_ports[port].clk.is_some(),
        _ => false,
    };
    let is_synchronizer = |i: usize| {
        let (f, d) = (&nl.dffs[i], dff_domain[i]);
        let second = next.get(&f.q).is_some_and(|&j| j != i && dff_domain[j] == d);
        launched_by_register(f.d) && sinks[f.q as usize] == 1 && second
    };

    let mut found: BTreeMap<(u8, u8, String, String), usize> = BTreeMap::new();
    let mut capture = |net: NetId, to: u8, dff: Option<usize>, dest: &str| {
        let foreign = reach[net as usize] & !(1 << to);
        if foreign == 0 {
            return;
        }
        if dff.is_some_and(is_synchronizer) {
            report.synchronized += 1;
            return;
        }
        for (&d, &o) in origin[net as usize].iter().filter(|(&d, _)| d != to) {
            *found.entry((d, to, base(&name(o)).to_string(), dest.to_string())).or_default() += 1;
        }
    };
    for (i, f) in nl.dffs.iter().enumerate() {
        capture(f.d, dff_domain[i], Some(i), base(&name(f.q)));
    }
    for (m, d) in nl.dsps.iter().zip(&dsp_domain) {
        d.iter().for_each(|&d| m.a.iter().chain(&m.b).for_each(|&n| capture(n, d, None, &m.name)));
    }
    for (i, b) in nl.brams.iter().enumerate() {
        let memory = nl.memories.get(b.memory).map_or(b.name.as_str(), |m| &m.name);
        for (r, d) in b.read_ports.iter().zip(&read_domain[i]) {
            d.iter().for_each(|&d| r.addr.iter().for_each(|&n| capture(n, d, None, memory)));
        }
        if let (Some(w), Some(d)) = (&b.write_port, write_domain[i]) {
            w.addr.iter().chain(&w.data).chain([&w.en]).for_each(|&n| capture(n, d, None, memory));
        }
    }
    report.unsafe_crossings = found.len();
    report.crossings = found
        .into_iter()
        .take(MAX_CROSSINGS)
        .map(|((f, t, from, to), bits)| Crossing {
            from_clock: report.clocks[f as usize].clone(),
            to_clock: report.clocks[t as usize].clone(),
            from,
            to,
            bits,
        })
        .collect();
    report
}
