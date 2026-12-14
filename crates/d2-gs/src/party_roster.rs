//! Server messages of the multiplayer player roster: 0x5B player join, 0x5C player left, 0x75 roster update, 0x8B
//! party state, 0x8C relation flags and 0x8D party assignment. This is the only decoder for them. [`PartyRoster`]
//! keeps what the server published in one game session. The module does no network I/O and has no UI dependency.
//! It also encodes the party requests the roster can gate ([`PartyRequests`]): client 0x5E invite, accept and leave.
//!
//! 1.14d behaviour:
//! - Frames (packed):
//!   - 0x5B (variable): length u16 @1 (the whole message), unit GUID u32 @3, class u8 @7, name[16] @8, level u16
//!     @0x18, party id u16 @0x1A, unknown u16 @0x1C, party flags u16 @0x1E, guild flags u16 @0x20, then the guild
//!     tag and the guild name, each NUL terminated (a 256-byte tag field @0x22, so a message is at most 0x122 bytes).
//!   - 0x5C (5): player GUID u32 @1.
//!   - 0x75 (13): unit GUID u32 @1, party id u16 @5, level u16 @7, flags u16 @9, party flags u16 @0xB.
//!   - 0x8B (6): unit GUID u32 @1, party u8 @5.
//!   - 0x8C (11): player GUIDs u32 @1 / @5, flags u16 @9.
//!   - 0x8D (7): player GUID u32 @1, party GUID u16 @5.
//! - Senders:
//!   - 0x5B: GUID, class, level, party id (-1 = no party, sent as 0xFFFF), the unknown u16 and the party flags 0, the
//!     guild flags, tag and name. On a join the server sends it to the joining client for every other player in the
//!     game and finally for the joining player itself, and to every other client for the joining player. So the
//!     local player has a 0x5B entry too.
//!   - 0x5C to every connected client: the player left the game.
//!   - 0x75 (local, other) to the local player's client: the other player's party id and level, the local player's
//!     relation flags and party state toward the other. Sent after each relation toggle (both directions) and with
//!     0x59 for a player unit.
//!   - 0x8B (p1, p2) to p1's client: p1's party state toward p2.
//!   - 0x8C on a flag toggle or broadcast to every living player, and on a join to the joining player for every known
//!     pair: the flags of player 1 toward player 2.
//!   - 0x8D on a party change and on a join: the player's party id.
//! - Relation flags: 1 = may loot my corpse (checked on corpse looting; toggled only in a hardcore game), 2 = ignored
//!   (no messages), 4 = squelched, 8 = hostile.
//! - Party state of p1 toward p2: 0 = p2 has no party (p1 may invite), 1 = p2 is in a party (also p1 toward itself),
//!   2 = p2 invited p1 (p1 may accept), 4 = p1 invited p2 (p1 may cancel); an invitation sets 4 / 2, accept, cancel
//!   and leave reset them.
//!
//! Policy:
//! - Members are kept in 0x5B order; a repeated 0x5B replaces the entry in place. 0x5C removes the member and every
//!   relation that names it.
//! - Updates for a player without a 0x5B entry are kept by id and applied when its 0x5B arrives (no order between
//!   the senders is fixed). Only the last of each value is kept.
//! - The local player's flags toward another player come from 0x75 flags and 0x8C (local, other); the later one
//!   wins. Flags of other pairs come from 0x8C only.
//! - Nothing is estimated: a value no message gave stays None.
//!
//! Client requests (server handling):
//! - 0x5E (6 bytes): type u8 @1, player GUID u32 @2. The server takes exactly 6 bytes outside the arena and
//!   dispatches on the type: 6 invite (only from party state 0: sets 4 toward the other player and 2 back, tells the
//!   other client), 7 cancel the invitation (from state 4), 8 accept (only from state 2, else both states are just
//!   re-sent; creates the party or joins the inviter's), 9 leave the party. The GUID must name a player unit of the
//!   game, else nothing. Every path re-sends the party states of both players (0x8B), so the local player's state
//!   toward the target is published again after each request.
//! - 0x5D (7 bytes): type u8 @1, toggle u8 @2, player GUID u32 @3, the same dispatch for 1..=4 (loot, ignore,
//!   squelch, hostile). The handlers compare the masked flag (0 or the flag's bit) with the toggle: loot, ignore and
//!   squelch clear the flag on 0 and set it otherwise; hostile returns early only when the toggle equals the masked
//!   bit (8), so a repeated 1 would run the set path again; it also needs both players at level 9 and the requester
//!   in town. Loot acts only for a hardcore requester (the character's hardcore save flag).
//! - Game type: the join's 0x01 arena flags are the game's arena flags; bit 0x800 marks a hardcore game. The server
//!   refuses a hardcore character in a game without the bit and a softcore character in a game with it, so in a
//!   joined game the bit is the local character's hardcore flag too ([`hardcore_game`]).
//! - Implemented: 0x5E 6 (invite) while the published state toward the target is 0, 0x5E 7 (cancel the invitation)
//!   while it is 4, and 0x5E 8 (accept) while it is 2, the target being another player with a 0x5B entry. The
//!   classic client's party button maps the same states (0 -> 6, 4 -> 7, 2 -> 8) and sends 9 with the target GUID
//!   from a state 3 that no server path sets (meaning unknown, not sent here). One request at a time: the next waits
//!   until the server re-sent the state toward the target (0x75 / 0x8B), or the caller cancels it after a failed write.
//! - Leave: the client sends 0x5E 9 with the local player's GUID when at least one other roster member shares the
//!   local player's party. Membership here comes from the server. The wait ends when it publishes no party for the
//!   local player.
//! - Corpse-loot permission uses 0x5D action 1 in hardcore. The client sends the selected player's GUID and an
//!   explicit allow or revoke value. Play displays the server's relation flags.
//! - Ignore, squelch and hostile (0x5D 2..=4) are `relations.rs` ([`RelationRequests`]); the server fails a hostile
//!   request outside town or below level 9 (and then aborts the client), so that gate checks those first.
#[cfg(feature = "client")]
use std::collections::BTreeMap;

mod loot;
mod relations;
pub use loot::{PartyLootCommand, PartyLootRefusal};
#[cfg(feature = "client")]
pub use loot::PartyLootRequests;
pub use relations::{CLT_RELATION, HOSTILE_MIN_LEVEL, RELATION_COMMAND_LEN, RelationCommand, RelationKind, RelationRefusal};
#[cfg(feature = "client")]
pub use relations::RelationRequests;

pub const SRV_PLAYER_JOIN: u8 = 0x5B;
pub const SRV_PLAYER_LEFT: u8 = 0x5C;
pub const SRV_ROSTER_UPDATE: u8 = 0x75;
pub const SRV_PARTY_STATE: u8 = 0x8B;
pub const SRV_RELATION: u8 = 0x8C;
pub const SRV_PARTY_ASSIGN: u8 = 0x8D;

/// Fixed part of 0x5B (the offset of the guild tag).
pub const PLAYER_JOIN_FIXED_LEN: usize = 0x22;
/// The longest 0x5B (the fixed part and the 256-byte tag field).
pub const PLAYER_JOIN_MAX_LEN: usize = 0x22 + 256;
pub const PLAYER_LEFT_LEN: usize = 5;
pub const ROSTER_UPDATE_LEN: usize = 13;
pub const PARTY_STATE_LEN: usize = 6;
pub const RELATION_LEN: usize = 11;
pub const PARTY_ASSIGN_LEN: usize = 7;

/// Party id -1 (no party) as sent in a u16.
pub const NO_PARTY: u16 = 0xFFFF;

/// Relation flag bits (module note).
pub mod relation {
    pub const LOOT: u16 = 1;
    pub const IGNORE: u16 = 2;
    pub const SQUELCH: u16 = 4;
    pub const HOSTILE: u16 = 8;
}

/// Party state of the local player toward another player (module note).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartyState {
    /// 0: the other player has no party; the local player may invite.
    CanInvite,
    /// 1: the other player is in a party.
    InParty,
    /// 2: the other player invited the local player.
    InvitedBy,
    /// 4: the local player invited the other player.
    Invited,
    /// Any other value, kept raw.
    Other(u16),
}

impl PartyState {
    pub fn from_raw(raw: u16) -> Self {
        match raw {
            0 => PartyState::CanInvite,
            1 => PartyState::InParty,
            2 => PartyState::InvitedBy,
            4 => PartyState::Invited,
            n => PartyState::Other(n),
        }
    }
}

/// 0x5B as sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlayerJoin {
    pub player: u32,
    pub class: u8,
    /// The name up to its NUL (16 bytes at most).
    pub name: Vec<u8>,
    pub level: u16,
    /// [`NO_PARTY`]: no party.
    pub party: u16,
    pub unknown_1c: u16,
    pub party_flags: u16,
    pub guild_flags: u16,
    pub guild_tag: Vec<u8>,
    pub guild_name: Vec<u8>,
}

/// 0x75 as sent: the other player as the local player's client sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RosterUpdate {
    pub player: u32,
    pub party: u16,
    pub level: u16,
    /// The local player's flags toward the other: [`relation`] bits.
    pub flags: u16,
    /// The local player's party state toward the other: [`PartyState`].
    pub party_state: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RosterPacket {
    Join(PlayerJoin),
    Left { player: u32 },
    Update(RosterUpdate),
    /// 0x8B: the local player's party state toward `player`.
    PartyState { player: u32, state: u8 },
    /// 0x8C: the flags of `from` toward `to`.
    Relation { from: u32, to: u32, flags: u16 },
    /// 0x8D: `player`'s party id.
    PartyAssign { player: u32, party: u16 },
}

/// What [`decode`] found at the start of a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decoded {
    /// Not one of this module's opcodes.
    NotRoster,
    /// A roster message whose frame is not complete yet.
    Incomplete,
    /// A frame length that cannot be consumed (the stream cannot be resynchronised).
    Invalid(String),
    /// A complete frame of this length; None: the frame was consumed but its fields did not parse (`Other`).
    Frame(Option<RosterPacket>, usize),
}

#[cfg(feature = "client")]
fn u16_at(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

#[cfg(feature = "client")]
fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

/// Bytes up to the first NUL (or the end).
#[cfg(feature = "client")]
fn c_str(d: &[u8]) -> &[u8] {
    &d[..d.iter().position(|&b| b == 0).unwrap_or(d.len())]
}

/// Frames and decodes one roster message at the start of `data` (module note).
#[cfg(feature = "client")]
pub fn decode(data: &[u8]) -> Decoded {
    let Some(&opcode) = data.first() else { return Decoded::NotRoster };
    let len = match opcode {
        SRV_PLAYER_JOIN => {
            let Some(raw) = data.get(1..3) else { return Decoded::Incomplete };
            let n = usize::from(u16::from_le_bytes([raw[0], raw[1]]));
            if !(3..=PLAYER_JOIN_MAX_LEN).contains(&n) {
                return Decoded::Invalid(format!("D2GS 0x5b with length {n}"));
            }
            n
        }
        SRV_PLAYER_LEFT => PLAYER_LEFT_LEN,
        SRV_ROSTER_UPDATE => ROSTER_UPDATE_LEN,
        SRV_PARTY_STATE => PARTY_STATE_LEN,
        SRV_RELATION => RELATION_LEN,
        SRV_PARTY_ASSIGN => PARTY_ASSIGN_LEN,
        _ => return Decoded::NotRoster,
    };
    let Some(d) = data.get(..len) else { return Decoded::Incomplete };
    Decoded::Frame(parse(d), len)
}

/// One complete frame (its length checked by [`decode`]).
#[cfg(feature = "client")]
pub fn parse(d: &[u8]) -> Option<RosterPacket> {
    Some(match *d.first()? {
        SRV_PLAYER_JOIN => {
            if d.len() < PLAYER_JOIN_FIXED_LEN {
                return None;
            }
            let rest = &d[PLAYER_JOIN_FIXED_LEN..];
            let tag = c_str(rest);
            let after = rest.get(tag.len() + 1..).unwrap_or(&[]);
            RosterPacket::Join(PlayerJoin {
                player: u32_at(d, 3),
                class: d[7],
                name: c_str(&d[8..0x18]).to_vec(),
                level: u16_at(d, 0x18),
                party: u16_at(d, 0x1A),
                unknown_1c: u16_at(d, 0x1C),
                party_flags: u16_at(d, 0x1E),
                guild_flags: u16_at(d, 0x20),
                guild_tag: tag.to_vec(),
                guild_name: c_str(after).to_vec(),
            })
        }
        SRV_PLAYER_LEFT if d.len() == PLAYER_LEFT_LEN => RosterPacket::Left { player: u32_at(d, 1) },
        SRV_ROSTER_UPDATE if d.len() == ROSTER_UPDATE_LEN => RosterPacket::Update(RosterUpdate {
            player: u32_at(d, 1),
            party: u16_at(d, 5),
            level: u16_at(d, 7),
            flags: u16_at(d, 9),
            party_state: u16_at(d, 0xB),
        }),
        SRV_PARTY_STATE if d.len() == PARTY_STATE_LEN => RosterPacket::PartyState { player: u32_at(d, 1), state: d[5] },
        SRV_RELATION if d.len() == RELATION_LEN => RosterPacket::Relation { from: u32_at(d, 1), to: u32_at(d, 5), flags: u16_at(d, 9) },
        SRV_PARTY_ASSIGN if d.len() == PARTY_ASSIGN_LEN => RosterPacket::PartyAssign { player: u32_at(d, 1), party: u16_at(d, 5) },
        _ => return None,
    })
}

/// A value with the order of the message that set it.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seen<T> {
    value: T,
    seq: u64,
}

/// What the messages published about one player (other than the 0x5B fields).
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Facts {
    level: Option<Seen<u16>>,
    party: Option<Seen<u16>>,
    party_state: Option<Seen<u16>>,
    /// 0x75 flags: the local player toward this player.
    local_flags: Option<Seen<u16>>,
}

#[cfg(feature = "client")]
impl Facts {
    fn set<T: Copy>(slot: &mut Option<Seen<T>>, value: T, seq: u64) {
        if slot.is_none_or(|s| s.seq <= seq) {
            *slot = Some(Seen { value, seq });
        }
    }
}

/// One player of the game roster, as published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterMember {
    pub player: u32,
    pub class: u8,
    pub name: String,
    /// The latest of 0x5B and 0x75.
    pub level: u16,
    /// The latest of 0x5B, 0x75 and 0x8D; [`NO_PARTY`]: none.
    pub party: u16,
    pub guild_tag: String,
    pub guild_name: String,
    /// The local player's party state toward this player (0x75 / 0x8B, the later); None before either.
    pub party_state: Option<u16>,
}

impl RosterMember {
    pub fn party(&self) -> Option<u16> {
        (self.party != NO_PARTY).then_some(self.party)
    }
}

/// The game's player roster of one session (module note). One per game session.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct PartyRoster {
    members: Vec<(PlayerJoin, Seen<()>)>,
    facts: BTreeMap<u32, Facts>,
    /// 0x8C flags of (from, to).
    relations: BTreeMap<(u32, u32), Seen<u16>>,
    /// Admission boundary for reused IDs. A departed ID stays here and its next admission advances the boundary.
    chat_identity_since: BTreeMap<u32, u64>,
    local: Option<u32>,
    seq: u64,
}

#[cfg(feature = "client")]
impl PartyRoster {
    pub fn new() -> Self {
        Self::default()
    }

    /// The local player's GUID (the client's confirmed 0x59 assignment).
    pub fn set_local(&mut self, player: u32) {
        if self.local != Some(player) {
            self.local = Some(player);
            self.seq += 1;
        }
    }

    pub fn local(&self) -> Option<u32> {
        self.local
    }

    /// Changes with every applied message (a publish key).
    pub fn revision(&self) -> u64 {
        self.seq
    }

    pub fn apply(&mut self, packet: &RosterPacket) {
        self.seq += 1;
        let seq = self.seq;
        match packet {
            RosterPacket::Join(join) => {
                let entry = (join.clone(), Seen { value: (), seq });
                let existing = self.members.iter_mut().find(|(j, _)| j.player == join.player);
                let reused = match &existing {
                    Some((previous, _)) => !previous.name.eq_ignore_ascii_case(&join.name),
                    None => self.chat_identity_since.contains_key(&join.player),
                };
                if reused {
                    self.chat_identity_since.insert(join.player, seq);
                }
                match existing {
                    Some(slot) => *slot = entry,
                    None => self.members.push(entry),
                }
            }
            RosterPacket::Left { player } => {
                self.members.retain(|(j, _)| j.player != *player);
                self.facts.remove(player);
                self.relations.retain(|(from, to), _| from != player && to != player);
                self.chat_identity_since.insert(*player, seq);
            }
            RosterPacket::Update(u) => {
                let f = self.facts.entry(u.player).or_default();
                Facts::set(&mut f.level, u.level, seq);
                Facts::set(&mut f.party, u.party, seq);
                Facts::set(&mut f.party_state, u.party_state, seq);
                Facts::set(&mut f.local_flags, u.flags, seq);
            }
            RosterPacket::PartyState { player, state } => {
                Facts::set(&mut self.facts.entry(*player).or_default().party_state, u16::from(*state), seq);
            }
            RosterPacket::Relation { from, to, flags } => {
                self.relations.insert((*from, *to), Seen { value: *flags, seq });
            }
            RosterPacket::PartyAssign { player, party } => {
                Facts::set(&mut self.facts.entry(*player).or_default().party, *party, seq);
            }
        }
    }

    fn member_of(&self, join: &PlayerJoin, joined: u64) -> RosterMember {
        let f = self.facts.get(&join.player).copied().unwrap_or_default();
        // A value from before the 0x5B that set the entry is still the later one only if its message came later.
        let newer = |s: Option<Seen<u16>>, base: u16| s.filter(|s| s.seq > joined).map_or(base, |s| s.value);
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        RosterMember {
            player: join.player,
            class: join.class,
            name: text(&join.name),
            level: newer(f.level, join.level),
            party: newer(f.party, join.party),
            guild_tag: text(&join.guild_tag),
            guild_name: text(&join.guild_name),
            party_state: f.party_state.map(|s| s.value),
        }
    }

    /// Every player with a 0x5B entry, in 0x5B order (the local player included).
    /// The number of listed players other than the local one (no allocation; per-frame readers).
    pub fn others(&self) -> usize {
        self.members.iter().filter(|(j, _)| Some(j.player) != self.local).count()
    }

    pub fn members(&self) -> Vec<RosterMember> {
        self.members.iter().map(|(j, s)| self.member_of(j, s.seq)).collect()
    }

    pub fn member(&self, player: u32) -> Option<RosterMember> {
        self.members.iter().find(|(j, _)| j.player == player).map(|(j, s)| self.member_of(j, s.seq))
    }

    /// Whether ordinary chat's sender bytes uniquely identify a current peer with confirmed outgoing Squelch.
    /// First admissions can use early relation updates. Reused IDs require an update for the new admission.
    pub fn confirmed_chat_squelch(&self, sender: &[u8]) -> bool {
        let Some(local) = self.local else { return false };
        if sender.is_empty() || !self.members.iter().any(|(join, _)| join.player == local) {
            return false;
        }
        let mut speakers = self.members.iter().filter(|(join, _)| join.name.eq_ignore_ascii_case(sender));
        let Some((speaker, _)) = speakers.next() else { return false };
        if speaker.player == local || speakers.next().is_some() {
            return false;
        }
        let local_since = self.chat_identity_since.get(&local).copied().unwrap_or_default();
        let speaker_since = self.chat_identity_since.get(&speaker.player).copied().unwrap_or_default();
        self.flag_observation(local, speaker.player).is_some_and(|observation| {
            observation.seq > local_since.max(speaker_since) && observation.value & relation::SQUELCH != 0
        })
    }

    /// The [`relation`] flags of `from` toward `to`: 0x8C, or for the local player also 0x75 flags (the later).
    /// None: no message gave them.
    pub fn flags(&self, from: u32, to: u32) -> Option<u16> {
        self.flag_observation(from, to).map(|flags| flags.value)
    }

    fn flag_observation(&self, from: u32, to: u32) -> Option<Seen<u16>> {
        let pair = self.relations.get(&(from, to)).copied();
        let update = (self.local == Some(from)).then(|| self.facts.get(&to).and_then(|f| f.local_flags)).flatten();
        match (pair, update) {
            (Some(p), Some(u)) => Some(if u.seq > p.seq { u } else { p }),
            (p, u) => p.or(u),
        }
    }
}

#[cfg(feature = "client")]
impl PartyRoster {
    /// The `seq` of the last published party state toward `player` (a request's answer moves it).
    fn state_seq(&self, player: u32) -> Option<u64> {
        self.facts.get(&player).and_then(|f| f.party_state).map(|s| s.seq)
    }
}

/// D2GS 0x01 arena flags bit of a hardcore game (module note).
pub const GAME_FLAG_HARDCORE: u32 = 0x800;

/// Whether the joined game is hardcore, from the server's 0x01 game flags (module note).
pub fn hardcore_game(flags: &crate::d2gs::GameFlags) -> bool {
    flags.flags & GAME_FLAG_HARDCORE != 0
}

/// Client 0x5E (module note).
pub const CLT_PARTY: u8 = 0x5E;
pub const PARTY_COMMAND_LEN: usize = 6;

/// The 0x5E party requests this module sends (the type byte, module note).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartyAction {
    /// 6: invite the player (party state 0).
    Invite,
    /// 7: cancel the local player's invitation (party state 4; the classic client's party button sends it there).
    Cancel,
    /// 8: accept the player's invitation (party state 2).
    Accept,
    /// 9: leave the local player's party (local GUID).
    Leave,
}

impl PartyAction {
    pub fn code(self) -> u8 {
        match self {
            Self::Invite => 6,
            Self::Cancel => 7,
            Self::Accept => 8,
            Self::Leave => 9,
        }
    }
    /// The invite or accept state required toward the target.
    pub fn required_state(self) -> Option<u16> {
        match self {
            Self::Invite => Some(0),
            Self::Cancel => Some(4),
            Self::Accept => Some(2),
            Self::Leave => None,
        }
    }
}

/// One 0x5E message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartyCommand {
    pub action: PartyAction,
    pub player: u32,
}

impl PartyCommand {
    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; PARTY_COMMAND_LEN] {
        let g = self.player.to_le_bytes();
        [CLT_PARTY, self.action.code(), g[0], g[1], g[2], g[3]]
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The whole message; None for another length, id or type.
    #[cfg(feature = "server")]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        if packet.len() != PARTY_COMMAND_LEN || packet[0] != CLT_PARTY {
            return None;
        }
        let action = match packet[1] {
            6 => PartyAction::Invite,
            7 => PartyAction::Cancel,
            8 => PartyAction::Accept,
            9 => PartyAction::Leave,
            _ => return None,
        };
        Some(Self { action, player: u32::from_le_bytes([packet[2], packet[3], packet[4], packet[5]]) })
    }
}

/// Why a party request was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartyRefusal {
    /// The local player's GUID (0x59) is not known yet.
    NoLocalPlayer,
    /// An invite or accept targets the local player.
    SelfTarget,
    /// A leave targets another player.
    LeaveTarget,
    /// The local player has no party or no other member shares it.
    NoSharedParty,
    /// No 0x5B entry for the target (not in the game, or not published yet).
    NotInRoster,
    /// The published party state toward the target is not the one the server's handler requires (None: none
    /// published yet).
    State(Option<u16>),
    /// An earlier request waits for the server's answer.
    Pending,
}

/// The session's party requests: gating on the published roster and one request at a time (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct PartyRequests {
    /// The sent command and, for invites and accepts, the target's party state `seq` at sending.
    pending: Option<(PartyCommand, Option<u64>)>,
    /// When the pending command was written (host clock, ms); see [`PARTY_ANSWER_MS`].
    sent_ms: Option<u64>,
}

/// How long a written 0x5E waits for its roster answer before the gate reopens. The classic client has no
/// such gate (it writes every button press); the server answers an accepted request in its next roster update (one
/// game frame) and refuses some requests silently (no reply), which would leave the one-at-a-time gate shut for the
/// rest of the game. A chosen value, well above a frame plus latency.
pub const PARTY_ANSWER_MS: u64 = 2_000;

#[cfg(feature = "client")]
impl PartyRequests {
    pub fn new() -> Self {
        Self::default()
    }

    /// The request still waiting for a server roster update.
    pub fn pending(&mut self, roster: &PartyRoster) -> Option<PartyCommand> {
        if let Some((command, seq)) = self.pending {
            let member = roster.member(command.player);
            let answered = match command.action {
                PartyAction::Leave => {
                    roster.local() != Some(command.player) || member.is_none_or(|m| m.party().is_none())
                }
                PartyAction::Invite | PartyAction::Cancel | PartyAction::Accept => {
                    member.is_none() || roster.state_seq(command.player) != seq
                }
            };
            if answered {
                self.pending = None;
            }
        }
        self.pending.map(|(c, _)| c)
    }

    /// Request Leave using the current session's local player.
    pub fn request_leave(&mut self, roster: &PartyRoster) -> Result<PartyCommand, PartyRefusal> {
        let local = roster.local().ok_or(PartyRefusal::NoLocalPlayer)?;
        self.request(roster, PartyAction::Leave, local)
    }

    /// The command to send for `action` on `player`, recorded as pending; or why it is refused.
    pub fn request(&mut self, roster: &PartyRoster, action: PartyAction, player: u32) -> Result<PartyCommand, PartyRefusal> {
        let local = roster.local().ok_or(PartyRefusal::NoLocalPlayer)?;
        let required_state = action.required_state();
        match required_state {
            None if player != local => return Err(PartyRefusal::LeaveTarget),
            Some(_) if player == local => return Err(PartyRefusal::SelfTarget),
            _ => {}
        }
        let member = roster.member(player).ok_or(PartyRefusal::NotInRoster)?;
        if self.pending(roster).is_some() {
            return Err(PartyRefusal::Pending);
        }
        let seq = if let Some(state) = required_state {
            if member.party_state != Some(state) {
                return Err(PartyRefusal::State(member.party_state));
            }
            roster.state_seq(player)
        } else {
            let party = member.party().ok_or(PartyRefusal::NoSharedParty)?;
            if !roster.members().iter().any(|m| m.player != player && m.party() == Some(party)) {
                return Err(PartyRefusal::NoSharedParty);
            }
            None
        };
        let command = PartyCommand { action, player };
        self.pending = Some((command, seq));
        Ok(command)
    }

    /// The write failed: nothing waits for an answer.
    pub fn cancel(&mut self) {
        self.pending = None;
        self.sent_ms = None;
    }

    /// The pending command was written at `now_ms`.
    pub fn written(&mut self, now_ms: u64) {
        if self.pending.is_some() {
            self.sent_ms = Some(now_ms);
        }
    }

    /// A written command with no roster answer after [`PARTY_ANSWER_MS`] is a silent refusal: the gate reopens.
    /// True when a request was retired.
    pub fn retire_unanswered(&mut self, now_ms: u64) -> bool {
        let expired = self.pending.is_some() && self.sent_ms.is_some_and(|t| now_ms.saturating_sub(t) >= PARTY_ANSWER_MS);
        if expired {
            self.cancel();
        }
        expired
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests;
