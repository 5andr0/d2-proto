//! Structured serde JSON and canonical binary ABI bridge for on-demand mod packet inspection,
//! mutation, and injection.
//!
//! Converts between typed [`ClientMessage`] / [`ServerMessage`] values and either `serde_json::Value`
//! or the compact canonical little-endian binary ABI (`binary::MOD_BIN_ABI_VERSION = 1`) so Tier 2
//! Wasm and Tier 3 Rust mods never handle raw bit-aligned wire bytes directly.
//! Re-encoding always routes back through the official `d2-gs` and `d2-items` codecs.
//!
//! When a host supplies [`ModPacketTables`] (derived from its loaded `.txt` tables), the
//! bit-packed variable packets `0x9C` (`ItemWorld`), `0x9D` (`ItemOwned`), `0xAC` (`AssignNpc`),
//! `0xA8` (`SetState`), and `0xAA` (`AddState`) are automatically decoded into typed fields
//! and re-encoded back into exact wire bitstreams whenever modified or injected.

pub mod binary;

pub use binary::{
    BinReader, BinWriter, DIR_C2S, DIR_S2C, MOD_BIN_ABI_VERSION,
};
#[cfg(any(feature = "client", feature = "server"))]
pub use binary::{
    decode_c2s_frame_to_bin, decode_s2c_frame_to_bin, decode_s2c_frame_to_bin_with_tables,
    encode_c2s_bytes_from_bin, encode_s2c_bytes_from_bin, encode_s2c_bytes_from_bin_with_tables,
};

use d2_items::layout::item as item_layout;
use d2_tables::{SaveTables, StatColumns};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::d2gs_messages::{ClientMessage, ServerMessage};
use crate::monsters::{
    AssignBits, AssignStop, AssignTables, MonsterClassId, SentStat, ServerUnitId, SuperUniqueId,
    UniqueInfo,
};
use crate::unit_states::{SendWidth, StateMessage, StateStat};

const STAT_ARMORCLASS: u16 = 31;
const STAT_DURABILITY: u16 = 72;
const STAT_MAX_DURABILITY: u16 = 73;
const STAT_QUEST_DIFFICULTY: u16 = 356;

const ITEM_FLAG_IDENTIFIED: u32 = 0x10;
const ITEM_FLAG_SOCKETED: u32 = 0x800;
const ITEM_FLAG_EAR: u32 = 0x1_0000;
const ITEM_FLAG_COMPACT: u32 = 0x20_0000;
const ITEM_FLAG_PERSONALIZED: u32 = 0x100_0000;
const ITEM_FLAG_GAMBLE: u32 = 0x200_0000;
const ITEM_FLAG_RUNEWORD: u32 = 0x400_0000;

/// Host `.txt` table lookups used to decode and re-encode bit-packed D2GS packets
/// (`0x9C`/`0x9D`, `0xAC`, `0xA8`/`0xAA`).
pub trait ModPacketTables: Send + Sync {
    /// Item bitstream tables (`d2_tables::SaveTables`) for `0x9C` / `0x9D`.
    fn item_tables(&self) -> Option<&dyn SaveTables> {
        None
    }

    /// Monster assignment bitstream tables (`d2_gs::monsters::AssignTables`) for `0xAC`.
    fn assign_tables(&self) -> Option<&dyn AssignTables> {
        None
    }

    /// `ItemStatCost.txt` `(Send Bits, Send Param Bits, Signed)` for `0xA8` / `0xAA`.
    fn state_stat_width(&self, _stat: u16) -> Option<SendWidth> {
        None
    }
}

/// Decoded item position (`Ground` for modes 3/5, `Stored` otherwise).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecodedItemPosition {
    Ground { x: u16, y: u16 },
    Stored { body_loc: u8, x: u8, y: u8, page: u8 },
}

/// Decoded player ear metadata on compact or extended ear items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedEar {
    pub class: u8,
    pub level: u8,
    pub name: String,
}

/// Decoded normal-quality item subtype payload (charm affix, monster body part, or scroll/book).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedNormalData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charm: Option<(bool, u16)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_part: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll: Option<u8>,
}

/// Decoded item quality-specific payload for `0x9C` / `0x9D`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecodedQualityData {
    Low {
        index: u8,
    },
    Normal(DecodedNormalData),
    Superior {
        index: u8,
    },
    Magic {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefix: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suffix: Option<u16>,
    },
    Set {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<u16>,
    },
    Rare {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name1: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name2: Option<u8>,
        affixes: [Option<u16>; 6],
    },
    Unique {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        row: Option<u16>,
    },
    Crafted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name1: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name2: Option<u8>,
        affixes: [Option<u16>; 6],
    },
    Tempered {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name1: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name2: Option<u8>,
    },
}

/// One decoded item stat (`value` has `Save Add` already subtracted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedItemStat {
    pub id: u16,
    #[serde(default)]
    pub param: u32,
    pub value: i64,
}

/// Full named JSON representation of a `0x9C` (`ItemWorld`) or `0x9D` (`ItemOwned`) item bitstream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedItem {
    pub id: u32,
    pub action: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub flags: u32,
    #[serde(default = "default_item_format")]
    pub format: u16,
    pub mode: u8,
    pub position: DecodedItemPosition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_socketed: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ilvl: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gfx: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_affix: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_data: Option<DecodedQualityData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runeword: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ear: Option<DecodedEar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defense: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub durability: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_durability: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gold: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quest_difficulty: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sockets: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_mask: Option<u8>,
    #[serde(default)]
    pub stats: Vec<DecodedItemStat>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub set_stats: Vec<Vec<DecodedItemStat>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runeword_stats: Vec<DecodedItemStat>,
}

fn default_item_format() -> u16 {
    101
}

/// Decoded unique/champion/superunique monster metadata from `0xAC` `AssignNpc`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedUniqueInfo {
    pub champion: bool,
    pub unique: bool,
    pub superunique: bool,
    pub minion: bool,
    pub ghostly: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superunique_id: Option<u16>,
    #[serde(default)]
    pub umods: Vec<u8>,
    pub name_seed: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hireling_owner: Option<u32>,
}

/// One decoded `SEND_OTHER` monster stat from `0xAC` `AssignNpc`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedSentStat {
    pub stat: u16,
    #[serde(default)]
    pub param: u32,
    pub value: u32,
}

/// Decoded `0xAC` `AssignNpc` tail bitstream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedAssignBits {
    pub mode: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<[u8; 16]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique: Option<DecodedUniqueInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stored_owner: Option<u32>,
    #[serde(default)]
    pub stats: Vec<DecodedSentStat>,
    #[serde(default)]
    pub padding_bits: u32,
}

/// One decoded stat entry from `0xA8` (`SetState`) or `0xAA` (`AddState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedStateStat {
    pub stat: u16,
    #[serde(default)]
    pub param: u32,
    pub value: i32,
}

/// One state entry inside `0xAA` (`AddState`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedUnitState {
    pub state: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<Vec<DecodedStateStat>>,
}

/// Serialize a decoded C2S [`ClientMessage`] into structured JSON.
pub fn encode_c2s_json(message: &ClientMessage) -> Result<Value, String> {
    serde_json::to_value(message).map_err(|e| format!("failed to serialize C2S packet: {e}"))
}

/// Deserialize structured JSON into a typed [`ClientMessage`].
pub fn decode_c2s_json(value: &Value) -> Result<ClientMessage, String> {
    serde_json::from_value(value.clone())
        .map_err(|e| format!("failed to deserialize C2S packet: {e}"))
}

/// Serialize structured C2S JSON directly into official bit-aligned D2GS wire bytes.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_c2s_bytes_from_json(value: &Value) -> Result<(u8, Vec<u8>), String> {
    let msg = decode_c2s_json(value)?;
    Ok((msg.opcode(), msg.frame()))
}

/// Decode a raw C2S wire frame into `(opcode, structured JSON)`.
#[cfg(feature = "server")]
pub fn decode_c2s_frame_to_json(frame: &[u8]) -> Result<(u8, Value), String> {
    let msg = ClientMessage::decode(frame).map_err(|e| e.to_string())?;
    let op = msg.opcode();
    let json = encode_c2s_json(&msg)?;
    Ok((op, json))
}

/// Serialize a decoded S2C [`ServerMessage`] into structured JSON (without `.txt` bitstream expansion).
pub fn encode_s2c_json(message: &ServerMessage) -> Result<Value, String> {
    serde_json::to_value(message).map_err(|e| format!("failed to serialize S2C packet: {e}"))
}

/// Deserialize structured JSON into a typed [`ServerMessage`] (without `.txt` bitstream re-encoding).
pub fn decode_s2c_json(value: &Value) -> Result<ServerMessage, String> {
    serde_json::from_value(value.clone())
        .map_err(|e| format!("failed to deserialize S2C packet: {e}"))
}

/// Serialize structured S2C JSON directly into official bit-aligned D2GS wire bytes
/// (without `.txt` table re-encoding for `0x9C`/`0x9D`/`0xAC`/`0xA8`/`0xAA`).
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_bytes_from_json(value: &Value) -> Result<(u8, Vec<u8>), String> {
    encode_s2c_bytes_from_json_with_tables(value, None)
}

/// Serialize structured S2C JSON into official bit-aligned D2GS wire bytes, re-encoding any
/// host-decoded bitstreams (`0x9C`/`0x9D` `decoded`, `0xAC` `decoded`, `0xA8` `decoded_stats`,
/// `0xAA` `decoded_states`) using `tables` when present.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_bytes_from_json_with_tables(
    value: &Value,
    tables: Option<&dyn ModPacketTables>,
) -> Result<(u8, Vec<u8>), String> {
    let mut normalized = value.clone();
    if let Some(tables) = tables {
        reencode_s2c_bitstreams(&mut normalized, tables)?;
    }
    let msg = decode_s2c_json(&normalized)?;
    Ok((msg.opcode(), msg.frame()))
}

/// Decode a raw S2C wire frame into `(opcode, structured JSON)` without `.txt` table expansion.
#[cfg(feature = "client")]
pub fn decode_s2c_frame_to_json(frame: &[u8]) -> Result<(u8, Value), String> {
    decode_s2c_frame_to_json_with_tables(frame, None)
}

/// Decode a raw S2C wire frame into `(opcode, structured JSON)`, enriching `0x9C`/`0x9D`,
/// `0xAC`, `0xA8`, and `0xAA` with full named fields decoded via `tables`.
#[cfg(feature = "client")]
pub fn decode_s2c_frame_to_json_with_tables(
    frame: &[u8],
    tables: Option<&dyn ModPacketTables>,
) -> Result<(u8, Value), String> {
    let msg = ServerMessage::decode(frame).map_err(|e| e.to_string())?;
    let op = msg.opcode();
    let json = encode_s2c_json_with_tables(&msg, frame, tables)?;
    Ok((op, json))
}

/// Serialize a decoded [`ServerMessage`] into structured JSON, enriching bit-packed packets
/// (`0x9C`/`0x9D`, `0xAC`, `0xA8`, `0xAA`) when `tables` is provided.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_json_with_tables(
    message: &ServerMessage,
    raw_frame: &[u8],
    tables: Option<&dyn ModPacketTables>,
) -> Result<Value, String> {
    let mut json = encode_s2c_json(message)?;
    let Some(tables) = tables else {
        return Ok(json);
    };
    match message {
        ServerMessage::ItemWorld(pkt) => {
            if let Some(item_tables) = tables.item_tables()
                && let Ok(decoded) = decode_item_bits(pkt.item_id, pkt.action, &pkt.bits, item_tables)
                && let Some(obj) = json.get_mut("ItemWorld").and_then(Value::as_object_mut)
            {
                obj.insert(
                    "decoded".to_owned(),
                    serde_json::to_value(decoded)
                        .map_err(|e| format!("failed to serialize decoded 0x9C item: {e}"))?,
                );
            }
        }
        ServerMessage::ItemOwned(pkt) => {
            if let Some(item_tables) = tables.item_tables()
                && let Ok(decoded) = decode_item_bits(pkt.item_id, pkt.action, &pkt.bits, item_tables)
                && let Some(obj) = json.get_mut("ItemOwned").and_then(Value::as_object_mut)
            {
                obj.insert(
                    "decoded".to_owned(),
                    serde_json::to_value(decoded)
                        .map_err(|e| format!("failed to serialize decoded 0x9D item: {e}"))?,
                );
            }
        }
        ServerMessage::AssignNpc(pkt) => {
            if let Some(assign_tables) = tables.assign_tables() {
                let bits = crate::monsters::decode_assign_bits(
                    MonsterClassId(pkt.class_id),
                    &pkt.bits,
                    Some(assign_tables),
                );
                if bits.stop == AssignStop::Complete
                    && let Some(obj) = json.get_mut("AssignNpc").and_then(Value::as_object_mut)
                {
                    let decoded = DecodedAssignBits::from(bits);
                    obj.insert(
                        "decoded".to_owned(),
                        serde_json::to_value(decoded)
                            .map_err(|e| format!("failed to serialize decoded 0xAC bits: {e}"))?,
                    );
                }
            }
        }
        ServerMessage::SetState(_) => {
            if let Ok((StateMessage::Set { stats, .. }, _)) =
                crate::unit_states::decode_state_message(raw_frame, |id| {
                    tables.state_stat_width(id)
                })
                && let Some(obj) = json.get_mut("SetState").and_then(Value::as_object_mut)
            {
                let decoded: Vec<DecodedStateStat> = stats.into_iter().map(Into::into).collect();
                obj.insert(
                    "decoded_stats".to_owned(),
                    serde_json::to_value(decoded)
                        .map_err(|e| format!("failed to serialize decoded 0xA8 stats: {e}"))?,
                );
            }
        }
        ServerMessage::AddState(_) => {
            if let Ok((StateMessage::All { states, .. }, _)) =
                crate::unit_states::decode_state_message(raw_frame, |id| {
                    tables.state_stat_width(id)
                })
                && let Some(obj) = json.get_mut("AddState").and_then(Value::as_object_mut)
            {
                let decoded: Vec<DecodedUnitState> = states
                    .into_iter()
                    .map(|(state, list)| DecodedUnitState {
                        state,
                        stats: list.map(|s| s.into_iter().map(Into::into).collect()),
                    })
                    .collect();
                obj.insert(
                    "decoded_states".to_owned(),
                    serde_json::to_value(decoded)
                        .map_err(|e| format!("failed to serialize decoded 0xAA states: {e}"))?,
                );
            }
        }
        _ => {}
    }
    Ok(json)
}

#[cfg(any(feature = "client", feature = "server"))]
fn reencode_s2c_bitstreams(value: &mut Value, tables: &dyn ModPacketTables) -> Result<(), String> {
    let Some(root) = value.as_object_mut() else {
        return Ok(());
    };
    if let Some(obj) = root.get_mut("ItemWorld").and_then(Value::as_object_mut) {
        if let Some(decoded_val) = obj.remove("decoded") {
            let item_tables = tables
                .item_tables()
                .ok_or_else(|| "cannot re-encode 0x9C decoded item without item tables".to_owned())?;
            let decoded: DecodedItem = serde_json::from_value(decoded_val)
                .map_err(|e| format!("invalid 0x9C decoded item JSON: {e}"))?;
            let bits = encode_item_bits(&decoded, item_tables)?;
            obj.insert("item_id".to_owned(), Value::from(decoded.id));
            obj.insert("action".to_owned(), Value::from(decoded.action));
            obj.insert(
                "bits".to_owned(),
                serde_json::to_value(bits)
                    .map_err(|e| format!("failed to serialize 0x9C bits: {e}"))?,
            );
        }
        return Ok(());
    }
    if let Some(obj) = root.get_mut("ItemOwned").and_then(Value::as_object_mut) {
        if let Some(decoded_val) = obj.remove("decoded") {
            let item_tables = tables
                .item_tables()
                .ok_or_else(|| "cannot re-encode 0x9D decoded item without item tables".to_owned())?;
            let decoded: DecodedItem = serde_json::from_value(decoded_val)
                .map_err(|e| format!("invalid 0x9D decoded item JSON: {e}"))?;
            let bits = encode_item_bits(&decoded, item_tables)?;
            obj.insert("item_id".to_owned(), Value::from(decoded.id));
            obj.insert("action".to_owned(), Value::from(decoded.action));
            obj.insert(
                "bits".to_owned(),
                serde_json::to_value(bits)
                    .map_err(|e| format!("failed to serialize 0x9D bits: {e}"))?,
            );
        }
        return Ok(());
    }
    if let Some(obj) = root.get_mut("AssignNpc").and_then(Value::as_object_mut) {
        if let Some(decoded_val) = obj.remove("decoded") {
            let assign_tables = tables.assign_tables().ok_or_else(|| {
                "cannot re-encode 0xAC decoded bits without assign tables".to_owned()
            })?;
            let class_id = obj
                .get("class_id")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xAC AssignNpc missing class_id".to_owned())?
                as u16;
            let decoded: DecodedAssignBits = serde_json::from_value(decoded_val)
                .map_err(|e| format!("invalid 0xAC decoded JSON: {e}"))?;
            let assign_bits = AssignBits::from(decoded);
            let bits = crate::monsters::encode_assign_bits(
                MonsterClassId(class_id),
                &assign_bits,
                Some(assign_tables),
            )
            .map_err(|stop| format!("failed to encode 0xAC bitstream: {stop:?}"))?;
            obj.insert(
                "bits".to_owned(),
                serde_json::to_value(bits)
                    .map_err(|e| format!("failed to serialize 0xAC bits: {e}"))?,
            );
        }
        return Ok(());
    }
    if let Some(obj) = root.get_mut("SetState").and_then(Value::as_object_mut) {
        if let Some(decoded_val) = obj.remove("decoded_stats") {
            let decoded: Vec<DecodedStateStat> = serde_json::from_value(decoded_val)
                .map_err(|e| format!("invalid 0xA8 decoded_stats JSON: {e}"))?;
            let unit_type = obj
                .get("unit_type")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xA8 SetState missing unit_type".to_owned())?
                as u8;
            let unit_id = obj
                .get("unit_id")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xA8 SetState missing unit_id".to_owned())?
                as u32;
            let state = obj
                .get("state")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xA8 SetState missing state".to_owned())?
                as u8;
            let msg = StateMessage::Set {
                unit_type,
                unit_id,
                state,
                stats: decoded.into_iter().map(Into::into).collect(),
            }
            .to_server_message(|id| tables.state_stat_width(id))
            .map_err(|e| format!("failed to encode 0xA8 state stats: {e}"))?;
            if let ServerMessage::SetState(set) = msg {
                obj.insert(
                    "stats".to_owned(),
                    serde_json::to_value(set.stats)
                        .map_err(|e| format!("failed to serialize 0xA8 stats: {e}"))?,
                );
            }
        }
        return Ok(());
    }
    if let Some(obj) = root.get_mut("AddState").and_then(Value::as_object_mut) {
        if let Some(decoded_val) = obj.remove("decoded_states") {
            let decoded: Vec<DecodedUnitState> = serde_json::from_value(decoded_val)
                .map_err(|e| format!("invalid 0xAA decoded_states JSON: {e}"))?;
            let unit_type = obj
                .get("unit_type")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xAA AddState missing unit_type".to_owned())?
                as u8;
            let unit_id = obj
                .get("unit_id")
                .and_then(Value::as_u64)
                .ok_or_else(|| "0xAA AddState missing unit_id".to_owned())?
                as u32;
            let states = decoded
                .into_iter()
                .map(|entry| {
                    (
                        entry.state,
                        entry.stats.map(|s| s.into_iter().map(Into::into).collect()),
                    )
                })
                .collect();
            let msg = StateMessage::All {
                unit_type,
                unit_id,
                states,
            }
            .to_server_message(|id| tables.state_stat_width(id))
            .map_err(|e| format!("failed to encode 0xAA state list: {e}"))?;
            if let ServerMessage::AddState(add) = msg {
                obj.insert(
                    "stats".to_owned(),
                    serde_json::to_value(add.stats)
                        .map_err(|e| format!("failed to serialize 0xAA stats: {e}"))?,
                );
            }
        }
        return Ok(());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 0x9C / 0x9D item bitstream <-> DecodedItem conversions
// ---------------------------------------------------------------------------

fn code_to_string(code: u32) -> String {
    let bytes = code.to_le_bytes();
    let end = bytes
        .iter()
        .rposition(|&b| b != b' ' && b != 0)
        .map_or(0, |i| i + 1);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn string_to_code(code: &str) -> Result<u32, String> {
    let raw = code.as_bytes();
    if raw.len() > 4 {
        return Err(format!("item base code '{code}' exceeds 4 bytes"));
    }
    let mut padded = [b' '; 4];
    padded[..raw.len()].copy_from_slice(raw);
    Ok(u32::from_le_bytes(padded))
}

fn bytes7_to_string(bytes: &[u8]) -> String {
    let trimmed: Vec<u8> = bytes.iter().copied().take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&trimmed).into_owned()
}

fn string_to_bytes7(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = s.bytes().take(15).map(|b| b & 0x7F).collect();
    out.push(0);
    out
}

fn unbias_stat(stored: u64, stat_id: u16, tables: &dyn SaveTables) -> Result<i64, String> {
    let cols = tables
        .stat(stat_id)
        .ok_or_else(|| format!("missing itemstatcost row for stat {stat_id}"))?;
    Ok(stored as i64 - cols.save_add)
}

fn bias_stat(value: i64, stat_id: u16, tables: &dyn SaveTables) -> Result<u64, String> {
    let cols = tables
        .stat(stat_id)
        .ok_or_else(|| format!("missing itemstatcost row for stat {stat_id}"))?;
    bias_with_cols(value, stat_id, cols)
}

fn bias_with_cols(value: i64, stat_id: u16, cols: StatColumns) -> Result<u64, String> {
    let biased = value
        .checked_add(cols.save_add)
        .ok_or_else(|| format!("stat {stat_id} value overflow"))?;
    let raw = u64::try_from(biased)
        .map_err(|_| format!("stat {stat_id} value {value} below Save Add ({})", cols.save_add))?;
    if cols.save_bits < 64 && raw >> cols.save_bits != 0 {
        return Err(format!(
            "stat {stat_id} stored value {raw} exceeds {} save bits",
            cols.save_bits
        ));
    }
    Ok(raw)
}

fn unpack_stat_list(
    list: &item_layout::StatList,
    tables: &dyn SaveTables,
) -> Result<Vec<DecodedItemStat>, String> {
    let mut out = Vec::new();
    for s in &list.stats {
        if s.id == 511 {
            break;
        }
        let param = s.param.unwrap_or(0) as u32;
        if let Some(v) = s.value {
            out.push(DecodedItemStat {
                id: s.id,
                param,
                value: unbias_stat(v, s.id, tables)?,
            });
        }
        if let Some(v2) = s.value2 {
            let id2 = s.id + 1;
            out.push(DecodedItemStat {
                id: id2,
                param: 0,
                value: unbias_stat(v2, id2, tables)?,
            });
        }
        if let Some(v3) = s.value3 {
            let id3 = s.id + 2;
            out.push(DecodedItemStat {
                id: id3,
                param: 0,
                value: unbias_stat(v3, id3, tables)?,
            });
        }
    }
    Ok(out)
}

fn pack_stat_list(
    stats: &[DecodedItemStat],
    tables: &dyn SaveTables,
) -> Result<item_layout::StatList, String> {
    let mut out = Vec::with_capacity(stats.len() + 1);
    let mut idx = 0;
    while idx < stats.len() {
        let cur = stats[idx];
        if cur.id >= 511 {
            return Err(format!("invalid item stat id {}", cur.id));
        }
        let cols = tables
            .stat(cur.id)
            .ok_or_else(|| format!("missing itemstatcost row for stat {}", cur.id))?;
        let val = bias_with_cols(cur.value, cur.id, cols)?;
        let grouped = d2_items::stream::record_ids(cur.id);
        if !grouped.is_empty() {
            let id2 = cur.id + 1;
            let v2_val = if idx + 1 < stats.len() && stats[idx + 1].id == id2 {
                idx += 1;
                stats[idx].value
            } else {
                0
            };
            let v2 = bias_stat(v2_val, id2, tables)?;
            let v3 = if matches!(cur.id, 54 | 57) {
                let id3 = cur.id + 2;
                let v3_val = if idx + 1 < stats.len() && stats[idx + 1].id == id3 {
                    idx += 1;
                    stats[idx].value
                } else {
                    0
                };
                Some(bias_stat(v3_val, id3, tables)?)
            } else {
                None
            };
            out.push(item_layout::Stat {
                id: cur.id,
                param: None,
                value: Some(val),
                value2: Some(v2),
                value3: v3,
            });
        } else {
            let param = (cols.save_param_bits > 0).then_some(u64::from(cur.param));
            out.push(item_layout::Stat {
                id: cur.id,
                param,
                value: Some(val),
                value2: None,
                value3: None,
            });
        }
        idx += 1;
    }
    out.push(item_layout::Stat {
        id: 511,
        param: None,
        value: None,
        value2: None,
        value3: None,
    });
    Ok(item_layout::StatList { stats: out })
}

/// Decode a `0x9C`/`0x9D` client-form item bitstream into a full named [`DecodedItem`].
pub fn decode_item_bits(
    id: u32,
    action: u8,
    bits: &[u8],
    tables: &dyn SaveTables,
) -> Result<DecodedItem, String> {
    let raw = item_layout::Item::decode(bits, &item_layout::Params { server: false }, tables)
        .map_err(|e| format!("failed to decode item bitstream: {e}"))?;
    let position = if let Some(g) = raw.ground {
        DecodedItemPosition::Ground { x: g.x, y: g.y }
    } else if let Some(s) = raw.stored {
        DecodedItemPosition::Stored {
            body_loc: s.body_loc,
            x: s.x,
            y: s.y,
            page: s.page,
        }
    } else {
        DecodedItemPosition::Stored {
            body_loc: 0,
            x: 0,
            y: 0,
            page: 0,
        }
    };

    let mut out = DecodedItem {
        id,
        action,
        code: None,
        flags: raw.flags,
        format: raw.format,
        mode: raw.mode,
        position,
        n_socketed: None,
        ilvl: None,
        quality: None,
        gfx: None,
        auto_affix: None,
        quality_data: None,
        runeword: None,
        ear: None,
        personal_name: None,
        defense: None,
        durability: None,
        max_durability: None,
        quantity: None,
        gold: None,
        quest_difficulty: None,
        sockets: None,
        set_mask: None,
        stats: Vec::new(),
        set_stats: Vec::new(),
        runeword_stats: Vec::new(),
    };

    if let Some(compact) = raw.compact {
        if let Some(ear) = compact.ear {
            out.ear = Some(DecodedEar {
                class: ear.class,
                level: ear.level,
                name: bytes7_to_string(&ear.name),
            });
        }
        if let Some(coded) = compact.coded {
            out.code = Some(code_to_string(coded.code));
            out.gold = coded.gold.map(|g| g.amount as u32);
            out.quest_difficulty = coded
                .quest_difficulty
                .map(|q| unbias_stat(q, STAT_QUEST_DIFFICULTY, tables))
                .transpose()?;
        }
        return Ok(out);
    }

    if let Some(complete) = raw.complete {
        out.code = Some(code_to_string(complete.code));
        if let Some(rest) = complete.rest {
            out.n_socketed = Some(rest.n_socketed);
            out.ilvl = Some(rest.ilvl);
            out.quality = Some(rest.quality);
            out.gfx = rest.gfx;
            out.auto_affix = rest.auto_affix;
            out.quality_data = match (rest.quality, rest.quality_data) {
                (1, item_layout::CompleteRestQualityData::FileIndex(f)) => {
                    Some(DecodedQualityData::Low { index: f.index })
                }
                (2, item_layout::CompleteRestQualityData::NormalData(n)) => {
                    Some(DecodedQualityData::Normal(DecodedNormalData {
                        charm: n.charm.map(|c| (c.prefix, c.affix)),
                        body_part: n.body_part,
                        scroll: n.scroll,
                    }))
                }
                (3, item_layout::CompleteRestQualityData::FileIndex(f)) => {
                    Some(DecodedQualityData::Superior { index: f.index })
                }
                (4, item_layout::CompleteRestQualityData::Magic(m)) => {
                    Some(DecodedQualityData::Magic {
                        prefix: m.prefix,
                        suffix: m.suffix,
                    })
                }
                (5, item_layout::CompleteRestQualityData::QualityRow(q)) => {
                    Some(DecodedQualityData::Set { row: q.row })
                }
                (6, item_layout::CompleteRestQualityData::Rare(r)) => {
                    let mut affixes = [None; 6];
                    for (slot, src) in affixes.iter_mut().zip(r.affixes.iter()) {
                        *slot = src.affix;
                    }
                    Some(DecodedQualityData::Rare {
                        name1: r.name1,
                        name2: r.name2,
                        affixes,
                    })
                }
                (7, item_layout::CompleteRestQualityData::QualityRow(q)) => {
                    Some(DecodedQualityData::Unique { row: q.row })
                }
                (8, item_layout::CompleteRestQualityData::Rare(r)) => {
                    let mut affixes = [None; 6];
                    for (slot, src) in affixes.iter_mut().zip(r.affixes.iter()) {
                        *slot = src.affix;
                    }
                    Some(DecodedQualityData::Crafted {
                        name1: r.name1,
                        name2: r.name2,
                        affixes,
                    })
                }
                (9, item_layout::CompleteRestQualityData::Tempered(t)) => {
                    Some(DecodedQualityData::Tempered {
                        name1: t.name1,
                        name2: t.name2,
                    })
                }
                _ => None,
            };
            out.runeword = rest.runeword;
            out.ear = rest.ear.map(|e| DecodedEar {
                class: e.class,
                level: e.level,
                name: bytes7_to_string(&e.name),
            });
            out.personal_name = rest.personal_name.as_deref().map(bytes7_to_string);
            out.defense = rest
                .armor_class
                .map(|ac| unbias_stat(ac, STAT_ARMORCLASS, tables))
                .transpose()?;
            if let Some(dur) = rest.durability {
                out.max_durability = Some(unbias_stat(dur.max, STAT_MAX_DURABILITY, tables)?);
                out.durability = dur
                    .current
                    .map(|c| unbias_stat(c, STAT_DURABILITY, tables))
                    .transpose()?;
            }
            out.gold = rest.gold.map(|g| g.amount as u32);
            out.quantity = rest.quantity;
            out.sockets = rest.sockets.map(|s| s as u32);

            if let Some(stats) = rest.stats {
                match stats {
                    item_layout::CompleteRestStats::PlainStatLists(p) => {
                        out.stats = unpack_stat_list(&p.base, tables)?;
                        if let Some(rw) = p.runeword {
                            out.runeword_stats = unpack_stat_list(&rw, tables)?;
                        }
                    }
                    item_layout::CompleteRestStats::SetStatLists(s) => {
                        out.set_mask = Some(s.mask);
                        out.stats = unpack_stat_list(&s.base, tables)?;
                        for list in [s.set1, s.set2, s.set3, s.set4, s.set5].into_iter().flatten() {
                            out.set_stats.push(unpack_stat_list(&list, tables)?);
                        }
                        if let Some(rw) = s.runeword {
                            out.runeword_stats = unpack_stat_list(&rw, tables)?;
                        }
                    }
                    item_layout::CompleteRestStats::NoCase => {}
                }
            }
        }
    }

    Ok(out)
}

/// Re-encode a [`DecodedItem`] back into exact `0x9C`/`0x9D` client-form wire bitstream bytes.
pub fn encode_item_bits(item: &DecodedItem, tables: &dyn SaveTables) -> Result<Vec<u8>, String> {
    let (ground, stored) = match item.position {
        DecodedItemPosition::Ground { x, y } => (Some(item_layout::GroundPos { x, y }), None),
        DecodedItemPosition::Stored {
            body_loc,
            x,
            y,
            page,
        } => (
            None,
            Some(item_layout::StoredPos {
                body_loc,
                x,
                y,
                page,
            }),
        ),
    };

    let mut layout = item_layout::Item {
        flags: item.flags,
        format: item.format,
        mode: item.mode,
        ground,
        stored,
        ..item_layout::Item::default()
    };

    if item.flags & ITEM_FLAG_COMPACT != 0 {
        let mut body = item_layout::CompactBody::default();
        if item.flags & ITEM_FLAG_EAR != 0 {
            let ear = item
                .ear
                .as_ref()
                .ok_or_else(|| "compact ear item missing ear payload".to_owned())?;
            body.ear = Some(item_layout::Ear {
                class: ear.class,
                level: ear.level,
                name: string_to_bytes7(&ear.name),
            });
        } else {
            let code_str = item
                .code
                .as_deref()
                .ok_or_else(|| "compact item missing base code".to_owned())?;
            let code = string_to_code(code_str)?;
            body.coded = Some(item_layout::CompactCoded {
                code,
                gold: item.gold.map(|amount| item_layout::GoldAmount {
                    big: amount >= 4096,
                    amount: u64::from(amount),
                }),
                quest_difficulty: item
                    .quest_difficulty
                    .map(|q| bias_stat(q, STAT_QUEST_DIFFICULTY, tables))
                    .transpose()?,
            });
        }
        layout.compact = Some(body);
        return layout
            .encode(tables)
            .map_err(|e| format!("failed to encode compact item bitstream: {e}"));
    }

    let code_str = item
        .code
        .as_deref()
        .ok_or_else(|| "complete item missing base code".to_owned())?;
    let code = string_to_code(code_str)?;
    let base = tables
        .base(code.to_le_bytes())
        .ok_or_else(|| format!("unknown item base code '{code_str}'"))?;

    let rest = if item.flags & ITEM_FLAG_GAMBLE != 0 {
        None
    } else {
        let quality = item.quality.unwrap_or(2);
        let identified = item.flags & ITEM_FLAG_IDENTIFIED != 0;
        let quality_data = build_quality_data(quality, identified, item.quality_data.as_ref())?;
        let armor_class = if base.armor {
            Some(bias_stat(item.defense.unwrap_or(0), STAT_ARMORCLASS, tables)?)
        } else {
            None
        };
        let durability = if base.armor || base.weapon {
            let max_dur = item.max_durability.unwrap_or(0);
            let max_stored = bias_stat(max_dur, STAT_MAX_DURABILITY, tables)?;
            let current = if max_dur != 0 {
                Some(bias_stat(
                    item.durability.unwrap_or(max_dur),
                    STAT_DURABILITY,
                    tables,
                )?)
            } else {
                None
            };
            Some(item_layout::Durability {
                max: max_stored,
                current,
            })
        } else {
            None
        };
        let gold = if !base.armor && !base.weapon && base.gold {
            let amount = item.gold.unwrap_or(0);
            Some(item_layout::GoldAmount {
                big: amount >= 4096,
                amount: u64::from(amount),
            })
        } else {
            None
        };
        let quantity = if base.stackable {
            Some(item.quantity.unwrap_or(1))
        } else {
            None
        };
        let sockets = if item.flags & ITEM_FLAG_SOCKETED != 0 {
            Some(u64::from(item.sockets.unwrap_or(0)))
        } else {
            None
        };
        let runeword = if item.flags & ITEM_FLAG_RUNEWORD != 0 {
            Some(item.runeword.unwrap_or(0))
        } else {
            None
        };
        let ear = if item.flags & ITEM_FLAG_EAR != 0 {
            let e = item
                .ear
                .as_ref()
                .ok_or_else(|| "complete ear item missing ear payload".to_owned())?;
            Some(item_layout::Ear {
                class: e.class,
                level: e.level,
                name: string_to_bytes7(&e.name),
            })
        } else {
            None
        };
        let personal_name =
            if item.flags & ITEM_FLAG_EAR == 0 && item.flags & ITEM_FLAG_PERSONALIZED != 0 {
                Some(string_to_bytes7(item.personal_name.as_deref().unwrap_or("")))
            } else {
                None
            };

        let stats = if identified {
            let base_list = pack_stat_list(&item.stats, tables)?;
            let rw_list = if item.flags & ITEM_FLAG_RUNEWORD != 0 {
                Some(pack_stat_list(&item.runeword_stats, tables)?)
            } else {
                None
            };
            if quality == 5 {
                let mask = item.set_mask.unwrap_or(0);
                let mut set_iter = item.set_stats.iter();
                let mut next_set = |bit: u8| -> Result<Option<item_layout::StatList>, String> {
                    if mask & bit != 0 {
                        let slice = set_iter.next().map(Vec::as_slice).unwrap_or(&[]);
                        Ok(Some(pack_stat_list(slice, tables)?))
                    } else {
                        Ok(None)
                    }
                };
                Some(item_layout::CompleteRestStats::SetStatLists(
                    item_layout::SetStatLists {
                        mask,
                        base: base_list,
                        set1: next_set(1)?,
                        set2: next_set(2)?,
                        set3: next_set(4)?,
                        set4: next_set(8)?,
                        set5: next_set(16)?,
                        runeword: rw_list,
                    },
                ))
            } else {
                Some(item_layout::CompleteRestStats::PlainStatLists(
                    item_layout::PlainStatLists {
                        base: base_list,
                        runeword: rw_list,
                    },
                ))
            }
        } else {
            None
        };

        Some(item_layout::CompleteRest {
            n_socketed: item.n_socketed.unwrap_or(0),
            seed: None,
            ilvl: item.ilvl.unwrap_or(1),
            quality,
            has_gfx: item.gfx.is_some(),
            gfx: item.gfx,
            has_auto_affix: item.auto_affix.is_some(),
            auto_affix: item.auto_affix,
            quality_data,
            runeword,
            ear,
            personal_name,
            realm: None,
            armor_class,
            durability,
            gold,
            quantity,
            sockets,
            stats,
        })
    };

    layout.complete = Some(item_layout::CompleteBody { code, rest });
    layout
        .encode(tables)
        .map_err(|e| format!("failed to encode complete item bitstream: {e}"))
}

fn build_quality_data(
    quality: u8,
    identified: bool,
    data: Option<&DecodedQualityData>,
) -> Result<item_layout::CompleteRestQualityData, String> {
    Ok(match quality {
        1 => {
            let index = match data {
                Some(DecodedQualityData::Low { index }) => *index,
                _ => 0,
            };
            item_layout::CompleteRestQualityData::FileIndex(item_layout::FileIndex { index })
        }
        2 => {
            let n = match data {
                Some(DecodedQualityData::Normal(n)) => n.clone(),
                _ => DecodedNormalData::default(),
            };
            item_layout::CompleteRestQualityData::NormalData(item_layout::NormalData {
                charm: if identified {
                    n.charm
                        .map(|(prefix, affix)| item_layout::CharmAffix { prefix, affix })
                } else {
                    None
                },
                body_part: n.body_part,
                scroll: n.scroll,
            })
        }
        3 => {
            let index = match data {
                Some(DecodedQualityData::Superior { index }) => *index,
                _ => 0,
            };
            item_layout::CompleteRestQualityData::FileIndex(item_layout::FileIndex { index })
        }
        4 => {
            let (prefix, suffix) = match data {
                Some(DecodedQualityData::Magic { prefix, suffix }) if identified => {
                    (Some(prefix.unwrap_or(0)), Some(suffix.unwrap_or(0)))
                }
                _ if identified => (Some(0), Some(0)),
                _ => (None, None),
            };
            item_layout::CompleteRestQualityData::Magic(item_layout::Magic { prefix, suffix })
        }
        5 => {
            let row = match data {
                Some(DecodedQualityData::Set { row }) if identified => Some(row.unwrap_or(0)),
                _ if identified => Some(0),
                _ => None,
            };
            item_layout::CompleteRestQualityData::QualityRow(item_layout::QualityRow { row })
        }
        6 | 8 => {
            let (name1, name2, affixes) = match data {
                Some(DecodedQualityData::Rare {
                    name1,
                    name2,
                    affixes,
                })
                | Some(DecodedQualityData::Crafted {
                    name1,
                    name2,
                    affixes,
                }) => (*name1, *name2, *affixes),
                _ => (None, None, [None; 6]),
            };
            item_layout::CompleteRestQualityData::Rare(item_layout::Rare {
                name1: identified.then(|| name1.unwrap_or(0)),
                name2: identified.then(|| name2.unwrap_or(0)),
                affixes: affixes
                    .into_iter()
                    .map(|a| item_layout::RareSlot {
                        present: a.is_some(),
                        affix: a,
                    })
                    .collect(),
            })
        }
        7 => {
            let row = match data {
                Some(DecodedQualityData::Unique { row }) if identified => Some(row.unwrap_or(0)),
                _ if identified => Some(0),
                _ => None,
            };
            item_layout::CompleteRestQualityData::QualityRow(item_layout::QualityRow { row })
        }
        9 => {
            let (name1, name2) = match data {
                Some(DecodedQualityData::Tempered { name1, name2 }) if identified => {
                    (Some(name1.unwrap_or(0)), Some(name2.unwrap_or(0)))
                }
                _ if identified => (Some(0), Some(0)),
                _ => (None, None),
            };
            item_layout::CompleteRestQualityData::Tempered(item_layout::Tempered { name1, name2 })
        }
        other => return Err(format!("unsupported item quality {other}")),
    })
}

// ---------------------------------------------------------------------------
// 0xAC AssignNpc and 0xA8/0xAA StateStat conversions
// ---------------------------------------------------------------------------

impl From<AssignBits> for DecodedAssignBits {
    fn from(bits: AssignBits) -> Self {
        Self {
            mode: bits.mode,
            components: bits.components,
            unique: bits.unique.map(|u| DecodedUniqueInfo {
                champion: u.champion,
                unique: u.unique,
                superunique: u.superunique,
                minion: u.minion,
                ghostly: u.ghostly,
                superunique_id: u.superunique_id.map(|id| id.0),
                umods: u.umods,
                name_seed: u.name_seed,
                hireling_owner: u.hireling_owner.map(|id| id.0),
            }),
            stored_owner: bits.stored_owner,
            stats: bits
                .stats
                .into_iter()
                .map(|s| DecodedSentStat {
                    stat: s.stat,
                    param: s.param,
                    value: s.value,
                })
                .collect(),
            padding_bits: bits.padding_bits,
        }
    }
}

impl From<DecodedAssignBits> for AssignBits {
    fn from(d: DecodedAssignBits) -> Self {
        Self {
            mode: d.mode,
            components: d.components,
            unique: d.unique.map(|u| UniqueInfo {
                champion: u.champion,
                unique: u.unique,
                superunique: u.superunique,
                minion: u.minion,
                ghostly: u.ghostly,
                superunique_id: u.superunique_id.map(SuperUniqueId),
                umods: u.umods,
                name_seed: u.name_seed,
                hireling_owner: u.hireling_owner.map(ServerUnitId),
            }),
            stored_owner: d.stored_owner,
            stats: d
                .stats
                .into_iter()
                .map(|s| SentStat {
                    stat: s.stat,
                    param: s.param,
                    value: s.value,
                })
                .collect(),
            padding_bits: d.padding_bits,
            stop: AssignStop::Complete,
        }
    }
}

impl From<StateStat> for DecodedStateStat {
    fn from(s: StateStat) -> Self {
        Self {
            stat: s.stat,
            param: s.param,
            value: s.value,
        }
    }
}

impl From<DecodedStateStat> for StateStat {
    fn from(s: DecodedStateStat) -> Self {
        Self {
            stat: s.stat,
            param: s.param,
            value: s.value,
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;
    use crate::d2gs::Position;
    use crate::d2gs_messages::s2c;
    use crate::movement::MoveCommand;
    use crate::skill_casts::CastPacket;
    use d2_tables::BaseColumns;

    struct TestTables;

    impl SaveTables for TestTables {
        fn stat(&self, id: u16) -> Option<StatColumns> {
            Some(match id {
                0 | 1 | 2 | 3 => StatColumns {
                    save_bits: 8,
                    save_add: 32,
                    ..StatColumns::default()
                },
                17 | 18 => StatColumns {
                    save_bits: 9,
                    ..StatColumns::default()
                },
                31 => StatColumns {
                    save_bits: 11,
                    save_add: 10,
                    ..StatColumns::default()
                },
                72 | 73 => StatColumns {
                    save_bits: 8,
                    ..StatColumns::default()
                },
                194 => StatColumns {
                    save_bits: 4,
                    ..StatColumns::default()
                },
                _ => return None,
            })
        }

        fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
            match &code {
                b"cap " => Some(BaseColumns {
                    armor: true,
                    ..BaseColumns::default()
                }),
                b"gld " => Some(BaseColumns {
                    gold: true,
                    ..BaseColumns::default()
                }),
                _ => None,
            }
        }
    }

    impl AssignTables for TestTables {
        fn comp_info(&self, _class: MonsterClassId, _component: usize) -> Option<u32> {
            Some(4)
        }

        fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
            match stat {
                67 => Some((0, 7)),
                _ => None,
            }
        }
    }

    impl ModPacketTables for TestTables {
        fn item_tables(&self) -> Option<&dyn SaveTables> {
            Some(self)
        }

        fn assign_tables(&self) -> Option<&dyn AssignTables> {
            Some(self)
        }

        fn state_stat_width(&self, stat: u16) -> Option<SendWidth> {
            match stat {
                39 => Some(SendWidth {
                    bits: 8,
                    param_bits: 0,
                    signed: true,
                }),
                67 => Some(SendWidth {
                    bits: 7,
                    param_bits: 0,
                    signed: true,
                }),
                _ => None,
            }
        }
    }

    #[test]
    fn c2s_and_s2c_structured_json_round_trips_through_wire_codec() {
        let c2s = ClientMessage::Move(MoveCommand::Walk(Position { x: 1234, y: 5678 }));
        let raw = c2s.encode();
        let (op, mut json) = decode_c2s_frame_to_json(&raw).unwrap();
        assert_eq!(op, 0x01);
        json["Move"]["Walk"]["x"] = serde_json::json!(2222);
        let (op2, mutated_raw) = encode_c2s_bytes_from_json(&json).unwrap();
        assert_eq!(op2, 0x01);
        let decoded = ClientMessage::decode(&mutated_raw).unwrap();
        assert_eq!(
            decoded,
            ClientMessage::Move(MoveCommand::Walk(Position { x: 2222, y: 5678 }))
        );

        let s2c = ServerMessage::Cast(CastPacket::UnitHit {
            unit_type: 1,
            unit_id: 99,
            message: 0x06,
            hit_class: 1,
            life: 64,
        });
        let s2c_raw = s2c.encode();
        let (sop, mut sjson) = decode_s2c_frame_to_json(&s2c_raw).unwrap();
        assert_eq!(sop, 0x0C);
        sjson["Cast"]["UnitHit"]["life"] = serde_json::json!(32);
        let (sop2, mutated_s2c) = encode_s2c_bytes_from_json(&sjson).unwrap();
        assert_eq!(sop2, 0x0C);
        let sdecoded = ServerMessage::decode(&mutated_s2c).unwrap();
        assert_eq!(
            sdecoded,
            ServerMessage::Cast(CastPacket::UnitHit {
                unit_type: 1,
                unit_id: 99,
                message: 0x06,
                hit_class: 1,
                life: 32,
            })
        );
    }

    #[test]
    fn host_bitstream_decode_mutate_and_reencode_for_items_npc_and_states() {
        let tables = TestTables;

        // 1. 0x9C ItemWorld: identified socketed Magic Cap with defense, durability, sockets & grouped ED stats.
        let orig_item = DecodedItem {
            id: 4242,
            action: 0x00,
            code: Some("cap".into()),
            flags: ITEM_FLAG_IDENTIFIED | ITEM_FLAG_SOCKETED,
            format: 101,
            mode: 3,
            position: DecodedItemPosition::Ground { x: 5100, y: 5200 },
            n_socketed: Some(0),
            ilvl: Some(85),
            quality: Some(4),
            gfx: None,
            auto_affix: None,
            quality_data: Some(DecodedQualityData::Magic {
                prefix: Some(123),
                suffix: Some(456),
            }),
            runeword: None,
            ear: None,
            personal_name: None,
            defense: Some(12),
            durability: Some(9),
            max_durability: Some(12),
            quantity: None,
            gold: None,
            quest_difficulty: None,
            sockets: Some(2),
            set_mask: None,
            stats: vec![
                DecodedItemStat {
                    id: 0,
                    param: 0,
                    value: 15,
                },
                DecodedItemStat {
                    id: 17,
                    param: 0,
                    value: 50,
                },
                DecodedItemStat {
                    id: 18,
                    param: 0,
                    value: 50,
                },
            ],
            set_stats: Vec::new(),
            runeword_stats: Vec::new(),
        };
        let item_bits = encode_item_bits(&orig_item, &tables).unwrap();
        let raw_9c = ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 0x00,
            component: 1,
            item_id: 4242,
            bits: item_bits,
        })
        .encode();
        let (op, mut json_9c) =
            decode_s2c_frame_to_json_with_tables(&raw_9c, Some(&tables)).unwrap();
        assert_eq!(op, 0x9C);
        assert_eq!(json_9c["ItemWorld"]["decoded"]["code"], "cap");
        assert_eq!(json_9c["ItemWorld"]["decoded"]["defense"], 12);
        assert_eq!(json_9c["ItemWorld"]["decoded"]["sockets"], 2);
        assert_eq!(json_9c["ItemWorld"]["decoded"]["stats"][0]["value"], 15);
        // Mutate defense, ilvl, and Strength stat via JSON, then re-encode to wire bytes.
        json_9c["ItemWorld"]["decoded"]["defense"] = serde_json::json!(99);
        json_9c["ItemWorld"]["decoded"]["ilvl"] = serde_json::json!(99);
        json_9c["ItemWorld"]["decoded"]["stats"][0]["value"] = serde_json::json!(40);
        let (op2, mutated_9c) =
            encode_s2c_bytes_from_json_with_tables(&json_9c, Some(&tables)).unwrap();
        assert_eq!(op2, 0x9C);
        let (_, roundtrip_9c) =
            decode_s2c_frame_to_json_with_tables(&mutated_9c, Some(&tables)).unwrap();
        assert_eq!(roundtrip_9c["ItemWorld"]["decoded"]["defense"], 99);
        assert_eq!(roundtrip_9c["ItemWorld"]["decoded"]["ilvl"], 99);
        assert_eq!(roundtrip_9c["ItemWorld"]["decoded"]["stats"][0]["value"], 40);
        assert_eq!(roundtrip_9c["ItemWorld"]["decoded"]["stats"][1]["value"], 50);
        assert_eq!(roundtrip_9c["ItemWorld"]["decoded"]["stats"][2]["value"], 50);

        // 2. 0xAC AssignNpc: unique monster with umods + velocity stat -> mutate umods & re-encode.
        let assign_bits = AssignBits {
            mode: 1,
            components: Some([1; 16]),
            unique: Some(UniqueInfo {
                champion: false,
                unique: true,
                superunique: false,
                minion: false,
                ghostly: false,
                superunique_id: None,
                umods: vec![5, 17],
                name_seed: 0x1234,
                hireling_owner: None,
            }),
            stored_owner: None,
            stats: vec![SentStat {
                stat: 67,
                param: 0,
                value: 25,
            }],
            padding_bits: 0,
            stop: AssignStop::Complete,
        };
        let raw_ac = ServerMessage::AssignNpc(s2c::AssignNpc {
            unit_id: 700,
            class_id: 1,
            x: 5000,
            y: 5000,
            life: 128,
            bits: crate::monsters::encode_assign_bits(MonsterClassId(1), &assign_bits, Some(&tables))
                .unwrap(),
        })
        .encode();
        let (op_ac, mut json_ac) =
            decode_s2c_frame_to_json_with_tables(&raw_ac, Some(&tables)).unwrap();
        assert_eq!(op_ac, 0xAC);
        assert_eq!(json_ac["AssignNpc"]["decoded"]["unique"]["umods"], serde_json::json!([5, 17]));
        json_ac["AssignNpc"]["decoded"]["unique"]["umods"] = serde_json::json!([5, 17, 28]);
        let (_, mutated_ac) =
            encode_s2c_bytes_from_json_with_tables(&json_ac, Some(&tables)).unwrap();
        let (_, rt_ac) =
            decode_s2c_frame_to_json_with_tables(&mutated_ac, Some(&tables)).unwrap();
        assert_eq!(
            rt_ac["AssignNpc"]["decoded"]["unique"]["umods"],
            serde_json::json!([5, 17, 28])
        );

        // 3. 0xA8 SetState: fire resist stat -> mutate signed value & re-encode.
        let raw_a8 = StateMessage::Set {
            unit_type: 0,
            unit_id: 1,
            state: 10,
            stats: vec![StateStat {
                stat: 39,
                param: 0,
                value: -25,
            }],
        }
        .to_server_message(|id| tables.state_stat_width(id))
        .unwrap()
        .encode();
        let (op_a8, mut json_a8) =
            decode_s2c_frame_to_json_with_tables(&raw_a8, Some(&tables)).unwrap();
        assert_eq!(op_a8, 0xA8);
        assert_eq!(json_a8["SetState"]["decoded_stats"][0]["value"], -25);
        json_a8["SetState"]["decoded_stats"][0]["value"] = serde_json::json!(75);
        let (_, mutated_a8) =
            encode_s2c_bytes_from_json_with_tables(&json_a8, Some(&tables)).unwrap();
        let (_, rt_a8) =
            decode_s2c_frame_to_json_with_tables(&mutated_a8, Some(&tables)).unwrap();
        assert_eq!(rt_a8["SetState"]["decoded_stats"][0]["value"], 75);
    }
}
