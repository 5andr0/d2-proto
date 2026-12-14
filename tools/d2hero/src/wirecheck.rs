//! `d2hero wirecheck`: a whole-item decode of the generated item layout in its client form
//! (`ItemForm::Client`) against the typed progressive decoders `d2_items::items` + `d2_items::item_stats`
//! on recorded D2GS 0x9C / 0x9D frames, both with the installed tables (`d2_items::conformance`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use d2_items::conformance::{generated, legacy, reencodes};
use d2_items::item_codec::save_tables;
use d2_items::item_stats::parse_itemstatcost;

use d2_mpq::ArchiveSet;
use crate::tables::GameData;

/// Compares every s2c item frame of the TSV captures (`index, direction, sequence, hex`); true when all agree.
pub fn run(game: &Path, gd: &GameData, files: &[String]) -> Result<bool, String> {
    let set = ArchiveSet::open_dir(game)?;
    let (_, isc) = set.read("data\\global\\excel\\itemstatcost.txt")?.ok_or("itemstatcost.txt is not in the archives")?;
    let defs = parse_itemstatcost(&String::from_utf8_lossy(&isc))?;
    let t = save_tables(gd);
    let mut frames = 0usize;
    let mut equal = 0usize;
    let mut exact = 0usize;
    let mut outcome: BTreeMap<String, usize> = BTreeMap::new();
    let mut diffs: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut shown = 0;
    for f in files {
        let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
        for line in text.lines() {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[1] != "s2c" {
                continue;
            }
            let Some(frame) = unhex(cols[3]) else { continue };
            if !matches!(frame.first(), Some(0x9c | 0x9d)) {
                continue;
            }
            frames += 1;
            if reencodes(&frame, &t) {
                exact += 1;
            } else if shown < 40 {
                shown += 1;
                println!("REENCODE {f}:{} differs", cols[0]);
            }
            let (a, a_done) = legacy(&frame, &t, &defs);
            let (b, b_done) = generated(&frame, &t);
            let class = match (a_done, b_done) {
                (true, true) => "both complete",
                (false, false) => "both incomplete",
                (true, false) => "legacy only complete",
                (false, true) => "generated only complete",
            };
            *outcome.entry(class.to_string()).or_default() += 1;
            if a_done != b_done && shown < 40 {
                shown += 1;
                println!("OUTCOME {class} {f}:{}: legacy {a:?} generated {b:?}", cols[0]);
            }
            if !(a_done && b_done) {
                continue;
            }
            if a == b {
                equal += 1;
                continue;
            }
            let keys: BTreeSet<&&'static str> = a.keys().chain(b.keys()).collect();
            for k in keys {
                if a.get(*k) != b.get(*k) {
                    *diffs.entry(*k).or_default() += 1;
                    if shown < 40 {
                        shown += 1;
                        println!("DIFF {f}:{} {k}: legacy {:?} generated {:?}", cols[0], a.get(*k), b.get(*k));
                    }
                }
            }
        }
    }
    let complete = outcome.get("both complete").copied().unwrap_or(0);
    println!("{frames} item frames: {equal} of {complete} complete in both are field-equal");
    println!("{exact} of {frames} item bodies re-encode byte-exact");
    for (k, n) in &outcome {
        println!("  outcome {k}: {n}");
    }
    for (k, n) in &diffs {
        println!("  field {k}: {n} frames differ");
    }
    Ok(equal == complete && complete == frames && exact == frames)
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

