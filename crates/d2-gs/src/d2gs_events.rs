//! The typed union of server 0x5A (`d2gs_messages::s2c::GameEvent`, 40 bytes: type u8, 38 bytes).
//!
//! Every view keeps the bytes its layout leaves unnamed (`extra`), so [`GameEvent::to_message`] restores the frame
//! byte for byte.
//!
//! | type | layout after the type byte |
//! |---|---|
//! | below 0x13 | color u8, param u32, param u8, text 32 bytes (or two 16-byte names) |
//! | 0x13 | skill u32, end frame u32, 30 bytes |
//! | 0x14 | group u8, end frame u32, 33 bytes |
//! | 0x16 | item GUID s32, player GUID s32, 30 bytes |
//! | 0x17 | damage color u8, damage u32, defender GUID s32, defender type s32, 25 bytes |
//! | 0x18 | unit type u8, item GUID s32, action u8, x s32, y s32, 24 bytes |
//! | 0x19 | defender type u8, defender GUID s32, attacker type u8, attacker GUID s32, color u8, 27 bytes |
//! | 0x1A | frames s32, 34 bytes |
//! | 0x1B | count s32, 34 bytes |
//!
//! Type 0x15 and types above 0x1B have no known layout and stay raw.
//!
//! Type 7 (PvP status) is the party screen's notice: the server puts the other player's GUID in `param` and the
//! [`PartyScreenEvent`] code in `param_byte`, with the color per code; [`GameEvent::party_screen`] reads it. Type 0x10
//! (please wait, hostile) answers a hostile declaration inside the 60 s delay. The fixture
//! `tests/fixtures/d2gs_live_party.txt` holds codes 3, 4, 5, 7, 8 and 9, and the 0x10 notice.

#[cfg(any(feature = "client", feature = "server"))]
use crate::d2gs_messages::s2c;

/// One 0x5A event, typed by its type byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameEvent {
    /// Types below 0x13: a text event (`text` is one 32-byte text or two 16-byte names).
    Text { event_type: u8, color: u8, param: u32, param_byte: u8, text: [u8; 32] },
    /// 0x13: a skill's end frame.
    SkillEnd { skill: u32, end_frame: u32, extra: [u8; 30] },
    /// 0x14: a group's end frame.
    GroupEnd { group: u8, end_frame: u32, extra: [u8; 33] },
    /// 0x16: an item and a player.
    ItemPlayer { item_id: i32, player_id: i32, extra: [u8; 30] },
    /// 0x17: damage on a defender.
    Damage { color: u8, damage: u32, defender_id: i32, defender_type: i32, extra: [u8; 25] },
    /// 0x18: an item action at a position.
    ItemAt { unit_type: u8, item_id: i32, action: u8, x: i32, y: i32, extra: [u8; 24] },
    /// 0x19: an attacker and a defender.
    Attack { defender_type: u8, defender_id: i32, attacker_type: u8, attacker_id: i32, color: u8, extra: [u8; 27] },
    /// 0x1A: a frame count.
    Frames { frames: i32, extra: [u8; 34] },
    /// 0x1B: a count.
    Count { count: i32, extra: [u8; 34] },
    /// 0x15 and types above 0x1B: no known layout.
    Raw { event_type: u8, payload: [u8; 38] },
}

/// 0x5A type 7 codes (the player is the event's `param`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PartyScreenEvent {
    /// 1 / 10: the player allowed (disallowed) the receiver to loot a male character's corpse.
    MaleLoot { allowed: bool },
    /// 2 / 11: the same for a female character (Amazon, Sorceress, Assassin).
    FemaleLoot { allowed: bool },
    /// 3: the player declared hostility.
    Hostile,
    /// 4: the player is no longer hostile.
    NoLongerHostile,
    /// 5: the player invited the receiver.
    ReceivedInvite,
    /// 6: the player cancelled the invitation.
    InvitationCancelled,
    /// 7: the player joined the receiver's party.
    JoinedParty,
    /// 8: the receiver is now allied with the player.
    NowAllied,
    /// 9: the player left the party.
    LeftParty,
}

impl PartyScreenEvent {
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::MaleLoot { allowed: true },
            2 => Self::FemaleLoot { allowed: true },
            3 => Self::Hostile,
            4 => Self::NoLongerHostile,
            5 => Self::ReceivedInvite,
            6 => Self::InvitationCancelled,
            7 => Self::JoinedParty,
            8 => Self::NowAllied,
            9 => Self::LeftParty,
            10 => Self::MaleLoot { allowed: false },
            11 => Self::FemaleLoot { allowed: false },
            _ => return None,
        })
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::MaleLoot { allowed: true } => 1,
            Self::FemaleLoot { allowed: true } => 2,
            Self::Hostile => 3,
            Self::NoLongerHostile => 4,
            Self::ReceivedInvite => 5,
            Self::InvitationCancelled => 6,
            Self::JoinedParty => 7,
            Self::NowAllied => 8,
            Self::LeftParty => 9,
            Self::MaleLoot { allowed: false } => 10,
            Self::FemaleLoot { allowed: false } => 11,
        }
    }

    /// The text color the server sends with this code (0 white, 2 light green, 4 dark gold,
    /// 8 orange, 9 yellow).
    pub const fn color(self) -> u8 {
        match self {
            Self::MaleLoot { allowed: true } | Self::FemaleLoot { allowed: true } => 4,
            Self::Hostile => 8,
            Self::NoLongerHostile => 0,
            Self::ReceivedInvite | Self::JoinedParty | Self::NowAllied => 2,
            Self::InvitationCancelled | Self::LeftParty | Self::MaleLoot { allowed: false } | Self::FemaleLoot { allowed: false } => 9,
        }
    }
}

/// 0x5A type 7.
pub const EVENT_PARTY_SCREEN: u8 = 0x07;
/// 0x5A type 0x10: a hostile declaration inside the delay.
pub const EVENT_HOSTILE_WAIT: u8 = 0x10;
/// Text event type 6: a player was slain; `param_byte` is the killer kind (0 player, 1 monster, 2 object).
pub const EVENT_PLAYER_SLAIN: u8 = 0x06;

#[cfg(feature = "client")]
fn arr<const N: usize>(b: &[u8]) -> [u8; N] {
    let mut a = [0; N];
    a.copy_from_slice(&b[..N]);
    a
}

impl GameEvent {
    /// The view of a decoded 0x5A message.
    #[cfg(feature = "client")]
    pub fn parse(message: &s2c::GameEvent) -> Self {
        let mut p = [0u8; 38];
        let n = message.payload.len().min(38);
        p[..n].copy_from_slice(&message.payload[..n]);
        let u32_at = |i: usize| u32::from_le_bytes(arr(&p[i..]));
        let i32_at = |i: usize| i32::from_le_bytes(arr(&p[i..]));
        // Offsets below are payload offsets (frame offset - 2).
        match message.event_type {
            t if t < 0x13 => {
                Self::Text { event_type: t, color: p[0], param: u32_at(1), param_byte: p[5], text: arr(&p[6..]) }
            }
            0x13 => Self::SkillEnd { skill: u32_at(0), end_frame: u32_at(4), extra: arr(&p[8..]) },
            0x14 => Self::GroupEnd { group: p[0], end_frame: u32_at(1), extra: arr(&p[5..]) },
            0x16 => Self::ItemPlayer { item_id: i32_at(0), player_id: i32_at(4), extra: arr(&p[8..]) },
            0x17 => Self::Damage { color: p[0], damage: u32_at(1), defender_id: i32_at(5), defender_type: i32_at(9), extra: arr(&p[13..]) },
            0x18 => Self::ItemAt { unit_type: p[0], item_id: i32_at(1), action: p[5], x: i32_at(6), y: i32_at(10), extra: arr(&p[14..]) },
            0x19 => Self::Attack {
                defender_type: p[0],
                defender_id: i32_at(1),
                attacker_type: p[5],
                attacker_id: i32_at(6),
                color: p[10],
                extra: arr(&p[11..]),
            },
            0x1A => Self::Frames { frames: i32_at(0), extra: arr(&p[4..]) },
            0x1B => Self::Count { count: i32_at(0), extra: arr(&p[4..]) },
            t => Self::Raw { event_type: t, payload: p },
        }
    }

    /// The type byte.
    pub fn event_type(&self) -> u8 {
        match self {
            Self::Text { event_type, .. } | Self::Raw { event_type, .. } => *event_type,
            Self::SkillEnd { .. } => 0x13,
            Self::GroupEnd { .. } => 0x14,
            Self::ItemPlayer { .. } => 0x16,
            Self::Damage { .. } => 0x17,
            Self::ItemAt { .. } => 0x18,
            Self::Attack { .. } => 0x19,
            Self::Frames { .. } => 0x1A,
            Self::Count { .. } => 0x1B,
        }
    }

    /// The 0x5A message of this event.
    #[cfg(feature = "server")]
    pub fn to_message(&self) -> s2c::GameEvent {
        let mut p = Vec::with_capacity(38);
        match self {
            Self::Text { color, param, param_byte, text, .. } => {
                p.push(*color);
                p.extend_from_slice(&param.to_le_bytes());
                p.push(*param_byte);
                p.extend_from_slice(text);
            }
            Self::SkillEnd { skill, end_frame, extra } => {
                p.extend_from_slice(&skill.to_le_bytes());
                p.extend_from_slice(&end_frame.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::GroupEnd { group, end_frame, extra } => {
                p.push(*group);
                p.extend_from_slice(&end_frame.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::ItemPlayer { item_id, player_id, extra } => {
                p.extend_from_slice(&item_id.to_le_bytes());
                p.extend_from_slice(&player_id.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::Damage { color, damage, defender_id, defender_type, extra } => {
                p.push(*color);
                p.extend_from_slice(&damage.to_le_bytes());
                p.extend_from_slice(&defender_id.to_le_bytes());
                p.extend_from_slice(&defender_type.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::ItemAt { unit_type, item_id, action, x, y, extra } => {
                p.push(*unit_type);
                p.extend_from_slice(&item_id.to_le_bytes());
                p.push(*action);
                p.extend_from_slice(&x.to_le_bytes());
                p.extend_from_slice(&y.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::Attack { defender_type, defender_id, attacker_type, attacker_id, color, extra } => {
                p.push(*defender_type);
                p.extend_from_slice(&defender_id.to_le_bytes());
                p.push(*attacker_type);
                p.extend_from_slice(&attacker_id.to_le_bytes());
                p.push(*color);
                p.extend_from_slice(extra);
            }
            Self::Frames { frames: v, extra } | Self::Count { count: v, extra } => {
                p.extend_from_slice(&v.to_le_bytes());
                p.extend_from_slice(extra);
            }
            Self::Raw { payload, .. } => p.extend_from_slice(payload),
        }
        debug_assert_eq!(p.len(), 38);
        s2c::GameEvent { event_type: self.event_type(), payload: p }
    }

    /// Type 7: the other player's GUID and the party screen code; None for another type or an unknown code.
    pub fn party_screen(&self) -> Option<(u32, PartyScreenEvent)> {
        match self {
            Self::Text { event_type: EVENT_PARTY_SCREEN, param, param_byte, .. } => {
                Some((*param, PartyScreenEvent::from_code(*param_byte)?))
            }
            _ => None,
        }
    }

    /// The text of a text event (up to its first NUL).
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Text { text, .. } => Some(crate::d2gs_messages::text(text)),
            _ => None,
        }
    }

    /// Name slot 0 or 1 of a text event: the 32-byte text read as two 16-byte names (each up to its first NUL).
    /// None for another event or another slot.
    pub fn name(&self, slot: usize) -> Option<&[u8; 16]> {
        match self {
            Self::Text { text, .. } => text.get(slot * 16..slot * 16 + 16)?.try_into().ok(),
            _ => None,
        }
    }

    /// Type 6 with killer kind 1 (a monster): the superuniques.txt row in name slot 1, present when that slot's
    /// first byte is nonzero. Otherwise `param` is the killer's monstats.txt row.
    pub fn killer_superunique(&self) -> Option<u16> {
        match self {
            Self::Text { event_type: EVENT_PLAYER_SLAIN, param_byte: 1, text, .. } if text[16] != 0 => {
                Some(u16::from_le_bytes([text[16], text[17]]))
            }
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Every 0x5A view, one fixture each (built from the layout offsets), in one test.
    use super::GameEvent;
    use crate::d2gs_messages::{s2c, ServerMessage};

    fn frame(event_type: u8, fill: impl Fn(&mut [u8; 40])) -> Vec<u8> {
        let mut f = [0u8; 40];
        f[0] = 0x5A;
        f[1] = event_type;
        for (i, b) in f.iter_mut().enumerate().skip(2) {
            *b = (i as u8).wrapping_mul(7) | 1;
        }
        fill(&mut f);
        f.to_vec()
    }

    #[test]
    fn every_event_view_reads_the_layout_offsets_and_round_trips() {
        let cases: Vec<(Vec<u8>, Box<dyn Fn(&GameEvent) -> bool>)> = vec![
            (frame(0x07, |f| { f[2] = 4; f[3..7].copy_from_slice(&0x1234_5678u32.to_le_bytes()); f[7] = 9; f[8..12].copy_from_slice(b"Abc\0"); }),
             Box::new(|e| matches!(e, GameEvent::Text { event_type: 7, color: 4, param: 0x1234_5678, param_byte: 9, .. }) && e.text().as_deref() == Some("Abc"))),
            (frame(0x13, |f| { f[2..6].copy_from_slice(&54u32.to_le_bytes()); f[6..10].copy_from_slice(&900u32.to_le_bytes()); }),
             Box::new(|e| matches!(e, GameEvent::SkillEnd { skill: 54, end_frame: 900, .. }))),
            (frame(0x14, |f| { f[2] = 3; f[3..7].copy_from_slice(&77u32.to_le_bytes()); }),
             Box::new(|e| matches!(e, GameEvent::GroupEnd { group: 3, end_frame: 77, .. }))),
            (frame(0x15, |_| {}), Box::new(|e| matches!(e, GameEvent::Raw { event_type: 0x15, .. }))),
            (frame(0x16, |f| { f[2..6].copy_from_slice(&5i32.to_le_bytes()); f[6..10].copy_from_slice(&6i32.to_le_bytes()); }),
             Box::new(|e| matches!(e, GameEvent::ItemPlayer { item_id: 5, player_id: 6, .. }))),
            (frame(0x17, |f| { f[2] = 1; f[3..7].copy_from_slice(&250u32.to_le_bytes()); f[7..11].copy_from_slice(&8i32.to_le_bytes()); f[11..15].copy_from_slice(&1i32.to_le_bytes()); }),
             Box::new(|e| matches!(e, GameEvent::Damage { color: 1, damage: 250, defender_id: 8, defender_type: 1, .. }))),
            (frame(0x18, |f| { f[2] = 4; f[3..7].copy_from_slice(&11i32.to_le_bytes()); f[7] = 2; f[8..12].copy_from_slice(&5000i32.to_le_bytes()); f[12..16].copy_from_slice(&(-3i32).to_le_bytes()); }),
             Box::new(|e| matches!(e, GameEvent::ItemAt { unit_type: 4, item_id: 11, action: 2, x: 5000, y: -3, .. }))),
            (frame(0x19, |f| { f[2] = 1; f[3..7].copy_from_slice(&21i32.to_le_bytes()); f[7] = 0; f[8..12].copy_from_slice(&1i32.to_le_bytes()); f[12] = 5; }),
             Box::new(|e| matches!(e, GameEvent::Attack { defender_type: 1, defender_id: 21, attacker_type: 0, attacker_id: 1, color: 5, .. }))),
            (frame(0x1A, |f| f[2..6].copy_from_slice(&25i32.to_le_bytes())), Box::new(|e| matches!(e, GameEvent::Frames { frames: 25, .. }))),
            (frame(0x1B, |f| f[2..6].copy_from_slice(&3i32.to_le_bytes())), Box::new(|e| matches!(e, GameEvent::Count { count: 3, .. }))),
            (frame(0x30, |_| {}), Box::new(|e| matches!(e, GameEvent::Raw { event_type: 0x30, .. }))),
        ];
        let mut wrong = Vec::new();
        for (f, check) in &cases {
            let ServerMessage::GameEvent(m) = ServerMessage::decode(f).unwrap() else { panic!("0x5A not typed") };
            let event = GameEvent::parse(&m);
            if !check(&event) {
                wrong.push(format!("type 0x{:02x}: {event:?}", f[1]));
            }
            if ServerMessage::GameEvent(event.to_message()).encode() != *f {
                wrong.push(format!("type 0x{:02x}: no exact round trip", f[1]));
            }
            assert_eq!(event.to_message(), s2c::GameEvent { event_type: f[1], payload: f[2..].to_vec() });
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[test]
    fn text_events_split_into_two_names_and_the_superunique_killer() {
        let event = |event_type: u8, param_byte: u8, text: [u8; 32]| GameEvent::Text { event_type, color: 0, param: 61, param_byte, text };
        let mut two = [0u8; 32];
        two[..5].copy_from_slice(b"Alpha");
        two[16..20].copy_from_slice(b"Beta");
        let joined = event(0x02, 0, two);
        assert_eq!(joined.name(0).map(|n| crate::d2gs_messages::text(n)).as_deref(), Some("Alpha"));
        assert_eq!(joined.name(1).map(|n| crate::d2gs_messages::text(n)).as_deref(), Some("Beta"));
        assert_eq!(joined.name(2), None);
        assert_eq!(GameEvent::Frames { frames: 1, extra: [0; 34] }.name(0), None);

        let mut slain = [0u8; 32];
        slain[..4].copy_from_slice(b"Hero");
        slain[16..18].copy_from_slice(&0x0102u16.to_le_bytes());
        assert_eq!(event(0x06, 1, slain).killer_superunique(), Some(0x0102));
        assert_eq!(event(0x06, 0, slain).killer_superunique(), None, "a player killer");
        assert_eq!(event(0x05, 1, slain).killer_superunique(), None, "another type");
        slain[16] = 0;
        assert_eq!(event(0x06, 1, slain).killer_superunique(), None, "the monstats row in param");
    }
}
