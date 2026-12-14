#[cfg(feature = "client")]
use super::{PartyRoster, hardcore_game, relation};
#[cfg(feature = "client")]
use crate::d2gs::GameFlags;

/// The corpse-loot permission request for one roster member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartyLootCommand {
    player: u32,
    allow: bool,
}

impl PartyLootCommand {
    #[cfg(feature = "client")]
    pub fn encode(self) -> [u8; 7] {
        let [a, b, c, d] = self.player.to_le_bytes();
        [0x5D, 1, u8::from(self.allow), a, b, c, d]
    }

    #[cfg(feature = "client")]
    pub fn write(self, output: &mut impl std::io::Write) -> std::io::Result<()> {
        output.write_all(&self.encode())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartyLootRefusal {
    NotHardcore,
    NoLocalPlayer,
    InvalidTarget,
    UnknownFlags,
    Unchanged,
    Pending,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
struct PendingLoot {
    local: u32,
    player: u32,
    flags_seq: u64,
}

/// Serializes corpse-loot requests while the server publishes the target's relation flags.
#[cfg(feature = "client")]
#[derive(Default)]
pub struct PartyLootRequests {
    pending: Option<PendingLoot>,
}

#[cfg(feature = "client")]
impl PartyLootRequests {
    /// Set the permission chosen from the displayed row after rechecking the current game and roster.
    pub fn request(
        &mut self,
        roster: &PartyRoster,
        game: &GameFlags,
        player: u32,
        allow: bool,
    ) -> Result<PartyLootCommand, PartyLootRefusal> {
        if !hardcore_game(game) {
            return Err(PartyLootRefusal::NotHardcore);
        }
        let local = roster.local().ok_or(PartyLootRefusal::NoLocalPlayer)?;
        if player == local || roster.member(player).is_none() {
            return Err(PartyLootRefusal::InvalidTarget);
        }
        if let Some(pending) = self.pending {
            if pending.local == local
                && roster.member(pending.player).is_some()
                && roster
                    .flag_observation(local, pending.player)
                    .is_some_and(|flags| flags.seq == pending.flags_seq)
            {
                return Err(PartyLootRefusal::Pending);
            }
            self.pending = None;
        }
        let flags = roster.flag_observation(local, player).ok_or(PartyLootRefusal::UnknownFlags)?;
        if (flags.value & relation::LOOT != 0) == allow {
            return Err(PartyLootRefusal::Unchanged);
        }
        self.pending = Some(PendingLoot { local, player, flags_seq: flags.seq });
        Ok(PartyLootCommand { player, allow })
    }

    /// Release a request whose transport write failed.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}
