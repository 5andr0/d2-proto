//! BNCS and MCP framing.
//!
//! - BNCS: `FF <id:u8> <length:u16>`; the length counts the four header bytes.
//! - MCP: `<length:u16> <id:u8>`; the length counts the three header bytes.
//! - A new TCP connection to the Battle.net port first sends one protocol byte: 0x01 for
//!   BNCS (realmd also serves MCP behind it) and 0x02 for BNFTP (BNETDocs "Protocol
//!   headers", public protocol documentation; realmd apps/realmd/bncs.zig selector).

use super::wire::{WireError, WireResult};

/// The protocol byte of a BNCS (and, on realmd, MCP) connection.
pub const PROTOCOL_BNCS: u8 = 0x01;
/// The protocol byte of a BNFTP connection.
pub const PROTOCOL_BNFTP: u8 = 0x02;

pub const BNCS_HEADER: usize = 4;
pub const MCP_HEADER: usize = 3;

/// One BNCS frame.
pub fn bncs_frame(id: u8, body: &[u8]) -> WireResult<Vec<u8>> {
    let length = body.len() + BNCS_HEADER;
    let length16 = u16::try_from(length).map_err(|_| WireError::TooLong { length })?;
    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&[0xff, id]);
    out.extend_from_slice(&length16.to_le_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

/// One MCP frame.
pub fn mcp_frame(id: u8, body: &[u8]) -> WireResult<Vec<u8>> {
    let length = body.len() + MCP_HEADER;
    let length16 = u16::try_from(length).map_err(|_| WireError::TooLong { length })?;
    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&length16.to_le_bytes());
    out.push(id);
    out.extend_from_slice(body);
    Ok(out)
}

/// A frame found at the start of a buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub id: u8,
    pub body: &'a [u8],
    /// Bytes the frame occupies, header included.
    pub size: usize,
}

/// The first BNCS frame of `data`, or `None` while it is incomplete.
pub fn split_bncs(data: &[u8]) -> WireResult<Option<Frame<'_>>> {
    if data.len() < BNCS_HEADER {
        return Ok(None);
    }
    if data[0] != 0xff {
        return Err(WireError::BadFrame("BNCS frame does not start with 0xff"));
    }
    let size = u16::from_le_bytes([data[2], data[3]]) as usize;
    if size < BNCS_HEADER {
        return Err(WireError::BadFrame("BNCS length below the header size"));
    }
    if data.len() < size {
        return Ok(None);
    }
    Ok(Some(Frame { id: data[1], body: &data[BNCS_HEADER..size], size }))
}

/// The first MCP frame of `data`, or `None` while it is incomplete.
pub fn split_mcp(data: &[u8]) -> WireResult<Option<Frame<'_>>> {
    if data.len() < MCP_HEADER {
        return Ok(None);
    }
    let size = u16::from_le_bytes([data[0], data[1]]) as usize;
    if size < MCP_HEADER {
        return Err(WireError::BadFrame("MCP length below the header size"));
    }
    if data.len() < size {
        return Ok(None);
    }
    Ok(Some(Frame { id: data[2], body: &data[MCP_HEADER..size], size }))
}
