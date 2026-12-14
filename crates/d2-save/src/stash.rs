//! Version 105 shared stash. A file is a concatenation of independently
//! length-prefixed sections. Keep section order, flags and padding intact.
//! Tab edits never rewrite the Chronicle and discoveries never rewrite item records.

mod chronicle;
pub use chronicle::{ChronicleEntry, ChronicleKind};

use std::io::{self, Error, ErrorKind};
use d2_bits::{Reader, Writer};
use d2_items::layout::d2r_item::{D2rItem, Params as ItemParams, StashStack};
use d2_tables::SaveTables;
use crate::layout::d2r_item_lists::Record;
use crate::layout::d2r_stash::{Chronicle, D2rStash, Header, Items, Params};

pub const SHARED_PAGES: usize = 5;
pub const SECTION_COUNT: usize = SHARED_PAGES + 2;
pub const GOLD_LIMIT: u32 = 2_500_000;
pub const MATERIAL_LIMIT: u8 = 99;
const REGULAR: u8 = 0;
const ADVANCED: u8 = 1;
const CHRONICLE: u8 = 2;

fn invalid(message: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::InvalidData, message.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stash {
    pub pages: [Tab; SHARED_PAGES],
    pub materials: Tab,
    chronicle: Vec<u8>,
    order: [u8; SECTION_COUNT],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub gold: u32,
    pub items: Vec<Record>,
    header: Header,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub code: [u8; 4],
    pub x: u8,
    pub y: u8,
    /// Number of material units in this stack. Non-material records count as one.
    pub count: u32,
}

fn header(kind: u8) -> Header {
    Header { kind, reserved: vec![0; 3], extra: vec![0; 36], ..Header::default() }
}

/// Return the exact file slices used by the native transfer. A length in
/// the header includes that header. Never search item bytes for the next magic.
pub fn sections(mut bytes: &[u8]) -> io::Result<[&[u8]; SECTION_COUNT]> {
    let mut files = [&[][..]; SECTION_COUNT];
    let mut counts = [0; 3];
    for file in &mut files {
        let h = Header::read(&mut Reader::new(bytes), &Params {}).map_err(invalid)?;
        let (part, rest) = bytes.split_at_checked(usize::from(h.length))
            .ok_or_else(|| invalid("truncated stash section"))?;
        counts[usize::from(h.kind)] += 1;
        let section = D2rStash::decode(part).map_err(invalid)?;
        if let Some(c) = section.chronicle {
            chronicle::validate(&c, &section.trailing)?;
        } else if let Some(list) = section.items {
            if (h.kind == REGULAR && list.count > 100)
                || usize::from(list.count) > section.trailing.len() / 6
                || (list.count == 0 && !section.trailing.is_empty())
            {
                return Err(invalid("invalid stash item count"));
            }
        }
        *file = part;
        bytes = rest;
    }
    if counts != [SHARED_PAGES, 1, 1] || !bytes.is_empty() {
        return Err(invalid("incomplete or unexpected stash sections"));
    }
    Ok(files)
}

pub fn item_code(item: &D2rItem) -> io::Result<[u8; 4]> {
    if let Some(c) = &item.compact {
        if c.ear.is_some() {
            return Ok(*b"ear ");
        }
        if let Some(coded) = &c.coded {
            return Ok(coded.code.to_le_bytes());
        }
    } else if let Some(b) = &item.complete {
        return Ok(b.code.to_le_bytes());
    }
    Err(invalid("missing stash item code"))
}

pub fn stack_count(item: &D2rItem) -> io::Result<Option<u8>> {
    let stack = item.compact.as_ref().and_then(|b| b.stash_stack.as_ref())
        .or_else(|| item.complete.as_ref().and_then(|b| b.rest.stash_stack.as_ref()));
    match stack {
        Some(StashStack { present: false, size: None }) => Ok(None),
        Some(StashStack { present: true, size: Some(n) }) => Ok(Some(*n)),
        _ => Err(invalid("invalid shared stash stack size")),
    }
}

/// Preserve the distinction between an ordinary eligible item (Some(0))
/// and an item without the optional count field (None). Gameplay applies
/// the material tab limit separately from lossless file decoding.
pub fn set_stack_count(item: &mut D2rItem, count: Option<u8>) -> io::Result<()> {
    let slot = if let Some(c) = &mut item.compact {
        &mut c.stash_stack
    } else {
        &mut item.complete.as_mut().ok_or_else(|| invalid("missing stash item"))?.rest.stash_stack
    };
    *slot = Some(StashStack { present: count.is_some(), size: count });
    Ok(())
}

fn read_record(reader: &mut Reader<'_>, tables: &dyn SaveTables, socket: bool) -> io::Result<Record> {
    let item = D2rItem::read(reader, &ItemParams { version: 105 }, tables).map_err(invalid)?;
    let count = item.complete.as_ref().map_or(0, |b| b.rest.n_socketed);
    if socket && (count != 0 || item.mode != 6) {
        return Err(invalid("invalid or nested socket filler"));
    }
    let code = item_code(&item)?;
    if tables.base(code).is_none() {
        return Err(invalid("unknown item in stash"));
    }
    let mut socketed = Vec::new();
    for _ in 0..count {
        socketed.push(read_record(reader, tables, true)?);
    }
    Ok(Record { item, socketed })
}

impl Tab {
    pub fn withdraw_only(&self) -> bool {
        self.header.withdraw_only != 0
    }

    pub fn season(&self) -> u16 {
        self.header.season
    }

    pub fn projection(&self) -> io::Result<Vec<Entry>> {
        self.items.iter().map(|r| {
            let pos = r.item.stored.as_ref().ok_or_else(|| invalid("missing stash coordinates"))?;
            let count = stack_count(&r.item)?;
            Ok(Entry {
                code: item_code(&r.item)?, x: pos.x, y: pos.y,
                count: u32::from(count.unwrap_or(1).max(1)),
            })
        }).collect()
    }

    fn parse(section: D2rStash, tables: &dyn SaveTables) -> io::Result<Self> {
        let mut h = section.header;
        let gold = std::mem::take(&mut h.gold);
        h.length = 0;
        let mut items = Vec::new();
        let mut reader = Reader::new(&section.trailing);
        let count = section.items.ok_or_else(|| invalid("missing stash list"))?.count;
        for _ in 0..count {
            let record = read_record(&mut reader, tables, false)?;
            let pos = record.item.stored.as_ref().ok_or_else(|| invalid("missing stored position"))?;
            if record.item.mode != 0 || (h.kind == REGULAR && (pos.x >= 10 || pos.y >= 10)) {
                return Err(invalid("invalid stash item position"));
            }
            stack_count(&record.item)?;
            items.push(record);
        }
        if !reader.eof() {
            return Err(invalid("extra bytes after stash items"));
        }
        Ok(Self { gold, items, header: h })
    }

    fn write(&self, out: &mut Vec<u8>, tables: Option<&dyn SaveTables>) -> io::Result<()> {
        let count = u16::try_from(self.items.len()).map_err(invalid)?;
        let mut writer = Writer::default();
        for r in &self.items {
            if r.socketed.iter().any(|child| !child.socketed.is_empty()) {
                return Err(invalid("nested sockets in stash"));
            }
            r.write(&mut writer, tables.ok_or_else(|| invalid("missing stash tables"))?).map_err(invalid)?;
        }
        let trailing = writer.finish();
        let mut header = self.header.clone();
        header.gold = self.gold;
        header.length = u16::try_from(68 + trailing.len()).map_err(invalid)?;
        out.extend(D2rStash { header, items: Some(Items { count }), chronicle: None, trailing }.encode());
        Ok(())
    }
}

impl Stash {
    /// A new non-seasonal stash, with an empty Chronicle and deterministic padding.
    pub fn empty() -> Self {
        let tab = |kind| Tab { header: header(kind), gold: 0, items: Vec::new() };
        let chronicle = D2rStash {
            header: Header { length: 148, ..header(CHRONICLE) },
            items: None,
            chronicle: Some(Chronicle { reserved: vec![0; 8], ..Chronicle::default() }),
            trailing: vec![0; 64],
        }.encode();
        Self {
            pages: std::array::from_fn(|_| tab(REGULAR)), materials: tab(ADVANCED),
            chronicle, order: [REGULAR, REGULAR, REGULAR, REGULAR, REGULAR, ADVANCED, CHRONICLE],
        }
    }

    pub fn empty_bytes() -> Vec<u8> {
        Self::empty().write(None).expect("fixed empty stash has no item records")
    }

    /// The complete Chronicle section, including its header and any writer padding.
    pub fn chronicle(&self) -> &[u8] {
        &self.chronicle
    }

    pub fn parse_native(bytes: &[u8], tables: &dyn SaveTables) -> io::Result<Self> {
        let mut stash = Self::empty();
        let mut pages = stash.pages.iter_mut();
        for (i, part) in sections(bytes)?.into_iter().enumerate() {
            let section = D2rStash::decode(part).map_err(invalid)?;
            stash.order[i] = section.header.kind;
            match section.header.kind {
                REGULAR => *pages.next().ok_or_else(|| invalid("extra stash page"))? = Tab::parse(section, tables)?,
                ADVANCED => stash.materials = Tab::parse(section, tables)?,
                CHRONICLE => stash.chronicle = part.to_vec(),
                _ => return Err(invalid("unknown stash section")),
            }
        }
        Ok(stash)
    }

    fn write(&self, tables: Option<&dyn SaveTables>) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut pages = self.pages.iter();
        for k in self.order {
            match k {
                REGULAR => pages.next().ok_or_else(|| invalid("extra stash page"))?.write(&mut out, tables)?,
                ADVANCED => self.materials.write(&mut out, tables)?,
                CHRONICLE => out.extend_from_slice(&self.chronicle),
                _ => return Err(invalid("unknown stash section")),
            }
        }
        Ok(out)
    }

    pub fn encode_native(&self, tables: &dyn SaveTables) -> io::Result<Vec<u8>> {
        let out = self.write(Some(tables))?;
        if &Self::parse_native(&out, tables)? != self {
            return Err(invalid("stash fields changed during encoding"));
        }
        Ok(out)
    }
}
