//! D2GS item action packets 0x9C (item without an owner unit) and 0x9D (item owned by a unit), 1.14d.
//!
//! The item bitstream is the client form; its bits are packed least significant first.
//!
//! Wire layout (every multi-byte field little endian):
//!
//! | Offset | 0x9C | 0x9D |
//! |---|---|---|
//! | 0 | opcode | opcode |
//! | 1 | action ([`ItemAction`]) | action |
//! | 2 | total packet length, header included, at most 252 | same |
//! | 3 | component (the item's draw component) | same |
//! | 4..8 | item unit id | same |
//! | 8 | item bitstream | owner unit type (6 = no owner) |
//! | 9..13 | | owner unit id (`u32::MAX` = no owner) |
//! | 13 | | item bitstream |
//!
//! The bitstream starts with the item flags (32 bits), the item format (10 bits), the animation mode (3 bits) and the
//! position: ground x and y (16 bits each) in modes 3 and 5, else body location (4), grid x (4), grid y (4) and the
//! store page plus one (3). A compact item then carries an ear (owner class 3 bits, level 7 bits, 7-bit name
//! characters up to a zero) or its 4-character base code (32 bits). A complete item carries its base code; a gamble
//! preview (flag 0x0200_0000 on the wire) stops there, otherwise the socketed-item count (3), item level (7), quality
//! (4), the inventory graphic (1 + 3) and the automatic affix (1 + 11) follow.
//!
//! The quality-specific fields follow ([`QualityData`], client form):
//! - inferior / superior: the 3-bit file index;
//! - magic: prefix and suffix (11 bits each) when identified;
//! - rare / crafted: the two name ids (8 bits each) when identified, then three prefix / suffix slots (flag + 11 bits
//!   each), always;
//! - tempered: the two name ids when identified;
//! - unique / set: the 12-bit row id when identified (4095 = no row). For a set the id is the setitems record
//!   index;
//! - normal: a charm affix (identified charms), a monster row (monster body parts) and a scroll type (scrolls and
//!   books). Which of them exist depends on the item type, so a normal item stops with
//!   [`ItemStop::NeedsItemType`] unless the caller supplies [`NormalTypes`] ([`decode_item_bits_typed`],
//!   [`ItemBits::continue_typed`]).
//!
//! Then the runeword id (16 bits, flag `RUNEWORD`), and an ear (class 3, level 7, name) or the personalized name
//! (7-bit characters up to a zero). Everything after that (gold amount, quest difficulty, armor class, durability,
//! quantity and stats) needs the installed item and stat tables, so this decoder stops there with
//! [`ItemStop::Tables`] and reports [`ItemBits::tail_bit`] for a table-aware continuation; [`ItemBits::stream`] keeps
//! the bitstream bytes. A bitstream that ends early keeps the fields it carried and leaves the rest `None`; the
//! decoder never infers an item type, code or row that was not on the wire.
//!
//! The decoder reads the generated client-form layout ([`crate::layout::item`], `read_partial`) and answers its
//! table lookups only with the facts the caller passed ([`NormalTypes`], [`TailLayout`]): the layout stops at the
//! first field that needs another one, and that stop is [`ItemBits::stop`].
//!
//! A complete item's fields between the name and the stat lists follow when the caller passes a [`TailLayout`]
//! from the installed tables ([`ItemBits::continue_tail`], [`decode_item_bits_full`]); they land in
//! [`ItemBits::tail`] and leave `stop` and `tail_bit` as above. Writer order (client
//! form, which always uses the current `Save Bits` / `Save Add`, never the 1.09 columns) and the reader's
//! subtraction of `Save Add`:
//! - type `armo`: armor class, max durability, and durability when the max is not 0;
//! - else type `weap`: max durability, and durability when the max is not 0;
//! - else type `gold`: a 1-bit size flag and the amount (32 bits when set, else 12);
//! - items table `stackable`: the quantity (9 bits);
//! - flag `SOCKETED`: `item_numsockets` (its `Save Bits`, no `Save Add`). The reader then clamps the value to
//!   1..=min(invwidth x invheight capped at 6, the item's socket maximum) and drops it when the cell count is 0; that
//!   needs the item tables, so [`ItemTail::sockets`] is the raw wire value;
//! - identified items only: the 5-bit set list mask (set quality), then the stat lists, each ending with stat id
//!   511 (9 bits). The stat lists are not decoded; [`ItemTail::stat_lists`] only tells whether any stat follows.
//!
//! A compact quest item's difficulty follows its base code when the installed row has both `quest` and
//! `questdiffcheck`. The stock quest bases have no gold prefix. [`ItemBits::compact_quest_difficulty`] continues
//! the headerless client packet with the save width of stat 356 (`questitemdifficulty`).
//!
//! Socketed children arrive as their own 0x9D packets with [`ItemAction::ItemInSocket`], owned by the parent item.

use std::fmt;

use crate::layout::item as l;
use d2_bits::{ErrorKind, Reader, Stop};
use d2_tables::{BaseColumn, BaseColumns, SaveTables, StatColumn, StatColumns};

/// Opcode of the item packet without an owner unit (ground, cursor, own inventory and store pages).
pub const ITEM_WORLD: u8 = 0x9c;
/// Opcode of the item packet with an owner unit (equip, belt, socket, another unit's item).
pub const ITEM_OWNED: u8 = 0x9d;
/// Header bytes before the 0x9C bitstream.
pub const ITEM_WORLD_HEADER: usize = 8;
/// Header bytes before the 0x9D bitstream.
pub const ITEM_OWNED_HEADER: usize = 13;
/// Largest total packet length the server accepts.
pub const MAX_ITEM_PACKET_LEN: usize = 252;
/// Owner unit type the server writes when a 0x9D packet has no owner unit.
pub const NO_OWNER_TYPE: u8 = 6;

/// The item action, the packet's second byte.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemAction {
    AddToGround,
    GroundToCursor,
    DropToGround,
    OnGround,
    PutInContainer,
    RemoveFromContainer,
    Equip,
    IndirectlySwapBodyItem,
    Unequip,
    SwapBodyItem,
    AddQuantity,
    AddToShop,
    RemoveFromShop,
    SwapInContainer,
    PutInBelt,
    RemoveFromBelt,
    SwapInBelt,
    AutoUnequip,
    ToCursor,
    ItemInSocket,
    /// 0x14, no known name.
    Unknown14,
    UpdateStats,
    /// 0x16, no known name.
    Unknown16,
    WeaponSwitch,
    /// A value outside the 1.14d enumeration, kept as sent.
    Other(u8),
}

impl ItemAction {
    pub fn from_raw(raw: u8) -> Self {
        use ItemAction::*;
        const KNOWN: [ItemAction; 24] = [
            AddToGround,
            GroundToCursor,
            DropToGround,
            OnGround,
            PutInContainer,
            RemoveFromContainer,
            Equip,
            IndirectlySwapBodyItem,
            Unequip,
            SwapBodyItem,
            AddQuantity,
            AddToShop,
            RemoveFromShop,
            SwapInContainer,
            PutInBelt,
            RemoveFromBelt,
            SwapInBelt,
            AutoUnequip,
            ToCursor,
            ItemInSocket,
            Unknown14,
            UpdateStats,
            Unknown16,
            WeaponSwitch,
        ];
        KNOWN.get(usize::from(raw)).copied().unwrap_or(Other(raw))
    }

    pub fn raw(self) -> u8 {
        match self {
            ItemAction::Other(raw) => raw,
            known => (0..24u8)
                .find(|&raw| ItemAction::from_raw(raw) == known)
                .unwrap_or(u8::MAX),
        }
    }
}

/// The item flags word as sent (the server clears `INIT`, sets `JUST_SAVED` and, for compact-save base
/// items, `COMPACT_SAVE`; it clears `SOCKETED` on unidentified items).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ItemFlags(pub u32);

impl ItemFlags {
    pub const NEW_ITEM: u32 = 0x0000_0001;
    pub const TARGET: u32 = 0x0000_0002;
    pub const TARGETING: u32 = 0x0000_0004;
    pub const DELETED: u32 = 0x0000_0008;
    pub const IDENTIFIED: u32 = 0x0000_0010;
    pub const QUANTITY: u32 = 0x0000_0020;
    /// On a server RemoveFromContainer, this bit marks an item consumed in storage (classic 1.14d).
    pub const REMOVED_FROM_CONTAINER: u32 = 0x0000_0020;
    pub const SWITCH_IN: u32 = 0x0000_0040;
    pub const SWITCH_OUT: u32 = 0x0000_0080;
    pub const BROKEN: u32 = 0x0000_0100;
    pub const REPAIRED: u32 = 0x0000_0200;
    pub const SOCKETED: u32 = 0x0000_0800;
    pub const NO_SELL: u32 = 0x0000_1000;
    pub const IN_STORE: u32 = 0x0000_2000;
    pub const NO_EQUIP: u32 = 0x0000_4000;
    pub const NAMED: u32 = 0x0000_8000;
    pub const EAR: u32 = 0x0001_0000;
    pub const START_ITEM: u32 = 0x0002_0000;
    pub const INIT: u32 = 0x0008_0000;
    pub const COMPACT_SAVE: u32 = 0x0020_0000;
    pub const ETHEREAL: u32 = 0x0040_0000;
    pub const JUST_SAVED: u32 = 0x0080_0000;
    pub const PERSONALIZED: u32 = 0x0100_0000;
    /// The low-quality flag: on the wire it marks a gamble preview (the reader clears it and stops after the code).
    pub const GAMBLE: u32 = 0x0200_0000;
    pub const RUNEWORD: u32 = 0x0400_0000;
    pub const ITEM: u32 = 0x0800_0000;

    pub fn has(self, flag: u32) -> bool {
        self.0 & flag == flag
    }
    pub fn compact(self) -> bool {
        self.has(Self::COMPACT_SAVE)
    }
    pub fn ear(self) -> bool {
        self.has(Self::EAR)
    }
    pub fn gamble(self) -> bool {
        self.has(Self::GAMBLE)
    }
    pub fn identified(self) -> bool {
        self.has(Self::IDENTIFIED)
    }
    pub fn socketed(self) -> bool {
        self.has(Self::SOCKETED)
    }
    pub fn ethereal(self) -> bool {
        self.has(Self::ETHEREAL)
    }
}

/// The animation mode, 3 bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemMode {
    Stored,
    Equip,
    InBelt,
    OnGround,
    OnCursor,
    Dropping,
    Socketed,
    /// 7: the serializer's clamp value, no known name.
    Other7,
}

impl ItemMode {
    fn from_raw(raw: u8) -> Self {
        match raw {
            0 => ItemMode::Stored,
            1 => ItemMode::Equip,
            2 => ItemMode::InBelt,
            3 => ItemMode::OnGround,
            4 => ItemMode::OnCursor,
            5 => ItemMode::Dropping,
            6 => ItemMode::Socketed,
            _ => ItemMode::Other7,
        }
    }

    /// Modes 3 and 5 carry ground coordinates instead of a body location and grid cell.
    pub fn on_ground(self) -> bool {
        matches!(self, ItemMode::OnGround | ItemMode::Dropping)
    }
}

/// The body location, 4 bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum BodyLoc {
    None,
    Head,
    Neck,
    Torso,
    RightArm,
    LeftArm,
    RightRing,
    LeftRing,
    Belt,
    Feet,
    Gloves,
    SwitchRightArm,
    SwitchLeftArm,
    /// 13..=15, outside the 1.14d enumeration.
    Other(u8),
}

impl BodyLoc {
    fn from_raw(raw: u8) -> Self {
        use BodyLoc::*;
        const KNOWN: [BodyLoc; 13] = [
            None,
            Head,
            Neck,
            Torso,
            RightArm,
            LeftArm,
            RightRing,
            LeftRing,
            Belt,
            Feet,
            Gloves,
            SwitchRightArm,
            SwitchLeftArm,
        ];
        KNOWN.get(usize::from(raw)).copied().unwrap_or(Other(raw))
    }

    /// The 4-bit wire value; 1..=10 are also the `bodylocs.txt` rows of the inventory panel slots.
    pub fn raw(self) -> u8 {
        match self {
            BodyLoc::Other(raw) => raw,
            known => (0..13u8)
                .find(|&raw| BodyLoc::from_raw(raw) == known)
                .unwrap_or(u8::MAX),
        }
    }
}

/// The inventory page, decoded from the 3-bit store page field (the field is the page plus one; 0 means no page).
///
/// Pages 1 and 2 are the two trade grids.
/// The partner's offered item arrives with field 2, our own offer is confirmed with field 3.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum InvPage {
    Inventory,
    /// Page 1: the trade partner's offer, display only. The server refuses a pick-up
    /// from it.
    TradeOffer,
    /// Page 2: our own trade grid.
    Trade,
    Cube,
    Stash,
    Belt,
    /// Field value 7, outside the 1.14d enumeration.
    Other(u8),
}

impl InvPage {
    /// The earlier name of [`InvPage::TradeOffer`] (field 2 is a trade grid, not the equipment).
    #[deprecated(note = "field 2 is the partner's trade offer: use InvPage::TradeOffer")]
    #[allow(non_upper_case_globals)]
    pub const Equip: InvPage = InvPage::TradeOffer;

    fn from_field(field: u8) -> Option<Self> {
        Some(match field {
            0 => return None,
            1 => InvPage::Inventory,
            2 => InvPage::TradeOffer,
            3 => InvPage::Trade,
            4 => InvPage::Cube,
            5 => InvPage::Stash,
            6 => InvPage::Belt,
            other => InvPage::Other(other - 1),
        })
    }
}

/// Where the item is, as the bitstream states it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemLocation {
    /// Modes 3 and 5: subtile coordinates.
    Ground { x: u16, y: u16 },
    /// Every other mode: body location, grid cell (each clamped to 0..=15 by the server) and store page.
    Stored {
        body_loc: BodyLoc,
        x: u8,
        y: u8,
        page: Option<InvPage>,
    },
}

/// A base item code: 4 ASCII bytes as stored in the items tables (`"hp1 "`, `"lsd "`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ItemCode(pub [u8; 4]);

impl ItemCode {
    /// The code as text with trailing spaces trimmed, matching the items tables' `code` column, or `None` when the
    /// bytes are not printable ASCII.
    pub fn as_str(&self) -> Option<&str> {
        if !self.0.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
            return None;
        }
        std::str::from_utf8(&self.0)
            .ok()
            .map(|code| code.trim_end_matches(' '))
    }
}

/// Supported placements for a standalone compact item body.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactItemPlacement {
    Ground {
        x: u16,
        y: u16,
    },
    /// The player's first inventory page. Cells are limited to the four-bit wire range.
    Inventory {
        x: u8,
        y: u8,
    },
    /// The head slot, with no inventory page or grid coordinates.
    EquippedHead,
    /// A belt cell (0..=15) in the X field, with Y and the page zero.
    Belt { cell: u8 },
    /// The cursor item retains its four-bit position fields from the caller.
    Cursor {
        x: u8,
        y: u8,
        page: CompactCursorPage,
    },
}

/// The page serialized in the cursor item's location fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactCursorPage {
    /// No current page, as in a saved cursor item's owner replay.
    None,
    /// The prior backpack page in the owner's RemoveFromContainer reply.
    PreviousInventory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompactItemEncodeError {
    FormatOutOfRange(u16),
    InventoryPositionOutOfRange { x: u8, y: u8 },
    CursorPositionOutOfRange { x: u8, y: u8 },
    InvalidCode(ItemCode),
}

impl fmt::Display for CompactItemEncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FormatOutOfRange(format) => write!(f, "item format {format} exceeds 10 bits"),
            Self::InventoryPositionOutOfRange { x, y } => {
                write!(
                    f,
                    "item inventory position ({x}, {y}) exceeds four bits per coordinate"
                )
            }
            Self::CursorPositionOutOfRange { x, y } => {
                write!(
                    f,
                    "item cursor position ({x}, {y}) exceeds four bits per coordinate"
                )
            }
            Self::InvalidCode(code) => write!(f, "invalid compact item base code {:?}", code.0),
        }
    }
}

impl std::error::Error for CompactItemEncodeError {}

/// Encode the body of an identified compact item for the live item packet.
/// The caller supplies a base code whose compact form ends after the code.
/// The caller also supplies the packet action and envelope separately.
pub fn encode_compact_item_bits(
    code: ItemCode,
    format: u16,
    placement: CompactItemPlacement,
) -> Result<Vec<u8>, CompactItemEncodeError> {
    if format > 0x03ff {
        return Err(CompactItemEncodeError::FormatOutOfRange(format));
    }
    if code.as_str().is_none_or(str::is_empty) {
        return Err(CompactItemEncodeError::InvalidCode(code));
    }
    let mut writer = BitWriter::default();
    let flags = ItemFlags::COMPACT_SAVE | ItemFlags::JUST_SAVED | ItemFlags::IDENTIFIED;
    writer.put(flags, 32).put(u32::from(format), 10);
    match placement {
        CompactItemPlacement::Ground { x, y } => {
            writer.put(3, 3).put(u32::from(x), 16).put(u32::from(y), 16);
        }
        CompactItemPlacement::Inventory { x, y } => {
            if x > 0x0f || y > 0x0f {
                return Err(CompactItemEncodeError::InventoryPositionOutOfRange { x, y });
            }
            writer.put_grid_position(0, BodyLoc::None, x, y, 1);
        }
        CompactItemPlacement::EquippedHead => {
            writer.put_grid_position(1, BodyLoc::Head, 0, 0, 0);
        }
        CompactItemPlacement::Belt { cell } => {
            if cell > 0x0f {
                return Err(CompactItemEncodeError::InventoryPositionOutOfRange { x: cell, y: 0 });
            }
            writer.put_grid_position(2, BodyLoc::None, cell, 0, 0);
        }
        CompactItemPlacement::Cursor { x, y, page } => {
            if x > 0x0f || y > 0x0f {
                return Err(CompactItemEncodeError::CursorPositionOutOfRange { x, y });
            }
            let page = match page {
                CompactCursorPage::None => 0,
                CompactCursorPage::PreviousInventory => 1,
            };
            writer.put_grid_position(4, BodyLoc::None, x, y, page);
        }
    }
    writer.put(u32::from_le_bytes(code.0), 32);
    Ok(writer.bytes)
}

/// What the item is, only as far as the packet itself says.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum ItemBase {
    /// The base code from the items tables.
    Code(ItemCode),
    /// A player ear (flag `EAR`, compact): owner class, owner level and name bytes without the terminator.
    Ear { class: u8, level: u8, name: Vec<u8> },
}

/// Quality, 4 bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemQuality {
    Inferior,
    Normal,
    Superior,
    Magic,
    Set,
    Rare,
    Unique,
    Crafted,
    Tempered,
    /// 0 and 10..=15, outside the 1.14d enumeration.
    Other(u8),
}

impl ItemQuality {
    fn from_raw(raw: u8) -> Self {
        match raw {
            1 => ItemQuality::Inferior,
            2 => ItemQuality::Normal,
            3 => ItemQuality::Superior,
            4 => ItemQuality::Magic,
            5 => ItemQuality::Set,
            6 => ItemQuality::Rare,
            7 => ItemQuality::Unique,
            8 => ItemQuality::Crafted,
            9 => ItemQuality::Tempered,
            other => ItemQuality::Other(other),
        }
    }
}

/// The table-independent fields at the start of a complete (non-compact, non-gamble) item.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct CompleteHeader {
    /// Items in the item's own sockets (0..=7); each follows as a separate 0x9D packet.
    pub sockets_filled: u8,
    pub item_level: u8,
    pub quality: ItemQuality,
    /// The inventory graphic variant, present when the item type has variable graphics.
    pub inv_gfx: Option<u8>,
    /// The automatic affix index (relative to the automagic table), when set.
    pub auto_affix: Option<u16>,
}

/// Wire value of a unique or set row id that names no row (file index -1 is written as 4095).
pub const NO_QUALITY_ROW: u16 = 4095;

/// The unique or set row an instance names. The row is an INSTANCE fact (two `rin` rings can be different uniques);
/// the base code stays the item TYPE.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum QualityRow {
    /// Not on the wire: the item is not identified (the client serializer writes the id only for identified items).
    NotSent,
    /// The server had no row (4095).
    NoRow,
    /// 0-based record index of `uniqueitems.txt` (unique) or `setitems.txt` (set): the compiled record order, which is
    /// the tables' `*ID` column (the `Expansion` separator rows are not records).
    Row(u16),
}

impl QualityRow {
    fn from_wire(raw: u32) -> Self {
        if raw == u32::from(NO_QUALITY_ROW) {
            QualityRow::NoRow
        } else {
            QualityRow::Row(raw as u16)
        }
    }

    pub fn row(self) -> Option<u16> {
        match self {
            QualityRow::Row(row) => Some(row),
            _ => None,
        }
    }
}

/// A normal-quality charm's single affix (raw 11-bit id; a prefix id is relative to the first prefix row).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CharmAffix {
    Prefix(u16),
    Suffix(u16),
}

/// The item-type facts the normal-quality fields depend on (the game's item type test on the base row's `type` and
/// `type2` through the itemtypes.txt `Equiv1`/`Equiv2` chains). The itemtypes rows behind these item types
/// in the installed table: `char` (charm), `body` (body part) unless also `play` (player body part), `scro`
/// (scroll), `book` (book).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct NormalTypes {
    pub charm: bool,
    /// A body part that is not a player body part (an ear is `play`).
    pub monster_body_part: bool,
    pub scroll_or_book: bool,
}

/// The quality-specific fields after the automatic affix. Ids are the raw wire values; turning affix ids into
/// table rows needs the installed affix tables (the prefix base offset), which this decoder does not read.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub enum QualityData {
    /// Inferior (1) and superior (3): the 3-bit quality file index.
    FileIndex(u8),
    /// Normal (2): only the fields the item type has (decoded with [`NormalTypes`]).
    Normal {
        /// `None`: not a charm, or not identified.
        charm_affix: Option<CharmAffix>,
        /// Monster body parts: the 10-bit monster row the part came from.
        monster_file: Option<u16>,
        /// Scrolls and books: the 5-bit scroll type.
        scroll_type: Option<u8>,
    },
    /// Magic (4): prefix and suffix, `None` when not identified.
    Magic {
        affixes: Option<(u16, u16)>,
    },
    /// Rare (6) and crafted (8): the two name ids (`None` when not identified) and three prefix/suffix slots (always
    /// sent; `None` = empty slot).
    Rare {
        names: Option<(u8, u8)>,
        affixes: [(Option<u16>, Option<u16>); 3],
    },
    /// Tempered (9): the two name ids, `None` when not identified.
    Tempered {
        names: Option<(u8, u8)>,
    },
    Unique(QualityRow),
    Set(QualityRow),
}

impl QualityData {
    /// The unique or set row the instance names, if any.
    pub fn quality_row(&self) -> Option<QualityRow> {
        match self {
            QualityData::Unique(row) | QualityData::Set(row) => Some(*row),
            _ => None,
        }
    }
}

/// An ear in the complete format (flag `EAR` without `COMPACT_SAVE`): owner class, level and name.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct CompleteEar {
    pub class: u8,
    pub level: u8,
    pub name: Vec<u8>,
}

/// Why decoding of the bitstream stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemStop {
    /// Every table-independent field was read; any remaining data needs the item and stat tables.
    Tables,
    /// A gamble preview, which ends after the base code.
    Gamble,
    /// The bitstream ended inside the named field; that field and the ones after it are `None`.
    Truncated { field: &'static str },
    /// An ear name without a terminator within the 16 characters the name buffer holds.
    EarNameUnterminated,
    /// A personalized name without a terminator within the 16 characters the name buffer holds.
    NameUnterminated,
    /// Normal quality: the next fields depend on the item type ([`NormalTypes`]); `tail_bit` is where they start.
    NeedsItemType,
    /// A quality value outside 1..=9. The reader rejects the item there, so nothing after the quality is read:
    /// [`CompleteHeader::inv_gfx`] and [`CompleteHeader::auto_affix`] are `None` and `tail_bit` is the bit after it.
    UnknownQuality(u8),
}

/// One stat's save width as the item serializer writes it: itemstatcost.txt `Save Bits` and `Save Add`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct SaveWidth {
    pub bits: u8,
    pub add: u32,
}

/// The installed item- and stat-table facts the fields after the name depend on (module doc). The item types
/// are item type checks on the base row's `type` / `type2` through the itemtypes.txt Equiv chains.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct TailLayout {
    /// Type `armo`: armor class and durability.
    pub armor: bool,
    /// Type `weap` (only when not `armo`): durability.
    pub weapon: bool,
    /// Type `gold` (only when neither): the gold amount.
    pub gold: bool,
    /// Items table `stackable`: the quantity.
    pub stackable: bool,
    /// itemstatcost.txt `armorclass` (stat 31).
    pub armor_class: SaveWidth,
    /// itemstatcost.txt `maxdurability` (stat 73).
    pub max_durability: SaveWidth,
    /// itemstatcost.txt `durability` (stat 72).
    pub durability: SaveWidth,
    /// itemstatcost.txt `item_numsockets` (stat 194); its `Save Add` is not applied (neither side uses it).
    pub sockets: SaveWidth,
}

/// One field of [`ItemTail`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum TailField<T> {
    /// Not decoded: the decoder stopped at or before this field ([`ItemTail::stop`]).
    #[default]
    NotDecoded,
    /// Not on the wire for this item (its types or flags have no such field).
    Absent,
    Value(T),
}

impl<T: Copy> TailField<T> {
    pub fn value(self) -> Option<T> {
        match self {
            TailField::Value(v) => Some(v),
            _ => None,
        }
    }
}

/// Maximum and current durability as base stats (the reader's values after `Save Add`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct WireDurability {
    pub max: i64,
    /// `None` when `max` is 0: the writer sends the current value only for a non-zero maximum.
    pub current: Option<i64>,
}

/// Whether stat lists follow the tail. Their stats can change displayed values (defense, maximum durability),
/// so a base value is the displayed one only when no stat follows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum StatLists {
    /// The decoder stopped before the lists.
    #[default]
    NotDecoded,
    /// Not sent: the item is not identified (the client form writes stats only for identified items).
    NotSent,
    /// Sent and empty: no set list (mask 0) and every list's first stat id is the 511 terminator (one list, two
    /// with a runeword).
    Empty,
    /// At least one stat or set list follows; not decoded here.
    Present,
}

/// Why the tail decoder stopped before the stat lists.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TailStop {
    /// The bitstream ended inside the named field; it and the fields after it are not decoded.
    Truncated { field: &'static str },
    /// A [`TailLayout`] width above 32 bits for the named field.
    Width { field: &'static str },
}

/// The fields between the name and the stat lists of a complete item (module doc), decoded with a
/// [`TailLayout`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct ItemTail {
    /// Base armor class (`armo` items).
    pub armor_class: TailField<i64>,
    /// `armo` and `weap` items.
    pub durability: TailField<WireDurability>,
    pub gold: TailField<u32>,
    pub quantity: TailField<u16>,
    /// The total socket count as written (flag `SOCKETED`), before the reader's clamp.
    pub sockets: TailField<u8>,
    /// The 5-bit set list mask (identified set items).
    pub set_lists: TailField<u8>,
    pub stat_lists: StatLists,
    /// Bit offset of the first stat list, once everything before it was read and the item is identified.
    pub stats_bit: Option<usize>,
    /// `None` when every field up to the stat lists was read.
    pub stop: Option<TailStop>,
}

/// The decoded item bitstream.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct ItemBits {
    pub flags: Option<ItemFlags>,
    /// The 10-bit item format (version) field.
    pub format: Option<u16>,
    pub mode: Option<ItemMode>,
    pub location: Option<ItemLocation>,
    pub base: Option<ItemBase>,
    pub complete: Option<CompleteHeader>,
    pub quality_data: Option<QualityData>,
    /// The runeword's string id (runes.txt), flag `RUNEWORD`.
    pub runeword: Option<u16>,
    /// A complete-format ear.
    pub ear: Option<CompleteEar>,
    /// The personalized name without the terminator, flag `PERSONALIZED`.
    pub personal_name: Option<Vec<u8>>,
    /// The fields between the name and the stat lists, decoded only with a [`TailLayout`]
    /// ([`ItemBits::continue_tail`]); `None` without one, for compact and gamble items, and when the decoder stopped
    /// before the name ended.
    pub tail: Option<ItemTail>,
    pub stop: Option<ItemStop>,
    /// Bit offset in the bitstream where this decoder stopped (the start of table-dependent data on [`ItemStop::Tables`]).
    pub tail_bit: usize,
    /// Bitstream length in bytes (the packet length minus the header).
    pub bitstream_len: usize,
    /// The bitstream bytes as received (stream boundary: the packet length minus the header, nothing after it).
    pub stream: Vec<u8>,
}

impl ItemBits {
    /// Decodes the same bitstream again with the item-type facts (after [`ItemStop::NeedsItemType`]).
    pub fn continue_typed(&self, types: NormalTypes) -> ItemBits {
        decode_item_bits_typed(&self.stream, Some(types))
    }

    /// Decodes the same bitstream again with the table facts of the fields after the name (and the normal-quality
    /// item-type facts, when the item needs them).
    pub fn continue_tail(&self, types: Option<NormalTypes>, layout: TailLayout) -> ItemBits {
        decode_item_bits_full(&self.stream, types, Some(layout))
    }

    /// The gold amount of a compact gold item, read at [`Self::tail_bit`] right after the base code.
    /// Layout: for a non-ear item of
    /// type gold, one bit "amount of 4096 or more", then the amount (stat `gold`) in 32 bits when it is set,
    /// else 12 bits. The caller decides that the base is gold (itemtypes.txt `gold` in its type chain); this decoder
    /// has no tables. `None` for an ear, a complete item, a decode that stopped before the code, or a bitstream that
    /// ends inside the amount (the packet length is the boundary).
    pub fn compact_gold(&self) -> Option<u32> {
        if !self.compact_code() {
            return None;
        }
        let known = Known { compact: Some(CompactFacts { gold: true, quest: None }), ..Known::default() };
        match read_client(&self.stream, &known) {
            (v, None, _) => v.compact?.coded?.gold.map(|g| g.amount as u32),
            _ => None,
        }
    }

    /// Compact quest difficulty in a headerless 1.14d client item packet. The caller supplies the
    /// installed non-gold base's `quest` and `questdiffcheck` decision as `layout`: `Value` carries
    /// stat 356's `Save Bits` / `Save Add`, `Absent` means the field is known absent, and
    /// `NotDecoded` means the table facts are unknown. A compact gold base has no quest field.
    ///
    /// Returns the save value after subtracting `Save Add`. Installed stat 356 has `ValShift` 0.
    /// Preserve all encoded values, including 3. This follows the compact serializer's quest field,
    /// independently of the outer save-file version used by the classic save reader.
    pub fn compact_quest_difficulty(&self, layout: TailField<SaveWidth>) -> TailField<i64> {
        if !self.compact_code() || self.flags.is_none_or(|flags| flags.gamble()) {
            return TailField::NotDecoded;
        }
        match layout {
            TailField::Absent => TailField::Absent,
            TailField::Value(save) if (1..=32).contains(&save.bits) => {
                let known = Known { compact: Some(CompactFacts { gold: false, quest: Some(save) }), ..Known::default() };
                match read_client(&self.stream, &known) {
                    (v, None, _) => match v.compact.and_then(|c| c.coded).and_then(|c| c.quest_difficulty) {
                        Some(raw) => TailField::Value(raw as i64 - i64::from(save.add)),
                        None => TailField::NotDecoded,
                    },
                    _ => TailField::NotDecoded,
                }
            }
            _ => TailField::NotDecoded,
        }
    }

    /// A compact item with a base code whose decode reached the table-dependent fields.
    fn compact_code(&self) -> bool {
        self.flags.is_some_and(|f| f.compact() && !f.ear())
            && matches!(self.base, Some(ItemBase::Code(_)))
            && self.stop == Some(ItemStop::Tables)
    }
}

/// Owner unit of a 0x9D packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ItemOwner {
    pub unit_type: u8,
    pub unit_id: u32,
}

impl ItemOwner {
    /// The server writes type 6 and id -1 when the packet has no owner unit.
    pub fn is_none(self) -> bool {
        self.unit_type == NO_OWNER_TYPE && self.unit_id == u32::MAX
    }
}

/// One decoded 0x9C or 0x9D packet.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ItemPacket {
    pub opcode: u8,
    pub action: ItemAction,
    /// Total packet length from byte 2.
    pub length: u8,
    pub component: u8,
    /// The item's unit id (`u32::MAX` when the server had no item).
    pub item_id: u32,
    /// 0x9D only.
    pub owner: Option<ItemOwner>,
    pub item: ItemBits,
}

/// A malformed item packet header. A buffer that is merely shorter than the packet is not an error.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ItemError {
    NotItemPacket(u8),
    LengthBelowHeader {
        opcode: u8,
        length: u8,
        header: usize,
    },
    LengthAboveMax {
        opcode: u8,
        length: u8,
    },
}

impl fmt::Display for ItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemError::NotItemPacket(op) => {
                write!(f, "opcode 0x{op:02x} is not a D2GS item packet")
            }
            ItemError::LengthBelowHeader {
                opcode,
                length,
                header,
            } => {
                write!(
                    f,
                    "item packet 0x{opcode:02x} length {length} is below its {header}-byte header"
                )
            }
            ItemError::LengthAboveMax { opcode, length } => {
                write!(
                    f,
                    "item packet 0x{opcode:02x} length {length} exceeds {MAX_ITEM_PACKET_LEN}"
                )
            }
        }
    }
}

impl std::error::Error for ItemError {}

/// Decodes one item packet at the start of `data`.
///
/// Returns `Ok(None)` while `data` is shorter than the declared packet length (or than the 3 bytes that hold it), and
/// otherwise the packet with its length so the caller can advance. Bytes after the packet are not read.
pub fn decode_item_packet(data: &[u8]) -> Result<Option<(ItemPacket, usize)>, ItemError> {
    let Some(&opcode) = data.first() else {
        return Ok(None);
    };
    let header = match opcode {
        ITEM_WORLD => ITEM_WORLD_HEADER,
        ITEM_OWNED => ITEM_OWNED_HEADER,
        other => return Err(ItemError::NotItemPacket(other)),
    };
    let Some(&length) = data.get(2) else {
        return Ok(None);
    };
    let len = usize::from(length);
    if len < header {
        return Err(ItemError::LengthBelowHeader {
            opcode,
            length,
            header,
        });
    }
    if len > MAX_ITEM_PACKET_LEN {
        return Err(ItemError::LengthAboveMax { opcode, length });
    }
    let Some(packet) = data.get(..len) else {
        return Ok(None);
    };
    let u32_at = |at: usize| {
        u32::from_le_bytes([packet[at], packet[at + 1], packet[at + 2], packet[at + 3]])
    };
    let owner = (opcode == ITEM_OWNED).then(|| ItemOwner {
        unit_type: packet[8],
        unit_id: u32_at(9),
    });
    let item = decode_item_bits(&packet[header..]);
    Ok(Some((
        ItemPacket {
            opcode,
            action: ItemAction::from_raw(packet[1]),
            length,
            component: packet[3],
            item_id: u32_at(4),
            owner,
            item,
        },
        len,
    )))
}

/// Decodes the table-independent fields of a client item bitstream (no `JM` header, as sent in 0x9C/0x9D).
pub fn decode_item_bits(bits: &[u8]) -> ItemBits {
    decode_item_bits_typed(bits, None)
}

/// [`decode_item_bits`] with the item-type facts that normal-quality items need.
pub fn decode_item_bits_typed(bits: &[u8], types: Option<NormalTypes>) -> ItemBits {
    decode_item_bits_full(bits, types, None)
}

/// [`decode_item_bits_typed`] that also decodes a complete item's fields after the name with `layout`
/// ([`ItemBits::tail`]).
///
/// The bitstream goes through the generated client-form layout ([`crate::layout::item`]) with only the table facts
/// the caller passed: the reader stops at the first field that needs another one, and that stop becomes
/// [`ItemBits::stop`] and [`ItemBits::tail_bit`].
pub fn decode_item_bits_full(bits: &[u8], types: Option<NormalTypes>, layout: Option<TailLayout>) -> ItemBits {
    let mut item = ItemBits {
        bitstream_len: bits.len(),
        stream: bits.to_vec(),
        ..ItemBits::default()
    };
    let (v, stop, end) = read_client(bits, &Known { types, ..Known::default() });
    let (stop, tail_bit) = fill(&mut item, &v, stop.as_ref(), end);
    item.stop = Some(stop);
    item.tail_bit = tail_bit;
    if let (Some(layout), ItemStop::Tables, Some(header), Some(flags)) = (layout, stop, item.complete, item.flags) {
        item.tail = Some(read_tail(bits, types, layout, flags, header.quality));
    }
    item
}

/// The client form of the generated layout.
const CLIENT: l::Params = l::Params { server: false };

/// One client-form item read up to its first stop, and the bit after the last field read.
fn read_client(bits: &[u8], known: &Known) -> (l::Item, Option<Stop>, usize) {
    let mut r = Reader::new(bits);
    let (v, stop) = l::Item::read_partial(&mut r, &CLIENT, known);
    let end = r.bit_pos();
    (v, stop, end)
}

/// The facts of a compact base that its continuations ([`ItemBits::compact_gold`],
/// [`ItemBits::compact_quest_difficulty`]) supply.
#[derive(Clone, Copy, Debug)]
struct CompactFacts {
    gold: bool,
    /// Quest and `questdiffcheck`: stat 356's width.
    quest: Option<SaveWidth>,
}

/// The table facts the caller supplied, as the generated reader asks for them. Every other column is unknown, so
/// the reader stops at the first field that needs one.
#[derive(Clone, Copy, Debug, Default)]
struct Known {
    types: Option<NormalTypes>,
    layout: Option<TailLayout>,
    compact: Option<CompactFacts>,
}

impl SaveTables for Known {
    fn base(&self, _: [u8; 4]) -> Option<BaseColumns> {
        None
    }

    fn stat(&self, _: u16) -> Option<StatColumns> {
        None
    }

    fn base_column(&self, _: [u8; 4], column: BaseColumn) -> Option<bool> {
        let (types, layout, compact) = (self.types, self.layout, self.compact);
        match column {
            BaseColumn::Charm => types.map(|t| t.charm),
            BaseColumn::BodyPart => types.map(|t| t.monster_body_part),
            BaseColumn::ScrollOrBook => types.map(|t| t.scroll_or_book),
            BaseColumn::Armor => layout.map(|x| x.armor),
            BaseColumn::Weapon => layout.map(|x| x.weapon),
            BaseColumn::Gold => layout.map(|x| x.gold).or(compact.map(|c| c.gold)),
            BaseColumn::Stackable => layout.map(|x| x.stackable),
            BaseColumn::Quest | BaseColumn::QuestDiffCheck => compact.map(|c| c.quest.is_some()),
            // Only the D2R save layout asks for it.
            BaseColumn::AdvancedStashStackable => None,
        }
    }

    fn stat_column(&self, id: u16, column: StatColumn) -> Option<i64> {
        let width = match (id, self.layout, self.compact) {
            (31, Some(x), _) => x.armor_class,
            (73, Some(x), _) => x.max_durability,
            (72, Some(x), _) => x.durability,
            (194, Some(x), _) => x.sockets,
            (356, _, Some(CompactFacts { quest: Some(w), .. })) => w,
            _ => return None,
        };
        match column {
            StatColumn::SaveBits => (width.bits <= 32).then_some(i64::from(width.bits)),
            StatColumn::SaveAdd => Some(i64::from(width.add)),
            _ => None,
        }
    }
}

/// The groups of fields in reading order; [`ItemBits`] gets a group only when all of it was read.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Stage {
    Flags,
    Format,
    Mode,
    Location,
    Base,
    Header,
    Quality,
    Runeword,
    Name,
    Tables,
    End,
}

/// The group a stop's field path belongs to.
fn stage(fields: &[&str]) -> Stage {
    match fields {
        ["flags", ..] => Stage::Flags,
        ["format", ..] => Stage::Format,
        ["mode", ..] => Stage::Mode,
        ["ground" | "stored", ..] => Stage::Location,
        ["compact", "ear", ..] | ["compact", "coded", "code"] | ["complete", "code"] => Stage::Base,
        ["complete", "rest", "n_socketed" | "ilvl" | "quality" | "has_gfx" | "gfx" | "has_auto_affix" | "auto_affix"] => {
            Stage::Header
        }
        ["complete", "rest", "quality_data", ..] => Stage::Quality,
        ["complete", "rest", "runeword"] => Stage::Runeword,
        ["complete", "rest", "ear" | "personal_name", ..] => Stage::Name,
        _ => Stage::Tables,
    }
}

/// The [`ItemStop::Truncated`] name of the field a stop's path ends in.
fn truncated_field(fields: &[&str], rest: Option<&l::CompleteRest>) -> &'static str {
    let quality_data = rest.map(|r| &r.quality_data);
    match fields {
        ["flags"] => "flags",
        ["format"] => "format",
        ["mode"] => "mode",
        ["ground", "x"] => "ground x",
        ["ground", "y"] => "ground y",
        ["stored", "body_loc"] => "body location",
        ["stored", "x"] => "grid x",
        ["stored", "y"] => "grid y",
        ["stored", "page"] => "store page",
        [.., "ear", "class"] => "ear class",
        [.., "ear", "level"] => "ear level",
        [.., "ear", "name"] => "ear name",
        ["compact", "coded", "code"] | ["complete", "code"] => "code",
        ["complete", "rest", "n_socketed"] => "sockets filled",
        ["complete", "rest", "ilvl"] => "item level",
        ["complete", "rest", "quality"] => "quality",
        ["complete", "rest", "has_gfx"] => "inventory graphic flag",
        ["complete", "rest", "gfx"] => "inventory graphic",
        ["complete", "rest", "has_auto_affix"] => "auto affix flag",
        ["complete", "rest", "auto_affix"] => "auto affix",
        ["complete", "rest", "runeword"] => "runeword",
        ["complete", "rest", "personal_name"] => "personal name",
        ["complete", "rest", "quality_data", q @ ..] => match q {
            ["index"] => "quality file index",
            ["charm", "prefix"] => "charm affix kind",
            ["charm", "affix"] => match quality_data {
                Some(l::CompleteRestQualityData::NormalData(l::NormalData { charm: Some(c), .. })) if c.prefix => {
                    "charm prefix"
                }
                _ => "charm suffix",
            },
            ["body_part"] => "body part monster",
            ["scroll"] => "scroll type",
            ["prefix"] => "magic prefix",
            ["suffix"] => "magic suffix",
            ["name1"] => "rare prefix name",
            ["name2"] => "rare suffix name",
            ["affixes", field] => {
                // The slot being read is the last one kept; slots alternate prefix, suffix.
                let suffix = match quality_data {
                    Some(l::CompleteRestQualityData::Rare(r)) => r.affixes.len() % 2 == 0,
                    _ => false,
                };
                match (*field, suffix) {
                    ("present", false) => "rare prefix flag",
                    ("present", true) => "rare suffix flag",
                    (_, false) => "rare prefix",
                    (_, true) => "rare suffix",
                }
            }
            ["row"] => "quality row",
            _ => "quality data",
        },
        _ => "item",
    }
}

/// Copies what the generated reader read into `item`, group by group up to its stop, and returns the decoder's
/// stop and the bit where it stopped. `end` is the bit after the last field read.
fn fill(item: &mut ItemBits, v: &l::Item, stop: Option<&Stop>, end: usize) -> (ItemStop, usize) {
    let fields = stop.map(Stop::fields).unwrap_or_default();
    let at = if stop.is_some() { stage(&fields) } else { Stage::End };
    let rest = v.complete.as_ref().and_then(|c| c.rest.as_ref());
    let cut = |s: Stage| match stop {
        Some(st) if at == s => Some((ItemStop::Truncated { field: truncated_field(&fields, rest) }, st.bit())),
        _ => None,
    };
    // The start of the table-dependent fields, once every name was read: the reader stops there for want of the
    // item tables, or has read the whole item.
    let names_end = stop.map_or(end, Stop::bit);
    // Where a name starts when the stream ended inside it.
    let in_name = |s: Stage| match stop {
        Some(st) if at == s && matches!(fields.last(), Some(&("name" | "personal_name"))) => Some(st.bit()),
        _ => None,
    };

    if let Some(s) = cut(Stage::Flags) {
        return s;
    }
    item.flags = Some(ItemFlags(v.flags));
    if let Some(s) = cut(Stage::Format) {
        return s;
    }
    item.format = Some(v.format);
    if let Some(s) = cut(Stage::Mode) {
        return s;
    }
    item.mode = Some(ItemMode::from_raw(v.mode));
    if let Some(s) = cut(Stage::Location) {
        return s;
    }
    item.location = match (&v.ground, &v.stored) {
        (Some(g), _) => Some(ItemLocation::Ground { x: g.x, y: g.y }),
        (_, Some(s)) => Some(ItemLocation::Stored {
            body_loc: BodyLoc::from_raw(s.body_loc),
            x: s.x,
            y: s.y,
            page: InvPage::from_field(s.page),
        }),
        _ => None,
    };

    if let Some(c) = &v.compact {
        if let Some(ear) = &c.ear {
            if let Some(s) = cut(Stage::Base).filter(|_| in_name(Stage::Base).is_none()) {
                return s;
            }
            let name = match read_name(&ear.name, in_name(Stage::Base), names_end, "ear name", ItemStop::EarNameUnterminated) {
                Ok(name) => name,
                Err(s) => return s,
            };
            item.base = Some(ItemBase::Ear { class: ear.class, level: ear.level, name });
        } else {
            if let Some(s) = cut(Stage::Base) {
                return s;
            }
            item.base = c.coded.as_ref().map(|k| ItemBase::Code(ItemCode(k.code.to_le_bytes())));
        }
        // Gold amount and quest difficulty depend on the item type and stat tables ([`ItemBits::compact_gold`]
        // reads the gold amount once the caller knows the base is gold).
        return (ItemStop::Tables, names_end);
    }

    let Some(c) = &v.complete else {
        return (ItemStop::Truncated { field: "item" }, end);
    };
    if let Some(s) = cut(Stage::Base) {
        return s;
    }
    item.base = Some(ItemBase::Code(ItemCode(c.code.to_le_bytes())));
    let Some(rest) = &c.rest else {
        return (ItemStop::Gamble, end);
    };
    let quality = ItemQuality::from_raw(rest.quality);
    let header = CompleteHeader {
        sockets_filled: rest.n_socketed,
        item_level: rest.ilvl,
        quality,
        inv_gfx: rest.gfx,
        auto_affix: rest.auto_affix,
    };
    if let (Some(st), Stage::Header) = (stop, at) {
        if st.error.kind == ErrorKind::Invalid {
            // The reader rejects the item at its quality: nothing after it is read.
            item.complete = Some(header);
            return (ItemStop::UnknownQuality(rest.quality), st.bit() + 4);
        }
        return (ItemStop::Truncated { field: truncated_field(&fields, Some(rest)) }, st.bit());
    }
    item.complete = Some(header);
    if let (Some(st), Stage::Quality) = (stop, at) {
        if st.error.kind == ErrorKind::Table {
            return (ItemStop::NeedsItemType, st.bit());
        }
        return (ItemStop::Truncated { field: truncated_field(&fields, Some(rest)) }, st.bit());
    }
    item.quality_data = quality_data(quality, &rest.quality_data);
    if let Some(s) = cut(Stage::Runeword) {
        return s;
    }
    item.runeword = rest.runeword;
    if let Some(ear) = &rest.ear {
        if let Some(s) = cut(Stage::Name).filter(|_| in_name(Stage::Name).is_none()) {
            return s;
        }
        let name = match read_name(&ear.name, in_name(Stage::Name), names_end, "ear name", ItemStop::EarNameUnterminated) {
            Ok(name) => name,
            Err(s) => return s,
        };
        item.ear = Some(CompleteEar { class: ear.class, level: ear.level, name });
    } else if let Some(chars) = &rest.personal_name {
        match read_name(chars, in_name(Stage::Name), names_end, "personal name", ItemStop::NameUnterminated) {
            Ok(name) => item.personal_name = Some(name),
            Err(s) => return s,
        }
    }
    // Armor class, durability, sockets, quantity and the stat lists need the item and stat tables.
    (ItemStop::Tables, names_end)
}

/// A 7-bit character name as read, at most 15 characters (the 16-byte name buffer), without its terminator.
/// `cut`: the name's start bit when the stream ended inside it; `end`: the bit after it otherwise.
fn read_name(
    chars: &[u8],
    cut: Option<usize>,
    end: usize,
    field: &'static str,
    unterminated: ItemStop,
) -> Result<Vec<u8>, (ItemStop, usize)> {
    let start = cut.unwrap_or_else(|| end.saturating_sub(7 * chars.len()));
    if chars.len() >= 16 && !chars[..16].contains(&0) {
        return Err((unterminated, start + 7 * 16));
    }
    if cut.is_some() {
        return Err((ItemStop::Truncated { field }, start + 7 * chars.len()));
    }
    Ok(chars.strip_suffix(&[0]).unwrap_or(chars).to_vec())
}

/// The quality-specific fields as the decoder reports them.
fn quality_data(quality: ItemQuality, d: &l::CompleteRestQualityData) -> Option<QualityData> {
    use l::CompleteRestQualityData as D;
    let row = |r: &l::QualityRow| r.row.map_or(QualityRow::NotSent, |raw| QualityRow::from_wire(u32::from(raw)));
    Some(match d {
        D::FileIndex(f) => QualityData::FileIndex(f.index),
        D::NormalData(n) => QualityData::Normal {
            charm_affix: n
                .charm
                .as_ref()
                .map(|c| if c.prefix { CharmAffix::Prefix(c.affix) } else { CharmAffix::Suffix(c.affix) }),
            monster_file: n.body_part,
            scroll_type: n.scroll,
        },
        D::Magic(m) => QualityData::Magic { affixes: m.prefix.zip(m.suffix) },
        D::Rare(r) => {
            let slot = |i: usize| r.affixes.get(i).and_then(|s| s.affix);
            QualityData::Rare {
                names: r.name1.zip(r.name2),
                affixes: [(slot(0), slot(1)), (slot(2), slot(3)), (slot(4), slot(5))],
            }
        }
        D::Tempered(t) => QualityData::Tempered { names: t.name1.zip(t.name2) },
        D::QualityRow(r) if quality == ItemQuality::Unique => QualityData::Unique(row(r)),
        D::QualityRow(r) => QualityData::Set(row(r)),
        D::NoCase => return None,
    })
}

/// The fields between the name and the stat lists (module doc), read again with the table facts of `layout`.
fn read_tail(bits: &[u8], types: Option<NormalTypes>, lay: TailLayout, flags: ItemFlags, quality: ItemQuality) -> ItemTail {
    let (v, stop, end) = read_client(bits, &Known { types, layout: Some(lay), compact: None });
    let rest = v.complete.and_then(|c| c.rest).unwrap_or_default();
    // Known from the layout and flags; a field the decoder does not reach stays NOT DECODED, never Absent.
    let mut tail = ItemTail {
        armor_class: expected(lay.armor),
        durability: expected(lay.armor || lay.weapon),
        gold: expected(!lay.armor && !lay.weapon && lay.gold),
        quantity: expected(lay.stackable),
        sockets: expected(flags.socketed()),
        set_lists: expected(flags.identified() && quality == ItemQuality::Set),
        stat_lists: if flags.identified() { StatLists::NotDecoded } else { StatLists::NotSent },
        stats_bit: None,
        stop: None,
    };
    const ORDER: [&str; 6] = ["armor_class", "durability", "gold", "quantity", "sockets", "stats"];
    let fields = stop.as_ref().map(Stop::fields).unwrap_or_default();
    let at = match &stop {
        Some(_) => fields.get(2).and_then(|f| ORDER.iter().position(|o| o == f)).unwrap_or(0),
        None => ORDER.len(),
    };
    let inner = fields.get(3).copied();
    let eof = stop.as_ref().is_some_and(|s| s.error.kind == ErrorKind::Eof);
    // The bitstream ended in the field, or its width is not a readable one.
    let cut = |field| if eof { TailStop::Truncated { field } } else { TailStop::Width { field } };
    tail.stop = match at {
        0 => Some(cut("armor class")),
        1 if inner == Some("max") => Some(cut("max durability")),
        1 => Some(cut("durability")),
        2 if inner == Some("big") => Some(TailStop::Truncated { field: "gold size" }),
        2 => Some(TailStop::Truncated { field: "gold" }),
        3 => Some(TailStop::Truncated { field: "quantity" }),
        4 => Some(cut("sockets")),
        5 if inner == Some("mask") => Some(TailStop::Truncated { field: "set list mask" }),
        _ => None,
    };
    if at > 0 {
        if let Some(ac) = rest.armor_class {
            tail.armor_class = TailField::Value(ac as i64 - i64::from(lay.armor_class.add));
        }
    }
    if at > 1 {
        if let Some(d) = &rest.durability {
            tail.durability = TailField::Value(WireDurability {
                max: d.max as i64 - i64::from(lay.max_durability.add),
                current: d.current.map(|c| c as i64 - i64::from(lay.durability.add)),
            });
        }
    }
    if at > 2 {
        if let Some(g) = &rest.gold {
            tail.gold = TailField::Value(g.amount as u32);
        }
    }
    if at > 3 {
        if let Some(q) = rest.quantity {
            tail.quantity = TailField::Value(q);
        }
    }
    if at > 4 {
        if let Some(s) = rest.sockets {
            tail.sockets = TailField::Value(s as u8);
        }
    }
    if at < 5 || tail.stop.is_some() || !flags.identified() {
        return tail;
    }
    let mask = match &rest.stats {
        Some(l::CompleteRestStats::SetStatLists(s)) => s.mask,
        _ => 0,
    };
    if quality == ItemQuality::Set {
        tail.set_lists = TailField::Value(mask);
    }
    let mask_bits = if quality == ItemQuality::Set { 5 } else { 0 };
    tail.stats_bit = match &stop {
        Some(s) => s.bit_of("stats").map(|b| b + mask_bits),
        // Read to the end: every list was its terminator alone.
        None => {
            let lists = 1 + mask.count_ones() as usize + usize::from(flags.has(ItemFlags::RUNEWORD));
            Some(end - 9 * lists)
        }
    };
    tail.stat_lists = if mask != 0 || (stop.is_some() && !eof) {
        StatLists::Present
    } else if stop.is_some() {
        tail.stop = Some(TailStop::Truncated { field: "stat id" });
        StatLists::NotDecoded
    } else {
        StatLists::Empty
    };
    tail
}

/// [`TailField::NotDecoded`] for a field the item has, [`TailField::Absent`] for one it has not.
fn expected<T>(present: bool) -> TailField<T> {
    if present { TailField::NotDecoded } else { TailField::Absent }
}

/// Least-significant-bit-first writer. Unused bits in the last byte stay zero.
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    pos: usize,
}

impl BitWriter {
    fn put_grid_position(&mut self, mode: u32, body_loc: BodyLoc, x: u8, y: u8, page: u32) {
        self.put(mode, 3)
            .put(u32::from(body_loc.raw()), 4)
            .put(u32::from(x), 4)
            .put(u32::from(y), 4)
            .put(page, 3);
    }

    fn put(&mut self, value: u32, bits: usize) -> &mut Self {
        for i in 0..bits {
            if self.pos % 8 == 0 {
                self.bytes.push(0);
            }
            let bit = ((value >> i) & 1) as u8;
            *self.bytes.last_mut().unwrap() |= bit << (self.pos % 8);
            self.pos += 1;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    //! `Writer` packs bits
    //! least significant first in the field order of the client-form item bitstream and the 0x9C/0x9D packets;
    //! item ids, codes and coordinates are arbitrary test values.
    use super::*;

    type Writer = BitWriter;

    impl BitWriter {
        fn code(&mut self, code: &[u8; 4]) -> &mut Self {
            self.put(u32::from_le_bytes(*code), 32)
        }
        /// Flags, format, mode and position, as both serializers write them.
        fn head(&mut self, flags: u32, mode: u32, place: [u32; 4]) -> &mut Self {
            self.put(flags, 32).put(101, 10).put(mode, 3);
            if mode == 3 || mode == 5 {
                self.put(place[0], 16).put(place[1], 16)
            } else {
                self.put(place[0], 4)
                    .put(place[1], 4)
                    .put(place[2], 4)
                    .put(place[3], 3)
            }
        }
    }

    const BASE: u32 = ItemFlags::JUST_SAVED | ItemFlags::ITEM | ItemFlags::IDENTIFIED;

    fn world(action: u8, component: u8, id: u32, bits: &[u8]) -> Vec<u8> {
        let mut p = vec![ITEM_WORLD, action, (8 + bits.len()) as u8, component];
        p.extend(id.to_le_bytes());
        p.extend(bits);
        p
    }

    fn owned(action: u8, id: u32, owner: (u8, u32), bits: &[u8]) -> Vec<u8> {
        let mut p = vec![ITEM_OWNED, action, (13 + bits.len()) as u8, 0];
        p.extend(id.to_le_bytes());
        p.push(owner.0);
        p.extend(owner.1.to_le_bytes());
        p.extend(bits);
        p
    }

    fn decode(p: &[u8]) -> ItemPacket {
        let (packet, len) = decode_item_packet(p).unwrap().unwrap();
        assert_eq!(len, p.len());
        packet
    }

    #[test]
    fn standalone_compact_encoder_checks_format_code_and_grid_widths() {
        let code = ItemCode(*b"xqz ");
        let ground = CompactItemPlacement::Ground { x: 0, y: u16::MAX };
        let inventory = CompactItemPlacement::Inventory { x: 15, y: 15 };
        for (x, y) in [(0, u16::MAX), (u16::MAX, 0)] {
            let placement = CompactItemPlacement::Ground { x, y };
            let maximums =
                decode_item_bits(&encode_compact_item_bits(code, 0x03ff, placement).unwrap());
            assert_eq!(maximums.format, Some(0x03ff));
            assert_eq!(maximums.location, Some(ItemLocation::Ground { x, y }));
        }

        let maximum_grid = decode_item_bits(&encode_compact_item_bits(code, 0, inventory).unwrap());
        assert_eq!(maximum_grid.format, Some(0));
        assert_eq!(
            maximum_grid.location,
            Some(ItemLocation::Stored {
                body_loc: BodyLoc::None,
                x: 15,
                y: 15,
                page: Some(InvPage::Inventory),
            })
        );
        assert_eq!(
            encode_compact_item_bits(code, 0x0400, ground),
            Err(CompactItemEncodeError::FormatOutOfRange(0x0400))
        );
        for (x, y) in [(16, 0), (0, 16), (u8::MAX, u8::MAX)] {
            assert_eq!(
                encode_compact_item_bits(code, 101, CompactItemPlacement::Inventory { x, y }),
                Err(CompactItemEncodeError::InventoryPositionOutOfRange { x, y })
            );
        }
        for page in [
            CompactCursorPage::None,
            CompactCursorPage::PreviousInventory,
        ] {
            let cursor = CompactItemPlacement::Cursor { x: 15, y: 15, page };
            let maximum = decode_item_bits(&encode_compact_item_bits(code, 101, cursor).unwrap());
            assert_eq!(maximum.mode, Some(ItemMode::OnCursor));
            assert!(matches!(
                maximum.location,
                Some(ItemLocation::Stored { x: 15, y: 15, .. })
            ));
            for (x, y) in [(16, 0), (0, 16), (u8::MAX, u8::MAX)] {
                assert_eq!(
                    encode_compact_item_bits(
                        code,
                        101,
                        CompactItemPlacement::Cursor { x, y, page }
                    ),
                    Err(CompactItemEncodeError::CursorPositionOutOfRange { x, y }),
                );
            }
        }
        for bytes in [*b"    ", *b"xqz\0", [b'x', b'q', b'z', 0xff]] {
            let invalid = ItemCode(bytes);
            assert_eq!(
                encode_compact_item_bits(invalid, 101, inventory),
                Err(CompactItemEncodeError::InvalidCode(invalid))
            );
        }
    }

    #[test]
    fn compact_potion_added_to_ground() {
        let mut w = Writer::default();
        w.head(
            BASE | ItemFlags::COMPACT_SAVE | ItemFlags::NEW_ITEM,
            3,
            [5123, 4987, 0, 0],
        )
        .code(b"hp1 ");
        let p = decode(&world(0, 0, 0x1234_5678, &w.bytes));
        assert_eq!(
            (p.opcode, p.action, p.item_id, p.owner),
            (ITEM_WORLD, ItemAction::AddToGround, 0x1234_5678, None)
        );
        let item = &p.item;
        assert!(item.flags.unwrap().compact() && item.flags.unwrap().has(ItemFlags::NEW_ITEM));
        assert_eq!(item.format, Some(101));
        assert_eq!(item.mode, Some(ItemMode::OnGround));
        assert_eq!(
            item.location,
            Some(ItemLocation::Ground { x: 5123, y: 4987 })
        );
        let Some(ItemBase::Code(code)) = &item.base else {
            panic!("{item:?}")
        };
        assert_eq!(code.as_str(), Some("hp1"));
        assert_eq!(
            (item.complete, item.stop, item.tail_bit),
            (None, Some(ItemStop::Tables), 32 + 10 + 3 + 32 + 32)
        );
    }

    #[test]
    fn complete_weapon_equipped_by_a_player() {
        let mut w = Writer::default();
        w.head(BASE, 1, [4, 0, 0, 0])
            .code(b"lsd ")
            .put(0, 3)
            .put(30, 7)
            .put(4, 4)
            .put(0, 1)
            .put(1, 1)
            .put(17, 11)
            .put(300, 11)
            .put(701, 11);
        w.put(0x2a5, 12); // table-dependent data, not decoded
        let p = decode(&owned(6, 99, (0, 1), &w.bytes));
        assert_eq!(
            (p.action, p.owner),
            (
                ItemAction::Equip,
                Some(ItemOwner {
                    unit_type: 0,
                    unit_id: 1
                })
            )
        );
        assert_eq!(
            p.item.location,
            Some(ItemLocation::Stored {
                body_loc: BodyLoc::RightArm,
                x: 0,
                y: 0,
                page: None
            })
        );
        assert_eq!(p.item.base, Some(ItemBase::Code(ItemCode(*b"lsd "))));
        assert_eq!(
            p.item.complete,
            Some(CompleteHeader {
                sockets_filled: 0,
                item_level: 30,
                quality: ItemQuality::Magic,
                inv_gfx: None,
                auto_affix: Some(17)
            })
        );
        assert_eq!(p.item.stop, Some(ItemStop::Tables));
        assert_eq!(
            p.item.tail_bit,
            32 + 10 + 3 + 15 + 32 + 3 + 7 + 4 + 1 + 1 + 11 + 22
        );
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Magic {
                affixes: Some((300, 701))
            })
        );
        assert_eq!(p.item.bitstream_len, w.bytes.len());
    }

    #[test]
    fn inventory_cursor_and_belt_locations() {
        for (action, mode, place, want_mode, want) in [
            (
                4u8,
                0,
                [0, 3, 2, 1],
                ItemMode::Stored,
                ItemLocation::Stored {
                    body_loc: BodyLoc::None,
                    x: 3,
                    y: 2,
                    page: Some(InvPage::Inventory),
                },
            ),
            (
                4,
                0,
                [0, 5, 7, 5],
                ItemMode::Stored,
                ItemLocation::Stored {
                    body_loc: BodyLoc::None,
                    x: 5,
                    y: 7,
                    page: Some(InvPage::Stash),
                },
            ),
            (
                18,
                4,
                [0, 0, 0, 0],
                ItemMode::OnCursor,
                ItemLocation::Stored {
                    body_loc: BodyLoc::None,
                    x: 0,
                    y: 0,
                    page: None,
                },
            ),
            (
                14,
                2,
                [0, 2, 0, 0],
                ItemMode::InBelt,
                ItemLocation::Stored {
                    body_loc: BodyLoc::None,
                    x: 2,
                    y: 0,
                    page: None,
                },
            ),
        ] {
            let mut w = Writer::default();
            w.head(BASE | ItemFlags::COMPACT_SAVE, mode, place)
                .code(b"mp2 ");
            let p = decode(&world(action, 0, 7, &w.bytes));
            assert_eq!(
                (p.action.raw(), p.item.mode, p.item.location),
                (action, Some(want_mode), Some(want))
            );
        }
    }

    #[test]
    fn ear_carries_class_level_and_name() {
        let mut w = Writer::default();
        w.head(
            BASE | ItemFlags::COMPACT_SAVE | ItemFlags::EAR,
            0,
            [0, 1, 1, 1],
        )
        .put(1, 3)
        .put(42, 7);
        for ch in b"Tester\0" {
            w.put(u32::from(*ch), 7);
        }
        let p = decode(&world(4, 0, 8, &w.bytes));
        assert_eq!(
            p.item.base,
            Some(ItemBase::Ear {
                class: 1,
                level: 42,
                name: b"Tester".to_vec()
            })
        );
        assert_eq!(p.item.stop, Some(ItemStop::Tables));
    }

    #[test]
    fn socket_child_is_owned_by_its_item() {
        let mut w = Writer::default();
        w.head(
            BASE | ItemFlags::COMPACT_SAVE | ItemFlags::DELETED,
            6,
            [0, 0, 0, 0],
        )
        .code(b"r01 ");
        let p = decode(&owned(19, 31, (4, 30), &w.bytes));
        assert_eq!(p.action, ItemAction::ItemInSocket);
        assert_eq!(
            p.owner,
            Some(ItemOwner {
                unit_type: 4,
                unit_id: 30
            })
        );
        assert_eq!(p.item.mode, Some(ItemMode::Socketed));
        assert_eq!(p.item.base, Some(ItemBase::Code(ItemCode(*b"r01 "))));
    }

    #[test]
    fn gamble_preview_stops_after_the_code() {
        let mut w = Writer::default();
        w.head(BASE | ItemFlags::GAMBLE, 0, [0, 0, 0, 3])
            .code(b"rin ");
        let p = decode(&world(11, 0, 40, &w.bytes));
        assert_eq!(p.action, ItemAction::AddToShop);
        assert_eq!(
            (p.item.complete, p.item.stop),
            (None, Some(ItemStop::Gamble))
        );
        assert_eq!(p.item.base, Some(ItemBase::Code(ItemCode(*b"rin "))));
    }

    #[test]
    fn short_bitstreams_keep_only_what_was_sent() {
        // Empty bitstream: the server sends 8 bytes when the serializer wrote nothing.
        let p = decode(&world(21, 0, 5, &[]));
        assert_eq!(p.action, ItemAction::UpdateStats);
        assert_eq!(
            p.item,
            ItemBits {
                stop: Some(ItemStop::Truncated { field: "flags" }),
                ..ItemBits::default()
            }
        );

        // Stored position: body location, x, y, page sit at bits 45..49, 49..53, 53..57, 57..60. The stream is
        // whole bytes, so 7 bytes (56 bits: 53 written + 3 zero padding bits) end inside grid y; no byte length ends
        // inside the store page (8 bytes = 64 bits already hold all of it). Flags, format and mode only, no
        // location (it is published only once complete) and no type.
        let mut w = Writer::default();
        w.put(BASE | ItemFlags::COMPACT_SAVE, 32)
            .put(101, 10)
            .put(0, 3)
            .put(0, 4)
            .put(1, 4);
        assert_eq!(w.bytes.len(), 7);
        let p = decode(&world(4, 0, 6, &w.bytes));
        assert_eq!(
            (p.item.mode, p.item.location, p.item.base),
            (Some(ItemMode::Stored), None, None)
        );
        assert_eq!(p.item.stop, Some(ItemStop::Truncated { field: "grid y" }));
        assert_eq!(p.item.tail_bit, 53, "the decoder stopped where grid y starts");

        // Ends inside the complete header: the code is kept, the header is not guessed.
        let mut w = Writer::default();
        w.head(BASE, 1, [1, 0, 0, 0]).code(b"cap ").put(0, 3);
        let p = decode(&owned(6, 9, (0, 1), &w.bytes));
        assert_eq!(p.item.base, Some(ItemBase::Code(ItemCode(*b"cap "))));
        assert_eq!(p.item.complete, None);
        assert!(matches!(p.item.stop, Some(ItemStop::Truncated { .. })));
    }

    #[test]
    fn unterminated_ear_name_is_not_accepted() {
        let mut w = Writer::default();
        w.head(
            BASE | ItemFlags::COMPACT_SAVE | ItemFlags::EAR,
            0,
            [0, 0, 0, 1],
        )
        .put(0, 3)
        .put(1, 7);
        for _ in 0..16 {
            w.put(u32::from(b'a'), 7);
        }
        let p = decode(&world(4, 0, 6, &w.bytes));
        assert_eq!(
            (p.item.base, p.item.stop),
            (None, Some(ItemStop::EarNameUnterminated))
        );
    }

    /// Compact gold amounts (`ItemBits::compact_gold`, compact layout): 12
    /// bits below 4096, 32 bits from 4096; nothing for an ear or an amount the stream cuts.
    #[test]
    fn compact_gold_amount_follows_the_code() {
        let gold = |big: bool, amount: u32| {
            let mut w = Writer::default();
            w.head(BASE | ItemFlags::COMPACT_SAVE, 3, [10, 20, 0, 0])
                .code(b"gld ")
                .put(u32::from(big), 1)
                .put(amount, if big { 32 } else { 12 });
            w.bytes
        };
        let small = decode(&world(0, 0, 1, &gold(false, 250)));
        assert_eq!((small.item.stop, small.item.compact_gold()), (Some(ItemStop::Tables), Some(250)));
        assert_eq!(decode(&world(0, 0, 2, &gold(false, 4095))).item.compact_gold(), Some(4095));
        assert_eq!(decode(&world(0, 0, 3, &gold(true, 4096))).item.compact_gold(), Some(4096));
        assert_eq!(decode(&world(0, 0, 4, &gold(true, 123_456))).item.compact_gold(), Some(123_456));

        // The 32-bit flag with only 8 amount bits before the packet ends: not decoded.
        let mut cut = Writer::default();
        cut.head(BASE | ItemFlags::COMPACT_SAVE, 3, [10, 20, 0, 0]).code(b"gld ").put(1, 1).put(5, 8);
        assert_eq!(decode(&world(0, 0, 5, &cut.bytes)).item.compact_gold(), None);

        // An ear has no amount.
        let mut ear = Writer::default();
        ear.head(BASE | ItemFlags::COMPACT_SAVE | ItemFlags::EAR, 3, [10, 20, 0, 0]).put(0, 3).put(1, 7).put(u32::from(b'a'), 7).put(0, 7);
        let ear = decode(&world(0, 0, 6, &ear.bytes));
        assert!(matches!(ear.item.base, Some(ItemBase::Ear { .. })));
        assert_eq!(ear.item.compact_gold(), None);
    }

    /// Offline authored controls. Installed misc.txt bks has quest 5, questdiffcheck 1 and compactsave 1.
    /// Installed itemstatcost.txt row 356 has Save Bits 2, Save Add 0, ValShift 0.
    #[test]
    fn compact_quest_difficulty_uses_the_installed_field_and_packet_boundary() {
        let layout = TailField::Value(SaveWidth { bits: 2, add: 0 });
        for difficulty in 0..=3 {
            let mut bits = Writer::default();
            bits.head(BASE | ItemFlags::COMPACT_SAVE, 0, [0, 2, 3, 1])
                .code(b"bks ")
                .put(difficulty, 2);
            for packet in [world(4, 0, 21, &bits.bytes), owned(4, 21, (0, 42), &bits.bytes)] {
                let item = decode(&packet).item;
                assert_eq!(item.compact_quest_difficulty(layout), TailField::Value(i64::from(difficulty)));
                assert_eq!(item.compact_quest_difficulty(TailField::NotDecoded), TailField::NotDecoded);
                assert_eq!(item.compact_quest_difficulty(TailField::Value(SaveWidth { bits: 33, add: 0 })), TailField::NotDecoded);
                assert_eq!(item.compact_quest_difficulty(TailField::Value(SaveWidth { bits: 0, add: 0 })), TailField::NotDecoded);
                assert_eq!(item.compact_quest_difficulty(TailField::Value(SaveWidth { bits: 2, add: 1 })),
                    TailField::Value(i64::from(difficulty) - 1));
                assert_eq!(item.stop, Some(ItemStop::Tables));
                assert_eq!(item.tail, None, "complete-item fields are separate");

                let length = packet.len();
                let mut concatenated = packet;
                concatenated.extend(world(4, 0, 22, &bits.bytes));
                let (decoded, consumed) = decode_item_packet(&concatenated).unwrap().unwrap();
                assert_eq!(consumed, length);
                // A wider authored layout needs more than the packet's final partial byte.
                assert_eq!(decoded.item.compact_quest_difficulty(TailField::Value(SaveWidth { bits: 8, add: 0 })), TailField::NotDecoded);
            }
        }

        let mut nongold = Writer::default();
        nongold.head(BASE | ItemFlags::COMPACT_SAVE, 0, [0, 0, 0, 1]).code(b"hp1 ");
        assert_eq!(decode(&world(4, 0, 23, &nongold.bytes)).item.compact_quest_difficulty(TailField::Absent), TailField::Absent);
        let mut truncated = Writer::default();
        truncated.head(BASE | ItemFlags::COMPACT_SAVE, 0, [0, 0, 0, 1]).code(b"bks ");
        assert_eq!(decode(&world(4, 0, 24, &truncated.bytes[..truncated.bytes.len() - 1])).item.compact_quest_difficulty(layout),
            TailField::NotDecoded);

        let mut ear = Writer::default();
        ear.head(BASE | ItemFlags::COMPACT_SAVE | ItemFlags::EAR, 0, [0, 0, 0, 1]).put(0, 3).put(1, 7).put(0, 7);
        assert_eq!(decode(&world(4, 0, 25, &ear.bytes)).item.compact_quest_difficulty(layout), TailField::NotDecoded);
        let mut gamble = Writer::default();
        gamble.head(BASE | ItemFlags::GAMBLE, 0, [0, 0, 0, 1]).code(b"bks ");
        assert_eq!(decode(&world(4, 0, 26, &gamble.bytes)).item.compact_quest_difficulty(layout), TailField::NotDecoded);
    }

    #[test]
    fn framing_partial_buffers_and_bad_headers() {
        let mut w = Writer::default();
        w.head(BASE | ItemFlags::COMPACT_SAVE, 3, [10, 20, 0, 0])
            .code(b"gld ")
            .put(0, 1)
            .put(250, 12);
        let one = world(0, 0, 1, &w.bytes);
        for cut in 0..one.len() {
            assert_eq!(decode_item_packet(&one[..cut]), Ok(None), "cut {cut}");
        }
        let mut two = one.clone();
        two.extend(owned(9, 2, (6, u32::MAX), &[]));
        let (first, len) = decode_item_packet(&two).unwrap().unwrap();
        assert_eq!((first.item_id, len), (1, one.len()));
        let (second, _) = decode_item_packet(&two[len..]).unwrap().unwrap();
        assert!(second.owner.unwrap().is_none());
        assert_eq!(second.action, ItemAction::SwapBodyItem);

        assert_eq!(
            decode_item_packet(&[0x9e, 0, 8]),
            Err(ItemError::NotItemPacket(0x9e))
        );
        assert_eq!(
            decode_item_packet(&[ITEM_WORLD, 0, 7]),
            Err(ItemError::LengthBelowHeader {
                opcode: ITEM_WORLD,
                length: 7,
                header: 8
            })
        );
        assert_eq!(
            decode_item_packet(&[ITEM_OWNED, 0, 12]),
            Err(ItemError::LengthBelowHeader {
                opcode: ITEM_OWNED,
                length: 12,
                header: 13
            })
        );
        assert_eq!(
            decode_item_packet(&[ITEM_WORLD, 0, 253]),
            Err(ItemError::LengthAboveMax {
                opcode: ITEM_WORLD,
                length: 253
            })
        );
        let unknown = decode(&world(30, 0, 3, &[]));
        assert_eq!(
            (unknown.action, unknown.action.raw()),
            (ItemAction::Other(30), 30)
        );
        assert_eq!(ItemAction::from_raw(23).raw(), 23);
        for raw in 0..16u8 {
            assert_eq!(BodyLoc::from_raw(raw).raw(), raw);
        }
    }

    #[test]
    fn non_ascii_code_bytes_are_kept_raw() {
        assert_eq!(ItemCode([0xff, b'a', b'b', b' ']).as_str(), None);
        assert_eq!(ItemCode(*b"7cr ").as_str(), Some("7cr"));
    }

    /// Header of a complete item up to the automatic affix (no inventory graphic, no auto affix).
    fn complete(w: &mut Writer, flags: u32, code: &[u8; 4], quality: u32, gfx: Option<u32>) {
        w.head(flags, 0, [0, 1, 0, 1])
            .code(code)
            .put(0, 3)
            .put(20, 7)
            .put(quality, 4);
        match gfx {
            Some(g) => w.put(1, 1).put(g, 3),
            None => w.put(0, 1),
        };
        w.put(0, 1);
    }

    #[test]
    fn unique_and_set_rows_follow_identification() {
        // Identified unique ring with graphic 4: row 121, then tables.
        let mut w = Writer::default();
        complete(&mut w, BASE, b"rin ", 7, Some(4));
        w.put(121, 12);
        let after = w.pos;
        w.put(0x3ff, 10); // table-dependent data
        let p = decode(&world(4, 0, 50, &w.bytes));
        assert_eq!(p.item.complete.unwrap().inv_gfx, Some(4));
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Unique(QualityRow::Row(121)))
        );
        assert_eq!(
            (p.item.stop, p.item.tail_bit),
            (Some(ItemStop::Tables), after)
        );
        assert_eq!(
            p.item
                .quality_data
                .as_ref()
                .unwrap()
                .quality_row()
                .unwrap()
                .row(),
            Some(121)
        );
        assert_eq!(
            p.item.stream, w.bytes,
            "the bitstream is kept for a table-aware continuation"
        );

        // Unidentified unique: no id on the wire, the next bits are table data.
        let mut w = Writer::default();
        complete(&mut w, BASE & !ItemFlags::IDENTIFIED, b"rin ", 7, Some(2));
        let after = w.pos;
        w.put(0xfff, 12);
        let p = decode(&world(4, 0, 51, &w.bytes));
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Unique(QualityRow::NotSent))
        );
        assert_eq!(p.item.tail_bit, after);

        // Set with no row (4095) and a set row id.
        for (raw, want) in [(4095, QualityRow::NoRow), (61, QualityRow::Row(61))] {
            let mut w = Writer::default();
            complete(&mut w, BASE, b"amu ", 5, Some(0));
            w.put(raw, 12);
            let p = decode(&world(4, 0, 52, &w.bytes));
            assert_eq!(p.item.quality_data, Some(QualityData::Set(want)));
        }

        // Truncated inside the row id: the header is kept, the row is not guessed.
        // (the last byte holds fewer than the 12 bits the id needs).
        let mut w = Writer::default();
        complete(&mut w, BASE, b"rin ", 7, Some(1));
        let p = decode_item_bits(&w.bytes);
        assert_eq!(
            p.stop,
            Some(ItemStop::Truncated {
                field: "quality row"
            }),
            "{p:?}"
        );
        assert!(p.complete.is_some() && p.quality_data.is_none());
    }

    #[test]
    fn magic_rare_tempered_and_low_quality_fields() {
        let mut w = Writer::default();
        complete(&mut w, BASE, b"lsd ", 4, None);
        w.put(300, 11).put(700, 11);
        let p = decode(&world(4, 0, 60, &w.bytes));
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Magic {
                affixes: Some((300, 700))
            })
        );

        let mut w = Writer::default();
        complete(&mut w, BASE & !ItemFlags::IDENTIFIED, b"lsd ", 4, None);
        let after = w.pos;
        w.put(0x7ff, 11);
        let p = decode(&world(4, 0, 61, &w.bytes));
        assert_eq!(
            (p.item.quality_data, p.item.tail_bit),
            (Some(QualityData::Magic { affixes: None }), after)
        );

        // Unidentified rare: no names, the three slots are always sent.
        let mut w = Writer::default();
        complete(&mut w, BASE & !ItemFlags::IDENTIFIED, b"cap ", 6, None);
        w.put(1, 1)
            .put(12, 11)
            .put(0, 1)
            .put(0, 1)
            .put(1, 1)
            .put(34, 11)
            .put(0, 1)
            .put(0, 1);
        let p = decode(&world(4, 0, 62, &w.bytes));
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Rare {
                names: None,
                affixes: [(Some(12), None), (None, Some(34)), (None, None)]
            })
        );
        assert_eq!(p.item.stop, Some(ItemStop::Tables));

        let mut w = Writer::default();
        complete(&mut w, BASE, b"cap ", 8, None);
        w.put(7, 8).put(9, 8).put(0, 6);
        let p = decode(&world(4, 0, 63, &w.bytes));
        assert_eq!(
            p.item.quality_data,
            Some(QualityData::Rare {
                names: Some((7, 9)),
                affixes: [(None, None); 3]
            })
        );

        let mut w = Writer::default();
        complete(&mut w, BASE, b"cap ", 9, None);
        w.put(3, 8).put(4, 8);
        assert_eq!(
            decode(&world(4, 0, 64, &w.bytes)).item.quality_data,
            Some(QualityData::Tempered {
                names: Some((3, 4))
            })
        );

        for q in [1, 3] {
            let mut w = Writer::default();
            complete(&mut w, BASE, b"cap ", q, None);
            w.put(5, 3);
            assert_eq!(
                decode(&world(4, 0, 65, &w.bytes)).item.quality_data,
                Some(QualityData::FileIndex(5))
            );
        }

        let mut w = Writer::default();
        complete(&mut w, BASE, b"cap ", 12, None);
        let p = decode(&world(4, 0, 66, &w.bytes));
        assert_eq!(
            (p.item.quality_data, p.item.stop),
            (None, Some(ItemStop::UnknownQuality(12)))
        );
    }

    #[test]
    fn normal_quality_needs_the_item_type_then_reads_runeword_and_name() {
        // A normal runeword armor, personalized.
        let mut w = Writer::default();
        complete(
            &mut w,
            BASE | ItemFlags::RUNEWORD | ItemFlags::PERSONALIZED,
            b"xtp ",
            2,
            None,
        );
        let quality_at = w.pos;
        w.put(2718, 16);
        for ch in b"Kit\0" {
            w.put(u32::from(*ch), 7);
        }
        let after = w.pos;
        w.put(0x55, 8);
        let p = decode(&world(4, 0, 70, &w.bytes));
        assert_eq!(
            (p.item.quality_data.clone(), p.item.stop, p.item.tail_bit),
            (None, Some(ItemStop::NeedsItemType), quality_at)
        );
        assert!(p.item.complete.is_some());
        let typed = p.item.continue_typed(NormalTypes::default());
        assert_eq!(
            typed.quality_data,
            Some(QualityData::Normal {
                charm_affix: None,
                monster_file: None,
                scroll_type: None
            })
        );
        assert_eq!(
            (typed.runeword, typed.personal_name.as_deref()),
            (Some(2718), Some(&b"Kit"[..]))
        );
        assert_eq!(
            (typed.stop, typed.tail_bit),
            (Some(ItemStop::Tables), after)
        );

        // Charm (identified, prefix), monster body part and scroll fields, in wire order.
        let mut w = Writer::default();
        complete(&mut w, BASE, b"cm1 ", 2, Some(1));
        w.put(1, 1).put(40, 11);
        let charm = decode_item_bits_typed(
            &w.bytes,
            Some(NormalTypes {
                charm: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            charm.quality_data,
            Some(QualityData::Normal {
                charm_affix: Some(CharmAffix::Prefix(40)),
                monster_file: None,
                scroll_type: None
            })
        );
        let mut w = Writer::default();
        complete(&mut w, BASE, b"eyz ", 2, None);
        w.put(512, 10);
        let part = decode_item_bits_typed(
            &w.bytes,
            Some(NormalTypes {
                monster_body_part: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            part.quality_data,
            Some(QualityData::Normal {
                charm_affix: None,
                monster_file: Some(512),
                scroll_type: None
            })
        );
        let mut w = Writer::default();
        complete(&mut w, BASE, b"tbk ", 2, None);
        w.put(1, 5);
        let book = decode_item_bits_typed(
            &w.bytes,
            Some(NormalTypes {
                scroll_or_book: true,
                ..Default::default()
            }),
        );
        assert_eq!(
            book.quality_data,
            Some(QualityData::Normal {
                charm_affix: None,
                monster_file: None,
                scroll_type: Some(1)
            })
        );

        // An unterminated personal name is not accepted; a cut one is truncated.
        let mut w = Writer::default();
        complete(&mut w, BASE | ItemFlags::PERSONALIZED, b"cap ", 3, None);
        w.put(0, 3);
        for _ in 0..16 {
            w.put(u32::from(b'z'), 7);
        }
        let p = decode(&world(4, 0, 71, &w.bytes));
        assert_eq!(
            (p.item.personal_name.clone(), p.item.stop),
            (None, Some(ItemStop::NameUnterminated))
        );
        let mut cut = w.bytes.clone();
        cut.truncate(cut.len() - 8);
        assert!(matches!(
            decode_item_bits(&cut).stop,
            Some(ItemStop::Truncated {
                field: "personal name"
            })
        ));
    }

    /// The installed itemstatcost.txt widths: `armorclass` 11 / add 10, `maxdurability` 8, `durability` 9,
    /// `item_numsockets` 4.
    fn layout(armor: bool, weapon: bool, stackable: bool) -> TailLayout {
        TailLayout {
            armor,
            weapon,
            gold: false,
            stackable,
            armor_class: SaveWidth { bits: 11, add: 10 },
            max_durability: SaveWidth { bits: 8, add: 0 },
            durability: SaveWidth { bits: 9, add: 0 },
            sockets: SaveWidth { bits: 4, add: 0 },
        }
    }

    #[test]
    fn tail_fields_follow_the_writer_order_and_installed_widths() {
        // Socketed magic cap: defense 13, durability 9 of 12, 2 sockets, an empty stat list.
        let mut w = Writer::default();
        complete(&mut w, BASE | ItemFlags::SOCKETED, b"cap ", 4, None);
        w.put(0, 11).put(0, 11);
        let names_end = w.pos;
        w.put(13 + 10, 11).put(12, 8).put(9, 9).put(2, 4);
        let stats_at = w.pos;
        w.put(511, 9);
        let p = decode(&world(4, 0, 80, &w.bytes));
        assert_eq!(
            (p.item.tail, p.item.stop, p.item.tail_bit),
            (None, Some(ItemStop::Tables), names_end),
            "no layout: no tail"
        );
        let t = p.item.continue_tail(None, layout(true, false, false));
        assert_eq!(
            (t.stop, t.tail_bit),
            (Some(ItemStop::Tables), names_end),
            "stop and tail_bit keep their meaning"
        );
        assert_eq!(
            t.tail,
            Some(ItemTail {
                armor_class: TailField::Value(13),
                durability: TailField::Value(WireDurability {
                    max: 12,
                    current: Some(9)
                }),
                gold: TailField::Absent,
                quantity: TailField::Absent,
                sockets: TailField::Value(2),
                set_lists: TailField::Absent,
                stat_lists: StatLists::Empty,
                stats_bit: Some(stats_at),
                stop: None,
            })
        );

        // Stackable weapon with maximum durability 0 (no current value on the wire) and a stat.
        let mut w = Writer::default();
        complete(&mut w, BASE, b"tkf ", 4, None);
        w.put(5, 11).put(0, 11).put(0, 8).put(120, 9);
        let stats_at = w.pos;
        w.put(17, 9).put(0x7f, 7);
        let t = decode_item_bits_full(&w.bytes, None, Some(layout(false, true, true)))
            .tail
            .unwrap();
        assert_eq!(
            (t.armor_class, t.durability, t.quantity, t.sockets),
            (
                TailField::Absent,
                TailField::Value(WireDurability {
                    max: 0,
                    current: None
                }),
                TailField::Value(120),
                TailField::Absent
            )
        );
        assert_eq!(
            (t.stat_lists, t.stats_bit, t.stop),
            (StatLists::Present, Some(stats_at), None)
        );

        // The bitstream ends inside the current durability: that field and the later ones are not decoded.
        let mut w = Writer::default();
        complete(&mut w, BASE | ItemFlags::SOCKETED, b"cap ", 4, None);
        w.put(0, 22).put(13 + 10, 11).put(12, 8);
        let t = decode_item_bits_full(&w.bytes, None, Some(layout(true, false, false)))
            .tail
            .unwrap();
        assert_eq!(
            (
                t.armor_class,
                t.durability,
                t.sockets,
                t.stat_lists,
                t.stats_bit
            ),
            (
                TailField::Value(13),
                TailField::NotDecoded,
                TailField::NotDecoded,
                StatLists::NotDecoded,
                None
            )
        );
        assert_eq!(
            t.stop,
            Some(TailStop::Truncated {
                field: "durability"
            })
        );
    }

    #[test]
    fn tail_set_mask_runeword_lists_gold_and_limits() {
        // Unidentified socketed set cap: no row, no set mask, no stat lists.
        let mut w = Writer::default();
        complete(
            &mut w,
            (BASE & !ItemFlags::IDENTIFIED) | ItemFlags::SOCKETED,
            b"cap ",
            5,
            None,
        );
        w.put(3 + 10, 11).put(20, 8).put(20, 9).put(1, 4);
        let t = decode_item_bits_full(&w.bytes, None, Some(layout(true, false, false)))
            .tail
            .unwrap();
        assert_eq!(
            (t.sockets, t.set_lists, t.stat_lists, t.stats_bit, t.stop),
            (
                TailField::Value(1),
                TailField::Absent,
                StatLists::NotSent,
                None,
                None
            )
        );

        // Identified set cap with set lists 1 and 2.
        let mut w = Writer::default();
        complete(&mut w, BASE, b"cap ", 5, None);
        w.put(7, 12)
            .put(3 + 10, 11)
            .put(20, 8)
            .put(20, 9)
            .put(0b00011, 5);
        let stats_at = w.pos;
        w.put(511, 9);
        let t = decode_item_bits_full(&w.bytes, None, Some(layout(true, false, false)))
            .tail
            .unwrap();
        assert_eq!(
            (t.set_lists, t.stat_lists, t.stats_bit),
            (TailField::Value(3), StatLists::Present, Some(stats_at))
        );

        // Normal-quality runeword cap: two lists (own, runeword), each ending with 511.
        for (second, lists) in [(511, StatLists::Empty), (17, StatLists::Present)] {
            let mut w = Writer::default();
            complete(
                &mut w,
                BASE | ItemFlags::RUNEWORD | ItemFlags::SOCKETED,
                b"cap ",
                2,
                None,
            );
            w.put(20507, 16)
                .put(3 + 10, 11)
                .put(20, 8)
                .put(20, 9)
                .put(3, 4)
                .put(511, 9)
                .put(second, 9);
            let p = decode(&world(4, 0, 81, &w.bytes));
            assert_eq!(p.item.stop, Some(ItemStop::NeedsItemType));
            let t = p
                .item
                .continue_tail(Some(NormalTypes::default()), layout(true, false, false));
            let tail = t.tail.unwrap();
            assert_eq!(
                (t.runeword, tail.sockets, tail.stat_lists),
                (Some(20507), TailField::Value(3), lists)
            );
        }

        // Gold: the size flag selects 32 bits.
        let mut w = Writer::default();
        complete(&mut w, BASE, b"gld ", 4, None);
        w.put(0, 22).put(1, 1).put(70000, 32);
        let gold = TailLayout {
            gold: true,
            ..layout(false, false, false)
        };
        let t = decode_item_bits_full(&w.bytes, None, Some(gold))
            .tail
            .unwrap();
        assert_eq!(t.gold, TailField::Value(70000));
        // A width above 32 bits stops the tail at that field.
        let wide = TailLayout {
            armor_class: SaveWidth { bits: 33, add: 0 },
            ..layout(true, false, false)
        };
        let t = decode_item_bits_full(&w.bytes, None, Some(wide))
            .tail
            .unwrap();
        assert_eq!(
            (t.armor_class, t.stop),
            (
                TailField::NotDecoded,
                Some(TailStop::Width {
                    field: "armor class"
                })
            )
        );
        // Compact items have no tail.
        let mut w = Writer::default();
        w.head(BASE | ItemFlags::COMPACT_SAVE, 0, [0, 1, 0, 1])
            .code(b"hp1 ");
        let compact = decode_item_bits_full(&w.bytes, None, Some(layout(false, false, false)));
        assert_eq!(compact.tail, None);
    }
}
