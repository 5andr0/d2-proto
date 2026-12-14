//! The "gf" character stats of a v96 save through the generated layout (`spec/save/char_stats.toml`) and the
//! installed tables ([`SaveTables`]: the `CSvBits` and `CSvParam` columns of itemstatcost.txt).

pub use crate::layout::char_stats::{CharStat, CharStats};
pub use d2_bits::{Error, ErrorKind, Reader, Writer};
pub use d2_tables::{BaseColumns, SaveTables, StatColumns};

/// Reads the "gf" character stats of a v96 save (from the "gf" marker to the byte after stat id 511).
pub fn read_char_stats(r: &mut Reader, t: &impl SaveTables) -> Result<CharStats, Error> {
    CharStats::read(r, &crate::layout::char_stats::Params {}, t)
}

/// Writes the "gf" character stats; the inverse of [`read_char_stats`].
pub fn write_char_stats(w: &mut Writer, stats: &CharStats, t: &impl SaveTables) -> Result<(), Error> {
    stats.write(w, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hand-made columns for the test (not game data: widths chosen to exercise the layout).
    struct Columns;

    impl SaveTables for Columns {
        fn base(&self, _code: [u8; 4]) -> Option<BaseColumns> {
            None
        }
        fn stat(&self, id: u16) -> Option<StatColumns> {
            let (bits, param) = match id {
                7 => (9, 0),
                83 => (3, 3),
                _ => return None,
            };
            Some(StatColumns { csv_bits: bits, csv_param: param, ..StatColumns::default() })
        }
    }

    #[test]
    fn char_stats_round_trip() {
        let t = Columns;
        let mut w = Writer::default();
        w.bytes(b"gf");
        w.bits(7, 9);
        w.bits(300, 9);
        w.bits(83, 9);
        w.bits(5, 3);
        w.bits(6, 3);
        w.bits(511, 9);
        let mut bytes = w.finish();
        bytes.extend_from_slice(b"if");
        let stats = CharStats::decode(&bytes, &crate::layout::char_stats::Params {}, &t).unwrap();
        assert_eq!(stats.stats.len(), 3);
        assert_eq!((stats.stats[1].param, stats.stats[1].value), (Some(5), Some(6)));
        assert_eq!(stats.trailing, b"if");
        assert_eq!(stats.encode(&t).unwrap(), bytes);
        let r = &mut Reader::new(&bytes);
        let read = read_char_stats(r, &t).unwrap();
        assert_eq!(r.pos(), bytes.len() - 2);
        let mut w = Writer::default();
        write_char_stats(&mut w, &read, &t).unwrap();
        assert_eq!(w.finish(), bytes[..bytes.len() - 2]);
    }
}
