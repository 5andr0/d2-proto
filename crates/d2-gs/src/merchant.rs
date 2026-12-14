//! Merchant stock: the client's open/close messages to a town NPC's store and the store stock the server confirms.
//! Read-only: nothing here buys, sells, repairs, identifies or prices an item.
//!
//! Server behaviour:
//! - Client 0x38 (entity action), 13 bytes: id, action (u32 LE), NPC GUID (i32 LE), item GUID (i32 LE). A size
//!   other than 13 answers 3 (aborts the client); an unknown NPC or one beyond 50 subtiles answers 1; another act
//!   answers 2; otherwise the server handles the NPC dialog action (action, npc, item).
//! - The dialog action needs the monstats `interact` flag on the NPC and its interaction data.
//!   - Action 1 (trade): Gheed, Akara, Charsi, Drognan, Fara, Elzix, Lysander, Asheara, Hratli, Alkor, Ormus, Halbu,
//!     Jamella, Larzuk, Drehya, Malah.
//!   - Action 2 (gamble): Gheed, Elzix, Alkor, Jamella, Drehya, Nihlathak.
//!   - Both set the player trading with the NPC and build the vendor stock. Any other NPC is ignored silently.
//! - The vendor stock is refilled only when the player is the NPC's single interacting player and the refresh flag
//!   is set (Kashya, Greiz and Qual-Kehk return before that). On every trade or gamble action the server then
//!   marks every item of the NPC inventory (gamble: the player's gamble inventory) as a vendor item and queues it.
//!   So each open sends the whole stock again.
//! - The queue sends a vendor item as 0x9C `AddToShop` only to the client whose player interacts with that NPC, and
//!   only while the item is in that NPC's inventory. An item back in its init state is sent with `RemoveFromShop`.
//!   0x9C carries no NPC GUID: the client attributes the stock to the NPC it asked.
//! - The store page comes from itemtypes.txt `StorePage` -> storepage.txt rows `armo` 0, `weap` 1, `mag` 2, `misc`
//!   3. The item packet's 3-bit page field carries page + 1, which the item reader names `InvPage::Inventory`,
//!   `Equip`, `Trade`, `Cube` ([`store_page`]). A weapon that does not fit page 1 is retried on page 2. The grid of
//!   a store page is inventory.txt "Monster", 10 x 10 (`d2r_ui1192::vendor_panel::SERVER_GRID`).
//! - Client 0x30 (terminate entity chat), 9 bytes: id, a field the handler does not read, NPC GUID (i32 LE). Size
//!   other than 9 -> 3, unknown NPC -> 1, not an interacting NPC -> 3, other act -> 2; otherwise the NPC interaction
//!   ends: the server removes the player's interaction entry and resets the player's interact info. It sends no
//!   item message, so the client clears its own copy of the stock.
//! - No server 0x77 UI update opens a store (0x77 actions 0, 1, 5, 6, 9, 10, 12, 13..17, 21).
//!
//! Client rules (tests below):
//! - [`MerchantStock::open`] starts a new stock for the NPC the client asked (the host calls it when it writes the
//!   0x38). The old stock is dropped: the server sends it all again.
//! - Only an `AddToShop` 0x9C with a stored location on store pages 0..3 confirms a stock item, and only while a
//!   store is open. Anything else is not stock: an `AddToShop` while closed is counted ([`MerchantStock::unattributed`]),
//!   an `AddToShop` without a page is counted ([`MerchantStock::refused`]).
//! - A stock item leaves the stock on `RemoveFromShop`, on any later packet for the same id that is not
//!   `AddToShop`, and on its 0x0A removal (unit type 4).
//! - The store closes on the local close ([`MerchantStock::close`], which returns the NPC once for the 0x30), on
//!   the NPC's 0x0A removal and on an act load. A close drops the stock.
//!
//! Open points:
//! - the NPC menu itself (the 0x13 interact and the server's NPC messages that offer Trade / Gamble): no client
//!   support yet, so the host names the NPC;
//! - whether the client closes the store on its own (walking away, another panel, damage);
//! - prices and identify (0x34 / 0x37); buy 0x32, sell 0x33, repair all 0x35 and 0x2A are module `merchant_trade`;
//! - gamble stock layout (which page the gamble inventory uses) beyond the page field the packet carries.

#[cfg(feature = "client")]
use std::collections::BTreeMap;
#[cfg(feature = "client")]
use std::io::{self, Write};

use d2_items::items::InvPage;
#[cfg(feature = "client")]
use d2_items::items::{ItemAction, ItemLocation, ItemMode, ItemPacket};

/// Client 0x38 (entity action).
pub const CLT_ENTITY_ACTION: u8 = 0x38;
pub const ENTITY_ACTION_LEN: usize = 13;
/// Client 0x30 (terminate entity chat).
pub const CLT_END_ENTITY_CHAT: u8 = 0x30;
pub const END_ENTITY_CHAT_LEN: usize = 9;
/// 0x38 action numbers.
pub const ACTION_TRADE: u32 = 1;
pub const ACTION_GAMBLE: u32 = 2;
/// Unit types (0x0A removal).
pub const UNIT_MONSTER: u8 = 1;
pub const UNIT_ITEM: u8 = 4;
/// storepage.txt rows: armo, weap, mag, misc.
pub const STORE_PAGES: u8 = 4;
/// 0x9C opcode (the only item opcode that carries store stock).
pub const SRV_ITEM_WORLD: u8 = 0x9C;

/// The store page (0..3) a stored item location carries, from the item reader's page name of field page + 1.
/// In a store the field is the store tab, so the player-page names do not apply (tab 1 reads as
/// [`InvPage::TradeOffer`], tab 2 as [`InvPage::Trade`]).
pub fn store_page(page: Option<InvPage>) -> Option<u8> {
    match page? {
        InvPage::Inventory => Some(0),
        InvPage::TradeOffer => Some(1),
        InvPage::Trade => Some(2),
        InvPage::Cube => Some(3),
        _ => None,
    }
}

/// Which dialog action opened the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreMode {
    Trade,
    Gamble,
}

impl StoreMode {
    pub fn action(self) -> u32 {
        match self {
            StoreMode::Trade => ACTION_TRADE,
            StoreMode::Gamble => ACTION_GAMBLE,
        }
    }
}

/// The client's store open (0x38 trade / gamble, item 0) and close (0x30).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MerchantCommand {
    Open { npc: u32, mode: StoreMode },
    End { npc: u32 },
}

impl MerchantCommand {
    pub fn npc(&self) -> u32 {
        match *self {
            MerchantCommand::Open { npc, .. } | MerchantCommand::End { npc } => npc,
        }
    }

    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(ENTITY_ACTION_LEN);
        match *self {
            MerchantCommand::Open { npc, mode } => {
                b.push(CLT_ENTITY_ACTION);
                b.extend_from_slice(&mode.action().to_le_bytes());
                b.extend_from_slice(&npc.to_le_bytes());
                b.extend_from_slice(&0u32.to_le_bytes());
            }
            MerchantCommand::End { npc } => {
                b.push(CLT_END_ENTITY_CHAT);
                // Not read by the handler; the unit type of the NPC.
                b.extend_from_slice(&u32::from(UNIT_MONSTER).to_le_bytes());
                b.extend_from_slice(&npc.to_le_bytes());
            }
        }
        b
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Only the forms [`MerchantCommand::encode`] writes (trade / gamble with item 0, or the end).
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
        match *b.first()? {
            CLT_ENTITY_ACTION if b.len() == ENTITY_ACTION_LEN => {
                let mode = match u32_at(1)? {
                    ACTION_TRADE => StoreMode::Trade,
                    ACTION_GAMBLE => StoreMode::Gamble,
                    _ => return None,
                };
                (u32_at(9)? == 0).then_some(MerchantCommand::Open { npc: u32_at(5)?, mode })
            }
            CLT_END_ENTITY_CHAT if b.len() == END_ENTITY_CHAT_LEN => Some(MerchantCommand::End { npc: u32_at(5)? }),
            _ => None,
        }
    }
}

/// One confirmed stock item: its id (the item view owner resolves art and name by it), store page and cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StockEntry {
    pub item: u32,
    /// storepage.txt row 0..3 = vendor panel tab
    pub page: u8,
    pub x: u8,
    pub y: u8,
}

/// Why the store closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreClosed {
    Local,
    NpcRemoved,
    ActLoaded,
}

/// The open store and its confirmed stock.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct MerchantStock {
    open: Option<(u32, StoreMode)>,
    /// The menu row was Trade/Repair (`npc_menu::StoreChoice::repair`): the smith's art; the wire action is trade.
    repair: bool,
    opens: u32,
    stock: BTreeMap<u32, StockEntry>,
    revision: u64,
    unattributed: u64,
    refused: u64,
}

#[cfg(feature = "client")]
impl MerchantStock {
    pub fn new() -> Self {
        Self::default()
    }

    /// The host wrote the 0x38 for `npc`: a new stock begins (the server resends the whole stock).
    pub fn open(&mut self, npc: u32, mode: StoreMode) {
        self.open = Some((npc, mode));
        self.repair = false;
        self.opens = self.opens.wrapping_add(1);
        self.stock.clear();
        self.revision += 1;
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn npc(&self) -> Option<u32> {
        self.open.map(|(n, _)| n)
    }

    pub fn mode(&self) -> Option<StoreMode> {
        self.open.map(|(_, m)| m)
    }

    /// Marks the open trade store as opened from a Trade/Repair menu row (`npc_menu`); ignored for gamble or closed.
    pub fn set_repair(&mut self, repair: bool) {
        if self.mode() == Some(StoreMode::Trade) && self.repair != repair {
            self.repair = repair;
            self.revision += 1;
        }
    }

    /// The open trade store came from a Trade/Repair row (`vendor_panel::VendorMode::Repair`).
    pub fn repair(&self) -> bool {
        self.open.is_some() && self.repair
    }

    /// One per [`MerchantStock::open`].
    pub fn opens(&self) -> u32 {
        self.opens
    }

    /// Grows on every stock or open change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// `AddToShop` packets received while no store was open.
    pub fn unattributed(&self) -> u64 {
        self.unattributed
    }

    /// `AddToShop` packets without a stored location on pages 0..3.
    pub fn refused(&self) -> u64 {
        self.refused
    }

    /// The confirmed stock in item id order.
    pub fn stock(&self) -> impl Iterator<Item = &StockEntry> {
        self.stock.values()
    }

    pub fn get(&self, item: u32) -> Option<&StockEntry> {
        self.stock.get(&item)
    }

    /// One decoded 0x9C / 0x9D item packet. Returns true when the stock changed.
    pub fn on_item(&mut self, packet: &ItemPacket) -> bool {
        let id = packet.item_id;
        if packet.opcode == SRV_ITEM_WORLD && packet.owner.is_none() && packet.action == ItemAction::AddToShop {
            if !self.is_open() {
                self.unattributed += 1;
                return false;
            }
            let entry = match (packet.item.mode, packet.item.location) {
                (Some(ItemMode::Stored), Some(ItemLocation::Stored { x, y, page, .. })) => {
                    store_page(page).map(|page| StockEntry { item: id, page, x, y })
                }
                _ => None,
            };
            let Some(entry) = entry else {
                self.refused += 1;
                return self.remove(id);
            };
            if self.stock.insert(id, entry) == Some(entry) {
                return false;
            }
            self.revision += 1;
            return true;
        }
        // RemoveFromShop, or the item went anywhere else (bought, moved, another packet for a reused id).
        self.remove(id)
    }

    /// A 0x0A removal: an item leaves the stock; the store's NPC closes the store.
    pub fn on_removed(&mut self, unit_type: u8, guid: u32) -> Option<StoreClosed> {
        match unit_type {
            UNIT_ITEM => {
                self.remove(guid);
                None
            }
            UNIT_MONSTER if self.npc() == Some(guid) => self.shut(StoreClosed::NpcRemoved).map(|_| StoreClosed::NpcRemoved),
            _ => None,
        }
    }

    /// The local close: the NPC for the 0x30, once.
    pub fn close(&mut self) -> Option<u32> {
        self.shut(StoreClosed::Local)
    }

    pub fn reset_act(&mut self) -> Option<StoreClosed> {
        self.shut(StoreClosed::ActLoaded).map(|_| StoreClosed::ActLoaded)
    }

    fn shut(&mut self, _why: StoreClosed) -> Option<u32> {
        let (npc, _) = self.open.take()?;
        self.repair = false;
        self.stock.clear();
        self.revision += 1;
        Some(npc)
    }

    fn remove(&mut self, id: u32) -> bool {
        let gone = self.stock.remove(&id).is_some();
        if gone {
            self.revision += 1;
        }
        gone
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Synthetic fixtures: item packets built from the decoded fields the sender fills (no game data). GUIDs are
    //! made up.
    use super::*;
    use d2_items::items::{BodyLoc, ItemBase, ItemBits, ItemCode, ItemFlags, ItemOwner};

    const NPC: u32 = 0x55;

    fn packet(opcode: u8, action: ItemAction, id: u32, mode: ItemMode, page: Option<InvPage>, x: u8, y: u8) -> ItemPacket {
        ItemPacket {
            opcode,
            action,
            length: 0,
            component: 0,
            item_id: id,
            owner: (opcode == 0x9D).then_some(ItemOwner { unit_type: 0, unit_id: 1 }),
            item: ItemBits {
                flags: Some(ItemFlags(ItemFlags::ITEM | ItemFlags::IN_STORE)),
                mode: Some(mode),
                location: Some(ItemLocation::Stored { body_loc: BodyLoc::None, x, y, page }),
                base: Some(ItemBase::Code(ItemCode(*b"hax "))),
                ..ItemBits::default()
            },
        }
    }

    fn shop(id: u32, page: InvPage, x: u8, y: u8) -> ItemPacket {
        packet(SRV_ITEM_WORLD, ItemAction::AddToShop, id, ItemMode::Stored, Some(page), x, y)
    }

    #[test]
    fn commands_have_the_wire_layout() {
        let open = MerchantCommand::Open { npc: 0x0102_0304, mode: StoreMode::Trade };
        assert_eq!(open.encode(), [0x38, 1, 0, 0, 0, 4, 3, 2, 1, 0, 0, 0, 0]);
        let gamble = MerchantCommand::Open { npc: 7, mode: StoreMode::Gamble };
        assert_eq!(gamble.encode()[1], 2);
        let end = MerchantCommand::End { npc: 0x0102_0304 };
        assert_eq!(end.encode(), [0x30, 1, 0, 0, 0, 4, 3, 2, 1]);
        for c in [open, gamble, end] {
            assert_eq!(MerchantCommand::decode(&c.encode()), Some(c));
            let mut out = Vec::new();
            c.write(&mut out).unwrap();
            assert_eq!(out, c.encode());
        }
        assert_eq!(MerchantCommand::decode(&[0x38, 3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]), None, "hire list is not a store");
        assert_eq!(MerchantCommand::decode(&[0x38, 1, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0]), None, "an item action is not an open");
        assert_eq!(MerchantCommand::decode(&open.encode()[..12]), None);
        assert_eq!(MerchantCommand::decode(&end.encode()[..8]), None);
    }

    #[test]
    fn the_four_store_pages_from_the_page_field() {
        let got: Vec<_> = [InvPage::Inventory, InvPage::TradeOffer, InvPage::Trade, InvPage::Cube, InvPage::Stash, InvPage::Belt, InvPage::Other(7)]
            .into_iter()
            .map(|p| store_page(Some(p)))
            .collect();
        assert_eq!(got, [Some(0), Some(1), Some(2), Some(3), None, None, None]);
        assert_eq!(store_page(None), None);
    }

    #[test]
    fn stock_is_confirmed_only_while_open_and_rebuilt_per_open() {
        let mut s = MerchantStock::new();
        assert!(!s.on_item(&shop(10, InvPage::Inventory, 0, 0)));
        assert_eq!((s.unattributed(), s.stock().count()), (1, 0), "no store asked for: not stock");

        s.open(NPC, StoreMode::Trade);
        assert!(s.on_item(&shop(10, InvPage::Inventory, 0, 0)));
        assert!(s.on_item(&shop(11, InvPage::TradeOffer, 3, 2)));
        assert!(s.on_item(&shop(12, InvPage::Cube, 9, 9)));
        assert!(!s.on_item(&shop(12, InvPage::Cube, 9, 9)), "the same packet again changes nothing");
        assert!(!s.on_item(&shop(13, InvPage::Stash, 0, 0)));
        assert!(!s.on_item(&packet(SRV_ITEM_WORLD, ItemAction::AddToShop, 14, ItemMode::OnCursor, Some(InvPage::Inventory), 0, 0)));
        assert_eq!(s.refused(), 2);
        let got: Vec<_> = s.stock().copied().collect();
        assert_eq!(
            got,
            [
                StockEntry { item: 10, page: 0, x: 0, y: 0 },
                StockEntry { item: 11, page: 1, x: 3, y: 2 },
                StockEntry { item: 12, page: 3, x: 9, y: 9 }
            ]
        );
        assert_eq!((s.npc(), s.mode(), s.opens()), (Some(NPC), Some(StoreMode::Trade), 1));

        // A new open (another NPC or gamble) drops the old stock: the server sends all of it again.
        s.set_repair(true);
        assert!(s.repair(), "a Trade/Repair row");
        s.open(NPC + 1, StoreMode::Gamble);
        assert_eq!((s.stock().count(), s.opens(), s.mode(), s.repair()), (0, 2, Some(StoreMode::Gamble), false));
        s.set_repair(true);
        assert!(!s.repair(), "gamble has no repair");
    }

    #[test]
    fn stock_items_leave_on_remove_move_and_unit_removal() {
        let mut s = MerchantStock::new();
        s.open(NPC, StoreMode::Trade);
        for (id, x) in [(10, 0), (11, 2), (12, 4), (13, 6)] {
            s.on_item(&shop(id, InvPage::Inventory, x, 0));
        }
        let r = s.revision();
        assert!(s.on_item(&packet(SRV_ITEM_WORLD, ItemAction::RemoveFromShop, 10, ItemMode::Stored, Some(InvPage::Inventory), 0, 0)));
        assert!(s.on_item(&packet(SRV_ITEM_WORLD, ItemAction::PutInContainer, 11, ItemMode::Stored, Some(InvPage::Inventory), 0, 0)));
        assert!(s.on_item(&packet(0x9D, ItemAction::AddToShop, 12, ItemMode::Stored, Some(InvPage::Inventory), 0, 0)), "0x9D is never stock");
        assert_eq!(s.on_removed(UNIT_ITEM, 13), None);
        assert_eq!(s.on_removed(UNIT_ITEM, 99), None);
        assert_eq!(s.stock().count(), 0);
        assert_eq!(s.revision(), r + 4);
        assert!(!s.on_item(&packet(SRV_ITEM_WORLD, ItemAction::RemoveFromShop, 10, ItemMode::Stored, Some(InvPage::Inventory), 0, 0)));
        assert!(s.is_open(), "item changes keep the store open");
    }

    #[test]
    fn the_store_closes_once_on_local_close_npc_removal_and_act_load() {
        let mut s = MerchantStock::new();
        s.open(NPC, StoreMode::Trade);
        s.on_item(&shop(10, InvPage::Inventory, 0, 0));
        assert_eq!(s.close(), Some(NPC));
        assert_eq!((s.close(), s.is_open(), s.stock().count()), (None, false, 0));
        assert!(!s.on_item(&shop(11, InvPage::Inventory, 0, 0)));
        assert_eq!(s.unattributed(), 1);

        s.open(NPC, StoreMode::Trade);
        assert_eq!(s.on_removed(UNIT_MONSTER, NPC + 1), None, "another monster");
        assert_eq!(s.on_removed(2, NPC), None, "an object with the same GUID");
        assert_eq!(s.on_removed(UNIT_MONSTER, NPC), Some(StoreClosed::NpcRemoved));
        assert_eq!(s.on_removed(UNIT_MONSTER, NPC), None);

        s.open(NPC, StoreMode::Gamble);
        s.on_item(&shop(12, InvPage::TradeOffer, 0, 0));
        assert_eq!(s.reset_act(), Some(StoreClosed::ActLoaded));
        assert_eq!((s.reset_act(), s.stock().count(), s.opens()), (None, 0, 3));
    }
}
