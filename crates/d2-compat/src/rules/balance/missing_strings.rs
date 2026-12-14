//! String keys the later build's string files lack.

use crate::rules::BalanceTable;

#[rustfmt::skip]
pub(in crate::rules) const MISSING_STRINGS: &[BalanceTable] = &[
    BalanceTable {
        table: "monstats",
        key: &["Id"],
        restored: &[],
        columns: &[],
        rows: &[
            ("act5hire1", 1, &[("NameStr", "Act 5 Hireling 1hs")]),
            ("act5hire2", 1, &[("NameStr", "Act 5 Hireling 2hs")]),
        ],
        inserted: &[],
        order: &[],
    },
];
