//! D2R saves (versions 97 to 105): the tables from a directory of .txt files and a JSON view of a save.

use std::path::{Path, PathBuf};

use d2_items::layout::d2r_item::{
    ChronicleEntry, CompleteRestPersonalName, CompleteRestQualityData, CompleteRestStats, D2rItem, EarName, StatList,
};
use d2_save::d2r::{D2rSave, ItemPlace};
use d2_save::layout::d2r_item_lists::Record;
use d2_tables::txt_tables::TxtSaveTables;
use serde_json::{Value, json};

/// The .txt tables of `dir`, or of `dir/data/global/excel` when that is where they are.
pub fn load_tables(dir: &Path) -> Result<TxtSaveTables, String> {
    let excel: PathBuf = dir.join("data").join("global").join("excel");
    TxtSaveTables::load(if excel.is_dir() { &excel } else { dir })
}

fn code_str(code: u32) -> String {
    String::from_utf8_lossy(&code.to_le_bytes()).trim_end().to_string()
}

fn stats(list: &StatList) -> Value {
    Value::Array(
        list.stats
            .iter()
            .filter(|s| s.id != 511)
            .map(|s| {
                let mut v = json!({"id": s.id});
                for (k, x) in [("param", s.param), ("value", s.value), ("value2", s.value2), ("value3", s.value3)] {
                    if let Some(x) = x {
                        v[k] = json!(x);
                    }
                }
                v
            })
            .collect(),
    )
}

fn name_of(chars: &[u8]) -> String {
    String::from_utf8_lossy(chars.strip_suffix(&[0]).unwrap_or(chars)).into_owned()
}

fn ear_name(n: &EarName) -> String {
    match n {
        EarName::Name7(n) => name_of(&n.chars),
        EarName::Name8(n) => name_of(&n.chars),
        EarName::NoCase => String::new(),
    }
}

fn item(i: &D2rItem) -> Value {
    let mut v = json!({
        "flags": format!("{:#010x}", i.flags),
        "format": if i.format_high { u32::from(i.format) + 99 } else { u32::from(i.format) },
        "mode": i.mode,
    });
    if let Some(g) = &i.ground {
        v["ground"] = json!([g.x, g.y]);
    }
    if let Some(s) = &i.stored {
        v["body_loc"] = json!(s.body_loc);
        v["xy"] = json!([s.x, s.y]);
        v["page"] = json!(s.page);
    }
    if let Some(c) = &i.compact {
        if let Some(ear) = &c.ear {
            v["ear"] = json!({"class": ear.class, "level": ear.level, "name": ear_name(&ear.name)});
        }
        if let Some(coded) = &c.coded {
            v["code"] = json!(code_str(coded.code));
            if let Some(g) = &coded.gold {
                v["gold"] = json!(g.amount);
            }
            if let Some(q) = coded.quest_difficulty {
                v["quest_difficulty"] = json!(q);
            }
        }
        let stack = c.stack_size.or(c.stash_stack.as_ref().and_then(|s| s.size));
        if let Some(s) = stack {
            v["stash_stack"] = json!(s);
        }
    }
    if let Some(c) = &i.complete {
        let r = &c.rest;
        v["code"] = json!(code_str(c.code));
        v["seed"] = json!(r.seed);
        v["ilvl"] = json!(r.ilvl);
        v["quality"] = json!(r.quality);
        v["n_socketed"] = json!(r.n_socketed);
        match &r.quality_data {
            CompleteRestQualityData::Magic(m) => v["affixes"] = json!([m.prefix, m.suffix]),
            CompleteRestQualityData::QualityRow(q) => v["row"] = json!(q.row),
            CompleteRestQualityData::Rare(x) => {
                v["rare_names"] = json!([x.name1, x.name2]);
                v["affixes"] = json!(x.affixes.iter().map(|a| a.affix).collect::<Vec<_>>());
            }
            _ => {}
        }
        if let Some(rw) = r.runeword {
            v["runeword"] = json!(rw);
        }
        if let Some(n) = &r.personal_name {
            v["personal_name"] = json!(match n {
                CompleteRestPersonalName::Name7(n) => name_of(&n.chars),
                CompleteRestPersonalName::Name8(n) => name_of(&n.chars),
                CompleteRestPersonalName::NoCase => String::new(),
            });
        }
        if let Some(ac) = r.armor_class {
            v["armor_class_stored"] = json!(ac);
        }
        if let Some(d) = &r.durability {
            v["durability_stored"] = json!([d.max, d.current]);
        }
        let quantity = r.quantity.or(r.counted.as_ref().and_then(|c| c.quantity));
        if let Some(q) = quantity {
            v["quantity"] = json!(q);
        }
        if let Some(s) = r.sockets {
            v["sockets"] = json!(s);
        }
        match &r.stats {
            CompleteRestStats::PlainStatLists(l) => {
                v["stats"] = stats(&l.base);
                if let Some(rw) = &l.runeword {
                    v["runeword_stats"] = stats(rw);
                }
            }
            CompleteRestStats::SetStatLists(l) => {
                v["stats"] = stats(&l.base);
                let sets: Vec<Value> =
                    [&l.set1, &l.set2, &l.set3, &l.set4, &l.set5].iter().filter_map(|s| s.as_ref().map(stats)).collect();
                v["set_stats"] = json!(sets);
                if let Some(rw) = &l.runeword {
                    v["runeword_stats"] = stats(rw);
                }
            }
            _ => {}
        }
        if let Some(ch) = &r.chronicle {
            v["chronicle"] = match &ch.entry {
                ChronicleEntry::ChronicleFull(f) => json!({"source": ch.source, "time": f.time, "recipients": f.recipients}),
                ChronicleEntry::ChronicleCompact(c) => json!({"source": ch.source, "recipients": [c.recipient]}),
                ChronicleEntry::NoCase => json!({"source": ch.source}),
            };
        }
        let stack = r.stack_size.or(r.stash_stack.as_ref().and_then(|s| s.size));
        if let Some(s) = stack {
            v["stash_stack"] = json!(s);
        }
    }
    v
}

fn record(r: &Record) -> Value {
    let mut v = item(&r.item);
    if !r.socketed.is_empty() {
        v["socketed"] = Value::Array(r.socketed.iter().map(record).collect());
    }
    v
}

/// The save as JSON: the header facts, the raw character stats, the skill ranks and the items by place.
pub fn to_json(s: &D2rSave) -> Value {
    let h = &s.head.header;
    let items: Vec<Value> = s
        .records()
        .iter()
        .map(|(place, r)| {
            let mut v = record(r);
            v["place"] = json!(match place {
                ItemPlace::Player => "player".to_string(),
                ItemPlace::Corpse(i) => format!("corpse {i}"),
                ItemPlace::Mercenary => "mercenary".to_string(),
                ItemPlace::Golem => "golem".to_string(),
            });
            v
        })
        .collect();
    json!({
        "format": "d2r",
        "version": s.version(),
        "name": s.name(),
        "class": s.class(),
        "level": s.level(),
        "game_version": s.game_version(),
        "expansion": s.expansion(),
        "status": format!("{:#04x}", h.status),
        "mercenary": s.has_mercenary().then(|| json!({
            "seed": h.merc.seed, "name": h.merc.name, "hireling_id": h.merc.hireling_id, "experience": h.merc.experience,
        })),
        "stats": s.stats.stats.iter().filter(|x| x.id != 511).map(|x| json!({"id": x.id, "param": x.param, "value": x.value})).collect::<Vec<_>>(),
        "skills": s.skills.ranks,
        "items": items,
        "trailing_bytes": s.items.trailing.len(),
    })
}
