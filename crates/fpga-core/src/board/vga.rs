//! Pantalla RGB444 de 64×64 con memoria propia.
//!
//! Es un dispositivo **síncrono** con el reloj de la placa, como una BRAM: en cada flanco de subida toma
//! los valores que sus pines tenían ya estabilizados justo antes. Lo que un registro del diseño presenta
//! tras el ciclo `n` se pinta, por tanto, en el flanco del ciclo `n + 1`. No hay sincronismos ni barrido.

use super::{BoardPin, PinMap};
use crate::netlist::{NetId, NET0};

pub const VGA_WIDTH: usize = 64;
pub const VGA_HEIGHT: usize = 64;
pub const VGA_PIXELS: usize = VGA_WIDTH * VGA_HEIGHT;

/// Color `0xRGB` a `[R, G, B]` de 8 bits por canal (`0xF` → `0xFF`).
pub fn rgb888(color: u16) -> [u8; 3] {
    [8, 4, 0].map(|shift| (color >> shift & 15) as u8 * 17)
}

/// Contenido de la pantalla. Al configurar la FPGA se apaga entera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vga {
    pixels: Box<[u16; VGA_PIXELS]>,
    /// Toda la pantalla está en negro: borrarla otra vez no cuesta nada.
    blank: bool,
    dirty: bool,
    pixel_writes: u64,
    clears: u64,
}

impl Default for Vga {
    /// Negra y sin mostrar todavía: `dirty` empieza activo para que quien la dibuja borre la anterior.
    fn default() -> Self {
        Vga { pixels: Box::new([0; VGA_PIXELS]), blank: true, dirty: true, pixel_writes: 0, clears: 0 }
    }
}

impl Vga {
    /// Colores `0xRGB` por filas: el píxel `(x, y)` está en `y * 64 + x`; `(0, 0)` es la esquina superior izquierda.
    pub fn pixels(&self) -> &[u16; VGA_PIXELS] {
        &self.pixels
    }
    /// Color de un píxel; `None` fuera de la pantalla.
    pub fn pixel(&self, x: usize, y: usize) -> Option<u16> {
        (x < VGA_WIDTH && y < VGA_HEIGHT).then(|| self.pixels[y * VGA_WIDTH + x])
    }
    /// Escrituras de píxel desde la configuración, cambien o no el color. Los borrados no cuentan.
    pub fn pixel_writes(&self) -> u64 {
        self.pixel_writes
    }
    /// Número de versión de la imagen: cambia con cada escritura y con cada borrado que apaga algo. Dos lecturas con
    /// el mismo valor son la misma imagen.
    pub fn revision(&self) -> u64 {
        self.pixel_writes + self.clears
    }
    /// La imagen ha cambiado desde el último [`take_dirty`](Self::take_dirty).
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    /// Consulta y apaga la marca de imagen cambiada.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Un flanco del reloj de la placa: `net` da los valores previos a él. El borrado gana a la escritura.
    pub(crate) fn clock_edge(&mut self, pins: &VgaPins, net: impl Fn(NetId) -> bool) {
        if net(pins.clear) {
            if !self.blank {
                self.pixels.fill(0);
                self.blank = true;
                self.dirty = true;
                self.clears += 1;
            }
        } else if net(pins.we) {
            let word = |nets: &[NetId]| nets.iter().rev().fold(0usize, |w, &n| w << 1 | net(n) as usize);
            // Con 6 bits por coordenada no se puede salir de la pantalla.
            let slot = &mut self.pixels[word(&pins.y) * VGA_WIDTH + word(&pins.x)];
            let color = word(&pins.rgb) as u16;
            self.pixel_writes += 1;
            if *slot != color {
                *slot = color;
                self.dirty = true;
                self.blank = false;
            }
        }
    }
}

/// Nets conectados a la pantalla, LSB primero. Los pines sin conectar leen 0 (`NET0`).
#[derive(Debug, Clone)]
pub(crate) struct VgaPins {
    x: [NetId; 6],
    y: [NetId; 6],
    rgb: [NetId; 12],
    we: NetId,
    clear: NetId,
}

impl VgaPins {
    /// `None` si el diseño no puede cambiar la imagen.
    pub fn new(map: &PinMap) -> Option<VgaPins> {
        let mut p = VgaPins { x: [NET0; 6], y: [NET0; 6], rgb: [NET0; 12], we: NET0, clear: NET0 };
        for b in &map.pins {
            let slot = match b.pin {
                BoardPin::VgaX(i) => p.x.get_mut(i as usize),
                BoardPin::VgaY(i) => p.y.get_mut(i as usize),
                BoardPin::VgaRgb(i) => p.rgb.get_mut(i as usize),
                BoardPin::VgaWe => Some(&mut p.we),
                BoardPin::VgaClear => Some(&mut p.clear),
                _ => None,
            };
            if let Some(s) = slot {
                *s = b.net;
            }
        }
        (p.we != NET0).then_some(p)
    }
}
