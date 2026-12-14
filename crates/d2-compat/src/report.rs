//! What fitting changed, and why a table is refused.

use std::collections::BTreeMap;
use std::fmt;

/// What a load changed in a later build's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Finding {
    /// The table is built from the rules: the later build lacks it.
    ClassicTable,
    /// The table is read from the shared folder: the game-mode folder lacks it.
    SharedFolder,
    /// A row of content the host does not have, dropped.
    LaterContentRow,
    /// A cell that sizes or encodes a 1.14d field, given its classic value.
    ClassicField,
    /// A stat with no 1.14d row. It stays in the table; properties that put it on an item
    /// are dropped.
    StatWithoutClassicRow,
    /// Function ids 1.14d lacks, redirected to 1.14d function ids and their parameters.
    ClassicFunction,
    /// A row with a function id 1.14d lacks and no redirect, dropped.
    RejectedRow,
    /// A function id 1.14d lacks in a row with no redirect, cleared; the row stays because the
    /// table is numbered by position.
    ClearedFunction,
    /// A column 1.14d does not have, holding values; the host does not read it.
    UnreadColumn,
    /// A row put back in its classic position.
    ClassicPosition,
    /// A classic row the later table lacks, built from a row it has.
    ClassicRowSupplied,
    /// A row past the classic rows of a table indexed by position.
    AppendedRow,
    /// An item property dropped: one of its stats has no 1.14d row.
    DroppedProperty,
    /// Item property values that are not checked against the 1.14d field.
    UncheckedProperty,
    /// A row the classic table lacks, dropped by the legacy-content option.
    NewContentRow,
    /// A row given the cells a rule lists for it.
    RestoredRow,
    /// A column the host reads that the later table lacks, added.
    AddedColumn,
    /// A column the host reads under another name, renamed.
    RenamedColumn,
    /// A skill's stat cell naming a stat 1.14d lacks, cleared with its calculation.
    DroppedSkillStat,
    /// A column the host reads, derived from the columns the later table folds it into.
    DerivedColumn,
    /// Cells whose value the later table numbers differently, given the host's number.
    RenumberedCell,
    /// An animation record given its classic timing.
    ClassicAnimation,
    /// A string whose id needs more than the 16 bits a 1.14d string id has, left out.
    StringIdWidth,
    /// A string id given to two keys; the first keeps it.
    SharedStringId,
    /// A string key given two ids; key lookups find the lower one.
    DuplicateStringKey,
    /// A row given the classic value of a cell the later build changed.
    ClassicBalance,
    /// A column only the later build has, removed from the host's layout.
    LaterColumn,
    /// The data's build is not one the rules were checked against; the rules were applied
    /// because the caller asked for it.
    UnverifiedBuild,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ClassicTable => "table built from the rules",
            Self::SharedFolder => "table read from the shared folder",
            Self::LaterContentRow => "row of content the host does not have, dropped",
            Self::ClassicField => "field width or encoding cell given its classic value",
            Self::StatWithoutClassicRow => "stat without a 1.14d row",
            Self::ClassicFunction => "row redirected to 1.14d function ids",
            Self::RejectedRow => "row with an unknown function id and no redirect, dropped",
            Self::ClearedFunction => "unknown function id in a row without a redirect, cleared",
            Self::UnreadColumn => "column 1.14d does not have, not read",
            Self::ClassicPosition => "row moved to its classic position",
            Self::ClassicRowSupplied => "classic row built from a row the later table has",
            Self::AppendedRow => "row past the classic rows, kept after them",
            Self::DroppedProperty => "item property on a stat without a 1.14d row, dropped",
            Self::UncheckedProperty => "item property values not checked against the 1.14d field",
            Self::NewContentRow => "row the classic table lacks, dropped for legacy content",
            Self::RestoredRow => "row given the cells a rule lists for it",
            Self::AddedColumn => "column the later table lacks, added",
            Self::RenamedColumn => "column the host reads under another name, renamed",
            Self::DroppedSkillStat => {
                "skill stat without a 1.14d row, cleared with its calculation"
            }
            Self::DerivedColumn => "column derived from the columns the later table folds it into",
            Self::RenumberedCell => "cells numbered differently, given the host's number",
            Self::ClassicAnimation => "animation record given its classic timing",
            Self::StringIdWidth => "string id wider than 16 bits, left out",
            Self::SharedStringId => "string id given to two keys, the first kept",
            Self::DuplicateStringKey => "string key given two ids, the lower one found",
            Self::ClassicBalance => "cell given its classic value",
            Self::LaterColumn => "column only the later build has, removed",
            Self::UnverifiedBuild => "build the rules were not checked against",
        })
    }
}

/// One change a load made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub finding: Finding,
    pub table: String,
    pub row: String,
    pub column: String,
    pub detail: String,
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.finding)?;
        if !self.table.is_empty() {
            write!(f, ": {}", self.table)?;
        }
        if !self.row.is_empty() {
            write!(f, " row {}", self.row)?;
        }
        if !self.column.is_empty() {
            write!(f, " column {:?}", self.column)?;
        }
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

/// The changes the rules made to the tables fitted so far.
#[derive(Clone, Debug, Default)]
pub struct Report {
    notes: Vec<Note>,
}

impl Report {
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn counts(&self) -> BTreeMap<Finding, usize> {
        let mut counts = BTreeMap::new();
        for note in &self.notes {
            *counts.entry(note.finding).or_insert(0) += 1;
        }
        counts
    }

    pub fn note(
        &mut self,
        finding: Finding,
        table: &str,
        row: impl Into<String>,
        column: impl Into<String>,
        detail: impl Into<String>,
    ) {
        self.notes.push(Note {
            finding,
            table: table.to_owned(),
            row: row.into(),
            column: column.into(),
            detail: detail.into(),
        });
    }
}

/// Why a later table is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Values that need fields wider than 1.14d gives them, one line each.
    FieldWidth(Vec<String>),
    /// Rows, columns or records a rule names that the data lacks, one line each.
    MissingKeys(Vec<String>),
    /// Rows or records not in the shape the rules expect: too few rows for a table indexed by
    /// position, or a file that ends inside a record. One line each.
    Layout(Vec<String>),
    /// The data's build is not one the rules were checked against.
    UnverifiedBuild { build: u32, verified: Vec<u32> },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, lines) = match self {
            Self::FieldWidth(lines) => ("values wider than their 1.14d fields", lines),
            Self::MissingKeys(lines) => ("rows or columns the rules name are missing", lines),
            Self::Layout(lines) => ("rows not in the shape the rules expect", lines),
            Self::UnverifiedBuild { build, verified } => {
                let verified: Vec<String> = verified.iter().map(u32::to_string).collect();
                return write!(
                    f,
                    "build {build} is not one the rules were checked against ({})",
                    verified.join(", ")
                );
            }
        };
        write!(f, "{what}: {}", lines.join("; "))
    }
}

impl std::error::Error for Refusal {}
