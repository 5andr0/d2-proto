//! The rules, as data the passes of [`crate::fit`] read. [`LATER_BUILD`] holds the rules for
//! the later build's tables; each group lives in its own module, commented by what it keeps.
//!
//! Every rule names its rows by key (a skill, a stat, a level ...) and its columns by name. A
//! rule whose row or column the loaded tables lack refuses the table, so a changed table is
//! reported instead of loaded half fitted.

use std::ops::RangeInclusive;

use crate::report::Finding;

mod animdata;
mod balance;
mod content;
mod functions;
mod layout;
mod legacy;
mod meanings;
mod positions;
mod references;
mod removed;
mod stats;
mod strings;
mod tables;

/// Cells of rows named by key: table, key column, row key, and the cells by column.
pub type KeyedCells = &'static [(
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
)];

/// Every rule the passes apply.
#[derive(Debug)]
pub struct Rules {
    /// Content the later build adds, dropped in every profile.
    pub later: LaterContent,
    /// The stat table: its id set and the cells that size or encode message and save fields.
    pub stats: StatRules,
    /// The function ids the host has, and what replaces the ids it lacks.
    pub functions: FunctionRules,
    /// Cells rows get before any other rule, grouped by purpose.
    pub cells: &'static [CellGroup],
    /// Tables indexed by position: the rows they need where they need them.
    pub positions: &'static [Position],
    /// Columns the host reads that the later tables lack.
    pub added_columns: &'static [AddedColumn],
    /// Cell values the later tables number differently.
    pub renumbered: &'static [Renumbered],
    /// The `legacy_content` profile: the rows and cells a stock client has.
    pub legacy: LegacyRules,
    /// The host's column names and the columns it reads that the later tables fold into
    /// others ([`crate::host_layout`]).
    pub layout: LayoutRules,
    /// The builds whose data these rules were checked against ([`crate::Converter::new`]).
    pub builds: &'static [u32],
    /// The `balance_114` profile: the classic values of rows a stock client has.
    pub balance: BalanceRules,
    /// The tables the later build does not ship that a 1.14d host compiles.
    pub tables: &'static [ClassicTable],
    /// Animation records whose timing a client computes from its own copy.
    pub animations: &'static [Animation],
    /// The string files and the language the string tables are built from.
    pub strings: StringRules,
}

/// The later build's string files ([`crate::fit_strings`]).
#[derive(Debug)]
pub struct StringRules {
    /// The file names under the string folder whose entries the host's tables resolve.
    pub files: &'static [&'static str],
    /// The language whose text the tables hold.
    pub language: &'static str,
}

/// Content the later build adds that a 1.14d host and client do not have.
#[derive(Debug)]
pub struct LaterContent {
    /// Row ranges (data rows, first and last) of that content, per table.
    pub rows: &'static [(&'static str, usize, usize)],
    /// The added player class: its code, and the class name that tables keyed by class use.
    pub class: (&'static str, &'static str),
    /// Added item types; types equivalent to one of these are dropped too.
    pub item_types: &'static [&'static str],
    /// Added item codes.
    pub item_codes: &'static [&'static str],
    /// Added pet types.
    pub pet_types: &'static [&'static str],
}

/// The stat table. A row's stat id is its position.
#[derive(Debug)]
pub struct StatRules {
    /// The number of stat ids; later rows have stats the host lacks.
    pub count: usize,
    /// Ids below the count that hold no stat, and the cells of their rows.
    pub unused: &'static [UnusedStats],
    /// The columns that size or encode message and save fields. An unused id gets the cells of
    /// its [`UnusedStats`] in these columns, an empty cell where it lists none.
    pub field_columns: &'static [&'static str],
    /// Field cells by stat name, reported as [`Finding::ClassicField`].
    pub fields: KeyedCells,
}

/// Unused stat ids and the cells of their rows.
#[derive(Debug)]
pub struct UnusedStats {
    pub ids: RangeInclusive<usize>,
    /// The row's stat name is `unused` and the id less this number.
    pub name_offset: usize,
    pub cells: &'static [(&'static str, &'static str)],
}

impl StatRules {
    /// The unused-id rule of stat id `id`, if the id holds no stat.
    pub fn unused(&self, id: usize) -> Option<&UnusedStats> {
        self.unused.iter().find(|rule| rule.ids.contains(&id))
    }

    /// Whether stat id `id` holds a stat the host has.
    pub fn is_stat(&self, id: usize) -> bool {
        id < self.count && self.unused(id).is_none()
    }
}

/// Function ids per column, and the rows that replace ids the host lacks.
#[derive(Debug)]
pub struct FunctionRules {
    /// Columns holding function ids, per table, and how the table's rows are named. A column
    /// [`FunctionRules::ids`] does not list is one the host does not read.
    pub columns: &'static [(&'static str, RowKey, &'static [&'static str])],
    /// The ids the host has, per table and column. An empty cell is id 0.
    pub ids: &'static [(&'static str, &'static str, Ids)],
    /// Rows holding an id the host lacks: the cells that replace theirs.
    pub redirects: &'static [Redirect],
}

/// The cells that replace the function ids of rows named by key, in the key columns of the
/// table's [`RowKey`].
#[derive(Debug)]
pub struct Redirect {
    pub table: &'static str,
    pub keys: &'static [&'static str],
    pub cells: &'static [(&'static str, &'static str)],
}

/// How a function table's rows are named.
#[derive(Debug)]
pub enum RowKey {
    /// By the named columns.
    Columns(&'static [&'static str]),
    /// By position: the table's row number is the id, so a row is never dropped. Its
    /// redirects name it by the given column.
    Position(&'static str),
}

/// The ids a function column may hold.
#[derive(Debug)]
pub enum Ids {
    /// These numbers, and these other cell values.
    Numbers(&'static [RangeInclusive<u32>], &'static [&'static str]),
    /// The names of the rows of another fitted table (see [`crate::Facts::names`]).
    Rows(&'static str),
}

/// Cells for rows named by key, reported as one finding.
#[derive(Debug)]
pub struct CellGroup {
    pub finding: Finding,
    pub cells: KeyedCells,
}

/// Where rows of a table indexed by position go.
#[derive(Debug)]
pub enum Position {
    /// Rows whose `column` holds a number in `ids` go after every other row.
    Last {
        table: &'static str,
        column: &'static str,
        ids: RangeInclusive<u32>,
    },
    /// A row the later table lacks: a copy of row `copy_of` with `cells` (its key among them),
    /// inserted before row `before`. Both rows are named by `key_column`.
    Insert {
        table: &'static str,
        key_column: &'static str,
        before: &'static str,
        copy_of: &'static str,
        cells: &'static [(&'static str, &'static str)],
    },
    /// The table holds at least this many rows once the rules above have run; a later row past
    /// them is reported as [`Finding::AppendedRow`]. Fewer refuse the table.
    Rows { table: &'static str, count: usize },
}

/// A column the later table lacks: the rows that hold a value, by key; every other row gets an
/// empty cell.
#[derive(Debug)]
pub struct AddedColumn {
    pub table: &'static str,
    pub column: &'static str,
    pub key_column: &'static str,
    pub values: &'static [(&'static str, &'static str)],
}

/// A cell value the later table numbers differently.
#[derive(Debug)]
pub struct Renumbered {
    pub table: &'static str,
    pub column: &'static str,
    pub later: &'static str,
    pub host: &'static str,
}

/// The rows a stock client has, for the `legacy_content` profile.
#[derive(Debug)]
pub struct LegacyRules {
    pub rows: &'static [(&'static str, LegacyRows)],
    /// Cells applied with the profile only, before any other rule.
    pub cells: KeyedCells,
    /// Animation records a stock client lacks, dropped.
    pub animations: &'static [&'static str],
    /// Animation names the later build holds a second record for; the second is dropped.
    pub repeated_animations: &'static [&'static str],
}

/// Which rows of a table the `legacy_content` profile keeps.
#[derive(Clone, Copy, Debug)]
pub enum LegacyRows {
    /// The first rows, once the other rules have run.
    Count(usize),
    /// The rows whose `firstLadderSeason` cell is empty, with exceptions.
    Unmarked(Unmarked),
}

/// Exceptions to the rows a [`LegacyRows::Unmarked`] table keeps.
#[derive(Clone, Copy, Debug)]
pub struct Unmarked {
    /// Marked rows kept: rows a stock client has unfinished that the later build finished and
    /// marks.
    pub kept: &'static [&'static str],
    /// Unmarked rows dropped: rows a stock client lacks that the later build doesn't mark.
    pub dropped: &'static [&'static str],
    /// Unmarked rows dropped by a word in their key, case ignored.
    pub dropped_words: &'static [&'static str],
}

impl Unmarked {
    /// No exceptions.
    pub const NONE: Self = Self {
        kept: &[],
        dropped: &[],
        dropped_words: &[],
    };
}

/// The host's column layout.
#[derive(Debug)]
pub struct LayoutRules {
    /// Columns the host reads under another name: table, the host's name, the later name.
    pub renamed: &'static [(&'static str, &'static str, &'static str)],
    /// The preset ids (`Def`, first and last) of the expansion's level presets.
    pub expansion_presets: RangeInclusive<u32>,
    /// Columns only the later build has, removed from the host's layout: a 1.14d table holds
    /// at most 280 columns, and a column the host compiles that a stock table lacks keeps the
    /// host's default.
    pub later_columns: &'static [(&'static str, &'static [&'static str])],
}

/// The `balance_114` profile: the values a stock client has in the rows it shares with the
/// later build, in groups a consumer switches one by one ([`crate::Balance`]).
#[derive(Debug)]
pub struct BalanceRules {
    /// Values the game plays by.
    pub gameplay: &'static [BalanceTable],
    /// Values a client only shows.
    pub display: &'static [BalanceTable],
    /// References to graphics files.
    pub assets: &'static [BalanceTable],
    /// String keys the later build's string files lack.
    pub missing_strings: &'static [BalanceTable],
    /// Animation records the later build retimed.
    pub animations: &'static [Animation],
}

/// The classic values of one table. Restored columns are added and the rows put in order
/// first; the keyed rows are then found by the later build's keys, before the column changes
/// and row cells change any of them; inserted rows come last.
#[derive(Debug)]
pub struct BalanceTable {
    pub table: &'static str,
    /// The columns that name a row; a row key joins their cells with `|`.
    pub key: &'static [&'static str],
    /// Columns the later table lacks, added with an empty cell in every row.
    pub restored: &'static [&'static str],
    /// Changes to every row of a column.
    pub columns: &'static [(&'static str, Change)],
    /// Cells of rows named by key: the key, which row of that name (1 for the first) and the
    /// cells by column.
    pub rows: &'static [BalanceRow],
    /// Rows the later table lacks: the data row they take, and their cells by column (other
    /// cells are empty).
    pub inserted: &'static [(usize, &'static [(&'static str, &'static str)])],
    /// Rows named by these keys (the later build's), in this order, come before every other
    /// row.
    pub order: &'static [&'static str],
}

/// The cells of a row named by key: the key, which row of that name (1 for the first) and the
/// cells by column.
pub type BalanceRow = (&'static str, u16, &'static [(&'static str, &'static str)]);

/// A change to every row of a column.
#[derive(Debug)]
pub enum Change {
    /// A cell holding the first value of a pair gets the second.
    Map(&'static [(&'static str, &'static str)]),
    /// Every cell gets this value.
    Set(&'static str),
    /// Every cell gets the row's cell in the named column.
    Copy(&'static str),
}

/// A table the later build does not ship, built from the rules: its columns and rows.
#[derive(Debug)]
pub struct ClassicTable {
    pub name: &'static str,
    pub columns: &'static [&'static str],
    pub rows: &'static [&'static [&'static str]],
}

impl ClassicTable {
    /// The text table, each line ended with CR LF.
    pub fn text(&self) -> Vec<u8> {
        let mut text = self.columns.join("\t");
        text.push_str("\r\n");
        for row in self.rows {
            text.push_str(&row.join("\t"));
            text.push_str("\r\n");
        }
        text.into_bytes()
    }
}

/// An animation record's timing: its name and the speed a stock client uses.
#[derive(Debug)]
pub struct Animation {
    pub name: &'static str,
    pub speed: u32,
}

impl Rules {
    /// The table `name` the rules build, if the later build does not ship it.
    pub fn classic_table(&self, name: &str) -> Option<&ClassicTable> {
        self.tables.iter().find(|table| table.name == name)
    }
}

/// The rules for the later build's tables.
pub const LATER_BUILD: Rules = Rules {
    later: content::LATER_CONTENT,
    stats: stats::STATS,
    functions: functions::FUNCTIONS,
    cells: &[
        CellGroup {
            finding: Finding::ClassicField,
            cells: stats::FIELDS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: stats::EVENTS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: references::CELLS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: functions::CELLS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: meanings::CELLS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: meanings::MAPS,
        },
        CellGroup {
            finding: Finding::RestoredRow,
            cells: positions::CELLS,
        },
    ],
    positions: positions::POSITIONS,
    added_columns: removed::COLUMNS,
    renumbered: meanings::RENUMBERED,
    legacy: legacy::LEGACY,
    layout: layout::LAYOUT,
    builds: &[93847, 95032],
    balance: balance::BALANCE,
    tables: tables::TABLES,
    animations: animdata::ANIMATIONS,
    strings: strings::STRINGS,
};

impl Position {
    /// The table the rule applies to.
    pub fn table(&self) -> &'static str {
        match self {
            Self::Last { table, .. } | Self::Insert { table, .. } | Self::Rows { table, .. } => {
                table
            }
        }
    }
}
