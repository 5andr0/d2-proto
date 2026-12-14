//! A read-only reader of the MoPaQ archives of the classic game (public MPQ format documentation) and the PKWARE
//! Data Compression Library "explode" it needs. No game data is embedded: the caller opens installed archives.

pub mod explode;
mod mpq;

pub use mpq::*;
