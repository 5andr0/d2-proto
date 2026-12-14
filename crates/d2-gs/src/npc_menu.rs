//! The town NPC menu: the server's NPC interaction start (0x27), the menu entries of each NPC class, and the
//! client's interact / start / choose / cancel messages. Only the store entries (Trade, Trade/Repair, Gamble) are
//! supported; every other entry is listed but unavailable. Nothing here buys, sells or prices anything.
//!
//! Client menu table (record layout as described in The Phrozen Keep thread "NPC menu table"; each entry is shown
//! by its string table index, checked against the installed tables in `tests/npc_menu_strings.rs`):
//! - The client holds one 39-byte record per NPC class: class id (monstats row), count, five entry string ids, five
//!   callbacks, a flag byte. 48 records. The count is the number of named entries plus one; the extra row is not
//!   named in the table (probably the menu's closing "Cancel" row).
//! - The Trade and Trade/Repair entries share one callback. It opens the NPC shop UI and sends client 0x38 with
//!   action 1, the NPC GUID and item 0. The Gamble callback sets the gamble flag, opens the same UI and sends 0x38
//!   with action 2, the NPC GUID and item 0. If the NPC unit is gone, both close the menu and send nothing.
//! - Class 257 (Halbu) has two records (Trade/Repair; then Talk). The table is read by first match (the first row
//!   whose class matches), so the second record is never reached and Halbu's menu is Trade/Repair and Cancel,
//!   without Talk (public community documentation agrees that Halbu offers only Trade/Repair). The server takes no
//!   part: it starts the interaction (0x27); the menu comes from this table.
//! - Akara's respec row ("Reset Stat/Skill Points", string 0x2BA0) is not in the table and has no [`MenuEntry`]:
//!   the client adds it at run time as Akara's third row (after Talk and Trade, before Cancel) when Den of Evil
//!   (record 1) has flag 0 (reward granted) in the NPC record (the 0x28 sent with the 0x27). It then hides the row
//!   when the respec record (41) has flag 0, and shows it when that record has flag 1 (reward pending) or, without
//!   flag 1, when the game is Hell. Choosing it opens a confirmation dialog: the row label as title, then OK
//!   (0x0D49) and Cancel (0x0D48). Cancel shows the menu again and sends nothing. OK closes the dialog and the
//!   interaction, which sends the 0x30 (unit type 1, NPC GUID), then sends 0x38 with action 0, the NPC GUID and
//!   item 0 (`c2s::NpcTrade`).
//!
//! Server (1.14d):
//! - Client 0x13 (interact with a unit; 9 bytes: id, unit type u32, GUID u32) on a monster: farther than 50 -> 1.
//!   Within 6 and the player not busy -> the NPC interaction starts. Below 9 -> the player walks to it and the
//!   interaction waits for the arrival.
//! - The NPC interaction start (once per player and NPC, not while the player interacts with another unit, the
//!   NPC alive and flagged `interact`) adds the interaction entry, sets the player's interact info and sends 0x27
//!   (40 bytes: id, unit type u8, GUID u32, message list: count u8, pad, 8 x {menu u8, pad, string id u16}), the
//!   quest flags and 0x28.
//! - Client 0x2F (init entity chat; 9 bytes: id, unit type, GUID): within 10 subtiles it activates the entry (first
//!   time: the NPC heal). A 0x38 trade / gamble moves an activated entry to trading.
//! - Client 0x38 trade / gamble: `merchant` module. The server's trade NPCs are exactly the table's Trade and
//!   Trade/Repair classes; its gamble NPCs are exactly the table's Gamble classes (checked by a test below).
//! - Client 0x30 (terminate entity chat) ends the entry and resets the interact info.
//! - The respec: Den of Evil's reward at Akara sets the respec record's flags 14 (completed now) and 1 (reward
//!   pending) in the record of the game's difficulty, in every difficulty, together with the skill point. A 0x38 to
//!   Akara with an action other than 1..3 (no open interaction needed) takes the respec path: in Hell, with Den of
//!   Evil flag 0 and the respec record without flags 0 and 1, the server first sets flags 14 and 1 (characters
//!   that finished Den of Evil without the respec reward). Then, with flag 1, it clears the skills (each learned
//!   skill: 0x21 at level 0, sent at once; the skill points come back), resets the four attributes to the class
//!   base (the stat points come back), sets flag 0 and clears flag 1. With the next unit update the player alone
//!   gets event sound 2 (0x2C), then the changed stats. Without flag 1 nothing happens. No reply and no quest
//!   record message: the client sees the new flags in the next interaction's 0x28.
//!
//! Public protocol documentation (BNetDocs: C>S 0x2F "D2GS_NPCINIT", C>S 0x30 "D2GS_NPCCANCEL"): 0x2F is
//! sent after 0x13, when the dialog opens; 0x30 cancels the NPC interaction.
//!
//! Client rules (tests below):
//! - [`NpcMenuSession::interact`] writes 0x13 for a monster and remembers it.
//! - A 0x27 for a monster opens the menu when the client knows the unit's class and the class has a menu
//!   (quest message rows are kept, not drawn). The host then writes the returned 0x2F.
//! - A choice of Trade, Trade/Repair or Gamble closes the menu and returns the store open for the `merchant` owner;
//!   any other entry is refused (`Unsupported`) and the menu stays open.
//! - Cancel closes the menu and returns the 0x30. The menu also closes on the NPC's 0x0A and on an act load.
//!
//! Talk (module [`talk`]): with [`NpcMenuSession::enable_talk`] on, Talk is available for an NPC with a talk
//! record (all 46 records; the Act 2 guards 377 and 378 have none) and
//! [`NpcMenuSession::talk`] opens its submenu (Introduction, Gossip, quest topics listed unavailable, Back);
//! [`NpcMenuSession::choose`] keeps refusing Talk (`Unsupported`), so a host without the talk path is unchanged.
//!
//! Unknown: the menu entries added at run time other than the respec row (for example Hire at Kashya, Resurrect,
//! Imbue, Add Sockets, Personalize, Go East, Sail East), the meaning of the flag byte and the quest message rows.

#[cfg(feature = "client")]
use std::io::{self, Write};

pub mod talk;

#[cfg(feature = "client")]
use self::talk::{OpenTalk, Speech, SpeechKind, TalkFacts, TalkRefused, TalkRow, TalkState, UnitSeed};

/// Client 0x13 interact with entity.
pub const CLT_INTERACT: u8 = 0x13;
pub const INTERACT_LEN: usize = 9;
/// Client 0x2F start of the entity chat.
pub const CLT_NPC_INIT: u8 = 0x2F;
pub const NPC_INIT_LEN: usize = 9;
/// Client 0x30 end of the entity chat (also `merchant::MerchantCommand::End`).
pub const CLT_NPC_CANCEL: u8 = 0x30;
/// Server 0x27 NPC interaction start (40 bytes).
pub const SRV_NPC_INFO: u8 = 0x27;
pub const NPC_INFO_LEN: usize = 40;
pub const NPC_INFO_MESSAGES: usize = 8;
pub const UNIT_MONSTER: u8 = 1;

/// One menu entry of the table, by its string id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuEntry {
    Talk,
    Trade,
    TradeRepair,
    Imbue,
    Gamble,
    Hire,
    GoEast,
    GoWest,
    IdentifyItems,
    SailEast,
    SailWest,
    ResurrectMerc,
    AddSockets,
    Personalize,
    TravelToHarrogath,
}

impl MenuEntry {
    pub const ALL: [MenuEntry; 15] = [
        MenuEntry::Talk,
        MenuEntry::Trade,
        MenuEntry::TradeRepair,
        MenuEntry::Imbue,
        MenuEntry::Gamble,
        MenuEntry::Hire,
        MenuEntry::GoEast,
        MenuEntry::GoWest,
        MenuEntry::IdentifyItems,
        MenuEntry::SailEast,
        MenuEntry::SailWest,
        MenuEntry::ResurrectMerc,
        MenuEntry::AddSockets,
        MenuEntry::Personalize,
        MenuEntry::TravelToHarrogath,
    ];

    /// The string table index of the label the menu row shows. Unresolved: `ResurrectMerc` (0x1507 is not
    /// "Resurrect" in the installed tables).
    pub fn string_id(self) -> u16 {
        match self {
            MenuEntry::Talk => 0x0D35,
            MenuEntry::Trade => 0x0D44,
            MenuEntry::TradeRepair => 0x0D06,
            MenuEntry::Imbue => 0x0FB1,
            MenuEntry::Gamble => 0x0D46,
            MenuEntry::Hire => 0x0D45,
            MenuEntry::GoEast => 0x0D36,
            MenuEntry::GoWest => 0x0D37,
            MenuEntry::IdentifyItems => 0x0FB4,
            MenuEntry::SailEast => 0x0D38,
            MenuEntry::SailWest => 0x0D39,
            MenuEntry::ResurrectMerc => 0x1507,
            MenuEntry::AddSockets => 0x58DC,
            MenuEntry::Personalize => 0x58DD,
            MenuEntry::TravelToHarrogath => 0x58D2,
        }
    }

    pub fn from_string_id(id: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.string_id() == id)
    }

    /// The store this entry opens; None: not supported here (the entry is unavailable).
    pub fn store(self) -> Option<StoreChoice> {
        use crate::merchant::StoreMode;
        match self {
            MenuEntry::Trade => Some(StoreChoice { mode: StoreMode::Trade, repair: false }),
            MenuEntry::TradeRepair => Some(StoreChoice { mode: StoreMode::Trade, repair: true }),
            MenuEntry::Gamble => Some(StoreChoice { mode: StoreMode::Gamble, repair: false }),
            _ => None,
        }
    }
}

/// A store entry: the 0x38 action and whether the menu row was Trade/Repair (the smith's forge art and repair
/// buttons, `d2r_ui1192::vendor_panel::VendorMode::Repair`; the wire action is trade either way).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StoreChoice {
    pub mode: crate::merchant::StoreMode,
    pub repair: bool,
}

use self::MenuEntry::{Gamble as G, GoWest as GW, Hire as H, IdentifyItems as ID, SailWest as SW, Talk as T, Trade as TR, TradeRepair as TRR};

/// The menu table in its order: (monstats row, named entries, flag byte); see the module doc.
/// NPC names are comments only.
pub const NPC_MENUS: [(u16, &[MenuEntry], u8); 48] = [
    (148, &[T, TR], 1),      // Akara
    (176, &[T], 1),          // Atma
    (146, &[T], 0),          // Cain (Tristram)
    (154, &[T, TRR], 1),     // Charsi
    (177, &[T, TR], 1),      // Drognan
    (199, &[T, TR, G], 1),   // Elzix
    (200, &[T], 1),          // Geglash
    (147, &[T, TR, G], 1),   // Gheed
    (198, &[T, H], 1),       // Greiz
    (201, &[T], 1),          // Jerhyn
    (202, &[T, TR], 1),      // Lysander
    (150, &[T], 1),          // Kashya
    (178, &[T, TRR], 1),     // Fara
    (155, &[T], 1),          // Warriv (Act 1)
    (175, &[T, GW], 1),      // Warriv (Act 2)
    (210, &[T], 1),          // Meshif (Act 2)
    (244, &[T, ID], 1),      // Cain (Act 1)
    (265, &[T, ID], 1),      // Cain (Act 4)
    (245, &[T, ID], 1),      // Cain (Act 2)
    (246, &[T, ID], 1),      // Cain (Act 3)
    (251, &[T], 0),          // Tyrael (Act 2)
    (367, &[T], 1),          // Tyrael (Act 4)
    (257, &[TRR], 1),        // Halbu
    (405, &[TR, G], 1),      // Jamella
    (252, &[T, H, TR], 1),   // Asheara
    (253, &[T, TRR], 1),     // Hratli
    (254, &[T, TR, G], 1),   // Alkor
    (255, &[T, TR], 1),      // Ormus
    (406, &[T], 1),          // Izual's ghost
    (257, &[T], 1),          // class 257 again: never reached, first match wins (module note)
    (264, &[T, SW], 1),      // Meshif (Act 3)
    (297, &[T], 1),          // Natalya
    (266, &[T], 1),          // Navi
    (331, &[T], 1),          // Act 2 guard
    (408, &[T], 1),          // Malachai
    (378, &[T], 1),          // Act 2 guard
    (377, &[T], 1),          // Act 2 guard
    (521, &[T], 1),          // Tyrael (Act 5)
    (520, &[T, ID], 1),      // Cain (Act 5)
    (511, &[T, TRR], 1),     // Larzuk
    (513, &[T, TR], 1),      // Malah
    (512, &[T, TR, G], 1),   // Drehya (Anya)
    (514, &[T, G], 1),       // Nihlathak
    (515, &[T], 1),          // Qual-Kehk
    (527, &[T], 0),          // Drehya (iced)
    (537, &[T], 0),          // Ancient statue 1
    (538, &[T], 0),          // Ancient statue 2
    (539, &[T], 0),          // Ancient statue 3
];

/// The menu of a monstats row (first record of the class); None: the class has no menu.
pub fn menu_of(class: u16) -> Option<&'static [MenuEntry]> {
    NPC_MENUS.iter().find(|(c, _, _)| *c == class).map(|(_, e, _)| *e)
}

/// Server 0x27: an interaction start for the receiving player (also used for quest scroll text on objects).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NpcInfo {
    pub unit_type: u8,
    pub guid: u32,
    /// The message list: the count and 8 rows of (menu, string id) as sent.
    pub count: u8,
    pub messages: [(u8, u16); NPC_INFO_MESSAGES],
}

impl NpcInfo {
    #[cfg(feature = "client")]
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() != NPC_INFO_LEN || b[0] != SRV_NPC_INFO {
            return None;
        }
        let mut messages = [(0, 0); NPC_INFO_MESSAGES];
        for (i, m) in messages.iter_mut().enumerate() {
            let o = 8 + 4 * i;
            *m = (b[o], u16::from_le_bytes([b[o + 2], b[o + 3]]));
        }
        Some(NpcInfo { unit_type: b[1], guid: u32::from_le_bytes([b[2], b[3], b[4], b[5]]), count: b[6], messages })
    }

    #[cfg(feature = "server")]
    pub fn encode(&self) -> [u8; NPC_INFO_LEN] {
        let mut b = [0u8; NPC_INFO_LEN];
        b[0] = SRV_NPC_INFO;
        b[1] = self.unit_type;
        b[2..6].copy_from_slice(&self.guid.to_le_bytes());
        b[6] = self.count;
        for (i, (menu, id)) in self.messages.iter().enumerate() {
            let o = 8 + 4 * i;
            b[o] = *menu;
            b[o + 2..o + 4].copy_from_slice(&id.to_le_bytes());
        }
        b
    }

    /// The rows the count names (at most 8).
    pub fn rows(&self) -> &[(u8, u16)] {
        &self.messages[..usize::from(self.count).min(NPC_INFO_MESSAGES)]
    }
}

/// The client messages of the menu (the store open itself is `merchant::MerchantCommand::Open`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpcCommand {
    /// 0x13 on the NPC: the server walks the player to it if needed, then starts the interaction.
    Interact { npc: u32 },
    /// 0x2F: the dialog opened.
    Init { npc: u32 },
    /// 0x30: the menu was cancelled.
    Cancel { npc: u32 },
}

impl NpcCommand {
    #[cfg(feature = "client")]
    pub fn encode(&self) -> [u8; INTERACT_LEN] {
        let (id, npc) = match *self {
            NpcCommand::Interact { npc } => (CLT_INTERACT, npc),
            NpcCommand::Init { npc } => (CLT_NPC_INIT, npc),
            NpcCommand::Cancel { npc } => (CLT_NPC_CANCEL, npc),
        };
        let mut b = [0u8; INTERACT_LEN];
        b[0] = id;
        b[1..5].copy_from_slice(&u32::from(UNIT_MONSTER).to_le_bytes());
        b[5..9].copy_from_slice(&npc.to_le_bytes());
        b
    }

    #[cfg(feature = "client")]
    pub fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.encode())
    }

    #[cfg(feature = "server")]
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != INTERACT_LEN || u32::from_le_bytes([b[1], b[2], b[3], b[4]]) != u32::from(UNIT_MONSTER) {
            return None;
        }
        let npc = u32::from_le_bytes([b[5], b[6], b[7], b[8]]);
        match b[0] {
            CLT_INTERACT => Some(NpcCommand::Interact { npc }),
            CLT_NPC_INIT => Some(NpcCommand::Init { npc }),
            CLT_NPC_CANCEL => Some(NpcCommand::Cancel { npc }),
            _ => None,
        }
    }
}

/// A reward row the client inserts into an NPC's menu while the quest record says the reward is pending
/// (one row per quest reward): the row goes in at `index` of the static entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemService {
    /// monstats row of the NPC
    pub class: u16,
    /// quest record index and flag (flag 1 = reward pending; the server clears it and sets flag 0 when granted)
    pub quest: u8,
    pub flag: u8,
    pub entry: MenuEntry,
    /// position of the inserted row among the menu rows
    pub index: usize,
}

/// Charsi's imbue (Tools of the Trade, quest 3), Larzuk's sockets (Siege on Harrogath, quest 35) and Anya's
/// personalize (Prison of Ice, quest 38). The server side is the 0x38 action 0 item submit.
pub const ITEM_SERVICES: [ItemService; 3] = [
    ItemService { class: 154, quest: 3, flag: 1, entry: MenuEntry::Imbue, index: 2 },
    ItemService { class: 511, quest: 35, flag: 1, entry: MenuEntry::AddSockets, index: 2 },
    ItemService { class: 512, quest: 38, flag: 1, entry: MenuEntry::Personalize, index: 3 },
];

/// The NPC's reward row, if its class has one and `record` says the reward is pending.
pub fn item_service_of(class: u16, record: Option<&crate::quest_record::QuestRecord>) -> Option<ItemService> {
    let service = ITEM_SERVICES.into_iter().find(|s| s.class == class)?;
    record?.flag(service.quest, service.flag)?.then_some(service)
}

/// The open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenMenu {
    pub npc: u32,
    /// monstats row of the NPC (the client's own unit identity)
    pub class: u16,
    pub entries: &'static [MenuEntry],
    pub info: NpcInfo,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuRefused {
    /// Not a monster interaction (for example a quest scroll text on an object).
    NotMonster,
    /// The client does not know the unit's class.
    UnknownUnit(u32),
    /// The class has no menu in the table.
    NoMenu(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceRefused {
    NotOpen,
    /// The menu of another NPC is open.
    Stale { open: u32 },
    /// The entry is not in this NPC's menu.
    NotOffered(MenuEntry),
    /// Offered, but not supported here (left unavailable).
    Unsupported(MenuEntry),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuClosed {
    Choice,
    Cancelled,
    NpcRemoved,
    ActLoaded,
}

/// The NPC menu as the client knows it: the last interact it asked, the open menu, one counter per open, and the
/// Talk submenu (module [`talk`]).
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Default)]
pub struct NpcMenuSession {
    asked: Option<u32>,
    open: Option<OpenMenu>,
    opens: u32,
    /// The host has the talk path (off: Talk stays unavailable as before).
    talk_enabled: bool,
    /// Also expose Acts I-V town NPC talk records (Cain 244 + Acts II-V).
    talk_all_acts: bool,
    talk: Option<OpenTalk>,
    /// Gossip cursors of the talk records, set once per session (once per game).
    cursors: Option<[usize; talk::TALK_RECORDS.len()]>,
    /// Gossip cursors of extended Acts I-V records, set once per session.
    extended_cursors: Option<[usize; talk::EXTENDED_RECORDS_COUNT]>,
    /// Counts every Talk submenu change (open, line, end, close) for the view cache.
    talk_changes: u32,
}

#[cfg(feature = "client")]
impl NpcMenuSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// The user clicked an NPC: the 0x13 to write.
    pub fn interact(&mut self, npc: u32) -> NpcCommand {
        self.asked = Some(npc);
        NpcCommand::Interact { npc }
    }

    /// The last NPC the client asked to interact with (cleared when its menu opens).
    pub fn asked(&self) -> Option<u32> {
        self.asked
    }

    pub fn open(&self) -> Option<&OpenMenu> {
        self.open.as_ref()
    }

    pub fn opens(&self) -> u32 {
        self.opens
    }

    /// A 0x27. `class_of` is the client's own unit identity (the monster registry's monstats row of a GUID).
    /// Ok: the menu opened; write the returned 0x2F.
    pub fn on_npc_info(&mut self, info: &NpcInfo, class_of: impl Fn(u32) -> Option<u16>) -> Result<NpcCommand, MenuRefused> {
        if info.unit_type != UNIT_MONSTER {
            return Err(MenuRefused::NotMonster);
        }
        let class = class_of(info.guid).ok_or(MenuRefused::UnknownUnit(info.guid))?;
        let entries = menu_of(class).ok_or(MenuRefused::NoMenu(class))?;
        self.open = Some(OpenMenu { npc: info.guid, class, entries, info: *info });
        self.opens = self.opens.wrapping_add(1);
        self.close_talk();
        if self.asked == Some(info.guid) {
            self.asked = None;
        }
        Ok(NpcCommand::Init { npc: info.guid })
    }

    /// Whether the entry can be chosen in the open menu (offered and supported). Talk: with the talk path on and a
    /// talk record ([`Self::talk`]).
    pub fn available(&self, entry: MenuEntry) -> bool {
        self.open.is_some_and(|m| m.entries.contains(&entry) && (entry.store().is_some() || (entry == MenuEntry::Talk && self.talk_supported(m.class))))
    }

    fn talk_record_for(&self, class: u16) -> Option<&'static talk::TalkRecord> {
        if self.talk_all_acts {
            talk::talk_of_all_acts(class)
        } else {
            talk::talk_of(class)
        }
    }

    fn talk_supported(&self, class: u16) -> bool {
        self.talk_enabled && self.talk_record_for(class).is_some()
    }

    /// The host has the talk path ([`Self::talk`], [`Self::talk_choose`], [`Self::speech_done`]).
    pub fn enable_talk(&mut self, on: bool) {
        self.talk_enabled = on;
        if !on {
            self.close_talk();
        }
    }

    /// Enable Acts I-V town NPC talk records (including Act I town Cain 244 and Acts II-V).
    pub fn enable_talk_all_acts(&mut self, on: bool) {
        self.talk_all_acts = on;
    }

    pub fn talk_open(&self) -> Option<&OpenTalk> {
        self.talk.as_ref()
    }

    pub fn talk_changes(&self) -> u32 {
        self.talk_changes
    }

    fn close_talk(&mut self) -> bool {
        let was = self.talk.take().is_some();
        if was {
            self.talk_changes = self.talk_changes.wrapping_add(1);
        }
        was
    }

    /// The Talk row of the open menu was clicked: the Talk submenu opens over the menu (the menu stays the open
    /// interaction). Nothing is sent.
    pub fn talk(&mut self, npc: u32) -> Result<(), ChoiceRefused> {
        let open = self.open.ok_or(ChoiceRefused::NotOpen)?;
        if open.npc != npc {
            return Err(ChoiceRefused::Stale { open: open.npc });
        }
        if !open.entries.contains(&MenuEntry::Talk) {
            return Err(ChoiceRefused::NotOffered(MenuEntry::Talk));
        }
        let record = self.talk_record_for(open.class).filter(|_| self.talk_enabled).ok_or(ChoiceRefused::Unsupported(MenuEntry::Talk))?;
        self.talk = Some(OpenTalk { npc, record, state: TalkState::Rows });
        self.talk_changes = self.talk_changes.wrapping_add(1);
        Ok(())
    }

    /// The rows of the open Talk submenu (module [`talk`]); None while it is closed.
    pub fn talk_rows(&self) -> Option<Vec<TalkRow>> {
        let (t, m) = (self.talk?, self.open?);
        Some(talk::talk_rows(t.record, &m.info))
    }

    /// A Talk submenu row was clicked. Introduction / Gossip: Ok(Some) is the line the NPC says now (nothing is
    /// sent; the rows do nothing until [`Self::speech_done`]). Back: Ok(None), the submenu closes and the menu shows
    /// again. `seed` sets the gossip cursors on the first line of the session (module [`talk`]: an approximate seed).
    pub fn talk_choose(&mut self, npc: u32, row: TalkRow, seed: u64, facts: &TalkFacts) -> Result<Option<Speech>, TalkRefused> {
        let open = self.talk.ok_or(TalkRefused::NotOpen)?;
        if open.npc != npc {
            return Err(TalkRefused::Stale { open: open.npc });
        }
        if matches!(open.state, TalkState::Speaking(_)) {
            return Err(TalkRefused::Speaking);
        }
        if !self.talk_rows().is_some_and(|rows| rows.contains(&row)) {
            return Err(TalkRefused::NotOffered(row));
        }
        let kind = match row {
            TalkRow::Back => {
                self.close_talk();
                return Ok(None);
            }
            TalkRow::Topic(_) => return Err(TalkRefused::Unsupported(row)),
            TalkRow::Introduction => SpeechKind::Introduction,
            TalkRow::Gossip => SpeechKind::Gossip,
        };
        let record = open.record;
        let index = match kind {
            SpeechKind::Introduction => {
                if self.talk_all_acts && talk::extended_slot(record.npc).is_some() {
                    talk::extended_introduction_line(record, facts.player_class)
                } else {
                    talk::introduction_line(record, facts.player_class)
                }
            }
            SpeechKind::Gossip => {
                if self.talk_all_acts
                    && let Some(ext_slot) = talk::extended_slot(record.npc)
                {
                    let ext = *self.extended_cursors.get_or_insert_with(|| {
                        let mut rng = UnitSeed::new(seed ^ 0x56A5_51B0);
                        talk::extended_gossip_cursors(&mut rng, facts)
                    });
                    ext[ext_slot]
                } else {
                    let cursors = *self.cursors.get_or_insert_with(|| talk::gossip_cursors(&mut UnitSeed::new(seed), facts));
                    let slot = talk::TALK_RECORDS.iter().position(|r| r.npc == record.npc).unwrap_or(0);
                    cursors[slot]
                }
            }
        };
        let class = self.open.map_or(record.npc, |m| m.class);
        let speech = Speech { npc, class, kind, line: record.lines[index % record.lines.len()] };
        self.talk = Some(OpenTalk { state: TalkState::Speaking(speech), ..open });
        self.talk_changes = self.talk_changes.wrapping_add(1);
        Ok(Some(speech))
    }

    /// Like [`Self::talk_choose`], and also accepts server-offered `0x27`
    /// kind-2 quest topics (`TalkRow::Topic(id)`), opening a topic speech whose caption and audio resolve by `id`.
    pub fn talk_choose_with_topics(&mut self, npc: u32, row: TalkRow, seed: u64, facts: &TalkFacts) -> Result<Option<Speech>, TalkRefused> {
        if let TalkRow::Topic(id) = row {
            let open = self.talk.ok_or(TalkRefused::NotOpen)?;
            if open.npc != npc {
                return Err(TalkRefused::Stale { open: open.npc });
            }
            if matches!(open.state, TalkState::Speaking(_)) {
                return Err(TalkRefused::Speaking);
            }
            if id == 0 || !self.talk_rows().is_some_and(|rows| rows.contains(&row)) {
                return Err(TalkRefused::NotOffered(row));
            }
            let class = self.open.map_or(open.record.npc, |m| m.class);
            let speech = Speech {
                npc,
                class,
                kind: SpeechKind::Gossip,
                line: talk::TalkLine { string: id, key: "", class: None, quest: None },
            };
            self.talk = Some(OpenTalk { state: TalkState::Speaking(speech), ..open });
            self.talk_changes = self.talk_changes.wrapping_add(1);
            return Ok(Some(speech));
        }
        self.talk_choose(npc, row, seed, facts)
    }

    /// The said line ended (the presenter's speech box or voice): the Talk submenu shows again. False: no line of
    /// this NPC was said.
    pub fn speech_done(&mut self, npc: u32) -> bool {
        match self.talk {
            Some(t) if t.npc == npc && matches!(t.state, TalkState::Speaking(_)) => {
                self.talk = Some(OpenTalk { state: TalkState::Rows, ..t });
                self.talk_changes = self.talk_changes.wrapping_add(1);
                true
            }
            _ => false,
        }
    }

    /// A menu row was clicked. Ok: the menu closed; the host opens that store (`merchant::MerchantCommand::Open`
    /// and `MerchantStock::open`).
    pub fn choose(&mut self, npc: u32, entry: MenuEntry) -> Result<(u32, StoreChoice), ChoiceRefused> {
        let open = self.open.ok_or(ChoiceRefused::NotOpen)?;
        if open.npc != npc {
            return Err(ChoiceRefused::Stale { open: open.npc });
        }
        if !open.entries.contains(&entry) {
            return Err(ChoiceRefused::NotOffered(entry));
        }
        let store = entry.store().ok_or(ChoiceRefused::Unsupported(entry))?;
        self.open = None;
        Ok((npc, store))
    }

    /// A reward row ([`ITEM_SERVICES`]) was clicked; `record` is the client's NPC menu record. Ok: the menu closed
    /// WITHOUT a 0x30: the NPC interaction stays open while the host
    /// shows the item drop window, which ends it with the 0x30 on cancel or on the server's 0x58 result.
    pub fn choose_item_service(&mut self, npc: u32, entry: MenuEntry, record: Option<&crate::quest_record::QuestRecord>)
        -> Result<ItemService, ChoiceRefused> {
        let open = self.open.ok_or(ChoiceRefused::NotOpen)?;
        if open.npc != npc {
            return Err(ChoiceRefused::Stale { open: open.npc });
        }
        let service = item_service_of(open.class, record).filter(|s| s.entry == entry).ok_or(ChoiceRefused::NotOffered(entry))?;
        self.open = None;
        self.close_talk();
        Ok(service)
    }

    /// Cancel (the menu's last row, Esc): the 0x30 to write, once. An open Talk submenu closes with it.
    pub fn cancel(&mut self) -> Option<NpcCommand> {
        self.close_talk();
        self.open.take().map(|m| NpcCommand::Cancel { npc: m.npc })
    }

    pub fn on_removed(&mut self, unit_type: u8, guid: u32) -> Option<MenuClosed> {
        if unit_type == UNIT_MONSTER && self.asked == Some(guid) {
            self.asked = None;
        }
        if unit_type == UNIT_MONSTER && self.open.is_some_and(|m| m.npc == guid) {
            self.open = None;
            self.close_talk();
            return Some(MenuClosed::NpcRemoved);
        }
        None
    }

    pub fn reset_act(&mut self) -> Option<MenuClosed> {
        self.asked = None;
        self.close_talk();
        self.open.take().map(|_| MenuClosed::ActLoaded)
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! The table is the client table data (module doc); the 0x27 bytes are synthetic (layout). GUIDs are made up.
    use super::*;
    use crate::merchant::StoreMode;

    const AKARA: u16 = 148;
    const CHARSI: u16 = 154;
    const GHEED: u16 = 147;
    const KASHYA: u16 = 150;

    fn info(unit_type: u8, guid: u32) -> NpcInfo {
        NpcInfo { unit_type, guid, count: 1, messages: [(0, 0x1234), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)] }
    }

    #[test]
    fn the_table_matches_the_server_store_lists() {
        // The server's trade (0x38 action 1) and gamble (action 2) NPCs, as monstats rows.
        let mut trade = vec![147, 148, 154, 177, 178, 199, 202, 252, 253, 254, 255, 257, 405, 511, 512, 513];
        let mut gamble = vec![147, 199, 254, 405, 512, 514];
        let classes = |want: &[MenuEntry]| {
            let mut v: Vec<u16> = NPC_MENUS.iter().filter(|(_, e, _)| e.iter().any(|x| want.contains(x))).map(|(c, _, _)| *c).collect();
            v.sort_unstable();
            v.dedup();
            v
        };
        trade.sort_unstable();
        gamble.sort_unstable();
        assert_eq!(classes(&[MenuEntry::Trade, MenuEntry::TradeRepair]), trade);
        assert_eq!(classes(&[MenuEntry::Gamble]), gamble);
        assert_eq!(menu_of(CHARSI), Some(&[MenuEntry::Talk, MenuEntry::TradeRepair][..]));
        assert_eq!(menu_of(257), Some(&[MenuEntry::TradeRepair][..]), "first record of class 257");
        assert_eq!(menu_of(1), None);
        for e in MenuEntry::ALL {
            assert_eq!(MenuEntry::from_string_id(e.string_id()), Some(e));
        }
    }

    #[test]
    fn reward_rows_follow_the_pending_flag_and_close_without_a_cancel() {
        use crate::quest_record::QuestRecord;
        let record = |quest: u8, word: u16| {
            let mut bytes = [0u8; crate::quest_record::QUEST_RECORD_BYTES];
            bytes[usize::from(quest) * 2..usize::from(quest) * 2 + 2].copy_from_slice(&word.to_le_bytes());
            QuestRecord::from_bytes(&bytes).unwrap()
        };
        // Pending (flag 1) shows the row; granted (flag 0 only) and no record do not.
        let charsi = item_service_of(CHARSI, Some(&record(3, 0b10))).unwrap();
        assert_eq!((charsi.entry, charsi.index), (MenuEntry::Imbue, 2));
        assert_eq!(item_service_of(CHARSI, Some(&record(3, 0b01))), None);
        assert_eq!(item_service_of(CHARSI, None), None);
        assert_eq!(item_service_of(511, Some(&record(35, 0b10))).map(|s| (s.entry, s.index)), Some((MenuEntry::AddSockets, 2)));
        assert_eq!(item_service_of(512, Some(&record(38, 0b10))).map(|s| (s.entry, s.index)), Some((MenuEntry::Personalize, 3)));
        assert_eq!(item_service_of(511, Some(&record(3, 0b10))), None, "another quest's flag");
        assert_eq!(item_service_of(AKARA, Some(&record(3, 0b10))), None);
        for s in ITEM_SERVICES {
            assert!(menu_of(s.class).is_some(), "class {} has a static menu", s.class);
        }

        let mut session = NpcMenuSession::new();
        session.on_npc_info(&info(UNIT_MONSTER, 7), |_| Some(CHARSI)).unwrap();
        let pending = record(3, 0b10);
        assert_eq!(session.choose_item_service(8, MenuEntry::Imbue, Some(&pending)), Err(ChoiceRefused::Stale { open: 7 }));
        assert_eq!(session.choose_item_service(7, MenuEntry::AddSockets, Some(&pending)), Err(ChoiceRefused::NotOffered(MenuEntry::AddSockets)));
        assert_eq!(session.choose_item_service(7, MenuEntry::Imbue, Some(&record(3, 1))), Err(ChoiceRefused::NotOffered(MenuEntry::Imbue)));
        assert_eq!(session.choose_item_service(7, MenuEntry::Imbue, Some(&pending)).map(|s| s.entry), Ok(MenuEntry::Imbue));
        assert!(session.open().is_none());
        assert_eq!(session.cancel(), None, "the menu closed without a 0x30: the interaction stays with the drop window");
    }

    #[test]
    fn wire_forms() {
        let i = NpcInfo { unit_type: 1, guid: 0x0102_0304, count: 2, messages: [(1, 0x0D35), (2, 0xABCD), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)] };
        let b = i.encode();
        assert_eq!(&b[..10], &[0x27, 1, 4, 3, 2, 1, 2, 0, 1, 0]);
        assert_eq!(&b[10..14], &[0x35, 0x0D, 2, 0]);
        assert_eq!(NpcInfo::parse(&b), Some(i));
        assert_eq!(i.rows(), &[(1, 0x0D35), (2, 0xABCD)]);
        assert_eq!(NpcInfo::parse(&b[..39]), None);
        for c in [NpcCommand::Interact { npc: 0x0102_0304 }, NpcCommand::Init { npc: 5 }, NpcCommand::Cancel { npc: 6 }] {
            assert_eq!(NpcCommand::decode(&c.encode()), Some(c));
        }
        assert_eq!(NpcCommand::Interact { npc: 0x0102_0304 }.encode(), [0x13, 1, 0, 0, 0, 4, 3, 2, 1]);
        assert_eq!(NpcCommand::Init { npc: 5 }.encode()[0], 0x2F);
        assert_eq!(NpcCommand::Cancel { npc: 6 }.encode(), crate::merchant::MerchantCommand::End { npc: 6 }.encode()[..]);
    }

    #[test]
    fn a_known_npc_opens_its_original_menu_and_only_store_rows_are_available() {
        let mut s = NpcMenuSession::new();
        let class_of = |g: u32| match g {
            10 => Some(GHEED),
            11 => Some(KASHYA),
            12 => Some(AKARA),
            13 => Some(5), // a monster without a menu
            _ => None,
        };
        assert_eq!(s.interact(10), NpcCommand::Interact { npc: 10 });
        assert_eq!(s.on_npc_info(&info(2, 10), class_of), Err(MenuRefused::NotMonster));
        assert_eq!(s.on_npc_info(&info(1, 99), class_of), Err(MenuRefused::UnknownUnit(99)));
        assert_eq!(s.on_npc_info(&info(1, 13), class_of), Err(MenuRefused::NoMenu(5)));
        assert_eq!(s.on_npc_info(&info(1, 10), class_of), Ok(NpcCommand::Init { npc: 10 }));
        let m = *s.open().unwrap();
        assert_eq!((m.npc, m.class, m.entries, s.opens(), s.asked()), (10, GHEED, &[MenuEntry::Talk, MenuEntry::Trade, MenuEntry::Gamble][..], 1, None));
        assert!(s.available(MenuEntry::Trade) && s.available(MenuEntry::Gamble));
        assert!(!s.available(MenuEntry::Talk) && !s.available(MenuEntry::TradeRepair));
        assert_eq!(s.choose(10, MenuEntry::Talk), Err(ChoiceRefused::Unsupported(MenuEntry::Talk)));
        assert_eq!(s.choose(10, MenuEntry::Hire), Err(ChoiceRefused::NotOffered(MenuEntry::Hire)));
        assert_eq!(s.choose(12, MenuEntry::Trade), Err(ChoiceRefused::Stale { open: 10 }));
        assert_eq!(s.choose(10, MenuEntry::Gamble), Ok((10, StoreChoice { mode: StoreMode::Gamble, repair: false })));
        assert_eq!(s.choose(10, MenuEntry::Trade), Err(ChoiceRefused::NotOpen));

        // Kashya: Talk only in the table, so nothing is available.
        s.on_npc_info(&info(1, 11), class_of).unwrap();
        assert!(MenuEntry::ALL.into_iter().all(|e| !s.available(e)));
        assert_eq!(s.cancel(), Some(NpcCommand::Cancel { npc: 11 }));
        assert_eq!(s.cancel(), None);
    }

    #[test]
    fn trade_repair_and_the_menu_lifecycle() {
        let mut s = NpcMenuSession::new();
        let class_of = |g: u32| (g == 20).then_some(CHARSI).or((g == 21).then_some(AKARA));
        s.on_npc_info(&info(1, 20), class_of).unwrap();
        assert_eq!(s.choose(20, MenuEntry::TradeRepair), Ok((20, StoreChoice { mode: StoreMode::Trade, repair: true })));

        s.on_npc_info(&info(1, 21), class_of).unwrap();
        assert_eq!(s.on_removed(UNIT_MONSTER, 20), None);
        assert_eq!(s.on_removed(2, 21), None, "an object with the same GUID");
        assert_eq!(s.on_removed(UNIT_MONSTER, 21), Some(MenuClosed::NpcRemoved));
        s.interact(21);
        s.on_npc_info(&info(1, 21), class_of).unwrap();
        assert_eq!(s.reset_act(), Some(MenuClosed::ActLoaded));
        assert_eq!((s.reset_act(), s.open().is_none(), s.opens()), (None, true, 3));
    }

    #[test]
    fn talk_submenu_lines_and_lifecycle() {
        use super::talk::{SpeechKind, TalkFacts, TalkRefused, TalkRow, TalkState};
        let unknown = |_: u8| -> Option<bool> { None };
        let facts = TalkFacts { player_class: 1, quest_done: &unknown };
        let mut s = NpcMenuSession::new();
        let class_of = |g: u32| match g {
            30 => Some(AKARA),
            31 => Some(378), // Act 2 guard: Talk offered, no talk record
            _ => None,
        };
        let topics = NpcInfo { unit_type: 1, guid: 30, count: 2, messages: [(2, 0x2001), (0, 0x2002), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)] };
        s.on_npc_info(&topics, class_of).unwrap();
        // without the host's talk path nothing changes
        assert!(!s.available(MenuEntry::Talk));
        assert_eq!(s.talk(30), Err(ChoiceRefused::Unsupported(MenuEntry::Talk)));
        s.enable_talk(true);
        assert!(s.available(MenuEntry::Talk) && s.available(MenuEntry::Trade));
        assert_eq!(s.choose(30, MenuEntry::Talk), Err(ChoiceRefused::Unsupported(MenuEntry::Talk)), "choose stays store-only");
        assert_eq!(s.talk(31), Err(ChoiceRefused::Stale { open: 30 }));
        let before = s.talk_changes();
        assert_eq!(s.talk(30), Ok(()));
        assert!(s.talk_changes() != before);
        assert_eq!(s.talk_rows(), Some(vec![TalkRow::Introduction, TalkRow::Gossip, TalkRow::Topic(0x2001), TalkRow::Back]));
        assert_eq!(s.talk_choose(30, TalkRow::Topic(0x2001), 7, &facts), Err(TalkRefused::Unsupported(TalkRow::Topic(0x2001))));
        assert_eq!(s.talk_choose(30, TalkRow::Topic(0x2002), 7, &facts), Err(TalkRefused::NotOffered(TalkRow::Topic(0x2002))), "kind 0 is no topic");

        // Introduction: the sorceress line; the rows wait for the end of the line
        let intro = s.talk_choose(30, TalkRow::Introduction, 7, &facts).unwrap().unwrap();
        assert_eq!((intro.npc, intro.class, intro.kind, intro.line.key), (30, AKARA, SpeechKind::Introduction, "AkaraIntroSorGossip1"));
        assert_eq!(s.talk_choose(30, TalkRow::Gossip, 7, &facts), Err(TalkRefused::Speaking));
        assert!(!s.speech_done(31));
        assert!(s.speech_done(30));
        assert_eq!(s.talk_open().map(|t| t.state), Some(TalkState::Rows));

        // Gossip: one cursor for the session; the same line again, whatever seed comes later
        let g1 = s.talk_choose(30, TalkRow::Gossip, 7, &facts).unwrap().unwrap();
        assert_eq!(g1.kind, SpeechKind::Gossip);
        let want = super::talk::gossip_cursors(&mut super::talk::UnitSeed::new(7), &facts)[0];
        assert_eq!(g1.line, super::talk::talk_of(AKARA).unwrap().lines[want]);
        s.speech_done(30);
        let g2 = s.talk_choose(30, TalkRow::Gossip, 99, &facts).unwrap().unwrap();
        assert_eq!(g1.line, g2.line);
        s.speech_done(30);

        // Back closes the submenu only; the menu stays the open interaction
        assert_eq!(s.talk_choose(30, TalkRow::Back, 7, &facts), Ok(None));
        assert!(s.talk_open().is_none() && s.open().is_some());
        assert_eq!(s.talk_choose(30, TalkRow::Gossip, 7, &facts), Err(TalkRefused::NotOpen));

        // cancel, removal, act load and a new 0x27 close the submenu
        s.talk(30).unwrap();
        assert_eq!(s.cancel(), Some(NpcCommand::Cancel { npc: 30 }));
        assert!(s.talk_open().is_none());
        s.on_npc_info(&topics, class_of).unwrap();
        s.talk(30).unwrap();
        s.on_npc_info(&topics, class_of).unwrap();
        assert!(s.talk_open().is_none(), "a new interaction start");
        s.talk(30).unwrap();
        assert_eq!(s.on_removed(UNIT_MONSTER, 30), Some(MenuClosed::NpcRemoved));
        assert!(s.talk_open().is_none());
        s.on_npc_info(&topics, class_of).unwrap();
        s.talk(30).unwrap();
        s.reset_act();
        assert!(s.talk_open().is_none());

        // an offered Talk without a talk record stays unavailable
        let info31 = NpcInfo { guid: 31, ..topics };
        s.on_npc_info(&info31, class_of).unwrap();
        assert!(!s.available(MenuEntry::Talk));
        assert_eq!(s.talk(31), Err(ChoiceRefused::Unsupported(MenuEntry::Talk)));
    }
}
