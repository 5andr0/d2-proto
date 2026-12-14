//! Synthetic inputs for the classic version checks: LCG bytes and hand-built PE32 images.
//! No game data. The retired vector script (bncs.py side, see `auth_vectors/README.md`) built
//! the same bytes; `pe_bytes_match_the_generator` pins both to the same SHA-1.

#![allow(dead_code)]

/// x = x * 1103515245 + 12345 (mod 2^32); byte = x >> 16.
pub fn lcg(seed: u32, n: usize) -> Vec<u8> {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) as u8
        })
        .collect()
}

fn align(v: usize, a: usize) -> usize {
    (v + a - 1) & !(a - 1)
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

enum Import {
    Name(&'static str),
    Ordinal(u32),
}

/// A PE32 image: `.text` with relocated dwords and a 16-bit relocation, `.rdata` with two
/// import descriptors (raw data longer than the virtual size, alignment padding), `.data`
/// (writable: lockdown hashes it as zeros) and `.reloc`. Section alignment 0x1000, file
/// alignment 0x200.
pub fn pe(seed: u32, dll: bool) -> Vec<u8> {
    let image_base: u32 = if dll { 0x1000_0000 } else { 0x40_0000 };
    let mut text = lcg(seed, 0x1000);
    let reloc_text: [(usize, u16); 6] = [(0x010, 3), (0x084, 3), (0x200, 3), (0x7F0, 3), (0x7F6, 2), (0xFF8, 3)];
    for &(off, kind) in &reloc_text {
        if kind == 3 {
            put32(&mut text, off, image_base + 0x1000 + ((off * 7) % 0xF00) as u32);
        } else {
            put16(&mut text, off, 0x1234);
        }
    }
    let rdata_va: u32 = 0x2000;
    let mut rdata = lcg(seed ^ 0x55, 0xA00);
    let dlls: [(&str, &[Import]); 2] = [
        ("KERNEL32.dll", &[Import::Name("GetTickCount"), Import::Name("Sleep"), Import::Name("ExitProcess")]),
        ("USER32.dll", &[Import::Name("MessageBoxA"), Import::Ordinal(0x8000_000F)]),
    ];
    let desc_off = 0x100;
    let mut cursor = 0x200;
    let mut descs = Vec::new();
    for (name, funcs) in dlls {
        let name_rva = rdata_va + cursor as u32;
        rdata[cursor..cursor + name.len()].copy_from_slice(name.as_bytes());
        rdata[cursor + name.len()] = 0;
        cursor = align(cursor + name.len() + 1, 4);
        let mut thunks = Vec::new();
        for f in funcs {
            match f {
                Import::Ordinal(v) => thunks.push(*v),
                Import::Name(f) => {
                    put16(&mut rdata, cursor, 7);
                    rdata[cursor + 2..cursor + 2 + f.len()].copy_from_slice(f.as_bytes());
                    rdata[cursor + 2 + f.len()] = 0;
                    thunks.push(rdata_va + cursor as u32);
                    cursor = align(cursor + 3 + f.len(), 2);
                }
            }
        }
        cursor = align(cursor, 4);
        thunks.push(0);
        let ilt = rdata_va + cursor as u32;
        for &t in &thunks {
            put32(&mut rdata, cursor, t);
            cursor += 4;
        }
        let iat = rdata_va + cursor as u32;
        for &t in &thunks {
            put32(&mut rdata, cursor, t);
            cursor += 4;
        }
        descs.push((ilt, name_rva, iat));
    }
    descs.push((0, 0, 0));
    for (i, (ilt, name_rva, iat)) in descs.iter().enumerate() {
        let at = desc_off + i * 0x14;
        for (j, v) in [*ilt, 0, 0, *name_rva, *iat].into_iter().enumerate() {
            put32(&mut rdata, at + 4 * j, v);
        }
    }
    let reloc_rdata: [(usize, u16); 1] = [(0x080, 3)];
    put32(&mut rdata, 0x080, image_base + 0x2010);
    assert!(cursor < 0x800);
    let data = lcg(seed ^ 0xAA, 0x200);
    let mut blocks = Vec::new();
    for (page, entries) in [(0x1000u32, &reloc_text[..]), (0x2000, &reloc_rdata[..])] {
        let mut words: Vec<u16> = entries.iter().map(|&(off, kind)| (kind << 12) | off as u16).collect();
        if words.len() % 2 == 1 {
            words.push(0);
        }
        blocks.extend_from_slice(&page.to_le_bytes());
        blocks.extend_from_slice(&(8 + 2 * words.len() as u32).to_le_bytes());
        for w in words {
            blocks.extend_from_slice(&w.to_le_bytes());
        }
    }
    let (reloc_va, reloc_vsize) = (0x4000u32, blocks.len() as u32);
    let mut reloc = blocks;
    reloc.resize(0x200, 0);

    let sections: [(&[u8; 8], u32, u32, &[u8], u32); 4] = [
        (b".text\0\0\0", 0x1000, 0x1000, &text, 0x6000_0020),
        (b".rdata\0\0", rdata_va, 0x900, &rdata, 0x4000_0040),
        (b".data\0\0\0", 0x3000, 0x300, &data, 0xC000_0040),
        (b".reloc\0\0", reloc_va, reloc_vsize, &reloc, 0x4200_0040),
    ];
    let mut h = vec![0u8; 0x400];
    h[0..2].copy_from_slice(b"MZ");
    put32(&mut h, 0x3C, 0x80);
    h[0x40..0x80].copy_from_slice(&lcg(seed ^ 0x11, 0x40));
    h[0x80..0x84].copy_from_slice(b"PE\0\0");
    put16(&mut h, 0x84, 0x14C);
    put16(&mut h, 0x86, sections.len() as u16);
    put32(&mut h, 0x88, 0x56D9_D1BF);
    put16(&mut h, 0x94, 0xE0);
    put16(&mut h, 0x96, if dll { 0x2102 } else { 0x0102 });
    let opt = 0x98;
    put16(&mut h, opt, 0x10B);
    h[opt + 2] = 6;
    for (i, v) in [0x1000u32, 0xC00, 0, 0x1000, 0x1000, 0x2000].into_iter().enumerate() {
        put32(&mut h, opt + 4 + 4 * i, v);
    }
    let o = opt + 28;
    put32(&mut h, o, image_base);
    put32(&mut h, o + 4, 0x1000);
    put32(&mut h, o + 8, 0x200);
    put16(&mut h, o + 12, 4);
    put16(&mut h, o + 20, 4);
    put32(&mut h, o + 28, 0x5000);
    put32(&mut h, o + 32, 0x400);
    put16(&mut h, o + 40, 2);
    for (i, v) in [0x10_0000u32, 0x1000, 0x10_0000, 0x1000, 0, 16].into_iter().enumerate() {
        put32(&mut h, o + 44 + 4 * i, v);
    }
    let dd = opt + 96;
    put32(&mut h, dd + 8, rdata_va + desc_off as u32);
    put32(&mut h, dd + 12, 0x14 * 3);
    put32(&mut h, dd + 40, reloc_va);
    put32(&mut h, dd + 44, reloc_vsize);
    let sh = opt + 0xE0;
    let mut raw = 0x400u32;
    let mut body = Vec::new();
    for (i, (name, va, vsize, content, chars)) in sections.iter().enumerate() {
        let at = sh + i * 40;
        h[at..at + 8].copy_from_slice(*name);
        put32(&mut h, at + 8, *vsize);
        put32(&mut h, at + 12, *va);
        put32(&mut h, at + 16, content.len() as u32);
        put32(&mut h, at + 20, raw);
        put32(&mut h, at + 36, *chars);
        raw += content.len() as u32;
        body.extend_from_slice(content);
    }
    h.extend_from_slice(&body);
    h
}

/// The four lockdown inputs: (game exe, storm dll, lockdown library, memory dump).
pub fn lockdown_inputs() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    (pe(0x1234, false), pe(0x2345, true), pe(0x3456, true), lcg(0x4567, 0x1234))
}

/// Writes the lockdown inputs under their generator names into `dir`.
pub fn write_lockdown_inputs(dir: &std::path::Path) {
    let (game, storm, library, memdump) = lockdown_inputs();
    std::fs::create_dir_all(dir).unwrap();
    for (name, bytes) in [
        ("synthetic-game.exe", game),
        ("synthetic-storm.dll", storm),
        ("lockdown-IX86-07.dll", library),
        ("synthetic-memdump.bin", memdump),
    ] {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}
