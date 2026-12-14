//! Tables the host and client index by position: inventory pages and hirelings. A row keeps
//! its position, so an index in a message or a save names the same row on both sides.

use super::{KeyedCells, Position};

/// The trade page grid, the pages built from it and where they go.
const TRADE_PAGE: &str = "Trade Page 2";
const TRADE_PAGE_2: &str = "Trade Page 2-2";

pub(super) const POSITIONS: &[Position] = &[
    // Hirelings the later build adds, kept after the classic ones.
    Position::Last {
        table: "hireling",
        column: "Id",
        ids: 30..=38,
    },
    // Guild vault and trophy case pages, which the later build lacks: the trade page with
    // their own grid, before the expansion pages and before the second big bank page.
    Position::Insert {
        table: "inventory",
        key_column: "class",
        before: "Expansion",
        copy_of: TRADE_PAGE,
        cells: &[
            ("class", "Guild Vault Page 1"),
            ("gridLeft", "16"),
            ("gridRight", "303"),
            ("gridTop", "199"),
            ("gridBottom", "313"),
        ],
    },
    Position::Insert {
        table: "inventory",
        key_column: "class",
        before: "Expansion",
        copy_of: TRADE_PAGE,
        cells: &[
            ("class", "Trophy Case Page 1"),
            ("gridLeft", "16"),
            ("gridRight", "303"),
            ("gridTop", "199"),
            ("gridBottom", "313"),
        ],
    },
    Position::Insert {
        table: "inventory",
        key_column: "class",
        before: "Big Bank Page2",
        copy_of: TRADE_PAGE_2,
        cells: &[
            ("class", "Guild Vault Page2"),
            ("gridLeft", "96"),
            ("gridRight", "383"),
            ("gridTop", "259"),
            ("gridBottom", "373"),
        ],
    },
    Position::Insert {
        table: "inventory",
        key_column: "class",
        before: "Big Bank Page2",
        copy_of: TRADE_PAGE_2,
        cells: &[
            ("class", "Trophy Case Page2"),
            ("gridLeft", "96"),
            ("gridRight", "383"),
            ("gridTop", "259"),
            ("gridBottom", "373"),
        ],
    },
    // The rows each table has once the rules above have run.
    Position::Rows {
        table: "itemtypes",
        count: 104,
    },
    Position::Rows {
        table: "inventory",
        count: 33,
    },
    Position::Rows {
        table: "hireling",
        count: 120,
    },
];

/// The stash grid a client builds for itself.
pub(super) const CELLS: KeyedCells = &[
    (
        "inventory",
        "class",
        "Big Bank Page 1",
        &[("gridX", "6"), ("gridY", "8")],
    ),
    (
        "inventory",
        "class",
        "Big Bank Page2",
        &[("gridX", "6"), ("gridY", "8")],
    ),
];
