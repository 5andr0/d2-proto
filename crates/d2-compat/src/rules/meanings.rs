//! Cells whose meaning the later build changed: the host reads them with the classic meaning.

use super::{KeyedCells, Renumbered};

pub(super) const CELLS: KeyedCells = &[
    // Potions, books, scrolls and runes cast no item spell where the host uses them through its
    // own code, and are usable as the host's item code expects.
    ("misc", "code", "hpo", &[("pSpell", "")]),
    ("misc", "code", "mpo", &[("pSpell", "")]),
    ("misc", "code", "hpf", &[("pSpell", "")]),
    ("misc", "code", "mpf", &[("pSpell", "")]),
    ("misc", "code", "bks", &[("useable", "0")]),
    ("misc", "code", "bkd", &[("pSpell", ""), ("useable", "0")]),
    ("misc", "code", "xyz", &[("pSpell", "")]),
    ("misc", "code", "ass", &[("pSpell", "")]),
    ("misc", "code", "hrb", &[("pSpell", "9")]),
    ("misc", "code", "tr2", &[("pSpell", "")]),
    ("misc", "code", "toa", &[("pSpell", "")]),
    ("misc", "code", "rps", &[("pSpell", ""), ("useable", "1")]),
    ("misc", "code", "rpl", &[("pSpell", ""), ("useable", "1")]),
    ("misc", "code", "bps", &[("pSpell", ""), ("useable", "1")]),
    ("misc", "code", "bpl", &[("pSpell", ""), ("useable", "1")]),
    ("misc", "code", "0sc", &[("pSpell", ""), ("useable", "1")]),
    // State flags: which states a cure removes, which states share a group, which are sent and
    // which stay when states are cleared.
    ("states", "state", "freeze", &[("curable", "")]),
    ("states", "state", "poison", &[("curable", "")]),
    ("states", "state", "cold", &[("curable", "")]),
    ("states", "state", "confuse", &[("group", "")]),
    ("states", "state", "skilldelay", &[("nosend", "")]),
    ("states", "state", "fullsetgeneric", &[("noclear", "")]),
    ("states", "state", "monsterset", &[("noclear", "")]),
    // Unique monster mods with no constant behind them.
    (
        "monumod",
        "uniquemod",
        "ai_after_death",
        &[("constants", "")],
    ),
    (
        "monumod",
        "uniquemod",
        "shatter_on_death",
        &[("constants", "")],
    ),
    ("monumod", "uniquemod", "ghostly", &[("constants", "")]),
    // Druid summons that count as one group.
    ("pettype", "pet type", "spiritwolf", &[("group", "1")]),
    ("pettype", "pet type", "fenris", &[("group", "1")]),
    ("pettype", "pet type", "grizzly", &[("group", "1")]),
    // Vendor prices once a quest is done: the quest flag and the price multipliers (1024 is
    // the base price).
    (
        "npc",
        "npc",
        "jamella",
        &[
            ("questflag A", "41"),
            ("questbuymult A", "1024"),
            ("questsellmult A", "922"),
            ("questrepmult A", "1024"),
        ],
    ),
    (
        "npc",
        "npc",
        "halbu",
        &[
            ("questflag A", "41"),
            ("questbuymult A", "1024"),
            ("questsellmult A", "922"),
            ("questrepmult A", "1024"),
        ],
    ),
    (
        "npc",
        "npc",
        "malah",
        &[
            ("questflag A", "41"),
            ("questsellmult A", "922"),
            ("questflag B", "35"),
            ("questbuymult B", "1024"),
            ("questsellmult B", "512"),
            ("questrepmult B", "1024"),
        ],
    ),
    (
        "npc",
        "npc",
        "drehya",
        &[
            ("questflag A", "41"),
            ("questsellmult A", "922"),
            ("questflag B", "35"),
            ("questbuymult B", "1024"),
            ("questsellmult B", "512"),
            ("questrepmult B", "1024"),
        ],
    ),
    (
        "npc",
        "npc",
        "larzuk",
        &[
            ("questflag A", "41"),
            ("questsellmult A", "922"),
            ("questflag B", "35"),
            ("questbuymult B", "1024"),
            ("questsellmult B", "512"),
            ("questrepmult B", "1024"),
        ],
    ),
    (
        "npc",
        "npc",
        "nihlathak",
        &[
            ("questflag A", "41"),
            ("questsellmult A", "922"),
            ("questflag B", "35"),
            ("questbuymult B", "1024"),
            ("questsellmult B", "512"),
            ("questrepmult B", "1024"),
        ],
    ),
    // The quest that opens these levels.
    (
        "levels",
        "Name",
        "Act 3 - Mephisto 1",
        &[("QuestFlag", "21"), ("QuestFlagEx", "21")],
    ),
    (
        "levels",
        "Name",
        "Act 3 - Mephisto 2",
        &[("QuestFlag", "21"), ("QuestFlagEx", "21")],
    ),
    (
        "levels",
        "Name",
        "Act 3 - Mephisto 3",
        &[("QuestFlag", "21"), ("QuestFlagEx", "21")],
    ),
    // Shrine effect arguments.
    (
        "shrines",
        "Name",
        "None",
        &[("Arg0", "100"), ("Arg1", "100")],
    ),
    (
        "shrines",
        "Name",
        "Refilling Shrine",
        &[("Arg0", "100"), ("Arg1", "100")],
    ),
    (
        "shrines",
        "Name",
        "Health Shrine",
        &[("Arg0", "200"), ("Arg1", "400")],
    ),
    (
        "shrines",
        "Name",
        "Mana Shrine",
        &[("Arg0", "200"), ("Arg1", "400")],
    ),
    ("shrines", "Name", "Armor Shrine", &[("Arg1", "1")]),
    ("shrines", "Name", "Experience Shrine", &[("Arg1", "50")]),
];

/// Level sizes a client builds its maps with.
pub(super) const MAPS: KeyedCells = &[
    // The throne of destruction's temple levels.
    (
        "levels",
        "Name",
        "Act 5 - Temple 1",
        &[
            ("SizeX", "80"),
            ("SizeY", "80"),
            ("SizeX(N)", "80"),
            ("SizeY(N)", "80"),
            ("SizeX(H)", "80"),
            ("SizeY(H)", "80"),
        ],
    ),
    (
        "levels",
        "Name",
        "Act 5 - Temple 2",
        &[
            ("SizeX", "80"),
            ("SizeY", "80"),
            ("SizeX(N)", "80"),
            ("SizeY(N)", "80"),
            ("SizeX(H)", "80"),
            ("SizeY(H)", "80"),
        ],
    ),
];

pub(super) const RENUMBERED: &[Renumbered] = &[
    // Treasure class groups: the later build numbers one group one higher.
    Renumbered {
        table: "treasureclassex",
        column: "group",
        later: "19",
        host: "18",
    },
];
