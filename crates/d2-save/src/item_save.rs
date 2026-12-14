//! Tabular layout and list boundaries for version-96 saved items.
//!
//! The item sections (the "JM" lists, the corpse block, the "jf" mercenary and "kf" golem sections) are read
//! through the generated layouts of `spec/save/item_lists.toml` ([`crate::layout::item_lists`]); each item
//! record maps to the item model of [`d2_items::item_codec`].

use std::{collections::HashMap, fmt, ops::Range};

use d2_bits::{Error as LayoutError, Reader, Writer};
use d2_items::item_codec::{
    F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, Item, ItemSaveData, ItemSaveLayout, ItemStatEncoding, MODE_STORED,
    item_from_layout, read_item, save_tables, write_item,
};
use d2_tables::{SaveTables, table::Table};

use crate::{
    layout::item_lists::{self as lists, CorpseList, ExpansionTail, ItemList, MercenarySection, Record},
    save_header::{HeaderError, SaveHeader, SavedHireling},
    save_sections::CountedCharacterSections,
};

struct SavedStat {
    name: String,
    bits: u32,
    add: i64,
    param_bits: u32,
}

struct ItemBase {
    layout: ItemSaveLayout,
    types: [String; 2],
    footprint: Option<ItemInventoryFootprint>,
    ordinary_compact: bool,
    unambiguous_primary_type: bool,
    component: Option<u8>,
}

struct ItemType {
    equivalents: Vec<String>,
    complete: bool,
    duplicate_code: bool,
    head_only: bool,
    beltable: bool,
}

/// The exact positive inventory dimensions declared by an item base row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemInventoryFootprint {
    pub width: u8,
    pub height: u8,
}

/// Fields for saved item layouts and optional inventory metadata from installed TXT tables.
pub struct ItemSaveTables {
    stats: HashMap<u32, SavedStat>,
    stat_ids: HashMap<String, u32>,
    types: HashMap<String, ItemType>,
    items: HashMap<String, ItemBase>,
}

impl ItemSaveTables {
    pub fn from_tables(
        stat_cost: &Table,
        item_types: &Table,
        weapons: &Table,
        armor: &Table,
        misc: &Table,
    ) -> Result<Self, String> {
        let mut stats = HashMap::new();
        let mut stat_ids = HashMap::new();
        if ["ID", "Stat", "Save Bits"]
            .iter()
            .any(|column| stat_cost.col(column).is_none())
        {
            return Err(format!("{} is missing item save columns", stat_cost.name));
        }
        for row in &stat_cost.rows {
            let Ok(id) = stat_cost.get(row, "ID").trim().parse::<u32>() else {
                continue;
            };
            let name = stat_cost.get(row, "Stat").to_owned();
            let bits = save_width(stat_cost, row, "Save Bits")?;
            let param_bits = save_width(stat_cost, row, "Save Param Bits")?;
            stat_ids.insert(name.to_ascii_lowercase(), id);
            stats.insert(
                id,
                SavedStat {
                    name,
                    bits,
                    add: stat_cost.int(row, "Save Add"),
                    param_bits,
                },
            );
        }

        if item_types.col("Code").is_none() {
            return Err(format!("{} is missing Code", item_types.name));
        }
        let equivalence_columns = ["Equiv1", "Equiv2"].map(|column| item_types.col(column));
        let mut types = HashMap::new();
        for row in &item_types.rows {
            let code = item_types.get(row, "Code");
            if !code.is_empty() {
                let cells =
                    equivalence_columns.map(|column| column.and_then(|index| row.get(index)));
                let complete = cells.iter().all(Option::is_some);
                let equivalents = cells
                    .into_iter()
                    .flatten()
                    .filter(|code| !code.is_empty())
                    .cloned()
                    .collect();
                let [body_loc, alternate_body_loc] = ["BodyLoc1", "BodyLoc2"]
                    .map(|column| item_types.col(column).and_then(|index| row.get(index)));
                let duplicate_code = types.contains_key(code);
                let head_only = !duplicate_code
                    && item_base_number(item_types, row, "Body") == Some(1)
                    && body_loc.is_some_and(|cell| cell == "head")
                    && alternate_body_loc.is_some_and(String::is_empty);
                let beltable = item_base_number(item_types, row, "Beltable").is_some_and(|v| v != 0);
                types.insert(
                    code.to_owned(),
                    ItemType {
                        equivalents,
                        complete,
                        duplicate_code,
                        head_only,
                        beltable,
                    },
                );
            }
        }

        let mut items = HashMap::new();
        for table in [weapons, armor, misc] {
            if table.col("code").is_none() || table.col("type").is_none() {
                return Err(format!("{} is missing the item code or type", table.name));
            }
            for row in table.records() {
                let code = table.get(row, "code");
                if !code.is_empty() {
                    let layout = ItemSaveLayout {
                        stackable: table.int(row, "stackable") != 0,
                        quest: table.int(row, "quest") != 0,
                        quest_diff_check: table.int(row, "questdiffcheck") != 0,
                    };
                    let types = ["type", "type2"].map(|column| table.get(row, column).to_owned());
                    let [width, height] = ["invwidth", "invheight"].map(|column| {
                        table
                            .get(row, column)
                            .trim()
                            .parse::<u8>()
                            .ok()
                            .filter(|&value| value != 0)
                    });
                    let footprint = width
                        .zip(height)
                        .map(|(width, height)| ItemInventoryFootprint { width, height });
                    let compact_fields = ["compactsave", "stackable", "quest", "questdiffcheck"]
                        .map(|column| item_base_number(table, row, column));
                    let ordinary_compact = matches!(
                        compact_fields,
                        [Some(compact), Some(0), Some(0), Some(0)] if compact != 0
                    );
                    let unambiguous_primary_type = !items.contains_key(code)
                        && table
                            .col("type2")
                            .and_then(|index| row.get(index))
                            .is_some_and(String::is_empty);
                    items.insert(
                        code.to_owned(),
                        ItemBase {
                            layout,
                            types,
                            footprint,
                            ordinary_compact,
                            unambiguous_primary_type,
                            component: item_base_number(table, row, "component")
                                .and_then(|component| u8::try_from(component).ok()),
                        },
                    );
                }
            }
        }
        Ok(Self {
            stats,
            stat_ids,
            types,
            items,
        })
    }

    /// Return the base's declared footprint for a raw, space-padded saved item code.
    /// Missing, malformed, or nonpositive dimensions leave the footprint unknown.
    pub fn inventory_footprint(&self, code: [u8; 4]) -> Option<ItemInventoryFootprint> {
        self.items.get(inventory_base_code(&code)?)?.footprint
    }

    /// Return the declared legacy component byte for a raw, space-padded item code.
    /// A blank cell uses the legacy zero default. An omitted or malformed cell is unknown.
    pub fn item_component(&self, code: [u8; 4]) -> Option<u8> {
        self.items.get(inventory_base_code(&code)?)?.component
    }

    /// Return the component of a standalone compact base explicitly typed for the head slot.
    /// The base and its type links must be unambiguous. There is no secondary type or alternate slot.
    pub fn compact_head_component(&self, code: [u8; 4]) -> Option<u8> {
        let base = self.compact_pickup_base(code, true)?;
        base.footprint?;
        let primary = self.types.get(&base.types[0])?;
        if base.unambiguous_primary_type && primary.head_only {
            base.component
        } else {
            None
        }
    }

    /// Return the component of a standalone compact base the belt accepts: the primary
    /// item type is Beltable and the base is 1x1, as the game's belt placement requires.
    /// The primary type code must be unambiguous.
    pub fn compact_belt_component(&self, code: [u8; 4]) -> Option<u8> {
        let base = self.compact_pickup_base(code, true)?;
        let primary = self.types.get(&base.types[0])?;
        let single = Some(ItemInventoryFootprint {
            width: 1,
            height: 1,
        });
        if primary.beltable && !primary.duplicate_code && base.footprint == single {
            base.component
        } else {
            None
        }
    }

    /// Return the footprint only for an ordinary standalone compact pickup base.
    /// Blank flag cells use the legacy zero default; the row must contain those cells.
    pub fn compact_pickup_footprint(&self, code: [u8; 4]) -> Option<ItemInventoryFootprint> {
        self.compact_pickup_base(code, false)?.footprint
    }

    fn compact_pickup_base(&self, code: [u8; 4], require_unique_types: bool) -> Option<&ItemBase> {
        let code = inventory_base_code(&code)?;
        let base = self.items.get(code)?;
        if !base.ordinary_compact || code == "ear" || base.types[0].is_empty() {
            return None;
        }
        for kind in base.types.iter().filter(|kind| !kind.is_empty()) {
            let gold_match = find_type(kind, "gold", |code| {
                self.types
                    .get(code)
                    .filter(|row| !require_unique_types || !row.duplicate_code)
                    .map(|row| (row.equivalents.as_slice(), row.complete))
            });
            if gold_match != TypeMatch::Absent {
                return None;
            }
        }
        Some(base)
    }
}

fn item_base_number(table: &Table, row: &[String], column: &str) -> Option<i64> {
    let value = row.get(table.col(column)?)?;
    if value.is_empty() {
        Some(0)
    } else {
        value.trim().parse().ok()
    }
}

fn inventory_base_code(bytes: &[u8; 4]) -> Option<&str> {
    let code = std::str::from_utf8(bytes).ok()?.trim_end_matches(' ');
    (!code.is_empty()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' '))
    .then_some(code)
}

fn save_width(table: &Table, row: &[String], column: &str) -> Result<u32, String> {
    let width = table.int(row, column);
    if !(0..=i64::from(u32::BITS)).contains(&width) {
        return Err(format!("{}: invalid {column} width {width}", table.name));
    }
    Ok(width as u32)
}

impl ItemSaveData for ItemSaveTables {
    fn stat_encoding(&self, id: u32) -> Option<ItemStatEncoding<'_>> {
        let stat = self.stats.get(&id)?;
        Some(ItemStatEncoding {
            name: &stat.name,
            save_bits: stat.bits,
            save_add: stat.add,
            save_param_bits: stat.param_bits,
        })
    }

    fn stat_id(&self, name: &str) -> Option<u32> {
        self.stat_ids.get(&name.to_ascii_lowercase()).copied()
    }

    fn item_layout(&self, code: &str) -> Option<ItemSaveLayout> {
        self.items.get(code).map(|item| item.layout)
    }

    fn item_is(&self, code: &str, target: &str) -> bool {
        let Some(item) = self.items.get(code) else {
            return false;
        };
        item.types
            .iter()
            .filter(|kind| !kind.is_empty())
            .any(|kind| {
                type_is(kind, target, |code| {
                    self.types.get(code).map(|row| row.equivalents.as_slice())
                })
            })
    }
}

/// Search both equivalent-type links using the same bounded traversal as the CLI.
pub fn type_is<'a>(
    kind: &'a str,
    target: &str,
    equivalents: impl Fn(&str) -> Option<&'a [String]>,
) -> bool {
    find_type(kind, target, |code| {
        equivalents(code).map(|next| (next, true))
    }) == TypeMatch::Found
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TypeMatch {
    Found,
    Absent,
    Incomplete,
}

fn find_type<'a>(
    kind: &'a str,
    target: &str,
    equivalents: impl Fn(&str) -> Option<(&'a [String], bool)>,
) -> TypeMatch {
    let mut stack = vec![kind];
    let mut seen = 0;
    let mut result = TypeMatch::Absent;
    while let Some(code) = stack.pop() {
        if code == target {
            return TypeMatch::Found;
        }
        seen += 1;
        if seen > 64 {
            return TypeMatch::Incomplete;
        }
        if let Some((next, complete)) = equivalents(code) {
            stack.extend(next.iter().map(String::as_str));
            if complete {
                continue;
            }
        }
        result = TypeMatch::Incomplete;
    }
    result
}

#[derive(Clone, Debug, PartialEq)]
pub struct Corpse {
    /// The corpse's first 12 bytes: three little-endian words (unknown, x, y).
    pub head: [u8; 12],
    pub items: Vec<Item>,
}

/// Read one item list ("JM", the root count, the records) at `pos` and move `pos` past it.
pub fn read_item_list(
    bytes: &[u8],
    pos: &mut usize,
    tables: &impl ItemSaveData,
) -> Result<Vec<Item>, String> {
    let t = save_tables(tables);
    let (list, end) = read_at(bytes, *pos, |r| ItemList::read(r, &LIST_PARAMS, &t))?;
    let items = item_trees(&list, *pos, tables, &t)?;
    *pos = end;
    Ok(items)
}

/// Read the corpse block (any number of corpses) at `pos` and move `pos` past it.
pub fn read_corpse_list(
    bytes: &[u8],
    pos: &mut usize,
    tables: &impl ItemSaveData,
) -> Result<Vec<Corpse>, String> {
    let t = save_tables(tables);
    let (list, end) = read_at(bytes, *pos, |r| CorpseList::read(r, &LIST_PARAMS, &t, ANY_CORPSES))?;
    let mut corpses = Vec::with_capacity(list.corpses.len());
    for (corpse, items_at) in corpse_item_lists(&list, *pos, &t)? {
        let mut head = [0; 12];
        for (word, value) in head.chunks_exact_mut(4).zip([corpse.unknown, corpse.x, corpse.y]) {
            word.copy_from_slice(&value.to_le_bytes());
        }
        corpses.push(Corpse { head, items: item_trees(&corpse.items, items_at, tables, &t)? });
    }
    *pos = end;
    Ok(corpses)
}

/// The parameters of the item sections of a save: whether its header holds a hireling identity and whether it
/// is an expansion character (status 0x20). The checksum is not checked.
pub fn item_section_params(bytes: &[u8]) -> Result<lists::Params, String> {
    let status = draft_status(bytes)?;
    let mercenary = SavedHireling::read(bytes)
        .map_err(|_| "short mercenary identity in save header")?
        .is_some();
    Ok(lists::Params { mercenary, expansion: status & 0x20 != 0 })
}

/// Read every item section of a save, from the player list at `pos` to the end of the file, through the generated
/// root layout ([`lists::ItemLists`]; the bytes after the sections go to `trailing`). `encode` gives the same
/// bytes back. The items are not mapped to the item model.
pub fn read_item_sections(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<lists::ItemLists, String> {
    let p = item_section_params(bytes)?;
    let t = save_tables(tables);
    let (mut sections, end) = read_at(bytes, pos, |r| lists::ItemLists::read(r, &p, &t))?;
    sections.trailing = bytes[end..].to_vec();
    Ok(sections)
}

/// One item record as read, with the socketed records that follow it.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemRecordTree {
    /// The item model of this record (its checks included), with an empty `socketed`.
    pub item: Item,
    /// The record's bytes in the input, from its "JM" marker to its last byte.
    pub bytes: Range<usize>,
    /// The socketed records, in their order.
    pub socketed: Vec<ItemRecordTree>,
}

impl ItemRecordTree {
    /// The bytes of this record and of all its socketed records.
    pub fn span(&self) -> Range<usize> {
        self.bytes.start..self.socketed.last().map_or(self.bytes.end, |last| last.span().end)
    }

    /// This record and its socketed records in their on-disk order.
    pub fn records(&self) -> Vec<&ItemRecordTree> {
        let mut out = vec![self];
        for child in &self.socketed {
            out.extend(child.records());
        }
        out
    }

    /// The item with its socketed items nested in `Item::socketed`, as [`read_item_list`] returns it.
    pub fn tree(&self) -> Item {
        let mut item = self.item.clone();
        item.socketed = self.socketed.iter().map(Self::tree).collect();
        item
    }
}

/// An item list as read: its bytes (marker and root count included) and its root records.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemListRecords {
    pub bytes: Range<usize>,
    pub roots: Vec<ItemRecordTree>,
}

/// One corpse as read: its three words and its item list.
#[derive(Clone, Debug, PartialEq)]
pub struct CorpseRecords {
    pub unknown: u32,
    pub x: u32,
    pub y: u32,
    pub items: ItemListRecords,
}

/// The item sections of a save as read: the generated tree ([`lists::ItemLists`], which `encode` writes back
/// byte-exact) and the item model and byte range of every record.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemSectionRecords {
    pub layout: lists::ItemLists,
    pub player: ItemListRecords,
    /// The bytes of the corpse block (marker, count and corpses).
    pub corpse_block: Range<usize>,
    pub corpses: Vec<CorpseRecords>,
    /// The mercenary's item list, when the mercenary section holds one.
    pub mercenary: Option<ItemListRecords>,
    /// The iron golem's item, when the golem section holds one.
    pub golem: Option<ItemRecordTree>,
    /// The first byte after the sections, where `layout.trailing` starts.
    pub end: usize,
}

/// Read every item section of a save from the player list at `pos` with the given parameters (see
/// [`item_section_params`] for the ones the header holds), and map each record to the item model with its byte
/// range. Any number of corpses is read.
pub fn read_item_section_records(
    bytes: &[u8],
    pos: usize,
    params: &lists::Params,
    tables: &impl ItemSaveData,
) -> Result<ItemSectionRecords, String> {
    let t = save_tables(tables);
    let (mut layout, end) = read_at(bytes, pos, |r| lists::ItemLists::read(r, params, &t))?;
    layout.trailing = bytes[end..].to_vec();
    let player = list_records(&layout.player, pos, tables, &t)?;
    let corpse_start = player.bytes.end;
    let corpse_end = corpse_start + written(|w| layout.corpses.write(w, &t))?;
    let mut corpses = Vec::with_capacity(layout.corpses.corpses.len());
    for (corpse, items_at) in corpse_item_lists(&layout.corpses, corpse_start, &t)? {
        corpses.push(CorpseRecords {
            unknown: corpse.unknown,
            x: corpse.x,
            y: corpse.y,
            items: list_records(&corpse.items, items_at, tables, &t)?,
        });
    }
    let (mut mercenary, mut golem, mut at) = (None, None, corpse_end);
    if let Some(tail) = &layout.tail {
        if let Some(section) = &tail.mercenary {
            let len = written(|w| section.write(w, &t))?;
            if let Some(items) = &section.items {
                let items_len = written(|w| items.write(w, &t))?;
                mercenary = Some(list_records(items, at + len - items_len, tables, &t)?);
            }
            at += len;
        }
        if let Some(section) = &tail.golem {
            let len = written(|w| section.write(w, &t))?;
            if let Some(record) = &section.item {
                let record_len = written(|w| record.write(w, &t))?;
                golem = Some(record_tree(record, at + len - record_len, tables, &t)?.0);
            }
            at += len;
        }
    }
    if at != end {
        return Err(format!("the item sections end at byte {end}, their records at byte {at}"));
    }
    Ok(ItemSectionRecords { layout, player, corpse_block: corpse_start..corpse_end, corpses, mercenary, golem, end })
}

/// Read one item list ("JM", the root count, the records) at `pos` and map each record to the item model with its
/// byte range.
pub fn read_item_list_records(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<ItemListRecords, String> {
    let t = save_tables(tables);
    let (list, end) = read_at(bytes, pos, |r| ItemList::read(r, &LIST_PARAMS, &t))?;
    let records = list_records(&list, pos, tables, &t)?;
    debug_assert_eq!(records.bytes.end, end);
    Ok(records)
}

/// The records of a list read at `start`.
fn list_records(
    list: &ItemList,
    start: usize,
    gd: &impl ItemSaveData,
    t: &dyn SaveTables,
) -> Result<ItemListRecords, String> {
    let mut at = start + list_head_len(list, t)?;
    let mut roots = Vec::with_capacity(list.items.len());
    for record in &list.items {
        let (root, end) = record_tree(record, at, gd, t)?;
        roots.push(root);
        at = end;
    }
    Ok(ItemListRecords { bytes: start..at, roots })
}

/// One record read at `start` with its socketed records, and the offset after them.
fn record_tree(
    record: &Record,
    start: usize,
    gd: &impl ItemSaveData,
    t: &dyn SaveTables,
) -> Result<(ItemRecordTree, usize), String> {
    let item = record_item(record, start, gd)?;
    let end = start + record_len(record, t)?;
    let mut at = end;
    let mut socketed = Vec::with_capacity(record.socketed.len());
    for child in &record.socketed {
        let (child, child_end) = record_tree(child, at, gd, t)?;
        socketed.push(child);
        at = child_end;
    }
    Ok((ItemRecordTree { item, bytes: start..end, socketed }, at))
}

/// The parameters of the item-list layouts; the section readers here do not read them.
const LIST_PARAMS: lists::Params = lists::Params { mercenary: false, expansion: false };
/// The corpse count limits: the format's (16 bits) and admission's (zero or one corpse).
const ANY_CORPSES: i64 = u16::MAX as i64;
const ADMITTED_CORPSES: i64 = 1;

/// Read one generated layout from `bytes[pos..]`: the value and the offset after it. A failure names the byte at
/// which reading stopped.
fn read_at<T>(
    bytes: &[u8],
    pos: usize,
    read: impl FnOnce(&mut Reader) -> Result<T, LayoutError>,
) -> Result<(T, usize), String> {
    let data = bytes
        .get(pos..)
        .ok_or_else(|| format!("section starts past EOF at byte {pos}"))?;
    let mut r = Reader::new(data);
    match read(&mut r) {
        Ok(value) => Ok((value, pos + r.pos())),
        Err(error) => Err(format!("{} at byte {}", error.msg, pos + r.pos())),
    }
}

/// The byte length of what `write` writes through the generated writers.
fn written(write: impl FnOnce(&mut Writer) -> Result<(), LayoutError>) -> Result<usize, String> {
    let mut w = Writer::default();
    write(&mut w).map_err(|error| error.msg)?;
    Ok(w.finish().len())
}

/// The bytes before the first record of a list: its marker and root count.
fn list_head_len(list: &ItemList, t: &dyn SaveTables) -> Result<usize, String> {
    written(|w| ItemList { count: list.count, items: Vec::new() }.write(w, t))
}

/// The byte length of one record without its socketed records.
fn record_len(record: &Record, t: &dyn SaveTables) -> Result<usize, String> {
    written(|w| Record { item: record.item.clone(), socketed: Vec::new() }.write(w, t))
}

/// Each corpse of a corpse block read at `start`, with the offset of its item list.
fn corpse_item_lists<'a>(
    list: &'a CorpseList,
    start: usize,
    t: &dyn SaveTables,
) -> Result<Vec<(&'a lists::Corpse, usize)>, String> {
    let mut at = start + written(|w| CorpseList { count: list.count, corpses: Vec::new() }.write(w, t))?;
    let mut out = Vec::with_capacity(list.corpses.len());
    for corpse in &list.corpses {
        let len = written(|w| corpse.write(w, t))?;
        out.push((corpse, at + len - written(|w| corpse.items.write(w, t))?));
        at += len;
    }
    Ok(out)
}

/// The items of a list read at `start`, each with its socketed items.
fn item_trees(
    list: &ItemList,
    start: usize,
    gd: &impl ItemSaveData,
    t: &dyn SaveTables,
) -> Result<Vec<Item>, String> {
    fn tree(record: &Record, start: usize, gd: &impl ItemSaveData, t: &dyn SaveTables) -> Result<(Item, usize), String> {
        let mut item = record_item(record, start, gd)?;
        let mut at = start + record_len(record, t)?;
        for child in &record.socketed {
            let (child, end) = tree(child, at, gd, t)?;
            item.socketed.push(child);
            at = end;
        }
        Ok((item, at))
    }
    let mut at = start + list_head_len(list, t)?;
    let mut items = Vec::with_capacity(list.items.len());
    for record in &list.items {
        let (item, end) = tree(record, at, gd, t)?;
        items.push(item);
        at = end;
    }
    Ok(items)
}

/// Visit the records of a list read at `start` in their on-disk order: each item without its socketed items, its
/// byte range (marker included) and its number of socketed records.
fn visit_records(
    list: &ItemList,
    start: usize,
    gd: &impl ItemSaveData,
    t: &dyn SaveTables,
    visit: &mut impl FnMut(Item, Range<usize>, usize),
) -> Result<(), String> {
    let mut at = start + list_head_len(list, t)?;
    for record in &list.items {
        at = visit_record(record, at, gd, t, visit)?;
    }
    Ok(())
}

fn visit_record(
    record: &Record,
    start: usize,
    gd: &impl ItemSaveData,
    t: &dyn SaveTables,
    visit: &mut impl FnMut(Item, Range<usize>, usize),
) -> Result<usize, String> {
    let item = record_item(record, start, gd)?;
    let mut at = start + record_len(record, t)?;
    visit(item, start..at, record.socketed.len());
    for child in &record.socketed {
        at = visit_record(child, at, gd, t, visit)?;
    }
    Ok(at)
}

/// The item model of one record (its checks included), without its socketed items.
fn record_item(record: &Record, start: usize, gd: &impl ItemSaveData) -> Result<Item, String> {
    item_from_layout(&record.item, gd).map_err(|error| format!("item at byte {start}: {error}"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum ItemSectionError {
    Inventory(String),
    Corpse(String),
    Mercenary(String),
    Golem(String),
}

impl fmt::Display for ItemSectionError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Inventory(reason) => write!(output, "saved inventory: {reason}"),
            Self::Corpse(reason) => write!(output, "saved corpse section: {reason}"),
            Self::Mercenary(reason) => write!(output, "saved mercenary section: {reason}"),
            Self::Golem(reason) => write!(output, "saved golem section: {reason}"),
        }
    }
}

impl std::error::Error for ItemSectionError {}

/// One typed player item record. Socketed items are represented by parent indices.
#[derive(Debug, PartialEq)]
pub struct SavedItemRecord {
    /// The decoded record with an empty Item::socketed vector.
    pub item: Item,
    /// Zero-based index of the socket parent in the player records, or None for a root.
    pub parent: Option<usize>,
    /// Absolute range of this record's original bytes, including its marker and padding.
    pub bytes: Range<usize>,
}

/// Retained player items and the exact extents of the validated required sections.
/// Every range indexes the same input save bytes.
#[derive(Debug, PartialEq)]
pub struct SavedPlayerItems {
    /// Player records in on-disk order, with each parent before its socketed items.
    pub records: Vec<SavedItemRecord>,
    /// Absolute range of the player list, including its marker and root count.
    pub inventory: Range<usize>,
    /// The required corpse block; its end is the start of the remaining save data.
    pub corpse: Range<usize>,
}

/// Check the required player item list and the zero-or-one corpse block for admission.
/// Return the first byte of the sections that follow the corpse block.
pub fn validate_inventory_and_corpse(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<usize, ItemSectionError> {
    read_inventory_then_corpse(bytes, pos, tables, |_, _, _| {}).map(|sections| sections.corpse.end)
}

/// Validate the same required sections as admission and retain the decoded player
/// records in one pass. Expansion tail validation remains a separate step.
pub fn read_validated_player_items(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<SavedPlayerItems, ItemSectionError> {
    read_player_items(bytes, pos, tables).map(|(saved, _)| saved)
}

/// [`read_validated_player_items`] and the player list as read.
fn read_player_items(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<(SavedPlayerItems, ItemList), ItemSectionError> {
    let mut records = Vec::new();
    let mut parents: Vec<(usize, usize)> = Vec::new();
    let sections = read_inventory_then_corpse(bytes, pos, tables, |item, bytes, children| {
        // Starting the last child exhausts its parent. Any next records
        // in that branch will be tracked under the child itself.
        let parent = parents.last_mut().map(|(index, remaining)| {
            *remaining -= 1;
            *index
        });
        if parents.last().is_some_and(|&(_, remaining)| remaining == 0) {
            parents.pop();
        }

        if children != 0 {
            parents.push((records.len(), children));
        }
        records.push(SavedItemRecord { item, parent, bytes });
    })?;
    let saved = SavedPlayerItems {
        records,
        inventory: sections.inventory,
        corpse: sections.corpse,
    };
    Ok((saved, sections.player))
}

/// The player list and the corpse block, read and checked.
struct RequiredSections {
    player: ItemList,
    inventory: Range<usize>,
    corpse: Range<usize>,
}

/// Read the player list and the admitted corpse block (zero or one corpse) at `pos` and check every item;
/// `visit` sees each player record (see [`visit_records`]).
fn read_inventory_then_corpse(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
    mut visit: impl FnMut(Item, Range<usize>, usize),
) -> Result<RequiredSections, ItemSectionError> {
    let t = save_tables(tables);
    let (player, corpse_start) = read_at(bytes, pos, |r| ItemList::read(r, &LIST_PARAMS, &t))
        .and_then(|(player, end)| visit_records(&player, pos, tables, &t, &mut visit).map(|()| (player, end)))
        .map_err(ItemSectionError::Inventory)?;
    let (corpses, end) =
        read_at(bytes, corpse_start, |r| CorpseList::read(r, &LIST_PARAMS, &t, ADMITTED_CORPSES))
            .map_err(ItemSectionError::Corpse)?;
    for (corpse, items_at) in corpse_item_lists(&corpses, corpse_start, &t).map_err(ItemSectionError::Corpse)? {
        visit_records(&corpse.items, items_at, tables, &t, &mut |_, _, _| {}).map_err(ItemSectionError::Corpse)?;
    }
    Ok(RequiredSections { player, inventory: pos..corpse_start, corpse: corpse_start..end })
}

/// One identified standalone compact item in the first inventory page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StoredCompactItem {
    pub code: [u8; 4],
    pub format: u16,
    pub x: u8,
    pub y: u8,
}

impl StoredCompactItem {
    fn encode(self, mode: u32, page: u32, tables: &impl ItemSaveData) -> Result<Vec<u8>, String> {
        if self.format > 0x03ff {
            return Err("saved compact item format exceeds 10 bits".into());
        }
        if self.x > 0x0f || self.y > 0x0f {
            return Err("saved compact item coordinates exceed four bits per cell".into());
        }
        let code = std::str::from_utf8(&self.code)
            .ok()
            .filter(|_| {
                self.code
                    .iter()
                    .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
            })
            .map(|code| code.trim_end_matches(' '))
            .filter(|code| !code.is_empty())
            .ok_or("invalid saved compact item base code")?;
        let layout = tables
            .item_layout(code)
            .ok_or_else(|| format!("item code '{code}' is not in the server tables"))?;
        if code == "ear" || tables.item_is(code, "gold") || layout.quest && layout.quest_diff_check
        {
            return Err(format!(
                "item code '{code}' requires a special compact save layout"
            ));
        }
        let item = Item {
            flags: F_COMPACT | F_IDENTIFIED | F_JUSTSAVED,
            format: u32::from(self.format),
            mode,
            ground: None,
            body_loc: 0,
            x: u32::from(self.x),
            y: u32::from(self.y),
            page,
            ear: None,
            code: self.code,
            gold: None,
            quest_diff: None,
            name: None,
            realm: None,
            ext: None,
            socketed: Vec::new(),
        };
        let mut record = Vec::new();
        write_item(&mut record, &item, tables)?;
        let mut end = 0;
        if read_item(&record, &mut end, tables)? != item || end != record.len() {
            return Err("saved compact item did not decode as a standalone record".into());
        }
        Ok(record)
    }
}

/// Append one standalone stored compact record to an initialized version-96 save.
/// The source envelope must be sealed. The supplied widths are CSvBits and CSvParam.
/// The caller verifies compact eligibility and free space for the actual item footprint.
///
/// Returns a draft with the count and length updated. The snapshot caller must
/// apply the normal timestamp and checksum sealing before publishing it.
pub fn append_stored_compact_item(
    bytes: &[u8],
    item: StoredCompactItem,
    stat_width: impl Fn(u32) -> Option<(u32, u32)>,
    tables: &impl ItemSaveData,
    max_save_len: usize,
) -> Result<Vec<u8>, String> {
    const NEW_CHARACTER: u8 = 0x01;
    const EXPANSION: u8 = 0x20;

    if bytes.len() > max_save_len {
        return Err(format!("source save exceeds {max_save_len} bytes"));
    }
    let header = SaveHeader::parse(bytes).map_err(|error| error.to_string())?;
    if header.status & NEW_CHARACTER != 0 {
        return Err("cannot append an item to an uninitialized save".into());
    }
    let sections =
        CountedCharacterSections::parse(bytes, stat_width).map_err(|error| error.to_string())?;
    let start = sections.items_offset;
    let required = read_inventory_then_corpse(bytes, start, tables, |_, _, _| {})
        .map_err(|error| error.to_string())?;
    let corpse = required.corpse.clone();
    if header.status & EXPANSION != 0 {
        validate_expansion_tail(bytes, corpse.end, tables).map_err(|error| error.to_string())?;
    }

    let list_head = appended_list_head(&required.player, tables)?;
    let record = item.encode(MODE_STORED, 1, tables)?;
    let (len, stored_len) = appended_save_len(bytes.len(), record.len(), max_save_len)?;

    let mut output = Vec::new();
    output
        .try_reserve_exact(len)
        .map_err(|error| error.to_string())?;
    output.extend_from_slice(&bytes[..corpse.start]);
    output.extend_from_slice(&record);
    output.extend_from_slice(&bytes[corpse.start..]);
    output[start..start + list_head.len()].copy_from_slice(&list_head);
    output[8..12].copy_from_slice(&stored_len.to_le_bytes());
    Ok(output)
}

/// One identified standalone compact item held at the end of the player inventory.
/// The coordinates retain the item's last effective grid position.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeldCompactItem {
    pub code: [u8; 4],
    pub format: u16,
    pub x: u8,
    pub y: u8,
}

/// Append a newly acquired compact cursor item without changing any carried root.
///
/// The caller verifies the sealed baseline and applies guarded edits to existing
/// roots before this append. The input draft may have a stale checksum, but its
/// declared length and sections must match. The caller seals the finished draft.
/// Every error leaves the input bytes untouched.
pub fn append_held_compact_item_to_draft(
    draft: &mut Vec<u8>,
    held: HeldCompactItem,
    stat_width: impl Fn(u32) -> Option<(u32, u32)>,
    tables: &ItemSaveTables,
    max_save_len: usize,
) -> Result<(), String> {
    const CURSOR_MODE: u32 = 4;
    if draft.len() > max_save_len {
        return Err(format!("source save exceeds {max_save_len} bytes"));
    }
    let status = draft_status(draft)?;
    if status & 0x01 != 0 {
        return Err("cannot append an item to an uninitialized save".into());
    }
    let sections =
        CountedCharacterSections::parse(draft, stat_width).map_err(|error| error.to_string())?;
    let (saved, player) = read_player_items(draft, sections.items_offset, tables)
        .map_err(|error| error.to_string())?;
    if status & 0x20 != 0 {
        validate_expansion_tail(draft, saved.corpse.end, tables)
            .map_err(|error| error.to_string())?;
    }
    if saved
        .records
        .iter()
        .any(|record| record.item.mode == CURSOR_MODE)
    {
        return Err("saved inventory already has a cursor item".into());
    }
    let list_head = appended_list_head(&player, tables)?;
    let record = StoredCompactItem {
        code: held.code,
        format: held.format,
        x: held.x,
        y: held.y,
    }
    .encode(CURSOR_MODE, 0, tables)?;
    if tables.compact_pickup_footprint(held.code).is_none() {
        return Err("saved held item has no supported standalone compact base".into());
    }
    let old_len = draft.len();
    let (len, stored_len) = appended_save_len(old_len, record.len(), max_save_len)?;
    draft
        .try_reserve_exact(record.len())
        .map_err(|error| error.to_string())?;

    // Only the suffix moves. All pre-existing player records and ordinals stay put.
    let insert = saved.inventory.end;
    let suffix = insert + record.len();
    draft.resize(len, 0);
    draft.copy_within(insert..old_len, suffix);
    draft[insert..suffix].copy_from_slice(&record);
    draft[saved.inventory.start..saved.inventory.start + list_head.len()].copy_from_slice(&list_head);
    draft[8..12].copy_from_slice(&stored_len.to_le_bytes());
    Ok(())
}

fn draft_status(draft: &[u8]) -> Result<u8, String> {
    match SaveHeader::parse(draft) {
        Ok(header) => Ok(header.status),
        Err(HeaderError::Checksum { .. }) => Ok(draft[36]),
        Err(error) => Err(error.to_string()),
    }
}

/// The head of the player list (its marker and root count) with one more root.
fn appended_list_head(player: &ItemList, tables: &impl ItemSaveData) -> Result<Vec<u8>, String> {
    let count = player
        .count
        .checked_add(1)
        .ok_or("saved inventory root count exceeds 65535")?;
    let t = save_tables(tables);
    let mut w = Writer::default();
    ItemList { count, items: Vec::new() }
        .write(&mut w, &t)
        .map_err(|error| error.msg)?;
    Ok(w.finish())
}

fn appended_save_len(
    old_len: usize,
    record_len: usize,
    max_save_len: usize,
) -> Result<(usize, u32), String> {
    let len = old_len
        .checked_add(record_len)
        .filter(|&len| len <= max_save_len)
        .ok_or_else(|| format!("appended save exceeds {max_save_len} bytes"))?;
    let stored_len =
        u32::try_from(len).map_err(|_| "appended save exceeds the stored length field")?;
    Ok((len, stored_len))
}

/// One layout representable for a standalone compact item in a version-96 save.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SavedCompactPlacement {
    Bag {
        x: u8,
        y: u8,
    },
    /// The saved cursor keeps the item's last effective grid coordinates.
    Cursor {
        x: u8,
        y: u8,
    },
}

pub struct SavedCompactRootEdit<'a> {
    /// Index in the pre-edit flat player records, including socket descendants.
    pub record_index: usize,
    /// Absolute range of this root in its validated, pre-edit image.
    pub source_range: Range<usize>,
    /// Exact original record bytes, including its marker and padding.
    pub source_record: &'a [u8],
    pub placement: SavedCompactPlacement,
}

/// Change the placement of one supported compact root in an initialized save draft.
/// The caller verifies the source seal, owner state and destination occupancy before
/// editing, then seals the finished draft before publication. An earlier append is
/// allowed if the selected record still matches its original identity and bytes.
///
/// Apply bag edits before the final cursor edit if composing multiple changes.
/// Moving the selected cursor root last preserves the order of the other records.
/// Returns whether any bytes changed. Every error leaves the input untouched.
pub fn relocate_saved_compact_root(
    draft: &mut [u8],
    edit: SavedCompactRootEdit<'_>,
    stat_width: impl Fn(u32) -> Option<(u32, u32)>,
    tables: &ItemSaveTables,
) -> Result<bool, String> {
    const CURSOR_MODE: u32 = 4;
    const NO_PAGE: u32 = 0;
    const FIRST_PAGE: u32 = 1;

    let status = draft_status(draft)?;
    if status & 0x01 != 0 {
        return Err("cannot relocate an item in an uninitialized save".into());
    }
    let sections =
        CountedCharacterSections::parse(draft, stat_width).map_err(|error| error.to_string())?;
    let saved = read_validated_player_items(draft, sections.items_offset, tables)
        .map_err(|error| error.to_string())?;
    if status & 0x20 != 0 {
        validate_expansion_tail(draft, saved.corpse.end, tables)
            .map_err(|error| error.to_string())?;
    }
    let record = saved
        .records
        .get(edit.record_index)
        .filter(|record| {
            record.parent.is_none()
                && record.bytes == edit.source_range
                && draft.get(record.bytes.clone()) == Some(edit.source_record)
        })
        .ok_or("relocation does not identify the original saved player root")?;
    let item = &record.item;
    if item.flags & !F_JUSTSAVED != (F_COMPACT | F_IDENTIFIED)
        || item.body_loc != 0
        || item.realm.is_some()
        || !matches!(
            (item.mode, item.page),
            (MODE_STORED, FIRST_PAGE) | (CURSOR_MODE, NO_PAGE)
        )
        || tables.compact_pickup_footprint(item.code).is_none()
    {
        return Err("saved root has no supported standalone compact placement".into());
    }

    let (mode, x, y, page) = match edit.placement {
        SavedCompactPlacement::Bag { x, y } => (MODE_STORED, x, y, FIRST_PAGE),
        SavedCompactPlacement::Cursor { x, y } => (CURSOR_MODE, x, y, NO_PAGE),
    };
    if x > 0x0f || y > 0x0f {
        return Err("saved compact placement coordinates exceed four bits per cell".into());
    }
    if (item.mode == CURSOR_MODE || mode == CURSOR_MODE)
        && saved.records.iter().enumerate().any(|(index, other)| {
            index != edit.record_index && other.parent.is_none() && other.item.mode == CURSOR_MODE
        })
    {
        return Err("another saved player root already uses the cursor".into());
    }

    // Only a mode change alters the carried membership used by the saved item indices.
    // The held root is outside that sequence, so moving an already-held root last is safe.
    if mode != item.mode && has_saved_item_attachments(draft) {
        return Err(
            "saved hotkey or selected-skill item attachments block a cursor transfer".into(),
        );
    }
    let (x, y) = (u32::from(x), u32::from(y));
    let held_last = mode == CURSOR_MODE && record.bytes.end != saved.inventory.end;
    if (mode, x, y, page) == (item.mode, item.x, item.y, item.page) && !held_last {
        return Ok(false);
    }

    // From the JM marker, bits 58..76 hold mode (3), body (4), x/y (4 each) and page (3).
    let location = draft
        .get_mut(record.bytes.clone())
        .and_then(|bytes| bytes.get_mut(7..10))
        .ok_or("short compact placement field")?;
    let retained = u32::from_le_bytes([location[0], location[1], location[2], 0]);
    let replacement = (mode | x << 7 | y << 11 | page << 15) << 2;
    let encoded = (retained & !0x0f_fffc) | replacement;
    location.copy_from_slice(&encoded.to_le_bytes()[..3]);
    if held_last {
        draft[record.bytes.start..saved.inventory.end].rotate_left(record.bytes.len());
    }
    Ok(true)
}

fn has_saved_item_attachments(bytes: &[u8]) -> bool {
    // All sixteen hotkeys and four selected skills share the same two LE words.
    bytes[0x38..0x88]
        .chunks_exact(4)
        .any(|slot| slot[..2] != [0xff, 0xff] && slot[2..] != [0, 0])
}

/// Validate the optional mercenary and golem sections of an initialized expansion save.
/// The returned offset starts the uninterpreted suffix.
pub fn validate_expansion_tail(
    bytes: &[u8],
    pos: usize,
    tables: &impl ItemSaveData,
) -> Result<usize, ItemSectionError> {
    if pos > bytes.len() {
        return Err(ItemSectionError::Mercenary(format!("section starts past EOF at byte {pos}")));
    }
    // The server's hireling load: with the live hireling it creates
    // from a saved identity, the item reader must read a 'JM' list after 'jf';
    // anything else is load error 0x16 (0xB4 reason 0x0a). Without an identity no hireling
    // is created and the reader goes straight to the golem block. (No hireling is created
    // either for an identity without a hireling.txt row; that table check is not made here.)
    let mercenary = match SavedHireling::read(bytes) {
        Ok(identity) => identity.is_some(),
        // A section starts only when two bytes remain, so a short tail needs no identity.
        Err(_) if bytes.len() - pos < 2 => false,
        Err(_) => {
            return Err(ItemSectionError::Mercenary(
                "short mercenary identity in save header".into(),
            ));
        }
    };
    let p = lists::Params { mercenary, expansion: true };
    let t = save_tables(tables);
    let (tail, end) = match read_at(bytes, pos, |r| ExpansionTail::read(r, &p, &t)) {
        Ok(read) => read,
        // The golem section is read only after a complete mercenary section.
        Err(error) => {
            return Err(match read_at(bytes, pos, |r| MercenarySection::read(r, &p, &t)) {
                Err(mercenary) => ItemSectionError::Mercenary(mercenary),
                Ok(_) => ItemSectionError::Golem(error),
            });
        }
    };
    let mut golem_at = pos;
    if let Some(section) = &tail.mercenary {
        let len = written(|w| section.write(w, &t)).map_err(ItemSectionError::Mercenary)?;
        if let Some(items) = &section.items {
            let items_len = written(|w| items.write(w, &t)).map_err(ItemSectionError::Mercenary)?;
            visit_records(items, pos + len - items_len, tables, &t, &mut |_, _, _| {})
                .map_err(ItemSectionError::Mercenary)?;
        }
        golem_at = pos + len;
    }
    if let Some(section) = &tail.golem
        && let Some(record) = &section.item
    {
        let len = written(|w| section.write(w, &t)).map_err(ItemSectionError::Golem)?;
        let record_len = written(|w| record.write(w, &t)).map_err(ItemSectionError::Golem)?;
        visit_record(record, golem_at + len - record_len, tables, &t, &mut |_, _, _| {})
            .map_err(ItemSectionError::Golem)?;
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_bits::bits::BitWriter;
    use d2_items::item_codec::{F_COMPACT, F_RUNEWORD, F_SOCKETED, MODE_SOCKETED, Q_NORMAL, Stat, write_item};

    /// The item sections from `start` decode through the generated layouts and encode to the same bytes.
    fn assert_lists_round_trip(bytes: &[u8], start: usize, expansion: bool, tables: &ItemSaveTables) {
        let mercenary = SavedHireling::read(bytes).is_ok_and(|identity| identity.is_some());
        let p = lists::Params { mercenary, expansion };
        let t = save_tables(tables);
        let decoded = lists::ItemLists::decode(&bytes[start..], &p, &t).unwrap();
        assert_eq!(decoded.encode(&t).unwrap(), &bytes[start..]);
    }

    fn tables() -> ItemSaveTables {
        ItemSaveTables::from_tables(
            &Table::parse(
                "itemstatcost.txt",
                b"ID\tStat\tSave Bits\tSave Add\tSave Param Bits\n\
                  73\tmaxdurability\t5\t1\t0\n72\tdurability\t6\t2\t0\n\
                  194\titem_numsockets\t3\t0\t0\n356\tquestitemdifficulty\t3\t1\t0\n\
                  17\tgroup_start\t5\t2\t0\n18\tgroup_end\t6\t-1\t0\n\
                  33\twith_param\t6\t0\t4\n",
            ),
            &Table::parse(
                "itemtypes.txt",
                b"Code\tEquiv1\tEquiv2\nblad\tbase\t\nbase\t\tweap\nauxi\tgold\t\n",
            ),
            &Table::parse("weapons.txt", b"name\tcode\ttype\nParent\tswd\tblad\n"),
            &Table::parse("armor.txt", b"name\tcode\ttype\n"),
            &Table::parse(
                "misc.txt",
                b"name\tcode\ttype\ttype2\tquest\tquestdiffcheck\n\
                  Child\taux\tother\tauxi\t1\t1\n\
                  Socket\ttok\tother\nLoot\txqz\tother\nQuest\tqst\tother\t\t1\t1\n\
                  Expansion\tbad\tother\n",
            ),
        )
        .unwrap()
    }


    fn footprint_tables(misc: &[u8]) -> ItemSaveTables {
        footprint_tables_with_types(
            misc,
            b"Code\tEquiv1\tEquiv2\nxqt\t\t\nauxi\tbase\t\nbase\t\tgold\n\
              open\tgone\t\nloop\tloop\t\nboth\tgold\tgone\n\
              short\t\nlink\tshort\t\nsgld\tgold\n",
        )
    }

    fn footprint_tables_with_types(misc: &[u8], item_types: &[u8]) -> ItemSaveTables {
        ItemSaveTables::from_tables(
            &Table::parse("itemstatcost.txt", b"ID\tStat\tSave Bits\n"),
            &Table::parse("itemtypes.txt", item_types),
            &Table::parse("weapons.txt", b"name\tcode\ttype\n"),
            &Table::parse("armor.txt", b"name\tcode\ttype\n"),
            &Table::parse("misc.txt", misc),
        )
        .unwrap()
    }

    #[test]
    fn reads_exact_inventory_footprints_from_space_padded_codes() {
        let tables = footprint_tables(
            b"name\tcode\ttype\ttype2\tInvWidth\tINVHEIGHT\tCompactSave\tStackable\tQuest\tQuestDiffCheck\n\
              Loot\txqz\txqt\t\t1\t1\t1\t0\t\t\n\
              Blank flags\tblk\txqt\t\t1\t1\t1\t\t\t\n\
              Armor\tarm\txqt\t\t2\t3\t0\t0\t0\t0\n\
              Invalid\tbad\txqt\t\t1\t0\t1\t0\t0\t0\n\
              Negative\tneg\txqt\t\t-1\t1\t1\t0\t0\t0\n\
              Oversized\toob\txqt\t\t1\t256\t1\t0\t0\t0\n\
              Invalid code\tnul\0\txqt\t\t1\t1\t1\t0\t0\t0\n",
        );
        let one = Some(ItemInventoryFootprint {
            width: 1,
            height: 1,
        });
        assert_eq!(tables.inventory_footprint(*b"xqz "), one);
        assert_eq!(tables.compact_pickup_footprint(*b"xqz "), one);
        assert_eq!(tables.compact_pickup_footprint(*b"blk "), one);
        assert_eq!(
            tables.inventory_footprint(*b"arm "),
            Some(ItemInventoryFootprint {
                width: 2,
                height: 3
            })
        );
        assert_eq!(tables.compact_pickup_footprint(*b"arm "), None);
        for code in [*b"bad ", *b"neg ", *b"oob ", *b"nil ", *b"nul\0"] {
            assert_eq!(tables.inventory_footprint(code), None);
            assert_eq!(tables.compact_pickup_footprint(code), None);
        }
    }

    #[test]
    fn reads_component_only_from_representable_present_base_cells() {
        let tables = footprint_tables(
            b"code\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\tComPoNeNt\n\
              xqz\txqt\t1\t1\t1\t0\t0\t0\t16\n\
              zer\txqt\t1\t1\t1\t0\t0\t0\t0\n\
              blk\txqt\t1\t1\t1\t0\t0\t0\t\n\
              max\txqt\t1\t1\t1\t0\t0\t0\t255\n\
              sht\txqt\t1\t1\t1\t0\t0\t0\n\
              bad\txqt\t1\t1\t1\t0\t0\t0\tinvalid\n\
              neg\txqt\t1\t1\t1\t0\t0\t0\t-1\n\
              big\txqt\t1\t1\t1\t0\t0\t0\t256\n\
              wsp\txqt\t1\t1\t1\t0\t0\t0\t \n",
        );
        assert_eq!(tables.item_component(*b"xqz "), Some(16));
        assert_eq!(tables.item_component(*b"zer "), Some(0));
        assert_eq!(tables.item_component(*b"blk "), Some(0));
        assert_eq!(tables.item_component(*b"max "), Some(255));
        for code in [*b"sht ", *b"bad ", *b"neg ", *b"big ", *b"wsp "] {
            assert_eq!(tables.item_component(code), None);
            assert!(tables.compact_pickup_footprint(code).is_some());
        }
        assert_eq!(tables.item_component(*b"nil "), None);
        let missing_header = footprint_tables(b"code\ttype\nxqz\txqt\n");
        assert_eq!(missing_header.item_component(*b"xqz "), None);
        assert!(missing_header.item_layout("xqz").is_some());
    }

    #[test]
    fn missing_inventory_metadata_preserves_legacy_layout_defaults() {
        let old = tables();
        let layout = old.item_layout("xqz").unwrap();
        assert!(!layout.stackable && !layout.quest && !layout.quest_diff_check);
        assert!(old.item_layout("xqz ").is_none());
        assert_eq!(old.inventory_footprint(*b"xqz "), None);
        assert_eq!(old.compact_pickup_footprint(*b"xqz "), None);

        let optional = footprint_tables(
            b"name\tcode\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\n\
              Blank compact\tcmp\txqt\t2\t3\t\t0\t0\t0\n\
              Malformed stack\tstk\txqt\t2\t3\t1\tno\t0\t0\n\
              Whitespace quest\tqst\txqt\t2\t3\t1\t0\t \t0\n\
              Short row\tsht\txqt\t2\t3\t1\t0\t0\n\
              Malformed flag\tbad\txqt\t2\t3\t1\t0\t0\tno\n\
              Missing width\twdm\txqt\t\t3\t1\t0\t0\t0\n\
              Missing height\thdm\txqt\t2\t\t1\t0\t0\t0\n",
        );
        for code in [*b"cmp ", *b"stk ", *b"qst ", *b"sht ", *b"bad "] {
            assert_eq!(
                optional.inventory_footprint(code),
                Some(ItemInventoryFootprint {
                    width: 2,
                    height: 3
                })
            );
            assert_eq!(optional.compact_pickup_footprint(code), None);
        }
        for code in [*b"wdm ", *b"hdm "] {
            assert_eq!(optional.inventory_footprint(code), None);
            assert_eq!(optional.compact_pickup_footprint(code), None);
        }

        let missing_column = footprint_tables(
            b"name\tcode\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\n\
              Missing diff\tmis\txqt\t2\t3\t1\t0\t0\n",
        );
        assert!(missing_column.inventory_footprint(*b"mis ").is_some());
        assert_eq!(missing_column.compact_pickup_footprint(*b"mis "), None);
    }

    #[test]
    fn compact_pickup_requires_resolved_non_gold_ancestry() {
        const ITEMS: &[u8] =
            b"name\tcode\ttype\ttype2\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\n\
              Missing type\tmnt\t\txqt\t1\t1\t1\t0\t\t\n\
              Unknown primary\tupm\tgone\t\t1\t1\t1\t0\t\t\n\
              Dangling secondary\tdng\txqt\topen\t1\t1\t1\t0\t\t\n\
              Cyclic type\tcyc\tloop\t\t1\t1\t1\t0\t\t\n\
              Gold after unknown branch\tbrn\tboth\t\t1\t1\t1\t0\t\t\n\
              Short type row\tsrt\tshort\t\t1\t1\t1\t0\t\t\n\
              Transitive short row\ttrn\txqt\tlink\t1\t1\t1\t0\t\t\n\
              Short type row with gold\tshg\tsgld\t\t1\t1\t1\t0\t\t\n\
              Present-empty type cells\toky\txqt\t\t1\t1\t1\t0\t\t\n";
        let tables = footprint_tables(ITEMS);
        for code in ["mnt", "upm", "dng", "cyc", "srt", "trn"] {
            assert!(!tables.item_is(code, "gold"));
        }
        // Legacy queries can still find a known edge with incomplete metadata.
        assert!(tables.item_is("brn", "gold"));
        assert!(tables.item_is("shg", "gold"));
        assert!(tables.compact_pickup_footprint(*b"oky ").is_some());
        for code in [
            *b"mnt ", *b"upm ", *b"dng ", *b"cyc ", *b"brn ", *b"srt ", *b"trn ", *b"shg ",
        ] {
            assert!(tables.inventory_footprint(code).is_some());
            assert_eq!(tables.compact_pickup_footprint(code), None);
        }

        for item_types in [
            &b"Code\tEquiv1\nxqt\t\nsgld\tgold\n"[..],
            &b"Code\tEquiv2\nxqt\t\nsgld\tgold\n"[..],
        ] {
            let tables = footprint_tables_with_types(ITEMS, item_types);
            assert!(!tables.item_is("oky", "gold"));
            assert!(tables.item_is("shg", "gold"));
            assert!(tables.inventory_footprint(*b"oky ").is_some());
            assert_eq!(tables.compact_pickup_footprint(*b"oky "), None);
        }
    }

    #[test]
    fn ordinary_compact_pickup_excludes_special_bases_and_type2_gold_ancestry() {
        let tables = footprint_tables(
            b"name\tcode\ttype\ttype2\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\n\
              Ear\tear\txqt\t\t1\t1\t1\t0\t0\t0\n\
              Secondary gold\tgld\txqt\tauxi\t1\t1\t1\t0\t0\t0\n\
              Stack\tsck\txqt\t\t1\t1\t1\t1\t0\t0\n\
              Quest\tqst\txqt\t\t1\t1\t1\t0\t4\t0\n\
              Quest difficulty\tqdf\txqt\t\t1\t1\t1\t0\t4\t1\n\
              Difficulty only\tdif\txqt\t\t1\t1\t1\t0\t0\t1\n",
        );
        assert!(tables.item_is("gld", "gold"));
        for code in [*b"ear ", *b"gld ", *b"sck ", *b"qst ", *b"qdf ", *b"dif "] {
            assert_eq!(
                tables.inventory_footprint(code),
                Some(ItemInventoryFootprint {
                    width: 1,
                    height: 1
                })
            );
            assert_eq!(tables.compact_pickup_footprint(code), None);
        }
    }

    fn pack_item_prefix(bits: &mut BitWriter, flags: u32, mode: u32, code: [u8; 4]) {
        for (value, width) in [
            (flags, 32),
            (100, 10),
            (mode, 3),
            (0, 4),
            (0, 4),
            (0, 4),
            (1, 3),
            (u32::from_le_bytes(code), 32),
        ] {
            bits.write(value, width);
        }
    }

    fn expansion_tail_save(tail: &[u8]) -> (Vec<u8>, usize) {
        let pos = crate::save_header::HEADER_LEN;
        let mut bytes = vec![0; pos];
        bytes.extend_from_slice(tail);
        (bytes, pos)
    }

    fn append_tail_item(bytes: &mut Vec<u8>) {
        let mut bits = BitWriter::new();
        pack_item_prefix(&mut bits, F_COMPACT, 0, *b"aux ");
        for (value, width) in [(0, 1), (1, 12), (1, 3), (0, 1)] {
            bits.write(value, width);
        }
        bytes.extend_from_slice(b"JM");
        bytes.extend(bits.into_bytes());
    }

    #[test]
    fn leaves_optional_short_markers_and_later_bytes_unconsumed() {
        let tables = tables();
        for (tail, consumed) in [
            (&b""[..], 0),
            (b"j", 0),
            (b"jf", 2),
            (b"jfx", 2),
            (b"jfkf\0opaque bytes", 5),
        ] {
            let (bytes, start) = expansion_tail_save(tail);
            let end = validate_expansion_tail(&bytes, start, &tables).unwrap();
            assert_eq!(end, start + consumed);
            assert_eq!(&bytes[end..], &tail[consumed..]);
        }
    }

    #[test]
    fn checks_mercenary_list_only_when_the_saved_identity_allows_it() {
        let tables = tables();
        let (mut bytes, start) = expansion_tail_save(b"jfJM\x01\0");
        append_tail_item(&mut bytes);
        let after_list = bytes.len();
        bytes.extend_from_slice(b"k");
        // The hireling ID alone is outside the saved identity check.
        bytes[185] = 1;
        assert!(matches!(
            validate_expansion_tail(&bytes, start, &tables),
            Err(ItemSectionError::Golem(_))
        ));

        for offset in [179, 183, 187] {
            bytes[offset] = 1;
            assert_eq!(
                validate_expansion_tail(&bytes, start, &tables),
                Ok(after_list)
            );
            assert!(matches!(
                validate_expansion_tail(&bytes[..start + 5], start, &tables),
                Err(ItemSectionError::Mercenary(_))
            ));
            bytes[offset] = 0;
        }
        bytes.extend_from_slice(b"f\0");
        bytes[179] = 1;
        assert_eq!(
            validate_expansion_tail(&bytes, start, &tables),
            Ok(bytes.len())
        );

        // Without an identity the golem block follows 'jf'; a saved identity without its list
        // is refused (0xB4 0x0a).
        let (mut direct, start) = expansion_tail_save(b"jfkf\0");
        assert_eq!(
            validate_expansion_tail(&direct, start, &tables),
            Ok(direct.len())
        );
        direct[183] = 1;
        assert!(matches!(
            validate_expansion_tail(&direct, start, &tables),
            Err(ItemSectionError::Mercenary(_))
        ));
    }

    #[test]
    fn checks_tail_markers_golem_presence_and_item_extent() {
        let tables = tables();
        let (bytes, start) = expansion_tail_save(b"kf\0");
        assert!(matches!(
            validate_expansion_tail(&bytes, start, &tables),
            Err(ItemSectionError::Mercenary(_))
        ));
        for tail in [&b"jfXX"[..], b"jfkf", b"jfkf\x01JM"] {
            let (bytes, start) = expansion_tail_save(tail);
            assert!(matches!(
                validate_expansion_tail(&bytes, start, &tables),
                Err(ItemSectionError::Golem(_))
            ));
        }

        let (mut bytes, start) = expansion_tail_save(b"jfkf\x02");
        append_tail_item(&mut bytes);
        let end = bytes.len();
        bytes.extend_from_slice(b"JMopaque");
        assert_eq!(validate_expansion_tail(&bytes, start, &tables), Ok(end));
        assert_eq!(&bytes[end..], b"JMopaque");
    }

    #[test]
    fn shares_item_bit_layout_and_list_boundaries() {
        let tables = tables();
        assert!(tables.item_layout("bad").is_none());
        let mut parent = BitWriter::new();
        pack_item_prefix(&mut parent, F_SOCKETED | F_RUNEWORD, 0, *b"swd ");
        for (value, width) in [
            (1, 3),
            (0x1234, 32),
            (15, 7),
            (Q_NORMAL, 4),
            (0, 1),
            (0, 1),
            (123, 16),
            (0, 1),
            (8, 5),
            (9, 6),
            (1, 3),
            (17, 9),
            (5, 5),
            (9, 6),
            (0x1ff, 9),
            (33, 9),
            (6, 4),
            (44, 6),
            (0x1ff, 9),
        ] {
            parent.write(value, width);
        }
        let mut child = BitWriter::new();
        pack_item_prefix(&mut child, F_COMPACT, MODE_SOCKETED, *b"aux ");
        for (value, width) in [
            (0, 1),
            (1337, 12),
            (4, 3),
            (1, 1),
            (0x4d4a, 32),
            (23, 32),
            (42, 32),
        ] {
            child.write(value, width);
        }

        let mut bytes = b"JM\x01\0JM".to_vec();
        bytes.extend(parent.into_bytes());
        bytes.extend(b"JM");
        bytes.extend(child.into_bytes());
        let corpse_start = bytes.len();
        let corpse_header = *b"JMraw corpse";
        bytes.extend(b"JM\x01\0");
        bytes.extend(corpse_header);
        bytes.extend(b"JM\0\0");
        let later_start = bytes.len();
        bytes.extend(b"jfexample");

        assert_lists_round_trip(&bytes, 0, false, &tables);
        let mut cursor = 0;
        let items = read_item_list(&bytes, &mut cursor, &tables).unwrap();
        assert_eq!(cursor, corpse_start);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        let ext = item.ext.as_ref().unwrap();
        assert_eq!(ext.max_dur, Some(7));
        assert_eq!(ext.cur_dur, Some(7));
        assert_eq!(ext.sockets, Some(1));
        assert_eq!(
            ext.lists,
            [
                vec![
                    Stat {
                        id: 17,
                        param: 0,
                        value: 3
                    },
                    Stat {
                        id: 18,
                        param: 0,
                        value: 10
                    }
                ],
                vec![Stat {
                    id: 33,
                    param: 6,
                    value: 44
                }],
            ]
        );
        let [child] = item.socketed.as_slice() else {
            panic!("one socketed child expected")
        };
        assert_eq!(child.gold, Some((0, 1337)));
        assert_eq!(child.quest_diff, Some(3));
        assert_eq!(child.realm, Some([0x4d4a, 23, 42]));
        let mut reencoded_item = Vec::new();
        write_item(&mut reencoded_item, item, &tables).unwrap();
        assert_eq!(reencoded_item, bytes[4..corpse_start]);

        let corpses = read_corpse_list(&bytes, &mut cursor, &tables).unwrap();
        assert_eq!(
            corpses,
            [Corpse {
                head: corpse_header,
                items: Vec::new()
            }]
        );
        assert_eq!(cursor, later_start);
        assert_eq!(
            validate_inventory_and_corpse(&bytes, 0, &tables),
            Ok(later_start)
        );
        assert!(matches!(
            validate_inventory_and_corpse(&bytes[..corpse_start - 1], 0, &tables),
            Err(ItemSectionError::Inventory(_))
        ));
    }

    const APPENDED_RECORD: &[u8] = b"JM\x10\0\xa0\0\x65\0\x24\x82\x17\xa7\x07\x02";

    fn seal_fixture(bytes: &mut [u8]) {
        let len = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        let sum = crate::save_header::checksum(bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    }

    fn append_fixture(expansion: bool) -> Vec<u8> {
        use crate::save_header::{MAGIC, VERSION};
        use crate::save_sections::{SAVED_SKILL_COUNT_OFFSET, STATS_OFFSET};

        let mut bytes = vec![0; STATS_OFFSET];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[20..31].copy_from_slice(b"RoomWitness");
        bytes[36] = if expansion { 0x20 } else { 0 };
        bytes[43] = 1;
        bytes[SAVED_SKILL_COUNT_OFFSET] = 31;
        bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
        bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
        for offset in [641, 665, 689] {
            bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        }
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        bytes.extend_from_slice(b"gf\xff\x01if");
        bytes.extend([0; 30]);
        bytes.push(0xfa);

        let primary =
            b"JM\x10\x08\0\0\xc2\x86\x24\x31\x77\x47\x06\x12\x09\x1a\x2b\xbc\x87\x20\xe8\x3f";
        let child = b"JM\x10\0\x20\0\xc2\x1a\0\x40\xf7\xb6\x06\x12\x20\x40\x60\x80\xa0\xc0\xe0\0\x21\x41\x61\xe1";
        let swapped =
            b"JM\x10\0\0\0\xc2\x66\x01\x30\x77\x47\x06\x02\x09\x1a\x2b\xbc\x87\x20\xfc\x07";
        bytes.extend_from_slice(b"JM\x02\0");
        bytes.extend_from_slice(primary);
        bytes.extend_from_slice(child);
        bytes.extend_from_slice(swapped);
        bytes.extend_from_slice(b"JM\x01\0JMraw corpseJM\x01\0");
        bytes.extend_from_slice(swapped);
        bytes.extend_from_slice(if expansion { b"jfkf\0\xa5" } else { b"opaque" });
        seal_fixture(&mut bytes);
        bytes
    }

    fn stored_loot() -> StoredCompactItem {
        StoredCompactItem {
            code: *b"xqz ",
            format: 101,
            x: 2,
            y: 1,
        }
    }

    #[test]
    fn appends_one_compact_root_and_leaves_existing_records_and_tail_exact() {
        let tables = tables();
        for expansion in [false, true] {
            let input = append_fixture(expansion);
            let items_offset = CountedCharacterSections::parse(&input, |_| None).unwrap().items_offset;
            assert_lists_round_trip(&input, items_offset, expansion, &tables);
            let mut draft =
                append_stored_compact_item(&input, stored_loot(), |_| None, &tables, 938).unwrap();
            let mut expected = input.clone();
            expected[8..12].copy_from_slice(&938_u32.to_le_bytes());
            expected[804..806].copy_from_slice(&3_u16.to_le_bytes());
            expected.splice(876..876, APPENDED_RECORD.iter().copied());
            assert_eq!(draft, expected);
            assert_eq!(input.len(), 924);
            assert_eq!(input[853], 0xe1);
            assert_eq!(&draft[890..], &input[876..]);
            assert_eq!(&draft[12..16], &input[12..16]);

            seal_fixture(&mut draft);
            SaveHeader::parse(&draft).unwrap();
            let sections = CountedCharacterSections::parse(&draft, |_| None).unwrap();
            let saved =
                read_validated_player_items(&draft, sections.items_offset, &tables).unwrap();
            assert_eq!(saved.inventory, 802..890);
            assert_eq!(saved.corpse, 890..932);
            let [primary, child, swapped, appended] = saved.records.as_slice() else {
                panic!("expected three roots and a socket child");
            };
            assert_eq!(
                [
                    primary.parent,
                    child.parent,
                    swapped.parent,
                    appended.parent
                ],
                [None, Some(0), None, None]
            );
            assert_eq!(appended.bytes, 876..890);
            assert_eq!(appended.item.code, *b"xqz ");
            assert_eq!(appended.item.format, 101);
            assert_eq!(
                (
                    appended.item.mode,
                    appended.item.x,
                    appended.item.y,
                    appended.item.page
                ),
                (MODE_STORED, 2, 1, 1)
            );
            assert_eq!(appended.item.realm, None);
            if expansion {
                assert_eq!(
                    validate_expansion_tail(&draft, saved.corpse.end, &tables),
                    Ok(937)
                );
            }
        }
    }

    const MOVE_BAG: &[u8] = b"JM\x10\0\xa0\0\x65\0\x24\x82\x17\xa7\x07\xe2";
    const MOVE_CURSOR: &[u8] = b"JM\x10\0\xa0\0\x65\x10\x24\x80\x17\xa7\x07\xe2";
    const MOVE_RESTORED: &[u8] = b"JM\x10\0\xa0\0\x65\0\x48\x82\x17\xa7\x07\xe2";
    const MOVE_APPENDED: &[u8] = b"JM\x10\0\xa0\0\x65\0\x0a\x82\x17\xa7\x07\x02";

    fn relocation_width(id: u32) -> Option<(u32, u32)> {
        (id == 6).then_some((5, 0))
    }

    fn relocation_fixture() -> (Vec<u8>, ItemSaveTables) {
        let mut bytes = append_fixture(true);
        bytes.splice(767..769, [0x06, 0xc6, 0x7f]); // stat 6 = 3, then the terminator
        bytes[805..807].copy_from_slice(&3_u16.to_le_bytes());
        bytes.splice(807..807, MOVE_BAG.iter().copied());
        seal_fixture(&mut bytes);

        let mut tables = tables();
        let mut metadata = footprint_tables(
            b"code\ttype\tinvwidth\tinvheight\tcompactsave\tstackable\tquest\tquestdiffcheck\n\
              xqz\txqt\t1\t1\t1\t0\t0\t0\n",
        );
        tables.items.extend(metadata.items);
        tables
            .types
            .insert("xqt".into(), metadata.types.remove("xqt").unwrap());
        (bytes, tables)
    }

    fn relocation_items(bytes: &[u8], tables: &ItemSaveTables) -> SavedPlayerItems {
        let sections = CountedCharacterSections::parse(bytes, relocation_width).unwrap();
        read_validated_player_items(bytes, sections.items_offset, tables).unwrap()
    }

    fn root_edit<'a>(
        source: &'a [u8],
        saved: &SavedPlayerItems,
        record_index: usize,
        placement: SavedCompactPlacement,
    ) -> SavedCompactRootEdit<'a> {
        let source_range = saved.records[record_index].bytes.clone();
        SavedCompactRootEdit {
            record_index,
            source_record: &source[source_range.clone()],
            source_range,
            placement,
        }
    }

    fn append_relocation_item(bytes: &[u8], tables: &ItemSaveTables) -> Vec<u8> {
        let new_item = StoredCompactItem {
            x: 5,
            y: 0,
            ..stored_loot()
        };
        append_stored_compact_item(bytes, new_item, relocation_width, tables, bytes.len() + 14)
            .unwrap()
    }

    fn held_compact() -> HeldCompactItem {
        HeldCompactItem {
            code: *b"xqz ",
            format: 101,
            x: 3,
            y: 2,
        }
    }

    #[test]
    fn directly_appends_held_item_without_changing_carried_ordinals() {
        const HELD: &[u8] = b"JM\x10\0\xa0\0\x65\x10\x46\x80\x17\xa7\x07\x02";

        let (source, tables) = relocation_fixture();
        let mut draft = source;
        draft[0x38..0x3c].copy_from_slice(&[0x12, 0, 2, 0]);
        draft[0x7c..0x80].copy_from_slice(&[0x21, 0, 3, 0]);
        assert!(matches!(
            SaveHeader::parse(&draft),
            Err(HeaderError::Checksum { .. })
        ));
        let original = draft.clone();
        let before = relocation_items(&original, &tables);
        let max = original.len() + HELD.len();
        append_held_compact_item_to_draft(
            &mut draft,
            held_compact(),
            relocation_width,
            &tables,
            max,
        )
        .unwrap();

        let mut expected = original.clone();
        expected.splice(
            before.inventory.end..before.inventory.end,
            HELD.iter().copied(),
        );
        expected[before.inventory.start + 2..before.inventory.start + 4]
            .copy_from_slice(&4_u16.to_le_bytes());
        expected[8..12].copy_from_slice(&(max as u32).to_le_bytes());
        assert_eq!(draft, expected);
        assert_eq!(&draft[0x38..0x88], &original[0x38..0x88]);
        let saved = relocation_items(&draft, &tables);
        for (old, carried) in before.records.iter().zip(&saved.records) {
            assert_eq!(old, carried);
            assert_eq!(&original[old.bytes.clone()], &draft[carried.bytes.clone()]);
        }
        let held = saved.records.last().unwrap();
        assert_eq!(held.bytes, before.inventory.end..saved.inventory.end);
        assert_eq!(held.parent, None);
        assert_eq!(
            (
                held.item.mode,
                held.item.body_loc,
                held.item.x,
                held.item.y,
                held.item.page
            ),
            (4, 0, 3, 2, 0)
        );
        assert_eq!(
            &draft[saved.corpse.start..],
            &original[before.corpse.start..]
        );
        seal_fixture(&mut draft);
        SaveHeader::parse(&draft).unwrap();

        // The intermediate Bag representation would run the existing-item membership guard.
        let mut sealed = original;
        seal_fixture(&mut sealed);
        let stored_draft = append_relocation_item(&sealed, &tables);
        let stored_items = relocation_items(&stored_draft, &tables);
        let mut rejected = stored_draft.clone();
        let edit = root_edit(
            &stored_draft,
            &stored_items,
            stored_items.records.len() - 1,
            SavedCompactPlacement::Cursor { x: 3, y: 2 },
        );
        let error = relocate_saved_compact_root(&mut rejected, edit, relocation_width, &tables)
            .unwrap_err();
        assert!(error.contains("item attachments block"));
        assert_eq!(rejected, stored_draft);
    }

    #[test]
    fn held_append_rejects_occupied_cursor_and_invalid_inputs_without_writes() {
        let (source, tables) = relocation_fixture();
        let saved = relocation_items(&source, &tables);
        let max = source.len() + 14;
        for index in [0, 2] {
            let mut occupied = source.clone();
            let start = saved.records[index].bytes.start;
            // A cursor-mode record could attach even when reached as a socket child.
            occupied[start + 7] = (occupied[start + 7] & !0x1c) | 0x10;
            let original = occupied.clone();
            let error = append_held_compact_item_to_draft(
                &mut occupied,
                held_compact(),
                relocation_width,
                &tables,
                max,
            )
            .unwrap_err();
            assert!(error.contains("already has a cursor item"));
            assert_eq!(occupied, original);
        }

        for (cap, expected) in [
            (source.len() - 1, "source save exceeds"),
            (max - 1, "appended save exceeds"),
        ] {
            let mut draft = source.clone();
            let error = append_held_compact_item_to_draft(
                &mut draft,
                held_compact(),
                relocation_width,
                &tables,
                cap,
            )
            .unwrap_err();
            assert!(error.contains(expected));
            assert_eq!(draft, source);
        }

        let mut draft = source.clone();
        for held in [
            HeldCompactItem {
                format: 1024,
                ..held_compact()
            },
            HeldCompactItem {
                x: 16,
                ..held_compact()
            },
            HeldCompactItem {
                y: 16,
                ..held_compact()
            },
            HeldCompactItem {
                code: *b"nil ",
                ..held_compact()
            },
        ] {
            assert!(append_held_compact_item_to_draft(
                &mut draft, held, relocation_width, &tables, max,
            ).is_err());
            assert_eq!(draft, source);
        }
        let error = append_held_compact_item_to_draft(
            &mut draft,
            held_compact(),
            relocation_width,
            &self::tables(),
            max,
        )
        .unwrap_err();
        assert!(error.contains("no supported standalone compact base"));
        assert_eq!(draft, source);

        for (offset, expected) in [
            (8, "header declares"),
            (saved.corpse.start, "saved corpse section"),
        ] {
            let mut malformed = source.clone();
            malformed[offset] ^= 0xff;
            let original = malformed.clone();
            let error = append_held_compact_item_to_draft(
                &mut malformed,
                held_compact(),
                relocation_width,
                &tables,
                max,
            )
            .unwrap_err();
            assert!(error.contains(expected));
            assert_eq!(malformed, original);
        }
    }

    #[test]
    fn moves_padded_root_last_and_composes_with_append_and_stat() {
        let (source, tables) = relocation_fixture();
        let original = relocation_items(&source, &tables);
        assert_eq!(original.inventory, 803..891);
        assert_eq!(original.corpse, 891..933);
        assert_eq!(original.records[0].bytes, 807..821);
        assert_eq!(original.records[2].parent, Some(1));

        let mut draft = append_relocation_item(&source, &tables);
        assert!(matches!(
            SaveHeader::parse(&draft),
            Err(HeaderError::Checksum { .. })
        ));
        let take = root_edit(
            &source,
            &original,
            0,
            SavedCompactPlacement::Cursor { x: 2, y: 1 },
        );
        assert!(relocate_saved_compact_root(&mut draft, take, relocation_width, &tables).unwrap());

        let mut expected = source[..803].to_vec();
        expected.extend_from_slice(b"JM\x04\0");
        expected.extend_from_slice(&source[821..891]);
        expected.extend_from_slice(MOVE_APPENDED);
        expected.extend_from_slice(MOVE_CURSOR);
        expected.extend_from_slice(&source[891..]);
        expected[8..12].copy_from_slice(&953_u32.to_le_bytes());
        assert_eq!(draft, expected);
        assert!(
            crate::save_sections::replace_parameterless_stat(&mut draft, 6, 17, relocation_width)
                .unwrap()
        );
        expected[767..770].copy_from_slice(&[0x06, 0xe2, 0x7f]);
        assert_eq!(draft, expected);

        seal_fixture(&mut draft);
        SaveHeader::parse(&draft).unwrap();
        let reloaded = relocation_items(&draft, &tables);
        assert_eq!(reloaded.inventory, 803..905);
        assert_eq!(reloaded.corpse, 905..947);
        assert_eq!(reloaded.records[1].parent, Some(0));
        assert_eq!(reloaded.records[3].bytes, 877..891);
        assert_eq!(reloaded.records[4].bytes, 891..905);
        let cursor = &reloaded.records[4].item;
        assert_eq!(
            (
                cursor.mode,
                cursor.body_loc,
                cursor.x,
                cursor.y,
                cursor.page
            ),
            (4, 0, 2, 1, 0)
        );

        let mut placed = draft.clone();
        let put = root_edit(
            &draft,
            &reloaded,
            4,
            SavedCompactPlacement::Bag { x: 4, y: 2 },
        );
        assert!(relocate_saved_compact_root(&mut placed, put, relocation_width, &tables).unwrap());
        draft[891..905].copy_from_slice(MOVE_RESTORED);
        assert_eq!(placed, draft);
        seal_fixture(&mut placed);
        SaveHeader::parse(&placed).unwrap();
        let reloaded = relocation_items(&placed, &tables);
        let restored = &reloaded.records[4].item;
        assert_eq!(
            (restored.mode, restored.x, restored.y, restored.page),
            (0, 4, 2, 1)
        );
    }

    #[test]
    fn guards_carried_membership_but_allows_attachment_safe_edits() {
        let (source, tables) = relocation_fixture();
        let selected = relocation_items(&source, &tables);
        for slot in [0x38, 0x78, 0x84] {
            let mut attached = source.clone();
            attached[slot..slot + 4].copy_from_slice(&[0x12, 0, 2, 0]);
            attached[811] &= !0x80; // a supported source without JUSTSAVED
            seal_fixture(&mut attached);
            let attached_items = relocation_items(&attached, &tables);
            let take = root_edit(
                &attached,
                &attached_items,
                0,
                SavedCompactPlacement::Cursor { x: 2, y: 1 },
            );
            let mut draft = attached.clone();
            assert!(
                relocate_saved_compact_root(&mut draft, take, relocation_width, &tables).is_err()
            );
            assert_eq!(draft, attached);
            let move_within_bag = root_edit(
                &attached,
                &attached_items,
                0,
                SavedCompactPlacement::Bag { x: 4, y: 2 },
            );
            assert!(
                relocate_saved_compact_root(&mut draft, move_within_bag, relocation_width, &tables)
                    .unwrap()
            );
            assert_eq!(&draft[..807], &attached[..807]);
            assert_eq!(&draft[821..], &attached[821..]);
            let mut expected = MOVE_RESTORED.to_vec();
            expected[4] &= !0x80;
            assert_eq!(&draft[807..821], expected.as_slice());
        }

        let mut held = source.clone();
        held[0x38..0x3c].copy_from_slice(&[0xff, 0xff, 2, 0]); // absent skill ignores its raw item word
        let take = root_edit(
            &source,
            &selected,
            0,
            SavedCompactPlacement::Cursor { x: 2, y: 1 },
        );
        assert!(relocate_saved_compact_root(&mut held, take, relocation_width, &tables).unwrap());
        held[0x38..0x3c].copy_from_slice(&[0x12, 0, 2, 0]);
        seal_fixture(&mut held);
        let hand = relocation_items(&held, &tables);
        let mut with_append = append_relocation_item(&held, &tables);
        let normalize = root_edit(
            &held,
            &hand,
            3,
            SavedCompactPlacement::Cursor { x: 2, y: 1 },
        );
        assert!(
            relocate_saved_compact_root(&mut with_append, normalize, relocation_width, &tables)
                .unwrap()
        );
        assert_eq!(&with_append[0x38..0x3c], &[0x12, 0, 2, 0]);
        assert_eq!(&with_append[807..877], &held[807..877]);
        assert_eq!(
            &with_append[877..905],
            [MOVE_APPENDED, MOVE_CURSOR].concat()
        );
        assert_eq!(&with_append[905..], &held[891..]);
    }

    #[test]
    fn rejects_wrong_root_identity_invalid_placement_and_occupied_cursor_without_edits() {
        let (source, tables) = relocation_fixture();
        let saved = relocation_items(&source, &tables);
        let stored = SavedCompactPlacement::Bag { x: 2, y: 1 };
        let cursor = SavedCompactPlacement::Cursor { x: 2, y: 1 };
        let mut draft = source.clone();
        assert!(
            !relocate_saved_compact_root(
                &mut draft,
                root_edit(&source, &saved, 0, stored),
                relocation_width,
                &tables
            )
            .unwrap()
        );
        let mut wrong_range = root_edit(&source, &saved, 0, cursor);
        wrong_range.source_range = 808..822;
        let mut wrong_record = root_edit(&source, &saved, 0, cursor);
        wrong_record.source_record = MOVE_CURSOR;
        for edit in [
            wrong_range,
            wrong_record,
            root_edit(&source, &saved, 2, cursor),
            root_edit(
                &source,
                &saved,
                0,
                SavedCompactPlacement::Cursor { x: 16, y: 1 },
            ),
        ] {
            assert!(
                relocate_saved_compact_root(&mut draft, edit, relocation_width, &tables).is_err()
            );
            assert_eq!(draft, source);
        }

        let mut occupied = append_relocation_item(&source, &tables);
        occupied[891..905].copy_from_slice(MOVE_CURSOR);
        let before = occupied.clone();
        assert!(
            relocate_saved_compact_root(
                &mut occupied,
                root_edit(&source, &saved, 0, cursor),
                relocation_width,
                &tables
            )
            .is_err()
        );
        assert_eq!(occupied, before);
    }

    #[test]
    fn append_rejects_bad_source_envelopes_sections_and_size_without_mutation() {
        let tables = tables();
        let original = append_fixture(true);
        assert!(
            append_stored_compact_item(&original, stored_loot(), |_| None, &tables, 937)
                .unwrap_err()
                .contains("appended save exceeds")
        );

        for (byte, value, error) in [
            (36, 0x21, "cannot append an item to an uninitialized save"),
            (769, b'X', "no 'if' skills section"),
            (804, 1, "saved corpse section:"),
            (878, 2, "saved corpse section:"),
            (918, b'X', "saved mercenary section:"),
        ] {
            let mut input = original.clone();
            input[byte] = value;
            seal_fixture(&mut input);
            let before = input.clone();
            assert!(
                append_stored_compact_item(&input, stored_loot(), |_| None, &tables, 938)
                    .unwrap_err()
                    .starts_with(error)
            );
            assert_eq!(input, before);
        }
        let mut invalid_envelope = original;
        invalid_envelope[12] ^= 1;
        let before = invalid_envelope.clone();
        assert!(
            append_stored_compact_item(&invalid_envelope, stored_loot(), |_| None, &tables, 938)
                .unwrap_err()
                .starts_with("save checksum")
        );
        assert_eq!(invalid_envelope, before);
    }

    #[test]
    fn append_refuses_invalid_or_special_compact_specs() {
        let tables = tables();
        let input = append_fixture(false);
        for item in [
            StoredCompactItem {
                code: *b"    ",
                ..stored_loot()
            },
            StoredCompactItem {
                code: *b"zzz ",
                ..stored_loot()
            },
            StoredCompactItem {
                code: *b"aux ",
                ..stored_loot()
            },
            StoredCompactItem {
                code: *b"qst ",
                ..stored_loot()
            },
            StoredCompactItem {
                format: 0x0400,
                ..stored_loot()
            },
            StoredCompactItem {
                x: 16,
                ..stored_loot()
            },
            StoredCompactItem {
                y: 16,
                ..stored_loot()
            },
        ] {
            assert!(append_stored_compact_item(&input, item, |_| None, &tables, 938).is_err());
        }
        assert_eq!(input, append_fixture(false));
    }

    #[test]
    fn retains_player_records_and_exact_spans_with_admission_refusal_parity() {
        use d2_items::item_codec::MODE_EQUIP;

        let tables = tables();
        let weapon = |mode, body, children| {
            let mut bits = BitWriter::new();
            for (value, width) in [
                (F_SOCKETED, 32),
                (100, 10),
                (mode, 3),
                (body, 4),
                (0, 4),
                (0, 4),
                (0, 3),
                (u32::from_le_bytes(*b"swd "), 32),
                (children, 3),
                (0x78563412, 32),
                (15, 7),
                (Q_NORMAL, 4),
                (0, 1),
                (0, 1),
                (0, 1),
                (1, 5),
                (2, 3),
                (0x1ff, 9),
            ] {
                bits.write(value, width);
            }
            let mut record = b"JM".to_vec();
            record.extend(bits.into_bytes());
            record
        };
        let mut bits = BitWriter::new();
        pack_item_prefix(&mut bits, F_COMPACT, MODE_SOCKETED, *b"aux ");
        for (value, width) in [(0, 1), (1337, 12), (4, 3), (0, 1)] {
            bits.write(value, width);
        }
        let mut leaf = b"JM".to_vec();
        leaf.extend(bits.into_bytes());
        *leaf.last_mut().unwrap() |= 0xe0;

        let primary = weapon(MODE_EQUIP, 4, 2);
        let nested = weapon(MODE_SOCKETED, 0, 1);
        let swap = weapon(MODE_EQUIP, 0x0b, 0);
        let start = crate::save_header::HEADER_LEN;
        let mut bytes = vec![0; start];
        bytes.extend(b"JM\x02\0");
        for record in [&primary, &nested, &leaf, &leaf, &swap] {
            bytes.extend_from_slice(record);
        }
        let corpse_head = *b"JMraw corpse";
        bytes.extend(b"JM\x01\0");
        bytes.extend(corpse_head);
        bytes.extend(b"JM\x01\0");
        bytes.extend(&swap);
        bytes.extend(b"jfkf\0opaque");

        assert_lists_round_trip(&bytes, start, true, &tables);
        let saved = read_validated_player_items(&bytes, start, &tables).unwrap();
        assert_eq!(saved.inventory, 335..437);
        assert_eq!(saved.corpse, 437..479);
        assert_eq!(&bytes[441..453], &corpse_head);
        assert_eq!(
            saved.records.iter().map(|record| record.parent).collect::<Vec<_>>(),
            [None, Some(0), Some(1), Some(0), None],
        );
        assert_eq!(
            saved.records.iter().map(|record| record.bytes.clone()).collect::<Vec<_>>(),
            [339..361, 361..383, 383..399, 399..415, 415..437],
        );
        for (record, original) in saved.records.iter().zip([&primary, &nested, &leaf, &leaf, &swap]) {
            assert_eq!(&bytes[record.bytes.clone()], original.as_slice());
            assert!(record.item.socketed.is_empty());
        }
        assert_eq!(bytes[398] & 0xe0, 0xe0);
        assert_eq!(saved.records[0].item.body_loc, 4);
        assert_eq!(saved.records[4].item.body_loc, 0x0b);
        for (index, used) in [(0, 2), (1, 1), (4, 0)] {
            let ext = saved.records[index].item.ext.as_ref().unwrap();
            assert_eq!(ext.seed, 0x78563412);
            assert_eq!(ext.sockets, Some(2));
            assert_eq!(ext.n_socketed, used);
        }
        assert_eq!(saved.records[2].item.gold, Some((0, 1337)));
        assert_eq!(validate_inventory_and_corpse(&bytes, start, &tables), Ok(479));
        assert_eq!(validate_expansion_tail(&bytes, saved.corpse.end, &tables), Ok(484));
        assert_eq!(&bytes[484..], b"opaque");

        for end in start..saved.corpse.end {
            let prefix = &bytes[..end];
            assert_eq!(
                read_validated_player_items(prefix, start, &tables).unwrap_err(),
                validate_inventory_and_corpse(prefix, start, &tables).unwrap_err(),
                "prefix ending at {end}"
            );
        }
        bytes[saved.corpse.start + 2] = 2;
        assert_eq!(
            read_validated_player_items(&bytes, start, &tables).unwrap_err(),
            ItemSectionError::Corpse("count: not valid (max) at byte 441".into()),
        );
        bytes[start] = b'X';
        assert_eq!(
            read_validated_player_items(&bytes, start, &tables).unwrap_err(),
            ItemSectionError::Inventory("magic: unexpected contents at byte 337".into()),
        );
    }

    #[test]
    fn round_trips_equipped_corpse_item_before_expansion_tail() {
        use d2_items::item_codec::{F_IDENTIFIED, F_JUSTSAVED, MODE_EQUIP, Quality};

        let tables = ItemSaveTables::from_tables(
            &Table::parse(
                "itemstatcost.txt",
                b"ID\tStat\tSave Bits\tSave Add\tSave Param Bits\n\
                  72\tdurability\t9\t0\t0\n73\tmaxdurability\t8\t0\t0\n",
            ),
            &Table::parse("itemtypes.txt", b"Code\tEquiv1\nswor\tmele\nmele\tweap\n"),
            &Table::parse("weapons.txt", b"name\tcode\ttype\nShort Sword\tssd\tswor\n"),
            &Table::parse("armor.txt", b"name\tcode\ttype\n"),
            &Table::parse("misc.txt", b"name\tcode\ttype\n"),
        )
        .unwrap();
        // The v96 record for an identified, equipped normal weapon with no sockets.
        let mut bits = BitWriter::new();
        for (value, width) in [
            (F_IDENTIFIED | F_JUSTSAVED, 32),
            (101, 10),
            (MODE_EQUIP, 3),
            (4, 4), // Right arm
            (0, 4),
            (0, 4),
            (0, 3), // No storage page
            (u32::from_le_bytes(*b"ssd "), 32),
            (0, 3), // Socketed children
            (0x1234_5678, 32),
            (3, 7),
            (Q_NORMAL, 4),
            (0, 1), // Alternate graphics
            (0, 1), // Automod
            (0, 1), // Realm item data
            (24, 8),
            (19, 9),
            (0x1ff, 9), // End of the property list
        ] {
            bits.write(value, width);
        }

        // The corpse block follows the player list and contains its own item list.
        let corpse_header = [0, 0, 0, 0, 11, 0, 0, 0, 22, 0, 0, 0];
        let mut bytes = b"JM\0\0JM\x01\0".to_vec();
        bytes.extend_from_slice(&corpse_header);
        bytes.extend_from_slice(b"JM\x01\0JM");
        bytes.extend(bits.into_bytes());
        bytes.extend_from_slice(b"jfkf\0");

        assert_eq!(validate_inventory_and_corpse(&bytes, 0, &tables), Ok(47));
        // The hireling load reads the identity from the save header: behind an empty header
        // (no identity) the golem block follows 'jf' directly.
        let (with_header, start) = expansion_tail_save(&bytes[47..]);
        assert_eq!(
            validate_expansion_tail(&with_header, start, &tables),
            Ok(start + 5)
        );

        assert_lists_round_trip(&bytes, 0, true, &tables);
        let mut cursor = 0;
        assert!(
            read_item_list(&bytes, &mut cursor, &tables)
                .unwrap()
                .is_empty()
        );
        assert_eq!(cursor, 4);
        let corpses = read_corpse_list(&bytes, &mut cursor, &tables).unwrap();
        let [corpse] = corpses.as_slice() else {
            panic!("expected one corpse")
        };
        let [item] = corpse.items.as_slice() else {
            panic!("expected one corpse item")
        };
        assert_eq!(corpse.head, corpse_header);
        assert_eq!(
            (item.code, item.format, item.mode, item.body_loc),
            (*b"ssd ", 101, MODE_EQUIP, 4)
        );
        let extended = item.ext.as_ref().unwrap();
        assert!(matches!(&extended.quality, Quality::Normal(_)));
        assert_eq!((extended.max_dur, extended.cur_dur), (Some(24), Some(19)));
        assert_eq!(cursor, 47);
        assert_eq!(&bytes[cursor..], b"jfkf\0");

        let mut encoded = Vec::new();
        write_item(&mut encoded, item, &tables).unwrap();
        assert_eq!(encoded, bytes[24..47]);
    }

    #[test]
    fn attributes_invalid_headers_and_preserves_multiple_corpses_in_editor() {
        let tables = tables();
        let mut bytes = b"JM\0\0JM\x02\0".to_vec();
        for marker in [1, 2] {
            bytes.extend([marker; 12]);
            bytes.extend(b"JM\0\0");
        }
        assert_lists_round_trip(&bytes, 0, false, &tables);
        let mut cursor = 4;
        let corpses = read_corpse_list(&bytes, &mut cursor, &tables).unwrap();
        assert_eq!(corpses[0].head, [1; 12]);
        assert_eq!(corpses[1].head, [2; 12]);
        assert_eq!(cursor, bytes.len());
        assert!(matches!(
            validate_inventory_and_corpse(&bytes, 0, &tables),
            Err(ItemSectionError::Corpse(_))
        ));
        assert!(matches!(
            validate_inventory_and_corpse(&bytes[..2], 0, &tables),
            Err(ItemSectionError::Inventory(_))
        ));
        assert!(matches!(
            validate_inventory_and_corpse(&bytes[..6], 0, &tables),
            Err(ItemSectionError::Corpse(_))
        ));
        let empty = b"JM\0\0JM\0\0";
        assert_eq!(validate_inventory_and_corpse(empty, 0, &tables), Ok(8));
        assert_eq!(
            read_validated_player_items(empty, 0, &tables),
            Ok(SavedPlayerItems {
                records: Vec::new(),
                inventory: 0..4,
                corpse: 4..8,
            })
        );
    }

    /// A classic save: every item carries item format 2 and the file ends after the corpse block. Bytes that look
    /// like an expansion tail stay in `trailing`, and the item model re-encodes each record byte-exact.
    #[test]
    fn a_classic_save_reads_format_2_items_and_no_expansion_tail() {
        use d2_items::item_codec::{Extended, F_IDENTIFIED, F_PERSONALIZED, MODE_EQUIP, NormalData, Quality};

        const CLASSIC: u32 = 2;
        let tables = tables();
        let t = save_tables(&tables);
        let item = |flags: u32, code: &[u8; 4], ext: Option<Extended>| Item {
            flags,
            format: CLASSIC,
            mode: MODE_STORED,
            ground: None,
            body_loc: 0,
            x: 1,
            y: 2,
            page: 1,
            ear: None,
            code: *code,
            gold: None,
            quest_diff: None,
            name: None,
            realm: None,
            ext,
            socketed: Vec::new(),
        };
        let ext = |quality: Quality, lists: Vec<Vec<Stat>>, durability: Option<(i64, i64)>| Extended {
            n_socketed: 0,
            seed: 0x1234_5678,
            ilvl: 12,
            quality,
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability.map(|(max, _)| max),
            cur_dur: durability.map(|(_, current)| current),
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists,
        };
        let stat = |id, param, value| Stat { id, param, value };

        // A socketed sword with a socket filler, a magic sword with stats, a personalized set sword with one set
        // list, a rare sword and a compact quest item.
        let mut socketed = item(F_IDENTIFIED | F_SOCKETED, b"swd ", Some(ext(Quality::Normal(NormalData::default()), vec![vec![]], Some((20, 18)))));
        socketed.mode = MODE_EQUIP;
        socketed.body_loc = 4;
        socketed.page = 0;
        let sockets = socketed.ext.as_mut().unwrap();
        sockets.n_socketed = 1;
        sockets.sockets = Some(2);
        let mut filler = item(F_IDENTIFIED, b"tok ", Some(ext(Quality::Normal(NormalData::default()), vec![vec![stat(33, 3, 7)]], None)));
        filler.mode = MODE_SOCKETED;
        filler.page = 0;
        socketed.socketed.push(filler);
        let magic = item(F_IDENTIFIED, b"swd ", Some(ext(Quality::Magic { prefix: 5, suffix: 9 }, vec![vec![stat(17, 0, 10), stat(18, 0, 12), stat(33, 1, 4)]], Some((25, 3)))));
        let mut set = item(F_IDENTIFIED | F_PERSONALIZED, b"swd ", Some(ext(Quality::Set(3), vec![vec![stat(33, 2, 1)], vec![stat(33, 2, 2)]], Some((30, 1)))));
        set.ext.as_mut().unwrap().set_mask = Some(1);
        set.name = Some(b"Classic".to_vec());
        let rare = item(F_IDENTIFIED, b"swd ", Some(ext(Quality::Rare { name1: 4, name2: 6, affixes: [Some(1), None, Some(2), None, None, Some(3)] }, vec![vec![]], Some((10, 10)))));
        let mut quest = item(F_IDENTIFIED | F_COMPACT, b"qst ", None);
        quest.quest_diff = Some(2);
        let player = [socketed, magic, set, rare, quest];
        let mut corpse_item = item(F_IDENTIFIED | F_COMPACT, b"xqz ", None);
        corpse_item.mode = MODE_EQUIP;

        let mut bytes = append_fixture(false);
        let start = CountedCharacterSections::parse(&bytes, |_| None).unwrap().items_offset;
        bytes.truncate(start);
        bytes.extend_from_slice(b"JM");
        bytes.extend_from_slice(&(player.len() as u16).to_le_bytes());
        for it in &player {
            write_item(&mut bytes, it, &tables).unwrap();
        }
        let corpse_start = bytes.len();
        bytes.extend_from_slice(b"JM\x01\0");
        bytes.extend_from_slice(&[0x11; 12]);
        bytes.extend_from_slice(b"JM\x01\0");
        write_item(&mut bytes, &corpse_item, &tables).unwrap();
        let corpse_end = bytes.len();
        bytes.extend_from_slice(b"jfkf\0");
        seal_fixture(&mut bytes);
        assert_eq!(bytes[36] & 0x20, 0, "a classic header");

        let p = item_section_params(&bytes).unwrap();
        assert_eq!((p.mercenary, p.expansion), (false, false));
        let sections = read_item_sections(&bytes, start, &tables).unwrap();
        assert!(sections.tail.is_none(), "a classic save has no expansion sections");
        assert_eq!(sections.trailing, b"jfkf\0");
        assert_eq!(sections.encode(&t).unwrap(), &bytes[start..]);
        assert_lists_round_trip(&bytes, start, false, &tables);
        for record in &sections.player.items {
            assert_eq!(record.item.format, CLASSIC as u16);
        }

        let saved = read_validated_player_items(&bytes, start, &tables).unwrap();
        assert_eq!((saved.inventory.clone(), saved.corpse.clone()), (start..corpse_start, corpse_start..corpse_end));
        assert_eq!(saved.records.len(), 6);
        let mut roots = player.iter().flat_map(|root| std::iter::once(root).chain(&root.socketed));
        for record in &saved.records {
            let mut expected = roots.next().unwrap().clone();
            expected.socketed.clear();
            assert_eq!(record.item, expected);
            let mut written = Vec::new();
            write_item(&mut written, &record.item, &tables).unwrap();
            assert_eq!(written, bytes[record.bytes.clone()]);
        }
        let mut pos = start;
        assert_eq!(read_item_list(&bytes, &mut pos, &tables).unwrap(), player);
        let corpses = read_corpse_list(&bytes, &mut pos, &tables).unwrap();
        assert_eq!((pos, corpses.len(), corpses[0].items.as_slice()), (corpse_end, 1, std::slice::from_ref(&corpse_item)));

        // The record reader: the same tree, the item models and the byte range of every record.
        let records = read_item_section_records(&bytes, start, &p, &tables).unwrap();
        assert_eq!(records.layout, sections);
        assert_eq!((records.player.bytes.clone(), records.corpse_block.clone(), records.end), (start..corpse_start, corpse_start..corpse_end, corpse_end));
        assert_eq!(records.player.roots.iter().map(ItemRecordTree::tree).collect::<Vec<_>>(), player);
        let flat: Vec<_> = records.player.roots.iter().flat_map(ItemRecordTree::records).collect();
        assert_eq!(flat.len(), saved.records.len());
        for (record, saved) in flat.iter().zip(&saved.records) {
            assert_eq!((&record.item, &record.bytes), (&saved.item, &saved.bytes));
        }
        assert_eq!(records.player.roots[0].span(), records.player.roots[0].bytes.start..records.player.roots[0].socketed[0].bytes.end);
        let [corpse] = records.corpses.as_slice() else { panic!("one corpse") };
        assert_eq!((corpse.unknown, corpse.x, corpse.y), (0x1111_1111, 0x1111_1111, 0x1111_1111));
        assert_eq!(corpse.items.bytes, corpse_start + 16..corpse_end);
        assert_eq!(corpse.items.roots[0].tree(), corpse_item);
        assert_eq!((records.mercenary.clone(), records.golem.clone()), (None, None));
        assert_eq!(read_item_list_records(&bytes, start, &tables).unwrap(), records.player);

        // Read as an expansion save, the same bytes after the corpse block are a mercenary marker without a list
        // and a golem section without an item.
        let expansion = lists::Params { mercenary: false, expansion: true };
        let records = read_item_section_records(&bytes, start, &expansion, &tables).unwrap();
        assert!(records.layout.tail.is_some() && records.layout.trailing.is_empty());
        assert_eq!((records.mercenary, records.golem, records.end), (None, None, bytes.len()));
    }

    /// The record reader on an expansion save with a mercenary list, a golem item and trailing bytes.
    #[test]
    fn records_of_the_mercenary_list_and_the_golem_item() {
        use d2_items::item_codec::{Extended, NormalData, Quality};

        let tables = tables();
        let sword = |seed: u32, socketed: Vec<Item>| Item {
            flags: F_IDENTIFIED | if socketed.is_empty() { 0 } else { F_SOCKETED },
            format: 101,
            mode: MODE_STORED,
            ground: None,
            body_loc: 0,
            x: 0,
            y: 0,
            page: 1,
            ear: None,
            code: *b"swd ",
            gold: None,
            quest_diff: None,
            name: None,
            realm: None,
            ext: Some(Extended {
                n_socketed: socketed.len() as u32,
                seed,
                ilvl: 30,
                quality: Quality::Normal(NormalData::default()),
                gfx: None,
                auto_affix: None,
                runeword: None,
                defense: None,
                max_dur: Some(12),
                cur_dur: Some(9),
                gold: None,
                quantity: None,
                sockets: (!socketed.is_empty()).then_some(1),
                set_mask: None,
                lists: vec![vec![Stat { id: 33, param: 1, value: 2 }]],
            }),
            socketed,
        };
        let mut filler = sword(7, Vec::new());
        filler.mode = MODE_SOCKETED;
        filler.page = 0;
        let golem = sword(5, vec![filler]);
        let merc = [sword(1, Vec::new()), sword(2, Vec::new())];

        let mut bytes = append_fixture(true);
        bytes[0xb3] = 1; // A hireling identity: a nonzero seed.
        let start = CountedCharacterSections::parse(&bytes, |_| None).unwrap().items_offset;
        let corpse_end = bytes.len() - b"jfkf\0\xa5".len();
        bytes.truncate(corpse_end);
        bytes.extend_from_slice(b"jfJM\x02\0");
        for item in &merc {
            write_item(&mut bytes, item, &tables).unwrap();
        }
        let golem_at = bytes.len() + 3;
        bytes.extend_from_slice(b"kf\x01");
        write_item(&mut bytes, &golem, &tables).unwrap();
        let end = bytes.len();
        bytes.push(0xa5);
        seal_fixture(&mut bytes);

        let p = item_section_params(&bytes).unwrap();
        assert_eq!((p.mercenary, p.expansion), (true, true));
        let records = read_item_section_records(&bytes, start, &p, &tables).unwrap();
        assert_eq!(records.layout, read_item_sections(&bytes, start, &tables).unwrap());
        assert_eq!(records.layout.trailing, [0xa5]);
        assert_eq!((records.corpse_block.end, records.end), (corpse_end, end));
        let mercenary = records.mercenary.unwrap();
        assert_eq!(mercenary.bytes, corpse_end + 2..golem_at - 3);
        assert_eq!(mercenary.roots.iter().map(ItemRecordTree::tree).collect::<Vec<_>>(), merc);
        let golem_records = records.golem.unwrap();
        assert_eq!((golem_records.tree(), golem_records.span()), (golem, golem_at..end));
        for record in golem_records.records().into_iter().chain(mercenary.roots.iter().flat_map(ItemRecordTree::records)) {
            let mut written = Vec::new();
            write_item(&mut written, &record.item, &tables).unwrap();
            assert_eq!(written, bytes[record.bytes.clone()]);
        }
        assert_eq!(validate_expansion_tail(&bytes, corpse_end, &tables), Ok(end));
    }
}
