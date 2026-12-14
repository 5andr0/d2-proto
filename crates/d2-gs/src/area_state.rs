//! The player's current area and whether it is a town, from the game server's room messages 0x07 / 0x08 and the act
//! load 0x03 and unload 0x05, with the town areas taken from the installed tables. It feeds the town
//! prerequisite of the inventory, stash and offline attack-miss guards. The host reads the tables.
//!
//! Message facts:
//! - 0x07 / 0x08 (6 bytes each): id, room tile x (u16 LE), room tile y (u16 LE), level id (u8). The server sends
//!   0x07 for each room that joins the client's room set and 0x08 for each room that leaves it. On a room
//!   change it diffs the near-room lists of the old and the new room, so the set is always the near rooms of the
//!   player's room. The near list contains the room itself. The server also sends 0x07 for the spawn room.
//! - 0x03 (act load, 12 bytes): act, game seed, town level id (u16, the act's town), object seed. It names the act's
//!   town, not the player's area. It is sent on join and on an act change; the act change first clears the client's
//!   rooms (0x05), then sends 0x03, then the new rooms.
//! - The server's town test for a stash item move (0x18 page 4) and for the stash object is whether the level of
//!   the player's room is a town: Rogue Encampment, Lut Gholein, Kurast Docks, Pandemonium Fortress, Harrogath.
//!
//! Installed tables (`data/global/excel/levels.txt`, columns `Name` and `Id`; the rows `Act 1 - Town` ..
//! `Act 5 - Town` are ids 1, 40, 75, 103, 109):
//! - The town areas come from installed `data/global/excel/actinfo.txt` column `town`, the act's town area named
//!   from levels.txt. A `town` value is matched to a levels.txt `Name`, else read as a levels.txt `Id`.
//!
//! Rules:
//! - The room set is keyed by level and room tile position; 0x07 adds, 0x08 removes, and 0x05 and 0x03 each clear it.
//! - `in_town` is `Some(true)` only when every room in the set is a town area, `Some(false)` when none is, and `None`
//!   (unknown) when the set is empty, mixed (the player stands near a town edge), the town table is missing, or the
//!   act's town from 0x03 is not a town in the table.
//! - The current area is the one level of the set; `None` while the set spans several levels.

use std::collections::{BTreeMap, BTreeSet};

/// Server message ids.
pub const SRV_ROOM_ADD: u8 = 0x07;
pub const SRV_ROOM_REMOVE: u8 = 0x08;
/// Whole message length with its id (1.14d size table).
pub const ROOM_MSG_LEN: usize = 6;

/// Installed table paths.
pub const LEVELS_TXT: &str = "data/global/excel/levels.txt";
pub const ACTINFO_TXT: &str = "data/global/excel/actinfo.txt";

/// A room joining (0x07) or leaving (0x08) the client's room set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomMessage {
    pub added: bool,
    pub tile_x: u16,
    pub tile_y: u16,
    /// levels.txt `Id`.
    pub level: u8,
}

impl RoomMessage {
    /// `packet` = the whole 6-byte message, id included.
    pub fn parse(packet: &[u8]) -> Option<Self> {
        let &[id, x0, x1, y0, y1, level] = packet else { return None };
        let added = match id {
            SRV_ROOM_ADD => true,
            SRV_ROOM_REMOVE => false,
            _ => return None,
        };
        Some(Self { added, tile_x: u16::from_le_bytes([x0, x1]), tile_y: u16::from_le_bytes([y0, y1]), level })
    }
}

/// The town areas (levels.txt ids) named by the installed actinfo.txt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TownLevels {
    ids: BTreeSet<u16>,
}

/// Header and rows of a tab-separated table; cells trimmed, empty lines skipped.
fn table(bytes: &[u8]) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let mut lines = text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.trim().is_empty());
    let header = lines.next().ok_or("empty table")?.split('\t').map(|c| c.trim().to_owned()).collect();
    Ok((header, lines.map(|l| l.split('\t').map(|c| c.trim().to_owned()).collect()).collect()))
}

fn column(header: &[String], name: &str) -> Result<usize, String> {
    header.iter().position(|h| h.eq_ignore_ascii_case(name)).ok_or(format!("no column {name}"))
}

impl TownLevels {
    pub fn contains(&self, level: u16) -> bool {
        self.ids.contains(&level)
    }

    pub fn ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.ids.iter().copied()
    }

    /// From installed actinfo.txt (`town`) and levels.txt (`Name`, `Id`). Fails when a column is missing, a town
    /// names no level, or no town is named: the host then keeps the town state unknown.
    pub fn from_tables(actinfo: &[u8], levels: &[u8]) -> Result<Self, String> {
        let (lh, lrows) = table(levels).map_err(|e| format!("levels.txt: {e}"))?;
        let (name, id) = (column(&lh, "Name")?, column(&lh, "Id")?);
        let mut by_name = BTreeMap::new();
        let mut known = BTreeSet::new();
        for row in &lrows {
            let Some(level) = row.get(id).and_then(|v| v.parse::<u16>().ok()) else { continue };
            known.insert(level);
            if let Some(n) = row.get(name).filter(|n| !n.is_empty()) {
                by_name.entry(n.to_ascii_lowercase()).or_insert(level);
            }
        }
        let (ah, arows) = table(actinfo).map_err(|e| format!("actinfo.txt: {e}"))?;
        let town = column(&ah, "town").map_err(|e| format!("actinfo.txt: {e}"))?;
        let mut ids = BTreeSet::new();
        for row in &arows {
            let Some(value) = row.get(town).filter(|v| !v.is_empty()) else { continue };
            let level = by_name
                .get(&value.to_ascii_lowercase())
                .copied()
                .or_else(|| value.parse::<u16>().ok().filter(|l| known.contains(l)))
                .ok_or(format!("actinfo.txt town {value:?} names no levels.txt row"))?;
            ids.insert(level);
        }
        if ids.is_empty() {
            return Err("actinfo.txt names no town".into());
        }
        Ok(Self { ids })
    }
}

/// The client's room set and the act's town (module rules).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AreaState {
    rooms: BTreeSet<(u8, u16, u16)>,
    act_town: Option<u16>,
}

impl AreaState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_room(&mut self, room: &RoomMessage) {
        let key = (room.level, room.tile_x, room.tile_y);
        if room.added {
            self.rooms.insert(key);
        } else {
            self.rooms.remove(&key);
        }
    }

    /// 0x03: a new act loads; `town` is its town level id.
    pub fn on_act_load(&mut self, town: u16) {
        self.rooms.clear();
        self.act_town = Some(town);
    }

    /// 0x05 unload, or loss of the room feed: everything unknown.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The level of every room in the set, if they share one.
    pub fn current_level(&self) -> Option<u8> {
        let mut levels = self.rooms.iter().map(|&(level, _, _)| level);
        let first = levels.next()?;
        levels.all(|l| l == first).then_some(first)
    }

    /// All currently revealed room origins in act tile coordinates.
    pub fn revealed_rooms(&self) -> impl Iterator<Item = RoomMessage> + '_ {
        self.rooms.iter().map(|&(level, tile_x, tile_y)| RoomMessage { added: true, tile_x, tile_y, level })
    }

    pub fn in_town(&self, towns: Option<&TownLevels>) -> Option<bool> {
        let towns = towns?;
        if self.rooms.is_empty() || self.act_town.is_some_and(|t| !towns.contains(t)) {
            return None;
        }
        let town_rooms = self.rooms.iter().filter(|&&(level, _, _)| towns.contains(u16::from(level))).count();
        match town_rooms {
            0 => Some(false),
            n if n == self.rooms.len() => Some(true),
            _ => None,
        }
    }

    /// The town level id when the room set is entirely one town area of the table (`in_town` is `Some(true)`);
    /// `None` otherwise. Objects (0x51) are only assigned for units of the client's rooms (the server sends the
    /// units of each room it adds), so this level also holds every assigned object, such as the stash.
    pub fn town_level(&self, towns: Option<&TownLevels>) -> Option<u16> {
        if self.in_town(towns) != Some(true) {
            return None;
        }
        self.current_level().map(u16::from)
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
pub(crate) mod tests {
    use super::*;

    /// Tiny tables in the installed column layout (levels.txt `Name` / `Id` with the town names of the installed
    /// rows; actinfo.txt `act` / `town`). Not installed data.
    pub(crate) const LEVELS: &str = "Name\t*StringName\tId\tAct\r\nNull\t\t0\t0\r\nAct 1 - Town\t\t1\t0\r\nAct 1 - Wilderness 1\t\t2\t0\r\nExpansion\r\nAct 2 - Town\t\t40\t1\r\nAct 3 - Town\t\t75\t2\r\nAct 4 - Town\t\t103\t3\r\nAct 5 - Town\t\t109\t4\r\n";
    pub(crate) const ACTINFO: &str = "act\ttown\tstart\r\n0\tAct 1 - Town\tAct 1 - Town\r\n1\tAct 2 - Town\tAct 2 - Town\r\n2\tAct 3 - Town\tAct 3 - Town\r\n3\tAct 4 - Town\tAct 4 - Town\r\n4\tAct 5 - Town\tAct 5 - Town\r\n";

    pub(crate) fn towns() -> TownLevels {
        TownLevels::from_tables(ACTINFO.as_bytes(), LEVELS.as_bytes()).unwrap()
    }

    pub(crate) fn room(added: bool, x: u16, y: u16, level: u8) -> Vec<u8> {
        let mut p = vec![if added { SRV_ROOM_ADD } else { SRV_ROOM_REMOVE }];
        p.extend_from_slice(&x.to_le_bytes());
        p.extend_from_slice(&y.to_le_bytes());
        p.push(level);
        p
    }

    #[test]
    fn town_table_matches_the_source_town_list() {
        // The server's town levels: 1, 40, 75, 103, 109.
        assert_eq!(towns().ids().collect::<Vec<_>>(), [1, 40, 75, 103, 109]);
        let numeric = TownLevels::from_tables(b"act\ttown\n0\t1\n", LEVELS.as_bytes()).unwrap();
        assert_eq!(numeric.ids().collect::<Vec<_>>(), [1]);
        assert!(TownLevels::from_tables(b"act\ttown\n0\tNowhere\n", LEVELS.as_bytes()).is_err());
        assert!(TownLevels::from_tables(b"act\tstart\n0\tAct 1 - Town\n", LEVELS.as_bytes()).is_err());
        assert!(TownLevels::from_tables(b"act\ttown\n", LEVELS.as_bytes()).is_err());
    }

    #[test]
    fn room_message_layout() {
        let p = room(true, 0x0123, 0x0456, 40);
        assert_eq!(p.len(), ROOM_MSG_LEN);
        assert_eq!(RoomMessage::parse(&p), Some(RoomMessage { added: true, tile_x: 0x0123, tile_y: 0x0456, level: 40 }));
        assert_eq!(RoomMessage::parse(&room(false, 1, 2, 3)).map(|r| r.added), Some(false));
        assert_eq!(RoomMessage::parse(&p[..5]), None);
        assert_eq!(RoomMessage::parse(&[0x09, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn in_town_from_the_room_set() {
        let towns = towns();
        let feed = |s: &mut AreaState, added, x, level| s.on_room(&RoomMessage::parse(&room(added, x, 7, level)).unwrap());
        let mut s = AreaState::new();
        assert_eq!((s.in_town(Some(&towns)), s.current_level()), (None, None), "nothing loaded");
        s.on_act_load(1);
        feed(&mut s, true, 10, 1);
        feed(&mut s, true, 11, 1);
        assert_eq!((s.in_town(Some(&towns)), s.current_level()), (Some(true), Some(1)));
        assert_eq!(s.in_town(None), None, "no installed town table");
        feed(&mut s, true, 12, 2);
        assert_eq!((s.in_town(Some(&towns)), s.current_level()), (None, None), "town edge: mixed rooms");
        feed(&mut s, false, 10, 1);
        feed(&mut s, false, 11, 1);
        assert_eq!((s.in_town(Some(&towns)), s.current_level()), (Some(false), Some(2)));
        s.on_act_load(40);
        assert_eq!(s.in_town(Some(&towns)), None, "an act load clears the rooms");
        feed(&mut s, true, 20, 40);
        assert_eq!(s.in_town(Some(&towns)), Some(true));
        s.on_act_load(2);
        feed(&mut s, true, 20, 40);
        assert_eq!(s.in_town(Some(&towns)), None, "0x03 names a town the table does not know");
        s.reset();
        assert_eq!(s, AreaState::new());
    }

    /// The town level follows `in_town`: positive only for an all-town room set, unknown (None) otherwise, and an
    /// act change clears it until the new act's rooms arrive.
    #[test]
    fn town_level_positive_unknown_and_act_change() {
        let towns = towns();
        let feed = |s: &mut AreaState, added, x, level| s.on_room(&RoomMessage::parse(&room(added, x, 7, level)).unwrap());
        let mut s = AreaState::new();
        assert_eq!(s.town_level(Some(&towns)), None, "join before 0x03: unknown");
        s.on_act_load(1);
        assert_eq!(s.town_level(Some(&towns)), None, "0x03 alone names the act's town, not the player's room");
        feed(&mut s, true, 10, 1);
        feed(&mut s, true, 11, 1);
        assert_eq!(s.town_level(Some(&towns)), Some(1), "positive");
        assert_eq!(s.town_level(None), None, "no installed table: unknown");
        feed(&mut s, true, 12, 2);
        assert_eq!(s.town_level(Some(&towns)), None, "town edge: unknown");
        feed(&mut s, false, 10, 1);
        feed(&mut s, false, 11, 1);
        assert_eq!((s.in_town(Some(&towns)), s.town_level(Some(&towns))), (Some(false), None), "wilderness");
        s.on_act_load(109);
        assert_eq!(s.town_level(Some(&towns)), None, "act change clears the rooms");
        feed(&mut s, true, 30, 109);
        assert_eq!(s.town_level(Some(&towns)), Some(109), "new act's town");
        feed(&mut s, false, 99, 1);
        assert_eq!(s.town_level(Some(&towns)), Some(109), "removing a room that was never added changes nothing");
    }
}
