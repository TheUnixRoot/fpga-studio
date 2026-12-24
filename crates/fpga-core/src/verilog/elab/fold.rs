//! Constructores de [`Expr`] con plegado de constantes y análisis de rangos para los índices.

use crate::bits::Bits;
use crate::design::{BinaryOp, Expr, ExprKind, UnaryOp};
use std::cmp::Ordering;

pub fn as_const(e: &Expr) -> Option<&Bits> {
    match &e.kind {
        ExprKind::Const(b) => Some(b),
        _ => None,
    }
}

/// Entero con signo si cabe holgadamente en un `i64` (±2^62).
pub fn to_int(b: &Bits, signed: bool) -> Option<i64> {
    let negative = signed && b.msb();
    let mag = if negative { b.neg() } else { b.clone() };
    let v = mag.try_u64().filter(|&v| v <= 1 << 62)? as i64;
    Some(if negative { -v } else { v })
}

/// Bits necesarios para representar `v` sin signo (mínimo 1).
pub fn bits_for(v: u64) -> u32 {
    (64 - v.leading_zeros()).max(1)
}

pub fn unary(op: UnaryOp, arg: Expr) -> Expr {
    if let Some(b) = as_const(&arg) {
        return Expr::constant(match op {
            UnaryOp::Not => b.not(),
            UnaryOp::Neg => b.neg(),
            UnaryOp::RedAnd => Bits::from_bool(b.reduce_and()),
            UnaryOp::RedOr => Bits::from_bool(b.reduce_or()),
            UnaryOp::RedXor => Bits::from_bool(b.reduce_xor()),
        });
    }
    if arg.width == 1 && matches!(op, UnaryOp::RedAnd | UnaryOp::RedOr | UnaryOp::RedXor) {
        return arg;
    }
    Expr::unary(op, arg)
}

fn eval_binary(op: BinaryOp, a: &Bits, b: &Bits) -> Bits {
    use BinaryOp::*;
    let amount = || b.try_u64().unwrap_or(u64::MAX);
    let test = |ord: Ordering, f: fn(Ordering) -> bool| Bits::from_bool(f(ord));
    match op {
        Add => a.add(b),
        Sub => a.sub(b),
        Mul => a.mul(b),
        And => a.and(b),
        Or => a.or(b),
        Xor => a.xor(b),
        Shl => a.shl(amount()),
        Shr => a.shr(amount()),
        Sshr => a.sshr(amount()),
        Eq => test(a.cmp_unsigned(b), Ordering::is_eq),
        Ne => test(a.cmp_unsigned(b), Ordering::is_ne),
        Lt => test(a.cmp_unsigned(b), Ordering::is_lt),
        Le => test(a.cmp_unsigned(b), Ordering::is_le),
        Gt => test(a.cmp_unsigned(b), Ordering::is_gt),
        Ge => test(a.cmp_unsigned(b), Ordering::is_ge),
        LtS => test(a.cmp_signed(b), Ordering::is_lt),
        LeS => test(a.cmp_signed(b), Ordering::is_le),
        GtS => test(a.cmp_signed(b), Ordering::is_gt),
        GeS => test(a.cmp_signed(b), Ordering::is_ge),
    }
}

pub fn binary(op: BinaryOp, a: Expr, b: Expr) -> Expr {
    match (as_const(&a), as_const(&b)) {
        (Some(x), Some(y)) => return Expr::constant(eval_binary(op, x, y)),
        // Neutros y absorbentes: aparecen al activar o desactivar lógica con parámetros.
        (Some(k), None) | (None, Some(k)) if matches!(op, BinaryOp::And | BinaryOp::Or) => {
            let absorbing = if op == BinaryOp::And { k.is_zero() } else { k.reduce_and() };
            let neutral = if op == BinaryOp::And { k.reduce_and() } else { k.is_zero() };
            let const_first = as_const(&a).is_some();
            if absorbing {
                return if const_first { a } else { b };
            }
            if neutral {
                return if const_first { b } else { a };
            }
        }
        _ => {}
    }
    Expr::binary(op, a, b)
}

pub fn mux(cond: Expr, then_e: Expr, else_e: Expr) -> Expr {
    match as_const(&cond) {
        Some(c) if c.is_zero() => else_e,
        Some(_) => then_e,
        None => Expr::mux(cond, then_e, else_e),
    }
}

/// `[lsb +: width]` debe estar dentro de `base`.
pub fn slice(base: Expr, lsb: u32, width: u32) -> Expr {
    if let Some(b) = as_const(&base) {
        return Expr::constant(b.slice(lsb, width));
    }
    if lsb == 0 && width == base.width {
        return base;
    }
    match base.kind {
        ExprKind::Slice { base: inner, lsb: l } => Expr::slice(*inner, l + lsb, width),
        _ => Expr::slice(base, lsb, width),
    }
}

pub fn concat(mut parts: Vec<Expr>) -> Expr {
    if parts.len() == 1 {
        if let Some(e) = parts.pop() {
            return e;
        }
    }
    let folded: Option<Vec<&Bits>> = parts.iter().map(as_const).collect();
    match folded {
        Some(bits) => {
            let lsb_first: Vec<bool> = bits.iter().rev().flat_map(|b| b.iter()).collect();
            Expr::constant(Bits::from_bits_lsb(&lsb_first))
        }
        None => Expr::concat(parts),
    }
}

/// Trunca (empujando el recorte hacia las hojas de la aritmética modular) o extiende.
pub fn resize(e: Expr, width: u32, signed: bool) -> Expr {
    if e.width == width {
        return e;
    }
    if let Some(b) = as_const(&e) {
        return Expr::constant(b.resize(width, signed));
    }
    if width < e.width {
        return truncate(e, width);
    }
    match e.kind {
        ExprKind::Resize { arg, signed: inner } if arg.width < e.width && (inner == signed || !inner) => {
            arg.resize(width, inner)
        }
        _ => e.resize(width, signed),
    }
}

fn truncate(e: Expr, width: u32) -> Expr {
    use BinaryOp::*;
    if width == e.width {
        return e;
    }
    let total = e.width;
    match e.kind {
        ExprKind::Const(b) => Expr::constant(b.resize(width, false)),
        ExprKind::Resize { arg, signed } => {
            if arg.width >= width {
                truncate(*arg, width)
            } else {
                arg.resize(width, signed)
            }
        }
        ExprKind::Binary { op: op @ (Add | Sub | Mul | And | Or | Xor), a, b } => {
            binary(op, truncate(*a, width), truncate(*b, width))
        }
        ExprKind::Binary { op: Shl, a, b } => binary(Shl, truncate(*a, width), *b),
        ExprKind::Unary { op: op @ (UnaryOp::Not | UnaryOp::Neg), arg } => unary(op, truncate(*arg, width)),
        ExprKind::Mux { cond, then_e, else_e } => mux(*cond, truncate(*then_e, width), truncate(*else_e, width)),
        ExprKind::Concat(parts) => {
            let mut left = width;
            let mut kept = Vec::new();
            for p in parts.into_iter().rev() {
                if left == 0 {
                    break;
                }
                let w = p.width.min(left);
                left -= w;
                kept.push(truncate(p, w));
            }
            kept.reverse();
            concat(kept)
        }
        kind => slice(Expr { kind, width: total }, 0, width),
    }
}

/// Número de nodos.
pub fn size(e: &Expr) -> usize {
    1 + match &e.kind {
        ExprKind::Const(_) | ExprKind::Signal(_) => 0,
        ExprKind::MemRead { addr: a, .. }
        | ExprKind::Slice { base: a, .. }
        | ExprKind::Unary { arg: a, .. }
        | ExprKind::Resize { arg: a, .. } => size(a),
        ExprKind::DynSlice { base: a, offset: b } | ExprKind::Binary { a, b, .. } => size(a) + size(b),
        ExprKind::Mux { cond, then_e, else_e } => size(cond) + size(then_e) + size(else_e),
        ExprKind::Concat(v) => v.iter().map(size).sum(),
    }
}

fn full(width: u32) -> Option<(u64, u64)> {
    (width < 64).then(|| (0, (1 << width) - 1))
}

/// Cota conservadora `(mín, máx)` del valor sin signo; `None` si puede superar 63 bits.
pub fn range(e: &Expr) -> Option<(u64, u64)> {
    use BinaryOp::*;
    let limit = full(e.width).map_or(u64::MAX >> 1, |r| r.1);
    let fit = |r: Option<(u64, u64)>| r.filter(|r| r.1 <= limit).or(full(e.width));
    match &e.kind {
        ExprKind::Const(b) => b.try_u64().map(|v| (v, v)),
        ExprKind::Resize { arg, signed } => {
            let r = range(arg);
            let positive = r.is_some_and(|r| arg.width > 64 || r.1 >> (arg.width - 1) == 0);
            fit(r.filter(|_| !signed || positive))
        }
        ExprKind::Slice { base, lsb: 0 } => fit(range(base)),
        ExprKind::Binary { op, a, b } => {
            let (Some((a0, a1)), Some((b0, b1))) = (range(a), range(b)) else { return full(e.width) };
            let pair = |lo: Option<u64>, hi: Option<u64>| lo.zip(hi);
            fit(match op {
                Add => pair(a0.checked_add(b0), a1.checked_add(b1)),
                Sub => pair(a0.checked_sub(b1), a1.checked_sub(b0)),
                Mul => pair(a0.checked_mul(b0), a1.checked_mul(b1)),
                And => Some((0, a1.min(b1))),
                Shl if b1 < 63 => pair(a0.checked_mul(1 << b0), a1.checked_mul(1 << b1)),
                Shr if b1 < 63 => Some((a0 >> b1, a1 >> b0)),
                _ => None,
            })
        }
        ExprKind::Mux { then_e, else_e, .. } => {
            fit(range(then_e).zip(range(else_e)).map(|(a, b)| (a.0.min(b.0), a.1.max(b.1))))
        }
        ExprKind::Concat(parts) => fit(parts.iter().try_fold((0u64, 0u64), |acc, p| {
            let (lo, hi) = range(p)?;
            let k = 1u64.checked_shl(p.width)?;
            Some((acc.0.checked_mul(k)?.checked_add(lo)?, acc.1.checked_mul(k)?.checked_add(hi)?))
        })),
        _ => full(e.width),
    }
}

/// Separa `e = resto + k` cuando se puede demostrar que la suma no da la vuelta.
fn split_const(mut e: Expr) -> (Expr, i64) {
    use BinaryOp::*;
    let mut k = 0i64;
    loop {
        let kind = match e.kind {
            ExprKind::Resize { arg, signed: false } if arg.width < e.width => {
                e = *arg;
                continue;
            }
            ExprKind::Binary { op: op @ (Add | Sub), a, b } => {
                let limit = full(e.width).map_or(u64::MAX >> 1, |r| r.1);
                let d = as_const(&b).and_then(Bits::try_u64).filter(|&d| d < 1 << 32);
                let exact = d.zip(range(&a)).is_some_and(|(d, (lo, hi))| {
                    if op == Add {
                        hi.checked_add(d).is_some_and(|s| s <= limit)
                    } else {
                        lo >= d
                    }
                });
                if let (true, Some(d)) = (exact, d) {
                    let d = d as i64;
                    k += if op == Add { d } else { -d };
                    e = *a;
                    continue;
                }
                ExprKind::Binary { op, a, b }
            }
            kind => kind,
        };
        return (Expr { kind, width: e.width }, k);
    }
}

/// Desplazamiento `±idx + c` en un ancho donde los valores negativos nunca caen, al leerse sin
/// signo, por debajo de `span`. El `bool` indica si el resultado puede ser negativo.
pub fn offset(idx: Expr, signed: bool, negate: bool, c: i64, span: u32) -> (Expr, bool) {
    let maybe_neg_idx = signed && range(&idx).is_none_or(|r| idx.width <= 64 && r.1 >> (idx.width - 1) != 0);
    let (idx, k) = if maybe_neg_idx { (idx, 0) } else { split_const(idx) };
    let bounds = if maybe_neg_idx {
        (idx.width <= 63).then(|| (-(1i128 << (idx.width - 1)), (1i128 << (idx.width - 1)) - 1))
    } else {
        range(&idx).map(|r| (r.0 as i128, r.1 as i128))
    };
    let shift = if negate { c as i128 - k as i128 } else { c as i128 + k as i128 };
    let bounds = bounds.map(|(lo, hi)| if negate { (shift - hi, shift - lo) } else { (lo + shift, hi + shift) });
    let width = match bounds {
        Some((lo, hi)) => {
            let m = lo.unsigned_abs().max(hi.unsigned_abs()).max(shift.unsigned_abs()) + span as u128;
            130 - m.leading_zeros()
        }
        None => idx.width.max(64) + 3,
    };
    let negative = bounds.map_or(maybe_neg_idx || negate || shift < 0, |b| b.0 < 0);
    let idx = resize(idx, width, maybe_neg_idx);
    // |shift| < 2^63 y width > 64 bits solo si hace falta: la extensión con signo es exacta.
    let konst = Bits::from_u64(64, shift as i64 as u64).resize(width, true);
    let e = if negate {
        binary(BinaryOp::Sub, Expr::constant(konst), idx)
    } else if shift == 0 {
        idx
    } else if shift < 0 {
        binary(BinaryOp::Sub, idx, Expr::constant(konst.neg()))
    } else {
        binary(BinaryOp::Add, idx, Expr::constant(konst))
    };
    match bounds {
        Some((0.., hi)) => (resize(e, bits_for(hi as u64).min(width), false), false),
        _ => (e, negative),
    }
}

/// División y resto sin signo; `b != 0`.
fn divmod(a: &Bits, b: &Bits) -> (Bits, Bits) {
    let w = a.width();
    if let (Some(x), Some(y @ 1..)) = (a.try_u64(), b.try_u64()) {
        return (Bits::from_u64(w, x / y), Bits::from_u64(w, x % y));
    }
    let (mut q, mut r) = (Bits::zero(w), Bits::zero(w + 1));
    let b = b.resize(w + 1, false);
    for i in (0..w).rev() {
        r = r.shl(1);
        r.set_bit(0, a.bit(i));
        if r.cmp_unsigned(&b).is_ge() {
            r = r.sub(&b);
            q.set_bit(i, true);
        }
    }
    (q, r.resize(w, false))
}

/// Cociente o resto con truncamiento hacia cero (el resto toma el signo del dividendo).
pub fn div_const(a: &Bits, b: &Bits, signed: bool, modulo: bool) -> Bits {
    let abs = |v: &Bits| if signed && v.msb() { v.neg() } else { v.clone() };
    let (q, r) = divmod(&abs(a), &abs(b));
    let negative = signed && if modulo { a.msb() } else { a.msb() != b.msb() };
    let v = if modulo { r } else { q };
    if negative {
        v.neg()
    } else {
        v
    }
}

pub fn pow_const(base: &Bits, signed: bool, exp: &Bits, exp_signed: bool) -> Bits {
    let w = base.width();
    let one = Bits::from_u64(w, 1);
    if exp_signed && exp.msb() {
        let minus_one = signed && base.reduce_and();
        return match () {
            _ if *base == one => one,
            _ if minus_one && !exp.bit(0) => one,
            _ if minus_one => base.clone(),
            _ => Bits::zero(w),
        };
    }
    let top = (0..exp.width()).rev().find(|&i| exp.bit(i));
    let mut acc = one;
    for i in (0..=top.unwrap_or(0)).rev() {
        acc = acc.mul(&acc);
        if exp.bit(i) {
            acc = acc.mul(base);
        }
    }
    acc
}
