//! Content the later build adds: a player class with its skills, states, items and monsters,
//! and the rows that go with them. A 1.14d host and client have none of it, so every profile
//! drops it.

use super::LaterContent;

pub(super) const LATER_CONTENT: LaterContent = LaterContent {
    // Row ranges (data rows, first and last) of the added content.
    rows: &[
        ("skills", 373, 426),
        ("states", 190, 231),
        ("overlay", 294, 333),
        ("missiles", 686, 735),
        ("uniqueitems", 408, 426),
        ("setitems", 128, 140),
        ("sets", 33, 35),
        ("automagic", 36, 43),
        ("monstats", 743, 751),
        ("monai", 148, 154),
    ],
    class: ("war", "Warlock"),
    item_types: &["warl", "grim", "blde", "sppl", "cjwl", "csch"],
    item_codes: &[
        "cjw", "xa1", "xa2", "xa3", "xa4", "xa5", "ua1", "ua2", "ua3", "ua4", "ua5", "um1", "um2",
        "um3", "um4", "um5", "um6", "wa1", "wa2", "wa3", "wa4", "wa5", "wa6", "wa7", "wa8", "wa9",
        "waa", "wab", "wac", "wad", "wae", "waf",
    ],
    pet_types: &["demon", "binddemon"],
};
