//! Tables the later build does not ship. A 1.14d host compiles every table in one pass, and
//! later tables index the rows of these, so each is built from the rows below.

use super::ClassicTable;

pub(super) const TABLES: &[ClassicTable] = &[
    // The one arena rule a 1.14d game runs: its score for each kind of kill and death.
    ClassicTable {
        name: "arena",
        columns: &[
            "Arena",
            "Suicide",
            "PlayerKill",
            "PlayerKillPercent",
            "MonsterKill",
            "PlayerDeath",
            "PlayerDeathPercent",
            "MonsterDeath",
        ],
        rows: &[&["Deathmatch", "-6", "2", "10", "1", "-2", "-10", "-1"]],
    },
    // The hireling descriptions, whose codes the hireling table's `HireDesc` column names; a
    // hireling row keeps the index of its description, so the order is the classic one.
    ClassicTable {
        name: "hiredesc",
        columns: &["Hireling Description", "Code"],
        rows: &[
            &["None", ""],
            &["Fire Arrow", "farw"],
            &["Cold Arrow", "carw"],
            &["Combat", "comb"],
            &["Defensive Auras", "def"],
            &["Offensive Auras", "off"],
            &["Fire Spells", "fire"],
            &["Cold Spells", "cold"],
            &["Lightning Spells", "ltng"],
        ],
    },
    // The drop chances, in percent, of a monster's heart, body part, treasure class and
    // component, for composited and other monsters.
    ClassicTable {
        name: "monitempercent",
        columns: &[
            "Name",
            "HeartPercent",
            "BodyPartPercent",
            "TreasureClassPercent",
            "ComponentPercent",
        ],
        rows: &[
            &["Composited", "0", "0", "20", "0"],
            &["NonComposited", "0", "0", "20", "0"],
        ],
    },
    // The unique monster titles: sixteen rows, none of them used.
    ClassicTable {
        name: "uniquetitle",
        columns: &["Name"],
        rows: &[
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
            &["unused"],
        ],
    },
    // The character templates of a development tool. The host never reads them; one empty
    // template keeps the compile whole.
    ClassicTable {
        name: "chartemplate",
        columns: &["Template", "Name"],
        rows: &[&["None", ""]],
    },
];
