//! A bit buffer writer: least significant bit first, with a byte capacity.
//! An overflowing write sets `end` and moves to the end.

/// A bit buffer with a fixed byte capacity.
pub struct BitBuffer {
    bytes: Vec<u8>,
    capacity_bits: usize,
    pos: usize,
    bits_at_pos: usize,
    /// A write did not fit.
    pub end: bool,
}

impl BitBuffer {
    /// An empty buffer of `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self { bytes: vec![0; capacity], capacity_bits: capacity * 8, pos: 0, bits_at_pos: 0, end: false }
    }

    /// Writes the low `bits` bits of `value`; an overflowing write sets `end` and moves to the end.
    pub fn write(&mut self, value: u32, mut bits: usize) {
        if self.bits_at_pos + self.pos * 8 + bits > self.capacity_bits {
            self.end = true;
            self.pos = self.capacity_bits / 8;
            self.bits_at_pos = 0;
            return;
        }
        let mut value = value;
        if self.bits_at_pos == 0 {
            self.bytes[self.pos] = 0;
        }
        while bits > 0 {
            let step = (8 - self.bits_at_pos).min(bits);
            let mask = ((1u32 << step) - 1) as u8;
            self.bytes[self.pos] |= ((value as u8) & mask) << self.bits_at_pos;
            self.bits_at_pos += step;
            if self.bits_at_pos != 8 {
                break;
            }
            self.pos += 1;
            self.bits_at_pos = 0;
            if self.pos * 8 < self.capacity_bits {
                self.bytes[self.pos] = 0;
            }
            value >>= step;
            bits -= step;
        }
    }

    /// The written bytes, up to the write position (a partial last byte counts).
    pub fn finish(mut self) -> Vec<u8> {
        let size = if self.bits_at_pos != 0 { self.pos + 1 } else { self.pos };
        self.bytes.truncate(size);
        self.bytes
    }
}
