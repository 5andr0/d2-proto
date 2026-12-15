//! D2GS game-packet compression of the 1.14d protocol (server to client only).
//!
//! The server's first message `0xAF mode` is always sent raw. A nonzero mode turns compression on for every later
//! server byte; client messages are never compressed. Each compressed frame is a size prefix and a Huffman payload:
//! - prefix: one byte `total` when `total <= 0xEF`, else two bytes `0xF0 | total >> 8`, `total & 0xFF`; `total` counts
//!   the prefix. The reader takes `total = b0 >= 0xF0 ? (b0 & 0x0F) << 8 | b1 : b0` and a prefix of
//!   `1 + (total > 0xEF)` bytes; it waits for two buffered bytes before it sizes a frame.
//! - payload: the frame's packets coded with a canonical prefix code over bytes, most significant bit first, the
//!   last byte zero-padded. One frame may hold several packets.
//!
//! The code comes from 256 code lengths ([`DEFAULT_CODE_LENGTHS`], or a custom table from `0xAF 0x81`):
//! - the builder refuses any length 0 or above 15 and then keeps its previous table;
//! - it sorts the symbols longest length first, ascending symbol order within a length;
//! - the first sorted symbol gets code 0; each next one gets `(previous code + 1) >> (previous length - length)`.
//!
//! `0xAF 0x81` carries 128 bytes of nibbles: `length[2i] = (frame[i + 1] & 0x0F) + 1` and
//! `length[2i + 1] = (frame[i + 1] >> 4) + 1` for `i` in `0..128`. The nibbles start at the mode byte itself, so
//! symbol 0 always gets length 2 and symbol 1 length 9; the frame's last byte is unused. The client applies the
//! table whether or not compression is on; in compressed mode a later `0xAF` changes only the table, from the next
//! frame on (each frame is inflated, then its packets are handled).
//!
//! The client inflates into 1976 bytes and drops a frame whose packets do not fit ([`Inbound`] counts these). The
//! server deflates into 1032 bytes.
//!
//! Source: blacha/diablo2 45c91b3b `packages/huffman` (MIT, Copyright (c) 2021 Blayne Chard): its 256-entry table,
//! from which the default code lengths come, and its two test frames, used as test vectors.
//!
//! How the client looks up a custom table that is not a complete prefix code (Kraft sum other than 1) is unknown.
//! [`Codebook`] fills a flat 15-bit lookup (shortest codes first, later fills win) and refuses a bit pattern no code
//! covers ([`CompressionError::UnknownCode`]).

use std::fmt;
use std::io;
#[cfg(feature = "client")]
use std::io::{Read, Write};
#[cfg(feature = "client")]
use std::ops::{Deref, DerefMut};

/// Server message id of the compression greeting and of a later table change.
pub const COMPRESSION_INFO: u8 = 0xAF;
/// `0xAF` mode that carries a custom code-length table.
pub const CUSTOM_TABLE_MODE: u8 = 0x81;
/// Frame length of `0xAF 0x81`: `mode + 1`.
pub const CUSTOM_TABLE_FRAME_LEN: usize = CUSTOM_TABLE_MODE as usize + 1;
/// The longest code length the builder accepts.
pub const MAX_CODE_LENGTH: u8 = 15;
/// The client's inflate buffer: a frame whose packets need more is dropped.
pub const CLIENT_INFLATE_LIMIT: usize = 1976;
/// The server's deflate buffer.
pub const SERVER_DEFLATE_LIMIT: usize = 1032;
/// The largest frame `total` the two-byte prefix can carry.
pub const MAX_FRAME_TOTAL: usize = 0xFFF;
/// The largest frame `total` with a one-byte prefix.
pub const SHORT_FRAME_MAX: usize = 0xEF;

/// The 1.14d default code lengths (the code lengths of blacha/diablo2's table). Kraft sum 1; lengths 1, 4, 6, 7,
/// 8, 9, 10 and 11.
#[rustfmt::skip]
pub const DEFAULT_CODE_LENGTHS: [u8; 256] = [
    1, 4, 6, 7, 7, 6, 7, 7, 7, 8, 7, 8, 8, 7, 9, 8, // 0x00
    8, 8, 7, 6, 6, 7, 8, 8, 8, 9, 9, 10, 10, 8, 7, 8, // 0x10
    8, 10, 10, 10, 10, 9, 10, 10, 9, 10, 10, 10, 10, 10, 10, 11, // 0x20
    9, 9, 10, 10, 10, 10, 10, 10, 10, 10, 10, 9, 10, 10, 10, 10, // 0x30
    9, 10, 10, 9, 10, 9, 10, 10, 10, 10, 10, 10, 9, 9, 10, 11, // 0x40
    9, 8, 9, 10, 11, 9, 9, 10, 9, 10, 10, 10, 11, 10, 10, 10, // 0x50
    10, 10, 9, 9, 9, 10, 10, 7, 7, 7, 10, 9, 8, 7, 10, 10, // 0x60
    10, 11, 10, 10, 10, 10, 10, 10, 10, 10, 10, 11, 10, 10, 10, 10, // 0x70
    7, 10, 10, 10, 11, 11, 11, 11, 11, 10, 10, 11, 11, 11, 11, 10, // 0x80
    9, 11, 11, 10, 11, 9, 9, 9, 10, 11, 11, 11, 11, 11, 11, 11, // 0x90
    10, 11, 10, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, // 0xA0
    10, 11, 11, 11, 11, 11, 11, 11, 10, 11, 11, 11, 11, 11, 11, 11, // 0xB0
    10, 11, 10, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 10, 11, // 0xC0
    11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, 11, // 0xD0
    10, 11, 10, 11, 11, 11, 11, 11, 10, 11, 11, 11, 11, 11, 11, 11, // 0xE0
    10, 11, 11, 11, 11, 11, 11, 11, 10, 11, 11, 11, 11, 11, 11, 6, // 0xF0
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompressionError {
    /// The output buffer is full (client: the frame is dropped).
    OutputFull,
    /// A bit pattern no code of the table covers (only possible with an incomplete custom table).
    UnknownCode,
    /// A frame prefix whose `total` is smaller than the prefix itself.
    BadFrameLength,
    /// A payload too large for a two-byte prefix.
    FrameTooLarge,
}

impl fmt::Display for CompressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OutputFull => "D2GS compression output buffer full",
            Self::UnknownCode => "D2GS compressed payload has a bit pattern no code covers",
            Self::BadFrameLength => "D2GS compressed frame length is smaller than its prefix",
            Self::FrameTooLarge => "D2GS compressed payload too large for a frame",
        })
    }
}

impl std::error::Error for CompressionError {}

impl From<CompressionError> for io::Error {
    fn from(error: CompressionError) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, error)
    }
}

#[cfg(feature = "client")]
const LOOKUP_BITS: u32 = MAX_CODE_LENGTH as u32;

/// One prefix code built from 256 code lengths (module rules).
#[derive(Clone)]
pub struct Codebook {
    lengths: [u8; 256],
    codes: [u16; 256],
    /// Indexed by the next 15 bits: `symbol | length << 8`, 0 where no code matches.
    #[cfg(feature = "client")]
    lookup: Box<[u16]>,
}

impl fmt::Debug for Codebook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Codebook").field("lengths", &&self.lengths[..]).finish_non_exhaustive()
    }
}

impl Default for Codebook {
    fn default() -> Self {
        Self::from_lengths(&DEFAULT_CODE_LENGTHS).expect("the default code lengths are valid")
    }
}

impl PartialEq for Codebook {
    fn eq(&self, other: &Self) -> bool {
        self.lengths == other.lengths
    }
}

impl Eq for Codebook {}

impl Codebook {
    /// The builder: `None` (the caller keeps its previous table) when a length is 0 or above 15.
    pub fn from_lengths(lengths: &[u8; 256]) -> Option<Self> {
        if lengths.iter().any(|&length| length == 0 || length > MAX_CODE_LENGTH) {
            return None;
        }
        let mut order = Vec::with_capacity(256);
        for length in (1..=MAX_CODE_LENGTH).rev() {
            order.extend((0..=255u8).filter(|&symbol| lengths[usize::from(symbol)] == length));
        }
        // The client's builder keeps each code in one byte; for fewer than 256 codes of one length (every table but
        // "all 256 symbols one length", where the last step is unused) that equals the full-width value.
        let mut codes = [0u16; 256];
        for pair in order.windows(2) {
            let (previous, symbol) = (usize::from(pair[0]), usize::from(pair[1]));
            let shift = lengths[previous] - lengths[symbol];
            codes[symbol] = u16::from(((u32::from(codes[previous]) + 1) >> shift) as u8);
        }
        #[cfg(feature = "client")]
        let mut lookup = vec![0u16; 1 << LOOKUP_BITS].into_boxed_slice();
        #[cfg(feature = "client")]
        for &symbol in order.iter().rev() {
            let length = u32::from(lengths[usize::from(symbol)]);
            let start = usize::from(codes[usize::from(symbol)]) << (LOOKUP_BITS - length);
            let entry = u16::from(symbol) | (length as u16) << 8;
            if let Some(range) = lookup.get_mut(start..start + (1 << (LOOKUP_BITS - length))) {
                range.fill(entry);
            }
        }
        Some(Self {
            lengths: *lengths,
            codes,
            #[cfg(feature = "client")]
            lookup,
        })
    }

    pub fn lengths(&self) -> &[u8; 256] {
        &self.lengths
    }

    /// The code of `symbol`: `(bits, length)`, the bits right-aligned.
    pub fn code(&self, symbol: u8) -> (u16, u8) {
        (self.codes[usize::from(symbol)], self.lengths[usize::from(symbol)])
    }

    /// The decompressor: decode `payload` (no frame prefix) into at most `limit` bytes. It stops when the next code
    /// is longer than the bits left, so the zero padding of the last byte is ignored.
    #[cfg(feature = "client")]
    pub fn inflate(&self, payload: &[u8], limit: usize) -> Result<Vec<u8>, CompressionError> {
        let mut output = Vec::new();
        let mut window = 0u32;
        let mut free = 32u32;
        let mut next = 0;
        loop {
            while free >= 8 && next < payload.len() {
                window |= u32::from(payload[next]) << (free - 8);
                free -= 8;
                next += 1;
            }
            let valid = 32 - free;
            let entry = self.lookup[(window >> (32 - LOOKUP_BITS)) as usize];
            if entry == 0 {
                if next == payload.len() && valid < 8 {
                    break;
                }
                return Err(CompressionError::UnknownCode);
            }
            let length = u32::from(entry >> 8);
            if length > valid {
                break;
            }
            if output.len() >= limit {
                return Err(CompressionError::OutputFull);
            }
            output.push(entry as u8);
            window <<= length;
            free += length;
        }
        Ok(output)
    }

    /// The compressor: code `packets` into at most `limit` bytes, the last byte zero-padded.
    #[cfg(feature = "server")]
    pub fn deflate(&self, packets: &[u8], limit: usize) -> Result<Vec<u8>, CompressionError> {
        let mut output = Vec::new();
        let mut bits = 0u32;
        let mut count = 0u32;
        for &symbol in packets {
            let (code, length) = self.code(symbol);
            bits = bits << length | u32::from(code);
            count += u32::from(length);
            while count >= 8 {
                count -= 8;
                if output.len() >= limit {
                    return Err(CompressionError::OutputFull);
                }
                output.push((bits >> count) as u8);
            }
            bits &= (1 << count) - 1;
        }
        if count > 0 {
            if output.len() >= limit {
                return Err(CompressionError::OutputFull);
            }
            output.push((bits << (8 - count)) as u8);
        }
        Ok(output)
    }

    /// One compressed frame (prefix and payload) holding `packets`.
    #[cfg(feature = "server")]
    pub fn deflate_frame(&self, packets: &[u8]) -> Result<Vec<u8>, CompressionError> {
        let payload = self.deflate(packets, SERVER_DEFLATE_LIMIT)?;
        let mut frame = frame_prefix(payload.len())?;
        frame.extend_from_slice(&payload);
        Ok(frame)
    }
}

/// The size prefix of a frame with `payload` bytes.
#[cfg(feature = "server")]
pub fn frame_prefix(payload: usize) -> Result<Vec<u8>, CompressionError> {
    if payload + 1 <= SHORT_FRAME_MAX {
        return Ok(vec![(payload + 1) as u8]);
    }
    let total = payload + 2;
    if total > MAX_FRAME_TOTAL {
        return Err(CompressionError::FrameTooLarge);
    }
    Ok(vec![0xF0 | (total >> 8) as u8, total as u8])
}

/// The client's frame sizer: `(prefix, total)` once two bytes are buffered, `None` before.
pub fn frame_size(data: &[u8]) -> Result<Option<(usize, usize)>, CompressionError> {
    let [first, second, ..] = *data else { return Ok(None) };
    let total = if first >= 0xF0 { usize::from(first & 0x0F) << 8 | usize::from(second) } else { usize::from(first) };
    let prefix = 1 + usize::from(total > SHORT_FRAME_MAX);
    if total < prefix {
        return Err(CompressionError::BadFrameLength);
    }
    Ok(Some((prefix, total)))
}

/// The frame length of a `0xAF` message from its first two bytes: `mode + 1` when the mode is nonzero, else 2.
pub fn compression_info_len(mode: u8) -> usize {
    if mode == 0 { 2 } else { usize::from(mode) + 1 }
}

/// The code lengths of a `0xAF 0x81` frame (the nibbles start at the mode byte); `None` for another frame.
pub fn custom_lengths(frame: &[u8]) -> Option<[u8; 256]> {
    if frame.len() < CUSTOM_TABLE_FRAME_LEN || frame[0] != COMPRESSION_INFO || frame[1] != CUSTOM_TABLE_MODE {
        return None;
    }
    let mut lengths = [0u8; 256];
    for i in 0..128 {
        lengths[2 * i] = (frame[i + 1] & 0x0F) + 1;
        lengths[2 * i + 1] = (frame[i + 1] >> 4) + 1;
    }
    Some(lengths)
}

/// The `0xAF 0x81` frame of `lengths` (server side; the last byte is unused and 0). `None` unless symbol 0 has length
/// 2, symbol 1 length 9 (the mode byte's nibbles) and every length is 1 to 15.
#[cfg(feature = "server")]
pub fn custom_table_frame(lengths: &[u8; 256]) -> Option<Vec<u8>> {
    if lengths[0] != 2 || lengths[1] != 9 || lengths.iter().any(|&l| l == 0 || l > MAX_CODE_LENGTH) {
        return None;
    }
    let mut frame = vec![COMPRESSION_INFO, CUSTOM_TABLE_MODE];
    frame.extend((1..128).map(|i| (lengths[2 * i] - 1) | (lengths[2 * i + 1] - 1) << 4));
    frame.push(0);
    Some(frame)
}

/// Server bytes as the client reads them: raw until the first nonzero `0xAF`, then frame by frame inflated. Frames
/// are inflated one at a time when the reader runs dry, so a table change the reader applies
/// ([`Self::apply_compression_info`]) takes effect from the next frame, as in the client. Writes pass through.
#[cfg(feature = "client")]
#[derive(Debug)]
pub struct Inbound<S> {
    inner: S,
    book: Codebook,
    compressed: bool,
    pending: Vec<u8>,
    inflated: Vec<u8>,
    position: usize,
    frames: usize,
    dropped: usize,
}

#[cfg(feature = "client")]
impl<S> Inbound<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            book: Codebook::default(),
            compressed: false,
            pending: Vec::new(),
            inflated: Vec::new(),
            position: 0,
            frames: 0,
            dropped: 0,
        }
    }

    pub fn is_compressed(&self) -> bool {
        self.compressed
    }

    pub fn codebook(&self) -> &Codebook {
        &self.book
    }

    /// Compressed frames read so far.
    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Frames dropped because their packets exceed the client's inflate buffer.
    pub fn dropped_frames(&self) -> usize {
        self.dropped
    }

    pub fn get_ref(&self) -> &S {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }

    /// Handle one complete `0xAF` message the reader has framed: a `0x81` table replaces the code (a refused table
    /// keeps the previous one); a nonzero mode read before compression is on turns it on, and `unread` (bytes the
    /// reader buffered after the message, which are compressed) moves back into the frame input. Returns whether a
    /// new table was taken.
    pub fn apply_compression_info(&mut self, frame: &[u8], unread: &mut Vec<u8>) -> bool {
        if frame.len() < 2 || frame[0] != COMPRESSION_INFO {
            return false;
        }
        let table = custom_lengths(frame).and_then(|lengths| Codebook::from_lengths(&lengths));
        let taken = table.is_some();
        if let Some(book) = table {
            self.book = book;
        }
        if !self.compressed && frame[1] != 0 {
            self.compressed = true;
            let mut input = std::mem::take(unread);
            input.append(&mut self.pending);
            self.pending = input;
        }
        taken
    }
}

#[cfg(feature = "client")]
impl<S: Read> Inbound<S> {
    /// Inflate the next buffered frame, if one is complete.
    fn inflate_pending(&mut self) -> io::Result<bool> {
        let Some((prefix, total)) = frame_size(&self.pending)? else { return Ok(false) };
        if self.pending.len() < total {
            return Ok(false);
        }
        self.frames += 1;
        match self.book.inflate(&self.pending[prefix..total], CLIENT_INFLATE_LIMIT) {
            Ok(packets) => {
                self.inflated = packets;
                self.position = 0;
            }
            Err(CompressionError::OutputFull) => self.dropped += 1,
            Err(error) => return Err(error.into()),
        }
        self.pending.drain(..total);
        Ok(true)
    }
}

#[cfg(feature = "client")]
impl<S: Read> Read for Inbound<S> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if !self.compressed {
            return self.inner.read(output);
        }
        loop {
            if self.position < self.inflated.len() {
                let count = output.len().min(self.inflated.len() - self.position);
                output[..count].copy_from_slice(&self.inflated[self.position..self.position + count]);
                self.position += count;
                return Ok(count);
            }
            if self.inflate_pending()? {
                continue;
            }
            let mut chunk = [0; 4096];
            let count = self.inner.read(&mut chunk)?;
            if count == 0 {
                return if self.pending.is_empty() {
                    Ok(0)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated D2GS compressed frame"))
                };
            }
            self.pending.extend_from_slice(&chunk[..count]);
        }
    }
}

#[cfg(feature = "client")]
impl<S: Write> Write for Inbound<S> {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.inner.write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(feature = "client")]
impl<S> Deref for Inbound<S> {
    type Target = S;
    fn deref(&self) -> &S {
        &self.inner
    }
}

#[cfg(feature = "client")]
impl<S> DerefMut for Inbound<S> {
    fn deref_mut(&mut self) -> &mut S {
        &mut self.inner
    }
}

/// A recorded server stream with its compressed part inflated (capture tools).
#[cfg(feature = "client")]
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct InflatedStream {
    /// The raw greeting, then every frame's packets.
    pub bytes: Vec<u8>,
    /// `(inflated offset, raw offset)` at the greeting and at each frame start.
    pub origins: Vec<(usize, usize)>,
    pub frames: usize,
    /// Frames dropped as the client drops them (inflate buffer full).
    pub dropped: usize,
    /// Raw bytes after the last complete frame.
    pub rest: usize,
}

#[cfg(feature = "client")]
impl InflatedStream {
    /// The raw offset of the frame that holds inflated byte `offset`.
    pub fn raw_offset(&self, offset: usize) -> usize {
        match self.origins.binary_search_by(|(o, _)| o.cmp(&offset)) {
            Ok(i) => self.origins[i].1,
            Err(0) => 0,
            Err(i) => self.origins[i - 1].1,
        }
    }
}

/// Inflate a recorded server stream that starts with the greeting. `None` when the greeting has mode 0 (the stream
/// is raw); a later `0xAF 0x81` changes the table from the next frame, as in the client.
#[cfg(feature = "client")]
pub fn inflate_server_stream(raw: &[u8]) -> Result<Option<InflatedStream>, CompressionError> {
    use crate::d2gs_messages::{s2c_frame_len, FrameLen};
    let [COMPRESSION_INFO, mode, ..] = *raw else { return Ok(None) };
    if mode == 0 {
        return Ok(None);
    }
    let greeting = compression_info_len(mode).min(raw.len());
    let mut book = custom_lengths(&raw[..greeting]).and_then(|l| Codebook::from_lengths(&l)).unwrap_or_default();
    let mut stream = InflatedStream { bytes: raw[..greeting].to_vec(), origins: vec![(0, 0)], ..Default::default() };
    let mut scan = greeting;
    let mut at = greeting;
    while let Some((prefix, total)) = frame_size(&raw[at..])? {
        if raw.len() - at < total {
            break;
        }
        stream.frames += 1;
        match book.inflate(&raw[at + prefix..at + total], CLIENT_INFLATE_LIMIT) {
            Ok(packets) => {
                stream.origins.push((stream.bytes.len(), at));
                stream.bytes.extend_from_slice(&packets);
            }
            Err(CompressionError::OutputFull) => stream.dropped += 1,
            Err(error) => return Err(error),
        }
        at += total;
        while let FrameLen::Complete(length) = s2c_frame_len(&stream.bytes[scan..]) {
            if length == 0 || scan + length > stream.bytes.len() {
                break;
            }
            let packet = &stream.bytes[scan..scan + length];
            if let Some(next) = custom_lengths(packet).and_then(|l| Codebook::from_lengths(&l)) {
                book = next;
            }
            scan += length;
        }
    }
    stream.rest = raw.len() - at;
    Ok(Some(stream))
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::*;

    /// blacha/diablo2 45c91b3b `packages/huffman/src/index.ts` `CompressionTable` (MIT, Copyright (c) 2021 Blayne
    /// Chard): per symbol `prefix << 24 | prefix_length << 16 | extra_length << 8 | extra_value`, the prefix
    /// left-aligned in 8 bits.
    #[rustfmt::skip]
    const BLACHA_TABLE: [u32; 256] = [
        0x80010000, 0x70040000, 0x5c060000, 0x3e070000, 0x40070000, 0x60060000, 0x42070000, 0x44070000,
        0x46070000, 0x30080000, 0x48070000, 0x31080000, 0x32080000, 0x4a070000, 0x23080100, 0x33080000,
        0x34080000, 0x35080000, 0x4c070000, 0x64060000, 0x68060000, 0x4e070000, 0x36080000, 0x37080000,
        0x38080000, 0x23080101, 0x24080100, 0x0d070306, 0x0d070307, 0x39080000, 0x50070000, 0x3a080000,
        0x3b080000, 0x0e080200, 0x0e080201, 0x0e080202, 0x0e080203, 0x24080101, 0x0f080200, 0x0f080201,
        0x25080100, 0x0f080202, 0x0f080203, 0x10080200, 0x10080201, 0x10080202, 0x10080203, 0x00080300,
        0x25080101, 0x26080100, 0x11080200, 0x11080201, 0x11080202, 0x11080203, 0x12080200, 0x12080201,
        0x12080202, 0x12080203, 0x13080200, 0x26080101, 0x13080201, 0x13080202, 0x13080203, 0x14080200,
        0x27080100, 0x14080201, 0x14080202, 0x27080101, 0x14080203, 0x28080100, 0x15080200, 0x15080201,
        0x15080202, 0x15080203, 0x16080200, 0x16080201, 0x28080101, 0x29080100, 0x16080202, 0x00080301,
        0x29080101, 0x3c080000, 0x2a080100, 0x16080203, 0x00080302, 0x2a080101, 0x2b080100, 0x17080200,
        0x2b080101, 0x17080201, 0x17080202, 0x17080203, 0x00080303, 0x18080200, 0x18080201, 0x18080202,
        0x18080203, 0x19080200, 0x2c080100, 0x2c080101, 0x2d080100, 0x19080201, 0x19080202, 0x52070000,
        0x54070000, 0x56070000, 0x19080203, 0x2d080101, 0x3d080000, 0x58070000, 0x1a080200, 0x1a080201,
        0x1a080202, 0x00080304, 0x1a080203, 0x1b080200, 0x1b080201, 0x1b080202, 0x1b080203, 0x1c080200,
        0x1c080201, 0x1c080202, 0x1c080203, 0x00080305, 0x1d080200, 0x1d080201, 0x1d080202, 0x1d080203,
        0x5a070000, 0x1e080200, 0x1e080201, 0x1e080202, 0x00080306, 0x00080307, 0x01080300, 0x01080301,
        0x01080302, 0x1e080203, 0x1f080200, 0x01080303, 0x01080304, 0x01080305, 0x01080306, 0x1f080201,
        0x2e080100, 0x01080307, 0x02080300, 0x1f080202, 0x02080301, 0x2e080101, 0x2f080100, 0x2f080101,
        0x1f080203, 0x02080302, 0x02080303, 0x02080304, 0x02080305, 0x02080306, 0x02080307, 0x03080300,
        0x20080200, 0x03080301, 0x20080201, 0x03080302, 0x03080303, 0x03080304, 0x03080305, 0x03080306,
        0x03080307, 0x04080300, 0x04080301, 0x04080302, 0x04080303, 0x04080304, 0x04080305, 0x04080306,
        0x20080202, 0x04080307, 0x05080300, 0x05080301, 0x05080302, 0x05080303, 0x05080304, 0x05080305,
        0x20080203, 0x05080306, 0x05080307, 0x06080300, 0x06080301, 0x06080302, 0x06080303, 0x06080304,
        0x21080200, 0x06080305, 0x21080201, 0x06080306, 0x06080307, 0x07080300, 0x07080301, 0x07080302,
        0x07080303, 0x07080304, 0x07080305, 0x07080306, 0x07080307, 0x08080300, 0x21080202, 0x08080301,
        0x08080302, 0x08080303, 0x08080304, 0x08080305, 0x08080306, 0x08080307, 0x09080300, 0x09080301,
        0x09080302, 0x09080303, 0x09080304, 0x09080305, 0x09080306, 0x09080307, 0x0a080300, 0x0a080301,
        0x21080203, 0x0a080302, 0x22080200, 0x0a080303, 0x0a080304, 0x0a080305, 0x0a080306, 0x0a080307,
        0x22080201, 0x0b080300, 0x0b080301, 0x0b080302, 0x0b080303, 0x0b080304, 0x0b080305, 0x0b080306,
        0x22080202, 0x0b080307, 0x0c080300, 0x0c080301, 0x0c080302, 0x0c080303, 0x0c080304, 0x0c080305,
        0x22080203, 0x0c080306, 0x0c080307, 0x0d080300, 0x0d080301, 0x0d080302, 0x0d080303, 0x6c060000,
    ];

    /// blacha/diablo2 45c91b3b `packages/huffman/src/__test__/huffman.test.ts`: one 431-byte frame (prefix `f1 af`).
    const BLACHA_FRAME: &[&str] = &[
            "f1af02c84383467df9ad6c6506e64765f0ac857324a04e763c10c3b815407468d734ad8cb04622048363e3c87e5d1b8f",
            "42a9083d981886944055006e689f9a56c65821110241b1f1e50a507d200a0430ee055006e686dcd2b632c82110240787",
            "c7942960082aad1edb02a81a3437e6920232c8a0e510747d702c840039c7bf3546b500ca5a42b41c9b210e40310e6018",
            "dc8c460c0312d560d41f00a72896ca2201482d0a00599239a11fa038e71202329c4ed10d87d702cc91cd091d01c73890",
            "1194e173b442d9f5c0b210e8d036f7e6b5b194534068120ac897489e138b43ca21742e8a00590878681bfbf35ad8ca15",
            "08c765f0ac85707a0584d1289c593e01ccc7a4c1805002a80373439e695b196980d1586f44ba4398e82c2d0b02801540",
            "d1a28e6920118cb1ac79421e9f5c0b210f8d0ebdf9ad6c65406ab43c07285716c022e9c84210d08c1084a19031051240",
            "623a02a8141a1df34ad8cb03a22048363e3c982707cd21270ac62055b02a4668d038e6880808ca8d0ad42249f5c0a919",
            "a340e79a2020232a3232d42249f5c0a919a340eb9a4808ca8cd96a1124fae0548cd1a077cd24046546a16a1124fae0",
    ];

    fn unhex(parts: &[&str]) -> Vec<u8> {
        let text: String = parts.concat();
        (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
    }

    /// A complete code a `0x81` frame can carry: symbol 0 length 2 and symbol 1 length 9 (the mode byte), 2..=4
    /// length 3, 5..=135 length 9, 136..=255 length 10 (Kraft sum 1).
    fn custom() -> [u8; 256] {
        let mut lengths = [0u8; 256];
        for (symbol, length) in lengths.iter_mut().enumerate() {
            *length = match symbol {
                0 => 2,
                1 => 9,
                2..=4 => 3,
                5..=135 => 9,
                _ => 10,
            };
        }
        lengths
    }

    fn kraft(lengths: &[u8; 256]) -> f64 {
        lengths.iter().map(|&l| 0.5f64.powi(i32::from(l))).sum()
    }

    #[test]
    fn the_default_code_is_blacha_s_table() {
        let book = Codebook::default();
        assert_eq!(kraft(&DEFAULT_CODE_LENGTHS), 1.0);
        for symbol in 0..=255u8 {
            let entry = BLACHA_TABLE[usize::from(symbol)];
            let (prefix, prefix_len, extra_len, extra) = (entry >> 24, entry >> 16 & 0xFF, entry >> 8 & 0xFF, entry & 0xFF);
            let bits = (prefix >> (8 - prefix_len)) << extra_len | extra;
            assert_eq!(book.code(symbol), (bits as u16, (prefix_len + extra_len) as u8), "symbol {symbol:#04x}");
        }
    }

    #[test]
    fn blacha_frames_inflate() {
        let book = Codebook::default();
        let small = [6, 122, 4, 100, 187, 188];
        assert_eq!(frame_size(&small).unwrap(), Some((1, 6)));
        assert_eq!(book.inflate(&small[1..], CLIENT_INFLATE_LIMIT).unwrap(), [1, 0, 4, 8, 48, 0, 1, 1, 0]);
        assert_eq!(book.deflate_frame(&[1, 0, 4, 8, 48, 0, 1, 1, 0]).unwrap(), small);

        let big = unhex(BLACHA_FRAME);
        assert_eq!(big.len(), 431);
        assert_eq!(frame_size(&big).unwrap(), Some((2, 431)));
        let packets = book.inflate(&big[2..], CLIENT_INFLATE_LIMIT).unwrap();
        assert_eq!((packets.len(), packets[0], packets[packets.len() - 1]), (509, 157, 2));
        assert_eq!(book.deflate_frame(&packets).unwrap(), big);
    }

    #[test]
    fn prefix_boundaries() {
        assert_eq!(frame_prefix(0).unwrap(), [1]);
        assert_eq!(frame_prefix(0xEE).unwrap(), [0xEF]);
        assert_eq!(frame_prefix(0xEF).unwrap(), [0xF0, 0xF1]);
        assert_eq!(frame_prefix(0xFFD).unwrap(), [0xFF, 0xFF]);
        assert_eq!(frame_prefix(0xFFE), Err(CompressionError::FrameTooLarge));
        assert_eq!(frame_size(&[0xEF]).unwrap(), None);
        assert_eq!(frame_size(&[0xEF, 0]).unwrap(), Some((1, 0xEF)));
        assert_eq!(frame_size(&[0xF0, 0xF1]).unwrap(), Some((2, 0xF1)));
        assert_eq!(frame_size(&[0xFF, 0xFF]).unwrap(), Some((2, 0xFFF)));
        // The prefix follows `total`, not the first byte: `f0 10` is a 16-byte frame with a one-byte prefix.
        assert_eq!(frame_size(&[0xF0, 0x10]).unwrap(), Some((1, 0x10)));
        assert_eq!(frame_size(&[0x00, 0x00]), Err(CompressionError::BadFrameLength));
        assert_eq!(frame_size(&[0xF0, 0x00]), Err(CompressionError::BadFrameLength));
        assert_eq!(frame_size(&[0x01, 0x00]).unwrap(), Some((1, 1)));
        assert_eq!(compression_info_len(0), 2);
        assert_eq!(compression_info_len(1), 2);
        assert_eq!(compression_info_len(CUSTOM_TABLE_MODE), 130);
    }

    #[test]
    fn padding_and_buffer_limits() {
        let book = Codebook::default();
        // Symbol 0 is the one-bit code `1`: 7 zero padding bits never form an 11-bit code.
        assert_eq!(book.code(0), (1, 1));
        assert_eq!(book.deflate(&[0], 8).unwrap(), [0x80]);
        assert_eq!(book.inflate(&[0x80], 8).unwrap(), [0]);
        assert_eq!(book.inflate(&[0xFF], 8).unwrap(), [0; 8]);
        assert_eq!(book.inflate(&[0xFF], 7), Err(CompressionError::OutputFull));
        assert_eq!(book.inflate(&[], 8).unwrap(), [0u8; 0]);
        assert_eq!(book.deflate(&[0xD0; 8], 8), Err(CompressionError::OutputFull));
        assert_eq!(book.deflate(&[0; 9], 1), Err(CompressionError::OutputFull));
        assert_eq!(book.deflate(&[0; 8], 1).unwrap(), [0xFF]);
    }

    #[test]
    fn custom_tables_follow_the_builder() {
        let lengths = custom();
        assert_eq!(kraft(&lengths), 1.0);
        let frame = custom_table_frame(&lengths).unwrap();
        assert_eq!((frame.len(), frame[0], frame[1], frame[129]), (130, 0xAF, 0x81, 0));
        assert_eq!(custom_lengths(&frame), Some(lengths));
        let book = Codebook::from_lengths(&lengths).unwrap();
        let packets: Vec<u8> = (0..=255).collect();
        let payload = book.deflate(&packets, SERVER_DEFLATE_LIMIT).unwrap();
        assert_eq!(book.inflate(&payload, CLIENT_INFLATE_LIMIT).unwrap(), packets);

        // Any `0x81` frame gives symbol 0 length 2 and symbol 1 length 9; a nibble 0xF (length 16) is refused.
        let mut refused = frame.clone();
        refused[2] = 0xF0;
        assert_eq!(custom_lengths(&refused).unwrap()[3], 16);
        assert!(Codebook::from_lengths(&custom_lengths(&refused).unwrap()).is_none());
        assert!(custom_table_frame(&DEFAULT_CODE_LENGTHS).is_none());
        let mut zero = DEFAULT_CODE_LENGTHS;
        zero[7] = 0;
        assert!(Codebook::from_lengths(&zero).is_none());
    }

    struct Chunks<'a> {
        data: &'a [u8],
        size: usize,
    }

    impl Read for Chunks<'_> {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            let count = self.size.min(output.len()).min(self.data.len());
            output[..count].copy_from_slice(&self.data[..count]);
            self.data = &self.data[count..];
            Ok(count)
        }
    }

    /// Greeting `0xAF 0x01`, a frame with two packets, a frame with a `0x81` table, then a frame coded with that
    /// table: the change applies from the next frame on.
    fn stream() -> (Vec<u8>, Vec<u8>) {
        let book = Codebook::default();
        let table = custom_table_frame(&custom()).unwrap();
        let next = Codebook::from_lengths(&custom()).unwrap();
        let first = [0x01, 2, 0x78, 0x56, 0x34, 0x12, 1, 0, 0x00, 0x02];
        let mut raw = vec![0xAF, 0x01];
        raw.extend(book.deflate_frame(&first).unwrap());
        raw.extend(book.deflate_frame(&table).unwrap());
        raw.extend(next.deflate_frame(&[0x04, 0x04]).unwrap());
        let packets = [&first[..], &table, &[0x04, 0x04]].concat();
        (raw, packets)
    }

    #[test]
    fn inbound_inflates_frame_by_frame_with_any_read_split() {
        let (raw, packets) = stream();
        for size in [1, 2, 3, 7, 64, 4096] {
            let mut inbound = Inbound::new(Chunks { data: &raw, size });
            let mut greeting = [0; 2];
            inbound.read_exact(&mut greeting).unwrap();
            assert!(!inbound.is_compressed());
            assert!(!inbound.apply_compression_info(&greeting, &mut Vec::new()));
            assert!(inbound.is_compressed());
            let mut first = [0; 10];
            inbound.read_exact(&mut first).unwrap();
            let mut table = vec![0; CUSTOM_TABLE_FRAME_LEN];
            inbound.read_exact(&mut table).unwrap();
            assert!(inbound.apply_compression_info(&table, &mut Vec::new()));
            let mut rest = Vec::new();
            inbound.read_to_end(&mut rest).unwrap();
            assert_eq!([&first[..], &table, &rest].concat(), packets, "read size {size}");
            assert_eq!((inbound.frames(), inbound.dropped_frames()), (3, 0));
        }
    }

    #[test]
    fn inbound_moves_bytes_read_ahead_in_raw_mode_into_the_frames() {
        let (raw, packets) = stream();
        let mut inbound = Inbound::new(Chunks { data: &raw, size: 4096 });
        let mut buffered = vec![0; 64];
        let count = inbound.read(&mut buffered).unwrap();
        buffered.truncate(count);
        let mut unread = buffered.split_off(2);
        inbound.apply_compression_info(&buffered, &mut unread);
        assert!(unread.is_empty());
        let mut first = [0; 10];
        inbound.read_exact(&mut first).unwrap();
        assert_eq!(first, packets[..10]);
    }

    #[test]
    fn inbound_drops_a_frame_larger_than_the_client_buffer() {
        let book = Codebook::default();
        let mut raw = vec![0xAF, 0x01];
        raw.extend(book.deflate_frame(&[0; CLIENT_INFLATE_LIMIT + 1]).unwrap());
        raw.extend(book.deflate_frame(&[0x04]).unwrap());
        let mut inbound = Inbound::new(Chunks { data: &raw, size: 4096 });
        let mut greeting = [0; 2];
        inbound.read_exact(&mut greeting).unwrap();
        inbound.apply_compression_info(&greeting, &mut Vec::new());
        let mut rest = Vec::new();
        inbound.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, [0x04]);
        assert_eq!((inbound.frames(), inbound.dropped_frames()), (2, 1));

        let mut truncated = Inbound::new(Chunks { data: &raw[..raw.len() - 1], size: 4096 });
        truncated.read_exact(&mut greeting).unwrap();
        truncated.apply_compression_info(&greeting, &mut Vec::new());
        assert_eq!(truncated.read_to_end(&mut Vec::new()).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn recorded_streams_inflate_with_raw_offsets() {
        let (raw, packets) = stream();
        let inflated = inflate_server_stream(&raw).unwrap().unwrap();
        assert_eq!(inflated.bytes, [&[0xAF, 0x01][..], &packets].concat());
        assert_eq!((inflated.frames, inflated.dropped, inflated.rest), (3, 0, 0));
        assert_eq!(inflated.raw_offset(0), 0);
        assert_eq!(inflated.raw_offset(2), 2);
        assert_eq!(inflated.raw_offset(12), inflated.origins[2].1);
        assert_eq!(inflate_server_stream(&[0xAF, 0x00, 0x01]).unwrap(), None);
        assert_eq!(inflate_server_stream(&raw[..raw.len() - 1]).unwrap().unwrap().rest, raw.len() - inflated.origins[3].1 - 1);
    }

    #[test]
    fn every_live_server_frame_round_trips() {
        let fixture = include_str!("../tests/fixtures/d2gs_live.txt");
        let book = Codebook::default();
        let mut frames = 0;
        for line in fixture.lines() {
            let Some(hex) = line.strip_prefix("s2c ") else { continue };
            let packet = unhex(&[hex.trim()]);
            let frame = book.deflate_frame(&packet).unwrap();
            let (prefix, total) = frame_size(&frame).unwrap().unwrap();
            assert_eq!(total, frame.len());
            assert_eq!(book.inflate(&frame[prefix..], CLIENT_INFLATE_LIMIT).unwrap(), packet, "{hex}");
            frames += 1;
        }
        assert!(frames > 100, "{frames} server frames");
    }
}
