//! Unit state messages with stat lists (0xA8 and 0xAA).
//!
//! The vectors are the six weapon mastery states of a barbarian with every mastery at level 20, as a 1.14d server
//! sends them when the hero joins: the three mastery stats with the item type as parameter, then the skill and level
//! stats (350, 351). The widths are a plain test table of the 1.14d `itemstatcost.txt` columns. Read with a table
//! whose mastery stats carry 16-bit parameters, four of the messages fail and two decode to other stats without an
//! error, so the caller has to supply the server's own table.
//!
//! The installed case reads the classic archives in `D2_PROTO_GAME_DIR` (or `D2_SERVER_TEST_DATA`) and checks every
//! state a skill sets passively, and the alignment state, against the installed widths; it is skipped when neither is
//! set. No game data is committed.

use std::collections::BTreeMap;
use std::path::PathBuf;

use d2_gs::unit_states::{SendWidth, StateError, StateMessage, StateStat, decode_state_message};
use d2_mpq::ArchiveSet;
use d2_tables::table::Table;

const SKILL_STAT: u16 = 350;
const LEVEL_STAT: u16 = 351;

/// `Send Bits`, `Send Param Bits` and `Signed` of the stats in the vectors.
fn widths(stat: u16) -> Option<SendWidth> {
    let (bits, param_bits, signed) = match stat {
        342 | 343 | 345 | 346 => (11, 8, true),
        344 | 347 => (9, 8, true),
        SKILL_STAT => (9, 0, false),
        LEVEL_STAT => (8, 0, false),
        _ => return None,
    };
    Some(SendWidth { bits, param_bits, signed })
}

/// The same widths with 16-bit parameters on the mastery stats, and the 1.14d widths of the other stats the misread
/// lists meet.
fn wide_parameter_widths(stat: u16) -> Option<SendWidth> {
    let other = |bits, param_bits, signed| Some(SendWidth { bits, param_bits, signed });
    match stat {
        13 | 30 => other(32, 0, false),
        57 | 58 => other(19, 0, true),
        61 => other(16, 0, true),
        67 | 69 => other(10, 0, true),
        97 => other(15, 9, true),
        115 => other(2, 0, true),
        149 => other(7, 0, true),
        176 => other(8, 0, false),
        320 => other(3, 0, true),
        _ => widths(stat).map(|w| if w.param_bits > 0 { SendWidth { param_bits: 16, ..w } } else { w }),
    }
}

struct Mastery {
    state: u8,
    skill: i32,
    /// The item type row the mastery applies to.
    item_type: u32,
    /// The first of its three stats (to-hit, damage, critical strike).
    first_stat: u16,
    /// To-hit, damage and critical strike at level 20.
    values: [i32; 3],
    /// The message as the server writes it (unit type 0, unit id 1).
    bytes: &'static [u8],
}

const MASTERIES: [Mastery; 6] = [
    Mastery {
        state: 74,
        skill: 127,
        item_type: 30,
        first_stat: 342,
        values: [180, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4A, 0x56, 0x3D, 0x68, 0x71, 0xD5, 0x63, 0x0F, 0x58, 0x3D,
            0x3A, 0x78, 0xFD, 0xF3, 0x95, 0xE2, 0x3F,
        ],
    },
    Mastery {
        state: 75,
        skill: 128,
        item_type: 28,
        first_stat: 342,
        values: [180, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4B, 0x56, 0x39, 0x68, 0x71, 0x95, 0x63, 0x0F, 0x58, 0x39,
            0x3A, 0x78, 0x05, 0xF4, 0x95, 0xE2, 0x3F,
        ],
    },
    Mastery {
        state: 76,
        skill: 129,
        item_type: 57,
        first_stat: 342,
        values: [180, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4C, 0x56, 0x73, 0x68, 0x71, 0x35, 0x67, 0x0F, 0x58, 0x73,
            0x3A, 0x78, 0x0D, 0xF4, 0x95, 0xE2, 0x3F,
        ],
    },
    Mastery {
        state: 77,
        skill: 134,
        item_type: 34,
        first_stat: 342,
        values: [182, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4D, 0x56, 0x45, 0x6C, 0x71, 0x55, 0x64, 0x0F, 0x58, 0x45,
            0x3A, 0x78, 0x35, 0xF4, 0x95, 0xE2, 0x3F,
        ],
    },
    Mastery {
        state: 78,
        skill: 135,
        item_type: 48,
        first_stat: 345,
        values: [182, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4E, 0x59, 0x61, 0x6C, 0xA1, 0x15, 0x66, 0x0F, 0x5B, 0x61,
            0x3A, 0x78, 0x3D, 0xF4, 0x95, 0xE2, 0x3F,
        ],
    },
    Mastery {
        state: 79,
        skill: 136,
        item_type: 33,
        first_stat: 342,
        values: [182, 123, 29],
        bytes: &[
            0xA8, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x4F, 0x56, 0x43, 0x6C, 0x71, 0x35, 0x64, 0x0F, 0x58, 0x43,
            0x3A, 0x78, 0x45, 0xF4, 0x95, 0xE2, 0x3F,
        ],
    },
];

impl Mastery {
    fn message(&self) -> StateMessage {
        let mut stats: Vec<StateStat> = (0..3)
            .map(|k| StateStat { stat: self.first_stat + k as u16, param: self.item_type, value: self.values[k] })
            .collect();
        stats.push(StateStat { stat: SKILL_STAT, param: 0, value: self.skill });
        stats.push(StateStat { stat: LEVEL_STAT, param: 0, value: 20 });
        StateMessage::Set { unit_type: 0, unit_id: 1, state: self.state, stats }
    }
}

#[test]
fn weapon_mastery_states_at_a_join() {
    for m in &MASTERIES {
        let message = m.message();
        assert_eq!(message.to_server_message(widths).unwrap().encode(), m.bytes, "state {}", m.state);
        let mut stream = m.bytes.to_vec();
        stream.extend([0xAA, 0x00]);
        assert_eq!(decode_state_message(&stream, widths), Ok((message, m.bytes.len())), "state {}", m.state);
    }
}

#[test]
fn weapon_mastery_states_with_wide_parameters_are_misread() {
    let read: Vec<_> = MASTERIES.iter().map(|m| decode_state_message(m.bytes, wide_parameter_widths)).collect();
    assert_eq!(read[0], Err(StateError::UnknownWidth(490)));
    assert_eq!(read[1], Err(StateError::Truncated));
    assert_eq!(read[2], Err(StateError::Truncated));
    assert_eq!(read[4], Err(StateError::UnknownWidth(467)));
    for i in [3, 5] {
        let (message, len) = read[i].clone().expect("decodes without an error");
        assert_eq!(len, MASTERIES[i].bytes.len());
        let StateMessage::Set { stats, .. } = &message else { unreachable!() };
        assert_eq!((stats.len(), stats[0].stat, stats[1].stat), (5, 342, 67 + 2 * (i == 3) as u16));
        assert_ne!(message, MASTERIES[i].message(), "state {} reads other stats", MASTERIES[i].state);
    }
}

#[test]
fn weapon_mastery_state_snapshot() {
    let mut states: Vec<_> = MASTERIES
        .iter()
        .map(|m| match m.message() {
            StateMessage::Set { state, stats, .. } => (state, Some(stats)),
            _ => unreachable!(),
        })
        .collect();
    states.insert(0, (9, None));
    let message = StateMessage::All { unit_type: 0, unit_id: 1, states };
    let bytes = message.to_server_message(widths).unwrap().encode();
    assert_eq!(usize::from(bytes[6]), bytes.len());
    assert_eq!(decode_state_message(&bytes, widths), Ok((message, bytes.len())));
}

fn game_dir() -> Option<PathBuf> {
    ["D2_PROTO_GAME_DIR", "D2_SERVER_TEST_DATA"]
        .iter()
        .find_map(|v| std::env::var_os(v).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn table(set: &ArchiveSet, name: &str) -> Table {
    let path = format!("data\\global\\excel\\{name}");
    let (_, data) = set.read(&path).unwrap().unwrap_or_else(|| panic!("{path} is not in the archives"));
    Table::parse(name, &data)
}

/// The installed tables a passive state list needs.
struct Installed {
    widths: BTreeMap<u16, SendWidth>,
    stat_ids: BTreeMap<String, u16>,
    item_types: BTreeMap<String, u32>,
    /// State id and `nosend` by name.
    states: BTreeMap<String, (u8, bool)>,
    skills: Table,
}

impl Installed {
    fn open(set: &ArchiveSet) -> Installed {
        let cost = table(set, "itemstatcost.txt");
        let mut widths = BTreeMap::new();
        let mut stat_ids = BTreeMap::new();
        for row in cost.records() {
            let Ok(id) = cost.get(row, "ID").trim().parse::<u16>() else { continue };
            let bits = |c| u8::try_from(cost.int(row, c)).unwrap();
            widths.insert(id, SendWidth {
                bits: bits("Send Bits"),
                param_bits: bits("Send Param Bits"),
                signed: cost.int(row, "Signed") == 1,
            });
            stat_ids.insert(cost.get(row, "Stat").to_string(), id);
        }
        let types = table(set, "itemtypes.txt");
        let item_types =
            types.records().iter().enumerate().map(|(i, row)| (types.get(row, "Code").to_string(), i as u32)).collect();
        let states_txt = table(set, "states.txt");
        let states = states_txt
            .records()
            .iter()
            .map(|row| {
                let id = u8::try_from(states_txt.int(row, "id")).unwrap();
                (states_txt.get(row, "state").to_string(), (id, states_txt.int(row, "nosend") == 1))
            })
            .collect();
        Installed { widths, stat_ids, item_types, states, skills: table(set, "skills.txt") }
    }

    fn width(&self, stat: u16) -> Option<SendWidth> {
        self.widths.get(&stat).copied()
    }

    /// The stats with a send width at the ends of their value ranges, as a writer clamps them.
    fn sent(&self, stat: u16, param: u32, low: bool) -> Option<StateStat> {
        let w = self.width(stat).filter(|w| w.bits > 0)?;
        assert!(w.bits <= 32 && w.param_bits <= 32, "stat {stat} width");
        assert!(u64::from(param) < 1 << w.param_bits, "stat {stat} param {param} exceeds {} bits", w.param_bits);
        let value = match (w.signed, low, w.bits) {
            (_, _, 32) if low => i32::MIN,
            (_, _, 32) => i32::MAX,
            (true, true, b) => -(1 << (b - 1)),
            (true, false, b) => (1 << (b - 1)) - 1,
            (false, true, _) => 0,
            (false, false, b) => ((1u64 << b) - 1) as i32,
        };
        Some(StateStat { stat, param, value })
    }
}

/// One passive state: its id, class and the stat ids and parameters of its list.
struct PassiveState {
    state: u8,
    class: String,
    skill: i32,
    stats: Vec<(u16, u32)>,
}

fn passive_states(t: &Installed) -> Vec<PassiveState> {
    let s = &t.skills;
    let mut out = Vec::new();
    for row in s.records() {
        let name = s.get(row, "passivestate").trim();
        if name.is_empty() {
            continue;
        }
        let &(state, nosend) = t.states.get(name).unwrap_or_else(|| panic!("passive state {name} not in states.txt"));
        if nosend {
            continue;
        }
        let item_type = s.get(row, "passiveitype").trim();
        let param = if item_type.is_empty() {
            0
        } else {
            *t.item_types.get(item_type).unwrap_or_else(|| panic!("item type {item_type}"))
        };
        let mut stats: Vec<(u16, u32)> = (1..=5)
            .map(|k| s.get(row, &format!("passivestat{k}")).trim())
            .take_while(|stat| !stat.is_empty())
            .map(|stat| (*t.stat_ids.get(stat).unwrap_or_else(|| panic!("stat {stat}")), param))
            .collect();
        stats.extend([(SKILL_STAT, 0), (LEVEL_STAT, 0)]);
        out.push(PassiveState {
            state,
            class: s.get(row, "charclass").trim().to_string(),
            skill: i32::try_from(s.int(row, "Id")).unwrap(),
            stats,
        });
    }
    out
}

#[test]
fn installed_passive_and_alignment_states_round_trip() {
    let Some(dir) = game_dir() else {
        eprintln!("skipped: D2_PROTO_GAME_DIR (or D2_SERVER_TEST_DATA) is not set");
        return;
    };
    let t = Installed::open(&ArchiveSet::open_dir(&dir).unwrap());
    let width = |stat| t.width(stat);
    let passive = passive_states(&t);
    eprintln!("{} sent passive states", passive.len());
    let alignment = t.stat_ids["alignment"];
    let (alignment_state, _) = t.states["alignment"];
    let mut snapshots: BTreeMap<String, Vec<(u8, Option<Vec<StateStat>>)>> = BTreeMap::new();
    for p in &passive {
        for low in [false, true] {
            let stats: Vec<_> = p
                .stats
                .iter()
                .filter_map(|&(stat, param)| match stat {
                    SKILL_STAT => Some(StateStat { stat, param, value: p.skill }),
                    LEVEL_STAT => t.sent(stat, param, false),
                    _ => t.sent(stat, param, low),
                })
                .collect();
            assert!(stats.len() > 2, "state {} has a sent passive stat", p.state);
            let message = StateMessage::Set { unit_type: 0, unit_id: 1, state: p.state, stats: stats.clone() };
            let bytes = message.to_server_message(width).unwrap().encode();
            assert_eq!(decode_state_message(&bytes, width), Ok((message, bytes.len())), "state {}", p.state);
            if !low && !p.class.is_empty() {
                snapshots.entry(p.class.clone()).or_default().push((p.state, Some(stats)));
            }
        }
    }
    let base = t.sent(alignment, 0, false).map(|s| StateStat { value: 2, ..s }).unwrap();
    assert!(snapshots.contains_key("bar"), "class passive states: {:?}", snapshots.keys());
    for (class, mut states) in snapshots {
        states.insert(0, (alignment_state, Some(vec![base])));
        let message = StateMessage::All { unit_type: 0, unit_id: 1, states };
        let bytes = message.to_server_message(width).unwrap_or_else(|e| panic!("{class}: {e}")).encode();
        assert_eq!(decode_state_message(&bytes, width), Ok((message, bytes.len())), "{class}");
    }
}
