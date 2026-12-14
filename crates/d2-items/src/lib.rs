//! The item bitstream, shared by the D2GS item packets (0x9C / 0x9D) and the .d2s save.
//!
//! - [`stream`]: one item through the generated conditional layout ([`layout::item`], `spec/items/item.toml`) in
//!   either writer form, with the installed tables ([`d2_tables::SaveTables`]).
//! - [`items`] and [`item_stats`]: the typed progressive decoder of the client-form item packets and their stat
//!   lists, reading [`layout::item`] with the table facts the caller has.
//! - [`conformance`]: the typed decoder and a whole-item layout decode on one packet, field by field.
//! - [`item_codec`]: item records as the save tools use them (`d2hero`, the server).
//! - [`d2r_item_codec`]: D2R save item records (`layout::d2r_item`) as the same item model, with their D2R-only
//!   fields apart.

pub mod conformance;
pub mod d2r_item_codec;
pub mod item_codec;
pub mod item_stats;
pub mod items;
pub mod layout;
pub mod stream;
