//! Ejecución en tiempo de elaboración: bloques `initial` y funciones con argumentos constantes.
//!
//! El estado vive en `Signal::init` y `Memory::init`. Las variables de una función constante son
//! señales temporales al final de `Design::signals`, que se retiran al terminar la llamada.

use super::stmt::{static_arm, Write};
use super::*;
use crate::design::Expr as Ir;

/// Coste por iteración de un bucle interpretado.
const LOOP_COST: usize = 10;

impl<'a, 's> Elab<'a, 's, '_> {
    pub(super) fn initial(&mut self, scope: ScopeId, body: &Stmt<'s>) -> R<()> {
        self.proc = Proc::default();
        self.mode = Mode::Const { floor: 0 };
        let r = self.exec(scope, body);
        self.mode = Mode::Run;
        for (lhs, value) in std::mem::take(&mut self.nonblocking) {
            self.store(&lhs, &value);
        }
        r
    }

    /// `Ok(None)`: la función lee señales del módulo y hay que expandirla como lógica.
    pub(super) fn call_const(&mut self, f: &'a Function<'s>, home: ScopeId, args: &[Bits], loc: Loc) -> R<Option<Ir>> {
        let (signals, scopes, bits, names) = (self.vars.len(), self.scopes.len(), self.signal_bits, self.name_bytes);
        let (mode, func_floor, diags) = (self.mode, self.func_floor, self.diags.list.len());
        let floor = match mode {
            Mode::Const { floor } => floor.min(signals),
            Mode::Run => signals,
        };
        self.mode = Mode::Const { floor };
        self.func_floor = Some(signals);
        self.not_const = false;
        let r = self.tick(1, loc).and_then(|()| self.run_function(f, home, args));
        self.mode = mode;
        self.func_floor = func_floor;
        self.vars.truncate(signals);
        self.design.signals.truncate(signals);
        self.scopes.truncate(scopes);
        self.signal_bits = bits;
        self.name_bytes = names;
        match r {
            Ok(v) => Ok(Some(Ir::constant(v))),
            Err(Reported) if self.not_const && mode == Mode::Run && !self.diags.fatal => {
                self.diags.rollback(diags);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn run_function(&mut self, f: &'a Function<'s>, home: ScopeId, args: &[Bits]) -> R<Bits> {
        let (scope, result, inputs) = self.call_scope(f, home)?;
        for (sig, v) in inputs.into_iter().zip(args) {
            self.design.signals[sig].init = v.clone();
        }
        self.exec(scope, &f.body)?;
        Ok(self.design.signals[result].init.clone())
    }

    fn exec(&mut self, scope: ScopeId, s: &Stmt<'s>) -> R<()> {
        self.enter(s.loc)?;
        let r = self.exec_inner(scope, s);
        self.depth -= 1;
        r
    }

    fn exec_inner(&mut self, scope: ScopeId, s: &Stmt<'s>) -> R<()> {
        match &s.kind {
            StmtKind::Null => Ok(()),
            StmtKind::Block { stmts, .. } => {
                let inner = self.block_scope(scope, s)?;
                stmts.iter().try_for_each(|st| self.exec(inner, st))
            }
            StmtKind::Assign { lhs, rhs, blocking } => {
                let target = self.lvalue(scope, lhs, Write::Initial)?;
                let value = self.assigned(scope, rhs, target.width(), s.loc, false)?;
                self.tick(target.width() as usize / WIDE, s.loc)?;
                let Some(value) = fold::as_const(&value) else { return self.not_constant("el valor", rhs.loc) };
                if *blocking {
                    self.store(&target, value);
                } else if self.func_floor.is_some() {
                    return self.error(
                        "SYNTAX",
                        "una función no puede contener asignaciones no bloqueantes '<='",
                        s.loc,
                    );
                } else if self.nonblocking.len() >= limits::MAX_STATEMENTS {
                    return self.limit("demasiadas asignaciones '<=' en un 'initial'", s.loc);
                } else {
                    self.nonblocking.push((target, value.clone()));
                }
                Ok(())
            }
            StmtKind::If { cond, then_s, else_s } => {
                let taken = if self.eval_const(scope, cond, 0)?.0.is_zero() { else_s.as_ref() } else { Some(then_s) };
                taken.map_or(Ok(()), |s| self.exec(scope, s))
            }
            StmtKind::Case { kind, subject, arms, default } => {
                let (value, patterns) = self.case_values(scope, *kind, subject, arms)?;
                let Some(hit) = static_arm(&value, &patterns) else {
                    return self.not_constant("el 'case'", subject.loc);
                };
                let taken = hit.and_then(|i| arms.get(i)).map(|a| &a.body).or(default.as_deref());
                taken.map_or(Ok(()), |s| self.exec(scope, s))
            }
            StmtKind::For { header, body } => {
                let sig = self.loop_variable(scope, header)?;
                let mut next = &header.init;
                loop {
                    let id = Expr { kind: ExprKind::Ident(header.var.name), loc: header.var.loc, depth: 1 };
                    let target = self.lvalue(scope, &id, Write::Initial)?;
                    let width = self.design.signals[sig].width;
                    let (v, signed) = self.eval_const(scope, next, width)?;
                    self.store(&target, &v.resize(width, signed));
                    self.tick(LOOP_COST, s.loc)?;
                    if self.eval_const(scope, &header.cond, 0)?.0.is_zero() {
                        self.vars[sig].read = true;
                        return Ok(());
                    }
                    self.exec(scope, body)?;
                    next = &header.step;
                }
            }
        }
    }

    /// Escribe en los valores iniciales. En modo constante todo desplazamiento es constante.
    fn store(&mut self, lhs: &LValue, value: &Bits) {
        match lhs {
            LValue::Sig { sig, lsb, width } => {
                self.design.signals[*sig].init.write_slice(*lsb, &value.resize(*width, false));
            }
            LValue::Mem { mem, addr, lsb, width } => {
                let addr = fold::as_const(addr).map_or(0, Bits::to_u64) as usize;
                if let Some(word) = self.design.memories[*mem].init.get_mut(addr) {
                    let mask = Bits::ones(*width).to_u64() << lsb;
                    *word = (*word & !mask) | (value.to_u64() << lsb & mask);
                }
            }
            LValue::Concat(parts) => {
                let mut lsb = 0;
                for p in parts.iter().rev() {
                    let w = p.width();
                    self.store(p, &value.slice(lsb, w));
                    lsb += w;
                }
            }
            LValue::Dyn { sig, offset, .. } => {
                let init = &mut self.design.signals[*sig].init;
                let offset = fold::as_const(offset).and_then(Bits::try_u64).unwrap_or(u64::MAX);
                if offset < init.width() as u64 {
                    init.write_slice(offset as u32, value);
                }
            }
        }
    }
}
