//! Escrituras en memoria con `=` dentro de un proceso secuencial.
//!
//! Con `=` el resultado es el mismo que con `<=` salvo que el propio proceso lea después la palabra o la
//! escriba también con `<=`. [`relax`] convierte en no bloqueantes todas las demás, que es lo que hace una
//! RAM; las que quedan necesitan lógica que adelante el dato, o biestables.

use crate::design::{Expr, ExprKind, LValue, MemId, Stmt};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Palabra de dirección constante, o cualquiera.
type Word = (MemId, Option<u64>);

#[derive(Default)]
struct Order {
    /// Palabras escritas con `=` en el camino en curso, y cuántas de cada memoria.
    written: HashSet<Word>,
    count: HashMap<MemId, usize>,
    /// `written` en orden, para deshacer lo que añade cada rama.
    log: Vec<Word>,
    blocking: BTreeSet<MemId>,
    nonblocking: BTreeSet<MemId>,
    /// Memorias que se leen después de escribirlas.
    reread: BTreeSet<MemId>,
}

fn address(e: &Expr) -> Option<u64> {
    match &e.kind {
        ExprKind::Const(b) => b.try_u64(),
        _ => None,
    }
}

/// Deja como bloqueantes solo las escrituras cuyo orden importa.
pub(super) fn relax(body: &mut Stmt) {
    let mut found = false;
    each_memory_write(body, &mut |_, blocking| found |= *blocking);
    if !found {
        return;
    }
    let mut order = Order::default();
    order.stmt(body);
    let mixed = order.blocking.intersection(&order.nonblocking);
    let keep: BTreeSet<MemId> = order.reread.iter().chain(mixed).copied().collect();
    each_memory_write(body, &mut |mem, blocking| *blocking &= keep.contains(&mem));
}

fn each_memory_write(s: &mut Stmt, f: &mut impl FnMut(MemId, &mut bool)) {
    match s {
        Stmt::Block(v) => v.iter_mut().for_each(|s| each_memory_write(s, f)),
        Stmt::Assign { lhs: LValue::Mem { mem, .. }, blocking, .. } => f(*mem, blocking),
        Stmt::Assign { .. } => {}
        Stmt::If { then_s, else_s, .. } => {
            each_memory_write(then_s, f);
            else_s.iter_mut().for_each(|s| each_memory_write(s, f));
        }
        Stmt::Case { arms, default, .. } => {
            arms.iter_mut().for_each(|a| each_memory_write(&mut a.body, f));
            default.iter_mut().for_each(|s| each_memory_write(s, f));
        }
    }
}

impl Order {
    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Block(v) => v.iter().for_each(|s| self.stmt(s)),
            Stmt::Assign { lhs, rhs, blocking, .. } => {
                self.reads(rhs);
                self.target(lhs, *blocking);
            }
            Stmt::If { cond, then_s, else_s, .. } => {
                self.reads(cond);
                self.branches(std::iter::once(&**then_s).chain(else_s.as_deref()));
            }
            Stmt::Case { subject, arms, default, .. } => {
                self.reads(subject);
                arms.iter().flat_map(|a| &a.patterns).for_each(|p| self.reads(&p.value));
                self.branches(arms.iter().map(|a| &a.body).chain(default.as_deref()));
            }
        }
    }
    /// Cada rama ve solo lo escrito antes de la bifurcación; lo que sigue, lo escrito en todas.
    fn branches<'a>(&mut self, bodies: impl Iterator<Item = &'a Stmt>) {
        let start = self.log.len();
        let mut all = Vec::new();
        for body in bodies {
            self.stmt(body);
            for w in self.log.drain(start..) {
                self.written.remove(&w);
                self.count.entry(w.0).and_modify(|n| *n -= 1);
                all.push(w);
            }
        }
        all.into_iter().for_each(|w| self.write(w));
    }
    fn write(&mut self, w: Word) {
        if self.written.insert(w) {
            *self.count.entry(w.0).or_default() += 1;
            self.log.push(w);
        }
    }
    fn target(&mut self, l: &LValue, blocking: bool) {
        match l {
            LValue::Sig { .. } => {}
            LValue::Dyn { offset, .. } => self.reads(offset),
            LValue::Mem { mem, addr, .. } => {
                self.reads(addr);
                if blocking {
                    self.blocking.insert(*mem);
                    self.write((*mem, address(addr)));
                } else {
                    self.nonblocking.insert(*mem);
                }
            }
            LValue::Concat(v) => v.iter().for_each(|l| self.target(l, blocking)),
        }
    }
    fn reads(&mut self, e: &Expr) {
        let mut stack = vec![e];
        while let Some(e) = stack.pop() {
            match &e.kind {
                ExprKind::Const(_) | ExprKind::Signal(_) => {}
                ExprKind::MemRead { mem, addr } => {
                    let word = address(addr);
                    let hit = self.count.get(mem).is_some_and(|&n| n > 0)
                        && (word.is_none()
                            || self.written.contains(&(*mem, None))
                            || self.written.contains(&(*mem, word)));
                    if hit {
                        self.reread.insert(*mem);
                    }
                    stack.push(addr);
                }
                ExprKind::Slice { base: a, .. } | ExprKind::Unary { arg: a, .. } | ExprKind::Resize { arg: a, .. } => {
                    stack.push(a)
                }
                ExprKind::DynSlice { base: a, offset: b } | ExprKind::Binary { a, b, .. } => stack.extend([&**a, b]),
                ExprKind::Mux { cond, then_e, else_e } => stack.extend([&**cond, then_e, else_e]),
                ExprKind::Concat(v) => stack.extend(v),
            }
        }
    }
}
