//! The hashes and the version check of the Battle.net logon.
//!
//! - `sha1`: standard SHA-1 (FIPS 180-4).
//! - `xsha1`: Battle.net's "broken SHA-1" (X-SHA-1), the old logon system's password hash. Each
//!   64-byte block is zero padded, there is no length padding, the message words are read
//!   little-endian, the expanded words are `1 << (x & 31)` instead of a rotate and the five state
//!   words are emitted little-endian. Our own code. Sources (all MIT): libd2 `packages/bnet/src/xsha1.zig`
//!   (https://github.com/jaenster/libd2), bncs.py
//!   `bncs/hashing/bsha.py` (https://github.com/Davnit/bncs.py, branch `develop`) and the Hackage
//!   package `xsha1` (https://hackage.haskell.org/package/xsha1). Test vectors: `tests/bnet_auth.rs`.
//! - `modern_check_revision`: CheckRevision v3a, the version check Battle.net has sent classic Diablo II
//!   since 2019 and the local realmd sends (REALMD_MODERN_CHALLENGE). The challenge string is base64; its
//!   first four bytes are a salt and the answer is `base64(sha1(salt ":" version ":" 0x01))`, where
//!   the final 0x01 is the "signature OK" flag and `version` the dotted file version. Sources (MIT):
//!   realmd `apps/realmd/bncs.zig` (https://github.com/jaenster/d2-dedicated-server) and libd2
//!   `packages/bnet/src/checkrev.zig`; BNETDocs "CheckRevision" (https://bnetdocs.org/document/47,
//!   public protocol documentation) gives the same formula.
//!   The classic checks (A/B/C formula, lockdown), CD keys and NLS are in `auth`.

pub(crate) const H0: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
const K: [u32; 4] = [0x5a82_7999, 0x6ed9_eba1, 0x8f1b_bcdc, 0xca62_c1d6];

pub(crate) fn rounds(state: &mut [u32; 5], w: &[u32; 80]) {
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, word) in w.iter().enumerate() {
        let f = match i / 20 {
            0 => (b & c) | (!b & d),
            2 => (b & c) | (b & d) | (c & d),
            _ => b ^ c ^ d,
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(K[i / 20])
            .wrapping_add(*word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

/// Standard SHA-1.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    let mut state = H0;
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        rounds(&mut state, &w);
    }
    let mut out = [0; 20];
    for (chunk, word) in out.chunks_exact_mut(4).zip(state) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Battle.net's broken SHA-1. Input up to 64 bytes is one zero-padded block (every input the
/// logon hashes); longer input is hashed block by block, each zero padded.
pub fn xsha1(data: &[u8]) -> [u8; 20] {
    let mut state = H0;
    let blocks = data.len().div_ceil(64).max(1);
    for index in 0..blocks {
        let mut block = [0u8; 64];
        let part = &data[(index * 64).min(data.len())..((index + 1) * 64).min(data.len())];
        block[..part.len()].copy_from_slice(part);
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = 1u32 << ((w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]) & 31);
        }
        rounds(&mut state, &w);
    }
    let mut out = [0; 20];
    for (chunk, word) in out.chunks_exact_mut(4).zip(state) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// The account password hash that SID_CREATEACCOUNT2 and SID_CHANGEPASSWORD carry: xsha1 of the
/// lowercase password (Blizzard clients lowercase it; BNETDocs SID_CHANGEPASSWORD).
pub fn password_hash(password: &str) -> [u8; 20] {
    xsha1(password.to_lowercase().as_bytes())
}

/// The double hash proving a password: xsha1(client token, server token, hash).
pub fn password_proof(client_token: u32, server_token: u32, hash: &[u8; 20]) -> [u8; 20] {
    let mut data = Vec::with_capacity(28);
    data.extend_from_slice(&client_token.to_le_bytes());
    data.extend_from_slice(&server_token.to_le_bytes());
    data.extend_from_slice(hash);
    xsha1(&data)
}

/// The realm password proof the classic client sends in SID_LOGONREALMEX: the password proof
/// of the fixed realm password "password" (BNETDocs SID_LOGONREALMEX; realmd does not check it).
pub fn realm_password_proof(client_token: u32, server_token: u32) -> [u8; 20] {
    password_proof(client_token, server_token, &xsha1(b"password"))
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]);
            } else {
                out.push(b'=');
            }
        }
    }
    out
}

/// Standard base64; padding is optional, anything outside the alphabet is an error.
pub fn base64_decode(text: &[u8]) -> Option<Vec<u8>> {
    let text = match text.iter().position(|&b| b == b'=') {
        Some(end) if text[end..].iter().all(|&b| b == b'=') && text[end..].len() <= 2 => &text[..end],
        Some(_) => return None,
        None => text,
    };
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut acc = 0u32;
    let mut bits = 0;
    for &b in text {
        let value = ALPHABET.iter().position(|&a| a == b)? as u32;
        acc = (acc << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// The exe version the local realm pins.
pub const CLASSIC_VERSION: &str = "1.14.3.71";

/// The answer to realmd's modern version challenge, or `None` when the challenge is not
/// base64 or holds fewer than four bytes.
pub fn modern_check_revision(challenge: &[u8], version: &str) -> Option<Vec<u8>> {
    let decoded = base64_decode(challenge)?;
    let salt = decoded.get(..4)?;
    let mut data = salt.to_vec();
    data.push(b':');
    data.extend_from_slice(version.as_bytes());
    data.extend_from_slice(b":\x01");
    Some(base64_encode(&sha1(&data)))
}
