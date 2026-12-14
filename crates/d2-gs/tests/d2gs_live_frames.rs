//! Frames captured with the protocol-only driver (`examples/d2gs_live_driver.rs`, `D2R_D2GS_CAPTURE`) and framed by
//! `examples/d2gs_capture_report.rs`; uncompressed except the compressed session at the end.
//!
//! `fixtures/d2gs_live.txt`: up to three distinct frames per id and direction, `s2c <hex>` or `c2s <hex>` per
//! line. Every frame must be sized exactly by the sizer, decode as a catalogue message and re-encode to the same
//! bytes. No frame may carry an id the catalogue marks unused.

use d2_gs::monsters;
use d2_gs::d2gs_messages::{c2s_frame_len, s2c_frame_len, ClientMessage, FrameLen, ServerMessage, Status,
    C2S_CATALOGUE, S2C_CATALOGUE};

const LIVE: &str = include_str!("fixtures/d2gs_live.txt");

fn frames(direction: &str) -> Vec<Vec<u8>> {
    LIVE.lines()
        .filter_map(|line| line.strip_prefix(direction).and_then(|rest| rest.strip_prefix(' ')))
        .map(|hex| (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect())
        .collect()
}

#[test]
fn live_server_frames_decode_and_reencode_exactly() {
    let frames = frames("s2c");
    assert!(frames.len() > 100, "{} live s2c frames", frames.len());
    for frame in &frames {
        assert_eq!(s2c_frame_len(frame), FrameLen::Complete(frame.len()), "size of {frame:02x?}");
        let message = ServerMessage::decode(frame).unwrap_or_else(|e| panic!("decode {frame:02x?}: {e}"));
        assert_eq!(message.encode(), *frame, "re-encode 0x{:02x}", frame[0]);
        let entry = S2C_CATALOGUE.iter().find(|e| e.opcode == frame[0]).expect("catalogued");
        assert_ne!(entry.status, Status::Unused, "live s2c 0x{:02x} is marked unused", frame[0]);
    }
}

#[test]
fn act_npc_flags_fill_omitted_slots_with_the_live_sentinel() {
    use d2_gs::d2gs_messages::s2c::ActNpcFlags;

    let frame = frames("s2c")
        .into_iter()
        .find(|frame| frame.starts_with(&[0x91, 0x00, 0x94, 0x00]))
        .expect("live act NPC list");
    let message = |flags| ServerMessage::ActNpcFlags(ActNpcFlags { act: 0, flags });
    let ids = vec![0x0094, 0x009a, 0x0096, 0x0093, 0x009b, 0x0109];
    assert_eq!(message(ids.clone()).encode(), frame);

    let mut full = ids;
    full.resize(12, u16::MAX);
    assert_eq!(
        ServerMessage::decode(&frame).unwrap(),
        message(full.clone())
    );
    assert_eq!(message(full.clone()).encode(), frame);

    full[11] = 0;
    let mut explicit_zero = frame;
    explicit_zero[24..].fill(0);
    let with_zero = message(full);
    assert_eq!(with_zero.encode(), explicit_zero);
    assert_eq!(ServerMessage::decode(&explicit_zero).unwrap(), with_zero);
}

#[test]
fn live_client_frames_decode_and_reencode_exactly() {
    let frames = frames("c2s");
    assert!(frames.len() > 10, "{} live c2s frames", frames.len());
    for frame in &frames {
        assert_eq!(c2s_frame_len(frame), FrameLen::Complete(frame.len()), "size of {frame:02x?}");
        let message = ClientMessage::decode(frame).unwrap_or_else(|e| panic!("decode {frame:02x?}: {e}"));
        assert_eq!(message.encode(), *frame, "re-encode 0x{:02x}", frame[0]);
        let entry = C2S_CATALOGUE.iter().find(|e| e.opcode == frame[0]).expect("catalogued");
        assert_ne!(entry.status, Status::Unused, "live c2s 0x{:02x} is marked unused", frame[0]);
    }
}

/// 0x7E: the server never writes the 4 payload bytes, so they carry stale values.
#[test]
fn live_load_monster_cofs_carries_unwritten_bytes() {
    let cofs: Vec<_> = frames("s2c").into_iter().filter(|f| f[0] == 0x7E).collect();
    assert!(!cofs.is_empty());
    assert!(cofs.iter().any(|f| f[1..] != [0, 0, 0, 0]), "the live 0x7E payloads are not zero");
}

/// 0x4F: the 32-bit parameter is sent high half first; the trade gold button (8) carries 5000 gold as `00 00 88 13`,
/// answered by 0x79 with 5000.
#[test]
fn live_ui_button_sends_param_high_half_first() {
    use d2_gs::d2gs_messages::c2s::UiButton;
    let gold = frames("c2s").into_iter().find(|f| f[0] == 0x4F && f[1] == 8).expect("live trade gold button");
    match ClientMessage::decode(&gold).unwrap() {
        ClientMessage::UiButton(UiButton { button, param_high, param_low }) => {
            assert_eq!(button, 8);
            assert_eq!(u32::from(param_high) << 16 | u32::from(param_low), 5000);
        }
        other => panic!("0x4F decoded as {other:?}"),
    }
}

/// A Hell game in Harrogath: three key transmutes and the organs transmute, then each portal entered once
/// and left through its return portal. `fixtures/d2gs_live_uber.txt` keeps the scenario frames in order: the
/// client's cube and portal commands, every red portal 0x51 and 0x60, the transmute item frames and sounds, and the
/// first 0x07 room of each Uber level.
#[test]
fn live_uber_portals_name_their_level_and_lead_into_it() {
    use d2_gs::d2gs_messages::{c2s, s2c};
    const UBER: &str = include_str!("fixtures/d2gs_live_uber.txt");
    let unhex = |hex: &str| -> Vec<u8> { (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect() };
    let mut town_portals = std::collections::BTreeMap::new(); // portal id -> destination area
    let mut return_portals = 0;
    let mut entered = None;
    let mut visits = Vec::new();
    for line in UBER.lines() {
        let (direction, hex) = line.split_once(' ').unwrap();
        let frame = unhex(hex);
        if direction == "c2s" {
            let message = ClientMessage::decode(&frame).unwrap();
            assert_eq!(message.encode(), frame);
            if let ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id }) = message {
                entered = town_portals.get(&unit_id).copied();
            }
            continue;
        }
        let message = ServerMessage::decode(&frame).unwrap();
        assert_eq!(message.encode(), frame);
        match message {
            ServerMessage::WorldObject(s2c::WorldObject { unit_id, object: 60, interact_type, object_param, .. }) => {
                // The red portal's interact type is its destination area; 1 opening, 2 once used.
                assert!(matches!(object_param, 1 | 2), "{frame:02x?}");
                if interact_type == 109 {
                    return_portals += 1;
                } else {
                    assert!((133..=136).contains(&interact_type), "{frame:02x?}");
                    assert_eq!(*town_portals.entry(unit_id).or_insert(interact_type), interact_type);
                }
            }
            ServerMessage::TownPortalState(s2c::TownPortalState { area, unit_id, .. }) => {
                let expected = town_portals.get(&unit_id).copied().unwrap_or(109);
                assert_eq!(area, expected, "{frame:02x?}");
            }
            ServerMessage::RoomAdd(s2c::RoomAdd { area, .. }) => {
                assert_eq!(Some(area), entered.take(), "the first room is in the entered portal's level");
                visits.push(area);
            }
            _ => {}
        }
    }
    assert_eq!(town_portals.values().copied().collect::<std::collections::BTreeSet<_>>(), (133..=136).collect());
    assert_eq!(town_portals.get(&0x28), Some(&136), "the organs transmute opens Uber Tristram");
    visits.sort();
    assert_eq!(visits, [133, 134, 135, 136]);
    assert_eq!(return_portals, 4);
}

/// `fixtures/d2gs_live_monsters.txt`: monster assignments of 61 classes and all six Uber bosses.
const MONSTERS: &str = include_str!("fixtures/d2gs_live_monsters.txt");

/// monstats2 component choice counts (HDv..S8v comma lists, at most 12) for the fixture classes that send components.
const COMPONENT_CHOICES: &[(u16, [u8; 16])] = &[
    (19, [0, 1, 0, 0, 0, 3, 0, 4, 2, 1, 0, 0, 0, 0, 0, 1]),     // fallen1
    (43, [3, 3, 3, 3, 3, 11, 0, 4, 3, 3, 3, 0, 0, 0, 0, 0]),    // corruptrogue1
    (152, [1, 1, 1, 1, 1, 0, 2, 0, 2, 2, 0, 0, 0, 0, 0, 0]),    // rogue1
    (165, [3, 3, 3, 3, 3, 3, 0, 0, 3, 3, 3, 0, 0, 0, 0, 0]),    // cr_lancer1
    (195, [4, 3, 3, 0, 0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0]),    // act2male
    (196, [3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),    // act2female
    (203, [2, 2, 2, 2, 2, 2, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0]),    // act2guard1
    (271, [2, 1, 1, 1, 1, 0, 2, 0, 2, 2, 0, 0, 0, 0, 0, 0]),    // roguehire
    (331, [2, 2, 2, 2, 2, 2, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0]),    // act2guard2
    (338, [2, 2, 2, 2, 2, 2, 0, 0, 1, 1, 1, 0, 0, 0, 0, 0]),    // act2hire
    (459, [1, 1, 0, 0, 0, 3, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0]),    // minion7
    (617, [3, 3, 3, 3, 3, 3, 0, 0, 3, 3, 3, 0, 0, 0, 0, 0]),    // cr_lancer8
    (655, [2, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),    // scarab7
    (700, [3, 1, 0, 1, 1, 0, 4, 0, 1, 1, 0, 0, 0, 0, 0, 0]),    // dkfig2
    (712, [0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),    // megademon6
    (713, [3, 1, 0, 1, 1, 0, 0, 0, 1, 1, 4, 4, 0, 0, 0, 0]),    // dkmag3
    (718, [2, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),    // scarab8
    (721, [3, 3, 3, 3, 3, 11, 0, 4, 3, 3, 3, 0, 0, 0, 0, 0]),   // corruptrogue6
    (722, [3, 3, 3, 3, 3, 1, 4, 0, 3, 3, 3, 0, 0, 0, 0, 0]),    // cr_archer8
];

/// ItemStatCost `(ID, Send Param Bits, Send Bits)` for every stat with Send Other = 1.
const SEND_OTHER: &[(u16, u8, u8)] = &[
    (0, 0, 11), (2, 0, 11), (67, 0, 10), (68, 0, 10), (69, 0, 10), (93, 0, 9), (96, 0, 9), (98, 8, 1), (99, 0, 9),
    (102, 0, 9), (105, 0, 9), (172, 0, 2), (181, 0, 7), (182, 0, 8),
];

struct LiveTables;

impl monsters::AssignTables for LiveTables {
    fn comp_info(&self, class: monsters::MonsterClassId, component: usize) -> Option<u32> {
        COMPONENT_CHOICES.iter().find(|(c, _)| *c == class.0).map(|(_, n)| u32::from(n[component]))
    }
    fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
        SEND_OTHER.iter().find(|(s, _, _)| *s == stat).map(|&(_, p, v)| (p, v))
    }
}

#[test]
fn live_monster_assignments_decode_completely_and_reencode() {
    use monsters::{decode, decode_assign_bits, encode_assign_bits, AssignStop, MonsterPacket};
    let frames: Vec<Vec<u8>> = MONSTERS
        .lines()
        .filter_map(|line| line.strip_prefix("s2c "))
        .map(|hex| (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect())
        .collect();
    let (mut assigns, mut with_components, mut unique, mut with_stats) = (0, 0, 0, 0);
    let mut bosses = std::collections::BTreeMap::new();
    let mut stops = std::collections::BTreeMap::new();
    for frame in &frames {
        let message = ServerMessage::decode(frame).unwrap_or_else(|e| panic!("decode {frame:02x?}: {e}"));
        assert_eq!(message.encode(), *frame, "re-encode 0x{:02x}", frame[0]);
        if frame[0] == 0x6D {
            let Some((MonsterPacket::Stop { id, position, .. }, 10)) = decode(frame).unwrap() else { panic!("0x6d") };
            stops.insert(id.0, position);
        }
        if frame[0] != 0xAC {
            continue;
        }
        let Some((MonsterPacket::Assign(assign), len)) = decode(frame).unwrap() else { panic!("0xac {frame:02x?}") };
        assert_eq!(len, frame.len());
        let bits = decode_assign_bits(assign.class, &assign.bits, Some(&LiveTables));
        assert_eq!(bits.stop, AssignStop::Complete, "class {} {frame:02x?}", assign.class.0);
        // One or two closing zero bits, then the byte padding.
        assert!(bits.padding_bits <= 9, "class {} padding {}", assign.class.0, bits.padding_bits);
        assert_eq!(encode_assign_bits(assign.class, &bits, Some(&LiveTables)), Ok(assign.bits.clone()),
            "re-encode the bitstream of class {}", assign.class.0);
        assigns += 1;
        with_components += usize::from(bits.components.is_some());
        unique += usize::from(bits.unique.is_some());
        with_stats += usize::from(!bits.stats.is_empty());
        if (704..=709).contains(&assign.class.0) {
            bosses.insert((assign.class.0, assign.id.0), (assign.position, bits));
        }
    }
    assert_eq!(assigns, 158);
    assert!(with_components > 20 && unique > 20 && with_stats > 0, "{with_components} {unique} {with_stats}");

    // The Uber bosses: NEUTRAL, unique with seed 0 and fixed modifiers; Uber Mephisto sends
    // item_fasterattackrate (93) and item_fastercastrate (105) of 30.
    let umods: &[(u16, &[u8])] =
        &[(704, &[22, 30, 17, 8, 6]), (705, &[22, 8, 6]), (706, &[6, 18]), (707, &[23, 6, 29]), (708, &[11, 22, 6, 18]), (709, &[22, 18, 8, 6])];
    let classes: std::collections::BTreeSet<u16> = bosses.keys().map(|(c, _)| *c).collect();
    assert_eq!(classes.into_iter().collect::<Vec<_>>(), [704, 705, 706, 707, 708, 709]);
    for ((class, _), (_, bits)) in &bosses {
        assert_eq!(bits.mode, monsters::mode::NEUTRAL, "class {class}");
        assert_eq!((bits.components, bits.stored_owner), (None, None), "class {class}");
        let u = bits.unique.as_ref().expect("unique section");
        assert_eq!((u.champion, u.unique, u.superunique, u.minion, u.ghostly), (false, true, false, false, false));
        assert_eq!((u.superunique_id, u.name_seed, u.hireling_owner), (None, 0, None));
        assert_eq!(u.umods, umods.iter().find(|(c, _)| c == class).unwrap().1, "class {class}");
        let stats: Vec<(u16, u32)> = bits.stats.iter().map(|s| (s.stat, s.value)).collect();
        assert_eq!(stats, if *class == 704 { vec![(93, 30), (105, 30)] } else { vec![] }, "class {class}");
    }
    // Without AI each boss stops where it was placed (unit ids repeat across the runs).
    assert_eq!(stops.len(), 6, "0x6d of the five bosses and Izual");
    for (id, stop) in &stops {
        assert!(bosses.iter().any(|((_, boss), (position, _))| boss == id && position == stop), "stop {id:#x}");
    }
}

/// A duo game (`fixtures/d2gs_live_party.txt`): each client's party and relation frames are replayed through
/// `party_roster::PartyRoster`. At every client 0x5D / 0x5E the session's gate (`PartyRequests`, `RelationRequests`)
/// is asked for the same action and must give the live bytes, or refuse where the live driver sent a request the
/// gate rejects. A request refused as pending (the driver sent two toggles at once) is retried after the next roster
/// frame, as a client would. The 0x5A type 7 codes and the 0x10 hostile delay notice are read with
/// `d2gs_events::GameEvent`.
#[test]
fn live_party_screen_requests_follow_the_roster() {
    use d2_gs::d2gs_events::{GameEvent, PartyScreenEvent, EVENT_HOSTILE_WAIT};
    use d2_gs::party_roster::{
        self, PartyAction, PartyCommand, PartyRefusal, PartyRequests, PartyRoster, RelationCommand, RelationRefusal,
        RelationRequests,
    };

    const PARTY: &str = include_str!("fixtures/d2gs_live_party.txt");
    let unhex = |h: &str| -> Vec<u8> { (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect() };
    let hex = |f: &[u8]| f.iter().map(|b| format!("{b:02x}")).collect::<String>();

    struct Gate {
        party: PartyRequests,
        relations: RelationRequests,
        sent: Vec<String>,
        refused: Vec<String>,
    }

    impl Gate {
        /// One client request through the gates; false while an earlier request still waits.
        fn try_send(&mut self, tick: u32, frame: &[u8], roster: &PartyRoster) -> bool {
            assert!(ClientMessage::decode(frame).is_ok(), "{tick}: catalogue decode");
            let hex = |f: &[u8]| f.iter().map(|b| format!("{b:02x}")).collect::<String>();
            if let Some(live) = RelationCommand::decode(frame) {
                // Every toggle of this session was sent in town (Rogue Encampment).
                match self.relations.request(roster, live.kind, live.player, live.on, true) {
                    Ok(c) => self.sent.push(format!("{tick} {}", hex(&c.encode()))),
                    Err(RelationRefusal::Pending) => return false,
                    Err(e) => self.refused.push(format!("{tick} {e:?}")),
                }
            } else if let Some(live) = PartyCommand::decode(frame) {
                let r = match live.action {
                    PartyAction::Leave => self.party.request_leave(roster),
                    a => self.party.request(roster, a, live.player),
                };
                match r {
                    Ok(c) => self.sent.push(format!("{tick} {}", hex(&c.encode()))),
                    Err(PartyRefusal::Pending) => return false,
                    Err(e) => self.refused.push(format!("{tick} {e:?}")),
                }
            } else {
                // 0x5D 1 (corpse loot) belongs to `PartyLootRequests`, which refuses it in this softcore game.
                assert_eq!(frame[..2], [0x5D, 1], "{tick}: {frame:02x?}");
                self.refused.push(format!("{tick} loot"));
            }
            true
        }
    }

    for (side, local) in [("A", 1u32), ("B", 2u32)] {
        let mut roster = PartyRoster::new();
        roster.set_local(local);
        let mut gate = Gate { party: PartyRequests::new(), relations: RelationRequests::new(), sent: vec![], refused: vec![] };
        let mut deferred: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut events: Vec<(u32, u8, Option<(u32, PartyScreenEvent)>)> = Vec::new();
        let mut declared_at: Option<u32> = None;

        for line in PARTY.lines().filter(|l| l.starts_with(side)) {
            let mut it = line.split(' ').skip(1);
            let tick: u32 = it.next().unwrap().parse().unwrap();
            let dir = it.next().unwrap();
            let frame = unhex(it.next().unwrap());
            if dir == "c2s" {
                if !deferred.is_empty() || !gate.try_send(tick, &frame, &roster) {
                    deferred.push((tick, frame));
                }
                continue;
            }
            let message = ServerMessage::decode(&frame).unwrap();
            assert_eq!(message.encode(), frame, "{side} {tick}: re-encode");
            if let ServerMessage::GameEvent(e) = &message {
                let e = GameEvent::parse(e);
                if let (Some((_, code)), GameEvent::Text { color, .. }) = (e.party_screen(), &e) {
                    assert_eq!(*color, code.color(), "{side} {tick}: color of {code:?}");
                }
                events.push((tick, e.event_type(), e.party_screen()));
                continue;
            }
            roster.apply(&party_roster::parse(&frame).unwrap_or_else(|| panic!("{side} {tick}: roster {}", hex(&frame))));
            while let Some((t, f)) = deferred.first().cloned() {
                if !gate.try_send(t, &f, &roster) {
                    break;
                }
                deferred.remove(0);
            }
            let other = 3 - local;
            if declared_at.is_none() && roster.flags(local, other).is_some_and(|f| f & party_roster::relation::HOSTILE != 0) {
                declared_at = gate.sent.iter().rev().find(|s| s.ends_with(" 5d040102000000")).map(|s| s.split(' ').next().unwrap().parse().unwrap());
            }
        }
        assert!(deferred.is_empty(), "{side}: unanswered {deferred:?}");

        let codes: Vec<_> = events.iter().filter_map(|e| e.2).collect();
        if side == "A" {
            assert_eq!(gate.sent, [
                "5725 5e0602000000",     // invite: state 0 toward B
                "187852 5d030102000000", // squelch on
                "188838 5d030002000000", // squelch off, after 0x8C answered the first toggle
                "188838 5d040102000000", // declare: the gate sends it once the squelch answer arrived
                "189866 5d040002000000", // remove the declaration
                "191361 5d040102000000", // declare again: answered by 0x5A 0x10 (inside the server's 60 s delay)
                "249860 5d040102000000", // declare after the delay
            ]);
            // Loot in a softcore game, and a toggle at B's corpse unit 3 (no 0x5B entry).
            assert_eq!(gate.refused, ["187852 loot", "367150 InvalidTarget"]);
            let first = declared_at.expect("A's first declaration was confirmed");
            assert_eq!(first, 188838);
            let wait = events.iter().find(|e| e.1 == EVENT_HOSTILE_WAIT).expect("0x5A 0x10").0;
            assert!(wait > 191361 && 191361 - first < 60_000 && 249860 - first >= 60_000);
            assert_eq!(codes, [(2, PartyScreenEvent::JoinedParty), (2, PartyScreenEvent::LeftParty)]);
        } else {
            // Accept from state 2; the leave goes out with the local GUID (as the client sends it). The driver named
            // the partner (`5e0901000000`): the server's leave ignores the target, and it cleared B's party
            // (0x8D 2 ffff).
            assert_eq!(gate.sent, ["3268 5e0801000000", "5391 5e0902000000"]);
            assert!(gate.refused.is_empty(), "{:?}", gate.refused);
            assert_eq!(codes, [
                (1, PartyScreenEvent::ReceivedInvite),
                (1, PartyScreenEvent::NowAllied),
                (1, PartyScreenEvent::Hostile),
                (1, PartyScreenEvent::NoLongerHostile),
                (1, PartyScreenEvent::Hostile),
            ]);
            assert_eq!(roster.member(2).unwrap().party(), None);
        }
    }
}

/// Four live waypoint travels (`fixtures/d2gs_live_waypoints.txt`) replayed through `waypoints::WaypointSession`,
/// `WaypointGuard` and `area_state::AreaState`. The guard must give the live 0x13 and 0x49 bytes, the menu must
/// open the session, and the travel must end `Arrived` on the room feed within the guard's timeout. The destination
/// rows are the levels.txt `Id` / `Waypoint` values of the five levels involved.
#[test]
fn live_waypoint_travels_arrive_through_the_guard() {
    use d2_gs::area_state::{AreaState, RoomMessage};
    use d2_gs::waypoints::{
        Availability, TravelOutcome, WaypointCommand, WaypointGuard, WaypointLevels, WaypointMenu, WaypointSession,
        TRAVEL_TIMEOUT_MS,
    };

    const WAYPOINTS: &str = include_str!("fixtures/d2gs_live_waypoints.txt");
    let unhex = |h: &str| -> Vec<u8> { (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect() };
    let table = WaypointLevels::from_rows([(1, 0), (3, 1), (103, 27), (109, 30), (129, 38)]);

    let mut results = Vec::new();
    for session_name in ["frail", "smith", "uber", "duoA"] {
        let mut area = AreaState::new();
        let mut session = WaypointSession::new();
        let mut guard = WaypointGuard::new();
        let mut travel: Option<(u64, u16, Option<u8>)> = None;
        let mut arrived = None;
        for line in WAYPOINTS.lines().filter(|l| l.split(' ').next() == Some(session_name)) {
            let f: Vec<&str> = line.split(' ').collect();
            let tick: u64 = f[1].parse().unwrap();
            let frame = unhex(f[3]);
            if let Some(done) = guard.tick(tick) {
                panic!("{session_name} {tick}: {done:?}");
            }
            match (f[2], frame[0]) {
                ("c2s", 0x13) => {
                    let WaypointCommand::Interact { object } = WaypointCommand::decode(&frame).unwrap() else { panic!() };
                    assert_eq!(guard.interact(&session, object).unwrap().encode().to_vec(), frame, "{session_name} 0x13");
                }
                ("c2s", 0x49) => {
                    let WaypointCommand::Travel { object, level } = WaypointCommand::decode(&frame).unwrap() else { panic!() };
                    let here = area.current_level();
                    let sent = guard.travel(&mut session, &table, object, level, here.map(u16::from), tick).unwrap();
                    assert_eq!(sent.encode().to_vec(), frame, "{session_name} 0x49");
                    assert!(!session.is_open(), "a sent travel closes the menu");
                    travel = Some((tick, level, here));
                }
                ("s2c", 0x63) => {
                    let menu = WaypointMenu::parse(&frame).unwrap();
                    assert_eq!(guard.on_menu(), None);
                    assert_eq!(session.on_menu(&menu), Ok(None));
                    // The test characters have every waypoint of the five acts (0..=38) active.
                    assert_eq!(Availability(menu.history).activated().collect::<Vec<_>>(), (0..=38).collect::<Vec<u16>>());
                }
                ("s2c", 0x03) => {
                    let ServerMessage::LoadAct(act) = ServerMessage::decode(&frame).unwrap() else { panic!() };
                    area.on_act_load(act.town_area);
                }
                ("s2c", 0x07 | 0x08) => {
                    area.on_room(&RoomMessage::parse(&frame).unwrap());
                    if let Some(done) = guard.on_level(area.current_level().map(u16::from)) {
                        assert_eq!(done.outcome, TravelOutcome::Arrived);
                        arrived = Some((tick, done.level));
                    }
                }
                other => panic!("{session_name}: {other:?}"),
            }
        }
        let (sent_at, level, here) = travel.expect("one travel");
        let (at, arrived_level) = arrived.unwrap_or_else(|| panic!("{session_name}: no arrival"));
        assert_eq!(arrived_level, level);
        assert!(at - sent_at < TRAVEL_TIMEOUT_MS, "{session_name}: {} ms", at - sent_at);
        results.push((session_name, here, level));
    }
    assert_eq!(results, [("frail", Some(1), 129), ("smith", Some(1), 103), ("uber", Some(1), 109), ("duoA", Some(1), 3)]);
}

/// A quest flow (`fixtures/d2gs_live_quests.txt`) replayed through `quest_status::QuestStatusState`
/// and `QuestTextState`. Each live 0x31 must be what `QuestTextState::confirm` gives for the current 0x27 offer, and
/// each 0x40 must be answered in the server's status order (the player's 0x28, then 0x52; no 0x50 for this
/// character). The join's 0x27 for NPC 12 (sent before any interaction) carries one menu-3 row (a monster speech,
/// string 3452; its padding bytes and the rows past the count are unwritten): `confirm` refuses that menu kind.
#[test]
fn live_quest_log_and_quest_talks_follow_the_server_order() {
    use d2_gs::npc_menu::NpcInfo;
    use d2_gs::quest_record::{parse_game_quest_flags, QuestInfo};
    use d2_gs::quest_status::{
        QuestEventKind, QuestLogStatus, QuestMessage, QuestMessageRefused, QuestStatusState, QuestTextState,
    };

    const QUESTS: &str = include_str!("fixtures/d2gs_live_quests.txt");
    let unhex = |h: &str| -> Vec<u8> { (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect() };

    let mut status = QuestStatusState::new();
    let mut texts = QuestTextState::new();
    let mut confirmed = Vec::new();
    let mut requests = Vec::new();
    let mut first_offer = None;
    for line in QUESTS.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let tick: u32 = f[0].parse().unwrap();
        let frame = unhex(f[2]);
        if f[1] == "c2s" {
            let message = ClientMessage::decode(&frame).unwrap();
            assert_eq!(message.encode(), frame, "{tick}: re-encode");
            match frame[0] {
                0x31 => {
                    let live = QuestMessage::decode(&frame).unwrap();
                    let offer = texts.offer().expect("a quest text offer").offer;
                    let sent = texts.confirm(live.npc, offer, live.message).unwrap();
                    assert_eq!(sent.encode().to_vec(), frame, "{tick}: 0x31");
                    assert_eq!(texts.confirm(live.npc, offer, live.message), Err(QuestMessageRefused::AlreadySent(live.message)));
                    confirmed.push((live.npc, live.message));
                }
                0x40 => requests.push(status.last_seq()),
                _ => {}
            }
            continue;
        }
        match frame[0] {
            0x27 => {
                let info = NpcInfo::parse(&frame).unwrap();
                texts.on_npc_info(&info);
                if first_offer.is_none() {
                    first_offer = texts.offer().cloned();
                }
            }
            0x28 => {
                let info = QuestInfo::parse(&frame).unwrap();
                if let Some(record) = info.player_record() {
                    status.on_player_record(record);
                }
            }
            0x29 => status.on_game_flags(&parse_game_quest_flags(&frame).unwrap()),
            0x52 => status.on_log_status(&QuestLogStatus::parse(&frame).unwrap()),
            0x5E => assert!(ServerMessage::decode(&frame).is_ok()),
            other => panic!("{tick}: 0x{other:02x}"),
        }
    }
    // Akara, Kashya and Warriv each offered one menu-0 speech; the later Kashya 0x27 had no text and ended the offer.
    assert_eq!(confirmed, [(6, 11), (10, 24), (11, 1)]);
    assert_eq!(texts.offer(), None);
    let join = first_offer.expect("the join's 0x27");
    assert_eq!((join.unit_type, join.unit, join.texts.len()), (1, 0x0C, 1));
    assert_eq!((join.texts[0].menu, join.texts[0].string_id), (3, 3452));
    let mut replay = QuestTextState::new();
    replay.on_npc_info(&NpcInfo::parse(&unhex(QUESTS.lines().find(|l| l.contains(" s2c 27")).unwrap().split(' ').nth(2).unwrap())).unwrap());
    assert_eq!(replay.confirm(0x0C, 1, 3452), Err(QuestMessageRefused::UnsupportedMenu(3452)));
    // After each 0x40: the player's 0x28, then 0x52.
    assert_eq!(requests.len(), 2);
    for after in requests {
        let kinds: Vec<_> = status.events_after(after).take(2).map(|e| &e.kind).collect();
        assert!(
            matches!(kinds[..], [QuestEventKind::Record28(_), QuestEventKind::Status52(_)]),
            "after seq {after}: {kinds:?}"
        );
    }
}

/// Live unit state frames (`fixtures/d2gs_live_states.txt`) through `unit_states::decode_state_message` and
/// `UnitStates`.
///
/// Every distinct 0xA7..0xAA frame (players and monsters) must decode to exactly its length. The decoder uses the
/// itemstatcost.txt `Send Bits` / `Send Param Bits` / `Signed` of the 22 stats these frames carry.
///
/// Ordered replays of three sessions:
/// - Every unit's first state message is its 0xAA (the unit add path).
/// - Some 0xA9 name a state that no earlier message gave the unit: monster poison (2), cold (11) and chilling armor
///   (20), and player passive states (uninterruptable 54, the masteries 71..73) next to a player add.
/// - The server's state update pass sends, for every state whose change bit is set since the last pass,
///   0xA7 / 0xA8 when the state is set at pass time and 0xA9 otherwise. A state set and removed between two passes
///   therefore arrives as an 0xA9 only.
/// - Every monster case is the killing hit: the hit applies cold, freeze, poison and burn even when it leaves 0
///   life; the death in the same frame clears every state without `monstaydeath` and sets its change bit. Poison and
///   cold lack the flag, so the pass sends only 0xA9, in the tick of the unit's 0x69 death (checked below). The
///   poison comes from the mercenary's Insight (its Tal rune: `dmg-pois` 154/256 per frame for 125 frames); in these
///   Normal games every hit kills, so no monster ever shows poison on. Shatter (107) has `monstaydeath` and arrives
///   as 0xA7 in the same tick as the cold 0xA9.
/// - A client must treat an 0xA9 of an absent state as a no-op (`UnitStates::apply` does).
#[test]
fn live_unit_state_frames_decode_and_replay_per_unit() {
    use std::collections::{BTreeMap, BTreeSet};
    use d2_gs::unit_states::{decode_state_message, SendWidth, StateMessage, UnitStates};

    const STATES: &str = include_str!("fixtures/d2gs_live_states.txt");
    // (stat, Send Bits, Send Param Bits, Signed) of itemstatcost.txt rows.
    const WIDTHS: [(u16, u8, u8, bool); 22] = [
        (25, 12, 0, true), (27, 16, 0, true), (31, 16, 0, true), (36, 9, 0, true), (40, 9, 0, true),
        (42, 9, 0, true), (44, 9, 0, true), (48, 16, 0, true), (49, 16, 0, true), (54, 16, 0, true),
        (55, 16, 0, true), (67, 10, 0, true), (68, 10, 0, true), (69, 10, 0, true), (119, 12, 0, true),
        (171, 16, 0, true), (172, 2, 0, false), (329, 12, 0, true), (330, 12, 0, true), (335, 9, 0, true),
        (350, 9, 0, false), (351, 8, 0, false),
    ];
    let widths: BTreeMap<u16, SendWidth> =
        WIDTHS.iter().map(|&(s, bits, param_bits, signed)| (s, SendWidth { bits, param_bits, signed })).collect();
    let width = |s: u16| widths.get(&s).copied();
    let unhex = |h: &str| -> Vec<u8> { (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect() };

    let mut per_op = BTreeMap::new();
    let mut unit_types = BTreeSet::new();
    let mut stats_seen = BTreeSet::new();
    for hex in STATES.lines().filter_map(|l| l.strip_prefix("d ")) {
        let frame = unhex(hex);
        let (message, len) = decode_state_message(&frame, width).unwrap_or_else(|e| panic!("{hex}: {e:?}"));
        assert_eq!(len, frame.len(), "{hex}");
        assert_eq!(message.to_server_message(width).unwrap().encode(), frame, "{hex}");
        *per_op.entry(frame[0]).or_insert(0) += 1;
        unit_types.insert(message.unit().0);
        match &message {
            StateMessage::Set { stats, .. } => stats_seen.extend(stats.iter().map(|s| s.stat)),
            StateMessage::All { states, .. } => stats_seen.extend(states.iter().flat_map(|(_, s)| s.iter().flatten()).map(|s| s.stat)),
            _ => {}
        }
    }
    assert_eq!(per_op.into_iter().collect::<Vec<_>>(), [(0xA7, 66), (0xA8, 217), (0xA9, 251), (0xAA, 290)]);
    assert_eq!(unit_types.into_iter().collect::<Vec<_>>(), [0, 1], "players and monsters");
    assert_eq!(stats_seen.into_iter().collect::<Vec<_>>(), WIDTHS.map(|w| w.0), "every embedded width is used");

    let mut off_absent = BTreeMap::new();
    let mut units = 0;
    let mut monster_offs_at_death = 0;
    for session in ["sorc2", "uber19", "uber20"] {
        let mut tracked: BTreeMap<(u8, u32), UnitStates> = BTreeMap::new();
        let mut deaths = BTreeSet::new(); // (monster id, tick) of each 0x69 mode 8
        for line in STATES.lines().filter(|l| l.split(' ').next() == Some(session)) {
            let f: Vec<&str> = line.split(' ').collect();
            let frame = unhex(f[2]);
            if frame[0] == 0x69 {
                assert_eq!(frame[5], 8, "only death frames are kept");
                deaths.insert((u32::from_le_bytes(frame[1..5].try_into().unwrap()), f[1]));
                continue;
            }
            let (message, _) = decode_state_message(&frame, width).unwrap();
            let unit = message.unit();
            let states = tracked.entry(unit).or_insert_with(|| {
                assert_eq!(frame[0], 0xAA, "{session} {}: the unit's first state message", f[1]);
                units += 1;
                UnitStates::new(unit.0, unit.1)
            });
            assert!(frame[0] == 0xAA || states.stats().is_some(), "known after the 0xAA");
            if let StateMessage::Off { state, .. } = message {
                if !states.has(state) {
                    *off_absent.entry((session, unit.0, state)).or_insert(0) += 1;
                    if unit.0 == 1 {
                        // Set by the killing hit and cleared by the death in the same frame.
                        assert!(deaths.contains(&(unit.1, f[1])), "{session} {}: monster {} off-only 0x{state:02X} at its death", f[1], unit.1);
                        monster_offs_at_death += 1;
                    }
                }
            }
            let before = states.clone();
            states.apply(&message);
            if let StateMessage::Off { state, .. } = message {
                assert!(!states.has(state));
                if !before.has(state) {
                    assert_eq!(states, &before, "an absent state's 0xA9 changes nothing");
                }
            }
        }
    }
    assert_eq!(units, 237);
    assert_eq!(monster_offs_at_death, 21);
    assert_eq!(
        off_absent.into_iter().collect::<Vec<_>>(),
        [
            (("sorc2", 1, 2), 18),
            (("sorc2", 1, 11), 2),
            (("uber19", 0, 71), 1),
            (("uber19", 0, 72), 1),
            (("uber19", 0, 73), 1),
            (("uber20", 0, 54), 1),
            (("uber20", 0, 71), 1),
            (("uber20", 0, 72), 1),
            (("uber20", 0, 73), 1),
            (("uber20", 1, 20), 1),
        ]
    );
}

/// Live 0x20 unit stats (`fixtures/d2gs_live_player_stats.txt`): the server's view of other players.
///
/// The player add path: after each 0x59 of a player that is not the client's own, the server sends that unit's base
/// velocitypercent (67), attackrate (68), level (12), strength (0) and dexterity (2) as 0x20, in this order. The
/// client's own player never gets 0x20; its stats come as 0x1D..0x1F.
///
/// - A player who joins after the client (B in duoA15) is followed by a second level / strength / dexterity triple.
///   Sender: the same frame's player update pass walks the five stats in the add order and sends only a stat in the
///   unit's modified-stat list. That list records only stats with the itemstatcost `Saved` flag (strength,
///   dexterity and level have it, velocitypercent and attackrate do not) and is freed after the pass. The joiner's
///   stats were set from its save in that frame, so exactly 12, 0, 2 repeat; an earlier player's list is empty.
/// - A corpse is a new player unit with the dead player's name (0x59, then 0x74 naming it). Its five stats are 0.
/// - A living remote player's level is its roster level (0x5B).
#[test]
fn live_remote_player_stats_follow_each_player_add() {
    use std::collections::{BTreeMap, BTreeSet};

    const STATS: &str = include_str!("fixtures/d2gs_live_player_stats.txt");
    const ADD_ORDER: [u8; 5] = [67, 68, 12, 0, 2];
    let unhex = |h: &str| -> Vec<u8> { (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap()).collect() };

    let mut summary = Vec::new();
    for session in ["duoA15", "duoB15", "uber22"] {
        let mut local = None;
        let mut roster_level = BTreeMap::new();
        let mut corpses = BTreeSet::new();
        let mut adds: Vec<(u32, Vec<(u8, i32)>)> = Vec::new();
        for line in STATS.lines().filter(|l| l.split(' ').next() == Some(session)) {
            let frame = unhex(line.split(' ').nth(2).unwrap());
            if frame[0] == 0x74 {
                corpses.insert(u32::from_le_bytes(frame[6..10].try_into().unwrap()));
                continue;
            }
            match ServerMessage::decode(&frame).unwrap() {
                ServerMessage::GameHandshake(m) => local = Some(m.unit_id),
                ServerMessage::PlayerJoined(m) => {
                    roster_level.insert(m.unit_id, m.level);
                }
                ServerMessage::CreatePlayer(m) => adds.push((m.unit_id, Vec::new())),
                ServerMessage::UnitStat(m) => {
                    assert_ne!(Some(m.unit_id), local, "{session}: no 0x20 for the client's own player");
                    let (unit, stats) = adds.last_mut().expect("a 0x59 first");
                    assert_eq!(*unit, m.unit_id, "{session}: 0x20 names the last added player");
                    stats.push((m.stat, m.value));
                }
                other => panic!("{session}: {other:?}"),
            }
        }
        for (unit, stats) in adds {
            if Some(unit) == local {
                assert!(stats.is_empty());
                continue;
            }
            let order: Vec<u8> = stats.iter().take(5).map(|s| s.0).collect();
            assert_eq!(order, ADD_ORDER, "{session} unit {unit}");
            let corpse = corpses.contains(&unit);
            if corpse {
                assert_eq!(stats, ADD_ORDER.map(|s| (s, 0)), "{session}: corpse {unit}");
            } else {
                let value = |id: u8| stats.iter().find(|s| s.0 == id).unwrap().1;
                assert_eq!((value(67), value(68)), (100, 100));
                assert_eq!(Some(&(value(12) as u16)), roster_level.get(&unit), "{session}: roster level of {unit}");
                // The update-pass triple: the `Saved` stats of the five (12, 0, 2), same values, in the add order.
                let rest: Vec<(u8, i32)> = stats[5..].to_vec();
                assert!(rest.is_empty() || rest == stats[2..5], "{session} unit {unit}: {rest:?}");
                if !rest.is_empty() {
                    assert_eq!(rest.iter().map(|s| s.0).collect::<Vec<_>>(), [12, 0, 2], "{session} unit {unit}");
                }
            }
            summary.push((session, unit, corpse, stats.len()));
        }
    }
    assert_eq!(
        summary,
        [
            ("duoA15", 2, false, 8),
            ("duoA15", 2, false, 5),
            ("duoA15", 3, true, 5),
            ("duoB15", 1, false, 5),
            ("duoB15", 1, false, 5),
            ("duoB15", 3, true, 5),
            ("uber22", 2, true, 5),
            ("uber22", 2, true, 5),
            ("uber22", 3, true, 5),
            ("uber22", 4, true, 5),
        ]
    );
}

/// A sorceress session (vendor, waypoint, 61 casts, kills, pickups, town portal, leave) against a server with
/// compression on, reached directly so that its own `0xAF 0x01` greeting reaches the client.
/// `fixtures/d2gs_live_compressed.txt` is the raw capture (`<ms> <s2c|c2s> <hex>` per socket read or write). The
/// server stream must inflate frame by frame with the default table, every compressed frame must re-encode to the
/// same bytes, the client's `Inbound` reader must yield the same packets, and every packet must size, decode and
/// re-encode exactly.
#[test]
fn live_compressed_session_inflates_and_reencodes_byte_exact() {
    use d2_gs::d2gs_compression::{custom_lengths, frame_size, inflate_server_stream, Codebook, Inbound,
        CLIENT_INFLATE_LIMIT};
    use std::io::Read;
    const CAPTURE: &str = include_str!("fixtures/d2gs_live_compressed.txt");
    let unhex = |hex: &str| -> Vec<u8> { (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect() };
    let (mut raw, mut client) = (Vec::new(), Vec::new());
    for line in CAPTURE.lines() {
        let mut parts = line.split(' ');
        let (_ms, direction, hex) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
        match direction {
            "s2c" => raw.extend(unhex(hex)),
            "c2s" => client.extend(unhex(hex)),
            other => panic!("direction {other}"),
        }
    }
    assert_eq!(raw[..2], [0xAF, 0x01], "the compressed greeting");

    // The capture tool's view: every frame inflates with the default table; none is dropped, nothing is left over.
    let stream = inflate_server_stream(&raw).unwrap().expect("a compressed stream");
    assert_eq!((stream.frames, stream.dropped, stream.rest), (1067, 0, 0));
    assert_eq!((raw.len(), stream.bytes.len()), (30163, 38420));

    // Byte-exact re-encode: the codebook deflates each frame's packets to the server's own frame, size prefix and
    // padding included.
    let book = Codebook::default();
    let (mut at, mut long_prefixes) = (2, 0);
    while at < raw.len() {
        let (prefix, total) = frame_size(&raw[at..]).unwrap().expect("a complete frame");
        let packets = book.inflate(&raw[at + prefix..at + total], CLIENT_INFLATE_LIMIT).unwrap();
        assert_eq!(book.deflate_frame(&packets).unwrap(), raw[at..at + total], "frame at raw offset {at}");
        long_prefixes += usize::from(prefix == 2);
        at += total;
    }
    assert!(long_prefixes > 0, "both size prefix forms occur");

    // The client's reader (what `d2gs::Session` reads through) yields the same bytes after the greeting.
    let mut inbound = Inbound::new(std::io::Cursor::new(raw.clone()));
    let mut greeting = [0; 2];
    inbound.read_exact(&mut greeting).unwrap();
    inbound.apply_compression_info(&greeting, &mut Vec::new());
    let mut packets = Vec::new();
    inbound.read_to_end(&mut packets).unwrap();
    assert_eq!(packets, stream.bytes[2..]);
    assert_eq!((inbound.frames(), inbound.dropped_frames()), (1067, 0));

    // Every packet sizes, decodes and re-encodes exactly; the stream carries no table change.
    let mut at = 0;
    let mut ids = std::collections::BTreeSet::new();
    while at < packets.len() {
        let FrameLen::Complete(length) = s2c_frame_len(&packets[at..]) else { panic!("unsized packet at {at}") };
        let frame = &packets[at..at + length];
        let message = ServerMessage::decode(frame).unwrap_or_else(|e| panic!("decode {frame:02x?}: {e}"));
        assert_eq!(message.encode(), frame, "re-encode 0x{:02x}", frame[0]);
        assert!(custom_lengths(frame).is_none(), "no 0xAF 0x81 table in this session");
        ids.insert(frame[0]);
        at += length;
    }
    assert_eq!(ids.len(), 71, "the report's 72 ids include the raw 0xAF greeting");

    // The client side stays raw (the client never compresses) and frames exactly.
    let mut at = 0;
    while at < client.len() {
        let FrameLen::Complete(length) = c2s_frame_len(&client[at..]) else { panic!("unsized client frame at {at}") };
        let frame = &client[at..at + length];
        let message = ClientMessage::decode(frame).unwrap_or_else(|e| panic!("decode {frame:02x?}: {e}"));
        assert_eq!(message.encode(), frame, "re-encode c2s 0x{:02x}", frame[0]);
        at += length;
    }
}
