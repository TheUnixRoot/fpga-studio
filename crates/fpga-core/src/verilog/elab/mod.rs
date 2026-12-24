//! Elaboración: jerarquía, parámetros, generate, declaraciones y conexiones.
//!
//! La jerarquía se recorre con una pila explícita ([`Frame`]) para no recurrir por instancia. Cada
//! ámbito se procesa en dos fases: primero se declaran todos sus nombres y después se elaboran sus
//! elementos. `expr` implementa las reglas de ancho y signo, `stmt` los procesos y `interp` ejecuta
//! en tiempo de elaboración los bloques `initial` y las funciones constantes.

mod expr;
mod fold;
mod interp;
mod memorder;
mod stmt;

use super::ast::*;
use super::{Diags, Reported, R};
use crate::bits::Bits;
use crate::design::{self, limits, Assign, Design, DesignPort, LValue, MemId, Memory, ProcessKind, SigId, Signal};
use crate::error::Loc;
use crate::netlist::PortDir;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

/// Recursión combinada de sentencias, expresiones, generates y funciones. Las sentencias y las
/// expresiones que admite el parser no pueden sumar más de `2 * MAX_NESTING`.
const MAX_DEPTH: usize = 2 * limits::MAX_NESTING + 40;
/// Presupuesto global de trabajo: acota el tiempo de cualquier entrada.
const MAX_WORK: usize = 20_000_000;
/// Coste de declarar un nombre (domina su memoria) y bits de operando que cuestan una unidad.
const DECLARE_COST: usize = 20;
const WIDE: usize = 32;
const MAX_NAME_BYTES: usize = 32 << 20;
/// Longitud de un nombre jerárquico completo: aparece en cada celda, net y ruta del informe.
const MAX_PATH: usize = 512;
const MAX_MEMORY_WORDS: usize = 1 << 21;
const MAX_GENERATE_ITERATIONS: usize = 65_536;
/// Candidatos a módulo superior que se comparan por tamaño.
const MAX_ROOTS: usize = 64;

type ScopeId = usize;

/// Ancho y signo de una expresión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ty {
    width: u32,
    signed: bool,
}

#[derive(Debug, Clone)]
struct Const {
    value: Bits,
    signed: bool,
    /// Rango declarado.
    left: i64,
    right: i64,
    /// Sin ancho explícito: su ancho efectivo para los avisos es el del valor.
    loose: bool,
    /// Bits comodín de un patrón `casez` guardado en un parámetro.
    wild: Option<Bits>,
}

impl Const {
    fn integer(value: Bits) -> Self {
        Const { value, signed: true, left: 31, right: 0, loose: true, wild: None }
    }
}

#[derive(Debug, Clone)]
enum Entity<'a, 's> {
    Const(Rc<Const>),
    Genvar,
    Var(SigId),
    Mem(MemId),
    Func(&'a Function<'s>),
    /// Bloque con nombre: su ámbito y la sentencia que lo creó.
    Block(ScopeId, *const Stmt<'s>),
    /// Instancia o bloque de generate: solo ocupa el nombre.
    Other,
    /// Declaración errónea ya notificada: usarla no produce más errores.
    Broken,
}

struct Scope<'a, 's> {
    parent: Option<ScopeId>,
    names: HashMap<&'s str, Entity<'a, 's>>,
    prefix: String,
    /// Número de ámbitos exteriores.
    level: usize,
    genblk: usize,
}

/// Datos del front-end sobre cada señal; índice paralelo a `Design::signals`.
struct Var {
    left: i64,
    right: i64,
    signed: bool,
    kind: VarKind,
    dir: Option<PortDir>,
    /// Variable local de una función o de un bloque con nombre.
    local: bool,
    read: bool,
    /// Usada como variable de un bucle desenrollado / primera lectura fuera de él.
    is_loop: bool,
    runtime_read: Option<Loc>,
    /// Controlador de cada bit (0 = ninguno); vacío hasta la primera escritura.
    drivers: Vec<u32>,
}

struct MemVar {
    left: i64,
    right: i64,
    signed: bool,
    low: i64,
    high: i64,
    read: bool,
    driver: u32,
}

/// Quién puede leer señales durante la elaboración de una expresión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Lógica: las señales son señales.
    Run,
    /// Evaluación constante: solo son legibles (por su valor inicial) las señales `>= floor`.
    Const { floor: SigId },
}

const PURE: Mode = Mode::Const { floor: SigId::MAX };

/// Datos del proceso que se está elaborando.
#[derive(Default)]
struct Proc {
    seq: bool,
    driver: u32,
    mixed_warned: bool,
    reads: BTreeSet<SigId>,
    writes: BTreeSet<SigId>,
    /// Valor constante de las variables de bucles desenrollados.
    bindings: Vec<(SigId, Bits)>,
    /// Bucles en curso: su variable no se puede asignar.
    loops: Vec<SigId>,
    /// Sentencias previas necesarias para las funciones expandidas en la expresión en curso.
    pre: Vec<design::Stmt>,
}

struct Frame<'a, 's> {
    module: &'a Module<'s>,
    scope: ScopeId,
    depth: usize,
}

struct Elab<'a, 's, 'd> {
    diags: &'d mut Diags,
    modules: HashMap<&'s str, &'a Module<'s>>,
    design: Design,
    vars: Vec<Var>,
    mems: Vec<MemVar>,
    scopes: Vec<Scope<'a, 's>>,
    mode: Mode,
    proc: Proc,
    /// Posición de cada controlador (índice = identificador; 0 no se usa, 1 = conexión de puerto).
    driver_locs: Vec<Loc>,
    /// Ya se ha comentado el coste de una división.
    division_noted: bool,
    /// Los dígitos comodín son legítimos en la expresión en curso.
    wild_ok: bool,
    /// La última evaluación constante falló por leer una señal.
    not_const: bool,
    /// Señales asignables dentro de la función en curso: `>= func_floor`.
    func_floor: Option<SigId>,
    /// Asignaciones `<=` pendientes del `initial` en curso.
    nonblocking: Vec<(LValue, Bits)>,
    children: Vec<Frame<'a, 's>>,
    hierarchy: usize,
    instances: usize,
    depth: usize,
    work: usize,
    statements: usize,
    nodes: usize,
    signal_bits: usize,
    memory_words: usize,
    name_bytes: usize,
    generate_iterations: usize,
    calls: usize,
}

const DRIVER_PORT: u32 = 1;

pub fn elaborate<'s>(modules: &[Module<'s>], top: Option<&str>, diags: &mut Diags) -> R<Design> {
    let mut map: HashMap<&'s str, &Module<'s>> = HashMap::new();
    for m in modules {
        if map.insert(m.name.name, m).is_some() {
            let _ = diags.error::<()>("REDECLARED", format!("el módulo '{}' ya existe", m.name.name), m.name.loc);
        }
    }
    let top = choose_top(modules, top, diags)?;
    let mut e = Elab {
        diags,
        modules: map,
        design: Design { top: top.name.name.to_string(), ..Design::default() },
        vars: Vec::new(),
        mems: Vec::new(),
        scopes: Vec::new(),
        mode: Mode::Run,
        proc: Proc::default(),
        driver_locs: vec![Loc::default(); 2],
        division_noted: false,
        wild_ok: false,
        not_const: false,
        func_floor: None,
        nonblocking: Vec::new(),
        children: Vec::new(),
        hierarchy: 0,
        instances: 0,
        depth: 0,
        work: 0,
        statements: 0,
        nodes: 0,
        signal_bits: 0,
        memory_words: 0,
        name_bytes: 0,
        generate_iterations: 0,
        calls: 0,
    };
    let (scope, ports) = e.open_module(top, String::new(), Overrides::new())?;
    e.design.ports =
        ports.into_iter().map(|(name, signal, dir)| DesignPort { name: name.to_string(), dir, signal }).collect();
    let mut stack = vec![Frame { module: top, scope, depth: 0 }];
    while let Some(f) = stack.pop() {
        e.hierarchy = f.depth;
        e.elab_items(f.scope, &f.module.items)?;
        stack.extend(e.children.drain(..).rev());
    }
    e.final_checks();
    if e.diags.errors > 0 {
        return Err(Reported);
    }
    Ok(e.design)
}

/// Instancias de `items`, también las de los bloques de generate.
fn each_instance<'a, 's>(items: &'a [Item<'s>], f: &mut dyn FnMut(&'a Instance<'s>)) {
    for i in items {
        match i {
            Item::Instance(inst) => f(inst),
            Item::GenFor { body, .. } => each_instance(&body.items, f),
            Item::GenIf { then_b, else_b, .. } => {
                each_instance(&then_b.items, f);
                if let Some(b) = else_b {
                    each_instance(&b.items, f);
                }
            }
            Item::GenCase { arms, .. } => arms.iter().for_each(|a| each_instance(&a.body.items, f)),
            _ => {}
        }
    }
}

fn unknown_module<'a, 's: 'a>(modules: impl Iterator<Item = &'a Module<'s>>, id: Ident<'_>, diags: &mut Diags) {
    let near = modules.map(|m| m.name.name).filter(|n| near_match(n, id.name)).min();
    let hint = near.map_or(String::new(), |n| format!(" (¿querías decir '{n}'?)"));
    let _ = diags.error::<()>("UNKNOWN_MODULE", format!("el módulo '{}' no está definido{hint}", id.name), id.loc);
}

/// Número de módulos distintos que cuelgan de `root`, incluido él.
fn reachable(root: &Module<'_>, uses: &HashMap<&str, BTreeSet<&str>>) -> usize {
    let mut seen = BTreeSet::from([root.name.name]);
    let mut stack = vec![root.name.name];
    while let Some(m) = stack.pop() {
        for &sub in uses.get(m).into_iter().flatten() {
            if seen.insert(sub) {
                stack.push(sub);
            }
        }
    }
    seen.len()
}

fn choose_top<'a, 's>(modules: &'a [Module<'s>], top: Option<&str>, diags: &mut Diags) -> R<&'a Module<'s>> {
    if let Some(name) = top {
        return match modules.iter().find(|m| m.name.name == name) {
            Some(m) => Ok(m),
            None => diags.error("UNKNOWN_MODULE", format!("no existe el módulo superior '{name}'"), Loc::default()),
        };
    }
    let known: BTreeSet<&str> = modules.iter().map(|m| m.name.name).collect();
    let mut uses: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut missing = Vec::new();
    for m in modules {
        let inner = uses.entry(m.name.name).or_default();
        each_instance(&m.items, &mut |inst| {
            if !known.contains(inst.module.name) {
                missing.push(inst.module);
            }
            inner.insert(inst.module.name);
        });
        inner.remove(m.name.name); // una instancia recursiva de sí mismo no impide ser el superior
    }
    // Un nombre mal escrito dejaría sin instanciar al módulo bueno, que pasaría a parecer el superior.
    if !missing.is_empty() {
        missing.into_iter().for_each(|id| unknown_module(modules.iter(), id, diags));
        return Err(Reported);
    }
    let used: BTreeSet<&str> = uses.values().flatten().copied().collect();
    let roots: Vec<&Module<'s>> = modules.iter().filter(|m| !used.contains(m.name.name)).collect();
    // El que más módulos reúne; a igualdad, el último.
    let best = if roots.len() > MAX_ROOTS { roots.last() } else { roots.iter().max_by_key(|m| reachable(m, &uses)) };
    let Some(&best) = best else {
        let loc = modules.last().map_or(Loc::default(), |m| m.name.loc);
        return diags.error("RECURSION", "todos los módulos se instancian entre sí: no hay módulo superior", loc);
    };
    // Con un módulo repetido, que ya es un error, este aviso solo estorbaría.
    if roots.len() > 1 && diags.errors == 0 {
        let others: Vec<&str> = roots.iter().map(|m| m.name.name).filter(|n| *n != best.name.name).take(20).collect();
        let msg = format!(
            "se usa '{}' como módulo superior; nadie instancia tampoco a: {}. Si no es el correcto, conéctalos o borra \
             los que sobren",
            best.name.name,
            others.join(", ")
        );
        diags.warn("TOP_AMBIGUOUS", msg, best.name.loc);
    }
    Ok(best)
}

type PortList<'s> = Vec<(&'s str, SigId, PortDir)>;
/// Parámetros redefinidos al instanciar.
type Overrides<'s> = HashMap<&'s str, Const>;

impl<'a, 's> Elab<'a, 's, '_> {
    fn error<T>(&mut self, code: &str, msg: impl Into<String>, loc: Loc) -> R<T> {
        self.diags.error(code, msg, loc)
    }
    fn limit<T>(&mut self, msg: impl Into<String>, loc: Loc) -> R<T> {
        self.diags.fatal("LIMIT", msg, loc)
    }
    fn tick(&mut self, cost: usize, loc: Loc) -> R<()> {
        self.work += cost;
        if self.work > MAX_WORK {
            return self.limit("el diseño requiere demasiado trabajo de elaboración (¿un bucle sin fin?)", loc);
        }
        Ok(())
    }
    /// Contabiliza un nivel de recursión; quien llama lo libera restando 1 a `depth`.
    fn enter(&mut self, loc: Loc) -> R<()> {
        if self.depth >= MAX_DEPTH {
            return self.limit("anidamiento o recursión excesivos", loc);
        }
        self.depth += 1;
        self.tick(1, loc)
    }

    // ---------------------------------------------------------------- ámbitos

    fn new_scope(&mut self, parent: Option<ScopeId>, prefix: String, loc: Loc) -> R<ScopeId> {
        self.count_name(prefix.len(), loc)?;
        let level = parent.map_or(0, |p| self.scopes[p].level + 1);
        self.scopes.push(Scope { parent, names: HashMap::new(), prefix, level, genblk: 0 });
        Ok(self.scopes.len() - 1)
    }
    fn count_name(&mut self, len: usize, loc: Loc) -> R<()> {
        if len > MAX_PATH {
            return self.limit(format!("nombre jerárquico de más de {MAX_PATH} caracteres"), loc);
        }
        self.name_bytes += len;
        if self.name_bytes > MAX_NAME_BYTES {
            return self.limit("los nombres jerárquicos ocupan demasiada memoria", loc);
        }
        Ok(())
    }
    fn hier_name(&mut self, scope: ScopeId, id: Ident<'s>) -> R<String> {
        let name = format!("{}{}", self.scopes[scope].prefix, id.name);
        self.count_name(name.len(), id.loc)?;
        Ok(name)
    }
    fn define(&mut self, scope: ScopeId, id: Ident<'s>, ent: Entity<'a, 's>) -> R<()> {
        self.tick(DECLARE_COST, id.loc)?;
        if self.scopes[scope].names.contains_key(id.name) {
            return self.error("REDECLARED", format!("'{}' ya está declarado en este ámbito", id.name), id.loc);
        }
        self.scopes[scope].names.insert(id.name, ent);
        Ok(())
    }
    fn find(&self, scope: ScopeId, name: &str) -> Option<(Entity<'a, 's>, ScopeId)> {
        let mut cur = Some(scope);
        while let Some(s) = cur {
            let sc = &self.scopes[s];
            if let Some(e) = sc.names.get(name) {
                return Some((e.clone(), s));
            }
            cur = sc.parent;
        }
        None
    }
    fn lookup(&mut self, scope: ScopeId, id: Ident<'s>) -> R<(Entity<'a, 's>, ScopeId)> {
        match self.find(scope, id.name) {
            Some((Entity::Broken, _)) => Err(Reported),
            Some(hit) => {
                self.tick(self.scopes[scope].level - self.scopes[hit.1].level, id.loc)?;
                Ok(hit)
            }
            None => {
                let hint = match self.similar(scope, id.name) {
                    _ if self.diags.macros.contains(id.name) => {
                        format!(": es una macro de `define y se usa con acento grave, `{}", id.name)
                    }
                    Some(s) => format!(" (¿querías decir '{s}'?)"),
                    None => ": decláralo antes con 'wire' o 'reg' y su rango de bits".to_string(),
                };
                let msg = format!("'{}' no está declarado{hint}", id.name);
                // Un nombre que falta se notifica una sola vez.
                self.scopes[scope].names.insert(id.name, Entity::Broken);
                self.error("UNDECLARED", msg, id.loc)
            }
        }
    }
    /// Nombre visible que solo difiere en mayúsculas o en un carácter.
    fn similar(&self, scope: ScopeId, name: &str) -> Option<&'s str> {
        let mut cur = Some(scope);
        let mut best = None;
        while let Some(s) = cur {
            let names = self.scopes[s].names.iter().filter(|(_, e)| !matches!(e, Entity::Broken));
            let near = names.map(|(k, _)| *k).filter(|k| near_match(k, name)).min();
            best = best.or(near);
            cur = self.scopes[s].parent;
        }
        best
    }

    // ---------------------------------------------------------------- declaraciones

    /// Crea el ámbito de un módulo y declara parámetros, puertos y señales.
    fn open_module(
        &mut self,
        m: &'a Module<'s>,
        prefix: String,
        overrides: Overrides<'s>,
    ) -> R<(ScopeId, PortList<'s>)> {
        self.instances += 1;
        if self.instances > limits::MAX_INSTANCES {
            let msg = format!("más de {} instancias de módulo", limits::MAX_INSTANCES);
            return self.limit(msg, m.name.loc);
        }
        let scope = self.new_scope(None, prefix, m.name.loc)?;
        self.declare_items(scope, &m.items, &overrides)?;
        let mut ports = Vec::new();
        let mut seen = BTreeSet::new();
        for p in &m.ports {
            let port = match self.scopes[scope].names.get(p.name) {
                Some(Entity::Var(sig)) => self.vars[*sig].dir.map(|d| (*sig, d)),
                Some(Entity::Broken) => continue,
                _ => None,
            };
            let Some((sig, dir)) = port else {
                let msg = format!("el puerto '{}' no se declara como 'input' ni 'output'", p.name);
                let _ = self.error::<()>("UNDECLARED", msg, p.loc);
                continue;
            };
            if !seen.insert(p.name) {
                let _ = self.error::<()>("REDECLARED", format!("puerto '{}' repetido", p.name), p.loc);
                continue;
            }
            if dir == PortDir::Input {
                self.mark_driver(sig, 0, self.design.signals[sig].width, DRIVER_PORT, p.loc);
            }
            ports.push((p.name, sig, dir));
        }
        for i in &m.items {
            if let Item::Decl(Decl { dir: Some(_), name, .. }) = i {
                if !seen.contains(name.name) && !matches!(self.find(scope, name.name), Some((Entity::Broken, _))) {
                    let msg = format!("'{}' no figura en la lista de puertos del módulo", name.name);
                    let _ = self.error::<()>("UNKNOWN_PORT", msg, name.loc);
                }
            }
        }
        Ok((scope, ports))
    }

    fn declare_items(&mut self, scope: ScopeId, items: &'a [Item<'s>], overrides: &Overrides<'s>) -> R<()> {
        for i in items {
            let _ = match i {
                Item::Genvar(id) => self.define(scope, *id, Entity::Genvar),
                Item::Function(f) => self.define(scope, f.name, Entity::Func(f)),
                _ => Ok(()),
            };
        }
        for i in items {
            if let Item::Param(p) = i {
                self.tick(1, p.name.loc)?;
                let forced = if p.local { None } else { overrides.get(p.name.name) };
                let ent = match self.param(scope, p, forced) {
                    Ok(c) => Entity::Const(Rc::new(c)),
                    Err(Reported) => Entity::Broken,
                };
                let _ = self.define(scope, p.name, ent);
            }
        }
        for i in items {
            if let Item::Decl(d) = i {
                self.declare(scope, d, false)?;
            }
        }
        if self.diags.fatal {
            return Err(Reported);
        }
        Ok(())
    }

    fn param(&mut self, scope: ScopeId, p: &Param<'s>, forced: Option<&Const>) -> R<Const> {
        let typed = if p.integer {
            Some((31, 0))
        } else if let Some(r) = &p.range {
            Some(self.bounds(scope, r, p.name.loc)?)
        } else {
            None
        };
        let ty = typed.map(|(l, r)| Ty { width: l.abs_diff(r) as u32 + 1, signed: p.signed || p.integer });
        let c = match forced {
            Some(c) => c.clone(),
            None => {
                let wild = self.wild_bits(scope, &p.value);
                let saved = std::mem::replace(&mut self.wild_ok, wild.is_some());
                let r = self.eval_const(scope, &p.value, ty.map_or(0, |t| t.width));
                self.wild_ok = saved;
                let (value, signed) = r?;
                Const { left: value.width() as i64 - 1, right: 0, loose: false, value, signed, wild }
            }
        };
        Ok(match (typed, ty) {
            (Some((left, right)), Some(t)) => Const {
                value: c.value.resize(t.width, c.signed),
                signed: t.signed,
                left,
                right,
                loose: p.integer,
                wild: c.wild.map(|w| w.resize(t.width, false)),
            },
            _ => {
                let signed = c.signed || p.signed;
                Const { signed, loose: signed && c.value.width() == 32, ..c }
            }
        })
    }

    /// Evalúa `[izquierda:derecha]` y comprueba el ancho máximo.
    fn bounds(&mut self, scope: ScopeId, r: &(Expr<'s>, Expr<'s>), loc: Loc) -> R<(i64, i64)> {
        let left = self.const_int(scope, &r.0)?;
        let right = self.const_int(scope, &r.1)?;
        let width = left.abs_diff(right) + 1;
        if width > limits::MAX_WIDTH as u64 {
            let msg = format!("vector [{left}:{right}] de {width} bits: el máximo es {}", limits::MAX_WIDTH);
            return self.error("WIDTH_LIMIT", msg, loc);
        }
        Ok((left, right))
    }

    /// Declara una señal o memoria. Solo devuelve `Err` si se ha superado un límite global.
    fn declare(&mut self, scope: ScopeId, d: &Decl<'s>, local: bool) -> R<()> {
        self.tick(1, d.name.loc)?;
        match self.declare_inner(scope, d, local) {
            Ok(Some(ent)) => {
                let _ = self.define(scope, d.name, ent);
            }
            Ok(None) => {}
            Err(Reported) => {
                self.scopes[scope].names.insert(d.name.name, Entity::Broken);
            }
        }
        if self.diags.fatal {
            return Err(Reported);
        }
        Ok(())
    }

    /// `None` si la declaración completa la de un puerto ya existente (`output q; reg q;`).
    fn declare_inner(&mut self, scope: ScopeId, d: &Decl<'s>, local: bool) -> R<Option<Entity<'a, 's>>> {
        if d.dir == Some(PortDir::Input) && d.kind != VarKind::Wire && !local {
            return self.error("SYNTAX", format!("la entrada '{}' no puede ser 'reg'", d.name.name), d.name.loc);
        }
        let (left, right) = match (&d.range, d.kind) {
            (_, VarKind::Integer) => (31, 0),
            (Some(r), _) => self.bounds(scope, r, d.name.loc)?,
            (None, _) => (0, 0),
        };
        let signed = d.signed || d.kind == VarKind::Integer;
        let width = left.abs_diff(right) as u32 + 1;
        if let Some(a) = &d.array {
            return self.declare_memory(scope, d.name, (left, right), signed, a).map(Some);
        }
        if let Some(&Entity::Var(sig)) = self.scopes[scope].names.get(d.name.name) {
            let v = &mut self.vars[sig];
            if v.dir.is_some() != d.dir.is_some() && !local {
                let same = (v.left, v.right) == (left, right);
                v.dir = v.dir.or(d.dir);
                v.signed |= signed;
                if d.kind != VarKind::Wire {
                    v.kind = d.kind;
                }
                let input_reg = v.dir == Some(PortDir::Input) && v.kind != VarKind::Wire;
                self.design.signals[sig].is_reg = v.kind != VarKind::Wire;
                let name = d.name.name;
                if !same {
                    let msg = format!("'{name}' se redeclara con un rango distinto al del puerto");
                    return self.error("REDECLARED", msg, d.name.loc);
                }
                if input_reg {
                    return self.error("SYNTAX", format!("la entrada '{name}' no puede ser 'reg'"), d.name.loc);
                }
                return Ok(None);
            }
        }
        let name = self.hier_name(scope, d.name)?;
        self.signal_bits += width as usize;
        if self.signal_bits > limits::MAX_SIGNAL_BITS {
            let msg = format!("el diseño supera los {} bits de señal", limits::MAX_SIGNAL_BITS);
            return self.limit(msg, d.name.loc);
        }
        self.design.signals.push(Signal {
            name,
            width,
            lsb: right as i32,
            is_reg: local || d.kind != VarKind::Wire,
            init: Bits::zero(width),
            loc: d.name.loc,
        });
        self.vars.push(Var {
            left,
            right,
            signed,
            kind: if local { VarKind::Reg } else { d.kind },
            dir: d.dir.filter(|_| !local),
            local,
            read: false,
            is_loop: false,
            runtime_read: None,
            drivers: Vec::new(),
        });
        Ok(Some(Entity::Var(self.vars.len() - 1)))
    }

    fn declare_memory(
        &mut self,
        scope: ScopeId,
        id: Ident<'s>,
        (left, right): (i64, i64),
        signed: bool,
        array: &(Expr<'s>, Expr<'s>),
    ) -> R<Entity<'a, 's>> {
        let width = left.abs_diff(right) as u32 + 1;
        if width > limits::MAX_MEM_WIDTH {
            let msg = format!("memoria de {width} bits por palabra: el máximo es {}", limits::MAX_MEM_WIDTH);
            return self.error("WIDTH_LIMIT", msg, id.loc);
        }
        let a = self.const_int(scope, &array.0)?;
        let b = self.const_int(scope, &array.1)?;
        let depth = a.abs_diff(b) + 1;
        if depth > limits::MAX_MEM_DEPTH as u64 {
            let msg = format!("memoria de {depth} palabras: el máximo es {}", limits::MAX_MEM_DEPTH);
            return self.error("LIMIT", msg, id.loc);
        }
        self.memory_words += depth as usize;
        if self.memory_words > MAX_MEMORY_WORDS {
            return self.limit(format!("el diseño supera las {MAX_MEMORY_WORDS} palabras de memoria"), id.loc);
        }
        let name = self.hier_name(scope, id)?;
        let init = vec![0; depth as usize];
        self.design.memories.push(Memory { name, width, depth: depth as u32, init, loc: id.loc });
        self.mems.push(MemVar { left, right, signed, low: a.min(b), high: a.max(b), read: false, driver: 0 });
        Ok(Entity::Mem(self.mems.len() - 1))
    }

    // ---------------------------------------------------------------- elementos

    /// Los errores de cada elemento se anotan y se sigue con el siguiente; `Err` = abandonar.
    fn elab_items(&mut self, scope: ScopeId, items: &'a [Item<'s>]) -> R<()> {
        for i in items {
            if let Item::Decl(d) = i {
                if let Some(init) = &d.init {
                    let _ = self.decl_init(scope, d, init);
                }
            }
        }
        for i in items {
            let _ = self.elab_item(scope, i);
            if self.diags.fatal {
                return Err(Reported);
            }
        }
        Ok(())
    }

    fn decl_init(&mut self, scope: ScopeId, d: &Decl<'s>, init: &Expr<'s>) -> R<()> {
        let Some((Entity::Var(sig), _)) = self.find(scope, d.name.name) else { return Err(Reported) };
        if d.dir == Some(PortDir::Input) {
            return self.error("SYNTAX", format!("la entrada '{}' no admite valor inicial", d.name.name), d.name.loc);
        }
        let width = self.design.signals[sig].width;
        if self.vars[sig].kind == VarKind::Wire {
            let driver = self.new_driver(d.name.loc);
            self.mark_driver(sig, 0, width, driver, d.name.loc);
            self.proc = Proc { driver, ..Proc::default() };
            self.continuous(scope, LValue::Sig { sig, lsb: 0, width }, init, d.name.loc, None)?;
        } else {
            let (value, signed) = self.eval_const(scope, init, width)?;
            self.warn_const_width(&value, width, d.name.loc);
            self.design.signals[sig].init = value.resize(width, signed);
        }
        Ok(())
    }

    fn elab_item(&mut self, scope: ScopeId, item: &'a Item<'s>) -> R<()> {
        match item {
            Item::Param(_) | Item::Decl(_) | Item::Genvar(_) | Item::Function(_) => Ok(()),
            Item::Assign { lhs, rhs, loc } => {
                self.tick(1, *loc)?;
                self.proc = Proc { driver: self.new_driver(*loc), ..Proc::default() };
                let target = self.lvalue(scope, lhs, stmt::Write::Continuous)?;
                self.continuous(scope, target, rhs, *loc, None)
            }
            Item::Always { sens, body, loc } => self.always(scope, sens, body, *loc),
            Item::Initial(body) => self.initial(scope, body),
            Item::Instance(inst) => self.instance(scope, inst),
            Item::GenFor { header, body, loc } => self.gen_for(scope, header, body, *loc),
            Item::GenIf { cond, then_b, else_b } => {
                let (value, _) = self.eval_const(scope, cond, 0)?;
                let label = self.genblk(scope);
                match (value.is_zero(), else_b) {
                    (false, _) => self.gen_block(scope, then_b, label, cond.loc),
                    (true, Some(b)) => self.gen_block(scope, b, label, cond.loc),
                    (true, None) => Ok(()),
                }
            }
            Item::GenCase { subject, arms } => {
                let label = self.genblk(scope);
                let Some(hit) = self.gen_case_arm(scope, subject, arms)? else { return Ok(()) };
                self.gen_block(scope, hit, label, subject.loc)
            }
        }
    }

    fn gen_case_arm(
        &mut self,
        scope: ScopeId,
        subject: &Expr<'s>,
        arms: &'a [GenCaseArm<'s>],
    ) -> R<Option<&'a GenBlock<'s>>> {
        let mut ty = self.type_of(scope, subject)?;
        for p in arms.iter().flat_map(|a| &a.patterns) {
            let t = self.type_of(scope, p)?;
            ty = Ty { width: ty.width.max(t.width), signed: ty.signed && t.signed };
        }
        let (value, _) = self.eval_as(scope, subject, ty)?;
        for a in arms {
            for p in &a.patterns {
                if self.eval_as(scope, p, ty)?.0 == value {
                    return Ok(Some(&a.body));
                }
            }
        }
        Ok(arms.iter().find(|a| a.patterns.is_empty()).map(|a| &a.body))
    }

    /// Etiqueta por defecto de la siguiente construcción de generate del ámbito.
    fn genblk(&mut self, scope: ScopeId) -> String {
        self.scopes[scope].genblk += 1;
        format!("genblk{}", self.scopes[scope].genblk)
    }

    fn gen_block(&mut self, scope: ScopeId, b: &'a GenBlock<'s>, label: String, loc: Loc) -> R<()> {
        self.enter(loc)?;
        let r = self.gen_block_inner(scope, b, label, loc);
        self.depth -= 1;
        r
    }

    fn gen_block_inner(&mut self, scope: ScopeId, b: &'a GenBlock<'s>, label: String, loc: Loc) -> R<()> {
        // `else if` no abre un ámbito propio.
        if let (None, [item @ (Item::GenIf { .. } | Item::GenCase { .. })]) = (b.name, b.items.as_slice()) {
            return self.elab_item(scope, item);
        }
        let label = match b.name {
            Some(id) => {
                self.define(scope, id, Entity::Other)?;
                id.name.to_string()
            }
            None => label,
        };
        let prefix = format!("{}{label}.", self.scopes[scope].prefix);
        let inner = self.new_scope(Some(scope), prefix, loc)?;
        self.declare_items(inner, &b.items, &Overrides::new())?;
        self.elab_items(inner, &b.items)
    }

    fn gen_for(&mut self, scope: ScopeId, h: &ForHeader<'s>, body: &'a GenBlock<'s>, loc: Loc) -> R<()> {
        if !matches!(self.find(scope, h.var.name), Some((Entity::Genvar, _))) {
            let msg =
                format!("la variable '{0}' de un 'for' de generate debe declararse antes: 'genvar {0};'", h.var.name);
            return self.error("UNDECLARED", msg, h.var.loc);
        }
        let label = match body.name {
            Some(id) => {
                self.define(scope, id, Entity::Other)?;
                id.name.to_string()
            }
            None => self.genblk(scope),
        };
        self.enter(loc)?;
        let r = self.gen_iterations(scope, h, body, &label, loc);
        self.depth -= 1;
        r
    }

    fn gen_iterations(
        &mut self,
        scope: ScopeId,
        h: &ForHeader<'s>,
        body: &'a GenBlock<'s>,
        label: &str,
        loc: Loc,
    ) -> R<()> {
        let mut value = self.eval_integer(scope, &h.init)?;
        loop {
            self.generate_iterations += 1;
            if self.generate_iterations > MAX_GENERATE_ITERATIONS {
                return self.limit(format!("más de {MAX_GENERATE_ITERATIONS} iteraciones de generate"), loc);
            }
            let index = fold::to_int(&value, true).unwrap_or(0);
            let prefix = format!("{}{label}[{index}].", self.scopes[scope].prefix);
            let inner = self.new_scope(Some(scope), prefix, loc)?;
            self.scopes[inner].names.insert(h.var.name, Entity::Const(Rc::new(Const::integer(value))));
            if self.eval_const(inner, &h.cond, 0)?.0.is_zero() {
                self.scopes.truncate(inner);
                return Ok(());
            }
            self.declare_items(inner, &body.items, &Overrides::new())?;
            self.elab_items(inner, &body.items)?;
            value = self.eval_integer(inner, &h.step)?;
        }
    }

    // ---------------------------------------------------------------- instancias

    fn instance(&mut self, scope: ScopeId, inst: &'a Instance<'s>) -> R<()> {
        self.tick(1, inst.name.loc)?;
        let Some(&module) = self.modules.get(inst.module.name) else {
            unknown_module(self.modules.values().copied(), inst.module, self.diags);
            return Err(Reported);
        };
        self.define(scope, inst.name, Entity::Other)?;
        if self.hierarchy >= limits::MAX_HIERARCHY_DEPTH {
            let msg = format!(
                "'{}' supera los {} niveles de jerarquía: ¿se instancia a sí mismo?",
                inst.module.name,
                limits::MAX_HIERARCHY_DEPTH
            );
            return self.diags.fatal("RECURSION", msg, inst.module.loc);
        }
        let overrides = self.overrides(scope, inst, module)?;
        let prefix = format!("{}{}.", self.scopes[scope].prefix, inst.name.name);
        let errors = self.diags.errors;
        let (child, ports) = self.open_module(module, prefix, overrides)?;
        if self.diags.errors > errors {
            return Err(Reported);
        }
        self.children.push(Frame { module, scope: child, depth: self.hierarchy + 1 });
        self.connect(scope, inst, &ports)
    }

    fn overrides(&mut self, scope: ScopeId, inst: &'a Instance<'s>, module: &'a Module<'s>) -> R<Overrides<'s>> {
        let header = module.header_params.unwrap_or(module.items.len());
        let names: Vec<&'s str> = module
            .items
            .iter()
            .take(header)
            .filter_map(|i| if let Item::Param(p) = i { (!p.local).then_some(p.name.name) } else { None })
            .collect();
        let known: BTreeSet<&'s str> = names.iter().copied().collect();
        let mut out = Overrides::new();
        for (pos, c) in inst.params.iter().enumerate() {
            let name = match c.name {
                Some(id) => known.get(id.name),
                None => names.get(pos),
            };
            let Some(&name) = name else {
                let which = c.name.map_or_else(|| format!("número {}", pos + 1), |id| format!("'{}'", id.name));
                let list = if names.is_empty() { "ninguno".to_string() } else { names.join(", ") };
                let msg = format!("el módulo '{}' no tiene el parámetro {which} (tiene: {list})", module.name.name);
                return self.error("UNKNOWN_PORT", msg, c.loc);
            };
            self.tick(DECLARE_COST, c.loc)?;
            if out.contains_key(name) {
                return self.error("REDECLARED", format!("parámetro '{name}' repetido"), c.loc);
            }
            if let Some(v) = &c.value {
                let (value, signed) = self.eval_const(scope, v, 0)?;
                let left = value.width() as i64 - 1;
                out.insert(name, Const { value, signed, left, right: 0, loose: false, wild: None });
            }
        }
        Ok(out)
    }

    fn connect(&mut self, scope: ScopeId, inst: &'a Instance<'s>, ports: &PortList<'s>) -> R<()> {
        let index: BTreeMap<&str, usize> = ports.iter().enumerate().map(|(i, p)| (p.0, i)).collect();
        let mut conns: Vec<Option<&Connection<'s>>> = vec![None; ports.len()];
        let module = inst.module.name;
        let mut unknown = false;
        for (pos, c) in inst.ports.iter().enumerate() {
            let slot = match c.name {
                Some(id) => index.get(id.name).copied(),
                None => Some(pos),
            };
            match slot.and_then(|i| conns.get_mut(i)) {
                Some(s @ None) => *s = Some(c),
                Some(Some(_)) => {
                    let _ = self.error::<()>("REDECLARED", "puerto conectado dos veces", c.loc);
                }
                None => {
                    unknown = true;
                    let names: Vec<&str> = ports.iter().map(|p| p.0).take(20).collect();
                    let msg = match c.name {
                        Some(id) => {
                            format!(
                                "el módulo '{module}' no tiene ningún puerto '{}' (tiene: {})",
                                id.name,
                                names.join(", ")
                            )
                        }
                        None => format!("sobran conexiones: '{module}' solo tiene {} puertos", ports.len()),
                    };
                    let _ = self.error::<()>("UNKNOWN_PORT", msg, c.loc);
                    if c.name.is_none() {
                        break;
                    }
                }
            }
        }
        for (&(name, sig, dir), conn) in ports.iter().zip(conns) {
            let Some((c, value)) = conn.and_then(|c| c.value.as_ref().map(|v| (c, v))) else {
                // `.p()` en una salida es una omisión explícita, y un puerto mal escrito ya es un error.
                if !unknown && (conn.is_none() || dir == PortDir::Input) {
                    let (kind, effect) = match dir {
                        PortDir::Input => ("la entrada", " y vale 0"),
                        PortDir::Output => ("la salida", ""),
                    };
                    let msg = format!("{kind} '{name}' de '{}' está sin conectar{effect}", inst.name.name);
                    self.diags.warn("PORT_UNCONNECTED", msg, conn.map_or(inst.name.loc, |c| c.loc));
                }
                continue;
            };
            let _ = self.connect_port(scope, sig, dir, value, c.loc);
            if self.diags.fatal {
                return Err(Reported);
            }
        }
        Ok(())
    }

    fn connect_port(&mut self, scope: ScopeId, sig: SigId, dir: PortDir, value: &Expr<'s>, loc: Loc) -> R<()> {
        let width = self.design.signals[sig].width;
        self.proc = Proc { driver: self.new_driver(loc), ..Proc::default() };
        if dir == PortDir::Input {
            return self.continuous(scope, LValue::Sig { sig, lsb: 0, width }, value, loc, Some(sig));
        }
        let lhs = self.lvalue(scope, value, stmt::Write::Continuous)?;
        let target = lhs.width();
        if target != width {
            let name = &self.design.signals[sig].name;
            let effect = if target < width { "se pierden los bits altos" } else { "se rellena con ceros" };
            let msg = format!("la salida '{name}' tiene {width} bits y se conecta a {target}: {effect}");
            self.diags.warn("WIDTH_MISMATCH", msg, loc);
        }
        let rhs = fold::resize(design::Expr::signal(sig, width), target, self.vars[sig].signed);
        self.emit_assign(Assign { lhs, rhs, loc })
    }

    /// Asignación continua; si la expresión expande funciones añade antes el proceso que las calcula.
    fn continuous(&mut self, scope: ScopeId, lhs: LValue, rhs: &Expr<'s>, loc: Loc, port: Option<SigId>) -> R<()> {
        let rhs = self.assigned(scope, rhs, lhs.width(), loc, port)?;
        let pre = std::mem::take(&mut self.proc.pre);
        if !pre.is_empty() {
            let body = design::Stmt::Block(pre);
            self.design.processes.push(design::Process { kind: ProcessKind::Comb, body, loc });
        }
        self.emit_assign(Assign { lhs, rhs, loc })
    }

    fn emit_assign(&mut self, a: Assign) -> R<()> {
        self.count_nodes(fold::size(&a.rhs), a.loc)?;
        self.design.assigns.push(a);
        Ok(())
    }

    fn count_nodes(&mut self, n: usize, loc: Loc) -> R<()> {
        if self.mode != Mode::Run {
            return Ok(());
        }
        self.nodes += n;
        if self.nodes > limits::MAX_EXPR_NODES {
            return self.limit(format!("el diseño supera los {} nodos de expresión", limits::MAX_EXPR_NODES), loc);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- controladores y avisos finales

    fn new_driver(&mut self, loc: Loc) -> u32 {
        self.driver_locs.push(loc);
        self.driver_locs.len() as u32 - 1
    }

    fn mark_driver(&mut self, sig: SigId, lsb: u32, width: u32, driver: u32, loc: Loc) {
        let total = self.design.signals[sig].width as usize;
        let drivers = &mut self.vars[sig].drivers;
        drivers.resize(total, 0);
        let mut clash = None;
        for d in drivers.iter_mut().skip(lsb as usize).take(width as usize) {
            if *d == 0 {
                *d = driver;
            } else if *d != driver {
                clash = clash.or(Some(*d));
            }
        }
        if let Some(other) = clash {
            self.multidriven(self.design.signals[sig].name.clone(), false, other, loc);
        }
    }

    fn multidriven(&mut self, name: String, is_memory: bool, other: u32, loc: Loc) {
        let line = self.driver_locs.get(other as usize).map_or(0, |l| l.line);
        let msg = if other == DRIVER_PORT {
            format!("'{name}' es un puerto de entrada: no se puede asignar dentro del módulo")
        } else {
            let what = if is_memory { "la memoria" } else { "la señal" };
            format!(
                "{what} '{name}' ya se asigna en la línea {line}: solo puede recibir valor de un 'always', un 'assign' o \
                 una instancia. Reúne todas sus asignaciones en el mismo bloque"
            )
        };
        let _ = self.error::<()>("MULTIDRIVEN", msg, loc);
    }

    fn final_checks(&mut self) {
        for i in 0..self.vars.len() {
            if let (true, Some(loc)) = (self.vars[i].is_loop, self.vars[i].runtime_read) {
                let msg = "la variable de un bucle 'for' desenrollado no se puede leer fuera de él: usa otra variable";
                let _ = self.error::<()>("UNSUPPORTED", msg, loc);
            }
        }
        if self.diags.errors > 0 {
            return; // la sentencia que la lee puede ser justo la que tiene el error
        }
        // Una declaración está usada si lo está en alguna instancia o iteración.
        let mut unused: BTreeMap<(u32, u32), (&str, bool)> = BTreeMap::new();
        let signals = self.design.signals.iter().zip(&self.vars).filter(|(_, v)| !v.local && v.dir.is_none());
        let signals = signals.map(|(s, v)| (&s.name, s.loc, v.read));
        let mems = self.design.memories.iter().zip(&self.mems).map(|(m, v)| (&m.name, m.loc, v.read));
        for (name, loc, read) in signals.chain(mems) {
            let short = name.rsplit('.').next().unwrap_or(name);
            unused.entry((loc.line, loc.col)).or_insert((short, false)).1 |= read;
        }
        for ((line, col), (name, read)) in unused {
            if !read {
                let msg = format!("'{name}' nunca se lee");
                self.diags.warn("UNUSED", msg, Loc::new(line, col));
            }
        }
    }
}

/// Iguales salvo mayúsculas, o a distancia de edición 1 (con nombres de 3 o más letras).
fn near_match(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    if a.len() < 3 || b.len() < 3 || a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    pre + suf + 1 >= a.len().max(b.len())
}
