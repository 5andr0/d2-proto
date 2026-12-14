//! The personal stash commands of the game server: operate the stash object (open), close, withdraw gold
//! and deposit gold. These are only the normal player interactions of the server; item moves into and out
//! of the stash (0x19 / 0x18 page 4) belong to `item_commands`. No network I/O happens here. The caller writes the
//! returned command on its `Session` stream and feeds the server's updates back. The server decides every
//! outcome. Local state changes only when the server publishes it, except the close, which has no answer (see
//! below).
//!
//! Server behaviour:
//! - Layouts:
//!   - 0x13 (size 9): opcode, u32 unit type, u32 unit GUID.
//!   - 0x4F (size 7): opcode, u16 button id, then 2 x u16 parameters.
//!   - Stash button ids: close stash 18, withdraw 19, deposit 20.
//! - Dispatch: 0x13 and 0x4F are dropped silently (return 0) while the player's mode cannot be interrupted.
//! - 0x13 (interact with a unit):
//!   - size 9, else 3 (abort); a unit type of 6 or more returns 2;
//!   - object (type 2):
//!     - an unknown GUID or a distance above 50 returns 1;
//!     - out of interact range or behind collision: the server walks the player there (mode 3 with interact data);
//!     - in range: the object is operated, which always yields 1 for an existing object, so the handler returns 0.
//!   - An object is operated only when the player has no interact info and is not busy. A cursor item blocks every
//!     object except the stash (class 267).
//!   - The stash (class 267) opens with the player's room and the object's room in town. The server sets the
//!     interact info to the object, sends 0x77 action 16 (open stash) and rebuilds the book and scroll quantities.
//! - 0x4F (click button):
//!   - size 7, else 3 (abort);
//!   - button = u16 at 1, amount = (u16 at 3 << 16) | u16 at 5, a signed 32-bit amount.
//!   - Without interact info, the server sends 0x77 action 12 (close trade) and returns 0.
//!   - Buttons 18..=20 need an interact unit of type object (else 1), class 267 and both rooms in town (else 0).
//!     None of these paths aborts.
//!   - 18 resets the interact info and rebuilds the book and scroll quantities. It sends nothing to the client.
//!   - 19 (withdraw): 0 < amount <= gold bank (stat 15). If gold + amount <= the inventory gold limit
//!     (10000 x level), gold rises by the amount and the gold bank falls by it; otherwise the server plays sound 19
//!     and nothing moves.
//!   - 20 (deposit): 0 < amount <= gold (stat 14). If bank + amount <= the stash gold limit, the whole amount
//!     moves; if the bank is below the limit, only the part that fits moves; at the limit, nothing.
//!   - Stash gold limit = 50000 x (level / 10 + 1) up to level 30, else 50000 x (level / 2 + 1).
//!
//! Client policy:
//! - One gold request at a time. A withdraw is confirmed when the published gold bank falls below its value at the
//!   request; a deposit, when it rises above it. A silent refusal (mode, server-side state) ends on the timeout.
//! - Open is confirmed by 0x77 16. It is refused locally:
//!   - for an object that is not a known stash (class 267);
//!   - while the stash is already open (the server operates nothing then);
//!   - while a trade holds the interaction;
//!   - whenever the host cannot confirm the player is in town.
//! - Close is sent whenever the stash is open, and the host closes its stash state when the command is written. The
//!   server sends no close (the panel is closed on the click, as nothing else could close it). A later 0x77 12
//!   means the server holds no interaction, so the host closes its state again.
//! - Withdraw and deposit require confirmed town state. Their amounts are what the user entered, never proposed here.
//!   The presenter offers at most `max_withdraw` / `max_deposit`.
//!
//! Gold bank and gold changes reach the owning client as `WorldEvent::Attribute` (0x1D..0x1F); a small gold gain
//! may arrive as 0x19.
//!
//! Unknown:
//! - The unit distance metric of the 50 limit. No distance check is made; a far object is a silent
//!   refusal.

#[cfg(feature = "client")]
use std::io::{self, Write};

/// Client opcodes.
pub const INTERACT_WITH_ENTITY: u8 = 0x13;
pub const CLICK_BUTTON: u8 = 0x4F;

/// Unit type of an object.
pub const UNIT_OBJECT: u32 = 2;
/// objects.txt class of the personal stash.
pub const OBJECT_STASH: u32 = 267;

/// 0x4F button ids of the stash buttons.
pub const BUTTON_CLOSE_STASH: u16 = 18;
pub const BUTTON_STASH_WITHDRAW: u16 = 19;
pub const BUTTON_STASH_DEPOSIT: u16 = 20;

/// 0x77 actions this module reads.
pub const UPDATEUI_CLOSETRADE: u8 = 12;
pub const UPDATEUI_OPENSTASH: u8 = 16;

/// itemstatcost rows.
pub const STAT_LEVEL: u8 = 12;
pub const STAT_GOLD: u8 = 14;
pub const STAT_GOLDBANK: u8 = 15;

/// Client policy (the value of `ui_commands::CONFIRM_TIMEOUT_MS`).
pub const CONFIRM_TIMEOUT_MS: u64 = 2_000;

/// Carried gold limit of a player of `level`.
pub fn inventory_gold_limit(level: u32) -> u64 {
    10_000 * u64::from(level)
}

/// Flat 1.14d stash gold limit (level-independent since 1.13c).
pub const STASH_GOLD_LIMIT: u64 = 2_500_000;

/// Stash gold limit of a player of `level`.
pub fn stash_gold_limit(_level: u32) -> u64 {
    STASH_GOLD_LIMIT
}

/// A stash object picked in the world: what world selection must supply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StashObject {
    /// The object's server unit GUID (0x51 object assignment).
    pub guid: u32,
    /// Its objects.txt class (0x51); only [`OBJECT_STASH`] is a stash.
    pub class: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashCommand {
    /// 0x13 on the stash object: the server walks to it if needed, then operates it.
    Open { object: u32 },
    /// 0x4F button 18 (amount 0).
    Close,
    /// 0x4F button 19.
    Withdraw { amount: u32 },
    /// 0x4F button 20.
    Deposit { amount: u32 },
}

impl StashCommand {
    pub fn opcode(&self) -> u8 {
        match self {
            Self::Open { .. } => INTERACT_WITH_ENTITY,
            _ => CLICK_BUTTON,
        }
    }

    /// Wire bytes (little endian, exact handler size).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> Vec<u8> {
        let button = |id: u16, amount: u32| {
            let mut f = vec![CLICK_BUTTON];
            f.extend_from_slice(&id.to_le_bytes());
            // The handler reads (u16 at 3 << 16) | u16 at 5: the high half first.
            f.extend_from_slice(&((amount >> 16) as u16).to_le_bytes());
            f.extend_from_slice(&(amount as u16).to_le_bytes());
            f
        };
        let f = match *self {
            Self::Open { object } => {
                let mut f = vec![INTERACT_WITH_ENTITY];
                f.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
                f.extend_from_slice(&object.to_le_bytes());
                f
            }
            Self::Close => button(BUTTON_CLOSE_STASH, 0),
            Self::Withdraw { amount } => button(BUTTON_STASH_WITHDRAW, amount),
            Self::Deposit { amount } => button(BUTTON_STASH_DEPOSIT, amount),
        };
        debug_assert_eq!(f.len(), if f[0] == INTERACT_WITH_ENTITY { 9 } else { 7 });
        f
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Parses one command (fixtures). None for another opcode, a wrong size, another unit type, another button or
    /// a nonzero close amount.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        match *b.first()? {
            INTERACT_WITH_ENTITY if b.len() == 9 && u32_at(1) == UNIT_OBJECT => Some(Self::Open { object: u32_at(5) }),
            CLICK_BUTTON if b.len() == 7 => {
                let amount = (u32::from(u16_at(3)) << 16) | u32::from(u16_at(5));
                match u16_at(1) {
                    BUTTON_CLOSE_STASH if amount == 0 => Some(Self::Close),
                    BUTTON_STASH_WITHDRAW => Some(Self::Withdraw { amount }),
                    BUTTON_STASH_DEPOSIT => Some(Self::Deposit { amount }),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// The confirmed state a stash request is checked against. The host fills it from state it already decodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StashFacts {
    /// The server opened the stash (0x77 16) and no close was sent since (`stash_view::StashSession`).
    pub open: bool,
    /// A 0x77 trade request or window holds the interaction (`ui_commands::UiCommandGuard::trading`).
    pub trading: bool,
    /// Whether the room reducer confirms town. None means the room or town-table evidence is incomplete.
    pub in_town: Option<bool>,
    pub level: Option<u32>,
    pub gold: Option<u32>,
    pub gold_bank: Option<u32>,
}

/// Why a stash command is not sent. None of the server paths aborts; each refusal saves a request the server
/// would ignore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashRefusal {
    /// A withdraw or deposit still waits for its answer.
    AwaitingConfirmation,
    /// Open: the object is not a stash (class 267).
    NotAStash,
    /// Open: the stash is already open (the server operates nothing while it holds an interaction).
    AlreadyOpen,
    /// Open: a trade holds the interaction.
    Trading,
    /// The player is outside town or the room evidence does not confirm town.
    NotInTown,
    /// Close, withdraw, deposit: the server has not opened the stash.
    Closed,
    /// Amount 0: the server does nothing.
    ZeroAmount,
    /// Above `i32::MAX`: negative on the server, which then does nothing.
    AmountTooLarge,
    /// Level, gold or gold bank not published.
    Unknown,
    /// Withdraw: more than the gold bank.
    NotEnoughInStash,
    /// Withdraw: gold + amount above 10000 x level (the server plays its refusal sound).
    OverInventoryLimit,
    /// Deposit: more than the carried gold.
    NotEnoughGold,
    /// Deposit: the gold bank is at the stash limit (the server moves nothing).
    StashFull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashOutcome {
    /// The server published the change (0x77 16, or the gold bank moved the right way).
    Confirmed,
    /// No answer: a silent refusal. The state stays as published.
    TimedOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StashCompletion {
    pub command: StashCommand,
    pub outcome: StashOutcome,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
struct Pending {
    command: StashCommand,
    /// The gold bank at a withdraw or deposit request.
    baseline: u32,
    deadline_ms: u64,
}

/// The one pending stash request. The confirmed state comes in through [`StashFacts`] at each request and the
/// server updates through `on_*`.
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default)]
pub struct StashGuard {
    pending: Option<Pending>,
}

#[cfg(feature = "client")]
impl StashGuard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pending(&self) -> Option<StashCommand> {
        self.pending.map(|p| p.command)
    }

    /// Operate a stash object the user clicked. On `Ok`, send it now; 0x77 16 confirms it.
    pub fn open(&mut self, object: StashObject, facts: &StashFacts, now_ms: u64) -> Result<StashCommand, StashRefusal> {
        self.idle()?;
        if object.class != OBJECT_STASH {
            return Err(StashRefusal::NotAStash);
        }
        if facts.open {
            return Err(StashRefusal::AlreadyOpen);
        }
        if facts.trading {
            return Err(StashRefusal::Trading);
        }
        Self::town(facts)?;
        let command = StashCommand::Open { object: object.guid };
        self.pending = Some(Pending { command, baseline: 0, deadline_ms: now_ms.saturating_add(CONFIRM_TIMEOUT_MS) });
        Ok(command)
    }

    /// The close button. On `Ok`, send it now and close the stash state (no answer comes; module policy). A pending
    /// withdraw or deposit stays pending: the server handles it first.
    pub fn close(&mut self, facts: &StashFacts) -> Result<StashCommand, StashRefusal> {
        if !facts.open {
            return Err(StashRefusal::Closed);
        }
        Ok(StashCommand::Close)
    }

    /// OK in the withdraw dialog with the amount the user entered.
    pub fn withdraw(&mut self, amount: u32, facts: &StashFacts, now_ms: u64) -> Result<StashCommand, StashRefusal> {
        let (gold, bank, level) = self.gold_request(amount, facts)?;
        if amount > bank {
            return Err(StashRefusal::NotEnoughInStash);
        }
        if u64::from(gold) + u64::from(amount) > inventory_gold_limit(level) {
            return Err(StashRefusal::OverInventoryLimit);
        }
        Ok(self.start(StashCommand::Withdraw { amount }, bank, now_ms))
    }

    /// OK in the deposit dialog with the amount the user entered. The server moves only what fits under the stash
    /// limit; the presenter offers at most that.
    pub fn deposit(&mut self, amount: u32, facts: &StashFacts, now_ms: u64) -> Result<StashCommand, StashRefusal> {
        let (gold, bank, level) = self.gold_request(amount, facts)?;
        if amount > gold {
            return Err(StashRefusal::NotEnoughGold);
        }
        if u64::from(bank) >= stash_gold_limit(level) {
            return Err(StashRefusal::StashFull);
        }
        Ok(self.start(StashCommand::Deposit { amount }, bank, now_ms))
    }

    /// Feed every `WorldEvent::Attribute` of the local player.
    pub fn on_attribute(&mut self, id: u8, raw: u32) -> Option<StashCompletion> {
        if id != STAT_GOLDBANK {
            return None;
        }
        self.complete_if(|p| match p.command {
            StashCommand::Withdraw { .. } => raw < p.baseline,
            StashCommand::Deposit { .. } => raw > p.baseline,
            _ => false,
        })
    }

    /// Feed every parsed 0x77 action (`ui_commands::ServerUiPacket::TradeUi`).
    pub fn on_trade_ui(&mut self, action: u8) -> Option<StashCompletion> {
        match action {
            UPDATEUI_OPENSTASH => self.complete_if(|p| matches!(p.command, StashCommand::Open { .. })),
            _ => None,
        }
    }

    /// Call once per frame. Ends a request the server never answered.
    pub fn tick(&mut self, now_ms: u64) -> Option<StashCompletion> {
        self.complete_if(|p| now_ms >= p.deadline_ms).map(|c| StashCompletion { outcome: StashOutcome::TimedOut, ..c })
    }

    /// Ends the pending request (the command could not be written, or the game was left).
    pub fn cancel(&mut self) -> Option<StashCommand> {
        self.pending.take().map(|p| p.command)
    }

    fn idle(&self) -> Result<(), StashRefusal> {
        if self.pending.is_some() { Err(StashRefusal::AwaitingConfirmation) } else { Ok(()) }
    }

    fn town(facts: &StashFacts) -> Result<(), StashRefusal> {
        if facts.in_town == Some(true) { Ok(()) } else { Err(StashRefusal::NotInTown) }
    }

    /// The checks both gold buttons share; returns (gold, gold bank, level).
    fn gold_request(&self, amount: u32, facts: &StashFacts) -> Result<(u32, u32, u32), StashRefusal> {
        self.idle()?;
        if !facts.open {
            return Err(StashRefusal::Closed);
        }
        Self::town(facts)?;
        if amount == 0 {
            return Err(StashRefusal::ZeroAmount);
        }
        if amount > i32::MAX as u32 {
            return Err(StashRefusal::AmountTooLarge);
        }
        match (facts.gold, facts.gold_bank, facts.level) {
            (Some(gold), Some(bank), Some(level)) => Ok((gold, bank, level)),
            _ => Err(StashRefusal::Unknown),
        }
    }

    fn start(&mut self, command: StashCommand, baseline: u32, now_ms: u64) -> StashCommand {
        self.pending = Some(Pending { command, baseline, deadline_ms: now_ms.saturating_add(CONFIRM_TIMEOUT_MS) });
        command
    }

    fn complete_if(&mut self, done: impl FnOnce(&Pending) -> bool) -> Option<StashCompletion> {
        let p = self.pending.filter(done)?;
        self.pending = None;
        Some(StashCompletion { command: p.command, outcome: StashOutcome::Confirmed })
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Normal offline fixtures: synthetic wire bytes and made-up published state (no server).
    use super::*;

    const STASH: StashObject = StashObject { guid: 0x0102_0304, class: OBJECT_STASH };

    /// A level 12 character at the open stash: 30000 gold carried, 60000 in the stash (limit 100000).
    fn at_stash() -> StashFacts {
        StashFacts { open: true, trading: false, in_town: Some(true), level: Some(12), gold: Some(30_000), gold_bank: Some(60_000) }
    }

    #[test]
    fn encodes_the_exact_1_14d_layouts() {
        assert_eq!(StashCommand::Open { object: 0x0102_0304 }.encode(), [0x13, 2, 0, 0, 0, 0x04, 0x03, 0x02, 0x01]);
        assert_eq!(StashCommand::Close.encode(), [0x4F, 18, 0, 0, 0, 0, 0]);
        // 70000 = 0x0001_1170: high half (1) at offset 3, low half (0x1170) at offset 5
        assert_eq!(StashCommand::Withdraw { amount: 70_000 }.encode(), [0x4F, 19, 0, 0x01, 0x00, 0x70, 0x11]);
        assert_eq!(StashCommand::Deposit { amount: 500 }.encode(), [0x4F, 20, 0, 0, 0, 0xF4, 0x01]);
        for c in [StashCommand::Open { object: 7 }, StashCommand::Close, StashCommand::Withdraw { amount: 70_000 }, StashCommand::Deposit { amount: 1 }] {
            assert_eq!(StashCommand::decode(&c.encode()), Some(c));
            let mut out = Vec::new();
            c.write(&mut out).unwrap();
            assert_eq!(out, c.encode());
        }
        assert_eq!(StashCommand::decode(&[0x13, 1, 0, 0, 0, 7, 0, 0, 0]), None, "a monster, not an object");
        assert_eq!(StashCommand::decode(&[0x4F, 21, 0, 0, 0, 0, 0]), None, "the cube close button");
        assert_eq!(StashCommand::decode(&[0x4F, 18, 0, 0, 0, 1, 0]), None);
        assert_eq!(StashCommand::decode(&[0x4F, 19, 0, 0, 0, 1]), None, "size 6");
    }

    #[test]
    fn open_needs_a_stash_object_and_no_interaction() {
        let closed = StashFacts { open: false, ..at_stash() };
        let mut g = StashGuard::new();
        assert_eq!(g.open(StashObject { class: 266, ..STASH }, &closed, 0), Err(StashRefusal::NotAStash));
        assert_eq!(g.open(STASH, &at_stash(), 0), Err(StashRefusal::AlreadyOpen));
        assert_eq!(g.open(STASH, &StashFacts { trading: true, ..closed }, 0), Err(StashRefusal::Trading));
        assert_eq!(g.open(STASH, &StashFacts { in_town: Some(false), ..closed }, 0), Err(StashRefusal::NotInTown));
        assert_eq!(g.open(STASH, &StashFacts { in_town: None, ..closed }, 0), Err(StashRefusal::NotInTown));
        assert_eq!(g.pending(), None, "no refusal leaves a request");
        let sent = g.open(STASH, &closed, 100).unwrap();
        assert_eq!(sent, StashCommand::Open { object: STASH.guid });
        assert_eq!(g.open(STASH, &closed, 150), Err(StashRefusal::AwaitingConfirmation));
        assert_eq!(g.on_trade_ui(6), None, "a trade update is no answer");
        assert_eq!(g.on_trade_ui(UPDATEUI_OPENSTASH), Some(StashCompletion { command: sent, outcome: StashOutcome::Confirmed }));
        assert_eq!(g.pending(), None);
        // a far object or a busy mode: no answer, the request times out
        g.open(STASH, &closed, 1_000).unwrap();
        assert_eq!(g.tick(1_000 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(g.tick(1_000 + CONFIRM_TIMEOUT_MS).map(|c| c.outcome), Some(StashOutcome::TimedOut));
    }

    #[test]
    fn close_is_sent_only_while_open_and_waits_for_nothing() {
        let mut g = StashGuard::new();
        assert_eq!(g.close(&StashFacts { open: false, ..at_stash() }), Err(StashRefusal::Closed));
        assert_eq!(g.close(&at_stash()), Ok(StashCommand::Close));
        assert_eq!(g.pending(), None);
        // a pending deposit stays pending across the close (the server handles it first)
        g.deposit(1_000, &at_stash(), 0).unwrap();
        assert_eq!(g.close(&at_stash()), Ok(StashCommand::Close));
        assert_eq!(g.pending(), Some(StashCommand::Deposit { amount: 1_000 }));
    }

    #[test]
    fn withdraw_follows_the_server_checks() {
        let facts = at_stash();
        let mut g = StashGuard::new();
        assert_eq!(g.withdraw(1, &StashFacts { open: false, ..facts }, 0), Err(StashRefusal::Closed));
        assert_eq!(g.withdraw(0, &facts, 0), Err(StashRefusal::ZeroAmount));
        assert_eq!(g.withdraw(u32::MAX, &facts, 0), Err(StashRefusal::AmountTooLarge));
        assert_eq!(g.withdraw(1, &StashFacts { gold_bank: None, ..facts }, 0), Err(StashRefusal::Unknown));
        assert_eq!(g.withdraw(1, &StashFacts { level: None, ..facts }, 0), Err(StashRefusal::Unknown));
        assert_eq!(g.withdraw(60_001, &facts, 0), Err(StashRefusal::NotEnoughInStash));
        // the inventory limit at level 12 is 120000: 30000 carried + 90001 from a 100000 bank is over it
        let rich = StashFacts { gold_bank: Some(100_000), ..facts };
        assert_eq!(g.withdraw(90_001, &rich, 0), Err(StashRefusal::OverInventoryLimit));
        assert_eq!(g.pending(), None);
        let sent = g.withdraw(90_000, &rich, 10).unwrap();
        assert_eq!(sent, StashCommand::Withdraw { amount: 90_000 });
        assert_eq!(g.deposit(1, &rich, 20), Err(StashRefusal::AwaitingConfirmation));
        assert_eq!(g.on_attribute(STAT_GOLD, 120_000), None, "gold alone is no answer");
        assert_eq!(g.on_attribute(STAT_GOLDBANK, 100_000), None, "unchanged bank");
        assert_eq!(g.on_attribute(STAT_GOLDBANK, 10_000), Some(StashCompletion { command: sent, outcome: StashOutcome::Confirmed }));
    }

    #[test]
    fn deposit_follows_the_server_checks() {
        let facts = at_stash();
        let mut g = StashGuard::new();
        assert_eq!(g.deposit(30_001, &facts, 0), Err(StashRefusal::NotEnoughGold));
        assert_eq!(g.deposit(5, &StashFacts { gold: None, ..facts }, 0), Err(StashRefusal::Unknown));
        assert_eq!(g.deposit(5, &StashFacts { gold_bank: Some(2_500_000), ..facts }, 0), Err(StashRefusal::StashFull));
        assert_eq!(g.deposit(5, &StashFacts { in_town: Some(false), ..facts }, 0), Err(StashRefusal::NotInTown));
        // more than fits (at bank 2_480_000 only 20_000 of 30_000 move): sent, the server
        // moves what fits and the bank still rises
        let nearly_full = StashFacts { gold_bank: Some(2_480_000), ..facts };
        let sent = g.deposit(30_000, &nearly_full, 0).unwrap();
        assert_eq!(g.on_attribute(STAT_GOLDBANK, 2_479_000), None, "a fall is no deposit answer");
        assert_eq!(g.on_attribute(STAT_GOLDBANK, 2_500_000), Some(StashCompletion { command: sent, outcome: StashOutcome::Confirmed }));
        // a silent refusal (mode) times out
        g.deposit(1_000, &facts, 500).unwrap();
        assert_eq!(g.tick(500 + CONFIRM_TIMEOUT_MS).map(|c| (c.command, c.outcome)), Some((StashCommand::Deposit { amount: 1_000 }, StashOutcome::TimedOut)));
        g.deposit(1_000, &facts, 5_000).unwrap();
        assert_eq!(g.cancel(), Some(StashCommand::Deposit { amount: 1_000 }));
        assert_eq!(g.pending(), None);
    }

    #[test]
    fn gold_buttons_require_confirmed_town_but_close_still_dismisses() {
        let mut guard = StashGuard::new();
        for in_town in [None, Some(false)] {
            let facts = StashFacts { in_town, ..at_stash() };
            assert_eq!(guard.deposit(1, &facts, 0), Err(StashRefusal::NotInTown));
            assert_eq!(guard.withdraw(1, &facts, 0), Err(StashRefusal::NotInTown));
            assert_eq!(guard.pending(), None);
            assert_eq!(guard.close(&facts), Ok(StashCommand::Close));
        }
    }

    #[test]
    fn limits_follow_the_server() {
        assert_eq!(
            (stash_gold_limit(1), stash_gold_limit(10), stash_gold_limit(30), stash_gold_limit(31), stash_gold_limit(99)),
            (2_500_000, 2_500_000, 2_500_000, 2_500_000, 2_500_000)
        );
        assert_eq!(inventory_gold_limit(99), 990_000);
    }
}
