//! Pruebas funcionales: se importa, se mapea a LUT4/DFF/BRAM y se simula la netlist física frente a un
//! modelo de referencia escrito en Rust.

use super::*;
use crate::netlist::{CombCell, Netlist};
use crate::techmap::{map_to_netlist, Goal};
use serde_json::{json, Value};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/yosys/", $name, ".json"))
    };
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 >> 11
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bits(&mut self, w: u32) -> u64 {
        self.next() & ((1 << w) - 1)
    }
    fn chance(&mut self, one_in: u64) -> bool {
        self.below(one_in) == 0
    }
}

/// Simulador mínimo de la netlist física, por flancos.
struct Sim {
    nl: Netlist,
    order: Vec<CombCell>,
    v: Vec<bool>,
    /// Último estado estable: lo que ven los registros en el flanco.
    prev: Vec<bool>,
    mem: Vec<Vec<u32>>,
    diags: Vec<Diagnostic>,
}

impl Sim {
    fn new(json: &str) -> Sim {
        Self::with_goal(json, Goal::Speed)
    }
    fn with_goal(json: &str, goal: Goal) -> Sim {
        let (d, diags) = import_yosys(json, None).unwrap_or_else(|e| panic!("no importa: {}", show(&e)));
        let nl = map_to_netlist(&d, goal).expect("mapea");
        let order = nl.topo_order().expect("acíclica");
        let mut v = vec![false; nl.num_nets as usize];
        v[1] = true;
        for f in &nl.dffs {
            v[f.q as usize] = f.init;
        }
        let mem = nl.brams.iter().map(|b| b.init_data.clone()).collect();
        let mut s = Sim { nl, order, prev: v.clone(), v, mem, diags };
        s.comb();
        s.prev = s.v.clone();
        s.settle();
        s
    }
    fn word(v: &[bool], nets: &[u32]) -> u64 {
        nets.iter().enumerate().fold(0, |a, (i, &n)| a | u64::from(v[n as usize]) << i)
    }
    fn comb(&mut self) {
        for _ in 0..20 {
            let mut changed = false;
            for c in &self.order {
                match *c {
                    CombCell::Lut(i) => {
                        let l = &self.nl.luts[i];
                        let y = l.eval(Self::word(&self.v, &l.inputs) as usize);
                        changed |= std::mem::replace(&mut self.v[l.output as usize], y) != y;
                    }
                    CombCell::BramRead { bram, port } => {
                        let r = &self.nl.brams[bram].read_ports[port];
                        let w = self.mem[bram].get(Self::word(&self.v, &r.addr) as usize).copied().unwrap_or(0);
                        for (b, &n) in r.data.iter().enumerate() {
                            changed |= std::mem::replace(&mut self.v[n as usize], w >> b & 1 == 1) != (w >> b & 1 == 1);
                        }
                    }
                    _ => unreachable!("sin opciones no se usan recursos dedicados"),
                }
            }
            if !changed {
                return;
            }
        }
        panic!("no se estabiliza");
    }
    fn settle(&mut self) {
        for _ in 0..50 {
            self.comb();
            let (prev, now) = (&self.prev, self.v.clone());
            let rises = |c: u32| !prev[c as usize] && now[c as usize];
            for f in &self.nl.dffs {
                if f.rst.is_some_and(|r| now[r as usize]) {
                    self.v[f.q as usize] = f.rst_val;
                } else if rises(f.clk) {
                    self.v[f.q as usize] = prev[f.d as usize];
                }
            }
            let mut written = false;
            for (b, m) in self.nl.brams.iter().zip(&mut self.mem) {
                for r in &b.read_ports {
                    if r.clk.is_some_and(rises) {
                        let w = m.get(Self::word(prev, &r.addr) as usize).copied().unwrap_or(0);
                        r.data.iter().enumerate().for_each(|(i, &n)| self.v[n as usize] = w >> i & 1 == 1);
                    }
                }
                if let Some(w) = b.write_port.as_ref().filter(|w| rises(w.clk) && prev[w.en as usize]) {
                    if let Some(x) = m.get_mut(Self::word(prev, &w.addr) as usize) {
                        *x = Self::word(prev, &w.data) as u32;
                        written = true;
                    }
                }
            }
            let stable = self.v == now && !written;
            self.prev = now;
            if stable {
                return;
            }
        }
        panic!("no se estabiliza");
    }
    fn set(&mut self, port: &str, value: u64) {
        let nets = self.nl.port(port).unwrap_or_else(|| panic!("puerto {port}")).nets.clone();
        nets.iter().enumerate().for_each(|(i, &n)| self.v[n as usize] = value >> i & 1 == 1);
        self.settle();
    }
    fn get(&self, port: &str) -> u64 {
        Self::word(&self.v, &self.nl.port(port).unwrap_or_else(|| panic!("puerto {port}")).nets)
    }
    fn signal(&self, name: &str) -> Option<u64> {
        let s = self.nl.signals.iter().find(|s| s.name == name)?;
        Some(s.bits.iter().enumerate().fold(0, |a, (i, p)| a | u64::from(self.v[p.net as usize] ^ p.inverted) << i))
    }
    fn pulse(&mut self, clk: &str) {
        self.set(clk, 1);
        self.set(clk, 0);
    }
}

fn show(e: &[Diagnostic]) -> String {
    e.iter().map(|d| d.to_string()).collect::<Vec<_>>().join("\n")
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code.as_str()).collect()
}

/// Módulo con una sola celda cuyos puertos salen directamente al exterior. Las entradas de ancho 0 se omiten.
fn single(kind: &str, params: Value, ins: &[(&str, usize)], outs: &[(&str, usize)]) -> Value {
    let mut id = 2;
    let (mut ports, mut conns) = (json!({}), json!({}));
    for (list, dir) in [(ins, "input"), (outs, "output")] {
        for &(p, w) in list {
            let bits: Vec<u64> = (id..id + w as u64).collect();
            id += w as u64;
            ports[p] = json!({"direction": dir, "bits": bits});
            conns[p] = json!(bits);
        }
    }
    json!({"modules": {"m": {"ports": ports, "cells": {"u": {"type": kind, "parameters": params, "connections": conns}}}}})
}

fn err(json: &str) -> Vec<Diagnostic> {
    let e = import_yosys(json, None).map(|_| ()).expect_err("debe fallar");
    assert!(e.iter().any(Diagnostic::is_error) && e.iter().all(|d| d.stage == Stage::Yosys));
    e
}

// --- Diseños reales sintetizados con Yosys ---

#[test]
fn counter_all_flows() {
    for (json, goal) in [
        (fixture!("counter.ice40"), Goal::Speed),
        (fixture!("counter.lut4"), Goal::Area),
        (fixture!("counter.word"), Goal::Speed),
        (fixture!("counter.gates"), Goal::Speed),
    ] {
        let mut s = Sim::with_goal(json, goal);
        assert_eq!(codes(&s.diags), Vec::<&str>::new());
        let mut r = Rng(0x1234_5678_9abc);
        s.set("rst_n", 1);
        s.set("rst_n", 0);
        assert_eq!((s.get("count"), s.get("div")), (5, 9));
        let (mut count, mut div, mut shadow) = (5, 9u64, 0);
        s.set("rst_n", 1);
        for _ in 0..600 {
            let (en, load, srst, din) = (r.below(4) > 0, r.chance(9), r.chance(11), r.bits(8));
            for (p, v) in [("en", en as u64), ("load", load as u64), ("srst", srst as u64), ("din", din)] {
                s.set(p, v);
            }
            assert_eq!(s.get("carry"), (en && count == 255) as u64);
            s.set("clk", 1);
            (count, div) = (
                if load { din } else { (count + en as u64) & 255 },
                if srst { 3 } else { div.wrapping_sub(en as u64) & 15 },
            );
            assert_eq!((s.get("count"), s.get("div"), s.get("shadow")), (count, div, shadow));
            assert_eq!(s.signal("count"), Some(count));
            s.set("clk", 0);
            shadow = (count ^ div >> 3) & 1;
            assert_eq!(s.get("shadow"), shadow);
            if r.chance(40) {
                s.set("rst_n", 0);
                count = 5;
                assert_eq!(s.get("count"), 5);
                s.set("rst_n", 1);
            }
        }
    }
}

fn alu_model(op: u64, a: u64, b: u64) -> (u64, u64) {
    let sx = |v: u64, w: u32| ((v as i64) << (64 - w)) >> (64 - w);
    let (sa, sb) = (sx(a, 6), sx(b, 6));
    let y = match op {
        0 => a + b,
        1 => a.wrapping_sub(b),
        2 => a & b,
        3 => a | b,
        4 => a ^ b,
        5 => !(a ^ b),
        6 => a << (b & 7),
        7 => a >> (b & 15),
        8 => (sa >> (b & 15)) as u64,
        9 => (sx(a & 7, 3) * sx(b & 7, 3)) as u64,
        10 => (a & 7) * (b & 7),
        11 => u64::from(a.count_ones() & 1) << 3 | u64::from(b != 0) << 2 | u64::from(a == 63) << 1 | u64::from(b == 0),
        12 => a.wrapping_neg(),
        13 => a >> (b & 7) & 7,
        _ => 0,
    };
    (y & 63, u64::from(sa < sb) << 2 | u64::from(a <= b) << 1 | u64::from(a == b))
}

#[test]
fn alu_all_flows() {
    for (json, goal) in [
        (fixture!("alu.ice40"), Goal::Speed),
        (fixture!("alu.lut4"), Goal::Speed),
        (fixture!("alu.word"), Goal::Area),
        (fixture!("alu.gates"), Goal::Speed),
    ] {
        let mut s = Sim::with_goal(json, goal);
        let mut r = Rng(77);
        for i in 0..3000u64 {
            let (op, a, b) = (i % 16, r.bits(6), r.bits(6));
            for (p, v) in [("op", op), ("a", a), ("b", b)] {
                s.set(p, v);
            }
            let (y, cmp) = alu_model(op, a, b);
            assert_eq!((s.get("y"), s.get("cmp"), s.get("zero")), (y, cmp, (y == 0) as u64), "op {op} a {a} b {b}");
        }
    }
}

#[test]
fn fsm_all_flows() {
    for json in [fixture!("fsm.ice40"), fixture!("fsm.lut4"), fixture!("fsm.word"), fixture!("fsm.gates")] {
        let mut s = Sim::new(json);
        let mut r = Rng(99);
        let (mut state, mut found, mut hits) = (0usize, 0, 0);
        for _ in 0..1500 {
            let (din, srst) = (r.bits(1), r.chance(25));
            if r.chance(20) {
                s.set("arst", 1);
                state = 0;
                assert_eq!(s.get("st"), 0);
                s.set("arst", 0);
            }
            s.set("din", din);
            s.set("srst", srst as u64);
            s.pulse("clk");
            let next = [[0, 1], [2, 1], [0, 3], [2, 4], [2, 1]][state][din as usize];
            (state, found) = (next, (next == 4) as u64);
            hits = if srst { 0 } else { (hits + found) & 7 };
            assert_eq!((s.get("st"), s.get("found"), s.get("hits")), (state as u64, found, hits));
        }
        assert!(found < 2);
    }
}

#[test]
fn ram_and_rom_flows() {
    for json in [fixture!("ram.ice40"), fixture!("ram.word"), fixture!("ram.collect")] {
        let mut s = Sim::new(json);
        assert!(!s.nl.brams.is_empty());
        let rom: Vec<u64> = (0..32).map(|i| ((i * i) ^ 0x5a) & 255).collect();
        let mut mem: Vec<u64> = (0..32).map(|i| (i * 7 + 1) & 255).collect();
        let (mut r, mut rd, mut started) = (Rng(5), 0, false);
        for _ in 0..1500 {
            let (we, re, wa, ra, wd) = (r.bits(2), r.bits(1), r.bits(5) as usize, r.bits(5) as usize, r.bits(8));
            for (p, v) in [("we", we), ("re", re), ("wa", wa as u64), ("ra", ra as u64), ("wd", wd)] {
                s.set(p, v);
            }
            s.pulse("clk");
            if re == 1 {
                (rd, started) = (mem[ra], true);
            }
            let mask = [0, 0x0f, 0xf0, 0xff][we as usize];
            mem[wa] = mem[wa] & !mask | wd & mask;
            assert_eq!(s.get("rom_q"), rom[ra]);
            if started {
                assert_eq!(s.get("rd"), rd);
            }
        }
    }
    let names: Vec<String> = Sim::new(fixture!("ram.word")).nl.memories.iter().map(|m| m.name.clone()).collect();
    assert_eq!(names, ["mem", "rom"]);
}

#[test]
fn register_file_flows() {
    for json in [fixture!("regs.ice40"), fixture!("regs.lut4"), fixture!("regs.word"), fixture!("regs.gates")] {
        let mut s = Sim::new(json);
        let (mut file, mut r) = ([12, 11, 10, 9], Rng(31));
        for _ in 0..800 {
            let (rst, we, wa, ra, wd) = (r.chance(6), r.bits(1), r.bits(2) as usize, r.bits(2) as usize, r.bits(4));
            for (p, v) in [("rst", rst as u64), ("we", we), ("wa", wa as u64), ("ra", ra as u64), ("wd", wd)] {
                s.set(p, v);
            }
            assert_eq!(s.get("qa"), file[ra]);
            s.pulse("clk");
            if we == 1 {
                file[wa] = wd;
            }
            assert_eq!((s.get("qa"), s.get("qb")), (file[ra], if rst { 6 } else { file[ra] }));
        }
    }
}

#[test]
fn latch_flows() {
    for json in [fixture!("latch.ice40"), fixture!("latch.lut4"), fixture!("latch.word"), fixture!("latch.gates")] {
        let mut s = Sim::new(json);
        assert_eq!(codes(&s.diags), ["LATCH"]);
        assert_eq!(s.nl.luts.iter().filter(|l| l.latch).count(), 6);
        let (mut q, mut l, mut t, mut r) = (0u64, 0, 0, Rng(8));
        let (mut en, mut rst, mut d) = (0, 0, 0);
        for _ in 0..1500 {
            match r.below(4) {
                0 => en ^= 1,
                1 => rst = r.chance(4) as u64,
                _ => d = r.bits(4),
            }
            for (p, v) in [("en", en), ("rst", rst), ("d", d)] {
                s.set(p, v);
            }
            if en == 1 {
                q = d;
                t = if q >> 3 == 1 { (d & 7 == 7) as u64 } else { u64::from(d.count_ones() & 1) };
            }
            if rst == 1 {
                l = 0;
            } else if en == 0 {
                l = (d ^ d >> 1) & 1;
            }
            assert_eq!((s.get("q"), s.get("r"), s.get("s")), (q, l, t));
        }
    }
}

#[test]
fn hierarchy_is_flattened() {
    for json in [fixture!("hier.ice40"), fixture!("hier.lut4"), fixture!("hier.word"), fixture!("hier.gates")] {
        let mut s = Sim::new(json);
        let (mut q, mut r) = (0, Rng(3));
        for _ in 0..300 {
            let (en, rst) = (r.bits(1), r.chance(30));
            s.set("en", en);
            s.set("rst", rst as u64);
            assert_eq!(s.get("wrap"), (en == 1 && q == 15) as u64);
            s.pulse("clk");
            q = if rst { 0 } else { (q + en) & 15 };
            assert_eq!(s.get("q"), q);
        }
        // `synth_ice40` ya entrega la jerarquía plana.
        assert_eq!(s.signal("hi.b1.q").or(s.signal("hi.q").map(|v| v >> 1)), Some(q >> 3));
    }
    let (d, _) = import_yosys(fixture!("hier.word"), Some("cnt2")).expect("otro top");
    assert_eq!((d.name.as_str(), d.regs.len(), d.ports.len()), ("cnt2", 2, 5));
}

// --- Semántica de cada celda, con JSON sintético ---

/// Banco para biestables de un bit: cambia una entrada cada vez y compara con `step(prev, now, q)`.
fn check_ff(kind: &str, ins: &[&str], step: impl Fn(&dyn Fn(&str) -> bool, bool, bool) -> bool) {
    let ports: Vec<(&str, usize)> = ins.iter().map(|&p| (p, 1)).collect();
    let mut s = Sim::new(&single(kind, json!({}), &ports, &[("Q", 1)]).to_string());
    let mut vals = vec![false; ins.len()];
    let mut r = Rng(0xfeed_beef);
    let mut q = false;
    let mut hits = [0; 2];
    // Estado inicial: los niveles activos con todas las entradas a 0 ya actúan.
    q = step(&|_| false, q, false);
    for i in 0..600 {
        assert_eq!(s.get("Q") == 1, q, "{kind}, paso {i}: {ins:?} = {vals:?}");
        hits[q as usize] += 1;
        // La primera entrada (el reloj o la habilitación) cambia la mitad de las veces.
        let k = if r.chance(2) { 0 } else { r.below(ins.len() as u64) as usize };
        vals[k] ^= true;
        s.set(ins[k], vals[k] as u64);
        q = step(&|p| ins.iter().position(|x| *x == p).is_some_and(|i| vals[i]), q, k == 0);
    }
    assert!(hits.iter().all(|&h| h > 20), "{kind}: la prueba no ejercita ambos valores: {hits:?}");
}

#[test]
fn sb_dff_family() {
    for neg in [false, true] {
        for en in [false, true] {
            for rst in ["", "SR", "R", "SS", "S"] {
                let kind = format!("SB_DFF{}{}{rst}", if neg { "N" } else { "" }, if en { "E" } else { "" });
                let port = rst.get(..1).map(|p| if rst.starts_with("SR") || p == "R" { "R" } else { "S" });
                let mut ins = vec!["C", "D"];
                ins.extend(en.then_some("E"));
                ins.extend(port);
                let sync = rst.len() == 2;
                check_ff(&kind, &ins, |v, q, clk| {
                    let edge = clk && v("C") != neg;
                    let r = port.is_some_and(v);
                    match () {
                        _ if r && !sync => port == Some("S"),
                        _ if edge && (!en || v("E")) => {
                            if r {
                                port == Some("S")
                            } else {
                                v("D")
                            }
                        }
                        _ => q,
                    }
                });
            }
        }
    }
}

#[test]
fn gate_level_ff_and_latch_family() {
    let on = |v: bool, pol: char| v == (pol == 'P');
    let pols = ['N', 'P'];
    for c in pols {
        check_ff(&format!("$_DFF_{c}_"), &["C", "D"], |v, q, k| if k && on(v("C"), c) { v("D") } else { q });
        check_ff(&format!("$_DLATCH_{c}_"), &["E", "D"], |v, q, _| if on(v("E"), c) { v("D") } else { q });
        for e in pols {
            check_ff(&format!("$_DFFE_{c}{e}_"), &["C", "D", "E"], |v, q, k| {
                if k && on(v("C"), c) && on(v("E"), e) {
                    v("D")
                } else {
                    q
                }
            });
        }
        for r in pols {
            for x in ['0', '1'] {
                let val = x == '1';
                check_ff(&format!("$_DLATCH_{c}{r}{x}_"), &["E", "D", "R"], |v, q, _| {
                    if on(v("R"), r) {
                        val
                    } else if on(v("E"), c) {
                        v("D")
                    } else {
                        q
                    }
                });
                check_ff(&format!("$_DFF_{c}{r}{x}_"), &["C", "D", "R"], |v, q, k| {
                    if on(v("R"), r) {
                        val
                    } else if k && on(v("C"), c) {
                        v("D")
                    } else {
                        q
                    }
                });
                check_ff(&format!("$_SDFF_{c}{r}{x}_"), &["C", "D", "R"], |v, q, k| match k && on(v("C"), c) {
                    true => {
                        if on(v("R"), r) {
                            val
                        } else {
                            v("D")
                        }
                    }
                    false => q,
                });
                for e in pols {
                    let ins = ["C", "D", "R", "E"];
                    check_ff(&format!("$_DFFE_{c}{r}{x}{e}_"), &ins, |v, q, k| {
                        if on(v("R"), r) {
                            val
                        } else if k && on(v("C"), c) && on(v("E"), e) {
                            v("D")
                        } else {
                            q
                        }
                    });
                    for ce in [false, true] {
                        let fam = if ce { "SDFFCE" } else { "SDFFE" };
                        check_ff(&format!("$_{fam}_{c}{r}{x}{e}_"), &ins, |v, q, k| {
                            let (rst, en) = (on(v("R"), r), on(v("E"), e));
                            match () {
                                _ if !(k && on(v("C"), c)) => q,
                                _ if rst && (en || !ce) => val,
                                _ if en => v("D"),
                                _ => q,
                            }
                        });
                    }
                }
            }
        }
    }
}

#[test]
fn word_level_ffs() {
    // Cada caso: tipo, polaridades (reloj, habilitación, reset) y si el reset cede ante la habilitación.
    for kind in ["dff", "dffe", "adff", "adffe", "sdff", "sdffe", "sdffce", "dlatch", "adlatch"] {
        for pol in 0..8u64 {
            let (cp, ep, rp) = (pol & 1, pol >> 1 & 1, pol >> 2 & 1);
            let latch = kind.ends_with("latch");
            let has_en = latch || kind.ends_with('e');
            let rst = match kind.as_bytes()[0] {
                b'a' => Some("ARST"),
                b's' => Some("SRST"),
                _ => None,
            };
            let mut params = json!({"WIDTH": 5, "CLK_POLARITY": cp, "EN_POLARITY": ep});
            let mut ins = vec![("D", 5)];
            ins.extend((!latch).then_some(("CLK", 1)));
            ins.extend(has_en.then_some(("EN", 1)));
            if let Some(r) = rst {
                params[format!("{r}_POLARITY")] = json!(rp.to_string());
                params[format!("{r}_VALUE")] = json!("01101");
                ins.push((r, 1));
            }
            let mut j = single(&format!("${kind}"), params, &ins, &[("Q", 5)]);
            let q_bits = j["modules"]["m"]["ports"]["Q"]["bits"].clone();
            j["modules"]["m"]["netnames"] = json!({"q": {"bits": q_bits, "attributes": {"init": "1x010"}}});
            let mut s = Sim::new(&j.to_string());
            // Entradas inactivas antes de comprobar el valor inicial.
            let init_visible = !(has_en && latch && ep == 0) && !(rst == Some("ARST") && rp == 0);
            let mut q = 0b10010;
            if init_visible {
                assert_eq!(s.get("Q"), q, "{kind} {pol}");
            }
            let mut r = Rng(pol + 9);
            let (mut clk, mut first) = (0, !init_visible);
            for i in 0..200 {
                let (d, en, rs) = (r.bits(5), r.bits(1), u64::from(r.chance(4)));
                let (en_on, rst_on) = (!has_en || en == ep, rst.is_some() && rs == rp);
                // Se pasa por un estado sin habilitar para que solo cuente la combinación final.
                s.set("D", d);
                for (p, v) in [("EN", en), (rst.unwrap_or(""), rs)] {
                    if ins.iter().any(|(n, _)| *n == p) {
                        s.set(p, v);
                    }
                }
                let mut edge = latch;
                if !latch {
                    clk ^= 1;
                    s.set("CLK", clk);
                    edge = clk == cp;
                }
                match () {
                    _ if rst == Some("ARST") && rst_on => (q, first) = (0b01101, false),
                    _ if edge && rst == Some("SRST") && rst_on && (en_on || kind != "sdffce") => {
                        (q, first) = (0b01101, false)
                    }
                    _ if edge && en_on => (q, first) = (d, false),
                    // Al soltar el reset asíncrono o la habilitación el orden de los cambios importa.
                    _ if latch => (q, first) = (s.get("Q"), false),
                    _ => {}
                }
                if !first {
                    assert_eq!(s.get("Q"), q, "{kind} {pol} paso {i}");
                }
            }
        }
    }
}

#[test]
fn gate_cells() {
    type F = fn(&[bool]) -> bool;
    let mux = |v: &[bool], n: usize| v[v[n..].iter().enumerate().fold(0, |a, (i, &s)| a | usize::from(s) << i)];
    let table: [(&str, usize, F); 17] = [
        ("BUF", 1, |v| v[0]),
        ("NOT", 1, |v| !v[0]),
        ("AND", 2, |v| v[0] & v[1]),
        ("NAND", 2, |v| !(v[0] & v[1])),
        ("OR", 2, |v| v[0] | v[1]),
        ("NOR", 2, |v| !(v[0] | v[1])),
        ("XOR", 2, |v| v[0] ^ v[1]),
        ("XNOR", 2, |v| v[0] == v[1]),
        ("ANDNOT", 2, |v| v[0] & !v[1]),
        ("ORNOT", 2, |v| v[0] | !v[1]),
        ("AOI3", 3, |v| !(v[0] & v[1] | v[2])),
        ("OAI3", 3, |v| !((v[0] | v[1]) & v[2])),
        ("AOI4", 4, |v| !(v[0] & v[1] | v[2] & v[3])),
        ("OAI4", 4, |v| !((v[0] | v[1]) & (v[2] | v[3]))),
        ("MUX", 3, |v| if v[2] { v[1] } else { v[0] }),
        ("NMUX", 3, |v| !if v[2] { v[1] } else { v[0] }),
        ("MUX4", 6, |v| v[usize::from(v[4]) | usize::from(v[5]) << 1]),
    ];
    let letters = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P"];
    let check = |kind: &str, names: &[&str], f: &dyn Fn(&[bool]) -> bool| {
        let ins: Vec<(&str, usize)> = names.iter().map(|&n| (n, 1)).collect();
        let mut s = Sim::new(&single(&format!("$_{kind}_"), json!({}), &ins, &[("Y", 1)]).to_string());
        let mut r = Rng(1);
        let small = names.len() <= 6;
        for i in 0..if small { 1u64 << names.len() } else { 400 } {
            let x = if small { i } else { r.bits(names.len() as u32) };
            let v: Vec<bool> = (0..names.len()).map(|k| x >> k & 1 == 1).collect();
            names.iter().zip(&v).for_each(|(n, &b)| s.set(n, b as u64));
            assert_eq!(s.get("Y") == 1, f(&v), "{kind} {v:?}");
        }
    };
    for (kind, n, f) in table {
        let names: Vec<&str> = match kind {
            "MUX" | "NMUX" => vec!["A", "B", "S"],
            "MUX4" => vec!["A", "B", "C", "D", "S", "T"],
            _ => letters[..n].to_vec(),
        };
        check(kind, &names, &f);
    }
    check("MUX8", &[&letters[..8], &["S", "T", "U"]].concat(), &|v| mux(v, 8));
    check("MUX16", &[&letters[..], &["S", "T", "U", "V"]].concat(), &|v| mux(v, 16));
}

/// Modelo de las celdas `$op` binarias con aritmética de 128 bits.
fn word_model(op: &str, a: (u64, u32, bool), b: (u64, u32, bool), yw: u32) -> u64 {
    let val = |(v, w, s): (u64, u32, bool)| {
        if s && w > 0 && v >> (w - 1) & 1 == 1 {
            i128::from(v) - (1i128 << w)
        } else {
            i128::from(v)
        }
    };
    let both = a.2 && b.2;
    let (x, y) = (val((a.0, a.1, both)), val((b.0, b.1, both)));
    let xs = val(a);
    // Los operandos de un desplazamiento se extienden primero al ancho de trabajo.
    let ctx = xs & ((1i128 << a.1.max(yw)) - 1);
    let n = i128::from(b.0);
    let right = |v: i128, n: i128| if n > 100 { v >> 100 } else { v >> n };
    let left = |v: i128, n: i128| if n > 60 { 0 } else { v << n };
    let bs = val(b);
    let r = match op {
        "and" => x & y,
        "or" => x | y,
        "xor" => x ^ y,
        "xnor" => !(x ^ y),
        "add" => x + y,
        "sub" => x - y,
        "mul" => x * y,
        "div" | "mod" if y == 0 => {
            // Sin definir en Verilog: cociente con todos los bits a 1 (en magnitud) y resto = dividendo.
            let width = a.1.max(b.1).max(yw);
            let q = (1i128 << width) - 1;
            match op {
                "mod" => x,
                _ if x < 0 => -q,
                _ => q,
            }
        }
        "div" => x / y,
        "mod" => x % y,
        "eq" | "eqx" => i128::from(x == y),
        "ne" | "nex" => i128::from(x != y),
        "lt" => i128::from(x < y),
        "le" => i128::from(x <= y),
        "gt" => i128::from(x > y),
        "ge" => i128::from(x >= y),
        "logic_and" => i128::from(x != 0 && y != 0),
        "logic_or" => i128::from(x != 0 || y != 0),
        "shl" | "sshl" => left(xs, n),
        "shr" => right(ctx, n),
        "sshr" => right(xs, n),
        "shift" => {
            if bs < 0 {
                left(xs, -bs)
            } else {
                right(ctx, bs)
            }
        }
        _ => {
            let a = i128::from(a.0);
            if bs < 0 {
                left(a, -bs)
            } else {
                right(a, bs)
            }
        }
    };
    (r & ((1i128 << yw) - 1)) as u64
}

#[test]
fn word_level_operators() {
    let ops = [
        "and",
        "or",
        "xor",
        "xnor",
        "add",
        "sub",
        "mul",
        "div",
        "mod",
        "eq",
        "ne",
        "eqx",
        "nex",
        "lt",
        "le",
        "gt",
        "ge",
        "logic_and",
        "logic_or",
        "shl",
        "sshl",
        "shr",
        "sshr",
        "shift",
        "shiftx",
    ];
    let mut r = Rng(0xabcdef);
    for op in ops {
        for case in 0..24u32 {
            let mut w = |n: u64| r.below(n) as u32 + 1;
            let (aw, bw, yw) = (w(9), w(if op.starts_with('s') && op != "sub" { 5 } else { 9 }), w(12));
            let (sa, sb) = (case & 1 == 1, case & 2 == 2);
            let params =
                json!({"A_WIDTH": aw, "B_WIDTH": bw, "Y_WIDTH": yw, "A_SIGNED": sa as u8, "B_SIGNED": sb as u8});
            let ins = [("A", aw as usize), ("B", bw as usize)];
            let mut s = Sim::new(&single(&format!("${op}"), params, &ins, &[("Y", yw as usize)]).to_string());
            for i in 0..40 {
                let pick = |r: &mut Rng, w: u32| match i {
                    0 => 0,
                    1 => (1 << w) - 1,
                    2 => 1 << (w - 1),
                    _ => r.bits(w),
                };
                let (a, b) = (pick(&mut r, aw), pick(&mut r, bw));
                s.set("A", a);
                s.set("B", b);
                let want = word_model(op, (a, aw, sa), (b, bw, sb), yw);
                assert_eq!(s.get("Y"), want, "${op} A={a}/{aw}/{sa} B={b}/{bw}/{sb} Y/{yw}");
            }
        }
    }
}

#[test]
fn word_level_unary_and_muxes() {
    let mut r = Rng(4242);
    for op in ["not", "pos", "neg", "reduce_and", "reduce_or", "reduce_xor", "reduce_xnor", "reduce_bool", "logic_not"]
    {
        for case in 0..12u32 {
            let (aw, yw, sa) = (r.below(8) as u32 + 1, r.below(10) as u32 + 1, case & 1 == 1);
            let params = json!({"A_WIDTH": aw, "Y_WIDTH": yw, "A_SIGNED": sa as u8});
            let mut s =
                Sim::new(&single(&format!("${op}"), params, &[("A", aw as usize)], &[("Y", yw as usize)]).to_string());
            for a in 0..1u64 << aw {
                s.set("A", a);
                let x = if sa && a >> (aw - 1) == 1 { a as i64 - (1 << aw) } else { a as i64 };
                let y = match op {
                    "not" => !x,
                    "pos" => x,
                    "neg" => -x,
                    "reduce_and" => i64::from(a == (1 << aw) - 1),
                    "reduce_xor" => i64::from(a.count_ones() & 1),
                    "reduce_xnor" => i64::from(a.count_ones() & 1 == 0),
                    "logic_not" => i64::from(a == 0),
                    _ => i64::from(a != 0),
                };
                assert_eq!(s.get("Y"), y as u64 & ((1 << yw) - 1), "${op} A={a}/{aw}/{sa} Y/{yw}");
            }
        }
    }
    let run = |r: &mut Rng,
               kind: &str,
               p: Value,
               ins: &[(&str, usize)],
               outs: &[(&str, usize)],
               f: &dyn Fn(&[u64]) -> Vec<u64>| {
        let mut s = Sim::new(&single(kind, p, ins, outs).to_string());
        for _ in 0..200 {
            let v: Vec<u64> = ins.iter().map(|&(_, w)| r.bits(w as u32)).collect();
            ins.iter().zip(&v).for_each(|((n, _), &x)| s.set(n, x));
            let got: Vec<u64> = outs.iter().map(|(n, _)| s.get(n)).collect();
            assert_eq!(got, f(&v), "{kind} {v:?}");
        }
    };
    let r = &mut r;
    run(r, "$mux", json!({"WIDTH": 3}), &[("A", 3), ("B", 3), ("S", 1)], &[("Y", 3)], &|v| vec![v[v[2] as usize]]);
    let p = json!({"WIDTH": 2, "S_WIDTH": 3});
    run(r, "$pmux", p.clone(), &[("A", 2), ("B", 6), ("S", 3)], &[("Y", 2)], &|v| {
        let any = (0..3).filter(|i| v[2] >> i & 1 == 1).fold(0, |a, i| a | v[1] >> (2 * i) & 3);
        vec![if v[2] == 0 { v[0] } else { any }]
    });
    run(r, "$bmux", p.clone(), &[("A", 16), ("S", 3)], &[("Y", 2)], &|v| vec![v[0] >> (2 * v[1]) & 3]);
    run(r, "$demux", p, &[("A", 2), ("S", 3)], &[("Y", 16)], &|v| vec![v[0] << (2 * v[1])]);
    let w = json!({"WIDTH": 4});
    let abs = [("A", 4), ("B", 4), ("S", 4)];
    run(r, "$bwmux", w.clone(), &abs, &[("Y", 4)], &|v| vec![v[0] & !v[2] | v[1] & v[2]]);
    run(r, "$fa", w.clone(), &[("A", 4), ("B", 4), ("C", 4)], &[("X", 4), ("Y", 4)], &|v| {
        vec![v[0] & v[1] | v[0] & v[2] | v[1] & v[2], v[0] ^ v[1] ^ v[2]]
    });
    run(r, "$lcu", w, &[("P", 4), ("G", 4), ("CI", 1)], &[("CO", 4)], &|v| {
        let mut c = v[2];
        vec![(0..4).fold(0, |a, i| {
            c = v[1] >> i & 1 | v[0] >> i & c;
            a | c << i
        })]
    });
    let p = json!({"A_WIDTH": 3, "B_WIDTH": 4, "Y_WIDTH": 5, "A_SIGNED": 1, "B_SIGNED": 1});
    let ins = [("A", 3), ("B", 4), ("CI", 1), ("BI", 1)];
    run(r, "$alu", p, &ins, &[("X", 5), ("Y", 5), ("CO", 5)], &|v| {
        let sx = |x: u64, w: u32| if x >> (w - 1) == 1 { x | 31 << w & 31 } else { x };
        let (a, b) = (sx(v[0], 3) & 31, (sx(v[1], 4) & 31) ^ (31 * v[3]));
        let co = (0..5).fold(0, |s, i| {
            let m = (2 << i) - 1;
            s | (((a & m) + (b & m) + v[2]) >> (i + 1) & 1) << i
        });
        vec![a ^ b, (a + b + v[2]) & 31, co]
    });
    run(r, "$slice", json!({"A_WIDTH": 7, "Y_WIDTH": 3, "OFFSET": 2}), &[("A", 7)], &[("Y", 3)], &|v| {
        vec![v[0] >> 2 & 7]
    });
    let p = json!({"A_WIDTH": 3, "B_WIDTH": 2});
    run(r, "$concat", p, &[("A", 3), ("B", 2)], &[("Y", 5)], &|v| vec![v[0] | v[1] << 3]);
    for w in [1usize, 3, 4, 6, 8] {
        let table: Vec<bool> = (0..1 << w).map(|_| r.chance(2)).collect();
        let text: String = table.iter().rev().map(|&b| if b { '1' } else { '0' }).collect();
        run(r, "$lut", json!({"WIDTH": w, "LUT": text}), &[("A", w)], &[("Y", 1)], &|v| {
            vec![table[v[0] as usize] as u64]
        });
    }
}

#[test]
fn ice40_combinational_primitives() {
    let ins = [("I0", 1), ("I1", 1), ("I2", 1), ("I3", 1)];
    for init in [0x8000u64, 0x6996, 0xcafe, 0x0001] {
        let mut s =
            Sim::new(&single("SB_LUT4", json!({"LUT_INIT": format!("{init:016b}")}), &ins, &[("O", 1)]).to_string());
        for x in 0..16 {
            ins.iter().enumerate().for_each(|(i, (p, _))| s.set(p, x >> i & 1));
            assert_eq!(s.get("O"), init >> x & 1);
        }
    }
    // Entradas ausentes o en `x`/`z` valen 0.
    let mut j = single("SB_LUT4", json!({"LUT_INIT": 0b0100}), &ins[1..2], &[("O", 1)]);
    j["modules"]["m"]["cells"]["u"]["connections"]["I0"] = json!(["x"]);
    j["modules"]["m"]["cells"]["u"]["connections"]["I2"] = json!([]);
    let mut s = Sim::new(&j.to_string());
    for v in [0, 1] {
        s.set("I1", v);
        assert_eq!(s.get("O"), v);
    }
    let ins = [("I0", 1), ("I1", 1), ("CI", 1)];
    let mut s = Sim::new(&single("SB_CARRY", json!({}), &ins, &[("CO", 1)]).to_string());
    for x in 0..8u64 {
        ins.iter().enumerate().for_each(|(i, (p, _))| s.set(p, x >> i & 1));
        assert_eq!(s.get("CO"), (x.count_ones() >= 2) as u64);
    }
    // Una habilitación de reloj sin conectar está activa.
    let mut s = Sim::new(&single("SB_DFFE", json!({}), &[("C", 1), ("D", 1)], &[("Q", 1)]).to_string());
    s.set("D", 1);
    s.pulse("C");
    assert_eq!(s.get("Q"), 1);
    let gb = ("USER_SIGNAL_TO_GLOBAL_BUFFER", 1);
    let mut s = Sim::new(&single("SB_GB", json!({}), &[gb], &[("GLOBAL_BUFFER_OUTPUT", 1)]).to_string());
    s.set(gb.0, 1);
    assert_eq!(s.get("GLOBAL_BUFFER_OUTPUT"), 1);
    let pad = single("SB_IO", json!({"PIN_TYPE": "000001"}), &[("PACKAGE_PIN", 1)], &[("D_IN_0", 1)]);
    let mut s = Sim::new(&pad.to_string());
    s.set("PACKAGE_PIN", 1);
    assert_eq!(s.get("D_IN_0"), 1);
    let pad = single("SB_IO", json!({"PIN_TYPE": "011001"}), &[("D_OUT_0", 1)], &[("PACKAGE_PIN", 1)]);
    let mut s = Sim::new(&pad.to_string());
    s.set("D_OUT_0", 1);
    assert_eq!(s.get("PACKAGE_PIN"), 1);
    let pad = single("SB_IO", json!({"PIN_TYPE": "101001"}), &[("D_OUT_0", 1)], &[("PACKAGE_PIN", 1)]);
    assert_eq!(codes(&err(&pad.to_string())), ["UNSUPPORTED_IO"]);
}

#[test]
fn sb_ram_all_modes_and_edges() {
    let mut r = Rng(0x5eed);
    for combo in 0..32usize {
        let (rm, wm, edges) = (combo & 3, combo >> 2 & 3, if combo < 16 { combo % 4 } else { combo / 4 % 4 });
        let (nr, nw) = (edges & 1 == 1, edges & 2 == 2);
        let kind = ["SB_RAM40_4K", "SB_RAM40_4KNR", "SB_RAM40_4KNW", "SB_RAM40_4KNRNW"][edges];
        let mut mem = vec![[false; 16]; 256];
        let mut params = json!({"READ_MODE": rm, "WRITE_MODE": format!("{wm:032b}")});
        for row in 0..16 {
            let bits: Vec<bool> = (0..256).map(|_| r.chance(2)).collect();
            bits.iter().enumerate().for_each(|(i, &b)| mem[row * 16 + i / 16][i % 16] = b);
            let text: String = bits.iter().rev().map(|&b| if b { '1' } else { '0' }).collect();
            params[format!("INIT_{row:X}")] = json!(text);
        }
        let (rc, wc) = (if nr { "RCLKN" } else { "RCLK" }, if nw { "WCLKN" } else { "WCLK" });
        let ins = [
            (rc, 1),
            ("RCLKE", 1),
            ("RE", 1),
            ("RADDR", 11),
            (wc, 1),
            ("WCLKE", 1),
            ("WE", 1),
            ("WADDR", 11),
            ("MASK", 16),
            ("WDATA", 16),
        ];
        let mut s = Sim::new(&single(kind, params, &ins, &[("RDATA", 16)]).to_string());
        let pins = |m: usize| -> Vec<usize> { (0..16 >> m).map(|k| (k << m) + [0, 0, 1, 3][m]).collect() };
        // Relojes en su nivel de reposo.
        s.set(rc, nr as u64);
        s.set(wc, nw as u64);
        let mut out = 0u64;
        for step in 0..150 {
            // Pocas filas, para que lecturas y escrituras coincidan a menudo.
            let mut addr = || (r.bits(1) + (r.bits(3) << 8)) as usize;
            let (ra, wa) = (addr(), addr());
            let (re, we, mask, data) = (r.bits(2), r.bits(2), r.bits(16), r.bits(16));
            for (p, v) in [
                ("RE", re & 1),
                ("RCLKE", re >> 1),
                ("WE", we & 1),
                ("WCLKE", we >> 1),
                ("RADDR", ra as u64),
                ("WADDR", wa as u64),
                ("MASK", mask),
                ("WDATA", data),
            ] {
                s.set(p, v);
            }
            let read = r.chance(2);
            let (c, neg) = if read { (rc, nr) } else { (wc, nw) };
            s.set(c, !neg as u64);
            if read && re == 3 {
                let lane = ra >> 8 & ((1 << rm) - 1);
                out =
                    pins(rm).iter().enumerate().fold(0, |a, (k, &p)| a | (mem[ra & 255][(k << rm) + lane] as u64) << p);
            } else if !read && we == 3 {
                let lane = wa >> 8 & ((1 << wm) - 1);
                for (k, &p) in pins(wm).iter().enumerate() {
                    if wm > 0 || mask >> k & 1 == 0 {
                        mem[wa & 255][(k << wm) + lane] = data >> p & 1 == 1;
                    }
                }
            }
            s.set(c, neg as u64);
            assert_eq!(s.get("RDATA"), out, "{kind} modos {rm}/{wm} paso {step}");
        }
    }
}

#[test]
fn mem_cells_with_offset_masks_and_resets() {
    struct Case {
        v2: bool,
        transparent: bool,
        reset: bool,
        ce_over_srst: bool,
        offset: u64,
        write_posedge: bool,
    }
    let base = Case { v2: true, transparent: false, reset: false, ce_over_srst: false, offset: 0, write_posedge: true };
    let cases = [
        Case { ..base },
        Case { transparent: true, offset: 3, ..base },
        Case { reset: true, offset: 5, write_posedge: false, ..base },
        Case { transparent: true, reset: true, ce_over_srst: true, ..base },
        Case { v2: false, offset: 2, ..base },
        Case { v2: false, transparent: true, ..base },
    ];
    for (case, Case { v2, transparent, reset, ce_over_srst, offset, write_posedge }) in cases.into_iter().enumerate() {
        let init: Vec<u64> = (0..11).map(|i| (i * 5) & 15).collect();
        let text: String = init.iter().rev().map(|w| format!("{w:04b}")).collect();
        // Dos escrituras en la misma dirección (la segunda tiene prioridad), lectura síncrona y asíncrona.
        let params = json!({
            "MEMID": "\\m", "WIDTH": 4, "SIZE": 11, "ABITS": 4, "OFFSET": offset, "INIT": text,
            "RD_PORTS": 2, "WR_PORTS": 2, "RD_CLK_ENABLE": "01", "RD_CLK_POLARITY": "x1",
            "RD_TRANSPARENCY_MASK": if transparent { "0011" } else { "0000" },
            "RD_TRANSPARENT": if transparent { "x1" } else { "x0" },
            "RD_CE_OVER_SRST": if ce_over_srst { "x1" } else { "x0" }, "RD_SRST_VALUE": "xxxx1001", "RD_ARST_VALUE": "xxxx0110",
            "RD_INIT_VALUE": "xxxx1100", "WR_CLK_ENABLE": "11", "WR_CLK_POLARITY": if write_posedge { "11" } else { "00" },
        });
        let mut j = single(
            if v2 { "$mem_v2" } else { "$mem" },
            params,
            &[("clk", 1), ("ren", 1), ("arst", 1), ("srst", 1), ("ra", 4), ("rb", 4), ("wa", 4), ("we", 8), ("wd", 8)],
            &[("RD_DATA", 8)],
        );
        let m = &mut j["modules"]["m"];
        let bits = |m: &Value, p: &str| m["ports"][p]["bits"].as_array().cloned().unwrap_or_default();
        let (clk, wa) = (bits(m, "clk"), bits(m, "wa"));
        let (raddr, waddr) = ([bits(m, "ra"), bits(m, "rb")].concat(), [wa.clone(), wa].concat());
        let one = |p: &str, m: &Value| json!([bits(m, p)[0], "0"]);
        let mut conns = json!({
            "RD_CLK": [clk[0], "x"], "RD_EN": [bits(m, "ren")[0], "1"],
            "RD_ADDR": raddr, "RD_DATA": bits(m, "RD_DATA"),
            "WR_CLK": [clk[0], clk[0]], "WR_EN": bits(m, "we"), "WR_DATA": bits(m, "wd"),
            "WR_ADDR": waddr,
        });
        if v2 {
            conns["RD_ARST"] = if reset { one("arst", m) } else { json!(["0", "0"]) };
            conns["RD_SRST"] = if reset { one("srst", m) } else { json!(["0", "0"]) };
        }
        m["cells"]["u"]["connections"] = conns;
        let mut s = Sim::new(&j.to_string());
        let (mut mem, mut r, mut q) = (init, Rng(case as u64 + 70), 0b1100);
        assert_eq!(s.get("RD_DATA") & 15, q);
        for step in 0..600 {
            let mut addr = || r.below(11) + offset;
            let (ra, rb, wa) = (addr(), addr(), addr());
            if ra > 15 || rb > 15 || wa > 15 {
                continue;
            }
            let (ren, srst, arst) = (r.bits(1), r.chance(8) as u64, r.chance(12) as u64);
            // La mitad de las veces el segundo puerto solo escribe parte de la palabra.
            let (we, wd) = (r.bits(8) & r.bits(8), r.bits(8));
            for (p, v) in [
                ("ra", ra),
                ("rb", rb),
                ("wa", wa),
                ("ren", ren),
                ("we", we),
                ("wd", wd),
                ("srst", srst),
                ("arst", arst),
            ] {
                s.set(p, v);
            }
            let old = mem.clone();
            let write = |mem: &mut Vec<u64>| {
                for p in 0..2 {
                    let (e, d) = (we >> (4 * p) & 15, wd >> (4 * p) & 15);
                    let w = &mut mem[(wa - offset) as usize];
                    *w = *w & !e | d & e;
                }
            };
            write(&mut mem);
            s.pulse("clk");
            let seen = if transparent { &mem } else { &old };
            q = match () {
                _ if reset && arst == 1 => 0b0110,
                _ if reset && srst == 1 && (ren == 1 || !ce_over_srst) => 0b1001,
                _ if ren == 1 => seen[(ra - offset) as usize],
                _ => q,
            };
            let got = s.get("RD_DATA");
            assert_eq!((got & 15, got >> 4), (q, mem[(rb - offset) as usize]), "caso {case} paso {step}");
        }
        assert_eq!(s.nl.memories[0].name, "m");
    }
}

#[test]
fn registered_read_is_absorbed_by_the_bram() {
    let params = json!({"READ_MODE": 0, "WRITE_MODE": 0});
    let ins = [("RCLK", 1), ("RADDR", 11), ("WCLK", 1), ("WE", 1), ("WADDR", 11), ("WDATA", 16)];
    let mut j = single("SB_RAM40_4K", params, &ins, &[("RDATA", 16)]);
    j["modules"]["m"]["cells"]["u"]["connections"]["RE"] = json!(["1"]);
    let s = Sim::new(&j.to_string());
    assert_eq!((s.nl.luts.len(), s.nl.dffs.len(), s.nl.brams.len()), (0, 0, 1));
}

// --- Errores y robustez ---

#[test]
fn errors_name_the_culprit() {
    let e = err("{\n  \"modules\": {,}\n}");
    assert_eq!((codes(&e)[0], e[0].line, e[0].col), ("SYNTAX", Some(2), Some(15)));
    let e = err("{\"modules\": {\"m\": {\"ports\": {\"a\": {\"direction\": \"in\", \"bits\": []}}}}}");
    assert!(codes(&e) == ["JSON_FORMAT"] && e[0].line == Some(1), "{}", show(&e));
    assert_eq!(codes(&err("{}")), ["JSON_FORMAT"]);
    assert_eq!(codes(&err("{\"modules\":{\"a\":{},\"a\":{}}}")), ["JSON_FORMAT"]);
    assert_eq!(codes(&err("{\"modules\":{}}")), ["NO_TOP"]);
    let e = err("{\"modules\":{\"a\":{},\"b\":{}}}");
    assert!(codes(&e) == ["NO_TOP"] && e[0].message.contains("'a', 'b'"), "{}", show(&e));
    let e = import_yosys("{\"modules\":{\"a\":{}}}", Some("zz")).map(|_| ()).expect_err("no existe");
    assert!(e[0].message.contains("zz") && e[0].message.contains("'a'"));

    let two = [("A", 2), ("B", 2)];
    let p = json!({"A_WIDTH": 2, "B_WIDTH": 3, "Y_WIDTH": 2});
    let e = err(&single("$add", p, &two, &[("Y", 2)]).to_string());
    assert_eq!(codes(&e), ["WIDTH_MISMATCH"]);
    for part in ["'m'", "'u'", "$add", "puerto B"] {
        assert!(e[0].message.contains(part), "{}", show(&e));
    }
    let e = err(&single("$_AND_", json!({}), &[("A", 1)], &[("Y", 1)]).to_string());
    assert_eq!(codes(&e), ["MISSING_PORT"]);
    let e = err(&single("$_NOT_", json!({}), &[("A", 1), ("ZZ", 1)], &[("Y", 1)]).to_string());
    assert_eq!(codes(&e), ["UNKNOWN_PORT"]);
    let mut j = single("$memrd", json!({}), &[], &[]);
    j["modules"]["m"]["cells"]["w"] = json!({"type": "$memwr_v2"});
    let e = err(&j.to_string());
    assert!(codes(&e) == ["MEM_NOT_COLLECTED"] && e[0].message.contains("memory_collect"));

    let mut j = single("SB_MAC16", json!({}), &[], &[]);
    j["modules"]["m"]["cells"]["v"] = json!({"type": "$macc"});
    j["modules"]["m"]["cells"]["w"] = json!({"type": "$macc"});
    let e = err(&j.to_string());
    assert_eq!(codes(&e), ["UNSUPPORTED_CELL"]);
    for part in ["SB_MAC16 (x1)", "$macc (x2)", "synth_ice40", "synth -lut 4"] {
        assert!(e[0].message.contains(part), "{}", show(&e));
    }

    let mut j = single("$_NOT_", json!({}), &[("A", 1)], &[("Y", 1)]);
    j["modules"]["m"]["cells"]["v"] = json!({"type": "$_BUF_", "connections": {"A": [2], "Y": [3]}});
    let e = err(&j.to_string());
    assert!(codes(&e) == ["MULTI_DRIVER"] && e[0].message.contains("'Y'"), "{}", show(&e));
    j["modules"]["m"]["cells"]["v"] = json!(null);
    assert_eq!(codes(&err(&j.to_string())), ["JSON_FORMAT"]);
    let mut j = single("$_NOT_", json!({}), &[("A", 1)], &[("Y", 1)]);
    j["modules"]["m"]["ports"]["A"]["direction"] = json!("inout");
    assert_eq!(codes(&err(&j.to_string())), ["INOUT"]);
}

#[test]
fn loops_and_undriven_nets() {
    // Oscilador en anillo: no es un latch.
    let mut j = single("$_NOT_", json!({}), &[], &[("Y", 1)]);
    j["modules"]["m"]["cells"]["u"]["connections"]["A"] = json!([2]);
    let e = err(&j.to_string());
    assert!(codes(&e) == ["COMB_LOOP"] && e[0].message.contains("'Y'"), "{}", show(&e));
    // Un cable conectado a sí mismo no puede escribirse, así que tampoco lo es.
    j["modules"]["m"]["cells"]["u"]["type"] = json!("$_BUF_");
    assert_eq!(codes(&err(&j.to_string())), ["COMB_LOOP"]);
    // Latch SR con dos NOR cruzadas.
    let sr = json!({"modules": {"m": {
        "ports": {
            "s": {"direction": "input", "bits": [2]}, "r": {"direction": "input", "bits": [3]},
            "q": {"direction": "output", "bits": [4]}, "qn": {"direction": "output", "bits": [5]}},
        "cells": {
            "a": {"type": "$_NOR_", "connections": {"A": [3], "B": [5], "Y": [4]}},
            "b": {"type": "$_NOR_", "connections": {"A": [2], "B": [4], "Y": [5]}}}}}});
    let mut s = Sim::new(&sr.to_string());
    assert_eq!(codes(&s.diags), ["LATCH"]);
    for (p, q) in [("s", 1), ("r", 0), ("s", 1), ("s", 1), ("r", 0)] {
        s.set(p, 1);
        s.set(p, 0);
        assert_eq!((s.get("q"), s.get("qn")), (q, 1 - q));
    }
    // Net leído pero sin controlador.
    let j = json!({"modules": {"m": {"ports": {"y": {"direction": "output", "bits": [9, "1"]}}}}});
    let s = Sim::new(&j.to_string());
    assert!(codes(&s.diags) == ["UNDRIVEN"] && s.diags[0].message.contains("y[0]"));
    assert_eq!(s.get("y"), 2);
}

#[test]
fn hierarchy_limits() {
    let leaf = |t: &str| json!({"cells": {"u": {"type": t}}});
    let e = err(&json!({"modules": {"a": {"attributes": {"top": 1}, "cells": {"u": {"type": "b"}}}, "b": leaf("a")}})
        .to_string());
    assert_eq!(codes(&e), ["RECURSION"]);
    // Cada nivel instancia dos veces el siguiente: 2^20 instancias.
    let mut j = json!({"modules": {}});
    for i in 0..20 {
        let t = format!("m{}", i + 1);
        j["modules"][format!("m{i}")] = json!({"cells": {"a": {"type": t}, "b": {"type": t}}});
    }
    j["modules"]["m20"] = json!({});
    j["modules"]["m0"]["attributes"] = json!({"top": "00000000000000000000000000000001"});
    assert_eq!(codes(&err(&j.to_string())), ["TOO_LARGE"]);
    let inst = |conns: Value| {
        let child = json!({"ports": {"a": {"direction": "input", "bits": [2, 3]}, "y": {"direction": "output", "bits": [3, 2]}}});
        let top = json!({"attributes": {"top": "1"}, "ports": {"y": {"direction": "output", "bits": [7, 8]}},
            "cells": {"u": {"type": "c", "connections": conns}}});
        json!({"modules": {"c": child, "t": top}}).to_string()
    };
    assert_eq!(Sim::new(&inst(json!({"a": ["1", "0"], "y": [7, 8]}))).get("y"), 2);
    assert_eq!(codes(&err(&inst(json!({"a": ["1"], "y": [7, 8]})))), ["WIDTH_MISMATCH"]);
    assert_eq!(codes(&err(&inst(json!({"b": [7]})))), ["UNKNOWN_PORT"]);
}

#[test]
fn hostile_sizes_are_rejected() {
    let huge = [
        json!(1u64 << 40),
        json!(-1),
        json!(1.5),
        json!("x"),
        json!("1".repeat(64)),
        json!([1]),
        json!(null),
        json!(65535),
    ];
    let ports = [("A", 1), ("B", 1), ("S", 1), ("D", 1), ("CLK", 1), ("EN", 1)];
    let kinds = [
        "$add", "$mul", "$div", "$shl", "$mux", "$pmux", "$bmux", "$demux", "$lut", "$dff", "$dlatch", "$slice",
        "$alu", "$fa", "$mem_v2", "$mem",
    ];
    let names = [
        "A_WIDTH", "B_WIDTH", "Y_WIDTH", "WIDTH", "S_WIDTH", "OFFSET", "SIZE", "ABITS", "RD_PORTS", "WR_PORTS", "LUT",
        "INIT",
    ];
    for v in &huge {
        for kind in kinds {
            for bad in names {
                let mut p = json!({"WIDTH": 1, "S_WIDTH": 1, "A_WIDTH": 1, "B_WIDTH": 1, "Y_WIDTH": 1, "SIZE": 4, "ABITS": 2,
                    "RD_PORTS": 0, "WR_PORTS": 0, "LUT": "01", "OFFSET": 0});
                p[bad] = v.clone();
                // Solo importa que termine pronto y sin pánico.
                let _ = import_yosys(&single(kind, p, &ports, &[]).to_string(), None);
            }
        }
    }
    // Un multiplicador legal pero enorme se rechaza por tamaño, no por agotamiento de memoria.
    let w = 60_000;
    let p = json!({"A_WIDTH": w, "B_WIDTH": w, "Y_WIDTH": 1});
    assert_eq!(codes(&err(&single("$mul", p, &[("A", 9)], &[]).to_string())), ["WIDTH_MISMATCH"]);
    let bits = vec![2; 2000];
    let j = json!({"modules": {"m": {"cells": {"u": {"type": "$mul", "parameters":
        {"A_WIDTH": 2000, "B_WIDTH": 2000, "Y_WIDTH": 2000}, "connections":
        {"A": bits, "B": bits, "Y": (3..2003).collect::<Vec<u32>>()}}}}}});
    assert_eq!(codes(&err(&j.to_string())), ["TOO_LARGE"]);
    let deep = format!("{{\"modules\":{}", "[".repeat(200_000));
    err(&deep);
    err(&format!(
        "{{\"modules\":{{\"m\":{{\"ports\":{{\"a\":{{\"direction\":\"input\",\"bits\":[{}",
        "[".repeat(200_000)
    ));
    let e = import_yosys(&" ".repeat(MAX_JSON_BYTES + 1), None).map(|_| ()).expect_err("demasiado grande");
    assert_eq!(codes(&e), ["TOO_LARGE"]);
}

/// Cambia nodos al azar del árbol JSON por valores anómalos.
fn mutate(v: &mut Value, r: &mut Rng, one_in: u64) {
    if r.chance(one_in) {
        let odd = [
            json!(null),
            json!(-7),
            json!(3),
            json!(u64::MAX),
            json!("x"),
            json!("1"),
            json!("0101"),
            json!([]),
            json!({}),
            json!(2),
            json!(1e300),
            json!("ñ".repeat(200)),
            json!([2, 2, "x", "0"]),
            json!("$_AND_"),
            json!("$mem_v2"),
        ];
        *v = odd[r.below(odd.len() as u64) as usize].clone();
        return;
    }
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| mutate(x, r, one_in)),
        Value::Object(o) => o.values_mut().for_each(|x| mutate(x, r, one_in)),
        _ => {}
    }
}

#[test]
fn corrupted_netlists_never_panic() {
    let mut r = Rng(0xc0ffee);
    let mut accepted = 0;
    for f in [
        fixture!("counter.word"),
        fixture!("ram.word"),
        fixture!("latch.ice40"),
        fixture!("hier.word"),
        fixture!("fsm.gates"),
    ] {
        let clean: Value = serde_json::from_str(f).expect("JSON válido");
        for i in 0..150 {
            let mut v = clean.clone();
            mutate(&mut v["modules"], &mut r, if i % 2 == 0 { 2000 } else { 150 });
            match import_yosys(&v.to_string(), None) {
                Ok((d, _)) => {
                    accepted += 1;
                    if let Ok(nl) = map_to_netlist(&d, Goal::Speed) {
                        nl.drivers().expect("netlist estructuralmente correcta");
                    }
                }
                Err(e) => assert!(e.iter().any(Diagnostic::is_error)),
            }
            let cut = r.below(f.len() as u64) as usize;
            if f.is_char_boundary(cut) {
                err(&f[..cut]);
            }
        }
    }
    assert!(accepted > 20);
}

#[test]
fn import_is_deterministic() {
    let run = || {
        let (d, w) = import_yosys(fixture!("alu.word"), None).expect("importa");
        (map_to_netlist(&d, Goal::Speed).expect("mapea"), w)
    };
    assert_eq!(run(), run());
}
