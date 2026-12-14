//! An optional raw capture of the D2GS game connection.
//!
//! Set `D2R_D2GS_CAPTURE_S2C=<local file>` to record only bytes read from the server. Each connection creates
//! or truncates the file. The legacy `D2R_D2GS_CAPTURE=<file>` records both directions, including the outbound
//! game ticket. Setting both variables (even to empty values) or failing to open the file disables capture.
//! The game connection continues normally.
//!
//! Each socket chunk produces a line of `<milliseconds since connect> <s2c|c2s> <hex>`.
//! `examples/d2gs_capture_report.rs` frames either kind of capture, including the bootstrap.

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::net::TcpStream;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::time::Instant;

/// The game connection: the TCP stream, optionally teed into the capture file.
pub struct Wire {
    stream: TcpStream,
    capture: Option<Capture>,
}

struct Capture {
    out: BufWriter<File>,
    start: Instant,
    mode: Mode,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Duplex,
    ReceiveOnly,
}

fn receive_file(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        use std::path::Prefix;
        if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err(io::Error::other("expected a local file path"));
        }
    }
    // Reject existing pipes and devices before opening them, since a pipe open can block.
    match std::fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("expected a regular file")),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let file = File::create(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(file)
}

impl Capture {
    fn record(&mut self, direction: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut line = format!("{} {direction} ", self.start.elapsed().as_millis());
        for byte in bytes {
            line.push_str(&format!("{byte:02x}"));
        }
        line.push('\n');
        // A failed capture write never ends the game session; the capture just stops.
        if self.out.write_all(line.as_bytes()).and_then(|()| self.out.flush()).is_err() {
            eprintln!("d2gs capture: write failed, capture stopped");
        }
    }
}

impl Wire {
    /// Wrap a connected stream using the capture settings described in the module.
    pub fn new(stream: TcpStream) -> Self {
        let path = std::env::var_os("D2R_D2GS_CAPTURE");
        Self::with_capture(stream, path.as_deref().map(Path::new))
    }

    /// Use an explicit duplex path in place of `D2R_D2GS_CAPTURE`. The receive-only setting still applies.
    pub fn with_capture(stream: TcpStream, path: Option<&Path>) -> Self {
        let receive = std::env::var_os("D2R_D2GS_CAPTURE_S2C");
        Self::from_paths(stream, path, receive.as_deref().map(Path::new))
    }

    fn from_paths(stream: TcpStream, duplex: Option<&Path>, receive: Option<&Path>) -> Self {
        let (path, mode, opened) = match (duplex, receive) {
            (None, None) => return Self { stream, capture: None },
            (Some(_), Some(_)) => {
                eprintln!("d2gs capture: both duplex and receive-only requested, capture disabled");
                return Self { stream, capture: None };
            }
            (Some(path), None) => (path, Mode::Duplex, File::create(path)),
            (None, Some(path)) => (path, Mode::ReceiveOnly, receive_file(path)),
        };
        let capture = match opened {
            Ok(file) => {
                eprintln!("d2gs capture: {}", path.display());
                Some(Capture { out: BufWriter::new(file), start: Instant::now(), mode })
            }
            Err(error) => {
                eprintln!("d2gs capture: cannot create {}: {error}", path.display());
                None
            }
        };
        Self { stream, capture }
    }
}

impl Deref for Wire {
    type Target = TcpStream;
    fn deref(&self) -> &TcpStream {
        &self.stream
    }
}

impl DerefMut for Wire {
    fn deref_mut(&mut self) -> &mut TcpStream {
        &mut self.stream
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.stream.read(buf)?;
        if let Some(capture) = self.capture.as_mut() {
            capture.record("s2c", &buf[..count]);
        }
        Ok(count)
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let count = self.stream.write(buf)?;
        if let Some(capture) = self.capture.as_mut().filter(|c| c.mode == Mode::Duplex) {
            capture.record("c2s", &buf[..count]);
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod tests {
    use super::Wire;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (client, listener.accept().unwrap().0)
    }

    #[test]
    fn receive_only_forwards_writes_but_records_only_reads() {
        let (client, mut server) = pair();
        let path = std::env::temp_dir().join(format!("d2gs-s2c-{}.txt", std::process::id()));
        fs::write(&path, "previous session").unwrap();
        let mut wire = Wire::from_paths(client, None, Some(&path));
        let outbound = [0x68, 0xde, 0xad, 0xbe, 0xef];
        wire.write_all(&outbound).unwrap();
        wire.flush().unwrap();
        let mut received = [0; 5];
        server.read_exact(&mut received).unwrap();
        assert_eq!(received, outbound);
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);

        for inbound in [[0xaf, 0x00], [0x02, 0x06]] {
            server.write_all(&inbound).unwrap();
            let mut buf = [0; 2];
            wire.read_exact(&mut buf).unwrap();
            assert_eq!(buf, inbound);
            wire.write_all(&[0x6b]).unwrap();
        }
        drop(wire);
        let text = fs::read_to_string(&path).unwrap();
        fs::remove_file(path).unwrap();
        let mut hex = String::new();
        for row in text.lines() {
            let fields: Vec<_> = row.split(' ').collect();
            assert_eq!(fields.len(), 3);
            assert!(fields[0].parse::<u128>().is_ok());
            assert_eq!(fields[1], "s2c");
            hex.push_str(fields[2]);
        }
        assert_eq!(hex, "af000206");
    }

    #[test]
    fn conflicting_or_invalid_paths_disable_capture_without_disabling_io() {
        let dir = std::env::temp_dir().join(format!("d2gs-conflict-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let duplex = dir.join("duplex");
        let receive = dir.join("receive");
        fs::write(&duplex, "unchanged").unwrap();
        for (both, path) in [
            (true, receive.as_path()),
            (true, Path::new("")),
            (false, dir.as_path()),
            (false, Path::new("")),
        ] {
            let (client, mut server) = pair();
            let mut wire = Wire::from_paths(client, both.then_some(duplex.as_path()), Some(path));
            assert!(wire.capture.is_none());
            wire.write_all(&[0x6b]).unwrap();
            let mut byte = [0];
            server.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [0x6b]);
        }
        assert_eq!(fs::read_to_string(&duplex).unwrap(), "unchanged");
        assert!(!receive.exists());
        fs::remove_file(duplex).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn the_capture_tees_both_directions_one_line_per_chunk() {
        let (client, mut server) = pair();
        let path = std::env::temp_dir().join(format!("d2gs-capture-test-{}.txt", std::process::id()));
        let mut wire = Wire::from_paths(client, Some(&path), None);
        server.write_all(&[0xaf, 0x01]).unwrap();
        let mut got = [0u8; 2];
        wire.read_exact(&mut got).unwrap();
        wire.write_all(&[0x6b]).unwrap();
        let mut echo = [0u8; 1];
        server.read_exact(&mut echo).unwrap();
        drop(wire);
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split(' ').collect()).collect();
        let hex: String = rows.iter().filter(|r| r[1] == "s2c").map(|r| r[2]).collect();
        assert_eq!(hex, "af01");
        assert_eq!(rows.iter().filter(|r| r[1] == "c2s").map(|r| r[2]).collect::<Vec<_>>(), ["6b"]);
        assert!(rows.iter().all(|r| r.len() == 3 && r[0].parse::<u128>().is_ok()));
        assert_eq!(echo, [0x6b]);
    }
}
