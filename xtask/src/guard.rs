//! Check the workspace for local paths and nonportable dependencies.
//! D2_PROTO_GUARD_RULES can point to an additional file of regular expressions, one per line.

use std::path::Path;

use regex::bytes::Regex;

/// (what, pattern, path prefixes where the pattern does not apply)
const PATTERNS: &[(&str, &str, &[&str])] = &[
    ("local path", r"(?i)(?:[a-z]:[\\/](?:users|temp)[\\/]|/(?:home|Users)/[^/ ]+/)", &[]),
    ("module filename", r"(?i)\b[a-z0-9_]+\.dll\b", &["crates/d2-bnet/"]),
    ("executable filename", r"(?i)\b[a-z0-9_]+\.exe\b", &[
        "crates/d2-bnet/", "crates/d2-tables/src/classic114.rs", "tools/d2hero/",
    ]),
];

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];
const SKIP_PATHS: &[&str] = &["NOTICE.md"];

fn walk(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let name = entry.file_name();
        if SKIP_PATHS.contains(&rel.as_str()) {
            continue;
        }
        let kind = entry.file_type().map_err(|e| format!("{rel}: {e}"))?;
        if kind.is_dir() {
            if !SKIP_DIRS.contains(&name.to_string_lossy().as_ref()) {
                walk(root, &path, files)?;
            }
        } else if kind.is_file() {
            files.push(rel);
        }
    }
    Ok(())
}

pub fn check(root: &Path) -> Result<(), String> {
    let mut patterns: Vec<(&str, Regex, &[&str])> =
        PATTERNS.iter().map(|(what, p, except)| (*what, Regex::new(p).expect("guard pattern"), *except)).collect();
    if let Some(path) = std::env::var_os("D2_PROTO_GUARD_RULES") {
        let rules = std::fs::read_to_string(&path).map_err(|e| format!("{path:?}: {e}"))?;
        for (i, line) in rules.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let re = Regex::new(line).map_err(|e| format!("{path:?}:{}: {e}", i + 1))?;
            patterns.push(("additional rule", re, &[]));
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort();
    let mut hits = 0usize;
    for rel in &files {
        let bytes = std::fs::read(root.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        for (n, line) in bytes.split(|&b| b == b'\n').enumerate() {
            for (what, re, except) in &patterns {
                if except.iter().any(|prefix| rel.starts_with(prefix)) {
                    continue;
                }
                if let Some(m) = re.find(line) {
                    hits += 1;
                    println!("{rel}:{}: {what}: {}", n + 1, String::from_utf8_lossy(m.as_bytes()));
                }
            }
        }
    }
    if hits > 0 { Err(format!("guard: {hits} matches")) } else { Ok(()) }
}
