use std::{cell::RefCell, fmt, ops::Range};

use crate::char_stats::{
    BaseColumns, CharStats, Error as LayoutError, Reader, SaveTables, StatColumns, read_char_stats,
};

use crate::{
    layout::head::{self, Header, PlayerIntro, QuestRecord, Quests, WaypointRecord, Waypoints},
    layout::skills::{self, Skills},
    save_header::{HEADER_LEN, SaveHeader, checksum},
};

pub const STATS_OFFSET: usize = NPC_INTRO_OFFSET + NPC_INTRO_HEADER_LEN + 2 * NPC_INTRO_BANK_LEN;
pub const SKILL_COUNT: usize = 30;
/// Offset of the unsigned rank-count byte in a version-96 save.
pub const SAVED_SKILL_COUNT_OFFSET: usize = 0x2a;
const STAT_END: u32 = 0x1FF;
const STATS_MAGIC: &[u8; 2] = b"gf";
const DIFFICULTY_COUNT: usize = 3;
const QUEST_SECTION_OFFSET: usize = 335;
pub const QUEST_OFF: usize = QUEST_SECTION_OFFSET + 10;
const QUEST_RECORD_WORDS: usize = 48;
const WAYPOINT_OFFSET: usize = 633;
const WAYPOINT_HEADER_LEN: usize = 8;
const WAYPOINT_RECORD_LEN: usize = 24;
const WAYPOINT_HISTORY_WORDS: usize = 8;
const WAYPOINT_MASK_LEN: usize = 5;
const NPC_INTRO_OFFSET: usize =
    WAYPOINT_OFFSET + WAYPOINT_HEADER_LEN + DIFFICULTY_COUNT * WAYPOINT_RECORD_LEN;
const NPC_INTRO_HEADER_LEN: usize = 4;
const NPC_INTRO_RECORD_LEN: usize = 8;
const NPC_INTRO_BANK_LEN: usize = DIFFICULTY_COUNT * NPC_INTRO_RECORD_LEN;

/// Validate the fixed version-96 quest section and read its raw per-difficulty words.
pub fn read_quests(bytes: &[u8]) -> Result<[[u16; QUEST_RECORD_WORDS]; DIFFICULTY_COUNT], String> {
    const END: usize = QUEST_OFF + DIFFICULTY_COUNT * QUEST_RECORD_WORDS * 2;
    let section = bytes
        .get(QUEST_SECTION_OFFSET..END)
        .ok_or("short quest section")?;
    if !section.starts_with(b"Woo!") {
        return Err("no 'Woo!' quest section at 335".into());
    }
    if section[4..8] != 6_u32.to_le_bytes() {
        return Err("quest section version is not 6".into());
    }

    // The game's loader advances by the fixed block width regardless of the stored size.
    let quests = Quests::read(&mut head::Reader::new(section), &head::Params {}).map_err(|e| e.msg)?;
    Ok(std::array::from_fn(|difficulty| {
        std::array::from_fn(|word| quests.records[difficulty].words[word])
    }))
}

/// Read a raw quest word without validating the enclosing section.
pub fn read_quest_word(bytes: &[u8], difficulty: usize, word: usize) -> Option<u16> {
    if difficulty >= DIFFICULTY_COUNT || word >= QUEST_RECORD_WORDS {
        return None;
    }
    let offset = QUEST_OFF + (difficulty * QUEST_RECORD_WORDS + word) * 2;
    Some(u16::from_le_bytes(*bytes.get(offset..)?.first_chunk()?))
}

/// Validate the fixed version-96 waypoint section and read the three saved masks.
pub fn read_waypoints(bytes: &[u8]) -> Result<[u64; DIFFICULTY_COUNT], String> {
    const END: usize =
        WAYPOINT_OFFSET + WAYPOINT_HEADER_LEN + DIFFICULTY_COUNT * WAYPOINT_RECORD_LEN;
    let section = bytes
        .get(WAYPOINT_OFFSET..END)
        .ok_or("short waypoint section")?;
    if !section.starts_with(b"WS") {
        return Err("no 'WS' waypoint section at 633".into());
    }

    // The game's loader checks the record tags and uses the fixed section length.
    let waypoints =
        Waypoints::read(&mut head::Reader::new(section), &head::Params {}).map_err(|e| e.msg)?;
    let mut masks = [0; DIFFICULTY_COUNT];
    for (difficulty, mask) in masks.iter_mut().enumerate() {
        let record = &waypoints.records[difficulty];
        let tag = record.history[0];
        if !matches!(tag, 0 | 0x0101 | 0x0102) {
            return Err(format!(
                "invalid waypoint record tag {tag:#06x} for difficulty {difficulty}"
            ));
        }
        *mask = waypoint_record_mask(record);
    }
    Ok(masks)
}

/// The five mask bytes of a waypoint record: history words 1 and 2 and the low byte of word 3.
fn waypoint_record_mask(record: &WaypointRecord) -> u64 {
    let mut bits = [0; 8];
    for (word, chunk) in record.history[1..4].iter().zip(bits.chunks_exact_mut(2)) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    bits[WAYPOINT_MASK_LEN..].fill(0);
    u64::from_le_bytes(bits)
}

/// Read the raw tag and seven history words without validating the enclosing section.
pub fn read_waypoint_history(
    bytes: &[u8],
    difficulty: usize,
) -> Option<[u16; WAYPOINT_HISTORY_WORDS]> {
    if difficulty >= DIFFICULTY_COUNT {
        return None;
    }
    let start = waypoint_record_start(difficulty);
    let history = bytes.get(start..start + WAYPOINT_HISTORY_WORDS * 2)?;
    Some(std::array::from_fn(|word| {
        let offset = word * 2;
        u16::from_le_bytes([history[offset], history[offset + 1]])
    }))
}

/// Read the raw five-byte mask without validating the enclosing section.
pub fn read_waypoint_mask(bytes: &[u8], difficulty: usize) -> Option<u64> {
    let mask = bytes.get(waypoint_mask_range(difficulty)?)?;
    let mut bits = [0; 8];
    bits[..WAYPOINT_MASK_LEN].copy_from_slice(mask);
    Some(u64::from_le_bytes(bits))
}

/// Change only the five saved mask bytes, preserving tags and reserved bytes.
pub fn write_waypoint_mask(bytes: &mut [u8], difficulty: usize, mask: u64) -> Option<()> {
    let destination = bytes.get_mut(waypoint_mask_range(difficulty)?)?;
    destination.copy_from_slice(&mask.to_le_bytes()[..WAYPOINT_MASK_LEN]);
    Some(())
}

fn waypoint_mask_range(difficulty: usize) -> Option<Range<usize>> {
    if difficulty >= DIFFICULTY_COUNT {
        return None;
    }
    let start = waypoint_record_start(difficulty) + 2;
    Some(start..start + WAYPOINT_MASK_LEN)
}

fn waypoint_record_start(difficulty: usize) -> usize {
    WAYPOINT_OFFSET + WAYPOINT_HEADER_LEN + difficulty * WAYPOINT_RECORD_LEN
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpcIntroductions {
    pub primary: [[u8; NPC_INTRO_RECORD_LEN]; DIFFICULTY_COUNT],
    pub secondary: [[u8; NPC_INTRO_RECORD_LEN]; DIFFICULTY_COUNT],
}

/// Validate the version-96 NPC introduction block and read both raw banks by difficulty.
pub fn read_npc_introductions(bytes: &[u8]) -> Result<NpcIntroductions, String> {
    let section = bytes
        .get(NPC_INTRO_OFFSET..STATS_OFFSET)
        .ok_or("short NPC introduction section")?;
    if !section.starts_with(&0x7701_u16.to_le_bytes()) {
        return Err(format!("no NPC introduction marker at {NPC_INTRO_OFFSET}"));
    }

    // The loader advances by the fixed block width regardless of the stored size.
    let intro = PlayerIntro::read(&mut head::Reader::new(section), &head::Params {}).map_err(|e| e.msg)?;
    let bank = |records: &[Vec<u8>]| {
        std::array::from_fn(|difficulty| {
            records[difficulty].as_slice().try_into().expect("8-byte intro record")
        })
    };
    Ok(NpcIntroductions {
        primary: bank(&intro.quest_intro),
        secondary: bank(&intro.npc_intro),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharStat {
    pub id: u32,
    pub param: u32,
    pub value: u32,
}

/// Initialize a header-only level-one v96 save from provided raw stats and thirty ranks.
///
/// Retains identity, mode and opaque metadata from the fresh header, and starts in
/// Normal Act I with no progress, bindings, items, corpse, hireling or golem.
/// Supply CSvBits and CSvParam, in that order. The caller validates their template.
pub fn initialize_empty_v96_save(
    fresh: &[u8],
    stats: &[CharStat],
    skill_ranks: &[u8; SKILL_COUNT],
    stat_width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Result<Vec<u8>, String> {
    const NEW_CHARACTER: u8 = 0x01;
    const EXPANSION: u8 = 0x20;
    const MAX_STATS: usize = 512;

    let header = SaveHeader::parse(fresh).map_err(|error| error.to_string())?;
    if fresh.len() != HEADER_LEN || header.status & NEW_CHARACTER == 0 {
        return Err("expected a header-only fresh character save".into());
    }
    if header.level != 1 || !(1..16).contains(&header.name.len()) {
        return Err("expected a named level-one fresh character".into());
    }
    if stats.len() > MAX_STATS {
        return Err("too many initial character stat records".into());
    }
    let stats = encode_stats(stats, stat_width)?;

    let mut header = Header::read(&mut head::Reader::new(fresh), &head::Params {}).map_err(|e| e.msg)?;
    header.weapon_switch &= !1;
    header.status &= !NEW_CHARACTER;
    header.progression &= !0x1f;
    header.skills = SKILL_COUNT as u8;
    for key in &mut header.skill_keys {
        (key.skill, key.key) = (0xffff, 0);
    }
    for selection in &mut header.selected_skills {
        (selection.skill, selection.item_index) = (0xffff, 0);
    }
    header.town = vec![0x80, 0, 0];
    header.merc = head::Merc { reserved: vec![0; 4], ..head::Merc::default() };

    let mut w = head::Writer::default();
    header.write(&mut w);
    Quests {
        version: 6,
        size: (WAYPOINT_OFFSET - QUEST_SECTION_OFFSET) as u16,
        records: vec![QuestRecord { words: vec![0; QUEST_RECORD_WORDS] }; DIFFICULTY_COUNT],
    }
    .write(&mut w);
    let fresh_waypoints = WaypointRecord {
        history: [0x0102].into_iter().chain([0; WAYPOINT_HISTORY_WORDS - 1]).collect(),
        unk_18: 0,
        unk_1c: 0,
    };
    Waypoints {
        unk_02: 1,
        size: (NPC_INTRO_OFFSET - WAYPOINT_OFFSET) as u16,
        records: vec![fresh_waypoints; DIFFICULTY_COUNT],
    }
    .write(&mut w);
    let no_intro = vec![vec![0; NPC_INTRO_RECORD_LEN]; DIFFICULTY_COUNT];
    PlayerIntro {
        size: (STATS_OFFSET - NPC_INTRO_OFFSET) as u16,
        quest_intro: no_intro.clone(),
        npc_intro: no_intro,
    }
    .write(&mut w);
    Skills { ranks: skill_ranks.to_vec(), trailing: Vec::new() }.write(&mut w);
    let skills = w.finish();
    let (head_bytes, skills) = skills.split_at(STATS_OFFSET);

    let mut output = head_bytes.to_vec();
    output.extend(stats);
    output.extend_from_slice(skills);
    output.extend_from_slice(b"JM\0\0JM\0\0");
    if header.status & EXPANSION != 0 {
        output.extend_from_slice(b"jfkf\0");
    }

    let size = u32::try_from(output.len()).map_err(|_| "initial character save is too large")?;
    output[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&output);
    output[12..16].copy_from_slice(&sum.to_le_bytes());
    Ok(output)
}

/// Encode a version-96 `gf` block from raw stat words, in their supplied order.
/// Supply CSvBits and CSvParam, in that order, for each stat ID.
pub fn encode_stats(
    stats: &[CharStat],
    width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Result<Vec<u8>, String> {
    let mut layout = Vec::with_capacity(stats.len() + 1);
    for stat in stats {
        if stat.id >= STAT_END {
            return Err(format!("invalid character stat ID {}", stat.id));
        }
        let (value_bits, param_bits) = stat_widths(stat.id, &width)?;
        if (u64::from(stat.param) >> param_bits) != 0 {
            return Err(format!(
                "character stat {} parameter {} exceeds {param_bits} bits",
                stat.id, stat.param
            ));
        }
        if (u64::from(stat.value) >> value_bits) != 0 {
            return Err(format!(
                "character stat {} value {} exceeds {value_bits} bits",
                stat.id, stat.value
            ));
        }
        layout.push(crate::char_stats::CharStat {
            id: stat.id as u16,
            param: Some(u64::from(stat.param)),
            value: Some(u64::from(stat.value)),
        });
    }
    layout.push(crate::char_stats::CharStat { id: STAT_END as u16, param: None, value: None });
    let tables = CsvWidths::new(width);
    CharStats { stats: layout, trailing: Vec::new(), pad_bits: 0 }
        .encode(&tables)
        .map_err(|e| tables.message(e))
}

/// Replace the raw value of one uniquely present, parameterless v96 character stat.
/// Supply CSvBits and CSvParam in that order. The full stat block is validated
/// before writing. Returns false when the value is already equal.
/// The caller handles the save envelope and checksum.
pub fn replace_parameterless_stat(
    bytes: &mut [u8],
    id: u32,
    value: u32,
    width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Result<bool, String> {
    if id >= STAT_END {
        return Err(format!("invalid character stat ID {id}"));
    }

    let (mut block, stats_end) = decode_stats(bytes, &width)?;
    let mut matches = block.stats.iter().enumerate().filter(|(_, stat)| u32::from(stat.id) == id);
    let index = match (matches.next(), matches.next()) {
        (Some(_), Some(_)) => return Err(format!("multiple character stat records for {id}")),
        (Some((index, _)), None) => index,
        (None, _) => return Err(format!("missing character stat {id}")),
    };
    let (value_width, param_width) = stat_widths(id, &width)?;
    if param_width != 0 {
        return Err(format!("character stat {id} has a saved parameter"));
    }
    if u64::from(value) >> value_width != 0 {
        return Err(format!(
            "character stat {id} value {value} exceeds {value_width} bits"
        ));
    }
    let stat = &mut block.stats[index];
    if stat.value == Some(u64::from(value)) {
        return Ok(false);
    }
    stat.value = Some(u64::from(value));
    let tables = CsvWidths::new(&width);
    let encoded = block.encode(&tables).map_err(|e| tables.message(e))?;
    let field = bytes
        .get_mut(STATS_OFFSET..stats_end)
        .filter(|field| field.len() == encoded.len())
        .ok_or_else(|| format!("saved character stat {id} value is out of bounds"))?;
    field.copy_from_slice(&encoded);
    Ok(true)
}

pub struct CharacterSections<'a> {
    pub stats: Vec<CharStat>,
    pub skill_ranks: &'a [u8; SKILL_COUNT],
    pub items_offset: usize,
}

/// Character sections whose rank span comes from the save's header.
#[derive(Debug)]
pub struct CountedCharacterSections<'a> {
    pub stats: Vec<CharStat>,
    pub skill_ranks: &'a [u8],
    pub items_offset: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CharacterSectionError {
    Stats(String),
    Skills(String),
}

impl fmt::Display for CharacterSectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stats(message) | Self::Skills(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CharacterSectionError {}

impl<'a> CharacterSections<'a> {
    /// Decode a version-96 save's character stats and saved skill ranks.
    /// Supply CSvBits and CSvParam, in that order, for each stat ID.
    pub fn parse(
        bytes: &'a [u8],
        width: impl Fn(u32) -> Option<(u32, u32)>,
    ) -> Result<Self, CharacterSectionError> {
        let sections = read_character_sections(bytes, width, Some(SKILL_COUNT))?;
        Ok(Self {
            stats: sections.stats,
            skill_ranks: sections.skill_ranks.try_into().expect("fixed skill count"),
            items_offset: sections.items_offset,
        })
    }
}

impl<'a> CountedCharacterSections<'a> {
    /// Decode a version-96 save using its declared skill rank count.
    /// Supply CSvBits and CSvParam, in that order, for each stat ID.
    pub fn parse(
        bytes: &'a [u8],
        width: impl Fn(u32) -> Option<(u32, u32)>,
    ) -> Result<Self, CharacterSectionError> {
        read_character_sections(bytes, width, None)
    }
}

fn read_character_sections(
    bytes: &[u8],
    width: impl Fn(u32) -> Option<(u32, u32)>,
    fixed_skill_count: Option<usize>,
) -> Result<CountedCharacterSections<'_>, CharacterSectionError> {
    let (stats, skill_start) = read_stats(bytes, width).map_err(CharacterSectionError::Stats)?;
    let section = bytes
        .get(skill_start..)
        .filter(|section| section.starts_with(b"if"))
        .ok_or_else(|| {
            CharacterSectionError::Skills(format!("no 'if' skills section at {skill_start}"))
        })?;
    // A validated stats section starts beyond the fixed header.
    let skill_count =
        fixed_skill_count.unwrap_or_else(|| usize::from(bytes[SAVED_SKILL_COUNT_OFFSET]));
    let mut reader = skills::Reader::new(section);
    Skills::read(&mut reader, &skills::Params { count: skill_count as i64 })
        .map_err(|_| CharacterSectionError::Skills("short skills section".into()))?;
    // The ranks borrow from the save; the layout read the same bytes.
    let items_offset = skill_start + reader.pos();
    Ok(CountedCharacterSections {
        stats,
        skill_ranks: &bytes[skill_start + 2..items_offset],
        items_offset,
    })
}

fn read_stats(
    bytes: &[u8],
    width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Result<(Vec<CharStat>, usize), String> {
    let (block, end) = decode_stats(bytes, width)?;
    let stats = block
        .stats
        .iter()
        .filter(|stat| u32::from(stat.id) != STAT_END)
        .map(|stat| CharStat {
            id: u32::from(stat.id),
            param: stat.param.unwrap_or(0) as u32,
            value: stat.value.unwrap_or(0) as u32,
        })
        .collect();
    Ok((stats, end))
}

/// The "gf" block through the generated character-stats layout, and the save offset after it.
fn decode_stats(
    bytes: &[u8],
    width: impl Fn(u32) -> Option<(u32, u32)>,
) -> Result<(CharStats, usize), String> {
    let section = bytes
        .get(STATS_OFFSET..)
        .filter(|section| section.starts_with(STATS_MAGIC))
        .ok_or("no 'gf' stats section at 765")?;
    let tables = CsvWidths::new(width);
    let mut reader = Reader::new(section);
    let block = read_char_stats(&mut reader, &tables).map_err(|e| tables.message(e))?;
    Ok((block, STATS_OFFSET + reader.pos()))
}

/// The caller's `CSvBits` / `CSvParam` widths as the run-time tables of the character-stats layout. The first
/// width it cannot supply keeps its message for the layout's error.
struct CsvWidths<F> {
    width: F,
    error: RefCell<Option<String>>,
}

impl<F: Fn(u32) -> Option<(u32, u32)>> CsvWidths<F> {
    fn new(width: F) -> Self {
        Self { width, error: RefCell::new(None) }
    }

    fn message(&self, error: LayoutError) -> String {
        self.error.borrow_mut().take().unwrap_or(error.msg)
    }
}

impl<F: Fn(u32) -> Option<(u32, u32)>> SaveTables for CsvWidths<F> {
    fn base(&self, _: [u8; 4]) -> Option<BaseColumns> {
        None
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        match stat_widths(u32::from(id), &self.width) {
            Ok((csv_bits, csv_param)) => Some(StatColumns { csv_bits, csv_param, ..StatColumns::default() }),
            Err(error) => {
                self.error.borrow_mut().get_or_insert(error);
                None
            }
        }
    }
}

fn stat_widths(id: u32, width: &impl Fn(u32) -> Option<(u32, u32)>) -> Result<(u32, u32), String> {
    let (value_bits, param_bits) =
        width(id).ok_or_else(|| format!("unknown character stat {id}"))?;
    if !(1..=32).contains(&value_bits) || param_bits > 32 {
        return Err(format!("invalid save widths for character stat {id}"));
    }
    Ok((value_bits, param_bits))
}

#[cfg(test)]
mod tests {
    use super::{
        CharStat, CharacterSectionError, CharacterSections, CountedCharacterSections,
        NpcIntroductions, SAVED_SKILL_COUNT_OFFSET, SKILL_COUNT, STATS_OFFSET, encode_stats,
        initialize_empty_v96_save, read_npc_introductions, read_quest_word, read_quests,
        read_waypoint_history, read_waypoint_mask, read_waypoints, replace_parameterless_stat,
        write_waypoint_mask,
    };
    use crate::{
        item_save::{ItemSaveTables, read_validated_player_items, validate_expansion_tail},
        save_header::{HEADER_LEN, MAGIC, SaveHeader, VERSION, checksum},
    };
    use d2_tables::table::Table;

    fn fresh_header(status: u8) -> [u8; HEADER_LEN] {
        let mut bytes = [0; HEADER_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        bytes[20..28].copy_from_slice(b"NewOwner");
        bytes[36] = status;
        bytes[40] = 4;
        bytes[43] = 1;
        finish_fixture_checksum(&mut bytes);
        bytes
    }

    fn finish_fixture_checksum(bytes: &mut [u8]) {
        let sum = checksum(bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    }

    #[test]
    fn initialize_empty_v96_writes_canonical_classic_and_expansion_bodies() {
        let stats = [
            CharStat {
                id: 0,
                param: 0,
                value: 17,
            },
            CharStat {
                id: 16,
                param: 5,
                value: 3,
            },
        ];
        let width = |id| match id {
            0 => Some((7, 0)),
            16 => Some((5, 3)),
            _ => None,
        };
        let mut ranks = [0; SKILL_COUNT];
        ranks[4] = 3;
        ranks[29] = 7;

        let stats_table = Table::parse("stats", b"ID\tStat\tSave Bits\n");
        let types = Table::parse("itemtypes", b"Code\n");
        let bases = Table::parse("items", b"code\ttype\n");
        let tables =
            ItemSaveTables::from_tables(&stats_table, &types, &bases, &bases, &bases).unwrap();
        for status in [0x05, 0x25] {
            let mut fresh = fresh_header(status);
            fresh[0x10] = 0x81;
            fresh[37] = 0xad;
            fresh[0x2c..0x38].fill(0x55);
            fresh[0x38..0x88].fill(0xa6);
            fresh[0x88] = 12;
            fresh[0xa8..0xab].copy_from_slice(&[0x83, 0x84, 0x85]);
            fresh[0xaf..0xcf].fill(0xdd);
            finish_fixture_checksum(&mut fresh);

            let save = initialize_empty_v96_save(&fresh, &stats, &ranks, width).unwrap();
            let header = SaveHeader::parse(&save).unwrap();
            assert_eq!(header.name, b"NewOwner");
            assert_eq!(header.class_id, 4);
            assert_eq!(header.level, 1);
            assert_eq!(header.status, status & !1);
            assert_eq!(header.progression, 0);
            assert_eq!(save[37], 0xa0);
            assert_eq!(header.saved_acts, [0x80, 0, 0]);
            assert_eq!(save[0x10], 0x80);
            assert_eq!(&save[0x2c..0x38], &[0x55; 12]);
            assert_eq!(save[0x88], 12);
            assert_eq!(save[SAVED_SKILL_COUNT_OFFSET], SKILL_COUNT as u8);
            assert_eq!(&save[0x38..0x88], &[0xff, 0xff, 0, 0].repeat(20));
            assert!(
                header
                    .selected_skills
                    .iter()
                    .all(|record| record.skill_id().is_none() && record.item_index == 0)
            );
            assert_eq!(&save[0xaf..0xcf], &[0; 32]);

            assert_eq!(&save[335..345], b"Woo!\x06\0\0\0\x2a\x01");
            assert_eq!(&save[633..643], b"WS\x01\0\0\0\x50\0\x02\x01");
            assert_eq!(&save[713..717], &[0x01, 0x77, 0x34, 0]);
            assert_eq!(read_quests(&save).unwrap(), [[0; 48]; 3]);
            assert_eq!(read_waypoints(&save).unwrap(), [0; 3]);
            assert_eq!(
                read_npc_introductions(&save).unwrap(),
                NpcIntroductions {
                    primary: [[0; 8]; 3],
                    secondary: [[0; 8]; 3],
                }
            );
            assert_eq!(&save[765..775], b"gf\0\x22\x10\x3a\xfe\x03if");
            let sections = CountedCharacterSections::parse(&save, width).unwrap();
            assert_eq!(sections.stats, stats);
            assert_eq!(sections.skill_ranks, &ranks);
            let items = read_validated_player_items(&save, sections.items_offset, &tables).unwrap();
            assert!(items.records.is_empty());
            assert_eq!(&save[items.inventory], b"JM\0\0");
            assert_eq!(&save[items.corpse.clone()], b"JM\0\0");
            let start = items.corpse.end;
            if status & 0x20 != 0 {
                assert_eq!(&save[start..], b"jfkf\0");
                assert_eq!(
                    validate_expansion_tail(&save, start, &tables).unwrap(),
                    save.len()
                );
            } else {
                assert_eq!(start, save.len());
            }
        }
    }

    #[test]
    fn initialize_empty_v96_rejects_bad_envelopes_and_widths() {
        let ranks = [0; SKILL_COUNT];
        let saved = fresh_header(0x20);
        assert!(initialize_empty_v96_save(&saved, &[], &ranks, |_| None).is_err());

        let fresh = fresh_header(0x21);
        let mut trailing = fresh.to_vec();
        trailing.push(0);
        trailing[8..12].copy_from_slice(&((HEADER_LEN + 1) as u32).to_le_bytes());
        finish_fixture_checksum(&mut trailing);
        assert!(initialize_empty_v96_save(&trailing, &[], &ranks, |_| None).is_err());

        let mut corrupt = fresh;
        corrupt[12] ^= 1;
        assert!(initialize_empty_v96_save(&corrupt, &[], &ranks, |_| None).is_err());
        let mut leveled = fresh;
        leveled[43] = 2;
        finish_fixture_checksum(&mut leveled);
        assert!(initialize_empty_v96_save(&leveled, &[], &ranks, |_| None).is_err());

        let stat = CharStat {
            id: 0,
            param: 1,
            value: 2,
        };
        for width in [
            None,
            Some((0, 1)),
            Some((33, 1)),
            Some((2, 33)),
            Some((2, 0)),
            Some((1, 1)),
        ] {
            assert!(
                initialize_empty_v96_save(&fresh, std::slice::from_ref(&stat), &ranks, |_| width)
                    .is_err()
            );
        }
        let oversized = vec![stat; 513];
        assert!(
            initialize_empty_v96_save(&fresh, &oversized, &ranks, |_| {
                panic!("record limit must be checked before invoking the width callback")
            })
            .is_err()
        );
    }

    fn quest_fixture() -> [u8; 633] {
        let mut save = [0; 633];
        // The game's reader ignores the stored size word.
        save[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x29\x01");
        save[345..347].copy_from_slice(&[0x34, 0x12]);
        save[439..441].copy_from_slice(&[0xab, 0x89]);
        save[441..443].copy_from_slice(&[0x78, 0x56]);
        save[631..633].copy_from_slice(&[0x10, 0xfe]);
        save
    }

    #[test]
    fn reads_quest_words_across_all_three_difficulties() {
        let save = quest_fixture();
        let mut expected = [[0; 48]; 3];
        expected[0][0] = 0x1234;
        expected[0][47] = 0x89ab;
        expected[1][0] = 0x5678;
        expected[2][47] = 0xfe10;
        assert_eq!(read_quests(&save).unwrap(), expected);
        assert_eq!(read_quest_word(&save, 0, 48), None);
        assert_eq!(read_quest_word(&save, 3, 0), None);
    }

    #[test]
    fn validates_quest_length_magic_and_full_version_word() {
        let save = quest_fixture();
        assert!(read_quests(&save[..632]).is_err());
        for offset in [335, 342] {
            let mut bad = save;
            bad[offset] = 1;
            assert!(read_quests(&bad).is_err());
            assert_eq!(read_quest_word(&bad, 2, 47), Some(0xfe10));
        }
    }

    fn waypoint_fixture() -> [u8; 713] {
        let mut save = [0; 713];
        // Keep the outer version and size words noncanonical. The game's loader ignores them.
        save[633..641].copy_from_slice(b"WS\x07\0\0\0\x4f\0");
        save[641..649].copy_from_slice(&[2, 1, 0x23, 0x01, 0, 0, 0x80, 0xf5]);
        save[665..672].copy_from_slice(&[1, 1, 0x89, 0x67, 0x45, 0x23, 0x01]);
        save[689..696].copy_from_slice(&[0, 0, 0, 0, 0, 0x40, 0]);
        save
    }

    #[test]
    fn reads_raw_waypoint_masks_and_preserves_all_other_bytes_on_edit() {
        let mut save = waypoint_fixture();
        let mut expected = save;
        assert_eq!(
            read_waypoints(&save).unwrap(),
            [0x80_0000_0123, 0x01_2345_6789, 0x00_4000_0000],
        );

        write_waypoint_mask(&mut save, 1, 0xaa_42_8765_4321).unwrap();
        expected[667..672].copy_from_slice(&[0x21, 0x43, 0x65, 0x87, 0x42]);
        assert_eq!(save, expected);
        assert_eq!(read_waypoint_mask(&save, 1), Some(0x42_8765_4321));
    }

    #[test]
    fn reads_full_waypoint_history_without_the_record_tail() {
        let mut save = waypoint_fixture();
        let histories: [[u16; 8]; 3] = [
            [0x0102, 0x0123, 0, 0xf580, 0x1357, 0x2468, 0xdead, 0xbeef],
            [
                0x0101, 0x6789, 0x2345, 0xab01, 0xcdef, 0x5678, 0x9abc, 0xdef0,
            ],
            [0, 0x1357, 0x2468, 0xabcd, 0x9876, 0x5432, 0x10fe, 0x8001],
        ];
        for (difficulty, history) in histories.into_iter().enumerate() {
            let start = [641, 665, 689][difficulty];
            let end = start + 16;
            for (field, word) in save[start..end].chunks_exact_mut(2).zip(history) {
                field.copy_from_slice(&word.to_le_bytes());
            }
            save[end..start + 24].fill(0xa5);

            assert_eq!(
                read_waypoint_history(&save[..end], difficulty),
                Some(history)
            );
            assert_eq!(read_waypoint_history(&save[..end - 1], difficulty), None);
        }
        for (difficulty, history) in histories.into_iter().enumerate() {
            assert_eq!(read_waypoint_history(&save, difficulty), Some(history));
        }
        for invalid in [3, usize::MAX] {
            assert_eq!(read_waypoint_history(&save, invalid), None);
        }

        assert!(read_waypoints(&save).is_ok());
        save[633] = 0;
        assert!(read_waypoints(&save).is_err());
        assert_eq!(read_waypoint_history(&save, 0), Some(histories[0]));
    }

    #[test]
    fn validates_the_full_waypoint_section_and_each_record_tag() {
        let save = waypoint_fixture();
        assert!(read_waypoints(&save[..712]).is_err());
        for offset in [633, 641, 665, 689] {
            let mut bad = save;
            bad[offset] = 3;
            assert!(read_waypoints(&bad).is_err());
        }

        // The CLI still reads raw bits from saves with a malformed waypoint section.
        let mut bad = save;
        bad[641] = 3;
        assert_eq!(read_waypoint_mask(&bad, 0), Some(0x80_0000_0123));
    }

    #[test]
    fn reads_both_npc_introduction_banks_and_ignores_the_size_word() {
        let mut bytes = [0_u8; 767];
        assert_eq!(STATS_OFFSET, 765);
        bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
        bytes[765..767].copy_from_slice(b"gf");
        for (index, byte) in bytes[717..765].iter_mut().enumerate() {
            *byte = 0x80 + index as u8;
        }
        let expected = NpcIntroductions {
            primary: [
                [0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87],
                [0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d, 0x8e, 0x8f],
                [0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97],
            ],
            secondary: [
                [0x98, 0x99, 0x9a, 0x9b, 0x9c, 0x9d, 0x9e, 0x9f],
                [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7],
                [0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf],
            ],
        };
        assert_eq!(read_npc_introductions(&bytes), Ok(expected.clone()));
        bytes[715..717].copy_from_slice(&0xa501_u16.to_le_bytes());
        assert_eq!(read_npc_introductions(&bytes[..765]), Ok(expected));
        assert!(read_npc_introductions(&bytes[..764]).is_err());
        bytes[713..715].copy_from_slice(b"w4");
        assert!(read_npc_introductions(&bytes).is_err());
    }

    fn fixture() -> Vec<u8> {
        let mut save = vec![0; STATS_OFFSET];
        // Stat 7, three-bit parameter 5, five-bit value 21, and the 9-bit terminator.
        save.extend_from_slice(b"gf\x07\x5a\xff\x03if");
        let mut ranks = [0; SKILL_COUNT];
        ranks[4] = 3;
        save.extend_from_slice(&ranks);
        save.extend_from_slice(b"JM\0\0");
        save
    }

    #[test]
    fn reads_character_stats_and_fixed_skill_block() {
        let data = fixture();
        let width = |id| (id == 7).then_some((5, 3));
        let sections = CharacterSections::parse(&data, width).unwrap();
        assert_eq!(sections.stats, [CharStat { id: 7, param: 5, value: 21 }]);
        assert_eq!(sections.skill_ranks[4], 3);
        assert_eq!(&data[sections.items_offset..], b"JM\0\0");
        let skill_start = sections.items_offset - 2 - SKILL_COUNT;
        assert_eq!(
            encode_stats(&sections.stats, width).unwrap(),
            data[STATS_OFFSET..skill_start]
        );
    }

    #[test]
    fn encodes_raw_stats_in_order_and_leaves_the_following_sections_intact() {
        let stats = [
            CharStat {
                id: 42,
                param: u32::MAX,
                value: u32::MAX,
            },
            CharStat {
                id: 7,
                param: 0,
                value: 0,
            },
            CharStat {
                id: 42,
                param: u32::MAX,
                value: 0x8000_0000,
            },
        ];
        let width = |id| match id {
            7 => Some((21, 0)),
            42 => Some((32, 32)),
            _ => None,
        };
        let mut suffix = b"if".to_vec();
        suffix.extend([3; SKILL_COUNT]);
        suffix.extend_from_slice(b"JM\0\0opaque tail");

        let encoded = encode_stats(&stats, width).unwrap();
        let mut save = vec![0; STATS_OFFSET];
        save.extend(&encoded);
        save.extend(&suffix);
        let decoded = CharacterSections::parse(&save, width).unwrap();
        assert_eq!(decoded.stats, stats);
        assert_eq!(&save[decoded.items_offset - 2 - SKILL_COUNT..], suffix);
        assert_eq!(encode_stats(&decoded.stats, width).unwrap(), encoded);
        assert_eq!(encode_stats(&[], |_| None).unwrap(), b"gf\xff\x01");
    }

    #[test]
    fn replaces_one_stat_without_changing_packed_neighbors_or_suffix() {
        let width = |id| match id {
            6 => Some((21, 0)),
            12 => Some((7, 0)),
            _ => None,
        };
        let mut save = vec![0; STATS_OFFSET];
        save[8..16].copy_from_slice(b"metadata");
        save[SAVED_SKILL_COUNT_OFFSET] = 1;
        save.extend_from_slice(b"gf\x06\x00\x33\x00\x83\xd2\xff");
        save.extend_from_slice(b"if\x05JM\x01\0");
        // Generated compact tok record with nonzero terminal padding.
        let item = b"JM\0\0\x20\0\x64\0\x64\x42\xf7\xb6\x06\xe2";
        save.extend_from_slice(item);
        save.extend_from_slice(b"JM\x01\0JMraw corpseJM\x01\0");
        save.extend_from_slice(item);
        save.extend_from_slice(b"jfkf\0opaque");

        let mut expected = save.clone();
        expected[768..770].copy_from_slice(&[0x80, 0x34]);
        assert_eq!(
            replace_parameterless_stat(&mut save, 6, 0x1a40, width),
            Ok(true)
        );
        assert_eq!(save, expected);
        assert_eq!(&save[765..774], b"gf\x06\x80\x34\x00\x83\xd2\xff");
        let decoded = CountedCharacterSections::parse(&save, width).unwrap();
        assert_eq!(
            decoded.stats,
            [
                CharStat {
                    id: 6,
                    param: 0,
                    value: 0x1a40
                },
                CharStat {
                    id: 12,
                    param: 0,
                    value: 37
                },
            ]
        );
        assert_eq!(decoded.skill_ranks, &[5]);
        assert_eq!(decoded.items_offset, 777);

        assert_eq!(
            replace_parameterless_stat(&mut save, 6, 0x1a40, width),
            Ok(false)
        );
        assert_eq!(save, expected);
    }

    #[test]
    fn replaces_a_full_width_stat_with_repeated_unrelated_parameters() {
        let width = |id| match id {
            7 => Some((32, 0)),
            42 => Some((5, 32)),
            _ => None,
        };
        let mut rows = [
            CharStat {
                id: 42,
                param: 1,
                value: 5,
            },
            CharStat {
                id: 7,
                param: 0,
                value: 0x8000_0000,
            },
            CharStat {
                id: 42,
                param: u32::MAX,
                value: 12,
            },
            CharStat {
                id: 42,
                param: u32::MAX,
                value: 3,
            },
        ];
        let bytes = |rows: &[CharStat]| {
            let mut save = vec![0; STATS_OFFSET];
            save.extend(encode_stats(rows, width).unwrap());
            *save.last_mut().unwrap() |= 0xf0;
            save
        };
        let mut save = bytes(&rows);
        assert_eq!(
            replace_parameterless_stat(&mut save, 7, u32::MAX, width),
            Ok(true)
        );
        rows[1].value = u32::MAX;
        assert_eq!(save, bytes(&rows));
    }

    #[test]
    fn rejected_stat_replacements_never_change_input() {
        let width = |id| match id {
            6 => Some((21, 0)),
            7 => Some((5, 3)),
            12 => Some((7, 0)),
            _ => None,
        };
        let target = CharStat {
            id: 6,
            param: 0,
            value: 0x1980,
        };
        let following = CharStat {
            id: 12,
            param: 0,
            value: 37,
        };
        let parameterized = CharStat {
            id: 7,
            param: 0,
            value: 5,
        };
        let bytes = |rows: &[CharStat]| {
            let mut save = vec![0; STATS_OFFSET];
            save.extend(encode_stats(rows, width).unwrap());
            save
        };
        for (mut save, id, replacement, expected_error) in [
            (
                bytes(&[following.clone()]),
                6,
                1,
                "missing character stat 6",
            ),
            (
                bytes(&[target.clone(), target.clone()]),
                6,
                1,
                "multiple character stat records for 6",
            ),
            (
                bytes(&[target.clone()]),
                6,
                1 << 21,
                "character stat 6 value 2097152 exceeds 21 bits",
            ),
            (
                bytes(&[parameterized]),
                7,
                1,
                "character stat 7 has a saved parameter",
            ),
            (
                bytes(&[target.clone()]),
                0x1ff,
                1,
                "invalid character stat ID 511",
            ),
        ] {
            let before = save.clone();
            assert_eq!(
                replace_parameterless_stat(&mut save, id, replacement, width),
                Err(expected_error.into())
            );
            assert_eq!(save, before);
        }

        let full = bytes(&[target, following]);
        for end in STATS_OFFSET..full.len() {
            let mut truncated = full[..end].to_vec();
            assert!(replace_parameterless_stat(&mut truncated, 6, 0x1a40, width).is_err());
            assert_eq!(truncated.as_slice(), &full[..end]);
        }

        let mut save = full.clone();
        let missing_following_width = |id| (id == 6).then_some((21, 0));
        assert_eq!(
            replace_parameterless_stat(&mut save, 6, 0x1a40, missing_following_width),
            Err("unknown character stat 12".into()),
        );
        assert_eq!(save, full);
    }

    #[test]
    fn rejects_unrepresentable_character_stat_words() {
        for (id, param, value, widths) in [
            (0x1ff, 0, 0, Some((32, 0))),
            (0x200, 0, 0, Some((32, 0))),
            (7, 0, 0, None),
            (7, 0, 0, Some((0, 0))),
            (7, 0, 0, Some((33, 0))),
            (7, 0, 0, Some((32, 33))),
            (7, 1, 0, Some((32, 0))),
            (7, 8, 0, Some((32, 3))),
            (7, 0, 32, Some((5, 0))),
        ] {
            let stat = CharStat { id, param, value };
            assert!(encode_stats(&[stat], |_| widths).is_err());
        }
    }

    #[test]
    fn rank_count_preserves_the_declared_span_and_following_item_marker() {
        let stats = encode_stats(&[], |_| None).unwrap();
        for count in [0, 3, SKILL_COUNT as u8, u8::MAX] {
            let ranks: Vec<_> = (0..count).map(|index| index + 1).collect();
            let mut save = vec![0; STATS_OFFSET];
            save[SAVED_SKILL_COUNT_OFFSET] = count;
            save.extend_from_slice(&stats);
            let skill_start = save.len();
            save.extend_from_slice(b"if");
            save.extend_from_slice(&ranks);
            let items_start = save.len();
            save.extend_from_slice(b"JM\0\0");

            let decoded = CountedCharacterSections::parse(&save, |_| None).unwrap();
            assert!(decoded.stats.is_empty());
            assert_eq!(decoded.skill_ranks, ranks.as_slice());
            assert_eq!(decoded.items_offset, items_start);
            assert_eq!(&save[decoded.items_offset..], b"JM\0\0");
            if count != 0 {
                assert!(matches!(
                    CountedCharacterSections::parse(&save[..items_start - 1], |_| None),
                    Err(CharacterSectionError::Skills(reason)) if reason == "short skills section"
                ));
            }
            save[skill_start] = 0;
            assert!(matches!(
                CountedCharacterSections::parse(&save, |_| None),
                Err(CharacterSectionError::Skills(_))
            ));
        }
    }

    #[test]
    fn rejects_truncated_sections_invalid_widths_and_unknown_stats() {
        let data = fixture();
        let width = |id| (id == 7).then_some((5, 3));
        for length in [STATS_OFFSET, STATS_OFFSET + 3, STATS_OFFSET + 8 + SKILL_COUNT - 1] {
            assert!(CharacterSections::parse(&data[..length], width).is_err());
        }
        assert!(CharacterSections::parse(&data, |_| Some((33, 3))).is_err());
        assert!(CharacterSections::parse(&data, |_| Some((5, 33))).is_err());
        assert!(CharacterSections::parse(&data, |_| None).is_err());
    }

    /// The offset helpers and constants agree with the head layout (`spec/save/head.toml`) on every byte: a
    /// pseudo-random head with valid markers decodes, re-encodes byte for byte, and each helper reads what the
    /// layout names.
    #[test]
    fn offset_helpers_agree_with_the_head_layout() {
        use crate::layout::head::Head;
        use crate::save_header::{SAVED_ACT_BANK_COUNT, SAVED_ACT_BANK_OFFSET};
        use super::QUEST_OFF;

        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut bytes: Vec<u8> = (0..STATS_OFFSET)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect();
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[335..339].copy_from_slice(b"Woo!");
        bytes[633..635].copy_from_slice(b"WS");
        bytes[713..715].copy_from_slice(&[0x01, 0x77]);

        let head = Head::decode(&bytes).unwrap();
        assert!(head.trailing.is_empty());
        assert_eq!(head.encode(), bytes);

        assert_eq!(usize::from(head.header.skills), usize::from(bytes[SAVED_SKILL_COUNT_OFFSET]));
        assert_eq!(head.header.town, bytes[SAVED_ACT_BANK_OFFSET..][..SAVED_ACT_BANK_COUNT]);
        assert_eq!(QUEST_OFF, 335 + 10);
        for difficulty in 0..3 {
            for word in 0..48 {
                assert_eq!(
                    read_quest_word(&bytes, difficulty, word),
                    Some(head.quests.records[difficulty].words[word])
                );
            }
            let record = &head.waypoints.records[difficulty];
            assert_eq!(read_waypoint_history(&bytes, difficulty).unwrap().as_slice(), record.history);
            let mut mask = [0; 8];
            for (i, word) in record.history[1..4].iter().enumerate() {
                mask[i * 2..i * 2 + 2].copy_from_slice(&word.to_le_bytes());
            }
            mask[5..].fill(0);
            assert_eq!(read_waypoint_mask(&bytes, difficulty), Some(u64::from_le_bytes(mask)));

            let mut edited = bytes.clone();
            write_waypoint_mask(&mut edited, difficulty, 0x12_3456_789a).unwrap();
            let after = Head::decode(&edited).unwrap();
            let expected = [0x9a, 0x78, 0x56, 0x34, 0x12];
            let got: Vec<u8> = after.waypoints.records[difficulty].history[1..4]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            assert_eq!(got[..5], expected);
            assert_eq!(got[5], (record.history[3] >> 8) as u8, "the byte after the mask stays");
        }
        let mut envelope = bytes[..HEADER_LEN].to_vec();
        envelope[4..8].copy_from_slice(&VERSION.to_le_bytes());
        envelope[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        finish_fixture_checksum(&mut envelope);
        let header = SaveHeader::parse(&envelope).unwrap();
        assert_eq!(header.class_id, head.header.class);
        assert_eq!(header.level, head.header.level);
        assert_eq!(header.saved_acts.as_slice(), head.header.town);
        for (saved, layout) in header.selected_skills.iter().zip(&head.header.selected_skills) {
            assert_eq!((saved.skill_word, saved.item_index), (layout.skill, layout.item_index));
        }
    }
}
