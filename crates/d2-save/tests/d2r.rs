//! D2R saves (versions 97 to 105): synthetic items and saves written bit by bit from the documented layout, and
//! the real saves of a directory.
//!
//! Real saves: every `.d2s` in `D2_PROTO_D2R_SAVE_DIR`, read with the tables in `D2_PROTO_D2R_TABLES` (a directory
//! of .txt tables) or `D2_SERVER_TEST_DATA_D2R` (`data/global/excel` under it); skipped when unset. Item save
//! widths differ between versions, so a save is read with the tables of its version when
//! `D2_PROTO_D2R_VERSION_TABLES` has them (a directory of version-numbered table directories). Every save of
//! the last version must read with the installed tables. No save or game data is committed.

mod common;

use std::path::PathBuf;

use common::*;
use d2_bits::{ErrorKind, Writer};
use d2_items::layout::d2r_item::{self, ChronicleEntry, CompleteRestPersonalName, CompleteRestStats, D2rItem, EarName};
use d2_save::d2r::{D2rError, D2rSave, ItemPlace, SaveFormat, Unsupported, game_version};
use d2_tables::txt_tables::TxtSaveTables;

/// Decodes `bytes` as an item of `version`, checks it ends on the last byte and encodes back to the same bytes.
fn round_trip(bytes: &[u8], version: u32) -> D2rItem {
    let t = tables();
    let p = d2r_item::Params { version: i64::from(version) };
    let item = D2rItem::decode(bytes, &p, &t).unwrap_or_else(|e| panic!("v{version}: {e}"));
    assert!(item.trailing.is_empty(), "v{version}: {} bytes after the item", item.trailing.len());
    assert_eq!(item.encode(&t).unwrap(), bytes, "v{version}: re-encode");
    item
}

#[test]
fn compact_items_by_version() {
    for version in 97..=105 {
        // A potion: no stack size in any version, the presence bit from 102.
        let mut bits = Bits::stored(IDENTIFIED | COMPACT, 3, 1).code(b"hp1 ").realm(None);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let compact = item.compact.as_ref().unwrap();
        assert_eq!(compact.coded.as_ref().unwrap().code, u32::from_le_bytes(*b"hp1 "));
        assert_eq!((item.format_high, item.format), (true, 2));
        assert_eq!(item.stored.as_ref().map(|s| (s.x, s.y, s.page)), Some((3, 1, 1)));
        assert_eq!(compact.stack_size, None);
        assert_eq!(compact.stash_stack.as_ref().map(|s| s.present), (version >= 102).then_some(false));

        // A rune: the stack size byte in 100 and 101 (base row column), behind a presence bit from 102.
        let mut bits = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"r01 ").realm(None);
        if (100..=101).contains(&version) {
            bits = bits.b(40, 8);
        } else if version >= 102 {
            bits = bits.b(1, 1).b(40, 8);
        }
        let item = round_trip(&bits.bytes(), version);
        let compact = item.compact.as_ref().unwrap();
        let stack = compact.stack_size.or(compact.stash_stack.as_ref().and_then(|s| s.size));
        assert_eq!(stack, (version >= 100).then_some(40), "v{version}");

        // Gold: the amount and the player-gold bit.
        let mut bits = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"gld ").b(1, 1).b(123_456, 32).b(1, 1).realm(None);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let gold = item.compact.as_ref().unwrap().coded.as_ref().unwrap().gold.as_ref().unwrap();
        assert_eq!((gold.big, gold.amount, gold.player_gold), (true, 123_456, true));

        // A quest item with its difficulty.
        let mut bits = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"ass ").b(2, 2).realm(Some([1, 2, 3, 4]));
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let compact = item.compact.as_ref().unwrap();
        assert_eq!(compact.coded.as_ref().unwrap().quest_difficulty, Some(2));
        assert_eq!(compact.realm.data.as_deref(), Some(&[1, 2, 3, 4][..]));
    }
}

#[test]
fn ear_names_are_7_bits_up_to_97_and_8_bits_after() {
    for version in [97, 98, 105] {
        let width = if version > 97 { 8 } else { 7 };
        let mut bits = Bits::stored(IDENTIFIED | COMPACT | EAR, 0, 0).b(4, 3).b(99, 7).name(b"Tester", width).realm(None);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let ear = item.compact.as_ref().unwrap().ear.as_ref().unwrap();
        let chars = match &ear.name {
            EarName::Name7(n) => (7, n.chars.clone()),
            EarName::Name8(n) => (8, n.chars.clone()),
            EarName::NoCase => panic!("no ear name"),
        };
        assert_eq!((ear.class, ear.level), (4, 99));
        assert_eq!(chars, (width, b"Tester\0".to_vec()), "v{version}");
    }
    // An 8-bit character survives only in the 8-bit form.
    let bits = Bits::stored(IDENTIFIED | COMPACT | EAR, 0, 0).b(1, 3).b(1, 7).name("Zoë".as_bytes(), 8).realm(None).b(0, 1);
    round_trip(&bits.bytes(), 105);
}

#[test]
fn complete_armor_quantity_and_tail_by_version() {
    for version in 97..=105 {
        // Magic quilted armor with 2 sockets: armor class, durability, (105: no quantity), sockets, one stat list.
        let mut bits = complete(IDENTIFIED | SOCKETED, b"qui ", 1, 4, |b| b.b(12, 11).b(345, 11))
            .realm(None)
            .b(10 + 20, 11)
            .b(20, 8)
            .b(17, 9);
        if version >= 105 {
            bits = bits.b(0, 1);
        }
        bits = bits.b(2, 4).b(0, 9).b(32 + 5, 8).b(17, 9).b(30, 9).b(30, 9).b(83, 9).b(1, 3).b(2, 3).b(511, 9);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let rest = &item.complete.as_ref().unwrap().rest;
        assert_eq!((rest.n_socketed, rest.seed, rest.ilvl, rest.quality), (1, 0xDEAD_BEEF, 85, 4));
        assert_eq!((rest.armor_class, rest.sockets), (Some(30), Some(2)));
        assert_eq!(rest.durability.as_ref().map(|d| (d.max, d.current)), Some((20, Some(17))));
        assert_eq!(rest.quantity, None);
        assert_eq!(rest.counted.as_ref().map(|c| c.present), (version >= 105).then_some(false));
        let CompleteRestStats::PlainStatLists(lists) = &rest.stats else { panic!("plain stat lists") };
        let ids: Vec<u16> = lists.base.stats.iter().map(|s| s.id).collect();
        assert_eq!(ids, [0, 17, 83, 511]);
        assert_eq!(lists.base.stats[1].value2, Some(30));
        assert_eq!(lists.base.stats[2].param, Some(1));

        // A stack of javelins: 9-bit quantity up to 104, presence bit and quantity from 105.
        let mut bits = complete(IDENTIFIED, b"jav ", 0, 2, |b| b).realm(None).b(0, 8);
        bits = if version >= 105 { bits.b(1, 1).b(60, 9) } else { bits.b(60, 9) };
        bits = bits.b(511, 9);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let rest = &item.complete.as_ref().unwrap().rest;
        let quantity = rest.quantity.or(rest.counted.as_ref().and_then(|c| c.quantity));
        assert_eq!(quantity, Some(60), "v{version}");
        assert_eq!(rest.durability.as_ref().map(|d| (d.max, d.current)), Some((0, None)));

        // A tome: normal quality with its scroll type, stackable.
        let mut bits = complete(IDENTIFIED, b"tbk ", 0, 2, |b| b.b(1, 5)).realm(None);
        bits = if version >= 105 { bits.b(1, 1).b(20, 9) } else { bits.b(20, 9) };
        bits = bits.b(511, 9);
        if version >= 102 {
            bits = bits.b(1, 1).b(3, 8);
        }
        let item = round_trip(&bits.bytes(), version);
        let rest = &item.complete.as_ref().unwrap().rest;
        assert_eq!(rest.stash_stack.as_ref().and_then(|s| s.size), (version >= 102).then_some(3));
    }
}

#[test]
fn personal_names_and_chronicles() {
    for version in [97, 99, 100, 101, 102, 105] {
        let width = if version > 97 { 8 } else { 7 };
        // A personalized hand axe.
        let mut bits =
            complete(IDENTIFIED | PERSONALIZED, b"hax ", 0, 3, |b| b.b(0, 3)).name(b"Owner", width).realm(None).b(5, 8).b(5, 9);
        if version >= 105 {
            bits = bits.b(0, 1);
        }
        bits = bits.b(511, 9);
        if version >= 102 {
            bits = bits.b(0, 1);
        }
        let item = round_trip(&bits.bytes(), version);
        let name = match item.complete.as_ref().unwrap().rest.personal_name.as_ref().unwrap() {
            CompleteRestPersonalName::Name7(n) => n.chars.clone(),
            CompleteRestPersonalName::Name8(n) => n.chars.clone(),
            CompleteRestPersonalName::NoCase => panic!("no name"),
        };
        assert_eq!(name, b"Owner\0");
    }
    for version in 100..=105 {
        // A charm dropped with a chronicle: a full entry of two recipients, then a compact entry.
        for compact in [false, true] {
            let flags = IDENTIFIED | CHRONICLE | if compact { CHRONICLE_COMPACT } else { 0 };
            let mut bits = complete(flags, b"cm1 ", 0, 2, |b| b.b(1, 1).b(7, 11)).realm(None);
            if version >= 105 {
                bits = bits.b(0, 1);
            }
            bits = bits.b(511, 9).b(4321, 16);
            bits = if compact { bits.b(0x0102_0304_0506_0708, 64) } else { bits.b(29_000_000, 32).b(2, 4).b(11, 64).b(u64::MAX, 64) };
            if version >= 102 {
                bits = bits.b(0, 1);
            }
            let item = round_trip(&bits.bytes(), version);
            let chronicle = item.complete.as_ref().unwrap().rest.chronicle.as_ref().unwrap();
            assert_eq!(chronicle.source, 4321);
            match &chronicle.entry {
                ChronicleEntry::ChronicleFull(f) => {
                    assert!(!compact);
                    assert_eq!((f.time, f.count, f.recipients.as_slice()), (29_000_000, 2, &[11, u64::MAX][..]));
                }
                ChronicleEntry::ChronicleCompact(c) => {
                    assert!(compact);
                    assert_eq!(c.recipient, 0x0102_0304_0506_0708);
                }
                ChronicleEntry::NoCase => panic!("no chronicle entry"),
            }
        }
    }
    // Before version 100 the chronicle flag has no data.
    let bits = complete(IDENTIFIED | CHRONICLE, b"cm1 ", 0, 2, |b| b.b(0, 1).b(7, 11)).realm(None).b(511, 9);
    assert!(round_trip(&bits.bytes(), 99).complete.unwrap().rest.chronicle.is_none());
    // More than eight recipients is no chronicle.
    let bits = complete(IDENTIFIED | CHRONICLE, b"cm1 ", 0, 2, |b| b.b(0, 1).b(7, 11))
        .realm(None)
        .b(0, 1)
        .b(511, 9)
        .b(1, 16)
        .b(0, 32)
        .b(9, 4);
    let e = D2rItem::decode(&bits.bytes(), &d2r_item::Params { version: 105 }, &tables()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
}

#[test]
fn an_unknown_code_is_a_table_error() {
    let bits = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"zz1 ").realm(None).b(0, 1);
    let e = D2rItem::decode(&bits.bytes(), &d2r_item::Params { version: 105 }, &tables()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Table);
}


#[test]
fn saves_of_every_version_round_trip() {
    let t = tables();
    for version in 97..=105 {
        for (game_version, status, merc_seed) in [(1, 0, 0), (2, 0x20, 77), (3, 0x20, 0)] {
            let c = Character { version, class: 1, game_version, status, merc_seed, name: "Sorc" };
            let mut socketed = armor_with_rune(version);
            let armor = socketed.remove(0);
            let player = [potion(version), [armor, socketed.remove(0)].concat()];
            let bytes = save(&c, &player, &[potion(version)]);
            assert_eq!(SaveFormat::detect(&bytes), Ok(SaveFormat::D2r(version)));
            let s = D2rSave::parse(&bytes, &t).unwrap_or_else(|e| panic!("v{version} gv{game_version}: {e}"));
            assert_eq!(s.encode(&t).unwrap(), bytes, "v{version} gv{game_version}");
            assert_eq!((s.version(), s.name(), s.class(), s.level()), (version, "Sorc".to_string(), 1, 42));
            assert_eq!(s.game_version(), game_version);
            assert_eq!(s.expansion(), game_version > 1);
            assert_eq!(s.has_mercenary(), merc_seed != 0);
            let places: Vec<ItemPlace> = s.records().iter().map(|(p, _)| *p).collect();
            let mut want = vec![ItemPlace::Player, ItemPlace::Player];
            if game_version == 2 {
                want.push(ItemPlace::Mercenary);
            }
            assert_eq!(places, want, "v{version} gv{game_version}");
            assert_eq!(s.records()[1].1.socketed.len(), 1);
            let demon = s.items.tail.as_ref().and_then(|t| t.demon.as_ref());
            assert_eq!(demon.is_some(), version >= 103 && game_version == game_version::WARLOCK);
            assert!(s.items.trailing.is_empty());
        }
    }
}

#[test]
fn bad_saves_are_clear_errors() {
    let t = tables();
    let c = Character { version: 105, class: 1, game_version: 3, status: 0, merc_seed: 0, name: "Sorc" };
    let good = save(&c, &[potion(105)], &[]);

    let mut bytes = good.clone();
    bytes[0x200] ^= 1;
    assert!(matches!(D2rSave::parse(&bytes, &t), Err(D2rError::Checksum { .. })));

    let mut bytes = good.clone();
    bytes.push(0);
    assert!(matches!(D2rSave::parse(&bytes, &t), Err(D2rError::Size { .. })));

    let mut bytes = good.clone();
    bytes[4] = 106;
    assert!(matches!(D2rSave::parse(&bytes, &t), Err(D2rError::Format(_))));

    let warlock = Character { class: 7, ..c };
    let bytes = save(&warlock, &[], &[]);
    let e = D2rSave::parse(&bytes, &t).unwrap_err();
    assert_eq!(e, D2rError::Unsupported(Unsupported::Class(7)));
    assert!(e.to_string().contains("Warlock"));

    // A bound demon.
    let mut bytes = save(&Character { class: 1, ..warlock }, &[], &[]);
    let at = bytes.len() - 2;
    bytes[at] = 1;
    bytes.extend(0u16.to_le_bytes());
    bytes.extend([0; 90]);
    seal(&mut bytes);
    assert_eq!(D2rSave::parse(&bytes, &t).unwrap_err(), D2rError::Unsupported(Unsupported::Demon));
    let s = D2rSave::parse_unchecked(&bytes, &t).unwrap();
    assert_eq!(s.encode(&t).unwrap(), bytes);

    // An item the tables do not have.
    let unknown = Bits::stored(IDENTIFIED | COMPACT, 0, 0).code(b"zz1 ").realm(None).b(0, 1).bytes();
    let bytes = save(&Character { class: 1, ..warlock }, &[unknown], &[]);
    let e = D2rSave::parse(&bytes, &t).unwrap_err();
    assert!(matches!(e, D2rError::NotInTables { section: "items", .. }), "{e}");

    // A classic save is not a D2R save.
    let mut classic = good;
    classic[4] = 96;
    assert_eq!(D2rSave::parse(&classic, &t).unwrap_err(), D2rError::Classic);
    assert_eq!(SaveFormat::detect(&classic), Ok(SaveFormat::Classic));
}


fn native_character(class: u8, game_version: u8) -> Character {
    Character { version: 105, class, game_version, status: 0, merc_seed: 0, name: "Native" }
}

/// A bound demon with a 32-bit stat, nonzero padding bits and an opaque monster record.
fn bound_demon(class: u8, stat: u16) -> Vec<u8> {
    let mut bytes = save(&native_character(class, 3), &[], &[]);
    let flag = bytes.len() - 2;
    bytes[flag] = 1;
    let mut stats = Writer::default();
    stats.bytes(b"gf");
    stats.bits(u64::from(stat), 9);
    stats.bits(0xffed_cba9, 32);
    stats.bits(511, 9);
    stats.bits(0x35, 6);
    let stats = stats.finish();
    bytes.extend((stats.len() as u16).to_le_bytes());
    bytes.extend(0u8..90);
    bytes.extend(stats);
    seal(&mut bytes);
    bytes
}

#[test]
fn native_classes_and_editions_round_trip() {
    let t = tables();
    for (game_version, last_class) in [(1, 4), (2, 6), (3, 7)] {
        for class in 0..=last_class {
            let mut c = native_character(class, game_version);
            if game_version > 1 {
                c.merc_seed = 42;
            }
            let bytes = save(&c, &[armor_with_rune(105).concat()], &[potion(105)]);
            let s = D2rSave::parse_native(&bytes, &t).unwrap();
            assert_eq!((s.class(), s.game_version(), s.expansion()), (class, game_version, game_version > 1));
            assert_eq!(s.encode_native(&t).unwrap(), bytes);
        }
    }
}

#[test]
fn native_bound_demon_round_trips_only_by_opt_in() {
    let t = tables();
    let mut bytes = bound_demon(7, 0);
    bytes.extend([0x12, 0x34, 0x56]);
    seal(&mut bytes);
    let mut s = D2rSave::parse_native(&bytes, &t).unwrap();
    let demon = s.items.tail.as_ref().unwrap().demon.as_ref().unwrap().demon.as_ref().unwrap();
    assert_eq!(demon.record, (0u8..90).collect::<Vec<_>>());
    assert_eq!(demon.stats_size, 9);
    assert_eq!(s.items.trailing, [0x12, 0x34, 0x56]);
    assert_eq!(s.encode_native(&t).unwrap(), bytes);
    let refused = D2rError::Unsupported(Unsupported::Class(7));
    assert_eq!(D2rSave::parse(&bytes, &t).unwrap_err(), refused);
    assert_eq!(D2rSave::parse_unchecked(&bytes, &t).unwrap_err(), refused);
    assert_eq!(s.encode(&t).unwrap_err(), refused);
    assert!(d2_save::character::read(&bytes, &t).is_err());

    s.skills.ranks[0] = 1;
    s.items.trailing.push(0x78);
    let edited = s.encode_native(&t).unwrap();
    let read = D2rSave::parse_native(&edited, &t).unwrap();
    assert_eq!(read.skills.ranks[0], 1);
    assert_eq!(read.items, s.items);
}

#[test]
fn native_refuses_incompatible_headers_and_content() {
    let t = tables();
    for (class, game) in [(5, 1), (7, 1), (7, 2), (8, 3), (0, 0), (0, 4)] {
        let bytes = save(&native_character(class, game), &[], &[]);
        assert!(D2rSave::parse_native(&bytes, &t).is_err(), "class {class}, game {game}");
    }
    let old = save(&Character { version: 104, ..native_character(1, 2) }, &[], &[]);
    assert!(D2rSave::parse_native(&old, &t).is_err());
    assert!(D2rSave::parse(&old, &t).unwrap().encode_native(&t).is_err());
    let wrong_class = bound_demon(1, 0);
    for result in [D2rSave::parse_native(&wrong_class, &t), D2rSave::parse(&wrong_class, &t)] {
        assert_eq!(result.unwrap_err(), D2rError::Unsupported(Unsupported::Demon));
    }
    let mut wrong_game = save(&native_character(1, 3), &[], &[]);
    wrong_game[0xf8] = 2;
    seal(&mut wrong_game);
    assert!(D2rSave::parse_native(&wrong_game, &t).is_err());
    assert!(matches!(
        D2rSave::parse_native(&bound_demon(7, 510), &t),
        Err(D2rError::NotInTables { section: "demon stats", .. })
    ));
}

#[test]
fn native_refuses_damaged_sections_even_with_a_valid_checksum() {
    let t = tables();
    let good = bound_demon(7, 0);
    let start = save(&native_character(7, 3), &[], &[]).len() - 6;
    for end in start..good.len() {
        let mut bytes = good[..end].to_vec();
        seal(&mut bytes);
        assert!(D2rSave::parse_native(&bytes, &t).is_err(), "truncated at {end}");
    }
    // Section version, marker, presence flag, stat length, stat marker and terminator.
    for (pos, value) in [(0, 2), (2, 0), (4, 0), (4, 2), (6, 8), (98, 0), (106, 0)] {
        let mut bytes = good.clone();
        bytes[start + pos] = value;
        seal(&mut bytes);
        assert!(D2rSave::parse_native(&bytes, &t).is_err(), "demon byte {pos}");
    }
    let mut bytes = good;
    bytes[0x200] ^= 1;
    assert!(matches!(D2rSave::parse_native(&bytes, &t), Err(D2rError::Checksum { .. })));
    bytes.push(0);
    assert!(matches!(D2rSave::parse_native(&bytes, &t), Err(D2rError::Size { .. })));
}

#[test]
fn native_rejects_inconsistent_edits() {
    let t = tables();
    let s = D2rSave::parse_native(&bound_demon(7, 0), &t).unwrap();
    let mut changed = s.clone();
    changed.head.header.class = 1;
    assert!(changed.encode_native(&t).is_err());
    let mut changed = s.clone();
    changed.items.tail.as_mut().unwrap().demon = None;
    assert!(changed.encode_native(&t).is_err());
    let mut changed = s.clone();
    changed.items.tail.as_mut().unwrap().demon.as_mut().unwrap().present = 0;
    assert!(changed.encode_native(&t).is_err());
    let mut changed = s;
    let section = changed.items.tail.as_mut().unwrap().demon.as_mut().unwrap();
    section.demon.as_mut().unwrap().record.pop();
    assert!(changed.encode_native(&t).is_err());
}

#[test]
fn real_saves_round_trip() {
    let Some(saves) = env_dir("D2_PROTO_D2R_SAVE_DIR") else {
        eprintln!("D2_PROTO_D2R_SAVE_DIR unset: skipped");
        return;
    };
    let tables_dir = env_dir("D2_PROTO_D2R_TABLES")
        .or_else(|| env_dir("D2_SERVER_TEST_DATA_D2R").map(|d| d.join("data").join("global").join("excel")))
        .expect("D2_PROTO_D2R_TABLES or D2_SERVER_TEST_DATA_D2R");
    let installed = TxtSaveTables::load(&tables_dir).unwrap();
    let by_version = env_dir("D2_PROTO_D2R_VERSION_TABLES");
    let mut versioned: std::collections::HashMap<u32, Option<TxtSaveTables>> = Default::default();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&saves)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("d2s")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .d2s in {}", saves.display());
    let (mut read, mut refused, mut classic, mut native) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(path).unwrap();
        match SaveFormat::detect(&bytes) {
            Ok(SaveFormat::Classic) => {
                classic += 1;
                continue;
            }
            Ok(SaveFormat::D2r(v)) => {
                if let (true, Some(dir)) = (v != d2_save::d2r::LAST_VERSION, &by_version) {
                    versioned
                        .entry(v)
                        .or_insert_with(|| Some(dir.join(v.to_string())).filter(|d| d.is_dir()).map(|d| TxtSaveTables::load(&d).unwrap()));
                }
            }
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        }
        let version = SaveFormat::detect(&bytes).unwrap().version();
        let (t, which) = match versioned.get(&version) {
            Some(Some(t)) => (t, format!("version {version} tables")),
            _ => (&installed, "installed tables".to_string()),
        };
        if version == 105 {
            match D2rSave::parse_native(&bytes, t).and_then(|s| s.encode_native(t)) {
                Ok(again) if again == bytes => native += 1,
                Ok(_) => failures.push(format!("{name} ({which}): native re-encode differs")),
                Err(e) => failures.push(format!("{name} ({which}): native round trip: {e}")),
            }
        }
        match D2rSave::parse(&bytes, t) {
            Ok(s) => {
                let items = s.records().len();
                match s.encode(t) {
                    Ok(again) if again == bytes => {
                        read += 1;
                        eprintln!(
                            "{name} ({which}): v{} class {} level {} game version {} expansion {} items {items}",
                            s.version(),
                            s.class(),
                            s.level(),
                            s.game_version(),
                            s.expansion()
                        );
                    }
                    Ok(again) => {
                        let at = again.iter().zip(&bytes).position(|(a, b)| a != b).unwrap_or(again.len().min(bytes.len()));
                        failures.push(format!("{name}: re-encode differs at byte {at} ({} vs {} bytes)", again.len(), bytes.len()));
                    }
                    Err(e) => failures.push(format!("{name}: encode: {e}")),
                }
            }
            Err(D2rError::Unsupported(u)) => {
                refused += 1;
                eprintln!("{name}: refused: {u}");
            }
            Err(e) => failures.push(format!("{name} ({which}): {e}")),
        }
    }
    eprintln!("{read} default and {native} native byte-exact, {refused} default refusals, {classic} classic skipped");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(read > 0 || native > 0);
}
