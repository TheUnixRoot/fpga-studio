//! Simulador a nivel de celda: evalúa bit a bit las tablas de verdad de la netlist física.

use super::order::{DirtySet, Plan};
use super::{memory_image, Clocked, SimError, Simulator, MAX_EVENT_ROUNDS, MAX_REPORTED, SETTLE_BUDGET};
use crate::bits::Bits;
use crate::design::limits::MAX_MEM_DEPTH;
use crate::netlist::{CombCell, Driver, Dsp, NetId, Netlist, PortDir, NET0, NET1};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Nets admitidos (cota de memoria; el chip más grande usa unos pocos miles).
const MAX_NETS: u32 = 1 << 22;
const LUT: u32 = u32::MAX;
/// Tablas de los multiplexores de acarreo con entradas `(p, di, ci)` y `(p, ci)`.
const CARRY_OUT: u16 = 0xE4E4;
const CARRY_SUM: u16 = 0x6666;

/// Marca provisional de los productos mientras se cuentan las lecturas.
const PRODUCT: u32 = 1 << 31;

/// Celda combinacional en su posición de evaluación.
#[derive(Debug, Clone, Copy)]
struct Cell {
    inputs: [NetId; 4],
    output: NetId,
    /// `LUT`, índice en `Compiled::async_reads` o, a continuación de ellas, en `Compiled::products`.
    read: u32,
    truth_table: u16,
}

#[derive(Debug, Clone)]
struct ReadPort {
    bram: usize,
    addr: Vec<NetId>,
    data: Vec<NetId>,
}

#[derive(Debug, Clone)]
struct WritePort {
    bram: usize,
    en: NetId,
    addr: Vec<NetId>,
    data: Vec<NetId>,
}

#[derive(Debug, Clone)]
struct Product {
    /// Índice en `Netlist::dsps`.
    dsp: usize,
    p: Vec<NetId>,
    /// `NET0` si no tiene reset.
    rst: NetId,
}

#[derive(Debug, Clone, Copy)]
struct Ff {
    d: NetId,
    q: NetId,
    /// `NET0` si no tiene reset.
    rst: NetId,
}

/// Elementos que comparten reloj.
#[derive(Debug, Clone, Default)]
struct ClockDomain {
    ffs: Vec<Ff>,
    reads: Vec<ReadPort>,
    writes: Vec<WritePort>,
    products: Vec<Product>,
}

/// Todo lo inmutable tras la construcción; se comparte entre clones.
#[derive(Debug)]
struct Compiled {
    netlist: Arc<Netlist>,
    cells: Vec<Cell>,
    plan: Plan,
    /// Lectores combinacionales de cada net (posiciones de celda) en formato CSR.
    fanout_start: Vec<u32>,
    fanout: Vec<u32>,
    clocks: Vec<(NetId, ClockDomain)>,
    /// Por cada net de reset: biestables `(q, rst_val)`.
    resets: Vec<(NetId, Vec<(NetId, bool)>)>,
    async_reads: Vec<ReadPort>,
    /// DSP sin registro de salida.
    products: Vec<Product>,
    /// Celdas de lectura asíncrona de cada bloque.
    readers: Vec<Vec<u32>>,
    is_input: Vec<bool>,
    inputs: HashMap<String, usize>,
    outputs: HashMap<String, usize>,
    signals: HashMap<String, usize>,
    clock_ports: Vec<String>,
    clock_inputs: Vec<NetId>,
}

/// Valores de los nets con la marca del último ciclo en que cambiaron.
#[derive(Debug, Clone)]
struct Nets {
    value: Vec<bool>,
    changed: Vec<u64>,
    epoch: u64,
}

impl Nets {
    fn set(&mut self, c: &Compiled, dirty: &mut DirtySet, net: NetId, v: bool) {
        let n = net as usize;
        if self.value[n] != v {
            self.value[n] = v;
            self.changed[n] = self.epoch;
            let range = c.fanout_start[n] as usize..c.fanout_start[n + 1] as usize;
            for &f in &c.fanout[range] {
                dirty.insert(f as usize);
            }
        }
    }
    fn get(&self, net: NetId) -> bool {
        self.value.get(net as usize).copied().unwrap_or(false)
    }
    /// Salida del DSP `d` con los factores actuales.
    fn product(&self, d: &Dsp) -> u64 {
        d.multiply(self.word(&d.a).into(), self.word(&d.b).into())
    }
    /// Entero formado por `nets`, LSB primero (como mucho 32 bits, garantizado por `compile`).
    fn word(&self, nets: &[NetId]) -> u32 {
        nets.iter().enumerate().fold(0, |w, (i, &n)| w | (self.value[n as usize] as u32) << i)
    }
}

/// Actividad por celda desde el comienzo del último `step()` (para el mapa de calor del chip).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Activity {
    pub luts: Vec<bool>,
    pub dffs: Vec<bool>,
    /// Cambió algún dato leído o el contenido del bloque.
    pub brams: Vec<bool>,
}

/// Simulador dirigido por eventos de una [`Netlist`]. Clonarlo solo copia el estado.
#[derive(Debug, Clone)]
pub struct GateSim {
    c: Arc<Compiled>,
    nets: Nets,
    dirty: DirtySet,
    /// Contenido actual de cada bloque BRAM y su imagen de configuración.
    mem: Vec<Vec<u32>>,
    image: Vec<Vec<u32>>,
    mem_changed: Vec<u64>,
    prev_clock: Vec<bool>,
    prev_reset: Vec<bool>,
    updates: Vec<(NetId, bool)>,
    mem_updates: Vec<(usize, usize, u32)>,
    cycle: u64,
}

impl GateSim {
    /// Valida la netlist y la deja en el estado de encendido con todas las entradas a 0.
    /// `clock_ports = None` detecta los relojes con [`netlist_clock_ports`]. Se admite un bit de un puerto: `clk[0]`.
    pub fn new(netlist: Arc<Netlist>, clock_ports: Option<&[String]>) -> Result<GateSim, SimError> {
        let c = compile(netlist, clock_ports)?;
        let image: Vec<Vec<u32>> = c
            .netlist
            .brams
            .iter()
            .map(|b| {
                let mask = super::word_mask(b.width) as u32;
                let mut words: Vec<u32> = b.init_data.iter().map(|w| w & mask).collect();
                words.resize(b.depth as usize, 0);
                words
            })
            .collect();
        let n = c.is_input.len();
        let mut value = vec![false; n];
        value[NET1 as usize] = true;
        let mut sim = GateSim {
            nets: Nets { value, changed: vec![0; n], epoch: 1 },
            dirty: DirtySet::new(c.cells.len()),
            mem: image.clone(),
            mem_changed: vec![0; image.len()],
            image,
            prev_clock: vec![false; c.clocks.len()],
            prev_reset: vec![false; c.resets.len()],
            updates: Vec::new(),
            mem_updates: Vec::new(),
            cycle: 0,
            c: Arc::new(c),
        };
        sim.power_on()?;
        Ok(sim)
    }

    pub fn netlist(&self) -> &Arc<Netlist> {
        &self.c.netlist
    }
    /// Puertos que conmuta `step()`.
    pub fn clock_ports(&self) -> &[String] {
        &self.c.clock_ports
    }
    /// Valor de un net (`false` si no existe).
    pub fn net(&self, net: NetId) -> bool {
        self.nets.get(net)
    }
    /// Valor de `netlist.signals[index]`.
    pub fn signal(&self, index: usize) -> Option<Bits> {
        let s = self.c.netlist.signals.get(index)?;
        let bits: Vec<bool> = s.bits.iter().map(|p| self.nets.get(p.net) ^ p.inverted).collect();
        Some(Bits::from_bits_lsb(&bits))
    }
    /// Índice en `netlist.signals` de la señal llamada `name`.
    pub fn signal_index(&self, name: &str) -> Option<usize> {
        self.c.signals.get(name).copied()
    }
    /// Fija un net de entrada del top. `false` si el net no lo controla un puerto de entrada.
    pub fn set_input_net(&mut self, net: NetId, value: bool) -> bool {
        let ok = self.c.is_input.get(net as usize).copied().unwrap_or(false);
        if ok {
            self.nets.set(&self.c, &mut self.dirty, net, value);
        }
        ok
    }
    /// Fija un único bit de un puerto de entrada. `false` si no existe.
    pub fn set_input_bit(&mut self, port: &str, bit: usize, value: bool) -> bool {
        let net = self.c.inputs.get(port).and_then(|&p| self.c.netlist.ports[p].nets.get(bit)).copied();
        net.is_some_and(|n| self.set_input_net(n, value))
    }
    /// Celdas cuya salida ha cambiado desde el comienzo del último `step()`.
    pub fn activity(&self) -> Activity {
        let hot = |n: &NetId| self.nets.changed[*n as usize] == self.nets.epoch;
        let nl = &self.c.netlist;
        Activity {
            luts: nl.luts.iter().map(|l| hot(&l.output)).collect(),
            dffs: nl.dffs.iter().map(|d| hot(&d.q)).collect(),
            brams: nl
                .brams
                .iter()
                .zip(&self.mem_changed)
                .map(|(b, &e)| e == self.nets.epoch || b.read_ports.iter().any(|r| r.data.iter().any(hot)))
                .collect(),
        }
    }
    /// Como [`activity`](Self::activity), para los DSP: ha cambiado algún bit de su producto.
    pub fn dsp_activity(&self) -> Vec<bool> {
        let hot = |n: &NetId| self.nets.changed[*n as usize] == self.nets.epoch;
        self.c.netlist.dsps.iter().map(|d| d.p.iter().any(hot)).collect()
    }

    fn power_on(&mut self) -> Result<(), SimError> {
        let c = self.c.clone();
        for (n, v) in self.nets.value.iter_mut().enumerate() {
            *v = n == NET1 as usize || (*v && c.is_input[n]);
        }
        for d in &c.netlist.dffs {
            self.nets.value[d.q as usize] = d.init;
        }
        self.mem.clone_from(&self.image);
        for pos in 0..c.cells.len() {
            self.dirty.insert(pos);
        }
        self.cycle = 0;
        let settled = self.settle_power_on(&c);
        self.prev_clock = c.clocks.iter().map(|&(n, _)| self.nets.get(n)).collect();
        self.prev_reset = c.resets.iter().map(|&(n, _)| self.nets.get(n)).collect();
        self.nets.epoch += 1;
        settled
    }

    /// Aplica los resets activos por nivel hasta el punto fijo, sin atender a los relojes.
    fn settle_power_on(&mut self, c: &Compiled) -> Result<(), SimError> {
        let mut budget = SETTLE_BUDGET;
        for _ in 0..MAX_EVENT_ROUNDS {
            self.propagate(c, &mut budget)?;
            for (rst, ffs) in &c.resets {
                if self.nets.get(*rst) {
                    self.updates.extend(ffs.iter().filter(|&&(q, v)| self.nets.get(q) != v));
                }
            }
            if !self.commit(c) {
                return Ok(());
            }
            if budget == 0 {
                break;
            }
        }
        Err(self.unstable(c))
    }

    fn propagate(&mut self, c: &Compiled, budget: &mut u64) -> Result<(), SimError> {
        let GateSim { nets, dirty, mem, .. } = self;
        c.plan
            .sweep(dirty, budget, |pos, dirty| {
                let cell = &c.cells[pos];
                if cell.read == LUT {
                    let [a, b, e, d] = cell.inputs.map(|n| nets.value[n as usize] as u32);
                    let idx = a | b << 1 | e << 2 | d << 3;
                    nets.set(c, dirty, cell.output, cell.truth_table >> idx & 1 == 1);
                } else if let Some(m) = (cell.read as usize).checked_sub(c.async_reads.len()).map(|i| &c.products[i]) {
                    let word = nets.product(&c.netlist.dsps[m.dsp]);
                    for (i, &n) in m.p.iter().enumerate() {
                        nets.set(c, dirty, n, word >> i & 1 == 1);
                    }
                } else {
                    let r = &c.async_reads[cell.read as usize];
                    let word = mem[r.bram].get(nets.word(&r.addr) as usize).copied().unwrap_or(0);
                    for (i, &n) in r.data.iter().enumerate() {
                        nets.set(c, dirty, n, word >> i & 1 == 1);
                    }
                }
                1
            })
            .map_err(|cells| {
                let name = |p: usize| match c.cells[p].read {
                    LUT => c.net_name(c.cells[p].output),
                    r => match c.async_reads.get(r as usize) {
                        Some(r) => c.netlist.brams[r.bram].name.clone(),
                        None => c.netlist.dsps[c.products[r as usize - c.async_reads.len()].dsp].name.clone(),
                    },
                };
                SimError::Unstable { signals: cells.into_iter().map(name).collect() }
            })
    }

    /// Muestrea los elementos disparados. Las actualizaciones quedan pendientes de [`commit`](Self::commit).
    fn sample(&mut self, c: &Compiled) {
        for ((clk, domain), prev) in c.clocks.iter().zip(&mut self.prev_clock) {
            let now = self.nets.value[*clk as usize];
            let rising = now && !*prev;
            *prev = now;
            if !rising {
                continue;
            }
            let v = &self.nets.value;
            for ff in &domain.ffs {
                let d = v[ff.d as usize];
                if d != v[ff.q as usize] && !v[ff.rst as usize] {
                    self.updates.push((ff.q, d));
                }
            }
            for r in &domain.reads {
                let word = self.mem[r.bram].get(self.nets.word(&r.addr) as usize).copied().unwrap_or(0);
                let bits = r.data.iter().enumerate().map(|(i, &n)| (n, word >> i & 1 == 1));
                self.updates.extend(bits.filter(|&(n, b)| v[n as usize] != b));
            }
            for m in domain.products.iter().filter(|m| !v[m.rst as usize]) {
                let word = self.nets.product(&c.netlist.dsps[m.dsp]);
                let bits = m.p.iter().enumerate().map(|(i, &n)| (n, word >> i & 1 == 1));
                self.updates.extend(bits.filter(|&(n, b)| v[n as usize] != b));
            }
            for w in domain.writes.iter().filter(|w| v[w.en as usize]) {
                self.mem_updates.push((w.bram, self.nets.word(&w.addr) as usize, self.nets.word(&w.data)));
            }
        }
        for ((rst, ffs), prev) in c.resets.iter().zip(&mut self.prev_reset) {
            let now = self.nets.value[*rst as usize];
            if now && !*prev {
                self.updates.extend(ffs.iter().filter(|&&(q, v)| self.nets.get(q) != v));
            }
            *prev = now;
        }
    }

    /// Consolida las actualizaciones pendientes. `false` si no ha cambiado nada.
    fn commit(&mut self, c: &Compiled) -> bool {
        let mut changed = !self.updates.is_empty();
        for (net, v) in self.updates.drain(..) {
            self.nets.set(c, &mut self.dirty, net, v);
        }
        for (bram, addr, word) in self.mem_updates.drain(..) {
            if let Some(slot) = self.mem[bram].get_mut(addr).filter(|s| **s != word) {
                *slot = word;
                changed = true;
                self.mem_changed[bram] = self.nets.epoch;
                c.readers[bram].iter().for_each(|&p| self.dirty.insert(p as usize));
            }
        }
        changed
    }

    /// Error que cita los relojes y resets que siguen activos.
    fn unstable(&self, c: &Compiled) -> SimError {
        let nets = c.clocks.iter().map(|x| x.0).chain(c.resets.iter().map(|x| x.0));
        let hot = nets.filter(|&n| self.nets.changed[n as usize] == self.nets.epoch && !c.is_input[n as usize]);
        SimError::Unstable { signals: hot.take(MAX_REPORTED).map(|n| c.net_name(n)).collect() }
    }
}

impl Simulator for GateSim {
    fn set_input(&mut self, port: &str, value: &Bits) -> bool {
        let Some(&p) = self.c.inputs.get(port) else { return false };
        for (i, &net) in self.c.netlist.ports[p].nets.iter().enumerate() {
            self.nets.set(&self.c, &mut self.dirty, net, value.bit(i as u32));
        }
        true
    }

    fn settle(&mut self) -> Result<(), SimError> {
        let c = self.c.clone();
        let mut budget = SETTLE_BUDGET;
        for _ in 0..MAX_EVENT_ROUNDS {
            self.propagate(&c, &mut budget)?;
            self.sample(&c);
            if !self.commit(&c) {
                return Ok(());
            }
            if budget == 0 {
                break;
            }
        }
        Err(self.unstable(&c))
    }

    fn step(&mut self) -> Result<(), SimError> {
        self.nets.epoch += 1;
        self.run_cycle()?;
        self.cycle += 1;
        Ok(())
    }

    fn output(&self, port: &str) -> Option<Bits> {
        let nets = &self.c.netlist.ports[*self.c.outputs.get(port)?].nets;
        let bits: Vec<bool> = nets.iter().map(|&n| self.nets.get(n)).collect();
        Some(Bits::from_bits_lsb(&bits))
    }

    fn read_memory(&self, name: &str) -> Option<Vec<u64>> {
        let info = self.c.netlist.memories.iter().find(|m| m.name == name)?;
        let mut words = vec![0u64; info.depth as usize];
        let mut seen = 0u64;
        for &b in &info.blocks {
            let block = &self.c.netlist.brams[b];
            let lane = super::word_mask(block.width) << block.bit_offset;
            // Los bloques replicados para dar más puertos de lectura guardan una copia idéntica.
            if seen & lane == lane {
                continue;
            }
            seen |= lane;
            for (w, &x) in words.iter_mut().zip(&self.mem[b]) {
                *w |= (x as u64) << block.bit_offset;
            }
        }
        Some(words)
    }

    fn load_memory(&mut self, name: &str, words: &[u64]) -> Result<(), SimError> {
        let c = self.c.clone();
        let info = c.netlist.memories.iter().find(|m| m.name == name);
        let info = info.ok_or_else(|| SimError::UnknownMemory(name.to_string()))?;
        let image = memory_image(name, info.width, info.depth, words)?;
        for &b in &info.blocks {
            let block = &c.netlist.brams[b];
            let mask = super::word_mask(block.width);
            self.image[b] = image.iter().map(|w| (w >> block.bit_offset & mask) as u32).collect();
            self.mem[b].clone_from(&self.image[b]);
            c.readers[b].iter().for_each(|&p| self.dirty.insert(p as usize));
        }
        self.settle()
    }

    fn reset(&mut self) {
        // Si el circuito oscila, el siguiente `settle()` vuelve a detectarlo e informa del error.
        let _ = self.power_on();
    }

    fn cycle(&self) -> u64 {
        self.cycle
    }
}

impl Clocked for GateSim {
    fn set_clocks(&mut self, level: bool) {
        for &n in &self.c.clock_inputs {
            self.nets.set(&self.c, &mut self.dirty, n, level);
        }
    }
}

impl Compiled {
    fn net_name(&self, net: NetId) -> String {
        self.netlist.net_names.get(net as usize).cloned().unwrap_or_else(|| format!("n{net}"))
    }
}

/// Comprobaciones que [`Netlist::drivers`] no cubre y de las que depende la simulación.
fn validate(nl: &Netlist) -> Result<(), String> {
    if nl.num_nets > MAX_NETS {
        return Err(format!("{} nets (máximo {MAX_NETS})", nl.num_nets));
    }
    for b in &nl.brams {
        let err = |what: &str| Err(format!("la BRAM '{}' {what}", b.name));
        if b.width == 0 || b.width > 32 || b.bit_offset > 64 - b.width {
            return err("tiene un ancho no válido");
        }
        if b.depth > MAX_MEM_DEPTH || b.init_data.len() > b.depth as usize {
            return err("tiene una profundidad no válida");
        }
        let addrs = b.read_ports.iter().map(|r| &r.addr).chain(b.write_port.iter().map(|w| &w.addr));
        if addrs.into_iter().any(|a| a.len() > 32) {
            return err("tiene un bus de direcciones demasiado ancho");
        }
        let width = b.width as usize;
        if b.read_ports.iter().any(|r| r.data.len() > width)
            || b.write_port.as_ref().is_some_and(|w| w.data.len() > width)
        {
            return err("tiene un bus de datos más ancho que la palabra");
        }
    }
    for m in &nl.memories {
        let fits = |&b: &usize| nl.brams.get(b).is_some_and(|x| x.depth == m.depth);
        if m.width > 64 || m.depth > MAX_MEM_DEPTH || !m.blocks.iter().all(fits) {
            return Err(format!("la memoria '{}' no concuerda con sus bloques", m.name));
        }
    }
    Ok(())
}

fn compile(netlist: Arc<Netlist>, clock_ports: Option<&[String]>) -> Result<Compiled, SimError> {
    let nl = &*netlist;
    validate(nl).map_err(SimError::Invalid)?;
    let drivers = nl.drivers().map_err(SimError::Invalid)?;
    let topo = nl.topo_order().map_err(SimError::Invalid)?;
    let n = drivers.len();

    // Grafo completo, esta vez con las aristas de los latches.
    let mut driver_cell = vec![None; n];
    let mut raw = Vec::with_capacity(topo.len());
    let mut async_reads = Vec::new();
    let mut products = Vec::new();
    for (i, cell) in topo.iter().enumerate() {
        match *cell {
            CombCell::Lut(l) => {
                let l = &nl.luts[l];
                driver_cell[l.output as usize] = Some(i);
                raw.push(Cell { inputs: l.inputs, output: l.output, read: LUT, truth_table: l.truth_table });
            }
            CombCell::BramRead { bram, port } => {
                let r = &nl.brams[bram].read_ports[port];
                r.data.iter().for_each(|&d| driver_cell[d as usize] = Some(i));
                raw.push(Cell { inputs: [NET0; 4], output: NET0, read: async_reads.len() as u32, truth_table: 0 });
                async_reads.push(ReadPort { bram, addr: r.addr.clone(), data: r.data.clone() });
            }
            CombCell::Dsp(dsp) => {
                nl.dsps[dsp].p.iter().for_each(|&d| driver_cell[d as usize] = Some(i));
                raw.push(Cell {
                    inputs: [NET0; 4],
                    output: NET0,
                    read: PRODUCT | products.len() as u32,
                    truth_table: 0,
                });
                products.push(Product { dsp, p: nl.dsps[dsp].p.clone(), rst: NET0 });
            }
            CombCell::CarrySum { .. } | CombCell::CarryOut { .. } => {
                let truth_table = if matches!(cell, CombCell::CarrySum { .. }) { CARRY_SUM } else { CARRY_OUT };
                let mut inputs = [NET0; 4];
                inputs.iter_mut().zip(nl.comb_inputs(*cell)).for_each(|(i, n)| *i = n);
                let output = nl.comb_outputs(*cell).first().copied().unwrap_or(NET0);
                driver_cell[output as usize] = Some(i);
                raw.push(Cell { inputs, output, read: LUT, truth_table });
            }
        }
    }
    for c in raw.iter_mut().filter(|c| c.read != LUT && c.read & PRODUCT != 0) {
        c.read = (c.read & !PRODUCT) + async_reads.len() as u32;
    }
    let inputs_of = |c: &Cell| -> Vec<NetId> {
        let mut v = match async_reads.get(c.read as usize) {
            _ if c.read == LUT => c.inputs.to_vec(),
            Some(r) => r.addr.clone(),
            None => nl.comb_inputs(CombCell::Dsp(products[c.read as usize - async_reads.len()].dsp)),
        };
        v.sort_unstable();
        v.dedup();
        v
    };
    let mut succ = vec![Vec::new(); raw.len()];
    for (i, c) in raw.iter().enumerate() {
        for net in inputs_of(c) {
            if let Some(d) = driver_cell[net as usize] {
                succ[d].push(i as u32);
            }
        }
    }
    let (plan, order) = Plan::new(&succ, |_| 1);
    let cells: Vec<Cell> = order.iter().map(|&i| raw[i]).collect();

    let mut readers = vec![Vec::new(); nl.brams.len()];
    let mut consumers = vec![Vec::new(); n];
    for (pos, c) in cells.iter().enumerate() {
        inputs_of(c).into_iter().for_each(|net| consumers[net as usize].push(pos as u32));
        if let Some(r) = async_reads.get(c.read as usize) {
            readers[r.bram].push(pos as u32);
        }
    }
    let mut fanout_start = Vec::with_capacity(n + 1);
    fanout_start.push(0);
    let mut fanout = Vec::new();
    for v in &consumers {
        fanout.extend_from_slice(v);
        fanout_start.push(fanout.len() as u32);
    }

    let mut clocks = Groups::<ClockDomain>::default();
    let mut resets = Groups::<Vec<(NetId, bool)>>::default();
    for d in &nl.dffs {
        clocks.get(d.clk).ffs.push(Ff { d: d.d, q: d.q, rst: d.rst.unwrap_or(NET0) });
        if let Some(r) = d.rst {
            resets.get(r).push((d.q, d.rst_val));
        }
    }
    for (dsp, m) in nl.dsps.iter().enumerate() {
        let Some(clk) = m.clk else { continue };
        clocks.get(clk).products.push(Product { dsp, p: m.p.clone(), rst: m.rst.unwrap_or(NET0) });
        if let Some(r) = m.rst {
            resets.get(r).extend(m.p.iter().map(|&n| (n, false)));
        }
    }
    for (bram, b) in nl.brams.iter().enumerate() {
        for r in &b.read_ports {
            if let Some(clk) = r.clk {
                clocks.get(clk).reads.push(ReadPort { bram, addr: r.addr.clone(), data: r.data.clone() });
            }
        }
        if let Some(w) = &b.write_port {
            let w2 = WritePort { bram, en: w.en, addr: w.addr.clone(), data: w.data.clone() };
            clocks.get(w.clk).writes.push(w2);
        }
    }

    let by_dir = |dir: PortDir| {
        let mut m = HashMap::new();
        for (i, p) in nl.ports.iter().enumerate().filter(|(_, p)| p.dir == dir) {
            m.entry(p.name.clone()).or_insert(i);
        }
        m
    };
    let mut signals = HashMap::new();
    for (i, s) in nl.signals.iter().enumerate() {
        signals.entry(s.name.clone()).or_insert(i);
    }
    let inputs = by_dir(PortDir::Input);
    let clock_ports = clock_ports.map_or_else(|| clock_ports_of(nl, &drivers), <[String]>::to_vec);
    let mut clock_inputs = Vec::new();
    for name in &clock_ports {
        // Un bit de un puerto se escribe `nombre[i]`.
        let bit = || {
            let (port, bit) = name.strip_suffix(']')?.rsplit_once('[')?;
            nl.ports[*inputs.get(port)?].nets.get(bit.parse::<usize>().ok()?).copied()
        };
        let net = match inputs.get(name) {
            Some(&p) => nl.ports[p].nets.first().copied().filter(|_| nl.ports[p].nets.len() == 1),
            None => bit(),
        };
        clock_inputs.push(net.ok_or_else(|| SimError::NotAClock(name.clone()))?);
    }
    Ok(Compiled {
        cells,
        plan,
        fanout_start,
        fanout,
        clocks: clocks.items,
        resets: resets.items,
        async_reads,
        products,
        readers,
        is_input: drivers.iter().map(|d| matches!(d, Some(Driver::Input { .. }))).collect(),
        outputs: by_dir(PortDir::Output),
        inputs,
        signals,
        clock_ports,
        clock_inputs,
        netlist,
    })
}

/// Agrupa elementos por net conservando el orden de aparición.
#[derive(Default)]
struct Groups<T> {
    index: HashMap<NetId, usize>,
    items: Vec<(NetId, T)>,
}

impl<T: Default> Groups<T> {
    fn get(&mut self, net: NetId) -> &mut T {
        let next = self.items.len();
        let i = *self.index.entry(net).or_insert(next);
        if i == next {
            self.items.push((net, T::default()));
        }
        &mut self.items[i].1
    }
}

/// Entradas de un bit que actúan directamente como reloj de algún elemento secuencial, siguiendo
/// buffers e inversores. Se excluyen las que actúan como reset asíncrono.
pub fn netlist_clock_ports(netlist: &Netlist) -> Result<Vec<String>, SimError> {
    validate(netlist).map_err(SimError::Invalid)?;
    let drivers = netlist.drivers().map_err(SimError::Invalid)?;
    Ok(clock_ports_of(netlist, &drivers))
}

fn clock_ports_of(nl: &Netlist, drivers: &[Option<Driver>]) -> Vec<String> {
    let bits = clock_bits_of(nl, drivers).into_iter();
    bits.filter(|&(p, _)| nl.ports[p].nets.len() == 1).map(|(p, _)| nl.ports[p].name.clone()).collect()
}

/// Bits de entrada `(puerto, bit)` que mueven los elementos secuenciales, en orden.
#[derive(Debug, Clone, Default)]
pub struct ClockPorts {
    /// Son directamente el reloj de alguno, como en [`netlist_clock_ports`].
    pub direct: Vec<(usize, usize)>,
    /// Intervienen en un reloj a través de lógica (`clk & en`) o entran en un latch.
    pub gated: Vec<(usize, usize)>,
}

impl ClockPorts {
    pub fn of(nl: &Netlist) -> ClockPorts {
        let Ok(drivers) = nl.drivers() else { return ClockPorts::default() };
        let direct = clock_bits_of(nl, &drivers);
        let latches = nl.luts.iter().filter(|l| l.latch).map(|l| l.output);
        let mut pending: Vec<NetId> = clock_nets(nl).chain(latches).collect();
        let (mut seen, mut found) = (HashSet::new(), BTreeSet::new());
        while let Some(net) = pending.pop() {
            if !seen.insert(net) {
                continue;
            }
            match drivers[net as usize] {
                Some(Driver::Input { port, bit }) => {
                    found.insert((port, bit));
                }
                Some(Driver::Lut(l)) => pending.extend(nl.luts[l].used_inputs()),
                _ => {}
            }
        }
        let gated = found.into_iter().filter(|b| !direct.contains(b)).collect();
        ClockPorts { direct, gated }
    }
}

fn clock_nets(nl: &Netlist) -> impl Iterator<Item = NetId> + '_ {
    let ffs = nl.dffs.iter().map(|d| d.clk);
    let reads = nl.brams.iter().flat_map(|b| b.read_ports.iter().filter_map(|r| r.clk));
    let writes = nl.brams.iter().filter_map(|b| b.write_port.as_ref()).map(|w| w.clk);
    let products = nl.dsps.iter().filter_map(|d| d.clk);
    ffs.chain(reads).chain(writes).chain(products)
}

fn clock_bits_of(nl: &Netlist, drivers: &[Option<Driver>]) -> Vec<(usize, usize)> {
    let trace = |roots: Vec<NetId>| -> BTreeSet<(usize, usize)> {
        let mut seen = HashSet::new();
        let mut found = BTreeSet::new();
        for mut net in roots {
            while seen.insert(net) {
                match drivers[net as usize] {
                    Some(Driver::Input { port, bit }) => {
                        found.insert((port, bit));
                    }
                    Some(Driver::Lut(l)) if !nl.luts[l].latch => {
                        if let Some(src) = nl.luts[l].single_input() {
                            net = src;
                        }
                    }
                    _ => {}
                }
            }
        }
        found
    };
    let clocks = trace(clock_nets(nl).collect());
    let resets = trace(nl.dffs.iter().filter_map(|d| d.rst).chain(nl.dsps.iter().filter_map(|d| d.rst)).collect());
    clocks.difference(&resets).copied().collect()
}
