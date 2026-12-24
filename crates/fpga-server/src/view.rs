//! Vistas JSON (API y `--json`) y texto (CLI) de los resultados del motor.

use fpga_core::board::vga::{rgb888, VGA_HEIGHT, VGA_WIDTH};
use fpga_core::examples::{Example, ProgramPreset};
use fpga_core::flow::Compiled;
use fpga_core::grader::GradeReport;
use fpga_core::netlist::{NetId, Netlist};
use fpga_core::pnr::Utilization;
use fpga_core::sim::Simulator;
use fpga_core::softcore_asm::{disassemble, Isa, Program};
use fpga_core::techmap::Goal;
use fpga_core::workbench::Workbench;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fmt::Write;

/// Muestras × señales que se envían como mucho: con miles de señales se recorta la ventana, porque cada
/// cambio ocupa más de cien bytes al construir el JSON.
const MAX_WAVE_POINTS: usize = 256 * 1024;

/// Recorta texto de usuario para citarlo en un mensaje.
pub fn clip(s: &str, max: usize) -> String {
    let mut t: String = s.chars().take(max).collect();
    if t.len() < s.len() {
        t.push('…');
    }
    t
}

fn hex(value: u64, width: u32) -> String {
    format!("{value:0w$x}", w = width.div_ceil(4) as usize)
}

pub fn examples(examples: &[Example], programs: &[ProgramPreset]) -> Value {
    let ex: Vec<Value> = examples
        .iter()
        .map(|e| {
            json!({
                "id": e.id, "title": e.title, "description": e.description, "verilog": e.verilog, "pcf": e.pcf,
                "isa": e.isa, "imem": e.imem, "recommended_device": e.recommended_device,
            })
        })
        .collect();
    let pr: Vec<Value> = programs
        .iter()
        .map(|p| {
            json!({
                "id": p.id, "isa": p.isa, "title": p.title, "source": p.source,
                "expected_output": p.expected_output, "max_cycles": p.max_cycles,
            })
        })
        .collect();
    json!({ "examples": ex, "programs": pr })
}

fn goal(c: &Compiled) -> &'static str {
    match c.goal {
        Goal::Speed => "speed",
        Goal::Area => "area",
    }
}

fn softcore(c: &Compiled) -> Value {
    c.softcore.as_ref().map_or(Value::Null, |s| {
        json!({
            "isa": s.isa,
            "pc_signal": c.netlist.signals[s.pc].name,
            "instr_signal": c.netlist.signals[s.instr].name,
            "imem": s.imem,
            "dmem": s.dmem,
        })
    })
}

/// Resumen sin geometría: salida de `synth --json`.
pub fn summary(c: &Compiled) -> Value {
    let mut timing = serde_json::to_value(&c.timing).unwrap_or(Value::Null);
    if let Some(t) = timing.as_object_mut() {
        t.remove("segments");
    }
    let Utilization { resources, dsp, .. } = &c.pnr.utilization;
    let utilization: Vec<_> = resources.iter().chain([dsp]).collect();
    json!({
        "ok": true,
        "name": c.netlist.name,
        "device": { "id": c.device.id, "name": c.device.name },
        "goal": goal(c),
        "utilization": utilization,
        "options": c.options,
        "stats": c.stats,
        "timing": timing,
        "memories": memories(&c.netlist),
        "softcore": softcore(c),
        "diagnostics": c.diagnostics,
    })
}

fn memories(n: &Netlist) -> Vec<Value> {
    n.memories
        .iter()
        .map(|m| json!({ "name": m.name, "width": m.width, "depth": m.depth, "blocks": m.blocks }))
        .collect()
}

/// Informe completo de `/api/synthesize`: resumen + *floorplan* + rutas + pines + señales.
pub fn report(c: &Compiled) -> Value {
    let n = &c.netlist;
    let p = &c.pnr;
    let net = |id: NetId| n.net_names.get(id as usize).cloned().unwrap_or_default();
    let nets = |v: &[NetId]| v.iter().map(|&i| net(i)).collect::<Vec<_>>();

    let luts: Vec<Value> = n
        .luts
        .iter()
        .zip(&p.luts)
        .map(|(l, b)| {
            json!({
                "x": b.x, "y": b.y, "slot": b.slot, "tt": hex(l.truth_table as u64, 16),
                "inputs": l.used_inputs().map(net).collect::<Vec<_>>(), "output": net(l.output), "latch": l.latch,
            })
        })
        .collect();
    let dffs: Vec<Value> = n
        .dffs
        .iter()
        .zip(&p.dffs)
        .map(|(d, b)| {
            json!({
                "x": b.x, "y": b.y, "slot": b.slot, "d": net(d.d), "q": net(d.q), "clk": net(d.clk),
                "rst": d.rst.map(net), "init": d.init as u8,
            })
        })
        .collect();
    let brams: Vec<Value> = n
        .brams
        .iter()
        .zip(&p.brams)
        .map(|(m, b)| {
            json!({
                "x": b.x, "y": b.y, "site": b.site, "name": m.name, "memory": n.memories[m.memory].name,
                "width": m.width, "depth": m.depth, "reads": m.read_ports.len(),
                "sync_read": m.read_ports.iter().any(|r| r.clk.is_some()), "writable": m.write_port.is_some(),
                "addr": m.read_ports.iter().map(|r| nets(&r.addr)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let dsps: Vec<Value> = n
        .dsps
        .iter()
        .zip(&p.dsps)
        .map(|(d, b)| {
            json!({
                "x": b.x, "y": b.y, "site": b.site, "name": d.name, "a": nets(&d.a), "b": nets(&d.b), "p": nets(&d.p),
                "a_signed": d.a_signed, "b_signed": d.b_signed, "registered": d.clk.is_some(),
            })
        })
        .collect();
    // Cada bit de una cadena ocupa el slot de su LUT4.
    let carries: Vec<Value> = n
        .carries
        .iter()
        .enumerate()
        .flat_map(|(chain, c)| {
            c.bits.iter().enumerate().map(move |(bit, b)| {
                json!({ "chain": chain, "bit": bit, "lut": b.lut, "sum": b.sum.map(net), "co": b.co.map(net) })
            })
        })
        .collect();
    let ios: Vec<Value> = p
        .ios
        .iter()
        .map(|io| {
            let port = &n.ports[io.port];
            let bit = (port.nets.len() > 1).then_some(io.bit);
            json!({
                "x": io.x, "y": io.y, "slot": io.slot, "pad": io.pad, "port": port.name, "bit": bit, "dir": port.dir,
                "net": net(io.net), "pin": c.pins.pin_of(io.port, io.bit),
            })
        })
        .collect();
    let routes: Vec<Value> = p
        .routes
        .iter()
        .filter(|r| !r.segments.is_empty())
        .map(|r| json!({ "net": net(r.net), "segments": flat(&r.segments) }))
        .collect();

    let mut v = summary(c);
    v["timing"]["segments"] = json!(flat(&c.timing.segments));
    v["device"] = json!(c.device);
    v["pcf"] = json!(c.pcf);
    v["pins"] =
        c.pins.pins.iter().map(|b| json!({ "port": n.ports[b.port].name, "bit": b.bit, "pin": b.pin })).collect();
    v["signals"] = n.signals.iter().map(|s| json!({ "name": s.name, "width": s.bits.len() })).collect();
    v["floorplan"] = json!({
        "luts": luts, "dffs": dffs, "brams": brams, "dsps": dsps, "carries": carries, "ios": ios,
        "routes": routes,
        "global_nets": nets(&p.global_nets),
        "congestion": p.congestion, "wirelength": p.wirelength, "route_iterations": p.route_iterations,
    });
    v
}

/// `[x0, y0, x1, y1]` por segmento.
fn flat(s: &[fpga_core::pnr::Segment]) -> Vec<[u16; 4]> {
    s.iter().map(|&((a, b), (c, d))| [a, b, c, d]).collect()
}

fn bitstring(v: impl Iterator<Item = bool>) -> String {
    v.map(|b| if b { '1' } else { '0' }).collect()
}

/// Estado dinámico de la placa y la simulación (`/api/sim/*`).
pub fn state(w: &Workbench, samples: usize, signals: Option<&[usize]>, memory: Option<&str>) -> Value {
    let c = w.compiled();
    let sim = w.sim();
    let act = sim.activity();
    let mut v = json!({
        "ok": true,
        "cycle": sim.cycle(),
        "board": w.board(),
        "activity": {
            "luts": bitstring(act.luts.into_iter()),
            "dffs": bitstring(act.dffs.into_iter()),
            "brams": bitstring(act.brams.into_iter()),
            "dsps": bitstring(sim.dsp_activity().into_iter()),
        },
        "values": {
            "luts": bitstring(c.netlist.luts.iter().map(|l| sim.net(l.output))),
            "dffs": bitstring(c.netlist.dffs.iter().map(|d| sim.net(d.q))),
            "dsps": c.netlist.dsps.iter().map(|d| bitstring(d.p.iter().rev().map(|&b| sim.net(b)))).collect::<Vec<_>>(),
        },
        "softcore": Value::Null,
    });
    if let Some(s) = &c.softcore {
        let read = |i: usize| sim.signal(i).map_or(0, |b| b.to_u64() as u32);
        let (pc, instr) = (read(s.pc), read(s.instr));
        v["softcore"] = json!({
            "isa": s.isa, "pc": pc, "instr": hex(instr as u64, 32), "asm": disassemble(s.isa, instr, pc),
            "imem": s.imem, "dmem": s.dmem,
        });
    }
    if samples > 0 {
        let total = w.trace().signals().count();
        let chosen: Vec<usize> = match signals {
            Some(s) => s.iter().copied().filter(|&i| i < total).collect::<BTreeSet<_>>().into_iter().collect(),
            None => (0..total).collect(),
        };
        let samples = samples.min(MAX_WAVE_POINTS / chosen.len().max(1));
        let win = w.trace().window_of(samples, chosen.iter().copied());
        let picked: Vec<Value> = chosen
            .iter()
            .zip(&win.signals)
            .map(|(i, s)| json!({ "index": i, "name": s.name, "width": s.width, "changes": s.changes }))
            .collect();
        v["waves"] = json!({ "cycles": win.cycles, "signals": picked });
    }
    if let Some(m) = memory.and_then(|m| memory_view(w, m)) {
        v["memory"] = m;
    }
    v
}

/// Pantalla de 64×64: `rgb` son sus 4096 píxeles RGB888 por filas, en base64, o `null` si no ha cambiado.
pub fn vga(w: &Workbench, dirty: bool) -> Value {
    let pixels = || base64(w.vga().pixels().iter().flat_map(|&c| rgb888(c)));
    json!({
        "used": w.compiled().pins.has_vga(), "width": VGA_WIDTH, "height": VGA_HEIGHT,
        "pixel_writes": w.vga().pixel_writes(), "revision": w.vga().revision(), "dirty": dirty, "rgb": dirty.then(pixels),
    })
}

/// Terminal serie. `data` (base64) y `text` son lo recibido a partir del byte número `since`; `start` es el número
/// del primero que se devuelve, mayor que `since` si el registro ya había descartado alguno.
pub fn uart(w: &Workbench, since: u64) -> Value {
    let u = w.uart();
    let (start, data) = u.received_since(since);
    json!({
        "used": w.compiled().pins.has_uart(), "cycles_per_bit": u.cycles_per_bit(),
        "pending": u.pending(), "sent": u.sent(), "received": u.received(), "framing_errors": u.framing_errors(),
        "start": start, "text": String::from_utf8_lossy(&data), "data": base64(data.iter().copied()),
    })
}

fn base64(bytes: impl Iterator<Item = u8>) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut bytes = bytes.fuse();
    while let Some(a) = bytes.next() {
        let (b, c) = (bytes.next(), bytes.next());
        let n = u32::from(a) << 16 | u32::from(b.unwrap_or(0)) << 8 | u32::from(c.unwrap_or(0));
        let digit = |shift: u32| char::from(DIGITS[(n >> shift & 63) as usize]);
        out.extend([digit(18), digit(12)]);
        out.push(if b.is_some() { digit(6) } else { '=' });
        out.push(if c.is_some() { digit(0) } else { '=' });
    }
    out
}

fn memory_view(w: &Workbench, name: &str) -> Option<Value> {
    let (width, depth) = w.memory_shape(name)?;
    let words = w.sim().read_memory(name)?;
    let text: Vec<String> = words.iter().map(|&x| hex(x, width)).collect();
    let mut v = json!({ "name": name, "width": width, "depth": depth, "words": text });
    // La memoria de programa de un procesador se acompaña de su desensamblado.
    if let Some(s) = w.compiled().softcore.as_ref().filter(|s| s.imem == name) {
        v["asm"] =
            words.iter().enumerate().map(|(i, &x)| Value::from(disassemble(s.isa, x as u32, i as u32 * 4))).collect();
    }
    Some(v)
}

/// Listado de un programa cargado en una memoria de `width` bits.
pub fn program(isa: Option<Isa>, p: &Program, width: u32) -> Vec<Value> {
    p.words
        .iter()
        .enumerate()
        .map(|(i, &word)| {
            let addr = i as u32 * 4;
            json!({
                "addr": addr, "hex": hex(word as u64, width), "line": p.lines.get(i),
                "asm": isa.map(|isa| disassemble(isa, word, addr)),
            })
        })
        .collect()
}

/// Nombre visible de una restricción de la suite.
fn constraint_name(kind: &str) -> &str {
    match kind {
        "device" => "Chip",
        "max_lut4" => "LUT4",
        "max_dff" => "DFF",
        "max_bram" => "BRAM",
        "max_dsp" => "DSP",
        "min_fmax_mhz" => "Fmax (MHz)",
        "forbid_latches" => "Latches",
        k => k,
    }
}

pub fn grade_text(r: &GradeReport) -> String {
    let mut o = String::new();
    let mark = |ok: bool| if ok { "[ok]   " } else { "[FALLA]" };
    let plain = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
    let _ = writeln!(o, "{} · diseño '{}' en {}", r.suite, r.design, r.device);
    for c in &r.constraints {
        let sign = match c.kind {
            "device" => "=",
            "min_fmax_mhz" => "≥",
            _ => "≤",
        };
        let actual = if c.actual.is_null() { "sin caminos".into() } else { plain(&c.actual) };
        let limit = plain(&c.limit);
        let _ = writeln!(o, "  {} {:<10} {actual} (debe ser {sign} {limit})", mark(c.ok), constraint_name(c.kind));
    }
    for t in &r.tests {
        let _ = writeln!(o, "  {} {}/{} {}", mark(t.ok), t.earned, t.points, t.name);
        for c in t.checks.iter().filter(|c| !c.ok) {
            let _ = writeln!(
                o,
                "            paso {}, ciclo {}: {} esperaba {} y vale {}",
                c.step, c.cycle, c.kind, c.expected, c.got
            );
        }
        if let Some(e) = &t.error {
            let _ = writeln!(o, "            {e}");
        }
    }
    let verdict = if r.approved { "APROBADO" } else { "NO SUPERADO" };
    let _ = writeln!(
        o,
        "{verdict}: {}/{} puntos, {} pruebas superadas y {} falladas",
        r.score, r.max_score, r.passed, r.failed
    );
    o
}

pub fn summary_text(c: &Compiled) -> String {
    let mut o = String::new();
    let t = &c.timing;
    let _ = writeln!(o, "Diseño '{}' en {}", c.netlist.name, c.device.name);
    for r in c.pnr.utilization.resources.iter().chain([&c.pnr.utilization.dsp]) {
        let _ = writeln!(o, "  {:<5} {:>5} / {:<5} {:>5.1} %", r.kind, r.used, r.available, r.percent);
    }
    match t.fmax_mhz {
        Some(f) => {
            let half = if t.half_cycle { ", de medio ciclo" } else { "" };
            let _ = writeln!(o, "  Fmax  {f:.1} MHz (camino crítico {:.2} ns{})", t.critical_path_ns, half);
            let _ = writeln!(
                o,
                "        lógica {:.2} ns ({:.0} %) · enrutado {:.2} ns ({:.0} %) · {} niveles de LUT · {}",
                t.logic_ns,
                t.logic_pct,
                t.routing_ns,
                t.routing_pct,
                t.lut_levels,
                t.path_kind.unwrap_or("-")
            );
        }
        None => o.push_str("  Fmax  sin caminos que analizar\n"),
    }
    let slack = |s: Option<f64>| s.map_or("-".to_string(), |s| format!("{s:+.2} ns"));
    let (setup, hold) = (slack(t.setup_slack_ns), slack(t.hold_slack_ns));
    let _ = writeln!(o, "  {} a {} MHz: holgura setup {setup}, hold {hold}", t.status, t.target_freq_mhz);
    if t.cdc.unsafe_crossings > 0 {
        let _ = writeln!(o, "  CDC   {} cruce(s) de reloj sin sincronizar", t.cdc.unsafe_crossings);
    }
    if !t.path.is_empty() {
        o.push_str("Camino crítico:\n");
        for s in &t.path {
            let _ = writeln!(
                o,
                "  {:>7.2} ns  {:<5} ({:>2},{:>2})  +{:.2} lógica  +{:.2} cable  {}",
                s.arrival_ns, s.kind, s.x, s.y, s.logic_ns, s.wire_ns, s.name
            );
        }
    }
    for m in &c.netlist.memories {
        let _ = writeln!(o, "BRAM '{}': {} x {} bits en {} bloque(s)", m.name, m.depth, m.width, m.blocks.len());
    }
    o
}

/// Resultado de `sim --json`.
pub fn sim_result(w: &Workbench) -> Value {
    let c = w.compiled();
    let outputs: Map<String, Value> = c
        .netlist
        .ports
        .iter()
        .filter_map(|p| Some((p.name.clone(), json!(w.sim().output(&p.name)?.to_hex()))))
        .collect();
    let mems: Map<String, Value> =
        c.netlist.memories.iter().filter_map(|m| Some((m.name.clone(), memory_view(w, &m.name)?))).collect();
    let mut v = summary(c);
    v["cycle"] = json!(w.sim().cycle());
    v["board"] = json!(w.board());
    v["outputs"] = Value::Object(outputs);
    v["memory_contents"] = Value::Object(mems);
    v
}

pub fn sim_text(w: &Workbench) -> String {
    let mut o = String::new();
    let b = w.board();
    let _ = writeln!(o, "Ciclo {}", w.sim().cycle());
    let _ = writeln!(o, "  LED      {:016b} (0x{:04x})", b.leds, b.leds);
    let _ = writeln!(o, "  SEG_VAL  0x{:04x} ({})", b.seg_value, b.seg_value);
    for p in &w.compiled().netlist.ports {
        if let Some(v) = w.sim().output(&p.name) {
            let _ = writeln!(o, "  {} = {}'h{}", p.name, v.width(), v.to_hex());
        }
    }
    o
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc_4648() {
        let cases =
            [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("\0?>~", "AD8+fg==")];
        for (text, encoded) in cases {
            assert_eq!(super::base64(text.bytes()), encoded, "{text}");
        }
    }
}
