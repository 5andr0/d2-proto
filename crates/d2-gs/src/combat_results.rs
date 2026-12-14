//! Combat results (S2C 0xAD) for saved D2R world streams. The live session keeps its existing decoder.

use std::io;

use crate::d2gs::{WorldEvent, decode_world};
use crate::monsters::{ServerUnitId, UnitRef};

pub const COMBAT_RESULT_OPCODE: u8 = 0xAD;
pub const COMBAT_RESULT_LEN: usize = 12;

/// A combat result (S2C 0xAD, 12 bytes): attacker and target GUIDs, a flag byte, damage and hit class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CombatResult {
    pub attacker: UnitRef,
    pub target: UnitRef,
    pub landed: bool,
    /// Raw second flag; meaning unknown.
    pub secondary: bool,
    /// Damage divided by the target's maximum life and scaled to 0–255.
    pub damage_255: u8,
    /// Low nibble hit class, high nibble element.
    pub hit_class: u8,
}

impl CombatResult {
    /// Parse one complete frame. Unit types retain their three wire bits.
    pub fn parse(frame: &[u8]) -> Option<Self> {
        let &[COMBAT_RESULT_OPCODE, a0, a1, a2, a3, t0, t1, t2, t3, flags, damage_255, hit_class] = frame else {
            return None;
        };
        Some(Self {
            attacker: UnitRef { unit_type: flags & 0x07, id: ServerUnitId(u32::from_le_bytes([a0, a1, a2, a3])) },
            target: UnitRef { unit_type: (flags >> 3) & 0x07, id: ServerUnitId(u32::from_le_bytes([t0, t1, t2, t3])) },
            landed: flags & 0x40 != 0,
            secondary: flags & 0x80 != 0,
            damage_255,
            hit_class,
        })
    }
}

/// Explicit offline replay entry point for saved D2R combat results and the existing compatible world frames.
/// Callers select this decoder for that source. The network session continues to call `decode_world` directly.
pub fn decode_offline_world(data: &[u8]) -> io::Result<Option<(WorldEvent, usize)>> {
    if data.first() != Some(&COMBAT_RESULT_OPCODE) {
        return decode_world(data);
    }
    Ok(data.get(..COMBAT_RESULT_LEN).and_then(CombatResult::parse)
        .map(|result| (WorldEvent::CombatResult(result), COMBAT_RESULT_LEN)))
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    // Synthetic frame. Asymmetric GUID bytes and all result fields detect shifted reads.
    const FRAME: [u8; COMBAT_RESULT_LEN] = [0xAD, 0x44, 0x33, 0x22, 0x11, 0xD4, 0xC3, 0xB2, 0xA1, 0xEA, 0x71, 0xB6];

    #[test]
    fn combat_result_retains_each_wire_field() {
        assert_eq!(CombatResult::parse(&FRAME), Some(CombatResult {
            attacker: UnitRef { unit_type: 2, id: ServerUnitId(0x1122_3344) },
            target: UnitRef { unit_type: 5, id: ServerUnitId(0xA1B2_C3D4) },
            landed: true,
            secondary: true,
            damage_255: 0x71,
            hit_class: 0xB6,
        }));
        let mut wrong = FRAME;
        wrong[0] = 0xAC;
        assert_eq!(CombatResult::parse(&wrong), None);
        for (wire, landed, secondary) in [(0x08, false, false), (0x48, true, false), (0x88, false, true)] {
            let mut frame = FRAME;
            frame[9] = wire;
            let result = CombatResult::parse(&frame).unwrap();
            assert_eq!((result.attacker.unit_type, result.target.unit_type), (0, 1));
            assert_eq!((result.landed, result.secondary), (landed, secondary));
        }
    }

    #[test]
    fn offline_replay_frames_partial_and_adjacent_records() {
        let mut saved = FRAME.to_vec();
        saved.extend_from_slice(&FRAME);
        saved.push(0x04);
        assert_eq!(CombatResult::parse(&saved), None, "exact frame only");
        for cut in 0..COMBAT_RESULT_LEN {
            assert_eq!(decode_offline_world(&saved[..cut]).unwrap(), None, "fragment {cut}");
        }
        let expected = WorldEvent::CombatResult(CombatResult::parse(&FRAME).unwrap());
        let (first, consumed) = decode_offline_world(&saved).unwrap().unwrap();
        assert_eq!((first, consumed), (expected.clone(), COMBAT_RESULT_LEN));
        let (next, next_len) = decode_offline_world(&saved[consumed..]).unwrap().unwrap();
        assert_eq!((next, next_len), (expected, COMBAT_RESULT_LEN));
        assert_eq!(decode_offline_world(&saved[consumed + next_len..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
        assert!(decode_world(&FRAME).is_err(), "live legacy decoder keeps its opcode table");
    }
}
