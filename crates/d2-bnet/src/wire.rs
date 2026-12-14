//! Byte readers and writers shared by the BNCS, MCP and BNFTP codecs.
//!
//! Every multi-byte field is little-endian unless a type says otherwise (`PortBe`, `Ipv4`).
//! Text is a NUL-terminated byte string in the client's ANSI code page. It is carried as a
//! Rust `String` whose characters are the bytes (Latin-1), so any byte except NUL survives a
//! decode and encode unchanged. Statstrings and other binary strings stay `CBytes`.

use std::fmt;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    /// The body ended before `field` was complete.
    Truncated { field: &'static str, at: usize },
    /// A string field had no NUL before the end of the body.
    Unterminated { field: &'static str, at: usize },
    /// The message decoded, but bytes were left over.
    Trailing { extra: usize },
    /// A text field holds a NUL or a character above U+00FF.
    InvalidText { field: &'static str },
    /// A frame would be longer than its 16-bit length field allows.
    TooLong { length: usize },
    /// A frame header is malformed.
    BadFrame(&'static str),
    /// A field value is outside what the message allows.
    InvalidValue { field: &'static str },
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { field, at } => write!(f, "message truncated in {field} at byte {at}"),
            Self::Unterminated { field, at } => write!(f, "unterminated string {field} at byte {at}"),
            Self::Trailing { extra } => write!(f, "{extra} unexpected trailing bytes"),
            Self::InvalidText { field } => write!(f, "{field} holds a NUL or a non Latin-1 character"),
            Self::TooLong { length } => write!(f, "frame of {length} bytes exceeds 65535"),
            Self::BadFrame(why) => write!(f, "bad frame: {why}"),
            Self::InvalidValue { field } => write!(f, "invalid value for {field}"),
        }
    }
}

impl std::error::Error for WireError {}

pub type WireResult<T> = Result<T, WireError>;

/// A bounds-checked cursor over one message body.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn bytes(&mut self, count: usize, field: &'static str) -> WireResult<&'a [u8]> {
        if self.remaining() < count {
            return Err(WireError::Truncated { field, at: self.pos });
        }
        let value = &self.data[self.pos..self.pos + count];
        self.pos += count;
        Ok(value)
    }

    pub fn array<const N: usize>(&mut self, field: &'static str) -> WireResult<[u8; N]> {
        let mut value = [0; N];
        value.copy_from_slice(self.bytes(N, field)?);
        Ok(value)
    }

    pub fn u8(&mut self, field: &'static str) -> WireResult<u8> {
        Ok(self.bytes(1, field)?[0])
    }

    pub fn u16(&mut self, field: &'static str) -> WireResult<u16> {
        Ok(u16::from_le_bytes(self.array(field)?))
    }

    pub fn u16_be(&mut self, field: &'static str) -> WireResult<u16> {
        Ok(u16::from_be_bytes(self.array(field)?))
    }

    pub fn u32(&mut self, field: &'static str) -> WireResult<u32> {
        Ok(u32::from_le_bytes(self.array(field)?))
    }

    pub fn u64(&mut self, field: &'static str) -> WireResult<u64> {
        Ok(u64::from_le_bytes(self.array(field)?))
    }

    /// A NUL-terminated string, without its terminator.
    pub fn cstr(&mut self, field: &'static str) -> WireResult<&'a [u8]> {
        let rest = &self.data[self.pos.min(self.data.len())..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(WireError::Unterminated { field, at: self.pos })?;
        self.pos += end + 1;
        Ok(&rest[..end])
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let value = &self.data[self.pos.min(self.data.len())..];
        self.pos = self.data.len();
        value
    }

    /// Fails when bytes are left over.
    pub fn finish(&self) -> WireResult<()> {
        match self.remaining() {
            0 => Ok(()),
            extra => Err(WireError::Trailing { extra }),
        }
    }
}

/// A growable body writer.
#[derive(Default)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    pub fn u16(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u16_be(&mut self, value: u16) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn bytes(&mut self, value: &[u8]) {
        self.buf.extend_from_slice(value);
    }

    /// Writes `value` and its NUL; `value` itself may not hold a NUL.
    pub fn cstr(&mut self, value: &[u8], field: &'static str) -> WireResult<()> {
        if value.contains(&0) {
            return Err(WireError::InvalidText { field });
        }
        self.buf.extend_from_slice(value);
        self.buf.push(0);
        Ok(())
    }

    pub fn text(&mut self, value: &str, field: &'static str) -> WireResult<()> {
        let bytes = text_bytes(value, field)?;
        self.cstr(&bytes, field)
    }
}

/// The bytes of `value` as the client's code page holds them (one byte per character).
pub fn text_bytes(value: &str, field: &'static str) -> WireResult<Vec<u8>> {
    value
        .chars()
        .map(|c| match u32::from(c) {
            0 => Err(WireError::InvalidText { field }),
            code @ 1..=0xff => Ok(code as u8),
            _ => Err(WireError::InvalidText { field }),
        })
        .collect()
}

/// The inverse of `text_bytes`: each byte becomes the character with that code.
pub fn bytes_text(value: &[u8]) -> String {
    value.iter().map(|&b| char::from(b)).collect()
}

/// A NUL-terminated binary string (statstrings, raw names).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CBytes(pub Vec<u8>);

impl CBytes {
    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl From<&[u8]> for CBytes {
    fn from(value: &[u8]) -> Self {
        Self(value.to_vec())
    }
}

/// Four bytes in network order, as `in_addr` holds an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ipv4(pub [u8; 4]);

impl Ipv4 {
    pub fn addr(self) -> Ipv4Addr {
        Ipv4Addr::from(self.0)
    }
}

impl From<Ipv4Addr> for Ipv4 {
    fn from(value: Ipv4Addr) -> Self {
        Self(value.octets())
    }
}

/// A big-endian (network order) port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PortBe(pub u16);

/// A field the message macro knows how to read and write.
pub trait Field: Sized {
    fn put(&self, w: &mut Writer, field: &'static str) -> WireResult<()>;
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self>;
}

impl Field for u8 {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.u8(*self);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        r.u8(field)
    }
}

impl Field for u16 {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.u16(*self);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        r.u16(field)
    }
}

impl Field for u32 {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.u32(*self);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        r.u32(field)
    }
}

impl Field for u64 {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.u64(*self);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        r.u64(field)
    }
}

impl<const N: usize> Field for [u8; N] {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.bytes(self);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        r.array(field)
    }
}

impl<const N: usize> Field for [u32; N] {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        for value in self {
            w.u32(*value);
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        let mut value = [0; N];
        for slot in &mut value {
            *slot = r.u32(field)?;
        }
        Ok(value)
    }
}

impl Field for String {
    fn put(&self, w: &mut Writer, field: &'static str) -> WireResult<()> {
        w.text(self, field)
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        Ok(bytes_text(r.cstr(field)?))
    }
}

impl Field for CBytes {
    fn put(&self, w: &mut Writer, field: &'static str) -> WireResult<()> {
        w.cstr(&self.0, field)
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        Ok(Self(r.cstr(field)?.to_vec()))
    }
}

impl Field for Ipv4 {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.bytes(&self.0);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        Ok(Self(r.array(field)?))
    }
}

impl Field for PortBe {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.u16_be(self.0);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        Ok(Self(r.u16_be(field)?))
    }
}

/// A trailing field that a shorter form of the message leaves out.
impl<T: Field> Field for Option<T> {
    fn put(&self, w: &mut Writer, field: &'static str) -> WireResult<()> {
        match self {
            Some(value) => value.put(w, field),
            None => Ok(()),
        }
    }
    fn get(r: &mut Reader<'_>, field: &'static str) -> WireResult<Self> {
        if r.is_empty() {
            Ok(None)
        } else {
            T::get(r, field).map(Some)
        }
    }
}

/// Bytes up to the end of the body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Rest(pub Vec<u8>);

impl Field for Rest {
    fn put(&self, w: &mut Writer, _: &'static str) -> WireResult<()> {
        w.bytes(&self.0);
        Ok(())
    }
    fn get(r: &mut Reader<'_>, _: &'static str) -> WireResult<Self> {
        Ok(Self(r.rest().to_vec()))
    }
}

/// Encoding and decoding of one message body.
pub trait Body: Sized {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()>;
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self>;

    fn to_body(&self) -> WireResult<Vec<u8>> {
        let mut w = Writer::new();
        self.encode_body(&mut w)?;
        Ok(w.into_inner())
    }

    /// Decodes a whole body; bytes left over are an error.
    fn from_body(body: &[u8]) -> WireResult<Self> {
        let mut r = Reader::new(body);
        let value = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(value)
    }
}

/// A message struct whose fields are all `Field`s, in wire order.
macro_rules! message {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Default)]
        pub struct $name { $($(#[$fmeta])* pub $field: $ty),* }

        impl $crate::wire::Body for $name {
            #[allow(unused_variables)]
            fn encode_body(&self, w: &mut $crate::wire::Writer) -> $crate::wire::WireResult<()> {
                $($crate::wire::Field::put(&self.$field, w, stringify!($field))?;)*
                Ok(())
            }
            #[allow(unused_variables)]
            fn decode_body(r: &mut $crate::wire::Reader<'_>) -> $crate::wire::WireResult<Self> {
                Ok(Self { $($field: $crate::wire::Field::get(r, stringify!($field))?),* })
            }
        }

        impl $crate::wire::Field for $name {
            fn put(&self, w: &mut $crate::wire::Writer, _: &'static str) -> $crate::wire::WireResult<()> {
                $crate::wire::Body::encode_body(self, w)
            }
            fn get(r: &mut $crate::wire::Reader<'_>, _: &'static str) -> $crate::wire::WireResult<Self> {
                <Self as $crate::wire::Body>::decode_body(r)
            }
        }
    };
}

/// Writes every item of a list whose count the caller has written.
pub fn put_all<T: Field>(w: &mut Writer, items: &[T], field: &'static str) -> WireResult<()> {
    items.iter().try_for_each(|item| item.put(w, field))
}

/// Reads `count` items. Every item takes at least one byte, so a count beyond the remaining
/// bytes is truncated input, found before anything is allocated.
pub fn get_count<T: Field>(r: &mut Reader<'_>, count: usize, field: &'static str) -> WireResult<Vec<T>> {
    if count > r.remaining() {
        return Err(WireError::Truncated { field, at: r.position() });
    }
    (0..count).map(|_| T::get(r, field)).collect()
}

/// A list count as the 32-bit field the wire holds.
pub fn count_u32(len: usize, field: &'static str) -> WireResult<u32> {
    u32::try_from(len).map_err(|_| WireError::InvalidValue { field })
}

/// A list count as the 16-bit field the wire holds.
pub fn count_u16(len: usize, field: &'static str) -> WireResult<u16> {
    u16::try_from(len).map_err(|_| WireError::InvalidValue { field })
}

/// A list count as the 8-bit field the wire holds.
pub fn count_u8(len: usize, field: &'static str) -> WireResult<u8> {
    u8::try_from(len).map_err(|_| WireError::InvalidValue { field })
}

/// The id-tagged union of one direction's messages. Unknown ids keep their raw body.
macro_rules! dispatch {
    ($(#[$meta:meta])* $enum:ident { $($id:literal => $variant:ident),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $enum {
            $($variant($variant),)*
            /// A message this codec does not model, with its raw body.
            Other { id: u8, body: Vec<u8> },
        }

        impl $enum {
            /// Every id this direction models.
            pub const IDS: &'static [u8] = &[$($id),*];

            pub fn id(&self) -> u8 {
                match self {
                    $(Self::$variant(_) => $id,)*
                    Self::Other { id, .. } => *id,
                }
            }

            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => stringify!($variant),)*
                    Self::Other { .. } => "Other",
                }
            }

            pub fn encode_body(&self) -> $crate::wire::WireResult<Vec<u8>> {
                match self {
                    $(Self::$variant(m) => $crate::wire::Body::to_body(m),)*
                    Self::Other { body, .. } => Ok(body.clone()),
                }
            }

            /// Decodes `body` as message `id`; trailing bytes are an error.
            pub fn decode(id: u8, body: &[u8]) -> $crate::wire::WireResult<Self> {
                Ok(match id {
                    $($id => Self::$variant(<$variant as $crate::wire::Body>::from_body(body)?),)*
                    _ => Self::Other { id, body: body.to_vec() },
                })
            }
        }

        $(impl From<$variant> for $enum {
            fn from(value: $variant) -> Self {
                Self::$variant(value)
            }
        })*
    };
}

/// `get_count` for items that may be zero bytes long is not safe; every list item in these
/// protocols holds at least one byte (a NUL or a fixed field).
pub(crate) use {dispatch, message};
