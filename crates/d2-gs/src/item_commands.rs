//! 1.14d game-server item commands for inventory mouse interactions (pick up, place,
//! equip, unequip, swap, drop, use), with a confirmation guard so a follow-on request is only sent after
//! the server confirmed the cursor and the item's owner. No network I/O here: root writes the encoded
//! command on its `Session` stream and feeds decoded item packets back.
//!
//! Server behaviour:
//! - Command layouts and accepted sizes: 0x16..0x20 and 0x27; each server handler accepts only its exact size.
//! - Server checks before acting: the item must be the cursor item (item mode on cursor) for
//!   0x17/0x18/0x1A/0x1B/0x1D/0x1E/0x1F, and a stored item in the player's own inventory (stored mode) for
//!   0x19/0x1F/0x20.
//!   - 0x19 with an occupied cursor answers 0x5A event 14 ("can't do that").
//!   - 0x18 page 4 (stash) outside town, and page 2 (trade) without a trade, return 3. A page other than 0
//!     while the player is not busy returns 2.
//!   - Body locations must be 1..10.
//!   - 0x20: the x/y must be within 50 of the player.
//! - Confirmations: the server sets an item command flag on every item it moves, and the per-item client
//!   update turns the flag into the item packet (0x9C / 0x9D, byte 1 = [`ItemAction`]):
//!
//!   | Command | Item flag | Server packet and action |
//!   | --- | --- | --- |
//!   | 0x18 place cursor item | 2 | 0x9C `PutInContainer` 4 |
//!   | 0x19 pick up stored item | 4 | 0x9D `RemoveFromContainer` 5 |
//!   | 0x1A equip cursor item | 8 | 0x9D `Equip` 6 |
//!   | 0x1B equip, other hand item to cursor | 0x10000 | 0x9D `IndirectlySwapBodyItem` 7 |
//!   | 0x1C unequip to cursor | 0x10 | 0x9D `Unequip` 8 |
//!   | 0x1D swap cursor and body item | 0x20 on both | 0x9D `SwapBodyItem` 9 on both |
//!   | 0x1E swap two hands for a two-handed item | 8 / 0x10 / 0x100000 / 0x4000 | 0x9D `Equip` 6, then `Unequip` 8, `ToCursor` 0x12 or `AutoUnequip` 0x11 |
//!   | 0x1F swap cursor and stored item | 0x40000 on both | 0x9C `SwapInContainer` 0x0D on both |
//!   | 0x16 pick up from the ground (to the cursor or into storage) | 0x40 / 0x80 / 0x2000 | 0x9C `GroundToCursor` 1, `PutInContainer` 4, `PutInBelt` 0x0E |
//!
//!   Container-type 0x9C actions go only to the owning client. 0x9D carries the owner unit.
//! - Use replies of the server's 0x20 (use stored item) and 0x27 (use item on item) handling, the item's spell
//!   and the client item updates (0x3E, 0x3F, 0x7C):
//!
//!   | Use | Server reply for the used item | Here |
//!   | --- | --- | --- |
//!   | consumed (potion, scroll, quest item) | 0x9D `RemoveFromContainer` 5 (flag 0x20, stored mode, owner = player), or an authoritative item unit removal | confirmed, cue Use |
//!   | tome (items.txt type `book`) with charges | 0x3E stat 70 `quantity` = charges - 1, then 0x7C; the tome stays | `on_use_done` after the quantity: confirmed, cue Use |
//!   | 0x20 on an item whose spell waits for a target (identify) | 0x3F with the item and its spell icon (the item is targeting); nothing is used | `on_use_cursor`: confirmed, no cue, `targeting()` set |
//!   | 0x7C without a quantity update (e.g. empty tome in 0x27) | item unchanged | `on_use_done`: `Outcome::NotUsed`, no completion cue |
//!   | occupied cursor, trade, failed quest item, empty tome in 0x20 | no terminal reply | timeout |
//!
//!   - 0x3F clear is also sent first by every 0x20 for any item still targeting, so a clear never ends a use.
//!   - 0x27 is answered by the flagged stored removal too. A decoded move onto the cursor takes precedence over
//!     the same flag, which the legacy stored pickup can also carry.
//!   - 0x27 aborts the client (result 3, item status 1) when the target is stored or equipped and the used
//!     item is neither stored nor in the belt; with any cursor item it does nothing. The used item only acts
//!     on the target while it is targeting (otherwise the 0x27 merely starts targeting, 0x3F). A belt scroll
//!     (targeting after a 0x26) is consumed with 0x9C `RemoveFromBelt` (parameter 0x20), then removed.
//!   - No use answers with an unrelated owned packet, so only these replies end a use (no wildcard).
//! - 0x17 drop: the server puts the item on the ground (mode 3); the packet that announces it is unknown, so
//!   ground actions 0, 2 and 3 are accepted.
//! - Framing: 0x3E is variable, its length is byte 1 (the size byte the sender writes: bit buffer + 2); 0x3F is 8
//!   and 0x7C is 6 bytes. `d2gs::decode_world` routes the three as
//!   `WorldEvent::ItemUse` ([`UseReply`]).
//! - Unknown:
//!   - How the server announces an item already on the cursor at join (the decoder's `mode` covers it
//!     when the bitstream carries it).
//!   - The sound files for each cue (audio owner).
//!
//! A refused request (silent server returns 1/2) produces no packet at all; the guard ends it on the
//! timeout and keeps the previous state.

#[cfg(feature = "client")]
use std::collections::HashMap;
#[cfg(feature = "client")]
use std::io::{self, Write};

/// Server unit id of one item. Distinct from the base item code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemGuid(pub u32);

/// Inventory grid cell x / y (u32 on the wire).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub x: u32,
    pub y: u32,
}

impl GridCell {
    /// The 0x18 handler reads signed axes and clamps each to zero before testing the grid.
    #[cfg(feature = "client")]
    fn placement_destination(self) -> Self {
        Self { x: (self.x as i32).max(0) as u32, y: (self.y as i32).max(0) as u32 }
    }
}

/// Storage pages a client may place into with 0x18 (inventory page values). Page 1 (the partner's offer) and
/// the belt (5) are not 0x18 pages, so they are left out.
///
/// Page 2 is our own trade grid. The server accepts it only while trading with a player and answers with 0x9C 4,
/// page field 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoragePage {
    Inventory = 0,
    Trade = 2,
    Cube = 3,
    Stash = 4,
}

/// Body locations 1..10 (the range the server accepts).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BodyLoc {
    Head = 1,
    Neck = 2,
    Torso = 3,
    RightArm = 4,
    LeftArm = 5,
    RightRing = 6,
    LeftRing = 7,
    Belt = 8,
    Feet = 9,
    Gloves = 10,
}

impl BodyLoc {
    pub fn from_raw(v: u32) -> Option<Self> {
        use BodyLoc::*;
        Some(match v {
            1 => Head,
            2 => Neck,
            3 => Torso,
            4 => RightArm,
            5 => LeftArm,
            6 => RightRing,
            7 => LeftRing,
            8 => Belt,
            9 => Feet,
            10 => Gloves,
            _ => return None,
        })
    }
    #[cfg(feature = "client")]
    fn opposite_hand(self) -> Option<Self> {
        match self {
            Self::RightArm => Some(Self::LeftArm),
            Self::LeftArm => Some(Self::RightArm),
            _ => None,
        }
    }
}

/// Item modes, as the item decoder reads them from the item bitstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemMode {
    Stored = 0,
    Equip = 1,
    InBelt = 2,
    OnGround = 3,
    OnCursor = 4,
    Dropping = 5,
    Socketed = 6,
}

/// One client -> server item command (1.14d).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCommand {
    /// 0x16: pick up a ground item (unit type 4 = item); `to_cursor` = the command's cursor flag.
    PickUpFromGround { item: ItemGuid, to_cursor: bool },
    /// 0x17: drop the cursor item.
    DropCursorItem { item: ItemGuid },
    /// 0x18: place the cursor item at a cell of a page.
    PlaceCursorItem { item: ItemGuid, cell: GridCell, page: StoragePage },
    /// 0x19: take a stored item onto the empty cursor.
    PickUpStoredItem { item: ItemGuid },
    /// 0x1A: equip the cursor item at an empty body location.
    EquipCursorItem { item: ItemGuid, loc: BodyLoc },
    /// 0x1B: equip the cursor item; the opposite hand's item goes to the cursor.
    EquipReplacingOppositeHand { item: ItemGuid, loc: BodyLoc },
    /// 0x1C: unequip a body location onto the empty cursor.
    UnequipToCursor { loc: BodyLoc },
    /// 0x1D: swap the cursor item with the item at a body location.
    SwapCursorWithBody { item: ItemGuid, loc: BodyLoc },
    /// 0x1E: equip a two-handed cursor item over two one-handed items (RightArm / LeftArm only).
    SwapCursorWithBothHands { item: ItemGuid, loc: BodyLoc },
    /// 0x1F: swap the cursor item with a stored item, placing the cursor item at `cell`.
    SwapCursorWithStored { cursor: ItemGuid, stored: ItemGuid, cell: GridCell },
    /// 0x20: use a stored item (potion, scroll, book). `x`/`y` = the player's position (within 50).
    UseStoredItem { item: ItemGuid, x: u32, y: u32 },
    /// 0x27: use one item on another (identify scroll or book on an item, and similar).
    UseItemOnItem { target: ItemGuid, used: ItemGuid },
}

/// Exact sizes the server handlers accept.
pub const fn command_size(opcode: u8) -> Option<usize> {
    Some(match opcode {
        0x16 => 13,
        0x17 | 0x19 => 5,
        0x18 | 0x1F => 17,
        0x1A | 0x1B | 0x1D | 0x1E | 0x27 => 9,
        0x1C => 3,
        0x20 => 13,
        _ => return None,
    })
}

#[cfg(any(feature = "client", feature = "server"))]
const UNIT_ITEM: u32 = 4;

impl ItemCommand {
    pub fn opcode(&self) -> u8 {
        match self {
            Self::PickUpFromGround { .. } => 0x16,
            Self::DropCursorItem { .. } => 0x17,
            Self::PlaceCursorItem { .. } => 0x18,
            Self::PickUpStoredItem { .. } => 0x19,
            Self::EquipCursorItem { .. } => 0x1A,
            Self::EquipReplacingOppositeHand { .. } => 0x1B,
            Self::UnequipToCursor { .. } => 0x1C,
            Self::SwapCursorWithBody { .. } => 0x1D,
            Self::SwapCursorWithBothHands { .. } => 0x1E,
            Self::SwapCursorWithStored { .. } => 0x1F,
            Self::UseStoredItem { .. } => 0x20,
            Self::UseItemOnItem { .. } => 0x27,
        }
    }

    /// Wire bytes (little endian, exact handler size).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        let words: &[u32] = match *self {
            Self::UnequipToCursor { loc } => {
                let [lo, hi] = (loc as u16).to_le_bytes();
                return vec![0x1C, lo, hi];
            }
            Self::PickUpFromGround { item, to_cursor } => &[UNIT_ITEM, item.0, to_cursor as u32],
            Self::DropCursorItem { item } | Self::PickUpStoredItem { item } => &[item.0],
            Self::PlaceCursorItem { item, cell, page } => &[item.0, cell.x, cell.y, page as u32],
            Self::EquipCursorItem { item, loc }
            | Self::EquipReplacingOppositeHand { item, loc }
            | Self::SwapCursorWithBody { item, loc }
            | Self::SwapCursorWithBothHands { item, loc } => &[item.0, loc as u32],
            Self::SwapCursorWithStored { cursor, stored, cell } => &[cursor.0, stored.0, cell.x, cell.y],
            Self::UseStoredItem { item, x, y } => &[item.0, x, y],
            Self::UseItemOnItem { target, used } => &[target.0, used.0],
        };
        let mut f = vec![self.opcode()];
        words.iter().for_each(|w| f.extend_from_slice(&w.to_le_bytes()));
        debug_assert_eq!(Some(f.len()), command_size(f[0]));
        f
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Parses one command (fixtures, and the offline host if it ever serves these). `None` for another
    /// opcode, a wrong size, or a field outside what the server accepts.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let op = *b.first()?;
        if command_size(op)? != b.len() {
            return None;
        }
        let u = |i: usize| u32::from_le_bytes(b[1 + 4 * i..5 + 4 * i].try_into().unwrap());
        let g = |i: usize| ItemGuid(u(i));
        let cell = |i: usize| GridCell { x: u(i), y: u(i + 1) };
        Some(match op {
            0x16 if u(0) == UNIT_ITEM => Self::PickUpFromGround { item: g(1), to_cursor: u(2) != 0 },
            0x17 => Self::DropCursorItem { item: g(0) },
            0x18 => {
                let page = match u(3) {
                    0 => StoragePage::Inventory,
                    2 => StoragePage::Trade,
                    3 => StoragePage::Cube,
                    4 => StoragePage::Stash,
                    _ => return None,
                };
                Self::PlaceCursorItem { item: g(0), cell: cell(1), page }
            }
            0x19 => Self::PickUpStoredItem { item: g(0) },
            0x1A => Self::EquipCursorItem { item: g(0), loc: BodyLoc::from_raw(u(1))? },
            0x1B => Self::EquipReplacingOppositeHand { item: g(0), loc: BodyLoc::from_raw(u(1))? },
            0x1C => Self::UnequipToCursor { loc: BodyLoc::from_raw(u16::from_le_bytes([b[1], b[2]]).into())? },
            0x1D => Self::SwapCursorWithBody { item: g(0), loc: BodyLoc::from_raw(u(1))? },
            0x1E => Self::SwapCursorWithBothHands { item: g(0), loc: BodyLoc::from_raw(u(1))? },
            0x1F => Self::SwapCursorWithStored { cursor: g(0), stored: g(1), cell: cell(2) },
            0x20 => Self::UseStoredItem { item: g(0), x: u(1), y: u(2) },
            0x27 => Self::UseItemOnItem { target: g(0), used: g(1) },
            _ => return None,
        })
    }
}

/// Item action (0x9C / 0x9D byte 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    UpdateStats,
    WeaponSwitch,
    Other(u8),
}

impl ItemAction {
    pub fn from_raw(v: u8) -> Self {
        use ItemAction::*;
        match v {
            0x00 => AddToGround,
            0x01 => GroundToCursor,
            0x02 => DropToGround,
            0x03 => OnGround,
            0x04 => PutInContainer,
            0x05 => RemoveFromContainer,
            0x06 => Equip,
            0x07 => IndirectlySwapBodyItem,
            0x08 => Unequip,
            0x09 => SwapBodyItem,
            0x0A => AddQuantity,
            0x0B => AddToShop,
            0x0C => RemoveFromShop,
            0x0D => SwapInContainer,
            0x0E => PutInBelt,
            0x0F => RemoveFromBelt,
            0x10 => SwapInBelt,
            0x11 => AutoUnequip,
            0x12 => ToCursor,
            0x13 => ItemInSocket,
            0x15 => UpdateStats,
            0x17 => WeaponSwitch,
            v => Other(v),
        }
    }
    #[cfg(feature = "client")]
    fn is_ground(self) -> bool {
        matches!(self, Self::AddToGround | Self::DropToGround | Self::OnGround)
    }
}

/// Fixed header of a server item packet (0x9C / 0x9D). The bitstream after
/// it belongs to the item packet decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemPacketHeader {
    /// 0x9C (item in the world / own containers) or 0x9D (item with an owner unit).
    pub opcode: u8,
    pub action: ItemAction,
    /// Whole packet length (byte 2: bitstream + 8 for 0x9C, + 13 for 0x9D).
    pub length: u8,
    pub component: u8,
    pub item: ItemGuid,
    /// 0x9D owner (unit type, unit id).
    pub owner: Option<(u8, u32)>,
}

impl ItemPacketHeader {
    #[cfg(feature = "client")]
    pub fn parse(b: &[u8]) -> Option<Self> {
        let opcode = *b.first()?;
        let fixed = match opcode {
            0x9C => 8,
            0x9D => 13,
            _ => return None,
        };
        if b.len() < fixed || (b[2] as usize) < fixed {
            return None;
        }
        let owner = (opcode == 0x9D).then(|| (b[8], u32::from_le_bytes(b[9..13].try_into().unwrap())));
        Some(Self {
            opcode,
            action: ItemAction::from_raw(b[1]),
            length: b[2],
            component: b[3],
            item: ItemGuid(u32::from_le_bytes(b[4..8].try_into().unwrap())),
            owner,
        })
    }
}

/// One decoded item packet as the guard consumes it. Location fields are present only when decoded.
/// A cursor placement reply needs the stored mode, page and cell of its destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemEvent {
    pub header: ItemPacketHeader,
    pub flags: Option<d2_items::items::ItemFlags>,
    pub mode: Option<ItemMode>,
    pub body_loc: Option<BodyLoc>,
    pub page: Option<u8>,
    pub cell: Option<GridCell>,
}

impl ItemEvent {
    /// What this packet confirms about consumption or movement to the cursor, before checking ownership.
    pub fn use_removal(&self) -> UseRemoval {
        use d2_items::items::ItemFlags;

        if self.cell.is_none() {
            return UseRemoval::Unresolved;
        }
        if self.mode == Some(ItemMode::OnCursor) {
            return UseRemoval::MovedToCursor;
        }
        let source_mode = match (self.header.opcode, self.header.action) {
            (0x9D, A::RemoveFromContainer) => ItemMode::Stored,
            (0x9C, A::RemoveFromBelt) => ItemMode::InBelt,
            _ => return UseRemoval::Unresolved,
        };
        if self.mode == Some(source_mode) && self.flags.is_some_and(|flags| flags.has(ItemFlags::REMOVED_FROM_CONTAINER)) {
            UseRemoval::Consumed
        } else {
            UseRemoval::Unresolved
        }
    }

    /// Adapter from the item packet decoder (`d2_items::items`, same enumerations).
    #[cfg(feature = "client")]
    pub fn from_packet(p: &d2_items::items::ItemPacket) -> Self {
        use d2_items::items::{InvPage, ItemLocation, ItemMode as M};
        let mode = p.item.mode.and_then(|m| {
            Some(match m {
                M::Stored => ItemMode::Stored,
                M::Equip => ItemMode::Equip,
                M::InBelt => ItemMode::InBelt,
                M::OnGround => ItemMode::OnGround,
                M::OnCursor => ItemMode::OnCursor,
                M::Dropping => ItemMode::Dropping,
                M::Socketed => ItemMode::Socketed,
                M::Other7 => return None,
            })
        });
        let (body_loc, page, cell) = match p.item.location {
            Some(ItemLocation::Stored { body_loc, page, x, y }) => (
                BodyLoc::from_raw(body_loc.raw().into()),
                page.map(|page| match page {
                    InvPage::Inventory => 0,
                    InvPage::TradeOffer => 1,
                    InvPage::Trade => 2,
                    InvPage::Cube => 3,
                    InvPage::Stash => 4,
                    InvPage::Belt => 5,
                    InvPage::Other(v) => v,
                }),
                Some(GridCell { x: x.into(), y: y.into() }),
            ),
            _ => (None, None, None),
        };
        let owner = p.owner.filter(|o| !o.is_none()).map(|o| (o.unit_type, o.unit_id));
        Self {
            header: ItemPacketHeader {
                opcode: p.opcode,
                action: ItemAction::from_raw(p.action.raw()),
                length: p.length,
                component: p.component,
                item: ItemGuid(p.item_id),
                owner: if p.opcode == 0x9D { owner } else { None },
            },
            flags: p.item.flags,
            mode,
            body_loc,
            page,
            cell,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UseRemoval {
    Consumed,
    MovedToCursor,
    Unresolved,
}

/// 0x5A event type 14 ("can't do that").
pub const EVENT_CANT_DO_THAT: u8 = 14;

/// Where an owned item is, as far as the server confirmed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Stored { page: Option<u8> },
    Equipped { loc: Option<BodyLoc> },
    Belt,
    Cursor,
    /// Left the player's containers (dropped, consumed, socketed, sold). Not owned any more.
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Empty,
    Holding(ItemGuid),
    /// Not known until an owned item packet says what is on it.
    Unknown,
}

/// Why a request was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A previous request has no confirmation yet (no blind two-step).
    AwaitingConfirmation,
    NoPlayer,
    CursorUnknown,
    CursorOccupied,
    /// The command names a cursor item other than the one the server confirmed.
    NotOnCursor,
    /// The item is not a confirmed stored item of this player.
    NotStored,
    /// No confirmed item at that body location.
    NothingEquipped,
    /// The page is not open (the server accepts a page other than 0 only while busy with it), or the
    /// stash is used outside town (the server answers that with error 3).
    PageNotOpen,
    /// 0x1E needs RightArm or LeftArm.
    NotAHand,
    /// The item is already ours (pick up from the ground).
    AlreadyOwned,
    /// 0x27: the used item is not the confirmed targeting item (server 0x3F), or target and used item are
    /// the same.
    NotTargeting,
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Confirmed,
    /// 0x5A event 14 ("can't do that").
    Refused,
    /// A terminal reply without consumption, or a confirmed move of the item onto the cursor.
    NotUsed,
    /// The server assigned the item to another unit or removed it before a requested pickup.
    OwnershipLost,
    /// No reply within the timeout (silent server refusal); the previous state is kept.
    TimedOut,
}

/// Cue for the audio owner, raised on the server's answer only (never on the request).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoundCue {
    PickUp,
    Place,
    Equip,
    Drop,
    Use,
    CantDoThat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub command: ItemCommand,
    pub outcome: Outcome,
    pub cue: Option<SoundCue>,
}

#[cfg(feature = "client")]
#[derive(Clone, Debug)]
struct BodySwap {
    displaced: ItemGuid,
    equipped: bool,
    on_cursor: bool,
}

#[cfg(feature = "client")]
#[derive(Clone, Debug)]
struct Pending {
    command: ItemCommand,
    /// Item packets still needed: (item, accepted actions).
    needed: Vec<(ItemGuid, &'static [ItemAction])>,
    body_swap: Option<BodySwap>,
    /// The used item of 0x20 / 0x27.
    used: Option<ItemGuid>,
    /// A matching base quantity update arrived for this use before its terminal 0x7C.
    saw_use_quantity: bool,
    /// Ground pickup: the server removed the requested item unit (0x0A type 4) while this request waited.
    /// The server's pickup deletes the ground unit both before a placement and before a refusal re-sends it.
    ground_removed: bool,
    /// Automatic ground pickup: an owned stack or book quantity (0x3E stat 70) changed while it waited
    /// (the server merges the item into an owned stack or tome instead of placing it).
    saw_merge_quantity: bool,
    /// Gold pile pickup confirmed by a player gold update (0x19 / 0x1D..0x1F stat 14).
    saw_gold_update: bool,
    /// 0x1B: the confirmed opposite hand item the server moves onto the cursor.
    opposite: Option<ItemGuid>,
    deadline_ms: u64,
}

/// itemstatcost.txt row 70 `quantity`.
pub const STAT_QUANTITY: u16 = 70;
/// 0x3F cursor byte for "clear the targeting cursor" (the sender writes -1).
pub const CURSOR_CLEAR: u8 = 0xFF;
/// Server opcodes of the use replies.
pub const SRV_ITEM_STAT: u8 = 0x3E;
pub const SRV_USE_CURSOR: u8 = 0x3F;
pub const SRV_USE_DONE: u8 = 0x7C;

/// 0x3E item stat update: a bit buffer after the opcode and size byte,
/// LSB first: GUID (flag bit; set: second flag bit, set 32 bits else 16; clear: 8 bits), one bit, stat
/// (9 bits), value (same scheme as the GUID), layer (flag bit; set 16 bits, clear 8 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemStat {
    pub item: ItemGuid,
    pub stat: u16,
    pub value: u32,
    pub layer: u16,
}

/// Parses a 0x3E packet from its opcode on, using only the range its size byte gives. Framing in the stream
/// belongs to the world decoder (see the module doc on the wire length).
#[cfg(feature = "client")]
pub fn parse_item_stat(data: &[u8]) -> Option<ItemStat> {
    if data.first() != Some(&SRV_ITEM_STAT) {
        return None;
    }
    let size = usize::from(*data.get(1)?);
    let bits = data.get(2..size)?;
    fn read(bits: &[u8], pos: &mut usize, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for i in 0..n {
            let bit = (bits.get((*pos + i) / 8)? >> ((*pos + i) % 8)) & 1;
            v |= u32::from(bit) << i;
        }
        *pos += n;
        Some(v)
    }
    fn varint(bits: &[u8], pos: &mut usize) -> Option<u32> {
        if read(bits, pos, 1)? == 1 {
            let n = if read(bits, pos, 1)? == 1 { 32 } else { 16 };
            read(bits, pos, n)
        } else {
            read(bits, pos, 8)
        }
    }
    let mut pos = 0usize;
    let item = varint(bits, &mut pos)?;
    read(bits, &mut pos, 1)?;
    let stat = read(bits, &mut pos, 9)? as u16;
    let value = varint(bits, &mut pos)?;
    let n = if read(bits, &mut pos, 1)? == 1 { 16 } else { 8 };
    let layer = read(bits, &mut pos, n)? as u16;
    Some(ItemStat { item: ItemGuid(item), stat, value, layer })
}

/// The use reply opcodes 0x3E, 0x3F and 0x7C.
pub const fn is_use_reply_opcode(opcode: u8) -> bool {
    matches!(opcode, SRV_ITEM_STAT | SRV_USE_CURSOR | SRV_USE_DONE)
}

/// Bytes of a use reply at the start of `data` once its header has arrived (see the module doc on framing):
/// 0x3E its size byte, 0x3F 8, 0x7C 6. `None`: not a use reply, or the 0x3E size byte has not arrived.
pub fn use_reply_len(data: &[u8]) -> Option<usize> {
    match *data.first()? {
        SRV_ITEM_STAT => data.get(1).map(|&n| usize::from(n)),
        SRV_USE_CURSOR => Some(8),
        SRV_USE_DONE => Some(6),
        _ => None,
    }
}

/// A decoded use reply (`WorldEvent::ItemUse`). Feed it to [`ItemInteraction::on_use_reply`] and
/// `BeltGuard::on_use_reply`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseReply {
    /// 0x3E item stat update.
    Stat(ItemStat),
    /// 0x3F targeting cursor: `cursor` is the spell icon, [`CURSOR_CLEAR`] clears.
    Cursor { item: ItemGuid, cursor: u8 },
    /// 0x7C for an item unit.
    Done(ItemGuid),
}

impl UseReply {
    /// Parses one whole framed packet (`use_reply_len` bytes). `None` for a payload that does not parse or a 0x7C of
    /// another unit type; the frame is consumed either way.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        match *packet.first()? {
            SRV_ITEM_STAT => parse_item_stat(packet).map(Self::Stat),
            SRV_USE_CURSOR => parse_use_cursor(packet).map(|(item, cursor)| Self::Cursor { item, cursor }),
            SRV_USE_DONE => parse_use_done(packet).map(Self::Done),
            _ => None,
        }
    }
}

/// 0x3F (8 bytes): cursor icon (0xFF clears), item GUID, skill.
#[cfg(feature = "client")]
pub fn parse_use_cursor(data: &[u8]) -> Option<(ItemGuid, u8)> {
    match data {
        [SRV_USE_CURSOR, cursor, a, b, c, d, _, _, ..] => Some((ItemGuid(u32::from_le_bytes([*a, *b, *c, *d])), *cursor)),
        _ => None,
    }
}

/// 0x7C (6 bytes): unit type, unit GUID. Only item units (type 4) are returned.
#[cfg(feature = "client")]
pub fn parse_use_done(data: &[u8]) -> Option<ItemGuid> {
    match data {
        [SRV_USE_DONE, 4, a, b, c, d, ..] => Some(ItemGuid(u32::from_le_bytes([*a, *b, *c, *d]))),
        _ => None,
    }
}

/// Default wait for a server answer. Ground pick up includes the walk to the item, so it waits longer
/// unless the caller already walked into range (`request_with_timeout`).
pub const CONFIRM_TIMEOUT_MS: u64 = 2_000;
pub const GROUND_PICKUP_TIMEOUT_MS: u64 = 10_000;
/// After 0x0A removes a pending ground item with no paired placement/merge/gold/refusal packet (e.g. another player
/// picked it up), bound the remaining wait to this grace window instead of locking the inventory for 10 seconds.
pub const GROUND_REMOVED_GRACE_MS: u64 = 500;

/// Client-side cursor and ownership guard. One per game session.
#[cfg(feature = "client")]
#[derive(Clone, Debug)]
pub struct ItemInteraction {
    player: Option<u32>,
    cursor: Cursor,
    owned: HashMap<ItemGuid, Placement>,
    equipped: HashMap<BodyLoc, ItemGuid>,
    open_page: Option<StoragePage>,
    in_town: bool,
    pending: Option<Pending>,
    /// The item the server put into targeting mode (0x3F with an icon); 0x27 needs it as the used item.
    targeting: Option<ItemGuid>,
    /// The 0x3F SpellIcon cursor byte sent alongside `targeting` (e.g. 0 for Identify).
    targeting_cursor: Option<u8>,
}

#[cfg(feature = "client")]
impl Default for ItemInteraction {
    fn default() -> Self {
        Self::new()
    }
}

use ItemAction as A;

#[cfg(feature = "client")]
impl ItemInteraction {
    pub fn new() -> Self {
        Self { player: None, cursor: Cursor::Empty, owned: HashMap::new(), equipped: HashMap::new(), open_page: None, in_town: false, pending: None, targeting: None, targeting_cursor: None }
    }
    /// From `WorldEvent::PlayerAssigned`.
    pub fn set_player(&mut self, unit_id: u32) {
        if self.player.is_some_and(|prior| prior != unit_id) {
            *self = Self::new();
        }
        self.player = Some(unit_id);
    }
    /// The open storage page (cube, stash or trade window, which makes the player busy on the server); `None`
    /// when only the inventory is open. `Some(StoragePage::Trade)` while the trade screen shows both grids.
    pub fn set_open_page(&mut self, page: Option<StoragePage>) {
        self.open_page = page;
    }
    pub fn set_in_town(&mut self, in_town: bool) {
        self.in_town = in_town;
    }
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }
    pub fn placement(&self, item: ItemGuid) -> Option<Placement> {
        self.owned.get(&item).copied()
    }
    pub fn equipped(&self, loc: BodyLoc) -> Option<ItemGuid> {
        self.equipped.get(&loc).copied()
    }
    pub fn pending(&self) -> Option<ItemCommand> {
        self.pending.as_ref().map(|p| p.command)
    }
    /// The confirmed targeting item (server 0x3F with a spell icon), cleared by 0x3F clear, by any 0x20 and
    /// by the end of a 0x27.
    pub fn targeting(&self) -> Option<ItemGuid> {
        self.targeting
    }
    /// The 0x3F cursor icon byte of the active targeting item, if any.
    pub fn targeting_cursor(&self) -> Option<u8> {
        self.targeting.and(self.targeting_cursor)
    }
    /// Cancels local item targeting mode (e.g. Right-Click or Esc on an active Identify cursor).
    pub fn clear_targeting(&mut self) {
        self.targeting = None;
        self.targeting_cursor = None;
    }

    /// Clears the local player's confirmed cursor item on `S2C 0x42 ClearCursor`
    /// (e.g. after `C2S 0x61 0` equips the cursor item onto a hireling, or `0x29` inserts a scroll into a tome).
    pub fn on_clear_cursor(&mut self) {
        if let Cursor::Holding(item) = self.cursor {
            self.forget(item);
        } else {
            self.cursor = Cursor::Empty;
        }
    }

    fn in_belt(&self, item: ItemGuid) -> bool {
        self.owned.get(&item) == Some(&Placement::Belt)
    }
    fn stored(&self, item: ItemGuid) -> bool {
        // Never the partner's offer (page 1, refused by the server); our own trade grid only while trading.
        match self.owned.get(&item) {
            Some(Placement::Stored { page: Some(1) }) => false,
            Some(Placement::Stored { page: Some(2) }) => self.open_page == Some(StoragePage::Trade),
            Some(Placement::Stored { .. }) => true,
            _ => false,
        }
    }
    fn on_cursor(&self, item: ItemGuid) -> Result<(), Refusal> {
        match self.cursor {
            Cursor::Holding(c) if c == item => Ok(()),
            Cursor::Unknown => Err(Refusal::CursorUnknown),
            _ => Err(Refusal::NotOnCursor),
        }
    }
    fn cursor_empty(&self) -> Result<(), Refusal> {
        match self.cursor {
            Cursor::Empty => Ok(()),
            Cursor::Unknown => Err(Refusal::CursorUnknown),
            Cursor::Holding(_) => Err(Refusal::CursorOccupied),
        }
    }

    /// Checks `command` against the confirmed state. On `Ok` the caller must send exactly the returned
    /// command now (`ItemCommand::write` on the session stream); the guard then waits for its answer.
    pub fn request(&mut self, command: ItemCommand, now_ms: u64) -> Result<ItemCommand, Refusal> {
        self.request_with_timeout(command, now_ms, None)
    }

    /// Like [`Self::request`], with an optional override for the confirmation timeout (e.g. `Some(CONFIRM_TIMEOUT_MS)`
    /// for an in-range ground pickup after the client's approach already finished the walk).
    pub fn request_with_timeout(&mut self, command: ItemCommand, now_ms: u64, timeout_ms: Option<u64>) -> Result<ItemCommand, Refusal> {
        if self.pending.is_some() {
            return Err(Refusal::AwaitingConfirmation);
        }
        if self.player.is_none() {
            return Err(Refusal::NoPlayer);
        }
        // Server: the cursor pickup only sets the cursor (cmd flag 0x40, 0x9C GroundToCursor). The automatic
        // pickup equips into a free body location (0x9D Equip), belts (PutInBelt) or places in the bag
        // (PutInContainer); it never answers with the cursor.
        const TO_CURSOR: &[ItemAction] = &[A::GroundToCursor];
        const AUTO_PLACE: &[ItemAction] = &[A::PutInContainer, A::PutInBelt, A::Equip];
        const GROUND: &[ItemAction] = &[A::AddToGround, A::DropToGround, A::OnGround];
        let mut timeout = CONFIRM_TIMEOUT_MS;
        let mut body_swap = None;
        let mut opposite = None;
        fn need(item: ItemGuid, acts: &'static [ItemAction]) -> (ItemGuid, &'static [ItemAction]) {
            (item, acts)
        }
        let needed: Vec<(ItemGuid, &'static [ItemAction])> = match command {
            ItemCommand::PickUpFromGround { item, to_cursor } => {
                if self.owned.contains_key(&item) {
                    return Err(Refusal::AlreadyOwned);
                }
                if to_cursor {
                    self.cursor_empty()?;
                }
                timeout = GROUND_PICKUP_TIMEOUT_MS;
                vec![need(item, if to_cursor { TO_CURSOR } else { AUTO_PLACE })]
            }
            ItemCommand::DropCursorItem { item } => {
                self.on_cursor(item)?;
                vec![need(item, GROUND)]
            }
            ItemCommand::PlaceCursorItem { item, page, .. } => {
                self.on_cursor(item)?;
                let open = match page {
                    StoragePage::Inventory => true,
                    StoragePage::Stash => self.in_town && self.open_page == Some(page),
                    StoragePage::Cube | StoragePage::Trade => self.open_page == Some(page),
                };
                if !open {
                    return Err(Refusal::PageNotOpen);
                }
                vec![need(item, &[A::PutInContainer])]
            }
            ItemCommand::PickUpStoredItem { item } => {
                self.cursor_empty()?;
                if !self.stored(item) {
                    return Err(Refusal::NotStored);
                }
                vec![need(item, &[A::RemoveFromContainer])]
            }
            ItemCommand::EquipCursorItem { item, .. } => {
                self.on_cursor(item)?;
                vec![need(item, &[A::Equip])]
            }
            // 0x1B on the server: the opposite hand item must exist; it goes onto the cursor
            // without a packet of its own, and the one 0x9D IndirectlySwapBodyItem (cmd flag 0x10000) names the
            // equipped cursor item.
            ItemCommand::EquipReplacingOppositeHand { item, loc } => {
                self.on_cursor(item)?;
                let other = loc.opposite_hand().ok_or(Refusal::NotAHand)?;
                let displaced = self.equipped(other).ok_or(Refusal::NothingEquipped)?;
                opposite = Some(displaced);
                vec![need(item, &[A::IndirectlySwapBodyItem])]
            }
            ItemCommand::UnequipToCursor { loc } => {
                self.cursor_empty()?;
                let item = self.equipped(loc).ok_or(Refusal::NothingEquipped)?;
                vec![need(item, &[A::Unequip])]
            }
            ItemCommand::SwapCursorWithBody { item, loc } => {
                self.on_cursor(item)?;
                let displaced = self.equipped(loc).ok_or(Refusal::NothingEquipped)?;
                body_swap = Some(BodySwap { displaced, equipped: false, on_cursor: false });
                Vec::new()
            }
            ItemCommand::SwapCursorWithBothHands { item, loc } => {
                self.on_cursor(item)?;
                if loc.opposite_hand().is_none() {
                    return Err(Refusal::NotAHand);
                }
                vec![need(item, &[A::Equip])]
            }
            ItemCommand::SwapCursorWithStored { cursor, stored, .. } => {
                self.on_cursor(cursor)?;
                if !self.stored(stored) {
                    return Err(Refusal::NotStored);
                }
                vec![need(cursor, &[A::SwapInContainer]), need(stored, &[A::SwapInContainer])]
            }
            // The server does nothing with a cursor item (handler result 0), so the cursor must be known empty.
            // Consumed: 0x9D 5. Tome, targeting and failure replies come through `on_item_stat`,
            // `on_use_cursor`, `on_use_done`; the unit removal through `on_unit_removed`.
            ItemCommand::UseStoredItem { item, .. } => {
                self.cursor_empty()?;
                if !self.stored(item) {
                    return Err(Refusal::NotStored);
                }
                vec![need(item, &[A::RemoveFromContainer])]
            }
            // 0x27 aborts the client for a used item that is neither stored nor in the belt (target stored or
            // equipped); the used item acts only while targeting, and target == used does nothing. A stored used
            // item is consumed with 0x9D 5 (a tome: 0x3E), a belt one with 0x9C `RemoveFromBelt`.
            ItemCommand::UseItemOnItem { target, used } => {
                self.cursor_empty()?;
                let target_ok = self.stored(target) || matches!(self.owned.get(&target), Some(Placement::Equipped { .. }));
                if !target_ok || !(self.stored(used) || self.in_belt(used)) {
                    return Err(Refusal::NotStored);
                }
                if target == used || self.targeting != Some(used) {
                    return Err(Refusal::NotTargeting);
                }
                let acts: &'static [ItemAction] = if self.in_belt(used) { &[A::RemoveFromBelt] } else { &[A::RemoveFromContainer] };
                vec![need(used, acts)]
            }
        };
        let used = match command {
            ItemCommand::UseStoredItem { item, .. } => {
                self.targeting = None; // the server clears every targeting item first
                self.targeting_cursor = None;
                Some(item)
            }
            ItemCommand::UseItemOnItem { used, .. } => Some(used),
            _ => None,
        };
        self.pending = Some(Pending {
            command,
            needed,
            body_swap,
            used,
            saw_use_quantity: false,
            ground_removed: false,
            saw_merge_quantity: false,
            saw_gold_update: false,
            opposite,
            deadline_ms: now_ms.saturating_add(timeout_ms.unwrap_or(timeout)),
        });
        Ok(command)
    }

    /// Feed every decoded 0x9C / 0x9D packet. Returns the completion when it ends the pending request.
    pub fn on_item_event(&mut self, event: &ItemEvent) -> Option<Completion> {
        let h = &event.header;
        let ours = match h.opcode {
            0x9D => h.owner.is_some_and(|(t, id)| t == 0 && Some(id) == self.player),
            // Container actions are sent only to the owner ; ground actions go to all.
            _ => !h.action.is_ground() && !matches!(h.action, A::AddToShop | A::RemoveFromShop),
        };
        let removal = event.use_removal();
        let removal_action = matches!(h.action, A::RemoveFromBelt | A::RemoveFromContainer);
        if !ours && removal_action && (removal == UseRemoval::Consumed || event.cell.is_none()) {
            return None;
        }
        let from_belt = h.action == A::RemoveFromBelt && self.in_belt(h.item);
        let from_bag = h.action == A::RemoveFromContainer && self.placement(h.item) == Some(Placement::Stored { page: Some(0) });
        if ours && removal == UseRemoval::MovedToCursor && self.pending_use_of(h.item) {
            self.set(h.item, Placement::Cursor);
            return self.finish(Outcome::NotUsed, None);
        }
        if ours && self.pending.as_ref().is_some_and(|pending| {
            pending.used == Some(h.item) && pending.needed.iter().any(|(item, actions)| {
                *item == h.item && actions.contains(&h.action)
            })
        }) {
            return match removal {
                UseRemoval::Consumed => {
                    self.forget(h.item);
                    self.finish(Outcome::Confirmed, Some(SoundCue::Use))
                }
                UseRemoval::MovedToCursor => {
                    self.set(h.item, Placement::Cursor);
                    self.finish(Outcome::NotUsed, None)
                }
                UseRemoval::Unresolved => None,
            };
        }
        let was_ours = self.owned.contains_key(&h.item);
        let picking_up = self.pending() == Some(ItemCommand::PickUpStoredItem { item: h.item });
        if ours {
            if removal == UseRemoval::Consumed {
                if from_belt || from_bag || matches!(self.placement(h.item), Some(Placement::Stored { .. }))
                    && h.action == A::RemoveFromContainer
                {
                    self.forget(h.item);
                    if picking_up {
                        return self.finish(Outcome::OwnershipLost, None);
                    }
                }
                return None;
            } else if removal == UseRemoval::Unresolved && (from_belt || from_bag) && !picking_up
                && (event.cell.is_none() || event.mode.is_none())
            {
                return None;
            } else {
                self.apply(event);
            }
        } else if was_ours && (h.action.is_ground() || h.opcode == 0x9D) {
            self.forget(h.item); // dropped, or now owned by another unit
        }
        // 0x3E / 0x3F / 0x7C do not name the owner. Once an explicit owner change ends this use,
        // a late reply for the same GUID cannot complete it.
        if !ours && h.opcode == 0x9D && h.owner.is_some() && self.pending_use_of(h.item) {
            return self.finish(Outcome::OwnershipLost, None);
        }
        let p = self.pending.as_mut()?;
        if let ItemCommand::PickUpFromGround { item, to_cursor } = p.command
            && h.item == item
        {
            // A refusal (the item cannot be picked up, or no free cell) deletes the ground unit and re-sends it on
            // the ground, then attaches the player's own sound. Only that ordered pair ends
            // the request; a ground packet without the preceding removal is an ordinary refresh of the item.
            if !ours && h.action.is_ground() {
                if p.ground_removed {
                    return self.finish(Outcome::Refused, None);
                }
                return None;
            }
            // The requested destination must match the actual one the reply decodes.
            let destination_ok = match (to_cursor, h.action) {
                (true, A::GroundToCursor) => matches!(event.mode, None | Some(ItemMode::OnCursor)),
                (false, A::PutInContainer) => matches!(event.mode, None | Some(ItemMode::Stored)) && matches!(event.page, None | Some(0)),
                (false, A::PutInBelt) => matches!(event.mode, None | Some(ItemMode::InBelt)),
                (false, A::Equip) => h.opcode == 0x9D && matches!(event.mode, None | Some(ItemMode::Equip)),
                _ => false,
            };
            if !destination_ok {
                return None;
            }
        }
        // The explicit-cell 0x18 path places at the nonnegative requested cell or fails.
        // Apply the actual server placement above even when it cannot answer this request.
        if let ItemCommand::PlaceCursorItem { item, cell, page } = p.command
            && h.item == item
            && h.action == A::PutInContainer
            && (event.mode != Some(ItemMode::Stored)
                || event.page != Some(page as u8)
                || event.cell != Some(cell.placement_destination()))
        {
            return None;
        }
        if let ItemCommand::EquipReplacingOppositeHand { item, loc } = p.command
            && h.item == item
            && h.action == A::IndirectlySwapBodyItem
        {
            if !ours || h.opcode != 0x9D || !matches!(event.mode, None | Some(ItemMode::Equip)) || event.body_loc.is_some_and(|b| b != loc) {
                return None;
            }
            let displaced = p.opposite;
            self.pending = None;
            // `apply` put the equipped item at `loc`; the displaced item is the cursor item now, once.
            if let Some(displaced) = displaced.filter(|d| self.owned.contains_key(d) && *d != item) {
                self.set(displaced, Placement::Cursor);
            }
            return Some(Completion { command: ItemCommand::EquipReplacingOppositeHand { item, loc }, outcome: Outcome::Confirmed, cue: Some(SoundCue::Equip) });
        }
        // 0x1E on the server: the opposite item's 0x9D AutoUnequip and the target item's Unequip come first, the
        // cursor item's Equip at `loc` last. When the requirements fail after the hands
        // were emptied, the cursor item is re-sent with 0x9C ToCursor (cmd flag 0x100000) and the server plays its own
        // sound: a refusal without a cue.
        if let ItemCommand::SwapCursorWithBothHands { item, loc } = p.command
            && h.item == item
        {
            if ours && h.action == A::ToCursor {
                return self.finish(Outcome::Refused, None);
            }
            if h.action != A::Equip || !ours || h.opcode != 0x9D || !matches!(event.mode, None | Some(ItemMode::Equip)) || event.body_loc.is_some_and(|b| b != loc) {
                return None;
            }
        }
        // Ordinary cursor equip writes the requested body location into the owned 0x9D reply.
        if let ItemCommand::EquipCursorItem { item, loc } = p.command
            && h.item == item
            && h.action == A::Equip
            && (h.opcode != 0x9D || event.mode != Some(ItemMode::Equip) || event.body_loc != Some(loc))
        {
            return None;
        }
        if let Some(swap) = p.body_swap.as_mut()
            && let ItemCommand::SwapCursorWithBody { item, loc } = p.command
        {
            if !ours || h.opcode != 0x9D || h.action != A::SwapBodyItem || event.cell.is_none() {
                return None;
            }
            // Both swap replies share the action code. Their destination modes identify their roles.
            swap.equipped |= h.item == item && event.mode == Some(ItemMode::Equip) && event.body_loc == Some(loc);
            swap.on_cursor |= h.item == swap.displaced && event.mode == Some(ItemMode::OnCursor);
            if swap.equipped && swap.on_cursor {
                return self.finish(Outcome::Confirmed, Some(SoundCue::Equip));
            }
            return None;
        }
        let before = p.needed.len();
        // Only the owner's packet confirms; our item leaving to the ground (drop) is the one exception.
        let counts = ours || (was_ours && h.action.is_ground());
        p.needed.retain(|(g, acts)| !(*g == h.item && counts && acts.contains(&h.action)));
        if p.needed.len() == before || !p.needed.is_empty() {
            return None;
        }
        let command = self.pending.as_ref().unwrap().command;
        let cue = match command {
            ItemCommand::PickUpFromGround { .. } | ItemCommand::PickUpStoredItem { .. } | ItemCommand::UnequipToCursor { .. } => SoundCue::PickUp,
            ItemCommand::PlaceCursorItem { .. } | ItemCommand::SwapCursorWithStored { .. } => SoundCue::Place,
            ItemCommand::DropCursorItem { .. } => SoundCue::Drop,
            ItemCommand::UseStoredItem { .. } | ItemCommand::UseItemOnItem { .. } => SoundCue::Use,
            _ => SoundCue::Equip,
        };
        self.finish(Outcome::Confirmed, Some(cue))
    }

    /// Takes the pending request; the end of any 0x27 also ends the targeting (the server clears it).
    fn finish(&mut self, outcome: Outcome, cue: Option<SoundCue>) -> Option<Completion> {
        let command = self.pending.take()?.command;
        if matches!(command, ItemCommand::UseItemOnItem { .. }) {
            self.targeting = None;
            self.targeting_cursor = None;
        }
        Some(Completion { command, outcome, cue })
    }

    /// The Cube panel opened in reply to a use of this item. Report the use completion so the
    /// caller can clear the dispatch cue without replaying it.
    pub fn on_cube_opened(&mut self, item: ItemGuid) -> Option<Completion> {
        match self.pending()? {
            ItemCommand::UseStoredItem { item: used, .. } if used == item => {
                self.finish(Outcome::Confirmed, Some(SoundCue::Use))
            }
            _ => None,
        }
    }

    fn pending_use_of(&self, item: ItemGuid) -> bool {
        self.pending.as_ref().is_some_and(|p| p.used == Some(item))
    }

    /// Remember the quantity half of a tome use or ground-item stack/tome merge. Keep a tome use busy until its
    /// matching 0x7C; for a ground pickup whose 0x0A removal already arrived (either order, and regardless of
    /// `to_cursor` when a scroll merges into an owned tome), complete immediately.
    fn on_item_stat(&mut self, stat: &ItemStat) -> Option<Completion> {
        if stat.stat == STAT_QUANTITY && stat.layer == 0 && self.owned.contains_key(&stat.item)
            && let Some(pending) = self.pending.as_mut()
            && let ItemCommand::PickUpFromGround { item, .. } = pending.command
            && item != stat.item
        {
            pending.saw_merge_quantity = true;
            if pending.ground_removed {
                return self.finish(Outcome::Confirmed, Some(SoundCue::PickUp));
            }
        }
        if stat.stat == STAT_QUANTITY && stat.layer == 0 && self.owned.contains_key(&stat.item) {
            if let Some(pending) = self.pending.as_mut().filter(|p| p.used == Some(stat.item)) {
                pending.saw_use_quantity = true;
            }
        }
        None
    }

    /// Feed a player carried-gold update (`0x19` GoldGain or `0x1D..0x1F` stat 14 `gold`). Gold picked up from the
    /// ground never arrives as 0x9C/0x9D; it confirms with the gold update + 0x0A unit removal in either order.
    pub fn on_gold_changed(&mut self) -> Option<Completion> {
        let pending = self.pending.as_mut()?;
        if matches!(pending.command, ItemCommand::PickUpFromGround { .. }) {
            pending.saw_gold_update = true;
            if pending.ground_removed {
                return self.finish(Outcome::Confirmed, Some(SoundCue::PickUp));
            }
        }
        None
    }

    /// Feed 0x3F (`parse_use_cursor`). An icon puts our stored item into targeting and confirms a pending
    /// 0x20 of that item (nothing was used: no cue). A clear only ends the targeting.
    pub fn on_use_cursor(&mut self, item: ItemGuid, cursor: u8) -> Option<Completion> {
        if cursor == CURSOR_CLEAR {
            if self.targeting == Some(item) {
                self.targeting = None;
                self.targeting_cursor = None;
            }
            return None;
        }
        if !self.stored(item) && !self.in_belt(item) {
            return None;
        }
        self.targeting = Some(item);
        self.targeting_cursor = Some(cursor);
        match self.pending.as_ref()?.command {
            ItemCommand::UseStoredItem { item: used, .. } if used == item => self.finish(Outcome::Confirmed, None),
            _ => None,
        }
    }

    /// Feed 0x7C (`parse_use_done`). A tome's successful use sends its quantity before this reply.
    /// A matching 0x7C without that quantity ends the use as `NotUsed`.
    pub fn on_use_done(&mut self, item: ItemGuid) -> Option<Completion> {
        let pending = self.pending.as_ref().filter(|p| p.used == Some(item))?;
        if pending.saw_use_quantity {
            self.finish(Outcome::Confirmed, Some(SoundCue::Use))
        } else {
            self.finish(Outcome::NotUsed, None)
        }
    }

    /// Feed `WorldEvent::ItemUse`.
    pub fn on_use_reply(&mut self, reply: &UseReply) -> Option<Completion> {
        match *reply {
            UseReply::Stat(stat) => self.on_item_stat(&stat),
            UseReply::Cursor { item, cursor } => self.on_use_cursor(item, cursor),
            UseReply::Done(item) => self.on_use_done(item),
        }
    }

    /// Feed 0x5A event messages (`event_type` = byte 1).
    pub fn on_event_message(&mut self, event_type: u8) -> Option<Completion> {
        if event_type != EVENT_CANT_DO_THAT {
            return None;
        }
        self.finish(Outcome::Refused, Some(SoundCue::CantDoThat))
    }

    /// Ends the pending request without an answer (the command could not be written: send error). The
    /// state is kept; nothing reached the server.
    pub fn cancel(&mut self) -> Option<ItemCommand> {
        self.pending.take().map(|p| p.command)
    }

    /// Feed the server's unit removal for an item (`unit type 4`). Our used item that disappears ends a
    /// pending use (the server removes it after the 0x9D 5); any owned item is forgotten.
    pub fn on_unit_removed(&mut self, item: ItemGuid) -> Option<Completion> {
        self.on_unit_removed_at(item, None)
    }

    /// Like [`Self::on_unit_removed`], with the current clock `now_ms` so an orphaned ground-item removal (e.g.
    /// picked up by another player) caps the remaining wait to [`GROUND_REMOVED_GRACE_MS`] instead of 10 seconds.
    pub fn on_unit_removed_at(&mut self, item: ItemGuid, now_ms: Option<u64>) -> Option<Completion> {
        if let Some(pending) = self.pending.as_mut()
            && let ItemCommand::PickUpFromGround { item: requested, .. } = pending.command
            && requested == item
            && !self.owned.contains_key(&item)
        {
            // A ground pickup that merged into an owned stack/tome (0x3E) or added carried gold (0x19/stat 14):
            // the stat update came first, then the ground unit left every client.
            if pending.saw_merge_quantity || pending.saw_gold_update {
                return self.finish(Outcome::Confirmed, Some(SoundCue::PickUp));
            }
            pending.ground_removed = true;
            if let Some(now) = now_ms {
                pending.deadline_ms = pending.deadline_ms.min(now.saturating_add(GROUND_REMOVED_GRACE_MS));
            }
            return None;
        }
        let was_ours = self.owned.contains_key(&item);
        self.forget(item);
        if !was_ours || !self.pending_use_of(item) {
            return None;
        }
        self.finish(Outcome::Confirmed, Some(SoundCue::Use))
    }

    /// Call once per frame. Ends a request the server never answered, keeping the previous state.
    pub fn tick(&mut self, now_ms: u64) -> Option<Completion> {
        if self.pending.as_ref().is_some_and(|p| now_ms >= p.deadline_ms) {
            return self.finish(Outcome::TimedOut, None);
        }
        None
    }

    /// A newer server placement or removal can supersede an already received swap reply.
    fn retain_body_swap_evidence(&mut self) {
        if let Some(p) = self.pending.as_mut()
            && let Some(swap) = p.body_swap.as_mut()
            && let ItemCommand::SwapCursorWithBody { item, loc } = p.command
        {
            swap.equipped &= self.equipped.get(&loc) == Some(&item);
            swap.on_cursor &= self.cursor == Cursor::Holding(swap.displaced);
        }
    }

    fn forget(&mut self, item: ItemGuid) {
        if self.targeting == Some(item) {
            self.targeting = None;
            self.targeting_cursor = None;
        }
        self.owned.remove(&item);
        self.equipped.retain(|_, g| *g != item);
        if self.cursor == Cursor::Holding(item) {
            self.cursor = Cursor::Empty;
        }
        self.retain_body_swap_evidence();
    }

    fn set(&mut self, item: ItemGuid, place: Placement) {
        self.equipped.retain(|_, g| *g != item);
        match place {
            Placement::Cursor => self.cursor = Cursor::Holding(item),
            _ if self.cursor == Cursor::Holding(item) => self.cursor = Cursor::Empty,
            _ => {}
        }
        if let Placement::Equipped { loc: Some(loc) } = place {
            self.equipped.insert(loc, item);
        }
        if place == Placement::Gone {
            if self.targeting == Some(item) {
                self.targeting = None;
                self.targeting_cursor = None;
            }
            self.owned.remove(&item);
        } else {
            self.owned.insert(item, place);
        }
        self.retain_body_swap_evidence();
    }

    /// Placement of an owned item: the decoder's mode first, then the action and the pending command.
    fn apply(&mut self, e: &ItemEvent) {
        let item = e.header.item;
        // The 0x9D body swap describes placement in its mode and location.
        if e.header.action == A::SwapBodyItem
            && (e.mode.is_none() || (e.cell.is_none() && matches!(e.mode, Some(ItemMode::Equip | ItemMode::OnCursor))))
        {
            return;
        }
        // A short Equip packet cannot replace the known position of an owned item.
        if e.header.action == A::Equip
            && matches!(e.mode, None | Some(ItemMode::Equip))
            && e.cell.is_none()
            && e.body_loc.is_none()
            && self.owned.contains_key(&item)
        {
            return;
        }
        // A location-free PutInContainer cannot replace a previously decoded placement.
        if e.header.action == A::PutInContainer
            && matches!(e.mode, None | Some(ItemMode::Stored))
            && e.cell.is_none()
            && self.owned.contains_key(&item)
        {
            return;
        }
        let pending = self.pending.as_ref().map(|p| p.command);
        // The cursor item at request time: a swap's second packet must not see the first one's new cursor.
        let cursor_item = pending_cursor(pending).or(match self.cursor {
            Cursor::Holding(c) => Some(c),
            _ => None,
        });
        let place = match e.mode {
            Some(ItemMode::Stored) => Some(Placement::Stored { page: e.page }),
            Some(ItemMode::Equip) => Some(Placement::Equipped { loc: e.body_loc }),
            Some(ItemMode::InBelt) => Some(Placement::Belt),
            Some(ItemMode::OnCursor) => Some(Placement::Cursor),
            Some(ItemMode::OnGround | ItemMode::Dropping | ItemMode::Socketed) => Some(Placement::Gone),
            None => None,
        };
        let place = place.or_else(|| match e.header.action {
            A::GroundToCursor | A::ToCursor | A::Unequip => Some(Placement::Cursor),
            A::PutInContainer | A::AutoUnequip => Some(Placement::Stored { page: e.page }),
            A::PutInBelt => Some(Placement::Belt),
            A::Equip => Some(Placement::Equipped { loc: e.body_loc.or(pending_loc(pending)) }),
            // 0x19 answer; elsewhere 0x9D 5 also removes a consumed item (flag 0x20).
            A::RemoveFromContainer => Some(if pending == Some(ItemCommand::PickUpStoredItem { item }) { Placement::Cursor } else { Placement::Gone }),
            // Swaps: the cursor item goes in, the other item comes out onto the cursor.
            A::IndirectlySwapBodyItem => Some(if cursor_item == Some(item) {
                Placement::Equipped { loc: e.body_loc.or(pending_loc(pending)) }
            } else {
                Placement::Cursor
            }),
            A::SwapInContainer => Some(if cursor_item == Some(item) { Placement::Stored { page: e.page } } else { Placement::Cursor }),
            _ => None,
        });
        match place {
            // An item that left the cursor must not clear a cursor another item of the same swap already took.
            Some(p) => self.set(item, p),
            None => {
                self.owned.entry(item).or_insert(Placement::Stored { page: e.page });
            }
        }
    }
}

#[cfg(feature = "client")]
fn pending_cursor(c: Option<ItemCommand>) -> Option<ItemGuid> {
    match c? {
        ItemCommand::EquipReplacingOppositeHand { item, .. }
        | ItemCommand::SwapCursorWithBothHands { item, .. } => Some(item),
        ItemCommand::SwapCursorWithStored { cursor, .. } => Some(cursor),
        _ => None,
    }
}

#[cfg(feature = "client")]
fn pending_loc(c: Option<ItemCommand>) -> Option<BodyLoc> {
    match c? {
        ItemCommand::EquipReplacingOppositeHand { loc, .. }
        | ItemCommand::SwapCursorWithBothHands { loc, .. } => Some(loc),
        _ => None,
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Fixtures: byte layouts at the server's accepted sizes, hand-built server headers.
    use super::*;

    const ME: u32 = 0x0000_0001;
    const SWORD: ItemGuid = ItemGuid(0x1122_3344);
    const SHIELD: ItemGuid = ItemGuid(0x0000_0051);
    const POTION: ItemGuid = ItemGuid(0x0000_0099);

    fn ev9c(action: u8, item: ItemGuid) -> ItemEvent {
        let mut b = vec![0x9C, action, 8 + 4, 0];
        b.extend(item.0.to_le_bytes());
        b.extend([0; 4]);
        ItemEvent { header: ItemPacketHeader::parse(&b).unwrap(), flags: None, mode: None, body_loc: None, page: None, cell: None }
    }
    fn ev9d(action: u8, item: ItemGuid, owner: u32) -> ItemEvent {
        let mut b = vec![0x9D, action, 13 + 4, 0];
        b.extend(item.0.to_le_bytes());
        b.push(0);
        b.extend(owner.to_le_bytes());
        b.extend([0; 4]);
        ItemEvent { header: ItemPacketHeader::parse(&b).unwrap(), flags: None, mode: None, body_loc: None, page: None, cell: None }
    }
    fn session() -> ItemInteraction {
        let mut s = ItemInteraction::new();
        s.set_player(ME);
        s.on_item_event(&ev9c(0x04, SWORD)); // stored sword
        s.on_item_event(&ev9c(0x04, POTION));
        s
    }

    #[test]
    fn encodes_exact_1_14d_layouts() {
        let cases: [(ItemCommand, &[u8]); 12] = [
            (ItemCommand::PickUpFromGround { item: SWORD, to_cursor: true }, &[0x16, 4, 0, 0, 0, 0x44, 0x33, 0x22, 0x11, 1, 0, 0, 0]),
            (ItemCommand::DropCursorItem { item: SWORD }, &[0x17, 0x44, 0x33, 0x22, 0x11]),
            (
                ItemCommand::PlaceCursorItem { item: SWORD, cell: GridCell { x: 3, y: 1 }, page: StoragePage::Cube },
                &[0x18, 0x44, 0x33, 0x22, 0x11, 3, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0],
            ),
            (ItemCommand::PickUpStoredItem { item: SWORD }, &[0x19, 0x44, 0x33, 0x22, 0x11]),
            (ItemCommand::EquipCursorItem { item: SWORD, loc: BodyLoc::RightArm }, &[0x1A, 0x44, 0x33, 0x22, 0x11, 4, 0, 0, 0]),
            (ItemCommand::EquipReplacingOppositeHand { item: SWORD, loc: BodyLoc::LeftArm }, &[0x1B, 0x44, 0x33, 0x22, 0x11, 5, 0, 0, 0]),
            (ItemCommand::UnequipToCursor { loc: BodyLoc::Gloves }, &[0x1C, 10, 0]),
            (ItemCommand::SwapCursorWithBody { item: SWORD, loc: BodyLoc::Head }, &[0x1D, 0x44, 0x33, 0x22, 0x11, 1, 0, 0, 0]),
            (ItemCommand::SwapCursorWithBothHands { item: SWORD, loc: BodyLoc::RightArm }, &[0x1E, 0x44, 0x33, 0x22, 0x11, 4, 0, 0, 0]),
            (
                ItemCommand::SwapCursorWithStored { cursor: SWORD, stored: SHIELD, cell: GridCell { x: 9, y: 2 } },
                &[0x1F, 0x44, 0x33, 0x22, 0x11, 0x51, 0, 0, 0, 9, 0, 0, 0, 2, 0, 0, 0],
            ),
            (ItemCommand::UseStoredItem { item: POTION, x: 5000, y: 4800 }, &[0x20, 0x99, 0, 0, 0, 0x88, 0x13, 0, 0, 0xC0, 0x12, 0, 0]),
            (ItemCommand::UseItemOnItem { target: SWORD, used: POTION }, &[0x27, 0x44, 0x33, 0x22, 0x11, 0x99, 0, 0, 0]),
        ];
        for (cmd, bytes) in cases {
            assert_eq!(cmd.encode(), bytes, "{cmd:?}");
            assert_eq!(command_size(bytes[0]), Some(bytes.len()));
            assert_eq!(ItemCommand::decode(bytes), Some(cmd));
            let mut out = Vec::new();
            cmd.write(&mut out).unwrap();
            assert_eq!(out, bytes);
        }
        assert_eq!(ItemCommand::decode(&[0x19, 1, 2, 3]), None, "wrong size");
        assert_eq!(ItemCommand::decode(&[0x1C, 11, 0]), None, "body location outside 1..10");
        assert_eq!(ItemCommand::decode(&[0x18, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]), None, "page 1 (server error 3)");
    }

    #[test]
    fn parses_server_item_headers() {
        let h = ev9d(0x05, SWORD, ME).header;
        assert_eq!((h.opcode, h.action, h.item, h.owner, h.length), (0x9D, ItemAction::RemoveFromContainer, SWORD, Some((0, ME)), 17));
        let h = ev9c(0x12, SWORD).header;
        assert_eq!((h.action, h.owner), (ItemAction::ToCursor, None));
        assert!(ItemPacketHeader::parse(&[0x9C, 4, 3, 0, 1, 0, 0, 0]).is_none(), "length below the fixed header");
        assert!(ItemPacketHeader::parse(&[0x9D, 4, 17, 0, 1]).is_none(), "truncated");
    }

    #[test]
    fn pickup_then_place_waits_for_the_cursor_confirmation() {
        let mut s = session();
        let pick = ItemCommand::PickUpStoredItem { item: SWORD };
        assert_eq!(s.request(pick, 0), Ok(pick));
        let place = ItemCommand::PlaceCursorItem { item: SWORD, cell: GridCell { x: 0, y: 0 }, page: StoragePage::Inventory };
        assert_eq!(s.request(place, 1), Err(Refusal::AwaitingConfirmation), "no blind two-step");
        assert_eq!(s.on_item_event(&ev9d(0x05, SWORD, 77)), None, "another unit's packet does not confirm");
        let done = s.on_item_event(&ev9d(0x05, SWORD, ME)).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)));
        assert_eq!(s.cursor(), Cursor::Holding(SWORD));
        assert_eq!(s.request(place, 2), Ok(place));
        let placed = decoded_container_placement(SWORD, ItemMode::Stored, 1);
        assert_eq!(s.on_item_event(&placed).unwrap().cue, Some(SoundCue::Place));
        assert_eq!(s.cursor(), Cursor::Empty);
        assert_eq!(s.placement(SWORD), Some(Placement::Stored { page: Some(0) }));
    }

    fn container_placement_bytes(item: ItemGuid, mode: ItemMode, wire_page: u8, x: u8, y: u8) -> [u8; 16] {
        // 0x9C 4 with the table-independent prefix through the one-based page.
        let mut bytes = [0x9C, 4, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        bytes[4..8].copy_from_slice(&item.0.to_le_bytes());
        let prefix = (101u64 << 32) | ((mode as u64) << 42)
            | (u64::from(x) << 49) | (u64::from(y) << 53) | (u64::from(wire_page) << 57);
        bytes[8..].copy_from_slice(&prefix.to_le_bytes());
        bytes
    }

    fn consumed(mut event: ItemEvent) -> ItemEvent {
        event.cell = Some(GridCell { x: 0, y: 0 });
        event.flags = Some(d2_items::items::ItemFlags(d2_items::items::ItemFlags::QUANTITY));
        event.mode = Some(if event.header.opcode == 0x9D { ItemMode::Stored } else { ItemMode::InBelt });
        event
    }

    fn decode_placement(bytes: &[u8]) -> ItemEvent {
        let (packet, used) = d2_items::items::decode_item_packet(bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        ItemEvent::from_packet(&packet)
    }

    fn decoded_container_placement(item: ItemGuid, mode: ItemMode, wire_page: u8) -> ItemEvent {
        decode_placement(&container_placement_bytes(item, mode, wire_page, 0, 0))
    }

    fn held_item() -> ItemInteraction {
        let mut guard = session();
        guard.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        guard.on_item_event(&ev9d(0x05, SWORD, ME)).unwrap();
        guard
    }

    #[test]
    fn cursor_placement_waits_for_the_requested_storage_page() {
        for (page, wrong_page) in [
            (StoragePage::Inventory, StoragePage::Stash),
            (StoragePage::Stash, StoragePage::Cube),
            (StoragePage::Cube, StoragePage::Inventory),
        ] {
            let mut guard = session();
            guard.set_in_town(true);
            guard.set_open_page(Some(page));
            guard.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
            guard.on_item_event(&ev9d(0x05, SWORD, ME)).unwrap();
            let put = ItemCommand::PlaceCursorItem { item: SWORD, cell: GridCell { x: 0, y: 0 }, page };
            guard.request(put, 1).unwrap();

            let wrong = decoded_container_placement(SWORD, ItemMode::Stored, wrong_page as u8 + 1);
            assert_eq!(wrong.page, Some(wrong_page as u8));
            assert_eq!(guard.on_item_event(&wrong), None);
            assert_eq!(guard.placement(SWORD), Some(Placement::Stored { page: Some(wrong_page as u8) }));
            assert_eq!(guard.cursor(), Cursor::Empty);
            assert_eq!(guard.request(ItemCommand::PickUpStoredItem { item: POTION }, 2), Err(Refusal::AwaitingConfirmation));

            let unrelated = decoded_container_placement(POTION, ItemMode::Stored, page as u8 + 1);
            assert_eq!(guard.on_item_event(&unrelated), None);
            assert_eq!(guard.pending(), Some(put));
            let own = decoded_container_placement(SWORD, ItemMode::Stored, page as u8 + 1);
            assert_eq!(own.page, Some(page as u8));
            assert_eq!(guard.on_item_event(&own), Some(Completion { command: put, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
            assert_eq!(guard.on_item_event(&own), None, "repeated reply makes no second completion");
        }
    }

    #[test]
    fn cursor_placement_correlates_cells_on_bag_stash_and_cube() {
        for page in [StoragePage::Inventory, StoragePage::Stash, StoragePage::Cube] {
            let mut guard = held_item();
            guard.set_in_town(true);
            guard.set_open_page(Some(page));
            let put = ItemCommand::PlaceCursorItem { item: SWORD, cell: GridCell { x: 1, y: 2 }, page };
            guard.request(put, 1).unwrap();
            let place = |x, y| decode_placement(&container_placement_bytes(SWORD, ItemMode::Stored, page as u8 + 1, x, y));
            for (x, y) in [(0, 2), (1, 1)] {
                assert_eq!(guard.on_item_event(&place(x, y)), None, "{page:?} cell ({x}, {y})");
                assert_eq!(guard.pending(), Some(put));
                assert_eq!(guard.cursor(), Cursor::Empty, "the reported placement still cleared the cursor");
                assert_eq!(guard.placement(SWORD), Some(Placement::Stored { page: Some(page as u8) }));
            }
            assert_eq!(guard.on_item_event(&place(1, 2)), Some(Completion { command: put, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
            assert_eq!(guard.on_item_event(&place(1, 2)), None);
        }
    }

    #[test]
    fn cursor_placement_matches_the_servers_nonnegative_cell() {
        let mut guard = held_item();
        let put = ItemCommand::PlaceCursorItem {
            item: SWORD, cell: GridCell { x: u32::MAX, y: 2 }, page: StoragePage::Inventory,
        };
        guard.request(put, 1).unwrap();
        let wrong = decode_placement(&container_placement_bytes(SWORD, ItemMode::Stored, 1, 1, 2));
        assert_eq!(guard.on_item_event(&wrong), None);
        let clamped = decode_placement(&container_placement_bytes(SWORD, ItemMode::Stored, 1, 0, 2));
        assert_eq!(guard.on_item_event(&clamped), Some(Completion { command: put, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
    }

    #[test]
    fn incomplete_cursor_placement_keeps_the_known_cursor_and_waits_for_destination() {
        let mut guard = held_item();
        let put = ItemCommand::PlaceCursorItem {
            item: SWORD, cell: GridCell { x: 1, y: 2 }, page: StoragePage::Inventory,
        };
        guard.request(put, 1).unwrap();
        let bytes = container_placement_bytes(SWORD, ItemMode::Stored, 1, 1, 2);
        // A split stream frame waits for its declared length. A genuinely short frame
        // can be decoded as an item event but carries no complete location.
        assert!(d2_items::items::decode_item_packet(&bytes[..15]).unwrap().is_none());
        let mut short = bytes;
        for length in [8, 14] {
            short[2] = length as u8;
            let event = decode_placement(&short[..length]);
            assert_eq!(event.cell, None);
            assert_eq!(guard.on_item_event(&event), None);
            assert_eq!(guard.cursor(), Cursor::Holding(SWORD));
            assert_eq!(guard.pending(), Some(put));
        }
        let wrong_mode = decode_placement(&container_placement_bytes(SWORD, ItemMode::OnCursor, 1, 1, 2));
        let missing_page = decode_placement(&container_placement_bytes(SWORD, ItemMode::Stored, 0, 1, 2));
        assert_eq!(guard.on_item_event(&wrong_mode), None);
        assert_eq!(guard.on_item_event(&missing_page), None);
        assert_eq!(guard.pending(), Some(put));
        assert_eq!(guard.on_item_event(&decode_placement(&bytes)), Some(Completion { command: put, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
    }

    #[test]
    fn late_cursor_placement_only_settles_a_matching_pending_destination() {
        let mut guard = held_item();
        let command = |x| ItemCommand::PlaceCursorItem {
            item: SWORD, cell: GridCell { x, y: 2 }, page: StoragePage::Inventory,
        };
        let report = |x| decode_placement(&container_placement_bytes(SWORD, ItemMode::Stored, 1, x, 2));
        let now = 1 + CONFIRM_TIMEOUT_MS;
        guard.request(command(0), 1).unwrap();
        assert_eq!(guard.tick(now).unwrap().outcome, Outcome::TimedOut);
        assert_eq!(guard.on_item_event(&ev9c(0x04, SWORD)), None, "late short packet");
        assert_eq!(guard.cursor(), Cursor::Holding(SWORD));

        guard.request(command(1), now).unwrap();
        assert_eq!(guard.on_item_event(&report(0)), None, "old cell cannot complete the retry");
        assert_eq!(guard.cursor(), Cursor::Empty);
        assert_eq!(guard.pending(), Some(command(1)));
        assert_eq!(guard.on_item_event(&report(1)), Some(Completion { command: command(1), outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
        assert_eq!(guard.on_item_event(&report(0)), None, "late full update has no pending completion");
        assert_eq!(guard.placement(SWORD), Some(Placement::Stored { page: Some(0) }));

        let mut guard = held_item();
        guard.request(command(1), 1).unwrap();
        let foreign = ItemEvent { header: ev9d(0x04, SWORD, 77).header, ..report(1) };
        assert_eq!(guard.on_item_event(&foreign), None, "foreign owner cannot confirm even at the requested cell");
        assert_eq!(guard.placement(SWORD), None);
        assert_eq!(guard.cursor(), Cursor::Empty);
        assert_eq!(guard.tick(now).unwrap().outcome, Outcome::TimedOut);
    }

    #[test]
    fn refusals_follow_the_server_checks() {
        let mut s = session();
        assert_eq!(s.request(ItemCommand::EquipCursorItem { item: SWORD, loc: BodyLoc::RightArm }, 0), Err(Refusal::NotOnCursor));
        assert_eq!(s.request(ItemCommand::PickUpStoredItem { item: SHIELD }, 0), Err(Refusal::NotStored));
        assert_eq!(s.request(ItemCommand::UnequipToCursor { loc: BodyLoc::Head }, 0), Err(Refusal::NothingEquipped));
        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SWORD, ME));
        assert_eq!(s.request(ItemCommand::PickUpStoredItem { item: POTION }, 0), Err(Refusal::CursorOccupied), "server answers 0x5A event 14");
        let stash = ItemCommand::PlaceCursorItem { item: SWORD, cell: GridCell { x: 0, y: 0 }, page: StoragePage::Stash };
        assert_eq!(s.request(stash, 0), Err(Refusal::PageNotOpen));
        s.set_open_page(Some(StoragePage::Stash));
        assert_eq!(s.request(stash, 0), Err(Refusal::PageNotOpen), "stash outside town is server error 3");
        s.set_in_town(true);
        assert_eq!(s.request(stash, 0), Ok(stash));
        let mut fresh = ItemInteraction::new();
        assert_eq!(fresh.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0), Err(Refusal::NoPlayer));
    }

    fn equip_packet(item: ItemGuid, mode: ItemMode, body: u8, owner: Option<u32>, prefix_len: usize) -> ItemEvent {
        body_packet(0x06, item, mode, body, owner, prefix_len)
    }

    fn body_packet(action: u8, item: ItemGuid, mode: ItemMode, body: u8, owner: Option<u32>, prefix_len: usize) -> ItemEvent {
        let mut packet = vec![if owner.is_some() { 0x9D } else { 0x9C }, action, 0, 0];
        packet.extend_from_slice(&item.0.to_le_bytes());
        if let Some(owner) = owner {
            packet.push(0);
            packet.extend_from_slice(&owner.to_le_bytes());
        }
        let prefix = (101u64 << 32) | ((mode as u64) << 42) | (u64::from(body) << 45);
        packet.extend_from_slice(&prefix.to_le_bytes()[..prefix_len]);
        packet[2] = packet.len() as u8;
        decode_placement(&packet)
    }

    /// The server answers 0x1B with one 0x9D action 7 for the equipped item (the opposite item goes to the cursor
    /// without a packet), and 0x1E with the opposite item's AutoUnequip, the target item's Unequip and the cursor
    /// item's Equip, or ToCursor on a late requirement failure.
    #[test]
    fn hand_replacements_follow_their_single_server_answers() {
        const AXE: ItemGuid = ItemGuid(0xA1);
        let (right, left) = (BodyLoc::RightArm as u8, BodyLoc::LeftArm as u8);
        let mut guard = held_item();
        let replace = ItemCommand::EquipReplacingOppositeHand { item: SWORD, loc: BodyLoc::RightArm };
        assert_eq!(guard.request(replace, 1), Err(Refusal::NothingEquipped), "0x1B needs an opposite hand item");
        guard.on_item_event(&equip_packet(SHIELD, ItemMode::Equip, left, Some(ME), 8));
        assert_eq!(guard.request(replace, 1), Ok(replace));
        assert_eq!(guard.on_item_event(&body_packet(0x07, SWORD, ItemMode::Equip, left, Some(ME), 8)), None, "the other hand");
        assert_eq!(guard.on_item_event(&body_packet(0x07, SWORD, ItemMode::Equip, right, Some(77), 8)), None, "another owner");
        let done = guard.on_item_event(&body_packet(0x07, SWORD, ItemMode::Equip, right, Some(ME), 8)).unwrap();
        assert_eq!((done.command, done.outcome, done.cue), (replace, Outcome::Confirmed, Some(SoundCue::Equip)));
        assert_eq!((guard.equipped(BodyLoc::RightArm), guard.equipped(BodyLoc::LeftArm), guard.cursor()), (Some(SWORD), None, Cursor::Holding(SHIELD)));

        let both = || {
            let mut guard = held_item();
            guard.on_item_event(&equip_packet(SHIELD, ItemMode::Equip, left, Some(ME), 8));
            guard.on_item_event(&equip_packet(AXE, ItemMode::Equip, right, Some(ME), 8));
            let swap = ItemCommand::SwapCursorWithBothHands { item: SWORD, loc: BodyLoc::RightArm };
            assert_eq!(guard.request(swap, 1), Ok(swap));
            (guard, swap)
        };
        let (mut guard, swap) = both();
        let mut bagged = ev9d(0x11, SHIELD, ME);
        (bagged.mode, bagged.page, bagged.cell) = (Some(ItemMode::Stored), Some(0), Some(GridCell { x: 2, y: 0 }));
        assert_eq!(guard.on_item_event(&bagged), None);
        assert_eq!(guard.on_item_event(&body_packet(0x08, AXE, ItemMode::OnCursor, 0, Some(ME), 8)), None);
        assert_eq!(guard.on_item_event(&equip_packet(SWORD, ItemMode::Equip, left, Some(ME), 8)), None, "the other hand");
        let done = guard.on_item_event(&equip_packet(SWORD, ItemMode::Equip, right, Some(ME), 8)).unwrap();
        assert_eq!((done.command, done.outcome, done.cue), (swap, Outcome::Confirmed, Some(SoundCue::Equip)));
        assert_eq!((guard.equipped(BodyLoc::RightArm), guard.cursor()), (Some(SWORD), Cursor::Holding(AXE)));
        assert_eq!(guard.placement(SHIELD), Some(Placement::Stored { page: Some(0) }));

        let (mut guard, swap) = both();
        let mut back = ev9c(0x12, SWORD);
        back.mode = Some(ItemMode::OnCursor);
        let done = guard.on_item_event(&back).unwrap();
        assert_eq!((done.command, done.outcome, done.cue), (swap, Outcome::Refused, None), "the server plays its own sound");
        assert_eq!(guard.pending(), None);
    }

    #[test]
    fn cursor_equip_only_confirms_the_requested_body_slot() {
        let mut guard = held_item();
        let equip = ItemCommand::EquipCursorItem { item: SWORD, loc: BodyLoc::RightArm };
        guard.request(equip, 1).unwrap();

        let wrong = equip_packet(SWORD, ItemMode::Equip, BodyLoc::LeftArm as u8, Some(ME), 8);
        assert_eq!(guard.on_item_event(&wrong), None);
        assert_eq!(guard.cursor(), Cursor::Empty);
        assert_eq!(guard.equipped(BodyLoc::LeftArm), Some(SWORD));
        assert_eq!(guard.equipped(BodyLoc::RightArm), None);

        let alternate = equip_packet(SWORD, ItemMode::Equip, 11, Some(ME), 8);
        assert_eq!(guard.on_item_event(&alternate), None);
        assert_eq!(guard.placement(SWORD), Some(Placement::Equipped { loc: None }));
        assert_eq!(guard.pending(), Some(equip));
        let right = equip_packet(SWORD, ItemMode::Equip, BodyLoc::RightArm as u8, Some(ME), 8);
        assert_eq!(guard.on_item_event(&right), Some(Completion { command: equip, outcome: Outcome::Confirmed, cue: Some(SoundCue::Equip) }));
        assert_eq!(guard.equipped(BodyLoc::RightArm), Some(SWORD));
        assert_eq!(guard.equipped(BodyLoc::LeftArm), None);
        assert_eq!(guard.on_item_event(&right), None);
    }

    #[test]
    fn incomplete_cursor_equip_and_foreign_owner_cannot_confirm() {
        let mut guard = held_item();
        let loc = BodyLoc::RightArm;
        let equip = ItemCommand::EquipCursorItem { item: SWORD, loc };
        guard.request(equip, 1).unwrap();
        for length in [0, 6] {
            let short = equip_packet(SWORD, ItemMode::Equip, loc as u8, Some(ME), length);
            assert_eq!(short.body_loc, None);
            assert_eq!(guard.on_item_event(&short), None);
            assert_eq!(guard.cursor(), Cursor::Holding(SWORD));
            assert_eq!(guard.equipped(loc), None);
        }
        let wrong_mode = equip_packet(SWORD, ItemMode::OnCursor, loc as u8, Some(ME), 8);
        assert_eq!(guard.on_item_event(&wrong_mode), None);
        let no_owner = equip_packet(SWORD, ItemMode::Equip, loc as u8, None, 8);
        assert_eq!(guard.on_item_event(&no_owner), None);
        let foreign = equip_packet(SWORD, ItemMode::Equip, loc as u8, Some(77), 8);
        assert_eq!(guard.on_item_event(&foreign), None);
        assert_eq!(guard.placement(SWORD), None);
        assert_eq!(guard.equipped(loc), None);
        assert_eq!(guard.pending(), Some(equip));
        assert_eq!(guard.tick(1 + CONFIRM_TIMEOUT_MS).unwrap().outcome, Outcome::TimedOut);
    }

    #[test]
    fn late_cursor_equip_for_the_old_slot_leaves_a_retry_pending() {
        let mut guard = held_item();
        let to = |loc| ItemCommand::EquipCursorItem { item: SWORD, loc };
        let report = |loc: BodyLoc| equip_packet(SWORD, ItemMode::Equip, loc as u8, Some(ME), 8);
        let now = 1 + CONFIRM_TIMEOUT_MS;
        guard.request(to(BodyLoc::LeftArm), 1).unwrap();
        assert_eq!(guard.tick(now).unwrap().outcome, Outcome::TimedOut);
        let next = to(BodyLoc::RightArm);
        guard.request(next, now).unwrap();
        assert_eq!(guard.on_item_event(&report(BodyLoc::LeftArm)), None);
        assert_eq!(guard.equipped(BodyLoc::LeftArm), Some(SWORD));
        assert_eq!(guard.pending(), Some(next));
        assert_eq!(guard.on_item_event(&report(BodyLoc::RightArm)).unwrap().command, next);
        assert_eq!(guard.on_item_event(&report(BodyLoc::LeftArm)), None);
        assert_eq!(guard.equipped(BodyLoc::LeftArm), Some(SWORD), "a complete update still publishes after completion");
    }

    fn body_swap_request() -> (ItemInteraction, ItemCommand) {
        let mut guard = held_item();
        let loc = BodyLoc::RightArm;
        guard.on_item_event(&equip_packet(SHIELD, ItemMode::Equip, loc as u8, Some(ME), 8));
        let swap = ItemCommand::SwapCursorWithBody { item: SWORD, loc };
        guard.request(swap, 1).unwrap();
        (guard, swap)
    }

    #[test]
    fn body_swap_checks_each_reply_in_both_orders() {
        for incoming_first in [true, false] {
            let (mut guard, swap) = body_swap_request();
            let reply = |item, mode, loc| body_packet(0x09, item, mode, loc, Some(ME), 8);
            let incoming_wrong = reply(SWORD, ItemMode::Equip, BodyLoc::LeftArm as u8);
            assert_eq!(guard.on_item_event(&incoming_wrong), None);
            assert_eq!(guard.equipped(BodyLoc::LeftArm), Some(SWORD));
            let short = body_packet(0x09, SHIELD, ItemMode::OnCursor, 0, Some(ME), 6);
            assert_eq!(guard.on_item_event(&short), None);
            assert_eq!(guard.equipped(BodyLoc::RightArm), Some(SHIELD));
            assert_eq!(guard.cursor(), Cursor::Empty);
            let outgoing_wrong = reply(SHIELD, ItemMode::Stored, 0);
            assert_eq!(guard.on_item_event(&outgoing_wrong), None);
            assert_eq!(guard.placement(SHIELD), Some(Placement::Stored { page: None }));

            let incoming = reply(SWORD, ItemMode::Equip, BodyLoc::RightArm as u8);
            let outgoing = reply(SHIELD, ItemMode::OnCursor, 0);
            let (first, last) = if incoming_first { (incoming, outgoing) } else { (outgoing, incoming) };
            assert_eq!(guard.on_item_event(&first), None);
            assert_eq!(guard.on_item_event(&first), None, "duplicate first reply");
            assert_eq!(guard.pending(), Some(swap));
            assert_eq!(guard.on_item_event(&last), Some(Completion { command: swap, outcome: Outcome::Confirmed, cue: Some(SoundCue::Equip) }));
            assert_eq!(guard.on_item_event(&last), None);
            assert_eq!(guard.equipped(BodyLoc::RightArm), Some(SWORD));
            assert_eq!(guard.cursor(), Cursor::Holding(SHIELD));
        }
    }

    #[test]
    fn body_swap_requires_fresh_replies_after_placement_or_owner_loss() {
        let (mut guard, swap) = body_swap_request();
        let incoming = body_packet(0x09, SWORD, ItemMode::Equip, BodyLoc::RightArm as u8, Some(ME), 8);
        let outgoing = body_packet(0x09, SHIELD, ItemMode::OnCursor, 0, Some(ME), 8);

        assert_eq!(guard.on_item_event(&incoming), None);
        assert_eq!(guard.on_unit_removed(SWORD), None);
        let equipped_update = equip_packet(SWORD, ItemMode::Equip, BodyLoc::RightArm as u8, Some(ME), 8);
        assert_eq!(guard.on_item_event(&equipped_update), None, "placement update is not a swap reply");
        assert_eq!(guard.on_item_event(&outgoing), None);
        assert_eq!(guard.pending(), Some(swap));
        let foreign = body_packet(0x09, SHIELD, ItemMode::OnCursor, 0, Some(77), 8);
        assert_eq!(guard.on_item_event(&foreign), None);
        assert_eq!(guard.placement(SHIELD), None);
        let ownerless = body_packet(0x09, SHIELD, ItemMode::OnCursor, 0, None, 8);
        assert_eq!(guard.on_item_event(&ownerless), None);
        assert_eq!(guard.on_item_event(&incoming), None);
        assert_eq!(guard.pending(), Some(swap));
        assert_eq!(guard.on_item_event(&outgoing).unwrap().command, swap);
    }

    #[test]
    fn equip_and_swap_track_both_items() {
        let mut s = session();
        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SWORD, ME));
        s.request(ItemCommand::EquipCursorItem { item: SWORD, loc: BodyLoc::RightArm }, 0).unwrap();
        assert_eq!(s.on_item_event(&equip_packet(SWORD, ItemMode::Equip, BodyLoc::RightArm as u8, Some(ME), 8)).unwrap().cue, Some(SoundCue::Equip));
        assert_eq!((s.cursor(), s.equipped(BodyLoc::RightArm)), (Cursor::Empty, Some(SWORD)));

        // A second weapon on the cursor, swapped with the equipped sword: both 0x9D 9 must arrive.
        s.on_item_event(&ev9c(0x04, SHIELD));
        s.request(ItemCommand::PickUpStoredItem { item: SHIELD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SHIELD, ME));
        let swap = ItemCommand::SwapCursorWithBody { item: SHIELD, loc: BodyLoc::RightArm };
        s.request(swap, 0).unwrap();
        assert_eq!(s.on_item_event(&body_packet(0x09, SWORD, ItemMode::OnCursor, 0, Some(ME), 8)), None, "one of two");
        assert_eq!(s.cursor(), Cursor::Holding(SWORD));
        assert!(s.on_item_event(&body_packet(0x09, SHIELD, ItemMode::Equip, BodyLoc::RightArm as u8, Some(ME), 8)).is_some());
        assert_eq!((s.cursor(), s.equipped(BodyLoc::RightArm)), (Cursor::Holding(SWORD), Some(SHIELD)));

        // Unequip to cursor needs the empty cursor first.
        assert_eq!(s.request(ItemCommand::UnequipToCursor { loc: BodyLoc::RightArm }, 0), Err(Refusal::CursorOccupied));
    }

    #[test]
    fn swap_with_stored_and_use() {
        let mut s = session();
        s.on_item_event(&ev9c(0x04, SHIELD));
        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SWORD, ME));
        s.request(ItemCommand::SwapCursorWithStored { cursor: SWORD, stored: SHIELD, cell: GridCell { x: 1, y: 1 } }, 0).unwrap();
        assert_eq!(s.on_item_event(&ev9c(0x0D, SHIELD)), None);
        assert!(s.on_item_event(&ev9c(0x0D, SWORD)).is_some());
        assert_eq!(s.cursor(), Cursor::Holding(SHIELD));
        assert_eq!(s.placement(SWORD), Some(Placement::Stored { page: None }));

        // The server ignores 0x20 with a cursor item (handler result 0): refused before sending.
        let use_potion = ItemCommand::UseStoredItem { item: POTION, x: 10, y: 10 };
        assert_eq!(s.request(use_potion, 0), Err(Refusal::CursorOccupied));
    }

    /// 0x3E fixture by hand from the 0x3E bit layout (LSB first): GUID 0x99 (flag 0, 8 bits), bit 1,
    /// stat 70, value 4 (flag 0, 8 bits), layer 0 (flag 0, 8 bits) = 37 bits, 5 bytes, size byte 7.
    const TOME_STAT: [u8; 7] = [0x3E, 7, 0x32, 0x1B, 0x41, 0x00, 0x00];

    /// LSB-first bit writer, for the 16/32-bit branches.
    fn stat_packet(item: u32, stat: u16, value: u32) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        let mut put = |v: u32, n: usize| (0..n).for_each(|i| bits.push((v >> i) & 1 == 1));
        let varint = |put: &mut dyn FnMut(u32, usize), v: u32| match v {
            0..=0xFF => { put(0, 1); put(v, 8) }
            0x100..=0xFFFF => { put(1, 1); put(0, 1); put(v, 16) }
            _ => { put(1, 1); put(1, 1); put(v, 32) }
        };
        varint(&mut put, item);
        put(1, 1);
        put(u32::from(stat), 9);
        varint(&mut put, value);
        put(0, 1);
        put(0, 8);
        let mut out = vec![0x3E, 0];
        out.extend(bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |b, (i, &x)| b | (u8::from(x) << i))));
        out[1] = out.len() as u8;
        out
    }

    #[test]
    fn use_reply_layouts() {
        assert_eq!(parse_item_stat(&TOME_STAT), Some(ItemStat { item: POTION, stat: STAT_QUANTITY, value: 4, layer: 0 }));
        assert_eq!(parse_item_stat(&stat_packet(TOME_STAT_ITEM.0, STAT_QUANTITY, 0x1234)), Some(ItemStat { item: TOME_STAT_ITEM, stat: 70, value: 0x1234, layer: 0 }));
        assert_eq!(parse_item_stat(&stat_packet(SWORD.0, 72, 0x10000)), Some(ItemStat { item: SWORD, stat: 72, value: 0x10000, layer: 0 }));
        assert_eq!(parse_item_stat(&TOME_STAT[..5]), None, "shorter than its size byte");
        assert_eq!(parse_use_cursor(&[0x3F, 2, 0x99, 0, 0, 0, 0xDA, 0]), Some((POTION, 2)));
        assert_eq!(parse_use_cursor(&[0x3F, 0xFF, 0x99, 0, 0]), None, "8 bytes");
        assert_eq!(parse_use_done(&[0x7C, 4, 0x99, 0, 0, 0]), Some(POTION));
        assert_eq!(parse_use_done(&[0x7C, 0, 1, 0, 0, 0]), None, "not an item unit");
        assert_eq!((use_reply_len(&TOME_STAT), use_reply_len(&[0x3F]), use_reply_len(&[0x7C]), use_reply_len(&[0x3E])), (Some(7), Some(8), Some(6), None));
        assert_eq!(use_reply_len(&[0x9C, 4]), None);
        assert!(is_use_reply_opcode(0x3E) && is_use_reply_opcode(0x3F) && is_use_reply_opcode(0x7C) && !is_use_reply_opcode(0x9C));
        assert_eq!(UseReply::parse(&TOME_STAT), Some(UseReply::Stat(ItemStat { item: POTION, stat: STAT_QUANTITY, value: 4, layer: 0 })));
        assert_eq!(UseReply::parse(&[0x3F, 0xFF, 0x99, 0, 0, 0, 0xFF, 0xFF]), Some(UseReply::Cursor { item: POTION, cursor: CURSOR_CLEAR }));
        assert_eq!(UseReply::parse(&[0x7C, 1, 0x99, 0, 0, 0]), None, "0x7C of a player unit");
    }
    const TOME_STAT_ITEM: ItemGuid = ItemGuid(0x0000_0123);

    #[test]
    fn cube_open_completes_only_the_matching_stored_use() {
        let mut guard = session();
        let cube = ItemGuid(0x42a);
        guard.on_item_event(&ev9c(0x04, cube));
        let open = ItemCommand::UseStoredItem { item: cube, x: 10, y: 10 };
        guard.request(open, 0).unwrap();
        assert_eq!(guard.on_cube_opened(POTION), None);
        assert_eq!(guard.pending(), Some(open));
        assert_eq!(
            guard.on_cube_opened(cube),
            Some(Completion { command: open, outcome: Outcome::Confirmed, cue: Some(SoundCue::Use) }),
        );
        assert_eq!(guard.pending(), None);
        assert_eq!(guard.placement(cube), Some(Placement::Stored { page: None }));

        let lift = ItemCommand::PickUpStoredItem { item: cube };
        guard.request(lift, 1).unwrap();
        assert_eq!(guard.on_cube_opened(cube), None);
        assert_eq!(guard.on_use_done(cube), None);
        assert_eq!(guard.pending(), Some(lift));
    }

    #[test]
    fn consumed_use_needs_its_removal() {
        let mut s = session();
        let use_potion = ItemCommand::UseStoredItem { item: POTION, x: 10, y: 10 };
        s.request(use_potion, 0).unwrap();
        // An unrelated owned packet for the item does not confirm the use.
        assert_eq!(s.on_item_event(&ev9c(0x04, POTION)), None);
        assert_eq!(s.on_item_event(&ev9d(0x05, SWORD, ME)), None, "another item's removal");
        assert_eq!(s.on_unit_removed(SWORD), None, "another item's unit removal");
        let done = s.on_item_event(&consumed(ev9d(0x05, POTION, ME))).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::Use)));
        assert_eq!(s.placement(POTION), None, "consumed potion is gone");

        // The unit removal alone also ends it (the server removes the item after the 0x9D 5).
        s.on_item_event(&ev9c(0x04, POTION));
        s.request(use_potion, 0).unwrap();
        assert_eq!(s.on_unit_removed(POTION).unwrap().cue, Some(SoundCue::Use));
        assert_eq!(s.pending(), None);
    }

    #[test]
    fn tome_use_waits_for_its_quantity_and_done() {
        let mut s = session();
        let tome = ItemCommand::UseStoredItem { item: POTION, x: 10, y: 10 };
        let quantity = UseReply::parse(&TOME_STAT).unwrap();
        let done = UseReply::parse(&[0x7C, 4, 0x99, 0, 0, 0]).unwrap();
        s.request(tome, 0).unwrap();
        assert_eq!(s.on_use_cursor(POTION, CURSOR_CLEAR), None);
        assert_eq!(s.on_use_reply(&quantity), None);
        assert_eq!(s.request(tome, 1), Err(Refusal::AwaitingConfirmation), "a second click cannot race the first 0x7C");
        assert_eq!(s.on_use_done(SWORD), None);
        let result = s.on_use_reply(&done).unwrap();
        assert_eq!((result.outcome, result.cue), (Outcome::Confirmed, Some(SoundCue::Use)));
        assert_eq!(s.placement(POTION), Some(Placement::Stored { page: None }), "the tome stays");
        assert_eq!(s.on_use_reply(&done), None, "no pending use");

        s.request(tome, 2).unwrap();
        for stat in [
            ItemStat { item: POTION, stat: 72, value: 3, layer: 0 },
            ItemStat { item: SWORD, stat: STAT_QUANTITY, value: 3, layer: 0 },
            ItemStat { item: POTION, stat: STAT_QUANTITY, value: 3, layer: 1 },
        ] {
            assert_eq!(s.on_use_reply(&UseReply::Stat(stat)), None);
        }
        let result = s.on_use_reply(&done).unwrap();
        assert_eq!((result.outcome, result.cue), (Outcome::NotUsed, None), "no matching base quantity");

        s.request(tome, 3).unwrap();
        assert_eq!(s.on_use_reply(&quantity), None);
        assert_eq!(s.tick(3 + CONFIRM_TIMEOUT_MS).unwrap().outcome, Outcome::TimedOut);
        assert_eq!(s.on_use_reply(&done), None, "the timed-out request is gone");
        s.request(tome, 4 + CONFIRM_TIMEOUT_MS).unwrap();
        assert_eq!(s.on_use_reply(&done).unwrap().outcome, Outcome::NotUsed, "the old quantity cannot confirm a new use");
    }

    #[test]
    fn identify_starts_targeting_then_uses_on_the_target() {
        let mut s = session();
        let on_sword = ItemCommand::UseItemOnItem { target: SWORD, used: POTION };
        assert_eq!(s.request(on_sword, 0), Err(Refusal::NotTargeting), "0x27 only while targeting");

        // 0x20 on a targeting scroll: only 0x3F with its icon answers; nothing is used.
        s.request(ItemCommand::UseStoredItem { item: POTION, x: 10, y: 10 }, 0).unwrap();
        assert_eq!(s.on_use_cursor(SWORD, 3), None, "another item's cursor does not end the use");
        let done = s.on_use_cursor(POTION, 3).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, None));
        assert_eq!(s.targeting(), Some(POTION));
        assert_eq!(s.targeting_cursor(), Some(3));

        assert_eq!(s.request(ItemCommand::UseItemOnItem { target: POTION, used: POTION }, 0), Err(Refusal::NotTargeting));
        assert_eq!(s.request(ItemCommand::UseItemOnItem { target: SHIELD, used: POTION }, 0), Err(Refusal::NotStored));
        s.request(on_sword, 0).unwrap();
        let done = s.on_item_event(&consumed(ev9d(0x05, POTION, ME))).unwrap();
        assert_eq!((done.command, done.cue), (on_sword, Some(SoundCue::Use)));
        assert_eq!(s.targeting(), None);

        // A clear for the targeting item ends the targeting only.
        s.on_item_event(&ev9c(0x04, POTION));
        s.on_use_cursor(POTION, 3);
        assert_eq!(s.on_use_cursor(POTION, CURSOR_CLEAR), None);
        assert_eq!(s.targeting(), None);
    }

    #[test]
    fn use_on_item_follows_the_abort_rules() {
        let mut s = session();
        s.on_item_event(&ev9c(0x04, SHIELD));
        s.on_use_cursor(POTION, 3);
        // Equipped targets are accepted (equipped mode).
        let mut e = ev9d(0x06, SHIELD, ME);
        e.mode = Some(ItemMode::Equip);
        e.body_loc = Some(BodyLoc::LeftArm);
        s.on_item_event(&e);
        let on_shield = ItemCommand::UseItemOnItem { target: SHIELD, used: POTION };
        s.request(on_shield, 0).unwrap();
        assert_eq!(s.tick(CONFIRM_TIMEOUT_MS).unwrap().outcome, Outcome::TimedOut);
        assert_eq!(s.targeting(), None, "the server clears targeting at the end of every 0x27");

        // A used item that is not stored would abort the client; any cursor item makes the server ignore it.
        s.on_use_cursor(POTION, 3);
        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SWORD, ME));
        assert_eq!(s.request(on_shield, 0), Err(Refusal::CursorOccupied));
        assert_eq!(s.request(ItemCommand::UseItemOnItem { target: POTION, used: SWORD }, 0), Err(Refusal::CursorOccupied));
    }

    #[test]
    fn refusal_timeout_and_drop() {
        let mut s = session();
        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 100).unwrap();
        assert_eq!(s.tick(100 + CONFIRM_TIMEOUT_MS - 1), None);
        let t = s.tick(100 + CONFIRM_TIMEOUT_MS).unwrap();
        assert_eq!((t.outcome, t.cue), (Outcome::TimedOut, None));
        assert_eq!((s.cursor(), s.placement(SWORD)), (Cursor::Empty, Some(Placement::Stored { page: None })), "state kept");

        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        assert_eq!(s.on_event_message(13), None);
        assert_eq!(s.on_event_message(EVENT_CANT_DO_THAT).unwrap().outcome, Outcome::Refused);

        s.request(ItemCommand::PickUpStoredItem { item: SWORD }, 0).unwrap();
        s.on_item_event(&ev9d(0x05, SWORD, ME));
        s.request(ItemCommand::DropCursorItem { item: SWORD }, 0).unwrap();
        assert_eq!(s.on_item_event(&ev9c(0x02, SWORD)).unwrap().cue, Some(SoundCue::Drop));
        assert_eq!((s.cursor(), s.placement(SWORD)), (Cursor::Empty, None));

        let ground = ItemCommand::PickUpFromGround { item: SWORD, to_cursor: true };
        s.request(ground, 0).unwrap();
        assert_eq!(s.tick(CONFIRM_TIMEOUT_MS), None, "ground pick up waits for the walk");
        assert!(s.on_item_event(&ev9c(0x01, SWORD)).is_some());
        assert_eq!(s.cursor(), Cursor::Holding(SWORD));
    }

    /// The server answers a cursor pickup with 0x9C GroundToCursor only; an automatic pickup equips (0x9D Equip),
    /// belts or bags; a refusal deletes the unit and re-sends it on the ground; an automatic stack or tome merge sends the owned quantity, then removes the unit.
    #[test]
    fn ground_pickup_completes_only_at_the_requested_destination() {
        const GROUND: ItemGuid = ItemGuid(0x0000_00AD);
        let stored = |page: u8| {
            let mut e = ev9c(0x04, GROUND);
            (e.mode, e.page, e.cell) = (Some(ItemMode::Stored), Some(page), Some(GridCell { x: 9, y: 2 }));
            e
        };
        // Cursor request: a bag placement of the same id is not its answer; the cursor reply is.
        let mut s = session();
        let cursor = ItemCommand::PickUpFromGround { item: GROUND, to_cursor: true };
        s.request(cursor, 0).unwrap();
        assert_eq!(s.on_item_event(&stored(0)), None, "a bag placement does not answer a cursor pickup");
        assert_eq!(s.pending(), Some(cursor));
        let mut s = session();
        s.request(cursor, 0).unwrap();
        let mut on_cursor = ev9c(0x01, GROUND);
        on_cursor.mode = Some(ItemMode::OnCursor);
        let done = s.on_item_event(&on_cursor).unwrap();
        assert_eq!((done.outcome, done.cue, s.cursor()), (Outcome::Confirmed, Some(SoundCue::PickUp), Cursor::Holding(GROUND)));

        // Automatic request: the cursor reply is not its answer; the bag, the belt and the body slot are.
        let auto = ItemCommand::PickUpFromGround { item: GROUND, to_cursor: false };
        let mut s = session();
        s.request(auto, 0).unwrap();
        assert_eq!(s.on_item_event(&on_cursor), None, "an automatic pickup never lands on the cursor");
        let mut s = session();
        s.request(auto, 0).unwrap();
        assert_eq!(s.on_item_event(&stored(4)), None, "the stash page is not the automatic destination");
        assert_eq!(s.on_unit_removed(GROUND), None, "the ground unit leaves before its placement");
        let done = s.on_item_event(&stored(0)).unwrap();
        assert_eq!((done.outcome, done.cue, s.placement(GROUND)), (Outcome::Confirmed, Some(SoundCue::PickUp), Some(Placement::Stored { page: Some(0) })));
        let mut s = session();
        s.request(auto, 0).unwrap();
        let mut belt = ev9c(0x0E, GROUND);
        belt.mode = Some(ItemMode::InBelt);
        assert_eq!(s.on_item_event(&belt).unwrap().outcome, Outcome::Confirmed);
        assert_eq!(s.placement(GROUND), Some(Placement::Belt));
        let mut s = session();
        s.request(auto, 0).unwrap();
        let mut equip = ev9d(0x06, GROUND, ME);
        (equip.mode, equip.body_loc) = (Some(ItemMode::Equip), Some(BodyLoc::RightArm));
        let done = s.on_item_event(&equip).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)), "automatic equip into a free body slot");
        assert_eq!(s.equipped(BodyLoc::RightArm), Some(GROUND));
        let mut s = session();
        s.request(auto, 0).unwrap();
        let mut foreign = ev9d(0x06, GROUND, ME + 1);
        (foreign.mode, foreign.body_loc) = (Some(ItemMode::Equip), Some(BodyLoc::RightArm));
        assert_eq!(s.on_item_event(&foreign), None, "another player's equip is not our pickup");

        // Full bag: removal, then the same id back on the ground. Ends without a sequencer cue (the server sound).
        let mut s = session();
        s.request(auto, 0).unwrap();
        assert_eq!(s.on_item_event(&ev9c(0x03, GROUND)), None, "a plain ground refresh during the walk is not a refusal");
        assert_eq!(s.on_unit_removed(GROUND), None);
        let done = s.on_item_event(&ev9c(0x03, GROUND)).unwrap();
        assert_eq!((done.outcome, done.cue, s.placement(GROUND)), (Outcome::Refused, None, None));
        // The next valid pickup goes out at once.
        assert_eq!(s.request(auto, 1), Ok(auto));

        // Automatic merge into an owned stack or tome: quantity first, then the removal.
        let mut s = session();
        s.request(auto, 0).unwrap();
        assert_eq!(s.on_item_stat(&ItemStat { item: POTION, stat: STAT_QUANTITY, value: 12, layer: 0 }), None);
        let done = s.on_unit_removed(GROUND).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)));

        // Scroll/stack merge with `to_cursor: true` (inventory open) and reversed packet order (0x0A removal before
        // 0x3E quantity) both confirm immediately instead of locking the inventory for 10 seconds.
        let to_cursor = ItemCommand::PickUpFromGround { item: GROUND, to_cursor: true };
        let mut s = session();
        s.request(to_cursor, 0).unwrap();
        assert_eq!(s.on_unit_removed_at(GROUND, Some(100)), None);
        let done = s.on_item_stat(&ItemStat { item: POTION, stat: STAT_QUANTITY, value: 13, layer: 0 }).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)));

        // Gold pickup (0x19 / stat 14 gold + 0x0A in either order, for both to_cursor values).
        for cmd in [auto, to_cursor] {
            let mut s = session();
            s.request(cmd, 0).unwrap();
            assert_eq!(s.on_gold_changed(), None);
            let done = s.on_unit_removed_at(GROUND, Some(100)).unwrap();
            assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)));

            let mut s = session();
            s.request(cmd, 0).unwrap();
            assert_eq!(s.on_unit_removed_at(GROUND, Some(100)), None);
            let done = s.on_gold_changed().unwrap();
            assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::PickUp)));
        }

        // Orphaned 0x0A removal (e.g. another player picked up the ground item) clears after GROUND_REMOVED_GRACE_MS.
        let mut s = session();
        s.request(to_cursor, 0).unwrap();
        assert_eq!(s.on_unit_removed_at(GROUND, Some(100)), None);
        assert_eq!(s.tick(100 + GROUND_REMOVED_GRACE_MS - 1), None);
        assert_eq!(s.tick(100 + GROUND_REMOVED_GRACE_MS).unwrap().outcome, Outcome::TimedOut);

        // In-range ground pickup with explicit CONFIRM_TIMEOUT_MS expires in 2 s rather than 10 s.
        let mut s = session();
        s.request_with_timeout(to_cursor, 500, Some(CONFIRM_TIMEOUT_MS)).unwrap();
        assert_eq!(s.tick(500 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(s.tick(500 + CONFIRM_TIMEOUT_MS).unwrap().outcome, Outcome::TimedOut);
    }

    #[test]
    fn decoder_mode_wins_over_the_action() {
        let mut s = session();
        let mut e = ev9c(0x04, SHIELD);
        e.mode = Some(ItemMode::OnCursor);
        s.on_item_event(&e);
        assert_eq!(s.cursor(), Cursor::Holding(SHIELD), "join-time cursor item via the decoder's mode");
        let mut e = ev9d(0x06, SHIELD, ME);
        e.mode = Some(ItemMode::Equip);
        e.body_loc = Some(BodyLoc::LeftArm);
        s.on_item_event(&e);
        assert_eq!((s.cursor(), s.equipped(BodyLoc::LeftArm)), (Cursor::Empty, Some(SHIELD)));
    }

    #[test]
    fn belt_scroll_used_on_an_item() {
        let mut s = session();
        let mut e = ev9c(0x0E, SHIELD);
        e.mode = Some(ItemMode::InBelt);
        s.on_item_event(&e);
        assert_eq!(s.placement(SHIELD), Some(Placement::Belt));
        // After the belt guard's 0x26, 0x3F puts the belt scroll into targeting.
        assert_eq!(s.on_use_cursor(SHIELD, 3), None);
        assert_eq!(s.targeting(), Some(SHIELD));
        let on_sword = ItemCommand::UseItemOnItem { target: SWORD, used: SHIELD };
        s.request(on_sword, 0).unwrap();
        let done = s.on_item_event(&consumed(ev9c(0x0F, SHIELD))).unwrap();
        assert_eq!((done.command, done.cue), (on_sword, Some(SoundCue::Use)));
        assert_eq!(s.targeting(), None);
    }

    fn live(hex: &str) -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    }

    /// A duo trade: B (player 2) moves a chipped amethyst (0x5C)
    /// from its inventory into its own trade grid; A (player 1) sees it as the partner's offer (new id 0x5D).
    #[test]
    fn live_trade_offer_goes_to_page_2_and_the_partner_grid_is_display_only() {
        use d2_items::items::{InvPage, ItemLocation};
        let page_of = |hex: &str| match d2_items::items::decode_item_packet(&live(hex)).unwrap().unwrap().0.item.location {
            Some(ItemLocation::Stored { page, .. }) => page,
            _ => None,
        };
        // B: the amethyst at join, the pick-up (0x19), then the placement into the trade grid (0x18 page 2).
        let joined = "9c0414105c0000001000a0006500707236660702";
        let picked = "9d0519105c00000000020000001000a0006510707236660702";
        let offered = "9c0414105c0000001000a0086500007636660702";
        assert_eq!(page_of(joined), Some(InvPage::Inventory));
        assert_eq!(page_of(offered), Some(InvPage::Trade), "our offer is confirmed with page field 3");
        let amethyst = ItemGuid(0x5C);
        let mut b = ItemInteraction::new();
        b.set_player(2);
        b.on_item_event(&decode_placement(&live(joined)));
        let pick = ItemCommand::PickUpStoredItem { item: amethyst };
        assert_eq!(pick.encode().to_vec(), live("195c000000"));
        b.request(pick, 0).unwrap();
        assert_eq!(b.on_item_event(&decode_placement(&live(picked))).map(|c| c.outcome), Some(Outcome::Confirmed));
        assert_eq!(b.cursor(), Cursor::Holding(amethyst));

        let place = ItemCommand::PlaceCursorItem { item: amethyst, cell: GridCell { x: 0, y: 0 }, page: StoragePage::Trade };
        let wire = live("185c000000000000000000000002000000");
        assert_eq!(ItemCommand::decode(&wire), Some(place));
        assert_eq!(place.encode().to_vec(), wire);
        assert_eq!(b.request(place, 1), Err(Refusal::PageNotOpen), "only while the trade screen is open");
        b.set_open_page(Some(StoragePage::Trade));
        assert_eq!(b.request(place, 1), Ok(place));
        assert_eq!(b.on_item_event(&decode_placement(&live(offered))),
            Some(Completion { command: place, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
        assert_eq!(b.placement(amethyst), Some(Placement::Stored { page: Some(2) }));
        // Our own offer can be taken back while trading, not after the trade screen closed.
        b.set_open_page(None);
        assert_eq!(b.request(pick, 2), Err(Refusal::NotStored));
        b.set_open_page(Some(StoragePage::Trade));
        assert_eq!(b.request(pick, 2), Ok(pick));
        // S2C 0x42 ClearCursor clears a held cursor item without leaving a ghost.
        let mut c = ItemInteraction::new();
        c.set_player(2);
        c.on_item_event(&decode_placement(&live(joined)));
        c.request(pick, 0).unwrap();
        c.on_item_event(&decode_placement(&live(picked)));
        assert_eq!(c.cursor(), Cursor::Holding(amethyst));
        c.on_clear_cursor();
        assert_eq!(c.cursor(), Cursor::Empty);

        // A: the partner's offer arrives in page 1 (field 2) and can never be picked up.
        let theirs = "9c0414105d0000001000a0006500007436660702";
        assert_eq!(page_of(theirs), Some(InvPage::TradeOffer));
        let mut a = ItemInteraction::new();
        a.set_player(1);
        a.set_open_page(Some(StoragePage::Trade));
        a.on_item_event(&decode_placement(&live(theirs)));
        assert_eq!(a.placement(ItemGuid(0x5D)), Some(Placement::Stored { page: Some(1) }));
        assert_eq!(a.request(ItemCommand::PickUpStoredItem { item: ItemGuid(0x5D) }, 0), Err(Refusal::NotStored));
    }
}
