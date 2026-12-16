//! The D2GS message catalogue (`spec/d2gs/catalogue.toml`): typed codecs (`d2gs_messages.rs`), one wire test per
//! message and direction, and the Kaitai schemas of both directions (documentation only).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde::Deserialize;

use crate::out::Outputs;

const SPEC: &str = "spec/d2gs/catalogue.toml";
const CRATE: &str = "crates/d2-gs";

// ---------------------------------------------------------------- spec

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    widths: Widths,
    elements: BTreeMap<String, Vec<String>>,
    s2c: Vec<RawMessage>,
    c2s: Vec<RawMessage>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Widths {
    server: Vec<i16>,
    client: Vec<i16>,
    client_admin_id: u8,
    client_admin_width: i16,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
enum FixtureValue {
    Int(i64),
    Text(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    op: u8,
    name: String,
    #[serde(rename = "struct")]
    struct_name: Option<String>,
    #[serde(default = "typed")]
    status: String,
    owner: Option<String>,
    fields: Vec<String>,
    source: Option<String>,
    #[serde(default)]
    fixture: BTreeMap<String, FixtureValue>,
    #[serde(default)]
    note: String,
}

fn typed() -> String {
    "typed".into()
}

// ---------------------------------------------------------------- model

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cls {
    Int,
    Bits,
    Bytes,
    Array,
    Strz,
    Rest,
    Sized,
    Total,
    Count,
    Len,
    List,
}

#[derive(Clone, Debug)]
pub(crate) struct Field {
    name: String,
    kind: String,
    pub(crate) cls: Cls,
    target: Option<String>,
    count: Option<usize>,
    elem: Option<String>,
    /// Fixed byte width, None when variable.
    pub(crate) width: Option<usize>,
    pub(crate) bits: u32,
    derived: bool,
    rust: String,
    signed: bool,
    base: String,
    array_fill: u64,
}

fn int_kind(kind: &str) -> Option<(usize, &'static str, bool)> {
    Some(match kind {
        "u1" => (1, "u8", false),
        "u2" => (2, "u16", false),
        "u4" => (4, "u32", false),
        "s1" => (1, "i8", true),
        "s2" => (2, "i16", true),
        "s4" => (4, "i32", true),
        _ => return None,
    })
}

fn parse_int(s: &str) -> Result<u64, String> {
    let r = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16)
    } else {
        s.parse()
    };
    r.map_err(|_| format!("bad number {s:?}"))
}

fn camel(name: &str) -> String {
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

struct Ctx {
    elements: BTreeMap<String, Vec<String>>,
}

impl Ctx {
    fn elem_fields(&self, elem: &str) -> Result<Vec<Field>, String> {
        let specs = self.elements.get(elem).ok_or_else(|| format!("unknown element {elem}"))?;
        specs.iter().map(|s| self.field(s)).collect()
    }

    fn elem_width(&self, elem: &str) -> Result<usize, String> {
        let mut total = 0;
        for f in self.elem_fields(elem)? {
            total += f.width.ok_or_else(|| format!("element {elem} has a variable field"))?;
        }
        Ok(total)
    }

    fn field(&self, spec: &str) -> Result<Field, String> {
        let (name, kind) = spec.split_once(':').ok_or_else(|| format!("field without kind {spec:?}"))?;
        let mut f = Field {
            name: name.into(),
            kind: kind.into(),
            cls: Cls::Int,
            target: None,
            count: None,
            elem: None,
            width: None,
            bits: 0,
            derived: false,
            rust: String::new(),
            signed: false,
            base: String::new(),
            array_fill: 0,
        };
        if let Some((w, rust, signed)) = int_kind(kind) {
            f.width = Some(w);
            f.rust = rust.into();
            f.signed = signed;
        } else if kind.len() > 1 && kind.starts_with('b') && kind[1..].bytes().all(|b| b.is_ascii_digit()) {
            f.cls = Cls::Bits;
            f.bits = kind[1..].parse().unwrap();
            f.rust = match f.bits {
                1 => "bool",
                2..=8 => "u8",
                9..=16 => "u16",
                17..=32 => "u32",
                _ => "u64",
            }
            .into();
        } else if let Some(n) = kind.strip_prefix("bytes") {
            f.cls = Cls::Bytes;
            f.width = Some(parse_int(n)? as usize);
            f.rust = "Vec<u8>".into();
        } else if kind.starts_with("u2x") || kind.starts_with("u4x") {
            let (base, entries) = kind.split_once('x').unwrap();
            let (n, fill) = match entries.split_once('=') {
                Some((n, fill)) => (n, Some(fill)),
                None => (entries, None),
            };
            let (bw, brust, _) = int_kind(base).unwrap();
            f.cls = Cls::Array;
            f.base = base.into();
            f.count = Some(parse_int(n)? as usize);
            f.width = Some(bw * f.count.unwrap());
            f.rust = format!("Vec<{brust}>");
            f.array_fill = match fill {
                Some(v) => parse_int(v)?,
                None => 0,
            };
            if f.array_fill >= 1 << (bw * 8) {
                return Err(format!("array fill out of range in {spec:?}"));
            }
        } else if kind == "strz" {
            f.cls = Cls::Strz;
            f.rust = "Vec<u8>".into();
        } else if kind == "rest" || kind == "sized" {
            f.cls = if kind == "rest" { Cls::Rest } else { Cls::Sized };
            f.rust = "Vec<u8>".into();
        } else if kind == "total1" || kind == "total2" {
            f.cls = Cls::Total;
            f.width = Some(if kind == "total1" { 1 } else { 2 });
            f.derived = true;
        } else if kind.starts_with("count1>") || kind.starts_with("len1>") || kind.starts_with("len2>") {
            let (head, target) = kind.split_once('>').unwrap();
            f.target = Some(target.into());
            f.cls = if head.starts_with("count") { Cls::Count } else { Cls::Len };
            f.width = Some(if head.ends_with('2') { 2 } else { 1 });
            f.derived = true;
        } else if kind.starts_with("list") {
            let (head, elem) = kind.split_once(':').ok_or_else(|| format!("list without element {spec:?}"))?;
            f.cls = Cls::List;
            f.elem = Some(elem.into());
            f.count = if head.len() > 4 { Some(parse_int(&head[4..])? as usize) } else { None };
            if let Some(n) = f.count {
                f.width = Some(n * self.elem_width(elem)?);
            }
            f.rust = format!("Vec<{}>", camel(elem));
        } else {
            return Err(format!("unknown field kind {spec:?}"));
        }
        Ok(f)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    S2c,
    C2s,
}

impl Dir {
    fn key(self) -> &'static str {
        match self {
            Dir::S2c => "s2c",
            Dir::C2s => "c2s",
        }
    }
    /// The crate features of the (sending, receiving) side.
    fn features(self) -> (&'static str, &'static str) {
        match self {
            Dir::S2c => ("server", "client"),
            Dir::C2s => ("client", "server"),
        }
    }
}

pub(crate) struct Message {
    pub(crate) op: u8,
    pub(crate) name: String,
    pub(crate) fields: Vec<Field>,
    pub(crate) source: String,
    status: String,
    note: String,
    owner: Option<String>,
    fixture: BTreeMap<String, FixtureValue>,
    struct_name: String,
    direction: Dir,
    ktype: String,
    table: i16,
}

impl Message {
    fn variant(&self) -> &str {
        &self.struct_name
    }
    fn data_fields(&self) -> impl Iterator<Item = &Field> {
        self.fields.iter().filter(|f| !f.derived)
    }
}

fn layout_width(fields: &[Field]) -> Option<usize> {
    let mut total = 1;
    let mut bits = 0;
    for f in fields {
        if f.cls == Cls::Bits {
            bits += f.bits as usize;
            continue;
        }
        total += f.width?;
    }
    Some(total + bits / 8)
}

fn build(ctx: &Ctx, raw: &RawMessage, dir: Dir, spec: &Spec) -> Result<Message, String> {
    let fields = raw.fields.iter().map(|s| ctx.field(s)).collect::<Result<Vec<_>, _>>()?;
    let widths = match dir {
        Dir::S2c => &spec.widths.server,
        Dir::C2s => &spec.widths.client,
    };
    let table = if dir == Dir::C2s && raw.op == spec.widths.client_admin_id {
        spec.widths.client_admin_width
    } else {
        widths.get(usize::from(raw.op)).copied().unwrap_or(0)
    };
    let m = Message {
        op: raw.op,
        name: raw.name.clone(),
        source: raw.source.clone().unwrap_or_default(),
        status: raw.status.clone(),
        note: raw.note.clone(),
        owner: raw.owner.clone(),
        fixture: raw.fixture.clone(),
        struct_name: raw.struct_name.clone().unwrap_or_else(|| camel(&raw.name)),
        direction: dir,
        ktype: format!("m{:02x}_{}", raw.op, raw.name),
        table,
        fields,
    };
    let (op, name) = (m.op, &m.name);
    if !["typed", "partial", "opaque", "size0", "unused"].contains(&m.status.as_str()) {
        return Err(format!("0x{op:02x} {name}: unknown status {}", m.status));
    }
    let mut bits = 0;
    for f in &m.fields {
        if f.cls == Cls::Bits {
            bits += f.bits;
        } else if bits % 8 != 0 {
            return Err(format!("0x{op:02x} {name}: bit run not byte aligned"));
        }
    }
    if bits % 8 != 0 {
        return Err(format!("0x{op:02x} {name}: bit run not byte aligned at the end"));
    }
    for f in &m.fields {
        if let Some(t) = &f.target {
            if !m.fields.iter().any(|g| &g.name == t) {
                return Err(format!("0x{op:02x}: {} targets missing {t}", f.name));
            }
        }
    }
    let lw = layout_width(&m.fields);
    if m.status == "size0" {
        if m.table != 0 {
            return Err(format!("0x{op:02x} {name} marked size0 with width {}", m.table));
        }
    } else if m.table == 0 {
        return Err(format!("0x{op:02x} {name} has 1.14d width 0 but is not marked size0"));
    } else if m.table > 0 && lw != Some(m.table as usize) {
        return Err(format!("0x{op:02x} {name}: layout {lw:?} bytes, 1.14d table {}", m.table));
    } else if m.table < 0 && lw.is_some() {
        return Err(format!("0x{op:02x} {name}: variable in 1.14d but fixed layout"));
    }
    if let Some(o) = &m.owner {
        if owner_types(dir, o).is_none() {
            return Err(format!("0x{op:02x} {name}: unknown owner {o}"));
        }
    }
    Ok(m)
}

fn load(root: &Path) -> Result<(Ctx, Spec, Vec<Message>, Vec<Message>), String> {
    let text = std::fs::read_to_string(root.join(SPEC)).map_err(|e| format!("{SPEC}: {e}"))?;
    let spec: Spec = toml::from_str(&text).map_err(|e| format!("{SPEC}: {e}"))?;
    let ctx = Ctx { elements: spec.elements.clone() };
    let server = spec.s2c.iter().map(|r| build(&ctx, r, Dir::S2c, &spec)).collect::<Result<Vec<_>, _>>()?;
    let client = spec.c2s.iter().map(|r| build(&ctx, r, Dir::C2s, &spec)).collect::<Result<Vec<_>, _>>()?;
    for (msgs, widths, label) in [(&server, &spec.widths.server, "server"), (&client, &spec.widths.client, "client")] {
        let mut ops: Vec<u8> = msgs.iter().map(|m| m.op).collect();
        ops.sort_unstable();
        if ops.windows(2).any(|w| w[0] == w[1]) {
            return Err(format!("duplicate {label} ids"));
        }
        let missing: Vec<String> = widths
            .iter()
            .enumerate()
            .filter(|&(i, &w)| w != 0 && !ops.contains(&(i as u8)))
            .map(|(i, _)| format!("{i:02x}"))
            .collect();
        if !missing.is_empty() {
            return Err(format!("{label} ids without a catalogue entry: {}", missing.join(" ")));
        }
        let mut names: Vec<&str> = msgs.iter().map(|m| m.struct_name.as_str()).collect();
        names.sort_unstable();
        if names.windows(2).any(|w| w[0] == w[1]) {
            return Err(format!("duplicate {label} struct names"));
        }
    }
    Ok((ctx, spec, server, client))
}

// ---------------------------------------------------------------- fixtures (independent packer)

#[derive(Clone, Debug)]
enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    Ints(Vec<u64>),
    List(Vec<BTreeMap<String, Value>>),
}

impl Value {
    fn int(&self) -> i64 {
        match self {
            Value::Int(v) => *v,
            _ => panic!("not an integer"),
        }
    }
    fn len(&self) -> usize {
        match self {
            Value::Bytes(b) => b.len(),
            Value::Ints(v) => v.len(),
            Value::List(v) => v.len(),
            Value::Int(_) => panic!("integer has no length"),
        }
    }
}

fn zero_bytes(o: Option<&FixtureValue>) -> Option<Vec<u8>> {
    match o {
        Some(FixtureValue::Text(t)) if t.starts_with("zero") => Some(vec![0; t[4..].parse().unwrap()]),
        _ => None,
    }
}

fn fixture_value(
    ctx: &Ctx,
    op: u8,
    fixture: &BTreeMap<String, FixtureValue>,
    idx: usize,
    f: &Field,
    seed: usize,
) -> Value {
    let o = fixture.get(&f.name);
    match f.cls {
        Cls::Int | Cls::Bits => {
            if let Some(FixtureValue::Int(v)) = o {
                return Value::Int(*v);
            }
            let nbits = if f.cls == Cls::Bits { f.bits } else { f.width.unwrap() as u32 * 8 };
            if f.cls == Cls::Bits && f.bits == 1 {
                return Value::Int(1);
            }
            let x = (u128::from(op) * 0x9E37_79B1 + (idx as u128 + 1) * 0x85EB_CA77 + seed as u128 * 0xC2B2_AE3D) >> 7;
            let mut v = (x & ((1u128 << nbits) - 1)) as i64;
            v |= 1;
            if f.cls == Cls::Int && f.signed && v >= 1 << (nbits - 1) {
                v -= 1 << nbits;
            }
            Value::Int(v)
        }
        Cls::Bytes => Value::Bytes(zero_bytes(o).unwrap_or_else(|| {
            (0..f.width.unwrap()).map(|k| ((usize::from(op) + idx * 7 + k * 3 + seed) & 0xFF) as u8).collect()
        })),
        Cls::Array => {
            let nbits = int_kind(&f.base).unwrap().0 * 8;
            Value::Ints(
                (0..f.count.unwrap())
                    .map(|k| ((usize::from(op) * 131 + idx * 17 + k * 29 + seed) as u64 & ((1u64 << nbits) - 1)) | 1)
                    .collect(),
            )
        }
        Cls::Strz => Value::Bytes(format!("t{op:02x}{idx}").into_bytes()),
        Cls::Rest | Cls::Sized => Value::Bytes(zero_bytes(o).unwrap_or_else(|| {
            (0..3).map(|k| (((usize::from(op) * 5 + idx + k * 11 + seed) & 0xFF) | 1) as u8).collect()
        })),
        Cls::List => {
            let n = f.count.unwrap_or(match o {
                Some(FixtureValue::Int(v)) => *v as usize,
                _ => 2,
            });
            let elems = ctx.elem_fields(f.elem.as_deref().unwrap()).unwrap();
            let empty = BTreeMap::new();
            Value::List(
                (0..n)
                    .map(|k| {
                        elems
                            .iter()
                            .enumerate()
                            .map(|(i, e)| (e.name.clone(), fixture_value(ctx, op, &empty, i + 10 * (k + 1), e, seed + k)))
                            .collect()
                    })
                    .collect(),
            )
        }
        Cls::Total | Cls::Count | Cls::Len => unreachable!("derived"),
    }
}

fn fixture_values(ctx: &Ctx, m: &Message) -> BTreeMap<String, Value> {
    m.fields
        .iter()
        .enumerate()
        .filter(|(_, f)| !f.derived)
        .map(|(i, f)| (f.name.clone(), fixture_value(ctx, m.op, &m.fixture, i, f, 0)))
        .collect()
}

fn pack_int(out: &mut Vec<u8>, v: i64, width: usize) {
    out.extend_from_slice(&v.to_le_bytes()[..width]);
}

fn pack_fields(ctx: &Ctx, fields: &[Field], values: &BTreeMap<String, Value>, patches: &mut Vec<(usize, usize)>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut acc: u64 = 0;
    let mut nacc = 0u32;
    for f in fields {
        if f.cls == Cls::Bits {
            acc |= ((values[&f.name].int() as u64) & ((1u64 << f.bits) - 1)) << nacc;
            nacc += f.bits;
            while nacc >= 8 {
                out.push(acc as u8);
                acc >>= 8;
                nacc -= 8;
            }
            continue;
        }
        match f.cls {
            Cls::Int => pack_int(&mut out, values[&f.name].int(), f.width.unwrap()),
            Cls::Bytes | Cls::Rest | Cls::Sized => {
                if let Value::Bytes(b) = &values[&f.name] {
                    out.extend_from_slice(b);
                }
            }
            Cls::Array => {
                if let Value::Ints(v) = &values[&f.name] {
                    let w = int_kind(&f.base).unwrap().0;
                    for &x in v {
                        pack_int(&mut out, x as i64, w);
                    }
                }
            }
            Cls::Strz => {
                if let Value::Bytes(b) = &values[&f.name] {
                    out.extend_from_slice(b);
                    out.push(0);
                }
            }
            Cls::Total => {
                patches.push((out.len(), f.width.unwrap()));
                out.extend(std::iter::repeat_n(0, f.width.unwrap()));
            }
            Cls::Count | Cls::Len => {
                pack_int(&mut out, values[f.target.as_deref().unwrap()].len() as i64, f.width.unwrap())
            }
            Cls::List => {
                if let Value::List(v) = &values[&f.name] {
                    let elems = ctx.elem_fields(f.elem.as_deref().unwrap()).unwrap();
                    for e in v {
                        out.extend(pack_fields(ctx, &elems, e, &mut Vec::new()));
                    }
                }
            }
            Cls::Bits => unreachable!(),
        }
    }
    out
}

fn pack(ctx: &Ctx, m: &Message, values: &BTreeMap<String, Value>) -> Vec<u8> {
    let mut patches = Vec::new();
    let body = pack_fields(ctx, &m.fields, values, &mut patches);
    let mut frame = vec![m.op];
    frame.extend(body);
    let len = frame.len() as u64;
    for (pos, width) in patches {
        frame[1 + pos..1 + pos + width].copy_from_slice(&len.to_le_bytes()[..width]);
    }
    frame
}

fn fixture(ctx: &Ctx, m: &Message) -> (BTreeMap<String, Value>, Vec<u8>) {
    let mut values = fixture_values(ctx, m);
    if m.op == 0xAF && m.direction == Dir::S2c {
        // The sizer: a nonzero mode is the frame length minus one.
        let n = values["data"].len() as i64;
        values.insert("mode".into(), Value::Int(1 + 1 + n - 1));
    }
    let frame = pack(ctx, m, &values);
    (values, frame)
}

/// The 1.14d sizer for one complete frame (mirrors the generated Rust sizer, checked against every fixture).
fn frame_len(m: &Message, frame: &[u8]) -> Result<Option<usize>, String> {
    if m.table > 0 {
        return Ok(Some(m.table as usize));
    }
    if m.table == 0 {
        return Ok(None);
    }
    let op = frame[0];
    let u16_at = |i: usize| usize::from(frame[i]) | usize::from(frame[i + 1]) << 8;
    let zero = |from: usize| frame[from..].iter().position(|&b| b == 0).map(|p| p + from).unwrap();
    let n = match (m.direction, op) {
        (Dir::S2c, 0x16 | 0x5B) => u16_at(1),
        (Dir::S2c, 0x26) => zero(zero(10) + 1) + 1,
        (Dir::S2c, 0x3E) => usize::from(frame[1]),
        (Dir::S2c, 0x94) => 3 * (usize::from(frame[1]) + 2),
        (Dir::S2c, 0x9C | 0x9D) => usize::from(frame[2]),
        (Dir::S2c, 0xA6) => u16_at(2),
        (Dir::S2c, 0xA8 | 0xAA) => usize::from(frame[6]),
        (Dir::S2c, 0xAC) => usize::from(frame[12]),
        (Dir::S2c, 0xAE) | (Dir::C2s, 0x66) => {
            let n = u16_at(1);
            (if n > 0x1FD { 0 } else { n }) + 3
        }
        (Dir::S2c, 0xAF) => {
            if frame[1] != 0 {
                usize::from(frame[1]) + 1
            } else {
                2
            }
        }
        (Dir::S2c, 0xB3) | (Dir::C2s, 0x6C) => usize::from(frame[1]) + 7,
        (Dir::C2s, 0x14 | 0x15) => {
            let b = zero(zero(3) + 1);
            b + 1 + usize::from(frame[b + 1]) + 1
        }
        _ => return Err(format!("no sizer for {} 0x{op:02x}", m.direction.key())),
    };
    Ok(Some(n))
}

// ---------------------------------------------------------------- Kaitai schema (documentation)

fn ksy_field(ctx: &Ctx, f: &Field, len_field: Option<&str>, lines: &mut Vec<String>, ind: usize) {
    let p = " ".repeat(ind);
    lines.push(format!("{p}- id: {}", f.name));
    match f.cls {
        Cls::Int => lines.push(format!("{p}  type: {}", f.kind)),
        Cls::Bits => lines.push(format!("{p}  type: b{}", f.bits)),
        Cls::Bytes => lines.push(format!("{p}  size: {}", f.width.unwrap())),
        Cls::Array => {
            lines.push(format!("{p}  type: {}", f.base));
            lines.push(format!("{p}  repeat: expr"));
            lines.push(format!("{p}  repeat-expr: {}", f.count.unwrap()));
        }
        Cls::Strz => lines.push(format!("{p}  terminator: 0")),
        Cls::Rest => lines.push(format!("{p}  size-eos: true")),
        Cls::Total => {
            lines.push(format!("{p}  type: u{}", f.width.unwrap()));
            lines.push(format!("{p}  doc: the frame length"));
        }
        Cls::Count | Cls::Len => {
            lines.push(format!("{p}  type: u{}", f.width.unwrap()));
            let what = if f.cls == Cls::Count { "element count" } else { "byte length" };
            lines.push(format!("{p}  doc: {what} of {}", f.target.as_deref().unwrap()));
        }
        Cls::List => {
            lines.push(format!("{p}  type: e_{}", f.elem.as_deref().unwrap()));
            if let Some(n) = f.count {
                lines.push(format!("{p}  repeat: expr"));
                lines.push(format!("{p}  repeat-expr: {n}"));
            } else if let Some(l) = len_field {
                lines.push(format!("{p}  repeat: expr"));
                lines.push(format!("{p}  repeat-expr: {l}"));
            } else {
                lines.push(format!("{p}  repeat: eos"));
            }
        }
        Cls::Sized => lines.push(format!("{p}  size: {}", len_field.unwrap_or("None"))),
    }
    let _ = ctx;
}

fn len_field_of<'a>(m: &'a Message, name: &str) -> Option<&'a str> {
    // The last count / len field that targets `name` (the source's linking order).
    m.fields
        .iter()
        .filter(|f| matches!(f.cls, Cls::Count | Cls::Len) && f.target.as_deref() == Some(name))
        .map(|f| f.name.as_str())
        .last()
}

fn yaml_text(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn ksy(ctx: &Ctx, msgs: &[Message], ident: &str, doc: &str) -> String {
    let mut lines: Vec<String> = vec![
        "# @generated by `cargo xtask gen` from spec/d2gs/catalogue.toml; do not edit. Documentation only.".into(),
        "meta:".into(),
        format!("  id: {ident}"),
        "  endian: le".into(),
        "  bit-endian: le".into(),
        format!("doc: {}", yaml_text(doc)),
        "seq:".into(),
        "  - id: opcode".into(),
        "    type: u1".into(),
        "  - id: body".into(),
        "    size-eos: true".into(),
        "    type:".into(),
        "      switch-on: opcode".into(),
        "      cases:".into(),
    ];
    for x in msgs {
        lines.push(format!("        0x{:02x}: {}", x.op, x.ktype));
    }
    lines.push("types:".into());
    let mut elems: Vec<String> = Vec::new();
    for x in msgs {
        lines.push(format!("  {}:", x.ktype));
        let mut d = format!("0x{:02X} {} ({}).", x.op, x.name, x.status);
        if !x.source.is_empty() {
            d += " ";
            d += &x.source;
        }
        if !x.note.is_empty() {
            d += " ";
            d += &x.note;
        }
        lines.push(format!("    doc: {}", yaml_text(&d)));
        if !x.fields.is_empty() {
            lines.push("    seq:".into());
            for f in &x.fields {
                ksy_field(ctx, f, len_field_of(x, &f.name), &mut lines, 6);
                if let Some(e) = &f.elem {
                    if !elems.contains(e) {
                        elems.push(e.clone());
                    }
                }
            }
        }
    }
    for e in &elems {
        lines.push(format!("  e_{e}:"));
        lines.push("    seq:".into());
        for f in ctx.elem_fields(e).unwrap() {
            ksy_field(ctx, &f, None, &mut lines, 6);
        }
    }
    lines.join("\n") + "\n"
}

// ---------------------------------------------------------------- Rust codecs

fn rust_doc(s: &str, ind: &str) -> String {
    s.split('\n').map(|line| format!("{ind}/// {line}\n")).collect()
}

fn hex_upper(v: u64) -> String {
    format!("0x{v:X}")
}

fn write_stmt(f: &Field, s: &str) -> String {
    let n = &f.name;
    match f.cls {
        Cls::Int if f.signed => format!("w.int({s}.{n} as i64 as u64, {});", f.width.unwrap()),
        Cls::Int => format!("w.int(u64::from({s}.{n}), {});", f.width.unwrap()),
        Cls::Bits => format!("w.bits(u64::from({s}.{n}), {});", f.bits),
        Cls::Bytes => format!("w.fixed(&{s}.{n}, {});", f.width.unwrap()),
        Cls::Array => {
            let w = int_kind(&f.base).unwrap().0;
            let fill = if f.array_fill != 0 { format!("{:#x}", f.array_fill) } else { "0".into() };
            format!("for i in 0..{} {{ w.int(u64::from({s}.{n}.get(i).copied().unwrap_or({fill})), {w}); }}", f.count.unwrap())
        }
        Cls::Strz => format!("w.strz(&{s}.{n});"),
        Cls::Rest | Cls::Sized => format!("w.bytes(&{s}.{n});"),
        Cls::Total => format!("w.total({});", f.width.unwrap()),
        Cls::Count | Cls::Len => format!("w.int({s}.{}.len() as u64, {});", f.target.as_deref().unwrap(), f.width.unwrap()),
        Cls::List => match f.count {
            Some(c) => format!("for i in 0..{c} {{ {s}.{n}.get(i).cloned().unwrap_or_default().write(w); }}"),
            None => format!("for e in &{s}.{n} {{ e.write(w); }}"),
        },
    }
}

/// The reader statements of one struct: locals `v_<field>` and `n_<field>` (count of a list / length of a field).
fn read_stmts(fields: &[Field]) -> Vec<String> {
    let mut out = Vec::new();
    let counted = |name: &str| {
        fields
            .iter()
            .filter(|f| matches!(f.cls, Cls::Count | Cls::Len) && f.target.as_deref() == Some(name))
            .last()
            .is_some()
    };
    for f in fields {
        let n = &f.name;
        let stmt = match f.cls {
            Cls::Int => {
                let w = f.width.unwrap();
                let unsigned = ["u8", "u16", "", "u32"][w - 1];
                if f.signed {
                    format!("let v_{n} = r.int({w})? as {unsigned} as {};", f.rust)
                } else {
                    format!("let v_{n} = r.int({w})? as {};", f.rust)
                }
            }
            Cls::Bits if f.bits == 1 => format!("let v_{n} = r.bits(1)? != 0;"),
            Cls::Bits => format!("let v_{n} = r.bits({})? as {};", f.bits, f.rust),
            Cls::Bytes => format!("let v_{n} = r.fixed({})?;", f.width.unwrap()),
            Cls::Array => {
                let (w, t, _) = int_kind(&f.base).unwrap();
                format!(
                    "let v_{n} = (0..{}).map(|_| r.int({w}).map(|v| v as {t})).collect::<Result<Vec<_>, _>>()?;",
                    f.count.unwrap()
                )
            }
            Cls::Strz => format!("let v_{n} = r.strz()?;"),
            Cls::Rest => format!("let v_{n} = r.rest();"),
            Cls::Sized => {
                if counted(n) {
                    format!("let v_{n} = r.fixed(n_{n})?;")
                } else {
                    // No length field: the Kaitai schema has no size either; nothing is read.
                    format!("let v_{n}: Vec<u8> = Vec::new();")
                }
            }
            Cls::Total => format!("r.int({})?;", f.width.unwrap()),
            Cls::Count | Cls::Len => {
                format!("let n_{} = r.int({})? as usize;", f.target.as_deref().unwrap(), f.width.unwrap())
            }
            Cls::List => {
                let t = camel(f.elem.as_deref().unwrap());
                match f.count {
                    Some(c) => format!("let v_{n} = (0..{c}).map(|_| {t}::read(r)).collect::<Result<Vec<_>, _>>()?;"),
                    None if counted(n) => {
                        format!("let v_{n} = (0..n_{n}).map(|_| {t}::read(r)).collect::<Result<Vec<_>, _>>()?;")
                    }
                    None => format!(
                        "let mut v_{n} = Vec::new();\n        while !r.eof() {{\n            v_{n}.push({t}::read(r)?);\n        }}"
                    ),
                }
            }
        };
        out.push(stmt);
    }
    out
}

/// The `cfg` of a generated writer: the encoder of the sending side, and the exact re-encode of a receiving decode.
const WRITER_CFG: &str = "    #[cfg(any(feature = \"client\", feature = \"server\"))]";

fn rust_struct(name: &str, fields: &[Field], doc: &str, dir: Dir, lines: &mut Vec<String>) {
    let (_, dec) = dir.features();
    lines.push(rust_doc(doc, "").trim_end_matches('\n').to_string());
    lines.push("#[derive(Clone, Debug, Default, PartialEq, Eq)]".into());
    lines.push("#[cfg_attr(feature = \"serde\", derive(serde::Serialize, serde::Deserialize))]".into());
    let data: Vec<&Field> = fields.iter().filter(|f| !f.derived).collect();
    if data.is_empty() {
        lines.push(format!("pub struct {name} {{}}"));
    } else {
        lines.push(format!("pub struct {name} {{"));
        for f in &data {
            lines.push(format!("    pub {}: {},", f.name, f.rust));
        }
        lines.push("}".into());
    }
    lines.push(format!("impl {name} {{"));
    lines.push(WRITER_CFG.into());
    lines.push("    pub(crate) fn write(&self, w: &mut Writer) {".into());
    if fields.is_empty() {
        lines.push("        let _ = w;".into());
    }
    for f in fields {
        lines.push(format!("        {}", write_stmt(f, "self")));
    }
    lines.push("    }".into());
    lines.push(format!("    #[cfg(any(feature = \"{dec}\", all(feature = \"serde\", any(feature = \"client\", feature = \"server\"))))]"));
    lines.push("    pub(crate) fn read(r: &mut Reader) -> Result<Self, String> {".into());
    if fields.is_empty() {
        lines.push("        let _ = r;".into());
    }
    for s in read_stmts(fields) {
        lines.push(format!("        {s}"));
    }
    let inits: Vec<String> = data.iter().map(|f| format!("{0}: v_{0}", f.name)).collect();
    if inits.is_empty() {
        lines.push("        Ok(Self {})".into());
    } else {
        lines.push(format!("        Ok(Self {{ {} }})", inits.join(", ")));
    }
    lines.push("    }".into());
    lines.push("}".into());
}

fn owner_types(dir: Dir, owner: &str) -> Option<(&'static str, &'static str)> {
    Some(match (dir, owner) {
        (Dir::S2c, "cast") => ("Cast", "CastPacket"),
        (Dir::S2c, "motion") => ("Motion", "ServerMotion"),
        (Dir::C2s, "cast") => ("Cast", "CastCommand"),
        (Dir::C2s, "move") => ("Move", "MoveCommand"),
        _ => return None,
    })
}

fn msg_doc(x: &Message) -> String {
    let width = if x.table < 0 { "variable".to_string() } else { x.table.to_string() };
    let mut d = format!("0x{:02X} `{}` ({}; width {width}).", x.op, x.name, x.status);
    if !x.source.is_empty() {
        d += &format!("\n\nSource: {}.", x.source);
    }
    if !x.note.is_empty() {
        d += "\n\n";
        d += &x.note;
    }
    if let Some(o) = &x.owner {
        d += &format!(
            "\n\nSchema cross-check layout: the typed message is the {o} owner's `{}`.",
            owner_types(x.direction, o).unwrap().1
        );
    }
    d
}

fn rust_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn rust_direction(ctx: &Ctx, msgs: &[Message], dir: Dir, lines: &mut Vec<String>) {
    let m = dir.key();
    let (enc, dec) = dir.features();
    let (enum_name, lenum, who) = match dir {
        Dir::S2c => ("ServerMessage", "ServerOwnerLayout", "server"),
        Dir::C2s => ("ClientMessage", "ClientOwnerLayout", "client"),
    };
    lines.push(format!("pub mod {m} {{"));
    lines.push(format!(
        "    //! {} layouts: one struct per message id (`spec/d2gs/catalogue.toml`).",
        if dir == Dir::S2c { "Server to client" } else { "Client to server" }
    ));
    lines.push(format!("    #[cfg(any(feature = \"{dec}\", all(feature = \"serde\", any(feature = \"client\", feature = \"server\"))))]"));
    lines.push("    use super::Reader;".into());
    lines.push(WRITER_CFG.into());
    lines.push("    use super::Writer;".into());
    let mut elems: Vec<String> = Vec::new();
    for x in msgs {
        for f in &x.fields {
            if let Some(e) = &f.elem {
                if !elems.contains(e) {
                    elems.push(e.clone());
                }
            }
        }
    }
    let mut body = Vec::new();
    for e in &elems {
        rust_struct(&camel(e), &ctx.elem_fields(e).unwrap(), &format!("List element `{e}`."), dir, &mut body);
    }
    for x in msgs {
        rust_struct(&x.struct_name, &x.fields, &msg_doc(x), dir, &mut body);
    }
    for ln in body.join("\n").split('\n') {
        lines.push(if ln.is_empty() { String::new() } else { format!("    {ln}") });
    }
    lines.push("}".into());
    lines.push(String::new());

    let mut owners: Vec<&str> = msgs.iter().filter_map(|x| x.owner.as_deref()).collect();
    owners.sort_unstable();
    owners.dedup();
    let owner_ids = |o: &str, sep: &str| {
        msgs.iter().filter(|x| x.owner.as_deref() == Some(o)).map(|x| format!("0x{:02X}", x.op)).collect::<Vec<_>>().join(sep)
    };
    lines.push(
        rust_doc(
            &format!(
                "Every {} D2GS message of 1.14d, typed. Owner ids wrap the owning lane's codec.",
                if dir == Dir::S2c { "server to client" } else { "client to server" }
            ),
            "",
        )
        .trim_end_matches('\n')
        .into(),
    );
    lines.push("#[derive(Clone, Debug, PartialEq, Eq)]".into());
    lines.push("#[cfg_attr(feature = \"serde\", derive(serde::Serialize, serde::Deserialize))]".into());
    lines.push(format!("pub enum {enum_name} {{"));
    for x in msgs.iter().filter(|x| x.owner.is_none()) {
        lines.push(format!("    /// 0x{:02X} `{}` ({}).", x.op, x.name, x.status));
        lines.push(format!("    {}({m}::{}),", x.variant(), x.struct_name));
    }
    for o in &owners {
        let (v, t) = owner_types(dir, o).unwrap();
        lines.push(format!("    /// Owner codec: {}.", owner_ids(o, " ")));
        lines.push(format!("    {v}({t}),"));
    }
    lines.push("}".into());
    lines.push(String::new());
    lines.push(format!("impl {enum_name} {{"));
    lines.push("    /// The wire id.".into());
    lines.push("    pub fn opcode(&self) -> u8 {".into());
    lines.push("        match self {".into());
    for x in msgs.iter().filter(|x| x.owner.is_none()) {
        lines.push(format!("            Self::{}(_) => 0x{:02X},", x.variant(), x.op));
    }
    for o in &owners {
        let (v, _) = owner_types(dir, o).unwrap();
        lines.push(format!("            Self::{v}(m) => owner_opcode_{m}_{o}(m),"));
    }
    lines.push("        }".into());
    lines.push("    }".into());
    lines.push("    /// The catalogue name of the message id.".into());
    lines.push("    pub fn name(&self) -> &'static str {".into());
    lines.push(format!("        {m}_info(self.opcode()).map_or(\"unknown\", |i| i.name)"));
    lines.push("    }".into());
    lines.push("    /// The exact wire frame.".into());
    lines.push(format!("    #[cfg(feature = \"{enc}\")]"));
    lines.push("    pub fn encode(&self) -> Vec<u8> {".into());
    lines.push("        self.frame()".into());
    lines.push("    }".into());
    lines.push(WRITER_CFG.into());
    lines.push("    pub(crate) fn frame(&self) -> Vec<u8> {".into());
    lines.push("        match self {".into());
    for x in msgs.iter().filter(|x| x.owner.is_none()) {
        lines.push(format!("            Self::{}(m) => Writer::frame(0x{:02X}, |w| m.write(w)),", x.variant(), x.op));
    }
    for o in &owners {
        let (v, _) = owner_types(dir, o).unwrap();
        lines.push(format!("            Self::{v}(m) => m.frame(),"));
    }
    lines.push("        }".into());
    lines.push("    }".into());
    lines.push(
        rust_doc(
            &format!(
                "One exact frame (sized by [`{m}_frame_len`]). The generated reader decodes the layout; the frame must\n\
                 re-encode byte for byte, so no byte stays unread. Owner ids use the owner's parser."
            ),
            "    ",
        )
        .trim_end_matches('\n')
        .into(),
    );
    lines.push(format!("    #[cfg(feature = \"{dec}\")]"));
    lines.push("    pub fn decode(frame: &[u8]) -> Result<Self, DecodeError> {".into());
    lines.push(format!("        let opcode = check_frame(frame, {m}_info, {m}_frame_len)?;"));
    lines.push("        let message = match opcode {".into());
    for o in &owners {
        let (v, _) = owner_types(dir, o).unwrap();
        lines.push(format!(
            "            {} => Self::{v}(owner_decode_{m}_{o}(frame).ok_or(DecodeError::Owner(opcode))?),",
            owner_ids(o, " | ")
        ));
    }
    lines.push("            _ => {".into());
    lines.push("                let r = &mut Reader::new(&frame[1..]);".into());
    lines.push("                let schema = |e: String| DecodeError::Schema(opcode, e);".into());
    lines.push("                match opcode {".into());
    for x in msgs.iter().filter(|x| x.owner.is_none()) {
        lines.push(format!(
            "                    0x{:02X} => Self::{}({m}::{}::read(r).map_err(schema)?),",
            x.op,
            x.variant(),
            x.struct_name
        ));
    }
    lines.push("                    _ => return Err(DecodeError::Schema(opcode, \"no layout\".into())),".into());
    lines.push("                }".into());
    lines.push("            }".into());
    lines.push("        };".into());
    lines.push("        if message.frame() != frame {".into());
    lines.push("            return Err(DecodeError::NotExact(opcode));".into());
    lines.push("        }".into());
    lines.push("        Ok(message)".into());
    lines.push("    }".into());
    lines.push("}".into());
    lines.push(String::new());

    lines.push(
        "/// The schema layout of an owner id (cross-check of the owner codec against the catalogue layout).".into(),
    );
    lines.push("#[derive(Clone, Debug, PartialEq, Eq)]".into());
    lines.push("#[cfg_attr(feature = \"serde\", derive(serde::Serialize, serde::Deserialize))]".into());
    lines.push(format!("pub enum {lenum} {{"));
    for x in msgs.iter().filter(|x| x.owner.is_some()) {
        lines.push(format!("    {}({m}::{}),", x.variant(), x.struct_name));
    }
    lines.push("}".into());
    lines.push(format!("impl {lenum} {{"));
    lines.push(format!("    #[cfg(feature = \"{enc}\")]"));
    lines.push("    pub fn encode(&self) -> Vec<u8> {".into());
    lines.push("        self.frame()".into());
    lines.push("    }".into());
    lines.push(WRITER_CFG.into());
    lines.push("    pub(crate) fn frame(&self) -> Vec<u8> {".into());
    lines.push("        match self {".into());
    for x in msgs.iter().filter(|x| x.owner.is_some()) {
        lines.push(format!("            Self::{}(m) => Writer::frame(0x{:02X}, |w| m.write(w)),", x.variant(), x.op));
    }
    lines.push("        }".into());
    lines.push("    }".into());
    lines.push("    /// The catalogue layout of an owner id's exact frame.".into());
    lines.push(format!("    #[cfg(feature = \"{dec}\")]"));
    lines.push("    pub fn decode(frame: &[u8]) -> Result<Self, DecodeError> {".into());
    lines.push(format!("        let opcode = check_frame(frame, {m}_info, {m}_frame_len)?;"));
    lines.push("        let r = &mut Reader::new(&frame[1..]);".into());
    lines.push("        let schema = |e: String| DecodeError::Schema(opcode, e);".into());
    lines.push("        let layout = match opcode {".into());
    for x in msgs.iter().filter(|x| x.owner.is_some()) {
        lines.push(format!(
            "            0x{:02X} => Self::{}({m}::{}::read(r).map_err(schema)?),",
            x.op,
            x.variant(),
            x.struct_name
        ));
    }
    lines.push("            _ => return Err(DecodeError::Schema(opcode, \"not an owner id\".into())),".into());
    lines.push("        };".into());
    lines.push("        if layout.frame() != frame {".into());
    lines.push("            return Err(DecodeError::NotExact(opcode));".into());
    lines.push("        }".into());
    lines.push("        Ok(layout)".into());
    lines.push("    }".into());
    lines.push("}".into());
    lines.push(String::new());

    lines.push(format!("/// The {who} catalogue: every id with its status and source."));
    lines.push(format!("pub const {}_CATALOGUE: &[MessageInfo] = &[", m.to_uppercase()));
    for x in msgs {
        let owner = match &x.owner {
            Some(o) => format!("Some({})", rust_str(o)),
            None => "None".into(),
        };
        lines.push(format!(
            "    MessageInfo {{ opcode: 0x{:02X}, name: {}, status: Status::{}, owner: {owner}, width: {}, source: {}, note: {} }},",
            x.op,
            rust_str(&x.name),
            camel(&x.status),
            x.table,
            rust_str(&x.source),
            rust_str(&x.note)
        ));
    }
    lines.push("];".into());
    lines.push(String::new());
    lines.push(format!("/// The catalogue entry of a {who} id."));
    lines.push(format!("pub fn {m}_info(opcode: u8) -> Option<&'static MessageInfo> {{"));
    lines.push(format!("    {}_CATALOGUE.iter().find(|i| i.opcode == opcode)", m.to_uppercase()));
    lines.push("}".into());
    lines.push(String::new());

    lines.push("#[cfg(all(feature = \"serde\", any(feature = \"client\", feature = \"server\")))]".into());
    lines.push(format!(
        "pub(crate) fn decode_{m}_payload_to_bin(frame: &[u8], out: &mut Vec<u8>) -> Result<u8, String> {{"
    ));
    lines.push(format!(
        "    let opcode = check_frame(frame, {m}_info, {m}_frame_len).map_err(|e| e.to_string())?;"
    ));
    lines.push("    let r = &mut Reader::new(&frame[1..]);".into());
    lines.push("    let exact = match opcode {".into());
    for x in msgs {
        lines.push(format!("        0x{:02X} => {{", x.op));
        lines.push(format!(
            "            let msg = {m}::{}::read(r).map_err(|e| DecodeError::Schema(opcode, e).to_string())?;",
            x.struct_name
        ));
        lines.push("            let ok = Writer::frame(opcode, |w| msg.write(w)) == frame;".into());
        lines.push("            if ok {".into());
        lines.push("                crate::mod_packets::binary::serialize_into(&msg, out)?;".into());
        lines.push("            }".into());
        lines.push("            ok".into());
        lines.push("        }".into());
    }
    lines.push("        _ => return Err(DecodeError::Schema(opcode, \"no layout\".into()).to_string()),".into());
    lines.push("    };".into());
    lines.push("    if !exact {".into());
    lines.push("        return Err(DecodeError::NotExact(opcode).to_string());".into());
    lines.push("    }".into());
    lines.push("    Ok(opcode)".into());
    lines.push("}".into());
    lines.push(String::new());

    lines.push("#[cfg(all(feature = \"serde\", any(feature = \"client\", feature = \"server\")))]".into());
    lines.push(format!(
        "pub(crate) fn encode_{m}_frame_from_bin(opcode: u8, payload: &[u8]) -> Result<Vec<u8>, String> {{"
    ));
    lines.push("    match opcode {".into());
    for x in msgs {
        lines.push(format!("        0x{:02X} => {{", x.op));
        lines.push(format!(
            "            let msg: {m}::{} = crate::mod_packets::binary::from_bytes(payload)?;",
            x.struct_name
        ));
        lines.push("            Ok(Writer::frame(opcode, |w| msg.write(w)))".into());
        lines.push("        }".into());
    }
    lines.push("        _ => Err(DecodeError::Unknown(opcode).to_string()),".into());
    lines.push("    }".into());
    lines.push("}".into());
    lines.push(String::new());
}

fn rust_array(widths: &[i16]) -> String {
    let rows: Vec<String> = widths
        .chunks(16)
        .map(|c| format!("    {},", c.iter().map(|w| w.to_string()).collect::<Vec<_>>().join(", ")))
        .collect();
    format!("[\n{}\n]", rows.join("\n"))
}

fn rust_module(ctx: &Ctx, spec: &Spec, server: &[Message], client: &[Message]) -> String {
    let head = include_str!("d2gs_head.rs.in")
        .replace("%(NS)", &spec.widths.server.len().to_string())
        .replace("%(SW)", &rust_array(&spec.widths.server))
        .replace("%(NC)", &spec.widths.client.len().to_string())
        .replace("%(CW)", &rust_array(&spec.widths.client));
    let mut lines = vec![head.trim_end_matches('\n').to_string(), String::new()];
    rust_direction(ctx, server, Dir::S2c, &mut lines);
    rust_direction(ctx, client, Dir::C2s, &mut lines);
    lines.join("\n").trim_end_matches('\n').to_string() + "\n"
}

// ---------------------------------------------------------------- tests

fn rust_lit(ctx: &Ctx, f: &Field, v: &Value, module: &str) -> String {
    match (f.cls, v) {
        (Cls::Int, Value::Int(x)) if f.signed => x.to_string(),
        (Cls::Int, Value::Int(x)) => hex_upper(*x as u64),
        (Cls::Bits, Value::Int(x)) if f.bits == 1 => (if *x != 0 { "true" } else { "false" }).into(),
        (Cls::Bits, Value::Int(x)) => hex_upper(*x as u64),
        (Cls::Bytes | Cls::Strz | Cls::Rest | Cls::Sized, Value::Bytes(b)) => {
            format!("vec![{}]", b.iter().map(|x| format!("0x{x:02X}")).collect::<Vec<_>>().join(", "))
        }
        (Cls::Array, Value::Ints(b)) => format!("vec![{}]", b.iter().map(|x| hex_upper(*x)).collect::<Vec<_>>().join(", ")),
        (Cls::List, Value::List(els)) => {
            let elem = f.elem.as_deref().unwrap();
            let efs = ctx.elem_fields(elem).unwrap();
            format!(
                "vec![{}]",
                els.iter()
                    .map(|el| format!(
                        "{module}::{} {{ {} }}",
                        camel(elem),
                        efs.iter().map(|e| format!("{}: {}", e.name, rust_lit(ctx, e, &el[&e.name], module))).collect::<Vec<_>>().join(", ")
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
        _ => panic!("fixture value of {} does not match its kind", f.name),
    }
}

fn hexs(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

fn rust_tests(ctx: &Ctx, server: &[Message], client: &[Message]) -> Result<String, String> {
    let mut out: Vec<String> = [
        "//! @generated by `cargo xtask gen` from `spec/d2gs/catalogue.toml`; do not edit.",
        "//!",
        "//! Wire tests: one fixture per D2GS message id and direction, packed by the generator",
        "//! (independently of the Rust encoder). Each test checks the exact encoding, the generated decode, the",
        "//! 1.14d sizer and, for owner ids, the owner codec against the catalogue layout. One binary, one run.",
        "#![allow(clippy::all)]",
        "",
        "use d2_gs::d2gs_messages::{c2s, s2c, c2s_frame_len, s2c_frame_len, ClientMessage,",
        "    ClientOwnerLayout, DecodeError, FrameLen, ServerMessage, ServerOwnerLayout, C2S_CATALOGUE,",
        "    S2C_CATALOGUE, SERVER_WIDTHS, CLIENT_WIDTHS, Status};",
        "",
        "fn hex(s: &str) -> Vec<u8> {",
        "    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()",
        "}",
        "",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for (msgs, dir) in [(server, Dir::S2c), (client, Dir::C2s)] {
        let d = dir.key();
        let (enum_name, lenum) =
            if dir == Dir::S2c { ("ServerMessage", "ServerOwnerLayout") } else { ("ClientMessage", "ClientOwnerLayout") };
        let sizer = format!("{d}_frame_len");
        for x in msgs {
            let (values, frame) = fixture(ctx, x);
            let plen = frame_len(x, &frame)?;
            if x.status == "size0" {
                assert!(plen.is_none());
            } else if plen != Some(frame.len()) {
                return Err(format!("0x{:02x} {}: sizer {plen:?} for a {}-byte fixture", x.op, x.name, frame.len()));
            } else if x.table > 0 && frame.len() != x.table as usize {
                return Err(format!("0x{:02x}: fixture {} bytes, table {}", x.op, frame.len(), x.table));
            }
            let lit: Vec<String> =
                x.data_fields().map(|f| format!("{}: {}", f.name, rust_lit(ctx, f, &values[&f.name], d))).collect();
            let value = format!("{d}::{} {{ {} }}", x.struct_name, lit.join(", "));
            out.push("#[test]".into());
            out.push(format!("fn {d}_{:02x}_{}() {{", x.op, x.name));
            out.push(format!("    let frame = hex(\"{}\");", hexs(&frame)));
            if x.status == "size0" {
                out.push(format!("    assert_eq!({sizer}(&frame), FrameLen::Unsupported, \"1.14d does not frame it\");"));
            } else {
                out.push(format!("    assert_eq!({sizer}(&frame), FrameLen::Complete(frame.len()));"));
                if x.table < 0 && frame.len() > 1 {
                    out.push(format!(
                        "    assert_ne!({sizer}(&frame[..frame.len() - 1]), FrameLen::Complete(frame.len() - 1));"
                    ));
                }
            }
            if let Some(o) = &x.owner {
                out.push(format!("    let layout = {lenum}::{}({value});", x.variant()));
                out.push("    assert_eq!(layout.encode(), frame, \"schema layout encode\");".into());
                out.push(format!("    assert_eq!({lenum}::decode(&frame).unwrap(), layout, \"layout decode\");"));
                let (v, _) = owner_types(dir, o).unwrap();
                out.push(format!("    let typed = {enum_name}::decode(&frame).unwrap();"));
                out.push(format!("    assert!(matches!(typed, {enum_name}::{v}(_)), \"owner codec\");"));
                out.push("    assert_eq!(typed.encode(), frame, \"owner encode\");".into());
                out.push(format!("    assert_eq!(typed.opcode(), 0x{:02X});", x.op));
            } else {
                out.push(format!("    let typed = {enum_name}::{}({value});", x.variant()));
                out.push("    assert_eq!(typed.encode(), frame, \"encode\");".into());
                out.push(format!("    assert_eq!({enum_name}::decode(&frame).unwrap(), typed, \"decode\");"));
                out.push(format!("    assert_eq!(typed.opcode(), 0x{:02X});", x.op));
            }
            out.push(format!("    assert_eq!(typed.name(), \"{}\");", x.name));
            if frame.len() > 1 {
                out.push(format!("    assert!({enum_name}::decode(&frame[..frame.len() - 1]).is_err(), \"short frame\");"));
            }
            out.push("}".into());
            out.push(String::new());
        }
    }
    let tail_a = [
        "#[test]",
        "fn catalogue_covers_every_1_14d_width() {",
        "    for (op, &w) in SERVER_WIDTHS.iter().enumerate() {",
        "        let entry = S2C_CATALOGUE.iter().find(|i| usize::from(i.opcode) == op);",
        "        assert_eq!(w != 0, entry.map_or(false, |i| i.status != Status::Size0), \"server 0x{op:02x}\");",
        "        if let Some(i) = entry {",
        "            assert_eq!(i.width, w, \"server 0x{op:02x}\");",
        "        }",
        "    }",
        "    for (op, &w) in CLIENT_WIDTHS.iter().enumerate() {",
        "        let entry = C2S_CATALOGUE.iter().find(|i| usize::from(i.opcode) == op);",
        "        assert_eq!(w != 0, entry.map_or(false, |i| i.status != Status::Size0), \"client 0x{op:02x}\");",
        "    }",
    ];
    out.extend(tail_a.iter().map(|s| s.to_string()));
    out.push(format!("    assert_eq!(S2C_CATALOGUE.len(), {});", server.len()));
    out.push(format!("    assert_eq!(C2S_CATALOGUE.len(), {});", client.len()));
    let tail_b = [
        "}",
        "",
        "#[test]",
        "fn fixed_widths_agree_with_the_framing_table() {",
        "    // The framing's generated table (with its checked overrides) and this catalogue's 1.14d table.",
        "    for op in 0..=255u8 {",
        "        if let Some(n) = d2_gs::d2gs::framing_fixed_len(op) {",
        "            assert_eq!(s2c_frame_len(&[op]), FrameLen::Complete(n), \"server 0x{op:02x}\");",
        "        }",
        "    }",
        "}",
        "",
        "#[test]",
        "fn the_session_decoder_frames_every_server_fixture() {",
        "    // d2gs::decode_world_typed (the hand-written decoders, then the catalogue) types each fixture, whole.",
        "    let fixtures: &[(u8, &str)] = &[",
    ];
    out.extend(tail_b.iter().map(|s| s.to_string()));
    for x in server.iter().filter(|x| x.status != "size0") {
        out.push(format!("        (0x{:02X}, \"{}\"),", x.op, hexs(&fixture(ctx, x).1)));
    }
    let tail_c = [
        "    ];",
        "    let mut wrong = Vec::new();",
        "    for &(op, h) in fixtures {",
        "        let frame = hex(h);",
        "        match d2_gs::d2gs::decode_world_typed(&frame) {",
        "            Ok(Some((d2_gs::d2gs::WorldEvent::Other(_), _))) => wrong.push(format!(\"0x{op:02x}: Other\")),",
        "            Ok(Some((_, n))) if n == frame.len() => {}",
        "            other => wrong.push(format!(\"0x{op:02x}: {other:?}\")),",
        "        }",
        "    }",
        "    assert!(wrong.is_empty(), \"{}\", wrong.join(\"\n\"));",
        "}",
        "",
        "#[test]",
        "fn unknown_ids_are_refused() {",
        "    assert_eq!(ServerMessage::decode(&[0x17]), Err(DecodeError::Unknown(0x17)));",
        "    assert_eq!(ClientMessage::decode(&[0x71]), Err(DecodeError::Unknown(0x71)));",
        "    assert_eq!(ServerMessage::decode(&[]), Err(DecodeError::Empty));",
        "}",
    ];
    out.extend(tail_c.iter().map(|s| s.to_string()));
    Ok(out.join("\n").trim_end_matches('\n').to_string() + "\n")
}

// ---------------------------------------------------------------- entry

pub fn generate(root: &Path, out: &mut Outputs) -> Result<(), String> {
    let (ctx, spec, server, client) = load(root)?;
    let sk = ksy(
        &ctx,
        &server,
        "server_messages",
        "Every server to client D2GS message of the classic LoD 1.14d protocol (generated from spec/d2gs/catalogue.toml).",
    );
    let ck = ksy(
        &ctx,
        &client,
        "client_messages",
        "Every client to server D2GS message of the classic LoD 1.14d protocol (generated from spec/d2gs/catalogue.toml).",
    );
    out.write("schemas/d2gs/server_messages.ksy", &sk);
    out.write("schemas/d2gs/client_messages.ksy", &ck);
    out.write(&format!("{CRATE}/src/d2gs_messages.rs"), &rust_module(&ctx, &spec, &server, &client));
    out.write(&format!("{CRATE}/tests/d2gs_messages.rs"), &rust_tests(&ctx, &server, &client)?);
    let mut counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for x in server.iter().chain(&client) {
        *counts.entry((x.direction.key(), x.status.as_str())).or_default() += 1;
    }
    let mut summary = String::new();
    for ((d, s), n) in &counts {
        let _ = write!(summary, "{}{d} {s} {n}", if summary.is_empty() { "" } else { ", " });
    }
    println!("d2gs: server {} ids, client {} ids; {summary}", server.len(), client.len());
    Ok(())
}
