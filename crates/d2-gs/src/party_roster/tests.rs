//! Frames in the layouts of the module note.
use super::*;

fn join(player: u32, class: u8, name: &str, level: u16, party: u16, tag: &str, guild: &str) -> Vec<u8> {
    let mut p = vec![SRV_PLAYER_JOIN, 0, 0];
    p.extend_from_slice(&player.to_le_bytes());
    p.push(class);
    let mut n = [0u8; 16];
    n[..name.len()].copy_from_slice(name.as_bytes());
    p.extend_from_slice(&n);
    for v in [level, party, 0, 0, 0] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    assert_eq!(p.len(), PLAYER_JOIN_FIXED_LEN);
    for s in [tag, guild] {
        p.extend_from_slice(s.as_bytes());
        p.push(0);
    }
    let len = p.len() as u16;
    p[1..3].copy_from_slice(&len.to_le_bytes());
    p
}

fn update(player: u32, party: u16, level: u16, flags: u16, state: u16) -> Vec<u8> {
    let mut p = vec![SRV_ROSTER_UPDATE];
    p.extend_from_slice(&player.to_le_bytes());
    for v in [party, level, flags, state] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p
}

fn relation_msg(from: u32, to: u32, flags: u16) -> Vec<u8> {
    let mut p = vec![SRV_RELATION];
    p.extend_from_slice(&from.to_le_bytes());
    p.extend_from_slice(&to.to_le_bytes());
    p.extend_from_slice(&flags.to_le_bytes());
    p
}

fn packet(bytes: &[u8]) -> RosterPacket {
    match decode(bytes) {
        Decoded::Frame(Some(p), n) if n == bytes.len() => p,
        other => panic!("{other:?}"),
    }
}

#[test]
fn frames_have_the_size_table_lengths() {
    let j = join(7, 3, "Paly", 24, NO_PARTY, "", "");
    assert_eq!(j.len(), 0x24, "two empty guild strings after the fixed part");
    assert_eq!(update(7, 1, 2, 3, 4).len(), ROSTER_UPDATE_LEN);
    assert_eq!(relation_msg(1, 2, 8).len(), RELATION_LEN);
    for (bytes, len) in [
        (vec![SRV_PLAYER_LEFT, 7, 0, 0, 0], PLAYER_LEFT_LEN),
        (vec![SRV_PARTY_STATE, 7, 0, 0, 0, 2], PARTY_STATE_LEN),
        (vec![SRV_PARTY_ASSIGN, 7, 0, 0, 0, 3, 0], PARTY_ASSIGN_LEN),
    ] {
        assert_eq!(bytes.len(), len);
        assert!(matches!(decode(&bytes), Decoded::Frame(Some(_), n) if n == len));
        assert_eq!(decode(&bytes[..len - 1]), Decoded::Incomplete);
    }
    assert_eq!(decode(&[0x59, 0, 0]), Decoded::NotRoster);
    assert_eq!(decode(&[]), Decoded::NotRoster);
}

#[test]
fn player_join_reads_the_fixed_fields_and_both_guild_strings() {
    let bytes = join(0x0102_0304, 3, "Paly", 24, 2, "TAG", "The Guild");
    let RosterPacket::Join(j) = packet(&bytes) else { panic!() };
    assert_eq!((j.player, j.class, j.name.as_slice(), j.level, j.party), (0x0102_0304, 3, b"Paly".as_slice(), 24, 2));
    assert_eq!((j.guild_tag.as_slice(), j.guild_name.as_slice()), (b"TAG".as_slice(), b"The Guild".as_slice()));
    // The length field frames the message: a following message stays intact.
    let mut stream = bytes.clone();
    stream.extend_from_slice(&[SRV_PLAYER_LEFT, 1, 0, 0, 0]);
    assert!(matches!(decode(&stream), Decoded::Frame(Some(RosterPacket::Join(_)), n) if n == bytes.len()));
    assert_eq!(decode(&bytes[..bytes.len() - 1]), Decoded::Incomplete);
    assert_eq!(decode(&bytes[..2]), Decoded::Incomplete);
}

#[test]
fn bad_player_join_lengths() {
    // Shorter than the fixed part: consumed as Other, the stream stays framed.
    let mut short = vec![SRV_PLAYER_JOIN, 8, 0, 1, 2, 3, 4, 5];
    assert_eq!(decode(&short), Decoded::Frame(None, 8));
    short[1] = 2;
    assert!(matches!(decode(&short), Decoded::Invalid(_)), "a length under 3 cannot advance");
    let long = [SRV_PLAYER_JOIN, 0x23, 0x01];
    assert!(matches!(decode(&long), Decoded::Invalid(_)), "longer than the longest 0x5B");
}

#[test]
fn the_roster_keeps_join_order_and_the_latest_values() {
    let mut r = PartyRoster::new();
    r.set_local(1);
    for b in [join(1, 1, "Me", 10, NO_PARTY, "", ""), join(2, 3, "Paly", 24, NO_PARTY, "", ""), join(3, 6, "Sin", 30, NO_PARTY, "", "")] {
        r.apply(&packet(&b));
    }
    assert_eq!(r.members().iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Me", "Paly", "Sin"]);
    // A level up and a party: 0x75 after the 0x5B wins; 0x8D sets the party.
    r.apply(&packet(&update(2, 5, 25, relation::LOOT, 1)));
    r.apply(&packet(&[SRV_PARTY_ASSIGN, 1, 0, 0, 0, 5, 0]));
    let p = r.member(2).unwrap();
    assert_eq!((p.level, p.party(), p.party_state), (25, Some(5), Some(1)));
    assert_eq!(r.member(1).unwrap().party(), Some(5));
    assert_eq!(r.member(3).unwrap().party(), None);
    // 0x8B replaces the party state.
    r.apply(&packet(&[SRV_PARTY_STATE, 3, 0, 0, 0, 2]));
    assert_eq!(r.member(3).unwrap().party_state.map(PartyState::from_raw), Some(PartyState::InvitedBy));
    // A repeated 0x5B replaces in place; its own values are newer than the earlier 0x75.
    r.apply(&packet(&join(2, 3, "Paly", 26, 5, "", "")));
    assert_eq!(r.members()[1].level, 26);
}

#[test]
fn updates_before_the_join_are_kept() {
    let mut r = PartyRoster::new();
    r.apply(&packet(&update(9, 4, 40, 0, 1)));
    r.apply(&packet(&join(9, 0, "Ama", 39, NO_PARTY, "", "")));
    // The 0x5B came later, so its values stand.
    assert_eq!((r.member(9).unwrap().level, r.member(9).unwrap().party()), (39, None));
    assert_eq!(r.member(9).unwrap().party_state, Some(1));
    r.apply(&packet(&update(9, 4, 41, 0, 1)));
    assert_eq!((r.member(9).unwrap().level, r.member(9).unwrap().party()), (41, Some(4)));
}

#[test]
fn local_flags_come_from_the_later_of_0x75_and_0x8c() {
    let mut r = PartyRoster::new();
    r.set_local(1);
    r.apply(&packet(&join(2, 3, "Paly", 24, NO_PARTY, "", "")));
    assert_eq!(r.flags(1, 2), None);
    r.apply(&packet(&relation_msg(1, 2, relation::HOSTILE)));
    assert_eq!(r.flags(1, 2), Some(relation::HOSTILE));
    r.apply(&packet(&update(2, NO_PARTY, 24, relation::SQUELCH, 0)));
    assert_eq!(r.flags(1, 2), Some(relation::SQUELCH));
    r.apply(&packet(&relation_msg(1, 2, relation::LOOT)));
    assert_eq!(r.flags(1, 2), Some(relation::LOOT));
    // Another player's flags toward the local player: 0x8C only (0x75 is the local player's view).
    assert_eq!(r.flags(2, 1), None);
    r.apply(&packet(&relation_msg(2, 1, relation::HOSTILE)));
    assert_eq!(r.flags(2, 1), Some(relation::HOSTILE));
}

#[test]
fn a_player_leaving_drops_its_entry_and_relations() {
    let mut r = PartyRoster::new();
    r.set_local(1);
    r.apply(&packet(&join(1, 1, "Me", 10, NO_PARTY, "", "")));
    r.apply(&packet(&join(2, 3, "Paly", 24, NO_PARTY, "", "")));
    r.apply(&packet(&relation_msg(2, 1, relation::HOSTILE)));
    r.apply(&packet(&update(2, NO_PARTY, 24, relation::LOOT, 0)));
    let before = r.revision();
    r.apply(&packet(&[SRV_PLAYER_LEFT, 2, 0, 0, 0]));
    assert!(r.revision() > before);
    assert_eq!(r.members().len(), 1);
    assert_eq!((r.flags(2, 1), r.flags(1, 2)), (None, None));
}

/// The world decoder (d2gs.rs) frames every roster message (0x5B, 0x5C, 0x75, 0x8B, 0x8C, 0x8D), so a multiplayer
/// join does not end the session.
#[test]
fn the_world_decoder_frames_roster_messages_in_a_stream() {
    use crate::d2gs::{decode_world, WorldEvent};
    let mut stream = join(2, 3, "Paly", 24, NO_PARTY, "T", "G");
    for m in [
        vec![SRV_PLAYER_LEFT, 2, 0, 0, 0],
        update(2, 1, 2, 3, 4),
        vec![SRV_PARTY_STATE, 2, 0, 0, 0, 1],
        relation_msg(1, 2, 8),
        vec![SRV_PARTY_ASSIGN, 2, 0, 0, 0, 1, 0],
    ] {
        stream.extend_from_slice(&m);
    }
    let mut at = 0;
    let mut kinds = Vec::new();
    while at < stream.len() {
        let (event, len) = decode_world(&stream[at..]).unwrap().expect("complete frame");
        let WorldEvent::Roster(p) = event else { panic!("{event:?}") };
        kinds.push(std::mem::discriminant(&p));
        at += len;
    }
    assert_eq!((at, kinds.len()), (stream.len(), 6));
    assert!(decode_world(&stream[..5]).unwrap().is_none(), "an incomplete 0x5B waits");
}

/// Client 0x5E in its 6-byte layout (type, GUID).
#[test]
fn party_commands_have_the_0x5e_layout() {
    let invite = PartyCommand { action: PartyAction::Invite, player: 0x0102_0304 };
    assert_eq!(invite.encode(), [0x5E, 6, 4, 3, 2, 1]);
    let accept = PartyCommand { action: PartyAction::Accept, player: 7 };
    assert_eq!(accept.encode(), [0x5E, 8, 7, 0, 0, 0]);
    let leave = PartyCommand { action: PartyAction::Leave, player: 0x1122_3344 };
    let mut out = Vec::new();
    leave.write(&mut out).unwrap();
    assert_eq!(out, [0x5E, 9, 0x44, 0x33, 0x22, 0x11]);
    for c in [invite, accept, leave] {
        assert_eq!(PartyCommand::decode(&c.encode()), Some(c));
    }
    assert_eq!(PartyCommand::decode(&[0x5E, 5, 7, 0, 0, 0]), None, "no 0x5E 5 handler");
    assert_eq!(PartyCommand::decode(&[0x5E, 6, 7, 0, 0]), None);
}

/// The server handlers' state checks (invite from state 0, accept from state 2),
/// the target checks and one request at a time.
#[test]
fn party_requests_follow_the_published_state_and_wait_for_the_answer() {
    let state = |player: u32, s: u8| packet(&[SRV_PARTY_STATE, player as u8, 0, 0, 0, s]);
    let mut r = PartyRoster::new();
    let mut q = PartyRequests::new();
    assert_eq!(q.request(&r, PartyAction::Invite, 2), Err(PartyRefusal::NoLocalPlayer));
    r.set_local(1);
    r.apply(&packet(&join(1, 1, "Me", 10, NO_PARTY, "", "")));
    r.apply(&packet(&join(2, 3, "Paly", 24, NO_PARTY, "", "")));
    r.apply(&packet(&join(3, 6, "Sin", 30, NO_PARTY, "", "")));
    assert_eq!(q.request(&r, PartyAction::Invite, 1), Err(PartyRefusal::SelfTarget));
    assert_eq!(q.request(&r, PartyAction::Invite, 9), Err(PartyRefusal::NotInRoster));
    assert_eq!(q.request(&r, PartyAction::Invite, 2), Err(PartyRefusal::State(None)), "no state published yet");
    r.apply(&state(2, 0));
    r.apply(&state(3, 2));
    assert_eq!(q.request(&r, PartyAction::Accept, 2), Err(PartyRefusal::State(Some(0))));
    let sent = q.request(&r, PartyAction::Invite, 2).unwrap();
    assert_eq!(sent.encode(), [0x5E, 6, 2, 0, 0, 0]);
    // Waiting: no second request, not even for another player, until the server re-sends Paly's state.
    assert_eq!(q.request(&r, PartyAction::Accept, 3), Err(PartyRefusal::Pending));
    r.apply(&state(3, 2));
    assert_eq!(q.request(&r, PartyAction::Accept, 3), Err(PartyRefusal::Pending), "another player's state is no answer");
    r.apply(&state(2, 4));
    assert_eq!(q.pending(&r), None);
    assert_eq!(q.request(&r, PartyAction::Invite, 2), Err(PartyRefusal::State(Some(4))), "already invited");
    assert_eq!(q.request(&r, PartyAction::Accept, 3).unwrap().encode(), [0x5E, 8, 3, 0, 0, 0]);
    // A failed write cancels; a target that left releases the wait too.
    q.cancel();
    assert_eq!(q.pending(&r), None);
    q.request(&r, PartyAction::Accept, 3).unwrap();
    r.apply(&packet(&[SRV_PLAYER_LEFT, 3, 0, 0, 0]));
    assert_eq!(q.pending(&r), None);
}

#[test]
fn leave_party_targets_the_local_guid_and_waits_for_local_membership_to_clear() {
    let mut roster = PartyRoster::new();
    let mut requests = PartyRequests::new();
    let local = 0x0102_0304;
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::NoLocalPlayer));
    roster.set_local(local);
    roster.apply(&packet(&join(2, 3, "Paly", 24, 0, "", "")));
    roster.apply(&packet(&join(3, 6, "Sin", 30, 0, "", "")));
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::NotInRoster));
    roster.apply(&packet(&join(local, 1, "Me", 10, NO_PARTY, "", "")));
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::NoSharedParty));
    roster.apply(&RosterPacket::PartyAssign { player: local, party: 7 });
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::NoSharedParty));
    roster.apply(&RosterPacket::PartyAssign { player: local, party: 0 });
    assert_eq!(requests.request(&roster, PartyAction::Leave, 2), Err(PartyRefusal::LeaveTarget));
    let sent = requests.request_leave(&roster).unwrap();
    assert_eq!(sent.encode(), [0x5E, 9, 4, 3, 2, 1]);
    assert_eq!(roster.member(local).unwrap().party(), Some(0));
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::Pending));
    assert_eq!(requests.request(&roster, PartyAction::Invite, 2), Err(PartyRefusal::Pending));
    roster.apply(&RosterPacket::PartyState { player: local, state: 1 });
    roster.apply(&RosterPacket::PartyAssign { player: 2, party: NO_PARTY });
    assert_eq!(requests.pending(&roster), Some(sent));

    roster.apply(&packet(&[SRV_PARTY_ASSIGN, 4, 3, 2, 1, 0xFF, 0xFF]));
    assert_eq!(requests.pending(&roster), None);
    assert_eq!(requests.request_leave(&roster), Err(PartyRefusal::NoSharedParty));
}

/// 0x01 game flags values: bit 0x800 alone decides; expansion (0x100000), ladder (0x200000) and
/// difficulty bits do not.
#[test]
fn the_game_flags_name_a_hardcore_game() {
    let game = |flags| crate::d2gs::GameFlags { difficulty: 2, flags, expansion: true, ladder: true };
    assert!(hardcore_game(&game(GAME_FLAG_HARDCORE)));
    assert!(hardcore_game(&game(0x0030_2800)));
    assert!(!hardcore_game(&game(0x0030_2000)));
    assert!(!hardcore_game(&game(0)));
}


#[test]
fn party_loot_uses_the_selected_guid_and_new_permission_only_in_hardcore() {
    use crate::d2gs::GameFlags;
    let game = |flags| GameFlags { difficulty: 0, flags, expansion: true, ladder: false };
    let hardcore = game(GAME_FLAG_HARDCORE);
    let softcore = game(0);
    let target = 0x0102_0304;
    let mut roster = PartyRoster::new();
    let mut requests = PartyLootRequests::default();
    assert_eq!(requests.request(&roster, &hardcore, target, true), Err(PartyLootRefusal::NoLocalPlayer));
    roster.set_local(1);
    assert_eq!(requests.request(&roster, &hardcore, 1, true), Err(PartyLootRefusal::InvalidTarget));
    assert_eq!(requests.request(&roster, &hardcore, target, true), Err(PartyLootRefusal::InvalidTarget));
    roster.apply(&packet(&join(target, 3, "Paly", 1, NO_PARTY, "", "")));
    assert_eq!(requests.request(&roster, &softcore, target, true), Err(PartyLootRefusal::NotHardcore));
    roster.apply(&packet(&relation_msg(target, 1, relation::LOOT)));
    assert_eq!(requests.request(&roster, &hardcore, target, true), Err(PartyLootRefusal::UnknownFlags));
    roster.apply(&packet(&update(target, NO_PARTY, 1, 0, 0)));
    assert_eq!(requests.request(&roster, &hardcore, target, false), Err(PartyLootRefusal::Unchanged));

    let command = requests.request(&roster, &hardcore, target, true).unwrap();
    let mut bytes = Vec::new();
    command.write(&mut bytes).unwrap();
    assert_eq!(bytes, [0x5D, 1, 1, 4, 3, 2, 1]);
    assert_eq!(roster.flags(1, target), Some(0));
    roster.apply(&RosterPacket::PartyState { player: target, state: 2 });
    assert_eq!(requests.request(&roster, &hardcore, target, true), Err(PartyLootRefusal::Pending));
    roster.apply(&packet(&relation_msg(1, target, relation::LOOT)));
    assert_eq!(requests.request(&roster, &hardcore, target, true), Err(PartyLootRefusal::Unchanged));

    let command = requests.request(&roster, &hardcore, target, false).unwrap();
    assert_eq!(command.encode(), [0x5D, 1, 0, 4, 3, 2, 1]);
    requests.cancel();
    assert_eq!(requests.request(&roster, &hardcore, target, false), Ok(command));
    // A fresh target 0x75 answers the request even when it publishes the same flag state.
    roster.apply(&packet(&update(target, NO_PARTY, 1, relation::LOOT, 2)));
    assert_eq!(requests.request(&roster, &hardcore, target, false), Ok(command));
}

#[test]
fn party_cancel_needs_the_invited_state() {
    let mut roster = PartyRoster::new();
    roster.set_local(1);
    roster.apply(&packet(&join(1, 1, "Me", 30, NO_PARTY, "", "")));
    roster.apply(&packet(&join(2, 3, "Bob", 30, NO_PARTY, "", "")));
    let mut requests = PartyRequests::new();
    roster.apply(&packet(&update(2, NO_PARTY, 30, 0, 0)));
    assert_eq!(requests.request(&roster, PartyAction::Cancel, 2), Err(PartyRefusal::State(Some(0))));
    roster.apply(&packet(&update(2, NO_PARTY, 30, 0, 4)));
    let cancel = requests.request(&roster, PartyAction::Cancel, 2).unwrap();
    assert_eq!(cancel.encode(), [0x5E, 7, 2, 0, 0, 0]);
    assert_eq!(PartyCommand::decode(&cancel.encode()), Some(cancel));
    assert_eq!(requests.request(&roster, PartyAction::Cancel, 2), Err(PartyRefusal::Pending));
    roster.apply(&packet(&update(2, NO_PARTY, 30, 0, 0)));
    assert_eq!(requests.pending(&roster), None, "the re-sent state answers it");
}

#[test]
fn relation_toggles_gate_on_flags_town_and_level() {
    let mut roster = PartyRoster::new();
    let mut toggles = RelationRequests::new();
    assert_eq!(toggles.request(&roster, RelationKind::Squelch, 2, true, true), Err(RelationRefusal::NoLocalPlayer));
    roster.set_local(1);
    roster.apply(&packet(&join(1, 1, "Me", 9, NO_PARTY, "", "")));
    roster.apply(&packet(&join(2, 3, "Bob", 8, NO_PARTY, "", "")));
    assert_eq!(toggles.request(&roster, RelationKind::Squelch, 1, true, true), Err(RelationRefusal::InvalidTarget));
    assert_eq!(toggles.request(&roster, RelationKind::Squelch, 3, true, true), Err(RelationRefusal::InvalidTarget));
    assert_eq!(toggles.request(&roster, RelationKind::Squelch, 2, true, true), Err(RelationRefusal::UnknownFlags));
    roster.apply(&packet(&relation_msg(1, 2, 0)));
    assert_eq!(toggles.request(&roster, RelationKind::Ignore, 2, false, true), Err(RelationRefusal::Unchanged));
    // Hostile: town and both levels (the server fails it otherwise).
    assert_eq!(toggles.request(&roster, RelationKind::Hostile, 2, true, false), Err(RelationRefusal::NotInTown));
    assert_eq!(toggles.request(&roster, RelationKind::Hostile, 2, true, true), Err(RelationRefusal::Level(Some(8))));
    roster.apply(&packet(&update(2, NO_PARTY, 9, 0, 0)));
    let declare = toggles.request(&roster, RelationKind::Hostile, 2, true, true).unwrap();
    assert_eq!(declare.encode(), [0x5D, 4, 1, 2, 0, 0, 0]);
    assert_eq!(RelationCommand::decode(&declare.encode()), Some(declare));
    assert_eq!(toggles.request(&roster, RelationKind::Squelch, 2, true, true), Err(RelationRefusal::Pending));
    roster.apply(&packet(&relation_msg(1, 2, relation::HOSTILE)));
    assert_eq!(toggles.pending(&roster), None);
    let squelch = toggles.request(&roster, RelationKind::Squelch, 2, true, true).unwrap();
    assert_eq!(squelch.encode(), [0x5D, 3, 1, 2, 0, 0, 0]);
    toggles.cancel();
    assert_eq!(toggles.pending(&roster), None);
    // Ignore needs neither town nor level. Loot (1), toggles above 1 and other lengths are not this module's.
    assert_eq!(toggles.request(&roster, RelationKind::Ignore, 2, true, false).unwrap().encode(), [0x5D, 2, 1, 2, 0, 0, 0]);
    assert_eq!(RelationCommand::decode(&[0x5D, 1, 1, 2, 0, 0, 0]), None);
    assert_eq!(RelationCommand::decode(&[0x5D, 4, 8, 2, 0, 0, 0]), None);
    assert_eq!(RelationCommand::decode(&[0x5D, 4, 1, 2, 0, 0]), None);
}

/// A request the server refuses silently (no roster answer) reopens the gate after the answer window.
#[test]
fn a_silently_refused_party_request_reopens_the_gate_after_the_answer_window() {
    let state = |player: u32, s: u8| packet(&[SRV_PARTY_STATE, player as u8, 0, 0, 0, s]);
    let mut r = PartyRoster::new();
    let mut q = PartyRequests::new();
    r.set_local(1);
    r.apply(&packet(&join(1, 1, "Me", 10, NO_PARTY, "", "")));
    r.apply(&packet(&join(2, 3, "Paly", 24, NO_PARTY, "", "")));
    r.apply(&state(2, 0));
    q.request(&r, PartyAction::Invite, 2).unwrap();
    q.written(10_000);
    assert!(!q.retire_unanswered(10_000 + PARTY_ANSWER_MS - 1));
    assert_eq!(q.request(&r, PartyAction::Invite, 2), Err(PartyRefusal::Pending));
    assert!(q.retire_unanswered(10_000 + PARTY_ANSWER_MS));
    assert_eq!(q.pending(&r), None);
    assert_eq!(q.request(&r, PartyAction::Invite, 2).unwrap().encode(), [0x5E, 6, 2, 0, 0, 0], "the retry goes out");
    // An unwritten request has no clock and is never retired by time.
    let mut unwritten = PartyRequests::new();
    unwritten.request(&r, PartyAction::Invite, 2).unwrap();
    assert!(!unwritten.retire_unanswered(u64::MAX));
    assert!(!PartyRequests::new().retire_unanswered(u64::MAX));
}
