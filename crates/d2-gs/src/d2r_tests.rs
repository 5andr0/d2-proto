use super::*;
use std::io::Cursor;

const PROFILE: Profile = Profile::new(95032, ALL_CAPABILITIES);

#[derive(Default)]
struct Duplex {
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = buf.len().min(1);
        self.input.read(&mut buf[..n])
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(2);
        self.output.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn wire(bytes: impl Into<Vec<u8>>) -> Duplex {
    Duplex { input: Cursor::new(bytes.into()), ..Default::default() }
}

#[test]
fn raw_profile_blocks_work_with_short_reads_before_the_greeting() {
    for build in [93847, 95032] {
        for caps in [
            REQUIRED_CAPABILITIES,
            15,
            31,
            REQUIRED_CAPABILITIES | CAP_MONSTER_STATUS,
            REQUIRED_CAPABILITIES | CAP_HIRELING_SPEEDS,
            REQUIRED_CAPABILITIES | CAP_DIFFICULTY_SCALING,
            REQUIRED_CAPABILITIES | CAP_MOD_PROTOCOL,
            ALL_CAPABILITIES,
        ] {
            let p = Profile::new(build, caps);
            let hello = p.hello().unwrap();
            assert_eq!(&hello[..8], b"D2RX\x01\0\x01\0");
            assert_eq!(&hello[8..12], &build.to_le_bytes());
            assert_eq!(&hello[12..16], &105u32.to_le_bytes());
            assert_eq!(&hello[16..20], &caps.to_le_bytes());
            assert_eq!(&hello[20..24], &2u32.to_le_bytes());
            let mut select = hello;
            select[4] = 2;
            let mut result = hello;
            result[4] = 3;
            let mut server_input = select.to_vec();
            let mut expected_server_output = [hello, result].concat();
            if p.supports(CAP_MOD_PROTOCOL) {
                server_input.extend(ModHandshake::default().encode().unwrap());
                expected_server_output.extend(ModManifest::default().encode().unwrap());
                expected_server_output.extend(ModReject::accepted().encode().unwrap());
            }
            let mut server = wire(server_input.clone());
            negotiate_server(&mut server, p).unwrap();
            assert_eq!(server.output, expected_server_output);
            let negotiated_len = server.output.len() as u64;
            server.output.extend_from_slice(&[0xAF, 1]);
            let mut client = wire(server.output);
            negotiate_client(&mut client, p).unwrap();
            assert_eq!(client.input.position(), negotiated_len);
            assert_eq!(client.output, server_input);
        }
    }
}

#[test]
fn existing_layout_cannot_silently_discard_the_zone_choice() {
    let mut old = PROFILE.hello().unwrap();
    old[20..24].copy_from_slice(&1u32.to_le_bytes());
    assert!(PROFILE.select(&old).is_err());
    old[4] = SELECT;
    let (answer, accepted) = PROFILE.answer(&old).unwrap();
    assert!(!accepted);
    assert_eq!(answer[5], 5);
}

#[cfg(all(feature = "client", feature = "server"))]
#[test]
fn native_create_sets_only_the_zone_byte_and_keeps_legacy_values_opaque() {
    use crate::d2gs_messages::{ClientMessage, c2s};

    let request = c2s::NewGame {
        game_name: b"NativeGame".to_vec(),
        client_name: b"FirstCharacter".to_vec(),
        game_flags: 0x0010_1004,
        difficulty: 1,
        unused_2b: 41,
        unused_2c: -67,
        locale: 7,
        ..Default::default()
    };
    let legacy = ClientMessage::NewGame(request.clone()).encode();
    assert_eq!(legacy.len(), 46);
    assert_eq!(&legacy[43..], &[41, 189, 7]);
    for value in i8::MIN..=i8::MAX {
        let mut bytes = legacy.clone();
        bytes[43] = value as u8;
        let decoded = ClientMessage::decode(&bytes).unwrap();
        assert_eq!(decoded.encode(), bytes);
        let ClientMessage::NewGame(game) = decoded else { panic!("expected game creation") };
        if matches!(value, 0 | 1) {
            let enabled = value == 1;
            assert_eq!(game.d2r_terror_zones().unwrap(), enabled);
            assert_eq!(ClientMessage::NewGame(request.clone().with_d2r_terror_zones(enabled)).encode(), bytes);
        } else {
            assert_eq!(game.d2r_terror_zones().unwrap_err().kind(), ErrorKind::InvalidData);
        }
    }
}

#[test]
fn monster_status_and_hireling_speeds_require_an_exact_profile_match() {
    assert_eq!(CAP_MONSTER_STATUS, 16);
    assert_eq!(CAP_HIRELING_SPEEDS, 128);
    assert_eq!(CAP_DIFFICULTY_SCALING, 256);
    assert_eq!(CAP_MOD_PROTOCOL, 512);
    assert_eq!(ALL_CAPABILITIES, 927);
    for without_caps in [
        15,
        31,
        ALL_CAPABILITIES & !CAP_MONSTER_STATUS,
        ALL_CAPABILITIES & !CAP_HIRELING_SPEEDS,
        ALL_CAPABILITIES & !CAP_DIFFICULTY_SCALING,
        ALL_CAPABILITIES & !CAP_MOD_PROTOCOL,
    ] {
        let without = Profile::new(PROFILE.build, without_caps);
        for (host, client) in [(PROFILE, without), (without, PROFILE)] {
            assert!(client.select(&host.hello().unwrap()).is_err());
            let selection = client.select(&client.hello().unwrap()).unwrap();
            let (result, accepted) = host.answer(&selection).unwrap();
            assert!(!accepted);
            assert_eq!(result[5], 4);
            assert_eq!(client.accepted(&result).unwrap_err().kind(), ErrorKind::ConnectionRefused);
        }
    }
}

#[test]
fn every_mismatch_stops_before_character_bytes() {
    let hello = PROFILE.hello().unwrap();
    let select = PROFILE.select(&hello).unwrap();
    for (offset, status) in [(6, 1), (8, 2), (12, 3), (16, 4), (20, 5)] {
        let mut bad = select;
        bad[offset] ^= 1;
        let mut host = wire(bad);
        assert!(negotiate_server(&mut host, PROFILE).is_err());
        assert_eq!(&host.output[..24], &hello);
        assert_eq!(host.output.len(), 48);
        assert_eq!(host.output[29], status);
        let mut client = wire(host.output);
        assert_eq!(negotiate_client(&mut client, PROFILE).unwrap_err().kind(), ErrorKind::ConnectionRefused);
        assert_eq!(client.output, select);
        bad[4] = HELLO;
        let mut client = wire(bad);
        assert!(negotiate_client(&mut client, PROFILE).is_err());
        assert!(client.output.is_empty());
    }
}

#[test]
fn malformed_and_classic_profiles_never_negotiate() {
    let hello = PROFILE.hello().unwrap();
    let select = PROFILE.select(&hello).unwrap();
    for i in 0..PROFILE_LEN {
        assert!(PROFILE.select(&hello[..i]).is_err());
        assert!(PROFILE.answer(&select[..i]).is_err());
    }
    assert!(PROFILE.select(&[&hello[..], &[1]].concat()).is_err());
    for off in [0, 3, 4, 5] {
        let mut bad = hello;
        bad[off] ^= 1;
        assert!(PROFILE.select(&bad).is_err());
    }
    assert!(PROFILE.accepted(&select).is_err());
    assert!(PROFILE.answer(&hello).is_err());
    for invalid in [Profile::new(95031, ALL_CAPABILITIES), Profile::new(95032, 1), Profile::new(95032, 63),
        Profile { layout: 1, ..PROFILE }, Profile { save_version: 104, ..PROFILE }] {
        let mut conn = wire([]);
        assert!(negotiate_server(&mut conn, invalid).is_err());
        assert!(conn.output.is_empty());
    }
    let mut conn = wire([0xAF, 1]);
    assert_eq!(negotiate_client(&mut conn, PROFILE).unwrap_err().kind(), ErrorKind::InvalidData);
    assert_eq!(conn.input.position(), 1);
    assert!(conn.output.is_empty());
}

#[test]
fn mod_handshake_accepts_valid_mods_and_rejects_missing_or_outdated() {
    let manifest = ModManifest {
        mods: vec![
            ModManifestEntry {
                channel_id: 1,
                mod_id: "better-axes".into(),
                min_version: "1.2.0".into(),
                required: true,
            },
            ModManifestEntry {
                channel_id: 2,
                mod_id: "optional-fx".into(),
                min_version: "0.5.0".into(),
                required: false,
            },
        ],
    };

    // Accepted flow: client has required mod >= min_version, omits optional mod.
    let hello = PROFILE.hello().unwrap();
    let select = PROFILE.select(&hello).unwrap();
    let ok_handshake = ModHandshake {
        mods: vec![ClientModEntry { mod_id: "better-axes".into(), version: "1.3.1".into() }],
        refusal_reason: None,
    };
    let mut server = wire([select.as_slice(), &ok_handshake.encode().unwrap()].concat());
    let received = negotiate_server_with_mods(&mut server, PROFILE, &manifest).unwrap();
    assert_eq!(received, ok_handshake);
    server.output.extend_from_slice(&[0xAF, 1]);
    let mut client = wire(server.output);
    let got_manifest = negotiate_client_with_mods(
        &mut client,
        PROFILE,
        &[
            ClientModEntry { mod_id: "better-axes".into(), version: "1.3.1".into() },
            ClientModEntry { mod_id: "client-only-ragdoll".into(), version: "1.0.0".into() },
        ],
    )
    .unwrap();
    assert_eq!(got_manifest, manifest);
    let mut greeting = [0u8; 2];
    client.input.read_exact(&mut greeting).unwrap();
    assert_eq!(greeting, [0xAF, 1]);

    // Rejected flow: client missing required mod.
    let bad_handshake = ModHandshake::default();
    let mut server_bad = wire([select.as_slice(), &bad_handshake.encode().unwrap()].concat());
    let err = negotiate_server_with_mods(&mut server_bad, PROFILE, &manifest).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    let mut client_bad = wire(server_bad.output);
    let client_err = negotiate_client_with_mods(&mut client_bad, PROFILE, &[]).unwrap_err();
    match client_err {
        ModNegotiationError::Rejected(reject) => {
            assert!(!reject.accepted);
            assert_eq!(reject.issues.len(), 1);
            assert_eq!(reject.issues[0].reason, ModRejectReason::Missing);
            assert_eq!(reject.issues[0].mod_id, "better-axes");
            assert_eq!(reject.issues[0].min_version, "1.2.0");
        }
        other => panic!("expected ModNegotiationError::Rejected, got {other:?}"),
    }
}

#[test]
fn realm_proof_v2_handshake_and_v1_rejection() {
    let proof_profile = Profile::extended_114d_proof();
    let hello = proof_profile.hello().unwrap();
    let select = proof_profile.select(&hello).unwrap();
    let challenge = ProofChallenge::new(60, [0x44; 32]);
    let pres = ProofPresentation::new(vec![0xAB; PROOF_SIZE], vec![0xCD; 64], [0xEF; 20]);

    // 1. Valid v2 handshake succeeds and stops cleanly right before 0xAF greeting.
    let mut server = wire([select.as_slice(), &pres.encode().unwrap()].concat());
    let received = negotiate_server_with_proof(&mut server, proof_profile, &challenge, |got| {
        assert_eq!(got, &pres);
        ProofResult::accepted()
    })
    .unwrap();
    assert_eq!(received, pres);
    let handshake_len = server.output.len() as u64;
    server.output.extend_from_slice(&[0xAF, 1]);
    let mut client = wire(server.output);
    let got_challenge = negotiate_client_with_proof(&mut client, proof_profile, |ch| {
        assert_eq!(ch, &challenge);
        Ok(pres.clone())
    })
    .unwrap();
    assert_eq!(got_challenge, challenge);
    assert_eq!(client.input.position(), handshake_len);

    // 2. Version 1 presentation is refused by server with ProofStatus::VersionMismatch (no fallback).
    let v1_pres_bytes = [PROOF_OPCODE, PROOF_ACTION_PRESENTATION, 1, 0, 0x1D, 0x10];
    let mut server_v1 = wire([select.as_slice(), &v1_pres_bytes].concat());
    let err = negotiate_server_with_proof(&mut server_v1, proof_profile, &challenge, |_| {
        panic!("v1 presentation must fail before verify callback")
    })
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
    // Server wrote: HELLO (24) + RESULT (24) + Challenge (38) + ProofResult(VersionMismatch).
    let res = ProofResult::decode(&server_v1.output[24 + 24 + CHALLENGE_LEN..]).unwrap();
    assert_eq!(res.status, ProofStatus::VersionMismatch);
}
