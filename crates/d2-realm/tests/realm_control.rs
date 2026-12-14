//! Realm control channels: a recorded realmd realm <-> game server exchange decodes field by field and re-encodes
//! byte for byte; hand-built PvPGN frames cover the other dialect and the D2DBS and bnetd channels (layouts from
//! the PvPGN headers).

use d2_realm::control::*;

const LIVE: &str = include_str!("fixtures/realm_control_live.txt");

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn rows() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    LIVE.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let mut it = l.split_whitespace();
            (it.next().unwrap(), it.next().unwrap(), hex(it.next().unwrap()))
        })
        .collect()
}

fn packet(type_: u16, seqno: u32, body: &[u8]) -> Vec<u8> {
    let mut out = ((8 + body.len()) as u16).to_le_bytes().to_vec();
    out.extend_from_slice(&type_.to_le_bytes());
    out.extend_from_slice(&seqno.to_le_bytes());
    out.extend_from_slice(body);
    out
}

#[test]
fn realmd_control_channel_decodes_typed_and_round_trips() {
    let rows = rows();
    assert_eq!(rows.len(), 19);
    let mut seen = Vec::new();
    for (kind, family, frame) in &rows {
        match *kind {
            "to_gs" | "from_gs" => {
                let from_d2cs = *kind == "to_gs";
                let decoded = decode_gs_control(frame, from_d2cs, Dialect::Realmd).unwrap();
                assert_eq!(&encode_gs_control(&decoded), frame, "{family} {decoded:?}");
                assert!(!matches!(decoded.body, GsControl::Other { .. }), "untyped {family} {decoded:?}");
                seen.push(decoded);
            }
            "troute" => {
                let route = decode_token_route(frame).unwrap();
                assert_eq!(route, TokenRoute { ip: [172, 19, 0, 7], port: 4000, gameid: 0x753C });
                assert_eq!(&encode_token_route(&route), frame);
            }
            "gs" => {
                let record = decode_gs_record(frame).unwrap();
                assert_eq!(&encode_gs_record(&record), frame);
                assert_eq!(record.ip[..3], [172, 19, 0]);
                assert_eq!((record.game_port, record.maxgame), (4000, 1));
                assert!(record.live <= 1 && record.full <= 1);
                assert_eq!(record.label("v").as_deref(), Some("1.14d"));
            }
            other => panic!("kind {other}"),
        }
    }
    // The create request: classic flags, the game name, the masked password, an empty description.
    let GsControl::CreateGameReq { ladder, expansion, difficulty, hardcore, tail } = &seen[0].body else {
        panic!("{:?}", seen[0])
    };
    assert_eq!((seen[0].packet_type, seen[0].seqno), (0x20, 0x7DE9_0099));
    assert_eq!((*ladder, *expansion, *difficulty, *hardcore), (0, 1, 0, 0));
    assert_eq!((tail.text(0).as_str(), tail.items[1].len(), tail.text(2).as_str()), ("rlm-6c12dc5f0d", 14, ""));
    assert!(tail.terminated);
    assert_eq!(seen[1].body, GsControl::GameReply { result: 0, gameid: 0x753C });
    assert_eq!(seen[1].seqno, seen[0].seqno, "the reply carries the request's seqno");
    let GsControl::JoinGameReq { gameid, token, tail } = &seen[2].body else { panic!("{:?}", seen[2]) };
    assert_eq!((*gameid, *token), (0x753C, 0x753C));
    assert_eq!((tail.text(0).as_str(), tail.items.len(), tail.text(2).as_str()), ("CapFrailjmvvhv", 3, ""));
    let players: Vec<_> = seen
        .iter()
        .filter_map(|p| match &p.body {
            GsControl::UpdateGameInfo { flag: 0, gameid: 0x753C, players: Some(n), .. } => Some(*n),
            _ => None,
        })
        .collect();
    assert_eq!(players, [1, 0, 1, 0], "enter, leave, re-enter, leave");
    assert_eq!(seen.last().unwrap().body, GsControl::CloseGame { reserved: Some(0), gameid: 0x753C });
}

#[test]
fn pvpgn_dialect_d2cs_d2gs_frames_round_trip() {
    // PvPGN 0x22 has no player count and 0x23 no reserved word; 0x24 does not exist there.
    let mut update = Vec::new();
    for w in [1u32, 7, 12, 3] {
        update.extend_from_slice(&w.to_le_bytes());
    }
    update.extend_from_slice(b"Hero\0");
    let frames = [
        (packet(0x22, 5, &update), false),
        (packet(0x23, 6, &7u32.to_le_bytes()), false),
        (packet(0x13, 9, &[]), true),
        (packet(0x14, 1, &[2, 0, 0, 0, 30, 0, 0, 0]), true),
        (packet(0x10, 2, &[1, 0, 0, 0, 0, 0, 0, 0, b'R', 0, b'k', 0]), true),
        (packet(0x24, 3, &[0; 14]), false),
    ];
    let decoded: Vec<_> = frames
        .iter()
        .map(|(f, from_d2cs)| {
            let d = decode_gs_control(f, *from_d2cs, Dialect::Pvpgn).unwrap();
            assert_eq!(&encode_gs_control(&d), f, "{d:?}");
            d.body
        })
        .collect();
    let GsControl::UpdateGameInfo { flag: 1, gameid: 7, players: None, charlevel: 12, charclass: 3, tail } = &decoded[0]
    else {
        panic!("{:?}", decoded[0])
    };
    assert_eq!(tail.text(0), "Hero");
    assert_eq!(decoded[1], GsControl::CloseGame { reserved: None, gameid: 7 });
    assert_eq!(decoded[2], GsControl::Echo);
    assert_eq!(decoded[3], GsControl::Control { cmd: 2, value: 30 });
    assert!(matches!(&decoded[4], GsControl::AuthReq { sessionnum: 1, signlen: 0, tail } if tail.items.len() == 2));
    assert!(matches!(decoded[5], GsControl::Other { .. }), "0x24 is realmd only");
    // An unterminated last string and a short body still round-trip, the latter as Other.
    for (frame, from_d2cs) in
        [(packet(0x21, 4, &[1, 0, 0, 0, 2, 0, 0, 0, b'a', 0, b'b']), true), (packet(0x20, 4, &[1, 0]), false)]
    {
        let d = decode_gs_control(&frame, from_d2cs, Dialect::Pvpgn).unwrap();
        assert_eq!(encode_gs_control(&d), frame, "{d:?}");
    }
    assert!(decode_gs_control(&packet(0x12, 0, &[0; 8])[..12], true, Dialect::Pvpgn).is_err(), "size mismatch");
    assert_eq!(frame_length(&[0x10, 0x00, 0x22]), Some(16));
}

#[test]
fn d2dbs_and_bnetd_frames_round_trip() {
    let mut save = vec![1, 0, 3, 0];
    save.extend_from_slice(b"acct\0Hero\0");
    save.extend_from_slice(&[0x55, 0xAA, 0x01]);
    let mut get_reply = Vec::new();
    for w in [0u32, 1_700_000_000, 1] {
        get_reply.extend_from_slice(&w.to_le_bytes());
    }
    get_reply.extend_from_slice(&[1, 0, 2, 0]);
    get_reply.extend_from_slice(b"Hero\0\x01\x02");
    let dbs = [
        (packet(0x30, 1, &save), true),
        (packet(0x31, 2, b"\x01\x00acct\0Hero\0"), true),
        (packet(0x33, 3, b"\x01\x00\x00\x00Hero\0Realm\0"), true),
        (packet(0x30, 1, b"\x00\x00\x00\x00\x01\x00Hero\0"), false),
        (packet(0x31, 2, &get_reply), false),
        (packet(0x34, 4, &[]), false),
    ];
    for (frame, from_d2gs) in &dbs {
        let d = decode_dbs_control(frame, *from_d2gs).unwrap();
        assert_eq!(&encode_dbs_control(&d), frame, "{d:?}");
        assert!(!matches!(d.body, DbsControl::Other { .. }), "{d:?}");
    }
    let d = decode_dbs_control(&dbs[0].0, true).unwrap();
    assert_eq!(
        d.body,
        DbsControl::SaveDataRequest {
            datatype: 1,
            account_name: b"acct".to_vec(),
            char_name: b"Hero".to_vec(),
            data: vec![0x55, 0xAA, 0x01]
        }
    );

    let mut login = Vec::new();
    for w in [9u32, 10, 11] {
        login.extend_from_slice(&w.to_le_bytes());
    }
    login.extend_from_slice(&[0x11; 20]);
    login.extend_from_slice(b"acct\0");
    let bnetd = [
        (packet(0x01, 0, &5u32.to_le_bytes()), false),
        (packet(0x10, 1, &0u32.to_le_bytes()), false),
        (packet(0x12, 2, b"game\0"), false),
        (packet(0x02, 0, b"\x0c\x00\x00\x00Realm\0"), true),
        (packet(0x10, 1, &login), true),
        (packet(0x11, 2, b"\x07\x00\x00\x00Hero\0\x84\x80\xff"), true),
        (packet(0x12, 2, b"\x01game\0"), true),
    ];
    for (frame, from_d2cs) in &bnetd {
        let d = decode_bnetd_control(frame, *from_d2cs).unwrap();
        assert_eq!(&encode_bnetd_control(&d), frame, "{d:?}");
        assert!(!matches!(d.body, BnetdControl::Other { .. }), "{d:?}");
    }
    let d = decode_bnetd_control(&bnetd[5].0, true).unwrap();
    assert!(matches!(&d.body, BnetdControl::CharLoginReq { portrait, portrait_terminated: false, .. }
        if portrait == &[0x84, 0x80, 0xFF]));
    assert_eq!((D2GS_TO_D2CS_CLASS, D2CS_TO_BNETD_CLASS, D2GS_TO_D2DBS_CLASS), (0x64, 0x65, 0x65));
}
