//! Item properties: a property whose stat a 1.14d host lacks is dropped, and a value outside
//! the stat's saved field refuses the table.

use std::collections::{BTreeMap, HashMap};

use crate::fit::{key_columns, row_label};
use crate::report::{Finding, Report};
use crate::rules::Rules;
use crate::table::TextTable;

/// The fitted stat and property tables, as the property check and the skill stat rule need
/// them: each stat's 1.14d field, and each property's stats.
#[derive(Debug, Default)]
pub struct StatFacts {
    /// Lower-case stat name to its saved field (bits, add), or `None` when 1.14d has no row
    /// for the stat.
    stats: HashMap<Vec<u8>, Option<(u32, i64)>>,
    /// Lower-case property code to its (function, lower-case stat) pairs.
    properties: HashMap<Vec<u8>, Vec<PropertyStat>>,
}

/// A property's (function, lower-case stat) pair.
type PropertyStat = (Vec<u8>, Vec<u8>);

/// Property functions that put the property's value straight into the stat.
const VALUE_FUNCTIONS: &[&[u8]] = &[b"1", b"3"];

impl StatFacts {
    /// `stats` and `properties` are the fitted stat and property tables.
    pub fn new(stats: &TextTable, properties: &TextTable, rules: &Rules) -> Self {
        let mut facts = Self::default();
        if let Some(stat) = stats.column("Stat") {
            let bits = stats.column("Save Bits");
            let add = stats.column("Save Add");
            for row in 0..stats.len() {
                let name = stats.cell(row, stat).to_ascii_lowercase();
                let in_classic = rules.stats.is_stat(row);
                let number = |column: Option<usize>| {
                    column
                        .and_then(|column| {
                            std::str::from_utf8(stats.cell(row, column))
                                .ok()?
                                .parse::<i64>()
                                .ok()
                        })
                        .unwrap_or(0)
                };
                let field =
                    in_classic.then(|| (u32::try_from(number(bits)).unwrap_or(0), number(add)));
                facts.stats.insert(name, field);
            }
        }
        if let Some(code) = properties.column("code") {
            for row in 0..properties.len() {
                let pairs = (1..=7)
                    .filter_map(|n| {
                        let function = properties
                            .named(row, &format!("func{n}"))?
                            .to_ascii_lowercase();
                        let stat = properties
                            .named(row, &format!("stat{n}"))?
                            .to_ascii_lowercase();
                        Some((function, stat))
                    })
                    .filter(|(function, stat)| !function.is_empty() || !stat.is_empty())
                    .collect();
                facts
                    .properties
                    .insert(properties.cell(row, code).to_ascii_lowercase(), pairs);
            }
        }
        facts
    }

    /// Whether `stat` (lower case) is a stat a 1.14d host has.
    pub fn is_classic(&self, stat: &[u8]) -> bool {
        matches!(self.stats.get(stat), Some(Some(_)))
    }
}

/// The property slots of a table: code, parameter, minimum and maximum columns, and any other
/// column that belongs to the slot.
type Slot = (String, String, String, String, Option<String>);

/// Whether a table's rows carry item properties.
pub(crate) fn has_properties(name: &str) -> bool {
    PROPERTY_SLOTS.iter().any(|(table, _)| *table == name)
}

/// Lists the property slots of a table's rows.
type SlotList = fn() -> Vec<Slot>;

/// Tables whose rows carry item properties, with a function listing their slots.
const PROPERTY_SLOTS: &[(&str, SlotList)] = &[
    ("magicprefix", affix_slots),
    ("magicsuffix", affix_slots),
    ("automagic", affix_slots),
    ("uniqueitems", unique_slots),
    ("setitems", set_item_slots),
    ("sets", set_slots),
    ("runes", rune_slots),
    ("gems", gem_slots),
    ("cubemain", cube_slots),
];

fn affix_slots() -> Vec<Slot> {
    (1..=3)
        .map(|n| {
            (
                format!("mod{n}code"),
                format!("mod{n}param"),
                format!("mod{n}min"),
                format!("mod{n}max"),
                None,
            )
        })
        .collect()
}

fn unique_slots() -> Vec<Slot> {
    (1..=12)
        .map(|n| {
            (
                format!("prop{n}"),
                format!("par{n}"),
                format!("min{n}"),
                format!("max{n}"),
                None,
            )
        })
        .collect()
}

fn set_item_slots() -> Vec<Slot> {
    let mut slots: Vec<Slot> = (1..=9)
        .map(|n| {
            (
                format!("prop{n}"),
                format!("par{n}"),
                format!("min{n}"),
                format!("max{n}"),
                None,
            )
        })
        .collect();
    for n in 1..=5 {
        for side in ["a", "b"] {
            slots.push((
                format!("aprop{n}{side}"),
                format!("apar{n}{side}"),
                format!("amin{n}{side}"),
                format!("amax{n}{side}"),
                None,
            ));
        }
    }
    slots
}

fn set_slots() -> Vec<Slot> {
    let mut slots = Vec::new();
    for n in 2..=5 {
        for side in ["a", "b"] {
            slots.push((
                format!("PCode{n}{side}"),
                format!("PParam{n}{side}"),
                format!("PMin{n}{side}"),
                format!("PMax{n}{side}"),
                None,
            ));
        }
    }
    for n in 1..=8 {
        slots.push((
            format!("FCode{n}"),
            format!("FParam{n}"),
            format!("FMin{n}"),
            format!("FMax{n}"),
            None,
        ));
    }
    slots
}

fn rune_slots() -> Vec<Slot> {
    (1..=7)
        .map(|n| {
            (
                format!("T1Code{n}"),
                format!("T1Param{n}"),
                format!("T1Min{n}"),
                format!("T1Max{n}"),
                None,
            )
        })
        .collect()
}

fn gem_slots() -> Vec<Slot> {
    let mut slots = Vec::new();
    for kind in ["weaponMod", "helmMod", "shieldMod"] {
        for n in 1..=3 {
            slots.push((
                format!("{kind}{n}Code"),
                format!("{kind}{n}Param"),
                format!("{kind}{n}Min"),
                format!("{kind}{n}Max"),
                None,
            ));
        }
    }
    slots
}

fn cube_slots() -> Vec<Slot> {
    let mut slots = Vec::new();
    for output in ["", "b ", "c "] {
        for n in 1..=5 {
            slots.push((
                format!("{output}mod {n}"),
                format!("{output}mod {n} param"),
                format!("{output}mod {n} min"),
                format!("{output}mod {n} max"),
                Some(format!("{output}mod {n} chance")),
            ));
        }
    }
    slots
}

pub(crate) fn check_properties(
    name: &str,
    table: &mut TextTable,
    facts: &StatFacts,
    report: &mut Report,
) -> Result<(), Vec<String>> {
    let Some((_, slots)) = PROPERTY_SLOTS.iter().find(|(table, _)| *table == name) else {
        return Ok(());
    };
    let key = table.columns(key_columns(name));
    let mut problems = Vec::new();
    let mut unchecked: BTreeMap<String, usize> = BTreeMap::new();
    for (code, param, min, max, extra) in slots() {
        let Some(code_column) = table.column(&code) else {
            continue;
        };
        let columns: Vec<usize> = [Some(&param), Some(&min), Some(&max), extra.as_ref()]
            .into_iter()
            .flatten()
            .filter_map(|column| table.column(column))
            .collect();
        let (min_column, max_column) = (table.column(&min), table.column(&max));
        for row in 0..table.len() {
            let property = table.cell(row, code_column).to_ascii_lowercase();
            if property.is_empty() {
                continue;
            }
            let Some(pairs) = facts.properties.get(&property) else {
                *unchecked
                    .entry(format!(
                        "unknown property {}",
                        String::from_utf8_lossy(&property)
                    ))
                    .or_insert(0) += 1;
                continue;
            };
            let label = row_label(table, row, key.as_deref());
            if let Some((_, stat)) = pairs
                .iter()
                .find(|(_, stat)| matches!(facts.stats.get(stat), Some(None)))
            {
                report.note(
                    Finding::DroppedProperty,
                    name,
                    label,
                    code.clone(),
                    format!(
                        "{} on stat {}",
                        String::from_utf8_lossy(&property),
                        String::from_utf8_lossy(stat)
                    ),
                );
                for column in std::iter::once(code_column).chain(columns.iter().copied()) {
                    table.set(row, column, b"");
                }
                continue;
            }
            let value = |column: Option<usize>| {
                column.and_then(|column| {
                    std::str::from_utf8(table.cell(row, column))
                        .ok()?
                        .parse::<i64>()
                        .ok()
                })
            };
            for (function, stat) in pairs {
                if stat.is_empty() {
                    continue;
                }
                let Some(Some((bits, add))) = facts.stats.get(stat) else {
                    continue;
                };
                if *bits == 0 {
                    continue;
                }
                if !VALUE_FUNCTIONS.contains(&function.as_slice()) {
                    *unchecked
                        .entry(format!("function {}", String::from_utf8_lossy(function)))
                        .or_insert(0) += 1;
                    continue;
                }
                let (low, high) = (-add, (1_i64 << (*bits).min(62)) - 1 - add);
                for (column_name, value) in [(&min, value(min_column)), (&max, value(max_column))] {
                    if let Some(value) = value.filter(|value| !(low..=high).contains(value)) {
                        problems.push(format!(
                            "{name} row {label}, column {column_name:?}: {value} for stat {} is outside the 1.14d field {low}..={high}",
                            String::from_utf8_lossy(stat)
                        ));
                    }
                }
            }
        }
    }
    for (what, count) in unchecked {
        report.note(
            Finding::UncheckedProperty,
            name,
            "",
            "",
            format!("{what}: {count} values"),
        );
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}
