//! The character model of both formats: reads and writes in the save's own format, the classic form of a D2R
//! character with the report of what it leaves out, and the clear errors.
//!
//! Real saves: the classic `.d2s` files of `D2_PROTO_SAVE_DIR` with the tables from the archives in
//! `D2_PROTO_GAME_DIR` (or `D2_SERVER_TEST_DATA`); the D2R `.d2s` files of `D2_PROTO_D2R_SAVE_DIR` with the tables
//! in `D2_PROTO_D2R_TABLES` (or `D2_SERVER_TEST_DATA_D2R`, and the version tables of
//! `D2_PROTO_D2R_VERSION_TABLES`), converted with the classic tables. Each is skipped when its variables are
//! unset. No save or game data is committed.

mod common;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use common::*;
use d2_mpq::ArchiveSet;
use d2_save::character::{self as model, SaveError};
use d2_save::convert::{ClassicRows, ConvertError, LossKind, Policy, Row, to_classic};
use d2_save::d2r::{D2rError, FormatError, SaveFormat, game_version};
use d2_tables::table::Table;
use d2_tables::txt_tables::{ITEM_TABLES, TxtSaveTables};

// ---------------------------------------------------------------- synthetic

/// The classic tables of the synthetic saves: no stat 83, maximum durability in 4 bits and the level character
/// stat in 5 bits.
fn classic_tables() -> TxtSaveTables {
    let isc: String = ISC
        .lines()
        .filter(|l| !l.starts_with("item_addclassskills"))
        .map(|l| match l {
            l if l.starts_with("maxdurability\t") => "maxdurability\t73\t4\t0\t0\t0\t0\t0".to_string(),
            l if l.starts_with("level\t") => "level\t12\t0\t0\t0\t5\t0\t0".to_string(),
            l => l.to_string(),
        })
        .map(|l| l + "\n")
        .collect();
    let t = |name: &str, text: &str| Table::parse(name, text.as_bytes());
    TxtSaveTables::from_tables(
        &t("itemstatcost.txt", &isc),
        &t("itemtypes.txt", TYPES),
        [&t("weapons.txt", WEAPONS), &t("armor.txt", ARMOR), &t("misc.txt", MISC)],
    )
}

/// Classic rows of the synthetic saves: affixes and names up to 10, uniques below 10, skills below 300.
struct Rows {
    hirelings: Vec<u32>,
}

impl ClassicRows for Rows {
    fn has(&self, row: Row, index: u32) -> bool {
        match row {
            Row::UniqueItem | Row::SetItem => index < 10,
            Row::Skill => index < 300,
            Row::Hireling => self.hirelings.contains(&index),
            _ => index <= 10,
        }
    }
}

/// A version 105 character with one item of each kind of D2R-only data and a hotkey on skill 400.
fn rich_save(game_version: u8) -> Vec<u8> {
    let c = Character { version: 105, class: 1, game_version, status: 0x20, merc_seed: 77, name: "Sorc" };
    let compact = |c: &[u8; 4]| Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(c);
    let player = vec![
        potion(105),
        compact(b"r01 ").realm(None).b(1, 1).b(40, 8).bytes(),
        compact(b"gld ").b(1, 1).b(123_456, 32).b(1, 1).realm(None).b(0, 1).bytes(),
        compact(b"ass ").b(2, 2).realm(Some([1, 2, 3, 4])).b(0, 1).bytes(),
        complete(IDENTIFIED | CHRONICLE, b"cm1 ", 0, 2, |b| b.b(1, 1).b(7, 11))
            .realm(None)
            .b(0, 1)
            .b(511, 9)
            .b(4321, 16)
            .b(29_000_000, 32)
            .b(2, 4)
            .b(11, 64)
            .b(u64::MAX, 64)
            .b(0, 1)
            .bytes(),
        complete(IDENTIFIED | PERSONALIZED, b"hax ", 0, 3, |b| b.b(0, 3))
            .name("Zoë".as_bytes(), 8)
            .realm(None)
            .b(5, 8)
            .b(5, 9)
            .b(0, 1)
            .b(83, 9)
            .b(1, 3)
            .b(3, 3)
            .b(511, 9)
            .b(0, 1)
            .bytes(),
        complete(IDENTIFIED, b"hax ", 0, 7, |b| b.b(20, 12)).realm(None).b(5, 8).b(5, 9).b(0, 1).b(511, 9).b(0, 1).bytes(),
        armor_with_rune(105).concat(),
    ];
    let mut bytes = save(&c, &player, &[potion(105)]);
    bytes[0x28..0x2A].copy_from_slice(&400u16.to_le_bytes());
    seal(&mut bytes);
    bytes
}

/// Writes `c` in the classic format, reads it back and checks the classic save writes the same bytes again.
fn classic_round_trip(c: &model::Character, t: &TxtSaveTables) -> Vec<u8> {
    let bytes = model::write(c, SaveFormat::Classic, t).unwrap();
    assert_eq!(SaveFormat::detect(&bytes), Ok(SaveFormat::Classic));
    let again = model::read(&bytes, t).unwrap();
    assert_eq!(&again, c, "the classic save reads back as the converted character");
    assert_eq!(model::write(&again, SaveFormat::Classic, t).unwrap(), bytes);
    bytes
}

#[test]
fn synthetic_saves_of_every_version_read_write_and_convert() {
    let (t, classic) = (tables(), tables());
    let rows = Rows { hirelings: vec![0] };
    for version in 97..=105 {
        for (game_version, status, merc_seed) in [(1, 0, 0), (2, 0x20, 77), (3, 0x20, 0)] {
            let c = Character { version, class: 1, game_version, status, merc_seed, name: "Sorc" };
            let mut socketed = armor_with_rune(version);
            let armor = socketed.remove(0);
            let player = [potion(version), [armor, socketed.remove(0)].concat()];
            let bytes = save(&c, &player, &[potion(version)]);
            let what = format!("v{version} gv{game_version}");
            let m = model::read(&bytes, &t).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(m.format(), SaveFormat::D2r(version), "{what}");
            assert_eq!((m.name(), m.header.class, m.header.expansion), ("Sorc".to_string(), 1, game_version > 1), "{what}");
            assert_eq!(m.records().len(), 3 + usize::from(merc_seed != 0), "{what}");
            assert_eq!(model::write(&m, SaveFormat::D2r(version), &t).unwrap(), bytes, "{what}");

            // The ladder block of the synthetic header is filled, so a plain conversion is refused.
            let refused = to_classic(&m, &classic, &rows, Policy::Refuse).unwrap_err();
            let conv = to_classic(&m, &classic, &rows, Policy::Drop).unwrap();
            assert_eq!(refused, ConvertError::Refused(conv.report.clone()), "{what}");
            let kinds: Vec<LossKind> = conv.report.losses.iter().map(|l| l.kind).collect();
            let mut want = vec![LossKind::Header; 2];
            if game_version == game_version::WARLOCK {
                want.insert(0, LossKind::Header);
            }
            if (100..=101).contains(&version) {
                // The stack size every rune of these versions holds.
                want.push(LossKind::ItemField);
            }
            if version > 97 {
                // The preview name is stored apart from the header name field, which stays empty.
                assert!(conv.report.losses.iter().all(|l| !l.what.contains("16-byte name field")), "{what}");
            }
            assert_eq!(kinds, want, "{what}: {}", conv.report);
            assert_eq!(conv.character.format(), SaveFormat::Classic);
            assert_eq!(conv.character.records().len(), m.records().len(), "{what}: every item has a classic place");
            classic_round_trip(&conv.character, &classic);
        }
    }
}

#[test]
fn a_conversion_reports_every_part_without_a_classic_place() {
    let (t, classic) = (tables(), classic_tables());
    let rows = Rows { hirelings: vec![0] };
    let m = model::read(&rich_save(2), &t).unwrap();
    assert_eq!(model::write(&m, SaveFormat::D2r(105), &t).unwrap(), rich_save(2));

    let conv = to_classic(&m, &classic, &rows, Policy::Drop).unwrap();
    let got: Vec<(LossKind, &str, &str)> =
        conv.report.losses.iter().map(|l| (l.kind, l.at.as_str(), l.what.as_str())).collect();
    let want: Vec<(LossKind, &str, &str)> = vec![
        (LossKind::Header, "header", "ladder save times and experiences"),
        (LossKind::Header, "header", "guild emblem color 7"),
        (LossKind::Header, "header", "skill hotkey 0: skill 400"),
        (LossKind::CharStat, "character stat 12", "value 42 does not fit 5 bits"),
        (LossKind::ItemField, "player item 1 'r01'", "advanced stash stack size 40"),
        (LossKind::ItemField, "player item 2 'gld'", "the player-gold bit"),
        (LossKind::ItemField, "player item 3 'ass'", "D2R realm data"),
        (LossKind::ItemField, "player item 4 'cm1'", "chronicle data"),
        (LossKind::ItemField, "player item 5 'hax'", "personal name \"Zoë\" with characters beyond 7 bits"),
        (LossKind::ItemStat, "player item 5 'hax'", "stat list 0: stat 83: no classic stat"),
        (LossKind::Item, "player item 6 'hax'", "the item is left out: unique item 20 is not a classic row"),
        (
            LossKind::Item,
            "player item 7 'qui'",
            "the item and its 1 socketed item(s) are left out: value 20 of stat 73 does not fit 4 bits with add 0",
        ),
    ];
    assert_eq!(got, want, "{}", conv.report);
    assert_eq!(conv.report.notes, ["the D2R character select preview (items and name) is not carried over"]);
    assert_eq!(to_classic(&m, &classic, &rows, Policy::Refuse), Err(ConvertError::Refused(conv.report.clone())));

    // What stays: the hotkey is cleared, the item fields are gone, the rest is unchanged.
    let c = &conv.character;
    assert!(c.d2r.is_none());
    assert_eq!((c.header.skill_keys[0].skill, c.header.skill_keys[0].key), (0xFFFF, 0));
    assert!(c.stats.stats.iter().all(|s| s.id != 12));
    let codes: Vec<String> = c.items.player.iter().map(|i| i.item.code_str()).collect();
    assert_eq!(codes, ["hp1", "r01", "gld", "ass", "cm1", "hax"]);
    assert!(c.records().iter().all(|(_, i)| i.d2r.is_empty()));
    let axe = &c.items.player[5].item;
    assert_eq!((axe.name.as_ref(), axe.flags & PERSONALIZED), (None, 0));
    assert!(axe.ext.as_ref().unwrap().lists.iter().all(|l| l.iter().all(|s| s.id != 83)));
    assert_eq!(c.items.player[4].item.flags & (CHRONICLE | CHRONICLE_COMPACT), 0);
    assert_eq!(c.items.mercenary.as_ref().map(|m| m.as_ref().map(Vec::len)), Some(Some(1)));
    assert_eq!((c.quests.clone(), c.waypoints.clone(), c.intro.clone(), c.skills.clone()), (m.quests, m.waypoints, m.intro, m.skills));
    classic_round_trip(c, &classic);

    // A converted character converts to itself with nothing to report.
    let again = to_classic(c, &classic, &rows, Policy::Refuse).unwrap();
    assert_eq!((&again.character, again.report.losses.len()), (c, 0));
}

#[test]
fn a_warlock_save_and_an_unknown_hireling_are_losses() {
    let (t, classic) = (tables(), classic_tables());
    let m = model::read(&rich_save(3), &t).unwrap();
    let conv = to_classic(&m, &classic, &Rows { hirelings: vec![] }, Policy::Drop).unwrap();
    let first = &conv.report.losses[0];
    assert_eq!(first.kind, LossKind::Header);
    assert!(first.what.starts_with("game version 3"), "{first}");
    let merc: Vec<_> = conv.report.losses.iter().filter(|l| l.kind == LossKind::Mercenary).collect();
    assert_eq!(merc.len(), 1);
    assert_eq!(merc[0].what, "hireling id 0 and its 1 item record(s)");
    assert!(conv.report.notes.iter().any(|n| n.contains("demon section")), "{}", conv.report);
    let c = &conv.character;
    assert!(c.header.expansion);
    assert!(!c.header.merc.is_hired());
    assert_eq!(c.items.mercenary, Some(None));
    classic_round_trip(c, &classic);
}

#[test]
fn classic_conversion_never_discards_a_bound_demon() {
    let t = tables();
    let mut m = model::read(&rich_save(3), &t).unwrap();
    let rows = Rows { hirelings: vec![0] };
    for (present, payload) in [(1, true), (1, false), (0, true)] {
        let section = m.d2r.as_mut().unwrap().demon.as_mut().unwrap();
        section.present = present;
        section.demon = payload.then(Default::default);
        for policy in [Policy::Refuse, Policy::Drop] {
            assert!(matches!(to_classic(&m, &t, &rows, policy), Err(ConvertError::Impossible(_))));
        }
    }
}

#[test]
fn writes_that_cross_formats_are_clear_errors() {
    let t = tables();
    let m = model::read(&rich_save(2), &t).unwrap();
    assert_eq!(model::write(&m, SaveFormat::Classic, &t), Err(SaveError::NeedsConversion));
    assert_eq!(model::write(&m, SaveFormat::D2r(104), &t), Err(SaveError::VersionChange { from: 105, to: 104 }));
    let classic = to_classic(&m, &classic_tables(), &Rows { hirelings: vec![0] }, Policy::Drop).unwrap().character;
    assert_eq!(model::write(&classic, SaveFormat::D2r(105), &t), Err(SaveError::NoD2rData));
    assert!(SaveError::NoD2rData.to_string().contains("D2R"));

    // A name the classic format has no room for.
    let mut long = m.clone();
    long.header.name = b"SixteenCharsLong".to_vec();
    let e = to_classic(&long, &classic_tables(), &Rows { hirelings: vec![0] }, Policy::Drop).unwrap_err();
    assert!(matches!(e, ConvertError::Impossible(_)), "{e}");

    // A shared stash is no character save.
    let mut stash = vec![0x55, 0xAA, 0x55, 0xAA];
    stash.extend(2u32.to_le_bytes());
    stash.extend(105u32.to_le_bytes());
    stash.resize(64, 0);
    assert_eq!(SaveFormat::detect(&stash), Err(FormatError::SharedStash));
    let e = model::read(&stash, &t).unwrap_err();
    assert_eq!(e, SaveError::Format(FormatError::SharedStash));
    assert!(e.to_string().contains(".d2i"), "{e}");

    // A damaged D2R save.
    let mut bad = rich_save(2);
    bad[0x200] ^= 1;
    assert!(matches!(model::read(&bad, &t), Err(SaveError::D2r(D2rError::Checksum { .. }))));
}

// ---------------------------------------------------------------- real saves

/// The classic tables from the archives of a game directory.
struct Classic {
    tables: TxtSaveTables,
    counts: HashMap<&'static str, u32>,
    runewords: HashSet<u32>,
    skills: HashSet<u32>,
    hirelings: HashSet<u32>,
}

impl ClassicRows for Classic {
    fn has(&self, row: Row, index: u32) -> bool {
        let n = |k: &str| self.counts[k];
        match row {
            // Affix ids count from 1; 0 is no affix.
            Row::MagicPrefix => index <= n("magicprefix"),
            Row::MagicSuffix => index <= n("magicsuffix"),
            Row::AutoAffix => index <= n("automagic"),
            // Name 0 is none, then the suffix names, then the prefix names.
            Row::RareName => index <= n("raresuffix") + n("rareprefix"),
            Row::UniqueItem => index < n("uniqueitems"),
            Row::SetItem => index < n("setitems"),
            Row::Monster => index < n("monstats"),
            Row::Runeword => self.runewords.contains(&index),
            Row::Skill => self.skills.contains(&index),
            Row::Hireling => self.hirelings.contains(&index),
        }
    }
}

/// The string ids of the keys of a string table file, numbered from `base`.
fn string_ids(data: &[u8], base: u32, out: &mut HashMap<String, u32>) {
    if data.len() < 21 {
        return;
    }
    let n = usize::from(u16::from_le_bytes([data[2], data[3]]));
    let nodes = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let at = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap()) as usize;
    let cstr = |o: usize| {
        let rest = &data[o.min(data.len())..];
        String::from_utf8_lossy(&rest[..rest.iter().position(|&b| b == 0).unwrap_or(rest.len())]).into_owned()
    };
    for i in 0..n {
        let node = usize::from(u16::from_le_bytes([data[21 + i * 2], data[22 + i * 2]]));
        let h = 21 + n * 2 + node * 17;
        if node >= nodes || h + 17 > data.len() || data[h] == 0 {
            continue;
        }
        out.insert(cstr(at(h + 7)), base + i as u32);
    }
}

fn classic(game: &Path) -> Classic {
    let set = ArchiveSet::open_dir(game).unwrap();
    let read = |name: &str| {
        let path = format!("data\\global\\excel\\{name}");
        let (_, data) = set.read(&path).unwrap().unwrap_or_else(|| panic!("{path} is not in the archives"));
        Table::parse(name, &data)
    };
    let items = ITEM_TABLES.map(read);
    let tables = TxtSaveTables::from_tables(&read("itemstatcost.txt"), &read("itemtypes.txt"), [&items[0], &items[1], &items[2]]);
    let mut counts = HashMap::new();
    for name in ["magicprefix", "magicsuffix", "automagic", "uniqueitems", "setitems", "monstats"] {
        counts.insert(name, read(&format!("{name}.txt")).records().len() as u32);
    }
    for name in ["raresuffix", "rareprefix"] {
        let t = read(&format!("{name}.txt"));
        counts.insert(name, t.records().iter().filter(|r| !t.get(r, "name").is_empty()).count() as u32);
    }
    let mut strings = HashMap::new();
    for (file, base) in [("string.tbl", 0), ("expansionstring.tbl", 20000), ("patchstring.tbl", 10000)] {
        if let Some((_, data)) = set.read(&format!("data\\local\\lng\\eng\\{file}")).unwrap() {
            string_ids(&data, base, &mut strings);
        }
    }
    let runes = read("runes.txt");
    let runewords = runes.records().iter().filter_map(|r| strings.get(runes.get(r, "Name")).copied()).collect();
    let ids = |name: &str, column: &str| -> HashSet<u32> {
        let t = read(name);
        t.rows.iter().filter_map(|r| t.get(r, column).trim().parse().ok()).collect()
    };
    Classic { tables, counts, runewords, skills: ids("skills.txt", "Id"), hirelings: ids("hireling.txt", "Id") }
}

fn saves(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("d2s")))
        .collect();
    files.sort();
    files
}

/// The automatic affix ids of a character's items.
fn auto_affixes(c: &model::Character) -> Vec<u32> {
    c.records().iter().filter_map(|(_, i)| i.item.ext.as_ref().and_then(|e| e.auto_affix)).collect()
}

fn game_dir() -> Option<PathBuf> {
    env_dir("D2_PROTO_GAME_DIR").or_else(|| env_dir("D2_SERVER_TEST_DATA"))
}

#[test]
fn real_classic_saves_round_trip_through_the_model() {
    let (Some(dir), Some(game)) = (env_dir("D2_PROTO_SAVE_DIR"), game_dir()) else {
        eprintln!("skipped: D2_PROTO_SAVE_DIR and D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) are not both set");
        return;
    };
    let classic = classic(&game);
    let mut checked = 0;
    let mut auto = std::collections::BTreeSet::new();
    for path in saves(&dir) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        if SaveFormat::detect(&bytes) != Ok(SaveFormat::Classic) {
            continue;
        }
        let m = model::read(&bytes, &classic.tables).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(model::write(&m, SaveFormat::Classic, &classic.tables).unwrap(), bytes, "{name}");
        let same = to_classic(&m, &classic.tables, &classic, Policy::Refuse).unwrap();
        assert_eq!((&same.character, same.report.losses.len()), (&m, 0), "{name}");
        eprintln!("{name}: level {} class {} {} item records", m.header.level, m.header.class, m.records().len());
        auto.extend(auto_affixes(&m));
        checked += 1;
    }
    eprintln!("{checked} classic saves read and written byte for byte through the model; automatic affixes {auto:?}");
    assert!(checked > 0, "no classic .d2s in {}", dir.display());
}

#[test]
fn real_d2r_saves_round_trip_and_convert_to_classic() {
    let (Some(dir), Some(game)) = (env_dir("D2_PROTO_D2R_SAVE_DIR"), game_dir()) else {
        eprintln!("skipped: D2_PROTO_D2R_SAVE_DIR and D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) are not both set");
        return;
    };
    let tables_dir = env_dir("D2_PROTO_D2R_TABLES")
        .or_else(|| env_dir("D2_SERVER_TEST_DATA_D2R").map(|d| d.join("data").join("global").join("excel")))
        .expect("D2_PROTO_D2R_TABLES or D2_SERVER_TEST_DATA_D2R");
    let installed = TxtSaveTables::load(&tables_dir).unwrap();
    let by_version = env_dir("D2_PROTO_D2R_VERSION_TABLES");
    let mut versioned: HashMap<u32, Option<TxtSaveTables>> = HashMap::new();
    let classic = classic(&game);
    let (mut converted, mut refused, mut clean) = (0, 0, 0);
    let mut kinds: HashMap<String, usize> = HashMap::new();
    let mut auto = std::collections::BTreeSet::new();
    for path in saves(&dir) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        let Ok(SaveFormat::D2r(version)) = SaveFormat::detect(&bytes) else { continue };
        let t = match &by_version {
            Some(dir) if version != d2_save::d2r::LAST_VERSION => versioned
                .entry(version)
                .or_insert_with(|| Some(dir.join(version.to_string())).filter(|d| d.is_dir()).map(|d| TxtSaveTables::load(&d).unwrap()))
                .as_ref()
                .unwrap_or(&installed),
            _ => &installed,
        };
        let m = match model::read(&bytes, t) {
            Ok(m) => m,
            Err(SaveError::D2r(D2rError::Unsupported(u))) => {
                refused += 1;
                eprintln!("{name}: refused: {u}");
                continue;
            }
            Err(e) => panic!("{name}: {e}"),
        };
        assert_eq!(model::write(&m, SaveFormat::D2r(version), t).unwrap(), bytes, "{name}");
        auto.extend(auto_affixes(&m));

        let conv = to_classic(&m, &classic.tables, &classic, Policy::Drop).unwrap_or_else(|e| panic!("{name}: {e}"));
        match to_classic(&m, &classic.tables, &classic, Policy::Refuse) {
            Ok(c) => {
                assert!(conv.report.losses.is_empty(), "{name}");
                assert_eq!(c, conv, "{name}");
                clean += 1;
            }
            Err(e) => assert_eq!(e, ConvertError::Refused(conv.report.clone()), "{name}"),
        }
        classic_round_trip(&conv.character, &classic.tables);
        let kept = conv.character.records().len();
        eprintln!(
            "{name}: v{version} game version {}: {kept} of {} item records kept, {} loss(es), {} note(s)",
            m.d2r.as_ref().unwrap().game_version(),
            m.records().len(),
            conv.report.losses.len(),
            conv.report.notes.len()
        );
        for l in &conv.report.losses {
            eprintln!("  loss: {l}");
            *kinds.entry(format!("{:?}", l.kind)).or_default() += 1;
        }
        converted += 1;
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort();
    eprintln!("{converted} D2R saves converted ({clean} without losses), {refused} refused; losses by kind: {kinds:?}; automatic affixes {auto:?}");
    assert!(converted > 0, "no D2R .d2s in {}", dir.display());
}
