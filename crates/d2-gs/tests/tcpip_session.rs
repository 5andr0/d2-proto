//! The open (TCP/IP) game session: byte vectors of its handshake, join, save transfer and control messages
//! (layouts in `spec/d2gs/tcpip_session.md`), and the client join over a loopback TCP connection.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use d2_gs::d2gs::{probe_open, GameLogon, Session};
use d2_gs::d2gs_compression::Codebook;
use d2_gs::d2gs_messages::{c2s, s2c, ClientMessage, ServerMessage};
use d2_gs::open_game::{self, ReturnAssembler, UploadAssembler};
use d2_gs::system_error::{code, system_error_key};

fn save(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 13 + 5) as u8).collect()
}

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits.chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

fn name16(name: &[u8]) -> Vec<u8> {
    let mut field = name.to_vec();
    field.resize(16, 0);
    field
}

#[test]
fn greeting_and_control_vectors() {
    // The greeting: 0xAF mode 1, two bytes, raw on the wire.
    assert_eq!(open_game::GREETING, [0xAF, 0x01]);
    assert_eq!(
        ServerMessage::decode(&open_game::GREETING).unwrap(),
        ServerMessage::CompressionInfo(s2c::CompressionInfo { mode: 1, data: vec![] })
    );
    assert_eq!(
        ServerMessage::decode(&open_game::GREETING_RAW).unwrap(),
        ServerMessage::CompressionInfo(s2c::CompressionInfo { mode: 0, data: vec![] })
    );
    // 0xB0: connection terminated, one byte.
    // 0xB0 belongs to the motion codec.
    assert_eq!(ServerMessage::decode(&[0xB0]).unwrap().encode(), [0xB0]);
    // 0xB4: the refusal code as a u32.
    let full = ServerMessage::SystemError(s2c::SystemError { error_code: code::GAME_FULL });
    assert_eq!(full.encode(), hex("b4 0f000000"));
    assert_eq!(ServerMessage::decode(&hex("b4 10000000")).unwrap(), ServerMessage::SystemError(s2c::SystemError { error_code: 16 }));
    assert_ne!(system_error_key(code::VERSION_MISMATCH, false), "strgamefailunknown");
    // The one-byte client requests.
    for (frame, message) in [
        (0x69, ClientMessage::EndGame(c2s::EndGame {})),
        (0x6A, ClientMessage::JoinList(c2s::JoinList {})),
        (0x6B, ClientMessage::JoinAct(c2s::JoinAct {})),
    ] {
        assert_eq!(message.encode(), [frame]);
        assert_eq!(ClientMessage::decode(&[frame]).unwrap(), message);
    }
}

#[test]
fn game_list_vectors() {
    // One entry (name, player count, game id), then the terminator: empty name, count 0, id 0xFFFF.
    let entry = s2c::GameListEntry { game_name: { let mut n = b"Open".to_vec(); n.resize(48, 0); n }, client_count: 2, game_id: 1 };
    let bytes = ServerMessage::GameListEntry(entry.clone()).encode();
    assert_eq!(bytes.len(), 53);
    assert_eq!(&bytes[..5], b"\xB2Open");
    assert_eq!(&bytes[49..], hex("0200 0100"));
    let end = [&[0xB2][..], &[0; 48], &hex("0000 ffff")].concat();
    assert_eq!(
        ServerMessage::decode(&end).unwrap(),
        ServerMessage::GameListEntry(s2c::GameListEntry { game_name: vec![0; 48], client_count: 0, game_id: 0xFFFF })
    );
    assert_eq!(ServerMessage::decode(&bytes).unwrap(), ServerMessage::GameListEntry(entry));
}

#[test]
fn join_request_vectors() {
    // 0x68 of an expansion Sorceress "Joiner" in an open game: hash 0, game id 1, version 0x0E.
    let expected = [
        hex("68 00000000 0100 01 0e000000 50cc5fed b619a591 00"),
        name16(b"Joiner"),
    ]
    .concat();
    let request = open_game::join_request(0, 1, true, 0, b"Joiner");
    let mut typed = request.clone();
    typed.client_name = name16(b"Joiner");
    assert_eq!(ClientMessage::JoinGame(typed.clone()).encode(), expected);
    assert_eq!(ClientMessage::decode(&expected).unwrap(), ClientMessage::JoinGame(typed));
    let logon = GameLogon { game_hash: 0, game_token: open_game::OPEN_GAME_ID, character_class: 1, locale: 0, character_name: "Joiner" };
    assert_eq!(logon.encode().unwrap().as_slice(), expected.as_slice());
    // A classic client's product constant.
    let classic = ClientMessage::JoinGame(open_game::join_request(0, 1, false, 0, &name16(b"Joiner"))).encode();
    assert_eq!(&classic[12..16], hex("d6ed8521"));

    // 0x67 (a host's own game create): 46 bytes; the type at 0x11, the class at 0x12, the arena flags at 0x27.
    let create = c2s::NewGame {
        game_name: name16(b"Open"),
        game_type: 2,
        class_id: 4,
        template: 0,
        difficulty: 1,
        client_name: name16(b"Host"),
        arena: 0,
        game_flags: 0x0010_0004,
        unused_2b: 0,
        unused_2c: 0,
        locale: 0,
    };
    let bytes = ClientMessage::NewGame(create.clone()).encode();
    assert_eq!(bytes.len(), 0x2E);
    assert_eq!((bytes[0x11], bytes[0x12], bytes[0x14]), (2, 4, 1));
    assert_eq!(&bytes[0x15..0x19], b"Host");
    assert_eq!(&bytes[0x27..0x2B], hex("04001000"));
    assert_eq!(ClientMessage::decode(&bytes).unwrap(), ClientMessage::NewGame(create));
}

#[test]
fn save_upload_vectors() {
    // A 300-byte save: one 255-byte part (262-byte frame), then the last 45 bytes; each carries the size.
    let bytes = save(300);
    let frames: Vec<Vec<u8>> =
        open_game::upload_parts(&bytes).unwrap().into_iter().map(|p| ClientMessage::SaveUpload(p).encode()).collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].len(), 262);
    assert_eq!(&frames[0][..6], hex("6c ff 2c010000"));
    assert_eq!(&frames[0][6..261], &bytes[..255]);
    assert_eq!(frames[0][261], 0, "the trailing byte");
    assert_eq!(frames[1].len(), 52);
    assert_eq!(&frames[1][..6], hex("6c 2d 2c010000"));
    let mut server = UploadAssembler::new();
    for frame in &frames {
        let ClientMessage::SaveUpload(part) = ClientMessage::decode(frame).unwrap() else { panic!("0x6C") };
        server.push(&part).unwrap();
    }
    assert_eq!(server.save(), Some(bytes.as_slice()));

    // A multiple of 255 ends with an empty 7-byte part.
    let frames: Vec<Vec<u8>> =
        open_game::upload_parts(&save(255)).unwrap().into_iter().map(|p| ClientMessage::SaveUpload(p).encode()).collect();
    assert_eq!(frames[1], hex("6c 00 ff000000 00"));
    assert!(matches!(ClientMessage::decode(&frames[1]).unwrap(), ClientMessage::SaveUpload(p) if p.data.is_empty()));
}

#[test]
fn save_return_vectors() {
    // The server's 0xB3 parts: up to 255 bytes after a 7-byte head (size, first-part flag, whole size).
    let bytes = save(300);
    let frames: Vec<Vec<u8>> = open_game::return_parts(&bytes).into_iter().map(|p| ServerMessage::SavePart(p).encode()).collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(&frames[0][..7], hex("b3 ff 01 2c010000"));
    assert_eq!(frames[0].len(), 262);
    assert_eq!(&frames[1][..7], hex("b3 2d 00 2c010000"));
    assert_eq!(frames[1].len(), 52);
    let mut client = ReturnAssembler::new();
    let mut joined = None;
    for frame in &frames {
        let ServerMessage::SavePart(part) = ServerMessage::decode(frame).unwrap() else { panic!("0xB3") };
        joined = client.push(&part).unwrap();
    }
    assert_eq!(joined.as_deref(), Some(bytes.as_slice()));
}

/// A one-connection open-game server: the greeting, then `script` with the accepted stream.
fn serve(script: impl FnOnce(TcpStream) + Send + 'static) -> (SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        stream.write_all(&open_game::GREETING).unwrap();
        script(stream);
    });
    (address, handle)
}

fn read_frame(stream: &mut TcpStream, len: usize) -> Vec<u8> {
    let mut frame = vec![0; len];
    stream.read_exact(&mut frame).unwrap();
    frame
}

#[test]
fn open_join_over_tcp() {
    let character = save(600);
    let logon = GameLogon { game_hash: 0, game_token: open_game::OPEN_GAME_ID, character_class: 1, locale: 0, character_name: "Joiner" };
    let request = logon.encode().unwrap().to_vec();
    let expected_parts: Vec<Vec<u8>> =
        open_game::upload_parts(&character).unwrap().into_iter().map(|p| ClientMessage::SaveUpload(p).encode()).collect();
    let (address, server) = {
        let character = character.clone();
        serve(move |mut stream| {
            assert_eq!(read_frame(&mut stream, 37), request);
            let mut upload = UploadAssembler::new();
            for expected in &expected_parts {
                let frame = read_frame(&mut stream, expected.len());
                assert_eq!(&frame, expected);
                let ClientMessage::SaveUpload(part) = ClientMessage::decode(&frame).unwrap() else { panic!("0x6C") };
                upload.push(&part).unwrap();
            }
            assert_eq!(upload.save(), Some(character.as_slice()));
            // Game flags (Nightmare, expansion), the loading state and the load success, compressed.
            let flags = ServerMessage::GameFlags(s2c::GameFlags { difficulty: 1, arena_flags: 0x0010_0004, expansion: 1, ladder: 0 });
            let packets = [flags.encode(), vec![0x00], vec![0x02]].concat();
            stream.write_all(&Codebook::default().deflate_frame(&packets).unwrap()).unwrap();
            assert_eq!(read_frame(&mut stream, 1), [0x6B]);
        })
    };
    let session = Session::connect_open(address, &logon, &character, Duration::from_secs(10)).unwrap();
    assert!(session.is_compressed());
    assert_eq!((session.flags.difficulty, session.flags.flags, session.flags.expansion), (1, 0x0010_0004, true));
    server.join().unwrap();
}

#[test]
fn open_join_refusal_names_the_code() {
    let (address, server) = serve(|mut stream| {
        read_frame(&mut stream, 37);
        let refusal = ServerMessage::SystemError(s2c::SystemError { error_code: code::VERSION_MISMATCH }).encode();
        stream.write_all(&Codebook::default().deflate_frame(&refusal).unwrap()).unwrap();
        let _ = stream.read(&mut [0; 64]);
    });
    let logon = GameLogon { game_hash: 0, game_token: open_game::OPEN_GAME_ID, character_class: 0, locale: 0, character_name: "Late" };
    let error = Session::connect_open(address, &logon, &save(10), Duration::from_secs(10)).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    assert!(error.to_string().contains("code 16"), "{error}");
    server.join().unwrap();
}

#[test]
fn probe_reads_the_greeting() {
    let (address, server) = serve(|mut stream| {
        // The menu's probe closes without sending anything.
        assert_eq!(stream.read(&mut [0; 8]).unwrap(), 0);
    });
    probe_open(address, Duration::from_secs(10)).unwrap();
    server.join().unwrap();
}

#[test]
fn probe_reports_a_terminated_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(&[0xB0]).unwrap();
    });
    let error = probe_open(address, Duration::from_secs(10)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionRefused);
    server.join().unwrap();
}

#[test]
fn native_realm_negotiates_before_ticket_then_joins_without_an_upload() {
    use d2_gs::d2gs::WorldEvent;
    use d2_gs::d2r::{self, Event, Profile, TerrorZone};
    let timeout = Duration::from_secs(5);
    let zone = Event::TerrorZone(TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: vec![] });
    for build in [93847, 95032] {
        let profile = Profile::new(build, d2r::ALL_CAPABILITIES);
        let event = zone.encode().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            d2r::negotiate_server(&mut stream, profile).unwrap();
            stream.write_all(&open_game::GREETING).unwrap();
            let login = read_frame(&mut stream, 37);
            assert_eq!(&login[..8], &[0x68, 0x78, 0x56, 0x34, 0x12, 0x34, 0x12, 7]);
            assert_eq!(&login[21..], name16(b"NativeHero"));
            let flags = ServerMessage::GameFlags(s2c::GameFlags {
                difficulty: 1, arena_flags: 4, expansion: 1, ladder: 0,
            });
            let codec = Codebook::default();
            let bootstrap = [flags.encode(), vec![0x00, 0x02]].concat();
            stream.write_all(&codec.deflate_frame(&bootstrap).unwrap()).unwrap();
            assert_eq!(read_frame(&mut stream, 1), [0x6B]);
            stream.write_all(&codec.deflate_frame(&event).unwrap()).unwrap();
        });
        let logon = GameLogon {
            game_hash: 0x12345678, game_token: 0x1234, character_class: 7, locale: 0, character_name: "NativeHero",
        };
        let partial = Profile::new(build, d2r::REQUIRED_CAPABILITIES);
        assert!(matches!(Session::connect_realm_d2r(address, &logon, timeout, partial),
            Err(error) if error.kind() == ErrorKind::InvalidInput));
        let mut session = Session::connect_realm_d2r(address, &logon, timeout, profile).unwrap();
        assert_eq!(session.d2r_profile(), Some(profile));
        let mut packet = vec![];
        assert_eq!(session.next_world_frame(&mut packet).unwrap(), Some(WorldEvent::Other(0xe0)));
        assert_eq!(Event::decode(&packet).unwrap(), zone);
        server.join().unwrap();
    }
}

#[test]
fn native_open_negotiates_before_login_then_reads_profile_events() {
    use d2_gs::d2gs::WorldEvent;
    use d2_gs::d2r::{self, Event, Profile, TerrorZone, WarlockState};
    let profile = Profile::new(95032, d2r::ALL_CAPABILITIES);
    let character = save(255 * 40);
    let parts = open_game::upload_parts_d2r(&character).unwrap();
    let expected = [
        Event::TerrorZone(TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: vec![] }),
        Event::WarlockState(WarlockState { owner_id: 5, minions: vec![] }),
        Event::WarlockSkillSuccess { owner_id: 5, skill_id: 382, serial: 1, target_id: 19 },
        Event::MonsterStatus { unit_id: 19, level: 91, immunities: 0x14 },
        Event::HirelingSpeeds { unit_id: 23, attack_speed: 142, cast_speed: 127 },
    ];
    let changed = Event::MonsterStatus { unit_id: 19, level: 91, immunities: 0 };
    let mut frames = expected.iter().flat_map(|x| x.encode().unwrap()).collect::<Vec<_>>();
    frames.extend(changed.encode().unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let timeout = Duration::from_secs(5);
    let server = thread::spawn(move || {
        for probe in [true, false] {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            d2r::negotiate_server(&mut stream, profile).unwrap();
            stream.write_all(&open_game::GREETING).unwrap();
            if probe {
                assert_eq!(stream.read(&mut [0]).unwrap(), 0);
                continue;
            }
            let login = read_frame(&mut stream, 37);
            assert_eq!(login[7], 7);
            assert_eq!(&login[21..], name16("Äther".as_bytes()));
            for part in parts.iter().cloned() {
                let frame = ClientMessage::SaveUpload(part).encode();
                assert_eq!(read_frame(&mut stream, frame.len()), frame);
            }
            let flags = ServerMessage::GameFlags(s2c::GameFlags {
                difficulty: 0, arena_flags: 4, expansion: 1, ladder: 0,
            });
            let bootstrap = [flags.encode(), vec![0x00, 0x02]].concat();
            let codec = Codebook::default();
            stream.write_all(&codec.deflate_frame(&bootstrap).unwrap()).unwrap();
            assert_eq!(read_frame(&mut stream, 1), [0x6B]);
            for bytes in [&frames[..3], &frames[3..]] {
                stream.write_all(&codec.deflate_frame(bytes).unwrap()).unwrap();
            }
        }
    });
    let logon = GameLogon { game_hash: 0, game_token: open_game::OPEN_GAME_ID, character_class: 7, locale: 0, character_name: "Äther" };
    assert!(logon.encode().is_err());
    d2_gs::d2gs::probe_open_d2r(address, timeout, profile).unwrap();
    let mut session = Session::connect_open_d2r(address, &logon, &character, timeout, profile).unwrap();
    assert_eq!(session.d2r_profile(), Some(profile));
    let mut packet = vec![];
    for event in expected {
        let opcode = event.encode().unwrap()[0];
        assert_eq!(session.next_world_frame(&mut packet).unwrap(), Some(WorldEvent::Other(opcode)));
        assert_eq!(Event::decode(&packet).unwrap(), event);
    }
    // Both status events share a compressed frame, so polling needs no new socket data.
    assert!(session.world_event_buffered());
    assert_eq!(session.try_next_world_frame(&mut packet).unwrap(), Some(WorldEvent::Other(0xe3)));
    assert_eq!(Event::decode(&packet).unwrap(), changed);
    assert_eq!(session.d2r_profile(), Some(profile));
    server.join().unwrap();
}

#[test]
fn native_mismatches_never_transmit_character_data() {
    use d2_gs::d2r::{self, Profile};
    let profile = Profile::new(95032, d2r::ALL_CAPABILITIES);
    let logon = GameLogon { game_hash: 0, game_token: open_game::OPEN_GAME_ID, character_class: 1, locale: 0, character_name: "Example" };
    let (address, server) = serve(|mut stream| {
        let mut captured = vec![];
        let _ = stream.read_to_end(&mut captured);
        assert!(captured.is_empty());
    });
    let session = Session::connect_open_d2r(address, &logon, &save(567), Duration::from_secs(3), profile);
    assert_eq!(session.err().unwrap().kind(), ErrorKind::InvalidData);
    server.join().unwrap();
}
