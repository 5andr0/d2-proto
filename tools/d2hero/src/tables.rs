//! The game server's own data tables, read at run time from its classic archives (never stored in the repo).

use d2_mpq::ArchiveSet;
use d2_items::item_codec::{ItemSaveData, ItemSaveLayout, ItemStatEncoding};
use d2_save::item_save::type_is;
pub use d2_tables::table::Table;
use d2_tables::txt_tables::{ITEM_TABLES, TxtSaveTables};
use d2_save::convert::{ClassicRows, Row};
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct StatDef {
    pub id: u32,
    pub name: String,
    pub save_bits: u32,
    pub save_add: i64,
    pub save_param_bits: u32,
    pub csv_bits: u32,
    pub csv_param: u32,
    pub encode: i64,
    pub val_shift: u32,
    pub desc_func: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseKind {
    Armor,
    Weapon,
    Misc,
}

#[derive(Clone, Debug)]
pub struct ItemBase {
    pub code: String,
    pub name: String,
    pub kind: BaseKind,
    pub itype: String,
    pub itype2: String,
    pub compact: bool,
    pub stackable: bool,
    pub min_stack: i64,
    pub max_stack: i64,
    pub max_ac: i64,
    pub durability: i64,
    pub no_durability: bool,
    pub gem_sockets: i64,
    pub inv_w: i64,
    pub inv_h: i64,
    pub quest: bool,
    pub quest_diff_check: bool,
    pub level: i64,
    pub req_str: i64,
    pub req_dex: i64,
    pub level_req: i64,
    pub belt_rows: i64,
    pub gem_apply_type: i64,
    pub min_ac: i64,
    pub min_dam: i64,
    pub max_dam: i64,
    pub min_dam2: i64,
    pub max_dam2: i64,
    pub min_mis_dam: i64,
    pub max_mis_dam: i64,
}

#[derive(Clone, Debug)]
pub struct ItemType {
    pub code: String,
    pub name: String,
    pub equiv: Vec<String>,
    pub var_inv_gfx: i64,
    pub max_sock: [i64; 3],
    pub class: String,
    pub throwable: bool,
    pub beltable: bool,
}

#[derive(Clone, Debug)]
pub struct PropSlot {
    pub set: i64,
    pub val: i64,
    pub func: i64,
    pub stat: String,
}

#[derive(Clone, Debug, Default)]
pub struct PropRoll {
    pub code: String,
    pub par: String,
    pub min: String,
    pub max: String,
}

#[derive(Clone, Debug)]
pub struct NamedRecord {
    /// The record id the save stores.
    pub id: u32,
    pub name: String,
    pub code: String,
    pub lvl: i64,
    pub props: Vec<PropRoll>,
    /// Set items only: the five partial-set bonus lists (aprop<N>a / aprop<N>b).
    pub aprops: Vec<Vec<PropRoll>>,
    pub add_func: i64,
}

#[derive(Clone, Debug)]
pub struct Runeword {
    pub row: usize,
    pub key: String,
    pub name: String,
    pub complete: bool,
    pub itypes: Vec<String>,
    pub etypes: Vec<String>,
    pub runes: Vec<String>,
    pub props: Vec<PropRoll>,
}

#[derive(Clone, Debug)]
pub struct Affix {
    pub id: u32,
    pub name: String,
    pub level: i64,
    pub itypes: Vec<String>,
    pub etypes: Vec<String>,
    pub mods: Vec<PropRoll>,
}

#[derive(Clone, Debug)]
pub struct ClassStats {
    pub id: u8,
    pub name: String,
    pub code: String,
    pub str_: i64,
    pub dex: i64,
    pub int: i64,
    pub vit: i64,
    pub stamina: i64,
    pub hpadd: i64,
    pub life_per_level: i64,
    pub stamina_per_level: i64,
    pub mana_per_level: i64,
    pub life_per_vit: i64,
    pub stamina_per_vit: i64,
    pub mana_per_magic: i64,
    pub stat_per_level: i64,
    pub skills: Vec<u32>,
    pub skill_names: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SkillInfo {
    pub id: u32,
    pub name: String,
    pub class: String,
    pub req_level: i64,
    pub max_level: i64,
    /// skilldesc.txt SkillPage (1-3, 0 = no page); the item_addskill_tab tab index is page - 1.
    pub page: i64,
    /// skills.txt EType as an ElemTypes.txt row index (0 = none): the item_elemskill parameter that raises it.
    pub etype: u32,
}

#[derive(Clone, Debug)]
pub struct Hireling {
    pub row: usize,
    pub name: String,
    pub subtype: String,
    pub version: i64,
    pub id: u32,
    pub difficulty: i64,
    pub level: i64,
    pub exp_per_level: i64,
    pub name_first: String,
    pub name_last: String,
    /// Base values and per-level gains (Str, Dex and Dmg per level in eighths, Resist per level in quarters).
    pub hp: i64,
    pub hp_lvl: i64,
    pub def: i64,
    pub def_lvl: i64,
    pub str_: i64,
    pub str_lvl: i64,
    pub dex: i64,
    pub dex_lvl: i64,
    pub dmg_min: i64,
    pub dmg_max: i64,
    pub dmg_lvl: i64,
    pub resist: i64,
    pub resist_lvl: i64,
}

/// Classic string tables (.tbl): global id -> (key, text).
pub struct Strings {
    pub by_key: HashMap<String, (u32, String)>,
}

fn parse_tbl(data: &[u8], base: u32, out: &mut HashMap<String, (u32, String)>) {
    if data.len() < 21 {
        return;
    }
    let n = u16::from_le_bytes([data[2], data[3]]) as usize;
    let hash_n = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
    let idx_off = 21;
    let hash_off = idx_off + n * 2;
    let cstr = |o: usize| -> String {
        let end = data[o.min(data.len())..].iter().position(|&b| b == 0).map(|p| o + p).unwrap_or(data.len());
        String::from_utf8_lossy(&data[o.min(end)..end]).into_owned()
    };
    for i in 0..n {
        let node = u16::from_le_bytes([data[idx_off + i * 2], data[idx_off + i * 2 + 1]]) as usize;
        if node >= hash_n {
            continue;
        }
        let h = hash_off + node * 17;
        if h + 17 > data.len() || data[h] == 0 {
            continue;
        }
        let key_off = u32::from_le_bytes(data[h + 7..h + 11].try_into().unwrap()) as usize;
        let str_off = u32::from_le_bytes(data[h + 11..h + 15].try_into().unwrap()) as usize;
        let key = cstr(key_off);
        // Later tables override earlier ones, as in the game (string < expansion < patch).
        out.insert(key, (base + i as u32, cstr(str_off)));
    }
}

pub struct GameData {
    pub source: String,
    pub stats: Vec<Option<StatDef>>,
    pub stat_by_name: HashMap<String, u32>,
    pub items: HashMap<String, ItemBase>,
    pub item_order: Vec<String>,
    pub types: HashMap<String, ItemType>,
    pub properties: HashMap<String, Vec<PropSlot>>,
    pub uniques: Vec<NamedRecord>,
    pub sets: Vec<NamedRecord>,
    pub runewords: Vec<Runeword>,
    pub prefixes: Vec<Affix>,
    pub suffixes: Vec<Affix>,
    pub rare_names: Vec<String>,
    /// Number of rareprefix.txt rows at the end of `rare_names`.
    pub rare_prefix_count: usize,
    /// belts.txt numboxes by row (armor.txt "belt" column).
    pub belt_boxes: Vec<i64>,
    /// setitems.txt index -> sets.txt set index.
    pub set_of_item: HashMap<String, String>,
    pub classes: Vec<ClassStats>,
    pub experience: Vec<[u32; 7]>,
    pub skill_names: HashMap<u32, String>,
    pub skill_info: HashMap<u32, SkillInfo>,
    pub skill_by_name: HashMap<String, u32>,
    pub hirelings: Vec<Hireling>,
    pub strings: Strings,
    pub record_counts: Vec<(String, usize, Option<usize>)>,
    /// The save columns of the stats and item bases.
    pub save_tables: TxtSaveTables,
    /// automagic.txt records.
    pub automagic_count: usize,
    /// monstats.txt records.
    pub monster_count: usize,
}

pub const CLASS_CODES: [&str; 7] = ["ama", "sor", "nec", "pal", "bar", "dru", "ass"];
pub const CLASS_NAMES: [&str; 7] = ["Amazon", "Sorceress", "Necromancer", "Paladin", "Barbarian", "Druid", "Assassin"];

fn rolls(t: &Table, row: &[String], prefix: &str, n: usize, par: &str, min: &str, max: &str) -> Vec<PropRoll> {
    (1..=n)
        .map(|i| PropRoll {
            code: t.get(row, &format!("{prefix}{i}")).to_string(),
            par: t.get(row, &format!("{par}{i}")).to_string(),
            min: t.get(row, &format!("{min}{i}")).to_string(),
            max: t.get(row, &format!("{max}{i}")).to_string(),
        })
        .filter(|p| !p.code.is_empty())
        .collect()
}

impl GameData {
    pub fn load(dir: &Path) -> Result<GameData, String> {
        let set = ArchiveSet::open_dir(dir)?;
        let read = |name: &str| -> Result<Table, String> {
            let path = format!("data\\global\\excel\\{name}");
            let (_, d) = set.read(&path)?.ok_or_else(|| format!("{path} is not in the archives"))?;
            Ok(Table::parse(name, &d))
        };
        let bin_count = |name: &str| -> Option<usize> {
            let path = format!("data\\global\\excel\\{name}");
            set.read(&path).ok().flatten().filter(|(_, d)| d.len() >= 4).map(|(_, d)| u32::from_le_bytes(d[0..4].try_into().unwrap()) as usize)
        };
        let mut record_counts = Vec::new();

        // ItemStatCost: ids are the explicit "ID" column.
        let isc = read("itemstatcost.txt")?;
        let mut stats: Vec<Option<StatDef>> = Vec::new();
        let mut stat_by_name = HashMap::new();
        for r in &isc.rows {
            let id_s = isc.get(r, "ID");
            let Ok(id) = id_s.trim().parse::<u32>() else { continue };
            let d = StatDef {
                id,
                name: isc.get(r, "Stat").to_string(),
                save_bits: isc.int(r, "Save Bits") as u32,
                save_add: isc.int(r, "Save Add"),
                save_param_bits: isc.int(r, "Save Param Bits") as u32,
                csv_bits: isc.int(r, "CSvBits") as u32,
                csv_param: isc.int(r, "CSvParam") as u32,
                encode: isc.int(r, "Encode"),
                val_shift: isc.int(r, "ValShift") as u32,
                desc_func: isc.int(r, "descfunc"),
            };
            if stats.len() <= id as usize {
                stats.resize(id as usize + 1, None);
            }
            stat_by_name.insert(d.name.to_ascii_lowercase(), id);
            stats[id as usize] = Some(d);
        }

        let it = read("itemtypes.txt")?;
        let mut types = HashMap::new();
        for r in &it.rows {
            let code = it.get(r, "Code").to_string();
            if code.is_empty() {
                continue;
            }
            let equiv = [it.get(r, "Equiv1"), it.get(r, "Equiv2")].iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect();
            types.insert(
                code.clone(),
                ItemType {
                    code,
                    name: it.get(r, "ItemType").to_string(),
                    equiv,
                    var_inv_gfx: it.int(r, "VarInvGfx"),
                    max_sock: [it.int(r, "MaxSock1"), it.int(r, "MaxSock25"), it.int(r, "MaxSock40")],
                    class: it.get(r, "Class").to_string(),
                    throwable: it.int(r, "Throwable") != 0,
                    beltable: it.int(r, "Beltable") != 0,
                },
            );
        }

        let mut items = HashMap::new();
        let mut item_order = Vec::new();
        for (file, kind) in [("weapons.txt", BaseKind::Weapon), ("armor.txt", BaseKind::Armor), ("misc.txt", BaseKind::Misc)] {
            let t = read(file)?;
            for r in t.records() {
                let code = t.get(r, "code").to_string();
                if code.is_empty() {
                    continue;
                }
                let b = ItemBase {
                    code: code.clone(),
                    name: t.get(r, "name").to_string(),
                    kind,
                    itype: t.get(r, "type").to_string(),
                    itype2: t.get(r, "type2").to_string(),
                    compact: t.int(r, "compactsave") != 0,
                    stackable: t.int(r, "stackable") != 0,
                    min_stack: t.int(r, "minstack"),
                    max_stack: t.int(r, "maxstack"),
                    max_ac: t.int(r, "maxac"),
                    durability: t.int(r, "durability"),
                    no_durability: t.int(r, "nodurability") != 0,
                    gem_sockets: t.int(r, "gemsockets"),
                    inv_w: t.int(r, "invwidth"),
                    inv_h: t.int(r, "invheight"),
                    quest: t.int(r, "quest") != 0,
                    quest_diff_check: t.int(r, "questdiffcheck") != 0,
                    level: t.int(r, "level"),
                    req_str: t.int(r, "reqstr"),
                    req_dex: t.int(r, "reqdex"),
                    level_req: t.int(r, "levelreq"),
                    belt_rows: if t.col("belt").is_some() { t.int(r, "belt") } else { 0 },
                    gem_apply_type: t.int(r, "gemapplytype"),
                    min_ac: t.int(r, "minac"),
                    min_dam: t.int(r, "mindam"),
                    max_dam: t.int(r, "maxdam"),
                    min_dam2: t.int(r, "2handmindam"),
                    max_dam2: t.int(r, "2handmaxdam"),
                    min_mis_dam: t.int(r, "minmisdam"),
                    max_mis_dam: t.int(r, "maxmisdam"),
                };
                item_order.push(code.clone());
                items.insert(code, b);
            }
        }

        let pt = read("properties.txt")?;
        let mut properties = HashMap::new();
        for r in &pt.rows {
            let code = pt.get(r, "code").to_string();
            if code.is_empty() || code == "Expansion" {
                continue;
            }
            let slots = (1..=7)
                .map(|i| PropSlot {
                    set: pt.int(r, &format!("set{i}")),
                    val: pt.int(r, &format!("val{i}")),
                    func: pt.int(r, &format!("func{i}")),
                    stat: pt.get(r, &format!("stat{i}")).to_string(),
                })
                .filter(|s| s.func != 0)
                .collect();
            properties.insert(code.to_ascii_lowercase(), slots);
        }

        let ut = read("uniqueitems.txt")?;
        let urec = ut.records();
        record_counts.push(("uniqueitems".into(), urec.len(), bin_count("uniqueitems.bin")));
        let uniques = urec
            .iter()
            .enumerate()
            .map(|(i, r)| NamedRecord {
                id: i as u32,
                name: ut.get(r, "index").to_string(),
                code: ut.get(r, "code").to_string(),
                lvl: ut.int(r, "lvl"),
                props: rolls(&ut, r, "prop", 12, "par", "min", "max"),
                aprops: Vec::new(),
                add_func: 0,
            })
            .collect();

        let st = read("setitems.txt")?;
        let srec = st.records();
        let set_of_item: HashMap<String, String> = srec.iter().map(|r| (st.get(r, "index").to_string(), st.get(r, "set").to_string())).collect();
        record_counts.push(("setitems".into(), srec.len(), bin_count("setitems.bin")));
        let sets = srec
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let aprops = (1..=5)
                    .map(|n| {
                        ["a", "b"]
                            .iter()
                            .map(|ab| PropRoll {
                                code: st.get(r, &format!("aprop{n}{ab}")).to_string(),
                                par: st.get(r, &format!("apar{n}{ab}")).to_string(),
                                min: st.get(r, &format!("amin{n}{ab}")).to_string(),
                                max: st.get(r, &format!("amax{n}{ab}")).to_string(),
                            })
                            .filter(|p| !p.code.is_empty())
                            .collect()
                    })
                    .collect();
                NamedRecord {
                    id: i as u32,
                    name: st.get(r, "index").to_string(),
                    code: st.get(r, "item").to_string(),
                    lvl: st.int(r, "lvl"),
                    props: rolls(&st, r, "prop", 9, "par", "min", "max"),
                    aprops,
                    add_func: st.int(r, "add func"),
                }
            })
            .collect();

        let rt = read("runes.txt")?;
        record_counts.push(("runes".into(), rt.records().len(), bin_count("runes.bin")));
        let runewords = rt
            .records()
            .iter()
            .enumerate()
            .map(|(i, r)| Runeword {
                row: i,
                key: rt.get(r, "Name").to_string(),
                name: rt.get(r, "Rune Name").to_string(),
                complete: rt.int(r, "complete") != 0,
                itypes: (1..=6).map(|k| rt.get(r, &format!("itype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                etypes: (1..=3).map(|k| rt.get(r, &format!("etype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                runes: (1..=6).map(|k| rt.get(r, &format!("Rune{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                props: rolls(&rt, r, "T1Code", 7, "T1Param", "T1Min", "T1Max"),
            })
            .collect();

        let prefixes = {
            let t = read("magicprefix.txt")?;
            let recs = t.records();
            record_counts.push(("magicprefix".into(), recs.len(), bin_count("magicprefix.bin")));
            recs.iter()
                .enumerate()
                .map(|(i, r)| Affix {
                    id: i as u32 + 1,
                    name: t.get(r, "Name").to_string(),
                    level: t.int(r, "level"),
                    itypes: (1..=7).map(|k| t.get(r, &format!("itype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                    etypes: (1..=5).map(|k| t.get(r, &format!("etype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                    mods: (1..=3)
                        .map(|k| PropRoll {
                            code: t.get(r, &format!("mod{k}code")).to_string(),
                            par: t.get(r, &format!("mod{k}param")).to_string(),
                            min: t.get(r, &format!("mod{k}min")).to_string(),
                            max: t.get(r, &format!("mod{k}max")).to_string(),
                        })
                        .filter(|p| !p.code.is_empty())
                        .collect(),
                })
                .collect::<Vec<_>>()
        };
        let suffixes = {
            let t = read("magicsuffix.txt")?;
            let recs = t.records();
            record_counts.push(("magicsuffix".into(), recs.len(), bin_count("magicsuffix.bin")));
            recs.iter()
                .enumerate()
                .map(|(i, r)| Affix {
                    id: i as u32 + 1,
                    name: t.get(r, "Name").to_string(),
                    level: t.int(r, "level"),
                    itypes: (1..=7).map(|k| t.get(r, &format!("itype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                    etypes: (1..=5).map(|k| t.get(r, &format!("etype{k}")).to_string()).filter(|s| !s.is_empty()).collect(),
                    mods: (1..=3)
                        .map(|k| PropRoll {
                            code: t.get(r, &format!("mod{k}code")).to_string(),
                            par: t.get(r, &format!("mod{k}param")).to_string(),
                            min: t.get(r, &format!("mod{k}min")).to_string(),
                            max: t.get(r, &format!("mod{k}max")).to_string(),
                        })
                        .filter(|p| !p.code.is_empty())
                        .collect(),
                })
                .collect::<Vec<_>>()
        };

        let mut rare_names = vec![String::new()];
        let mut rare_prefix_count = 0;
        for f in ["raresuffix.txt", "rareprefix.txt"] {
            let t = read(f)?;
            for r in &t.rows {
                let n = t.get(r, "name");
                if !n.is_empty() && n != "Expansion" {
                    rare_names.push(n.to_string());
                    if f == "rareprefix.txt" {
                        rare_prefix_count += 1;
                    }
                }
            }
        }
        let bt = read("belts.txt")?;
        let belt_boxes = bt.rows.iter().map(|r| bt.int(r, "numboxes")).collect();

        let sd = read("skilldesc.txt")?;
        let pages: HashMap<String, i64> = sd.rows.iter().map(|r| (sd.get(r, "skilldesc").to_string(), sd.int(r, "SkillPage"))).collect();
        let el = read("elemtypes.txt")?;
        let elem: HashMap<String, u32> = el.rows.iter().enumerate().map(|(i, r)| (el.get(r, "Code").to_ascii_lowercase(), i as u32)).collect();
        let sk = read("skills.txt")?;
        let mut skill_names = HashMap::new();
        let mut skill_info = HashMap::new();
        let mut skill_by_name = HashMap::new();
        let mut class_skills: HashMap<String, Vec<(u32, String)>> = HashMap::new();
        for r in &sk.rows {
            let Ok(id) = sk.get(r, "Id").trim().parse::<u32>() else { continue };
            let name = sk.get(r, "skill").to_string();
            skill_names.insert(id, name.clone());
            let cls = sk.get(r, "charclass");
            skill_by_name.entry(name.to_ascii_lowercase()).or_insert(id);
            skill_info.insert(id, SkillInfo { id, name: name.clone(), class: cls.to_string(), req_level: sk.int(r, "reqlevel"), max_level: sk.int(r, "maxlvl"), page: pages.get(sk.get(r, "skilldesc")).copied().unwrap_or(0), etype: elem.get(&sk.get(r, "EType").to_ascii_lowercase()).copied().unwrap_or(0) });
            if !cls.is_empty() {
                class_skills.entry(cls.to_string()).or_default().push((id, name));
            }
        }

        let cs = read("charstats.txt")?;
        let mut classes = Vec::new();
        for (i, code) in CLASS_CODES.iter().enumerate() {
            let r = cs.rows.iter().find(|r| cs.get(r, "class").eq_ignore_ascii_case(CLASS_NAMES[i])).ok_or_else(|| format!("charstats.txt has no {}", CLASS_NAMES[i]))?;
            let mut list = class_skills.get(*code).cloned().unwrap_or_default();
            list.sort_by_key(|(id, _)| *id);
            classes.push(ClassStats {
                id: i as u8,
                name: CLASS_NAMES[i].to_string(),
                code: code.to_string(),
                str_: cs.int(r, "str"),
                dex: cs.int(r, "dex"),
                int: cs.int(r, "int"),
                vit: cs.int(r, "vit"),
                stamina: cs.int(r, "stamina"),
                hpadd: cs.int(r, "hpadd"),
                life_per_level: cs.int(r, "LifePerLevel"),
                stamina_per_level: cs.int(r, "StaminaPerLevel"),
                mana_per_level: cs.int(r, "ManaPerLevel"),
                life_per_vit: cs.int(r, "LifePerVitality"),
                stamina_per_vit: cs.int(r, "StaminaPerVitality"),
                mana_per_magic: cs.int(r, "ManaPerMagic"),
                stat_per_level: cs.int(r, "StatPerLevel"),
                skills: list.iter().map(|(id, _)| *id).collect(),
                skill_names: list.iter().map(|(_, n)| n.clone()).collect(),
            });
        }

        let ex = read("experience.txt")?;
        let mut experience = Vec::new();
        for r in &ex.rows {
            let Ok(level) = ex.get(r, "Level").trim().parse::<usize>() else { continue };
            if experience.len() <= level {
                experience.resize(level + 1, [0u32; 7]);
            }
            for (i, n) in CLASS_NAMES.iter().enumerate() {
                experience[level][i] = ex.get(r, n).trim().parse().unwrap_or(0);
            }
        }

        let ht = read("hireling.txt")?;
        let hirelings = ht
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !ht.get(r, "Id").trim().is_empty())
            .map(|(i, r)| Hireling {
                row: i,
                name: ht.get(r, "Hireling").to_string(),
                subtype: ht.get(r, "SubType").to_string(),
                version: ht.int(r, "Version"),
                id: ht.int(r, "Id") as u32,
                difficulty: ht.int(r, "Difficulty"),
                level: ht.int(r, "Level"),
                exp_per_level: ht.int(r, "Exp/Lvl"),
                name_first: ht.get(r, "NameFirst").to_string(),
                name_last: ht.get(r, "NameLast").to_string(),
                hp: ht.int(r, "HP"),
                hp_lvl: ht.int(r, "HP/Lvl"),
                def: ht.int(r, "Defense"),
                def_lvl: ht.int(r, "Def/Lvl"),
                str_: ht.int(r, "Str"),
                str_lvl: ht.int(r, "Str/Lvl"),
                dex: ht.int(r, "Dex"),
                dex_lvl: ht.int(r, "Dex/Lvl"),
                dmg_min: ht.int(r, "Dmg-Min"),
                dmg_max: ht.int(r, "Dmg-Max"),
                dmg_lvl: ht.int(r, "Dmg/Lvl"),
                resist: ht.int(r, "Resist"),
                resist_lvl: ht.int(r, "Resist/Lvl"),
            })
            .collect();

        let save_tables = {
            let [w, a, m] = ITEM_TABLES.map(read);
            TxtSaveTables::from_tables(&isc, &it, [&w?, &a?, &m?])
        };
        let automagic_count = read("automagic.txt")?.records().len();
        let monster_count = read("monstats.txt")?.records().len();

        let mut by_key = HashMap::new();
        for (f, base) in [("string.tbl", 0u32), ("expansionstring.tbl", 20000), ("patchstring.tbl", 10000)] {
            if let Some((_, d)) = set.read(&format!("data\\local\\lng\\eng\\{f}"))? {
                parse_tbl(&d, base, &mut by_key);
            }
        }

        Ok(GameData {
            source: set.archives.iter().map(|a| a.name.clone()).collect::<Vec<_>>().join(", "),
            stats,
            stat_by_name,
            items,
            item_order,
            types,
            properties,
            uniques,
            sets,
            runewords,
            prefixes,
            suffixes,
            rare_names,
            rare_prefix_count,
            belt_boxes,
            set_of_item,
            classes,
            experience,
            skill_names,
            skill_info,
            skill_by_name,
            hirelings,
            strings: Strings { by_key },
            record_counts,
            save_tables,
            automagic_count,
            monster_count,
        })
    }

    pub fn stat(&self, id: u32) -> Option<&StatDef> {
        self.stats.get(id as usize).and_then(|s| s.as_ref())
    }

    pub fn stat_id(&self, name: &str) -> Option<u32> {
        if let Ok(n) = name.parse::<u32>() {
            return Some(n);
        }
        self.stat_by_name.get(&name.to_ascii_lowercase()).copied()
    }

    /// Item type equivalence as the engine checks it (Equiv1/Equiv2, recursively).
    pub fn type_is(&self, ty: &str, target: &str) -> bool {
        type_is(ty, target, |code| self.types.get(code).map(|t| t.equiv.as_slice()))
    }

    pub fn item_is(&self, code: &str, target: &str) -> bool {
        match self.items.get(code) {
            Some(b) => self.type_is(&b.itype, target) || (!b.itype2.is_empty() && self.type_is(&b.itype2, target)),
            None => false,
        }
    }

    /// A skill by id or by its skills.txt name (case-insensitive).
    pub fn skill_id(&self, s: &str) -> Option<u32> {
        let s = s.trim();
        if let Ok(n) = s.parse::<u32>() {
            return self.skill_info.contains_key(&n).then_some(n);
        }
        self.skill_by_name.get(&s.to_ascii_lowercase()).copied()
    }

    /// Strings-table id of a key (the classic engine's global string index).
    pub fn string_id(&self, key: &str) -> Option<u32> {
        self.strings.by_key.get(key).map(|(i, _)| *i)
    }

    pub fn text(&self, key: &str) -> String {
        self.strings.by_key.get(key).map(|(_, s)| s.clone()).unwrap_or_else(|| key.to_string())
    }

    pub fn class_by_name(&self, s: &str) -> Option<&ClassStats> {
        let s = s.to_ascii_lowercase();
        self.classes.iter().find(|c| c.name.to_ascii_lowercase() == s || c.code == s || c.id.to_string() == s)
    }
}

impl ItemSaveData for GameData {
    fn stat_encoding(&self, id: u32) -> Option<ItemStatEncoding<'_>> {
        let stat = self.stat(id)?;
        Some(ItemStatEncoding {
            name: &stat.name,
            save_bits: stat.save_bits,
            save_add: stat.save_add,
            save_param_bits: stat.save_param_bits,
        })
    }

    fn stat_id(&self, name: &str) -> Option<u32> {
        GameData::stat_id(self, name)
    }

    fn item_layout(&self, code: &str) -> Option<ItemSaveLayout> {
        let base = self.items.get(code)?;
        Some(ItemSaveLayout {
            stackable: base.stackable,
            quest: base.quest,
            quest_diff_check: base.quest_diff_check,
        })
    }

    fn item_is(&self, code: &str, target: &str) -> bool {
        GameData::item_is(self, code, target)
    }
}

impl ClassicRows for GameData {
    fn has(&self, row: Row, index: u32) -> bool {
        let i = index as usize;
        match row {
            // Affix ids count from 1; 0 is no affix.
            Row::MagicPrefix => i <= self.prefixes.len(),
            Row::MagicSuffix => i <= self.suffixes.len(),
            Row::AutoAffix => i <= self.automagic_count,
            Row::RareName => i < self.rare_names.len(),
            Row::UniqueItem => i < self.uniques.len(),
            Row::SetItem => i < self.sets.len(),
            Row::Monster => i < self.monster_count,
            Row::Runeword => self.runewords.iter().any(|r| crate::build::runeword_string_id(self, r) == Some(index)),
            Row::Skill => self.skill_names.contains_key(&index),
            Row::Hireling => self.hirelings.iter().any(|h| h.id == index),
        }
    }
}
