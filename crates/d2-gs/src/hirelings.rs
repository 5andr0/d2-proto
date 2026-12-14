//! Server messages for player pets and the hireling: 0x7A pet list update, 0x7F unit life, 0x81 hireling
//! assignment, 0x9B hireling death, and the stat messages 0x9E..=0xA2 the server sends for the hireling unit. This is
//! the only decoder for them. [`PetSession`] keeps what the server published in one game session. The module does no
//! network I/O, has no UI dependency and never sends anything.
//!
//! 1.14d behaviour:
//! - Frames (packed):
//!   - 0x7A (13): add u8 @1, pet type u8 @2, monstats id u16 @3, owner GUID u32 @5, pet GUID u32 @9.
//!   - 0x7F (10): is player u8 @1, life percentage u16 @2, unit GUID u32 @4, level id u16 @8.
//!   - 0x81 (20): pet type u8 @1, monstats id u16 @2, owner GUID u32 @4, pet GUID u32 @8, name seed u32 @12, name
//!     string id u32 @16.
//!   - 0x9B (7): hireling name string id u16 @1, revive cost u32 @3.
//!   - Unit stat messages with a one-byte stat id: stat u8 @1, GUID u32 @2, value @6. 0x9E u8 (7), 0x9F u16 (8),
//!     0xA0 u32 (10), 0xA1 u8 (7), 0xA2 u16 (8). The player attribute messages 0x1D..=0x1F also carry a one-byte
//!     stat id (world layout `attribute_id`).
//! - Senders:
//!   - The server picks the narrowest of 0x9E / 0x9F / 0xA0 for the value: these set the stat.
//!   - Experience changes use 0xA1 / 0xA2 for deltas. The client treats the wide 0xA0 as an absolute set.
//!   - 0x81 carries every field as given (the add flag is not sent); 0x7A sends the add flag.
//! - Callers:
//!   - Assignment:
//!     - Hire, load of a saved hireling and resurrection send 0x81 to every living player when the pet has a name
//!       seed or name id; otherwise they send 0x7A with add 1.
//!     - When a client joins, the server sends, for each player, 0x81 for a living hireable pet and 0x7A add 1 for
//!       the other pet types.
//!     - Pet type 7 is the hireable pet type (`pettype.txt` row 7 is `hireable`).
//!   - Removal: 0x7A with add 0 and only the pet GUID set (type, class and owner 0). It is sent on pet removal, a
//!     pet kill, the act-change list clear, and the hireling death path. That path first marks the pet dead and
//!     sends 0x9B to the owner (name string id, resurrection cost).
//!   - Stats: the server queues 0x9E messages on the hireling unit (flushed to the clients that receive the unit).
//!     - The stats: level 12, base strength 0, base dexterity 2, base max life 7, life 6, base defense 31,
//!       experience 13, next level experience 30, base min damage 21 + 23 (secondary), base max damage 22 + 24,
//!       and base resistances fire 39, lightning 41, cold 43, poison 45.
//!     - Callers: hire, resurrection, level up, and the saved hireling load.
//!     - An experience gain is sent as a stat 13 change (old, new) through 0xA0 / 0xA1 / 0xA2.
//!   - Level rule: `ExpPerLvl * L * L * (L + 1)` (hireling.txt `ExpPerLvl`) is the
//!     experience at the start of level L. Stat 30 is that value for L + 1.
//! - Stat ids, `ValShift` (`itemstatcost.txt`): strength 0, dexterity 2, hitpoints 6 (shift 8),
//!   maxhp 7 (shift 8), level 12, experience 13, mindamage 21, maxdamage 22, nextexp 30, armorclass 31, fireresist
//!   39, lightresist 41, coldresist 43, poisonresist 45.
//!
//! Policy:
//! - The session keeps every owner's pets: 0x81 reaches all living players, and a 0x81 can arrive before the
//!   local player id is known. [`PetSession::local_hireling`] picks the one hireable pet the local player owns.
//!   Two such pets are ambiguous, so the result is None.
//! - Stats follow the current pet assignment. Before an unseen GUID's first assignment they are pending,
//!   since a batch of stats can arrive first. A removal retires the GUID's stat lifetime until its next
//!   assignment. A conflicting owner, class, type or seeded name starts a fresh lifetime.
//!   If the bounded retirement history fills, only assigned GUIDs enter the stat cache for the rest
//!   of the game. Existing pending values can still join their first assignment.
//!   - Set (0x9E / 0x9F / 0xA0) replaces the value.
//!   - Add (0xA1 / 0xA2) changes a known value only. Without one the stat stays unknown, and an overflow makes it
//!     unknown.
//! - Removal (0x7A add 0) drops the pet's assignment, stats and life. The GUID joins a short removed list, so a
//!   leftover unit of the 0xAC owner rule is not taken for a live hireling.
//! - 0x7F keeps the life percentage of a tracked pet only (is player 0).
//! - Bounded: at most [`MAX_UNITS`] tracked GUIDs. A frame for a further GUID is counted in
//!   [`PetSession::dropped`] and changes nothing.
//! - One session per game: a new game starts with an empty session ([`PetSession::new`] / [`PetSession::clear`]).
//!
//! Unknown:
//! - **0x81 owner width.** The server's 0x81 writer takes the owner as a 16-bit value; whether the sent u32 is the
//!   full player GUID is not known.
//! - **Skills.** The hireling's skills are not sent: `hireling.txt` rows share a `Class` (271 fire and cold
//!   Rogue), and the row id is not in 0x81.
//! - **Displayed values.** The resistance display with the difficulty penalty, and whether the panel shows base or
//!   total strength, dexterity, defense and life, are not known.
//! - **Name.** The string id is read as a strings `id` (the same convention as runeword names in the
//!   item catalog). Name seed use is not known.

#[cfg(feature = "client")]
use std::collections::{HashMap, HashSet};

/// 0x7A pet list update.
pub const SRV_PET_UPDATE: u8 = 0x7A;
pub const PET_UPDATE_LEN: usize = 13;
/// 0x7F unit life.
pub const SRV_UNIT_LIFE: u8 = 0x7F;
pub const UNIT_LIFE_LEN: usize = 10;
/// 0x81 hireling assignment.
pub const SRV_HIRELING_ASSIGN: u8 = 0x81;
pub const HIRELING_ASSIGN_LEN: usize = 20;
/// 0x9B hireling death.
pub const SRV_HIRELING_DEATH: u8 = 0x9B;
pub const HIRELING_DEATH_LEN: usize = 7;
/// Unit stat messages: set u8 / u16 / u32, add u8 / u16.
pub const SRV_STAT_SET_BYTE: u8 = 0x9E;
pub const SRV_STAT_SET_WORD: u8 = 0x9F;
pub const SRV_STAT_SET_DWORD: u8 = 0xA0;
pub const SRV_STAT_ADD_BYTE: u8 = 0xA1;
pub const SRV_STAT_ADD_WORD: u8 = 0xA2;

/// The hireable pet type (`pettype.txt` row 7).
pub const PET_TYPE_HIREABLE: u8 = 7;
/// Tracked unit GUIDs per session (pets of up to eight players and their summons).
pub const MAX_UNITS: usize = 64;
/// Removed pet GUIDs kept for [`PetSession::was_removed`].
#[cfg(feature = "client")]
const MAX_REMOVED: usize = 16;
/// Keep the stat fence beyond the short owner-fallback list, without unbounded session storage.
#[cfg(feature = "client")]
const MAX_STAT_RETIREMENTS: usize = 1024;
/// `ValShift` of hitpoints / maxhp (itemstatcost.txt).
#[cfg(feature = "client")]
const LIFE_SHIFT: u32 = 8;

/// itemstatcost.txt ids of the stats the server sends for the hireling.
pub mod stat {
    pub const STRENGTH: u8 = 0;
    pub const DEXTERITY: u8 = 2;
    pub const HITPOINTS: u8 = 6;
    pub const MAX_HITPOINTS: u8 = 7;
    pub const LEVEL: u8 = 12;
    pub const EXPERIENCE: u8 = 13;
    pub const MIN_DAMAGE: u8 = 21;
    pub const MAX_DAMAGE: u8 = 22;
    pub const NEXT_EXPERIENCE: u8 = 30;
    pub const DEFENSE: u8 = 31;
    pub const FIRE_RESIST: u8 = 39;
    pub const LIGHTNING_RESIST: u8 = 41;
    pub const COLD_RESIST: u8 = 43;
    pub const POISON_RESIST: u8 = 45;
}

/// Whether `opcode` is one of this module's fixed-length messages.
pub fn is_pet_opcode(opcode: u8) -> bool {
    frame_len(opcode).is_some()
}

/// Fixed frame length of this module's messages; None for other opcodes.
pub fn frame_len(opcode: u8) -> Option<usize> {
    Some(match opcode {
        SRV_PET_UPDATE => PET_UPDATE_LEN,
        SRV_UNIT_LIFE => UNIT_LIFE_LEN,
        SRV_HIRELING_ASSIGN => HIRELING_ASSIGN_LEN,
        SRV_HIRELING_DEATH => HIRELING_DEATH_LEN,
        SRV_STAT_SET_BYTE | SRV_STAT_ADD_BYTE => 7,
        SRV_STAT_SET_WORD | SRV_STAT_ADD_WORD => 8,
        SRV_STAT_SET_DWORD => 10,
        _ => return None,
    })
}

/// 0x81 fields as sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HirelingAssign {
    pub pet_type: u8,
    /// monstats row of the pet unit (= hireling.txt `Class` for a hireling).
    pub monster_class: u16,
    pub owner: u32,
    pub pet: u32,
    pub name_seed: u32,
    /// String id of the hireling's name (hireling.txt `NameFirst..NameLast`).
    pub name_string: u32,
}

/// How a stat message changes the stat (module note).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatChange {
    /// 0x9E / 0x9F / 0xA0: the value.
    Set,
    /// 0xA1 / 0xA2: the difference to add.
    Add,
}

/// One decoded frame, fields as sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PetPacket {
    /// 0x7A: a pet joins (`added`) or leaves its owner's pet list. A removal carries only `pet`.
    Update { added: bool, pet_type: u8, monster_class: u16, owner: u32, pet: u32 },
    /// 0x7F: a unit's life percentage.
    UnitLife { is_player: bool, percent: u16, unit: u32, level: u16 },
    /// 0x81: a pet with a name (the hireling).
    Hireling(HirelingAssign),
    /// 0x9B: the owner's hireling died; its name string id and resurrection cost.
    HirelingDied { name_string: u16, revive_cost: u32 },
    /// 0x9E..=0xA2: a stat of a unit.
    Stat { unit: u32, stat: u8, value: u32, change: StatChange },
}

#[cfg(feature = "client")]
fn u16_at(f: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([f[at], f[at + 1]])
}

#[cfg(feature = "client")]
fn u32_at(f: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([f[at], f[at + 1], f[at + 2], f[at + 3]])
}

impl PetPacket {
    /// Decodes the first [`frame_len`] bytes of `frame`; None when it is shorter or not one of these messages.
    #[cfg(feature = "client")]
    pub fn parse(frame: &[u8]) -> Option<Self> {
        let opcode = *frame.first()?;
        let f = frame.get(..frame_len(opcode)?)?;
        Some(match opcode {
            SRV_PET_UPDATE => PetPacket::Update {
                added: f[1] != 0,
                pet_type: f[2],
                monster_class: u16_at(f, 3),
                owner: u32_at(f, 5),
                pet: u32_at(f, 9),
            },
            SRV_UNIT_LIFE => PetPacket::UnitLife { is_player: f[1] != 0, percent: u16_at(f, 2), unit: u32_at(f, 4), level: u16_at(f, 8) },
            SRV_HIRELING_ASSIGN => PetPacket::Hireling(HirelingAssign {
                pet_type: f[1],
                monster_class: u16_at(f, 2),
                owner: u32_at(f, 4),
                pet: u32_at(f, 8),
                name_seed: u32_at(f, 12),
                name_string: u32_at(f, 16),
            }),
            SRV_HIRELING_DEATH => PetPacket::HirelingDied { name_string: u16_at(f, 1), revive_cost: u32_at(f, 3) },
            _ => {
                let value = match f.len() {
                    7 => u32::from(f[6]),
                    8 => u32::from(u16_at(f, 6)),
                    _ => u32_at(f, 6),
                };
                let change = if matches!(opcode, SRV_STAT_ADD_BYTE | SRV_STAT_ADD_WORD) { StatChange::Add } else { StatChange::Set };
                PetPacket::Stat { unit: u32_at(f, 2), stat: f[1], value, change }
            }
        })
    }
}

/// One pet as the server assigned it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PetEntry {
    pub pet: u32,
    pub owner: u32,
    pub pet_type: u8,
    pub monster_class: u16,
    /// (name seed, name string id) from 0x81; None after a 0x7A add (no name sent).
    pub name: Option<(u32, u32)>,
}

/// The owner's last hireling death message (0x9B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HirelingDeath {
    pub name_string: u16,
    pub revive_cost: u32,
}

/// What the server published about pets in one game session (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct PetSession {
    pets: Vec<PetEntry>,
    assignments: HashMap<u32, u64>,
    next_assignment: u64,
    stats: HashMap<u32, HashMap<u8, u32>>,
    life_percent: HashMap<u32, u16>,
    removed: Vec<u32>,
    stat_retirements: HashSet<u32>,
    assigned_stats_only: bool,
    last_death: Option<HirelingDeath>,
    dropped: u64,
}

#[cfg(feature = "client")]
impl PetSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// A new game session: nothing published.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Frames ignored because [`MAX_UNITS`] GUIDs were already tracked.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The owner's last hireling death message this session (0x9B), kept after the removal.
    pub fn last_death(&self) -> Option<HirelingDeath> {
        self.last_death
    }

    /// Whether the server removed this pet GUID recently (0x7A add 0) and did not assign it again.
    pub fn was_removed(&self, pet: u32) -> bool {
        self.removed.contains(&pet)
    }

    /// Whether a live monster's 0xAC owner may identify the hireling in the absence of
    /// a current, unambiguous pet assignment.
    pub fn allows_hireling_owner_fallback(&self, player: u32, unit: u32) -> bool {
        !self.was_removed(unit) && !self.pets.iter().any(|p| {
            p.pet == unit || (p.owner == player && p.pet_type == PET_TYPE_HIREABLE)
        })
    }

    fn tracked(&self) -> usize {
        let mut units: Vec<u32> = self.pets.iter().map(|p| p.pet).chain(self.stats.keys().copied()).collect();
        units.sort_unstable();
        units.dedup();
        units.len()
    }

    fn admits(&mut self, unit: u32) -> bool {
        let known = self.pets.iter().any(|p| p.pet == unit) || self.stats.contains_key(&unit);
        if known || self.tracked() < MAX_UNITS {
            return true;
        }
        self.dropped += 1;
        false
    }

    fn assign(&mut self, mut entry: PetEntry) {
        if !self.admits(entry.pet) {
            return;
        }
        self.next_assignment += 1;
        self.assignments.insert(entry.pet, self.next_assignment);
        self.removed.retain(|&r| r != entry.pet);
        self.stat_retirements.remove(&entry.pet);
        if let Some(old) = self.pets.iter_mut().find(|p| p.pet == entry.pet) {
            let same_identity = (old.owner, old.pet_type, old.monster_class) == (entry.owner, entry.pet_type, entry.monster_class)
                && old.name.zip(entry.name).is_none_or(|(a, b)| a == b);
            if same_identity {
                // A 0x7A add after a 0x81 for the same pet keeps its published name.
                entry.name = entry.name.or(old.name);
            } else {
                self.stats.remove(&entry.pet);
                self.life_percent.remove(&entry.pet);
            }
            *old = entry;
        } else {
            self.pets.push(entry);
        }
    }

    fn remove(&mut self, pet: u32) {
        self.pets.retain(|p| p.pet != pet);
        self.assignments.remove(&pet);
        self.stats.remove(&pet);
        self.life_percent.remove(&pet);
        if !self.assigned_stats_only && !self.stat_retirements.contains(&pet) {
            if self.stat_retirements.len() == MAX_STAT_RETIREMENTS {
                self.assigned_stats_only = true;
                self.stat_retirements.clear();
            } else {
                self.stat_retirements.insert(pet);
            }
        }
        if !self.removed.contains(&pet) {
            if self.removed.len() == MAX_REMOVED {
                self.removed.remove(0);
            }
            self.removed.push(pet);
        }
    }

    pub fn apply(&mut self, packet: &PetPacket) {
        match *packet {
            PetPacket::Update { added: true, pet_type, monster_class, owner, pet } => {
                self.assign(PetEntry { pet, owner, pet_type, monster_class, name: None });
            }
            PetPacket::Update { added: false, pet, .. } => self.remove(pet),
            PetPacket::Hireling(a) => self.assign(PetEntry {
                pet: a.pet,
                owner: a.owner,
                pet_type: a.pet_type,
                monster_class: a.monster_class,
                name: Some((a.name_seed, a.name_string)),
            }),
            PetPacket::HirelingDied { name_string, revive_cost } => self.last_death = Some(HirelingDeath { name_string, revive_cost }),
            PetPacket::UnitLife { is_player: false, percent, unit, .. } if self.pets.iter().any(|p| p.pet == unit) => {
                self.life_percent.insert(unit, percent);
            }
            PetPacket::UnitLife { .. } => {}
            PetPacket::Stat { unit, stat, value, change } => {
                if self.stat_retirements.contains(&unit)
                    || (self.assigned_stats_only && !self.pets.iter().any(|entry| entry.pet == unit))
                {
                    return;
                }
                if !self.admits(unit) {
                    return;
                }
                let stats = self.stats.entry(unit).or_default();
                match change {
                    StatChange::Set => {
                        stats.insert(stat, value);
                    }
                    StatChange::Add => {
                        if let Some(old) = stats.get(&stat).copied() {
                            match old.checked_add(value) {
                                Some(new) => stats.insert(stat, new),
                                None => stats.remove(&stat),
                            };
                        }
                    }
                }
            }
        }
    }

    /// Every assigned pet in arrival order (the summon portraits).
    pub fn entries(&self) -> &[PetEntry] {
        &self.pets
    }

    /// An act transition retires recipient confirmations while the session's pet roster survives.
    pub fn retire_aim_assignments(&mut self) {
        self.assignments.clear();
    }

    /// The current owner assignment serial for this GUID, including same-GUID reassignments.
    pub fn assignment(&self, pet: u32) -> Option<u64> {
        self.assignments.get(&pet).copied()
    }

    /// A pet's last 0x7F life percentage.
    pub fn life_percent(&self, pet: u32) -> Option<u16> {
        self.life_percent.get(&pet).copied()
    }

    /// The one hireable pet `player` owns, with what the server published for it; None when there is none or more
    /// than one.
    pub fn local_hireling(&self, player: u32) -> Option<HirelingState<'_>> {
        let mut mine = self.pets.iter().filter(|p| p.owner == player && p.pet_type == PET_TYPE_HIREABLE);
        let entry = mine.next()?;
        if mine.next().is_some() {
            return None;
        }
        Some(HirelingState { entry, stats: self.stats.get(&entry.pet), life_percent: self.life_percent.get(&entry.pet).copied() })
    }
}

/// A hireling's assignment and published stats. Every accessor is None while the server has not sent the value.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
pub struct HirelingState<'a> {
    pub entry: &'a PetEntry,
    stats: Option<&'a HashMap<u8, u32>>,
    /// 0x7F life percentage.
    pub life_percent: Option<u16>,
}

#[cfg(feature = "client")]
impl HirelingState<'_> {
    /// The raw value of a published stat.
    pub fn stat(&self, id: u8) -> Option<u32> {
        self.stats?.get(&id).copied()
    }

    pub fn level(&self) -> Option<u32> {
        self.stat(stat::LEVEL)
    }

    pub fn experience(&self) -> Option<u32> {
        self.stat(stat::EXPERIENCE)
    }

    /// The table's experience factor when level and stat 30 divide exactly under the hireling level rule.
    pub fn experience_factor(&self) -> Option<u32> {
        let level = u64::from(self.level()?);
        if level == 0 {
            return None;
        }
        let next = u64::from(self.stat(stat::NEXT_EXPERIENCE)?);
        let span = (level + 1).checked_pow(2)?.checked_mul(level + 2)?;
        (next % span == 0).then(|| (next / span) as u32)
    }

    /// Experience at the start of the current level and of the next one.
    ///
    /// The upper bound is stat 30 as sent. The lower bound uses the hireling level rule
    /// `ExpPerLvl * L^2 * (L + 1)`.
    pub fn level_bounds(&self) -> Option<[u32; 2]> {
        let level = u64::from(self.level()?);
        let next = self.stat(stat::NEXT_EXPERIENCE)?;
        let start = u64::from(self.experience_factor()?) * level * level * (level + 1);
        Some([u32::try_from(start).ok()?, next])
    }

    /// (current, maximum) life without the eight fraction bits.
    pub fn life(&self) -> [Option<u32>; 2] {
        [self.stat(stat::HITPOINTS).map(|v| v >> LIFE_SHIFT), self.stat(stat::MAX_HITPOINTS).map(|v| v >> LIFE_SHIFT)]
    }

    pub fn strength(&self) -> Option<u32> {
        self.stat(stat::STRENGTH)
    }

    pub fn dexterity(&self) -> Option<u32> {
        self.stat(stat::DEXTERITY)
    }

    /// (min, max): the sender already adds the secondary weapon's base damage.
    pub fn damage(&self) -> Option<[u32; 2]> {
        Some([self.stat(stat::MIN_DAMAGE)?, self.stat(stat::MAX_DAMAGE)?])
    }

    pub fn defense(&self) -> Option<i32> {
        self.stat(stat::DEFENSE).map(|v| v as i32)
    }

    /// Fire, cold, lightning, poison as sent (signed), before any display rule (module note).
    pub fn resistances_sent(&self) -> [Option<i32>; 4] {
        [stat::FIRE_RESIST, stat::COLD_RESIST, stat::LIGHTNING_RESIST, stat::POISON_RESIST].map(|id| self.stat(id).map(|v| v as i32))
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Byte fixtures in the layouts of the module note.
    use super::*;

    const PLAYER: u32 = 0x0000_0102;
    const OTHER_PLAYER: u32 = 0x0000_0203;
    const MERC: u32 = 0x0000_1A2B;

    fn assign(owner: u32, pet: u32, class: u16, name: u32) -> Vec<u8> {
        let mut f = vec![SRV_HIRELING_ASSIGN, PET_TYPE_HIREABLE];
        f.extend(class.to_le_bytes());
        f.extend(owner.to_le_bytes());
        f.extend(pet.to_le_bytes());
        f.extend(0x0000_0055u32.to_le_bytes());
        f.extend(name.to_le_bytes());
        f
    }

    fn update(added: bool, pet_type: u8, class: u16, owner: u32, pet: u32) -> Vec<u8> {
        let mut f = vec![SRV_PET_UPDATE, u8::from(added), pet_type];
        f.extend(class.to_le_bytes());
        f.extend(owner.to_le_bytes());
        f.extend(pet.to_le_bytes());
        f
    }

    fn stat(opcode: u8, unit: u32, id: u8, value: u32) -> Vec<u8> {
        let mut f = vec![opcode, id];
        f.extend(unit.to_le_bytes());
        match frame_len(opcode).unwrap() {
            7 => f.push(value as u8),
            8 => f.extend((value as u16).to_le_bytes()),
            _ => f.extend(value.to_le_bytes()),
        }
        f
    }

    fn feed(session: &mut PetSession, frame: &[u8]) {
        session.apply(&PetPacket::parse(frame).expect("fixture frame decodes"));
    }

    #[test]
    fn frames_have_the_wire_lengths_and_offsets() {
        for (op, len) in [(0x7A, 13), (0x7F, 10), (0x81, 20), (0x9B, 7), (0x9E, 7), (0x9F, 8), (0xA0, 10), (0xA1, 7), (0xA2, 8)] {
            assert_eq!(frame_len(op), Some(len), "opcode {op:#04x}");
        }
        assert_eq!(frame_len(0x80), None);
        let f = assign(PLAYER, MERC, 338, 1019);
        assert_eq!(f.len(), HIRELING_ASSIGN_LEN);
        assert_eq!(
            PetPacket::parse(&f),
            Some(PetPacket::Hireling(HirelingAssign { pet_type: 7, monster_class: 338, owner: PLAYER, pet: MERC, name_seed: 0x55, name_string: 1019 }))
        );
        assert_eq!(PetPacket::parse(&f[..19]), None, "short frame");
        let f = update(false, 0, 0, 0, MERC);
        assert_eq!(f.len(), PET_UPDATE_LEN);
        assert_eq!(PetPacket::parse(&f), Some(PetPacket::Update { added: false, pet_type: 0, monster_class: 0, owner: 0, pet: MERC }));
        let life = [0x7F, 0, 0x4B, 0, 0x2B, 0x1A, 0, 0, 0x28, 0];
        assert_eq!(PetPacket::parse(&life), Some(PetPacket::UnitLife { is_player: false, percent: 75, unit: MERC, level: 40 }));
        let death = [0x9B, 0xFB, 0x03, 0x10, 0x27, 0, 0];
        assert_eq!(PetPacket::parse(&death), Some(PetPacket::HirelingDied { name_string: 1019, revive_cost: 10_000 }));
        let s = stat(SRV_STAT_SET_DWORD, MERC, stat::EXPERIENCE, 0x0102_0304);
        assert_eq!(s, [0xA0, 13, 0x2B, 0x1A, 0, 0, 0x04, 0x03, 0x02, 0x01]);
        assert_eq!(PetPacket::parse(&s), Some(PetPacket::Stat { unit: MERC, stat: 13, value: 0x0102_0304, change: StatChange::Set }));
        assert_eq!(
            PetPacket::parse(&stat(SRV_STAT_ADD_WORD, MERC, 13, 300)),
            Some(PetPacket::Stat { unit: MERC, stat: 13, value: 300, change: StatChange::Add })
        );
        assert_eq!(PetPacket::parse(&[0x5B, 0, 0, 0, 0, 0, 0, 0]), None, "not a pet message");
    }

    #[test]
    fn only_the_local_players_single_hireling_is_taken() {
        let mut s = PetSession::new();
        feed(&mut s, &assign(OTHER_PLAYER, 0x99, 271, 3411));
        assert!(s.local_hireling(PLAYER).is_none(), "another player's hireling");
        feed(&mut s, &update(true, 3, 289, PLAYER, 0x77)); // a golem of the local player
        assert!(s.local_hireling(PLAYER).is_none(), "not a hireable pet");
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        let h = s.local_hireling(PLAYER).expect("local hireling");
        assert_eq!((h.entry.pet, h.entry.monster_class, h.entry.name), (MERC, 338, Some((0x55, 1019))));
        assert!(h.level().is_none() && h.life() == [None, None] && h.damage().is_none(), "no stat published yet");
        feed(&mut s, &assign(PLAYER, MERC + 1, 338, 1020));
        assert!(s.local_hireling(PLAYER).is_none(), "two hireable pets are ambiguous");
    }

    #[test]
    fn stats_set_add_and_derive_only_from_published_values() {
        let mut s = PetSession::new();
        // Stats queued on the unit can arrive before its assignment.
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 3));
        feed(&mut s, &assign(PLAYER, MERC, 271, 3411));
        feed(&mut s, &stat(SRV_STAT_ADD_BYTE, MERC, stat::EXPERIENCE, 50)); // no anchor: stays unknown
        assert_eq!(s.local_hireling(PLAYER).unwrap().experience(), None);
        for (op, id, v) in [
            (SRV_STAT_SET_WORD, stat::EXPERIENCE, 3600),
            (SRV_STAT_SET_WORD, stat::NEXT_EXPERIENCE, 8000), // 100 * 4^2 * 5
            (SRV_STAT_SET_DWORD, stat::HITPOINTS, 140 << 8),
            (SRV_STAT_SET_DWORD, stat::MAX_HITPOINTS, 160 << 8),
            (SRV_STAT_SET_BYTE, stat::STRENGTH, 35),
            (SRV_STAT_SET_BYTE, stat::DEXTERITY, 45),
            (SRV_STAT_SET_BYTE, stat::MIN_DAMAGE, 4),
            (SRV_STAT_SET_BYTE, stat::MAX_DAMAGE, 9),
            (SRV_STAT_SET_WORD, stat::DEFENSE, 300),
            (SRV_STAT_SET_BYTE, stat::FIRE_RESIST, 20),
            (SRV_STAT_SET_DWORD, stat::POISON_RESIST, (-10i32) as u32),
        ] {
            feed(&mut s, &stat(op, MERC, id, v));
        }
        feed(&mut s, &stat(SRV_STAT_ADD_WORD, MERC, stat::EXPERIENCE, 400));
        let h = s.local_hireling(PLAYER).unwrap();
        assert_eq!(h.level(), Some(3));
        assert_eq!(h.experience(), Some(4000));
        assert_eq!(h.experience_factor(), Some(100));
        assert_eq!(h.level_bounds(), Some([3600, 8000]), "100 * 3^2 * 4 .. 100 * 4^2 * 5");
        assert_eq!(h.life(), [Some(140), Some(160)]);
        assert_eq!((h.strength(), h.dexterity(), h.damage(), h.defense()), (Some(35), Some(45), Some([4, 9]), Some(300)));
        assert_eq!(h.resistances_sent(), [Some(20), None, None, Some(-10)]);
        feed(&mut s, &stat(SRV_STAT_SET_WORD, MERC, stat::NEXT_EXPERIENCE, 8001));
        let h = s.local_hireling(PLAYER).unwrap();
        assert_eq!(h.experience_factor(), None);
        assert_eq!(h.level_bounds(), None, "no lower bound");
        feed(&mut s, &stat(SRV_STAT_SET_DWORD, MERC, stat::EXPERIENCE, u32::MAX));
        feed(&mut s, &stat(SRV_STAT_ADD_BYTE, MERC, stat::EXPERIENCE, 1));
        assert_eq!(s.local_hireling(PLAYER).unwrap().experience(), None, "overflow makes it unknown");
    }

    #[test]
    fn removal_death_resurrection_and_a_new_session() {
        let mut s = PetSession::new();
        feed(&mut s, &assign(PLAYER, MERC, 359, 1100));
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 20));
        feed(&mut s, &[0x7F, 0, 50, 0, 0x2B, 0x1A, 0, 0, 1, 0]);
        assert_eq!(s.local_hireling(PLAYER).unwrap().life_percent, Some(50));
        // Death: 0x9B to the owner, then 0x7A add 0 with only the GUID.
        feed(&mut s, &[0x9B, 0x4C, 0x04, 0xE8, 0x03, 0, 0]);
        feed(&mut s, &update(false, 0, 0, 0, MERC));
        assert!(s.local_hireling(PLAYER).is_none());
        assert!(s.was_removed(MERC));
        assert_eq!(s.last_death(), Some(HirelingDeath { name_string: 1100, revive_cost: 1000 }));
        // Resurrection: 0x81 again, the stats are sent again.
        feed(&mut s, &assign(PLAYER, MERC, 359, 1100));
        let h = s.local_hireling(PLAYER).unwrap();
        assert!(h.level().is_none(), "removed stats do not come back by themselves");
        assert!(!s.was_removed(MERC));
        // A 0x7A add for an assigned pet keeps the name.
        feed(&mut s, &update(true, PET_TYPE_HIREABLE, 359, PLAYER, MERC));
        assert_eq!(s.local_hireling(PLAYER).unwrap().entry.name, Some((0x55, 1100)));
        // New game session.
        s.clear();
        assert!(s.local_hireling(PLAYER).is_none() && s.last_death().is_none() && !s.was_removed(MERC));
    }

    #[test]
    fn retired_guid_cannot_seed_the_next_assignment() {
        let mut s = PetSession::new();
        let set = [(SRV_STAT_SET_BYTE, stat::LEVEL, 254), (SRV_STAT_SET_WORD, stat::DEFENSE, 1024),
            (SRV_STAT_SET_DWORD, stat::EXPERIENCE, 0xD000_0000)];
        for (opcode, id, value) in set {
            feed(&mut s, &stat(opcode, MERC, id, value));
        }
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        for (_, id, value) in set {
            assert_eq!(s.local_hireling(PLAYER).unwrap().stat(id), Some(value));
        }

        feed(&mut s, &update(false, 0, 0, 0, MERC));
        for (opcode, id, value) in set {
            feed(&mut s, &stat(opcode, MERC, id, value));
        }
        feed(&mut s, &stat(SRV_STAT_ADD_BYTE, MERC, stat::EXPERIENCE, 1));
        assert!(!s.stats.contains_key(&MERC));

        // Expiring the short inspection/owner-fallback list cannot reopen the stat fence.
        for pet in 0..MAX_REMOVED as u32 {
            feed(&mut s, &update(false, 0, 0, 0, pet));
        }
        assert!(!s.was_removed(MERC));
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 40));
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019)); // same GUID/owner/class on resurrection
        for (_, id, _) in set {
            assert_eq!(s.local_hireling(PLAYER).unwrap().stat(id), None);
        }
        feed(&mut s, &stat(SRV_STAT_ADD_BYTE, MERC, stat::EXPERIENCE, 1));
        assert_eq!(s.local_hireling(PLAYER).unwrap().experience(), None);
        for (opcode, id, value) in set {
            feed(&mut s, &stat(opcode, MERC, id, value));
        }
        feed(&mut s, &stat(SRV_STAT_ADD_WORD, MERC, stat::EXPERIENCE, 273));
        assert_eq!(s.local_hireling(PLAYER).unwrap().experience(), Some(0xD000_0000 + 273));
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 2));
        assert_eq!(s.local_hireling(PLAYER).unwrap().level(), Some(2), "absolute byte replaces");
    }

    #[test]
    fn removing_an_unassigned_guid_discards_its_pending_values() {
        let mut s = PetSession::new();
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 98));
        feed(&mut s, &update(false, 0, 0, 0, MERC));
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 99));
        feed(&mut s, &update(true, PET_TYPE_HIREABLE, 338, OTHER_PLAYER, MERC));
        assert!(s.local_hireling(PLAYER).is_none());
        assert_eq!(s.local_hireling(OTHER_PLAYER).unwrap().level(), None);
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 14));
        assert_eq!(s.local_hireling(OTHER_PLAYER).unwrap().level(), Some(14));
    }

    #[test]
    fn changed_pet_identity_retires_values_and_duplicate_refresh_preserves_them() {
        let mut s = PetSession::new();
        feed(&mut s, &update(true, PET_TYPE_HIREABLE, 338, PLAYER, MERC));
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 18));
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        feed(&mut s, &update(true, PET_TYPE_HIREABLE, 338, PLAYER, MERC));
        assert_eq!(s.local_hireling(PLAYER).unwrap().level(), Some(18));
        assert_eq!(s.local_hireling(PLAYER).unwrap().entry.name, Some((0x55, 1019)));
        feed(&mut s, &[0x7F, 0, 50, 0, 0x2B, 0x1A, 0, 0, 1, 0]);

        feed(&mut s, &update(true, PET_TYPE_HIREABLE, 338, OTHER_PLAYER, MERC));
        let h = s.local_hireling(OTHER_PLAYER).unwrap();
        assert_eq!((h.entry.name, h.life_percent, h.level()), (None, None, None));
        assert!(s.local_hireling(PLAYER).is_none());
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 22));
        feed(&mut s, &assign(OTHER_PLAYER, MERC, 271, 3411));
        assert_eq!(s.local_hireling(OTHER_PLAYER).unwrap().level(), None, "class changed");
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 23));
        feed(&mut s, &assign(OTHER_PLAYER, MERC, 271, 3412));
        assert_eq!(s.local_hireling(OTHER_PLAYER).unwrap().level(), None, "seeded name changed");
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 24));
        feed(&mut s, &update(true, 3, 271, OTHER_PLAYER, MERC));
        assert!(!s.stats.contains_key(&MERC));
        assert!(s.local_hireling(OTHER_PLAYER).is_none());
    }

    #[test]
    fn retirement_history_limit_preserves_published_stats() {
        let mut s = PetSession::new();
        let unseen = 0xFFFFFFFF - 1;
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, unseen, stat::LEVEL, 73));
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        for i in 0..=MAX_STAT_RETIREMENTS as u32 {
            feed(&mut s, &update(false, 0, 0, 0, 0xFFFF_0000 + i));
        }
        assert!(s.assigned_stats_only && s.stat_retirements.is_empty());
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, 0xFFFF_0000, stat::LEVEL, 99));
        feed(&mut s, &assign(OTHER_PLAYER, 0xFFFF_0000, 338, 1019));
        assert_eq!(s.local_hireling(OTHER_PLAYER).unwrap().level(), None);
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 14));
        assert_eq!(s.local_hireling(PLAYER).unwrap().level(), Some(14));
        feed(&mut s, &assign(1234, unseen, 338, 1019));
        assert_eq!(s.local_hireling(1234).unwrap().level(), Some(73), "previous pending value can still bind");
        s.clear();
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 2));
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        assert_eq!(s.local_hireling(PLAYER).unwrap().level(), Some(2));
    }

    #[test]
    fn unit_count_is_bounded() {
        let mut s = PetSession::new();
        for unit in 0..MAX_UNITS as u32 {
            feed(&mut s, &stat(SRV_STAT_SET_BYTE, 1000 + unit, stat::LEVEL, 1));
        }
        feed(&mut s, &assign(PLAYER, MERC, 338, 1019));
        assert_eq!(s.dropped(), 1);
        assert!(s.local_hireling(PLAYER).is_none());
        feed(&mut s, &stat(SRV_STAT_SET_BYTE, 1000, stat::LEVEL, 2)); // a tracked unit still updates
        assert_eq!(s.dropped(), 1);
    }

    #[test]
    fn world_decoder_frames_the_messages_back_to_back() {
        use crate::d2gs::{decode_world, WorldEvent};
        let mut stream = assign(PLAYER, MERC, 338, 1019);
        stream.extend(stat(SRV_STAT_SET_BYTE, MERC, stat::LEVEL, 9));
        stream.extend(stat(SRV_STAT_ADD_WORD, MERC, stat::EXPERIENCE, 777));
        stream.extend(update(false, 0, 0, 0, MERC));
        stream.extend([0x7F, 0, 10, 0, 0x2B, 0x1A, 0, 0, 1, 0]);
        stream.extend([0x9B, 0xFB, 0x03, 0x10, 0x27, 0, 0]);
        let mut at = 0;
        let mut lengths = Vec::new();
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).expect("framed").expect("complete");
            assert!(matches!(event, WorldEvent::Pet(_)), "{event:?}");
            lengths.push(len);
            at += len;
        }
        assert_eq!(lengths, [20, 7, 8, 13, 10, 7]);
        assert!(decode_world(&stream[..19]).unwrap().is_none(), "incomplete 0x81 waits for more bytes");
    }
}
