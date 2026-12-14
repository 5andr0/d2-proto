//! Byte-exact wire tests for every BNCS, MCP and BNFTP message, each cross-checked against the layout reader
//! generated from the same spec (`spec/bncs`, `spec/mcp`, `spec/bnftp`), which also re-encodes the frame byte for
//! byte.

use d2_bnet::bncs_client::{self as bc, BncsClient};
use d2_bnet::bncs_server::{self as bs, BncsServer};
use d2_bnet::frame::{bncs_frame, mcp_frame, split_bncs, split_mcp};
use d2_bnet::mcp_client::{self as mc, McpClient};
use d2_bnet::mcp_server::{self as ms, McpServer};
use d2_bnet::wire::{Body, CBytes, Ipv4, PortBe, Rest, WireError};
use d2_bnet::{bnftp, hash, statstring};
use d2_bnet::layout::{
    bncs_client as kbc, bncs_server as kbs, bnftp_reply as kfr, bnftp_request as kfq, mcp_client as kmc,
    mcp_ladder_data as kld, mcp_server as kms,
};

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

fn le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

const CT: u32 = 0x1234_5678;
const ST: u32 = 0xdead_beef;

/// The layout reads the whole frame (opcode, body, nothing left over) and writes it back byte for byte.
macro_rules! layout_check {
    ($name:expr, $framed:expr, $id:expr, $parsed:expr) => {{
        let parsed = $parsed.unwrap_or_else(|e| panic!("{} layout: {e}", $name));
        assert_eq!(i64::from(parsed.opcode), i64::from($id), "{} opcode", $name);
        assert!(parsed.trailing.is_empty(), "{} frame not consumed", $name);
        assert!(parsed.body_rest.is_empty(), "{} layout body not consumed", $name);
        assert_eq!(parsed.encode(), $framed, "{} layout re-encode", $name);
        parsed
    }};
}

fn check_bncs_client(message: BncsClient, body: &[u8]) -> kbc::BncsClient {
    let name = message.name();
    assert_eq!(message.encode_body().unwrap(), body, "{name} encode");
    assert_eq!(BncsClient::decode(message.id(), body).unwrap(), message, "{name} decode");
    let framed = bncs_frame(message.id(), body).unwrap();
    let frame = split_bncs(&framed).unwrap().unwrap();
    assert_eq!((frame.id, frame.body, frame.size), (message.id(), body, framed.len()));
    layout_check!(name, framed, message.id(), kbc::BncsClient::decode(&framed))
}

fn check_bncs_server(message: BncsServer, body: &[u8]) -> kbs::BncsServer {
    let name = message.name();
    assert_eq!(message.encode_body().unwrap(), body, "{name} encode");
    assert_eq!(BncsServer::decode(message.id(), body).unwrap(), message, "{name} decode");
    let framed = bncs_frame(message.id(), body).unwrap();
    layout_check!(name, framed, message.id(), kbs::BncsServer::decode(&framed))
}

fn check_mcp_client(message: McpClient, body: &[u8]) -> kmc::McpClient {
    let name = message.name();
    assert_eq!(message.encode_body().unwrap(), body, "{name} encode");
    assert_eq!(McpClient::decode(message.id(), body).unwrap(), message, "{name} decode");
    let framed = mcp_frame(message.id(), body).unwrap();
    let frame = split_mcp(&framed).unwrap().unwrap();
    assert_eq!((frame.id, frame.body, frame.size), (message.id(), body, framed.len()));
    layout_check!(name, framed, message.id(), kmc::McpClient::decode(&framed))
}

fn check_mcp_server(message: McpServer, body: &[u8]) -> kms::McpServer {
    let name = message.name();
    assert_eq!(message.encode_body().unwrap(), body, "{name} encode");
    assert_eq!(McpServer::decode(message.id(), body).unwrap(), message, "{name} decode");
    let framed = mcp_frame(message.id(), body).unwrap();
    layout_check!(name, framed, message.id(), kms::McpServer::decode(&framed))
}

#[test]
fn hashes_match_the_reference_implementations() {
    // xsha1 vectors from the python probe's implementation (minimal_client_probe.py), which
    // realmd accepts; sha1 vectors are FIPS 180 test vectors.
    assert_eq!(hash::xsha1(b"").to_vec(), hex("eea03a4d5a1d2694576f4a5860998d6b80c64615"));
    assert_eq!(hash::xsha1(b"password").to_vec(), hex("ecc80d1d76e758c0b9da8c25ff106aff8e242916"));
    assert_eq!(hash::xsha1(&b"abc".repeat(21)).to_vec(), hex("252ff132db586052203bb4ed070b7048368af679"));
    assert_eq!(hash::password_hash("SeCrEt"), hash::xsha1(b"secret"));
    assert_eq!(hash::password_proof(CT, ST, &hash::xsha1(b"secret")).to_vec(), {
        // xsha1(78563412 efbeadde ++ xsha1("secret")) from the same implementation.
        let _ = ();
        hash::xsha1(&cat(&[&le(CT), &le(ST), &hash::xsha1(b"secret")]))
    }.to_vec());
    assert_eq!(hash::password_proof(0x1234_5678, 0xdead_beef, &hash::xsha1(b"secret")).to_vec(),
               hex("253072c5e9534f06388b9a0f428891548cadbdad"));
    assert_eq!(hash::sha1(b"abc").to_vec(), hex("a9993e364706816aba3e25717850c26c9cd0d89d"));
    assert_eq!(hash::sha1(&[b'a'; 100]).to_vec(), hex("7f9000257a4918d7072655ea468540cdcbd42e0c"));
    assert_eq!(hash::base64_encode(b"\x01\x02\x03\x04rest"), b"AQIDBHJlc3Q=");
    assert_eq!(hash::base64_decode(b"AQIDBHJlc3Q=").unwrap(), b"\x01\x02\x03\x04rest");
    for n in 0..8 {
        let data: Vec<u8> = (0..n).collect();
        assert_eq!(hash::base64_decode(&hash::base64_encode(&data)).unwrap(), data);
    }
    assert!(hash::base64_decode(b"A").is_none());
    assert!(hash::base64_decode(b"AQ=I").is_none());
    assert_eq!(hash::modern_check_revision(b"AQIDBHJlc3Q=", "1.14.3.71").unwrap(), b"0sw4+azy/adxl1MO/dHjM7PXsUU=");
    assert!(hash::modern_check_revision(b"AQI=", "1.14.3.71").is_none());
}

#[test]
fn bncs_client_messages_are_byte_exact() {
    let d2xp = &b"PX2D"[..];
    let ix86 = &b"68XI"[..];
    let z = |n: usize| vec![0u8; n];
    check_bncs_client(bc::KeepAlive {}.into(), b"");
    check_bncs_client(
        bc::GetAdvListEx { viewing_filter: 0xff80, num_games: 20, ..Default::default() }.into(),
        &cat(&[&z(4), &le(0xff80), &z(4), &le(20), b"\0\0\0"]),
    );
    let p = check_bncs_client(bc::EnterChat { username: "Wire".into(), statstring: CBytes(b"PX2D".to_vec()) }.into(), b"Wire\0PX2D\0");
    if let kbc::BncsClientBody::EnterChat(x) = &p.body {
        assert_eq!((&x.username, &x.statstring), (&b"Wire".to_vec(), &b"PX2D".to_vec()));
    } else {
        panic!("EnterChat case");
    }
    check_bncs_client(bc::GetChannelList { product: bc::PRODUCT_D2XP }.into(), d2xp);
    check_bncs_client(bc::JoinChannel { flags: 5, channel: "Diablo II".into() }.into(), b"\x05\0\0\0Diablo II\0");
    check_bncs_client(bc::ChatCommand { text: "/w a hi".into() }.into(), b"/w a hi\0");
    check_bncs_client(bc::LeaveChat {}.into(), b"");
    check_bncs_client(
        bc::CheckAd { platform: bc::PLATFORM_IX86, product: bc::PRODUCT_D2XP, last_ad_id: 0, current_time: 0x5f5e_1000 }.into(),
        &cat(&[ix86, d2xp, &z(4), &le(0x5f5e_1000)]),
    );
    check_bncs_client(bc::ClickAd { ad_id: 7, request_type: 1 }.into(), &cat(&[&le(7), &le(1)]));
    check_bncs_client(
        bc::StartAdvEx3 {
            state: 1,
            provider_version: 0x0b,
            game_name: "g".into(),
            game_password: "p".into(),
            statstring: CBytes(b"s".to_vec()),
            ..Default::default()
        }
        .into(),
        &cat(&[&le(1), &z(4), &[0, 0, 0, 0], &le(0x0b), &z(4), b"g\0p\0s\0"]),
    );
    check_bncs_client(
        bc::ClientId2 { server_version: 1, computer_name: "pc".into(), user_name: "me".into(), ..Default::default() }.into(),
        &cat(&[&le(1), &z(16), b"pc\0me\0"]),
    );
    check_bncs_client(bc::LeaveGame {}.into(), b"");
    check_bncs_client(
        bc::DisplayAd { platform: bc::PLATFORM_IX86, product: bc::PRODUCT_D2XP, ad_id: 3, filename: String::new(), url: String::new() }.into(),
        &cat(&[ix86, d2xp, &le(3), b"\0\0"]),
    );
    check_bncs_client(
        bc::NotifyJoin { product: bc::PRODUCT_D2XP, product_version: 0x0e, game_name: "game".into(), game_password: "pw".into() }.into(),
        &cat(&[d2xp, &le(0x0e), b"game\0pw\0"]),
    );
    check_bncs_client(bc::Ping { cookie: CT }.into(), &le(CT));
    check_bncs_client(bc::AuthAccountLogon { client_key: [0xa5; 32], username: "acc".into() }.into(), &cat(&[&[0xa5; 32], b"acc\0"]));
    check_bncs_client(
        bc::AuthAccountCreate { salt: [0x11; 32], verifier: [0x22; 32], username: "acc".into() }.into(),
        &cat(&[&[0x11; 32], &[0x22; 32], b"acc\0"]),
    );
    check_bncs_client(bc::AuthAccountLogonProof { client_proof: [0x33; 20] }.into(), &[0x33; 20]);
    check_bncs_client(
        bc::ReadUserData { request_id: 9, accounts: vec!["acc".into()], keys: vec!["profile\\sex".into(), "profile\\age".into()] }.into(),
        &cat(&[&le(1), &le(2), &le(9), b"acc\0profile\\sex\0profile\\age\0"]),
    );
    check_bncs_client(
        bc::WriteUserData { accounts: vec!["acc".into()], keys: vec!["profile\\location".into()], values: vec!["Here".into()] }.into(),
        &cat(&[&le(1), &le(1), b"acc\0profile\\location\0Here\0"]),
    );
    check_bncs_client(
        bc::ChangePassword { client_token: CT, server_token: ST, old_password_proof: [1; 20], new_password_hash: [2; 20], account: "acc".into() }.into(),
        &cat(&[&le(CT), &le(ST), &[1; 20], &[2; 20], b"acc\0"]),
    );
    check_bncs_client(
        bc::GetFileTime { request_id: 0x8000_0004, unknown: 0, filename: "bnserver-D2DV.ini".into() }.into(),
        &cat(&[&le(0x8000_0004), &z(4), b"bnserver-D2DV.ini\0"]),
    );
    check_bncs_client(
        bc::LogonResponse2 { client_token: CT, server_token: ST, password_proof: [3; 20], account: "acc".into() }.into(),
        &cat(&[&le(CT), &le(ST), &[3; 20], b"acc\0"]),
    );
    check_bncs_client(bc::CreateAccount2 { password_hash: [4; 20], account: "acc".into() }.into(), &cat(&[&[4; 20], b"acc\0"]));
    // The bytes the shipped launcher sends (tests/wire.rs checks the same frame with realm.rs).
    let p = check_bncs_client(
        bc::LogonRealmEx { client_token: CT, realm_password_hash: [5; 20], realm_title: "Local D2".into() }.into(),
        &cat(&[&le(CT), &[5; 20], b"Local D2\0"]),
    );
    if let kbc::BncsClientBody::LogonRealmEx(x) = &p.body {
        assert_eq!(x.client_token, CT);
        assert_eq!(&x.realm_title, b"Local D2");
    } else {
        panic!("LogonRealmEx case");
    }
    check_bncs_client(bc::QueryRealms2 {}.into(), b"");
    check_bncs_client(bc::QueryAdUrl { ad_id: 7 }.into(), &le(7));
    check_bncs_client(bc::NetGamePort { port: 6112 }.into(), &[0xe0, 0x17]);
    check_bncs_client(bc::NewsInfo { newest_known: 0 }.into(), &z(4));
    // The C# launcher's and the python probe's SID_AUTH_INFO body.
    let p = check_bncs_client(
        bc::AuthInfo::classic_lod().into(),
        &cat(&[&z(4), ix86, d2xp, &le(14), &z(20), b"USA\0United States\0"]),
    );
    if let kbc::BncsClientBody::AuthInfo(x) = &p.body {
        assert_eq!((x.platform, x.product, x.version_byte), (bc::PLATFORM_IX86, bc::PRODUCT_D2XP, 14));
        assert_eq!(&x.country, b"United States");
    } else {
        panic!("AuthInfo case");
    }
    // The launcher's keyless SID_AUTH_CHECK: answer[0..4] in the hash dword, the rest as text.
    let answer = b"0sw4+azy/adxl1MO/dHjM7PXsUU=";
    let p = check_bncs_client(
        bc::AuthCheck::modern(CT, answer, "D2ResTest").unwrap().into(),
        &cat(&[&le(CT), &z(4), &answer[..4], &z(8), &answer[4..], b"\0D2ResTest\0"]),
    );
    if let kbc::BncsClientBody::AuthCheck(x) = &p.body {
        assert_eq!(x.num_keys, 0);
        assert_eq!(&x.exe_info, &answer[4..]);
    } else {
        panic!("AuthCheck case");
    }
    let with_key = bc::AuthCheck {
        client_token: CT,
        exe_version: 0x0100_0e01,
        exe_hash: 0x1111_2222,
        spawn: 0,
        keys: vec![bc::CdKey { key_length: 16, product: 6, public_value: 0xabcdef, unknown: 0, hashed_key: [9; 20] }],
        exe_info: CBytes(b"Game.exe 01/01/16 00:00:00 3618792".to_vec()),
        key_owner: "owner".into(),
    };
    let p = check_bncs_client(
        with_key.into(),
        &cat(&[
            &le(CT), &le(0x0100_0e01), &le(0x1111_2222), &le(1), &z(4),
            &le(16), &le(6), &le(0xabcdef), &z(4), &[9; 20],
            b"Game.exe 01/01/16 00:00:00 3618792\0owner\0",
        ]),
    );
    if let kbc::BncsClientBody::AuthCheck(x) = &p.body {
        assert_eq!(x.keys[0].public_value, 0xabcdef);
    } else {
        panic!("AuthCheck case");
    }
    check_bncs_client(bc::SetEmail { email: "a@b".into() }.into(), b"a@b\0");
    check_bncs_client(bc::ResetPassword { account: "acc".into(), email: "a@b".into() }.into(), b"acc\0a@b\0");
    check_bncs_client(
        bc::ChangeEmail { account: "acc".into(), old_email: "a@b".into(), new_email: "c@d".into() }.into(),
        b"acc\0a@b\0c@d\0",
    );
    check_bncs_client(bc::FriendsList {}.into(), b"");
}

/// Client ids beyond the realmd set, with PvPGN's historic logon.
#[test]
fn bncs_client_historic_and_nls_change_messages_are_byte_exact() {
    let d2xp = &b"PX2D"[..];
    let ix86 = &b"68XI"[..];
    let z = |n: usize| vec![0u8; n];
    check_bncs_client(
        bc::ClientId {
            registration_version: 1,
            registration_authority: 2,
            account_number: 3,
            registration_token: 4,
            computer_name: Some("PC".into()),
            user_name: Some("me".into()),
        }
        .into(),
        &cat(&[&le(1), &le(2), &le(3), &le(4), b"PC\0me\0"]),
    );
    check_bncs_client(
        bc::ClientId { registration_version: 1, ..Default::default() }.into(),
        &cat(&[&le(1), &z(12)]),
    );
    // SID_STARTVERSIONING as the client sends it: 16 bytes, IX86, D2XP, 0x0e, 0.
    check_bncs_client(
        bc::StartVersioning { platform: bc::PLATFORM_IX86, product: bc::PRODUCT_D2XP, version_byte: 0x0e, unknown: 0 }.into(),
        &cat(&[ix86, d2xp, &le(0x0e), &z(4)]),
    );
    check_bncs_client(
        bc::ReportVersion {
            platform: bc::PLATFORM_IX86,
            product: bc::PRODUCT_D2XP,
            version_byte: 0x0e,
            exe_version: 0x010e_0300,
            exe_hash: 0x43f5_1a83,
            exe_info: CBytes(b"Game.exe 05/31/16 19:02:24 3618792".to_vec()),
        }
        .into(),
        &cat(&[ix86, d2xp, &le(0x0e), &le(0x010e_0300), &le(0x43f5_1a83), b"Game.exe 05/31/16 19:02:24 3618792\0"]),
    );
    let p = check_bncs_client(
        bc::LocaleInfo {
            system_time: 0x01d1_0203_0405_0607,
            local_time: 0x01d1_0203_0405_0608,
            timezone_bias: (-60i32) as u32,
            system_locale_id: 0x409,
            user_locale_id: 0x409,
            user_language_id: 0x409,
            language_abbreviation: "ENU".into(),
            country_code: "1".into(),
            country_abbreviation: "USA".into(),
            country: "United States".into(),
        }
        .into(),
        &cat(&[
            &0x01d1_0203_0405_0607u64.to_le_bytes(),
            &0x01d1_0203_0405_0608u64.to_le_bytes(),
            &le((-60i32) as u32),
            &le(0x409),
            &le(0x409),
            &le(0x409),
            b"ENU\01\0USA\0United States\0",
        ]),
    );
    if let kbc::BncsClientBody::LocaleInfo(x) = &p.body {
        assert_eq!((x.local_time, &x.country), (0x01d1_0203_0405_0608, &b"United States".to_vec()));
    } else {
        panic!("LocaleInfo case");
    }
    check_bncs_client(
        bc::LogonResponse { client_token: CT, server_token: ST, password_proof: [0x11; 20], account: "acc".into() }.into(),
        &cat(&[&le(CT), &le(ST), &[0x11; 20], b"acc\0"]),
    );
    check_bncs_client(bc::CreateAccount { password_hash: [0x22; 20], account: "acc".into() }.into(), &cat(&[&[0x22; 20], b"acc\0"]));
    // One key: 0x31 bytes plus the owner, as clients size SID_CDKEY3.
    let key = bc::CdKey { key_length: 16, product: 6, public_value: 0xabcdef, unknown: 0, hashed_key: [0x33; 20] };
    let body = cat(&[&le(CT), &le(1), &z(4), &le(16), &le(6), &le(0xabcdef), &z(4), &[0x33; 20], b"owner\0"]);
    assert_eq!(body.len(), 0x31 + "owner".len());
    let p = check_bncs_client(bc::CdKey3 { client_token: CT, unknown: 0, keys: vec![key], key_owner: "owner".into() }.into(), &body);
    if let kbc::BncsClientBody::CdKey3(x) = &p.body {
        assert_eq!(x.keys[0].public_value, 0xabcdef);
    } else {
        panic!("CdKey3 case");
    }
    check_bncs_client(bc::AuthAccountChange { client_key: [0x44; 32], username: "acc".into() }.into(), &cat(&[&[0x44; 32], b"acc\0"]));
    let body = cat(&[&[0x55; 20], &[0x66; 32], &[0x77; 32]]);
    assert_eq!(body.len(), 0x54);
    check_bncs_client(bc::AuthAccountChangeProof { client_proof: [0x55; 20], new_salt: [0x66; 32], new_verifier: [0x77; 32] }.into(), &body);
    check_bncs_client(bc::AuthAccountUpgrade {}.into(), b"");
    let body = cat(&[&le(CT), &[0x55; 20], &[0x66; 32], &[0x77; 32]]);
    assert_eq!(body.len(), 0x58);
    check_bncs_client(
        bc::AuthAccountUpgradeProof { client_token: CT, password_proof: [0x55; 20], salt: [0x66; 32], verifier: [0x77; 32] }.into(),
        &body,
    );
    check_bncs_client(bc::ReportCrash { dump: Rest(vec![1, 2, 3]) }.into(), &[1, 2, 3]);
}

/// Server ids beyond the realmd set, with PvPGN's historic logon replies.
#[test]
fn bncs_server_historic_and_nls_change_messages_are_byte_exact() {
    let z = |n: usize| vec![0u8; n];
    let p = check_bncs_server(
        bs::ServerList { server_version: 0, servers: vec!["a.example".into(), "b".into()] }.into(),
        &cat(&[&z(4), b"a.example\0b\0"]),
    );
    if let kbs::BncsServerBody::ServerList(x) = &p.body {
        assert_eq!(x.servers.len(), 2);
    } else {
        panic!("ServerList case");
    }
    check_bncs_server(bs::ServerList { server_version: 1, servers: Vec::new() }.into(), &le(1));
    let ft = 0x01c5_0a0b_0c0d_0e0fu64;
    check_bncs_server(
        bs::StartVersioning { mpq_file_time: ft, mpq_filename: "ver-IX86-1.mpq".into(), formula: Some(CBytes(b"A=1 B=2 C=3 4 A=A-S".to_vec())) }
            .into(),
        &cat(&[&ft.to_le_bytes(), b"ver-IX86-1.mpq\0A=1 B=2 C=3 4 A=A-S\0"]),
    );
    check_bncs_server(
        bs::StartVersioning { mpq_file_time: ft, mpq_filename: "ver-IX86-1.mpq".into(), formula: None }.into(),
        &cat(&[&ft.to_le_bytes(), b"ver-IX86-1.mpq\0"]),
    );
    // PvPGN: the result, then two empty strings.
    check_bncs_server(bs::ReportVersion { result: 2, patch_path: Some(String::new()), rest: Rest(vec![0]) }.into(), &cat(&[&le(2), b"\0\0"]));
    check_bncs_server(bs::LogonChallengeEx { udp_token: 0x1234, server_token: ST }.into(), &cat(&[&le(0x1234), &le(ST)]));
    check_bncs_server(bs::Announcement { text: "hello".into() }.into(), b"hello\0");
    check_bncs_server(bs::LogonChallenge { server_token: ST }.into(), &le(ST));
    check_bncs_server(bs::LogonResponse { result: 1 }.into(), &le(1));
    check_bncs_server(bs::CreateAccount { result: 1 }.into(), &le(1));
    check_bncs_server(bs::CdKey3 { result: 0, info: String::new() }.into(), &cat(&[&z(4), b"\0"]));
    check_bncs_server(bs::OptionalWork { mpq_filename: "IX86ExtraWork.mpq".into() }.into(), b"IX86ExtraWork.mpq\0");
    check_bncs_server(bs::RequiredWork { mpq_filename: "IX86ExtraWork.mpq".into() }.into(), b"IX86ExtraWork.mpq\0");
    check_bncs_server(
        bs::AuthAccountChange { status: 0, salt: [0x11; 32], server_key: [0x22; 32] }.into(),
        &cat(&[&z(4), &[0x11; 32], &[0x22; 32]]),
    );
    check_bncs_server(bs::AuthAccountChangeProof { status: 2, server_proof: [0x33; 20] }.into(), &cat(&[&le(2), &[0x33; 20]]));
    check_bncs_server(bs::AuthAccountUpgrade { status: 0, server_token: ST }.into(), &cat(&[&z(4), &le(ST)]));
    check_bncs_server(bs::AuthAccountUpgradeProof { status: 0, server_proof: [0x44; 20] }.into(), &cat(&[&z(4), &[0x44; 20]]));
}

/// MCP 0x08 to 0x10 (no public name).
#[test]
fn mcp_unnamed_messages_are_byte_exact() {
    check_mcp_client(mc::Unnamed08 { request_id: 3, text: "x".into() }.into(), b"\x03\0x\0");
    check_mcp_client(mc::Unnamed09 { request_id: 4, text: "y".into() }.into(), b"\x04\0y\0");
    check_mcp_client(mc::Unnamed0B { text1: "a".into(), text2: "b".into() }.into(), b"a\0b\0");
    check_mcp_client(mc::Unnamed0C { text: "c".into() }.into(), b"c\0");
    check_mcp_client(mc::Unnamed0D {}.into(), b"");
    check_mcp_client(mc::Unnamed0F {}.into(), b"");
    check_mcp_client(mc::Unnamed10 {}.into(), b"");
    check_mcp_server(ms::Unnamed08 { request_id: 3, data: Rest(vec![9, 9]) }.into(), &[3, 0, 9, 9]);
    check_mcp_server(ms::Unnamed09 { request_id: 3, skipped: 7, data: Rest(vec![9]) }.into(), &[3, 0, 7, 9]);
    check_mcp_server(ms::Unnamed0B { result: 0x28 }.into(), &le(0x28));
    check_mcp_server(ms::Unnamed0C { result: 0x28 }.into(), &le(0x28));
    check_mcp_server(ms::Unnamed0D { result: 0x28 }.into(), &le(0x28));
    check_mcp_server(ms::Unnamed0E { game_name: "g".into(), password: "p".into() }.into(), b"g\0p\0");
    check_mcp_server(ms::Unnamed0F { result: 0x28 }.into(), &le(0x28));
    check_mcp_server(
        ms::Unnamed10 { game_token: 5, game_hash: 6, address: Ipv4([192, 168, 10, 243]), result: 0 }.into(),
        &cat(&[&le(5), &le(6), &[192, 168, 10, 243], &le(0)]),
    );
}

#[test]
fn bncs_server_messages_are_byte_exact() {
    let d2xp = &b"PX2D"[..];
    let z = |n: usize| vec![0u8; n];
    check_bncs_server(bs::KeepAlive {}.into(), b"");
    check_bncs_server(bs::ClientId::default().into(), &z(16));
    // realmd's empty open game list: the count alone.
    check_bncs_server(bs::GetAdvListEx { num_games: 0, rest: Rest(vec![]) }.into(), &z(4));
    check_bncs_server(
        bs::EnterChat { unique_name: "Wire*acc".into(), statstring: CBytes(b"PX2D".to_vec()), account: "acc".into() }.into(),
        b"Wire*acc\0PX2D\0acc\0",
    );
    let p = check_bncs_server(bs::ChannelList { channels: vec!["Trade".into(), "Hardcore".into()] }.into(), b"Trade\0Hardcore\0\0");
    if let kbs::BncsServerBody::ChannelList(x) = &p.body {
        assert_eq!(x.channels.len(), 3, "the layout keeps the empty terminator entry");
    } else {
        panic!("ChannelList case");
    }
    let event = bs::ChatEvent {
        event_id: bs::chat_event::TALK,
        flags: 0,
        ping: 0x20,
        ip_address: 0,
        account_number: 0xbaad_f00d,
        registration_authority: 0xbaad_f00d,
        username: "Wire*acc".into(),
        text: CBytes(b"hello".to_vec()),
    };
    let p = check_bncs_server(
        event.into(),
        &cat(&[&le(5), &z(4), &le(0x20), &z(4), &le(0xbaad_f00d), &le(0xbaad_f00d), b"Wire*acc\0hello\0"]),
    );
    if let kbs::BncsServerBody::ChatEvent(x) = &p.body {
        assert_eq!(i64::from(x.event_id), 5);
        assert_eq!(&x.text, b"hello");
    } else {
        panic!("ChatEvent case");
    }
    check_bncs_server(bs::FloodDetected {}.into(), b"");
    check_bncs_server(
        bs::CheckAd { ad_id: 1, file_extension: u32::from_le_bytes(*b"pcx\0"), filetime: 0x01d0_0000_0000_0000, filename: "ad.pcx".into(), url: "http://x".into() }.into(),
        &cat(&[&le(1), b"pcx\0", &0x01d0_0000_0000_0000u64.to_le_bytes(), b"ad.pcx\0http://x\0"]),
    );
    check_bncs_server(bs::MessageBox { style: 0, text: "t".into(), caption: "c".into() }.into(), &cat(&[&z(4), b"t\0c\0"]));
    check_bncs_server(bs::StartAdvEx3 { status: 0 }.into(), &z(4));
    check_bncs_server(bs::Ping { cookie: CT }.into(), &le(CT));
    check_bncs_server(
        bs::ReadUserData { num_accounts: 1, num_keys: 2, request_id: 9, values: vec!["m".into(), "30".into()] }.into(),
        &cat(&[&le(1), &le(2), &le(9), b"m\x0030\0"]),
    );
    check_bncs_server(bs::ChangePassword { status: 0 }.into(), &z(4));
    check_bncs_server(
        bs::GetFileTime { request_id: 0x8000_0004, unknown: 0, filetime: 0x01db_0000_1234_5678, filename: "x.ini".into() }.into(),
        &cat(&[&le(0x8000_0004), &z(4), &0x01db_0000_1234_5678u64.to_le_bytes(), b"x.ini\0"]),
    );
    check_bncs_server(bs::LogonResponse2 { status: 0, info: None }.into(), &z(4));
    check_bncs_server(bs::LogonResponse2 { status: 6, info: Some("closed".into()) }.into(), &cat(&[&le(6), b"closed\0"]));
    check_bncs_server(bs::CreateAccount2 { status: 0, suggestion: None }.into(), &z(4));
    check_bncs_server(bs::CreateAccount2 { status: 4, suggestion: Some("acc2".into()) }.into(), &cat(&[&le(4), b"acc2\0"]));
    check_bncs_server(bs::LogonRealmEx { mcp_cookie: 7, mcp_status: 0x8000_0001, ticket: None }.into(), &cat(&[&le(7), &le(0x8000_0001)]));
    // realmd's ticket: session id in chunk 1, the MCP address, 48 zero bytes, the account.
    let ticket = bs::LogonRealmEx {
        mcp_cookie: 0x0102_0304,
        mcp_status: 0,
        ticket: Some(bs::RealmTicket {
            chunk1: [42, 0],
            ip_address: Ipv4([192, 168, 10, 243]),
            port: PortBe(6112),
            port_padding: 0,
            chunk2: [0; 12],
            unique_name: "acc".into(),
        }),
    };
    let body = cat(&[&le(0x0102_0304), &z(4), &le(42), &z(4), &[192, 168, 10, 243], &[0x17, 0xe0], &z(2), &z(48), b"acc\0"]);
    let p = check_bncs_server(ticket.clone().into(), &body);
    if let kbs::BncsServerBody::LogonRealmEx(x) = &p.body {
        let t = x.ticket.as_ref().expect("ticket");
        assert_eq!((t.port, &t.ip_address), (6112, &vec![192, 168, 10, 243]));
        assert_eq!(&t.unique_name, b"acc");
    } else {
        panic!("LogonRealmEx case");
    }
    // MCP_STARTUP takes bytes 0..16 and 24..72 of the ticket, as the C# launcher does.
    let startup = ticket.startup(false).unwrap();
    assert_eq!(startup.to_body().unwrap(), cat(&[&body[..16], &body[24..72]]));
    assert_eq!(ticket.startup(true).unwrap().to_body().unwrap(), cat(&[&body[..16], &body[24..72], b"acc\0"]));
    check_bncs_server(
        bs::QueryRealms2 { unknown: 0, realms: vec![bs::Realm { unknown: 1, title: "Local D2".into(), description: "LAN".into() }] }.into(),
        &cat(&[&z(4), &le(1), &le(1), b"Local D2\0LAN\0"]),
    );
    check_bncs_server(bs::QueryAdUrl { ad_id: 0, url: String::new() }.into(), &cat(&[&z(4), b"\0"]));
    // realmd's news: one entry with timestamp 0, the message of the day.
    check_bncs_server(
        bs::NewsInfo { entries: vec![bs::NewsEntry { timestamp: 0, text: "Welcome to the realm.".into() }], ..Default::default() }.into(),
        &cat(&[&[1], &z(12), &z(4), b"Welcome to the realm.\0"]),
    );
    let p = check_bncs_server(
        bs::AuthInfo {
            logon_type: 0,
            server_token: ST,
            udp_value: 0x55,
            mpq_filetime: 0x01d0_1111_2222_3333,
            mpq_filename: "CheckRevision.mpq".into(),
            value_string: CBytes(b"AQIDBHJlc3Q=".to_vec()),
            signature: Rest(vec![]),
        }
        .into(),
        &cat(&[&z(4), &le(ST), &le(0x55), &0x01d0_1111_2222_3333u64.to_le_bytes(), b"CheckRevision.mpq\0AQIDBHJlc3Q=\0"]),
    );
    if let kbs::BncsServerBody::AuthInfo(x) = &p.body {
        assert_eq!(x.server_token, ST);
        assert_eq!(&x.mpq_filename, b"CheckRevision.mpq");
    } else {
        panic!("AuthInfo case");
    }
    check_bncs_server(bs::AuthCheck { result: 0, info: String::new() }.into(), &cat(&[&z(4), b"\0"]));
    check_bncs_server(bs::AuthAccountLogon { status: 1, rest: Rest(vec![]) }.into(), &le(1));
    let nls_reply = cat(&[&le(0), &[0x44; 32], &[0x55; 32]]);
    let message = BncsServer::decode(0x53, &nls_reply).unwrap();
    let BncsServer::AuthAccountLogon(ref reply) = message else { panic!("0x53") };
    assert_eq!(reply.salt_and_key(), Some(([0x44; 32], [0x55; 32])));
    if let kbs::BncsServerBody::AuthAccountLogon(x) = &check_bncs_server(message.clone(), &nls_reply).body {
        assert_eq!(x.status, 0);
        assert_eq!(x.server_key.as_deref(), Some(&[0x55; 32][..]));
    } else {
        panic!("AuthAccountLogon case");
    }
    check_bncs_server(bs::AuthAccountCreate { status: 4 }.into(), &le(4));
    check_bncs_server(
        bs::AuthAccountLogonProof { status: 0, server_proof: [0x66; 20], info: Rest(vec![]) }.into(),
        &cat(&[&le(0), &[0x66; 20]]),
    );
    check_bncs_server(
        bs::AuthAccountLogonProof { status: 0x0e, server_proof: [0x66; 20], info: Rest(b"set e-mail\0".to_vec()) }.into(),
        &cat(&[&le(0x0e), &[0x66; 20], b"set e-mail\0"]),
    );
    check_bncs_server(bs::SetEmail {}.into(), b"");
    check_bncs_server(
        bs::FriendsList {
            friends: vec![bs::Friend { account: "bud".into(), status: 0, location: 1, product: bc::PRODUCT_D2XP, location_name: "Trade".into() }],
        }
        .into(),
        &cat(&[&[1], b"bud\0", &[0, 1], d2xp, b"Trade\0"]),
    );
    // The friends list updates (BNETDocs; the 0x66 sample is a published PvPGN capture).
    check_bncs_server(
        bs::FriendsUpdate { entry: 0, status: 1, location: 2, product: u32::from_le_bytes(*b"3RAW"), location_name: "Warcraft III".into() }.into(),
        &cat(&[&[0, 1, 2], b"3RAW", b"Warcraft III\0"]),
    );
    check_bncs_server(
        bs::FriendsAdd { account: "foo".into(), status: 0, location: 0, product: 0, location_name: String::new() }.into(),
        &cat(&[b"foo\0", &[0, 0], &le(0), b"\0"]),
    );
    check_bncs_server(bs::FriendsRemove { entry: 1 }.into(), &[1]);
    check_bncs_server(bs::FriendsPosition { old_position: 1, new_position: 0 }.into(), &[1, 0]);
}

#[test]
fn mcp_client_messages_are_byte_exact() {
    let z = |n: usize| vec![0u8; n];
    let startup = mc::Startup { mcp_cookie: 1, mcp_status: 0, chunk1: [42, 0], chunk2: [0; 12], unique_name: None };
    check_mcp_client(startup.clone().into(), &cat(&[&le(1), &z(4), &le(42), &z(4), &z(48)]));
    let p = check_mcp_client(
        mc::Startup { unique_name: Some("acc".into()), ..startup }.into(),
        &cat(&[&le(1), &z(4), &le(42), &z(4), &z(48), b"acc\0"]),
    );
    if let kmc::McpClientBody::Startup(x) = &p.body {
        assert_eq!(x.chunk1[0], 42);
        assert_eq!(x.unique_name.as_deref(), Some(&b"acc"[..]));
    } else {
        panic!("Startup case");
    }
    // The launcher's test character: Sorceress, expansion.
    check_mcp_client(mc::CharCreate { character_class: 1, flags: 0x20, name: "Wire".into() }.into(), &cat(&[&le(1), &[0x20, 0], b"Wire\0"]));
    // tests/wire.rs checks the same frame against realm::CreateGame.
    check_mcp_client(
        mc::CreateGame {
            request_id: 2,
            difficulty: mc::difficulty::NIGHTMARE,
            unknown: 1,
            level_difference: 0xff,
            max_players: 8,
            game_name: "g".into(),
            password: String::new(),
            description: "d".into(),
        }
        .into(),
        &cat(&[&[2, 0], &le(0x1000), &[1, 0xff, 8], b"g\0\0d\0"]),
    );
    check_mcp_client(mc::JoinGame { request_id: 4, game_name: "g".into(), password: String::new() }.into(), b"\x04\0g\0\0");
    check_mcp_client(mc::GameList { request_id: 6, filter: 0, search: String::new() }.into(), &cat(&[&[6, 0], &z(4), b"\0"]));
    check_mcp_client(mc::GameInfo { request_id: 8, game_name: "g".into() }.into(), b"\x08\0g\0");
    check_mcp_client(mc::CharLogon { name: "Wire".into() }.into(), b"Wire\0");
    check_mcp_client(mc::CharDelete { request_id: 10, name: "Wire".into() }.into(), b"\x0a\0Wire\0");
    check_mcp_client(mc::RequestLadderData { ladder_type: 0x1b, starting_position: 0x10 }.into(), &[0x1b, 0x10, 0]);
    check_mcp_client(mc::Motd {}.into(), b"");
    check_mcp_client(mc::CancelGameCreate {}.into(), b"");
    check_mcp_client(mc::CharRank { name: "Wire".into(), unknown1: 0, unknown2: 1 }.into(), &cat(&[b"Wire\0", &z(4), &le(1)]));
    check_mcp_client(mc::CharList { requested: 8 }.into(), &le(8));
    check_mcp_client(mc::CharUpgrade { name: "Wire".into() }.into(), b"Wire\0");
    check_mcp_client(mc::CharList2 { requested: 16 }.into(), &le(16));
}

/// A statstring blob in realmd's layout: Sorceress level 42, expansion, title 3, tag "14".
fn sorceress_blob() -> Vec<u8> {
    cat(&[&[0x81, 0x80], &[0xff; 11], &[2], &[0xff; 11], &[42], &[0xa0, 0x86], &[0x80, 0x80], &[0xff; 3], b"14"])
}

#[test]
fn realm_statstrings_keep_the_ladder_marker_separate_from_saved_acts() {
    let mut summary = statstring::parse_character(&sorceress_blob()).unwrap();
    summary.act = 4;
    assert_eq!(statstring::encode_character(&summary, 1).unwrap().0, sorceress_blob());
    summary.flags |= statstring::FLAG_LADDER;
    summary.appearance[0] = 0;
    summary.appearance[10] = 7;
    summary.colors[4] = 0;
    summary.colors[5] = 2;
    let blob = statstring::encode_character(&summary, 129).unwrap().0;
    assert!(!blob.contains(&0));
    assert_eq!(&blob[..2], &[0x81, 0x81]);
    assert_eq!((blob[2], blob[12], blob[18], blob[19]), (0xff, 7, 0xff, 2));
    assert_eq!(&blob[26..33], &[0xe0, 0x86, 0x80, 0x80, 1, 0xff, 0xff]);
    assert_eq!(statstring::parse_character(&blob).unwrap().flags, summary.flags);
    assert!(statstring::encode_character(&summary, 0x4000).is_err());
    summary.flags = 0x4000;
    assert!(statstring::encode_character(&summary, 1).is_err());
    summary.flags = 0;
    summary.guild_tag.push(0);
    assert!(statstring::encode_character(&summary, 1).is_err());
}

#[test]
fn realm_statstrings_allow_the_eighth_class_only_for_native_expansion() {
    let mut hero = statstring::parse_character(&sorceress_blob()).unwrap();
    for class in 0..=6 {
        hero.class = class;
        assert_eq!(
            statstring::encode_character_d2r(&hero, 129).unwrap().0,
            statstring::encode_character(&hero, 129).unwrap().0,
        );
    }
    hero.class = 7;
    assert!(statstring::encode_character(&hero, 1).is_err());
    let mut expected = sorceress_blob();
    expected[13] = 8;
    let blob = statstring::encode_character_d2r(&hero, 1).unwrap().0;
    assert_eq!(blob, expected);
    assert_eq!(statstring::parse_character(&blob), Some(hero.clone()));
    assert!(statstring::encode_character_d2r(&hero, 0x4000).is_err());
    hero.flags &= !statstring::FLAG_EXPANSION;
    assert!(statstring::encode_character_d2r(&hero, 1).is_err());
    hero.flags |= statstring::FLAG_EXPANSION;
    hero.class = 8;
    assert!(statstring::encode_character_d2r(&hero, 1).is_err());
}

#[test]
fn mcp_server_messages_are_byte_exact() {
    let z = |n: usize| vec![0u8; n];
    check_mcp_server(ms::Startup { result: 0 }.into(), &z(4));
    check_mcp_server(ms::CharCreate { result: ms::result::CHAR_EXISTS }.into(), &le(0x14));
    check_mcp_server(ms::CreateGame { request_id: 2, game_token: 0x1234, unknown: 0, result: 0 }.into(), &cat(&[&[2, 0, 0x34, 0x12, 0, 0], &z(4)]));
    let p = check_mcp_server(
        ms::JoinGame { request_id: 4, game_token: 0x1234, unknown: 0, game_server_ip: Ipv4([192, 168, 10, 243]), game_hash: 0xdead_beef, result: 0 }.into(),
        &cat(&[&[4, 0, 0x34, 0x12, 0, 0], &[192, 168, 10, 243], &le(0xdead_beef), &z(4)]),
    );
    if let kms::McpServerBody::JoinGame(x) = &p.body {
        assert_eq!((x.game_token, x.game_hash), (0x1234, 0xdead_beef));
    } else {
        panic!("JoinGame case");
    }
    let entry = ms::GameList { request_id: 6, index: 9, players: 1, status: 9, game_name: Some("g".into()), description: Some(String::new()) };
    assert!(!entry.is_end());
    check_mcp_server(entry.into(), &cat(&[&[6, 0], &le(9), &[1], &le(9), b"g\0\0"]));
    // realmd's end-of-list marker: status 0xfffffffe and no strings.
    let end = ms::GameList { request_id: 6, index: 0, players: 0, status: ms::GAME_LIST_END, game_name: None, description: None };
    assert!(end.is_end());
    check_mcp_server(end.into(), &cat(&[&[6, 0], &z(4), &[0], &le(0xffff_fffe)]));
    // realmd's unknown-game answer: status -1 and eight zero bytes.
    check_mcp_server(
        ms::GameInfo { request_id: 8, status: ms::GAME_INFO_NONE, details: None, padding: z(8) }.into(),
        &cat(&[&[8, 0], &le(0xffff_ffff), &z(8)]),
    );
    let mut classes = [0u8; 16];
    classes[..2].copy_from_slice(&[1, 3]);
    let mut levels = [0u8; 16];
    levels[..2].copy_from_slice(&[42, 7]);
    let info = ms::GameInfo {
        request_id: 8,
        status: 9,
        details: Some(ms::GameDetails {
            uptime: 61,
            level: 42,
            level_difference: 0,
            max_players: 8,
            classes,
            levels,
            description: "d".into(),
            players: vec!["Wire".into(), "Pal".into()],
        }),
        padding: vec![],
    };
    let p = check_mcp_server(
        info.into(),
        &cat(&[&[8, 0], &le(9), &le(61), &[42, 0, 8, 2], &classes, &levels, b"d\0Wire\0Pal\0"]),
    );
    if let kms::McpServerBody::GameInfo(x) = &p.body {
        let d = x.details.as_ref().expect("details");
        assert_eq!(d.num_players, 2);
        assert_eq!(&d.players[1], b"Pal");
    } else {
        panic!("GameInfo case");
    }
    check_mcp_server(ms::CharLogon { result: ms::result::CHAR_NOT_FOUND }.into(), &le(0x46));
    check_mcp_server(ms::CharDelete { request_id: 10, result: 0 }.into(), &cat(&[&[10, 0], &z(4)]));
    // realmd's empty ladder: fourteen zero bytes.
    check_mcp_server(ms::LadderChunk { data: Rest(z(7)), ..Default::default() }.into(), &z(14));
    check_mcp_server(ms::Motd { unknown: 0, text: "Welcome to the realm.".into() }.into(), b"\0Welcome to the realm.\0");
    check_mcp_server(ms::CreateQueue { position: 3 }.into(), &le(3));
    let blob = sorceress_blob();
    check_mcp_server(
        ms::CharList { requested: 8, total: 1, characters: vec![ms::Character { name: "Wire".into(), statstring: CBytes(blob.clone()) }] }.into(),
        &cat(&[&[8, 0], &le(1), &[1, 0], b"Wire\0", &blob, b"\0"]),
    );
    check_mcp_server(ms::CharUpgrade { result: 0 }.into(), &z(4));
    let p = check_mcp_server(
        ms::CharList2 {
            requested: 16,
            total: 1,
            characters: vec![ms::Character2 { expiration: 0xffff_ffff, name: "Wire".into(), statstring: CBytes(blob.clone()) }],
        }
        .into(),
        &cat(&[&[16, 0], &le(1), &[1, 0], &le(0xffff_ffff), b"Wire\0", &blob, b"\0"]),
    );
    if let kms::McpServerBody::CharList2(x) = &p.body {
        let c = &x.characters[0];
        assert_eq!(&c.name, b"Wire");
        assert_eq!(c.statstring[13], 2);
    } else {
        panic!("CharList2 case");
    }
}

#[test]
fn mcp_character_acts_are_byte_exact() {
    let nonce = 0x1234_5678;
    let request = check_mcp_client(mc::CharacterActs { version: 1, nonce }.into(), b"\x01\x78\x56\x34\x12");
    assert_eq!(request.opcode, 0xe2);
    let kmc::McpClientBody::CharacterActs(header) = request.body else { panic!("CharacterActs request") };
    assert_eq!((header.version, header.nonce), (1, nonce));

    let characters = vec![
        ms::CharacterAct { name: "First".into(), act: Some(0) },
        ms::CharacterAct { name: "Last-Act".into(), act: Some(4) },
        ms::CharacterAct { name: "New_1".into(), act: None },
    ];
    let reply = check_mcp_server(
        ms::CharacterActs { version: 1, nonce, characters }.into(),
        b"\x01\x78\x56\x34\x12\x03First\0\0Last-Act\0\x04New_1\0\xff",
    );
    assert_eq!(reply.opcode, 0xe2);
    let kms::McpServerBody::CharacterActs(body) = reply.body else { panic!("CharacterActs reply") };
    assert_eq!((body.version, body.nonce, body.num_characters), (1, nonce, 3));
    assert_eq!(body.characters[2].act, 255);
    check_mcp_server(ms::CharacterActs { version: 1, nonce: 0, characters: vec![] }.into(), &[1, 0, 0, 0, 0, 0]);
}

#[test]
fn mcp_character_acts_bound_count_and_name_before_allocation() {
    let mut reply = ms::CharacterActs {
        version: 1,
        nonce: 0,
        characters: (0..64).map(|i| ms::CharacterAct { name: format!("Character{i:06}"), act: Some(i % 5) }).collect(),
    };
    let mut bytes = reply.to_body().unwrap();
    assert_eq!(ms::CharacterActs::from_body(&bytes).unwrap(), reply);
    reply.characters.push(ms::CharacterAct { name: "Extra".into(), act: None });
    assert!(reply.to_body().is_err());
    bytes[5] = 65;
    bytes.extend_from_slice(b"Extra\0\xff");
    assert_eq!(McpServer::decode(0xe2, &bytes), Err(WireError::InvalidValue { field: "num_characters" }));
    assert!(kms::McpServer::decode(&mcp_frame(0xe2, &bytes).unwrap()).is_err());

    for bad in ["", "abcdefghijklmnop", "A/B", "A B", "A\n", "A\u{e9}", "MiXeD"] {
        let body = cat(&[&[1, 0, 0, 0, 0, 2], b"Mixed\0\x04", bad.as_bytes(), b"\0\xff"]);
        assert_eq!(McpServer::decode(0xe2, &body), Err(WireError::InvalidValue { field: "name" }));
        reply.characters = vec![
            ms::CharacterAct { name: "Mixed".into(), act: Some(4) },
            ms::CharacterAct { name: bad.into(), act: None },
        ];
        assert!(reply.to_body().is_err());
    }
    reply.characters[1].name = "A\0B".into();
    assert!(reply.to_body().is_err());
}

#[test]
fn mcp_character_acts_reject_malformed_bodies() {
    let request = [2, 0, 0, 0, 0];
    assert!(mc::CharacterActs { version: 2, nonce: 0 }.to_body().is_err());
    assert!(McpClient::decode(0xe2, &request).is_err());
    assert!(kmc::McpClient::decode(&mcp_frame(0xe2, &request).unwrap()).is_err());
    assert!(McpClient::decode(0xe2, &[1, 0, 0, 0]).is_err());
    assert!(McpClient::decode(0xe2, &[1, 0, 0, 0, 0, 0]).is_err());
    let mut reply = ms::CharacterActs { version: 2, nonce: 0, characters: vec![] };
    assert!(reply.to_body().is_err());
    reply.version = 1;
    for act in [5, 254, 255] {
        reply.characters = vec![ms::CharacterAct { name: "Hero".into(), act: Some(act) }];
        assert!(reply.to_body().is_err());
    }
    for body in [
        &b"\x02\0\0\0\0\0"[..],
        b"\x01\0\0\0\0\x01Hero\0\x05",
        b"\x01\0\0\0\0\x01Hero\0\xfe",
        b"\x01\0\0\0\0\x01Hero",
        b"\x01\0\0\0\0\x01Hero\0",
        b"\x01\0\0\0\0\x02Hero\0\x01",
    ] {
        assert!(McpServer::decode(0xe2, body).is_err());
        assert!(kms::McpServer::decode(&mcp_frame(0xe2, body).unwrap()).is_err());
    }
    assert_eq!(McpServer::decode(0xe2, &[1, 0, 0, 0, 0, 0, 7]), Err(WireError::Trailing { extra: 1 }));
}

#[test]
fn ladder_pieces_assemble_into_the_ladder_buffer() {
    let mut name = b"Wire".to_vec();
    name.resize(16, 0);
    let data = ms::LadderData {
        rank_base: 0,
        name_size: 16,
        entries: vec![ms::LadderEntry { experience: 1234, stats: 1 | 0x20 | (42 << 16), name }],
    };
    let bytes = data.to_body().unwrap();
    assert_eq!(bytes, cat(&[&le(0), &le(1), &le(16), &le(1234), &le(0), &le(1 | 0x20 | (42 << 16)), b"Wire", &[0; 12]]));
    let parsed = kld::McpLadderData::decode(&bytes).unwrap();
    assert!(parsed.trailing.is_empty());
    assert_eq!(parsed.encode(), bytes);
    assert_eq!(parsed.lists[0].entries[0].experience_low, 1234);
    assert_eq!(ms::LadderData::from_body(&bytes).unwrap(), data);

    // Two lists back to back, as a client walks them.
    let second_list = ms::LadderData { rank_base: 100, name_size: 16, entries: Vec::new() };
    let two = ms::LadderData::encode_lists(&[data.clone(), second_list.clone()]).unwrap();
    assert_eq!(two.len(), bytes.len() + 12);
    let parsed = kld::McpLadderData::decode(&two).unwrap();
    assert!(parsed.trailing.is_empty());
    assert_eq!(parsed.encode(), two);
    assert_eq!((parsed.lists.len(), parsed.lists[1].rank_base), (2, 100));
    assert_eq!(ms::LadderData::decode_lists(&two).unwrap(), vec![data.clone(), second_list]);
    // Like the client, the walk stops at a list that does not fit and keeps the rest.
    assert_eq!(ms::LadderData::decode_lists(&two[..two.len() - 1]).unwrap(), vec![data.clone()]);
    assert_eq!(data.entries[0].name(), "Wire");
    assert_eq!((data.entries[0].class(), data.entries[0].level()), (1, 42));

    // realmd sends one piece; split it in two. The client completes the buffer when a
    // piece ends at the total size (pieces arrive in order on the one TCP stream).
    let total = bytes.len() as u16;
    let mut assembler = ms::LadderAssembler::new();
    let second = ms::LadderChunk { ladder_type: 0x1b, total_size: total, chunk_size: total - 10, offset: 10, data: Rest(bytes[10..].to_vec()) };
    let first = ms::LadderChunk { ladder_type: 0x1b, total_size: total, chunk_size: 10, offset: 0, data: Rest(bytes[..10].to_vec()) };
    assert_eq!(assembler.push(&first).unwrap(), None);
    assert_eq!(assembler.push(&second).unwrap(), Some((0x1b, vec![data])));
    let empty = ms::LadderChunk { data: Rest(vec![0; 7]), ..Default::default() };
    assert_eq!(assembler.push(&empty).unwrap(), Some((0, Vec::new())));
    let wrong = ms::LadderChunk { total_size: 4, chunk_size: 4, offset: 2, data: Rest(vec![0; 4]), ..Default::default() };
    assert!(assembler.push(&wrong).is_err());
}

/// The ladder as PvPGN d2cs sends it: 16 entries in pieces of 14.
/// The first piece carries the list header ([start u16, 0 u16, count u32] and the third
/// word, which PvPGN fills with the count and the client reads as the name size; both are
/// 16 for a full ladder) and drops its last four bytes; every later piece starts with four
/// zero bytes that land on them. The assembled buffer is one list whose 14th name keeps
/// only its first 12 bytes.
fn pvpgn_ladder_pieces(names: &[&str], ladder_type: u8) -> Vec<ms::LadderChunk> {
    let count = names.len();
    let npacket = count.div_ceil(14);
    let total = count * 28 + 8 + 4 * npacket - 4;
    let entry = |i: usize| {
        let mut name = names[i].as_bytes().to_vec();
        name.resize(16, 0);
        cat(&[&(5000 - i as u32 * 100).to_le_bytes(), &[0; 4], &(0x20u16 | 1).to_le_bytes(), &[80 - i as u8, 0], &name])
    };
    let mut pieces = Vec::new();
    let mut cont = 0;
    for i in 0..npacket {
        let mut data = Vec::new();
        if i == 0 {
            data.extend_from_slice(&cat(&[&[0, 0, 0, 0], &le(count as u32), &le(count as u32)]));
        } else {
            data.extend_from_slice(&le(0));
        }
        for n in i * 14..(i * 14 + 14).min(count) {
            data.extend_from_slice(&entry(n));
        }
        if i == 0 {
            data.truncate(data.len() - 4);
        }
        pieces.push(ms::LadderChunk { ladder_type, total_size: total as u16, chunk_size: data.len() as u16, offset: cont as u16, data: Rest(data.clone()) });
        cont += data.len();
    }
    pieces
}

#[test]
fn pvpgn_ladder_pieces_assemble_like_the_classic_client() {
    let names: Vec<String> = (0..16).map(|i| if i == 13 { "ThirteenLetter".into() } else { format!("Hero{i:02}") }).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let pieces = pvpgn_ladder_pieces(&refs, 0x13);
    assert_eq!(pieces.len(), 2);
    assert_eq!((pieces[0].total_size, pieces[0].chunk_size, pieces[0].offset), (460, 400, 0));
    assert_eq!((pieces[1].chunk_size, pieces[1].offset), (60, 400));
    for piece in &pieces {
        let body = piece.to_body().unwrap();
        assert_eq!(&ms::LadderChunk::from_body(&body).unwrap(), piece);
    }
    let mut assembler = ms::LadderAssembler::new();
    assert_eq!(assembler.push(&pieces[0]).unwrap(), None);
    let (ladder_type, lists) = assembler.push(&pieces[1]).unwrap().unwrap();
    assert_eq!((ladder_type, lists.len()), (0x13, 1));
    let list = &lists[0];
    assert_eq!((list.rank_base, list.name_size, list.entries.len()), (0, 16, 16));
    assert_eq!(list.entries[0].name(), "Hero00");
    assert_eq!(list.entries[0].experience, 5000);
    assert_eq!((list.entries[0].class(), list.entries[0].level(), list.entries[0].stats & 0xffff), (1, 80, 0x21));
    assert_eq!(list.entries[13].name(), "ThirteenLett");
    assert_eq!(list.entries[15].name(), "Hero15");

    // A ladder of fewer than 16 entries: the client reads the count in the third word as
    // the name size, so the walk (the client's and ours) yields misaligned entries after the
    // first. Only a full ladder of 16 reads right from PvPGN.
    let short = pvpgn_ladder_pieces(&refs[..10], 0x13);
    assert_eq!(short.len(), 1);
    let (_, lists) = ms::LadderAssembler::new().push(&short[0]).unwrap().unwrap();
    assert_eq!((lists.len(), lists[0].name_size, lists[0].entries.len()), (1, 10, 10));
    assert_eq!(lists[0].entries[0].name(), "Hero00");
    assert_ne!(lists[0].entries[1].name(), "Hero01");
}

#[test]
fn bnftp_request_and_reply_are_byte_exact() {
    let request = bnftp::Request::new(bc::PLATFORM_IX86, bc::PRODUCT_D2XP, "CheckRevision.mpq");
    let bytes = request.to_body().unwrap();
    let expected = cat(&[&[0x32, 0], &[0x00, 0x01], b"68XI", b"PX2D", &[0; 12], &[0; 8], b"CheckRevision.mpq\0"]);
    assert_eq!(bytes, expected);
    assert_eq!(bnftp::Request::from_body(&bytes).unwrap(), request);
    let parsed = kfq::BnftpRequest::decode(&bytes).unwrap();
    assert!(parsed.trailing.is_empty());
    assert_eq!(parsed.encode(), bytes);
    assert_eq!((parsed.request_length, parsed.protocol_version), (0x32, 0x0100));

    let reply = bnftp::ReplyHeader { file_size: 3, filetime: 7, filename: "CheckRevision.mpq".into(), ..Default::default() }.sized().unwrap();
    let bytes = reply.to_body().unwrap();
    assert_eq!(bytes, cat(&[&[0x2a, 0], &[0, 0], &le(3), &[0; 8], &7u64.to_le_bytes(), b"CheckRevision.mpq\0"]));
    assert_eq!(bnftp::declared_header_length(&bytes), Some(bytes.len()));
    assert_eq!(bnftp::ReplyHeader::from_body(&bytes).unwrap(), reply);
    let parsed = kfr::BnftpReply::decode(&bytes).unwrap();
    assert!(parsed.trailing.is_empty());
    assert_eq!(parsed.encode(), bytes);
    assert_eq!(parsed.file_size, 3);
}

#[test]
fn statstrings_parse_like_the_character_select() {
    let summary = statstring::parse_character(&sorceress_blob()).unwrap();
    assert_eq!((summary.class, summary.level, summary.act), (1, 42, 0));
    assert!(summary.expansion() && !summary.hardcore() && !summary.dead() && !summary.ladder());
    assert_eq!(summary.title_progression(), 3);
    assert_eq!(summary.guild_tag, b"14");
    let chat = statstring::parse_chat(&cat(&[b"PX2D", b"Local D2,Wire,", &sorceress_blob()])).unwrap();
    assert_eq!(&chat.product, b"PX2D");
    assert_eq!((chat.realm.as_deref(), chat.character.as_deref()), (Some("Local D2"), Some("Wire")));
    assert_eq!(chat.summary.unwrap().level, 42);
    assert_eq!(statstring::parse_chat(b"PX2D").unwrap().realm, None);
    assert!(statstring::parse_character(&[0x80; 10]).is_none());
}

#[test]
fn malformed_input_is_refused() {
    assert_eq!(split_bncs(b"\xff\x25\x08\x00\x01").unwrap(), None);
    assert!(split_bncs(b"\xfe\x25\x08\x00").is_err());
    assert!(split_bncs(b"\xff\x25\x03\x00").is_err());
    assert!(split_mcp(b"\x02\x00\x01").is_err());
    assert!(matches!(BncsServer::decode(0x25, &[1, 2, 3, 4, 5]), Err(WireError::Trailing { extra: 1 })));
    assert!(matches!(BncsServer::decode(0x0a, b"Wire"), Err(WireError::Unterminated { .. })));
    assert!(matches!(McpServer::decode(0x19, &[1, 0, 1, 0, 0, 0, 0xff, 0xff]), Err(WireError::Truncated { .. })));
    // 0x5E (SID_WARDEN) has no codec: Diablo II clients do not use it.
    assert_eq!(BncsServer::decode(0x5e, b"x.mpq\0").unwrap(), BncsServer::Other { id: 0x5e, body: b"x.mpq\0".to_vec() });
    assert!(bc::ChatCommand { text: "a\0b".into() }.to_body().is_err());
    assert!(bc::ChatCommand { text: "\u{263a}".into() }.to_body().is_err());
    assert_eq!(bc::ChatCommand { text: "\u{e9}".into() }.to_body().unwrap(), b"\xe9\0");
    assert!(bncs_frame(0x0e, &vec![b'a'; 65532]).is_err());
    assert!(bs::ChannelList { channels: vec![String::new()] }.to_body().is_err());
    assert!(bs::ReadUserData { num_accounts: 1, num_keys: 1, request_id: 0, values: vec![] }.to_body().is_err());
}

#[test]
fn every_modelled_id_has_a_schema_case_or_an_empty_body() {
    // Ids without a layout case carry an empty body.
    let empty_client = [0x00u8, 0x02, 0x10, 0x1f, 0x40, 0x57, 0x65];
    for id in BncsClient::IDS {
        assert!(kbc::sid::name(i64::from(*id)).is_some(), "BNCS client id {id:#04x} missing from the schema enum");
        if empty_client.contains(id) {
            assert!(BncsClient::decode(*id, b"").is_ok());
        }
    }
    for id in BncsServer::IDS {
        assert!(kbs::sid::name(i64::from(*id)).is_some(), "BNCS server id {id:#04x} missing from the schema enum");
    }
    for id in McpClient::IDS {
        assert!(kmc::mcp::name(i64::from(*id)).is_some(), "MCP client id {id:#04x} missing from the schema enum");
    }
    for id in McpServer::IDS {
        assert!(kms::mcp::name(i64::from(*id)).is_some(), "MCP server id {id:#04x} missing from the schema enum");
    }
}

/// Ladder entry flags as clients read them and PvPGN sends them.
#[test]
fn ladder_entry_flags_follow_the_classic_client() {
    let entry = |stats: u32| ms::LadderEntry { experience: 0, stats, name: b"x".to_vec() };
    // Paladin, died, hardcore, expansion, 10 acts, level 75.
    let e = entry(0x3 | 0x10 | 0x20 | 0x40 | (10 << 8) | (75 << 16));
    assert_eq!((e.class(), e.died(), e.hardcore(), e.expansion(), e.title_progress(), e.level()), (3, true, true, true, 10, 75));
    let e = entry(0x20);
    assert!(e.hardcore() && !e.expansion() && !e.died());
    let e = entry(0x40);
    assert!(e.expansion() && !e.hardcore());
}
/// BNCS 0x02 SID_STOPADV and 0x4B SID_EXTRAWORK, and the MCP server 0x00 message. Layouts: BNETDocs
/// (public protocol documentation).
#[test]
fn stop_adv_extra_work_and_the_mcp_no_op_are_byte_exact() {
    check_bncs_client(bc::StopAdv {}.into(), b"");
    // What a client sends: game type 1, length 4, then the locale file's version byte as a dword.
    check_bncs_client(bc::ExtraWork { game_type: 1, work: vec![0x0e, 0, 0, 0] }.into(), &hex("0100 0400 0e000000"));
    check_bncs_client(bc::ExtraWork { game_type: 1, work: vec![] }.into(), &hex("0100 0000"));
    assert!(matches!(BncsClient::decode(0x4b, &hex("0100 0400 0e00")), Err(WireError::Truncated { .. })));
    assert!(matches!(BncsClient::decode(0x4b, &hex("0100 0100 0e 00")), Err(WireError::Trailing { extra: 1 })));
    assert!(bc::ExtraWork { game_type: 1, work: vec![0; 0x1_0000] }.to_body().is_err());
    check_mcp_server(ms::NoOp { body: Rest(vec![]) }.into(), b"");
    check_mcp_server(ms::NoOp { body: Rest(vec![7, 7]) }.into(), &[7, 7]);
}

/// Every BNCS and MCP id a classic client sends or accepts has a codec.
#[test]
fn every_id_the_classic_client_uses_has_a_codec() {
    let mut bncs_sent: Vec<u8> = vec![
        0x00, 0x02, 0x06, 0x07, 0x09, 0x0a, 0x0b, 0x0c, 0x0e, 0x10, 0x12, 0x15, 0x16, 0x1c, 0x1e, 0x1f, 0x21, 0x22,
        0x25, 0x26, 0x27, 0x29, 0x31, 0x33, 0x3a, 0x3d, 0x3e, 0x40, 0x41, 0x42, 0x46, 0x4b, 0x5d,
    ];
    bncs_sent.extend(0x50..=0x5b);
    let bncs_handled: Vec<u8> = vec![
        0x00, 0x04, 0x05, 0x06, 0x07, 0x09, 0x0a, 0x0b, 0x0f, 0x15, 0x1c, 0x1d, 0x20, 0x25, 0x26, 0x28, 0x29, 0x2a,
        0x31, 0x33, 0x3a, 0x3d, 0x3e, 0x40, 0x41, 0x42, 0x46, 0x4a, 0x4c, 0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59,
    ];
    let mut mcp_sent: Vec<u8> = (0x01..=0x13).filter(|id| *id != 0x0e).collect();
    mcp_sent.extend([0x16, 0x18, 0x19]);
    let mut mcp_handled: Vec<u8> = (0x00..=0x12).collect();
    mcp_handled.extend([0x14, 0x17, 0x18, 0x19]);
    for (ids, modelled, what) in [
        (&bncs_sent, BncsClient::IDS, "BNCS client"),
        (&bncs_handled, BncsServer::IDS, "BNCS server"),
        (&mcp_sent, McpClient::IDS, "MCP client"),
        (&mcp_handled, McpServer::IDS, "MCP server"),
    ] {
        let missing: Vec<String> = ids.iter().filter(|id| !modelled.contains(*id)).map(|id| format!("{id:#04x}")).collect();
        assert!(missing.is_empty(), "{what} ids a classic client uses without a codec: {missing:?}");
    }
}

#[test]
fn private_terror_zones_use_one_envelope_and_the_existing_game_layouts() {
    let nonce = 0x1234_5678;
    let query = check_mcp_client(mc::TerrorZones::Eligibility { nonce }.into(), b"\x01\x01\x78\x56\x34\x12");
    assert_eq!(query.opcode, 0xe3);
    let kmc::McpClientBody::TerrorZones(body) = query.body else { panic!("eligibility request") };
    assert_eq!((body.op, body.nonce, body.enabled, body.game.is_some()), (1, nonce, None, false));
    let characters = vec![
        ms::TerrorCharacter { name: "First-One".into(), mask: 0 },
        ms::TerrorCharacter { name: "Foo_2".into(), mask: 7 },
    ];
    let reply = check_mcp_server(
        ms::TerrorZones::Eligibility { nonce, result: 0, characters }.into(),
        b"\x01\x01\x78\x56\x34\x12\0\0\0\0\x02First-One\0\0Foo_2\0\x07",
    );
    assert_eq!(reply.opcode, 0xe3);
    let kms::McpServerBody::TerrorZones(body) = reply.body else { panic!("eligibility response") };
    assert_eq!(body.eligibility.unwrap().characters[1].mask, 7);
    assert!(body.game.is_none());
    check_mcp_server(
        ms::TerrorZones::Eligibility { nonce, result: 0x12, characters: Vec::new() }.into(),
        b"\x01\x01\x78\x56\x34\x12\x12\0\0\0\0",
    );

    let game = mc::CreateGame {
        request_id: 0x1234, difficulty: mc::difficulty::HELL, unknown: 1, level_difference: 0xff, max_players: 8,
        game_name: "Game".into(), password: "pass".into(), description: "desc".into(),
    };
    let ordinary = b"\x34\x12\0\x20\0\0\x01\xff\x08Game\0pass\0desc\0";
    check_mcp_client(game.clone().into(), ordinary);
    for enabled in [false, true] {
        let request = check_mcp_client(
            mc::TerrorZones::Create { nonce, enabled, game: game.clone() }.into(),
            &cat(&[b"\x01\x02\x78\x56\x34\x12", &[u8::from(enabled)], ordinary]),
        );
        let kmc::McpClientBody::TerrorZones(body) = request.body else { panic!("create request") };
        assert_eq!((body.enabled, body.game.unwrap().request_id), (Some(u8::from(enabled)), 0x1234));
    }
    let game = ms::CreateGame { request_id: 0x1234, game_token: 7, unknown: 2, result: 0x1f };
    let ordinary = b"\x34\x12\x07\0\x02\0\x1f\0\0\0";
    check_mcp_server(game.clone().into(), ordinary);
    check_mcp_server(ms::TerrorZones::Create { nonce, game }.into(), &cat(&[b"\x01\x02\x78\x56\x34\x12", ordinary]));
}

#[test]
fn private_terror_zones_reject_bad_headers_choices_and_rosters() {
    let id = mc::TERROR_ZONES_ID;
    let query = [1, 1, 0, 0, 0, 0];
    for bytes in [&[2, 1, 0, 0, 0, 0][..], &[1, 0, 0, 0, 0, 0], &[1, 3, 0, 0, 0, 0], &query[..5]] {
        assert!(McpClient::decode(id, bytes).is_err());
        assert!(kmc::McpClient::decode(&mcp_frame(id, bytes).unwrap()).is_err());
        let reply = cat(&[bytes, &[0; 5]]);
        assert!(McpServer::decode(id, &reply).is_err());
        assert!(kms::McpServer::decode(&mcp_frame(id, &reply).unwrap()).is_err());
    }
    assert!(McpClient::decode(id, &cat(&[&query, &[0]])).is_err());
    let mut create = cat(&[&[1, 2, 0, 0, 0, 0, 2], &[0; 12]]);
    assert!(McpClient::decode(id, &create).is_err());
    assert!(kmc::McpClient::decode(&mcp_frame(id, &create).unwrap()).is_err());
    create[6] = 0;
    for n in 0..create.len() {
        assert!(McpClient::decode(id, &create[..n]).is_err());
    }
    assert!(McpClient::decode(id, &create).is_ok());
    assert!(McpClient::decode(id, &cat(&[&create, &[0]])).is_err());
    let answer = cat(&[&create[..6], &[0; 10]]);
    for n in 0..answer.len() {
        assert!(McpServer::decode(id, &answer[..n]).is_err());
    }
    assert!(McpServer::decode(id, &cat(&[&answer, &[0]])).is_err());

    let roster = |result, characters| ms::TerrorZones::Eligibility { nonce: 0, result, characters };
    let mut characters: Vec<_> = (0..64).map(|i| ms::TerrorCharacter {
        name: format!("Character{i:06}"), mask: i & 7,
    }).collect();
    let max = roster(0, characters.clone());
    let bytes = max.to_body().unwrap();
    assert_eq!(ms::TerrorZones::from_body(&bytes).unwrap(), max);
    assert!(roster(1, characters.clone()).to_body().is_err());
    characters.push(ms::TerrorCharacter { name: "Extra".into(), mask: 1 });
    assert!(roster(0, characters).to_body().is_err());
    for (name, mask) in [("", 1), ("MiXeD", 1), ("space x", 2), ("?", 2), ("1234567890123456", 3), ("Valid", 8)] {
        let list = vec![
            ms::TerrorCharacter { name: "Mixed".into(), mask: 1 },
            ms::TerrorCharacter { name: name.into(), mask },
        ];
        assert!(roster(0, list).to_body().is_err());
        let input = cat(&[&query, &[0, 0, 0, 0, 2], b"Mixed\0\x01", name.as_bytes(), &[0, mask]]);
        assert!(McpServer::decode(id, &input).is_err());
    }
    for suffix in [&[1, 0, 0, 0, 1, b'X', 0, 1][..], &[0, 0, 0, 0, 65], &[0, 0, 0, 0, 1, b'X'], &[0; 6]] {
        assert!(McpServer::decode(id, &cat(&[&query, suffix])).is_err());
    }
}
