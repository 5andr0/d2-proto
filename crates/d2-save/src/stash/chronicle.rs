//! First discoveries share the stash's account and mode. Each category uses
//! its own key space. Keep the order and raw source of every existing entry.
use super::{Chronicle, D2rStash, Stash, invalid};
use crate::layout::d2r_stash::Discovery;
use std::{collections::BTreeSet, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChronicleKind {
    Set,
    Unique,
    Runeword,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChronicleEntry {
    pub kind: ChronicleKind,
    /// Set item or unique file index, or the runeword's localized name string ID.
    pub id: u32,
    /// Localized name of the source. Runeword creation has no drop source.
    pub source: u16,
    /// Whole Unix minutes when the discovery received credit.
    pub minutes: u32,
}

fn groups(c: &Chronicle) -> [(ChronicleKind, &[Discovery]); 3] {
    [
        (ChronicleKind::Set, &c.set_entries),
        (ChronicleKind::Unique, &c.unique_entries),
        (ChronicleKind::Runeword, &c.runeword_entries),
    ]
}

pub(super) fn validate(c: &Chronicle, trailing: &[u8]) -> io::Result<()> {
    // The writer can leave another header's worth of bytes after the entries.
    if !matches!(trailing.len(), 0 | 64) {
        return Err(invalid("invalid Chronicle extent"));
    }
    for (_, rows) in groups(c) {
        let mut ids = BTreeSet::new();
        for row in rows {
            if !ids.insert(row.id) {
                return Err(invalid("duplicate Chronicle entry"));
            }
        }
    }
    Ok(())
}

impl Stash {
    /// Return the account's discoveries in section order, without reinterpreting
    /// unknown string IDs or replacing the original source or date.
    pub fn chronicle_entries(&self) -> io::Result<Vec<ChronicleEntry>> {
        let section = D2rStash::decode(&self.chronicle).map_err(invalid)?;
        let c = section.chronicle.ok_or_else(|| invalid("missing Chronicle"))?;
        Ok(groups(&c).into_iter().flat_map(|(kind, rows)| {
            rows.iter().map(move |d| ChronicleEntry { kind, id: d.id, source: d.source, minutes: d.minutes })
        }).collect())
    }

    /// Append to just one group. An entry already in that group keeps its first
    /// source and minute. A rejected edit leaves the entire section untouched.
    pub fn record_discovery(&mut self, entry: ChronicleEntry) -> io::Result<bool> {
        let mut section = D2rStash::decode(&self.chronicle).map_err(invalid)?;
        let c = section.chronicle.as_mut().ok_or_else(|| invalid("missing Chronicle"))?;
        let (count, rows) = match entry.kind {
            ChronicleKind::Set => (&mut c.sets, &mut c.set_entries),
            ChronicleKind::Unique => (&mut c.uniques, &mut c.unique_entries),
            ChronicleKind::Runeword => (&mut c.runewords, &mut c.runeword_entries),
        };
        if rows.iter().any(|d| d.id == entry.id) {
            return Ok(false);
        }
        let source = match (entry.kind, entry.source) {
            (ChronicleKind::Runeword, 0) => 0,
            (ChronicleKind::Runeword, _) => return Err(invalid("runeword discovery has a drop source")),
            (_, 0) => 0x6a5d,
            (_, source) => source,
        };
        if entry.id > u32::from(u16::MAX) {
            return Err(invalid("Chronicle ID does not fit the discovery event"));
        }
        *count = count.checked_add(1).ok_or_else(|| invalid("too many Chronicle entries"))?;
        rows.push(Discovery { id: entry.id, source, minutes: entry.minutes });
        section.header.length = u16::try_from(section.encode().len()).map_err(invalid)?;
        let updated = section.encode();
        if D2rStash::decode(&updated).map_err(invalid)? != section {
            return Err(invalid("Chronicle entry changed during encoding"));
        }
        self.chronicle = updated;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_tables::TxtSaveTables;

    #[test]
    fn first_discovery_uses_the_native_groups_and_preserves_every_other_byte() {
        let tables = TxtSaveTables::default();
        for tail in [0, 64] {
            let mut stash = Stash::empty();
            let mut section = D2rStash::decode(stash.chronicle()).unwrap();
            section.header.extra[27] = 0x94;
            section.chronicle.as_mut().unwrap().reserved[2] = 0x13;
            section.trailing = vec![0x82; tail];
            section.header.length = (84 + tail) as u16;
            stash.chronicle = section.encode();
            let empty = stash.encode_native(&tables).unwrap();
            let unique = ChronicleEntry { kind: ChronicleKind::Unique, id: 8, source: 0x0405, minutes: 0x01234567 };
            let word = ChronicleEntry { kind: ChronicleKind::Runeword, id: 0x8234, source: 0, minutes: 0x02030405 };
            let set = ChronicleEntry { kind: ChronicleKind::Set, id: 8, source: 0, minutes: 0x18171615 };
            for entry in [word, unique, set] {
                assert!(stash.record_discovery(entry).unwrap());
            }
            let expected = [ChronicleEntry { source: 0x6a5d, ..set }, unique, word];
            assert_eq!(stash.chronicle_entries().unwrap(), expected);
            let mut bytes = empty;
            let at = bytes.len() - 84 - tail;
            bytes[at + 16..at + 18].copy_from_slice(&((114 + tail) as u16).to_le_bytes());
            bytes[at + 70..at + 76].copy_from_slice(&[1, 0, 1, 0, 1, 0]);
            bytes.splice(at + 84..at + 84, [
                8, 0, 0, 0, 0x5d, 0x6a, 0x15, 0x16, 0x17, 0x18,
                8, 0, 0, 0, 5, 4, 0x67, 0x45, 0x23, 1,
                0x34, 0x82, 0, 0, 0, 0, 5, 4, 3, 2,
            ]);
            assert_eq!(stash.encode_native(&tables).unwrap(), bytes);
            let mut loaded = Stash::parse_native(&bytes, &tables).unwrap();
            assert!(!loaded.record_discovery(ChronicleEntry { source: 42, minutes: 123, ..unique }).unwrap());
            assert!(loaded.record_discovery(ChronicleEntry { id: 0x1_0000, ..unique }).is_err());
            assert!(loaded.record_discovery(ChronicleEntry { id: 6, source: 1, ..word }).is_err());
            assert_eq!(loaded.chronicle_entries().unwrap(), expected);
            assert_eq!(loaded.encode_native(&tables).unwrap(), bytes);
            loaded.pages[2].gold = 734;
            assert_eq!(loaded.chronicle(), stash.chronicle());
        }
    }

    #[test]
    fn chronicle_rejects_truncated_overlong_and_repeated_discoveries() {
        let tables = TxtSaveTables::default();
        let mut bytes = Stash::empty_bytes();
        let at = bytes.len() - 148;
        bytes[at + 70..at + 72].copy_from_slice(&2u16.to_le_bytes());
        assert!(Stash::parse_native(&bytes, &tables).is_err());
        bytes.splice(at + 84..at + 84, [0; 20]);
        bytes[at + 16..at + 18].copy_from_slice(&168u16.to_le_bytes());
        assert!(Stash::parse_native(&bytes, &tables).is_err());
        bytes[at + 94] = 1;
        assert!(Stash::parse_native(&bytes, &tables).is_ok());
        bytes.push(0);
        bytes[at + 16..at + 18].copy_from_slice(&169u16.to_le_bytes());
        assert!(Stash::parse_native(&bytes, &tables).is_err());
        bytes[at + 70..at + 72].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(Stash::parse_native(&bytes, &tables).is_err());
    }
}
