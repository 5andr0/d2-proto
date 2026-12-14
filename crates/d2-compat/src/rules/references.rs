//! References between tables: a row names a skill, a monster class, a state or an item type
//! that a 1.14d host and client know by another name or in another place.

use super::KeyedCells;

pub(super) const CELLS: KeyedCells = &[
    // Sword, knife, spear and polearm types are melee weapons, as the host's checks expect.
    ("itemtypes", "Code", "swor", &[("Equiv1", "mele")]),
    ("itemtypes", "Code", "knif", &[("Equiv1", "mele")]),
    ("itemtypes", "Code", "spea", &[("Equiv1", "mele")]),
    ("itemtypes", "Code", "pole", &[("Equiv1", "mele")]),
    // The barbarian's blade mastery is the classic sword mastery, with its state, item type and
    // description.
    (
        "skilldesc",
        "skilldesc",
        "blade mastery",
        &[
            ("skilldesc", "sword mastery"),
            ("str short", "skillsd127"),
            ("descline1", "51"),
            ("descline2", "2"),
            ("desctexta2", "StrSkill22"),
            ("desctextb2", "StrSkill23"),
            ("desccalca2", "math"),
            ("descline3", "2"),
            ("desctexta3", "StrSkill4"),
            ("desctextb3", "StrSkill23"),
            ("desccalca3", "madm"),
        ],
    ),
    (
        "skills",
        "skill",
        "Blade Mastery",
        &[
            ("skill", "Sword Mastery"),
            ("skilldesc", "sword mastery"),
            ("passivestate", "swordmastery"),
            ("passiveitype", "swor"),
            ("leftskill", ""),
            ("Param1", "28"),
        ],
    ),
    (
        "states",
        "state",
        "blademastery",
        &[("state", "swordmastery")],
    ),
    // Monster skills name the skills a 1.14d host has.
    ("monstats", "Id", "sandleaper1", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper2", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper3", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper4", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper5", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper6", &[("Skill1", "Leap")]),
    ("monstats", "Id", "sandleaper7", &[("Skill1", "Leap")]),
    ("monstats", "Id", "duriel", &[("Skill4", "Holy Freeze")]),
    ("monstats", "Id", "uberduriel", &[("Skill4", "Holy Freeze")]),
    (
        "monstats",
        "Id",
        "ancientbarb3",
        &[("Skill1", "Leap Attack")],
    ),
    // Monsters that end their class chain.
    ("monstats", "Id", "hellbovine", &[("NextInClass", "")]),
    ("monstats", "Id", "suicideminion8", &[("NextInClass", "")]),
    // Superuniques of these monster classes.
    (
        "superuniques",
        "Superunique",
        "Dark Elder",
        &[("Class", "zombie5")],
    ),
    (
        "superuniques",
        "Superunique",
        "The Cow King",
        &[("Class", "hellbovine")],
    ),
];
