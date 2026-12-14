//! The passes that apply [`Rules`] to one table, in order. Each pass reads only its own rules.

use std::collections::{HashMap, HashSet};

use crate::properties::{StatFacts, check_properties};
use crate::report::{Finding, Refusal, Report};
use crate::rules::{
    BalanceRules, BalanceTable, Change, Ids, KeyedCells, LaterContent, LegacyRows, Position,
    RowKey, Rules, StatRules,
};
use crate::table::TextTable;

/// Which rules apply beyond the `wire` rules every fitted table gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Keep only the rows a stock client has.
    pub legacy_content: bool,
    /// Which groups of [`Rules::balance`] give those rows the values a stock client has.
    pub balance_114: Balance,
}

impl Profile {
    /// The `wire` rules alone.
    pub const WIRE: Self = Self {
        legacy_content: false,
        balance_114: Balance::NONE,
    };
    /// Full 1.14d parity: the content and the values of a stock client.
    pub const CLASSIC: Self = Self {
        legacy_content: true,
        balance_114: Balance::CLASSIC,
    };
}

/// Full 1.14d parity ([`Profile::CLASSIC`]).
impl Default for Profile {
    fn default() -> Self {
        Self::CLASSIC
    }
}

/// The groups of [`crate::BalanceRules`] a profile applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Balance {
    /// Values the game plays by.
    pub gameplay: bool,
    /// Values a client only shows.
    pub display: bool,
    /// The classic graphics references, in place of the later build's.
    pub assets: bool,
    /// The classic string keys the later build's string files lack, in place of the later
    /// build's keys.
    pub missing_strings: bool,
}

impl Balance {
    pub const NONE: Self = Self {
        gameplay: false,
        display: false,
        assets: false,
        missing_strings: false,
    };
    /// Every value a stock client has, except the graphics references and the string keys the
    /// later build's files lack: a client drawing the later build's graphics and text needs
    /// those as the later build has them.
    pub const CLASSIC: Self = Self {
        gameplay: true,
        display: true,
        assets: false,
        missing_strings: false,
    };

    /// Whether any group applies.
    pub fn any(self) -> bool {
        self.gameplay || self.display || self.assets || self.missing_strings
    }
}

/// What the rules for one table need to know about other tables.
#[derive(Debug, Default)]
pub struct Facts<'a> {
    /// The item types of the later build's added content ([`later_item_types`]).
    pub later_item_types: Option<&'a HashSet<Vec<u8>>>,
    /// The fitted stat and property tables ([`StatFacts`]).
    pub stats: Option<&'a StatFacts>,
    /// The row names of other fitted tables, by table name ([`row_names`]).
    pub names: HashMap<&'static str, &'a HashSet<Vec<u8>>>,
}

/// What [`fit_table`] needs in [`Facts`] for a table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    pub later_item_types: bool,
    pub stats: bool,
    /// Tables whose row names the table's function columns are checked against.
    pub names: Vec<&'static str>,
}

/// What [`fit_table`] needs to know about other tables to fit table `name`.
pub fn needs(name: &str, rules: &Rules) -> Needs {
    Needs {
        later_item_types: matches!(name, "armor" | "weapons" | "misc" | "itemtypes"),
        stats: name == "skills" || crate::properties::has_properties(name),
        names: rules
            .functions
            .ids
            .iter()
            .filter(|(table, _, _)| *table == name)
            .filter_map(|(_, _, ids)| match ids {
                Ids::Rows(table) => Some(*table),
                Ids::Numbers(..) => None,
            })
            .collect(),
    }
}

/// Fit the later build's table `name` to the 1.14d wire, with `profile.legacy_content` to the
/// content of a stock client and with `profile.balance_114` to its values, which are given
/// after every other rule. The table keeps the later build's columns; columns the host reads
/// that the later table lacks are added. A rule's row or column that the table
/// lacks, a value that does not fit its 1.14d field, or too few rows where the table is
/// indexed by position refuse the table.
pub fn fit_table(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    profile: Profile,
    facts: &Facts,
    report: &mut Report,
) -> Result<(), Refusal> {
    if table.rows.is_empty() {
        return Ok(());
    }
    let mut missing = Vec::new();
    for group in rules.cells {
        missing.extend(give_cells(name, table, group.cells, group.finding, report));
    }
    if profile.legacy_content {
        missing.extend(give_cells(
            name,
            table,
            rules.legacy.cells,
            Finding::RestoredRow,
            report,
        ));
    }
    if !missing.is_empty() {
        return Err(Refusal::MissingKeys(missing));
    }
    let needed = needs(name, rules);
    let mut missing_facts = Vec::new();
    if needed.later_item_types && facts.later_item_types.is_none() {
        missing_facts.push(format!("{name}: the later item types are needed"));
    }
    if needed.stats && facts.stats.is_none() {
        missing_facts.push(format!("{name}: the stat and property tables are needed"));
    }
    for table_name in &needed.names {
        if !facts.names.contains_key(table_name) {
            missing_facts.push(format!("{name}: the row names of {table_name} are needed"));
        }
    }
    if !missing_facts.is_empty() {
        return Err(Refusal::MissingKeys(missing_facts));
    }
    drop_later_content(name, table, &rules.later, facts, report);
    if let Some(stats) = facts.stats {
        drop_unknown_skill_stats(name, table, stats, report);
    }
    renumber(name, table, rules, report);
    let positioned = rules
        .positions
        .iter()
        .any(|position| position.table() == name);
    if profile.legacy_content && !positioned {
        let missing = drop_new_content(name, table, rules, report);
        if !missing.is_empty() {
            return Err(Refusal::MissingKeys(missing));
        }
    }
    fit_stats(name, table, &rules.stats, profile.legacy_content, report);
    keep_classic_functions(name, table, rules, facts, report);
    keep_positions(name, table, rules, profile.legacy_content, report)?;
    let mut missing = add_columns(name, table, rules, report);
    missing.extend(give_balance(
        name,
        table,
        &rules.balance,
        profile.balance_114,
        report,
    ));
    if !missing.is_empty() {
        return Err(Refusal::MissingKeys(missing));
    }
    match facts.stats {
        Some(stats) => check_properties(name, table, stats, report).map_err(Refusal::FieldWidth),
        None => Ok(()),
    }
}

/// Give table `name` the host's column layout: the host's names for renamed columns, and the
/// columns the later table folds into others, derived from them. A skill's `delay` is its
/// `localdelay`, else its `globaldelay`, and it goes before `perdelay`; a monster's `NoShldBlock` is set where its
/// `ShieldBlockOverride` is 1; a level preset's `Expansion` is set for the expansion preset
/// ids. Columns only the later build has ([`crate::LayoutRules::later_columns`]) are then
/// removed; a listed column the table lacks refuses it.
pub fn host_layout(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    report: &mut Report,
) -> Result<(), Refusal> {
    if table.rows.is_empty() {
        return Ok(());
    }
    for (_, host, later) in rules
        .layout
        .renamed
        .iter()
        .filter(|(table, _, _)| *table == name)
    {
        if table.column(host).is_some() {
            continue;
        }
        if let Some(column) = table.column(later) {
            table.rename_column(column, host);
            report.note(
                Finding::RenamedColumn,
                name,
                "",
                *host,
                format!("from {later}"),
            );
        }
    }
    let derived: Option<(&str, Vec<Vec<u8>>)> = match name {
        "skills" => match (
            table.column("delay"),
            table.column("localdelay"),
            table.column("globaldelay"),
        ) {
            (None, Some(local), global) => Some((
                "delay",
                (0..table.len())
                    .map(|row| {
                        let local = table.cell(row, local);
                        if same_number(local, b"") {
                            global.map_or(Vec::new(), |global| table.cell(row, global).to_vec())
                        } else {
                            local.to_vec()
                        }
                    })
                    .collect(),
            )),
            _ => None,
        },
        "monstats" => match (
            table.column("NoShldBlock"),
            table.column("ShieldBlockOverride"),
        ) {
            (None, Some(over)) => Some((
                "NoShldBlock",
                (0..table.len())
                    .map(|row| {
                        if table.cell(row, over) == b"1" {
                            b"1".to_vec()
                        } else {
                            Vec::new()
                        }
                    })
                    .collect(),
            )),
            _ => None,
        },
        "lvlprest" => match (table.column("Expansion"), table.column("Def")) {
            (None, Some(def)) => Some((
                "Expansion",
                (0..table.len())
                    .map(|row| {
                        let id = std::str::from_utf8(table.cell(row, def))
                            .ok()
                            .and_then(|cell| cell.parse::<u32>().ok());
                        if id.is_some_and(|id| rules.layout.expansion_presets.contains(&id)) {
                            b"1".to_vec()
                        } else {
                            b"0".to_vec()
                        }
                    })
                    .collect(),
            )),
            _ => None,
        },
        _ => None,
    };
    if let Some((column_name, values)) = derived {
        let set = values
            .iter()
            .filter(|value| !same_number(value, b""))
            .count();
        table.add_column(column_name, values);
        report.note(
            Finding::DerivedColumn,
            name,
            "",
            column_name,
            format!("{set} rows set"),
        );
    }
    if name == "skills" {
        put_delay_first(table);
    }
    remove_later_columns(name, table, rules, report)
}

/// The host compiles a skill's calcs in column order, `delay` before `perdelay` as a stock
/// table has it.
fn put_delay_first(table: &mut TextTable) {
    let (Some(delay), Some(perdelay)) = (table.column("delay"), table.column("perdelay")) else {
        return;
    };
    if delay < perdelay {
        return;
    }
    let values: Vec<Vec<u8>> = (0..table.len())
        .map(|row| table.cell(row, delay).to_vec())
        .collect();
    let header = String::from_utf8_lossy(&table.rows[0][delay]).into_owned();
    table.remove_column(delay);
    table.insert_column(perdelay, &header, values);
}

/// Remove the columns only the later build has, noting how many rows held a value in each.
fn remove_later_columns(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    report: &mut Report,
) -> Result<(), Refusal> {
    let mut missing = Vec::new();
    for (_, columns) in rules
        .layout
        .later_columns
        .iter()
        .filter(|(table, _)| *table == name)
    {
        for column_name in *columns {
            let Some(column) = table.column(column_name) else {
                missing.push(format!("{name}: no column {column_name:?}"));
                continue;
            };
            let held = (0..table.len())
                .filter(|&row| !table.cell(row, column).is_empty())
                .count();
            table.remove_column(column);
            let detail = match held {
                0 => String::new(),
                held => format!("{held} rows held a value"),
            };
            report.note(Finding::LaterColumn, name, "", *column_name, detail);
        }
    }
    match missing.is_empty() {
        true => Ok(()),
        false => Err(Refusal::MissingKeys(missing)),
    }
}

/// The columns that name a row of a table, for row keys and the report.
pub fn key_columns(name: &str) -> &'static [&'static str] {
    match name {
        "superuniques" => &["Superunique"],
        "treasureclassex" => &["Treasure Class"],
        "monstats2" | "monprop" => &["Id"],
        "gems" => &["code"],
        "cubemain" => &["description"],
        "lvlprest" => &["Name"],
        "skilldesc" => &["skilldesc"],
        "skills" => &["skill"],
        "states" => &["state"],
        "overlay" => &["overlay"],
        "missiles" => &["Missile"],
        "uniqueitems" | "setitems" | "sets" => &["index"],
        "automagic" | "magicprefix" | "magicsuffix" | "plrtype" | "levels" | "objects" => &["Name"],
        "monstats" => &["Id"],
        "monai" => &["AI"],
        "playerclass" => &["Code"],
        "charstats" | "inventory" => &["class"],
        "pettype" => &["pet type"],
        "itemtypes" => &["Code"],
        "armor" | "weapons" | "misc" | "properties" => &["code"],
        "monumod" => &["uniquemod"],
        "hireling" => &["Version", "Id", "Difficulty", "Level"],
        "runes" => &["Name"],
        "itemstatcost" => &["Stat"],
        "sounds" => &["Sound"],
        _ => &[],
    }
}

/// The row names of fitted table `name` (its [`key_columns`], lower case), for [`Facts::names`].
pub fn row_names(name: &str, table: &TextTable) -> HashSet<Vec<u8>> {
    let Some(columns) = table
        .columns(key_columns(name))
        .filter(|columns| !columns.is_empty())
    else {
        return HashSet::new();
    };
    (0..table.len())
        .map(|row| table.key(row, &columns))
        .collect()
}

/// The item types of the later build's added content, with every type equivalent to one of
/// them, from the later item type table as shipped.
pub fn later_item_types(itemtypes: &TextTable, rules: &Rules) -> HashSet<Vec<u8>> {
    let mut itemtypes = itemtypes.clone();
    for group in rules.cells {
        give_cells(
            "itemtypes",
            &mut itemtypes,
            group.cells,
            group.finding,
            &mut Report::default(),
        );
    }
    let mut later: HashSet<Vec<u8>> = rules
        .later
        .item_types
        .iter()
        .map(|code| code.as_bytes().to_vec())
        .collect();
    let (Some(code), equivalents) = (
        itemtypes.column("Code"),
        ["Equiv1", "Equiv2"].map(|name| itemtypes.column(name)),
    ) else {
        return later;
    };
    loop {
        let before = later.len();
        for row in 0..itemtypes.len() {
            let parent = |column: Option<usize>| {
                column.is_some_and(|column| {
                    later.contains(&itemtypes.cell(row, column).to_ascii_lowercase())
                })
            };
            if equivalents.iter().any(|&column| parent(column)) {
                later.insert(itemtypes.cell(row, code).to_ascii_lowercase());
            }
        }
        if later.len() == before {
            return later;
        }
    }
}

fn data_key(key: &str) -> Vec<u8> {
    key.to_ascii_lowercase().into_bytes()
}

/// Give table `name` the classic values of the groups of `rules` that `balance` switches on.
/// Returns the listed rows, columns and keys the table lacks, one line each.
fn give_balance(
    name: &str,
    table: &mut TextTable,
    rules: &BalanceRules,
    balance: Balance,
    report: &mut Report,
) -> Vec<String> {
    let groups = [
        (balance.gameplay, rules.gameplay),
        (balance.display, rules.display),
        (balance.assets, rules.assets),
        (balance.missing_strings, rules.missing_strings),
    ];
    let mut missing = Vec::new();
    for (_, tables) in groups.iter().filter(|(on, _)| *on) {
        for rule in tables.iter().filter(|rule| rule.table == name) {
            give_balance_table(name, table, rule, report, &mut missing);
        }
    }
    missing
}

/// A rule's row key as [`TextTable::key`] gives it: the parts joined by `|` in the rule, each
/// without surrounding blanks, joined by tabs in lower case.
fn data_key_of(row_key: &str) -> Vec<u8> {
    row_key
        .split('|')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\t")
        .to_ascii_lowercase()
        .into_bytes()
}

fn give_balance_table(
    name: &str,
    table: &mut TextTable,
    rule: &BalanceTable,
    report: &mut Report,
    missing: &mut Vec<String>,
) {
    for column_name in rule.restored {
        if table.column(column_name).is_none() {
            table.add_column(column_name, vec![Vec::new(); table.len()]);
            report.note(Finding::AddedColumn, name, "", *column_name, "");
        }
    }
    let Some(key) = table.columns(rule.key) else {
        missing.push(format!("{name}: no key column among {:?}", rule.key));
        return;
    };
    if !rule.order.is_empty() {
        put_in_order(name, table, &key, rule.order, report, missing);
    }
    // Rows are named by the later build's keys, so they are found before any cell changes.
    let keys: Vec<Vec<u8>> = (0..table.len()).map(|row| table.key(row, &key)).collect();
    let mut rows = Vec::with_capacity(rule.rows.len());
    for (row_key, nth, cells) in rule.rows {
        let wanted = data_key_of(row_key);
        match keys
            .iter()
            .enumerate()
            .filter(|(_, key)| **key == wanted)
            .nth(usize::from(*nth).saturating_sub(1))
        {
            Some((row, _)) => rows.push((row, *row_key, *cells)),
            None => missing.push(format!(
                "{name}: no row {row_key:?} (number {nth} of that name)"
            )),
        }
    }
    for (column_name, change) in rule.columns {
        change_column(name, table, column_name, change, report, missing);
    }
    for (row, row_key, cells) in rows {
        let mut changed = Vec::new();
        for (column_name, value) in cells {
            let Some(column) = table.column(column_name) else {
                missing.push(format!("{name} row {row_key:?}: no column {column_name:?}"));
                continue;
            };
            let later = table.cell(row, column);
            if later != value.as_bytes() {
                changed.push(format!(
                    "{column_name} {} -> {}",
                    show(later),
                    show(value.as_bytes())
                ));
                table.set(row, column, value.as_bytes());
            }
        }
        if !changed.is_empty() {
            let label = row_label(table, row, Some(&key));
            report.note(Finding::ClassicBalance, name, label, "", changed.join(", "));
        }
    }
    for (at, cells) in rule.inserted {
        if *at > table.len() {
            missing.push(format!("{name}: no row {at} to insert a row at"));
            continue;
        }
        for (column_name, _) in *cells {
            if table.column(column_name).is_none() {
                missing.push(format!("{name}: no column {column_name:?} for row {at}"));
            }
        }
        let row = table.row_in_layout(cells);
        table.insert_row(*at, row);
        let label = row_label(table, *at, Some(&key));
        report.note(Finding::ClassicRowSupplied, name, label, "", "");
    }
}

/// Apply `change` to every row of column `column_name`.
fn change_column(
    name: &str,
    table: &mut TextTable,
    column_name: &str,
    change: &Change,
    report: &mut Report,
    missing: &mut Vec<String>,
) {
    let Some(column) = table.column(column_name) else {
        missing.push(format!("{name}: no column {column_name:?}"));
        return;
    };
    let source = match change {
        Change::Copy(from) => match table.column(from) {
            Some(from) => Some(from),
            None => {
                missing.push(format!("{name}: no column {from:?}"));
                return;
            }
        },
        Change::Map(_) | Change::Set(_) => None,
    };
    let mut changed = 0;
    for row in 0..table.len() {
        let later = table.cell(row, column);
        let classic = match change {
            Change::Map(pairs) => match pairs.iter().find(|(from, _)| later == from.as_bytes()) {
                Some((_, to)) => to.as_bytes().to_vec(),
                None => continue,
            },
            Change::Set(value) => value.as_bytes().to_vec(),
            Change::Copy(_) => table.cell(row, source.expect("found above")).to_vec(),
        };
        if later != classic {
            table.set(row, column, &classic);
            changed += 1;
        }
    }
    if changed > 0 {
        report.note(
            Finding::ClassicBalance,
            name,
            "",
            column_name,
            format!("{changed} rows"),
        );
    }
}

/// Put the rows named by `order` first, in that order; every other row follows in its own
/// order.
fn put_in_order(
    name: &str,
    table: &mut TextTable,
    key: &[usize],
    order: &[&str],
    report: &mut Report,
    missing: &mut Vec<String>,
) {
    let keys: Vec<Vec<u8>> = (0..table.len()).map(|row| table.key(row, key)).collect();
    let mut rows = Vec::with_capacity(table.len());
    let mut placed = vec![false; table.len()];
    for row_key in order {
        let wanted = data_key_of(row_key);
        match (0..keys.len()).find(|&row| !placed[row] && keys[row] == wanted) {
            Some(row) => {
                placed[row] = true;
                rows.push(row);
            }
            None => missing.push(format!("{name}: no row {row_key:?} to order")),
        }
    }
    rows.extend((0..table.len()).filter(|&row| !placed[row]));
    let moved = rows
        .iter()
        .enumerate()
        .filter(|(position, row)| position != *row)
        .count();
    if moved > 0 {
        table.reorder(&rows);
        report.note(
            Finding::ClassicPosition,
            name,
            "",
            "",
            format!("{moved} rows in the classic order"),
        );
    }
}

/// Give the rows `cells` names the cells listed for them. Returns the listed rows and columns
/// the table lacks, one line each.
fn give_cells(
    name: &str,
    table: &mut TextTable,
    cells: KeyedCells,
    finding: Finding,
    report: &mut Report,
) -> Vec<String> {
    let mut missing = Vec::new();
    for (_, key_column, key, row_cells) in cells.iter().filter(|(table, _, _, _)| *table == name) {
        let Some(key_index) = table.column(key_column) else {
            missing.push(format!(
                "{name}: no key column {key_column:?} for row {key:?}"
            ));
            continue;
        };
        let rows: Vec<usize> = (0..table.len())
            .filter(|&row| table.key(row, &[key_index]) == data_key(key))
            .collect();
        if rows.is_empty() {
            missing.push(format!("{name}: no row {key_column} {key:?}"));
            continue;
        }
        for (column_name, _) in *row_cells {
            if table.column(column_name).is_none() {
                missing.push(format!("{name} row {key:?}: no column {column_name:?}"));
            }
        }
        for row in rows {
            let label = row_label(table, row, Some(&[key_index]));
            let mut changed = Vec::new();
            for (column_name, value) in *row_cells {
                let Some(column) = table.column(column_name) else {
                    continue;
                };
                let later = table.cell(row, column);
                if later == value.as_bytes() {
                    continue;
                }
                if finding == Finding::ClassicField {
                    if !same_number(later, value.as_bytes()) {
                        let detail =
                            format!("{} kept, not {}", show(value.as_bytes()), show(later));
                        report.note(finding, name, label.clone(), *column_name, detail);
                    }
                } else {
                    changed.push(format!(
                        "{column_name} {} -> {}",
                        show(later),
                        show(value.as_bytes())
                    ));
                }
                table.set(row, column, value.as_bytes());
            }
            if !changed.is_empty() {
                report.note(finding, name, label, "", changed.join(", "));
            }
        }
    }
    missing
}

fn drop_later_content(
    name: &str,
    table: &mut TextTable,
    later: &LaterContent,
    facts: &Facts,
    report: &mut Report,
) {
    let key = table.columns(key_columns(name));
    let ranges: Vec<(usize, usize)> = later
        .rows
        .iter()
        .filter(|(table, _, _)| *table == name)
        .map(|&(_, first, last)| (first, last))
        .collect();
    // The class column and whether it holds the class code (else a name beginning with the
    // class name).
    let class_column: Option<(usize, bool)> = match name {
        "skills" => table.column("charclass").map(|column| (column, true)),
        "playerclass" => table.column("Code").map(|column| (column, true)),
        "charstats" | "inventory" => table.column("class").map(|column| (column, false)),
        "plrtype" => table.column("Name").map(|column| (column, false)),
        _ => None,
    };
    let type_columns: Vec<usize> = match name {
        "armor" | "weapons" | "misc" => ["type", "type2"]
            .iter()
            .filter_map(|column| table.column(column))
            .collect(),
        "itemtypes" => table.column("Code").into_iter().collect(),
        _ => Vec::new(),
    };
    let code_column = matches!(name, "armor" | "weapons" | "misc")
        .then(|| table.column("code"))
        .flatten();
    let pet_column = (name == "pettype")
        .then(|| table.column("pet type"))
        .flatten();
    let (class_code, class_name) = later.class;
    let mut dropped = HashSet::new();
    for row in 0..table.len() {
        let reason = if ranges
            .iter()
            .any(|&(first, last)| (first..=last).contains(&row))
        {
            Some("in a row range of that content".to_owned())
        } else if let Some((column, _)) = class_column.filter(|&(column, is_code)| {
            let cell = table.cell(row, column);
            if is_code {
                cell.eq_ignore_ascii_case(class_code.as_bytes())
            } else {
                cell.len() >= class_name.len()
                    && cell[..class_name.len()].eq_ignore_ascii_case(class_name.as_bytes())
            }
        }) {
            Some(format!("class {}", table.text(row, column)))
        } else if let Some(&column) = type_columns.iter().find(|&&column| {
            facts
                .later_item_types
                .is_some_and(|types| types.contains(&table.cell(row, column).to_ascii_lowercase()))
        }) {
            Some(format!("item type {}", table.text(row, column)))
        } else if let Some(column) = code_column.filter(|&column| {
            later.item_codes.iter().any(|code| {
                table
                    .cell(row, column)
                    .eq_ignore_ascii_case(code.as_bytes())
            })
        }) {
            Some(format!("item code {}", table.text(row, column)))
        } else {
            pet_column
                .filter(|&column| {
                    later
                        .pet_types
                        .iter()
                        .any(|pet| table.cell(row, column).eq_ignore_ascii_case(pet.as_bytes()))
                })
                .map(|column| format!("pet type {}", table.text(row, column)))
        };
        if let Some(reason) = reason {
            dropped.insert(row);
            report.note(
                Finding::LaterContentRow,
                name,
                row_label(table, row, key.as_deref()),
                "",
                reason,
            );
        }
    }
    table.retain(|row| !dropped.contains(&row));
}

/// The stat and calculation columns of a skill row.
fn skill_stat_columns() -> Vec<(String, String)> {
    let passive = (1..=14).map(|n| (format!("passivestat{n}"), format!("passivecalc{n}")));
    let aura = (1..=6).map(|n| (format!("aurastat{n}"), format!("aurastatcalc{n}")));
    passive.chain(aura).collect()
}

/// Clear a skill's stat cell, and its calculation, where it names a stat 1.14d lacks.
fn drop_unknown_skill_stats(
    name: &str,
    table: &mut TextTable,
    stats: &StatFacts,
    report: &mut Report,
) {
    if name != "skills" {
        return;
    }
    let key = table.columns(key_columns(name));
    let columns: Vec<(String, usize, Option<usize>)> = skill_stat_columns()
        .into_iter()
        .filter_map(|(stat, calc)| {
            let calc_column = table.column(&calc);
            table
                .column(&stat)
                .map(|column| (stat, column, calc_column))
        })
        .collect();
    for row in 0..table.len() {
        for (stat_name, stat, calc) in &columns {
            let cell = table.cell(row, *stat).to_ascii_lowercase();
            if cell.is_empty() || stats.is_classic(&cell) {
                continue;
            }
            let label = row_label(table, row, key.as_deref());
            report.note(
                Finding::DroppedSkillStat,
                name,
                label,
                stat_name.as_str(),
                show(&cell),
            );
            table.set(row, *stat, b"");
            if let Some(calc) = calc {
                table.set(row, *calc, b"");
            }
        }
    }
}

/// Give the cells [`Rules::renumbered`] lists the host's number.
fn renumber(name: &str, table: &mut TextTable, rules: &Rules, report: &mut Report) {
    for rule in rules.renumbered.iter().filter(|rule| rule.table == name) {
        let Some(column) = table.column(rule.column) else {
            continue;
        };
        let rows: Vec<usize> = (0..table.len())
            .filter(|&row| table.cell(row, column) == rule.later.as_bytes())
            .collect();
        for &row in &rows {
            table.set(row, column, rule.host.as_bytes());
        }
        if !rows.is_empty() {
            let detail = format!("{} rows {} -> {}", rows.len(), rule.later, rule.host);
            report.note(Finding::RenumberedCell, name, "", rule.column, detail);
        }
    }
}

/// `position (key)` of a data row, for the report.
pub(crate) fn row_label(table: &TextTable, row: usize, key: Option<&[usize]>) -> String {
    match key {
        Some(columns) if !columns.is_empty() => {
            let key = columns
                .iter()
                .map(|&column| table.text(row, column))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{row} ({key})")
        }
        _ => row.to_string(),
    }
}

/// Keep the rows of [`crate::rules::LegacyRules::rows`] (the stat table keeps its own, in
/// [`fit_stats`]). Returns the listed rows the table lacks, one line each.
fn drop_new_content(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    report: &mut Report,
) -> Vec<String> {
    let mut missing = Vec::new();
    if name == "itemstatcost" {
        return missing;
    }
    let Some((_, rows)) = rules.legacy.rows.iter().find(|(table, _)| *table == name) else {
        return missing;
    };
    let key = table.columns(key_columns(name));
    let keep: Vec<bool> = match rows {
        LegacyRows::Count(count) => (0..table.len()).map(|row| row < *count).collect(),
        LegacyRows::Unmarked(rows) => {
            let season = table.column("firstLadderSeason");
            let mut keep: Vec<bool> = (0..table.len())
                .map(|row| season.is_none_or(|season| table.cell(row, season).is_empty()))
                .collect();
            let keys: Vec<Vec<u8>> = (0..table.len())
                .map(|row| {
                    key.as_ref()
                        .map(|key| table.key(row, key))
                        .unwrap_or_default()
                })
                .collect();
            let named = |row_key: &str| -> Vec<usize> {
                let wanted = data_key_of(row_key);
                (0..keys.len()).filter(|&row| keys[row] == wanted).collect()
            };
            for row_key in rows.kept {
                let found = named(row_key);
                if found.is_empty() {
                    missing.push(format!("{name}: no row {row_key:?} a stock client has"));
                }
                for row in found {
                    keep[row] = true;
                }
            }
            for row_key in rows.dropped {
                let found = named(row_key);
                if found.is_empty() {
                    missing.push(format!("{name}: no row {row_key:?} to drop"));
                }
                for row in found {
                    keep[row] = false;
                }
            }
            for word in rows.dropped_words {
                let word = word.to_ascii_lowercase();
                let found: Vec<usize> = (0..keys.len())
                    .filter(|&row| {
                        keys[row]
                            .windows(word.len())
                            .any(|part| part == word.as_bytes())
                    })
                    .collect();
                if found.is_empty() {
                    missing.push(format!("{name}: no row holds {word:?} to drop"));
                }
                for row in found {
                    keep[row] = false;
                }
            }
            keep
        }
    };
    for row in (0..table.len()).filter(|&row| !keep[row]) {
        report.note(
            Finding::NewContentRow,
            name,
            row_label(table, row, key.as_deref()),
            "",
            "",
        );
    }
    table.retain(|row| keep[row]);
    missing
}

/// The stat table keeps its id set: an unused id's field cells are those of the unused row,
/// and with `legacy_content` the row becomes that unused row and the rows past the stat count
/// are dropped.
fn fit_stats(
    name: &str,
    table: &mut TextTable,
    rules: &StatRules,
    legacy_content: bool,
    report: &mut Report,
) {
    if name != "itemstatcost" {
        return;
    }
    let stat = table.column("Stat");
    let id_column = table.column("*ID").or_else(|| table.column("ID"));
    for row in 0..table.len().min(rules.count) {
        let Some(unused) = rules.unused(row) else {
            continue;
        };
        let unused_name = format!("unused{}", row - unused.name_offset);
        let label = row_label(table, row, stat.map(|stat| vec![stat]).as_deref());
        let holds_stat = !stat.is_some_and(|stat| {
            table
                .cell(row, stat)
                .eq_ignore_ascii_case(unused_name.as_bytes())
        });
        if legacy_content {
            if holds_stat {
                report.note(
                    Finding::NewContentRow,
                    name,
                    label,
                    "",
                    "the stat id is unused",
                );
                let id = row.to_string();
                let id_header = id_column.map(|column| {
                    String::from_utf8_lossy(&table.rows[0][column])
                        .trim()
                        .to_owned()
                });
                let mut cells: Vec<(&str, &str)> = vec![("Stat", unused_name.as_str())];
                if let Some(id_header) = &id_header {
                    cells.push((id_header.as_str(), id.as_str()));
                }
                cells.extend(unused.cells.iter().copied());
                table.rows[row + 1] = table.row_in_layout(&cells);
            }
            continue;
        }
        if holds_stat {
            report.note(Finding::StatWithoutClassicRow, name, label.clone(), "", "");
        }
        for column_name in rules.field_columns {
            let Some(column) = table.column(column_name) else {
                continue;
            };
            let value = unused
                .cells
                .iter()
                .find(|(cell, _)| cell.eq_ignore_ascii_case(column_name))
                .map_or("", |(_, value)| value);
            let later = table.cell(row, column);
            if !same_number(later, value.as_bytes()) {
                let detail = format!("{} kept, not {}", show(value.as_bytes()), show(later));
                report.note(
                    Finding::ClassicField,
                    name,
                    label.clone(),
                    *column_name,
                    detail,
                );
            }
            table.set(row, column, value.as_bytes());
        }
    }
    for row in rules.count..table.len() {
        let finding = if legacy_content {
            Finding::NewContentRow
        } else {
            Finding::StatWithoutClassicRow
        };
        report.note(
            finding,
            name,
            row_label(table, row, stat.map(|stat| vec![stat]).as_deref()),
            "",
            "",
        );
    }
    if legacy_content {
        table.retain(|row| row < rules.count);
    }
}

/// Two cells are the same number when they are equal, an empty cell counting as 0.
fn same_number(left: &[u8], right: &[u8]) -> bool {
    let normal = |cell: &[u8]| {
        if cell.is_empty() {
            b"0".to_vec()
        } else {
            cell.to_vec()
        }
    };
    normal(left) == normal(right)
}

pub(crate) fn show(cell: &[u8]) -> String {
    if cell.is_empty() {
        "empty".to_owned()
    } else {
        String::from_utf8_lossy(cell).into_owned()
    }
}

fn normal_id(cell: &[u8]) -> Vec<u8> {
    if cell.is_empty() {
        b"0".to_vec()
    } else {
        cell.to_ascii_lowercase()
    }
}

/// Whether `cell` is an id `ids` lists.
fn known_id(ids: &Ids, facts: &Facts, cell: &[u8]) -> bool {
    let cell = normal_id(cell);
    match ids {
        Ids::Numbers(ranges, others) => {
            let number = std::str::from_utf8(&cell)
                .ok()
                .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()));
            match number.and_then(|text| text.parse::<u32>().ok()) {
                Some(number) => ranges.iter().any(|range| range.contains(&number)),
                None => others
                    .iter()
                    .any(|other| other.as_bytes().eq_ignore_ascii_case(&cell)),
            }
        }
        Ids::Rows(table) => {
            cell == b"0"
                || facts
                    .names
                    .get(table)
                    .is_some_and(|names| names.contains(&cell))
        }
    }
}

/// A row with a function id the host lacks takes the cells of its redirect. Without one, or
/// if an id is still unknown, the row is dropped, or the id cleared where the table is
/// numbered by position.
fn keep_classic_functions(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    facts: &Facts,
    report: &mut Report,
) {
    let functions = &rules.functions;
    let Some((_, key, columns)) = functions
        .columns
        .iter()
        .find(|(table, _, _)| *table == name)
    else {
        return;
    };
    let mut known = Vec::new();
    for column_name in *columns {
        let Some(column) = table.column(column_name) else {
            continue;
        };
        let Some((_, _, ids)) = functions.ids.iter().find(|(table, function_column, _)| {
            *table == name && function_column.eq_ignore_ascii_case(column_name)
        }) else {
            let used = (0..table.len())
                .filter(|&row| !same_number(table.cell(row, column), b""))
                .count();
            if used > 0 {
                report.note(
                    Finding::UnreadColumn,
                    name,
                    "",
                    *column_name,
                    format!("{used} rows set"),
                );
            }
            continue;
        };
        known.push((*column_name, column, ids));
    }
    let key_columns = match key {
        RowKey::Columns(names) => table.columns(names),
        RowKey::Position(column) => table.columns(&[column]),
    };
    let unknown_ids = |table: &TextTable, row: usize| -> Vec<String> {
        known
            .iter()
            .filter(|(_, column, ids)| !known_id(ids, facts, table.cell(row, *column)))
            .map(|(column_name, column, _)| {
                format!("{column_name} {}", show(table.cell(row, *column)))
            })
            .collect()
    };
    let mut rejected = HashSet::new();
    for row in 0..table.len() {
        if unknown_ids(table, row).is_empty() {
            continue;
        }
        let label = row_label(table, row, key_columns.as_deref());
        let row_key = key_columns.as_ref().map(|columns| table.key(row, columns));
        let redirect = functions.redirects.iter().find(|redirect| {
            redirect.table == name
                && redirect.keys.iter().any(|key| {
                    row_key
                        .as_ref()
                        .is_some_and(|row_key| data_key(key) == *row_key)
                })
        });
        if let Some(redirect) = redirect {
            let mut replaced = Vec::new();
            for (column_name, value) in redirect.cells {
                if let Some(column) = table.column(column_name) {
                    if !same_number(table.cell(row, column), value.as_bytes()) {
                        replaced.push(format!(
                            "{column_name} {} -> {}",
                            show(table.cell(row, column)),
                            show(value.as_bytes())
                        ));
                    }
                    table.set(row, column, value.as_bytes());
                }
            }
            report.note(
                Finding::ClassicFunction,
                name,
                label.clone(),
                "",
                replaced.join(", "),
            );
        }
        let unknown = unknown_ids(table, row);
        if unknown.is_empty() {
            continue;
        }
        if matches!(key, RowKey::Position(_)) {
            for (_, column, ids) in &known {
                if !known_id(ids, facts, table.cell(row, *column)) {
                    table.set(row, *column, b"");
                }
            }
            report.note(
                Finding::ClearedFunction,
                name,
                label,
                "",
                unknown.join(", "),
            );
        } else {
            report.note(Finding::RejectedRow, name, label, "", unknown.join(", "));
            rejected.insert(row);
        }
    }
    table.retain(|row| !rejected.contains(&row));
}

/// Put the rows of a table indexed by position where [`Rules::positions`] says. Rows past the
/// table's count are reported as appended, or dropped with `legacy_content`.
fn keep_positions(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    legacy_content: bool,
    report: &mut Report,
) -> Result<(), Refusal> {
    let positions: Vec<&Position> = rules
        .positions
        .iter()
        .filter(|position| position.table() == name)
        .collect();
    if positions.is_empty() {
        return Ok(());
    }
    let key = table.columns(key_columns(name));
    let labels: Vec<String> = (0..table.len())
        .map(|row| row_label(table, row, key.as_deref()))
        .collect();
    // The row each position holds: a row of the later table, or an inserted row.
    let mut origin: Vec<Option<usize>> = (0..table.len()).map(Some).collect();
    let mut missing = Vec::new();
    let mut count = None;
    for position in positions {
        match position {
            Position::Last { column, ids, .. } => {
                let Some(column) = table.column(column) else {
                    missing.push(format!("{name}: no column {column:?}"));
                    continue;
                };
                let later = |row: &Option<usize>| {
                    row.is_some_and(|row| {
                        std::str::from_utf8(table.cell(row, column))
                            .ok()
                            .and_then(|cell| cell.parse::<u32>().ok())
                            .is_some_and(|id| ids.contains(&id))
                    })
                };
                let (moved, kept): (Vec<_>, Vec<_>) = origin.iter().copied().partition(later);
                origin = kept.into_iter().chain(moved).collect();
            }
            Position::Insert {
                key_column,
                before,
                copy_of,
                cells,
                ..
            } => {
                let Some(key_index) = table.column(key_column) else {
                    missing.push(format!("{name}: no key column {key_column:?}"));
                    continue;
                };
                let find = |origin: &[Option<usize>], key: &str| {
                    origin.iter().position(|row| {
                        row.is_some_and(|row| table.key(row, &[key_index]) == data_key(key))
                    })
                };
                let (Some(at), Some(source)) = (find(&origin, before), find(&origin, copy_of))
                else {
                    for key in [before, copy_of] {
                        if find(&origin, key).is_none() {
                            missing.push(format!("{name}: no row {key_column} {key:?}"));
                        }
                    }
                    continue;
                };
                let mut row = table.row_cells(origin[source].expect("a later row"));
                for (column_name, value) in *cells {
                    let Some(column) = table.column(column_name) else {
                        missing.push(format!("{name}: no column {column_name:?}"));
                        continue;
                    };
                    if row.len() <= column {
                        row.resize(column + 1, Vec::new());
                    }
                    row[column] = value.as_bytes().to_vec();
                }
                let label = cells
                    .iter()
                    .find(|(column, _)| column.eq_ignore_ascii_case(key_column))
                    .map_or("", |(_, value)| value);
                report.note(
                    Finding::ClassicRowSupplied,
                    name,
                    format!("{at} ({label})"),
                    "",
                    format!("from {copy_of}"),
                );
                table.rows.push(row);
                table.endings.push(
                    table
                        .endings
                        .get(1)
                        .copied()
                        .filter(|ending| !ending.is_empty())
                        .unwrap_or(b"\r\n"),
                );
                origin.insert(at, Some(table.len() - 1));
            }
            Position::Rows { count: rows, .. } => count = Some(*rows),
        }
    }
    if !missing.is_empty() {
        return Err(Refusal::MissingKeys(missing));
    }
    let count = count.unwrap_or(origin.len());
    if origin.len() < count {
        return Err(Refusal::Layout(vec![format!(
            "{name}: {} rows, the host indexes {count}",
            origin.len()
        )]));
    }
    for (position, row) in origin.iter().enumerate() {
        let Some(row) = *row else {
            continue;
        };
        let Some(label) = labels.get(row) else {
            continue;
        };
        if position >= count {
            let finding = if legacy_content {
                Finding::NewContentRow
            } else {
                Finding::AppendedRow
            };
            report.note(finding, name, label.clone(), "", "");
        } else if position != row {
            report.note(
                Finding::ClassicPosition,
                name,
                format!("{position}"),
                "",
                format!("from row {label}"),
            );
        }
    }
    let kept = if legacy_content { count } else { origin.len() };
    let order: Vec<usize> = origin[..kept]
        .iter()
        .map(|row| row.expect("every position holds a row"))
        .collect();
    table.reorder(&order);
    Ok(())
}

/// Add the columns [`Rules::added_columns`] lists that the table lacks. Returns the listed
/// rows the table lacks, one line each.
fn add_columns(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    report: &mut Report,
) -> Vec<String> {
    let mut missing = Vec::new();
    for rule in rules.added_columns.iter().filter(|rule| rule.table == name) {
        if table.column(rule.column).is_some() {
            continue;
        }
        let Some(key_index) = table.column(rule.key_column) else {
            missing.push(format!(
                "{name}: no key column {:?} for column {:?}",
                rule.key_column, rule.column
            ));
            continue;
        };
        let before = missing.len();
        let keys: Vec<Vec<u8>> = (0..table.len())
            .map(|row| table.key(row, &[key_index]))
            .collect();
        let mut cells = vec![Vec::new(); table.len()];
        for (key, value) in rule.values {
            let rows: Vec<usize> = (0..keys.len())
                .filter(|&row| keys[row] == data_key(key))
                .collect();
            if rows.is_empty() {
                missing.push(format!(
                    "{name}: no row {} {key:?} for column {:?}",
                    rule.key_column, rule.column
                ));
            }
            for row in rows {
                cells[row] = value.as_bytes().to_vec();
            }
        }
        table.add_column(rule.column, cells);
        if missing.len() == before {
            report.note(
                Finding::AddedColumn,
                name,
                "",
                rule.column,
                format!("{} rows set", rule.values.len()),
            );
        }
    }
    missing
}
