//! Emplazamiento: orden de conectividad sobre una curva de Hilbert + *simulated annealing*.
//!
//! Coste = Σ semiperímetro(net)·q(pines) + Σ peso(conexión crítica)·distancia. Ambos términos se miden
//! en saltos, y los pesos se recalculan en cada temperatura con un STA estimado.
//!
//! Una cadena de acarreo es una macro: sus bits ocupan slots consecutivos de una columna de CLB, hacia abajo, y se
//! mueven en bloque desalojando a los BLE sueltos que encuentran.

use super::pack::Packed;
use super::{BelLoc, BramLoc, DspLoc, IoLoc, PhysNets, Pin};
use crate::device::{Device, BELS_PER_CLB};
use crate::netlist::Netlist;
use crate::sta::TimingGraph;
use std::collections::BinaryHeap;

const SEED: u64 = 0x5EED_F96A_0C1B_2D37;
const NONE: u32 = u32::MAX;
const TEMPERATURES: u32 = 120;
/// Movimientos por bloque y mínimo total.
const MOVES_PER_BLOCK: usize = 450;
const MIN_MOVES: usize = 30_000;
/// Temperatura final en saltos: un movimiento que empeora 1 salto ya casi nunca se acepta.
const FINAL_TEMPERATURE: f64 = 0.08;
/// Peso (en veces el de un net normal) de una conexión totalmente crítica.
const TIMING_WEIGHT: f32 = 24.0;
/// El peso decae como `criticidad^n`: `n` crece durante el recocido para acabar atendiendo solo a los
/// caminos realmente peores.
const SHARPNESS: std::ops::RangeInclusive<u32> = 4..=48;
/// Inercia de los pesos entre temperaturas: sin ella dos caminos casi críticos se turnan sin mejorar.
const WEIGHT_INERTIA: f32 = 0.6;
/// Veces que se intenta mover una cadena de acarreo por cada una de un BLE.
const CHAIN_ATTEMPTS: usize = 3;
/// Los nets con más pines no aportan información de vecindad.
const ORDER_MAX_PINS: usize = 48;

/// xorshift64*: suficiente para el recocido y reproducible en cualquier plataforma.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (((self.next() >> 32) * n as u64) >> 32) as usize
    }
    /// Índice de `0..len` a distancia máxima `range` de `at`.
    fn near(&mut self, at: usize, range: usize, len: usize) -> usize {
        let (lo, hi) = (at.saturating_sub(range), (at + range).min(len - 1));
        lo + self.below(hi - lo + 1)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// `e^-x` solo con operaciones IEEE exactas, para no depender de la `libm` de cada sistema.
fn exp_neg(x: f64) -> f64 {
    1.0 / power(1.0 + x / 1024.0, 1024)
}

/// `x^n` por cuadrados.
fn power(mut x: f64, mut n: u32) -> f64 {
    let mut y = 1.0;
    while n > 0 {
        if n & 1 == 1 {
            y *= x;
        }
        x *= x;
        n >>= 1;
    }
    y
}

/// Raíz `n`-ésima de `x` en (0, 1) por bisección.
fn root(x: f64, n: u32) -> f64 {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if power(mid, n) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// Orden lineal que mantiene juntos los elementos conectados: siempre añade el que más nets pequeños
/// comparte con los ya ordenados. `by_net` contiene los elementos de cada net.
pub(super) fn connectivity_order(n: usize, by_net: &[Vec<u32>]) -> Vec<u32> {
    let small = |net: &&Vec<u32>| (2..=ORDER_MAX_PINS).contains(&net.len());
    let mut nets_of: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, net) in (0u32..).zip(by_net) {
        if small(&net) {
            net.iter().for_each(|&e| nets_of[e as usize].push(i));
        }
    }
    let mut gain = vec![0u32; n];
    let mut done = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut heap: BinaryHeap<(u32, std::cmp::Reverse<u32>)> = BinaryHeap::new();
    for start in 0..n as u32 {
        heap.push((0, std::cmp::Reverse(start)));
        while let Some((g, std::cmp::Reverse(e))) = heap.pop() {
            let i = e as usize;
            if done[i] || g != gain[i] {
                continue;
            }
            done[i] = true;
            order.push(e);
            for &net in &nets_of[i] {
                let peers = &by_net[net as usize];
                for &p in peers.iter().filter(|&&p| !done[p as usize]) {
                    gain[p as usize] += 720 / (peers.len() as u32 - 1);
                    heap.push((gain[p as usize], std::cmp::Reverse(p)));
                }
            }
        }
    }
    order
}

/// Punto `d` de la curva de Hilbert de lado `side` (potencia de dos).
fn hilbert(side: u16, d: usize) -> (u16, u16) {
    let (mut x, mut y, mut t, mut s) = (0u16, 0u16, d, 1u16);
    while s < side {
        let rx = ((t / 2) & 1) as u16;
        let ry = (t as u16 ^ rx) & 1;
        if ry == 0 {
            if rx == 1 {
                (x, y) = (s - 1 - x, s - 1 - y);
            }
            (x, y) = (y, x);
        }
        x += s * rx;
        y += s * ry;
        t /= 4;
        s *= 2;
    }
    (x, y)
}

/// Pin físico como (bloque, fila dentro del bloque).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BlockPin(u32);

impl BlockPin {
    fn new(block: usize, row: u8) -> Self {
        BlockPin(((block as u32) << 2) | u32::from(row & 3))
    }
    fn block(self) -> usize {
        (self.0 >> 2) as usize
    }
    fn row(self) -> i16 {
        (self.0 & 3) as i16
    }
}

/// Listas de longitud variable en un único vector.
struct Csr<T> {
    start: Vec<u32>,
    data: Vec<T>,
}

impl<T: Copy> Csr<T> {
    fn from_lists<'a>(lists: impl Iterator<Item = &'a Vec<T>>) -> Self
    where
        T: 'a,
    {
        let mut c = Csr { start: vec![0], data: Vec::new() };
        for l in lists {
            c.data.extend_from_slice(l);
            c.start.push(c.data.len() as u32);
        }
        c
    }
    fn get(&self, i: usize) -> &[T] {
        &self.data[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// Rectángulo envolvente de un net y número de pines sobre cada borde.
#[derive(Clone, Copy, Default, PartialEq)]
struct BBox {
    min: [i16; 2],
    max: [i16; 2],
    on_min: [u16; 2],
    on_max: [u16; 2],
}

impl BBox {
    fn half_perimeter(&self) -> i32 {
        i32::from(self.max[0] - self.min[0]) + i32::from(self.max[1] - self.min[1])
    }
    /// Desplaza un pin; `false` si hay que recalcular desde cero.
    fn shift(&mut self, from: [i16; 2], to: [i16; 2]) -> bool {
        for k in 0..2 {
            let (a, b) = (from[k], to[k]);
            if a == b {
                continue;
            }
            if b < self.min[k] {
                (self.min[k], self.on_min[k]) = (b, 1);
            } else {
                self.on_min[k] += u16::from(b == self.min[k]);
                if a == self.min[k] {
                    self.on_min[k] -= 1;
                    if self.on_min[k] == 0 {
                        return false;
                    }
                }
            }
            if b > self.max[k] {
                (self.max[k], self.on_max[k]) = (b, 1);
            } else {
                self.on_max[k] += u16::from(b == self.max[k]);
                if a == self.max[k] {
                    self.on_max[k] -= 1;
                    if self.on_max[k] == 0 {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Conexión crítica con peso no despreciable.
#[derive(Clone, Copy)]
struct Critical {
    from: BlockPin,
    to: BlockPin,
    weight: f32,
    dist: i32,
}

/// Grupo de bloques intercambiables entre sí.
#[derive(Clone, Copy, PartialEq)]
enum Class {
    Ble,
    Bram,
    Dsp,
    Io,
}

/// Columna de CLB y slot (contado desde lo alto de la columna) en los que empieza una cadena de acarreo.
#[derive(Clone, Copy)]
pub(super) struct ChainSpot {
    col: u16,
    slot: u16,
}

/// Reparte las cadenas de acarreo por columnas, de la más larga a la más corta en la primera en la que caben.
/// Cada una empieza en un CLB nuevo; si así no hay sitio, se ponen a continuación unas de otras.
pub(super) fn stack_chains(netlist: &Netlist, device: &Device) -> Option<Vec<ChainSpot>> {
    let len = |c: usize| netlist.carries[c].bits.len();
    let mut order: Vec<usize> = (0..netlist.carries.len()).collect();
    order.sort_by_key(|&c| std::cmp::Reverse(len(c)));
    [BELS_PER_CLB, 1].into_iter().find_map(|align| {
        let mut spots = vec![ChainSpot { col: 0, slot: 0 }; order.len()];
        let mut used = vec![0usize; device.clb_cols.into()];
        for &c in &order {
            let col = used.iter().position(|u| u + len(c) <= usize::from(device.clb_rows) * BELS_PER_CLB)?;
            spots[c] = ChainSpot { col: col as u16, slot: used[col] as u16 };
            used[col] += len(c).next_multiple_of(align);
        }
        Some(spots)
    })
}

pub(super) struct Placement {
    pub luts: Vec<BelLoc>,
    pub dffs: Vec<BelLoc>,
    pub brams: Vec<BramLoc>,
    pub dsps: Vec<DspLoc>,
    pub ios: Vec<IoLoc>,
    pub hpwl_initial: u64,
    pub hpwl_final: u64,
    /// Criticidad estimada de cada arco del grafo temporal.
    pub criticality: Vec<f32>,
}

struct Placer<'a> {
    device: &'a Device,
    graph: &'a TimingGraph<'a>,
    /// Los bloques se numeran BLE, BRAM, DSP, E/S.
    first_bram: usize,
    first_dsp: usize,
    first_io: usize,
    /// BLE de cada cadena de acarreo, y cadena de cada bloque (o `NONE`).
    chains: Vec<Vec<u32>>,
    chain_of: Vec<u32>,
    /// Tile de cada sitio: slots de CLB, BRAM, DSP y pads, en ese orden.
    site_pos: Vec<[i16; 2]>,
    first_bram_site: usize,
    first_dsp_site: usize,
    first_pad: usize,
    site_of: Vec<u32>,
    block_at: Vec<u32>,
    pos: Vec<[i16; 2]>,
    /// Pines sin repetir de cada net que une al menos dos bloques.
    pins: Csr<BlockPin>,
    nets_of: Csr<u32>,
    weight: Vec<f32>,
    bbox: Vec<BBox>,
    /// Extremos de cada arco temporal; `None` si usa la red global.
    arc_pins: Vec<Option<(BlockPin, BlockPin)>>,
    /// Criticidad afilada y suavizada de cada arco.
    arc_weight: Vec<f32>,
    critical: Vec<Critical>,
    critical_of: Csr<u32>,
    // Memoria de trabajo de `propose` y `propose_chain`.
    stamp: Vec<u32>,
    critical_stamp: Vec<u32>,
    /// Bloques movidos por `propose_chain` con su sitio anterior.
    moved: Vec<(u32, u32)>,
    clock: u32,
    new_boxes: Vec<(u32, BBox)>,
    new_dists: Vec<(u32, i32)>,
}

pub(super) fn place(
    netlist: &Netlist,
    device: &Device,
    packed: &Packed,
    phys: &PhysNets,
    graph: &TimingGraph,
    stack: &[ChainSpot],
) -> Placement {
    let mut p = Placer::new(netlist, device, packed, phys, graph);
    p.initial(stack);
    p.refresh_boxes();
    let hpwl_initial = p.hpwl();
    let mut criticality = Vec::new();
    p.anneal(&mut criticality);
    p.update_criticality(&mut criticality, TEMPERATURES - 1);
    debug_assert!((0..p.bbox.len()).all(|n| p.bbox[n] == p.scan(n)), "el coste incremental se ha desviado");
    p.finish(netlist, packed, hpwl_initial, criticality)
}

impl<'a> Placer<'a> {
    fn new(
        netlist: &Netlist,
        device: &'a Device,
        packed: &Packed,
        phys: &PhysNets,
        graph: &'a TimingGraph<'a>,
    ) -> Self {
        let first_bram = packed.bles.len();
        let first_dsp = first_bram + netlist.brams.len();
        let first_io = first_dsp + netlist.dsps.len();
        let blocks = first_io + netlist.io_count();
        let to_block = |pin: Pin| match pin {
            Pin::Lut(i) => BlockPin::new(packed.lut_ble[i] as usize, 0),
            Pin::Dff(i) => BlockPin::new(packed.dff_ble[i] as usize, 0),
            Pin::Carry { lut, .. } => BlockPin::new(packed.lut_ble[lut] as usize, 0),
            Pin::Bram { bram, row } => BlockPin::new(first_bram + bram, row),
            Pin::Dsp { dsp, row } => BlockPin::new(first_dsp + dsp, row),
            Pin::Io(i) => BlockPin::new(first_io + i, 0),
        };

        let mut net_pins = Vec::new();
        let mut nets_of = vec![Vec::new(); blocks];
        for (_, pins) in &phys.nets {
            let mut v: Vec<BlockPin> = pins.iter().map(|&p| to_block(p)).collect();
            v.sort_unstable();
            v.dedup();
            if v.first().map(|p| p.block()) == v.last().map(|p| p.block()) {
                continue;
            }
            for (i, p) in v.iter().enumerate() {
                if i == 0 || v[i - 1].block() != p.block() {
                    nets_of[p.block()].push(net_pins.len() as u32);
                }
            }
            net_pins.push(v);
        }
        // El semiperímetro subestima el cable de los nets grandes.
        let weight = net_pins.iter().map(|v| (v.len() as f32 / 3.0).max(1.0).sqrt().sqrt()).collect();
        let arc_pins = graph
            .arcs
            .iter()
            .map(|a| {
                let routed = !a.dedicated && phys.global.binary_search(&a.net).is_err();
                routed.then(|| (to_block(a.from), to_block(a.to)))
            })
            .collect();
        let chains: Vec<Vec<u32>> =
            netlist.carries.iter().map(|c| c.bits.iter().map(|b| packed.lut_ble[b.lut]).collect()).collect();
        let mut chain_of = vec![NONE; blocks];
        for (i, c) in (0u32..).zip(&chains) {
            c.iter().for_each(|&b| chain_of[b as usize] = i);
        }

        let mut site_pos = Vec::with_capacity(device.lut4 + device.bram + device.dsp + device.io);
        for row in 0..device.clb_rows {
            for (x, y) in (0..device.clb_cols).filter_map(|col| device.clb_to_tile(col, row)) {
                site_pos.extend([[x as i16, y as i16]; BELS_PER_CLB]);
            }
        }
        let first_bram_site = site_pos.len();
        site_pos.extend(device.bram_sites.iter().map(|s| [s.x as i16, s.y as i16]));
        let first_dsp_site = site_pos.len();
        site_pos.extend(device.dsp_sites.iter().map(|s| [s.x as i16, s.y as i16]));
        let first_pad = site_pos.len();
        site_pos.extend(device.pads.iter().map(|p| [p.x as i16, p.y as i16]));

        Placer {
            device,
            graph,
            first_bram,
            first_dsp,
            first_io,
            chains,
            chain_of,
            block_at: vec![NONE; site_pos.len()],
            site_pos,
            first_bram_site,
            first_dsp_site,
            first_pad,
            site_of: vec![NONE; blocks],
            pos: vec![[0; 2]; blocks],
            stamp: vec![0; net_pins.len()],
            critical_stamp: Vec::new(),
            moved: Vec::new(),
            bbox: vec![BBox::default(); net_pins.len()],
            pins: Csr::from_lists(net_pins.iter()),
            nets_of: Csr::from_lists(nets_of.iter()),
            weight,
            arc_weight: vec![0.0; graph.arcs.len()],
            arc_pins,
            critical: Vec::new(),
            critical_of: Csr { start: vec![0; blocks + 1], data: Vec::new() },
            clock: 0,
            new_boxes: Vec::new(),
            new_dists: Vec::new(),
        }
    }

    fn assign(&mut self, block: usize, site: usize) {
        self.site_of[block] = site as u32;
        self.block_at[site] = block as u32;
        self.pos[block] = self.site_pos[site];
    }

    /// Cadenas de acarreo según `stack`; los demás BLE sobre una curva de Hilbert desde la esquina superior
    /// izquierda (con pads en dos lados); después BRAM, DSP y pads en el sitio libre más próximo.
    fn initial(&mut self, stack: &[ChainSpot]) {
        let blocks = self.site_of.len();
        let by_net: Vec<Vec<u32>> = (0..self.weight.len())
            .map(|n| {
                let mut v: Vec<u32> = self.pins.get(n).iter().map(|p| p.block() as u32).collect();
                v.dedup();
                v
            })
            .collect();
        let (bles, fixed): (Vec<usize>, Vec<usize>) = connectivity_order(blocks, &by_net)
            .into_iter()
            .map(|b| b as usize)
            .filter(|&b| self.chain_of[b] == NONE)
            .partition(|&b| b < self.first_bram);
        for (c, spot) in stack.iter().enumerate() {
            for k in 0..self.chains[c].len() {
                self.assign(self.chains[c][k] as usize, self.chain_site(spot.col.into(), spot.slot.into(), k));
            }
        }
        let side = self.device.clb_cols;
        let clbs = self.first_bram.div_ceil(BELS_PER_CLB);
        // Menor cuadrado (potencia de dos) en el que caben los BLE.
        let mut square = 1;
        while square < side && usize::from(square) * usize::from(square) < clbs {
            square *= 2;
        }
        let near = (0..usize::from(square) * usize::from(square)).flat_map(|i| {
            let (x, y) = hilbert(square, i);
            let clb = usize::from(y) * usize::from(side) + usize::from(x);
            (0..BELS_PER_CLB).map(move |slot| clb * BELS_PER_CLB + slot)
        });
        // Si las cadenas ocupan parte del cuadrado, los últimos BLE van a cualquier sitio libre.
        let mut sites = near.chain(0..self.first_bram_site);
        for b in bles {
            // La comprobación de capacidad previa garantiza que queda sitio libre.
            if let Some(site) = sites.find(|&s| self.block_at[s] == NONE) {
                self.assign(b, site);
            }
        }
        for b in fixed {
            let sites = match self.class(b) {
                Class::Io => self.first_pad..self.site_pos.len(),
                Class::Dsp => self.first_dsp_site..self.first_pad,
                _ => self.first_bram_site..self.first_dsp_site,
            };
            let (mut sum, mut n) = ([0i32; 2], 0i32);
            for &net in self.nets_of.get(b) {
                for p in self.pins.get(net as usize).iter().filter(|p| self.site_of[p.block()] != NONE) {
                    let at = self.pos[p.block()];
                    sum = [sum[0] + i32::from(at[0]), sum[1] + i32::from(at[1])];
                    n += 1;
                }
            }
            let target = sum.map(|s| s / n.max(1));
            let distance = |s: &usize| {
                let at = self.site_pos[*s];
                (i32::from(at[0]) - target[0]).abs() + (i32::from(at[1]) - target[1]).abs()
            };
            if let Some(site) = sites.filter(|&s| self.block_at[s] == NONE).min_by_key(distance) {
                self.assign(b, site);
            }
        }
    }

    /// Sitio del bit `k` de una cadena que empieza en el slot `first` de la columna `col`.
    fn chain_site(&self, col: usize, first: usize, k: usize) -> usize {
        let slot = first + k;
        (slot / BELS_PER_CLB * usize::from(self.device.clb_cols) + col) * BELS_PER_CLB + slot % BELS_PER_CLB
    }

    fn class(&self, block: usize) -> Class {
        if block < self.first_bram {
            Class::Ble
        } else if block < self.first_dsp {
            Class::Bram
        } else if block < self.first_io {
            Class::Dsp
        } else {
            Class::Io
        }
    }

    fn pin_pos(&self, p: BlockPin) -> [i16; 2] {
        let [x, y] = self.pos[p.block()];
        [x, y + p.row()]
    }

    fn distance(&self, a: BlockPin, b: BlockPin) -> i32 {
        let (a, b) = (self.pin_pos(a), self.pin_pos(b));
        i32::from((a[0] - b[0]).abs()) + i32::from((a[1] - b[1]).abs())
    }

    fn scan(&self, net: usize) -> BBox {
        let mut b = BBox { min: [i16::MAX; 2], max: [i16::MIN; 2], on_min: [0; 2], on_max: [0; 2] };
        for &p in self.pins.get(net) {
            let at = self.pin_pos(p);
            for (k, &v) in at.iter().enumerate() {
                if v < b.min[k] {
                    (b.min[k], b.on_min[k]) = (v, 0);
                }
                if v > b.max[k] {
                    (b.max[k], b.on_max[k]) = (v, 0);
                }
                b.on_min[k] += u16::from(v == b.min[k]);
                b.on_max[k] += u16::from(v == b.max[k]);
            }
        }
        b
    }

    fn refresh_boxes(&mut self) {
        for n in 0..self.bbox.len() {
            self.bbox[n] = self.scan(n);
        }
    }

    fn hpwl(&self) -> u64 {
        self.bbox.iter().map(|b| b.half_perimeter() as u64).sum()
    }

    /// STA estimado con distancias Manhattan; recalcula las conexiones críticas y su peso.
    fn update_criticality(&mut self, crit: &mut Vec<f32>, step: u32) {
        let dm = &self.device.delays;
        self.critical_stamp.clear();
        let delay: Vec<f64> = self
            .graph
            .arcs
            .iter()
            .zip(&self.arc_pins)
            .map(|(a, pins)| {
                let hops = pins.map(|(f, t)| self.distance(f, t) as u32);
                self.graph.arc_delay(a, dm, hops, pins.is_some_and(|(f, t)| f == t))
            })
            .collect();
        self.graph.criticality(&delay, crit);

        self.critical.clear();
        let mut count = vec![0u32; self.site_of.len() + 1];
        let sharpness = SHARPNESS.start() + (SHARPNESS.end() - SHARPNESS.start()) * step / (TEMPERATURES - 1);
        for ((&c, pins), sharp) in crit.iter().zip(&self.arc_pins).zip(&mut self.arc_weight) {
            let Some((from, to)) = *pins else { continue };
            *sharp = *sharp * WEIGHT_INERTIA + power(f64::from(c), sharpness) as f32 * (1.0 - WEIGHT_INERTIA);
            let weight = TIMING_WEIGHT * *sharp;
            if weight < 0.05 || from.block() == to.block() {
                continue;
            }
            count[from.block()] += 1;
            count[to.block()] += 1;
            self.critical.push(Critical { from, to, weight, dist: 0 });
        }
        for i in 0..self.critical.len() {
            self.critical[i].dist = self.distance(self.critical[i].from, self.critical[i].to);
        }
        let mut sum = 0;
        for c in &mut count {
            sum += std::mem::replace(c, sum);
        }
        self.critical_stamp.resize(self.critical.len(), 0);
        let mut data = vec![0u32; self.critical.len() * 2];
        let mut fill = count.clone();
        for (i, c) in (0u32..).zip(&self.critical) {
            for b in [c.from.block(), c.to.block()] {
                data[fill[b] as usize] = i;
                fill[b] += 1;
            }
        }
        self.critical_of = Csr { start: count, data };
    }

    /// Mueve `block` a `site` (intercambiándolo con su ocupante) y devuelve la variación de coste.
    /// Los rectángulos y distancias nuevos quedan pendientes en `new_boxes` / `new_dists`.
    fn propose(&mut self, block: usize, site: usize) -> f64 {
        let old_site = self.site_of[block] as usize;
        let other = self.block_at[site];
        let (from, to) = (self.site_pos[old_site], self.site_pos[site]);
        self.block_at[old_site] = NONE;
        if other != NONE {
            self.assign(other as usize, old_site);
        }
        self.assign(block, site);

        self.clock += 1;
        self.new_boxes.clear();
        self.new_dists.clear();
        let mut delta = 0f32;
        let moved = [(block, from, to), (other as usize, to, from)];
        let moved = &moved[..if other == NONE { 1 } else { 2 }];
        for (k, &(b, a, z)) in moved.iter().enumerate() {
            let rows = b >= self.first_bram && b < self.first_io;
            for &net in self.nets_of.get(b) {
                let n = net as usize;
                if self.stamp[n] == self.clock {
                    continue;
                }
                self.stamp[n] = self.clock;
                let old = self.bbox[n];
                let pins = self.pins.get(n);
                let mut new = old;
                // El otro bloque del intercambio también puede estar en un net grande.
                let shared =
                    k == 0 && moved.len() == 2 && pins.len() > 6 && self.nets_of.get(moved[1].0).contains(&net);
                // En los nets pequeños recorrer los pines sale más barato que actualizar los bordes.
                if pins.len() <= 6 || rows || (!shared && !new.shift(a, z)) {
                    new = self.scan(n);
                }
                delta += self.weight[n] * (new.half_perimeter() - old.half_perimeter()) as f32;
                self.new_boxes.push((net, new));
            }
            for &ci in self.critical_of.get(b) {
                let c = self.critical[ci as usize];
                if k == 1 && (c.from.block() == block || c.to.block() == block) {
                    continue;
                }
                let d = self.distance(c.from, c.to);
                delta += c.weight * (d - c.dist) as f32;
                self.new_dists.push((ci, d));
            }
        }
        f64::from(delta)
    }

    /// Como [`propose`](Self::propose), pero para una cadena de acarreo completa, que pasa a empezar en el slot
    /// `first` de la columna `col`. Los BLE que ocupaban su destino pasan a los slots que deja libres. `None` si allí hay otra
    /// cadena o si no se mueve.
    fn propose_chain(&mut self, chain: usize, col: usize, first: usize) -> Option<f64> {
        let len = self.chains[chain].len();
        if self.site_of[self.chains[chain][0] as usize] as usize == self.chain_site(col, first, 0) {
            return None;
        }
        self.moved.clear();
        for k in 0..len {
            let there = self.block_at[self.chain_site(col, first, k)];
            if there != NONE {
                match self.chain_of[there as usize] {
                    NONE => self.moved.push((there, self.site_of[there as usize])),
                    c if c as usize != chain => return None,
                    _ => {}
                }
            }
        }
        let displaced = self.moved.len();
        for k in 0..len {
            let b = self.chains[chain][k];
            self.moved.push((b, self.site_of[b as usize]));
        }
        for &(_, site) in &self.moved {
            self.block_at[site as usize] = NONE;
        }
        for k in 0..len {
            self.assign(self.chains[chain][k] as usize, self.chain_site(col, first, k));
        }
        let mut vacated = displaced;
        for i in 0..displaced {
            while self.block_at[self.moved[vacated].1 as usize] != NONE {
                vacated += 1;
            }
            self.assign(self.moved[i].0 as usize, self.moved[vacated].1 as usize);
        }

        self.clock += 1;
        self.new_boxes.clear();
        self.new_dists.clear();
        let mut delta = 0f32;
        for i in 0..self.moved.len() {
            let b = self.moved[i].0 as usize;
            for &net in self.nets_of.get(b) {
                let n = net as usize;
                if self.stamp[n] != self.clock {
                    self.stamp[n] = self.clock;
                    let new = self.scan(n);
                    delta += self.weight[n] * (new.half_perimeter() - self.bbox[n].half_perimeter()) as f32;
                    self.new_boxes.push((net, new));
                }
            }
            for &ci in self.critical_of.get(b) {
                if self.critical_stamp[ci as usize] != self.clock {
                    self.critical_stamp[ci as usize] = self.clock;
                    let c = self.critical[ci as usize];
                    let d = self.distance(c.from, c.to);
                    delta += c.weight * (d - c.dist) as f32;
                    self.new_dists.push((ci, d));
                }
            }
        }
        Some(f64::from(delta))
    }

    fn revert_chain(&mut self) {
        for i in 0..self.moved.len() {
            self.block_at[self.site_of[self.moved[i].0 as usize] as usize] = NONE;
        }
        for i in 0..self.moved.len() {
            self.assign(self.moved[i].0 as usize, self.moved[i].1 as usize);
        }
    }

    /// Columna y slot inicial candidatos para una cadena, a distancia máxima `range` de los actuales. No cambia
    /// de posición dentro del CLB.
    fn chain_candidate(&self, rng: &mut Rng, chain: usize, range: usize) -> (usize, usize) {
        let cols = usize::from(self.device.clb_cols);
        let site = self.site_of[self.chains[chain][0] as usize] as usize;
        let (clb, slot) = (site / BELS_PER_CLB, site % BELS_PER_CLB);
        let height = (slot + self.chains[chain].len()).div_ceil(BELS_PER_CLB);
        let rows = usize::from(self.device.clb_rows) - height + 1;
        (rng.near(clb % cols, range, cols), rng.near(clb / cols, range, rows) * BELS_PER_CLB + slot)
    }

    fn commit(&mut self) {
        for &(n, b) in &self.new_boxes {
            self.bbox[n as usize] = b;
        }
        for &(c, d) in &self.new_dists {
            self.critical[c as usize].dist = d;
        }
    }

    fn revert(&mut self, block: usize, old_site: usize) {
        let site = self.site_of[block] as usize;
        let other = self.block_at[old_site];
        self.block_at[site] = NONE;
        if other != NONE {
            self.assign(other as usize, site);
        }
        self.assign(block, old_site);
    }

    /// Sitio candidato a distancia máxima `range` (en CLB); `None` si no cambiaría nada.
    fn candidate(&self, rng: &mut Rng, block: usize, range: usize) -> Option<usize> {
        let site = self.site_of[block] as usize;
        let new = match self.class(block) {
            Class::Ble => {
                let (cols, rows) = (usize::from(self.device.clb_cols), usize::from(self.device.clb_rows));
                let clb = site / BELS_PER_CLB;
                let (col, row) = (rng.near(clb % cols, range, cols), rng.near(clb / cols, range, rows));
                (row * cols + col) * BELS_PER_CLB + rng.below(BELS_PER_CLB)
            }
            Class::Bram => self.first_bram_site + rng.below(self.first_dsp_site - self.first_bram_site),
            Class::Dsp => self.first_dsp_site + rng.below(self.first_pad - self.first_dsp_site),
            Class::Io => {
                let pads = self.site_pos.len() - self.first_pad;
                let reach = (range * 4).min(pads / 2).max(1);
                let step = rng.below(2 * reach + 1) + pads - reach;
                self.first_pad + (site - self.first_pad + step) % pads
            }
        };
        let other = self.block_at[new];
        let chained = other != NONE && self.chain_of[other as usize] != NONE;
        (self.site_pos[new] != self.site_pos[site] && !chained).then_some(new)
    }

    /// Propone mover el elemento `e` de la lista de móviles (un bloque o, a partir del último, una cadena).
    fn try_move(&mut self, rng: &mut Rng, e: usize, range: usize) -> Option<f64> {
        match e.checked_sub(self.site_of.len()) {
            Some(chain) => {
                let (col, first) = self.chain_candidate(rng, chain, range);
                self.propose_chain(chain, col, first)
            }
            None => {
                let site = self.candidate(rng, e, range)?;
                self.moved.clear();
                self.moved.push((e as u32, self.site_of[e]));
                Some(self.propose(e, site))
            }
        }
    }
    /// Deshace el último movimiento propuesto.
    fn undo(&mut self, e: usize) {
        if e < self.site_of.len() {
            self.revert(e, self.moved[0].1 as usize);
        } else {
            self.revert_chain();
        }
    }

    fn anneal(&mut self, crit: &mut Vec<f32>) {
        let blocks = self.site_of.len();
        let single = (0..blocks).filter(|&b| !self.nets_of.get(b).is_empty() && self.chain_of[b] == NONE);
        let chains = (0..self.chains.len()).flat_map(|c| [blocks + c; CHAIN_ATTEMPTS]);
        let movable: Vec<u32> = single.chain(chains).map(|b| b as u32).collect();
        if movable.is_empty() {
            return;
        }
        let mut rng = Rng(SEED);
        let max_range = usize::from(self.device.clb_cols.max(self.device.clb_rows));
        let mut range = (max_range as f64 / 2.0).max(1.0);

        // Temperatura inicial: fracción de la variación media de movimientos aleatorios (sin aplicarlos).
        let (mut sum, mut n) = (0.0, 0u32);
        for _ in 0..500 {
            let e = movable[rng.below(movable.len())] as usize;
            if let Some(delta) = self.try_move(&mut rng, e, range as usize) {
                sum += delta.abs();
                n += 1;
                self.undo(e);
            }
        }
        let start = (0.25 * sum / f64::from(n.max(1))).max(2.0 * FINAL_TEMPERATURE);
        let steps = (movable.len() * MOVES_PER_BLOCK).max(MIN_MOVES) / TEMPERATURES as usize;
        // Enfriamiento geométrico: `cooling^(TEMPERATURES-1) = final/inicial`.
        let cooling = root(FINAL_TEMPERATURE / start, TEMPERATURES - 1);
        let mut temperature = start;
        for t in 0..TEMPERATURES {
            self.update_criticality(crit, t);
            let mut accepted = 0usize;
            for _ in 0..steps {
                let e = movable[rng.below(movable.len())] as usize;
                let Some(delta) = self.try_move(&mut rng, e, range as usize) else { continue };
                if delta <= 0.0 || rng.unit() < exp_neg(delta / temperature) {
                    self.commit();
                    accepted += 1;
                } else {
                    self.undo(e);
                }
            }
            let rate = accepted as f64 / steps as f64;
            range = (range * (0.56 + rate)).clamp(1.0, max_range as f64);
            temperature *= cooling;
        }
    }

    fn finish(self, netlist: &Netlist, packed: &Packed, hpwl_initial: u64, criticality: Vec<f32>) -> Placement {
        let bel = |ble: &u32| {
            let site = self.site_of[*ble as usize] as usize;
            let [x, y] = self.site_pos[site];
            BelLoc { x: x as u16, y: y as u16, slot: (site % BELS_PER_CLB) as u8 }
        };
        let brams = (self.first_bram..self.first_dsp)
            .map(|b| {
                let site = self.site_of[b] as usize;
                let [x, y] = self.site_pos[site];
                BramLoc { site: site - self.first_bram_site, x: x as u16, y: y as u16 }
            })
            .collect();
        let dsps = (self.first_dsp..self.first_io)
            .map(|b| {
                let site = self.site_of[b] as usize;
                let [x, y] = self.site_pos[site];
                DspLoc { site: site - self.first_dsp_site, x: x as u16, y: y as u16 }
            })
            .collect();
        let bits = netlist
            .ports
            .iter()
            .enumerate()
            .flat_map(|(p, port)| port.nets.iter().enumerate().map(move |(bit, &net)| (p, bit, net)));
        let ios = (self.first_io..)
            .zip(bits)
            .map(|(b, (port, bit, net))| {
                let pad = self.device.pads[self.site_of[b] as usize - self.first_pad];
                IoLoc { port, bit, net, pad: pad.index, x: pad.x, y: pad.y, slot: pad.slot }
            })
            .collect();
        Placement {
            luts: packed.lut_ble.iter().map(bel).collect(),
            dffs: packed.dff_ble.iter().map(bel).collect(),
            brams,
            dsps,
            ios,
            hpwl_initial,
            hpwl_final: self.hpwl(),
            criticality,
        }
    }
}
