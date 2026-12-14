//! Client 0x5D relation toggles 2..=4 (ignore, squelch, hostile) and their gate on the published
//! roster. Action 1 (corpse loot) is `loot.rs`.
//!
//! 1.14d behaviour:
//! - Client: the roster's listen button toggles flag 2 (0x5D 2), the mute button flag 4 (0x5D 3; it also adds the
//!   roster name to the chat ignore list, or removes it, by pattern), the hostile button flag 8 (0x5D 4). Each
//!   toggles the local flag, then sends 0x5D (action, roster GUID, new flag 1 / 0). The hostile button acts only
//!   while the local player is hostile toward the target or the target's roster level is at least 9. After a
//!   declaration toward a member of the local player's party, the client leaves that party locally (no 0x5E; the
//!   server leaves the party itself, below).
//! - Server (exactly 7 bytes, no arena, type <= 10):
//!   - Ignore / squelch: the flag follows the toggle (0 clears, any other value sets) and both 0x75 roster updates are
//!     sent. They never fail.
//!   - Hostile FAILS when the requester is not in a town room or either player's base level is below 9, in both
//!     directions (also for toggle 0). Nothing is sent back. A failure aborts the client unless the game type is 3.
//!     This gate refuses those requests.
//!   - Otherwise toggle 0 removes the requester's hostility (0x8C requester -> target cleared; the target keeps its
//!     own flag) and sends the target 0x5A 7 type 4. A declaration within 60 s of the requester's previous
//!     declaration toward the target sends 0x5A 0x10 (hostile timeout) and re-broadcasts both 0x8C instead; the
//!     delay is server state, so this gate does not predict it. A declaration sets hostility both ways (0x8C both
//!     directions, flag 8), sends the target 0x5A 7 type 3, removes the requester's town portal, and leaves a party
//!     the two share.
//!   - The handler compares the masked flag (8 for hostile) with the toggle, so only toggle 0 on a clear flag is the
//!     "unchanged" path; this gate refuses an unchanged toggle before sending.
//!
//! Policy: one toggle at a time; it is answered when the server publishes the local player's flags toward the
//! target again (0x8C local -> target or 0x75 flags, `PartyRoster::flags`). Every accepted path above publishes
//! them.

#[cfg(feature = "client")]
use super::PartyRoster;
use super::relation;

/// Client 0x5D.
pub const CLT_RELATION: u8 = 0x5D;
pub const RELATION_COMMAND_LEN: usize = 7;
/// The base level both players need for a hostility change (module note).
pub const HOSTILE_MIN_LEVEL: u16 = 9;

/// A 0x5D relation toggle of this module (the type byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RelationKind {
    /// 2: ignore (the client's "listen" button; flag 2).
    Ignore,
    /// 3: squelch (flag 4).
    Squelch,
    /// 4: hostile (flag 8).
    Hostile,
}

impl RelationKind {
    pub const fn code(self) -> u8 {
        match self {
            Self::Ignore => 2,
            Self::Squelch => 3,
            Self::Hostile => 4,
        }
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            2 => Some(Self::Ignore),
            3 => Some(Self::Squelch),
            4 => Some(Self::Hostile),
            _ => None,
        }
    }

    /// The [`relation`] flag bit this toggle changes.
    pub const fn flag(self) -> u16 {
        match self {
            Self::Ignore => relation::IGNORE,
            Self::Squelch => relation::SQUELCH,
            Self::Hostile => relation::HOSTILE,
        }
    }
}

/// One 0x5D message of [`RelationKind`]: `[0x5D, type, toggle, GUID u32]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelationCommand {
    pub kind: RelationKind,
    pub player: u32,
    pub on: bool,
}

impl RelationCommand {
    #[cfg(feature = "client")]
    pub fn encode(self) -> [u8; RELATION_COMMAND_LEN] {
        let [a, b, c, d] = self.player.to_le_bytes();
        [CLT_RELATION, self.kind.code(), u8::from(self.on), a, b, c, d]
    }

    #[cfg(feature = "client")]
    pub fn write(self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The whole message; None for another length, id, type or a toggle other than 0 / 1.
    #[cfg(feature = "server")]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        if packet.len() != RELATION_COMMAND_LEN || packet[0] != CLT_RELATION || packet[2] > 1 {
            return None;
        }
        Some(Self {
            kind: RelationKind::from_code(packet[1])?,
            on: packet[2] == 1,
            player: u32::from_le_bytes([packet[3], packet[4], packet[5], packet[6]]),
        })
    }
}

/// Why a relation toggle was not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelationRefusal {
    /// The local player's GUID (0x59) is not known yet.
    NoLocalPlayer,
    /// The target is the local player or has no 0x5B entry.
    InvalidTarget,
    /// No 0x8C / 0x75 gave the local player's flags toward the target yet.
    UnknownFlags,
    /// The published flag already has the requested value.
    Unchanged,
    /// Hostile: the local player is not in town (the server fails the request; module note).
    NotInTown,
    /// Hostile: the local player's or the target's level is below [`HOSTILE_MIN_LEVEL`] (the server fails the
    /// request); None: the local player's roster entry is missing.
    Level(Option<u16>),
    /// An earlier toggle waits for the server's flags.
    Pending,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
struct Pending {
    local: u32,
    command: RelationCommand,
    flags_seq: u64,
}

/// The session's relation toggles: gated on the published roster, one at a time (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct RelationRequests {
    pending: Option<Pending>,
}

#[cfg(feature = "client")]
impl RelationRequests {
    pub fn new() -> Self {
        Self::default()
    }

    /// The toggle still waiting for the server's flags.
    pub fn pending(&mut self, roster: &PartyRoster) -> Option<RelationCommand> {
        if let Some(p) = self.pending {
            let waiting = roster.local() == Some(p.local)
                && roster.member(p.command.player).is_some()
                && roster.flag_observation(p.local, p.command.player).is_some_and(|f| f.seq == p.flags_seq);
            if !waiting {
                self.pending = None;
            }
        }
        self.pending.map(|p| p.command)
    }

    /// Toggle `kind` toward `player` to `on`. `in_town`: the local player's confirmed room is a town room (the
    /// caller's area state; read only for [`RelationKind::Hostile`]).
    pub fn request(
        &mut self,
        roster: &PartyRoster,
        kind: RelationKind,
        player: u32,
        on: bool,
        in_town: bool,
    ) -> Result<RelationCommand, RelationRefusal> {
        let local = roster.local().ok_or(RelationRefusal::NoLocalPlayer)?;
        let target = roster.member(player).filter(|_| player != local).ok_or(RelationRefusal::InvalidTarget)?;
        if self.pending(roster).is_some() {
            return Err(RelationRefusal::Pending);
        }
        let flags = roster.flag_observation(local, player).ok_or(RelationRefusal::UnknownFlags)?;
        if (flags.value & kind.flag() != 0) == on {
            return Err(RelationRefusal::Unchanged);
        }
        if kind == RelationKind::Hostile {
            if !in_town {
                return Err(RelationRefusal::NotInTown);
            }
            let local_level = roster.member(local).map(|m| m.level);
            if local_level.is_none_or(|l| l < HOSTILE_MIN_LEVEL) {
                return Err(RelationRefusal::Level(local_level));
            }
            if target.level < HOSTILE_MIN_LEVEL {
                return Err(RelationRefusal::Level(Some(target.level)));
            }
        }
        let command = RelationCommand { kind, player, on };
        self.pending = Some(Pending { local, command, flags_seq: flags.seq });
        Ok(command)
    }

    /// Release a toggle whose transport write failed.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}
