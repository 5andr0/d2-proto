//! The NPC menu entries against the installed string tables: each entry's string id names the row's label. Also
//! the rows the client adds outside the entries: Akara's respec row and its confirmation dialog's OK and Cancel.
//! `MenuEntry::ResurrectMerc` is left out: its id does not name "Resurrect" in the installed tables (unresolved; the
//! entry is not in the menu table).
//!
//! Reads the classic archives in `D2_PROTO_GAME_DIR` (or `D2_SERVER_TEST_DATA`); skipped when neither is set. No
//! game data is committed.

use std::path::PathBuf;

use d2_gs::npc_menu::MenuEntry;
use d2_mpq::ArchiveSet;

fn game_dir() -> Option<PathBuf> {
    ["D2_PROTO_GAME_DIR", "D2_SERVER_TEST_DATA"]
        .iter()
        .find_map(|v| std::env::var_os(v).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn u16_at(b: &[u8], o: usize) -> usize {
    usize::from(u16::from_le_bytes([b[o], b[o + 1]]))
}

fn u32_at(b: &[u8], o: usize) -> usize {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

/// The strings of one `.tbl` file in index order. Layout: a 21-byte header (CRC u16, element count u16, hash
/// table size u32, version u8, string start u32, max probes u32, file size u32), one u16 hash node number per
/// element, then the 17-byte hash nodes (used u8, index u16, hash u32, key offset u32, string offset u32, string
/// length u16). Offsets are from the start of the file; strings end with a zero byte.
fn tbl_strings(b: &[u8]) -> Vec<String> {
    let count = u16_at(b, 2);
    let nodes = 21 + 2 * count;
    (0..count)
        .map(|i| {
            let node = nodes + 17 * u16_at(b, 21 + 2 * i);
            let start = u32_at(b, node + 11);
            let end = b[start..].iter().position(|&c| c == 0).map_or(b.len(), |n| start + n);
            String::from_utf8_lossy(&b[start..end]).into_owned()
        })
        .collect()
}

/// A string id resolves in `string.tbl` below 10000, in `patchstring.tbl` (id - 10000) below 20000 and in
/// `expansionstring.tbl` (id - 20000) above.
struct Strings([Vec<String>; 3]);

impl Strings {
    fn open(set: &ArchiveSet) -> Strings {
        let read = |name: &str| {
            let path = format!("data\\local\\lng\\eng\\{name}");
            let (_, data) = set.read(&path).unwrap().unwrap_or_else(|| panic!("{path} is not in the archives"));
            tbl_strings(&data)
        };
        Strings([read("string.tbl"), read("patchstring.tbl"), read("expansionstring.tbl")])
    }

    fn get(&self, id: u16) -> Option<&str> {
        let id = usize::from(id);
        let (table, index) = if id < 10_000 { (0, id) } else if id < 20_000 { (1, id - 10_000) } else { (2, id - 20_000) };
        self.0[table].get(index).map(String::as_str)
    }
}

#[test]
fn menu_entry_string_ids_name_their_labels() {
    let Some(dir) = game_dir() else {
        eprintln!("skipped: D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) is not set");
        return;
    };
    let strings = Strings::open(&ArchiveSet::open_dir(&dir).unwrap());
    let labels = [
        (MenuEntry::Talk, "Talk"),
        (MenuEntry::Trade, "Trade"),
        (MenuEntry::TradeRepair, "Trade/Repair"),
        (MenuEntry::Imbue, "Imbue"),
        (MenuEntry::Gamble, "Gamble"),
        (MenuEntry::Hire, "Hire"),
        (MenuEntry::GoEast, "Go East"),
        (MenuEntry::GoWest, "Go West"),
        (MenuEntry::IdentifyItems, "Identify Items"),
        (MenuEntry::SailEast, "Sail East"),
        (MenuEntry::SailWest, "Sail West"),
        (MenuEntry::AddSockets, "Add Sockets"),
        (MenuEntry::Personalize, "Personalize"),
        (MenuEntry::TravelToHarrogath, "Travel to Harrogath"),
    ];
    assert_eq!(labels.len() + 1, MenuEntry::ALL.len());
    for &(entry, label) in &labels {
        let id = entry.string_id();
        let text = strings.get(id).unwrap_or_else(|| panic!("{entry:?}: string id {id:#06x} is not in the tables"));
        assert!(text.trim().eq_ignore_ascii_case(label), "{entry:?}: string id {id:#06x} is {text:?}, not {label:?}");
    }
    for (id, label) in [(0x2BA0u16, "Reset Stat/Skill Points"), (0x0D49, "OK"), (0x0D48, "Cancel")] {
        let text = strings.get(id).unwrap_or_else(|| panic!("string id {id:#06x} is not in the tables"));
        assert!(text.trim().eq_ignore_ascii_case(label), "string id {id:#06x} is {text:?}, not {label:?}");
    }
}
