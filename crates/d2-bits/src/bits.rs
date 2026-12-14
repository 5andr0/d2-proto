//! LSB-first bit streams, as the classic engine packs its bit fields.

pub struct BitReader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }

    pub fn read(&mut self, n: u32) -> Result<u32, String> {
        if n > u32::BITS {
            return Err(format!("cannot read {n} bits into a 32-bit value"));
        }
        let mut v: u64 = 0;
        for i in 0..n as usize {
            let p = self.pos + i;
            let byte = *self.data.get(p / 8).ok_or_else(|| format!("bit stream ends at bit {p}"))?;
            v |= (((byte >> (p % 8)) & 1) as u64) << i;
        }
        self.pos += n as usize;
        Ok(v as u32)
    }

    pub fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    pub fn byte_pos(&self) -> usize {
        self.pos.div_ceil(8)
    }
}

#[derive(Default)]
pub struct BitWriter {
    pub bytes: Vec<u8>,
    pub pos: usize,
}

impl BitWriter {
    pub fn new() -> Self {
        BitWriter::default()
    }

    pub fn write(&mut self, v: u32, n: u32) {
        for i in 0..n as usize {
            let p = self.pos + i;
            if p / 8 >= self.bytes.len() {
                self.bytes.push(0);
            }
            if (v as u64 >> i) & 1 != 0 {
                self.bytes[p / 8] |= 1 << (p % 8);
            }
        }
        self.pos += n as usize;
    }

    pub fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
        while self.bytes.len() < self.pos / 8 {
            self.bytes.push(0);
        }
    }

    pub fn into_bytes(mut self) -> Vec<u8> {
        self.align();
        self.bytes
    }
}
