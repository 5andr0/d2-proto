//! The realm session state machine against a scripted loopback realm that answers like
//! realmd: BNCS and MCP behind protocol byte 0x01 on one port.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use d2_bnet::bncs_client::{self as bc, BncsClient};
use d2_bnet::bncs_server::{self as bs, BncsServer};
use d2_bnet::frame::{bncs_frame, mcp_frame, split_bncs, split_mcp};
use d2_bnet::hash;
use d2_bnet::mcp_client::{self as mc, McpClient};
use d2_bnet::mcp_server::{self as ms, McpServer};
use d2_bnet::session::{BncsSession, BncsState, CharacterAct, Config, McpSession, McpState, NewGame, RealmError, RealmTicket};
use d2_bnet::wire::{Body, CBytes, Ipv4, PortBe, Rest};

const ST: u32 = 0x5eed_0001;
const CHALLENGE: &[u8] = b"AQIDBHJlc3Q=";
const PASSWORD: &str = "Loopback-Only";
const GAME_HASH: u32 = 0x0bad_cafe;

struct Peer {
    stream: TcpStream,
    buffer: Vec<u8>,
    mcp: bool,
}

impl Peer {
    fn fill(&mut self) -> bool {
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) | Err(_) => false,
            Ok(n) => {
                self.buffer.extend_from_slice(&chunk[..n]);
                true
            }
        }
    }

    /// The next client frame, or `None` when the client hung up.
    fn next(&mut self) -> Option<(u8, Vec<u8>)> {
        loop {
            let frame = if self.mcp { split_mcp(&self.buffer).unwrap() } else { split_bncs(&self.buffer).unwrap() };
            if let Some(frame) = frame {
                let out = (frame.id, frame.body.to_vec());
                let size = frame.size;
                self.buffer.drain(..size);
                return Some(out);
            }
            if !self.fill() {
                return None;
            }
        }
    }

    fn bncs(&mut self) -> BncsClient {
        let (id, body) = self.next().expect("client frame");
        BncsClient::decode(id, &body).unwrap()
    }

    fn mcp(&mut self) -> McpClient {
        let (id, body) = self.next().expect("client frame");
        McpClient::decode(id, &body).unwrap()
    }

    fn send_bncs(&mut self, message: BncsServer) {
        let bytes = bncs_frame(message.id(), &message.encode_body().unwrap()).unwrap();
        self.stream.write_all(&bytes).unwrap();
    }

    fn send_mcp(&mut self, message: McpServer) {
        let bytes = mcp_frame(message.id(), &message.encode_body().unwrap()).unwrap();
        self.stream.write_all(&bytes).unwrap();
    }
}

fn event(event_id: u32, username: &str, text: &[u8]) -> BncsServer {
    bs::ChatEvent {
        event_id,
        flags: 0,
        ping: 0,
        ip_address: 0,
        account_number: 0xbaad_f00d,
        registration_authority: 0xbaad_f00d,
        username: username.into(),
        text: CBytes(text.to_vec()),
    }
    .into()
}

fn sorceress_blob() -> Vec<u8> {
    [&[0x81u8, 0x80][..], &[0xff; 11], &[2], &[0xff; 11], &[42], &[0xa0, 0x80], &[0x80, 0x80], &[0xff; 3]].concat()
}

/// Plays the BNCS side; returns what the client sent, for the checks after the run.
fn serve_bncs(mut peer: Peer, mcp_port: u16) -> Vec<String> {
    let mut log = Vec::new();
    let BncsClient::AuthInfo(info) = peer.bncs() else { panic!("expected SID_AUTH_INFO") };
    assert_eq!((info.platform, info.product, info.version_byte), (bc::PLATFORM_IX86, bc::PRODUCT_D2XP, 14));
    // A ping before the challenge: the session must echo it while it waits.
    peer.send_bncs(bs::Ping { cookie: 0x7777_0001 }.into());
    peer.send_bncs(
        bs::AuthInfo {
            logon_type: 0,
            server_token: ST,
            udp_value: 0,
            mpq_filetime: 0,
            mpq_filename: "ver-IX86-1.mpq".into(),
            value_string: CBytes(CHALLENGE.to_vec()),
            signature: Rest(vec![]),
        }
        .into(),
    );
    let BncsClient::Ping(ping) = peer.bncs() else { panic!("expected the ping echo") };
    assert_eq!(ping.cookie, 0x7777_0001);
    // realmd echoes every SID_PING, the client's echo too; the session must not answer it.
    peer.send_bncs(bs::Ping { cookie: ping.cookie }.into());
    let BncsClient::AuthCheck(check) = peer.bncs() else { panic!("expected SID_AUTH_CHECK") };
    let answer = hash::modern_check_revision(CHALLENGE, hash::CLASSIC_VERSION).unwrap();
    assert_eq!(check.exe_hash.to_le_bytes(), answer[..4]);
    assert_eq!(check.exe_info.0, answer[4..]);
    assert!(check.keys.is_empty());
    let ct = check.client_token;
    peer.send_bncs(bs::AuthCheck { result: 0, info: String::new() }.into());

    let mut created: Option<[u8; 20]> = None;
    let mut location = String::new();
    while let Some((id, body)) = peer.next() {
        let message = BncsClient::decode(id, &body).unwrap();
        log.push(message.name().to_string());
        match message {
            BncsClient::CreateAccount2(m) => {
                assert_eq!(m.account, "loopacc");
                created = Some(m.password_hash);
                peer.send_bncs(bs::CreateAccount2 { status: 0, suggestion: None }.into());
            }
            BncsClient::LogonResponse2(m) => {
                assert_eq!((m.client_token, m.server_token), (ct, ST));
                let ok = created.is_some_and(|h| hash::password_proof(ct, ST, &h) == m.password_proof);
                peer.send_bncs(bs::LogonResponse2 { status: if ok { 0 } else { 2 }, info: None }.into());
            }
            BncsClient::QueryRealms2(_) => peer.send_bncs(
                bs::QueryRealms2 { unknown: 0, realms: vec![bs::Realm { unknown: 1, title: "Loop D2".into(), description: "loopback".into() }] }.into(),
            ),
            BncsClient::LogonRealmEx(m) => {
                assert_eq!(m.realm_title, "Loop D2");
                assert_eq!(m.realm_password_hash, hash::realm_password_proof(ct, ST));
                peer.send_bncs(
                    bs::LogonRealmEx {
                        mcp_cookie: m.client_token,
                        mcp_status: 0,
                        ticket: Some(bs::RealmTicket {
                            chunk1: [42, 0],
                            ip_address: Ipv4([127, 0, 0, 1]),
                            port: PortBe(mcp_port),
                            port_padding: 0,
                            chunk2: [0; 12],
                            unique_name: "loopacc".into(),
                        }),
                    }
                    .into(),
                );
            }
            BncsClient::EnterChat(m) => {
                assert_eq!(m.username, "Wire");
                peer.send_bncs(
                    bs::EnterChat { unique_name: "Wire*loopacc".into(), statstring: m.statstring.clone(), account: "loopacc".into() }.into(),
                );
            }
            BncsClient::GetChannelList(_) => peer.send_bncs(bs::ChannelList { channels: vec!["Diablo II USA-1".into()] }.into()),
            BncsClient::JoinChannel(m) => {
                assert_eq!(m.channel, "Diablo II USA-1");
                peer.send_bncs(event(bs::chat_event::CHANNEL, "Wire*loopacc", b"Diablo II USA-1"));
                peer.send_bncs(event(bs::chat_event::SHOW_USER, "Wire*loopacc", b"PX2D"));
            }
            BncsClient::ChatCommand(m) => {
                if let Some(rest) = m.text.strip_prefix("/w ") {
                    let (to, text) = rest.split_once(' ').unwrap();
                    peer.send_bncs(event(bs::chat_event::WHISPER_SENT, to, text.as_bytes()));
                } else {
                    peer.send_bncs(event(bs::chat_event::TALK, "Wire*loopacc", m.text.as_bytes()));
                }
            }
            BncsClient::NewsInfo(_) => peer.send_bncs(
                bs::NewsInfo { entries: vec![bs::NewsEntry { timestamp: 0, text: "loop news".into() }], ..Default::default() }.into(),
            ),
            BncsClient::WriteUserData(m) => {
                assert_eq!(m.accounts, ["loopacc"]);
                assert_eq!(m.keys, ["profile\\location"]);
                let [value]: [String; 1] = m.values.try_into().expect("one Location");
                if value != "ignored by fixture" {
                    location = value;
                }
            }
            BncsClient::ReadUserData(m) => {
                assert_eq!(m.keys, ["profile\\location"]);
                let id = m.request_id;
                let reply = |request_id, values: Vec<String>| {
                    bs::ReadUserData {
                        num_accounts: u32::from(!values.is_empty()),
                        num_keys: values.len() as u32,
                        request_id,
                        values,
                    }.into()
                };
                match m.accounts.as_slice() {
                    [account] if account == "OtherAcct" => {
                        peer.send_bncs(reply(id - 1, vec!["wrong request".into()]));
                        peer.send_bncs(bs::Ping { cookie: 0x7777_0026 }.into());
                        peer.send_bncs(event(bs::chat_event::TALK, "OtherHero*OtherAcct", b"still routing chat"));
                        peer.send_bncs(reply(id, vec!["Elsewhere".into()]));
                        peer.send_bncs(reply(id, vec!["late duplicate".into()]));
                    }
                    [account] if account == "Unavailable" => peer.send_bncs(reply(id, vec![])),
                    [account] if account == "WrongShape" => peer.send_bncs(reply(id, vec![String::new(); 2])),
                    [account] if account == "WrongIdOnly" => peer.send_bncs(reply(id - 1, vec![String::new()])),
                    [account] if account.eq_ignore_ascii_case("loopacc") => peer.send_bncs(reply(id, vec![location.clone()])),
                    _ => panic!("read targeted an unexpected account"),
                }
            }
            BncsClient::Ping(ping) => peer.send_bncs(bs::Ping { cookie: ping.cookie }.into()),
            BncsClient::NotifyJoin(_) | BncsClient::LeaveGame(_) | BncsClient::LeaveChat(_) => {}
            other => panic!("unexpected {}", other.name()),
        }
    }
    log
}

#[test]
fn profile_read_and_owned_location_save_use_correlated_readback() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut selector = [0];
        stream.read_exact(&mut selector).unwrap();
        assert_eq!(selector, [1]);
        serve_bncs(Peer { stream, buffer: Vec::new(), mcp: false }, address.port())
    });

    let mut config = Config::new(address);
    config.timeout = Duration::from_secs(1);
    let mut bncs = BncsSession::connect(config).unwrap();
    assert!(matches!(bncs.save_profile_location(1, "signed out"), Err(RealmError::State { step: "profile write", .. })));
    bncs.create_account("loopacc", PASSWORD).unwrap();
    bncs.logon("loopacc", PASSWORD).unwrap();
    bncs.enter_chat("Wire", b"PX2D").unwrap();

    assert_eq!(bncs.read_profile_location(2, "OtherAcct").unwrap().as_deref(), Some("Elsewhere"));
    let events = bncs.poll_events(Duration::from_millis(50)).unwrap();
    assert!(events.iter().any(|e| e.username == "OtherHero*OtherAcct"));
    assert_eq!(bncs.read_profile_location(3, "Unavailable").unwrap(), None);
    assert!(matches!(bncs.read_profile_location(4, "WrongShape"), Err(RealmError::Protocol(_))));
    assert!(matches!(bncs.read_profile_location(5, "WrongIdOnly"), Err(RealmError::Timeout { step: "profile read" })));
    assert_eq!(bncs.read_profile_location(6, "LOOPACC").unwrap().as_deref(), Some(""));

    assert!(bncs.save_profile_location(7, &"é".repeat(33)).is_err());
    assert!(bncs.save_profile_location(8, "one\ntwo").is_err());
    bncs.save_profile_location(9, "Offline place").unwrap();
    assert!(matches!(bncs.save_profile_location(10, "ignored by fixture"), Err(RealmError::Protocol(_))));
    bncs.leave_chat().unwrap();
    bncs.enter_chat("Wire", b"PX2D").unwrap();
    assert_eq!(bncs.read_profile_location(11, "loopacc").unwrap().as_deref(), Some("Offline place"));
    bncs.save_profile_location(12, "").unwrap();
    drop(bncs);
    let messages = server.join().unwrap();
    assert!(messages.iter().any(|m| m == "Ping"), "the profile wait still answers pings");
    assert_eq!(messages.iter().filter(|m| m.as_str() == "WriteUserData").count(), 3);
}

fn serve_mcp(mut peer: Peer) -> Vec<String> {
    let mut log = Vec::new();
    let McpClient::Startup(startup) = peer.mcp() else { panic!("expected MCP_STARTUP") };
    assert_eq!(startup.chunk1, [42, 0]);
    assert_eq!(startup.unique_name.as_deref(), Some("loopacc"));
    peer.send_mcp(ms::Startup { result: 0 }.into());
    let mut characters: Vec<String> = Vec::new();
    let mut delayed_join = None;
    while let Some((id, body)) = peer.next() {
        let message = McpClient::decode(id, &body).unwrap();
        log.push(message.name().to_string());
        match message {
            McpClient::CharList2(m) => peer.send_mcp(
                ms::CharList2 {
                    requested: m.requested as u16,
                    total: characters.len() as u32,
                    // At most the requested count, the account total beside it
                    characters: characters
                        .iter()
                        .take(m.requested as usize)
                        .map(|name| ms::Character2 { expiration: 0xffff_ffff, name: name.clone(), statstring: CBytes(sorceress_blob()) })
                        .collect(),
                }
                .into(),
            ),
            McpClient::CharCreate(m) => {
                let exists = characters.contains(&m.name);
                if !exists {
                    characters.push(m.name);
                }
                peer.send_mcp(ms::CharCreate { result: if exists { ms::result::CHAR_EXISTS } else { 0 } }.into());
            }
            McpClient::CharLogon(m) => {
                let result = if characters.contains(&m.name) { 0 } else { ms::result::CHAR_NOT_FOUND };
                peer.send_mcp(ms::CharLogon { result }.into());
            }
            McpClient::CharDelete(m) => {
                characters.retain(|c| *c != m.name);
                peer.send_mcp(ms::CharDelete { request_id: m.request_id, result: 0 }.into());
            }
            McpClient::GameList(m) => {
                peer.send_mcp(
                    ms::GameList { request_id: m.request_id, index: 3, players: 1, status: 9, game_name: Some("other".into()), description: Some(String::new()) }.into(),
                );
                peer.send_mcp(ms::GameList { request_id: m.request_id, index: 0, players: 0, status: ms::GAME_LIST_END, game_name: None, description: None }.into());
            }
            McpClient::GameInfo(m) => {
                if m.game_name == "cut-lobby" {
                    break;
                }
                for request_id in [m.request_id.wrapping_sub(2), m.request_id] {
                    peer.send_mcp(ms::GameInfo { request_id, status: ms::GAME_INFO_NONE, details: None, padding: vec![0; 8] }.into());
                }
            }
            McpClient::CreateGame(m) => {
                assert_eq!((m.game_name.as_str(), m.max_players), ("loopgame", 8));
                peer.send_mcp(ms::CreateQueue { position: 1 }.into());
                peer.send_mcp(ms::CreateGame { request_id: m.request_id, game_token: 0x21, unknown: 0, result: 0 }.into());
            }
            McpClient::JoinGame(m) => {
                let reply = |request_id, game_token, result| {
                    ms::JoinGame { request_id, game_token, unknown: 0, game_server_ip: Ipv4([127, 0, 0, 1]), game_hash: GAME_HASH, result }.into()
                };
                match m.game_name.as_str() {
                    "stale" => peer.send_mcp(reply(m.request_id, 0, ms::result::JOIN_NO_SUCH_GAME)),
                    "delayed" => delayed_join = Some(m.request_id),
                    "loopgame" => {
                        if let Some(old) = delayed_join.take() {
                            peer.send_mcp(reply(old, 0x20, 0));
                        }
                        peer.send_mcp(reply(m.request_id, 0x21, 0));
                    }
                    _ => panic!("unexpected join"),
                }
            }
            McpClient::Motd(_) => peer.send_mcp(ms::Motd { unknown: 0, text: "loop motd".into() }.into()),
            McpClient::RequestLadderData(m) => {
                let data = ms::LadderData::default().to_body().unwrap();
                let total = data.len() as u16;
                let (a, b) = data.split_at(5);
                for (offset, part) in [(0u16, a), (5, b)] {
                    peer.send_mcp(
                        ms::LadderChunk { ladder_type: m.ladder_type, total_size: total, chunk_size: part.len() as u16, offset, data: Rest(part.to_vec()) }.into(),
                    );
                }
            }
            McpClient::CancelGameCreate(_) | McpClient::CharRank(_) => {}
            other => panic!("unexpected {}", other.name()),
        }
    }
    log
}

/// Accepts the BNCS and the MCP connection and serves each on its own thread.
fn fake_realm() -> (SocketAddr, thread::JoinHandle<(Vec<String>, Vec<String>)>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut bncs = None;
        let mut mcp = None;
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            let mut protocol = [0u8; 1];
            stream.read_exact(&mut protocol).unwrap();
            assert_eq!(protocol[0], 0x01);
            let mut peer = Peer { stream, buffer: Vec::new(), mcp: false };
            assert!(peer.fill());
            // realmd tells the two apart by the first frame: BNCS frames start with 0xff.
            peer.mcp = peer.buffer[0] != 0xff;
            if peer.mcp {
                mcp = Some(thread::spawn(move || serve_mcp(peer)));
            } else {
                bncs = Some(thread::spawn(move || serve_bncs(peer, address.port())));
            }
        }
        (bncs.unwrap().join().unwrap(), mcp.unwrap().join().unwrap())
    });
    (address, handle)
}

#[test]
fn mcp_character_acts_require_opt_in_and_match_the_current_request() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut protocol = [0];
        stream.read_exact(&mut protocol).unwrap();
        assert_eq!(protocol, [1]);
        let mut peer = Peer { stream, buffer: Vec::new(), mcp: true };
        assert!(matches!(peer.mcp(), McpClient::Startup(_)));
        peer.send_mcp(ms::Startup { result: 0 }.into());
        assert_eq!(peer.mcp(), McpClient::CharList2(mc::CharList2 { requested: 8 }));
        let character = ms::Character2 { expiration: 42, name: "Wire".into(), statstring: CBytes(sorceress_blob()) };
        peer.send_mcp(ms::CharList2 { requested: 8, total: 1, characters: vec![character] }.into());

        let McpClient::CharacterActs(first) = peer.mcp() else { panic!("expected act query") };
        assert_eq!(first.version, 1);
        let characters = vec![ms::CharacterAct { name: "Wire".into(), act: Some(3) }];
        let reply = ms::CharacterActs { version: first.version, nonce: first.nonce, characters };
        peer.send_mcp(reply.clone().into());

        let McpClient::CharacterActs(second) = peer.mcp() else { panic!("expected second query") };
        assert_ne!(second.nonce, first.nonce);
        peer.send_mcp(reply.into());
        let McpClient::CharacterActs(third) = peer.mcp() else { panic!("expected third query") };
        assert_ne!(third.nonce, second.nonce);
        let mut invalid = third.to_body().unwrap();
        invalid[0] = 2;
        invalid.push(0);
        peer.stream.write_all(&mcp_frame(0xe2, &invalid).unwrap()).unwrap();

        // The extension has its own nonce and leaves the classic sequence alone.
        assert_eq!(peer.mcp(), McpClient::CharDelete(mc::CharDelete { request_id: 2, name: "Wire".into() }));
        peer.send_mcp(ms::CharDelete { request_id: 2, result: 0 }.into());
    });

    let ticket = RealmTicket { address, startup: mc::Startup::default(), unique_name: String::new() };
    let mut config = Config::new(address);
    config.timeout = Duration::from_secs(5);
    let mut mcp = McpSession::connect(&ticket, &config).unwrap();
    assert!(matches!(mcp.character_acts(), Err(RealmError::State { .. })));
    let list = mcp.char_list2(8).unwrap();
    assert!(mcp.trace().iter().all(|t| t.id != 0xe2));
    assert_eq!(mcp.character_acts().unwrap(), vec![CharacterAct { name: "Wire".into(), act: Some(3) }]);
    assert!(matches!(mcp.character_acts(), Err(RealmError::Protocol(_))));
    assert!(matches!(mcp.character_acts(), Err(RealmError::Wire(_))));
    assert_eq!(mcp.characters(), list.as_slice());
    assert_eq!(mcp.state(), McpState::Started);
    mcp.char_delete("Wire").unwrap();
    server.join().unwrap();
}

#[test]
fn realm_session_runs_the_launcher_flow_chat_and_recovery() {
    let (address, server) = fake_realm();
    let mut config = Config::new(address);
    config.timeout = Duration::from_secs(5);
    let mut bncs = BncsSession::connect(config.clone()).unwrap();
    assert_eq!(bncs.state(), BncsState::VersionChecked);
    assert_eq!(bncs.server_info().server_token, ST);

    // A logon before the account exists is refused with the server's code.
    match bncs.logon("loopacc", PASSWORD) {
        Err(RealmError::Refused { step: "account logon", code: 2, .. }) => {}
        other => panic!("expected a refused logon, got {other:?}"),
    }
    assert!(matches!(bncs.logon_realm("Loop D2"), Err(RealmError::State { .. })));
    bncs.create_account("loopacc", PASSWORD).unwrap();
    bncs.logon("loopacc", PASSWORD).unwrap();
    assert!(bncs.ping().unwrap() < Duration::from_secs(5));
    assert_eq!(bncs.state(), BncsState::LoggedOn);
    let realms = bncs.query_realms().unwrap();
    assert_eq!(realms[0].title, "Loop D2");
    let ticket = bncs.logon_realm("Loop D2").unwrap();
    assert_eq!(ticket.address, address);
    assert_eq!(bncs.unique_name(), Some("loopacc"));

    let mut mcp = McpSession::connect(&ticket, &config).unwrap();
    assert!(mcp.char_list2(8).unwrap().is_empty());
    assert!(matches!(mcp.create_game(&NewGame::normal("loopgame", "")), Err(RealmError::State { .. })));
    mcp.char_create(mc::class::SORCERESS, mc::char_flags::EXPANSION, "Wire").unwrap();
    match mcp.char_create(mc::class::SORCERESS, mc::char_flags::EXPANSION, "Wire") {
        Err(RealmError::Refused { code: ms::result::CHAR_EXISTS, .. }) => {}
        other => panic!("expected the duplicate name refusal, got {other:?}"),
    }
    let list = mcp.char_list2(8).unwrap();
    let summary = list[0].summary.clone().unwrap();
    assert_eq!((list[0].name.as_str(), summary.class, summary.level), ("Wire", 1, 42));
    mcp.char_logon("Wire").unwrap();
    assert_eq!(mcp.state(), McpState::CharacterChosen);
    let games = mcp.game_list("").unwrap();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].game_name.as_deref(), Some("other"));
    assert_eq!(mcp.game_info("missing").unwrap().status, ms::GAME_INFO_NONE);
    assert_eq!(mcp.motd().unwrap(), "loop motd");
    assert_eq!(mcp.ladder(0x1b, 0).unwrap(), (0x1b, vec![ms::LadderData::default()]));
    mcp.create_game(&NewGame::normal("loopgame", "")).unwrap();
    assert_eq!(mcp.queue_position(), Some(1));
    assert!(matches!(mcp.join_game("stale", ""), Err(RealmError::Refused { step: "game join", code: ms::result::JOIN_NO_SUCH_GAME, .. })));
    mcp.set_timeout(Duration::from_millis(100));
    assert!(matches!(mcp.join_game("delayed", ""), Err(RealmError::Timeout { step: "game join" })));
    assert_eq!(mcp.state(), McpState::CharacterChosen);
    mcp.set_timeout(config.timeout);
    let game = mcp.join_game("loopgame", "").unwrap();
    assert_eq!(mcp.state(), McpState::Joined);
    assert_eq!(
        game.client_args(false).unwrap(),
        ["play", "127.0.0.1:4000", &GAME_HASH.to_string(), "33", "1", "Wire"].map(String::from).to_vec()
    );
    bncs.notify_join("loopgame", "").unwrap();
    // In the game (LoggedOn, no channel): slash commands reach the server, talk lines stay refused (as on
    // PvPGN).
    assert_eq!(bncs.state(), BncsState::LoggedOn);
    assert!(matches!(bncs.send_chat("hello game"), Err(RealmError::State { step: "chat", .. })));
    bncs.whisper("*loopacc", "in game").unwrap();
    bncs.send_chat("/dnd").unwrap();
    let mut in_game = Vec::new();
    for _ in 0..20 {
        in_game.extend(bncs.poll_events(Duration::from_millis(100)).unwrap());
        if in_game.len() >= 2 {
            break;
        }
    }
    let in_game: Vec<_> = in_game.iter().map(|e| (e.event_id, e.text())).collect();
    assert_eq!(in_game, [(bs::chat_event::WHISPER_SENT, "in game".into()), (bs::chat_event::TALK, "/dnd".into())]);
    mcp.left_game();
    assert_eq!(mcp.state(), McpState::CharacterChosen);
    bncs.leave_game().unwrap();
    mcp.char_rank("Wire", false, true).unwrap();
    mcp.char_delete("Wire").unwrap();
    assert!(mcp.char_list2(8).unwrap().is_empty());
    // An account with more characters than the caller's capacity is listed in full (the fake answers at
    // most the requested count and the account total beside it).
    let names: Vec<String> = (0..10).map(|i| format!("Roster{}", (b'a' + i) as char)).collect();
    for n in &names {
        mcp.char_create(mc::class::SORCERESS, mc::char_flags::EXPANSION, n).unwrap();
    }
    let full: Vec<String> = mcp.char_list2(8).unwrap().into_iter().map(|c| c.name).collect();
    assert_eq!(full, names);
    assert_eq!(mcp.char_list2(16).unwrap().len(), 10);
    for n in &names {
        mcp.char_delete(n).unwrap();
    }

    // Chat after the realm part, as the classic client does when it returns to the lobby.
    let entered = bncs.enter_chat("Wire", b"PX2DLoop D2,Wire,").unwrap();
    assert_eq!(entered.unique_name, "Wire*loopacc");
    assert_eq!(bncs.state(), BncsState::InChat);
    assert_eq!(bncs.channel_list().unwrap(), ["Diablo II USA-1"]);
    let joined = bncs.join_channel(0, "Diablo II USA-1").unwrap();
    assert_eq!(joined.first().map(|e| e.event_id), Some(bs::chat_event::CHANNEL));
    bncs.send_chat("hello realm").unwrap();
    bncs.whisper("Pal*other", "psst").unwrap();
    let mut events = Vec::new();
    for _ in 0..20 {
        events.extend(bncs.poll_events(Duration::from_millis(100)).unwrap());
        if events.len() >= 3 {
            break;
        }
    }
    let talk: Vec<_> = events.iter().map(|e| (e.event_id, e.text())).collect();
    assert!(talk.contains(&(bs::chat_event::TALK, "hello realm".into())), "{talk:?}");
    assert!(talk.contains(&(bs::chat_event::WHISPER_SENT, "psst".into())), "{talk:?}");
    assert_eq!(bncs.news(0).unwrap().entries[0].text, "loop news");
    bncs.leave_chat().unwrap();

    // The trace holds ids and lengths only.
    assert!(bncs.trace().iter().any(|t| t.id == 0x3a));
    assert!(mcp.trace().iter().any(|t| t.id == 0x04));
    mcp.send(mc::GameInfo { request_id: 0, game_name: "cut-lobby".into() }.into()).unwrap();
    assert!(matches!(mcp.pump(Duration::from_secs(2)), Err(RealmError::Closed)));
    drop(mcp);
    drop(bncs);
    let (bncs_log, mcp_log) = server.join().unwrap();
    assert!(!mcp_log.iter().any(|name| name == "CharacterActs"), "classic sessions never probe the gateway");
    assert!(bncs_log.iter().any(|n| n == "NotifyJoin") && bncs_log.iter().any(|n| n == "LeaveChat"), "{bncs_log:?}");
    assert!(mcp_log.iter().any(|n| n == "CharRank") && mcp_log.iter().any(|n| n == "CharDelete"), "{mcp_log:?}");
    assert_eq!(mcp_log.iter().filter(|n| n.as_str() == "JoinGame").count(), 3, "one request per user attempt");
    assert_eq!(bncs_log.iter().filter(|n| n.as_str() == "NotifyJoin").count(), 1);
}

// ---- Classic realms (PvPGN-style): A/B/C or lockdown check, CD keys and the NLS logon ----

use d2_bnet::auth::{cdkey, lockdown, nls, revision};
use d2_bnet::session::{ClassicAuth, HistoricId};

#[path = "support/synthetic.rs"]
mod synthetic;
use synthetic::lcg;

const CLASSIC_FORMULA: &str = "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A+B";
/// Synthetic keys from the bncs.py encoders (tests/bnet_auth.rs): Diablo II, then Lord of
/// Destruction.
const CLASSIC_KEYS: [&str; 2] = ["27FPK9KKFCNDC7T9", "C7DJEGPDKMK6GG6B"];
const CLASSIC_EXE_INFO: &str = "Game.exe 01/02/03 04:05:06 5000";
const CLASSIC_EXE_VERSION: u32 = 0x010e_0300;

/// The synthetic lockdown inputs, written once per test process.
fn fixtures() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("d2-bnet-lockdown-{}", std::process::id()));
        synthetic::write_lockdown_inputs(&dir);
        dir
    })
    .clone()
}

/// One BNCS connection of a classic realm. `archive` selects the version check.
fn serve_classic(mut peer: Peer, archive: &str, value: Vec<u8>, files: Vec<std::path::PathBuf>) -> Vec<String> {
    let mut log = Vec::new();
    let BncsClient::AuthInfo(_) = peer.bncs() else { panic!("expected SID_AUTH_INFO") };
    peer.send_bncs(
        bs::AuthInfo {
            logon_type: 2,
            server_token: ST,
            udp_value: 0,
            mpq_filetime: 0,
            mpq_filename: archive.into(),
            value_string: CBytes(value.clone()),
            signature: Rest(vec![]),
        }
        .into(),
    );
    let Some((id, body)) = peer.next() else { return log };
    let BncsClient::AuthCheck(check) = BncsClient::decode(id, &body).unwrap() else { panic!("expected SID_AUTH_CHECK") };
    let refs: Vec<&std::path::Path> = files.iter().map(|p| p.as_path()).collect();
    if archive.starts_with("lockdown") {
        let library = fixtures().join("lockdown-IX86-07.dll");
        let (sum, info) = lockdown::check_revision(&value, &library, &refs, &fixtures().join("synthetic-memdump.bin")).unwrap();
        assert_eq!((check.exe_hash, check.exe_info.0.clone()), (sum, info));
    } else {
        let sum = revision::check_revision(archive, CLASSIC_FORMULA, &refs).unwrap();
        assert_eq!(check.exe_hash, sum);
        assert_eq!(check.exe_info.0, CLASSIC_EXE_INFO.as_bytes());
    }
    assert_eq!(check.exe_version, CLASSIC_EXE_VERSION);
    let ct = check.client_token;
    assert_eq!(check.keys.len(), CLASSIC_KEYS.len());
    for (sent, key) in check.keys.iter().zip(CLASSIC_KEYS) {
        let d = cdkey::decode(key).unwrap();
        assert_eq!((sent.key_length, sent.product, sent.public_value, sent.unknown), (16, d.product, d.public, 0));
        assert_eq!(sent.hashed_key, d.hash(ct, ST));
    }
    peer.send_bncs(bs::AuthCheck { result: 0, info: String::new() }.into());

    let mut account: Option<nls::Verifier> = None;
    let mut pending: Option<(nls::NlsServer, [u8; 32])> = None;
    let mut tamper_once = true;
    while let Some((id, body)) = peer.next() {
        let message = BncsClient::decode(id, &body).unwrap();
        log.push(message.name().to_string());
        match message {
            BncsClient::AuthAccountCreate(m) => {
                assert_eq!(m.username, "nlsacc");
                account = Some(nls::Verifier { salt: m.salt, verifier: m.verifier });
                peer.send_bncs(bs::AuthAccountCreate { status: 0 }.into());
            }
            BncsClient::AuthAccountLogon(m) => match &account {
                // PvPGN: 0x01 "account does not exist".
                None => peer.send_bncs(bs::AuthAccountLogon { status: 1, rest: Rest(vec![]) }.into()),
                Some(v) => {
                    let server = nls::NlsServer::new(&m.username, v, [0x42; 32]);
                    let rest = [v.salt, server.server_key()].concat();
                    pending = Some((server, m.client_key));
                    peer.send_bncs(bs::AuthAccountLogon { status: 0, rest: Rest(rest) }.into());
                }
            },
            BncsClient::AuthAccountLogonProof(m) => {
                let (server, client_key) = pending.take().expect("proof without logon");
                let (m1, mut m2) = server.proofs(&client_key);
                if m.client_proof != m1 {
                    peer.send_bncs(bs::AuthAccountLogonProof { status: 2, server_proof: [0; 20], info: Rest(vec![]) }.into());
                    continue;
                }
                if tamper_once {
                    // A server that does not hold the verifier cannot send the right M2.
                    tamper_once = false;
                    m2[0] ^= 1;
                }
                peer.send_bncs(bs::AuthAccountLogonProof { status: 0, server_proof: m2, info: Rest(vec![]) }.into());
            }
            _ => {}
        }
    }
    log
}

fn classic_realm(archive: &'static str, value: Vec<u8>, files: Vec<std::path::PathBuf>) -> (SocketAddr, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut protocol = [0u8; 1];
        stream.read_exact(&mut protocol).unwrap();
        assert_eq!(protocol[0], 0x01);
        serve_classic(Peer { stream, buffer: Vec::new(), mcp: false }, archive, value, files)
    });
    (address, handle)
}

fn classic_config(address: SocketAddr, files: Vec<std::path::PathBuf>) -> Config {
    let mut config = Config::new(address);
    config.timeout = Duration::from_secs(5);
    config.classic = ClassicAuth {
        files,
        keys: CLASSIC_KEYS.map(String::from).to_vec(),
        exe_version: Some(CLASSIC_EXE_VERSION),
        exe_info: Some(CLASSIC_EXE_INFO.into()),
        ..Default::default()
    };
    config
}

#[test]
fn classic_realm_checks_keys_and_runs_the_nls_logon() {
    let dir = std::env::temp_dir().join(format!("d2-bnet-classic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let game = dir.join("Game.exe");
    std::fs::write(&game, lcg(0x1111, 5000)).unwrap();

    // A/B/C formula, CD keys, then NLS: unknown account, creation, wrong password,
    // a tampered server proof, and the logon.
    let (address, server) = classic_realm("ver-IX86-1.mpq", CLASSIC_FORMULA.as_bytes().to_vec(), vec![game.clone()]);
    let mut bncs = BncsSession::connect(classic_config(address, vec![game.clone()])).unwrap();
    assert_eq!(bncs.server_info().logon_type, 2);
    match bncs.logon("nlsacc", PASSWORD) {
        Err(RealmError::Refused { step: "account logon", code: 1, .. }) => {}
        other => panic!("expected the unknown-account refusal, got {other:?}"),
    }
    assert_eq!(bncs.create_account("nlsacc", PASSWORD).unwrap(), None);
    match bncs.logon("nlsacc", "not-the-password") {
        Err(RealmError::Refused { step: "account logon", code: 2, .. }) => {}
        other => panic!("expected the wrong-password refusal, got {other:?}"),
    }
    match bncs.logon("nlsacc", PASSWORD) {
        Err(RealmError::Protocol(text)) => assert!(text.contains("M2"), "{text}"),
        other => panic!("expected the server proof mismatch, got {other:?}"),
    }
    assert_eq!(bncs.state(), BncsState::VersionChecked);
    bncs.logon("NLSACC", &PASSWORD.to_lowercase()).unwrap();
    assert_eq!(bncs.state(), BncsState::LoggedOn);
    drop(bncs);
    let log = server.join().unwrap();
    assert_eq!(log.iter().filter(|n| *n == "AuthAccountLogonProof").count(), 3, "{log:?}");

    // Lockdown: refused without the lockdown files, answered with them.
    let value = vec![0x9a, 0x7b, 0x3c, 0x1d, 0x5e];
    let exe = fixtures().join("synthetic-game.exe");
    let (address, server) = classic_realm("lockdown-IX86-07.mpq", value.clone(), vec![exe.clone()]);
    match BncsSession::connect(classic_config(address, vec![exe.clone()])) {
        Err(RealmError::Protocol(text)) => assert!(text.contains("lockdown"), "{text}"),
        Err(other) => panic!("expected the missing lockdown files error, got {other:?}"),
        Ok(_) => panic!("the lockdown check passed without the lockdown files"),
    }
    server.join().unwrap();
    let (address, server) = classic_realm("lockdown-IX86-07.mpq", value, vec![exe.clone()]);
    let mut config = classic_config(address, vec![exe]);
    config.classic.lockdown_dir = Some(fixtures());
    config.classic.memdump = Some(fixtures().join("synthetic-memdump.bin"));
    let bncs = BncsSession::connect(config).unwrap();
    assert_eq!(bncs.state(), BncsState::VersionChecked);
    drop(bncs);
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(fixtures());
}

/// One historic connection as PvPGN answers it (client registration, version check, CD key,
/// account creation, logon and the NLS password change).
fn serve_historic(mut peer: Peer, files: Vec<std::path::PathBuf>, version_result: u32) -> Vec<String> {
    let mut log = Vec::new();
    match peer.bncs() {
        BncsClient::ClientId2(_) => {
            peer.send_bncs(bs::ClientId::default().into());
            peer.send_bncs(bs::LogonChallengeEx { udp_token: 0x0d0d, server_token: ST }.into());
            log.push("ClientId2".to_string());
        }
        BncsClient::ClientId(m) => {
            assert_eq!(m.computer_name.as_deref(), Some("d2r-client"));
            peer.send_bncs(bs::ClientId::default().into());
            peer.send_bncs(bs::LogonChallenge { server_token: ST }.into());
            log.push("ClientId".to_string());
        }
        other => panic!("expected SID_CLIENTID2 or SID_CLIENTID, got {other:?}"),
    }
    let BncsClient::LocaleInfo(locale) = peer.bncs() else { panic!("expected SID_LOCALEINFO") };
    assert_eq!((locale.user_locale_id, locale.country_abbreviation.as_str()), (0x409, "USA"));
    let BncsClient::StartVersioning(sv) = peer.bncs() else { panic!("expected SID_STARTVERSIONING") };
    assert_eq!((sv.platform, sv.product, sv.version_byte), (bc::PLATFORM_IX86, bc::PRODUCT_D2XP, 14));
    peer.send_bncs(
        bs::StartVersioning { mpq_file_time: 0, mpq_filename: "ver-IX86-1.mpq".into(), formula: Some(CBytes(CLASSIC_FORMULA.as_bytes().to_vec())) }.into(),
    );
    let BncsClient::ReportVersion(rv) = peer.bncs() else { panic!("expected SID_REPORTVERSION") };
    let refs: Vec<&std::path::Path> = files.iter().map(|p| p.as_path()).collect();
    assert_eq!(rv.exe_hash, revision::check_revision("ver-IX86-1.mpq", CLASSIC_FORMULA, &refs).unwrap());
    assert_eq!((rv.exe_version, rv.exe_info.0.as_slice()), (CLASSIC_EXE_VERSION, CLASSIC_EXE_INFO.as_bytes()));
    peer.send_bncs(bs::ReportVersion { result: version_result, patch_path: Some(String::new()), rest: Rest(vec![]) }.into());
    if version_result != 2 {
        return log;
    }
    let BncsClient::CdKey3(keys) = peer.bncs() else { panic!("expected SID_CDKEY3") };
    assert_eq!(keys.keys.len(), CLASSIC_KEYS.len());
    for (sent, key) in keys.keys.iter().zip(CLASSIC_KEYS) {
        assert_eq!(sent.hashed_key, cdkey::decode(key).unwrap().hash(keys.client_token, ST));
    }
    peer.send_bncs(bs::CdKey3 { result: 0, info: String::new() }.into());

    let mut ols: Option<[u8; 20]> = None;
    let mut srp = nls::Nls::new("histacc", PASSWORD, [7; 32]).verifier([9; 32]);
    let mut pending: Option<(nls::NlsServer, [u8; 32])> = None;
    while let Some((id, body)) = peer.next() {
        let message = BncsClient::decode(id, &body).unwrap();
        log.push(message.name().to_string());
        match message {
            BncsClient::CreateAccount(m) => {
                let created = ols.is_none();
                ols.get_or_insert(m.password_hash);
                peer.send_bncs(bs::CreateAccount { result: created.into() }.into());
            }
            BncsClient::LogonResponse(m) => {
                let ok = ols.is_some_and(|h| m.server_token == ST && m.password_proof == hash::password_proof(m.client_token, ST, &h));
                peer.send_bncs(bs::LogonResponse { result: ok.into() }.into());
            }
            BncsClient::AuthAccountChange(m) => {
                let server = nls::NlsServer::new(&m.username, &srp, [0x42; 32]);
                peer.send_bncs(bs::AuthAccountChange { status: 0, salt: srp.salt, server_key: server.server_key() }.into());
                pending = Some((server, m.client_key));
            }
            BncsClient::AuthAccountChangeProof(m) => {
                let (server, client_key) = pending.take().expect("proof without change");
                let (m1, m2) = server.proofs(&client_key);
                if m.client_proof == m1 {
                    srp = nls::Verifier { salt: m.new_salt, verifier: m.new_verifier };
                    peer.send_bncs(bs::AuthAccountChangeProof { status: 0, server_proof: m2 }.into());
                } else {
                    peer.send_bncs(bs::AuthAccountChangeProof { status: 2, server_proof: [0; 20] }.into());
                }
            }
            BncsClient::AuthAccountUpgrade(_) => peer.send_bncs(bs::AuthAccountUpgrade { status: 0, server_token: ST }.into()),
            // As PvPGN: one message per news entry, then the timestamp-0 welcome.
            BncsClient::NewsInfo(_) => {
                for (timestamp, text) in [(0x5000_0000, "news"), (0, "welcome")] {
                    let entries = vec![bs::NewsEntry { timestamp, text: text.into() }];
                    peer.send_bncs(bs::NewsInfo { last_logon: 1, oldest: 0x4000_0000, newest: 0x5000_0000, entries }.into());
                }
            }
            _ => {}
        }
    }
    log
}

#[test]
fn historic_logon_and_nls_password_change_round_trip() {
    let dir = std::env::temp_dir().join(format!("d2-bnet-historic-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let game = dir.join("Game.exe");
    std::fs::write(&game, lcg(0x2222, 5000)).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let files = vec![game.clone()];
    let server = thread::spawn(move || {
        let mut logs = Vec::new();
        for version_result in [2, 0] {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            let mut protocol = [0u8; 1];
            stream.read_exact(&mut protocol).unwrap();
            assert_eq!(protocol[0], 0x01);
            logs.push(serve_historic(Peer { stream, buffer: Vec::new(), mcp: false }, files.clone(), version_result));
        }
        logs
    });

    let config = classic_config(address, vec![game.clone()]);
    let (mut bncs, info) = BncsSession::connect_historic(config.clone(), HistoricId::ClientId2).unwrap();
    assert_eq!((info.udp_token, info.version_result, info.mpq_filename.as_str()), (Some(0x0d0d), 2, "ver-IX86-1.mpq"));
    assert_eq!(info.formula, CLASSIC_FORMULA);
    assert_eq!(info.cdkey, Some((0, String::new())));
    bncs.create_account_historic("histacc", PASSWORD).unwrap();
    match bncs.create_account_historic("histacc", PASSWORD) {
        Err(RealmError::Refused { code: 0, .. }) => {}
        other => panic!("expected the duplicate refusal, got {other:?}"),
    }
    bncs.change_password_nls("histacc", PASSWORD, "Second-Secret").unwrap();
    match bncs.change_password_nls("histacc", PASSWORD, "Third-Secret") {
        Err(RealmError::Refused { step: "NLS password change", code: 2, .. }) => {}
        other => panic!("expected the wrong old password refusal, got {other:?}"),
    }
    bncs.change_password_nls("histacc", "Second-Secret", "Third-Secret").unwrap();
    match bncs.logon_historic("histacc", "not-the-password") {
        Err(RealmError::Refused { step: "historic account logon", code: 0, .. }) => {}
        other => panic!("expected the wrong password refusal, got {other:?}"),
    }
    bncs.logon_historic("histacc", PASSWORD).unwrap();
    assert_eq!(bncs.state(), BncsState::LoggedOn);
    let upgrade = bncs.account_upgrade(Duration::from_secs(2)).unwrap().expect("the loopback answers 0x57");
    assert_eq!((upgrade.status, upgrade.server_token), (0, ST));
    bncs.report_crash(b"crash dump").unwrap();
    for _ in 0..2 {
        let news = bncs.news(0).unwrap();
        let texts: Vec<&str> = news.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["news", "welcome"], "one answer spans both messages, nothing is left for the next request");
    }
    drop(bncs);

    match BncsSession::connect_historic(config, HistoricId::ClientId) {
        Err(RealmError::Refused { step: "historic version check", code: 0, .. }) => {}
        Err(other) => panic!("expected the bad version refusal, got {other:?}"),
        Ok(_) => panic!("a bad version passed"),
    }
    let logs = server.join().unwrap();
    assert_eq!(logs[0][0], "ClientId2");
    assert_eq!(logs[1], ["ClientId"]);
    for id in ["AuthAccountChangeProof", "LogonResponse", "AuthAccountUpgrade", "ReportCrash", "NewsInfo"] {
        assert!(logs[0].iter().any(|n| n == id), "{id} missing in {:?}", logs[0]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- PvPGN's default Lord of Destruction 1.14 check, answered without game files ----

/// The exact SID_AUTH_CHECK body for PvPGN's default check: no CD keys, no spawn.
fn default_check_body(client_token: u32, key_owner: &str) -> Vec<u8> {
    let mut body = Vec::new();
    for word in [client_token, 0x010E_0300, 0x43F5_1A83, 0, 0] {
        body.extend_from_slice(&word.to_le_bytes());
    }
    body.extend_from_slice(b"Game.exe 05/31/16 19:02:24 3618792\0");
    body.extend_from_slice(key_owner.as_bytes());
    body.push(0);
    body
}

/// One realm connection with logon type 0 that sends `archive` and `formula` and returns the
/// SID_AUTH_CHECK body it got (`None` when the client closed the connection instead).
fn default_check_realm(archive: &'static str, formula: &'static str) -> (SocketAddr, thread::JoinHandle<Option<Vec<u8>>>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut protocol = [0u8; 1];
        stream.read_exact(&mut protocol).unwrap();
        let mut peer = Peer { stream, buffer: Vec::new(), mcp: false };
        let BncsClient::AuthInfo(_) = peer.bncs() else { panic!("expected SID_AUTH_INFO") };
        let value_string = CBytes(formula.as_bytes().to_vec());
        let info = bs::AuthInfo { logon_type: 0, server_token: ST, udp_value: 0, mpq_filetime: 0, mpq_filename: archive.into(), value_string, signature: Rest(vec![]) };
        peer.send_bncs(info.into());
        let (id, body) = peer.next()?;
        assert_eq!(id, 0x51);
        peer.send_bncs(bs::AuthCheck { result: 0, info: String::new() }.into());
        Some(body)
    });
    (address, handle)
}

#[test]
fn pvpgn_default_check_is_answered_without_game_files() {
    let mut config = Config::new("127.0.0.1:1".parse().unwrap());
    config.timeout = Duration::from_secs(5);
    assert!(config.classic.files.is_empty() && config.classic.keys.is_empty());

    let (address, server) = default_check_realm("ver-IX86-1.mpq", revision::PVPGN_DEFAULT_FORMULA);
    config.server = address;
    let bncs = BncsSession::connect(config.clone()).unwrap();
    assert_eq!((bncs.server_info().logon_type, bncs.state()), (0, BncsState::VersionChecked));
    drop(bncs);
    let body = server.join().unwrap().expect("SID_AUTH_CHECK");
    let client_token = u32::from_le_bytes(body[..4].try_into().unwrap());
    assert_eq!(body, default_check_body(client_token, &config.key_owner));

    // Any other equation needs the game files, and none are configured.
    let other = "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A+B";
    let (address, server) = default_check_realm("ver-IX86-1.mpq", other);
    config.server = address;
    match BncsSession::connect(config.clone()) {
        Err(RealmError::Protocol(text)) => assert!(text.contains("ver-IX86-1.mpq") && text.contains("only PvPGN's default"), "{text}"),
        Err(other) => panic!("expected the unsupported check error, got {other:?}"),
        Ok(_) => panic!("an unknown equation passed without game files"),
    }
    assert_eq!(server.join().unwrap(), None);

    // The historic connect answers SID_STARTVERSIONING the same way.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    config.server = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut protocol = [0u8; 1];
        stream.read_exact(&mut protocol).unwrap();
        let mut peer = Peer { stream, buffer: Vec::new(), mcp: false };
        let BncsClient::ClientId2(_) = peer.bncs() else { panic!("expected SID_CLIENTID2") };
        peer.send_bncs(bs::ClientId::default().into());
        peer.send_bncs(bs::LogonChallengeEx { udp_token: 1, server_token: ST }.into());
        let BncsClient::LocaleInfo(_) = peer.bncs() else { panic!("expected SID_LOCALEINFO") };
        let BncsClient::StartVersioning(_) = peer.bncs() else { panic!("expected SID_STARTVERSIONING") };
        let formula = Some(CBytes(revision::PVPGN_DEFAULT_FORMULA.as_bytes().to_vec()));
        peer.send_bncs(bs::StartVersioning { mpq_file_time: 0, mpq_filename: "ver-IX86-1.mpq".into(), formula }.into());
        let BncsClient::ReportVersion(rv) = peer.bncs() else { panic!("expected SID_REPORTVERSION") };
        peer.send_bncs(bs::ReportVersion { result: 2, patch_path: Some(String::new()), rest: Rest(vec![]) }.into());
        rv
    });
    let (bncs, info) = BncsSession::connect_historic(config, HistoricId::ClientId2).unwrap();
    assert_eq!((info.version_result, info.cdkey), (2, None));
    drop(bncs);
    let rv = server.join().unwrap();
    assert_eq!((rv.exe_version, rv.exe_hash, rv.exe_info.0.as_slice()), (0x010E_0300, 0x43F5_1A83, b"Game.exe 05/31/16 19:02:24 3618792".as_slice()));
}

#[test]
fn private_terror_zones_correlate_once_without_retry_or_legacy_fallback() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let timeout = Duration::from_secs(5);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        let mut protocol = [0];
        stream.read_exact(&mut protocol).unwrap();
        assert_eq!(protocol, [1]);
        let mut peer = Peer { stream, buffer: Vec::new(), mcp: true };
        assert!(matches!(peer.mcp(), McpClient::Startup(_)));
        peer.send_mcp(ms::Startup { result: 0 }.into());
        assert_eq!(peer.mcp(), McpClient::CharList2(mc::CharList2 { requested: 8 }));
        let character = ms::Character2 { expiration: 42, name: "Wire".into(), statstring: CBytes(sorceress_blob()) };
        peer.send_mcp(ms::CharList2 { requested: 8, total: 1, characters: vec![character] }.into());

        let McpClient::TerrorZones(mc::TerrorZones::Eligibility { nonce }) = peer.mcp() else { panic!("query") };
        let roster = ms::TerrorZones::Eligibility {
            nonce, result: 0, characters: vec![ms::TerrorCharacter { name: "Wire".into(), mask: 5 }],
        };
        peer.send_mcp(roster.clone().into());
        assert_eq!(peer.mcp(), McpClient::CharLogon(mc::CharLogon { name: "Wire".into() }));
        peer.send_mcp(ms::CharLogon { result: 0 }.into());

        let mut previous = nonce;
        for (request_id, enabled, result) in [(2, true, 0x1f), (4, false, 0)] {
            let McpClient::TerrorZones(mc::TerrorZones::Create { nonce, enabled: got, game }) = peer.mcp()
                else { panic!("expected exactly one private create") };
            assert_ne!(nonce, previous);
            previous = nonce;
            assert_eq!(got, enabled);
            assert_eq!(game, mc::CreateGame {
                request_id, difficulty: mc::difficulty::HELL, unknown: 1, level_difference: 9, max_players: 3,
                game_name: "Zone".into(), password: "pass".into(), description: "solo".into(),
            });
            let game = ms::CreateGame { request_id, game_token: 7, unknown: 0, result };
            if enabled {
                wait.recv_timeout(timeout).unwrap();
                // Late duplicate, ordinary result and queue traffic cannot accept this create.
                peer.send_mcp(roster.clone().into());
                peer.send_mcp(ms::CreateGame { result: 0, ..game.clone() }.into());
                peer.send_mcp(ms::CreateQueue { position: 11 }.into());
                peer.send_mcp(ms::TerrorZones::Eligibility { nonce, result: 0, characters: vec![] }.into());
                let wrong = ms::CreateGame { request_id: 0, result: 0, ..game.clone() };
                peer.send_mcp(ms::TerrorZones::Create { nonce, game: wrong }.into());
            }
            let answer = ms::TerrorZones::Create { nonce, game };
            peer.send_mcp(answer.clone().into());
            peer.send_mcp(answer.into());
        }
        let McpClient::TerrorZones(mc::TerrorZones::Eligibility { nonce }) = peer.mcp() else { panic!("query") };
        peer.send_mcp(ms::TerrorZones::Eligibility { nonce, result: 9, characters: vec![] }.into());
        // A separate, deliberate ordinary create still has the original request format and sequence.
        let McpClient::CreateGame(game) = peer.mcp() else { panic!("normal create") };
        assert_eq!((game.request_id, game.game_name.as_str()), (6, "Other"));
        peer.send_mcp(ms::CreateGame { request_id: 6, game_token: 8, unknown: 0, result: 0 }.into());
    });

    let ticket = RealmTicket { address, startup: mc::Startup::default(), unique_name: String::new() };
    let mut config = Config::new(address);
    config.timeout = timeout;
    let mut session = McpSession::connect(&ticket, &config).unwrap();
    let mut game = NewGame::normal("Zone", "pass");
    game.difficulty = mc::difficulty::HELL;
    game.max_players = 3;
    game.level_difference = 9;
    game.description = "solo".into();
    assert!(matches!(session.begin_terror_eligibility(), Err(RealmError::State { .. })));
    session.char_list2(8).unwrap();
    assert!(session.begin_create_game_with_terror_zones(&game, true).is_err());
    assert!(session.trace().iter().all(|t| t.id != mc::TERROR_ZONES_ID));
    let query = session.begin_terror_eligibility().unwrap();
    assert!(session.begin_terror_eligibility().is_err());
    assert!(session.poll_terror_eligibility(query.wrapping_add(1), timeout).is_err());
    assert_eq!(session.poll_terror_eligibility(query, timeout).unwrap(),
        Some(vec![ms::TerrorCharacter { name: "Wire".into(), mask: 5 }]));
    session.char_logon("Wire").unwrap();
    let nonce = session.begin_create_game_with_terror_zones(&game, true).unwrap();
    assert_eq!(session.poll_create_game_with_terror_zones(nonce, Duration::from_millis(5)).unwrap(), None);
    assert!(session.begin_create_game_with_terror_zones(&game, false).is_err());
    assert!(session.begin_create_game(&game).is_err());
    assert!(session.cancel_create().is_err());
    assert!(session.begin_terror_eligibility().is_err());
    assert!(session.poll_terror_eligibility(nonce, timeout).is_err());
    assert!(session.poll_create_game_with_terror_zones(query, timeout).is_err());
    release.send(()).unwrap();
    for _ in 0..2 {
        assert!(matches!(session.poll_create_game_with_terror_zones(nonce, timeout), Err(RealmError::Protocol(_))));
        assert!(session.begin_create_game(&game).is_err());
    }
    assert_eq!(session.queue_position(), Some(11));
    assert!(matches!(session.poll_create_game_with_terror_zones(nonce, timeout),
        Err(RealmError::Refused { step: "game creation", code: 0x1f, info: None })));
    assert!(session.poll_create_game_with_terror_zones(nonce, timeout).is_err());

    let next = session.begin_create_game_with_terror_zones(&game, false).unwrap();
    assert_eq!(session.queue_position(), None);
    let reply = session.poll_create_game_with_terror_zones(next, timeout).unwrap().unwrap();
    assert_eq!((reply.request_id, reply.game_token), (4, 7));
    assert!(session.poll_create_game_with_terror_zones(next, timeout).is_err());
    let last = session.begin_terror_eligibility().unwrap();
    assert!(matches!(session.poll_terror_eligibility(last, timeout), Err(RealmError::Refused { code: 9, .. })));
    assert_eq!(session.create_game(&NewGame::normal("Other", "")).unwrap().game_token, 8);
    server.join().unwrap();
}
