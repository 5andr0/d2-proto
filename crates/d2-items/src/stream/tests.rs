use super::*;
use std::collections::HashMap;

/// Hand-made columns for the tests (not game data: widths chosen to exercise the layout).
#[derive(Default)]
struct Columns {
    stats: HashMap<u16, StatColumns>,
    bases: HashMap<[u8; 4], BaseColumns>,
}

impl SaveTables for Columns {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        self.bases.get(&code).copied()
    }
    fn stat(&self, id: u16) -> Option<StatColumns> {
        self.stats.get(&id).copied()
    }
}

fn stat(save_bits: u32, save_add: i64, save_param_bits: u32) -> StatColumns {
    StatColumns { save_bits, save_add, save_param_bits, csv_bits: save_bits, csv_param: save_param_bits, val_shift: 0 }
}

fn columns() -> Columns {
    let mut c = Columns::default();
    for (id, s) in [
        (7, stat(9, 32, 0)),
        (17, stat(9, 0, 0)),
        (18, stat(9, 0, 0)),
        (31, stat(11, 10, 0)),
        (72, stat(9, 0, 0)),
        (73, stat(8, 0, 0)),
        (83, stat(3, 0, 3)),
        (107, stat(3, 0, 9)),
        (194, stat(4, 0, 0)),
        (356, stat(2, 0, 0)),
    ] {
        c.stats.insert(id, s);
    }
    c.bases.insert(*b"cap ", BaseColumns { armor: true, ..BaseColumns::default() });
    c.bases.insert(*b"gld ", BaseColumns { gold: true, ..BaseColumns::default() });
    c.bases.insert(*b"bks ", BaseColumns { quest: true, quest_diff_check: true, ..BaseColumns::default() });
    c
}

/// A complete magic cap (client form, identified) with defense, durability and a stat list, then a trailing byte.
fn magic_cap() -> Vec<u8> {
    let mut w = Writer::default();
    w.bits(0x10, 32);
    w.bits(101, 10);
    w.bits(3, 3);
    w.bits(500, 16);
    w.bits(600, 16);
    w.bits(u64::from(u32::from_le_bytes(*b"cap ")), 32);
    w.bits(0, 3); // socketed children
    w.bits(30, 7); // ilvl
    w.bits(4, 4); // magic
    w.bits(0, 1);
    w.bits(0, 1);
    w.bits(12, 11);
    w.bits(345, 11);
    w.bits(15, 11); // armor class 5 + 10
    w.bits(12, 8); // max durability
    w.bits(11, 9); // durability
    w.bits(107, 9); // stat 107 with a param
    w.bits(54, 9);
    w.bits(2, 3);
    w.bits(17, 9); // damage lead: no param, two values
    w.bits(100, 9);
    w.bits(120, 9);
    w.bits(511, 9);
    w.bits(0b101, 3); // the item ends at a byte boundary: a trailing byte
    w.finish()
}

/// Every item decodes, re-encodes to the same bytes, and in the save form carries the seed and realm bit.
#[test]
fn item_layouts_round_trip_in_both_forms() {
    let t = columns();
    let mut w = Writer::default();
    // A compact quest item (save form): flags, format, mode 0 stored, code, quest difficulty, realm bit.
    w.bits(0x0020_0010, 32);
    w.bits(101, 10);
    w.bits(0, 3);
    w.bits(0, 4);
    w.bits(3, 4);
    w.bits(1, 4);
    w.bits(1, 3);
    w.bits(u64::from(u32::from_le_bytes(*b"bks ")), 32);
    w.bits(2, 2);
    w.bits(0, 1);
    let bytes = w.finish();
    let item = decode_item(&bytes, ItemForm::Save, &t).unwrap();
    let coded = item.compact.as_ref().unwrap().coded.as_ref().unwrap();
    assert_eq!(coded.quest_difficulty, Some(2));
    assert_eq!(item.compact.as_ref().unwrap().realm.as_ref().map(|r| r.present), Some(false));
    assert_eq!(encode_item(&item, &t).unwrap(), bytes);

    // A complete magic cap (client form, identified) with defense, durability and a stat list.
    let bytes = magic_cap();
    let item = decode_item(&bytes, ItemForm::Client, &t).unwrap();
    let rest = item.complete.as_ref().unwrap().rest.as_ref().unwrap();
    assert_eq!(rest.armor_class, Some(15));
    assert_eq!(internal_value(15, t.stats[&31]), 5);
    let item_layout::CompleteRestStats::PlainStatLists(lists) = rest.stats.as_ref().unwrap() else { panic!() };
    assert_eq!(lists.base.stats.len(), 3);
    assert_eq!(lists.base.stats[1].value2, Some(120));
    assert_eq!(encode_item(&item, &t).unwrap(), bytes);
    // The same bits in the save form need a seed and realm data, so they no longer decode to the same item.
    assert_ne!(decode_item(&bytes, ItemForm::Save, &t).ok(), Some(item));
}

/// `read_partial` keeps the fields read before a cut and names the path down to the field that failed; it leaves the
/// pad bits to `read`.
#[test]
fn read_partial_keeps_the_fields_before_the_stop() {
    let t = columns();
    let bytes = magic_cap();
    let p = ItemForm::Client.params();

    // Bit 168 falls inside the current durability (bits 166..175, after the maximum at 158..166).
    let (item, stop) = Item::read_partial(&mut Reader::new(&bytes[..21]), &p, &t);
    let stop = stop.unwrap();
    assert_eq!(stop.error.kind, ErrorKind::Eof);
    assert_eq!(stop.fields()[..2], ["complete", "rest"]);
    assert_eq!(stop.fields()[2..], ["durability", "current"]);
    assert_eq!(stop.bit(), 166);
    assert_eq!(stop.bit_of("durability"), Some(158));
    let rest = item.complete.as_ref().unwrap().rest.as_ref().unwrap();
    assert_eq!(rest.armor_class, Some(15));
    assert_eq!(rest.durability, Some(item_layout::Durability { max: 12, current: None }));
    assert_eq!(rest.stats, None);

    // A compact gold pile ends at bit 105; the seven bits after it fill its last byte.
    let mut w = Writer::default();
    w.bits(0x0020_0000, 32);
    w.bits(101, 10);
    w.bits(0, 3);
    w.bits(0, 15);
    w.bits(u64::from(u32::from_le_bytes(*b"gld ")), 32);
    w.bits(0, 1);
    w.bits(4000, 12);
    w.bits(0x55, 7);
    let bytes = w.finish();
    let mut r = Reader::new(&bytes);
    let (item, stop) = Item::read_partial(&mut r, &p, &t);
    assert_eq!(stop, None);
    assert_eq!(item.pad_bits, 0);
    assert_eq!(r.bit_pos(), 105);
    assert_eq!(Item::read(&mut Reader::new(&bytes), &p, &t).unwrap().pad_bits, 0x55);
}

/// A table without the base row or stat is an error of kind `Table`; a value too wide for its field is refused.
#[test]
fn missing_rows_and_wide_values_are_errors() {
    let t = columns();
    let mut w = Writer::default();
    w.bits(0x0020_0000, 32);
    w.bits(101, 10);
    w.bits(0, 3);
    w.bits(0, 15);
    w.bits(u64::from(u32::from_le_bytes(*b"xyz ")), 32);
    let bytes = w.finish();
    assert_eq!(decode_item(&bytes, ItemForm::Client, &t).unwrap_err().kind, ErrorKind::Table);

    let mut w = Writer::default();
    w.bits(0x0020_0000, 32);
    w.bits(101, 10);
    w.bits(0, 3);
    w.bits(0, 15);
    w.bits(u64::from(u32::from_le_bytes(*b"gld ")), 32);
    w.bits(0, 1);
    w.bits(4000, 12);
    let bytes = w.finish();
    let mut item = decode_item(&bytes, ItemForm::Client, &t).unwrap();
    item.compact.as_mut().unwrap().coded.as_mut().unwrap().gold.as_mut().unwrap().amount = 5000;
    assert_eq!(encode_item(&item, &t).unwrap_err().kind, ErrorKind::Invalid);
}

#[test]
fn stored_and_internal_values() {
    let c = StatColumns { save_bits: 9, save_add: 100, val_shift: 8, ..StatColumns::default() };
    assert_eq!(internal_value(150, c), 50 << 8);
    assert_eq!(stored_value(50 << 8, c), Some(150));
    assert_eq!(stored_value(-101 << 8, c), None);
    assert_eq!(stored_value(500 << 8, c), None);
    assert_eq!(record_ids(54), &[54, 55, 56]);
}
