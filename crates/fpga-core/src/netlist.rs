//! Representación unificada a nivel de tecnología: `LUT4` + `DFF` + `BRAM` + puertos top-level.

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
    Input { port: usize, bit: usize },
    Lut(usize),
    Dff(usize),
    Bram { bram: usize, port: usize, bit: usize },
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

    /// Índices de LUT en orden topológico (las aristas que salen de LUT `latch` y las lecturas
    /// síncronas de BRAM no cuentan; las lecturas asíncronas de BRAM sí crean dependencia).
    /// Los elementos `CombCell::BramRead` aparecen intercalados en el orden.
    pub fn topo_order(&self) -> Result<Vec<CombCell>, String> {
        let drv = self.drivers()?;
        let mut cells: Vec<CombCell> = (0..self.luts.len()).map(CombCell::Lut).collect();
        let mut port_cell = std::collections::HashMap::new();
        for (b, br) in self.brams.iter().enumerate() {
            for (p, r) in br.read_ports.iter().enumerate() {
                if r.clk.is_none() {
                    port_cell.insert((b, p), cells.len());
                    cells.push(CombCell::BramRead { bram: b, port: p });
                }
            }
        }
        let inputs_of = |c: CombCell| -> &[NetId] {
            match c {
                CombCell::Lut(i) => &self.luts[i].inputs,
                CombCell::BramRead { bram, port } => &self.brams[bram].read_ports[port].addr,
            }
        };
        let mut indeg = vec![0u32; cells.len()];
        let mut succ: Vec<Vec<u32>> = vec![Vec::new(); cells.len()];
        for (ci, &c) in cells.iter().enumerate() {
            for &n in inputs_of(c) {
                let src = match drv[n as usize] {
                    Some(Driver::Lut(l)) if !self.luts[l].latch => Some(l),
                    Some(Driver::Bram { bram, port, .. }) => port_cell.get(&(bram, port)).copied(),
                    _ => None,
                };
                if let Some(s) = src {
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
    BramRead { bram: usize, port: usize },
}
