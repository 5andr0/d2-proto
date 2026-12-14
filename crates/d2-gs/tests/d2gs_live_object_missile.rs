//! S2C 0x0E object state and S2C 0x73 missile sync.
//!
//! 0x0E: the server writes the targetable byte as the boolean `(unit flags >> 1) & 1`, so a targetable object
//! carries 1, not the masked value 2. The mode is the 16-bit anim mode, zero-extended to the u32.
//!
//! 0x73: sent only when a missiles.txt `ClientSend` missile enters a client's view (a room added to the client, or the
//! missile moving into a room the client sees), never when it is created. The first path point is written only while
//! the missile's path velocity is nonzero; the client aims the new missile at it only when both coordinates are
//! nonzero, and a nonzero pierce byte sets stat 328.

use d2_gs::d2gs_messages::{s2c, ServerMessage};
use d2_gs::skill_casts::CastPacket;

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect()
}

#[test]
fn object_state_targetable_is_a_boolean() {
    // (frame, unit id, targetable, mode): a door press on Jail Level 1 and two fixture frames, one targetable, one
    // not.
    let cases = [
        ("0e021c000000030102000000", 0x1c, true, 2),
        ("0e0211000000030102000000", 0x11, true, 2),
        ("0e0213000000030002000000", 0x13, false, 2),
    ];
    for (hex, id, targetable, mode) in cases {
        let raw = bytes(hex);
        assert!(raw[7] <= 1, "{hex}: the targetable byte is 0 or 1");
        let m = ServerMessage::decode(&raw).unwrap();
        assert_eq!(m.encode(), raw, "{hex}");
        let ServerMessage::Cast(CastPacket::ObjectState { unit_type, unit_id, message, targetable: t, anim_mode }) = m
        else {
            panic!("{hex}: {m:?}")
        };
        assert_eq!((unit_type, unit_id, message, t, anim_mode), (2, id, 3, targetable, mode), "{hex}");
    }
}

#[test]
fn missile_sync_first_point_and_owner() {
    let missile = |hex: &str| {
        let raw = bytes(hex);
        let m = ServerMessage::decode(&raw).unwrap();
        assert_eq!(m.encode(), raw, "{hex}");
        let ServerMessage::Missile(s) = m else { panic!("{hex}: {m:?}") };
        assert_eq!(s.zero_01, 0, "{hex}: 0x01..0x05 is never written");
        s
    };
    // A player's Fire Wall reaching the second player as it comes into view. Row 68 `firewallmaker`
    // moves, so its first path point is set.
    let maker = missile("730000000044009314000051160000931400004b1600004d0000010000002300");
    assert_eq!(
        maker,
        s2c::Missile {
            zero_01: 0,
            missile: 68,
            x: 5267,
            y: 5713,
            first_x: 5267,
            first_y: 5707,
            current_frame: 77,
            unit_type: 0,
            unit_id: 1,
            level: 35,
            pierce: 0
        }
    );
    // Row 69 `firewall`, a standing flame: no first point.
    let flame = missile("730000000045006e140000571600000000000000000000080000010000002300");
    assert_eq!((flame.missile, flame.first_x, flame.first_y, flame.current_frame), (69, 0, 0, 8));
    // Row 420 `catapult plague cloud` owned by a monster (unit type 1, GUID 0x15a), level 8.
    let cloud = missile("7300000000a401e80d0000cf110000e80d0000cf1100003e00015a0100000800");
    assert_eq!(
        (cloud.missile, cloud.x, cloud.y, cloud.first_x, cloud.first_y, cloud.current_frame),
        (420, 3560, 4559, 3560, 4559, 62)
    );
    assert_eq!((cloud.unit_type, cloud.unit_id, cloud.level, cloud.pierce), (1, 0x15a, 8, 0));
}
