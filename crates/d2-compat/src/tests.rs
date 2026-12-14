use std::collections::{HashMap, HashSet};

use super::*;

fn table(text: &str) -> TextTable {
    TextTable::parse(text.replace('|', "\t").as_bytes())
}

fn text(table: &TextTable) -> String {
    String::from_utf8(table.to_bytes())
        .unwrap()
        .replace('\t', "|")
}

fn count(report: &Report, finding: Finding) -> usize {
    report.counts().get(&finding).copied().unwrap_or(0)
}

const NO_STATS: StatRules = StatRules {
    count: 0,
    unused: &[],
    field_columns: &[],
    fields: &[],
};

const EMPTY: Rules = Rules {
    later: LaterContent {
        rows: &[],
        class: ("", "\u{0}"),
        item_types: &[],
        item_codes: &[],
        pet_types: &[],
    },
    stats: NO_STATS,
    functions: FunctionRules {
        columns: &[],
        ids: &[],
        redirects: &[],
    },
    cells: &[],
    positions: &[],
    added_columns: &[],
    renumbered: &[],
    legacy: LegacyRules {
        rows: &[],
        cells: &[],
        animations: &[],
        repeated_animations: &[],
    },
    layout: LayoutRules {
        renamed: &[],
        expansion_presets: 0..=0,
        later_columns: &[],
    },
    builds: &[1],
    balance: BalanceRules {
        gameplay: &[],
        display: &[],
        assets: &[],
        missing_strings: &[],
        animations: &[],
    },
    tables: &[],
    animations: &[],
    strings: StringRules {
        files: &[],
        language: "enUS",
    },
};

fn fit(
    name: &str,
    table: &mut TextTable,
    rules: &Rules,
    legacy_content: bool,
) -> (Result<(), Refusal>, Report) {
    let mut report = Report::default();
    let stats = StatFacts::default();
    let facts = Facts {
        stats: Some(&stats),
        ..Facts::default()
    };
    let result = fit_table(
        name,
        table,
        rules,
        Profile {
            legacy_content,
            balance_114: Balance::NONE,
        },
        &facts,
        &mut report,
    );
    (result, report)
}

#[test]
fn a_table_written_back_keeps_its_bytes() {
    let bytes = b"a\tb\r\n1\t 2 \n3\t4";
    let table = TextTable::parse(bytes);
    assert_eq!(table.to_bytes(), bytes);
    assert_eq!(table.len(), 2);
    assert_eq!(table.cell(0, 1), b"2");
    assert_eq!(table.column("B"), Some(1));
    assert_eq!(table.cell(5, 0), b"");
}

#[test]
fn cells_are_given_by_row_name_and_a_missing_name_refuses_the_table() {
    const CELLS: KeyedCells = &[(
        "skills",
        "skill",
        "Frenzy",
        &[("srvstfunc", ""), ("mana", "4")],
    )];
    const FIELDS: KeyedCells = &[("skills", "skill", "Bash", &[("mana", "3"), ("lvlmana", "")])];
    let rules = Rules {
        cells: &[
            CellGroup {
                finding: Finding::RestoredRow,
                cells: CELLS,
            },
            CellGroup {
                finding: Finding::ClassicField,
                cells: FIELDS,
            },
        ],
        ..EMPTY
    };
    let mut skills = table("skill|srvstfunc|mana|lvlmana\r\nFRENZY|9|1|\r\nBash|0|2|0\r\n");
    let (result, report) = fit("skills", &mut skills, &rules, false);
    result.unwrap();
    assert_eq!(
        text(&skills),
        "skill|srvstfunc|mana|lvlmana\r\nFRENZY||4|\r\nBash|0|3|\r\n"
    );
    assert_eq!(count(&report, Finding::RestoredRow), 1);
    // One note per field cell; an empty cell and 0 are the same number.
    assert_eq!(count(&report, Finding::ClassicField), 1);
    assert_eq!(
        report.notes()[0].detail,
        "srvstfunc 9 -> empty, mana 1 -> 4"
    );

    let mut renamed = table("skill|srvstfunc|mana\r\nWhirl|1|1\r\nBash|0|2\r\n");
    let (result, _) = fit("skills", &mut renamed, &rules, false);
    let Err(Refusal::MissingKeys(missing)) = result else {
        panic!("{result:?}")
    };
    assert_eq!(
        missing,
        [
            "skills: no row skill \"Frenzy\"",
            "skills row \"Bash\": no column \"lvlmana\""
        ]
    );
}

#[test]
fn later_content_is_dropped_by_range_class_item_type_code_and_pet_type() {
    const LATER_CELLS: KeyedCells = &[("itemtypes", "Code", "swor", &[("Equiv1", "mele")])];
    let rules = Rules {
        later: LaterContent {
            rows: &[("states", 2, 3)],
            class: ("new", "Newcomer"),
            item_types: &["newt"],
            item_codes: &["nw1"],
            pet_types: &["newpet"],
        },
        cells: &[CellGroup {
            finding: Finding::RestoredRow,
            cells: LATER_CELLS,
        }],
        ..EMPTY
    };
    let mut states = table("state\na\nb\nc\nd\ne\n");
    fit("states", &mut states, &rules, false).0.unwrap();
    assert_eq!(text(&states), "state\na\nb\ne\n");

    let mut skills = table("skill|charclass\nAttack|\nHex|new\n");
    fit("skills", &mut skills, &rules, false).0.unwrap();
    assert_eq!(skills.len(), 1);
    let mut charstats = table("class\nAmazon\nNewcomer\nNewcomer2\n");
    fit("charstats", &mut charstats, &rules, false).0.unwrap();
    assert_eq!(text(&charstats), "class\nAmazon\n");

    // A type equivalent to an added type is added content, unless a rule makes it classic.
    let itemtypes =
        table("Code|Equiv1|Equiv2\nmele||\nswor|newt|\nnewt||\nsub|newt|\nsubsub||sub\n");
    let later = later_item_types(&itemtypes, &rules);
    let later: HashSet<&[u8]> = later.iter().map(Vec::as_slice).collect();
    assert_eq!(later, HashSet::from([&b"newt"[..], b"sub", b"subsub"]));
    let types = later_item_types(&itemtypes, &rules);
    let mut weapons =
        table("code|type|type2\nswd|swor|\nbla|sub|\nnw1|mele|\nok|mele|subsub\nkept|mele|\n");
    let facts = Facts {
        later_item_types: Some(&types),
        stats: Some(&StatFacts::default()),
        ..Facts::default()
    };
    let mut report = Report::default();
    fit_table(
        "weapons",
        &mut weapons,
        &rules,
        Profile::WIRE,
        &facts,
        &mut report,
    )
    .unwrap();
    assert_eq!(text(&weapons), "code|type|type2\nswd|swor|\nkept|mele|\n");
    assert_eq!(count(&report, Finding::LaterContentRow), 3);
    // Without the item types the table is refused, not fitted halfway.
    assert!(matches!(
        fit("weapons", &mut table("code|type\n"), &rules, false).0,
        Err(Refusal::MissingKeys(_))
    ));

    let mut pets = table("pet type\nwolf\nnewpet\n");
    fit("pettype", &mut pets, &rules, false).0.unwrap();
    assert_eq!(pets.len(), 1);
}

const STAT_RULES: StatRules = StatRules {
    count: 5,
    unused: &[
        UnusedStats {
            ids: 1..=1,
            name_offset: 0,
            cells: &[("Save Bits", "14")],
        },
        UnusedStats {
            ids: 3..=3,
            name_offset: 1,
            cells: &[("Send Bits", "30")],
        },
    ],
    field_columns: &["Send Bits", "Save Bits"],
    fields: &[],
};

#[test]
fn the_stat_table_keeps_its_id_set_and_unused_field_widths() {
    let rules = Rules {
        stats: STAT_RULES,
        ..EMPTY
    };
    let later = "Stat|*ID|Send Bits|Save Bits|descfunc\r\nstrength|0|11|10|1\r\nnewstat|1|9|9|3\r\nenergy|2|11|10|1\r\nunused2|3|30||\r\nvitality|4|11|10|1\r\nlater|5|8|8|1\r\n";

    let mut stats = table(later);
    let (result, report) = fit("itemstatcost", &mut stats, &rules, false);
    result.unwrap();
    assert_eq!(
        text(&stats),
        "Stat|*ID|Send Bits|Save Bits|descfunc\r\nstrength|0|11|10|1\r\nnewstat|1||14|3\r\nenergy|2|11|10|1\r\nunused2|3|30||\r\nvitality|4|11|10|1\r\nlater|5|8|8|1\r\n"
    );
    // The added stat at an unused id and the stat past the count have no classic row.
    assert_eq!(count(&report, Finding::StatWithoutClassicRow), 2);
    assert_eq!(count(&report, Finding::ClassicField), 2);

    let mut stats = table(later);
    let (result, report) = fit("itemstatcost", &mut stats, &rules, true);
    result.unwrap();
    assert_eq!(
        text(&stats),
        "Stat|*ID|Send Bits|Save Bits|descfunc\r\nstrength|0|11|10|1\r\nunused1|1||14|\r\nenergy|2|11|10|1\r\nunused2|3|30||\r\nvitality|4|11|10|1\r\n"
    );
    assert_eq!(count(&report, Finding::NewContentRow), 2);
}

#[test]
#[allow(clippy::single_range_in_vec_init)]
fn function_ids_the_host_lacks_are_redirected_dropped_or_cleared() {
    const RULES: Rules = Rules {
        functions: FunctionRules {
            columns: &[
                (
                    "skills",
                    RowKey::Columns(&["skill"]),
                    &["srvdofunc", "cltdofunc", "unread"],
                ),
                ("itemstatcost", RowKey::Position("Stat"), &["descfunc"]),
                ("monstats", RowKey::Columns(&["Id"]), &["AI"]),
            ],
            ids: &[
                ("skills", "srvdofunc", Ids::Numbers(&[0..=3, 7..=7], &[])),
                ("skills", "cltdofunc", Ids::Numbers(&[0..=1], &["*2"])),
                ("itemstatcost", "descfunc", Ids::Numbers(&[0..=4], &[])),
                ("monstats", "AI", Ids::Rows("monai")),
            ],
            redirects: &[
                Redirect {
                    table: "skills",
                    keys: &["Swap"],
                    cells: &[("srvdofunc", "2"), ("param1", "5")],
                },
                Redirect {
                    table: "itemstatcost",
                    keys: &["hp", "mana"],
                    cells: &[("descfunc", "1")],
                },
            ],
        },
        ..EMPTY
    };
    let mut skills = table(
        "skill|srvdofunc|cltdofunc|unread|param1\nA|7||1|\nSwap|9|*2||\nGone|8|||\nBad|1|5||\n",
    );
    let (result, report) = fit("skills", &mut skills, &RULES, false);
    result.unwrap();
    assert_eq!(
        text(&skills),
        "skill|srvdofunc|cltdofunc|unread|param1\nA|7||1|\nSwap|2|*2||5\n"
    );
    assert_eq!(count(&report, Finding::ClassicFunction), 1);
    assert_eq!(count(&report, Finding::RejectedRow), 2);
    assert_eq!(count(&report, Finding::UnreadColumn), 1);

    let mut stats = table("Stat|descfunc\nhp|19\nmana|19\nother|19\n");
    let (result, report) = fit("itemstatcost", &mut stats, &RULES, false);
    result.unwrap();
    assert_eq!(text(&stats), "Stat|descfunc\nhp|1\nmana|1\nother|\n");
    assert_eq!(count(&report, Finding::ClearedFunction), 1);

    let mut monsters = table("Id|AI\nzombie|Zombie\nnone|\nnew|Colossal\n");
    assert!(matches!(
        fit("monstats", &mut monsters.clone(), &RULES, false).0,
        Err(Refusal::MissingKeys(_))
    ));
    let ais = row_names("monai", &table("AI\nZombie\nIdle\n"));
    let facts = Facts {
        names: HashMap::from([("monai", &ais)]),
        stats: Some(&StatFacts::default()),
        ..Facts::default()
    };
    fit_table(
        "monstats",
        &mut monsters,
        &RULES,
        Profile::WIRE,
        &facts,
        &mut Report::default(),
    )
    .unwrap();
    assert_eq!(text(&monsters), "Id|AI\nzombie|Zombie\nnone|\n");
}

#[test]
fn tables_indexed_by_position_keep_their_rows_in_place() {
    const RULES: Rules = Rules {
        positions: &[
            Position::Last {
                table: "hireling",
                column: "Id",
                ids: 30..=38,
            },
            Position::Rows {
                table: "hireling",
                count: 3,
            },
            Position::Insert {
                table: "inventory",
                key_column: "class",
                before: "Expansion",
                copy_of: "Trade",
                cells: &[("class", "Vault"), ("gridLeft", "16")],
            },
            Position::Rows {
                table: "inventory",
                count: 4,
            },
        ],
        ..EMPTY
    };
    let hireling = "Id|Name\r\n1|a\r\n2|b\r\n30|new\r\n3|c\r\n";
    let mut later = table(hireling);
    let (result, report) = fit("hireling", &mut later, &RULES, false);
    result.unwrap();
    assert_eq!(text(&later), "Id|Name\r\n1|a\r\n2|b\r\n3|c\r\n30|new\r\n");
    assert_eq!(count(&report, Finding::AppendedRow), 1);
    assert_eq!(count(&report, Finding::ClassicPosition), 1);
    let mut legacy = table(hireling);
    let (result, report) = fit("hireling", &mut legacy, &RULES, true);
    result.unwrap();
    assert_eq!(text(&legacy), "Id|Name\r\n1|a\r\n2|b\r\n3|c\r\n");
    assert_eq!(count(&report, Finding::NewContentRow), 1);

    let mut inventory =
        table("class|gridLeft|gridX\r\nAmazon|1|10\r\nTrade|5|10\r\nExpansion||\r\n");
    let (result, report) = fit("inventory", &mut inventory, &RULES, false);
    result.unwrap();
    assert_eq!(
        text(&inventory),
        "class|gridLeft|gridX\r\nAmazon|1|10\r\nTrade|5|10\r\nVault|16|10\r\nExpansion||\r\n"
    );
    assert_eq!(count(&report, Finding::ClassicRowSupplied), 1);

    let (result, _) = fit(
        "inventory",
        &mut table("class|gridLeft\r\nTrade|5\r\n"),
        &RULES,
        false,
    );
    assert_eq!(
        result,
        Err(Refusal::MissingKeys(vec![
            "inventory: no row class \"Expansion\"".to_owned()
        ]))
    );
    let (result, _) = fit("hireling", &mut table("Id\r\n1\r\n"), &RULES, false);
    assert!(matches!(result, Err(Refusal::Layout(_))));
}

#[test]
fn removed_columns_and_legacy_rows_are_given_by_rule() {
    const RULES: Rules = Rules {
        added_columns: &[AddedColumn {
            table: "missiles",
            column: "LevRange",
            key_column: "Missile",
            values: &[("blaze", "25")],
        }],
        renumbered: &[Renumbered {
            table: "treasureclassex",
            column: "group",
            later: "19",
            host: "18",
        }],
        legacy: LegacyRules {
            rows: &[
                ("missiles", LegacyRows::Count(2)),
                (
                    "runes",
                    LegacyRows::Unmarked(Unmarked {
                        kept: &["Runeword3"],
                        dropped: &["Runeword4"],
                        dropped_words: &[],
                    }),
                ),
                (
                    "treasureclassex",
                    LegacyRows::Unmarked(Unmarked {
                        dropped_words: &["Later"],
                        ..Unmarked::NONE
                    }),
                ),
            ],
            cells: &[("runes", "Name", "Runeword1", &[("itype2", "")])],
            animations: &[],
            repeated_animations: &[],
        },
        ..EMPTY
    };
    let mut missiles = table("Missile|Range\nblaze|10\narrow|5\nlater|1\n");
    fit("missiles", &mut missiles, &RULES, false).0.unwrap();
    assert_eq!(
        text(&missiles),
        "Missile|Range|LevRange\nblaze|10|25\narrow|5|\nlater|1|\n"
    );
    let mut missiles = table("Missile|Range\nblaze|10\narrow|5\nlater|1\n");
    fit("missiles", &mut missiles, &RULES, true).0.unwrap();
    assert_eq!(
        text(&missiles),
        "Missile|Range|LevRange\nblaze|10|25\narrow|5|\n"
    );
    let (result, _) = fit("missiles", &mut table("Missile\narrow\n"), &RULES, false);
    assert!(matches!(result, Err(Refusal::MissingKeys(_))));

    let mut runes = table(
        "Name|itype2|firstLadderSeason\nRuneword1|shld|\nRuneword2|weap|2\nRuneword3|weap|1\nRuneword4|weap|\n",
    );
    fit("runes", &mut runes, &RULES, false).0.unwrap();
    assert_eq!(runes.len(), 4);
    fit("runes", &mut runes, &RULES, true).0.unwrap();
    assert_eq!(
        text(&runes),
        "Name|itype2|firstLadderSeason\nRuneword1||\nRuneword3|weap|1\n"
    );
    let mut lacking = table("Name|itype2|firstLadderSeason\nRuneword1|shld|\n");
    let (result, _) = fit("runes", &mut lacking, &RULES, true);
    assert!(matches!(result, Err(Refusal::MissingKeys(_))));

    let mut groups = table("Treasure Class|group\na|19\nb|\n");
    fit("treasureclassex", &mut groups, &RULES, false)
        .0
        .unwrap();
    assert_eq!(text(&groups), "Treasure Class|group\na|18\nb|\n");
    let mut groups = table("Treasure Class|group|firstLadderSeason\na|19|\nb later|1|\nc||2\n");
    fit("treasureclassex", &mut groups, &RULES, true).0.unwrap();
    assert_eq!(
        text(&groups),
        "Treasure Class|group|firstLadderSeason\na|18|\n"
    );
    let mut lacking = table("Treasure Class|group\na|19\n");
    let (result, _) = fit("treasureclassex", &mut lacking, &RULES, true);
    assert!(matches!(result, Err(Refusal::MissingKeys(_))));
}

#[test]
fn the_host_layout_renames_and_derives_columns() {
    const RULES: Rules = Rules {
        layout: LayoutRules {
            renamed: &[("levels", "MonLvl1", "MonLvl"), ("skills", "Id", "*Id")],
            expansion_presets: 3..=4,
            later_columns: &[("skills", &["localdelay", "globaldelay", "later"])],
        },
        ..EMPTY
    };
    let mut report = Report::default();
    let mut skills =
        table("skill|*Id|localdelay|globaldelay|perdelay|later\nA|0|5|7|1|\nB|1||7||x\nC|2|0|||\n");
    host_layout("skills", &mut skills, &RULES, &mut report).unwrap();
    assert_eq!(
        text(&skills),
        "skill|Id|delay|perdelay\nA|0|5|1\nB|1|7|\nC|2||\n"
    );
    let mut short = table("skill|*Id|localdelay|globaldelay\nA|0|5|7\n");
    assert!(matches!(
        host_layout("skills", &mut short, &RULES, &mut report),
        Err(Refusal::MissingKeys(_))
    ));
    let mut monsters = table("Id|ShieldBlockOverride\na|1\nb|2\n");
    host_layout("monstats", &mut monsters, &RULES, &mut report).unwrap();
    assert_eq!(
        text(&monsters),
        "Id|ShieldBlockOverride|NoShldBlock\na|1|1\nb|2|\n"
    );
    let mut presets = table("Name|Def\na|2\nb|3\nc|4\nd|5\n");
    host_layout("lvlprest", &mut presets, &RULES, &mut report).unwrap();
    assert_eq!(
        text(&presets),
        "Name|Def|Expansion\na|2|0\nb|3|1\nc|4|1\nd|5|0\n"
    );
    assert_eq!(count(&report, Finding::RenamedColumn), 2);
    assert_eq!(count(&report, Finding::DerivedColumn), 4);
    assert_eq!(count(&report, Finding::LaterColumn), 5);
}

#[test]
fn item_properties_on_stats_the_host_lacks_are_dropped_and_wide_values_refused() {
    let rules = Rules {
        stats: STAT_RULES,
        ..EMPTY
    };
    let stats = table(
        "Stat|Save Bits|Save Add\nstr|8|32\nnew|9|0\nene|7|0\nvit|0|0\nmana|4|0\nlater|9|0\n",
    );
    let properties = table(
        "code|func1|stat1|func2|stat2\nstr|1|str||\nnew|1|new||\nene|1|ene||\nodd|17|mana||\n",
    );
    let facts = StatFacts::new(&stats, &properties, &rules);
    assert!(facts.is_classic(b"str") && !facts.is_classic(b"new") && !facts.is_classic(b"later"));
    let facts = Facts {
        stats: Some(&facts),
        ..Facts::default()
    };
    let mut report = Report::default();
    let mut uniques = table(
        "index|prop1|par1|min1|max1|prop2|min2|max2\nA|str||-32|223|new|1|2\nB|odd||900|900|||\n",
    );
    fit_table(
        "uniqueitems",
        &mut uniques,
        &rules,
        Profile::WIRE,
        &facts,
        &mut report,
    )
    .unwrap();
    assert_eq!(
        text(&uniques),
        "index|prop1|par1|min1|max1|prop2|min2|max2\nA|str||-32|223|||\nB|odd||900|900|||\n"
    );
    assert_eq!(count(&report, Finding::DroppedProperty), 1);
    assert_eq!(count(&report, Finding::UncheckedProperty), 1);
    let mut wide = table("index|prop1|min1|max1\nC|ene|0|128\n");
    let result = fit_table(
        "uniqueitems",
        &mut wide,
        &rules,
        Profile::WIRE,
        &facts,
        &mut Report::default(),
    );
    let Err(Refusal::FieldWidth(lines)) = result else {
        panic!("{result:?}")
    };
    assert_eq!(lines.len(), 1, "{lines:?}");
    // Skills keep only stats the host has.
    let mut skills =
        table("skill|passivestat1|passivecalc1|aurastat1|aurastatcalc1\nA|str|1|new|ln12\n");
    fit_table(
        "skills",
        &mut skills,
        &rules,
        Profile::WIRE,
        &facts,
        &mut report,
    )
    .unwrap();
    assert_eq!(
        text(&skills),
        "skill|passivestat1|passivecalc1|aurastat1|aurastatcalc1\nA|str|1||\n"
    );
}

/// An animation data file holding `records`, each in a bucket of its own by its index.
fn animdata(records: &[(&str, u32)]) -> Vec<u8> {
    let placed: Vec<(usize, &str, u32)> = records
        .iter()
        .enumerate()
        .map(|(index, &(name, speed))| (index * 7 % 256, name, speed))
        .collect();
    animdata_in(&placed)
}

/// An animation data file holding `records`: bucket, name and speed.
fn animdata_in(records: &[(usize, &str, u32)]) -> Vec<u8> {
    let mut buckets: Vec<Vec<u8>> = vec![Vec::new(); 256];
    for &(bucket, name, speed) in records {
        let mut record = [0_u8; 160];
        record[..name.len()].copy_from_slice(name.as_bytes());
        record[8..12].copy_from_slice(&16_u32.to_le_bytes());
        record[12..16].copy_from_slice(&speed.to_le_bytes());
        buckets[bucket].extend_from_slice(&record);
    }
    buckets
        .iter()
        .flat_map(|bucket| {
            ((bucket.len() / 160) as u32)
                .to_le_bytes()
                .into_iter()
                .chain(bucket.iter().copied())
        })
        .collect()
}

#[test]
fn animation_records_keep_their_classic_speed() {
    const RULES: Rules = Rules {
        animations: &[Animation {
            name: "AIA2HT1",
            speed: 208,
        }],
        ..EMPTY
    };
    let mut bytes = animdata(&[("AAA1HTH", 256), ("AIA2HT1", 227)]);
    let mut expected = animdata(&[("AAA1HTH", 256), ("AIA2HT1", 208)]);
    let mut report = Report::default();
    fit_animdata(&mut bytes, &RULES, Profile::CLASSIC, &mut report).unwrap();
    assert_eq!(bytes, expected);
    assert_eq!(count(&report, Finding::ClassicAnimation), 1);
    fit_animdata(&mut expected, &RULES, Profile::CLASSIC, &mut report).unwrap();
    assert_eq!(count(&report, Finding::ClassicAnimation), 1);

    let mut lacking = animdata(&[("AAA1HTH", 256)]);
    assert!(matches!(
        fit_animdata(&mut lacking, &RULES, Profile::CLASSIC, &mut report),
        Err(Refusal::MissingKeys(_))
    ));
    let mut truncated = animdata(&[("AIA2HT1", 227)]);
    truncated.truncate(truncated.len() - 1);
    assert!(matches!(
        fit_animdata(&mut truncated, &RULES, Profile::CLASSIC, &mut report),
        Err(Refusal::Layout(_))
    ));
}

#[test]
fn animation_records_of_later_content_are_dropped_for_legacy_content() {
    const RULES: Rules = Rules {
        legacy: LegacyRules {
            animations: &["NEW1HTH"],
            repeated_animations: &["TWOHTH"],
            ..EMPTY.legacy
        },
        ..EMPTY
    };
    let later = animdata_in(&[
        (0, "AAA1HTH", 256),
        (3, "NEW1HTH", 128),
        (5, "TWOHTH", 256),
        (5, "TWOHTH", 128),
    ]);
    let mut report = Report::default();
    let mut wire = later.clone();
    fit_animdata(&mut wire, &RULES, Profile::WIRE, &mut report).unwrap();
    assert_eq!(wire, later);
    let mut classic = later.clone();
    fit_animdata(&mut classic, &RULES, Profile::CLASSIC, &mut report).unwrap();
    assert_eq!(
        classic,
        animdata_in(&[(0, "AAA1HTH", 256), (5, "TWOHTH", 256)])
    );
    assert_eq!(count(&report, Finding::NewContentRow), 2);
    let mut lacking = animdata(&[("AAA1HTH", 256), ("TWOHTH", 256)]);
    assert!(matches!(
        fit_animdata(&mut lacking, &RULES, Profile::CLASSIC, &mut report),
        Err(Refusal::MissingKeys(_))
    ));
}

#[test]
fn balance_groups_give_classic_values_by_key_column_and_position() {
    const GAMEPLAY: &[BalanceTable] = &[BalanceTable {
        table: "objects",
        key: &["Name", "Act"],
        restored: &["Range", "Old"],
        columns: &[
            ("Range", Change::Set("2")),
            ("Old", Change::Copy("*Old")),
            ("Mode", Change::Map(&[("4", "5"), ("1", "")])),
            ("Act", Change::Map(&[("2", "3")])),
        ],
        rows: &[
            ("door|1", 2, &[("Range", "3")]),
            ("Chest | 2", 1, &[("Mode", "7"), ("Old", "")]),
        ],
        inserted: &[(1, &[("Name", "vault"), ("Act", "1"), ("Range", "9")])],
        order: &["chest|2", "door|1"],
    }];
    const DISPLAY: &[BalanceTable] = &[BalanceTable {
        table: "objects",
        key: &["Name"],
        restored: &[],
        columns: &[("Text", Change::Set("x"))],
        rows: &[],
        inserted: &[],
        order: &[],
    }];
    const RULES: Rules = Rules {
        balance: BalanceRules {
            gameplay: GAMEPLAY,
            display: DISPLAY,
            ..EMPTY.balance
        },
        ..EMPTY
    };
    let later = "Name|Act|Mode|*Old|Text\ndoor|1|4|a|t\ndoor|1|1|b|t\nchest|2|3|c|t\n";
    let fit_with = |balance: Balance| {
        let mut objects = table(later);
        let mut report = Report::default();
        let profile = Profile {
            legacy_content: false,
            balance_114: balance,
        };
        let result = fit_table(
            "objects",
            &mut objects,
            &RULES,
            profile,
            &Facts::default(),
            &mut report,
        );
        (result, text(&objects), report)
    };
    let (result, none, _) = fit_with(Balance::NONE);
    result.unwrap();
    assert_eq!(none, later);
    let gameplay = Balance {
        gameplay: true,
        ..Balance::NONE
    };
    let (result, fitted, report) = fit_with(gameplay);
    result.unwrap();
    assert_eq!(
        fitted,
        "Name|Act|Mode|*Old|Text|Range|Old\nchest|3|7|c|t|2|\nvault|1||||9|\n\
         door|1|5|a|t|2|a\ndoor|1||b|t|3|b\n"
    );
    assert_eq!(count(&report, Finding::AddedColumn), 2);
    assert_eq!(count(&report, Finding::ClassicRowSupplied), 1);
    assert_eq!(count(&report, Finding::ClassicPosition), 1);
    let (result, fitted, _) = fit_with(Balance::CLASSIC);
    result.unwrap();
    assert!(fitted.starts_with("Name|Act|Mode|*Old|Text|Range|Old\nchest|3|7|c|x|"));

    let mut lacking = table("Name|Act|Mode|*Old|Text\ndoor|1|4|a|t\nchest|2|3|c|t\n");
    let result = fit_table(
        "objects",
        &mut lacking,
        &RULES,
        Profile::CLASSIC,
        &Facts::default(),
        &mut Report::default(),
    );
    let Err(Refusal::MissingKeys(missing)) = result else {
        panic!("a second door row is missing: {result:?}");
    };
    assert_eq!(missing.len(), 1);
}

#[test]
fn tables_the_later_build_lacks_are_built_from_rule_rows() {
    let arena = String::from_utf8(LATER_BUILD.classic_table("arena").unwrap().text()).unwrap();
    assert_eq!(
        arena,
        "Arena\tSuicide\tPlayerKill\tPlayerKillPercent\tMonsterKill\tPlayerDeath\tPlayerDeathPercent\tMonsterDeath\r\nDeathmatch\t-6\t2\t10\t1\t-2\t-10\t-1\r\n"
    );
    for table in LATER_BUILD.tables {
        assert!(!table.rows.is_empty(), "{}", table.name);
        for row in table.rows {
            assert_eq!(row.len(), table.columns.len(), "{}", table.name);
        }
    }
    assert!(LATER_BUILD.classic_table("weapons").is_none());
}

#[test]
fn the_later_build_rules_are_consistent() {
    let rules = &LATER_BUILD;
    for unused in rules.stats.unused {
        assert!(*unused.ids.end() < rules.stats.count && unused.name_offset <= *unused.ids.start());
        for (column, _) in unused.cells {
            assert!(rules.stats.field_columns.contains(column), "{column}");
        }
    }
    for (_, _, _, cells) in rules.stats.fields {
        for (column, _) in *cells {
            assert!(rules.stats.field_columns.contains(column), "{column}");
        }
    }
    for (table, column, ids) in rules.functions.ids {
        let (_, _, columns) = rules
            .functions
            .columns
            .iter()
            .find(|(name, _, _)| name == table)
            .expect("a function table");
        assert!(columns.contains(column), "{table} {column}");
        if let Ids::Numbers(ranges, _) = ids {
            assert!(
                ranges
                    .windows(2)
                    .all(|pair| pair[0].end() + 1 < *pair[1].start()),
                "{table} {column}"
            );
        }
    }
    for redirect in rules.functions.redirects {
        assert!(
            rules
                .functions
                .columns
                .iter()
                .any(|(table, _, _)| *table == redirect.table)
        );
    }
    // Tables indexed by position count their rows there, not in the legacy row counts.
    for position in rules.positions {
        assert!(
            rules
                .legacy
                .rows
                .iter()
                .all(|(table, _)| *table != position.table()),
            "{}",
            position.table()
        );
        assert!(rules.positions.iter().any(
            |rows| matches!(rows, Position::Rows { table, .. } if *table == position.table())
        ));
    }
    let mut seen = HashSet::new();
    for group in rules.cells {
        for (table, key_column, key, _) in group.cells {
            assert!(
                seen.insert((*table, key.to_ascii_lowercase(), group.finding)),
                "{table} {key_column} {key}"
            );
        }
    }
}

/// The id key lookups find in a built table: the reader a host uses (hash, then probe).
fn find(table: &[u8], key: &[u8]) -> Option<u16> {
    let u16_at = |at: usize| u16::from_le_bytes(table[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(table[at..at + 4].try_into().unwrap());
    let (count, nodes, tries) = (usize::from(u16_at(2)), u32_at(4), u32_at(0x0D));
    let slots = 21 + count * 2;
    let mut slot = crate::strings::hash_key(key, nodes);
    for _ in 0..tries {
        let at = slots + slot as usize * 17;
        let key_at = u32_at(at + 7) as usize;
        if table[at] == 1 && table[key_at..].split(|&b| b == 0).next() == Some(key) {
            return Some(u16_at(at + 1));
        }
        slot = (slot + 1) % nodes;
    }
    None
}

/// The text the index array gives an index.
fn text_at(table: &[u8], index: usize) -> &[u8] {
    let u32_at = |at: usize| u32::from_le_bytes(table[at..at + 4].try_into().unwrap()) as usize;
    let node = usize::from(u16::from_le_bytes(
        table[21 + index * 2..23 + index * 2].try_into().unwrap(),
    ));
    let count = usize::from(u16::from_le_bytes(table[2..4].try_into().unwrap()));
    let at = 21 + count * 2 + node * 17;
    table[u32_at(at + 11)..].split(|&b| b == 0).next().unwrap()
}

#[test]
fn string_files_become_the_three_classic_tables_by_id() {
    const RULES: Rules = Rules {
        strings: StringRules {
            files: &["a.json", "b.json"],
            language: "enUS",
        },
        ..EMPTY
    };
    let a = "\u{feff}[\r\n {\"id\": 3, \"Key\": \"Low\", \"enUS\": \"Low \\u00e9\\u4e2d\", \"deDE\": \"x\"},\r\n"
        .to_owned()
        + "{\"id\": 10002, \"Key\": \"Patch\", \"enUS\": \"P\\\"q\"},"
        + "{\"id\": 20000, \"Key\": \"Exp\", \"enUS\": \"E\", \"flag\": true},"
        + "{\"id\": 70000, \"Key\": \"Wide\", \"enUS\": \"W\"}]";
    let b = r#"[{"id": 1, "Key": "Low", "enUS": "dup"}, {"id": 3, "Key": "Other", "enUS": "o"}]"#;
    let mut report = Report::default();
    let tables = fit_strings(
        &[("b.json", b.as_bytes()), ("a.json", a.as_bytes())],
        &RULES,
        &mut report,
    )
    .unwrap();
    // Ids keep their table and index; the lower of two ids is the one a key lookup finds.
    assert_eq!(find(&tables.base, b"Low"), Some(1));
    assert_eq!(text_at(&tables.base, 3), b"Low \xe9?");
    assert_eq!(text_at(&tables.base, 1), b"dup");
    assert_eq!(text_at(&tables.base, 2), b"");
    assert_eq!(find(&tables.base, b"Other"), None);
    assert_eq!(find(&tables.patch, b"Patch"), Some(2));
    assert_eq!(text_at(&tables.patch, 2), b"P\"q");
    assert_eq!(find(&tables.expansion, b"Exp"), Some(0));
    assert_eq!(find(&tables.expansion, b"Wide"), None);
    let findings: Vec<_> = report
        .notes()
        .iter()
        .map(|note| (note.finding, note.row.as_str(), note.detail.as_str()))
        .collect();
    assert_eq!(
        findings,
        [
            (Finding::StringIdWidth, "Wide", "id 70000"),
            (Finding::DuplicateStringKey, "Low", "ids 1 and 3"),
            (Finding::SharedStringId, "Other", "id 3 kept for Low"),
        ]
    );

    let mut report = Report::default();
    assert_eq!(
        fit_strings(&[("a.json", a.as_bytes())], &RULES, &mut report),
        Err(Refusal::MissingKeys(vec!["string file b.json".to_owned()]))
    );
    assert!(matches!(
        fit_strings(
            &[("a.json", a.as_bytes()), ("b.json", b"{}")],
            &RULES,
            &mut report
        ),
        Err(Refusal::Layout(_))
    ));
}

#[test]
fn the_converter_checks_the_build_and_gathers_what_each_table_needs() {
    const RULES: Rules = Rules {
        stats: STAT_RULES,
        balance: BalanceRules {
            gameplay: &[BalanceTable {
                table: "skills",
                key: &["skill"],
                restored: &[],
                columns: &[],
                rows: &[("Attack", 1, &[("mana", "1")])],
                inserted: &[],
                order: &[],
            }],
            ..EMPTY.balance
        },
        tables: &[ClassicTable {
            name: "arena",
            columns: &["Arena", "Suicide"],
            rows: &[&["Deathmatch", "-6"]],
        }],
        ..EMPTY
    };
    assert_eq!(
        Converter::new(&RULES, Profile::CLASSIC, 2, false).unwrap_err(),
        Refusal::UnverifiedBuild {
            build: 2,
            verified: vec![1]
        }
    );
    let unverified = Converter::new(&RULES, Profile::CLASSIC, 2, true).unwrap();
    assert_eq!(
        unverified.report().notes()[0].finding,
        Finding::UnverifiedBuild
    );

    let files: HashMap<&str, &str> = HashMap::from([
        ("skills", "skill\tmana\tpassivestat1\r\nAttack\t0\t\r\n"),
        (
            "itemstatcost",
            "Stat\t*ID\tSave Bits\tSave Add\r\nstrength\t0\t8\t32\r\n",
        ),
        ("properties", "code\tfunc1\tstat1\r\nstr\t1\tstrength\r\n"),
    ]);
    let mut requested = Vec::new();
    let mut source = |name: &str| {
        requested.push(name.to_owned());
        files.get(name).map(|text| text.as_bytes().to_vec())
    };
    let mut converter = Converter::new(&RULES, Profile::CLASSIC, 1, false).unwrap();
    let skills = converter.table("skills", &mut source).unwrap().unwrap();
    assert_eq!(skills.text(0, skills.column("mana").unwrap()), "1");
    let arena = converter.table("arena", &mut source).unwrap().unwrap();
    assert_eq!(arena.len(), 1);
    assert_eq!(converter.table("missing", &mut source).unwrap(), None);
    // Each table is read once, the stat tables because the skill rules need them.
    let _ = converter.table("skills", &mut source).unwrap();
    assert_eq!(
        requested,
        ["skills", "itemstatcost", "properties", "arena", "missing"]
    );
    let findings: Vec<Finding> = converter
        .report()
        .notes()
        .iter()
        .map(|note| note.finding)
        .collect();
    assert!(findings.contains(&Finding::ClassicBalance));
    assert!(findings.contains(&Finding::ClassicTable));
}

/// The misc cells whose later value changes what an item does under the host's item code: the
/// item spell a use dispatches (`pSpell`) and whether the item can be used (`useable`). Each is
/// given as item code, column, the later build's value and the host's value.
const ITEM_USE_CELLS: [(&str, &str, &str, &str); 14] = [
    // A herb casts the timed buff of spell 9, not spell 10 (a Fire Ball).
    ("hrb", "pSpell", "10", "9"),
    // The skill book and the life potion act through their own code; a spell would consume
    // them first.
    ("ass", "pSpell", "10", ""),
    ("xyz", "pSpell", "11", ""),
    // These four potion rows cast no item spell.
    ("hpo", "pSpell", "4", ""),
    ("mpo", "pSpell", "4", ""),
    ("hpf", "pSpell", "4", ""),
    ("mpf", "pSpell", "4", ""),
    // The bark scrolls cannot be used; the small and large red and blue potions and the plain
    // scroll can.
    ("bks", "useable", "1", "0"),
    ("bkd", "useable", "1", "0"),
    ("rps", "useable", "0", "1"),
    ("rpl", "useable", "0", "1"),
    ("bps", "useable", "0", "1"),
    ("bpl", "useable", "0", "1"),
    ("0sc", "useable", "0", "1"),
];

#[test]
fn the_later_build_rules_give_the_item_use_cells_their_host_values() {
    let codes: Vec<&str> = ITEM_USE_CELLS.iter().map(|(code, ..)| *code).collect();
    // The later build's cell rules of these rows only, so the table needs no other row.
    let cells: Vec<_> = LATER_BUILD
        .cells
        .iter()
        .flat_map(|group| group.cells.iter())
        .filter(|(table, _, key, _)| *table == "misc" && codes.contains(key))
        .copied()
        .collect();
    let groups: &'static [CellGroup] = Box::leak(Box::new([CellGroup {
        finding: Finding::RestoredRow,
        cells: Vec::leak(cells),
    }]));
    let rules = Rules {
        cells: groups,
        ..EMPTY
    };

    let mut text = String::from("code|pSpell|useable\r\n");
    for (code, column, later, _) in ITEM_USE_CELLS {
        let (spell, useable) = match column {
            "pSpell" => (later, ""),
            _ => ("", later),
        };
        text.push_str(&format!("{code}|{spell}|{useable}\r\n"));
    }
    let mut misc = table(&text);
    let types = HashSet::new();
    let stats = StatFacts::default();
    let facts = Facts {
        later_item_types: Some(&types),
        stats: Some(&stats),
        ..Facts::default()
    };
    fit_table(
        "misc",
        &mut misc,
        &rules,
        Profile::WIRE,
        &facts,
        &mut Report::default(),
    )
    .unwrap();

    for (row, (code, column, later, host)) in ITEM_USE_CELLS.into_iter().enumerate() {
        assert_eq!(misc.cell(row, 0), code.as_bytes());
        let index = misc.column(column).unwrap();
        assert_eq!(
            String::from_utf8_lossy(misc.cell(row, index)),
            host,
            "misc {code} {column}: the later build's {later:?} must become {host:?}"
        );
    }
}
