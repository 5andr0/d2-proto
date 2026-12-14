//! One character model for both save formats.
//!
//! [`read`] takes a classic 1.14d save (version 96) or a D2R save (versions 97 to 105) into a [`Character`];
//! [`write`] writes a character in the format the caller picks ([`SaveFormat`]). The model keeps every field both
//! formats share with its classic meaning (header, quests, waypoints, NPC introductions, character stats, skill
//! ranks, items with their socketed items, corpses, the mercenary and the iron golem). What only one format holds
//! is kept apart: [`ClassicData`] for the classic header fields, [`D2rData`] and [`SavedItem::d2r`] for the D2R
//! ones. A save read and written in its own format gives the same bytes.
//!
//! Writing a character that holds D2R data in the classic format goes through [`crate::convert::to_classic`],
//! which lists what has no classic place; [`write`] refuses it directly ([`SaveError::NeedsConversion`]). A D2R
//! save is written from a character read from a D2R save of the same version; a classic character has no D2R form
//! yet ([`SaveError::NoD2rData`]).
//!
//! Widths come from the caller's tables ([`SaveTables`]): the ones the save was written with (for a D2R save of an
//! older version, the tables of that version).

use std::fmt;

use d2_bits::{Error as LayoutError, ErrorKind, Reader, Writer};
use d2_items::d2r_item_codec::{D2rItemData, d2r_from_item, item_from_d2r};
use d2_items::item_codec::{Item, TablesData, item_from_layout, layout_from_item};
use d2_items::layout::d2r_item::D2rItem;
use d2_tables::SaveTables;

use crate::d2r::{self, D2rError, D2rSave, FormatError, SaveFormat, Unsupported, game_version};
use crate::layout::char_stats::{self, CharStats};
use crate::layout::d2r_head::{self as dh, D2rHead, HeaderLadder};
use crate::layout::d2r_item_lists as dl;
use crate::layout::head::{self as ch, Head, PlayerIntro, Quests, SkillKey, SkillSelection, Waypoints};
use crate::layout::item_lists as cl;
use crate::layout::skills::{self, Skills};
use crate::save_header::{VERSION as CLASSIC_VERSION, checksum};

/// The header status bit of an expansion character (classic saves and D2R saves up to version 103).
pub const STATUS_EXPANSION: u8 = 0x20;
/// The longest classic character name.
pub const CLASSIC_NAME_MAX: usize = 15;
pub(crate) const NAME_FIELD: usize = 16;

/// The header fields both formats hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// The character name (no NUL).
    pub name: Vec<u8>,
    /// Bit 0 is the active weapon set.
    pub weapon_switch: u32,
    /// The status byte without the expansion bit: 0x01 new, 0x04 hardcore, 0x08 died, 0x40 ladder.
    pub status: u8,
    /// Whether the character is an expansion character.
    pub expansion: bool,
    /// The title progression.
    pub progression: u8,
    /// The upper half of the save flags dword.
    pub unk_26: u16,
    pub class: u8,
    /// The stat count byte.
    pub stats: u8,
    /// The number of skill ranks of the "if" section.
    pub skills: u8,
    pub level: u8,
    pub create_time: u32,
    pub last_time: u32,
    pub play_time: u32,
    /// The 16 skill hotkeys.
    pub skill_keys: Vec<SkillKey>,
    /// Left, right, switch left and switch right.
    pub selected_skills: Vec<SkillSelection>,
    /// The character select appearance (16 bytes).
    pub component: Vec<u8>,
    /// The character select appearance colors (16 bytes).
    pub comp_color: Vec<u8>,
    /// Per difficulty, 0x80 active plus the act.
    pub town: Vec<u8>,
    pub map_seed: u32,
    pub merc: Mercenary,
}

/// The hireling record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mercenary {
    /// Bit 16: dead.
    pub flags: u32,
    pub seed: u32,
    /// The offset from the first name of the hireling row.
    pub name: u16,
    pub hireling_id: u16,
    pub experience: u32,
}

impl Mercenary {
    /// Whether the record holds a hireling (then the save has the mercenary's item list).
    pub fn is_hired(&self) -> bool {
        self.seed != 0 || self.name != 0 || self.experience != 0
    }
}

/// The classic header fields the D2R header has no place for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassicData {
    /// The 16-byte name field as read (bytes after the name's NUL included); empty: written from the name.
    pub name_field: Vec<u8>,
    /// The four reserved words after the hireling record.
    pub merc_reserved: Vec<u32>,
    pub guild_emblem_bg_color: u8,
    pub last_level: u32,
    pub last_town: u32,
    pub last_difficulty: u8,
    /// The 118 bytes at the end of the header.
    pub unk_d9: Vec<u8>,
}

impl Default for ClassicData {
    fn default() -> Self {
        Self {
            name_field: Vec::new(),
            merc_reserved: vec![0; 4],
            guild_emblem_bg_color: 0,
            last_level: 0,
            last_town: 0,
            last_difficulty: 0,
            unk_d9: vec![0; 118],
        }
    }
}

/// The D2R header and section fields the classic save has no place for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct D2rData {
    /// The save version (97 to 105).
    pub version: u32,
    /// The 16-byte name field up to version 103, as read.
    pub name_field: Option<Vec<u8>>,
    /// From version 104: the status bit 0x20 as stored (the game version says what the character is).
    pub status_bit_20: bool,
    /// The ladder block: save times, experiences, the guild emblem color and the game version.
    pub ladder: HeaderLadder,
    /// The character select items.
    pub preview_items: Vec<dh::PreviewItem>,
    /// The preview name field as read.
    pub preview_name: Vec<u8>,
    pub reserved: u64,
    /// The demon section (an empty one: a bound demon is not supported).
    pub demon: Option<dl::DemonSection>,
}

impl D2rData {
    /// The header game version ([`game_version`]).
    pub fn game_version(&self) -> u8 {
        match &self.ladder {
            HeaderLadder::LadderV97(l) => l.game_version,
            HeaderLadder::LadderV104(l) => l.game_version,
            HeaderLadder::NoCase => 0,
        }
    }
}

/// One item record with its socketed items.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedItem {
    /// The item model; its `socketed` is empty (the socketed items are [`SavedItem::socketed`]).
    pub item: Item,
    /// The unread bits of the record's last byte.
    pub pad_bits: u8,
    /// What only a D2R item holds (empty for a classic item).
    pub d2r: D2rItemData,
    pub socketed: Vec<SavedItem>,
}

impl SavedItem {
    /// The item with its socketed items inside ([`Item::socketed`]).
    pub fn tree(&self) -> Item {
        let mut item = self.item.clone();
        item.socketed = self.socketed.iter().map(SavedItem::tree).collect();
        item
    }

    /// This record and its socketed records, in file order.
    pub fn records(&self) -> Vec<&SavedItem> {
        let mut out = vec![self];
        for s in &self.socketed {
            out.extend(s.records());
        }
        out
    }
}

/// A corpse and its items.
#[derive(Clone, Debug, PartialEq)]
pub struct CorpseItems {
    pub unknown: u32,
    pub x: u32,
    pub y: u32,
    pub items: Vec<SavedItem>,
}

/// The iron golem section.
#[derive(Clone, Debug, PartialEq)]
pub struct Golem {
    /// The presence byte as read (0: no golem item).
    pub present: u8,
    pub item: Option<SavedItem>,
}

/// The item sections.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Items {
    /// The player's items.
    pub player: Vec<SavedItem>,
    pub corpses: Vec<CorpseItems>,
    /// The "jf" section of an expansion save: `None` when absent, `Some(None)` without a hireling list.
    pub mercenary: Option<Option<Vec<SavedItem>>>,
    /// The "kf" section of an expansion save: `None` when absent.
    pub golem: Option<Golem>,
}

/// A character of either save format.
#[derive(Clone, Debug, PartialEq)]
pub struct Character {
    pub header: Header,
    pub quests: Quests,
    pub waypoints: Waypoints,
    pub intro: PlayerIntro,
    /// The "gf" character stats (raw values of the save's `CSvBits`).
    pub stats: CharStats,
    /// The "if" skill ranks.
    pub skills: Vec<u8>,
    pub items: Items,
    /// The bytes after the last section.
    pub trailing: Vec<u8>,
    /// Classic-only header fields (defaults for a character read from a D2R save).
    pub classic: ClassicData,
    /// D2R-only data (`None` for a character read from a classic save).
    pub d2r: Option<D2rData>,
}

impl Character {
    /// The format this character was read from.
    pub fn format(&self) -> SaveFormat {
        match &self.d2r {
            Some(d) => SaveFormat::D2r(d.version),
            None => SaveFormat::Classic,
        }
    }

    /// The name as text.
    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.header.name).into_owned()
    }

    /// Every item record (socketed items after their item) with where it is.
    pub fn records(&self) -> Vec<(d2r::ItemPlace, &SavedItem)> {
        let i = &self.items;
        let mut out: Vec<_> = i.player.iter().flat_map(|r| r.records()).map(|r| (d2r::ItemPlace::Player, r)).collect();
        for (k, c) in i.corpses.iter().enumerate() {
            out.extend(c.items.iter().flat_map(|r| r.records()).map(|r| (d2r::ItemPlace::Corpse(k), r)));
        }
        for list in i.mercenary.iter().flatten() {
            out.extend(list.iter().flat_map(|r| r.records()).map(|r| (d2r::ItemPlace::Mercenary, r)));
        }
        for g in i.golem.iter().filter_map(|g| g.item.as_ref()) {
            out.extend(g.records().into_iter().map(|r| (d2r::ItemPlace::Golem, r)));
        }
        out
    }
}

/// A save read or write error.
#[derive(Clone, Debug, PartialEq)]
pub enum SaveError {
    /// Not a save of either format.
    Format(FormatError),
    /// A D2R save does not read or write.
    D2r(D2rError),
    /// The header size field is not the file length.
    Size { header: u32, file: usize },
    /// The stored checksum is not the checksum of the file.
    Checksum { stored: u32, computed: u32 },
    /// A section does not decode or encode.
    Layout { section: &'static str, error: LayoutError },
    /// An item code or stat id the loaded tables have no row for.
    NotInTables { section: &'static str, error: LayoutError },
    /// An item record does not map to or from the item model.
    Item { at: String, error: String },
    /// A field has no form in the chosen format.
    Field(String),
    /// A character with D2R data written in the classic format without [`crate::convert::to_classic`].
    NeedsConversion,
    /// A D2R save written from a character without D2R data: a classic character has no D2R form yet.
    NoD2rData,
    /// A D2R save written in another version than the one it was read from.
    VersionChange { from: u32, to: u32 },
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(e) => e.fmt(f),
            Self::D2r(e) => e.fmt(f),
            Self::Size { header, file } => write!(f, "the header size {header} is not the file length {file}"),
            Self::Checksum { stored, computed } => write!(f, "checksum {stored:#010x} stored, {computed:#010x} computed"),
            Self::Layout { section, error } => write!(f, "{section}: {error}"),
            Self::NotInTables { section, error } => {
                write!(f, "{section}: {error}; the loaded tables have no such row")
            }
            Self::Item { at, error } => write!(f, "{at}: {error}"),
            Self::Field(e) => f.write_str(e),
            Self::NeedsConversion => f.write_str(
                "the character holds D2R data: convert it to the classic format first (the conversion lists what has \
                 no classic place)",
            ),
            Self::NoD2rData => f.write_str("writing a classic character as a D2R save is not implemented"),
            Self::VersionChange { from, to } => {
                write!(f, "a D2R save of version {from} written as version {to}: changing the version is not implemented")
            }
        }
    }
}

impl std::error::Error for SaveError {}

impl From<FormatError> for SaveError {
    fn from(e: FormatError) -> Self {
        Self::Format(e)
    }
}

impl From<D2rError> for SaveError {
    fn from(e: D2rError) -> Self {
        Self::D2r(e)
    }
}

impl From<Unsupported> for SaveError {
    fn from(e: Unsupported) -> Self {
        Self::D2r(D2rError::Unsupported(e))
    }
}

fn layout_error(section: &'static str) -> impl Fn(LayoutError) -> SaveError {
    move |error| match error.kind {
        ErrorKind::Table => SaveError::NotInTables { section, error },
        _ => SaveError::Layout { section, error },
    }
}

fn item_error(at: &str) -> impl Fn(String) -> SaveError + '_ {
    move |error| SaveError::Item { at: at.to_string(), error }
}

fn trim_nul(raw: &[u8]) -> Vec<u8> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    raw[..end].to_vec()
}

/// `raw` when it holds `name` NUL-terminated in `len` bytes, else `name` NUL-padded to `len` bytes.
fn name_field(raw: Option<&[u8]>, name: &[u8], len: usize) -> Result<Vec<u8>, SaveError> {
    if let Some(raw) = raw.filter(|r| r.len() == len && trim_nul(r) == name) {
        return Ok(raw.to_vec());
    }
    if name.len() >= len || name.contains(&0) {
        return Err(SaveError::Field(format!(
            "the name {:?} does not fit a {len}-byte name field",
            String::from_utf8_lossy(name)
        )));
    }
    let mut out = name.to_vec();
    out.resize(len, 0);
    Ok(out)
}

/// Reads a save of either format: the size field must be the file length and the checksum right. `tables` are the
/// tables of the save's format and version ([`SaveFormat::detect`] tells which).
pub fn read(bytes: &[u8], tables: &dyn SaveTables) -> Result<Character, SaveError> {
    match SaveFormat::detect(bytes)? {
        SaveFormat::Classic => read_classic(bytes, tables),
        SaveFormat::D2r(_) => from_d2r(&D2rSave::parse(bytes, tables)?, tables),
    }
}

/// Writes a character in `format` with that format's tables.
pub fn write(c: &Character, format: SaveFormat, tables: &dyn SaveTables) -> Result<Vec<u8>, SaveError> {
    match format {
        SaveFormat::Classic => {
            if c.d2r.is_some() {
                return Err(SaveError::NeedsConversion);
            }
            write_classic(c, tables)
        }
        SaveFormat::D2r(version) => {
            let d = c.d2r.as_ref().ok_or(SaveError::NoD2rData)?;
            if d.version != version {
                return Err(SaveError::VersionChange { from: d.version, to: version });
            }
            Ok(to_d2r(c, d, tables)?.encode(tables)?)
        }
    }
}

fn read_classic(bytes: &[u8], tables: &dyn SaveTables) -> Result<Character, SaveError> {
    let r = &mut Reader::new(bytes);
    let head = Head::read(r, &ch::Params {}).map_err(layout_error("header"))?;
    let h = head.header;
    if h.size as usize != bytes.len() {
        return Err(SaveError::Size { header: h.size, file: bytes.len() });
    }
    let computed = checksum(bytes);
    if h.checksum != computed {
        return Err(SaveError::Checksum { stored: h.checksum, computed });
    }
    let stats = CharStats::read(r, &char_stats::Params {}, tables).map_err(layout_error("character stats"))?;
    let skills = Skills::read(r, &skills::Params { count: i64::from(h.skills) }).map_err(layout_error("skills"))?;
    let merc = Mercenary {
        flags: h.merc.flags,
        seed: h.merc.seed,
        name: h.merc.name,
        hireling_id: h.merc.hireling_id,
        experience: h.merc.experience,
    };
    let expansion = h.status & STATUS_EXPANSION != 0;
    let params = cl::Params { mercenary: merc.is_hired(), expansion };
    let lists = cl::ItemLists::read(r, &params, tables).map_err(layout_error("items"))?;
    let trailing = r.rest();
    let data = TablesData(tables);
    let list = |l: &cl::ItemList, at: &str| -> Result<Vec<SavedItem>, SaveError> {
        l.items.iter().enumerate().map(|(k, rec)| classic_item(rec, &format!("{at} item {k}"), &data)).collect()
    };
    let items = Items {
        player: list(&lists.player, "player")?,
        corpses: lists
            .corpses
            .corpses
            .iter()
            .enumerate()
            .map(|(k, c)| {
                Ok(CorpseItems { unknown: c.unknown, x: c.x, y: c.y, items: list(&c.items, &format!("corpse {k}"))? })
            })
            .collect::<Result<_, SaveError>>()?,
        mercenary: match lists.tail.as_ref().and_then(|t| t.mercenary.as_ref()) {
            Some(m) => Some(m.items.as_ref().map(|l| list(l, "mercenary")).transpose()?),
            None => None,
        },
        golem: match lists.tail.as_ref().and_then(|t| t.golem.as_ref()) {
            Some(g) => Some(Golem {
                present: g.present,
                item: g.item.as_ref().map(|rec| classic_item(rec, "golem item", &data)).transpose()?,
            }),
            None => None,
        },
    };
    Ok(Character {
        header: Header {
            name: trim_nul(&h.name),
            weapon_switch: h.weapon_switch,
            status: h.status & !STATUS_EXPANSION,
            expansion,
            progression: h.progression,
            unk_26: h.unk_26,
            class: h.class,
            stats: h.stats,
            skills: h.skills,
            level: h.level,
            create_time: h.create_time,
            last_time: h.last_time,
            play_time: h.play_time,
            skill_keys: h.skill_keys,
            selected_skills: h.selected_skills,
            component: h.component,
            comp_color: h.comp_color,
            town: h.town,
            map_seed: h.map_seed,
            merc,
        },
        quests: head.quests,
        waypoints: head.waypoints,
        intro: head.intro,
        stats,
        skills: skills.ranks,
        items,
        trailing,
        classic: ClassicData {
            name_field: h.name,
            merc_reserved: h.merc.reserved,
            guild_emblem_bg_color: h.guild_emblem_bg_color,
            last_level: h.last_level,
            last_town: h.last_town,
            last_difficulty: h.last_difficulty,
            unk_d9: h.unk_d9,
        },
        d2r: None,
    })
}

fn classic_item(rec: &cl::Record, at: &str, data: &TablesData) -> Result<SavedItem, SaveError> {
    let item = item_from_layout(&rec.item, data).map_err(item_error(at))?;
    let socketed = rec
        .socketed
        .iter()
        .enumerate()
        .map(|(k, s)| classic_item(s, &format!("{at} socketed {k}"), data))
        .collect::<Result<_, _>>()?;
    Ok(SavedItem { item, pad_bits: rec.item.pad_bits, d2r: D2rItemData::default(), socketed })
}

fn check_socketed(it: &SavedItem, at: &str) -> Result<(), SaveError> {
    let n = it.item.ext.as_ref().map_or(0, |e| e.n_socketed as usize);
    if n != it.socketed.len() {
        return Err(SaveError::Item {
            at: at.to_string(),
            error: format!("{} socketed items for a socket count of {n}", it.socketed.len()),
        });
    }
    if !it.item.socketed.is_empty() {
        return Err(SaveError::Item { at: at.to_string(), error: "socketed items belong in SavedItem::socketed".into() });
    }
    Ok(())
}

fn classic_record(it: &SavedItem, at: &str, data: &TablesData) -> Result<cl::Record, SaveError> {
    check_socketed(it, at)?;
    if !it.d2r.is_empty() {
        return Err(SaveError::NeedsConversion);
    }
    let mut item = layout_from_item(&it.item, data).map_err(item_error(at))?;
    item.pad_bits = it.pad_bits;
    let socketed = it
        .socketed
        .iter()
        .enumerate()
        .map(|(k, s)| classic_record(s, &format!("{at} socketed {k}"), data))
        .collect::<Result<_, _>>()?;
    Ok(cl::Record { item, socketed })
}

fn count(n: usize, what: &str) -> Result<u16, SaveError> {
    u16::try_from(n).map_err(|_| SaveError::Field(format!("{n} {what} do not fit a 16-bit count")))
}

fn write_classic(c: &Character, tables: &dyn SaveTables) -> Result<Vec<u8>, SaveError> {
    let h = &c.header;
    let k = &c.classic;
    if k.merc_reserved.len() != 4 || k.unk_d9.len() != 118 {
        return Err(SaveError::Field("the classic header fields have the wrong lengths".into()));
    }
    let raw = (!k.name_field.is_empty()).then_some(k.name_field.as_slice());
    let header = ch::Header {
        version: CLASSIC_VERSION,
        size: 0,
        checksum: 0,
        weapon_switch: h.weapon_switch,
        name: name_field(raw, &h.name, NAME_FIELD)?,
        status: h.status | if h.expansion { STATUS_EXPANSION } else { 0 },
        progression: h.progression,
        unk_26: h.unk_26,
        class: h.class,
        stats: h.stats,
        skills: h.skills,
        level: h.level,
        create_time: h.create_time,
        last_time: h.last_time,
        play_time: h.play_time,
        skill_keys: h.skill_keys.clone(),
        selected_skills: h.selected_skills.clone(),
        component: h.component.clone(),
        comp_color: h.comp_color.clone(),
        town: h.town.clone(),
        map_seed: h.map_seed,
        merc: ch::Merc {
            flags: h.merc.flags,
            seed: h.merc.seed,
            name: h.merc.name,
            hireling_id: h.merc.hireling_id,
            experience: h.merc.experience,
            reserved: k.merc_reserved.clone(),
        },
        guild_emblem_bg_color: k.guild_emblem_bg_color,
        last_level: k.last_level,
        last_town: k.last_town,
        last_difficulty: k.last_difficulty,
        unk_d9: k.unk_d9.clone(),
    };
    check_sections(c)?;
    let data = TablesData(tables);
    let list = |items: &[SavedItem], at: &str| -> Result<cl::ItemList, SaveError> {
        Ok(cl::ItemList {
            count: count(items.len(), "items")?,
            items: items
                .iter()
                .enumerate()
                .map(|(n, it)| classic_record(it, &format!("{at} item {n}"), &data))
                .collect::<Result<_, _>>()?,
        })
    };
    let i = &c.items;
    let lists = cl::ItemLists {
        player: list(&i.player, "player")?,
        corpses: cl::CorpseList {
            count: count(i.corpses.len(), "corpses")?,
            corpses: i
                .corpses
                .iter()
                .enumerate()
                .map(|(n, k)| {
                    Ok(cl::Corpse { unknown: k.unknown, x: k.x, y: k.y, items: list(&k.items, &format!("corpse {n}"))? })
                })
                .collect::<Result<_, SaveError>>()?,
        },
        tail: h.expansion.then(|| -> Result<cl::ExpansionTail, SaveError> {
            Ok(cl::ExpansionTail {
                mercenary: i
                    .mercenary
                    .as_ref()
                    .map(|m| Ok::<_, SaveError>(cl::MercenarySection { items: m.as_deref().map(|l| list(l, "mercenary")).transpose()? }))
                    .transpose()?,
                golem: i
                    .golem
                    .as_ref()
                    .map(|g| {
                        Ok::<_, SaveError>(cl::GolemSection {
                            present: g.present,
                            item: g.item.as_ref().map(|it| classic_record(it, "golem item", &data)).transpose()?,
                        })
                    })
                    .transpose()?,
            })
        })
        .transpose()?,
        trailing: Vec::new(),
        pad_bits: 0,
    };
    let mut w = Writer::default();
    Head { header, quests: c.quests.clone(), waypoints: c.waypoints.clone(), intro: c.intro.clone(), trailing: Vec::new() }
        .write(&mut w);
    c.stats.write(&mut w, tables).map_err(layout_error("character stats"))?;
    Skills { ranks: c.skills.clone(), trailing: Vec::new() }.write(&mut w);
    lists.write(&mut w, tables).map_err(layout_error("items"))?;
    let mut bytes = w.finish();
    bytes.extend_from_slice(&c.trailing);
    finish(&mut bytes)?;
    Ok(bytes)
}

/// Patches the size and checksum fields.
fn finish(bytes: &mut [u8]) -> Result<(), SaveError> {
    let size = u32::try_from(bytes.len()).map_err(|_| SaveError::Size { header: u32::MAX, file: bytes.len() })?;
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    Ok(())
}

/// The section rules both formats share: skill ranks as many as the header says, the mercenary list exactly when
/// the header holds a hireling, no expansion sections in a classic character, socketed items as counted.
fn check_sections(c: &Character) -> Result<(), SaveError> {
    let h = &c.header;
    if c.skills.len() != usize::from(h.skills) {
        return Err(SaveError::Field(format!("{} skill ranks for a header count of {}", c.skills.len(), h.skills)));
    }
    let i = &c.items;
    if !h.expansion && (i.mercenary.is_some() || i.golem.is_some()) {
        return Err(SaveError::Field("mercenary or golem sections in a classic (not expansion) character".into()));
    }
    if let Some(m) = &i.mercenary
        && m.is_some() != h.merc.is_hired()
    {
        return Err(SaveError::Field("a mercenary item list exactly when the header holds a hireling".into()));
    }
    if let Some(g) = &i.golem
        && (g.present != 0) != g.item.is_some()
    {
        return Err(SaveError::Field("the golem presence byte and item disagree".into()));
    }
    Ok(())
}

fn from_d2r(s: &D2rSave, tables: &dyn SaveTables) -> Result<Character, SaveError> {
    let h = &s.head.header;
    let version = h.version;
    let d2r_item = |rec: &dl::Record, at: &str| d2r_saved(rec, at, tables);
    let list = |l: &dl::ItemList, at: &str| -> Result<Vec<SavedItem>, SaveError> {
        l.items.iter().enumerate().map(|(k, rec)| d2r_item(rec, &format!("{at} item {k}"))).collect()
    };
    let i = &s.items;
    let items = Items {
        player: list(&i.player, "player")?,
        corpses: i
            .corpses
            .corpses
            .iter()
            .enumerate()
            .map(|(k, c)| {
                Ok(CorpseItems { unknown: c.unknown, x: c.x, y: c.y, items: list(&c.items, &format!("corpse {k}"))? })
            })
            .collect::<Result<_, SaveError>>()?,
        mercenary: match &i.tail {
            Some(t) => Some(t.mercenary.items.as_ref().map(|l| list(l, "mercenary")).transpose()?),
            None => None,
        },
        golem: match &i.tail {
            Some(t) => Some(Golem {
                present: t.golem.present,
                item: t.golem.item.as_ref().map(|rec| d2r_item(rec, "golem item")).transpose()?,
            }),
            None => None,
        },
    };
    let name = trim_nul(match (&h.name, version) {
        (Some(name), ..=97) => name.as_slice(),
        _ => h.preview_name.as_slice(),
    });
    Ok(Character {
        header: Header {
            name,
            weapon_switch: h.weapon_switch,
            status: h.status & !STATUS_EXPANSION,
            expansion: s.expansion(),
            progression: h.progression,
            unk_26: h.unk_26,
            class: h.class,
            stats: h.stats,
            skills: h.skills,
            level: h.level,
            create_time: h.create_time,
            last_time: h.last_time,
            play_time: h.play_time,
            skill_keys: h.skill_keys.iter().map(|k| SkillKey { skill: k.skill, key: k.key }).collect(),
            selected_skills: h
                .selected_skills
                .iter()
                .map(|k| SkillSelection { skill: k.skill, item_index: k.item_index })
                .collect(),
            component: h.component.clone(),
            comp_color: h.comp_color.clone(),
            town: h.town.clone(),
            map_seed: h.map_seed,
            merc: Mercenary {
                flags: h.merc.flags,
                seed: h.merc.seed,
                name: h.merc.name,
                hireling_id: h.merc.hireling_id,
                experience: h.merc.experience,
            },
        },
        quests: Quests {
            version: s.head.quests.version,
            size: s.head.quests.size,
            records: s.head.quests.records.iter().map(|r| ch::QuestRecord { words: r.words.clone() }).collect(),
        },
        waypoints: Waypoints {
            unk_02: s.head.waypoints.unk_02,
            size: s.head.waypoints.size,
            records: s
                .head
                .waypoints
                .records
                .iter()
                .map(|r| ch::WaypointRecord { history: r.history.clone(), unk_18: r.unk_18, unk_1c: r.unk_1c })
                .collect(),
        },
        intro: PlayerIntro {
            size: s.head.intro.size,
            quest_intro: s.head.intro.quest_intro.clone(),
            npc_intro: s.head.intro.npc_intro.clone(),
        },
        stats: s.stats.clone(),
        skills: s.skills.ranks.clone(),
        items,
        trailing: s.items.trailing.clone(),
        classic: ClassicData::default(),
        d2r: Some(D2rData {
            version,
            name_field: h.name.clone(),
            status_bit_20: version >= 104 && h.status & STATUS_EXPANSION != 0,
            ladder: h.ladder.clone(),
            preview_items: h.preview_items.clone(),
            preview_name: h.preview_name.clone(),
            reserved: h.reserved,
            demon: s.items.tail.as_ref().and_then(|t| t.demon.clone()),
        }),
    })
}

fn d2r_saved(rec: &dl::Record, at: &str, tables: &dyn SaveTables) -> Result<SavedItem, SaveError> {
    let (item, d2r) = item_from_d2r(&rec.item, tables).map_err(item_error(at))?;
    let socketed = rec
        .socketed
        .iter()
        .enumerate()
        .map(|(k, s)| d2r_saved(s, &format!("{at} socketed {k}"), tables))
        .collect::<Result<_, _>>()?;
    Ok(SavedItem { item, pad_bits: rec.item.pad_bits, d2r, socketed })
}

fn d2r_record(it: &SavedItem, at: &str, version: u32, tables: &dyn SaveTables) -> Result<dl::Record, SaveError> {
    check_socketed(it, at)?;
    let item: D2rItem = d2r_from_item(&it.item, &it.d2r, it.pad_bits, version, tables).map_err(item_error(at))?;
    let socketed = it
        .socketed
        .iter()
        .enumerate()
        .map(|(k, s)| d2r_record(s, &format!("{at} socketed {k}"), version, tables))
        .collect::<Result<_, _>>()?;
    Ok(dl::Record { item, socketed })
}

fn to_d2r(c: &Character, d: &D2rData, tables: &dyn SaveTables) -> Result<D2rSave, SaveError> {
    let h = &c.header;
    let version = d.version;
    if !(d2r::FIRST_VERSION..=d2r::LAST_VERSION).contains(&version) {
        return Err(FormatError::Version(version).into());
    }
    if h.class > d2r::LAST_CLASSIC_CLASS {
        return Err(Unsupported::Class(h.class).into());
    }
    let preview_len = if version >= 104 { 96 } else { 60 };
    let (name_field_out, preview_name) = if version <= 97 {
        // The name is the 16-byte field; the preview name field is kept as read.
        let mut preview = d.preview_name.clone();
        preview.resize(preview_len, 0);
        (Some(name_field(d.name_field.as_deref(), &h.name, NAME_FIELD)?), preview)
    } else if version <= 103 {
        let raw = d.name_field.clone().unwrap_or_else(|| vec![0; NAME_FIELD]);
        if raw.len() != NAME_FIELD {
            return Err(SaveError::Field("the 16-byte name field has the wrong length".into()));
        }
        (Some(raw), name_field(Some(&d.preview_name), &h.name, preview_len)?)
    } else {
        (None, name_field(Some(&d.preview_name), &h.name, preview_len)?)
    };
    let gv = d.game_version();
    let status = if version >= 104 {
        if h.expansion != (gv > game_version::CLASSIC) {
            return Err(SaveError::Field(format!("game version {gv} disagrees with the expansion flag")));
        }
        h.status | if d.status_bit_20 { STATUS_EXPANSION } else { 0 }
    } else {
        h.status | if h.expansion { STATUS_EXPANSION } else { 0 }
    };
    if d.demon.is_some() && !(version >= 103 && gv == game_version::WARLOCK) {
        return Err(SaveError::Field("a demon section only in a Reign of the Warlock save of version 103 or later".into()));
    }
    let header = dh::Header {
        version,
        size: 0,
        checksum: 0,
        weapon_switch: h.weapon_switch,
        name: name_field_out,
        status,
        progression: h.progression,
        unk_26: h.unk_26,
        class: h.class,
        stats: h.stats,
        skills: h.skills,
        level: h.level,
        create_time: h.create_time,
        last_time: h.last_time,
        play_time: h.play_time,
        skill_keys: h.skill_keys.iter().map(|k| dh::SkillKey { skill: k.skill, key: k.key }).collect(),
        selected_skills: h
            .selected_skills
            .iter()
            .map(|k| dh::SkillSelection { skill: k.skill, item_index: k.item_index })
            .collect(),
        component: h.component.clone(),
        comp_color: h.comp_color.clone(),
        town: h.town.clone(),
        map_seed: h.map_seed,
        merc: dh::Merc {
            flags: h.merc.flags,
            seed: h.merc.seed,
            name: h.merc.name,
            hireling_id: h.merc.hireling_id,
            experience: h.merc.experience,
        },
        ladder: d.ladder.clone(),
        preview_items: d.preview_items.clone(),
        preview_name,
        reserved: d.reserved,
    };
    check_sections(c)?;
    let list = |items: &[SavedItem], at: &str| -> Result<dl::ItemList, SaveError> {
        Ok(dl::ItemList {
            count: count(items.len(), "items")?,
            items: items
                .iter()
                .enumerate()
                .map(|(n, it)| d2r_record(it, &format!("{at} item {n}"), version, tables))
                .collect::<Result<_, _>>()?,
        })
    };
    let i = &c.items;
    let tail = if h.expansion {
        let mercenary = i.mercenary.as_ref().ok_or_else(|| SaveError::Field("an expansion save has a mercenary section".into()))?;
        let golem = i.golem.as_ref().ok_or_else(|| SaveError::Field("an expansion save has a golem section".into()))?;
        Some(dl::ExpansionTail {
            mercenary: dl::MercenarySection { items: mercenary.as_deref().map(|l| list(l, "mercenary")).transpose()? },
            golem: dl::GolemSection {
                present: golem.present,
                item: golem.item.as_ref().map(|it| d2r_record(it, "golem item", version, tables)).transpose()?,
            },
            demon: d.demon.clone(),
        })
    } else {
        None
    };
    let items = dl::D2rItemLists {
        player: list(&i.player, "player")?,
        corpses: dl::CorpseList {
            count: count(i.corpses.len(), "corpses")?,
            corpses: i
                .corpses
                .iter()
                .enumerate()
                .map(|(n, k)| {
                    Ok(dl::Corpse { unknown: k.unknown, x: k.x, y: k.y, items: list(&k.items, &format!("corpse {n}"))? })
                })
                .collect::<Result<_, SaveError>>()?,
        },
        tail,
        trailing: c.trailing.clone(),
        pad_bits: 0,
    };
    let q = &c.quests;
    let wp = &c.waypoints;
    let head = D2rHead {
        header,
        quests: dh::Quests {
            version: q.version,
            size: q.size,
            records: q.records.iter().map(|r| dh::QuestRecord { words: r.words.clone() }).collect(),
        },
        waypoints: dh::Waypoints {
            unk_02: wp.unk_02,
            size: wp.size,
            records: wp
                .records
                .iter()
                .map(|r| dh::WaypointRecord { history: r.history.clone(), unk_18: r.unk_18, unk_1c: r.unk_1c })
                .collect(),
        },
        intro: dh::PlayerIntro {
            size: c.intro.size,
            quest_intro: c.intro.quest_intro.clone(),
            npc_intro: c.intro.npc_intro.clone(),
        },
        trailing: Vec::new(),
    };
    let save = D2rSave { head, stats: c.stats.clone(), skills: Skills { ranks: c.skills.clone(), trailing: Vec::new() }, items };
    save.check_supported()?;
    Ok(save)
}
