//! Classic .d2s v96 (1.10-1.14d) character saves.
//!
//! Layout: public documentation (github.com/krisives/d2s-format; Trevin Beattie's "Diablo II v1.09 Character
//! Save File Format"; dschu012/d2s). The 765-byte head (header, "Woo!" quests, "WS" waypoints, "w4" NPC flags)
//! is kept as bytes with typed accessors. The "gf" stats and "if" skills are encoded from their decoded values.
//! Item records that survive an edit are copied from the original save.

use crate::item::{Item, item_json, write_item};
use crate::tables::GameData;
use d2_save::item_save::{
    Corpse, ItemListRecords, ItemRecordTree, item_section_params, read_item_list_records,
    read_item_section_records,
};
use d2_save::save_header::{MAGIC, VERSION, checksum};
use d2_save::save_sections::{
    CountedCharacterSections, SAVED_SKILL_COUNT_OFFSET, encode_stats, read_quest_word,
    read_waypoint_mask, write_waypoint_mask,
};
pub use d2_save::save_sections::{CharStat, QUEST_OFF, STATS_OFFSET as HEAD_LEN};
use serde_json::{Value, json};

#[derive(Debug)]
pub enum VerificationError {
    Encode(String),
    Parse(String),
    ByteMismatch,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Save {
    pub head: Vec<u8>,
    pub stats: Vec<CharStat>,
    pub skills: Vec<u8>,
    items: Vec<Item>,
    /// None when the input omits the corpse list.
    corpses: Option<Vec<Corpse>>,
    /// "jf" section: None = absent; Some(None) = present without a hireling item list.
    merc: Option<Option<Vec<Item>>>,
    /// "kf" section: None = absent; Some(None) = no golem item.
    golem: Option<Option<Item>>,
    tail: Vec<u8>,
    retained: RetainedItems,
}

// Only the Save mutation methods can change the decoded item sections. An
// append keeps the original player prefix, while a replacement clears it.
#[derive(Clone, Debug, Default, PartialEq)]
struct RetainedItems {
    player_prefix: Option<ItemPrefix>,
    corpses: Option<Vec<u8>>,
    merc: Option<Vec<u8>>,
    golem: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq)]
struct ItemPrefix {
    count: usize,
    records: Vec<u8>,
}

fn write_list(
    out: &mut Vec<u8>,
    items: &[Item],
    prefix: Option<&ItemPrefix>,
    gd: &GameData,
) -> Result<(), String> {
    out.extend_from_slice(b"JM");
    out.extend_from_slice(&(items.len() as u16).to_le_bytes());
    let mut unwritten = items;
    if let Some(prefix) = prefix {
        unwritten = items.get(prefix.count..).ok_or("short retained item list")?;
        out.extend_from_slice(&prefix.records);
    }
    for it in unwritten {
        write_item(out, it, gd)?;
    }
    Ok(())
}

impl Save {
    pub fn new(head: Vec<u8>, skills: Vec<u8>, expansion: bool) -> Self {
        Self {
            head,
            stats: Vec::new(),
            skills,
            items: Vec::new(),
            corpses: Some(Vec::new()),
            merc: expansion.then_some(None),
            golem: expansion.then_some(None),
            tail: Vec::new(),
            retained: RetainedItems::default(),
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn merc_items(&self) -> Option<&[Item]> {
        self.merc.as_ref()?.as_deref()
    }

    pub fn replace_items(&mut self, items: Vec<Item>) {
        self.items = items;
        self.retained.player_prefix = None;
    }

    pub fn append_items(&mut self, items: Vec<Item>) {
        self.items.extend(items);
    }

    pub fn replace_merc(&mut self, seed: u32, name: u16, id: u16, experience: u32, items: Vec<Item>) {
        self.head[177..179].fill(0);
        self.head[179..183].copy_from_slice(&seed.to_le_bytes());
        self.head[183..185].copy_from_slice(&name.to_le_bytes());
        self.head[185..187].copy_from_slice(&id.to_le_bytes());
        self.head[187..191].copy_from_slice(&experience.to_le_bytes());
        self.merc = Some(Some(items));
        self.retained.merc = None;
        self.corpses.get_or_insert_with(Vec::new);
        self.golem.get_or_insert(None);
    }

    pub fn parse(data: &[u8], gd: &GameData) -> Result<Save, String> {
        if data.len() < HEAD_LEN + 2 || data[0..4] != MAGIC {
            return Err("not a .d2s save".into());
        }
        let ver = u32::from_le_bytes(data[4..8].try_into().unwrap());
        if ver != VERSION {
            return Err(format!("save version {ver}, only 96 (1.10-1.14d) is supported"));
        }
        let sections = CountedCharacterSections::parse(data, |id| {
            gd.stat(id).map(|definition| (definition.csv_bits, definition.csv_param))
        })
        .map_err(|error| error.to_string())?;
        let mut s = Self {
            head: data[..HEAD_LEN].to_vec(),
            stats: sections.stats,
            skills: sections.skill_ranks.to_vec(),
            items: Vec::new(),
            corpses: None,
            merc: None,
            golem: None,
            tail: Vec::new(),
            retained: RetainedItems::default(),
        };
        s.read_item_sections(data, sections.items_offset, gd)?;
        Ok(s)
    }

    /// Read the item sections from the player list at `pos` through the generated item-list layout. A save
    /// whose player list is not followed by a corpse block keeps the rest as its tail.
    fn read_item_sections(&mut self, data: &[u8], pos: usize, gd: &GameData) -> Result<(), String> {
        let trees = |list: &ItemListRecords| list.roots.iter().map(ItemRecordTree::tree).collect::<Vec<_>>();
        let player = read_item_list_records(data, pos, gd)?;
        self.items = trees(&player);
        self.retained.player_prefix = Some(ItemPrefix {
            count: player.roots.len(),
            records: data[pos + 4..player.bytes.end].to_vec(),
        });
        if data.get(player.bytes.end..player.bytes.end + 2) != Some(b"JM") {
            self.tail = data[player.bytes.end..].to_vec();
            return Ok(());
        }
        let records = read_item_section_records(data, pos, &item_section_params(data)?, gd)?;
        let corpses = records.corpses.iter().map(|corpse| {
            let mut head = [0; 12];
            for (word, value) in head.chunks_exact_mut(4).zip([corpse.unknown, corpse.x, corpse.y]) {
                word.copy_from_slice(&value.to_le_bytes());
            }
            Corpse { head, items: trees(&corpse.items) }
        });
        self.corpses = Some(corpses.collect());
        self.retained.corpses = Some(data[records.corpse_block.clone()].to_vec());
        let mut at = records.corpse_block.end;
        if let Some(tail) = &records.layout.tail {
            if tail.mercenary.is_some() {
                let end = records.mercenary.as_ref().map_or(at + 2, |list| list.bytes.end);
                self.merc = Some(records.mercenary.as_ref().map(trees));
                self.retained.merc = Some(data[at..end].to_vec());
                at = end;
            }
            if tail.golem.is_some() {
                self.golem = Some(records.golem.as_ref().map(ItemRecordTree::tree));
                self.retained.golem = Some(data[at..records.end].to_vec());
            }
        }
        self.tail = records.layout.trailing;
        Ok(())
    }

    pub fn encode(&self, gd: &GameData) -> Result<Vec<u8>, String> {
        self.encode_with_retained(gd, &self.retained)
    }

    pub fn encode_verified(&self, gd: &GameData) -> Result<(Self, Vec<u8>), VerificationError> {
        let bytes = self.encode(gd).map_err(VerificationError::Encode)?;
        let back = Self::parse(&bytes, gd).map_err(VerificationError::Parse)?;
        // Use the source save's retention decisions so newly written items are
        // encoded again rather than copied from the verification input.
        let again = back
            .encode_with_retained(gd, &self.retained)
            .map_err(VerificationError::Encode)?;
        if again != bytes {
            return Err(VerificationError::ByteMismatch);
        }
        Ok((back, bytes))
    }

    fn encode_with_retained(&self, gd: &GameData, retained: &RetainedItems) -> Result<Vec<u8>, String> {
        let rank_count =
            u8::try_from(self.skills.len()).map_err(|_| "saved skill rank count exceeds 255")?;
        let mut out = self.head.clone();
        *out.get_mut(SAVED_SKILL_COUNT_OFFSET).ok_or("short save head")? = rank_count;
        out.extend(encode_stats(&self.stats, |id| {
            gd.stat(id).map(|definition| (definition.csv_bits, definition.csv_param))
        })?);
        out.extend_from_slice(b"if");
        out.extend_from_slice(&self.skills);
        write_list(&mut out, &self.items, retained.player_prefix.as_ref(), gd)?;
        if let Some(bytes) = &retained.corpses {
            out.extend_from_slice(bytes);
        } else if let Some(c) = &self.corpses {
            out.extend_from_slice(b"JM");
            out.extend_from_slice(&(c.len() as u16).to_le_bytes());
            for k in c {
                out.extend_from_slice(&k.head);
                write_list(&mut out, &k.items, None, gd)?;
            }
        }
        if let Some(bytes) = &retained.merc {
            out.extend_from_slice(bytes);
        } else if let Some(m) = &self.merc {
            out.extend_from_slice(b"jf");
            if let Some(items) = m {
                write_list(&mut out, items, None, gd)?;
            }
        }
        if let Some(bytes) = &retained.golem {
            out.extend_from_slice(bytes);
        } else if let Some(g) = &self.golem {
            out.extend_from_slice(b"kf");
            match g {
                Some(it) => {
                    out.push(1);
                    write_item(&mut out, it, gd)?;
                }
                None => out.push(0),
            }
        }
        out.extend_from_slice(&self.tail);
        let n = out.len() as u32;
        out[8..12].copy_from_slice(&n.to_le_bytes());
        let c = checksum(&out);
        out[12..16].copy_from_slice(&c.to_le_bytes());
        Ok(out)
    }

    pub fn name(&self) -> String {
        let n = &self.head[20..36];
        String::from_utf8_lossy(&n[..n.iter().position(|&b| b == 0).unwrap_or(16)]).into_owned()
    }

    pub fn set_name(&mut self, name: &str) {
        self.head[20..36].fill(0);
        let b = name.as_bytes();
        self.head[20..20 + b.len().min(15)].copy_from_slice(&b[..b.len().min(15)]);
    }

    pub fn class(&self) -> u8 {
        self.head[40]
    }

    pub fn level(&self) -> u8 {
        self.head[43]
    }

    pub fn merc_seed(&self) -> u32 {
        u32::from_le_bytes(self.head[179..183].try_into().unwrap())
    }

    pub fn stat(&self, id: u32) -> Option<u32> {
        self.stats.iter().find(|s| s.id == id).map(|s| s.value)
    }

    pub fn set_stat(&mut self, id: u32, value: u32) {
        self.stats.retain(|s| s.id != id);
        if value != 0 {
            self.stats.push(CharStat { id, param: 0, value });
        }
        self.stats.sort_by_key(|s| (s.id, s.param));
    }

    pub fn quest_word(&self, diff: usize, word: usize) -> u16 {
        read_quest_word(&self.head, diff, word).expect("valid difficulty and quest word in save head")
    }

    pub fn set_quest_word(&mut self, diff: usize, word: usize, v: u16) {
        let o = QUEST_OFF + diff * 96 + word * 2;
        self.head[o..o + 2].copy_from_slice(&v.to_le_bytes());
    }

    pub fn waypoints(&self, diff: usize) -> u64 {
        read_waypoint_mask(&self.head, diff).expect("valid difficulty and complete save head")
    }

    pub fn set_waypoints(&mut self, diff: usize, bits: u64) {
        write_waypoint_mask(&mut self.head, diff, bits)
            .expect("valid difficulty and complete save head");
    }

    pub fn to_json(&self, gd: &GameData) -> Value {
        let cls = self.class() as usize;
        let skills: Vec<Value> = gd
            .classes
            .get(cls)
            .map(|c| c.skills.iter().zip(&self.skills).map(|(id, r)| json!({"id": id, "skill": gd.skill_names.get(id), "rank": r})).collect())
            .unwrap_or_default();
        json!({
            "name": self.name(),
            "class": gd.classes.get(cls).map(|c| c.name.clone()),
            "level": self.level(),
            "status": self.head[36],
            "progression": self.head[37],
            "difficulty": format!("{:02x}{:02x}{:02x}", self.head[168], self.head[169], self.head[170]),
            "merc": {"dead": u16::from_le_bytes([self.head[177], self.head[178]]), "seed": self.merc_seed(),
                     "name_id": u16::from_le_bytes([self.head[183], self.head[184]]), "type": u16::from_le_bytes([self.head[185], self.head[186]]),
                     "experience": u32::from_le_bytes(self.head[187..191].try_into().unwrap())},
            "quests": (0..3).map(|d| (0..48).map(|w| self.quest_word(d, w)).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "waypoints": (0..3).map(|d| format!("{:010x}", self.waypoints(d))).collect::<Vec<_>>(),
            "stats": self.stats.iter().map(|s| json!({"id": s.id, "stat": gd.stat(s.id).map(|d| d.name.clone()), "value": s.value})).collect::<Vec<_>>(),
            "skills": skills,
            "items": self.items.iter().map(|i| item_json(i, gd)).collect::<Vec<_>>(),
            "corpses": self.corpses.as_ref().map(|c| c.iter().map(|k| k.items.iter().map(|i| item_json(i, gd)).collect::<Vec<_>>()).collect::<Vec<_>>()),
            "merc_items": self.merc.as_ref().and_then(|m| m.as_ref()).map(|v| v.iter().map(|i| item_json(i, gd)).collect::<Vec<_>>()),
            "golem": self.golem.as_ref().and_then(|g| g.as_ref()).map(|i| item_json(i, gd)),
            "tail_bytes": self.tail.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{HEAD_LEN, MAGIC, SAVED_SKILL_COUNT_OFFSET, Save, VERSION, checksum, encode_stats, write_item};
    use crate::{
        build::{Rng, apply_patch},
        tables::{BaseKind, ClassStats, GameData, ItemBase, StatDef, Strings},
    };

    fn tables() -> GameData {
        GameData {
            source: "synthetic".into(),
            stats: Vec::new(),
            stat_by_name: Default::default(),
            items: Default::default(),
            item_order: Vec::new(),
            types: Default::default(),
            properties: Default::default(),
            uniques: Vec::new(),
            sets: Vec::new(),
            runewords: Vec::new(),
            prefixes: Vec::new(),
            suffixes: Vec::new(),
            rare_names: Vec::new(),
            rare_prefix_count: 0,
            belt_boxes: Vec::new(),
            set_of_item: Default::default(),
            classes: vec![ClassStats {
                id: 0,
                name: "Synthetic".into(),
                code: "syn".into(),
                str_: 0,
                dex: 0,
                int: 0,
                vit: 0,
                stamina: 0,
                hpadd: 0,
                life_per_level: 0,
                stamina_per_level: 0,
                mana_per_level: 0,
                life_per_vit: 0,
                stamina_per_vit: 0,
                mana_per_magic: 0,
                stat_per_level: 0,
                skills: vec![1, 2, 3],
                skill_names: Vec::new(),
            }],
            experience: Vec::new(),
            skill_names: Default::default(),
            skill_info: Default::default(),
            skill_by_name: [("third".into(), 3)].into(),
            hirelings: Vec::new(),
            strings: Strings {
                by_key: Default::default(),
            },
            record_counts: Vec::new(),
            save_tables: Default::default(),
            automagic_count: 0,
            monster_count: 0,
        }
    }

    fn initialized_save(ranks: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; HEAD_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[20..24].copy_from_slice(b"Test");
        bytes[36] = 0x20;
        bytes[41] = 0x10;
        bytes[SAVED_SKILL_COUNT_OFFSET] = u8::try_from(ranks.len()).unwrap();
        bytes[43] = 1;
        bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
        bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
        for offset in [641, 665, 689] {
            bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
        }
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        bytes.extend(encode_stats(&[], |_| None).unwrap());
        bytes.extend_from_slice(b"if");
        bytes.extend_from_slice(ranks);
        bytes.extend_from_slice(b"JM\0\0JM\0\0jfkf\0opaque");
        finish_save(&mut bytes);
        bytes
    }

    fn finish_save(bytes: &mut [u8]) {
        let size = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&size.to_le_bytes());
        let sum = checksum(bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    }

    fn item_tables() -> GameData {
        let mut gd = tables();
        for (code, compact) in [("box", false), ("tok", true)] {
            gd.items.insert(code.into(), ItemBase {
                code: code.into(),
                name: code.into(),
                kind: BaseKind::Misc,
                itype: String::new(),
                itype2: String::new(),
                compact,
                stackable: false,
                min_stack: 0,
                max_stack: 0,
                max_ac: 0,
                durability: 0,
                no_durability: false,
                gem_sockets: 0,
                inv_w: 1,
                inv_h: 1,
                quest: false,
                quest_diff_check: false,
                level: 0,
                req_str: 0,
                req_dex: 0,
                level_req: 0,
                belt_rows: 0,
                gem_apply_type: 0,
                min_ac: 0,
                min_dam: 0,
                max_dam: 0,
                min_dam2: 0,
                max_dam2: 0,
                min_mis_dam: 0,
                max_mis_dam: 0,
            });
        }
        if gd.stats.len() <= 194 {
            gd.stats.resize_with(195, || None);
        }
        gd.stats[194] = Some(StatDef {
            id: 194,
            name: "item_numsockets".into(),
            save_bits: 3,
            save_add: 0,
            save_param_bits: 0,
            csv_bits: 0,
            csv_param: 0,
            encode: 0,
            val_shift: 0,
            desc_func: 0,
        });
        gd.stat_by_name.insert("item_numsockets".into(), 194);
        gd
    }

    #[test]
    fn edit_preserves_raw_item_trees_and_reencodes_explicit_replacements() {
        let gd = item_tables();
        let tree = json!({
            "code": "box", "seed": 123, "force_sockets": true,
            "socketed": [{"code": "tok"}]
        });
        let mut authored = Save::parse(&initialized_save(&[4]), &gd).unwrap();
        apply_patch(&gd, &mut authored, &json!({"items": [tree.clone()]}), Rng::seeded(1))
            .unwrap();
        let (_, canonical) = authored.encode_verified(&gd).unwrap();

        // Empty gf block, if marker, one rank and a four-byte inventory list header.
        let inventory = HEAD_LEN + 4 + 2 + 1;
        let record_start = inventory + 4;
        let record_end = canonical.len() - b"JM\0\0jfkf\0opaque".len();
        let canonical_tree = &canonical[record_start..record_end];
        assert_eq!(authored.items()[0].socketed.len(), 1);
        assert_eq!(canonical_tree.last().unwrap() & 0xe0, 0);
        let padded = |bits| {
            let mut record = canonical_tree.to_vec();
            *record.last_mut().unwrap() |= bits;
            record
        };
        let player_tree = padded(0xe0);
        let mut expansion_tail = b"JM\x01\0JMopaqueBodyJM\x01\0".to_vec();
        expansion_tail.extend(padded(0x20));
        expansion_tail.extend(b"jfJM\x01\0");
        expansion_tail.extend(padded(0x40));
        let merc_padding = record_end + expansion_tail.len() - 1;
        expansion_tail.extend(b"kf\x02");
        expansion_tail.extend(padded(0x80));
        expansion_tail.extend(b"opaqueJM\0\0");

        for (expansion, tail) in [
            (false, &b"opaque"[..]),
            (false, &b"JM\0\0opaque"[..]),
            (true, expansion_tail.as_slice()),
        ] {
            let mut input = canonical[..record_start].to_vec();
            input[36] = if expansion { 0x20 } else { 0 };
            input[179] = u8::from(expansion);
            input.extend(&player_tree);
            input.extend(tail);
            finish_save(&mut input);
            let mut save = Save::parse(&input, &gd).unwrap();

            let noop = json!({"name":"Test", "items":[], "replace_items":false, "mercenary":null});
            apply_patch(&gd, &mut save, &noop, Rng::seeded(1)).unwrap();
            assert_eq!(save.encode_verified(&gd).unwrap().1, input);

            let rename_and_rank = json!({"name":"Edited", "skills":{"third":9}});
            apply_patch(&gd, &mut save, &rename_and_rank, Rng::seeded(1)).unwrap();
            let renamed = save.encode_verified(&gd).unwrap().1;
            let mut expected = input.clone();
            expected[20..26].copy_from_slice(b"Edited");
            expected[SAVED_SKILL_COUNT_OFFSET] = 3;
            expected.splice(inventory..inventory, [0, 9]);
            finish_save(&mut expected);
            assert_eq!(renamed, expected);

            let mut append = Save::parse(&input, &gd).unwrap();
            apply_patch(&gd, &mut append, &json!({"items":[{"code":"tok"}]}), Rng::seeded(1))
                .unwrap();
            let mut new_record = Vec::new();
            write_item(&mut new_record, &append.items()[1], &gd).unwrap();
            let mut expected = input.clone();
            expected[inventory + 2] = 2;
            expected.splice(record_end..record_end, new_record);
            finish_save(&mut expected);
            assert_eq!(append.encode_verified(&gd).unwrap().1, expected);

            let mut replace = Save::parse(&input, &gd).unwrap();
            let original_items = replace.items().to_vec();
            let patch = json!({"replace_items":true, "items":[tree.clone()]});
            apply_patch(&gd, &mut replace, &patch, Rng::seeded(1)).unwrap();
            assert_eq!(replace.items(), original_items);
            let mut expected = input.clone();
            expected[record_start..record_end].copy_from_slice(canonical_tree);
            finish_save(&mut expected);
            assert_eq!(replace.encode_verified(&gd).unwrap().1, expected);

            let clear = json!({"replace_items":true});
            apply_patch(&gd, &mut replace, &clear, Rng::seeded(1)).unwrap();
            let mut expected = input.clone();
            expected[inventory + 2] = 0;
            expected.drain(record_start..record_end);
            finish_save(&mut expected);
            assert_eq!(replace.encode_verified(&gd).unwrap().1, expected);

            if expansion {
                let mut merc = Save::parse(&input, &gd).unwrap();
                let items = merc.merc_items().unwrap().to_vec();
                merc.replace_merc(7, 0, 0, 0, items);
                let mut expected = input.clone();
                expected[179] = 7;
                expected[merc_padding] = *canonical_tree.last().unwrap();
                finish_save(&mut expected);
                assert_eq!(merc.encode_verified(&gd).unwrap().1, expected);
            }
        }

        let mut older_save = canonical;
        older_save[4..8].copy_from_slice(&95u32.to_le_bytes());
        finish_save(&mut older_save);
        assert_eq!(
            Save::parse(&older_save, &gd).unwrap_err(),
            "save version 95, only 96 (1.10-1.14d) is supported"
        );
    }

    /// Every save of `D2_PROTO_SAVE_DIR` parses through the item records and encodes back byte for byte.
    #[test]
    fn test_saves_parse_through_the_item_records() {
        let dir = |var: &str| std::env::var_os(var).filter(|v| !v.is_empty()).map(std::path::PathBuf::from);
        let (Some(saves), Some(game)) =
            (dir("D2_PROTO_SAVE_DIR"), dir("D2_PROTO_GAME_DIR").or_else(|| dir("D2_SERVER_TEST_DATA")))
        else {
            eprintln!("skipped: D2_PROTO_SAVE_DIR and D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) are not both set");
            return;
        };
        let gd = GameData::load(&game).unwrap();
        let mut paths: Vec<_> = std::fs::read_dir(&saves)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "d2s"))
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "no .d2s in D2_PROTO_SAVE_DIR");
        let (mut items, mut mercs, mut golems) = (0, 0, 0);
        for path in &paths {
            let name = path.display();
            let data = std::fs::read(path).unwrap();
            let save = Save::parse(&data, &gd).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(save.encode(&gd).unwrap(), data, "{name}");
            items += save.items().len();
            mercs += usize::from(save.merc_items().is_some());
            golems += usize::from(matches!(save.golem, Some(Some(_))));
        }
        eprintln!("{} saves: {items} player roots, {mercs} mercenary lists, {golems} golems", paths.len());
    }

    #[test]
    fn declared_rank_counts_round_trip_byte_for_byte() {
        let gd = tables();
        for count in [0, 3, 30, u8::MAX] {
            let ranks: Vec<_> = (0..count).map(|index| index + 1).collect();
            let input = initialized_save(&ranks);
            let save = Save::parse(&input, &gd).unwrap();
            assert_eq!(save.skills, ranks);
            assert_eq!(save.encode(&gd).unwrap(), input);
        }

        let mut save = Save::parse(&initialized_save(&[]), &gd).unwrap();
        save.skills.resize(256, 0);
        assert_eq!(
            save.encode(&gd).unwrap_err(),
            "saved skill rank count exceeds 255"
        );
    }

    #[test]
    fn rank_edits_extend_only_named_nonzero_ordinals() {
        let gd = tables();
        let input = initialized_save(&[4]);
        let mut save = Save::parse(&input, &gd).unwrap();
        apply_patch(
            &gd,
            &mut save,
            &json!({"skills": {"third": 0}}),
            Rng::seeded(1),
        )
        .unwrap();
        assert_eq!(save.encode(&gd).unwrap(), input);

        apply_patch(
            &gd,
            &mut save,
            &json!({"skills": {"all": 8, "third": 11}}),
            Rng::seeded(1),
        )
        .unwrap();
        assert_eq!(save.head[SAVED_SKILL_COUNT_OFFSET], 1);
        assert_eq!(save.encode(&gd).unwrap(), initialized_save(&[8, 0, 11]));

        let mut extra = Save::parse(&initialized_save(&[1, 2, 3, 4]), &gd).unwrap();
        apply_patch(
            &gd,
            &mut extra,
            &json!({"skills": {"all": 9}}),
            Rng::seeded(1),
        )
        .unwrap();
        assert_eq!(extra.encode(&gd).unwrap(), initialized_save(&[9, 9, 9, 4]));
    }
}
