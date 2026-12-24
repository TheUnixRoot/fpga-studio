//! Restricciones de pines generadas a partir de los nombres de los puertos.

use super::pcf::bit_ranges;
use super::{quote, BoardPin, PinMap, BANKS, SINGLES};
use crate::error::{Diagnostic, Loc, Stage};
use crate::netlist::{PortDir, TopPort};
use crate::sim::ClockPorts;

/// Función que sugiere el nombre de un puerto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Clock,
    Reset,
    Button,
    Switch,
    Led,
    SegValue,
    Anode,
    Segments,
    UartRx,
    UartTx,
    VgaX,
    VgaY,
    VgaRgb,
    VgaWe,
    VgaClear,
    Other,
}

impl Role {
    fn is_vga(self) -> bool {
        matches!(self, Role::VgaX | Role::VgaY | Role::VgaRgb | Role::VgaWe | Role::VgaClear)
    }
}

/// Entradas de 1 bit cuyo nombre indica un reset activo a nivel bajo.
pub fn active_low_resets(ports: &[TopPort]) -> impl Iterator<Item = usize> + '_ {
    const NAMES: [&str; 8] = ["rst_n", "rstn", "reset_n", "resetn", "nrst", "nreset", "n_rst", "n_reset"];
    let matches = |p: &TopPort| {
        let lower = p.name.to_lowercase();
        let name = lower.strip_suffix("_i").unwrap_or(&lower);
        p.dir == PortDir::Input && p.nets.len() == 1 && NAMES.iter().any(|s| name.ends_with(s))
    };
    ports.iter().enumerate().filter(move |(_, p)| matches(p)).map(|(i, _)| i)
}

/// `clk_en`, `clken`, `clk_div_sel`...: gobiernan un reloj, pero no lo son.
fn is_clock_control(name: &str) -> bool {
    let rest = ["clock", "clk", "reloj"].iter().find_map(|p| name.strip_prefix(p)).unwrap_or("");
    let last = rest.rsplit('_').next().unwrap_or("");
    matches!(last, "en" | "ena" | "enable" | "ce" | "sel" | "select" | "gate" | "stop" | "hab" | "habilita")
}

fn guess_role(port: &TopPort) -> Role {
    let lower = port.name.to_lowercase();
    let mut n = lower.as_str();
    n = n.strip_prefix("i_").or_else(|| n.strip_prefix("o_")).unwrap_or(n);
    for suffix in ["_i", "_o", "_in", "_out"] {
        n = n.strip_suffix(suffix).unwrap_or(n);
    }
    let starts = |v: &[&str]| v.iter().any(|p| n.starts_with(p));
    let single = port.nets.len() == 1;
    match port.dir {
        PortDir::Input => {
            if single && is_clock_control(n) {
                Role::Other
            } else if single && (starts(&["clk", "clock", "reloj"]) || n.ends_with("clk") || n.ends_with("clock")) {
                Role::Clock
            } else if active_low_resets(std::slice::from_ref(port)).next().is_some() {
                // No va al botón RST: suelto vale 0 y el diseño no arrancaría nunca.
                Role::Other
            } else if single && (starts(&["rst", "reset"]) || n.ends_with("rst") || n.ends_with("reset")) {
                Role::Reset
            } else if starts(&["btn", "button", "boton", "key", "push", "pulsa", "press", "tecla", "peaton"]) {
                Role::Button
            } else if starts(&["sw", "interruptor"]) {
                Role::Switch
            } else if single && matches!(n, "rx" | "rxd" | "uart_rx" | "uart_rxd" | "serial_rx" | "rx_serial" | "rsrx")
            {
                Role::UartRx
            } else {
                Role::Other
            }
        }
        PortDir::Output => match n {
            _ if (n == "an" || starts(&["anode", "anodo"])) && port.nets.len() <= 8 => Role::Anode,
            "seg" | "segs" | "sseg" | "segments" | "segmentos" | "cathodes" | "catodos" if port.nets.len() <= 8 => {
                Role::Segments
            }
            _ if starts(&["led"]) => Role::Led,
            _ if starts(&["seg", "value", "valor", "hex", "display"]) => Role::SegValue,
            "tx" | "txd" | "uart_tx" | "uart_txd" | "serial_tx" | "tx_serial" | "rstx" if single => Role::UartTx,
            _ => match n.strip_prefix("vga").map(|n| n.trim_start_matches('_')) {
                Some("x" | "col") => Role::VgaX,
                Some("y" | "row") => Role::VgaY,
                Some("rgb" | "color" | "pixel") if port.nets.len() <= 12 => Role::VgaRgb,
                Some("we" | "wr" | "write") if single => Role::VgaWe,
                Some("clear" | "clr") if single => Role::VgaClear,
                _ => Role::Other,
            },
        },
    }
}

/// Pines todavía libres, en orden de reparto.
pub(super) struct FreePins(pub(super) Vec<BoardPin>);

impl FreePins {
    pub(super) fn new() -> Self {
        let banks = BANKS.iter().flat_map(|&(_, n, make)| (0..n).map(make));
        FreePins(SINGLES.iter().map(|s| s.1).chain(banks).collect())
    }
    /// Da pines que cumplan `want` a los bits que aún no tengan.
    fn give(&mut self, slots: &mut [Option<BoardPin>], want: impl Fn(BoardPin) -> bool) {
        for s in slots.iter_mut().filter(|s| s.is_none()) {
            let Some(i) = self.0.iter().position(|&p| want(p)) else { return };
            *s = Some(self.0.remove(i));
        }
    }
}

/// Genera un `.pcf` razonable a partir de los nombres de los puertos. Lo que no se reconoce ocupa los
/// primeros pines libres (entradas: `SW` y después `BTN`; salidas: `LED` y después `SEG_VAL`); los
/// bits que no caben quedan anotados en un comentario.
///
/// La pantalla solo se usa si hay puertos para el color y para la escritura (`vga_rgb` y `vga_we`): un
/// controlador VGA clásico, con `vga_hs` y `vga_vs`, no sabría manejarla.
pub fn auto_pcf(ports: &[TopPort]) -> String {
    auto_pcf_with(ports, &ClockPorts::default())
}

/// Función de cada puerto. `CLK` es para uno solo, por este orden: el que se llama como un reloj y lo es, el que se llama
/// así y llega a los biestables por una compuerta, el que lo es con un nombre neutro y, por último, el que solo lo parece
/// por el nombre: un `ps2_clk` que se muestrea como dato no se lo quita al reloj de verdad.
fn port_roles(ports: &[TopPort], clocks: &ClockPorts) -> Vec<Role> {
    let mut roles: Vec<Role> = ports.iter().map(guess_role).collect();
    let within = |set: &[(usize, usize)], i: usize| ports[i].nets.len() == 1 && set.contains(&(i, 0));
    let rank = |&i: &usize| match roles[i] {
        Role::Clock if within(&clocks.direct, i) => Some(0),
        Role::Clock if within(&clocks.gated, i) => Some(1),
        Role::Other if within(&clocks.direct, i) => Some(2),
        Role::Clock => Some(3),
        _ => None,
    };
    if let Some(main) = (0..ports.len()).filter(|i| rank(i).is_some()).min_by_key(rank) {
        roles.iter_mut().filter(|r| **r == Role::Clock).for_each(|r| *r = Role::Other);
        roles[main] = Role::Clock;
    }
    roles
}

/// Avisos sobre los relojes `clocks` de un diseño con los pines de [`auto_pcf_with`]: los que se han quedado sin `CLK` y
/// el que lo ha recibido sin llamarse como un reloj. De los que se llaman como un mando no se dice nada: un pulsador
/// puede ser un reloj manual.
pub fn clock_notes(ports: &[TopPort], clocks: &ClockPorts, pins: &PinMap) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for &(i, bit) in &clocks.direct {
        let (port, role) = (&ports[i], guess_role(&ports[i]));
        let (Some(pin), Role::Clock | Role::Other) = (pins.pin_of(i, bit), role) else { continue };
        let single = port.nets.len() == 1;
        let name = if single { quote(&port.name) } else { quote(&format!("{}[{bit}]", port.name)) };
        out.push(match (pin, role) {
            (BoardPin::Clk, Role::Clock) => continue,
            (BoardPin::Clk, _) => Diagnostic::info(
                Stage::Pcf,
                "CLOCK_AUTO",
                format!(
                    "'{name}' se usa como reloj y se ha conectado a CLK. Si es un pulsador, asígnalo a BTN[0] en el .pcf"
                ),
                Loc::default(),
            ),
            _ => Diagnostic::warning(
                Stage::Pcf,
                "CLOCK_PIN",
                format!(
                    "'{name}' es un reloj, pero se ha asignado a {pin}: solo avanzará al mover ese mando. Para que lo \
                     mueva el reloj de la placa, ponlo en CLK en el .pcf"
                ),
                Loc::default(),
            ),
        });
    }
    out
}

/// Como [`auto_pcf`], sabiendo qué puertos usa el diseño como reloj.
pub fn auto_pcf_with(ports: &[TopPort], clocks: &ClockPorts) -> String {
    let mut free = FreePins::new();
    let mut slots: Vec<Vec<Option<BoardPin>>> = ports.iter().map(|p| vec![None; p.nets.len()]).collect();
    let mut roles = port_roles(ports, clocks);
    if roles.contains(&Role::Anode) && !roles.contains(&Role::Segments) {
        // Con ánodos, los siete segmentos pueden llamarse de cualquier forma (`LED_out`, `display`...).
        if let Some(i) = ports.iter().position(|p| p.dir == PortDir::Output && p.nets.len() == 7) {
            roles[i] = Role::Segments;
        }
    }
    if !(roles.contains(&Role::VgaWe) && roles.contains(&Role::VgaRgb)) {
        roles.iter_mut().filter(|r| r.is_vga()).for_each(|r| *r = Role::Other);
    }
    let mux = roles.contains(&Role::Anode) && roles.contains(&Role::Segments);
    for (role, slot) in roles.iter().zip(&mut slots) {
        match role {
            Role::Clock => free.give(slot, |p| p == BoardPin::Clk),
            Role::Reset => free.give(slot, |p| p == BoardPin::Rst),
            Role::Button => free.give(slot, |p| matches!(p, BoardPin::Btn(_))),
            Role::Switch => free.give(slot, |p| matches!(p, BoardPin::Sw(_))),
            Role::Led => free.give(slot, |p| matches!(p, BoardPin::Led(_))),
            Role::Anode if mux => free.give(slot, |p| matches!(p, BoardPin::An(_))),
            Role::Segments if mux => free.give(slot, |p| matches!(p, BoardPin::Seg(_))),
            Role::SegValue | Role::Segments if !mux => free.give(slot, |p| matches!(p, BoardPin::SegVal(_))),
            Role::UartRx => free.give(slot, |p| p == BoardPin::UartRx),
            Role::UartTx => free.give(slot, |p| p == BoardPin::UartTx),
            Role::VgaX => free.give(slot, |p| matches!(p, BoardPin::VgaX(_))),
            Role::VgaY => free.give(slot, |p| matches!(p, BoardPin::VgaY(_))),
            Role::VgaRgb => free.give(slot, |p| matches!(p, BoardPin::VgaRgb(_))),
            Role::VgaWe => free.give(slot, |p| p == BoardPin::VgaWe),
            Role::VgaClear => free.give(slot, |p| p == BoardPin::VgaClear),
            _ => {}
        }
    }
    for ((port, role), slot) in ports.iter().zip(&roles).zip(&mut slots) {
        if !representable(&port.name) {
            continue;
        }
        match port.dir {
            PortDir::Input => {
                free.give(slot, |p| matches!(p, BoardPin::Sw(_)));
                free.give(slot, |p| matches!(p, BoardPin::Btn(_)));
            }
            // Un octavo segmento es el punto decimal, que esta placa no tiene; tampoco más de 4 dígitos.
            PortDir::Output if mux && matches!(role, Role::Segments | Role::Anode) => {}
            // Las coordenadas de más de 6 bits se salen de la pantalla: un LED no las haría más visibles.
            PortDir::Output if role.is_vga() => {}
            PortDir::Output => {
                free.give(slot, |p| matches!(p, BoardPin::Led(_)));
                if !mux {
                    free.give(slot, |p| matches!(p, BoardPin::SegVal(_)));
                }
            }
        }
    }
    let mut out = String::from("# Asignación de pines generada automáticamente a partir de los nombres\n");
    for (port, slot) in ports.iter().zip(&slots) {
        if !representable(&port.name) {
            let name: String = port.name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            out.push_str(&format!("# puerto con un nombre no representable en .pcf: {}\n", quote(&name)));
            continue;
        }
        emit_port(&mut out, port, slot);
    }
    out
}

/// Si el nombre puede escribirse como puerto en un `.pcf` (los importados de Yosys pueden ser arbitrarios).
fn representable(name: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '#' | '[' | ']');
    !(name.is_empty() || name.starts_with('-') || name.contains(odd))
}

fn emit_port(out: &mut String, port: &TopPort, slot: &[Option<BoardPin>]) {
    let name = &port.name;
    let single = slot.len() == 1;
    // Tramos de bits consecutivos con pines consecutivos del mismo banco.
    let mut i = 0;
    while let Some(Some(first)) = slot.get(i) {
        let (bank, base) = first.bank_index();
        let mut j = i;
        while let Some(Some(p)) = slot.get(j + 1) {
            if p.bank_index() != (bank, base + j + 1 - i) {
                break;
            }
            j += 1;
        }
        let line = if single {
            format!("set_io {name} {first}\n")
        } else if i == j {
            format!("set_io {name}[{i}] {first}\n")
        } else {
            format!("set_io {name}[{j}:{i}] {bank}[{}:{base}]\n", base + j - i)
        };
        out.push_str(&line);
        i = j + 1;
    }
    let rest: Vec<usize> = (i..slot.len()).collect();
    if !rest.is_empty() {
        let what = if single { name.clone() } else { format!("{name}[{}]", bit_ranges(&rest)) };
        out.push_str(&format!("# sin pin libre: {what}\n"));
    }
}
