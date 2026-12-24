//! Parser descendente recursivo. Un único contador limita toda la recursión, y cada expresión
//! lleva su profundidad para acotar también las cadenas asociativas por la izquierda.

use super::ast::*;
use super::lexer::{Tok, Token};
use super::{Diags, R};
use crate::bits::Bits;
use crate::design::limits::{MAX_NESTING, MAX_WIDTH};
use crate::error::Loc;
use crate::netlist::PortDir;
use std::rc::Rc;

/// `top` es el módulo superior pedido, si lo hay.
pub fn parse<'s>(toks: Vec<Token<'s>>, top: Option<&str>, diags: &mut Diags) -> Vec<Module<'s>> {
    let mut p = Parser { toks, pos: 0, depth: 0, failed: false, diags };
    let mut modules = Vec::new();
    let mut testbench: Option<Ident<'s>> = None;
    while p.peek() != Tok::Eof && !p.diags.fatal {
        if let Some((name, end)) = p.testbench() {
            p.pos = end;
            let mut msg = format!("'{}' es un banco de pruebas (sin puertos y con código de simulación): ", name.name);
            if top == Some(name.name) {
                msg.push_str("no se puede sintetizar. Elige como superior el módulo que prueba");
                let _ = p.diags.error::<()>("TESTBENCH", msg, name.loc);
            } else {
                msg.push_str("se ignora, aquí los estímulos se dan con los mandos de la placa");
                p.diags.info("TESTBENCH", msg, name.loc);
            }
            testbench = Some(name);
        } else if p.eat("module") || p.eat("macromodule") {
            if let Ok(m) = p.module() {
                modules.push(m);
            }
        } else {
            let msg = match p.peek() {
                Tok::Ident(w) | Tok::Kw(w)
                    if ["library", "use", "entity", "architecture"].contains(&w.to_lowercase().as_str()) =>
                {
                    Some("esto parece VHDL: aquí solo se admite Verilog")
                }
                Tok::Op(";") => Some("sobra este ';': 'endmodule' no lo lleva"),
                _ => None,
            };
            let _ = match msg {
                Some(msg) => p.diags.error::<()>("SYNTAX", msg, p.loc()),
                None => p.unexpected("'module'"),
            };
            while p.peek() != Tok::Eof && !p.is("module") {
                p.bump();
            }
        }
    }
    if modules.is_empty() && p.diags.errors == 0 {
        let (msg, loc) = match testbench {
            Some(t) => ("el fuente solo contiene un banco de pruebas: falta el módulo que se quiere probar", t.loc),
            None => ("el fuente no contiene ningún módulo", Loc::new(1, 1)),
        };
        let _ = p.diags.error::<()>("SYNTAX", msg, loc);
    }
    modules
}

struct Parser<'s, 'd> {
    toks: Vec<Token<'s>>,
    pos: usize,
    depth: usize,
    /// Ya hubo un error en este módulo: los `end` sueltos son consecuencia suya.
    failed: bool,
    diags: &'d mut Diags,
}

/// Tareas del sistema sin efecto en el hardware.
const IGNORED_TASKS: &[&str] = &[
    "$display",
    "$displayb",
    "$displayh",
    "$displayo",
    "$write",
    "$writeb",
    "$writeh",
    "$writeo",
    "$monitor",
    "$monitoron",
    "$monitoroff",
    "$strobe",
    "$finish",
    "$stop",
    "$dumpfile",
    "$dumpvars",
    "$dumpon",
    "$dumpoff",
    "$dumpall",
    "$dumpflush",
    "$dumplimit",
    "$timeformat",
    "$printtimescale",
    "$fflush",
    "$info",
    "$warning",
    "$error",
    "$fatal",
];

/// Palabras de SystemVerilog que en Verilog-2001 serían identificadores corrientes.
const SYSTEMVERILOG: &[(&str, &str)] = &[
    ("logic", "usa 'reg' si se asigna en un 'always' o 'wire' si no"),
    ("bit", "usa 'reg'"),
    ("byte", "usa 'reg signed [7:0]'"),
    ("int", "usa 'integer'"),
    ("always_ff", "usa 'always @(posedge ...)'"),
    ("always_comb", "usa 'always @*'"),
    ("always_latch", "usa 'always @*'"),
    ("typedef", "declara cada señal con su rango"),
    ("enum", "usa 'localparam' para los estados"),
    ("struct", "usa señales separadas"),
    ("import", "los paquetes no existen en Verilog-2001"),
    ("package", "los paquetes no existen en Verilog-2001"),
    ("interface", "usa puertos normales"),
    ("unique", "escribe solo 'case' o 'if'"),
    ("priority", "escribe solo 'case' o 'if'"),
    ("return", "asigna el resultado al nombre de la función"),
    ("break", "usa una condición en el 'for'"),
    ("continue", "usa un 'if' dentro del 'for'"),
];

/// Palabras de otros lenguajes que se escriben por costumbre.
const FOREIGN: &[(&str, &str)] = &[
    ("elif", "else if"),
    ("elsif", "else if"),
    ("elseif", "else if"),
    ("switch", "case"),
    ("then", "begin"),
    ("endif", "end"),
    ("endalways", "end"),
];

/// Explicación si `name` es una palabra clave de SystemVerilog o de otro lenguaje.
fn foreign_word(name: &str) -> Option<String> {
    let find = |list: &[(&str, &'static str)]| list.iter().find(|(k, _)| *k == name).map(|(_, hint)| *hint);
    find(SYSTEMVERILOG)
        .map(|hint| format!("'{name}' es de SystemVerilog, no de Verilog-2001: {hint}"))
        .or_else(|| find(FOREIGN).map(|right| format!("'{name}' no existe en Verilog: escribe '{right}'")))
}

fn binary_op(op: &str) -> Option<(u8, BinOp)> {
    use BinOp::*;
    Some(match op {
        "**" => (11, Pow),
        "*" => (10, Mul),
        "/" => (10, Div),
        "%" => (10, Mod),
        "+" => (9, Add),
        "-" => (9, Sub),
        "<<" | "<<<" => (8, Shl),
        ">>" => (8, Shr),
        ">>>" => (8, Sshr),
        "<" => (7, Lt),
        "<=" => (7, Le),
        ">" => (7, Gt),
        ">=" => (7, Ge),
        "==" | "===" => (6, Eq),
        "!=" | "!==" => (6, Ne),
        "&" => (5, And),
        "^" => (4, Xor),
        "~^" | "^~" => (4, Xnor),
        "|" => (3, Or),
        "&&" => (2, LogAnd),
        "||" => (1, LogOr),
        _ => return None,
    })
}

fn unary_op(op: &str) -> Option<UnOp> {
    Some(match op {
        "+" => UnOp::Plus,
        "-" => UnOp::Neg,
        "~" => UnOp::Not,
        "!" => UnOp::LogNot,
        "&" => UnOp::RedAnd(false),
        "~&" => UnOp::RedAnd(true),
        "|" => UnOp::RedOr(false),
        "~|" => UnOp::RedOr(true),
        "^" => UnOp::RedXor(false),
        "~^" | "^~" => UnOp::RedXor(true),
        _ => return None,
    })
}

/// Rango y signo de una declaración.
type VecType<'s> = (bool, Option<Range<'s>>);

impl<'s> Parser<'s, '_> {
    fn token(&self) -> Token<'s> {
        let last = Token { tok: Tok::Eof, loc: Loc::default() };
        self.toks.get(self.pos).or(self.toks.last()).copied().unwrap_or(last)
    }
    fn peek(&self) -> Tok<'s> {
        self.token().tok
    }
    fn peek_at(&self, ahead: usize) -> Tok<'s> {
        self.toks.get(self.pos + ahead).map_or(Tok::Eof, |t| t.tok)
    }
    fn loc(&self) -> Loc {
        self.token().loc
    }
    fn bump(&mut self) {
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
    }
    fn is(&self, text: &str) -> bool {
        matches!(self.peek(), Tok::Kw(t) if t == text) || matches!(self.peek(), Tok::Op(t) if t == text)
    }
    fn eat(&mut self, text: &str) -> bool {
        let hit = self.is(text);
        if hit {
            self.bump();
        }
        hit
    }
    fn expect(&mut self, text: &str) -> R<()> {
        if self.eat(text) {
            Ok(())
        } else {
            self.unexpected(&format!("'{text}'"))
        }
    }
    fn unexpected<T>(&mut self, wanted: &str) -> R<T> {
        let found = match self.peek() {
            Tok::Ident(s) | Tok::Kw(s) | Tok::Sys(s) | Tok::Dec(s) | Tok::Real(s) => format!("'{s}'"),
            Tok::Op(s) => format!("'{s}'"),
            Tok::Based { .. } => "una constante".into(),
            Tok::Str(_) => "una cadena".into(),
            Tok::Eof => "el final del fichero".into(),
        };
        let mut msg = format!("se esperaba {wanted} y se encontró {found}");
        let prev = self.pos.checked_sub(1).and_then(|p| self.toks.get(p)).map_or(0, |t| t.loc.line);
        if wanted == "';'" && prev > 0 && prev < self.loc().line {
            msg.push_str(&format!(" (¿falta un ';' al final de la línea {prev}?)"));
        } else if let Tok::Kw(k @ ("and" | "or" | "not" | "xor" | "nand" | "nor" | "xnor")) = self.peek() {
            msg.push_str(match k {
                "and" | "nand" => " (en una expresión, el Y lógico es '&&' y el de bits '&')",
                "or" | "nor" => " (en una expresión, el O lógico es '||' y el de bits '|')",
                "not" => " (en una expresión, la negación lógica es '!' y la de bits '~')",
                _ => " (en una expresión, el O exclusivo es '^')",
            });
        } else if self.is("=") && wanted == "')'" {
            msg.push_str(" (para comparar se usa '==')");
        }
        self.diags.error("SYNTAX", msg, self.loc())
    }
    fn unsupported<T>(&mut self, msg: impl Into<String>) -> R<T> {
        self.diags.error("UNSUPPORTED", msg, self.loc())
    }
    fn ident(&mut self, what: &str) -> R<Ident<'s>> {
        let loc = self.loc();
        match self.peek() {
            Tok::Ident(name) => {
                self.bump();
                Ok(Ident { name, loc })
            }
            Tok::Kw(k) => {
                let msg = format!("se esperaba {what} y se encontró la palabra reservada '{k}'");
                self.diags.error("SYNTAX", msg, loc)
            }
            _ => self.unexpected(what),
        }
    }
    fn too_deep<T>(&mut self, loc: Loc) -> R<T> {
        self.diags.fatal("LIMIT", format!("anidamiento excesivo (máximo {MAX_NESTING} niveles)"), loc)
    }
    fn enter(&mut self) -> R<()> {
        if self.depth >= MAX_NESTING {
            return self.too_deep(self.loc());
        }
        self.depth += 1;
        Ok(())
    }

    // ---------------------------------------------------------------- módulos

    /// Si aquí empieza un banco de pruebas: su nombre y la posición que sigue a su `endmodule`.
    ///
    /// Un módulo sin puertos no puede hacer nada en la placa; si además tiene retardos o tareas de
    /// simulación, está ahí para `iverilog` o similar y usa construcciones que no son sintetizables.
    fn testbench(&self) -> Option<(Ident<'s>, usize)> {
        let (true, Tok::Ident(name)) = (self.is("module"), self.peek_at(1)) else { return None };
        let id = Ident { name, loc: self.toks.get(self.pos + 1)?.loc };
        let mut at = self.pos + 2;
        if (self.toks.get(at)?.tok, self.toks.get(at + 1)?.tok) == (Tok::Op("("), Tok::Op(")")) {
            at += 2;
        }
        if self.toks.get(at)?.tok != Tok::Op(";") {
            return None;
        }
        let body = &self.toks[at..];
        let len = body.iter().position(|t| matches!(t.tok, Tok::Kw("endmodule" | "module") | Tok::Eof))?;
        // `#` también introduce parámetros: `m #(4) u (...)`, siempre tras un nombre.
        let is_testbench = body[..len].windows(2).any(|w| match (w[0].tok, w[1].tok) {
            (_, Tok::Kw("forever" | "wait")) => true,
            (_, Tok::Sys(name)) => !matches!(name, "$signed" | "$unsigned" | "$clog2"),
            (before, Tok::Op("#")) => !matches!(before, Tok::Ident(_)),
            _ => false,
        });
        (body[len].tok == Tok::Kw("endmodule") && is_testbench).then_some((id, at + len + 1))
    }

    fn module(&mut self) -> R<Module<'s>> {
        self.failed = false;
        let start = self.token();
        let opened = match start.tok {
            Tok::Ident(name) => format!("'{name}' (línea {})", start.loc.line),
            _ => format!("de la línea {}", start.loc.line),
        };
        let mut items = Vec::new();
        let header = self.module_header(&mut items);
        if header.is_err() {
            self.failed = true;
            self.skip_header();
        }
        loop {
            if self.diags.fatal {
                return Err(super::Reported);
            }
            if self.eat("endmodule") {
                break;
            }
            if self.peek() == Tok::Eof || self.is("module") {
                return self.unexpected(&format!("el 'endmodule' del módulo {opened}"));
            }
            let start = self.pos;
            let depth = self.depth;
            if self.item(&mut items).is_err() {
                self.failed = true;
                self.depth = depth;
                if self.pos == start {
                    self.bump();
                }
                self.sync();
            }
        }
        let (name, ports, header_params) = header?;
        Ok(Module { name, ports, header_params, items })
    }

    /// Tras un error en la cabecera, sus demás puertos no aportan nada: se salta hasta el `;` que la cierra.
    fn skip_header(&mut self) {
        const BODY: &[&str] = &["assign", "always", "initial", "endmodule", "module"];
        while !matches!(self.peek(), Tok::Eof | Tok::Op(";")) && !matches!(self.peek(), Tok::Kw(k) if BODY.contains(&k))
        {
            self.bump();
        }
    }

    /// Salta hasta algo que parezca el comienzo de otro elemento de módulo.
    fn sync(&mut self) {
        const STARTS: &[&str] = &[
            "assign",
            "always",
            "initial",
            "wire",
            "reg",
            "input",
            "output",
            "parameter",
            "localparam",
            "genvar",
            "function",
            "generate",
            "module",
            "endmodule",
        ];
        while self.peek() != Tok::Eof && !matches!(self.peek(), Tok::Kw(k) if STARTS.contains(&k)) {
            self.bump();
        }
    }

    #[allow(clippy::type_complexity)]
    fn module_header(&mut self, items: &mut Vec<Item<'s>>) -> R<(Ident<'s>, Vec<Ident<'s>>, Option<usize>)> {
        let name = self.ident("el nombre del módulo")?;
        let mut header_params = None;
        if self.eat("#") {
            self.expect("(")?;
            if !self.is(")") {
                self.params(false, true, items)?;
            }
            self.expect(")")?;
            header_params = Some(items.len());
        }
        let mut ports = Vec::new();
        if self.eat("(") {
            if matches!(self.peek(), Tok::Kw(_)) {
                self.ansi_ports(&mut ports, items)?;
            } else if !self.is(")") {
                loop {
                    if self.is(".") || self.is("{") {
                        return self.unsupported("las expresiones de puerto en la cabecera no están soportadas");
                    }
                    ports.push(self.ident("un nombre de puerto")?);
                    if !self.eat(",") {
                        break;
                    }
                }
            }
            self.expect(")")?;
        }
        self.expect(";")?;
        Ok((name, ports, header_params))
    }

    fn direction(&mut self) -> R<Option<PortDir>> {
        if self.is("inout") {
            return self.unsupported("los puertos 'inout' no están soportados: usa un 'input' y un 'output' separados");
        }
        Ok(if self.eat("input") {
            Some(PortDir::Input)
        } else if self.eat("output") {
            Some(PortDir::Output)
        } else {
            None
        })
    }

    fn port_type(&mut self) -> R<(VarKind, VecType<'s>)> {
        let kind = if self.eat("reg") {
            VarKind::Reg
        } else if self.eat("integer") {
            VarKind::Integer
        } else {
            self.eat("wire");
            VarKind::Wire
        };
        if let Tok::Kw(k) = self.peek() {
            if k != "signed" {
                return self.unsupported(format!("un puerto de tipo '{k}' no está soportado"));
            }
        }
        Ok((kind, self.vec_type()?))
    }

    /// `input logic d`, `int i`: un tipo de SystemVerilog delante de un nombre o de un rango.
    fn reject_foreign_type(&mut self) -> R<()> {
        if let (Tok::Ident(name), Tok::Ident(_) | Tok::Op("[") | Tok::Kw("signed")) = (self.peek(), self.peek_at(1)) {
            if let Some(msg) = foreign_word(name) {
                return self.unsupported(msg);
            }
        }
        Ok(())
    }

    fn vec_type(&mut self) -> R<VecType<'s>> {
        while self.eat("scalared") || self.eat("vectored") {}
        let signed = self.eat("signed");
        let range = if self.is("[") { Some(self.range()?) } else { None };
        if self.is("[") {
            return self.unsupported("los vectores empaquetados de varias dimensiones no están soportados");
        }
        Ok((signed, range))
    }

    fn range(&mut self) -> R<Range<'s>> {
        self.expect("[")?;
        let a = self.expr()?;
        self.expect(":")?;
        let b = self.expr()?;
        self.expect("]")?;
        Ok(Rc::new((a, b)))
    }

    fn ansi_ports(&mut self, ports: &mut Vec<Ident<'s>>, items: &mut Vec<Item<'s>>) -> R<()> {
        let mut current = None;
        loop {
            if let Some(dir) = self.direction()? {
                current = Some((dir, self.port_type()?));
            }
            let Some((dir, (kind, (signed, range)))) = current.clone() else {
                return self.unexpected("'input' u 'output'");
            };
            self.reject_foreign_type()?;
            if self.is(")") && !ports.is_empty() {
                return self.diags.error("SYNTAX", "sobra la coma que hay detrás del último puerto", self.loc());
            }
            let name = self.ident("un nombre de puerto")?;
            if self.is("[") {
                return self.unsupported("los puertos no pueden ser matrices");
            }
            let init = if self.eat("=") { Some(self.expr()?) } else { None };
            ports.push(name);
            items.push(Item::Decl(Decl { name, kind, dir: Some(dir), signed, range, array: None, init }));
            if !self.eat(",") {
                return Ok(());
            }
        }
    }

    /// Lista de parámetros. En la cabecera (`header`) la palabra `parameter` puede repetirse u omitirse.
    fn params(&mut self, local: bool, header: bool, items: &mut Vec<Item<'s>>) -> R<()> {
        let (mut integer, mut signed, mut range) = (false, false, None);
        let mut fresh = true;
        let mut local = local;
        loop {
            if header && (self.is("parameter") || self.is("localparam")) {
                local = self.is("localparam");
                self.bump();
                fresh = true;
            }
            if fresh {
                if self.is("real") || self.is("realtime") || self.is("time") {
                    return self.unsupported("los parámetros reales o de tiempo no son sintetizables");
                }
                integer = self.eat("integer");
                (signed, range) = self.vec_type()?;
                fresh = false;
            }
            let name = self.ident("un nombre de parámetro")?;
            self.expect("=")?;
            let value = self.expr()?;
            items.push(Item::Param(Param { name, local, integer, signed, range: range.clone(), value }));
            if !self.eat(",") {
                return Ok(());
            }
        }
    }

    // ---------------------------------------------------------------- elementos

    fn item(&mut self, out: &mut Vec<Item<'s>>) -> R<()> {
        self.enter()?;
        let r = self.item_inner(out);
        self.depth -= 1;
        r
    }

    fn item_inner(&mut self, out: &mut Vec<Item<'s>>) -> R<()> {
        let loc = self.loc();
        let kw = match self.peek() {
            Tok::Kw(k) => k,
            Tok::Op(";") => {
                self.bump();
                return Ok(());
            }
            Tok::Ident(name) => {
                // `switch u1 (...)` puede ser una instancia de un módulo que se llame así.
                let instance = matches!((self.peek_at(1), self.peek_at(2)), (Tok::Ident(_), Tok::Op("(")));
                if let Some(msg) = foreign_word(name).filter(|_| !instance) {
                    return self.unsupported(msg);
                }
                return self.instances(out);
            }
            Tok::Sys(name) => {
                return self.unsupported(format!("'{name}' debe estar dentro de un bloque 'initial' o 'always'"));
            }
            _ => return self.unexpected("un elemento de módulo"),
        };
        match kw {
            "parameter" | "localparam" => {
                self.bump();
                self.params(kw == "localparam", false, out)?;
                self.expect(";")
            }
            "input" | "output" | "inout" | "wire" | "reg" | "integer" => {
                let mut decls = Vec::new();
                self.declaration(&mut decls)?;
                out.extend(decls.into_iter().map(Item::Decl));
                Ok(())
            }
            "genvar" => {
                self.bump();
                loop {
                    out.push(Item::Genvar(self.ident("un nombre de genvar")?));
                    if !self.eat(",") {
                        return self.expect(";");
                    }
                }
            }
            "assign" => {
                self.bump();
                self.delay()?;
                loop {
                    let loc = self.loc();
                    let lhs = self.primary()?;
                    self.expect("=")?;
                    let rhs = self.expr()?;
                    out.push(Item::Assign { lhs, rhs, loc });
                    if !self.eat(",") {
                        return self.expect(";");
                    }
                }
            }
            "always" => {
                self.bump();
                let sens = self.sensitivity(loc)?;
                let body = self.statement()?;
                out.push(Item::Always { sens, body, loc });
                Ok(())
            }
            "initial" => {
                self.bump();
                out.push(Item::Initial(self.statement()?));
                Ok(())
            }
            "function" => {
                self.bump();
                out.push(Item::Function(self.function()?));
                Ok(())
            }
            "generate" => {
                self.bump();
                while !self.eat("endgenerate") {
                    if self.peek() == Tok::Eof || self.is("endmodule") {
                        return self.unexpected("'endgenerate'");
                    }
                    self.item(out)?;
                }
                Ok(())
            }
            "begin" => {
                let body = self.gen_block()?;
                if body.name.is_none() {
                    out.extend(body.items);
                } else {
                    let one = Literal { value: Bits::ones(1), signed: false, sized: true, wild: None, tristate: false };
                    let cond = self.mk(ExprKind::Num(one), loc, 0)?;
                    out.push(Item::GenIf { cond, then_b: body, else_b: None });
                }
                Ok(())
            }
            "for" => {
                self.bump();
                let header = self.for_header()?;
                let body = self.gen_block()?;
                out.push(Item::GenFor { header, body, loc });
                Ok(())
            }
            "if" => {
                self.bump();
                let cond = self.paren_expr()?;
                let then_b = self.gen_block()?;
                let else_b = if self.eat("else") { Some(self.gen_block()?) } else { None };
                out.push(Item::GenIf { cond, then_b, else_b });
                Ok(())
            }
            "case" => self.gen_case(out),
            "and" | "nand" | "or" | "nor" | "xor" | "xnor" | "not" | "buf" => self.gates(kw, out),
            "end" | "endcase" | "endgenerate" | "endfunction" | "endtask" | "else" if self.failed => {
                self.bump();
                Ok(())
            }
            "task" => {
                let r = self.unsupported("las tareas ('task') no están soportadas: usa una 'function' u otro módulo");
                while !matches!(self.peek(), Tok::Kw("endtask" | "endmodule") | Tok::Eof) {
                    self.bump();
                }
                r
            }
            "real" | "realtime" | "time" => self.unsupported(format!("el tipo '{kw}' no es sintetizable")),
            "tri" | "tri0" | "tri1" | "triand" | "trior" | "trireg" | "wand" | "wor" | "supply0" | "supply1" => {
                self.unsupported(format!("los nets de tipo '{kw}' no están soportados: usa 'wire'"))
            }
            "defparam" => self.unsupported("'defparam' no está soportado: usa #(.PARAM(valor)) al instanciar"),
            "else" => {
                let msg =
                    "'else' sin su 'if': falta un 'begin ... end' alrededor de las sentencias del 'if', o sobra un ';'";
                self.diags.error("SYNTAX", msg, loc)
            }
            "end" | "endcase" | "endfunction" | "endtask" => {
                self.diags.error("SYNTAX", format!("sobra este '{kw}': no cierra nada"), loc)
            }
            _ => self.unsupported(format!("'{kw}' no está soportado aquí")),
        }
    }

    /// `input`/`output`/`wire`/`reg`/`integer` ... `;` (en módulos, funciones y bloques con nombre).
    fn declaration(&mut self, out: &mut Vec<Decl<'s>>) -> R<()> {
        let dir = self.direction()?;
        let (kind, (signed, range)) = self.port_type()?;
        self.delay()?;
        loop {
            let name = self.ident("un nombre")?;
            let array = if self.is("[") { Some(self.range()?) } else { None };
            if self.is("[") {
                return self.unsupported("las memorias de varias dimensiones no están soportadas");
            }
            if array.is_some() && (dir.is_some() || kind == VarKind::Wire) {
                let msg =
                    "solo se admiten matrices de 'reg' (memorias): usa un vector ancho, p. ej. 'wire [4*8-1:0] v', y \
                           elige el elemento i con 'v[8*i +: 8]'";
                return self.diags.error("UNSUPPORTED", msg, name.loc);
            }
            let init = if self.eat("=") { Some(self.expr()?) } else { None };
            if array.is_some() && init.is_some() {
                let msg = "una memoria no admite inicializador: usa un bloque 'initial'";
                return self.diags.error("SYNTAX", msg, name.loc);
            }
            out.push(Decl { name, kind, dir, signed, range: range.clone(), array, init });
            if !self.eat(",") {
                return self.expect(";");
            }
        }
    }

    /// Consume un retardo opcional, que en síntesis no significa nada.
    fn delay(&mut self) -> R<()> {
        let loc = self.loc();
        if !self.eat("#") {
            return Ok(());
        }
        if self.is("(") {
            self.paren_expr()?;
        } else if let Tok::Real(_) = self.peek() {
            self.bump();
        } else {
            self.primary()?;
        }
        self.diags.warn("DELAY_IGNORED", "los retardos '#' no son sintetizables y se ignoran", loc);
        Ok(())
    }

    fn sensitivity(&mut self, always: Loc) -> R<Sensitivity<'s>> {
        if !self.eat("@") {
            let msg = "un 'always' sin lista de sensibilidad no es sintetizable: usa @* o @(posedge reloj)";
            return self.diags.error("UNSUPPORTED", msg, always);
        }
        if self.eat("*") {
            return Ok(Sensitivity::Star);
        }
        if let Tok::Ident(_) = self.peek() {
            return Ok(Sensitivity::List(vec![(None, self.primary()?)]));
        }
        self.expect("(")?;
        if self.eat("*") {
            self.expect(")")?;
            return Ok(Sensitivity::Star);
        }
        let mut list = Vec::new();
        loop {
            let edge = if self.eat("posedge") {
                Some(true)
            } else if self.eat("negedge") {
                Some(false)
            } else {
                None
            };
            list.push((edge, self.expr()?));
            if !(self.eat(",") || self.eat("or")) {
                break;
            }
        }
        self.expect(")")?;
        Ok(Sensitivity::List(list))
    }

    fn function(&mut self) -> R<Function<'s>> {
        self.eat("automatic");
        let (kind, (signed, range)) =
            if self.eat("integer") { (VarKind::Integer, (false, None)) } else { (VarKind::Reg, self.vec_type()?) };
        if self.is("real") || self.is("realtime") || self.is("time") {
            return self.unsupported("las funciones reales o de tiempo no son sintetizables");
        }
        let name = self.ident("el nombre de la función")?;
        let result = Decl { name, kind, dir: None, signed, range, array: None, init: None };
        let mut decls = Vec::new();
        if self.eat("(") {
            let mut items = Vec::new();
            self.ansi_ports(&mut Vec::new(), &mut items)?;
            decls.extend(items.into_iter().filter_map(|i| if let Item::Decl(d) = i { Some(d) } else { None }));
            self.expect(")")?;
        }
        self.expect(";")?;
        while matches!(self.peek(), Tok::Kw("input" | "output" | "inout" | "reg" | "integer")) {
            self.declaration(&mut decls)?;
        }
        if let Some(d) = decls.iter().find(|d| d.dir == Some(PortDir::Output) || d.array.is_some()) {
            let msg = "una función solo admite entradas y variables locales sencillas";
            return self.diags.error("UNSUPPORTED", msg, d.name.loc);
        }
        if !decls.iter().any(|d| d.dir.is_some()) {
            return self.diags.error("SYNTAX", "una función necesita al menos una entrada", name.loc);
        }
        let body = self.statement()?;
        self.expect("endfunction")?;
        Ok(Function { name, result, decls, body })
    }

    fn instances(&mut self, out: &mut Vec<Item<'s>>) -> R<()> {
        let module = self.ident("un módulo")?;
        let mut params = Vec::new();
        if self.eat("#") {
            self.expect("(")?;
            params = self.connections()?;
        }
        let params = Rc::new(params);
        match self.peek() {
            Tok::Op("=" | "<=" | "[") => {
                let msg = format!(
                    "'{0}' se asigna fuera de un bloque: escribe 'assign {0} = ...;' o mete la sentencia en un \
                     'always' (si ya había uno, le falta 'begin ... end')",
                    module.name
                );
                return self.diags.error("SYNTAX", msg, module.loc);
            }
            Tok::Op("(") => {
                let msg = if self.is_after_parens(|t| matches!(t, Tok::Ident(_))) {
                    format!("los parámetros se pasan con '#': escribe '{} #(...) nombre (...)'", module.name)
                } else {
                    format!("falta el nombre de la instancia: escribe '{} u1 (...)'", module.name)
                };
                return self.diags.error("SYNTAX", msg, self.loc());
            }
            _ => {}
        }
        loop {
            let name = self.ident("el nombre de la instancia")?;
            if self.is("[") {
                return self.unsupported("las matrices de instancias no están soportadas: usa un generate for");
            }
            self.expect("(")?;
            let ports = self.connections()?;
            out.push(Item::Instance(Instance { module, name, params: params.clone(), ports }));
            if !self.eat(",") {
                return self.expect(";");
            }
        }
    }

    /// Estando en un `(`, si el token que sigue a su `)` cumple `f`.
    fn is_after_parens(&self, f: impl Fn(Tok<'s>) -> bool) -> bool {
        let mut open = 0usize;
        for (i, t) in self.toks.iter().enumerate().skip(self.pos) {
            match t.tok {
                Tok::Op("(") => open += 1,
                Tok::Op(")") => open -= 1,
                Tok::Eof => return false,
                _ => {}
            }
            if open == 0 {
                return self.toks.get(i + 1).is_some_and(|t| f(t.tok));
            }
        }
        false
    }

    /// Lista de conexiones, con el paréntesis de cierre incluido.
    fn connections(&mut self) -> R<Vec<Connection<'s>>> {
        let mut list: Vec<Connection<'s>> = Vec::new();
        if self.eat(")") {
            return Ok(list);
        }
        loop {
            let loc = self.loc();
            if self.is(")") && list.last().is_some_and(|c| c.name.is_some()) {
                return self.diags.error("SYNTAX", "sobra la coma que hay detrás de la última conexión", loc);
            }
            let conn = if self.eat(".") {
                if self.is("*") {
                    return self.unsupported("la conexión '.*' es de SystemVerilog: conecta cada puerto por su nombre");
                }
                let name = self.ident("un nombre de puerto")?;
                if !self.is("(") {
                    return self.unsupported(format!("escribe '.{0}({0})' en lugar de '.{0}'", name.name));
                }
                self.bump();
                let value = if self.is(")") { None } else { Some(self.expr()?) };
                self.expect(")")?;
                Connection { name: Some(name), value, loc: name.loc }
            } else {
                let value = if self.is(",") || self.is(")") { None } else { Some(self.expr()?) };
                Connection { name: None, value, loc }
            };
            if list.last().is_some_and(|c| c.name.is_some() != conn.name.is_some()) {
                return self.diags.error("SYNTAX", "no se pueden mezclar conexiones por nombre y por posición", loc);
            }
            list.push(conn);
            if !self.eat(",") {
                self.expect(")")?;
                return Ok(list);
            }
        }
    }

    /// Primitivas de puerta: se traducen a `assign`.
    fn gates(&mut self, kind: &str, out: &mut Vec<Item<'s>>) -> R<()> {
        self.bump();
        self.delay()?;
        loop {
            let loc = self.loc();
            if let Tok::Ident(_) = self.peek() {
                self.bump();
            }
            self.expect("(")?;
            let mut args = self.connections()?.into_iter().filter_map(|c| c.value);
            let (Some(lhs), Some(mut rhs)) = (args.next(), args.next()) else {
                return self.diags.error("SYNTAX", format!("la puerta '{kind}' necesita una salida y entradas"), loc);
            };
            let (op, invert) = match kind {
                "and" | "nand" => (BinOp::And, kind == "nand"),
                "or" | "nor" => (BinOp::Or, kind == "nor"),
                "xor" | "xnor" => (BinOp::Xor, kind == "xnor"),
                _ => (BinOp::And, kind == "not"),
            };
            for e in args {
                if matches!(kind, "not" | "buf") {
                    return self.diags.error("UNSUPPORTED", "'not' y 'buf' solo admiten una salida", loc);
                }
                let depth = rhs.depth.max(e.depth);
                rhs = self.mk(ExprKind::Binary(op, Box::new(rhs), Box::new(e)), loc, depth)?;
            }
            if invert {
                let depth = rhs.depth;
                rhs = self.mk(ExprKind::Unary(UnOp::Not, Box::new(rhs)), loc, depth)?;
            }
            out.push(Item::Assign { lhs, rhs, loc });
            if !self.eat(",") {
                return self.expect(";");
            }
        }
    }

    fn gen_block(&mut self) -> R<GenBlock<'s>> {
        let mut block = GenBlock { name: None, items: Vec::new() };
        if !self.eat("begin") {
            self.item(&mut block.items)?;
            return Ok(block);
        }
        if self.eat(":") {
            block.name = Some(self.ident("el nombre del bloque")?);
        }
        while !self.eat("end") {
            if self.peek() == Tok::Eof || self.is("endmodule") || self.is("endgenerate") {
                return self.unexpected("'end'");
            }
            self.item(&mut block.items)?;
        }
        Ok(block)
    }

    fn gen_case(&mut self, out: &mut Vec<Item<'s>>) -> R<()> {
        self.bump();
        let subject = self.paren_expr()?;
        let mut arms = Vec::new();
        while !self.eat("endcase") {
            let patterns = self.case_label()?;
            arms.push(GenCaseArm { patterns, body: self.gen_block()? });
        }
        out.push(Item::GenCase { subject, arms });
        Ok(())
    }

    /// `a, b:` o `default:` (lista vacía).
    fn case_label(&mut self) -> R<Vec<Expr<'s>>> {
        let mut patterns = Vec::new();
        if self.eat("default") {
            self.eat(":");
            return Ok(patterns);
        }
        loop {
            patterns.push(self.expr()?);
            if !self.eat(",") {
                self.expect(":")?;
                return Ok(patterns);
            }
        }
    }

    fn for_header(&mut self) -> R<ForHeader<'s>> {
        self.expect("(")?;
        if self.is("integer")
            || self.is("genvar")
            || matches!((self.peek(), self.peek_at(1)), (Tok::Ident(_), Tok::Ident(_)))
        {
            return self.unsupported("declara la variable del bucle fuera del 'for' (Verilog-2001)");
        }
        let var = self.ident("la variable del bucle")?;
        self.expect("=")?;
        let init = self.expr()?;
        self.expect(";")?;
        let cond = self.expr()?;
        self.expect(";")?;
        let again = self.ident("la variable del bucle")?;
        if again.name != var.name {
            let msg = format!("el incremento debe actualizar la variable del bucle '{}'", var.name);
            return self.diags.error("UNSUPPORTED", msg, again.loc);
        }
        if !self.is("=") {
            return self.unsupported(format!("escribe el incremento como '{0} = {0} + 1'", var.name));
        }
        self.bump();
        let step = self.expr()?;
        self.expect(")")?;
        Ok(ForHeader { var, init, cond, step })
    }

    // ---------------------------------------------------------------- sentencias

    fn statement(&mut self) -> R<Stmt<'s>> {
        self.enter()?;
        let loc = self.loc();
        let r = self.statement_kind(loc);
        self.depth -= 1;
        Ok(Stmt { kind: r?, loc })
    }

    fn statement_kind(&mut self, loc: Loc) -> R<StmtKind<'s>> {
        let kw = match self.peek() {
            Tok::Op(";") => {
                self.bump();
                return Ok(StmtKind::Null);
            }
            Tok::Op("{") if self.is_c_block() => {
                return self.unsupported("los bloques se delimitan con 'begin' y 'end', no con llaves");
            }
            Tok::Op("{") | Tok::Ident(_) => return self.assignment(),
            Tok::Op("#") => {
                return self.unsupported(
                    "un retardo '#' no es sintetizable: para esperar, cuenta ciclos de reloj con un registro",
                );
            }
            Tok::Op("@") => return self.unsupported("un '@' dentro de un bloque no es sintetizable"),
            Tok::Sys(name) => return self.system_task(name, loc),
            Tok::Kw(k) => k,
            _ => return self.unexpected("una sentencia"),
        };
        match kw {
            "begin" => self.block(),
            "if" => {
                self.bump();
                let cond = self.paren_expr()?;
                let then_s = Box::new(self.statement()?);
                let else_s = if self.eat("else") { Some(Box::new(self.statement()?)) } else { None };
                Ok(StmtKind::If { cond, then_s, else_s })
            }
            "case" | "casez" | "casex" => self.case(kw),
            "for" => {
                self.bump();
                let header = Box::new(self.for_header()?);
                Ok(StmtKind::For { header, body: Box::new(self.statement()?) })
            }
            "while" | "forever" | "repeat" => {
                self.unsupported(format!("el bucle '{kw}' no está soportado: usa un 'for' con límites constantes"))
            }
            "assign" => self.unsupported("el 'assign' dentro de un bloque no está soportado: quita 'assign'"),
            "else" => {
                let msg =
                    "'else' sin su 'if': falta un 'end' antes, falta 'begin ... end' alrededor de las sentencias \
                           del 'if', o sobra un ';'";
                self.diags.error("SYNTAX", msg, loc)
            }
            "end" | "endmodule" | "endcase" => self.unexpected("una sentencia"),
            _ => self.unsupported(format!("'{kw}' no es sintetizable dentro de un bloque")),
        }
    }

    fn assignment(&mut self) -> R<StmtKind<'s>> {
        if let (Tok::Ident(name), next) = (self.peek(), self.peek_at(1)) {
            if let Some(msg) = foreign_word(name).filter(|_| !matches!(next, Tok::Op("=" | "<=" | "["))) {
                return self.unsupported(msg);
            }
        }
        if let (Tok::Ident(name), Tok::Op("(" | ";")) = (self.peek(), self.peek_at(1)) {
            return self.unsupported(format!("la llamada a la tarea '{name}' no está soportada"));
        }
        let lhs = self.primary()?;
        let blocking = self.is("=");
        if !blocking && !self.is("<=") {
            if let (Tok::Ident(_), Tok::Op("(")) = (self.peek(), self.peek_at(1)) {
                let msg = "las instancias de módulos no van dentro de un 'always': sácala fuera del bloque";
                return self.diags.error("SYNTAX", msg, self.loc());
            }
            if let (Tok::Op(op @ ("+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>")), Tok::Op(next)) =
                (self.peek(), self.peek_at(1))
            {
                if next == "=" || next == op {
                    let msg = format!(
                        "'{op}{next}' no existe en Verilog-2001: escribe la operación completa, p. ej. 'q <= q {op} 1;'"
                    );
                    return self.diags.error("SYNTAX", msg, self.loc());
                }
            }
            return self.unexpected("'=' o '<='");
        }
        self.bump();
        if self.is("@") || self.is("repeat") {
            return self.unsupported("el control de eventos en una asignación no es sintetizable");
        }
        self.delay()?;
        let rhs = self.expr()?;
        self.expect(";")?;
        Ok(StmtKind::Assign { lhs, rhs, blocking })
    }

    fn system_task(&mut self, name: &str, loc: Loc) -> R<StmtKind<'s>> {
        if !IGNORED_TASKS.contains(&name) {
            let hint = match name {
                "$readmemh" | "$readmemb" => {
                    ": aquí no hay ficheros; escribe los valores en el 'initial', p. ej. 'rom[0] = 8'h3F;'"
                }
                _ => "",
            };
            return self.unsupported(format!("la tarea del sistema '{name}' no está soportada{hint}"));
        }
        self.bump();
        if self.eat("(") {
            let mut open = 1usize;
            while open > 0 {
                match self.peek() {
                    Tok::Op("(") => open += 1,
                    Tok::Op(")") => open -= 1,
                    Tok::Eof => return self.unexpected("')'"),
                    _ => {}
                }
                self.bump();
            }
        }
        self.expect(";")?;
        self.diags.warn("SYSTASK_IGNORED", format!("'{name}' solo sirve en simulación y se ignora"), loc);
        Ok(StmtKind::Null)
    }

    /// Estando en un `{`: contiene sentencias en vez de los elementos de una concatenación.
    fn is_c_block(&self) -> bool {
        let mut open = 0usize;
        for t in &self.toks[self.pos..] {
            match t.tok {
                Tok::Op("{") => open += 1,
                Tok::Op("}") if open == 1 => return false,
                Tok::Op("}") => open -= 1,
                Tok::Op(";" | "=" | "<=") | Tok::Kw(_) => return true,
                Tok::Eof => return false,
                _ => {}
            }
        }
        false
    }

    fn block(&mut self) -> R<StmtKind<'s>> {
        let line = self.loc().line;
        self.bump();
        let name = if self.eat(":") { Some(self.ident("el nombre del bloque")?) } else { None };
        let mut decls = Vec::new();
        while matches!(self.peek(), Tok::Kw("reg" | "integer")) {
            if name.is_none() {
                let msg = "solo un bloque con nombre ('begin : nombre') puede declarar variables";
                return self.diags.error("SYNTAX", msg, self.loc());
            }
            self.declaration(&mut decls)?;
        }
        let mut stmts = Vec::new();
        while !self.eat("end") {
            if self.peek() == Tok::Eof || self.is("endmodule") {
                return self.unexpected(&format!("el 'end' del 'begin' de la línea {line}"));
            }
            stmts.push(self.statement()?);
        }
        Ok(StmtKind::Block { name, decls, stmts })
    }

    fn case(&mut self, kw: &str) -> R<StmtKind<'s>> {
        let line = self.loc().line;
        self.bump();
        let subject = self.paren_expr()?;
        let mut arms = Vec::new();
        let mut default = None;
        while !self.eat("endcase") {
            let loc = self.loc();
            if matches!(self.peek(), Tok::Kw("end" | "endmodule" | "else") | Tok::Eof) {
                return self.unexpected(&format!("el 'endcase' del '{kw}' de la línea {line}"));
            }
            let patterns = self.case_label()?;
            let body = self.statement()?;
            if !patterns.is_empty() {
                arms.push(CaseArm { patterns, body });
            } else if default.replace(Box::new(body)).is_some() {
                return self.diags.error("SYNTAX", "el 'case' tiene más de un 'default'", loc);
            }
        }
        let kind = if kw == "case" { CaseKind::Exact } else { CaseKind::Wild };
        Ok(StmtKind::Case { kind, subject, arms, default })
    }

    // ---------------------------------------------------------------- expresiones

    fn mk(&mut self, kind: ExprKind<'s>, loc: Loc, child_depth: usize) -> R<Expr<'s>> {
        if child_depth >= MAX_NESTING {
            return self.too_deep(loc);
        }
        Ok(Expr { kind, loc, depth: child_depth + 1 })
    }

    fn paren_expr(&mut self) -> R<Expr<'s>> {
        self.expect("(")?;
        let e = self.expr()?;
        self.expect(")")?;
        Ok(e)
    }

    fn expr(&mut self) -> R<Expr<'s>> {
        self.enter()?;
        let r = self.ternary();
        self.depth -= 1;
        r
    }

    fn ternary(&mut self) -> R<Expr<'s>> {
        let cond = self.binary(0)?;
        let loc = self.loc();
        if !self.eat("?") {
            return Ok(cond);
        }
        let a = self.expr()?;
        self.expect(":")?;
        let b = self.expr()?;
        let depth = cond.depth.max(a.depth).max(b.depth);
        self.mk(ExprKind::Ternary(Box::new([cond, a, b])), loc, depth)
    }

    /// Escalada de precedencia; todos los operadores binarios asocian por la izquierda.
    fn binary(&mut self, min: u8) -> R<Expr<'s>> {
        let mut lhs = self.unary()?;
        while let Tok::Op(text) = self.peek() {
            let Some((prec, op)) = binary_op(text).filter(|(p, _)| *p > min) else { break };
            let loc = self.loc();
            self.bump();
            let rhs = self.binary(prec)?;
            let depth = lhs.depth.max(rhs.depth);
            lhs = self.mk(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), loc, depth)?;
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> R<Expr<'s>> {
        let loc = self.loc();
        let Tok::Op(text) = self.peek() else { return self.primary() };
        let Some(op) = unary_op(text) else { return self.primary() };
        self.bump();
        self.enter()?;
        let arg = self.unary();
        self.depth -= 1;
        let arg = arg?;
        let depth = arg.depth;
        self.mk(ExprKind::Unary(op, Box::new(arg)), loc, depth)
    }

    fn primary(&mut self) -> R<Expr<'s>> {
        let loc = self.loc();
        match self.peek() {
            Tok::Dec(digits) => {
                self.bump();
                let lit = if let Tok::Based { signed, base, digits: d } = self.peek() {
                    self.bump();
                    self.literal(Some(digits), signed, base, d, loc)?
                } else {
                    self.literal(None, true, 'd', digits, loc)?
                };
                self.mk(ExprKind::Num(lit), loc, 0)
            }
            Tok::Based { signed, base, digits } => {
                self.bump();
                let lit = self.literal(None, signed, base, digits, loc)?;
                self.mk(ExprKind::Num(lit), loc, 0)
            }
            Tok::Real(_) => self.unsupported("los números reales no son sintetizables"),
            Tok::Str(text) => {
                self.bump();
                let value = self.string(text, loc)?;
                self.mk(
                    ExprKind::Num(Literal { value, signed: false, sized: true, wild: None, tristate: false }),
                    loc,
                    0,
                )
            }
            Tok::Ident(name) => {
                self.bump();
                self.after_ident(Ident { name, loc })
            }
            Tok::Sys(name) => {
                self.bump();
                let args = if self.is("(") { self.args()? } else { Vec::new() };
                let depth = args.iter().map(|e| e.depth).max().unwrap_or(0);
                self.mk(ExprKind::SysCall(name, args), loc, depth)
            }
            Tok::Op("(") => {
                self.bump();
                let e = self.expr()?;
                if self.is(":") {
                    return self.unsupported("las expresiones min:typ:max no son sintetizables");
                }
                self.expect(")")?;
                Ok(e)
            }
            Tok::Op("{") => {
                self.bump();
                let first = self.expr()?;
                if !self.is("{") {
                    let parts = self.concat_tail(vec![first])?;
                    let depth = parts.iter().map(|e| e.depth).max().unwrap_or(0);
                    return self.mk(ExprKind::Concat(parts), loc, depth);
                }
                self.bump();
                let head = self.expr()?;
                let parts = self.concat_tail(vec![head])?;
                self.expect("}")?;
                let depth = parts.iter().map(|e| e.depth).max().unwrap_or(0).max(first.depth);
                self.mk(ExprKind::Repl(Box::new(first), parts), loc, depth)
            }
            _ => self.unexpected("una expresión"),
        }
    }

    fn concat_tail(&mut self, mut parts: Vec<Expr<'s>>) -> R<Vec<Expr<'s>>> {
        while self.eat(",") {
            parts.push(self.expr()?);
        }
        self.expect("}")?;
        Ok(parts)
    }

    fn args(&mut self) -> R<Vec<Expr<'s>>> {
        self.expect("(")?;
        let mut args = vec![self.expr()?];
        while self.eat(",") {
            args.push(self.expr()?);
        }
        self.expect(")")?;
        Ok(args)
    }

    fn after_ident(&mut self, id: Ident<'s>) -> R<Expr<'s>> {
        if self.is("(") {
            let args = self.args()?;
            let depth = args.iter().map(|e| e.depth).max().unwrap_or(0);
            return self.mk(ExprKind::Call(id.name, args), id.loc, depth);
        }
        let mut sels = Vec::new();
        let mut depth = 0;
        while self.eat("[") {
            let a = self.expr()?;
            depth = depth.max(a.depth);
            let make: fn(Expr<'s>, Expr<'s>) -> Select<'s> = if self.eat(":") {
                Select::Part
            } else if self.eat("+:") {
                Select::Up
            } else if self.eat("-:") {
                Select::Down
            } else {
                self.expect("]")?;
                sels.push(Select::Bit(a));
                continue;
            };
            let b = self.expr()?;
            depth = depth.max(b.depth);
            self.expect("]")?;
            sels.push(make(a, b));
        }
        if self.is(".") {
            return self.unsupported("las referencias jerárquicas ('a.b') no están soportadas: usa puertos");
        }
        if sels.is_empty() {
            self.mk(ExprKind::Ident(id.name), id.loc, 0)
        } else {
            self.mk(ExprKind::Select(id, sels), id.loc, depth)
        }
    }

    fn string(&mut self, text: &str, loc: Loc) -> R<Bits> {
        let mut bytes = Vec::new();
        let mut it = text.bytes().peekable();
        while let Some(b) = it.next() {
            bytes.push(match (b, it.peek()) {
                (b'\\', Some(b'n')) => {
                    it.next();
                    b'\n'
                }
                (b'\\', Some(b't')) => {
                    it.next();
                    b'\t'
                }
                (b'\\', Some(&c)) => {
                    it.next();
                    c
                }
                _ => b,
            });
        }
        if bytes.len() > (MAX_WIDTH / 8) as usize {
            return self.diags.error("WIDTH_LIMIT", format!("cadena de más de {} caracteres", MAX_WIDTH / 8), loc);
        }
        let lsb_first: Vec<bool> = bytes.iter().rev().flat_map(|b| (0..8).map(move |i| b >> i & 1 == 1)).collect();
        Ok(if lsb_first.is_empty() { Bits::zero(8) } else { Bits::from_bits_lsb(&lsb_first) })
    }

    /// Construye el valor de `[size]'[s]<base><digits>`; sin `size`, 32 bits.
    fn literal(&mut self, size: Option<&str>, signed: bool, base: char, digits: &str, loc: Loc) -> R<Literal> {
        let width = match size {
            None => 32,
            Some(s) => {
                let n = s.bytes().filter(u8::is_ascii_digit).fold(0u32, |a, d| {
                    a.saturating_mul(10).saturating_add((d - b'0') as u32) // saturar basta: supera MAX_WIDTH
                });
                if n == 0 {
                    return self.diags.error("SYNTAX", "una constante no puede tener 0 bits", loc);
                }
                if n > MAX_WIDTH {
                    let msg = format!("constante de {s} bits: el máximo es {MAX_WIDTH}");
                    return self.diags.error("WIDTH_LIMIT", msg, loc);
                }
                n
            }
        };
        let digits = digits.trim_matches('_');
        if digits.is_empty() {
            return self.diags.error("SYNTAX", "faltan los dígitos de la constante", loc);
        }
        let mut wild = Bits::zero(width);
        let (value, lost) = if base == 'd' {
            if matches!(digits, "x" | "X" | "z" | "Z" | "?") {
                wild = Bits::ones(width);
                (Bits::zero(width), false)
            } else {
                self.decimal(digits, width, loc)?
            }
        } else {
            let step = match base {
                'b' => 1,
                'o' => 3,
                _ => 4,
            };
            let mut value = Bits::zero(width);
            let (mut pos, mut lost, mut fill) = (0u32, false, false);
            for c in digits.chars().rev().filter(|&c| c != '_') {
                fill = matches!(c, 'x' | 'X' | 'z' | 'Z' | '?');
                let d = match c.to_digit(1 << step) {
                    Some(d) => d,
                    None if fill => (1 << step) - 1,
                    None => {
                        let allowed = match base {
                            'b' => "0 y 1",
                            'o' => "de 0 a 7",
                            _ => "de 0 a 9 y de A a F",
                        };
                        let msg = format!("el dígito '{c}' no es válido en una constante '{base}: solo {allowed}");
                        return self.diags.error("SYNTAX", msg, loc);
                    }
                };
                for i in 0..step {
                    let on = d >> i & 1 == 1;
                    if pos >= width {
                        lost |= on && !fill;
                    } else if fill {
                        wild.set_bit(pos, on);
                    } else {
                        value.set_bit(pos, on);
                    }
                    pos = pos.saturating_add(1);
                }
            }
            // Un dígito más significativo x/z se extiende hasta el ancho completo.
            (pos..width).filter(|_| fill).for_each(|i| wild.set_bit(i, true));
            (value, lost)
        };
        if lost {
            let msg = format!("la constante no cabe en {width} bits y se trunca");
            self.diags.warn("WIDTH_MISMATCH", msg, loc);
        }
        let wild = (!wild.is_zero()).then_some(wild);
        Ok(Literal { value, signed, sized: size.is_some(), wild, tristate: digits.contains(['z', 'Z']) })
    }

    fn decimal(&mut self, digits: &str, width: u32, loc: Loc) -> R<(Bits, bool)> {
        let ext = width + 4;
        let ten = Bits::from_u64(ext, 10);
        let (mut v, mut lost) = (Bits::zero(ext), false);
        for c in digits.chars().filter(|&c| c != '_') {
            let Some(d) = c.to_digit(10) else {
                return self.diags.error(
                    "SYNTAX",
                    format!("el dígito '{c}' no es válido en una constante decimal"),
                    loc,
                );
            };
            v = v.mul(&ten).add(&Bits::from_u64(ext, d as u64));
            lost |= !v.slice(width, 4).is_zero();
            v = v.resize(width, false).resize(ext, false);
        }
        Ok((v.resize(width, false), lost))
    }
}
