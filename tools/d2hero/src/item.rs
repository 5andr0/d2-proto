//! CLI helpers for checking generated items and rendering saved items as JSON.

use crate::tables::GameData;
pub use d2_items::item_codec::*;
use serde_json::{Value, json};

/// Checks the structural invariants the reader relies on (so a generated item reads back as written).
pub fn check_item(it: &Item, gd: &GameData) -> Result<(), String> {
    let code = it.code_str();
    if it.flags & F_COMPACT != 0 {
        return Ok(());
    }
    let base = gd.items.get(&code).ok_or_else(|| format!("unknown code {code}"))?;
    let e = it.ext.as_ref().ok_or("missing extended data")?;
    let armor = gd.item_is(&code, "armo");
    let weapon = gd.item_is(&code, "weap");
    if armor != e.defense.is_some() || (armor || weapon) != e.max_dur.is_some() {
        return Err(format!("{code}: defense/durability fields do not match the item kind"));
    }
    if base.stackable != e.quantity.is_some() {
        return Err(format!("{code}: quantity field does not match 'stackable'"));
    }
    if (it.flags & F_SOCKETED != 0) != e.sockets.is_some() {
        return Err(format!("{code}: socket field does not match the socketed flag"));
    }
    if e.n_socketed as usize != it.socketed.len() {
        return Err(format!("{code}: {} children but n_socketed {}", it.socketed.len(), e.n_socketed));
    }
    let lists = 1 + (0..5).filter(|b| e.set_mask.unwrap_or(0) & (1 << b) != 0).count() + usize::from(e.runeword.is_some());
    if lists != e.lists.len() {
        return Err(format!("{code}: {} stat lists, expected {lists}", e.lists.len()));
    }
    Ok(())
}

pub fn stat_json(s: &Stat, gd: &GameData) -> Value {
    let name = gd.stat(s.id).map(|d| d.name.clone()).unwrap_or_default();
    let mut v = json!({"id": s.id, "stat": name, "value": s.value});
    if s.param != 0 {
        v["param"] = json!(s.param);
        if let Some(d) = gd.stat(s.id) {
            if d.encode == 2 || d.encode == 3 {
                v["skill"] = json!(gd.skill_names.get(&(s.param >> 6)).cloned().unwrap_or_default());
                v["skill_level"] = json!(s.param & 63);
            }
            if s.id == 107 || s.id == 97 || s.id == 151 {
                v["skill"] = json!(gd.skill_names.get(&s.param).cloned().unwrap_or_default());
            }
        }
    }
    v
}

pub fn item_json(it: &Item, gd: &GameData) -> Value {
    let code = it.code_str();
    let base = gd.items.get(&code);
    let mut v = json!({
        "code": code,
        "base": base.map(|b| b.name.clone()).unwrap_or_default(),
        "flags": format!("0x{:08x}", it.flags),
        "identified": it.flags & F_IDENTIFIED != 0,
        "ethereal": it.flags & F_ETHEREAL != 0,
        "compact": it.flags & F_COMPACT != 0,
        "mode": it.mode, "body_loc": it.body_loc, "x": it.x, "y": it.y, "page": it.page,
    });
    if let Some(n) = &it.name {
        v["personalized"] = json!(String::from_utf8_lossy(n));
    }
    if let Some(e) = &it.ear {
        v["ear"] = json!({"class": e.class, "level": e.level, "name": String::from_utf8_lossy(&e.name)});
    }
    if let Some((_, g)) = it.gold {
        v["gold"] = json!(g);
    }
    if let Some(e) = &it.ext {
        v["ilvl"] = json!(e.ilvl);
        v["quality"] = json!(e.quality.number());
        v["seed"] = json!(e.seed);
        match &e.quality {
            Quality::Unique(id) => {
                v["unique"] = json!(gd.uniques.get(*id as usize).map(|u| u.name.clone()));
                v["unique_id"] = json!(id);
            }
            Quality::Set(id) => {
                v["set"] = json!(gd.sets.get(*id as usize).map(|u| u.name.clone()));
                v["set_id"] = json!(id);
            }
            Quality::Magic { prefix, suffix } => {
                v["prefix_id"] = json!(prefix);
                v["suffix_id"] = json!(suffix);
                v["prefix"] = json!(gd.prefixes.get((*prefix as usize).wrapping_sub(1)).map(|a| a.name.clone()));
                v["suffix"] = json!(gd.suffixes.get((*suffix as usize).wrapping_sub(1)).map(|a| a.name.clone()));
            }
            Quality::Rare { name1, name2, .. } | Quality::Crafted { name1, name2, .. } => {
                v["rare_name"] = json!([gd.rare_names.get(*name1 as usize), gd.rare_names.get(*name2 as usize)]);
            }
            _ => {}
        }
        if let Some(rw) = e.runeword {
            v["runeword_id"] = json!(rw);
            if let Some(r) = crate::build::runeword_by_string_id(gd, rw) {
                v["runeword"] = json!(r.name);
            }
        }
        for (k, f) in [("defense", e.defense), ("max_durability", e.max_dur), ("durability", e.cur_dur)] {
            if let Some(x) = f {
                v[k] = json!(x);
            }
        }
        if let Some(q) = e.quantity {
            v["quantity"] = json!(q);
        }
        if let Some(s) = e.sockets {
            v["sockets"] = json!(s);
        }
        if let Some(m) = e.set_mask {
            v["set_mask"] = json!(m);
        }
        v["stats"] = json!(e.lists.iter().map(|l| l.iter().map(|s| stat_json(s, gd)).collect::<Vec<_>>()).collect::<Vec<_>>());
    }
    if !it.socketed.is_empty() {
        v["socketed"] = json!(it.socketed.iter().map(|s| item_json(s, gd)).collect::<Vec<_>>());
    }
    v
}
