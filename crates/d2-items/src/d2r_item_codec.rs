//! D2R item records (`spec/items/d2r_item.toml`) as the item model of [`crate::item_codec`].
//!
//! A D2R item maps to the same [`Item`] as a classic one: the fields both formats have keep their meaning (stat
//! values without `Save Add`, the same flags, quality rows and runeword field). What only the D2R format holds is
//! kept apart in [`D2rItemData`], so an item reads and writes back to the same bits and a converter can tell what
//! has no classic place.

use d2_tables::SaveTables;

use crate::item_codec::{Item, TablesData, item_from_layout, layout_from_item};
use crate::layout::d2r_item as d2r;
use crate::layout::item as classic;

/// Item flag: the item carries chronicle data.
pub const F_CHRONICLE: u32 = 0x1000_0000;
/// Item flag: the chronicle entry is the compact one (one recipient).
pub const F_CHRONICLE_COMPACT: u32 = 0x2000_0000;

/// The fields of a D2R item that the classic item has no place for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct D2rItemData {
    /// The realm data, four words when present.
    pub realm: Option<Vec<u32>>,
    /// The player-gold bit after a gold amount.
    pub player_gold: bool,
    /// The chronicle data (flag [`F_CHRONICLE`]).
    pub chronicle: Option<d2r::Chronicle>,
    /// The advanced stash stack size.
    pub stash_stack: Option<u8>,
}

impl D2rItemData {
    /// Whether the item holds any D2R-only data.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

fn name_chars(e: &d2r::Name7) -> Vec<u8> {
    e.chars.clone()
}

fn ear_name(n: &d2r::EarName) -> Result<Vec<u8>, String> {
    match n {
        d2r::EarName::Name7(n) => Ok(name_chars(n)),
        d2r::EarName::Name8(n) => Ok(n.chars.clone()),
        d2r::EarName::NoCase => Err("an ear without a name".into()),
    }
}

fn personal_name(n: &d2r::CompleteRestPersonalName) -> Result<Vec<u8>, String> {
    match n {
        d2r::CompleteRestPersonalName::Name7(n) => Ok(name_chars(n)),
        d2r::CompleteRestPersonalName::Name8(n) => Ok(n.chars.clone()),
        d2r::CompleteRestPersonalName::NoCase => Err("a personal name without characters".into()),
    }
}

fn classic_ear(e: &d2r::Ear) -> Result<classic::Ear, String> {
    Ok(classic::Ear { class: e.class, level: e.level, name: ear_name(&e.name)? })
}

fn classic_gold(g: &Option<d2r::GoldAmount>, data: &mut D2rItemData) -> Option<classic::GoldAmount> {
    g.as_ref().map(|g| {
        data.player_gold |= g.player_gold;
        classic::GoldAmount { big: g.big, amount: g.amount }
    })
}

fn take_realm(r: &d2r::Realm, data: &mut D2rItemData) -> classic::Realm {
    if r.present {
        data.realm = Some(r.data.clone().unwrap_or_default());
    }
    classic::Realm { present: false, data: None }
}

fn classic_list(l: &d2r::StatList) -> classic::StatList {
    classic::StatList {
        stats: l
            .stats
            .iter()
            .map(|s| classic::Stat { id: s.id, param: s.param, value: s.value, value2: s.value2, value3: s.value3 })
            .collect(),
    }
}

fn d2r_list(l: &classic::StatList) -> d2r::StatList {
    d2r::StatList {
        stats: l
            .stats
            .iter()
            .map(|s| d2r::Stat { id: s.id, param: s.param, value: s.value, value2: s.value2, value3: s.value3 })
            .collect(),
    }
}

fn classic_quality(q: &d2r::CompleteRestQualityData) -> classic::CompleteRestQualityData {
    use classic::CompleteRestQualityData as C;
    use d2r::CompleteRestQualityData as D;
    match q {
        D::FileIndex(f) => C::FileIndex(classic::FileIndex { index: f.index }),
        D::NormalData(n) => C::NormalData(classic::NormalData {
            charm: n.charm.as_ref().map(|c| classic::CharmAffix { prefix: c.prefix, affix: c.affix }),
            body_part: n.body_part,
            scroll: n.scroll,
        }),
        D::Magic(m) => C::Magic(classic::Magic { prefix: Some(m.prefix), suffix: Some(m.suffix) }),
        D::QualityRow(r) => C::QualityRow(classic::QualityRow { row: Some(r.row) }),
        D::Rare(r) => C::Rare(classic::Rare {
            name1: Some(r.name1),
            name2: Some(r.name2),
            affixes: r.affixes.iter().map(|a| classic::RareSlot { present: a.present, affix: a.affix }).collect(),
        }),
        D::Tempered(t) => C::Tempered(classic::Tempered { name1: Some(t.name1), name2: Some(t.name2) }),
        D::NoCase => C::NoCase,
    }
}

fn d2r_quality(q: &classic::CompleteRestQualityData) -> d2r::CompleteRestQualityData {
    use classic::CompleteRestQualityData as C;
    use d2r::CompleteRestQualityData as D;
    match q {
        C::FileIndex(f) => D::FileIndex(d2r::FileIndex { index: f.index }),
        C::NormalData(n) => D::NormalData(d2r::NormalData {
            charm: n.charm.as_ref().map(|c| d2r::CharmAffix { prefix: c.prefix, affix: c.affix }),
            body_part: n.body_part,
            scroll: n.scroll,
        }),
        C::Magic(m) => D::Magic(d2r::Magic { prefix: m.prefix.unwrap_or(0), suffix: m.suffix.unwrap_or(0) }),
        C::QualityRow(r) => D::QualityRow(d2r::QualityRow { row: r.row.unwrap_or(0) }),
        C::Rare(r) => D::Rare(d2r::Rare {
            name1: r.name1.unwrap_or(0),
            name2: r.name2.unwrap_or(0),
            affixes: r.affixes.iter().map(|a| d2r::RareSlot { present: a.present, affix: a.affix }).collect(),
        }),
        C::Tempered(t) => D::Tempered(d2r::Tempered { name1: t.name1.unwrap_or(0), name2: t.name2.unwrap_or(0) }),
        C::NoCase => D::NoCase,
    }
}

fn classic_stats(s: &d2r::CompleteRestStats) -> classic::CompleteRestStats {
    use classic::CompleteRestStats as C;
    use d2r::CompleteRestStats as D;
    match s {
        D::PlainStatLists(p) => C::PlainStatLists(classic::PlainStatLists {
            base: classic_list(&p.base),
            runeword: p.runeword.as_ref().map(classic_list),
        }),
        D::SetStatLists(s) => C::SetStatLists(classic::SetStatLists {
            mask: s.mask,
            base: classic_list(&s.base),
            set1: s.set1.as_ref().map(classic_list),
            set2: s.set2.as_ref().map(classic_list),
            set3: s.set3.as_ref().map(classic_list),
            set4: s.set4.as_ref().map(classic_list),
            set5: s.set5.as_ref().map(classic_list),
            runeword: s.runeword.as_ref().map(classic_list),
        }),
        D::NoCase => C::NoCase,
    }
}

fn d2r_stats(s: &classic::CompleteRestStats) -> d2r::CompleteRestStats {
    use classic::CompleteRestStats as C;
    use d2r::CompleteRestStats as D;
    match s {
        C::PlainStatLists(p) => D::PlainStatLists(d2r::PlainStatLists {
            base: d2r_list(&p.base),
            runeword: p.runeword.as_ref().map(d2r_list),
        }),
        C::SetStatLists(s) => D::SetStatLists(d2r::SetStatLists {
            mask: s.mask,
            base: d2r_list(&s.base),
            set1: s.set1.as_ref().map(d2r_list),
            set2: s.set2.as_ref().map(d2r_list),
            set3: s.set3.as_ref().map(d2r_list),
            set4: s.set4.as_ref().map(d2r_list),
            set5: s.set5.as_ref().map(d2r_list),
            runeword: s.runeword.as_ref().map(d2r_list),
        }),
        C::NoCase => D::NoCase,
    }
}

/// The item format of a D2R item: `format + 99` with the high bit (101: an expansion item), else `format`.
pub fn item_format(high: bool, format: u8) -> u32 {
    u32::from(format) + if high { 99 } else { 0 }
}

/// The two D2R format fields of an item format; `None` when it has no D2R form.
pub fn d2r_format(format: u32) -> Option<(bool, u8)> {
    let (high, low) = if format >= 99 { (true, format - 99) } else { (false, format) };
    (low <= 3).then_some((high, low as u8))
}

/// The item model of one D2R item, without its socketed children (they follow as items of their own), and its
/// D2R-only data. `t` are the tables the save was written with.
pub fn item_from_d2r(l: &d2r::D2rItem, t: &dyn SaveTables) -> Result<(Item, D2rItemData), String> {
    let mut data = D2rItemData::default();
    let mut c = classic::Item {
        flags: l.flags,
        format: item_format(l.format_high, l.format) as u16,
        mode: l.mode,
        ground: l.ground.as_ref().map(|g| classic::GroundPos { x: g.x, y: g.y }),
        stored: l.stored.as_ref().map(|s| classic::StoredPos { body_loc: s.body_loc, x: s.x, y: s.y, page: s.page }),
        ..classic::Item::default()
    };
    if let Some(b) = &l.compact {
        c.compact = Some(classic::CompactBody {
            ear: b.ear.as_ref().map(classic_ear).transpose()?,
            coded: b.coded.as_ref().map(|k| classic::CompactCoded {
                code: k.code,
                gold: classic_gold(&k.gold, &mut data),
                quest_difficulty: k.quest_difficulty,
            }),
            realm: Some(take_realm(&b.realm, &mut data)),
        });
        data.stash_stack = b.stack_size.or(b.stash_stack.as_ref().and_then(|s| s.size));
    }
    if let Some(b) = &l.complete {
        let r = &b.rest;
        let quantity = r.quantity.or(r.counted.as_ref().and_then(|c| c.quantity));
        c.complete = Some(classic::CompleteBody {
            code: b.code,
            rest: Some(classic::CompleteRest {
                n_socketed: r.n_socketed,
                seed: Some(r.seed),
                ilvl: r.ilvl,
                quality: r.quality,
                has_gfx: r.has_gfx,
                gfx: r.gfx,
                has_auto_affix: r.has_auto_affix,
                auto_affix: r.auto_affix,
                quality_data: classic_quality(&r.quality_data),
                runeword: r.runeword,
                ear: r.ear.as_ref().map(classic_ear).transpose()?,
                personal_name: r.personal_name.as_ref().map(personal_name).transpose()?,
                realm: Some(take_realm(&r.realm, &mut data)),
                armor_class: r.armor_class,
                durability: r.durability.as_ref().map(|d| classic::Durability { max: d.max, current: d.current }),
                gold: classic_gold(&r.gold, &mut data),
                quantity,
                sockets: r.sockets,
                stats: Some(classic_stats(&r.stats)),
            }),
        });
        data.chronicle = r.chronicle.clone();
        data.stash_stack = r.stack_size.or(r.stash_stack.as_ref().and_then(|s| s.size));
    }
    let item = item_from_layout(&c, &TablesData(t))?;
    Ok((item, data))
}

fn d2r_chars(name: &[u8], version: u32) -> Result<(bool, Vec<u8>), String> {
    let wide = version > 97;
    if !wide && name.iter().any(|&c| c > 0x7F) {
        return Err(format!("a name character above 0x7F has no form in save version {version}"));
    }
    Ok((wide, name.iter().copied().chain([0]).collect()))
}

fn d2r_ear(e: &crate::item_codec::Ear, version: u32) -> Result<d2r::Ear, String> {
    let (wide, chars) = d2r_chars(&e.name, version)?;
    let name = if wide { d2r::EarName::Name8(d2r::Name8 { chars }) } else { d2r::EarName::Name7(d2r::Name7 { chars }) };
    Ok(d2r::Ear { class: e.class as u8, level: e.level as u8, name })
}

fn d2r_gold(g: &Option<classic::GoldAmount>, data: &D2rItemData) -> Option<d2r::GoldAmount> {
    g.as_ref().map(|g| d2r::GoldAmount { big: g.big, amount: g.amount, player_gold: data.player_gold })
}

fn d2r_realm(data: &D2rItemData) -> d2r::Realm {
    d2r::Realm { present: data.realm.is_some(), data: data.realm.clone() }
}

/// The D2R item of save version `version` for an item model and its D2R-only data, without its socketed children;
/// the inverse of [`item_from_d2r`]. `pad_bits` are the unread bits of the last byte.
pub fn d2r_from_item(
    it: &Item,
    data: &D2rItemData,
    pad_bits: u8,
    version: u32,
    t: &dyn SaveTables,
) -> Result<d2r::D2rItem, String> {
    let code = it.code_str();
    if it.realm.is_some() {
        return Err(format!("{code}: classic realm data has no D2R form"));
    }
    let l = layout_from_item(it, &TablesData(t))?;
    let (format_high, format) =
        d2r_format(it.format).ok_or_else(|| format!("{code}: item format {} has no D2R form", it.format))?;
    let base = t.base(it.code);
    let stash_stackable = base.is_some_and(|b| b.advanced_stash_stackable);
    let stackable = base.is_some_and(|b| b.stackable);
    let stack_size = if (100..=101).contains(&version) && stash_stackable && it.ear.is_none() {
        Some(data.stash_stack.ok_or_else(|| format!("{code}: no stash stack size"))?)
    } else {
        None
    };
    let stash_stack =
        (version >= 102).then(|| d2r::StashStack { present: data.stash_stack.is_some(), size: data.stash_stack });
    let mut out = d2r::D2rItem {
        flags: it.flags,
        format_high,
        format,
        mode: l.mode,
        ground: l.ground.as_ref().map(|g| d2r::GroundPos { x: g.x, y: g.y }),
        stored: l.stored.as_ref().map(|s| d2r::StoredPos { body_loc: s.body_loc, x: s.x, y: s.y, page: s.page }),
        compact: None,
        complete: None,
        trailing: Vec::new(),
        pad_bits,
    };
    if let Some(c) = &l.compact {
        out.compact = Some(d2r::CompactBody {
            ear: it.ear.as_ref().map(|e| d2r_ear(e, version)).transpose()?,
            coded: c.coded.as_ref().map(|k| d2r::CompactCoded {
                code: k.code,
                gold: d2r_gold(&k.gold, data),
                quest_difficulty: k.quest_difficulty,
            }),
            realm: d2r_realm(data),
            stack_size,
            stash_stack,
        });
    } else {
        let b = l.complete.as_ref().ok_or_else(|| format!("{code}: neither a compact nor a complete item"))?;
        let r = b.rest.as_ref().ok_or_else(|| format!("{code}: a save item has its complete fields"))?;
        let personal_name = match (&it.ear, &it.name) {
            (None, Some(name)) => {
                let (wide, chars) = d2r_chars(name, version)?;
                Some(if wide {
                    d2r::CompleteRestPersonalName::Name8(d2r::Name8 { chars })
                } else {
                    d2r::CompleteRestPersonalName::Name7(d2r::Name7 { chars })
                })
            }
            _ => None,
        };
        let quantity = it.ext.as_ref().and_then(|e| e.quantity).map(|q| q as u16);
        let (quantity, counted) = if version >= 105 {
            (None, Some(d2r::CountedQuantity { present: quantity.is_some(), quantity }))
        } else {
            if quantity.is_some() != stackable {
                return Err(format!("{code}: a quantity only on a stackable item in save version {version}"));
            }
            (quantity, None)
        };
        if data.chronicle.is_some() != (it.flags & F_CHRONICLE != 0) || (data.chronicle.is_some() && version < 100) {
            return Err(format!("{code}: chronicle data and flag disagree for save version {version}"));
        }
        out.complete = Some(d2r::CompleteBody {
            code: b.code,
            rest: d2r::CompleteRest {
                n_socketed: r.n_socketed,
                seed: r.seed.unwrap_or(0),
                ilvl: r.ilvl,
                quality: r.quality,
                has_gfx: r.has_gfx,
                gfx: r.gfx,
                has_auto_affix: r.has_auto_affix,
                auto_affix: r.auto_affix,
                quality_data: d2r_quality(&r.quality_data),
                runeword: r.runeword,
                ear: it.ear.as_ref().map(|e| d2r_ear(e, version)).transpose()?,
                personal_name,
                realm: d2r_realm(data),
                armor_class: r.armor_class,
                durability: r.durability.as_ref().map(|d| d2r::Durability { max: d.max, current: d.current }),
                gold: d2r_gold(&r.gold, data),
                quantity,
                counted,
                sockets: r.sockets,
                stats: d2r_stats(r.stats.as_ref().unwrap_or(&classic::CompleteRestStats::NoCase)),
                chronicle: data.chronicle.clone(),
                stack_size,
                stash_stack,
            },
        });
    }
    Ok(out)
}
