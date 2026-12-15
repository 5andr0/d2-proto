//! D2GS monster unit packets (1.14d wire format): assignment `0xAC`, removal `0x0A`,
//! mode and path updates `0x67`..`0x6D`, and the queued life message `0xAB`.
//!
//! The layouts below are the packed message layouts and the server's writer order;
//! bitstreams are least significant bit first. The module tests use synthetic packets
//! built from the writer layouts.
//!
//! All multi-byte fields are little-endian. Every decoder checks the full packet
//! length before reading and reports an incomplete buffer as `Ok(None)`.

use std::error::Error;
use std::fmt;

use crate::d2gs::Position;

/// D2 unit type of a monster (players 0, monsters 1, objects 2, missiles 3, items 4,
/// tiles 5).
pub const UNIT_MONSTER: u8 = 1;

pub const OP_REMOVE_UNIT: u8 = 0x0A;
pub const OP_MOVE: u8 = 0x67;
pub const OP_MOVE_TO_TARGET: u8 = 0x68;
pub const OP_ACTION: u8 = 0x69;
pub const OP_TARGET_ACTION: u8 = 0x6A;
pub const OP_ACTION_AT: u8 = 0x6B;
pub const OP_TARGET_ACTION_AT: u8 = 0x6C;
pub const OP_STOP: u8 = 0x6D;
pub const OP_UNIT_LIFE: u8 = 0xAB;
pub const OP_ASSIGN: u8 = 0xAC;

/// Fixed header of `0xAC` before the bitstream (the bitstream starts at offset 0x0D).
pub const ASSIGN_HEADER_LEN: usize = 13;
/// The writer always emits at least the 4-bit mode and the flag bits, so one byte.
pub const ASSIGN_MIN_LEN: usize = ASSIGN_HEADER_LEN + 1;

/// Server unit GUID: identifies one live unit in this game. It is not a
/// table row and is reused only after the unit is removed.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ServerUnitId(pub u32);

/// Monster class: the row number in monstats.txt (`hcIdx`). Resolve
/// the name and model through the installed tables, never through the unit ID.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct MonsterClassId(pub u16);

/// Superunique row number in superuniques.txt (`hcIdx`).
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SuperUniqueId(pub u16);

/// Another unit named by a packet: unit type plus its server unit ID.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct UnitRef {
    pub unit_type: u8,
    pub id: ServerUnitId,
}

/// Monster animation modes, rows of the public monmode.txt table.
pub mod mode {
    pub const DEATH: u8 = 0; // DT
    pub const NEUTRAL: u8 = 1; // NU
    pub const WALK: u8 = 2; // WL
    pub const GET_HIT: u8 = 3; // GH
    pub const ATTACK1: u8 = 4; // A1
    pub const ATTACK2: u8 = 5; // A2
    pub const BLOCK: u8 = 6; // BL
    pub const CAST: u8 = 7; // SC
    pub const SKILL1: u8 = 8; // S1
    pub const SKILL2: u8 = 9; // S2
    pub const SKILL3: u8 = 10; // S3
    pub const SKILL4: u8 = 11; // S4
    pub const DEAD: u8 = 12; // DD
    pub const KNOCKBACK: u8 = 13; // KB
    pub const SEQUENCE: u8 = 14; // SQ
    pub const RUN: u8 = 15; // RN
}

/// Per-mode action codes written into the action byte of `0x67`..`0x6C`. Index = monster
/// mode. Untargeted packets (`0x67`, `0x69`, `0x6B`) carry the first column, targeted
/// packets (`0x68`, `0x6A`, `0x6C`) the second.
const ACTION_UNTARGETED: [u8; 16] = [8, 7, 1, 6, 11, 17, 18, 4, 12, 14, 26, 28, 9, 20, 12, 23];
const ACTION_TARGETED: [u8; 16] = [8, 7, 0, 6, 10, 16, 18, 5, 13, 15, 27, 29, 9, 20, 13, 24];

/// Monster modes whose action code matches. Usually one mode; S1 and SQ share codes.
/// SQ and active skills are normally sent as skill packets instead (outside this
/// module), so S1 is the likely mode when both match.
pub fn modes_for_action(action: u8, targeted: bool) -> impl Iterator<Item = u8> {
    let table = if targeted { &ACTION_TARGETED } else { &ACTION_UNTARGETED };
    table
        .iter()
        .enumerate()
        .filter(move |(_, code)| **code == action)
        .map(|(mode, _)| mode as u8)
}

/// Classic path directions: 64 steps around the circle.
pub const PATH_DIRECTIONS: u8 = 64;

/// Angle (radians) of classic path direction `d` in subtile space, measured from +x toward +y: the centre of the
/// sector of headings that the game gives direction `d`.
///
/// The game's direction computation, used by every path step: a heading at angle `a` from +x toward +y gets the
/// direction whose sector `[45° + 5.625° * d, 45° + 5.625° * (d + 1))` holds it; the exact sector edges follow the
/// 128-entry tangent table (see [`path_direction`]). So sector 0 starts on the +x+y diagonal, 8 on +y, 24 on -x,
/// 40 on -y and 56 on +x.
///
/// Which angle the client draws for `d` is unknown. The sector centre is used, at most half a step (2.8°) from every
/// heading of the sector.
pub fn direction_angle(d: u8) -> f32 {
    use std::f32::consts::TAU;
    let step = TAU / f32::from(PATH_DIRECTIONS);
    (TAU / 8. + (f32::from(d % PATH_DIRECTIONS) + 0.5) * step) % TAU
}

/// Direction column of the tangent-to-direction table (128 entries, indexed by `127 * minor / major` delta).
const TAN_TO_DIRECTION: [u8; 128] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 5, 5, 5, 5, 5, 5, 5, 5,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7,
    7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7,
];

/// The classic path direction (0..64) from subtile `from` toward subtile `to`, as the game computes it.
///
/// Both points at subtile centres in 16.16 fixed point, the minor / major delta as a 0..=127 tangent into the table,
/// then the octant folds and `(angle + 8) & 0x3F`.
///
/// None when:
/// - the points are equal. The computation gives 7 there, but the game keeps the current direction instead, so
///   no heading is derived.
/// - either delta is 259 subtiles or more: `127 * minor delta` overflows 32 bits there, and the major delta is
///   limited the same way for simplicity. Such points never share a view.
pub fn path_direction(from: Position, to: Position) -> Option<u8> {
    if from == to {
        return None;
    }
    let fp = |v: u16| (u32::from(v) << 16) + (1 << 15);
    let (sx, sy, tx, ty) = (fp(from.x), fp(from.y), fp(to.x), fp(to.y));
    let (x_toward_plus, y_toward_plus) = (sx <= tx, sy <= ty);
    let (mut minor, mut major) = (sx.abs_diff(tx), sy.abs_diff(ty));
    if u64::from(minor.max(major)) * 127 > i32::MAX as u64 {
        return None;
    }
    let swapped = minor > major;
    if swapped {
        std::mem::swap(&mut minor, &mut major);
    }
    let tangent = if major == 0 { 0 } else { (127 * minor / major) as usize };
    let mut angle = TAN_TO_DIRECTION[tangent];
    if swapped {
        angle = !angle & 0x0F;
    }
    if !y_toward_plus {
        angle = !angle & 0x1F;
    }
    if x_toward_plus {
        angle = !angle & 0x3F;
    }
    Some((angle + 8) & 0x3F)
}

/// What a targeted or at-point mode packet aims the unit at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Aim {
    /// `0x6B`: a ground point (the writer's path last point for an at-point mode).
    Point(Position),
    /// `0x68` / `0x6A` / `0x6C`: another unit.
    Unit(UnitRef),
}

/// Life byte on a 128 scale: 0..=128, where 128 is full life.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Life128(pub u8);

impl Life128 {
    pub fn fraction(self) -> f32 {
        f32::from(self.0.min(128)) / 128.0
    }
}

/// Get-hit life byte form used by the mode writer and `0x0C`: life minus one when
/// above one, with bit 0x80 set for a lightning-enchanted unique. Only
/// meaningful for a GET_HIT update; see [`MonsterPacket::Action`].
pub fn split_get_hit_life(raw: u8) -> (u8, bool) {
    (raw & 0x7F, raw & 0x80 != 0)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MonsterPacket {
    /// `0xAC` monster assignment (spawn into the client's view).
    Assign(MonsterAssign),
    /// `0x0A` unit removal. The writer never sends it for missiles. A monster when
    /// `unit.unit_type == UNIT_MONSTER`; other unit types keep the same layout.
    Removed { unit: UnitRef },
    /// `0x67` mode update without a target unit. `position` is the path destination
    /// (path last point or path position, depending on the mode).
    ///
    /// The two following bytes depend on the writer: the walk writer stores the path
    /// step count in `steps_or_distance` and the path maximum distance in
    /// `max_distance_or_life`; the knockback writer stores the knockback distance and
    /// the 128-scale life there and sets `hit_class` (the walk and knockback writers fill
    /// the same two bytes with different values).
    Move {
        id: ServerUnitId,
        action: u8,
        position: Position,
        steps_or_distance: u8,
        hit_class: u8,
        path_type: u8,
        velocity_percent: i16,
        max_distance_or_life: u8,
    },
    /// `0x68` mode update with a target unit. `position` is the monster's current
    /// position. Byte meanings as for `Move`.
    MoveToTarget {
        id: ServerUnitId,
        action: u8,
        position: Position,
        target: UnitRef,
        steps_or_distance: u8,
        hit_class: u8,
        path_type: u8,
        velocity_percent: i16,
        max_distance_or_life: u8,
    },
    /// `0x69` mode action at a point without a target unit. `mode_data` is the
    /// direction for DEATH and DEAD, otherwise 0. For GET_HIT the writer computes the
    /// get-hit life byte but leaves it unused; whether it is sent here is unknown.
    Action {
        id: ServerUnitId,
        action: u8,
        position: Position,
        mode_data: u8,
        hit_class: u8,
    },
    /// `0x6A` mode action on a target unit; `direction` is the writer's mode data (named a direction in
    /// the packed layout).
    ///
    /// It is not a heading. The mode writer fills its mode data only for DEATH and DEAD, and those modes never
    /// take the targeted path (mode table column 0 is 0 for DT and DD, so no target is used and they go out as
    /// `0x69`). Every `0x6A` the writer sends therefore carries 0 here. See [`MonsterPacket::direction`].
    TargetAction {
        id: ServerUnitId,
        action: u8,
        target: UnitRef,
        direction: u8,
    },
    /// `0x6B` mode action toward a point, with the monster's current position.
    ActionAt {
        id: ServerUnitId,
        action: u8,
        target: Position,
        mode_data: u8,
        hit_class: u8,
        position: Position,
    },
    /// `0x6C` mode action on a target unit, with the monster's current position.
    TargetActionAt {
        id: ServerUnitId,
        action: u8,
        target: UnitRef,
        mode_data: u8,
        position: Position,
    },
    /// `0x6D` monster returned to NEUTRAL at its current position.
    Stop {
        id: ServerUnitId,
        position: Position,
        life: Life128,
    },
    /// `0xAB` queued unit life message (its life byte).
    UnitLife { unit: UnitRef, life: u8 },
}

impl MonsterPacket {
    /// The server unit this packet updates.
    pub fn unit_id(&self) -> ServerUnitId {
        match self {
            Self::Assign(assign) => assign.id,
            Self::Removed { unit } | Self::UnitLife { unit, .. } => unit.id,
            Self::Move { id, .. }
            | Self::MoveToTarget { id, .. }
            | Self::Action { id, .. }
            | Self::TargetAction { id, .. }
            | Self::ActionAt { id, .. }
            | Self::TargetActionAt { id, .. }
            | Self::Stop { id, .. } => *id,
        }
    }

    /// False only for `0x0A` / `0xAB` naming a non-monster unit.
    pub fn is_monster(&self) -> bool {
        match self {
            Self::Removed { unit } | Self::UnitLife { unit, .. } => unit.unit_type == UNIT_MONSTER,
            _ => true,
        }
    }

    /// The unit's classic path direction (0..64; see [`direction_angle`]), when the packet carries one.
    ///
    /// Only DEATH and DEAD put a direction on the wire: the unit's path direction, sent in the `0x69` mode-data
    /// byte (action 8 = DT, 9 = DD). None for every other packet:
    /// - `0xAC` has no direction field (the assignment writer: mode, components, unique section, owner, stats);
    /// - `0x6A`'s byte is mode data, 0 for every mode that is sent targeted ([`MonsterPacket::TargetAction`]);
    /// - `0x6B` / `0x6C` mode data is 0 for every mode those packets carry;
    /// - walks (`0x67` / `0x68`) carry a destination or a target, not a direction.
    ///
    /// A value of 64 or more is not a normalised path direction and gives None.
    pub fn direction(&self) -> Option<u8> {
        match *self {
            Self::Action { action, mode_data, .. }
                if (action == ACTION_UNTARGETED[usize::from(mode::DEATH)] || action == ACTION_UNTARGETED[usize::from(mode::DEAD)])
                    && mode_data < PATH_DIRECTIONS =>
            {
                Some(mode_data)
            }
            _ => None,
        }
    }

    /// The point or unit this mode packet aims the unit at; None for every packet without a target.
    ///
    /// On a mode change every mode except GET_HIT sets the unit's path target, a target unit or a point. The mode
    /// writer sends that target in `0x68` / `0x6A` / `0x6C` (unit) and `0x6B` (point). The game turns a path toward
    /// a point with the same table as [`path_direction`]. Whether the client turns the unit toward this target on
    /// receipt is unknown.
    ///
    /// None for `0x67` (a destination, see `Move`), `0x69` (no target; DEATH / DEAD carry [`Self::direction`]),
    /// `0x6D`, `0xAC`, `0x0A` and `0xAB`.
    pub fn aim(&self) -> Option<Aim> {
        match *self {
            Self::ActionAt { target, .. } => Some(Aim::Point(target)),
            Self::MoveToTarget { target, .. } | Self::TargetAction { target, .. } | Self::TargetActionAt { target, .. } => {
                Some(Aim::Unit(target))
            }
            _ => None,
        }
    }

    /// Candidate monster modes for the action byte (empty for packets without one).
    pub fn modes(&self) -> Vec<u8> {
        match self {
            Self::Move { action, .. } | Self::Action { action, .. } | Self::ActionAt { action, .. } => {
                modes_for_action(*action, false).collect()
            }
            Self::MoveToTarget { action, .. }
            | Self::TargetAction { action, .. }
            | Self::TargetActionAt { action, .. } => modes_for_action(*action, true).collect(),
            Self::Stop { .. } => vec![mode::NEUTRAL],
            _ => Vec::new(),
        }
    }
}

/// `0xAC` fixed fields plus the raw bitstream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonsterAssign {
    pub id: ServerUnitId,
    pub class: MonsterClassId,
    pub position: Position,
    pub life: Life128,
    /// Bitstream bytes (packet length - 13). Decode with [`decode_assign_bits`].
    pub bits: Vec<u8>,
}

impl MonsterAssign {
    /// The initial monster mode: always readable, no tables needed.
    pub fn mode(&self) -> u8 {
        self.bits.first().map_or(mode::NEUTRAL, |byte| byte & 0x0F)
    }

    #[cfg(any(feature = "client", feature = "server"))]
    pub fn decode_bits(&self, tables: Option<&dyn AssignTables>) -> AssignBits {
        decode_assign_bits(self.class, &self.bits, tables)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MonsterError {
    /// The first byte is not one of the opcodes handled here.
    NotMonsterOpcode(u8),
    /// `0xAC` declares a length below the fixed header plus one bitstream byte.
    AssignLength(u8),
}

impl fmt::Display for MonsterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotMonsterOpcode(op) => write!(f, "D2GS opcode 0x{op:02x} is not a monster packet"),
            Self::AssignLength(len) => write!(
                f,
                "D2GS monster assignment 0xac declares length {len}, below {ASSIGN_MIN_LEN}"
            ),
        }
    }
}

impl Error for MonsterError {}

/// Opcodes this module decodes. Root's world decoder routes them here.
pub fn is_monster_opcode(opcode: u8) -> bool {
    matches!(
        opcode,
        OP_REMOVE_UNIT
            | OP_MOVE
            | OP_MOVE_TO_TARGET
            | OP_ACTION
            | OP_TARGET_ACTION
            | OP_ACTION_AT
            | OP_TARGET_ACTION_AT
            | OP_STOP
            | OP_UNIT_LIFE
            | OP_ASSIGN
    )
}

/// Fixed packet size including the opcode, or `None` for the variable `0xAC`.
pub fn fixed_len(opcode: u8) -> Option<usize> {
    Some(match opcode {
        OP_REMOVE_UNIT => 6,
        OP_MOVE => 16,
        OP_MOVE_TO_TARGET => 21,
        OP_ACTION => 12,
        OP_TARGET_ACTION => 12,
        OP_ACTION_AT => 16,
        OP_TARGET_ACTION_AT => 16,
        OP_STOP => 10,
        OP_UNIT_LIFE => 7,
        _ => return None,
    })
}

/// Total length of the packet at the start of `data`; `Ok(None)` when more bytes are
/// needed to know it.
pub fn packet_len(data: &[u8]) -> Result<Option<usize>, MonsterError> {
    let Some(&opcode) = data.first() else {
        return Ok(None);
    };
    if !is_monster_opcode(opcode) {
        return Err(MonsterError::NotMonsterOpcode(opcode));
    }
    if let Some(len) = fixed_len(opcode) {
        return Ok(Some(len));
    }
    let Some(&declared) = data.get(ASSIGN_HEADER_LEN - 1) else {
        return Ok(None);
    };
    if usize::from(declared) < ASSIGN_MIN_LEN {
        return Err(MonsterError::AssignLength(declared));
    }
    Ok(Some(usize::from(declared)))
}

/// Decodes the monster packet at the start of `data`. Returns the packet and the
/// number of bytes consumed, `Ok(None)` when the buffer holds less than one full
/// packet, or an error for a foreign opcode or an invalid `0xAC` length.
#[cfg(feature = "client")]
pub fn decode(data: &[u8]) -> Result<Option<(MonsterPacket, usize)>, MonsterError> {
    let Some(len) = packet_len(data)? else {
        return Ok(None);
    };
    let Some(p) = data.get(..len) else {
        return Ok(None);
    };
    let u16_at = |at: usize| u16::from_le_bytes([p[at], p[at + 1]]);
    let i16_at = |at: usize| i16::from_le_bytes([p[at], p[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]);
    let pos_at = |at: usize| Position {
        x: u16_at(at),
        y: u16_at(at + 2),
    };
    let unit_at = |at: usize| UnitRef {
        unit_type: p[at],
        id: ServerUnitId(u32_at(at + 1)),
    };
    let id = ServerUnitId(u32_at(1));

    let packet = match p[0] {
        OP_ASSIGN => MonsterPacket::Assign(MonsterAssign {
            id,
            class: MonsterClassId(u16_at(5)),
            position: pos_at(7),
            life: Life128(p[11]),
            bits: p[ASSIGN_HEADER_LEN..].to_vec(),
        }),
        OP_REMOVE_UNIT => MonsterPacket::Removed { unit: unit_at(1) },
        OP_UNIT_LIFE => MonsterPacket::UnitLife {
            unit: unit_at(1),
            life: p[6],
        },
        // nX / nY are int16 in the layout; map coordinates are positive, so the bits
        // are kept as u16.
        OP_MOVE => MonsterPacket::Move {
            id,
            action: p[5],
            position: pos_at(6),
            steps_or_distance: p[10],
            hit_class: p[11],
            path_type: p[12],
            velocity_percent: i16_at(13),
            max_distance_or_life: p[15],
        },
        OP_MOVE_TO_TARGET => MonsterPacket::MoveToTarget {
            id,
            action: p[5],
            position: pos_at(6),
            target: unit_at(10),
            steps_or_distance: p[15],
            hit_class: p[16],
            path_type: p[17],
            velocity_percent: i16_at(18),
            max_distance_or_life: p[20],
        },
        OP_ACTION => MonsterPacket::Action {
            id,
            action: p[5],
            position: pos_at(6),
            mode_data: p[10],
            hit_class: p[11],
        },
        OP_TARGET_ACTION => MonsterPacket::TargetAction {
            id,
            action: p[5],
            target: unit_at(6),
            direction: p[11],
        },
        OP_ACTION_AT => MonsterPacket::ActionAt {
            id,
            action: p[5],
            target: pos_at(6),
            mode_data: p[10],
            hit_class: p[11],
            position: pos_at(12),
        },
        OP_TARGET_ACTION_AT => MonsterPacket::TargetActionAt {
            id,
            action: p[5],
            target: unit_at(6),
            mode_data: p[11],
            position: pos_at(12),
        },
        OP_STOP => MonsterPacket::Stop {
            id,
            position: pos_at(5),
            life: Life128(p[9]),
        },
        other => return Err(MonsterError::NotMonsterOpcode(other)),
    };
    Ok(Some((packet, len)))
}

/// Table lookups the `0xAC` bitstream needs past its first flags. The bit widths are
/// not on the wire, so a field cannot be skipped without them.
pub trait AssignTables {
    /// The monstats2 component info of this class for `component` (components
    /// 0..16). `None` when unknown.
    fn comp_info(&self, class: MonsterClassId, component: usize) -> Option<u32>;
    /// ItemStatCost.txt `(SendParamBits, SendBits)` for a stat ID. `None` when
    /// unknown.
    fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)>;
}

/// Bits for one component: `floor(log2(compInfo - 1)) + 1` when compInfo >= 3, else 1.
pub fn component_bits(comp_info: u32) -> u32 {
    if comp_info >= 3 {
        (comp_info - 1).ilog2() + 1
    } else {
        1
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UniqueInfo {
    pub champion: bool,
    pub unique: bool,
    pub superunique: bool,
    pub minion: bool,
    pub ghostly: bool,
    /// superuniques.txt row; present when `superunique` is set.
    pub superunique_id: Option<SuperUniqueId>,
    /// Unique modifier IDs (monumod.txt rows), at most 9, zero-terminated on the wire.
    pub umods: Vec<u8>,
    /// Seed of the generated unique name.
    pub name_seed: u16,
    /// Owning player when this monster is that player's hireling.
    pub hireling_owner: Option<ServerUnitId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SentStat {
    pub stat: u16,
    pub param: u32,
    pub value: u32,
}

/// Where bitstream decoding stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssignStop {
    /// Every field was read.
    Complete,
    /// The component widths need [`AssignTables::comp_info`] for this component.
    NeedCompInfo { component: usize },
    /// The stat widths need [`AssignTables::stat_send_bits`] for this stat.
    NeedStatBits { stat: u16 },
    /// The bitstream ended inside a field.
    Truncated,
    /// More stats than the writer's 16-entry buffer without the 511 terminator.
    Malformed,
}

/// Decoded `0xAC` bitstream (in the server's monster assignment writer order). Fields after the stop
/// point stay at their defaults.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AssignBits {
    /// SKILL1, SKILL2, DEAD or DEATH as sent; every other mode is sent as NEUTRAL.
    pub mode: u8,
    /// Component variant indices (monstats2 HD..S8 order), when sent.
    pub components: Option<[u8; 16]>,
    pub unique: Option<UniqueInfo>,
    /// Stored player owner. The writer masks the GUID with 0x8FFFFFFF and writes 31
    /// bits, so only bits 0..28 survive.
    pub stored_owner: Option<u32>,
    /// Stats flagged SEND_OTHER with non-zero SendBits. Empty exactly when the stats flag was 0: the
    /// writer sets it only before the first sent stat.
    pub stats: Vec<SentStat>,
    /// Bits after the last field when decoding completed. The writer closes a monster without sent stats
    /// with one 0 bit, or two when the unit has a stat list, then pads to the byte, so the
    /// count is not derivable from the fields; [`encode_assign_bits`] repeats it.
    pub padding_bits: u32,
    pub stop: AssignStop,
}

/// Bit reader: values are stored least significant bit first, starting at
/// bit 0 of each byte.
#[cfg(any(feature = "client", feature = "server"))]
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

#[cfg(any(feature = "client", feature = "server"))]
impl BitReader<'_> {
    fn read(&mut self, bits: u32) -> Option<u32> {
        debug_assert!(bits <= 32);
        let end = self.pos.checked_add(bits as usize)?;
        if end > self.data.len() * 8 {
            return None;
        }
        let mut value = 0u32;
        for k in 0..bits as usize {
            let at = self.pos + k;
            if self.data[at / 8] >> (at % 8) & 1 != 0 {
                value |= 1 << k;
            }
        }
        self.pos = end;
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        self.read(1).map(|bit| bit != 0)
    }
}

/// Decodes as much of the `0xAC` bitstream as the tables allow. Without tables, the
/// mode is always read; a monster without components, unique data, stored owner and
/// stats decodes completely.
#[cfg(any(feature = "client", feature = "server"))]
pub fn decode_assign_bits(
    class: MonsterClassId,
    bits: &[u8],
    tables: Option<&dyn AssignTables>,
) -> AssignBits {
    let mut out = AssignBits {
        mode: mode::NEUTRAL,
        components: None,
        unique: None,
        stored_owner: None,
        stats: Vec::new(),
        padding_bits: 0,
        stop: AssignStop::Truncated,
    };
    out.stop = match read_assign_bits(class, bits, tables, &mut out) {
        Ok(read) => {
            out.padding_bits = (bits.len() * 8 - read) as u32;
            AssignStop::Complete
        }
        Err(stop) => stop,
    };
    out
}

/// Bit writer: value bits from bit 0 upward, the inverse of the reader.
#[cfg(any(feature = "client", feature = "server"))]
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    pos: usize,
}

#[cfg(any(feature = "client", feature = "server"))]
impl BitWriter {
    fn write(&mut self, value: u32, bits: u32) -> &mut Self {
        for k in 0..bits as usize {
            let at = self.pos + k;
            if at / 8 >= self.bytes.len() {
                self.bytes.push(0);
            }
            if value >> k & 1 != 0 {
                self.bytes[at / 8] |= 1 << (at % 8);
            }
        }
        self.pos += bits as usize;
        self
    }

    fn flag(&mut self, set: bool) -> &mut Self {
        self.write(u32::from(set), 1)
    }
}

/// Writes a completely decoded `0xAC` bitstream back in the server's writer order, with
/// [`AssignBits::padding_bits`] zero bits after the last field. A stream decoded with the
/// same tables and zero padding re-encodes to the same bytes. Fails with the decoder's stop
/// when `bits` is not complete, or with the width the tables lack.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_assign_bits(
    class: MonsterClassId,
    bits: &AssignBits,
    tables: Option<&dyn AssignTables>,
) -> Result<Vec<u8>, AssignStop> {
    if bits.stop != AssignStop::Complete {
        return Err(bits.stop);
    }
    let mut w = BitWriter::default();
    w.write(u32::from(bits.mode), 4);
    w.flag(bits.components.is_some());
    if let Some(components) = &bits.components {
        for (component, &choice) in components.iter().enumerate() {
            let info = tables
                .and_then(|t| t.comp_info(class, component))
                .ok_or(AssignStop::NeedCompInfo { component })?;
            w.write(u32::from(choice), component_bits(info));
        }
    }
    w.flag(bits.unique.is_some());
    if let Some(unique) = &bits.unique {
        if unique.umods.len() > 9 || unique.umods.contains(&0) {
            return Err(AssignStop::Malformed);
        }
        for flag in [unique.champion, unique.unique, unique.superunique, unique.minion, unique.ghostly] {
            w.flag(flag);
        }
        if unique.superunique {
            w.write(u32::from(unique.superunique_id.map_or(0, |id| id.0)), 16);
        }
        for &umod in &unique.umods {
            w.write(u32::from(umod), 8);
        }
        w.write(0, 8).write(u32::from(unique.name_seed), 16);
        w.flag(unique.hireling_owner.is_some());
        if let Some(owner) = unique.hireling_owner {
            w.write(owner.0, 32);
        }
    }
    w.flag(bits.stored_owner.is_some());
    if let Some(owner) = bits.stored_owner {
        w.write(owner, 31);
    }
    if !bits.stats.is_empty() {
        if bits.stats.len() > 16 {
            return Err(AssignStop::Malformed);
        }
        w.flag(true);
        for stat in &bits.stats {
            let (param_bits, value_bits) = tables
                .and_then(|t| t.stat_send_bits(stat.stat))
                .ok_or(AssignStop::NeedStatBits { stat: stat.stat })?;
            w.write(u32::from(stat.stat), 9);
            if param_bits > 0 {
                w.write(stat.param, u32::from(param_bits).min(32));
            }
            w.write(stat.value, u32::from(value_bits).min(32));
        }
        w.write(511, 9);
    }
    w.write(0, bits.padding_bits);
    Ok(w.bytes)
}

#[cfg(any(feature = "client", feature = "server"))]
fn read_assign_bits(
    class: MonsterClassId,
    bits: &[u8],
    tables: Option<&dyn AssignTables>,
    out: &mut AssignBits,
) -> Result<usize, AssignStop> {
    let mut r = BitReader { data: bits, pos: 0 };
    let truncated = AssignStop::Truncated;
    out.mode = r.read(4).ok_or(truncated)? as u8;

    if r.flag().ok_or(truncated)? {
        let mut components = [0u8; 16];
        for (component, slot) in components.iter_mut().enumerate() {
            let info = tables
                .and_then(|t| t.comp_info(class, component))
                .ok_or(AssignStop::NeedCompInfo { component })?;
            *slot = r.read(component_bits(info)).ok_or(truncated)? as u8;
        }
        out.components = Some(components);
    }

    if r.flag().ok_or(truncated)? {
        let mut unique = UniqueInfo {
            champion: r.flag().ok_or(truncated)?,
            unique: r.flag().ok_or(truncated)?,
            superunique: r.flag().ok_or(truncated)?,
            minion: r.flag().ok_or(truncated)?,
            ghostly: r.flag().ok_or(truncated)?,
            ..UniqueInfo::default()
        };
        if unique.superunique {
            unique.superunique_id = Some(SuperUniqueId(r.read(16).ok_or(truncated)? as u16));
        }
        // Up to 9 modifiers, then an 8-bit zero.
        loop {
            let umod = r.read(8).ok_or(truncated)? as u8;
            if umod == 0 {
                break;
            }
            if unique.umods.len() == 9 {
                return Err(AssignStop::Malformed);
            }
            unique.umods.push(umod);
        }
        unique.name_seed = r.read(16).ok_or(truncated)? as u16;
        if r.flag().ok_or(truncated)? {
            unique.hireling_owner = Some(ServerUnitId(r.read(32).ok_or(truncated)?));
        }
        out.unique = Some(unique);
    }

    if r.flag().ok_or(truncated)? {
        out.stored_owner = Some(r.read(31).ok_or(truncated)?);
    }

    // Stats: a 1 bit, then (stat:9, param, value) entries closed by 511. A 0 bit means
    // no stat was sent; the trailing zero bits that follow carry no data.
    if r.flag().ok_or(truncated)? {
        for _ in 0..=16 {
            let stat = r.read(9).ok_or(truncated)? as u16;
            if stat == 511 {
                return Ok(r.pos);
            }
            let (param_bits, value_bits) = tables
                .and_then(|t| t.stat_send_bits(stat))
                .ok_or(AssignStop::NeedStatBits { stat })?;
            let param = if param_bits > 0 {
                r.read(u32::from(param_bits).min(32)).ok_or(truncated)?
            } else {
                0
            };
            let value = r.read(u32::from(value_bits).min(32)).ok_or(truncated)?;
            out.stats.push(SentStat { stat, param, value });
        }
        return Err(AssignStop::Malformed);
    }
    Ok(r.pos)
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Synthetic fixtures built from the packed layouts and the `0xAC` writer order.
    //! Class and unit numbers are arbitrary test values.

    use super::*;

    fn assign_packet(id: u32, class: u16, x: u16, y: u16, life: u8, bits: &[u8]) -> Vec<u8> {
        let mut p = vec![OP_ASSIGN];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&class.to_le_bytes());
        p.extend_from_slice(&x.to_le_bytes());
        p.extend_from_slice(&y.to_le_bytes());
        p.push(life);
        p.push((ASSIGN_HEADER_LEN + bits.len()) as u8);
        p.extend_from_slice(bits);
        p
    }

    struct Tables;

    impl AssignTables for Tables {
        fn comp_info(&self, _: MonsterClassId, component: usize) -> Option<u32> {
            // Component 1 (TR) has 5 entries -> 3 bits; the rest 1 bit.
            Some(if component == 1 { 5 } else { 2 })
        }
        fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
            (stat == 172).then_some((0, 8))
        }
    }

    #[test]
    fn plain_assignment_separates_unit_id_and_class() {
        // mode NEUTRAL (4 bits), no components, no unique data, no owner, final 0.
        let packet = [
            0xAC, 0x44, 0x33, 0x22, 0x11, 0x13, 0x00, 0x88, 0x13, 0xEC, 0x13, 0x80, 0x0E, 0x01,
        ];
        assert_eq!(packet_len(&packet), Ok(Some(14)));
        let (decoded, len) = decode(&packet).unwrap().unwrap();
        assert_eq!(len, 14);
        let MonsterPacket::Assign(assign) = decoded else {
            panic!("not an assignment");
        };
        assert_eq!(assign.id, ServerUnitId(0x1122_3344));
        assert_eq!(assign.class, MonsterClassId(19));
        assert_eq!(assign.position, Position { x: 5000, y: 5100 });
        assert_eq!(assign.life, Life128(128));
        assert_eq!(assign.mode(), mode::NEUTRAL);
        let bits = assign.decode_bits(None);
        assert_eq!(bits.stop, AssignStop::Complete);
        assert_eq!(bits.mode, mode::NEUTRAL);
        assert_eq!(bits.components, None);
        assert_eq!(bits.unique, None);
    }

    #[test]
    fn dead_assignment_keeps_mode() {
        let packet = assign_packet(7, 3, 100, 200, 0, &[mode::DEAD]);
        let (MonsterPacket::Assign(assign), _) = decode(&packet).unwrap().unwrap() else {
            panic!("not an assignment");
        };
        assert_eq!(assign.mode(), mode::DEAD);
        assert_eq!(assign.decode_bits(None).stop, AssignStop::Complete);
    }

    #[test]
    fn superunique_assignment_with_components_and_stats() {
        let mut w = BitWriter::default();
        w.write(u32::from(mode::NEUTRAL), 4).write(1, 1);
        for component in 0..16 {
            let (value, bits) = if component == 1 { (4, 3) } else { (1, 1) };
            w.write(value, bits);
        }
        w.write(1, 1) // unique data
            .write(0, 1) // champion
            .write(0, 1) // unique
            .write(1, 1) // superunique
            .write(1, 1) // minion
            .write(0, 1) // ghostly
            .write(39, 16) // superuniques.txt row
            .write(5, 8)
            .write(17, 8)
            .write(0, 8) // umods end
            .write(0x1234, 16) // name seed
            .write(1, 1)
            .write(0xDEAD_BEEF, 32) // hireling owner
            .write(1, 1)
            .write(0x0123_4567, 31) // stored owner
            .write(1, 1) // stats
            .write(172, 9)
            .write(7, 8)
            .write(511, 9);
        let packet = assign_packet(9, 20, 1, 2, 64, &w.bytes);
        let (MonsterPacket::Assign(assign), _) = decode(&packet).unwrap().unwrap() else {
            panic!("not an assignment");
        };

        let bits = assign.decode_bits(Some(&Tables));
        assert_eq!(bits.stop, AssignStop::Complete);
        let components = bits.components.unwrap();
        assert_eq!(components[1], 4);
        assert!(components.iter().enumerate().all(|(i, c)| i == 1 || *c == 1));
        let unique = bits.unique.unwrap();
        assert!(unique.superunique && unique.minion && !unique.champion);
        assert_eq!(unique.superunique_id, Some(SuperUniqueId(39)));
        assert_eq!(unique.umods, [5, 17]);
        assert_eq!(unique.name_seed, 0x1234);
        assert_eq!(unique.hireling_owner, Some(ServerUnitId(0xDEAD_BEEF)));
        assert_eq!(bits.stored_owner, Some(0x0123_4567));
        assert_eq!(bits.stats, [SentStat { stat: 172, param: 0, value: 7 }]);

        // Without tables the decoder stops before the component widths.
        let partial = assign.decode_bits(None);
        assert_eq!(partial.stop, AssignStop::NeedCompInfo { component: 0 });
        assert_eq!(partial.mode, mode::NEUTRAL);
    }

    #[test]
    fn unknown_stat_width_stops_decoding() {
        let mut w = BitWriter::default();
        w.write(1, 4).write(0, 1).write(0, 1).write(0, 1).write(1, 1).write(33, 9);
        let bits = decode_assign_bits(MonsterClassId(1), &w.bytes, Some(&Tables));
        assert_eq!(bits.stop, AssignStop::NeedStatBits { stat: 33 });
    }

    #[test]
    fn truncated_bitstream_is_reported() {
        let mut w = BitWriter::default();
        w.write(1, 4).write(0, 1).write(1, 1).write(0, 2); // unique flags cut short
        let bits = decode_assign_bits(MonsterClassId(1), &w.bytes, None);
        assert_eq!(bits.stop, AssignStop::Truncated);
    }

    #[test]
    fn assignment_length_bounds() {
        let mut packet = assign_packet(1, 1, 1, 1, 128, &[1]);
        packet[12] = 13;
        assert_eq!(decode(&packet), Err(MonsterError::AssignLength(13)));
        let packet = assign_packet(1, 1, 1, 1, 128, &[1, 0, 0]);
        assert_eq!(decode(&packet[..15]), Ok(None));
        assert_eq!(decode(&packet[..12]), Ok(None));
        let (_, len) = decode(&packet).unwrap().unwrap();
        assert_eq!(len, 16);
        // A trailing next packet is not consumed.
        let mut stream = packet.clone();
        stream.push(OP_STOP);
        assert_eq!(decode(&stream).unwrap().unwrap().1, 16);
    }

    fn fixed_packets() -> Vec<Vec<u8>> {
        vec![
            vec![0x0A, 0x01, 0x78, 0x56, 0x34, 0x12],
            vec![
                0x67, 0x05, 0, 0, 0, 1, 0x10, 0x27, 0x20, 0x4E, 3, 0, 2, 0xCE, 0xFF, 9,
            ],
            vec![
                0x68, 0x05, 0, 0, 0, 10, 0x10, 0x27, 0x20, 0x4E, 0x00, 0x02, 0, 0, 0, 4, 0, 1, 0,
                0, 15,
            ],
            vec![0x69, 0x05, 0, 0, 0, 6, 0x10, 0x27, 0x20, 0x4E, 0xC0, 2],
            vec![0x6A, 0x05, 0, 0, 0, 5, 0x00, 0x02, 0, 0, 0, 24],
            vec![0x6B, 0x05, 0, 0, 0, 11, 0x11, 0x27, 0x21, 0x4E, 0, 0, 0x10, 0x27, 0x20, 0x4E],
            vec![0x6C, 0x05, 0, 0, 0, 10, 0x00, 0x02, 0, 0, 0, 0, 0x10, 0x27, 0x20, 0x4E],
            vec![0x6D, 0x05, 0, 0, 0, 0x10, 0x27, 0x20, 0x4E, 96],
            vec![0xAB, 0x01, 0x05, 0, 0, 0, 77],
        ]
    }

    #[test]
    fn fixed_packet_lengths_match_layouts_and_world_schema() {
        for packet in fixed_packets() {
            assert_eq!(fixed_len(packet[0]), Some(packet.len()), "0x{:02x}", packet[0]);
            for cut in 0..packet.len() {
                assert_eq!(decode(&packet[..cut]), Ok(None), "0x{:02x} cut {cut}", packet[0]);
            }
            assert_eq!(decode(&packet).unwrap().unwrap().1, packet.len());
        }
        // spec/d2gs/server_world.toml opaque bodies: remove_unit 5, npc_move 15, npc_mode 9.
        assert_eq!(fixed_len(0x0A), Some(1 + 5));
        assert_eq!(fixed_len(0x67), Some(1 + 15));
        assert_eq!(fixed_len(0x6D), Some(1 + 9));
    }

    #[test]
    fn fixed_packet_fields() {
        let decoded: Vec<_> = fixed_packets()
            .iter()
            .map(|p| decode(p).unwrap().unwrap().0)
            .collect();
        let at = Position { x: 10000, y: 20000 };
        let player = UnitRef {
            unit_type: 0,
            id: ServerUnitId(2),
        };
        let id = ServerUnitId(5);
        assert_eq!(
            decoded[0],
            MonsterPacket::Removed {
                unit: UnitRef {
                    unit_type: UNIT_MONSTER,
                    id: ServerUnitId(0x1234_5678)
                }
            }
        );
        assert_eq!(
            decoded[1],
            MonsterPacket::Move {
                id,
                action: 1,
                position: at,
                steps_or_distance: 3,
                hit_class: 0,
                path_type: 2,
                velocity_percent: -50,
                max_distance_or_life: 9,
            }
        );
        assert_eq!(decoded[1].modes(), [mode::WALK]);
        assert_eq!(
            decoded[2],
            MonsterPacket::MoveToTarget {
                id,
                action: 10,
                position: at,
                target: player,
                steps_or_distance: 4,
                hit_class: 0,
                path_type: 1,
                velocity_percent: 0,
                max_distance_or_life: 15,
            }
        );
        assert_eq!(decoded[2].modes(), [mode::ATTACK1]);
        assert_eq!(
            decoded[3],
            MonsterPacket::Action {
                id,
                action: 6,
                position: at,
                mode_data: 0xC0,
                hit_class: 2,
            }
        );
        assert_eq!(decoded[3].modes(), [mode::GET_HIT]);
        assert_eq!(split_get_hit_life(0xC0), (0x40, true));
        assert_eq!(
            decoded[4],
            MonsterPacket::TargetAction {
                id,
                action: 5,
                target: player,
                direction: 24,
            }
        );
        assert_eq!(decoded[4].modes(), [mode::CAST]);
        assert_eq!(
            decoded[5],
            MonsterPacket::ActionAt {
                id,
                action: 11,
                target: Position { x: 10001, y: 20001 },
                mode_data: 0,
                hit_class: 0,
                position: at,
            }
        );
        assert_eq!(decoded[5].modes(), [mode::ATTACK1]);
        assert_eq!(
            decoded[6],
            MonsterPacket::TargetActionAt {
                id,
                action: 10,
                target: player,
                mode_data: 0,
                position: at,
            }
        );
        assert_eq!(
            decoded[7],
            MonsterPacket::Stop {
                id,
                position: at,
                life: Life128(96),
            }
        );
        assert_eq!(decoded[7].modes(), [mode::NEUTRAL]);
        assert_eq!(
            decoded[8],
            MonsterPacket::UnitLife {
                unit: UnitRef {
                    unit_type: UNIT_MONSTER,
                    id
                },
                life: 77,
            }
        );
        assert!(decoded.iter().all(MonsterPacket::is_monster));
        assert!(decoded[1..].iter().all(|p| p.unit_id() == id));
    }

    #[test]
    fn non_monster_removal_and_foreign_opcodes() {
        let (packet, _) = decode(&[0x0A, 0x02, 1, 0, 0, 0]).unwrap().unwrap();
        assert!(!packet.is_monster());
        assert_eq!(decode(&[0x59, 0, 0]), Err(MonsterError::NotMonsterOpcode(0x59)));
        assert_eq!(decode(&[]), Ok(None));
    }

    #[test]
    fn action_codes_map_to_modes() {
        assert_eq!(modes_for_action(20, false).collect::<Vec<_>>(), [mode::KNOCKBACK]);
        assert_eq!(modes_for_action(8, true).collect::<Vec<_>>(), [mode::DEATH]);
        assert_eq!(
            modes_for_action(12, false).collect::<Vec<_>>(),
            [mode::SKILL1, mode::SEQUENCE]
        );
        assert_eq!(modes_for_action(23, false).collect::<Vec<_>>(), [mode::RUN]);
        assert_eq!(modes_for_action(2, false).count(), 0);
        assert_eq!(component_bits(0), 1);
        assert_eq!(component_bits(2), 1);
        assert_eq!(component_bits(3), 2);
        assert_eq!(component_bits(5), 3);
        assert_eq!(component_bits(9), 4);
    }

    /// Packets built from the writer layouts: only DEATH / DEAD `0x69` carry a direction.
    #[test]
    fn only_death_and_dead_actions_carry_a_direction() {
        let action = |action: u8, mode_data: u8| {
            let p = [0x69, 0x05, 0, 0, 0, action, 0x10, 0x27, 0x20, 0x4E, mode_data, 2];
            decode(&p).unwrap().unwrap().0
        };
        assert_eq!(action(8, 40).direction(), Some(40), "DEATH: path direction");
        assert_eq!(action(9, 63).direction(), Some(63), "DEAD: path direction");
        assert_eq!(action(9, 64).direction(), None, "not a normalised direction");
        assert_eq!(action(6, 40).direction(), None, "GET_HIT: mode data is not a direction");
        let target = decode(&[0x6A, 0x05, 0, 0, 0, 5, 0x00, 0x02, 0, 0, 0, 24]).unwrap().unwrap().0;
        assert_eq!(target.direction(), None, "0x6A mode data is not a heading");
        let assign = decode(&[0xAC, 0x44, 0x33, 0x22, 0x11, 0x13, 0x00, 0x88, 0x13, 0xEC, 0x13, 0x80, 0x0E, 0x01]).unwrap().unwrap().0;
        assert_eq!(assign.direction(), None, "0xAC has no direction field");
        // Sector centres: sector 0 starts on the +x+y diagonal, 8 on +y, 56 on +x.
        let deg = |d: u8| direction_angle(d).to_degrees();
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(deg(0), 47.8125) && near(deg(8), 92.8125) && near(deg(56), 2.8125) && near(deg(63), 42.1875));
    }

    /// The direction computation against hand-folded cases, and its agreement with
    /// [`direction_angle`] for all 64 directions.
    #[test]
    fn path_direction_follows_the_tangent_table() {
        let p = |x: u16, y: u16| Position { x, y };
        let from = p(1000, 1000);
        // Axes and diagonals, folded by hand through the direction computation.
        for ((dx, dy), d) in [((1, 1), 0), ((0, 1), 7), ((-1, 1), 15), ((-1, 0), 23), ((-1, -1), 32), ((0, -1), 40), ((1, -1), 47), ((1, 0), 56)] {
            let to = p((1000 + 5 * dx) as u16, (1000 + 5 * dy) as u16);
            assert_eq!(path_direction(from, to), Some(d), "delta ({dx}, {dy})");
        }
        assert_eq!(path_direction(from, from), None, "same point: callers keep the current direction");
        assert_eq!(path_direction(from, p(1259, 1000)), None, "beyond the game's exact range");
        assert_eq!(path_direction(from, p(1258, 1000)), Some(56));
        // A point 200 subtiles out at each sector centre maps back to that sector.
        for d in 0..PATH_DIRECTIONS {
            let a = direction_angle(d);
            let to = p((1000. + 200. * a.cos()).round() as u16, (1000. + 200. * a.sin()).round() as u16);
            assert_eq!(path_direction(from, to), Some(d), "sector {d}");
        }
    }

    /// Packets built from the writer layouts: `0x6B` aims at its point, `0x68` / `0x6A` / `0x6C` at their unit,
    /// everything else at nothing.
    #[test]
    fn only_targeted_and_at_point_packets_aim() {
        let one = |p: &[u8]| decode(p).unwrap().unwrap().0;
        let fallen = UnitRef { unit_type: UNIT_MONSTER, id: ServerUnitId(0x0102_0304) };
        let hero = UnitRef { unit_type: 0, id: ServerUnitId(7) };
        // 0x6B A1 at point (1010, 1020) from (1000, 1000).
        let at = one(&[0x6B, 0x05, 0, 0, 0, 11, 0xF2, 0x03, 0xFC, 0x03, 0, 0, 0xE8, 0x03, 0xE8, 0x03]);
        assert_eq!(at.aim(), Some(Aim::Point(Position { x: 1010, y: 1020 })));
        // 0x6C A1 on a monster.
        let on = one(&[0x6C, 0x05, 0, 0, 0, 10, 1, 0x04, 0x03, 0x02, 0x01, 0, 0xE8, 0x03, 0xE8, 0x03]);
        assert_eq!(on.aim(), Some(Aim::Unit(fallen)));
        // 0x6A BL on the player (unit type 0).
        let block = one(&[0x6A, 0x05, 0, 0, 0, 18, 0, 7, 0, 0, 0, 0]);
        assert_eq!(block.aim(), Some(Aim::Unit(hero)));
        // 0x68 walk toward the player.
        let mut walk = [0u8; 21];
        walk[..15].copy_from_slice(&[0x68, 0x05, 0, 0, 0, 0, 0xE8, 0x03, 0xE8, 0x03, 0, 7, 0, 0, 0]);
        assert_eq!(one(&walk).aim(), Some(Aim::Unit(hero)));
        // No target: 0x67 walk, 0x69 death, 0x6D stop.
        let mut plain = [0u8; 16];
        plain[..10].copy_from_slice(&[0x67, 0x05, 0, 0, 0, 1, 0xE8, 0x03, 0xE8, 0x03]);
        assert_eq!(one(&plain).aim(), None);
        assert_eq!(one(&[0x69, 0x05, 0, 0, 0, 8, 0xE8, 0x03, 0xE8, 0x03, 16, 0]).aim(), None);
        assert_eq!(one(&[0x6D, 0x05, 0, 0, 0, 0xE8, 0x03, 0xE8, 0x03, 128]).aim(), None);
    }
}
