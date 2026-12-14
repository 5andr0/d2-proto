//! Diablo II character statstrings.
//!
//! The MCP character list carries the character blob alone; a chat statstring is the product
//! tag ("PX2D"), then `realm,character,` and the same blob, or the product tag alone for a
//! user without a realm character. Blob layout from realmd apps/realmd/d2cs.zig
//! writeStatString (open-source server implementation) and BNETDocs "Diablo II statstrings"
//! (public protocol documentation):
//!
//! | bytes  | field                                                      |
//! |--------|------------------------------------------------------------|
//! | 0..2   | realm character count, 14-bit (7 bits a byte, bit 7 set)   |
//! | 2..13  | 11 appearance graphic codes (0xff = none)                  |
//! | 13     | class + 1 (Amazon = 1 ... Assassin = 7)                    |
//! | 14..25 | 11 appearance colour transforms                            |
//! | 25     | level                                                      |
//! | 26..28 | flags, 14-bit: hardcore 0x04, died 0x08, expansion 0x20, ladder 0x40, title progression bits 8-12 |
//! | 28..30 | unknown 14-bit field                                        |
//! | 30     | legacy marker (realm writer: 1 for ladder, else 0xff)       |
//! | 31..33 | two unknown bytes (0xff = 0)                               |
//! | 33..   | guild tag up to the end                                    |

use super::wire::{CBytes, WireError, WireResult};

pub const FLAG_HARDCORE: u16 = 0x04;
pub const FLAG_DIED: u16 = 0x08;
pub const FLAG_EXPANSION: u16 = 0x20;
pub const FLAG_LADDER: u16 = 0x40;

/// What a character blob says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CharacterSummary {
    /// MCP_CHARCREATE class (Amazon = 0).
    pub class: u8,
    pub level: u8,
    pub flags: u16,
    /// Historical decoding of byte 30. Use MCP CharacterActs for a confirmed saved act.
    pub act: u8,
    pub appearance: [u8; 11],
    pub colors: [u8; 11],
    pub guild_tag: Vec<u8>,
}

impl CharacterSummary {
    pub fn hardcore(&self) -> bool {
        self.flags & FLAG_HARDCORE != 0
    }
    pub fn dead(&self) -> bool {
        self.flags & FLAG_DIED != 0
    }
    pub fn expansion(&self) -> bool {
        self.flags & FLAG_EXPANSION != 0
    }
    pub fn ladder(&self) -> bool {
        self.flags & FLAG_LADDER != 0
    }
    /// Difficulties completed, as the title progression the character select shows.
    pub fn title_progression(&self) -> u8 {
        ((self.flags >> 8) & 0x1f) as u8
    }
}

fn dec14(lo: u8, hi: u8) -> u16 {
    u16::from(lo & 0x7f) | (u16::from(hi & 0x7f) << 7)
}

fn enc14(value: u16, field: &'static str) -> WireResult<[u8; 2]> {
    if value > 0x3fff {
        return Err(WireError::InvalidValue { field });
    }
    Ok([0x80 | value as u8, 0x80 | (value >> 7) as u8])
}

/// Builds the binary C string for a realm character list, without its terminator.
/// The legacy ladder marker is independent of the saved act, so `summary.act` is ignored.
pub fn encode_character(summary: &CharacterSummary, count: u16) -> WireResult<CBytes> {
    encode_summary(summary, count, 6)
}

/// Encode a character list entry for a separately selected native realm.
/// Class seven needs the expansion flag. The marker and count use the same
/// representation as the other classes.
pub fn encode_character_d2r(summary: &CharacterSummary, count: u16) -> WireResult<CBytes> {
    encode_summary(summary, count, if summary.expansion() { 7 } else { 6 })
}

fn encode_summary(summary: &CharacterSummary, count: u16, max_class: u8) -> WireResult<CBytes> {
    if summary.class > max_class {
        return Err(WireError::InvalidValue { field: "class" });
    }
    if summary.level == 0 {
        return Err(WireError::InvalidValue { field: "level" });
    }
    if summary.guild_tag.contains(&0) {
        return Err(WireError::InvalidText { field: "guild_tag" });
    }
    let nonzero = |byte: u8| if byte == 0 { 0xff } else { byte };
    let mut blob = Vec::with_capacity(33 + summary.guild_tag.len());
    blob.extend(enc14(count, "count")?);
    blob.extend(summary.appearance.map(nonzero));
    blob.push(summary.class + 1);
    blob.extend(summary.colors.map(nonzero));
    blob.push(summary.level);
    blob.extend(enc14(summary.flags, "flags")?);
    blob.extend([0x80, 0x80]);
    blob.extend([if summary.ladder() { 1 } else { 0xff }, 0xff, 0xff]);
    blob.extend_from_slice(&summary.guild_tag);
    Ok(CBytes(blob))
}

fn none_zero(b: u8) -> u8 {
    if b == 0xff { 0 } else { b }
}

/// Parses a character blob; `None` when it is shorter than the fixed fields.
pub fn parse_character(blob: &[u8]) -> Option<CharacterSummary> {
    if blob.len() < 33 || blob[13] == 0 {
        return None;
    }
    let mut appearance = [0; 11];
    appearance.copy_from_slice(&blob[2..13]);
    let mut colors = [0; 11];
    colors.copy_from_slice(&blob[14..25]);
    Some(CharacterSummary {
        class: blob[13] - 1,
        level: blob[25],
        flags: dec14(blob[26], blob[27]),
        act: none_zero(blob[30]),
        appearance,
        colors,
        guild_tag: blob[33..].to_vec(),
    })
}

/// A chat user's statstring.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChatStatstring {
    /// The product tag as sent ("PX2D" for Lord of Destruction).
    pub product: [u8; 4],
    pub realm: Option<String>,
    pub character: Option<String>,
    pub summary: Option<CharacterSummary>,
}

/// Parses a chat statstring (SID_CHATEVENT user text, SID_ENTERCHAT statstring).
pub fn parse_chat(statstring: &[u8]) -> Option<ChatStatstring> {
    let product: [u8; 4] = statstring.get(..4)?.try_into().ok()?;
    let rest = &statstring[4..];
    let mut out = ChatStatstring { product, ..Default::default() };
    if rest.is_empty() {
        return Some(out);
    }
    let mut parts = rest.splitn(3, |&b| b == b',');
    out.realm = parts.next().map(super::wire::bytes_text);
    out.character = parts.next().map(super::wire::bytes_text);
    out.summary = parts.next().and_then(parse_character);
    Some(out)
}
