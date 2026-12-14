//! Items through the generated conditional layout (`spec/items/item.toml`) and the installed tables
//! ([`SaveTables`]).
//!
//! The layout keeps raw field values: an item stat, armor class or durability is the stored value (the internal
//! value shifted right by `ValShift`, plus `Save Add`); [`stored_value`] and [`internal_value`] convert. A value
//! re-encodes to the same bits (the last byte's unread bits are kept in `pad_bits`).
//!
//! This crate embeds no game data: a loader (d2hero's table reader, the client's catalogue) implements
//! [`SaveTables`] from the installed itemstatcost.txt, itemtypes.txt, weapons.txt, armor.txt and misc.txt.

pub use crate::layout::item::{self as item_layout, Item};
pub use d2_bits::{Error, ErrorKind, Reader, Writer};
pub use d2_tables::{BaseColumns, SaveTables, StatColumns};

/// The writer form of an item bitstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ItemForm {
    /// The save form (.d2s): seed, realm data, quality ids and stat lists always.
    Save,
    /// The client form of the D2GS item packets 0x9C / 0x9D.
    Client,
}

impl ItemForm {
    fn params(self) -> item_layout::Params {
        item_layout::Params { server: self == ItemForm::Save }
    }
}

/// Reads one item (without its socketed children, which follow as their own items) and the unread bits of its
/// last byte.
pub fn read_item(r: &mut Reader, form: ItemForm, t: &impl SaveTables) -> Result<Item, Error> {
    Item::read(r, &form.params(), t)
}

/// Writes one item; the inverse of [`read_item`].
pub fn write_item(w: &mut Writer, item: &Item, t: &impl SaveTables) -> Result<(), Error> {
    item.write(w, t)
}

/// Decodes one item from the start of `data`; the bytes after it go to `trailing`.
pub fn decode_item(data: &[u8], form: ItemForm, t: &impl SaveTables) -> Result<Item, Error> {
    Item::decode(data, &form.params(), t)
}

/// The bytes of one item (the inverse of [`decode_item`]).
pub fn encode_item(item: &Item, t: &impl SaveTables) -> Result<Vec<u8>, Error> {
    item.encode(t)
}

/// The internal value of a stored item stat: `(stored - Save Add) << ValShift`.
pub fn internal_value(stored: u64, c: StatColumns) -> i64 {
    (stored as i64 - c.save_add) << c.val_shift
}

/// The stored bits of an internal item stat value: `(value >> ValShift) + Save Add`, or `None` when it does not
/// fit `Save Bits`.
pub fn stored_value(internal: i64, c: StatColumns) -> Option<u64> {
    let v = (internal >> c.val_shift).checked_add(c.save_add)?;
    let v = u64::try_from(v).ok()?;
    (c.save_bits >= 64 || v >> c.save_bits == 0).then_some(v)
}

/// The stat ids an item stat record carries: its own and, for the damage leads, the one or two ids whose values
/// follow without ids.
pub fn record_ids(id: u16) -> &'static [u16] {
    match id {
        17 => &[17, 18],
        48 => &[48, 49],
        50 => &[50, 51],
        52 => &[52, 53],
        54 => &[54, 55, 56],
        57 => &[57, 58, 59],
        _ => &[],
    }
}

#[cfg(test)]
mod tests;
