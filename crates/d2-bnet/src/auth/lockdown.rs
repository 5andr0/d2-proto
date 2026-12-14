//! The lockdown version check (`lockdown-IX86-##.mpq`, StarCraft and Warcraft II; Diablo II
//! never received it).
//!
//! The value string from SID_AUTH_INFO is shuffled into 16 bytes and XORed into two 64-byte
//! pads ('6' and '\\', an HMAC-like construction). The lockdown SHA-1 then hashes, in order:
//! - the first pad;
//! - the lockdown library and each game file as a loaded image: the headers, then every
//!   section with relocated dwords replaced by `value ^ seed`, the import thunks replaced by
//!   the import lookup table and every import descriptor hashed as loaded;
//! - the video memory dump file as is;
//! - the dwords 1 and 0.
//!
//! A second hash over the second pad and the first digest gives the checksum (its first
//! dword) and the exe information (the other 16 bytes, shuffled into a byte string).
//!
//! Lockdown SHA-1 is SHA-1 over little-endian words with a little-endian bit length.
//!
//! Sources: a port of bncs.py `bncs/crev/lockdown.py` and `bncs/hashing/bsha.py`
//! (open-source client library, MIT, Copyright (c) 2018 Davnit, commit e5de8dd), including
//! its quirks: the value string and digest shuffles, the heap of relocations and imports,
//! the section walk, the padding and the lockdown SHA-1. The library seeds are bncs.py's
//! `SEEDS`. The PE readers reproduce what bncs.py gets from pefile (open-source PE parser,
//! MIT, Copyright (c) 2004-2024 Ero Carrera): `SectionStructure.get_data`, `contains_rva`
//! and `PE.get_data`. References: BNETDocs document 47 "CheckRevision" and Skywing's "An
//! Objective Analysis of the Lockdown Protection System for Battle.net" (public
//! documentation). Test vectors: `tests/bnet_auth.rs`, from bncs.py on synthetic PE files.
//!
//! Faithful quirks:
//! - section bytes past the raw data are not hashed (bncs.py reads them through pefile);
//! - the alignment padding of a section is hashed only up to the next relocation entry
//!   past the section end;
//! - the lockdown SHA-1 adds no padding block when the input is a whole number of 64-byte
//!   blocks (bsha.py pads only a partly filled block).

use crate::hash::{H0, rounds};
use std::path::Path;

/// The seed per library number (bncs.py `SEEDS`).
pub const SEEDS: [u32; 20] = [
    0xA1F3055A, 0x5657124C, 0x1780AB47, 0x80B3A410, 0xAF2179EA, 0x0837B808, 0x6F2516C6, 0xE3178148, 0x0FCF90B6, 0xF2F09516,
    0x378D8D8C, 0x07F8E083, 0xB0EE9741, 0x7923C9AF, 0xCA11A05E, 0xD723C016, 0xFD545590, 0xFB600C2E, 0x684C8785, 0x58BEDE0B,
];

/// Streaming lockdown SHA-1.
#[derive(Clone)]
pub struct LockdownSha1 {
    state: [u32; 5],
    block: [u8; 64],
    fill: usize,
    length: u64,
}

impl Default for LockdownSha1 {
    fn default() -> Self {
        Self { state: H0, block: [0; 64], fill: 0, length: 0 }
    }
}

fn transform(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (i, c) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    rounds(state, &w);
}

impl LockdownSha1 {
    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let n = data.len().min(64 - self.fill);
            self.block[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill == 64 {
                transform(&mut self.state, &self.block);
                self.length += 64;
                self.fill = 0;
            }
        }
    }

    pub fn zeros(&mut self, mut count: usize) {
        let zero = [0u8; 4096];
        while count > 0 {
            let n = count.min(zero.len());
            self.update(&zero[..n]);
            count -= n;
        }
    }

    pub fn digest(&self) -> [u8; 20] {
        let mut state = self.state;
        if self.fill > 0 {
            let mut block = self.block;
            let pos = self.fill;
            if pos > 55 {
                block[pos] = 0x80;
                block[pos + 1..].fill(0);
                transform(&mut state, &block);
                block.fill(0);
            } else {
                block[pos] = 0x80;
                block[pos + 1..].fill(0);
            }
            block[56..].copy_from_slice(&((self.length + self.fill as u64) * 8).to_le_bytes());
            transform(&mut state, &block);
        }
        let mut out = [0u8; 20];
        for (c, v) in out.chunks_exact_mut(4).zip(state) {
            c.copy_from_slice(&v.to_le_bytes());
        }
        out
    }
}

/// The value string shuffle (bncs.py `shuffle_seed`).
pub fn shuffle_value_string(value: &[u8]) -> Option<[u8; 16]> {
    let mut buf = [0u8; 16];
    let mut pos = 0usize;
    for &c in value.iter().rev() {
        let mut shifter: i64 = 0;
        for slot in buf.iter_mut().take(pos) {
            let b = i64::from(*slot);
            *slot = ((-b + shifter) & 0xFF) as u8;
            shifter = ((((b << 8) - b) + shifter) >> 8) & 0xFF;
        }
        if shifter > 0 {
            *buf.get_mut(pos)? = shifter as u8;
            pos += 1;
        }
        let mut adder = i64::from(c) - 1;
        let mut i = 0;
        while i < pos && adder > 0 {
            buf[i] = ((i64::from(buf[i]) + adder) & 0xFF) as u8;
            adder = i64::from(i64::from(buf[i]) < adder);
            i += 1;
        }
        if adder > 0 {
            *buf.get_mut(pos)? = adder as u8;
            pos += 1;
        }
    }
    Some(buf)
}

/// The digest shuffle into the exe information bytes (bncs.py `shuffle_digest`).
pub fn shuffle_digest(digest: &[u8; 16]) -> Vec<u8> {
    let mut d = *digest;
    let mut out = Vec::new();
    let mut x = 16usize;
    while x > 0 {
        while x > 0 && d[x - 1] == 0 {
            x -= 1;
        }
        if x > 0 {
            let mut w1: i64 = 0;
            for y in (0..x).rev() {
                let s1 = (w1 << 8) + i64::from(d[y]);
                let t = (s1 >> 8) + (s1 & 0xFF);
                let mut s2 = ((t >> 8) + (t & 0xFF)) & 0xFFFF;
                s2 = ((s2 & 0xFF00) | (((s2 + 1) & 0xFF) - i64::from(s2 & 0xFF != 0xFF))) & 0xFFFF;
                let r = (s1 - s2) & 0xFF;
                w1 = s2;
                d[y] = ((-r) & 0xFF) as u8;
            }
            out.push(((w1 + 1) & 0xFF) as u8);
        }
    }
    out
}

struct Section {
    virtual_size: u32,
    virtual_address: u32,
    raw_size: u32,
    raw_pointer: u32,
    characteristics: u32,
}

struct Pe<'a> {
    data: &'a [u8],
    file_alignment: u32,
    section_alignment: u32,
    size_of_headers: u32,
    import: (u32, u32),
    reloc: (u32, u32),
    sections: Vec<Section>,
    header_len: usize,
    /// Import thunk width: 4 for PE32, 8 for PE32+.
    thunk: u32,
}

fn u16_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
}
fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Pe<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        let nt = u32_at(data, 0x3C)? as usize;
        (data.get(nt..nt + 4)? == b"PE\0\0").then_some(())?;
        let file = nt + 4;
        let count = u16_at(data, file + 2)? as usize;
        let opt_size = u16_at(data, file + 16)? as usize;
        let opt = file + 20;
        let (dirs, thunk) = match u16_at(data, opt)? {
            0x10B => (opt + 96, 4),
            0x20B => (opt + 112, 8),
            _ => return None,
        };
        let dir = |i: usize| -> Option<(u32, u32)> { Some((u32_at(data, dirs + i * 8)?, u32_at(data, dirs + i * 8 + 4)?)) };
        let mut sections = Vec::with_capacity(count);
        let table = opt + opt_size;
        for i in 0..count {
            let s = table + i * 40;
            sections.push(Section {
                virtual_size: u32_at(data, s + 8)?,
                virtual_address: u32_at(data, s + 12)?,
                raw_size: u32_at(data, s + 16)?,
                raw_pointer: u32_at(data, s + 20)?,
                characteristics: u32_at(data, s + 36)?,
            });
        }
        let table_end = table + count * 40;
        let lowest = sections.iter().filter(|s| s.raw_pointer > 0).map(|s| (s.raw_pointer & !0x1FF) as usize).min();
        let header_len = match lowest {
            Some(low) if low >= table_end => low,
            _ => table_end,
        }
        .min(data.len());
        Some(Self {
            data,
            file_alignment: u32_at(data, opt + 36)?,
            section_alignment: u32_at(data, opt + 32)?,
            size_of_headers: u32_at(data, opt + 60)?,
            import: dir(1)?,
            reloc: dir(5)?,
            sections,
            header_len,
            thunk,
        })
    }

    /// pefile `SectionStructure.get_data`.
    fn section_data(&self, s: &Section, rva: u32, len: usize) -> &'a [u8] {
        let base = (s.raw_pointer & !0x1FF) as i64;
        let start = i64::from(rva) - i64::from(s.virtual_address) + base;
        let end = (start + len as i64).min(i64::from(s.raw_pointer) + i64::from(s.raw_size)).min(self.data.len() as i64);
        if start < 0 || start >= end {
            return &[];
        }
        &self.data[start as usize..end as usize]
    }

    /// pefile `SectionStructure.contains_rva`.
    fn contains(&self, i: usize, rva: u32) -> bool {
        let s = &self.sections[i];
        let start = s.virtual_address;
        let mut size = if (self.data.len() as i64) - i64::from(s.raw_pointer & !0x1FF) < i64::from(s.raw_size) {
            s.virtual_size
        } else {
            s.raw_size.max(s.virtual_size)
        };
        if let Some(next) = self.sections.get(i + 1).map(|n| n.virtual_address)
            && next > start
            && start.wrapping_add(size) > next
        {
            size = next - start;
        }
        start <= rva && u64::from(rva) < u64::from(start) + u64::from(size)
    }

    /// pefile `PE.get_data`.
    fn rva_data(&self, rva: u32, len: usize) -> &'a [u8] {
        if let Some(i) = (0..self.sections.len()).find(|&i| self.contains(i, rva)) {
            return self.section_data(&self.sections[i], rva, len);
        }
        let from = rva as usize;
        let limit = if from < self.header_len { self.header_len } else { self.data.len() };
        if from >= limit {
            return &[];
        }
        &self.data[from..(from + len).min(limit)]
    }

    fn dword(&self, rva: u32) -> Option<u32> {
        let d = self.rva_data(rva, 4);
        (d.len() == 4).then(|| u32::from_le_bytes([d[0], d[1], d[2], d[3]]))
    }
}

/// One heap entry: address, size, kind (0 import thunks, 1 import descriptor, 2 relocation)
/// and the kind's argument (lookup table address, or relocation type).
type Entry = [u32; 4];

fn build_heap(pe: &Pe<'_>) -> Result<Vec<Entry>, String> {
    let mut heap = Vec::new();
    let (reloc, reloc_size) = pe.reloc;
    if reloc != 0 && reloc_size != 0 {
        let mut at = reloc;
        let end = reloc + reloc_size;
        while at < end {
            let (Some(page), Some(block)) = (pe.dword(at), pe.dword(at + 4)) else { break };
            if block < 8 {
                break;
            }
            for k in 0..(block - 8) / 2 {
                let d = pe.rva_data(at + 8 + k * 2, 2);
                let &[lo, hi] = d else { break };
                let word = u32::from(u16::from_le_bytes([lo, hi]));
                let kind = word >> 12;
                if kind == 0 {
                    continue;
                }
                let size = match kind {
                    0x0A => 8,
                    3 => 4,
                    2 => 2,
                    _ => return Err(format!("unknown PE relocation type {kind}")),
                };
                heap.push([page + (word & 0xFFF), size, 2, kind]);
            }
            at += block;
        }
    }
    let (import, import_size) = pe.import;
    if import != 0 && import_size != 0 {
        let mut desc = import;
        let mut address = import;
        loop {
            let d = pe.rva_data(desc, 20);
            if d.len() < 20 || d.iter().all(|&b| b == 0) {
                break;
            }
            let original = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            let first = u32::from_le_bytes([d[16], d[17], d[18], d[19]]);
            let table = if original != 0 { original } else { first };
            let mut count = 0u32;
            while pe.rva_data(table + count * pe.thunk, pe.thunk as usize).iter().any(|&b| b != 0) {
                count += 1;
            }
            heap.push([first, count * 4 + 4, 0, original]);
            heap.push([address, 0x14, 1, 0]);
            address += 0x14;
            desc += 20;
        }
    }
    heap.sort_by_key(|e| e[0]);
    Ok(heap)
}

fn hash2(ctx: &mut LockdownSha1, pe: &Pe<'_>, e: &Entry, pointer: u32, seed: u32) {
    match (e[2], e[3]) {
        (0, 0) => ctx.zeros(e[1] as usize),
        (0, table) => ctx.update(pe.rva_data(table, e[1] as usize)),
        (1, _) if pointer == 0 => ctx.zeros(0x14),
        (1, _) => ctx.update(pe.rva_data(pointer, 0x14)),
        (2, 3) => {
            let value = if pointer == 0 { 0 } else { pe.dword(pointer).unwrap_or(0) ^ seed };
            ctx.update(&value.to_le_bytes());
        }
        _ => {}
    }
}

fn hash_image(ctx: &mut LockdownSha1, data: &[u8], seed: u32) -> Result<(), String> {
    let pe = Pe::parse(data).ok_or("not a PE image")?;
    let fa = pe.file_alignment.max(1);
    let header = (pe.size_of_headers + fa - 1) & !(fa - 1);
    ctx.update(pe.rva_data(0, header as usize));
    let heap = build_heap(&pe)?;
    let sa = pe.section_alignment.max(1);
    for s in &pe.sections {
        let size = i64::from(s.virtual_size);
        let va = i64::from(s.virtual_address);
        let padding = (((s.virtual_size + sa - 1) & !(sa - 1)) as i64) - size;
        if s.characteristics & 0x8000_0000 != 0 {
            ctx.zeros((padding + size) as usize);
            continue;
        }
        let mut index = heap.iter().take_while(|e| i64::from(e[0]) < va).count();
        let mut ptr = va;
        while ptr - va < size {
            let mut length = va - ptr + size;
            if let Some(e) = heap.get(index) {
                let s = i64::from(e[0]);
                if s > 0 && s - ptr < length {
                    length = s - ptr;
                }
            }
            if length > 0 {
                ctx.update(pe.section_data(s, ptr as u32, length as usize));
                ptr += length;
            } else {
                let e = heap[index];
                hash2(ctx, &pe, &e, ptr as u32, seed);
                ptr += i64::from(e[1]);
                index += 1;
            }
        }
        if padding > 0 {
            let mut count = padding;
            if let Some(e) = heap.get(index) {
                let s = i64::from(e[0]) - size - va;
                if s > 0 && s < count {
                    count = s;
                }
            }
            ctx.zeros(count as usize);
        }
    }
    Ok(())
}

/// The library seed for a lockdown archive or library name (`lockdown-IX86-05.dll` → 5).
pub fn seed_for(library_name: &str) -> Option<u32> {
    let number = library_name.split('-').nth(2)?.get(..2)?;
    SEEDS.get(number.parse::<usize>().ok()?).copied()
}

/// The lockdown answer: (checksum, exe information bytes).
pub fn check_revision_data(value_string: &[u8], seed: u32, library: &[u8], files: &[&[u8]], memdump: &[u8]) -> Result<(u32, Vec<u8>), String> {
    let encoded = shuffle_value_string(value_string).ok_or("the lockdown value string is too long")?;
    let mut pad1 = [b'6'; 64];
    let mut pad2 = [b'\\'; 64];
    for i in 0..16 {
        pad1[i] ^= encoded[i];
        pad2[i] ^= encoded[i];
    }
    let mut ctx = LockdownSha1::default();
    ctx.update(&pad1);
    hash_image(&mut ctx, library, seed)?;
    for f in files {
        hash_image(&mut ctx, f, seed)?;
    }
    ctx.update(memdump);
    ctx.update(&1u32.to_le_bytes());
    ctx.update(&0u32.to_le_bytes());
    let first = ctx.digest();
    let mut ctx = LockdownSha1::default();
    ctx.update(&pad2);
    ctx.update(&first);
    let second = ctx.digest();
    let checksum = u32::from_le_bytes([second[0], second[1], second[2], second[3]]);
    let tail: [u8; 16] = second[4..].try_into().unwrap_or([0; 16]);
    Ok((checksum, shuffle_digest(&tail)))
}

/// The lockdown answer from files: the library (`lockdown-IX86-##.dll`), the game files in
/// order and the video memory dump.
pub fn check_revision(value_string: &[u8], library: &Path, files: &[&Path], memdump: &Path) -> Result<(u32, Vec<u8>), String> {
    let name = library.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let seed = seed_for(name).ok_or_else(|| format!("{name} is not a lockdown library name"))?;
    let read = |p: &Path| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
    let lib = read(library)?;
    let data = files.iter().map(|p| read(p)).collect::<Result<Vec<_>, _>>()?;
    let slices: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
    check_revision_data(value_string, seed, &lib, &slices, &read(memdump)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockdown_sha1_sample() {
        // bncs.py bsha.py sample value.
        let mut ctx = LockdownSha1::default();
        ctx.update(b"The quick brown fox jumps over the lazy dog");
        let hex: String = ctx.digest().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a868fb6c0d95c48d037e9f08ce6e4200fd435fa4");
    }

    #[test]
    fn library_seed() {
        assert_eq!(seed_for("lockdown-IX86-05.dll"), Some(0x0837B808));
        assert_eq!(seed_for("lockdown-IX86-19.mpq"), Some(0x58BEDE0B));
        assert_eq!(seed_for("ver-IX86-1.mpq"), None);
    }
}
