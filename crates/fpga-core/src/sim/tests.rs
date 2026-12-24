//! Pruebas con netlists y diseños construidos a mano.

use super::*;
use crate::design::*;
use crate::netlist::*;
use std::sync::Arc;

const BUF: u16 = 0xAAAA;
const INV: u16 = 0x5555;
const XOR2: u16 = 0x6666;
const AND2: u16 = 0x8888;
/// `in2 ? in1 : in0`
const MUX: u16 = 0xCACA;

#[derive(Default)]
struct Nl(Netlist);

impl Nl {
    fn new() -> Self {
        Nl(Netlist { name: "top".into(), num_nets: 2, net_names: vec!["0".into(), "1".into()], ..Netlist::default() })
    }
    fn net(&mut self) -> NetId {
        self.0.num_nets += 1;
        let id = self.0.num_nets - 1;
        self.0.net_names.push(format!("n{id}"));
        id
    }
    fn nets(&mut self, n: usize) -> Vec<NetId> {
        (0..n).map(|_| self.net()).collect()
    }
    fn probe(&mut self, name: &str, nets: &[NetId]) {
        let bits = nets.iter().map(|&net| Probe { net, inverted: false }).collect();
        self.0.signals.push(NamedSignal { name: name.into(), bits });
    }
    fn port(&mut self, name: &str, dir: PortDir, nets: &[NetId]) {
        self.0.ports.push(TopPort { name: name.into(), dir, nets: nets.to_vec() });
        self.probe(name, nets);
    }
    fn input(&mut self, name: &str, width: usize) -> Vec<NetId> {
        let nets = self.nets(width);
        self.port(name, PortDir::Input, &nets);
        nets
    }
    fn bit(&mut self, name: &str) -> NetId {
        self.input(name, 1)[0]
    }
    fn output(&mut self, name: &str, nets: &[NetId]) {
        self.port(name, PortDir::Output, nets);
    }
    fn lut(&mut self, ins: &[NetId], truth_table: u16) -> NetId {
        let output = self.net();
        self.lut_to(ins, truth_table, output, false);
        output
    }
    fn lut_to(&mut self, ins: &[NetId], truth_table: u16, output: NetId, latch: bool) {
        let mut inputs = [NET0; 4];
        inputs[..ins.len()].copy_from_slice(ins);
        self.0.luts.push(Lut4 { inputs, truth_table, output, latch });
    }
    /// Latch transparente con `en` a nivel alto.
    fn latch(&mut self, en: NetId, d: NetId) -> NetId {
        let q = self.net();
        let m = self.lut(&[q, d, en], MUX);
        self.lut_to(&[m], BUF, q, true);
        q
    }
    fn dff_to(&mut self, q: NetId, clk: NetId, d: NetId, rst: Option<(NetId, bool)>, init: bool) {
        let rst_val = rst.is_some_and(|r| r.1);
        self.0.dffs.push(Dff { clk, rst: rst.map(|r| r.0), rst_val, d, q, init });
    }
    fn dff(&mut self, clk: NetId, d: NetId) -> NetId {
        let q = self.net();
        self.dff_to(q, clk, d, None, false);
        q
    }
    /// Contador de `width` bits con habilitación opcional.
    fn counter(&mut self, clk: NetId, width: usize, en: NetId, rst: Option<NetId>) -> Vec<NetId> {
        let q = self.nets(width);
        let mut carry = en;
        for &b in &q {
            let d = self.lut(&[b, carry], XOR2);
            carry = self.lut(&[b, carry], AND2);
            self.dff_to(b, clk, d, rst.map(|r| (r, false)), false);
        }
        q
    }
    fn sim(self) -> GateSim {
        GateSim::new(Arc::new(self.0), None).expect("netlist válida")
    }
}

#[derive(Default)]
struct Rtl(Design);

fn e(sig: SigId, width: u32) -> Expr {
    Expr::signal(sig, width)
}
fn k(width: u32, v: u64) -> Expr {
    Expr::constant(Bits::from_u64(width, v))
}
fn lv(sig: SigId, width: u32) -> LValue {
    LValue::Sig { sig, lsb: 0, width }
}
fn bit_of(sig: SigId, lsb: u32) -> LValue {
    LValue::Sig { sig, lsb, width: 1 }
}
fn set(lhs: LValue, rhs: Expr, blocking: bool) -> Stmt {
    Stmt::Assign { lhs, rhs, blocking, loc: Loc::default() }
}
fn when(cond: Expr, then_s: Stmt, else_s: Option<Stmt>) -> Stmt {
    Stmt::If { cond, then_s: Box::new(then_s), else_s: else_s.map(Box::new), loc: Loc::default() }
}
fn edge(sig: SigId, posedge: bool) -> Edge {
    Edge { sig, bit: 0, posedge }
}

impl Rtl {
    fn sig(&mut self, name: &str, width: u32) -> SigId {
        self.reg(name, width, 0)
    }
    fn reg(&mut self, name: &str, width: u32, init: u64) -> SigId {
        self.0.signals.push(Signal {
            name: name.into(),
            width,
            lsb: 0,
            is_reg: true,
            init: Bits::from_u64(width, init),
            loc: Loc::default(),
        });
        self.0.signals.len() - 1
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let signal = self.sig(name, width);
        self.0.ports.push(DesignPort { name: name.into(), dir: PortDir::Input, signal });
        signal
    }
    fn output(&mut self, name: &str, width: u32) -> SigId {
        let signal = self.sig(name, width);
        self.expose(name, signal);
        signal
    }
    fn expose(&mut self, name: &str, signal: SigId) {
        self.0.ports.push(DesignPort { name: name.into(), dir: PortDir::Output, signal });
    }
    fn memory(&mut self, name: &str, width: u32, init: Vec<u64>) -> MemId {
        let depth = init.len() as u32;
        self.0.memories.push(Memory { name: name.into(), width, depth, init, loc: Loc::default() });
        self.0.memories.len() - 1
    }
    fn assign(&mut self, lhs: LValue, rhs: Expr) {
        self.0.assigns.push(Assign { lhs, rhs, loc: Loc::default() });
    }
    fn process(&mut self, kind: ProcessKind, body: Vec<Stmt>) {
        self.0.processes.push(Process { kind, body: Stmt::Block(body), loc: Loc::default() });
    }
    fn comb(&mut self, body: Vec<Stmt>) {
        self.process(ProcessKind::Comb, body);
    }
    fn seq(&mut self, clock: Edge, body: Vec<Stmt>) {
        self.process(ProcessKind::Seq { clock, async_reset: None }, body);
    }
    fn sim(&self) -> BehavioralSim {
        BehavioralSim::new(&self.0, None).expect("diseño válido")
    }
}

fn prng(seed: u64) -> impl FnMut() -> u64 {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    }
}

fn equivalent(d: Rtl, n: Nl) -> EquivalenceReport {
    let mut rnd = prng(7);
    let mut stim = |_: u64, _: &str, w: u32| Bits::from_u64(w, rnd() >> 20);
    check_equivalence(&Arc::new(d.0), &Arc::new(n.0), 400, &mut stim).unwrap_or_else(|m| panic!("{m}"))
}

fn out(s: &dyn Simulator, port: &str) -> u64 {
    s.output(port).expect("salida").to_u64()
}
fn drive(s: &mut dyn Simulator, port: &str, v: u64) {
    assert!(s.set_input(port, &Bits::from_u64(64, v)), "entrada {port}");
    s.settle().expect("estable");
}

fn counter_netlist() -> Nl {
    let mut n = Nl::new();
    let (clk, rst, en) = (n.bit("clk"), n.bit("rst"), n.bit("en"));
    let q = n.counter(clk, 4, en, Some(rst));
    n.output("q", &q);
    n
}

fn counter_design() -> Rtl {
    let mut d = Rtl::default();
    let (clk, rst, en) = (d.input("clk", 1), d.input("rst", 1), d.input("en", 1));
    let q = d.output("q", 4);
    let next = Expr::binary(BinaryOp::Add, e(q, 4), k(4, 1));
    let reset = AsyncReset { edge: edge(rst, true), body: Box::new(set(lv(q, 4), k(4, 0), false)) };
    d.process(
        ProcessKind::Seq { clock: edge(clk, true), async_reset: Some(reset) },
        vec![when(e(en, 1), set(lv(q, 4), next, false), None)],
    );
    d
}

#[test]
fn counter_with_async_reset() {
    let (gate, rtl) = (counter_netlist().sim(), counter_design().sim());
    assert_eq!((gate.clock_ports(), rtl.clock_ports()), (&["clk".to_string()][..], &["clk".to_string()][..]));
    for s in [&mut gate.clone() as &mut dyn Simulator, &mut rtl.clone()] {
        assert!(!s.set_input("nada", &Bits::zero(1)) && !s.set_input("q", &Bits::zero(4)));
        assert!(s.output("clk").is_none());
        drive(s, "en", 1);
        for i in 1..=20 {
            s.step().unwrap();
            assert_eq!((out(s, "q"), s.cycle()), (i % 16, i));
        }
        // El reset actúa sin esperar al reloj y domina mientras está activo.
        drive(s, "rst", 1);
        assert_eq!(out(s, "q"), 0);
        s.step().unwrap();
        assert_eq!(out(s, "q"), 0);
        drive(s, "rst", 0);
        s.step().unwrap();
        assert_eq!(out(s, "q"), 1);
        // `reset()` conserva las entradas.
        s.reset();
        assert_eq!((out(s, "q"), s.cycle()), (0, 0));
        s.step().unwrap();
        assert_eq!(out(s, "q"), 1);
    }
    let r = equivalent(counter_design(), counter_netlist());
    assert_eq!((r.cycles, r.comparisons, r.clock_ports), (400, 1200, vec!["clk".to_string()]));
}

#[test]
fn equivalence_reports_the_first_mismatch() {
    let mut n = counter_netlist();
    // Invierte la función del bit 2.
    n.0.luts[4].truth_table ^= 0xFFFF;
    let r = check_equivalence(&Arc::new(counter_design().0), &Arc::new(n.0), 10, &mut |_, p, w| {
        Bits::from_u64(w, (p == "en") as u64)
    });
    match r {
        Err(EquivalenceMismatch::Output { cycle: 0, phase: Phase::ClockHigh, port, expected, got }) => {
            assert_eq!((port.as_str(), expected.to_u64(), got.to_u64()), ("q", 1, 5));
        }
        r => panic!("{r:?}"),
    }
    let mut n = counter_netlist();
    n.0.ports[2].name = "otro".into();
    let r = check_equivalence(&Arc::new(counter_design().0), &Arc::new(n.0), 1, &mut |_, _, w| Bits::zero(w));
    assert!(matches!(r, Err(EquivalenceMismatch::Interface(_))));
}

/// Reset activo a nivel bajo: con las entradas a 0 está activo desde el encendido.
#[test]
fn async_reset_is_a_level_from_power_on() {
    let mut n = Nl::new();
    let (clk, rst_n) = (n.bit("clk"), n.bit("rst_n"));
    let rst = n.lut(&[rst_n], INV);
    let q = n.net();
    let d = n.lut(&[q], INV);
    n.dff_to(q, clk, d, Some((rst, true)), false);
    // Un registro con reloj en flanco de bajada de `q` no debe ver el 0 -> 1 del encendido.
    let q_n = n.lut(&[q], INV);
    let p = n.dff(q, NET1);
    let r = n.dff(q_n, NET1);
    n.output("q", &[q]);
    n.output("p", &[p]);
    n.output("r", &[r]);

    let mut d = Rtl::default();
    let (clk, rst_n) = (d.input("clk", 1), d.input("rst_n", 1));
    let (q, p, r) = (d.output("q", 1), d.output("p", 1), d.output("r", 1));
    let reset = AsyncReset { edge: edge(rst_n, false), body: Box::new(set(lv(q, 1), k(1, 1), false)) };
    d.process(
        ProcessKind::Seq { clock: edge(clk, true), async_reset: Some(reset) },
        vec![set(lv(q, 1), Expr::unary(UnaryOp::Not, e(q, 1)), false)],
    );
    d.seq(edge(q, true), vec![set(lv(p, 1), k(1, 1), false)]);
    d.seq(edge(q, false), vec![set(lv(r, 1), k(1, 1), false)]);

    for s in [&mut Nl(n.0.clone()).sim() as &mut dyn Simulator, &mut d.sim()] {
        assert_eq!((out(s, "q"), out(s, "p"), out(s, "r")), (1, 0, 0));
        s.step().unwrap();
        assert_eq!((out(s, "q"), out(s, "p"), out(s, "r")), (1, 0, 0));
        drive(s, "rst_n", 1);
        s.step().unwrap();
        assert_eq!((out(s, "q"), out(s, "p"), out(s, "r")), (0, 0, 1));
        s.step().unwrap();
        assert_eq!((out(s, "q"), out(s, "p"), out(s, "r")), (1, 1, 1));
    }
    equivalent(d, n);
}

/// Contador asíncrono de 3 etapas más un registro del reloj principal que muestrea el valor previo.
#[test]
fn derived_and_negative_clocks() {
    let mut n = Nl::new();
    let clk = n.bit("clk");
    let q = n.nets(3);
    let mut c = clk;
    for &b in &q {
        let d = n.lut(&[b], INV);
        n.dff_to(b, c, d, None, false);
        c = n.lut(&[b], INV);
    }
    let sample = n.dff(clk, q[0]);
    let clk_n = n.lut(&[clk], INV);
    let neg = n.dff(clk_n, q[0]);
    n.output("q", &q);
    n.output("s", &[sample]);
    n.output("neg", &[neg]);

    let mut d = Rtl::default();
    let clk = d.input("clk", 1);
    let (q, s, neg) = (d.output("q", 3), d.output("s", 1), d.output("neg", 1));
    for i in 0..3 {
        let clock = if i == 0 { edge(clk, true) } else { Edge { sig: q, bit: i - 1, posedge: false } };
        let b = Expr::slice(e(q, 3), i, 1);
        d.seq(clock, vec![set(bit_of(q, i), Expr::unary(UnaryOp::Not, b), false)]);
    }
    d.seq(edge(clk, true), vec![set(lv(s, 1), Expr::slice(e(q, 3), 0, 1), false)]);
    d.seq(edge(clk, false), vec![set(lv(neg, 1), Expr::slice(e(q, 3), 0, 1), false)]);

    for s in [&mut Nl(n.0.clone()).sim() as &mut dyn Simulator, &mut d.sim()] {
        for i in 1..20u64 {
            s.step().unwrap();
            assert_eq!((out(s, "q"), out(s, "s"), out(s, "neg")), (i % 8, (i - 1) % 2, i % 2));
        }
        // El reloj también puede accionarse a mano, y `step()` completa el ciclo pendiente.
        let q = out(s, "q");
        drive(s, "clk", 1);
        assert_eq!(out(s, "q"), (q + 1) % 8);
        s.step().unwrap();
        assert_eq!((out(s, "q"), s.cycle()), ((q + 2) % 8, 20));
    }
    equivalent(d, n);
}

#[test]
fn buttons_can_act_as_clocks() {
    let mut n = Nl::new();
    let (_, btn) = (n.bit("clk"), n.bit("btn"));
    let q = n.counter(btn, 3, NET1, None);
    n.output("q", &q);
    let netlist = Arc::new(n.0);
    let mut s = GateSim::new(netlist.clone(), Some(&["clk".to_string()])).unwrap();
    for i in 1..6 {
        s.step().unwrap();
        drive(&mut s, "btn", 1);
        assert_eq!(out(&s, "q"), i);
        s.step().unwrap();
        drive(&mut s, "btn", 0);
        assert_eq!(out(&s, "q"), i);
    }
    // Por omisión solo se detectan los relojes que realmente alimentan algún registro.
    assert_eq!(GateSim::new(netlist.clone(), None).unwrap().clock_ports(), ["btn"]);
    let bad = GateSim::new(netlist, Some(&["q".to_string()]));
    assert_eq!(bad.err(), Some(SimError::NotAClock("q".into())));
}

/// Un diseño sin relojes solo se estabiliza y cuenta ciclos.
#[test]
fn step_without_clocks_just_settles() {
    let mut n = Nl::new();
    let a = n.input("a", 2);
    let y = n.lut(&a, AND2);
    n.output("y", &[y]);
    let mut s = n.sim();
    s.set_input("a", &Bits::from_u64(9, 0x103));
    assert_eq!(out(&s, "y"), 0);
    s.step().unwrap();
    assert_eq!((out(&s, "y"), s.cycle()), (1, 1));
    assert!(s.set_input_bit("a", 0, false) && !s.set_input_bit("a", 2, true) && !s.set_input_net(y, true));
    s.settle().unwrap();
    assert_eq!(out(&s, "y"), 0);
}

/// Dos latches en cascada donde la habilitación del segundo depende del primero: en un orden de
/// evaluación ingenuo aparece un pulso espurio que el segundo latch capturaría.
#[test]
fn latches_hold_and_ignore_glitches() {
    let mut n = Nl::new();
    let (en, x, y) = (n.bit("en"), n.bit("x"), n.bit("y"));
    let q1 = n.latch(en, x);
    let en2 = n.lut(&[x, q1, en], 0x2020); // x & !q1 & en
    let q2 = n.latch(en2, y);
    n.output("q1", &[q1]);
    n.output("q2", &[q2]);

    let mut d = Rtl::default();
    let (en, x, y) = (d.input("en", 1), d.input("x", 1), d.input("y", 1));
    let (q1, q2, en2) = (d.output("q1", 1), d.output("q2", 1), d.sig("en2", 1));
    let not = |s| Expr::unary(UnaryOp::Not, e(s, 1));
    let and = |a, b| Expr::binary(BinaryOp::And, a, b);
    // Un único proceso con ambos latches: `en2` crea una dependencia circular aparente.
    d.comb(vec![
        when(e(en2, 1), set(lv(q2, 1), e(y, 1), true), Some(set(lv(q2, 1), e(q2, 1), true))),
        when(e(en, 1), set(lv(q1, 1), e(x, 1), true), None),
    ]);
    d.assign(lv(en2, 1), and(and(e(x, 1), not(q1)), e(en, 1)));

    for s in [&mut Nl(n.0.clone()).sim() as &mut dyn Simulator, &mut d.sim()] {
        drive(s, "x", 1);
        drive(s, "y", 1);
        assert_eq!((out(s, "q1"), out(s, "q2")), (0, 0));
        drive(s, "en", 1);
        assert_eq!((out(s, "q1"), out(s, "q2")), (1, 0));
        drive(s, "en", 0);
        drive(s, "x", 0);
        assert_eq!((out(s, "q1"), out(s, "q2")), (1, 0));
        s.reset();
        assert_eq!(out(s, "q1"), 0);
    }
    equivalent(d, n);
}

/// Memoria de 300x40 (dos carriles de 16 bits y uno de 8) con tres lecturas (dos grupos replicados):
/// una asíncrona, una registrada y otra asíncrona, y escritura con habilitación.
fn memory_pair() -> (Rtl, Nl) {
    let init: Vec<u64> = (0..300u64).map(|i| i.wrapping_mul(0x1_2345_6789) & word_mask(40)).collect();
    let mut n = Nl::new();
    let (clk, we) = (n.bit("clk"), n.bit("we"));
    let (wa, wd) = (n.input("wa", 9), n.input("wd", 40));
    let ra: Vec<_> = (0..3).map(|i| n.input(&format!("ra{i}"), 9)).collect();
    let rd: Vec<_> = (0..3).map(|_| n.nets(40)).collect();
    for group in [0..2, 2..3] {
        for off in [0usize, 16, 32] {
            let w = 16.min(40 - off);
            let port = |i: usize| BramReadPort {
                addr: ra[i].clone(),
                data: rd[i][off..off + w].to_vec(),
                clk: (i == 1).then_some(clk),
            };
            let data = wd[off..off + w].to_vec();
            n.0.brams.push(Bram {
                name: format!("m#{}", n.0.brams.len()),
                width: w as u32,
                depth: 300,
                read_ports: group.clone().map(port).collect(),
                write_port: Some(BramWritePort { clk, en: we, addr: wa.clone(), data }),
                init_data: init.iter().map(|v| (v >> off) as u32 & word_mask(w as u32) as u32).collect(),
                memory: 0,
                bit_offset: off as u32,
            });
        }
    }
    n.0.memories.push(MemoryInfo { name: "m".into(), width: 40, depth: 300, blocks: (0..6).collect() });
    for (i, r) in rd.iter().enumerate() {
        n.output(&format!("rd{i}"), r);
    }

    let mut d = Rtl::default();
    let (clk, we) = (d.input("clk", 1), d.input("we", 1));
    let (wa, wd) = (d.input("wa", 9), d.input("wd", 40));
    let ra: Vec<_> = (0..3).map(|i| d.input(&format!("ra{i}"), 9)).collect();
    let rd: Vec<_> = (0..3).map(|i| d.output(&format!("rd{i}"), 40)).collect();
    let mem = d.memory("m", 40, init);
    let read = |a| Expr { kind: ExprKind::MemRead { mem, addr: Box::new(e(a, 9)) }, width: 40 };
    d.assign(lv(rd[0], 40), read(ra[0]));
    d.assign(lv(rd[2], 40), read(ra[2]));
    let write = set(LValue::Mem { mem, addr: e(wa, 9), lsb: 0, width: 40 }, e(wd, 40), false);
    d.seq(edge(clk, true), vec![when(e(we, 1), write, None), set(lv(rd[1], 40), read(ra[1]), false)]);
    (d, n)
}

#[test]
fn memories_read_write_and_load() {
    let (d, n) = memory_pair();
    for s in [&mut Nl(n.0.clone()).sim() as &mut dyn Simulator, &mut d.sim()] {
        let word = |i: u64| i.wrapping_mul(0x1_2345_6789) & word_mask(40);
        for p in ["wa", "ra0", "ra1", "ra2"] {
            drive(s, p, 5);
        }
        drive(s, "wd", 0xAB_CDEF_0123);
        drive(s, "we", 1);
        // Lectura asíncrona inmediata; la registrada aún está a 0.
        assert_eq!((out(s, "rd0"), out(s, "rd1"), out(s, "rd2")), (word(5), 0, word(5)));
        s.step().unwrap();
        // La registrada captura el contenido anterior a la escritura del mismo flanco.
        assert_eq!((out(s, "rd0"), out(s, "rd1"), out(s, "rd2")), (0xAB_CDEF_0123, word(5), 0xAB_CDEF_0123));
        assert_eq!(s.read_memory("m").unwrap()[5], 0xAB_CDEF_0123);
        // Fuera de rango: lee 0 y no escribe.
        for p in ["wa", "ra0", "ra1", "ra2"] {
            drive(s, p, 300);
        }
        let before = s.read_memory("m");
        s.step().unwrap();
        assert_eq!((out(s, "rd0"), out(s, "rd1"), out(s, "rd2")), (0, 0, 0));
        assert_eq!(s.read_memory("m"), before);

        // Una imagen nueva actúa en el acto y sustituye a la de configuración.
        drive(s, "we", 0);
        drive(s, "ra0", 1);
        s.load_memory("m", &[7, u64::MAX]).unwrap();
        assert_eq!(out(s, "rd0"), word_mask(40));
        let m = s.read_memory("m").unwrap();
        assert_eq!((m.len(), m[0], m[1], m[2], m[299]), (300, 7, word_mask(40), 0, 0));
        drive(s, "we", 1);
        drive(s, "wa", 1);
        s.step().unwrap();
        assert_eq!(out(s, "rd0"), 0xAB_CDEF_0123);
        s.reset();
        assert_eq!((out(s, "rd0"), out(s, "rd1")), (word_mask(40), 0));
        assert_eq!(s.load_memory("x", &[]), Err(SimError::UnknownMemory("x".into())));
        let big = SimError::MemoryTooSmall { name: "m".into(), depth: 300, words: 301 };
        assert_eq!(s.load_memory("m", &[0; 301]), Err(big));
        assert!(s.read_memory("x").is_none());
    }
    assert_eq!(equivalent(d, n).memories, ["m"]);
}

#[test]
fn byte_lane_writes_merge() {
    let mut d = Rtl::default();
    let (clk, be, wd) = (d.input("clk", 1), d.input("be", 4), d.input("wd", 32));
    let mem = d.memory("ram", 32, vec![0x1122_3344; 4]);
    let lane = |i: u32| {
        let lhs = LValue::Mem { mem, addr: k(2, 2), lsb: 8 * i, width: 8 };
        when(Expr::slice(e(be, 4), i, 1), set(lhs, Expr::slice(e(wd, 32), 8 * i, 8), false), None)
    };
    d.seq(edge(clk, true), (0..4).map(lane).collect());
    let mut s = d.sim();
    drive(&mut s, "wd", 0xAABB_CCDD);
    drive(&mut s, "be", 0b0101);
    s.step().unwrap();
    assert_eq!(s.read_memory("ram").unwrap(), [0x1122_3344, 0x1122_3344, 0x11BB_33DD, 0x1122_3344]);
}

/// `c[i+1] = c[i]` es una dependencia de la señal consigo misma pero no un bucle.
#[test]
fn vector_self_dependency_converges() {
    const W: u32 = 64;
    for style in 0..3 {
        let mut d = Rtl::default();
        let (a, c) = (d.input("a", 1), d.output("c", W));
        // Con asignaciones independientes, dentro de un proceso en el peor orden, o leyendo el vector
        // entero (que pasa por el nodo agregador).
        let copy = |i: u32| (bit_of(c, i), Expr::slice(e(c, W), i - 1, 1));
        let wide = |i: u32| {
            let sh = Expr::binary(BinaryOp::Shr, e(c, W), k(7, i as u64 - 1));
            (bit_of(c, i), sh.resize(1, false))
        };
        let first = (bit_of(c, 0), e(a, 1));
        match style {
            0 => (1..W).rev().map(copy).chain([first]).for_each(|(l, r)| d.assign(l, r)),
            1 => {
                let body = (1..W).rev().map(copy).chain([first]).map(|(l, r)| set(l, r, true));
                d.comb(body.collect());
            }
            _ => (1..W).rev().map(wide).chain([first]).for_each(|(l, r)| d.assign(l, r)),
        }
        let mut s = d.sim();
        for v in [1, 0, 1] {
            drive(&mut s, "a", v);
            assert_eq!(out(&s, "c"), if v == 1 { u64::MAX } else { 0 }, "estilo {style}");
        }
    }
}

#[test]
fn blocking_and_nonblocking_semantics() {
    let mut d = Rtl::default();
    let clk = d.input("clk", 1);
    let (a, b, t, y) = (d.reg("a", 8, 1), d.reg("b", 8, 2), d.sig("t", 8), d.sig("y", 8));
    for (n, s) in [("a", a), ("b", b), ("t", t), ("y", y)] {
        d.expose(n, s);
    }
    // Intercambio, variable temporal bloqueante y otro proceso que ve la instantánea previa.
    d.seq(edge(clk, true), vec![set(lv(a, 8), e(b, 8), false), set(lv(b, 8), e(a, 8), false)]);
    d.seq(edge(clk, true), vec![set(lv(y, 8), e(t, 8), false)]);
    let sum = Expr::binary(BinaryOp::Add, e(a, 8), e(b, 8));
    d.seq(edge(clk, true), vec![set(lv(t, 8), sum, true), set(lv(t, 8), Expr::unary(UnaryOp::Neg, e(t, 8)), true)]);
    let mut s = d.sim();
    let state = |s: &BehavioralSim| ["a", "b", "t", "y"].map(|p| out(s, p));
    assert_eq!(state(&s), [1, 2, 0, 0]);
    s.step().unwrap();
    assert_eq!(state(&s), [2, 1, 0xFD, 0]);
    s.step().unwrap();
    assert_eq!(state(&s), [1, 2, 0xFD, 0xFD]);
    assert_eq!(s.signal("t"), Some(Bits::from_u64(8, 0xFD)));
    assert_eq!(s.signal("zz"), None);
}

#[test]
fn case_dynamic_ranges_and_concat() {
    let mut d = Rtl::default();
    let (s, x) = (d.input("s", 4), d.input("x", 8));
    let (y, z, hi, lo) = (d.output("y", 8), d.output("z", 2), d.output("hi", 3), d.output("lo", 5));
    let arm = |v: Expr, mask: Option<u64>, r: u64| CaseArm {
        patterns: vec![CasePattern { value: v, mask: mask.map(|m| Bits::from_u64(4, m)) }],
        body: set(lv(z, 2), k(2, r), true),
    };
    let arms = vec![arm(k(4, 0b1000), Some(0b1000), 1), arm(e(x, 8).resize(4, false), None, 2), arm(k(4, 3), None, 3)];
    d.comb(vec![
        set(lv(y, 8), k(8, 0), true),
        // Los bits que caen fuera de la señal se descartan.
        set(LValue::Dyn { sig: y, offset: e(s, 4), width: 4 }, k(4, 0xF), true),
        set(LValue::Concat(vec![lv(hi, 3), lv(lo, 5)]), e(x, 8), true),
        Stmt::Case {
            subject: e(s, 4),
            arms,
            default: Some(Box::new(set(lv(z, 2), k(2, 0), true))),
            loc: Loc::default(),
        },
    ]);
    let dynsel = ExprKind::DynSlice { base: Box::new(e(x, 8)), offset: Box::new(e(s, 4)) };
    let w = d.output("w", 4);
    d.assign(lv(w, 4), Expr { kind: dynsel, width: 4 });
    let mut sim = d.sim();
    for sel in 0..16u64 {
        for v in 0..256u64 {
            sim.set_input("s", &Bits::from_u64(4, sel));
            sim.set_input("x", &Bits::from_u64(8, v));
            sim.settle().unwrap();
            assert_eq!(out(&sim, "y"), (0xF << sel) & 0xFF);
            assert_eq!(out(&sim, "w"), (v >> sel) & 0xF);
            assert_eq!((out(&sim, "hi"), out(&sim, "lo")), (v >> 5, v & 31));
            let z = if sel >= 8 {
                1
            } else if v & 15 == sel {
                2
            } else {
                3 * (sel == 3) as u64
            };
            assert_eq!(out(&sim, "z"), z);
        }
    }
}

#[test]
fn oscillation_is_an_error() {
    // Lazo combinacional que solo oscila con `en = 1`.
    let mut n = Nl::new();
    let en = n.bit("en");
    let q = n.net();
    let x = n.lut(&[q, en], XOR2);
    n.lut_to(&[x], BUF, q, true);
    n.output("q", &[q]);
    let mut d = Rtl::default();
    let (en, q) = (d.input("en", 1), d.output("q", 1));
    d.assign(lv(q, 1), Expr::binary(BinaryOp::Xor, e(q, 1), e(en, 1)));
    // Dos registros que se dan reloj mutuamente sin fin.
    let mut m = Nl::new();
    let en = m.bit("en");
    let (t, u) = (m.net(), m.net());
    let x = m.lut(&[t, u, en], 0x6060);
    let x_n = m.lut(&[t, u, en], 0x9090);
    for (q, clk) in [(t, x), (u, x_n)] {
        let d = m.lut(&[q], INV);
        m.dff_to(q, clk, d, None, false);
    }
    m.output("q", &[t]);
    for s in [&mut n.sim() as &mut dyn Simulator, &mut d.sim(), &mut m.sim()] {
        s.step().unwrap();
        s.set_input("en", &Bits::ones(1));
        for _ in 0..2 {
            match s.settle() {
                Err(SimError::Unstable { signals }) => assert!(!signals.is_empty()),
                r => panic!("{r:?}"),
            }
        }
        assert!(s.step().is_err());
        assert_eq!(s.cycle(), 1);
        s.set_input("en", &Bits::zero(1));
        s.reset();
        s.step().unwrap();
    }
    let mut n = Nl::new();
    let q = n.net();
    let x = n.lut(&[q], INV);
    n.lut_to(&[x], BUF, q, true);
    assert!(matches!(GateSim::new(Arc::new(n.0), None), Err(SimError::Unstable { .. })));
}

#[test]
fn malformed_netlists_never_panic() {
    let (_, n) = memory_pair();
    let bases = [counter_netlist().0, n.0];
    for seed in 0..600 {
        let mut rnd = prng(seed + 1);
        let mut nl = bases[seed as usize % 2].clone();
        for _ in 0..1 + rnd() % 2 {
            let any = |r: u64, n: usize| r as usize % n.max(1);
            let net = match rnd() % 4 {
                0 => rnd() as u32,
                _ => rnd() as u32 % (nl.num_nets + 2),
            };
            match rnd() % 12 {
                0 => nl.num_nets = net,
                1 => nl.net_names.clear(),
                2 => nl.ports[any(rnd(), 3)].nets[0] = net,
                3 => nl.signals[0].bits[0].net = net,
                4 => nl.ports.truncate(2),
                r if nl.brams.is_empty() => match r {
                    5..=7 => nl.luts[any(rnd(), 8)].inputs[any(rnd(), 4)] = net,
                    8 => nl.luts[any(rnd(), 8)].output = net,
                    9 => nl.dffs[any(rnd(), 4)].clk = net,
                    10 => nl.dffs[any(rnd(), 4)].rst = Some(net),
                    _ => nl.luts[any(rnd(), 8)].latch = true,
                },
                r => {
                    let b = &mut nl.brams[any(rnd(), 6)];
                    match r {
                        5 => b.width = net,
                        6 => b.depth = net,
                        7 => b.bit_offset = net,
                        8 => b.init_data.resize(net as usize % 1000, 1),
                        9 => b.read_ports[0].addr.resize(net as usize % 100, NET1),
                        10 => b.read_ports[0].data.truncate(3),
                        _ => nl.memories[0].blocks.push(net as usize),
                    }
                }
            }
        }
        if let Ok(mut s) = GateSim::new(Arc::new(nl), None) {
            for i in 0..5 {
                for p in ["en", "rst", "we", "wa", "ra0", "ra1"] {
                    s.set_input(p, &Bits::from_u64(16, rnd()));
                }
                let _ = s.step();
                s.output("q");
                let _ = s.load_memory("m", &[i; 300]);
                s.read_memory("m");
            }
            s.activity();
            (0..s.netlist().signals.len()).for_each(|i| drop(s.signal(i)));
        }
    }
}

#[test]
fn malformed_designs_are_rejected() {
    let build = |f: &dyn Fn(&mut Rtl, SigId)| {
        let mut d = Rtl::default();
        let a = d.input("a", 4);
        f(&mut d, a);
        BehavioralSim::new(&d.0, None).map(|_| ())
    };
    let invalid = |r| assert!(matches!(r, Err(SimError::Invalid(_))), "{r:?}");
    assert_eq!(build(&|_, _| ()), Ok(()));
    invalid(build(&|d, a| d.assign(lv(99, 4), e(a, 4))));
    invalid(build(&|d, a| d.assign(lv(a, 4), e(99, 4))));
    invalid(build(&|d, a| d.assign(lv(a, 4), e(a, 0))));
    invalid(build(&|d, a| d.assign(lv(a, 4), k(1, 0).resize(u32::MAX, true))));
    invalid(build(&|d, _| d.seq(edge(99, true), vec![])));
    invalid(build(&|d, _| d.expose("x", 99)));
    invalid(build(&|d, _| {
        let mem = d.memory("m", 4, vec![]);
        d.0.memories[mem].depth = u32::MAX;
    }));
    invalid(build(&|d, a| {
        let mem = d.memory("m", 4, vec![0; 4]);
        d.comb(vec![set(LValue::Mem { mem, addr: k(2, 0), lsb: 0, width: 4 }, e(a, 4), false)]);
    }));
}

/// `a + a + a + ...`: la profundidad de la expresión no debe agotar la pila.
#[test]
fn deep_expressions_do_not_overflow_the_stack() {
    let mut d = Rtl::default();
    let (a, y) = (d.input("a", 16), d.output("y", 16));
    let n = 100_000u64;
    let sum = (1..n).fold(e(a, 16), |acc, _| Expr::binary(BinaryOp::Add, acc, e(a, 16)));
    d.assign(lv(y, 16), sum);
    let mut s = d.sim();
    // Liberar un árbol así de profundo sí es recursivo, pero eso es ajeno al simulador.
    std::mem::forget(d);
    drive(&mut s, "a", 3);
    assert_eq!(out(&s, "y"), (3 * n) & 0xFFFF);
}

#[test]
fn activity_marks_what_toggled_in_the_last_step() {
    let mut s = counter_netlist().sim();
    assert_eq!(s.activity().dffs, [false; 4]);
    drive(&mut s, "en", 1);
    s.step().unwrap();
    assert_eq!(s.activity().dffs, [true, false, false, false]);
    s.step().unwrap();
    assert_eq!(s.activity().dffs, [true, true, false, false]);
    drive(&mut s, "en", 0);
    s.step().unwrap();
    assert_eq!(s.activity(), Activity { luts: vec![false; 8], dffs: vec![false; 4], brams: vec![] });
}

#[test]
fn clock_detection_follows_inverters_and_skips_resets() {
    let mut n = Nl::new();
    let (a, b, c, r) = (n.bit("a"), n.bit("b"), n.bit("c"), n.bit("r"));
    let bus = n.input("bus", 2);
    let a1 = n.lut(&[a], INV);
    let a2 = n.lut(&[NET1, a1, NET0], AND2);
    let gated = n.lut(&[b, c], AND2);
    for (clk, rst) in [(a2, Some((r, false))), (gated, None), (r, None), (bus[0], None)] {
        let q = n.net();
        n.dff_to(q, clk, NET1, rst, false);
    }
    assert_eq!(netlist_clock_ports(&n.0), Ok(vec!["a".to_string()]));

    let mut d = Rtl::default();
    let (a, b, c, r) = (d.input("a", 1), d.input("b", 1), d.input("c", 1), d.input("r", 1));
    let (w, g, q) = (d.sig("w", 3), d.sig("u.g", 1), d.sig("q", 1));
    let inv = Expr::unary(UnaryOp::Not, e(a, 1));
    d.assign(lv(w, 3), Expr::concat(vec![k(1, 0), inv, e(b, 1)]));
    d.assign(lv(g, 1), Expr::binary(BinaryOp::And, e(b, 1), e(c, 1)));
    let reset = AsyncReset { edge: edge(r, true), body: Box::new(Stmt::Block(vec![])) };
    let body = || set(lv(q, 1), k(1, 1), false);
    let derived = Edge { sig: w, bit: 1, posedge: true };
    d.process(ProcessKind::Seq { clock: derived, async_reset: Some(reset) }, vec![body()]);
    d.seq(edge(g, true), vec![body()]);
    d.seq(edge(r, true), vec![body()]);
    assert_eq!(design_clock_ports(&d.0), ["a"]);
}

/// Lector mínimo de VCD: `(variables con su ruta y ancho, cambios (tiempo, id, valor))`.
type Vcd = (Vec<(String, u32, String)>, Vec<(u64, String, u64)>);
fn parse_vcd(text: &str) -> Vcd {
    let mut tok = text.split_whitespace();
    let (mut scopes, mut vars, mut changes) = (Vec::new(), Vec::new(), Vec::new());
    let mut time = None;
    while let Some(t) = tok.next() {
        let mut block = || tok.by_ref().take_while(|&x| x != "$end").collect::<Vec<_>>();
        match t {
            "$date" | "$version" | "$timescale" => assert!(!block().is_empty()),
            "$scope" => match block()[..] {
                ["module", name] => scopes.push(name.to_string()),
                ref b => panic!("{b:?}"),
            },
            "$upscope" => {
                assert!(block().is_empty());
                scopes.pop().expect("ámbito abierto");
            }
            "$var" => {
                let b = block();
                let width: u32 = b[1].parse().unwrap();
                assert!(b[0] == "wire" && b.len() == if width == 1 { 4 } else { 5 }, "{b:?}");
                assert!(b[2].bytes().all(|c| (33..127).contains(&c)));
                vars.push((format!("{}.{}", scopes.join("."), b[3]), width, b[2].to_string()));
            }
            "$enddefinitions" => assert!(block().is_empty() && scopes.is_empty()),
            "$dumpvars" | "$end" => {}
            _ if t.starts_with('#') => {
                let now = t[1..].parse::<u64>().unwrap();
                assert!(time.is_none_or(|p| now > p), "tiempo no creciente");
                time = Some(now);
            }
            _ => {
                let (v, id) = match t.strip_prefix('b') {
                    Some(v) => (v, tok.next().unwrap()),
                    None => t.split_at(1),
                };
                assert!(vars.iter().any(|x| x.2 == id), "id {id}");
                changes.push((time.unwrap(), id.to_string(), u64::from_str_radix(v, 2).unwrap()));
            }
        }
    }
    (vars, changes)
}

fn traced_counter() -> (GateSim, Trace) {
    let mut n = counter_netlist();
    let q = n.0.ports[3].nets.clone();
    n.0.signals.push(NamedSignal {
        name: "u_a.u_b.nq".into(),
        bits: q.iter().map(|&net| Probe { net, inverted: true }).collect(),
    });
    n.probe("u_a.x[0]", &q[..1]);
    n.probe("u_a.x_0_", &q[1..2]);
    n.probe("$end", &q[..1]);
    let mut t = Trace::new(n.0.signals.iter().map(|s| (s.name.clone(), s.bits.len() as u32)).collect(), 8);
    t.set_clocks(&["clk".to_string()]);
    let mut s = n.sim();
    drive(&mut s, "en", 1);
    t.record(&s);
    for _ in 0..11 {
        s.step().unwrap();
        t.record(&s);
    }
    (s, t)
}

#[test]
fn trace_is_a_ring_buffer() {
    let (mut s, mut t) = traced_counter();
    assert_eq!(t.len(), 8);
    let names: Vec<_> = t.signals().map(|x| x.0.to_string()).collect();
    let q = names.iter().position(|n| n == "q").unwrap();
    assert_eq!(t.value(0, q), Some(Bits::from_u64(4, 4)));
    assert_eq!((t.value(8, q), t.value(0, 99)), (None, None));
    let w = t.window(3);
    assert_eq!(w.cycles, [9, 10, 11]);
    let get = |n: &str| w.signals.iter().find(|s| s.name == n).unwrap().changes.clone();
    assert_eq!(get("q"), [(0, "9".to_string()), (1, "a".into()), (2, "b".into())]);
    assert_eq!(get("en"), [(0, "1".to_string())]);
    assert_eq!(t.window(100).cycles.len(), 8);
    // Repetir el ciclo actual sustituye la muestra; retroceder vacía la captura.
    drive(&mut s, "en", 0);
    t.record(&s);
    assert_eq!((t.len(), t.window(1).cycles[0]), (8, 11));
    s.reset();
    t.record(&s);
    assert_eq!((t.len(), t.window(9).cycles), (1, vec![0]));
    assert!(Trace::new(vec![], 0).to_vcd("m").contains("$enddefinitions"));
}

#[test]
fn vcd_is_valid_and_hierarchical() {
    let (_, t) = traced_counter();
    let (vars, changes) = parse_vcd(&t.to_vcd("top level"));
    let id = |path: &str| vars.iter().find(|v| v.0 == path).unwrap_or_else(|| panic!("{path} en {vars:?}")).2.clone();
    let of = |path: &str| {
        let id = id(path);
        changes.iter().filter(|c| c.1 == id).map(|c| (c.0, c.2)).collect::<Vec<_>>()
    };
    let expect: Vec<_> = (4..12u64).map(|c| (c * 10, c)).collect();
    assert_eq!(of("top_level.q"), expect);
    let expect: Vec<_> = (4..12u64).map(|c| (c * 10, c ^ 15)).collect();
    assert_eq!(of("top_level.u_a.u_b.nq"), expect);
    let square: Vec<_> = (4..12u64).flat_map(|c| [(c * 10, 1), (c * 10 + 5, 0)]).collect();
    assert_eq!(of("top_level.clk"), square);
    assert_eq!(of("top_level.en"), [(40, 1)]);
    assert_eq!(of("top_level._end").len(), 8);
    assert!(vars.iter().filter(|v| v.0.starts_with("top_level.u_a.x_0_")).count() == 2);
    let unique = |k: &dyn Fn(&(String, u32, String)) -> String| {
        vars.iter().map(k).collect::<std::collections::HashSet<_>>().len() == vars.len()
    };
    assert!(unique(&|v| v.0.clone()) && unique(&|v| v.2.clone()));

    let mut t = t;
    t.set_clocks(&["osc".to_string()]);
    assert!(parse_vcd(&t.to_vcd("m")).0.iter().any(|v| v.0 == "m.osc"));
    // Los identificadores no se repiten al pasar de un carácter.
    let many = Trace::new((0..20_000).map(|i| (format!("s{i}"), 1)).collect(), 1);
    let (vars, _) = parse_vcd(&many.to_vcd("m"));
    assert_eq!(vars.iter().map(|v| &v.2).collect::<std::collections::HashSet<_>>().len(), 20_000);
}
