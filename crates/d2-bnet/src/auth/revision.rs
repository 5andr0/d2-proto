//! The classic A/B/C version check (`IX86ver#.mpq`, `ver-IX86-#.mpq`), the exe version and the
//! exe information string of SID_REPORTVERSION and SID_AUTH_CHECK.
//!
//! The server sends an archive name and a formula such as
//! `A=5 B=10 C=15 4 A=A+S B=B-C C=C+A A=A-B`: start values for the registers A, B and C (in any
//! order, missing ones 0), a count, and the operations. Only the listed operations run; the
//! count is read and ignored (servers send a count that does not match the list). Each
//! operation sets A, B or C from two of A, B, C and S with `+`, `-`, `*`, `/` or `^` (XOR) on
//! wrapping 32-bit unsigned values.
//!
//! The digit in the archive name selects a seed from [`SEEDS`] that is XORed into A. Then
//! every little-endian dword S of each game file in turn runs the operations once, and the
//! checksum is the final C. Diablo II 1.14d hashes `Game.exe` alone.
//!
//! The end of a file that is not a whole number of kilobytes depends on the archive:
//! - `ver-IX86-#.mpq` pads the last kilobyte with the bytes 0xFF, 0xFE, 0xFD, … (wrapping
//!   from 0x00 to 0xFF);
//! - `IX86ver#.mpq`: **unresolved.** The two candidates are to pad like `ver-IX86` or to drop
//!   the partial last kilobyte. This module drops it ([`Reading::Ix86Ver`]); the tests record
//!   that the other candidate is the `ver-IX86` reading of the same files. Diablo II 1.14d
//!   never receives an `IX86ver` archive.
//!
//! Division by zero yields 0.
//!
//! The exe version packs the four parts of the version resource's product version
//! (major, minor, build, revision) into one byte each, highest first. The exe information is
//! `"<file name> MM/DD/YY hh:mm:ss <size>"` with the file's last-write time in UTC.
//!
//! Protocol documentation: BNETDocs "CheckRevision", "SID_AUTH_INFO" and "SID_AUTH_CHECK".

use std::path::Path;

/// The value XORed into A per archive number (the digit in the archive name).
pub const SEEDS: [u32; 8] = [0xE7F4_CB62, 0xF6A1_4FFC, 0xAA55_04AF, 0x871F_CDC2, 0x11BF_6A18, 0xC572_92E6, 0x7927_D27E, 0x2FEC_8733];

/// How a file's partial last kilobyte is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reading {
    /// `IX86ver#.mpq`: the partial last kilobyte is dropped (unresolved, see the module notes).
    Ix86Ver,
    /// `ver-IX86-#.mpq`: the partial last kilobyte is padded with 0xFF, 0xFE, 0xFD, ….
    VerIx86,
}

/// The version-check archive named in SID_AUTH_INFO or SID_STARTVERSIONING.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Archive {
    /// The A/B/C formula check; `number` indexes [`SEEDS`].
    Formula { number: usize, reading: Reading },
    /// The lockdown check (`auth::lockdown`); `number` is the library number.
    Lockdown { number: usize },
}

impl Archive {
    /// `IX86ver#.mpq`, `ver-IX86-#.mpq` (# from 0 to 7) or `lockdown-IX86-##.mpq` (## from 00 to
    /// 19), ignoring ASCII case; `None` for anything else.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let digits = |s: &str, len: usize| (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse::<usize>().ok()).flatten();
        if let Some(n) = name.strip_prefix("ix86ver").and_then(|s| s.strip_suffix(".mpq")) {
            let number = digits(n, 1).filter(|&n| n < SEEDS.len())?;
            Some(Archive::Formula { number, reading: Reading::Ix86Ver })
        } else if let Some(n) = name.strip_prefix("ver-ix86-").and_then(|s| s.strip_suffix(".mpq")) {
            let number = digits(n, 1).filter(|&n| n < SEEDS.len())?;
            Some(Archive::Formula { number, reading: Reading::VerIx86 })
        } else if let Some(n) = name.strip_prefix("lockdown-ix86-").and_then(|s| s.strip_suffix(".mpq")) {
            let number = digits(n, 2).filter(|&n| n < 20)?;
            Some(Archive::Lockdown { number })
        } else {
            None
        }
    }
}

/// Register indices of [`Op`]: A, B, C and the file dword S.
pub const A: usize = 0;
pub const B: usize = 1;
pub const C: usize = 2;
pub const S: usize = 3;

/// One operation `dest = left op right`; `op` is the ASCII operator (`+ - * / ^`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Op {
    pub dest: usize,
    pub left: usize,
    pub op: u8,
    pub right: usize,
}

/// A parsed formula: the start values of A, B and C and the operations in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Formula {
    pub values: [u32; 3],
    pub ops: Vec<Op>,
}

fn register(c: u8, with_s: bool) -> Option<usize> {
    match c.to_ascii_uppercase() {
        b'A' => Some(A),
        b'B' => Some(B),
        b'C' => Some(C),
        b'S' if with_s => Some(S),
        _ => None,
    }
}

impl Formula {
    /// Parses the formula text: start values (`A=<u32>`), an optional count, then operations
    /// (`A=B+S`), separated by white space and in that order. `None` when any token does not
    /// fit; a text without operations parses with an empty list.
    pub fn parse(text: &str) -> Option<Self> {
        #[derive(PartialEq)]
        enum Stage {
            Values,
            Count,
            Ops,
        }
        let mut formula = Formula { values: [0; 3], ops: Vec::new() };
        let mut stage = Stage::Values;
        for token in text.split_ascii_whitespace() {
            let t = token.as_bytes();
            let number = |s: &[u8]| (!s.is_empty() && s.iter().all(u8::is_ascii_digit)).then(|| std::str::from_utf8(s).ok()?.parse::<u32>().ok()).flatten();
            if stage == Stage::Values && t.len() > 2 && t[1] == b'=' && t[2].is_ascii_digit() {
                formula.values[register(t[0], false)?] = number(&t[2..])?;
            } else if stage == Stage::Values && t[0].is_ascii_digit() {
                number(t)?;
                stage = Stage::Count;
            } else if t.len() == 5 && t[1] == b'=' && matches!(t[3], b'+' | b'-' | b'*' | b'/' | b'^') {
                formula.ops.push(Op { dest: register(t[0], false)?, left: register(t[2], true)?, op: t[3], right: register(t[4], true)? });
                stage = Stage::Ops;
            } else {
                return None;
            }
        }
        Some(formula)
    }

    fn run(&self, registers: &mut [u32; 4], s: u32) {
        registers[S] = s;
        for op in &self.ops {
            let (x, y) = (registers[op.left], registers[op.right]);
            registers[op.dest] = match op.op {
                b'+' => x.wrapping_add(y),
                b'-' => x.wrapping_sub(y),
                b'*' => x.wrapping_mul(y),
                b'/' => x.checked_div(y).unwrap_or(0),
                _ => x ^ y,
            };
        }
    }
}

/// The checksum of `files` in order for archive `number` read the `reading` way; `None` when
/// `number` has no seed.
pub fn checksum(formula: &Formula, number: usize, reading: Reading, files: &[&[u8]]) -> Option<u32> {
    let seed = *SEEDS.get(number)?;
    let mut registers = [formula.values[A] ^ seed, formula.values[B], formula.values[C], 0];
    for file in files {
        let whole = file.len() - file.len() % 1024;
        for word in file[..whole].chunks_exact(4) {
            formula.run(&mut registers, u32::from_le_bytes([word[0], word[1], word[2], word[3]]));
        }
        let tail = &file[whole..];
        if tail.is_empty() || reading == Reading::Ix86Ver {
            continue;
        }
        let mut block = [0u8; 1024];
        block[..tail.len()].copy_from_slice(tail);
        for (i, b) in block[tail.len()..].iter_mut().enumerate() {
            *b = 0xFFu8.wrapping_sub(i as u8);
        }
        for word in block.chunks_exact(4) {
            formula.run(&mut registers, u32::from_le_bytes([word[0], word[1], word[2], word[3]]));
        }
    }
    Some(registers[C])
}

/// The checksum for an archive name and formula text over the game files in order.
pub fn check_revision(archive: &str, formula: &str, files: &[&Path]) -> Result<u32, String> {
    let Some(Archive::Formula { number, reading }) = Archive::parse(archive) else {
        return Err(format!("{archive} is not an A/B/C version-check archive"));
    };
    let parsed = Formula::parse(formula).filter(|f| !f.ops.is_empty()).ok_or_else(|| format!("unreadable version-check formula {formula:?}"))?;
    if files.is_empty() {
        return Err(format!("the version check {archive} needs at least one game file"));
    }
    let data = files.iter().map(|p| std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))).collect::<Result<Vec<_>, _>>()?;
    let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
    checksum(&parsed, number, reading, &refs).ok_or_else(|| format!("{archive} has no seed"))
}

/// A complete answer to one version check, sent without reading any game file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownAnswer {
    pub checksum: u32,
    pub exe_version: u32,
    pub exe_info: &'static str,
}

/// The archive of PvPGN's default Diablo II: Lord of Destruction 1.14 version check.
pub const PVPGN_DEFAULT_ARCHIVE: &str = "ver-IX86-1.mpq";
/// The equation of PvPGN's default Diablo II: Lord of Destruction 1.14 version check. PvPGN sends
/// the same equation on every connection, so its answer is fixed.
pub const PVPGN_DEFAULT_FORMULA: &str = "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A-B";

/// The Lord of Destruction 1.14 answer to [`PVPGN_DEFAULT_FORMULA`] in [`PVPGN_DEFAULT_ARCHIVE`].
const PVPGN_DEFAULT_LOD_114: KnownAnswer =
    KnownAnswer { checksum: 0x43F5_1A83, exe_version: 0x010E_0300, exe_info: "Game.exe 05/31/16 19:02:24 3618792" };

/// The fixed Lord of Destruction 1.14 answer when `archive` (ASCII case ignored) and `formula`
/// (exactly) are PvPGN's default check; `None` for any other check.
pub fn known_lod_114_answer(archive: &str, formula: &str) -> Option<KnownAnswer> {
    (archive.eq_ignore_ascii_case(PVPGN_DEFAULT_ARCHIVE) && formula == PVPGN_DEFAULT_FORMULA).then_some(PVPGN_DEFAULT_LOD_114)
}

fn u16_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?)))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The resource type of version information.
const RT_VERSION: u32 = 16;
/// The signature of the fixed version information block.
const FIXED_INFO_SIGNATURE: u32 = 0xFEEF_04BD;

/// The exe version of a PE image (PE32 or PE32+) from the product version of its version
/// resource, `(major << 24) | (minor << 16) | (build << 8) | revision`; `None` when the image
/// has no readable version resource.
pub fn exe_version(pe: &[u8]) -> Option<u32> {
    let header = u32_at(pe, 0x3C)? as usize;
    if pe.get(header..header + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = header + 4;
    let sections = u16_at(pe, coff + 2)? as usize;
    let optional = coff + 20;
    let optional_size = u16_at(pe, coff + 16)? as usize;
    let directories = match u16_at(pe, optional)? {
        0x10B => optional + 96,
        0x20B => optional + 112,
        _ => return None,
    };
    let directory_count = u32_at(pe, directories - 4)?;
    if directory_count < 3 {
        return None;
    }
    let resource_rva = u32_at(pe, directories + 2 * 8)?;
    if resource_rva == 0 {
        return None;
    }
    let table = optional + optional_size;
    let to_offset = |rva: u32| -> Option<usize> {
        (0..sections).find_map(|i| {
            let s = table + i * 40;
            let (address, raw_size, raw) = (u32_at(pe, s + 12)?, u32_at(pe, s + 16)?, u32_at(pe, s + 20)?);
            (rva >= address && rva - address < raw_size).then(|| (raw + (rva - address)) as usize)
        })
    };
    let root = to_offset(resource_rva)?;
    // One directory level: the entry with `id`, or the first entry when `id` is `None`.
    let entry = |directory: usize, id: Option<u32>| -> Option<u32> {
        let named = u16_at(pe, directory + 12)? as usize;
        let ids = u16_at(pe, directory + 14)? as usize;
        (0..named + ids).find_map(|i| {
            let e = directory + 16 + i * 8;
            let name = u32_at(pe, e)?;
            (id.is_none() || (name & 0x8000_0000 == 0 && Some(name) == id)).then(|| u32_at(pe, e + 4)).flatten()
        })
    };
    let subdirectory = |offset: u32| (offset & 0x8000_0000 != 0).then(|| root + (offset & 0x7FFF_FFFF) as usize);
    let names = subdirectory(entry(root, Some(RT_VERSION))?)?;
    let languages = subdirectory(entry(names, None)?)?;
    let data_entry = entry(languages, None)?;
    if data_entry & 0x8000_0000 != 0 {
        return None;
    }
    let data_entry = root + data_entry as usize;
    let data = to_offset(u32_at(pe, data_entry)?)?;
    let size = u32_at(pe, data_entry + 4)? as usize;
    let info = pe.get(data..data.checked_add(size)?)?;
    // The fixed block follows the VS_VERSIONINFO header and its key, aligned to 4 bytes.
    let fixed = (0..info.len().saturating_sub(24)).step_by(4).find(|&at| u32_at(info, at) == Some(FIXED_INFO_SIGNATURE))?;
    let (high, low) = (u32_at(info, fixed + 16)?, u32_at(info, fixed + 20)?);
    Some((((high >> 16) & 0xFF) << 24) | ((high & 0xFF) << 16) | (((low >> 16) & 0xFF) << 8) | (low & 0xFF))
}

/// The exe information string: `"<name> MM/DD/YY hh:mm:ss <size>"`, the time being the
/// last-write time in UTC as seconds since 1970.
pub fn exe_info(name: &str, modified_unix: i64, size: u64) -> String {
    let days = modified_unix.div_euclid(86_400);
    let seconds = modified_unix.rem_euclid(86_400);
    let (year, month, day) = civil_date(days);
    format!(
        "{name} {month:02}/{day:02}/{:02} {:02}:{:02}:{:02} {size}",
        year.rem_euclid(100),
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The proleptic Gregorian date of a day count since 1970-01-01.
fn civil_date(days: i64) -> (i64, u32, u32) {
    // Count from 0000-03-01 so that the leap day ends each 400-, 100- and 4-year cycle.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153; // 0 = March
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The exe information string of a file on disk (its file name, last-write time and size).
pub fn exe_info_of(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let modified = meta.modified().map_err(|e| format!("{}: {e}", path.display()))?;
    let unix = match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs_f64().ceil() as i64),
    };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
    Ok(exe_info(&name, unix, meta.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(exe_info("x", 0, 1), "x 01/01/70 00:00:00 1");
        assert_eq!(exe_info("Game.exe", 1_464_721_344, 3_618_792), "Game.exe 05/31/16 19:02:24 3618792");
        assert_eq!(exe_info("x", 951_782_400, 0), "x 02/29/00 00:00:00 0");
        assert_eq!(exe_info("x", -1, 0), "x 12/31/69 23:59:59 0");
    }

    #[test]
    fn known_answer_only_for_the_default_check() {
        let answer = known_lod_114_answer("ver-IX86-1.mpq", "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A-B").unwrap();
        assert_eq!((answer.checksum, answer.exe_version, answer.exe_info), (0x43F5_1A83, 0x010E_0300, "Game.exe 05/31/16 19:02:24 3618792"));
        assert_eq!(known_lod_114_answer("VER-ix86-1.MPQ", PVPGN_DEFAULT_FORMULA), Some(answer));
        for (archive, formula) in [
            ("ver-IX86-0.mpq", PVPGN_DEFAULT_FORMULA),
            ("IX86ver1.mpq", PVPGN_DEFAULT_FORMULA),
            ("ver-IX86-1.mpq", "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A+B"),
            ("ver-IX86-1.mpq", "A=3845581634 B=880823580 C=1363937103 4 A=A-S B=B-C C=C-A A=A-B "),
            ("ver-IX86-1.mpq", ""),
        ] {
            assert_eq!(known_lod_114_answer(archive, formula), None, "{archive} {formula:?}");
        }
    }

    #[test]
    fn archives() {
        assert_eq!(Archive::parse("IX86ver3.mpq"), Some(Archive::Formula { number: 3, reading: Reading::Ix86Ver }));
        assert_eq!(Archive::parse("ver-IX86-7.mpq"), Some(Archive::Formula { number: 7, reading: Reading::VerIx86 }));
        assert_eq!(Archive::parse("lockdown-IX86-19.mpq"), Some(Archive::Lockdown { number: 19 }));
        for bad in ["IX86ver8.mpq", "ver-IX86-12.mpq", "lockdown-IX86-7.mpq", "lockdown-IX86-20.mpq", "CheckRevision.mpq", "ver-IX86-.mpq"] {
            assert_eq!(Archive::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn formulas() {
        let f = Formula::parse("C=3 A=4294967295 4 A=A+S C=C/B").unwrap();
        assert_eq!(f.values, [u32::MAX, 0, 3]);
        assert_eq!(f.ops, [Op { dest: A, left: A, op: b'+', right: S }, Op { dest: C, left: C, op: b'/', right: B }]);
        // Division by zero yields 0.
        assert_eq!(checksum(&f, 0, Reading::VerIx86, &[&[0; 4]]), Some(0));
        assert_eq!(Formula::parse("").map(|f| f.ops.len()), Some(0));
        for bad in ["AQIDBHJlc3Q=", "A=4294967296 4 A=A+S", "A=1 4 S=A+B", "A=1 4 A=A%B", "A=A+S B=1", "A=1 4 A=A+S 4"] {
            assert_eq!(Formula::parse(bad), None, "{bad}");
        }
    }
}
