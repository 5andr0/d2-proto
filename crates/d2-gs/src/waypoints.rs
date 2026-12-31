//! Waypoints: decoding of the server's waypoint menu message 0x63, the open state of the menu and the player's
//! confirmed waypoint availability, for the waypoint presenter (`d2r_ui1192::waypoints_panel`). It also covers the
//! client's destination choice and dismissal: client message 0x49 ([`WaypointCommand`]), checked by
//! [`WaypointGuard`] against the open menu, its object GUID, its history and the destination table
//! ([`WaypointLevels`], levels.txt), and the press on a waypoint object that asks the server for the menu (client
//! 0x13, [`WaypointCommand::Interact`]). No network I/O (the host writes the command through the
//! session), no UI dependency.
//!
//! Server behaviour:
//! - 0x63: id, waypoint object GUID (u32 LE), then the waypoint history, 8 u16 LE words; 21 bytes in all (a fixed
//!   length).
//! - The only sender is the waypoint object's operate function (objects.txt operate function 23). When the player
//!   operates a waypoint object, it:
//!   1. activates the waypoint of the object's level first (in the player's history of the game difficulty). So the
//!      menu's own waypoint is always activated in the history it sends;
//!   2. on a neutral object switches it to the operating mode and sends no menu;
//!   3. on an opened or operating object, while the player is not busy, sends no menu but a sound (0x13) within 10 s
//!      of the player's hostile delay. Otherwise it sends 0x63 with a validated copy of the history and sets the
//!      player's interact info to (object unit, the object GUID).
//! - The validated copy forces word 0 to the marker 0x102, so every sent history carries it. A new history has the
//!   marker and bit 0 of word 1 set (waypoint 0 is always active).
//! - Waypoint `w` (< 112, 7 words x 16 bits) is activated when bit `w & 15` of word `w / 16 + 1` is set. The
//!   waypoint of a level is the levels.txt `Waypoint` column (255 = none); the presenter's
//!   `waypoints_panel::Destinations` reads that table.
//! - Client 0x49 (9 bytes: id, waypoint GUID i32, level id i32; take or close the waypoint):
//!   - out of reach (10 subtiles, 22 for a sorceress) returns 1 and clears the interaction;
//!   - level 0 only resets the interact info (the close);
//!   - another level travels when its waypoint is activated (2 when not), 3 for an unknown level.
//!   - The server answers neither the close nor a refusal with a menu message.
//! - Client 0x13 on the waypoint object (9 bytes: id, unit type u32 = 2, object GUID u32; described in full in
//!   `stash_commands`):
//!   - an unknown GUID or a distance above 50 returns 1; out of interact range the server walks the player there;
//!   - in range, the server operates the object only while the player has no interact info and is not busy; a
//!     cursor item blocks every object except the stash;
//!   - for a waypoint, operate function 23 then sends the menu above (or, on a neutral object, only switches its mode).
//! - A travel ends in a level warp. The player's room set then changes (rooms 0x07 / 0x08, after an act load 0x03
//!   for another act; `area_state` module note). There is no dedicated reply.
//!
//! Command rules (from the server checks above; [`WaypointGuard`]):
//! - A command needs the open menu, and it must name that menu's object (the current session GUID). A command for an
//!   older menu is `Stale`.
//! - Ordinary close sends 0x49 with level 0 and closes the session after a full local write (the server sends no answer).
//! - Travel is refused, and nothing is sent, when:
//!   - another travel is pending (`Busy`);
//!   - the level is 0 (that is the close);
//!   - the level has no waypoint in the destination table (the server answers 3, which aborts the client);
//!   - the latest confirmed history does not activate it (the server answers 2, silently);
//!   - it is the level the player stands on, when known (the server warps nowhere).
//! - A sent travel closes the session at once and stays pending until:
//!   - the player's single current level becomes the destination (`Arrived`);
//!   - a new menu arrives (`MenuReopened`: the travel did not happen);
//!   - [`TRAVEL_TIMEOUT_MS`] passes (`TimedOut`). The server is silent on an out-of-reach or not-activated travel.
//! - The out-of-reach check (10 / 22 subtiles) is not repeated on the client: it costs no abort (result 1), and the
//!   guard is given no waypoint object position.
//! - Interact ([`WaypointGuard::interact`]): 0x13 on a waypoint object GUID that the world selection confirmed (the
//!   drawn, live, selectable instance; d2r-client `stash_pick::StashBinding::waypoint_request`). Nothing is sent
//!   while a travel is pending (`Busy`) or while a menu is open (`Held`: the server holds the interaction then and
//!   would operate nothing). It changes no state: the session opens only with the server's 0x63.
//!
//! Session rules:
//! - A decoded menu whose history marker is not 0x102 is refused and changes nothing (the server never sends one).
//! - A valid menu opens the session on its object, or replaces the open one, and becomes the availability snapshot.
//!   Every accepted menu increments the open counter, so a presenter can tell a new open from the same frame.
//! - The session closes on:
//!   - the local close (a [`WaypointGuard`] close or sent travel), which returns the object GUID once;
//!   - a removal (0x0A) of `UNIT_OBJECT` with the menu's GUID;
//!   - an act load.
//! - The availability snapshot stays across a close and an act load (the history is per player and difficulty, not
//!   per act). It is the history of the LAST menu only: a later activation (a first touch of another waypoint) is not
//!   reported until the next menu, so the presenter draws availability only from an open menu.
//!
//! Open points:
//! - whether the client closes the menu on its own when the player walks away, takes damage or opens another
//!   panel;
//! - whether a server state change other than 0x0A closes it;
//! - why the first touch of a neutral waypoint is seen to open the menu in play (the server sends none on that
//!   operate; perhaps the client interacts again after the animation);
//! - the current-waypoint highlight and the `AlreadyHere` check use the player's single current level
//!   (`area_state::AreaState::current_level`). Within reach of the menu's object, that is presumably the object's
//!   level. While the room set spans several levels it is unknown, and the check is skipped;
//! - the travel timeout (5 s) is a client choice, not a server value.

use std::collections::BTreeMap;
#[cfg(feature = "client")]
use std::io::{self, Write};

/// Client message id.
pub const CLT_WAYPOINT: u8 = 0x49;
/// Client message id of the object interact, [`WaypointCommand::Interact`].
pub const CLT_INTERACT: u8 = 0x13;
/// Whole client message length with its id.
pub const WAYPOINT_COMMAND_LEN: usize = 9;
/// levels.txt `Waypoint` value for "no waypoint".
pub const NO_WAYPOINT: u16 = 255;
/// How long a sent travel waits for the destination level (client choice, module note).
pub const TRAVEL_TIMEOUT_MS: u64 = 5_000;

/// Server message id.
pub const SRV_WAYPOINT_MENU: u8 = 0x63;
/// Whole message length with its id.
pub const WAYPOINT_MENU_LEN: usize = 21;
/// u16 words of the waypoint history.
pub const HISTORY_WORDS: usize = 8;
/// Word 0 of every history the server sends.
pub const HISTORY_MARKER: u16 = 0x102;
/// Waypoint numbers the history can hold (words 1..7).
pub const WAYPOINT_SLOTS: u16 = 112;
/// Unit type of an object.
pub const UNIT_OBJECT: u8 = 2;

/// Server message 0x63.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaypointMenu {
    /// GUID of the waypoint object the player operated.
    pub object: u32,
    /// The history words (word 0 = marker).
    pub history: [u16; HISTORY_WORDS],
}

impl WaypointMenu {
    /// `packet` = the whole 21-byte message, id included. `None` for another length or id.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != WAYPOINT_MENU_LEN || packet[0] != SRV_WAYPOINT_MENU {
            return None;
        }
        let mut history = [0u16; HISTORY_WORDS];
        for (i, word) in history.iter_mut().enumerate() {
            *word = u16::from_le_bytes([packet[5 + 2 * i], packet[6 + 2 * i]]);
        }
        Some(Self { object: u32::from_le_bytes(packet[1..5].try_into().ok()?), history })
    }

    /// The wire form (fixtures and tools).
    #[cfg(feature = "server")]
    pub fn encode(&self) -> [u8; WAYPOINT_MENU_LEN] {
        let mut out = [0u8; WAYPOINT_MENU_LEN];
        out[0] = SRV_WAYPOINT_MENU;
        out[1..5].copy_from_slice(&self.object.to_le_bytes());
        for (i, word) in self.history.iter().enumerate() {
            out[5 + 2 * i..7 + 2 * i].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    /// Word 0 is the marker every sent history carries.
    pub fn marker_valid(&self) -> bool {
        self.history[0] == HISTORY_MARKER
    }

    /// Whether `waypoint` is activated; `None` past the history.
    pub fn is_activated(&self, waypoint: u16) -> Option<bool> {
        Availability(self.history).is_activated(waypoint)
    }
}

/// A confirmed waypoint history (the words of an accepted menu).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Availability(pub [u16; HISTORY_WORDS]);

impl Availability {
    /// Whether `waypoint` is activated; `None` past the history.
    pub fn is_activated(&self, waypoint: u16) -> Option<bool> {
        (waypoint < WAYPOINT_SLOTS).then(|| self.0[usize::from(waypoint / 16 + 1)] & (1 << (waypoint & 15)) != 0)
    }

    /// The activated waypoint numbers, ascending.
    pub fn activated(&self) -> impl Iterator<Item = u16> + '_ {
        (0..WAYPOINT_SLOTS).filter(|&w| self.is_activated(w) == Some(true))
    }

    /// `unlocked[w]` for every slot, the shape `waypoints_panel::states_from_bits` takes.
    pub fn bits(&self) -> Vec<bool> {
        (0..WAYPOINT_SLOTS).map(|w| self.is_activated(w) == Some(true)).collect()
    }
}

/// Why a decoded menu changed nothing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuRefused {
    /// Word 0 is not [`HISTORY_MARKER`].
    Marker(u16),
}

/// Why the open menu closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuClosed {
    /// Dismissed by the user, or a travel was sent (module note).
    Local,
    /// The menu's object left the client's view (0x0A).
    ObjectRemoved,
    /// A new act loaded.
    ActLoaded,
}

/// The open waypoint menu and the availability snapshot (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WaypointSession {
    open: Option<WaypointMenu>,
    known: Option<Availability>,
    opens: u32,
    view_revision: u32,
    close_deferrals: u32,
    current_level: Option<u16>,
}

#[cfg(feature = "client")]
impl WaypointSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// The open menu, if any.
    pub fn open(&self) -> Option<&WaypointMenu> {
        self.open.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Accepted menus so far; a change means the presenter should (re)open.
    pub fn opens(&self) -> u32 {
        self.opens
    }

    /// Revision of the information used to choose a destination in an open menu.
    pub fn view_revision(&self) -> u32 {
        self.view_revision
    }

    /// Local close attempts deferred before any bytes were written.
    pub fn close_deferrals(&self) -> u32 {
        self.close_deferrals
    }

    /// Feed the same reduced level the host uses for its arrival check.
    pub fn observe_level(&mut self, current_level: Option<u16>) {
        if self.current_level != current_level {
            self.current_level = current_level;
            self.view_revision = self.view_revision.wrapping_add(1);
        }
    }

    /// The history of the last accepted menu (module note: may lag later activations).
    pub fn availability(&self) -> Option<Availability> {
        self.known
    }

    /// Feed every decoded 0x63. `Ok(replaced)`: the object GUID of a menu that was open before, if any.
    pub fn on_menu(&mut self, menu: &WaypointMenu) -> Result<Option<u32>, MenuRefused> {
        self.on_menu_history(menu)?;
        let before = self.open.replace(*menu).map(|m| m.object);
        self.opens = self.opens.wrapping_add(1);
        Ok(before)
    }

    /// Observe the server history without opening, replacing or advancing the visible menu.
    pub fn on_menu_history(&mut self, menu: &WaypointMenu) -> Result<(), MenuRefused> {
        if !menu.marker_valid() {
            return Err(MenuRefused::Marker(menu.history[0]));
        }
        let history = Availability(menu.history);
        if self.known != Some(history) {
            self.known = Some(history);
            self.view_revision = self.view_revision.wrapping_add(1);
        }
        Ok(())
    }

    /// The local close (dismissal or a sent travel; [`WaypointGuard`] calls it). Returns the object GUID once.
    pub fn close(&mut self) -> Option<u32> {
        self.open.take().map(|m| m.object)
    }

    /// Feed every 0x0A removal. `Some(ObjectRemoved)` when it closed the menu.
    pub fn on_removed(&mut self, unit_type: u8, guid: u32) -> Option<MenuClosed> {
        if unit_type == UNIT_OBJECT && self.open.is_some_and(|m| m.object == guid) {
            self.open = None;
            return Some(MenuClosed::ObjectRemoved);
        }
        None
    }

    /// A new act loaded. `Some(ActLoaded)` when it closed the menu; the availability stays.
    pub fn reset_act(&mut self) -> Option<MenuClosed> {
        self.open.take().map(|_| MenuClosed::ActLoaded)
    }
}

/// Client message 0x49.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaypointCommand {
    /// Level 0: the server resets the interaction (closes the menu).
    Close { object: u32 },
    /// Travel through the menu's waypoint to `level` (levels.txt `Id`).
    Travel { object: u32, level: u16 },
    /// Client 0x13 on the waypoint object: the server walks the player to it and operates it; operate function 23
    /// answers with the menu 0x63.
    Interact { object: u32 },
}

impl WaypointCommand {
    pub fn object(&self) -> u32 {
        match *self {
            Self::Close { object } | Self::Travel { object, .. } | Self::Interact { object } => object,
        }
    }

    /// The wire form: 0x49, GUID (LE), level id (LE, 0 = close); or 0x13, unit type 2 (LE), GUID (LE).
    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; WAYPOINT_COMMAND_LEN] {
        let (id, first, second) = match *self {
            Self::Close { object } => (CLT_WAYPOINT, object, 0u32),
            Self::Travel { object, level } => (CLT_WAYPOINT, object, u32::from(level)),
            Self::Interact { object } => (CLT_INTERACT, u32::from(UNIT_OBJECT), object),
        };
        let mut out = [0u8; WAYPOINT_COMMAND_LEN];
        out[0] = id;
        out[1..5].copy_from_slice(&first.to_le_bytes());
        out[5..9].copy_from_slice(&second.to_le_bytes());
        out
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The whole 9-byte message. `None` for another length or id, a level past u16, or a 0x13 on another unit type.
    #[cfg(feature = "server")]
    pub fn decode(packet: &[u8]) -> Option<Self> {
        if packet.len() != WAYPOINT_COMMAND_LEN {
            return None;
        }
        let first = u32::from_le_bytes(packet[1..5].try_into().ok()?);
        let second = u32::from_le_bytes(packet[5..9].try_into().ok()?);
        match (packet[0], second) {
            (CLT_WAYPOINT, 0) => Some(Self::Close { object: first }),
            (CLT_WAYPOINT, level) => Some(Self::Travel { object: first, level: u16::try_from(level).ok()? }),
            (CLT_INTERACT, object) if first == u32::from(UNIT_OBJECT) => Some(Self::Interact { object }),
            _ => None,
        }
    }
}

/// The destination table: levels.txt `Id` -> `Waypoint` (255 / empty = none), the server's level to
/// waypoint mapping.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WaypointLevels {
    by_level: BTreeMap<u16, u16>,
}

impl WaypointLevels {
    /// From (level id, waypoint number) pairs, e.g. the presenter's `waypoints_panel::Destinations`.
    pub fn from_rows(rows: impl IntoIterator<Item = (u16, u16)>) -> Self {
        Self { by_level: rows.into_iter().filter(|&(_, w)| w != NO_WAYPOINT && w < WAYPOINT_SLOTS).collect() }
    }

    /// From the installed `data/global/excel/levels.txt` (`area_state::LEVELS_TXT`), columns `Id` and `Waypoint`.
    /// Distinct levels may share a waypoint number; fails on a missing column, duplicate level `Id`, or no waypoints.
    pub fn parse(levels_txt: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(levels_txt).map_err(|e| format!("levels.txt: {e}"))?;
        let mut lines = text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.trim().is_empty());
        let header: Vec<&str> = lines.next().ok_or("levels.txt: empty table")?.split('\t').map(str::trim).collect();
        let col = |n: &str| header.iter().position(|h| h.eq_ignore_ascii_case(n)).ok_or(format!("levels.txt: no column {n}"));
        let (id_col, wp_col) = (col("Id")?, col("Waypoint")?);
        let mut by_level = BTreeMap::new();
        for line in lines {
            let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
            let get = |i: usize| cells.get(i).copied().unwrap_or("");
            let Ok(waypoint) = get(wp_col).parse::<u16>() else { continue };
            if waypoint == NO_WAYPOINT || waypoint >= WAYPOINT_SLOTS {
                continue;
            }
            let level = get(id_col).parse::<u16>().map_err(|_| format!("levels.txt: waypoint {waypoint} has no numeric Id"))?;
            if by_level.insert(level, waypoint).is_some() {
                return Err(format!("levels.txt: level {level} is listed twice"));
            }
        }
        if by_level.is_empty() {
            return Err("levels.txt: no waypoint".into());
        }
        Ok(Self { by_level })
    }

    /// The waypoint number of `level`, if it has one.
    pub fn waypoint_of(&self, level: u16) -> Option<u16> {
        self.by_level.get(&level).copied()
    }

    pub fn len(&self) -> usize {
        self.by_level.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_level.is_empty()
    }
}

/// Why a waypoint command was not sent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaypointRefusal {
    /// A travel to this level is still pending.
    Busy(u16),
    /// No menu is open.
    NotOpen,
    /// The command names another object than the open menu.
    Stale { open: u32 },
    /// Level 0 is the close, not a destination.
    NoLevel,
    /// The level has no waypoint in the destination table (the server would abort the client).
    NoWaypoint(u16),
    /// The menu's history does not activate this waypoint.
    NotActivated { level: u16, waypoint: u16 },
    /// The player already stands on this level.
    AlreadyHere(u16),
    /// A menu is open on `open`: the server holds that interaction and would operate nothing.
    Held { open: u32 },
}

/// A checked close or travel tied to the accepted menu it was prepared for.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreparedWaypointChoice {
    command: WaypointCommand,
    opened: u32,
    travel_revision: Option<u32>,
}

#[cfg(feature = "client")]
impl PreparedWaypointChoice {
    pub fn command(self) -> WaypointCommand {
        self.command
    }

    fn current(self, session: &WaypointSession) -> bool {
        session.opens() == self.opened
            && session.open().is_some_and(|menu| menu.object == self.command.object())
            && self.travel_revision.is_none_or(|revision| session.view_revision() == revision)
    }
}

/// How a sent travel ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TravelOutcome {
    /// The player's current level is the destination.
    Arrived,
    /// A new menu arrived first: the server did not travel.
    MenuReopened,
    /// No arrival within [`TRAVEL_TIMEOUT_MS`].
    TimedOut,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TravelCompletion {
    pub level: u16,
    pub outcome: TravelOutcome,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PendingTravel {
    level: u16,
    deadline_ms: u64,
}

/// Checks the destination choice and the dismissal against the open menu; one travel at a time (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WaypointGuard {
    pending: Option<PendingTravel>,
}

#[cfg(feature = "client")]
impl WaypointGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// The destination of the pending travel.
    pub fn pending(&self) -> Option<u16> {
        self.pending.map(|p| p.level)
    }

    fn open_menu(session: &WaypointSession, object: u32) -> Result<WaypointMenu, WaypointRefusal> {
        let menu = *session.open().ok_or(WaypointRefusal::NotOpen)?;
        if menu.object != object {
            return Err(WaypointRefusal::Stale { open: menu.object });
        }
        Ok(menu)
    }

    /// The world selection confirmed a press on the waypoint object `object` (its server GUID). On `Ok` write the
    /// command (client 0x13); nothing changes here, the menu opens with the server's 0x63
    /// ([`WaypointSession::on_menu`]).
    pub fn interact(&self, session: &WaypointSession, object: u32) -> Result<WaypointCommand, WaypointRefusal> {
        if let Some(p) = self.pending {
            return Err(WaypointRefusal::Busy(p.level));
        }
        if let Some(menu) = session.open() {
            return Err(WaypointRefusal::Held { open: menu.object });
        }
        Ok(WaypointCommand::Interact { object })
    }

    /// Check a local dismissal without consuming the accepted menu.
    pub fn prepare_close(
        &self, session: &WaypointSession, object: u32,
    ) -> Result<PreparedWaypointChoice, WaypointRefusal> {
        Self::open_menu(session, object)?;
        Ok(PreparedWaypointChoice {
            command: WaypointCommand::Close { object },
            opened: session.opens(),
            travel_revision: None,
        })
    }

    /// Check the destination against the current accepted menu and confirmed level.
    pub fn prepare_travel(
        &self,
        session: &WaypointSession,
        table: &WaypointLevels,
        object: u32,
        level: u16,
        here: Option<u16>,
    ) -> Result<PreparedWaypointChoice, WaypointRefusal> {
        if let Some(p) = self.pending {
            return Err(WaypointRefusal::Busy(p.level));
        }
        Self::open_menu(session, object)?;
        if level == 0 {
            return Err(WaypointRefusal::NoLevel);
        }
        let waypoint = table.waypoint_of(level).ok_or(WaypointRefusal::NoWaypoint(level))?;
        if session.availability().and_then(|history| history.is_activated(waypoint)) != Some(true) {
            return Err(WaypointRefusal::NotActivated { level, waypoint });
        }
        if here == Some(level) {
            return Err(WaypointRefusal::AlreadyHere(level));
        }
        Ok(PreparedWaypointChoice {
            command: WaypointCommand::Travel { object, level },
            opened: session.opens(),
            travel_revision: Some(session.view_revision()),
        })
    }

    /// Retire the exact accepted menu after a complete local write. Travel still needs a confirmed level.
    pub fn sent(&mut self, session: &mut WaypointSession, choice: PreparedWaypointChoice, now_ms: u64) {
        if !choice.current(session) {
            return;
        }
        if let WaypointCommand::Travel { level, .. } = choice.command {
            if self.pending.is_some() {
                return;
            }
            self.pending = Some(PendingTravel { level, deadline_ms: now_ms.saturating_add(TRAVEL_TIMEOUT_MS) });
        }
        session.close();
    }

    /// Publish that a locally hidden panel may recover the same accepted open after a zero-progress close.
    pub fn defer_close(&self, session: &mut WaypointSession, choice: PreparedWaypointChoice) {
        if matches!(choice.command, WaypointCommand::Close { .. }) && choice.current(session) {
            session.close_deferrals = session.close_deferrals.wrapping_add(1);
        }
    }

    /// Close for legacy protocol callers that perform their own write accounting.
    pub fn close(&mut self, session: &mut WaypointSession, object: u32) -> Result<WaypointCommand, WaypointRefusal> {
        let choice = self.prepare_close(session, object)?;
        self.sent(session, choice, 0);
        Ok(choice.command())
    }

    /// Travel for legacy protocol callers that perform their own write accounting.
    pub fn travel(
        &mut self,
        session: &mut WaypointSession,
        table: &WaypointLevels,
        object: u32,
        level: u16,
        here: Option<u16>,
        now_ms: u64,
    ) -> Result<WaypointCommand, WaypointRefusal> {
        let choice = self.prepare_travel(session, table, object, level, here)?;
        self.sent(session, choice, now_ms);
        Ok(choice.command())
    }

    /// Feed the player's single current level after every world event (`AreaState::current_level`).
    pub fn on_level(&mut self, level: Option<u16>) -> Option<TravelCompletion> {
        let p = self.pending.filter(|p| level == Some(p.level))?;
        self.pending = None;
        Some(TravelCompletion { level: p.level, outcome: TravelOutcome::Arrived })
    }

    /// Feed every accepted 0x63.
    pub fn on_menu(&mut self) -> Option<TravelCompletion> {
        self.pending.take().map(|p| TravelCompletion { level: p.level, outcome: TravelOutcome::MenuReopened })
    }

    pub fn tick(&mut self, now_ms: u64) -> Option<TravelCompletion> {
        let p = self.pending.filter(|p| now_ms >= p.deadline_ms)?;
        self.pending = None;
        Some(TravelCompletion { level: p.level, outcome: TravelOutcome::TimedOut })
    }

    /// The write failed: nothing is pending.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    use super::*;

    /// Synthetic fixture: a 0x63 as the server's operate function builds it (marker 0x102,
    /// waypoint 0 always set) for object `guid` with the waypoint numbers `active` set.
    pub(crate) fn menu_bytes(guid: u32, active: &[u16]) -> [u8; WAYPOINT_MENU_LEN] {
        let mut history = [0u16; HISTORY_WORDS];
        history[0] = HISTORY_MARKER;
        history[1] = 1;
        for &w in active {
            history[usize::from(w / 16 + 1)] |= 1 << (w & 15);
        }
        WaypointMenu { object: guid, history }.encode()
    }

    #[test]
    fn parses_the_menu_layout() {
        // id, GUID 0x11223344 LE, marker 0x0102, word 1 = 0x0203 (waypoints 0, 1, 9), word 2 = 0x0001 (waypoint 16),
        // word 7 = 0x8000 (waypoint 111).
        let bytes: [u8; 21] = [
            0x63, 0x44, 0x33, 0x22, 0x11, 0x02, 0x01, 0x03, 0x02, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x80,
        ];
        let menu = WaypointMenu::parse(&bytes).unwrap();
        assert_eq!(menu.object, 0x1122_3344);
        assert_eq!(menu.history, [0x102, 0x0203, 1, 0, 0, 0, 0, 0x8000]);
        assert!(menu.marker_valid());
        let active: Vec<u16> = Availability(menu.history).activated().collect();
        assert_eq!(active, [0, 1, 9, 16, 111]);
        assert_eq!(menu.is_activated(2), Some(false));
        assert_eq!(menu.is_activated(112), None);
        assert_eq!(menu.encode(), bytes);
        assert_eq!(Availability(menu.history).bits().len(), usize::from(WAYPOINT_SLOTS));
    }

    #[test]
    fn rejects_other_frames() {
        let bytes = menu_bytes(7, &[]);
        assert!(WaypointMenu::parse(&bytes[..20]).is_none());
        let mut longer = bytes.to_vec();
        longer.push(0);
        assert!(WaypointMenu::parse(&longer).is_none());
        let mut other = bytes;
        other[0] = 0x62;
        assert!(WaypointMenu::parse(&other).is_none());
    }

    #[test]
    fn session_opens_replaces_and_keeps_availability() {
        let mut s = WaypointSession::new();
        assert!(!s.is_open() && s.availability().is_none() && s.opens() == 0);

        // Act I town waypoint (0) plus Cold Plains (1): the menu opens on object 40.
        let first = WaypointMenu::parse(&menu_bytes(40, &[1])).unwrap();
        assert_eq!(s.on_menu(&first), Ok(None));
        assert_eq!(s.open().map(|m| m.object), Some(40));
        assert_eq!(s.opens(), 1);
        assert_eq!(s.availability().unwrap().activated().collect::<Vec<_>>(), [0, 1]);

        // A second menu replaces it and is the new snapshot.
        let second = WaypointMenu::parse(&menu_bytes(41, &[1, 2])).unwrap();
        assert_eq!(s.on_menu(&second), Ok(Some(40)));
        assert_eq!(s.opens(), 2);

        // A broken marker changes nothing.
        let mut bad = second;
        bad.object = 99;
        bad.history[0] = 0x101;
        assert_eq!(s.on_menu(&bad), Err(MenuRefused::Marker(0x101)));
        assert_eq!(s.open().map(|m| m.object), Some(41));
        assert_eq!(s.opens(), 2);

        // The local close yields the GUID once; the availability stays.
        assert_eq!(s.close(), Some(41));
        assert_eq!(s.close(), None);
        assert_eq!(s.availability().unwrap().activated().collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn session_closes_on_removal_and_act_load() {
        let mut s = WaypointSession::new();
        s.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[])).unwrap()).unwrap();
        // Another unit type or GUID does not close it.
        assert_eq!(s.on_removed(1, 40), None);
        assert_eq!(s.on_removed(UNIT_OBJECT, 41), None);
        assert!(s.is_open());
        assert_eq!(s.on_removed(UNIT_OBJECT, 40), Some(MenuClosed::ObjectRemoved));
        assert!(!s.is_open());

        s.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[])).unwrap()).unwrap();
        assert_eq!(s.reset_act(), Some(MenuClosed::ActLoaded));
        assert_eq!(s.reset_act(), None);
        assert!(s.availability().is_some());
    }

    /// Tiny levels.txt (the installed rows' `Id` / `Act` / `Waypoint` values of these areas): Rogue
    /// Encampment 1 = waypoint 0, Blood Moor 2 = none, Cold Plains 3 = 1, Stony Field 4 = 2, Lut Gholein 40 = 9.
    pub(crate) const LEVELS: &[u8] = b"Name\tId\tAct\tWaypoint\tLevelName\r\n\
Act 1 - Town\t1\t0\t0\tRogue Encampment\r\n\
Act 1 - Wilderness 1\t2\t0\t255\tBlood Moor\r\n\
Act 1 - Wilderness 2\t3\t0\t1\tCold Plains\r\n\
Act 1 - Wilderness 3\t4\t0\t2\tStony Field\r\n\
Act 2 - Town\t40\t1\t9\tLut Gholein\r\n";

    /// An open session on object 40 whose history activates waypoints 0 (town) and 1 (Cold Plains).
    fn open_session() -> WaypointSession {
        let mut s = WaypointSession::new();
        s.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[1])).unwrap()).unwrap();
        s
    }

    #[test]
    fn command_wire_form() {
        let close = WaypointCommand::Close { object: 0x1122_3344 };
        assert_eq!(close.encode(), [0x49, 0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0]);
        let travel = WaypointCommand::Travel { object: 40, level: 40 };
        assert_eq!(travel.encode(), [0x49, 40, 0, 0, 0, 40, 0, 0, 0]);
        let mut out = Vec::new();
        travel.write(&mut out).unwrap();
        close.write(&mut out).unwrap();
        assert_eq!(out.len(), 2 * WAYPOINT_COMMAND_LEN);
        assert_eq!(WaypointCommand::decode(&out[..9]), Some(travel));
        assert_eq!(WaypointCommand::decode(&out[9..]), Some(close));
        assert_eq!(WaypointCommand::decode(&out[..8]), None);
        assert_eq!(WaypointCommand::decode(&[0x4A, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(WaypointCommand::decode(&[0x49, 0, 0, 0, 0, 0, 0, 1, 0]), None, "level past u16");
        // 0x13 on the waypoint object: unit type 2, then the GUID.
        let interact = WaypointCommand::Interact { object: 0x1122_3344 };
        assert_eq!(interact.encode(), [0x13, 2, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!((interact.object(), WaypointCommand::decode(&interact.encode())), (0x1122_3344, Some(interact)));
        assert_eq!(WaypointCommand::decode(&[0x13, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]), None, "an NPC interact");
    }

    #[test]
    fn interact_needs_no_pending_travel_and_no_open_menu() {
        let table = WaypointLevels::parse(LEVELS).unwrap();
        let mut g = WaypointGuard::new();
        let closed = WaypointSession::new();
        assert_eq!(g.interact(&closed, 77), Ok(WaypointCommand::Interact { object: 77 }));
        assert_eq!((closed.is_open(), g.pending()), (false, None), "no state until the server's 0x63");
        // A menu is open: the server holds that interaction.
        let mut s = open_session();
        assert_eq!(g.interact(&s, 77), Err(WaypointRefusal::Held { open: 40 }));
        // A travel is pending: nothing is sent until it ends.
        g.travel(&mut s, &table, 40, 3, Some(1), 0).unwrap();
        assert_eq!(g.interact(&s, 40), Err(WaypointRefusal::Busy(3)));
        assert!(g.on_level(Some(3)).is_some());
        assert_eq!(g.interact(&s, 40), Ok(WaypointCommand::Interact { object: 40 }));
    }

    #[test]
    fn destination_table_from_levels_txt() {
        let t = WaypointLevels::parse(LEVELS).unwrap();
        assert_eq!(t.len(), 4);
        assert_eq!((t.waypoint_of(1), t.waypoint_of(2), t.waypoint_of(3), t.waypoint_of(40)), (Some(0), None, Some(1), Some(9)));
        assert_eq!(t, WaypointLevels::from_rows([(1, 0), (2, 255), (3, 1), (4, 2), (40, 9)]));
        assert!(WaypointLevels::parse(b"Name\tId\nAct 1 - Town\t1\n").unwrap_err().contains("Waypoint"));
        assert!(WaypointLevels::parse(b"Id\tWaypoint\n1\t0\n1\t1\n").unwrap_err().contains("twice"));
        assert!(WaypointLevels::parse(b"Id\tWaypoint\n1\t0\n1\t0\n").unwrap_err().contains("twice"));
        assert!(WaypointLevels::parse(b"Id\tWaypoint\n2\t112\n").is_err());
        assert!(WaypointLevels::parse(b"Id\tWaypoint\n2\t255\n").is_err());
    }

    #[test]
    fn destination_table_allows_shared_waypoint_across_distinct_levels() {
        let levels = b"Name\tId\tAct\tWaypoint\tLevelName\r\n\
Act 1 - Town\t1\t0\t0\tTown One\r\n\
Act 1 - Area A\t46\t0\t17\tArea A\r\n\
Act 4 - Area B\t134\t3\t17\tArea B\r\n\
Act 4 - OutOfRange\t135\t3\t112\tOut Of Range\r\n\
Act 4 - None\t136\t3\t255\tNo Waypoint\r\n";
        let table = WaypointLevels::parse(levels).unwrap();
        assert_eq!(table.len(), 3);
        assert_eq!(
            (table.waypoint_of(1), table.waypoint_of(46), table.waypoint_of(134), table.waypoint_of(135), table.waypoint_of(136)),
            (Some(0), Some(17), Some(17), None, None)
        );
        assert_eq!(table, WaypointLevels::from_rows([(1, 0), (46, 17), (134, 17), (135, 112), (136, 255)]));

        let mut session = WaypointSession::new();
        session.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[17])).unwrap()).unwrap();
        let mut guard = WaypointGuard::new();
        assert_eq!(
            guard.travel(&mut session, &table, 40, 46, Some(1), 0),
            Ok(WaypointCommand::Travel { object: 40, level: 46 })
        );
        assert!(guard.on_level(Some(46)).is_some());
        session.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[17])).unwrap()).unwrap();
        assert_eq!(
            guard.travel(&mut session, &table, 40, 134, Some(46), 1),
            Ok(WaypointCommand::Travel { object: 40, level: 134 })
        );
    }

    #[test]
    fn history_only_updates_the_open_waypoint_guard_without_reopening() {
        let mut session = WaypointSession::new();
        let mut guard = WaypointGuard::new();
        let table = WaypointLevels::from_rows([(3, 1)]);
        let opened = WaypointMenu::parse(&menu_bytes(77, &[1])).unwrap();
        let update = WaypointMenu::parse(&menu_bytes(88, &[])).unwrap();
        session.observe_level(Some(1));
        session.on_menu(&opened).unwrap();
        let revision = session.view_revision();
        session.on_menu_history(&opened).unwrap();
        session.observe_level(Some(1));
        assert_eq!(session.view_revision(), revision);
        session.on_menu_history(&update).unwrap();
        assert_ne!(session.view_revision(), revision);
        assert_eq!((session.open(), session.opens()), (Some(&opened), 1));
        assert_eq!(
            guard.travel(&mut session, &table, 77, 3, Some(1), 0),
            Err(WaypointRefusal::NotActivated { level: 3, waypoint: 1 })
        );
        assert_eq!(guard.pending(), None);
        let updated = session.view_revision();
        session.observe_level(None);
        session.observe_level(Some(1));
        assert_eq!(session.view_revision(), updated.wrapping_add(2));
        session.on_menu_history(&opened).unwrap();
        assert_eq!(guard.travel(&mut session, &table, 77, 3, Some(1), 1), Ok(WaypointCommand::Travel { object: 77, level: 3 }));
    }

    #[test]
    fn travel_sends_once_closes_the_menu_and_waits_for_the_level() {
        let table = WaypointLevels::parse(LEVELS).unwrap();
        let mut s = open_session();
        let mut g = WaypointGuard::new();
        // In town (level 1), choose Cold Plains (3, waypoint 1).
        assert_eq!(g.travel(&mut s, &table, 40, 3, Some(1), 1_000), Ok(WaypointCommand::Travel { object: 40, level: 3 }));
        assert!(!s.is_open());
        assert_eq!(g.pending(), Some(3));
        // Another travel or close while it is pending sends nothing.
        assert_eq!(g.travel(&mut s, &table, 40, 3, Some(1), 1_100), Err(WaypointRefusal::Busy(3)));
        assert_eq!(g.close(&mut s, 40), Err(WaypointRefusal::NotOpen));
        // Town rooms leave, Cold Plains rooms arrive.
        assert_eq!(g.on_level(Some(1)), None);
        assert_eq!(g.on_level(None), None);
        assert_eq!(g.on_level(Some(3)), Some(TravelCompletion { level: 3, outcome: TravelOutcome::Arrived }));
        assert_eq!(g.pending(), None);
        assert_eq!(g.tick(10_000), None);
    }

    /// The guard against a 0x63 frame with words 0x0102, 0xffff, 0xffff, 0x007f: waypoints 0..=38 activated, bit
    /// `n % 16` of word `1 + n / 16`. The server's 0x49 handler aborts (return 3) for a level at or past
    /// the levels.txt row count or a level without a waypoint, so the guard sends a 0x49 only for a table level whose
    /// waypoint is activated.
    #[test]
    fn guard_sends_only_activated_table_levels_of_the_live_menu() {
        let live = [0x63, 0x11, 0, 0, 0, 0x02, 0x01, 0xff, 0xff, 0xff, 0xff, 0x7f, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let menu = WaypointMenu::parse(&live).unwrap();
        assert!(menu.marker_valid());
        let a = Availability(menu.history);
        assert_eq!(a.activated().collect::<Vec<_>>(), (0..=38).collect::<Vec<_>>());
        assert_eq!((a.is_activated(15), a.is_activated(16), a.is_activated(38), a.is_activated(39)), (Some(true), Some(true), Some(true), Some(false)));
        // Levels with waypoint numbers on both sides of a word boundary and past the history; 2 has none.
        let table = WaypointLevels::from_rows([(1, 0), (2, 255), (3, 1), (40, 9), (48, 15), (52, 16), (107, 38), (111, 39)]);
        let mut g = WaypointGuard::new();
        let mut s = WaypointSession::new();
        s.on_menu(&menu).unwrap();
        for (level, why) in [
            (2, WaypointRefusal::NoWaypoint(2)),
            (137, WaypointRefusal::NoWaypoint(137)),
            (u16::MAX, WaypointRefusal::NoWaypoint(u16::MAX)),
            (111, WaypointRefusal::NotActivated { level: 111, waypoint: 39 }),
        ] {
            assert_eq!(g.travel(&mut s, &table, 0x11, level, Some(1), 0), Err(why), "level {level}");
            assert_eq!((s.is_open(), g.pending()), (true, None), "nothing sent for level {level}");
        }
        for level in [3, 40, 48, 52, 107] {
            let mut g = WaypointGuard::new();
            let mut s = WaypointSession::new();
            s.on_menu(&menu).unwrap();
            let sent = g.travel(&mut s, &table, 0x11, level, Some(1), 0).unwrap();
            assert_eq!(sent.encode()[..5], [0x49, 0x11, 0, 0, 0]);
            assert_eq!(u32::from_le_bytes(sent.encode()[5..9].try_into().unwrap()), u32::from(level));
        }
        // The travel frame `491100000003000000` (to Cold Plains) is what the guard writes.
        let mut s = WaypointSession::new();
        s.on_menu(&menu).unwrap();
        assert_eq!(WaypointGuard::new().travel(&mut s, &table, 0x11, 3, Some(1), 0).unwrap().encode(), [0x49, 0x11, 0, 0, 0, 3, 0, 0, 0]);
    }

    #[test]
    fn travel_refusals_send_nothing_and_keep_the_menu() {
        let table = WaypointLevels::parse(LEVELS).unwrap();
        let mut g = WaypointGuard::new();
        assert_eq!(g.travel(&mut WaypointSession::new(), &table, 40, 3, None, 0), Err(WaypointRefusal::NotOpen));
        let mut s = open_session();
        let cases = [
            (41, 3, None, WaypointRefusal::Stale { open: 40 }),
            (40, 0, None, WaypointRefusal::NoLevel),
            (40, 2, None, WaypointRefusal::NoWaypoint(2)),
            (40, 999, None, WaypointRefusal::NoWaypoint(999)),
            (40, 4, None, WaypointRefusal::NotActivated { level: 4, waypoint: 2 }),
            (40, 40, None, WaypointRefusal::NotActivated { level: 40, waypoint: 9 }),
            (40, 1, Some(1), WaypointRefusal::AlreadyHere(1)),
        ];
        for (object, level, here, why) in cases {
            assert_eq!(g.travel(&mut s, &table, object, level, here, 0), Err(why), "level {level}");
            assert_eq!(s.open().map(|m| m.object), Some(40));
            assert_eq!(g.pending(), None);
        }
        // Unknown current level: the town waypoint is allowed (the server simply does not warp).
        assert_eq!(g.travel(&mut s, &table, 40, 1, None, 0), Ok(WaypointCommand::Travel { object: 40, level: 1 }));
    }

    #[test]
    fn close_once_and_travel_endings() {
        let table = WaypointLevels::parse(LEVELS).unwrap();
        let mut g = WaypointGuard::new();
        let mut s = open_session();
        assert_eq!(g.close(&mut s, 41), Err(WaypointRefusal::Stale { open: 40 }));
        assert_eq!(g.close(&mut s, 40), Ok(WaypointCommand::Close { object: 40 }));
        assert_eq!(g.close(&mut s, 40), Err(WaypointRefusal::NotOpen));
        assert_eq!(g.pending(), None);

        // Silent server: the travel times out.
        let mut s = open_session();
        g.travel(&mut s, &table, 40, 3, Some(1), 1_000).unwrap();
        assert_eq!(g.tick(5_999), None);
        assert_eq!(g.tick(6_000), Some(TravelCompletion { level: 3, outcome: TravelOutcome::TimedOut }));

        // A new menu first: the travel did not happen.
        let mut s = open_session();
        g.travel(&mut s, &table, 40, 3, Some(1), 0).unwrap();
        s.on_menu(&WaypointMenu::parse(&menu_bytes(40, &[1])).unwrap()).unwrap();
        assert_eq!(g.on_menu(), Some(TravelCompletion { level: 3, outcome: TravelOutcome::MenuReopened }));
        assert!(s.is_open());

        // A failed write leaves nothing pending.
        g.close(&mut s, 40).unwrap();
        let mut s = open_session();
        g.travel(&mut s, &table, 40, 3, None, 0).unwrap();
        g.cancel();
        assert_eq!(g.pending(), None);
    }
}
