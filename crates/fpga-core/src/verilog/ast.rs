//! Árbol sintáctico. Los identificadores son rebanadas del fuente (`'s`).

use crate::bits::Bits;
use crate::error::Loc;
use crate::netlist::PortDir;
use std::rc::Rc;

#[derive(Debug, Clone, Copy)]
pub struct Ident<'s> {
    pub name: &'s str,
    pub loc: Loc,
}

#[derive(Debug, Clone)]
pub struct Literal {
    /// Los dígitos `x`/`z`/`?` figuran como 0.
    pub value: Bits,
    pub signed: bool,
    pub sized: bool,
    /// Bits escritos como `x`, `z` o `?`.
    pub wild: Option<Bits>,
    /// Alguno de ellos es `z` (y no `x` ni `?`).
    pub tristate: bool,
}

#[derive(Debug, Clone)]
pub struct Expr<'s> {
    pub kind: ExprKind<'s>,
    pub loc: Loc,
    /// Profundidad del árbol, acotada por el parser a `MAX_NESTING`.
    pub depth: usize,
}

#[derive(Debug, Clone)]
pub enum ExprKind<'s> {
    Num(Literal),
    Ident(&'s str),
    Select(Ident<'s>, Vec<Select<'s>>),
    Unary(UnOp, Box<Expr<'s>>),
    Binary(BinOp, Box<Expr<'s>>, Box<Expr<'s>>),
    Ternary(Box<[Expr<'s>; 3]>),
    Concat(Vec<Expr<'s>>),
    Repl(Box<Expr<'s>>, Vec<Expr<'s>>),
    Call(&'s str, Vec<Expr<'s>>),
    SysCall(&'s str, Vec<Expr<'s>>),
}

#[derive(Debug, Clone)]
pub enum Select<'s> {
    Bit(Expr<'s>),
    /// `[msb:lsb]`
    Part(Expr<'s>, Expr<'s>),
    /// `[base +: ancho]`
    Up(Expr<'s>, Expr<'s>),
    /// `[base -: ancho]`
    Down(Expr<'s>, Expr<'s>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Plus,
    Neg,
    Not,
    LogNot,
    /// Reducciones; el `bool` indica resultado negado.
    RedAnd(bool),
    RedOr(bool),
    RedXor(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    And,
    Or,
    Xor,
    Xnor,
    LogAnd,
    LogOr,
    Shl,
    Shr,
    /// `>>>`
    Sshr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub type Range<'s> = Rc<(Expr<'s>, Expr<'s>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VarKind {
    Wire,
    Reg,
    Integer,
}

/// Declaración de un nombre: net, variable, puerto o memoria.
#[derive(Debug, Clone)]
pub struct Decl<'s> {
    pub name: Ident<'s>,
    pub kind: VarKind,
    pub dir: Option<PortDir>,
    pub signed: bool,
    pub range: Option<Range<'s>>,
    pub array: Option<Range<'s>>,
    pub init: Option<Expr<'s>>,
}

#[derive(Debug, Clone)]
pub struct Param<'s> {
    pub name: Ident<'s>,
    pub local: bool,
    /// `parameter integer`.
    pub integer: bool,
    pub signed: bool,
    pub range: Option<Range<'s>>,
    pub value: Expr<'s>,
}

#[derive(Debug, Clone)]
pub struct Function<'s> {
    pub name: Ident<'s>,
    /// Tipo devuelto; `result.name` es el de la función.
    pub result: Decl<'s>,
    /// Entradas (con `dir`) y variables locales en orden de declaración.
    pub decls: Vec<Decl<'s>>,
    pub body: Stmt<'s>,
}

#[derive(Debug, Clone)]
pub struct Connection<'s> {
    /// `None` en conexiones por posición.
    pub name: Option<Ident<'s>>,
    pub value: Option<Expr<'s>>,
    pub loc: Loc,
}

#[derive(Debug, Clone)]
pub struct Instance<'s> {
    pub module: Ident<'s>,
    pub name: Ident<'s>,
    pub params: Rc<Vec<Connection<'s>>>,
    pub ports: Vec<Connection<'s>>,
}

/// Bloque de generate. `name` es `None` si no lleva etiqueta.
#[derive(Debug, Clone)]
pub struct GenBlock<'s> {
    pub name: Option<Ident<'s>>,
    pub items: Vec<Item<'s>>,
}

#[derive(Debug, Clone)]
pub struct ForHeader<'s> {
    pub var: Ident<'s>,
    pub init: Expr<'s>,
    pub cond: Expr<'s>,
    pub step: Expr<'s>,
}

#[derive(Debug, Clone)]
pub struct GenCaseArm<'s> {
    /// Vacío: `default`.
    pub patterns: Vec<Expr<'s>>,
    pub body: GenBlock<'s>,
}

#[derive(Debug, Clone)]
pub enum Item<'s> {
    Param(Param<'s>),
    Decl(Decl<'s>),
    Genvar(Ident<'s>),
    Assign { lhs: Expr<'s>, rhs: Expr<'s>, loc: Loc },
    Always { sens: Sensitivity<'s>, body: Stmt<'s>, loc: Loc },
    Initial(Stmt<'s>),
    Instance(Instance<'s>),
    Function(Function<'s>),
    GenFor { header: ForHeader<'s>, body: GenBlock<'s>, loc: Loc },
    GenIf { cond: Expr<'s>, then_b: GenBlock<'s>, else_b: Option<GenBlock<'s>> },
    GenCase { subject: Expr<'s>, arms: Vec<GenCaseArm<'s>> },
}

#[derive(Debug, Clone)]
pub enum Sensitivity<'s> {
    /// `@*` o `@(*)`.
    Star,
    /// Lista explícita; `Some(true)` = posedge, `Some(false)` = negedge.
    List(Vec<(Option<bool>, Expr<'s>)>),
}

#[derive(Debug, Clone)]
pub struct Module<'s> {
    pub name: Ident<'s>,
    /// Nombres de la cabecera, en orden.
    pub ports: Vec<Ident<'s>>,
    /// La cabecera lleva `#(...)`: los `parameter` del cuerpo no se pueden redefinir.
    pub header_params: Option<usize>,
    pub items: Vec<Item<'s>>,
}

#[derive(Debug, Clone)]
pub struct Stmt<'s> {
    pub kind: StmtKind<'s>,
    pub loc: Loc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind {
    Exact,
    /// `casez` o `casex`.
    Wild,
}

#[derive(Debug, Clone)]
pub struct CaseArm<'s> {
    pub patterns: Vec<Expr<'s>>,
    pub body: Stmt<'s>,
}

#[derive(Debug, Clone)]
pub enum StmtKind<'s> {
    Null,
    Block { name: Option<Ident<'s>>, decls: Vec<Decl<'s>>, stmts: Vec<Stmt<'s>> },
    Assign { lhs: Expr<'s>, rhs: Expr<'s>, blocking: bool },
    If { cond: Expr<'s>, then_s: Box<Stmt<'s>>, else_s: Option<Box<Stmt<'s>>> },
    Case { kind: CaseKind, subject: Expr<'s>, arms: Vec<CaseArm<'s>>, default: Option<Box<Stmt<'s>>> },
    For { header: Box<ForHeader<'s>>, body: Box<Stmt<'s>> },
}
