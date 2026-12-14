//! Vectors for `auth::cdkey` and `auth::revision`, in `tests/support/key_revision/`:
//! - `cdkey.tsv`: 288 synthetic keys (283 valid), each with product, public and private value
//!   and the key hashes for five token pairs (1,415 hashes);
//! - `crev.tsv` and `crev-files.tsv`: 320 version-check cases over seven synthetic files and
//!   the local Diablo II 1.14d `Game.exe`. For `IX86ver#.mpq` the end-of-file rule is
//!   unresolved and the vectors carry both candidates: the module drops the partial kilobyte,
//!   and the other candidate (padding) must equal the `ver-IX86` reading of the same files.
//!
//! The `Game.exe` cases, its exe version and its exe information run only when
//! `D2_SERVER_TEST_DATA` names a folder holding the 1.14d `Game.exe` with the SHA-256 below;
//! otherwise they are reported as skipped.

#[path = "support/synthetic.rs"]
#[allow(dead_code)]
mod synthetic;

use d2_bnet::auth::cdkey::{self, Private};
use d2_bnet::auth::revision::{self, Archive, Reading};
use d2_bnet::hash::base64_decode;
use std::path::{Path, PathBuf};

const CDKEY: &str = include_str!("support/key_revision/cdkey.tsv");
const CREV: &str = include_str!("support/key_revision/crev.tsv");
const CREV_FILES: &str = include_str!("support/key_revision/crev-files.tsv");

/// The first four token pairs of every key case; the fifth is in the table.
const TOKEN_PAIRS: [(u32, u32); 4] = [(0, 0), (0x1234_5678, 0x9ABC_DEF0), (0xE566_78A5, 0x1234_ABCD), (0xFFFF_FFFF, 0xFFFF_FFFF)];

/// The 1.14d `Game.exe` of the vectors.
const GAME_EXE_SHA256: &str = "631066c1649c4ea9ffe48bf97e24c00bca1f7a6759c21150f1a79982589adaaf";
const GAME_EXE_VERSION: u32 = 0x010E_0300;
const GAME_EXE_INFO: &str = "Game.exe 05/31/16 19:02:24 3618792";
/// The last-write time of the synthetic files and of that `Game.exe`: 2016-05-31 19:02:24 UTC.
const MODIFIED_UNIX: u64 = 1_464_721_344;

fn rows(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| l.split('\t').collect())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn cdkey_vectors() {
    let (mut cases, mut valid, mut hashes) = (0, 0, 0);
    let mut failures = Vec::new();
    for row in rows(CDKEY) {
        let [key, ok, product, public, private, fifth, expected_hashes, note] = row[..] else { panic!("bad row {row:?}") };
        cases += 1;
        let decoded = cdkey::decode(key);
        if ok == "0" {
            if decoded.is_some() {
                failures.push(format!("{key} ({note}) decodes but must be refused"));
            }
            continue;
        }
        valid += 1;
        let Some(d) = decoded else {
            failures.push(format!("{key} ({note}) does not decode"));
            continue;
        };
        let got_private = match d.private {
            Private::Short(v) => v.to_string(),
            Private::Long(b) => hex(&b),
        };
        let got = (d.length as usize, d.product.to_string(), d.public.to_string(), got_private);
        let want = (key.len(), product.to_string(), public.to_string(), private.to_string());
        if got != want {
            failures.push(format!("{key} ({note}): {got:?} != {want:?}"));
        }
        let (client, server) = fifth.split_once(':').unwrap();
        let pairs = TOKEN_PAIRS.into_iter().chain([(client.parse().unwrap(), server.parse().unwrap())]);
        for ((client, server), want) in pairs.zip(expected_hashes.split(',')) {
            hashes += 1;
            let got = hex(&d.hash(client, server));
            if got != want {
                failures.push(format!("{key} hash for {client:#x}/{server:#x}: {got} != {want}"));
            }
        }
        // Dashed, spaced and lower-case forms decode to the same key.
        let grouped: String = key.to_lowercase().chars().enumerate().flat_map(|(i, c)| (i > 0 && i % 5 == 0).then_some(if i % 10 == 0 { ' ' } else { '-' }).into_iter().chain([c])).collect();
        if cdkey::decode(&grouped) != Some(d) {
            failures.push(format!("{grouped} does not decode like {key}"));
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert_eq!((cases, valid, hashes), (288, 283, 1415));
}

#[test]
fn cdkey_policy() {
    let valid16 = "27FPK9KKFCNDC7T9";
    let valid26 = "9MJJWMM7D84Z697T6JV426VX6N";
    assert!(cdkey::decode(valid16).is_some() && cdkey::decode(valid26).is_some());
    // Two worked examples.
    let d = cdkey::decode(valid16).unwrap();
    assert_eq!((d.length, d.product, d.public, d.private), (16, 0x06, 0x12_3456, Private::Short(0x89AB_CDEF)));
    let d = cdkey::decode(valid26).unwrap();
    assert_eq!((d.length, d.product, d.public), (26, 0x18, 0x0A_BCDE));
    assert_eq!(d.private, Private::Long([0x0a, 0x09, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]));
    // Lengths other than 13, 16 and 26, other separators, characters outside the alphabet.
    for bad in ["", "27FPK9KKFCNDC7T", "27FPK9KKFCNDC7T92", "27FPK9KKFCNDC7T9_", "27FPK9KKFCNDC7T.9", "27FPK9KKFCNDC7TO", "27FPK9KKFCNDC7Y9", "9MJJWMM7D84Z697T6JV426VX6O", "9MJJWMM7D84Z697T6JV426VX61", "9MJJWMM7D84Z697T6JV426VX6Ä"] {
        assert_eq!(cdkey::decode(bad), None, "{bad}");
    }
    // A pair worth 512 or more ("ZZ" = 575) cannot be a key.
    assert_eq!(cdkey::decode("ZZFPK9KKFCNDC7T9"), None);
}

/// The synthetic files written to a temporary folder with their last-write time.
struct Files {
    dir: PathBuf,
}

impl Files {
    fn write(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("d2-bnet-key-revision-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(MODIFIED_UNIX);
        for row in rows(CREV_FILES) {
            let [name, data] = row[..] else { panic!("bad row {row:?}") };
            let path = dir.join(name);
            std::fs::write(&path, base64_decode(data.as_bytes()).unwrap()).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        }
        Files { dir }
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The local 1.14d `Game.exe`, when `D2_SERVER_TEST_DATA` holds the one of the vectors.
fn game_exe() -> Option<PathBuf> {
    let Some(dir) = std::env::var_os("D2_SERVER_TEST_DATA").filter(|v| !v.is_empty()) else {
        eprintln!("skipped: the Game.exe cases (D2_SERVER_TEST_DATA is not set)");
        return None;
    };
    let path = ["Game.exe", "game.exe"].iter().map(|n| Path::new(&dir).join(n)).find(|p| p.is_file());
    let Some(path) = path else {
        eprintln!("skipped: the Game.exe cases (no Game.exe in D2_SERVER_TEST_DATA)");
        return None;
    };
    let digest = hex(&sha256(&std::fs::read(&path).unwrap()));
    if digest != GAME_EXE_SHA256 {
        eprintln!("skipped: the Game.exe cases ({} has SHA-256 {digest}, not the 1.14d one)", path.display());
        return None;
    }
    Some(path)
}

#[test]
fn check_revision_vectors() {
    let files = Files::write("crev");
    let game = game_exe();
    let (mut ver_ix86, mut ix86ver, mut skipped) = (0, 0, 0);
    let mut failures = Vec::new();
    for row in rows(CREV) {
        let [formula, archive, names, expected, pad, drop] = row[..] else { panic!("bad row {row:?}") };
        let paths: Vec<PathBuf> = match names {
            "Game.exe" => match &game {
                Some(p) => vec![p.clone()],
                None => {
                    skipped += 1;
                    continue;
                }
            },
            _ => names.split(',').map(|n| files.dir.join(n)).collect(),
        };
        let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let got = revision::check_revision(archive, formula, &refs).unwrap();
        let Some(Archive::Formula { number, reading }) = Archive::parse(archive) else { panic!("{archive}") };
        match reading {
            Reading::VerIx86 => {
                ver_ix86 += 1;
                if got.to_string() != expected {
                    failures.push(format!("{archive} {names} {formula}: {got} != {expected}"));
                }
            }
            Reading::Ix86Ver => {
                ix86ver += 1;
                // The chosen candidate: the partial last kilobyte is dropped.
                if got.to_string() != drop {
                    failures.push(format!("{archive} {names} {formula}: {got} != drop candidate {drop}"));
                }
                // The other candidate is the padded reading of the same archive number.
                let data: Vec<Vec<u8>> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();
                let slices: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
                let parsed = revision::Formula::parse(formula).unwrap();
                let padded = revision::checksum(&parsed, number, Reading::VerIx86, &slices).unwrap();
                if padded.to_string() != pad {
                    failures.push(format!("{archive} {names} {formula}: padded {padded} != pad candidate {pad}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{} failures:\n{}", failures.len(), failures.join("\n"));
    assert_eq!(ver_ix86 + ix86ver + skipped, 320);
    assert_eq!(skipped, if game.is_some() { 0 } else { 80 });
}

#[test]
fn exe_info_and_version() {
    let files = Files::write("info");
    for (name, size) in [("f4.bin", 4), ("f1024.bin", 1024), ("f10003.bin", 10003)] {
        assert_eq!(revision::exe_info_of(&files.dir.join(name)).unwrap(), format!("{name} 05/31/16 19:02:24 {size}"));
    }
    assert_eq!(revision::exe_info("Game.exe", MODIFIED_UNIX as i64, 3_618_792), GAME_EXE_INFO);
    // ProductVersion, not FileVersion, in a synthetic image with a version resource.
    let image = pe_with_version([1, 14, 3, 71], [1, 14, 3, 0], false);
    assert_eq!(revision::exe_version(&image), Some(GAME_EXE_VERSION));
    let image = pe_with_version([9, 9, 9, 9], [2, 3, 4, 5], true);
    assert_eq!(revision::exe_version(&image), Some(0x0203_0405));
    // The lockdown test images carry no version resource.
    assert_eq!(revision::exe_version(&synthetic::pe(0x1234, false)), None);
    assert_eq!(revision::exe_version(b"MZ"), None);
    if let Some(game) = game_exe() {
        assert_eq!(revision::exe_version(&std::fs::read(&game).unwrap()), Some(GAME_EXE_VERSION));
        let info = revision::exe_info_of(&game).unwrap();
        assert!(info.starts_with("Game.exe ") && info.ends_with(" 3618792"), "{info}");
        let modified = std::fs::metadata(&game).unwrap().modified().unwrap();
        if modified == std::time::UNIX_EPOCH + std::time::Duration::from_secs(MODIFIED_UNIX) {
            assert_eq!(info, GAME_EXE_INFO);
        } else {
            eprintln!("note: {} has another last-write time than the vectors' install: {info}", game.display());
        }
    }
}

/// A minimal PE32 (or PE32+) image with one `.rsrc` section holding a version resource.
fn pe_with_version(file: [u16; 4], product: [u16; 4], plus: bool) -> Vec<u8> {
    fn put16(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    const RSRC_RVA: u32 = 0x1000;
    const RAW: usize = 0x400;
    let mut b = vec![0u8; RAW + 0x200];
    b[0..2].copy_from_slice(b"MZ");
    put32(&mut b, 0x3C, 0x40);
    b[0x40..0x44].copy_from_slice(b"PE\0\0");
    let coff = 0x44;
    put16(&mut b, coff, if plus { 0x8664 } else { 0x14C });
    put16(&mut b, coff + 2, 1);
    let optional_size = if plus { 240 } else { 224 };
    put16(&mut b, coff + 16, optional_size as u16);
    let optional = coff + 20;
    put16(&mut b, optional, if plus { 0x20B } else { 0x10B });
    let directories = optional + if plus { 112 } else { 96 };
    put32(&mut b, directories - 4, 16);
    put32(&mut b, directories + 16, RSRC_RVA);
    put32(&mut b, directories + 20, 0x200);
    let section = optional + optional_size;
    b[section..section + 5].copy_from_slice(b".rsrc");
    put32(&mut b, section + 8, 0x200);
    put32(&mut b, section + 12, RSRC_RVA);
    put32(&mut b, section + 16, 0x200);
    put32(&mut b, section + 20, RAW as u32);
    // Type directory -> name directory -> language directory -> data entry.
    let r = RAW;
    put16(&mut b, r + 14, 1);
    put32(&mut b, r + 16, 16);
    put32(&mut b, r + 20, 0x8000_0018);
    put16(&mut b, r + 0x18 + 14, 1);
    put32(&mut b, r + 0x18 + 16, 1);
    put32(&mut b, r + 0x18 + 20, 0x8000_0030);
    put16(&mut b, r + 0x30 + 14, 1);
    put32(&mut b, r + 0x30 + 16, 0x409);
    put32(&mut b, r + 0x30 + 20, 0x48);
    let info = 0x58;
    put32(&mut b, r + 0x48, RSRC_RVA + info as u32);
    put32(&mut b, r + 0x48 + 4, 92);
    // VS_VERSIONINFO header, the key in UTF-16 and the fixed block at offset 40.
    let v = r + info;
    put16(&mut b, v, 92);
    put16(&mut b, v + 2, 52);
    for (i, c) in "VS_VERSION_INFO".encode_utf16().enumerate() {
        put16(&mut b, v + 6 + 2 * i, c);
    }
    let fixed = v + 40;
    put32(&mut b, fixed, 0xFEEF_04BD);
    put32(&mut b, fixed + 4, 0x0001_0000);
    put32(&mut b, fixed + 8, (u32::from(file[0]) << 16) | u32::from(file[1]));
    put32(&mut b, fixed + 12, (u32::from(file[2]) << 16) | u32::from(file[3]));
    put32(&mut b, fixed + 16, (u32::from(product[0]) << 16) | u32::from(product[1]));
    put32(&mut b, fixed + 20, (u32::from(product[2]) << 16) | u32::from(product[3]));
    b
}

/// SHA-256 (FIPS 180-4), to identify the local `Game.exe`.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be,
        0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa,
        0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85,
        0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f,
        0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (chunk, word) in out.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[test]
fn sha256_sample() {
    assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}
