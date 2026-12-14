//! Minimal read-only MoPaQ (format version 0/1) reader for the classic game archives.
//!
//! Public format documentation: the StormLib MPQ format notes (Ladislav Zezula) and the community MPQ format
//! page (public documentation). Supports the hash and block tables, table and file encryption (with the fix-key
//! flag), sector offset tables, single-unit files, PKWARE implode and zlib sectors.

use std::fs;
use std::io::Read;
use std::path::Path;

const FLAG_IMPLODE: u32 = 0x0000_0100;
const FLAG_COMPRESS: u32 = 0x0000_0200;
const FLAG_ENCRYPTED: u32 = 0x0001_0000;
const FLAG_FIX_KEY: u32 = 0x0002_0000;
const FLAG_SINGLE_UNIT: u32 = 0x0100_0000;
const FLAG_SECTOR_CRC: u32 = 0x0400_0000;
const FLAG_EXISTS: u32 = 0x8000_0000;

fn crypt_table() -> &'static [u32; 0x500] {
    use std::sync::OnceLock;
    static T: OnceLock<[u32; 0x500]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 0x500];
        let mut seed: u32 = 0x0010_0001;
        for i in 0..0x100 {
            let mut idx = i;
            for _ in 0..5 {
                seed = (seed.wrapping_mul(125) + 3) % 0x2A_AAAB;
                let t1 = (seed & 0xFFFF) << 16;
                seed = (seed.wrapping_mul(125) + 3) % 0x2A_AAAB;
                let t2 = seed & 0xFFFF;
                t[idx] = t1 | t2;
                idx += 0x100;
            }
        }
        t
    })
}

pub fn hash_string(name: &str, kind: u32) -> u32 {
    let t = crypt_table();
    let (mut s1, mut s2): (u32, u32) = (0x7FED_7FED, 0xEEEE_EEEE);
    for &c in name.as_bytes() {
        let c = if c == b'/' { b'\\' } else { c.to_ascii_uppercase() } as u32;
        s1 = t[(kind * 0x100 + c) as usize] ^ s1.wrapping_add(s2);
        s2 = c.wrapping_add(s1).wrapping_add(s2).wrapping_add(s2 << 5).wrapping_add(3);
    }
    s1
}

fn decrypt(data: &mut [u32], mut key: u32) {
    let t = crypt_table();
    let mut s2: u32 = 0xEEEE_EEEE;
    for v in data.iter_mut() {
        s2 = s2.wrapping_add(t[0x400 + (key & 0xFF) as usize]);
        let ch = *v ^ key.wrapping_add(s2);
        key = ((!key << 0x15).wrapping_add(0x1111_1111)) | (key >> 0x0B);
        s2 = ch.wrapping_add(s2).wrapping_add(s2 << 5).wrapping_add(3);
        *v = ch;
    }
}

fn decrypt_bytes(data: &mut [u8], key: u32) {
    let n = data.len() / 4;
    let mut words: Vec<u32> = (0..n).map(|i| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())).collect();
    decrypt(&mut words, key);
    for (i, w) in words.iter().enumerate() {
        data[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
}

struct HashEntry {
    a: u32,
    b: u32,
    locale: u16,
    block: u32,
}

struct BlockEntry {
    offset: u32,
    csize: u32,
    fsize: u32,
    flags: u32,
}

pub struct Archive {
    pub name: String,
    data: Vec<u8>,
    base: usize,
    sector_size: usize,
    hashes: Vec<HashEntry>,
    blocks: Vec<BlockEntry>,
}

fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}

impl Archive {
    pub fn open(path: &Path) -> Result<Archive, String> {
        let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut base = None;
        let mut o = 0;
        while o + 32 <= data.len() {
            if &data[o..o + 4] == b"MPQ\x1A" {
                base = Some(o);
                break;
            }
            o += 512;
        }
        let base = base.ok_or_else(|| format!("{}: no MPQ header", path.display()))?;
        let h = &data[base..];
        let sector_shift = u16::from_le_bytes([h[14], h[15]]);
        let hash_off = u32_at(h, 16) as usize;
        let block_off = u32_at(h, 20) as usize;
        let hash_n = u32_at(h, 24) as usize;
        let block_n = u32_at(h, 28) as usize;
        let read_table = |off: usize, n: usize, key: &str| -> Result<Vec<u32>, String> {
            let start = base + off;
            let end = start + n * 16;
            if end > data.len() {
                return Err(format!("{}: table outside the file", path.display()));
            }
            let mut words: Vec<u32> = (0..n * 4).map(|i| u32_at(&data, start + i * 4)).collect();
            decrypt(&mut words, hash_string(key, 3));
            Ok(words)
        };
        let hw = read_table(hash_off, hash_n, "(hash table)")?;
        let bw = read_table(block_off, block_n, "(block table)")?;
        let hashes = (0..hash_n)
            .map(|i| HashEntry { a: hw[i * 4], b: hw[i * 4 + 1], locale: (hw[i * 4 + 2] & 0xFFFF) as u16, block: hw[i * 4 + 3] })
            .collect();
        let blocks = (0..block_n)
            .map(|i| BlockEntry { offset: bw[i * 4], csize: bw[i * 4 + 1], fsize: bw[i * 4 + 2], flags: bw[i * 4 + 3] })
            .collect();
        Ok(Archive {
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            data,
            base,
            sector_size: 512usize << sector_shift,
            hashes,
            blocks,
        })
    }

    fn find(&self, name: &str) -> Option<&BlockEntry> {
        if self.hashes.is_empty() {
            return None;
        }
        let n = self.hashes.len();
        let start = hash_string(name, 0) as usize & (n - 1);
        let (a, b) = (hash_string(name, 1), hash_string(name, 2));
        let mut best: Option<&BlockEntry> = None;
        for k in 0..n {
            let e = &self.hashes[(start + k) & (n - 1)];
            if e.block == 0xFFFF_FFFF {
                break;
            }
            if e.a == a && e.b == b && e.block != 0xFFFF_FFFE {
                if let Some(blk) = self.blocks.get(e.block as usize) {
                    if blk.flags & FLAG_EXISTS != 0 && (best.is_none() || e.locale == 0) {
                        best = Some(blk);
                    }
                }
            }
        }
        best
    }

    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let Some(blk) = self.find(name) else { return Ok(None) };
        let start = self.base + blk.offset as usize;
        let raw = self.data.get(start..start + blk.csize as usize).ok_or_else(|| format!("{name}: block outside archive"))?;
        let fsize = blk.fsize as usize;
        let mut key = 0;
        if blk.flags & FLAG_ENCRYPTED != 0 {
            let base_name = name.rsplit(['\\', '/']).next().unwrap_or(name);
            key = hash_string(base_name, 3);
            if blk.flags & FLAG_FIX_KEY != 0 {
                key = key.wrapping_add(blk.offset) ^ blk.fsize;
            }
        }
        let compressed = blk.flags & (FLAG_IMPLODE | FLAG_COMPRESS) != 0;
        if blk.flags & FLAG_SINGLE_UNIT != 0 || !compressed {
            if !compressed && blk.flags & FLAG_SINGLE_UNIT == 0 {
                // Uncompressed multi-sector file: sectors are only encrypted.
                let mut out = raw.to_vec();
                if key != 0 {
                    for (i, chunk) in out.chunks_mut(self.sector_size).enumerate() {
                        decrypt_bytes(chunk, key.wrapping_add(i as u32));
                    }
                }
                out.truncate(fsize);
                return Ok(Some(out));
            }
            let mut buf = raw.to_vec();
            if key != 0 {
                decrypt_bytes(&mut buf, key);
            }
            return Ok(Some(self.decompress(&buf, fsize, blk.flags, name)?));
        }
        let nsec = fsize.div_ceil(self.sector_size);
        let ntab = nsec + 1 + usize::from(blk.flags & FLAG_SECTOR_CRC != 0);
        let mut tab_bytes = raw.get(..ntab * 4).ok_or_else(|| format!("{name}: short sector table"))?.to_vec();
        if key != 0 {
            decrypt_bytes(&mut tab_bytes, key.wrapping_sub(1));
        }
        let tab: Vec<usize> = (0..ntab).map(|i| u32_at(&tab_bytes, i * 4) as usize).collect();
        let mut out = Vec::with_capacity(fsize);
        for i in 0..nsec {
            let (s, e) = (tab[i], tab[i + 1]);
            let mut sec = raw.get(s..e).ok_or_else(|| format!("{name}: sector {i} outside the block"))?.to_vec();
            if key != 0 {
                decrypt_bytes(&mut sec, key.wrapping_add(i as u32));
            }
            let want = (fsize - i * self.sector_size).min(self.sector_size);
            out.extend(self.decompress(&sec, want, blk.flags, name)?);
        }
        if out.len() != fsize {
            return Err(format!("{name}: decompressed {} bytes, expected {fsize}", out.len()));
        }
        Ok(Some(out))
    }

    fn decompress(&self, sec: &[u8], want: usize, flags: u32, name: &str) -> Result<Vec<u8>, String> {
        if sec.len() >= want {
            return Ok(sec[..want].to_vec());
        }
        if flags & FLAG_IMPLODE != 0 {
            return crate::explode::explode(sec, want).map_err(|e| format!("{name}: {e}"));
        }
        let mask = sec[0];
        let body = &sec[1..];
        match mask {
            0x08 => crate::explode::explode(body, want).map_err(|e| format!("{name}: {e}")),
            0x02 => {
                let mut out = Vec::with_capacity(want);
                flate2::read::ZlibDecoder::new(body).read_to_end(&mut out).map_err(|e| format!("{name}: zlib: {e}"))?;
                Ok(out)
            }
            m => Err(format!("{name}: unsupported compression mask 0x{m:02x}")),
        }
    }
}

/// The classic archives in load priority order (patch first).
pub struct ArchiveSet {
    pub archives: Vec<Archive>,
}

impl ArchiveSet {
    /// Opens the archives of a game directory, accepting both the Windows (`Patch_D2.mpq`, `d2exp.mpq`,
    /// `d2data.mpq`) and the macOS (`Diablo II Patch`, `Diablo II Expansion Data`, `Diablo II Game Data`) names.
    pub fn open_dir(dir: &Path) -> Result<ArchiveSet, String> {
        let groups: [&[&str]; 3] = [
            &["Patch_D2.mpq", "patch_d2.mpq", "Diablo II Patch"],
            &["d2exp.mpq", "Diablo II Expansion Data"],
            &["d2data.mpq", "Diablo II Game Data"],
        ];
        let mut archives = Vec::new();
        for g in groups {
            if let Some(p) = g.iter().map(|n| dir.join(n)).find(|p| p.is_file()) {
                archives.push(Archive::open(&p)?);
            }
        }
        if archives.is_empty() {
            return Err(format!("{}: no classic game archives found", dir.display()));
        }
        Ok(ArchiveSet { archives })
    }

    pub fn read(&self, name: &str) -> Result<Option<(String, Vec<u8>)>, String> {
        for a in &self.archives {
            if let Some(d) = a.read(name)? {
                return Ok(Some((a.name.clone(), d)));
            }
        }
        Ok(None)
    }
}
