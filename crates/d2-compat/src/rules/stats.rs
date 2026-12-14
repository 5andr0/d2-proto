//! The stat table. A stat's id is its row; messages and saves carry the id and a value field
//! whose width and encoding the stat's row gives. A 1.14d client reads those fields with its
//! own widths, so every stat id keeps them.

use super::{KeyedCells, StatRules, UnusedStats};

pub(super) const STATS: StatRules = StatRules {
    // Stat ids past this hold stats a 1.14d host and client lack. They stay in the table, but
    // properties that put them on an item are dropped.
    count: 359,
    // Ids that hold no stat. The later build gives some of them new stats; their fields keep
    // the widths of the unused rows.
    unused: &[
        UnusedStats {
            ids: 183..=187,
            name_offset: 0,
            cells: &[("1.09-Save Bits", "14"), ("1.09-Save Add", "0")],
        },
        UnusedStats {
            ids: 189..=193,
            name_offset: 0,
            cells: &[("1.09-Save Bits", "10"), ("1.09-Save Add", "0")],
        },
        UnusedStats {
            ids: 200..=200,
            name_offset: 0,
            cells: &[("1.09-Save Bits", "21"), ("1.09-Save Add", "0")],
        },
        UnusedStats {
            ids: 202..=203,
            name_offset: 0,
            cells: &[("1.09-Save Bits", "21"), ("1.09-Save Add", "0")],
        },
        UnusedStats {
            ids: 205..=213,
            name_offset: 1,
            cells: &[
                ("Send Bits", "30"),
                ("Signed", "1"),
                ("Encode", "3"),
                ("1.09-Save Bits", "30"),
                ("1.09-Save Add", "0"),
            ],
        },
    ],
    field_columns: &[
        "Send Bits",
        "Send Param Bits",
        "CSvBits",
        "CSvParam",
        "1.09-Save Bits",
        "Save Bits",
        "Save Param Bits",
        "Send Other",
        "Signed",
        "Saved",
        "CSvSigned",
        "Encode",
        "1.09-Save Add",
        "Save Add",
    ],
    fields: FIELDS,
};

/// Field cells the later build widened.
pub(super) const FIELDS: KeyedCells = &[
    // Resistances are saved in 8 bits; the later build saves 9 with a larger offset.
    (
        "itemstatcost",
        "Stat",
        "damageresist",
        &[("Save Bits", "8"), ("Save Add", "0")],
    ),
    (
        "itemstatcost",
        "Stat",
        "magicresist",
        &[("Save Bits", "8"), ("Save Add", "0")],
    ),
    (
        "itemstatcost",
        "Stat",
        "fireresist",
        &[("Save Bits", "8"), ("Save Add", "50")],
    ),
    (
        "itemstatcost",
        "Stat",
        "lightresist",
        &[("Save Bits", "8"), ("Save Add", "50")],
    ),
    (
        "itemstatcost",
        "Stat",
        "coldresist",
        &[("Save Bits", "8"), ("Save Add", "50")],
    ),
    (
        "itemstatcost",
        "Stat",
        "poisonresist",
        &[("Save Bits", "8"), ("Save Add", "50")],
    ),
    // Stats sent without a parameter, or with an 8-bit one; the later build sends 16 bits.
    (
        "itemstatcost",
        "Stat",
        "skill_pierce",
        &[("Send Param Bits", "")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_melee_th",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_melee_dmg",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_melee_crit",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_throw_th",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_throw_dmg",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_mastery_throw_crit",
        &[("Send Param Bits", "8")],
    ),
    (
        "itemstatcost",
        "Stat",
        "passive_weaponblock",
        &[("Send Param Bits", "8")],
    ),
];

/// The event a stat reacts to.
pub(super) const EVENTS: KeyedCells = &[
    // Thorns answers melee hits only.
    (
        "itemstatcost",
        "Stat",
        "item_attackertakesdamage",
        &[("itemevent1", "damagedinmelee")],
    ),
];
