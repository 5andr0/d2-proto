//! The v96 header: the file envelope (signature, version, length, checksum) and the fields the tools and the
//! server read, through the generated head layout (`spec/save/head.toml`, [`crate::layout::head::Header`]).

use std::fmt;

use crate::layout::head::{Header, Params, Reader};

mod hireling;
pub use hireling::SavedHireling;

pub const MAGIC: [u8; 4] = [0x55, 0xaa, 0x55, 0xaa];
pub const VERSION: u32 = 96;
pub const HEADER_LEN: usize = 0x14f;
pub const SAVED_ACT_BANK_OFFSET: usize = 0xa8;
pub const SAVED_ACT_BANK_COUNT: usize = 3;
/// The character name (16 bytes).
const NAME_OFFSET: usize = 0x14;

#[derive(Debug, PartialEq, Eq)]
pub struct SaveHeader<'a> {
    pub name: &'a [u8],
    pub status: u8,
    /// The low five title progression bits of the second saved status byte.
    pub progression: u8,
    pub class_id: u8,
    pub level: u8,
    /// Saved selections in left, right, swap-left and swap-right order.
    pub selected_skills: [SavedSkillSelection; 4],
    /// Raw Normal, Nightmare and Hell act bytes, including the high flag bit.
    pub saved_acts: [u8; SAVED_ACT_BANK_COUNT],
    /// Persistent restore inputs, before table lookup or live unit creation.
    pub hireling: Option<SavedHireling>,
}

/// A v96 selected-skill record. Its position in the header identifies the hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedSkillSelection {
    /// The complete stored skill word, including the high bits.
    pub skill_word: u16,
    /// The raw saved inventory index. Zero indicates no stored item reference.
    pub item_index: u16,
}

impl SavedSkillSelection {
    /// Interpret the saved skill word without resolving a live skill or item.
    pub fn skill_id(self) -> Option<u16> {
        (self.skill_word != u16::MAX).then(|| self.skill_word & 0x0fff)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HeaderError {
    Truncated,
    Signature,
    Version(u32),
    Length { declared: u32, actual: usize },
    Checksum { declared: u32, calculated: u32 },
}

impl fmt::Display for HeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Truncated => write!(f, "truncated legacy character header"),
            Self::Signature => write!(f, "invalid legacy character signature"),
            Self::Version(version) => write!(f, "expected save version {VERSION}, got {version}"),
            Self::Length { declared, actual } => {
                write!(f, "save length is {actual} bytes, header declares {declared}")
            }
            Self::Checksum { declared, calculated } => {
                write!(f, "save checksum {declared:08x} differs from {calculated:08x}")
            }
        }
    }
}

impl std::error::Error for HeaderError {}

impl<'a> SaveHeader<'a> {
    /// Validate the file envelope. The sections after the header remain opaque.
    pub fn parse(data: &'a [u8]) -> Result<Self, HeaderError> {
        let [signature, version, length, stored_checksum] = *data
            .as_chunks::<4>()
            .0
            .first_chunk()
            .ok_or(HeaderError::Truncated)?;
        if signature != MAGIC {
            return Err(HeaderError::Signature);
        }
        let version = u32::from_le_bytes(version);
        if version != VERSION {
            return Err(HeaderError::Version(version));
        }
        if data.len() < HEADER_LEN {
            return Err(HeaderError::Truncated);
        }
        let declared = u32::from_le_bytes(length);
        if usize::try_from(declared) != Ok(data.len()) {
            return Err(HeaderError::Length {
                declared,
                actual: data.len(),
            });
        }
        let declared = u32::from_le_bytes(stored_checksum);
        let calculated = checksum(data);
        if declared != calculated {
            return Err(HeaderError::Checksum { declared, calculated });
        }
        // The envelope is checked above, so the fixed-width header layout cannot fail here.
        let header = Header::read(&mut Reader::new(&data[..HEADER_LEN]), &Params {})
            .map_err(|_| HeaderError::Truncated)?;
        // The name borrows from the save; the layout holds the same 16 bytes.
        let name = &data[NAME_OFFSET..NAME_OFFSET + 16];
        debug_assert_eq!(name, header.name.as_slice());
        Ok(Self {
            name: name.split(|&byte| byte == 0).next().unwrap_or_default(),
            status: header.status,
            progression: header.progression & 0x1f,
            class_id: header.class,
            level: header.level,
            selected_skills: std::array::from_fn(|position| {
                let selection = &header.selected_skills[position];
                SavedSkillSelection { skill_word: selection.skill, item_index: selection.item_index }
            }),
            saved_acts: std::array::from_fn(|bank| header.town[bank]),
            hireling: SavedHireling::from_merc(&header.merc),
        })
    }
}

pub fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0_u32;
    for (index, &byte) in data.iter().enumerate() {
        let byte = if (12..16).contains(&index) { 0 } else { byte };
        sum = sum.rotate_left(1).wrapping_add(u32::from(byte));
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_all_four_raw_selected_skill_records() {
        let mut bytes = [0; HEADER_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        bytes[0x74..0x8c].copy_from_slice(&[
            0x99, 0x99, 0x99, 0x99, // Last hotkey before the selection records.
            0x23, 0xd1, 0, 0, // Left.
            0xff, 0xff, 0xef, 0xbe, // Right, absent skill with an opaque index.
            0x34, 0xa2, 0x02, 0x01, // Swap-left.
            0, 0, 0, 0, // Swap-right, skill zero.
            0x77, 0x77, 0x77, 0x77, // Appearance after the selection records.
        ]);
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());

        let header = SaveHeader::parse(&bytes).unwrap();
        assert_eq!(
            header.selected_skills.map(|record| (
                record.skill_word,
                record.skill_id(),
                record.item_index
            )),
            [
                (0xd123, Some(0x123), 0),
                (0xffff, None, 0xbeef),
                (0xa234, Some(0x234), 0x0102),
                (0, Some(0), 0),
            ],
        );

        let max_masked_skill = SavedSkillSelection {
            skill_word: 0x8fff,
            item_index: 0,
        };
        assert_eq!(max_masked_skill.skill_id(), Some(4095));
    }

    #[test]
    fn exposes_masked_title_progression_and_raw_saved_acts() {
        let mut bytes = [0; HEADER_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        bytes[0x24] = 0x24;
        bytes[0x25] = 0xf2;
        bytes[0x2b] = 83;
        bytes[0xa8..0xac].copy_from_slice(&[0x81, 0x03, 0xff, 0x84]);
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());

        let header = SaveHeader::parse(&bytes).unwrap();
        assert_eq!(header.status, 0x24);
        assert_eq!(header.progression, 18);
        assert_eq!(header.level, 83);
        assert_eq!(header.saved_acts, [0x81, 0x03, 0xff]);
    }
}
