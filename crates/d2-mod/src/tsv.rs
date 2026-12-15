//! Tab-separated table representation for Diablo II Excel `.txt` tables.
//!
//! Preserves column order, row order, and line endings so multiple mods can inspect and mutate
//! individual rows or cells cooperatively without clobbering unrelated columns.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ModError, ModResult};

fn default_line_ending() -> String {
    "\r\n".to_owned()
}

fn default_true() -> bool {
    true
}

/// Parsed tab-separated `.txt` table (`weapons.txt`, `armor.txt`, `misc.txt`, `skills.txt`, etc.).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsvTable {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    #[serde(default = "default_line_ending")]
    pub line_ending: String,
    #[serde(default = "default_true")]
    pub trailing_newline: bool,
}

impl TsvTable {
    /// Parses a UTF-8 TSV string into a [`TsvTable`].
    pub fn parse_str(input: &str) -> Self {
        let text = input.strip_prefix('\u{feff}').unwrap_or(input);
        if text.is_empty() {
            return Self {
                headers: Vec::new(),
                rows: Vec::new(),
                line_ending: "\n".to_owned(),
                trailing_newline: false,
            };
        }

        let trailing_newline = text.ends_with('\n');
        let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" }.to_owned();

        let mut raw_lines = text.split_inclusive('\n').map(|line| {
            let body = line
                .strip_suffix("\r\n")
                .or_else(|| line.strip_suffix('\n'))
                .unwrap_or(line);
            body.split('\t').map(str::to_owned).collect::<Vec<_>>()
        });

        let headers = raw_lines.next().unwrap_or_default();
        let rows = raw_lines.collect();

        Self {
            headers,
            rows,
            line_ending,
            trailing_newline,
        }
    }

    /// Parses UTF-8 bytes into a [`TsvTable`].
    pub fn parse_bytes(bytes: &[u8]) -> ModResult<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|e| ModError::Tsv(format!("invalid UTF-8 in TSV table: {e}")))?;
        Ok(Self::parse_str(text))
    }

    /// Serializes the table back to a TSV string preserving original line endings.
    pub fn to_tsv_string(&self) -> String {
        if self.headers.is_empty() && self.rows.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        out.push_str(&self.headers.join("\t"));
        for row in &self.rows {
            out.push_str(&self.line_ending);
            out.push_str(&row.join("\t"));
        }
        if self.trailing_newline {
            out.push_str(&self.line_ending);
        }
        out
    }

    /// Serializes the table back to UTF-8 TSV bytes.
    pub fn to_tsv_bytes(&self) -> Vec<u8> {
        self.to_tsv_string().into_bytes()
    }

    /// Finds a column index by case-insensitive trimmed header name.
    pub fn column_index(&self, name: &str) -> Option<usize> {
        let target = name.trim();
        self.headers
            .iter()
            .position(|h| h.trim().eq_ignore_ascii_case(target))
    }

    /// Returns the index of `name`, appending a new column header if it does not yet exist.
    pub fn ensure_column(&mut self, name: &str) -> usize {
        if let Some(idx) = self.column_index(name) {
            return idx;
        }
        self.headers.push(name.to_owned());
        let new_idx = self.headers.len() - 1;
        for row in &mut self.rows {
            if row.len() < self.headers.len() {
                row.resize(self.headers.len(), String::new());
            }
        }
        new_idx
    }

    /// Finds the first row whose `key_col` matches `key_value` (case-insensitive, trimmed).
    pub fn find_row_index(&self, key_col: &str, key_value: &str) -> Option<usize> {
        self.find_row_index_nth(key_col, key_value, 1)
    }

    /// Finds the `nth` (1-based) row whose `key_col` matches `key_value`.
    pub fn find_row_index_nth(&self, key_col: &str, key_value: &str, nth: usize) -> Option<usize> {
        let col_idx = self.column_index(key_col)?;
        let wanted = key_value.trim();
        let target_occ = nth.saturating_sub(1);
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                row.get(col_idx)
                    .map(|c| c.trim())
                    .unwrap_or("")
                    .eq_ignore_ascii_case(wanted)
            })
            .nth(target_occ)
            .map(|(idx, _)| idx)
    }

    /// Finds the `nth` (1-based) row matching all `(key_cols, key_values)` pairs.
    pub fn find_row_index_by_keys(
        &self,
        key_cols: &[&str],
        key_values: &[&str],
        nth: usize,
    ) -> Option<usize> {
        if key_cols.is_empty() || key_cols.len() != key_values.len() {
            return None;
        }
        let col_indices: Vec<usize> = key_cols
            .iter()
            .map(|k| self.column_index(k))
            .collect::<Option<Vec<_>>>()?;
        let target_occ = nth.saturating_sub(1);
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                col_indices
                    .iter()
                    .zip(key_values.iter())
                    .all(|(&ci, &val)| {
                        row.get(ci)
                            .map(|c| c.trim())
                            .unwrap_or("")
                            .eq_ignore_ascii_case(val.trim())
                    })
            })
            .nth(target_occ)
            .map(|(idx, _)| idx)
    }

    /// Reads the cell value at `(row_idx, col)`.
    pub fn get_cell(&self, row_idx: usize, col: &str) -> Option<&str> {
        let col_idx = self.column_index(col)?;
        self.rows
            .get(row_idx)
            .and_then(|row| row.get(col_idx))
            .map(String::as_str)
    }

    /// Sets the cell value at `(row_idx, col)`, growing the row if needed.
    /// Returns `false` if `row_idx` is out of bounds or `col` does not exist.
    pub fn set_cell(&mut self, row_idx: usize, col: &str, value: impl Into<String>) -> bool {
        let Some(col_idx) = self.column_index(col) else {
            return false;
        };
        let Some(row) = self.rows.get_mut(row_idx) else {
            return false;
        };
        if row.len() <= col_idx {
            row.resize(col_idx + 1, String::new());
        }
        row[col_idx] = value.into();
        true
    }

    /// Appends a new row populated from `cells` keyed by column header name.
    /// Unknown columns in `cells` are ignored unless added via [`Self::ensure_column`].
    pub fn insert_row(&mut self, cells: &BTreeMap<String, String>) -> usize {
        let mut row = vec![String::new(); self.headers.len()];
        for (col, val) in cells {
            if let Some(ci) = self.column_index(col) {
                row[ci] = val.clone();
            }
        }
        self.rows.push(row);
        self.rows.len() - 1
    }

    /// Removes the row at `row_idx` if present.
    pub fn remove_row(&mut self, row_idx: usize) -> Option<Vec<String>> {
        if row_idx < self.rows.len() {
            Some(self.rows.remove(row_idx))
        } else {
            None
        }
    }

    /// Extracts a normalized lowercase table name from a virtual path
    /// (e.g. `"data/global/excel/weapons.txt"` -> `"weapons"`).
    pub fn table_name_from_path(path: &str) -> String {
        let normalized = path.replace('\\', "/");
        let file = normalized.rsplit('/').next().unwrap_or(&normalized);
        let stem = file
            .strip_suffix(".txt")
            .or_else(|| file.strip_suffix(".TXT"))
            .or_else(|| file.strip_suffix(".tsv"))
            .or_else(|| file.strip_suffix(".TSV"))
            .unwrap_or(file);
        stem.to_ascii_lowercase()
    }
}
