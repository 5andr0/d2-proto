//! The classic 1.14d game server protocol (D2GS): client-to-server and server-to-client messages, framing and
//! compression, and the typed readers and writers of the game.
//!
//! - [`d2gs_messages`]: every 1.14d D2GS message in both directions (`c2s`, `s2c`), generated from
//!   `spec/d2gs/catalogue.toml`.
//! - [`d2gs`]: framing, the world decoder and the client session.
//! - [`d2gs_compression`]: server-to-client compression (0xAF, Huffman frames).
//! - [`d2gs_send`]: the server's message writers on the catalogue encoders.
//! - [`open_game`]: the open (TCP/IP) game session: join constants and the character save transfer
//!   (0x6C upload, 0xB3 return).
//! - [`system_error`]: the 0xB4 refusal codes and the text the client shows for them.
//! - [`layout`]: the generated layouts of `spec/d2gs`.
//! - The other modules: typed messages of one game feature each.
//!
//! Features (both on by default):
//!
//! - `client`: client-to-server encoders, server-to-client decoders, and the client side
//!   (`d2gs::Session`, `d2gs::decode_world`, inflation, the state trackers and guards).
//! - `server`: server-to-client encoders, `d2gs_send`, deflation and client-to-server decoders.
//! - `fixtures`: the recorded frame fixtures, with either direction.
//!
//! Message types, opcodes and sizers build without either feature. Every decoder re-encodes its frame, so
//! the writers of both directions are built whenever one feature is on.

#[cfg(feature = "client")]
pub mod area_state;
pub mod belt_commands;
#[cfg(feature = "client")]
pub mod combat_results;
pub mod cube_commands;
pub mod d2gs;
pub mod d2r;
pub mod stash;
mod d2r_events;
pub mod d2r_mods;
pub mod d2r_proof;
#[cfg(feature = "client")]
pub mod d2gs_capture;
pub mod d2gs_compression;
pub mod d2gs_events;
pub mod d2gs_messages;
#[cfg(feature = "server")]
pub mod d2gs_send;
#[cfg(feature = "fixtures")]
pub mod fixtures;
pub mod hirelings;
pub mod item_commands;
pub mod layout;
pub mod merchant;
pub mod merchant_trade;
#[cfg(feature = "serde")]
pub mod mod_packets;
pub mod monsters;
pub mod movement;
pub mod npc_menu;
pub mod open_game;
pub mod party_roster;
pub mod quest_record;
pub mod quest_status;
pub mod skill_casts;
pub mod skill_hotkeys;
pub mod skill_packets;
pub mod stash_commands;
pub mod system_error;
pub mod ui_commands;
pub mod unit_states;
pub mod waypoints;
pub mod world_objects;
