//! Procesos: `always`, destinos de asignación, desenrollado de bucles y funciones expandidas.

use super::expr::Selection;
use super::*;
use crate::design::{
    AsyncReset, BinaryOp, CaseArm as IrArm, CasePattern, Edge, Expr as Ir, ExprKind as IrKind, Process, Stmt as IrStmt,
    UnaryOp,
};

/// Clase de escritura de un destino.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Write {
    Continuous,
    Blocking,
    NonBlocking,
    /// Dentro de `initial` o de una función constante.
    Initial,
}

/// Bit individual de una señal, si la expresión lo es.
fn single_bit(e: &Ir) -> Option<(SigId, u32)> {
    match &e.kind {
        IrKind::Signal(s) if e.width == 1 => Some((*s, 0)),
        IrKind::Slice { base, lsb } if e.width == 1 => match base.kind {
            IrKind::Signal(s) => Some((s, *lsb)),
            _ => None,
        },
        _ => None,
    }
}

/// Reconoce `rst`, `!rst`, `~rst`, `rst == 1'b0`, `1 != rst`... Devuelve el bit y su nivel activo.
fn reset_test(e: &Ir) -> Option<(SigId, u32, bool)> {
    if let Some((s, b)) = single_bit(e) {
        return Some((s, b, true));
    }
    match &e.kind {
        IrKind::Unary { op: UnaryOp::Not, arg } if e.width == 1 => reset_test(arg).map(|(s, b, l)| (s, b, !l)),
        IrKind::Binary { op: op @ (BinaryOp::Eq | BinaryOp::Ne), a, b } => {
            let (value, konst) = match (fold::as_const(a), fold::as_const(b)) {
                (Some(k), None) => (b, k),
                (None, Some(k)) => (a, k),
                _ => return None,
            };
            let bit = match &value.kind {
                IrKind::Resize { arg, signed: false } => arg,
                _ => value,
            };
            let (s, b) = single_bit(bit)?;
            let one = match konst.try_u64()? {
                0 => false,
                1 => true,
                _ => return None,
            };
            Some((s, b, one == (*op == BinaryOp::Eq)))
        }
        _ => None,
    }
}

fn has_memory(l: &LValue) -> bool {
    match l {
        LValue::Mem { .. } => true,
        LValue::Concat(v) => v.iter().any(has_memory),
        _ => false,
    }
}

fn lvalue_nodes(l: &LValue) -> usize {
    1 + match l {
        LValue::Sig { .. } => 0,
        LValue::Dyn { offset: e, .. } | LValue::Mem { addr: e, .. } => fold::size(e),
        LValue::Concat(v) => v.iter().map(lvalue_nodes).sum(),
    }
}

impl<'a, 's> Elab<'a, 's, '_> {
    // ---------------------------------------------------------------- destinos

    pub(super) fn lvalue(&mut self, scope: ScopeId, e: &Expr<'s>, w: Write) -> R<LValue> {
        match &e.kind {
            ExprKind::Ident(name) => self.target(scope, Ident { name, loc: e.loc }, &[], w),
            ExprKind::Select(id, sels) => self.target(scope, *id, sels, w),
            ExprKind::Concat(parts) => {
                self.enter(e.loc)?;
                let list: R<Vec<LValue>> = parts.iter().map(|p| self.lvalue(scope, p, w)).collect();
                self.depth -= 1;
                let lv = LValue::Concat(list?);
                if lv.width() > limits::MAX_WIDTH {
                    let msg = format!("destino de {} bits: el máximo es {}", lv.width(), limits::MAX_WIDTH);
                    return self.error("WIDTH_LIMIT", msg, e.loc);
                }
                Ok(lv)
            }
            _ => self.error("INVALID_LVALUE", "no se puede asignar a esta expresión: debe ser una señal", e.loc),
        }
    }

    fn target(&mut self, scope: ScopeId, id: Ident<'s>, sels: &[Select<'s>], w: Write) -> R<LValue> {
        self.tick(1, id.loc)?;
        match self.lookup(scope, id)?.0 {
            Entity::Var(sig) => {
                self.check_write(sig, id, w)?;
                let (left, right) = (self.vars[sig].left, self.vars[sig].right);
                let total = self.design.signals[sig].width;
                let sel = match sels {
                    [] => None,
                    [one] => Some(self.selection(scope, one, left, right, id)?),
                    _ => return self.error("UNSUPPORTED", format!("demasiados índices sobre '{}'", id.name), id.loc),
                };
                let (lv, lsb, width) = match sel {
                    None => (LValue::Sig { sig, lsb: 0, width: total }, 0, total),
                    Some(Selection::Static { lsb, width, below: 0, above: 0 }) => {
                        (LValue::Sig { sig, lsb, width }, lsb, width)
                    }
                    Some(Selection::Static { lsb, width, below, above }) => {
                        let msg = format!("la asignación se sale del rango [{left}:{right}] de '{}'", id.name);
                        if w == Write::Continuous {
                            return self.error("OUT_OF_RANGE", msg, id.loc);
                        }
                        self.diags.warn("OUT_OF_RANGE", msg + ": esos bits se descartan", id.loc);
                        let offset = Bits::from_u64(34, lsb as u64).sub(&Bits::from_u64(34, below as u64));
                        let lv = dynamic_target(sig, Ir::constant(offset), width, below > 0);
                        (lv, lsb, width - below - above)
                    }
                    Some(Selection::Dynamic { .. }) if w == Write::Continuous => {
                        let msg = "el índice del destino de un 'assign' debe ser constante";
                        return self.error("NOT_CONSTANT", msg, id.loc);
                    }
                    Some(Selection::Dynamic { offset, width, maybe_negative }) => {
                        (dynamic_target(sig, offset, width, maybe_negative), 0, total)
                    }
                };
                if w != Write::Initial {
                    self.mark_driver(sig, lsb, width, self.proc.driver, id.loc);
                    self.proc.writes.insert(sig);
                }
                Ok(lv)
            }
            Entity::Mem(mem) => self.memory_target(scope, mem, id, sels, w),
            Entity::Const(_) | Entity::Genvar => {
                self.error("INVALID_LVALUE", format!("'{}' es una constante: no se puede asignar", id.name), id.loc)
            }
            _ => self.error("INVALID_LVALUE", format!("'{}' no es una señal", id.name), id.loc),
        }
    }

    fn memory_target(&mut self, scope: ScopeId, mem: MemId, id: Ident<'s>, sels: &[Select<'s>], w: Write) -> R<LValue> {
        let [Select::Bit(index), rest @ ..] = sels else { return self.whole_memory(id) };
        if w == Write::Continuous {
            let msg = format!("'{}' es una memoria ('reg'): escríbela en un always @(posedge ...)", id.name);
            return self.error("ASSIGN_TO_REG", msg, id.loc);
        }
        if self.func_floor.is_some() {
            return self.error("UNSUPPORTED", "una función no puede escribir en una memoria", id.loc);
        }
        if w != Write::Initial {
            if !self.proc.seq {
                let msg = format!("la memoria '{}' solo se puede escribir en un always @(posedge ...)", id.name);
                return self.error("UNSUPPORTED", msg, id.loc);
            }
            let driver = self.mems[mem].driver;
            if driver != 0 && driver != self.proc.driver {
                self.multidriven(id.name.to_string(), true, driver, id.loc);
            }
            self.mems[mem].driver = self.proc.driver;
        }
        let addr = self.mem_addr(scope, mem, id, index)?;
        let (left, right) = (self.mems[mem].left, self.mems[mem].right);
        let total = self.design.memories[mem].width;
        let (lsb, width) = match rest {
            [] => (0, total),
            [one] => match self.selection(scope, one, left, right, id)? {
                Selection::Static { lsb, width, below: 0, above: 0 } => (lsb, width),
                Selection::Static { .. } => {
                    let msg = format!("la asignación se sale de las palabras de '{}'", id.name);
                    return self.error("OUT_OF_RANGE", msg, id.loc);
                }
                Selection::Dynamic { .. } => {
                    let msg = "la selección de bits de una palabra de memoria debe ser constante al escribir";
                    return self.error("UNSUPPORTED", msg, id.loc);
                }
            },
            _ => return self.error("UNSUPPORTED", format!("demasiados índices sobre '{}'", id.name), id.loc),
        };
        Ok(LValue::Mem { mem, addr, lsb, width })
    }

    fn check_write(&mut self, sig: SigId, id: Ident<'s>, w: Write) -> R<()> {
        let (kind, input) = (self.vars[sig].kind, self.vars[sig].dir == Some(PortDir::Input));
        if self.func_floor.is_some_and(|f| sig < f) {
            let msg = format!("una función no puede asignar la señal externa '{}'", id.name);
            return self.error("UNSUPPORTED", msg, id.loc);
        }
        match (w, kind) {
            (Write::Continuous, VarKind::Reg | VarKind::Integer) => {
                let msg = format!(
                    "'{}' es 'reg': no se le puede dar valor con 'assign' ni conectarlo a la salida de una instancia. Decláralo \
                     'wire', o asígnalo dentro de un 'always'",
                    id.name
                );
                self.error("ASSIGN_TO_REG", msg, id.loc)
            }
            (Write::Continuous, VarKind::Wire) => Ok(()),
            (_, VarKind::Wire) => {
                let msg = if input {
                    format!("'{}' es una entrada del módulo: no se puede asignar", id.name)
                } else {
                    format!("'{}' es 'wire' y no se puede asignar en un bloque: decláralo 'reg'", id.name)
                };
                self.error("ASSIGN_TO_WIRE", msg, id.loc)
            }
            _ if self.proc.loops.contains(&sig) => {
                let msg = format!("no se puede modificar la variable '{}' dentro de su propio bucle", id.name);
                self.error("UNSUPPORTED", msg, id.loc)
            }
            _ => {
                self.proc.bindings.retain(|b| b.0 != sig);
                Ok(())
            }
        }
    }

    // ---------------------------------------------------------------- always

    pub(super) fn always(&mut self, scope: ScopeId, sens: &Sensitivity<'s>, body: &Stmt<'s>, loc: Loc) -> R<()> {
        self.tick(1, loc)?;
        let driver = self.new_driver(loc);
        self.proc = Proc { driver, ..Proc::default() };
        let list: &[(Option<bool>, Expr<'s>)] = match sens {
            Sensitivity::Star => &[],
            Sensitivity::List(l) => l,
        };
        let edges: Vec<(bool, &Expr<'s>)> = list.iter().filter_map(|(k, e)| k.map(|k| (k, e))).collect();
        if edges.is_empty() {
            let mut out = Vec::new();
            self.elab_stmt(scope, body, &mut out)?;
            if let Sensitivity::List(l) = sens {
                self.check_sensitivity(scope, l, loc)?;
            }
            self.push_process(ProcessKind::Comb, out, loc);
            return Ok(());
        }
        self.proc.seq = true;
        if edges.len() != list.len() {
            let msg = "no se pueden mezclar flancos (posedge/negedge) y niveles en la misma lista de sensibilidad";
            return self.error("INVALID_SEQ", msg, loc);
        }
        match *edges.as_slice() {
            [(posedge, e)] => {
                let clock = self.edge(scope, e, posedge)?;
                let mut out = Vec::new();
                self.elab_stmt(scope, body, &mut out)?;
                self.push_process(ProcessKind::Seq { clock, async_reset: None }, out, loc);
                Ok(())
            }
            [(p0, e0), (p1, e1)] => {
                let edges = [self.edge(scope, e0, p0)?, self.edge(scope, e1, p1)?];
                self.async_process(scope, edges, body, loc)
            }
            _ => {
                let msg = "un biestable admite como mucho un reloj y un reset asíncrono en la lista de sensibilidad";
                self.error("INVALID_SEQ", msg, loc)
            }
        }
    }

    fn push_process(&mut self, mut kind: ProcessKind, body: Vec<IrStmt>, loc: Loc) {
        let mut body = IrStmt::Block(body);
        memorder::relax(&mut body);
        if let ProcessKind::Seq { async_reset: Some(r), .. } = &mut kind {
            memorder::relax(&mut r.body);
        }
        self.design.processes.push(Process { kind, body, loc });
    }

    fn edge(&mut self, scope: ScopeId, e: &Expr<'s>, posedge: bool) -> R<Edge> {
        let (ir, _) = self.elab_self(scope, e)?;
        match single_bit(&ir) {
            Some((sig, bit)) => Ok(Edge { sig, bit, posedge }),
            None => {
                let msg = if ir.width == 1 {
                    "posedge y negedge necesitan una señal, no una expresión: declárala antes (wire g = ...; y posedge \
                     g) o, mejor, usa un solo reloj con habilitación: always @(posedge clk) if (en) ..."
                        .to_string()
                } else {
                    format!("un flanco necesita una señal de 1 bit y esta tiene {}: elige uno, como clk[0]", ir.width)
                };
                self.error("INVALID_SEQ", msg, e.loc)
            }
        }
    }

    /// `always @(edge a or edge b) if (<a o b activo>) ... else ...`: decide cuál es el reset.
    fn async_process(&mut self, scope: ScopeId, edges: [Edge; 2], body: &Stmt<'s>, loc: Loc) -> R<()> {
        let (mut scope, mut body) = (scope, body);
        while let StmtKind::Block { stmts, .. } = &body.kind {
            let mut real = stmts.iter().filter(|s| !matches!(s.kind, StmtKind::Null));
            let (Some(only), None) = (real.next(), real.next()) else { break };
            scope = self.block_scope(scope, body)?;
            body = only;
        }
        let StmtKind::If { cond, then_s, else_s } = &body.kind else {
            let msg = "un biestable solo tiene un reloj: con dos flancos, uno debe ser un reset asíncrono y el bloque un único \
                       'if (reset) ... else ...'. Para detectar otra señal, muestréala con el reloj";
            return self.error("INVALID_SEQ", msg, body.loc);
        };
        let test = self.condition(scope, cond)?;
        let hit = reset_test(&test)
            .and_then(|(s, b, level)| edges.iter().position(|e| (e.sig, e.bit) == (s, b)).map(|i| (i, level)));
        let Some((reset, level)) = hit else {
            let msg = "el primer 'if' debe comprobar la señal de reset de la lista de sensibilidad (rst o !rst_n)";
            return self.error("INVALID_SEQ", msg, cond.loc);
        };
        let (clock, edge) = (edges[1 - reset], edges[reset]);
        if edge.posedge != level {
            let name = &self.design.signals[edge.sig].name;
            let name = name.rsplit('.').next().unwrap_or(name);
            let (have, test, want) = if level { ("negedge", "!", "posedge") } else { ("posedge", "", "negedge") };
            let msg = format!(
                "el bloque se dispara con '{have} {name}' pero el 'if' comprueba el nivel contrario: escribe 'if \
                 ({test}{name})', o '{want} {name}' en la lista"
            );
            return self.error("INVALID_SEQ", msg, cond.loc);
        }
        let (mut on, mut off) = (Vec::new(), Vec::new());
        let r1 = self.elab_stmt(scope, then_s, &mut on);
        self.proc.bindings.clear();
        let r2 = else_s.as_ref().map_or(Ok(()), |s| self.elab_stmt(scope, s, &mut off));
        r1.and(r2)?;
        let async_reset = Some(AsyncReset { edge, body: Box::new(IrStmt::Block(on)) });
        self.push_process(ProcessKind::Seq { clock, async_reset }, off, loc);
        Ok(())
    }

    fn check_sensitivity(&mut self, scope: ScopeId, list: &[(Option<bool>, Expr<'s>)], loc: Loc) -> R<()> {
        let mut listed = BTreeSet::new();
        let mut idle = false;
        for (_, e) in list {
            let id = match &e.kind {
                ExprKind::Ident(name) => Ident { name, loc: e.loc },
                ExprKind::Select(id, _) => *id,
                _ => return self.error("SYNTAX", "la lista de sensibilidad solo admite señales", e.loc),
            };
            if let Entity::Var(sig) = self.lookup(scope, id)?.0 {
                listed.insert(sig);
                if !self.proc.reads.contains(&sig) && !self.proc.writes.contains(&sig) {
                    idle = true;
                    let msg = format!(
                        "'{0}' está en la lista de sensibilidad pero el bloque no lo usa. Si es el reloj, falta el \
                         flanco: 'always @(posedge {0})'; tal como está, es lógica combinacional",
                        id.name
                    );
                    self.diags.warn("MISSING_EDGE", msg, e.loc);
                }
            }
        }
        if idle {
            return Ok(());
        }
        let missing: Vec<&str> = self
            .proc
            .reads
            .iter()
            .filter(|s| !listed.contains(s) && !self.proc.writes.contains(s) && !self.vars[**s].local)
            .map(|&s| self.design.signals[s].name.rsplit('.').next().unwrap_or(""))
            .take(20)
            .collect();
        if !missing.is_empty() {
            let msg = format!("faltan señales en la lista de sensibilidad ({}): se trata como @*", missing.join(", "));
            self.diags.warn("INCOMPLETE_SENS", msg, loc);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- sentencias

    /// Ámbito de un bloque; los que tienen nombre se crean la primera vez que se visitan.
    pub(super) fn block_scope(&mut self, scope: ScopeId, s: &Stmt<'s>) -> R<ScopeId> {
        let StmtKind::Block { name: Some(id), decls, .. } = &s.kind else { return Ok(scope) };
        if let Some(Entity::Block(inner, ptr)) = self.scopes[scope].names.get(id.name) {
            if std::ptr::eq(*ptr, s) {
                return Ok(*inner);
            }
        }
        let prefix = format!("{}{}.", self.scopes[scope].prefix, id.name);
        let inner = self.new_scope(Some(scope), prefix, id.loc)?;
        self.define(scope, *id, Entity::Block(inner, s))?;
        for d in decls {
            self.declare(inner, d, true)?;
            if let Some(init) = &d.init {
                self.decl_init(inner, d, init)?;
            }
        }
        Ok(inner)
    }

    fn elab_stmt(&mut self, scope: ScopeId, s: &Stmt<'s>, out: &mut Vec<IrStmt>) -> R<()> {
        self.enter(s.loc)?;
        let r = self.stmt_inner(scope, s, out);
        self.depth -= 1;
        r
    }

    fn count_statement(&mut self, loc: Loc) -> R<()> {
        self.statements += 1;
        if self.statements > limits::MAX_STATEMENTS {
            let msg = format!("más de {} sentencias tras desenrollar los bucles", limits::MAX_STATEMENTS);
            return self.limit(msg, loc);
        }
        Ok(())
    }

    fn stmt_inner(&mut self, scope: ScopeId, s: &Stmt<'s>, out: &mut Vec<IrStmt>) -> R<()> {
        self.count_statement(s.loc)?;
        match &s.kind {
            StmtKind::Null => Ok(()),
            StmtKind::Block { stmts, .. } => {
                let inner = self.block_scope(scope, s)?;
                let mut result = Ok(());
                for st in stmts {
                    result = result.and(self.elab_stmt(inner, st, out));
                    if self.diags.fatal {
                        break;
                    }
                }
                result
            }
            StmtKind::Assign { lhs, rhs, blocking } => self.assign_stmt(scope, lhs, rhs, *blocking, s.loc, out),
            StmtKind::If { cond, then_s, else_s } => self.if_stmt(scope, cond, then_s, else_s.as_deref(), s.loc, out),
            StmtKind::Case { kind, subject, arms, default } => {
                self.case_stmt(scope, *kind, subject, arms, default.as_deref(), s.loc, out)
            }
            StmtKind::For { header, body } => self.unroll(scope, header, body, s.loc, out),
        }
    }

    fn flush_pre(&mut self, out: &mut Vec<IrStmt>) {
        out.append(&mut self.proc.pre);
    }

    fn assign_stmt(
        &mut self,
        scope: ScopeId,
        lhs: &Expr<'s>,
        rhs: &Expr<'s>,
        blocking: bool,
        loc: Loc,
        out: &mut Vec<IrStmt>,
    ) -> R<()> {
        let kind = if blocking { Write::Blocking } else { Write::NonBlocking };
        if !blocking && self.func_floor.is_some() {
            return self.error("SYNTAX", "una función no puede contener asignaciones no bloqueantes '<='", loc);
        }
        // Se evalúa también el lado derecho aunque falle el destino, para dar ambos errores.
        let target = self.lvalue(scope, lhs, kind);
        let width = target.as_ref().map_or(limits::MAX_WIDTH, LValue::width);
        let value = self.assigned(scope, rhs, width, loc, None);
        let (lhs, rhs) = (target?, value?);
        self.flush_pre(out);
        let memory = has_memory(&lhs);
        if memory && blocking {
            if matches!(lhs, LValue::Concat(_)) {
                let msg = "una concatenación con palabras de memoria solo se puede asignar con '<='";
                return self.error("UNSUPPORTED", msg, loc);
            }
            let msg = "asignación bloqueante '=' a una memoria: usa '<=' para describir una RAM";
            self.diags.warn("MIXED_ASSIGN", msg, loc);
        } else if blocking == self.proc.seq && !self.proc.mixed_warned && !self.is_scratch(&lhs) {
            self.proc.mixed_warned = true;
            let msg = if blocking {
                "asignación bloqueante '=' en un bloque secuencial: usa '<=' para describir registros"
            } else {
                "asignación no bloqueante '<=' en un bloque combinacional: usa '='"
            };
            self.diags.warn("MIXED_ASSIGN", msg, loc);
        }
        self.count_nodes(fold::size(&rhs) + lvalue_nodes(&lhs), loc)?;
        out.push(IrStmt::Assign { lhs, rhs, blocking, loc });
        Ok(())
    }

    /// Variables auxiliares (locales o `integer`): asignarlas con `=` es normal en cualquier bloque.
    fn is_scratch(&self, l: &LValue) -> bool {
        match l {
            LValue::Sig { sig, .. } | LValue::Dyn { sig, .. } => {
                self.vars[*sig].local || self.vars[*sig].kind == VarKind::Integer
            }
            LValue::Mem { .. } => false,
            LValue::Concat(v) => v.iter().all(|l| self.is_scratch(l)),
        }
    }

    fn if_stmt(
        &mut self,
        scope: ScopeId,
        cond: &Expr<'s>,
        then_s: &Stmt<'s>,
        else_s: Option<&Stmt<'s>>,
        loc: Loc,
        out: &mut Vec<IrStmt>,
    ) -> R<()> {
        let cond = self.condition(scope, cond)?;
        self.flush_pre(out);
        if let Some(c) = fold::as_const(&cond) {
            let taken = if c.is_zero() { else_s } else { Some(then_s) };
            return taken.map_or(Ok(()), |s| self.elab_stmt(scope, s, out));
        }
        self.count_nodes(fold::size(&cond), loc)?;
        let start = self.proc.bindings.clone();
        let (mut on, mut off) = (Vec::new(), Vec::new());
        let r1 = self.elab_stmt(scope, then_s, &mut on);
        let after_then = std::mem::replace(&mut self.proc.bindings, start);
        let r2 = else_s.map_or(Ok(()), |s| self.elab_stmt(scope, s, &mut off));
        self.proc.bindings.retain(|b| after_then.contains(b));
        r1.and(r2)?;
        let else_s = (!off.is_empty()).then(|| Box::new(IrStmt::Block(off)));
        out.push(IrStmt::If { cond, then_s: Box::new(IrStmt::Block(on)), else_s, loc });
        Ok(())
    }

    /// Elabora sujeto y patrones con un tipo común, como exige el estándar.
    pub(super) fn case_values(
        &mut self,
        scope: ScopeId,
        kind: CaseKind,
        subject: &Expr<'s>,
        arms: &[CaseArm<'s>],
    ) -> R<(Ir, Vec<Vec<CasePattern>>)> {
        let mut ty = self.type_of(scope, subject)?;
        for p in arms.iter().flat_map(|a| &a.patterns) {
            let t = self.type_of(scope, p)?;
            ty = Ty { width: ty.width.max(t.width), signed: ty.signed && t.signed };
        }
        let subject = self.elab(scope, subject, ty)?;
        let mut all = Vec::with_capacity(arms.len());
        for a in arms {
            let mut list = Vec::with_capacity(a.patterns.len());
            for p in &a.patterns {
                let wild = if kind == CaseKind::Wild { self.wild_bits(scope, p) } else { None };
                let saved = std::mem::replace(&mut self.wild_ok, wild.is_some());
                let value = self.elab(scope, p, ty);
                self.wild_ok = saved;
                let mask = wild.map(|w| w.resize(ty.width, false).not());
                let value = value?;
                self.count_nodes(fold::size(&value), p.loc)?;
                list.push(CasePattern { value, mask });
            }
            all.push(list);
        }
        Ok((subject, all))
    }

    /// Dos ramas con el mismo valor: la segunda no se ejecuta nunca.
    fn warn_repeated(&mut self, arms: &[CaseArm<'s>], patterns: &[Vec<CasePattern>]) {
        let mut seen: HashMap<(&Bits, &Option<Bits>), u32> = HashMap::new();
        let locs = arms.iter().flat_map(|a| a.patterns.iter().map(|p| p.loc));
        for (p, loc) in patterns.iter().flatten().zip(locs) {
            let Some(value) = fold::as_const(&p.value) else { continue };
            if let Some(line) = seen.insert((value, &p.mask), loc.line) {
                let msg = format!("este valor ya está en la rama de la línea {line}, que es la que se ejecuta");
                self.diags.warn("CASE_REPEATED", msg, loc);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn case_stmt(
        &mut self,
        scope: ScopeId,
        kind: CaseKind,
        subject: &Expr<'s>,
        arms: &[CaseArm<'s>],
        default: Option<&Stmt<'s>>,
        loc: Loc,
        out: &mut Vec<IrStmt>,
    ) -> R<()> {
        let (subject, patterns) = self.case_values(scope, kind, subject, arms)?;
        self.warn_repeated(arms, &patterns);
        self.flush_pre(out);
        if let Some(hit) = static_arm(&subject, &patterns) {
            let taken = hit.and_then(|i| arms.get(i)).map(|a| &a.body).or(default);
            return taken.map_or(Ok(()), |s| self.elab_stmt(scope, s, out));
        }
        self.count_nodes(fold::size(&subject), loc)?;
        let start = self.proc.bindings.clone();
        let mut common = if default.is_none() { Some(start.clone()) } else { None };
        let mut result = Ok(());
        let mut ir_arms = Vec::with_capacity(arms.len());
        let mut ir_default = None;
        let bodies = arms.iter().map(|a| &a.body).zip(patterns.into_iter().map(Some));
        for (body, patterns) in bodies.chain(default.map(|d| (d, None))) {
            self.proc.bindings.clone_from(&start);
            let mut list = Vec::new();
            result = result.and(self.elab_stmt(scope, body, &mut list));
            if self.diags.fatal {
                return Err(Reported);
            }
            let after = std::mem::take(&mut self.proc.bindings);
            match &mut common {
                Some(c) => c.retain(|b| after.contains(b)),
                None => common = Some(after),
            }
            match patterns {
                Some(patterns) => ir_arms.push(IrArm { patterns, body: IrStmt::Block(list) }),
                None => ir_default = Some(Box::new(IrStmt::Block(list))),
            }
        }
        self.proc.bindings = common.unwrap_or(start);
        result?;
        out.push(IrStmt::Case { subject, arms: ir_arms, default: ir_default, loc });
        Ok(())
    }

    fn unroll(&mut self, scope: ScopeId, h: &ForHeader<'s>, body: &Stmt<'s>, loc: Loc, out: &mut Vec<IrStmt>) -> R<()> {
        let sig = self.loop_variable(scope, h)?;
        self.check_write(sig, h.var, Write::Blocking)?;
        self.vars[sig].is_loop = true;
        self.vars[sig].read = true;
        let width = self.design.signals[sig].width;
        let mut next = &h.init;
        self.proc.loops.push(sig);
        let r = loop {
            let step = self.eval_const(scope, next, width).and_then(|(v, signed)| {
                self.proc.bindings.retain(|b| b.0 != sig);
                self.proc.bindings.push((sig, v.resize(width, signed)));
                self.count_statement(loc)?;
                Ok(!self.eval_const(scope, &h.cond, 0)?.0.is_zero())
            });
            match step {
                Ok(true) => {}
                Ok(false) => break Ok(()),
                Err(e) => break Err(e),
            }
            if let Err(e) = self.elab_stmt(scope, body, out) {
                break Err(e);
            }
            next = &h.step;
        };
        self.proc.loops.pop();
        r
    }

    pub(super) fn loop_variable(&mut self, scope: ScopeId, h: &ForHeader<'s>) -> R<SigId> {
        match self.lookup(scope, h.var)?.0 {
            Entity::Var(sig) => Ok(sig),
            _ => {
                let msg = format!("la variable del bucle '{}' debe declararse 'integer' o 'reg'", h.var.name);
                self.error("INVALID_LVALUE", msg, h.var.loc)
            }
        }
    }

    // ---------------------------------------------------------------- funciones

    fn function(&mut self, scope: ScopeId, id: Ident<'s>, args: usize) -> R<(&'a Function<'s>, ScopeId)> {
        let (mut ent, mut home) = self.lookup(scope, id)?;
        // Dentro de la función su nombre designa el resultado; una llamada busca más afuera.
        while let (Entity::Var(_), Some(parent)) = (&ent, self.scopes[home].parent) {
            (ent, home) = self.lookup(parent, id)?;
        }
        let Entity::Func(f) = ent else {
            return self.error("UNDECLARED", format!("'{}' no es una función", id.name), id.loc);
        };
        let inputs = f.decls.iter().filter(|d| d.dir.is_some()).count();
        if inputs != args {
            let msg = format!("la función '{}' necesita {inputs} argumentos y recibe {args}", id.name);
            return self.error("SYNTAX", msg, id.loc);
        }
        Ok((f, home))
    }

    fn decl_width(&mut self, scope: ScopeId, d: &Decl<'s>) -> R<u32> {
        match (&d.range, d.kind) {
            (_, VarKind::Integer) => Ok(32),
            (Some(r), _) => self.bounds(scope, r, d.name.loc).map(|(l, r)| l.abs_diff(r) as u32 + 1),
            (None, _) => Ok(1),
        }
    }

    pub(super) fn call_type(&mut self, scope: ScopeId, id: Ident<'s>, args: usize) -> R<Ty> {
        let (f, home) = self.function(scope, id, args)?;
        let width = self.decl_width(home, &f.result)?;
        Ok(Ty { width, signed: f.result.signed || f.result.kind == VarKind::Integer })
    }

    pub(super) fn call(&mut self, scope: ScopeId, id: Ident<'s>, args: &[Expr<'s>]) -> R<Ir> {
        let (f, home) = self.function(scope, id, args.len())?;
        let mut values = Vec::with_capacity(args.len());
        for (d, a) in f.decls.iter().filter(|d| d.dir.is_some()).zip(args) {
            let width = self.decl_width(home, d)?;
            values.push(self.assigned(scope, a, width, a.loc, None)?);
        }
        self.enter(id.loc)?;
        let constant: Option<Vec<Bits>> = values.iter().map(|v| fold::as_const(v).cloned()).collect();
        let done = match constant {
            Some(consts) => self.call_const(f, home, &consts, id.loc).transpose(),
            None => None,
        };
        let r = done.unwrap_or_else(|| self.call_inline(f, home, values, id.loc));
        self.depth -= 1;
        r
    }

    /// Crea el ámbito de una llamada con su resultado, entradas y variables locales.
    pub(super) fn call_scope(&mut self, f: &'a Function<'s>, home: ScopeId) -> R<(ScopeId, SigId, Vec<SigId>)> {
        self.calls += 1;
        let prefix = format!("{}{}${}.", self.scopes[home].prefix, f.name.name, self.calls);
        let scope = self.new_scope(Some(home), prefix, f.name.loc)?;
        let result = self.vars.len();
        self.declare(scope, &f.result, true)?;
        let mut inputs = Vec::new();
        for d in &f.decls {
            let sig = self.vars.len();
            self.declare(scope, d, true)?;
            if self.vars.len() == sig {
                return Err(Reported); // declaración errónea, ya notificada
            }
            if d.dir.is_some() {
                inputs.push(sig);
            }
        }
        if self.vars.len() == result {
            return Err(Reported);
        }
        Ok((scope, result, inputs))
    }

    /// Expande la función como asignaciones bloqueantes a variables propias, antes de la sentencia
    /// que la usa.
    fn call_inline(&mut self, f: &'a Function<'s>, home: ScopeId, args: Vec<Ir>, loc: Loc) -> R<Ir> {
        let mut out = std::mem::take(&mut self.proc.pre);
        let floor = self.vars.len();
        let (scope, result, inputs) = self.call_scope(f, home)?;
        let mut values: BTreeMap<SigId, Ir> = inputs.into_iter().zip(args).collect();
        for sig in floor..self.vars.len() {
            let width = self.design.signals[sig].width;
            let rhs = values.remove(&sig).unwrap_or_else(|| Ir::constant(Bits::zero(width)));
            self.count_nodes(fold::size(&rhs) + 1, loc)?;
            self.mark_driver(sig, 0, width, self.proc.driver, loc);
            out.push(IrStmt::Assign { lhs: LValue::Sig { sig, lsb: 0, width }, rhs, blocking: true, loc });
        }
        let saved = self.func_floor.replace(floor);
        let r = self.elab_stmt(scope, &f.body, &mut out);
        self.func_floor = saved;
        self.proc.pre = out;
        r?;
        Ok(Ir::signal(result, self.design.signals[result].width))
    }
}

/// Con sujeto y patrones constantes decide la rama en elaboración: `Some(None)` = ninguna coincide.
pub(super) fn static_arm(subject: &Ir, patterns: &[Vec<CasePattern>]) -> Option<Option<usize>> {
    let subject = fold::as_const(subject)?;
    let mut hit = None;
    for (i, arm) in patterns.iter().enumerate() {
        for p in arm {
            let diff = subject.xor(fold::as_const(&p.value)?);
            let diff = p.mask.as_ref().map_or(diff.clone(), |m| diff.and(m));
            if diff.is_zero() && hit.is_none() {
                hit = Some(i);
            }
        }
    }
    Some(hit)
}

/// Destino dinámico. Si puede empezar por debajo del bit 0 se escribe bit a bit, para que los
/// bits que sí caen dentro no se pierdan.
fn dynamic_target(sig: SigId, offset: Ir, width: u32, maybe_negative: bool) -> LValue {
    if !maybe_negative || width == 1 {
        return LValue::Dyn { sig, offset, width };
    }
    let bit = |i: u32| {
        let k = Ir::constant(Bits::from_u64(offset.width, i as u64));
        LValue::Dyn { sig, offset: fold::binary(BinaryOp::Add, offset.clone(), k), width: 1 }
    };
    LValue::Concat((0..width).rev().map(bit).collect())
}
