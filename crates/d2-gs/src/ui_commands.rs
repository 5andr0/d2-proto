//! Ancillary gameplay UI commands of the 1.14d game server: spend stat points (character panel), drop gold
//! (gold button, only after the user confirmed an amount) and swap the Expansion weapon sets (swap tabs).
//! No network I/O here: root writes the encoded command on its `Session` stream and feeds the decoded server
//! updates back. Local values only change when the server publishes them.
//!
//! Server behaviour:
//! - Layouts:
//!   - 0x3A: opcode, u16 stat word; size 3;
//!   - 0x50: opcode, i32 unit GUID, i32 gold; size 9;
//!   - 0x60: opcode only; size 1;
//!   - server 0x19 (u8 gold, size 2) and 0x97 (opcode only, size 1).
//! - Dispatch: the server silently drops (returns 0) these three commands while the player's mode cannot be
//!   interrupted. A handler result of 3 or more is an abort, which a 1.14d realm game server ignores and keeps the client (1.10
//!   dropped it outside game type 3). Returns 1 and 2 are silent refusals.
//! - 0x3A (add stat point):
//!   - the size must be 3, else 3 (abort);
//!   - stat id = low byte of the stat word, count = high byte + 1; a stat id outside 0..15 or a count outside
//!     1..100 returns 3 (abort);
//!   - it spends one point count times and returns 2 (silent) on the first failure. Spending fails without unspent
//!     points (stat 4 at 0) and for every stat other than strength 0, energy 1, dexterity 2 and vitality 3. It
//!     moves one point from stat 4 (stat points) to the stat. Energy also adds `ManaPerMagic` to mana and max mana
//!     (8, 9). Vitality also adds `LifePerVitality` to life and max life (6, 7) and `StaminaPerVitality` to
//!     stamina and max stamina (10, 11), clamped to the maximum (charstats.txt values, shifted by 6).
//! - 0x50 (drop gold):
//!   - the size must be 9, else 3 (abort);
//!   - a busy player who trades with another player gets 3 (abort);
//!   - otherwise the server drops the gold, and a failure returns 3 (abort). It fails when the GUID is not the
//!     sender's own player unit or the amount exceeds the player's gold (stat 14) or the inventory gold limit
//!     (10000 x level, stat 12). Amount 0 succeeds without effect. Otherwise it drops a gold misc item (value capped
//!     at 2,000,000,000) at the player's coordinates, stores the player as its owner, and lowers the player's gold
//!     by the amount.
//! - 0x60 (swap weapons):
//!   - it requires size 1 and an Expansion game, else 3 (abort);
//!   - a player using a skill or dead is ignored (0);
//!   - otherwise the server swaps the weapon sets. If a hand item is not in equip mode, the swap reports status 1
//!     and the handler returns 3 (abort).
//!   The swap moves the right/left arm items to the switch slots and back. It flags each moved item with
//!   0x200000, which the server publishes as 0x9D item action 0x17 (weapon switch). It toggles the client's weapon
//!   switch, sends server 0x97, and requeues the switched left/right skill selections. Loading a character
//!   restores the switch from the save (bit 0) and sends 0x97 when it is set. So every 0x97 toggles the active
//!   set, starting from set I.
//! - Trade, the 0x50 abort condition: a player trades while the player's interact info names a live player unit,
//!   and any interact info makes the player busy. The interact info is set to the other player when the request
//!   phase starts: both players get server 0x77, the asker action 0 (ask to trade) and the asked player action 1
//!   (asked to trade). It stays set through actions 5 (accept trade), 6 (open trade), the no-room 9/10 and checkbox
//!   14/15 updates. It is reset with 12 (close trade, also sent to the other side when one player stops all
//!   interactions) or 13 (trade done). Stash 16/17 and cube 21 interact with an object or item, not a player, so
//!   they do not block a gold drop.
//! - Server stat packets: 0x1D / 0x1E / 0x1F send a stat id (identical to the itemstatcost.txt row) with a u8, u16
//!   or u32 value (`WorldEvent::Attribute`). 0x19 sends a gold gain below 255 as a u8 difference; any other gold
//!   change goes as stat 14.
//!
//! Assumed:
//! - The stat changes above reach the owning client as `WorldEvent::Attribute` updates; life, mana and stamina may
//!   arrive as 0x95 vitals instead.
//! - The dropped gold appears as a 0x9C ground item packet (the item owner's ground actions 0/2/3).
//!
//! Unknown:
//! - The amount the gold dialog shows when it opens, and its up/down step. This module never
//!   proposes an amount; the presenter shows what the installed dialog layout specifies.
//! - The player's own side of stopping all interactions (leaving the trade by dying, a portal or exit) gets
//!   no 0x77; the guard then keeps blocking gold drops until the next 12/13 or a new game. The town-only reset
//!   before any 0x77 needs no signal.
//! - Whether the swap tabs are hidden or only disabled in a classic (non-Expansion) game (the presenter decides
//!   from the installed layout).

#[cfg(feature = "client")]
use std::io::{self, Write};

/// Client opcodes.
pub const SPEND_STAT_POINTS: u8 = 0x3A;
pub const DROP_GOLD: u8 = 0x50;
pub const SWAP_WEAPON_SETS: u8 = 0x60;

/// Server packets this module needs that the world decoder does not know yet.
pub const SRV_GOLD_GAIN: u8 = 0x19;
pub const SRV_WEAPON_SWITCH: u8 = 0x97;
/// Server 0x77 (size 2): a trade/stash/cube window update.
pub const SRV_TRADE_UI: u8 = 0x77;

/// Whether a server 0x77 action starts or ends a player interaction (the 0x50 abort condition). `Some(true)`: the
/// interact info now names another player; `Some(false)`: reset; `None`: no change (stash, cube, unknown).
pub const fn trade_interaction(action: u8) -> Option<bool> {
    match action {
        0 | 1 | 5 | 6 | 9 | 10 | 14 | 15 => Some(true),
        12 | 13 => Some(false),
        _ => None,
    }
}

/// itemstatcost.txt rows (public table) used here. ValShift 0 for all of them.
pub mod stat {
    pub const STRENGTH: u8 = 0;
    pub const ENERGY: u8 = 1;
    pub const DEXTERITY: u8 = 2;
    pub const VITALITY: u8 = 3;
    pub const STAT_POINTS: u8 = 4;
    pub const LIFE: u8 = 6;
    pub const MAX_LIFE: u8 = 7;
    pub const MANA: u8 = 8;
    pub const MAX_MANA: u8 = 9;
    pub const STAMINA: u8 = 10;
    pub const MAX_STAMINA: u8 = 11;
    pub const LEVEL: u8 = 12;
    pub const GOLD: u8 = 14;
}

/// 0x9D item action: weapon switch.
pub const ITEM_ACTION_WEAPON_SWITCH: u8 = 0x17;

/// Inventory gold limit per character level.
pub const GOLD_LIMIT_PER_LEVEL: u32 = 10_000;

/// Client policy (same value as `item_commands::CONFIRM_TIMEOUT_MS`): a request that the server
/// ignores silently ends after this time and keeps the previous state.
pub const CONFIRM_TIMEOUT_MS: u64 = 2_000;

/// The four attributes the server's stat point spending accepts, with their stat ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpendableStat {
    Strength = 0,
    Energy = 1,
    Dexterity = 2,
    Vitality = 3,
}

impl SpendableStat {
    pub const fn stat_id(self) -> u8 {
        self as u8
    }
    pub const fn from_stat_id(id: u16) -> Option<Self> {
        Some(match id {
            0 => Self::Strength,
            1 => Self::Energy,
            2 => Self::Dexterity,
            3 => Self::Vitality,
            _ => return None,
        })
    }
}

/// Points to spend in one 0x3A command: 1..=100 (the handler's range).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointCount(u8);

impl PointCount {
    pub const ONE: Self = Self(1);
    pub const MAX: u8 = 100;
    pub const fn new(n: u32) -> Option<Self> {
        if n >= 1 && n <= Self::MAX as u32 { Some(Self(n as u8)) } else { None }
    }
    pub const fn get(self) -> u8 {
        self.0
    }
}

/// The Expansion weapon set the server has made active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveWeaponSet {
    /// Set I (right/left arm).
    First,
    /// Set II (the switch slots).
    Second,
}

impl ActiveWeaponSet {
    pub const fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCommand {
    /// 0x3A: move `count` unspent stat points to `stat`.
    SpendStatPoints { stat: SpendableStat, count: PointCount },
    /// 0x50: drop `amount` gold at the player's feet. `player` must be the local player's unit id.
    DropGold { player: u32, amount: u32 },
    /// 0x60: swap the Expansion weapon sets.
    SwapWeaponSets,
}

/// Exact sizes the server handlers accept.
pub const fn command_size(opcode: u8) -> Option<usize> {
    Some(match opcode {
        SPEND_STAT_POINTS => 3,
        DROP_GOLD => 9,
        SWAP_WEAPON_SETS => 1,
        _ => return None,
    })
}

impl UiCommand {
    pub fn opcode(&self) -> u8 {
        match self {
            Self::SpendStatPoints { .. } => SPEND_STAT_POINTS,
            Self::DropGold { .. } => DROP_GOLD,
            Self::SwapWeaponSets => SWAP_WEAPON_SETS,
        }
    }

    /// Wire bytes (little endian, exact handler size).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        let mut f = vec![self.opcode()];
        match *self {
            Self::SpendStatPoints { stat, count } => f.extend_from_slice(&[stat.stat_id(), count.get() - 1]),
            Self::DropGold { player, amount } => {
                f.extend_from_slice(&player.to_le_bytes());
                f.extend_from_slice(&amount.to_le_bytes());
            }
            Self::SwapWeaponSets => {}
        }
        debug_assert_eq!(Some(f.len()), command_size(f[0]));
        f
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Parses one command (fixtures). `None` for another opcode, a wrong size, a stat the server does not
    /// spend, a count outside 1..=100, or a gold amount above `i32::MAX` (negative on the wire).
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let op = *b.first()?;
        if command_size(op)? != b.len() {
            return None;
        }
        let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        Some(match op {
            SPEND_STAT_POINTS => {
                let stat = SpendableStat::from_stat_id(b[1].into())?;
                Self::SpendStatPoints { stat, count: PointCount::new(u32::from(b[2]) + 1)? }
            }
            DROP_GOLD if u(5) <= i32::MAX as u32 => Self::DropGold { player: u(1), amount: u(5) },
            SWAP_WEAPON_SETS => Self::SwapWeaponSets,
            _ => return None,
        })
    }

    /// What the server publishes when it carries out this command (see the module doc). Nothing at all
    /// arrives when it refuses silently, so the guard ends the request on its timeout.
    pub fn server_updates(&self) -> &'static [ServerUpdate] {
        use ServerUpdate as U;
        match self {
            Self::SpendStatPoints { stat: SpendableStat::Strength, .. } => &[U::Attribute(stat::STAT_POINTS), U::Attribute(stat::STRENGTH)],
            Self::SpendStatPoints { stat: SpendableStat::Dexterity, .. } => &[U::Attribute(stat::STAT_POINTS), U::Attribute(stat::DEXTERITY)],
            Self::SpendStatPoints { stat: SpendableStat::Energy, .. } => {
                &[U::Attribute(stat::STAT_POINTS), U::Attribute(stat::ENERGY), U::Attribute(stat::MANA), U::Attribute(stat::MAX_MANA)]
            }
            Self::SpendStatPoints { stat: SpendableStat::Vitality, .. } => &[
                U::Attribute(stat::STAT_POINTS),
                U::Attribute(stat::VITALITY),
                U::Attribute(stat::LIFE),
                U::Attribute(stat::MAX_LIFE),
                U::Attribute(stat::STAMINA),
                U::Attribute(stat::MAX_STAMINA),
            ],
            Self::DropGold { .. } => &[U::Attribute(stat::GOLD), U::GroundGoldItem],
            Self::SwapWeaponSets => &[U::WeaponSwitch, U::ItemAction(ITEM_ACTION_WEAPON_SWITCH), U::SkillSelected],
        }
    }
}

/// Authoritative server state that follows a carried-out command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerUpdate {
    /// `WorldEvent::Attribute` with this stat id for the local player.
    Attribute(u8),
    /// A 0x9C ground item packet for the dropped gold (the exact action is not known).
    GroundGoldItem,
    /// Server 0x97: the active weapon set toggled.
    WeaponSwitch,
    /// 0x9D with this item action for each moved hand item.
    ItemAction(u8),
    /// `WorldEvent::SkillSelected` for the switched left and right skills.
    SkillSelected,
}

/// Server packets for this module that `d2gs::decode_world` does not decode yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerUiPacket {
    /// 0x19: the player's gold rose by this amount (below 255).
    GoldGain(u8),
    /// 0x97: the active weapon set toggled.
    WeaponSwitch,
    /// 0x77: a trade/stash/cube window update with this action byte.
    TradeUi(u8),
}

impl ServerUiPacket {
    /// Recognises one packet at the start of `data`, with its length. `None` for another opcode or a
    /// truncated packet.
    #[cfg(feature = "client")]
    pub fn parse(data: &[u8]) -> Option<(Self, usize)> {
        match *data.first()? {
            SRV_GOLD_GAIN => Some((Self::GoldGain(*data.get(1)?), 2)),
            SRV_WEAPON_SWITCH => Some((Self::WeaponSwitch, 1)),
            SRV_TRADE_UI => Some((Self::TradeUi(*data.get(1)?), 2)),
            _ => None,
        }
    }
}

/// Why a command is not sent. Each one avoids a server refusal, and the abort cases avoid a disconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Another UI command still waits for its answer.
    AwaitingConfirmation,
    /// The local player id is not known yet (`WorldEvent::PlayerAssigned`). Abort otherwise.
    NoPlayer,
    /// The command names another unit than the local player. Abort otherwise.
    NotLocalPlayer,
    /// Unspent stat points not published yet (stat 4).
    StatPointsUnknown,
    /// The selected base attribute has not been published yet.
    SpendAttributeUnknown,
    /// The selected base attribute cannot represent the requested increase.
    SpendAttributeOverflow,
    /// The displayed offer predates the current owner, published values or spend attempt.
    StaleStatPointOffer,
    /// More points than the server has published. Silent refusal otherwise.
    NotEnoughStatPoints,
    /// Gold or level not published yet (stats 14 and 12).
    GoldUnknown,
    /// More than the published gold. Abort otherwise.
    NotEnoughGold,
    /// More than 10000 x level. Abort otherwise.
    OverGoldLimit,
    /// Amount 0: the server would do nothing, so nothing is sent.
    ZeroAmount,
    /// A trade with another player is open. Abort otherwise.
    Trading,
    /// The game flags have not arrived yet (D2GS 0x01 `expansion`).
    GameTypeUnknown,
    /// A classic game has no weapon swap. Abort otherwise.
    NotExpansion,
    /// An item command is moving a hand item. Abort otherwise (swap status 1).
    ItemTransferPending,
    /// The gold dialog is not open.
    DialogClosed,
    /// The user has not entered an amount.
    NoAmount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiOutcome {
    /// The server published the change.
    Confirmed,
    /// The deadline passed without a matching confirmation. State stays as published by the server.
    TimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiCompletion {
    pub command: UiCommand,
    pub outcome: UiOutcome,
}

/// Authority for one Character button, based on the displayed local player's server values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatPointOffer {
    player: u32,
    generation: u64,
    stat: SpendableStat,
    points: u32,
    value: u32,
}

impl StatPointOffer {
    /// Available unspent stat points confirmed by the server for this offer.
    pub const fn points(self) -> u32 {
        self.points
    }
    /// The attribute this offer spends on.
    pub const fn stat(self) -> SpendableStat {
        self.stat
    }
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
enum Confirmation {
    Spend { stat: SpendableStat, points: u32, value: u32 },
    GoldBelow(u32),
    WeaponSwitch,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
struct Pending {
    command: UiCommand,
    confirmation: Confirmation,
    deadline_ms: u64,
}

/// Server-published state needed to send the three commands safely, and the one pending request.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct UiCommandGuard {
    player: Option<u32>,
    expansion: Option<bool>,
    stat_points: Option<u32>,
    spend_attributes: [Option<u32>; 4],
    stat_offer_generation: u64,
    level: Option<u32>,
    gold: Option<u32>,
    weapon_set: Option<ActiveWeaponSet>,
    trading: bool,
    item_transfer_pending: bool,
    pending: Option<Pending>,
}

#[cfg(feature = "client")]
impl UiCommandGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// From `WorldEvent::PlayerAssigned` of the local player.
    pub fn set_player(&mut self, unit_id: u32) {
        if self.player.is_some_and(|previous| previous != unit_id) {
            self.stat_offer_generation = self.stat_offer_generation.wrapping_add(1);
            self.stat_points = None;
            self.spend_attributes = [None; 4];
            if self.pending.is_some_and(|p| matches!(p.confirmation, Confirmation::Spend { .. })) {
                self.pending = None;
            }
        }
        self.player = Some(unit_id);
    }
    /// The previous local hero's weapon set and in-flight swap no longer apply.
    pub fn retire_weapon_set(&mut self) {
        self.weapon_set = None;
        if self.pending() == Some(UiCommand::SwapWeaponSets) {
            self.pending = None;
        }
    }

    /// From the D2GS game flags (`d2gs::GameFlags::expansion`).
    pub fn set_expansion(&mut self, expansion: bool) {
        self.expansion = Some(expansion);
    }
    /// True while the server holds a player interaction (trade request or window). `on_server_packet` sets it from
    /// 0x77; this setter is for a trade window owner that tracks it otherwise.
    pub fn set_trading(&mut self, trading: bool) {
        self.trading = trading;
    }
    /// True while `item_commands::ItemInteraction` has a pending request.
    pub fn set_item_transfer_pending(&mut self, pending: bool) {
        self.item_transfer_pending = pending;
    }

    pub fn player(&self) -> Option<u32> {
        self.player
    }
    pub fn stat_points(&self) -> Option<u32> {
        self.stat_points
    }
    pub fn gold(&self) -> Option<u32> {
        self.gold
    }
    /// The largest amount the server accepts now: min(gold, 10000 x level). None until both are known.
    pub fn max_gold_drop(&self) -> Option<u32> {
        Some(self.gold?.min(self.level?.saturating_mul(GOLD_LIMIT_PER_LEVEL)))
    }
    /// The active set as published by the server; None before the join finished.
    pub fn weapon_set(&self) -> Option<ActiveWeaponSet> {
        self.weapon_set
    }
    pub fn pending(&self) -> Option<UiCommand> {
        self.pending.map(|p| p.command)
    }

    /// Checks `command` against the published state. On `Ok` the caller must send exactly the returned
    /// command now (`UiCommand::write`); the guard then waits for the server's answer.
    pub fn request(&mut self, command: UiCommand, now_ms: u64) -> Result<UiCommand, Refusal> {
        if self.pending.is_some() {
            return Err(Refusal::AwaitingConfirmation);
        }
        let confirmation = match command {
            UiCommand::SpendStatPoints { stat, count } => {
                let baseline = self.stat_point_baseline(stat, count)?;
                // A timed-out or failed write can return with the same published values.
                self.stat_offer_generation = self.stat_offer_generation.wrapping_add(1);
                let count = u32::from(count.get());
                Confirmation::Spend { stat, points: baseline.points - count, value: baseline.value + count }
            }
            UiCommand::DropGold { player, amount } => {
                if self.player.ok_or(Refusal::NoPlayer)? != player {
                    return Err(Refusal::NotLocalPlayer);
                }
                if self.trading {
                    return Err(Refusal::Trading);
                }
                let gold = self.gold.ok_or(Refusal::GoldUnknown)?;
                let level = self.level.ok_or(Refusal::GoldUnknown)?;
                if amount == 0 {
                    return Err(Refusal::ZeroAmount);
                }
                if amount > gold {
                    return Err(Refusal::NotEnoughGold);
                }
                if amount > level.saturating_mul(GOLD_LIMIT_PER_LEVEL) {
                    return Err(Refusal::OverGoldLimit);
                }
                Confirmation::GoldBelow(gold)
            }
            UiCommand::SwapWeaponSets => {
                if !self.expansion.ok_or(Refusal::GameTypeUnknown)? {
                    return Err(Refusal::NotExpansion);
                }
                if self.item_transfer_pending {
                    return Err(Refusal::ItemTransferPending);
                }
                Confirmation::WeaponSwitch
            }
        };
        self.pending = Some(Pending { command, confirmation, deadline_ms: now_ms.saturating_add(CONFIRM_TIMEOUT_MS) });
        Ok(command)
    }

    fn stat_point_baseline(&self, stat: SpendableStat, count: PointCount) -> Result<StatPointOffer, Refusal> {
        let player = self.player.ok_or(Refusal::NoPlayer)?;
        let points = self.stat_points.ok_or(Refusal::StatPointsUnknown)?;
        let count = u32::from(count.get());
        if points < count {
            return Err(Refusal::NotEnoughStatPoints);
        }
        let value = self.spend_attributes[usize::from(stat.stat_id())].ok_or(Refusal::SpendAttributeUnknown)?;
        value.checked_add(count).ok_or(Refusal::SpendAttributeOverflow)?;
        Ok(StatPointOffer { player, generation: self.stat_offer_generation, stat, points, value })
    }

    /// Current one-point offers in wire stat order (strength, energy, dexterity, vitality).
    pub fn stat_point_offers(&self) -> [Option<StatPointOffer>; 4] {
        if self.pending.is_some() {
            return [None; 4];
        }
        [SpendableStat::Strength, SpendableStat::Energy, SpendableStat::Dexterity, SpendableStat::Vitality]
            .map(|stat| self.stat_point_baseline(stat, PointCount::ONE).ok())
    }

    /// Dispatches a connected Character click only against the owner and values that offered it.
    pub fn spend_offered_stat_point(&mut self, offer: StatPointOffer, now_ms: u64) -> Result<UiCommand, Refusal> {
        self.spend_offered_stat_points(offer, PointCount::ONE, now_ms)
    }

    /// Spends `count` stat points (e.g. `Shift+Click` up to +5) against a verified offer.
    pub fn spend_offered_stat_points(
        &mut self,
        offer: StatPointOffer,
        count: PointCount,
        now_ms: u64,
    ) -> Result<UiCommand, Refusal> {
        if self.pending.is_some() {
            return Err(Refusal::AwaitingConfirmation);
        }
        if self.stat_point_baseline(offer.stat, count).ok() != Some(offer) {
            return Err(Refusal::StaleStatPointOffer);
        }
        self.request(UiCommand::SpendStatPoints { stat: offer.stat, count }, now_ms)
    }

    /// Spend one point on `stat` (one click on a level-up button).
    pub fn spend_stat_point(&mut self, stat: SpendableStat, now_ms: u64) -> Result<UiCommand, Refusal> {
        self.request(UiCommand::SpendStatPoints { stat, count: PointCount::ONE }, now_ms)
    }

    /// A swap tab click: `Ok(None)` when `target` is already the published active set (nothing to send).
    pub fn swap_to(&mut self, target: ActiveWeaponSet, now_ms: u64) -> Result<Option<UiCommand>, Refusal> {
        if self.weapon_set == Some(target) {
            return Ok(None);
        }
        self.request(UiCommand::SwapWeaponSets, now_ms).map(Some)
    }

    /// Feed every `WorldEvent::Attribute` of the local player (`raw` unshifted).
    pub fn on_attribute(&mut self, id: u8, raw: u32) -> Option<UiCompletion> {
        match id {
            stat::STAT_POINTS => {
                self.stat_points = Some(raw);
                self.complete_stat_spend()
            }
            stat::GOLD => {
                self.gold = Some(raw);
                self.complete_if(|p| matches!(p.confirmation, Confirmation::GoldBelow(gold) if raw < gold))
            }
            stat::LEVEL => {
                self.level = Some(raw);
                None
            }
            _ => {
                let stat = SpendableStat::from_stat_id(id.into())?;
                self.spend_attributes[usize::from(stat.stat_id())] = Some(raw);
                self.complete_stat_spend()
            }
        }
    }

    fn complete_stat_spend(&mut self) -> Option<UiCompletion> {
        let Confirmation::Spend { stat, points, value } = self.pending?.confirmation else {
            return None;
        };
        let complete = self.stat_points == Some(points) && self.spend_attributes[usize::from(stat.stat_id())] == Some(value);
        self.complete_if(|_| complete)
    }

    /// True while a 0x77 trade request or window holds a player interaction.
    pub fn trading(&self) -> bool {
        self.trading
    }

    /// Feed `ServerUiPacket`s (0x19 gold gain, 0x97 weapon switch, 0x77 trade updates).
    pub fn on_server_packet(&mut self, packet: ServerUiPacket) -> Option<UiCompletion> {
        match packet {
            ServerUiPacket::GoldGain(diff) => {
                self.gold = self.gold.map(|g| g.saturating_add(diff.into()));
                None
            }
            ServerUiPacket::WeaponSwitch => {
                // Before the join finished this is the restored switch (set II); afterwards each one toggles.
                self.weapon_set = Some(self.weapon_set.map_or(ActiveWeaponSet::Second, ActiveWeaponSet::other));
                self.complete_if(|p| matches!(p.confirmation, Confirmation::WeaponSwitch))
            }
            ServerUiPacket::TradeUi(action) => {
                if let Some(trading) = trade_interaction(action) {
                    self.trading = trading;
                }
                None
            }
        }
    }

    /// Feed `WorldEvent::LoadComplete`: without a 0x97 at load, set I is active.
    pub fn on_load_complete(&mut self) {
        self.weapon_set.get_or_insert(ActiveWeaponSet::First);
    }

    /// Call once per frame. Ends a request the server never answered.
    pub fn tick(&mut self, now_ms: u64) -> Option<UiCompletion> {
        self.complete_if(|p| now_ms >= p.deadline_ms).map(|c| UiCompletion { outcome: UiOutcome::TimedOut, ..c })
    }

    /// Ends the pending request without an answer (the command could not be written).
    pub fn cancel(&mut self) -> Option<UiCommand> {
        self.pending.take().map(|p| p.command)
    }

    fn complete_if(&mut self, done: impl FnOnce(&Pending) -> bool) -> Option<UiCompletion> {
        let p = self.pending.filter(done)?;
        self.pending = None;
        Some(UiCompletion { command: p.command, outcome: UiOutcome::Confirmed })
    }
}

/// The gold drop dialog's state. Opening it sends nothing and proposes no amount; only an explicit confirm
/// with an amount the user entered produces a command.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct GoldDropDialog {
    open: bool,
    amount: Option<u32>,
}

#[cfg(feature = "client")]
impl GoldDropDialog {
    /// The gold button (`presentation::Action::DropGold`).
    pub fn open(&mut self) {
        self.open = true;
        self.amount = None;
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    /// The amount the user entered; None until they enter one.
    pub fn amount(&self) -> Option<u32> {
        self.amount
    }
    /// User input (typed digits or the dialog's arrows). Clamped to what the server accepts when known, so
    /// the field never holds an amount that would disconnect.
    pub fn set_amount(&mut self, amount: u32, guard: &UiCommandGuard) {
        if self.open {
            self.amount = Some(guard.max_gold_drop().map_or(amount, |max| amount.min(max)));
        }
    }
    pub fn cancel(&mut self) {
        self.open = false;
        self.amount = None;
    }

    /// The dialog's confirm button. `Ok(Some(command))`: send it now; the dialog closes. `Ok(None)`: amount 0,
    /// the dialog closes and nothing is sent. `Err`: nothing is sent and the dialog stays open.
    pub fn confirm(&mut self, guard: &mut UiCommandGuard, now_ms: u64) -> Result<Option<UiCommand>, Refusal> {
        if !self.open {
            return Err(Refusal::DialogClosed);
        }
        let amount = self.amount.ok_or(Refusal::NoAmount)?;
        let player = guard.player().ok_or(Refusal::NoPlayer)?;
        match guard.request(UiCommand::DropGold { player, amount }, now_ms) {
            Ok(command) => {
                self.cancel();
                Ok(Some(command))
            }
            Err(Refusal::ZeroAmount) => {
                self.cancel();
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    fn joined() -> UiCommandGuard {
        let mut g = UiCommandGuard::new();
        g.set_player(0x0102_0304);
        g.set_expansion(true);
        g.on_attribute(stat::LEVEL, 3);
        g.on_attribute(stat::GOLD, 50_000);
        g.on_attribute(stat::STAT_POINTS, 5);
        g.on_attribute(stat::STRENGTH, 25);
        g.on_load_complete();
        g
    }

    #[test]
    fn fixture_bytes_and_round_trip() {
        let spend_str = UiCommand::SpendStatPoints { stat: SpendableStat::Strength, count: PointCount::ONE };
        let spend_vit5 = UiCommand::SpendStatPoints { stat: SpendableStat::Vitality, count: PointCount::new(5).unwrap() };
        let spend_eng100 = UiCommand::SpendStatPoints { stat: SpendableStat::Energy, count: PointCount::new(100).unwrap() };
        let drop = UiCommand::DropGold { player: 0x0102_0304, amount: 12_345 };
        let fixtures: [(UiCommand, &[u8]); 5] = [
            (spend_str, &[0x3A, 0x00, 0x00]),
            (spend_vit5, &[0x3A, 0x03, 0x04]),
            (spend_eng100, &[0x3A, 0x01, 0x63]),
            (drop, &[0x50, 0x04, 0x03, 0x02, 0x01, 0x39, 0x30, 0x00, 0x00]),
            (UiCommand::SwapWeaponSets, &[0x60]),
        ];
        for (command, bytes) in fixtures {
            assert_eq!(command.encode(), bytes, "{command:?}");
            assert_eq!(Some(bytes.len()), command_size(command.opcode()));
            assert_eq!(UiCommand::decode(bytes), Some(command));
            let mut written = Vec::new();
            command.write(&mut written).unwrap();
            assert_eq!(written, bytes);
        }
        assert_eq!(SpendableStat::Dexterity.stat_id(), 2);
    }

    #[test]
    fn decode_rejects_what_the_server_refuses() {
        for bad in [
            &[0x3A, 0x04, 0x00][..],                          // stat points: never spendable (silent 2)
            &[0x3A, 0x10, 0x00],                              // stat 16: abort
            &[0x3A, 0x00, 0x64],                              // count 101: abort
            &[0x3A, 0x00],                                    // size: abort
            &[0x50, 4, 3, 2, 1, 0, 0, 0, 0x80],               // negative gold
            &[0x50, 4, 3, 2, 1, 0, 0, 0],                     // size
            &[0x60, 0x00],                                    // size
            &[0x3B, 0x00, 0x00],                              // another command
            &[],
        ] {
            assert_eq!(UiCommand::decode(bad), None, "{bad:02X?}");
        }
        assert_eq!(PointCount::new(0), None);
        assert_eq!(PointCount::new(101), None);
        assert_eq!(command_size(0x3B), None);
    }

    #[test]
    fn stat_spend_waits_for_the_server() {
        let mut g = UiCommandGuard::new();
        assert_eq!(g.spend_stat_point(SpendableStat::Energy, 0), Err(Refusal::NoPlayer));
        g.set_player(1);
        assert_eq!(g.spend_stat_point(SpendableStat::Energy, 0), Err(Refusal::StatPointsUnknown));
        g.on_attribute(stat::STAT_POINTS, 1);
        assert_eq!(g.spend_stat_point(SpendableStat::Energy, 0), Err(Refusal::SpendAttributeUnknown));
        g.on_attribute(stat::ENERGY, 25);
        let two = UiCommand::SpendStatPoints { stat: SpendableStat::Energy, count: PointCount::new(2).unwrap() };
        assert_eq!(g.request(two, 0), Err(Refusal::NotEnoughStatPoints));
        let sent = g.spend_stat_point(SpendableStat::Energy, 10).unwrap();
        assert_eq!(sent.encode(), [0x3A, 0x01, 0x00]);
        assert_eq!(g.spend_stat_point(SpendableStat::Energy, 11), Err(Refusal::AwaitingConfirmation));
        assert_eq!(g.stat_points(), Some(1), "no local change before the server answers");
        assert_eq!(g.on_attribute(stat::ENERGY, 26), None);
        assert_eq!(g.on_attribute(stat::STAT_POINTS, 0), Some(UiCompletion { command: sent, outcome: UiOutcome::Confirmed }));
        assert_eq!(g.stat_points(), Some(0));
        assert!(sent.server_updates().contains(&ServerUpdate::Attribute(stat::MAX_MANA)));
    }

    #[test]
    fn stat_spend_balance_first_waits_for_the_selected_attribute() {
        let mut g = joined();
        let offer = g.stat_point_offers()[usize::from(stat::STRENGTH)].unwrap();
        let sent = g.spend_offered_stat_point(offer, 10).unwrap();
        assert_eq!(sent.encode(), [0x3A, stat::STRENGTH, 0]);
        assert_eq!(g.stat_point_offers(), [None; 4]);
        assert_eq!(g.on_attribute(stat::STAT_POINTS, 4), None);
        assert_eq!(g.on_attribute(stat::DEXTERITY, 26), None);
        assert_eq!(g.on_attribute(stat::STRENGTH, 25), None);
        assert_eq!(g.spend_offered_stat_point(offer, 11), Err(Refusal::AwaitingConfirmation));
        assert_eq!(g.on_attribute(stat::STRENGTH, 26), Some(UiCompletion { command: sent, outcome: UiOutcome::Confirmed }));
        assert_eq!(g.spend_offered_stat_point(offer, 12), Err(Refusal::StaleStatPointOffer));
        assert_ne!(g.stat_point_offers()[usize::from(stat::STRENGTH)], Some(offer));
    }

    #[test]
    fn stat_spend_partial_or_unrelated_change_times_out_at_published_values() {
        let mut g = joined();
        let sent = g.request(UiCommand::SpendStatPoints {
            stat: SpendableStat::Strength,
            count: PointCount::new(2).unwrap(),
        }, 0).unwrap();
        assert_eq!(sent.encode(), [0x3A, stat::STRENGTH, 1]);
        assert_eq!(g.on_attribute(stat::STRENGTH, 26), None);
        assert_eq!(g.on_attribute(stat::STAT_POINTS, 3), None);
        assert_eq!(g.on_attribute(stat::STRENGTH, 28), None);
        assert_eq!(g.tick(CONFIRM_TIMEOUT_MS), Some(UiCompletion { command: sent, outcome: UiOutcome::TimedOut }));
        assert_eq!(g.stat_points(), Some(3));
        assert_eq!(g.stat_point_offers()[0].unwrap().value, 28);
        assert_eq!(g.on_attribute(stat::STRENGTH, 27), None);
    }

    #[test]
    fn stat_spend_offers_follow_the_local_owner() {
        let mut g = joined();
        assert_eq!(g.stat_point_offers().map(|offer| offer.is_some()), [true, false, false, false]);
        let original = g.stat_point_offers()[0].unwrap();
        g.set_player(original.player);
        assert_eq!(g.stat_point_offers()[0], Some(original));
        g.spend_offered_stat_point(original, 10).unwrap();
        g.set_player(2);
        assert_eq!(g.pending(), None);
        assert_eq!(g.stat_point_offers(), [None; 4]);
        assert_eq!(g.gold(), Some(50_000));
        assert_eq!(g.on_attribute(stat::STAT_POINTS, 5), None);
        assert_eq!(g.on_attribute(stat::STRENGTH, 25), None);
        assert_eq!(g.spend_offered_stat_point(original, 11), Err(Refusal::StaleStatPointOffer));
        assert_eq!(g.stat_point_offers()[0].unwrap().player, 2);
        g.on_attribute(stat::STRENGTH, u32::MAX);
        assert_eq!(g.spend_stat_point(SpendableStat::Strength, 12), Err(Refusal::SpendAttributeOverflow));
        assert_eq!(g.stat_point_offers(), [None; 4]);
    }

    #[test]
    fn a_refusal_or_failed_write_requires_a_new_offer_even_at_identical_values() {
        let mut g = joined();
        let first = g.stat_point_offers()[0].unwrap();
        let send = g.spend_offered_stat_point(first, 0).unwrap();
        assert_eq!(g.tick(CONFIRM_TIMEOUT_MS), Some(UiCompletion { command: send, outcome: UiOutcome::TimedOut }));
        assert_eq!(g.spend_offered_stat_point(first, CONFIRM_TIMEOUT_MS), Err(Refusal::StaleStatPointOffer));
        let retry = g.stat_point_offers()[0].unwrap();
        assert_eq!(g.spend_offered_stat_point(retry, CONFIRM_TIMEOUT_MS).unwrap(), send);
        assert_eq!(g.cancel(), Some(send));
        assert_eq!(g.spend_offered_stat_point(retry, CONFIRM_TIMEOUT_MS), Err(Refusal::StaleStatPointOffer));
        assert_eq!(g.stat_points(), Some(5));
        assert_eq!(g.stat_point_offers()[0].unwrap().value, 25);
    }

    #[test]
    fn silent_refusal_times_out() {
        let mut g = joined();
        let sent = g.spend_stat_point(SpendableStat::Strength, 100).unwrap();
        assert_eq!(g.tick(100 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(g.tick(100 + CONFIRM_TIMEOUT_MS), Some(UiCompletion { command: sent, outcome: UiOutcome::TimedOut }));
        assert_eq!(g.stat_points(), Some(5));
        assert_eq!(g.pending(), None);
    }

    #[test]
    fn gold_dialog_never_drops_on_open() {
        let mut g = joined();
        let mut d = GoldDropDialog::default();
        assert_eq!(d.confirm(&mut g, 0), Err(Refusal::DialogClosed));
        d.open();
        assert!(d.is_open());
        assert_eq!(d.amount(), None, "no amount is proposed");
        assert_eq!(g.pending(), None, "opening sends nothing");
        assert_eq!(d.confirm(&mut g, 0), Err(Refusal::NoAmount));
        assert!(d.is_open());
        d.set_amount(0, &g);
        assert_eq!(d.confirm(&mut g, 0), Ok(None));
        assert!(!d.is_open());
        assert_eq!(g.pending(), None);
    }

    #[test]
    fn gold_dialog_confirm_uses_the_local_player_and_limits() {
        let mut g = joined();
        let mut d = GoldDropDialog::default();
        d.open();
        d.set_amount(1_000_000, &g);
        assert_eq!(d.amount(), Some(30_000), "clamped to 10000 x level 3");
        let sent = d.confirm(&mut g, 5).unwrap().unwrap();
        assert_eq!(sent, UiCommand::DropGold { player: 0x0102_0304, amount: 30_000 });
        assert_eq!(sent.encode(), [0x50, 0x04, 0x03, 0x02, 0x01, 0x30, 0x75, 0x00, 0x00]);
        assert!(!d.is_open());
        assert_eq!(g.gold(), Some(50_000), "no local change before the server answers");
        assert_eq!(g.on_attribute(stat::GOLD, 20_000), Some(UiCompletion { command: sent, outcome: UiOutcome::Confirmed }));

        // Unguarded requests that would disconnect.
        let mut g = joined();
        assert_eq!(g.request(UiCommand::DropGold { player: 7, amount: 1 }, 0), Err(Refusal::NotLocalPlayer));
        assert_eq!(g.request(UiCommand::DropGold { player: 0x0102_0304, amount: 50_001 }, 0), Err(Refusal::NotEnoughGold));
        assert_eq!(g.request(UiCommand::DropGold { player: 0x0102_0304, amount: 30_001 }, 0), Err(Refusal::OverGoldLimit));
        g.set_trading(true);
        assert_eq!(g.request(UiCommand::DropGold { player: 0x0102_0304, amount: 1 }, 0), Err(Refusal::Trading));
        let mut fresh = UiCommandGuard::new();
        let mut d = GoldDropDialog::default();
        d.open();
        d.set_amount(10, &fresh);
        assert_eq!(d.confirm(&mut fresh, 0), Err(Refusal::NoPlayer));
        fresh.set_player(1);
        assert_eq!(d.confirm(&mut fresh, 0), Err(Refusal::GoldUnknown));
        assert!(d.is_open(), "a refused confirm keeps the dialog open");
    }

    #[test]
    fn weapon_swap_follows_server_0x97() {
        let mut g = UiCommandGuard::new();
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 0), Err(Refusal::GameTypeUnknown));
        g.set_expansion(false);
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 0), Err(Refusal::NotExpansion));

        let mut g = joined();
        assert_eq!(g.weapon_set(), Some(ActiveWeaponSet::First));
        assert_eq!(g.swap_to(ActiveWeaponSet::First, 0), Ok(None), "same set: nothing sent");
        g.set_item_transfer_pending(true);
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 0), Err(Refusal::ItemTransferPending));
        g.set_item_transfer_pending(false);
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 0), Ok(Some(UiCommand::SwapWeaponSets)));
        assert_eq!(g.weapon_set(), Some(ActiveWeaponSet::First), "no local toggle before 0x97");
        let (packet, len) = ServerUiPacket::parse(&[0x97, 0xAA]).unwrap();
        assert_eq!(len, 1);
        assert_eq!(g.on_server_packet(packet), Some(UiCompletion { command: UiCommand::SwapWeaponSets, outcome: UiOutcome::Confirmed }));
        assert_eq!(g.weapon_set(), Some(ActiveWeaponSet::Second));
    }

    #[test]
    fn restored_switch_at_load_in_either_order() {
        let mut before = UiCommandGuard::new();
        before.on_server_packet(ServerUiPacket::WeaponSwitch);
        before.on_load_complete();
        let mut after = UiCommandGuard::new();
        after.on_load_complete();
        after.on_server_packet(ServerUiPacket::WeaponSwitch);
        assert_eq!(before.weapon_set(), Some(ActiveWeaponSet::Second));
        assert_eq!(after.weapon_set(), Some(ActiveWeaponSet::Second));
    }

    #[test]
    fn server_ui_packets() {
        assert_eq!(ServerUiPacket::parse(&[0x19, 0x2A, 0x00]), Some((ServerUiPacket::GoldGain(42), 2)));
        assert_eq!(ServerUiPacket::parse(&[0x19]), None);
        assert_eq!(ServerUiPacket::parse(&[0x1D, 0x0E, 0x01]), None);
        let mut g = joined();
        g.on_server_packet(ServerUiPacket::GoldGain(42));
        assert_eq!(g.gold(), Some(50_042));
        assert_eq!(ServerUiPacket::parse(&[0x77, 6, 0x97]), Some((ServerUiPacket::TradeUi(6), 2)));
        assert_eq!(ServerUiPacket::parse(&[0x77]), None);
    }

    #[test]
    fn trade_updates_block_gold_drops() {
        let mut g = joined();
        let drop = UiCommand::DropGold { player: 0x0102_0304, amount: 10 };
        for (action, trading) in [(1, true), (12, false), (0, true), (6, true), (16, true), (13, false), (16, false), (21, false)] {
            g.on_server_packet(ServerUiPacket::TradeUi(action));
            assert_eq!(g.trading(), trading, "after 0x77 {action}");
            let sent = g.request(drop, 0);
            assert_eq!(sent.is_err(), trading, "after 0x77 {action}");
            g.cancel();
        }
        assert_eq!(trade_interaction(17), None);
    }

    #[test]
    fn unanswered_gold_drop_times_out_and_a_new_drop_is_allowed() {
        // The server answers a 0x50 only with the gold stat; a silent refusal sends nothing.
        let mut g = joined();
        let drop = UiCommand::DropGold { player: 0x0102_0304, amount: 100 };
        assert_eq!(g.request(drop, 1_000), Ok(drop));
        assert_eq!(g.pending(), Some(drop));
        // One request at a time, whatever its kind.
        assert_eq!(g.request(UiCommand::DropGold { player: 0x0102_0304, amount: 50 }, 1_010), Err(Refusal::AwaitingConfirmation));
        assert_eq!(g.spend_stat_point(SpendableStat::Strength, 1_010), Err(Refusal::AwaitingConfirmation));
        // An unchanged gold value is no answer.
        assert_eq!(g.on_attribute(stat::GOLD, 50_000), None);
        assert_eq!(g.tick(1_000 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(g.pending(), Some(drop));
        assert_eq!(g.tick(1_000 + CONFIRM_TIMEOUT_MS), Some(UiCompletion { command: drop, outcome: UiOutcome::TimedOut }));
        assert_eq!((g.pending(), g.gold()), (None, Some(50_000)), "cleared, no local change");
        assert_eq!(g.tick(1_000 + 2 * CONFIRM_TIMEOUT_MS), None, "ends once");
        // The next drop is allowed and confirmed by the server's lower gold.
        let again = UiCommand::DropGold { player: 0x0102_0304, amount: 50 };
        assert_eq!(g.request(again, 4_000), Ok(again));
        assert_eq!(g.on_attribute(stat::GOLD, 49_950), Some(UiCompletion { command: again, outcome: UiOutcome::Confirmed }));
        assert_eq!(g.pending(), None);
    }

    #[test]
    fn unanswered_weapon_swap_times_out_keeps_the_set_and_allows_a_new_swap() {
        // Only the server's 0x97 confirms a 0x60; without it the guard ends the request at its deadline.
        let mut g = joined();
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 0), Ok(Some(UiCommand::SwapWeaponSets)));
        assert_eq!(g.pending(), Some(UiCommand::SwapWeaponSets));
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 10), Err(Refusal::AwaitingConfirmation));
        assert_eq!(g.swap_to(ActiveWeaponSet::First, 10), Ok(None), "the published set: nothing to send");
        assert_eq!(g.request(UiCommand::DropGold { player: 0x0102_0304, amount: 1 }, 10), Err(Refusal::AwaitingConfirmation));
        assert_eq!(g.tick(CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(g.tick(CONFIRM_TIMEOUT_MS), Some(UiCompletion { command: UiCommand::SwapWeaponSets, outcome: UiOutcome::TimedOut }));
        assert_eq!((g.pending(), g.weapon_set()), (None, Some(ActiveWeaponSet::First)), "cleared, no local toggle");
        // The next swap is allowed and confirmed by 0x97.
        assert_eq!(g.swap_to(ActiveWeaponSet::Second, 3_000), Ok(Some(UiCommand::SwapWeaponSets)));
        assert_eq!(g.on_server_packet(ServerUiPacket::WeaponSwitch), Some(UiCompletion { command: UiCommand::SwapWeaponSets, outcome: UiOutcome::Confirmed }));
        assert_eq!((g.pending(), g.weapon_set()), (None, Some(ActiveWeaponSet::Second)));
    }

    #[test]
    fn shift_click_spends_up_to_five_stat_points() {
        let mut g = joined();
        g.on_attribute(stat::STAT_POINTS, 8);
        g.on_attribute(stat::VITALITY, 25);
        let offer = g.stat_point_offers()[usize::from(stat::VITALITY)].expect("vitality offer");
        let five = PointCount::new(5).unwrap();
        let cmd = g.spend_offered_stat_points(offer, five, 100).expect("spend 5");
        assert_eq!(cmd.encode(), [0x3A, stat::VITALITY, 4]);
        // Server confirms -5 stat points and +5 vitality.
        assert_eq!(g.on_attribute(stat::STAT_POINTS, 3), None);
        assert_eq!(
            g.on_attribute(stat::VITALITY, 30),
            Some(UiCompletion { command: cmd, outcome: UiOutcome::Confirmed })
        );
        // With 3 points remaining, asking for 5 is refused while asking for min(5, 3) = 3 succeeds.
        let offer2 = g.stat_point_offers()[usize::from(stat::VITALITY)].expect("vitality offer 2");
        assert_eq!(g.spend_offered_stat_points(offer2, five, 200), Err(Refusal::StaleStatPointOffer));
        let three = PointCount::new(3).unwrap();
        let cmd2 = g.spend_offered_stat_points(offer2, three, 200).expect("spend 3");
        assert_eq!(cmd2.encode(), [0x3A, stat::VITALITY, 2]);
    }
}
