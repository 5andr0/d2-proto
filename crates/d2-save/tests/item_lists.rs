//! Real saves through the generated item-list layouts (`spec/save/item_lists.toml`).
//!
//! Reads every `.d2s` in `D2_PROTO_SAVE_DIR` with the installed tables from the archives in `D2_PROTO_GAME_DIR`
//! (or `D2_SERVER_TEST_DATA`); skipped when either is unset. No save or game data is committed.

use std::path::{Path, PathBuf};

use d2_items::item_codec::{save_tables, write_item};
use d2_mpq::ArchiveSet;
use d2_save::{
    item_save::{
        ItemRecordTree, ItemSaveTables, item_section_params, read_corpse_list, read_item_list, read_item_list_records,
        read_item_section_records, read_item_sections, read_validated_player_items, validate_expansion_tail,
        validate_inventory_and_corpse,
    },
    layout::item_lists::{ItemList, Record},
    save_sections::CountedCharacterSections,
};
use d2_tables::table::Table;

fn dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

struct Installed {
    items: ItemSaveTables,
    /// (CSvBits, CSvParam) by stat id.
    csv: Vec<(u32, u32, u32)>,
}

fn installed(game: &Path) -> Installed {
    let set = ArchiveSet::open_dir(game).unwrap();
    let read = |name: &str| {
        let path = format!("data\\global\\excel\\{name}");
        let (_, data) = set.read(&path).unwrap().unwrap_or_else(|| panic!("{path} is not in the archives"));
        Table::parse(name, &data)
    };
    let stats = read("itemstatcost.txt");
    let csv = stats
        .rows
        .iter()
        .filter_map(|row| {
            let id = stats.get(row, "ID").trim().parse().ok()?;
            Some((id, stats.int(row, "CSvBits") as u32, stats.int(row, "CSvParam") as u32))
        })
        .collect();
    let items = ItemSaveTables::from_tables(
        &stats,
        &read("itemtypes.txt"),
        &read("weapons.txt"),
        &read("armor.txt"),
        &read("misc.txt"),
    )
    .unwrap();
    Installed { items, csv }
}

fn records(list: &ItemList) -> usize {
    fn count(r: &Record) -> usize {
        1 + r.socketed.iter().map(count).sum::<usize>()
    }
    list.items.iter().map(count).sum()
}

#[test]
fn saves_round_trip_through_the_item_list_layouts() {
    let (Some(saves), Some(game)) =
        (dir("D2_PROTO_SAVE_DIR"), dir("D2_PROTO_GAME_DIR").or_else(|| dir("D2_SERVER_TEST_DATA")))
    else {
        eprintln!("skipped: D2_PROTO_SAVE_DIR and D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) are not both set");
        return;
    };
    let installed = installed(&game);
    let tables = &installed.items;
    let t = save_tables(tables);
    let width = |id: u32| installed.csv.iter().find(|(i, ..)| *i == id).map(|&(_, bits, param)| (bits, param));
    let mut paths: Vec<_> = std::fs::read_dir(&saves)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "d2s"))
        .collect();
    paths.sort();
    let (mut checked, mut roots, mut all_records, mut corpses, mut tails) = (0, 0, 0, 0, 0);
    for path in &paths {
        let name = path.display();
        let data = std::fs::read(path).unwrap();
        let start = CountedCharacterSections::parse(&data, width).unwrap_or_else(|e| panic!("{name}: {e}")).items_offset;

        // The whole item region decodes and encodes byte-exact.
        let sections = read_item_sections(&data, start, tables).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(sections.encode(&t).unwrap(), &data[start..], "{name}: re-encode");

        // The section readers agree with the root layout.
        let saved = read_validated_player_items(&data, start, tables).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(saved.records.len(), records(&sections.player), "{name}: player records");
        assert_eq!(validate_inventory_and_corpse(&data, start, tables), Ok(saved.corpse.end), "{name}");

        // The record reader gives the same tree, and the item model and byte range of every record.
        let params = item_section_params(&data).unwrap();
        let found = read_item_section_records(&data, start, &params, tables).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(found.layout, sections, "{name}: records layout");
        assert_eq!((found.player.bytes.clone(), found.corpse_block.clone()), (saved.inventory.clone(), saved.corpse.clone()), "{name}");
        assert_eq!(found.end, data.len() - sections.trailing.len(), "{name}: records end");
        let flat: Vec<_> = found.player.roots.iter().flat_map(ItemRecordTree::records).collect();
        assert_eq!(flat.len(), saved.records.len(), "{name}: record count");
        for (record, saved) in flat.iter().zip(&saved.records) {
            assert_eq!((&record.item, &record.bytes), (&saved.item, &saved.bytes), "{name}");
        }
        assert_eq!(read_item_list_records(&data, start, tables).unwrap(), found.player, "{name}");
        let tail_records = found.corpses.iter().flat_map(|c| &c.items.roots).chain(found.mercenary.iter().flat_map(|m| &m.roots)).chain(&found.golem);
        for root in tail_records {
            for record in root.records() {
                let mut bytes = Vec::new();
                write_item(&mut bytes, &record.item, tables).unwrap();
                assert_eq!(bytes, data[record.bytes.clone()], "{name}: tail record at {:?}", record.bytes);
            }
        }
        let consumed = data.len() - sections.trailing.len();
        if let Some(tail) = &sections.tail {
            assert_eq!(validate_expansion_tail(&data, saved.corpse.end, tables), Ok(consumed), "{name}: tail");
            tails += usize::from(tail.mercenary.is_some()) + usize::from(tail.golem.is_some());
        } else {
            assert_eq!(saved.corpse.end, consumed, "{name}: corpse end");
        }
        for record in &saved.records {
            let mut item = record.item.clone();
            item.socketed.clear();
            let mut bytes = Vec::new();
            write_item(&mut bytes, &item, tables).unwrap();
            assert_eq!(bytes, data[record.bytes.clone()], "{name}: record at {:?}", record.bytes);
        }

        // The item trees of the list readers re-encode to their list bytes.
        let mut pos = start;
        let items = read_item_list(&data, &mut pos, tables).unwrap();
        assert_eq!(pos, saved.inventory.end, "{name}");
        let mut bytes = data[start..start + 4].to_vec();
        for item in &items {
            write_item(&mut bytes, item, tables).unwrap();
        }
        assert_eq!(bytes, data[saved.inventory.clone()], "{name}: player list");
        let found = read_corpse_list(&data, &mut pos, tables).unwrap();
        assert_eq!(pos, saved.corpse.end, "{name}");

        checked += 1;
        roots += items.len();
        all_records += saved.records.len();
        corpses += found.len();
    }
    eprintln!(
        "{checked} saves: {roots} player roots, {all_records} player records, {corpses} corpses, {tails} expansion sections"
    );
    assert!(checked > 0, "no .d2s in {}", saves.display());
}
