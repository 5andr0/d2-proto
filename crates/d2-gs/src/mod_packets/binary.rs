//! Canonical little-endian binary ABI (`MOD_BIN_ABI_VERSION = 1`) for D2GS mod packet hooks.
//!
//! # Envelope layout
//! Every encoded packet begins with a fixed 3-byte header:
//! - `[0]` `abi_ver: u8` (`1`)
//! - `[1]` `dir: u8` (`0` = C2S, `1` = S2C)
//! - `[2]` `opcode: u8` (wire D2GS opcode)
//!
//! Immediately following the 3-byte header are the typed fields of that opcode's struct from
//! `spec/d2gs/catalogue.toml` (`c2s::*` / `s2c::*`) in exact declaration order, with NO outer
//! enum discriminant byte:
//! - `bool`: `u8` (`0` = false, `1` = true)
//! - `u8`/`i8`, `u16`/`i16`, `u32`/`i32`, `u64`/`i64`, `f32`/`f64`: little-endian fixed width
//! - `Option<T>`: `[present: u8 (0|1)]` followed by `T` when `1`
//! - `String` / `Vec<u8>` / byte slice: `[len: u16 LE]` followed by `len` raw bytes
//! - `Vec<T>`: `[count: u16 LE]` followed by `count` serialized `T` elements
//! - `[T; N]` / tuples: `N` elements inline (no length prefix)
//! - `enum`: `[discriminant: u8]` followed by variant fields
//!
//! # Bit-packed S2C packet extensions
//! Five bit-packed S2C opcodes carry one trailing `Option<...>` immediately after their catalogue
//! struct fields (`0` = absent / no host `.txt` tables, `1` + decoded payload = present):
//! - `0x9C` (`ItemWorld`): `s2c::ItemWorld` + `Option<DecodedItem>`
//! - `0x9D` (`ItemOwned`): `s2c::ItemOwned` + `Option<DecodedItem>`
//! - `0xAC` (`AssignNpc`): `s2c::AssignNpc` + `Option<DecodedAssignBits>`
//! - `0xA8` (`SetState`): `s2c::SetState` + `Option<Vec<DecodedStateStat>>`
//! - `0xAA` (`AddState`): `s2c::AddState` + `Option<Vec<DecodedUnitState>>`

use std::fmt;

use serde::de::{
    self, DeserializeOwned, DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess,
    Visitor,
};
use serde::ser::{
    self, Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
    SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
};

use super::{
    DecodedAssignBits, DecodedEar, DecodedItem, DecodedItemPosition, DecodedItemStat,
    DecodedNormalData, DecodedQualityData, DecodedSentStat, DecodedStateStat, DecodedUniqueInfo,
    DecodedUnitState, ModPacketTables,
};
#[cfg(any(feature = "client", feature = "server"))]
use super::{decode_item_bits, encode_item_bits};
#[cfg(any(feature = "client", feature = "server"))]
use crate::d2gs_messages::{
    self, check_frame, s2c, s2c_frame_len, s2c_info, DecodeError, Reader, ServerMessage, Writer,
};
#[cfg(any(feature = "client", feature = "server"))]
use crate::monsters::{AssignBits, AssignStop, MonsterClassId};
#[cfg(any(feature = "client", feature = "server"))]
use crate::unit_states::StateMessage;

/// Current canonical binary ABI version.
pub const MOD_BIN_ABI_VERSION: u8 = 1;
/// Direction byte for Client-to-Server packets.
pub const DIR_C2S: u8 = 0;
/// Direction byte for Server-to-Client packets.
pub const DIR_S2C: u8 = 1;

// ---------------------------------------------------------------------------
// Compact little-endian BinWriter / BinReader
// ---------------------------------------------------------------------------

/// Compact deterministic little-endian binary writer.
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

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    pub fn write_bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_f32(&mut self, v: f32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    pub fn write_len(&mut self, len: usize) -> Result<(), String> {
        let n = u16::try_from(len)
            .map_err(|_| format!("binary ABI sequence length {len} exceeds u16::MAX"))?;
        self.write_u16(n);
        Ok(())
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.write_len(bytes.len())?;
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    pub fn write_str(&mut self, s: &str) -> Result<(), String> {
        self.write_bytes(s.as_bytes())
    }

    pub fn write_opt<T, F>(&mut self, opt: &Option<T>, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut Self, &T) -> Result<(), String>,
    {
        match opt {
            None => {
                self.write_u8(0);
                Ok(())
            }
            Some(v) => {
                self.write_u8(1);
                f(self, v)
            }
        }
    }
}

/// Compact deterministic little-endian binary reader.
#[derive(Clone, Debug)]
pub struct BinReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn finish(&self) -> Result<(), String> {
        if self.pos == self.buf.len() {
            Ok(())
        } else {
            Err(format!(
                "trailing {} unconsumed byte(s) in binary ABI payload",
                self.buf.len() - self.pos
            ))
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.buf.len())
            .ok_or_else(|| {
                format!(
                    "unexpected EOF reading {n} byte(s) at offset {} (len {})",
                    self.pos,
                    self.buf.len()
                )
            })?;
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn read_bool(&mut self) -> Result<bool, String> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("invalid boolean byte 0x{other:02X}")),
        }
    }

    pub fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub fn read_i8(&mut self) -> Result<i8, String> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_i16(&mut self) -> Result<i16, String> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_i32(&mut self) -> Result<i32, String> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_u64(&mut self) -> Result<u64, String> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_f32(&mut self) -> Result<f32, String> {
        let b = self.take(4)?;
        Ok(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_f64(&mut self) -> Result<f64, String> {
        let b = self.take(8)?;
        Ok(f64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    pub fn read_fixed<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let b = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(b);
        Ok(out)
    }

    pub fn read_bytes(&mut self) -> Result<&'a [u8], String> {
        let len = usize::from(self.read_u16()?);
        self.take(len)
    }

    pub fn read_str(&mut self) -> Result<&'a str, String> {
        let bytes = self.read_bytes()?;
        std::str::from_utf8(bytes).map_err(|e| format!("invalid UTF-8 string in binary ABI: {e}"))
    }

    pub fn read_string(&mut self) -> Result<String, String> {
        Ok(self.read_str()?.to_owned())
    }

    pub fn read_opt<T, F>(&mut self, f: F) -> Result<Option<T>, String>
    where
        F: FnOnce(&mut Self) -> Result<T, String>,
    {
        match self.read_u8()? {
            0 => Ok(None),
            1 => Ok(Some(f(self)?)),
            other => Err(format!("invalid Option discriminant 0x{other:02X}")),
        }
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency canonical LE binary Serde Serializer & Deserializer
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct BinSerdeError(String);

impl fmt::Display for BinSerdeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BinSerdeError {}

impl ser::Error for BinSerdeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

impl de::Error for BinSerdeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct BinSerializer<'a> {
    out: &'a mut Vec<u8>,
}

impl BinSerializer<'_> {
    fn push_len(&mut self, len: usize) -> Result<(), BinSerdeError> {
        let n = u16::try_from(len)
            .map_err(|_| BinSerdeError(format!("sequence length {len} exceeds u16::MAX")))?;
        self.out.extend_from_slice(&n.to_le_bytes());
        Ok(())
    }

    fn push_discriminant(&mut self, idx: u32) -> Result<(), BinSerdeError> {
        let d = u8::try_from(idx)
            .map_err(|_| BinSerdeError(format!("enum discriminant {idx} exceeds u8::MAX")))?;
        self.out.push(d);
        Ok(())
    }
}

impl<'a> ser::Serializer for &'a mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn serialize_bool(self, v: bool) -> Result<(), BinSerdeError> {
        self.out.push(u8::from(v));
        Ok(())
    }

    fn serialize_i8(self, v: i8) -> Result<(), BinSerdeError> {
        self.out.push(v as u8);
        Ok(())
    }

    fn serialize_i16(self, v: i16) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_i32(self, v: i32) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_i64(self, v: i64) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_u8(self, v: u8) -> Result<(), BinSerdeError> {
        self.out.push(v);
        Ok(())
    }

    fn serialize_u16(self, v: u16) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_u32(self, v: u32) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_u64(self, v: u64) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_f32(self, v: f32) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_f64(self, v: f64) -> Result<(), BinSerdeError> {
        self.out.extend_from_slice(&v.to_le_bytes());
        Ok(())
    }

    fn serialize_char(self, v: char) -> Result<(), BinSerdeError> {
        self.serialize_u32(v as u32)
    }

    fn serialize_str(self, v: &str) -> Result<(), BinSerdeError> {
        self.serialize_bytes(v.as_bytes())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<(), BinSerdeError> {
        self.push_len(v.len())?;
        self.out.extend_from_slice(v);
        Ok(())
    }

    fn serialize_none(self) -> Result<(), BinSerdeError> {
        self.out.push(0);
        Ok(())
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<(), BinSerdeError> {
        self.out.push(1);
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), BinSerdeError> {
        Ok(())
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<(), BinSerdeError> {
        Ok(())
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
    ) -> Result<(), BinSerdeError> {
        self.push_discriminant(variant_index)
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<(), BinSerdeError> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<(), BinSerdeError> {
        self.push_discriminant(variant_index)?;
        value.serialize(self)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq, BinSerdeError> {
        let len = len.ok_or_else(|| BinSerdeError("sequence length must be known".into()))?;
        self.push_len(len)?;
        Ok(self)
    }

    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, BinSerdeError> {
        Ok(self)
    }

    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, BinSerdeError> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, BinSerdeError> {
        self.push_discriminant(variant_index)?;
        Ok(self)
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap, BinSerdeError> {
        let len = len.ok_or_else(|| BinSerdeError("map length must be known".into()))?;
        self.push_len(len)?;
        Ok(self)
    }

    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, BinSerdeError> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, BinSerdeError> {
        self.push_discriminant(variant_index)?;
        Ok(self)
    }
}

impl SerializeSeq for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeTuple for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeTupleStruct for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeTupleVariant for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeMap for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), BinSerdeError> {
        key.serialize(&mut **self)
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeStruct for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

impl SerializeStructVariant for &mut BinSerializer<'_> {
    type Ok = ();
    type Error = BinSerdeError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        _key: &'static str,
        value: &T,
    ) -> Result<(), BinSerdeError> {
        value.serialize(&mut **self)
    }
    fn end(self) -> Result<(), BinSerdeError> {
        Ok(())
    }
}

struct BinDeserializer<'a, 'r> {
    reader: &'r mut BinReader<'a>,
}

struct FixedSeqAccess<'a, 'r, 'd> {
    de: &'d mut BinDeserializer<'a, 'r>,
    remaining: usize,
}

impl<'de> SeqAccess<'de> for FixedSeqAccess<'de, '_, '_> {
    type Error = BinSerdeError;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, BinSerdeError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.remaining)
    }
}

struct FixedMapAccess<'a, 'r, 'd> {
    de: &'d mut BinDeserializer<'a, 'r>,
    remaining: usize,
}

impl<'de> MapAccess<'de> for FixedMapAccess<'de, '_, '_> {
    type Error = BinSerdeError;

    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, BinSerdeError> {
        if self.remaining == 0 {
            return Ok(None);
        }
        self.remaining -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, BinSerdeError> {
        seed.deserialize(&mut *self.de)
    }
}

struct DiscriminantDeserializer(u32);

impl<'de> de::Deserializer<'de> for DiscriminantDeserializer {
    type Error = BinSerdeError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u32(self.0)
    }

    fn deserialize_identifier<V: Visitor<'de>>(
        self,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u32(self.0)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
        ignored_any
    }
}

impl<'de> EnumAccess<'de> for &mut BinDeserializer<'de, '_> {
    type Error = BinSerdeError;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(
        self,
        seed: V,
    ) -> Result<(V::Value, Self::Variant), BinSerdeError> {
        let disc = u32::from(self.reader.read_u8().map_err(BinSerdeError)?);
        let v = seed.deserialize(DiscriminantDeserializer(disc))?;
        Ok((v, self))
    }
}

impl<'de> VariantAccess<'de> for &mut BinDeserializer<'de, '_> {
    type Error = BinSerdeError;

    fn unit_variant(self) -> Result<(), BinSerdeError> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(
        self,
        seed: T,
    ) -> Result<T::Value, BinSerdeError> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: len,
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: fields.len(),
        })
    }
}

impl<'de> de::Deserializer<'de> for &mut BinDeserializer<'de, '_> {
    type Error = BinSerdeError;

    fn deserialize_any<V: Visitor<'de>>(self, _visitor: V) -> Result<V::Value, BinSerdeError> {
        Err(BinSerdeError(
            "canonical binary ABI is not self-describing".into(),
        ))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_bool(self.reader.read_bool().map_err(BinSerdeError)?)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_i8(self.reader.read_i8().map_err(BinSerdeError)?)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_i16(self.reader.read_i16().map_err(BinSerdeError)?)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_i32(self.reader.read_i32().map_err(BinSerdeError)?)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_i64(self.reader.read_i64().map_err(BinSerdeError)?)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u8(self.reader.read_u8().map_err(BinSerdeError)?)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u16(self.reader.read_u16().map_err(BinSerdeError)?)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u32(self.reader.read_u32().map_err(BinSerdeError)?)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_u64(self.reader.read_u64().map_err(BinSerdeError)?)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_f32(self.reader.read_f32().map_err(BinSerdeError)?)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_f64(self.reader.read_f64().map_err(BinSerdeError)?)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        let code = self.reader.read_u32().map_err(BinSerdeError)?;
        let ch = char::from_u32(code)
            .ok_or_else(|| BinSerdeError(format!("invalid unicode scalar 0x{code:X}")))?;
        visitor.visit_char(ch)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_borrowed_str(self.reader.read_str().map_err(BinSerdeError)?)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_string(self.reader.read_string().map_err(BinSerdeError)?)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_borrowed_bytes(self.reader.read_bytes().map_err(BinSerdeError)?)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_byte_buf(self.reader.read_bytes().map_err(BinSerdeError)?.to_vec())
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        match self.reader.read_u8().map_err(BinSerdeError)? {
            0 => visitor.visit_none(),
            1 => visitor.visit_some(self),
            other => Err(BinSerdeError(format!(
                "invalid Option discriminant 0x{other:02X}"
            ))),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        let len = usize::from(self.reader.read_u16().map_err(BinSerdeError)?);
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: len,
        })
    }

    fn deserialize_tuple<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: len,
        })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: len,
        })
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, BinSerdeError> {
        let len = usize::from(self.reader.read_u16().map_err(BinSerdeError)?);
        visitor.visit_map(FixedMapAccess {
            de: self,
            remaining: len,
        })
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_seq(FixedSeqAccess {
            de: self,
            remaining: fields.len(),
        })
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        visitor.visit_enum(self)
    }

    fn deserialize_identifier<V: Visitor<'de>>(
        self,
        _visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        Err(BinSerdeError(
            "unexpected identifier deserialization in canonical binary ABI".into(),
        ))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(
        self,
        _visitor: V,
    ) -> Result<V::Value, BinSerdeError> {
        Err(BinSerdeError(
            "cannot skip unknown field in canonical binary ABI".into(),
        ))
    }
}

/// Append a `Serialize` value to `out` using the canonical LE binary layout.
pub fn serialize_into<T: Serialize>(value: &T, out: &mut Vec<u8>) -> Result<(), String> {
    let mut ser = BinSerializer { out };
    value.serialize(&mut ser).map_err(|e| e.0)
}

/// Encode a `Serialize` value into a fresh canonical LE binary buffer.
pub fn to_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    serialize_into(value, &mut out)?;
    Ok(out)
}

/// Decode a `DeserializeOwned` value from an active [`BinReader`].
pub fn deserialize_from_reader<T: DeserializeOwned>(r: &mut BinReader<'_>) -> Result<T, String> {
    let mut de = BinDeserializer { reader: r };
    T::deserialize(&mut de).map_err(|e| e.0)
}

/// Decode a `DeserializeOwned` value from `bytes`, ensuring every byte is consumed.
pub fn from_bytes<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let mut r = BinReader::new(bytes);
    let value = deserialize_from_reader(&mut r)?;
    r.finish()?;
    Ok(value)
}

// ---------------------------------------------------------------------------
// Explicit canonical binary codecs for decoded bit-packed structures
// ---------------------------------------------------------------------------

fn write_item_stat(w: &mut BinWriter, s: &DecodedItemStat) {
    w.write_u16(s.id);
    w.write_u32(s.param);
    w.write_i64(s.value);
}

fn read_item_stat(r: &mut BinReader<'_>) -> Result<DecodedItemStat, String> {
    Ok(DecodedItemStat {
        id: r.read_u16()?,
        param: r.read_u32()?,
        value: r.read_i64()?,
    })
}

fn write_item_stat_vec(w: &mut BinWriter, stats: &[DecodedItemStat]) -> Result<(), String> {
    w.write_len(stats.len())?;
    for s in stats {
        write_item_stat(w, s);
    }
    Ok(())
}

fn read_item_stat_vec(r: &mut BinReader<'_>) -> Result<Vec<DecodedItemStat>, String> {
    let count = usize::from(r.read_u16()?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_item_stat(r)?);
    }
    Ok(out)
}

/// Encode a [`DecodedItem`] into canonical LE binary bytes.
pub fn write_decoded_item(w: &mut BinWriter, item: &DecodedItem) -> Result<(), String> {
    w.write_u32(item.id);
    w.write_u8(item.action);
    w.write_opt(&item.code, |w, s| w.write_str(s))?;
    w.write_u32(item.flags);
    w.write_u16(item.format);
    w.write_u8(item.mode);
    match &item.position {
        DecodedItemPosition::Ground { x, y } => {
            w.write_u8(0);
            w.write_u16(*x);
            w.write_u16(*y);
        }
        DecodedItemPosition::Stored {
            body_loc,
            x,
            y,
            page,
        } => {
            w.write_u8(1);
            w.write_u8(*body_loc);
            w.write_u8(*x);
            w.write_u8(*y);
            w.write_u8(*page);
        }
    }
    w.write_opt(&item.n_socketed, |w, &v| {
        w.write_u8(v);
        Ok(())
    })?;
    w.write_opt(&item.ilvl, |w, &v| {
        w.write_u8(v);
        Ok(())
    })?;
    w.write_opt(&item.quality, |w, &v| {
        w.write_u8(v);
        Ok(())
    })?;
    w.write_opt(&item.gfx, |w, &v| {
        w.write_u8(v);
        Ok(())
    })?;
    w.write_opt(&item.auto_affix, |w, &v| {
        w.write_u16(v);
        Ok(())
    })?;
    w.write_opt(&item.quality_data, |w, qd| match qd {
        DecodedQualityData::Low { index } => {
            w.write_u8(0);
            w.write_u8(*index);
            Ok(())
        }
        DecodedQualityData::Normal(n) => {
            w.write_u8(1);
            w.write_opt(&n.charm, |w, &(prefix, affix)| {
                w.write_bool(prefix);
                w.write_u16(affix);
                Ok(())
            })?;
            w.write_opt(&n.body_part, |w, &v| {
                w.write_u16(v);
                Ok(())
            })?;
            w.write_opt(&n.scroll, |w, &v| {
                w.write_u8(v);
                Ok(())
            })
        }
        DecodedQualityData::Superior { index } => {
            w.write_u8(2);
            w.write_u8(*index);
            Ok(())
        }
        DecodedQualityData::Magic { prefix, suffix } => {
            w.write_u8(3);
            w.write_opt(prefix, |w, &v| {
                w.write_u16(v);
                Ok(())
            })?;
            w.write_opt(suffix, |w, &v| {
                w.write_u16(v);
                Ok(())
            })
        }
        DecodedQualityData::Set { row } => {
            w.write_u8(4);
            w.write_opt(row, |w, &v| {
                w.write_u16(v);
                Ok(())
            })
        }
        DecodedQualityData::Rare {
            name1,
            name2,
            affixes,
        } => {
            w.write_u8(5);
            w.write_opt(name1, |w, &v| {
                w.write_u8(v);
                Ok(())
            })?;
            w.write_opt(name2, |w, &v| {
                w.write_u8(v);
                Ok(())
            })?;
            for a in affixes {
                w.write_opt(a, |w, &v| {
                    w.write_u16(v);
                    Ok(())
                })?;
            }
            Ok(())
        }
        DecodedQualityData::Unique { row } => {
            w.write_u8(6);
            w.write_opt(row, |w, &v| {
                w.write_u16(v);
                Ok(())
            })
        }
        DecodedQualityData::Crafted {
            name1,
            name2,
            affixes,
        } => {
            w.write_u8(7);
            w.write_opt(name1, |w, &v| {
                w.write_u8(v);
                Ok(())
            })?;
            w.write_opt(name2, |w, &v| {
                w.write_u8(v);
                Ok(())
            })?;
            for a in affixes {
                w.write_opt(a, |w, &v| {
                    w.write_u16(v);
                    Ok(())
                })?;
            }
            Ok(())
        }
        DecodedQualityData::Tempered { name1, name2 } => {
            w.write_u8(8);
            w.write_opt(name1, |w, &v| {
                w.write_u8(v);
                Ok(())
            })?;
            w.write_opt(name2, |w, &v| {
                w.write_u8(v);
                Ok(())
            })
        }
    })?;
    w.write_opt(&item.runeword, |w, &v| {
        w.write_u16(v);
        Ok(())
    })?;
    w.write_opt(&item.ear, |w, ear| {
        w.write_u8(ear.class);
        w.write_u8(ear.level);
        w.write_str(&ear.name)
    })?;
    w.write_opt(&item.personal_name, |w, s| w.write_str(s))?;
    w.write_opt(&item.defense, |w, &v| {
        w.write_i64(v);
        Ok(())
    })?;
    w.write_opt(&item.durability, |w, &v| {
        w.write_i64(v);
        Ok(())
    })?;
    w.write_opt(&item.max_durability, |w, &v| {
        w.write_i64(v);
        Ok(())
    })?;
    w.write_opt(&item.quantity, |w, &v| {
        w.write_u16(v);
        Ok(())
    })?;
    w.write_opt(&item.gold, |w, &v| {
        w.write_u32(v);
        Ok(())
    })?;
    w.write_opt(&item.quest_difficulty, |w, &v| {
        w.write_i64(v);
        Ok(())
    })?;
    w.write_opt(&item.sockets, |w, &v| {
        w.write_u32(v);
        Ok(())
    })?;
    w.write_opt(&item.set_mask, |w, &v| {
        w.write_u8(v);
        Ok(())
    })?;
    write_item_stat_vec(w, &item.stats)?;
    w.write_len(item.set_stats.len())?;
    for list in &item.set_stats {
        write_item_stat_vec(w, list)?;
    }
    write_item_stat_vec(w, &item.runeword_stats)
}

/// Decode a [`DecodedItem`] from canonical LE binary bytes.
pub fn read_decoded_item(r: &mut BinReader<'_>) -> Result<DecodedItem, String> {
    let id = r.read_u32()?;
    let action = r.read_u8()?;
    let code = r.read_opt(|r| r.read_string())?;
    let flags = r.read_u32()?;
    let format = r.read_u16()?;
    let mode = r.read_u8()?;
    let position = match r.read_u8()? {
        0 => DecodedItemPosition::Ground {
            x: r.read_u16()?,
            y: r.read_u16()?,
        },
        1 => DecodedItemPosition::Stored {
            body_loc: r.read_u8()?,
            x: r.read_u8()?,
            y: r.read_u8()?,
            page: r.read_u8()?,
        },
        other => return Err(format!("invalid DecodedItemPosition discriminant {other}")),
    };
    let n_socketed = r.read_opt(|r| r.read_u8())?;
    let ilvl = r.read_opt(|r| r.read_u8())?;
    let quality = r.read_opt(|r| r.read_u8())?;
    let gfx = r.read_opt(|r| r.read_u8())?;
    let auto_affix = r.read_opt(|r| r.read_u16())?;
    let quality_data = r.read_opt(|r| match r.read_u8()? {
        0 => Ok(DecodedQualityData::Low {
            index: r.read_u8()?,
        }),
        1 => Ok(DecodedQualityData::Normal(DecodedNormalData {
            charm: r.read_opt(|r| Ok((r.read_bool()?, r.read_u16()?)))?,
            body_part: r.read_opt(|r| r.read_u16())?,
            scroll: r.read_opt(|r| r.read_u8())?,
        })),
        2 => Ok(DecodedQualityData::Superior {
            index: r.read_u8()?,
        }),
        3 => Ok(DecodedQualityData::Magic {
            prefix: r.read_opt(|r| r.read_u16())?,
            suffix: r.read_opt(|r| r.read_u16())?,
        }),
        4 => Ok(DecodedQualityData::Set {
            row: r.read_opt(|r| r.read_u16())?,
        }),
        5 => {
            let name1 = r.read_opt(|r| r.read_u8())?;
            let name2 = r.read_opt(|r| r.read_u8())?;
            let mut affixes = [None; 6];
            for slot in &mut affixes {
                *slot = r.read_opt(|r| r.read_u16())?;
            }
            Ok(DecodedQualityData::Rare {
                name1,
                name2,
                affixes,
            })
        }
        6 => Ok(DecodedQualityData::Unique {
            row: r.read_opt(|r| r.read_u16())?,
        }),
        7 => {
            let name1 = r.read_opt(|r| r.read_u8())?;
            let name2 = r.read_opt(|r| r.read_u8())?;
            let mut affixes = [None; 6];
            for slot in &mut affixes {
                *slot = r.read_opt(|r| r.read_u16())?;
            }
            Ok(DecodedQualityData::Crafted {
                name1,
                name2,
                affixes,
            })
        }
        8 => Ok(DecodedQualityData::Tempered {
            name1: r.read_opt(|r| r.read_u8())?,
            name2: r.read_opt(|r| r.read_u8())?,
        }),
        other => Err(format!("invalid DecodedQualityData discriminant {other}")),
    })?;
    let runeword = r.read_opt(|r| r.read_u16())?;
    let ear = r.read_opt(|r| {
        Ok(DecodedEar {
            class: r.read_u8()?,
            level: r.read_u8()?,
            name: r.read_string()?,
        })
    })?;
    let personal_name = r.read_opt(|r| r.read_string())?;
    let defense = r.read_opt(|r| r.read_i64())?;
    let durability = r.read_opt(|r| r.read_i64())?;
    let max_durability = r.read_opt(|r| r.read_i64())?;
    let quantity = r.read_opt(|r| r.read_u16())?;
    let gold = r.read_opt(|r| r.read_u32())?;
    let quest_difficulty = r.read_opt(|r| r.read_i64())?;
    let sockets = r.read_opt(|r| r.read_u32())?;
    let set_mask = r.read_opt(|r| r.read_u8())?;
    let stats = read_item_stat_vec(r)?;
    let set_count = usize::from(r.read_u16()?);
    let mut set_stats = Vec::with_capacity(set_count);
    for _ in 0..set_count {
        set_stats.push(read_item_stat_vec(r)?);
    }
    let runeword_stats = read_item_stat_vec(r)?;
    Ok(DecodedItem {
        id,
        action,
        code,
        flags,
        format,
        mode,
        position,
        n_socketed,
        ilvl,
        quality,
        gfx,
        auto_affix,
        quality_data,
        runeword,
        ear,
        personal_name,
        defense,
        durability,
        max_durability,
        quantity,
        gold,
        quest_difficulty,
        sockets,
        set_mask,
        stats,
        set_stats,
        runeword_stats,
    })
}

/// Encode a [`DecodedAssignBits`] into canonical LE binary bytes.
pub fn write_decoded_assign(w: &mut BinWriter, a: &DecodedAssignBits) -> Result<(), String> {
    w.write_u8(a.mode);
    w.write_opt(&a.components, |w, comp| {
        w.write_raw(comp);
        Ok(())
    })?;
    w.write_opt(&a.unique, |w, u| {
        w.write_bool(u.champion);
        w.write_bool(u.unique);
        w.write_bool(u.superunique);
        w.write_bool(u.minion);
        w.write_bool(u.ghostly);
        w.write_opt(&u.superunique_id, |w, &v| {
            w.write_u16(v);
            Ok(())
        })?;
        w.write_bytes(&u.umods)?;
        w.write_u16(u.name_seed);
        w.write_opt(&u.hireling_owner, |w, &v| {
            w.write_u32(v);
            Ok(())
        })
    })?;
    w.write_opt(&a.stored_owner, |w, &v| {
        w.write_u32(v);
        Ok(())
    })?;
    w.write_len(a.stats.len())?;
    for s in &a.stats {
        w.write_u16(s.stat);
        w.write_u32(s.param);
        w.write_u32(s.value);
    }
    w.write_u32(a.padding_bits);
    Ok(())
}

/// Decode a [`DecodedAssignBits`] from canonical LE binary bytes.
pub fn read_decoded_assign(r: &mut BinReader<'_>) -> Result<DecodedAssignBits, String> {
    let mode = r.read_u8()?;
    let components = r.read_opt(|r| r.read_fixed::<16>())?;
    let unique = r.read_opt(|r| {
        Ok(DecodedUniqueInfo {
            champion: r.read_bool()?,
            unique: r.read_bool()?,
            superunique: r.read_bool()?,
            minion: r.read_bool()?,
            ghostly: r.read_bool()?,
            superunique_id: r.read_opt(|r| r.read_u16())?,
            umods: r.read_bytes()?.to_vec(),
            name_seed: r.read_u16()?,
            hireling_owner: r.read_opt(|r| r.read_u32())?,
        })
    })?;
    let stored_owner = r.read_opt(|r| r.read_u32())?;
    let stat_count = usize::from(r.read_u16()?);
    let mut stats = Vec::with_capacity(stat_count);
    for _ in 0..stat_count {
        stats.push(DecodedSentStat {
            stat: r.read_u16()?,
            param: r.read_u32()?,
            value: r.read_u32()?,
        });
    }
    let padding_bits = r.read_u32()?;
    Ok(DecodedAssignBits {
        mode,
        components,
        unique,
        stored_owner,
        stats,
        padding_bits,
    })
}

/// Encode a slice of [`DecodedStateStat`] (`0xA8` / `0xAA`).
pub fn write_decoded_state_stats(w: &mut BinWriter, stats: &[DecodedStateStat]) -> Result<(), String> {
    w.write_len(stats.len())?;
    for s in stats {
        w.write_u16(s.stat);
        w.write_u32(s.param);
        w.write_i32(s.value);
    }
    Ok(())
}

/// Decode a `Vec<DecodedStateStat>` (`0xA8` / `0xAA`).
pub fn read_decoded_state_stats(r: &mut BinReader<'_>) -> Result<Vec<DecodedStateStat>, String> {
    let count = usize::from(r.read_u16()?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(DecodedStateStat {
            stat: r.read_u16()?,
            param: r.read_u32()?,
            value: r.read_i32()?,
        });
    }
    Ok(out)
}

/// Encode a slice of [`DecodedUnitState`] (`0xAA`).
pub fn write_decoded_unit_states(
    w: &mut BinWriter,
    states: &[DecodedUnitState],
) -> Result<(), String> {
    w.write_len(states.len())?;
    for entry in states {
        w.write_u8(entry.state);
        w.write_opt(&entry.stats, |w, list| write_decoded_state_stats(w, list))?;
    }
    Ok(())
}

/// Decode a `Vec<DecodedUnitState>` (`0xAA`).
pub fn read_decoded_unit_states(r: &mut BinReader<'_>) -> Result<Vec<DecodedUnitState>, String> {
    let count = usize::from(r.read_u16()?);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let state = r.read_u8()?;
        let stats = r.read_opt(read_decoded_state_stats)?;
        out.push(DecodedUnitState { state, stats });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Public C2S & S2C binary packet codecs
// ---------------------------------------------------------------------------

fn parse_header(bin: &[u8], expected_dir: u8) -> Result<(u8, &[u8]), String> {
    if bin.len() < 3 {
        return Err(format!(
            "binary packet buffer too short ({} bytes, need at least 3-byte header)",
            bin.len()
        ));
    }
    let abi_ver = bin[0];
    if abi_ver != MOD_BIN_ABI_VERSION {
        return Err(format!(
            "unsupported binary packet ABI version {abi_ver} (expected {MOD_BIN_ABI_VERSION})"
        ));
    }
    let dir = bin[1];
    if dir != expected_dir {
        return Err(format!(
            "binary packet direction mismatch: got {dir}, expected {expected_dir}"
        ));
    }
    Ok((bin[2], &bin[3..]))
}

/// Decode a raw C2S D2GS wire frame into `(opcode, canonical binary buffer)`.
#[cfg(any(feature = "client", feature = "server"))]
pub fn decode_c2s_frame_to_bin(frame: &[u8]) -> Result<(u8, Vec<u8>), String> {
    let mut out = Vec::with_capacity(3 + frame.len());
    out.extend_from_slice(&[MOD_BIN_ABI_VERSION, DIR_C2S, 0]);
    let opcode = d2gs_messages::decode_c2s_payload_to_bin(frame, &mut out)?;
    out[2] = opcode;
    Ok((opcode, out))
}

/// Encode a canonical C2S binary buffer (`[1, 0, opcode, ...payload]`) into official wire bytes.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_c2s_bytes_from_bin(bin: &[u8]) -> Result<(u8, Vec<u8>), String> {
    let (opcode, payload) = parse_header(bin, DIR_C2S)?;
    let frame = d2gs_messages::encode_c2s_frame_from_bin(opcode, payload)?;
    Ok((opcode, frame))
}

/// Decode a raw S2C D2GS wire frame into `(opcode, canonical binary buffer)` without `.txt`
/// bitstream expansion (the trailing `Option<Decoded...>` on `0x9C`/`0x9D`/`0xAC`/`0xA8`/`0xAA`
/// is encoded as `0` = `None`).
#[cfg(any(feature = "client", feature = "server"))]
pub fn decode_s2c_frame_to_bin(frame: &[u8]) -> Result<(u8, Vec<u8>), String> {
    decode_s2c_frame_to_bin_with_tables(frame, None)
}

/// Decode a raw S2C D2GS wire frame into `(opcode, canonical binary buffer)`, expanding
/// bit-packed packets (`0x9C`, `0x9D`, `0xAC`, `0xA8`, `0xAA`) via `tables` when available.
#[cfg(any(feature = "client", feature = "server"))]
pub fn decode_s2c_frame_to_bin_with_tables(
    frame: &[u8],
    tables: Option<&dyn ModPacketTables>,
) -> Result<(u8, Vec<u8>), String> {
    let opcode = check_frame(frame, s2c_info, s2c_frame_len).map_err(|e| e.to_string())?;
    match opcode {
        0x9C => {
            let pkt = s2c::ItemWorld::read(&mut Reader::new(&frame[1..]))
                .map_err(|e| DecodeError::Schema(opcode, e).to_string())?;
            if Writer::frame(opcode, |w| pkt.write(w)) != frame {
                return Err(DecodeError::NotExact(opcode).to_string());
            }
            let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, opcode];
            serialize_into(&pkt, &mut out)?;
            let mut w = BinWriter::new();
            let decoded = tables
                .and_then(|t| t.item_tables())
                .and_then(|it| decode_item_bits(pkt.item_id, pkt.action, &pkt.bits, it).ok());
            w.write_opt(&decoded, write_decoded_item)?;
            out.extend_from_slice(w.as_slice());
            Ok((opcode, out))
        }
        0x9D => {
            let pkt = s2c::ItemOwned::read(&mut Reader::new(&frame[1..]))
                .map_err(|e| DecodeError::Schema(opcode, e).to_string())?;
            if Writer::frame(opcode, |w| pkt.write(w)) != frame {
                return Err(DecodeError::NotExact(opcode).to_string());
            }
            let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, opcode];
            serialize_into(&pkt, &mut out)?;
            let mut w = BinWriter::new();
            let decoded = tables
                .and_then(|t| t.item_tables())
                .and_then(|it| decode_item_bits(pkt.item_id, pkt.action, &pkt.bits, it).ok());
            w.write_opt(&decoded, write_decoded_item)?;
            out.extend_from_slice(w.as_slice());
            Ok((opcode, out))
        }
        0xAC => {
            let pkt = s2c::AssignNpc::read(&mut Reader::new(&frame[1..]))
                .map_err(|e| DecodeError::Schema(opcode, e).to_string())?;
            if Writer::frame(opcode, |w| pkt.write(w)) != frame {
                return Err(DecodeError::NotExact(opcode).to_string());
            }
            let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, opcode];
            serialize_into(&pkt, &mut out)?;
            let mut w = BinWriter::new();
            let decoded = tables.and_then(|t| t.assign_tables()).and_then(|at| {
                let bits = crate::monsters::decode_assign_bits(
                    MonsterClassId(pkt.class_id),
                    &pkt.bits,
                    Some(at),
                );
                (bits.stop == AssignStop::Complete).then(|| DecodedAssignBits::from(bits))
            });
            w.write_opt(&decoded, write_decoded_assign)?;
            out.extend_from_slice(w.as_slice());
            Ok((opcode, out))
        }
        0xA8 => {
            let pkt = s2c::SetState::read(&mut Reader::new(&frame[1..]))
                .map_err(|e| DecodeError::Schema(opcode, e).to_string())?;
            if Writer::frame(opcode, |w| pkt.write(w)) != frame {
                return Err(DecodeError::NotExact(opcode).to_string());
            }
            let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, opcode];
            serialize_into(&pkt, &mut out)?;
            let mut w = BinWriter::new();
            let decoded = tables.and_then(|t| {
                crate::unit_states::decode_state_message(frame, |id| t.state_stat_width(id))
                    .ok()
                    .and_then(|(m, _)| match m {
                        StateMessage::Set { stats, .. } => {
                            Some(stats.into_iter().map(Into::into).collect::<Vec<_>>())
                        }
                        _ => None,
                    })
            });
            w.write_opt(&decoded, |w, list| write_decoded_state_stats(w, list))?;
            out.extend_from_slice(w.as_slice());
            Ok((opcode, out))
        }
        0xAA => {
            let pkt = s2c::AddState::read(&mut Reader::new(&frame[1..]))
                .map_err(|e| DecodeError::Schema(opcode, e).to_string())?;
            if Writer::frame(opcode, |w| pkt.write(w)) != frame {
                return Err(DecodeError::NotExact(opcode).to_string());
            }
            let mut out = vec![MOD_BIN_ABI_VERSION, DIR_S2C, opcode];
            serialize_into(&pkt, &mut out)?;
            let mut w = BinWriter::new();
            let decoded = tables.and_then(|t| {
                crate::unit_states::decode_state_message(frame, |id| t.state_stat_width(id))
                    .ok()
                    .and_then(|(m, _)| match m {
                        StateMessage::All { states, .. } => Some(
                            states
                                .into_iter()
                                .map(|(state, list)| DecodedUnitState {
                                    state,
                                    stats: list.map(|s| s.into_iter().map(Into::into).collect()),
                                })
                                .collect::<Vec<_>>(),
                        ),
                        _ => None,
                    })
            });
            w.write_opt(&decoded, |w, list| write_decoded_unit_states(w, list))?;
            out.extend_from_slice(w.as_slice());
            Ok((opcode, out))
        }
        _ => {
            let mut out = Vec::with_capacity(3 + frame.len());
            out.extend_from_slice(&[MOD_BIN_ABI_VERSION, DIR_S2C, opcode]);
            d2gs_messages::decode_s2c_payload_to_bin(frame, &mut out)?;
            Ok((opcode, out))
        }
    }
}

/// Encode a canonical S2C binary buffer (`[1, 1, opcode, ...payload]`) into official wire bytes
/// without `.txt` table re-encoding.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_bytes_from_bin(bin: &[u8]) -> Result<(u8, Vec<u8>), String> {
    encode_s2c_bytes_from_bin_with_tables(bin, None)
}

/// Encode a canonical S2C binary buffer (`[1, 1, opcode, ...payload]`) into official wire bytes,
/// re-encoding any populated host-decoded bitstreams (`0x9C`, `0x9D`, `0xAC`, `0xA8`, `0xAA`)
/// using `tables`.
#[cfg(any(feature = "client", feature = "server"))]
pub fn encode_s2c_bytes_from_bin_with_tables(
    bin: &[u8],
    tables: Option<&dyn ModPacketTables>,
) -> Result<(u8, Vec<u8>), String> {
    let (opcode, payload) = parse_header(bin, DIR_S2C)?;
    match opcode {
        0x9C => {
            let mut r = BinReader::new(payload);
            let mut pkt: s2c::ItemWorld = deserialize_from_reader(&mut r)?;
            let decoded = r.read_opt(read_decoded_item)?;
            r.finish()?;
            if let Some(item) = decoded {
                let item_tables = tables
                    .and_then(|t| t.item_tables())
                    .ok_or_else(|| "cannot re-encode 0x9C decoded item without item tables".to_owned())?;
                pkt.bits = encode_item_bits(&item, item_tables)?;
                pkt.item_id = item.id;
                pkt.action = item.action;
            }
            Ok((opcode, ServerMessage::ItemWorld(pkt).frame()))
        }
        0x9D => {
            let mut r = BinReader::new(payload);
            let mut pkt: s2c::ItemOwned = deserialize_from_reader(&mut r)?;
            let decoded = r.read_opt(read_decoded_item)?;
            r.finish()?;
            if let Some(item) = decoded {
                let item_tables = tables
                    .and_then(|t| t.item_tables())
                    .ok_or_else(|| "cannot re-encode 0x9D decoded item without item tables".to_owned())?;
                pkt.bits = encode_item_bits(&item, item_tables)?;
                pkt.item_id = item.id;
                pkt.action = item.action;
            }
            Ok((opcode, ServerMessage::ItemOwned(pkt).frame()))
        }
        0xAC => {
            let mut r = BinReader::new(payload);
            let mut pkt: s2c::AssignNpc = deserialize_from_reader(&mut r)?;
            let decoded = r.read_opt(read_decoded_assign)?;
            r.finish()?;
            if let Some(assign) = decoded {
                let assign_tables = tables.and_then(|t| t.assign_tables()).ok_or_else(|| {
                    "cannot re-encode 0xAC decoded bits without assign tables".to_owned()
                })?;
                let assign_bits = AssignBits::from(assign);
                pkt.bits = crate::monsters::encode_assign_bits(
                    MonsterClassId(pkt.class_id),
                    &assign_bits,
                    Some(assign_tables),
                )
                .map_err(|stop| format!("failed to encode 0xAC bitstream: {stop:?}"))?;
            }
            Ok((opcode, ServerMessage::AssignNpc(pkt).frame()))
        }
        0xA8 => {
            let mut r = BinReader::new(payload);
            let mut pkt: s2c::SetState = deserialize_from_reader(&mut r)?;
            let decoded = r.read_opt(read_decoded_state_stats)?;
            r.finish()?;
            if let Some(stats) = decoded {
                let tables = tables.ok_or_else(|| {
                    "cannot re-encode 0xA8 decoded_stats without state tables".to_owned()
                })?;
                let msg = StateMessage::Set {
                    unit_type: pkt.unit_type,
                    unit_id: pkt.unit_id,
                    state: pkt.state,
                    stats: stats.into_iter().map(Into::into).collect(),
                }
                .to_server_message(|id| tables.state_stat_width(id))
                .map_err(|e| format!("failed to encode 0xA8 state stats: {e}"))?;
                if let ServerMessage::SetState(set) = msg {
                    pkt.stats = set.stats;
                }
            }
            Ok((opcode, ServerMessage::SetState(pkt).frame()))
        }
        0xAA => {
            let mut r = BinReader::new(payload);
            let mut pkt: s2c::AddState = deserialize_from_reader(&mut r)?;
            let decoded = r.read_opt(read_decoded_unit_states)?;
            r.finish()?;
            if let Some(states) = decoded {
                let tables = tables.ok_or_else(|| {
                    "cannot re-encode 0xAA decoded_states without state tables".to_owned()
                })?;
                let converted = states
                    .into_iter()
                    .map(|entry| {
                        (
                            entry.state,
                            entry.stats.map(|s| s.into_iter().map(Into::into).collect()),
                        )
                    })
                    .collect();
                let msg = StateMessage::All {
                    unit_type: pkt.unit_type,
                    unit_id: pkt.unit_id,
                    states: converted,
                }
                .to_server_message(|id| tables.state_stat_width(id))
                .map_err(|e| format!("failed to encode 0xAA state list: {e}"))?;
                if let ServerMessage::AddState(add) = msg {
                    pkt.stats = add.stats;
                }
            }
            Ok((opcode, ServerMessage::AddState(pkt).frame()))
        }
        _ => {
            let frame = d2gs_messages::encode_s2c_frame_from_bin(opcode, payload)?;
            Ok((opcode, frame))
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;
    use crate::d2gs::Position;
    use crate::d2gs_messages::ClientMessage;
    use crate::monsters::{AssignTables, SentStat, UniqueInfo};
    use crate::movement::MoveCommand;
    use crate::skill_casts::CastPacket;
    use crate::unit_states::{SendWidth, StateStat};
    use d2_tables::{BaseColumns, SaveTables, StatColumns};

    struct BinTestTables;

    impl SaveTables for BinTestTables {
        fn stat(&self, id: u16) -> Option<StatColumns> {
            Some(match id {
                0 | 1 | 2 | 3 => StatColumns {
                    save_bits: 8,
                    save_add: 32,
                    ..StatColumns::default()
                },
                17 | 18 => StatColumns {
                    save_bits: 9,
                    ..StatColumns::default()
                },
                31 => StatColumns {
                    save_bits: 11,
                    save_add: 10,
                    ..StatColumns::default()
                },
                72 | 73 => StatColumns {
                    save_bits: 8,
                    ..StatColumns::default()
                },
                194 => StatColumns {
                    save_bits: 4,
                    ..StatColumns::default()
                },
                _ => return None,
            })
        }

        fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
            match &code {
                b"cap " => Some(BaseColumns {
                    armor: true,
                    ..BaseColumns::default()
                }),
                _ => None,
            }
        }
    }

    impl AssignTables for BinTestTables {
        fn comp_info(&self, _class: MonsterClassId, _component: usize) -> Option<u32> {
            Some(4)
        }

        fn stat_send_bits(&self, stat: u16) -> Option<(u8, u8)> {
            match stat {
                67 => Some((0, 7)),
                _ => None,
            }
        }
    }

    impl ModPacketTables for BinTestTables {
        fn item_tables(&self) -> Option<&dyn SaveTables> {
            Some(self)
        }

        fn assign_tables(&self) -> Option<&dyn AssignTables> {
            Some(self)
        }

        fn state_stat_width(&self, stat: u16) -> Option<SendWidth> {
            match stat {
                39 => Some(SendWidth {
                    bits: 8,
                    param_bits: 0,
                    signed: true,
                }),
                67 => Some(SendWidth {
                    bits: 7,
                    param_bits: 0,
                    signed: true,
                }),
                _ => None,
            }
        }
    }

    #[test]
    fn canonical_binary_c2s_and_s2c_exact_byte_layout_and_roundtrip() {
        // C2S 0x01 Walk: exact 7 bytes [1, 0, 0x01, x_lo, x_hi, y_lo, y_hi]
        let c2s = ClientMessage::Move(MoveCommand::Walk(Position { x: 1234, y: 5678 }));
        let raw = c2s.encode();
        let (op, mut bin) = decode_c2s_frame_to_bin(&raw).unwrap();
        assert_eq!(op, 0x01);
        assert_eq!(
            bin,
            vec![
                1,
                0,
                0x01,
                (1234u16 & 0xFF) as u8,
                (1234u16 >> 8) as u8,
                (5678u16 & 0xFF) as u8,
                (5678u16 >> 8) as u8,
            ]
        );
        // Mutate x in-place at offset 3..5 (zero JSON parsing!)
        bin[3..5].copy_from_slice(&2222u16.to_le_bytes());
        let (op2, mutated_raw) = encode_c2s_bytes_from_bin(&bin).unwrap();
        assert_eq!(op2, 0x01);
        assert_eq!(
            ClientMessage::decode(&mutated_raw).unwrap(),
            ClientMessage::Move(MoveCommand::Walk(Position { x: 2222, y: 5678 }))
        );

        // S2C 0x0C UnitHit: exact 11 bytes [1, 1, 0x0C, unit_type, unit_id(4), msg, hit_class, life]
        let s2c = ServerMessage::Cast(CastPacket::UnitHit {
            unit_type: 1,
            unit_id: 99,
            message: 0x06,
            hit_class: 1,
            life: 64,
        });
        let s2c_raw = s2c.encode();
        let (sop, mut sbin) = decode_s2c_frame_to_bin(&s2c_raw).unwrap();
        assert_eq!(sop, 0x0C);
        assert_eq!(sbin, vec![1, 1, 0x0C, 1, 99, 0, 0, 0, 0x06, 1, 64]);
        sbin[10] = 32;
        let (sop2, mutated_s2c) = encode_s2c_bytes_from_bin(&sbin).unwrap();
        assert_eq!(sop2, 0x0C);
        assert_eq!(
            ServerMessage::decode(&mutated_s2c).unwrap(),
            ServerMessage::Cast(CastPacket::UnitHit {
                unit_type: 1,
                unit_id: 99,
                message: 0x06,
                hit_class: 1,
                life: 32,
            })
        );
    }

    #[test]
    fn canonical_binary_bitstream_roundtrip_items_npc_and_states() {
        let tables = BinTestTables;

        // 1. 0x9C ItemWorld: decode -> mutate decoded binary item -> re-encode -> verify wire bytes
        let orig_item = DecodedItem {
            id: 4242,
            action: 0x00,
            code: Some("cap".into()),
            flags: 0x10 | 0x800,
            format: 101,
            mode: 3,
            position: DecodedItemPosition::Ground { x: 5100, y: 5200 },
            n_socketed: Some(0),
            ilvl: Some(85),
            quality: Some(4),
            gfx: None,
            auto_affix: None,
            quality_data: Some(DecodedQualityData::Magic {
                prefix: Some(123),
                suffix: Some(456),
            }),
            runeword: None,
            ear: None,
            personal_name: None,
            defense: Some(12),
            durability: Some(9),
            max_durability: Some(12),
            quantity: None,
            gold: None,
            quest_difficulty: None,
            sockets: Some(2),
            set_mask: None,
            stats: vec![
                DecodedItemStat {
                    id: 0,
                    param: 0,
                    value: 15,
                },
                DecodedItemStat {
                    id: 17,
                    param: 0,
                    value: 50,
                },
                DecodedItemStat {
                    id: 18,
                    param: 0,
                    value: 50,
                },
            ],
            set_stats: Vec::new(),
            runeword_stats: Vec::new(),
        };
        let raw_9c = ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 0x00,
            component: 1,
            item_id: 4242,
            bits: encode_item_bits(&orig_item, &tables).unwrap(),
        })
        .encode();
        let (op_9c, bin_9c) = decode_s2c_frame_to_bin_with_tables(&raw_9c, Some(&tables)).unwrap();
        assert_eq!(op_9c, 0x9C);

        // Parse binary buffer, mutate DecodedItem, rebuild binary buffer, re-encode wire frame!
        let mut r = BinReader::new(&bin_9c[3..]);
        let pkt_9c: s2c::ItemWorld = deserialize_from_reader(&mut r).unwrap();
        let mut decoded_item = r.read_opt(read_decoded_item).unwrap().unwrap();
        r.finish().unwrap();
        assert_eq!(decoded_item.code.as_deref(), Some("cap"));
        assert_eq!(decoded_item.defense, Some(12));
        decoded_item.defense = Some(99);
        decoded_item.ilvl = Some(99);
        decoded_item.stats[0].value = 40;

        let mut mut_bin = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0x9C];
        serialize_into(&pkt_9c, &mut mut_bin).unwrap();
        let mut w = BinWriter::new();
        w.write_opt(&Some(decoded_item), write_decoded_item).unwrap();
        mut_bin.extend_from_slice(w.as_slice());

        let (op2, mutated_wire) =
            encode_s2c_bytes_from_bin_with_tables(&mut_bin, Some(&tables)).unwrap();
        assert_eq!(op2, 0x9C);
        let (_, rt_bin) =
            decode_s2c_frame_to_bin_with_tables(&mutated_wire, Some(&tables)).unwrap();
        let mut r2 = BinReader::new(&rt_bin[3..]);
        let _: s2c::ItemWorld = deserialize_from_reader(&mut r2).unwrap();
        let rt_item = r2.read_opt(read_decoded_item).unwrap().unwrap();
        assert_eq!(rt_item.defense, Some(99));
        assert_eq!(rt_item.ilvl, Some(99));
        assert_eq!(rt_item.stats[0].value, 40);

        // 2. 0xAC AssignNpc binary round-trip
        let assign_bits = AssignBits {
            mode: 1,
            components: Some([1; 16]),
            unique: Some(UniqueInfo {
                champion: false,
                unique: true,
                superunique: false,
                minion: false,
                ghostly: false,
                superunique_id: None,
                umods: vec![5, 17],
                name_seed: 0x1234,
                hireling_owner: None,
            }),
            stored_owner: None,
            stats: vec![SentStat {
                stat: 67,
                param: 0,
                value: 25,
            }],
            padding_bits: 0,
            stop: AssignStop::Complete,
        };
        let raw_ac = ServerMessage::AssignNpc(s2c::AssignNpc {
            unit_id: 700,
            class_id: 1,
            x: 5000,
            y: 5000,
            life: 128,
            bits: crate::monsters::encode_assign_bits(MonsterClassId(1), &assign_bits, Some(&tables))
                .unwrap(),
        })
        .encode();
        let (op_ac, bin_ac) = decode_s2c_frame_to_bin_with_tables(&raw_ac, Some(&tables)).unwrap();
        assert_eq!(op_ac, 0xAC);
        let mut r_ac = BinReader::new(&bin_ac[3..]);
        let pkt_ac: s2c::AssignNpc = deserialize_from_reader(&mut r_ac).unwrap();
        let mut dec_ac = r_ac.read_opt(read_decoded_assign).unwrap().unwrap();
        r_ac.finish().unwrap();
        dec_ac.unique.as_mut().unwrap().umods.push(28);
        let mut mut_ac_bin = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0xAC];
        serialize_into(&pkt_ac, &mut mut_ac_bin).unwrap();
        let mut w_ac = BinWriter::new();
        w_ac.write_opt(&Some(dec_ac), write_decoded_assign).unwrap();
        mut_ac_bin.extend_from_slice(w_ac.as_slice());
        let (_, wire_ac2) =
            encode_s2c_bytes_from_bin_with_tables(&mut_ac_bin, Some(&tables)).unwrap();
        let (_, rt_ac_bin) =
            decode_s2c_frame_to_bin_with_tables(&wire_ac2, Some(&tables)).unwrap();
        let mut r_ac2 = BinReader::new(&rt_ac_bin[3..]);
        let _: s2c::AssignNpc = deserialize_from_reader(&mut r_ac2).unwrap();
        let rt_ac = r_ac2.read_opt(read_decoded_assign).unwrap().unwrap();
        assert_eq!(rt_ac.unique.unwrap().umods, vec![5, 17, 28]);

        // 3. 0xA8 SetState & 0xAA AddState binary round-trip
        let raw_a8 = StateMessage::Set {
            unit_type: 0,
            unit_id: 7,
            state: 20,
            stats: vec![StateStat {
                stat: 39,
                param: 0,
                value: 25,
            }],
        }
        .to_server_message(|id| tables.state_stat_width(id))
        .unwrap()
        .encode();
        let (_, bin_a8) = decode_s2c_frame_to_bin_with_tables(&raw_a8, Some(&tables)).unwrap();
        let mut r_a8 = BinReader::new(&bin_a8[3..]);
        let pkt_a8: s2c::SetState = deserialize_from_reader(&mut r_a8).unwrap();
        let mut dec_a8 = r_a8.read_opt(read_decoded_state_stats).unwrap().unwrap();
        r_a8.finish().unwrap();
        assert_eq!(dec_a8[0].value, 25);
        dec_a8[0].value = 75;
        let mut mut_a8_bin = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0xA8];
        serialize_into(&pkt_a8, &mut mut_a8_bin).unwrap();
        let mut w_a8 = BinWriter::new();
        w_a8.write_opt(&Some(dec_a8), |w, l| write_decoded_state_stats(w, l))
            .unwrap();
        mut_a8_bin.extend_from_slice(w_a8.as_slice());
        let (_, wire_a8_2) =
            encode_s2c_bytes_from_bin_with_tables(&mut_a8_bin, Some(&tables)).unwrap();
        let (_, rt_a8_bin) =
            decode_s2c_frame_to_bin_with_tables(&wire_a8_2, Some(&tables)).unwrap();
        let mut r_a8_2 = BinReader::new(&rt_a8_bin[3..]);
        let _: s2c::SetState = deserialize_from_reader(&mut r_a8_2).unwrap();
        let rt_a8 = r_a8_2.read_opt(read_decoded_state_stats).unwrap().unwrap();
        assert_eq!(rt_a8[0].value, 75);

        let raw_aa = StateMessage::All {
            unit_type: 1,
            unit_id: 99,
            states: vec![(
                20,
                Some(vec![StateStat {
                    stat: 67,
                    param: 0,
                    value: 15,
                }]),
            )],
        }
        .to_server_message(|id| tables.state_stat_width(id))
        .unwrap()
        .encode();
        let (_, bin_aa) = decode_s2c_frame_to_bin_with_tables(&raw_aa, Some(&tables)).unwrap();
        let mut r_aa = BinReader::new(&bin_aa[3..]);
        let pkt_aa: s2c::AddState = deserialize_from_reader(&mut r_aa).unwrap();
        let mut dec_aa = r_aa.read_opt(read_decoded_unit_states).unwrap().unwrap();
        r_aa.finish().unwrap();
        dec_aa[0].stats.as_mut().unwrap()[0].value = 40;
        let mut mut_aa_bin = vec![MOD_BIN_ABI_VERSION, DIR_S2C, 0xAA];
        serialize_into(&pkt_aa, &mut mut_aa_bin).unwrap();
        let mut w_aa = BinWriter::new();
        w_aa.write_opt(&Some(dec_aa), |w, l| write_decoded_unit_states(w, l))
            .unwrap();
        mut_aa_bin.extend_from_slice(w_aa.as_slice());
        let (_, wire_aa_2) =
            encode_s2c_bytes_from_bin_with_tables(&mut_aa_bin, Some(&tables)).unwrap();
        let (_, rt_aa_bin) =
            decode_s2c_frame_to_bin_with_tables(&wire_aa_2, Some(&tables)).unwrap();
        let mut r_aa_2 = BinReader::new(&rt_aa_bin[3..]);
        let _: s2c::AddState = deserialize_from_reader(&mut r_aa_2).unwrap();
        let rt_aa = r_aa_2.read_opt(read_decoded_unit_states).unwrap().unwrap();
        assert_eq!(rt_aa[0].stats.as_ref().unwrap()[0].value, 40);
    }
}
