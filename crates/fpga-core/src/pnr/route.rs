//! Rutado global sobre la rejilla de *tiles* con congestión negociada (PathFinder).
//!
//! Los nodos son *tiles* y las aristas, los canales entre vecinos (con `channel_capacity` pistas). Cada
//! net se ruta como un árbol; en cada iteración solo se rehacen los que pasan por canales saturados.

use super::{Congestion, PnrError, Route, RouteSink};
use crate::device::Device;
use crate::netlist::NetId;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const MAX_ITERATIONS: u32 = 30;
/// Coste de un canal libre (coma fija).
const UNIT: u64 = 256;
/// Tope del coste de un canal: evita desbordamientos sin perder capacidad de negociación.
const MAX_COST: u64 = UNIT << 16;
const MAX_PRESSURE: u64 = UNIT << 12;
/// Tope global de nodos explorados: acota el tiempo con diseños patológicos.
const MAX_EXPANSIONS: u64 = 25_000_000;
const NONE: u32 = u32::MAX;

pub(super) struct Request {
    pub net: NetId,
    pub source: (u16, u16),
    /// *Tiles* de destino distintos con su criticidad (0..=1), en orden creciente.
    pub sinks: Vec<((u16, u16), f32)>,
}

pub(super) struct Routed {
    pub routes: Vec<Route>,
    pub congestion: Congestion,
    pub iterations: u32,
}

/// Nodo de un árbol: *tile*, posición del padre en el árbol, canal de llegada y profundidad.
#[derive(Clone, Copy)]
struct TreeNode {
    tile: u32,
    parent: u32,
    channel: u32,
    depth: u32,
}

struct Router {
    width: usize,
    /// Hasta 4 vecinos `(tile, canal)` por *tile*.
    neighbours: Vec<Vec<(u32, u32)>>,
    /// Canales horizontales; los verticales van a continuación.
    horizontal: usize,
    capacity: u32,
    usage: Vec<u32>,
    history: Vec<u64>,
    /// Penalización por sobreuso en esta iteración, en unidades de `UNIT`.
    pressure: u64,
    // Memoria de trabajo de la búsqueda, válida si el sello coincide.
    stamp: Vec<u32>,
    clock: u32,
    expansions: u64,
    best: Vec<u64>,
    came: Vec<(u32, u32)>,
    /// Posición del *tile* en el árbol en curso.
    in_tree: Vec<u32>,
    heap: BinaryHeap<Reverse<(u64, u64, u32)>>,
}

impl Router {
    fn new(device: &Device) -> Self {
        let (w, h) = (usize::from(device.width), usize::from(device.height));
        let horizontal = (w - 1) * h;
        let channels = horizontal + w * (h - 1);
        let mut neighbours = vec![Vec::with_capacity(4); w * h];
        let mut link = |a: usize, b: usize, channel: usize| {
            neighbours[a].push((b as u32, channel as u32));
            neighbours[b].push((a as u32, channel as u32));
        };
        for y in 0..h {
            for x in 0..w {
                if x + 1 < w {
                    link(y * w + x, y * w + x + 1, y * (w - 1) + x);
                }
                if y + 1 < h {
                    link(y * w + x, (y + 1) * w + x, horizontal + y * w + x);
                }
            }
        }
        Router {
            width: w,
            neighbours,
            horizontal,
            capacity: u32::from(device.channel_capacity),
            usage: vec![0; channels],
            history: vec![0; channels],
            pressure: UNIT / 2,
            stamp: vec![0; w * h],
            clock: 0,
            expansions: 0,
            best: vec![0; w * h],
            came: vec![(NONE, NONE); w * h],
            in_tree: vec![NONE; w * h],
            heap: BinaryHeap::new(),
        }
    }

    fn tile(&self, (x, y): (u16, u16)) -> u32 {
        (usize::from(y) * self.width + usize::from(x)) as u32
    }

    fn coords(&self, tile: u32) -> (u16, u16) {
        ((tile as usize % self.width) as u16, (tile as usize / self.width) as u16)
    }

    fn distance(&self, a: u32, b: u32) -> u32 {
        let (a, b) = (self.coords(a), self.coords(b));
        u32::from(a.0.abs_diff(b.0)) + u32::from(a.1.abs_diff(b.1))
    }

    fn channel_cost(&self, c: u32) -> u64 {
        let c = c as usize;
        let over = u64::from((self.usage[c] + 1).saturating_sub(self.capacity));
        let present = UNIT + over * self.pressure;
        ((UNIT + self.history[c]) * present / UNIT).min(MAX_COST)
    }

    /// Ruta un net entero sumando su uso a los canales. `crit` pondera longitud frente a congestión.
    fn route_net(&mut self, r: &Request) -> Vec<TreeNode> {
        let source = self.tile(r.source);
        let mut tree = vec![TreeNode { tile: source, parent: NONE, channel: NONE, depth: 0 }];
        self.in_tree[source as usize] = 0;
        // Primero los sumideros críticos (camino directo) y después los más cercanos.
        let mut order: Vec<(u32, u32, u32)> = r
            .sinks
            .iter()
            .map(|&(t, c)| {
                // Un mínimo no nulo evita rodeos absurdos en conexiones no críticas.
                let c = (c * c * 240.0) as u32;
                (240 - c.clamp(24, 240), self.distance(source, self.tile(t)), self.tile(t))
            })
            .collect();
        order.sort_unstable();
        for (slack, _, target) in order {
            if self.in_tree[target as usize] == NONE {
                self.connect(&mut tree, target, u64::from(240 - slack));
            }
        }
        for n in &tree {
            self.in_tree[n.tile as usize] = NONE;
        }
        tree
    }

    /// A* desde todo el árbol hasta `target`; añade la rama encontrada.
    fn connect(&mut self, tree: &mut Vec<TreeNode>, target: u32, crit: u64) {
        self.clock += 1;
        self.heap.clear();
        // Sembrar la búsqueda con un árbol grande también cuesta, aunque el destino esté al lado.
        self.expansions += tree.len() as u64 / 4;
        for n in tree.iter() {
            let t = n.tile as usize;
            let g = crit * u64::from(n.depth);
            self.stamp[t] = self.clock;
            self.best[t] = g;
            self.heap.push(Reverse((g + u64::from(self.distance(n.tile, target)) * UNIT, u64::MAX - g, n.tile)));
        }
        while let Some(Reverse((_, neg_g, tile))) = self.heap.pop() {
            let t = tile as usize;
            let g = self.best[t];
            if u64::MAX - neg_g != g {
                continue;
            }
            if tile == target {
                break;
            }
            self.expansions += 1;
            for k in 0..self.neighbours[t].len() {
                let (next, channel) = self.neighbours[t][k];
                let i = next as usize;
                if self.in_tree[i] != NONE {
                    continue;
                }
                let cost = ((UNIT - crit) * self.channel_cost(channel) + crit * UNIT) / UNIT;
                let ng = g + cost;
                if self.stamp[i] != self.clock || ng < self.best[i] {
                    self.stamp[i] = self.clock;
                    self.best[i] = ng;
                    self.came[i] = (tile, channel);
                    let f = ng + u64::from(self.distance(next, target)) * UNIT;
                    // A igual coste estimado se explora antes el nodo más avanzado.
                    self.heap.push(Reverse((f, u64::MAX - ng, next)));
                }
            }
        }
        let mut branch = Vec::new();
        let mut at = target;
        while self.in_tree[at as usize] == NONE {
            let (from, channel) = self.came[at as usize];
            branch.push((at, channel));
            at = from;
        }
        let mut parent = self.in_tree[at as usize];
        for (tile, channel) in branch.into_iter().rev() {
            let depth = tree[parent as usize].depth + 1;
            tree.push(TreeNode { tile, parent, channel, depth });
            self.usage[channel as usize] += 1;
            parent = tree.len() as u32 - 1;
            self.in_tree[tile as usize] = parent;
        }
    }

    fn overused(&self) -> usize {
        self.usage.iter().filter(|&&u| u > self.capacity).count()
    }

    fn is_congested(&self, tree: &[TreeNode]) -> bool {
        tree.iter().any(|n| n.channel != NONE && self.usage[n.channel as usize] > self.capacity)
    }

    fn congestion(&self, capacity: u16) -> Congestion {
        let rows = |v: &[u32], w: usize| -> Vec<Vec<u16>> {
            v.chunks(w).map(|r| r.iter().map(|&u| u.min(u32::from(u16::MAX)) as u16).collect()).collect()
        };
        let percent = |u: f64| 100.0 * u / f64::from(capacity.max(1));
        let total: u64 = self.usage.iter().map(|&u| u64::from(u)).sum();
        Congestion {
            horizontal: rows(&self.usage[..self.horizontal], self.width - 1),
            vertical: rows(&self.usage[self.horizontal..], self.width),
            capacity,
            max_percent: percent(f64::from(self.usage.iter().copied().max().unwrap_or(0))),
            avg_percent: percent(total as f64 / self.usage.len().max(1) as f64),
        }
    }

    fn export(&self, r: &Request, tree: &[TreeNode]) -> Route {
        let segments = tree
            .iter()
            .filter_map(|n| tree.get(n.parent as usize).map(|p| (self.coords(p.tile), self.coords(n.tile))))
            .collect();
        let mut depth: Vec<((u16, u16), u32)> = tree.iter().map(|n| (self.coords(n.tile), n.depth)).collect();
        depth.sort_unstable();
        let sinks = r
            .sinks
            .iter()
            .filter_map(|&(t, _)| {
                let i = depth.binary_search_by_key(&t, |d| d.0).ok()?;
                Some(RouteSink { x: t.0, y: t.1, hops: depth[i].1 })
            })
            .collect();
        Route { net: r.net, source: r.source, segments, sinks }
    }
}

pub(super) fn route(device: &Device, requests: &[Request]) -> Result<Routed, PnrError> {
    let mut router = Router::new(device);
    let mut trees: Vec<Vec<TreeNode>> = vec![Vec::new(); requests.len()];
    // Los nets más críticos eligen primero.
    let mut order: Vec<usize> = (0..requests.len()).collect();
    let urgency = |r: &Request| r.sinks.iter().map(|s| s.1).fold(0f32, f32::max);
    order.sort_by(|&a, &b| urgency(&requests[b]).total_cmp(&urgency(&requests[a])).then(a.cmp(&b)));
    let mut iterations = 0;
    loop {
        iterations += 1;
        for &i in &order {
            if iterations > 1 {
                if !router.is_congested(&trees[i]) {
                    continue;
                }
                for n in trees[i].iter().filter(|n| n.channel != NONE) {
                    router.usage[n.channel as usize] -= 1;
                }
            }
            trees[i] = router.route_net(&requests[i]);
        }
        let overused = router.overused();
        if overused == 0 {
            break;
        }
        if iterations == MAX_ITERATIONS || router.expansions > MAX_EXPANSIONS {
            return Err(PnrError::Unroutable {
                device: device.name.to_string(),
                congested_channels: overused,
                max_usage: router.usage.iter().copied().max().unwrap_or(0),
                capacity: router.capacity,
                iterations,
            });
        }
        for (h, &u) in router.history.iter_mut().zip(&router.usage) {
            *h += u64::from(u.saturating_sub(router.capacity)) * UNIT / 4;
        }
        router.pressure = (router.pressure * 8 / 5).min(MAX_PRESSURE);
    }
    let routes = requests.iter().zip(&trees).map(|(r, t)| router.export(r, t)).collect();
    Ok(Routed { routes, congestion: router.congestion(device.channel_capacity), iterations })
}
