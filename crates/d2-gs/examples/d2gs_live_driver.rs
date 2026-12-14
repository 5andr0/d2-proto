//! A protocol-only D2GS client for live capture sessions (no window, no game files).
//!
//! Same command line as the client's console (`attach ADDRESS GAME_HASH GAME_TOKEN CLASS CHARACTER`), so a realm
//! launcher can start it in place of the client. It joins the game, then
//! - prints every server frame as `S <ms> <hex> <event>` (the session event the typed decoders give, Debug),
//!   `LOADED` at the load-complete frame and `CLOSED` when the server ends the connection;
//! - reads stdin commands: `send <hex>` (one client frame; it must decode exactly as a 1.14d `ClientMessage`, else
//!   `ERR` and nothing is sent), `quit` (client 0x69 leave, then the remaining frames for 2 s);
//! - echoes every sent frame as `C <ms> <hex>`.
//! Use `D2R_D2GS_CAPTURE_S2C=<file>` for inbound bytes only. The alternative `D2R_D2GS_CAPTURE=<file>`
//! also records outgoing bytes including the game ticket. Setting both disables file capture.

use d2_gs::d2gs::{GameLogon, Session, WorldEvent};
use d2_gs::d2gs_messages::ClientMessage;
use std::io::{self, BufRead, Write};
use std::net::SocketAddr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args == ["--version"] {
        println!("d2gs_live_driver {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let [verb, address, hash, token, class, character] = args.as_slice() else {
        return Err("usage: d2gs_live_driver attach ADDRESS GAME_HASH GAME_TOKEN CLASS CHARACTER".into());
    };
    if verb != "attach" {
        return Err("only `attach` is supported".into());
    }
    let logon = GameLogon {
        game_hash: hash.parse()?,
        game_token: token.parse()?,
        character_class: class.parse()?,
        locale: 0,
        character_name: character,
    };
    let start = Instant::now();
    let mut session = Session::connect(address.parse::<SocketAddr>()?, &logon, Duration::from_secs(5))?;
    let out = io::stdout();
    let mut out = out.lock();
    writeln!(out, "READY {:?}", session.flags)?;
    out.flush()?;
    session.set_read_timeout(Duration::from_millis(20))?;

    let (commands, inbox) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if commands.send(line).is_err() {
                break;
            }
        }
        let _ = commands.send("quit".to_string());
    });

    let mut raw = Vec::new();
    let mut leave_at: Option<Instant> = None;
    loop {
        if leave_at.is_some_and(|at| at.elapsed() > Duration::from_secs(2)) {
            break;
        }
        while let Ok(line) = inbox.try_recv() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let frame = match words.as_slice() {
                [] => continue,
                ["quit"] => {
                    if leave_at.is_none() {
                        session.send_message(&ClientMessage::decode(&[0x69])?)?;
                        writeln!(out, "C {} 69", start.elapsed().as_millis())?;
                        leave_at = Some(Instant::now());
                    }
                    continue;
                }
                ["send", text] => match unhex(text) {
                    Some(frame) => frame,
                    None => {
                        writeln!(out, "ERR bad hex {text}")?;
                        continue;
                    }
                },
                _ => {
                    writeln!(out, "ERR unknown command {line}")?;
                    continue;
                }
            };
            match ClientMessage::decode(&frame) {
                Ok(message) => {
                    session.send_message(&message)?;
                    writeln!(out, "C {} {}", start.elapsed().as_millis(), hex(&frame))?;
                }
                Err(error) => writeln!(out, "ERR {error}: {}", hex(&frame))?,
            }
            out.flush()?;
        }
        match session.next_world_frame(&mut raw) {
            Ok(Some(event)) => {
                let mut text = format!("{event:?}");
                if text.len() > 2000 {
                    let mut cut = 2000;
                    while !text.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    text.truncate(cut);
                    text.push_str("...");
                }
                writeln!(out, "S {} {} {text}", start.elapsed().as_millis(), hex(&raw))?;
                if matches!(event, WorldEvent::LoadComplete) {
                    writeln!(out, "LOADED")?;
                    writeln!(out, "D2GS world loaded.")?;
                }
                out.flush()?;
            }
            Ok(None) => {
                writeln!(out, "CLOSED {}", start.elapsed().as_millis())?;
                break;
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
            Err(error) => {
                writeln!(out, "ERR read {error}")?;
                out.flush()?;
                return Err(error.into());
            }
        }
    }
    out.flush()?;
    Ok(())
}
