//! Belt compaction and gold drops.
//!
//! Belt slot = x (column + 4 * row); the server sends no y for belt items. A drink or take sends 0x9C action 0x0F
//! RemoveFromBelt for the item, then one 0x9D action 0x15 UpdateStats (owner = the player) per potion that drops a
//! row, with its new slot (the server compacts the belt column). Putting an item back sends 0x9C action 0x0E
//! PutInBelt. Gold on the ground is compact `gld` with a 12-bit amount below 4096
//! and a 32-bit amount above.

use d2_items::items::{
    decode_item_packet, BodyLoc, ItemAction, ItemBase, ItemCode, ItemLocation, ItemMode, ItemOwner, ItemStop,
};

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect()
}

struct Want {
    frame: &'static str,
    action: ItemAction,
    id: u32,
    owner: Option<ItemOwner>,
    mode: ItemMode,
    location: ItemLocation,
    code: &'static [u8; 4],
    gold: Option<u32>,
}

const PLAYER: Option<ItemOwner> = Some(ItemOwner { unit_type: 0, unit_id: 1 });

fn belt(slot: u8) -> ItemLocation {
    ItemLocation::Stored { body_loc: BodyLoc::None, x: slot, y: 0, page: None }
}

#[test]
fn belt_compaction_and_gold_drops_decode() {
    use ItemAction::*;
    let ground = ItemLocation::Ground { x: 5475, y: 4711 };
    let cases = [
        // Drink slot 0: the potion leaves, the three above it in column 0 drop one row (4 -> 0, 8 -> 4, 12 -> 8).
        Want { frame: "9c0f1410040000003000a0006508008006370302", action: RemoveFromBelt, id: 4, owner: None, mode: ItemMode::InBelt, location: belt(0), code: b"hp3 ", gold: None },
        Want { frame: "9d1519100500000000010000001104a0006508008006370302", action: UpdateStats, id: 5, owner: PLAYER, mode: ItemMode::InBelt, location: belt(0), code: b"hp3 ", gold: None },
        Want { frame: "9d1519100600000000010000001104a0006508088006370302", action: UpdateStats, id: 6, owner: PLAYER, mode: ItemMode::InBelt, location: belt(4), code: b"hp3 ", gold: None },
        Want { frame: "9d1519100700000000010000001104a0006508108006370302", action: UpdateStats, id: 7, owner: PLAYER, mode: ItemMode::InBelt, location: belt(8), code: b"hp3 ", gold: None },
        // Take slot 1 to the cursor (mode OnCursor, old slot kept); the potion above drops to slot 1.
        Want { frame: "9c0f1410080000001000a000651002d006370302", action: RemoveFromBelt, id: 8, owner: None, mode: ItemMode::OnCursor, location: belt(1), code: b"mp3 ", gold: None },
        Want { frame: "9d1519100900000000010000001104a000650802d006370302", action: UpdateStats, id: 9, owner: PLAYER, mode: ItemMode::InBelt, location: belt(1), code: b"mp3 ", gold: None },
        // Put it back at slot 5.
        Want { frame: "9c0e1410080000001000a00065080ad006370302", action: PutInBelt, id: 8, owner: None, mode: ItemMode::InBelt, location: belt(5), code: b"mp3 ", gold: None },
        // Drink from the middle of column 0 (slot 4): only the potion above it moves (8 -> 4).
        Want { frame: "9c0f1410060000003004a0006508088006370302", action: RemoveFromBelt, id: 6, owner: None, mode: ItemMode::InBelt, location: belt(4), code: b"hp3 ", gold: None },
        Want { frame: "9d1519100700000000010000001104a0006508088006370302", action: UpdateStats, id: 7, owner: PLAYER, mode: ItemMode::InBelt, location: belt(4), code: b"hp3 ", gold: None },
        // A single potion in column 2: no 0x9D follows.
        Want { frame: "9c0f14100a0000003000a0006508048006370302", action: RemoveFromBelt, id: 10, owner: None, mode: ItemMode::InBelt, location: belt(2), code: b"hp3 ", gold: None },
        // C2S 0x50 drop gold: 100 (12-bit amount) and 5000 (32-bit amount).
        Want { frame: "9c0218100b0000001020a000656cace24ce28c8d0c041900", action: DropToGround, id: 11, owner: None, mode: ItemMode::OnGround, location: ground, code: b"gld ", gold: Some(100) },
        Want { frame: "9c021a100c0000001020a000656cace24ce28c8d0c24e2040000", action: DropToGround, id: 12, owner: None, mode: ItemMode::OnGround, location: ground, code: b"gld ", gold: Some(5000) },
    ];
    for w in cases {
        let raw = bytes(w.frame);
        let (p, n) = decode_item_packet(&raw).unwrap().unwrap();
        let f = w.frame;
        assert_eq!(n, raw.len(), "{f}");
        assert_eq!(p.action, w.action, "{f}");
        assert_eq!(p.item_id, w.id, "{f}");
        assert_eq!(p.owner, w.owner, "{f}");
        assert_eq!(p.item.mode, Some(w.mode), "{f}");
        assert_eq!(p.item.location, Some(w.location), "{f}");
        assert_eq!(p.item.base, Some(ItemBase::Code(ItemCode(*w.code))), "{f}");
        assert_eq!(p.item.compact_gold(), w.gold, "{f}");
        assert_eq!(p.item.stop, Some(ItemStop::Tables), "{f}");
    }
}

/// Decode support. Monster motion through `monsters::decode`, skills and missiles through `ServerMessage::decode`,
/// each re-encoded byte-exact.
#[test]
fn monster_motion_skill_and_area_frames_decode() {
    use d2_gs::d2gs::Position;
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_gs::monsters::{self, mode, Aim, Life128, MonsterPacket, ServerUnitId, UnitRef};
    use d2_gs::skill_casts::CastPacket;

    let pos = |x, y| Position { x, y };
    // 0x67 walk to a destination: action 1 = WL untargeted, 1 path step, path type 7, velocity 75 %, max distance 5.
    let raw = bytes("670100000001121695150100074b0005");
    let (p, n) = monsters::decode(&raw).unwrap().unwrap();
    assert_eq!(n, raw.len());
    assert_eq!(
        p,
        MonsterPacket::Move { id: ServerUnitId(1), action: 1, position: pos(5650, 5525), steps_or_distance: 1, hit_class: 0, path_type: 7, velocity_percent: 75, max_distance_or_life: 5 }
    );
    assert_eq!(p.modes(), vec![mode::WALK]);
    // 0x68 walk toward a unit (the player, type 0 id 1): action 0 = WL targeted, position = current position.
    let raw = bytes("68130000000066146c16000100000001000d4b0005");
    let (p, _) = monsters::decode(&raw).unwrap().unwrap();
    let player = UnitRef { unit_type: 0, id: ServerUnitId(1) };
    assert_eq!(
        p,
        MonsterPacket::MoveToTarget { id: ServerUnitId(0x13), action: 0, position: pos(5222, 5740), target: player, steps_or_distance: 1, hit_class: 0, path_type: 13, velocity_percent: 75, max_distance_or_life: 5 }
    );
    assert_eq!(p.modes(), vec![mode::WALK]);
    assert_eq!(p.aim(), Some(Aim::Unit(player)));
    // 0x6D stop: back to NU at the current position, life 128/128.
    let (p, _) = monsters::decode(&bytes("6d010000001516931580")).unwrap().unwrap();
    assert_eq!(p, MonsterPacket::Stop { id: ServerUnitId(1), position: pos(5653, 5523), life: Life128(128) });
    assert_eq!(p.modes(), vec![mode::NEUTRAL]);

    let cast = |hex: &str| {
        let raw = bytes(hex);
        let m = ServerMessage::decode(&raw).unwrap();
        assert_eq!(m.encode(), raw, "{hex}");
        match m {
            ServerMessage::Cast(c) => c,
            other => panic!("{hex}: {other:?}"),
        }
    };
    // 0x4D another player's skill at a point, as the second player sees it: Fire Wall (51) level 35.
    assert_eq!(
        cast("4d00010000003300000023931451160000"),
        CastPacket::AtPoint { queued: false, unit_type: 0, unit_id: 1, skill: 51, level: 35, x: 5267, y: 5713, item_effect: 0 }
    );
    // Fire Bolt (36) at a point.
    assert_eq!(
        cast("4d00010000002400000023251518130000"),
        CastPacket::AtPoint { queued: false, unit_type: 0, unit_id: 1, skill: 36, level: 35, x: 5413, y: 4888, item_effect: 0 }
    );
    // 0x9A the own player's item skill at a point: the level-up Nova (48) proc of an amulet.
    assert_eq!(
        cast("9a000100000030000000017e0ec4130000"),
        CastPacket::AtPoint { queued: true, unit_type: 0, unit_id: 1, skill: 48, level: 1, x: 3710, y: 5060, item_effect: 0 }
    );
    // 0x4C a monster skill on a unit: monster 1, skill 10, level 25, on unit type 1 id 0x13.
    assert_eq!(
        cast("4c01010000000a001901130000000000"),
        CastPacket::OnUnit { queued: false, unit_type: 1, unit_id: 1, skill: 10, level: 25, target_type: 1, target_id: 0x13, item_effect: 0 }
    );

    // 0x73 missile sync for a ClientSend missile already in the world when a unit comes into view:
    // missiles.txt row 69 `firewall`, owner player 1, level 35, current frame 8.
    let raw = bytes("730000000045006e140000571600000000000000000000080000010000002300");
    let m = ServerMessage::decode(&raw).unwrap();
    assert_eq!(m.encode(), raw);
    let ServerMessage::Missile(s) = m else { panic!("{m:?}") };
    assert_eq!((s.missile, s.x, s.y, s.current_frame, s.unit_type, s.unit_id, s.level, s.pierce), (69, 5230, 5719, 8, 0, 1, 35, 0));
}

/// The messages around a drink and a gold drop or pickup. A drink (C2S 0x26) is answered by 0x3F (cursor 0xFF, item
/// id, skill 0xFFFF), the 0x9C / 0x9D belt frames above, and 0xA9 for state 100 `healthpot` (states.txt) on the
/// player. Gold: the player's stat 14 `gold` comes as 0x1E (or 0x1F above 65535) with the new
/// total after a drop; a pickup of up to 255 gold comes as 0x19 with the amount added, a larger one as the new total.
#[test]
fn drink_and_gold_side_messages_decode() {
    use d2_gs::d2gs_messages::{s2c, ServerMessage};
    let cases = [
        ("3fff04000000ffff", ServerMessage::UseStackableItem(s2c::UseStackableItem { cursor: 0xFF, item_id: 4, skill: 0xFFFF })),
        ("a9000100000064", ServerMessage::EndState(s2c::EndState { unit_type: 0, unit_id: 1, state: 100 })),
        ("1e0efce9", ServerMessage::StatWord(s2c::StatWord { stat: 14, value: 59900 })), // after dropping 100 of 60000
        ("1964", ServerMessage::GoldSmall(s2c::GoldSmall { amount: 100 })),              // picking the 100 up again
        ("1e0e60ea", ServerMessage::StatWord(s2c::StatWord { stat: 14, value: 60000 })), // picking up the 5000 pile
    ];
    for (hex, want) in cases {
        let raw = bytes(hex);
        let m = ServerMessage::decode(&raw).unwrap();
        assert_eq!(m, want, "{hex}");
        assert_eq!(m.encode(), raw, "{hex}");
    }
}
