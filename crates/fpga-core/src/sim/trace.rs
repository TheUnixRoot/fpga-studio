//! Analizador lógico: captura circular de señales y exportación a VCD.

use super::{GateSim, Simulator};
use crate::bits::Bits;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fmt::Write;

/// Duración de un ciclo en el VCD, en nanosegundos.
const PERIOD: u64 = 10;

#[derive(Debug, Clone)]
struct Channel {
    name: String,
    width: u32,
    /// Posición de su bit 0 dentro de la muestra.
    offset: usize,
    /// Índice en `netlist.signals` del último simulador visto (se comprueba en cada captura).
    index: usize,
}

/// Memoria circular de muestras empaquetadas a nivel de bit. Las muestras son siempre de ciclos **consecutivos**:
/// si entre dos capturas se han ejecutado ciclos sin capturar, la grabación vuelve a empezar. Así ni el visor, que
/// las dibuja una tras otra, ni el VCD muestran como estable un tramo que nadie ha observado.
#[derive(Debug, Clone)]
pub struct Trace {
    channels: Vec<Channel>,
    clocks: Vec<String>,
    capacity: usize,
    words_per_sample: usize,
    cycles: VecDeque<u64>,
    data: VecDeque<u64>,
}

/// Últimas muestras de todas las señales, comprimidas por cambios.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceWindow {
    /// Ciclo de cada muestra: consecutivos y crecientes.
    pub cycles: Vec<u64>,
    pub signals: Vec<TraceSignal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceSignal {
    pub name: String,
    pub width: u32,
    /// `(índice de muestra, valor hexadecimal)` solo donde cambia; la muestra 0 siempre está.
    pub changes: Vec<(usize, String)>,
}

impl Trace {
    /// `signals` son nombres de `netlist.signals` con su ancho. Se conservan las últimas `capacity`
    /// muestras (como mínimo una).
    pub fn new(signals: Vec<(String, u32)>, capacity: usize) -> Trace {
        let mut offset = 0;
        let channels: Vec<Channel> = signals
            .into_iter()
            .map(|(name, width)| {
                let c = Channel { name, width, offset, index: 0 };
                offset += width as usize;
                c
            })
            .collect();
        Trace {
            channels,
            clocks: Vec::new(),
            capacity: capacity.max(1),
            words_per_sample: offset.div_ceil(64),
            cycles: VecDeque::new(),
            data: VecDeque::new(),
        }
    }

    /// Señales que son relojes: como solo se captura una muestra por ciclo, en el VCD se dibujan como
    /// ondas cuadradas. Las que no estén en la captura se añaden.
    pub fn set_clocks(&mut self, names: &[String]) {
        self.clocks = names.to_vec();
    }
    pub fn clocks(&self) -> &[String] {
        &self.clocks
    }

    /// Memoria que ocupa la captura cuando está llena.
    pub fn max_bytes(&self) -> usize {
        self.capacity * (self.words_per_sample + 1) * 8
    }

    /// Captura el estado actual. Repetir un ciclo sustituye la última muestra; retroceder (tras un
    /// `reset()`) o saltarse alguno descarta las anteriores.
    pub fn record(&mut self, sim: &GateSim) {
        let cycle = sim.cycle();
        match self.cycles.back() {
            Some(&last) if last == cycle => self.drop_last(),
            Some(&last) if last.checked_add(1) != Some(cycle) => self.clear(),
            _ => {}
        }
        if self.cycles.len() == self.capacity {
            self.cycles.pop_front();
            self.data.drain(..self.words_per_sample);
        }
        let base = self.data.len();
        self.data.resize(base + self.words_per_sample, 0);
        let signals = &sim.netlist().signals;
        for c in &mut self.channels {
            if signals.get(c.index).is_none_or(|s| s.name != c.name) {
                match sim.signal_index(&c.name) {
                    Some(i) => c.index = i,
                    None => continue,
                }
            }
            for (i, p) in signals[c.index].bits.iter().enumerate().take(c.width as usize) {
                if sim.net(p.net) ^ p.inverted {
                    let bit = c.offset + i;
                    self.data[base + bit / 64] |= 1 << (bit % 64);
                }
            }
        }
        self.cycles.push_back(cycle);
    }

    fn drop_last(&mut self) {
        self.cycles.pop_back();
        self.data.truncate(self.data.len().saturating_sub(self.words_per_sample));
    }
    pub fn clear(&mut self) {
        self.cycles.clear();
        self.data.clear();
    }
    /// Número de muestras disponibles.
    pub fn len(&self) -> usize {
        self.cycles.len()
    }
    pub fn is_empty(&self) -> bool {
        self.cycles.is_empty()
    }
    /// Nombre y ancho de las señales capturadas.
    pub fn signals(&self) -> impl Iterator<Item = (&str, u32)> {
        self.channels.iter().map(|c| (c.name.as_str(), c.width))
    }
    /// Valor de una señal en una muestra (0 = la más antigua).
    pub fn value(&self, sample: usize, signal: usize) -> Option<Bits> {
        self.cycles.get(sample)?;
        let c = self.channels.get(signal)?;
        Some(self.extract(sample, c))
    }

    fn extract(&self, sample: usize, c: &Channel) -> Bits {
        let base = sample * self.words_per_sample;
        let mut v = Bits::zero(c.width);
        for i in 0..c.width {
            let bit = c.offset + i as usize;
            if self.data[base + bit / 64] >> (bit % 64) & 1 == 1 {
                v.set_bit(i, true);
            }
        }
        v
    }

    /// Muestras de `from` en adelante en las que cambia el canal, incluida siempre la primera.
    fn changes<'a>(&'a self, c: &'a Channel, from: usize) -> impl Iterator<Item = (usize, Bits)> + 'a {
        let mut last = None;
        (from..self.len()).filter_map(move |s| {
            let v = self.extract(s, c);
            if last.as_ref() == Some(&v) {
                return None;
            }
            last = Some(v.clone());
            Some((s, v))
        })
    }

    /// Las últimas `samples` muestras de cada señal.
    pub fn window(&self, samples: usize) -> TraceWindow {
        self.window_of(samples, 0..self.channels.len())
    }

    /// Las últimas `samples` muestras de las señales `picked` (índices en [`Trace::signals`]).
    pub fn window_of(&self, samples: usize, picked: impl IntoIterator<Item = usize>) -> TraceWindow {
        let from = self.len().saturating_sub(samples);
        TraceWindow {
            cycles: self.cycles.range(from..).copied().collect(),
            signals: picked
                .into_iter()
                .filter_map(|i| self.channels.get(i))
                .map(|c| TraceSignal {
                    name: c.name.clone(),
                    width: c.width,
                    changes: self.changes(c, from).map(|(s, v)| (s - from, v.to_hex())).collect(),
                })
                .collect(),
        }
    }

    /// Volcado VCD estándar. El ciclo `n` ocupa `[10n, 10n + 10)` ns: en `10n` sube el reloj y aparecen
    /// los valores capturados tras ese ciclo, y en `10n + 5` baja.
    pub fn to_vcd(&self, module: &str) -> String {
        let extra = self.clocks.iter().filter(|n| !self.channels.iter().any(|c| c.name == **n));
        let extra: Vec<Channel> = extra.map(|n| Channel { name: n.clone(), width: 1, offset: 0, index: 0 }).collect();
        let all: Vec<&Channel> = extra.iter().chain(self.channels.iter().filter(|c| c.width > 0)).collect();
        let is_clock = |c: &Channel| c.width == 1 && self.clocks.contains(&c.name);

        let mut out =
            concat!("$date\n    fpga-studio\n$end\n$version\n    fpga-studio ", env!("CARGO_PKG_VERSION"), "\n$end\n")
                .to_string();
        out.push_str("$timescale 1ns $end\n");
        declare(&mut out, module, &all);
        out.push_str("$enddefinitions $end\n");

        let (clocks, data): (Vec<usize>, Vec<usize>) = (0..all.len()).partition(|&i| is_clock(all[i]));
        let mut last: Vec<Option<Bits>> = vec![None; all.len()];
        for (s, &cycle) in self.cycles.iter().enumerate() {
            let time = cycle.saturating_mul(PERIOD);
            let _ = writeln!(out, "#{time}");
            if s == 0 {
                out.push_str("$dumpvars\n");
            }
            for &c in &clocks {
                let _ = writeln!(out, "1{}", code(c));
            }
            for &id in &data {
                let v = self.extract(s, all[id]);
                if last[id].as_ref() == Some(&v) {
                    continue;
                }
                if v.width() == 1 {
                    let _ = writeln!(out, "{}{}", v.to_bin(), code(id));
                } else {
                    let bin = v.to_bin();
                    let digits = bin.trim_start_matches('0');
                    let _ = writeln!(out, "b{} {}", if digits.is_empty() { "0" } else { digits }, code(id));
                }
                last[id] = Some(v);
            }
            if s == 0 {
                out.push_str("$end\n");
            }
            if !clocks.is_empty() {
                let _ = writeln!(out, "#{}", time.saturating_add(PERIOD / 2));
                for &c in &clocks {
                    let _ = writeln!(out, "0{}", code(c));
                }
            }
        }
        if let Some(&last) = self.cycles.back() {
            let _ = writeln!(out, "#{}", last.saturating_add(1).saturating_mul(PERIOD));
        }
        out
    }
}

/// Declara las variables, abriendo un ámbito por cada nivel de la jerarquía (`u_alu.result`).
fn declare(out: &mut String, module: &str, channels: &[&Channel]) {
    let mut vars: Vec<(Vec<String>, usize)> = Vec::new();
    for (id, c) in channels.iter().enumerate() {
        let mut path = vec![sanitize(module)];
        path.extend(c.name.split('.').map(sanitize));
        vars.push((path, id));
    }
    // Orden estable: las señales de cada ámbito quedan contiguas y antes que sus hijos.
    vars.sort_by(|a, b| a.0[..a.0.len() - 1].cmp(&b.0[..b.0.len() - 1]));
    let _ = writeln!(out, "$scope module {} $end", sanitize(module));
    let mut open = 1;
    let mut current: Vec<String> = vec![sanitize(module)];
    let mut used = HashSet::new();
    for (mut path, id) in vars {
        let Some(mut leaf) = path.pop() else { continue };
        let common = path.iter().zip(&current).take_while(|(a, b)| a == b).count();
        while open > common {
            out.push_str("$upscope $end\n");
            open -= 1;
        }
        if path != current {
            used.clear();
        }
        for scope in &path[common..] {
            let _ = writeln!(out, "$scope module {scope} $end");
            open += 1;
        }
        // Dos nombres distintos pueden coincidir al sustituir los caracteres no admitidos.
        while !used.insert(leaf.clone()) {
            leaf = format!("{leaf}_{id}");
        }
        let width = channels[id].width;
        if width == 1 {
            let _ = writeln!(out, "$var wire 1 {} {leaf} $end", code(id));
        } else {
            let _ = writeln!(out, "$var wire {width} {} {leaf} [{}:0] $end", code(id), width - 1);
        }
        current = path;
    }
    for _ in 0..open {
        out.push_str("$upscope $end\n");
    }
}

/// Identificador VCD: número en base 94 con los caracteres ASCII imprimibles.
fn code(mut n: usize) -> String {
    let mut s = String::new();
    loop {
        s.push((b'!' + (n % 94) as u8) as char);
        n /= 94;
        if n == 0 {
            return s;
        }
        n -= 1;
    }
}

/// Identificador válido en VCD: letras, dígitos, `_` y `$` (este último nunca al principio).
fn sanitize(name: &str) -> String {
    let ok = |(i, c): (usize, char)| {
        let valid = c.is_ascii_alphanumeric() && (i > 0 || !c.is_ascii_digit()) || c == '_' || (c == '$' && i > 0);
        if valid {
            c
        } else {
            '_'
        }
    };
    let s: String = name.chars().enumerate().map(ok).collect();
    if s.is_empty() {
        "_".into()
    } else {
        s
    }
}
