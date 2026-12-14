//! Dedicated native shared-storage session. The file stream never carries
//! commands or revision data. Only the server confirms a completed checkpoint.
//! A consumer must parse both images with the negotiated tables before committing.

use std::io::{self, Error, ErrorKind};
use crate::layout::d2r_stash_control as wire;
use wire::D2rStashControl as Control;

mod files;
pub use files::{Inbox, Snapshot, Update, Upload, upload_frames};

pub const CHUNK: u8 = 0xe5;
pub const CONTROL: u8 = 0xe6;
const REQUEST: u8 = 1;
const RESULT: u8 = 2;
const CHECKPOINT: u8 = 3;
const REWARDS: u8 = 4;
/// Enabled Chronicle states. Masks belong to a live player, never to the save file.
pub const FOOTPRINTS: u8 = 1;
pub const BACKLIGHT: u8 = 2;
pub const PORTAL: u8 = 4;

fn invalid(message: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::InvalidData, message.to_string())
}

/// Length of the first complete frame, without consuming subsequent packets.
pub fn frame_len(data: &[u8]) -> io::Result<Option<usize>> {
    let Some(&opcode) = data.first() else { return Ok(None) };
    let length = match opcode {
        CHUNK => {
            if data.len() < 3 { return Ok(None); }
            use crate::layout::d2r_stash_chunk as chunk;
            let h = chunk::Header::read(&mut chunk::Reader::new(data), &chunk::Params {}).map_err(invalid)?;
            3 + usize::from(h.length)
        }
        CONTROL => {
            if data.len() < 10 { return Ok(None); }
            let h = wire::Header::read(&mut wire::Reader::new(data), &wire::Params {}).map_err(invalid)?;
            match h.kind {
                REQUEST => 29,
                RESULT | CHECKPOINT | REWARDS => 15,
                _ => return Err(invalid("unknown stash message")),
            }
        }
        _ => return Err(invalid("not a shared stash frame")),
    };
    Ok((data.len() >= length).then_some(length))
}

fn decode_control(frame: &[u8]) -> io::Result<Control> {
    let msg = Control::decode(frame).map_err(invalid)?;
    if !msg.trailing.is_empty() || msg.header.generation == 0 {
        return Err(invalid("invalid stash control message"));
    }
    Ok(msg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Backpack,
    Personal,
    Shared(u8),
    Materials,
}

impl Tab {
    fn number(self) -> io::Result<u8> {
        match self {
            Self::Backpack => Ok(0),
            Self::Personal => Ok(1),
            Self::Shared(i @ 0..=4) => Ok(i + 2),
            Self::Materials => Ok(7),
            Self::Shared(_) => Err(invalid("unknown stash tab")),
        }
    }

    fn from_number(n: u8) -> io::Result<Self> {
        match n {
            0 => Ok(Self::Backpack),
            1 => Ok(Self::Personal),
            2..=6 => Ok(Self::Shared(n - 2)),
            7 => Ok(Self::Materials),
            _ => Err(invalid("unknown stash tab")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub tab: Tab,
    pub x: u8,
    pub y: u8,
}

impl Slot {
    /// A material is addressed by its installed combined item class, independent
    /// of the language, selected category, sort order and physical file position.
    pub const fn material(class: u16) -> Self {
        let [x, y] = class.to_le_bytes();
        Self { tab: Tab::Materials, x, y }
    }

    pub const fn material_class(self) -> Option<u16> {
        if matches!(self.tab, Tab::Materials) {
            Some(u16::from_le_bytes([self.x, self.y]))
        } else {
            None
        }
    }

    fn wire(self) -> io::Result<wire::Slot> {
        if self.tab != Tab::Materials
            && (self.x >= 10 || self.y >= if self.tab == Tab::Backpack { 4 } else { 10 }) {
            return Err(invalid("slot outside grid"));
        }
        Ok(wire::Slot { tab: self.tab.number()?, x: self.x, y: self.y })
    }

    fn from_wire(slot: &wire::Slot) -> io::Result<Self> {
        Ok(Self { tab: Tab::from_number(slot.tab)?, x: slot.x, y: slot.y })
    }
}

/// Send an authoritative appearance mask to this viewer at its current checkpoint.
/// The owner GUID also names both endpoints in a PortalOwner message.
pub fn rewards_frame(generation: u64, owner_id: u32, enabled: u8) -> io::Result<Vec<u8>> {
    if generation == 0 || enabled & !(FOOTPRINTS | BACKLIGHT | PORTAL) != 0 {
        return Err(invalid("invalid Chronicle appearance"));
    }
    Ok(Control {
        header: wire::Header { kind: REWARDS, generation },
        rewards: Some(wire::Rewards { owner_id, enabled }),
        ..Default::default()
    }.encode())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Zero means all. Positive values are for splitting advanced stacks.
    Move { from: Slot, to: Slot, count: u32 },
    Deposit { from: Slot },
    DepositAll,
    Sort { tab: Tab },
    /// Positive deposits carried gold. Negative withdraws it.
    Gold { tab: Tab, amount: i32 },
    /// Toggle a completed category's appearance. No access to a bank is required.
    Reward { state: u32, enabled: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub nonce: u32,
    pub generation: u64,
    pub action: Action,
}

impl Request {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.nonce == 0 || self.generation == 0 {
            return Err(invalid("missing stash nonce or generation"));
        }
        let mut req = wire::Request { nonce: self.nonce, ..Default::default() };
        match self.action {
            Action::Move { from, to, count } => {
                if from == to || count > 255 || (count != 0 && from.tab != Tab::Materials) {
                    return Err(invalid("invalid stack move"));
                }
                req.action = 1;
                req.source = from.wire()?;
                req.destination = to.wire()?;
                req.count = count;
            }
            Action::Deposit { from } => {
                if !matches!(from.tab, Tab::Personal | Tab::Backpack) {
                    return Err(invalid("invalid deposit source"));
                }
                req.action = 2;
                req.source = from.wire()?;
            }
            Action::DepositAll => req.action = 3,
            Action::Sort { tab } => {
                req.action = 4;
                req.source.tab = tab.number()?;
            }
            Action::Gold { tab, amount } => {
                if !matches!(tab, Tab::Personal | Tab::Shared(_))
                    || amount == 0 || amount.unsigned_abs() > d2_save::stash::GOLD_LIMIT {
                    return Err(invalid("invalid stash gold transfer"));
                }
                req.action = 5;
                req.source.tab = tab.number()?;
                req.amount = amount;
            }
            Action::Reward { state, enabled } => {
                if !matches!(state, 218..=220) {
                    return Err(invalid("invalid Chronicle state"));
                }
                req.action = 6;
                req.count = state;
                req.amount = i32::from(enabled);
            }
        }
        Ok(Control {
            header: wire::Header { kind: REQUEST, generation: self.generation },
            request: Some(req), ..Default::default()
        }.encode())
    }

    pub fn decode(frame: &[u8]) -> io::Result<Self> {
        let msg = decode_control(frame)?;
        let r = msg.request.ok_or_else(|| invalid("expected stash request"))?;
        let from = Slot::from_wire(&r.source)?;
        let action = match r.action {
            1 => Action::Move { from, to: Slot::from_wire(&r.destination)?, count: r.count },
            2 => Action::Deposit { from },
            3 => Action::DepositAll,
            4 => Action::Sort { tab: from.tab },
            5 => Action::Gold { tab: from.tab, amount: r.amount },
            6 if matches!(r.amount, 0 | 1) => Action::Reward { state: r.count, enabled: r.amount != 0 },
            _ => return Err(invalid("unknown stash action")),
        };
        let request = Self { nonce: r.nonce, generation: msg.header.generation, action };
        if request.encode()? != frame {
            return Err(invalid("noncanonical stash action"));
        }
        Ok(request)
    }

    /// The result names the last published generation. When accepted, the next
    /// complete checkpoint publishes the new state, before another action.
    pub fn result(&self, generation: u64, accepted: bool) -> io::Result<Vec<u8>> {
        if generation == 0 || self.nonce == 0 || (accepted && generation != self.generation) {
            return Err(invalid("invalid stash result"));
        }
        Ok(Control {
            header: wire::Header { kind: RESULT, generation },
            result: Some(wire::ResultType { nonce: self.nonce, accepted: accepted.into() }),
            ..Default::default()
        }.encode())
    }
}

#[cfg(test)]
mod tests;
