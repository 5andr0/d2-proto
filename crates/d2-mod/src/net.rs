//! Dynamic `u16` mod-channel assignment, 256-bit on-demand opcode masks, decoded packet
//! interception/injection types, and server world/corpse bridge abstractions.
//!
//! Server mods never hardcode numeric protocol IDs: each active mod is assigned a session-scoped
//! non-zero `u16` channel ID (`1..=65535`) in [`ModChannelMap`], advertised during the native D2R
//! `ModManifest` (`0xE9`) handshake, and used by `0xEC` (`ModMessage`) frames in both directions.
//!
//! Packet interception is strictly on-demand via [`OpcodeMask`] / [`AtomicOpcodeMask`]: unsubscribed
//! opcodes short-circuit with a single relaxed atomic bit test (`~1 ns`, zero allocations, zero
//! serialization, zero Wasm calls).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::{ModError, ModResult};

/// Maximum payload bytes carried by a single `0xEC` ModMessage frame (16 KiB).
pub const MAX_MOD_MESSAGE_PAYLOAD: usize = 16 * 1024;

/// Maximum canonical binary byte length accepted for decoded packet mutation or injection (64 KiB).
pub const MAX_MOD_PACKET_BIN: usize = 64 * 1024;

/// 256-bit opcode subscription bitmask (`[u64; 4]`) for zero-overhead on-demand packet hooks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct OpcodeMask([u64; 4]);

impl OpcodeMask {
    pub const EMPTY: Self = Self([0; 4]);

    #[inline]
    pub const fn from_raw(words: [u64; 4]) -> Self {
        Self(words)
    }

    #[inline]
    pub const fn raw(self) -> [u64; 4] {
        self.0
    }

    #[inline]
    pub fn from_opcodes(opcodes: &[u8]) -> Self {
        let mut mask = Self::EMPTY;
        for &op in opcodes {
            mask.set(op);
        }
        mask
    }

    #[inline]
    pub fn set(&mut self, opcode: u8) {
        self.0[(opcode >> 6) as usize] |= 1u64 << (opcode & 63);
    }

    #[inline]
    pub fn clear(&mut self, opcode: u8) {
        self.0[(opcode >> 6) as usize] &= !(1u64 << (opcode & 63));
    }

    #[inline]
    pub const fn contains(self, opcode: u8) -> bool {
        (self.0[(opcode >> 6) as usize] & (1u64 << (opcode & 63))) != 0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        (self.0[0] | self.0[1] | self.0[2] | self.0[3]) == 0
    }
}

/// Lock-free 256-bit opcode mask for hot-path network thread checks (`~1 ns` per packet).
pub struct AtomicOpcodeMask([AtomicU64; 4]);

impl Default for AtomicOpcodeMask {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicOpcodeMask {
    pub const fn new() -> Self {
        Self([
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
        ])
    }

    #[inline]
    pub fn contains(&self, opcode: u8) -> bool {
        (self.0[(opcode >> 6) as usize].load(Ordering::Relaxed) & (1u64 << (opcode & 63))) != 0
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        (self.0[0].load(Ordering::Relaxed)
            | self.0[1].load(Ordering::Relaxed)
            | self.0[2].load(Ordering::Relaxed)
            | self.0[3].load(Ordering::Relaxed))
            == 0
    }

    pub fn store(&self, mask: OpcodeMask) {
        let raw = mask.raw();
        for i in 0..4 {
            self.0[i].store(raw[i], Ordering::Release);
        }
    }

    pub fn load(&self) -> OpcodeMask {
        OpcodeMask([
            self.0[0].load(Ordering::Acquire),
            self.0[1].load(Ordering::Acquire),
            self.0[2].load(Ordering::Acquire),
            self.0[3].load(Ordering::Acquire),
        ])
    }
}

/// Wire direction for on-demand decoded packet hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(i32)]
pub enum PacketDirection {
    C2S = 0,
    S2C = 1,
}

impl PacketDirection {
    pub const fn from_abi(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::C2S),
            1 => Some(Self::S2C),
            _ => None,
        }
    }
}

/// Decision returned by a Tier 2 Wasm or Tier 3 Rust `on_packet` handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum PacketVerdict {
    /// Forward/process the packet unchanged (zero re-deserialization on the Wasm boundary).
    Allow = 0,
    /// Suppress/drop the packet completely.
    Block = 1,
    /// Replace the packet with the mutated structured payload and continue.
    Modify = 2,
}

impl PacketVerdict {
    pub const fn from_abi(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Allow),
            1 => Some(Self::Block),
            2 => Some(Self::Modify),
            _ => None,
        }
    }
}

/// Session-scoped bidirectional map between string `mod_id` and dynamically assigned non-zero
/// `u16` channel IDs (`1..=65535`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModChannelMap {
    by_id: BTreeMap<String, u16>,
    by_channel: BTreeMap<u16, String>,
    next_channel: u16,
}

impl ModChannelMap {
    pub fn new() -> Self {
        Self {
            by_id: BTreeMap::new(),
            by_channel: BTreeMap::new(),
            next_channel: 1,
        }
    }

    /// Assigns a deterministic non-zero `u16` channel ID to `mod_id` (or returns its existing ID).
    pub fn assign(&mut self, mod_id: impl Into<String>) -> ModResult<u16> {
        let mod_id = mod_id.into();
        if let Some(&existing) = self.by_id.get(&mod_id) {
            return Ok(existing);
        }
        let mut candidate = self.next_channel.max(1);
        while self.by_channel.contains_key(&candidate) {
            candidate = candidate
                .checked_add(1)
                .ok_or_else(|| ModError::Plugin("mod channel IDs exhausted (max 65535)".into()))?;
        }
        self.next_channel = candidate.saturating_add(1);
        self.by_id.insert(mod_id.clone(), candidate);
        self.by_channel.insert(candidate, mod_id);
        Ok(candidate)
    }

    /// Inserts an explicit `(channel_id, mod_id)` pair received from a server's `ModManifest`.
    pub fn insert_exact(&mut self, channel_id: u16, mod_id: impl Into<String>) -> ModResult<()> {
        if channel_id == 0 {
            return Err(ModError::Plugin("mod channel_id must be non-zero".into()));
        }
        let mod_id = mod_id.into();
        if let Some(prev) = self.by_channel.get(&channel_id) {
            return Err(ModError::Plugin(format!(
                "duplicate mod channel_id {channel_id} (already assigned to '{prev}')"
            )));
        }
        if let Some(&prev_ch) = self.by_id.get(&mod_id) {
            return Err(ModError::Plugin(format!(
                "duplicate mod_id '{mod_id}' (already assigned channel_id {prev_ch})"
            )));
        }
        self.by_id.insert(mod_id.clone(), channel_id);
        self.by_channel.insert(channel_id, mod_id);
        Ok(())
    }

    pub fn channel_for(&self, mod_id: &str) -> Option<u16> {
        self.by_id.get(mod_id).copied()
    }

    pub fn mod_for_channel(&self, channel_id: u16) -> Option<&str> {
        self.by_channel.get(&channel_id).map(String::as_str)
    }

    pub fn entries(&self) -> impl Iterator<Item = (u16, &str)> {
        self.by_channel.iter().map(|(&ch, id)| (ch, id.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.by_channel.is_empty()
    }

    pub fn len(&self) -> usize {
        self.by_channel.len()
    }
}

/// Recipient selector for outbound `0xEC` mod-channel messages and injected D2GS packets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModNetTarget {
    /// Server -> single player identified by that player's live unit ID.
    Player(u32),
    /// Server -> broadcast to every in-game player.
    Broadcast,
    /// Client -> server direction.
    Server,
}

impl ModNetTarget {
    pub const fn from_wasm_abi(target_kind: i32, target_id: u32) -> Option<Self> {
        match target_kind {
            0 => Some(Self::Player(target_id)),
            1 => Some(Self::Broadcast),
            2 => Some(Self::Server),
            _ => None,
        }
    }
}

/// An outbound `0xEC` mod-channel message emitted by a Tier 2 Wasm or Tier 3 Rust mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundModMessage {
    pub target: ModNetTarget,
    pub channel_id: u16,
    pub payload: Vec<u8>,
}

/// An outbound structured D2GS packet injected by a mod in canonical binary ABI format
/// (`[abi_ver=1][dir][opcode][payload...]`, encoded back to wire bytes via `d2-gs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundPacketInjection {
    pub target: ModNetTarget,
    pub opcode: u8,
    pub packet_bin: Vec<u8>,
}

/// Host network sink exposed to mods via [`crate::ModContext`] and Wasm hostcalls.
pub trait ModNetSender: Send + Sync {
    /// Enqueue a `0xEC` mod message on `channel_id` for `target`.
    fn send_mod_message(
        &self,
        target: ModNetTarget,
        channel_id: u16,
        payload: &[u8],
    ) -> Result<(), String>;

    /// Look up the session-scoped `u16` channel ID assigned to `mod_id`.
    fn channel_for_mod(&self, mod_id: &str) -> Option<u16>;

    /// Inject a structured D2GS packet in canonical binary ABI format (`[abi_ver=1][dir][opcode][payload...]`).
    fn send_packet(
        &self,
        target: ModNetTarget,
        opcode: u8,
        packet_bin: &[u8],
    ) -> Result<(), String> {
        let _ = (target, opcode, packet_bin);
        Err("packet injection is not supported by this host".to_owned())
    }
}

/// On-demand snapshot of a live monster or corpse in the authoritative game world.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldUnitSnapshot {
    pub unit_id: u32,
    pub class_id: u16,
    pub x: i32,
    pub y: i32,
    pub hp: i32,
    pub alive: bool,
    pub is_corpse: bool,
    pub airborne: bool,
    /// `0` = normal, `1` = champion, `2` = unique, `3` = superunique/boss, `4` = minion.
    pub rarity: u8,
}

/// Authoritative server world query and corpse transport bridge exposed to mods on-demand.
pub trait ModWorldBridge: Send + Sync {
    /// Return a snapshot of all live monsters and corpses in the current game world.
    fn query_monsters_and_corpses(&self) -> Result<Vec<WorldUnitSnapshot>, String>;

    /// Set or clear the authoritative `airborne` (in-transport) flag on a dead monster corpse.
    /// Returns `Ok(true)` if the unit is a dead monster corpse and the flag was updated.
    fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> Result<bool, String>;

    /// Snap `(target_x, target_y)` to the nearest valid walkable tile, update the corpse's
    /// authoritative position, clear `airborne = false`, and return `Ok(Some((landed_x, landed_y)))`.
    fn land_corpse(
        &self,
        unit_id: u32,
        target_x: i32,
        target_y: i32,
    ) -> Result<Option<(i32, i32)>, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcode_mask_and_atomic_mask_cover_full_256_space() {
        let mut mask = OpcodeMask::EMPTY;
        assert!(mask.is_empty());
        for op in [0u8, 1, 63, 64, 127, 128, 191, 192, 255] {
            mask.set(op);
        }
        assert!(!mask.is_empty());
        let atomic = AtomicOpcodeMask::new();
        atomic.store(mask);
        for op in 0..=255u8 {
            let expected = matches!(op, 0 | 1 | 63 | 64 | 127 | 128 | 191 | 192 | 255);
            assert_eq!(mask.contains(op), expected);
            assert_eq!(atomic.contains(op), expected);
        }
        mask.clear(64);
        assert!(!mask.contains(64));
    }

    #[test]
    fn channel_map_assigns_sequential_ids_and_rejects_duplicates() {
        let mut map = ModChannelMap::new();
        assert_eq!(map.assign("mod-a").unwrap(), 1);
        assert_eq!(map.assign("mod-b").unwrap(), 2);
        assert_eq!(map.assign("mod-a").unwrap(), 1);
        assert_eq!(map.channel_for("mod-b"), Some(2));
        assert_eq!(map.mod_for_channel(1), Some("mod-a"));
        assert_eq!(map.mod_for_channel(99), None);

        let mut exact = ModChannelMap::new();
        assert!(exact.insert_exact(0, "bad").is_err());
        exact.insert_exact(7, "mod-x").unwrap();
        assert!(exact.insert_exact(7, "mod-y").is_err());
        assert!(exact.insert_exact(8, "mod-x").is_err());
        assert_eq!(exact.mod_for_channel(7), Some("mod-x"));
    }
}
