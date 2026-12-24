//! IR RTL elaborado: jerarquía aplanada, parámetros resueltos, bucles desenrollados y anchos explícitos.
//!
//! Es la frontera entre el front-end Verilog (que lo produce) y sus dos consumidores
//! **independientes**: `synth` (que lo baja a puertas mediante ejecución simbólica) y
//! `sim::BehavioralSim` (que lo interpreta directamente).
//!
//! # Semántica (2 estados: no hay `x`/`z`; todo lo no definido vale 0)
//! * Todas las expresiones son vectores sin signo; el signo ya está resuelto en `Resize{signed}`,
//!   `Sshr` y las comparaciones `*S`.
//! * Un proceso `Seq` se dispara con el flanco activo de `clock` (o al activarse el reset asíncrono).
//!   Todos los procesos disparados a la vez leen la **misma instantánea previa al flanco**; dentro de un
//!   proceso, una asignación bloqueante (`blocking`) es visible para las sentencias posteriores del
//!   mismo proceso, y una no bloqueante no lo es. Al final se consolidan todas las escrituras.
//! * Si `async_reset` existe y está activo, se ejecuta `async_reset.body` en lugar de `body`.
//! * Las escrituras en memoria solo aparecen en procesos `Seq`. Son bloqueantes únicamente si el mismo
//!   proceso puede leer después la palabra escrita; en otro caso se dan ya como no bloqueantes.
//! * Un proceso `Comb` se reevalúa hasta que el diseño se estabiliza; sus asignaciones son bloqueantes.
//!   (Una asignación `<=` en un `Comb` se trata como `blocking = false`: visible al terminar el proceso.)

use crate::bits::Bits;
use crate::error::Loc;
use crate::netlist::PortDir;

pub type SigId = usize;
pub type MemId = usize;

/// Límites globales de elaboración (protegen al servidor frente a entradas hostiles).
pub mod limits {
    /// Ancho máximo de un vector.
    pub const MAX_WIDTH: u32 = 1024;
    /// Ancho máximo de palabra de memoria.
    pub const MAX_MEM_WIDTH: u32 = 64;
    /// Profundidad máxima de memoria (modo 8192x1 del bloque BRAM).
    pub const MAX_MEM_DEPTH: u32 = 8192;
    /// Tamaño máximo del fuente Verilog.
    pub const MAX_SOURCE_BYTES: usize = 512 * 1024;
    /// Instancias de módulo totales y profundidad de jerarquía.
    pub const MAX_INSTANCES: usize = 4096;
    pub const MAX_HIERARCHY_DEPTH: usize = 32;
    /// Sentencias producidas tras desenrollar bucles (suma de todo el diseño).
    pub const MAX_STATEMENTS: usize = 200_000;
    /// Nodos de expresión tras elaborar (suma de todo el diseño).
    pub const MAX_EXPR_NODES: usize = 1_000_000;
    /// Bits de señal totales.
    pub const MAX_SIGNAL_BITS: usize = 400_000;
    /// Anidamiento sintáctico máximo (paréntesis, begin/end, if-else encadenados...).
    pub const MAX_NESTING: usize = 200;
    /// Nodos del grafo lógico tras el *bit-blasting*.
    pub const MAX_LOGIC_NODES: usize = 2_000_000;
}

#[derive(Debug, Clone, Default)]
pub struct Design {
    /// Nombre del módulo top.
    pub top: String,
    pub signals: Vec<Signal>,
    pub memories: Vec<Memory>,
    /// Puertos del top en orden de declaración.
    pub ports: Vec<DesignPort>,
    /// `assign` continuos (y conexiones de puertos entre módulos).
    pub assigns: Vec<Assign>,
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone)]
pub struct Signal {
    /// Nombre jerárquico sin el top: `pc`, `u_alu.result`...
    pub name: String,
    pub width: u32,
    /// Índice declarado del bit 0 (solo informativo; el IR ya usa desplazamientos desde 0).
    pub lsb: i32,
    pub is_reg: bool,
    /// Valor inicial (de `initial` o `reg x = ...`); 0 si no hay.
    pub init: Bits,
    pub loc: Loc,
}

#[derive(Debug, Clone)]
pub struct Memory {
    /// Nombre jerárquico, igual que en `Signal`.
    pub name: String,
    pub width: u32,
    pub depth: u32,
    /// Exactamente `depth` palabras.
    pub init: Vec<u64>,
    pub loc: Loc,
}

/// Bits de dirección para una memoria de `depth` palabras (mínimo 1).
pub fn addr_bits(depth: u32) -> u32 {
    (32 - depth.saturating_sub(1).leading_zeros()).max(1)
}

#[derive(Debug, Clone)]
pub struct DesignPort {
    pub name: String,
    pub dir: PortDir,
    pub signal: SigId,
}

#[derive(Debug, Clone)]
pub struct Assign {
    /// Nunca contiene `LValue::Mem` ni `LValue::Dyn`.
    pub lhs: LValue,
    /// `rhs.width == lhs.width()`.
    pub rhs: Expr,
    pub loc: Loc,
}

#[derive(Debug, Clone)]
pub enum LValue {
    /// Rango constante `[lsb +: width]` siempre dentro de la señal.
    Sig { sig: SigId, lsb: u32, width: u32 },
    /// `width` bits a partir del desplazamiento dinámico `offset` (sin signo). Los bits que caen
    /// fuera de la señal se descartan.
    Dyn { sig: SigId, offset: Expr, width: u32 },
    /// Bits `[lsb +: width]` de la palabra `addr` (`addr.width == addr_bits(depth)`; las direcciones
    /// `>= depth` se ignoran).
    Mem { mem: MemId, addr: Expr, lsb: u32, width: u32 },
    /// MSB primero, como `{a, b}`.
    Concat(Vec<LValue>),
}

impl LValue {
    pub fn width(&self) -> u32 {
        match self {
            LValue::Sig { width, .. } | LValue::Dyn { width, .. } | LValue::Mem { width, .. } => *width,
            LValue::Concat(v) => v.iter().map(LValue::width).sum(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Process {
    pub kind: ProcessKind,
    pub body: Stmt,
    pub loc: Loc,
}

#[derive(Debug, Clone)]
pub enum ProcessKind {
    Comb,
    Seq { clock: Edge, async_reset: Option<AsyncReset> },
}

/// Flanco de un único bit de una señal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Edge {
    pub sig: SigId,
    pub bit: u32,
    pub posedge: bool,
}

/// `always @(posedge clk or posedge rst) if (rst) <body> else <Process::body>`.
/// Activo cuando el bit vale `edge.posedge`.
#[derive(Debug, Clone)]
pub struct AsyncReset {
    pub edge: Edge,
    pub body: Box<Stmt>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Block(Vec<Stmt>),
    /// `rhs.width == lhs.width()`.
    Assign {
        lhs: LValue,
        rhs: Expr,
        blocking: bool,
        loc: Loc,
    },
    /// `cond.width == 1`.
    If {
        cond: Expr,
        then_s: Box<Stmt>,
        else_s: Option<Box<Stmt>>,
        loc: Loc,
    },
    /// Primera rama que coincide. `case` completo sin `default` no genera latch si cubre todos los valores.
    Case {
        subject: Expr,
        arms: Vec<CaseArm>,
        default: Option<Box<Stmt>>,
        loc: Loc,
    },
}

#[derive(Debug, Clone)]
pub struct CaseArm {
    pub patterns: Vec<CasePattern>,
    pub body: Stmt,
}

#[derive(Debug, Clone)]
pub struct CasePattern {
    /// Mismo ancho que `subject`.
    pub value: Expr,
    /// Solo en `casez`/`casex`: bits a 1 = se comparan, bits a 0 = comodín.
    pub mask: Option<Bits>,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    /// Ancho del resultado, siempre >= 1.
    pub width: u32,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Const(Bits),
    /// Señal completa.
    Signal(SigId),
    /// Palabra completa. Lectura **asíncrona**. `addr.width == addr_bits(depth)`; `addr >= depth` lee 0.
    MemRead {
        mem: MemId,
        addr: Box<Expr>,
    },
    /// Bits `[lsb +: width]` constantes, siempre dentro de `base`.
    Slice {
        base: Box<Expr>,
        lsb: u32,
    },
    /// Bits `[offset +: width]` dinámicos (offset sin signo); los que caen fuera leen 0.
    DynSlice {
        base: Box<Expr>,
        offset: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        arg: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        a: Box<Expr>,
        b: Box<Expr>,
    },
    /// `cond.width == 1`; ambas ramas de ancho `width`.
    Mux {
        cond: Box<Expr>,
        then_e: Box<Expr>,
        else_e: Box<Expr>,
    },
    /// MSB primero.
    Concat(Vec<Expr>),
    /// Trunca o extiende `arg` a `width`.
    Resize {
        arg: Box<Expr>,
        signed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// Bit a bit, `arg.width == width`.
    Not,
    /// Complemento a dos, `arg.width == width`.
    Neg,
    /// Reducciones: `width == 1`.
    RedAnd,
    RedOr,
    RedXor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// Aritmética/lógica bit a bit: `a.width == b.width == width`.
    Add,
    Sub,
    Mul,
    /// División y resto sin signo. Entre cero (`x` en Verilog) dan lo que un divisor de restauración:
    /// cociente todo a unos y resto igual al dividendo.
    Div,
    Rem,
    /// En complemento a dos, truncando hacia cero: el resto lleva el signo del dividendo. Se calculan con
    /// los valores absolutos, también entre cero.
    DivS,
    RemS,
    And,
    Or,
    Xor,
    /// Desplazamientos: `a.width == width`, `b` de cualquier ancho, sin signo.
    Shl,
    Shr,
    /// Aritmético: replica el MSB de `a`.
    Sshr,
    /// Comparaciones: `a.width == b.width`, `width == 1`.
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// Comparaciones en complemento a dos.
    LtS,
    LeS,
    GtS,
    GeS,
}

impl Expr {
    pub fn constant(b: Bits) -> Self {
        Expr { width: b.width(), kind: ExprKind::Const(b) }
    }
    pub fn signal(sig: SigId, width: u32) -> Self {
        Expr { kind: ExprKind::Signal(sig), width }
    }
    pub fn unary(op: UnaryOp, arg: Expr) -> Self {
        let width = match op {
            UnaryOp::Not | UnaryOp::Neg => arg.width,
            _ => 1,
        };
        Expr { kind: ExprKind::Unary { op, arg: Box::new(arg) }, width }
    }
    pub fn binary(op: BinaryOp, a: Expr, b: Expr) -> Self {
        use BinaryOp::*;
        let width = match op {
            Eq | Ne | Lt | Le | Gt | Ge | LtS | LeS | GtS | GeS => 1,
            _ => a.width,
        };
        Expr { kind: ExprKind::Binary { op, a: Box::new(a), b: Box::new(b) }, width }
    }
    pub fn mux(cond: Expr, then_e: Expr, else_e: Expr) -> Self {
        let width = then_e.width;
        Expr { kind: ExprKind::Mux { cond: Box::new(cond), then_e: Box::new(then_e), else_e: Box::new(else_e) }, width }
    }
    pub fn slice(base: Expr, lsb: u32, width: u32) -> Self {
        Expr { kind: ExprKind::Slice { base: Box::new(base), lsb }, width }
    }
    /// Devuelve `self` sin envolver si el ancho ya coincide.
    pub fn resize(self, width: u32, signed: bool) -> Self {
        if self.width == width {
            self
        } else {
            Expr { kind: ExprKind::Resize { arg: Box::new(self), signed }, width }
        }
    }
    pub fn concat(parts: Vec<Expr>) -> Self {
        let width = parts.iter().map(|e| e.width).sum();
        Expr { kind: ExprKind::Concat(parts), width }
    }
}
