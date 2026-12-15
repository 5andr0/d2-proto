//! Structured serde JSON bridge for on-demand mod packet inspection, mutation, and injection.
//!
//! Converts between typed [`ClientMessage`] / [`ServerMessage`] values and `serde_json::Value`
//! so Tier 2 Wasm and Tier 3 Rust mods never handle raw bit-aligned wire bytes directly.
//! Re-encoding always routes back through the official `d2-gs` codec.

use serde_json::Value;

use crate::d2gs_messages::{ClientMessage, ServerMessage};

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

/// Serialize a decoded S2C [`ServerMessage`] into structured JSON.
pub fn encode_s2c_json(message: &ServerMessage) -> Result<Value, String> {
    serde_json::to_value(message).map_err(|e| format!("failed to serialize S2C packet: {e}"))
}

/// Deserialize structured JSON into a typed [`ServerMessage`].
pub fn decode_s2c_json(value: &Value) -> Result<ServerMessage, String> {
    serde_json::from_value(value.clone())
        .map_err(|e| format!("failed to deserialize S2C packet: {e}"))
}

/// Serialize structured S2C JSON directly into official bit-aligned D2GS wire bytes.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_bytes_from_json(value: &Value) -> Result<(u8, Vec<u8>), String> {
    let msg = decode_s2c_json(value)?;
    Ok((msg.opcode(), msg.frame()))
}

/// Decode a raw S2C wire frame into `(opcode, structured JSON)`.
#[cfg(feature = "client")]
pub fn decode_s2c_frame_to_json(frame: &[u8]) -> Result<(u8, Value), String> {
    let msg = ServerMessage::decode(frame).map_err(|e| e.to_string())?;
    let op = msg.opcode();
    let json = encode_s2c_json(&msg)?;
    Ok((op, json))
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;
    use crate::d2gs::Position;
    use crate::movement::MoveCommand;
    use crate::skill_casts::CastPacket;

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
}
