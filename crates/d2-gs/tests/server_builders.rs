//! Frames as the d2-server game server writes them, one per message it assembles by hand: each must frame
//! with the 1.14d sizer, decode through the catalogue and re-encode to the same bytes. The 0x3E bit body is
//! also checked through the `item_stat_update` layout.

use d2_gs::d2gs_messages::{s2c, s2c_frame_len, FrameLen, ServerMessage};
use d2_gs::item_commands::{parse_item_stat, ItemGuid, ItemStat};
use d2_gs::layout::item_stat_update::{ItemStatUpdate, LayerValue, SizedValue, WideValue};

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// (opcode, d2-server builder, frame).
const FRAMES: &[(u8, &str, &str)] = &[
    (0x06, "control: game exit", "06"),
    (0x0A, "remove unit", "0a0001000000"),
    (0x0C, "monster hit", "0c012500000013003f"),
    (0x0D, "player mode message", "0d000100000007791114120064"),
    (0x0F, "player walk to point", "0f00020000000129144b140029144914"),
    (0x10, "player walk to unit", "1000020000000001443322115d007500"),
    (0x11, "player get hit", "1100010000009700"),
    (0x15, "reassign unit", "1500010000006300910001"),
    (0x16, "nearby positions", "16160001000100000059007900000000000000000000"),
    (0x1D, "byte attribute", "1d0600"),
    (0x1E, "word attribute", "1e070032"),
    (0x1F, "dword attribute", "1f0700600400"),
    (0x20, "attribute update", "20020000000c12000000"),
    (0x22, "item quantity skill", "22000001000000d900000000"),
    (0x23, "selected skill", "230001000000010700ffffffff"),
    (0x2C, "play sound", "2c00020000002000"),
    (0x3E, "update item stats (quantity)", "3e07221a110300"),
    (0x3E, "update item stats (charged skill)", "3e0902322ba0e04002"),
    (0x3F, "use stackable item", "3fff00000000ffff"),
    (0x42, "clear cursor", "420001000000"),
    (0x47, "item relator", "4700000100000000000000"),
    (0x48, "item requirements met", "4800000100000000000000"),
    (0x50, "quest special", "500400040002000100030000000000"),
    (0x57, "unique monster mods", "5746000000010000000000000000"),
    (0x58, "ui state", "58120000000100"),
    (0x5D, "quest flags", "5d04000c0000"),
    (0x61, "quest state byte", "6102"),
    (0x63, "waypoint menu", "633d000000020101020c0000000000000000000000"),
    (0x67, "monster move to point", "672500000001580076000100074b0005"),
    (0x68, "monster move to unit", "68571368241858007500014030201001000d240005"),
    (0x69, "monster state", "692500000009570075002800"),
    (0x6B, "monster attack", "6b390000000c000000000000c213780d"),
    (0x6C, "monster cast at unit", "6c170000000f00010000000027121412"),
    (0x6D, "monster position", "6d060000005211091280"),
    (0x74, "corpse assign", "74000100000003000000"),
    (0x75, "party relationship", "7502000000ffff120000000000"),
    (0x76, "unit in sight", "760001000000"),
    (0x77, "trade action", "7700"),
    (0x7A, "summon log", "7a000000000000000001000000"),
    (0x7C, "use done", "7c0402000000"),
    (0x7F, "ally party info (pet)", "7f000100000064000000"),
    (0x97, "swap weapons", "97"),
    (0x9B, "hireling list", "9b560d3c000000"),
    (0x9E, "byte stat", "9e0c0100000003"),
    (0x9F, "word stat", "9f0d010000008813"),
    (0xA0, "dword stat", "a01e00050000000e0100"),
    (0xA3, "aura skill", "a301120101000122000000012000000076d5730a00000000"),
    (0xA4, "baal wave", "a43e00"),
    (0xA5, "skill bar", "a500010000009700"),
    (0xA7, "delayed state", "a701443322112a"),
    (0xA8, "set state", "a801443322110b2aacfc0f"),
    (0xA9, "end state", "a901443322112a"),
    (0xAA, "add unit state", "aa01150000000a69fe01"),
    (0xAB, "unit life", "ab012000000068"),
    (0xAC, "monster assign", "ac25000000020057007500800e01"),
    (0xB0, "connection terminated", "b0"),
    (0xB4, "server timeout", "b407000000"),
];

#[test]
fn every_hand_built_frame_frames_decodes_and_reencodes() {
    let mut failures = Vec::new();
    for &(op, what, h) in FRAMES {
        let frame = hex(h);
        assert_eq!(frame[0], op, "{what}: opcode");
        if s2c_frame_len(&frame) != FrameLen::Complete(frame.len()) {
            failures.push(format!("{op:02X} {what}: sizer {:?} for {} bytes", s2c_frame_len(&frame), frame.len()));
            continue;
        }
        match ServerMessage::decode(&frame) {
            Ok(m) if m.encode() == frame => {}
            Ok(m) => failures.push(format!("{op:02X} {what}: re-encode {:02x?}", m.encode())),
            Err(e) => failures.push(format!("{op:02X} {what}: decode {e:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

fn item_stat_body(frame: &str) -> (Vec<u8>, ItemStatUpdate) {
    let frame = hex(frame);
    let ServerMessage::ItemStats(s2c::ItemStats { data }) = ServerMessage::decode(&frame).unwrap() else {
        panic!("not 0x3E")
    };
    let body = ItemStatUpdate::decode(&data).unwrap();
    assert_eq!(body.encode(), data, "body re-encode");
    (frame, body)
}

fn narrow(v: u8) -> SizedValue {
    SizedValue { wide: false, narrow: Some(v), wide_value: None }
}

fn word(v: u16) -> SizedValue {
    SizedValue { wide: true, narrow: None, wide_value: Some(WideValue { long: false, word: Some(v), dword: None }) }
}

fn dword(v: u32) -> SizedValue {
    SizedValue { wide: true, narrow: None, wide_value: Some(WideValue { long: true, word: None, dword: Some(v) }) }
}

fn layer(v: u16) -> LayerValue {
    match u8::try_from(v) {
        Ok(b) => LayerValue { wide: false, narrow: Some(b), word: None },
        Err(_) => LayerValue { wide: true, narrow: None, word: Some(v) },
    }
}

#[test]
fn item_stat_update_bodies_decode_and_agree_with_the_item_command_parser() {
    let (frame, body) = item_stat_body("3e07221a110300");
    assert_eq!(
        body,
        ItemStatUpdate {
            item: narrow(17),
            equipped: true,
            stat: 70,
            value: narrow(49),
            layer: layer(0),
            trailing: vec![],
        }
    );
    assert_eq!(parse_item_stat(&frame), Some(ItemStat { item: ItemGuid(17), stat: 70, value: 49, layer: 0 }));

    let (frame, body) = item_stat_body("3e0902322ba0e04002");
    assert_eq!(
        body,
        ItemStatUpdate {
            item: narrow(1),
            equipped: true,
            stat: 204,
            value: word(1281),
            layer: layer(2307),
            trailing: vec![],
        }
    );
    assert_eq!(parse_item_stat(&frame), Some(ItemStat { item: ItemGuid(1), stat: 204, value: 1281, layer: 2307 }));

    // Every width at its wide form, packed as the server's writer packs it.
    let frame = "3e0ce359d148fc1f8dc4d200";
    let (_, body) = item_stat_body(frame);
    let built = ItemStatUpdate {
        item: dword(0x1234_5678),
        equipped: true,
        stat: 0x1FF,
        value: word(0x1234),
        layer: layer(0x1A5),
        trailing: vec![],
    };
    assert_eq!(body, built);
    let mut whole = vec![0x3E, 0];
    whole.extend(built.encode());
    whole[1] = whole.len() as u8;
    assert_eq!(whole, hex(frame));
}

/// The server queues 0x3E as a fixed 34-byte block whose size byte counts only the used bytes, so the
/// receiver frames the zero tail as one-byte 0x00 messages.
#[test]
fn the_fixed_34_byte_item_stat_block_frames_as_the_message_and_zero_messages() {
    let mut block = hex("3e07221a110300");
    block.resize(34, 0);
    let mut at = 0;
    let mut frames = Vec::new();
    while at < block.len() {
        let FrameLen::Complete(n) = s2c_frame_len(&block[at..]) else { panic!("unframed at {at}") };
        frames.push((block[at], n));
        at += n;
    }
    assert_eq!(frames[0], (0x3E, 7));
    assert_eq!(frames.len(), 28);
    assert!(frames[1..].iter().all(|&f| f == (0x00, 1)));
}

/// The life comes before the unit id: a frame written the other way round decodes with the fields
/// swapped. The catalogue puts the life at byte 2 and the unit id at byte 4.
#[test]
fn ally_party_info_field_order() {
    let pet = ServerMessage::decode(&hex("7f000100000064000000")).unwrap();
    assert_eq!(
        pet,
        ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo { is_player: 0, life_percent: 1, unit_id: 0x0064_0000, area: 0 })
    );
    let catalogue = ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo { is_player: 0, life_percent: 100, unit_id: 1, area: 0 });
    assert_eq!(catalogue.encode(), hex("7f006400010000000000"));
}
