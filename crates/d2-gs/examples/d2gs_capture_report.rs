//! Frame and decode a `D2R_D2GS_CAPTURE_S2C` or `D2R_D2GS_CAPTURE` file (see `d2_gs::d2gs_capture`).
//! Receive-only captures produce an empty client stream in the report.
//!
//! `cargo run -p d2-gs --example d2gs_capture_report -- <capture.txt> <out-dir>` writes
//! - `<out-dir>/summary.md`: per direction and id, the catalogue name and status, the frame count, the exact-decode
//!   count, the first decode error and (server) the session event the client's reader gives;
//! - `<out-dir>/frames.tsv`: every frame, `<ms> <dir> <index> <hex>`;
//! - `<out-dir>/samples.json`: per direction and id, up to 16 distinct frames (all distinct frames, up to 256, for
//!   partial and opaque ids), the live fixtures.
//!
//! The server stream starts with the bootstrap (0xAF, 0x01, 0x00, 0x02). After a greeting with a nonzero compression
//! mode the server stream is compressed frames, inflated first (`d2gs_compression::inflate_server_stream`; a
//! packet's time is the time of its frame's first raw byte). Framing uses the 1.14d sizers
//! (`s2c_frame_len`, `c2s_frame_len`); a frame no sizer takes stops that direction and is reported.

use d2_gs::d2gs::{decode_world_typed, WorldEvent};
use d2_gs::d2gs_messages::{
    c2s_frame_len, c2s_info, s2c_frame_len, s2c_info, ClientMessage, FrameLen, ServerMessage, Status,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

#[derive(Default)]
struct Row {
    count: usize,
    exact: usize,
    first_error: Option<String>,
    events: BTreeMap<String, usize>,
    samples: BTreeSet<String>,
    first_ms: Option<u128>,
}

struct Stream {
    bytes: Vec<u8>,
    /// (byte offset, ms) at each chunk start.
    marks: Vec<(usize, u128)>,
}

impl Stream {
    fn ms_at(&self, offset: usize) -> u128 {
        match self.marks.binary_search_by(|(o, _)| o.cmp(&offset)) {
            Ok(i) => self.marks[i].1,
            Err(0) => 0,
            Err(i) => self.marks[i - 1].1,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    (0..text.len()).step_by(2).map(|i| text.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

fn variant(event: &WorldEvent) -> String {
    let debug = format!("{event:?}");
    match event {
        WorldEvent::Message(message) => format!("Message({})", message.name()),
        _ => debug.split(['(', ' ', '{']).next().unwrap_or("").to_string(),
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Typed => "typed",
        Status::Partial => "partial",
        Status::Opaque => "opaque",
        Status::Size0 => "size0",
        Status::Unused => "unused",
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: d2gs_capture_report <capture.txt> <out-dir>");
        std::process::exit(2);
    }
    let text = std::fs::read_to_string(&args[1]).expect("read the capture");
    let out = std::path::Path::new(&args[2]);
    std::fs::create_dir_all(out).expect("create the out dir");

    let mut s2c = Stream { bytes: Vec::new(), marks: Vec::new() };
    let mut c2s = Stream { bytes: Vec::new(), marks: Vec::new() };
    for line in text.lines() {
        let mut parts = line.split(' ');
        let (Some(ms), Some(dir), Some(data)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let (Ok(ms), Some(data)) = (ms.parse::<u128>(), unhex(data)) else { continue };
        let stream = if dir == "s2c" { &mut s2c } else { &mut c2s };
        stream.marks.push((stream.bytes.len(), ms));
        stream.bytes.extend_from_slice(&data);
    }

    let mut compression = None;
    match d2_gs::d2gs_compression::inflate_server_stream(&s2c.bytes) {
        Ok(Some(inflated)) => {
            let marks = inflated.origins.iter().map(|&(offset, raw)| (offset, s2c.ms_at(raw))).collect();
            compression = Some(format!(
                "Server stream compressed (greeting mode 0x{:02x}): {} frames, {} dropped (client buffer), {} raw \
                 bytes after the last frame; {} raw bytes inflate to {}.",
                s2c.bytes[1], inflated.frames, inflated.dropped, inflated.rest, s2c.bytes.len(), inflated.bytes.len()
            ));
            s2c = Stream { bytes: inflated.bytes, marks };
        }
        Ok(None) => {}
        Err(error) => compression = Some(format!("Server stream compressed, inflate stopped: {error}.")),
    }

    let mut frames = String::new();
    let mut summary = String::new();
    let mut samples = String::from("{\n");
    let _ = writeln!(summary, "# D2GS capture report\n\nCapture: `{}`\n", args[1]);
    if let Some(note) = compression {
        let _ = writeln!(summary, "{note}\n");
    }
    let mut first_dir = true;
    for (dir, stream) in [("s2c", &s2c), ("c2s", &c2s)] {
        let mut rows: BTreeMap<u8, Row> = BTreeMap::new();
        let mut offset = 0;
        let mut index = 0usize;
        let mut stop = None;
        while offset < stream.bytes.len() {
            let data = &stream.bytes[offset..];
            let length = match if dir == "s2c" { s2c_frame_len(data) } else { c2s_frame_len(data) } {
                FrameLen::Complete(length) if length > 0 && length <= data.len() => length,
                FrameLen::Complete(length) if length > data.len() => {
                    stop = Some(format!("truncated final frame 0x{:02x} ({length} > {} bytes)", data[0], data.len()));
                    break;
                }
                other => {
                    stop = Some(format!("id 0x{:02x} at byte {offset}: {other:?}; next {}", data[0], hex(&data[..data.len().min(16)])));
                    break;
                }
            };
            let frame = &data[..length];
            let ms = stream.ms_at(offset);
            let opcode = frame[0];
            let row = rows.entry(opcode).or_default();
            row.count += 1;
            row.first_ms.get_or_insert(ms);
            let decoded = if dir == "s2c" {
                ServerMessage::decode(frame).map(|_| ())
            } else {
                ClientMessage::decode(frame).map(|_| ())
            };
            match decoded {
                Ok(()) => row.exact += 1,
                Err(error) => {
                    row.first_error.get_or_insert_with(|| format!("{error} ({})", hex(&frame[..frame.len().min(24)])));
                }
            }
            if dir == "s2c" {
                let event = match decode_world_typed(frame) {
                    Ok(Some((event, used))) if used == length => variant(&event),
                    Ok(Some((event, used))) => format!("{} used {used}/{length}", variant(&event)),
                    Ok(None) => "incomplete".to_string(),
                    Err(error) => format!("error: {error}"),
                };
                *row.events.entry(event).or_default() += 1;
            }
            let partial = matches!(
                if dir == "s2c" { s2c_info(opcode) } else { c2s_info(opcode) }.map(|i| i.status),
                Some(Status::Partial | Status::Opaque | Status::Unused) | None
            );
            if row.samples.len() < if partial { 256 } else { 16 } {
                row.samples.insert(hex(frame));
            }
            let _ = writeln!(frames, "{ms}\t{dir}\t{index}\t{}", hex(frame));
            offset += length;
            index += 1;
        }

        let _ = writeln!(summary, "## {dir}: {index} frames, {} bytes, {} ids\n", stream.bytes.len(), rows.len());
        if let Some(stop) = &stop {
            let _ = writeln!(summary, "**Framing stopped:** {stop}\n");
        }
        let _ = writeln!(summary, "| Id | Name | Status | Frames | Exact | First ms | Session events | First error |");
        let _ = writeln!(summary, "|---|---|---|---:|---:|---:|---|---|");
        for (opcode, row) in &rows {
            let info = if dir == "s2c" { s2c_info(*opcode) } else { c2s_info(*opcode) };
            let events: Vec<String> = row.events.iter().map(|(e, n)| format!("{e} ×{n}")).collect();
            let _ = writeln!(
                summary,
                "| 0x{opcode:02X} | {} | {} | {} | {} | {} | {} | {} |",
                info.map_or("?", |i| i.name),
                info.map_or("none", |i| status_name(i.status)),
                row.count,
                row.exact,
                row.first_ms.unwrap_or(0),
                events.join(", "),
                row.first_error.as_deref().unwrap_or(""),
            );
        }
        let _ = writeln!(summary);

        if !first_dir {
            samples.push_str(",\n");
        }
        first_dir = false;
        let _ = write!(samples, "  \"{dir}\": {{");
        let mut first = true;
        for (opcode, row) in &rows {
            let list: Vec<String> = row.samples.iter().map(|s| format!("\"{s}\"")).collect();
            let _ = write!(samples, "{}\n    \"{opcode:02x}\": [{}]", if first { "" } else { "," }, list.join(", "));
            first = false;
        }
        samples.push_str("\n  }");
    }
    samples.push_str("\n}\n");
    std::fs::write(out.join("summary.md"), summary).expect("write summary.md");
    std::fs::write(out.join("frames.tsv"), frames).expect("write frames.tsv");
    std::fs::write(out.join("samples.json"), samples).expect("write samples.json");
    println!("wrote {}", out.display());
}
