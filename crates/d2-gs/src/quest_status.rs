//! Quest log status messages from the game server: 0x52 (status of every quest), 0x5D (one quest message) and 0x50
//! (quest-specific values). Together with 0x28 (`crate::quest_record`), they make up the quest state for the
//! Quest Log. This module only decodes and keeps the server's values. Turning them into icons or text is client logic
//! that is not known. No network I/O, no UI dependency.
//!
//! 1.14d behaviour:
//! - Sizes: 0x50 = 15, 0x52 = 42 and 0x5D = 6 bytes.
//! - 0x52: id, then a 41-entry quest list, indexed by the quest's status filter, which is its quest record index.
//!   - Only one sender, which first sends the player's 0x28 record (unit type 6, the game difficulty), then 0x50
//!     when it has values, then 0x52.
//!   - Each entry is the quest's last server state, filtered per quest or by the generic status refresh. A quest
//!     without a state is 0.
//!   - The sender runs only for client message 0x40 (request quest data, 1 byte).
//! - 0x5D: id, quest id (the quest chain number), flags (low byte of the quest's flags), state, then a u16. Two
//!   kinds of sender:
//!   - The status cycler: sent only while the player is in the quest's act. State = the same filtered status as
//!     0x52. The u16 is the Den of Evil monsters left (filter 1) or the soldiers left (filter 36), else 0.
//!   - Quest-specific sends, e.g. Cain (flags 1), The Tainted Sun (flags 16 and 1), Khalim's Flail, Diablo (flags 2,
//!     followed by 0x61), the soldiers (flags 2) and the Prison of Ice (flags 1). They carry state 0. Their client
//!     meaning is not known, so a 0x5D is kept as sent and is never merged into the 0x52 list (rule below).
//! - 0x50: id, quest id (u16), then 12 bytes whose layout depends on the quest id (a union):
//!   - 1: monsters left, Tal Rasha tomb offset, soldiers left;
//!   - 2: hireling;
//!   - 4: Cairn Stone order (5 u16);
//!   - 13: tomb offset;
//!   - 36: zoo monster.
//!   The bytes are kept raw.
//! - Quest id to status index: the server's quest init table, pairs of (quest chain number, quest record index), see
//!   [`status_index`]. The 1.14d respec (quest 30, record index 41) has no row there, so it has no quest object and
//!   no 0x52 / 0x5D entry.
//!
//! Rules ([`QuestStatusState`]):
//! - The 0x52 list replaces the stored list. Every accepted message bumps the revision.
//! - A 0x5D is stored as the last message of its quest id. The 0x52 list is not changed, because the quest-specific
//!   sends carry state 0, and treating it as a status would be a guess.
//! - A 0x50 is stored as the last values of its quest id.
//! - A 0x29 (`crate::quest_record::parse_game_quest_flags`, the game's own quest flags) replaces the stored game
//!   record.
//! - Order: the client rule for 0x5D depends on arrival order (whether the log is open, a Den count before or after
//!   a 0x50). Every accepted 0x52 / 0x5D / 0x50 / 0x29 is also appended to
//!   [`QuestStatusState::events`] with a sequence number that grows by one per message and never repeats within the
//!   session. A reader applies the events after the last `seq` it applied.
//! - Policy: only the last [`QUEST_EVENT_HISTORY`] events are kept. A reader whose last `seq` is older than
//!   [`QuestStatusState::first_seq`] has missed events and restarts from the stored state (last 0x52, game record).
//! - The state belongs to one game session, that is one character at one difficulty. Nothing resets it on an act
//!   load. A new session starts empty.
//!
//! - The player's 0x28 record (`ClientWorld` feeds [`QuestStatusState::on_player_record`]) is an event too, so a
//!   reader applies a 0x5D with the record that was current when it arrived (the Den count rule reads the Den word).
//!
//! NPC quest messages (client 0x31; [`QuestTextState`]):
//! - Server: client 0x31 (9 bytes: id, NPC GUID i32, message i32; the server reads the message as
//!   u16) looks the GUID up as a monster (-1: no unit) and runs the quests' scroll-message callbacks with the NPC's
//!   class and the message. Example: Den of Evil, Akara's message 64 starts the quest (Akara activated, the speeches
//!   of the other NPCs, a new 0x27 and a 0x29), message 76 gives the reward.
//! - The messages come from the server's 0x27 (`crate::npc_menu::NpcInfo`): the NPC interaction builds its message
//!   list from the quests' NPC message tables (rows of (menu, string id); menu 1 is sent as 0). Den of Evil: Akara 64
//!   menu 0, then 65 menu 2 for every town NPC after activation, then Akara 76 menu 0. Monster speeches use menu 3.
//! - The string id is the string table `id` (64 `A1Q1InitAkara`, 65 `A1Q1AfterInitAkara`, 76 `A1Q1SuccessfulAkara`;
//!   3724 `qstsxxx` is the server's fallback id for a missing menu 2 row).
//! - Rules: every 0x27 replaces the offer (one dialog at a time). A 0x31 is written only for a text the
//!   current offer of a monster lists, once per text and offer ([`QuestTextState::confirm`]). The offer ends on
//!   the unit's removal (0x0A) and on an act load.
//! - Unknown: when the client sends the 0x31 (on showing the text, at its end or on a skip; which menu kinds);
//!   whether a 0x27 of another unit type (an object scroll) is answered and with which id; the menu kinds'
//!   presentation; the number at the start of the texts.
//!
//! Unknown:
//! - when the client sends 0x40 (presumably when the Quest Log opens and after an NPC quest message, 0x31);
//! - how the client applies a 0x5D;
//! - the status values' text and icons.

#[cfg(feature = "client")]
use std::collections::{BTreeMap, VecDeque};

use crate::quest_record::QuestRecord;

/// How many quest events [`QuestStatusState::events`] keeps (oldest dropped first).
pub const QUEST_EVENT_HISTORY: usize = 256;

/// One accepted quest message, as sent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuestEventKind {
    Status52(QuestLogStatus),
    Status5D(QuestStatusMessage),
    Values50(QuestValues),
    GameFlags29(QuestRecord),
    /// The player's own record (0x28, unit type 6).
    Record28(QuestRecord),
}

/// One accepted quest message in arrival order (module rules).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestEvent {
    /// 1 for the session's first message, then one more per message.
    pub seq: u64,
    pub kind: QuestEventKind,
}

/// Server message id: quest-specific values.
pub const SRV_QUEST_VALUES: u8 = 0x50;
pub const QUEST_VALUES_LEN: usize = 15;
/// Server message id: status of every quest.
pub const SRV_QUEST_LOG_STATUS: u8 = 0x52;
pub const QUEST_LOG_STATUS_LEN: usize = 42;
/// Entries of 0x52 (41).
pub const QUEST_STATUS_ENTRIES: usize = 41;
/// Server message id: one quest message.
pub const SRV_QUEST_STATUS: u8 = 0x5D;
pub const QUEST_STATUS_LEN: usize = 6;

/// The server's quest init table: (quest chain number, quest record index) in table order.
const QUEST_INIT: [(u8, u8); 36] = [
    (0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5), (6, 6),
    (7, 8), (8, 9), (9, 10), (10, 11), (11, 12), (12, 13), (13, 14),
    (26, 30), (27, 31),
    (14, 16), (15, 17), (16, 18), (17, 19), (18, 20), (19, 21), (20, 22),
    (28, 32),
    (21, 24), (22, 25), (23, 26), (24, 27),
    (25, 29),
    (29, 33),
    (31, 35), (32, 36), (33, 37), (34, 38), (35, 39), (36, 40),
];

/// The 0x52 index (quest record index) of a quest chain number; `None` for an id that is not in the table.
pub fn status_index(quest_id: u8) -> Option<u8> {
    QUEST_INIT.iter().find(|&&(id, _)| id == quest_id).map(|&(_, index)| index)
}

/// Server message 0x52.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuestLogStatus {
    pub status: [u8; QUEST_STATUS_ENTRIES],
}

impl QuestLogStatus {
    /// `packet` = the whole 42-byte message, id included.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != QUEST_LOG_STATUS_LEN || packet[0] != SRV_QUEST_LOG_STATUS {
            return None;
        }
        Some(Self { status: packet[1..].try_into().ok()? })
    }

    /// The status of quest record index `index`; `None` past the list.
    pub fn get(&self, index: u8) -> Option<u8> {
        self.status.get(usize::from(index)).copied()
    }
}

/// Server message 0x5D.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuestStatusMessage {
    /// Quest chain number.
    pub quest_id: u8,
    pub flags: u8,
    pub state: u8,
    /// Monsters or soldiers left for the status sender (module note), else 0.
    pub count: u16,
}

impl QuestStatusMessage {
    /// `packet` = the whole 6-byte message, id included.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        let &[SRV_QUEST_STATUS, quest_id, flags, state, c0, c1] = packet else { return None };
        Some(Self { quest_id, flags, state, count: u16::from_le_bytes([c0, c1]) })
    }
}

/// Server message 0x50, payload raw (module note).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuestValues {
    pub quest_id: u16,
    pub payload: [u8; 12],
}

impl QuestValues {
    /// `packet` = the whole 15-byte message, id included.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != QUEST_VALUES_LEN || packet[0] != SRV_QUEST_VALUES {
            return None;
        }
        Some(Self { quest_id: u16::from_le_bytes([packet[1], packet[2]]), payload: packet[3..].try_into().ok()? })
    }

    /// u16 LE word `i` (0..6) of the payload.
    pub fn word(&self, i: usize) -> Option<u16> {
        Some(u16::from_le_bytes([*self.payload.get(2 * i)?, *self.payload.get(2 * i + 1)?]))
    }
}

/// The server's quest log state of one game session (module rules).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QuestStatusState {
    status: Option<QuestLogStatus>,
    last_log_status_seq: u64,
    messages: BTreeMap<u8, QuestStatusMessage>,
    values: BTreeMap<u16, QuestValues>,
    game_flags: Option<QuestRecord>,
    events: VecDeque<QuestEvent>,
    last_seq: u64,
    revision: u32,
}

#[cfg(feature = "client")]
impl QuestStatusState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_log_status(&mut self, status: &QuestLogStatus) {
        self.status = Some(*status);
        self.push(QuestEventKind::Status52(*status));
        self.last_log_status_seq = self.last_seq;
    }

    pub fn on_status(&mut self, message: &QuestStatusMessage) {
        self.messages.insert(message.quest_id, *message);
        self.push(QuestEventKind::Status5D(*message));
    }

    pub fn on_values(&mut self, values: &QuestValues) {
        self.values.insert(values.quest_id, *values);
        self.push(QuestEventKind::Values50(*values));
    }

    /// Server message 0x29 (`crate::quest_record::parse_game_quest_flags`).
    pub fn on_game_flags(&mut self, record: &QuestRecord) {
        self.game_flags = Some(record.clone());
        self.push(QuestEventKind::GameFlags29(record.clone()));
    }

    /// Server message 0x28 for the player (`crate::quest_record::QuestInfo::player_record`): only its place in the
    /// order is kept here; the record itself belongs to the game state owner.
    pub fn on_player_record(&mut self, record: &QuestRecord) {
        self.push(QuestEventKind::Record28(record.clone()));
    }

    /// The game's quest flags from the last 0x29, if any.
    pub fn game_flags(&self) -> Option<&QuestRecord> {
        self.game_flags.as_ref()
    }

    /// The kept events in arrival order (module rules).
    pub fn events(&self) -> impl Iterator<Item = &QuestEvent> {
        self.events.iter()
    }

    /// The kept events after `seq` (0: all), in arrival order.
    pub fn events_after(&self, seq: u64) -> impl Iterator<Item = &QuestEvent> {
        self.events.iter().filter(move |e| e.seq > seq)
    }

    /// The `seq` of the newest message (0 before the first one).
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// The oldest kept `seq`; `None` before the first message. A reader that applied up to `seq` has missed events
    /// when `seq + 1 < first_seq`.
    pub fn first_seq(&self) -> Option<u64> {
        self.events.front().map(|e| e.seq)
    }

    /// Sequence of the latest 0x52 (0 before the first one), retained after it leaves the event history.
    pub fn last_log_status_seq(&self) -> u64 {
        self.last_log_status_seq
    }

    /// The last 0x52 list, if any.
    pub fn log_status(&self) -> Option<&QuestLogStatus> {
        self.status.as_ref()
    }

    /// The last 0x5D of each quest id, ascending.
    pub fn messages(&self) -> impl Iterator<Item = &QuestStatusMessage> {
        self.messages.values()
    }

    /// The last 0x50 of each quest id, ascending.
    pub fn values(&self) -> impl Iterator<Item = &QuestValues> {
        self.values.values()
    }

    /// Changes with every accepted message.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    fn push(&mut self, kind: QuestEventKind) {
        self.last_seq += 1;
        if self.events.len() == QUEST_EVENT_HISTORY {
            self.events.pop_front();
        }
        self.events.push_back(QuestEvent { seq: self.last_seq, kind });
        self.revision = self.revision.wrapping_add(1);
    }
}

/// Client message id: quest message (the player saw an NPC's quest text).
pub const CLT_QUEST_MESSAGE: u8 = 0x31;
pub const QUEST_MESSAGE_LEN: usize = 9;

/// Client 0x31: the NPC's GUID and the text's string id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuestMessage {
    pub npc: u32,
    pub message: u16,
}

impl QuestMessage {
    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; QUEST_MESSAGE_LEN] {
        let mut b = [0u8; QUEST_MESSAGE_LEN];
        b[0] = CLT_QUEST_MESSAGE;
        b[1..5].copy_from_slice(&self.npc.to_le_bytes());
        b[5..9].copy_from_slice(&u32::from(self.message).to_le_bytes());
        b
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        output.write_all(&self.encode())
    }

    /// The server reads the message as u16 at offset 5; the upper half is written 0.
    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != QUEST_MESSAGE_LEN || b[0] != CLT_QUEST_MESSAGE {
            return None;
        }
        Some(QuestMessage { npc: u32::from_le_bytes([b[1], b[2], b[3], b[4]]), message: u16::from_le_bytes([b[5], b[6]]) })
    }
}

/// One text row of a 0x27: the menu kind as sent and the string id (module note).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuestText {
    pub menu: u8,
    pub string_id: u16,
}

/// The texts the last 0x27 offered (module note).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestTextOffer {
    /// the 0x27's unit type (1: monster)
    pub unit_type: u8,
    /// the 0x27's GUID (u32::MAX: no unit)
    pub unit: u32,
    /// 1 for the session's first offer, then one more per 0x27 with texts
    pub offer: u32,
    /// the rows the count names, in the server's order
    pub texts: Vec<QuestText>,
    /// the string ids already answered with a 0x31 in this offer
    pub answered: Vec<u16>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuestMessageRefused {
    /// No 0x27 with texts is current.
    NoOffer,
    /// The current offer is not a monster's (handling unknown, module note).
    NotMonster { unit_type: u8 },
    /// The current offer belongs to another unit.
    OtherUnit { offered: u32 },
    /// The shown line belongs to an older offer, possibly from the same NPC.
    StaleOffer { current: u32 },
    /// The current offer does not list the text.
    NotOffered(u16),
    /// The server listed the text only in a menu kind whose handling is unknown.
    UnsupportedMenu(u16),
    /// The text was already answered in this offer.
    AlreadySent(u16),
}

/// The NPC quest texts of the current dialog and their 0x31 answers (module note).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct QuestTextState {
    offer: Option<QuestTextOffer>,
    offers: u32,
}

#[cfg(feature = "client")]
impl QuestTextState {
    pub fn new() -> Self {
        Self::default()
    }

    /// A server 0x27: its texts replace the offer; a 0x27 without texts ends it.
    pub fn on_npc_info(&mut self, info: &crate::npc_menu::NpcInfo) {
        let texts: Vec<QuestText> = info.rows().iter().map(|&(menu, string_id)| QuestText { menu, string_id }).collect();
        if texts.is_empty() {
            self.offer = None;
            return;
        }
        self.offers = self.offers.wrapping_add(1);
        self.offer = Some(QuestTextOffer { unit_type: info.unit_type, unit: info.guid, offer: self.offers, texts, answered: Vec::new() });
    }

    pub fn offer(&self) -> Option<&QuestTextOffer> {
        self.offer.as_ref()
    }

    /// A kind-0 speech or a chosen kind-2 topic from `offer_id` was shown. Reserve its 0x31 once.
    /// Keep that reservation if the write fails, since a partial write cannot establish what the server saw.
    pub fn confirm(&mut self, unit: u32, offer_id: u32, string_id: u16) -> Result<QuestMessage, QuestMessageRefused> {
        let offer = self.offer.as_mut().ok_or(QuestMessageRefused::NoOffer)?;
        if offer.unit_type != crate::npc_menu::UNIT_MONSTER {
            return Err(QuestMessageRefused::NotMonster { unit_type: offer.unit_type });
        }
        if offer.unit != unit {
            return Err(QuestMessageRefused::OtherUnit { offered: offer.unit });
        }
        if offer.offer != offer_id {
            return Err(QuestMessageRefused::StaleOffer { current: offer.offer });
        }
        let mut rows = offer.texts.iter().filter(|t| t.string_id == string_id).peekable();
        if rows.peek().is_none() {
            return Err(QuestMessageRefused::NotOffered(string_id));
        }
        if !rows.any(|t| matches!(t.menu, 0 | 2)) {
            return Err(QuestMessageRefused::UnsupportedMenu(string_id));
        }
        if offer.answered.contains(&string_id) {
            return Err(QuestMessageRefused::AlreadySent(string_id));
        }
        offer.answered.push(string_id);
        Ok(QuestMessage { npc: unit, message: string_id })
    }

    /// A unit's removal (0x0A): its offer ends.
    pub fn on_removed(&mut self, unit_type: u8, guid: u32) {
        if self.offer.as_ref().is_some_and(|o| o.unit_type == unit_type && o.unit == guid) {
            self.offer = None;
        }
    }

    pub fn reset_act(&mut self) {
        self.offer = None;
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    //! Messages in the 0x50 / 0x52 / 0x5D layouts of the module note.
    use super::*;

    /// 0x52 with Den of Evil (index 1) = 2 and Andariel (index 6) = 13.
    pub(crate) fn log_status() -> Vec<u8> {
        let mut p = vec![0u8; QUEST_LOG_STATUS_LEN];
        p[0] = SRV_QUEST_LOG_STATUS;
        p[1 + 1] = 2;
        p[1 + 6] = 13;
        p
    }

    pub(crate) fn status(quest_id: u8, flags: u8, state: u8, count: u16) -> Vec<u8> {
        let [c0, c1] = count.to_le_bytes();
        vec![SRV_QUEST_STATUS, quest_id, flags, state, c0, c1]
    }

    /// 0x50 for quest id 1: 17 monsters left, tomb offset 3, 15 soldiers left.
    pub(crate) fn values() -> Vec<u8> {
        let mut p = vec![SRV_QUEST_VALUES, 1, 0];
        for w in [17u16, 3, 15, 0, 0, 0] {
            p.extend_from_slice(&w.to_le_bytes());
        }
        p
    }

    #[test]
    fn layouts_and_lengths() {
        let s = QuestLogStatus::parse(&log_status()).unwrap();
        assert_eq!((s.get(1), s.get(6), s.get(0), s.get(40), s.get(41)), (Some(2), Some(13), Some(0), Some(0), None));
        assert_eq!(QuestLogStatus::parse(&log_status()[..41]), None);
        let m = QuestStatusMessage::parse(&status(1, 0x81, 2, 300)).unwrap();
        assert_eq!(m, QuestStatusMessage { quest_id: 1, flags: 0x81, state: 2, count: 300 });
        assert_eq!(QuestStatusMessage::parse(&status(1, 0, 0, 0)[..5]), None);
        let v = QuestValues::parse(&values()).unwrap();
        assert_eq!((v.quest_id, v.word(0), v.word(1), v.word(2), v.word(6)), (1, Some(17), Some(3), Some(15), None));
        let mut other = values();
        other[0] = SRV_QUEST_LOG_STATUS;
        assert_eq!(QuestValues::parse(&other), None);
    }

    #[test]
    fn quest_ids_map_to_record_indices_as_the_init_table() {
        let cases = [(1, 1), (6, 6), (7, 8), (8, 9), (13, 14), (14, 16), (20, 22), (21, 24), (24, 27), (25, 29), (28, 32), (29, 33), (31, 35), (32, 36), (36, 40)];
        for (id, index) in cases {
            assert_eq!(status_index(id), Some(index), "quest id {id}");
        }
        assert_eq!((status_index(30), status_index(37)), (None, None), "respec has no init row");
        let mut indices: Vec<_> = QUEST_INIT.iter().map(|&(_, i)| i).collect();
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(indices.len(), QUEST_INIT.len(), "one index per quest");
    }

    #[test]
    fn state_keeps_the_list_and_raw_messages_apart() {
        let mut st = QuestStatusState::new();
        assert_eq!((st.log_status(), st.revision()), (None, 0));
        st.on_log_status(&QuestLogStatus::parse(&log_status()).unwrap());
        st.on_status(&QuestStatusMessage::parse(&status(4, 1, 0, 0)).unwrap()); // Cain, quest-specific send
        assert_eq!(st.log_status().and_then(|s| s.get(4)), Some(0));
        st.on_status(&QuestStatusMessage::parse(&status(1, 0, 3, 5)).unwrap());
        assert_eq!(st.log_status().and_then(|s| s.get(1)), Some(2), "a 0x5D does not change the 0x52 list");
        st.on_status(&QuestStatusMessage::parse(&status(1, 0, 4, 0)).unwrap());
        let last: Vec<_> = st.messages().map(|m| (m.quest_id, m.state, m.count)).collect();
        assert_eq!(last, [(1, 4, 0), (4, 0, 0)], "the last message per quest id");
        st.on_values(&QuestValues::parse(&values()).unwrap());
        assert_eq!((st.values().count(), st.revision()), (1, 5));
    }

    /// The 0x5D client rule needs arrival order: every message is kept once, in order, with its
    /// sequence number; 0x29 replaces the game record; the history is bounded.
    #[test]
    fn events_keep_arrival_order_and_the_game_record() {
        use crate::quest_record::{parse_game_quest_flags, tests::game_quest_flags};
        let mut st = QuestStatusState::new();
        assert_eq!((st.first_seq(), st.events().count(), st.game_flags()), (None, 0, None));
        let game = parse_game_quest_flags(&game_quest_flags()).unwrap();
        st.on_game_flags(&game); // join: 0x5E, 0x28, 0x29
        st.on_status(&QuestStatusMessage::parse(&status(1, 0x20, 2, 4)).unwrap()); // Den count before the 0x50
        st.on_values(&QuestValues::parse(&values()).unwrap());
        st.on_status(&QuestStatusMessage::parse(&status(1, 0x20, 2, 3)).unwrap());
        st.on_log_status(&QuestLogStatus::parse(&log_status()).unwrap());
        let order: Vec<_> = st
            .events()
            .map(|e| match &e.kind {
                QuestEventKind::GameFlags29(_) => (e.seq, 0x29, 0),
                QuestEventKind::Status5D(m) => (e.seq, 0x5D, m.count),
                QuestEventKind::Values50(v) => (e.seq, 0x50, v.word(0).unwrap()),
                QuestEventKind::Status52(_) => (e.seq, 0x52, 0),
                QuestEventKind::Record28(_) => (e.seq, 0x28, 0),
            })
            .collect();
        assert_eq!(order, [(1, 0x29, 0), (2, 0x5D, 4), (3, 0x50, 17), (4, 0x5D, 3), (5, 0x52, 0)]);
        assert_eq!(st.messages().count(), 1, "the per-quest last message stays as before");
        assert_eq!(st.events_after(3).map(|e| e.seq).collect::<Vec<_>>(), [4, 5]);
        assert_eq!(st.last_seq(), 5);
        assert_eq!((st.game_flags().and_then(|g| g.flag(1, 13)), st.revision()), (Some(true), 5));

        let mut later = game_quest_flags();
        later[1 + 3] = 0;
        st.on_game_flags(&parse_game_quest_flags(&later).unwrap()); // after an NPC's 0x27
        assert_eq!(st.game_flags().and_then(|g| g.flag(1, 13)), Some(false), "each 0x29 replaces the game record");

        for _ in 0..QUEST_EVENT_HISTORY {
            st.on_status(&QuestStatusMessage::parse(&status(4, 1, 0, 0)).unwrap());
        }
        let last = 6 + QUEST_EVENT_HISTORY as u64;
        assert_eq!((st.events().count(), st.first_seq(), st.events().last().map(|e| e.seq)), (QUEST_EVENT_HISTORY, Some(last - QUEST_EVENT_HISTORY as u64 + 1), Some(last)));
    }

    /// Several quest updates in one burst keep their order with the player's 0x28 between them (an NPC interaction
    /// after the quest started: 0x27, 0x29, 0x28, then the cycler's 0x5D).
    #[test]
    fn the_player_record_takes_its_place_in_the_order() {
        let mut st = QuestStatusState::new();
        let mut den = [0u8; crate::quest_record::QUEST_RECORD_BYTES];
        den[2] = 0x04;
        let record = QuestRecord::from_bytes(&den).unwrap();
        st.on_game_flags(&record);
        st.on_player_record(&record);
        st.on_status(&QuestStatusMessage::parse(&status(1, 0x20, 2, 5)).unwrap());
        st.on_status(&QuestStatusMessage::parse(&status(1, 0x20, 2, 4)).unwrap());
        let kinds: Vec<_> = st
            .events()
            .map(|e| match &e.kind {
                QuestEventKind::GameFlags29(_) => (e.seq, 0x29, 0),
                QuestEventKind::Record28(r) => (e.seq, 0x28, r.word(1).unwrap()),
                QuestEventKind::Status5D(m) => (e.seq, 0x5D, m.count),
                _ => (e.seq, 0, 0),
            })
            .collect();
        assert_eq!(kinds, [(1, 0x29, 0), (2, 0x28, 4), (3, 0x5D, 5), (4, 0x5D, 4)]);
        assert_eq!(st.messages().count(), 1, "the per-quest last message keeps only the second count");
    }

    /// Client 0x31 against the 0x27 that offered the texts (Den of Evil rows of the module note; arbitrary GUIDs).
    #[test]
    fn quest_messages_answer_the_offered_texts_once() {
        use crate::npc_menu::{NpcInfo, UNIT_MONSTER};
        let akara = |guid: u32, rows: &[(u8, u16)]| {
            let mut messages = [(0, 0); crate::npc_menu::NPC_INFO_MESSAGES];
            messages[..rows.len()].copy_from_slice(rows);
            NpcInfo { unit_type: UNIT_MONSTER, guid, count: rows.len() as u8, messages }
        };
        let m = QuestMessage { npc: 0x0102_0304, message: 64 };
        assert_eq!(m.encode(), [0x31, 4, 3, 2, 1, 64, 0, 0, 0]);
        assert_eq!(QuestMessage::decode(&m.encode()), Some(m));
        assert_eq!(QuestMessage::decode(&m.encode()[..8]), None);

        let mut t = QuestTextState::new();
        assert_eq!(t.confirm(7, 1, 64), Err(QuestMessageRefused::NoOffer));
        t.on_npc_info(&akara(7, &[(0, 64)])); // first interaction: the intro
        assert_eq!((t.offer().map(|o| o.offer), t.offer().map(|o| o.texts.clone())), (Some(1), Some(vec![QuestText { menu: 0, string_id: 64 }])));
        assert_eq!(t.confirm(8, 1, 64), Err(QuestMessageRefused::OtherUnit { offered: 7 }));
        assert_eq!(t.confirm(7, 1, 65), Err(QuestMessageRefused::NotOffered(65)));
        assert_eq!(t.confirm(7, 1, 64), Ok(QuestMessage { npc: 7, message: 64 }));
        assert_eq!(t.confirm(7, 1, 64), Err(QuestMessageRefused::AlreadySent(64)), "one 0x31 per text and offer");
        assert_eq!(t.offer().map(|o| o.answered.clone()), Some(vec![64]));

        t.on_npc_info(&akara(7, &[(2, 65)])); // QUESTS_NPCActivateSpeeches: a new 0x27
        assert_eq!(t.offer().map(|o| o.offer), Some(2));
        assert_eq!(t.confirm(7, 2, 65), Ok(QuestMessage { npc: 7, message: 65 }));
        t.on_removed(2, 7);
        assert!(t.offer().is_some(), "an object with the same GUID");
        t.on_removed(UNIT_MONSTER, 7);
        assert_eq!(t.confirm(7, 2, 65), Err(QuestMessageRefused::NoOffer));

        t.on_npc_info(&NpcInfo { unit_type: 2, guid: u32::MAX, count: 1, messages: [(0, 100), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)] });
        assert_eq!(
            t.confirm(u32::MAX, 3, 100),
            Err(QuestMessageRefused::NotMonster { unit_type: 2 }),
            "object scroll: handling unknown"
        );
        t.on_npc_info(&akara(9, &[]));
        assert_eq!(t.offer(), None, "a 0x27 without texts ends the offer");
        t.on_npc_info(&akara(9, &[(0, 76)]));
        t.reset_act();
        assert_eq!(t.offer(), None);
    }
}
