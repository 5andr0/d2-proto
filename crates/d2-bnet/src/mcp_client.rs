//! MCP (realm character server) messages from the client (layout: spec/mcp/mcp_client.toml).
//!
//! Classic field layouts: BNETDocs MCP packet pages (public protocol documentation), checked against
//! what realmd apps/realmd/d2cs.zig reads (open-source server implementation).

use super::wire::{Body, Reader, WireError, WireResult, Writer, dispatch, message};

/// Character classes as MCP_CHARCREATE takes them (statstrings hold the class plus one).
pub mod class {
    pub const AMAZON: u32 = 0;
    pub const SORCERESS: u32 = 1;
    pub const NECROMANCER: u32 = 2;
    pub const PALADIN: u32 = 3;
    pub const BARBARIAN: u32 = 4;
    pub const DRUID: u32 = 5;
    pub const ASSASSIN: u32 = 6;
}

/// MCP_CHARCREATE flags (BNETDocs).
pub mod char_flags {
    pub const CLASSIC: u16 = 0x00;
    pub const HARDCORE: u16 = 0x04;
    pub const DEAD: u16 = 0x08;
    pub const EXPANSION: u16 = 0x20;
    pub const LADDER: u16 = 0x40;
}

/// MCP_CREATEGAME difficulty values (bits 12-13).
pub mod difficulty {
    pub const NORMAL: u32 = 0x0000;
    pub const NIGHTMARE: u32 = 0x1000;
    pub const HELL: u32 = 0x2000;
}

message!(
    /// 0x01 MCP_STARTUP: the realm ticket from SID_LOGONREALMEX without its address and port.
    /// BNETDocs ends it with the Battle.net unique name; the C# launcher leaves it out and
    /// realmd reads only the first four dwords, so it is optional.
    Startup {
        mcp_cookie: u32,
        mcp_status: u32,
        chunk1: [u32; 2],
        chunk2: [u32; 12],
        unique_name: Option<String>,
    }
);
message!(
    /// 0x02 MCP_CHARCREATE.
    CharCreate { character_class: u32, flags: u16, name: String }
);
message!(
    /// 0x03 MCP_CREATEGAME. `unknown` is 1 in every client capture BNETDocs lists;
    /// `level_difference` 0xff means unrestricted.
    CreateGame {
        request_id: u16,
        difficulty: u32,
        unknown: u8,
        level_difference: u8,
        max_players: u8,
        game_name: String,
        password: String,
        description: String,
    }
);
message!(
    /// 0x04 MCP_JOINGAME.
    JoinGame { request_id: u16, game_name: String, password: String }
);
message!(
    /// 0x05 MCP_GAMELIST. `filter` is 0 in the classic client; `search` filters names.
    GameList { request_id: u16, filter: u32, search: String }
);
message!(
    /// 0x06 MCP_GAMEINFO.
    GameInfo { request_id: u16, game_name: String }
);
message!(
    /// 0x07 MCP_CHARLOGON.
    CharLogon { name: String }
);
message!(
    /// 0x0A MCP_CHARDELETE. BNETDocs calls the u16 unknown; realmd echoes it as a request id.
    CharDelete { request_id: u16, name: String }
);
message!(
    /// 0x11 MCP_REQUESTLADDERDATA.
    RequestLadderData { ladder_type: u8, starting_position: u16 }
);

/// The MCP_REQUESTLADDERDATA ladder type (BNETDocs): the overall ladder of a realm kind, or with `class` (the MCP
/// class, Amazon 0, Sorceress 1, Necromancer 2, Paladin 3, Barbarian 4, Druid 5, Assassin 6) that class's ladder.
pub const fn ladder_type(expansion: bool, hardcore: bool, class: Option<u8>) -> u8 {
    let overall = match (expansion, hardcore) {
        (false, true) => 0x00,
        (false, false) => 0x09,
        (true, true) => 0x13,
        (true, false) => 0x1b,
    };
    match class {
        Some(class) => overall + class + 1,
        None => overall,
    }
}
message!(
    /// 0x12 MCP_MOTD.
    Motd {}
);
message!(
    /// 0x13 MCP_CANCELGAMECREATE (no reply).
    CancelGameCreate {}
);
message!(
    /// 0x16 MCP_CHARRANK in realmd's order (name, then two dwords). BNETDocs lists the two
    /// dwords (hardcore, expansion) before the name; unresolved. No reply is known;
    /// realmd sends none.
    CharRank { name: String, unknown1: u32, unknown2: u32 }
);
message!(
    /// 0x17 MCP_CHARLIST (pre-1.10 list without expiration; realmd does not answer it).
    CharList { requested: u32 }
);
message!(
    /// 0x18 MCP_CHARUPGRADE: converts a classic character to expansion.
    CharUpgrade { name: String }
);
message!(
    /// 0x19 MCP_CHARLIST2 (up to 8 characters in the classic client).
    CharList2 { requested: u32 }
);

pub const CHARACTER_ACTS_VERSION: u8 = 1;

/// Explicit private 3.4 realm requests. Only use with a known compatible gateway.
/// The choice is part of the create itself, so a failed poll never calls for an ordinary create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerrorZones {
    Eligibility { nonce: u32 },
    Create { nonce: u32, enabled: bool, game: CreateGame },
}

pub const TERROR_ZONES_ID: u8 = 0xe3;
pub const TERROR_ZONES_VERSION: u8 = 1;

#[derive(Clone, Copy)]
pub(super) enum TerrorOp {
    Eligibility = 1,
    Create = 2,
}

impl TerrorOp {
    pub(super) fn write(self, w: &mut Writer, nonce: u32) {
        w.u8(TERROR_ZONES_VERSION);
        w.u8(self as u8);
        w.u32(nonce);
    }

    pub(super) fn read(r: &mut Reader<'_>) -> WireResult<(Self, u32)> {
        if r.u8("version")? != TERROR_ZONES_VERSION {
            return Err(WireError::InvalidValue { field: "version" });
        }
        let op = match r.u8("op")? {
            1 => Self::Eligibility,
            2 => Self::Create,
            _ => return Err(WireError::InvalidValue { field: "op" }),
        };
        Ok((op, r.u32("nonce")?))
    }
}

impl Body for TerrorZones {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        match self {
            Self::Eligibility { nonce } => TerrorOp::Eligibility.write(w, *nonce),
            Self::Create { nonce, enabled, game } => {
                TerrorOp::Create.write(w, *nonce);
                w.u8(u8::from(*enabled));
                game.encode_body(w)?;
            }
        }
        Ok(())
    }

    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        Ok(match TerrorOp::read(r)? {
            (TerrorOp::Eligibility, nonce) => Self::Eligibility { nonce },
            (TerrorOp::Create, nonce) => {
                let enabled = match r.u8("enabled")? {
                    0 => false,
                    1 => true,
                    _ => return Err(WireError::InvalidValue { field: "enabled" }),
                };
                Self::Create { nonce, enabled, game: CreateGame::decode_body(r)? }
            }
        })
    }
}

/// 0xE2. Explicit gateway request for saved acts after MCP_CHARLIST2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharacterActs {
    pub version: u8,
    pub nonce: u32,
}

impl CharacterActs {
    fn check_version(version: u8) -> WireResult<()> {
        if version != CHARACTER_ACTS_VERSION {
            return Err(WireError::InvalidValue { field: "version" });
        }
        Ok(())
    }
}

impl Body for CharacterActs {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        Self::check_version(self.version)?;
        w.u8(self.version);
        w.u32(self.nonce);
        Ok(())
    }

    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let version = r.u8("version")?;
        Self::check_version(version)?;
        Ok(Self { version, nonce: r.u32("nonce")? })
    }
}

// 0x08 to 0x10 have no public name: BNETDocs lists none, and neither PvPGN d2cs nor realmd
// handles them. When a client sends them is UNRESOLVED.

message!(
    /// 0x08: a request id and one text (the request id becomes the awaited sequence).
    Unnamed08 { request_id: u16, text: String }
);
message!(
    /// 0x09: a request id and one text, as 0x08.
    Unnamed09 { request_id: u16, text: String }
);
message!(
    /// 0x0B: two texts.
    Unnamed0B { text1: String, text2: String }
);
message!(
    /// 0x0C: one text.
    Unnamed0C { text: String }
);
message!(
    /// 0x0D: an empty body.
    Unnamed0D {}
);
message!(
    /// 0x0F: an empty body.
    Unnamed0F {}
);
message!(
    /// 0x10: an empty body.
    Unnamed10 {}
);

dispatch!(
    /// Every client-to-server MCP message this codec models.
    McpClient {
        0x01 => Startup,
        0x02 => CharCreate,
        0x03 => CreateGame,
        0x04 => JoinGame,
        0x05 => GameList,
        0x06 => GameInfo,
        0x07 => CharLogon,
        0x08 => Unnamed08,
        0x09 => Unnamed09,
        0x0a => CharDelete,
        0x0b => Unnamed0B,
        0x0c => Unnamed0C,
        0x0d => Unnamed0D,
        0x0f => Unnamed0F,
        0x10 => Unnamed10,
        0x11 => RequestLadderData,
        0x12 => Motd,
        0x13 => CancelGameCreate,
        0x16 => CharRank,
        0x17 => CharList,
        0x18 => CharUpgrade,
        0x19 => CharList2,
        0xe2 => CharacterActs,
        0xe3 => TerrorZones,
    }
);

#[cfg(test)]
mod ladder_tests {
    use super::ladder_type;

    #[test]
    fn ladder_types_follow_the_realm_kind_and_class() {
        assert_eq!(ladder_type(false, true, None), 0x00);
        assert_eq!(ladder_type(false, false, None), 0x09);
        assert_eq!(ladder_type(true, true, None), 0x13);
        assert_eq!(ladder_type(true, false, None), 0x1b);
        assert_eq!(ladder_type(false, true, Some(4)), 0x05, "classic hardcore Barbarian");
        assert_eq!(ladder_type(false, false, Some(0)), 0x0a, "classic Amazon");
        assert_eq!(ladder_type(true, true, Some(6)), 0x1a, "expansion hardcore Assassin");
        assert_eq!(ladder_type(true, false, Some(5)), 0x21, "expansion Druid");
    }
}
