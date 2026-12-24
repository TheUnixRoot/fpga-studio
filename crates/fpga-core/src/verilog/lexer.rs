//! Análisis léxico con preprocesador integrado (`` `define `` sin argumentos y `` `ifdef ``).

use super::Diags;
use crate::error::Loc;
use std::collections::HashMap;

/// Tokens tras expandir macros (cota de memoria).
const MAX_TOKENS: usize = 1_000_000;
/// Bytes de texto expandido en total: una cadena de macros vacías crecería sin producir tokens.
const MAX_EXPANDED: usize = 4_000_000;
const MAX_MACRO_DEPTH: usize = 32;
const MAX_IDENT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tok<'s> {
    Ident(&'s str),
    Kw(&'s str),
    /// Tarea o función del sistema, con el `$`.
    Sys(&'s str),
    /// Dígitos decimales sin base (con posibles `_`).
    Dec(&'s str),
    /// `1.5`, `2e3`: solo es válido como retardo.
    Real(&'s str),
    /// `'sh1F`: base en minúscula y dígitos; el tamaño, si existe, es el token `Dec` anterior.
    Based {
        signed: bool,
        base: char,
        digits: &'s str,
    },
    /// Contenido sin comillas ni procesar escapes.
    Str(&'s str),
    Op(&'static str),
    Eof,
}

#[derive(Debug, Clone, Copy)]
pub struct Token<'s> {
    pub tok: Tok<'s>,
    pub loc: Loc,
}

/// De más largo a más corto: el primero que casa es el correcto.
const OPERATORS: &[&str] = &[
    "<<<", ">>>", "===", "!==", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "**", "~&", "~|", "~^", "^~", "+:",
    "-:", "->", "+", "-", "*", "/", "%", "&", "|", "^", "~", "!", "<", ">", "?", ":", ";", ",", ".", "(", ")", "[",
    "]", "{", "}", "=", "@", "#",
];

const KEYWORDS: &[&str] = &[
    "always",
    "and",
    "assign",
    "automatic",
    "begin",
    "buf",
    "bufif0",
    "bufif1",
    "case",
    "casex",
    "casez",
    "cell",
    "cmos",
    "config",
    "deassign",
    "default",
    "defparam",
    "design",
    "disable",
    "edge",
    "else",
    "end",
    "endcase",
    "endconfig",
    "endfunction",
    "endgenerate",
    "endmodule",
    "endprimitive",
    "endspecify",
    "endtable",
    "endtask",
    "event",
    "for",
    "force",
    "forever",
    "fork",
    "function",
    "generate",
    "genvar",
    "highz0",
    "highz1",
    "if",
    "ifnone",
    "incdir",
    "include",
    "initial",
    "inout",
    "input",
    "instance",
    "integer",
    "join",
    "large",
    "liblist",
    "library",
    "localparam",
    "macromodule",
    "medium",
    "module",
    "nand",
    "negedge",
    "nmos",
    "nor",
    "noshowcancelled",
    "not",
    "notif0",
    "notif1",
    "or",
    "output",
    "parameter",
    "pmos",
    "posedge",
    "primitive",
    "pull0",
    "pull1",
    "pulldown",
    "pullup",
    "pulsestyle_ondetect",
    "pulsestyle_onevent",
    "rcmos",
    "real",
    "realtime",
    "reg",
    "release",
    "repeat",
    "rnmos",
    "rpmos",
    "rtran",
    "rtranif0",
    "rtranif1",
    "scalared",
    "showcancelled",
    "signed",
    "small",
    "specify",
    "specparam",
    "strong0",
    "strong1",
    "supply0",
    "supply1",
    "table",
    "task",
    "time",
    "tran",
    "tranif0",
    "tranif1",
    "tri",
    "tri0",
    "tri1",
    "triand",
    "trior",
    "trireg",
    "unsigned",
    "use",
    "vectored",
    "wait",
    "wand",
    "weak0",
    "weak1",
    "while",
    "wire",
    "wor",
    "xnor",
    "xor",
];

/// Rama de `` `ifdef `` en curso.
struct Cond {
    /// El contexto exterior emite tokens.
    outer: bool,
    active: bool,
    /// Ya se ha elegido una rama.
    taken: bool,
    seen_else: bool,
    loc: Loc,
}

struct Lexer<'s, 'd> {
    diags: &'d mut Diags,
    out: Vec<Token<'s>>,
    macros: HashMap<&'s str, &'s str>,
    conds: Vec<Cond>,
    expanded: usize,
}

/// Cursor sobre el fuente o sobre el cuerpo de una macro.
struct Cursor<'s> {
    text: &'s str,
    pos: usize,
    at: Loc,
    /// En el cuerpo de una macro todo se atribuye al punto de uso.
    fixed: bool,
}

impl<'s> Cursor<'s> {
    fn rest(&self) -> &'s str {
        self.text.get(self.pos..).unwrap_or("")
    }
    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }
    fn byte(&self, ahead: usize) -> u8 {
        self.text.as_bytes().get(self.pos + ahead).copied().unwrap_or(0)
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        if !self.fixed {
            if c == '\n' {
                self.at = Loc::new(self.at.line + 1, 1);
            } else {
                self.at.col += 1;
            }
        }
        Some(c)
    }
    fn skip(&mut self, n: usize) {
        for _ in 0..n {
            self.bump();
        }
    }
    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'s str {
        let start = self.pos;
        while self.peek().is_some_and(&f) {
            self.bump();
        }
        self.text.get(start..self.pos).unwrap_or("")
    }
    fn skip_blanks(&mut self) {
        self.take_while(|c| c == ' ' || c == '\t' || c == '\r');
    }
    /// Consume hasta `end` incluido. `false` si no aparece.
    fn skip_past(&mut self, end: &str) -> bool {
        while self.pos < self.text.len() {
            if self.rest().starts_with(end) {
                self.skip(end.len());
                return true;
            }
            self.bump();
        }
        false
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// Devuelve siempre al menos el token `Eof`. Los errores quedan en `diags`.
pub fn tokenize<'s>(src: &'s str, diags: &mut Diags) -> Vec<Token<'s>> {
    let mut lx = Lexer { diags, out: Vec::new(), macros: HashMap::new(), conds: Vec::new(), expanded: 0 };
    // La marca de orden de bytes de los editores de Windows no cuenta como columna.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut cur = Cursor { text: src, pos: 0, at: Loc::new(1, 1), fixed: false };
    lx.run(&mut cur, 0);
    if let Some(c) = lx.conds.last() {
        let loc = c.loc;
        let _ = lx.diags.error::<()>("SYNTAX", "`ifdef sin su `endif", loc);
    }
    lx.out.push(Token { tok: Tok::Eof, loc: cur.at });
    let Lexer { diags, out, macros, .. } = lx;
    diags.macros = macros.keys().map(|k| k.to_string()).collect();
    out
}

impl<'s> Lexer<'s, '_> {
    fn error(&mut self, code: &str, msg: impl Into<String>, loc: Loc) {
        let _ = self.diags.error::<()>(code, msg, loc);
    }
    fn active(&self) -> bool {
        self.conds.last().is_none_or(|c| c.active)
    }
    fn push(&mut self, tok: Tok<'s>, loc: Loc) {
        if self.out.len() >= MAX_TOKENS {
            let _ = self.diags.fatal::<()>("LIMIT", "demasiados tokens tras expandir las macros", loc);
        } else if self.active() {
            self.out.push(Token { tok, loc });
        }
    }

    fn run(&mut self, cur: &mut Cursor<'s>, depth: usize) {
        while let Some(c) = cur.peek() {
            if self.diags.fatal {
                return;
            }
            let loc = cur.at;
            let continued = cur.fixed && c == '\\' && matches!(cur.byte(1), b'\n' | b'\r' | b' ' | 0);
            if c.is_whitespace() || c == '\u{feff}' || continued {
                cur.bump();
            } else if cur.rest().starts_with("//") {
                cur.take_while(|c| c != '\n');
            } else if cur.rest().starts_with("/*") {
                cur.skip(2);
                if !cur.skip_past("*/") {
                    self.error("SYNTAX", "comentario /* sin cerrar", loc);
                }
            } else if c == '"' {
                self.string(cur, loc);
            } else if c == '`' {
                self.directive(cur, loc, depth);
            } else if !self.active() {
                cur.bump();
            } else {
                self.token(cur, c, loc);
            }
        }
    }

    fn string(&mut self, cur: &mut Cursor<'s>, loc: Loc) {
        cur.bump();
        let start = cur.pos;
        loop {
            match cur.peek() {
                Some('"') => break,
                Some('\\') => cur.skip(2),
                None | Some('\n') => {
                    if self.active() {
                        self.error("SYNTAX", "cadena de texto sin cerrar", loc);
                    }
                    return;
                }
                Some(_) => {
                    cur.bump();
                }
            }
        }
        let text = cur.text.get(start..cur.pos).unwrap_or("");
        cur.bump();
        self.push(Tok::Str(text), loc);
    }

    fn ident(&mut self, cur: &mut Cursor<'s>, loc: Loc) -> &'s str {
        let name = cur.take_while(is_ident_char);
        if name.len() > MAX_IDENT {
            self.error("LIMIT", format!("identificador de más de {MAX_IDENT} caracteres"), loc);
        }
        name
    }

    fn token(&mut self, cur: &mut Cursor<'s>, c: char, loc: Loc) {
        if is_ident_start(c) {
            let name = self.ident(cur, loc);
            let kw = KEYWORDS.binary_search(&name).is_ok();
            self.push(if kw { Tok::Kw(name) } else { Tok::Ident(name) }, loc);
        } else if c == '\\' {
            cur.bump();
            let name = cur.take_while(|c| c.is_ascii_graphic());
            if name.is_empty() {
                self.error("SYNTAX", "identificador escapado vacío", loc);
            } else if name.len() > MAX_IDENT {
                self.error("LIMIT", format!("identificador de más de {MAX_IDENT} caracteres"), loc);
            }
            self.push(Tok::Ident(name), loc);
        } else if c == '$' && is_ident_start(cur.byte(1) as char) {
            let start = cur.pos;
            cur.bump();
            self.ident(cur, loc);
            self.push(Tok::Sys(cur.text.get(start..cur.pos).unwrap_or("")), loc);
        } else if c.is_ascii_digit() {
            let start = cur.pos;
            let digits = cur.take_while(|c| c.is_ascii_digit() || c == '_');
            let next = cur.byte(0);
            let exp = matches!(next, b'e' | b'E')
                && (cur.byte(1).is_ascii_digit() || matches!(cur.byte(1), b'+' | b'-') && cur.byte(2).is_ascii_digit());
            if next == b'.' && cur.byte(1).is_ascii_digit() || exp {
                cur.take_while(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_');
                return self.push(Tok::Real(cur.text.get(start..cur.pos).unwrap_or("")), loc);
            } else if is_ident_start(next as char) {
                let rest = cur.take_while(is_ident_char);
                let hex = rest.strip_prefix(['x', 'X']).filter(|_| digits == "0");
                let swapped = matches!(rest, "b" | "o" | "d" | "h") && cur.byte(0) == b'\'';
                if swapped {
                    // Se salta el resto para no notificar también el apóstrofo suelto.
                    cur.take_while(|c| c == '\'' || is_ident_char(c));
                }
                let msg = match hex {
                    _ if swapped => format!("la base va detrás del apóstrofo: {digits}'{rest}..."),
                    Some(hex) => format!("en Verilog no existe '0x{hex}': escribe el ancho y la base, p. ej. 8'h{hex}"),
                    None => "número mal formado: contiene letras (¿falta la base, p. ej. 8'h...?)".to_string(),
                };
                self.error("SYNTAX", msg, loc);
            }
            self.push(Tok::Dec(digits), loc);
        } else if c == '\'' {
            self.based(cur, loc);
        } else if cur.rest().starts_with("(*") && !self.is_star_list(cur) {
            if !cur.skip_past("*)") {
                self.error("SYNTAX", "atributo (* sin cerrar", loc);
            }
        } else if let Some(op) = OPERATORS.iter().find(|op| cur.rest().starts_with(**op)) {
            cur.skip(op.len());
            self.push(Tok::Op(op), loc);
        } else {
            // Un identificador con tildes o eñes daría un error por cada letra: se consume entero.
            let accented = c.is_alphabetic();
            cur.take_while(|x| x == c || accented && (is_ident_char(x) || x.is_alphabetic()));
            let hint = match c {
                '’' | '‘' | '´' | '“' | '”' => {
                    " (comilla tipográfica, típica al copiar de un PDF o de Word: escribe la del teclado)"
                }
                '–' | '—' | '−' => " (es un guion tipográfico: escribe el signo menos del teclado)",
                _ if accented => "; los nombres solo admiten letras sin tilde ni eñe, dígitos y '_'",
                _ => "",
            };
            self.error("SYNTAX", format!("carácter inesperado '{}'{hint}", c.escape_debug()), loc);
        }
    }

    /// Distingue `@(*)` del comienzo de un atributo `(* ... *)`.
    fn is_star_list(&self, cur: &Cursor<'s>) -> bool {
        cur.rest().get(2..).is_some_and(|r| r.trim_start().starts_with(')'))
    }

    fn based(&mut self, cur: &mut Cursor<'s>, loc: Loc) {
        cur.bump();
        let signed = matches!(cur.byte(0), b's' | b'S');
        if signed {
            cur.bump();
        }
        let base = cur.peek().unwrap_or(' ').to_ascii_lowercase();
        if !matches!(base, 'b' | 'o' | 'd' | 'h') {
            return self.error("SYNTAX", "se esperaba una base ('b, 'o, 'd o 'h) tras el apóstrofo", loc);
        }
        cur.bump();
        cur.take_while(char::is_whitespace);
        let digits = cur.take_while(|c| c.is_ascii_alphanumeric() || c == '_' || c == '?');
        self.push(Tok::Based { signed, base, digits }, loc);
    }

    fn directive(&mut self, cur: &mut Cursor<'s>, loc: Loc, depth: usize) {
        cur.bump();
        let name = self.ident(cur, loc);
        if depth > 0 && matches!(name, "define" | "undef" | "ifdef" | "ifndef" | "else" | "elsif" | "endif") {
            return self.error("UNSUPPORTED", format!("`{name} dentro de una macro no está soportado"), loc);
        }
        match name {
            "ifdef" | "ifndef" => {
                let defined = self.macro_name(cur, loc).is_some_and(|n| self.macros.contains_key(n));
                let outer = self.active();
                let active = outer && (defined == (name == "ifdef"));
                self.conds.push(Cond { outer, active, taken: active, seen_else: false, loc });
            }
            "elsif" | "else" => {
                let hit = name == "else" || self.macro_name(cur, loc).is_some_and(|n| self.macros.contains_key(n));
                match self.conds.last_mut() {
                    Some(c) if !c.seen_else => {
                        c.active = c.outer && !c.taken && hit;
                        c.taken |= c.active;
                        c.seen_else = name == "else";
                    }
                    _ => self.error("SYNTAX", format!("`{name} sin su `ifdef"), loc),
                }
            }
            "endif" => {
                if self.conds.pop().is_none() {
                    self.error("SYNTAX", "`endif sin su `ifdef", loc);
                }
            }
            _ if !self.active() => {}
            "define" => self.define(cur, loc),
            "undef" => {
                if let Some(n) = self.macro_name(cur, loc) {
                    self.macros.remove(n);
                }
            }
            "timescale" | "default_nettype" => {
                cur.take_while(|c| c != '\n');
            }
            "resetall" | "celldefine" | "endcelldefine" => {}
            "" => self.error("SYNTAX", "se esperaba un nombre de macro o directiva tras `", loc),
            _ => match self.macros.get(name) {
                Some(body) => {
                    self.expanded += body.len() + 1;
                    if depth >= MAX_MACRO_DEPTH || self.expanded > MAX_EXPANDED {
                        let msg = format!("la macro `{name} es recursiva o se expande demasiado");
                        let _ = self.diags.fatal::<()>("LIMIT", msg, loc);
                        return;
                    }
                    let mut inner = Cursor { text: body, pos: 0, at: loc, fixed: true };
                    self.run(&mut inner, depth + 1);
                }
                None if name == "include" => {
                    let msg = "`include no está soportado: copia en este mismo texto los módulos que necesites";
                    self.error("UNSUPPORTED", msg, loc);
                }
                None if matches!(name, "line" | "pragma" | "unconnected_drive" | "nounconnected_drive") => {
                    self.error("UNSUPPORTED", format!("la directiva `{name} no está soportada"), loc);
                }
                None => self.error("UNDECLARED", format!("la macro `{name} no está definida"), loc),
            },
        }
    }

    fn macro_name(&mut self, cur: &mut Cursor<'s>, loc: Loc) -> Option<&'s str> {
        cur.skip_blanks();
        let name = if cur.peek().is_some_and(is_ident_start) { self.ident(cur, loc) } else { "" };
        if name.is_empty() {
            self.error("SYNTAX", "falta el nombre de la macro", loc);
        }
        (!name.is_empty()).then_some(name)
    }

    /// El cuerpo llega hasta el fin de línea; una barra invertida final lo continúa en la siguiente.
    fn define(&mut self, cur: &mut Cursor<'s>, loc: Loc) {
        let Some(name) = self.macro_name(cur, loc) else { return };
        if cur.peek() == Some('(') {
            self.error("UNSUPPORTED", "las macros `define con argumentos no están soportadas", loc);
        }
        let start = cur.pos;
        while cur.take_while(|c| c != '\n').trim_end().ends_with('\\') && cur.bump().is_some() {}
        self.macros.insert(name, cur.text.get(start..cur.pos).unwrap_or(""));
    }
}
