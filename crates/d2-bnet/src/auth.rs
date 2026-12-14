//! The classic Battle.net logon checks a realm can demand beyond the local realmd:
//! - `revision`: the A/B/C version check (`IX86ver#.mpq`, `ver-IX86-#.mpq`) and the exe
//!   information string;
//! - `lockdown`: the lockdown version check (`lockdown-IX86-##.mpq`);
//! - `cdkey`: CD-key decoding and the SID_AUTH_CHECK key hash;
//! - `nls`: the NLS/SRP account logon (SID_AUTH_ACCOUNTCREATE, ACCOUNTLOGON, LOGONPROOF).
//!
//! Each submodule names its sources.

mod bignum;
pub mod cdkey;
mod cdkey_starcraft;
pub mod lockdown;
pub mod nls;
pub mod revision;

/// 32 bytes from the operating system's random source where std exposes one (the hasher
/// keys of `RandomState`), mixed with the clock. Good enough for disposable test logons;
/// not a cryptographic generator.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut out = [0u8; N];
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_usize(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
        let v = h.finish().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    out
}
