//! World objects from the game server: decoding of the object assignment message 0x51, and the tracker that keeps
//! the original stash object (objects.txt class 267) for the client's world state. No network I/O, no UI dependency,
//! no interaction: nothing here sends a command (an interact needs confirmed world picking first).
//!
//! Message facts:
//! - 0x51 (14 bytes): id 0x51, unit type (u8), unit GUID (u32 LE), object class (u16 LE), x (u16 LE), y (u16 LE),
//!   object param (u8), interact type (u8).
//! - The server sends it for every object that enters the client's view: unit type 2, the unit id, the class
//!   id, the unit's coordinates (world subtiles), the object's animation mode in the param byte and the interact type
//!   of the object data.
//! - Framing: 0x51 is a fixed 14 bytes. The world layout already frames it as `object_assignment: opaque(13)`.
//! - Removal: 0x0A (6 bytes: id, unit type, GUID), sent when the unit leaves the client's view or is freed. The
//!   client already decodes it for every unit type as `monsters::MonsterPacket::Removed`.
//! - Class 267 is the stash, the objects.txt record index of the stash.
//!
//! Tracker rules:
//! - An assignment of class 267 sets the stash (identity, position, the mode and interact type sent with it). A later
//!   one replaces it.
//! - A removal with unit type 2 and the stash's GUID clears it; another unit type or GUID does not.
//! - An assignment of another class with the stash's GUID clears it (the GUID now names another object).
//! - Act reset (a new act loads) clears it; the old act's units are gone.
//! - The mode is the one sent with the assignment. Object state changes (message 0x0E) are not decoded, so it is the
//!   spawn mode, not a live state.

use crate::d2gs::Position;

/// Server message id.
pub const SRV_OBJECT_ASSIGN: u8 = 0x51;
/// Whole message length with its id (1.14d size table).
pub const OBJECT_ASSIGN_LEN: usize = 14;
/// Unit type of an object.
pub const UNIT_OBJECT: u8 = 2;
/// objects.txt class of the stash.
pub const OBJECT_STASH: u16 = 267;

/// Server message 0x51 for an object (unit type 2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectAssign {
    pub guid: u32,
    /// objects.txt record index.
    pub class: u16,
    /// World subtile coordinates.
    pub position: Position,
    /// The object's animation mode when it was sent.
    pub mode: u8,
    /// Interact type of the object data.
    pub interact_type: u8,
}

impl ObjectAssign {
    /// `packet` = the whole 14-byte message, id included. `None` for another length, id or unit type.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != OBJECT_ASSIGN_LEN || packet[0] != SRV_OBJECT_ASSIGN || packet[1] != UNIT_OBJECT {
            return None;
        }
        let u16_at = |i: usize| u16::from_le_bytes([packet[i], packet[i + 1]]);
        Some(Self {
            guid: u32::from_le_bytes(packet[2..6].try_into().ok()?),
            class: u16_at(6),
            position: Position { x: u16_at(8), y: u16_at(10) },
            mode: packet[12],
            interact_type: packet[13],
        })
    }
}

/// The stash object as the server assigned it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StashUnit {
    pub guid: u32,
    pub position: Position,
    /// Mode sent with the assignment (module note: not a live state).
    pub spawn_mode: u8,
    pub interact_type: u8,
}

/// Keeps the stash object of the current act (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StashTracker {
    stash: Option<StashUnit>,
}

#[cfg(feature = "client")]
impl StashTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stash(&self) -> Option<&StashUnit> {
        self.stash.as_ref()
    }

    /// Feed every decoded 0x51. Returns true when the stash changed.
    pub fn on_assign(&mut self, assign: &ObjectAssign) -> bool {
        let before = self.stash;
        if assign.class == OBJECT_STASH {
            self.stash = Some(StashUnit {
                guid: assign.guid,
                position: assign.position,
                spawn_mode: assign.mode,
                interact_type: assign.interact_type,
            });
        } else if self.stash.is_some_and(|s| s.guid == assign.guid) {
            self.stash = None;
        }
        before != self.stash
    }

    /// Feed every 0x0A removal. Returns true when the stash was removed.
    pub fn on_removed(&mut self, unit_type: u8, guid: u32) -> bool {
        if unit_type == UNIT_OBJECT && self.stash.is_some_and(|s| s.guid == guid) {
            self.stash = None;
            return true;
        }
        false
    }

    /// A new act loaded.
    pub fn reset_act(&mut self) {
        self.stash = None;
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    use super::*;

    /// A 0x51 message.
    pub(crate) fn assign(unit_type: u8, guid: u32, class: u16, x: u16, y: u16, mode: u8, interact: u8) -> Vec<u8> {
        let mut p = vec![SRV_OBJECT_ASSIGN, unit_type];
        p.extend_from_slice(&guid.to_le_bytes());
        for v in [class, x, y] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(&[mode, interact]);
        p
    }

    #[test]
    fn object_assign_layout() {
        let p = assign(UNIT_OBJECT, 0x0102_0304, OBJECT_STASH, 25_117, 5_082, 0, 0);
        assert_eq!(p.len(), OBJECT_ASSIGN_LEN);
        assert_eq!(&p[6..8], &[0x0B, 0x01]);
        let a = ObjectAssign::parse(&p).unwrap();
        assert_eq!((a.guid, a.class, a.position, a.mode, a.interact_type), (0x0102_0304, 267, Position { x: 25_117, y: 5_082 }, 0, 0));
        assert_eq!(ObjectAssign::parse(&assign(1, 1, OBJECT_STASH, 0, 0, 0, 0)), None, "only unit type 2");
        assert_eq!(ObjectAssign::parse(&p[..13]), None);
        let mut long = p.clone();
        long.push(0);
        assert_eq!(ObjectAssign::parse(&long), None);
    }

    #[test]
    fn stash_identity_position_and_removal() {
        let parse = |guid, class, x| ObjectAssign::parse(&assign(UNIT_OBJECT, guid, class, x, 5_082, 0, 0)).unwrap();
        let mut t = StashTracker::new();
        assert!(!t.on_assign(&parse(7, 59, 100)), "another object class is not the stash");
        assert_eq!(t.stash(), None);
        assert!(t.on_assign(&parse(9, OBJECT_STASH, 25_117)));
        assert_eq!(t.stash(), Some(&StashUnit { guid: 9, position: Position { x: 25_117, y: 5_082 }, spawn_mode: 0, interact_type: 0 }));
        assert!(!t.on_assign(&parse(9, OBJECT_STASH, 25_117)), "the same assignment again changes nothing");
        assert!(!t.on_removed(1, 9), "a monster removal with the same GUID");
        assert!(!t.on_removed(UNIT_OBJECT, 8), "another object");
        assert!(t.on_removed(UNIT_OBJECT, 9));
        assert_eq!(t.stash(), None);
        assert!(!t.on_removed(UNIT_OBJECT, 9));
    }

    #[test]
    fn stash_act_reset_and_guid_reuse() {
        let parse = |guid, class| ObjectAssign::parse(&assign(UNIT_OBJECT, guid, class, 1, 2, 0, 0)).unwrap();
        let mut t = StashTracker::new();
        t.on_assign(&parse(9, OBJECT_STASH));
        t.reset_act();
        assert_eq!(t.stash(), None);
        t.on_assign(&parse(9, OBJECT_STASH));
        assert!(!t.on_assign(&parse(10, 59)));
        assert!(t.stash().is_some());
        assert!(t.on_assign(&parse(9, 59)), "the GUID now names another object");
        assert_eq!(t.stash(), None);
        t.on_assign(&parse(9, OBJECT_STASH));
        assert!(t.on_assign(&parse(11, OBJECT_STASH)), "a later stash replaces the earlier one");
        assert_eq!(t.stash().map(|s| s.guid), Some(11));
    }
}
