use std::fmt::Write;

use d2_tables::table::Table;
use d2_tables::{SaveTables, TxtSaveTables};

fn sample() -> [Table; 5] {
    let mut stats = String::from("Stat\t*ID\tSave Bits\tSave Add\tSave Param Bits\tCSvBits\tCSvParam\tValShift\n");
    for id in 0..=356 {
        let fallback = format!("stat{id}");
        let name = match id {
            31 => "armorclass",
            36 => "damageresist",
            37 => "magicresist",
            39 => "fireresist",
            41 => "lightresist",
            43 => "coldresist",
            45 => "poisonresist",
            72 => "durability",
            73 => "maxdurability",
            194 => "item_numsockets",
            356 => "questitemdifficulty",
            _ => &fallback,
        };
        let csv = if id < 16 { "10" } else { "" };
        let bits = if id == 212 { 11 } else { 9 };
        writeln!(stats, "{name}\t213\t{bits}\t-1\t\t{csv}\t\t").unwrap();
    }
    let item_header = "name\tcode\ttype\ttype2\tstackable\tquest\tquestdiffcheck";
    [
        Table::parse("itemstatcost.txt", stats.as_bytes()),
        Table::parse("itemtypes.txt", b"Code\tEquiv1\tEquiv2\nweap\t\t\narmo\t\t\naux\t\tarmo\nchar\t\t\n"),
        Table::parse("weapons.txt", format!("{item_header}\nW\tabc\tweap\t\t1\t\t\n").as_bytes()),
        Table::parse("armor.txt", format!("{item_header}\nA\tdef\taux\t\t\t\t\n").as_bytes()),
        Table::parse("misc.txt", format!("{item_header}\tAdvancedStashStackable\nExpansion\nM\tghi\tchar\t\t0\t3\t1\t1\n").as_bytes()),
    ]
}

fn load([stats, types, weapons, armor, misc]: &[Table; 5]) -> Result<TxtSaveTables, String> {
    TxtSaveTables::from_d2r(stats, types, [weapons, armor, misc])
}

#[test]
fn parsed_tables_keep_record_ids_and_native_values() {
    let mut sample = sample();
    sample[0].rows.insert(1, vec!["Expansion".into()]);
    let t = load(&sample).unwrap();
    assert_eq!(t.stat(212).unwrap().save_bits, 11);
    assert_eq!(t.stat(213).unwrap().save_bits, 9);
    assert_eq!(t.stat(39).unwrap().save_add, -1);
    let weapon = t.base(*b"abc ").unwrap();
    assert!(weapon.weapon && weapon.stackable);
    assert!(t.base(*b"def ").unwrap().armor);
    let charm = t.base(*b"ghi ").unwrap();
    assert!(charm.charm && charm.quest && charm.quest_diff_check && charm.advanced_stash_stackable);
}

#[test]
fn missing_or_malformed_save_columns_fail() {
    let mut input = sample();
    input[0].rows[39][2] = "33".into();
    assert!(load(&input).unwrap_err().contains("Save Bits"));
    input[0].rows[39][2] = "9".into();
    input[0].rows[39][3].clear();
    assert!(load(&input).unwrap_err().contains("Save Add"));
    input[0].rows.remove(39);
    assert!(load(&input).unwrap_err().contains("fireresist"));

    let mut input = sample();
    input[4] = Table::parse("misc.txt", b"name\tcode\ttype\ttype2\tstackable\tquest\tquestdiffcheck\nM\tghi\tchar\t\t0\t3\t1\n");
    assert!(load(&input).unwrap_err().contains("AdvancedStashStackable"));
    input[2].rows.clear();
    assert!(load(&input).unwrap_err().contains("weapons.txt"));
}

#[test]
fn incomplete_or_ambiguous_item_data_fails() {
    let mut input = sample();
    input[1].rows[2][2] = "lost".into();
    assert!(load(&input).unwrap_err().contains("Equiv2"));
    input[1].rows[2][2] = "armo".into();
    input[3].rows[0][2].clear();
    assert!(load(&input).unwrap_err().contains("type"));
    input[3].rows[0][2] = "aux".into();
    input[3].rows[0][1] = "abc".into();
    assert!(load(&input).unwrap_err().contains("duplicate"));
    input[2].rows[0].pop();
    assert!(load(&input).unwrap_err().contains("field count"));
}

#[test]
fn base_bank_allows_disabled_placeholders_and_omits_them_from_bases() {
    let mut input = sample();
    input[3].rows[0][2].clear();
    let [stats, types, weapons, armor, misc] = &input;
    let t = TxtSaveTables::from_d2r_base(stats, types, [weapons, armor, misc]).unwrap();
    assert!(t.base(*b"abc ").is_some());
    assert!(t.base(*b"def ").is_none());
    assert!(t.base(*b"ghi ").is_some());
}

#[test]
fn installed_native_tables() {
    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R").filter(|p| !p.is_empty()) else {
        eprintln!("skipped: set D2_SERVER_TEST_DATA_D2R to the D2R extraction root");
        return;
    };
    for dir in std::env::split_paths(&paths) {
        let t = TxtSaveTables::load_d2r(&dir).unwrap();
        for id in [36, 37, 39, 41, 43, 45] {
            let stat = t.stat(id).unwrap();
            assert_eq!((stat.save_bits, stat.save_add), (9, 200), "stat {id}");
        }
        assert_eq!(t.stat(6).unwrap().val_shift, 8);
        assert_eq!(t.stat(13).unwrap().csv_bits, 32);
        assert_eq!(t.stat(83).unwrap().save_param_bits, 3);
        assert_eq!(t.stat(112).unwrap().save_add, -1);
        for (id, bits) in [(187, 10), (212, 8), (213, 8), (365, 6), (366, 8)] {
            assert_eq!(t.stat(id).unwrap().save_bits, bits);
        }
        assert!(t.base(*b"jav ").unwrap().weapon);
        assert!(t.base(*b"wa1 ").unwrap().armor);
        assert!(t.base(*b"xa1 ").unwrap().advanced_stash_stackable);
        assert!(t.base(*b"cs2 ").unwrap().charm);
    }
}
