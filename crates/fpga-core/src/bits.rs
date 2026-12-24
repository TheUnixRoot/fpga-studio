//! Vector de bits de dos estados y ancho arbitrario (LSB en el bit 0 de `words[0]`).
//!
//! Invariante: los bits por encima de `width` en la última palabra son siempre 0.

use std::cmp::Ordering;
use std::fmt;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Bits {
    width: u32,
    words: Vec<u64>,
}

fn nwords(width: u32) -> usize {
    (width as usize).div_ceil(64).max(1)
}

impl Bits {
    pub fn zero(width: u32) -> Self {
        Bits { width, words: vec![0; nwords(width)] }
    }
    pub fn ones(width: u32) -> Self {
        let mut b = Bits { width, words: vec![u64::MAX; nwords(width)] };
        b.mask();
        b
    }
    pub fn from_u64(width: u32, value: u64) -> Self {
        let mut b = Bits::zero(width);
        b.words[0] = value;
        b.mask();
        b
    }
    pub fn from_bool(v: bool) -> Self {
        Bits::from_u64(1, v as u64)
    }
    /// Construye desde bits LSB primero.
    pub fn from_bits_lsb(bits: &[bool]) -> Self {
        let mut b = Bits::zero(bits.len() as u32);
        for (i, &v) in bits.iter().enumerate() {
            if v {
                b.words[i / 64] |= 1 << (i % 64);
            }
        }
        b
    }
    fn mask(&mut self) {
        let r = self.width % 64;
        if self.width == 0 {
            self.words[0] = 0;
        } else if r != 0 {
            if let Some(last) = self.words.last_mut() {
                *last &= (1u64 << r) - 1;
            }
        }
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn words(&self) -> &[u64] {
        &self.words
    }
    /// 64 bits bajos.
    pub fn to_u64(&self) -> u64 {
        self.words[0]
    }
    /// `Some` solo si el valor cabe en 64 bits.
    pub fn try_u64(&self) -> Option<u64> {
        self.words[1..].iter().all(|&w| w == 0).then(|| self.words[0])
    }
    /// Bit `i`; fuera de rango devuelve `false`.
    pub fn bit(&self, i: u32) -> bool {
        i < self.width && (self.words[(i / 64) as usize] >> (i % 64)) & 1 == 1
    }
    /// Fija el bit `i`; fuera de rango no hace nada.
    pub fn set_bit(&mut self, i: u32, v: bool) {
        if i < self.width {
            let m = 1u64 << (i % 64);
            let w = &mut self.words[(i / 64) as usize];
            if v {
                *w |= m
            } else {
                *w &= !m
            }
        }
    }
    pub fn is_zero(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }
    /// Bit de signo (MSB).
    pub fn msb(&self) -> bool {
        self.width > 0 && self.bit(self.width - 1)
    }
    pub fn iter(&self) -> impl Iterator<Item = bool> + '_ {
        (0..self.width).map(|i| self.bit(i))
    }

    /// Trunca o extiende (con signo si `signed`).
    pub fn resize(&self, width: u32, signed: bool) -> Self {
        let mut r = if signed && self.msb() && width > self.width { Bits::ones(width) } else { Bits::zero(width) };
        let n = r.words.len().min(self.words.len());
        let ones_fill = signed && self.msb() && width > self.width;
        for i in 0..n {
            r.words[i] = self.words[i];
        }
        if ones_fill {
            let rem = self.width % 64;
            if rem != 0 {
                r.words[self.words.len() - 1] |= !((1u64 << rem) - 1);
            }
        }
        r.mask();
        r
    }
    /// `width` bits desde `lsb`; las posiciones fuera de rango leen 0.
    pub fn slice(&self, lsb: u32, width: u32) -> Self {
        let mut r = Bits::zero(width);
        for (i, w) in r.words.iter_mut().enumerate() {
            *w = self.word_at(lsb as usize + 64 * i);
        }
        r.mask();
        r
    }
    /// 64 bits desde `lsb`; las posiciones fuera de rango leen 0.
    fn word_at(&self, lsb: usize) -> u64 {
        let word = |i: usize| self.words.get(i).copied().unwrap_or(0);
        let (i, sh) = (lsb / 64, lsb % 64);
        if sh == 0 {
            word(i)
        } else {
            (word(i) >> sh) | (word(i + 1) << (64 - sh))
        }
    }
    /// Escribe `v` a partir de `lsb`; lo que caiga fuera se ignora.
    pub fn write_slice(&mut self, lsb: u32, v: &Bits) {
        let len = v.width.min(self.width.saturating_sub(lsb));
        let mut done = 0;
        while done < len {
            // Lo que falta para completar la palabra de destino.
            let (word, sh) = ((lsb + done) / 64, (lsb + done) % 64);
            let n = (64 - sh).min(len - done);
            let mask = (u64::MAX >> (64 - n)) << sh;
            let w = &mut self.words[word as usize];
            *w = (*w & !mask) | (v.word_at(done as usize) << sh & mask);
            done += n;
        }
    }
    /// Concatenación `{hi, lo}`.
    pub fn concat(hi: &Bits, lo: &Bits) -> Self {
        let mut r = lo.resize(lo.width + hi.width, false);
        r.write_slice(lo.width, hi);
        r
    }

    fn zip(&self, o: &Bits, f: impl Fn(u64, u64) -> u64) -> Self {
        let mut r = Bits::zero(self.width);
        for i in 0..r.words.len() {
            r.words[i] = f(self.words[i], o.words.get(i).copied().unwrap_or(0));
        }
        r.mask();
        r
    }
    pub fn and(&self, o: &Bits) -> Self {
        self.zip(o, |a, b| a & b)
    }
    pub fn or(&self, o: &Bits) -> Self {
        self.zip(o, |a, b| a | b)
    }
    pub fn xor(&self, o: &Bits) -> Self {
        self.zip(o, |a, b| a ^ b)
    }
    pub fn not(&self) -> Self {
        self.zip(self, |a, _| !a)
    }
    fn add_carry(&self, o: &Bits, invert: bool, carry_in: bool) -> Self {
        let mut r = Bits::zero(self.width);
        let mut c = carry_in as u64;
        for i in 0..r.words.len() {
            let mut b = o.words.get(i).copied().unwrap_or(0);
            if invert {
                b = !b;
            }
            let (s1, c1) = self.words[i].overflowing_add(b);
            let (s2, c2) = s1.overflowing_add(c);
            r.words[i] = s2;
            c = (c1 | c2) as u64;
        }
        r.mask();
        r
    }
    /// Suma módulo 2^width (ambos operandos deben tener el mismo ancho).
    pub fn add(&self, o: &Bits) -> Self {
        self.add_carry(o, false, false)
    }
    pub fn sub(&self, o: &Bits) -> Self {
        self.add_carry(o, true, true)
    }
    pub fn neg(&self) -> Self {
        Bits::zero(self.width).sub(self)
    }
    pub fn mul(&self, o: &Bits) -> Self {
        let mut r = Bits::zero(self.width);
        let n = r.words.len();
        for i in 0..n {
            let mut carry = 0u128;
            for j in 0..n - i {
                let b = o.words.get(j).copied().unwrap_or(0);
                let t = (self.words[i] as u128) * (b as u128) + r.words[i + j] as u128 + carry;
                r.words[i + j] = t as u64;
                carry = t >> 64;
            }
        }
        r.mask();
        r
    }
    /// Cociente y resto sin signo; entre cero, `(todo unos, self)`.
    pub fn div_rem(&self, d: &Bits) -> (Self, Self) {
        let w = self.width;
        if let (Some(x), Some(y @ 1..)) = (self.try_u64(), d.try_u64()) {
            return (Bits::from_u64(w, x / y), Bits::from_u64(w, x % y));
        }
        // El resto parcial nunca pasa de los bits de `self` ya recorridos, así que cabe en `w`.
        let (mut q, mut r) = (Bits::zero(w), Bits::zero(w));
        for i in (0..w).rev() {
            r = r.shl(1);
            r.set_bit(0, self.bit(i));
            if r.cmp_unsigned(d).is_ge() {
                r = r.sub(d);
                q.set_bit(i, true);
            }
        }
        (q, r)
    }
    /// Cociente y resto en complemento a dos, truncando hacia cero.
    pub fn div_rem_signed(&self, d: &Bits) -> (Self, Self) {
        let neg_if = |v: Bits, c: bool| if c { v.neg() } else { v };
        let (q, r) = neg_if(self.clone(), self.msb()).div_rem(&neg_if(d.clone(), d.msb()));
        (neg_if(q, self.msb() != d.msb()), neg_if(r, self.msb()))
    }
    pub fn shl(&self, n: u64) -> Self {
        let mut r = Bits::zero(self.width);
        if n < self.width as u64 {
            r.write_slice(n as u32, &self.slice(0, self.width - n as u32));
        }
        r
    }
    pub fn shr(&self, n: u64) -> Self {
        if n >= self.width as u64 {
            Bits::zero(self.width)
        } else {
            self.slice(n as u32, self.width)
        }
    }
    /// Desplazamiento aritmético a la derecha.
    pub fn sshr(&self, n: u64) -> Self {
        if self.width == 0 {
            return self.clone();
        }
        let n = n.min(self.width as u64 - 1) as u32;
        self.slice(n, self.width - n).resize(self.width, true)
    }
    pub fn cmp_unsigned(&self, o: &Bits) -> Ordering {
        let n = self.words.len().max(o.words.len());
        for i in (0..n).rev() {
            let a = self.words.get(i).copied().unwrap_or(0);
            let b = o.words.get(i).copied().unwrap_or(0);
            if a != b {
                return a.cmp(&b);
            }
        }
        Ordering::Equal
    }
    /// Comparación en complemento a dos (mismos anchos).
    pub fn cmp_signed(&self, o: &Bits) -> Ordering {
        match (self.msb(), o.msb()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => self.cmp_unsigned(o),
        }
    }
    pub fn reduce_and(&self) -> bool {
        *self == Bits::ones(self.width)
    }
    pub fn reduce_or(&self) -> bool {
        !self.is_zero()
    }
    pub fn reduce_xor(&self) -> bool {
        self.words.iter().map(|w| w.count_ones()).sum::<u32>() % 2 == 1
    }
    /// Hexadecimal sin prefijo, con `ceil(width/4)` dígitos.
    pub fn to_hex(&self) -> String {
        let digits = self.width.div_ceil(4).max(1);
        (0..digits)
            .rev()
            .map(|d| {
                let v = self.slice(d * 4, 4).to_u64() as u32;
                char::from_digit(v, 16).unwrap_or('0')
            })
            .collect()
    }
    /// Binario MSB primero sin prefijo.
    pub fn to_bin(&self) -> String {
        if self.width == 0 {
            return "0".into();
        }
        (0..self.width).rev().map(|i| if self.bit(i) { '1' } else { '0' }).collect()
    }
}

impl fmt::Debug for Bits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}'h{}", self.width, self.to_hex())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_matches_u128() {
        let mut s = 0x1234_5678_9abc_def1u64;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for w in [1u32, 3, 8, 31, 32, 33, 63, 64, 65, 100, 127] {
            for _ in 0..200 {
                let m = (1u128 << w) - 1;
                let (a, b) =
                    ((((rnd() as u128) << 64) | rnd() as u128) & m, (((rnd() as u128) << 64) | rnd() as u128) & m);
                let mk = |v: u128| {
                    Bits::concat(&Bits::from_u64(64, (v >> 64) as u64), &Bits::from_u64(64, v as u64)).resize(w, false)
                };
                let (x, y) = (mk(a), mk(b));
                assert_eq!(x.add(&y), mk(a.wrapping_add(b) & m));
                assert_eq!(x.sub(&y), mk(a.wrapping_sub(b) & m));
                assert_eq!(x.mul(&y), mk(a.wrapping_mul(b) & m));
                assert_eq!(x.cmp_unsigned(&y), a.cmp(&b));
                let sx = |v: u128| ((v << (128 - w)) as i128) >> (128 - w);
                assert_eq!(x.cmp_signed(&y), sx(a).cmp(&sx(b)));
                let n = rnd() % w as u64;
                assert_eq!(x.shl(n), mk((a << n) & m));
                assert_eq!(x.shr(n), mk(a >> n));
                assert_eq!(x.sshr(n), mk((sx(a) >> n) as u128 & m));
                assert_eq!(
                    x.resize(128, true),
                    mk(0).resize(128, false).add(&{
                        let v = sx(a) as u128;
                        Bits::concat(&Bits::from_u64(64, (v >> 64) as u64), &Bits::from_u64(64, v as u64))
                    })
                );
            }
        }
    }

    /// `write_slice` y `slice` trabajan por palabras: deben coincidir con la definición bit a bit.
    #[test]
    fn slices_match_bit_by_bit() {
        let mut v = Bits::zero(200);
        (0..200).filter(|i| i * i % 7 < 3).for_each(|i| v.set_bit(i, true));
        for (target, lsb, width) in [
            (300, 0, 200),
            (300, 63, 65),
            (300, 64, 64),
            (300, 61, 200),
            (130, 100, 200),
            (64, 64, 5),
            (8, u32::MAX, 9),
        ] {
            for base in [Bits::zero(target), Bits::ones(target)] {
                let part = v.slice(3, width);
                (0..width).for_each(|i| assert_eq!(part.bit(i), v.bit(3 + i)));
                let mut got = base.clone();
                got.write_slice(lsb, &part);
                let mut want = base;
                for (i, bit) in part.iter().enumerate() {
                    if let Some(p) = lsb.checked_add(i as u32) {
                        want.set_bit(p, bit);
                    }
                }
                assert_eq!(got, want, "{target} {lsb} {width}");
            }
        }
    }

    #[test]
    fn text_and_slices() {
        let b = Bits::from_u64(12, 0xabc);
        assert_eq!(b.to_hex(), "abc");
        assert_eq!(b.slice(4, 4).to_hex(), "b");
        assert_eq!(b.slice(8, 8).to_hex(), "0a");
        assert_eq!(Bits::from_u64(3, 5).to_bin(), "101");
        assert!(Bits::ones(70).reduce_and());
        assert_eq!(Bits::ones(70).try_u64(), None);
    }
}
