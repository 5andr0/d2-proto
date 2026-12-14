//! Imports a character into a realmd realm through its admin API
//! (`POST /admin/accounts`, `POST /admin/chars/import`). The bearer token is read from REALMD_ADMIN_TOKEN or the
//! realm compose `.env` and is never printed; account, password and character go to this console only.

use crate::build::{self, Rng};
use crate::d2s::{Save, VerificationError};
use crate::tables::GameData;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

/// Path of the realm compose `.env` when `--env` is not given.
const ENV_VAR: &str = "D2HERO_REALM_ENV";

fn opt<'a>(opts: &'a [(String, String)], k: &str) -> Option<&'a str> {
    opts.iter().rev().find(|(a, _)| a == k).map(|(_, b)| b.as_str())
}

fn find_env() -> Option<PathBuf> {
    std::env::var_os(ENV_VAR).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn token(opts: &[(String, String)]) -> Result<String, String> {
    if let Ok(t) = std::env::var("REALMD_ADMIN_TOKEN") {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    let p = opt(opts, "env").map(PathBuf::from).or_else(find_env).ok_or("no admin token: set REALMD_ADMIN_TOKEN, pass --env <realm compose .env> or set D2HERO_REALM_ENV")?;
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "REALMD_ADMIN_TOKEN" && !v.trim().is_empty() {
                return Ok(v.trim().trim_matches('"').to_string());
            }
        }
    }
    Err(format!("{} has no REALMD_ADMIN_TOKEN", p.display()))
}

pub fn base64(d: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let Some(e) = b[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[i..i + e]).trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
        i += e + 2;
        if n == 0 || i + n > b.len() {
            break;
        }
        out.extend_from_slice(&b[i..i + n]);
        i += n + 2;
    }
    out
}

/// A minimal HTTP/1.1 POST over plain TCP (the admin API listens on the loopback interface only).
fn post(base: &str, path: &str, token: &str, body: &Value) -> Result<(u16, String), String> {
    let host = base.strip_prefix("http://").ok_or("--admin must be an http:// URL")?.trim_end_matches('/');
    let body = body.to_string();
    let mut s = TcpStream::connect(host).map_err(|e| format!("cannot reach the realm admin API at {host}: {e}"))?;
    s.set_read_timeout(Some(Duration::from_secs(20))).ok();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(req.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).map_err(|e| format!("admin API write: {e}"))?;
    let mut resp = Vec::new();
    s.read_to_end(&mut resp).map_err(|e| format!("admin API read: {e}"))?;
    let split = resp.windows(4).position(|w| w == b"\r\n\r\n").ok_or("admin API: malformed HTTP response")?;
    let head = String::from_utf8_lossy(&resp[..split]).to_string();
    let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).ok_or("admin API: no HTTP status")?;
    let mut payload = resp[split + 4..].to_vec();
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        payload = dechunk(&payload);
    }
    Ok((status, String::from_utf8_lossy(&payload).trim().to_string()))
}

fn letters(rng: &mut Rng, n: usize) -> String {
    rng.token(b"abcdefghijklmnopqrstuvwxyz", n)
}

pub fn run(opts: &[(String, String)], gd: &GameData, src: &str, mut rng: Rng) -> Result<(), String> {
    let admin = opt(opts, "admin").unwrap_or("http://127.0.0.1:18080");
    let tok = token(opts)?;
    let save: Save = if src.to_ascii_lowercase().ends_with(".json") {
        let text = std::fs::read_to_string(src).map_err(|e| format!("{src}: {e}"))?;
        let mut lo: Value = serde_json::from_str(&text).map_err(|e| format!("{src}: {e}"))?;
        let base: String = lo.get("name").and_then(|n| n.as_str()).unwrap_or("Hero").chars().filter(|c| c.is_ascii_alphabetic()).take(9).collect();
        let name = opt(opts, "char").map(str::to_string).unwrap_or_else(|| format!("{base}{}", letters(&mut rng, 15 - base.len().min(9) - 1)));
        lo["name"] = json!(name);
        let seed_rng = Rng::seeded(rng.next());
        let (b, warnings) = build::build_save(gd, &lo, seed_rng)?;
        for w in warnings {
            eprintln!("warning: {w}");
        }
        b.save
    } else {
        let d = std::fs::read(src).map_err(|e| format!("{src}: {e}"))?;
        let mut s = Save::parse(&d, gd)?;
        if let Some(c) = opt(opts, "char") {
            s.set_name(c);
        }
        s
    };
    let char_name = save.name();
    let (save, bytes) = save.encode_verified(gd).map_err(|error| match error {
        VerificationError::Encode(error) | VerificationError::Parse(error) => error,
        VerificationError::ByteMismatch => "the save does not re-encode byte-exact; not importing".into(),
    })?;
    if let Some(o) = opt(opts, "out") {
        std::fs::write(o, &bytes).map_err(|e| format!("{o}: {e}"))?;
    }
    let account = opt(opts, "account").map(str::to_string).unwrap_or_else(|| format!("h{}", rng.token(b"abcdefghijklmnopqrstuvwxyz0123456789", 11)));
    let given_pw = opt(opts, "password").map(str::to_string);
    let password = given_pw.clone().unwrap_or_else(|| rng.token(b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789", 14));
    let (st, body) = post(admin, "/admin/accounts", &tok, &json!({"name": account, "password": password}))?;
    let existing = match st {
        200 | 201 => false,
        409 if opt(opts, "account").is_some() => true,
        _ => return Err(format!("account create: HTTP {st} {body}")),
    };
    let expansion = save.head[36] & 0x20 != 0;
    let (st, body) = post(admin, "/admin/chars/import", &tok, &json!({"account": account, "char": char_name, "expansion": expansion, "d2s": base64(&bytes)}))?;
    if st != 200 && st != 201 {
        return Err(format!(
            "character import: HTTP {st} {body}{}",
            if st == 409 { " (character names are unique across the realm: pass another --char)" } else { "" }
        ));
    }
    println!("account:   {account}{}", if existing { " (existing)" } else { "" });
    if existing && given_pw.is_none() {
        println!("password:  (unchanged)");
    } else {
        println!("password:  {password}");
    }
    println!("character: {char_name} ({}, level {}, {} items, {} bytes)", gd.classes.get(save.class() as usize).map(|c| c.name.as_str()).unwrap_or("?"), save.level(), save.items().len(), bytes.len());
    Ok(())
}
