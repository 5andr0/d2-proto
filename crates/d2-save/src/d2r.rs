//! The D2R character save (.d2s versions 97 to 105), read and written whole through the generated layouts:
//! [`layout::d2r_head`](crate::layout::d2r_head) (header, quests, waypoints, NPC introductions),
//! [`layout::char_stats`](crate::layout::char_stats) ("gf"), [`layout::skills`](crate::layout::skills) ("if") and
//! [`layout::d2r_item_lists`](crate::layout::d2r_item_lists) (the item lists, corpses, mercenary, golem and demon
//! sections). Widths come from the caller's tables ([`SaveTables`]), the ones the save was written with.
//!
//! Only content the loaded tables have is accepted: an item code or stat id without a row is an error
//! ([`D2rError::NotInTables`]), so a caller that leaves the content of a later expansion out of its tables gets a
//! clear error for a save that holds such content. The default reader refuses a Warlock or a bound demon
//! ([`Unsupported`]). Use [`D2rSave::parse_native`] and [`D2rSave::encode_native`] for retail version 105.

use std::fmt;

use d2_bits::{Error as LayoutError, ErrorKind, Reader, Writer};
use d2_tables::{BaseColumns, SaveTables, StatColumns};

use crate::layout::char_stats::{self, CharStats};
use crate::layout::d2r_head::{self, D2rHead, HeaderLadder};
use crate::layout::d2r_item_lists::{self, D2rItemLists, Record};
use crate::layout::skills::{self, Skills};
use crate::save_header::{MAGIC, VERSION as CLASSIC_VERSION, checksum};

/// The first D2R save version.
pub const FIRST_VERSION: u32 = 97;
/// The last D2R save version this crate reads and writes.
pub const LAST_VERSION: u32 = 105;
/// The version a new D2R save is written in.
pub const DEFAULT_VERSION: u32 = 105;
/// The last class id of the seven classic classes (Amazon 0 to Assassin 6).
pub const LAST_CLASSIC_CLASS: u8 = 6;

const NATIVE_VERSION: u32 = 105;
const WARLOCK_CLASS: u8 = 7;

/// Header game versions (`game_version`).
pub mod game_version {
    /// A classic (not expansion) character.
    pub const CLASSIC: u8 = 1;
    /// An expansion character.
    pub const EXPANSION: u8 = 2;
    /// A character of the Reign of the Warlock expansion.
    pub const WARLOCK: u8 = 3;
}

/// The format of a save file, from its version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveFormat {
    /// The classic 1.14d save (version 96).
    Classic,
    /// A D2R save, with its version (97 to 105).
    D2r(u32),
}

impl SaveFormat {
    /// The format of `bytes`, from the magic and the version.
    pub fn detect(bytes: &[u8]) -> Result<Self, FormatError> {
        if bytes.len() < 8 {
            return Err(FormatError::Short(bytes.len()));
        }
        if bytes[..4] != MAGIC {
            return Err(FormatError::Magic);
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes"));
        match version {
            CLASSIC_VERSION => Ok(Self::Classic),
            FIRST_VERSION..=LAST_VERSION => Ok(Self::D2r(version)),
            0..=15 if is_shared_stash(bytes) => Err(FormatError::SharedStash),
            _ => Err(FormatError::Version(version)),
        }
    }

    /// The save version.
    pub fn version(self) -> u32 {
        match self {
            Self::Classic => CLASSIC_VERSION,
            Self::D2r(v) => v,
        }
    }
}

/// Whether `bytes` start like a D2R shared stash (.d2i) tab: the magic, a small stash format word, then a D2R
/// save version.
fn is_shared_stash(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && (FIRST_VERSION..=0xFF).contains(&u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes")))
}

/// Why a file is not a save this crate reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatError {
    /// Fewer than 8 bytes.
    Short(usize),
    /// Not the save magic.
    Magic,
    /// A version that is neither 96 nor 97 to 105.
    Version(u32),
    /// A D2R shared stash (.d2i): it has no classic counterpart and is not a character save.
    SharedStash,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Short(n) => write!(f, "a save needs at least 8 bytes, got {n}"),
            Self::Magic => f.write_str("not a character save (bad magic)"),
            Self::Version(v) => write!(
                f,
                "save version {v} is not supported (classic {CLASSIC_VERSION}, D2R {FIRST_VERSION} to {LAST_VERSION})"
            ),
            Self::SharedStash => {
                f.write_str("a D2R shared stash (.d2i), not a character save; it has no classic counterpart")
            }
        }
    }
}

impl std::error::Error for FormatError {}

/// Content outside the selected save mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A class unavailable in this game version or save mode (7 is the Warlock).
    Class(u8),
    /// A bound demon in the demon section.
    Demon,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Class(7) => f.write_str("the Warlock class (Reign of the Warlock) is not supported"),
            Self::Class(c @ (5 | 6)) => write!(f, "class {c} requires an expansion character"),
            Self::Class(c) => write!(f, "class {c} is not one of the seven classic classes"),
            Self::Demon => f.write_str("a bound demon (Reign of the Warlock) is not supported"),
        }
    }
}

/// A D2R save read or write error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum D2rError {
    /// Not a D2R save.
    Format(FormatError),
    /// A classic version-96 save where a D2R save was expected.
    Classic,
    /// The header size field is not the file length.
    Size { header: u32, file: usize },
    /// The stored checksum is not the checksum of the file.
    Checksum { stored: u32, computed: u32 },
    /// A section does not decode or encode.
    Layout { section: &'static str, error: LayoutError },
    /// An item code or stat id the loaded tables have no row for.
    NotInTables { section: &'static str, error: LayoutError },
    /// Content of a later expansion.
    Unsupported(Unsupported),
}

impl fmt::Display for D2rError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format(e) => e.fmt(f),
            Self::Classic => f.write_str("a classic version 96 save, not a D2R save"),
            Self::Size { header, file } => write!(f, "the header size {header} is not the file length {file}"),
            Self::Checksum { stored, computed } => {
                write!(f, "checksum {stored:#010x} stored, {computed:#010x} computed")
            }
            Self::Layout { section, error } => write!(f, "{section}: {error}"),
            Self::NotInTables { section, error } => write!(
                f,
                "{section}: {error}; the loaded tables have no such row (content they leave out, such as Reign of the \
                 Warlock items, is not supported)"
            ),
            Self::Unsupported(u) => u.fmt(f),
        }
    }
}

impl std::error::Error for D2rError {}

impl From<FormatError> for D2rError {
    fn from(e: FormatError) -> Self {
        Self::Format(e)
    }
}

impl From<Unsupported> for D2rError {
    fn from(e: Unsupported) -> Self {
        Self::Unsupported(e)
    }
}

fn layout_error(section: &'static str) -> impl Fn(LayoutError) -> D2rError {
    move |error| match error.kind {
        ErrorKind::Table => D2rError::NotInTables { section, error },
        _ => D2rError::Layout { section, error },
    }
}

fn invalid(section: &'static str, reason: &'static str) -> D2rError {
    D2rError::Layout { section, error: LayoutError::new(ErrorKind::Invalid, reason) }
}

/// Demon stats use the character stat layout with full 32-bit values. Keep the original bytes, including
/// the final padding bits, and use the generated reader to check the list against the installed tables.
struct DemonTables<'a>(&'a dyn SaveTables);

impl SaveTables for DemonTables<'_> {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        self.0.base(code)
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        Some(StatColumns { csv_bits: 32, ..self.0.stat(id)? })
    }
}

/// A whole D2R save.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct D2rSave {
    /// Header, quests, waypoints and NPC introductions. `header.size` and `header.checksum` are the values read;
    /// [`D2rSave::encode`] writes the ones of the bytes it gives.
    pub head: D2rHead,
    /// The "gf" character stats.
    pub stats: CharStats,
    /// The "if" skill ranks.
    pub skills: Skills,
    /// The item sections to the end of the file (`trailing`: bytes after the last section).
    pub items: D2rItemLists,
}

impl D2rSave {
    /// Reads a D2R save: the version must be 97 to 105, the size field the file length and the checksum right.
    /// Then the content is checked ([`Self::check_supported`]).
    pub fn parse(bytes: &[u8], tables: &dyn SaveTables) -> Result<Self, D2rError> {
        let save = Self::parse_unchecked(bytes, tables)?;
        save.check_file(bytes)?;
        save.check_supported()?;
        Ok(save)
    }

    /// Reads a retail version 105 save, including Warlocks and their bound demons. Game version 3 requires
    /// a complete demon section even when empty. The monster record and its stat bytes stay in the item tail.
    pub fn parse_native(bytes: &[u8], tables: &dyn SaveTables) -> Result<Self, D2rError> {
        let save = Self::read_sections(bytes, tables, true)?;
        save.check_file(bytes)?;
        save.check_native_items(tables)?;
        Ok(save)
    }

    fn check_file(&self, bytes: &[u8]) -> Result<(), D2rError> {
        let file = bytes.len();
        if self.head.header.size as usize != file {
            return Err(D2rError::Size { header: self.head.header.size, file });
        }
        let computed = checksum(bytes);
        if self.head.header.checksum != computed {
            return Err(D2rError::Checksum { stored: self.head.header.checksum, computed });
        }
        Ok(())
    }

    /// Reads a D2R save without the size, checksum and demon checks. Still requires a classic class.
    pub fn parse_unchecked(bytes: &[u8], tables: &dyn SaveTables) -> Result<Self, D2rError> {
        Self::read_sections(bytes, tables, false)
    }

    fn read_sections(bytes: &[u8], tables: &dyn SaveTables, native: bool) -> Result<Self, D2rError> {
        match SaveFormat::detect(bytes)? {
            SaveFormat::Classic => return Err(D2rError::Classic),
            SaveFormat::D2r(v) if native && v != NATIVE_VERSION => {
                return Err(invalid("header", "native saves require version 105"));
            }
            SaveFormat::D2r(_) => {}
        }
        let r = &mut Reader::new(bytes);
        let head = D2rHead::read(r, &d2r_head::Params {}).map_err(layout_error("header"))?;
        if native {
            check_native_head(&head)?;
        } else if head.header.class > LAST_CLASSIC_CLASS {
            return Err(Unsupported::Class(head.header.class).into());
        }
        let stats = CharStats::read(r, &char_stats::Params {}, tables).map_err(layout_error("character stats"))?;
        let skills = Skills::read(r, &skills::Params { count: i64::from(head.header.skills) })
            .map_err(layout_error("skills"))?;
        let params = item_params(&head);
        let mut items = D2rItemLists::read(r, &params, tables).map_err(layout_error("items"))?;
        items.trailing = r.rest();
        Ok(Self { head, stats, skills, items })
    }

    fn check_native_items(&self, tables: &dyn SaveTables) -> Result<(), D2rError> {
        if self.items.corpses.count > 1 {
            return Err(invalid("corpses", "expected at most one corpse"));
        }
        // A changed game version must not turn a known section into unexamined trailing bytes.
        let trailing = &self.items.trailing;
        if (!self.expansion() && trailing.starts_with(b"jf")) || trailing.starts_with(b"\x01\0lf") {
            return Err(invalid("items", "unexpected expansion or demon section"));
        }
        let Some(tail) = &self.items.tail else { return Ok(()) };
        if tail.golem.present > 1 {
            return Err(invalid("golem", "invalid presence flag"));
        }
        if self.game_version() == game_version::WARLOCK {
            let section = tail.demon.as_ref().ok_or_else(|| invalid("demon", "missing or incomplete section"))?;
            if section.present > 1 {
                return Err(invalid("demon", "invalid presence flag"));
            }
            if let Some(demon) = &section.demon {
                if self.class() != WARLOCK_CLASS {
                    return Err(Unsupported::Demon.into());
                }
                let stats = CharStats::decode(&demon.stats, &char_stats::Params {}, &DemonTables(tables))
                    .map_err(layout_error("demon stats"))?;
                if !stats.trailing.is_empty() {
                    return Err(invalid("demon stats", "stat list ends before its declared length"));
                }
            } else if !trailing.is_empty()
                && let Ok(orphan) = d2r_item_lists::Demon::read(&mut Reader::new(trailing), &item_params(&self.head), tables)
                && orphan.stats.starts_with(b"gf")
            {
                return Err(invalid("demon", "presence flag is clear but a demon record follows"));
            }
        }
        Ok(())
    }

    /// Writes a retail version 105 save with a fresh size and checksum. Refuses inconsistent edits,
    /// including changes that would move demon data into another section or the trailing bytes.
    pub fn encode_native(&self, tables: &dyn SaveTables) -> Result<Vec<u8>, D2rError> {
        let bytes = self.write_sections(tables)?;
        // Generated writers emit the supplied vectors and optional fields verbatim. Check their counts,
        // conditional fields and widths together by requiring the reader to recover the same model.
        let mut read_back = Self::parse_native(&bytes, tables)?;
        read_back.head.header.size = self.head.header.size;
        read_back.head.header.checksum = self.head.header.checksum;
        if &read_back != self {
            return Err(invalid("save", "encoded sections do not match the supplied fields"));
        }
        Ok(bytes)
    }

    /// Writes a D2R save for one of the seven original classes with a fresh size and checksum.
    /// Use [`Self::encode_native`] for a Warlock.
    pub fn encode(&self, tables: &dyn SaveTables) -> Result<Vec<u8>, D2rError> {
        if self.class() > LAST_CLASSIC_CLASS {
            return Err(Unsupported::Class(self.class()).into());
        }
        self.write_sections(tables)
    }

    fn write_sections(&self, tables: &dyn SaveTables) -> Result<Vec<u8>, D2rError> {
        let version = self.version();
        if !(FIRST_VERSION..=LAST_VERSION).contains(&version) {
            return Err(FormatError::Version(version).into());
        }
        let mut w = Writer::default();
        self.head.write(&mut w);
        self.stats.write(&mut w, tables).map_err(layout_error("character stats"))?;
        self.skills.write(&mut w);
        self.items.write(&mut w, tables).map_err(layout_error("items"))?;
        let mut bytes = w.finish();
        let size = u32::try_from(bytes.len()).map_err(|_| D2rError::Size { header: u32::MAX, file: bytes.len() })?;
        bytes[8..12].copy_from_slice(&size.to_le_bytes());
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        Ok(bytes)
    }

    /// The content checks of [`Self::parse`]: a classic class and no bound demon.
    pub fn check_supported(&self) -> Result<(), Unsupported> {
        if self.class() > LAST_CLASSIC_CLASS {
            return Err(Unsupported::Class(self.class()));
        }
        let demon = self.items.tail.as_ref().and_then(|t| t.demon.as_ref());
        if demon.is_some_and(|d| d.present != 0 || d.demon.is_some()) {
            return Err(Unsupported::Demon);
        }
        Ok(())
    }

    /// The save version.
    pub fn version(&self) -> u32 {
        self.head.header.version
    }

    /// The character name: the 16-byte header name up to version 97, the UTF-8 preview name from 98.
    pub fn name(&self) -> String {
        let h = &self.head.header;
        let raw = match (&h.name, h.version) {
            (Some(name), ..=97) => name.as_slice(),
            _ => h.preview_name.as_slice(),
        };
        let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).into_owned()
    }

    /// The class id (0 Amazon to 6 Assassin, and 7 Warlock in native mode).
    pub fn class(&self) -> u8 {
        self.head.header.class
    }

    /// The character level of the header.
    pub fn level(&self) -> u8 {
        self.head.header.level
    }

    /// The header game version ([`game_version`]); 0 when the header has no ladder block.
    pub fn game_version(&self) -> u8 {
        header_game_version(&self.head)
    }

    /// Whether the character is an expansion character.
    pub fn expansion(&self) -> bool {
        is_expansion(&self.head)
    }

    /// Whether the header holds a hireling identity.
    pub fn has_mercenary(&self) -> bool {
        has_mercenary(&self.head)
    }

    /// Every item record of the save with where it is: the player list, the corpses, the mercenary list and the
    /// golem item (socketed items follow inside their record).
    pub fn records(&self) -> Vec<(ItemPlace, &Record)> {
        let mut out: Vec<(ItemPlace, &Record)> = self.items.player.items.iter().map(|r| (ItemPlace::Player, r)).collect();
        for (i, c) in self.items.corpses.corpses.iter().enumerate() {
            out.extend(c.items.items.iter().map(|r| (ItemPlace::Corpse(i), r)));
        }
        if let Some(tail) = &self.items.tail {
            if let Some(list) = &tail.mercenary.items {
                out.extend(list.items.iter().map(|r| (ItemPlace::Mercenary, r)));
            }
            out.extend(tail.golem.item.iter().map(|r| (ItemPlace::Golem, r)));
        }
        out
    }
}

/// Where an item record of a save is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemPlace {
    Player,
    Corpse(usize),
    Mercenary,
    Golem,
}

fn header_game_version(head: &D2rHead) -> u8 {
    match &head.header.ladder {
        HeaderLadder::LadderV97(l) => l.game_version,
        HeaderLadder::LadderV104(l) => l.game_version,
        HeaderLadder::NoCase => 0,
    }
}

fn check_native_head(head: &D2rHead) -> Result<(), D2rError> {
    let last_class = match header_game_version(head) {
        game_version::CLASSIC => 4,
        game_version::EXPANSION => LAST_CLASSIC_CLASS,
        game_version::WARLOCK => WARLOCK_CLASS,
        _ => return Err(invalid("header", "unknown game version")),
    };
    if head.header.class > last_class {
        return Err(Unsupported::Class(head.header.class).into());
    }
    if head.header.stats != 16 || head.header.skills != 30 {
        return Err(invalid("header", "invalid retail stat or skill count"));
    }
    if (head.quests.version, head.quests.size) != (6, 298) {
        return Err(invalid("quests", "invalid version or size"));
    }
    if (head.waypoints.unk_02, head.waypoints.size) != (1, 80) {
        return Err(invalid("waypoints", "invalid version or size"));
    }
    if head.intro.size != 52 {
        return Err(invalid("player intro", "invalid size"));
    }
    Ok(())
}

fn is_expansion(head: &D2rHead) -> bool {
    if head.header.version >= 104 {
        header_game_version(head) > game_version::CLASSIC
    } else {
        head.header.status & 0x20 != 0
    }
}

fn has_mercenary(head: &D2rHead) -> bool {
    let m = &head.header.merc;
    m.seed != 0 || m.name != 0 || m.experience != 0
}

/// The parameters of the item sections of a save with this head.
pub fn item_params(head: &D2rHead) -> d2r_item_lists::Params {
    let version = head.header.version;
    d2r_item_lists::Params {
        version: i64::from(version),
        mercenary: has_mercenary(head),
        expansion: is_expansion(head),
        demon: version >= 103 && header_game_version(head) == game_version::WARLOCK,
    }
}
