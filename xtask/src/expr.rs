//! The expression language of the layout specs (the Kaitai subset the specs use): integers, names, `a.b` member
//! access (`_root.x`, `_parent.x`, `_io.eof`, `_io.size`, `_io.pos`, `_.size`), member paths through user-typed
//! fields (`item.complete.rest.n_socketed`, 0 when a step is absent), `x.as<u2>`, enum references `e::v`,
//! `* + - >>`, comparisons, `and` / `or` / `not` and the ternary `c ? a : b`. Extensions: the bitwise `&`, and the
//! run-time table lookups of a `tables` spec, `_tables.stat(id).save_bits` and `_tables.base(code).armor`.

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Int(i64),
    Name(String),
    Member(Box<Expr>, String),
    /// `base.method(args)`; only as the base of a member (`_tables.stat(id).save_bits`).
    Call(Box<Expr>, String, Vec<Expr>),
    EnumRef(String, String),
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Int(i64),
    Ident(String),
    Op(&'static str),
}

fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    const OPS: [&str; 20] = [
        "::", ">>", "<<", "==", "!=", ">=", "<=", "(", ")", "+", "-", "*", "/", "?", ":", ".", "<", ">", "&", ",",
    ];
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let t = s[start..i].replace('_', "");
            let v = if let Some(h) = t.strip_prefix("0x") { i64::from_str_radix(h, 16) } else { t.parse() };
            out.push(Tok::Int(v.map_err(|_| format!("bad number in {s:?}"))?));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(s[start..i].to_string()));
        } else {
            let op = OPS.iter().find(|op| s[i..].starts_with(**op)).ok_or_else(|| format!("bad character in {s:?}"))?;
            out.push(Tok::Op(op));
            i += op.len();
        }
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    text: String,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn eat_op(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn eat_word(&mut self, w: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Ident(x)) if x == w) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn err(&self, what: &str) -> String {
        format!("{what} in expression {:?}", self.text)
    }

    fn ternary(&mut self) -> Result<Expr, String> {
        let c = self.or()?;
        if self.eat_op("?") {
            let a = self.ternary()?;
            if !self.eat_op(":") {
                return Err(self.err("missing ':'"));
            }
            let b = self.ternary()?;
            return Ok(Expr::Ternary(Box::new(c), Box::new(a), Box::new(b)));
        }
        Ok(c)
    }
    fn or(&mut self) -> Result<Expr, String> {
        let mut l = self.and()?;
        while self.eat_word("or") {
            l = Expr::Binary("or", Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    fn and(&mut self) -> Result<Expr, String> {
        let mut l = self.not()?;
        while self.eat_word("and") {
            l = Expr::Binary("and", Box::new(l), Box::new(self.not()?));
        }
        Ok(l)
    }
    fn not(&mut self) -> Result<Expr, String> {
        if self.eat_word("not") {
            return Ok(Expr::Unary("not", Box::new(self.not()?)));
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Result<Expr, String> {
        let l = self.bitand()?;
        for op in ["==", "!=", ">=", "<=", "<", ">"] {
            if self.eat_op(op) {
                let r = self.bitand()?;
                return Ok(Expr::Binary(op_static(op), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }
    /// `&` binds tighter than the comparisons (as in Kaitai and Python): `flags & 16 != 0`.
    fn bitand(&mut self) -> Result<Expr, String> {
        let mut l = self.shift()?;
        while self.eat_op("&") {
            l = Expr::Binary("&", Box::new(l), Box::new(self.shift()?));
        }
        Ok(l)
    }
    fn shift(&mut self) -> Result<Expr, String> {
        let mut l = self.add()?;
        loop {
            if self.eat_op(">>") {
                l = Expr::Binary(">>", Box::new(l), Box::new(self.add()?));
            } else if self.eat_op("<<") {
                l = Expr::Binary("<<", Box::new(l), Box::new(self.add()?));
            } else {
                return Ok(l);
            }
        }
    }
    fn add(&mut self) -> Result<Expr, String> {
        let mut l = self.mul()?;
        loop {
            if self.eat_op("+") {
                l = Expr::Binary("+", Box::new(l), Box::new(self.mul()?));
            } else if self.eat_op("-") {
                l = Expr::Binary("-", Box::new(l), Box::new(self.mul()?));
            } else {
                return Ok(l);
            }
        }
    }
    fn mul(&mut self) -> Result<Expr, String> {
        let mut l = self.unary()?;
        loop {
            if self.eat_op("*") {
                l = Expr::Binary("*", Box::new(l), Box::new(self.unary()?));
            } else if self.eat_op("/") {
                l = Expr::Binary("/", Box::new(l), Box::new(self.unary()?));
            } else {
                return Ok(l);
            }
        }
    }
    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat_op("-") {
            return Ok(Expr::Unary("-", Box::new(self.unary()?)));
        }
        self.postfix()
    }
    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.atom()?;
        while self.eat_op(".") {
            let Some(Tok::Ident(m)) = self.peek().cloned() else { return Err(self.err("member name expected")) };
            self.pos += 1;
            if m == "as" && self.eat_op("<") {
                // `x.as<T>`: a cast, a no-op in the 64-bit arithmetic of the generated code.
                self.pos += 1;
                if !self.eat_op(">") {
                    return Err(self.err("missing '>'"));
                }
                continue;
            }
            if self.eat_op("(") {
                let mut args = Vec::new();
                if !self.eat_op(")") {
                    loop {
                        args.push(self.ternary()?);
                        if self.eat_op(")") {
                            break;
                        }
                        if !self.eat_op(",") {
                            return Err(self.err("missing ')'"));
                        }
                    }
                }
                e = Expr::Call(Box::new(e), m, args);
                continue;
            }
            e = Expr::Member(Box::new(e), m);
        }
        Ok(e)
    }
    fn atom(&mut self) -> Result<Expr, String> {
        match self.peek().cloned() {
            Some(Tok::Int(v)) => {
                self.pos += 1;
                Ok(Expr::Int(v))
            }
            Some(Tok::Ident(n)) => {
                self.pos += 1;
                if self.eat_op("::") {
                    let Some(Tok::Ident(v)) = self.peek().cloned() else { return Err(self.err("enum value expected")) };
                    self.pos += 1;
                    return Ok(Expr::EnumRef(n, v));
                }
                Ok(match n.as_str() {
                    "true" => Expr::Int(1),
                    "false" => Expr::Int(0),
                    _ => Expr::Name(n),
                })
            }
            Some(Tok::Op("(")) => {
                self.pos += 1;
                let e = self.ternary()?;
                if !self.eat_op(")") {
                    return Err(self.err("missing ')'"));
                }
                Ok(e)
            }
            _ => Err(self.err("operand expected")),
        }
    }
}

fn op_static(op: &str) -> &'static str {
    ["==", "!=", ">=", "<=", "<", ">"].into_iter().find(|o| *o == op).unwrap()
}

pub fn parse(text: &str) -> Result<Expr, String> {
    let mut p = Parser { toks: lex(text)?, pos: 0, text: text.to_string() };
    let e = p.ternary()?;
    if p.pos != p.toks.len() {
        return Err(p.err("trailing tokens"));
    }
    Ok(e)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    Int,
    Bool,
}

/// How a name resolves: Rust text and type.
pub trait Scope {
    fn name(&self, name: &str) -> Result<(String, Ty), String>;
    fn member(&self, base: &str, member: &str) -> Result<(String, Ty), String>;
    fn enum_value(&self, e: &str, v: &str) -> Result<i64, String>;
    /// `base.method(args).field`: a run-time table lookup (`args` already emitted as `i64` Rust text).
    fn lookup(&self, base: &str, method: &str, args: &[String], field: &str) -> Result<(String, Ty), String> {
        let _ = args;
        Err(format!("unsupported lookup {base}.{method}(..).{field}"))
    }
    /// `base.m1.m2..`: a scalar reached through user-typed fields of `base` (a path of two or more members).
    fn path(&self, base: &str, members: &[String]) -> Result<(String, Ty), String> {
        Err(format!("unsupported member path {base}.{}", members.join(".")))
    }
}

/// `a.b.c` as its root name and members, when the chain starts at a name.
fn member_path(e: &Expr) -> Option<(&str, Vec<String>)> {
    match e {
        Expr::Name(n) => Some((n, Vec::new())),
        Expr::Member(b, m) => {
            let (root, mut ms) = member_path(b)?;
            ms.push(m.clone());
            Some((root, ms))
        }
        _ => None,
    }
}

fn as_int((s, t): (String, Ty)) -> String {
    match t {
        Ty::Int => s,
        Ty::Bool => format!("i64::from({s})"),
    }
}

fn as_bool((s, t): (String, Ty)) -> String {
    match t {
        Ty::Bool => s,
        Ty::Int => format!("({s} != 0)"),
    }
}

/// Rust text of `e`; integers are `i64`.
pub fn emit(e: &Expr, scope: &dyn Scope) -> Result<(String, Ty), String> {
    Ok(match e {
        Expr::Int(v) => (format!("{v}i64"), Ty::Int),
        Expr::Name(n) => scope.name(n)?,
        Expr::Member(base, m) => match base.as_ref() {
            Expr::Name(b) => scope.member(b, m)?,
            Expr::Call(b, method, args) => match b.as_ref() {
                Expr::Name(b) => {
                    let args = args.iter().map(|a| emit(a, scope).map(as_int)).collect::<Result<Vec<_>, _>>()?;
                    scope.lookup(b, method, &args, m)?
                }
                _ => return Err(format!("unsupported call .{method}")),
            },
            Expr::Member(..) => match member_path(e) {
                Some((root, members)) => scope.path(root, &members)?,
                None => return Err(format!("unsupported member access .{m}")),
            },
            _ => return Err(format!("unsupported member access .{m}")),
        },
        Expr::Call(_, method, _) => return Err(format!("a lookup .{method}(..) needs a field")),
        Expr::EnumRef(en, v) => (format!("{}i64", scope.enum_value(en, v)?), Ty::Int),
        Expr::Unary("not", x) => (format!("!{}", as_bool(emit(x, scope)?)), Ty::Bool),
        Expr::Unary(_, x) => (format!("(-{})", as_int(emit(x, scope)?)), Ty::Int),
        Expr::Binary(op @ ("and" | "or"), a, b) => {
            let o = if *op == "and" { "&&" } else { "||" };
            (format!("({} {o} {})", as_bool(emit(a, scope)?), as_bool(emit(b, scope)?)), Ty::Bool)
        }
        Expr::Binary(op @ ("==" | "!=" | ">=" | "<=" | "<" | ">"), a, b) => {
            (format!("({} {op} {})", as_int(emit(a, scope)?), as_int(emit(b, scope)?)), Ty::Bool)
        }
        Expr::Binary(op, a, b) => (format!("({} {op} {})", as_int(emit(a, scope)?), as_int(emit(b, scope)?)), Ty::Int),
        Expr::Ternary(c, a, b) => {
            let (x, tx) = emit(a, scope)?;
            let (y, ty) = emit(b, scope)?;
            let c = as_bool(emit(c, scope)?);
            if tx == ty {
                (format!("(if {c} {{ {x} }} else {{ {y} }})"), tx)
            } else {
                (format!("(if {c} {{ {} }} else {{ {} }})", as_int((x, tx)), as_int((y, ty))), Ty::Int)
            }
        }
    })
}

pub fn emit_int(e: &Expr, scope: &dyn Scope) -> Result<String, String> {
    emit(e, scope).map(as_int)
}

pub fn emit_bool(e: &Expr, scope: &dyn Scope) -> Result<String, String> {
    emit(e, scope).map(as_bool)
}

/// Every `_parent.x` name of an expression.
pub fn parent_refs(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Member(b, m) if matches!(b.as_ref(), Expr::Name(n) if n == "_parent") => {
            if !out.contains(m) {
                out.push(m.clone());
            }
        }
        Expr::Member(b, _) | Expr::Unary(_, b) => parent_refs(b, out),
        Expr::Call(b, _, args) => {
            parent_refs(b, out);
            for a in args {
                parent_refs(a, out);
            }
        }
        Expr::Binary(_, a, b) => {
            parent_refs(a, out);
            parent_refs(b, out);
        }
        Expr::Ternary(c, a, b) => {
            parent_refs(c, out);
            parent_refs(a, out);
            parent_refs(b, out);
        }
        _ => {}
    }
}
