//! Skill casts of the 1.14d game edge: the client's cast commands (left / right hand, at a point / on a unit, the
//! press and the held repeat) and the server's cast, hit and unit messages that every cast produces. No network I/O:
//! root writes the encoded command on its `Session` and feeds the decoded messages to its reducers.
//!
//! 1.14d behaviour:
//! - Client layouts: 0x05 / 0x08 / 0x0C / 0x0F are 5 bytes `[op, x u16, y u16]` (act subtiles); 0x06 / 0x07 / 0x09
//!   / 0x0A / 0x0D / 0x0E / 0x10 / 0x11 are 9 bytes `[op, unit type u32, unit GUID u32]`.
//! - Server handling: 0x05 / 0x08 use the left skill at the point (0x08: the held repeat), 0x0C / 0x0F the right
//!   skill (0x0F held); 0x06 / 0x09 left on a unit (0x09 held), 0x0D / 0x10 right on a unit (0x10 held); 0x07 / 0x0A
//!   / 0x0E / 0x11 are the Shift (stand still) variants on a unit. A wrong size aborts the client (3). No selected
//!   skill on that hand also aborts (3). A point more than 50 subtiles from the player is not used (after 25 game
//!   frames of such points the server answers 0x15 with the player's position). A dead player's cast is ignored.
//!   With no mana the server sends 0x5A `CANTDOTHAT`; a usable skill changes the player's mode toward the point.
//! - The server does not echo the caster's own cast: it sends 0x4C (target in the client's rooms) or 0x4D (else, at
//!   the unit's first path point) only when the skill flag 4 is set or the unit is not the client's own player. So
//!   0x4C / 0x4D are the casts of other units (other players, summons, and the local player in the flag-4 case); the
//!   local cast is presented when the command is written, as the original client starts its own mode and client
//!   missiles (`skills.txt` `cltdofunc` / `cltmissile`).
//! - Server layouts (sizes in parentheses):
//!   - 0x4C / 0x99 (16): unit type u8, unit GUID u32, skill u16, level u8, target type u8, target GUID u32,
//!     item effect u16. 0x99 is the queued variant (sent when the unit is added to the client).
//!   - 0x4D / 0x9A (17): unit type u8, unit GUID u32, skill u32, level u8, x u16, y u16, item effect u16.
//!   - 0x0C (9) unit hit: unit type u8, unit GUID u32, message u8, hit class u8, life u8 (percent of 128).
//!   - 0x0D (13) player hit / stop: unit type u8, unit GUID u32, hit class u8, x u16, y u16, hit type u8, life u8.
//!   - 0x0E (12) object state: unit type u8, unit GUID u32, message u8, targetable u8, anim mode u32.
//!   - 0x10 (16) player to target: unit type u8, unit GUID u32, flags u8, target type u8, target GUID u32, x u16, y u16.
//!   - 0x11 (8) unit overlay: unit type u8, unit GUID u32, overlay u16.

#[cfg(feature = "client")]
use std::io::{self, Write};

/// Which hand's selected skill a cast uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CastHand {
    Left,
    Right,
}

/// A press or the held repeat (the button stays down; the original client resends every cast).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CastRepeat {
    Press,
    Held,
}

/// Where a cast goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CastTarget {
    /// Act subtile point.
    Point { x: u16, y: u16 },
    /// A unit (classic unit type: 0 player, 1 monster, 2 object, 3 missile, 4 item, 5 tile).
    Unit { unit_type: u32, unit_id: u32 },
}

/// One client cast command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CastCommand {
    pub hand: CastHand,
    pub repeat: CastRepeat,
    pub target: CastTarget,
    /// Shift held: stand still on a unit target (0x07 / 0x0A / 0x0E / 0x11). Points have no Shift opcode.
    pub stand: bool,
}

impl CastCommand {
    pub fn opcode(&self) -> u8 {
        use {CastHand::*, CastRepeat::*};
        match (self.target, self.hand, self.repeat, self.stand) {
            (CastTarget::Point { .. }, Left, Press, _) => 0x05,
            (CastTarget::Point { .. }, Left, Held, _) => 0x08,
            (CastTarget::Point { .. }, Right, Press, _) => 0x0C,
            (CastTarget::Point { .. }, Right, Held, _) => 0x0F,
            (CastTarget::Unit { .. }, Left, Press, false) => 0x06,
            (CastTarget::Unit { .. }, Left, Press, true) => 0x07,
            (CastTarget::Unit { .. }, Left, Held, false) => 0x09,
            (CastTarget::Unit { .. }, Left, Held, true) => 0x0A,
            (CastTarget::Unit { .. }, Right, Press, false) => 0x0D,
            (CastTarget::Unit { .. }, Right, Press, true) => 0x0E,
            (CastTarget::Unit { .. }, Right, Held, false) => 0x10,
            (CastTarget::Unit { .. }, Right, Held, true) => 0x11,
        }
    }

    /// The frame, through the catalogue layouts (`spec/d2gs/catalogue.toml`).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        self.frame()
    }

    #[cfg(any(feature = "client", feature = "server"))]
    pub(crate) fn frame(&self) -> Vec<u8> {
        use crate::d2gs_messages::{c2s, ClientOwnerLayout as L};
        let layout = match (self.opcode(), self.target) {
            (0x05, CastTarget::Point { x, y }) => L::LeftSkillAt(c2s::LeftSkillAt { x, y }),
            (0x08, CastTarget::Point { x, y }) => L::LeftSkillAtHeld(c2s::LeftSkillAtHeld { x, y }),
            (0x0C, CastTarget::Point { x, y }) => L::RightSkillAt(c2s::RightSkillAt { x, y }),
            (0x0F, CastTarget::Point { x, y }) => L::RightSkillAtHeld(c2s::RightSkillAtHeld { x, y }),
            (0x06, CastTarget::Unit { unit_type, unit_id }) => L::LeftSkillOn(c2s::LeftSkillOn { unit_type, unit_id }),
            (0x07, CastTarget::Unit { unit_type, unit_id }) => L::LeftSkillOnStand(c2s::LeftSkillOnStand { unit_type, unit_id }),
            (0x09, CastTarget::Unit { unit_type, unit_id }) => L::LeftSkillOnHeld(c2s::LeftSkillOnHeld { unit_type, unit_id }),
            (0x0A, CastTarget::Unit { unit_type, unit_id }) => L::LeftSkillOnStandHeld(c2s::LeftSkillOnStandHeld { unit_type, unit_id }),
            (0x0D, CastTarget::Unit { unit_type, unit_id }) => L::RightSkillOn(c2s::RightSkillOn { unit_type, unit_id }),
            (0x0E, CastTarget::Unit { unit_type, unit_id }) => L::RightSkillOnStand(c2s::RightSkillOnStand { unit_type, unit_id }),
            (0x10, CastTarget::Unit { unit_type, unit_id }) => L::RightSkillOnHeld(c2s::RightSkillOnHeld { unit_type, unit_id }),
            (0x11, CastTarget::Unit { unit_type, unit_id }) => L::RightSkillOnStandHeld(c2s::RightSkillOnStandHeld { unit_type, unit_id }),
            (op, target) => unreachable!("cast opcode 0x{op:02x} with {target:?}"),
        };
        layout.frame()
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The command of a client frame (fixtures and the offline host).
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        use crate::d2gs_messages::ClientOwnerLayout as L;
        use {CastHand::*, CastRepeat::*};
        let point = |x, y| CastTarget::Point { x, y };
        let unit = |unit_type, unit_id| CastTarget::Unit { unit_type, unit_id };
        let (hand, repeat, stand, target) = match L::decode(b).ok()? {
            L::LeftSkillAt(m) => (Left, Press, false, point(m.x, m.y)),
            L::LeftSkillAtHeld(m) => (Left, Held, false, point(m.x, m.y)),
            L::RightSkillAt(m) => (Right, Press, false, point(m.x, m.y)),
            L::RightSkillAtHeld(m) => (Right, Held, false, point(m.x, m.y)),
            L::LeftSkillOn(m) => (Left, Press, false, unit(m.unit_type, m.unit_id)),
            L::LeftSkillOnStand(m) => (Left, Press, true, unit(m.unit_type, m.unit_id)),
            L::LeftSkillOnHeld(m) => (Left, Held, false, unit(m.unit_type, m.unit_id)),
            L::LeftSkillOnStandHeld(m) => (Left, Held, true, unit(m.unit_type, m.unit_id)),
            L::RightSkillOn(m) => (Right, Press, false, unit(m.unit_type, m.unit_id)),
            L::RightSkillOnStand(m) => (Right, Press, true, unit(m.unit_type, m.unit_id)),
            L::RightSkillOnHeld(m) => (Right, Held, false, unit(m.unit_type, m.unit_id)),
            L::RightSkillOnStandHeld(m) => (Right, Held, true, unit(m.unit_type, m.unit_id)),
            _ => return None,
        };
        Some(Self { hand, repeat, target, stand })
    }
}

/// A point farther than this (subtiles; per axis or distance is not known) from the player is not used by the
/// server. The client keeps such a press local.
pub const MAX_POINT_RANGE: u16 = 50;

/// A server message a cast produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CastPacket {
    /// 0x4C / 0x99: `unit` casts `skill` on a unit.
    OnUnit { queued: bool, unit_type: u8, unit_id: u32, skill: u16, level: u8, target_type: u8, target_id: u32, item_effect: u16 },
    /// 0x4D / 0x9A: `unit` casts `skill` at a point (act subtiles).
    AtPoint { queued: bool, unit_type: u8, unit_id: u32, skill: u32, level: u8, x: u16, y: u16, item_effect: u16 },
    /// 0x0C: a unit was hit (monsters and NPCs); `life` is the remaining life of 128.
    UnitHit { unit_type: u8, unit_id: u32, message: u8, hit_class: u8, life: u8 },
    /// 0x0D: a player was hit or stopped at (x, y).
    PlayerHit { unit_type: u8, unit_id: u32, hit_class: u8, x: u16, y: u16, hit_type: u8, life: u8 },
    /// 0x0E: an object's state (Telekinesis on an object, doors, chests).
    ObjectState { unit_type: u8, unit_id: u32, message: u8, targetable: bool, anim_mode: u32 },
    /// 0x10: a player moves toward a unit.
    ToTarget { unit_type: u8, unit_id: u32, flags: u8, target_type: u8, target_id: u32, x: u16, y: u16 },
    /// 0x11: an overlay event on a unit (overlay.txt row).
    Overlay { unit_type: u8, unit_id: u32, overlay: u16 },
}

pub const fn is_cast_opcode(op: u8) -> bool {
    matches!(op, 0x4C | 0x99 | 0x4D | 0x9A | 0x0C | 0x0D | 0x0E | 0x10 | 0x11)
}

/// Fixed length of a cast opcode.
pub const fn cast_packet_len(op: u8) -> Option<usize> {
    match op {
        0x4C | 0x99 | 0x10 => Some(16),
        0x4D | 0x9A => Some(17),
        0x0C => Some(9),
        0x0D => Some(13),
        0x0E => Some(12),
        0x11 => Some(8),
        _ => None,
    }
}

/// `None`: not a cast opcode or not all bytes yet (see [`cast_packet_len`]). The layouts are the catalogue's.
#[cfg(feature = "client")]
pub fn parse_cast(b: &[u8]) -> Option<(CastPacket, usize)> {
    use crate::d2gs_messages::ServerOwnerLayout as L;
    let len = cast_packet_len(*b.first()?)?;
    let p = match L::decode(b.get(..len)?).ok()? {
        L::SkillOnUnit(m) => CastPacket::OnUnit { queued: false, unit_type: m.unit_type, unit_id: m.unit_id, skill: m.skill, level: m.level, target_type: m.target_type, target_id: m.target_id, item_effect: m.item_effect },
        L::QueuedSkillOnUnit(m) => CastPacket::OnUnit { queued: true, unit_type: m.unit_type, unit_id: m.unit_id, skill: m.skill, level: m.level, target_type: m.target_type, target_id: m.target_id, item_effect: m.item_effect },
        L::SkillAtPoint(m) => CastPacket::AtPoint { queued: false, unit_type: m.unit_type, unit_id: m.unit_id, skill: m.skill, level: m.level, x: m.x, y: m.y, item_effect: m.item_effect },
        L::QueuedSkillAtPoint(m) => CastPacket::AtPoint { queued: true, unit_type: m.unit_type, unit_id: m.unit_id, skill: m.skill, level: m.level, x: m.x, y: m.y, item_effect: m.item_effect },
        L::UnitHit(m) => CastPacket::UnitHit { unit_type: m.unit_type, unit_id: m.unit_id, message: m.message, hit_class: m.hit_class, life: m.life },
        L::PlayerHit(m) => CastPacket::PlayerHit { unit_type: m.unit_type, unit_id: m.unit_id, hit_class: m.hit_class, x: m.x, y: m.y, hit_type: m.hit_type, life: m.life },
        L::ObjectState(m) => CastPacket::ObjectState { unit_type: m.unit_type, unit_id: m.unit_id, message: m.message, targetable: m.targetable != 0, anim_mode: m.anim_mode },
        L::PlayerToTarget(m) => CastPacket::ToTarget { unit_type: m.unit_type, unit_id: m.unit_id, flags: m.flags, target_type: m.target_type, target_id: m.target_id, x: m.x, y: m.y },
        L::UnitOverlay(m) => CastPacket::Overlay { unit_type: m.unit_type, unit_id: m.unit_id, overlay: m.overlay },
        _ => return None,
    };
    Some((p, len))
}

impl CastPacket {
    /// The wire id of the message.
    pub(crate) fn wire_id(&self) -> u8 {
        match *self {
            Self::OnUnit { queued, .. } => if queued { 0x99 } else { 0x4C },
            Self::AtPoint { queued, .. } => if queued { 0x9A } else { 0x4D },
            Self::UnitHit { .. } => 0x0C,
            Self::PlayerHit { .. } => 0x0D,
            Self::ObjectState { .. } => 0x0E,
            Self::ToTarget { .. } => 0x10,
            Self::Overlay { .. } => 0x11,
        }
    }

    /// Wire bytes (fixtures and the offline host), through the catalogue layouts.
    #[cfg(feature = "server")]
    pub fn encode(&self) -> Vec<u8> {
        self.frame()
    }

    #[cfg(any(feature = "client", feature = "server"))]
    pub(crate) fn frame(&self) -> Vec<u8> {
        use crate::d2gs_messages::{s2c, ServerOwnerLayout as L};
        let layout = match *self {
            Self::OnUnit { queued: false, unit_type, unit_id, skill, level, target_type, target_id, item_effect } => {
                L::SkillOnUnit(s2c::SkillOnUnit { unit_type, unit_id, skill, level, target_type, target_id, item_effect })
            }
            Self::OnUnit { queued: true, unit_type, unit_id, skill, level, target_type, target_id, item_effect } => {
                L::QueuedSkillOnUnit(s2c::QueuedSkillOnUnit { unit_type, unit_id, skill, level, target_type, target_id, item_effect })
            }
            Self::AtPoint { queued: false, unit_type, unit_id, skill, level, x, y, item_effect } => {
                L::SkillAtPoint(s2c::SkillAtPoint { unit_type, unit_id, skill, level, x, y, item_effect })
            }
            Self::AtPoint { queued: true, unit_type, unit_id, skill, level, x, y, item_effect } => {
                L::QueuedSkillAtPoint(s2c::QueuedSkillAtPoint { unit_type, unit_id, skill, level, x, y, item_effect })
            }
            Self::UnitHit { unit_type, unit_id, message, hit_class, life } => L::UnitHit(s2c::UnitHit { unit_type, unit_id, message, hit_class, life }),
            Self::PlayerHit { unit_type, unit_id, hit_class, x, y, hit_type, life } => {
                L::PlayerHit(s2c::PlayerHit { unit_type, unit_id, hit_class, x, y, hit_type, life })
            }
            Self::ObjectState { unit_type, unit_id, message, targetable, anim_mode } => {
                L::ObjectState(s2c::ObjectState { unit_type, unit_id, message, targetable: u8::from(targetable), anim_mode })
            }
            Self::ToTarget { unit_type, unit_id, flags, target_type, target_id, x, y } => {
                L::PlayerToTarget(s2c::PlayerToTarget { unit_type, unit_id, flags, target_type, target_id, x, y })
            }
            Self::Overlay { unit_type, unit_id, overlay } => L::UnitOverlay(s2c::UnitOverlay { unit_type, unit_id, overlay }),
        };
        layout.frame()
    }

    /// The casting unit and skill of a cast message.
    pub fn cast(&self) -> Option<(u8, u32, u32)> {
        match *self {
            Self::OnUnit { unit_type, unit_id, skill, .. } => Some((unit_type, unit_id, u32::from(skill))),
            Self::AtPoint { unit_type, unit_id, skill, .. } => Some((unit_type, unit_id, skill)),
            _ => None,
        }
    }

    /// 0x4D for an object unit: a shrine was activated. The server puts the activating player's GUID in `skill` and
    /// the shrines.txt `Code` in `level` (the point is 0, 0).
    pub fn shrine_activation(&self) -> Option<ShrineActivation> {
        match *self {
            Self::AtPoint { queued: false, unit_type: crate::world_objects::UNIT_OBJECT, unit_id, skill, level, .. } => {
                Some(ShrineActivation { object: unit_id, player: skill, code: level })
            }
            _ => None,
        }
    }
}

/// A shrine activation (0x4D for an object unit, [`CastPacket::shrine_activation`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShrineActivation {
    /// The shrine object's GUID.
    pub object: u32,
    /// The activating player's GUID.
    pub player: u32,
    /// The shrines.txt `Code`.
    pub code: u8,
}

impl ShrineActivation {
    /// The 0x4D message of this activation.
    pub fn to_packet(self) -> CastPacket {
        CastPacket::AtPoint {
            queued: false,
            unit_type: crate::world_objects::UNIT_OBJECT,
            unit_id: self.object,
            skill: self.player,
            level: self.code,
            x: 0,
            y: 0,
            item_effect: 0,
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn a_shrine_activation_is_0x4d_of_an_object_unit() {
        let activation = ShrineActivation { object: 0x0102_0304, player: 7, code: 12 };
        let wire = activation.to_packet().encode();
        assert_eq!(wire, [0x4D, 2, 4, 3, 2, 1, 7, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0]);
        let (packet, len) = parse_cast(&wire).unwrap();
        assert_eq!(len, 17);
        assert_eq!(packet.shrine_activation(), Some(activation));
        let cast = CastPacket::AtPoint { queued: false, unit_type: 0, unit_id: 9, skill: 64, level: 1, x: 5000, y: 5001, item_effect: 0 };
        assert_eq!(cast.shrine_activation(), None, "a player's cast");
        let queued = CastPacket::AtPoint { queued: true, unit_type: 2, unit_id: 9, skill: 7, level: 12, x: 0, y: 0, item_effect: 0 };
        assert_eq!(queued.shrine_activation(), None, "0x9A");
    }

    #[test]
    fn every_client_cast_opcode_round_trips_with_the_size_table() {
        // Client cast opcodes: 0x05..=0x11 except 0x0B (1 byte, not a cast).
        const CLIENT_SIZES: [usize; 0x12] = [0, 5, 9, 5, 9, 5, 9, 9, 5, 9, 9, 1, 5, 9, 9, 5, 9, 9];
        let mut seen = std::collections::BTreeSet::new();
        for hand in [CastHand::Left, CastHand::Right] {
            for repeat in [CastRepeat::Press, CastRepeat::Held] {
                for stand in [false, true] {
                    for target in [CastTarget::Point { x: 0x1234, y: 0x5678 }, CastTarget::Unit { unit_type: 1, unit_id: 0xA1B2C3D4 }] {
                        let c = CastCommand { hand, repeat, target, stand };
                        let b = c.encode();
                        assert_eq!(b.len(), CLIENT_SIZES[usize::from(b[0])], "{c:?}");
                        let back = CastCommand::decode(&b).unwrap();
                        // A point has no Shift opcode: stand drops.
                        let want = if matches!(target, CastTarget::Point { .. }) { CastCommand { stand: false, ..c } } else { c };
                        assert_eq!(back, want);
                        seen.insert(b[0]);
                    }
                }
            }
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec![0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11]);
        assert_eq!(CastCommand { hand: CastHand::Right, repeat: CastRepeat::Press, target: CastTarget::Point { x: 0x1234, y: 0x5678 }, stand: false }.encode(), [0x0C, 0x34, 0x12, 0x78, 0x56]);
        assert_eq!(CastCommand { hand: CastHand::Left, repeat: CastRepeat::Press, target: CastTarget::Unit { unit_type: 1, unit_id: 7 }, stand: false }.encode(), [0x06, 1, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(CastCommand::decode(&[0x0C, 1, 2, 3]), None, "short frame");
        assert_eq!(CastCommand::decode(&[0x0B]), None, "0x0B is not a cast");
    }

    #[test]
    fn server_cast_messages_round_trip_at_their_1_14d_widths() {
        let all = [
            CastPacket::OnUnit { queued: false, unit_type: 0, unit_id: 2, skill: 53, level: 7, target_type: 1, target_id: 9, item_effect: 0 },
            CastPacket::OnUnit { queued: true, unit_type: 1, unit_id: 3, skill: 47, level: 1, target_type: 0, target_id: 2, item_effect: 5 },
            CastPacket::AtPoint { queued: false, unit_type: 0, unit_id: 2, skill: 64, level: 20, x: 5000, y: 6000, item_effect: 0 },
            CastPacket::AtPoint { queued: true, unit_type: 1, unit_id: 4, skill: 62, level: 3, x: 1, y: 2, item_effect: 0 },
            CastPacket::UnitHit { unit_type: 1, unit_id: 77, message: 0, hit_class: 0x10, life: 64 },
            CastPacket::PlayerHit { unit_type: 0, unit_id: 2, hit_class: 0, x: 5005, y: 6006, hit_type: 1, life: 128 },
            CastPacket::ObjectState { unit_type: 2, unit_id: 11, message: 0, targetable: true, anim_mode: 1 },
            CastPacket::ToTarget { unit_type: 0, unit_id: 2, flags: 0x18, target_type: 4, target_id: 99, x: 7, y: 8 },
            CastPacket::Overlay { unit_type: 1, unit_id: 5, overlay: 0x2A },
        ];
        let mut stream = Vec::new();
        for p in &all {
            let b = p.encode();
            // The d2gs framing sizes the frame; the cast decoder must take exactly that width.
            assert_eq!(crate::d2gs::decode_world(&b).unwrap(), Some((crate::d2gs::WorldEvent::Cast(*p), b.len())), "{p:?}: the 1.14d width");
            assert_eq!(parse_cast(&b), Some((*p, b.len())));
            assert_eq!(parse_cast(&b[..b.len() - 1]), None, "{p:?}: a partial frame waits");
            stream.extend(b);
        }
        let mut at = 0;
        for p in &all {
            let (q, n) = parse_cast(&stream[at..]).unwrap();
            assert_eq!(&q, p);
            at += n;
        }
        assert_eq!(at, stream.len());
        assert_eq!(all[2].cast(), Some((0, 2, 64)));
        assert_eq!(all[4].cast(), None);
    }

    #[test]
    fn a_sorceress_cast_stream_keeps_the_session() {
        // Another player's Fire Bolt on a monster, the monster's hit, an overlay, a Frozen Orb at a
        // point, an unframed fixed opcode (0x5F, 5 bytes) and the 0x95 vitals still decode in order.
        use crate::d2gs::{decode_world, WorldEvent};
        let parts: Vec<Vec<u8>> = vec![
            CastPacket::OnUnit { queued: false, unit_type: 0, unit_id: 9, skill: 36, level: 1, target_type: 1, target_id: 77, item_effect: 0 }.encode(),
            CastPacket::UnitHit { unit_type: 1, unit_id: 77, message: 0, hit_class: 0x10, life: 40 }.encode(),
            CastPacket::Overlay { unit_type: 1, unit_id: 77, overlay: 3 }.encode(),
            CastPacket::AtPoint { queued: true, unit_type: 0, unit_id: 9, skill: 64, level: 1, x: 5000, y: 5001, item_effect: 0 }.encode(),
            vec![0x5F, 1, 2, 3, 4],
        ];
        let mut stream: Vec<u8> = parts.concat();
        let tail = stream.len();
        stream.extend([0x95, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let mut at = 0;
        let mut events = Vec::new();
        while at < tail {
            let (event, n) = decode_world(&stream[at..]).unwrap().expect("a whole frame");
            events.push(event);
            at += n;
        }
        assert_eq!(at, tail);
        assert!(matches!(events[0], WorldEvent::Cast(CastPacket::OnUnit { skill: 36, target_id: 77, .. })));
        assert!(matches!(events[1], WorldEvent::Cast(CastPacket::UnitHit { life: 40, .. })));
        assert!(matches!(events[2], WorldEvent::Cast(CastPacket::Overlay { overlay: 3, .. })));
        assert!(matches!(events[3], WorldEvent::Cast(CastPacket::AtPoint { skill: 64, queued: true, .. })));
        assert!(matches!(events[4], WorldEvent::Other(0x5F) | WorldEvent::Other(_)));
        assert!(matches!(decode_world(&stream[at..]).unwrap(), Some((WorldEvent::Vitals { .. }, 13))));
        // Partial frames wait for more bytes.
        assert_eq!(decode_world(&parts[0][..7]).unwrap(), None);
        // An opcode that is never framed (unsent) still ends the session.
        assert!(decode_world(&[0x30, 0, 0, 0]).is_err());
        // A fixed opcode without all bytes waits (0x5F, 5 bytes).
        assert_eq!(decode_world(&[0x5F, 1, 2]).unwrap(), None);
        assert!(matches!(decode_world(&[0x5F, 1, 2, 3, 4]).unwrap(), Some((_, 5))));
        // 0x62 (interaction stopped, 7 bytes) also waits for its whole frame.
        assert_eq!(decode_world(&[0x62, 1, 2]).unwrap(), None);
        assert_eq!(decode_world(&[0x62, 1, 2, 3, 4, 5, 6]).unwrap(),
            Some((WorldEvent::InteractionStopped { unit_type: 1, id: 0x0504_0302 }, 7)));
    }
}
