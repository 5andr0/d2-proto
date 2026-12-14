//! BNFTP version 1, the Battle.net file transfer (layouts: spec/bnftp/bnftp_request.toml,
//! spec/bnftp/bnftp_reply.toml).
//!
//! The client opens a new connection, sends the protocol byte 0x02 and one request; the
//! server answers with one header and then `file_size - start_position` bytes of the file,
//! and closes. Sources: BNETDocs "BNFTP" (public protocol documentation); realmd
//! apps/realmd/bnftp.zig (open-source server implementation). realmd answers a file it does
//! not hold with size 0. Version 2 (Warcraft III, with a CD-key exchange) is not modelled.

use super::wire::{Body, Reader, WireError, WireResult, Writer, message};

/// Every BNFTP request this client sends: version 0x0100.
pub const PROTOCOL_VERSION_1: u16 = 0x0100;

message!(
    /// The request body after its length word.
    RequestBody {
        protocol_version: u16,
        platform: u32,
        product: u32,
        banner_id: u32,
        banner_extension: u32,
        start_position: u32,
        filetime: u64,
        filename: String,
    }
);

/// A whole request: the length word counts itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Request(pub RequestBody);

impl Request {
    /// A version-1 request for `filename` from its start.
    pub fn new(platform: u32, product: u32, filename: &str) -> Self {
        Self(RequestBody {
            protocol_version: PROTOCOL_VERSION_1,
            platform,
            product,
            filename: filename.into(),
            ..RequestBody::default()
        })
    }
}

impl Body for Request {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        let body = self.0.to_body()?;
        let length = body.len() + 2;
        w.u16(u16::try_from(length).map_err(|_| WireError::TooLong { length })?);
        w.bytes(&body);
        Ok(())
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let length = r.u16("request_length")? as usize;
        let body = r.bytes(length.checked_sub(2).ok_or(WireError::InvalidValue { field: "request_length" })?, "request")?;
        Ok(Self(RequestBody::from_body(body)?))
    }
}

message!(
    /// The reply header. `header_length` counts the whole header; the file follows it.
    ReplyHeader {
        header_length: u16,
        reply_type: u16,
        file_size: u32,
        banner_id: u32,
        banner_extension: u32,
        filetime: u64,
        filename: String,
    }
);

impl ReplyHeader {
    /// Sets `header_length` from the encoded size.
    pub fn sized(mut self) -> WireResult<Self> {
        self.header_length = 0;
        let length = self.to_body()?.len();
        self.header_length = u16::try_from(length).map_err(|_| WireError::TooLong { length })?;
        Ok(self)
    }
}

/// The header length the first two bytes of a reply declare, once they are in.
pub fn declared_header_length(data: &[u8]) -> Option<usize> {
    data.get(..2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
}
