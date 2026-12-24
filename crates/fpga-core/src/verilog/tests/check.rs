//! Comprobador estructural de los invariantes documentados en `design.rs`.

use crate::design::*;

type C = Result<(), String>;

fn ensure(ok: bool, msg: impl FnOnce() -> String) -> C {
    if ok {
        Ok(())
    } else {
        Err(msg())
    }
}

pub fn check(d: &Design) -> C {
    for s in &d.signals {
        ensure((1..=limits::MAX_WIDTH).contains(&s.width) && s.init.width() == s.width, || {
            format!("señal {}", s.name)
        })?;
    }
    for m in &d.memories {
        ensure(m.init.len() == m.depth as usize && (1..=limits::MAX_MEM_WIDTH).contains(&m.width), || m.name.clone())?;
        ensure(m.width == 64 || m.init.iter().all(|w| w >> m.width == 0), || format!("init de {}", m.name))?;
    }
    for p in &d.ports {
        ensure(d.signals[p.signal].name == p.name, || format!("puerto {}", p.name))?;
    }
    for a in &d.assigns {
        expr(d, &a.rhs)?;
        lvalue(d, &a.lhs, true, false)?;
        ensure(a.rhs.width == a.lhs.width(), || format!("assign {:?}", a.loc))?;
    }
    for p in &d.processes {
        let seq = match &p.kind {
            ProcessKind::Comb => false,
            ProcessKind::Seq { clock, async_reset } => {
                edge(d, clock)?;
                if let Some(r) = async_reset {
                    edge(d, &r.edge)?;
                    stmt(d, &r.body, true)?;
                }
                true
            }
        };
        stmt(d, &p.body, seq)?;
    }
    Ok(())
}

fn edge(d: &Design, e: &Edge) -> C {
    ensure(e.bit < d.signals[e.sig].width, || "flanco fuera de rango".into())
}

fn lvalue(d: &Design, l: &LValue, cont: bool, seq: bool) -> C {
    match l {
        LValue::Sig { sig, lsb, width } => ensure(*width > 0 && lsb + width <= d.signals[*sig].width, || "Sig".into()),
        LValue::Dyn { offset, width, .. } => {
            ensure(!cont && *width > 0, || "Dyn en assign".into())?;
            expr(d, offset)
        }
        LValue::Mem { mem, addr, lsb, width } => {
            let m = &d.memories[*mem];
            ensure(seq && addr.width == addr_bits(m.depth) && lsb + width <= m.width, || "Mem".into())?;
            expr(d, addr)
        }
        LValue::Concat(v) => {
            ensure(!v.is_empty(), || "Concat vacío".into())?;
            v.iter().try_for_each(|l| lvalue(d, l, cont, seq))
        }
    }
}

fn stmt(d: &Design, s: &Stmt, seq: bool) -> C {
    match s {
        Stmt::Block(v) => v.iter().try_for_each(|s| stmt(d, s, seq)),
        Stmt::Assign { lhs, rhs, blocking, loc } => {
            expr(d, rhs)?;
            lvalue(d, lhs, false, seq)?;
            // Solo un proceso secuencial puede escribir en una memoria con `=`.
            ensure(!*blocking || seq || !matches!(lhs, LValue::Mem { .. }), || "memoria bloqueante".into())?;
            ensure(rhs.width == lhs.width(), || format!("anchos en {loc:?}"))
        }
        Stmt::If { cond, then_s, else_s, .. } => {
            ensure(cond.width == 1, || "condición".into())?;
            expr(d, cond)?;
            stmt(d, then_s, seq)?;
            else_s.as_ref().map_or(Ok(()), |s| stmt(d, s, seq))
        }
        Stmt::Case { subject, arms, default, .. } => {
            expr(d, subject)?;
            for a in arms {
                for p in &a.patterns {
                    expr(d, &p.value)?;
                    let same = p.value.width == subject.width;
                    ensure(same && p.mask.as_ref().is_none_or(|m| m.width() == subject.width), || "patrón".into())?;
                }
                stmt(d, &a.body, seq)?;
            }
            default.as_ref().map_or(Ok(()), |s| stmt(d, s, seq))
        }
    }
}

fn expr(d: &Design, e: &Expr) -> C {
    use BinaryOp::*;
    let bad = || format!("{e:?}");
    ensure(e.width >= 1, bad)?;
    match &e.kind {
        ExprKind::Const(b) => ensure(b.width() == e.width, bad),
        ExprKind::Signal(s) => ensure(d.signals[*s].width == e.width, bad),
        ExprKind::MemRead { mem, addr } => {
            let m = &d.memories[*mem];
            ensure(m.width == e.width && addr.width == addr_bits(m.depth), bad)?;
            expr(d, addr)
        }
        ExprKind::Slice { base, lsb } => {
            ensure(lsb + e.width <= base.width, bad)?;
            expr(d, base)
        }
        ExprKind::DynSlice { base, offset } => {
            expr(d, base)?;
            expr(d, offset)
        }
        ExprKind::Unary { op, arg } => {
            let w = if matches!(op, UnaryOp::Not | UnaryOp::Neg) { arg.width } else { 1 };
            ensure(e.width == w, bad)?;
            expr(d, arg)
        }
        ExprKind::Binary { op, a, b } => {
            let ok = match op {
                Add | Sub | Mul | Div | Rem | DivS | RemS | And | Or | Xor => a.width == e.width && b.width == e.width,
                Shl | Shr | Sshr => a.width == e.width,
                _ => a.width == b.width && e.width == 1,
            };
            ensure(ok, bad)?;
            expr(d, a)?;
            expr(d, b)
        }
        ExprKind::Mux { cond, then_e, else_e } => {
            ensure(cond.width == 1 && then_e.width == e.width && else_e.width == e.width, bad)?;
            expr(d, cond)?;
            expr(d, then_e)?;
            expr(d, else_e)
        }
        ExprKind::Concat(v) => {
            ensure(!v.is_empty() && v.iter().map(|p| p.width).sum::<u32>() == e.width, bad)?;
            v.iter().try_for_each(|p| expr(d, p))
        }
        ExprKind::Resize { arg, .. } => expr(d, arg),
    }
}
