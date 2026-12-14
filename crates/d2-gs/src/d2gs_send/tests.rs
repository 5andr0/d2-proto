//! Byte-exact check: each sender against a hand-written byte writer, over edge values and a seeded
//! random sweep.

use super::*;
use d2_bits::fog::BitBuffer;

mod reference {
    #![allow(clippy::all)]
    use super::super::{ChatStart, EventMessage, PlayerJoin, STAT_GOLD};
    use d2_bits::fog::BitBuffer;
    /// The state command: one opcode byte (0x04 start act, ...).
    pub fn state_command(opcode: u8) -> Vec<u8> {
        vec![opcode]
    }

    /// 0x1D / 0x1E / 0x1F: 16-bit stat id, halt at >= 0xFF.
    pub fn set_attribute(stat: u16, value: u32) -> Result<Vec<u8>, &'static str> {
        if stat >= 0xFF {
            return Err("0x1D/0x1E/0x1F stat >= 0xFF");
        }
        let stat = stat as u8;
        Ok(if value < 0xFF {
            vec![0x1D, stat, value as u8]
        } else if value < 0xFFFF {
            let [a, b] = (value as u16).to_le_bytes();
            vec![0x1E, stat, a, b]
        } else {
            let mut out = vec![0x1F, stat];
            out.extend_from_slice(&value.to_le_bytes());
            out
        })
    }

    /// 0x20: 10 bytes, halt at stat >= 0xFF.
    pub fn stat_change_player(opcode: u8, guid: u32, stat: u16, value: u32) -> Result<Vec<u8>, &'static str> {
        if stat >= 0xFF {
            return Err("0x20 stat >= 0xFF");
        }
        let mut out = vec![opcode];
        out.extend_from_slice(&guid.to_le_bytes());
        out.push(stat as u8);
        out.extend_from_slice(&value.to_le_bytes());
        Ok(out)
    }

    /// 0x19 (gold byte delta).
    pub fn gold(new_value: u32, current_value: u32) -> Vec<u8> {
        let delta = new_value.wrapping_sub(current_value) as i32;
        if (1..=0xFE).contains(&delta) {
            return vec![0x19, delta as u8];
        }
        if new_value < 0xFF {
            vec![0x1D, STAT_GOLD, new_value as u8]
        } else if new_value < 0xFFFF {
            let [a, b] = (new_value as u16).to_le_bytes();
            vec![0x1E, STAT_GOLD, a, b]
        } else {
            let mut out = vec![0x1F, STAT_GOLD];
            out.extend_from_slice(&new_value.to_le_bytes());
            out
        }
    }

    /// 0x1A / 0x1B / 0x1C: 0x1C carries the absolute value.
    pub fn experience(current: u32, previous: u32) -> Vec<u8> {
        let delta = current.wrapping_sub(previous);
        if delta <= 0xFFFE {
            if (delta as i32) < 0xFF {
                return vec![0x1A, delta as u8];
            }
            let [a, b] = (delta as u16).to_le_bytes();
            return vec![0x1B, a, b];
        }
        let mut out = vec![0x1C];
        out.extend_from_slice(&current.to_le_bytes());
        out
    }

    /// 0x18 (15-byte bit buffer).
    #[allow(clippy::too_many_arguments)]
    pub fn vitals_big(
        life: u16,
        mana: u16,
        stamina: u16,
        life_pct: u8,
        mana_pct: u8,
        x: u16,
        y: u16,
        dx: u8,
        dy: u8,
    ) -> Vec<u8> {
        let mut bits = BitBuffer::new(0xF);
        bits.write(0x18, 8);
        bits.write(life.into(), 15);
        bits.write(mana.into(), 15);
        bits.write(stamina.into(), 15);
        bits.write(life_pct.into(), 7);
        bits.write(mana_pct.into(), 7);
        bits.write(x.into(), 16);
        bits.write(y.into(), 16);
        bits.write(dx.into(), 8);
        bits.write(dy.into(), 8);
        bits.finish()
    }

    /// 0x95 (13-byte bit buffer).
    pub fn vitals_medium(
        life: u16,
        mana: u16,
        stamina: u16,
        x: u16,
        y: u16,
        dx: u8,
        dy: u8,
    ) -> Vec<u8> {
        let mut bits = BitBuffer::new(0xD);
        bits.write(0x95, 8);
        bits.write(life.into(), 15);
        bits.write(mana.into(), 15);
        bits.write(stamina.into(), 15);
        bits.write(x.into(), 16);
        bits.write(y.into(), 16);
        bits.write(dx.into(), 8);
        bits.write(dy.into(), 8);
        bits.finish()
    }

    /// 0x96 (9-byte bit buffer).
    pub fn vitals_small(stamina: u16, x: u16, y: u16, dx: u8, dy: u8) -> Vec<u8> {
        let mut bits = BitBuffer::new(9);
        bits.write(0x96, 8);
        bits.write(stamina.into(), 15);
        bits.write(x.into(), 16);
        bits.write(y.into(), 16);
        bits.write(dx.into(), 8);
        bits.write(dy.into(), 8);
        bits.finish()
    }


    fn c_str(bytes: &[u8]) -> &[u8] {
        bytes
            .iter()
            .position(|&b| b == 0)
            .map_or(bytes, |end| &bytes[..end])
    }

    /// 0x5B: length `0x22 + tag + 1 + name + 1`.
    pub fn player_join(join: &PlayerJoin<'_>) -> Vec<u8> {
        let mut out = vec![0x5B, 0, 0];
        out.extend_from_slice(&join.guid.to_le_bytes());
        out.push(join.class);
        let mut name = [0u8; 16];
        let source = c_str(join.name);
        let len = source.len().min(15);
        name[..len].copy_from_slice(&source[..len]);
        out.extend_from_slice(&name);
        out.extend_from_slice(&join.level.to_le_bytes());
        out.extend_from_slice(&join.party_id.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&join.guild_flags.to_le_bytes());
        out.extend_from_slice(c_str(join.guild_tag));
        out.push(0);
        out.extend_from_slice(c_str(join.guild_name));
        out.push(0);
        let len = out.len() as u16;
        out[1..3].copy_from_slice(&len.to_le_bytes());
        out
    }

    /// 0x5C (remove client).
    pub fn remove_client(guid: u32) -> Vec<u8> {
        let mut out = vec![0x5C];
        out.extend_from_slice(&guid.to_le_bytes());
        out
    }



    /// 0x5A: 40 bytes; halt when `strlen(name1) >= 16`.
    pub fn system_message(event: &EventMessage) -> Result<Vec<u8>, &'static str> {
        if !event.name1_fits() {
            return Err("0x5A name1 >= 16");
        }
        let mut out = vec![0x5A, event.message_type, event.color];
        out.extend_from_slice(&event.arg.to_le_bytes());
        out.push(event.arg_types);
        out.extend_from_slice(&event.name1);
        out.extend_from_slice(&event.name2);
        Ok(out)
    }

    /// 0x65 (score update).
    pub fn score_update(guid: u32, score: u16) -> Vec<u8> {
        let mut out = vec![0x65];
        out.extend_from_slice(&guid.to_le_bytes());
        out.extend_from_slice(&score.to_le_bytes());
        out
    }

    /// 0x75: the other player's GUID, party id, level,
    /// relationship flags and party state as the recipient's list holds them, 13 bytes.
    pub fn roster_update(guid: u32, party_id: u16, level: u16, flags: u16, is_partied: u16) -> Vec<u8> {
        let mut out = vec![0x75];
        out.extend_from_slice(&guid.to_le_bytes());
        out.extend_from_slice(&party_id.to_le_bytes());
        out.extend_from_slice(&level.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&is_partied.to_le_bytes());
        out
    }

    /// 0x8D (player party).
    pub fn player_party(guid: u32, party_id: u16) -> Vec<u8> {
        let mut out = vec![0x8D];
        out.extend_from_slice(&guid.to_le_bytes());
        out.extend_from_slice(&party_id.to_le_bytes());
        out
    }

    /// 0xAB (health update).
    pub fn health_update(unit_type: u8, guid: u32, hp_pct128: u8) -> Vec<u8> {
        let mut out = vec![0xAB, unit_type];
        out.extend_from_slice(&guid.to_le_bytes());
        out.push(hp_pct128);
        out
    }

    /// 0x8E: `8e assign owner:u32 corpse:u32`, 10 bytes.
    pub fn corpse_assign(assign: bool, owner: u32, corpse: u32) -> Vec<u8> {
        let mut out = vec![0x8E, u8::from(assign)];
        out.extend_from_slice(&owner.to_le_bytes());
        out.extend_from_slice(&corpse.to_le_bytes());
        out
    }

    /// 0x8B: `8b guid:u32 in_party:u8`, 6 bytes.
    pub fn player_relationship(guid: u32, in_party: u8) -> Vec<u8> {
        let mut out = vec![0x8B];
        out.extend_from_slice(&guid.to_le_bytes());
        out.push(in_party);
        out
    }

    /// 0x8C: `8c unit:u32 other:u32 flags:u16`, 11 bytes.
    pub fn player_flags(unit: u32, other: u32, flags: u16) -> Vec<u8> {
        let mut out = vec![0x8C];
        out.extend_from_slice(&unit.to_le_bytes());
        out.extend_from_slice(&other.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out
    }

    /// The byte + u32 command: `id arg1:u8 arg2:u32`, 6 bytes (0x76 hover clear).
    pub fn byte_int(id: u8, arg1: u8, arg2: u32) -> Vec<u8> {
        let mut out = vec![id, arg1];
        out.extend_from_slice(&arg2.to_le_bytes());
        out
    }

    /// 0x8A: `8a unit_type guid:u32`, 6 bytes.
    pub fn npc_wants_interact(unit_type: u8, guid: u32) -> Vec<u8> {
        byte_int(0x8A, unit_type, guid)
    }


    /// 0x26: the fixed 10 bytes, the name (at most 15 bytes) and
    /// the message (at most 255 bytes), each NUL-terminated; halts for a message of 0x100 or more.
    pub fn chat_start(chat: &ChatStart<'_>) -> Result<Vec<u8>, &'static str> {
        if chat.message.len() >= 0x100 {
            return Err("0x26 message >= 0x100");
        }
        let mut out = vec![0x26, chat.message_type, chat.language, chat.sub_type];
        out.extend_from_slice(&chat.guid.to_le_bytes());
        out.push(chat.message_color);
        out.push(chat.color);
        out.extend_from_slice(&chat.name[..chat.name.len().min(15)]);
        out.push(0);
        out.extend_from_slice(chat.message);
        out.push(0);
        Ok(out)
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }
    /// Edge values of each width half the time, else random.
    fn value(&mut self) -> u32 {
        const EDGES: [u32; 14] = [0, 1, 0x7F, 0xFE, 0xFF, 0x100, 0x7FFF, 0x8000, 0xFFFE, 0xFFFF, 0x1_0000, 0x7FFF_FFFF, 0x8000_0000, u32::MAX];
        let r = self.next();
        if r & 1 == 0 { EDGES[(r >> 1) as usize % EDGES.len()] } else { self.next() >> (self.next() % 32) }
    }
    fn bytes(&mut self) -> Vec<u8> {
        let n = self.next() as usize % 24;
        (0..n).map(|_| if self.next() % 5 == 0 { 0 } else { self.next() as u8 }).collect()
    }
}

fn same(new: Result<Vec<u8>, Halt>, old: Result<Vec<u8>, &'static str>) {
    assert_eq!(new.map_err(|h| h.0), old);
}

#[test]
fn senders_match_the_byte_writers() {
    let mut rng = Rng(0x5EED_D265);
    for _ in 0..200_000 {
        let (a, b, c, d, e) = (rng.value(), rng.value(), rng.value(), rng.value(), rng.value());
        let (f, g, h, i) = (rng.value(), rng.value(), rng.value(), rng.value());
        assert_eq!(state_command(a as u8), reference::state_command(a as u8));
        same(set_attribute(a as u16, b), reference::set_attribute(a as u16, b));
        same(set_attribute((a & 0x1FF) as u16, b), reference::set_attribute((a & 0x1FF) as u16, b));
        same(stat_change_player(0x20, a, (b & 0x1FF) as u16, c), reference::stat_change_player(0x20, a, (b & 0x1FF) as u16, c));
        assert_eq!(gold(a, b), reference::gold(a, b));
        assert_eq!(gold(a, a.wrapping_sub(b & 0x1FF)), reference::gold(a, a.wrapping_sub(b & 0x1FF)));
        assert_eq!(experience(a, b), reference::experience(a, b));
        assert_eq!(experience(a, a.wrapping_sub(b & 0x1FFFF)), reference::experience(a, a.wrapping_sub(b & 0x1FFFF)));
        let (l, m, s, x, y) = (a as u16, b as u16, c as u16, d as u16, e as u16);
        assert_eq!(
            vitals_big(l, m, s, f as u8, g as u8, x, y, h as u8, i as u8),
            reference::vitals_big(l, m, s, f as u8, g as u8, x, y, h as u8, i as u8)
        );
        assert_eq!(vitals_medium(l, m, s, x, y, h as u8, i as u8), reference::vitals_medium(l, m, s, x, y, h as u8, i as u8));
        assert_eq!(vitals_small(s, x, y, h as u8, i as u8), reference::vitals_small(s, x, y, h as u8, i as u8));
        let (name, tag, guild) = (rng.bytes(), rng.bytes(), rng.bytes());
        let join = PlayerJoin {
            guid: a,
            class: b as u8,
            name: &name,
            level: c as u16,
            party_id: d as u16,
            guild_flags: e as u16,
            guild_tag: &tag,
            guild_name: &guild,
        };
        assert_eq!(player_join(&join), reference::player_join(&join));
        assert_eq!(remove_client(a), reference::remove_client(a));
        let mut event = EventMessage::player_joined(&name, &tag);
        event.arg = f;
        event.arg_types = g as u8;
        if h % 3 == 0 {
            event.name1 = [b'x'; 16];
        }
        same(system_message(&event), reference::system_message(&event));
        assert_eq!(score_update(a, b as u16), reference::score_update(a, b as u16));
        assert_eq!(roster_update(a, b as u16, c as u16, d as u16, e as u16), reference::roster_update(a, b as u16, c as u16, d as u16, e as u16));
        assert_eq!(player_party(a, b as u16), reference::player_party(a, b as u16));
        assert_eq!(health_update(a as u8, b, c as u8), reference::health_update(a as u8, b, c as u8));
        assert_eq!(corpse_assign(a & 1 == 1, b, c), reference::corpse_assign(a & 1 == 1, b, c));
        assert_eq!(player_relationship(a, b as u8), reference::player_relationship(a, b as u8));
        assert_eq!(player_flags(a, b, c as u16), reference::player_flags(a, b, c as u16));
        assert_eq!(byte_int(0x76, a as u8, b), reference::byte_int(0x76, a as u8, b));
        assert_eq!(byte_int(0x8A, a as u8, b), reference::byte_int(0x8A, a as u8, b));
        assert_eq!(npc_wants_interact(a as u8, b), reference::npc_wants_interact(a as u8, b));
        let long: Vec<u8> = (0..(f % 0x120)).map(|k| (k % 0xFE + 1) as u8).collect();
        for text in [&name[..], &long[..]] {
            let chat = ChatStart {
                message_type: a as u8,
                language: b as u8,
                sub_type: c as u8,
                guid: d,
                message_color: e as u8,
                color: g as u8,
                name: &guild,
                message: text,
            };
            same(chat_start(&chat), reference::chat_start(&chat));
        }
    }
}

#[test]
fn bit_buffer_overflow_sets_end() {
    let mut bits = BitBuffer::new(1);
    bits.write(0x5, 3);
    bits.write(0xFF, 6);
    assert!(bits.end);
    assert_eq!(bits.finish(), vec![0x05]);
}
