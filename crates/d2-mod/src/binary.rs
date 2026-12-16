//! Canonical deterministic little-endian binary ABI (`MOD_BIN_ABI_VERSION = 1`) for Wasm and
//! native mod boundaries.
//!
//! Designed to be language-neutral so Rust, AssemblyScript, C, Zig, and Go Wasm guests can decode
//! and encode payloads with a ~50-line little-endian cursor and zero JSON overhead:
//!
//! - Primitives: `bool` (`u8` `0|1`), `u8`/`i8`, `u16`/`i16` LE, `u32`/`i32` LE, `u64`/`i64` LE,
//!   `f32`/`f64` LE.
//! - `Option<T>`: `[present: u8 (0|1)]` + (`T` if `1`).
//! - `String` / `Vec<u8>`: `[len: u16 LE]` + raw bytes.
//! - `Vec<T>`: `[count: u16 LE]` + `count` × `T`.
//! - `enum`: `[discriminant: u8]` + variant fields.
//!
//! ## `WorldUnitSnapshot` binary list (`query_monsters_and_corpses`)
//! Header: `[abi_ver: u8 = 1][count: u16 LE]` followed by `count` fixed 24-byte LE records:
//! - `0..4`:   `unit_id: u32 LE`
//! - `4..6`:   `class_id: u16 LE`
//! - `6..7`:   `rarity: u8`
//! - `7..8`:   `flags: u8` (bit 0 = `alive`, bit 1 = `is_corpse`, bit 2 = `airborne`)
//! - `8..12`:  `x: i32 LE`
//! - `12..16`: `y: i32 LE`
//! - `16..20`: `hp: i32 LE`
//! - `20..24`: `reserved: u32 LE` (`0`)

use crate::net::WorldUnitSnapshot;

/// Canonical binary ABI version written as byte 0 of every packet and world-snapshot envelope.
pub const MOD_BIN_ABI_VERSION: u8 = 1;

/// Fixed byte size of one binary [`WorldUnitSnapshot`] record.
pub const WORLD_UNIT_RECORD_LEN: usize = 24;

/// Flag bits packed into byte 7 of each [`WorldUnitSnapshot`] binary record.
pub const WORLD_UNIT_FLAG_ALIVE: u8 = 1 << 0;
pub const WORLD_UNIT_FLAG_CORPSE: u8 = 1 << 1;
pub const WORLD_UNIT_FLAG_AIRBORNE: u8 = 1 << 2;

/// Compact little-endian binary writer.
#[derive(Clone, Debug, Default)]
pub struct BinWriter {
    buf: Vec<u8>,
}

impl BinWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    #[inline]
    pub fn write_bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    #[inline]
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    #[inline]
    pub fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    #[inline]
    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    #[inline]
    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        let len = u16::try_from(bytes.len())
            .map_err(|_| format!("binary byte slice length {} exceeds u16::MAX", bytes.len()))?;
        self.write_u16(len);
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    pub fn write_str(&mut self, s: &str) -> Result<(), String> {
        self.write_bytes(s.as_bytes())
    }
}

/// Compact little-endian binary reader.
#[derive(Clone, Debug)]
pub struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn finish(&self) -> Result<(), String> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(format!(
                "unexpected {} trailing byte(s) in binary payload",
                self.data.len() - self.pos
            ))
        }
    }

    pub fn read_raw(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| "binary cursor overflow".to_owned())?;
        if end > self.data.len() {
            return Err(format!(
                "unexpected EOF reading {len} byte(s) at offset {} (len {})",
                self.pos,
                self.data.len()
            ));
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    pub fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_raw(1)?[0])
    }

    #[inline]
    pub fn read_i8(&mut self) -> Result<i8, String> {
        Ok(self.read_u8()? as i8)
    }

    #[inline]
    pub fn read_bool(&mut self) -> Result<bool, String> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("invalid binary bool byte {other} (expected 0 or 1)")),
        }
    }

    #[inline]
    pub fn read_u16(&mut self) -> Result<u16, String> {
        let b = self.read_raw(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub fn read_i16(&mut self) -> Result<i16, String> {
        let b = self.read_raw(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    #[inline]
    pub fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.read_raw(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_i32(&mut self) -> Result<i32, String> {
        let b = self.read_raw(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_u64(&mut self) -> Result<u64, String> {
        let b = self.read_raw(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    #[inline]
    pub fn read_i64(&mut self) -> Result<i64, String> {
        let b = self.read_raw(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    #[inline]
    pub fn read_f32(&mut self) -> Result<f32, String> {
        let b = self.read_raw(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    #[inline]
    pub fn read_f64(&mut self) -> Result<f64, String> {
        let b = self.read_raw(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_bytes(&mut self) -> Result<Vec<u8>, String> {
        let len = usize::from(self.read_u16()?);
        Ok(self.read_raw(len)?.to_vec())
    }

    pub fn read_str(&mut self) -> Result<String, String> {
        let bytes = self.read_bytes()?;
        String::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 string in binary payload: {e}"))
    }
}

/// Encodes a slice of [`WorldUnitSnapshot`] into the canonical compact binary layout:
/// `[abi_ver: u8 = 1][count: u16 LE]` + `count` × 24-byte LE records.
pub fn encode_world_units(units: &[WorldUnitSnapshot]) -> Result<Vec<u8>, String> {
    let count = u16::try_from(units.len())
        .map_err(|_| format!("world unit snapshot count {} exceeds u16::MAX", units.len()))?;
    let mut w = BinWriter::with_capacity(3 + units.len() * WORLD_UNIT_RECORD_LEN);
    w.write_u8(MOD_BIN_ABI_VERSION);
    w.write_u16(count);
    for u in units {
        let mut flags = 0u8;
        if u.alive {
            flags |= WORLD_UNIT_FLAG_ALIVE;
        }
        if u.is_corpse {
            flags |= WORLD_UNIT_FLAG_CORPSE;
        }
        if u.airborne {
            flags |= WORLD_UNIT_FLAG_AIRBORNE;
        }
        w.write_u32(u.unit_id);
        w.write_u16(u.class_id);
        w.write_u8(u.rarity);
        w.write_u8(flags);
        w.write_i32(u.x);
        w.write_i32(u.y);
        w.write_i32(u.hp);
        w.write_u32(0);
    }
    Ok(w.into_bytes())
}

/// Decodes a canonical binary world-unit snapshot buffer produced by [`encode_world_units`].
pub fn decode_world_units(data: &[u8]) -> Result<Vec<WorldUnitSnapshot>, String> {
    let mut r = BinReader::new(data);
    let ver = r.read_u8()?;
    if ver != MOD_BIN_ABI_VERSION {
        return Err(format!(
            "unsupported world unit binary ABI version {ver} (expected {MOD_BIN_ABI_VERSION})"
        ));
    }
    let count = usize::from(r.read_u16()?);
    let expected_remaining = count
        .checked_mul(WORLD_UNIT_RECORD_LEN)
        .ok_or_else(|| "world unit record size overflow".to_owned())?;
    if r.remaining() < expected_remaining {
        return Err(format!(
            "truncated world unit binary list: expected {expected_remaining} bytes, got {}",
            r.remaining()
        ));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let unit_id = r.read_u32()?;
        let class_id = r.read_u16()?;
        let rarity = r.read_u8()?;
        let flags = r.read_u8()?;
        let x = r.read_i32()?;
        let y = r.read_i32()?;
        let hp = r.read_i32()?;
        let _reserved = r.read_u32()?;
        out.push(WorldUnitSnapshot {
            unit_id,
            class_id,
            x,
            y,
            hp,
            alive: (flags & WORLD_UNIT_FLAG_ALIVE) != 0,
            is_corpse: (flags & WORLD_UNIT_FLAG_CORPSE) != 0,
            airborne: (flags & WORLD_UNIT_FLAG_AIRBORNE) != 0,
            rarity,
        });
    }
    r.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_units_binary_roundtrip_is_exact_24_bytes_per_record() {
        let units = vec![
            WorldUnitSnapshot {
                unit_id: 100,
                class_id: 5,
                x: 5120,
                y: 4890,
                hp: 0,
                alive: false,
                is_corpse: true,
                airborne: true,
                rarity: 2,
            },
            WorldUnitSnapshot {
                unit_id: 200,
                class_id: 19,
                x: -12,
                y: 34,
                hp: 750,
                alive: true,
                is_corpse: false,
                airborne: false,
                rarity: 0,
            },
        ];
        let encoded = encode_world_units(&units).unwrap();
        assert_eq!(encoded.len(), 3 + 2 * WORLD_UNIT_RECORD_LEN);
        assert_eq!(encoded[0], MOD_BIN_ABI_VERSION);
        assert_eq!(u16::from_le_bytes([encoded[1], encoded[2]]), 2);
        let decoded = decode_world_units(&encoded).unwrap();
        assert_eq!(decoded, units);
    }
}
