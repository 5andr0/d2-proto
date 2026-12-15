//! Dynamic `u16` mod-channel assignment and bidirectional mod-message routing.
//!
//! Server mods never hardcode numeric protocol IDs: each active mod is assigned a session-scoped
//! non-zero `u16` channel ID (`1..=65535`) in [`ModChannelMap`], advertised during the native D2R
//! `ModManifest` (`0xE9`) handshake, and used by `0xEC` (`ModMessage`) frames in both directions.

use std::collections::BTreeMap;

use crate::{ModError, ModResult};

/// Maximum payload bytes carried by a single `0xEC` ModMessage frame (16 KiB).
pub const MAX_MOD_MESSAGE_PAYLOAD: usize = 16 * 1024;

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

/// Recipient selector for outbound `0xEC` mod-channel messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModNetTarget {
    /// Server -> single player identified by that player's live unit ID.
    Player(u32),
    /// Server -> broadcast to every in-game player supporting `CAP_MOD_PROTOCOL`.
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

/// An outbound mod-channel message emitted by a Tier 2 Wasm or Tier 3 Rust mod.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundModMessage {
    pub target: ModNetTarget,
    pub channel_id: u16,
    pub payload: Vec<u8>,
}

/// Host network sink exposed to mods via [`crate::ModContext`] and the Wasm `send_mod_message`
/// hostcall.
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
