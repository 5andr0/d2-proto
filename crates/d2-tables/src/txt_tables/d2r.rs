use std::collections::HashSet;
use std::path::Path;

use super::{Table, TxtSaveTables, read_tables};

impl TxtSaveTables {
    /// Reads the native D2R tables from an extraction root or its `data/global/excel` directory.
    /// The `base` subdirectory belongs to a different game mode.
    pub fn load_d2r(dir: &Path) -> Result<Self, String> {
        let excel = dir.join("data/global/excel");
        let [isc, types, weapons, armor, misc] = read_tables(if excel.is_dir() { &excel } else { dir })?;
        Self::from_d2r(&isc, &types, [&weapons, &armor, &misc])
    }

    /// Reads the Classic/Expansion (`data/global/excel/base`) native D2R tables from an
    /// extraction root or its `data/global/excel/base` directory.
    pub fn load_d2r_base(dir: &Path) -> Result<Self, String> {
        let base = dir.join("data/global/excel/base");
        let [isc, types, weapons, armor, misc] = read_tables(if base.is_dir() { &base } else { dir })?;
        Self::from_d2r_base(&isc, &types, [&weapons, &armor, &misc])
    }

    /// Builds native D2R save columns from parsed text (including bytes read directly from CASC).
    /// Supply weapons, armor and misc in that order. Unlike [`Self::from_tables`], this checks
    /// the required columns and references before interpreting blank cells as zero.
    pub fn from_d2r(isc: &Table, types: &Table, items: [&Table; 3]) -> Result<Self, String> {
        validate_stats(isc)?;
        validate_items(types, items, false)?;
        Ok(Self::from_tables(isc, types, items))
    }

    /// Like [`Self::from_d2r`], for the `data/global/excel/base` bank used by Classic (edition 1)
    /// and Expansion (edition 2). Disabled Reign of the Warlock placeholder rows (blank `type`
    /// and `type2`) are allowed in the table and omitted from the active item base map.
    pub fn from_d2r_base(isc: &Table, types: &Table, items: [&Table; 3]) -> Result<Self, String> {
        validate_stats(isc)?;
        let disabled = validate_items(types, items, true)?;
        let mut tables = Self::from_tables(isc, types, items);
        if !disabled.is_empty() {
            tables.retain_bases(|code| !disabled.contains(&code));
        }
        Ok(tables)
    }
}

fn require_column(table: &Table, column: &str) -> Result<(), String> {
    match table.header.iter().filter(|s| s.eq_ignore_ascii_case(column)).count() {
        1 => Ok(()),
        0 => Err(format!("{}: missing column {column}", table.name)),
        _ => Err(format!("{}: duplicate column {column}", table.name)),
    }
}

fn records<'a>(table: &'a Table, required: &[&str]) -> Result<Vec<&'a Vec<String>>, String> {
    for column in required {
        require_column(table, column)?;
    }
    let rows = table.records();
    if rows.is_empty() {
        return Err(format!("{}: no records", table.name));
    }
    if let Some(id) = rows.iter().position(|row| row.len() != table.header.len()) {
        return Err(format!("{}: incorrect field count at record {id}", table.name));
    }
    Ok(rows)
}

fn number(table: &Table, row: &[String], column: &str, id: usize) -> Result<i32, String> {
    let value = table.get(row, column).trim();
    if value.is_empty() {
        return Ok(0);
    }
    value.parse().map_err(|_| format!("{}: invalid {column} at record {id}: {value:?}", table.name))
}

fn validate_stats(isc: &Table) -> Result<(), String> {
    // Native stat ids count compiled records. *ID is a comment and can even repeat.
    if isc.col("ID").is_some() {
        return Err(format!("{}: expected implicit D2R stat ids, found an ID column", isc.name));
    }
    let rows = records(isc, &["Stat", "Save Bits", "Save Add", "Save Param Bits", "CSvBits", "CSvParam", "ValShift"])?;
    if rows.len() > 511 {
        return Err(format!("{}: stat id 511 is the end of a stat list", isc.name));
    }
    let mut names = HashSet::new();
    for (id, row) in rows.iter().enumerate() {
        let name = isc.get(row, "Stat").trim();
        if name.is_empty() || !names.insert(name) {
            return Err(format!("{}: empty or duplicate Stat at record {id}", isc.name));
        }
        number(isc, row, "Save Add", id)?;
        for column in ["Save Bits", "Save Param Bits", "CSvBits", "CSvParam", "ValShift"] {
            let width = number(isc, row, column, id)?;
            if !(0..=32).contains(&width) || (column == "ValShift" && width == 32) {
                return Err(format!("{}: invalid {column} at stat {id}: {width}", isc.name));
            }
        }
        if id < 16 && isc.int(row, "CSvBits") == 0 {
            return Err(format!("{}: missing CSvBits for character stat {id}", isc.name));
        }
    }

    // A missing record can silently renumber every subsequent stat. Check the positions
    // consumed by the item layout and the resistance offsets, keeping the installed widths.
    for (id, name) in [
        (31usize, "armorclass"),
        (36, "damageresist"),
        (37, "magicresist"),
        (39, "fireresist"),
        (41, "lightresist"),
        (43, "coldresist"),
        (45, "poisonresist"),
        (72, "durability"),
        (73, "maxdurability"),
        (194, "item_numsockets"),
        (356, "questitemdifficulty"),
    ] {
        let Some(row) = rows.get(id).copied().filter(|row| isc.get(row, "Stat").trim() == name) else {
            return Err(format!("{}: expected {name} at stat {id}", isc.name));
        };
        if isc.int(row, "Save Bits") == 0 || isc.get(row, "Save Add").trim().is_empty() {
            return Err(format!("{}: missing Save Bits or Save Add for {name} at stat {id}", isc.name));
        }
    }
    Ok(())
}

fn validate_items(types: &Table, items: [&Table; 3], allow_disabled_placeholders: bool) -> Result<HashSet<[u8; 4]>, String> {
    let rows = records(types, &["Code", "Equiv1", "Equiv2"])?;
    let mut codes = HashSet::new();
    for &row in &rows {
        let code = types.get(row, "Code").trim();
        // Unused type slots have no code.
        if !code.is_empty() && !codes.insert(code) {
            return Err(format!("{}: duplicate type {code}", types.name));
        }
    }
    for row in rows {
        for column in ["Equiv1", "Equiv2"] {
            let parent = types.get(row, column).trim();
            if !parent.is_empty() && !codes.contains(parent) {
                return Err(format!("{}: unknown {column} type {parent}", types.name));
            }
        }
    }

    let mut bases = HashSet::new();
    let mut disabled = HashSet::new();
    for (index, table) in items.into_iter().enumerate() {
        let rows = records(table, &["code", "type", "type2", "stackable", "quest", "questdiffcheck"])?;
        let stash = "AdvancedStashStackable";
        if index == 2 || table.col(stash).is_some() {
            require_column(table, stash)?;
        }
        for (id, row) in rows.into_iter().enumerate() {
            let code = table.get(row, "code").trim();
            let encodable = code.bytes().all(|b| d2_bits::ITEM_CODE_HUFFMAN.iter().any(|entry| entry.0 == b));
            if code.is_empty() || code.len() > 4 || !encodable || !bases.insert(code) {
                return Err(format!("{}: invalid or duplicate code {code:?} at record {id}", table.name));
            }
            let ty1 = table.get(row, "type").trim();
            let ty2 = table.get(row, "type2").trim();
            if allow_disabled_placeholders && ty1.is_empty() && ty2.is_empty() {
                let mut key = *b"    ";
                key[..code.len()].copy_from_slice(code.as_bytes());
                disabled.insert(key);
            } else {
                for (column, ty) in [("type", ty1), ("type2", ty2)] {
                    if (column == "type" || !ty.is_empty()) && !codes.contains(ty) {
                        return Err(format!("{}: unknown {column} {ty:?} for {code}", table.name));
                    }
                }
            }
            for column in ["stackable", "quest", "questdiffcheck", stash] {
                number(table, row, column, id)?;
            }
        }
    }
    Ok(disabled)
}
