//! Generadores deterministas de netlists para las pruebas de P&R y STA.

use crate::netlist::*;

pub(crate) struct Gen {
    state: u64,
    pub nl: Netlist,
}

/// Tamaño de una netlist aleatoria. `window`: cuántas fuentes recientes puede elegir cada entrada.
#[derive(Clone, Copy)]
pub(crate) struct Shape {
    pub luts: usize,
    pub dffs: usize,
    pub brams: usize,
    pub inputs: usize,
    pub outputs: usize,
    pub window: usize,
}

impl Gen {
    pub fn new(seed: u64) -> Self {
        let nl = Netlist { num_nets: 2, net_names: vec!["0".into(), "1".into()], ..Default::default() };
        Gen { state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, nl }
    }
    pub fn below(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        ((self.state >> 20) % n.max(1) as u64) as usize
    }
    pub fn net(&mut self) -> NetId {
        self.nl.num_nets += 1;
        self.nl.net_names.push(format!("n{}", self.nl.num_nets - 1));
        self.nl.num_nets - 1
    }
    pub fn nets(&mut self, n: usize) -> Vec<NetId> {
        (0..n).map(|_| self.net()).collect()
    }
    pub fn input(&mut self, name: &str, width: usize) -> Vec<NetId> {
        let nets = self.nets(width);
        self.nl.ports.push(TopPort { name: name.into(), dir: PortDir::Input, nets: nets.clone() });
        nets
    }
    pub fn output(&mut self, name: &str, nets: &[NetId]) {
        self.nl.ports.push(TopPort { name: name.into(), dir: PortDir::Output, nets: nets.to_vec() });
    }
    pub fn lut(&mut self, inputs: &[NetId]) -> NetId {
        let output = self.net();
        let mut ins = [NET0; 4];
        ins[..inputs.len()].copy_from_slice(inputs);
        self.nl.luts.push(Lut4 { inputs: ins, truth_table: 0x6996, output, latch: false });
        output
    }
    pub fn dff_to(&mut self, clk: NetId, d: NetId, q: NetId) {
        self.nl.dffs.push(Dff { clk, rst: None, rst_val: false, d, q, init: false });
    }
    pub fn dff(&mut self, clk: NetId, d: NetId) -> NetId {
        let q = self.net();
        self.dff_to(clk, d, q);
        q
    }
    /// Bloque 256x32 con un puerto de lectura y otro de escritura; devuelve los datos leídos.
    pub fn bram(&mut self, clk: NetId, sync: bool, addr: Vec<NetId>, write: Vec<NetId>) -> Vec<NetId> {
        let data = self.nets(32);
        let memory = self.nl.memories.len();
        let name = format!("mem{memory}");
        self.nl.memories.push(MemoryInfo { name: name.clone(), width: 32, depth: 256, blocks: vec![memory] });
        self.nl.brams.push(Bram {
            name,
            width: 32,
            depth: 256,
            read_ports: vec![BramReadPort { addr: addr.clone(), data: data.clone(), clk: sync.then_some(clk) }],
            write_port: Some(BramWritePort { clk, en: NET1, addr, data: write }),
            init_data: vec![0; 256],
            memory,
            bit_offset: 0,
        });
        data
    }

    /// Lógica aleatoria acíclica con realimentación a través de DFF y BRAM registradas.
    pub fn random(seed: u64, s: Shape) -> Netlist {
        let mut g = Gen::new(seed);
        let clk = g.input("clk", 1)[0];
        let ins = g.input("in", s.inputs);
        let qs = g.nets(s.dffs);
        let mut pool = ins.clone();
        let mut bram_in = Vec::new();
        for _ in 0..s.brams {
            // Las direcciones se conectan al final para poder depender de cualquier LUT.
            pool.extend(g.bram(clk, true, vec![NET0; 8], vec![NET0; 32]));
        }
        for i in 0..s.luts.max(s.dffs) {
            if let Some(&q) = qs.get(i) {
                pool.push(q);
            }
            if i < s.luts {
                let n = 2 + g.below(3);
                let mut inputs: Vec<NetId> = Vec::new();
                for _ in 0..n {
                    let k = pool.len().saturating_sub(1 + g.below(s.window.min(pool.len())));
                    if let Some(&x) = pool.get(k).filter(|x| !inputs.contains(x)) {
                        inputs.push(x);
                    }
                }
                let out = g.lut(&inputs);
                pool.push(out);
                bram_in.push(out);
            }
        }
        let any = |g: &mut Gen| pool.get(g.below(pool.len())).copied().unwrap_or(NET0);
        for (i, &q) in qs.iter().enumerate() {
            let near = i * pool.len() / s.dffs.max(1);
            let hi = near.saturating_add(s.window).min(pool.len());
            let d = pool[near.min(hi - 1) + g.below(hi - near.min(hi - 1))];
            g.dff_to(clk, d, q);
        }
        for b in 0..s.brams {
            let addr: Vec<NetId> = (0..8).map(|_| any(&mut g)).collect();
            let data: Vec<NetId> = (0..32).map(|_| any(&mut g)).collect();
            g.nl.brams[b].read_ports[0].addr = addr.clone();
            g.nl.brams[b].write_port = Some(BramWritePort { clk, en: NET1, addr, data });
        }
        let outs: Vec<NetId> = (0..s.outputs).map(|_| any(&mut g)).collect();
        g.output("out", &outs);
        g.nl
    }

    /// Cadena de `n` LUT entre registros; `cut` inserta un registro a la mitad.
    pub fn lut_chain(n: usize, cut: bool) -> Netlist {
        let mut g = Gen::new(1);
        let clk = g.input("clk", 1)[0];
        let d = g.input("d", 1)[0];
        let mut x = g.dff(clk, d);
        for i in 0..n {
            x = g.lut(&[x]);
            if cut && i + 1 == n / 2 {
                x = g.dff(clk, x);
            }
        }
        let q = g.dff(clk, x);
        g.output("q", &[q]);
        g.nl
    }
}
