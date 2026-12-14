//! Classic 1.10-1.14d item bit streams as stored in .d2s v96 saves.
//!
//! The bit layout is d2-proto's generated item layout (`spec/items/item.toml`, `crate::stream`) in
//! its save form (the 32-bit seed and the realm-data bit are present); this module maps it to the
//! tool's item model. Stat widths come from the server's own ItemStatCost.txt ("Save Bits", "Save Add",
//! "Save Param Bits") through [`ItemSaveData`].

use std::ops::Range;

use crate::stream::{
    BaseColumns, ItemForm, Reader, SaveTables, StatColumns, item_layout as layout, read_item as read_layout,
};

#[derive(Clone, Copy)]
pub struct ItemStatEncoding<'a> {
    pub name: &'a str,
    pub save_bits: u32,
    pub save_add: i64,
    pub save_param_bits: u32,
}

#[derive(Clone, Copy)]
pub struct ItemSaveLayout {
    pub stackable: bool,
    pub quest: bool,
    pub quest_diff_check: bool,
}

/// Installed table information that determines which fields a save item encodes.
pub trait ItemSaveData {
    fn stat_encoding(&self, id: u32) -> Option<ItemStatEncoding<'_>>;
    fn stat_id(&self, name: &str) -> Option<u32>;
    fn item_layout(&self, code: &str) -> Option<ItemSaveLayout>;
    fn item_is(&self, code: &str, target: &str) -> bool;
}

pub const F_IDENTIFIED: u32 = 0x10;
pub const F_SOCKETED: u32 = 0x800;
pub const F_NEW: u32 = 0x2000;
pub const F_EAR: u32 = 0x1_0000;
pub const F_STARTER: u32 = 0x2_0000;
pub const F_COMPACT: u32 = 0x20_0000;
pub const F_ETHEREAL: u32 = 0x40_0000;
pub const F_JUSTSAVED: u32 = 0x80_0000;
pub const F_PERSONALIZED: u32 = 0x100_0000;
pub const F_LOWQUALITY: u32 = 0x200_0000;
pub const F_RUNEWORD: u32 = 0x400_0000;

pub const Q_LOW: u32 = 1;
pub const Q_NORMAL: u32 = 2;
pub const Q_SUPERIOR: u32 = 3;
pub const Q_MAGIC: u32 = 4;
pub const Q_SET: u32 = 5;
pub const Q_RARE: u32 = 6;
pub const Q_UNIQUE: u32 = 7;
pub const Q_CRAFTED: u32 = 8;
pub const Q_TEMPERED: u32 = 9;

pub const MODE_STORED: u32 = 0;
pub const MODE_EQUIP: u32 = 1;
pub const MODE_BELT: u32 = 2;
pub const MODE_GROUND: u32 = 3;
pub const MODE_DROPPING: u32 = 5;
pub const MODE_SOCKETED: u32 = 6;

/// Stats whose following stats are written without their own ids (the engine's grouped damage stats).
pub fn grouped(id: u32) -> &'static [u32] {
    match id {
        17 => &[18],
        48 => &[49],
        50 => &[51],
        52 => &[53],
        54 => &[55, 56],
        57 => &[58, 59],
        _ => &[],
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stat {
    pub id: u32,
    pub param: u32,
    /// The stored value minus "Save Add".
    pub value: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ear {
    pub class: u32,
    pub level: u32,
    pub name: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct NormalData {
    /// Charms: (prefix flag, affix id).
    pub charm: Option<(u32, u32)>,
    pub body_part: Option<u32>,
    pub scroll: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Quality {
    Low(u32),
    Normal(NormalData),
    Superior(u32),
    Magic { prefix: u32, suffix: u32 },
    Set(u32),
    Rare { name1: u32, name2: u32, affixes: [Option<u32>; 6] },
    Unique(u32),
    Crafted { name1: u32, name2: u32, affixes: [Option<u32>; 6] },
    Tempered { name1: u32, name2: u32 },
    Other(u32),
}

impl Quality {
    pub fn number(&self) -> u32 {
        match self {
            Quality::Low(_) => Q_LOW,
            Quality::Normal(_) => Q_NORMAL,
            Quality::Superior(_) => Q_SUPERIOR,
            Quality::Magic { .. } => Q_MAGIC,
            Quality::Set(_) => Q_SET,
            Quality::Rare { .. } => Q_RARE,
            Quality::Unique(_) => Q_UNIQUE,
            Quality::Crafted { .. } => Q_CRAFTED,
            Quality::Tempered { .. } => Q_TEMPERED,
            Quality::Other(n) => *n,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Extended {
    pub n_socketed: u32,
    pub seed: u32,
    pub ilvl: u32,
    pub quality: Quality,
    pub gfx: Option<u32>,
    pub auto_affix: Option<u32>,
    pub runeword: Option<u32>,
    pub defense: Option<i64>,
    pub max_dur: Option<i64>,
    pub cur_dur: Option<i64>,
    pub gold: Option<(u32, u32)>,
    pub quantity: Option<u32>,
    pub sockets: Option<u32>,
    pub set_mask: Option<u32>,
    /// Stat lists: the item's own list, then one per set-mask bit (low bit first), then the runeword list.
    pub lists: Vec<Vec<Stat>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub flags: u32,
    pub format: u32,
    pub mode: u32,
    pub ground: Option<(u32, u32)>,
    pub body_loc: u32,
    pub x: u32,
    pub y: u32,
    /// The stored page field (engine page + 1): 1 inventory, 4 cube, 5 stash, 0 elsewhere.
    pub page: u32,
    pub ear: Option<Ear>,
    pub code: [u8; 4],
    pub gold: Option<(u32, u32)>,
    pub quest_diff: Option<i64>,
    pub name: Option<Vec<u8>>,
    pub realm: Option<[u32; 3]>,
    pub ext: Option<Extended>,
    pub socketed: Vec<Item>,
}

impl Item {
    pub fn code_str(&self) -> String {
        String::from_utf8_lossy(&self.code).trim_end().to_string()
    }
}

/// [`ItemSaveData`] as the layout's run-time tables.
struct Columns<'a, D: ItemSaveData + ?Sized>(&'a D);

impl<D: ItemSaveData + ?Sized> SaveTables for Columns<'_, D> {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        let code = String::from_utf8_lossy(&code);
        let code = code.trim_end();
        let layout = self.0.item_layout(code)?;
        let is = |target: &str| self.0.item_is(code, target);
        Some(BaseColumns {
            armor: is("armo"),
            weapon: is("weap"),
            gold: is("gold"),
            stackable: layout.stackable,
            quest: layout.quest,
            quest_diff_check: layout.quest_diff_check,
            charm: is("char"),
            body_part: is("body") && !is("play"),
            scroll_or_book: is("scro") || is("book"),
            advanced_stash_stackable: false,
        })
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        let e = self.0.stat_encoding(u32::from(id))?;
        Some(StatColumns {
            save_bits: e.save_bits,
            save_add: e.save_add,
            save_param_bits: e.save_param_bits,
            ..StatColumns::default()
        })
    }
}

/// [`ItemSaveData`] as the run-time tables of the generated item layout.
pub fn save_tables<D: ItemSaveData + ?Sized>(gd: &D) -> impl SaveTables + '_ {
    Columns(gd)
}

/// Run-time tables ([`SaveTables`]) as [`ItemSaveData`]: the item model of a record read through a generated
/// layout with those tables. It answers [`ItemSaveData::item_is`] for the item types the save layout asks about
/// (`armo`, `weap`, `gold`, `char`, `body`, `scro`) and has no stat names.
pub struct TablesData<'a>(pub &'a dyn SaveTables);

fn code_bytes(code: &str) -> [u8; 4] {
    let mut out = *b"    ";
    for (o, b) in out.iter_mut().zip(code.bytes()) {
        *o = b;
    }
    out
}

impl ItemSaveData for TablesData<'_> {
    fn stat_encoding(&self, id: u32) -> Option<ItemStatEncoding<'_>> {
        let s = self.0.stat(u16::try_from(id).ok()?)?;
        Some(ItemStatEncoding { name: "", save_bits: s.save_bits, save_add: s.save_add, save_param_bits: s.save_param_bits })
    }

    fn stat_id(&self, _: &str) -> Option<u32> {
        None
    }

    fn item_layout(&self, code: &str) -> Option<ItemSaveLayout> {
        let b = self.0.base(code_bytes(code))?;
        Some(ItemSaveLayout { stackable: b.stackable, quest: b.quest, quest_diff_check: b.quest_diff_check })
    }

    fn item_is(&self, code: &str, target: &str) -> bool {
        let Some(b) = self.0.base(code_bytes(code)) else { return false };
        match target {
            "armo" => b.armor,
            "weap" => b.weapon,
            "gold" => b.gold,
            "char" => b.charm,
            "body" => b.body_part,
            "scro" => b.scroll_or_book,
            _ => false,
        }
    }
}

/// Stat ids of the layout fields outside the stat lists.
const STAT_ARMOR_CLASS: u32 = 31;
const STAT_DURABILITY: u32 = 72;
const STAT_MAX_DURABILITY: u32 = 73;
const STAT_QUEST_DIFFICULTY: u32 = 356;
const STAT_END: u16 = 0x1FF;

fn save_add(gd: &(impl ItemSaveData + ?Sized), id: u32) -> Result<i64, String> {
    gd.stat_encoding(id).map(|e| e.save_add).ok_or_else(|| format!("no stat {id}"))
}

fn name_of(chars: &[u8]) -> Result<Vec<u8>, String> {
    let name = chars.strip_suffix(&[0]).unwrap_or(chars);
    if name.len() > 64 {
        return Err("unterminated name".into());
    }
    Ok(name.to_vec())
}

fn chars_of(name: &[u8]) -> Vec<u8> {
    name.iter().map(|c| c & 0x7F).chain([0]).collect()
}

fn ear_of(e: &layout::Ear) -> Result<Ear, String> {
    Ok(Ear { class: u32::from(e.class), level: u32::from(e.level), name: name_of(&e.name)? })
}

fn layout_ear(e: &Ear) -> layout::Ear {
    layout::Ear { class: e.class as u8, level: e.level as u8, name: chars_of(&e.name) }
}

fn realm_of(r: &Option<layout::Realm>) -> Option<[u32; 3]> {
    r.as_ref().and_then(|r| r.data.as_ref()).map(|d| [d[0], d[1], d[2]])
}

fn layout_realm(r: Option<[u32; 3]>) -> layout::Realm {
    layout::Realm { present: r.is_some(), data: r.map(|r| r.to_vec()) }
}

fn gold_of(g: &Option<layout::GoldAmount>) -> Option<(u32, u32)> {
    g.as_ref().map(|g| (u32::from(g.big), g.amount as u32))
}

fn layout_gold(g: Option<(u32, u32)>) -> Option<layout::GoldAmount> {
    g.map(|(big, amount)| layout::GoldAmount { big: big != 0, amount: u64::from(amount) })
}

/// A stat list of the layout (with its 511 terminator) as stats: a damage lead's following values become stats of
/// their own ids.
fn stats_of(list: &layout::StatList, gd: &(impl ItemSaveData + ?Sized)) -> Result<Vec<Stat>, String> {
    let mut out = Vec::new();
    for s in list.stats.iter().filter(|s| s.id != STAT_END) {
        let id = u32::from(s.id);
        let lead = gd.stat_encoding(id).ok_or_else(|| format!("unknown stat id {id}"))?;
        if lead.save_bits == 0 {
            return Err(format!("stat {id} ({}) has no save bits", lead.name));
        }
        let values = [s.value, s.value2, s.value3];
        for (k, (&sid, v)) in [id].iter().chain(grouped(id)).zip(values).enumerate() {
            let v = v.ok_or_else(|| format!("stat {id}: value {k} missing"))?;
            let param = if k == 0 { s.param.unwrap_or(0) as u32 } else { 0 };
            out.push(Stat { id: sid, param, value: v as i64 - save_add(gd, sid)? });
        }
    }
    Ok(out)
}

/// Stats as a layout stat list (with its 511 terminator); the inverse of [`stats_of`], with its checks.
fn layout_stats(list: &[Stat], gd: &(impl ItemSaveData + ?Sized)) -> Result<layout::StatList, String> {
    let mut stats = Vec::new();
    let mut i = 0;
    while i < list.len() {
        let s = &list[i];
        if s.id >= 0x1ff {
            return Err(format!("invalid item stat id {}", s.id));
        }
        let d = gd.stat_encoding(s.id).ok_or_else(|| format!("unknown stat id {}", s.id))?;
        if d.save_bits == 0 {
            return Err(format!("stat {} ({}) has no save bits", s.id, d.name));
        }
        let followers = grouped(s.id);
        let value = encode_stat_value(s, d)?;
        let writes_param = followers.is_empty() && d.save_param_bits > 0;
        if writes_param && (d.save_param_bits > u32::BITS || u64::from(s.param) >> d.save_param_bits != 0) {
            return Err(format!(
                "stat {} ({}) parameter {} does not fit {} save bits",
                s.id, d.name, s.param, d.save_param_bits
            ));
        }
        let mut values = [Some(u64::from(value)), None, None];
        for (offset, &id) in followers.iter().enumerate() {
            let follower = list
                .get(i + 1 + offset)
                .filter(|follower| follower.id == id)
                .ok_or_else(|| format!("stat {} must be followed by {id}", s.id))?;
            let encoding =
                gd.stat_encoding(id).ok_or_else(|| format!("unknown grouped stat {id} after stat {}", s.id))?;
            values[1 + offset] = Some(u64::from(encode_stat_value(follower, encoding)?));
        }
        stats.push(layout::Stat {
            id: s.id as u16,
            param: writes_param.then_some(u64::from(s.param)),
            value: values[0],
            value2: values[1],
            value3: values[2],
        });
        i += 1 + followers.len();
    }
    stats.push(layout::Stat { id: STAT_END, ..layout::Stat::default() });
    Ok(layout::StatList { stats })
}

/// Reads one stat list (to its 511 terminator) from `bytes`.
pub fn decode_stat_list(bytes: &[u8], gd: &impl ItemSaveData) -> Result<Vec<Stat>, String> {
    let p = layout::Params { server: true };
    let list = layout::StatList::read(&mut Reader::new(bytes), &p, &Columns(gd)).map_err(|e| e.msg)?;
    stats_of(&list, gd)
}

/// The bytes of one stat list and its 511 terminator, zero padded to the byte.
pub fn encode_stat_list(list: &[Stat], gd: &impl ItemSaveData) -> Result<Vec<u8>, String> {
    let mut w = crate::stream::Writer::default();
    layout_stats(list, gd)?.write(&mut w, &Columns(gd)).map_err(|e| e.msg)?;
    Ok(w.finish())
}

fn encode_stat_value(stat: &Stat, encoding: ItemStatEncoding<'_>) -> Result<u32, String> {
    let bits = encoding.save_bits;
    if bits > u32::BITS {
        return Err(format!(
            "stat {} ({}) has invalid save width {bits}",
            stat.id, encoding.name
        ));
    }
    // A full native stat word also accepts the signed 32-bit representation.
    // Keep the unsigned inverse produced by the save reader below.
    if bits == u32::BITS
        && let (Ok(value), Ok(add)) = (i32::try_from(stat.value), i32::try_from(encoding.save_add))
    {
        return Ok(value.wrapping_add(add) as u32);
    }
    stat.value
        .checked_add(encoding.save_add)
        .and_then(|value| u32::try_from(value).ok())
        .filter(|&value| u64::from(value) >> bits == 0)
        .ok_or_else(|| {
            format!(
                "stat {} ({}) value {} does not fit {bits} save bits with add {}",
                stat.id, encoding.name, stat.value, encoding.save_add
            )
        })
}

/// Read one item and its socketed children.
pub fn read_item(data: &[u8], pos: &mut usize, gd: &impl ItemSaveData) -> Result<Item, String> {
    let mut cursor = *pos;
    let mut item = read_item_record(data, &mut cursor, gd)?;
    let children = item.ext.as_ref().map_or(0, |ext| ext.n_socketed);
    for _ in 0..children {
        item.socketed.push(read_item(data, &mut cursor, gd)?);
    }
    *pos = cursor;
    Ok(item)
}

/// Validate an item and its children without retaining the item tree.
pub fn skip_item(data: &[u8], pos: &mut usize, gd: &impl ItemSaveData) -> Result<(), String> {
    visit_item_records(data, pos, gd, |_, _, _| {})
}

/// Walk a saved item and its socketed descendants in their on-disk order.
pub fn visit_item_records(
    data: &[u8],
    pos: &mut usize,
    gd: &impl ItemSaveData,
    mut visit: impl FnMut(Item, Range<usize>, usize),
) -> Result<(), String> {
    let mut cursor = *pos;
    let mut remaining = 1_usize;
    while remaining != 0 {
        let start = cursor;
        let item = read_item_record(data, &mut cursor, gd)?;
        let children = item.ext.as_ref().map_or(0, |ext| ext.n_socketed as usize);
        remaining = (remaining - 1)
            .checked_add(children)
            .ok_or("socketed item count overflow")?;
        visit(item, start..cursor, children);
    }
    *pos = cursor;
    Ok(())
}

fn read_item_record(data: &[u8], pos: &mut usize, gd: &impl ItemSaveData) -> Result<Item, String> {
    let start = *pos;
    let bits = data
        .get(start..)
        .and_then(|bytes| bytes.strip_prefix(b"JM"))
        .ok_or_else(|| format!("no item header at byte {start}"))?;
    let mut r = Reader::new(bits);
    let item = read_layout(&mut r, ItemForm::Save, &Columns(gd))
        .map_err(|e| e.msg)
        .and_then(|l| item_from_layout(&l, gd))
        .map_err(|error| format!("item at byte {start}: {error}"))?;
    *pos = start + 2 + r.pos();
    Ok(item)
}

/// The item model of one save-form layout item, without its socketed children (they follow as records of their
/// own).
pub fn item_from_layout(l: &layout::Item, gd: &impl ItemSaveData) -> Result<Item, String> {
    if l.flags & F_LOWQUALITY != 0 {
        return Err("gamble-preview items (low-quality flag) are not save items".into());
    }
    let stored = l.stored.clone().unwrap_or_default();
    let mut it = Item {
        flags: l.flags,
        format: u32::from(l.format),
        mode: u32::from(l.mode),
        ground: l.ground.as_ref().map(|g| (u32::from(g.x), u32::from(g.y))),
        body_loc: u32::from(stored.body_loc),
        x: u32::from(stored.x),
        y: u32::from(stored.y),
        page: u32::from(stored.page),
        ear: None,
        code: *b"    ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    };
    if let Some(c) = &l.compact {
        if let Some(e) = &c.ear {
            it.ear = Some(ear_of(e)?);
            // The ear flag replaces the stored code; name the misc.txt row for dumps and placement.
            it.code = *b"ear ";
        }
        if let Some(k) = &c.coded {
            it.code = k.code.to_le_bytes();
            it.gold = gold_of(&k.gold);
            if let Some(q) = k.quest_difficulty {
                it.quest_diff = Some(q as i64 - save_add(gd, STAT_QUEST_DIFFICULTY)?);
            }
        }
        it.realm = realm_of(&c.realm);
        return Ok(it);
    }
    let body = l.complete.as_ref().ok_or("neither a compact nor a complete item")?;
    it.code = body.code.to_le_bytes();
    let rest = body.rest.as_ref().ok_or("a save item has its complete fields")?;
    let quality = match &rest.quality_data {
        layout::CompleteRestQualityData::FileIndex(f) if rest.quality == 1 => Quality::Low(u32::from(f.index)),
        layout::CompleteRestQualityData::FileIndex(f) => Quality::Superior(u32::from(f.index)),
        layout::CompleteRestQualityData::NormalData(n) => Quality::Normal(NormalData {
            charm: n.charm.as_ref().map(|c| (u32::from(c.prefix), u32::from(c.affix))),
            body_part: n.body_part.map(u32::from),
            scroll: n.scroll.map(u32::from),
        }),
        layout::CompleteRestQualityData::Magic(m) => Quality::Magic {
            prefix: m.prefix.map(u32::from).unwrap_or(0),
            suffix: m.suffix.map(u32::from).unwrap_or(0),
        },
        layout::CompleteRestQualityData::QualityRow(q) if rest.quality == u8::try_from(Q_SET).unwrap() => {
            Quality::Set(q.row.map(u32::from).unwrap_or(0))
        }
        layout::CompleteRestQualityData::QualityRow(q) => Quality::Unique(q.row.map(u32::from).unwrap_or(0)),
        layout::CompleteRestQualityData::Rare(r) => {
            let mut affixes = [None; 6];
            for (a, slot) in affixes.iter_mut().zip(&r.affixes) {
                *a = slot.affix.map(u32::from);
            }
            let (name1, name2) = (r.name1.map(u32::from).unwrap_or(0), r.name2.map(u32::from).unwrap_or(0));
            if u32::from(rest.quality) == Q_RARE {
                Quality::Rare { name1, name2, affixes }
            } else {
                Quality::Crafted { name1, name2, affixes }
            }
        }
        layout::CompleteRestQualityData::Tempered(t) => Quality::Tempered {
            name1: t.name1.map(u32::from).unwrap_or(0),
            name2: t.name2.map(u32::from).unwrap_or(0),
        },
        layout::CompleteRestQualityData::NoCase => return Err(format!("unknown quality {}", rest.quality)),
    };
    if let Some(e) = &rest.ear {
        it.ear = Some(ear_of(e)?);
    } else if let Some(n) = &rest.personal_name {
        it.name = Some(name_of(n)?);
    }
    it.realm = realm_of(&rest.realm);
    let defense = rest.armor_class.map(|v| Ok::<_, String>(v as i64 - save_add(gd, STAT_ARMOR_CLASS)?)).transpose()?;
    let (mut max_dur, mut cur_dur) = (None, None);
    if let Some(d) = &rest.durability {
        max_dur = Some(d.max as i64 - save_add(gd, STAT_MAX_DURABILITY)?);
        cur_dur = d.current.map(|c| Ok::<_, String>(c as i64 - save_add(gd, STAT_DURABILITY)?)).transpose()?;
    }
    let (set_mask, lists) = match &rest.stats {
        Some(layout::CompleteRestStats::PlainStatLists(p)) => {
            let mut lists = vec![stats_of(&p.base, gd)?];
            if let Some(rw) = &p.runeword {
                lists.push(stats_of(rw, gd)?);
            }
            (None, lists)
        }
        Some(layout::CompleteRestStats::SetStatLists(s)) => {
            let mut lists = vec![stats_of(&s.base, gd)?];
            for l in [&s.set1, &s.set2, &s.set3, &s.set4, &s.set5, &s.runeword].into_iter().flatten() {
                lists.push(stats_of(l, gd)?);
            }
            (Some(u32::from(s.mask)), lists)
        }
        _ => return Err("a save item has its stat lists".into()),
    };
    it.ext = Some(Extended {
        n_socketed: u32::from(rest.n_socketed),
        seed: rest.seed.ok_or("a save item has its seed")?,
        ilvl: u32::from(rest.ilvl),
        quality,
        gfx: rest.gfx.map(u32::from),
        auto_affix: rest.auto_affix.map(u32::from),
        runeword: rest.runeword.map(u32::from),
        defense,
        max_dur,
        cur_dur,
        gold: gold_of(&rest.gold),
        quantity: rest.quantity.map(u32::from),
        sockets: rest.sockets.map(|s| s as u32),
        set_mask,
        lists,
    });
    Ok(it)
}

fn stored_bits(value: i64, gd: &(impl ItemSaveData + ?Sized), id: u32) -> Result<u64, String> {
    Ok(u64::from((value + save_add(gd, id)?) as u32))
}

/// The save-form layout of an item, without its socketed children; the inverse of [`item_from_layout`].
pub fn layout_from_item(it: &Item, gd: &impl ItemSaveData) -> Result<layout::Item, String> {
    let code = it.code_str();
    let mut l = layout::Item {
        flags: it.flags,
        format: it.format as u16,
        mode: it.mode as u8,
        ground: it.ground.map(|(x, y)| layout::GroundPos { x: x as u16, y: y as u16 }),
        stored: it.ground.is_none().then(|| layout::StoredPos {
            body_loc: it.body_loc as u8,
            x: it.x as u8,
            y: it.y as u8,
            page: it.page as u8,
        }),
        ..layout::Item::default()
    };
    if it.flags & F_COMPACT != 0 {
        let mut c = layout::CompactBody { realm: Some(layout_realm(it.realm)), ..Default::default() };
        if let Some(e) = &it.ear {
            c.ear = Some(layout_ear(e));
        } else {
            c.coded = Some(layout::CompactCoded {
                code: u32::from_le_bytes(it.code),
                gold: layout_gold(it.gold),
                quest_difficulty: it.quest_diff.map(|q| stored_bits(q, gd, STAT_QUEST_DIFFICULTY)).transpose()?,
            });
        }
        if it.ear.is_some() && it.quest_diff.is_some() {
            return Err(format!("{code}: an ear has no quest difficulty"));
        }
        l.compact = Some(c);
        return Ok(l);
    }
    let e = it.ext.as_ref().ok_or_else(|| format!("{code}: a complete item needs extended data"))?;
    let quality_data = match &e.quality {
        Quality::Low(v) | Quality::Superior(v) => {
            layout::CompleteRestQualityData::FileIndex(layout::FileIndex { index: *v as u8 })
        }
        Quality::Normal(n) => layout::CompleteRestQualityData::NormalData(layout::NormalData {
            charm: n.charm.map(|(f, id)| layout::CharmAffix { prefix: f != 0, affix: id as u16 }),
            body_part: n.body_part.map(|b| b as u16),
            scroll: n.scroll.map(|s| s as u8),
        }),
        Quality::Rare { name1, name2, affixes } | Quality::Crafted { name1, name2, affixes } => {
            layout::CompleteRestQualityData::Rare(layout::Rare {
                name1: Some(*name1 as u8),
                name2: Some(*name2 as u8),
                affixes: affixes
                    .iter()
                    .map(|a| layout::RareSlot { present: a.is_some(), affix: a.map(|v| v as u16) })
                    .collect(),
            })
        }
        Quality::Tempered { name1, name2 } => layout::CompleteRestQualityData::Tempered(layout::Tempered {
            name1: Some(*name1 as u8),
            name2: Some(*name2 as u8),
        }),
        Quality::Magic { prefix, suffix } => layout::CompleteRestQualityData::Magic(layout::Magic {
            prefix: Some(*prefix as u16),
            suffix: Some(*suffix as u16),
        }),
        Quality::Unique(v) | Quality::Set(v) => {
            layout::CompleteRestQualityData::QualityRow(layout::QualityRow { row: Some(*v as u16) })
        }
        Quality::Other(n) => return Err(format!("cannot write quality {n}")),
    };
    let durability = match (e.max_dur, e.cur_dur) {
        (Some(m), cur) => Some(layout::Durability {
            max: stored_bits(m, gd, STAT_MAX_DURABILITY)?,
            current: if m != 0 { Some(stored_bits(cur.unwrap_or(m), gd, STAT_DURABILITY)?) } else { None },
        }),
        (None, Some(_)) => return Err(format!("{code}: durability without a maximum")),
        (None, None) => None,
    };
    let mut lists = e.lists.iter();
    let mut next = || lists.next().ok_or_else(|| format!("{code}: too few stat lists"));
    let stats = match e.set_mask {
        None => {
            let base = layout_stats(next()?, gd)?;
            let runeword = e.runeword.map(|_| next().and_then(|l| layout_stats(l, gd))).transpose()?;
            layout::CompleteRestStats::PlainStatLists(layout::PlainStatLists { base, runeword })
        }
        Some(mask) => {
            let base = layout_stats(next()?, gd)?;
            let mut set = |bit: u32| (mask & bit != 0).then(|| next().and_then(|l| layout_stats(l, gd))).transpose();
            let (set1, set2, set3, set4, set5) = (set(1)?, set(2)?, set(4)?, set(8)?, set(16)?);
            let runeword = e.runeword.map(|_| next().and_then(|l| layout_stats(l, gd))).transpose()?;
            layout::CompleteRestStats::SetStatLists(layout::SetStatLists {
                mask: mask as u8,
                base,
                set1,
                set2,
                set3,
                set4,
                set5,
                runeword,
            })
        }
    };
    if lists.next().is_some() {
        return Err(format!("{code}: more stat lists than the set mask and runeword carry"));
    }
    let rest = layout::CompleteRest {
        n_socketed: e.n_socketed as u8,
        seed: Some(e.seed),
        ilvl: e.ilvl as u8,
        quality: e.quality.number() as u8,
        has_gfx: e.gfx.is_some(),
        gfx: e.gfx.map(|g| g as u8),
        has_auto_affix: e.auto_affix.is_some(),
        auto_affix: e.auto_affix.map(|a| a as u16),
        quality_data,
        runeword: e.runeword.map(|r| r as u16),
        ear: it.ear.as_ref().map(layout_ear),
        personal_name: if it.ear.is_none() { it.name.as_deref().map(chars_of) } else { None },
        realm: Some(layout_realm(it.realm)),
        armor_class: e.defense.map(|d| stored_bits(d, gd, STAT_ARMOR_CLASS)).transpose()?,
        durability,
        gold: layout_gold(e.gold),
        quantity: e.quantity.map(|q| q as u16),
        sockets: e.sockets.map(u64::from),
        stats: Some(stats),
    };
    l.complete = Some(layout::CompleteBody { code: u32::from_le_bytes(it.code), rest: Some(rest) });
    Ok(l)
}

pub fn write_item(out: &mut Vec<u8>, it: &Item, gd: &impl ItemSaveData) -> Result<(), String> {
    out.extend_from_slice(b"JM");
    let bytes = layout_from_item(it, gd)?.encode(&Columns(gd)).map_err(|e| format!("{}: {}", it.code_str(), e.msg))?;
    out.extend(bytes);
    for s in &it.socketed {
        write_item(out, s, gd)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // (ID, Save Bits, Save Add, Save Param Bits)
    struct Encodings<'a>(&'a [(u32, u32, i64, u32)]);

    impl ItemSaveData for Encodings<'_> {
        fn stat_encoding(&self, id: u32) -> Option<ItemStatEncoding<'_>> {
            let &(_, save_bits, save_add, save_param_bits) =
                self.0.iter().find(|(key, ..)| *key == id)?;
            Some(ItemStatEncoding {
                name: "fixture",
                save_bits,
                save_add,
                save_param_bits,
            })
        }

        fn stat_id(&self, _: &str) -> Option<u32> {
            None
        }

        fn item_layout(&self, _: &str) -> Option<ItemSaveLayout> {
            None
        }

        fn item_is(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    fn stat(id: u32, param: u32, value: i64) -> Stat {
        Stat { id, param, value }
    }

    fn encode(list: &[Stat], encodings: &[(u32, u32, i64, u32)]) -> Result<Vec<u8>, String> {
        encode_stat_list(list, &Encodings(encodings))
    }

    #[test]
    fn writes_exact_plain_and_grouped_stat_list_bytes() {
        let plain = [stat(33, 6, 44)];
        let plain_encoding = [(33, 6, 0, 4)];
        let wire = encode(&plain, &plain_encoding).unwrap();
        assert_eq!(wire, [0x21, 0x8c, 0xfd, 0x0f]);
        assert_eq!(
            decode_stat_list(&wire, &Encodings(&plain_encoding)).unwrap(),
            plain
        );

        // The grouped parameter widths are unused, as is the follower's separate ID.
        let grouped = [stat(17, 0, 3), stat(18, 0, 10)];
        let group_encodings = [(17, 5, 2, 8), (18, 6, -1, 7)];
        let wire = encode(&grouped, &group_encodings).unwrap();
        assert_eq!(wire, [0x11, 0x4a, 0xf2, 0x1f]);
        assert_eq!(
            decode_stat_list(&wire, &Encodings(&group_encodings)).unwrap(),
            grouped
        );
        let unsaved_params = [stat(17, 9, 3), stat(18, 11, 10)];
        assert_eq!(encode(&unsaved_params, &group_encodings).unwrap(), wire);
    }

    #[test]
    fn preserves_signed_bias_and_checks_raw_width_including_32_bits() {
        let wide = [stat(40, 0, i64::from(u32::MAX) + 1)];
        assert_eq!(
            encode(&wide, &[(40, 32, -1, 0)]).unwrap(),
            [0x28, 0xfe, 0xff, 0xff, 0xff, 0xff, 0x03]
        );
        assert!(encode(&[stat(40, 0, wide[0].value + 1)], &[(40, 32, -1, 0)]).is_err());
        for value in [-1, i64::from(u32::MAX)] {
            assert_eq!(
                encode(&[stat(40, 0, value)], &[(40, 32, 0, 0)]).unwrap(),
                [0x28, 0xfe, 0xff, 0xff, 0xff, 0xff, 0x03]
            );
        }
        assert_eq!(
            encode(&[stat(40, 0, i64::from(i32::MIN))], &[(40, 32, -1, 0)]).unwrap(),
            [0x28, 0xfe, 0xff, 0xff, 0xff, 0xfe, 0x03]
        );

        let negative = [stat(41, 0, -16)];
        let encoding = [(41, 5, 16, 0)];
        let wire = encode(&negative, &encoding).unwrap();
        assert_eq!(
            decode_stat_list(&wire, &Encodings(&encoding)).unwrap(),
            negative
        );
        for value in [-17, 16, i64::MAX] {
            assert!(
                encode(&[stat(41, 0, value)], &encoding)
                    .unwrap_err()
                    .contains("does not fit 5 save bits")
            );
        }
    }

    #[test]
    fn rejects_invalid_ids_and_emitted_widths() {
        for id in [0x1ff, 0x200] {
            assert_eq!(
                encode(&[stat(id, 0, 0)], &[(id, 5, 0, 0)]).unwrap_err(),
                format!("invalid item stat id {id}")
            );
        }
        assert!(
            encode(&[stat(33, 0, 0)], &[(33, 0, 0, 0)])
                .unwrap_err()
                .contains("has no save bits")
        );
        assert!(
            encode(&[stat(33, 0, 0)], &[(33, 33, 0, 0)])
                .unwrap_err()
                .contains("invalid save width 33")
        );
        for (param, width) in [(16, 4), (0, 33)] {
            assert!(
                encode(&[stat(33, param, 0)], &[(33, 5, 0, width)])
                    .unwrap_err()
                    .contains(&format!("parameter {param} does not fit {width} save bits"))
            );
        }
    }

    #[test]
    fn rejects_missing_group_followers_and_checks_their_emitted_values() {
        let leader = stat(17, 0, 1);
        let encoding = (17, 5, 0, 0);
        assert_eq!(
            encode(std::slice::from_ref(&leader), &[encoding]).unwrap_err(),
            "stat 17 must be followed by 18"
        );
        assert_eq!(
            encode(&[leader.clone(), stat(18, 0, 1)], &[encoding]).unwrap_err(),
            "unknown grouped stat 18 after stat 17"
        );
        let zero_width_follower = [leader.clone(), stat(18, 0, -1)];
        let encodings = [encoding, (18, 0, 1, 0)];
        let wire = encode(&zero_width_follower, &encodings).unwrap();
        assert_eq!(
            decode_stat_list(&wire, &Encodings(&encodings)).unwrap(),
            zero_width_follower
        );
        assert!(
            encode(&[leader, stat(18, 0, 0)], &encodings)
                .unwrap_err()
                .contains("does not fit 0 save bits")
        );
    }
}
