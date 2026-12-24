//! Reglas del AIG, limpieza de registros y absorción de memorias, a nivel de `LogicDesign`.

use fpga_core::bits::Bits;
use fpga_core::error::Loc;
use fpga_core::logic::{LMem, LPort, LRead, LReg, LWrite, Lit, LogicDesign, LogicNet, Node};
use fpga_core::netlist::{Netlist, PortDir};
use fpga_core::sim::{GateSim, Simulator};
use fpga_core::techmap::{map_to_netlist, Goal};
use std::sync::Arc;

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % n
    }
}

/// Tabla de verdad de cada nodo en función de las cuatro primeras entradas.
fn tables(net: &LogicNet) -> Vec<u16> {
    let mut vars = [0xAAAAu16, 0xCCCC, 0xF0F0, 0xFF00].into_iter();
    let mut t: Vec<u16> = Vec::new();
    for n in 0..net.len() as u32 {
        let of = |l: Lit| t[l.node() as usize] ^ if l.inverted() { 0xFFFF } else { 0 };
        let v = match net.node(n) {
            Node::Input => vars.next().expect("cuatro entradas"),
            Node::And(a, b) => of(a) & of(b),
            _ => 0,
        };
        t.push(v);
    }
    t
}

/// Absorción, `mux` anidados, `xor` y compartición estructural frente a sus tablas de verdad.
#[test]
fn builders_preserve_the_function() {
    for seed in 1..400u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut net = LogicNet::new();
        let mut pool: Vec<(Lit, u16)> =
            [0xAAAA, 0xCCCC, 0xF0F0, 0xFF00].into_iter().map(|t| (net.input(), t)).collect();
        pool.push((Lit::TRUE, 0xFFFF));
        for _ in 0..80 {
            let mut pick = || {
                let (l, t) = pool[r.below(pool.len())];
                if r.below(2) == 1 {
                    (!l, !t)
                } else {
                    (l, t)
                }
            };
            let ((a, ta), (b, tb), (c, tc)) = (pick(), pick(), pick());
            let made = match r.below(6) {
                0 => (net.and(a, b), ta & tb),
                1 => (net.or(a, b), ta | tb),
                2 => (net.xor(a, b), ta ^ tb),
                3 => (net.xor_many(&[a, b, c]), ta ^ tb ^ tc),
                _ => (net.mux(a, b, c), ta & tb | !ta & tc),
            };
            pool.push(made);
        }
        let t = tables(&net);
        for (l, want) in pool {
            assert_eq!(t[l.node() as usize] ^ if l.inverted() { 0xFFFF } else { 0 }, want, "semilla {seed}");
        }
    }
}

fn port(d: &mut LogicDesign, name: &str, dir: PortDir, bits: &[Lit]) {
    d.ports.push(LPort { name: name.into(), dir, bits: bits.to_vec() });
}

fn inputs(d: &mut LogicDesign, name: &str, n: usize) -> Vec<Lit> {
    let bits: Vec<Lit> = (0..n).map(|_| d.net.input()).collect();
    port(d, name, PortDir::Input, &bits);
    bits
}

fn map(d: LogicDesign) -> Netlist {
    let (d, _) = d.resolve().expect("sin bucles");
    let n = map_to_netlist(&d, Goal::Speed).expect("mapea");
    n.drivers().expect("netlist correcta");
    n
}

/// `if (rst) …; else if (a) begin if (b) q <= x; else r <= x; end`: q y r se mantienen durante `rst`, así
/// que cada bit solo necesita una LUT si la habilitación se comparte.
#[test]
fn nested_holds_share_one_enable() {
    let mut d = LogicDesign::new("hold");
    let clk = inputs(&mut d, "clk", 1)[0];
    let c = inputs(&mut d, "c", 4);
    let x = inputs(&mut d, "x", 16);
    let q: Vec<Lit> = (0..16).map(|_| d.net.input()).collect();
    for i in 0..16 {
        let inner = d.net.mux(c[2], x[i], q[i]);
        let mid = d.net.mux(c[1], inner, q[i]);
        let mid = d.net.mux(c[3], q[i], mid);
        let next = d.net.mux(c[0], q[i], mid);
        d.regs.push(LReg { name: format!("q[{i}]"), clk, rst: None, rst_val: false, d: next, q: q[i], init: false });
    }
    port(&mut d, "q", PortDir::Output, &q);
    assert_eq!(map(d).luts.len(), 17);
}

/// Registro de 1 bit `(reset, valor de reset, d, valor inicial)` sobre las entradas `r1`, `r2`, `x`.
type Spec = (usize, bool, usize, bool);

/// Número de biestables que quedan al construir todos los registros de `specs` en un diseño.
fn surviving(specs: &[Spec]) -> usize {
    let mut d = LogicDesign::new("regs");
    let clk = inputs(&mut d, "clk", 1)[0];
    let s = inputs(&mut d, "s", 3);
    let mut q = Vec::new();
    for (i, &(rst, rst_val, data, init)) in specs.iter().enumerate() {
        q.push(d.net.input());
        d.regs.push(LReg {
            name: format!("r{i}"),
            clk,
            rst: [None, Some(s[0]), Some(s[1]), Some(Lit::TRUE)][rst],
            rst_val,
            d: [s[2], !s[2], Lit::FALSE, Lit::TRUE, q[i]][data],
            q: q[i],
            init,
        });
    }
    port(&mut d, "q", PortDir::Output, &q);
    map(d).dffs.len()
}

#[test]
fn register_merging_respects_resets_and_initial_values() {
    // Idénticos: uno solo. El valor de reset es irrelevante si no hay reset.
    assert_eq!(surviving(&[(1, true, 0, false), (1, true, 0, false)]), 1);
    assert_eq!(surviving(&[(0, true, 0, false), (0, false, 0, false)]), 1);
    // Cambia el reset, su valor, el dato o el valor inicial: ambos.
    assert_eq!(surviving(&[(1, false, 0, false), (2, false, 0, false)]), 2);
    assert_eq!(surviving(&[(1, false, 0, false), (0, false, 0, false)]), 2);
    assert_eq!(surviving(&[(1, false, 0, false), (1, true, 0, false)]), 2);
    assert_eq!(surviving(&[(1, false, 0, false), (1, false, 1, false)]), 2);
    assert_eq!(surviving(&[(1, false, 0, false), (1, false, 0, true)]), 2);
    // Constantes: solo si el reset y el dato coinciden con el valor inicial.
    assert_eq!(surviving(&[(1, true, 3, true), (0, false, 2, false), (1, false, 4, false)]), 0);
    assert_eq!(surviving(&[(1, false, 3, true)]), 1);
    assert_eq!(surviving(&[(1, true, 4, false)]), 1);
    assert_eq!(surviving(&[(0, false, 3, false)]), 1);
    // Reset permanente.
    assert_eq!(surviving(&[(3, true, 0, false)]), 0);
}

/// Memoria 16x4 cuya lectura pasa por un registro, con una modificación que impide (o no) absorberlo.
fn read_register(change: &str) -> Netlist {
    let mut d = LogicDesign::new("abs");
    let clk = inputs(&mut d, "clk", 1)[0];
    let c = inputs(&mut d, "c", 2);
    let addr = inputs(&mut d, "a", 4);
    let data: Vec<Lit> = (0..4).map(|_| d.net.input()).collect();
    let q: Vec<Lit> = (0..4).map(|_| d.net.input()).collect();
    for i in 0..4 {
        if change == "bit sin usar" && i == 2 {
            continue;
        }
        let mut reg =
            LReg { name: format!("q[{i}]"), clk, rst: None, rst_val: false, d: data[i], q: q[i], init: false };
        match (change, i) {
            ("enable", _) => reg.d = d.net.mux(c[0], data[i], q[i]),
            ("reset", _) => reg.rst = Some(c[0]),
            ("init", 1) => reg.init = true,
            ("bit invertido", 3) => reg.d = !data[i],
            ("dos relojes", 2) => reg.clk = c[1],
            _ => {}
        }
        d.regs.push(reg);
    }
    if change == "uso doble" {
        port(&mut d, "y", PortDir::Output, &[data[1]]);
    }
    let init = (0..16).map(|i| (i * 7) & 15).collect();
    let read = LRead { addr, data, clk: None };
    d.mems.push(LMem { name: "m".into(), width: 4, depth: 16, init, reads: vec![read], write: None });
    let out: Vec<Lit> = if change == "bit sin usar" { vec![q[0], q[1], q[3]] } else { q };
    port(&mut d, "q", PortDir::Output, &out);
    map(d)
}

#[test]
fn read_registers_are_absorbed_only_when_equivalent() {
    for (change, absorbed) in [
        ("nada", true),
        ("bit sin usar", true),
        ("enable", false),
        ("reset", false),
        ("init", false),
        ("bit invertido", false),
        ("dos relojes", false),
        ("uso doble", false),
    ] {
        let n = read_register(change);
        assert_eq!(n.brams[0].read_ports[0].clk.is_some(), absorbed, "{change}");
        assert_eq!(n.dffs.is_empty(), absorbed, "{change}");
        let mut sim = GateSim::new(Arc::new(n), Some(&["clk".to_string()])).expect("simula");
        assert_eq!(sim.output("q").map(|b| b.to_u64()), Some(if change == "init" { 2 } else { 0 }), "{change}");
        for a in [3u64, 9, 14] {
            sim.set_input("a", &Bits::from_u64(4, a));
            sim.set_input("c", &Bits::from_u64(2, if change == "enable" { 1 } else { 0 }));
            sim.step().expect("ciclo");
            if change == "dos relojes" {
                sim.set_input("c", &Bits::from_u64(2, 2));
                sim.settle().expect("flanco");
            }
            let w = (a * 7) & 15;
            let want = match change {
                "bit sin usar" => w & 3 | w >> 1 & 4,
                "bit invertido" => w ^ 8,
                _ => w,
            };
            assert_eq!(sim.output("q").map(|b| b.to_u64()), Some(want), "{change} dirección {a}");
        }
    }
}

/// 48 bits x 300 palabras con tres lecturas: 2 grupos de puertos x 3 carriles de 16 bits.
#[test]
fn wide_deep_memory_with_three_read_ports() {
    let mut d = LogicDesign::new("ancha");
    let clk = inputs(&mut d, "clk", 1)[0];
    let en = inputs(&mut d, "en", 1)[0];
    let wa = inputs(&mut d, "wa", 9);
    let wd = inputs(&mut d, "wd", 48);
    let mut reads = Vec::new();
    for p in 0..3 {
        let addr = inputs(&mut d, &format!("a{p}"), 9);
        let data: Vec<Lit> = (0..48).map(|_| d.net.input()).collect();
        port(&mut d, &format!("q{p}"), PortDir::Output, &data);
        reads.push(LRead { addr, data, clk: None });
    }
    let word = |i: u64| i.wrapping_mul(0x9E37_79B9_7F4A) & 0xFFFF_FFFF_FFFF;
    let write = Some(LWrite { clk, en, addr: wa, data: wd });
    let init = (0..300).map(word).collect();
    d.mems.push(LMem { name: "m".into(), width: 48, depth: 300, init, reads, write });
    let n = map(d);
    assert_eq!(n.brams.len(), 6);
    assert_eq!(n.memories[0].blocks, vec![0, 1, 2, 3, 4, 5]);
    assert_eq!(n.brams.iter().map(|b| b.bit_offset).collect::<Vec<_>>(), vec![0, 16, 32, 0, 16, 32]);
    assert_eq!(n.brams.iter().map(|b| b.read_ports.len()).collect::<Vec<_>>(), vec![2, 2, 2, 1, 1, 1]);
    let mut sim = GateSim::new(Arc::new(n), None).expect("simula");
    let mut model: Vec<u64> = (0..300).map(word).collect();
    let mut r = Rng(77);
    for k in 0..400u64 {
        let (a, v, on) = (r.below(320), word(k + 1000), r.below(3) > 0);
        sim.set_input("en", &Bits::from_bool(on));
        sim.set_input("wa", &Bits::from_u64(9, a as u64));
        sim.set_input("wd", &Bits::from_u64(48, v));
        sim.step().expect("ciclo");
        if on && a < 300 {
            model[a] = v;
        }
        for p in 0..3 {
            let a = r.below(320);
            sim.set_input(&format!("a{p}"), &Bits::from_u64(9, a as u64));
            sim.settle().expect("lectura");
            let got = sim.output(&format!("q{p}")).map(|b| b.to_u64());
            assert_eq!(got, Some(model.get(a).copied().unwrap_or(0)), "puerto {p} dirección {a}");
        }
    }
    assert_eq!(sim.read_memory("m"), Some(model));
}

/// Una sonda puede acabar en una constante, en un net en polaridad negativa o desaparecer.
#[test]
fn probes_follow_constants_and_inversions() {
    let mut d = LogicDesign::new("sondas");
    let a = inputs(&mut d, "a", 2);
    let w = d.net.wire("w", Loc::default());
    assert!(d.net.connect(w, !a[0]));
    let both = d.net.and(a[0], a[1]);
    let unused = d.net.or(a[0], a[1]);
    port(&mut d, "y", PortDir::Output, &[both]);
    d.probes.push(("mixta".into(), vec![w, Lit::TRUE, !both, Lit::FALSE]));
    d.probes.push(("perdida".into(), vec![unused]));
    let sim = &mut GateSim::new(Arc::new(map(d)), None).expect("simula");
    assert_eq!(sim.signal_index("perdida"), None);
    let i = sim.signal_index("mixta").expect("sonda");
    for v in 0..4u64 {
        sim.set_input("a", &Bits::from_u64(2, v));
        sim.settle().expect("estable");
        let want = !v & 1 | 2 | ((v != 3) as u64) << 2;
        assert_eq!(sim.signal(i).map(|b| b.to_u64()), Some(want), "a = {v}");
    }
}
