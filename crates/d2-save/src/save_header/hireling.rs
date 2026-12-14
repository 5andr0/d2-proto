use super::HeaderError;
use crate::layout::head::{Merc, Params, Reader};

/// The hireling record in the header.
const MERC_OFFSET: usize = 0xaf;

/// Fields the hireling restore reads from the version-96 character header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SavedHireling {
    /// Seed for rolling hireling stats.
    pub seed: u32,
    /// Offset from the first name in the selected hireling table row.
    pub name_index: u16,
    pub hireling_id: u16,
    pub experience: u32,
    pub dead: bool,
}

impl SavedHireling {
    pub(crate) fn read(save: &[u8]) -> Result<Option<Self>, HeaderError> {
        let record = save.get(MERC_OFFSET..).ok_or(HeaderError::Truncated)?;
        let merc = Merc::read(&mut Reader::new(record), &Params {}).map_err(|_| HeaderError::Truncated)?;
        Ok(Self::from_merc(&merc))
    }

    /// The restore inputs of the header's hireling record (`spec/save/head.toml` `merc`). Its four reserved
    /// dwords do not take part in the presence test or in loading the unit.
    pub(crate) fn from_merc(merc: &Merc) -> Option<Self> {
        if merc.seed == 0 && merc.name == 0 && merc.experience == 0 {
            return None;
        }
        Some(Self {
            seed: merc.seed,
            name_index: merc.name,
            hireling_id: merc.hireling_id,
            experience: merc.experience,
            dead: merc.flags & (1 << 16) != 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save_header::{HEADER_LEN, MAGIC, SaveHeader, VERSION, checksum};

    fn from_header(mut bytes: [u8; HEADER_LEN]) -> Option<SavedHireling> {
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        let sum = checksum(&bytes);
        bytes[12..16].copy_from_slice(&sum.to_le_bytes());
        SaveHeader::parse(&bytes).unwrap().hireling
    }

    #[test]
    fn only_seed_name_or_experience_makes_a_restore_candidate() {
        let mut bytes = [0; HEADER_LEN];
        bytes[0xaf..0xb3].fill(0xff); // Flags, including saved death.
        bytes[0xb9..0xbb].fill(0xff); // Type by itself never requests creation.
        bytes[0xbf..0xcf].fill(0xff); // Reserved.
        assert_eq!(from_header(bytes), None);
        for offset in [0xb6, 0xb8, 0xbe] {
            let mut candidate = bytes;
            candidate[offset] = 0x80;
            assert!(from_header(candidate).is_some());
        }
    }

    #[test]
    fn retains_unsigned_fields_and_only_the_saved_death_bit() {
        let mut bytes = [0; HEADER_LEN];
        bytes[0xaf..0xbf].copy_from_slice(&[
            0xff, 0xff, 0xfe, 0xff, 0x98, 0xba, 0xdc, 0xfe, 0x34, 0x81, 0x2a, 0x01, 0xef, 0xcd,
            0xab, 0x89,
        ]);
        let expected = SavedHireling {
            seed: 0xfedc_ba98,
            name_index: 0x8134,
            hireling_id: 0x012a,
            experience: 0x89ab_cdef,
            dead: false,
        };
        assert_eq!(from_header(bytes), Some(expected));
        bytes[0xb1] |= 1;
        assert_eq!(
            from_header(bytes),
            Some(SavedHireling {
                dead: true,
                ..expected
            })
        );
        assert_eq!(
            SavedHireling::read(&bytes[..0xbe]),
            Err(HeaderError::Truncated)
        );
    }
}
