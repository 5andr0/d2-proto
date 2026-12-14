//! Server senders of the 1.14d game protocol: the value range and length rules of each message
//! (0x18 / 0x95 / 0x96 are bit-packed), encoded through the generated catalogue (`d2gs_messages`).
//! A sender given input outside those rules returns [`Halt`].

use crate::d2gs_messages::{s2c, ServerMessage, ServerOwnerLayout};

/// A sender input outside the message's rules; the text names the condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Halt(pub &'static str);

/// Stat id of gold.
pub const STAT_GOLD: u8 = 14;

/// The one-byte state commands: one id byte (0x04 load complete, 0x05 unload complete, ...).
pub fn state_command(opcode: u8) -> Vec<u8> {
    vec![opcode]
}

/// S2C 0x1D / 0x1E / 0x1F (set stat): the smallest of byte, word and dword value; halts at stat >= 0xFF.
pub fn set_attribute(stat: u16, value: u32) -> Result<Vec<u8>, Halt> {
    if stat >= 0xFF {
        return Err(Halt("0x1D/0x1E/0x1F stat >= 0xFF"));
    }
    Ok(stat_value(stat as u8, value))
}

fn stat_value(stat: u8, value: u32) -> Vec<u8> {
    let message = if value < 0xFF {
        ServerMessage::StatByte(s2c::StatByte { stat, value: value as u8 })
    } else if value < 0xFFFF {
        ServerMessage::StatWord(s2c::StatWord { stat, value: value as u16 })
    } else {
        ServerMessage::StatDword(s2c::StatDword { stat, value: value as i32 })
    };
    message.encode()
}

/// S2C 0x20 (player stat change): 10 bytes; the id byte is the caller's (0x20); halts at stat >= 0xFF.
pub fn stat_change_player(opcode: u8, guid: u32, stat: u16, value: u32) -> Result<Vec<u8>, Halt> {
    if stat >= 0xFF {
        return Err(Halt("0x20 stat >= 0xFF"));
    }
    let message = s2c::UnitStat { unit_id: guid, stat: stat as u8, value: value as i32 };
    Ok(with_id(opcode, ServerMessage::UnitStat(message).encode()))
}

/// S2C 0x19 (gold byte delta): a delta of 1..=0xFE as 0x19, else the absolute
/// gold value as 0x1D / 0x1E / 0x1F.
pub fn gold(new_value: u32, current_value: u32) -> Vec<u8> {
    let delta = new_value.wrapping_sub(current_value) as i32;
    if (1..=0xFE).contains(&delta) {
        return ServerMessage::GoldSmall(s2c::GoldSmall { amount: delta as u8 }).encode();
    }
    stat_value(STAT_GOLD, new_value)
}

/// S2C 0x1A / 0x1B / 0x1C (experience): the delta as byte or word, else 0x1C with the absolute value.
pub fn experience(current: u32, previous: u32) -> Vec<u8> {
    let delta = current.wrapping_sub(previous);
    let message = if delta <= 0xFFFE {
        if (delta as i32) < 0xFF {
            ServerMessage::AddExpByte(s2c::AddExpByte { amount: delta as u8 })
        } else {
            ServerMessage::AddExpWord(s2c::AddExpWord { amount: delta as u16 })
        }
    } else {
        ServerMessage::AddExpDword(s2c::AddExpDword { amount: current })
    };
    message.encode()
}

/// S2C 0x18, the large vitals update (15 bytes).
#[allow(clippy::too_many_arguments)]
pub fn vitals_big(life: u16, mana: u16, stamina: u16, life_pct: u8, mana_pct: u8, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
    let message = s2c::VitalsPrediction {
        life,
        mana,
        stamina,
        potion_life: life_pct,
        potion_mana: mana_pct,
        x,
        y,
        offset_x: dx,
        offset_y: dy,
        padding: 0,
    };
    ServerMessage::VitalsPrediction(message).encode()
}

/// S2C 0x95, the medium vitals update (13 bytes).
pub fn vitals_medium(life: u16, mana: u16, stamina: u16, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
    let message = s2c::Vitals { life, mana, stamina, x, y, offset_x: dx, offset_y: dy, padding: 0 };
    ServerMessage::Vitals(message).encode()
}

/// S2C 0x96, the small vitals update (9 bytes).
pub fn vitals_small(stamina: u16, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
    let message = s2c::WalkVerify { stamina, x, y, offset_x: dx, offset_y: dy, padding: false };
    ServerMessage::WalkVerify(message).encode()
}

/// Inputs of S2C 0x5B (player join).
#[derive(Clone, Debug, Default)]
pub struct PlayerJoin<'a> {
    pub guid: u32,
    pub class: u8,
    pub name: &'a [u8],
    /// Current level stat value, truncated to 16 bits.
    pub level: u16,
    pub party_id: u16,
    /// From the client that owns the described unit.
    pub guild_flags: u16,
    pub guild_tag: &'a [u8],
    pub guild_name: &'a [u8],
}

/// The bytes before the first NUL (all of them without one).
pub fn c_str(bytes: &[u8]) -> &[u8] {
    bytes.iter().position(|&b| b == 0).map_or(bytes, |end| &bytes[..end])
}

/// S2C 0x5B (player join): length `0x22 + tag + 1 + name + 1`; the name is cut to 15 bytes.
pub fn player_join(join: &PlayerJoin<'_>) -> Vec<u8> {
    let source = c_str(join.name);
    let mut name = source[..source.len().min(15)].to_vec();
    name.resize(16, 0);
    let mut guild = c_str(join.guild_tag).to_vec();
    guild.push(0);
    guild.extend_from_slice(c_str(join.guild_name));
    guild.push(0);
    let message = s2c::PlayerJoined {
        unit_id: join.guid,
        class_id: join.class,
        name,
        level: join.level,
        party_id: join.party_id,
        zero_1c: 0,
        party_flags: 0,
        guild_flags: join.guild_flags,
        guild_tag: guild,
    };
    ServerMessage::PlayerJoined(message).encode()
}

/// S2C 0x5C (player left).
pub fn remove_client(guid: u32) -> Vec<u8> {
    ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: guid }).encode()
}

/// The event fields of S2C 0x5A.
#[derive(Clone, Debug, Default)]
pub struct EventMessage {
    pub message_type: u8,
    pub color: u8,
    pub arg: u32,
    pub arg_types: u8,
    pub name1: [u8; 16],
    pub name2: [u8; 16],
}

impl EventMessage {
    /// The join event the server broadcasts (type 2, color 4): the character name and the account
    /// copied as C strings (16 bytes, then the top byte of the last dword cleared).
    pub fn player_joined(character: &[u8], account: &[u8]) -> Self {
        let mut event = Self { message_type: 2, color: 4, ..Self::default() };
        let account = c_str(account);
        if !account.is_empty() {
            let len = account.len().min(15);
            event.name2[..len].copy_from_slice(&account[..len]);
            event.name2[15] = 0;
        }
        let character = c_str(character);
        let len = character.len().min(15);
        event.name1[..len].copy_from_slice(&character[..len]);
        event
    }

    /// The server skips the event broadcast when `name1` has no NUL in 16 bytes.
    pub fn name1_fits(&self) -> bool {
        self.name1.contains(&0)
    }
}

/// S2C 0x5A (game event): 40 bytes; halts when `strlen(name1) >= 16`.
pub fn system_message(event: &EventMessage) -> Result<Vec<u8>, Halt> {
    if !event.name1_fits() {
        return Err(Halt("0x5A name1 >= 16"));
    }
    let mut payload = vec![event.color];
    payload.extend_from_slice(&event.arg.to_le_bytes());
    payload.push(event.arg_types);
    payload.extend_from_slice(&event.name1);
    payload.extend_from_slice(&event.name2);
    Ok(ServerMessage::GameEvent(s2c::GameEvent { event_type: event.message_type, payload }).encode())
}

/// S2C 0x65 (player kill count).
pub fn score_update(guid: u32, score: u16) -> Vec<u8> {
    ServerMessage::PlayerKillCount(s2c::PlayerKillCount { unit_id: guid, kill_count: score }).encode()
}

/// S2C 0x75 (party roster update): the other player's GUID, party id, level, relationship flags and party
/// state as the recipient's list holds them, 13 bytes.
pub fn roster_update(guid: u32, party_id: u16, level: u16, flags: u16, is_partied: u16) -> Vec<u8> {
    let message = s2c::PartyInfo { unit_id: guid, party_id, level, flags, party_flags: is_partied };
    ServerMessage::PartyInfo(message).encode()
}

/// S2C 0x8D (assign party).
pub fn player_party(guid: u32, party_id: u16) -> Vec<u8> {
    ServerMessage::AssignParty(s2c::AssignParty { player_id: guid, party_id }).encode()
}

/// S2C 0xAB (unit life update).
pub fn health_update(unit_type: u8, guid: u32, hp_pct128: u8) -> Vec<u8> {
    ServerMessage::UnitHeal(s2c::UnitHeal { unit_type, unit_id: guid, life: hp_pct128 }).encode()
}

/// S2C 0x8E (corpse assign): `8e assign owner:u32 corpse:u32`, 10 bytes.
pub fn corpse_assign(assign: bool, owner: u32, corpse: u32) -> Vec<u8> {
    let message = s2c::CorpseAssign { assign: u8::from(assign), player_id: owner, corpse_id: corpse };
    ServerOwnerLayout::CorpseAssign(message).encode()
}

/// S2C 0x8B (player relation): `8b guid:u32 in_party:u8`, 6 bytes.
pub fn player_relationship(guid: u32, in_party: u8) -> Vec<u8> {
    ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id: guid, party: in_party }).encode()
}

/// S2C 0x8C (relation flags): `8c unit:u32 other:u32 flags:u16`, 11 bytes.
pub fn player_flags(unit: u32, other: u32, flags: u16) -> Vec<u8> {
    ServerMessage::RelationUpdate(s2c::RelationUpdate { player_id: unit, other_id: other, flags }).encode()
}

/// The byte-dword command: `id arg1:u8 arg2:u32`, 6 bytes (0x76 hover clear, 0x8A NPC interaction); the
/// id byte is the caller's.
pub fn byte_int(id: u8, arg1: u8, arg2: u32) -> Vec<u8> {
    let message = s2c::PlayerInProximity { unit_type: arg1, unit_id: arg2 };
    with_id(id, ServerMessage::PlayerInProximity(message).encode())
}

/// S2C 0x8A (NPC wants to interact): `8a unit_type guid:u32`, 6 bytes.
pub fn npc_wants_interact(unit_type: u8, guid: u32) -> Vec<u8> {
    ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type, unit_id: guid }).encode()
}

/// The S2C 0x26 (chat) fields the server's writer copies.
pub struct ChatStart<'a> {
    pub message_type: u8,
    pub language: u8,
    pub sub_type: u8,
    pub guid: u32,
    /// Message color and name color: meaning unknown for hover text; callers write 0.
    pub message_color: u8,
    pub color: u8,
    pub name: &'a [u8],
    pub message: &'a [u8],
}

/// S2C 0x26 (chat): the fixed 10 bytes, the name (at most 15 bytes) and the message (at most
/// 255 bytes), each NUL-terminated; halts for a message of 0x100 or more.
pub fn chat_start(chat: &ChatStart<'_>) -> Result<Vec<u8>, Halt> {
    if chat.message.len() >= 0x100 {
        return Err(Halt("0x26 message >= 0x100"));
    }
    let message = s2c::Chat {
        chat_type: chat.message_type,
        language: chat.language,
        unit_type: chat.sub_type,
        unit_id: chat.guid,
        message_color: chat.message_color,
        name_color: chat.color,
        name: chat.name[..chat.name.len().min(15)].to_vec(),
        message: chat.message.to_vec(),
    };
    Ok(ServerMessage::Chat(message).encode())
}

/// A sender whose id byte is a parameter: the catalogue frame with that id.
fn with_id(id: u8, mut frame: Vec<u8>) -> Vec<u8> {
    frame[0] = id;
    frame
}

#[cfg(all(test, feature = "client", feature = "server"))]
#[path = "d2gs_send/tests.rs"]
mod tests;
