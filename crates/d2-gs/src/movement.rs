//! Movement, position sync, keepalive, session end and the local player's death on the classic
//! 1.14d game protocol (uncompressed D2GS stream).
//!
//! # Client messages ([`MoveCommand`])
//!
//! | Wire | Bytes | Meaning |
//! |---|---|---|
//! | 0x01 | `[op, x u16, y u16]` | walk to a point (act subtiles) |
//! | 0x02 | `[op, unit type u32, unit GUID u32]` | walk to a unit |
//! | 0x03 | `[op, x u16, y u16]` | run to a point |
//! | 0x04 | `[op, unit type u32, unit GUID u32]` | run to a unit |
//! | 0x41 | `[op]` | resurrect (only while the player is dead) |
//! | 0x4B | `[op, unit type u32, unit GUID u32]` | ask the server to refresh a unit (resync) |
//! | 0x53 | `[op]` | Run key pressed: a walking player runs (stamina left) |
//! | 0x54 | `[op]` | Run key released: a running player walks |
//! | 0x5F | `[op, x u16, y u16]` | the client's own position (server moves or reassigns) |
//! | 0x6D | `[op, tick u32, delay u32, checksum u32]` | ping (keepalive) |
//!
//! # Server messages ([`ServerMotion`])
//!
//! | Wire | Bytes | Meaning |
//! |---|---|---|
//! | 0x16 | `[op, size u16, count u8, count x {type u8, GUID u32, x u16, y u16}]` | unit position updates |
//! | 0x74 | `[op, assign u8, player GUID u32, corpse GUID u32]` | a player corpse becomes known (unit visibility) |
//! | 0x8E | `[op, assign u8, player GUID u32, corpse GUID u32]` | corpse assigned (1) or removed (0) for every player |
//! | 0x8F | `[op, 32 bytes]` | pong, the answer to 0x6D (bytes 21..25: the checksum module word) |
//! | 0xB0 | `[op]` | game connection terminated |
//!
//! Player locomotion and the death itself arrive in messages other modules decode: 0x0F (`WorldEvent::Movement`),
//! 0x10 and 0x0D (`skill_casts::CastPacket::ToTarget` / `PlayerHit`), 0x15 (`WorldEvent::Position`), 0x95 / 0x96.
//! [`PlayerMessage`] names the mode code at byte 6 of 0x0D / 0x0F / 0x10.
//!
//! # Protocol rules
//!
//! - Client sizes 0x01 5, 0x02 9, 0x03 5, 0x04 9, 0x41 1, 0x4B 9, 0x53 1, 0x54 1, 0x5F 5, 0x6D 13; server 0x74 10,
//!   0x8E 10, 0x8F 33, 0xB0 1, 0x16 variable. The client sizes 0x16 by its u16 at byte 1 once 13 bytes are buffered.
//! - 0x53 / 0x54 (size 1, else 3): a player in walk mode with stamina left changes to run mode; a player in run
//!   mode changes to walk mode. Neither touches the path target. The client sends 0x53 on a Run key press (a
//!   living walking player with stamina runs) and 0x54 on its release (with Always Run off a running player walks).
//! - Server receivers: walk / run read two u16 subtiles and refuse a point more than 50 subtiles away on either
//!   axis from the server position (refused, no abort, and after 25 game frames without an accepted move the
//!   server sends 0x15 reassign). 0x41 resurrects only in dead mode. 0x4B refreshes a unit in a neighbouring room
//!   (teleported flag). 0x5F moves the player toward the client's point, or reassigns it with 0x15. A receiver
//!   result of 3 or more (wrong size) aborts the client as cheating.
//! - Mode messages: death sends 0x0D code 0x08 to every client including the player's own, dead 0x0D code 0x09 to
//!   every client, neutral 0x0D code 0x07 and walk / run 0x0F / 0x10 codes 0x01 / 0x17 only to the other clients,
//!   get-hit 0x0D code 0x06, knockback 0x0F code 0x14.
//! - Every client message refreshes the client's last packet tick; 0x6D records a ping and answers with 0x8F; the
//!   heartbeat check disconnects a client 45 s after its last message (10 s for hardcore after 10 pings); a joining
//!   client gets 180 s of grace.
//! - The dead player's body is announced with 0x8E assign 1 to every player, and 0x8E assign 0 when the corpse is
//!   recovered.
//!
//! # Keepalive
//!
//! BNETDocs D2GS_PING (<https://bnetdocs.org/packet/352/d2gs-ping>): "This packet should be sent every five to seven
//! seconds to avoid timeout." [`PING_INTERVAL_MS`] is the lower bound.
//!
//! The client pings at most every 5 s; 0x6D holds the OS tick count, half the average ping and a checksum word. The
//! client stores the eight u32 words of 0x8F; the words at bytes 21 / 25 / 29 (each multiplied by `0x470e31c1`) name
//! a module and an offset, and when the module name's first byte is not 0 the next 0x6D carries two words read from
//! that module's memory (`0xcccccccc` when it is not loaded), multiplied by `-0x49bf21bf`; with no module named the
//! checksum is 0. The ping is the time from the last 0x6D to the 0x8F; the average covers the first 10 round trips
//! only. The server keeps `server tick - tick - delay` (a moving average of 10, or a running average of the first 10
//! in the client list) and answers with a 0x8F of 32 zero bytes (no module named, checksum 0).
//!
//! This client writes its own millisecond clock as the tick (the classic `GetTickCount()` is the OS uptime; the server
//! only subtracts it from its own clock, which is meaningful on one machine only), half the average of the first 10
//! round trips as the delay, and checksum 0. A server that names a module in 0x8F ([`Heartbeat::module_requested`])
//! gets 0 instead of the memory words. The meaning of 0xB0 beyond "terminated" is unknown.

#[cfg(feature = "client")]
use std::io::{self, Write};

use crate::d2gs::Position;

/// The server's per-axis range for a walk or run point.
pub const MAX_COMMAND_DISTANCE: u16 = 50;
/// The ping cadence: BNETDocs "every five to seven seconds", lower bound.
pub const PING_INTERVAL_MS: u64 = 5_000;
/// The server's heartbeat limit after the client's last message (softcore).
pub const HEARTBEAT_TIMEOUT_MS: u64 = 45_000;
/// Game frames per second of the classic server loop; a path velocity of `v` moves `v / 16` subtiles per frame
/// (the server's base 1024, a path velocity of charstats velocity << 8, a 0x1000 direction unit and 16.16
/// coordinates).
pub const GAME_FRAMES_PER_SECOND: f32 = 25.;

/// The client message size of each wire id this module writes.
pub const fn client_len(op: u8) -> Option<usize> {
    match op {
        0x01 | 0x03 | 0x5F => Some(5),
        0x02 | 0x04 | 0x4B => Some(9),
        0x41 | 0x53 | 0x54 => Some(1),
        0x6D => Some(13),
        _ => None,
    }
}

/// One client movement, sync, resurrect or keepalive message (module table).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MoveCommand {
    Walk(Position),
    Run(Position),
    WalkToUnit { unit_type: u32, unit_id: u32 },
    RunToUnit { unit_type: u32, unit_id: u32 },
    Resurrect,
    RequestReassign { unit_type: u32, unit_id: u32 },
    UpdatePlayerPos(Position),
    Ping { tick: u32, delay: u32 },
    /// 0x53: the Run key turned the current walk into a run.
    TurnStaminaOn,
    /// 0x54: the released Run key turned the current run into a walk.
    TurnStaminaOff,
}

impl MoveCommand {
    pub fn opcode(&self) -> u8 {
        match self {
            Self::Walk(_) => 0x01,
            Self::WalkToUnit { .. } => 0x02,
            Self::Run(_) => 0x03,
            Self::RunToUnit { .. } => 0x04,
            Self::Resurrect => 0x41,
            Self::RequestReassign { .. } => 0x4B,
            Self::UpdatePlayerPos(_) => 0x5F,
            Self::Ping { .. } => 0x6D,
            Self::TurnStaminaOn => 0x53,
            Self::TurnStaminaOff => 0x54,
        }
    }

    /// The frame, through the catalogue layouts (`spec/d2gs/catalogue.toml`; 0x6D writes a zero Warden word).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        self.frame()
    }

    #[cfg(any(feature = "client", feature = "server"))]
    pub(crate) fn frame(&self) -> Vec<u8> {
        use crate::d2gs_messages::{c2s, ClientMessage, ClientOwnerLayout as L};
        match *self {
            Self::Walk(p) => L::Walk(c2s::Walk { x: p.x, y: p.y }).frame(),
            Self::Run(p) => L::Run(c2s::Run { x: p.x, y: p.y }).frame(),
            Self::UpdatePlayerPos(p) => L::UpdatePlayerPos(c2s::UpdatePlayerPos { x: p.x, y: p.y }).frame(),
            Self::WalkToUnit { unit_type, unit_id } => L::WalkToUnit(c2s::WalkToUnit { unit_type, unit_id }).frame(),
            Self::RunToUnit { unit_type, unit_id } => L::RunToUnit(c2s::RunToUnit { unit_type, unit_id }).frame(),
            Self::RequestReassign { unit_type, unit_id } => L::RequestReassign(c2s::RequestReassign { unit_type, unit_id }).frame(),
            Self::Resurrect => L::Resurrect(c2s::Resurrect {}).frame(),
            Self::Ping { tick, delay } => L::Ping(c2s::Ping { tick, delay, warden: 0 }).frame(),
            Self::TurnStaminaOn => ClientMessage::StaminaOn(c2s::StaminaOn {}).frame(),
            Self::TurnStaminaOff => ClientMessage::StaminaOff(c2s::StaminaOff {}).frame(),
        }
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The command of one exact client frame (tests and recorded streams); the Warden word of 0x6D is not kept.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        use crate::d2gs_messages::{ClientMessage, ClientOwnerLayout as L};
        let op = *b.first()?;
        client_len(op)?;
        if matches!(op, 0x53 | 0x54) {
            return match ClientMessage::decode(b).ok()? {
                ClientMessage::StaminaOn(_) => Some(Self::TurnStaminaOn),
                ClientMessage::StaminaOff(_) => Some(Self::TurnStaminaOff),
                _ => None,
            };
        }
        Some(match L::decode(b).ok()? {
            L::Walk(m) => Self::Walk(Position { x: m.x, y: m.y }),
            L::Run(m) => Self::Run(Position { x: m.x, y: m.y }),
            L::UpdatePlayerPos(m) => Self::UpdatePlayerPos(Position { x: m.x, y: m.y }),
            L::WalkToUnit(m) => Self::WalkToUnit { unit_type: m.unit_type, unit_id: m.unit_id },
            L::RunToUnit(m) => Self::RunToUnit { unit_type: m.unit_type, unit_id: m.unit_id },
            L::RequestReassign(m) => Self::RequestReassign { unit_type: m.unit_type, unit_id: m.unit_id },
            L::Resurrect(_) => Self::Resurrect,
            L::Ping(m) => Self::Ping { tick: m.tick, delay: m.delay },
            _ => return None,
        })
    }
}

/// The point the server accepts for a walk or run from `from` toward `to`: unchanged within
/// [`MAX_COMMAND_DISTANCE`] on both axes, else moved back along the same line until the longer axis is at the limit.
pub fn clamp_target(from: Position, to: Position) -> Position {
    let (dx, dy) = (i32::from(to.x) - i32::from(from.x), i32::from(to.y) - i32::from(from.y));
    let longer = dx.abs().max(dy.abs());
    let limit = i32::from(MAX_COMMAND_DISTANCE);
    if longer <= limit {
        return to;
    }
    // Toward zero, so the clamped point never passes the limit.
    let scale = |d: i32| d * limit / longer;
    let axis = |base: u16, d: i32| (i32::from(base) + scale(d)).clamp(0, i32::from(u16::MAX)) as u16;
    Position { x: axis(from.x, dx), y: axis(from.y, dy) }
}

/// The mode code a 0x0D / 0x0F / 0x10 carries at byte 6 for a player (module note).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerMessage {
    Walk,
    Run,
    GetHit,
    Neutral,
    Death,
    Dead,
    Knockback,
    Other(u8),
}

impl PlayerMessage {
    pub fn of(code: u8) -> Self {
        match code {
            0x01 => Self::Walk,
            0x17 => Self::Run,
            0x06 => Self::GetHit,
            0x07 => Self::Neutral,
            0x08 => Self::Death,
            0x09 => Self::Dead,
            0x14 => Self::Knockback,
            c => Self::Other(c),
        }
    }
}

/// One record of server 0x16.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UnitUpdate {
    pub unit_type: u8,
    pub unit_id: u32,
    pub position: Position,
}

/// A decoded server message of this module (module table).
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ServerMotion {
    /// 0x16: current positions of units.
    UnitUpdates(Vec<UnitUpdate>),
    /// 0x74 (`player_message`) or 0x8E: `owner`'s corpse `corpse` is assigned (true) or removed.
    Corpse { player_message: bool, assign: bool, owner: u32, corpse: u32 },
    /// 0x8F: the answer to a 0x6D ping; `module` is the raw word at byte 21 (the checksum module name, module note).
    Pong { module: u32 },
    /// 0xB0: the server ended the game connection.
    Terminated,
}

impl ServerMotion {
    /// The wire id of the message.
    pub(crate) fn wire_id(&self) -> u8 {
        match self {
            Self::UnitUpdates(_) => 0x16,
            Self::Corpse { player_message, .. } => if *player_message { 0x74 } else { 0x8E },
            Self::Pong { .. } => 0x8F,
            Self::Terminated => 0xB0,
        }
    }

    /// The frame, through the catalogue layouts.
    #[cfg(feature = "server")]
    pub fn encode(&self) -> Vec<u8> {
        self.frame()
    }

    #[cfg(any(feature = "client", feature = "server"))]
    pub(crate) fn frame(&self) -> Vec<u8> {
        use crate::d2gs_messages::{s2c, ServerOwnerLayout as L};
        match self {
            Self::UnitUpdates(units) => {
                // The server's size counts one record more than it writes; the client reads `count` records and
                // skips to the size.
                let units = units
                    .iter()
                    .map(|u| s2c::UnitPosition { unit_type: u.unit_type, unit_id: u.unit_id, x: u.position.x, y: u.position.y })
                    .collect();
                L::UnitPositions(s2c::UnitPositions { units, trailing: vec![0; 9] }).frame()
            }
            &Self::Corpse { player_message, assign, owner, corpse } => {
                let (assign, player_id, corpse_id) = (u8::from(assign), owner, corpse);
                if player_message {
                    L::PlayerCorpse(s2c::PlayerCorpse { assign, player_id, corpse_id }).frame()
                } else {
                    L::CorpseAssign(s2c::CorpseAssign { assign, player_id, corpse_id }).frame()
                }
            }
            Self::Pong { module } => {
                let mut data = vec![0; 32];
                data[20..24].copy_from_slice(&module.to_le_bytes());
                L::Pong(s2c::Pong { data }).frame()
            }
            Self::Terminated => L::ConnectionTerminated(s2c::ConnectionTerminated {}).frame(),
        }
    }
}

pub const fn is_motion_opcode(op: u8) -> bool {
    matches!(op, 0x16 | 0x74 | 0x8E | 0x8F | 0xB0)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Parsed {
    Incomplete,
    Frame(ServerMotion, usize),
    Invalid(String),
}

/// The message of this module at the front of `data` (an exact fixed frame, or the buffered stream for 0x16). The
/// layouts are the catalogue's; the framing (when a frame is complete, the 0x16 record count) is the client's.
#[cfg(feature = "client")]
pub fn parse(data: &[u8]) -> Parsed {
    use crate::d2gs_messages::{s2c, Reader, ServerOwnerLayout as L};
    let Some(&op) = data.first() else { return Parsed::Incomplete };
    let fixed = |len: usize| -> Option<L> { L::decode(data.get(..len)?).ok() };
    match op {
        0x16 => {
            // The client's receive framing reads the size once 13 bytes are buffered.
            if data.len() < 13 {
                return Parsed::Incomplete;
            }
            let size = usize::from(u16::from_le_bytes([data[1], data[2]]));
            if size < 4 {
                return Parsed::Invalid(format!("D2GS 0x16 with size {size}"));
            }
            let Some(frame) = data.get(..size) else { return Parsed::Incomplete };
            // The client reads at most the records the size holds (a larger count is cut, not refused).
            let count = usize::from(frame[3]).min((size - 4) / 9);
            let r = &mut Reader::new(&frame[4..]);
            let units = (0..count)
                .map(|_| s2c::UnitPosition::read(r).expect("count is within the size"))
                .map(|u| UnitUpdate { unit_type: u.unit_type, unit_id: u.unit_id, position: Position { x: u.x, y: u.y } })
                .collect();
            Parsed::Frame(ServerMotion::UnitUpdates(units), size)
        }
        0x74 | 0x8E => match fixed(10) {
            None => Parsed::Incomplete,
            Some(L::PlayerCorpse(m)) => Parsed::Frame(ServerMotion::Corpse { player_message: true, assign: m.assign != 0, owner: m.player_id, corpse: m.corpse_id }, 10),
            Some(L::CorpseAssign(m)) => Parsed::Frame(ServerMotion::Corpse { player_message: false, assign: m.assign != 0, owner: m.player_id, corpse: m.corpse_id }, 10),
            Some(_) => unreachable!("0x74 / 0x8E decode as corpse layouts"),
        },
        0x8F => match fixed(33) {
            Some(L::Pong(m)) => Parsed::Frame(ServerMotion::Pong { module: u32::from_le_bytes([m.data[20], m.data[21], m.data[22], m.data[23]]) }, 33),
            _ => Parsed::Incomplete,
        },
        0xB0 => Parsed::Frame(ServerMotion::Terminated, 1),
        _ => Parsed::Invalid(format!("D2GS 0x{op:02x} is not a movement message")),
    }
}

/// The classic client averages the first this many round trips only.
pub const PING_AVERAGE_SAMPLES: u32 = 10;

/// The keepalive schedule: a 0x6D every [`PING_INTERVAL_MS`], the round trip of its 0x8F (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct Heartbeat {
    last_sent: Option<u64>,
    /// When the oldest unanswered ping was written.
    waiting_since: Option<u64>,
    pub pings: u32,
    pub pongs: u32,
    /// The time from the last 0x6D to the 0x8F (the classic client's ping).
    pub last_round_trip_ms: Option<u64>,
    /// The average of the first [`PING_AVERAGE_SAMPLES`] round trips (the classic client's average ping).
    pub average_ms: u64,
    samples: u32,
    /// A 0x8F named a checksum module (the classic client would then send memory words; this one sends 0).
    pub module_requested: bool,
    /// Test hook (None in play): a shorter ping interval, to measure the link during a run.
    pub test_interval_ms: Option<u64>,
}

#[cfg(feature = "client")]
impl Heartbeat {
    /// The ping to write now, if one is due: at once after join, then after each interval. `now_ms` is the client's
    /// own clock.
    pub fn due(&mut self, now_ms: u64) -> Option<MoveCommand> {
        if self.last_sent.is_some_and(|t| now_ms.saturating_sub(t) < self.test_interval_ms.unwrap_or(PING_INTERVAL_MS)) {
            return None;
        }
        self.last_sent = Some(now_ms);
        self.waiting_since.get_or_insert(now_ms);
        self.pings += 1;
        Some(MoveCommand::Ping { tick: now_ms as u32, delay: (self.average_ms >> 1) as u32 })
    }

    /// A 0x8F arrived: the round trip from the last ping, and the running average of the first ten.
    pub fn on_pong(&mut self, now_ms: u64, module: u32) {
        self.pongs += 1;
        self.waiting_since = None;
        if module.wrapping_mul(0x470e_31c1) & 0xFF != 0 {
            self.module_requested = true;
        }
        if let Some(t) = self.last_sent {
            let ping = now_ms.saturating_sub(t);
            self.last_round_trip_ms = Some(ping);
            if self.samples < PING_AVERAGE_SAMPLES {
                self.average_ms = (self.average_ms * u64::from(self.samples) + ping) / u64::from(self.samples + 1);
                self.samples += 1;
            }
        }
    }

    /// Milliseconds the oldest ping has waited for its answer.
    pub fn unanswered_ms(&self, now_ms: u64) -> Option<u64> {
        self.waiting_since.map(|t| now_ms.saturating_sub(t))
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    /// Client message sizes 0x00..=0x70 (1.14d protocol).
    const CLIENT_SIZES_114D: [i32; 0x71] = [
        0, 5, 9, 5, 9, 5, 9, 9, 5, 9, 9, 1, 5, 9, 9, 5, // 0x00
        9, 9, 1, 9, -1, -1, 13, 5, 17, 5, 9, 9, 3, 9, 9, 17, // 0x10
        13, 9, 5, 9, 5, 9, 13, 9, 9, 9, 9, 0, 0, 1, 3, 9, // 0x20
        9, 9, 17, 17, 5, 17, 9, 5, 13, 5, 3, 3, 9, 5, 5, 3, // 0x30
        1, 1, 1, 1, 17, 9, 13, 13, 1, 9, 0, 9, 5, 3, 0, 7, // 0x40
        9, 9, 5, 1, 1, 0, 0, 0, 3, 17, 0, 0, 0, 7, 6, 5, // 0x50
        1, 3, 5, 5, 0, 0, -1, 46, 37, 1, 1, 1, -1, 13, 1, 0, // 0x60
        1, // 0x70
    ];

    fn every() -> Vec<MoveCommand> {
        let p = Position { x: 4400, y: 5628 };
        vec![
            MoveCommand::Walk(p),
            MoveCommand::Run(p),
            MoveCommand::WalkToUnit { unit_type: 1, unit_id: 0x1234_5678 },
            MoveCommand::RunToUnit { unit_type: 2, unit_id: 9 },
            MoveCommand::Resurrect,
            MoveCommand::RequestReassign { unit_type: 0, unit_id: 41 },
            MoveCommand::UpdatePlayerPos(p),
            MoveCommand::Ping { tick: 0xA1B2_C3D4, delay: 7 },
            MoveCommand::TurnStaminaOn,
            MoveCommand::TurnStaminaOff,
        ]
    }

    #[test]
    fn every_command_has_its_1_14d_client_size_and_round_trips() {
        for c in every() {
            let b = c.encode();
            assert_eq!(b.len() as i32, CLIENT_SIZES_114D[usize::from(b[0])], "{c:?}");
            assert_eq!(client_len(b[0]), Some(b.len()));
            assert_eq!(MoveCommand::decode(&b), Some(c));
            let mut w = Vec::new();
            c.write(&mut w).unwrap();
            assert_eq!(w, b);
        }
        assert_eq!(MoveCommand::Walk(Position { x: 4400, y: 5628 }).encode(), [0x01, 0x30, 0x11, 0xFC, 0x15]);
        assert_eq!(MoveCommand::Run(Position { x: 4427, y: 5628 }).encode(), [0x03, 0x4B, 0x11, 0xFC, 0x15]);
        assert_eq!(MoveCommand::Ping { tick: 1, delay: 2 }.encode(), [0x6D, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(MoveCommand::decode(&[0x01, 0, 0]), None, "short frame");
        assert_eq!(MoveCommand::decode(&[0x41, 0]), None, "long frame");
        assert_eq!((MoveCommand::TurnStaminaOn.encode(), MoveCommand::TurnStaminaOff.encode()), (vec![0x53], vec![0x54]));
    }

    #[test]
    fn targets_beyond_the_server_range_are_pulled_back_on_the_same_line() {
        let from = Position { x: 1000, y: 1000 };
        assert_eq!(clamp_target(from, Position { x: 1050, y: 950 }), Position { x: 1050, y: 950 });
        assert_eq!(clamp_target(from, Position { x: 1100, y: 1000 }), Position { x: 1050, y: 1000 });
        assert_eq!(clamp_target(from, Position { x: 900, y: 1040 }), Position { x: 950, y: 1020 });
        let c = clamp_target(from, Position { x: 1077, y: 1203 });
        assert!(c.x.abs_diff(from.x) <= MAX_COMMAND_DISTANCE && c.y.abs_diff(from.y) <= MAX_COMMAND_DISTANCE, "{c:?}");
        assert_eq!(clamp_target(Position { x: 10, y: 10 }, Position { x: 0, y: 0 }), Position { x: 0, y: 0 });
    }

    #[test]
    fn server_messages_frame_at_their_1_14d_sizes() {
        let units = vec![
            UnitUpdate { unit_type: 0, unit_id: 2, position: Position { x: 4400, y: 5628 } },
            UnitUpdate { unit_type: 1, unit_id: 0x99, position: Position { x: 1, y: 2 } },
        ];
        for m in [
            ServerMotion::UnitUpdates(units.clone()),
            ServerMotion::Corpse { player_message: true, assign: true, owner: 2, corpse: 0x77 },
            ServerMotion::Corpse { player_message: false, assign: false, owner: 2, corpse: 0x77 },
            ServerMotion::Pong { module: 0 },
            ServerMotion::Pong { module: 0x1234_5678 },
            ServerMotion::Terminated,
        ] {
            let b = m.encode();
            for cut in 0..b.len() {
                assert!(matches!(parse(&b[..cut]), Parsed::Incomplete), "{m:?} at {cut}");
            }
            let mut stream = b.clone();
            stream.extend_from_slice(&[0x1d, 7, 0x34]);
            assert_eq!(parse(&stream), Parsed::Frame(m.clone(), b.len()), "{m:?}");
        }
        assert_eq!(ServerMotion::UnitUpdates(units).encode().len(), 4 + 9 * 3);
        assert_eq!(ServerMotion::Pong { module: 0 }.encode().len(), 33);
        assert!(matches!(parse(&[0x16, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Parsed::Invalid(_)));
    }

    #[test]
    fn the_heartbeat_pings_at_once_then_every_five_seconds_and_times_the_pong() {
        let mut h = Heartbeat::default();
        assert_eq!(h.due(100), Some(MoveCommand::Ping { tick: 100, delay: 0 }));
        assert_eq!(h.due(5_099), None);
        assert_eq!(h.unanswered_ms(300), Some(200));
        h.on_pong(140, 0);
        assert_eq!(h.last_round_trip_ms, Some(40));
        assert_eq!(h.unanswered_ms(300), None);
        // the delay is half the running average
        assert_eq!(h.due(5_100), Some(MoveCommand::Ping { tick: 5_100, delay: 20 }));
        h.on_pong(5_180, 0);
        assert_eq!((h.last_round_trip_ms, h.average_ms), (Some(80), 60));
        assert_eq!((h.pings, h.pongs), (2, 2));
        assert!(!h.module_requested);
        // only the first ten round trips count
        for i in 2..12u64 {
            assert!(h.due(i * 10_000).is_some());
            h.on_pong(i * 10_000 + 1_000, 0);
        }
        let settled = h.average_ms;
        assert!((800..=812).contains(&settled), "{settled}: the running average of 40, 80 and eight 1000");
        assert!(h.due(200_000).is_some());
        h.on_pong(205_000, 0);
        assert_eq!((h.last_round_trip_ms, h.average_ms), (Some(5_000), settled), "the eleventh round trip is not averaged");
        // a named module (first byte of word x 0x470e31c1 not 0) is recorded; the checksum stays 0
        h.on_pong(300_000, 1);
        assert!(h.module_requested, "1 x 0x470e31c1 ends in 0xc1");
        assert!(PING_INTERVAL_MS * 9 <= HEARTBEAT_TIMEOUT_MS);
    }

    #[test]
    fn the_world_decoder_keeps_stream_boundaries_around_movement_messages() {
        use crate::d2gs::{decode_world, WorldEvent};
        let units = ServerMotion::UnitUpdates(vec![UnitUpdate { unit_type: 0, unit_id: 2, position: Position { x: 4401, y: 5629 } }]);
        let corpse = ServerMotion::Corpse { player_message: false, assign: true, owner: 2, corpse: 0x77 };
        let mut stream = Vec::new();
        let pong = ServerMotion::Pong { module: 0 };
        for m in [&units, &pong, &corpse, &ServerMotion::Terminated] {
            stream.extend(m.encode());
            stream.extend_from_slice(&[0x1d, 7, 0x34]);
        }
        let mut seen = Vec::new();
        let mut rest = &stream[..];
        while let Some((event, length)) = decode_world(rest).unwrap() {
            seen.push(event);
            rest = &rest[length..];
        }
        assert!(rest.is_empty());
        let attr = WorldEvent::Attribute { id: 7, raw: 0x34 };
        assert_eq!(
            seen,
            vec![
                WorldEvent::Motion(units),
                attr.clone(),
                WorldEvent::Motion(pong),
                attr.clone(),
                WorldEvent::Motion(corpse),
                attr.clone(),
                WorldEvent::Motion(ServerMotion::Terminated),
                attr,
            ]
        );
    }

    #[test]
    fn player_message_codes() {
        assert_eq!(PlayerMessage::of(0x08), PlayerMessage::Death);
        assert_eq!(PlayerMessage::of(0x09), PlayerMessage::Dead);
        assert_eq!(PlayerMessage::of(0x17), PlayerMessage::Run);
        assert_eq!(PlayerMessage::of(0x33), PlayerMessage::Other(0x33));
    }
}
