//! Server message 0x28 (quest info): the quest record that the game server sends to the client. This is the only
//! decoder for it; the client's world state keeps the player's own record (`ClientWorld::quest_record`) and the
//! window binds it to the Quest Log. The module does no network I/O and has no UI dependency.
//!
//! 1.14d behaviour:
//! - 0x28 (103 bytes): id 0x28, unit type (u8), unit GUID (u32 LE), terminate type (u8), 96 record bytes.
//! - Receive framing: 0x28 is a fixed 103 bytes. The world layout frames it as `quest_info: opaque(102)` after the
//!   id.
//! - The server copies the player's quest record for the game's difficulty unchanged (48 u16 words = 96 bytes).
//! - Normal player record: unit type **6**, GUID 0, terminate type 0. The server sends it on the quest data request
//!   (join), on the quest init path that also sends 0x5E, and with the act-completion rewards at Warriv (act I) and
//!   Meshif (act II). Unit type 6 is a record marker, not one of the unit types 0..5.
//! - NPC variant: the server sends the same player record with unit type 1 (monster), the NPC's GUID and the NPC's
//!   quest flags in the terminate byte when an NPC interaction starts. It is decoded but is not a normal log record;
//!   the world state does not publish it (normal logs only).
//! - Units: flag `f` of quest record index `q` is bit `16 q + f` of the buffer, byte `bit >> 3`, mask
//!   `1 << (bit & 7)` (bit `f` of the word, least significant first). That is the u16 LE word `q`, bit `f`.
//! - Record indices: act I quests 1..6, 7 act I completed; act II 9..14, 15; act III 17..22, 23; act IV 25..27, 28;
//!   29..33 extra act flags; 34 unused; act V 35..40; 41 the 1.14d respec. Words 42..47 have no known meaning.
//! - Flags: 0 reward granted, 1 reward pending, 2 started, 3 leave town, 4 enter area, 5..11 custom 1..7, 12 update
//!   quest log, 13 primary goal done, 14 completed now, 15 completed before.
//!
//! Server message 0x29 (game quest flags, [`parse_game_quest_flags`]), same behaviour notes:
//! - 0x29 (97 bytes): id 0x29, 96 record bytes. The world layout frames it as `quest_log: opaque(96)`.
//! - The server copies the game's own quest flags (one record per game, not per player) the same way, so the units
//!   and indices above apply. Senders: the join's quest init (after 0x5E and 0x28), every NPC interaction start
//!   (after its 0x27) and the quest message path (after its 0x27). Each one replaces the previous.
//! - What the client reads from it (the Quest Log's thank-you and "completed by another player" pages) belongs to
//!   the reader.
//!
//! Not decoded here: the quest log status 0x52 / 0x5D / 0x50, which `crate::quest_status` decodes. Their state is not
//! derivable from these records.

/// Server message id.
pub const SRV_QUEST_INFO: u8 = 0x28;
/// Whole message length with its id.
pub const QUEST_INFO_LEN: usize = 103;
/// Quest record length (48 u16 words).
pub const QUEST_RECORD_BYTES: usize = 96;
/// Server message id of the game quest flags.
pub const SRV_GAME_QUEST_FLAGS: u8 = 0x29;
/// Whole 0x29 length with its id.
pub const GAME_QUEST_FLAGS_LEN: usize = 1 + QUEST_RECORD_BYTES;
/// Unit type of the player's own record.
pub const PLAYER_RECORD_UNIT_TYPE: u8 = 6;
/// Unit type of the NPC interaction variant (monster).
pub const NPC_RECORD_UNIT_TYPE: u8 = 1;

/// The 96-byte quest record exactly as the server sent it.
#[derive(Clone, Eq, PartialEq)]
pub struct QuestRecord {
    pub bytes: [u8; QUEST_RECORD_BYTES],
}

impl QuestRecord {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        Some(Self { bytes: bytes.try_into().ok()? })
    }

    /// The 16 flag bits of quest record index `quest` (bit `f` = flag `f`); `None` past the 48 words.
    pub fn word(&self, quest: u8) -> Option<u16> {
        let i = usize::from(quest) * 2;
        Some(u16::from_le_bytes([*self.bytes.get(i)?, *self.bytes.get(i + 1)?]))
    }

    /// Flag `flag` (0..=15) of quest record index `quest`.
    pub fn flag(&self, quest: u8, flag: u8) -> Option<bool> {
        (flag < 16).then_some(())?;
        Some(self.word(quest)? & (1 << flag) != 0)
    }
}

impl std::fmt::Debug for QuestRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let words: Vec<_> = (0..QUEST_RECORD_BYTES as u8 / 2)
            .filter_map(|q| self.word(q).filter(|&w| w != 0).map(|w| format!("{q}:{w:04x}")))
            .collect();
        write!(f, "QuestRecord[{}]", words.join(" "))
    }
}

/// Server message 0x28.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuestInfo {
    pub unit_type: u8,
    pub unit_guid: u32,
    /// 0 for the player record; the NPC's quest flags for the NPC variant.
    pub terminate_type: u8,
    pub record: QuestRecord,
}

impl QuestInfo {
    /// `packet` = the whole 103-byte message, id included.
    #[cfg(feature = "client")]
    pub fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() != QUEST_INFO_LEN || packet[0] != SRV_QUEST_INFO {
            return None;
        }
        Some(Self {
            unit_type: packet[1],
            unit_guid: u32::from_le_bytes(packet[2..6].try_into().ok()?),
            terminate_type: packet[6],
            record: QuestRecord::from_bytes(&packet[7..])?,
        })
    }

    /// The player's own record (unit type 6 with GUID 0, as every server sender writes it), else `None`.
    pub fn player_record(&self) -> Option<&QuestRecord> {
        (self.unit_type == PLAYER_RECORD_UNIT_TYPE && self.unit_guid == 0).then_some(&self.record)
    }
}

/// Server message 0x29: the game's quest flags. `packet` = the whole 97-byte message, id included.
#[cfg(feature = "client")]
pub fn parse_game_quest_flags(packet: &[u8]) -> Option<QuestRecord> {
    if packet.len() != GAME_QUEST_FLAGS_LEN || packet[0] != SRV_GAME_QUEST_FLAGS {
        return None;
    }
    QuestRecord::from_bytes(&packet[1..])
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    use super::*;

    /// A 0x29 message whose game record has Den of Evil (index 1) flag 13 set and Andariel (index 6) flag 0.
    pub(crate) fn game_quest_flags() -> Vec<u8> {
        let mut p = vec![0u8; GAME_QUEST_FLAGS_LEN];
        p[0] = SRV_GAME_QUEST_FLAGS;
        p[1 + 3] = 0x20;
        p[1 + 12] = 0x01;
        p
    }

    #[test]
    fn game_quest_flags_layout() {
        let record = parse_game_quest_flags(&game_quest_flags()).unwrap();
        assert_eq!((record.word(1), record.flag(1, 13), record.flag(6, 0), record.flag(6, 1)), (Some(0x2000), Some(true), Some(true), Some(false)));
        let p = game_quest_flags();
        assert_eq!(parse_game_quest_flags(&p[..96]), None, "short");
        let mut long = p.clone();
        long.push(0);
        assert_eq!(parse_game_quest_flags(&long), None, "long");
        let mut other = p;
        other[0] = SRV_QUEST_INFO;
        assert_eq!(parse_game_quest_flags(&other), None, "another id");
    }

    /// A 0x28 message with record index 1 (Den of Evil) = reward granted + primary goal done, index 7 (act I
    /// completed) = reward granted, and index 41 (respec) = started.
    pub(crate) fn quest_info(unit_type: u8, guid: u32, terminate: u8) -> Vec<u8> {
        let mut p = vec![SRV_QUEST_INFO, unit_type];
        p.extend_from_slice(&guid.to_le_bytes());
        p.push(terminate);
        let mut record = [0u8; QUEST_RECORD_BYTES];
        record[2] = 0x01;
        record[3] = 0x20;
        record[14] = 0x01;
        record[82] = 0x04;
        p.extend_from_slice(&record);
        p
    }

    #[test]
    fn player_record_layout_and_units() {
        let p = quest_info(PLAYER_RECORD_UNIT_TYPE, 0, 0);
        assert_eq!(p.len(), QUEST_INFO_LEN);
        let info = QuestInfo::parse(&p).unwrap();
        let record = info.player_record().unwrap();
        assert_eq!(record.word(1), Some(0x2001));
        assert_eq!((record.flag(1, 0), record.flag(1, 13), record.flag(1, 2)), (Some(true), Some(true), Some(false)));
        assert_eq!((record.word(7), record.flag(41, 2)), (Some(0x0001), Some(true)));
        assert_eq!((record.word(0), record.word(47), record.word(48), record.flag(1, 16)), (Some(0), Some(0), None, None));
        assert_eq!(format!("{record:?}"), "QuestRecord[1:2001 7:0001 41:0004]");
    }

    #[test]
    fn npc_variant_is_not_the_normal_record() {
        let info = QuestInfo::parse(&quest_info(NPC_RECORD_UNIT_TYPE, 0x2A, 0x05)).unwrap();
        assert_eq!((info.unit_type, info.unit_guid, info.terminate_type), (1, 0x2A, 0x05));
        assert_eq!(info.player_record(), None);
        assert_eq!(QuestInfo::parse(&quest_info(PLAYER_RECORD_UNIT_TYPE, 9, 0)).unwrap().player_record(), None);
    }

    #[test]
    fn rejects_other_lengths_and_ids() {
        let p = quest_info(PLAYER_RECORD_UNIT_TYPE, 0, 0);
        assert_eq!(QuestInfo::parse(&p[..102]), None);
        let mut long = p.clone();
        long.push(0);
        assert_eq!(QuestInfo::parse(&long), None);
        let mut other = p;
        other[0] = 0x29;
        assert_eq!(QuestInfo::parse(&other), None);
    }
}
