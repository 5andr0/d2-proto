//! Server message 0x7B (skill hotkey): the 16 skill hotkey assignments the game server keeps for each client and
//! publishes to it. This is the only decoder for it; [`SkillHotkeys`] holds the confirmed table for one game session.
//! The module does no network I/O, has no UI dependency and never sends anything: there is no local or optimistic
//! assignment, a slot changes only when the server publishes it.
//!
//! 1.14d behaviour:
//! - Layout, 8 bytes: id 0x7B @0, slot u8 @1, one u16 @2 holding the skill in the low 12 bits and the hand nibble in
//!   the high 4 (skill = `word & 0x0FFF`, hand = `word >> 12`), owner item GUID u32 @4.
//! - The server writes the hand nibble as 8 for the left hand and 0 for the right; the owner item is the item of an
//!   item-owned (charged) skill, -1 for the character's own skill.
//! - Server state: 16 hotkey slots per client, each (skill, hand, owner item). A new client starts with
//!   every slot at skill -1, hand 0, item -1, so a new game session starts with no slot assigned.
//! - Join: for each slot with `0 <= skill < skills.txt record count` the server sends one 0x7B, then 0x23 for the
//!   left hand (position 1, the left skill id and its flags as owner) and 0x23 for the right hand (position 0). A
//!   slot the server does not send stays unassigned.
//!
//! Policy:
//! - Skill 0x0FFF is -1 cut to 12 bits (the server's "no skill"); it clears the slot. The join path never sends it.
//! - A hand nibble other than 0 or 8 is not a value the server writes; the slot becomes unconfirmed (None) instead
//!   of keeping an older assignment.
//! - A slot of 16 or more is consumed (the frame length is fixed) and changes nothing.
//! - Owned-hand contract: a confirmed slot names its hand and owner. A key press may only ask for a skill select
//!   (0x3C) with exactly that skill, hand and owner, through the game state owner's guard; the HUD hand changes on
//!   the server's 0x23 (`WorldEvent::SkillSelected`), never on the press.
//!
//! Client bind (d2r-client `play::bind_hotkey1300`): client 0x51 (`d2gs_messages::c2s::
//! BindHotkey`, 9 bytes: u32 skill bits 0-14, left hand bit 15, slot from bit 16; u32 owner item). The
//! server's 0x51 handler stores a slot below 16 with a skill the player has; a skill id past the table clears the
//! slot; anything else answers 3 (the client is dropped). The server sends no 0x7B back, so the client applies the
//! slot it wrote as the server stored it ([`SkillHotkeys::apply`] with that frame) once the write succeeded.
//! Key mapping (d2r-client `GameCommand::from_hotkey_slot`): slot `i` = key command Skill `i + 1`.

use crate::d2gs::SkillHand;

/// Server message id.
pub const SRV_SKILL_HOTKEY: u8 = 0x7B;
/// Fixed frame length.
pub const SKILL_HOTKEY_LEN: usize = 8;
/// Hotkey slots per client.
pub const HOTKEY_SLOTS: usize = 16;
/// -1 cut to the 12-bit field.
pub const NO_SKILL: u16 = 0x0FFF;
const HAND_LEFT: u8 = 0x08;
const HAND_RIGHT: u8 = 0x00;
const OWN_SKILL: u32 = u32::MAX;

/// One decoded 0x7B frame, fields as sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HotkeyPacket {
    pub slot: u8,
    /// skills.txt `*Id`, 12 bits; [`NO_SKILL`] = none.
    pub skill: u16,
    /// The 4-bit hand field: 8 left, 0 right.
    pub hand_bits: u8,
    /// Owner item GUID; `u32::MAX` = the character's own skill.
    pub item: u32,
}

impl HotkeyPacket {
    /// Decodes the first [`SKILL_HOTKEY_LEN`] bytes of `frame`; None when it is shorter or not a 0x7B.
    #[cfg(feature = "client")]
    pub fn parse(frame: &[u8]) -> Option<Self> {
        let frame = frame.get(..SKILL_HOTKEY_LEN)?;
        if frame[0] != SRV_SKILL_HOTKEY {
            return None;
        }
        let word = u16::from_le_bytes([frame[2], frame[3]]);
        Some(Self {
            slot: frame[1],
            skill: word & 0x0FFF,
            hand_bits: (word >> 12) as u8,
            item: u32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]),
        })
    }

    /// The hand the server named; None for a nibble the server never writes.
    pub fn hand(&self) -> Option<SkillHand> {
        match self.hand_bits {
            HAND_LEFT => Some(SkillHand::Left),
            HAND_RIGHT => Some(SkillHand::Right),
            _ => None,
        }
    }

    /// The owner item of an item-owned (charged) skill; None = the character's own skill.
    pub fn owner(&self) -> Option<u32> {
        (self.item != OWN_SKILL).then_some(self.item)
    }
}

/// One server-confirmed slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hotkey {
    pub skill: u16,
    pub hand: SkillHand,
    /// None = the character's own skill; Some = the owner item GUID of an item-owned skill.
    pub owner: Option<u32>,
}

/// The confirmed hotkey table of one game session. `new()` is the server's client init (all slots unassigned); a
/// slot changes only by [`SkillHotkeys::apply`] with a server 0x7B.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkillHotkeys {
    slots: [Option<Hotkey>; HOTKEY_SLOTS],
}

#[cfg(feature = "client")]
impl SkillHotkeys {
    pub fn new() -> Self {
        Self::default()
    }

    /// A new game session: every slot unassigned (server client init).
    pub fn reset(&mut self) {
        self.slots = [None; HOTKEY_SLOTS];
    }

    /// Takes one server 0x7B. Returns true when the table changed.
    pub fn apply(&mut self, packet: &HotkeyPacket) -> bool {
        let Some(slot) = self.slots.get_mut(usize::from(packet.slot)) else { return false };
        let next = match (packet.skill, packet.hand()) {
            (NO_SKILL, _) | (_, None) => None,
            (skill, Some(hand)) => Some(Hotkey { skill, hand, owner: packet.owner() }),
        };
        let changed = *slot != next;
        *slot = next;
        changed
    }

    /// The confirmed assignment of `slot` (0..16).
    pub fn slot(&self, slot: u8) -> Option<Hotkey> {
        self.slots.get(usize::from(slot)).copied().flatten()
    }

    /// All 16 slots in order.
    pub fn slots(&self) -> &[Option<Hotkey>; HOTKEY_SLOTS] {
        &self.slots
    }

    /// The slots assigned to this skill, hand and owner, in slot order: the picker's hotkey labels for one tile.
    pub fn slots_for(&self, skill: u16, hand: SkillHand, owner: Option<u32>) -> impl Iterator<Item = u8> + '_ {
        let wanted = Hotkey { skill, hand, owner };
        (0u8..).zip(self.slots.iter()).filter(move |(_, s)| **s == Some(wanted)).map(|(i, _)| i)
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    use super::*;

    /// A hand-built 0x7B frame in the 0x7B layout.
    pub(crate) fn frame(slot: u8, skill: u16, left: bool, item: u32) -> [u8; SKILL_HOTKEY_LEN] {
        let word = (skill & 0x0FFF) | if left { 0x8000 } else { 0 };
        let mut f = [0u8; SKILL_HOTKEY_LEN];
        f[0] = SRV_SKILL_HOTKEY;
        f[1] = slot;
        f[2..4].copy_from_slice(&word.to_le_bytes());
        f[4..8].copy_from_slice(&item.to_le_bytes());
        f
    }

    #[test]
    fn parse_reads_the_bitfield_layout() {
        let left = HotkeyPacket::parse(&frame(3, 54, true, u32::MAX)).unwrap();
        assert_eq!(left, HotkeyPacket { slot: 3, skill: 54, hand_bits: 8, item: u32::MAX });
        assert_eq!((left.hand(), left.owner()), (Some(SkillHand::Left), None));
        let right = HotkeyPacket::parse(&[0x7B, 15, 0x34, 0x01, 0x2A, 0, 0, 0]).unwrap();
        assert_eq!((right.skill, right.hand(), right.owner()), (0x134, Some(SkillHand::Right), Some(0x2A)));
        assert_eq!(HotkeyPacket::parse(&[0x7B, 0, 0x34, 0x41, 0, 0, 0, 0]).unwrap().hand(), None, "nibble 4");
        assert_eq!(HotkeyPacket::parse(&frame(0, 1, false, 0)[..7]), None);
        assert_eq!(HotkeyPacket::parse(&[0x23, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn table_takes_only_server_slots_and_resets_per_session() {
        let mut keys = SkillHotkeys::new();
        assert!(keys.slots().iter().all(Option::is_none));
        assert!(keys.apply(&HotkeyPacket::parse(&frame(0, 36, false, u32::MAX)).unwrap()));
        assert!(!keys.apply(&HotkeyPacket::parse(&frame(0, 36, false, u32::MAX)).unwrap()), "same value");
        keys.apply(&HotkeyPacket::parse(&frame(5, 36, false, u32::MAX)).unwrap());
        keys.apply(&HotkeyPacket::parse(&frame(6, 36, true, u32::MAX)).unwrap());
        keys.apply(&HotkeyPacket::parse(&frame(7, 36, false, 0x2A)).unwrap());
        assert_eq!(keys.slot(0), Some(Hotkey { skill: 36, hand: SkillHand::Right, owner: None }));
        assert_eq!(keys.slots_for(36, SkillHand::Right, None).collect::<Vec<_>>(), [0, 5]);
        assert_eq!(keys.slots_for(36, SkillHand::Left, None).collect::<Vec<_>>(), [6]);
        assert_eq!(keys.slots_for(36, SkillHand::Right, Some(0x2A)).collect::<Vec<_>>(), [7]);
        assert!(!keys.apply(&HotkeyPacket::parse(&frame(16, 36, false, u32::MAX)).unwrap()), "slot 16");
        assert!(keys.apply(&HotkeyPacket::parse(&frame(5, NO_SKILL, false, u32::MAX)).unwrap()));
        assert_eq!(keys.slot(5), None);
        assert!(keys.apply(&HotkeyPacket::parse(&[0x7B, 0, 36, 0x40, 0xFF, 0xFF, 0xFF, 0xFF]).unwrap()));
        assert_eq!(keys.slot(0), None, "unknown hand nibble: unconfirmed");
        keys.reset();
        assert_eq!(keys, SkillHotkeys::new());
    }
}
