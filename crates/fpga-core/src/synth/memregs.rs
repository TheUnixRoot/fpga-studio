//! Memorias que no caben en una BRAM → banco de registros.
//!
//! Una BRAM solo escribe una palabra por flanco y no se puede borrar con el reset. Cuando el diseño
//! necesita algo más (vaciar el banco en el reset, desplazar una línea de retardo, dos puertos de
//! escritura...) y la memoria es pequeña, [`to_registers`] la sustituye por una señal ancha con todas sus
//! palabras: las lecturas pasan a ser multiplexores (`DynSlice`) y las escrituras, decodificadores (`Dyn`).
//!
//! Es una transformación `Design` → `Design` privada de la síntesis: `BehavioralSim` sigue interpretando
//! el diseño original, de modo que la prueba de equivalencia también la comprueba a ella.

use crate::bits::Bits;
use crate::design::*;
use std::collections::BTreeMap;

/// Tamaño máximo en bits de una memoria que se implementa con biestables. 32x32 con dos lecturas ya ocupa
/// más de medio Lab-4K; por encima de este límite no cabría ni en ese chip, el mayor.
pub const MAX_REGISTER_MEMORY_BITS: u32 = 2048;
/// Bits que pueden sumar entre todas: el doble de los biestables del chip mayor.
pub(super) const MAX_TOTAL_BITS: u32 = 4 * MAX_REGISTER_MEMORY_BITS;
/// Veces que se rehace la síntesis porque la conversión de unas memorias obliga a convertir otras.
pub(super) const MAX_PASSES: usize = 8;

/// Señal que contiene las palabras de una memoria convertida. La palabra `i` ocupa los bits
/// `[i * lane +: width]`; el resto del carril es relleno que ni se lee ni se escribe nunca.
#[derive(Debug, Clone, Copy)]
pub(super) struct Bank {
    pub sig: SigId,
    pub width: u32,
    /// Potencia de dos: así el desplazamiento es `{dirección, ceros}` y no hace falta multiplicar.
    pub lane: u32,
    pub depth: u32,
}

impl Bank {
    pub fn is_padding(&self, bit: u32) -> bool {
        bit % self.lane >= self.width
    }
    /// `(palabra, bit)`.
    pub fn split(&self, bit: u32) -> (u32, u32) {
        (bit / self.lane, bit % self.lane)
    }
    /// Desplazamiento del bit `lsb` de la palabra `addr`.
    fn offset(&self, addr: Expr, lsb: u32) -> Expr {
        match self.lane.trailing_zeros() {
            0 => addr,
            k => Expr::concat(vec![addr, Expr::constant(Bits::from_u64(k, lsb as u64))]),
        }
    }
}

enum Place {
    /// Índice en el diseño nuevo.
    Memory(MemId),
    Registers(Bank),
}

/// Sustituye por registros las memorias para las que `convert` devuelve `true`.
pub(super) fn to_registers(d: &Design, convert: impl Fn(MemId) -> bool) -> (Design, Vec<Bank>) {
    let mut out = d.clone();
    let mut places = Vec::with_capacity(d.memories.len());
    let mut banks = Vec::new();
    out.memories.clear();
    for (i, m) in d.memories.iter().enumerate() {
        if !convert(i) {
            places.push(Place::Memory(out.memories.len()));
            out.memories.push(m.clone());
            continue;
        }
        let lane = m.width.next_power_of_two();
        let bank = Bank { sig: out.signals.len(), width: m.width, lane, depth: m.depth };
        let total = lane * m.depth;
        let mut init = Bits::zero(total);
        for (word, at) in m.init.iter().zip((0..total).step_by(lane as usize)) {
            init.write_slice(at, &Bits::from_u64(m.width, *word));
        }
        out.signals.push(Signal { name: m.name.clone(), width: total, lsb: 0, is_reg: true, init, loc: m.loc });
        places.push(Place::Registers(bank));
        banks.push(bank);
    }
    let r = Rewriter { places };
    out.assigns.iter_mut().for_each(|a| r.expr(&mut a.rhs));
    for p in &mut out.processes {
        r.stmt(&mut p.body);
        if let ProcessKind::Seq { async_reset: Some(reset), .. } = &mut p.kind {
            r.stmt(&mut reset.body);
        }
    }
    (out, banks)
}

struct Rewriter {
    places: Vec<Place>,
}

/// Dirección constante de una palabra que existe / que no existe, o variable.
enum Address {
    Word(u32),
    Outside,
    Variable,
}

fn classify(addr: &Expr, depth: u32) -> Address {
    match &addr.kind {
        ExprKind::Const(b) => match b.try_u64() {
            Some(a) if a < depth as u64 => Address::Word(a as u32),
            _ => Address::Outside,
        },
        _ => Address::Variable,
    }
}

impl Rewriter {
    fn stmt(&self, s: &mut Stmt) {
        match s {
            Stmt::Block(v) => v.iter_mut().for_each(|s| self.stmt(s)),
            Stmt::Assign { lhs, rhs, .. } => {
                self.expr(rhs);
                self.lvalue(lhs);
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                self.expr(cond);
                self.stmt(then_s);
                else_s.iter_mut().for_each(|s| self.stmt(s));
            }
            Stmt::Case { subject, arms, default, .. } => {
                self.expr(subject);
                for a in arms {
                    a.patterns.iter_mut().for_each(|p| self.expr(&mut p.value));
                    self.stmt(&mut a.body);
                }
                default.iter_mut().for_each(|s| self.stmt(s));
            }
        }
    }

    fn lvalue(&self, l: &mut LValue) {
        match l {
            LValue::Sig { .. } => {}
            LValue::Dyn { offset, .. } => self.expr(offset),
            LValue::Concat(v) => v.iter_mut().for_each(|l| self.lvalue(l)),
            LValue::Mem { mem, addr, lsb, width } => {
                self.expr(addr);
                let bank = match &self.places[*mem] {
                    Place::Memory(new) => return *mem = *new,
                    Place::Registers(bank) => bank,
                };
                let (sig, lsb, width) = (bank.sig, *lsb, *width);
                let end = Expr::constant(Bits::from_u64(32, (bank.lane * bank.depth) as u64));
                *l = match classify(addr, bank.depth) {
                    Address::Word(a) => LValue::Sig { sig, lsb: a * bank.lane + lsb, width },
                    // Fuera de la señal: se descarta, pero sigue ocupando su sitio en una concatenación.
                    Address::Outside => LValue::Dyn { sig, offset: end, width },
                    Address::Variable => LValue::Dyn { sig, offset: bank.offset(addr.clone(), lsb), width },
                };
            }
        }
    }

    fn expr(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Const(_) | ExprKind::Signal(_) => {}
            ExprKind::MemRead { mem, addr } => {
                self.expr(addr);
                let bank = match &self.places[*mem] {
                    Place::Memory(new) => return *mem = *new,
                    Place::Registers(bank) => bank,
                };
                let all = || Box::new(Expr::signal(bank.sig, bank.lane * bank.depth));
                e.kind = match classify(addr, bank.depth) {
                    Address::Word(a) => ExprKind::Slice { base: all(), lsb: a * bank.lane },
                    Address::Outside => ExprKind::Const(Bits::zero(bank.width)),
                    Address::Variable => {
                        ExprKind::DynSlice { base: all(), offset: Box::new(bank.offset((**addr).clone(), 0)) }
                    }
                };
            }
            ExprKind::Slice { base: a, .. } | ExprKind::Unary { arg: a, .. } | ExprKind::Resize { arg: a, .. } => {
                self.expr(a)
            }
            ExprKind::DynSlice { base: a, offset: b } | ExprKind::Binary { a, b, .. } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Mux { cond, then_e, else_e } => {
                [cond, then_e, else_e].into_iter().for_each(|e| self.expr(e));
            }
            ExprKind::Concat(v) => v.iter_mut().for_each(|e| self.expr(e)),
        }
    }
}

/// Por qué una memoria no se puede implementar con una BRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Reason {
    /// Dos direcciones distintas en el mismo flanco.
    ManyWrites,
    /// La escribe el reset asíncrono.
    AsyncReset,
    /// El mismo proceso la escribe con `=` y con `<=`.
    Mixed,
}

/// Memorias con un acceso imposible para una BRAM y el primer punto del código donde ocurre.
pub(super) type Unmappable = BTreeMap<MemId, (Reason, crate::error::Loc)>;
