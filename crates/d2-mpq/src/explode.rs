//! PKWARE Data Compression Library "explode" (the MPQ IMPLODE compression).
//!
//! A port of the public algorithm description in Mark Adler's `blast.c` (zlib `contrib/blast`, zlib licence):
//! a 2-byte header (literal mode, dictionary bits) followed by an LSB-first bit stream of literals and
//! length/distance pairs coded with fixed canonical Huffman tables.

const MAXBITS: usize = 13;

struct Huff {
    count: [i32; MAXBITS + 1],
    symbol: Vec<i32>,
}

fn construct(rep: &[u8]) -> Huff {
    let mut length = Vec::new();
    for &b in rep {
        let left = (b >> 4) as usize + 1;
        let len = (b & 15) as i32;
        length.extend(std::iter::repeat_n(len, left));
    }
    let mut count = [0i32; MAXBITS + 1];
    for &l in &length {
        count[l as usize] += 1;
    }
    let mut offs = [0i32; MAXBITS + 1];
    for len in 1..MAXBITS {
        offs[len + 1] = offs[len] + count[len];
    }
    let mut symbol = vec![0i32; length.len()];
    for (sym, &l) in length.iter().enumerate() {
        if l != 0 {
            symbol[offs[l as usize] as usize] = sym as i32;
            offs[l as usize] += 1;
        }
    }
    Huff { count, symbol }
}

const LITLEN: [u8; 98] = [
    11, 124, 8, 7, 28, 7, 188, 13, 76, 4, 10, 8, 12, 10, 12, 10, 8, 23, 8, 9, 7, 6, 7, 8, 7, 6, 55, 8, 23, 24, 12, 11,
    7, 9, 11, 12, 6, 7, 22, 5, 7, 24, 6, 11, 9, 6, 7, 22, 7, 11, 38, 7, 9, 8, 25, 11, 8, 11, 9, 12, 8, 12, 5, 38, 5,
    38, 5, 11, 7, 5, 6, 21, 6, 10, 53, 8, 7, 24, 10, 27, 44, 253, 253, 253, 252, 252, 252, 13, 12, 45, 12, 45, 12, 61,
    12, 45, 44, 173,
];
const LENLEN: [u8; 6] = [2, 35, 36, 53, 38, 23];
const DISTLEN: [u8; 7] = [2, 20, 53, 230, 247, 151, 248];
const BASE: [i32; 16] = [3, 2, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 40, 72, 136, 264];
const EXTRA: [u32; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];

struct State<'a> {
    src: &'a [u8],
    pos: usize,
    bitbuf: u32,
    bitcnt: u32,
}

impl State<'_> {
    fn bits(&mut self, need: u32) -> Result<i32, String> {
        while self.bitcnt < need {
            let b = *self.src.get(self.pos).ok_or("explode: input ends early")?;
            self.pos += 1;
            self.bitbuf |= (b as u32) << self.bitcnt;
            self.bitcnt += 8;
        }
        let v = self.bitbuf & ((1u32 << need) - 1);
        self.bitbuf >>= need;
        self.bitcnt -= need;
        Ok(v as i32)
    }

    fn decode(&mut self, h: &Huff) -> Result<i32, String> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..=MAXBITS {
            code |= self.bits(1)? ^ 1;
            let count = h.count[len];
            if code < first + count {
                return Ok(h.symbol[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("explode: bad code".into())
    }
}

/// Decompresses one imploded block. `expected` bounds the output (the MPQ sector size).
pub fn explode(src: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let litcode = construct(&LITLEN);
    let lencode = construct(&LENLEN);
    let distcode = construct(&DISTLEN);
    let mut s = State { src, pos: 0, bitbuf: 0, bitcnt: 0 };
    let lit = s.bits(8)?;
    if lit > 1 {
        return Err("explode: bad literal mode".into());
    }
    let dict = s.bits(8)?;
    if !(4..=6).contains(&dict) {
        return Err("explode: bad dictionary size".into());
    }
    let mut out: Vec<u8> = Vec::with_capacity(expected);
    loop {
        if s.bits(1)? != 0 {
            let symbol = s.decode(&lencode)? as usize;
            let len = BASE[symbol] + s.bits(EXTRA[symbol])?;
            if len == 519 {
                break;
            }
            let shift = if len == 2 { 2 } else { dict as u32 };
            let mut dist = s.decode(&distcode)? << shift;
            dist += s.bits(shift)?;
            dist += 1;
            let dist = dist as usize;
            if dist > out.len() {
                return Err("explode: distance too far back".into());
            }
            for _ in 0..len {
                let b = out[out.len() - dist];
                out.push(b);
            }
        } else {
            let sym = if lit != 0 { s.decode(&litcode)? } else { s.bits(8)? };
            out.push(sym as u8);
        }
        if out.len() > expected {
            return Err("explode: output exceeds the sector size".into());
        }
    }
    Ok(out)
}
