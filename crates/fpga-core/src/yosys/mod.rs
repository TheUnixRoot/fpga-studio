//! Importador de netlists JSON de Yosys (`write_json`).
//!
//! Acepta el resultado de `synth_ice40`, `synth -lut 4`, `synth` a puertas simples (`$_AND_`, `$_DFF_P_`...)
//! y `prep`/`proc; opt; memory_collect` a nivel de palabra (`$add`, `$dff`, `$mem_v2`...). Produce un
//! [`LogicDesign`] ya resuelto, listo para `techmap::map_to_netlist`.
//!
//! * Los netlists jerárquicos se aplanan (profundidad e instancias acotadas).
//! * Los valores `x`/`z` y las entradas sin conectar valen 0, salvo las que la celda define a 1
//!   (habilitaciones de reloj de iCE40).
//! * Los lazos combinacionales con forma de latch (así los materializa `synth_ice40`) se convierten en
//!   latches con aviso `LATCH`; el resto es error `COMB_LOOP`.
//! * El `offset` y el sentido (`upto`) de los vectores no se conservan: los bits se numeran desde 0,
//!   el menos significativo primero.

mod cells;
mod dsp;
mod json;
mod latch;
mod memory;
#[cfg(test)]
mod tests;

use crate::design::limits;
use crate::error::{translate_serde, DResult, Diagnostic, Loc, Stage};
use crate::logic::{LPort, Lit, LogicDesign};
use crate::netlist::PortDir;
use crate::synth::{multiplier_notes, SynthOptions};
use json::{Bit, Cell, Dir, Module, Root};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;

/// Tamaño máximo del fichero JSON.
pub const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;
/// Bits de puerto del módulo top.
const MAX_TOP_BITS: usize = 16_384;
/// Bits de conexiones, puertos y nombres recorridos en total (contando cada instancia).
const MAX_VISITED_BITS: usize = 16_000_000;
/// Nets en bucles combinacionales a partir de los cuales no se busca el camino exacto.
const MAX_LOOP_WIRES: usize = 4096;
const MAX_ERRORS: usize = 20;
/// Longitud máxima de cada tramo de un nombre.
const MAX_NAME: usize = 128;

/// Error semántico todavía sin localizar en el diseño.
#[derive(Debug)]
struct Fail {
    code: &'static str,
    msg: String,
}
type R<T> = Result<T, Fail>;

fn fail<T>(code: &'static str, msg: impl Into<String>) -> R<T> {
    Err(Fail { code, msg: msg.into() })
}

fn too_large<T>(what: impl Into<String>) -> R<T> {
    fail("TOO_LARGE", what)
}

fn error(code: &str, msg: impl Into<String>) -> Diagnostic {
    Diagnostic::error(Stage::Yosys, code, msg, Loc::default())
}

fn warning(code: &str, msg: impl Into<String>) -> Diagnostic {
    Diagnostic::warning(Stage::Yosys, code, msg, Loc::default())
}

/// Recorta un texto del usuario a `max` bytes sin partir caracteres.
fn clip(s: &str, max: usize) -> Cow<'_, str> {
    if s.len() <= max {
        return s.into();
    }
    let end = (0..=max).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
    format!("{}…", &s[..end]).into()
}

/// Enumera nombres para un mensaje, resumiendo si son muchos.
fn list<'a>(names: impl ExactSizeIterator<Item = &'a str>) -> String {
    let n = names.len();
    let mut s = names.take(8).map(|x| format!("'{}'", clip(x, MAX_NAME))).collect::<Vec<_>>().join(", ");
    if n > 8 {
        s += &format!(" y {} más", n - 8);
    }
    s
}

/// Cable del diseño: nodo `Wire` cuyo controlador se conecta al final.
struct Wire {
    lit: Lit,
    driver: Option<Lit>,
    name: String,
    /// Tiene un nombre elegido por el usuario.
    public: bool,
}

struct BitName<'a> {
    name: &'a str,
    /// Niveles de jerarquía del nombre; se prefiere el menor.
    dots: usize,
    bit: usize,
    width: usize,
}

/// Información de un módulo compartida por todas sus instancias.
struct ModInfo<'a> {
    module: &'a Module,
    /// Mejor nombre público de cada net.
    names: HashMap<u64, BitName<'a>>,
    /// Valores del atributo `init`.
    inits: HashMap<u64, bool>,
}

impl<'a> ModInfo<'a> {
    fn new(module: &'a Module) -> R<Self> {
        let mut names: HashMap<u64, BitName<'a>> = HashMap::new();
        let mut inits = HashMap::new();
        let ports = module.ports.0.iter().map(|(n, p)| (n.as_str(), &p.bits));
        let nets = module.netnames.0.iter().filter(|(_, n)| !n.hidden()).map(|(k, n)| (k.as_str(), &n.bits));
        for (name, bits) in ports.chain(nets) {
            let dots = name.matches('.').count();
            for (i, b) in bits.iter().enumerate() {
                match b {
                    Bit::Bad => {
                        return fail(
                            "BAD_NET",
                            format!("el bit {i} de '{}' no es un número de net válido", clip(name, MAX_NAME)),
                        )
                    }
                    Bit::Net(id) if names.get(id).is_none_or(|old| dots < old.dots) => {
                        names.insert(*id, BitName { name, dots, bit: i, width: bits.len() });
                    }
                    _ => {}
                }
            }
        }
        for (name, n) in &module.netnames.0 {
            let Some(init) = n.attributes.get("init") else { continue };
            let bad = |what: &str| fail("BAD_INIT", format!("el atributo init de '{}' {what}", clip(name, MAX_NAME)));
            let Some(vals) = init.bits(n.bits.len()) else {
                return bad("no es un valor binario de su mismo ancho");
            };
            for (b, v) in n.bits.iter().zip(vals) {
                if let (Bit::Net(id), Some(v)) = (b, v) {
                    if *inits.entry(*id).or_insert(v) != v {
                        return bad("contradice el de otro nombre del mismo net");
                    }
                }
            }
        }
        Ok(ModInfo { module, names, inits })
    }
}

/// Instancia de módulo pendiente de importar.
struct Instance {
    module: usize,
    /// Índice en [`Builder::done`] de la instancia que la contiene.
    parent: Option<usize>,
    depth: usize,
    prefix: String,
    inputs: Vec<(usize, Vec<Option<Lit>>)>,
    /// Cables del padre que controla cada bit de los puertos de salida.
    outputs: Vec<(usize, Vec<Option<usize>>)>,
}

/// Nets de la instancia que se está importando.
struct Scope<'a> {
    info: Rc<ModInfo<'a>>,
    prefix: String,
    nets: HashMap<u64, usize>,
}

impl Scope<'_> {
    /// Nombre jerárquico de un net y si procede del usuario.
    fn net_name(&self, id: u64) -> (String, bool) {
        match self.info.names.get(&id) {
            Some(n) if n.width == 1 => (format!("{}{}", self.prefix, clip(n.name, MAX_NAME)), true),
            Some(n) => (format!("{}{}[{}]", self.prefix, clip(n.name, MAX_NAME), n.bit), true),
            None => (format!("{}n{id}", self.prefix), false),
        }
    }
}

struct Builder<'a> {
    modules: &'a [(String, Module)],
    by_name: HashMap<&'a str, usize>,
    infos: Vec<Option<Rc<ModInfo<'a>>>>,
    d: LogicDesign,
    wires: Vec<Wire>,
    /// Índice en `wires` de cada nodo `Wire`.
    wire_of: HashMap<u32, usize>,
    queue: VecDeque<Instance>,
    /// (módulo, padre) de cada instancia ya empezada.
    done: Vec<(usize, Option<usize>)>,
    visited: usize,
    mem_words: usize,
    diags: Vec<Diagnostic>,
    ignored: BTreeMap<&'a str, usize>,
    unsupported: BTreeMap<&'a str, usize>,
}

impl<'a> Builder<'a> {
    /// Comprueba que caben `extra` nodos lógicos más.
    fn reserve(&self, extra: usize) -> R<()> {
        if self.d.net.len().saturating_add(self.d.net.deferred_nodes()).saturating_add(extra) > limits::MAX_LOGIC_NODES
        {
            return too_large("el diseño genera demasiada lógica; no cabe en ninguno de los chips");
        }
        Ok(())
    }
    fn visit(&mut self, bits: usize) -> R<()> {
        self.visited = self.visited.saturating_add(bits);
        if self.visited > MAX_VISITED_BITS {
            return too_large("el diseño tiene demasiadas conexiones una vez aplanada la jerarquía");
        }
        Ok(())
    }
    /// Índice del cable de un net, que se crea la primera vez que se nombra.
    fn wire(&mut self, s: &mut Scope, id: u64) -> R<usize> {
        if let Some(&w) = s.nets.get(&id) {
            return Ok(w);
        }
        if self.wires.len() >= limits::MAX_SIGNAL_BITS {
            return too_large(format!("el diseño tiene más de {} nets", limits::MAX_SIGNAL_BITS));
        }
        self.reserve(1)?;
        let (name, public) = s.net_name(id);
        let lit = self.d.net.wire(name.clone(), Loc::default());
        self.wire_of.insert(lit.node(), self.wires.len());
        self.wires.push(Wire { lit, driver: None, name, public });
        s.nets.insert(id, self.wires.len() - 1);
        Ok(self.wires.len() - 1)
    }
    fn read(&mut self, s: &mut Scope, b: Bit, default: bool) -> R<Lit> {
        match b {
            Bit::Zero => Ok(Lit::FALSE),
            Bit::One => Ok(Lit::TRUE),
            Bit::Undef => Ok(Lit::constant(default)),
            Bit::Net(id) => {
                let w = self.wire(s, id)?;
                Ok(self.wires[w].lit)
            }
            Bit::Bad => fail("BAD_NET", "hay una conexión que no es un número de net válido"),
        }
    }
    /// Sigue los cables ya conectados que solo renombran a otro literal.
    fn canonical(&self, mut l: Lit) -> Lit {
        for _ in 0..32 {
            match self.wire_of.get(&l.node()).and_then(|&w| self.wires[w].driver) {
                Some(d) => l = d.xor_inv(l.inverted()),
                None => break,
            }
        }
        l
    }
    fn drive_wire(&mut self, w: usize, lit: Lit) -> R<()> {
        let w = &mut self.wires[w];
        if w.driver.replace(lit).is_some() {
            return fail("MULTI_DRIVER", format!("el net '{}' tiene más de un controlador", w.name));
        }
        Ok(())
    }
    /// Conecta la salida de una celda; una salida sin conectar (`x`) se ignora.
    fn drive(&mut self, s: &mut Scope, b: Bit, lit: Lit) -> R<()> {
        match b {
            Bit::Net(id) => {
                let w = self.wire(s, id)?;
                self.drive_wire(w, lit)
            }
            Bit::Undef => Ok(()),
            Bit::Zero | Bit::One => fail("MULTI_DRIVER", "hay una salida conectada a una constante"),
            Bit::Bad => fail("BAD_NET", "hay una conexión que no es un número de net válido"),
        }
    }

    fn info(&mut self, m: usize) -> R<Rc<ModInfo<'a>>> {
        if let Some(i) = &self.infos[m] {
            return Ok(i.clone());
        }
        let i = Rc::new(ModInfo::new(&self.modules[m].1)?);
        self.infos[m] = Some(i.clone());
        Ok(i)
    }
    /// Registra un error localizado. `false` si no merece la pena continuar.
    fn report(&mut self, place: &str, f: Fail) -> bool {
        // Cada puerto suelto de memoria daría el mismo aviso.
        if f.code == "MEM_NOT_COLLECTED" && self.diags.iter().any(|d| d.code == f.code) {
            return true;
        }
        let fatal = f.code == "TOO_LARGE";
        self.diags.push(error(f.code, format!("{place}: {}", f.msg)));
        !fatal && self.diags.len() < MAX_ERRORS
    }

    /// Importa el top y todas sus instancias. `false` si hubo errores.
    fn run(&mut self, top: usize) -> bool {
        self.queue.push_back(Instance {
            module: top,
            parent: None,
            depth: 0,
            prefix: String::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
        });
        while let Some(inst) = self.queue.pop_front() {
            if !self.instance(inst) {
                return false;
            }
        }
        self.diags.is_empty() && self.unsupported.is_empty()
    }

    fn instance(&mut self, inst: Instance) -> bool {
        let (name, module) = &self.modules[inst.module];
        let place = format!("módulo '{}'", clip(name, MAX_NAME));
        let me = self.done.len();
        self.done.push((inst.module, inst.parent));
        let info = match self.info(inst.module) {
            Ok(i) => i,
            Err(f) => return self.report(&place, f),
        };
        let mut s = Scope { info, prefix: inst.prefix, nets: HashMap::new() };
        let bound =
            if inst.parent.is_none() { self.top_inputs(&mut s) } else { self.bind_inputs(&mut s, &inst.inputs) };
        if let Err(f) = bound {
            if !self.report(&place, f) {
                return false;
            }
        }
        // Las memorias van al final: para fusionar sus puertos hay que comparar señales ya conectadas.
        let is_mem = |c: &Cell| matches!(c.kind.as_str(), "$mem" | "$mem_v2");
        let (mems, cells): (Vec<_>, Vec<_>) = module.cells.0.iter().partition(|(_, c)| is_mem(c));
        for (cname, cell) in cells.into_iter().chain(mems) {
            if let Err(f) = self.cell(&mut s, cname, cell, me, inst.depth) {
                let kind = clip(&cell.kind, MAX_NAME);
                if !self.report(&format!("{place}, celda '{}' ({kind})", clip(cname, MAX_NAME)), f) {
                    return false;
                }
            }
        }
        let r = if inst.parent.is_none() { self.top_outputs(&mut s) } else { self.bind_outputs(&mut s, &inst.outputs) };
        match r.and_then(|()| self.probes(&s)) {
            Ok(()) => true,
            Err(f) => self.report(&place, f),
        }
    }

    fn top_inputs(&mut self, s: &mut Scope) -> R<()> {
        let ports = &s.info.module.ports.0;
        if ports.iter().map(|(_, p)| p.bits.len()).sum::<usize>() > MAX_TOP_BITS {
            return too_large(format!("el módulo top tiene más de {MAX_TOP_BITS} bits de puertos"));
        }
        let info = s.info.clone();
        for (name, p) in &info.module.ports.0 {
            let short = clip(name, MAX_NAME);
            if short.len() != name.len() {
                return fail("BAD_PORT", format!("el nombre del puerto '{short}' es demasiado largo"));
            }
            let dir = match p.direction {
                Dir::Input => PortDir::Input,
                Dir::Output => PortDir::Output,
                Dir::Inout => {
                    return fail(
                        "INOUT",
                        format!("el puerto '{name}' es bidireccional (inout) y solo se admiten entradas y salidas"),
                    )
                }
            };
            let mut bits = Vec::new();
            if dir == PortDir::Input {
                bits = p.bits.iter().map(|_| self.d.net.input()).collect();
                for (&b, &l) in p.bits.iter().zip(&bits) {
                    // Un puerto de entrada atado a una constante no controla nada.
                    if let Bit::Net(_) | Bit::Bad = b {
                        self.drive(s, b, l)?;
                    }
                }
            }
            self.d.ports.push(LPort { name: name.clone(), dir, bits });
        }
        Ok(())
    }
    fn top_outputs(&mut self, s: &mut Scope) -> R<()> {
        let info = s.info.clone();
        for (i, (_, p)) in info.module.ports.0.iter().enumerate() {
            if p.direction == Dir::Output {
                let bits = p.bits.iter().map(|&b| self.read(s, b, false)).collect::<R<_>>()?;
                if let Some(port) = self.d.ports.get_mut(i) {
                    port.bits = bits;
                }
            }
        }
        Ok(())
    }
    fn bind_inputs(&mut self, s: &mut Scope, inputs: &[(usize, Vec<Option<Lit>>)]) -> R<()> {
        let info = s.info.clone();
        for (p, lits) in inputs {
            for (&b, l) in info.module.ports.0[*p].1.bits.iter().zip(lits) {
                if let (Bit::Net(_) | Bit::Bad, Some(l)) = (b, l) {
                    self.drive(s, b, *l)?;
                }
            }
        }
        Ok(())
    }
    fn bind_outputs(&mut self, s: &mut Scope, outputs: &[(usize, Vec<Option<usize>>)]) -> R<()> {
        let info = s.info.clone();
        for (p, wires) in outputs {
            for (&b, w) in info.module.ports.0[*p].1.bits.iter().zip(wires) {
                if let Some(w) = w {
                    let l = self.read(s, b, false)?;
                    self.drive_wire(*w, l)?;
                }
            }
        }
        Ok(())
    }

    /// Las señales con nombre del usuario se ofrecen al analizador lógico.
    fn probes(&mut self, s: &Scope) -> R<()> {
        for (name, n) in &s.info.module.netnames.0 {
            self.visit(1 + n.bits.len())?;
            if n.hidden() || name.starts_with('$') {
                continue;
            }
            let lit = |b: &Bit| match b {
                Bit::One => Some(Lit::TRUE),
                Bit::Net(id) => s.nets.get(id).map(|&w| self.wires[w].lit),
                _ => Some(Lit::FALSE),
            };
            if let Some(bits) = n.bits.iter().map(lit).collect::<Option<Vec<_>>>() {
                self.d.probes.push((format!("{}{}", s.prefix, clip(name, MAX_NAME)), bits));
            }
        }
        Ok(())
    }

    fn cell(&mut self, s: &mut Scope<'a>, name: &str, cell: &'a Cell, me: usize, depth: usize) -> R<()> {
        let conns: usize = cell.connections.0.iter().map(|(_, c)| 1 + c.len()).sum();
        self.visit(1 + cell.parameters.0.len() + conns)?;
        self.reserve(0)?;
        let sub = self.by_name.get(cell.kind.as_str()).copied();
        if let Some(m) = sub.filter(|&m| !self.modules[m].1.is_blackbox()) {
            return self.enqueue(s, name, cell, m, me, depth);
        }
        let kind = cell.kind.as_str();
        match kind {
            // Solo contienen información para depuración o verificación formal.
            "$scopeinfo" => return Ok(()),
            "$assert" | "$assume" | "$live" | "$fair" | "$cover" | "$check" | "$print" => {
                *self.ignored.entry(kind).or_default() += 1;
                return Ok(());
            }
            _ => {}
        }
        if !cells::Ctx::new(self, s, name, cell).import()? {
            *self.unsupported.entry(kind).or_default() += 1;
        }
        Ok(())
    }

    /// Prepara la instancia de otro módulo del fichero.
    fn enqueue(&mut self, s: &mut Scope<'a>, name: &str, cell: &Cell, m: usize, me: usize, depth: usize) -> R<()> {
        let module = &self.modules[m].1;
        let mut up = Some(me);
        while let Some(i) = up {
            let (anc, parent) = self.done[i];
            if anc == m {
                return fail("RECURSION", "el módulo se instancia a sí mismo");
            }
            up = parent;
        }
        if depth + 1 >= limits::MAX_HIERARCHY_DEPTH || self.done.len() + self.queue.len() >= limits::MAX_INSTANCES {
            return too_large("la jerarquía es demasiado profunda o tiene demasiadas instancias");
        }
        if !cell.parameters.0.is_empty() {
            return fail(
                "UNRESOLVED_PARAMS",
                "la instancia tiene parámetros sin resolver; ejecuta `hierarchy -top <módulo>` antes de `write_json`",
            );
        }
        self.visit(module.ports.0.len())?;
        let mut conns: HashMap<&str, &Vec<Bit>> = cell.connections.0.iter().map(|(p, c)| (p.as_str(), c)).collect();
        let (mut inputs, mut outputs) = (Vec::new(), Vec::new());
        for (i, (pname, port)) in module.ports.0.iter().enumerate() {
            let shown = clip(pname, MAX_NAME);
            if port.direction == Dir::Inout {
                return fail("INOUT", format!("el puerto '{shown}' es bidireccional (inout)"));
            }
            let Some(conn) = conns.remove(pname.as_str()).filter(|c| !c.is_empty()) else { continue };
            if conn.len() != port.bits.len() {
                let (want, got) = (port.bits.len(), conn.len());
                return fail("WIDTH_MISMATCH", format!("el puerto '{shown}' tiene {want} bits y se conectan {got}"));
            }
            if port.direction == Dir::Input {
                let f = |&b: &Bit| if b == Bit::Undef { Ok(None) } else { self.read(s, b, false).map(Some) };
                inputs.push((i, conn.iter().map(f).collect::<R<_>>()?));
            } else {
                let mut wires = Vec::with_capacity(conn.len());
                for &b in conn {
                    wires.push(match b {
                        Bit::Net(id) => Some(self.wire(s, id)?),
                        _ => {
                            self.drive(s, b, Lit::FALSE)?;
                            None
                        }
                    });
                }
                outputs.push((i, wires));
            }
        }
        if let Some((p, _)) = cell.connections.0.iter().find(|(p, _)| conns.contains_key(p.as_str())) {
            return fail("UNKNOWN_PORT", format!("el módulo no tiene ningún puerto '{}'", clip(p, MAX_NAME)));
        }
        let prefix = clip(&format!("{}{}", s.prefix, clip(name, MAX_NAME)), 2 * MAX_NAME).into_owned() + ".";
        self.queue.push_back(Instance { module: m, parent: Some(me), depth: depth + 1, prefix, inputs, outputs });
        Ok(())
    }
}

fn parse(json: &str) -> Result<Root, Diagnostic> {
    if json.len() > MAX_JSON_BYTES {
        let mb = MAX_JSON_BYTES >> 20;
        return Err(error("TOO_LARGE", format!("el fichero JSON supera el máximo de {mb} MB")));
    }
    let json = json.strip_prefix('\u{feff}').unwrap_or(json);
    serde_json::from_str(json).map_err(|e| {
        let (code, msg) = if e.is_data() {
            let what = "el JSON no tiene la estructura de una netlist de Yosys (`write_json`)";
            ("JSON_FORMAT", format!("{what}: {}", translate_serde(&e.to_string())))
        } else {
            ("SYNTAX", if e.is_eof() { "JSON incompleto" } else { "JSON mal formado" }.to_string())
        };
        let loc = Loc::new(u32::try_from(e.line()).unwrap_or(0), u32::try_from(e.column()).unwrap_or(0));
        Diagnostic::error(Stage::Yosys, code, msg, loc)
    })
}

/// Elige el módulo principal: el pedido, el marcado con `top` o el único que no es una caja negra.
fn find_top(modules: &[(String, Module)], top: Option<&str>) -> Result<usize, Diagnostic> {
    let all = || (0..modules.len()).filter(|&i| !modules[i].1.is_blackbox());
    let names = |v: &[usize]| list(v.iter().map(|&i| modules[i].0.as_str()));
    let real: Vec<usize> = all().collect();
    if let Some(t) = top {
        return real.iter().copied().find(|&i| modules[i].0 == t).ok_or_else(|| {
            let t = clip(t, MAX_NAME);
            error("NO_TOP", format!("no existe el módulo '{t}' en el JSON; disponibles: {}", names(&real)))
        });
    }
    let marked: Vec<usize> = all().filter(|&i| modules[i].1.attr("top")).collect();
    match (&marked[..], &real[..]) {
        (&[t], _) | (&[], &[t]) => Ok(t),
        (_, []) => Err(error("NO_TOP", "el JSON no contiene ningún módulo con lógica")),
        ([], v) | (v, _) => Err(error(
            "NO_TOP",
            format!("no se puede saber cuál es el módulo principal entre {}; usa `hierarchy -top <módulo>`", names(v)),
        )),
    }
}

/// Importa una netlist JSON de Yosys. `top` elige el módulo principal; si es `None` se usa el que
/// lleva el atributo `top` o, en su defecto, el único que no es una caja negra.
///
/// Devuelve el diseño lógico ya resuelto y los avisos, o la lista de errores.
pub fn import_yosys(json: &str, top: Option<&str>) -> DResult<(LogicDesign, Vec<Diagnostic>)> {
    import_yosys_with(json, top, &SynthOptions::default())
}

/// Como [`import_yosys`], aprovechando los recursos dedicados de `options`.
pub fn import_yosys_with(
    json: &str,
    top: Option<&str>,
    options: &SynthOptions,
) -> DResult<(LogicDesign, Vec<Diagnostic>)> {
    let root = parse(json).map_err(|e| vec![e])?;
    let modules = &root.modules.0;
    let top = find_top(modules, top).map_err(|e| vec![e])?;
    let mut b = Builder {
        modules,
        by_name: modules.iter().enumerate().map(|(i, (n, _))| (n.as_str(), i)).collect(),
        infos: modules.iter().map(|_| None).collect(),
        d: LogicDesign { net: options.new_net(), ..LogicDesign::new(clip(&modules[top].0, MAX_NAME)) },
        wires: Vec::new(),
        wire_of: HashMap::new(),
        queue: VecDeque::new(),
        done: Vec::new(),
        visited: 0,
        mem_words: 0,
        diags: Vec::new(),
        ignored: BTreeMap::new(),
        unsupported: BTreeMap::new(),
    };
    if !b.run(top) {
        if !b.unsupported.is_empty() {
            b.diags.insert(0, unsupported_error(&b.unsupported));
        }
        return Err(b.diags);
    }
    let Builder { mut d, mut wires, wire_of, ignored, .. } = b;
    let (loops, cyclic) = latch::cut_latch_loops(&mut d.net, &mut wires, &wire_of);
    // Un ciclo tan grande no es un descuido puntual y describirlo net a net sería muy lento.
    if cyclic > MAX_LOOP_WIRES {
        return Err(vec![error("COMB_LOOP", format!("hay bucles combinacionales que abarcan {cyclic} nets"))]);
    }
    d.latches.extend(loops);
    for w in &wires {
        if let Some(l) = w.driver {
            d.net.connect(w.lit, l);
        }
    }
    drop((wires, wire_of));
    let wide_muls = d.net.wide_muls;
    let (d, report) = d.resolve().map_err(|c| {
        let path = list(c.wires.iter().map(|(n, _)| n.as_str()));
        vec![error("COMB_LOOP", format!("bucle combinacional a través de {path}"))]
    })?;
    let mut diags = Vec::new();
    diags.extend(multiplier_notes(&report, wide_muls));
    if !ignored.is_empty() {
        let kinds = list(ignored.keys().copied());
        diags.push(warning("IGNORED_CELL", format!("se ignoran las celdas de verificación o simulación: {kinds}")));
    }
    if !d.latches.is_empty() {
        let names = list(d.latches.iter().map(|l| l.name.as_str()));
        diags.push(warning("LATCH", format!("el diseño contiene latches (biestables por nivel): {names}")));
    }
    if !report.undriven.is_empty() {
        let names = list(report.undriven.iter().map(|(n, _)| n.as_str()));
        diags.push(warning("UNDRIVEN", format!("nets sin controlador, fijados a 0: {names}")));
    }
    Ok((d, diags))
}

fn unsupported_error(kinds: &BTreeMap<&str, usize>) -> Diagnostic {
    let mut s: Vec<String> = kinds.iter().take(20).map(|(k, n)| format!("{} (x{n})", clip(k, MAX_NAME))).collect();
    if kinds.len() > s.len() {
        s.push(format!("y {} tipos más", kinds.len() - s.len()));
    }
    error(
        "UNSUPPORTED_CELL",
        format!(
            "tipos de celda no admitidos: {}. Sintetiza el diseño con `synth_ice40 -json salida.json` \
             (sin PLL, DSP ni SPRAM) o con `synth -lut 4; write_json salida.json`",
            s.join(", ")
        ),
    )
}
