//! Compact item packets against the D2GS catalogue envelopes (0x9C / 0x9D): the item decoder of d2-items and the
//! generated message codecs agree on the same frames.
//!
//! The packets follow the compact item field order inside the 0x9C / 0x9D envelopes; item ids, codes and coordinates
//! are arbitrary test values.

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::items::*;

fn decode(p: &[u8]) -> ItemPacket {
    let (packet, len) = decode_item_packet(p).unwrap().unwrap();
    assert_eq!(len, p.len());
    packet
}

#[test]
fn standalone_compact_ground_and_inventory_match_live_envelopes() {
    // Codes and coordinates independently packed from the field widths.
    let ground = [
        0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x8c,
        0x0c, 0x20, 0x12, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    let inventory = [
        0x9c, 0x04, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00,
        0x24, 0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    let code = ItemCode(*b"xqz ");
    for (placement, action, mode, location, tail_bit, padding, expected) in [
        (
            CompactItemPlacement::Ground { x: 100, y: 145 },
            ItemAction::AddToGround,
            ItemMode::OnGround,
            ItemLocation::Ground { x: 100, y: 145 },
            109,
            0xe0,
            ground.as_slice(),
        ),
        (
            CompactItemPlacement::Inventory { x: 2, y: 1 },
            ItemAction::PutInContainer,
            ItemMode::Stored,
            ItemLocation::Stored {
                body_loc: BodyLoc::None,
                x: 2,
                y: 1,
                page: Some(InvPage::Inventory),
            },
            92,
            0xf0,
            inventory.as_slice(),
        ),
    ] {
        let bits = encode_compact_item_bits(code, 101, placement).unwrap();
        assert_eq!(bits.as_slice(), &expected[ITEM_WORLD_HEADER..]);
        assert_eq!(bits.last().unwrap() & padding, 0);
        let message = ServerMessage::ItemWorld(s2c::ItemWorld {
            action: action.raw(),
            component: 0x10,
            item_id: 0x5566_7788,
            bits,
        });
        let packet = message.encode();
        assert_eq!(packet.as_slice(), expected);
        assert_eq!(ServerMessage::decode(&packet).unwrap(), message);
        let decoded = decode(&packet);
        assert_eq!(decoded.opcode, ITEM_WORLD);
        assert_eq!(decoded.action, action);
        assert_eq!(decoded.component, 0x10);
        assert_eq!(decoded.item_id, 0x5566_7788);
        assert_eq!(decoded.owner, None);
        assert_eq!(decoded.item.flags, Some(ItemFlags(0x00a0_0010)));
        assert_eq!(decoded.item.format, Some(101));
        assert_eq!(decoded.item.mode, Some(mode));
        assert_eq!(decoded.item.location, Some(location));
        assert_eq!(decoded.item.base, Some(ItemBase::Code(code)));
        assert_eq!(decoded.item.stop, Some(ItemStop::Tables));
        assert_eq!(decoded.item.tail_bit, tail_bit);
        assert_eq!(
            decoded.item.stream.as_slice(),
            &expected[ITEM_WORLD_HEADER..]
        );
    }
}

#[test]
fn standalone_compact_cursor_matches_pickup_and_cold_envelopes() {
    // A compact item, packed independently from the previous-page reply and restore layouts.
    let pickup = [
        0x9d, 0x05, 0x19, 0x10, 0x88, 0x77, 0x66, 0x55, 0x00, 0x01, 0x00, 0x00, 0x00, 0x10,
        0x00, 0xa0, 0x00, 0x65, 0x10, 0x24, 0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    let cold = [
        0x9c, 0x12, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x10,
        0x24, 0x80, 0x17, 0xa7, 0x07, 0x02,
    ];
    let item_id = 0x5566_7788;
    let code = ItemCode(*b"xqz ");
    let player = ItemOwner {
        unit_type: 0,
        unit_id: 1,
    };
    for (page, action, owner, decoded_page, expected) in [
        (
            CompactCursorPage::PreviousInventory,
            ItemAction::RemoveFromContainer,
            Some(player),
            Some(InvPage::Inventory),
            pickup.as_slice(),
        ),
        (
            CompactCursorPage::None,
            ItemAction::ToCursor,
            None,
            None,
            cold.as_slice(),
        ),
    ] {
        let placement = CompactItemPlacement::Cursor { x: 2, y: 1, page };
        let bits = encode_compact_item_bits(code, 101, placement).unwrap();
        assert_eq!(bits.last().unwrap() & 0xf0, 0);
        let message = match owner {
            Some(player) => ServerMessage::ItemOwned(s2c::ItemOwned {
                action: action.raw(),
                component: 0x10,
                item_id,
                owner_type: player.unit_type,
                owner_id: player.unit_id,
                bits,
            }),
            None => ServerMessage::ItemWorld(s2c::ItemWorld {
                action: action.raw(),
                component: 0x10,
                item_id,
                bits,
            }),
        };
        let packet = message.encode();
        assert_eq!(packet.as_slice(), expected);
        assert_eq!(ServerMessage::decode(&packet).unwrap(), message);
        let decoded = decode(&packet);
        assert_eq!(decoded.opcode, expected[0]);
        assert_eq!(decoded.action, action);
        assert_eq!(decoded.component, 0x10);
        assert_eq!(decoded.item_id, item_id);
        assert_eq!(decoded.owner, owner);
        assert_eq!(decoded.item.flags, Some(ItemFlags(0x00a0_0010)));
        assert_eq!(decoded.item.format, Some(101));
        assert_eq!(decoded.item.mode, Some(ItemMode::OnCursor));
        assert_eq!(
            decoded.item.location,
            Some(ItemLocation::Stored {
                body_loc: BodyLoc::None,
                x: 2,
                y: 1,
                page: decoded_page,
            })
        );
        assert_eq!(decoded.item.base, Some(ItemBase::Code(code)));
        assert_eq!(decoded.item.stop, Some(ItemStop::Tables));
        assert_eq!(decoded.item.tail_bit, 92);
    }
}
