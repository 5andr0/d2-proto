//! The client form of the item packets (D2GS 0x9C / 0x9D) read two ways with the same tables: a whole-item decode of
//! the generated layout ([`crate::stream`], `ItemForm::Client`), and the typed progressive decoders
//! ([`crate::items`] + [`crate::item_stats`]), which read the same layout step by step with only the table facts
//! each step has and keep their own stop rules.
//!
//! [`legacy`] (the typed decoders; the name is kept for callers) and [`generated`] render one frame's fields in a
//! common form; the readings agree on a frame when both decode it completely and the fields are equal, and the
//! layout re-encodes the body byte-exact ([`reencodes`]). `d2hero wirecheck` runs this on recorded frames;
//! `tests/conformance.rs` on random ones, against the fields its writer put in.

use std::collections::BTreeMap;

use crate::item_stats::{StatDefs, StatListKind, decode_item_stats};
use crate::items::{
    CharmAffix, ITEM_OWNED_HEADER, ITEM_WORLD_HEADER, InvPage, ItemBase, ItemLocation, ItemMode, ItemQuality,
    ItemStop, NormalTypes, QualityData, QualityRow, SaveWidth, StatLists, TailField, TailLayout, decode_item_packet,
};
use crate::stream::{ItemForm, SaveTables, decode_item, encode_item, item_layout as l};

/// Field name to rendered value.
pub type Fields = BTreeMap<&'static str, String>;

/// Both decoders on one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameCheck {
    pub legacy: Fields,
    pub legacy_complete: bool,
    pub generated: Fields,
    pub generated_complete: bool,
    /// The generated layout writes the decoded body back to the same bytes.
    pub reencodes: bool,
}

impl FrameCheck {
    /// Both decoders read the whole item, agree on every field, and the body re-encodes byte-exact.
    pub fn agrees(&self) -> bool {
        self.legacy_complete && self.generated_complete && self.legacy == self.generated && self.reencodes
    }
}

/// Runs both decoders on one 0x9C / 0x9D frame.
pub fn check_frame(frame: &[u8], t: &impl SaveTables, defs: &StatDefs) -> FrameCheck {
    let (legacy, legacy_complete) = legacy(frame, t, defs);
    let (generated, generated_complete) = generated(frame, t);
    FrameCheck { legacy, legacy_complete, generated, generated_complete, reencodes: reencodes(frame, t) }
}

/// Decodes the frame's item body in the client form and writes it again.
pub fn reencodes(frame: &[u8], t: &impl SaveTables) -> bool {
    let header = if frame[0] == 0x9c { ITEM_WORLD_HEADER } else { ITEM_OWNED_HEADER };
    let len = frame.get(2).map_or(0, |&n| usize::from(n)).min(frame.len());
    let Some(body) = frame.get(header..len) else { return false };
    decode_item(body, ItemForm::Client, t).and_then(|it| encode_item(&it, t)).is_ok_and(|bytes| bytes == body)
}

fn name(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_suffix(&[0]).unwrap_or(bytes)).into_owned()
}

fn code_str(code: [u8; 4]) -> String {
    String::from_utf8_lossy(&code).into_owned()
}

fn width(t: &impl SaveTables, id: u16) -> SaveWidth {
    t.stat(id).map(|s| SaveWidth { bits: s.save_bits as u8, add: s.save_add as u32 }).unwrap_or_default()
}

fn add(t: &impl SaveTables, id: u16) -> i64 {
    t.stat(id).map_or(0, |s| s.save_add)
}

fn mode_raw(m: ItemMode) -> u8 {
    match m {
        ItemMode::Stored => 0,
        ItemMode::Equip => 1,
        ItemMode::InBelt => 2,
        ItemMode::OnGround => 3,
        ItemMode::OnCursor => 4,
        ItemMode::Dropping => 5,
        ItemMode::Socketed => 6,
        ItemMode::Other7 => 7,
    }
}

fn page_field(p: Option<InvPage>) -> u8 {
    match p {
        None => 0,
        Some(InvPage::Inventory) => 1,
        Some(InvPage::TradeOffer) => 2,
        Some(InvPage::Trade) => 3,
        Some(InvPage::Cube) => 4,
        Some(InvPage::Stash) => 5,
        Some(InvPage::Belt) => 6,
        Some(InvPage::Other(n)) => n + 1,
    }
}

fn quality_raw(q: ItemQuality) -> u8 {
    match q {
        ItemQuality::Inferior => 1,
        ItemQuality::Normal => 2,
        ItemQuality::Superior => 3,
        ItemQuality::Magic => 4,
        ItemQuality::Set => 5,
        ItemQuality::Rare => 6,
        ItemQuality::Unique => 7,
        ItemQuality::Crafted => 8,
        ItemQuality::Tempered => 9,
        ItemQuality::Other(n) => n,
    }
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map_or_else(|| "-".to_string(), |v| v.to_string())
}

/// The typed decoders' fields; the flag says whether they decoded the whole item.
pub fn legacy(frame: &[u8], t: &impl SaveTables, defs: &StatDefs) -> (Fields, bool) {
    let mut o = Fields::new();
    let pkt = match decode_item_packet(frame) {
        Ok(Some((p, _))) => p,
        Ok(None) => {
            o.insert("error", "short frame".into());
            return (o, false);
        }
        Err(e) => {
            o.insert("error", e.to_string());
            return (o, false);
        }
    };
    let mut bits = pkt.item;
    let flags = bits.flags.map_or(0, |f| f.0);
    let compact = flags & 0x20_0000 != 0;
    let mut base_cols = None;
    if let (Some(ItemBase::Code(code)), Some(ItemStop::Tables | ItemStop::NeedsItemType)) = (&bits.base, bits.stop) {
        base_cols = t.base(code.0);
        if let Some(b) = base_cols.filter(|_| !compact) {
            let types = NormalTypes { charm: b.charm, monster_body_part: b.body_part, scroll_or_book: b.scroll_or_book };
            let layout = TailLayout {
                armor: b.armor,
                weapon: b.weapon,
                gold: b.gold,
                stackable: b.stackable,
                armor_class: width(t, 31),
                max_durability: width(t, 73),
                durability: width(t, 72),
                sockets: width(t, 194),
            };
            bits = bits.continue_tail(Some(types), layout);
        }
    }
    o.insert("flags", format!("{flags:#x}"));
    o.insert("format", opt(bits.format));
    o.insert("mode", opt(bits.mode.map(mode_raw)));
    match &bits.location {
        Some(ItemLocation::Ground { x, y }) => o.insert("loc", format!("ground {x},{y}")),
        Some(ItemLocation::Stored { body_loc, x, y, page }) => {
            o.insert("loc", format!("stored {} {x},{y} page {}", body_loc.raw(), page_field(*page)))
        }
        None => o.insert("loc", "-".into()),
    };
    match &bits.base {
        Some(ItemBase::Code(c)) => o.insert("code", code_str(c.0)),
        Some(ItemBase::Ear { class, level, name: n }) => o.insert("ear", format!("{class} {level} {}", name(n))),
        None => None,
    };
    let mut done = matches!(bits.stop, Some(ItemStop::Tables | ItemStop::Gamble));
    if bits.stop == Some(ItemStop::Gamble) {
        return (o, done);
    }
    if compact {
        if let (Some(b), Some(ItemBase::Code(_))) = (base_cols, &bits.base) {
            if b.gold {
                o.insert("gold", opt(bits.compact_gold()));
            }
            if b.quest && b.quest_diff_check {
                let q = bits.compact_quest_difficulty(TailField::Value(width(t, 356)));
                o.insert("quest_difficulty", format!("{:?}", q.value()));
            }
        } else if matches!(bits.base, Some(ItemBase::Code(_))) {
            done = false;
        }
        return (o, done);
    }
    if let Some(h) = &bits.complete {
        o.insert("n_socketed", h.sockets_filled.to_string());
        o.insert("ilvl", h.item_level.to_string());
        o.insert("quality", quality_raw(h.quality).to_string());
        o.insert("gfx", opt(h.inv_gfx));
        o.insert("auto_affix", opt(h.auto_affix));
    }
    if let Some(q) = &bits.quality_data {
        o.insert("quality_data", legacy_quality(q));
    }
    o.insert("runeword", opt(bits.runeword));
    if let Some(e) = &bits.ear {
        o.insert("ear", format!("{} {} {}", e.class, e.level, name(&e.name)));
    }
    if let Some(n) = &bits.personal_name {
        o.insert("personal_name", name(n));
    }
    let Some(tail) = bits.tail else {
        return (o, false);
    };
    if tail.stop.is_some() {
        done = false;
    }
    o.insert("armor_class", opt(tail.armor_class.value()));
    o.insert("durability", format!("{:?}", tail.durability.value().map(|d| (d.max, d.current))));
    o.insert("gold", opt(tail.gold.value()));
    o.insert("quantity", opt(tail.quantity.value()));
    o.insert("sockets", opt(tail.sockets.value()));
    o.insert("set_mask", opt(tail.set_lists.value()));
    if tail.stat_lists != StatLists::NotSent {
        let stats = decode_item_stats(&bits, defs);
        if !stats.complete() {
            o.insert("stat_stop", format!("{:?}", stats.stop));
            done = false;
        }
        for list in &stats.lists {
            let key = match list.kind {
                StatListKind::Base => "stats base",
                StatListKind::Set(0) => "stats set1",
                StatListKind::Set(1) => "stats set2",
                StatListKind::Set(2) => "stats set3",
                StatListKind::Set(3) => "stats set4",
                StatListKind::Set(_) => "stats set5",
                StatListKind::Runeword => "stats runeword",
            };
            let s: Vec<String> = list.stats.iter().map(|s| format!("{}/{}={}", s.id, s.param, s.value)).collect();
            o.insert(key, s.join(" "));
        }
    }
    (o, done)
}

fn legacy_quality(q: &QualityData) -> String {
    let row = |r: &QualityRow| match r {
        QualityRow::NotSent => "-".to_string(),
        QualityRow::NoRow => "4095".to_string(),
        QualityRow::Row(r) => r.to_string(),
    };
    match q {
        QualityData::FileIndex(i) => format!("file {i}"),
        QualityData::Normal { charm_affix, monster_file, scroll_type } => {
            let charm = match charm_affix {
                Some(CharmAffix::Prefix(a)) => format!("prefix {a}"),
                Some(CharmAffix::Suffix(a)) => format!("suffix {a}"),
                None => "-".into(),
            };
            format!("normal charm {charm} body {} scroll {}", opt(*monster_file), opt(*scroll_type))
        }
        QualityData::Magic { affixes } => format!("magic {affixes:?}"),
        QualityData::Rare { names, affixes } => {
            let slots: Vec<String> = affixes.iter().flat_map(|(p, s)| [opt(*p), opt(*s)]).collect();
            format!("rare {names:?} {}", slots.join(","))
        }
        QualityData::Tempered { names } => format!("tempered {names:?}"),
        QualityData::Unique(r) | QualityData::Set(r) => format!("row {}", row(r)),
    }
}

/// The generated layout's fields in the same form; the flag says whether it decoded the item.
pub fn generated(frame: &[u8], t: &impl SaveTables) -> (Fields, bool) {
    let mut o = Fields::new();
    let header = if frame[0] == 0x9c { ITEM_WORLD_HEADER } else { ITEM_OWNED_HEADER };
    let len = frame.get(2).map_or(0, |&n| usize::from(n)).min(frame.len());
    let Some(body) = frame.get(header..len) else {
        o.insert("error", "short frame".into());
        return (o, false);
    };
    let it = match decode_item(body, ItemForm::Client, t) {
        Ok(it) => it,
        Err(e) => {
            o.insert("error", e.msg);
            return (o, false);
        }
    };
    o.insert("flags", format!("{:#x}", it.flags));
    o.insert("format", it.format.to_string());
    o.insert("mode", it.mode.to_string());
    match (&it.ground, &it.stored) {
        (Some(g), _) => o.insert("loc", format!("ground {},{}", g.x, g.y)),
        (_, Some(s)) => o.insert("loc", format!("stored {} {},{} page {}", s.body_loc, s.x, s.y, s.page)),
        _ => o.insert("loc", "-".into()),
    };
    if let Some(c) = &it.compact {
        if let Some(e) = &c.ear {
            o.insert("ear", format!("{} {} {}", e.class, e.level, name(&e.name)));
        }
        if let Some(k) = &c.coded {
            o.insert("code", code_str(k.code.to_le_bytes()));
            if let Some(g) = &k.gold {
                o.insert("gold", g.amount.to_string());
            }
            if let Some(q) = k.quest_difficulty {
                o.insert("quest_difficulty", format!("{:?}", Some(q as i64 - add(t, 356))));
            }
        }
        return (o, true);
    }
    let Some(c) = &it.complete else { return (o, false) };
    o.insert("code", code_str(c.code.to_le_bytes()));
    let Some(r) = &c.rest else {
        return (o, true);
    };
    o.insert("n_socketed", r.n_socketed.to_string());
    o.insert("ilvl", r.ilvl.to_string());
    o.insert("quality", r.quality.to_string());
    o.insert("gfx", opt(r.gfx));
    o.insert("auto_affix", opt(r.auto_affix));
    let q = match &r.quality_data {
        l::CompleteRestQualityData::FileIndex(f) => Some(format!("file {}", f.index)),
        l::CompleteRestQualityData::NormalData(n) => {
            let charm = match &n.charm {
                Some(c) if c.prefix => format!("prefix {}", c.affix),
                Some(c) => format!("suffix {}", c.affix),
                None => "-".into(),
            };
            Some(format!("normal charm {charm} body {} scroll {}", opt(n.body_part), opt(n.scroll)))
        }
        l::CompleteRestQualityData::Magic(m) => Some(format!("magic {:?}", m.prefix.zip(m.suffix))),
        l::CompleteRestQualityData::QualityRow(q) => Some(format!("row {}", opt(q.row))),
        l::CompleteRestQualityData::Rare(x) => {
            let slots: Vec<String> = x.affixes.iter().map(|s| opt(s.affix)).collect();
            Some(format!("rare {:?} {}", x.name1.zip(x.name2), slots.join(",")))
        }
        l::CompleteRestQualityData::Tempered(x) => Some(format!("tempered {:?}", x.name1.zip(x.name2))),
        l::CompleteRestQualityData::NoCase => None,
    };
    if let Some(q) = q {
        o.insert("quality_data", q);
    }
    o.insert("runeword", opt(r.runeword));
    if let Some(e) = &r.ear {
        o.insert("ear", format!("{} {} {}", e.class, e.level, name(&e.name)));
    }
    if let Some(n) = &r.personal_name {
        o.insert("personal_name", name(n));
    }
    o.insert("armor_class", opt(r.armor_class.map(|v| v as i64 - add(t, 31))));
    o.insert(
        "durability",
        format!("{:?}", r.durability.as_ref().map(|d| (d.max as i64 - add(t, 73), d.current.map(|c| c as i64 - add(t, 72))))),
    );
    o.insert("gold", opt(r.gold.as_ref().map(|g| g.amount)));
    o.insert("quantity", opt(r.quantity));
    o.insert("sockets", opt(r.sockets));
    let stat_list = |list: &l::StatList| -> String {
        let mut out = Vec::new();
        for s in list.stats.iter().filter(|s| s.id != 511) {
            let values = [(s.id, s.value), (s.id + 1, s.value2), (s.id + 2, s.value3)];
            for (k, (id, v)) in values.into_iter().enumerate() {
                if let Some(v) = v {
                    let param = if k == 0 { s.param.unwrap_or(0) } else { 0 };
                    out.push(format!("{id}/{param}={}", v as i64 - add(t, id)));
                }
            }
        }
        out.join(" ")
    };
    let mut set_mask = None;
    match &r.stats {
        Some(l::CompleteRestStats::PlainStatLists(p)) => {
            o.insert("stats base", stat_list(&p.base));
            if let Some(rw) = &p.runeword {
                o.insert("stats runeword", stat_list(rw));
            }
        }
        Some(l::CompleteRestStats::SetStatLists(s)) => {
            set_mask = Some(s.mask);
            o.insert("stats base", stat_list(&s.base));
            for (key, list) in [
                ("stats set1", &s.set1),
                ("stats set2", &s.set2),
                ("stats set3", &s.set3),
                ("stats set4", &s.set4),
                ("stats set5", &s.set5),
                ("stats runeword", &s.runeword),
            ] {
                if let Some(list) = list {
                    o.insert(key, stat_list(list));
                }
            }
        }
        _ => {}
    }
    o.insert("set_mask", opt(set_mask));
    (o, true)
}
