//! Modelo tipado del JSON de `write_json`: conserva el orden de las claves y convierte los valores
//! anómalos en marcadores para que el importador pueda nombrar el módulo, la celda y el puerto.

use serde::de::{Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;
use std::marker::PhantomData;

/// Objeto JSON en orden de aparición y sin claves repetidas.
pub(super) struct Map<T>(pub Vec<(String, T)>);

impl<T> Default for Map<T> {
    fn default() -> Self {
        Map(Vec::new())
    }
}

impl<T> Map<T> {
    pub fn get(&self, key: &str) -> Option<&T> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Map<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for V<T> {
            type Value = Map<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("un objeto JSON")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Map<T>, A::Error> {
                let mut v = Vec::new();
                while let Some(e) = a.next_entry::<String, T>()? {
                    v.push(e);
                }
                let mut keys: Vec<&str> = v.iter().map(|(k, _)| k.as_str()).collect();
                keys.sort_unstable();
                if let Some(w) = keys.windows(2).find(|w| w[0] == w[1]) {
                    return Err(A::Error::custom(format!("clave repetida '{}'", w[0])));
                }
                Ok(Map(v))
            }
        }
        d.deserialize_map(V(PhantomData))
    }
}

/// Bit de una conexión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bit {
    Zero,
    One,
    /// `"x"` o `"z"`: sin valor definido o sin conectar.
    Undef,
    Net(u64),
    /// Cualquier otra cosa (negativos, decimales, objetos...).
    Bad,
}

/// Valor de un parámetro o atributo.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Param {
    Int(i128),
    /// Cadena binaria (MSB primero) o texto (con un espacio final si se confunde con binario).
    Str(String),
    Bad,
}

macro_rules! scalar_visitor {
    ($t:ident, $what:literal, int($i:ident) => $int:expr, str($s:ident) => $str:expr) => {
        impl<'de> Deserialize<'de> for $t {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = $t;
                    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                        f.write_str($what)
                    }
                    fn visit_u64<E: Error>(self, v: u64) -> Result<$t, E> {
                        let $i = i128::from(v);
                        Ok($int)
                    }
                    fn visit_i64<E: Error>(self, v: i64) -> Result<$t, E> {
                        let $i = i128::from(v);
                        Ok($int)
                    }
                    fn visit_str<E: Error>(self, $s: &str) -> Result<$t, E> {
                        Ok($str)
                    }
                    fn visit_f64<E: Error>(self, _: f64) -> Result<$t, E> {
                        Ok($t::Bad)
                    }
                    fn visit_bool<E: Error>(self, _: bool) -> Result<$t, E> {
                        Ok($t::Bad)
                    }
                    fn visit_unit<E: Error>(self) -> Result<$t, E> {
                        Ok($t::Bad)
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<$t, A::Error> {
                        while a.next_element::<IgnoredAny>()?.is_some() {}
                        Ok($t::Bad)
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<$t, A::Error> {
                        while a.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                        Ok($t::Bad)
                    }
                }
                d.deserialize_any(V)
            }
        }
    };
}

scalar_visitor!(Bit, "un bit (entero o \"0\"/\"1\"/\"x\"/\"z\")",
int(v) => u64::try_from(v).map_or(Bit::Bad, Bit::Net),
str(s) => match s {
    "0" => Bit::Zero,
    "1" => Bit::One,
    "x" | "z" => Bit::Undef,
    _ => Bit::Bad,
});
scalar_visitor!(Param, "un entero o una cadena",
    int(v) => Param::Int(v),
    str(s) => Param::Str(s.to_owned()));

impl Param {
    /// Valor booleano de un atributo (`1`, `"1"`, `"000...01"`).
    pub fn truthy(&self) -> bool {
        match self {
            Param::Int(v) => *v != 0,
            Param::Str(s) => s.contains('1'),
            Param::Bad => false,
        }
    }
    /// Bit `i` contando desde el LSB: `None` si no es un valor numérico, `Some(None)` si es `x`/`z`.
    fn digit(&self, i: usize) -> Option<Option<bool>> {
        match self {
            // Los enteros de `-compat-int` son de 32 bits con signo.
            Param::Int(v) => Some(Some(v >> i.min(127) & 1 == 1)),
            Param::Str(s) => {
                let b = s.as_bytes();
                match b.len().checked_sub(i + 1).map(|k| b[k]) {
                    Some(b'1') => Some(Some(true)),
                    Some(b'x' | b'X' | b'z' | b'Z') => Some(None),
                    Some(b'0') | None => Some(Some(false)),
                    Some(_) => None,
                }
            }
            Param::Bad => None,
        }
    }
    /// Los `width` bits bajos, LSB primero (`None` = `x`). Error si no es numérico o no cabe.
    pub fn bits(&self, width: usize) -> Option<Vec<Option<bool>>> {
        let v: Vec<Option<bool>> = (0..width).map(|i| self.digit(i)).collect::<Option<_>>()?;
        let fits = match self {
            Param::Str(s) => (width..s.len()).all(|i| matches!(self.digit(i), Some(None | Some(false)))),
            _ => true,
        };
        fits.then_some(v)
    }
    /// Entero con signo si está completamente definido (las cadenas se leen sin signo).
    pub fn int(&self) -> Option<i128> {
        match self {
            Param::Int(v) => Some(*v),
            Param::Str(s) if !s.is_empty() => {
                self.bits(64)?.iter().rev().try_fold(0i128, |acc, b| b.map(|b| acc << 1 | i128::from(b)))
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Dir {
    Input,
    Output,
    Inout,
}

#[derive(Deserialize)]
pub(super) struct Root {
    pub modules: Map<Module>,
}

#[derive(Deserialize)]
pub(super) struct Module {
    #[serde(default)]
    pub attributes: Map<Param>,
    #[serde(default)]
    pub ports: Map<Port>,
    #[serde(default)]
    pub cells: Map<Cell>,
    #[serde(default)]
    pub netnames: Map<NetName>,
}

impl Module {
    pub fn attr(&self, name: &str) -> bool {
        self.attributes.get(name).is_some_and(Param::truthy)
    }
    pub fn is_blackbox(&self) -> bool {
        self.attr("blackbox") || self.attr("whitebox")
    }
}

#[derive(Deserialize)]
pub(super) struct Port {
    pub direction: Dir,
    pub bits: Vec<Bit>,
}

#[derive(Deserialize)]
pub(super) struct Cell {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub parameters: Map<Param>,
    #[serde(default)]
    pub connections: Map<Vec<Bit>>,
}

#[derive(Deserialize)]
pub(super) struct NetName {
    hide_name: Option<Param>,
    pub bits: Vec<Bit>,
    #[serde(default)]
    pub attributes: Map<Param>,
}

impl NetName {
    pub fn hidden(&self) -> bool {
        self.hide_name.as_ref().is_some_and(Param::truthy)
    }
}
