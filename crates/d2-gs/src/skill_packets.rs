//! Skill packets of the 1.14d game server for the local character: the skill list at load (0x94), per-skill rank
//! updates (0x21) and skill quantities (0x22), a reducer that keeps the hard (spent-point) rank apart from the
//! item/shrine bonus, and the normal skill-point spend (client 0x3B) with a guard. No network I/O here: root feeds
//! raw packet bytes (or decoded `SkillPacket`s) and writes the encoded command on its `Session` stream.
//!
//! Server behaviour:
//! - Layouts:
//!   - 0x94 (variable): skill count u8, unit id u32, then count x {skill u16, skill level u8};
//!   - 0x21 (size 12): unit type u8, remove flag u8, unit id u32, skill id u16, skill level u8, bonus skill level u8,
//!     one unused byte;
//!   - 0x22 (size 12): unit type u8, one unused byte, unit id u32, skill id u16, quantity u8, one unused byte,
//!     corpse flag u8;
//!   - client 0x3B (size 3): skill u16.
//!   The existing schema `spec/d2gs/server_world.toml` frames the same sizes (0x21 and 0x22 `opaque(11)`, 0x94
//!   `skill_list`), but it names 0x21 `item_skill` and 0x22 `skill_level`. The server uses the opposite: 0x21 is the
//!   rank update and 0x22 the quantity.
//! - Senders:
//!   - 0x94 (sent while the save is loaded) lists every skill of the unit with its hard rank only, no bonus.
//!   - 0x21 carries the level its caller passes (always the hard rank or a constant) and the unit's bonus skill level
//!     at send time, truncated to a byte. The classic class-skill reset sends rank 0 with the remove flag 1 for the
//!     permanent entry.
//!   - 0x22 sends a skill quantity (book/scroll skills: rebuilt on item changes, refilled by NPCs); the corpse flag is
//!     the unit's player-body state.
//! - Ranks:
//!   - The skill level = the skill's own level, plus the bonus only when asked and only for the unit's own instance
//!     (no owner unit), clamped to 0..experience.txt `MaxLvl`.
//!   - The bonus: the skill's own level bonus, +2 under the skill-shrine state, item stats all skills, class skills,
//!     skill tab, non-class skill (capped at 3 for class skills), elemental skills and single skill. So the bonus
//!     changes with equipment and states without any 0x21.
//!   - `0x21` is sent when: a point is spent; an item stat grants a skill the unit does not have (level 0, the new
//!     entry); a refused 0x3B (skill 0, level 1); a monster comes into view (monster units only).
//! - Spend (client 0x3B):
//!   - size other than 3: the client is dropped (abort);
//!   - skill id >= the skills.txt record count: 0x21 (skill 0, level 1), otherwise silent;
//!   - otherwise all of: skills.txt `charclass` = the player's class; `reqlevel` + own hard rank <= character level
//!     and every `reqskill1..3` has an own hard rank > 0; `InGame` set, `reqlevel` + own hard rank <= level and
//!     `reqstr`/`reqdex`/`reqint`/`reqvit` <= strength/dexterity/energy/vitality must hold, else abort;
//!   - own hard rank >= `maxlvl` (0 or less means 20): 0x21 (skill 0, level 1), otherwise silent;
//!   - the cost is 1 when `skpoints` is blank, otherwise the `skpoints` formula evaluated with the skill's level
//!     including bonuses. It needs base stat 5 (skill points) >= the cost, subtracts it, raises the rank and sends
//!     0x21 with the new hard rank. Not enough points is silent. A cost of 0 always passes the comparison (the base
//!     stat is never negative), so a known zero cost needs no published point count.
//!
//! - Order at load: the server first reads the save header, which creates the player and sends it to its own client
//!   (server 0x59). Only later does reading the skills send 0x94. So 0x59 precedes 0x94. The reducer still keeps
//!   skill packets that arrive before the assignment (bounded) and replays them in order for the assigned unit.
//! - A genuine new character sends no 0x94. A newbie save (the header only, with the init flag) takes the
//!   player-create path: the server allocates the player (skill 0 and the charstats base skills, no class skill),
//!   sends 0x59, sets the starting-act stats (stats, level and skill points, no skill), creates the start items (the
//!   first one carries stat `item_singleskill` +1 of charstats `StartSkill`, an item bonus, not a rank) and never
//!   sends the skill list. A save that is read always sends 0x94.
//! - The header-only server 0x04 (load complete) is sent only after the load above has finished, on the same client
//!   stream. So the first 0x04 after the local 0x59 with no local 0x94 between them proves a newbie join: no class
//!   skill has an own instance, so every class skill's hard rank is 0.
//!   [`LocalSkills::on_load_complete`] then marks the list as known ([`LocalSkills::new_character`]). It keeps
//!   whatever 0x21 / 0x22 already said (for example the start item's bonus) and adds no rank and no bonus. The base
//!   skills (skill 0 and the charstats `Skill1..` columns) exist on the server, but they are not published on this
//!   path, so they stay absent here. The act-change 0x04 (changing-act client state) comes later and changes nothing.
//! - Size: the count is a u8 and the server sends fewer than 256 skills. Framing follows the count up to 255 (771
//!   bytes); nothing gives a lower cap.
//!
//! Assumptions:
//! - An item with charges adds a second skill entry with the item as owner, so the 0x94 list (which carries no owner)
//!   can hold one skill id twice. The reducer keeps such an id ambiguous until a 0x21 names its hard rank.
//! - The server compares the requirement attributes with total values; the guard uses the published base values,
//!   which can only be lower, so it refuses rather than risks the abort.
//!
//! Unknown:
//! - The displayed total while equipment or states changed after the last 0x21: the original client computes the
//!   bonus from its own stat lists. Until a client-side bonus exists, the total is reported as unknown, never guessed.
//! - The value of a `skpoints` formula: it reads the level with bonuses, which the client does not know exactly. The
//!   guard refuses such a skill (`CostUnknown`) instead of guessing a cost. Every class skill row of skills.txt has
//!   `skpoints` blank.

#[cfg(feature = "client")]
use std::collections::BTreeMap;
#[cfg(feature = "client")]
use std::io::{self, Write};

pub const SRV_SKILL_UPDATE: u8 = 0x21;
pub const SRV_SKILL_QUANTITY: u8 = 0x22;
pub const SRV_SKILL_LIST: u8 = 0x94;
pub const ADD_SKILL_POINT: u8 = 0x3B;

/// itemstatcost.txt rows used by the guard (ValShift 0).
pub mod stat {
    pub const STRENGTH: u8 = 0;
    pub const ENERGY: u8 = 1;
    pub const DEXTERITY: u8 = 2;
    pub const VITALITY: u8 = 3;
    pub const SKILL_POINTS: u8 = 5;
    pub const LEVEL: u8 = 12;
}

/// Client 0x3B: the skill id and level of the refusal echo.
pub const REFUSAL_SKILL: u16 = 0;
pub const REFUSAL_LEVEL: u8 = 1;

/// Client policy (same value as the item and UI command guards).
pub const CONFIRM_TIMEOUT_MS: u64 = 2_000;

/// Bound on skill packets kept before the local player is assigned (oldest dropped first). A load sends one
/// 0x94 plus a few 0x21/0x22, so this never drops in normal order.
pub const EARLY_PACKET_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillEntry {
    pub skill: u16,
    /// Hard rank (own spent points, no bonus).
    pub hard: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillPacket {
    /// 0x94: the unit's whole skill list (hard ranks).
    List { unit_id: u32, entries: Vec<SkillEntry> },
    /// 0x21: one skill's hard rank and the bonus at send time.
    Update { unit_type: u8, unit_id: u32, skill: u16, hard: u8, bonus: u8, remove: bool },
    /// 0x22: one skill's quantity (book and scroll skills).
    Quantity { unit_type: u8, unit_id: u32, skill: u16, quantity: u8, corpse: bool },
}

/// Result of looking at the start of a world stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parsed {
    /// Another opcode: let the world decoder frame it.
    NotSkill,
    /// A skill packet whose bytes have not all arrived; keep the buffer and wait.
    Incomplete,
    /// One packet and its length in bytes.
    Packet(SkillPacket, usize),
}

pub const fn is_skill_opcode(opcode: u8) -> bool {
    matches!(opcode, SRV_SKILL_UPDATE | SRV_SKILL_QUANTITY | SRV_SKILL_LIST)
}

/// Bytes of the packet at the start of `data`, if its header has arrived.
pub fn packet_len(data: &[u8]) -> Option<usize> {
    match *data.first()? {
        SRV_SKILL_UPDATE | SRV_SKILL_QUANTITY => Some(12),
        SRV_SKILL_LIST => Some(6 + 3 * usize::from(*data.get(1)?)),
        _ => None,
    }
}

impl SkillPacket {
    /// The player and permanent skill named by a remove-at-zero update.
    pub fn removed_own_skill(&self) -> Option<(u32, u16)> {
        match *self {
            Self::Update { unit_type: 0, unit_id, skill, hard: 0, remove: true, .. } => Some((unit_id, skill)),
            _ => None,
        }
    }

    /// Parses the packet at the start of `data`; trailing bytes (the next packets) are left alone.
    #[cfg(feature = "client")]
    pub fn parse(data: &[u8]) -> Parsed {
        let Some(&op) = data.first() else { return Parsed::Incomplete };
        if !is_skill_opcode(op) {
            return Parsed::NotSkill;
        }
        let Some(len) = packet_len(data).filter(|&n| data.len() >= n) else { return Parsed::Incomplete };
        let b = &data[..len];
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let packet = match op {
            SRV_SKILL_LIST => SkillPacket::List {
                unit_id: u32_at(2),
                entries: b[6..].chunks_exact(3).map(|e| SkillEntry { skill: u16::from_le_bytes([e[0], e[1]]), hard: e[2] }).collect(),
            },
            SRV_SKILL_UPDATE => SkillPacket::Update { unit_type: b[1], remove: b[2] != 0, unit_id: u32_at(3), skill: u16_at(7), hard: b[9], bonus: b[10] },
            _ => SkillPacket::Quantity { unit_type: b[1], unit_id: u32_at(3), skill: u16_at(7), quantity: b[9], corpse: b[11] != 0 },
        };
        Parsed::Packet(packet, len)
    }

    /// Wire bytes (fixtures and the offline host).
    #[cfg(feature = "server")]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::List { unit_id, entries } => {
                let mut f = vec![SRV_SKILL_LIST, entries.len().min(255) as u8];
                f.extend_from_slice(&unit_id.to_le_bytes());
                for e in entries.iter().take(255) {
                    f.extend_from_slice(&e.skill.to_le_bytes());
                    f.push(e.hard);
                }
                f
            }
            Self::Update { unit_type, unit_id, skill, hard, bonus, remove } => {
                let mut f = vec![SRV_SKILL_UPDATE, *unit_type, *remove as u8];
                f.extend_from_slice(&unit_id.to_le_bytes());
                f.extend_from_slice(&skill.to_le_bytes());
                f.extend_from_slice(&[*hard, *bonus, 0]);
                f
            }
            Self::Quantity { unit_type, unit_id, skill, quantity, corpse } => {
                let mut f = vec![SRV_SKILL_QUANTITY, *unit_type, 0];
                f.extend_from_slice(&unit_id.to_le_bytes());
                f.extend_from_slice(&skill.to_le_bytes());
                f.extend_from_slice(&[*quantity, 0, *corpse as u8]);
                f
            }
        }
    }
}

/// Client 0x3B: spend one skill point on `skill` (skills.txt row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddSkillPoint {
    pub skill: u16,
}

impl AddSkillPoint {
    pub const SIZE: usize = 3;
    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; 3] {
        let [lo, hi] = self.skill.to_le_bytes();
        [ADD_SKILL_POINT, lo, hi]
    }
    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        match b {
            [ADD_SKILL_POINT, lo, hi] => Some(Self { skill: u16::from_le_bytes([*lo, *hi]) }),
            _ => None,
        }
    }
}

/// The hard rank as far as the server has told it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HardRank {
    Known(u8),
    /// The 0x94 list carried this id more than once (an item-owned entry); the candidates in list order.
    Ambiguous(Vec<u8>),
    /// Only a quantity (0x22) arrived for this id so far.
    Unpublished,
}

/// The bonus as far as the server has told it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bonus {
    /// No 0x21 for this skill since load.
    Unreported,
    /// The last 0x21 value. `may_be_stale`: equipment or states changed since then (the server does not resend).
    Reported { value: u8, may_be_stale: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillState {
    pub hard: HardRank,
    pub bonus: Bonus,
    /// 0x22 quantity (book and scroll skills); None: never sent.
    pub quantity: Option<u8>,
}

/// What the panel may show for a skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effective {
    /// hard + a current bonus.
    Exact(u16),
    /// The hard rank is known but the bonus is not current: show the hard rank as such, not a total.
    HardOnly(u8),
    Unknown,
}

/// Where a skill's rank comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Spent points (hard rank > 0).
    Learned,
    /// Hard rank 0 with a reported bonus > 0: granted by items or a shrine only (for example an oskill).
    BonusOnly,
    /// Hard rank 0 and no bonus known (a list entry such as an item grant whose bonus was not reported).
    ZeroHard,
    /// Ambiguous or unpublished hard rank.
    Unknown,
}

impl SkillState {
    pub fn effective(&self) -> Effective {
        match (&self.hard, self.bonus) {
            (HardRank::Known(h), Bonus::Reported { value, may_be_stale: false }) => Effective::Exact(u16::from(*h) + u16::from(value)),
            (HardRank::Known(h), _) => Effective::HardOnly(*h),
            _ => Effective::Unknown,
        }
    }
    pub fn origin(&self) -> Origin {
        match (&self.hard, self.bonus) {
            (HardRank::Ambiguous(_) | HardRank::Unpublished, _) => Origin::Unknown,
            (HardRank::Known(0), Bonus::Reported { value, .. }) if value > 0 => Origin::BonusOnly,
            (HardRank::Known(0), _) => Origin::ZeroHard,
            _ => Origin::Learned,
        }
    }
    #[cfg(feature = "client")]
    fn hard_known(&self) -> Result<u8, SkillRefusal> {
        match self.hard {
            HardRank::Known(h) => Ok(h),
            HardRank::Ambiguous(_) => Err(SkillRefusal::RankAmbiguous),
            HardRank::Unpublished => Err(SkillRefusal::StateUnknown),
        }
    }
}

/// skills.txt values of one skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillRequirements {
    /// `charclass` as the player class id (`playerclass.txt` row); None: no class (never spendable).
    pub class: Option<u8>,
    /// `InGame`.
    pub in_game: bool,
    pub req_level: u16,
    pub req_str: u16,
    pub req_dex: u16,
    pub req_int: u16,
    pub req_vit: u16,
    /// `reqskill1..3` rows.
    pub req_skills: [Option<u16>; 3],
    /// `maxlvl` as written (0 or less: 20).
    pub max_level: i32,
    /// The exact `skpoints` cost: blank = Some(1), a plain constant = Some(n) (0 included). None: a formula the
    /// client cannot evaluate; the guard then refuses (`CostUnknown`), never assumes 1.
    pub points: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillRefusal {
    AwaitingConfirmation,
    NoPlayer,
    /// Another class's skill or a classless one. Abort otherwise.
    NotClassSkill,
    /// `InGame` unset. Abort otherwise.
    NotInGame,
    /// Level, attributes or the skill's own hard rank not published yet.
    StateUnknown,
    /// The target's hard rank is ambiguous (see `HardRank::Ambiguous`).
    RankAmbiguous,
    /// `reqlevel` + hard rank above the character level. Abort otherwise.
    LevelTooLow,
    /// A requirement attribute is below its value. Abort otherwise.
    AttributeTooLow,
    /// A required skill has no hard rank. Abort otherwise.
    MissingRequiredSkill,
    /// Hard rank at `maxlvl`. Silent refusal otherwise.
    MaxRank,
    /// Fewer unspent skill points than `skpoints`. Silent refusal otherwise.
    NotEnoughPoints,
    /// `skpoints` is a formula the client cannot evaluate (`points: None`); nothing is sent.
    CostUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillOutcome {
    /// 0x21 with a higher hard rank for the skill.
    Confirmed,
    /// 0x21 skill 0 level 1 (max rank or an unknown id).
    Refused,
    /// No answer (points short, the player's mode not interruptible).
    TimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillCompletion {
    pub command: AddSkillPoint,
    pub outcome: SkillOutcome,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
struct Pending {
    command: AddSkillPoint,
    baseline: u8,
    deadline_ms: u64,
}

/// The local character's skills as published by the server, and the one pending skill-point request.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct LocalSkills {
    player: Option<u32>,
    class: Option<u8>,
    skills: BTreeMap<u16, SkillState>,
    /// str 0, energy 1, dex 2, vit 3, skill points 5, level 12 (raw, unshifted).
    stats: BTreeMap<u8, u32>,
    list_received: bool,
    /// The list is known from a newbie join (no 0x94 before the first load complete), see the module note.
    new_character: bool,
    /// A server 0x04 (load complete) arrived; only the first one after the assignment can prove a newbie join.
    load_seen: bool,
    pending: Option<Pending>,
    /// Skill packets received before `set_player`, in order.
    early: Vec<SkillPacket>,
}

#[cfg(feature = "client")]
impl LocalSkills {
    pub fn new() -> Self {
        Self::default()
    }

    /// From `WorldEvent::PlayerAssigned` of the local player.
    pub fn set_player(&mut self, unit_id: u32, class: u8) {
        if self.player != Some(unit_id) {
            // Stat packets are owner-only, so values that arrived before the assignment are kept.
            let stats = std::mem::take(&mut self.stats);
            let early = std::mem::take(&mut self.early);
            // A load complete before the assignment is out of the server's order: no newbie join is inferred after it.
            let load_seen = self.load_seen;
            *self = Self { player: Some(unit_id), class: Some(class), stats, load_seen, ..Self::default() };
            // Packets of other units are filtered out by `on_packet`.
            for packet in &early {
                self.on_packet(packet);
            }
        }
    }

    /// The local unit this skill instance tracks.
    pub fn player_id(&self) -> Option<u32> {
        self.player
    }

    pub fn skill(&self, skill: u16) -> Option<&SkillState> {
        self.skills.get(&skill)
    }
    pub fn skills(&self) -> impl Iterator<Item = (u16, &SkillState)> {
        self.skills.iter().map(|(k, v)| (*k, v))
    }
    /// True once the learned skills are known: the local player's 0x94 list arrived, or a newbie join was proven
    /// ([`Self::new_character`]).
    pub fn list_received(&self) -> bool {
        self.list_received
    }
    /// True when the learned skills are known from a newbie join, not from a 0x94 list (module note): every class
    /// skill has hard rank 0, and only the 0x21 / 0x22 entries the server sent are listed.
    pub fn new_character(&self) -> bool {
        self.new_character
    }

    /// Feed every `WorldEvent::LoadComplete` (server 0x04). The first one after the local assignment without a local
    /// 0x94 proves a newbie join (module note). Returns true when this call established the empty learned set.
    pub fn on_load_complete(&mut self) -> bool {
        let first = !std::mem::replace(&mut self.load_seen, true);
        if !first || self.player.is_none() || self.list_received {
            return false;
        }
        self.list_received = true;
        self.new_character = true;
        true
    }
    /// Unspent skill points (stat 5); None: not published.
    pub fn skill_points(&self) -> Option<u32> {
        self.stats.get(&stat::SKILL_POINTS).copied()
    }
    pub fn pending(&self) -> Option<AddSkillPoint> {
        self.pending.map(|p| p.command)
    }

    /// Feed every `WorldEvent::Attribute` (owner-only stat packets; `raw` unshifted).
    pub fn on_attribute(&mut self, id: u8, raw: u32) {
        if matches!(id, stat::STRENGTH | stat::ENERGY | stat::DEXTERITY | stat::VITALITY | stat::SKILL_POINTS | stat::LEVEL) {
            self.stats.insert(id, raw);
        }
    }

    /// Call when the local player's equipment or states changed (owned 0x9D equip/unequip/swap, a weapon switch, a
    /// shrine). The server sends no new bonus for these, so every reported bonus may now be stale.
    pub fn mark_bonus_stale(&mut self) {
        for s in self.skills.values_mut() {
            if let Bonus::Reported { may_be_stale, .. } = &mut s.bonus {
                *may_be_stale = true;
            }
        }
    }

    /// Feed every decoded skill packet. Other units' packets are ignored. Returns the end of a pending request.
    pub fn on_packet(&mut self, packet: &SkillPacket) -> Option<SkillCompletion> {
        if self.player.is_none() {
            if self.early.len() == EARLY_PACKET_LIMIT {
                self.early.remove(0);
            }
            self.early.push(packet.clone());
            return None;
        }
        let local = |id: &u32| Some(*id) == self.player;
        if let Some((unit_id, skill)) = packet.removed_own_skill()
            && local(&unit_id)
        {
            // The permanent node owns its reported bonus and generic quantity.
            // Item-owned charges and skill-point confirmations are handled separately.
            self.skills.remove(&skill);
            return None;
        }
        match packet {
            SkillPacket::List { unit_id, entries } if local(unit_id) => {
                let quantities: BTreeMap<u16, u8> = self.skills.iter().filter_map(|(k, s)| Some((*k, s.quantity?))).collect();
                let mut ranks: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
                for e in entries {
                    ranks.entry(e.skill).or_default().push(e.hard);
                }
                self.skills = ranks
                    .into_iter()
                    .map(|(skill, h)| {
                        let hard = if h.len() == 1 { HardRank::Known(h[0]) } else { HardRank::Ambiguous(h) };
                        (skill, SkillState { hard, bonus: Bonus::Unreported, quantity: quantities.get(&skill).copied() })
                    })
                    .collect();
                self.list_received = true;
                self.new_character = false;
                None
            }
            &SkillPacket::Update { unit_type: 0, ref unit_id, skill, hard, bonus, .. } if local(unit_id) => {
                if let Some(p) = self.pending {
                    if skill == REFUSAL_SKILL && hard == REFUSAL_LEVEL && p.command.skill != REFUSAL_SKILL {
                        // The refusal echo carries no news about skill 0 itself.
                        self.pending = None;
                        return Some(SkillCompletion { command: p.command, outcome: SkillOutcome::Refused });
                    }
                }
                let s = self.skills.entry(skill).or_insert(SkillState { hard: HardRank::Known(hard), bonus: Bonus::Unreported, quantity: None });
                s.hard = HardRank::Known(hard);
                s.bonus = Bonus::Reported { value: bonus, may_be_stale: false };
                let p = self.pending.filter(|p| p.command.skill == skill && hard > p.baseline)?;
                self.pending = None;
                Some(SkillCompletion { command: p.command, outcome: SkillOutcome::Confirmed })
            }
            &SkillPacket::Quantity { unit_type: 0, ref unit_id, skill, quantity, .. } if local(unit_id) => {
                if let Some(s) = self.skills.get_mut(&skill) {
                    s.quantity = Some(quantity);
                } else {
                    self.skills.insert(skill, SkillState { hard: HardRank::Unpublished, bonus: Bonus::Unreported, quantity: Some(quantity) });
                }
                None
            }
            _ => None,
        }
    }

    /// Checks one point on `skill` against the published state and the skills.txt row. On `Ok` the caller
    /// must write the returned command now; the guard waits for the 0x21 answer.
    pub fn request_skill_point(&mut self, skill: u16, req: &SkillRequirements, now_ms: u64) -> Result<AddSkillPoint, SkillRefusal> {
        let baseline = self.skill_point_baseline(skill, req)?;
        let command = AddSkillPoint { skill };
        self.pending = Some(Pending { command, baseline, deadline_ms: now_ms.saturating_add(CONFIRM_TIMEOUT_MS) });
        Ok(command)
    }

    /// Whether a request would pass the current local guard, without starting a request.
    pub fn can_request_skill_point(&self, skill: u16, req: &SkillRequirements) -> bool {
        self.skill_point_baseline(skill, req).is_ok()
    }

    fn skill_point_baseline(&self, skill: u16, req: &SkillRequirements) -> Result<u8, SkillRefusal> {
        use SkillRefusal as R;
        if self.pending.is_some() {
            return Err(R::AwaitingConfirmation);
        }
        self.player.ok_or(R::NoPlayer)?;
        if req.class.is_none() || req.class != self.class {
            return Err(R::NotClassSkill);
        }
        if !req.in_game {
            return Err(R::NotInGame);
        }
        if !self.list_received {
            return Err(R::StateUnknown);
        }
        // A skill missing from the list has no own instance: hard rank 0.
        let hard = match self.skills.get(&skill) {
            None => 0,
            Some(s) => s.hard_known()?,
        };
        let stat = |id: u8| self.stats.get(&id).copied().ok_or(R::StateUnknown);
        if u32::from(req.req_level) + u32::from(hard) > stat(stat::LEVEL)? {
            return Err(R::LevelTooLow);
        }
        let attrs = [(req.req_str, stat::STRENGTH), (req.req_dex, stat::DEXTERITY), (req.req_int, stat::ENERGY), (req.req_vit, stat::VITALITY)];
        for (need, id) in attrs {
            if need > 0 && u32::from(need) > stat(id)? {
                return Err(R::AttributeTooLow);
            }
        }
        for r in req.req_skills.iter().flatten() {
            match self.skills.get(r).map(SkillState::hard_known) {
                Some(Ok(h)) if h > 0 => {}
                Some(Err(e)) => return Err(e),
                _ => return Err(R::MissingRequiredSkill),
            }
        }
        let max = if req.max_level <= 0 { 20 } else { req.max_level };
        if i32::from(hard) >= max {
            return Err(R::MaxRank);
        }
        let cost = req.points.ok_or(R::CostUnknown)?;
        if cost > 0 && stat(stat::SKILL_POINTS)? < cost {
            return Err(R::NotEnoughPoints);
        }
        Ok(hard)
    }

    /// Call once per frame. Ends a request the server never answered.
    pub fn tick(&mut self, now_ms: u64) -> Option<SkillCompletion> {
        let p = self.pending.filter(|p| now_ms >= p.deadline_ms)?;
        self.pending = None;
        Some(SkillCompletion { command: p.command, outcome: SkillOutcome::TimedOut })
    }

    /// Ends the pending request without an answer (the command could not be written).
    pub fn cancel(&mut self) -> Option<AddSkillPoint> {
        self.pending.take().map(|p| p.command)
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn generated_skill_list_reader_frames_every_server_count_like_the_route() {
        // 0x94 frames of n entries (skill i, hard 1) at 85/86 and 170/171 and up to the u8 maximum. The server sends
        // fewer than 256.
        use crate::layout::server_world::{message, ErrorKind, Params, Reader, ServerWorld, ServerWorldOther};
        for n in [0usize, 1, 85, 86, 170, 171, 255] {
            let entries: Vec<(u16, u8)> = (0..n).map(|i| (i as u16, 1)).collect();
            let len = 6 + 3 * n;
            let mut stream = list(&entries).encode();
            assert_eq!(stream.len(), len, "{n}");
            stream.push(0x04); // the next packet stays unread
            // The normal route: d2gs frames 0x94 through this module before the generated reader.
            match crate::d2gs::decode_world(&stream).unwrap() {
                Some((crate::d2gs::WorldEvent::Skill(packet), used)) => assert_eq!((packet, used), (list(&entries), len), "{n}"),
                other => panic!("{n}: {other:?}"),
            }
            assert_eq!(crate::d2gs::decode_world(&stream[..len - 1]).unwrap(), None, "{n}: a partial frame waits");
            // The generated layout reader (`spec/d2gs/server_world.toml`) computes the same length: no count cap, no
            // u1 overflow.
            let reader = &mut Reader::new(&stream[..]);
            let world = ServerWorld::read(reader, &Params::default()).unwrap();
            assert_eq!(i64::from(world.opcode), message::BASE_SKILLS, "{n}");
            let ServerWorldOther::SkillList(body) = &world.other else { panic!("{n}: 0x94 body {:?}", world.other) };
            assert_eq!((usize::from(body.count), body.data.len(), reader.pos()), (n, 4 + 3 * n, len), "{n}");
            let short = &mut Reader::new(&stream[..len - 1]);
            assert!(matches!(ServerWorld::read(short, &Params::default()), Err(e) if e.kind == ErrorKind::Eof), "{n}");
        }
    }

    const ME: u32 = 0x0102_0304;
    const SORCERESS: u8 = 1;

    fn list(entries: &[(u16, u8)]) -> SkillPacket {
        SkillPacket::List { unit_id: ME, entries: entries.iter().map(|&(skill, hard)| SkillEntry { skill, hard }).collect() }
    }
    fn update(skill: u16, hard: u8, bonus: u8) -> SkillPacket {
        SkillPacket::Update { unit_type: 0, unit_id: ME, skill, hard, bonus, remove: false }
    }
    fn fire_bolt() -> SkillRequirements {
        SkillRequirements { class: Some(SORCERESS), in_game: true, req_level: 1, req_str: 0, req_dex: 0, req_int: 0, req_vit: 0, req_skills: [None; 3], max_level: 20, points: Some(1) }
    }
    /// A refusal returns the reason and leaves no request pending (nothing was sent).
    fn refuse(s: &mut LocalSkills, skill: u16, req: &SkillRequirements, want: SkillRefusal) {
        assert_eq!(s.request_skill_point(skill, req, 0), Err(want));
        assert_eq!(s.pending(), None, "{want:?} left a request pending");
    }
    fn joined() -> LocalSkills {
        let mut s = LocalSkills::new();
        s.set_player(ME, SORCERESS);
        for (id, v) in [(stat::LEVEL, 6), (stat::SKILL_POINTS, 2), (stat::STRENGTH, 10), (stat::ENERGY, 35), (stat::DEXTERITY, 25), (stat::VITALITY, 10)] {
            s.on_attribute(id, v);
        }
        s.on_packet(&list(&[(0, 1), (36, 3), (37, 0)]));
        s
    }

    #[test]
    fn s2c_21_retires_a_local_own_rank_and_preserves_retained_zero_grants() {
        let parse = |bytes: &[u8]| {
            let Parsed::Packet(packet, used) = SkillPacket::parse(bytes) else { panic!("expected skill frame") };
            assert_eq!(used, bytes.len());
            packet
        };
        let mut skills = LocalSkills::new();
        skills.set_player(1, 1);
        skills.on_packet(&parse(&[0x94, 2, 1, 0, 0, 0, 36, 0, 1, 64, 0, 19]));
        skills.on_attribute(stat::SKILL_POINTS, 2);
        skills.on_attribute(stat::LEVEL, 99);

        // A spent point, then three zero-hard gear grants.
        skills.on_packet(&parse(&[0x21, 0, 0, 1, 0, 0, 0, 64, 0, 20, 19, 0xff]));
        for (skill, bonus) in [(146, 12), (149, 14), (155, 14)] {
            skills.on_packet(&parse(&[0x21, 0, 0, 1, 0, 0, 0, skill, 0, 0, bonus, 0xff]));
            assert_eq!(skills.skill(u16::from(skill)).unwrap().effective(), Effective::Exact(u16::from(bonus)));
        }
        assert_eq!(skills.skill(64).unwrap().effective(), Effective::Exact(39));
        // A separate node's generic quantity is independent of the class skill retirement.
        skills.on_packet(&parse(&[0x22, 0, 0, 1, 0, 0, 0, 218, 0, 7, 0, 0]));

        // Remove-at-zero layouts. Byte 11 is deliberately immaterial.
        let mut remove = [0x21, 1, 1, 1, 0, 0, 0, 64, 0, 0, 0, 0xa5];
        skills.on_packet(&parse(&remove));
        remove[1] = 0;
        remove[3] = 2;
        skills.on_packet(&parse(&remove));
        assert_eq!(skills.skill(64).unwrap().effective(), Effective::Exact(39));
        remove[3] = 1;
        remove[9] = 20;
        remove[10] = 19;
        assert_eq!(parse(&remove).removed_own_skill(), None);
        skills.on_packet(&parse(&remove));
        assert_eq!(skills.skill(64).unwrap().effective(), Effective::Exact(39));

        let req = SkillRequirements {
            class: Some(1), in_game: true, req_level: 1, req_str: 0, req_dex: 0, req_int: 0, req_vit: 0,
            req_skills: [None; 3], max_level: 20, points: Some(1),
        };
        let pending = skills.request_skill_point(36, &req, 0).unwrap();
        remove[9] = 0;
        remove[10] = 0;
        assert_eq!(parse(&remove).removed_own_skill(), Some((1, 64)));
        for _ in 0..2 {
            assert_eq!(skills.on_packet(&parse(&remove)), None);
            assert!(skills.skill(64).is_none());
        }
        assert_eq!(skills.pending(), Some(pending));
        assert_eq!(skills.on_packet(&parse(&[0x21, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0])),
                   Some(SkillCompletion { command: pending, outcome: SkillOutcome::Refused }));
        assert_eq!(skills.skill_points(), Some(2));
        assert_eq!(skills.skill(36).unwrap().hard, HardRank::Known(1));
        assert_eq!(skills.skill(218).unwrap().quantity, Some(7));
        assert_eq!(skills.skill(149).unwrap().origin(), Origin::BonusOnly);

        // A later retained-zero update of the same ID creates a new own grant.
        skills.on_packet(&parse(&[0x21, 0, 0, 1, 0, 0, 0, 64, 0, 0, 2, 0]));
        assert_eq!(skills.skill(64).unwrap().origin(), Origin::BonusOnly);
    }

    #[test]
    fn skill_point_readiness_follows_pending_rank_and_confirmed_points() {
        let mut s = joined();
        let mut next = fire_bolt();
        next.req_skills = [Some(37), None, None];
        assert!(!s.can_request_skill_point(38, &next));
        assert!(s.can_request_skill_point(37, &fire_bolt()));
        assert_eq!(s.pending(), None);

        let command = s.request_skill_point(37, &fire_bolt(), 0).unwrap();
        assert_eq!(s.skill(37).unwrap().hard, HardRank::Known(0));
        assert!(!s.can_request_skill_point(36, &fire_bolt()));
        assert_eq!(s.on_packet(&update(37, 1, 0)), Some(SkillCompletion { command, outcome: SkillOutcome::Confirmed }));
        assert!(s.can_request_skill_point(38, &next));

        s.on_attribute(stat::SKILL_POINTS, 0);
        assert!(!s.can_request_skill_point(38, &next));
        s.on_attribute(stat::SKILL_POINTS, 1);
        assert!(s.can_request_skill_point(38, &next));
        s.set_player(ME + 1, SORCERESS);
        assert!(!s.can_request_skill_point(38, &next), "the new player has no confirmed skill list");
    }

    #[test]
    fn fixture_bytes_round_trip() {
        let l = list(&[(0, 1), (36, 3)]);
        let lb = [0x94, 2, 0x04, 0x03, 0x02, 0x01, 0, 0, 1, 36, 0, 3];
        let u = update(36, 4, 2);
        let ub = [0x21, 0, 0, 0x04, 0x03, 0x02, 0x01, 36, 0, 4, 2, 0];
        let q = SkillPacket::Quantity { unit_type: 0, unit_id: ME, skill: 220, quantity: 12, corpse: false };
        let qb = [0x22, 0, 0, 0x04, 0x03, 0x02, 0x01, 220, 0, 12, 0, 0];
        for (p, b) in [(&l, &lb[..]), (&u, &ub[..]), (&q, &qb[..])] {
            assert_eq!(p.encode(), b);
            assert_eq!(SkillPacket::parse(b), Parsed::Packet(p.clone(), b.len()));
        }
        assert_eq!(AddSkillPoint { skill: 0x0125 }.encode(), [0x3B, 0x25, 0x01]);
        assert_eq!(AddSkillPoint::decode(&[0x3B, 0x25, 0x01]), Some(AddSkillPoint { skill: 0x0125 }));
        assert_eq!(AddSkillPoint::decode(&[0x3B, 0x25]), None);
        let mut w = Vec::new();
        AddSkillPoint { skill: 54 }.write(&mut w).unwrap();
        assert_eq!(w, [0x3B, 54, 0]);
    }

    #[test]
    fn partial_and_mixed_stream() {
        let mut stream = list(&[(0, 1), (36, 3), (40, 1)]).encode();
        stream.extend_from_slice(&[0x1D, 5, 2]); // stat 5 = 2 (byte attribute, framed by the world decoder)
        stream.extend(update(36, 4, 1).encode());
        stream.extend(SkillPacket::Quantity { unit_type: 0, unit_id: ME, skill: 220, quantity: 3, corpse: false }.encode());
        let tail = list(&[(1, 1)]).encode();
        stream.extend_from_slice(&tail[..5]); // header arrived, entries not yet

        let mut seen = Vec::new();
        let mut at = 0;
        loop {
            match SkillPacket::parse(&stream[at..]) {
                Parsed::Packet(p, n) => {
                    seen.push(p);
                    at += n;
                }
                Parsed::Incomplete => break,
                Parsed::NotSkill => {
                    let (_, n) = crate::d2gs::decode_world(&stream[at..]).unwrap().expect("a whole attribute packet");
                    at += n;
                }
            }
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(at, stream.len() - 5, "the partial list is left in the buffer");
        assert_eq!(SkillPacket::parse(&stream[at..at + 1]), Parsed::Incomplete, "count byte missing");
        assert_eq!(SkillPacket::parse(&tail), Parsed::Packet(list(&[(1, 1)]), tail.len()));
        assert_eq!(packet_len(&[0x94, 0]), Some(6));
        assert_eq!(packet_len(&[0x94, 255]), Some(771), "u8 count, no lower cap");
        assert_eq!(SkillPacket::parse(&[0x95]), Parsed::NotSkill);
    }

    #[test]
    fn hard_rank_and_bonus_stay_apart() {
        let mut s = joined();
        let fb = s.skill(36).unwrap();
        assert_eq!(fb.hard, HardRank::Known(3));
        assert_eq!(fb.bonus, Bonus::Unreported, "0x94 carries no bonus");
        assert_eq!(fb.effective(), Effective::HardOnly(3));
        assert_eq!(s.skill(37).unwrap().origin(), Origin::ZeroHard);

        s.on_packet(&update(36, 3, 2));
        assert_eq!(s.skill(36).unwrap().effective(), Effective::Exact(5));
        s.on_packet(&update(37, 0, 1));
        assert_eq!(s.skill(37).unwrap().origin(), Origin::BonusOnly);

        s.mark_bonus_stale();
        assert_eq!(s.skill(36).unwrap().effective(), Effective::HardOnly(3), "no total after an equipment change");
        assert_eq!(s.skill(36).unwrap().origin(), Origin::Learned);

        // Another unit's packets (a minion, another player) change nothing.
        s.on_packet(&SkillPacket::Update { unit_type: 1, unit_id: ME, skill: 36, hard: 9, bonus: 0, remove: false });
        s.on_packet(&SkillPacket::List { unit_id: 77, entries: vec![] });
        assert_eq!(s.skill(36).unwrap().hard, HardRank::Known(3));
    }

    #[test]
    fn packets_before_the_assignment_are_replayed() {
        let mut s = LocalSkills::new();
        s.on_attribute(stat::LEVEL, 6);
        s.on_packet(&list(&[(36, 3)]));
        s.on_packet(&SkillPacket::List { unit_id: 77, entries: vec![SkillEntry { skill: 36, hard: 9 }] });
        s.on_packet(&update(36, 4, 1));
        assert!(!s.list_received());
        s.set_player(ME, SORCERESS);
        assert!(s.list_received());
        let fb = s.skill(36).unwrap();
        assert_eq!(fb.hard, HardRank::Known(4), "replayed in order, other units dropped");
        assert_eq!(fb.effective(), Effective::Exact(5));
        s.set_player(ME, SORCERESS);
        assert_eq!(s.skill(36).unwrap().hard, HardRank::Known(4), "the same assignment again changes nothing");
        let mut flood = LocalSkills::new();
        for i in 0..(EARLY_PACKET_LIMIT as u16 + 5) {
            flood.on_packet(&update(i, 1, 0));
        }
        flood.set_player(ME, SORCERESS);
        assert!(flood.skill(4).is_none() && flood.skill(5).is_some(), "oldest dropped first");
    }

    #[test]
    fn duplicate_list_entries_are_ambiguous_until_0x21() {
        let mut s = joined();
        s.on_packet(&SkillPacket::Quantity { unit_type: 0, unit_id: ME, skill: 54, quantity: 7, corpse: false });
        s.on_packet(&list(&[(0, 1), (54, 0), (54, 3)]));
        let t = s.skill(54).unwrap();
        assert_eq!(t.hard, HardRank::Ambiguous(vec![0, 3]));
        assert_eq!(t.quantity, Some(7), "quantities survive a new list");
        assert_eq!(t.effective(), Effective::Unknown);
        s.on_packet(&update(54, 0, 0));
        assert_eq!(s.skill(54).unwrap().hard, HardRank::Known(0));
    }

    #[test]
    fn skill_point_guard_and_answers() {
        let mut s = joined();
        let fb = fire_bolt();
        let sent = s.request_skill_point(36, &fb, 10).unwrap();
        assert_eq!(sent.encode(), [0x3B, 36, 0]);
        assert_eq!(s.request_skill_point(36, &fb, 11), Err(SkillRefusal::AwaitingConfirmation));
        assert_eq!(s.skill(36).unwrap().hard, HardRank::Known(3), "no local change before 0x21");
        assert_eq!(s.on_packet(&update(36, 4, 0)), Some(SkillCompletion { command: sent, outcome: SkillOutcome::Confirmed }));

        // The refusal echo (skill 0, level 1) ends the request without touching the skill.
        let sent = s.request_skill_point(36, &fb, 20).unwrap();
        assert_eq!(s.on_packet(&update(REFUSAL_SKILL, REFUSAL_LEVEL, 0)), Some(SkillCompletion { command: sent, outcome: SkillOutcome::Refused }));
        assert_eq!(s.skill(36).unwrap().hard, HardRank::Known(4));
        assert_eq!(s.pending(), None, "the server's refusal ends the request");

        let sent = s.request_skill_point(36, &fb, 30).unwrap();
        assert_eq!(s.tick(30 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(s.pending(), Some(sent));
        assert_eq!(s.tick(30 + CONFIRM_TIMEOUT_MS), Some(SkillCompletion { command: sent, outcome: SkillOutcome::TimedOut }));
        assert_eq!(s.pending(), None);
    }

    #[test]
    fn skill_point_refusals_that_avoid_an_abort() {
        let mut s = joined();
        let mut r = fire_bolt();
        r.class = Some(0);
        refuse(&mut s, 36, &r, SkillRefusal::NotClassSkill);
        r = fire_bolt();
        r.class = None;
        refuse(&mut s, 0, &r, SkillRefusal::NotClassSkill);
        r = fire_bolt();
        r.in_game = false;
        refuse(&mut s, 36, &r, SkillRefusal::NotInGame);
        r = fire_bolt();
        r.req_level = 4; // 4 + hard 3 > level 6
        refuse(&mut s, 36, &r, SkillRefusal::LevelTooLow);
        r = fire_bolt();
        r.req_int = 36;
        refuse(&mut s, 36, &r, SkillRefusal::AttributeTooLow);
        r = fire_bolt();
        r.req_skills = [Some(37), None, None]; // hard 0: a bonus does not count
        s.on_packet(&update(37, 0, 3));
        refuse(&mut s, 36, &r, SkillRefusal::MissingRequiredSkill);
        r.req_skills = [Some(99), None, None];
        refuse(&mut s, 36, &r, SkillRefusal::MissingRequiredSkill);
        r = fire_bolt();
        r.max_level = 3;
        refuse(&mut s, 36, &r, SkillRefusal::MaxRank);
        r.max_level = 0; // means 20
        assert!(s.request_skill_point(36, &r, 0).is_ok());
        s.cancel();
        r = fire_bolt();
        r.points = Some(3); // 2 unspent
        refuse(&mut s, 36, &r, SkillRefusal::NotEnoughPoints);
        r.points = Some(2);
        assert!(s.request_skill_point(36, &r, 0).is_ok(), "exactly enough points");
        s.cancel();
        r.points = None; // a formula: never assumed to cost 1
        refuse(&mut s, 36, &r, SkillRefusal::CostUnknown);
        s.on_attribute(stat::SKILL_POINTS, 0);
        r.points = Some(1);
        refuse(&mut s, 36, &r, SkillRefusal::NotEnoughPoints);
        r.points = Some(0); // known zero cost: the server's comparison always passes
        let sent = s.request_skill_point(36, &r, 0).unwrap();
        assert_eq!(s.pending(), Some(sent));
        s.cancel();

        let mut fresh = LocalSkills::new();
        refuse(&mut fresh, 36, &fire_bolt(), SkillRefusal::NoPlayer);
        fresh.set_player(ME, SORCERESS);
        refuse(&mut fresh, 36, &fire_bolt(), SkillRefusal::StateUnknown); // no 0x94 yet
        fresh.on_packet(&list(&[(36, 1)]));
        refuse(&mut fresh, 36, &fire_bolt(), SkillRefusal::StateUnknown); // no level yet
        fresh.on_attribute(stat::LEVEL, 6);
        refuse(&mut fresh, 36, &fire_bolt(), SkillRefusal::StateUnknown); // no point count yet
        let mut free = fire_bolt();
        free.points = Some(0);
        assert!(fresh.request_skill_point(36, &free, 0).is_ok(), "a zero cost needs no point count");
    }

    #[test]
    fn a_newbie_join_establishes_an_empty_learned_set_at_load_complete() {
        // Stream of a new Sorceress: 0x59 (the assignment), stats, the start item's 0x21
        // (skill 36, hard 0, bonus 1), 0x04. No 0x94.
        let mut s = LocalSkills::new();
        s.set_player(ME, SORCERESS);
        for (id, v) in [(stat::LEVEL, 1), (stat::SKILL_POINTS, 1), (stat::STRENGTH, 10), (stat::ENERGY, 35), (stat::DEXTERITY, 25), (stat::VITALITY, 10)] {
            s.on_attribute(id, v);
        }
        let start_item = [0x21, 0, 0, 0x04, 0x03, 0x02, 0x01, 36, 0, 0, 1, 0];
        let Parsed::Packet(p, 12) = SkillPacket::parse(&start_item) else { panic!("a whole 0x21") };
        s.on_packet(&p);
        refuse(&mut s, 37, &fire_bolt(), SkillRefusal::StateUnknown);
        assert!(s.on_load_complete());
        assert!(s.list_received() && s.new_character());
        // Only what the server said: the start item's bonus, no rank, no base skills.
        assert_eq!(s.skills().count(), 1);
        let bolt = s.skill(36).unwrap();
        assert_eq!((bolt.origin(), bolt.effective()), (Origin::BonusOnly, Effective::Exact(1)));
        // A class skill without an entry has hard rank 0: one point may be spent.
        assert_eq!(s.request_skill_point(37, &fire_bolt(), 0), Ok(AddSkillPoint { skill: 37 }));
        // The act-change 0x04 changes nothing.
        assert!(!s.on_load_complete());
    }

    #[test]
    fn a_load_complete_after_a_list_or_out_of_order_proves_nothing() {
        let mut s = joined();
        assert!(!s.on_load_complete());
        assert!(s.list_received() && !s.new_character());
        // 0x04 before the assignment (out of the server's order): no inference, even at a later 0x04.
        let mut s = LocalSkills::new();
        assert!(!s.on_load_complete());
        s.set_player(ME, SORCERESS);
        assert!(!s.on_load_complete());
        assert!(!s.list_received());
        // A 0x94 after an inferred newbie join replaces it.
        let mut s = LocalSkills::new();
        s.set_player(ME, SORCERESS);
        assert!(s.on_load_complete());
        s.on_packet(&list(&[(0, 1), (36, 1)]));
        assert!(s.list_received() && !s.new_character());
        assert_eq!(s.skill(36).map(|k| k.hard.clone()), Some(HardRank::Known(1)));
    }
}
