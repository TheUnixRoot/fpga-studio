//! Representación unificada a nivel de tecnología: `LUT4` + `DFF` + `BRAM` + `DSP` + cadenas de acarreo + puertos
//! top-level.

use serde::Serialize;

pub type NetId = u32;
/// Net constante a 0.
pub const NET0: NetId = 0;
/// Net constante a 1.
pub const NET1: NetId = 1;

/// Tabla de verdad de 4 entradas. El índice es `in0 | in1<<1 | in2<<2 | in3<<3`.
/// Las entradas no usadas se conectan a [`NET0`] y la tabla no depende de ellas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lut4 {
    pub inputs: [NetId; 4],
    pub truth_table: u16,
    pub output: NetId,
    /// LUT *buffer* (`output = in0`) que cierra el lazo realimentado de un latch. Es la **única**
    /// clase de celda que puede formar parte de un ciclo combinacional: el orden topológico
    /// ignora la arista `entrada -> salida` de estas celdas.
    pub latch: bool,
}

impl Lut4 {
    pub fn eval(&self, idx: usize) -> bool {
        (self.truth_table >> (idx & 15)) & 1 == 1
    }
    /// Entradas realmente conectadas (no constantes).
    pub fn used_inputs(&self) -> impl Iterator<Item = NetId> + '_ {
        self.inputs.iter().copied().filter(|&n| n > NET1)
    }
    /// La única entrada de la que depende la salida, si la LUT es un buffer o un inversor.
    pub fn single_input(&self) -> Option<NetId> {
        let mut only = None;
        for net in self.used_inputs() {
            let eval = |v: bool, rest: usize| {
                let bit = |k: usize| match self.inputs[k] {
                    x if x == net => v as usize,
                    NET1 => 1,
                    NET0 => 0,
                    x => rest >> self.inputs.iter().position(|&y| y == x).unwrap_or(k) & 1,
                };
                self.eval((0..4).map(|k| bit(k) << k).sum())
            };
            if (0..16).any(|rest| eval(false, rest) != eval(true, rest)) {
                if only.is_some_and(|o| o != net) {
                    return None;
                }
                only = Some(net);
            }
        }
        only
    }
}

/// Biestable D por flanco de subida de `clk`, con reset asíncrono activo a nivel alto opcional.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dff {
    pub clk: NetId,
    /// Mientras vale 1, `q = rst_val` inmediatamente.
    pub rst: Option<NetId>,
    pub rst_val: bool,
    pub d: NetId,
    pub q: NetId,
    /// Valor tras la configuración de la FPGA.
    pub init: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BramReadPort {
    /// LSB primero; `addr.len() == addr_bits(depth)`. Las direcciones `>= depth` leen 0.
    pub addr: Vec<NetId>,
    /// LSB primero; `data.len() == width`.
    pub data: Vec<NetId>,
    /// `None`: lectura asíncrona. `Some(clk)`: registro de salida interno (valor inicial 0) que en
    /// cada flanco de subida captura el contenido **anterior** a la escritura de ese mismo flanco.
    pub clk: Option<NetId>,
}

/// Escritura síncrona en flanco de subida cuando `en` vale 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BramWritePort {
    pub clk: NetId,
    pub en: NetId,
    pub addr: Vec<NetId>,
    pub data: Vec<NetId>,
}

/// Bloque BRAM **físico** de 8 Kbit (256x32, 512x16, 1024x8, 2048x4, 4096x2 u 8192x1) con hasta
/// 2 puertos de lectura y 1 de escritura. Una memoria lógica puede ocupar varios.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bram {
    /// Nombre de la memoria lógica (más sufijo `#n` si ocupa varios bloques).
    pub name: String,
    /// `<= 32`
    pub width: u32,
    /// `<= 8192`
    pub depth: u32,
    pub read_ports: Vec<BramReadPort>,
    pub write_port: Option<BramWritePort>,
    /// Exactamente `depth` palabras.
    pub init_data: Vec<u32>,
    /// Índice en [`Netlist::memories`].
    pub memory: usize,
    /// Este bloque almacena los bits `[bit_offset +: width]` de cada palabra lógica.
    pub bit_offset: u32,
}

/// Memoria lógica tal y como la declaró el usuario (`reg [31:0] imem [0:255]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryInfo {
    pub name: String,
    pub width: u32,
    pub depth: u32,
    /// Índices en [`Netlist::brams`].
    pub blocks: Vec<usize>,
}

/// Bit de una cadena de acarreo. Comparte slot de CLB con su LUT4, que calcula la propagación `p`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CarryBit {
    /// Índice en [`Netlist::luts`]; cada LUT pertenece como mucho a un bit.
    pub lut: usize,
    /// Acarreo generado cuando `p` vale 0.
    pub di: NetId,
    /// `p ^ ci`
    pub sum: Option<NetId>,
    /// `p ? ci : di`. Solo puede faltar en el último bit.
    pub co: Option<NetId>,
}

/// Cadena de acarreo dedicada (`CarryChain`): slots consecutivos de una misma columna de CLB, de arriba abajo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CarryChain {
    /// Acarreo de entrada del primer bit; los demás toman el `co` del anterior.
    pub ci: NetId,
    pub bits: Vec<CarryBit>,
}

impl CarryChain {
    /// Acarreo que entra en el bit `i`.
    pub fn carry_in(&self, i: usize) -> NetId {
        match i.checked_sub(1).and_then(|k| self.bits.get(k)) {
            Some(b) => b.co.unwrap_or(NET0),
            None => self.ci,
        }
    }
}

/// Bloque DSP: multiplicador de 18×18 bits (`p = a * b`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Dsp {
    pub name: String,
    /// LSB primero, 18 bits como mucho.
    pub a: Vec<NetId>,
    pub b: Vec<NetId>,
    /// El bit más alto de `a` es su signo.
    pub a_signed: bool,
    pub b_signed: bool,
    /// LSB primero; `p.len() == a.len() + b.len()`.
    pub p: Vec<NetId>,
    /// Registro de salida opcional: flanco de subida, arranca a 0.
    pub clk: Option<NetId>,
    /// Reset asíncrono (a 0) del registro de salida; solo si hay `clk`.
    pub rst: Option<NetId>,
}

impl Dsp {
    /// Producto de los valores de los pines.
    pub fn multiply(&self, a: u64, b: u64) -> u64 {
        let value = |v: u64, bits: usize, signed: bool| {
            let shift = 64 - bits.clamp(1, 64) as u32;
            if signed {
                ((v << shift) as i64) >> shift
            } else {
                ((v << shift) >> shift) as i64
            }
        };
        let p = value(a, self.a.len(), self.a_signed).wrapping_mul(value(b, self.b.len(), self.b_signed));
        p as u64 & (u64::MAX >> (64 - self.p.len().clamp(1, 64)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PortDir {
    Input,
    Output,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopPort {
    pub name: String,
    pub dir: PortDir,
    /// LSB primero.
    pub nets: Vec<NetId>,
}

/// Bit observable: valor = `net ^ inverted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Probe {
    pub net: NetId,
    pub inverted: bool,
}

/// Señal RTL que ha sobrevivido a la síntesis y puede observarse en el analizador lógico.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamedSignal {
    pub name: String,
    /// LSB primero.
    pub bits: Vec<Probe>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Netlist {
    pub name: String,
    /// Los nets válidos son `0..num_nets` (0 y 1 son las constantes).
    pub num_nets: u32,
    pub luts: Vec<Lut4>,
    pub dffs: Vec<Dff>,
    pub brams: Vec<Bram>,
    pub dsps: Vec<Dsp>,
    pub carries: Vec<CarryChain>,
    pub memories: Vec<MemoryInfo>,
    pub ports: Vec<TopPort>,
    /// Incluye los puertos top-level.
    pub signals: Vec<NamedSignal>,
    /// Señales observables que no se incluyen en `signals` por superar los topes del analizador.
    pub hidden_signals: usize,
    /// Nombre legible por net (`led[3]`, `pc[2]`, `n57`); longitud `num_nets`.
    pub net_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Driver {
    Const,
    Input {
        port: usize,
        bit: usize,
    },
    Lut(usize),
    Dff(usize),
    Bram {
        bram: usize,
        port: usize,
        bit: usize,
    },
    Dsp {
        dsp: usize,
        bit: usize,
    },
    /// Salida `sum` de un bit de acarreo.
    CarrySum {
        chain: usize,
        bit: usize,
    },
    /// Salida `co` de un bit de acarreo.
    CarryOut {
        chain: usize,
        bit: usize,
    },
}

impl Netlist {
    /// Controlador de cada net. `Err` si algún net tiene dos controladores, si uno usado no tiene
    /// ninguno, o si algún índice está fuera de rango (comprobación estructural completa).
    pub fn drivers(&self) -> Result<Vec<Option<Driver>>, String> {
        let mut drv: Vec<Option<Driver>> = vec![None; self.num_nets.max(2) as usize];
        drv[0] = Some(Driver::Const);
        drv[1] = Some(Driver::Const);
        let mut set = |net: NetId, d: Driver| -> Result<(), String> {
            let slot = drv.get_mut(net as usize).ok_or_else(|| format!("net {net} fuera de rango"))?;
            if slot.is_some() {
                return Err(format!("el net {net} tiene más de un controlador"));
            }
            *slot = Some(d);
            Ok(())
        };
        for (p, port) in self.ports.iter().enumerate() {
            if port.dir == PortDir::Input {
                for (bit, &n) in port.nets.iter().enumerate() {
                    set(n, Driver::Input { port: p, bit })?;
                }
            }
        }
        for (i, l) in self.luts.iter().enumerate() {
            set(l.output, Driver::Lut(i))?;
        }
        for (i, d) in self.dffs.iter().enumerate() {
            set(d.q, Driver::Dff(i))?;
        }
        for (i, b) in self.brams.iter().enumerate() {
            for (p, r) in b.read_ports.iter().enumerate() {
                for (bit, &n) in r.data.iter().enumerate() {
                    set(n, Driver::Bram { bram: i, port: p, bit })?;
                }
            }
        }
        for (i, d) in self.dsps.iter().enumerate() {
            if d.p.len() != d.a.len() + d.b.len() || d.a.len().max(d.b.len()) > 18 || d.a.is_empty() || d.b.is_empty() {
                return Err(format!("el DSP '{}' tiene anchos no válidos", d.name));
            }
            for (bit, &n) in d.p.iter().enumerate() {
                set(n, Driver::Dsp { dsp: i, bit })?;
            }
        }
        let mut in_chain = vec![false; self.luts.len()];
        for (chain, c) in self.carries.iter().enumerate() {
            for (bit, b) in c.bits.iter().enumerate() {
                let free =
                    self.luts.get(b.lut).is_some_and(|l| !l.latch) && !std::mem::replace(&mut in_chain[b.lut], true);
                if !free || (b.co.is_none() && bit + 1 < c.bits.len()) {
                    return Err(format!("el bit {bit} de la cadena de acarreo {chain} no es válido"));
                }
                if let Some(n) = b.sum {
                    set(n, Driver::CarrySum { chain, bit })?;
                }
                if let Some(n) = b.co {
                    set(n, Driver::CarryOut { chain, bit })?;
                }
            }
        }
        let mut bad = None;
        self.for_each_sink(|n| {
            if bad.is_none() && drv.get(n as usize).copied().flatten().is_none() {
                bad = Some(n);
            }
        });
        match bad {
            Some(n) => Err(format!("el net {n} se usa pero no tiene controlador")),
            None => Ok(drv),
        }
    }

    /// Recorre todos los nets consumidos por alguna celda o puerto de salida.
    pub fn for_each_sink(&self, mut f: impl FnMut(NetId)) {
        for l in &self.luts {
            l.inputs.iter().for_each(|&n| f(n));
        }
        for d in &self.dffs {
            f(d.clk);
            f(d.d);
            if let Some(r) = d.rst {
                f(r);
            }
        }
        for b in &self.brams {
            for r in &b.read_ports {
                r.addr.iter().for_each(|&n| f(n));
                if let Some(c) = r.clk {
                    f(c);
                }
            }
            if let Some(w) = &b.write_port {
                f(w.clk);
                f(w.en);
                w.addr.iter().chain(&w.data).for_each(|&n| f(n));
            }
        }
        for d in &self.dsps {
            d.a.iter().chain(&d.b).chain(&d.clk).chain(&d.rst).for_each(|&n| f(n));
        }
        for c in &self.carries {
            f(c.ci);
            c.bits.iter().for_each(|b| f(b.di));
        }
        for p in &self.ports {
            if p.dir == PortDir::Output {
                p.nets.iter().for_each(|&n| f(n));
            }
        }
    }

    pub fn port(&self, name: &str) -> Option<&TopPort> {
        self.ports.iter().find(|p| p.name == name)
    }
    /// Bits de E/S totales (cada bit de puerto ocupa un pad).
    pub fn io_count(&self) -> usize {
        self.ports.iter().map(|p| p.nets.len()).sum()
    }

    /// Nets que lee una celda combinacional.
    pub fn comb_inputs(&self, c: CombCell) -> Vec<NetId> {
        match c {
            CombCell::Lut(i) => self.luts[i].inputs.to_vec(),
            CombCell::BramRead { bram, port } => self.brams[bram].read_ports[port].addr.clone(),
            CombCell::Dsp(i) => self.dsps[i].a.iter().chain(&self.dsps[i].b).copied().collect(),
            CombCell::CarrySum { chain, bit } => {
                let c = &self.carries[chain];
                vec![self.luts[c.bits[bit].lut].output, c.carry_in(bit)]
            }
            CombCell::CarryOut { chain, bit } => {
                let c = &self.carries[chain];
                vec![self.luts[c.bits[bit].lut].output, c.bits[bit].di, c.carry_in(bit)]
            }
        }
    }
    /// Nets que controla una celda combinacional.
    pub fn comb_outputs(&self, c: CombCell) -> &[NetId] {
        match c {
            CombCell::Lut(i) => std::slice::from_ref(&self.luts[i].output),
            CombCell::BramRead { bram, port } => &self.brams[bram].read_ports[port].data,
            CombCell::Dsp(i) => &self.dsps[i].p,
            CombCell::CarrySum { chain, bit } => self.carries[chain].bits[bit].sum.as_slice(),
            CombCell::CarryOut { chain, bit } => self.carries[chain].bits[bit].co.as_slice(),
        }
    }

    /// Celdas combinacionales en orden topológico (las aristas que salen de LUT `latch` y las lecturas
    /// síncronas de BRAM no cuentan; las lecturas asíncronas de BRAM sí crean dependencia).
    pub fn topo_order(&self) -> Result<Vec<CombCell>, String> {
        let drv = self.drivers()?;
        let mut cells: Vec<CombCell> = (0..self.luts.len()).map(CombCell::Lut).collect();
        for (bram, br) in self.brams.iter().enumerate() {
            let ports = br.read_ports.iter().enumerate().filter(|(_, r)| r.clk.is_none());
            cells.extend(ports.map(|(port, _)| CombCell::BramRead { bram, port }));
        }
        cells.extend((0..self.dsps.len()).filter(|&i| self.dsps[i].clk.is_none()).map(CombCell::Dsp));
        for (chain, c) in self.carries.iter().enumerate() {
            for (bit, b) in c.bits.iter().enumerate() {
                cells.extend(b.sum.map(|_| CombCell::CarrySum { chain, bit }));
                cells.extend(b.co.map(|_| CombCell::CarryOut { chain, bit }));
            }
        }
        // Las LUT van primero: su posición es su índice.
        let other: std::collections::HashMap<CombCell, usize> =
            cells.iter().enumerate().skip(self.luts.len()).map(|(i, &c)| (c, i)).collect();
        let source = |d: Driver| match d {
            Driver::Lut(l) => (!self.luts[l].latch).then_some(l),
            Driver::Bram { bram, port, .. } => other.get(&CombCell::BramRead { bram, port }).copied(),
            Driver::Dsp { dsp, .. } => other.get(&CombCell::Dsp(dsp)).copied(),
            Driver::CarrySum { chain, bit } => other.get(&CombCell::CarrySum { chain, bit }).copied(),
            Driver::CarryOut { chain, bit } => other.get(&CombCell::CarryOut { chain, bit }).copied(),
            Driver::Const | Driver::Input { .. } | Driver::Dff(_) => None,
        };
        let mut indeg = vec![0u32; cells.len()];
        let mut succ: Vec<Vec<u32>> = vec![Vec::new(); cells.len()];
        for (ci, &c) in cells.iter().enumerate() {
            for n in self.comb_inputs(c) {
                if let Some(s) = drv[n as usize].and_then(source) {
                    succ[s].push(ci as u32);
                    indeg[ci] += 1;
                }
            }
        }
        let mut order: Vec<usize> = (0..cells.len()).filter(|&i| indeg[i] == 0).collect();
        let mut head = 0;
        while head < order.len() {
            let c = order[head];
            head += 1;
            for &s in &succ[c] {
                indeg[s as usize] -= 1;
                if indeg[s as usize] == 0 {
                    order.push(s as usize);
                }
            }
        }
        if order.len() != cells.len() {
            return Err("la netlist contiene un bucle combinacional".into());
        }
        Ok(order.into_iter().map(|i| cells[i]).collect())
    }
}

/// Celda combinacional evaluable en orden topológico.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombCell {
    Lut(usize),
    BramRead {
        bram: usize,
        port: usize,
    },
    /// DSP sin registro de salida.
    Dsp(usize),
    CarrySum {
        chain: usize,
        bit: usize,
    },
    CarryOut {
        chain: usize,
        bit: usize,
    },
}
