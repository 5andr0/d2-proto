//! Generator: a JSON loadout -> a .d2s v96 save with 1.14d item bit streams.
//!
//! Property -> stat conversion follows the classic property functions (properties.txt function numbers 1-36),
//! always with the maximum roll.
//! Header defaults are those of a new character.

use crate::d2s::{CharStat, HEAD_LEN, QUEST_OFF, Save};
use crate::item::*;
use crate::tables::{ClassStats, GameData, ItemBase, NamedRecord, PropRoll, Runeword};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The 16-bit runeword field holds the runes.txt record's name string id.
pub fn runeword_string_id(gd: &GameData, rw: &Runeword) -> Option<u32> {
    gd.strings.by_key.get(&rw.key).map(|(id, _)| *id)
}

pub fn runeword_by_string_id(gd: &GameData, id: u32) -> Option<&Runeword> {
    gd.runewords.iter().find(|r| runeword_string_id(gd, r) == Some(id))
}

// ---------------------------------------------------------------------------------------------------------------
// Randomness: OS-keyed SipHash (std RandomState) expanded with splitmix64; `--seed` makes a build reproducible.

pub struct Rng(u64);

impl Rng {
    pub fn from_os() -> Rng {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        Rng(h.finish())
    }

    pub fn seeded(seed: u64) -> Rng {
        Rng(seed ^ 0x6A09_E667_F3BC_C908)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { (self.next() % n as u64) as u32 }
    }

    pub fn token(&mut self, alphabet: &[u8], n: usize) -> String {
        (0..n).map(|_| alphabet[self.below(alphabet.len() as u32) as usize] as char).collect()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Small JSON helpers.

fn jstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.as_str())
}

fn jint(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())))
}

fn jbool(v: &Value, k: &str) -> Option<bool> {
    v.get(k).and_then(|x| x.as_bool())
}

fn num(s: &str) -> Option<i64> {
    s.trim().parse().ok()
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

// ---------------------------------------------------------------------------------------------------------------
// Stat accumulation (the engine's stat lists are sorted by stat id and layer; equal entries add up).

#[derive(Default)]
struct Acc {
    /// The character class used for "randclassskill" (function 36); otherwise the table's maximum.
    rand_class: Option<u32>,
    stats: Vec<Stat>,
    def_bumps: u32,
    sockets: Option<i64>,
    ethereal: bool,
    dur_pct: i64,
}

impl Acc {
    fn add(&mut self, id: u32, param: u32, value: i64, set: bool) {
        if value == 0 {
            return;
        }
        if let Some(s) = self.stats.iter_mut().find(|s| s.id == id && s.param == param) {
            s.value = if set { value } else { s.value + value };
        } else {
            self.stats.push(Stat { id, param, value });
        }
    }
}

/// Sorts a stat list as the engine stores it and inserts the grouped followers the save format needs.
pub fn finish_list(gd: &GameData, mut v: Vec<Stat>) -> Result<Vec<Stat>, String> {
    v.retain(|s| s.value != 0);
    let leaders: Vec<u32> = v.iter().map(|s| s.id).filter(|id| !grouped(*id).is_empty()).collect();
    for l in leaders {
        for f in grouped(l) {
            if !v.iter().any(|s| s.id == *f) {
                v.push(Stat { id: *f, param: 0, value: 0 });
            }
        }
    }
    v.sort_by_key(|s| (s.id, s.param));
    for s in &v {
        let d = gd.stat(s.id).ok_or_else(|| format!("unknown stat {}", s.id))?;
        if d.save_bits == 0 {
            return Err(format!("stat {} ({}) is not saved on items (no Save Bits)", s.id, d.name));
        }
        let raw = s.value + d.save_add;
        if raw < 0 || (d.save_bits < 32 && raw >= 1i64 << d.save_bits) {
            return Err(format!("stat {} ({}) value {} does not fit {} save bits with add {}", s.id, d.name, s.value, d.save_bits, d.save_add));
        }
        if d.save_param_bits < 32 && (s.param as u64) >= 1u64 << d.save_param_bits && grouped(s.id).is_empty() {
            return Err(format!("stat {} ({}) param {} does not fit {} param bits", s.id, d.name, s.param, d.save_param_bits));
        }
    }
    Ok(v)
}

fn sid(gd: &GameData, name: &str) -> Result<u32, String> {
    gd.stat_id(name).ok_or_else(|| format!("the server's itemstatcost.txt has no stat '{name}'"))
}

fn skill_par(gd: &GameData, par: &str) -> Result<i64, String> {
    if par.trim().is_empty() {
        return Ok(0);
    }
    if let Some(n) = num(par) {
        return Ok(n);
    }
    gd.skill_id(par).map(|n| n as i64).ok_or_else(|| format!("unknown skill '{par}'"))
}

/// Skill level of the chance-to-cast and charged properties (func 11/19) when the table gives none.
fn auto_skill_level(gd: &GameData, skill: i64, max: i64, ilvl: i64) -> i64 {
    let info = gd.skill_info.get(&(skill as u32));
    let req = info.map(|i| i.req_level).unwrap_or(1);
    let maxlvl = info.map(|i| i.max_level).filter(|m| *m > 0).unwrap_or(20);
    if max > 0 {
        max
    } else if max < 0 {
        let div = ((99 - req).max(1) / -max).max(1);
        ((ilvl - req) / div).max(1)
    } else {
        ((ilvl - req) / 4 + 1).clamp(1, maxlvl)
    }
}

fn damage(gd: &GameData, b: &ItemBase, acc: &mut Acc, v: i64, max: bool, set: bool) -> Result<(), String> {
    let weapon = gd.item_is(&b.code, "weap");
    let throwable = gd.types.get(&b.itype).map(|t| t.throwable).unwrap_or(false);
    let (one, two, mis) = if max { (b.max_dam, b.max_dam2, b.max_mis_dam) } else { (b.min_dam, b.min_dam2, b.min_mis_dam) };
    let names = if max { ["maxdamage", "secondary_maxdamage", "item_throw_maxdamage"] } else { ["mindamage", "secondary_mindamage", "item_throw_mindamage"] };
    let fix = |base: i64| if base != 0 && base + v <= 0 { 1 - base } else { v };
    if !weapon || one != 0 || two == 0 {
        acc.add(sid(gd, names[0])?, 0, fix(one), set);
    }
    if !weapon || two != 0 || one == 0 {
        acc.add(sid(gd, names[1])?, 0, fix(two), set);
    }
    if !weapon || throwable {
        acc.add(sid(gd, names[2])?, 0, fix(mis), set);
    }
    Ok(())
}

/// Applies one property (code, par, min, max) the way the classic property functions do, with the max roll.
fn apply_prop(gd: &GameData, b: &ItemBase, ilvl: i64, p: &PropRoll, acc: &mut Acc, _warn: &mut Vec<String>) -> Result<(), String> {
    let slots = gd.properties.get(&p.code.to_ascii_lowercase()).ok_or_else(|| format!("unknown property '{}'", p.code))?;
    let (mut mn, mut mx) = (num(&p.min).unwrap_or(0), num(&p.max).unwrap_or(0));
    if p.max.trim().is_empty() {
        mx = mn;
    }
    if mx < mn && slots.first().map(|s| s.func != 11 && s.func != 19).unwrap_or(true) {
        std::mem::swap(&mut mn, &mut mx);
    }
    let roll = mx;
    let mut first = 0i64;
    for (i, s) in slots.iter().enumerate() {
        let stat = if s.stat.is_empty() { None } else { Some(sid(gd, &s.stat)?) };
        let st = || stat.ok_or_else(|| format!("property '{}' function {} has no stat", p.code, s.func));
        let set = s.set != 0;
        let res = match s.func {
            1 | 2 | 8 | 13 => {
                let id = st()?;
                if s.func == 2 || Some(id) == gd.stat_id("armorclass") || Some(id) == gd.stat_id("item_armor_percent") {
                    acc.def_bumps += 1;
                }
                if s.func == 13 {
                    acc.dur_pct += roll;
                }
                acc.add(id, 0, roll, set);
                roll
            }
            3 => {
                let v = if first != 0 { first } else { roll };
                acc.add(st()?, 0, v, set);
                v
            }
            5 => {
                damage(gd, b, acc, roll, false, set)?;
                roll
            }
            6 => {
                damage(gd, b, acc, roll, true, set)?;
                roll
            }
            7 => {
                acc.add(sid(gd, "item_mindamage_percent")?, 0, roll, set);
                acc.add(sid(gd, "item_maxdamage_percent")?, 0, roll, set);
                roll
            }
            10 => {
                let par = skill_par(gd, &p.par)?;
                acc.add(st()?, (par % 3 + 8 * (par / 3)) as u32, roll, set);
                roll
            }
            11 => {
                let skill = skill_par(gd, &p.par)?;
                let chance = if mn <= 0 { 5 } else { mn };
                let level = auto_skill_level(gd, skill, mx, ilvl);
                acc.add(st()?, ((level & 63) | (skill << 6)) as u32, chance, set);
                chance
            }
            12 => {
                let level = skill_par(gd, &p.par)?;
                acc.add(st()?, mx as u32, level, set);
                level
            }
            14 => {
                acc.sockets = Some(roll.max(1));
                roll
            }
            15 => {
                if Some(st()?) == gd.stat_id("mindamage") {
                    damage(gd, b, acc, mn, false, set)?;
                } else {
                    acc.add(st()?, 0, mn, set);
                }
                mn
            }
            16 => {
                if Some(st()?) == gd.stat_id("maxdamage") {
                    damage(gd, b, acc, mx, true, set)?;
                } else {
                    acc.add(st()?, 0, mx, set);
                }
                mx
            }
            17 => {
                let par = num(&p.par).unwrap_or(0);
                let v = if par != 0 { par } else { roll };
                acc.add(st()?, 0, v, set);
                v
            }
            19 => {
                let skill = skill_par(gd, &p.par)?;
                let level = auto_skill_level(gd, skill, mx, ilvl);
                let charges = if mn > 0 { mn.min(255) } else { 5 };
                acc.add(st()?, ((level & 63) | (skill << 6)) as u32, charges | (charges << 8), true);
                charges
            }
            20 => {
                acc.add(sid(gd, "item_indesctructible")?, 0, 1, false);
                1
            }
            21 => {
                acc.add(st()?, s.val as u32, roll, set);
                roll
            }
            22 | 24 => {
                let par = skill_par(gd, &p.par)?;
                acc.add(st()?, par as u32, roll, set);
                roll
            }
            23 => {
                acc.ethereal = true;
                1
            }
            36 => {
                let class = acc.rand_class.filter(|c| (*c as i64) >= mn && (*c as i64) <= mx).map(|c| c as i64).unwrap_or(mx);
                acc.add(st()?, class as u32, s.val, set);
                s.val
            }
            18 => {
                // By-time properties: period = par (0-3), min and max biased by 256 in
                // 10 bits each, stored as period + 4 * (min + (max << 10)) in the stat's 22 save bits.
                let period = num(&p.par).unwrap_or(0);
                if !(0..=3).contains(&period) || mn > mx || !(-256..768).contains(&mn) || !(-256..768).contains(&mx) {
                    return Err(format!("property '{}': by-time needs par 0-3 and -256 <= min <= max < 768", p.code));
                }
                let v = period + 4 * ((mn + 256) + ((mx + 256) << 10));
                acc.add(st()?, 0, v, set);
                v
            }
            f => return Err(format!("property '{}' uses function {f}, which the generator does not implement", p.code)),
        };
        if i == 0 {
            first = res;
        }
    }
    Ok(())
}

/// Parses an explicit stat entry: {"stat": name|id, "value": n, "param"|"skill"|"class"|"tab"|"level"|"charges"}.
fn explicit_stat(gd: &GameData, v: &Value, acc: &mut Acc) -> Result<(), String> {
    let name = match v.get("stat") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(format!("stat entry without 'stat': {v}")),
    };
    let id = sid(gd, &name)?;
    let d = gd.stat(id).ok_or_else(|| format!("unknown stat {id}"))?.clone();
    let class = |v: &Value| -> Result<Option<u32>, String> {
        match jstr(v, "class") {
            Some(c) => Ok(Some(gd.class_by_name(c).ok_or_else(|| format!("unknown class '{c}'"))?.id as u32)),
            None => Ok(jint(v, "class").map(|n| n as u32)),
        }
    };
    let skill = match v.get("skill") {
        Some(Value::String(s)) => Some(gd.skill_id(s).ok_or_else(|| format!("unknown skill '{s}'"))?),
        Some(Value::Number(n)) => n.as_u64().map(|n| n as u32),
        _ => None,
    };
    let mut value = jint(v, "value").unwrap_or(0);
    let param = if let Some(p) = jint(v, "param") {
        p as u32
    } else if d.name.eq_ignore_ascii_case("item_addskill_tab") {
        let c = class(v)?.ok_or("item_addskill_tab needs 'class'")?;
        let tab = match (jint(v, "tab"), skill) {
            (Some(t), _) => t as u32,
            (None, Some(s)) => (gd.skill_info.get(&s).map(|i| i.page).unwrap_or(1) - 1).max(0) as u32,
            _ => return Err("item_addskill_tab needs 'tab' (0-2) or a 'skill' of that tab".into()),
        };
        c * 8 + tab
    } else if d.name.eq_ignore_ascii_case("item_addclassskills") {
        class(v)?.ok_or("item_addclassskills needs 'class'")?
    } else if d.encode == 2 || d.encode == 3 {
        let s = skill.ok_or_else(|| format!("{} needs 'skill'", d.name))?;
        let lvl = jint(v, "level").unwrap_or(1) as u32;
        if d.encode == 3 {
            let ch = jint(v, "charges").unwrap_or(value.max(1)).min(255);
            value = ch | (jint(v, "max_charges").unwrap_or(ch).min(255) << 8);
        }
        (lvl & 63) | (s << 6)
    } else if let Some(s) = skill {
        s
    } else {
        0
    };
    acc.add(id, param, value, jbool(v, "set").unwrap_or(false));
    Ok(())
}

fn prop_from_json(v: &Value) -> PropRoll {
    let s = |k: &str| match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    PropRoll { code: s("prop"), par: s("par"), min: s("min"), max: s("max") }
}

fn find_named<'a>(gd: &GameData, list: &'a [NamedRecord], name: &str) -> Option<&'a NamedRecord> {
    let n = norm(name);
    list.iter().find(|r| norm(&r.name) == n).or_else(|| list.iter().find(|r| norm(&gd.text(&r.name)) == n))
}

fn find_runeword<'a>(gd: &'a GameData, name: &str) -> Option<&'a Runeword> {
    let n = norm(name);
    gd.runewords.iter().filter(|r| r.complete).find(|r| norm(&r.key) == n || norm(&r.name) == n || norm(&gd.text(&r.key)) == n)
}

/// A magic affix by id or name; among rows of the same name, the highest-level row that can spawn on the item's
/// type at its item level (otherwise the highest-level row of that name).
fn find_affix(gd: &GameData, list: &[crate::tables::Affix], code: &str, ilvl: i64, v: &Value) -> Result<Option<u32>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_u64().map(|n| n as u32)),
        Value::String(s) => {
            let n = norm(s);
            let named: Vec<_> = list.iter().filter(|a| norm(&a.name) == n).collect();
            if named.is_empty() {
                return Err(format!("no magic affix named '{s}'"));
            }
            let fits = |a: &&&crate::tables::Affix| a.level <= ilvl && a.itypes.iter().any(|t| gd.item_is(code, t)) && !a.etypes.iter().any(|t| gd.item_is(code, t));
            let best = named.iter().filter(fits).max_by_key(|a| a.level).or_else(|| named.iter().max_by_key(|a| a.level)).unwrap();
            Ok(Some(best.id))
        }
        _ => Err(format!("bad affix {v}")),
    }
}

fn rare_name_id(gd: &GameData, s: &Value, prefix: bool, nsuffix: usize) -> Result<u32, String> {
    match s {
        Value::Number(n) => Ok(n.as_u64().unwrap_or(0) as u32),
        Value::String(name) => {
            let n = norm(name);
            let range = if prefix { nsuffix + 1..gd.rare_names.len() } else { 1..nsuffix + 1 };
            range
                .clone()
                .find(|&i| norm(&gd.rare_names[i]) == n || norm(&gd.text(&gd.rare_names[i])) == n)
                .map(|i| i as u32)
                .ok_or_else(|| format!("no rare {} named '{name}'", if prefix { "prefix" } else { "suffix" }))
        }
        _ => Ok(0),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Items.

pub struct Ctx<'a> {
    pub gd: &'a GameData,
    pub rng: Rng,
    pub warnings: Vec<String>,
    pub class: Option<u32>,
}

fn quality_from(v: &Value) -> &str {
    if let Some(q) = jstr(v, "quality") {
        return q;
    }
    for k in ["unique", "set", "magic", "rare", "crafted"] {
        if v.get(k).is_some() {
            return k;
        }
    }
    if v.get("runeword").is_some() { "normal" } else { "normal" }
}

/// An ear: {"ear": {"class": name|id, "level": 1-127, "name": "Victim"}}. The ear flag
/// replaces the item code with 3 class bits, 7 level bits and the 7-bit, zero-terminated player name.
fn build_ear(cx: &mut Ctx, ear: &Value) -> Result<Item, String> {
    let gd = cx.gd;
    let class = match ear.get("class") {
        Some(Value::String(c)) => gd.class_by_name(c).ok_or_else(|| format!("unknown ear class '{c}'"))?.id as u32,
        Some(Value::Number(n)) => n.as_u64().filter(|n| *n < 7).ok_or("ear class id must be 0-6")? as u32,
        _ => return Err("ears need 'class'".into()),
    };
    let level = jint(ear, "level").unwrap_or(1);
    if !(1..=127).contains(&level) {
        return Err("ear level must be 1-127".into());
    }
    let name = jstr(ear, "name").ok_or("ears need 'name'")?;
    if name.is_empty() || name.len() > 15 || !name.bytes().all(|b| b.is_ascii_graphic() && b < 0x80) {
        return Err(format!("ear name '{name}' must be 1-15 printable ASCII characters"));
    }
    if !gd.items.contains_key("ear") {
        return Err("the server tables have no 'ear' item".into());
    }
    Ok(Item {
        flags: F_JUSTSAVED | F_IDENTIFIED | F_COMPACT | F_EAR,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
        page: 1,
        ear: Some(crate::item::Ear { class, level: level as u32, name: name.as_bytes().to_vec() }),
        code: *b"ear ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    })
}

pub fn build_item(cx: &mut Ctx, v: &Value) -> Result<Item, String> {
    let gd = cx.gd;
    let v = &match v {
        Value::String(s) => json!({ "code": s }),
        _ => v.clone(),
    };
    if let Some(ear) = v.get("ear") {
        return build_ear(cx, ear);
    }
    // A gold pile: {"gold": amount}; the item stream holds 12 bits below 4096 and 32 bits from 4096 on.
    let v = &match jint(v, "gold") {
        Some(g) if v.get("code").is_none() || jstr(v, "code") == Some("gld") => {
            let mut o = v.clone();
            o["code"] = json!("gld");
            o["quantity"] = json!(g.clamp(0, u32::MAX as i64));
            o
        }
        _ => v.clone(),
    };
    let quality = quality_from(v).to_ascii_lowercase();
    let named = match quality.as_str() {
        "unique" => {
            let n = jstr(v, "unique").ok_or("unique items need 'unique': <uniqueitems.txt index or name>")?;
            Some(find_named(gd, &gd.uniques, n).ok_or_else(|| format!("no unique item named '{n}'"))?)
        }
        "set" => {
            let n = jstr(v, "set").ok_or("set items need 'set': <setitems.txt index or name>")?;
            Some(find_named(gd, &gd.sets, n).ok_or_else(|| format!("no set item named '{n}'"))?)
        }
        _ => None,
    };
    let code = match (jstr(v, "code"), named) {
        (Some(c), _) => c.to_string(),
        (None, Some(r)) => r.code.clone(),
        _ => return Err(format!("item without 'code': {v}")),
    };
    let base = gd.items.get(&code).ok_or_else(|| format!("item code '{code}' is not in the server tables"))?.clone();
    if let Some(r) = named {
        if r.code != code && !gd.item_is(&code, &r.code) {
            return Err(format!("'{}' is a {} item, not '{code}'", r.name, r.code));
        }
    }
    let mut cbytes = *b"    ";
    cbytes[..code.len().min(4)].copy_from_slice(&code.as_bytes()[..code.len().min(4)]);
    let socketed_in: Vec<Value> = v.get("socketed").and_then(|s| s.as_array()).cloned().unwrap_or_default();
    let wants_ext = quality != "normal" || v.get("props").is_some() || v.get("stats").is_some() || !socketed_in.is_empty() || v.get("sockets").is_some() || v.get("runeword").is_some() || jbool(v, "ethereal").unwrap_or(false);
    let mut it = Item {
        flags: F_JUSTSAVED | if jbool(v, "identified").unwrap_or(true) { F_IDENTIFIED } else { 0 },
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
        page: 1,
        ear: None,
        code: cbytes,
        gold: None,
        quest_diff: None,
        name: jstr(v, "personalized").map(|s| s.as_bytes().to_vec()),
        realm: None,
        ext: None,
        socketed: Vec::new(),
    };
    if base.compact && !wants_ext {
        it.flags |= F_COMPACT;
        if gd.item_is(&code, "gold") {
            let g = jint(v, "quantity").unwrap_or(5000) as u32;
            it.gold = Some(if g >= 4096 { (1, g) } else { (0, g) });
        }
        if base.quest && base.quest_diff_check {
            it.quest_diff = Some(jint(v, "quest_difficulty").unwrap_or(0));
        }
        return Ok(it);
    }
    if base.compact {
        return Err(format!("'{code}' is a compact (simple) item in the server tables; it cannot carry quality, stats or sockets"));
    }
    if it.name.is_some() {
        it.flags |= F_PERSONALIZED;
    }
    let ilvl = jint(v, "ilvl").unwrap_or(99).clamp(1, 99);
    let mut acc = Acc { rand_class: cx.class, ..Acc::default() };
    let mut lists_extra: Vec<Vec<Stat>> = Vec::new();
    let mut set_mask = None;
    let mut runeword = None;
    let mut rw_list: Option<Vec<Stat>> = None;
    let q = match quality.as_str() {
        "normal" => {
            let mut n = NormalData::default();
            if gd.item_is(&code, "char") {
                n.charm = Some((0, 0));
            }
            if gd.item_is(&code, "body") && !gd.item_is(&code, "play") {
                n.body_part = Some(jint(v, "monster").unwrap_or(0) as u32);
            }
            if gd.item_is(&code, "scro") || gd.item_is(&code, "book") {
                n.scroll = Some(if code == "ibk" || code == "isc" { 1 } else { 0 });
            }
            Quality::Normal(n)
        }
        "low" => Quality::Low(jint(v, "low_type").unwrap_or(0) as u32),
        "superior" => Quality::Superior(jint(v, "superior_type").unwrap_or(0) as u32),
        "magic" => {
            let m = v.get("magic").cloned().unwrap_or(Value::Null);
            let p = find_affix(gd, &gd.prefixes, &code, ilvl, m.get("prefix").unwrap_or(&Value::Null))?;
            let s = find_affix(gd, &gd.suffixes, &code, ilvl, m.get("suffix").unwrap_or(&Value::Null))?;
            for (id, list) in [(p, &gd.prefixes), (s, &gd.suffixes)] {
                if let Some(a) = id.and_then(|i| list.get(i as usize - 1)) {
                    for r in &a.mods {
                        apply_prop(gd, &base, ilvl, r, &mut acc, &mut cx.warnings)?;
                    }
                }
            }
            Quality::Magic { prefix: p.unwrap_or(0), suffix: s.unwrap_or(0) }
        }
        "rare" | "crafted" => {
            let r = v.get(quality.as_str()).cloned().unwrap_or(Value::Null);
            let nsuf = gd.rare_names.len() - 1 - count_rare_prefixes(gd);
            let name1 = rare_name_id(gd, r.get("prefix").unwrap_or(&json!("Doom")), true, nsuf)?;
            let name2 = rare_name_id(gd, r.get("suffix").unwrap_or(&json!("Grasp")), false, nsuf)?;
            let mut affixes = [None; 6];
            for (k, key) in ["prefixes", "suffixes"].iter().enumerate() {
                let list = if k == 0 { &gd.prefixes } else { &gd.suffixes };
                for (j, a) in r.get(*key).and_then(|x| x.as_array()).cloned().unwrap_or_default().iter().take(3).enumerate() {
                    let id = find_affix(gd, list, &code, ilvl, a)?;
                    affixes[j * 2 + k] = id;
                    if let Some(x) = id.and_then(|i| list.get(i as usize - 1)) {
                        for m in &x.mods {
                            apply_prop(gd, &base, ilvl, m, &mut acc, &mut cx.warnings)?;
                        }
                    }
                }
            }
            if quality == "rare" { Quality::Rare { name1, name2, affixes } } else { Quality::Crafted { name1, name2, affixes } }
        }
        "unique" => {
            let r = named.unwrap();
            for p in &r.props {
                apply_prop(gd, &base, ilvl, p, &mut acc, &mut cx.warnings)?;
            }
            Quality::Unique(r.id)
        }
        "set" => {
            let r = named.unwrap();
            for p in &r.props {
                apply_prop(gd, &base, ilvl, p, &mut acc, &mut cx.warnings)?;
            }
            let mut mask = 0;
            for (k, tier) in r.aprops.iter().enumerate() {
                let mut a = Acc { rand_class: cx.class, ..Acc::default() };
                for p in tier {
                    apply_prop(gd, &base, ilvl, p, &mut a, &mut cx.warnings)?;
                }
                let l = finish_list(gd, a.stats)?;
                if !l.is_empty() {
                    mask |= 1 << k;
                    lists_extra.push(l);
                }
            }
            set_mask = Some(mask);
            Quality::Set(r.id)
        }
        other => return Err(format!("unknown quality '{other}'")),
    };
    for p in v.get("props").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        apply_prop(gd, &base, ilvl, &prop_from_json(&p), &mut acc, &mut cx.warnings)?;
    }
    for s in v.get("stats").and_then(|x| x.as_array()).cloned().unwrap_or_default() {
        explicit_stat(gd, &s, &mut acc)?;
    }
    // Sockets and socketed children.
    let mut children = Vec::new();
    for (i, c) in socketed_in.iter().enumerate() {
        let mut ch = build_item(cx, c)?;
        ch.mode = MODE_SOCKETED;
        ch.body_loc = 0;
        ch.x = i as u32;
        ch.y = 0;
        ch.page = 0;
        children.push(ch);
    }
    if let Some(rwname) = v.get("runeword").and_then(|x| x.as_str()) {
        let rw = find_runeword(gd, rwname).ok_or_else(|| format!("no enabled runeword named '{rwname}'"))?;
        let child_codes: Vec<String> = children.iter().map(|c| c.code_str()).collect();
        if child_codes.is_empty() {
            for r in &rw.runes {
                let mut ch = build_item(cx, &json!({ "code": r }))?;
                ch.mode = MODE_SOCKETED;
                ch.x = children.len() as u32;
                ch.page = 0;
                children.push(ch);
            }
        } else if child_codes != rw.runes {
            return Err(format!("runeword {} needs runes {:?}, the item has {:?}", rw.name, rw.runes, child_codes));
        }
        if !rw.itypes.iter().any(|t| gd.item_is(&code, t)) || rw.etypes.iter().any(|t| gd.item_is(&code, t)) {
            return Err(format!("runeword {} does not fit '{code}' (types {:?}, excluded {:?})", rw.name, rw.itypes, rw.etypes));
        }
        let mut a = Acc { rand_class: cx.class, ..Acc::default() };
        for p in &rw.props {
            apply_prop(gd, &base, ilvl, p, &mut a, &mut cx.warnings)?;
        }
        rw_list = Some(finish_list(gd, a.stats)?);
        runeword = Some(runeword_string_id(gd, rw).ok_or_else(|| format!("runeword {} has no string id", rw.key))?);
        it.flags |= F_RUNEWORD;
    }
    let ty_max = gd
        .types
        .get(&base.itype)
        .map(|t| if ilvl > 40 { t.max_sock[2] } else if ilvl > 25 { t.max_sock[1] } else { t.max_sock[0] })
        .unwrap_or(0);
    let allowed = ty_max.min(base.gem_sockets).min(base.inv_w * base.inv_h).min(6);
    let sockets = jint(v, "sockets").or(acc.sockets.map(|s| s.min(allowed))).or(if children.is_empty() { None } else { Some(children.len() as i64) });
    if let Some(n) = sockets {
        if n > allowed && !jbool(v, "force_sockets").unwrap_or(false) {
            return Err(format!("'{code}' at item level {ilvl} allows at most {allowed} sockets, {n} requested"));
        }
        if (children.len() as i64) > n {
            return Err(format!("'{code}' has {} socketed items but {n} sockets", children.len()));
        }
        if runeword.is_some() && children.len() as i64 != n {
            return Err(format!("runeword on '{code}' needs exactly {} sockets, the item has {n}", children.len()));
        }
        it.flags |= F_SOCKETED;
    }
    let ethereal = jbool(v, "ethereal").unwrap_or(false) || acc.ethereal;
    if ethereal {
        it.flags |= F_ETHEREAL;
        // The game's drops never make set, inferior or quest items, or items without
        // durability, ethereal. The flag still loads; the warning marks a state the game does not create.
        if matches!(quality.as_str(), "set" | "inferior" | "low") || base.quest || base.no_durability {
            cx.warnings.push(format!("'{code}': the game does not create ethereal {quality} items of this kind"));
        }
    }
    let armor = gd.item_is(&code, "armo");
    let weapon = gd.item_is(&code, "weap");
    let defense = if armor {
        let mut d = base.max_ac;
        for _ in 0..acc.def_bumps {
            d = (d + 1).max(base.max_ac + 1);
        }
        if ethereal {
            d = d * 3 / 2;
        }
        Some(jint(v, "defense").unwrap_or(d))
    } else {
        None
    };
    let (max_dur, cur_dur) = if armor || weapon {
        // On creation every weapon and armor gets the row's durability as its
        // maximum; `nodurability` (bows, crossbows, throwing weapons) only stops the item losing it.
        let mut m = base.durability;
        if ethereal && m > 0 {
            m = m / 2 + 1;
        }
        let m = jint(v, "max_durability").unwrap_or(m);
        let c = jint(v, "durability").unwrap_or(m * (100 + acc.dur_pct) / 100);
        (Some(m), if m != 0 { Some(c) } else { None })
    } else {
        (None, None)
    };
    let quantity = if base.stackable { Some(jint(v, "quantity").unwrap_or(base.max_stack).clamp(0, 511) as u32) } else { None };
    let gfx = match gd.types.get(&base.itype).map(|t| t.var_inv_gfx).unwrap_or(0) {
        0 => None,
        n => Some(jint(v, "gfx").map(|g| g as u32).unwrap_or_else(|| cx.rng.below(n as u32))),
    };
    let mut lists = vec![finish_list(gd, acc.stats)?];
    lists.extend(lists_extra);
    if let Some(l) = rw_list {
        lists.push(l);
    }
    it.ext = Some(Extended {
        n_socketed: children.len() as u32,
        seed: jint(v, "seed").map(|s| s as u32).unwrap_or_else(|| cx.rng.next() as u32),
        ilvl: ilvl as u32,
        quality: q,
        gfx,
        auto_affix: None,
        runeword,
        defense,
        max_dur,
        cur_dur,
        gold: None,
        quantity,
        sockets: sockets.map(|n| n as u32),
        set_mask,
        lists,
    });
    it.socketed = children;
    check_item(&it, gd)?;
    Ok(it)
}

fn count_rare_prefixes(gd: &GameData) -> usize {
    // rare_names = [null] + raresuffix rows + rareprefix rows; the prefix count is recorded at load time.
    gd.rare_prefix_count
}

// ---------------------------------------------------------------------------------------------------------------
// Placement.

pub fn equip_slot(s: &str) -> Option<u32> {
    Some(match s.to_ascii_lowercase().as_str() {
        "head" | "helm" => 1,
        "neck" | "amulet" | "amu" => 2,
        "torso" | "body" | "armor" | "chest" => 3,
        "rarm" | "right_hand" | "weapon" | "right" => 4,
        "larm" | "left_hand" | "shield" | "left" | "offhand" => 5,
        "rring" | "right_ring" | "ring1" => 6,
        "lring" | "left_ring" | "ring2" => 7,
        "belt" | "waist" => 8,
        "feet" | "boots" => 9,
        "gloves" | "hands" => 10,
        "rarm2" | "swap_right" | "swap_weapon" => 11,
        "larm2" | "swap_left" | "swap_shield" => 12,
        _ => return None,
    })
}

struct Grid {
    w: u32,
    h: u32,
    cells: Vec<bool>,
}

impl Grid {
    fn new(w: u32, h: u32) -> Grid {
        Grid { w, h, cells: vec![false; (w * h) as usize] }
    }
    fn fits(&self, x: u32, y: u32, iw: u32, ih: u32) -> bool {
        if x + iw > self.w || y + ih > self.h {
            return false;
        }
        (y..y + ih).all(|yy| (x..x + iw).all(|xx| !self.cells[(yy * self.w + xx) as usize]))
    }
    fn take(&mut self, x: u32, y: u32, iw: u32, ih: u32) {
        for yy in y..y + ih {
            for xx in x..x + iw {
                self.cells[(yy * self.w + xx) as usize] = true;
            }
        }
    }
    fn find(&self, iw: u32, ih: u32) -> Option<(u32, u32)> {
        for x in 0..self.w {
            for y in 0..self.h {
                if self.fits(x, y, iw, ih) {
                    return Some((x, y));
                }
            }
        }
        None
    }
}

/// Places items: "slot" (equipped), "belt" (slot index or "auto"), or "where": inventory|stash|cube with optional "at": [x, y].
fn place_items(cx: &mut Ctx, entries: &[Value], merc: bool, existing: &[Item]) -> Result<Vec<Item>, String> {
    let gd = cx.gd;
    let mut grids: HashMap<u32, Grid> = HashMap::from([(1, Grid::new(10, 4)), (5, Grid::new(6, 8)), (4, Grid::new(3, 4))]);
    let mut equipped: HashMap<u32, String> = HashMap::new();
    let mut belt_used = [false; 16];
    let mut out = Vec::new();
    let mut belt_cap = 4usize;
    for it in existing {
        let code = it.code_str();
        let (iw, ih) = gd.items.get(&code).map(|b| (b.inv_w.max(1) as u32, b.inv_h.max(1) as u32)).unwrap_or((1, 1));
        match it.mode {
            MODE_EQUIP => {
                equipped.insert(it.body_loc, code.clone());
                if it.body_loc == 8 {
                    if let Some(b) = gd.items.get(&code) {
                        belt_cap = gd.belt_boxes.get(b.belt_rows as usize).copied().unwrap_or(4) as usize;
                    }
                }
            }
            MODE_BELT => belt_used[(it.x as usize).min(15)] = true,
            MODE_STORED => {
                if let Some(g) = grids.get_mut(&it.page) {
                    if g.fits(it.x, it.y, iw, ih) {
                        g.take(it.x, it.y, iw, ih);
                    }
                }
            }
            _ => {}
        }
    }
    for e in entries {
        if let Some(s) = jstr(e, "slot") {
            if equip_slot(s) == Some(8) {
                let named = |k: &str, list: &'static str| {
                    let list = if list == "u" { &gd.uniques } else { &gd.sets };
                    jstr(e, k).and_then(|n| find_named(gd, list, n)).map(|r| r.code.clone())
                };
                let code = jstr(e, "code").map(str::to_string).or_else(|| named("unique", "u")).or_else(|| named("set", "s")).unwrap_or_default();
                let code = code.as_str();
                if let Some(b) = gd.items.get(code) {
                    belt_cap = gd.belt_boxes.get(b.belt_rows as usize).copied().unwrap_or(4) as usize;
                }
            }
        }
    }
    for e in entries {
        let count = jint(e, "count").unwrap_or(1).max(1);
        for _ in 0..count {
            let mut it = build_item(cx, e)?;
            let code = it.code_str();
            let base = gd.items.get(&code).cloned();
            let (iw, ih) = base.as_ref().map(|b| (b.inv_w.max(1) as u32, b.inv_h.max(1) as u32)).unwrap_or((1, 1));
            if let Some(s) = jstr(e, "slot") {
                let loc = equip_slot(s).ok_or_else(|| format!("unknown equip slot '{s}'"))?;
                if let Some(prev) = equipped.insert(loc, code.clone()) {
                    return Err(format!("slot '{s}' holds both {prev} and {code}"));
                }
                it.mode = MODE_EQUIP;
                it.body_loc = loc;
                it.x = loc;
                it.y = 0;
                it.page = 0;
            } else if e.get("belt").is_some() && !merc {
                let slot = match jint(e, "belt") {
                    Some(n) => n as usize,
                    None => (0..belt_cap).find(|i| !belt_used[*i]).ok_or_else(|| format!("belt is full ({belt_cap} slots) for {code}"))?,
                };
                if slot >= belt_cap || belt_used[slot] {
                    return Err(format!("belt slot {slot} is used or outside the belt ({belt_cap} slots)"));
                }
                if !base.as_ref().and_then(|b| gd.types.get(&b.itype)).is_some_and(|t| t.beltable) {
                    cx.warnings.push(format!("{code} in the belt is not a potion"));
                }
                belt_used[slot] = true;
                it.mode = MODE_BELT;
                it.body_loc = 0;
                it.x = slot as u32;
                it.y = 0;
                it.page = 0;
            } else {
                if merc {
                    return Err(format!("mercenary items must be equipped ('slot'): {code}"));
                }
                let page = match jstr(e, "where").unwrap_or("inventory").to_ascii_lowercase().as_str() {
                    "inventory" | "inv" => 1,
                    "stash" => 5,
                    "cube" => 4,
                    w => return Err(format!("unknown location '{w}'")),
                };
                let g = grids.get_mut(&page).unwrap();
                let (x, y) = match e.get("at").and_then(|a| a.as_array()) {
                    Some(a) if a.len() == 2 && count == 1 => (a[0].as_u64().unwrap_or(0) as u32, a[1].as_u64().unwrap_or(0) as u32),
                    _ => g.find(iw, ih).ok_or_else(|| format!("no room for {code} ({iw}x{ih}) on page {page}"))?,
                };
                if !g.fits(x, y, iw, ih) {
                    return Err(format!("{code} ({iw}x{ih}) does not fit at {x},{y} on page {page}"));
                }
                g.take(x, y, iw, ih);
                it.mode = MODE_STORED;
                it.body_loc = 0;
                it.x = x;
                it.y = y;
                it.page = page;
            }
            out.push(it);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Character.

const DIFFS: [&str; 3] = ["normal", "nightmare", "hell"];

fn diff_list(v: Option<&Value>, default_all: bool) -> Result<[bool; 3], String> {
    match v {
        None => Ok([default_all; 3]),
        Some(Value::Bool(b)) => Ok([*b; 3]),
        Some(Value::String(s)) if s == "all" => Ok([true; 3]),
        Some(Value::String(s)) if s == "none" => Ok([false; 3]),
        Some(Value::String(s)) => {
            let i = DIFFS.iter().position(|d| d == s).ok_or_else(|| format!("unknown difficulty '{s}'"))?;
            Ok(std::array::from_fn(|k| k <= i))
        }
        Some(Value::Array(a)) => {
            let mut r = [false; 3];
            for x in a {
                let s = x.as_str().unwrap_or("");
                r[DIFFS.iter().position(|d| *d == s).ok_or_else(|| format!("unknown difficulty '{s}'"))?] = true;
            }
            Ok(r)
        }
        Some(x) => Err(format!("bad difficulty list {x}")),
    }
}

/// Quest words of one difficulty, all quests completed (Trevin Beattie's notes for Act V access).
fn complete_quests(head: &mut [u8], d: usize) {
    let mut set = |w: usize, v: u16| {
        let o = QUEST_OFF + d * 96 + w * 2;
        head[o..o + 2].copy_from_slice(&v.to_le_bytes());
    };
    // Act intros (Warriv, Jerhyn, Hratli, Tyrael) and act-completed words.
    for w in [0, 7, 8, 15, 16, 23, 24, 28] {
        set(w, 1);
    }
    // Quests: rewards granted (bit 0) and the quest-log update seen (bit 12); the cow-king bit (A1Q4 bit 10) stays clear.
    for w in (1..=6).chain(9..=14).chain(17..=22).chain(25..=27).chain(35..=40) {
        set(w, 0x1001);
    }
    // Prison of Ice (A5Q3, word 37): scroll given (custom 4, bit 8) and read (custom 3, bit 7). The game
    // grants +10 to all four resistances per difficulty with bit 7 when an expansion game is joined.
    set(37, 0x1001 | 0x80 | 0x100);
    // Set after Terror's End and talking to Cain in an expansion game (Act V access).
    set(32, 1);
}

/// First byte of the per-difficulty NPC introduction bit fields (8 bytes each) of the "w4" NPC section.
/// The section starts at 713 with the magic 0x7701 and its size 0x34; the introduction bits start 4
/// bytes in, then the welcome-back bits 28 bytes in (741), 8 bytes per difficulty each (Trevin Beattie's v1.09
/// format, public documentation).
const NPC_INTRO_OFF: usize = 717;

/// The server's NPC introduction bits: (monstats hcIdx, bit, act). Bits are LSB-first per byte,
/// which matches every legible name of Trevin Beattie's table (bit 1 Gheed ... byte 718 bit 7 Greiz). The act is the
/// town of the installed monstats row (`cain5` is the Rogue Encampment Cain, `cain2`..`cain4` and `cain6` the later
/// towns, `meshif1` Lut Gholein, `meshif2` the Kurast Docks).
const NPC_INTRO_BITS: [(u16, u8, u8); 34] = [
    (147, 1, 1), (148, 2, 1), (150, 3, 1), (155, 4, 1), (154, 5, 1), (265, 6, 1),
    (175, 7, 2), (176, 8, 2), (177, 9, 2), (178, 10, 2), (202, 11, 2), (200, 12, 2), (210, 13, 2), (201, 14, 2),
    (198, 15, 2), (199, 16, 2), (244, 17, 2),
    (245, 18, 3), (252, 21, 3), (253, 22, 3), (254, 23, 3), (255, 24, 3), (264, 27, 3), (297, 28, 3),
    (246, 19, 4), (251, 20, 4), (256, 25, 4), (257, 26, 4),
    (511, 29, 5), (512, 30, 5), (513, 31, 5), (514, 32, 5), (515, 33, 5), (520, 34, 5),
];

/// `D2HERO_NPC_INTROS=0` leaves the NPC introduction bits clear.
fn npc_intros_on() -> bool {
    std::env::var("D2HERO_NPC_INTROS").map_or(true, |v| v.trim() != "0")
}

/// The act's last quest word of difficulty `d` has its "rewards granted" bit (act 1-3: words 6, 14, 22; act 4: 27;
/// act 5: 40, the words `complete_quests` writes).
fn act_completed(head: &[u8], d: usize, act: u8) -> bool {
    let w = match act {
        1 => 6,
        2 => 14,
        3 => 22,
        4 => 27,
        _ => 40,
    };
    let o = QUEST_OFF + d * 96 + w * 2;
    u16::from_le_bytes([head[o], head[o + 1]]) & 1 != 0
}

/// Marks every NPC of each completed act of difficulty `d` as introduced, as a played character that
/// talked to them would be: the server then offers no introduction text (type-0 0x27 row) and no "!" for it. After
/// Act V the Harrogath NPCs' congratulations count as heard too. The
/// welcome-back bits (741+, "yet to be welcomed back by", cleared by the client's 0x4D) stay clear: nothing pending.
fn introduce_npcs(head: &mut [u8], d: usize) {
    if !npc_intros_on() {
        return;
    }
    for (_, bit, act) in NPC_INTRO_BITS {
        if act_completed(head, d, act) {
            head[NPC_INTRO_OFF + d * 8 + usize::from(bit / 8)] |= 1 << (bit % 8);
        }
    }
    // Eve of Destruction (A5Q6, word 40): after Baal's reward each Harrogath NPC congratulates the hero once, as a
    // type-0 text (Larzuk 20178). The message sets its NPC's flag: Larzuk "enter area" (bit 4), Cain
    // custom 1 (5), Malah custom 2 (6), Tyrael custom 3 (7), Qual-Kehk custom 4 (8), Anya custom 5 (9). Custom 6 (Cain's
    // closing text) is set by the server on join.
    if act_completed(head, d, 5) {
        let o = QUEST_OFF + d * 96 + 40 * 2;
        let w = u16::from_le_bytes([head[o], head[o + 1]]) | 0x03F0;
        head[o..o + 2].copy_from_slice(&w.to_le_bytes());
    }
}

pub struct Built {
    pub save: Save,
    pub summary: Value,
}

pub fn build_save(gd: &GameData, lo: &Value, rng: Rng) -> Result<(Built, Vec<String>), String> {
    let mut cx = Ctx { gd, rng, warnings: Vec::new(), class: None };
    let name = jstr(lo, "name").ok_or("loadout needs 'name'")?.to_string();
    if name.len() < 2 || name.len() > 15 || !name.chars().next().unwrap().is_ascii_alphabetic() || !name.chars().all(|c| c.is_ascii_alphabetic() || c == '-' || c == '_') || name.chars().filter(|c| *c == '-' || *c == '_').count() > 1 {
        return Err(format!("character name '{name}': 2-15 letters, at most one '-' or '_', starting with a letter"));
    }
    let cls_name = jstr(lo, "class").ok_or("loadout needs 'class'")?;
    let cls: ClassStats = gd.class_by_name(cls_name).ok_or_else(|| format!("unknown class '{cls_name}'"))?.clone();
    cx.class = Some(cls.id as u32);
    let level = jint(lo, "level").unwrap_or(99).clamp(1, 99) as usize;
    let expansion = jbool(lo, "expansion").unwrap_or(true);
    if !expansion && cls.id >= 5 {
        return Err(format!("{} needs an expansion character", cls.name));
    }
    let quests = diff_list(lo.get("quests"), true)?;
    let wps = diff_list(lo.get("waypoints"), true)?;

    let mut head = vec![0u8; HEAD_LEN];
    head[0..4].copy_from_slice(&[0x55, 0xAA, 0x55, 0xAA]);
    head[4..8].copy_from_slice(&96u32.to_le_bytes());
    head[20..20 + name.len()].copy_from_slice(name.as_bytes());
    head[36] = if expansion { 0x20 } else { 0 } | if jbool(lo, "hardcore").unwrap_or(false) { 0x04 } else { 0 };
    let done = quests.iter().take_while(|q| **q).count() as u8;
    head[37] = jint(lo, "progression").map(|p| p as u8).unwrap_or(if expansion { done * 5 } else { done * 4 });
    head[40] = cls.id;
    head[41] = 0x10;
    head[42] = 0x1E;
    head[43] = level as u8;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
    head[48..52].copy_from_slice(&now.to_le_bytes());
    head[52..56].fill(0xFF);
    for k in 0..16 {
        head[56 + k * 4..60 + k * 4].copy_from_slice(&0xFFFFu32.to_le_bytes());
    }
    head[136..168].fill(0xFF);
    let dsel = jstr(lo, "difficulty").map(|d| DIFFS.iter().position(|x| *x == d).ok_or_else(|| format!("unknown difficulty '{d}'"))).transpose()?.unwrap_or(0);
    let act = (jint(lo, "act").unwrap_or(1).clamp(1, if expansion { 5 } else { 4 }) - 1) as u8;
    head[168 + dsel] = 0x80 | act;
    head[171..175].copy_from_slice(&(cx.rng.next() as u32).to_le_bytes());
    head[335..339].copy_from_slice(b"Woo!");
    head[339..343].copy_from_slice(&6u32.to_le_bytes());
    head[343..345].copy_from_slice(&0x012Au16.to_le_bytes());
    head[633..635].copy_from_slice(b"WS");
    head[635..639].copy_from_slice(&1u32.to_le_bytes());
    head[639..641].copy_from_slice(&0x50u16.to_le_bytes());
    for d in 0..3 {
        head[641 + d * 24] = 2;
        head[642 + d * 24] = 1;
    }
    head[713..715].copy_from_slice(&[0x01, 0x77]);
    head[715..717].copy_from_slice(&0x34u16.to_le_bytes());

    let mut save = Save::new(head, vec![0; 30], expansion);
    for d in 0..3 {
        if quests[d] {
            complete_quests(&mut save.head, d);
            introduce_npcs(&mut save.head, d);
        }
        save.set_waypoints(d, if wps[d] { 0x7F_FFFF_FFFF } else { 1 });
    }

    // Attributes, life, mana, stamina (charstats.txt, quarter units; stored values are << 8).
    let lam = quests.iter().filter(|q| **q).count() as i64;
    let a = lo.get("attributes").cloned().unwrap_or(json!({}));
    let str_ = jint(&a, "strength").unwrap_or(cls.str_);
    let dex = jint(&a, "dexterity").unwrap_or(cls.dex);
    let ene = jint(&a, "energy").unwrap_or(cls.int);
    let spent_other = (str_ - cls.str_) + (dex - cls.dex) + (ene - cls.int);
    let avail = 5 * (level as i64 - 1) + 5 * lam;
    let vit = jint(&a, "vitality").unwrap_or(cls.vit + (avail - spent_other).max(0));
    let spent = spent_other + (vit - cls.vit);
    let stat_points = jint(lo, "stat_points").unwrap_or((avail - spent).max(0));
    if spent > avail {
        cx.warnings.push(format!("attributes use {spent} points, a level {level} character with {lam} Lam Esen rewards has {avail}"));
    }
    let lv = level as i64 - 1;
    let life = jint(lo, "life").map(|l| l << 8).unwrap_or(((cls.vit + cls.hpadd) << 8) + lv * cls.life_per_level * 64 + (vit - cls.vit) * cls.life_per_vit * 64);
    let mana = jint(lo, "mana").map(|l| l << 8).unwrap_or((cls.int << 8) + lv * cls.mana_per_level * 64 + (ene - cls.int) * cls.mana_per_magic * 64);
    let stamina = jint(lo, "stamina").map(|l| l << 8).unwrap_or((cls.stamina << 8) + lv * cls.stamina_per_level * 64 + (vit - cls.vit) * cls.stamina_per_vit * 64);
    // experience.txt row N is the threshold for level N + 1.
    let exp = gd.experience.get(level - 1).map(|e| e[cls.id as usize]).unwrap_or(0) as i64;
    let exp = jint(lo, "experience").unwrap_or(if level > 1 { exp } else { 0 });
    let gold = jint(lo, "gold").unwrap_or(0).min(level as i64 * 10000);
    let stash_gold = jint(lo, "stash_gold").unwrap_or(0);

    // Skills.
    let sk = lo.get("skills").cloned().unwrap_or(json!({"all": 20}));
    let all = jint(&sk, "all").unwrap_or(0).clamp(0, 255) as u8;
    for (i, id) in cls.skills.iter().enumerate().take(30) {
        save.skills[i] = all;
        let _ = id;
    }
    if let Some(o) = sk.as_object() {
        for (k, v) in o {
            if k == "all" {
                continue;
            }
            let id = gd.skill_id(k).ok_or_else(|| format!("unknown skill '{k}'"))?;
            let i = cls.skills.iter().position(|s| *s == id).ok_or_else(|| format!("'{k}' is not a {} skill", cls.name))?;
            save.skills[i] = v.as_u64().unwrap_or(0).min(255) as u8;
        }
    }
    let spent_sk: i64 = save.skills.iter().map(|r| *r as i64).sum();
    let avail_sk = lv + 4 * lam;
    let skill_points = jint(lo, "skill_points").unwrap_or((avail_sk - spent_sk).max(0));
    for (i, id) in cls.skills.iter().enumerate() {
        let max = gd.skill_info.get(id).map(|s| s.max_level).unwrap_or(20);
        if save.skills[i] as i64 > max && max > 0 {
            cx.warnings.push(format!("{} hard rank {} exceeds skills.txt maxlvl {max}", gd.skill_names.get(id).cloned().unwrap_or_default(), save.skills[i]));
        }
    }

    for (id, v) in [
        (0, str_),
        (1, ene),
        (2, dex),
        (3, vit),
        (4, stat_points),
        (5, skill_points),
        (6, life),
        (7, life),
        (8, mana),
        (9, mana),
        (10, stamina),
        (11, stamina),
        (12, level as i64),
        (13, exp),
        (14, gold),
        (15, stash_gold),
    ] {
        if v < 0 {
            return Err(format!("character stat {id} is negative ({v})"));
        }
        if v != 0 {
            save.stats.push(CharStat { id, param: 0, value: v as u32 });
        }
    }

    let items: Vec<Value> = lo.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    save.replace_items(place_items(&mut cx, &items, false, &[])?);

    if let Some(m) = lo.get("mercenary").filter(|m| !m.is_null()) {
        if !expansion {
            return Err("mercenary items need an expansion character".into());
        }
        set_merc(&mut cx, &mut save, m, level)?;
    }

    let summary = summarize(gd, &save, &cls);
    Ok((Built { save, summary }, cx.warnings))
}

fn set_merc(cx: &mut Ctx, save: &mut Save, m: &Value, level: usize) -> Result<(), String> {
    let gd = cx.gd;
    let id = jint(m, "id").unwrap_or(10) as u32;
    let mlevel = jint(m, "level").unwrap_or(level as i64 - 1).clamp(1, 98);
    let row = gd.hirelings.iter().find(|h| h.id == id && h.version == 100).ok_or_else(|| format!("hireling.txt has no expansion hireling with Id {id}"))?;
    let digits = |s: &str| num(s.trim_start_matches(|c: char| c.is_ascii_alphabetic())).unwrap_or(0);
    let names = (digits(&row.name_last) - digits(&row.name_first) + 1).max(1);
    let name_id = jint(m, "name_id").unwrap_or(cx.rng.below(names as u32) as i64);
    let mexp = row.exp_per_level * mlevel * mlevel * (mlevel + 1);
    let mut seed = cx.rng.next() as u32;
    if seed == 0 {
        seed = 1;
    }
    let mitems: Vec<Value> = m.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let items = place_items(cx, &mitems, true, &[])?;
    save.replace_merc(seed, name_id as u16, id as u16, mexp.min(u32::MAX as i64) as u32, items);
    Ok(())
}

/// Edits an existing save: any of name, level, experience, attributes, stat_points, skill_points, life, mana,
/// stamina, skills, gold, stash_gold, waypoints, quests, mercenary, "replace_items" and "items" (added).
pub fn apply_patch(gd: &GameData, save: &mut Save, p: &Value, rng: Rng) -> Result<Vec<String>, String> {
    let mut cx = Ctx { gd, rng, warnings: Vec::new(), class: Some(save.class() as u32) };
    let cls = gd.classes.get(save.class() as usize).ok_or("unknown class in the save")?.clone();
    if let Some(n) = jstr(p, "name") {
        save.set_name(n);
    }
    if let Some(l) = jint(p, "level") {
        let l = l.clamp(1, 99) as usize;
        save.head[43] = l as u8;
        save.set_stat(12, l as u32);
        let exp = gd.experience.get(l - 1).map(|e| e[cls.id as usize]).unwrap_or(0);
        save.set_stat(13, jint(p, "experience").map(|e| e as u32).unwrap_or(if l > 1 { exp } else { 0 }));
    } else if let Some(e) = jint(p, "experience") {
        save.set_stat(13, e as u32);
    }
    if let Some(a) = p.get("attributes") {
        for (k, id) in [("strength", 0), ("energy", 1), ("dexterity", 2), ("vitality", 3)] {
            if let Some(v) = jint(a, k) {
                save.set_stat(id, v as u32);
            }
        }
    }
    for (k, id, shift) in [("stat_points", 4, 0), ("skill_points", 5, 0), ("gold", 14, 0), ("stash_gold", 15, 0), ("life", 7, 8), ("mana", 9, 8), ("stamina", 11, 8)] {
        if let Some(v) = jint(p, k) {
            save.set_stat(id, (v as u32) << shift);
            if shift == 8 {
                save.set_stat(id - 1, (v as u32) << shift);
            }
        }
    }
    if let Some(sk) = p.get("skills") {
        if let Some(all) = jint(sk, "all") {
            for rank in save.skills.iter_mut().take(cls.skills.len()) {
                *rank = all.clamp(0, 255) as u8;
            }
        }
        for (k, v) in sk.as_object().into_iter().flatten().filter(|(k, _)| k.as_str() != "all") {
            let id = gd.skill_id(k).ok_or_else(|| format!("unknown skill '{k}'"))?;
            let i = cls.skills.iter().position(|s| *s == id).ok_or_else(|| format!("'{k}' is not a {} skill", cls.name))?;
            let rank = v.as_u64().unwrap_or(0).min(255) as u8;
            if let Some(stored_rank) = save.skills.get_mut(i) {
                *stored_rank = rank;
            } else if rank != 0 {
                save.skills.resize(i, 0);
                save.skills.push(rank);
            }
        }
    }
    if p.get("waypoints").is_some() {
        let w = diff_list(p.get("waypoints"), true)?;
        for d in 0..3 {
            let cur = save.waypoints(d);
            save.set_waypoints(d, if w[d] { 0x7F_FFFF_FFFF } else { cur });
        }
    }
    if p.get("quests").is_some() {
        let q = diff_list(p.get("quests"), true)?;
        for d in 0..3 {
            if q[d] {
                complete_quests(&mut save.head, d);
                introduce_npcs(&mut save.head, d);
            }
        }
        let done = q.iter().take_while(|x| **x).count() as u8;
        let exp = save.head[36] & 0x20 != 0;
        save.head[37] = save.head[37].max(if exp { done * 5 } else { done * 4 });
    }
    if jbool(p, "replace_items").unwrap_or(false) {
        save.replace_items(Vec::new());
    }
    let items: Vec<Value> = p.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    if !items.is_empty() {
        let added = place_items(&mut cx, &items, false, save.items())?;
        save.append_items(added);
    }
    if let Some(m) = p.get("mercenary").filter(|m| !m.is_null()) {
        if save.head[36] & 0x20 == 0 {
            return Err("mercenary items need an expansion character".into());
        }
        let lvl = save.level() as usize;
        set_merc(&mut cx, save, m, lvl)?;
    }
    Ok(cx.warnings)
}

// ---------------------------------------------------------------------------------------------------------------
// Summary of the equipment bonuses (presentation only; the game server computes the real values).

fn active_lists<'a>(gd: &GameData, items: &'a [Item]) -> Vec<&'a Vec<Stat>> {
    let mut set_counts: HashMap<String, usize> = HashMap::new();
    let worn = |it: &Item| it.mode == MODE_EQUIP && (1..=10).contains(&it.body_loc);
    for it in items.iter().filter(|i| worn(i)) {
        if let Some(Extended { quality: Quality::Set(id), .. }) = &it.ext {
            if let Some(r) = gd.sets.get(*id as usize) {
                *set_counts.entry(gd.set_of_item.get(&r.name).cloned().unwrap_or_default()).or_default() += 1;
            }
        }
    }
    let mut out = Vec::new();
    for it in items {
        let charm = it.mode == MODE_STORED && it.page == 1 && gd.item_is(&it.code_str(), "char");
        if !(worn(it) || charm) {
            continue;
        }
        let mut stack = vec![it];
        while let Some(x) = stack.pop() {
            if let Some(e) = &x.ext {
                out.push(&e.lists[0]);
                let mut k = 1;
                if let (Quality::Set(id), Some(mask)) = (&e.quality, e.set_mask) {
                    let n = gd.sets.get(*id as usize).and_then(|r| gd.set_of_item.get(&r.name)).and_then(|s| set_counts.get(s)).copied().unwrap_or(1);
                    for b in 0..5 {
                        if mask & (1 << b) != 0 {
                            if n >= b + 2 {
                                out.push(&e.lists[k]);
                            }
                            k += 1;
                        }
                    }
                }
                if e.runeword.is_some() {
                    out.push(e.lists.last().unwrap());
                }
            }
            stack.extend(x.socketed.iter());
        }
    }
    out
}

pub fn summarize(gd: &GameData, save: &Save, cls: &ClassStats) -> Value {
    let lists = active_lists(gd, save.items());
    let total = |name: &str, param: Option<u32>| -> i64 {
        let Some(id) = gd.stat_id(name) else { return 0 };
        lists.iter().flat_map(|l| l.iter()).filter(|s| s.id == id && param.is_none_or(|p| p == s.param)).map(|s| s.value).sum()
    };
    let all = total("item_allskills", None);
    let class = total("item_addclassskills", Some(cls.id as u32));
    let mut skills = Vec::new();
    // The skill level bonus as the engine adds it to a class skill: all skills, class skills, the skill page's tab,
    // "oskill" capped at 3, element, single skill.
    for (i, id) in cls.skills.iter().enumerate() {
        let info = gd.skill_info.get(id);
        let page = info.map(|s| s.page).unwrap_or(0);
        let tab = if page > 0 { total("item_addskill_tab", Some(cls.id as u32 * 8 + page as u32 - 1)) } else { 0 };
        let etype = info.map(|s| s.etype).unwrap_or(0);
        let elem = if etype > 0 { total("item_elemskill", Some(etype)) } else { 0 };
        let single = total("item_singleskill", Some(*id)) + total("item_nonclassskill", Some(*id)).min(3) + elem;
        let hard = save.skills.get(i).copied().unwrap_or(0) as i64;
        skills.push(json!({"skill": gd.skill_names.get(id), "hard": hard, "bonus": all + class + tab + single, "total": hard + all + class + tab + single}));
    }
    let res = |n: &str| total(n, None);
    json!({
        "name": save.name(),
        "class": cls.name,
        "level": save.level(),
        "items": save.items().len(),
        "merc_items": save.merc_items().map_or(0, <[Item]>::len),
        "plus_all_skills": all,
        "plus_class_skills": class,
        "fcr": total("item_fastercastrate", None),
        "fhr": total("item_fastergethitrate", None),
        "frw": total("item_fastermovevelocity", None),
        "ias": total("item_fasterattackrate", None),
        "plus_life": total("maxhp", None),
        "plus_mana": total("maxmana", None),
        "mana_percent": total("item_maxmana_percent", None),
        "resist": {"fire": res("fireresist"), "cold": res("coldresist"), "lightning": res("lightresist"), "poison": res("poisonresist")},
        // Item resistances in Hell: -100 penalty, capped at 75 plus the item maximum-resistance bonus (community
        // documentation); the Anya quest bonus is not included.
        "resist_hell": {
            "fire": (res("fireresist") - 100).min(75 + res("maxfireresist")),
            "cold": (res("coldresist") - 100).min(75 + res("maxcoldresist")),
            "lightning": (res("lightresist") - 100).min(75 + res("maxlightresist")),
            "poison": (res("poisonresist") - 100).min(75 + res("maxpoisonresist")),
        },
        "skills": skills,
        "life": save.stat(7).map(|v| v >> 8),
        "mana": save.stat(9).map(|v| v >> 8),
    })
}

/// The stat messages the server sends when this character joins a game, computed from the save:
/// - `attributes`: the 0x1D/0x1E/0x1F base stats (the unit's base stat list; life, mana
///   and stamina maxima in 1/256), plus the Prison of Ice resistance (+10 per difficulty whose
///   quest word 37 has custom flag 3, expansion games only) on ids 39/41/43/45;
/// - `vitals`: current life and mana;
/// - `skills_hard`: the class skills' hard levels as the 0x94 skill list carries them;
/// - `merc`: the hireling's stats (hireling.txt row by id, version and level, as the
///   server picks it) by stat id.
/// The item totals (`items`, from `summarize`) are applied by the game on top of these and are not in these messages.
pub fn packet_totals(gd: &GameData, save: &Save) -> Value {
    let cls = &gd.classes[save.class() as usize];
    let expansion = save.head[36] & 0x20 != 0;
    let mut attributes = serde_json::Map::new();
    for id in [0u32, 1, 2, 3, 4, 5, 7, 9, 11, 12, 13, 14, 15] {
        if let Some(v) = save.stat(id).filter(|v| *v != 0) {
            attributes.insert(id.to_string(), json!(v));
        }
    }
    let anya = (0..3)
        .filter(|d| {
            let o = QUEST_OFF + d * 96 + 37 * 2;
            u16::from_le_bytes([save.head[o], save.head[o + 1]]) & 0x80 != 0
        })
        .count() as u32
        * 10;
    if expansion && anya > 0 {
        for id in [39, 41, 43, 45] {
            attributes.insert(id.to_string(), json!(anya));
        }
    }
    // Current stamina is left out: the server refills it to the maximum with items and passive skills on load.
    let vitals = json!({
        "life": save.stat(6).unwrap_or(0) >> 8,
        "mana": save.stat(8).unwrap_or(0) >> 8,
    });
    let skills_hard: serde_json::Map<String, Value> =
        cls.skills.iter().zip(&save.skills).map(|(id, l)| (id.to_string(), json!(*l))).collect();
    let merc = save.merc_items().map(|_| merc_stats(gd, save, expansion));
    json!({
        "name": save.name(),
        "class": cls.name,
        "expansion": expansion,
        "attributes": attributes,
        "vitals": vitals,
        "skills_hard": skills_hard,
        "merc": merc,
        "items": summarize(gd, save, cls),
    })
}

fn merc_stats(gd: &GameData, save: &Save, expansion: bool) -> Value {
    let h = &save.head;
    let id = u16::from_le_bytes([h[185], h[186]]) as u32;
    let exp = u32::from_le_bytes(h[187..191].try_into().unwrap()) as i64;
    let version = if expansion { 100 } else { 0 };
    let rows: Vec<&crate::tables::Hireling> = gd.hirelings.iter().filter(|r| r.id == id && r.version == version).collect();
    let Some(first) = rows.first() else { return json!({"error": format!("no hireling.txt row for id {id}")}) };
    let row_for = |level: i64| rows.iter().copied().take_while(|r| r.level <= level).last().unwrap_or(first);
    let need = |level: i64, per: i64| per * level * level * (level + 1);
    // The level whose threshold the stored experience reaches.
    let mut level = 1;
    while level < 99 && exp >= need(level + 1, row_for(level + 1).exp_per_level) {
        level += 1;
    }
    let r = row_for(level);
    let ups = level - r.level;
    let resist = (r.resist + ups * r.resist_lvl / 4).max(0);
    let hp = ((r.hp << 8) + ups * (r.hp_lvl << 8)).max(40 << 8);
    json!({
        "hireling_id": id,
        "hireling_row_level": r.level,
        "12": level,
        "13": exp,
        "0": (r.str_ + ups * r.str_lvl / 8).max(10),
        "2": (r.dex + ups * r.dex_lvl / 8).max(10),
        // Current life (6) is left out: the server sets it to the maximum with the merc's items after loading them.
        "7": hp,
        "31": (r.def + ups * r.def_lvl).max(0),
        "21": (r.dmg_min + ups * r.dmg_lvl / 8).max(0),
        "22": (r.dmg_max + ups * r.dmg_lvl / 8).max(1),
        "39": resist, "41": resist, "43": resist, "45": resist,
    })
}

#[cfg(test)]
mod npc_intro_tests {
    use super::*;

    #[test]
    fn completed_acts_mark_their_npcs_introduced_and_leave_welcome_bits_clear() {
        let mut head = vec![0u8; HEAD_LEN];
        complete_quests(&mut head, 0);
        introduce_npcs(&mut head, 0);
        // Bits 1..=34 of Normal: Gheed (bit 1) .. Cain in Harrogath (bit 34); bit 0 is unused.
        assert_eq!(&head[717..722], &[0xFE, 0xFF, 0xFF, 0xFF, 0x07]);
        assert!(head[722..741].iter().all(|b| *b == 0), "other difficulties untouched");
        assert!(head[741..765].iter().all(|b| *b == 0), "welcome-back bits stay clear");
        // Akara bit 2, Act III Cain (cain3) bit 18, Larzuk bit 29.
        assert_eq!(head[717] & 0x04, 0x04);
        assert_eq!(head[719] & 0x04, 0x04);
        assert_eq!(head[720] & 0x20, 0x20);
        // Eve of Destruction: rewards granted, quest log seen, the six congratulations heard.
        let o = QUEST_OFF + 40 * 2;
        assert_eq!(u16::from_le_bytes([head[o], head[o + 1]]), 0x13F1);
    }

    #[test]
    fn only_completed_acts_are_introduced() {
        let mut head = vec![0u8; HEAD_LEN];
        // Nightmare, Act I only (Sisters to the Slaughter, word 6, rewards granted).
        let o = QUEST_OFF + 96 + 6 * 2;
        head[o] = 1;
        introduce_npcs(&mut head, 1);
        assert_eq!(&head[725..730], &[0x7E, 0, 0, 0, 0]);
        assert!(head[717..725].iter().all(|b| *b == 0));
    }
}
