//! `SB_MAC16` de iCE40: multiplicador de 16×16 o dos de 8×8 con registros y sumadores acumuladores.
//!
//! Sigue el modelo de Yosys (`ice40/cells_sim.v`) y usa sus nombres de señales internas. Las multiplicaciones van
//! a los bloques DSP del chip si tiene; el resto de la celda se construye con LUT4 y DFF.

use super::cells::{add, extend, mux_vec, Ctx};
use super::{fail, R};
use crate::logic::{LReg, Lit};

/// Reloj, habilitación y reset de los registros de una mitad de la celda.
#[derive(Clone, Copy)]
struct Clocking {
    clk: Lit,
    en: Lit,
    rst: Lit,
}

impl Ctx<'_, '_> {
    /// Salida de un registro cuya entrada se conecta después con [`load`](Self::load).
    fn state(&mut self, width: usize) -> Vec<Lit> {
        (0..width).map(|_| self.net().input()).collect()
    }
    fn load(&mut self, reg: &str, q: &[Lit], d: &[Lit], c: Clocking) {
        for (i, (&q, &d)) in q.iter().zip(d).enumerate() {
            let d = self.net().mux(c.en, d, q);
            let name = format!("{}.{reg}[{i}]", self.name);
            let rst = Some(c.rst).filter(|&r| r != Lit::FALSE);
            self.b.d.regs.push(LReg { name, clk: c.clk, rst, rst_val: false, d, q, init: false });
        }
    }
    /// `d` registrado, o tal cual si el registro está puenteado.
    fn stage(&mut self, reg: &str, d: Vec<Lit>, c: Clocking, used: bool) -> Vec<Lit> {
        if !used {
            return d;
        }
        let q = self.state(d.len());
        self.load(reg, &q, &d, c);
        q
    }
    /// Producto módulo `2^width` de dos factores con sus signos.
    fn factors(&mut self, a: (&[Lit], bool), b: (&[Lit], bool), width: usize) -> Vec<Lit> {
        self.net().product(&extend(a.0, width, a.1), &extend(b.0, width, b.1))
    }

    /// Importa la celda; `false` si no tiene ninguna salida conectada.
    pub fn sb_mac16(&mut self) -> R<bool> {
        let mut connected = self.conn("O", 32)?.is_some();
        for p in ["CO", "ACCUMCO", "SIGNEXTOUT"] {
            connected |= self.conn(p, 1)?.is_some();
        }
        if !connected {
            return Ok(false);
        }
        self.b.reserve(16_000)?;
        let clk = self.bit_or("CLK", false)?.xor_inv(self.flag("NEG_TRIGGER", false)?);
        let ce = self.bit_or("CE", true)?;
        let mut half = |port: &str| -> R<Clocking> { Ok(Clocking { clk, en: ce, rst: self.bit_or(port, false)? }) };
        let (in_top, in_bot, out_top, out_bot) =
            (half("IRSTTOP")?, half("IRSTBOT")?, half("ORSTTOP")?, half("ORSTBOT")?);
        if clk.const_value().is_some() && self.uses_registers()? {
            return fail("MISSING_PORT", "el puerto CLK está sin conectar y la celda usa registros");
        }

        // Entradas, con sus registros opcionales.
        let mut inputs = Vec::with_capacity(4);
        for (port, c) in [("C", in_top), ("A", in_top), ("B", in_bot), ("D", in_bot)] {
            let d = self.input_or(port, 16, false)?;
            let hold = self.bit_or(&format!("{port}HOLD"), false)?;
            let used = self.flag(&format!("{port}_REG"), false)?;
            let en = self.net().and(c.en, !hold);
            inputs.push(self.stage(&format!("r{port}"), d, Clocking { en, ..c }, used));
        }
        let [c, a, b, d]: [Vec<Lit>; 4] = inputs.try_into().unwrap_or_default();

        // Multiplicación.
        let mode_8x8 = self.flag("MODE_8x8", false)?;
        let (sa, sb) = (self.flag("A_SIGNED", false)?, self.flag("B_SIGNED", false)?);
        let regs = [
            self.flag("TOP_8x8_MULT_REG", false)?,
            self.flag("BOT_8x8_MULT_REG", false)?,
            self.flag("PIPELINE_16x16_MULT_REG1", false)?,
        ];
        let select: Vec<i128> =
            ["TOPOUTPUT_SELECT", "BOTOUTPUT_SELECT", "TOPADDSUB_LOWERINPUT", "BOTADDSUB_LOWERINPUT"]
                .iter()
                .map(|p| Ok(self.int_or(p, 0)? & 3))
                .collect::<R<_>>()?;
        let parts_used = select[0] == 2 || select[1] == 2 || select[2] == 1 || select[3] == 1;
        // Con las cuatro etapas iguales, los productos parciales son un solo producto de 16×16.
        let uniform = regs.iter().all(|&r| r == regs[0]) && (!regs[0] || in_top.rst == in_bot.rst);
        let (f, g, l) = if !mode_8x8 && !parts_used && uniform {
            let p = self.factors((&a, sa), (&b, sb), 32);
            (vec![], vec![], self.stage("rL", p, in_top, regs[0]))
        } else {
            let (la, lb) = (sa && mode_8x8, sb && mode_8x8);
            let f = self.factors((&a[8..], sa), (&b[8..], sb), 16);
            let g = self.factors((&a[..8], la), (&b[..8], lb), 16);
            let f = self.stage("rF", f, in_top, regs[0]);
            let g = self.stage("rG", g, in_bot, regs[1]);
            // En modo 8×8 nadie usa J, K ni la suma.
            let l = if mode_8x8 && select[..2].iter().chain(&[select[2] + 1, select[3] + 1]).all(|&s| s != 3) {
                vec![Lit::FALSE; 32]
            } else {
                let frozen = |c: Clocking| Clocking { en: if mode_8x8 { Lit::FALSE } else { c.en }, ..c };
                let j = self.factors((&a[..8], false), (&b[8..], sb), 16);
                let k = self.factors((&a[8..], sa), (&b[..8], false), 16);
                let j = self.stage("rJ", j, frozen(in_top), regs[2]);
                let k = self.stage("rK", k, frozen(in_bot), regs[2]);
                let shifted = |v: &[Lit], by: usize, width: usize, signed: bool| {
                    let v = [vec![Lit::FALSE; by], extend(v, width, signed)].concat();
                    extend(&v, 32, false)
                };
                // `iK_e` e `iJ_e` tienen 24 bits, así que al desplazarlos 8 no queda signo que extender.
                let mut sum = shifted(&g, 0, 16, false);
                for term in [shifted(&k, 8, 24, sa), shifted(&j, 8, 24, sb), shifted(&f, 16, 16, false)] {
                    sum = add(self.net(), &sum, &term, Lit::FALSE).0;
                }
                sum
            };
            (f, g, l)
        };
        let hold_h = if mode_8x8 { Lit::FALSE } else { in_bot.en };
        let used = self.flag("PIPELINE_16x16_MULT_REG2", false)?;
        let h = self.stage("rH", l, Clocking { en: hold_h, ..in_bot }, used);

        // Sumadores acumuladores: primero la mitad baja, que da el acarreo a la alta.
        let zero = vec![Lit::FALSE; 16];
        let pick = |v: &[Lit]| if v.is_empty() { zero.clone() } else { v.to_vec() };
        let (accum_in, carry_in) = (self.bit_or("ACCUMCI", false)?, self.bit_or("CI", false)?);
        let sign_in = self.bit_or("SIGNEXTIN", false)?;
        let (s, q) = (self.state(16), self.state(16));

        let sub = self.bit_or("ADDSUBBOT", false)?;
        let y = if self.flag("BOTADDSUB_UPPERINPUT", false)? { &d } else { &s };
        let z = vec![b.clone(), pick(&g), h[..16].to_vec(), vec![sign_in; 16]].swap_remove(select[3] as usize);
        let lci = match self.int_or("BOTADDSUB_CARRYSELECT", 0)? & 3 {
            0 => Lit::FALSE,
            1 => Lit::TRUE,
            2 => accum_in,
            _ => carry_in,
        };
        let (r, lco) = self.addsub(&z, y, sub, lci);
        let load = self.bit_or("OLOADBOT", false)?;
        let r = mux_vec(self.net(), load, &d, &r);
        let hold = self.bit_or("OHOLDBOT", false)?;
        let en = self.net().and(ce, !hold);
        self.load("rS", &s, &r, Clocking { en, ..out_bot });
        let low = vec![r, s, pick(&g), h[..16].to_vec()].swap_remove(select[1] as usize);

        let sub_top = self.bit_or("ADDSUBTOP", false)?;
        let w = if self.flag("TOPADDSUB_UPPERINPUT", false)? { &c } else { &q };
        let x = vec![a.clone(), pick(&f), h[16..].to_vec(), vec![z[15]; 16]].swap_remove(select[2] as usize);
        let hci = match self.int_or("TOPADDSUB_CARRYSELECT", 0)? & 3 {
            0 => Lit::FALSE,
            1 => Lit::TRUE,
            2 => lco,
            _ => self.net().xor(lco, sub),
        };
        let (p, accum_out) = self.addsub(&x, w, sub_top, hci);
        let load = self.bit_or("OLOADTOP", false)?;
        let p = mux_vec(self.net(), load, &c, &p);
        let hold = self.bit_or("OHOLDTOP", false)?;
        let en = self.net().and(ce, !hold);
        self.load("rQ", &q, &p, Clocking { en, ..out_top });
        let high = vec![p, q, pick(&f), h[16..].to_vec()].swap_remove(select[0] as usize);

        self.output("O", &[low, high].concat())?;
        let co = self.net().xor(accum_out, sub_top);
        self.output("CO", &[co])?;
        self.output("ACCUMCO", &[accum_out])?;
        self.output("SIGNEXTOUT", &[x[15]])?;
        Ok(true)
    }

    /// `((x + (y ^ sub) + ci) ^ sub, acarreo)`
    fn addsub(&mut self, x: &[Lit], y: &[Lit], sub: Lit, ci: Lit) -> (Vec<Lit>, Lit) {
        let net = self.net();
        let y: Vec<Lit> = y.iter().map(|&l| net.xor(l, sub)).collect();
        let (sum, carry) = add(net, x, &y, ci);
        (sum.iter().map(|&l| net.xor(l, sub)).collect(), carry[carry.len() - 1])
    }

    /// ¿Hay algún registro de la celda en uso?
    fn uses_registers(&mut self) -> R<bool> {
        const REGS: [&str; 8] = [
            "A_REG",
            "B_REG",
            "C_REG",
            "D_REG",
            "TOP_8x8_MULT_REG",
            "BOT_8x8_MULT_REG",
            "PIPELINE_16x16_MULT_REG1",
            "PIPELINE_16x16_MULT_REG2",
        ];
        for r in REGS {
            if self.flag(r, false)? {
                return Ok(true);
            }
        }
        Ok(self.int_or("TOPOUTPUT_SELECT", 0)? & 3 == 1 || self.int_or("BOTOUTPUT_SELECT", 0)? & 3 == 1)
    }
}
