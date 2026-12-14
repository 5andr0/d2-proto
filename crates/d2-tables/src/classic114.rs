//! The classic 1.14d `itemstatcost.txt` for the client's live item stats.
//!
//! The connected client decodes 1.14d item stat lists with the classic itemstatcost columns. It reads them from
//! `D2R_CLASSIC_ITEMSTATCOST`. Set but unreadable = item stats refused; unset = the installed D2R rows, which
//! break some 1.14d stat lists. The launcher derives the file on the user's host from the user's own classic
//! Diablo II archives and sets the variable for the client. The file is never shipped (no game data in packages).
//!
//! - Install: `D2R_CLASSIC_DIR`, then the registry `InstallPath` (HKCU / HKLM, also WOW6432Node), then
//!   `C:\Program Files (x86)\Diablo II` and `C:\Program Files\Diablo II`. A directory counts when it holds
//!   one of the archives.
//! - Archives in the game's load priority: `Patch_D2.mpq`, `d2exp.mpq`, `d2data.mpq`; the first that holds
//!   `data\global\excel\itemstatcost.txt` gives the file, read with [`d2_mpq`]
//!   (public MPQ format documentation).
//! - Cache: `%LOCALAPPDATA%\D2RVS\cache\classic114\itemstatcost-<stamp>.txt`. The stamp hashes each
//!   archive's path, size and modification time, so a patched install derives again.
//! - A variable the user already set is kept. No install, or a failed read: the variable stays unset and the
//!   launcher logs one line.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use d2_mpq as mpq;

pub const ENV: &str = "D2R_CLASSIC_ITEMSTATCOST";
pub const DIR_ENV: &str = "D2R_CLASSIC_DIR";
const ENTRY: &str = "data\\global\\excel\\itemstatcost.txt";
const ARCHIVES: [&[&str]; 3] = [&["Patch_D2.mpq", "patch_d2.mpq"], &["d2exp.mpq"], &["d2data.mpq"]];

static DERIVED: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The outcome of [`prepare`], as one log line.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The user's own variable is kept.
    Kept(String),
    /// Derived now or reused from the cache.
    Set { path: PathBuf, from: String, cached: bool },
    /// No classic install found.
    NoInstall,
    /// The archives were found but the table could not be derived.
    Failed(String),
}

impl Outcome {
    pub fn line(&self) -> String {
        match self {
            Outcome::Kept(v) => format!("Classic item stat table: {ENV} already set ({v}); kept."),
            Outcome::Set { path, from, cached } => format!(
                "Classic item stat table: {ENV}={} ({} {from}).",
                path.display(),
                if *cached { "cached, derived from" } else { "derived from" }
            ),
            Outcome::NoInstall => format!(
                "Classic item stat table: no classic Diablo II install found (set {DIR_ENV} to its folder); {ENV} left unset, so no classic item stat table is available."
            ),
            Outcome::Failed(e) => format!("Classic item stat table: {e}; {ENV} left unset, so no classic item stat table is available."),
        }
    }
}

/// Derives (or reuses) the table once per launch and records the path for [`apply`].
pub fn prepare() -> Outcome {
    if let Some(v) = std::env::var_os(ENV).filter(|v| !v.is_empty()) {
        let _ = DERIVED.set(None); // the child inherits the user's value
        return Outcome::Kept(v.to_string_lossy().into_owned());
    }
    let outcome = match find_install() {
        None => Outcome::NoInstall,
        Some(dir) => match cache_dir() {
            None => Outcome::Failed("LOCALAPPDATA is not set".into()),
            Some(cache) => match derive(&dir, &cache) {
                Ok((path, from, cached)) => Outcome::Set { path, from, cached },
                Err(e) => Outcome::Failed(e),
            },
        },
    };
    let _ = DERIVED.set(match &outcome {
        Outcome::Set { path, .. } => Some(path.clone()),
        _ => None,
    });
    outcome
}

/// Sets the variable on a client command when [`prepare`] derived the table.
pub fn apply(command: &mut std::process::Command) {
    if let Some(Some(path)) = DERIVED.get() {
        command.env(ENV, path);
    }
}

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map(|v| PathBuf::from(v).join("D2RVS").join("cache").join("classic114"))
}

fn archives(dir: &Path) -> Vec<PathBuf> {
    ARCHIVES.iter().filter_map(|names| names.iter().map(|n| dir.join(n)).find(|p| p.is_file())).collect()
}

fn find_install() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(v) = std::env::var_os(DIR_ENV).filter(|v| !v.is_empty()) {
        candidates.push(v.into());
    }
    candidates.extend(registry_installs());
    candidates.push(r"C:\Program Files (x86)\Diablo II".into());
    candidates.push(r"C:\Program Files\Diablo II".into());
    candidates.into_iter().find(|d| !archives(d).is_empty())
}

/// `InstallPath` values of the classic game's registry keys (read with reg.exe; no registry crate).
fn registry_installs() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let keys = [
        r"HKCU\Software\Blizzard Entertainment\Diablo II",
        r"HKLM\Software\Blizzard Entertainment\Diablo II",
        r"HKLM\Software\WOW6432Node\Blizzard Entertainment\Diablo II",
    ];
    let mut out = Vec::new();
    for key in keys {
        let Ok(o) = std::process::Command::new("reg").args(["query", key, "/v", "InstallPath"]).output() else { continue };
        if let Some(v) = parse_reg_value(&String::from_utf8_lossy(&o.stdout)) {
            out.push(PathBuf::from(v));
        }
    }
    out
}

fn parse_reg_value(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("InstallPath")?.trim_start();
        let v = rest.strip_prefix("REG_SZ")?.trim();
        (!v.is_empty()).then(|| v.trim_end_matches(['\\', '/']).to_string())
    })
}

/// FNV-1a 64 over the archives' identity (path, size, modification time).
fn stamp(list: &[PathBuf]) -> Result<String, String> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for x in b {
            h ^= *x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    };
    for p in list {
        let m = std::fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        eat(p.to_string_lossy().to_ascii_lowercase().as_bytes());
        eat(&m.len().to_le_bytes());
        eat(&t.to_le_bytes());
    }
    Ok(format!("{h:016x}"))
}

/// The table from the install `dir` into `cache`: (path, archive name, reused from the cache).
pub fn derive(dir: &Path, cache: &Path) -> Result<(PathBuf, String, bool), String> {
    let list = archives(dir);
    if list.is_empty() {
        return Err(format!("{}: no classic game archives", dir.display()));
    }
    let out = cache.join(format!("itemstatcost-{}.txt", stamp(&list)?));
    let from_file = out.with_extension("from");
    if out.is_file() {
        let from = std::fs::read_to_string(&from_file).unwrap_or_else(|_| "the classic archives".into());
        return Ok((out, from.trim().to_string(), true));
    }
    // One archive in memory at a time, patch first (the reader loads the whole archive).
    let mut found = None;
    for p in &list {
        let archive = mpq::Archive::open(p)?;
        if let Some(bytes) = archive.read(ENTRY)? {
            found = Some((archive.name.clone(), bytes));
            break;
        }
    }
    let (from, bytes) = found.ok_or_else(|| format!("{ENTRY} is not in the archives of {}", dir.display()))?;
    if bytes.is_empty() || !bytes.starts_with(b"Stat\t") {
        return Err(format!("{ENTRY} in {from} is not a stat table"));
    }
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let tmp = out.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &out).map_err(|e| format!("{}: {e}", out.display()))?;
    let _ = std::fs::write(&from_file, &from);
    Ok((out, from, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reg_output_parses() {
        let text = "\r\nHKEY_CURRENT_USER\\Software\\Blizzard Entertainment\\Diablo II\r\n    InstallPath    REG_SZ    C:\\Program Files (x86)\\Diablo II\\\r\n\r\n";
        assert_eq!(parse_reg_value(text).as_deref(), Some("C:\\Program Files (x86)\\Diablo II"));
        assert_eq!(parse_reg_value("ERROR: The system was unable to find the specified registry key or value."), None);
    }

    #[test]
    fn no_archives_is_an_error() {
        let dir = std::env::temp_dir().join(format!("classic114-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(derive(&dir, &dir.join("cache")).unwrap_err().contains("no classic game archives"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn outcome_lines_name_the_variable() {
        assert!(Outcome::NoInstall.line().contains("D2R_CLASSIC_ITEMSTATCOST left unset"));
        assert!(Outcome::Failed("x".into()).line().contains("left unset"));
    }

    /// Host check: the table derived from the local classic install equals the host test file byte for byte,
    /// and a second call reuses the cache. Paths: `D2R_CLASSIC_DIR` (else the install search) and
    /// `D2R_CLASSIC_ITEMSTATCOST_REF` (required: a reference `itemstatcost.txt`; the test is skipped without it).
    #[test]
    #[ignore = "reads the local classic Diablo II archives; CPU only"]
    fn derived_table_matches_the_host_file() {
        let Some(reference) = std::env::var("D2R_CLASSIC_ITEMSTATCOST_REF").ok().filter(|v| !v.is_empty()) else {
            eprintln!("skipped: set D2R_CLASSIC_ITEMSTATCOST_REF to a reference itemstatcost.txt");
            return;
        };
        let dir = find_install().expect("classic install");
        let cache = std::env::temp_dir().join(format!("classic114-test-{}", std::process::id()));
        let (path, from, cached) = derive(&dir, &cache).unwrap();
        assert!(!cached);
        let got = std::fs::read(&path).unwrap();
        let want = std::fs::read(&reference).unwrap();
        println!("classic114: {} from {from}: {} bytes, reference {} bytes", path.display(), got.len(), want.len());
        assert!(got == want, "derived table differs from {reference}");
        let (again, _, cached) = derive(&dir, &cache).unwrap();
        assert!(cached && again == path);
        let _ = std::fs::remove_dir_all(&cache);
    }
}
