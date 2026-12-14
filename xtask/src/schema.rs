//! Layout specs (`spec/<protocol>/<name>.toml`): the Kaitai subset of the realm, Battle.net and D2GS session
//! schemas. Each spec becomes a Rust module of plain structs with an exact reader and writer
//! (`crates/<crate>/src/layout/<name>.rs`, the crate of the spec directory: [`crate_of`]) and its Kaitai schema as documentation (`schemas/<protocol>/`).
//!
//! Supported: `meta` (`id`, `endian: le`, `bit-endian: le`, `imports`: the root type of another spec as a user
//! type by its id), `params`, `seq`, `types` (with `params`), `enums`,
//! `doc` / `doc-ref`, and the extension `meta.direction` (`c2s` / `s2c`: the readers build under the receiving
//! side's crate feature, `client` or `server`, the writers under the sending side's); attributes `id`, `type` (u1..u8, s1..s8, u2be / u4be, bN, a user type with arguments, or a
//! `switch-on` / `cases` table), `size` (number or expression), `size-eos`, `terminator` (+ `eos-error`), `encoding`
//! (kept as bytes), `contents`, `repeat` (`expr` / `eos` / `until`), `repeat-expr`, `repeat-until`, `if`, `enum`,
//! `valid` (`min` / `max` / `in-enum` / a value), `doc`, `doc-ref`.
//!
//! Exact round trip: a sized user type or switch keeps the bytes its type leaves unread (`<field>_rest`), the root
//! keeps the bytes after its last field (`trailing`), a `terminator` field with `eos-error: false` records a missing
//! terminator (`<field>_unterminated`), and a `size` + `terminator` field keeps its whole fixed width.

use std::fmt::Write as _;
use std::path::Path;

use toml::Value;

use crate::expr::{self, Expr, Scope, Ty};
use crate::out::Outputs;

/// The crate that holds the generated modules of a spec directory.
pub fn crate_of(dir: &str) -> Result<&'static str, String> {
    Ok(match dir {
        "bncs" | "bnftp" | "mcp" | "udp" => "d2-bnet",
        "d2gs" => "d2-gs",
        "items" => "d2-items",
        "save" => "d2-save",
        "realm_control" => "d2-realm",
        _ => return Err(format!("spec/{dir}: no crate for this directory (xtask schema.rs crate_of)")),
    })
}

// ---------------------------------------------------------------- model

#[derive(Clone, Debug)]
enum Kind {
    Int { width: usize, signed: bool, be: bool },
    Bits(u32),
    /// `type: bits` with a `width` expression (extension): a bit field whose width the tables give.
    BitsVar(Expr),
    /// `type: item_code_huffman` (extension): a 4-character item code, each character a prefix code of the fixed
    /// item code table (`Reader::item_code_huffman`); the value is the code as a little-endian `u32`, like a `b32`
    /// code.
    Huffman,
    Bytes,
    Strz { term: u8, eos_error: bool },
    User { name: String, args: Vec<Expr> },
    Switch { on: Expr, cases: Vec<(Option<Expr>, String, Vec<Expr>)> },
    Contents(Vec<u8>),
}

#[derive(Clone, Debug)]
enum Repeat {
    No,
    Expr(Expr),
    Eos,
    Until(Expr),
}

#[derive(Clone, Debug)]
struct Attr {
    id: String,
    kind: Kind,
    size: Option<Expr>,
    size_eos: bool,
    repeat: Repeat,
    cond: Option<Expr>,
    enum_name: Option<String>,
    valid: Vec<(String, Expr)>,
    doc: String,
}

impl Attr {
    fn sized(&self) -> bool {
        self.size.is_some() || self.size_eos
    }
    /// A sized user type or switch: keeps what its type leaves unread.
    fn keeps_rest(&self) -> bool {
        self.sized() && matches!(self.kind, Kind::User { .. } | Kind::Switch { .. })
    }
    fn unterminated(&self) -> bool {
        matches!(self.kind, Kind::Strz { eos_error: false, .. })
    }
}

#[derive(Clone, Debug)]
struct TypeSpec {
    name: String,
    params: Vec<(String, String)>,
    seq: Vec<Attr>,
    doc: String,
    parent_refs: Vec<String>,
}

struct Schema {
    id: String,
    /// `meta.tables = "save"` (extension): readers and writers take the run-time tables (`SaveTables`).
    tables: bool,
    /// `meta.partial = true` (extension): every type also gets `read_partial`, which keeps what it read up to an
    /// error and says where it stopped (`Stop`); `read` is built on it.
    partial: bool,
    dir: String,
    /// `meta.imports` (Kaitai): the specs whose root type this spec uses by its id, as (directory, id).
    imports: Vec<(String, String)>,
    /// `meta.direction` (extension): `c2s` or `s2c`. The readers and `decode` build under the receiving side's crate
    /// feature (`server` for `c2s`, `client` for `s2c`), the writers and `encode` under the sending side's; without it
    /// both always build.
    direction: Option<&'static str>,
    root: TypeSpec,
    types: Vec<TypeSpec>,
    enums: Vec<(String, Vec<(i64, String)>)>,
    /// The spec as read (for the .ksy documentation).
    raw: Value,
}

fn table<'a>(v: &'a Value, what: &str) -> Result<&'a toml::Table, String> {
    v.as_table().ok_or_else(|| format!("{what}: a table expected"))
}

fn str_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

fn expr_of(v: &Value, what: &str) -> Result<Expr, String> {
    match v {
        Value::Integer(i) => Ok(Expr::Int(*i)),
        Value::Boolean(b) => Ok(Expr::Int(i64::from(*b))),
        Value::String(s) => expr::parse(s).map_err(|e| format!("{what}: {e}")),
        _ => Err(format!("{what}: an expression expected")),
    }
}

fn doc_of(t: &toml::Table) -> String {
    let mut d = t.get("doc").and_then(Value::as_str).unwrap_or("").trim_end().to_string();
    if let Some(r) = t.get("doc-ref").and_then(Value::as_str) {
        if !d.is_empty() {
            d.push_str("\n\n");
        }
        d.push_str("Reference: ");
        d.push_str(r);
    }
    d
}

/// `name` or `name(arg, ...)`.
fn type_call(s: &str, what: &str) -> Result<(String, Vec<Expr>), String> {
    match s.split_once('(') {
        None => Ok((s.to_string(), Vec::new())),
        Some((n, rest)) => {
            let inner = rest.strip_suffix(')').ok_or_else(|| format!("{what}: bad type call {s:?}"))?;
            let args = inner.split(',').map(|a| expr::parse(a.trim())).collect::<Result<Vec<_>, _>>()?;
            Ok((n.to_string(), args))
        }
    }
}

fn int_type(t: &str) -> Option<(usize, bool, bool)> {
    let be = t.ends_with("be");
    let core = t.strip_suffix("be").or_else(|| t.strip_suffix("le")).unwrap_or(t);
    let (signed, n) = match core.split_at(1) {
        ("u", n) => (false, n),
        ("s", n) => (true, n),
        _ => return None,
    };
    match n {
        "1" | "2" | "4" | "8" => Some((n.parse().unwrap(), signed, be)),
        _ => None,
    }
}

fn attr(v: &Value, what: &str) -> Result<Attr, String> {
    let t = table(v, what)?;
    let id = t.get("id").and_then(Value::as_str).ok_or_else(|| format!("{what}: no id"))?.to_string();
    let what = format!("{what}.{id}");
    const KNOWN: [&str; 17] = [
        "id", "type", "size", "size-eos", "terminator", "eos-error", "encoding", "contents", "repeat", "repeat-expr",
        "repeat-until", "if", "enum", "valid", "doc", "doc-ref", "width",
    ];
    if let Some(k) = t.keys().find(|k| !KNOWN.contains(&k.as_str())) {
        return Err(format!("{what}: unsupported key {k}"));
    }
    let size = t.get("size").map(|v| expr_of(v, &what)).transpose()?;
    let size_eos = t.get("size-eos").and_then(Value::as_bool).unwrap_or(false);
    let kind = if let Some(c) = t.get("contents") {
        let bytes = match c {
            Value::Array(a) => a.iter().map(|b| b.as_integer().map(|b| b as u8)).collect::<Option<Vec<u8>>>(),
            Value::String(s) => Some(s.as_bytes().to_vec()),
            _ => None,
        };
        Kind::Contents(bytes.ok_or_else(|| format!("{what}: bad contents"))?)
    } else {
        match t.get("type") {
            Some(Value::Table(sw)) => {
                let on = expr_of(sw.get("switch-on").ok_or_else(|| format!("{what}: no switch-on"))?, &what)?;
                let cases_t = table(sw.get("cases").ok_or_else(|| format!("{what}: no cases"))?, &what)?;
                let mut cases = Vec::new();
                for (k, v) in cases_t {
                    let key = if k == "_" { None } else { Some(expr::parse(k)?) };
                    let (n, args) = type_call(v.as_str().ok_or_else(|| format!("{what}: case type"))?, &what)?;
                    cases.push((key, n, args));
                }
                Kind::Switch { on, cases }
            }
            Some(Value::String(ty)) => {
                if let Some((width, signed, be)) = int_type(ty) {
                    Kind::Int { width, signed, be }
                } else if let Some(n) = ty.strip_prefix('b').and_then(|n| n.parse::<u32>().ok()) {
                    Kind::Bits(n)
                } else if ty == "item_code_huffman" {
                    Kind::Huffman
                } else if ty == "bits" {
                    Kind::BitsVar(expr_of(t.get("width").ok_or_else(|| format!("{what}: bits without a width"))?, &what)?)
                } else if ty == "str" || ty == "strz" {
                    let term = t.get("terminator").and_then(Value::as_integer).unwrap_or(0) as u8;
                    let eos_error = t.get("eos-error").and_then(Value::as_bool).unwrap_or(true);
                    if ty == "strz" || t.contains_key("terminator") {
                        Kind::Strz { term, eos_error }
                    } else {
                        Kind::Bytes
                    }
                } else {
                    let (name, args) = type_call(ty, &what)?;
                    Kind::User { name, args }
                }
            }
            Some(_) => return Err(format!("{what}: bad type")),
            None => {
                if let Some(term) = t.get("terminator").and_then(Value::as_integer) {
                    if size.is_some() {
                        // A fixed width with a terminator: the whole width is kept (exact round trip).
                        Kind::Bytes
                    } else {
                        Kind::Strz {
                            term: term as u8,
                            eos_error: t.get("eos-error").and_then(Value::as_bool).unwrap_or(true),
                        }
                    }
                } else if size.is_some() || size_eos {
                    Kind::Bytes
                } else {
                    return Err(format!("{what}: no type and no size"));
                }
            }
        }
    };
    let repeat = match t.get("repeat").and_then(Value::as_str) {
        None => Repeat::No,
        Some("expr") => Repeat::Expr(expr_of(t.get("repeat-expr").ok_or_else(|| format!("{what}: no repeat-expr"))?, &what)?),
        Some("eos") => Repeat::Eos,
        Some("until") => {
            Repeat::Until(expr_of(t.get("repeat-until").ok_or_else(|| format!("{what}: no repeat-until"))?, &what)?)
        }
        Some(r) => return Err(format!("{what}: repeat {r}")),
    };
    let cond = t.get("if").map(|v| expr_of(v, &what)).transpose()?;
    let enum_name = t.get("enum").and_then(Value::as_str).map(str::to_string);
    let mut valid = Vec::new();
    match t.get("valid") {
        None => {}
        Some(Value::Table(v)) => {
            for (k, x) in v {
                match k.as_str() {
                    "min" | "max" | "eq" => valid.push((k.clone(), expr_of(x, &what)?)),
                    "in-enum" if x.as_bool() == Some(true) => valid.push(("in-enum".into(), Expr::Int(0))),
                    _ => return Err(format!("{what}: valid {k}")),
                }
            }
        }
        Some(x) => valid.push(("eq".into(), expr_of(x, &what)?)),
    }
    if matches!(kind, Kind::Bytes) && size.is_none() && !size_eos {
        return Err(format!("{what}: bytes without a size"));
    }
    Ok(Attr { id, kind, size, size_eos, repeat, cond, enum_name, valid, doc: doc_of(t) })
}

fn type_spec(name: &str, t: &toml::Table, what: &str) -> Result<TypeSpec, String> {
    let mut params = Vec::new();
    if let Some(Value::Array(ps)) = t.get("params") {
        for p in ps {
            let p = table(p, what)?;
            let id = p.get("id").and_then(Value::as_str).ok_or_else(|| format!("{what}: param id"))?;
            let ty = p.get("type").and_then(Value::as_str).unwrap_or("u4");
            params.push((id.to_string(), ty.to_string()));
        }
    }
    let seq = match t.get("seq") {
        Some(Value::Array(a)) => a.iter().map(|v| attr(v, &format!("{what}.seq"))).collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
        _ => return Err(format!("{what}: seq")),
    };
    let mut parent_refs = Vec::new();
    for a in &seq {
        for e in [&a.size, &a.cond].into_iter().flatten() {
            expr::parent_refs(e, &mut parent_refs);
        }
        if let Repeat::Expr(e) | Repeat::Until(e) = &a.repeat {
            expr::parent_refs(e, &mut parent_refs);
        }
    }
    Ok(TypeSpec { name: name.to_string(), params, seq, doc: doc_of(t), parent_refs })
}

fn load_schema(path: &Path, dir: &str) -> Result<Schema, String> {
    let what = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{what}: {e}"))?;
    let raw: Value = toml::from_str(&text).map_err(|e| format!("{what}: {e}"))?;
    let t = table(&raw, &what)?;
    let meta = table(t.get("meta").ok_or_else(|| format!("{what}: no meta"))?, &what)?;
    let id = meta.get("id").and_then(Value::as_str).ok_or_else(|| format!("{what}: no meta.id"))?.to_string();
    if meta.get("endian").and_then(Value::as_str) != Some("le") {
        return Err(format!("{what}: only endian le is supported"));
    }
    let bit_le = meta.get("bit-endian").and_then(Value::as_str) == Some("le");
    let tables = match meta.get("tables").and_then(Value::as_str) {
        None => false,
        Some("save") => true,
        Some(x) => return Err(format!("{what}: unknown tables {x}")),
    };
    let partial = match meta.get("partial") {
        None => false,
        Some(Value::Boolean(b)) => *b,
        Some(_) => return Err(format!("{what}: meta.partial: a boolean expected")),
    };
    let direction = match meta.get("direction") {
        None => None,
        Some(v) => match v.as_str() {
            Some("c2s") => Some("c2s"),
            Some("s2c") => Some("s2c"),
            _ => return Err(format!("{what}: meta.direction: c2s or s2c expected")),
        },
    };
    let mut imports = Vec::new();
    match meta.get("imports") {
        None => {}
        Some(Value::Array(a)) => {
            for v in a {
                let s = v.as_str().ok_or_else(|| format!("{what}: meta.imports: a path expected"))?;
                // Kaitai import paths are relative to the importing spec, without the extension.
                let import = match s.split('/').collect::<Vec<_>>().as_slice() {
                    [id] => (dir.to_string(), id.to_string()),
                    ["..", d, id] => (d.to_string(), id.to_string()),
                    _ => return Err(format!("{what}: meta.imports: {s:?} is not <id> or ../<dir>/<id>")),
                };
                imports.push(import);
            }
        }
        Some(_) => return Err(format!("{what}: meta.imports: a list expected")),
    }
    let root = type_spec(&id, t, &what)?;
    let mut types = Vec::new();
    if let Some(Value::Table(ts)) = t.get("types") {
        for (n, v) in ts {
            types.push(type_spec(n, table(v, &what)?, &format!("{what}.types.{n}"))?);
        }
    }
    let mut enums = Vec::new();
    if let Some(Value::Table(es)) = t.get("enums") {
        for (n, v) in es {
            let mut vals = Vec::new();
            for (k, name) in table(v, &what)? {
                let key = match expr::parse(k)? {
                    Expr::Int(i) => i,
                    _ => return Err(format!("{what}: enum key {k}")),
                };
                vals.push((key, str_of(name).ok_or_else(|| format!("{what}: enum value"))?));
            }
            enums.push((n.clone(), vals));
        }
    }
    let uses_bits =
        std::iter::once(&root).chain(&types).flat_map(|t| &t.seq).any(|a| matches!(a.kind, Kind::Bits(_) | Kind::BitsVar(_) | Kind::Huffman));
    if uses_bits && !bit_le {
        return Err(format!("{what}: bit fields need bit-endian le"));
    }
    Ok(Schema { id, tables, partial, dir: dir.to_string(), imports, direction, root, types, enums, raw })
}

/// A type name as `owner` sees it: one of its own types, else the root type of a spec it imports.
fn lookup_type<'a>(all: &'a [Schema], owner: &'a Schema, name: &str) -> Option<(&'a Schema, &'a TypeSpec)> {
    if let Some(t) = owner.types.iter().find(|t| t.name == name) {
        return Some((owner, t));
    }
    imported(all, owner, name).map(|s| (s, &s.root))
}

/// The spec `owner` imports under the id `name` (a type of its own of that name shadows it).
fn imported<'a>(all: &'a [Schema], owner: &Schema, name: &str) -> Option<&'a Schema> {
    if owner.types.iter().any(|t| t.name == name) {
        return None;
    }
    let (dir, id) = owner.imports.iter().find(|(_, id)| id == name)?;
    all.iter().find(|s| &s.dir == dir && &s.id == id)
}

/// Checks the imports of every spec: each names a loaded spec, and a spec that imports a `tables` spec has tables.
fn check_imports(all: &[Schema]) -> Result<(), String> {
    for s in all {
        for (dir, id) in &s.imports {
            let i = all
                .iter()
                .find(|x| &x.dir == dir && &x.id == id)
                .ok_or_else(|| format!("spec/{}/{}: imports {dir}/{id}, which is not a spec", s.dir, s.id))?;
            if i.tables && !s.tables {
                return Err(format!("spec/{}/{}: imports the tables spec {dir}/{id} without meta.tables", s.dir, s.id));
            }
            if !i.root.parent_refs.is_empty() {
                return Err(format!("spec/{}/{}: the imported root {id} uses _parent", s.dir, s.id));
            }
            if i.direction.is_some() && i.direction != s.direction {
                return Err(format!("spec/{}/{}: imports {dir}/{id} of another meta.direction", s.dir, s.id));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- Rust

const KEYWORDS: [&str; 38] = [
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
    "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn",
];

fn ident(s: &str) -> String {
    if KEYWORDS.contains(&s) { format!("r#{s}") } else { s.to_string() }
}

/// Rust names a generated type must not shadow.
const RESERVED_TYPES: [&str; 16] = [
    "Result", "Option", "Vec", "Error", "Reader", "Writer", "Params", "Default", "Self", "Some", "None", "Ok", "Err",
    "Box", "String", "Clone",
];

fn camel(name: &str) -> String {
    let c = camel_raw(name);
    if RESERVED_TYPES.contains(&c.as_str()) { c + "Type" } else { c }
}

fn camel_raw(name: &str) -> String {
    name.split('_')
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn doc_lines(doc: &str, ind: &str, out: &mut Vec<String>) {
    for line in doc.lines() {
        out.push(if line.is_empty() { format!("{ind}///") } else { format!("{ind}/// {line}") });
    }
}

struct Gen<'a> {
    s: &'a Schema,
    /// Every spec (imported types and member paths into them).
    all: &'a [Schema],
}

impl Gen<'_> {
    /// The `cfg` line of a reader (`decode`) or writer (`encode`) of a spec with `meta.direction`, indented by `ind`:
    /// the writer builds on the sending side, the reader on the receiving side.
    fn direction_cfg(&self, writer: bool, ind: &str, out: &mut Vec<String>) {
        let feature = match (self.s.direction, writer) {
            (None, _) => return,
            (Some("c2s"), true) | (Some("s2c"), false) => "client",
            _ => "server",
        };
        out.push(format!("{ind}#[cfg(feature = \"{feature}\")]"));
    }

    fn ty(&self, name: &str) -> Result<&TypeSpec, String> {
        lookup_type(self.all, self.s, name).map(|(_, t)| t).ok_or_else(|| format!("{}: unknown type {name}", self.s.id))
    }

    /// The spec imported as `name`, if `name` is not a type of this spec.
    fn import(&self, name: &str) -> Option<&Schema> {
        imported(self.all, self.s, name)
    }

    /// The Rust path of an imported spec's module.
    fn module_path(&self, s: &Schema) -> String {
        let (here, there) = (crate_of(&self.s.dir).unwrap_or(""), crate_of(&s.dir).unwrap_or(""));
        if here == there { format!("crate::layout::{}", s.id) } else { format!("{}::layout::{}", there.replace('-', "_"), s.id) }
    }

    /// The Rust type of a user type name: a struct of this module, or the root struct of an imported spec.
    fn type_rust(&self, name: &str) -> String {
        match self.import(name) {
            Some(s) => format!("{}::{}", self.module_path(s), camel(&s.id)),
            None => camel(name),
        }
    }

    /// The read call of a user type: `Type::read(reader, params, tables, args.., parent refs..)?`. An imported root
    /// takes its arguments as its own `Params`.
    fn user_call(&self, name: &str, args: &[Expr], rv: &str, sc: &ReadScope) -> Result<String, String> {
        self.user_call_as(name, args, rv, sc, false).map(|(c, _)| c)
    }

    /// [`Self::user_call`]; with `partial`, the call of a type that has `read_partial` is `Type::read_partial(..)`,
    /// a `(value, Option<Stop>)` (the flag says so).
    fn user_call_as(&self, name: &str, args: &[Expr], rv: &str, sc: &ReadScope, partial: bool) -> Result<(String, bool), String> {
        let reader = if rv == "r" { "r".to_string() } else { format!("&mut {rv}") };
        if let Some(s) = self.import(name) {
            if args.len() != s.root.params.len() {
                return Err(format!("{}: {name} takes {} arguments", self.s.id, s.root.params.len()));
            }
            let module = self.module_path(s);
            let mut fields = Vec::new();
            for ((pn, ty), x) in s.root.params.iter().zip(args) {
                let v = if ty == "bool" { expr::emit_bool(x, sc)? } else { expr::emit_int(x, sc)? };
                fields.push(format!("{}: {v}", ident(pn)));
            }
            let mut call = vec![reader, format!("&{module}::Params {{ {} }}", fields.join(", "))];
            if s.tables {
                call.push("t".into());
            }
            if partial && s.partial {
                return Ok((format!("{module}::{}::read_partial({})", camel(&s.id), call.join(", ")), true));
            }
            return Ok((format!("{module}::{}::read({})?", camel(&s.id), call.join(", ")), false));
        }
        let ut = self.ty(name)?;
        let mut call = vec![reader, "p".to_string()];
        if self.s.tables {
            call.push("t".into());
        }
        for x in args {
            call.push(expr::emit_int(x, sc)?);
        }
        for pr in &ut.parent_refs {
            call.push(sc.name(pr)?.0);
        }
        if args.len() != ut.params.len() {
            return Err(format!("{}: {name} takes {} arguments", self.s.id, ut.params.len()));
        }
        if partial {
            return Ok((format!("{}::read_partial({})", camel(name), call.join(", ")), true));
        }
        Ok((format!("{}::read({})?", camel(name), call.join(", ")), false))
    }

    fn struct_name(&self, t: &TypeSpec) -> String {
        camel(&t.name)
    }

    fn switch_enum(&self, t: &TypeSpec, a: &Attr) -> String {
        format!("{}{}", camel(&t.name), camel(&a.id))
    }

    /// Distinct case types of a switch, in order.
    fn variants(cases: &[(Option<Expr>, String, Vec<Expr>)]) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (_, n, _) in cases {
            if !v.contains(n) {
                v.push(n.clone());
            }
        }
        v
    }

    fn int_rust(width: usize, signed: bool) -> &'static str {
        match (width, signed) {
            (1, false) => "u8",
            (2, false) => "u16",
            (4, false) => "u32",
            (8, false) => "u64",
            (1, true) => "i8",
            (2, true) => "i16",
            (4, true) => "i32",
            _ => "i64",
        }
    }

    fn bits_rust(n: u32) -> &'static str {
        match n {
            1 => "bool",
            2..=8 => "u8",
            9..=16 => "u16",
            17..=32 => "u32",
            _ => "u64",
        }
    }

    /// The Rust type of one element (before repeat / if).
    fn base_rust(&self, t: &TypeSpec, a: &Attr) -> String {
        match &a.kind {
            Kind::Int { width, signed, .. } => Self::int_rust(*width, *signed).into(),
            Kind::Bits(n) => Self::bits_rust(*n).into(),
            Kind::BitsVar(_) => "u64".into(),
            Kind::Huffman => "u32".into(),
            Kind::Bytes | Kind::Strz { .. } => "Vec<u8>".into(),
            Kind::User { name, .. } => self.type_rust(name),
            Kind::Switch { .. } => self.switch_enum(t, a),
            Kind::Contents(_) => unreachable!(),
        }
    }

    fn field_rust(&self, t: &TypeSpec, a: &Attr) -> String {
        let base = self.base_rust(t, a);
        let base = match a.repeat {
            Repeat::No => base,
            _ => format!("Vec<{base}>"),
        };
        if a.cond.is_some() { format!("Option<{base}>") } else { base }
    }

    fn enum_value(&self, e: &str, v: &str) -> Result<i64, String> {
        let (_, vals) =
            self.s.enums.iter().find(|(n, _)| n == e).ok_or_else(|| format!("{}: unknown enum {e}", self.s.id))?;
        vals.iter().find(|(_, n)| n == v).map(|(k, _)| *k).ok_or_else(|| format!("{}: unknown enum value {e}::{v}", self.s.id))
    }

    // ------------------------------------------------ structs

    fn gen_type(&self, t: &TypeSpec, is_root: bool, out: &mut Vec<String>) -> Result<(), String> {
        let name = self.struct_name(t);
        doc_lines(&t.doc, "", out);
        out.push("#[derive(Clone, Debug, Default, PartialEq, Eq)]".into());
        out.push(format!("pub struct {name} {{"));
        for a in &t.seq {
            if matches!(a.kind, Kind::Contents(_)) {
                continue;
            }
            doc_lines(&a.doc, "    ", out);
            if let Some(e) = &a.enum_name {
                out.push(format!("    /// Values: [`{}`].", ident(e)));
            }
            out.push(format!("    pub {}: {},", ident(&a.id), self.field_rust(t, a)));
            if a.keeps_rest() {
                out.push(format!("    /// The bytes of `{}`'s span its type leaves unread.", a.id));
                out.push(format!("    pub {}_rest: Vec<u8>,", a.id));
            }
            if a.unterminated() {
                out.push(format!("    /// `{}` (its last element) ended at the end of the stream without a terminator.", a.id));
                out.push(format!("    pub {}_unterminated: bool,", a.id));
            }
        }
        if is_root {
            out.push("    /// The bytes after the last field (`decode` fills it; `read` leaves it empty).".into());
            out.push("    pub trailing: Vec<u8>,".into());
            if self.s.tables {
                out.push("    /// The unread bits of the last byte, which `read` consumes (the writer fills the byte with them).".into());
                out.push("    pub pad_bits: u8,".into());
            }
        }
        out.push("}".into());
        out.push(String::new());

        // Switch enums.
        for a in &t.seq {
            if let Kind::Switch { cases, .. } = &a.kind {
                let en = self.switch_enum(t, a);
                out.push(format!("/// The `{}` of [`{name}`], selected by its switch.", a.id));
                out.push("#[derive(Clone, Debug, PartialEq, Eq)]".into());
                out.push(format!("pub enum {en} {{"));
                for v in Self::variants(cases) {
                    out.push(format!("    {}({}),", camel(&v), self.type_rust(&v)));
                }
                let has_default = cases.iter().any(|(k, _, _)| k.is_none());
                if a.sized() {
                    out.push("    /// No case matched: the raw bytes.".into());
                    out.push("    Unmatched(Vec<u8>),".into());
                } else if !has_default {
                    out.push("    /// No case matched: nothing was read.".into());
                    out.push("    NoCase,".into());
                }
                out.push("}".into());
                out.push(format!("impl Default for {en} {{"));
                out.push("    fn default() -> Self {".into());
                if a.sized() {
                    out.push("        Self::Unmatched(Vec::new())".into());
                } else if !has_default {
                    out.push("        Self::NoCase".into());
                } else {
                    let first = &Self::variants(cases)[0];
                    out.push(format!("        Self::{}(Default::default())", camel(first)));
                }
                out.push("    }".into());
                out.push("}".into());
                self.direction_cfg(true, "", out);
                out.push(format!("impl {en} {{"));
                if self.s.tables {
                    out.push("    fn write(&self, w: &mut Writer, t: &dyn SaveTables) -> Result<(), Error> {".into());
                } else {
                    out.push("    fn write(&self, w: &mut Writer) {".into());
                }
                let (targs, tend) = if self.s.tables { (", t", "?") } else { ("", "") };
                out.push("        match self {".into());
                for v in Self::variants(cases) {
                    out.push(format!("            Self::{}(v) => v.write(w{targs}){tend},", camel(&v)));
                }
                if a.sized() {
                    out.push("            Self::Unmatched(b) => w.bytes(b),".into());
                } else if !has_default {
                    out.push("            Self::NoCase => {}".into());
                }
                out.push("        }".into());
                if self.s.tables {
                    out.push("        Ok(())".into());
                }
                out.push("    }".into());
                out.push("}".into());
                out.push(String::new());
            }
        }

        // Reader.
        let mut sig = vec!["r: &mut Reader".to_string(), "p: &Params".to_string()];
        if self.s.tables {
            sig.push("t: &dyn SaveTables".into());
        }
        if !is_root {
            for (pn, _) in &t.params {
                sig.push(format!("a_{pn}: i64"));
            }
        }
        for pr in &t.parent_refs {
            sig.push(format!("parent_{pr}: i64"));
        }
        out.push(format!("impl {name} {{"));
        let partial = self.s.partial;
        let mut decls: Vec<String> = Vec::new();
        let mut reads: Vec<String> = Vec::new();
        let mut done: Vec<&Attr> = Vec::new();
        for a in &t.seq {
            self.read_attr(t, a, &done, partial, &mut decls, &mut reads)?;
            done.push(a);
        }
        if partial {
            let names: Vec<&str> = sig.iter().map(|p| p.split(':').next().unwrap_or("")).collect();
            self.direction_cfg(false, "    ", out);
            out.push("    #[allow(clippy::all)]".into());
            out.push(format!("    pub fn read({}) -> Result<Self, Error> {{", sig.join(", ")));
            out.push(format!("        match Self::read_partial({}) {{", names.join(", ")));
            if is_root && self.s.tables {
                out.push("            (mut v, None) => {".into());
                out.push("                v.pad_bits = r.pad_bits();".into());
                out.push("                Ok(v)".into());
                out.push("            }".into());
            } else {
                out.push("            (v, None) => Ok(v),".into());
            }
            out.push("            (_, Some(s)) => Err(s.error),".into());
            out.push("        }".into());
            out.push("    }".into());
            out.push("    /// [`Self::read`] that keeps what it read up to an error, and where it stopped ([`Stop`]).".into());
            if is_root && self.s.tables {
                out.push("    /// It leaves the reader at the bit after the last field: `pad_bits` stays 0 (`read` consumes them).".into());
            }
            self.direction_cfg(false, "    ", out);
            out.push("    #[allow(unused_variables, unused_mut, clippy::all)]".into());
            out.push(format!("    pub fn read_partial({}) -> (Self, Option<Stop>) {{", sig.join(", ")));
            out.extend(decls);
            out.push("        let stop: Option<Stop> = 'read: {".into());
            out.extend(reads.into_iter().map(|l| format!("    {l}")));
            out.push("            None".into());
            out.push("        };".into());
        } else {
            self.direction_cfg(false, "    ", out);
            out.push("    #[allow(unused_variables, unused_mut, clippy::all)]".into());
            out.push(format!("    pub fn read({}) -> Result<Self, Error> {{", sig.join(", ")));
            out.extend(reads);
        }
        let mut inits: Vec<String> = Vec::new();
        for a in &t.seq {
            if matches!(a.kind, Kind::Contents(_)) {
                continue;
            }
            inits.push(format!("{}: v_{}", ident(&a.id), a.id));
            if a.keeps_rest() {
                inits.push(format!("{0}_rest: v_{0}_rest", a.id));
            }
            if a.unterminated() {
                inits.push(format!("{0}_unterminated: v_{0}_unterminated", a.id));
            }
        }
        if is_root {
            inits.push("trailing: Vec::new()".into());
            if self.s.tables {
                inits.push(if partial { "pad_bits: 0" } else { "pad_bits: r.pad_bits()" }.into());
            }
        }
        if partial {
            out.push(format!("        (Self {{ {} }}, stop)", inits.join(", ")));
        } else {
            out.push(format!("        Ok(Self {{ {} }})", inits.join(", ")));
        }
        out.push("    }".into());

        // Writer.
        self.direction_cfg(true, "    ", out);
        out.push(if self.s.tables { "    #[allow(clippy::all, unused_variables)]" } else { "    #[allow(clippy::all)]" }.into());
        if self.s.tables {
            out.push("    pub fn write(&self, w: &mut Writer, t: &dyn SaveTables) -> Result<(), Error> {".into());
        } else {
            out.push("    pub fn write(&self, w: &mut Writer) {".into());
        }
        for a in &t.seq {
            self.write_attr(t, a, out)?;
        }
        if is_root {
            if self.s.tables {
                out.push("        w.pad_bits(self.pad_bits);".into());
            }
            out.push("        w.bytes(&self.trailing);".into());
        }
        if self.s.tables {
            out.push("        Ok(())".into());
        }
        out.push("    }".into());
        out.push("}".into());
        out.push(String::new());
        Ok(())
    }

    fn scope<'b>(&'b self, t: &'b TypeSpec, done: &'b [&'b Attr], elem: Option<&'b Attr>) -> ReadScope<'b> {
        ReadScope { g: self, t, done, elem }
    }

    /// Reads one element of `a` from reader `rv` into an expression.
    fn read_elem(&self, t: &TypeSpec, a: &Attr, rv: &str, sc: &ReadScope) -> Result<String, String> {
        Ok(match &a.kind {
            Kind::Int { width, signed, be } => {
                let raw = if *be { format!("{rv}.int_be({width})?") } else { format!("{rv}.int({width})?") };
                if *signed {
                    format!("{raw} as {} as {}", Self::int_rust(*width, false), Self::int_rust(*width, true))
                } else {
                    format!("{raw} as {}", Self::int_rust(*width, false))
                }
            }
            Kind::Bits(1) => format!("{rv}.bits(1)? != 0"),
            Kind::Bits(n) => format!("{rv}.bits({n})? as {}", Self::bits_rust(*n)),
            Kind::BitsVar(wx) => format!("{rv}.bits(bit_width({}, \"{}\")?)?", expr::emit_int(wx, sc)?, a.id),
            Kind::Huffman => format!("{rv}.item_code_huffman(\"{}\")? as u32", a.id),
            Kind::Bytes => format!("{rv}.rest()"),
            Kind::Strz { .. } => unreachable!("handled by the caller"),
            Kind::User { name, args } => self.user_call(name, args, rv, sc)?,
            Kind::Switch { on, cases } => {
                let en = self.switch_enum(t, a);
                let mut s = format!("match {} {{ ", expr::emit_int(on, sc)?);
                let mut default = None;
                for (k, n, args) in cases {
                    let arm = format!("{en}::{}({})", camel(n), self.user_call(n, args, rv, sc)?);
                    match k {
                        Some(k) => {
                            let v = match k {
                                Expr::Int(i) => *i,
                                Expr::EnumRef(e, v) => self.enum_value(e, v)?,
                                _ => return Err(format!("{}: case key must be a constant", self.s.id)),
                            };
                            let _ = write!(s, "{v} => {arm}, ");
                        }
                        None => default = Some(arm),
                    }
                }
                match default {
                    Some(d) => {
                        let _ = write!(s, "_ => {d} }}");
                    }
                    None if a.sized() => {
                        let _ = write!(s, "_ => {en}::Unmatched({rv}.rest()) }}");
                    }
                    None => {
                        let _ = write!(s, "_ => {en}::NoCase }}");
                    }
                }
                s
            }
            Kind::Contents(_) => unreachable!(),
        })
    }

    /// One element of a user type or switch in a `read_partial`: a statement binding `e`, and also `s` (the
    /// element's `Option<Stop>`) when the flag is set.
    fn read_elem_partial(&self, t: &TypeSpec, a: &Attr, rv: &str, sc: &ReadScope) -> Result<(String, bool), String> {
        match &a.kind {
            Kind::User { name, args } => {
                let (call, partial) = self.user_call_as(name, args, rv, sc, true)?;
                Ok(if partial { (format!("let (e, s) = {call};"), true) } else { (format!("let e = {call};"), false) })
            }
            Kind::Switch { on, cases } => {
                let en = self.switch_enum(t, a);
                let mut m = format!("let (e, s) = match {} {{ ", expr::emit_int(on, sc)?);
                let mut default = None;
                for (k, n, args) in cases {
                    let (call, partial) = self.user_call_as(n, args, rv, sc, true)?;
                    let arm = if partial {
                        format!("{{ let (x, s) = {call}; ({en}::{}(x), s) }}", camel(n))
                    } else {
                        format!("({en}::{}({call}), None)", camel(n))
                    };
                    match k {
                        Some(k) => {
                            let v = match k {
                                Expr::Int(i) => *i,
                                Expr::EnumRef(e, v) => self.enum_value(e, v)?,
                                _ => return Err(format!("{}: case key must be a constant", self.s.id)),
                            };
                            let _ = write!(m, "{v} => {arm}, ");
                        }
                        None => default = Some(arm),
                    }
                }
                match default {
                    Some(d) => {
                        let _ = write!(m, "_ => {d} }};");
                    }
                    None if a.sized() => {
                        let _ = write!(m, "_ => ({en}::Unmatched({rv}.rest()), None) }};");
                    }
                    None => {
                        let _ = write!(m, "_ => ({en}::NoCase, None) }};");
                    }
                }
                Ok((m, true))
            }
            _ => Ok((format!("let e = {};", self.read_elem(t, a, rv, sc)?), false)),
        }
    }

    /// The reader lines of one field. `decls` gets the declarations of its locals (`out` itself unless `partial`).
    /// With `partial` the field's reads run in a closure whose error ends the labeled block `'read` with the `Stop`
    /// (`read_partial`); a nested value or list stays in its local as far as it was read.
    fn read_attr(
        &self,
        t: &TypeSpec,
        a: &Attr,
        done: &[&Attr],
        partial: bool,
        decls: &mut Vec<String>,
        out: &mut Vec<String>,
    ) -> Result<(), String> {
        let id = &a.id;
        let sc = self.scope(t, done, None);
        if let Kind::Contents(bytes) = &a.kind {
            if partial {
                out.push("        let at = r.bit_pos();".into());
                out.push(format!("        if let Err(e) = r.contents(&{bytes:?}, \"{id}\") {{"));
                out.push(format!("            break 'read Some(Stop::from(e).within(\"{id}\", at));"));
                out.push("        }".into());
            } else {
                out.push(format!("        r.contents(&{bytes:?}, \"{id}\")?;"));
            }
            return Ok(());
        }
        let cond = a.cond.as_ref().map(|c| expr::emit_bool(c, &sc)).transpose()?;
        let rust = self.field_rust(t, a);
        // Declarations.
        let decls = if partial { decls } else { &mut *out };
        decls.push(format!("        let mut v_{id}: {rust} = Default::default();"));
        if a.keeps_rest() {
            decls.push(format!("        let mut v_{id}_rest: Vec<u8> = Vec::new();"));
        }
        if a.unterminated() {
            decls.push(format!("        let mut v_{id}_unterminated = false;"));
        }
        let mut body: Vec<String> = Vec::new();
        // One element, into `e` (and its stop `s`, `nested`).
        let mut elem: Vec<String> = Vec::new();
        let mut nested = false;
        let sized = a.sized();
        let rv = if sized { "sub" } else { "r" };
        if let Some(sz) = &a.size {
            let n = expr::emit_int(sz, &sc)?;
            elem.push(format!("let mut sub = r.sub({n}, \"{id}\")?;"));
        } else if a.size_eos {
            elem.push("let mut sub = r.sub_rest();".into());
        }
        match &a.kind {
            Kind::Strz { term, eos_error } => {
                if sized {
                    return Err(format!("{}: {id}: sized terminator field", self.s.id));
                }
                if *eos_error {
                    elem.push(format!("let e = r.term({term}, \"{id}\")?;"));
                } else {
                    elem.push(format!("let (e, found) = r.term_eos({term});"));
                    elem.push(format!("v_{id}_unterminated = !found;"));
                }
            }
            _ if partial => {
                let (line, n) = self.read_elem_partial(t, a, rv, &sc)?;
                elem.push(line);
                nested = n;
            }
            _ => elem.push(format!("let e = {};", self.read_elem(t, a, rv, &sc)?)),
        }
        if a.keeps_rest() {
            elem.push(format!("v_{id}_rest = sub.rest();"));
        }
        // Validation of the element.
        let mut checks: Vec<String> = Vec::new();
        for (k, x) in &a.valid {
            let check = match k.as_str() {
                "in-enum" => {
                    let e = a.enum_name.as_ref().ok_or_else(|| format!("{}: {id}: in-enum without enum", self.s.id))?;
                    format!("{}::name(e as i64).is_some()", ident(e))
                }
                "min" => format!("(e as i64) >= {}", expr::emit_int(x, &sc)?),
                "max" => format!("(e as i64) <= {}", expr::emit_int(x, &sc)?),
                _ => format!("(e as i64) == {}", expr::emit_int(x, &sc)?),
            };
            checks.push(format!("if !({check}) {{ return Err(Error::new(ErrorKind::Invalid, \"{id}: not valid ({k})\").into()); }}"));
        }
        if !partial {
            // `read`: an element is checked before it is stored.
            for c in checks.drain(..) {
                elem.push(c.replace(").into()); }", ")); }"));
            }
        }
        // `read_partial`: the element is stored, then its own stop and its checks end the field.
        let nested_stop = "if let Some(s) = s { return Err(s); }".to_string();
        match &a.repeat {
            Repeat::No => {
                body.extend(elem);
                body.push(if a.cond.is_some() { format!("v_{id} = Some(e);") } else { format!("v_{id} = e;") });
                if nested {
                    body.push(nested_stop.clone());
                }
                // A checked element is a number (`Copy`): `e` is still readable after the store.
                body.extend(checks.iter().cloned());
            }
            _ if partial => {
                body.push(if a.cond.is_some() {
                    format!("let items = v_{id}.insert(Vec::new());")
                } else {
                    format!("let items = &mut v_{id};")
                });
                let (head, until) = match &a.repeat {
                    Repeat::Expr(n) => (format!("for _ in 0..{} {{", expr::emit_int(n, &sc)?), None),
                    Repeat::Eos => ("while !r.eof() {".to_string(), None),
                    Repeat::Until(u) => ("loop {".to_string(), Some(expr::emit_bool(u, &self.scope(t, done, Some(a)))?)),
                    Repeat::No => unreachable!(),
                };
                body.push(head);
                body.extend(elem.into_iter().map(|l| format!("    {l}")));
                if let Some(u) = &until {
                    body.push(format!("    let stop = {u};"));
                }
                body.push("    items.push(e);".into());
                if nested {
                    body.push(format!("    {nested_stop}"));
                }
                body.extend(checks.iter().map(|c| format!("    {c}")));
                if until.is_some() {
                    body.push("    if stop { break; }".into());
                }
                body.push("}".into());
            }
            Repeat::Expr(n) => {
                let n = expr::emit_int(n, &sc)?;
                body.push("let mut items = Vec::new();".into());
                body.push(format!("for _ in 0..{n} {{"));
                body.extend(elem.into_iter().map(|l| format!("    {l}")));
                body.push("    items.push(e);".into());
                body.push("}".into());
                body.push(if a.cond.is_some() { format!("v_{id} = Some(items);") } else { format!("v_{id} = items;") });
            }
            Repeat::Eos => {
                body.push("let mut items = Vec::new();".into());
                body.push("while !r.eof() {".into());
                body.extend(elem.into_iter().map(|l| format!("    {l}")));
                body.push("    items.push(e);".into());
                body.push("}".into());
                body.push(if a.cond.is_some() { format!("v_{id} = Some(items);") } else { format!("v_{id} = items;") });
            }
            Repeat::Until(u) => {
                let esc = self.scope(t, done, Some(a));
                let until = expr::emit_bool(u, &esc)?;
                body.push("let mut items = Vec::new();".into());
                body.push("loop {".into());
                body.extend(elem.into_iter().map(|l| format!("    {l}")));
                body.push(format!("    let stop = {until};"));
                body.push("    items.push(e);".into());
                body.push("    if stop { break; }".into());
                body.push("}".into());
                body.push(if a.cond.is_some() { format!("v_{id} = Some(items);") } else { format!("v_{id} = items;") });
            }
        }
        let mut block = vec![match cond {
            Some(c) => format!("if {c} {{"),
            None => "{".to_string(),
        }];
        block.extend(body.into_iter().map(|l| format!("    {l}")));
        block.push("}".into());
        if partial {
            out.push("        let at = r.bit_pos();".into());
            out.push("        let res = (|| -> Result<(), Stop> {".into());
            out.extend(block.into_iter().map(|l| format!("            {l}")));
            out.push("            Ok(())".into());
            out.push("        })();".into());
            out.push("        if let Err(s) = res {".into());
            out.push(format!("            break 'read Some(s.within(\"{id}\", at));"));
            out.push("        }".into());
        } else {
            out.extend(block.into_iter().map(|l| format!("        {l}")));
        }
        Ok(())
    }

    fn write_elem(&self, t: &TypeSpec, a: &Attr, v: &str) -> Result<String, String> {
        Ok(match &a.kind {
            Kind::Int { width, signed, be } => {
                let val = if *signed { format!("*{v} as i64 as u64") } else { format!("u64::from(*{v})") };
                if *be { format!("w.int_be({val}, {width});") } else { format!("w.int({val}, {width});") }
            }
            Kind::Bits(n) => format!("w.bits(u64::from(*{v}), {n});"),
            Kind::BitsVar(wx) => {
                let ws = WriteScope { g: self, t };
                format!("w.bits_checked(*{v}, bit_width({}, \"{}\")?, \"{}\")?;", expr::emit_int(wx, &ws)?, a.id, a.id)
            }
            Kind::Huffman if self.s.tables => format!("w.item_code_huffman(u64::from(*{v}), \"{}\")?;", a.id),
            Kind::Huffman => return Err(format!("{}: {}: item_code_huffman needs a fallible writer (meta.tables)", self.s.id, a.id)),
            Kind::Bytes => format!("w.bytes({v});"),
            Kind::Strz { term, .. } => format!("w.bytes({v}); w.byte({term});"),
            Kind::User { .. } | Kind::Switch { .. } if self.s.tables => format!("({v}).write(w, t)?;"),
            Kind::User { .. } | Kind::Switch { .. } => format!("({v}).write(w);"),
            Kind::Contents(_) => unreachable!(),
        })
    }

    fn write_attr(&self, t: &TypeSpec, a: &Attr, out: &mut Vec<String>) -> Result<(), String> {
        let id = &a.id;
        let field = format!("self.{}", ident(id));
        if let Kind::Contents(bytes) = &a.kind {
            out.push(format!("        w.bytes(&{bytes:?});"));
            return Ok(());
        }
        let mut lines = Vec::new();
        let target = if a.cond.is_some() { "x".to_string() } else { format!("&{field}") };
        match (&a.repeat, a.unterminated()) {
            (Repeat::No, true) => {
                lines.push(format!("w.bytes({target});"));
                if let Kind::Strz { term, .. } = a.kind {
                    lines.push(format!("if !self.{id}_unterminated {{ w.byte({term}); }}"));
                }
            }
            (Repeat::No, false) => lines.push(self.write_elem(t, a, &target)?),
            (_, true) => {
                if let Kind::Strz { term, .. } = a.kind {
                    lines.push(format!("let n = ({target}).len();"));
                    lines.push(format!("for (i, e) in ({target}).iter().enumerate() {{"));
                    lines.push("    w.bytes(e);".into());
                    lines.push(format!("    if i + 1 < n || !self.{id}_unterminated {{ w.byte({term}); }}"));
                    lines.push("}".into());
                }
            }
            (_, false) => {
                lines.push(format!("for e in ({target}).iter() {{"));
                lines.push(format!("    {}", self.write_elem(t, a, "e")?));
                lines.push("}".into());
            }
        }
        if a.keeps_rest() {
            lines.push(format!("w.bytes(&self.{id}_rest);"));
        }
        if a.cond.is_some() {
            out.push(format!("        if let Some(x) = &{field} {{"));
            out.extend(lines.into_iter().map(|l| format!("            {l}")));
            out.push("        }".into());
        } else {
            out.extend(lines.into_iter().map(|l| format!("        {l}")));
        }
        Ok(())
    }

    fn module(&self) -> Result<String, String> {
        let s = self.s;
        let mut out: Vec<String> = vec![
            format!("//! @generated by `cargo xtask gen` from `spec/{}/{}.toml`; do not edit.", s.dir, s.id),
            "//!".into(),
        ];
        for line in s.root.doc.lines() {
            out.push(if line.is_empty() { "//!".into() } else { format!("//! {line}") });
        }
        out.push("#![allow(clippy::all, clippy::pedantic, dead_code, unused_parens, unused_assignments)]".into());
        out.push(String::new());
        out.push(if s.partial { "pub use d2_bits::{Error, ErrorKind, Reader, Stop, Writer};" } else { "pub use d2_bits::{Error, ErrorKind, Reader, Writer};" }.into());
        if s.tables {
            out.push("pub use d2_tables::{BaseColumn, BaseColumns, SaveTables, StatColumn, StatColumns};".into());
            out.push("#[allow(unused_imports)]".into());
            out.push("use d2_bits::bit_width;".into());
            out.push("#[allow(unused_imports)]".into());
            out.push("use d2_tables::{table_base_column, table_stat_column};".into());
        }
        out.push(String::new());
        // Params.
        out.push("/// The parameters of the root type.".into());
        out.push("#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]".into());
        if s.root.params.is_empty() {
            out.push("pub struct Params {}".into());
        } else {
            out.push("pub struct Params {".into());
            for (n, ty) in &s.root.params {
                let rt = if ty == "bool" { "bool".to_string() } else { "i64".to_string() };
                out.push(format!("    pub {}: {rt},", ident(n)));
            }
            out.push("}".into());
        }
        out.push(String::new());
        // Enums.
        for (n, vals) in &s.enums {
            out.push(format!("/// Enum `{n}`: the named values."));
            out.push(format!("pub mod {} {{", ident(n)));
            for (k, v) in vals {
                out.push(format!("    pub const {}: i64 = {:#x};", v.to_uppercase(), k));
            }
            out.push("    /// The name of a value.".into());
            out.push("    pub fn name(v: i64) -> Option<&'static str> {".into());
            out.push("        Some(match v {".into());
            for (k, v) in vals {
                out.push(format!("            {:#x} => \"{v}\",", k));
            }
            out.push("            _ => return None,".into());
            out.push("        })".into());
            out.push("    }".into());
            out.push("}".into());
            out.push(String::new());
        }
        self.gen_type(&s.root, true, &mut out)?;
        let root = self.struct_name(&s.root);
        out.push(format!("impl {root} {{"));
        if s.tables {
            out.push("    /// Reads one value from the whole buffer; the bytes after it go to `trailing`.".into());
            self.direction_cfg(false, "    ", &mut out);
        out.push("    pub fn decode(data: &[u8], p: &Params, t: &dyn SaveTables) -> Result<Self, Error> {".into());
            out.push("        let r = &mut Reader::new(data);".into());
            out.push("        let mut v = Self::read(r, p, t)?;".into());
            out.push("        v.trailing = r.rest();".into());
            out.push("        Ok(v)".into());
            out.push("    }".into());
            out.push("    /// The exact bytes (the inverse of `decode`).".into());
            self.direction_cfg(true, "    ", &mut out);
        out.push("    pub fn encode(&self, t: &dyn SaveTables) -> Result<Vec<u8>, Error> {".into());
            out.push("        let mut w = Writer::default();".into());
            out.push("        self.write(&mut w, t)?;".into());
            out.push("        Ok(w.finish())".into());
            out.push("    }".into());
            out.push("}".into());
            out.push(String::new());
            for t in &s.types {
                self.gen_type(t, false, &mut out)?;
            }
            return Ok(out.join("\n").trim_end().to_string() + "\n");
        }
        if s.root.params.is_empty() {
            out.push("    /// Reads one value from the whole buffer; the bytes after it go to `trailing`.".into());
            self.direction_cfg(false, "    ", &mut out);
            out.push("    pub fn decode(data: &[u8]) -> Result<Self, Error> {".into());
            out.push("        let r = &mut Reader::new(data);".into());
            out.push("        let mut v = Self::read(r, &Params::default())?;".into());
            out.push("        v.trailing = r.rest();".into());
            out.push("        Ok(v)".into());
        } else {
            out.push("    /// Reads one value from the whole buffer; the bytes after it go to `trailing`.".into());
            self.direction_cfg(false, "    ", &mut out);
            out.push("    pub fn decode(data: &[u8], p: &Params) -> Result<Self, Error> {".into());
            out.push("        let r = &mut Reader::new(data);".into());
            out.push("        let mut v = Self::read(r, p)?;".into());
            out.push("        v.trailing = r.rest();".into());
            out.push("        Ok(v)".into());
        }
        out.push("    }".into());
        out.push("    /// The exact bytes (the inverse of `decode`).".into());
        self.direction_cfg(true, "    ", &mut out);
        out.push("    pub fn encode(&self) -> Vec<u8> {".into());
        out.push("        let mut w = Writer::default();".into());
        out.push("        self.write(&mut w);".into());
        out.push("        w.finish()".into());
        out.push("    }".into());
        out.push("}".into());
        out.push(String::new());
        for t in &s.types {
            self.gen_type(t, false, &mut out)?;
        }
        Ok(out.join("\n").trim_end().to_string() + "\n")
    }
}

struct ReadScope<'a> {
    g: &'a Gen<'a>,
    t: &'a TypeSpec,
    done: &'a [&'a Attr],
    elem: Option<&'a Attr>,
}

impl ReadScope<'_> {
    fn local(&self, a: &Attr, v: &str) -> Result<(String, Ty), String> {
        if a.cond.is_some() || !matches!(a.repeat, Repeat::No) {
            return Err(format!("{}: {} is optional or repeated in an expression", self.g.s.id, a.id));
        }
        Ok(match &a.kind {
            Kind::Int { .. } => (format!("({v} as i64)"), Ty::Int),
            Kind::Bits(1) => (v.to_string(), Ty::Bool),
            Kind::Bits(_) | Kind::BitsVar(_) | Kind::Huffman => (format!("({v} as i64)"), Ty::Int),
            _ => return Err(format!("{}: {} is not a number", self.g.s.id, a.id)),
        })
    }
}

/// The columns of the run-time tables (`SaveTables` in the runtime) and their expression types.
fn table_lookup(g: &Gen, base: &str, method: &str, args: &[String], field: &str) -> Result<(String, Ty), String> {
    if base != "_tables" || !g.s.tables {
        return Err(format!("{}: unsupported lookup {base}.{method}", g.s.id));
    }
    const STAT: [&str; 6] = ["save_bits", "save_add", "save_param_bits", "csv_bits", "csv_param", "val_shift"];
    const BASE: [&str; 10] = [
        "armor",
        "weapon",
        "gold",
        "stackable",
        "quest",
        "quest_diff_check",
        "charm",
        "body_part",
        "scroll_or_book",
        "advanced_stash_stackable",
    ];
    let [arg] = args else { return Err(format!("{}: {method} takes one argument", g.s.id)) };
    match method {
        // One column per lookup, so a caller that knows only some columns can answer (`SaveTables::stat_column`).
        "stat" if STAT.contains(&field) => {
            Ok((format!("table_stat_column(t, {arg}, StatColumn::{})?", camel_raw(field)), Ty::Int))
        }
        "base" if BASE.contains(&field) => {
            Ok((format!("table_base_column(t, {arg}, BaseColumn::{})?", camel_raw(field)), Ty::Bool))
        }
        _ => Err(format!("{}: unknown table column {method}(..).{field}", g.s.id)),
    }
}

/// Names in a writer: the scalar fields of the value being written and the tables.
struct WriteScope<'a> {
    g: &'a Gen<'a>,
    t: &'a TypeSpec,
}

impl Scope for WriteScope<'_> {
    fn name(&self, name: &str) -> Result<(String, Ty), String> {
        let a = self.t.seq.iter().find(|a| a.id == name).ok_or_else(|| {
            format!("{}: a writer width may only use fields of {} ({name})", self.g.s.id, self.t.name)
        })?;
        if a.cond.is_some() || !matches!(a.repeat, Repeat::No) {
            return Err(format!("{}: {} is optional or repeated in a writer width", self.g.s.id, a.id));
        }
        let v = format!("self.{}", ident(name));
        Ok(match &a.kind {
            Kind::Int { .. } | Kind::Bits(2..) | Kind::BitsVar(_) | Kind::Huffman => (format!("({v} as i64)"), Ty::Int),
            Kind::Bits(_) => (v, Ty::Bool),
            _ => return Err(format!("{}: {} is not a number", self.g.s.id, a.id)),
        })
    }
    fn member(&self, base: &str, member: &str) -> Result<(String, Ty), String> {
        Err(format!("{}: {base}.{member} in a writer width", self.g.s.id))
    }
    fn enum_value(&self, e: &str, v: &str) -> Result<i64, String> {
        self.g.enum_value(e, v)
    }
    fn lookup(&self, base: &str, method: &str, args: &[String], field: &str) -> Result<(String, Ty), String> {
        table_lookup(self.g, base, method, args, field)
    }
}

impl Scope for ReadScope<'_> {
    fn lookup(&self, base: &str, method: &str, args: &[String], field: &str) -> Result<(String, Ty), String> {
        table_lookup(self.g, base, method, args, field)
    }
    fn name(&self, name: &str) -> Result<(String, Ty), String> {
        if name == "_" {
            // The element just read, in `repeat-until`.
            let a = self.elem.ok_or_else(|| format!("{}: `_` outside repeat-until", self.g.s.id))?;
            return Ok(match &a.kind {
                Kind::Bits(1) => ("e".into(), Ty::Bool),
                Kind::Int { .. } | Kind::Bits(_) | Kind::BitsVar(_) | Kind::Huffman => ("(e as i64)".into(), Ty::Int),
                _ => return Err(format!("{}: `_` of {} is not a number", self.g.s.id, a.id)),
            });
        }
        if let Some(a) = self.done.iter().rev().find(|a| a.id == name) {
            return self.local(a, &format!("v_{name}"));
        }
        let is_root = std::ptr::eq(self.t, &self.g.s.root);
        if !is_root && self.t.params.iter().any(|(n, _)| n == name) {
            let ty = &self.t.params.iter().find(|(n, _)| n == name).unwrap().1;
            return Ok(if ty == "bool" { (format!("(a_{name} != 0)"), Ty::Bool) } else { (format!("a_{name}"), Ty::Int) });
        }
        if self.t.parent_refs.iter().any(|n| n == name) {
            return Ok((format!("parent_{name}"), Ty::Int));
        }
        if let Some((_, ty)) = self.g.s.root.params.iter().find(|(n, _)| n == name) {
            return Ok(if ty == "bool" { (format!("p.{}", ident(name)), Ty::Bool) } else { (format!("p.{}", ident(name)), Ty::Int) });
        }
        Err(format!("{}: unknown name {name} in {}", self.g.s.id, self.t.name))
    }

    fn path(&self, base: &str, members: &[String]) -> Result<(String, Ty), String> {
        let id = &self.g.s.id;
        let a = self.done.iter().rev().find(|a| a.id == base).ok_or_else(|| format!("{id}: unknown {base}"))?;
        let Kind::User { name, .. } = &a.kind else {
            return Err(format!("{id}: {base}.{} needs a user type", members.join(".")));
        };
        if !matches!(a.repeat, Repeat::No) {
            return Err(format!("{id}: {base} is repeated in a member path"));
        }
        // An `Option<&T>` chain when a step is optional; a plain field access otherwise.
        let mut optional = a.cond.is_some();
        let mut access = format!("v_{base}");
        let mut chain = if optional { format!("v_{base}.as_ref()") } else { format!("Some(&v_{base})") };
        let (mut owner, mut ty) =
            lookup_type(self.g.all, self.g.s, name).ok_or_else(|| format!("{id}: unknown type {name}"))?;
        for (i, m) in members.iter().enumerate() {
            let f = ty
                .seq
                .iter()
                .find(|f| f.id == *m && !matches!(f.kind, Kind::Contents(_)))
                .ok_or_else(|| format!("{id}: {} has no field {m}", ty.name))?;
            if !matches!(f.repeat, Repeat::No) {
                return Err(format!("{id}: {}.{m} is repeated in a member path", ty.name));
            }
            if f.cond.is_some() {
                chain = format!("{chain}.and_then(|x| x.{}.as_ref())", ident(m));
                optional = true;
            } else {
                chain = format!("{chain}.map(|x| &x.{})", ident(m));
            }
            access = format!("{access}.{}", ident(m));
            let last = i + 1 == members.len();
            match (&f.kind, last) {
                (Kind::User { name, .. }, false) => {
                    (owner, ty) = lookup_type(self.g.all, owner, name).ok_or_else(|| format!("{id}: unknown type {name}"))?;
                }
                (Kind::Bits(1), true) => {
                    return Ok(if optional { (format!("{chain}.map_or(false, |x| *x)"), Ty::Bool) } else { (access, Ty::Bool) });
                }
                (Kind::Int { .. } | Kind::Bits(_) | Kind::BitsVar(_) | Kind::Huffman, true) => {
                    return Ok(if optional {
                        (format!("{chain}.map_or(0i64, |x| *x as i64)"), Ty::Int)
                    } else {
                        (format!("({access} as i64)"), Ty::Int)
                    });
                }
                _ => return Err(format!("{id}: {base}.{} is not a number through user types", members.join("."))),
            }
        }
        Err(format!("{id}: {base}: an empty member path"))
    }

    fn member(&self, base: &str, member: &str) -> Result<(String, Ty), String> {
        match base {
            "_io" if member == "eof" => Ok(("r.eof()".into(), Ty::Bool)),
            "_io" if member == "size" => Ok(("(r.size() as i64)".into(), Ty::Int)),
            "_io" if member == "pos" => Ok(("(r.pos() as i64)".into(), Ty::Int)),
            "_root" => {
                let (_, ty) = self.g.s.root.params.iter().find(|(n, _)| n == member).ok_or_else(|| {
                    format!("{}: _root.{member} is not a root parameter", self.g.s.id)
                })?;
                Ok((format!("p.{}", ident(member)), if ty == "bool" { Ty::Bool } else { Ty::Int }))
            }
            "_parent" => Ok((format!("parent_{member}"), Ty::Int)),
            "_" => {
                let a = self.elem.ok_or_else(|| format!("{}: `_` outside repeat-until", self.g.s.id))?;
                match (&a.kind, member) {
                    (Kind::Bytes | Kind::Strz { .. }, "size") => Ok(("(e.len() as i64)".into(), Ty::Int)),
                    (Kind::User { .. }, m) => Ok((format!("(e.{} as i64)", ident(m)), Ty::Int)),
                    _ => Err(format!("{}: unsupported _.{member}", self.g.s.id)),
                }
            }
            b => {
                // `x.size` of a bytes field read before.
                let a = self.done.iter().rev().find(|a| a.id == b).ok_or_else(|| format!("{}: unknown {b}", self.g.s.id))?;
                match (&a.kind, member) {
                    (Kind::Bytes | Kind::Strz { .. }, "size") => Ok((format!("(v_{b}.len() as i64)"), Ty::Int)),
                    (Kind::User { .. }, _) => self.path(b, &[member.to_string()]),
                    _ => Err(format!("{}: unsupported {b}.{member}", self.g.s.id)),
                }
            }
        }
    }

    fn enum_value(&self, e: &str, v: &str) -> Result<i64, String> {
        self.g.enum_value(e, v)
    }
}

// ---------------------------------------------------------------- Kaitai documentation

fn yaml_scalar(v: &Value) -> String {
    match v {
        Value::String(s) => {
            let plain = !s.is_empty()
                && !s.starts_with(|c: char| "!&*-?[]{}|>'\"%@`#,: ".contains(c))
                && !s.contains(": ")
                && !s.contains(" #")
                && !s.ends_with(':')
                && !matches!(s.as_str(), "true" | "false" | "null" | "yes" | "no")
                && s.parse::<f64>().is_err();
            if plain { s.clone() } else { format!("'{}'", s.replace('\'', "''")) }
        }
        Value::Integer(i) => i.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Float(f) => f.to_string(),
        other => other.to_string(),
    }
}

fn yaml_key(k: &str) -> String {
    if let Some(h) = k.strip_prefix("0x") {
        if h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return k.to_string();
        }
    }
    yaml_scalar(&Value::String(k.to_string()))
}

fn yaml(v: &Value, ind: usize, out: &mut Vec<String>) {
    let p = " ".repeat(ind);
    match v {
        Value::Table(t) => {
            for (k, x) in t {
                match x {
                    Value::String(s) if s.contains('\n') => {
                        out.push(format!("{p}{}: |", yaml_key(k)));
                        for line in s.trim_end().lines() {
                            out.push(if line.is_empty() { String::new() } else { format!("{p}  {line}") });
                        }
                    }
                    Value::Table(_) => {
                        out.push(format!("{p}{}:", yaml_key(k)));
                        yaml(x, ind + 2, out);
                    }
                    Value::Array(a) if a.iter().all(|e| !matches!(e, Value::Table(_))) => {
                        let items: Vec<String> = a.iter().map(|e| match e {
                            Value::Integer(i) if k == "contents" => format!("{i:#x}"),
                            e => yaml_scalar(e),
                        }).collect();
                        out.push(format!("{p}{}: [{}]", yaml_key(k), items.join(", ")));
                    }
                    Value::Array(_) => {
                        out.push(format!("{p}{}:", yaml_key(k)));
                        yaml(x, ind + 2, out);
                    }
                    _ => out.push(format!("{p}{}: {}", yaml_key(k), yaml_scalar(x))),
                }
            }
        }
        Value::Array(a) => {
            for e in a {
                let mut sub = Vec::new();
                yaml(e, ind + 2, &mut sub);
                if let Some(first) = sub.first_mut() {
                    *first = format!("{p}- {}", first.trim_start());
                }
                out.extend(sub);
            }
        }
        other => out.push(format!("{p}{}", yaml_scalar(other))),
    }
}

fn ksy(s: &Schema) -> String {
    // Kaitai order: meta, doc, doc-ref, params, seq, types, enums.
    let t = s.raw.as_table().unwrap();
    let mut ordered = toml::Table::new();
    for k in ["meta", "doc", "doc-ref", "params", "seq", "types", "enums"] {
        if let Some(v) = t.get(k) {
            ordered.insert(k.to_string(), v.clone());
        }
    }
    let mut out = vec![format!(
        "# @generated by `cargo xtask gen` from spec/{}/{}.toml; do not edit. Documentation only.",
        s.dir, s.id
    )];
    yaml(&Value::Table(ordered), 0, &mut out);
    out.join("\n") + "\n"
}

// ---------------------------------------------------------------- runtime and entry

pub fn generate(root: &Path, out: &mut Outputs) -> Result<(), String> {
    let spec = root.join("spec");
    let mut schemas = Vec::new();
    let mut dirs: Vec<_> = std::fs::read_dir(&spec).map_err(|e| format!("spec: {e}"))?.flatten().collect();
    dirs.sort_by_key(|d| d.file_name());
    for d in dirs {
        if !d.path().is_dir() {
            continue;
        }
        let dir = d.file_name().to_string_lossy().into_owned();
        let mut files: Vec<_> = std::fs::read_dir(d.path()).map_err(|e| e.to_string())?.flatten().collect();
        files.sort_by_key(|f| f.file_name());
        for f in files {
            let p = f.path();
            if p.extension().is_some_and(|x| x == "toml") && p.file_name().is_some_and(|n| n != "catalogue.toml") {
                schemas.push(load_schema(&p, &dir)?);
            }
        }
    }
    check_imports(&schemas)?;
    let mut mods: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for s in &schemas {
        let g = Gen { s, all: &schemas };
        let krate = crate_of(&s.dir)?;
        out.write(&format!("crates/{krate}/src/layout/{}.rs", s.id), &g.module()?);
        out.write(&format!("schemas/{}/{}.ksy", s.dir, s.id), &ksy(s));
        mods.entry(krate).or_default().push(format!("pub mod {};", s.id));
    }
    for (krate, list) in mods {
        let mut text = vec![
            "//! @generated by `cargo xtask gen` from `spec/`; do not edit.".to_string(),
            "//!".into(),
            "//! The layout specs of this crate as Rust: one module per spec, plain structs with exact readers and writers."
                .into(),
            String::new(),
        ];
        text.extend(list);
        out.write(&format!("crates/{krate}/src/layout/mod.rs"), &(text.join("
") + "
"));
    }
    out.write("crates/d2-bits/src/runtime.rs", include_str!("bits_runtime.rs.in"));
    out.write("crates/d2-tables/src/columns.rs", include_str!("tables_columns.rs.in"));
    println!("layouts: {} specs", schemas.len());
    Ok(())
}
