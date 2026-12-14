//! Bit and byte streams of the classic Diablo II protocols and files.
//!
//! - The reader and writer of the generated layout modules ([`Reader`], [`Writer`], [`Error`]), at the crate root.
//! - [`bits`]: the least-significant-bit-first reader and writer of the .d2s save sections.
//! - [`fog`]: a capacity-bounded bit buffer writer.

pub mod bits;
pub mod fog;
mod runtime;

pub use runtime::*;
