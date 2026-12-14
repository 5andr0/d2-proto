//! The 13-digit (StarCraft) CD-key decoder.

/// `key` is 13 ASCII digits. Returns (product, public, private), or `None` when the length, a
/// digit or the checksum is wrong.
pub(crate) fn decode13(key: &[u8]) -> Option<(u32, u32, u32)> {
    const PERM: [usize; 12] = [6, 0, 2, 9, 3, 11, 1, 7, 5, 4, 10, 8];

    let key: &[u8; 13] = key.try_into().ok()?;

    // Verify checksum and ASCII digits.
    let mut accum = 3u32;
    for &byte in &key[..12] {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        accum += u32::from(digit) ^ (accum << 1);
    }
    if key[12] != b'0' + (accum % 10) as u8 {
        return None;
    }

    // Decode the 12 digits from the permuted positions, last digit first because the hash is
    // stateful, into one 12-digit number.
    let mut hash = 0x13AC9741u32;
    let mut number = 0u64;
    let mut place = 1u64;
    for pos in (0..12).rev() {
        let mut digit = u32::from(key[PERM[pos]] - b'0');
        if digit < 8 {
            digit ^= hash & 7;
            hash >>= 3;
        } else {
            digit ^= pos as u32 & 1;
        }
        number += u64::from(digit) * place;
        place *= 10;
    }

    // Split into product (2 digits), value1 (7) and value2 (3).
    let product = (number / 10_000_000_000) as u32;
    let value1 = (number / 1_000 % 10_000_000) as u32;
    let value2 = (number % 1_000) as u32;
    Some((product, value1, value2))
}
