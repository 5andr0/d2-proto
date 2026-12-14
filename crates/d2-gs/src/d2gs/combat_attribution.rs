//! Session-local diagnostics for server combat observations. Keep the typed records separate so a
//! nearby cast, victim mode or overlay is never promoted to a hit or an ownership assignment.

use std::{ffi::OsStr, fmt, io::Write};

use super::WorldEvent;
use crate::{
    hirelings::PetPacket,
    monsters::{MonsterPacket, UNIT_MONSTER},
    skill_casts::CastPacket,
};

pub(super) const ENV: &str = "D2R_CLIENT_COMBAT_ATTRIBUTION";

#[derive(Clone, Copy)]
enum Record {
    Act,
    Overlay,
    Cast,
    Local,
    Mode,
    TargetAction,
    Life,
    Hireling,
    Assign,
    Remove,
}

impl Record {
    fn opcode_and_limit(self) -> (u8, u8) {
        match self {
            Self::Act => (0x03, 8),
            Self::Overlay => (0x11, 96),
            Self::Cast => (0x4c, 96),
            Self::Local => (0x59, 1),
            Self::Mode => (0x69, 192),
            Self::TargetAction => (0x6c, 96),
            Self::Life => (0x7f, 64),
            Self::Hireling => (0x81, 32),
            Self::Assign => (0xac, 192),
            Self::Remove => (0x0a, 192),
        }
    }
}

pub(super) struct Trace {
    counts: [u8; 10],
    // Same identity rule as ClientWorld: the first matching world assignment owns the local ID.
    // Used only to recognize that assignment. No character bytes enter the output.
    expected_character: Option<Box<[u8]>>,
}

impl Trace {
    pub(super) fn configured(value: Option<&OsStr>, character_name: &str) -> Option<Self> {
        (value == Some(OsStr::new("1"))).then(|| Self {
            counts: [0; 10],
            expected_character: Some(character_name.as_bytes().into()),
        })
    }

    fn row(
        &mut self,
        output: &mut impl Write,
        sequence: Option<u64>,
        record: Record,
        fields: fmt::Arguments<'_>,
    ) {
        let (opcode, limit) = record.opcode_and_limit();
        let count = &mut self.counts[record as usize];
        if *count < limit {
            *count += 1;
            let _ = writeln!(
                output,
                "[combat-attribution] seq={sequence:?} op={opcode:02x} {fields}"
            );
        }
    }

    pub(super) fn observe(
        &mut self,
        event: &WorldEvent,
        sequence: Option<u64>,
        output: &mut impl Write,
    ) {
        match event {
            WorldEvent::PlayerAssigned { id, name, .. } => {
                let name = name.split(|&byte| byte == 0).next().unwrap_or_default();
                if !self
                    .expected_character
                    .as_deref()
                    .is_some_and(|expected| name.eq_ignore_ascii_case(expected))
                {
                    return;
                }
                self.expected_character = None;
                self.row(
                    output,
                    sequence,
                    Record::Local,
                    format_args!("local_player_id={id}"),
                );
            }
            WorldEvent::ActLoaded { act, .. } => {
                self.row(output, sequence, Record::Act, format_args!("act={act}"));
            }
            WorldEvent::Pet(PetPacket::Hireling(pet)) => {
                self.row(
                    output,
                    sequence,
                    Record::Hireling,
                    format_args!(
                        "owner_id={} pet_id={} pet_type={} class={}",
                        pet.owner, pet.pet, pet.pet_type, pet.monster_class,
                    ),
                );
            }
            WorldEvent::Pet(PetPacket::UnitLife {
                is_player,
                percent,
                unit,
                ..
            }) => {
                self.row(
                    output,
                    sequence,
                    Record::Life,
                    format_args!("unit_id={unit} is_player={is_player} life_percent={percent}"),
                );
            }
            WorldEvent::Cast(CastPacket::OnUnit {
                queued: false,
                unit_type,
                unit_id,
                skill,
                level,
                target_type,
                target_id,
                ..
            }) => {
                self.row(output, sequence, Record::Cast, format_args!(
                    "actor_type={unit_type} actor_id={unit_id} target_type={target_type} target_id={target_id} skill={skill} skill_level={level}",
                ));
            }
            WorldEvent::Monster(
                packet @ MonsterPacket::TargetActionAt {
                    id, action, target, ..
                },
            ) => {
                self.row(output, sequence, Record::TargetAction, format_args!(
                    "actor_type={UNIT_MONSTER} actor_id={} target_type={} target_id={} action={action} modes={:?} skill=unknown",
                    id.0, target.unit_type, target.id.0, packet.modes(),
                ));
            }
            WorldEvent::Monster(
                packet @ MonsterPacket::Action {
                    id,
                    action,
                    mode_data,
                    hit_class,
                    ..
                },
            ) => {
                // For death/dead mode_data is direction. Whether the get-hit path carries a life field is unknown.
                self.row(output, sequence, Record::Mode, format_args!(
                    "unit_type={UNIT_MONSTER} unit_id={} action={action} modes={:?} mode_data={mode_data} hit_class={hit_class} life128=unknown",
                    id.0, packet.modes(),
                ));
            }
            WorldEvent::Cast(CastPacket::Overlay {
                unit_type,
                unit_id,
                overlay,
            }) => {
                self.row(
                    output,
                    sequence,
                    Record::Overlay,
                    format_args!(
                        "recipient_type={unit_type} recipient_id={unit_id} overlay={overlay}"
                    ),
                );
            }
            // Keep wire lifetimes visible even when the separate monster admission trace is off.
            // With both flags enabled the 0xAC sequence joins to admission's registry generation and first image.
            WorldEvent::Monster(MonsterPacket::Assign(assign)) => {
                self.row(
                    output,
                    sequence,
                    Record::Assign,
                    format_args!(
                        "unit_type={UNIT_MONSTER} unit_id={} class={}",
                        assign.id.0, assign.class.0,
                    ),
                );
            }
            WorldEvent::Monster(MonsterPacket::Removed { unit })
                if unit.unit_type == UNIT_MONSTER =>
            {
                self.row(
                    output,
                    sequence,
                    Record::Remove,
                    format_args!("unit_type={UNIT_MONSTER} unit_id={}", unit.id.0),
                );
            }
            _ => {}
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;
    use crate::d2gs::decode_world_typed;

    fn enabled() -> Trace {
        Trace::configured(Some(OsStr::new("1")), "FixtureHero").unwrap()
    }

    fn feed(trace: &mut Trace, out: &mut Vec<u8>, sequence: u64, packet: &[u8]) {
        let (event, used) = decode_world_typed(packet).unwrap().unwrap();
        assert_eq!(used, packet.len());
        trace.observe(&event, Some(sequence), out);
    }

    fn player(id: u32, name: &[u8]) -> [u8; 26] {
        let mut packet = [0; 26];
        packet[0] = 0x59;
        packet[1..5].copy_from_slice(&id.to_le_bytes());
        packet[5] = 1;
        packet[6..6 + name.len()].copy_from_slice(name);
        packet
    }

    fn cast(source_type: u8, source: u32, target: u32, queued: bool) -> Vec<u8> {
        CastPacket::OnUnit {
            queued,
            unit_type: source_type,
            unit_id: source,
            skill: 36,
            level: 3,
            target_type: UNIT_MONSTER,
            target_id: target,
            item_effect: 65432,
        }
        .encode()
    }

    #[test]
    fn default_is_off_and_requires_the_explicit_flag() {
        for value in [
            None,
            Some(OsStr::new("0")),
            Some(OsStr::new("true")),
            Some(OsStr::new(" 1")),
        ] {
            assert!(Trace::configured(value, "FixtureHero").is_none());
        }
        assert!(Trace::configured(Some(OsStr::new("1")), "FixtureHero").is_some());
    }

    #[test]
    fn typed_records_distinguish_local_player_hireling_and_unowned_monster_casts() {
        let mut trace = enabled();
        let mut out = Vec::new();
        feed(&mut trace, &mut out, 1, &player(5, b"OtherFixture"));
        feed(&mut trace, &mut out, 2, &player(7, b"fixturehero"));
        feed(&mut trace, &mut out, 3, &player(8, b"FixtureHero"));
        feed(
            &mut trace,
            &mut out,
            4,
            &[
                0x81, 7, 0x67, 1, 7, 0, 0, 0, 12, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xee, 0xee,
                0xee, 0xee,
            ],
        );
        feed(
            &mut trace,
            &mut out,
            5,
            &[0x7f, 0, 87, 0, 12, 0, 0, 0, 31, 0],
        );
        feed(
            &mut trace,
            &mut out,
            6,
            &[0x7f, 1, 63, 0, 7, 0, 0, 0, 31, 0],
        );
        feed(&mut trace, &mut out, 7, &cast(0, 7, 14, false));
        feed(&mut trace, &mut out, 8, &cast(1, 12, 14, false));
        feed(&mut trace, &mut out, 9, &cast(1, 99, 7, false));

        let text = String::from_utf8(out).unwrap();
        let rows = text.lines().collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                "[combat-attribution] seq=Some(2) op=59 local_player_id=7",
                "[combat-attribution] seq=Some(4) op=81 owner_id=7 pet_id=12 pet_type=7 class=359",
                "[combat-attribution] seq=Some(5) op=7f unit_id=12 is_player=false life_percent=87",
                "[combat-attribution] seq=Some(6) op=7f unit_id=7 is_player=true life_percent=63",
                "[combat-attribution] seq=Some(7) op=4c actor_type=0 actor_id=7 target_type=1 target_id=14 skill=36 skill_level=3",
                "[combat-attribution] seq=Some(8) op=4c actor_type=1 actor_id=12 target_type=1 target_id=14 skill=36 skill_level=3",
                "[combat-attribution] seq=Some(9) op=4c actor_type=1 actor_id=99 target_type=1 target_id=7 skill=36 skill_level=3",
            ]
        );
        assert!(trace.expected_character.is_none());
    }

    #[test]
    fn target_reuse_keeps_records_in_wire_order_and_preserves_unknowns() {
        let mut trace = enabled();
        let mut out = Vec::new();
        let assign = [0xac, 14, 0, 0, 0, 19, 0, 0, 0, 0, 0, 128, 14, 1];
        let mut replacement = assign;
        replacement[5] = 83;
        let act = [0x03, 0, 0xfe, 0xed, 0xeb, 0xca, 1, 0, 0, 0, 0, 0];
        feed(&mut trace, &mut out, 1, &act);
        feed(&mut trace, &mut out, 2, &assign);
        feed(&mut trace, &mut out, 3, &cast(1, 12, 14, false));
        feed(
            &mut trace,
            &mut out,
            4,
            &[0x69, 14, 0, 0, 0, 8, 0, 0, 0, 0, 35, 4],
        );
        feed(&mut trace, &mut out, 5, &[0x11, 1, 14, 0, 0, 0, 42, 0]);
        feed(&mut trace, &mut out, 6, &[0x0a, 1, 14, 0, 0, 0]);
        feed(&mut trace, &mut out, 7, &replacement);
        feed(
            &mut trace,
            &mut out,
            8,
            &[0x6c, 99, 0, 0, 0, 12, 1, 14, 0, 0, 0, 0, 0, 0, 0, 0],
        );
        let text = String::from_utf8(out).unwrap();
        let rows = text.lines().collect::<Vec<_>>();
        assert_eq!(rows.len(), 8);
        assert!(rows[0].ends_with("op=03 act=0"));
        assert!(rows[1].ends_with("op=ac unit_type=1 unit_id=14 class=19"));
        assert!(rows[3].ends_with("op=69 unit_type=1 unit_id=14 action=8 modes=[0] mode_data=35 hit_class=4 life128=unknown"));
        assert!(rows[4].ends_with("op=11 recipient_type=1 recipient_id=14 overlay=42"));
        assert!(rows[5].ends_with("op=0a unit_type=1 unit_id=14"));
        assert!(rows[6].ends_with("op=ac unit_type=1 unit_id=14 class=83"));
        assert!(
            rows[7].contains("op=6c actor_type=1 actor_id=99 target_type=1 target_id=14 action=12")
        );
        assert!(rows[7].ends_with("skill=unknown"));
    }

    #[test]
    fn malformed_or_out_of_scope_frames_stay_quiet_and_mode_spam_cannot_silence_casts() {
        let mut trace = enabled();
        let mut out = Vec::new();
        let mode = [0x69, 14, 0, 0, 0, 6, 0, 0, 0, 0, 0, 4];
        for prefix in 0..mode.len() {
            assert!(decode_world_typed(&mode[..prefix]).unwrap().is_none());
        }
        let mut malformed_assign = [0; 13];
        malformed_assign[0] = 0xac;
        assert!(decode_world_typed(&malformed_assign).is_err());
        trace.observe(&WorldEvent::Other(0x69), None, &mut out);
        feed(&mut trace, &mut out, 1, &cast(1, 12, 14, true));
        feed(&mut trace, &mut out, 2, &[0x0a, 4, 14, 0, 0, 0]);
        assert!(out.is_empty());

        let limit = u64::from(Record::Mode.opcode_and_limit().1);
        for sequence in 3..=limit + 6 {
            feed(&mut trace, &mut out, sequence, &mode);
        }
        feed(&mut trace, &mut out, limit + 7, &cast(1, 12, 14, false));
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text.lines().filter(|line| line.contains("op=69")).count(),
            limit as usize
        );
        assert_eq!(
            text.lines().filter(|line| line.contains("op=4c")).count(),
            1
        );
        assert_eq!(text.lines().count(), limit as usize + 1);
    }
}
