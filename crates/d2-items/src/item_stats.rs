//! The stat lists of an identified complete item (D2GS 0x9C / 0x9D item bitstream), decoded with the itemstatcost.txt
//! save columns of the SERVER that wrote it. `items.rs` stops at the first stat list
//! ([`crate::items::ItemTail::stats_bit`]); this module continues from that bit. It does no I/O and reads no file:
//! the caller passes the installed rows as [`StatDefs`] (`d2r_assets::item_catalog::ItemCatalog::stat_defs`, mapped
//! by the client), overlaid with the server's columns ([`StatDefs::with_server_columns`], [`parse_itemstatcost`]) when
//! the server is a classic 1.14d one.
//!
//! Format:
//! - Writer, client form (sent for identified items): after the
//!   5-bit set list mask (set quality; read by `items.rs`), the base list, then one list per set mask bit in bit
//!   order, then the runeword list (flag `RUNEWORD`). Every list ends with stat id
//!   511 (9 bits). Each stat whose `Save Bits` is not 0 and whose value is not 0: the 9-bit stat id, then the
//!   `Save Param Bits` param (when above 0), then `value >> ValShift` plus `Save Add` in `Save Bits` bits.
//! - Compound fields, written by stat id with no param (and read the same way):
//!   17 `item_maxdamage_percent` + 18 `item_mindamage_percent`; 48 `firemindam` + 49
//!   `firemaxdam`; 50 `lightmindam` + 51 `lightmaxdam`; 52 `magicmindam` + 53 `magicmaxdam`; 54 `coldmindam` + 55
//!   `coldmaxdam` + 56 `coldlength`; 57 `poisonmindam` + 58 `poisonmaxdam` + 59 `poisonlength`. A companion sent
//!   alone (its lead was 0) is an ordinary stat. The installed rows must carry these names, else the field is not a
//!   known definition and decoding stops.
//! - Reader: `value = (read(Save Bits) - Save Add) << ValShift`.
//!   The save field is unsigned; a negative value exists only through `Save Add` (installed resistances: 9 bits, add
//!   200). The `Signed` column is the stat-message encoding and is not applied here.
//! - Reader stops: a stat id without an itemstatcost row ends the list there (the stream is then out of step), and
//!   stat id 0 right after stat id 0 is an error. Both stop this decoder.
//! - Format: the 10-bit item format field (2 for a classic item, 101 for an expansion item) selects no layout;
//!   every format is read alike.
//!
//! The lists are read through the generated `stat_list` layout ([`crate::layout::item`]) with the columns of
//! [`StatDefs`]; the checks below run on what it read.
//!
//! Policy (unknown = never guessed):
//! - A list is `complete` only when its 511 arrived. The list being read when decoding stops keeps the stats read so
//!   far as an INCOMPLETE PREFIX; [`ItemStats::list`] and [`ItemStats::sum`] never return it, and no later list is
//!   decoded. [`ItemStats::end_bit`] (the item's end, after the last 511) exists only when every list is complete.
//! - A stat without a row, with `Save Bits` 0 (the writer never sends it), a width above 32 bits, a set item with a
//!   runeword (writer and reader disagree on where that list goes), or a compound whose installed names differ
//!   stops decoding.
//! - The param is kept raw. Skill-packed params (`Encode` 1-3: skill id and level, charges) are not split here.
//! - `value` is the stat in save units (`value >> ValShift` as written); [`ItemStat::internal`] shifts it back.
//!
//! Totals: an item's base and runeword lists always apply to its owner; a set list applies only with that set
//! bonus active (not known here). A character total also holds the base stats, skills, auras and states, so a sum
//! of item lists alone is never a total (see `d2r_ui1192::character_panel::resistance`).

use crate::items::{ItemBits, ItemFlags};
use crate::layout::item as l;
use d2_bits::{ErrorKind, Reader, Stop};
use d2_tables::{BaseColumns, SaveTables, StatColumn, StatColumns};
use std::collections::BTreeMap;

/// Stat id that ends a stat list.
pub const STAT_LIST_END: u16 = 511;
/// Stat id width.
pub const STAT_ID_BITS: usize = 9;
/// Set list mask bits.
pub const SET_LISTS: u8 = 5;

/// Compound fields: the lead stat with its installed name, then its companions in wire order.
const COMPOUNDS: [(u16, &str, &[(u16, &str)]); 6] = [
    (17, "item_maxdamage_percent", &[(18, "item_mindamage_percent")]),
    (48, "firemindam", &[(49, "firemaxdam")]),
    (50, "lightmindam", &[(51, "lightmaxdam")]),
    (52, "magicmindam", &[(53, "magicmaxdam")]),
    (54, "coldmindam", &[(55, "coldmaxdam"), (56, "coldlength")]),
    (57, "poisonmindam", &[(58, "poisonmaxdam"), (59, "poisonlength")]),
];

/// One installed itemstatcost.txt row's save columns.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct StatDef {
    /// `Stat`
    pub name: String,
    /// `Save Bits`; 0 = not saved (blank cell: the writer never sends the stat).
    pub save_bits: u8,
    /// `Save Add` (blank = 0).
    pub save_add: i64,
    /// `Save Param Bits` (blank = 0).
    pub param_bits: u8,
    /// `ValShift` (blank = 0).
    pub val_shift: u8,
}

/// The installed itemstatcost.txt rows by stat id.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StatDefs {
    defs: BTreeMap<u16, StatDef>,
}

impl StatDefs {
    pub fn new(defs: impl IntoIterator<Item = (u16, StatDef)>) -> Self {
        Self { defs: defs.into_iter().collect() }
    }

    pub fn get(&self, id: u16) -> Option<&StatDef> {
        self.defs.get(&id)
    }

    pub fn len(&self) -> usize {
        self.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

/// Server save columns. The item bitstream carries the save columns of the itemstatcost.txt the SERVER runs, not
/// the installed client's. A classic 1.14d server writes the 1.14d columns; the installed D2R 3.3 table
/// widened several of them (resistances: 1.14d `Save Bits` 8 / `Save Add` 50, installed 3.3 9 / 200), so an item
/// read with the installed columns goes out of step at its first such stat.
/// Use [`StatDefs::with_server_columns`]
/// with the server's table: for a classic 1.14d server, its 1.14d itemstatcost.txt (read on the host from the
/// classic game archives; never committed); for a D2R-native server, the installed rows unchanged.
impl StatDefs {
    /// The installed rows with the wire columns (`Save Bits`, `Save Add`, `Save Param Bits`, `ValShift`) of
    /// `server` for every id both tables have. Names stay the installed ones (the compound check reads them). An id
    /// only in `server` is added; an installed id the server table lacks is kept unchanged (that server never sends
    /// it).
    pub fn with_server_columns(&self, server: &StatDefs) -> StatDefs {
        let mut defs = self.defs.clone();
        for (&id, s) in &server.defs {
            let d = defs.entry(id).or_insert_with(|| s.clone());
            d.save_bits = s.save_bits;
            d.save_add = s.save_add;
            d.param_bits = s.param_bits;
            d.val_shift = s.val_shift;
        }
        StatDefs { defs }
    }

    /// The `Save Bits` / `Save Add` pair of `id` as [`crate::items::TailLayout`] takes it (armor class, durability,
    /// maximum durability and sockets are read before the stat lists with these columns). `None` for an unknown id
    /// or a negative `Save Add`.
    pub fn save_width(&self, id: u16) -> Option<crate::items::SaveWidth> {
        let d = self.defs.get(&id)?;
        Some(crate::items::SaveWidth { bits: d.save_bits, add: u32::try_from(d.save_add).ok()? })
    }

    /// The ids in ascending order.
    pub fn ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.defs.keys().copied()
    }
}

/// Parses the save columns of a tab-separated itemstatcost.txt by exact header name, ignoring the 1.09 columns.
/// Classic tables use the explicit `ID` and skip rows without a numeric id. D2R tables use zero-based record
/// numbers, excluding empty lines and `Expansion` markers. The `*ID` comment can repeat or be blank.
/// Blank numeric save cells are zero. Other non-numeric save cells are errors.
pub fn parse_itemstatcost(text: &str) -> Result<StatDefs, String> {
    let mut lines = text.lines().map(|l| l.strip_suffix('\r').unwrap_or(l));
    let header: Vec<&str> = lines.next().ok_or("itemstatcost.txt is empty")?.split('\t').collect();
    let col = |name: &str| -> Result<usize, String> {
        header.iter().position(|&h| h == name).ok_or_else(|| format!("itemstatcost.txt has no column {name}"))
    };
    let stat = col("Stat")?;
    let explicit_id = header.iter().position(|&h| h == "ID");
    if explicit_id.is_none() && !header.contains(&"*ID") {
        return Err("itemstatcost.txt has no column ID / *ID".into());
    }
    let (bits, add, param, shift) = (col("Save Bits")?, col("Save Add")?, col("Save Param Bits")?, col("ValShift")?);
    let mut defs = BTreeMap::new();
    for (n, line) in lines.enumerate() {
        let cells: Vec<&str> = line.split('\t').collect();
        if line.is_empty() || cells.first() == Some(&"Expansion") {
            continue;
        }
        let cell = |i: usize| cells.get(i).map_or("", |c| c.trim());
        let row_id = if let Some(id) = explicit_id {
            let Ok(id) = cell(id).parse::<u16>() else { continue };
            id
        } else {
            if defs.len() >= usize::from(STAT_LIST_END) {
                return Err("itemstatcost.txt: stat id 511 is the end of a stat list".into());
            }
            defs.len() as u16
        };
        let num = |i: usize, what: &str| -> Result<i64, String> {
            match cell(i) {
                "" => Ok(0),
                c => c.parse::<i64>().map_err(|_| format!("itemstatcost.txt row {} (id {row_id}): {what} {c:?} is not a number", n + 2)),
            }
        };
        let small = |i: usize, what: &str| -> Result<u8, String> {
            u8::try_from(num(i, what)?).map_err(|_| format!("itemstatcost.txt row {} (id {row_id}): {what} out of range", n + 2))
        };
        let def = StatDef {
            name: cell(stat).to_owned(),
            save_bits: small(bits, "Save Bits")?,
            save_add: num(add, "Save Add")?,
            param_bits: small(param, "Save Param Bits")?,
            val_shift: small(shift, "ValShift")?,
        };
        defs.insert(row_id, def);
    }
    Ok(StatDefs { defs })
}

/// Which stat list of the item.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum StatListKind {
    /// Always applies.
    Base,
    /// Set mask bit 0..5: applies with that set bonus active.
    Set(u8),
    /// Flag `RUNEWORD`: always applies.
    Runeword,
}

/// One decoded stat.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ItemStat {
    pub id: u16,
    /// The raw `Save Param Bits` value; 0 for a stat without param bits and for compound companions.
    pub param: u32,
    /// Save units: the wire value minus `Save Add`.
    pub value: i64,
    /// The row's `ValShift`.
    pub val_shift: u8,
}

impl ItemStat {
    /// The stat list value (`value << ValShift`, the reader's stored value).
    pub fn internal(&self) -> i64 {
        self.value << self.val_shift
    }
}

/// One stat list.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct StatList {
    pub kind: StatListKind,
    pub stats: Vec<ItemStat>,
    /// False: decoding stopped inside this list ([`ItemStats::stop`]); `stats` is only a prefix.
    pub complete: bool,
}

/// Why decoding stopped before the end of the item.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StatStop {
    /// The item bits have no decoded stat list start (not identified, compact, or the tail was not decoded).
    NoStatLists,
    /// A set item with a runeword: writer and reader disagree on the runeword list's position.
    SetRuneword,
    /// The bitstream ended inside the named field of `stat` (None: inside a stat id).
    Truncated { stat: Option<u16>, field: &'static str },
    /// A stat id without an installed row.
    UnknownStat(u16),
    /// A stat whose installed `Save Bits` is 0: the writer never sends it.
    NotSaved(u16),
    /// A width above 32 bits for this stat.
    Width(u16),
    /// A compound field whose installed row is missing or named differently.
    Compound { stat: u16, expected: &'static str },
    /// Stat id 0 right after stat id 0 (the reader's error).
    RepeatedZero,
}

/// The decoded stat lists of one item.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct ItemStats {
    /// In wire order; the last one is incomplete when `stop` is set.
    pub lists: Vec<StatList>,
    pub stop: Option<StatStop>,
    /// Bit offset after the last 511: the end of the item. Only when every list is complete.
    pub end_bit: Option<usize>,
    /// Bits of the stream after [`Self::end_bit`] (byte padding is below 8).
    pub trailing_bits: Option<usize>,
}

impl ItemStats {
    /// Every list arrived complete.
    pub fn complete(&self) -> bool {
        self.stop.is_none() && self.end_bit.is_some()
    }

    /// The list of `kind` when it arrived complete; None when it is absent or incomplete.
    pub fn list(&self, kind: StatListKind) -> Option<&StatList> {
        self.lists.iter().find(|l| l.kind == kind && l.complete)
    }

    /// The value (save units) of `id` with `param` in the complete list of `kind`: Some(0) when the complete list
    /// does not carry it (the writer drops zero values), None when that list is absent or incomplete.
    pub fn sum(&self, kind: StatListKind, id: u16, param: u32) -> Option<i64> {
        let list = self.list(kind)?;
        Some(list.stats.iter().filter(|s| s.id == id && s.param == param).map(|s| s.value).sum())
    }

    /// Whatever follows the item end is byte padding only (fewer than 8 bits). None before the end was reached.
    pub fn padding_only(&self) -> Option<bool> {
        self.trailing_bits.map(|bits| bits < 8)
    }
}

/// Decodes the stat lists of `bits` (module doc): the start, set list mask and `RUNEWORD` flag come from the item
/// decoder's own fields.
pub fn decode_item_stats(bits: &ItemBits, defs: &StatDefs) -> ItemStats {
    let Some(tail) = bits.tail.filter(|t| t.stop.is_none()) else { return stopped(StatStop::NoStatLists) };
    let (Some(start), Some(flags)) = (tail.stats_bit, bits.flags) else { return stopped(StatStop::NoStatLists) };
    let set_mask = tail.set_lists.value().unwrap_or(0);
    decode_stat_lists(&bits.stream, start, set_mask, flags.has(ItemFlags::RUNEWORD), defs)
}

/// Decodes the stat lists starting at bit `start` of `stream` (after the set list mask).
pub fn decode_stat_lists(stream: &[u8], start: usize, set_mask: u8, runeword: bool, defs: &StatDefs) -> ItemStats {
    let set_mask = set_mask & ((1 << SET_LISTS) - 1);
    if set_mask != 0 && runeword {
        return stopped(StatStop::SetRuneword);
    }
    let mut kinds = vec![StatListKind::Base];
    kinds.extend((0..SET_LISTS).filter(|i| set_mask & (1 << i) != 0).map(StatListKind::Set));
    if runeword {
        kinds.push(StatListKind::Runeword);
    }
    let mut r = Reader::new(stream);
    let mut out = ItemStats::default();
    let at_start = start <= stream.len() * 8 && skip(&mut r, start).is_ok();
    for kind in kinds {
        let mut list = StatList { kind, stats: Vec::new(), complete: false };
        let result = if at_start {
            let (read, stop) = l::StatList::read_partial(&mut r, &CLIENT, &DefTables(defs));
            read_list(&read.stats, stop.as_ref(), defs, &mut list.stats)
        } else {
            Err(StatStop::Truncated { stat: None, field: "stat id" })
        };
        list.complete = result.is_ok();
        out.lists.push(list);
        if let Err(stop) = result {
            out.stop = Some(stop);
            return out;
        }
    }
    out.end_bit = Some(r.bit_pos());
    out.trailing_bits = Some((stream.len() * 8).saturating_sub(r.bit_pos()));
    out
}

fn stopped(stop: StatStop) -> ItemStats {
    ItemStats { stop: Some(stop), ..ItemStats::default() }
}

/// The client form of the generated layout (the stat lists read the same in both forms).
const CLIENT: l::Params = l::Params { server: false };

/// Moves the reader `bits` bits on.
fn skip(r: &mut Reader, mut bits: usize) -> Result<(), d2_bits::Error> {
    while bits > 0 {
        let n = bits.min(32);
        r.bits(n as u32)?;
        bits -= n;
    }
    Ok(())
}

/// The save columns of [`StatDefs`] as the generated reader asks for them. A column the decoder does not read
/// with (no row, `Save Bits` 0, a width above 32 bits) is unknown, so the reader stops at that stat and
/// [`read_list`] tells why.
struct DefTables<'a>(&'a StatDefs);

impl SaveTables for DefTables<'_> {
    fn base(&self, _: [u8; 4]) -> Option<BaseColumns> {
        None
    }

    fn stat(&self, _: u16) -> Option<StatColumns> {
        None
    }

    fn stat_column(&self, id: u16, column: StatColumn) -> Option<i64> {
        let d = self.0.get(id)?;
        match column {
            StatColumn::SaveParamBits => (d.save_bits != 0 && d.param_bits <= 32).then_some(i64::from(d.param_bits)),
            StatColumn::SaveBits => (d.save_bits <= 32 && d.val_shift <= 32).then_some(i64::from(d.save_bits)),
            _ => None,
        }
    }
}

/// One list as the generated reader read it, up to its 511 or its `stop`, checked against `defs` stat by stat.
fn read_list(read: &[l::Stat], stop: Option<&Stop>, defs: &StatDefs, stats: &mut Vec<ItemStat>) -> Result<(), StatStop> {
    // The field the reader stopped in (in the last stat it kept), and whether the stream ended there.
    let failed = stop.map(|s| (s.fields().last().copied().unwrap_or("id"), s.error.kind == ErrorKind::Eof));
    let mut last: Option<u16> = None;
    for (i, s) in read.iter().enumerate() {
        let cut = if i + 1 == read.len() { failed } else { None };
        if cut.is_some_and(|(field, _)| field == "id") {
            return Err(StatStop::Truncated { stat: None, field: "stat id" });
        }
        if s.id == STAT_LIST_END {
            return Ok(());
        }
        if s.id == 0 && last == Some(0) {
            return Err(StatStop::RepeatedZero);
        }
        last = Some(s.id);
        // A stopped value: the stream ended in it, or its width is not a readable one.
        let value_stop = |id: u16, eof: bool| if eof { StatStop::Truncated { stat: Some(id), field: "value" } } else { StatStop::Width(id) };
        if let Some(&(_, lead_name, companions)) = COMPOUNDS.iter().find(|(lead, _, _)| *lead == s.id) {
            let parts = std::iter::once((s.id, lead_name)).chain(companions.iter().copied());
            for ((id, name), (field, value)) in parts.zip([("value", s.value), ("value2", s.value2), ("value3", s.value3)]) {
                let def = compound_def(defs, id, name)?;
                if let Some((_, eof)) = cut.filter(|(f, _)| *f == field) {
                    return Err(value_stop(id, eof));
                }
                stats.push(item_stat(id, def, 0, value));
            }
            continue;
        }
        let def = defs.get(s.id).ok_or(StatStop::UnknownStat(s.id))?;
        if def.save_bits == 0 {
            return Err(StatStop::NotSaved(s.id));
        }
        if def.param_bits > 32 {
            return Err(StatStop::Width(s.id));
        }
        match cut {
            Some(("param", _)) => return Err(StatStop::Truncated { stat: Some(s.id), field: "param" }),
            Some((_, eof)) => return Err(value_stop(s.id, eof)),
            None => {}
        }
        stats.push(item_stat(s.id, def, s.param.unwrap_or(0) as u32, s.value));
    }
    // Only a stop leaves a list without its 511, and every stop returned above.
    Err(StatStop::Truncated { stat: None, field: "stat id" })
}

fn compound_def<'a>(defs: &'a StatDefs, id: u16, name: &'static str) -> Result<&'a StatDef, StatStop> {
    defs.get(id).filter(|d| d.name == name).ok_or(StatStop::Compound { stat: id, expected: name })
}

fn item_stat(id: u16, def: &StatDef, param: u32, raw: Option<u64>) -> ItemStat {
    ItemStat { id, param, value: raw.unwrap_or(0) as i64 - def.save_add, val_shift: def.val_shift }
}

#[cfg(test)]
mod tests {
    //! `Writer` writes LSB first;
    //! the stat rows use the installed save columns of the named rows (3.3 itemstatcost.txt:
    //! resistances 9 bits / add 200, maximum resistances 5 / 0, strength 8 / 32, maxhp 9 / 32 ValShift 8,
    //! item_singleskill 3 bits with 9 param bits).
    use super::*;
    use crate::items::{ItemTail, StatLists, TailField};

    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        pos: usize,
    }

    impl Writer {
        fn put(&mut self, value: u32, bits: usize) -> &mut Self {
            for i in 0..bits {
                if self.pos % 8 == 0 {
                    self.bytes.push(0);
                }
                *self.bytes.last_mut().unwrap() |= (((value >> i) & 1) as u8) << (self.pos % 8);
                self.pos += 1;
            }
            self
        }
        /// One plain stat as the writer sends it: id, param, value + Save Add.
        fn stat(&mut self, defs: &StatDefs, id: u16, param: u32, value: i64) -> &mut Self {
            let d = defs.get(id).unwrap().clone();
            self.put(u32::from(id), 9);
            if d.param_bits > 0 {
                self.put(param, usize::from(d.param_bits));
            }
            self.put((value + d.save_add) as u32, usize::from(d.save_bits))
        }
        fn value(&mut self, defs: &StatDefs, id: u16, value: i64) -> &mut Self {
            let d = defs.get(id).unwrap().clone();
            self.put((value + d.save_add) as u32, usize::from(d.save_bits))
        }
        fn end(&mut self) -> &mut Self {
            self.put(511, 9)
        }
    }

    fn defs() -> StatDefs {
        let row = |name: &str, bits, add, param, shift| StatDef { name: name.into(), save_bits: bits, save_add: add, param_bits: param, val_shift: shift };
        StatDefs::new([
            (0, row("strength", 8, 32, 0, 0)),
            (7, row("maxhp", 9, 32, 0, 8)),
            (17, row("item_maxdamage_percent", 9, 0, 0, 0)),
            (18, row("item_mindamage_percent", 9, 0, 0, 0)),
            (39, row("fireresist", 9, 200, 0, 0)),
            (40, row("maxfireresist", 5, 0, 0, 0)),
            (41, row("lightresist", 9, 200, 0, 0)),
            (43, row("coldresist", 9, 200, 0, 0)),
            (44, row("maxcoldresist", 5, 0, 0, 0)),
            (45, row("poisonresist", 9, 200, 0, 0)),
            (54, row("coldmindam", 8, 0, 0, 0)),
            (55, row("coldmaxdam", 9, 0, 0, 0)),
            (56, row("coldlength", 8, 0, 0, 0)),
            (74, row("hpregen", 6, 30, 0, 0)),
            (107, row("item_singleskill", 3, 0, 9, 0)),
            (326, row("poison_count", 0, 0, 0, 0)),
        ])
    }

    fn stat(id: u16, param: u32, value: i64, val_shift: u8) -> ItemStat {
        ItemStat { id, param, value, val_shift }
    }

    #[test]
    fn resistances_maximum_resistances_and_unrelated_stats() {
        let d = defs();
        let mut w = Writer::default();
        w.put(0b101, 3); // bits before the lists (arbitrary start offset)
        let start = w.pos;
        w.stat(&d, 0, 0, 10).stat(&d, 7, 0, 25).stat(&d, 39, 0, 30).stat(&d, 40, 0, 5).stat(&d, 41, 0, -20).stat(&d, 107, 54, 2).end();
        let end = w.pos;
        let s = decode_stat_lists(&w.bytes, start, 0, false, &d);
        assert_eq!((s.stop, s.end_bit, s.complete()), (None, Some(end), true));
        assert_eq!(s.trailing_bits, Some(w.bytes.len() * 8 - end));
        assert_eq!(s.padding_only(), Some(true));
        let base = s.list(StatListKind::Base).unwrap();
        assert_eq!(base.stats, [stat(0, 0, 10, 0), stat(7, 0, 25, 8), stat(39, 0, 30, 0), stat(40, 0, 5, 0), stat(41, 0, -20, 0), stat(107, 54, 2, 0)]);
        assert_eq!(base.stats[1].internal(), 25 << 8, "maxhp ValShift");
        assert_eq!(s.sum(StatListKind::Base, 39, 0), Some(30));
        assert_eq!(s.sum(StatListKind::Base, 40, 0), Some(5));
        assert_eq!(s.sum(StatListKind::Base, 41, 0), Some(-20), "negative only through Save Add");
        assert_eq!(s.sum(StatListKind::Base, 43, 0), Some(0), "not on a complete list: 0");
        assert_eq!(s.sum(StatListKind::Runeword, 39, 0), None, "no such list");
    }

    #[test]
    fn life_regeneration_uses_the_unsigned_save_field_and_signed_offset() {
        let d = defs();
        let mut w = Writer::default();
        w.put(0b101, 3);
        let start = w.pos;
        // 40 - 30 = +10, and the separate runeword list's 25 - 30 = -5.
        w.put(74, 9).put(40, 6).end().put(74, 9).put(25, 6).end();
        let stats = decode_stat_lists(&w.bytes, start, 0, true, &d);
        assert!(stats.complete());
        assert_eq!(stats.list(StatListKind::Base).unwrap().stats, [stat(74, 0, 10, 0)]);
        assert_eq!(stats.list(StatListKind::Runeword).unwrap().stats, [stat(74, 0, -5, 0)]);
    }

    #[test]
    fn compounds_runeword_and_set_lists() {
        let d = defs();
        let mut w = Writer::default();
        // 17 + 18 and 54 + 55 + 56 without params; 18 alone later would be an ordinary stat.
        w.put(17, 9).value(&d, 17, 40).value(&d, 18, 35);
        w.put(54, 9).value(&d, 54, 3).value(&d, 55, 7).value(&d, 56, 50);
        w.stat(&d, 44, 0, 3).end();
        w.stat(&d, 43, 0, 15).stat(&d, 18, 0, 9).end();
        let s = decode_stat_lists(&w.bytes, 0, 0, true, &d);
        assert!(s.complete());
        assert_eq!(s.list(StatListKind::Base).unwrap().stats, [stat(17, 0, 40, 0), stat(18, 0, 35, 0), stat(54, 0, 3, 0), stat(55, 0, 7, 0), stat(56, 0, 50, 0), stat(44, 0, 3, 0)]);
        assert_eq!(s.list(StatListKind::Runeword).unwrap().stats, [stat(43, 0, 15, 0), stat(18, 0, 9, 0)]);

        // Set mask 0b00101: base, then set lists 0 and 2.
        let mut w = Writer::default();
        w.stat(&d, 45, 0, 20).end().stat(&d, 39, 0, 10).end().stat(&d, 40, 0, 2).end();
        let s = decode_stat_lists(&w.bytes, 0, 0b0010_0101, false, &d);
        assert_eq!(s.lists.iter().map(|l| (l.kind, l.complete)).collect::<Vec<_>>(), [(StatListKind::Base, true), (StatListKind::Set(0), true), (StatListKind::Set(2), true)]);
        assert_eq!((s.sum(StatListKind::Set(0), 39, 0), s.sum(StatListKind::Set(2), 40, 0)), (Some(10), Some(2)));
        assert_eq!(s.end_bit, Some(w.pos), "the 0b0010_0000 bit above the five lists is ignored");
    }

    #[test]
    fn incomplete_prefixes_stay_unknown() {
        let d = defs();
        let first_incomplete = |s: &ItemStats| (s.lists.last().map(|l| (l.kind, l.complete, l.stats.len())), s.end_bit, s.complete());

        // Unknown stat id after a known resistance: the prefix is kept, marked incomplete, and never summed.
        let mut w = Writer::default();
        w.stat(&d, 39, 0, 30).put(42, 9).put(0, 9).end();
        let s = decode_stat_lists(&w.bytes, 0, 0, false, &d);
        assert_eq!(s.stop, Some(StatStop::UnknownStat(42)));
        assert_eq!(first_incomplete(&s), (Some((StatListKind::Base, false, 1)), None, false));
        assert_eq!((s.list(StatListKind::Base), s.sum(StatListKind::Base, 39, 0)), (None, None));

        // A later list stops: the earlier complete list stays usable, nothing after the stop is decoded.
        let mut w = Writer::default();
        w.stat(&d, 39, 0, 30).end().stat(&d, 326, 0, 1);
        let s = decode_stat_lists(&w.bytes, 0, 0, true, &d);
        assert_eq!(s.stop, Some(StatStop::NotSaved(326)));
        assert_eq!((s.sum(StatListKind::Base, 39, 0), s.list(StatListKind::Runeword), s.end_bit), (Some(30), None, None));

        // Truncated inside a value and inside a stat id.
        let mut w = Writer::default();
        w.stat(&d, 39, 0, 30).put(41, 9).put(1, 2); // 29 bits in 4 bytes: lightresist needs 9 value bits
        let s = decode_stat_lists(&w.bytes, 0, 0, false, &d);
        assert_eq!(s.stop, Some(StatStop::Truncated { stat: Some(41), field: "value" }));
        assert_eq!(first_incomplete(&s), (Some((StatListKind::Base, false, 1)), None, false));
        let s = decode_stat_lists(&[0x27], 0, 0, false, &d);
        assert_eq!(s.stop, Some(StatStop::Truncated { stat: None, field: "stat id" }));

        // Compound with a differently named installed row; repeated stat 0; set + runeword.
        let mut other = defs();
        other.defs.get_mut(&55).unwrap().name = "coldmax".into();
        let mut w = Writer::default();
        w.put(54, 9).value(&d, 54, 3).value(&d, 55, 7).value(&d, 56, 50).end();
        assert_eq!(decode_stat_lists(&w.bytes, 0, 0, false, &other).stop, Some(StatStop::Compound { stat: 55, expected: "coldmaxdam" }));
        let mut w = Writer::default();
        w.stat(&d, 0, 0, 1).stat(&d, 0, 0, 2).end();
        assert_eq!(decode_stat_lists(&w.bytes, 0, 0, false, &d).stop, Some(StatStop::RepeatedZero));
        assert_eq!(decode_stat_lists(&w.bytes, 0, 1, true, &d).stop, Some(StatStop::SetRuneword));
    }

    #[test]
    fn item_bits_entry_uses_the_tail_start_mask_and_flags() {
        let d = defs();
        let mut w = Writer::default();
        w.put(0, 13);
        let start = w.pos;
        w.stat(&d, 43, 0, 25).stat(&d, 44, 0, 4).end().stat(&d, 39, 0, 11).end();
        let tail = ItemTail { set_lists: TailField::Absent, stat_lists: StatLists::Present, stats_bit: Some(start), ..ItemTail::default() };
        let mut bits = ItemBits { flags: Some(ItemFlags(ItemFlags::RUNEWORD)), format: Some(101), tail: Some(tail), stream: w.bytes.clone(), ..ItemBits::default() };
        let s = decode_item_stats(&bits, &d);
        assert_eq!((s.sum(StatListKind::Base, 43, 0), s.sum(StatListKind::Base, 44, 0), s.sum(StatListKind::Runeword, 39, 0)), (Some(25), Some(4), Some(11)));
        // A classic item (format 2), any other format and a missing format read alike.
        for format in [Some(2), Some(0), Some(92), Some(0x3ff), None] {
            assert_eq!(decode_item_stats(&ItemBits { format, ..bits.clone() }, &d), s, "format {format:?}");
        }
        bits.tail = Some(ItemTail { stats_bit: None, stat_lists: StatLists::NotSent, ..tail });
        assert_eq!(decode_item_stats(&bits, &d).stop, Some(StatStop::NoStatLists), "not identified");
        bits.tail = None;
        assert_eq!(decode_item_stats(&bits, &d).stop, Some(StatStop::NoStatLists));
    }

    /// A classic-style table: the `1.09-Save Bits` decoy columns, a separator row without an id and blank cells.
    /// Values are the 1.14d save columns of these rows (maxhp 9 / 32
    /// ValShift 8, resistances 8 / 50, armorclass 11 / 10).
    const CLASSIC: &str = "Stat\tID\tSend Other\t1.09-Save Bits\t1.09-Save Add\tSave Bits\tSave Add\tSave Param Bits\tValShift\r\n\
        maxhp\t7\t\t\t\t9\t32\t\t8\r\n\
        fireresist\t39\t\t\t\t8\t50\t\t\r\n\
        Expansion\t\t\t\t\t\t\t\t\r\n\
        lightresist\t41\t\t\t\t8\t50\t\t\r\n\
        coldresist\t43\t\t\t\t8\t50\t\t\r\n\
        poisonresist\t45\t\t\t\t8\t50\t\t\r\n\
        armorclass\t31\t\t10\t\t11\t10\t\t\r\n";

    #[test]
    fn classic_table_parses_by_exact_column_names() {
        let s = parse_itemstatcost(CLASSIC).unwrap();
        assert_eq!(s.ids().collect::<Vec<_>>(), [7, 31, 39, 41, 43, 45], "the separator row is skipped");
        assert_eq!(s.get(39), Some(&StatDef { name: "fireresist".into(), save_bits: 8, save_add: 50, param_bits: 0, val_shift: 0 }));
        assert_eq!(s.get(7).map(|d| (d.save_bits, d.save_add, d.val_shift)), Some((9, 32, 8)));
        assert_eq!(s.save_width(31), Some(crate::items::SaveWidth { bits: 11, add: 10 }), "not the 1.09 columns");
        assert!(parse_itemstatcost("Stat\tID\tSave Bits\n").unwrap_err().contains("Save Add"));
        assert!(parse_itemstatcost(&CLASSIC.replace("\t8\t50", "\tx\t50")).unwrap_err().contains("Save Bits \"x\""));
    }

    #[test]
    fn native_table_uses_record_ordinals_despite_repeated_or_missing_comments() {
        let text = "Stat\t*ID\tSave Bits\tSave Add\tSave Param Bits\tValShift\r\n\
            first\t213\t8\t1\t\t\r\n\
            Expansion\t\t\t\t\t\r\n\r\n\
            second\t213\t9\t2\t\t\r\n\
            third\t\t10\t3\t\t\r\n\
            fourth\tnote\t11\t4\t\t\r\n";
        let s = parse_itemstatcost(text).unwrap();
        assert_eq!(s.ids().collect::<Vec<_>>(), [0, 1, 2, 3]);
        let row = |id| s.get(id).map(|d| (d.name.as_str(), d.save_bits, d.save_add));
        assert_eq!(row(0), Some(("first", 8, 1)));
        assert_eq!(row(1), Some(("second", 9, 2)));
        assert_eq!(row(2), Some(("third", 10, 3)));
        assert_eq!(row(3), Some(("fourth", 11, 4)));
    }

    #[test]
    fn native_table_reserves_the_stat_list_terminator() {
        let mut text = String::from("Stat\t*ID\tSave Bits\tSave Add\tSave Param Bits\tValShift\n");
        for id in 0..511 {
            text.push_str(&format!("stat{id}\t\t8\t\t\t\n"));
        }
        assert!(parse_itemstatcost(&text).unwrap().get(510).is_some());
        text.push_str("extra\t\t8\t\t\t\n");
        assert!(parse_itemstatcost(&text).unwrap_err().contains("stat id 511"));
    }

    #[test]
    fn classic_table_prefers_explicit_ids_over_comments_and_record_order() {
        let text = "Stat\t*ID\tID\tSave Bits\tSave Add\tSave Param Bits\tValShift\n\
            first\t213\t41\t8\t50\t\t\n\
            unused\t213\t-\t\t\t\t\n\
            second\t213\t7\t9\t32\t\t8\n";
        let s = parse_itemstatcost(text).unwrap();
        assert_eq!(s.ids().collect::<Vec<_>>(), [7, 41]);
        assert_eq!(s.get(41).unwrap().name, "first");
        assert_eq!(s.get(7).unwrap().name, "second");
    }

    #[test]
    fn server_columns_overlay_the_installed_rows() {
        let installed = defs();
        let merged = installed.with_server_columns(&parse_itemstatcost(CLASSIC).unwrap());
        assert_eq!(merged.get(39).map(|d| (d.name.as_str(), d.save_bits, d.save_add)), Some(("fireresist", 8, 50)));
        assert_eq!(merged.get(0), installed.get(0), "an id the server table lacks stays installed");
        assert_eq!(merged.get(31).map(|d| d.name.as_str()), Some("armorclass"), "a server-only id is added");
        assert_eq!(installed.with_server_columns(&StatDefs::default()), installed);
    }

    /// A charm with maxhp +20 and the four resistances +5, written with the
    /// 1.14d columns. The installed 3.3 columns go out of step; the server columns read it to its 511.
    #[test]
    fn a_classic_server_item_needs_the_server_columns() {
        let server = defs().with_server_columns(&parse_itemstatcost(CLASSIC).unwrap());
        let mut w = Writer::default();
        w.put(0b101, 3);
        let start = w.pos;
        w.stat(&server, 7, 0, 20).stat(&server, 39, 0, 5).stat(&server, 41, 0, 5).stat(&server, 43, 0, 5).stat(&server, 45, 0, 5).end();
        let end = w.pos;
        let right = decode_stat_lists(&w.bytes, start, 0, false, &server);
        assert_eq!((right.stop, right.end_bit), (None, Some(end)));
        let base = right.list(StatListKind::Base).unwrap();
        assert_eq!(base.stats, [stat(7, 0, 20, 8), stat(39, 0, 5, 0), stat(41, 0, 5, 0), stat(43, 0, 5, 0), stat(45, 0, 5, 0)]);
        let wrong = decode_stat_lists(&w.bytes, start, 0, false, &defs());
        assert!(!wrong.complete(), "the installed 3.3 columns must not read a 1.14d stream to its end");
        assert_eq!(wrong.list(StatListKind::Base), None);
    }
}
