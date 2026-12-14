//! The Horadric Cube interaction of the 1.14d game server: the server's open (0x77 21), the client's close
//! and transmute buttons (0x4F 23 / 24), and the client policy that gates them on confirmed state. Item moves into
//! and out of the cube (0x18 page 3, 0x19) belong to `item_commands`. No network I/O happens here: the caller writes
//! the returned command on its `Session` stream and feeds the server's updates back.
//!
//! Server behaviour:
//! - Open: using the cube item (item spell 7; the client's 0x20 use of the stored cube) sets the player's
//!   interaction to (item unit, cube GUID), sends 0x77 action 21 and rebuilds the book and scroll quantities. While
//!   the stash object (class 267) holds the interaction, it is cleared first and 0x77 17 is sent (the stash close).
//! - Click button (client 0x4F, size 7):
//!   - no interaction: the server sends 0x77 12 and returns OK;
//!   - buttons 18..=20 need an object interaction (the stash, `stash_commands`);
//!   - buttons 23 and 24 need an item interaction; any other interaction returns 3 (bad parameters), the status
//!     that aborts the client. Button 23 clears the item interaction and rebuilds the book quantities (no answer).
//!     Button 24 runs the cube recipe match.
//! - Recipe match: nothing happens with an empty cube; the first `cubemain.txt` recipe whose gates pass and whose
//!   inputs validate consumes the inputs and makes the output. No recipe: no packet.
//! - Cancelling the interaction with the cube item (code `box`) ends the interaction and sends 0x62 with unit type
//!   4 (item) and the cube GUID.
//!
//! Client policy:
//! - [`CubeSession`]: open on 0x77 21 (counted per open, like `stash_view`), closed on 0x77 12, on a 0x62 item
//!   interaction stop, and by the host (its close was written, the game or act was left, the cube item left the
//!   inventory).
//! - Close is sent only while the session is open; the host closes its state when the command is written.
//! - Transmute is sent only while the session is open, no trade holds the interaction, no item command waits for
//!   its answer, and the published cube holds at least one item (the server does nothing otherwise). One at a time:
//!   any published cube page item change ends it ([`CubeGuard::on_cube_items_changed`], assuming a recipe always
//!   changes the cube page), silence ends it on the timeout (no recipe matched).
//! - A button 23 / 24 outside an item interaction would abort the client (above), so nothing here sends one
//!   without a confirmed open.
//!
//! Unknown:
//! - whether the server closes the cube when the cube item is dropped or moved out of the inventory (its 0x17 drop
//!   handling treats the cube specially). The host closes it then.

#[cfg(feature = "client")]
use std::io::{self, Write};

/// Client opcode.
pub const CLICK_BUTTON: u8 = 0x4F;
/// The cube buttons of 0x4F (module doc).
pub const BUTTON_CLOSE_CUBE: u16 = 23;
pub const BUTTON_TRANSMUTE: u16 = 24;

/// 0x77 actions this module reads.
pub const UPDATEUI_CLOSETRADE: u8 = 12;
pub const UPDATEUI_CLOSESTASH: u8 = 17;
pub const UPDATEUI_OPENCUBE: u8 = 21;

/// Server 0x62 interaction stop: the item unit type.
pub const UNIT_ITEM: u8 = 4;

/// Client policy (the value of `ui_commands::CONFIRM_TIMEOUT_MS`).
pub const CONFIRM_TIMEOUT_MS: u64 = 2_000;
/// Tighter invalid-recipe timeout so a silent server refusal triggers refusal voice/text promptly.
pub const TRANSMUTE_SILENT_TIMEOUT_MS: u64 = 1_200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CubeCommand {
    /// 0x4F button 23.
    Close,
    /// 0x4F button 24.
    Transmute,
}

impl CubeCommand {
    pub fn button(self) -> u16 {
        match self {
            Self::Close => BUTTON_CLOSE_CUBE,
            Self::Transmute => BUTTON_TRANSMUTE,
        }
    }

    /// Wire bytes: opcode, u16 button, two u16 parameters (0).
    #[cfg(feature = "client")]
    pub fn encode(self) -> [u8; 7] {
        let b = self.button().to_le_bytes();
        [CLICK_BUTTON, b[0], b[1], 0, 0, 0, 0]
    }

    #[cfg(feature = "client")]
    pub fn write(self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    /// Parses one command (fixtures). None for another opcode, size or button, or nonzero parameters.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 7 || b[0] != CLICK_BUTTON || b[3..] != [0, 0, 0, 0] {
            return None;
        }
        match u16::from_le_bytes([b[1], b[2]]) {
            BUTTON_CLOSE_CUBE => Some(Self::Close),
            BUTTON_TRANSMUTE => Some(Self::Transmute),
            _ => None,
        }
    }
}

/// The cube interaction as the client saw it: opened by the server's 0x77 21, closed by the host or the server.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CubeSession {
    open: bool,
    opens: u32,
    close_deferrals: u32,
}

#[cfg(feature = "client")]
impl CubeSession {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Server opens so far: a new open after a local close opens the panel again; the close goes out once per open.
    pub fn opens(&self) -> u32 {
        self.opens
    }

    /// Identity of the currently open cube.
    pub fn opened(&self) -> Option<u32> {
        self.open.then_some(self.opens)
    }

    pub fn close_deferrals(&self) -> u32 {
        self.close_deferrals
    }

    /// Publish that an attempted close of this open wrote no bytes.
    pub fn defer_close(&mut self, opened: u32) {
        if self.opened() == Some(opened) {
            self.close_deferrals = self.close_deferrals.wrapping_add(1);
        }
    }

    /// Every parsed 0x77 action: 21 opens; 12 closes (the server holds no interaction). Others change nothing.
    pub fn on_trade_ui(&mut self, action: u8) {
        match action {
            UPDATEUI_OPENCUBE => {
                self.open = true;
                self.opens = self.opens.wrapping_add(1);
            }
            UPDATEUI_CLOSETRADE => self.open = false,
            _ => {}
        }
    }

    /// Server 0x62 (interaction stop) with its unit type: an item stop ends the cube interaction.
    pub fn on_interaction_stop(&mut self, unit_type: u8) {
        if unit_type == UNIT_ITEM {
            self.open = false;
        }
    }

    /// The host closes it (close written, game or act left, cube item gone).
    pub fn close(&mut self) {
        self.open = false;
    }
}

/// The confirmed state a cube request is checked against. The host fills it from state it already decodes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CubeFacts {
    /// [`CubeSession::is_open`].
    pub open: bool,
    /// A 0x77 trade request or window holds the interaction (`ui_commands::UiCommandGuard::trading`).
    pub trading: bool,
    /// An item command still waits for its answer (`item_commands`).
    pub item_pending: bool,
    /// Items on the published cube page; None = not published.
    pub items: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CubeRefusal {
    /// The server has not opened the cube (a button would abort the client under another interaction).
    Closed,
    /// A transmute still waits for its answer.
    AwaitingConfirmation,
    Trading,
    /// An item command still waits for its answer.
    ItemPending,
    /// The published cube is empty (the server does nothing).
    Empty,
    /// The cube page is not published.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CubeOutcome {
    /// The cube page changed after the request.
    Confirmed,
    /// No change: no recipe matched.
    TimedOut,
}

/// The one pending transmute.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CubeGuard {
    deadline_ms: Option<u64>,
}

#[cfg(feature = "client")]
impl CubeGuard {
    pub fn pending(&self) -> bool {
        self.deadline_ms.is_some()
    }

    /// True when [`CubeGuard::transmute`] would send now: the host arms the panel's Transmute with it.
    pub fn transmute_ready(&self, facts: &CubeFacts) -> bool {
        self.check(facts).is_ok()
    }

    /// Check the current open without touching a pending transmute.
    pub fn prepare_close(&self, facts: &CubeFacts) -> Result<CubeCommand, CubeRefusal> {
        if !facts.open {
            return Err(CubeRefusal::Closed);
        }
        Ok(CubeCommand::Close)
    }

    /// Close for protocol callers that perform their own write accounting.
    pub fn close(&mut self, facts: &CubeFacts) -> Result<CubeCommand, CubeRefusal> {
        let command = self.prepare_close(facts)?;
        self.cancel();
        Ok(command)
    }

    /// The Transmute button. On `Ok`, send it now.
    pub fn transmute(&mut self, facts: &CubeFacts, now_ms: u64) -> Result<CubeCommand, CubeRefusal> {
        self.transmute_with_timeout(facts, now_ms, CONFIRM_TIMEOUT_MS)
    }

    /// Like [`Self::transmute`], with an explicit silent-refusal timeout.
    pub fn transmute_with_timeout(&mut self, facts: &CubeFacts, now_ms: u64, timeout_ms: u64) -> Result<CubeCommand, CubeRefusal> {
        self.check(facts)?;
        self.deadline_ms = Some(now_ms.saturating_add(timeout_ms));
        Ok(CubeCommand::Transmute)
    }

    /// Any published change of the cube page's items (0x9C / 0x9D on page 3, an item removal from it).
    pub fn on_cube_items_changed(&mut self) -> Option<CubeOutcome> {
        self.deadline_ms.take().map(|_| CubeOutcome::Confirmed)
    }

    /// Call once per frame.
    pub fn tick(&mut self, now_ms: u64) -> Option<CubeOutcome> {
        let deadline = self.deadline_ms?;
        (now_ms >= deadline).then(|| {
            self.deadline_ms = None;
            CubeOutcome::TimedOut
        })
    }

    /// Ends the pending transmute (not written, game left, session closed).
    pub fn cancel(&mut self) -> bool {
        self.deadline_ms.take().is_some()
    }

    fn check(&self, facts: &CubeFacts) -> Result<(), CubeRefusal> {
        if !facts.open {
            return Err(CubeRefusal::Closed);
        }
        if self.deadline_ms.is_some() {
            return Err(CubeRefusal::AwaitingConfirmation);
        }
        if facts.trading {
            return Err(CubeRefusal::Trading);
        }
        if facts.item_pending {
            return Err(CubeRefusal::ItemPending);
        }
        match facts.items {
            None => Err(CubeRefusal::Unknown),
            Some(0) => Err(CubeRefusal::Empty),
            Some(_) => Ok(()),
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! Offline fixtures: synthetic wire bytes and made-up published state (no server).
    use super::*;

    fn open_with(items: usize) -> CubeFacts {
        CubeFacts { open: true, trading: false, item_pending: false, items: Some(items) }
    }

    #[test]
    fn encodes_the_cube_buttons() {
        assert_eq!(CubeCommand::Close.encode(), [0x4F, 23, 0, 0, 0, 0, 0]);
        assert_eq!(CubeCommand::Transmute.encode(), [0x4F, 24, 0, 0, 0, 0, 0]);
        for c in [CubeCommand::Close, CubeCommand::Transmute] {
            assert_eq!(CubeCommand::decode(&c.encode()), Some(c));
            let mut out = Vec::new();
            c.write(&mut out).unwrap();
            assert_eq!(out, c.encode());
        }
        assert_eq!(CubeCommand::decode(&[0x4F, 18, 0, 0, 0, 0, 0]), None, "the stash close");
        assert_eq!(CubeCommand::decode(&[0x4F, 24, 0, 0, 0, 1, 0]), None, "nonzero parameter");
        assert_eq!(CubeCommand::decode(&[0x4F, 24, 0]), None);
    }

    #[test]
    fn the_session_follows_the_server_open_and_the_closes() {
        let mut s = CubeSession::default();
        for action in [16, 17, 0] {
            s.on_trade_ui(action);
        }
        assert!(!s.is_open(), "stash and trade actions do not open the cube");
        s.on_trade_ui(UPDATEUI_OPENCUBE);
        assert_eq!((s.is_open(), s.opens()), (true, 1));
        s.on_interaction_stop(2);
        assert!(s.is_open(), "an object interaction stop is not the cube's");
        s.on_interaction_stop(UNIT_ITEM);
        assert!(!s.is_open());
        s.on_trade_ui(UPDATEUI_OPENCUBE);
        s.on_trade_ui(UPDATEUI_CLOSETRADE);
        assert_eq!((s.is_open(), s.opens()), (false, 2));
        s.on_trade_ui(UPDATEUI_OPENCUBE);
        s.close();
        assert_eq!((s.is_open(), s.opens()), (false, 3));
    }

    #[test]
    fn interaction_stop_frames_the_item_and_leaves_the_next_packet() {
        use crate::d2gs::{decode_world, WorldEvent};

        let stream = [0x62, UNIT_ITEM, 0x78, 0x56, 0x34, 0x12, 0xff, 0x04];
        assert!(decode_world(&stream[..6]).unwrap().is_none());
        let (event, length) = decode_world(&stream).unwrap().unwrap();
        assert_eq!(length, 7);
        assert!(matches!(event, WorldEvent::InteractionStopped { unit_type: UNIT_ITEM, id: 0x1234_5678 }));
        assert!(matches!(decode_world(&stream[length..]).unwrap(), Some((WorldEvent::LoadComplete, 1))));
    }

    #[test]
    fn transmute_waits_for_a_confirmed_open_and_one_answer() {
        let mut g = CubeGuard::default();
        assert_eq!(g.transmute(&CubeFacts::default(), 0), Err(CubeRefusal::Closed));
        assert_eq!(g.close(&CubeFacts::default()), Err(CubeRefusal::Closed));
        assert_eq!(g.transmute(&CubeFacts { trading: true, ..open_with(2) }, 0), Err(CubeRefusal::Trading));
        assert_eq!(g.transmute(&CubeFacts { item_pending: true, ..open_with(2) }, 0), Err(CubeRefusal::ItemPending));
        assert_eq!(g.transmute(&open_with(0), 0), Err(CubeRefusal::Empty));
        assert_eq!(g.transmute(&CubeFacts { items: None, ..open_with(0) }, 0), Err(CubeRefusal::Unknown));
        assert!(g.transmute_ready(&open_with(2)));
        assert_eq!(g.transmute(&open_with(2), 100), Ok(CubeCommand::Transmute));
        assert!(!g.transmute_ready(&open_with(2)));
        assert_eq!(g.transmute(&open_with(2), 200), Err(CubeRefusal::AwaitingConfirmation));
        assert_eq!(g.tick(100 + CONFIRM_TIMEOUT_MS - 1), None);
        assert_eq!(g.on_cube_items_changed(), Some(CubeOutcome::Confirmed));
        assert_eq!(g.on_cube_items_changed(), None, "nothing pending");
        // Snappy silent-refusal timeout for invalid recipes.
        assert_eq!(g.transmute_with_timeout(&open_with(1), 1000, TRANSMUTE_SILENT_TIMEOUT_MS), Ok(CubeCommand::Transmute));
        assert_eq!(g.tick(1000 + TRANSMUTE_SILENT_TIMEOUT_MS - 1), None);
        assert_eq!(g.tick(1000 + TRANSMUTE_SILENT_TIMEOUT_MS), Some(CubeOutcome::TimedOut));
        assert!(g.transmute_ready(&open_with(1)));
        g.transmute(&open_with(3), 1_000).unwrap();
        assert_eq!(g.tick(1_000 + CONFIRM_TIMEOUT_MS), Some(CubeOutcome::TimedOut), "no recipe: silence");
        g.transmute(&open_with(3), 5_000).unwrap();
        assert_eq!(g.close(&open_with(3)), Ok(CubeCommand::Close), "the close ends the wait");
        assert!(!g.pending() && !g.cancel());
    }
}
