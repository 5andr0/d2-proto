//! Battle.net UDP datagrams, decode only (for diagnostics, never sent by the client).
//!
//! Layouts from `spec/udp/*.toml` (BNETDocs PKT_* pages, public community documentation; wire formats, checked against
//! the sample datagrams published with PvPGN). BNETDocs lists these messages for StarCraft, Diablo and Warcraft II BNE only: Diablo II
//! plays over TCP and does not answer them, but a Battle.net server may still send PKT_SERVERPING after logon.
//! `encode_*` rebuilds a decoded datagram byte for byte, so a capture can be checked without a game.

use std::io;

use crate::layout::bnet_udp::{BnetUdp, BnetUdpBody};
use crate::layout::storm_packet::StormPacket as StormSchema;

/// One datagram with a u32 message id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UdpMessage {
    /// 0x03 PKT_CLIENTREQ, peer to peer: code 0 asks, the peer answers with a nonzero code.
    ClientReq { code: u32 },
    /// 0x05 PKT_SERVERPING: the code to echo in BNCS SID_UDPPINGRESPONSE (0x14). PvPGN sends "tenb".
    ServerPing { udp_code: u32 },
    /// 0x07 PKT_KEEPALIVE.
    KeepAlive { tick_count: u32 },
    /// 0x08 PKT_CONNTEST (deprecated).
    ConnTest { server_token: u32 },
    /// 0x09 PKT_CONNTEST2.
    ConnTest2 { server_token: u32, udp_token: u32 },
    /// Any other id, or a known id whose body is not the documented size.
    Other { message_id: u32, body: Vec<u8> },
}

fn invalid(error: impl std::fmt::Debug) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}"))
}

/// Decode one datagram. A known id must carry exactly its documented body.
pub fn decode_udp(datagram: &[u8]) -> io::Result<UdpMessage> {
    let Some((id, body)) = datagram.split_first_chunk::<4>() else {
        return Err(invalid(format!("{}-byte datagram without a message id", datagram.len())));
    };
    let message_id = u32::from_le_bytes(*id);
    let body = body.to_vec();
    let expected = match message_id {
        0x03 | 0x05 | 0x07 | 0x08 => 4,
        0x09 => 8,
        _ => usize::MAX,
    };
    if body.len() != expected {
        return Ok(UdpMessage::Other { message_id, body });
    }
    let packet = BnetUdp::decode(datagram).map_err(invalid)?;
    Ok(match &packet.body {
        BnetUdpBody::Clientreq(x) => UdpMessage::ClientReq { code: x.code },
        BnetUdpBody::Serverping(x) => UdpMessage::ServerPing { udp_code: x.udp_code },
        BnetUdpBody::Keepalive(x) => UdpMessage::KeepAlive { tick_count: x.tick_count },
        BnetUdpBody::Conntest(x) => UdpMessage::ConnTest { server_token: x.server_token },
        BnetUdpBody::Conntest2(x) => {
            UdpMessage::ConnTest2 { server_token: x.server_token, udp_token: x.udp_token }
        }
        _ => UdpMessage::Other { message_id, body },
    })
}

/// Rebuild the datagram of a decoded message.
pub fn encode_udp(message: &UdpMessage) -> Vec<u8> {
    let (id, words): (u32, Vec<u32>) = match message {
        UdpMessage::ClientReq { code } => (0x03, vec![*code]),
        UdpMessage::ServerPing { udp_code } => (0x05, vec![*udp_code]),
        UdpMessage::KeepAlive { tick_count } => (0x07, vec![*tick_count]),
        UdpMessage::ConnTest { server_token } => (0x08, vec![*server_token]),
        UdpMessage::ConnTest2 { server_token, udp_token } => (0x09, vec![*server_token, *udp_token]),
        UdpMessage::Other { message_id, body } => {
            let mut out = message_id.to_le_bytes().to_vec();
            out.extend_from_slice(body);
            return out;
        }
    };
    let mut out = id.to_le_bytes().to_vec();
    for word in words {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out
}

/// PKT_STORM, the Storm game datagram of the older games (BNETDocs, "In Research"; not used by Diablo II).
/// The checksum is carried as sent; its algorithm is not documented there and is not checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StormPacket {
    pub checksum: u16,
    pub sent_count: u16,
    pub received_count: u16,
    /// 0 internal (command is the packet id), 1 asynchronous, 2 synchronous.
    pub packet_class: u8,
    pub command: u8,
    /// 0xFF while unknown.
    pub player_id: u8,
    /// 0 normal, 1 verify, 2 resend request, 3 resend response.
    pub resend: u8,
    pub payload: Vec<u8>,
}

/// Decode one Storm datagram; its length field must equal the datagram length.
pub fn decode_storm(datagram: &[u8]) -> io::Result<StormPacket> {
    let packet = StormSchema::decode(datagram).map_err(invalid)?;
    if usize::from(packet.length) != datagram.len() {
        return Err(invalid(format!("length {} for a {}-byte datagram", packet.length, datagram.len())));
    }
    Ok(StormPacket {
        checksum: packet.checksum,
        sent_count: packet.sent_count,
        received_count: packet.received_count,
        packet_class: packet.packet_class,
        command: packet.command,
        player_id: packet.player_id,
        resend: packet.resend,
        payload: packet.payload,
    })
}

/// Rebuild a Storm datagram (the length field is derived from the payload).
pub fn encode_storm(packet: &StormPacket) -> Vec<u8> {
    let length = u16::try_from(12 + packet.payload.len()).expect("Storm datagram over 64 KiB");
    let mut out = Vec::with_capacity(usize::from(length));
    for half in [packet.checksum, length, packet.sent_count, packet.received_count] {
        out.extend_from_slice(&half.to_le_bytes());
    }
    out.extend_from_slice(&[packet.packet_class, packet.command, packet.player_id, packet.resend]);
    out.extend_from_slice(&packet.payload);
    out
}
