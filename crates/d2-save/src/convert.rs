//! A D2R character as a classic 1.14d character.
//!
//! [`to_classic`] keeps everything that has a classic place: the header fields both formats share, quests,
//! waypoints, NPC introductions, character stats, skill ranks and the items (item codes as the classic base codes,
//! stat values written with the classic save widths when the character is written). What has no classic place is a
//! [`Loss`] in the [`Report`]: an item code, quality row, runeword, skill or hireling the classic tables don't have,
//! a value outside a classic width, and D2R-only data (chronicle, stash stack, realm data, ladder data and the
//! rest). With [`Policy::Refuse`] a report with losses refuses the conversion; [`Policy::Drop`] leaves those parts
//! out and returns the report of what was left out. Nothing is clamped.
//!
//! Derived data the classic game rebuilds (the D2R character select preview) is a [`Report::notes`] entry, not a
//! loss. A shared stash (.d2i) has no classic counterpart and is not converted ([`FormatError::SharedStash`]).
//!
//! [`FormatError::SharedStash`]: crate::d2r::FormatError::SharedStash

use std::fmt;

use d2_items::d2r_item_codec::{D2rItemData, F_CHRONICLE, F_CHRONICLE_COMPACT};
use d2_items::item_codec::{F_COMPACT, F_PERSONALIZED, Quality, Stat, grouped};
use d2_tables::SaveTables;

use crate::character::{CLASSIC_NAME_MAX, Character, ClassicData, D2rData, Golem, NAME_FIELD, SavedItem};
use crate::d2r::{LAST_CLASSIC_CLASS, game_version};
use crate::layout::char_stats::CharStat;
use crate::layout::d2r_head::HeaderLadder;
use crate::layout::head::{SkillKey, SkillSelection};

/// The unique id of a unique item that has no uniqueitems row.
pub const NO_UNIQUE_ROW: u32 = 0xFFF;

/// A table whose rows a save field indexes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// A magic prefix id (0: none).
    MagicPrefix,
    /// A magic suffix id (0: none).
    MagicSuffix,
    /// The automatic affix id of an item.
    AutoAffix,
    /// A rare or crafted name id (the first or second name).
    RareName,
    /// A uniqueitems row.
    UniqueItem,
    /// A setitems row.
    SetItem,
    /// A monstats row (a body part's monster).
    Monster,
    /// The runeword field of an item.
    Runeword,
    /// A skill id.
    Skill,
    /// A hireling `Id`.
    Hireling,
}

/// The rows the classic tables have.
pub trait ClassicRows {
    /// Whether the classic tables have `index` of `row`, as a save stores it.
    fn has(&self, row: Row, index: u32) -> bool;
}

/// What a loss is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossKind {
    /// A header field.
    Header,
    /// A character stat.
    CharStat,
    /// A whole item record with its socketed items.
    Item,
    /// One stat of an item.
    ItemStat,
    /// A D2R-only field of an item.
    ItemField,
    /// The hireling and its items.
    Mercenary,
    /// Bytes after the last section.
    Trailing,
}

/// One part of the character the classic format has no place for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loss {
    pub kind: LossKind,
    /// Where: the header, a stat, an item ("player item 3 'rin '").
    pub at: String,
    pub what: String,
}

impl fmt::Display for Loss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.at, self.what)
    }
}

/// What a conversion leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Parts with no classic place; [`Policy::Refuse`] refuses a conversion with any.
    pub losses: Vec<Loss>,
    /// Derived data not carried over (rebuilt by the game).
    pub notes: Vec<String>,
}

impl Report {
    fn loss(&mut self, kind: LossKind, at: impl Into<String>, what: impl Into<String>) {
        self.losses.push(Loss { kind, at: at.into(), what: what.into() });
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.losses.is_empty() {
            writeln!(f, "no losses")?;
        }
        for l in &self.losses {
            writeln!(f, "loss: {l}")?;
        }
        for n in &self.notes {
            writeln!(f, "note: {n}")?;
        }
        Ok(())
    }
}

/// What to do with parts that have no classic place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Refuse the conversion when the report has losses.
    Refuse,
    /// Leave those parts out.
    Drop,
}

/// Why a conversion did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConvertError {
    /// The report has losses and the policy is [`Policy::Refuse`].
    Refused(Report),
    /// The character cannot be a classic character at all (its name, class or bound demon).
    Impossible(String),
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(r) => write!(
                f,
                "{} part(s) have no classic place; the conversion leaves them out only when asked to:\n{r}",
                r.losses.len()
            ),
            Self::Impossible(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for ConvertError {}

/// A converted character and what the conversion left out.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    pub character: Character,
    pub report: Report,
}

/// The classic form of `c`, checked against the classic tables (`tables`: the save columns, `rows`: the indexed
/// rows). A character without D2R data is returned as it is.
pub fn to_classic(
    c: &Character,
    tables: &dyn SaveTables,
    rows: &dyn ClassicRows,
    policy: Policy,
) -> Result<Conversion, ConvertError> {
    let mut out = c.clone();
    let mut report = Report::default();
    let Some(d) = out.d2r.take() else {
        return Ok(Conversion { character: out, report });
    };
    check_name(&out.header.name)?;
    if out.header.class > LAST_CLASSIC_CLASS {
        return Err(ConvertError::Impossible(format!("class {} is not a classic class", out.header.class)));
    }
    if d.demon.as_ref().is_some_and(|section| section.present != 0 || section.demon.is_some()) {
        return Err(ConvertError::Impossible("a bound demon cannot be converted to classic".into()));
    }
    let cx = Cx { tables, rows };
    header(&mut out, &d, &cx, &mut report);
    let mut name_field = out.header.name.clone();
    name_field.resize(NAME_FIELD, 0);
    out.classic = ClassicData { name_field, ..ClassicData::default() };
    char_stats(&mut out, &cx, &mut report);
    let i = &mut out.items;
    item_list(&mut i.player, "player", &cx, &mut report);
    for (k, corpse) in i.corpses.iter_mut().enumerate() {
        item_list(&mut corpse.items, &format!("corpse {k}"), &cx, &mut report);
    }
    if let Some(Some(list)) = &mut i.mercenary {
        item_list(list, "mercenary", &cx, &mut report);
    }
    if let Some(g) = &mut i.golem
        && let Some(item) = &g.item
    {
        let mut one = vec![item.clone()];
        item_list(&mut one, "golem", &cx, &mut report);
        *g = match one.pop() {
            Some(item) => Golem { present: g.present, item: Some(item) },
            None => Golem { present: 0, item: None },
        };
    }
    if !out.trailing.is_empty() {
        report.loss(LossKind::Trailing, "end of file", format!("{} bytes after the last section", out.trailing.len()));
        out.trailing.clear();
    }
    if d.demon.is_some() {
        report.notes.push("the empty demon section of a Reign of the Warlock save is not carried over".into());
    }
    if policy == Policy::Refuse && !report.losses.is_empty() {
        return Err(ConvertError::Refused(report));
    }
    Ok(Conversion { character: out, report })
}

struct Cx<'a> {
    tables: &'a dyn SaveTables,
    rows: &'a dyn ClassicRows,
}

fn check_name(name: &[u8]) -> Result<(), ConvertError> {
    if name.is_empty() || name.len() > CLASSIC_NAME_MAX || !name.iter().all(|b| b.is_ascii_graphic()) {
        return Err(ConvertError::Impossible(format!(
            "the name {:?} is not a classic name (1 to {CLASSIC_NAME_MAX} ASCII characters)",
            String::from_utf8_lossy(name)
        )));
    }
    Ok(())
}

/// The skill id of a hotkey or selection; `None` for an empty one.
fn skill_of(raw: u16) -> Option<u32> {
    let id = raw & 0x7FFF;
    (id != 0x7FFF).then_some(u32::from(id))
}

fn header(out: &mut Character, d: &D2rData, cx: &Cx, report: &mut Report) {
    let gv = d.game_version();
    if gv == game_version::WARLOCK {
        report.loss(
            LossKind::Header,
            "header",
            "game version 3 (Reign of the Warlock mode); the character becomes an expansion character",
        );
    }
    let (times, experiences, emblem) = match &d.ladder {
        HeaderLadder::LadderV97(l) => (l.save_times.clone(), l.experiences.clone(), l.guild_emblem_color),
        HeaderLadder::LadderV104(l) => (l.save_times.clone(), l.experiences.clone(), l.guild_emblem_color),
        HeaderLadder::NoCase => (Vec::new(), Vec::new(), 0),
    };
    if times.iter().any(|&t| t != 0) || experiences.iter().any(|&e| e != 0) {
        report.loss(LossKind::Header, "header", "ladder save times and experiences");
    }
    if emblem != 0 {
        report.loss(LossKind::Header, "header", format!("guild emblem color {emblem}"));
    }
    if d.reserved != 0 {
        report.loss(LossKind::Header, "header", format!("reserved header word {:#x}", d.reserved));
    }
    if d.version > 97
        && let Some(field) = &d.name_field
        && field.iter().any(|&b| b != 0)
    {
        report.loss(LossKind::Header, "header", "the 16-byte name field of a D2R header (the name is the preview name)");
    }
    if d.preview_items.iter().any(|p| p.code != 0) || !d.preview_name.is_empty() {
        report.notes.push("the D2R character select preview (items and name) is not carried over".into());
    }
    let h = &mut out.header;
    for (k, key) in h.skill_keys.iter_mut().enumerate() {
        if let Some(id) = skill_of(key.skill)
            && !cx.rows.has(Row::Skill, id)
        {
            report.loss(LossKind::Header, "header", format!("skill hotkey {k}: skill {id}"));
            *key = SkillKey { skill: 0xFFFF, key: 0 };
        }
    }
    for (k, sel) in h.selected_skills.iter_mut().enumerate() {
        if let Some(id) = skill_of(sel.skill)
            && !cx.rows.has(Row::Skill, id)
        {
            report.loss(LossKind::Header, "header", format!("selected skill {k}: skill {id}"));
            *sel = SkillSelection { skill: 0xFFFF, item_index: 0 };
        }
    }
    if h.merc.is_hired() && !cx.rows.has(Row::Hireling, u32::from(h.merc.hireling_id)) {
        let items = match &out.items.mercenary {
            Some(Some(list)) => list.iter().map(|i| i.records().len()).sum(),
            _ => 0,
        };
        report.loss(
            LossKind::Mercenary,
            "header",
            format!("hireling id {} and its {items} item record(s)", h.merc.hireling_id),
        );
        h.merc = Default::default();
        if out.items.mercenary.is_some() {
            out.items.mercenary = Some(None);
        }
    }
}

fn fits(stored: i64, bits: u32) -> bool {
    match bits {
        0 => stored == 0,
        32 => (i64::from(i32::MIN)..=i64::from(u32::MAX)).contains(&stored),
        1..=31 => (0..1i64 << bits).contains(&stored),
        _ => false,
    }
}

fn char_stats(out: &mut Character, cx: &Cx, report: &mut Report) {
    out.stats.stats.retain(|s: &CharStat| {
        if s.id == 511 {
            return true;
        }
        let problem = match cx.tables.stat(s.id) {
            None => Some("no classic stat".to_string()),
            Some(c) if c.csv_bits == 0 => Some("not a classic character stat".to_string()),
            Some(c) => {
                let value = s.value.unwrap_or(0);
                let param = s.param.unwrap_or(0);
                if !fits(value as i64, c.csv_bits) {
                    Some(format!("value {value} does not fit {} bits", c.csv_bits))
                } else if param >> c.csv_param.min(63) != 0 {
                    Some(format!("param {param} does not fit {} bits", c.csv_param))
                } else {
                    None
                }
            }
        };
        match problem {
            Some(p) => {
                report.loss(LossKind::CharStat, format!("character stat {}", s.id), p);
                false
            }
            None => true,
        }
    });
}

fn describe(it: &SavedItem, at: &str) -> String {
    format!("{at} '{}'", it.item.code_str())
}

fn item_list(list: &mut Vec<SavedItem>, place: &str, cx: &Cx, report: &mut Report) {
    let mut kept = Vec::new();
    for (k, mut it) in std::mem::take(list).into_iter().enumerate() {
        let at = format!("{place} item {k}");
        let mut problems = Vec::new();
        tree_problems(&it, "", cx, &mut problems);
        if problems.is_empty() {
            fix_fields(&mut it, &at, cx, report);
            kept.push(it);
        } else {
            let n = it.records().len();
            let what = format!(
                "the item{} left out: {}",
                if n > 1 { format!(" and its {} socketed item(s) are", n - 1) } else { " is".to_string() },
                problems.join("; ")
            );
            report.loss(LossKind::Item, describe(&it, &at), what);
        }
    }
    *list = kept;
}

fn has(cx: &Cx, row: Row, index: u32) -> bool {
    cx.rows.has(row, index)
}

/// Problems that keep an item (and its socketed items) out of the classic save.
fn tree_problems(it: &SavedItem, at: &str, cx: &Cx, out: &mut Vec<String>) {
    let item = &it.item;
    // A problem of a socketed item names it; one of the root item is the root's loss.
    let mut p = |s: String| out.push(if at.is_empty() { s } else { format!("{}: {s}", describe(it, at)) });
    if let Some(ear) = &item.ear {
        if ear.class > u32::from(LAST_CLASSIC_CLASS) {
            p(format!("an ear of class {}", ear.class));
        }
        if ear.name.iter().any(|&c| c > 0x7F) {
            p("an ear name with characters beyond 7 bits".into());
        }
    } else {
        match cx.tables.base(item.code) {
            None => p("no classic item of this code".into()),
            Some(b) => {
                let quantity = item.ext.as_ref().and_then(|e| e.quantity);
                if item.flags & F_COMPACT == 0 && b.stackable && quantity.is_none() {
                    p("a stackable item without a quantity".into());
                }
            }
        }
    }
    let width = |id: u16, v: i64| -> Option<String> {
        match cx.tables.stat(id) {
            None => Some(format!("no classic stat {id}")),
            Some(c) if fits(v + c.save_add, c.save_bits) => None,
            Some(c) => Some(format!("value {v} of stat {id} does not fit {} bits with add {}", c.save_bits, c.save_add)),
        }
    };
    if let Some(q) = item.quest_diff
        && let Some(e) = width(356, q)
    {
        p(e);
    }
    if let Some(e) = &item.ext {
        for (id, v) in [(31, e.defense), (73, e.max_dur), (72, e.cur_dur), (194, e.sockets.map(i64::from))] {
            if let Some(v) = v
                && let Some(e) = width(id, v)
            {
                p(e);
            }
        }
        let mut row = |r: Row, i: u32, what: &str| {
            if !has(cx, r, i) {
                p(format!("{what} {i} is not a classic row"));
            }
        };
        if let Some(a) = e.auto_affix {
            row(Row::AutoAffix, a, "automatic affix");
        }
        if let Some(rw) = e.runeword {
            row(Row::Runeword, rw, "runeword");
        }
        match &e.quality {
            Quality::Normal(n) => {
                if let Some((prefix, affix)) = n.charm {
                    row(if prefix != 0 { Row::MagicPrefix } else { Row::MagicSuffix }, affix, "charm affix");
                }
                if let Some(m) = n.body_part {
                    row(Row::Monster, m, "body part monster");
                }
            }
            Quality::Magic { prefix, suffix } => {
                if *prefix != 0 {
                    row(Row::MagicPrefix, *prefix, "magic prefix");
                }
                if *suffix != 0 {
                    row(Row::MagicSuffix, *suffix, "magic suffix");
                }
            }
            Quality::Set(r) => row(Row::SetItem, *r, "set item"),
            // A unique item without a row of its own (the all-ones id) is the same in both formats.
            Quality::Unique(r) if *r == NO_UNIQUE_ROW => {}
            Quality::Unique(r) => row(Row::UniqueItem, *r, "unique item"),
            Quality::Rare { name1, name2, affixes } | Quality::Crafted { name1, name2, affixes } => {
                row(Row::RareName, *name1, "rare name");
                row(Row::RareName, *name2, "rare name");
                for (k, a) in affixes.iter().enumerate() {
                    if let Some(a) = a {
                        row(if k % 2 == 0 { Row::MagicPrefix } else { Row::MagicSuffix }, *a, "rare affix");
                    }
                }
            }
            Quality::Tempered { name1, name2 } => {
                row(Row::RareName, *name1, "tempered name");
                row(Row::RareName, *name2, "tempered name");
            }
            Quality::Low(_) | Quality::Superior(_) | Quality::Other(_) => {}
        }
    }
    for (k, s) in it.socketed.iter().enumerate() {
        tree_problems(s, &format!("socketed item {k}"), cx, out);
    }
}

/// Leaves out the D2R-only fields and the stats without a classic place of an item kept in the save.
fn fix_fields(it: &mut SavedItem, at: &str, cx: &Cx, report: &mut Report) {
    let here = describe(it, at);
    let d = std::mem::take(&mut it.d2r);
    let D2rItemData { realm, player_gold, chronicle, stash_stack } = d;
    let mut field = |what: String| report.loss(LossKind::ItemField, here.clone(), what);
    if realm.is_some() {
        field("D2R realm data".into());
    }
    if player_gold {
        field("the player-gold bit".into());
    }
    if chronicle.is_some() {
        field("chronicle data".into());
        it.item.flags &= !(F_CHRONICLE | F_CHRONICLE_COMPACT);
    }
    if let Some(n) = stash_stack {
        field(format!("advanced stash stack size {n}"));
    }
    let item = &mut it.item;
    if item.ear.is_none()
        && let Some(name) = &item.name
        && name.iter().any(|&c| c > 0x7F)
    {
        field(format!("personal name {:?} with characters beyond 7 bits", String::from_utf8_lossy(name)));
        item.name = None;
        item.flags &= !F_PERSONALIZED;
    }
    let stackable = cx.tables.base(item.code).is_some_and(|b| b.stackable);
    if let Some(e) = &mut item.ext {
        if !stackable && let Some(q) = e.quantity.take() {
            field(format!("quantity {q} of an item the classic tables don't stack"));
        }
        for (n, list) in e.lists.iter_mut().enumerate() {
            stat_list(list, &here, n, cx, report);
        }
    }
    for (k, s) in it.socketed.iter_mut().enumerate() {
        fix_fields(s, &format!("{at} socketed {k}"), cx, report);
    }
}

fn stat_problem(s: &Stat, cx: &Cx) -> Option<String> {
    let Ok(id) = u16::try_from(s.id) else { return Some("not an item stat id".into()) };
    let Some(c) = cx.tables.stat(id) else { return Some("no classic stat".into()) };
    if c.save_bits == 0 {
        return Some("not a classic item stat".into());
    }
    if !fits(s.value + c.save_add, c.save_bits) {
        return Some(format!("value {} does not fit {} bits with add {}", s.value, c.save_bits, c.save_add));
    }
    if c.save_param_bits < 32 && u64::from(s.param) >> c.save_param_bits != 0 && grouped(s.id).is_empty() {
        return Some(format!("param {} does not fit {} bits", s.param, c.save_param_bits));
    }
    None
}

fn stat_list(list: &mut Vec<Stat>, here: &str, n: usize, cx: &Cx, report: &mut Report) {
    let mut out = Vec::with_capacity(list.len());
    let mut i = 0;
    while i < list.len() {
        let group = 1 + grouped(list[i].id).len();
        let end = (i + group).min(list.len());
        let problems: Vec<String> =
            list[i..end].iter().filter_map(|s| stat_problem(s, cx).map(|p| format!("stat {}: {p}", s.id))).collect();
        if problems.is_empty() {
            out.extend_from_slice(&list[i..end]);
        } else {
            report.loss(LossKind::ItemStat, here.to_string(), format!("stat list {n}: {}", problems.join("; ")));
        }
        i = end;
    }
    *list = out;
}
