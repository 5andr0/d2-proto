//! [`SaveTables`] read from a directory of tab-separated tables: itemstatcost.txt, itemtypes.txt, weapons.txt,
//! armor.txt and misc.txt (file names match without regard to case).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::table::Table;
use crate::{BaseColumns, SaveTables, StatColumns};

mod d2r;

/// The save columns of every stat and item base row of a table directory.
#[derive(Clone, Debug, Default)]
pub struct TxtSaveTables {
    stats: HashMap<u16, StatColumns>,
    bases: HashMap<[u8; 4], BaseColumns>,
}

/// The item tables, in the order their rows are numbered.
pub const ITEM_TABLES: [&str; 3] = ["weapons.txt", "armor.txt", "misc.txt"];

impl TxtSaveTables {
    /// Reads the five tables from `dir`.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let [isc, types, weapons, armor, misc] = read_tables(dir)?;
        Ok(Self::from_tables(&isc, &types, [&weapons, &armor, &misc]))
    }

    /// Builds the columns from parsed tables (`items`: weapons, armor, misc).
    pub fn from_tables(isc: &Table, types: &Table, items: [&Table; 3]) -> Self {
        let mut stats = HashMap::new();
        // The stat id is the `ID` column where the table has one, else the row number (`*ID` is a comment).
        let explicit = isc.col("ID").is_some();
        for (index, row) in isc.records().into_iter().enumerate() {
            let id = if explicit { isc.get(row, "ID").trim().parse::<u16>().ok() } else { u16::try_from(index).ok() };
            let Some(id) = id else { continue };
            let bits = |name: &str| u32::try_from(isc.int(row, name)).unwrap_or(0);
            stats.insert(
                id,
                StatColumns {
                    save_bits: bits("Save Bits"),
                    save_add: isc.int(row, "Save Add"),
                    save_param_bits: bits("Save Param Bits"),
                    csv_bits: bits("CSvBits"),
                    csv_param: bits("CSvParam"),
                    val_shift: bits("ValShift"),
                },
            );
        }

        let mut equiv: HashMap<String, Vec<String>> = HashMap::new();
        for row in &types.rows {
            let code = types.get(row, "Code").trim();
            if code.is_empty() {
                continue;
            }
            let parents =
                ["Equiv1", "Equiv2"].iter().map(|c| types.get(row, c).trim()).filter(|s| !s.is_empty()).map(str::to_string);
            equiv.entry(code.to_string()).or_default().extend(parents);
        }
        let is = |ty: &str, target: &str| {
            let (mut seen, mut stack) = (HashSet::new(), vec![ty.to_string()]);
            while let Some(t) = stack.pop() {
                if t == target {
                    return true;
                }
                if seen.insert(t.clone()) {
                    stack.extend(equiv.get(&t).into_iter().flatten().cloned());
                }
            }
            false
        };

        let mut bases = HashMap::new();
        for t in items {
            for row in &t.rows {
                let code = t.get(row, "code").trim();
                if code.is_empty() || code.len() > 4 {
                    continue;
                }
                let row_types = [t.get(row, "type").trim(), t.get(row, "type2").trim()];
                let of = |target: &str| row_types.iter().any(|ty| !ty.is_empty() && is(ty, target));
                let mut key = *b"    ";
                key[..code.len()].copy_from_slice(code.as_bytes());
                bases.entry(key).or_insert(BaseColumns {
                    armor: of("armo"),
                    weapon: of("weap"),
                    gold: of("gold"),
                    stackable: t.int(row, "stackable") != 0,
                    quest: t.int(row, "quest") != 0,
                    quest_diff_check: t.int(row, "questdiffcheck") != 0,
                    charm: of("char"),
                    body_part: of("body") && !of("play"),
                    scroll_or_book: of("scro") || of("book"),
                    advanced_stash_stackable: t.int(row, "AdvancedStashStackable") != 0,
                });
            }
        }
        Self { stats, bases }
    }

    /// Whether the tables have a base row for `code` (4 bytes, space padded).
    pub fn has_base(&self, code: [u8; 4]) -> bool {
        self.bases.contains_key(&code)
    }

    /// Keeps only the base rows `keep` accepts (a caller that leaves out content does so here).
    pub fn retain_bases(&mut self, mut keep: impl FnMut([u8; 4]) -> bool) {
        self.bases.retain(|code, _| keep(*code));
    }

    /// Keeps only the stat rows `keep` accepts.
    pub fn retain_stats(&mut self, mut keep: impl FnMut(u16) -> bool) {
        self.stats.retain(|id, _| keep(*id));
    }
}

impl SaveTables for TxtSaveTables {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        self.bases.get(&code).copied()
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        self.stats.get(&id).copied()
    }
}

fn read_tables(dir: &Path) -> Result<[Table; 5], String> {
    let read = |name: &str| -> Result<Table, String> {
        let path = find(dir, name)?;
        let data = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Table::parse(name, &data))
    };
    let isc = read("itemstatcost.txt")?;
    let types = read("itemtypes.txt")?;
    let [weapons, armor, misc] = ITEM_TABLES.map(read);
    Ok([isc, types, weapons?, armor?, misc?])
}

fn find(dir: &Path, name: &str) -> Result<std::path::PathBuf, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            return Ok(entry.path());
        }
    }
    Err(format!("{name} is not in {}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_the_type_chains() {
        let isc = Table::parse("itemstatcost.txt", b"Stat\tID\tSave Bits\tSave Add\tSave Param Bits\tCSvBits\tCSvParam\tValShift\nstrength\t0\t8\t32\t0\t10\t0\t0\n");
        let types = Table::parse(
            "itemtypes.txt",
            b"ItemType\tCode\tEquiv1\tEquiv2\nArmor\tarmo\t\t\nHelm\thelm\tarmo\t\nCharm\tchar\tmisc\t\nSmall\tscha\tchar\t\nMisc\tmisc\t\t\nBook\tbook\tmisc\t\n",
        );
        let weapons = Table::parse("weapons.txt", b"name\tcode\ttype\ttype2\tstackable\n");
        let armor = Table::parse("armor.txt", b"name\tcode\ttype\ttype2\nCap\tcap\thelm\t\n");
        let misc = Table::parse(
            "misc.txt",
            b"name\tcode\ttype\ttype2\tstackable\tquest\tquestdiffcheck\tAdvancedStashStackable\nCharm\tcm1\tscha\t\t0\t0\t0\t0\nTome\ttbk\tbook\t\t1\t0\t0\t0\nRune\tr01\tmisc\t\t0\t0\t0\t1\n",
        );
        let t = TxtSaveTables::from_tables(&isc, &types, [&weapons, &armor, &misc]);
        assert_eq!(t.stat(0).map(|s| (s.save_bits, s.save_add, s.csv_bits)), Some((8, 32, 10)));
        let cap = t.base(*b"cap ").unwrap();
        assert!(cap.armor && !cap.weapon && !cap.charm);
        let charm = t.base(*b"cm1 ").unwrap();
        assert!(charm.charm && !charm.armor);
        let tome = t.base(*b"tbk ").unwrap();
        assert!(tome.scroll_or_book && tome.stackable);
        assert!(t.base(*b"r01 ").unwrap().advanced_stash_stackable);
        assert!(!t.has_base(*b"xyz "));

        // Without an `ID` column the row number is the id.
        let isc = Table::parse("itemstatcost.txt", b"Stat\t*ID\tSave Bits\nstrength\t0\t8\nenergy\t7\t7\n");
        let t = TxtSaveTables::from_tables(&isc, &types, [&weapons, &armor, &misc]);
        assert_eq!(t.stat(1).map(|s| s.save_bits), Some(7));
        assert_eq!(t.stat(7), None);
    }
}
