//! The Diablo II character save (.d2s): the classic 1.14d format (version 96) and the D2R format (versions 97 to
//! 105), as separate layouts. [`SaveFormat::detect`] tells them apart by the version; a writer picks the format.
//!
//! Classic (version 96):
//!
//! - [`save_header`]: the fixed header and its checksum ([`layout::head`]).
//! - [`save_sections`]: quests, waypoints, NPC introductions ([`layout::head`]), character stats and
//!   skills ([`layout::skills`]).
//! - [`char_stats`]: the "gf" character stats through the generated layout ([`layout::char_stats`]).
//! - [`item_save`]: the item lists ("JM", corpses, "jf" mercenary, "kf" golem) through
//!   [`layout::item_lists`] and the item codec of [`d2_items`].
//!
//! D2R (versions 97 to 105):
//!
//! - [`d2r`]: the whole save ([`d2r::D2rSave`]) through [`layout::d2r_head`], [`layout::char_stats`],
//!   [`layout::skills`] and [`layout::d2r_item_lists`] (items: `d2_items::layout::d2r_item`).
//!
//! Both formats:
//!
//! - [`character`]: one character model ([`character::Character`]) that both formats read into
//!   ([`character::read`] detects the format) and write from ([`character::write`] takes the format).
//! - [`convert`]: a D2R character as a classic character, with a report of what has no classic place.

pub mod char_stats;
pub mod character;
pub mod convert;
pub mod d2r;
pub mod item_save;
pub mod layout;
pub mod save_header;
pub mod save_sections;
pub mod stash;

pub use d2r::{FormatError, SaveFormat};
