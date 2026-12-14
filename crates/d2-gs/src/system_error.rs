//! S2C 0xB4 `system_error`: the server code, the classic client's refusal reason, and the localization key the
//! game shows for it.
//!
//! - Code to reason: the client maps the server code to a refusal reason ([`refusal_reason`]).
//! - Reason to string id: 30 loading-screen message string ids ([`REASON_STRING_IDS`]).
//!   With an expansion character, reasons 20 and 21 show the Baal strings instead (string ids 0x5522 and 0x5521).
//! - String id to key: the installed D2R `data/local/lng/strings/ui.json` (`id` and `Key`; skills.json for 5369).
//!
//! The key texts are the game's, read from the installed tables at runtime; this module only names the keys.
//! [`code`] names the server codes.

/// Server 0xB4 codes. Each name follows the text the client shows for it; where the server's condition is
/// known, the comment states it. The join and act checks send the code and close the connection.
pub mod code {
    /// The saved character is invalid.
    pub const BAD_CHARACTER: u32 = 1;
    /// The quest records of the save are invalid.
    pub const BAD_QUESTS: u32 = 2;
    /// The waypoint records of the save are invalid.
    pub const BAD_WAYPOINTS: u32 = 3;
    /// The stats section of the save is invalid.
    pub const BAD_STATS: u32 = 4;
    /// The skills section of the save is invalid.
    pub const BAD_SKILLS: u32 = 5;
    /// Open-game join (0x68) refused: the game id is not [`crate::open_game::OPEN_GAME_ID`], the game does not
    /// exist, or the character name is empty, one character long, unterminated within 16 bytes, or already in the
    /// game.
    pub const ILLEGAL_JOIN: u32 = 6;
    /// The inventory of the save is invalid.
    pub const BAD_INVENTORY: u32 = 7;
    /// The corpse section of the save is invalid.
    pub const BAD_CORPSES: u32 = 8;
    /// The save header is invalid.
    pub const BAD_HEADER: u32 = 9;
    /// The hireling section of the save is invalid.
    pub const BAD_HIRELINGS: u32 = 10;
    /// The NPC introduction records of the save are invalid.
    pub const BAD_INTRODUCTIONS: u32 = 11;
    /// An item of the save is invalid.
    pub const BAD_ITEM: u32 = 12;
    /// An item on a corpse of the save is invalid.
    pub const BAD_CORPSE_ITEM: u32 = 13;
    /// No player unit came out of the save.
    pub const BAD_FILE: u32 = 14;
    /// Open-game join (0x68) refused: the game has 8 players.
    pub const GAME_FULL: u32 = 15;
    /// Open-game join (0x68) refused: the client version is not [`crate::open_game::CLIENT_VERSION`].
    pub const VERSION_MISMATCH: u32 = 16;
    /// The character has not unlocked Nightmare.
    pub const NIGHTMARE_LOCKED: u32 = 17;
    /// The character has not unlocked Hell.
    pub const HELL_LOCKED: u32 = 18;
    /// A softcore character joined a hardcore game.
    pub const SOFTCORE_IN_HARDCORE: u32 = 19;
    /// A hardcore character joined a softcore game.
    pub const HARDCORE_IN_SOFTCORE: u32 = 20;
    /// The hardcore character is dead.
    pub const DEAD_HARDCORE: u32 = 21;
    /// A classic character joined an expansion game.
    pub const CLASSIC_IN_EXPANSION: u32 = 23;
    /// An expansion character (or an expansion class) joined a classic game.
    pub const EXPANSION_IN_CLASSIC: u32 = 24;
    /// The join failed.
    pub const JOIN_FAILED: u32 = 25;
    /// The join is illegal.
    pub const ILLEGAL_JOIN_2: u32 = 26;
}

/// The classic client's refusal reason for a server 0xB4 code. Codes 0, 22 and
/// anything above 26 fall back to reason 9 (unknown failure), as the client does.
pub fn refusal_reason(code: u32) -> u8 {
    match code {
        1..=6 => (code - 1) as u8,
        7..=21 => (code + 3) as u8,
        23..=26 => (code + 2) as u8,
        _ => 9,
    }
}

/// The string id (classic string table index) the client draws for a refusal reason.
pub const REASON_STRING_IDS: [u16; 30] = [
    0x14f5, 0x14f6, 0x14f7, 0x14f8, 0x14f9, 0x14fb, 0x14fa, 0x14ed, 0x14ee, 0x14fc, 0x14fd, 0x14fe, 0x14ff, 0x1500,
    0x1501, 0x1502, 0x1503, 0x1504, 0x1505, 0x14f0, 0x14f4, 0x14f3, 0x14f2, 0x14f1, 0x14ef, 0x2775, 0x2776, 0x14fa,
    0x14fb, 0,
];

/// Localization key of a classic string id that [`REASON_STRING_IDS`] (or the expansion override) uses.
pub fn string_key(id: u16) -> Option<&'static str> {
    Some(match id {
        0x14ed => "strgamefailserverdrop",
        0x14ee => "strgamefailhostleft",
        0x14ef => "strgamefailillegaljoinA",
        0x14f0 => "strgamefailversionmismatch",
        0x14f1 => "strgamefailillegaljoinB",
        0x14f2 => "strgamefailillegaljoinC",
        0x14f3 => "strgamefailillegaljoinE",
        0x14f4 => "strgamefailillegaljoinD",
        0x14f5 => "strgamefailbadchar",
        0x14f6 => "strgamefailbadcharquest",
        0x14f7 => "strgamefailbadcharwaypoint",
        0x14f8 => "strgamefailbadcharstats",
        0x14f9 => "strgamefailbadcharskills",
        0x14fa => "strgamefailjoin",
        0x14fb => "strgamefailillegaljoin",
        0x14fc => "strgamefailunknown",
        0x14fd => "strgamefailbadinv",
        0x14fe => "strgamefailbaddeadbodies",
        0x14ff => "strgamefailbadheader",
        0x1500 => "strgamefailbadhireables",
        0x1501 => "strgamefailbadintrodata",
        0x1502 => "strgamefailbaditem",
        0x1503 => "strgamefailbaddeadbodyitem",
        0x1504 => "strgamefailbadfile",
        0x1505 => "strgamefailillegaljoinF",
        0x2775 => "strgamefailillegaljoinXB",
        0x2776 => "strgamefailillegaljoinXC",
        0x5521 => "strgamefailillegaljoinXE",
        0x5522 => "strgamefailillegaljoinXD",
        _ => return None,
    })
}

/// The string id the client shows for a refusal reason; `expansion` is the character's expansion flag.
pub fn reason_string_id(reason: u8, expansion: bool) -> u16 {
    match (reason, expansion) {
        (20, true) => 0x5522,
        (21, true) => 0x5521,
        _ => REASON_STRING_IDS.get(usize::from(reason)).copied().filter(|&id| id != 0).unwrap_or(0x14fc),
    }
}

/// The localization key the game shows for a server 0xB4 code.
pub fn system_error_key(code: u32, expansion: bool) -> &'static str {
    string_key(reason_string_id(refusal_reason(code), expansion)).unwrap_or("strgamefailunknown")
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_a_key() {
        for reason in 0..29u8 {
            for x in [false, true] {
                assert!(string_key(reason_string_id(reason, x)).is_some(), "reason {reason}");
            }
        }
        assert_eq!(reason_string_id(29, false), 0x14fc, "the table's 0 entry falls back to unknown");
    }

    #[test]
    fn server_codes_map_to_the_game_text() {
        // Server codes against the key the classic client shows.
        let cases = [
            (3, false, "strgamefailbadcharwaypoint"), // bad waypoint
            (4, false, "strgamefailbadcharstats"),
            (5, false, "strgamefailbadcharskills"),
            (8, false, "strgamefailbaddeadbodies"), // corpses
            (17, false, "strgamefailillegaljoinD"), // Nightmare not unlocked: kill Diablo
            (17, true, "strgamefailillegaljoinXD"), // expansion: kill Baal
            (18, false, "strgamefailillegaljoinE"),
            (18, true, "strgamefailillegaljoinXE"),
            (19, false, "strgamefailillegaljoinC"), // softcore joins hardcore
            (20, false, "strgamefailillegaljoinB"), // hardcore joins softcore
            (21, false, "strgamefailillegaljoinA"), // dead hardcore
            (23, true, "strgamefailillegaljoinXB"), // expansion game
            (24, true, "strgamefailillegaljoinXC"), // not an expansion game
            (25, true, "strgamefailjoin"),
            (26, true, "strgamefailillegaljoin"),
            (0, false, "strgamefailunknown"),
            (22, false, "strgamefailunknown"),
            (99, true, "strgamefailunknown"),
        ];
        for (code, x, key) in cases {
            assert_eq!(system_error_key(code, x), key, "code {code} expansion {x}");
        }
        // The named codes show the text their names follow.
        let named = [
            (code::BAD_CHARACTER, "strgamefailbadchar"),
            (code::BAD_QUESTS, "strgamefailbadcharquest"),
            (code::ILLEGAL_JOIN, "strgamefailillegaljoin"),
            (code::BAD_INVENTORY, "strgamefailbadinv"),
            (code::BAD_HEADER, "strgamefailbadheader"),
            (code::BAD_HIRELINGS, "strgamefailbadhireables"),
            (code::BAD_INTRODUCTIONS, "strgamefailbadintrodata"),
            (code::BAD_ITEM, "strgamefailbaditem"),
            (code::BAD_CORPSE_ITEM, "strgamefailbaddeadbodyitem"),
            (code::BAD_FILE, "strgamefailbadfile"),
            (code::GAME_FULL, "strgamefailillegaljoinF"),
            (code::VERSION_MISMATCH, "strgamefailversionmismatch"),
            (code::JOIN_FAILED, "strgamefailjoin"),
            (code::ILLEGAL_JOIN_2, "strgamefailillegaljoin"),
        ];
        for (code, key) in named {
            assert_eq!(system_error_key(code, false), key, "code {code}");
        }
        assert_eq!(refusal_reason(7), 10);
        assert_eq!(refusal_reason(13), 16);
        assert_eq!(refusal_reason(26), 28);
    }
}
