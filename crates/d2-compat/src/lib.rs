//! Rules that fit the files of a later game build to a classic 1.14d host and client.
//!
//! The later build's text tables are read as shipped and transformed before any consumer parses
//! them. The output keeps the later build's columns, with the values a 1.14d wire and record
//! layout need; [`host_layout`] then gives a table the classic column names. Three profiles
//! ([`Profile`]):
//!
//! - `wire`, always: content the later build adds is dropped; stat ids and their field widths,
//!   function ids, references between tables, cells whose meaning changed, level and stash
//!   sizes, rows of tables indexed by position, and columns the later build removed are those
//!   a 1.14d host and client expect.
//! - `legacy_content`: only the rows a stock client has stay.
//! - `balance_114`: those rows get the values a stock client has ([`Rules::balance`]), in
//!   groups switched one by one ([`Balance`]): the values the game plays by, the values a
//!   client only shows, graphics references and string keys the later build's string files
//!   lack.
//!
//! [`Profile::CLASSIC`], the default, applies all three: full 1.14d parity, keeping the later
//! build's graphics references and string keys where its own files need them.
//!
//! The rules ([`Rules`], [`LATER_BUILD`]) are keyed by row name and column name, never by a
//! copied row: a rule whose row, column or record the loaded data lacks refuses the table, and
//! so does a value that needs a wider 1.14d field. The rules name the builds they were checked
//! against; another build is refused unless the caller allows it. Everything a rule changed is
//! noted in a [`Report`].
//!
//! [`Converter`] is the entry point: given the build, it fits text tables by name (gathering
//! what each table's rules need from the others), the animation data and the string files. The
//! passes are also public: [`fit_table`], [`host_layout`], [`fit_animdata`], [`fit_strings`].
//! The crate depends on nothing but `std`.

mod animdata;
mod convert;
mod fit;
mod properties;
mod report;
mod rules;
mod strings;
mod table;

pub use animdata::fit_animdata;
pub use convert::{Converter, Source};
pub use fit::{
    Balance, Facts, Needs, Profile, fit_table, host_layout, key_columns, later_item_types, needs,
    row_names,
};
pub use properties::StatFacts;
pub use report::{Finding, Note, Refusal, Report};
pub use rules::{
    AddedColumn, Animation, BalanceRow, BalanceRules, BalanceTable, CellGroup, Change,
    ClassicTable, FunctionRules, Ids, KeyedCells, LATER_BUILD, LaterContent, LayoutRules,
    LegacyRows, LegacyRules, Position, Redirect, Renumbered, RowKey, Rules, StatRules, StringRules,
    Unmarked, UnusedStats,
};
pub use strings::{StringTables, fit_strings};
pub use table::TextTable;

#[cfg(test)]
mod tests;
