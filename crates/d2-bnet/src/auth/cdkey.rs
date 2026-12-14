//! CD-key decoding and the key hash of SID_AUTH_CHECK.
//!
//! A key is accepted with dashes and spaces between its characters and in either case. After
//! those separators are removed, its length picks the decoder:
//! - 13 digits: the StarCraft-style numeric key, decoded by `cdkey_starcraft` (its own sources);
//! - 16 characters from a 24-letter alphabet: the boxed Diablo II and Lord of Destruction key;
//! - 26 characters from a 25-letter alphabet: the digital-download key.
//!
//! Any other length, and any character outside the alphabet of the key's length, is refused.
//!
//! **16 characters.** Each pair of characters is a base-24 number below 576. Values from 256
//! up lose 256 and leave a flag bit per pair; the eight remaining bytes, written as sixteen
//! hexadecimal digits, must reproduce the flag byte under a running sum (start 3, add
//! twice-the-sum XOR digit, keep the low byte), otherwise the key is invalid. The digits are
//! then rotated in place by swapping each position with the one seven places further on
//! (walking from the end), and every digit 0 to 7 is XORed with the next three bits of a fixed
//! mask while the digits 8 and 9 swap at odd positions. The result reads as 2 hexadecimal
//! digits of product, 6 of public value and 8 of private value.
//!
//! **26 characters.** Each character gives two base-5 digits that land in a 52-digit number at
//! positions stepping by 49 (mod 52). The number, below 2^122, then goes through a nibble
//! substitution over its 30 low nibbles, one row of the table `T` per nibble, from the top
//! nibble down, each folding in every other nibble; afterwards bit `d` of the low 120 bits is
//! taken from bit `11 d mod 120`. The top 22 bits are the product, the next 26 the public
//! value, and the low 80 bits the private value, kept as 10 bytes in the order they are hashed.
//! There is no checksum: every 26-character string of the alphabet decodes.
//!
//! **Key hash.** The client token, the server token, the product and the public value as
//! little-endian dwords are followed, for 13- and 16-character keys, by a zero dword and the
//! private dword and hashed with the broken SHA-1 (`hash::xsha1`, 24 bytes); for 26-character
//! keys, by the 10 private bytes and hashed with standard SHA-1 (26 bytes).
//!
//! Protocol documentation: BNETDocs "Product Keys and Hashing" and "SID_AUTH_CHECK".

use crate::hash::{sha1, xsha1};

/// The private value of a decoded key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Private {
    /// 13- and 16-character keys.
    Short(u32),
    /// 26-character keys: the 10 bytes in the order the key hash takes them.
    Long([u8; 10]),
}

/// A decoded CD key: what SID_AUTH_CHECK sends in the clear (length, product, public value)
/// and the private value that only enters the hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedKey {
    pub length: u32,
    pub product: u32,
    pub public: u32,
    pub private: Private,
}

impl DecodedKey {
    /// The 20-byte key hash of SID_AUTH_CHECK, in wire order.
    pub fn hash(&self, client_token: u32, server_token: u32) -> [u8; 20] {
        let mut data = Vec::with_capacity(26);
        for word in [client_token, server_token, self.product, self.public] {
            data.extend_from_slice(&word.to_le_bytes());
        }
        match self.private {
            Private::Short(private) => {
                data.extend_from_slice(&0u32.to_le_bytes());
                data.extend_from_slice(&private.to_le_bytes());
                xsha1(&data)
            }
            Private::Long(private) => {
                data.extend_from_slice(&private);
                sha1(&data)
            }
        }
    }
}

/// Decodes a 13-, 16- or 26-character key; `None` for any other length, a character outside
/// the key's alphabet or a 16-character key whose checksum fails. Dashes and spaces are
/// ignored and letters may be lower case.
pub fn decode(key: &str) -> Option<DecodedKey> {
    let clean: Vec<u8> = key.bytes().filter(|&b| b != b'-' && b != b' ').collect();
    match clean.len() {
        13 if clean.iter().all(u8::is_ascii_digit) => {
            let (product, public, private) = super::cdkey_starcraft::decode13(&clean)?;
            Some(DecodedKey { length: 13, product, public, private: Private::Short(private) })
        }
        16 => decode16(&clean),
        26 => decode26(&clean),
        _ => None,
    }
}

const ALPHABET_16: &[u8; 24] = b"246789BCDEFGHJKMNPRTVWXZ";
const ALPHABET_26: &[u8; 25] = b"246789BCDEFGHJKMNPRTVWXYZ";

fn value(alphabet: &[u8], c: u8) -> Option<u32> {
    let c = c.to_ascii_uppercase();
    alphabet.iter().position(|&a| a == c).map(|i| i as u32)
}

fn decode16(key: &[u8]) -> Option<DecodedKey> {
    // The hexadecimal digits as values 0..=15.
    let mut digits = [0u8; 16];
    let mut flags = 0u32;
    for pair in 0..8 {
        let mut v = 24 * value(ALPHABET_16, key[2 * pair])? + value(ALPHABET_16, key[2 * pair + 1])?;
        if v >= 256 {
            v -= 256;
            flags |= 1 << pair;
        }
        // Unresolved: a pair of 512 or more does not fit two hexadecimal digits even after the
        // subtraction, and no genuine key has one.
        if v >= 256 {
            return None;
        }
        digits[2 * pair] = (v >> 4) as u8;
        digits[2 * pair + 1] = (v & 0xF) as u8;
    }
    let mut sum = 3u32;
    for &d in &digits {
        sum = sum.wrapping_add(sum.wrapping_mul(2) ^ u32::from(d));
    }
    if sum & 0xFF != flags {
        return None;
    }
    for i in (0..16).rev() {
        digits.swap(i, (i + 7) & 15);
    }
    let mut mask = 0x13AC_9741u32;
    for (i, d) in digits.iter_mut().enumerate().rev() {
        match *d {
            0..=7 => {
                *d ^= (mask & 7) as u8;
                mask >>= 3;
            }
            8 | 9 => *d ^= (i & 1) as u8,
            _ => {}
        }
    }
    let read = |range: std::ops::Range<usize>| digits[range].iter().fold(0u32, |acc, &d| (acc << 4) | u32::from(d));
    Some(DecodedKey { length: 16, product: read(0..2), public: read(2..8), private: Private::Short(read(8..16)) })
}

fn decode26(key: &[u8]) -> Option<DecodedKey> {
    let mut base5 = [0u8; 52];
    let mut pos = 33usize;
    for &c in key {
        let v = value(ALPHABET_26, c)? as u8;
        let high = (pos + 1973) % 52;
        let low = (high + 1973) % 52;
        pos = low;
        base5[high] = v / 5;
        base5[low] = v % 5;
    }
    let mut n = base5.iter().rev().fold(0u128, |acc, &d| acc * 5 + u128::from(d));

    let nibble = |n: u128, k: usize| ((n >> (4 * k)) & 0xF) as usize;
    let table = t_table();
    for row in (0..30).rev() {
        let t = &table[row];
        let mut x = nibble(n, row);
        for other in (row + 1..30).rev().chain((0..row).rev()) {
            x = usize::from(t[nibble(n, other) ^ usize::from(t[x])]);
        }
        n = (n & !(0xF << (4 * row))) | (u128::from(t[x]) << (4 * row));
    }

    let source = n;
    let mut n = source & (0xFF << 120);
    for bit in 0..120 {
        n |= ((source >> ((11 * bit) % 120)) & 1) << bit;
    }

    let mut private = [0u8; 10];
    private[..2].copy_from_slice(&((n >> 64) as u16).to_le_bytes());
    private[2..6].copy_from_slice(&((n >> 32) as u32).to_le_bytes());
    private[6..].copy_from_slice(&(n as u32).to_le_bytes());
    Some(DecodedKey {
        length: 26,
        product: (n >> 106) as u32,
        public: ((n >> 80) & 0x3FF_FFFF) as u32,
        private: Private::Long(private),
    })
}

/// The nibble substitution table of 26-character keys, one row per nibble position.
fn t_table() -> &'static [[u8; 16]; 30] {
    &T
}

#[rustfmt::skip]
const T: [[u8; 16]; 30] = [
    [0x9, 0x4, 0x7, 0xF, 0xD, 0xA, 0x3, 0xB, 0x1, 0x2, 0xC, 0x8, 0x6, 0xE, 0x5, 0x0],
    [0x9, 0xB, 0x5, 0x4, 0x8, 0xF, 0x1, 0xE, 0x7, 0x0, 0x3, 0x2, 0xA, 0x6, 0xD, 0xC],
    [0xC, 0xE, 0x1, 0x4, 0x9, 0xF, 0xA, 0xB, 0xD, 0x6, 0x0, 0x8, 0x7, 0x2, 0x5, 0x3],
    [0xB, 0x2, 0x5, 0xE, 0xD, 0x3, 0x9, 0x0, 0x1, 0xF, 0x7, 0xC, 0xA, 0x6, 0x4, 0x8],
    [0x6, 0x2, 0x4, 0x5, 0xB, 0x8, 0xC, 0xE, 0xD, 0xF, 0x7, 0x1, 0xA, 0x0, 0x3, 0x9],
    [0x5, 0x4, 0xE, 0xC, 0x7, 0x6, 0xD, 0xA, 0xF, 0x2, 0x9, 0x1, 0x0, 0xB, 0x8, 0x3],
    [0xC, 0x7, 0x8, 0xF, 0xB, 0x0, 0x5, 0x9, 0xD, 0xA, 0x6, 0xE, 0x2, 0x4, 0x3, 0x1],
    [0x3, 0xA, 0xE, 0x8, 0x1, 0xB, 0x5, 0x4, 0x2, 0xF, 0xD, 0xC, 0x6, 0x7, 0x9, 0x0],
    [0xC, 0xD, 0x1, 0xF, 0x8, 0xE, 0x5, 0xB, 0x3, 0xA, 0x9, 0x0, 0x7, 0x2, 0x4, 0x6],
    [0xD, 0xA, 0x7, 0xE, 0x1, 0x6, 0xB, 0x8, 0xF, 0xC, 0x5, 0x2, 0x3, 0x0, 0x4, 0x9],
    [0x3, 0xE, 0x7, 0x5, 0xB, 0xF, 0x8, 0xC, 0x1, 0xA, 0x4, 0xD, 0x0, 0x6, 0x9, 0x2],
    [0xB, 0x6, 0x9, 0x4, 0x1, 0x8, 0xA, 0xD, 0x7, 0xE, 0x0, 0xC, 0xF, 0x2, 0x3, 0x5],
    [0xC, 0x7, 0x8, 0xD, 0x3, 0xB, 0x0, 0xE, 0x6, 0xF, 0x9, 0x4, 0xA, 0x1, 0x5, 0x2],
    [0xC, 0x6, 0xD, 0x9, 0xB, 0x0, 0x1, 0x2, 0xF, 0x7, 0x3, 0x4, 0xA, 0xE, 0x8, 0x5],
    [0x3, 0x6, 0x1, 0x5, 0xB, 0xC, 0x8, 0x0, 0xF, 0xE, 0x9, 0x4, 0x7, 0xA, 0xD, 0x2],
    [0xA, 0x7, 0xB, 0xF, 0x2, 0x8, 0x0, 0xD, 0xE, 0xC, 0x1, 0x6, 0x9, 0x3, 0x5, 0x4],
    [0xA, 0xB, 0xD, 0x4, 0x3, 0x8, 0x5, 0x9, 0x1, 0x0, 0xF, 0xC, 0x7, 0xE, 0x2, 0x6],
    [0xB, 0x4, 0xD, 0xF, 0x1, 0x6, 0x3, 0xE, 0x7, 0xA, 0xC, 0x8, 0x9, 0x2, 0x5, 0x0],
    [0x9, 0x6, 0x7, 0x0, 0x1, 0xA, 0xD, 0x2, 0x3, 0xE, 0xF, 0xC, 0x5, 0xB, 0x4, 0x8],
    [0xD, 0xE, 0x5, 0x6, 0x1, 0x9, 0x8, 0xC, 0x2, 0xF, 0x3, 0x7, 0xB, 0x4, 0x0, 0xA],
    [0x9, 0xF, 0x4, 0x0, 0x1, 0x6, 0xA, 0xE, 0x2, 0x3, 0x7, 0xD, 0x5, 0xB, 0x8, 0xC],
    [0x3, 0xE, 0x1, 0xA, 0x2, 0xC, 0x8, 0x4, 0xB, 0x7, 0xD, 0x0, 0xF, 0x6, 0x9, 0x5],
    [0x7, 0x2, 0xC, 0x6, 0xA, 0x8, 0xB, 0x0, 0xF, 0x4, 0x3, 0xE, 0x9, 0x1, 0xD, 0x5],
    [0xC, 0x4, 0x5, 0x9, 0xA, 0x2, 0x8, 0xD, 0x3, 0xF, 0x1, 0xE, 0x6, 0x7, 0xB, 0x0],
    [0xA, 0x8, 0xE, 0xD, 0x9, 0xF, 0x3, 0x0, 0x4, 0x6, 0x1, 0xC, 0x7, 0xB, 0x2, 0x5],
    [0x3, 0xC, 0x4, 0xA, 0x2, 0xF, 0xD, 0xE, 0x7, 0x0, 0x5, 0x8, 0x1, 0x6, 0xB, 0x9],
    [0xA, 0xC, 0x1, 0x0, 0x9, 0xE, 0xD, 0xB, 0x3, 0x7, 0xF, 0x8, 0x5, 0x2, 0x4, 0x6],
    [0xE, 0xA, 0x1, 0x8, 0x7, 0x6, 0x5, 0xC, 0x2, 0xF, 0x0, 0xD, 0x3, 0xB, 0x4, 0x9],
    [0x3, 0x8, 0xE, 0x0, 0x7, 0x9, 0xF, 0xC, 0x1, 0x6, 0xD, 0x2, 0x5, 0xA, 0xB, 0x4],
    [0x3, 0xA, 0xC, 0x4, 0xD, 0xB, 0x9, 0xE, 0xF, 0x6, 0x1, 0x7, 0x2, 0x0, 0x5, 0x8],
];
