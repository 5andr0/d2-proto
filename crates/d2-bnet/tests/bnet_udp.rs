//! Battle.net UDP datagrams: sample captures (as published with PvPGN; wire data) decode to their fields and
//! re-encode byte for byte; PKT_STORM frames round-trip with a derived length.

use d2_bnet::udp::*;

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn pvpgn_samples_decode_and_round_trip() {
    let cases = [
        ("05000000 74656e62", UdpMessage::ServerPing { udp_code: u32::from_le_bytes(*b"tenb") }),
        ("07000000 49411900", UdpMessage::KeepAlive { tick_count: 0x0019_4149 }),
        ("07000000 11601d00", UdpMessage::KeepAlive { tick_count: 0x001D_6011 }),
        ("08000000 75eca028", UdpMessage::ConnTest { server_token: 0x28A0_EC75 }),
        ("09000000 7a1107ed 9ddf0100", UdpMessage::ConnTest2 { server_token: 0xED07_117A, udp_token: 0x0001_DF9D }),
        ("03000000 00000000", UdpMessage::ClientReq { code: 0 }),
    ];
    for (bytes, expected) in cases {
        let datagram = hex(bytes);
        let message = decode_udp(&datagram).unwrap();
        assert_eq!(message, expected, "{bytes}");
        assert_eq!(encode_udp(&message), datagram, "{bytes}");
    }
}

#[test]
fn unknown_ids_and_wrong_sizes_stay_raw() {
    for bytes in ["0a000000 01020304", "09000000 7a1107ed", "05000000 74656e62 00", "07000000"] {
        let datagram = hex(bytes);
        let message = decode_udp(&datagram).unwrap();
        assert!(matches!(message, UdpMessage::Other { .. }), "{bytes}: {message:?}");
        assert_eq!(encode_udp(&message), datagram, "{bytes}");
    }
    assert!(decode_udp(&[5, 0, 0]).is_err(), "no message id");
}

#[test]
fn storm_packets_round_trip() {
    let packet = StormPacket {
        checksum: 0xBEEF,
        sent_count: 3,
        received_count: 2,
        packet_class: 0,
        command: 0x07,
        player_id: 0xFF,
        resend: 0,
        payload: vec![1, 2, 3, 4, 5],
    };
    let datagram = encode_storm(&packet);
    assert_eq!(datagram[..4], [0xEF, 0xBE, 17, 0]);
    assert_eq!(decode_storm(&datagram).unwrap(), packet);
    let empty = StormPacket { payload: Vec::new(), ..packet };
    assert_eq!(decode_storm(&encode_storm(&empty)).unwrap(), empty);
    let mut bad = datagram.clone();
    bad[2] = 16;
    assert!(decode_storm(&bad).is_err(), "length field must match");
    assert!(decode_storm(&datagram[..11]).is_err(), "shorter than the header");
}
