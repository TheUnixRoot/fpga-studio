//! Memorias: `$mem`/`$mem_v2` y los bloques `SB_RAM40_4K` de iCE40.

use super::cells::{equal, select, Control, Ctx};
use super::json::Bit;
use super::{clip, fail, too_large, MAX_NAME, R};
use crate::design::{addr_bits, limits};
use crate::logic::{LMem, LRead, LWrite, Lit, LogicNet};

/// Puertos máximos de cada tipo en una memoria.
const MAX_PORTS: usize = 256;
/// Palabras de memoria totales del diseño.
const MAX_TOTAL_WORDS: usize = 1 << 18;

/// Puerto de escritura con habilitación por bit.
struct Write {
    clk: Lit,
    en: Vec<Lit>,
    addr: Vec<Lit>,
    data: Vec<Lit>,
}

struct Shape {
    name: String,
    width: usize,
    depth: usize,
    init: Vec<u64>,
}

/// Agrupa bits de inicialización en palabras.
fn words(bits: &[bool], width: usize) -> Vec<u64> {
    bits.chunks(width.max(1)).map(|w| w.iter().rev().fold(0, |a, &b| a << 1 | u64::from(b))).collect()
}

/// Resta `offset` y separa la dirección interna del indicador «dentro de rango».
fn local_address(net: &mut LogicNet, addr: &[Lit], offset: i128, depth: usize) -> (Vec<Lit>, Lit) {
    let need = addr_bits(depth as u32) as usize;
    let mut a = addr.to_vec();
    if offset != 0 {
        // Con un bit de más, una dirección menor que `offset` queda en la parte alta.
        a.resize(addr.len().max(33) + 1, Lit::FALSE);
        let mut c = Lit::TRUE;
        for (i, l) in a.iter_mut().enumerate() {
            let k = Lit::constant(offset >> i.min(127) & 1 == 0);
            (*l, c) = net.full_adder(*l, k, c);
        }
    }
    a.resize(a.len().max(need), Lit::FALSE);
    let high = a.split_off(need);
    let ok = !net.or_many(&high);
    (a, ok)
}

/// Funde los puertos de escritura en uno solo (el último tiene prioridad).
fn merge(net: &mut LogicNet, writes: Vec<Write>) -> R<Option<Write>> {
    let mut out: Option<Write> = None;
    for w in writes {
        if w.en.iter().all(|&e| e == Lit::FALSE) {
            continue;
        }
        let Some(m) = &mut out else {
            out = Some(w);
            continue;
        };
        if m.clk != w.clk || m.addr != w.addr {
            return fail(
                "MEM_MULTI_WRITE",
                "la memoria tiene varios puertos de escritura independientes y las BRAM solo admiten uno; prueba con \
                 `memory -nomap` (fusiona los que puede) o con `memory_map` (la convierte en biestables)",
            );
        }
        m.data = w.en.iter().zip(&w.data).zip(&m.data).map(|((&e, &new), &old)| net.mux(e, new, old)).collect();
        m.en = m.en.iter().zip(&w.en).map(|(&a, &b)| net.or(a, b)).collect();
    }
    Ok(out)
}

impl Ctx<'_, '_> {
    /// Comprueba los límites de tamaño y descuenta la memoria del presupuesto global.
    fn claim(&mut self, width: usize, depth: usize) -> R<()> {
        let max = limits::MAX_MEM_WIDTH as usize;
        if width == 0 || width > max {
            return fail("MEM_TOO_WIDE", format!("la memoria tiene palabras de {width} bits (de 1 a {max})"));
        }
        let max = limits::MAX_MEM_DEPTH as usize;
        if depth == 0 || depth > max {
            return fail("MEM_TOO_DEEP", format!("la memoria tiene {depth} palabras (de 1 a {max})"));
        }
        self.b.mem_words += depth;
        if self.b.mem_words > MAX_TOTAL_WORDS {
            return too_large("el diseño tiene demasiada memoria; no cabe en ninguno de los chips");
        }
        Ok(())
    }

    /// Añade la memoria. Si la habilitación de escritura no es uniforme, la palabra se reescribe
    /// completa con los bits antiguos, leídos por un puerto asíncrono adicional.
    fn add_memory(&mut self, m: Shape, mut reads: Vec<LRead>, writes: Vec<Write>) -> R<()> {
        self.b.reserve(m.width.saturating_mul(writes.len().saturating_mul(16).saturating_add(16)))?;
        let net = self.net();
        let write = merge(net, writes)?.map(|w| {
            let uniform = w.en.iter().all(|&e| e == w.en[0]);
            if uniform {
                return LWrite { clk: w.clk, en: w.en[0], addr: w.addr, data: w.data };
            }
            let old: Vec<Lit> = (0..m.width).map(|_| net.input()).collect();
            let data = w.en.iter().zip(&w.data).zip(&old).map(|((&e, &d), &o)| net.mux(e, d, o)).collect();
            reads.push(LRead { addr: w.addr.clone(), data: old, clk: None });
            LWrite { clk: w.clk, en: net.or_many(&w.en), addr: w.addr, data }
        });
        let (width, depth) = (m.width as u32, m.depth as u32);
        self.b.d.mems.push(LMem { name: m.name, width, depth, init: m.init, reads, write });
        Ok(())
    }

    /// Entrada sin cables intermedios, para reconocer señales idénticas con distinto nombre.
    fn canonical_input(&mut self, port: &str, width: usize) -> R<Vec<Lit>> {
        Ok(self.input(port, width)?.into_iter().map(|l| self.b.canonical(l)).collect())
    }

    /// `$mem` (v1) y `$mem_v2`.
    pub fn mem(&mut self, v2: bool) -> R<()> {
        let (width, depth, abits) = (self.size("WIDTH")?, self.size("SIZE")?, self.size("ABITS")?);
        let (nr, nw) = (self.size("RD_PORTS")?, self.size("WR_PORTS")?);
        // `OFFSET` es un entero de 32 bits con signo.
        let offset = i128::from(self.int_or("OFFSET", 0)? as i32);
        self.claim(width, depth)?;
        if nr > MAX_PORTS || nw > MAX_PORTS {
            return too_large(format!("la memoria tiene más de {MAX_PORTS} puertos"));
        }
        if abits > 64 {
            return fail("BAD_PARAM", "el parámetro ABITS está fuera de rango");
        }
        let id = match self.cell.parameters.get("MEMID") {
            Some(super::json::Param::Str(s)) if !s.is_empty() => s.trim_start_matches('\\').trim_end(),
            _ => "",
        };
        let name = if id.is_empty() { self.name.clone() } else { format!("{}{}", self.s.prefix, clip(id, MAX_NAME)) };
        let init = words(&self.param_bits("INIT", width * depth, false)?, width);
        // Direcciones relativas y habilitaciones de cada puerto.
        self.b.reserve((nr + nw) * (600 + width * 8))?;

        let one = |v: &[bool], i: usize| v.get(i) == Some(&true);
        let (we, wpol) =
            (self.param_bits("WR_CLK_ENABLE", nw.max(1), false)?, self.param_bits("WR_CLK_POLARITY", nw.max(1), true)?);
        let wclk = self.canonical_input("WR_CLK", nw)?;
        let wen = self.canonical_input("WR_EN", nw * width)?;
        let waddr = self.canonical_input("WR_ADDR", nw * abits)?;
        let wdata = self.input("WR_DATA", nw * width)?;
        let mut writes = Vec::new();
        for i in 0..nw {
            if !one(&we, i) {
                return fail("MEM_ASYNC_WRITE", "la memoria tiene escrituras sin reloj");
            }
            let bits = i * width..(i + 1) * width;
            let net = self.net();
            let (addr, ok) = local_address(net, &waddr[i * abits..(i + 1) * abits], offset, depth);
            writes.push(Write {
                clk: wclk[i].xor_inv(!one(&wpol, i)),
                en: wen[bits.clone()].iter().map(|&e| net.and(e, ok)).collect(),
                addr,
                data: wdata[bits].to_vec(),
            });
        }

        let ports = nr.max(1);
        let sync = self.param_bits("RD_CLK_ENABLE", ports, false)?;
        let rpol = self.param_bits("RD_CLK_POLARITY", ports, true)?;
        // v1 tiene un bit por lectura; v2, uno por cada par lectura-escritura.
        let bypass = if v2 {
            self.param_bits("RD_TRANSPARENCY_MASK", (nr * nw).max(1), false)?
        } else {
            let t = self.param_bits("RD_TRANSPARENT", ports, false)?;
            t.iter().flat_map(|&t| vec![t; nw]).collect()
        };
        let bypasses = bypass.iter().filter(|&&t| t).count();
        self.b.reserve(bypasses * (64 + width * 4))?;
        let clk = self.canonical_input("RD_CLK", nr)?;
        let en = self.input_or("RD_EN", nr, true)?;
        let raddr = self.canonical_input("RD_ADDR", nr * abits)?;
        let zero = vec![Lit::FALSE; nr];
        let (arst, srst) = if v2 {
            (self.input_or("RD_ARST", nr, false)?, self.input_or("RD_SRST", nr, false)?)
        } else {
            (zero.clone(), zero)
        };
        let values = |s: &Self, p: &str| s.param_bits(p, (nr * width).max(1), false);
        let ce_over = self.param_bits("RD_CE_OVER_SRST", ports, false)?;
        let (arst_v, srst_v, init_v) =
            (values(self, "RD_ARST_VALUE")?, values(self, "RD_SRST_VALUE")?, values(self, "RD_INIT_VALUE")?);
        let out: &[Bit] = self.conn("RD_DATA", nr * width)?.unwrap_or(&[]);
        let mut reads = Vec::new();
        for (i, q) in out.chunks(width).enumerate() {
            let bits = i * width..(i + 1) * width;
            let rclk = clk[i].xor_inv(!one(&rpol, i));
            let net = self.net();
            let (addr, ok) = local_address(net, &raddr[i * abits..(i + 1) * abits], offset, depth);
            let raw: Vec<Lit> = (0..width).map(|_| net.input()).collect();
            let mut data: Vec<Lit> = raw.iter().map(|&d| net.and(d, ok)).collect();
            if one(&sync, i) {
                for (j, w) in writes.iter().enumerate() {
                    if one(&bypass, i * nw + j) && w.clk == rclk {
                        let same = equal(net, &addr, &w.addr);
                        let hit: Vec<Lit> = w.en.iter().map(|&e| net.and(e, same)).collect();
                        data = (0..width).map(|k| net.mux(hit[k], w.data[k], data[k])).collect();
                    }
                }
                let mut c = Control::new(rclk);
                c.en = en[i];
                c.ce_over_srst = one(&ce_over, i);
                // Un reset permanentemente inactivo impediría absorber el registro en la BRAM.
                c.arst = (arst[i] != Lit::FALSE).then(|| (arst[i], arst_v[bits.clone()].to_vec()));
                c.srst = (srst[i] != Lit::FALSE).then(|| (srst[i], srst_v[bits.clone()].to_vec()));
                self.registers(q, &c, &data, Some(&init_v[bits]))?;
            } else {
                self.drive(q, &data)?;
            }
            reads.push(LRead { addr, data: raw, clk: None });
        }
        self.add_memory(Shape { name, width, depth, init }, reads, writes)
    }

    /// `SB_RAM40_4K`: 256x16, 512x8, 1024x4 o 2048x2 según `READ_MODE`/`WRITE_MODE`.
    pub fn sb_ram(&mut self, neg_read: bool, neg_write: bool) -> R<()> {
        let mode = |s: &Self, p: &str| match s.int_or(p, 0)? {
            m @ 0..=3 => Ok(m as usize),
            m => fail("BAD_PARAM", format!("{p} = {m} no es un modo válido (0 a 3)")),
        };
        let (rm, wm) = (mode(self, "READ_MODE")?, mode(self, "WRITE_MODE")?);
        let mut bits = Vec::with_capacity(4096);
        for i in 0..16 {
            bits.extend(self.param_bits(&format!("INIT_{i:X}"), 256, false)?);
        }
        let suffix = |n: bool| if n { "CLKN" } else { "CLK" };
        let rclk = self.bit_or_low(&format!("R{}", suffix(neg_read)))?.xor_inv(neg_read);
        let wclk = self.bit_or_low(&format!("W{}", suffix(neg_write)))?.xor_inv(neg_write);
        let (rclke, re) = (self.input_or("RCLKE", 1, true)?[0], self.input_or("RE", 1, false)?[0]);
        let (wclke, we) = (self.input_or("WCLKE", 1, true)?[0], self.input_or("WE", 1, false)?[0]);
        let (raddr, waddr) = (self.input_or("RADDR", 11, false)?, self.input_or("WADDR", 11, false)?);
        let (mask, wdata) = (self.input_or("MASK", 16, false)?, self.input_or("WDATA", 16, false)?);
        let rdata = self.conn("RDATA", 16)?;

        // Pines que usa cada modo y posición física del bit `k` de la palabra `hi`.
        let pins = |m: usize| (0..16usize >> m).map(move |k| (k << m) + [0, 0, 1, 3][m]);
        // Con modos iguales la memoria adopta su forma nativa; si difieren se modela la matriz de 256x16.
        let native = if rm == wm { rm } else { 0 };
        let (width, depth) = (16usize >> native, 256usize << native);
        self.claim(width, depth)?;
        self.b.reserve(2048)?;
        let init = (0..depth)
            .map(|a| (0..width).fold(0, |w, k| w | u64::from(bits[(a & 255) * 16 + (k << native) + (a >> 8)]) << k))
            .collect();

        let net = self.net();
        let enable = net.and(we, wclke);
        let (en, data): (Vec<Lit>, Vec<Lit>) = if native == wm {
            let en = if wm == 0 { mask.iter().map(|&m| net.and(enable, !m)).collect() } else { vec![enable; width] };
            (en, pins(wm).map(|p| wdata[p]).collect())
        } else {
            let lane: Vec<usize> = pins(wm).collect();
            (0..16usize)
                .map(|j| {
                    let hi: Vec<Lit> = (0..wm).map(|b| waddr[8 + b].xor_inv(j >> b & 1 == 0)).collect();
                    let hit = net.and_many(&hi);
                    (net.and(enable, hit), wdata[lane[j >> wm]])
                })
                .unzip()
        };
        let write = Write { clk: wclk, en, addr: waddr[..8 + native].to_vec(), data };

        let raw: Vec<Lit> = (0..width).map(|_| net.input()).collect();
        let read = if native == rm {
            raw.clone()
        } else {
            raw.chunks(1 << rm).flat_map(|w| select(net, w, &raddr[8..8 + rm])).collect()
        };
        let read_en = net.and(re, rclke);
        if let Some(q) = rdata {
            let used: Vec<usize> = pins(rm).collect();
            for (p, &b) in q.iter().enumerate() {
                if !used.contains(&p) {
                    self.drive(&[b], &[Lit::FALSE])?;
                }
            }
            let q: Vec<Bit> = used.iter().map(|&p| q[p]).collect();
            let mut c = Control::new(rclk);
            c.en = read_en;
            self.registers(&q, &c, &read, None)?;
        }
        let read = LRead { addr: raddr[..8 + native].to_vec(), data: raw, clk: None };
        let name = self.name.clone();
        self.add_memory(Shape { name, width, depth, init }, vec![read], vec![write])
    }
    fn bit_or_low(&mut self, port: &str) -> R<Lit> {
        Ok(self.input_or(port, 1, false)?[0])
    }
}
