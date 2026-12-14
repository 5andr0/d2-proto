//! Replay captured server frames through the client's frame decoder (`d2gs::decode_world_typed`, the
//! function `Session::next_world_frame` uses) and count the session events it yields, per id.
//!
//! `cargo run -p d2-gs --example d2gs_consumer_replay -- <out.tsv> <frames.tsv>...` reads
//! `d2gs_capture_report` frames files and writes one row per (server id, event kind):
//! `opcode  kind  frames  captures`. The kind is the `WorldEvent` variant and its inner variant
//! (`Monster::Action`), or `Message(<catalogue name>)` for a frame only the typed catalogue takes, or `Other` for a
//! frame no decoder takes, or `Error` when the decoder refuses the frame.

use d2_gs::d2gs::{decode_world_typed, WorldEvent};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

fn unhex(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|i| text.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

fn kind(event: &WorldEvent) -> String {
    if let WorldEvent::Message(message) = event {
        return format!("Message({})", message.name());
    }
    let debug = format!("{event:?}");
    let ident = |s: &str| s.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("").to_string();
    let outer = ident(&debug);
    let rest = &debug[outer.len()..];
    match rest.strip_prefix('(') {
        Some(inner) => {
            let inner = ident(inner);
            // A tuple payload that starts with a struct or enum name gives the inner variant; a plain value does not.
            if inner.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                format!("{outer}::{inner}")
            } else {
                outer
            }
        }
        None => outer,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: d2gs_consumer_replay <out.tsv> <frames.tsv>...");
        std::process::exit(2);
    }
    let mut rows: BTreeMap<(u8, String), (usize, BTreeSet<usize>)> = BTreeMap::new();
    let mut total = 0usize;
    for (index, path) in args[2..].iter().enumerate() {
        let text = std::fs::read_to_string(path).expect("read a frames file");
        for line in text.lines() {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() < 4 || cols[1] != "s2c" {
                continue;
            }
            let Some(frame) = unhex(cols[3]) else { continue };
            let Some(&opcode) = frame.first() else { continue };
            let label = match decode_world_typed(&frame) {
                Ok(Some((event, length))) if length == frame.len() => kind(&event),
                Ok(Some((_, length))) => format!("Short({length} of {})", frame.len()),
                Ok(None) => "Incomplete".to_string(),
                Err(_) => "Error".to_string(),
            };
            let row = rows.entry((opcode, label)).or_default();
            row.0 += 1;
            row.1.insert(index);
            total += 1;
        }
    }
    let mut out = String::from("opcode\tkind\tframes\tcaptures\n");
    for ((opcode, label), (count, captures)) in &rows {
        writeln!(out, "0x{opcode:02X}\t{label}\t{count}\t{}", captures.len()).unwrap();
    }
    std::fs::write(&args[1], out).expect("write the table");
    println!("{total} server frames in {} files, {} (id, kind) rows", args.len() - 2, rows.len());
}
