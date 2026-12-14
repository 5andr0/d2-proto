//! A small unsigned big integer for the NLS/SRP logon: little-endian 32-bit limbs, the
//! handful of operations SRP and the server signature check need. Not constant time.

use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Big(Vec<u32>);

impl Big {
    pub fn from_u32(v: u32) -> Self {
        Self(vec![v]).trim()
    }

    /// From little-endian bytes (least significant byte first).
    pub fn from_le(bytes: &[u8]) -> Self {
        let limbs = bytes
            .chunks(4)
            .map(|c| {
                let mut w = [0u8; 4];
                w[..c.len()].copy_from_slice(c);
                u32::from_le_bytes(w)
            })
            .collect();
        Self(limbs).trim()
    }

    pub fn from_hex(text: &str) -> Self {
        let digits: Vec<u8> = text.bytes().rev().map(|c| (c as char).to_digit(16).unwrap_or(0) as u8).collect();
        let bytes: Vec<u8> = digits.chunks(2).map(|p| p[0] | p.get(1).copied().unwrap_or(0) << 4).collect();
        Self::from_le(&bytes)
    }

    /// Little-endian bytes, zero padded (or cut) to `len`.
    pub fn to_le(&self, len: usize) -> Vec<u8> {
        let mut out: Vec<u8> = self.0.iter().flat_map(|w| w.to_le_bytes()).collect();
        out.resize(len, 0);
        out
    }

    fn trim(mut self) -> Self {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
        self
    }

    fn bits(&self) -> usize {
        self.0.last().map_or(0, |top| self.0.len() * 32 - top.leading_zeros() as usize)
    }

    fn bit(&self, i: usize) -> bool {
        self.0.get(i / 32).is_some_and(|w| w >> (i % 32) & 1 == 1)
    }

    pub fn add(&self, other: &Self) -> Self {
        let n = self.0.len().max(other.0.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        for i in 0..n {
            let s = u64::from(*self.0.get(i).unwrap_or(&0)) + u64::from(*other.0.get(i).unwrap_or(&0)) + carry;
            out.push(s as u32);
            carry = s >> 32;
        }
        out.push(carry as u32);
        Self(out).trim()
    }

    /// `self - other`; requires `self >= other`.
    pub fn sub(&self, other: &Self) -> Self {
        let mut out = Vec::with_capacity(self.0.len());
        let mut borrow = 0i64;
        for i in 0..self.0.len() {
            let mut d = i64::from(self.0[i]) - i64::from(*other.0.get(i).unwrap_or(&0)) - borrow;
            borrow = i64::from(d < 0);
            if d < 0 {
                d += 1 << 32;
            }
            out.push(d as u32);
        }
        debug_assert_eq!(borrow, 0, "Big::sub underflow");
        Self(out).trim()
    }

    pub fn mul(&self, other: &Self) -> Self {
        let mut out = vec![0u32; self.0.len() + other.0.len() + 1];
        for (i, &a) in self.0.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in other.0.iter().enumerate() {
                let t = u64::from(a) * u64::from(b) + u64::from(out[i + j]) + carry;
                out[i + j] = t as u32;
                carry = t >> 32;
            }
            let mut k = i + other.0.len();
            while carry != 0 {
                let t = u64::from(out[k]) + carry;
                out[k] = t as u32;
                carry = t >> 32;
                k += 1;
            }
        }
        Self(out).trim()
    }

    fn shl1(&mut self, bit: bool) {
        let mut carry = u32::from(bit);
        for w in &mut self.0 {
            let next = *w >> 31;
            *w = *w << 1 | carry;
            carry = next;
        }
        if carry != 0 {
            self.0.push(carry);
        }
    }

    /// `self mod m` by binary long division.
    pub fn rem(&self, m: &Self) -> Self {
        assert!(!m.0.is_empty(), "Big::rem by zero");
        if self.cmp(m) == Ordering::Less {
            return self.clone();
        }
        let mut r = Self::default();
        for i in (0..self.bits()).rev() {
            r.shl1(self.bit(i));
            if r.cmp(m) != Ordering::Less {
                r = r.sub(m);
            }
        }
        r.trim()
    }

    pub fn modpow(&self, exp: &Self, m: &Self) -> Self {
        let base = self.rem(m);
        let mut acc = Self::from_u32(1).rem(m);
        for i in (0..exp.bits()).rev() {
            acc = acc.mul(&acc).rem(m);
            if exp.bit(i) {
                acc = acc.mul(&base).rem(m);
            }
        }
        acc
    }
}

impl PartialOrd for Big {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Big {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b) = (self.clone().trim(), other.clone().trim());
        a.0.len().cmp(&b.0.len()).then_with(|| a.0.iter().rev().cmp(b.0.iter().rev()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic() {
        let a = Big::from_hex("F8FF1A8B619918032186B68CA092B5557E976C78C73212D91216F6658523C787");
        assert_eq!(Big::from_le(&a.to_le(32)), a);
        assert_eq!(a.mul(&a).rem(&a), Big::default());
        assert_eq!(a.add(&Big::from_u32(5)).rem(&a), Big::from_u32(5));
        let b = Big::from_hex("123456789ABCDEF0123456789");
        let cube = b.mul(&b).mul(&b).rem(&a);
        assert_eq!(b.modpow(&Big::from_u32(3), &a), cube);
        assert_eq!(Big::from_u32(3).modpow(&Big::from_u32(200), &Big::from_u32(1_000_000_007)), Big::from_u32(136_318_165));
        assert_eq!(Big::from_u32(7).mul(&Big::from_u32(6)).rem(&Big::from_u32(10)), Big::from_u32(2));
        assert_eq!(Big::from_hex("100000000").sub(&Big::from_u32(1)), Big::from_u32(0xFFFF_FFFF));
    }
}
