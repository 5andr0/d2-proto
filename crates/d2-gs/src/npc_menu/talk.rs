//! The Talk entry of the town NPC menu: its submenu (Introduction, Gossip, the server's quest topics, Back), which
//! voice line Introduction and Gossip say, and the gossip line each NPC keeps. Introduction and Gossip send nothing.
//! The quest topics are listed but unavailable (they belong to the quest event owner).
//!
//! Behaviour:
//! - Talk closes the main menu and builds a submenu from the NPC's talk record: "introduction" (string 0x0D47)
//!   unless the record has no introduction, "gossip" (0x0D43), one row per server message row of kind 2 (the 0x27
//!   rows, in order), and "cancel" (0x0D48, installed `ui.json` key `Back`), which closes the submenu and shows the
//!   main menu again. Two more rows exist for other NPCs (Jerhyn's "about the merchants", the Cains' Horadric Cube
//!   row) and are not staged here.
//! - The client holds one talk record per NPC class: class, act, a voice line list, the gossip cursor, a no-intro
//!   byte. A line: string index, a quest-condition byte, the expected quest state, the quest record index,
//!   the player class (7 = any). Line 0 is the general introduction, line 1 the introduction for one player class;
//!   gossip lines start at index 2.
//! - Introduction says line 1 when its class is the player's class, else line 0. Three Act V classes first check one
//!   more player class: Malah (513) says line 15 to a Barbarian, Nihlathak (514) line 11 to a
//!   Necromancer, Qual-Kehk (515) line 10 to a Paladin (`class_intro`).
//! - Gossip says the line at the record's gossip cursor. All cursors are set once (on the first Introduction or
//!   Gossip of a game; the exact moment of the reset is unknown) in table order from the player unit's seed: up to
//!   10 rolls of the seed RNG (`lo * 0x6AC690C5 + hi`, 64 bits; the low half modulo the record's line count `rolls`,
//!   a mask for a power of two; no roll for a count of 0: three records share Warriv's lines with a count of 0); a
//!   roll is kept when it is at least 2, the line's class is the player's or 7, and (only for a quest-conditional
//!   line) flag 0 of the line's quest record index equals the expected state. No kept roll leaves the cursor at 2.
//!   The cursor then stays, so Gossip repeats the same line until the next game.
//! - The quest state is read from the record the NPC interaction start copies (96 bytes; probably the player's own
//!   record, server 0x28; the game's record 0x29 is a different copy).
//! - A line says the string by its index: the text goes to the speech box and the voice is the sound the client
//!   bound to that string index (a run-time table, unknown here). When the speech ends, the Talk submenu is built
//!   again. While a speech plays, the submenu rows do nothing.
//! - Client 0x31 is sent only for server-listed messages (the kind-0 message at the interaction start and a chosen
//!   topic), never for Introduction or Gossip.
//! - Server 0x27 message rows: kind 0 is said at once instead of opening the menu (and reported with 0x31); kind 1
//!   is a second form handled at the start (meaning unknown); kind 2 rows are the Talk submenu topics. The menu here
//!   still opens with a kind-0 or kind-1 row (left to the quest owner).
//!
//! - The record of an NPC is the first table record with its class (the act is not compared; Halbu (257) has two and
//!   gets the first). An NPC without a record gets record 0 in the game (Akara's lines); here its Talk is
//!   unavailable instead.
//! - One extra rule needs no code: Jerhyn's line 2 (string 0xFF) moves the cursor to 2 when the game's
//!   Arcane Sanctuary record was just completed, and the cursor is already 2.
//!
//! String keys: each string index has a key name; the installed `vo.json` uses the same keys for its lines (for
//! example `WarrivGossip1`).
//!
//! The table: all 46 records with their speech banks (string index, quest condition, expected state, quest,
//! player class), the cursor roll, the record lookup and the Act V introduction rules. Quest names map to quest
//! record indices by the quest log order (Tools of the Trade 3, The Search for Cain 4, Sisters to the
//! Slaughter 6, Radament's Lair 9, The Tainted Sun 11, The Summoner 13, The Seven Tombs 14, The Guardian 22) and the
//! act-completed records (7, 15, 23, 28). Strings are keyed by name; every key is installed.
//!
//! Choices here:
//! - All 46 records are staged in table order, so every cursor follows the RNG order exactly.
//! - Hratli's line 11 (`HratliGossip10`) names a quest with no known quest record index: it uses
//!   `UNRESOLVED_QUEST`, whose state is never known, so the line is never kept.
//! - Approximate: the player unit's seed is not known to this client, so the host passes its own documented seed
//!   (the play host: the player GUID). The rules and the RNG are exact; the chosen gossip line can differ from the
//!   game's.
//! - A quest-conditional line whose quest state is unknown (no record yet) is not kept (the roll is spent as a
//!   refusal; the game may differ).

use super::NpcInfo;

/// Menu string of the Talk submenu rows.
pub const INTRODUCTION_STRING: u16 = 0x0D47;
pub const GOSSIP_STRING: u16 = 0x0D43;
/// "cancel" (installed `ui.json` key `Back`).
pub const BACK_STRING: u16 = 0x0D48;
/// Quest record index of a line whose quest is unknown (past the record: its state is never known).
pub const UNRESOLVED_QUEST: u8 = u8::MAX;
/// Line class meaning "any player class".
pub const ANY_CLASS: u8 = 7;
/// Gossip lines start here; also the cursor when no roll is kept.
pub const FIRST_GOSSIP: usize = 2;
const CURSOR_TRIES: u32 = 10;
const RNG_MULTIPLIER: u64 = 0x6AC6_90C5;
/// 0x27 message row kinds (module note).
pub const MESSAGE_AT_START: u8 = 0;
pub const MESSAGE_SECOND_FORM: u8 = 1;
pub const MESSAGE_TOPIC: u8 = 2;

/// One voice line of a talk record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TalkLine {
    /// String index.
    pub string: u16,
    /// Its key, the `Key` of the installed `vo.json` line.
    pub key: &'static str,
    /// Player class the line is for; None: any.
    pub class: Option<u8>,
    /// Quest-conditional: (quest record index, expected state of its flag 0).
    pub quest: Option<(u8, bool)>,
}

/// One NPC's talk record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TalkRecord {
    /// monstats row
    pub npc: u16,
    pub act: u8,
    /// The submenu has the Introduction row.
    pub introduction: bool,
    /// The line count the gossip roll uses (0: no roll).
    pub rolls: u8,
    /// Act V: (player class, line) Introduction says for that class before the line 1 rule.
    pub class_intro: Option<(u8, u8)>,
    pub lines: &'static [TalkLine],
}

const fn l(string: u16, key: &'static str) -> TalkLine {
    TalkLine { string, key, class: None, quest: None }
}
const fn c(string: u16, key: &'static str, class: u8) -> TalkLine {
    TalkLine { string, key, class: Some(class), quest: None }
}
const fn q(string: u16, key: &'static str, quest: u8, state: bool) -> TalkLine {
    TalkLine { string, key, class: None, quest: Some((quest, state)) }
}
/// A quest-conditional line whose quest is unknown (module note).
const fn u(string: u16, key: &'static str) -> TalkLine {
    TalkLine { string, key, class: None, quest: Some((UNRESOLVED_QUEST, true)) }
}

/// Speech bank.
const AKARA: &[TalkLine] = &[
    l(11, "AkaraIntroGossip1"),
    c(12, "AkaraIntroSorGossip1", 1),
    c(13, "AkaraGossip1", 1),
    l(14, "AkaraGossip2"),
    l(15, "AkaraGossip3"),
    l(16, "AkaraGossip4"),
    l(17, "AkaraGossip5"),
    l(18, "AkaraGossip6"),
    l(19, "AkaraGossip7"),
    l(20, "AkaraGossip8"),
    l(21, "AkaraGossip9"),
    l(22, "AkaraGossip10"),
    q(23, "AkaraGossip11", 6, false),
];

/// Speech bank.
const CHARSI: &[TalkLine] = &[
    l(36, "CharsiIntroGossip1"),
    c(37, "CharsiIntroBarGossip1", 4),
    c(38, "CharsiGossip1", 4),
    q(39, "CharsiGossip2", 4, true),
    l(40, "CharsiGossip3"),
    l(41, "CharsiGossip4"),
    l(42, "CharsiGossip5"),
    l(43, "CharsiGossip6"),
    l(44, "CharsiGossip7"),
];

/// Speech bank.
const CAIN: &[TalkLine] = &[
    l(54, "CainGossip1"),
    l(54, "CainGossip1"),
    l(54, "CainGossip1"),
    l(55, "CainGossip2"),
    l(56, "CainGossip3"),
    l(57, "CainGossip4"),
    l(58, "CainGossip5"),
];

/// Speech bank.
const GHEED: &[TalkLine] = &[
    l(45, "GheedIntroGossip1"),
    c(46, "GheedIntroNecGossip1", 2),
    c(47, "GheedGossip1", 2),
    q(48, "GheedGossip2", 4, false),
    l(49, "GheedGossip3"),
    l(50, "GheedGossip4"),
    l(51, "GheedGossip5"),
    q(52, "GheedGossip6", 6, false),
    l(53, "GheedGossip7"),
];

/// Speech bank.
const KASHYA: &[TalkLine] = &[
    l(24, "KashyaIntroGossip1"),
    c(25, "KashyaIntroAmaGossip1", 0),
    c(26, "KashyaGossip1", 0),
    q(27, "KashyaGossip2", 4, false),
    q(28, "KashyaGossip3", 7, false),
    l(29, "KashyaGossip4"),
    q(30, "KashyaGossip5", 3, false),
    l(31, "KashyaGossip6"),
    l(32, "KashyaGossip7"),
    l(33, "KashyaGossip8"),
    l(34, "KashyaGossip9"),
    l(35, "KashyaGossip10"),
];

/// Speech bank.
const WARRIV_ACT1: &[TalkLine] = &[
    l(0, "WarrivAct1IntroGossip1"),
    c(1, "WarrivAct1IntroPalGossip1", 3),
    c(2, "WarrivGossip1", 3),
    q(3, "WarrivGossip2", 4, true),
    l(4, "WarrivGossip3"),
    l(5, "WarrivGossip4"),
    l(6, "WarrivGossip5"),
    l(7, "WarrivGossip6"),
    l(8, "WarrivGossip7"),
    q(9, "WarrivGossip8", 6, false),
    q(10, "WarrivGossip9", 4, false),
];

/// Speech bank.
const WARRIV_ACT2: &[TalkLine] = &[
    l(215, "WarrivAct2IntroGossip1"),
    l(216, "WarrivAct2Gossip1"),
    l(216, "WarrivAct2Gossip1"),
    l(217, "WarrivAct2Gossip2"),
    q(218, "WarrivAct2Gossip3", 11, false),
    l(219, "WarrivAct2Gossip4"),
    l(220, "WarrivAct2Gossip5"),
];

/// Speech bank.
const ATMA: &[TalkLine] = &[
    l(221, "AtmaIntroGossip1"),
    l(221, "AtmaIntroGossip1"),
    l(222, "AtmaGossip1"),
    l(223, "AtmaGossip2"),
    q(224, "AtmaGossip3", 11, false),
    l(225, "AtmaGossip4"),
    l(226, "AtmaGossip5"),
    l(227, "AtmaGossip6"),
    l(228, "AtmaGossip7"),
    l(229, "AtmaGossip8"),
];

/// Speech bank.
const DROGNAN: &[TalkLine] = &[
    l(285, "DrognanIntroGossip1"),
    c(286, "DrognanIntroSorGossip1", 1),
    c(287, "DrognanGossip1", 1),
    l(288, "DrognanGossip2"),
    l(289, "DrognanGossip3"),
    q(290, "DrognanGossip4", 13, false),
    l(291, "DrognanGossip5"),
    l(292, "DrognanGossip6"),
    l(293, "DrognanGossip7"),
    q(294, "DrognanGossip8", 14, false),
    q(295, "DrognanGossip9", 11, false),
    l(296, "DrognanGossip10"),
];

/// Speech bank.
const ELZIX: &[TalkLine] = &[
    l(203, "ElzixIntroGossip1"),
    c(204, "ElzixIntroNecGossip1", 2),
    c(205, "ElzixGossip1", 2),
    l(206, "ElzixGossip2"),
    l(207, "ElzixGossip3"),
    q(208, "ElzixGossip4", 11, false),
    q(209, "ElzixGossip5", 9, false),
    q(210, "ElzixGossip6", 11, false),
    l(211, "ElzixGossip7"),
    l(212, "ElzixGossip8"),
    l(213, "ElzixGossip9"),
    l(214, "ElzixGossip10"),
];

/// Speech bank.
const GEGLASH: &[TalkLine] = &[
    l(230, "GeglashIntroGossip1"),
    c(231, "GeglashIntroBarGossip1", 4),
    c(232, "GeglashGossip1", 4),
    q(233, "GeglashGossip2", 11, false),
    l(234, "GeglashGossip3"),
    l(235, "GeglashGossip4"),
    l(236, "GeglashGossip5"),
    l(237, "GeglashGossip6"),
    q(238, "GeglashGossip7", 11, false),
    l(239, "GeglashGossip8"),
    l(240, "GeglashGossip9"),
];

/// Speech bank.
const GRIEZ: &[TalkLine] = &[
    l(190, "GriezIntroGossip1"),
    l(190, "GriezIntroGossip1"),
    l(191, "GriezGossip1"),
    q(192, "GriezGossip2", 11, false),
    l(193, "GriezGossip3"),
    l(194, "GriezGossip4"),
    l(195, "GriezGossip5"),
    l(196, "GriezGossip6"),
    l(197, "GriezGossip7"),
    l(198, "GriezGossip8"),
    q(199, "GriezGossip9", 14, false),
    l(200, "GriezGossip10"),
    l(201, "GriezGossip11"),
    l(202, "GriezGossip12"),
];

/// Speech bank.
const JERHYN_ACT: &[TalkLine] = &[
    l(253, "JerhynActIntroGossip1"),
    l(253, "JerhynActIntroGossip1"),
    q(255, "JerhynIntroGossip1", 9, false),
    q(256, "JerhynGossip1", 9, false),
    l(257, "JerhynGossip2"),
    q(258, "JerhynGossip3", 11, false),
    l(259, "JerhynGossip4"),
    l(260, "JerhynGossip5"),
    q(261, "JerhynGossip6", 14, false),
    l(262, "JerhynGossip7"),
];

/// Speech bank.
const LYSANDER: &[TalkLine] = &[
    l(274, "LysanderIntroGossip1"),
    l(274, "LysanderIntroGossip1"),
    l(275, "LysanderGossip1"),
    l(276, "LysanderGossip2"),
    l(277, "LysanderGossip3"),
    l(278, "LysanderGossip4"),
    q(279, "LysanderGossip5", 11, false),
    l(280, "LysanderGossip6"),
    l(281, "LysanderGossip7"),
    l(282, "LysanderGossip8"),
    q(283, "LysanderGossip9", 11, false),
    l(284, "LysanderGossip10"),
];

/// Speech bank.
const FARA: &[TalkLine] = &[
    l(263, "FaraIntroGossip1"),
    c(264, "FaraIntroPalGossip1", 3),
    c(265, "FaraGossip1", 3),
    l(266, "FaraGossip2"),
    q(267, "FaraGossip3", 11, false),
    l(268, "FaraGossip4"),
    l(269, "FaraGossip5"),
    l(270, "FaraGossip6"),
    l(271, "FaraGossip7"),
    l(272, "FaraGossip8"),
    l(273, "FaraGossip9"),
];

/// Speech bank.
const MESHIF: &[TalkLine] = &[
    l(241, "MeshifIntroGossip1"),
    c(242, "MeshifIntroAmaGossip1", 0),
    c(243, "MeshifGossip1", 0),
    q(244, "MeshifGossip2", 11, false),
    l(245, "MeshifGossip3"),
    q(246, "MeshifGossip4", 14, false),
    l(247, "MeshifGossip5"),
    l(248, "MeshifGossip6"),
    l(249, "MeshifGossip7"),
    l(250, "MeshifGossip8"),
    l(251, "MeshifGossip9"),
    l(252, "MeshifGossip10"),
];

/// Speech bank.
const CAIN_ACT2: &[TalkLine] = &[
    l(297, "CainAct2Gossip1"),
    l(297, "CainAct2Gossip1"),
    l(297, "CainAct2Gossip1"),
    l(298, "CainAct2Gossip2"),
    l(299, "CainAct2Gossip3"),
    l(300, "CainAct2Gossip4"),
    l(301, "CainAct2Gossip5"),
];

/// Speech bank.
const CAIN_ACT3: &[TalkLine] = &[
    l(458, "CainAct3IntroGossip1"),
    l(458, "CainAct3IntroGossip1"),
    l(459, "CainAct3Gossip1"),
    l(460, "CainAct3Gossip2"),
    l(461, "CainAct3Gossip3"),
    l(462, "CainAct3Gossip4"),
    l(463, "CainAct3Gossip5"),
    l(464, "CainAct3Gossip6"),
];

/// Speech bank.
const CAIN_ACT4: &[TalkLine] = &[
    l(666, "CainAct4IntroGossip1"),
    l(666, "CainAct4IntroGossip1"),
    l(667, "CainAct4Gossip1"),
];

/// Speech bank.
const TYRAEL_ACT: &[TalkLine] = &[
    l(664, "TyraelActIntroGossip1"),
    l(664, "TyraelActIntroGossip1"),
    l(665, "TyraelAct4Gossip1"),
];

/// Speech bank.
const ASHEARA: &[TalkLine] = &[
    l(490, "AshearaIntroGossip1"),
    c(491, "AshearaIntroAmaGossip1", 0),
    c(492, "AshearaGossip1", 0),
    l(493, "AshearaGossip2"),
    l(494, "AshearaGossip3"),
    l(495, "AshearaGossip4"),
    l(496, "AshearaGossip5"),
    l(497, "AshearaGossip6"),
    l(498, "AshearaGossip7"),
];

/// Speech bank.
const HRATLI_ACT: &[TalkLine] = &[
    l(465, "HratliActIntroGossip1"),
    c(466, "HratliActIntroSorGossip1", 1),
    c(467, "HratliGossip1", 1),
    q(468, "HratliGossip2", 22, false),
    l(469, "HratliGossip3"),
    l(470, "HratliGossip4"),
    l(471, "HratliGossip5"),
    l(472, "HratliGossip6"),
    l(473, "HratliGossip7"),
    l(474, "HratliGossip8"),
    l(475, "HratliGossip9"),
    u(476, "HratliGossip10"),
];

/// Speech bank.
const ALKOR: &[TalkLine] = &[
    l(501, "AlkorIntroGossip1"),
    c(502, "AlkorIntroNecGossip1", 2),
    c(503, "AlkorGossip1", 2),
    l(504, "AlkorGossip2"),
    l(505, "AlkorGossip3"),
    l(506, "AlkorGossip4"),
    l(508, "AlkorGossip6"),
    l(509, "AlkorGossip7"),
    l(510, "AlkorGossip8"),
    l(511, "AlkorGossip9"),
    l(512, "AlkorGossip10"),
];

/// Speech bank.
const ORMUS: &[TalkLine] = &[
    l(514, "OrmusIntroGossip1"),
    c(515, "OrmusIntroPalGossip1", 3),
    c(516, "OrmusGossip1", 3),
    l(518, "OrmusGossip3"),
    l(519, "OrmusGossip4"),
    l(520, "OrmusGossip5"),
    q(521, "OrmusGossip6", 22, false),
    l(522, "OrmusGossip7"),
    l(523, "OrmusGossip8"),
    l(524, "OrmusGossip9"),
    l(525, "OrmusGossip10"),
    l(526, "OrmusGossip11"),
];

/// Speech bank.
const MESHIF_ACT3: &[TalkLine] = &[
    l(478, "MeshifAct3IntroGossip1"),
    c(479, "MeshifAct3IntroBarGossip1", 4),
    c(480, "MeshifAct3Gossip1", 4),
    l(481, "MeshifAct3Gossip2"),
    l(482, "MeshifAct3Gossip3"),
    l(483, "MeshifAct3Gossip4"),
    l(484, "MeshifAct3Gossip5"),
    l(485, "MeshifAct3Gossip6"),
    l(486, "MeshifAct3Gossip7"),
    l(487, "MeshifAct3Gossip8"),
    l(488, "MeshifAct3Gossip9"),
];

/// Speech bank.
const NATALYA: &[TalkLine] = &[
    l(453, "NatalyaIntroGossip1"),
    l(453, "NatalyaIntroGossip1"),
    l(454, "NatalyaGossip1"),
    l(455, "NatalyaGossip2"),
    l(456, "NatalyaGossip3"),
    l(457, "NatalyaGossip4"),
];

/// Speech bank.
const LARZUK_ACT5: &[TalkLine] = &[
    l(20025, "LarzukAct5IntroGossip1"),
    c(20026, "LarzukAct5IntroAmaGossip1", 0),
    c(20027, "LarzukGossip1", 0),
    c(20028, "LarzukGossip2", 0),
    l(20029, "LarzukGossip3"),
    l(20030, "LarzukGossip4"),
    l(20031, "LarzukGossip5"),
    l(20032, "LarzukGossip6"),
    l(20033, "LarzukGossip7"),
    l(20034, "LarzukGossip8"),
    l(20035, "LarzukGossip9"),
    l(20036, "LarzukGossip10"),
];

/// Speech bank.
const ANYA_ACT5: &[TalkLine] = &[
    l(20014, "AnyaAct5IntroGossip1"),
    l(20014, "AnyaAct5IntroGossip1"),
    l(20015, "AnyaGossip1"),
    l(20016, "AnyaGossip2"),
    l(20017, "AnyaGossip3"),
    l(20018, "AnyaGossip4"),
    l(20019, "AnyaGossip5"),
    l(20020, "AnyaGossip6"),
    l(20021, "AnyaGossip7"),
    l(20022, "AnyaGossip8"),
    l(20023, "AnyaGossip9"),
    l(20024, "AnyaGossip10"),
];

/// Speech bank.
const MALAH_ACT5: &[TalkLine] = &[
    l(20037, "MalahAct5IntroGossip1"),
    c(20038, "MalahAct5IntroSorGossip1", 1),
    c(20040, "MalahGossip1", 1),
    c(20041, "MalahGossip2", 4),
    l(20042, "MalahGossip3"),
    l(20043, "MalahGossip4"),
    l(20044, "MalahGossip5"),
    l(20045, "MalahGossip6"),
    l(20046, "MalahGossip7"),
    l(20047, "MalahGossip8"),
    l(20048, "MalahGossip9"),
    l(20049, "MalahGossip10"),
    l(20050, "MalahGossip11"),
    l(20051, "MalahGossip12"),
    l(20052, "MalahGossip13"),
    c(20039, "MalahAct5IntroBarGossip1", 4),
];

/// Speech bank.
const NIHLATHAK_ACT5: &[TalkLine] = &[
    l(20053, "NihlathakAct5IntroGossip1"),
    c(20054, "NihlathakAct5IntroAssGossip1", 6),
    c(20056, "NihlathakGossip1", 6),
    c(20057, "NihlathakGossip2", 2),
    l(20058, "NihlathakGossip3"),
    l(20059, "NihlathakGossip4"),
    l(20060, "NihlathakGossip5"),
    l(20061, "NihlathakGossip6"),
    l(20062, "NihlathakGossip7"),
    l(20063, "NihlathakGossip8"),
    l(20064, "NihlathakGossip9"),
    c(20055, "NihlathakAct5IntroNecGossip1", 2),
];

/// Speech bank.
const QUAL_KEHK_ACT5: &[TalkLine] = &[
    l(20065, "QualKehkAct5IntroGossip1"),
    c(20067, "QualKehkAct5IntroDruGossip1", 5),
    c(20068, "QualKehkGossip1", 3),
    c(20069, "QualKehkGossip2", 5),
    l(20070, "QualKehkGossip3"),
    l(20071, "QualKehkGossip4"),
    l(20072, "QualKehkGossip5"),
    l(20073, "QualKehkGossip6"),
    l(20074, "QualKehkGossip7"),
    l(20075, "QualKehkGossip8"),
    c(20066, "QualKehkAct5IntroPalGossip1", 3),
];

/// Speech bank.
const CAIN_ACT5: &[TalkLine] = &[
    l(20003, "CainAct5IntroGossip1"),
    l(20003, "CainAct5IntroGossip1"),
    l(20004, "CainAct5Gossip1"),
    l(20005, "CainAct5Gossip2"),
    l(20006, "CainAct5Gossip3"),
    l(20007, "CainAct5Gossip4"),
    l(20008, "CainAct5Gossip5"),
    l(20009, "CainAct5Gossip6"),
    l(20010, "CainAct5Gossip7"),
    l(20011, "CainAct5Gossip8"),
    l(20012, "CainAct5Gossip9"),
    l(20013, "CainAct5Gossip10"),
];

/// The talk table in its order (module doc). Player classes: 0 Amazon, 1 Sorceress, 2 Necromancer,
/// 3 Paladin, 4 Barbarian, 5 Druid, 6 Assassin.
pub const TALK_RECORDS: [TalkRecord; 46] = [

    TalkRecord { npc: 148, act: 0, introduction: true, rolls: 13, class_intro: None, lines: AKARA }, // akara
    TalkRecord { npc: 154, act: 0, introduction: true, rolls: 9, class_intro: None, lines: CHARSI }, // charsi
    TalkRecord { npc: 146, act: 0, introduction: false, rolls: 7, class_intro: None, lines: CAIN }, // cain1 (Tristram)
    TalkRecord { npc: 147, act: 0, introduction: true, rolls: 9, class_intro: None, lines: GHEED }, // gheed
    TalkRecord { npc: 150, act: 0, introduction: true, rolls: 12, class_intro: None, lines: KASHYA }, // kashya
    TalkRecord { npc: 155, act: 0, introduction: true, rolls: 11, class_intro: None, lines: WARRIV_ACT1 }, // warriv1
    TalkRecord { npc: 331, act: 0, introduction: true, rolls: 0, class_intro: None, lines: WARRIV_ACT1 }, // act2guard2
    TalkRecord { npc: 266, act: 0, introduction: true, rolls: 0, class_intro: None, lines: WARRIV_ACT1 }, // navi
    TalkRecord { npc: 408, act: 3, introduction: true, rolls: 0, class_intro: None, lines: WARRIV_ACT1 }, // malachai
    TalkRecord { npc: 175, act: 1, introduction: false, rolls: 7, class_intro: None, lines: WARRIV_ACT2 }, // warriv2
    TalkRecord { npc: 176, act: 1, introduction: false, rolls: 10, class_intro: None, lines: ATMA }, // atma
    TalkRecord { npc: 177, act: 1, introduction: true, rolls: 12, class_intro: None, lines: DROGNAN }, // drognan
    TalkRecord { npc: 199, act: 1, introduction: true, rolls: 12, class_intro: None, lines: ELZIX }, // elzix
    TalkRecord { npc: 200, act: 1, introduction: true, rolls: 11, class_intro: None, lines: GEGLASH }, // geglash
    TalkRecord { npc: 198, act: 1, introduction: true, rolls: 14, class_intro: None, lines: GRIEZ }, // greiz
    TalkRecord { npc: 201, act: 1, introduction: true, rolls: 10, class_intro: None, lines: JERHYN_ACT }, // jerhyn
    TalkRecord { npc: 202, act: 1, introduction: true, rolls: 12, class_intro: None, lines: LYSANDER }, // lysander
    TalkRecord { npc: 178, act: 1, introduction: true, rolls: 11, class_intro: None, lines: FARA }, // fara
    TalkRecord { npc: 210, act: 1, introduction: true, rolls: 12, class_intro: None, lines: MESHIF }, // meshif1
    TalkRecord { npc: 265, act: 0, introduction: false, rolls: 7, class_intro: None, lines: CAIN }, // cain5
    TalkRecord { npc: 244, act: 1, introduction: false, rolls: 7, class_intro: None, lines: CAIN_ACT2 }, // cain2
    TalkRecord { npc: 245, act: 2, introduction: true, rolls: 8, class_intro: None, lines: CAIN_ACT3 }, // cain3
    TalkRecord { npc: 246, act: 3, introduction: true, rolls: 3, class_intro: None, lines: CAIN_ACT4 }, // cain4
    TalkRecord { npc: 251, act: 1, introduction: true, rolls: 3, class_intro: None, lines: TYRAEL_ACT }, // tyrael1
    TalkRecord { npc: 252, act: 2, introduction: true, rolls: 9, class_intro: None, lines: ASHEARA }, // asheara
    TalkRecord { npc: 253, act: 2, introduction: true, rolls: 12, class_intro: None, lines: HRATLI_ACT }, // hratli
    TalkRecord { npc: 254, act: 2, introduction: true, rolls: 11, class_intro: None, lines: ALKOR }, // alkor
    TalkRecord { npc: 255, act: 2, introduction: true, rolls: 12, class_intro: None, lines: ORMUS }, // ormus
    TalkRecord { npc: 406, act: 2, introduction: true, rolls: 11, class_intro: None, lines: FARA }, // izualghost
    TalkRecord { npc: 257, act: 2, introduction: true, rolls: 11, class_intro: None, lines: FARA }, // halbu
    TalkRecord { npc: 264, act: 2, introduction: true, rolls: 11, class_intro: None, lines: MESHIF_ACT3 }, // meshif2
    TalkRecord { npc: 297, act: 2, introduction: true, rolls: 6, class_intro: None, lines: NATALYA }, // natalya
    TalkRecord { npc: 367, act: 3, introduction: true, rolls: 3, class_intro: None, lines: TYRAEL_ACT }, // tyrael2
    TalkRecord { npc: 405, act: 3, introduction: true, rolls: 3, class_intro: None, lines: TYRAEL_ACT }, // jamella
    TalkRecord { npc: 257, act: 3, introduction: true, rolls: 3, class_intro: None, lines: TYRAEL_ACT }, // halbu
    TalkRecord { npc: 511, act: 4, introduction: true, rolls: 12, class_intro: None, lines: LARZUK_ACT5 }, // larzuk
    TalkRecord { npc: 512, act: 4, introduction: true, rolls: 12, class_intro: None, lines: ANYA_ACT5 }, // drehya
    TalkRecord { npc: 513, act: 4, introduction: true, rolls: 16, class_intro: Some((4, 15)), lines: MALAH_ACT5 }, // malah
    TalkRecord { npc: 514, act: 4, introduction: true, rolls: 12, class_intro: Some((2, 11)), lines: NIHLATHAK_ACT5 }, // nihlathak
    TalkRecord { npc: 515, act: 4, introduction: true, rolls: 11, class_intro: Some((3, 10)), lines: QUAL_KEHK_ACT5 }, // qual-kehk
    TalkRecord { npc: 521, act: 4, introduction: true, rolls: 3, class_intro: None, lines: TYRAEL_ACT }, // tyrael3
    TalkRecord { npc: 520, act: 4, introduction: true, rolls: 12, class_intro: None, lines: CAIN_ACT5 }, // cain6
    TalkRecord { npc: 527, act: 4, introduction: true, rolls: 12, class_intro: None, lines: ANYA_ACT5 }, // drehyaiced
    TalkRecord { npc: 537, act: 4, introduction: true, rolls: 12, class_intro: None, lines: ANYA_ACT5 }, // ancientstatue1
    TalkRecord { npc: 538, act: 4, introduction: true, rolls: 12, class_intro: None, lines: ANYA_ACT5 }, // ancientstatue2
    TalkRecord { npc: 539, act: 4, introduction: true, rolls: 12, class_intro: None, lines: ANYA_ACT5 }, // ancientstatue3
];


/// The talk record of a monstats row (the first with that class); None: the NPC has none.
pub fn talk_of(npc: u16) -> Option<&'static TalkRecord> {
    TALK_RECORDS.iter().find(|r| r.npc == npc)
}

/// Whether the Acts I-V town NPC talk records are on (Act I town Cain 244 and the Acts II-V town NPCs).
/// `D2R_NPC_TALK_ALL_ACTS=0` disables them.
pub fn talk_all_acts_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("D2R_NPC_TALK_ALL_ACTS").map_or(true, |v| v.trim() != "0"))
}

/// Acts I-V town NPC talk records beyond the initial 6 Act I records. Keys are `vo.json` keys
/// (`metadata-audio-vo.json`, `vo=1`). Quest indices match `crate::quest_record`:
/// Act II: 9 Radament, 13 Summoner; Act V: 37 Prison of Ice, 38 Betrayal of Harrogath.
pub const TALK_RECORDS_EXTENDED: [TalkRecord; 25] = [
    // Act I: Deckard Cain in Rogue Encampment (class 244, no Introduction — Gossip + 0x27 topics + Back)
    TalkRecord {
        npc: 244,
        act: 0,
        introduction: false,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(54, "CainGossip1"),
            l(55, "CainGossip2"),
            l(56, "CainGossip3"),
            l(57, "CainGossip4"),
            l(58, "CainGossip5"),
        ],
    },
    // Act II: Greiz (198)
    TalkRecord {
        npc: 198,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(190, "GriezIntroGossip1"),
            l(191, "GriezGossip1"),
            l(192, "GriezGossip2"),
            l(193, "GriezGossip3"),
            l(194, "GriezGossip4"),
            l(195, "GriezGossip5"),
            l(196, "GriezGossip6"),
            l(197, "GriezGossip7"),
            l(198, "GriezGossip8"),
            l(199, "GriezGossip9"),
            l(200, "GriezGossip10"),
            l(201, "GriezGossip11"),
            l(202, "GriezGossip12"),
        ],
    },
    // Act II: Elzix (199)
    TalkRecord {
        npc: 199,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(203, "ElzixIntroGossip1"),
            c(204, "ElzixIntroNecGossip1", 2),
            c(205, "ElzixGossip1", 2),
            l(206, "ElzixGossip2"),
            l(207, "ElzixGossip3"),
            l(208, "ElzixGossip4"),
            l(209, "ElzixGossip5"),
            l(210, "ElzixGossip6"),
            l(211, "ElzixGossip7"),
            l(212, "ElzixGossip8"),
            l(213, "ElzixGossip9"),
            l(214, "ElzixGossip10"),
        ],
    },
    // Act II: Warriv (175)
    TalkRecord {
        npc: 175,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(215, "WarrivAct2IntroGossip1"),
            l(216, "WarrivAct2Gossip1"),
            l(217, "WarrivAct2Gossip2"),
            l(218, "WarrivAct2Gossip3"),
            l(219, "WarrivAct2Gossip4"),
            l(220, "WarrivAct2Gossip5"),
        ],
    },
    // Act II: Atma (176)
    TalkRecord {
        npc: 176,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(221, "AtmaIntroGossip1"),
            q(222, "AtmaGossip1", 9, false),
            l(223, "AtmaGossip2"),
            l(224, "AtmaGossip3"),
            l(225, "AtmaGossip4"),
            l(226, "AtmaGossip5"),
            l(227, "AtmaGossip6"),
            l(228, "AtmaGossip7"),
            l(229, "AtmaGossip8"),
        ],
    },
    // Act II: Geglash (200)
    TalkRecord {
        npc: 200,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(230, "GeglashIntroGossip1"),
            c(231, "GeglashIntroBarGossip1", 4),
            c(232, "GeglashGossip1", 4),
            l(233, "GeglashGossip2"),
            l(234, "GeglashGossip3"),
            l(235, "GeglashGossip4"),
            l(236, "GeglashGossip5"),
            l(237, "GeglashGossip6"),
            l(238, "GeglashGossip7"),
            l(239, "GeglashGossip8"),
            l(240, "GeglashGossip9"),
        ],
    },
    // Act II: Meshif (210)
    TalkRecord {
        npc: 210,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(241, "MeshifIntroGossip1"),
            c(242, "MeshifIntroAmaGossip1", 0),
            c(243, "MeshifGossip1", 0),
            l(244, "MeshifGossip2"),
            l(245, "MeshifGossip3"),
            l(246, "MeshifGossip4"),
            l(247, "MeshifGossip5"),
            l(248, "MeshifGossip6"),
            l(249, "MeshifGossip7"),
            l(250, "MeshifGossip8"),
            l(251, "MeshifGossip9"),
            l(252, "MeshifGossip10"),
        ],
    },
    // Act II: Jerhyn (201)
    TalkRecord {
        npc: 201,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(253, "JerhynActIntroGossip1"),
            l(256, "JerhynGossip1"),
            l(257, "JerhynGossip2"),
            l(258, "JerhynGossip3"),
            l(259, "JerhynGossip4"),
            l(260, "JerhynGossip5"),
            l(261, "JerhynGossip6"),
            l(262, "JerhynGossip7"),
        ],
    },
    // Act II: Fara (178)
    TalkRecord {
        npc: 178,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(263, "FaraIntroGossip1"),
            c(264, "FaraIntroPalGossip1", 3),
            c(265, "FaraGossip1", 3),
            l(266, "FaraGossip2"),
            l(267, "FaraGossip3"),
            l(268, "FaraGossip4"),
            l(269, "FaraGossip5"),
            l(270, "FaraGossip6"),
            l(271, "FaraGossip7"),
            l(272, "FaraGossip8"),
            l(273, "FaraGossip9"),
        ],
    },
    // Act II: Lysander (202)
    TalkRecord {
        npc: 202,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(274, "LysanderIntroGossip1"),
            l(275, "LysanderGossip1"),
            l(276, "LysanderGossip2"),
            l(277, "LysanderGossip3"),
            l(278, "LysanderGossip4"),
            l(279, "LysanderGossip5"),
            l(280, "LysanderGossip6"),
            l(281, "LysanderGossip7"),
            l(282, "LysanderGossip8"),
            l(283, "LysanderGossip9"),
            l(284, "LysanderGossip10"),
        ],
    },
    // Act II: Drognan (177)
    TalkRecord {
        npc: 177,
        act: 1,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(285, "DrognanIntroGossip1"),
            c(286, "DrognanIntroSorGossip1", 1),
            c(287, "DrognanGossip1", 1),
            l(288, "DrognanGossip2"),
            l(289, "DrognanGossip3"),
            q(290, "DrognanGossip4", 13, false),
            l(291, "DrognanGossip5"),
            l(292, "DrognanGossip6"),
            l(293, "DrognanGossip7"),
            l(294, "DrognanGossip8"),
            l(295, "DrognanGossip9"),
            l(296, "DrognanGossip10"),
        ],
    },
    // Act II: Cain (245)
    TalkRecord {
        npc: 245,
        act: 1,
        introduction: false,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(297, "CainAct2Gossip1"),
            l(298, "CainAct2Gossip2"),
            l(299, "CainAct2Gossip3"),
            l(300, "CainAct2Gossip4"),
            l(301, "CainAct2Gossip5"),
        ],
    },
    // Act II: Tyrael (251)
    TalkRecord {
        npc: 251,
        act: 1,
        introduction: false,
        rolls: 0,
        class_intro: None,
        lines: &[l(302, "TyraelGossip1")],
    },
    // Act III: Natalya (297)
    TalkRecord {
        npc: 297,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(453, "NatalyaIntroGossip1"),
            l(454, "NatalyaGossip1"),
            l(455, "NatalyaGossip2"),
            l(456, "NatalyaGossip3"),
            l(457, "NatalyaGossip4"),
        ],
    },
    // Act III: Cain (246)
    TalkRecord {
        npc: 246,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(458, "CainAct3IntroGossip1"),
            l(459, "CainAct3Gossip1"),
            l(460, "CainAct3Gossip2"),
            l(461, "CainAct3Gossip3"),
            l(462, "CainAct3Gossip4"),
            l(463, "CainAct3Gossip5"),
            l(464, "CainAct3Gossip6"),
        ],
    },
    // Act III: Hratli (253)
    TalkRecord {
        npc: 253,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(465, "HratliActIntroGossip1"),
            c(466, "HratliActIntroSorGossip1", 1),
            l(467, "HratliGossip1"),
            l(468, "HratliGossip2"),
            l(469, "HratliGossip3"),
            l(470, "HratliGossip4"),
            l(471, "HratliGossip5"),
            l(472, "HratliGossip6"),
            l(473, "HratliGossip7"),
            l(474, "HratliGossip8"),
            l(475, "HratliGossip9"),
            l(476, "HratliGossip10"),
            l(477, "HratliGossip11"),
        ],
    },
    // Act III: Meshif (264)
    TalkRecord {
        npc: 264,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(478, "MeshifAct3IntroGossip1"),
            c(479, "MeshifAct3IntroBarGossip1", 4),
            l(480, "MeshifAct3Gossip1"),
            l(481, "MeshifAct3Gossip2"),
            l(482, "MeshifAct3Gossip3"),
            l(483, "MeshifAct3Gossip4"),
            l(484, "MeshifAct3Gossip5"),
            l(485, "MeshifAct3Gossip6"),
            l(486, "MeshifAct3Gossip7"),
            l(487, "MeshifAct3Gossip8"),
            l(488, "MeshifAct3Gossip9"),
            l(489, "MeshifAct3Gossip10"),
        ],
    },
    // Act III: Asheara (252)
    TalkRecord {
        npc: 252,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(490, "AshearaIntroGossip1"),
            c(491, "AshearaIntroAmaGossip1", 0),
            c(492, "AshearaGossip1", 0),
            l(493, "AshearaGossip2"),
            l(494, "AshearaGossip3"),
            l(495, "AshearaGossip4"),
            l(496, "AshearaGossip5"),
            l(497, "AshearaGossip6"),
            l(498, "AshearaGossip7"),
            l(499, "AshearaGossip8"),
            l(500, "AshearaGossip9"),
        ],
    },
    // Act III: Alkor (254)
    TalkRecord {
        npc: 254,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(501, "AlkorIntroGossip1"),
            c(502, "AlkorIntroNecGossip1", 2),
            c(503, "AlkorGossip1", 2),
            l(504, "AlkorGossip2"),
            l(505, "AlkorGossip3"),
            l(506, "AlkorGossip4"),
            l(507, "AlkorGossip5"),
            l(508, "AlkorGossip6"),
            l(509, "AlkorGossip7"),
            l(510, "AlkorGossip8"),
            l(511, "AlkorGossip9"),
            l(512, "AlkorGossip10"),
        ],
    },
    // Act III: Ormus (255)
    TalkRecord {
        npc: 255,
        act: 2,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(514, "OrmusIntroGossip1"),
            c(515, "OrmusIntroPalGossip1", 3),
            c(516, "OrmusGossip1", 3),
            l(517, "OrmusGossip2"),
            l(518, "OrmusGossip3"),
            l(519, "OrmusGossip4"),
            l(520, "OrmusGossip5"),
            l(521, "OrmusGossip6"),
            l(522, "OrmusGossip7"),
            l(523, "OrmusGossip8"),
            l(524, "OrmusGossip9"),
            l(525, "OrmusGossip10"),
            l(526, "OrmusGossip11"),
        ],
    },
    // Act IV: Tyrael (367)
    TalkRecord {
        npc: 367,
        act: 3,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[l(664, "TyraelActIntroGossip1"), l(665, "TyraelAct4Gossip1")],
    },
    // Act IV: Cain (265)
    TalkRecord {
        npc: 265,
        act: 3,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[l(666, "CainAct4IntroGossip1"), l(667, "CainAct4Gossip1")],
    },
    // Act V: Cain (520)
    TalkRecord {
        npc: 520,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20003, "CainAct5IntroGossip1"),
            l(20004, "CainAct5Gossip1"),
            l(20005, "CainAct5Gossip2"),
            l(20006, "CainAct5Gossip3"),
            l(20007, "CainAct5Gossip4"),
            l(20008, "CainAct5Gossip5"),
            l(20009, "CainAct5Gossip6"),
            l(20010, "CainAct5Gossip7"),
            q(20011, "CainAct5Gossip8", 37, true),
            l(20012, "CainAct5Gossip9"),
            l(20013, "CainAct5Gossip10"),
        ],
    },
    // Act V: Anya (512)
    TalkRecord {
        npc: 512,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20014, "AnyaAct5IntroGossip1"),
            l(20015, "AnyaGossip1"),
            l(20016, "AnyaGossip2"),
            l(20017, "AnyaGossip3"),
            l(20018, "AnyaGossip4"),
            l(20019, "AnyaGossip5"),
            l(20020, "AnyaGossip6"),
            l(20021, "AnyaGossip7"),
            l(20022, "AnyaGossip8"),
            q(20023, "AnyaGossip9", 38, false),
            l(20024, "AnyaGossip10"),
        ],
    },
    // Act V: Larzuk (511)
    TalkRecord {
        npc: 511,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20025, "LarzukAct5IntroGossip1"),
            c(20026, "LarzukAct5IntroAmaGossip1", 0),
            c(20027, "LarzukGossip1", 0),
            l(20028, "LarzukGossip2"),
            l(20029, "LarzukGossip3"),
            l(20030, "LarzukGossip4"),
            q(20031, "LarzukGossip5", 38, false),
            l(20032, "LarzukGossip6"),
            l(20033, "LarzukGossip7"),
            l(20034, "LarzukGossip8"),
            l(20035, "LarzukGossip9"),
            l(20036, "LarzukGossip10"),
        ],
    },
];

/// The remaining three Act V dual-class-intro NPCs (Malah, Nihlathak, Qual-Kehk).
pub const TALK_RECORDS_ACT5_DUAL: [TalkRecord; 3] = [
    // Act V: Malah (513) — dual class intro (Sor=1, Bar=4)
    TalkRecord {
        npc: 513,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20037, "MalahAct5IntroGossip1"),
            c(20038, "MalahAct5IntroSorGossip1", 1),
            c(20039, "MalahAct5IntroBarGossip1", 4),
            c(20040, "MalahGossip1", 1),
            c(20041, "MalahGossip2", 4),
            l(20042, "MalahGossip3"),
            l(20043, "MalahGossip4"),
            l(20044, "MalahGossip5"),
            l(20045, "MalahGossip6"),
            l(20046, "MalahGossip7"),
            l(20047, "MalahGossip8"),
            l(20048, "MalahGossip9"),
            l(20049, "MalahGossip10"),
            l(20050, "MalahGossip11"),
            l(20051, "MalahGossip12"),
            l(20052, "MalahGossip13"),
        ],
    },
    // Act V: Nihlathak (514) — dual class intro (Ass=6, Nec=2)
    TalkRecord {
        npc: 514,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20053, "NihlathakAct5IntroGossip1"),
            c(20054, "NihlathakAct5IntroAssGossip1", 6),
            c(20055, "NihlathakAct5IntroNecGossip1", 2),
            c(20056, "NihlathakGossip1", 6),
            c(20057, "NihlathakGossip2", 2),
            l(20058, "NihlathakGossip3"),
            l(20059, "NihlathakGossip4"),
            l(20060, "NihlathakGossip5"),
            l(20061, "NihlathakGossip6"),
            l(20062, "NihlathakGossip7"),
            l(20063, "NihlathakGossip8"),
            l(20064, "NihlathakGossip9"),
        ],
    },
    // Act V: Qual-Kehk (515) — dual class intro (Pal=3, Dru=5)
    TalkRecord {
        npc: 515,
        act: 4,
        introduction: true,
        rolls: 0,
        class_intro: None,
        lines: &[
            l(20065, "QualKehkAct5IntroGossip1"),
            c(20066, "QualKehkAct5IntroPalGossip1", 3),
            c(20067, "QualKehkAct5IntroDruGossip1", 5),
            c(20068, "QualKehkGossip1", 3),
            c(20069, "QualKehkGossip2", 5),
            l(20070, "QualKehkGossip3"),
            l(20071, "QualKehkGossip4"),
            l(20072, "QualKehkGossip5"),
            l(20073, "QualKehkGossip6"),
            l(20074, "QualKehkGossip7"),
            l(20075, "QualKehkGossip8"),
            l(20076, "QualKehkGossip9"),
        ],
    },
];

/// Total count of extended records (Acts I-V beyond [`TALK_RECORDS`]).
pub const EXTENDED_RECORDS_COUNT: usize = TALK_RECORDS_EXTENDED.len() + TALK_RECORDS_ACT5_DUAL.len();

/// Looks up a talk record across all Acts I-V (`TALK_RECORDS_EXTENDED` /
/// `TALK_RECORDS_ACT5_DUAL` first so cursor/intro indices match `extended_slot`, then `TALK_RECORDS`).
pub fn talk_of_all_acts(npc: u16) -> Option<&'static TalkRecord> {
    TALK_RECORDS_EXTENDED
        .iter()
        .find(|r| r.npc == npc)
        .or_else(|| TALK_RECORDS_ACT5_DUAL.iter().find(|r| r.npc == npc))
        .or_else(|| talk_of(npc))
}

/// Index in the extended cursor array (`0..EXTENDED_RECORDS_COUNT`) for an extended NPC.
pub fn extended_slot(npc: u16) -> Option<usize> {
    TALK_RECORDS_EXTENDED
        .iter()
        .position(|r| r.npc == npc)
        .or_else(|| {
            TALK_RECORDS_ACT5_DUAL
                .iter()
                .position(|r| r.npc == npc)
                .map(|i| TALK_RECORDS_EXTENDED.len() + i)
        })
}

/// Index of the first gossip line in an extended talk record.
pub fn first_gossip(record: &TalkRecord) -> usize {
    if !record.introduction {
        return 0;
    }
    let intros = record.lines.iter().take_while(|l| l.key.contains("Intro")).count();
    intros.min(record.lines.len().saturating_sub(1))
}

/// Introduction line index for records with 1, 2, or 3 leading intro lines (Act V dual intros).
pub fn extended_introduction_line(record: &TalkRecord, player_class: u8) -> usize {
    let first_gossip = first_gossip(record);
    for (i, line) in record.lines.iter().enumerate().take(first_gossip).skip(1) {
        if line.class == Some(player_class) {
            return i;
        }
    }
    0
}

/// Gossip cursor for an extended talk record, honoring class and confirmed quest-state flags.
pub fn extended_gossip_cursor(record: &TalkRecord, seed: &mut UnitSeed, facts: &TalkFacts) -> usize {
    let first = first_gossip(record);
    let count = record.lines.len() as u32;
    let eligible = |line: &TalkLine| -> bool {
        if !line.for_class(facts.player_class) {
            return false;
        }
        match line.quest {
            None => true,
            Some((quest, state)) => (facts.quest_done)(quest) == Some(state),
        }
    };
    for _ in 0..CURSOR_TRIES {
        let r = if count > 0 { seed.roll(count) as usize } else { 0 };
        if r < first {
            continue;
        }
        if eligible(&record.lines[r]) {
            return r;
        }
    }
    for i in first..record.lines.len() {
        if eligible(&record.lines[i]) {
            return i;
        }
    }
    first
}

/// Computes all extended gossip cursors from one seed.
pub fn extended_gossip_cursors(seed: &mut UnitSeed, facts: &TalkFacts) -> [usize; EXTENDED_RECORDS_COUNT] {
    let mut out = [0usize; EXTENDED_RECORDS_COUNT];
    for (i, r) in TALK_RECORDS_EXTENDED.iter().enumerate() {
        out[i] = extended_gossip_cursor(r, seed, facts);
    }
    let base = TALK_RECORDS_EXTENDED.len();
    for (i, r) in TALK_RECORDS_ACT5_DUAL.iter().enumerate() {
        out[base + i] = extended_gossip_cursor(r, seed, facts);
    }
    out
}

/// The unit seed and its RNG (module note).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnitSeed {
    pub lo: u32,
    pub hi: u32,
}

impl UnitSeed {
    pub fn new(seed: u64) -> Self {
        UnitSeed { lo: seed as u32, hi: (seed >> 32) as u32 }
    }

    /// One roll below `count` (> 0): the new low half modulo `count`, a mask for a power of two.
    pub fn roll(&mut self, count: u32) -> u32 {
        let next = u64::from(self.lo) * RNG_MULTIPLIER + u64::from(self.hi);
        self.lo = next as u32;
        self.hi = (next >> 32) as u32;
        if count & (count - 1) == 0 { self.lo & (count - 1) } else { self.lo % count }
    }
}

/// What a line choice reads: the player's class and flag 0 of a quest record index (None: unknown).
pub struct TalkFacts<'a> {
    pub player_class: u8,
    pub quest_done: &'a dyn Fn(u8) -> Option<bool>,
}

impl TalkLine {
    fn for_class(&self, class: u8) -> bool {
        self.class.is_none_or(|c| c == class)
    }
}

/// The gossip cursor of one record (module note); advances `seed`.
pub fn gossip_cursor(record: &TalkRecord, seed: &mut UnitSeed, facts: &TalkFacts) -> usize {
    let count = u32::from(record.rolls);
    for _ in 0..CURSOR_TRIES {
        let r = if count > 0 { seed.roll(count) as usize } else { 0 };
        if r < FIRST_GOSSIP {
            continue;
        }
        let line = &record.lines[r];
        if !line.for_class(facts.player_class) {
            continue;
        }
        match line.quest {
            None => return r,
            Some((quest, state)) if (facts.quest_done)(quest) == Some(state) => return r,
            Some(_) => {}
        }
    }
    FIRST_GOSSIP
}

/// All cursors in table order from one seed.
pub fn gossip_cursors(seed: &mut UnitSeed, facts: &TalkFacts) -> [usize; TALK_RECORDS.len()] {
    TALK_RECORDS.map(|r| gossip_cursor(&r, seed, facts))
}

/// The Introduction line index (module note).
pub fn introduction_line(record: &TalkRecord, player_class: u8) -> usize {
    if let Some((_, line)) = record.class_intro.filter(|(class, _)| *class == player_class) {
        return usize::from(line);
    }
    usize::from(record.lines.get(1).is_some_and(|l| l.class == Some(player_class)))
}

/// One row of the Talk submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TalkRow {
    Introduction,
    Gossip,
    /// A server message row of kind 2, by its string id (quest event owner; unavailable here).
    Topic(u16),
    Back,
}

impl TalkRow {
    /// String id of the row text (a topic: the server's string id).
    pub fn string_id(self) -> u16 {
        match self {
            TalkRow::Introduction => INTRODUCTION_STRING,
            TalkRow::Gossip => GOSSIP_STRING,
            TalkRow::Topic(id) => id,
            TalkRow::Back => BACK_STRING,
        }
    }

    /// Chosen here (Introduction, Gossip, Back); topics are listed but unavailable.
    pub fn available(self) -> bool {
        !matches!(self, TalkRow::Topic(_))
    }
}

/// The server message rows of one kind, in order.
pub fn messages_of(info: &NpcInfo, kind: u8) -> impl Iterator<Item = u16> + '_ {
    info.rows().iter().filter(move |(k, _)| *k == kind).map(|(_, id)| *id)
}

/// The Talk submenu rows of a record and the interaction's 0x27 rows, in submenu order.
pub fn talk_rows(record: &TalkRecord, info: &NpcInfo) -> Vec<TalkRow> {
    let mut rows = Vec::with_capacity(3 + usize::from(info.count));
    if record.introduction {
        rows.push(TalkRow::Introduction);
    }
    rows.push(TalkRow::Gossip);
    rows.extend(messages_of(info, MESSAGE_TOPIC).map(TalkRow::Topic));
    rows.push(TalkRow::Back);
    rows
}

/// Introduction or Gossip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SpeechKind {
    Introduction,
    Gossip,
}

/// A voice line the NPC says now (no message is sent for it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Speech {
    pub npc: u32,
    /// monstats row
    pub class: u16,
    pub kind: SpeechKind,
    pub line: TalkLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkState {
    /// The submenu is shown.
    Rows,
    /// A line is said; the rows do nothing until it ends.
    Speaking(Speech),
}

/// The open Talk submenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenTalk {
    pub npc: u32,
    pub record: &'static TalkRecord,
    pub state: TalkState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TalkRefused {
    NotOpen,
    /// The Talk submenu of another NPC is open.
    Stale { open: u32 },
    /// A line is said; the rows do nothing.
    Speaking,
    /// The row is not in this submenu.
    NotOffered(TalkRow),
    /// Listed, not supported here (quest topics).
    Unsupported(TalkRow),
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    //! The records are the table data (module doc); the 0x27 rows are synthetic (layout). Seeds are made up.
    use super::*;

    fn any_quest(_: u8) -> Option<bool> {
        None
    }

    #[test]
    fn records_keep_the_classic_layout() {
        for r in &TALK_RECORDS {
            assert!(r.lines.len() > FIRST_GOSSIP, "{}", r.npc);
            assert!(r.lines.iter().all(|l| l.class.is_none_or(|c| c < ANY_CLASS)));
            let first = r.lines[0].key;
            assert!(first.contains("Intro") || !r.introduction, "{first}");
        }
        assert_eq!(talk_of(155).map(|r| r.lines[2].key), Some("WarrivGossip1"));
        assert_eq!(talk_of(244).map(|r| r.lines[2].key), Some("CainAct2Gossip1"), "Lut Gholein Cain");
        assert!(!talk_of(146).unwrap().introduction);
        assert_eq!(talk_of(999), None);
        for r in &TALK_RECORDS {
            assert!(usize::from(r.rolls) <= r.lines.len(), "{}", r.npc);
            assert!(r.rolls == 0 || usize::from(r.rolls) == r.lines.len(), "{}", r.npc);
            if let Some((_, line)) = r.class_intro {
                assert!(usize::from(line) < r.lines.len(), "{}", r.npc);
            }
        }
        // the first record of a class wins: Halbu's first record is the Act III one
        assert_eq!(talk_of(257).unwrap().act, 2);
        assert_eq!(TALK_RECORDS.iter().filter(|r| r.rolls == 0).count(), 3);
    }

    #[test]
    fn the_classic_rng() {
        let mut s = UnitSeed::new(1);
        // lo * 0x6AC690C5 + hi with lo 1, hi 0
        assert_eq!(s.roll(13), 0x6AC6_90C5 % 13);
        assert_eq!(s, UnitSeed { lo: 0x6AC6_90C5, hi: 0 });
        let next = 0x6AC6_90C5u64 * 0x6AC6_90C5;
        assert_eq!(s.roll(8), (next as u32) & 7, "a power of two masks");
        assert_eq!(s, UnitSeed { lo: next as u32, hi: (next >> 32) as u32 });
    }

    #[test]
    fn introduction_picks_the_class_line() {
        let akara = talk_of(148).unwrap();
        assert_eq!(introduction_line(akara, 1), 1, "sorceress");
        assert_eq!(introduction_line(akara, 0), 0);
        assert_eq!(akara.lines[introduction_line(akara, 1)].key, "AkaraIntroSorGossip1");
        // Act V: one more class first
        let malah = talk_of(513).unwrap();
        assert_eq!(malah.lines[introduction_line(malah, 4)].key, "MalahAct5IntroBarGossip1");
        assert_eq!(malah.lines[introduction_line(malah, 1)].key, "MalahAct5IntroSorGossip1");
        assert_eq!(malah.lines[introduction_line(malah, 0)].key, "MalahAct5IntroGossip1");
        let nihlathak = talk_of(514).unwrap();
        assert_eq!(nihlathak.lines[introduction_line(nihlathak, 2)].key, "NihlathakAct5IntroNecGossip1");
        assert_eq!(nihlathak.lines[introduction_line(nihlathak, 6)].key, "NihlathakAct5IntroAssGossip1");
        let qual = talk_of(515).unwrap();
        assert_eq!(qual.lines[introduction_line(qual, 3)].key, "QualKehkAct5IntroPalGossip1");
        assert_eq!(qual.lines[introduction_line(qual, 5)].key, "QualKehkAct5IntroDruGossip1");
    }

    #[test]
    fn a_zero_count_record_keeps_cursor_two_without_a_roll() {
        let navi = talk_of(266).unwrap();
        let facts = TalkFacts { player_class: 0, quest_done: &any_quest };
        let mut s = UnitSeed::new(5);
        assert_eq!(gossip_cursor(navi, &mut s, &facts), FIRST_GOSSIP);
        assert_eq!(s, UnitSeed::new(5), "no roll");
    }

    #[test]
    fn the_unresolved_quest_line_is_never_kept() {
        let hratli = talk_of(253).unwrap();
        assert_eq!(hratli.lines[11].quest, Some((UNRESOLVED_QUEST, true)));
        // every known quest is done; the quest record has 48 words (`QuestRecord::flag` is None past them)
        let done = |q: u8| (q < 48).then_some(true);
        let facts = TalkFacts { player_class: 0, quest_done: &done };
        for seed in 0..400u64 {
            assert_ne!(gossip_cursor(hratli, &mut UnitSeed::new(seed), &facts), 11, "seed {seed}");
        }
    }

    #[test]
    fn gossip_cursor_follows_the_roll_rules() {
        let warriv = talk_of(155).unwrap();
        let facts_ama = TalkFacts { player_class: 0, quest_done: &any_quest };
        // Replay the rolls by hand for several seeds and check each kept roll's rules.
        for seed in 0..200u64 {
            let mut s = UnitSeed::new(seed);
            let mut replay = s;
            let got = gossip_cursor(warriv, &mut s, &facts_ama);
            let mut want = FIRST_GOSSIP;
            for _ in 0..CURSOR_TRIES {
                let r = replay.roll(warriv.lines.len() as u32) as usize;
                // amazon: line 2 is for paladins, quest lines are unknown and refused
                if r >= 4 && warriv.lines[r].quest.is_none() {
                    want = r;
                    break;
                }
            }
            assert_eq!(got, want, "seed {seed}");
            assert!(got == FIRST_GOSSIP || warriv.lines[got].for_class(0));
        }
        // a known quest state keeps the quest line
        let done = |q: u8| (q == 4).then_some(true);
        let facts = TalkFacts { player_class: 3, quest_done: &done };
        let cursors: Vec<usize> = (0..400u64).map(|seed| gossip_cursor(warriv, &mut UnitSeed::new(seed), &facts)).collect();
        assert!(cursors.contains(&3), "WarrivGossip2 needs quest 4 done");
        assert!(!cursors.contains(&10), "WarrivGossip9 needs quest 4 not done");
        assert!(!cursors.contains(&9), "quest 6 unknown");
    }

    #[test]
    fn all_cursors_share_one_seed_in_table_order() {
        let facts = TalkFacts { player_class: 4, quest_done: &any_quest };
        let mut s = UnitSeed::new(0x1234_5678_9ABC);
        let all = gossip_cursors(&mut s, &facts);
        let mut t = UnitSeed::new(0x1234_5678_9ABC);
        for (i, r) in TALK_RECORDS.iter().enumerate() {
            assert_eq!(all[i], gossip_cursor(r, &mut t, &facts));
        }
        assert_eq!(s, t);
    }

    #[test]
    fn submenu_rows_in_classic_order() {
        let info = NpcInfo { unit_type: 1, guid: 9, count: 3, messages: [(2, 0x1001), (0, 0x1002), (2, 0x1003), (2, 0x1004), (0, 0), (0, 0), (0, 0), (0, 0)] };
        let akara = talk_of(148).unwrap();
        assert_eq!(talk_rows(akara, &info), [TalkRow::Introduction, TalkRow::Gossip, TalkRow::Topic(0x1001), TalkRow::Topic(0x1003), TalkRow::Back]);
        assert_eq!(talk_rows(talk_of(146).unwrap(), &info)[0], TalkRow::Gossip, "no introduction");
        assert_eq!(messages_of(&info, MESSAGE_AT_START).collect::<Vec<_>>(), [0x1002]);
        assert_eq!((TalkRow::Back.string_id(), TalkRow::Topic(5).available(), TalkRow::Gossip.available()), (0x0D48, false, true));
    }

    #[test]
    fn extended_all_acts_records_support_town_cain_dual_intros_and_quest_gating() {
        for r in TALK_RECORDS_EXTENDED.iter().chain(TALK_RECORDS_ACT5_DUAL.iter()) {
            assert!(!r.lines.is_empty(), "npc {}", r.npc);
            assert!(r.lines.iter().all(|l| l.class.is_none_or(|c| c < ANY_CLASS)), "npc {}", r.npc);
            assert!(talk_of_all_acts(r.npc).is_some(), "npc {}", r.npc);
            assert!(extended_slot(r.npc).is_some(), "npc {}", r.npc);
            let first = first_gossip(r);
            assert!(first < r.lines.len(), "npc {} must have at least one gossip line", r.npc);
            if r.introduction {
                assert!(r.lines[0].key.contains("Intro"), "npc {}", r.npc);
            }
        }
        // Act I Town Cain (244): no Introduction, has Gossip
        let cain1 = talk_of_all_acts(244).unwrap();
        assert!(!cain1.introduction);
        assert_eq!(first_gossip(cain1), 0);
        // Act V Malah (513): dual class intro (Sor=1, Bar=4)
        let malah = talk_of_all_acts(513).unwrap();
        assert_eq!(first_gossip(malah), 3);
        assert_eq!(malah.lines[extended_introduction_line(malah, 0)].key, "MalahAct5IntroGossip1");
        assert_eq!(malah.lines[extended_introduction_line(malah, 1)].key, "MalahAct5IntroSorGossip1");
        assert_eq!(malah.lines[extended_introduction_line(malah, 4)].key, "MalahAct5IntroBarGossip1");
        // Act V Qual-Kehk (515): dual class intro (Pal=3, Dru=5)
        let qk = talk_of_all_acts(515).unwrap();
        assert_eq!(qk.lines[extended_introduction_line(qk, 3)].key, "QualKehkAct5IntroPalGossip1");
        assert_eq!(qk.lines[extended_introduction_line(qk, 5)].key, "QualKehkAct5IntroDruGossip1");
        // Quest-gated gossip: Act V Cain's Anya line (quest 37 = true) only selectable when quest 37 is done.
        let cain5 = talk_of_all_acts(520).unwrap();
        let q37_false = |q: u8| (q == 37).then_some(false);
        let q37_true = |q: u8| (q == 37).then_some(true);
        let f_before = TalkFacts { player_class: 1, quest_done: &q37_false };
        let f_after = TalkFacts { player_class: 1, quest_done: &q37_true };
        let before: Vec<usize> = (0..200u64).map(|s| extended_gossip_cursor(cain5, &mut UnitSeed::new(s), &f_before)).collect();
        let after: Vec<usize> = (0..200u64).map(|s| extended_gossip_cursor(cain5, &mut UnitSeed::new(s), &f_after)).collect();
        assert!(!before.contains(&8), "CainAct5Gossip8 must not play before Prison of Ice");
        assert!(after.contains(&8), "CainAct5Gossip8 plays after Prison of Ice");
    }
}
