//! Expresiones: reglas de ancho y signo del IEEE 1364-2001 (§4.4 y §4.5).
//!
//! `type_of` calcula el tipo autodeterminado; `elab` recibe el tipo impuesto por el contexto y lo
//! propaga hasta los operandos hoja, donde se extiende **antes** de operar.

use super::*;
use crate::design::{addr_bits, BinaryOp, Expr as Ir, ExprKind as IrKind, UnaryOp};

/// Selección de bits de un vector, ya normalizada a desplazamientos desde el bit 0.
pub(super) enum Selection {
    Static {
        lsb: u32,
        width: u32,
        /// Bits por debajo y por encima del vector en una selección parcialmente fuera.
        below: u32,
        above: u32,
    },
    Dynamic {
        offset: Ir,
        width: u32,
        maybe_negative: bool,
    },
}

/// Vector sobre el que se aplica una selección.
struct Base {
    left: i64,
    right: i64,
    signed: bool,
}

impl Base {
    fn width(&self) -> u32 {
        self.left.abs_diff(self.right) as u32 + 1
    }
}

fn is_context_binary(op: BinOp) -> Option<BinaryOp> {
    Some(match op {
        BinOp::Add => BinaryOp::Add,
        BinOp::Sub => BinaryOp::Sub,
        BinOp::Mul => BinaryOp::Mul,
        BinOp::And => BinaryOp::And,
        BinOp::Or => BinaryOp::Or,
        BinOp::Xor => BinaryOp::Xor,
        _ => return None,
    })
}

/// Operador de comparación sin signo y con signo.
fn comparison(op: BinOp) -> Option<(BinaryOp, BinaryOp)> {
    Some(match op {
        BinOp::Eq => (BinaryOp::Eq, BinaryOp::Eq),
        BinOp::Ne => (BinaryOp::Ne, BinaryOp::Ne),
        BinOp::Lt => (BinaryOp::Lt, BinaryOp::LtS),
        BinOp::Le => (BinaryOp::Le, BinaryOp::LeS),
        BinOp::Gt => (BinaryOp::Gt, BinaryOp::GtS),
        BinOp::Ge => (BinaryOp::Ge, BinaryOp::GeS),
        _ => return None,
    })
}

fn unify(a: Ty, b: Ty) -> Ty {
    Ty { width: a.width.max(b.width), signed: a.signed && b.signed }
}

const BIT: Ty = Ty { width: 1, signed: false };

impl<'s> Elab<'_, 's, '_> {
    // ---------------------------------------------------------------- tipos

    pub(super) fn type_of(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<Ty> {
        self.enter(e.loc)?;
        let r = self.type_inner(scope, e);
        self.depth -= 1;
        r
    }

    fn type_inner(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<Ty> {
        match &e.kind {
            ExprKind::Num(l) => Ok(Ty { width: l.value.width(), signed: l.signed }),
            ExprKind::Ident(name) => {
                let (base, _) = self.base(scope, Ident { name, loc: e.loc }, &[])?;
                Ok(Ty { width: base.width(), signed: base.signed })
            }
            ExprKind::Select(id, sels) => {
                let (base, rest) = self.base(scope, *id, sels)?;
                match rest {
                    None => Ok(Ty { width: base.width(), signed: base.signed }),
                    Some(s) => Ok(Ty { width: self.select_width(scope, s, id.loc)?, signed: false }),
                }
            }
            ExprKind::Unary(op, a) => match op {
                UnOp::Plus | UnOp::Neg | UnOp::Not => self.type_of(scope, a),
                _ => Ok(BIT),
            },
            ExprKind::Binary(op, a, b) => match op {
                BinOp::LogAnd | BinOp::LogOr => Ok(BIT),
                _ if comparison(*op).is_some() => Ok(BIT),
                BinOp::Shl | BinOp::Shr | BinOp::Sshr | BinOp::Pow => self.type_of(scope, a),
                _ => Ok(unify(self.type_of(scope, a)?, self.type_of(scope, b)?)),
            },
            ExprKind::Ternary(t) => Ok(unify(self.type_of(scope, &t[1])?, self.type_of(scope, &t[2])?)),
            ExprKind::Concat(parts) => {
                let width = self.parts_width(scope, parts)?;
                self.checked_width(width, e.loc)
            }
            ExprKind::Repl(count, parts) => {
                let n = self.repl_count(scope, count)?;
                let width = self.parts_width(scope, parts)?;
                self.checked_width(n.saturating_mul(width), e.loc)
            }
            ExprKind::Call(name, args) => self.call_type(scope, Ident { name, loc: e.loc }, args.len()),
            ExprKind::SysCall(name, args) => match (*name, args.as_slice()) {
                ("$signed" | "$unsigned", [a]) => {
                    Ok(Ty { width: self.type_of(scope, a)?.width, signed: *name == "$signed" })
                }
                ("$clog2", [_]) => Ok(Ty { width: 32, signed: true }),
                ("$signed" | "$unsigned" | "$clog2", _) => {
                    self.error("SYNTAX", format!("'{name}' necesita exactamente un argumento"), e.loc)
                }
                _ => self.error("UNSUPPORTED", format!("la función del sistema '{name}' no está soportada"), e.loc),
            },
        }
    }

    fn checked_width(&mut self, width: u64, loc: Loc) -> R<Ty> {
        if width > limits::MAX_WIDTH as u64 {
            let msg = format!("expresión de {width} bits: el máximo es {}", limits::MAX_WIDTH);
            return self.error("WIDTH_LIMIT", msg, loc);
        }
        if width == 0 {
            return self.error("SYNTAX", "una replicación de 0 veces solo es válida junto a otros operandos", loc);
        }
        Ok(Ty { width: width as u32, signed: false })
    }

    /// Una replicación `{0{x}}` dentro de una concatenación desaparece.
    fn is_empty_repl(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<bool> {
        match &e.kind {
            ExprKind::Repl(count, _) => Ok(self.repl_count(scope, count)? == 0),
            _ => Ok(false),
        }
    }

    fn parts_width(&mut self, scope: ScopeId, parts: &[Expr<'s>]) -> R<u64> {
        let mut width = 0u64;
        for p in parts {
            if matches!(&p.kind, ExprKind::Num(l) if !l.sized) {
                let msg = "constante sin tamaño dentro de una concatenación: indica los bits, p. ej. 1'b0";
                return self.error("UNSIZED_CONCAT", msg, p.loc);
            }
            if !self.is_empty_repl(scope, p)? {
                width += self.type_of(scope, p)?.width as u64;
            }
        }
        Ok(width)
    }

    fn repl_count(&mut self, scope: ScopeId, count: &Expr<'s>) -> R<u64> {
        match self.const_int(scope, count)? {
            n @ 0.. => Ok(n as u64),
            n => self.error("SYNTAX", format!("número de repeticiones negativo ({n})"), count.loc),
        }
    }

    /// Resuelve un nombre con sus selecciones. Devuelve el vector base (la palabra, si es una
    /// memoria) y la selección de bits que quede por aplicar.
    fn base<'e>(&mut self, scope: ScopeId, id: Ident<'s>, sels: &'e [Select<'s>]) -> R<(Base, Option<&'e Select<'s>>)> {
        let (base, rest) = match self.lookup(scope, id)?.0 {
            Entity::Var(sig) => {
                let v = &self.vars[sig];
                (Base { left: v.left, right: v.right, signed: v.signed }, sels)
            }
            Entity::Const(c) => (Base { left: c.left, right: c.right, signed: c.signed }, sels),
            Entity::Mem(m) => {
                let v = &self.mems[m];
                let base = Base { left: v.left, right: v.right, signed: v.signed };
                match sels {
                    [Select::Bit(_), rest @ ..] => (base, rest),
                    _ => return self.whole_memory(id),
                }
            }
            Entity::Genvar => {
                let msg = format!("la genvar '{}' solo tiene valor dentro de su bucle de generate", id.name);
                return self.error("UNDECLARED", msg, id.loc);
            }
            Entity::Func(_) => {
                return self.error("SYNTAX", format!("a la función '{}' le faltan los argumentos", id.name), id.loc)
            }
            Entity::Block(..) | Entity::Other | Entity::Broken => {
                return self.error("UNDECLARED", format!("'{}' no es una señal", id.name), id.loc)
            }
        };
        match rest {
            [] => Ok((base, None)),
            [one] => Ok((base, Some(one))),
            _ => self.error("UNSUPPORTED", format!("demasiados índices sobre '{}'", id.name), id.loc),
        }
    }

    pub(super) fn whole_memory<T>(&mut self, id: Ident<'s>) -> R<T> {
        let msg = format!("'{0}' es una memoria: solo se puede acceder a sus palabras, p. ej. {0}[i]", id.name);
        self.error("MEM_NO_INDEX", msg, id.loc)
    }

    fn select_width(&mut self, scope: ScopeId, s: &Select<'s>, loc: Loc) -> R<u32> {
        let width = match s {
            Select::Bit(_) => 1,
            Select::Part(a, b) => self.const_int(scope, a)?.abs_diff(self.const_int(scope, b)?) + 1,
            Select::Up(_, w) | Select::Down(_, w) => match self.const_int(scope, w)? {
                w @ 1.. => w as u64,
                w => return self.error("SYNTAX", format!("el ancho de una selección no puede ser {w}"), loc),
            },
        };
        self.checked_width(width, loc).map(|t| t.width)
    }

    // ---------------------------------------------------------------- evaluación constante

    /// Evalúa una expresión constante en un contexto de al menos `width` bits.
    pub(super) fn eval_const(&mut self, scope: ScopeId, e: &Expr<'s>, width: u32) -> R<(Bits, bool)> {
        let saved = self.mode;
        if saved == Mode::Run {
            self.mode = PURE;
        }
        let r = self.type_of(scope, e).and_then(|t| {
            let ty = Ty { width: t.width.max(width), signed: t.signed };
            self.eval_as(scope, e, ty)
        });
        self.mode = saved;
        r
    }

    pub(super) fn eval_as(&mut self, scope: ScopeId, e: &Expr<'s>, ty: Ty) -> R<(Bits, bool)> {
        let saved = self.mode;
        if saved == Mode::Run {
            self.mode = PURE;
        }
        let r = self.elab(scope, e, ty);
        self.mode = saved;
        match r?.kind {
            IrKind::Const(b) => Ok((b, ty.signed)),
            _ => self.not_constant("la expresión", e.loc),
        }
    }

    pub(super) fn not_constant<T>(&mut self, what: &str, loc: Loc) -> R<T> {
        self.not_const = true;
        self.error("NOT_CONSTANT", format!("{what} no es constante y aquí hace falta un valor constante"), loc)
    }

    /// Índice constante fuera de rango. Dentro de una función evaluada con argumentos constantes el valor
    /// puede venir de una variable: se reintenta expandiéndola como lógica, donde ese índice es dinámico.
    fn bad_index<T>(&mut self, msg: String, loc: Loc) -> R<T> {
        self.not_const |= self.func_floor.is_some();
        self.error("OUT_OF_RANGE", msg, loc)
    }

    /// Valor como `integer` de Verilog (32 bits con signo).
    pub(super) fn eval_integer(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<Bits> {
        let (v, signed) = self.eval_const(scope, e, 32)?;
        Ok(v.resize(32, signed))
    }

    /// Entero para rangos, anchos y repeticiones (|valor| < 2^31).
    pub(super) fn const_int(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<i64> {
        let (v, signed) = self.eval_const(scope, e, 0)?;
        match fold::to_int(&v, signed).filter(|v| v.unsigned_abs() < 1 << 31) {
            Some(v) => Ok(v),
            None => self.error("WIDTH_LIMIT", "valor demasiado grande para un rango o ancho", e.loc),
        }
    }

    /// Bits `x`/`z`/`?` de un patrón, si es una constante (o concatenación de constantes) que los tenga.
    pub(super) fn wild_bits(&mut self, scope: ScopeId, e: &Expr<'s>) -> Option<Bits> {
        match &e.kind {
            ExprKind::Num(l) => l.wild.clone(),
            ExprKind::Ident(name) => match self.find(scope, name)?.0 {
                Entity::Const(c) => c.wild.clone(),
                _ => None,
            },
            ExprKind::Concat(parts) => {
                let mut acc: Option<Bits> = None;
                let mut any = false;
                for p in parts {
                    let width = match &p.kind {
                        ExprKind::Num(l) => l.value.width(),
                        _ => self.type_of(scope, p).ok()?.width,
                    };
                    let wild = self.wild_bits(scope, p);
                    any |= wild.is_some();
                    let bits = wild.unwrap_or_else(|| Bits::zero(width));
                    acc = Some(acc.map_or(bits.clone(), |a| Bits::concat(&a, &bits)));
                    if acc.as_ref().is_some_and(|a| a.width() > limits::MAX_WIDTH) {
                        return None;
                    }
                }
                acc.filter(|_| any)
            }
            _ => None,
        }
    }

    // ---------------------------------------------------------------- elaboración

    /// Expresión autodeterminada, con su signo.
    pub(super) fn elab_self(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<(Ir, bool)> {
        let ty = self.type_of(scope, e)?;
        Ok((self.elab(scope, e, ty)?, ty.signed))
    }

    /// Lado derecho de una asignación a `width` bits, con el aviso de truncamiento. `port` es la entrada
    /// del submódulo a la que se conecta, si es el caso.
    pub(super) fn assigned(
        &mut self,
        scope: ScopeId,
        e: &Expr<'s>,
        width: u32,
        loc: Loc,
        port: Option<SigId>,
    ) -> R<Ir> {
        let t = self.type_of(scope, e)?;
        // Como Yosys e Icarus: el puerto no da contexto a la expresión, solo extiende su resultado.
        let context = if port.is_some() { t.width } else { t.width.max(width) };
        let ir = self.elab(scope, e, Ty { width: context, signed: t.signed })?;
        if let Some(b) = fold::as_const(&ir) {
            let b = b.clone();
            self.warn_const_width(&b, width, loc);
        } else if self.mode == Mode::Run {
            self.warn_logical(scope, e, width, loc)?;
            let have = self.lint_width(scope, e);
            if have > width {
                let msg = format!("la expresión tiene {have} bits y el destino {width}: se pierden los bits altos");
                self.diags.warn("WIDTH_MISMATCH", msg, loc);
            } else if let Some(sig) = port.filter(|_| have < width && t.width < width) {
                let name = &self.design.signals[sig].name;
                let msg =
                    format!("la entrada '{name}' tiene {width} bits y se conecta a {have}: los bits altos se rellenan");
                self.diags.warn("WIDTH_MISMATCH", msg, loc);
            }
        }
        Ok(fold::resize(ir, width, t.signed))
    }

    /// `y = !a` o `y = a && b` entre vectores: casi siempre se quería `~a` o `a & b`.
    fn warn_logical(&mut self, scope: ScopeId, e: &Expr<'s>, width: u32, loc: Loc) -> R<()> {
        let (operands, used, bitwise): (&[_], _, _) = match &e.kind {
            ExprKind::Unary(UnOp::LogNot, a) => (&[a], "!", "~"),
            ExprKind::Binary(BinOp::LogAnd, a, b) => (&[a, b], "&&", "&"),
            ExprKind::Binary(BinOp::LogOr, a, b) => (&[a, b], "||", "|"),
            _ => return Ok(()),
        };
        for a in operands {
            if width == 1 || self.type_of(scope, a)?.width != width {
                return Ok(());
            }
        }
        let msg = format!(
            "'{used}' da un solo bit (verdadero o falso) y el destino tiene {width}: para operar bit a bit usa '{bitwise}'"
        );
        self.diags.warn("LOGICAL_OP", msg, loc);
        Ok(())
    }

    /// Avisa si una constante pierde información al truncarse (ni con signo ni sin él cabe).
    pub(super) fn warn_const_width(&mut self, b: &Bits, width: u32, loc: Loc) {
        if b.width() > width {
            let low = b.resize(width, false);
            if low.resize(b.width(), false) != *b && low.resize(b.width(), true) != *b {
                self.diags.warn("WIDTH_MISMATCH", format!("la constante no cabe en {width} bits y se trunca"), loc);
            }
        }
    }

    /// Ancho efectivo para los avisos: las constantes sin tamaño cuentan solo los bits de su valor,
    /// de modo que `cnt + 1` tiene el ancho de `cnt`.
    fn lint_width(&mut self, scope: ScopeId, e: &Expr<'s>) -> u32 {
        let value_width = |b: &Bits| if b.msb() { 1 } else { fold::bits_for(b.to_u64()) };
        match &e.kind {
            ExprKind::Num(l) if !l.sized => value_width(&l.value),
            ExprKind::Ident(name) => match self.find(scope, name) {
                Some((Entity::Const(c), _)) if c.loose => value_width(&c.value),
                Some((Entity::Var(sig), _)) => match self.proc.bindings.iter().find(|b| b.0 == sig) {
                    Some((_, v)) => value_width(v),
                    None => self.design.signals[sig].width,
                },
                Some((Entity::Const(c), _)) => c.value.width(),
                _ => 1,
            },
            ExprKind::Unary(UnOp::Plus | UnOp::Neg | UnOp::Not, a) => self.lint_width(scope, a),
            ExprKind::Binary(op, a, b) => match op {
                BinOp::Mod => {
                    let divisor = match self.small_const(scope, b) {
                        Some(d @ 1..) => fold::bits_for(d - 1),
                        _ => self.lint_width(scope, b),
                    };
                    self.lint_width(scope, a).min(divisor)
                }
                BinOp::Div => {
                    let width = self.lint_width(scope, a);
                    match self.small_const(scope, b) {
                        Some(d @ 1..) if width < 64 => fold::bits_for(((1 << width) - 1) / d),
                        _ => width,
                    }
                }
                BinOp::Shl | BinOp::Shr | BinOp::Sshr | BinOp::Pow => self.lint_width(scope, a),
                BinOp::LogAnd | BinOp::LogOr => 1,
                _ if comparison(*op).is_some() => 1,
                _ => self.lint_width(scope, a).max(self.lint_width(scope, b)),
            },
            ExprKind::Ternary(t) => self.lint_width(scope, &t[1]).max(self.lint_width(scope, &t[2])),
            ExprKind::SysCall("$clog2", _) => 1,
            ExprKind::SysCall("$signed" | "$unsigned", args) => args.first().map_or(1, |a| self.lint_width(scope, a)),
            _ => self.type_of(scope, e).map_or(1, |t| t.width),
        }
    }

    /// Valor de un literal o parámetro.
    fn small_const(&self, scope: ScopeId, e: &Expr<'s>) -> Option<u64> {
        match &e.kind {
            ExprKind::Num(l) => l.value.try_u64(),
            ExprKind::Ident(name) => match self.find(scope, name)?.0 {
                Entity::Const(c) => c.value.try_u64(),
                _ => None,
            },
            _ => None,
        }
    }

    /// Condición de 1 bit (`|e` si es un vector).
    pub(super) fn condition(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<Ir> {
        Ok(fold::unary(UnaryOp::RedOr, self.elab_self(scope, e)?.0))
    }

    /// Elabora `e` con el tipo impuesto por el contexto (`ty.width >=` ancho propio).
    pub(super) fn elab(&mut self, scope: ScopeId, e: &Expr<'s>, ty: Ty) -> R<Ir> {
        self.enter(e.loc)?;
        self.tick(ty.width as usize / WIDE, e.loc)?;
        let r = match &e.kind {
            ExprKind::Unary(op @ (UnOp::Plus | UnOp::Neg | UnOp::Not), a) => {
                self.elab(scope, a, ty).map(|a| match op {
                    UnOp::Neg => fold::unary(UnaryOp::Neg, a),
                    UnOp::Not => fold::unary(UnaryOp::Not, a),
                    _ => a,
                })
            }
            ExprKind::Binary(op, a, b) => self.elab_binary(scope, *op, a, b, ty, e.loc),
            ExprKind::Ternary(t) => self.elab_ternary(scope, t, ty),
            _ => self.elab_leaf(scope, e).map(|leaf| fold::resize(leaf, ty.width, ty.signed)),
        };
        self.depth -= 1;
        r
    }

    fn elab_ternary(&mut self, scope: ScopeId, t: &[Expr<'s>; 3], ty: Ty) -> R<Ir> {
        let cond = self.condition(scope, &t[0])?;
        // Con condición constante la otra rama puede tener índices fuera de rango: no se elabora.
        match fold::as_const(&cond) {
            Some(c) => {
                let (taken, skipped) = if c.is_zero() { (&t[2], &t[1]) } else { (&t[1], &t[2]) };
                self.mark_read(scope, skipped)?;
                self.elab(scope, taken, ty)
            }
            None => {
                let a = self.elab(scope, &t[1], ty)?;
                let b = self.elab(scope, &t[2], ty)?;
                Ok(fold::mux(cond, a, b))
            }
        }
    }

    /// Da por leídas las señales de una rama que un parámetro descarta: no merecen un aviso `UNUSED`.
    fn mark_read(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<()> {
        self.enter(e.loc)?;
        self.tick(1, e.loc)?;
        let mut name = None;
        let children: Vec<&Expr<'s>> = match &e.kind {
            ExprKind::Num(_) => Vec::new(),
            ExprKind::Ident(n) => {
                name = Some(*n);
                Vec::new()
            }
            ExprKind::Select(id, sels) => {
                name = Some(id.name);
                let mut parts = Vec::new();
                for s in sels {
                    match s {
                        Select::Bit(a) => parts.push(a),
                        Select::Part(a, b) | Select::Up(a, b) | Select::Down(a, b) => parts.extend([a, b]),
                    }
                }
                parts
            }
            ExprKind::Unary(_, a) => vec![a],
            ExprKind::Binary(_, a, b) => vec![a, b],
            ExprKind::Ternary(t) => t.iter().collect(),
            ExprKind::Concat(v) | ExprKind::Repl(_, v) | ExprKind::Call(_, v) | ExprKind::SysCall(_, v) => {
                v.iter().collect()
            }
        };
        match name.and_then(|n| self.find(scope, n)) {
            Some((Entity::Var(s), _)) => self.vars[s].read = true,
            Some((Entity::Mem(m), _)) => self.mems[m].read = true,
            _ => {}
        }
        for c in children {
            self.mark_read(scope, c)?;
        }
        self.depth -= 1;
        Ok(())
    }

    /// Expresión de literales y parámetros. No vale una variable de bucle, que compara con muchos valores.
    fn is_named_constant(&self, scope: ScopeId, e: &Expr<'s>) -> bool {
        match &e.kind {
            ExprKind::Num(_) => true,
            ExprKind::Ident(name) => matches!(self.find(scope, name), Some((Entity::Const(_), _))),
            ExprKind::Binary(_, a, b) => self.is_named_constant(scope, a) && self.is_named_constant(scope, b),
            _ => false,
        }
    }

    /// Comparaciones cuyo resultado no depende de la señal: `c == 20` con 4 bits, o `c < 0` sin signo.
    fn warn_fixed_comparison(&mut self, op: BinOp, a: &Ir, b: &Ir, (signed, literal): (bool, bool), loc: Loc) {
        let (Some(k), Some((lo, hi))) = (fold::as_const(b).and_then(Bits::try_u64), fold::range(a)) else { return };
        if fold::as_const(a).is_some() || signed && !(fold::is_positive(a) && fold::is_positive(b)) {
            return;
        }
        let result = match op {
            BinOp::Eq if k < lo || k > hi => false,
            BinOp::Ne if k < lo || k > hi => true,
            // Con un parámetro suele ser una comprobación genérica (`dir < PROFUNDIDAD`), no un descuido.
            BinOp::Lt | BinOp::Ge if literal && k <= lo => op == BinOp::Ge,
            BinOp::Gt | BinOp::Le if literal && k >= hi => op == BinOp::Le,
            BinOp::Lt | BinOp::Ge if literal && k > hi => op == BinOp::Lt,
            _ => return,
        };
        let why = if k == 0 {
            "sin 'signed', una señal nunca es negativa".to_string()
        } else {
            format!("la señal solo llega a {hi}; ¿le faltan bits?")
        };
        let result = if result { "siempre cierta" } else { "siempre falsa" };
        self.diags.warn("CONST_COMPARE", format!("esta comparación es {result}: {why}"), loc);
    }

    fn elab_binary(&mut self, scope: ScopeId, op: BinOp, a: &Expr<'s>, b: &Expr<'s>, ty: Ty, loc: Loc) -> R<Ir> {
        if let Some(bin) = is_context_binary(op) {
            let (a, b) = (self.elab(scope, a, ty)?, self.elab(scope, b, ty)?);
            return Ok(fold::binary(bin, a, b));
        }
        if let Some((unsigned, signed)) = comparison(op) {
            let t = unify(self.type_of(scope, a)?, self.type_of(scope, b)?);
            let literal = matches!(b.kind, ExprKind::Num(_));
            let declared = self.is_named_constant(scope, b);
            let (a, b) = (self.elab(scope, a, t)?, self.elab(scope, b, t)?);
            if declared && self.mode == Mode::Run {
                self.warn_fixed_comparison(op, &a, &b, (t.signed, literal), loc);
            }
            let bit = fold::binary(if t.signed { signed } else { unsigned }, a, b);
            return Ok(fold::resize(bit, ty.width, false));
        }
        match op {
            BinOp::Xnor => {
                let (a, b) = (self.elab(scope, a, ty)?, self.elab(scope, b, ty)?);
                Ok(fold::unary(UnaryOp::Not, fold::binary(BinaryOp::Xor, a, b)))
            }
            BinOp::Shl | BinOp::Shr | BinOp::Sshr => {
                let a = self.elab(scope, a, ty)?;
                let (amount, _) = self.elab_self(scope, b)?;
                let op = match op {
                    BinOp::Shl => BinaryOp::Shl,
                    BinOp::Sshr if ty.signed => BinaryOp::Sshr,
                    _ => BinaryOp::Shr,
                };
                Ok(fold::binary(op, a, amount))
            }
            BinOp::LogAnd | BinOp::LogOr => {
                let and = op == BinOp::LogAnd;
                let a = self.condition(scope, a)?;
                // Cortocircuito: `i > 0 && x[i-1]` es legal aunque x[-1] no exista.
                let bit = match fold::as_const(&a) {
                    Some(c) if c.is_zero() == and => {
                        self.type_of(scope, b)?;
                        a
                    }
                    _ => {
                        let b = self.condition(scope, b)?;
                        fold::binary(if and { BinaryOp::And } else { BinaryOp::Or }, a, b)
                    }
                };
                Ok(fold::resize(bit, ty.width, false))
            }
            BinOp::Pow => {
                let base = self.elab(scope, a, ty)?;
                let (exp, exp_signed) = self.elab_self(scope, b)?;
                match (fold::as_const(&base), fold::as_const(&exp)) {
                    (Some(x), Some(y)) => {
                        self.tick(y.width() as usize * x.words().len(), loc)?;
                        Ok(Ir::constant(fold::pow_const(x, ty.signed, y, exp_signed)))
                    }
                    _ if self.mode != Mode::Run => self.not_constant("la potencia", loc),
                    _ => self.error("UNSUPPORTED", "la potencia '**' solo está soportada entre constantes", loc),
                }
            }
            _ => self.elab_division(scope, op == BinOp::Mod, a, b, ty, loc),
        }
    }

    fn elab_division(&mut self, scope: ScopeId, modulo: bool, a: &Expr<'s>, b: &Expr<'s>, ty: Ty, loc: Loc) -> R<Ir> {
        let (a, b) = (self.elab(scope, a, ty)?, self.elab(scope, b, ty)?);
        if fold::as_const(&b).is_some_and(Bits::is_zero) {
            return self.error("DIV_ZERO", "división entre cero", loc);
        }
        // Con ambos operandos no negativos basta el divisor sin signo, más pequeño.
        let signed = ty.signed && !(fold::is_positive(&a) && fold::is_positive(&b));
        if let (Some(d), false) = (fold::as_const(&b).filter(|d| d.iter().filter(|&b| b).count() == 1), signed) {
            // Potencia de dos: solo son cables.
            let k = d.iter().take_while(|&b| !b).count() as u32;
            return Ok(match (modulo, k) {
                (false, _) => fold::binary(BinaryOp::Shr, a, Ir::constant(Bits::from_u64(32, k as u64))),
                (true, 0) => Ir::constant(Bits::zero(ty.width)),
                (true, _) => fold::resize(fold::resize(a, k, false), ty.width, false),
            });
        }
        if fold::as_const(&a).is_some() && fold::as_const(&b).is_some() {
            self.tick(ty.width as usize * ty.width as usize / WIDE, loc)?;
        } else if self.mode == Mode::Run && !self.division_noted {
            self.division_noted = true;
            let msg = format!(
                "'{}' se implementa con un divisor combinacional, que gasta muchas LUT y es muy lento (mira la \
                 Fmax). Si necesitas velocidad, divide en varios ciclos: un bit del cociente por flanco",
                if modulo { "%" } else { "/" }
            );
            self.diags.info("DIVISION", msg, loc);
        }
        let op = match (modulo, signed) {
            (false, false) => BinaryOp::Div,
            (true, false) => BinaryOp::Rem,
            (false, true) => BinaryOp::DivS,
            (true, true) => BinaryOp::RemS,
        };
        Ok(fold::binary(op, a, b))
    }

    /// Operandos autodeterminados, en su propio ancho.
    fn elab_leaf(&mut self, scope: ScopeId, e: &Expr<'s>) -> R<Ir> {
        match &e.kind {
            ExprKind::Num(l) => {
                if l.wild.is_some() {
                    self.warn_wild(l.tristate, e.loc);
                }
                Ok(Ir::constant(l.value.clone()))
            }
            ExprKind::Ident(name) => self.elab_select(scope, Ident { name, loc: e.loc }, &[]),
            ExprKind::Select(id, sels) => self.elab_select(scope, *id, sels),
            ExprKind::Unary(op, a) => {
                let (a, _) = self.elab_self(scope, a)?;
                let (red, invert) = match *op {
                    UnOp::RedAnd(n) => (UnaryOp::RedAnd, n),
                    UnOp::RedXor(n) => (UnaryOp::RedXor, n),
                    UnOp::RedOr(n) => (UnaryOp::RedOr, n),
                    _ => (UnaryOp::RedOr, true),
                };
                let r = fold::unary(red, a);
                Ok(if invert { fold::unary(UnaryOp::Not, r) } else { r })
            }
            ExprKind::Concat(parts) => {
                let width = self.parts_width(scope, parts)?;
                self.checked_width(width, e.loc)?;
                self.elab_parts(scope, parts)
            }
            ExprKind::Repl(count, parts) => {
                let width = self.type_of(scope, e)?.width;
                let inner = self.elab_parts(scope, parts)?;
                let n = width / inner.width.max(1);
                self.replicate(inner, n, count.loc)
            }
            ExprKind::Call(name, args) => self.call(scope, Ident { name, loc: e.loc }, args),
            ExprKind::SysCall(name, args) => {
                self.type_of(scope, e)?;
                let Some(arg) = args.first() else { return Err(Reported) };
                if *name != "$clog2" {
                    return Ok(self.elab_self(scope, arg)?.0);
                }
                let (v, _) = self.eval_const(scope, arg, 0)?;
                let up = v.sub(&Bits::from_u64(v.width(), 1));
                let bits =
                    if v.is_zero() { 0 } else { (0..up.width()).rev().find(|&i| up.bit(i)).map_or(0, |i| i + 1) };
                Ok(Ir::constant(Bits::from_u64(32, bits as u64)))
            }
            // `elab` trata aquí mismo los operadores de contexto.
            ExprKind::Binary(..) | ExprKind::Ternary(..) => Ok(self.elab_self(scope, e)?.0),
        }
    }

    fn warn_wild(&mut self, tristate: bool, loc: Loc) {
        if self.wild_ok {
            return;
        }
        if tristate {
            let msg =
                "dentro de una FPGA no hay alta impedancia: 'z' se trata como 0. Para que varias fuentes compartan \
                       una señal, usa un multiplexor ('?:' o 'case')";
            self.diags.warn("XZ_VALUE", msg, loc);
        } else {
            self.diags.info("XZ_VALUE", "'x' («no importa») se sintetiza como 0", loc);
        }
    }

    fn elab_parts(&mut self, scope: ScopeId, parts: &[Expr<'s>]) -> R<Ir> {
        let mut out = Vec::with_capacity(parts.len());
        for p in parts {
            if !self.is_empty_repl(scope, p)? {
                out.push(self.elab_self(scope, p)?.0);
            }
        }
        Ok(fold::concat(out))
    }

    fn replicate(&mut self, inner: Ir, n: u32, loc: Loc) -> R<Ir> {
        if inner.width == 1 {
            return Ok(fold::resize(inner, n, true));
        }
        let nodes = fold::size(&inner) * n as usize;
        self.tick(nodes, loc)?;
        if nodes > limits::MAX_EXPR_NODES {
            return self.limit("replicación demasiado grande", loc);
        }
        Ok(fold::concat(vec![inner; n as usize]))
    }

    // ---------------------------------------------------------------- lecturas y selecciones

    /// Lectura de una señal completa según el modo.
    pub(super) fn read_signal(&mut self, sig: SigId, id: Ident<'s>) -> R<Ir> {
        self.vars[sig].read = true;
        if let Some((_, v)) = self.proc.bindings.iter().find(|b| b.0 == sig) {
            return Ok(Ir::constant(v.clone()));
        }
        match self.mode {
            Mode::Run => {
                self.vars[sig].runtime_read.get_or_insert(id.loc);
                self.proc.reads.insert(sig);
                Ok(Ir::signal(sig, self.design.signals[sig].width))
            }
            Mode::Const { floor } if sig >= floor && self.vars[sig].kind != VarKind::Wire => {
                Ok(Ir::constant(self.design.signals[sig].init.clone()))
            }
            Mode::Const { .. } => self.not_constant(&format!("'{}'", id.name), id.loc),
        }
    }

    fn elab_select(&mut self, scope: ScopeId, id: Ident<'s>, sels: &[Select<'s>]) -> R<Ir> {
        let (base, rest) = self.base(scope, id, sels)?;
        let value = match self.lookup(scope, id)?.0 {
            Entity::Var(sig) => self.read_signal(sig, id)?,
            Entity::Mem(mem) => {
                let Some(Select::Bit(index)) = sels.first() else { return self.whole_memory(id) };
                let addr = self.mem_addr(scope, mem, id, index)?;
                self.mems[mem].read = true;
                match (self.mode, fold::as_const(&addr)) {
                    (Mode::Run, _) => Ir { width: base.width(), kind: IrKind::MemRead { mem, addr: Box::new(addr) } },
                    (Mode::Const { floor: 0 }, Some(a)) => {
                        let word = self.design.memories[mem].init.get(a.to_u64() as usize).copied().unwrap_or(0);
                        Ir::constant(Bits::from_u64(base.width(), word))
                    }
                    _ => return self.not_constant(&format!("'{}'", id.name), id.loc),
                }
            }
            Entity::Const(c) => {
                if c.wild.is_some() {
                    self.warn_wild(false, id.loc);
                }
                Ir::constant(c.value.clone())
            }
            _ => return Err(Reported),
        };
        let Some(sel) = rest else { return Ok(value) };
        match self.selection(scope, sel, base.left, base.right, id)? {
            Selection::Static { lsb, width, below, above } => {
                if below + above > 0 {
                    let msg = format!("la selección se sale de '{}': los bits que faltan valen 0", id.name);
                    self.diags.warn("OUT_OF_RANGE", msg, id.loc);
                }
                let mid = fold::slice(value, lsb, width - below - above);
                let zeros = |n: u32| (n > 0).then(|| Ir::constant(Bits::zero(n)));
                let parts = [zeros(above), Some(mid), zeros(below)];
                Ok(fold::concat(parts.into_iter().flatten().collect()))
            }
            Selection::Dynamic { offset, width, maybe_negative } => {
                // Un desplazamiento negativo puede solaparse con los bits bajos: se rellena con ceros
                // por debajo para que nunca lo sea.
                let pad = width - 1;
                let (value, offset) = if maybe_negative && pad > 0 {
                    let w = offset.width;
                    let k = Ir::constant(Bits::from_u64(w, pad as u64));
                    let padded = fold::concat(vec![value, Ir::constant(Bits::zero(pad))]);
                    (padded, fold::binary(BinaryOp::Add, offset, k))
                } else {
                    (value, offset)
                };
                Ok(Ir { width, kind: IrKind::DynSlice { base: Box::new(value), offset: Box::new(offset) } })
            }
        }
    }

    /// Normaliza una selección sobre un vector declarado `[left:right]`.
    pub(super) fn selection(
        &mut self,
        scope: ScopeId,
        sel: &Select<'s>,
        left: i64,
        right: i64,
        id: Ident<'s>,
    ) -> R<Selection> {
        let width = self.select_width(scope, sel, id.loc)?;
        let descending = left >= right;
        let extra = width as i64 - 1;
        // Desplazamiento del bit bajo = ±índice + c.
        let (index, c) = match (sel, descending) {
            (Select::Bit(i), true) | (Select::Up(i, _), true) => (i, -right),
            (Select::Down(i, _), true) => (i, -extra - right),
            (Select::Bit(i), false) | (Select::Down(i, _), false) => (i, right),
            (Select::Up(i, _), false) => (i, right - extra),
            (Select::Part(a, b), _) => {
                if width > 1 && (self.const_int(scope, a)? >= self.const_int(scope, b)?) != descending {
                    let msg = format!(
                        "el orden de la selección de '{}' no coincide con su declaración [{left}:{right}]",
                        id.name
                    );
                    return self.error("RANGE_ORDER", msg, id.loc);
                }
                (b, if descending { -right } else { right })
            }
        };
        let total = left.abs_diff(right) as u32 + 1;
        let (idx, signed) = self.elab_self(scope, index)?;
        if let Some(b) = fold::as_const(&idx) {
            let value = fold::to_int(b, signed);
            let low = value.map(|v| if descending { v } else { -v }).map(|v| v + c);
            let hit = low.filter(|&l| l < total as i64 && l + extra >= 0);
            let Some(low) = hit else {
                let shown = value.map_or("demasiado grande".to_string(), |v| v.to_string());
                let msg = format!("índice {shown} fuera del rango [{left}:{right}] de '{}'", id.name);
                return self.bad_index(msg, index.loc);
            };
            let below = (-low).max(0) as u32;
            let above = (low + extra + 1 - total as i64).max(0) as u32;
            return Ok(Selection::Static { lsb: low.max(0) as u32, width, below, above });
        }
        let (offset, maybe_negative) = fold::offset(idx, signed, !descending, c, total + width);
        Ok(Selection::Dynamic { offset, width, maybe_negative })
    }

    /// Dirección de una palabra: índice menos el límite inferior, truncado a `addr_bits(depth)`.
    pub(super) fn mem_addr(&mut self, scope: ScopeId, mem: MemId, id: Ident<'s>, index: &Expr<'s>) -> R<Ir> {
        let (low, high) = (self.mems[mem].low, self.mems[mem].high);
        let bits = addr_bits(self.design.memories[mem].depth);
        let (idx, signed) = self.elab_self(scope, index)?;
        if let Some(b) = fold::as_const(&idx) {
            return match fold::to_int(b, signed).filter(|v| (low..=high).contains(v)) {
                Some(v) => Ok(Ir::constant(Bits::from_u64(bits, (v - low) as u64))),
                None => {
                    let msg = format!("índice fuera del rango [{low}:{high}] de la memoria '{}'", id.name);
                    self.bad_index(msg, index.loc)
                }
            };
        }
        let idx = fold::resize(idx, bits, signed);
        if low == 0 {
            return Ok(idx);
        }
        let low = Ir::constant(Bits::from_u64(bits, low as u64));
        Ok(fold::binary(BinaryOp::Sub, idx, low))
    }
}
