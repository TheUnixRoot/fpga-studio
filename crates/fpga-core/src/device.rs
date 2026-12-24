//! Chips virtuales: recursos, geometría de la rejilla de *tiles* y modelo de retardos.
//!
//! La rejilla física incluye el anillo de E/S. `x` crece hacia la derecha e `y` hacia abajo:
//! `(0, 0)` es la esquina superior izquierda. Las columnas de BRAM se intercalan entre las de CLB.

use serde::Serialize;
use std::sync::LazyLock;

/// LUT4 (y también DFF) por CLB.
pub const BELS_PER_CLB: usize = 4;
/// Filas de CLB que ocupa un bloque BRAM.
pub const BRAM_ROWS: u16 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TileKind {
    Corner,
    Io,
    Clb,
    Bram,
}

/// Modelo de retardos en nanosegundos.
///
/// Retardo de una conexión = `t_wire_per_hop * saltos` (o `t_local` si no sale del *tile*) +
/// penalización por fanout. La conexión de una LUT con el DFF de su mismo slot no cuesta nada.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct DelayModel {
    /// Entrada → salida de una LUT4.
    pub t_lut4: f64,
    /// Flanco de reloj → Q de un DFF.
    pub t_clk_q: f64,
    /// Tiempo de establecimiento en D de un DFF y en los pines síncronos de una BRAM.
    pub t_setup: f64,
    /// Dirección → dato (lectura asíncrona) o flanco → dato (lectura registrada).
    pub t_bram: f64,
    /// Cada segmento entre *tiles* vecinos, incluido su conmutador.
    pub t_wire_per_hop: f64,
    /// Conexión que no sale del *tile*.
    pub t_local: f64,
    /// Conexión de datos servida por la red global dedicada.
    pub t_global: f64,
    /// Penalización por cada sumidero a partir del segundo...
    pub t_fanout_per_sink: f64,
    /// ...con este máximo.
    pub t_fanout_max: f64,
    /// Buffer de un pad de entrada o de salida.
    pub t_io: f64,
    /// Tiempo que un dato debe seguir estable tras el flanco en cualquier entrada síncrona.
    pub t_hold: f64,
    /// Factores → producto de un DSP sin registro de salida.
    pub t_dsp: f64,
    /// Establecimiento de los factores en un DSP registrado: multiplican antes del registro.
    pub t_dsp_setup: f64,
    /// Flanco de reloj → producto de un DSP registrado.
    pub t_dsp_clk_q: f64,
    /// Entrada a la cadena de acarreo desde la LUT del slot o desde el tejido general.
    pub t_carry_in: f64,
    /// Salto de la cadena de acarreo de un bit al siguiente, también entre CLB vecinos.
    pub t_carry_hop: f64,
    /// Acarreo → bit de suma.
    pub t_carry_sum: f64,
}

impl DelayModel {
    /// Valores comunes a los tres chips.
    pub const DEFAULT: DelayModel = DelayModel {
        t_lut4: 0.45,
        t_clk_q: 0.35,
        t_setup: 0.25,
        t_bram: 1.60,
        t_wire_per_hop: 0.22,
        t_local: 0.08,
        t_global: 0.50,
        t_fanout_per_sink: 0.02,
        t_fanout_max: 0.40,
        t_io: 0.60,
        t_hold: 0.10,
        t_dsp: 2.60,
        t_dsp_setup: 2.10,
        t_dsp_clk_q: 0.45,
        t_carry_in: 0.12,
        t_carry_hop: 0.06,
        t_carry_sum: 0.18,
    };

    /// Retardo de una conexión rutada de `hops` saltos en un net con `fanout` sumideros.
    pub fn wire(&self, hops: u32, fanout: u32) -> f64 {
        let base = if hops == 0 { self.t_local } else { f64::from(hops) * self.t_wire_per_hop };
        base + (f64::from(fanout.saturating_sub(1)) * self.t_fanout_per_sink).min(self.t_fanout_max)
    }
}

/// Posición de un bloque BRAM: ocupa los *tiles* `(x, y)..=(x, y + 3)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BramSite {
    pub x: u16,
    pub y: u16,
}

/// Posición de un bloque DSP. Como en las Spartan-3, cada multiplicador está pegado a un bloque BRAM y comparte
/// con él las conexiones al tejido de los *tiles* `(x, y)..=(x, y + 3)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DspSite {
    pub x: u16,
    pub y: u16,
}

/// Pad de E/S. Un *tile* del anillo puede alojar varios (`slot`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Pad {
    pub index: usize,
    pub x: u16,
    pub y: u16,
    pub slot: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Device {
    /// Identificador estable: `tiny256`, `edu1k`, `lab4k`.
    pub id: &'static str,
    /// Nombre visible: `Tiny-256`, `Edu-1K`, `Lab-4K`.
    pub name: &'static str,
    pub clb_cols: u16,
    pub clb_rows: u16,
    pub lut4: usize,
    pub dff: usize,
    pub bram: usize,
    /// Multiplicadores de 18×18.
    pub dsp: usize,
    pub io: usize,
    /// Dimensiones de la rejilla de *tiles*, anillo de E/S incluido.
    pub width: u16,
    pub height: u16,
    /// Pistas de cada canal entre dos *tiles* vecinos.
    pub channel_capacity: u16,
    /// Coordenadas `x` de las columnas de BRAM.
    pub bram_columns: Vec<u16>,
    pub bram_sites: Vec<BramSite>,
    /// Coordenadas `x` de las columnas de DSP: cada una acompaña a la de BRAM con la misma `x`.
    pub dsp_columns: Vec<u16>,
    pub dsp_sites: Vec<DspSite>,
    /// En sentido horario desde la esquina superior izquierda.
    pub pads: Vec<Pad>,
    pub delays: DelayModel,
}

impl Device {
    /// `bram_after[i]`: número de columnas de CLB a la izquierda de la columna de BRAM `i` (creciente).
    /// Las últimas `dsp_cols` columnas de BRAM llevan al lado una de DSP.
    fn build(
        id: &'static str,
        name: &'static str,
        side: u16,
        bram_after: &[u16],
        dsp_cols: usize,
        io: usize,
        channel_capacity: u16,
    ) -> Self {
        let bram_columns: Vec<u16> = (1u16..).zip(bram_after).map(|(i, &c)| c + i).collect();
        let (width, height) = (side + 2 + bram_columns.len() as u16, side + 2);
        let rows = |&x: &u16| (0..side / BRAM_ROWS).map(move |r| (x, 1 + r * BRAM_ROWS));
        let bram_sites: Vec<BramSite> = bram_columns.iter().flat_map(rows).map(|(x, y)| BramSite { x, y }).collect();
        let dsp_columns = bram_columns[bram_columns.len().saturating_sub(dsp_cols)..].to_vec();
        let dsp_sites: Vec<DspSite> = dsp_columns.iter().flat_map(rows).map(|(x, y)| DspSite { x, y }).collect();
        let ring: Vec<(u16, u16)> = (1..width - 1)
            .map(|x| (x, 0))
            .chain((1..height - 1).map(|y| (width - 1, y)))
            .chain((1..width - 1).rev().map(|x| (x, height - 1)))
            .chain((1..height - 1).rev().map(|y| (0, y)))
            .collect();
        let mut pads: Vec<Pad> = Vec::with_capacity(io);
        for index in 0..io {
            let (x, y) = ring[index * ring.len() / io];
            let slot = pads.last().filter(|p| (p.x, p.y) == (x, y)).map_or(0, |p| p.slot + 1);
            pads.push(Pad { index, x, y, slot });
        }
        let bels = side as usize * side as usize * BELS_PER_CLB;
        Device {
            id,
            name,
            clb_cols: side,
            clb_rows: side,
            lut4: bels,
            dff: bels,
            bram: bram_sites.len(),
            dsp: dsp_sites.len(),
            io,
            width,
            height,
            channel_capacity,
            bram_columns,
            bram_sites,
            dsp_columns,
            dsp_sites,
            pads,
            delays: DelayModel::DEFAULT,
        }
    }

    /// `None` fuera de la rejilla.
    pub fn tile_kind(&self, x: u16, y: u16) -> Option<TileKind> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let edge_x = x == 0 || x == self.width - 1;
        let edge_y = y == 0 || y == self.height - 1;
        Some(match (edge_x, edge_y) {
            (true, true) => TileKind::Corner,
            (true, false) | (false, true) => TileKind::Io,
            _ if self.bram_columns.contains(&x) => TileKind::Bram,
            _ => TileKind::Clb,
        })
    }

    /// *Tile* del CLB lógico `(col, row)`.
    pub fn clb_to_tile(&self, col: u16, row: u16) -> Option<(u16, u16)> {
        if col >= self.clb_cols || row >= self.clb_rows {
            return None;
        }
        let x = self.bram_columns.iter().fold(col + 1, |x, &b| if b <= x { x + 1 } else { x });
        Some((x, row + 1))
    }

    /// Inversa de [`clb_to_tile`](Self::clb_to_tile); `None` si el *tile* no es un CLB.
    pub fn tile_to_clb(&self, x: u16, y: u16) -> Option<(u16, u16)> {
        (self.tile_kind(x, y)? == TileKind::Clb)
            .then(|| (x - 1 - self.bram_columns.iter().filter(|&&b| b < x).count() as u16, y - 1))
    }

    /// Índice del bloque BRAM que ocupa el *tile*.
    pub fn bram_site_at(&self, x: u16, y: u16) -> Option<usize> {
        self.bram_sites.iter().position(|s| s.x == x && (s.y..s.y + BRAM_ROWS).contains(&y))
    }
}

static DEVICES: LazyLock<[Device; 3]> = LazyLock::new(|| {
    [
        Device::build("tiny256", "Tiny-256", 8, &[4], 0, 48, 40),
        Device::build("edu1k", "Edu-1K", 16, &[4, 12], 1, 96, 64),
        Device::build("lab4k", "Lab-4K", 32, &[8, 24], 2, 128, 128),
    ]
});

/// Catálogo de chips, de menor a mayor.
pub fn devices() -> &'static [Device] {
    &*DEVICES
}

/// Busca por `id` o por nombre visible, sin distinguir mayúsculas.
pub fn device(id: &str) -> Option<&'static Device> {
    devices().iter().find(|d| d.id.eq_ignore_ascii_case(id) || d.name.eq_ignore_ascii_case(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn resources_match_the_datasheet() {
        let r: Vec<_> = devices().iter().map(|d| (d.name, d.lut4, d.dff, d.bram, d.io, d.width, d.height)).collect();
        assert_eq!(
            r,
            [
                ("Tiny-256", 256, 256, 2, 48, 11, 10),
                ("Edu-1K", 1024, 1024, 8, 96, 20, 18),
                ("Lab-4K", 4096, 4096, 16, 128, 36, 34)
            ]
        );
    }

    #[test]
    fn dsp_columns_sit_next_to_bram_columns() {
        assert_eq!(devices().iter().map(|d| d.dsp).collect::<Vec<_>>(), [0, 4, 16]);
        for d in devices() {
            assert!(d.dsp_sites.iter().all(|s| d.bram_sites.iter().any(|b| (b.x, b.y) == (s.x, s.y))));
        }
    }

    #[test]
    fn lookup_accepts_ids_and_names() {
        for (q, id) in [("TINY256", "tiny256"), ("Edu-1k", "edu1k"), ("lab4k", "lab4k")] {
            assert_eq!(device(q).map(|d| d.id), Some(id));
        }
        assert!(device("ice40").is_none());
    }

    #[test]
    fn geometry_is_consistent() {
        for d in devices() {
            let mut count = [0usize; 4];
            for y in 0..d.height {
                for x in 0..d.width {
                    let k = d.tile_kind(x, y).expect("dentro");
                    count[k as usize] += 1;
                    assert_eq!(k == TileKind::Bram, d.bram_site_at(x, y).is_some());
                    match d.tile_to_clb(x, y) {
                        Some((c, r)) => assert_eq!(d.clb_to_tile(c, r), Some((x, y))),
                        None => assert_ne!(k, TileKind::Clb),
                    }
                }
            }
            assert_eq!(count[TileKind::Corner as usize], 4);
            assert_eq!(count[TileKind::Clb as usize] * BELS_PER_CLB, d.lut4);
            assert_eq!(count[TileKind::Bram as usize], d.bram * BRAM_ROWS as usize);
            assert_eq!(d.tile_kind(d.width, 0), None);
            assert_eq!(d.clb_to_tile(d.clb_cols, 0), None);
            let uniq: HashSet<_> = d.pads.iter().map(|p| (p.x, p.y, p.slot)).collect();
            assert_eq!(uniq.len(), d.io);
            assert!(d
                .pads
                .iter()
                .enumerate()
                .all(|(i, p)| p.index == i && d.tile_kind(p.x, p.y) == Some(TileKind::Io) && p.slot < 2));
        }
    }

    #[test]
    fn wire_delay_has_capped_fanout() {
        let m = DelayModel::DEFAULT;
        assert_eq!(m.wire(0, 1), m.t_local);
        assert_eq!(m.wire(3, 1), 3.0 * m.t_wire_per_hop);
        assert_eq!(m.wire(0, 10_000), m.t_local + m.t_fanout_max);
        assert!(serde_json::to_string(&devices()[0]).expect("serializa").contains("\"channel_capacity\""));
    }
}
