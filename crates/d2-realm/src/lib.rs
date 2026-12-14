//! The realm control links of a classic 1.14d realm: D2CS/D2GS, D2GS/D2DBS and D2CS/bnetd packets and the realm
//! daemon records, decode only. Every message has a layout spec (`spec/realm_control`) and a generated reader
//! ([`layout`]).

pub mod control;
pub mod layout;

pub use control::*;
