use d2_bnet::layout::{bncs_logon_realm::BncsLogonRealm, mcp_create_game::McpCreateGame};
use d2_bnet::realm::{CreateGame, write_realm_logon};

#[test]
fn mcp_create_game_matches_schema_and_wire() {
    let request = CreateGame {
        request_id: 2,
        difficulty: 0x1000,
        level_difference: 255,
        max_players: 8,
        name: "Test",
        password: "",
        description: "Hello",
    };
    let mut bytes = Vec::new();
    request.write(&mut bytes).unwrap();
    assert_eq!(
        bytes,
        b"\x18\x00\x03\x02\x00\x00\x10\x00\x00\x01\xff\x08Test\0\0Hello\0"
    );
    let parsed = McpCreateGame::decode(&bytes).unwrap();
    assert!(parsed.trailing.is_empty() && parsed.body_rest.is_empty());
    assert_eq!(parsed.encode(), bytes);
    let body = &parsed.body;
    assert_eq!((body.request_id, body.difficulty), (request.request_id, request.difficulty));
    assert_eq!((body.level_difference, body.max_players), (request.level_difference, request.max_players));
    assert_eq!(
        (body.game_name.as_slice(), body.password.as_slice(), body.description.as_slice()),
        (&b"Test"[..], &b""[..], &b"Hello"[..])
    );
    bytes[0] -= 1;
    assert!(McpCreateGame::decode(&bytes).is_err());
    let mut output = Vec::new();
    assert!(
        CreateGame {
            description: "in\0valid",
            ..request
        }
        .write(&mut output)
        .is_err()
    );
    assert!(output.is_empty());
}

#[test]
fn bncs_realm_logon_matches_schema_and_wire() {
    let mut bytes = Vec::new();
    write_realm_logon(&mut bytes, 1, &[0xaa; 20], "Test").unwrap();
    assert_eq!(
        bytes,
        [
            b"\xff\x3e\x21\0\x01\0\0\0".as_slice(),
            &[0xaa; 20],
            b"Test\0"
        ]
        .concat()
    );
    let parsed = BncsLogonRealm::decode(&bytes).unwrap();
    assert!(parsed.trailing.is_empty() && parsed.body_rest.is_empty());
    assert_eq!(parsed.encode(), bytes);
    let body = &parsed.body;
    assert_eq!(body.client_token, 1);
    assert_eq!(body.password_hash.as_slice(), &[0xaa; 20]);
    assert_eq!(body.realm_title.as_slice(), b"Test");
}
