//! The string tables. The later build keeps its strings in JSON files, each entry an object
//! with a numeric `id`, a `Key` and one text per language. A 1.14d host resolves a table
//! cell's string key to a 16-bit string id through three classic string tables: ids below
//! 10000 live in the base table, ids from 10000 in the patch table and ids from 20000 in the
//! expansion table, each at the id less its table's first id. [`fit_strings`] builds those
//! three tables from the JSON files, keeping every entry's id.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::report::{Finding, Refusal, Report};
use crate::rules::Rules;

/// The first string id of the patch table, and of the expansion table.
const PATCH_FIRST: u32 = 10_000;
const EXPANSION_FIRST: u32 = 20_000;
/// A table header: checksum, index count, node count, version, data offset, probe count and
/// file size.
const HEADER: usize = 21;
/// A hash node: used flag, index, hash, key offset, text offset and text length.
const NODE: usize = 17;

/// A placed hash node: index, hash, key offset, text offset and text length.
type Node = (u16, u32, u32, u32, u16);
/// A string file entry: id, key and text.
type Entry = (u32, Vec<u8>, Vec<u8>);

/// The three classic string tables, in the order a host searches them last to first:
/// base, expansion, patch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StringTables {
    pub base: Vec<u8>,
    pub expansion: Vec<u8>,
    pub patch: Vec<u8>,
}

/// Build the three classic string tables from the later build's string files, given as
/// (file name, bytes) in the order of `rules.strings.files`. Each table holds every entry whose
/// id falls in its range, under the text of `rules.strings.language`.
///
/// A key given two ids keeps the lower one for key lookups; an id given to two keys keeps the
/// first. An id past 16 bits has no place in a 1.14d table and is left out. Each is noted. A
/// file `rules.strings.files` names that is missing, or that is not a list of entries, refuses
/// the tables.
pub fn fit_strings(
    files: &[(&str, &[u8])],
    rules: &Rules,
    report: &mut Report,
) -> Result<StringTables, Refusal> {
    let missing: Vec<String> = rules
        .strings
        .files
        .iter()
        .filter(|name| !files.iter().any(|(file, _)| file == *name))
        .map(|name| format!("string file {name}"))
        .collect();
    if !missing.is_empty() {
        return Err(Refusal::MissingKeys(missing));
    }
    let mut by_id: BTreeMap<u32, (Vec<u8>, Vec<u8>)> = BTreeMap::new();
    let mut lowest: BTreeMap<Vec<u8>, u32> = BTreeMap::new();
    let mut malformed = Vec::new();
    for name in rules.strings.files {
        let Some((_, bytes)) = files.iter().find(|(file, _)| file == name) else {
            continue;
        };
        let entries = match entries(bytes, rules.strings.language) {
            Ok(entries) => entries,
            Err(error) => {
                malformed.push(format!("string file {name}: {error}"));
                continue;
            }
        };
        for (id, key, text) in entries {
            if id > u32::from(u16::MAX) {
                report.note(
                    Finding::StringIdWidth,
                    name,
                    show(&key),
                    "",
                    format!("id {id}"),
                );
                continue;
            }
            if let Some((other, _)) = by_id.get(&id) {
                if *other != key {
                    report.note(
                        Finding::SharedStringId,
                        name,
                        show(&key),
                        "",
                        format!("id {id} kept for {}", show(other)),
                    );
                }
                continue;
            }
            match lowest.get(&key) {
                Some(&first) => {
                    report.note(
                        Finding::DuplicateStringKey,
                        name,
                        show(&key),
                        "",
                        format!("ids {} and {}", first.min(id), first.max(id)),
                    );
                    if id < first {
                        lowest.insert(key.clone(), id);
                    }
                }
                None => {
                    lowest.insert(key.clone(), id);
                }
            }
            by_id.insert(id, (key, text));
        }
    }
    if !malformed.is_empty() {
        return Err(Refusal::Layout(malformed));
    }
    let table = |first: u32, end: u32| {
        let entries: Vec<(u16, &[u8], &[u8], bool)> = by_id
            .range(first..end)
            .map(|(&id, (key, text))| {
                (
                    (id - first) as u16,
                    &key[..],
                    &text[..],
                    lowest.get(key) == Some(&id),
                )
            })
            .collect();
        build_table(&entries)
    };
    Ok(StringTables {
        base: table(0, PATCH_FIRST),
        patch: table(PATCH_FIRST, EXPANSION_FIRST),
        expansion: table(EXPANSION_FIRST, u32::from(u16::MAX) + 1),
    })
}

/// A key as the report shows it.
fn show(key: &[u8]) -> String {
    String::from_utf8_lossy(key).into_owned()
}

/// A classic string table holding `entries` (index, key, text, whether key lookups find it),
/// in index order. Indices without an entry point to an empty node.
fn build_table(entries: &[(u16, &[u8], &[u8], bool)]) -> Vec<u8> {
    let count = entries
        .last()
        .map_or(0, |(index, ..)| usize::from(*index) + 1);
    // Half the nodes stay free, so that probes stay short and an empty node exists.
    let nodes = (entries.len() * 2).max(1);
    let data_at = HEADER + count * 2 + nodes * NODE;
    let mut data = vec![0_u8];
    let mut node_of = vec![None; count];
    let mut slots: Vec<Option<Node>> = vec![None; nodes];
    let mut probes = 1;
    let place = |slots: &mut Vec<Option<_>>, start: usize, value| {
        let mut slot = start;
        let mut tries = 1;
        while slots[slot].is_some() {
            slot = (slot + 1) % nodes;
            tries += 1;
        }
        slots[slot] = Some(value);
        (slot, tries)
    };
    // Entries key lookups find are placed first, so a probe meets them before any other entry
    // of the same key.
    let mut ordered: Vec<&(u16, &[u8], &[u8], bool)> = entries.iter().collect();
    ordered.sort_by_key(|(index, _, _, found)| (!found, *index));
    for &&(index, key, text, _) in &ordered {
        let key_at = (data_at + data.len()) as u32;
        data.extend_from_slice(key);
        data.push(0);
        let text_at = (data_at + data.len()) as u32;
        data.extend_from_slice(text);
        data.push(0);
        let hash = hash_key(key, nodes as u32);
        let length = u16::try_from(text.len() + 1).unwrap_or(u16::MAX);
        let (slot, tries) = place(
            &mut slots,
            hash as usize,
            (index, hash, key_at, text_at, length),
        );
        probes = probes.max(tries);
        node_of[usize::from(index)] = Some(slot);
    }
    let empty = slots.iter().position(Option::is_none).unwrap_or(0);
    let size = data_at + data.len();
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&(count as u16).to_le_bytes());
    out.extend_from_slice(&(nodes as u32).to_le_bytes());
    out.push(0);
    out.extend_from_slice(&(data_at as u32).to_le_bytes());
    out.extend_from_slice(&(probes as u32).to_le_bytes());
    out.extend_from_slice(&(size as u32).to_le_bytes());
    for node in &node_of {
        out.extend_from_slice(&(node.unwrap_or(empty) as u16).to_le_bytes());
    }
    for slot in &slots {
        match slot {
            Some((index, hash, key_at, text_at, length)) => {
                out.push(1);
                out.extend_from_slice(&index.to_le_bytes());
                out.extend_from_slice(&hash.to_le_bytes());
                out.extend_from_slice(&key_at.to_le_bytes());
                out.extend_from_slice(&text_at.to_le_bytes());
                out.extend_from_slice(&length.to_le_bytes());
            }
            None => {
                out.push(0);
                out.extend_from_slice(&[0; 2]);
                out.extend_from_slice(&[0; 4]);
                out.extend_from_slice(&(data_at as u32).to_le_bytes());
                out.extend_from_slice(&(data_at as u32).to_le_bytes());
                out.extend_from_slice(&1_u16.to_le_bytes());
            }
        }
    }
    out.extend_from_slice(&data);
    out
}

/// The slot a key hashes to: a running shift-and-add over its signed bytes, folded to 28 bits.
pub(crate) fn hash_key(key: &[u8], nodes: u32) -> u32 {
    let mut hash: u32 = 0;
    for &byte in key {
        hash = (hash << 4).wrapping_add(byte as i8 as i32 as u32);
        let high = hash & 0xF000_0000;
        if high != 0 {
            hash = ((high >> 24) ^ hash) & 0x0FFF_FFFF;
        }
    }
    hash % nodes
}

/// The (id, key, text) of each entry of a string file. Text outside the single-byte range is
/// replaced by `?`.
fn entries(bytes: &[u8], language: &str) -> Result<Vec<Entry>, String> {
    let text = std::str::from_utf8(bytes).map_err(|error| error.to_string())?;
    let mut json = Json {
        text: text.trim_start_matches('\u{feff}'),
        at: 0,
    };
    let Value::List(items) = json.value()? else {
        return Err("not a list".to_owned());
    };
    json.space();
    if json.at != json.text.len() {
        return Err(format!("text after the list at byte {}", json.at));
    }
    let mut out = Vec::with_capacity(items.len());
    for (position, item) in items.into_iter().enumerate() {
        let Value::Object(fields) = item else {
            return Err(format!("entry {position} is not an object"));
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value)
        };
        let (Some(Value::Number(id)), Some(Value::Text(key))) = (field("id"), field("Key")) else {
            return Err(format!("entry {position} lacks an id or a key"));
        };
        let id = u32::try_from(*id)
            .map_err(|_| format!("entry {position}: id {id} is not a string id"))?;
        let text = match field(language) {
            Some(Value::Text(text)) => single_byte(text),
            _ => Vec::new(),
        };
        out.push((id, key.as_bytes().to_vec(), text));
    }
    Ok(out)
}

fn single_byte(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// The JSON values a string file holds.
enum Value {
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
    Text(String),
    Number(i64),
    Other,
}

/// A reader of the JSON subset string files use: lists, objects, text, whole numbers and the
/// literals.
struct Json<'a> {
    text: &'a str,
    at: usize,
}

impl Json<'_> {
    fn space(&mut self) {
        let rest = &self.text[self.at..];
        self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        self.space();
        if self.peek() == Some(byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.error(&format!("expected {:?}", byte as char)))
        }
    }

    fn error(&self, what: &str) -> String {
        let mut message = String::new();
        let _ = write!(message, "{what} at byte {}", self.at);
        message
    }

    fn value(&mut self) -> Result<Value, String> {
        self.space();
        match self.peek() {
            Some(b'[') => {
                self.at += 1;
                let mut items = Vec::new();
                self.space();
                if self.peek() == Some(b']') {
                    self.at += 1;
                    return Ok(Value::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b']') => {
                            self.at += 1;
                            return Ok(Value::List(items));
                        }
                        _ => return Err(self.error("expected ',' or ']'")),
                    }
                }
            }
            Some(b'{') => {
                self.at += 1;
                let mut fields = Vec::new();
                self.space();
                if self.peek() == Some(b'}') {
                    self.at += 1;
                    return Ok(Value::Object(fields));
                }
                loop {
                    self.space();
                    let name = self.text_value()?;
                    self.expect(b':')?;
                    fields.push((name, self.value()?));
                    self.space();
                    match self.peek() {
                        Some(b',') => self.at += 1,
                        Some(b'}') => {
                            self.at += 1;
                            return Ok(Value::Object(fields));
                        }
                        _ => return Err(self.error("expected ',' or '}'")),
                    }
                }
            }
            Some(b'"') => Ok(Value::Text(self.text_value()?)),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.at;
                self.at += 1;
                while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                    self.at += 1;
                }
                if matches!(self.peek(), Some(b'.' | b'e' | b'E')) {
                    return Err(self.error("a number that is not whole"));
                }
                self.text[start..self.at]
                    .parse()
                    .map(Value::Number)
                    .map_err(|_| self.error("a number out of range"))
            }
            _ => {
                for literal in ["true", "false", "null"] {
                    if self.text[self.at..].starts_with(literal) {
                        self.at += literal.len();
                        return Ok(Value::Other);
                    }
                }
                Err(self.error("unexpected input"))
            }
        }
    }

    fn text_value(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(self.error("expected text"));
        }
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let Some(end) = rest.find(['"', '\\']) else {
                return Err(self.error("unterminated text"));
            };
            out.push_str(&rest[..end]);
            self.at += end;
            if self.peek() == Some(b'"') {
                self.at += 1;
                return Ok(out);
            }
            self.at += 1;
            let escape = self
                .peek()
                .ok_or_else(|| self.error("unterminated escape"))?;
            self.at += 1;
            match escape {
                b'"' => out.push('"'),
                b'\\' => out.push('\\'),
                b'/' => out.push('/'),
                b'b' => out.push('\u{8}'),
                b'f' => out.push('\u{c}'),
                b'n' => out.push('\n'),
                b'r' => out.push('\r'),
                b't' => out.push('\t'),
                b'u' => {
                    let high = self.hex4()?;
                    let code = if (0xD800..0xDC00).contains(&high)
                        && self.text[self.at..].starts_with("\\u")
                    {
                        self.at += 2;
                        let low = self.hex4()?;
                        0x10000 + ((high - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF)
                    } else {
                        high
                    };
                    out.push(char::from_u32(code).unwrap_or('?'));
                }
                _ => return Err(self.error("unknown escape")),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .ok_or_else(|| self.error("short escape"))?;
        let value = u32::from_str_radix(digits, 16).map_err(|_| self.error("bad escape"))?;
        self.at += 4;
        Ok(value)
    }
}
