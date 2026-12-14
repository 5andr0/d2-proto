//! 1.14d game-server belt item commands (place, pick up, swap, use, inventory to belt) with a guard that
//! sends a command only for a confirmed local belt item or the confirmed cursor item, after checking what the server
//! checks. No network I/O here: the host writes the returned command on its `Session` stream and feeds the decoded
//! item packets, item unit removals and 0x5A event messages back. Feeding a packet never produces a command; only
//! [`BeltGuard::request`] does, and only for a user input.
//!
//! Server behaviour:
//! - Layouts and sizes: 0x23..0x26 and 0x63 below. A server handler result of 3 or more is an abort; a 1.14d realm game
//!   server ignores it and keeps the client (1.10 dropped it). Every abort path is still checked before sending:
//!
//!   | Command | Size | Checks (result) |
//!   | --- | --- | --- |
//!   | 0x23 cursor item to belt slot | 9 | the item is our cursor item (1); a placement that fails with the item status set aborts (3); a refused slot is silent (0) |
//!   | 0x24 belt item to cursor | 5 | our belt item (1); inventory change allowed (0); empty cursor (2) |
//!   | 0x25 swap cursor and belt item | 9 | our cursor item and our belt item (1); the swap needs a beltable cursor item and stops the server process when that item cannot take the slot, so only 1 x 1 items are swapped |
//!   | 0x26 use belt item | 13 | our belt item (1); an item without items.txt `useable` aborts (3); a cursor item, a player trade or a failed item skill is silent (0) |
//!   | 0x63 inventory item to belt | 5 | our stored item (1); an occupied cursor answers 0x5A event 14 "can't do that" (2); not beltable (2); a page other than 0 aborts (3); no free slot is silent (0) |
//!
//! - Belt slots: slot = column + 4 x row, below 16, only beltable (itemtypes.txt `Beltable` of the item's first
//!   type) 1 x 1 items, and the equipped belt's belts.txt `numboxes` (4 without a belt). 0x63 lets the server
//!   choose the slot (a column holding the same potion type, else the first free bottom slot when items.txt
//!   `autobelt` is set).
//! - Confirmations (server item command flags, sent to the owning client only):
//!
//!   | Command | Item flag | Server packet and action |
//!   | --- | --- | --- |
//!   | 0x23, 0x63 | 0x400 | 0x9C `PutInBelt` 0x0E |
//!   | 0x24 | 0x800 | 0x9C `RemoveFromBelt` 0x0F, the item now on the cursor |
//!   | 0x25 | 0x1000 on both | 0x9C `SwapInBelt` 0x10 for the cursor item and the belt item |
//!   | 0x26 | sent directly | 0x9C `RemoveFromBelt` 0x0F (parameter 0x20) before the item leaves every client |
//!
//!   A 0x26 that does not consume the item: a scroll whose spell waits for a target (identify) only starts
//!   targeting, 0x3F with the item and its spell icon, and stays in the belt; the identify itself is a later 0x27
//!   with that belt item as the used item (`RemoveFromBelt` 0x20, then the removal), sent by `item_commands`. A
//!   failed item spell answers 0x3F clear and 0x7C with the item unchanged. A cursor item or a player trade gets no
//!   answer. Every 0x26 first sends 0x3F clear for any item still targeting, so a clear ends nothing here.
//!
//!   The server moves the items above a removed one down; the moved items are queued for a client update, each an
//!   owned 0x9D action 0x15 with the survivor's new grid x. Each update moves its own item; a consume reply affects
//!   only the item it names. The removal for 0x24 is in cursor mode, the one for 0x26 a flagged belt-mode removal.
//! - Original input (public documentation, the Arreat Summit hireling page
//!   <https://classic.battle.net/diablo2exp/basics/hirelings.shtml>): a belt hotkey or a right-click on a belt
//!   potion while Shift is held gives it to the hireling. The client sends the request with the hireling flag set
//!   and the server decides (expansion game, healing / thawing / antidote potion, else the player uses it). Belt
//!   hotkeys `CfgBelt1`..`CfgBelt4` (default 1-4) use the bottom-row item of their column. A left click picks a
//!   belt item up, puts the cursor item into an empty slot or swaps; a right click uses it; Shift + left click on
//!   an inventory item puts it into the belt (0x63).
//! - Open points:
//!   - The 0x3F / 0x7C replies arrive as `d2gs::WorldEvent::ItemUse` ([`BeltGuard::on_use_reply`]); a host that
//!     does not feed them ends a targeting or failed belt use on the timeout.
//!   - Whether the client sends a placement into an upper cell while the cell below is empty. The clicked
//!     slot is sent; a refused placement is silent.
//!   - Whether the client predicts a full belt for 0x63 (the server's slot choice: a column holding the
//!     same potion type within `numboxes`, else `autobelt` and a free bottom slot). The guard sends; a full belt is a
//!     silent server result and ends on the timeout.
//!   - The use / place sounds (the [`SoundCue`] goes to the audio owner).
//!
//! A refused request (silent server result) produces no packet; the guard ends it on the timeout and keeps the state.

use std::collections::HashMap;
#[cfg(feature = "client")]
use std::io::{self, Write};

#[cfg(feature = "client")]
use crate::item_commands::ItemAction;
use crate::item_commands::{Cursor, ItemGuid, ItemMode, ItemPacketHeader, Outcome, SoundCue};
#[cfg(feature = "client")]
use crate::item_commands::{UseReply, CONFIRM_TIMEOUT_MS, CURSOR_CLEAR, EVENT_CANT_DO_THAT};

/// Belt columns (slot = column + 4 x row).
pub const BELT_COLUMNS: u8 = 4;
/// Belt slots the server accepts (below 16).
pub const BELT_SLOTS: u8 = 16;
/// Boxes every belt has, the default belt included (belts.txt `numboxes` minimum 4).
pub const BOTTOM_ROW_BOXES: u8 = 4;
/// Tighter silent-refusal timeout for `0x63` / `0x26` so a silent server refusal
/// (e.g. non-matching full columns or unconsumable potion) never locks belt drinking and inventory moves for 2 s.
pub const BELT_SILENT_TIMEOUT_MS: u64 = 1_200;

/// A belt slot below 16 (the item packet's grid x of a belt item).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BeltSlot(u8);

impl BeltSlot {
    pub const fn new(slot: u8) -> Option<Self> {
        if slot < BELT_SLOTS { Some(Self(slot)) } else { None }
    }
    /// The bottom-row slot of a hotkey column (0..3).
    pub const fn bottom(column: u8) -> Option<Self> {
        if column < BELT_COLUMNS { Some(Self(column)) } else { None }
    }
    pub const fn get(self) -> u8 {
        self.0
    }
    pub const fn column(self) -> u8 {
        self.0 % BELT_COLUMNS
    }
    /// 0 = the HUD's bottom row.
    pub const fn row(self) -> u8 {
        self.0 / BELT_COLUMNS
    }
}

/// One client -> server belt command (1.14d).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeltCommand {
    /// 0x23: put the cursor item into a belt slot.
    PlaceCursorItem { item: ItemGuid, slot: BeltSlot },
    /// 0x24: take a belt item onto the empty cursor.
    PickUp { item: ItemGuid },
    /// 0x25: swap the cursor item with a belt item (the cursor item takes the belt item's slot).
    SwapCursorItem { cursor: ItemGuid, belt: ItemGuid },
    /// 0x26: use a belt item; `on_merc` = the hireling flag (Shift held).
    Use { item: ItemGuid, on_merc: bool },
    /// 0x63: move a stored inventory item into the belt (the server picks the slot).
    StoredToBelt { item: ItemGuid },
}

/// Exact sizes the 1.14d handlers accept.
pub const fn belt_command_size(opcode: u8) -> Option<usize> {
    Some(match opcode {
        0x23 | 0x25 => 9,
        0x24 | 0x63 => 5,
        0x26 => 13,
        _ => return None,
    })
}

impl BeltCommand {
    pub fn opcode(&self) -> u8 {
        match self {
            Self::PlaceCursorItem { .. } => 0x23,
            Self::PickUp { .. } => 0x24,
            Self::SwapCursorItem { .. } => 0x25,
            Self::Use { .. } => 0x26,
            Self::StoredToBelt { .. } => 0x63,
        }
    }

    /// Wire bytes (little endian, exact handler size). 0x26's last word is written 0 (offset 9, unread by the
    /// handler).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        let words: &[u32] = match *self {
            Self::PlaceCursorItem { item, slot } => &[item.0, slot.0.into()],
            Self::PickUp { item } | Self::StoredToBelt { item } => &[item.0],
            Self::SwapCursorItem { cursor, belt } => &[cursor.0, belt.0],
            Self::Use { item, on_merc } => &[item.0, on_merc.into(), 0],
        };
        let mut b = Vec::with_capacity(1 + 4 * words.len());
        b.push(self.opcode());
        for w in words {
            b.extend(w.to_le_bytes());
        }
        b
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Parses one command (fixtures, an offline host). `None` for another opcode, a wrong size or a slot of 16 or more.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let op = *b.first()?;
        if belt_command_size(op)? != b.len() {
            return None;
        }
        let u = |i: usize| u32::from_le_bytes(b[1 + 4 * i..5 + 4 * i].try_into().unwrap());
        let g = |i: usize| ItemGuid(u(i));
        Some(match op {
            0x23 => Self::PlaceCursorItem { item: g(0), slot: BeltSlot::new(u8::try_from(u(1)).ok()?)? },
            0x24 => Self::PickUp { item: g(0) },
            0x25 => Self::SwapCursorItem { cursor: g(0), belt: g(1) },
            0x26 => Self::Use { item: g(0), on_merc: u(1) != 0 },
            0x63 => Self::StoredToBelt { item: g(0) },
            _ => return None,
        })
    }
}

/// One decoded 0x9C / 0x9D packet as the belt guard reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeltItemEvent {
    pub header: ItemPacketHeader,
    pub removal: crate::item_commands::UseRemoval,
    /// The decoder's item mode; `None` when it could not read it (the action decides then).
    pub mode: Option<ItemMode>,
    /// Grid x of a belt item (mode 2 or store page 5); `None` otherwise or when it was not read.
    pub slot: Option<BeltSlot>,
}

impl BeltItemEvent {
    /// Adapter from the item packet decoder (`d2_items::items`).
    #[cfg(feature = "client")]
    pub fn from_packet(p: &d2_items::items::ItemPacket) -> Self {
        use d2_items::items::{InvPage, ItemLocation};
        let event = crate::item_commands::ItemEvent::from_packet(p);
        let slot = match p.item.location {
            Some(ItemLocation::Stored { x, page, .. }) if event.mode == Some(ItemMode::InBelt) || page == Some(InvPage::Belt) => BeltSlot::new(x),
            _ => None,
        };
        Self { header: event.header, removal: event.use_removal(), mode: event.mode, slot }
    }
}

/// Item facts the host resolves from the installed tables and its confirmed item state. `None` = not known; the
/// guard then sends nothing that depends on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemFacts {
    /// itemtypes.txt `Beltable` of the item's first type (see [`beltable_types`]).
    pub beltable: Option<bool>,
    /// items table `invwidth` x `invheight`.
    pub size: Option<[u8; 2]>,
    /// items table `useable`.
    pub useable: Option<bool>,
    /// The store page of a confirmed stored item of the local player (0 = inventory); `None` when it is not one.
    pub stored_page: Option<u8>,
}

pub trait BeltFacts {
    fn item(&self, item: ItemGuid) -> ItemFacts;
}

impl<F: Fn(ItemGuid) -> ItemFacts> BeltFacts for F {
    fn item(&self, item: ItemGuid) -> ItemFacts {
        self(item)
    }
}

/// What the host knows at the moment of the input.
pub struct BeltContext<'a> {
    /// The confirmed server cursor (`item_commands::ItemInteraction::cursor`, `InventoryActions::cursor`).
    pub cursor: Cursor,
    /// belts.txt `numboxes` of the equipped belt (4 without one); `None` = not known (only the bottom row is used).
    pub boxes: Option<u8>,
    /// Another item request or a weapon swap waits for the server.
    pub other_request_pending: bool,
    pub facts: &'a dyn BeltFacts,
}

/// A user input on the belt. `shown` is the item the window drew in that slot; it must match the confirmed item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeltInput {
    /// `CfgBelt1`..`CfgBelt4` (column 0..3), with Shift held or not.
    Hotkey { column: u8, shift: bool, shown: Option<ItemGuid> },
    /// Left click on a belt cell.
    LeftClick { slot: u8, shown: Option<ItemGuid> },
    /// Right click on a belt cell, with Shift held or not.
    RightClick { slot: u8, shift: bool, shown: Option<ItemGuid> },
    /// Shift + left click on a stored inventory item.
    ShiftLeftClickStored { item: ItemGuid },
}

/// Why nothing was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeltRefusal {
    /// A belt request has no answer yet.
    AwaitingConfirmation,
    /// An item request or a weapon swap has no answer yet.
    OtherRequestPending,
    NoPlayer,
    /// Column 4 or more, slot 16 or more, or a slot at or beyond the belt's box count.
    NoSuchSlot,
    /// A slot above the bottom row while the box count is not known.
    BoxesUnknown,
    /// The window's item differs from the confirmed item of that slot (an empty drawn cell included).
    Stale { shown: Option<ItemGuid>, confirmed: Option<ItemGuid> },
    EmptySlot,
    /// Left click on an empty slot with an empty cursor.
    NothingToDo,
    CursorUnknown,
    CursorOccupied,
    NotBeltable,
    BeltableUnknown,
    NotOneByOne,
    SizeUnknown,
    NotUseable,
    UseableUnknown,
    /// Not a confirmed stored item on the inventory page (0x63 aborts on another page).
    NotInInventory,
    /// Every slot within the equipped belt's `numboxes` is already occupied, so `0x63` would silently fail.
    BeltFull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeltCompletion {
    pub command: BeltCommand,
    pub outcome: Outcome,
    /// Raised on the server's answer only.
    pub cue: Option<SoundCue>,
}

#[cfg(feature = "client")]
#[derive(Clone, Debug)]
struct Pending {
    command: BeltCommand,
    /// Item packets still needed: (item, accepted actions).
    needed: Vec<(ItemGuid, &'static [ItemAction])>,
    /// The belt item's slot at swap request time, whatever order the swap's two packets arrive in.
    slot: Option<BeltSlot>,
    deadline_ms: u64,
}

#[cfg(feature = "client")]
use ItemAction as A;

/// Confirmed local belt contents and the pending belt request. One per game session.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct BeltGuard {
    player: Option<u32>,
    slots: HashMap<BeltSlot, ItemGuid>,
    items: HashMap<ItemGuid, BeltSlot>,
    pending: Option<Pending>,
}

#[cfg(feature = "client")]
impl BeltGuard {
    pub fn new() -> Self {
        Self::default()
    }
    /// The confirmed local player id (`WorldEvent::PlayerAssigned`).
    pub fn set_player(&mut self, unit_id: u32) {
        if self.player.is_some_and(|prior| prior != unit_id) {
            *self = Self::new();
        }
        self.player = Some(unit_id);
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn pending(&self) -> Option<BeltCommand> {
        self.pending.as_ref().map(|p| p.command)
    }
    pub fn item_at(&self, slot: BeltSlot) -> Option<ItemGuid> {
        self.slots.get(&slot).copied()
    }
    pub fn slot_of(&self, item: ItemGuid) -> Option<BeltSlot> {
        self.items.get(&item).copied()
    }
    /// Confirmed belt items by slot.
    pub fn contents(&self) -> Vec<(BeltSlot, ItemGuid)> {
        let mut v: Vec<_> = self.slots.iter().map(|(s, g)| (*s, *g)).collect();
        v.sort();
        v
    }

    fn slot_in_belt(slot: u8, boxes: Option<u8>) -> Result<BeltSlot, BeltRefusal> {
        let slot = BeltSlot::new(slot).ok_or(BeltRefusal::NoSuchSlot)?;
        match boxes {
            Some(n) if slot.0 < n.min(BELT_SLOTS) => Ok(slot),
            Some(_) => Err(BeltRefusal::NoSuchSlot),
            None if slot.0 < BOTTOM_ROW_BOXES => Ok(slot),
            None => Err(BeltRefusal::BoxesUnknown),
        }
    }

    /// The confirmed item of `slot`, which must be the one the window drew there. An empty drawn cell (`None`) must be
    /// confirmed empty too: the window leaves a cell empty for an item it could not resolve (no installed row) or
    /// before its snapshot caught up, and a click there must not pick up or swap an item the user never saw.
    fn confirmed(&self, slot: BeltSlot, shown: Option<ItemGuid>) -> Result<Option<ItemGuid>, BeltRefusal> {
        let confirmed = self.item_at(slot);
        if shown != confirmed {
            return Err(BeltRefusal::Stale { shown, confirmed });
        }
        Ok(confirmed)
    }

    fn cursor_empty(cursor: Cursor) -> Result<(), BeltRefusal> {
        match cursor {
            Cursor::Empty => Ok(()),
            Cursor::Unknown => Err(BeltRefusal::CursorUnknown),
            Cursor::Holding(_) => Err(BeltRefusal::CursorOccupied),
        }
    }

    fn beltable_one_by_one(facts: ItemFacts) -> Result<(), BeltRefusal> {
        match facts.beltable {
            Some(true) => {}
            Some(false) => return Err(BeltRefusal::NotBeltable),
            None => return Err(BeltRefusal::BeltableUnknown),
        }
        match facts.size {
            Some([1, 1]) => Ok(()),
            Some(_) => Err(BeltRefusal::NotOneByOne),
            None => Err(BeltRefusal::SizeUnknown),
        }
    }

    fn use_item(&self, item: Option<ItemGuid>, shift: bool, ctx: &BeltContext<'_>) -> Result<BeltCommand, BeltRefusal> {
        let item = item.ok_or(BeltRefusal::EmptySlot)?;
        Self::cursor_empty(ctx.cursor)?;
        match ctx.facts.item(item).useable {
            Some(true) => Ok(BeltCommand::Use { item, on_merc: shift }),
            Some(false) => Err(BeltRefusal::NotUseable),
            None => Err(BeltRefusal::UseableUnknown),
        }
    }

    fn ready(&self, ctx: &BeltContext<'_>) -> Result<(), BeltRefusal> {
        if self.pending.is_some() {
            return Err(BeltRefusal::AwaitingConfirmation);
        }
        if ctx.other_request_pending {
            return Err(BeltRefusal::OtherRequestPending);
        }
        if self.player.is_none() {
            return Err(BeltRefusal::NoPlayer);
        }
        Ok(())
    }

    /// Validate a displayed bag item and empty belt destination before the inventory owner requests 0x19.
    /// This acquires no belt request. After cursor confirmation the owner must check the same birth and cursor GUID,
    /// then ask `request(LeftClick { shown: None, .. })` against current capacity and occupancy.
    pub fn check_bag_destination(&self, item: ItemGuid, slot: u8, ctx: &BeltContext<'_>) -> Result<(), BeltRefusal> {
        self.ready(ctx)?;
        Self::cursor_empty(ctx.cursor)?;
        let slot = Self::slot_in_belt(slot, ctx.boxes)?;
        self.confirmed(slot, None)?;
        let facts = ctx.facts.item(item);
        if facts.stored_page != Some(0) || self.items.contains_key(&item) {
            return Err(BeltRefusal::NotInInventory);
        }
        Self::beltable_one_by_one(facts)
    }

    /// Plans the command for a user input against the confirmed state. On `Ok` the caller must write exactly the
    /// returned command now; the guard then waits for its answer.
    pub fn request(&mut self, input: BeltInput, ctx: &BeltContext<'_>, now_ms: u64) -> Result<BeltCommand, BeltRefusal> {
        self.request_polished(input, ctx, now_ms, false)
    }

    /// Like [`Self::request`], with an optional fast-polish mode that:
    /// - refuses `Shift+LeftClick` (`0x63`) locally when every slot within `ctx.boxes` is already full (avoiding a
    ///   silent server refusal that would lock belt drinking and inventory actions until timeout);
    /// - bounds `0x63` / `0x26` silent-refusal waits to [`BELT_SILENT_TIMEOUT_MS`] (1.2 s).
    pub fn request_polished(
        &mut self,
        input: BeltInput,
        ctx: &BeltContext<'_>,
        now_ms: u64,
        fast_polish: bool,
    ) -> Result<BeltCommand, BeltRefusal> {
        self.ready(ctx)?;
        let command = match input {
            BeltInput::Hotkey { column, shift, shown } => {
                let slot = BeltSlot::bottom(column).ok_or(BeltRefusal::NoSuchSlot)?;
                let item = self.confirmed(slot, shown)?;
                self.use_item(item, shift, ctx)?
            }
            BeltInput::RightClick { slot, shift, shown } => {
                let slot = Self::slot_in_belt(slot, ctx.boxes)?;
                let item = self.confirmed(slot, shown)?;
                self.use_item(item, shift, ctx)?
            }
            BeltInput::LeftClick { slot, shown } => {
                let slot = Self::slot_in_belt(slot, ctx.boxes)?;
                let belt = self.confirmed(slot, shown)?;
                match (ctx.cursor, belt) {
                    (Cursor::Unknown, _) => return Err(BeltRefusal::CursorUnknown),
                    (Cursor::Empty, Some(item)) => BeltCommand::PickUp { item },
                    (Cursor::Empty, None) => return Err(BeltRefusal::NothingToDo),
                    (Cursor::Holding(cursor), belt) => {
                        Self::beltable_one_by_one(ctx.facts.item(cursor))?;
                        match belt {
                            None => BeltCommand::PlaceCursorItem { item: cursor, slot },
                            Some(belt) => BeltCommand::SwapCursorItem { cursor, belt },
                        }
                    }
                }
            }
            BeltInput::ShiftLeftClickStored { item } => {
                Self::cursor_empty(ctx.cursor)?;
                let facts = ctx.facts.item(item);
                if facts.stored_page != Some(0) || self.items.contains_key(&item) {
                    return Err(BeltRefusal::NotInInventory);
                }
                Self::beltable_one_by_one(facts)?;
                if fast_polish
                    && let Some(boxes) = ctx.boxes
                    && self.slots.len() >= usize::from(boxes.min(BELT_SLOTS))
                {
                    return Err(BeltRefusal::BeltFull);
                }
                BeltCommand::StoredToBelt { item }
            }
        };
        let needed: Vec<(ItemGuid, &'static [ItemAction])> = match command {
            BeltCommand::PlaceCursorItem { item, .. } | BeltCommand::StoredToBelt { item } => vec![(item, &[A::PutInBelt])],
            BeltCommand::PickUp { item } | BeltCommand::Use { item, .. } => vec![(item, &[A::RemoveFromBelt])],
            BeltCommand::SwapCursorItem { cursor, belt } => vec![(cursor, &[A::SwapInBelt]), (belt, &[A::SwapInBelt])],
        };
        let slot = match command {
            BeltCommand::SwapCursorItem { belt, .. } => self.slot_of(belt),
            _ => None,
        };
        let timeout_ms = if fast_polish && matches!(command, BeltCommand::StoredToBelt { .. } | BeltCommand::Use { .. }) {
            BELT_SILENT_TIMEOUT_MS
        } else {
            CONFIRM_TIMEOUT_MS
        };
        self.pending = Some(Pending { command, needed, slot, deadline_ms: now_ms.saturating_add(timeout_ms) });
        Ok(command)
    }

    fn ours(&self, h: &ItemPacketHeader) -> bool {
        match h.opcode {
            0x9D => h.owner.is_some_and(|(t, id)| t == 0 && Some(id) == self.player),
            // Container actions go only to the owner; ground actions go to every client.
            _ => !matches!(h.action, A::AddToGround | A::DropToGround | A::OnGround | A::AddToShop | A::RemoveFromShop),
        }
    }

    fn forget(&mut self, item: ItemGuid) {
        if let Some(slot) = self.items.remove(&item) {
            if self.slots.get(&slot) == Some(&item) {
                self.slots.remove(&slot);
            }
        }
    }

    fn place(&mut self, item: ItemGuid, slot: BeltSlot) {
        self.forget(item);
        if let Some(previous) = self.slots.insert(slot, item) {
            // A compaction move can announce the new occupant first; the previous one waits for its own packet.
            if previous != item && self.items.get(&previous) == Some(&slot) {
                self.items.remove(&previous);
            }
        }
        self.items.insert(item, slot);
    }

    /// The belt slot an owned item is in after this packet, or `None` when it is not (or no longer) in the belt.
    fn belt_slot(&self, e: &BeltItemEvent) -> Option<BeltSlot> {
        let item = e.header.item;
        let pending = self.pending();
        // RemoveFromBelt always takes the item out: a used item's packet still carries mode 2 (sent before removal).
        if e.header.action == A::RemoveFromBelt {
            return None;
        }
        // The requested slot, for a packet whose grid x was not read.
        let requested = match (pending, e.header.action) {
            (Some(BeltCommand::SwapCursorItem { cursor, .. }), A::SwapInBelt) if cursor == item => self.pending.as_ref().and_then(|p| p.slot),
            _ => None,
        };
        match e.mode {
            Some(ItemMode::InBelt) => e.slot.or(requested),
            Some(_) => None,
            None => match e.header.action {
                A::PutInBelt => e.slot.or(requested),
                A::SwapInBelt if matches!(pending, Some(BeltCommand::SwapCursorItem { cursor, .. }) if cursor == item) => e.slot.or(requested),
                // Any other owned packet places the item outside the belt.
                _ => None,
            },
        }
    }

    /// Feed every decoded 0x9C / 0x9D packet. Updates the confirmed belt and returns the completion when the packet
    /// ends the pending request. Never returns a command.
    pub fn on_item_packet(&mut self, event: &BeltItemEvent) -> Option<BeltCompletion> {
        let h = event.header;
        let ours = self.ours(&h);
        if h.action == A::PutInBelt
            && let Some(command @ BeltCommand::PlaceCursorItem { item, slot }) = self.pending()
            && h.item == item
        {
            // Only the decoded server destination can settle a manual placement.
            if ours && event.mode == Some(ItemMode::InBelt) && let Some(actual) = event.slot {
                self.place(item, actual);
                if actual == slot {
                    self.pending = None;
                    return Some(BeltCompletion { command, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) });
                }
            }
            return None;
        }
        use crate::item_commands::UseRemoval;
        if ours && (h.action == A::RemoveFromBelt || event.removal == UseRemoval::MovedToCursor)
            && let Some(command @ BeltCommand::Use { item, .. }) = self.pending()
            && item == h.item
        {
            let (outcome, cue) = match event.removal {
                UseRemoval::Consumed => (Outcome::Confirmed, Some(SoundCue::Use)),
                UseRemoval::MovedToCursor => (Outcome::NotUsed, None),
                UseRemoval::Unresolved => return None,
            };
            self.forget(item);
            self.pending = None;
            return Some(BeltCompletion { command, outcome, cue });
        }
        if ours && event.removal == UseRemoval::Consumed
            && let Some(command @ BeltCommand::PickUp { item }) = self.pending()
            && item == h.item
        {
            self.forget(item);
            self.pending = None;
            return Some(BeltCompletion { command, outcome: Outcome::OwnershipLost, cue: None });
        }
        if h.action == A::RemoveFromBelt && (!ours || (event.removal == UseRemoval::Unresolved
            && self.pending() != Some(BeltCommand::PickUp { item: h.item })))
        {
            return None;
        }
        if ours {
            // Resolve the swap's slots before either item moves.
            match self.belt_slot(event) {
                Some(slot) => self.place(h.item, slot),
                None => self.forget(h.item),
            }
        } else {
            self.forget(h.item); // dropped, or now owned by another unit
        }
        if !ours && h.opcode == 0x9D && h.owner.is_some()
            && let Some(command @ BeltCommand::Use { item, .. }) = self.pending()
            && item == h.item
        {
            self.pending = None;
            return Some(BeltCompletion { command, outcome: Outcome::OwnershipLost, cue: None });
        }
        let p = self.pending.as_mut()?;
        let before = p.needed.len();
        p.needed.retain(|(g, acts)| !(ours && *g == h.item && acts.contains(&h.action)));
        if p.needed.len() == before || !p.needed.is_empty() {
            return None;
        }
        let command = self.pending.take().unwrap().command;
        Some(BeltCompletion { command, outcome: Outcome::Confirmed, cue: Some(cue(command)) })
    }

    /// Feed the server's unit removal of an item (unit type 4). A used belt item that disappears ends a pending use.
    pub fn on_unit_removed(&mut self, item: ItemGuid) -> Option<BeltCompletion> {
        let was_ours = self.items.contains_key(&item);
        self.forget(item);
        match self.pending() {
            Some(command @ BeltCommand::Use { item: used, .. }) if used == item && was_ours => {
                self.pending = None;
                Some(BeltCompletion { command, outcome: Outcome::Confirmed, cue: Some(SoundCue::Use) })
            }
            _ => None,
        }
    }

    /// Feed 0x3F (`item_commands::parse_use_cursor`). An icon for the pending use's item means the item now targets
    /// and stays in the belt: confirmed, no cue (nothing was used). A clear ends nothing.
    pub fn on_use_cursor(&mut self, item: ItemGuid, cursor: u8) -> Option<BeltCompletion> {
        match self.pending() {
            Some(command @ BeltCommand::Use { item: used, .. }) if used == item && cursor != CURSOR_CLEAR && self.items.contains_key(&item) => {
                self.pending = None;
                Some(BeltCompletion { command, outcome: Outcome::Confirmed, cue: None })
            }
            _ => None,
        }
    }

    /// Feed 0x7C (`item_commands::parse_use_done`). While the use of that item is pending it means the item spell
    /// failed and the item stays: `NotUsed`, no cue.
    pub fn on_use_done(&mut self, item: ItemGuid) -> Option<BeltCompletion> {
        match self.pending() {
            Some(command @ BeltCommand::Use { item: used, .. }) if used == item => {
                self.pending = None;
                Some(BeltCompletion { command, outcome: Outcome::NotUsed, cue: None })
            }
            _ => None,
        }
    }

    /// Feed `d2gs::WorldEvent::ItemUse`. A 0x3E stat update is not a belt use reply (no tome goes into the belt).
    pub fn on_use_reply(&mut self, reply: &UseReply) -> Option<BeltCompletion> {
        match *reply {
            UseReply::Cursor { item, cursor } => self.on_use_cursor(item, cursor),
            UseReply::Done(item) => self.on_use_done(item),
            UseReply::Stat(_) => None,
        }
    }

    /// Feed 0x5A event messages (`event_type` = byte 1).
    pub fn on_event_message(&mut self, event_type: u8) -> Option<BeltCompletion> {
        if event_type != EVENT_CANT_DO_THAT {
            return None;
        }
        let command = self.pending.take()?.command;
        Some(BeltCompletion { command, outcome: Outcome::Refused, cue: Some(SoundCue::CantDoThat) })
    }

    /// Ends the pending request without an answer (the command could not be written). Nothing reached the server.
    pub fn cancel(&mut self) -> Option<BeltCommand> {
        self.pending.take().map(|p| p.command)
    }

    /// Call once per frame. Ends a request the server never answered, keeping the confirmed state.
    pub fn tick(&mut self, now_ms: u64) -> Option<BeltCompletion> {
        if self.pending.as_ref().is_some_and(|p| now_ms >= p.deadline_ms) {
            let command = self.pending.take().unwrap().command;
            return Some(BeltCompletion { command, outcome: Outcome::TimedOut, cue: None });
        }
        None
    }

    /// Leaving the game: forget every item and the pending request.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.items.clear();
        self.pending = None;
    }
}

#[cfg(feature = "client")]
fn cue(command: BeltCommand) -> SoundCue {
    match command {
        BeltCommand::PickUp { .. } => SoundCue::PickUp,
        BeltCommand::Use { .. } => SoundCue::Use,
        BeltCommand::PlaceCursorItem { .. } | BeltCommand::SwapCursorItem { .. } | BeltCommand::StoredToBelt { .. } => SoundCue::Place,
    }
}

/// itemtypes.txt `Code` -> `Beltable`, read by header name (any column order). An item is beltable when the row of
/// its first type (items table `type`) has `Beltable` 1 (the server reads the first type only). Rows with
/// an empty code (block markers) are skipped.
pub fn beltable_types(itemtypes_txt: &str) -> Result<HashMap<String, bool>, String> {
    let mut lines = itemtypes_txt.lines();
    let head: Vec<&str> = lines.next().ok_or("itemtypes.txt is empty")?.split('\t').collect();
    let col = |n: &str| head.iter().position(|h| h.trim().eq_ignore_ascii_case(n)).ok_or(format!("itemtypes.txt has no `{n}` column"));
    let (code, beltable) = (col("Code")?, col("Beltable")?);
    let mut out = HashMap::new();
    for line in lines {
        let cells: Vec<&str> = line.split('\t').collect();
        let Some(c) = cells.get(code).map(|c| c.trim()).filter(|c| !c.is_empty()) else { continue };
        let value = cells.get(beltable).map(|v| v.trim()).unwrap_or("");
        // An empty number reads as 0.
        out.insert(c.to_owned(), value.parse::<i64>().unwrap_or(0) != 0);
    }
    Ok(out)
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Fixtures: layouts at the server's accepted sizes, hand-built server headers.
    use super::*;

    const ME: u32 = 1;
    const OTHER: u32 = 2;
    const HP: ItemGuid = ItemGuid(0x0000_0010);
    const MP: ItemGuid = ItemGuid(0x0000_0011);
    const RV: ItemGuid = ItemGuid(0x0000_0012);
    const SWORD: ItemGuid = ItemGuid(0x0000_0020);
    const BOOK: ItemGuid = ItemGuid(0x0000_0021);

    fn slot(s: u8) -> BeltSlot {
        BeltSlot::new(s).unwrap()
    }

    fn header(opcode: u8, action: u8, item: ItemGuid, owner: Option<u32>) -> ItemPacketHeader {
        let length: u8 = (if opcode == 0x9D { 13 } else { 8 }) + 4;
        let mut b = vec![opcode, action, length, 0];
        b.extend(item.0.to_le_bytes());
        if let Some(owner) = owner {
            b.push(0);
            b.extend(owner.to_le_bytes());
        }
        b.extend([0; 4]);
        ItemPacketHeader::parse(&b).unwrap()
    }
    fn ev(action: u8, item: ItemGuid, mode: Option<ItemMode>, s: Option<u8>) -> BeltItemEvent {
        BeltItemEvent { header: header(0x9C, action, item, None), removal: crate::item_commands::UseRemoval::Unresolved, mode, slot: s.map(slot) }
    }
    fn consumed(event: BeltItemEvent) -> BeltItemEvent {
        BeltItemEvent { removal: crate::item_commands::UseRemoval::Consumed, ..event }
    }

    fn in_belt(action: u8, item: ItemGuid, s: u8) -> BeltItemEvent {
        ev(action, item, Some(ItemMode::InBelt), Some(s))
    }

    fn facts(item: ItemGuid) -> ItemFacts {
        match item {
            HP | MP | RV => ItemFacts { beltable: Some(true), size: Some([1, 1]), useable: Some(true), stored_page: None },
            SWORD => ItemFacts { beltable: Some(false), size: Some([1, 3]), useable: Some(false), stored_page: Some(0) },
            _ => ItemFacts::default(),
        }
    }
    fn ctx<'a>(cursor: Cursor, f: &'a dyn BeltFacts) -> BeltContext<'a> {
        BeltContext { cursor, boxes: Some(8), other_request_pending: false, facts: f }
    }
    fn guard() -> BeltGuard {
        let mut g = BeltGuard::new();
        g.set_player(ME);
        // Join inventory: two potions in the bottom row, one above.
        assert_eq!(g.on_item_packet(&in_belt(0x0E, HP, 0)), None);
        assert_eq!(g.on_item_packet(&in_belt(0x0E, MP, 1)), None);
        assert_eq!(g.on_item_packet(&in_belt(0x0E, RV, 4)), None);
        g
    }

    fn use_lifecycle_packet(
        opcode: u8, action: u8, item: ItemGuid, body: Option<(u32, ItemMode)>,
    ) -> d2_items::items::ItemPacket {
        use crate::d2gs::{WorldEvent, decode_world};

        let mut wire = vec![opcode, action, 0, 0];
        wire.extend(item.0.to_le_bytes());
        if opcode == 0x9D {
            wire.push(0);
            wire.extend(ME.to_le_bytes());
        }
        if let Some((flags, mode)) = body {
            let prefix = u64::from(flags) | (101u64 << 32) | ((mode as u64) << 42);
            wire.extend(prefix.to_le_bytes());
        }
        wire[2] = wire.len() as u8;
        let length = wire.len();
        wire.push(0x04);
        let Some((WorldEvent::Item(packet), consumed)) = decode_world(&wire).unwrap() else {
            panic!("item event did not decode");
        };
        assert_eq!(consumed, length);
        assert_eq!(decode_world(&wire[consumed..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
        packet
    }

    #[test]
    fn removal_reply_distinguishes_cursor_pickup_consumption_and_incomplete_evidence() {
        use crate::item_commands::{ItemCommand, ItemEvent, ItemInteraction};
        use d2_items::items::ItemFlags;

        for item_mode in [ItemMode::Stored, ItemMode::InBelt] {
            let belted = item_mode == ItemMode::InBelt;
            let (op, put, remove) = if belted { (0x9C, 0x0E, 0x0F) } else { (0x9D, 0x04, 0x05) };
            for (first, unit_removal, outcome, cue) in [
                (Some((0, ItemMode::OnCursor)), false, Outcome::NotUsed, None),
                (Some((ItemFlags::QUANTITY, ItemMode::OnCursor)), false, Outcome::NotUsed, None),
                (Some((ItemFlags::QUANTITY, item_mode)), false, Outcome::Confirmed, Some(SoundCue::Use)),
                (None, true, Outcome::Confirmed, Some(SoundCue::Use)),
                (Some((0, item_mode)), true, Outcome::Confirmed, Some(SoundCue::Use)),
            ] {
                let mut inv = ItemInteraction::new();
                let mut belt = BeltGuard::new();
                inv.set_player(ME);
                belt.set_player(ME);

                let initial = use_lifecycle_packet(op, put, HP, Some((0, item_mode)));
                assert_eq!(inv.on_item_event(&ItemEvent::from_packet(&initial)), None);
                assert_eq!(belt.on_item_packet(&BeltItemEvent::from_packet(&initial)), None);
                let f = facts;
                let c = ctx(Cursor::Empty, &f);
                if belted {
                    belt.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(HP) }, &c, 0).unwrap();
                } else {
                    inv.request(ItemCommand::UseStoredItem { item: HP, x: 10, y: 10 }, 0).unwrap();
                }

                let packet = use_lifecycle_packet(op, remove, HP, first);
                let bag = inv.on_item_event(&ItemEvent::from_packet(&packet));
                let belt_result = belt.on_item_packet(&BeltItemEvent::from_packet(&packet));
                let got = bag.map(|done| (done.outcome, done.cue))
                    .or(belt_result.map(|done| (done.outcome, done.cue)));
                if unit_removal {
                    assert_eq!(got, None);
                    assert_eq!(inv.pending().is_some(), !belted);
                    assert_eq!(belt.busy(), belted);
                    let bag = inv.on_unit_removed(HP);
                    let belt_result = belt.on_unit_removed(HP);
                    let got = bag.map(|done| (done.outcome, done.cue))
                        .or(belt_result.map(|done| (done.outcome, done.cue)));
                    assert_eq!(got, Some((outcome, cue)));
                } else {
                    assert_eq!(got, Some((outcome, cue)));
                }
                assert_eq!(inv.pending(), None);
                assert!(!belt.busy());
                if outcome == Outcome::NotUsed {
                    assert_eq!(inv.cursor(), Cursor::Holding(HP), "server cursor placement is retained");
                }
                assert_eq!(belt.item_at(slot(0)), None);
                let late = UseReply::Done(HP);
                assert_eq!(inv.on_use_reply(&late), None);
                assert_eq!(belt.on_use_reply(&late), None);
                assert_eq!(inv.on_unit_removed(HP), None, "late duplicate cannot finish twice");
                assert_eq!(belt.on_unit_removed(HP), None, "late duplicate cannot finish twice");
            }
        }
    }

    #[test]
    fn encodes_exact_1_14d_layouts() {
        let cases: [(BeltCommand, Vec<u8>); 5] = [
            (BeltCommand::PlaceCursorItem { item: HP, slot: slot(5) }, vec![0x23, 0x10, 0, 0, 0, 5, 0, 0, 0]),
            (BeltCommand::PickUp { item: HP }, vec![0x24, 0x10, 0, 0, 0]),
            (BeltCommand::SwapCursorItem { cursor: HP, belt: MP }, vec![0x25, 0x10, 0, 0, 0, 0x11, 0, 0, 0]),
            (BeltCommand::Use { item: RV, on_merc: true }, vec![0x26, 0x12, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]),
            (BeltCommand::StoredToBelt { item: MP }, vec![0x63, 0x11, 0, 0, 0]),
        ];
        for (command, bytes) in cases {
            assert_eq!(command.encode(), bytes, "{command:?}");
            assert_eq!(belt_command_size(command.opcode()), Some(bytes.len()));
            assert_eq!(BeltCommand::decode(&bytes), Some(command));
        }
        assert_eq!(BeltCommand::decode(&[0x24, 0x10, 0, 0]), None, "wrong size");
        assert_eq!(BeltCommand::decode(&[0x23, 0x10, 0, 0, 0, 16, 0, 0, 0]), None, "slot 16");
        assert_eq!(BeltCommand::decode(&[0x20, 0, 0, 0, 0]), None, "not a belt command");
        assert_eq!((slot(9).column(), slot(9).row()), (1, 2));
        assert_eq!((BeltSlot::new(16), BeltSlot::bottom(4)), (None, None));
    }

    #[test]
    fn hotkey_uses_the_confirmed_bottom_item_and_waits_for_the_server() {
        let mut g = guard();
        let f = facts;
        let c = ctx(Cursor::Empty, &f);
        let sent = g.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(HP) }, &c, 0);
        assert_eq!(sent, Ok(BeltCommand::Use { item: HP, on_merc: false }));
        assert_eq!(g.request(BeltInput::Hotkey { column: 1, shift: true, shown: Some(MP) }, &c, 1), Err(BeltRefusal::AwaitingConfirmation));
        // The answer: RemoveFromBelt still carrying mode 2, then the unit removal.
        let done = g.on_item_packet(&consumed(in_belt(0x0F, HP, 0))).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, Some(SoundCue::Use)));
        assert_eq!(g.item_at(slot(0)), None, "RemoveFromBelt takes the item out");
        assert_eq!(g.on_unit_removed(HP), None);
        // Compaction: the rejuvenation potion moves down into the bottom row.
        assert_eq!(g.on_item_packet(&in_belt(0x0E, RV, 0)), None);
        assert_eq!(g.contents(), [(slot(0), RV), (slot(1), MP)]);
        // Shift: the hireling flag; the server decides who drinks.
        assert_eq!(g.request(BeltInput::Hotkey { column: 1, shift: true, shown: Some(MP) }, &c, 10), Ok(BeltCommand::Use { item: MP, on_merc: true }));
        // A use answered by the unit removal alone also ends.
        let done = g.on_unit_removed(MP).unwrap();
        assert_eq!(done.command, BeltCommand::Use { item: MP, on_merc: true });
        assert!(!g.busy());
    }

    #[test]
    fn refusals_follow_the_server_checks() {
        let mut g = guard();
        let unknown = |_: ItemGuid| ItemFacts::default();
        let f = facts;
        let empty = ctx(Cursor::Empty, &f);
        let use0 = BeltInput::Hotkey { column: 0, shift: false, shown: Some(HP) };
        // 0x26 aborts for an item without `useable`: unknown is refused.
        assert_eq!(g.request(use0, &ctx(Cursor::Empty, &unknown), 0), Err(BeltRefusal::UseableUnknown));
        assert_eq!(g.request(use0, &ctx(Cursor::Holding(SWORD), &f), 0), Err(BeltRefusal::CursorOccupied));
        assert_eq!(g.request(use0, &ctx(Cursor::Unknown, &f), 0), Err(BeltRefusal::CursorUnknown));
        assert_eq!(g.request(BeltInput::Hotkey { column: 2, shift: false, shown: None }, &empty, 0), Err(BeltRefusal::EmptySlot));
        assert_eq!(g.request(BeltInput::Hotkey { column: 4, shift: false, shown: None }, &empty, 0), Err(BeltRefusal::NoSuchSlot));
        assert_eq!(
            g.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(MP) }, &empty, 0),
            Err(BeltRefusal::Stale { shown: Some(MP), confirmed: Some(HP) })
        );
        // Box count: slot 8 is beyond an 8-box belt; above the bottom row needs a known count.
        assert_eq!(g.request(BeltInput::RightClick { slot: 8, shift: false, shown: None }, &empty, 0), Err(BeltRefusal::NoSuchSlot));
        let no_boxes = BeltContext { boxes: None, ..ctx(Cursor::Empty, &f) };
        assert_eq!(g.request(BeltInput::RightClick { slot: 4, shift: false, shown: Some(RV) }, &no_boxes, 0), Err(BeltRefusal::BoxesUnknown));
        // Another item request or a weapon swap waits: nothing is sent.
        let busy = BeltContext { other_request_pending: true, ..ctx(Cursor::Empty, &f) };
        assert_eq!(g.request(use0, &busy, 0), Err(BeltRefusal::OtherRequestPending));
        // A sword on the cursor never goes into the belt.
        let sword = ctx(Cursor::Holding(SWORD), &f);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 2, shown: None }, &sword, 0), Err(BeltRefusal::NotBeltable));
        assert_eq!(g.request(BeltInput::LeftClick { slot: 2, shown: None }, &empty, 0), Err(BeltRefusal::NothingToDo));
        // 0x63: only a confirmed stored inventory item (another page aborts), empty cursor, beltable.
        assert_eq!(g.request(BeltInput::ShiftLeftClickStored { item: BOOK }, &empty, 0), Err(BeltRefusal::NotInInventory));
        assert_eq!(g.request(BeltInput::ShiftLeftClickStored { item: SWORD }, &empty, 0), Err(BeltRefusal::NotBeltable));
        assert_eq!(g.request(BeltInput::ShiftLeftClickStored { item: HP }, &empty, 0), Err(BeltRefusal::NotInInventory), "already in the belt");
        let mut none = BeltGuard::new();
        assert_eq!(none.request(use0, &empty, 0), Err(BeltRefusal::NoPlayer));
        assert!(!g.busy(), "no refusal leaves a pending request");
    }

    #[test]
    fn left_click_picks_up_places_and_swaps() {
        let mut g = guard();
        let f = facts;
        // Pick up the mana potion.
        assert_eq!(g.request(BeltInput::LeftClick { slot: 1, shown: Some(MP) }, &ctx(Cursor::Empty, &f), 0), Ok(BeltCommand::PickUp { item: MP }));
        let done = g.on_item_packet(&ev(0x0F, MP, Some(ItemMode::OnCursor), None)).unwrap();
        assert_eq!(done.cue, Some(SoundCue::PickUp));
        assert_eq!(g.slot_of(MP), None);
        // Place it into an empty popped cell on the server's decoded slot.
        let held = ctx(Cursor::Holding(MP), &f);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 5, shown: None }, &held, 10), Ok(BeltCommand::PlaceCursorItem { item: MP, slot: slot(5) }));
        let done = g.on_item_packet(&in_belt(0x0E, MP, 5)).unwrap();
        assert_eq!((done.cue, g.slot_of(MP)), (Some(SoundCue::Place), Some(slot(5))));
        // Swap a cursor rejuvenation potion with the health potion: both packets are needed.
        let rv_held = ctx(Cursor::Holding(RV), &f);
        g.forget(RV);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 0, shown: Some(HP) }, &rv_held, 30), Ok(BeltCommand::SwapCursorItem { cursor: RV, belt: HP }));
        assert_eq!(g.on_item_packet(&ev(0x10, RV, None, None)), None, "the belt item's packet is still needed");
        assert_eq!(g.slot_of(RV), Some(slot(0)), "the cursor item takes the belt item's slot");
        let done = g.on_item_packet(&ev(0x10, HP, Some(ItemMode::OnCursor), None)).unwrap();
        assert_eq!(done.command, BeltCommand::SwapCursorItem { cursor: RV, belt: HP });
        assert_eq!((g.item_at(slot(0)), g.slot_of(HP)), (Some(RV), None));
        // The other order, without a grid x: the slot recorded at request time still places the cursor item.
        g.forget(MP);
        let mp_held = ctx(Cursor::Holding(MP), &f);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 0, shown: Some(RV) }, &mp_held, 40), Ok(BeltCommand::SwapCursorItem { cursor: MP, belt: RV }));
        assert_eq!(g.on_item_packet(&ev(0x10, RV, Some(ItemMode::OnCursor), None)), None);
        assert!(g.on_item_packet(&ev(0x10, MP, None, None)).is_some());
        assert_eq!((g.item_at(slot(0)), g.slot_of(RV)), (Some(MP), None));
    }

    #[test]
    fn manual_place_requires_an_owned_exact_belt_receipt() {
        let mut g = guard();
        g.forget(MP);
        let held = ctx(Cursor::Holding(MP), &facts);
        let command = g.request(BeltInput::LeftClick { slot: 5, shown: None }, &held, 0).unwrap();
        let partial = ev(0x0E, MP, None, None);
        assert_eq!(g.on_item_packet(&partial), None);
        assert_eq!(g.slot_of(MP), None);
        let foreign = BeltItemEvent { header: header(0x9d, 0x0e, MP, Some(99)), ..in_belt(0x0e, MP, 5) };
        assert_eq!(g.on_item_packet(&foreign), None);
        assert_eq!(g.slot_of(MP), None);
        assert_eq!(g.on_item_packet(&in_belt(0x0e, MP, 6)), None);
        assert_eq!(g.slot_of(MP), Some(slot(6)));
        assert!(g.busy());
        assert_eq!(g.on_item_packet(&partial), None);
        assert_eq!(g.slot_of(MP), Some(slot(6)));
        let receipt = in_belt(0x0e, MP, 5);
        assert_eq!(g.on_item_packet(&receipt), Some(BeltCompletion { command, outcome: Outcome::Confirmed, cue: Some(SoundCue::Place) }));
        assert_eq!(g.slot_of(MP), Some(slot(5)));
        assert_eq!(g.on_item_packet(&receipt), None);
    }

    #[test]
    fn bag_destination_uses_installed_facts_empty_slot_and_current_cursor() {
        let mut g = guard();
        let from_bag = |item| {
            if item == BOOK {
                ItemFacts { size: Some([1, 1]), beltable: Some(true), stored_page: Some(0), useable: Some(true) }
            } else {
                facts(item)
            }
        };
        let empty = ctx(Cursor::Empty, &from_bag);
        assert_eq!(g.check_bag_destination(BOOK, 5, &empty), Ok(()));
        assert!(!g.busy());
        assert!(matches!(g.check_bag_destination(BOOK, 1, &empty), Err(BeltRefusal::Stale { .. })));
        assert_eq!(g.check_bag_destination(BOOK, 8, &empty), Err(BeltRefusal::NoSuchSlot));
        assert_eq!(g.check_bag_destination(BOOK, 5, &ctx(Cursor::Holding(MP), &from_bag)), Err(BeltRefusal::CursorOccupied));
        assert_eq!(g.check_bag_destination(MP, 5, &empty), Err(BeltRefusal::NotInInventory));
        let held = ctx(Cursor::Holding(BOOK), &from_bag);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 5, shown: None }, &held, 1),
                   Ok(BeltCommand::PlaceCursorItem { item: BOOK, slot: slot(5) }));
        assert!(g.on_item_packet(&in_belt(0x0e, BOOK, 5)).is_some());
        assert_eq!(g.item_at(slot(5)), Some(BOOK));
    }

    #[test]
    fn unsolicited_packets_update_the_belt_but_never_send() {
        let mut g = guard();
        // A ground pick up that the server put straight into the belt.
        assert_eq!(g.on_item_packet(&in_belt(0x0E, BOOK, 2)), None);
        assert_eq!(g.item_at(slot(2)), Some(BOOK));
        assert!(!g.busy());
        // Another player's item announced with an owner is not ours; a known item now owned by someone else is forgotten.
        let theirs = BeltItemEvent { header: header(0x9D, 0x06, HP, Some(OTHER)), removal: crate::item_commands::UseRemoval::Unresolved, mode: Some(ItemMode::Equip), slot: None };
        assert_eq!(g.on_item_packet(&theirs), None);
        assert_eq!(g.slot_of(HP), None);
        // Our item dropped to the ground leaves the belt.
        assert_eq!(g.on_item_packet(&ev(0x02, MP, Some(ItemMode::OnGround), None)), None);
        assert_eq!(g.slot_of(MP), None);
        // Compaction announced out of order: the new occupant first.
        assert_eq!(g.on_item_packet(&in_belt(0x0E, BOOK, 4)), None);
        assert_eq!((g.item_at(slot(4)), g.slot_of(RV)), (Some(BOOK), None));
        assert_eq!(g.on_item_packet(&in_belt(0x0E, RV, 0)), None);
        assert_eq!(g.contents(), [(slot(0), RV), (slot(4), BOOK)]);
    }

    #[test]
    fn stored_to_belt_refusal_and_timeout() {
        let mut g = guard();
        let stored = |item: ItemGuid| ItemFacts { stored_page: Some(0), ..facts(item) };
        g.forget(MP);
        let c = ctx(Cursor::Empty, &stored);
        assert_eq!(g.request(BeltInput::ShiftLeftClickStored { item: MP }, &c, 0), Ok(BeltCommand::StoredToBelt { item: MP }));
        let done = g.on_item_packet(&in_belt(0x0E, MP, 1)).unwrap();
        assert_eq!((done.outcome, g.slot_of(MP)), (Outcome::Confirmed, Some(slot(1))));
        // 0x5A event 14 (can't do that) refuses.
        assert_eq!(g.request(BeltInput::RightClick { slot: 4, shift: false, shown: Some(RV) }, &c, 10), Ok(BeltCommand::Use { item: RV, on_merc: false }));
        let done = g.on_event_message(EVENT_CANT_DO_THAT).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Refused, Some(SoundCue::CantDoThat)));
        assert_eq!(g.slot_of(RV), Some(slot(4)), "a refusal keeps the state");
        // Silence: the timeout ends it.
        assert!(g.request(BeltInput::RightClick { slot: 4, shift: false, shown: Some(RV) }, &c, 20).is_ok());
        assert_eq!(g.tick(20 + CONFIRM_TIMEOUT_MS - 1), None);
        let done = g.tick(20 + CONFIRM_TIMEOUT_MS).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::TimedOut, None));
        // A failed write cancels; nothing reached the server.
        assert!(g.request(BeltInput::RightClick { slot: 4, shift: false, shown: Some(RV) }, &c, 30).is_ok());
        assert_eq!(g.cancel(), Some(BeltCommand::Use { item: RV, on_merc: false }));
        assert!(!g.busy());
    }

    /// A cell the window drew empty while the guard has a confirmed item there (an undrawn item, or a snapshot that
    /// had not caught up): neither a pickup nor a swap goes out. The confirmed empty cell still takes the cursor item.
    #[test]
    fn an_empty_drawn_cell_must_be_confirmed_empty() {
        let mut g = guard();
        let f = facts;
        let empty = ctx(Cursor::Empty, &f);
        let stale = Err(BeltRefusal::Stale { shown: None, confirmed: Some(MP) });
        assert_eq!(g.request(BeltInput::LeftClick { slot: 1, shown: None }, &empty, 0), stale, "no unseen pickup");
        g.forget(RV);
        let held = ctx(Cursor::Holding(RV), &f);
        assert_eq!(g.request(BeltInput::LeftClick { slot: 1, shown: None }, &held, 0), stale, "no unseen swap");
        assert_eq!(g.request(BeltInput::RightClick { slot: 4, shift: false, shown: None }, &empty, 0), Err(BeltRefusal::EmptySlot));
        assert!(!g.busy());
        assert_eq!(g.request(BeltInput::LeftClick { slot: 2, shown: None }, &held, 0), Ok(BeltCommand::PlaceCursorItem { item: RV, slot: slot(2) }));
    }

    #[test]
    fn beltable_types_reads_columns_by_name() {
        let txt = "ItemType\tCode\tEquiv1\tBeltable\nHealing Potion\thpot\tpoti\t1\nSword\tswor\tmele\t\n\t\t\t\nKey\tkey\tmisc\t0\n";
        let t = beltable_types(txt).unwrap();
        assert_eq!((t.get("hpot"), t.get("swor"), t.get("key"), t.len()), (Some(&true), Some(&false), Some(&false), 3));
        assert!(beltable_types("ItemType\tCode\n").is_err());
    }

    #[test]
    fn targeting_or_failed_belt_use_keeps_the_item() {
        let mut g = guard();
        let f = facts;
        let c = ctx(Cursor::Empty, &f);
        // An identify scroll in the belt: 0x26 only starts targeting (0x3F with its icon); the item stays.
        g.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(HP) }, &c, 0).unwrap();
        assert_eq!(g.on_use_cursor(HP, CURSOR_CLEAR), None, "every 0x26 first clears old targeting");
        assert_eq!(g.on_use_cursor(MP, 3), None, "another item");
        let done = g.on_use_cursor(HP, 3).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::Confirmed, None));
        assert_eq!(g.item_at(slot(0)), Some(HP), "the scroll stays in the belt");
        // A failed item spell: 0x7C, item unchanged, no cue.
        g.request(BeltInput::Hotkey { column: 1, shift: false, shown: Some(MP) }, &c, 1).unwrap();
        assert_eq!(g.on_use_done(HP), None);
        assert_eq!(g.on_use_reply(&UseReply::Stat(crate::item_commands::ItemStat { item: MP, stat: 70, value: 1, layer: 0 })), None);
        let done = g.on_use_reply(&UseReply::Done(MP)).unwrap();
        assert_eq!((done.outcome, done.cue), (Outcome::NotUsed, None));
        assert_eq!(g.item_at(slot(1)), Some(MP));
        assert_eq!(g.on_use_done(MP), None, "nothing pending");
    }

    #[test]
    fn explicit_owner_change_ends_bag_and_belt_uses_before_late_guid_replies() {
        use crate::item_commands::{ItemCommand, ItemEvent, ItemInteraction, ItemStat, STAT_QUANTITY};

        let all = |_: ItemGuid| ItemFacts { useable: Some(true), ..ItemFacts::default() };
        let mut inv = ItemInteraction::new();
        let mut belt = BeltGuard::new();
        inv.set_player(ME);
        belt.set_player(ME);
        let spread = |inv: &mut ItemInteraction, belt: &mut BeltGuard, header, mode, slot| {
            let bag = inv.on_item_event(&ItemEvent { header, flags: None, mode, body_loc: None, page: None, cell: None });
            let belt = belt.on_item_packet(&BeltItemEvent { header, removal: crate::item_commands::UseRemoval::Unresolved, mode, slot });
            (bag, belt)
        };
        for (item, mode, at) in [(BOOK, ItemMode::Stored, None), (HP, ItemMode::InBelt, Some(slot(0))), (MP, ItemMode::InBelt, Some(slot(1)))] {
            assert_eq!(spread(&mut inv, &mut belt, header(0x9D, 0x04, item, Some(ME)), Some(mode), at), (None, None));
        }

        let tome = ItemCommand::UseStoredItem { item: BOOK, x: 10, y: 10 };
        inv.request(tome, 0).unwrap();
        let quantity = UseReply::Stat(ItemStat { item: BOOK, stat: STAT_QUANTITY, value: 2, layer: 0 });
        assert!(inv.on_use_reply(&quantity).is_none());
        assert_eq!(spread(&mut inv, &mut belt, header(0x9D, 0x15, BOOK, Some(ME)), Some(ItemMode::Stored), None), (None, None));
        assert_eq!(spread(&mut inv, &mut belt, header(0x9D, 0x15, SWORD, Some(OTHER)), Some(ItemMode::Stored), None), (None, None));
        assert_eq!(inv.pending(), Some(tome));
        let (bag_done, belt_done) = spread(&mut inv, &mut belt, header(0x9D, 0x15, BOOK, Some(OTHER)), Some(ItemMode::Stored), None);
        let bag_done = bag_done.unwrap();
        assert_eq!((bag_done.command, bag_done.outcome, bag_done.cue), (tome, Outcome::OwnershipLost, None));
        assert!(belt_done.is_none());
        assert!(inv.placement(BOOK).is_none());
        for reply in [quantity, UseReply::Cursor { item: BOOK, cursor: 3 }, UseReply::Done(BOOK)] {
            assert!(inv.on_use_reply(&reply).is_none());
            assert!(belt.on_use_reply(&reply).is_none());
        }
        assert!(inv.pending().is_none() && inv.targeting().is_none());

        let ctx = ctx(Cursor::Empty, &all);
        let usable = |column, item| BeltInput::Hotkey { column, shift: false, shown: Some(item) };
        let drink = belt.request(usable(0, HP), &ctx, 1).unwrap();
        let (_, done) = spread(&mut inv, &mut belt, header(0x9D, 0x15, HP, Some(ME)), Some(ItemMode::InBelt), Some(slot(0)));
        assert!(done.is_none() && belt.busy());
        let (bag_done, done) = spread(&mut inv, &mut belt, header(0x9D, 0x15, HP, Some(OTHER)), Some(ItemMode::InBelt), Some(slot(0)));
        assert!(bag_done.is_none());
        let done = done.unwrap();
        assert_eq!((done.command, done.outcome, done.cue), (drink, Outcome::OwnershipLost, None));
        assert_eq!(belt.item_at(slot(0)), None);
        assert!(!belt.busy());

        let next = belt.request(usable(1, MP), &ctx, 2).unwrap();
        assert!(belt.on_use_reply(&UseReply::Done(HP)).is_none());
        assert!(belt.on_unit_removed(HP).is_none());
        assert_eq!(belt.pending(), Some(next));
        let done = belt.on_item_packet(&consumed(ev(0x0F, MP, Some(ItemMode::InBelt), Some(1)))).unwrap();
        assert_eq!((done.command, done.outcome), (next, Outcome::Confirmed));
    }

    /// Use correlation: the server answers reach both guards in the order `play.rs` feeds them (belt guard first,
    /// then the inventory sequencer's `ItemInteraction`). Every normal use ends in exactly one `Use` completion (its
    /// cue already played at dispatch; `item_sounds` does not replay it). A belt compaction moves each item above
    /// the used one down under its own GUID with 0x9D `UpdateStats`, which neither ends nor starts a request. A tome
    /// stays pending from the 0x3E quantity through its 0x7C. A 0x7C without a matching quantity ends `NotUsed`
    /// without a cue.
    #[test]
    fn use_answers_end_one_request_once_across_both_guards() {
        use crate::item_commands::{Completion, ItemCommand, ItemEvent, ItemInteraction, ItemStat, Placement, STAT_QUANTITY};
        const UPPER: ItemGuid = ItemGuid(0x0000_0013);
        const TOME: ItemGuid = ItemGuid(0x0000_0030);
        const BAG_HP: ItemGuid = ItemGuid(0x0000_0031);
        struct Both {
            inv: ItemInteraction,
            belt: BeltGuard,
            done: Vec<(Outcome, Option<SoundCue>)>,
        }
        impl Both {
            fn keep(&mut self, belt: Option<BeltCompletion>, inv: Option<Completion>) {
                self.done.extend(belt.map(|d| (d.outcome, d.cue)));
                self.done.extend(inv.map(|d| (d.outcome, d.cue)));
            }
            fn packet(&mut self, opcode: u8, action: u8, item: ItemGuid, mode: Option<ItemMode>, s: Option<u8>) {
                let header = header(opcode, action, item, (opcode == 0x9D).then_some(ME));
                let flags = match (opcode, action) {
                    (0x9C, 0x0F) | (0x9D, 0x05) => Some(d2_items::items::ItemFlags(d2_items::items::ItemFlags::REMOVED_FROM_CONTAINER)),
                    _ => None,
                };
                let mode = match (opcode, action, mode) {
                    (0x9D, 0x05, None) => Some(ItemMode::Stored),
                    _ => mode,
                };
                let event = ItemEvent {
                    header, flags, mode, body_loc: None, page: None,
                    cell: flags.map(|_| crate::item_commands::GridCell { x: s.unwrap_or(0).into(), y: 0 }),
                };
                let belt = self.belt.on_item_packet(&BeltItemEvent { header, removal: event.use_removal(), mode, slot: s.map(slot) });
                let inv = self.inv.on_item_event(&event);
                self.keep(belt, inv);
            }
            fn removed(&mut self, item: ItemGuid) {
                let belt = self.belt.on_unit_removed(item);
                let inv = self.inv.on_unit_removed(item);
                self.keep(belt, inv);
            }
            fn reply(&mut self, reply: UseReply) {
                let belt = self.belt.on_use_reply(&reply);
                let inv = self.inv.on_use_reply(&reply);
                self.keep(belt, inv);
            }
            fn take(&mut self) -> Vec<(Outcome, Option<SoundCue>)> {
                std::mem::take(&mut self.done)
            }
        }
        let useable = |_: ItemGuid| ItemFacts { beltable: Some(true), size: Some([1, 1]), useable: Some(true), stored_page: None };
        let c = ctx(Cursor::Empty, &useable);
        let mut b = Both { inv: ItemInteraction::new(), belt: BeltGuard::new(), done: Vec::new() };
        b.inv.set_player(ME);
        b.belt.set_player(ME);
        // Column 0 holds HP, RV and UPPER from the bottom up; MP is in column 1; a tome and a potion in the bag.
        for (item, s) in [(HP, 0), (MP, 1), (RV, 4), (UPPER, 8)] {
            b.packet(0x9C, 0x0E, item, Some(ItemMode::InBelt), Some(s));
        }
        for item in [TOME, BAG_HP] {
            b.packet(0x9C, 0x04, item, Some(ItemMode::Stored), None);
        }
        assert_eq!(b.take(), []);
        let one_use = vec![(Outcome::Confirmed, Some(SoundCue::Use))];

        // Belt use: 0x3F clear, RemoveFromBelt (still mode 2), the unit removal, then the compaction moves.
        let sent = b.belt.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(HP) }, &c, 0);
        assert_eq!(sent, Ok(BeltCommand::Use { item: HP, on_merc: false }));
        b.reply(UseReply::Cursor { item: HP, cursor: CURSOR_CLEAR });
        b.packet(0x9C, 0x0F, HP, Some(ItemMode::InBelt), Some(0));
        b.removed(HP);
        b.packet(0x9D, 0x15, RV, Some(ItemMode::InBelt), Some(0));
        b.packet(0x9D, 0x15, UPPER, Some(ItemMode::InBelt), Some(4));
        assert_eq!(b.take(), one_use, "one confirmation; the compaction moves end nothing");
        assert_eq!(b.belt.contents(), [(slot(0), RV), (slot(1), MP), (slot(4), UPPER)]);
        assert_eq!((b.inv.placement(HP), b.inv.placement(RV)), (None, Some(Placement::Belt)));

        // The replacement in the used cell is usable at once under its own GUID. A compaction move that announces
        // the next occupant before the used item's RemoveFromBelt still leaves one confirmation.
        let sent = b.belt.request(BeltInput::Hotkey { column: 0, shift: false, shown: Some(RV) }, &c, 1);
        assert_eq!(sent, Ok(BeltCommand::Use { item: RV, on_merc: false }));
        b.packet(0x9D, 0x15, UPPER, Some(ItemMode::InBelt), Some(0));
        assert!(b.belt.busy(), "another item's move is not the use's answer");
        b.packet(0x9C, 0x0F, RV, Some(ItemMode::InBelt), Some(0));
        b.removed(RV);
        assert_eq!(b.take(), one_use);
        assert_eq!(b.belt.contents(), [(slot(0), UPPER), (slot(1), MP)]);

        // Tome: the quantity updates first. The same tome cannot start another use before the matching 0x7C.
        let tome = ItemCommand::UseStoredItem { item: TOME, x: 10, y: 10 };
        b.inv.request(tome, 2).unwrap();
        b.reply(UseReply::Cursor { item: TOME, cursor: CURSOR_CLEAR });
        b.reply(UseReply::Stat(ItemStat { item: TOME, stat: STAT_QUANTITY, value: 0, layer: 0 }));
        assert_eq!(b.take(), []);
        assert_eq!(b.inv.request(tome, 3), Err(crate::item_commands::Refusal::AwaitingConfirmation));
        b.reply(UseReply::Done(TOME));
        assert_eq!(b.take(), one_use);
        b.inv.request(tome, 4).unwrap();
        b.reply(UseReply::Cursor { item: TOME, cursor: CURSOR_CLEAR });
        b.reply(UseReply::Done(TOME));
        assert_eq!(b.take(), [(Outcome::NotUsed, None)], "an empty tome stays and plays nothing more");
        assert_eq!(b.inv.placement(TOME), Some(Placement::Stored { page: None }));

        // A consumed bag potion: an unrelated UpdateStats first, then 0x9D 5 and the unit removal.
        b.inv.request(ItemCommand::UseStoredItem { item: BAG_HP, x: 10, y: 10 }, 5).unwrap();
        b.reply(UseReply::Cursor { item: BAG_HP, cursor: CURSOR_CLEAR });
        b.packet(0x9D, 0x15, MP, Some(ItemMode::InBelt), Some(1));
        assert!(b.inv.pending().is_some(), "another item's stat update is not the use's answer");
        b.packet(0x9D, 0x05, BAG_HP, None, None);
        b.removed(BAG_HP);
        assert_eq!(b.take(), one_use);
        assert_eq!(b.inv.placement(BAG_HP), None);
        assert!(!b.belt.busy() && b.inv.pending().is_none());
    }

    #[test]
    fn shift_click_to_full_belt_refuses_locally_and_silent_use_times_out_fast() {
        let mut guard = BeltGuard::new();
        guard.set_player(7);
        for (id, s) in [(10, 0), (11, 1), (12, 2), (13, 3)] {
            guard.on_item_packet(&ev(0x0E, ItemGuid(id), Some(ItemMode::InBelt), Some(s)));
        }
        let bag_pot = ItemGuid(50);
        let facts = |_g: ItemGuid| ItemFacts { beltable: Some(true), size: Some([1, 1]), useable: Some(true), stored_page: Some(0) };
        let ctx = BeltContext { cursor: Cursor::Empty, boxes: Some(4), other_request_pending: false, facts: &facts };
        assert_eq!(
            guard.request_polished(BeltInput::ShiftLeftClickStored { item: bag_pot }, &ctx, 100, true),
            Err(BeltRefusal::BeltFull),
            "full 4-slot belt must refuse locally instead of locking for a silent 0x63 timeout"
        );
        assert!(!guard.busy());

        // With an 8-slot belt (4 occupied), 0x63 is sent and times out at BELT_SILENT_TIMEOUT_MS (1.2 s).
        let ctx8 = BeltContext { boxes: Some(8), ..ctx };
        assert_eq!(
            guard.request_polished(BeltInput::ShiftLeftClickStored { item: bag_pot }, &ctx8, 100, true),
            Ok(BeltCommand::StoredToBelt { item: bag_pot })
        );
        assert_eq!(guard.tick(100 + BELT_SILENT_TIMEOUT_MS - 1), None);
        assert_eq!(guard.tick(100 + BELT_SILENT_TIMEOUT_MS).unwrap().outcome, Outcome::TimedOut);
        assert!(!guard.busy());
    }
}
