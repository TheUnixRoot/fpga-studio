//! Agrupación de LUT4 y DFF en BLE (un slot de CLB = una LUT4 + un DFF).

use super::place::connectivity_order;
use crate::netlist::{Driver, Netlist, NET1};

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Ble {
    pub lut: Option<u32>,
    pub dff: Option<u32>,
}

pub(super) struct Packed {
    pub bles: Vec<Ble>,
    /// BLE de cada LUT / DFF.
    pub lut_ble: Vec<u32>,
    pub dff_ble: Vec<u32>,
}

/// Empareja cada DFF con la LUT (o el bit de suma) que calcula su D. Si aun así sobran BLE respecto a `capacity`, junta
/// LUT y DFF sueltos; como cada tipo cabe por separado, el resultado siempre cabe.
pub(super) fn pack(netlist: &Netlist, drivers: &[Option<Driver>], capacity: usize) -> Packed {
    let mut bles: Vec<Ble> = (0..netlist.luts.len() as u32).map(|i| Ble { lut: Some(i), dff: None }).collect();
    for (i, d) in (0u32..).zip(&netlist.dffs) {
        let free = match drivers.get(d.d as usize) {
            Some(Some(Driver::Lut(l))) => bles.get_mut(*l).filter(|b| b.dff.is_none()),
            Some(Some(Driver::CarrySum { chain, bit } | Driver::CarryOut { chain, bit })) => {
                bles.get_mut(netlist.carries[*chain].bits[*bit].lut).filter(|b| b.dff.is_none())
            }
            _ => None,
        };
        match free {
            Some(b) => b.dff = Some(i),
            None => bles.push(Ble { lut: None, dff: Some(i) }),
        }
    }
    if bles.len() > capacity {
        bles = merge_loose(netlist, bles, capacity);
    }
    let mut p = Packed { lut_ble: vec![0; netlist.luts.len()], dff_ble: vec![0; netlist.dffs.len()], bles };
    for (i, b) in (0u32..).zip(&p.bles) {
        if let Some(l) = b.lut {
            p.lut_ble[l as usize] = i;
        }
        if let Some(d) = b.dff {
            p.dff_ble[d as usize] = i;
        }
    }
    p
}

/// Funde BLE incompletos cercanos en el orden de conectividad hasta que quedan `capacity`.
fn merge_loose(netlist: &Netlist, bles: Vec<Ble>, capacity: usize) -> Vec<Ble> {
    let mut by_net: Vec<Vec<u32>> = vec![Vec::new(); netlist.num_nets.max(2) as usize];
    for (i, b) in (0u32..).zip(&bles) {
        if let Some(l) = b.lut.map(|l| &netlist.luts[l as usize]) {
            l.used_inputs().chain([l.output]).for_each(|n| by_net[n as usize].push(i));
        }
        if let Some(d) = b.dff.map(|d| &netlist.dffs[d as usize]) {
            [d.d, d.q].into_iter().filter(|&n| n > NET1).for_each(|n| by_net[n as usize].push(i));
        }
    }
    let mut excess = bles.len() - capacity;
    let mut out = Vec::with_capacity(capacity);
    // BLE a medias ya emitidos, a la espera de pareja: solo puede haberlos de un tipo a la vez.
    let mut waiting: Vec<usize> = Vec::new();
    for i in connectivity_order(bles.len(), &by_net) {
        let b = bles[i as usize];
        let half = b.lut.is_none() != b.dff.is_none();
        if half && excess > 0 {
            if let Some(&w) = waiting.last() {
                let partner: &mut Ble = &mut out[w];
                if partner.lut.is_none() != b.lut.is_none() {
                    partner.lut = partner.lut.or(b.lut);
                    partner.dff = partner.dff.or(b.dff);
                    waiting.pop();
                    excess -= 1;
                    continue;
                }
            }
            waiting.push(out.len());
        }
        out.push(b);
    }
    out
}
