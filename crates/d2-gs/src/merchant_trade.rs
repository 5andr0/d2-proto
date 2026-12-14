//! Merchant transactions, 1.14d wire format: the client's buy (0x32), sell (0x33) and repair (0x35) requests and the
//! server's transaction result (0x2A). Wire forms and result classification only: no state, no prices, nothing sent.
//! The client's eligibility checks and the one pending request live in `d2r-client` `merchant_trade`.
//!
//! Server (1.14d layouts and behaviour):
//! - 0x32 (0x11 bytes): npc GUID u32, item GUID u32, transaction type u16, item mode (low 15 bits) | multibuy (bit
//!   15) u16, cost u32.
//! - 0x33 (0x11): npc GUID, item GUID, u16 at 9, u16 at 0x0B, gold u32.
//! - 0x35 (0x11): npc GUID, item GUID, u32 at 9, u32 at 0x0D.
//! - 0x2A (0x0F): header, u8 transaction type, u8 result, u32 at 3, unit GUID u32 at 7, gold u32 at 0x0B. The
//!   server fills byte 1 with the transaction type, the GUID and the player's carried gold (stat 14); bytes 3..7
//!   stay 0.
//! - Server handlers:
//!   - sell: reads the u16 at 9 as the item mode and compares it with the item's mode (9 on a mismatch). The gold
//!     field is unused: the server computes the price itself. Answers: 1 sold (type 3, the item GUID) or 9 / 11
//!     refusals; an unknown item GUID gets no answer.
//!   - repair: only Charsi, Fara, Hratli, Halbu and Larzuk. A negative u32 at 0x0D (bit 31) repairs everything at
//!     the server's own repair cost and ignores the item GUID; otherwise one item. Answers: 2 repaired (type 1,
//!     GUID -1), 9 or 12.
//!   - buy (details not fully known): reads transaction type 2 as the gamble inventory and answers 0 bought, 7, 9,
//!     10 or 12. It compares the gold with its own price and, on one path, with the request's cost. So the cost
//!     field matters, and it is never guessed here.
//! Client (1.14d):
//! - The client's shop dispatcher writes the 17-byte form for 0x32 and 0x35. Its fields:
//!   - byte 1: the NPC GUID of the menu;
//!   - byte 5: the item GUID;
//!   - byte 9: the item mode in the high u16, and the low u16 = 2 when the store was opened by Gamble, else 0;
//!   - bit 31 (multibuy): set when Shift is held on the click and the bought item's items-table `multibuy` cell is
//!     nonzero. The server then fills the matching tome or own stack, or buys one item per free belt cell,
//!     answering one 0x2A per item;
//!   - byte 13: the client's own price.
//! - Repair: one form writes 0x8000_0000 at byte 13 (all items). The single-item form (the Repair button's cursor
//!   and a click on an own item, then the "Repair" verify dialog) writes the item GUID, the item's mode
//!   (zero-extended) at byte 9, and the item's current `durability` (stat 72) at byte 13. The server reads only the
//!   sign of byte 13 (non-negative = one item) and ignores byte 9.
//! - The client's sell sender: npc, item GUID, the item's mode as a u32, then its computed sell value.
//! Public documentation (BNetDocs C>S 0x32 D2GS_NPCBUY / 0x33 D2GS_NPCSELL, S>C 0x2A D2GS_TRADERESULT):
//! the same 17-byte buy and sell layouts with unconfirmed field names; 0x2A result 0 purchased, 1 sold, refusals
//! 0x07..0x10.
//!
//! Choices here:
//! - Buy needs a known price ([`TradeCommand::Buy::cost`] is plain u32; the client guard refuses without one).
//! - Sell writes 0 when no sell value is known (`shown_value` None). The server ignores the field.
//! - Repair All writes item GUID 0 and mode 0 (the server ignores both).
//! - Single-item repair writes the durability the client last confirmed; a value with bit 31 set is never written
//!   (it would mean repair all).
//! - A result settles a request by kind ([`TradeKind::settle`]): buy 0, sell 1, repair 2 are done; any other code is
//!   a refusal that changed nothing.
//!
//! Unknown: gamble refresh, identify (0x34 / 0x37), and the meaning of bytes 3..7 of 0x2A.

#[cfg(feature = "client")]
use std::io::{self, Write};

pub const CLT_BUY: u8 = 0x32;
pub const CLT_SELL: u8 = 0x33;
pub const CLT_REPAIR: u8 = 0x35;
/// 0x32 / 0x33 / 0x35 are all 0x11 bytes.
pub const TRADE_LEN: usize = 17;
pub const SRV_TRADE_RESULT: u8 = 0x2A;
pub const TRADE_RESULT_LEN: usize = 15;
/// Item modes: what the sell and buy forms carry.
pub const ITEM_MODE_STORED: u16 = 0;
pub const ITEM_MODE_EQUIPPED: u16 = 1;
pub const ITEM_MODE_BELT: u16 = 2;
pub const ITEM_MODE_CURSOR: u16 = 4;
/// Buy transaction types (the client writes them as the low u16 at byte 9).
pub const BUY_TRADE: u16 = 0;
pub const BUY_GAMBLE: u16 = 2;
/// Buy flag in the word at byte 9: bit 31 = multibuy (client).
pub const BUY_MULTIBUY: u32 = 0x8000_0000;
/// Repair flags at byte 13: bit 31 = repair all (client and server).
pub const REPAIR_ALL: u32 = 0x8000_0000;
/// 0x2A results that complete a request (server).
pub const RESULT_BOUGHT: u8 = 0;
pub const RESULT_SOLD: u8 = 1;
pub const RESULT_REPAIRED: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TradeCommand {
    /// 0x32: buy `item` from the open store of `npc`; `gamble` when the store was opened by the Gamble row;
    /// `multibuy`: the Shift form of an item whose items-table `multibuy` cell is set (bit 31, module note).
    Buy { npc: u32, item: u32, gamble: bool, item_mode: u16, cost: u32, multibuy: bool },
    /// 0x33: sell the player's `item` (in `item_mode`) to `npc`. `shown_value`: the client's displayed sell value,
    /// None = unknown, written as 0 (module note).
    Sell { npc: u32, item: u32, item_mode: u16, shown_value: Option<u32> },
    /// 0x35 with bit 31: repair all at a smith.
    RepairAll { npc: u32 },
    /// 0x35 for one item (client): the player's `item` in `item_mode`, with its current `durability` (bit 31
    /// clear).
    Repair { npc: u32, item: u32, item_mode: u16, durability: u32 },
}

/// What a request is, for its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TradeKind {
    Buy,
    Sell,
    RepairAll,
    Repair,
}

/// A request's result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TradeOutcome {
    Bought,
    Sold,
    Repaired,
    /// Any other result code: nothing changed (the refusal text is d2r-client `transaction::message_key`).
    Refused(u8),
}

impl TradeKind {
    pub fn settle(self, result: u8) -> TradeOutcome {
        match (self, result) {
            (Self::Buy, RESULT_BOUGHT) => TradeOutcome::Bought,
            (Self::Sell, RESULT_SOLD) => TradeOutcome::Sold,
            (Self::RepairAll | Self::Repair, RESULT_REPAIRED) => TradeOutcome::Repaired,
            (_, code) => TradeOutcome::Refused(code),
        }
    }
}

impl TradeCommand {
    pub fn kind(&self) -> TradeKind {
        match self {
            Self::Buy { .. } => TradeKind::Buy,
            Self::Sell { .. } => TradeKind::Sell,
            Self::RepairAll { .. } => TradeKind::RepairAll,
            Self::Repair { .. } => TradeKind::Repair,
        }
    }

    pub fn npc(&self) -> u32 {
        match *self {
            Self::Buy { npc, .. } | Self::Sell { npc, .. } | Self::RepairAll { npc } | Self::Repair { npc, .. } => npc,
        }
    }

    /// The item an item trade names (buy, sell and single-item repair); None for Repair All.
    pub fn item(&self) -> Option<u32> {
        match *self {
            Self::Buy { item, .. } | Self::Sell { item, .. } | Self::Repair { item, .. } => Some(item),
            Self::RepairAll { .. } => None,
        }
    }

    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; TRADE_LEN] {
        let (id, npc, item, word9, dword13) = match *self {
            Self::Buy { npc, item, gamble, item_mode, cost, multibuy } => {
                let kind = if gamble { BUY_GAMBLE } else { BUY_TRADE };
                let flag = if multibuy { BUY_MULTIBUY } else { 0 };
                (CLT_BUY, npc, item, u32::from(kind) | u32::from(item_mode & 0x7FFF) << 16 | flag, cost)
            }
            Self::Sell { npc, item, item_mode, shown_value } => (CLT_SELL, npc, item, u32::from(item_mode), shown_value.unwrap_or(0)),
            Self::RepairAll { npc } => (CLT_REPAIR, npc, 0, 0, REPAIR_ALL),
            Self::Repair { npc, item, item_mode, durability } => (CLT_REPAIR, npc, item, u32::from(item_mode), durability & !REPAIR_ALL),
        };
        let mut b = [0u8; TRADE_LEN];
        b[0] = id;
        b[1..5].copy_from_slice(&npc.to_le_bytes());
        b[5..9].copy_from_slice(&item.to_le_bytes());
        b[9..13].copy_from_slice(&word9.to_le_bytes());
        b[13..17].copy_from_slice(&dword13.to_le_bytes());
        b
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The forms [`encode`](Self::encode) writes; None for others (a gamble type other than 0 / 2, a sell
    /// or repair mode above u16, a repair-all form with an item or mode).
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != TRADE_LEN {
            return None;
        }
        let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        let (npc, item, word9, dword13) = (u(1), u(5), u(9), u(13));
        match b[0] {
            CLT_BUY => {
                let gamble = match word9 & 0xFFFF {
                    0 => false,
                    2 => true,
                    _ => return None,
                };
                let multibuy = word9 & BUY_MULTIBUY != 0;
                Some(Self::Buy { npc, item, gamble, item_mode: ((word9 >> 16) & 0x7FFF) as u16, cost: dword13, multibuy })
            }
            CLT_SELL if word9 <= 0xFFFF => {
                Some(Self::Sell { npc, item, item_mode: word9 as u16, shown_value: (dword13 != 0).then_some(dword13) })
            }
            CLT_REPAIR if item == 0 && word9 == 0 && dword13 == REPAIR_ALL => Some(Self::RepairAll { npc }),
            CLT_REPAIR if word9 <= 0xFFFF && dword13 & REPAIR_ALL == 0 => {
                Some(Self::Repair { npc, item, item_mode: word9 as u16, durability: dword13 })
            }
            _ => None,
        }
    }
}

/// 0x2A as the server sends it; the same fields as d2r-client `vendor_panel::transaction::TransactionResult`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TradeResult {
    pub transaction_type: u8,
    pub result: u8,
    /// bytes 3..7, 0 in every server path
    pub unknown: u32,
    /// the item / hireling GUID, or 0xFFFF_FFFF
    pub unit_guid: u32,
    /// the player's carried gold after the transaction (stat 14)
    pub gold: u32,
}

impl TradeResult {
    /// A whole 15-byte frame starting with 0x2A.
    #[cfg(feature = "client")]
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != TRADE_RESULT_LEN || b[0] != SRV_TRADE_RESULT {
            return None;
        }
        let u = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        Some(Self { transaction_type: b[1], result: b[2], unknown: u(3), unit_guid: u(7), gold: u(11) })
    }

    #[cfg(feature = "server")]
    pub fn encode(&self) -> [u8; TRADE_RESULT_LEN] {
        let mut b = [0u8; TRADE_RESULT_LEN];
        b[0] = SRV_TRADE_RESULT;
        b[1] = self.transaction_type;
        b[2] = self.result;
        b[3..7].copy_from_slice(&self.unknown.to_le_bytes());
        b[7..11].copy_from_slice(&self.unit_guid.to_le_bytes());
        b[11..15].copy_from_slice(&self.gold.to_le_bytes());
        b
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Synthetic frames (layouts above); GUIDs, prices and gold are made up.
    use super::*;

    #[test]
    fn request_wire_forms_round_trip() {
        let buy = TradeCommand::Buy { npc: 0x11, item: 0x22, gamble: false, item_mode: ITEM_MODE_STORED, cost: 35, multibuy: false };
        assert_eq!(buy.encode(), [0x32, 0x11, 0, 0, 0, 0x22, 0, 0, 0, 0, 0, 0, 0, 35, 0, 0, 0]);
        let gamble = TradeCommand::Buy { npc: 0x11, item: 0x23, gamble: true, item_mode: 0, cost: 9000, multibuy: false };
        assert_eq!(&gamble.encode()[9..13], &[2, 0, 0, 0]);
        let sell = TradeCommand::Sell { npc: 0x11, item: 0x40, item_mode: ITEM_MODE_STORED, shown_value: None };
        assert_eq!(sell.encode(), [0x33, 0x11, 0, 0, 0, 0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let repair = TradeCommand::RepairAll { npc: 0x12 };
        assert_eq!(repair.encode(), [0x35, 0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80]);
        for c in [buy, gamble, sell, repair, TradeCommand::Sell { npc: 1, item: 2, item_mode: ITEM_MODE_EQUIPPED, shown_value: Some(7) }] {
            assert_eq!(TradeCommand::decode(&c.encode()), Some(c), "{c:?}");
            assert_eq!(c.encode().len(), TRADE_LEN);
        }
        // Multibuy: bit 31 of the word at byte 9.
        let multibuy = TradeCommand::Buy { npc: 0x11, item: 0x22, gamble: false, item_mode: ITEM_MODE_STORED, cost: 35, multibuy: true };
        let mut expected = buy.encode();
        expected[12] |= 0x80;
        assert_eq!(multibuy.encode(), expected);
        assert_eq!(TradeCommand::decode(&expected), Some(multibuy));
        let mut repair_all_with_item = repair.encode();
        repair_all_with_item[5] = 1;
        let mut odd_type = buy.encode();
        odd_type[9] = 1;
        for b in [&repair_all_with_item[..], &odd_type[..], &buy.encode()[..16]] {
            assert_eq!(TradeCommand::decode(b), None);
        }
        assert_eq!((buy.kind(), sell.item(), repair.item(), repair.npc()), (TradeKind::Buy, Some(0x40), None, 0x12));
        // single-item repair: item GUID, the equipped mode at byte 9, current durability 17 at byte 13
        let one = TradeCommand::Repair { npc: 0x12, item: 0x44, item_mode: ITEM_MODE_EQUIPPED, durability: 17 };
        assert_eq!(one.encode(), [0x35, 0x12, 0, 0, 0, 0x44, 0, 0, 0, 1, 0, 0, 0, 17, 0, 0, 0]);
        assert_eq!(TradeCommand::decode(&one.encode()), Some(one));
        assert_eq!((one.kind(), one.item()), (TradeKind::Repair, Some(0x44)));
        // bit 31 is never written for one item: that would repair everything
        let huge = TradeCommand::Repair { npc: 0x12, item: 0x44, item_mode: 0, durability: 0x8000_0005 };
        assert_eq!(&huge.encode()[13..17], &[5, 0, 0, 0]);
    }

    #[test]
    fn results_parse_and_settle_by_kind() {
        let sold = TradeResult { transaction_type: 3, result: RESULT_SOLD, unknown: 0, unit_guid: 0x40, gold: 1234 };
        let b = sold.encode();
        assert_eq!(b[..3], [0x2A, 3, 1]);
        assert_eq!(TradeResult::parse(&b), Some(sold));
        assert_eq!(TradeResult::parse(&b[..14]), None);
        let mut other = b;
        other[0] = 0x2B;
        assert_eq!(TradeResult::parse(&other), None);
        assert_eq!(TradeKind::Sell.settle(1), TradeOutcome::Sold);
        assert_eq!(TradeKind::Buy.settle(0), TradeOutcome::Bought);
        assert_eq!(TradeKind::RepairAll.settle(2), TradeOutcome::Repaired);
        assert_eq!(TradeKind::Repair.settle(2), TradeOutcome::Repaired);
        assert_eq!(TradeKind::Repair.settle(12), TradeOutcome::Refused(12));
        assert_eq!(TradeKind::Buy.settle(12), TradeOutcome::Refused(12));
        assert_eq!(TradeKind::Sell.settle(0), TradeOutcome::Refused(0), "a code of another kind is no success");
    }
}
