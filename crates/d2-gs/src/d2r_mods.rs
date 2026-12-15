//! Native D2R 3.4 mod negotiation (0xE9 / 0xEA / 0xEB) and semver validation.
//!
//! Runs on the raw TCP stream immediately after D2RX profile negotiation (when
//! [`crate::d2r::CAP_MOD_PROTOCOL`] is negotiated) and before the `0xAF` greeting:
//! 1. Server sends [`ModManifest`] (`0xE9`) assigning each active server mod a dynamic non-zero
//!    `u16` channel ID (`1..=65535`) together with its `min_version` and `required` flag.
//! 2. Client responds with [`ModHandshake`] (`0xEA`) listing its installed/enabled matching mods
//!    (and an optional client refusal reason).
//! 3. Server validates required mods and semver constraints via [`validate_mod_handshake`] and
//!    replies with [`ModReject`] (`0xEB`): `accepted = true` proceeds to the `0xAF` greeting;
//!    `accepted = false` carries structured missing/outdated mod issues and closes the connection.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::io::{self, Error, ErrorKind, Read};

use crate::layout::{
    d2r_mod_handshake as wire_handshake,
    d2r_mod_manifest as wire_manifest,
    d2r_mod_reject as wire_reject,
};

pub const MOD_MANIFEST: u8 = 0xe9;
pub const MOD_HANDSHAKE: u8 = 0xea;
pub const MOD_REJECT: u8 = 0xeb;
pub const MOD_MESSAGE: u8 = 0xec;

/// Maximum entries allowed in a mod manifest, handshake, or rejection list.
pub const MAX_MOD_MANIFEST_ENTRIES: usize = 256;
/// Maximum UTF-8 byte length for a `mod_id` or version string on the wire.
pub const MAX_MOD_STRING_LEN: usize = 128;
/// Maximum UTF-8 byte length for a client refusal reason in `ModHandshake`.
pub const MAX_REFUSAL_REASON_LEN: usize = 256;
/// Maximum UTF-8 byte length for a summary message in `ModReject`.
pub const MAX_REJECT_MESSAGE_LEN: usize = 512;
/// Maximum payload bytes carried by a single `0xEC` ModMessage frame (16 KiB).
pub const MAX_MOD_MESSAGE_PAYLOAD: usize = 16 * 1024;

fn invalid_data(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}

fn invalid_input(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, msg.into())
}

fn bits_err(err: d2_bits::Error) -> Error {
    Error::new(ErrorKind::InvalidData, err)
}

fn read_exact_vec<R: Read>(stream: &mut R, len: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut buf)?;
    }
    Ok(buf)
}

fn utf8_field(bytes: Vec<u8>, field: &str) -> io::Result<String> {
    String::from_utf8(bytes).map_err(|_| invalid_data(format!("non-UTF-8 {field} in mod handshake")))
}

/// Parsed semantic version (`MAJOR.MINOR.PATCH[-PRERELEASE][+BUILD]`).
///
/// Follows SemVer 2.0.0 precedence: numeric `major`, `minor`, `patch` (with optional `v` prefix
/// and optional `.patch` defaulting to `0`), followed by optional hyphen-separated pre-release
/// identifiers (`1.0.0-alpha < 1.0.0`, numeric identifiers sorted numerically and lower than
/// alphanumeric identifiers). Build metadata (`+...`) is ignored during comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreId {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl SemVer {
    pub fn parse(raw: &str) -> Result<Self, &'static str> {
        let s = raw.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        if s.is_empty() {
            return Err("empty version string");
        }
        // Strip optional +build metadata (validate non-empty if '+' is present).
        let main = match s.split_once('+') {
            Some((before, build)) => {
                if build.is_empty()
                    || !build
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                {
                    return Err("invalid semver build metadata");
                }
                before
            }
            None => s,
        };
        let (core, pre_str) = match main.split_once('-') {
            Some((c, p)) => {
                if p.is_empty() {
                    return Err("empty semver prerelease");
                }
                (c, Some(p))
            }
            None => (main, None),
        };
        let parts: Vec<&str> = core.split('.').collect();
        if !(2..=3).contains(&parts.len()) {
            return Err("semver must have MAJOR.MINOR[.PATCH]");
        }
        let parse_num = |part: &str| -> Result<u64, &'static str> {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err("non-numeric semver component");
            }
            part.parse::<u64>().map_err(|_| "semver component overflow")
        };
        let major = parse_num(parts[0])?;
        let minor = parse_num(parts[1])?;
        let patch = if parts.len() == 3 { parse_num(parts[2])? } else { 0 };
        let mut pre = Vec::new();
        if let Some(pre_str) = pre_str {
            for ident in pre_str.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err("invalid semver prerelease identifier");
                }
                if ident.bytes().all(|b| b.is_ascii_digit()) {
                    let n = ident
                        .parse::<u64>()
                        .map_err(|_| "semver prerelease numeric overflow")?;
                    pre.push(PreId::Numeric(n));
                } else {
                    pre.push(PreId::Alpha(ident.to_owned()));
                }
            }
        }
        Ok(Self { major, minor, patch, pre })
    }
}

/// Compare two semver strings; returns `Err` if either string is not a valid semver.
pub fn compare_semver(a: &str, b: &str) -> Result<Ordering, &'static str> {
    Ok(SemVer::parse(a)?.cmp(&SemVer::parse(b)?))
}

/// Returns `Ok(true)` iff `installed >= min_version` under SemVer precedence.
pub fn version_satisfies_min(installed: &str, min_version: &str) -> Result<bool, &'static str> {
    Ok(compare_semver(installed, min_version)? != Ordering::Less)
}

/// One active server mod advertised in [`ModManifest`] (`0xE9`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModManifestEntry {
    /// Session-scoped non-zero channel ID (`1..=65535`) assigned dynamically by the server.
    pub channel_id: u16,
    pub mod_id: String,
    pub min_version: String,
    pub required: bool,
}

/// S2C `0xE9` active server mod list sent during native D2R handshake.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModManifest {
    pub mods: Vec<ModManifestEntry>,
}

impl ModManifest {
    pub fn validate(&self) -> io::Result<()> {
        if self.mods.len() > MAX_MOD_MANIFEST_ENTRIES {
            return Err(invalid_input("too many entries in ModManifest"));
        }
        let mut seen_channels = HashSet::with_capacity(self.mods.len());
        let mut seen_ids = HashSet::with_capacity(self.mods.len());
        for entry in &self.mods {
            if entry.channel_id == 0 {
                return Err(invalid_input("ModManifest channel_id must be non-zero"));
            }
            if !seen_channels.insert(entry.channel_id) {
                return Err(invalid_input(format!(
                    "duplicate ModManifest channel_id {}",
                    entry.channel_id
                )));
            }
            if entry.mod_id.is_empty() || entry.mod_id.len() > MAX_MOD_STRING_LEN {
                return Err(invalid_input("ModManifest mod_id length must be 1..=128"));
            }
            if !seen_ids.insert(entry.mod_id.as_str()) {
                return Err(invalid_input(format!(
                    "duplicate ModManifest mod_id '{}'",
                    entry.mod_id
                )));
            }
            if entry.min_version.is_empty() || entry.min_version.len() > MAX_MOD_STRING_LEN {
                return Err(invalid_input("ModManifest min_version length must be 1..=128"));
            }
            SemVer::parse(&entry.min_version).map_err(|e| {
                invalid_input(format!(
                    "invalid min_version '{}' for mod '{}': {e}",
                    entry.min_version, entry.mod_id
                ))
            })?;
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let wire = wire_manifest::D2rModManifest {
            header: wire_manifest::Header {
                count: self.mods.len() as u16,
            },
            mods: self
                .mods
                .iter()
                .map(|m| wire_manifest::ModEntry {
                    channel_id: m.channel_id,
                    required: u8::from(m.required),
                    mod_id_len: m.mod_id.len() as u8,
                    mod_id: m.mod_id.as_bytes().to_vec(),
                    min_version_len: m.min_version.len() as u8,
                    min_version: m.min_version.as_bytes().to_vec(),
                })
                .collect(),
            trailing: Vec::new(),
        };
        Ok(wire.encode())
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let wire = wire_manifest::D2rModManifest::decode(data).map_err(bits_err)?;
        if !wire.trailing.is_empty() {
            return Err(invalid_data("trailing bytes after ModManifest"));
        }
        let mut mods = Vec::with_capacity(wire.mods.len());
        for m in wire.mods {
            mods.push(ModManifestEntry {
                channel_id: m.channel_id,
                mod_id: utf8_field(m.mod_id, "mod_id")?,
                min_version: utf8_field(m.min_version, "min_version")?,
                required: m.required != 0,
            });
        }
        let manifest = Self { mods };
        manifest.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(manifest)
    }

    /// Reads one exact `0xE9` ModManifest frame from `stream` without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; 3];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != MOD_MANIFEST {
            return Err(invalid_data(format!(
                "expected ModManifest opcode 0x{:02X}, got 0x{:02X}",
                MOD_MANIFEST, hdr[0]
            )));
        }
        let count = u16::from_le_bytes([hdr[1], hdr[2]]) as usize;
        if count > MAX_MOD_MANIFEST_ENTRIES {
            return Err(invalid_data("ModManifest entry count exceeds limit"));
        }
        let mut raw = Vec::with_capacity(3 + count * 16);
        raw.extend_from_slice(&hdr);
        for _ in 0..count {
            let mut fixed = [0u8; 4];
            stream.read_exact(&mut fixed)?;
            let mod_id_len = fixed[3] as usize;
            if mod_id_len == 0 || mod_id_len > MAX_MOD_STRING_LEN {
                return Err(invalid_data("invalid ModManifest mod_id_len"));
            }
            raw.extend_from_slice(&fixed);
            raw.extend_from_slice(&read_exact_vec(stream, mod_id_len)?);
            let mut ver_len_buf = [0u8; 1];
            stream.read_exact(&mut ver_len_buf)?;
            let min_version_len = ver_len_buf[0] as usize;
            if min_version_len == 0 || min_version_len > MAX_MOD_STRING_LEN {
                return Err(invalid_data("invalid ModManifest min_version_len"));
            }
            raw.push(ver_len_buf[0]);
            raw.extend_from_slice(&read_exact_vec(stream, min_version_len)?);
        }
        Self::decode(&raw)
    }
}

/// One client-installed mod reported in [`ModHandshake`] (`0xEA`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientModEntry {
    pub mod_id: String,
    pub version: String,
}

/// C2S `0xEA` mod handshake response sent immediately after [`ModManifest`] (`0xE9`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModHandshake {
    pub mods: Vec<ClientModEntry>,
    pub refusal_reason: Option<String>,
}

impl ModHandshake {
    pub fn validate(&self) -> io::Result<()> {
        if self.mods.len() > MAX_MOD_MANIFEST_ENTRIES {
            return Err(invalid_input("too many entries in ModHandshake"));
        }
        if let Some(reason) = &self.refusal_reason
            && reason.len() > MAX_REFUSAL_REASON_LEN
        {
            return Err(invalid_input("ModHandshake refusal_reason exceeds 256 bytes"));
        }
        let mut seen = HashSet::with_capacity(self.mods.len());
        for entry in &self.mods {
            if entry.mod_id.is_empty() || entry.mod_id.len() > MAX_MOD_STRING_LEN {
                return Err(invalid_input("ModHandshake mod_id length must be 1..=128"));
            }
            if !seen.insert(entry.mod_id.as_str()) {
                return Err(invalid_input(format!(
                    "duplicate ModHandshake mod_id '{}'",
                    entry.mod_id
                )));
            }
            if entry.version.is_empty() || entry.version.len() > MAX_MOD_STRING_LEN {
                return Err(invalid_input("ModHandshake version length must be 1..=128"));
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let reason_bytes = self
            .refusal_reason
            .as_deref()
            .unwrap_or("")
            .as_bytes()
            .to_vec();
        let wire = wire_handshake::D2rModHandshake {
            header: wire_handshake::Header {
                count: self.mods.len() as u16,
                refusal_reason_len: reason_bytes.len() as u16,
            },
            refusal_reason: reason_bytes,
            mods: self
                .mods
                .iter()
                .map(|m| wire_handshake::ClientMod {
                    mod_id_len: m.mod_id.len() as u8,
                    mod_id: m.mod_id.as_bytes().to_vec(),
                    version_len: m.version.len() as u8,
                    version: m.version.as_bytes().to_vec(),
                })
                .collect(),
            trailing: Vec::new(),
        };
        Ok(wire.encode())
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let wire = wire_handshake::D2rModHandshake::decode(data).map_err(bits_err)?;
        if !wire.trailing.is_empty() {
            return Err(invalid_data("trailing bytes after ModHandshake"));
        }
        let refusal_reason = if wire.refusal_reason.is_empty() {
            None
        } else {
            Some(utf8_field(wire.refusal_reason, "refusal_reason")?)
        };
        let mut mods = Vec::with_capacity(wire.mods.len());
        for m in wire.mods {
            mods.push(ClientModEntry {
                mod_id: utf8_field(m.mod_id, "mod_id")?,
                version: utf8_field(m.version, "version")?,
            });
        }
        let handshake = Self { mods, refusal_reason };
        handshake.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(handshake)
    }

    /// Reads one exact `0xEA` ModHandshake frame from `stream` without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; 5];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != MOD_HANDSHAKE {
            return Err(invalid_data(format!(
                "expected ModHandshake opcode 0x{:02X}, got 0x{:02X}",
                MOD_HANDSHAKE, hdr[0]
            )));
        }
        let count = u16::from_le_bytes([hdr[1], hdr[2]]) as usize;
        let reason_len = u16::from_le_bytes([hdr[3], hdr[4]]) as usize;
        if count > MAX_MOD_MANIFEST_ENTRIES || reason_len > MAX_REFUSAL_REASON_LEN {
            return Err(invalid_data("ModHandshake header bounds exceeded"));
        }
        let mut raw = Vec::with_capacity(5 + reason_len + count * 16);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, reason_len)?);
        for _ in 0..count {
            let mut id_len = [0u8; 1];
            stream.read_exact(&mut id_len)?;
            if id_len[0] == 0 || usize::from(id_len[0]) > MAX_MOD_STRING_LEN {
                return Err(invalid_data("invalid ModHandshake mod_id_len"));
            }
            raw.push(id_len[0]);
            raw.extend_from_slice(&read_exact_vec(stream, usize::from(id_len[0]))?);
            let mut ver_len = [0u8; 1];
            stream.read_exact(&mut ver_len)?;
            if ver_len[0] == 0 || usize::from(ver_len[0]) > MAX_MOD_STRING_LEN {
                return Err(invalid_data("invalid ModHandshake version_len"));
            }
            raw.push(ver_len[0]);
            raw.extend_from_slice(&read_exact_vec(stream, usize::from(ver_len[0]))?);
        }
        Self::decode(&raw)
    }
}

/// Structured reason a required mod failed handshake validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModRejectReason {
    Missing = 0,
    Outdated = 1,
    InvalidVersion = 2,
    ClientRefused = 3,
}

impl ModRejectReason {
    fn from_wire(value: u8) -> io::Result<Self> {
        match value {
            0 => Ok(Self::Missing),
            1 => Ok(Self::Outdated),
            2 => Ok(Self::InvalidVersion),
            3 => Ok(Self::ClientRefused),
            _ => Err(invalid_data("unknown ModRejectReason")),
        }
    }
}

/// One missing/outdated/incompatible mod reported in [`ModReject`] (`0xEB`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModRejectIssue {
    pub reason: ModRejectReason,
    pub mod_id: String,
    pub min_version: String,
    pub client_version: String,
}

/// S2C `0xEB` mod handshake outcome (`accepted = true` proceeds to `0xAF`; `false` closes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModReject {
    pub accepted: bool,
    pub message: String,
    pub issues: Vec<ModRejectIssue>,
}

impl ModReject {
    pub fn accepted() -> Self {
        Self {
            accepted: true,
            message: String::new(),
            issues: Vec::new(),
        }
    }

    pub fn rejected(message: impl Into<String>, issues: Vec<ModRejectIssue>) -> Self {
        let mut msg = message.into();
        if msg.len() > MAX_REJECT_MESSAGE_LEN {
            let mut end = MAX_REJECT_MESSAGE_LEN;
            while !msg.is_char_boundary(end) {
                end -= 1;
            }
            msg.truncate(end);
        }
        Self {
            accepted: false,
            message: msg,
            issues,
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.issues.len() > MAX_MOD_MANIFEST_ENTRIES {
            return Err(invalid_input("too many issues in ModReject"));
        }
        if self.message.len() > MAX_REJECT_MESSAGE_LEN {
            return Err(invalid_input("ModReject message exceeds 512 bytes"));
        }
        if self.accepted && (!self.issues.is_empty() || !self.message.is_empty()) {
            return Err(invalid_input("accepted ModReject must not carry issues or message"));
        }
        for issue in &self.issues {
            if issue.mod_id.len() > MAX_MOD_STRING_LEN
                || issue.min_version.len() > MAX_MOD_STRING_LEN
                || issue.client_version.len() > MAX_MOD_STRING_LEN
            {
                return Err(invalid_input("ModReject issue string exceeds 128 bytes"));
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let msg_bytes = self.message.as_bytes().to_vec();
        let wire = wire_reject::D2rModReject {
            header: wire_reject::Header {
                status: u8::from(!self.accepted),
                count: self.issues.len() as u16,
                message_len: msg_bytes.len() as u16,
            },
            message: msg_bytes,
            issues: self
                .issues
                .iter()
                .map(|i| wire_reject::ModIssue {
                    reason: i.reason as u8,
                    mod_id_len: i.mod_id.len() as u8,
                    mod_id: i.mod_id.as_bytes().to_vec(),
                    min_version_len: i.min_version.len() as u8,
                    min_version: i.min_version.as_bytes().to_vec(),
                    client_version_len: i.client_version.len() as u8,
                    client_version: i.client_version.as_bytes().to_vec(),
                })
                .collect(),
            trailing: Vec::new(),
        };
        Ok(wire.encode())
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let wire = wire_reject::D2rModReject::decode(data).map_err(bits_err)?;
        if !wire.trailing.is_empty() {
            return Err(invalid_data("trailing bytes after ModReject"));
        }
        let accepted = wire.header.status == 0;
        let message = utf8_field(wire.message, "message")?;
        let mut issues = Vec::with_capacity(wire.issues.len());
        for i in wire.issues {
            issues.push(ModRejectIssue {
                reason: ModRejectReason::from_wire(i.reason)?,
                mod_id: utf8_field(i.mod_id, "mod_id")?,
                min_version: utf8_field(i.min_version, "min_version")?,
                client_version: utf8_field(i.client_version, "client_version")?,
            });
        }
        let outcome = Self { accepted, message, issues };
        outcome.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(outcome)
    }

    /// Reads one exact `0xEB` ModReject frame from `stream` without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; 6];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != MOD_REJECT {
            return Err(invalid_data(format!(
                "expected ModReject opcode 0x{:02X}, got 0x{:02X}",
                MOD_REJECT, hdr[0]
            )));
        }
        let count = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
        let msg_len = u16::from_le_bytes([hdr[4], hdr[5]]) as usize;
        if hdr[1] > 1 || count > MAX_MOD_MANIFEST_ENTRIES || msg_len > MAX_REJECT_MESSAGE_LEN {
            return Err(invalid_data("ModReject header bounds exceeded"));
        }
        let mut raw = Vec::with_capacity(6 + msg_len + count * 24);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, msg_len)?);
        for _ in 0..count {
            let mut prefix = [0u8; 2];
            stream.read_exact(&mut prefix)?;
            let id_len = usize::from(prefix[1]);
            if id_len > MAX_MOD_STRING_LEN {
                return Err(invalid_data("ModReject mod_id_len exceeds limit"));
            }
            raw.extend_from_slice(&prefix);
            raw.extend_from_slice(&read_exact_vec(stream, id_len)?);

            let mut min_len = [0u8; 1];
            stream.read_exact(&mut min_len)?;
            if usize::from(min_len[0]) > MAX_MOD_STRING_LEN {
                return Err(invalid_data("ModReject min_version_len exceeds limit"));
            }
            raw.push(min_len[0]);
            raw.extend_from_slice(&read_exact_vec(stream, usize::from(min_len[0]))?);

            let mut cli_len = [0u8; 1];
            stream.read_exact(&mut cli_len)?;
            if usize::from(cli_len[0]) > MAX_MOD_STRING_LEN {
                return Err(invalid_data("ModReject client_version_len exceeds limit"));
            }
            raw.push(cli_len[0]);
            raw.extend_from_slice(&read_exact_vec(stream, usize::from(cli_len[0]))?);
        }
        Self::decode(&raw)
    }
}

/// Error returned by client-side D2R mod negotiation.
#[derive(Debug)]
pub enum ModNegotiationError {
    /// Server rejected the client's installed mods with structured issues.
    Rejected(ModReject),
    /// Underlying transport or framing error.
    Io(io::Error),
}

impl fmt::Display for ModNegotiationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(r) => {
                if !r.message.is_empty() {
                    write!(f, "{}", r.message)
                } else {
                    write!(f, "server rejected client mods ({} issue(s))", r.issues.len())
                }
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ModNegotiationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(_) => None,
            Self::Io(err) => Some(err),
        }
    }
}

impl From<io::Error> for ModNegotiationError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Validate a client's [`ModHandshake`] against the server's active [`ModManifest`].
pub fn validate_mod_handshake(server: &ModManifest, client: &ModHandshake) -> ModReject {
    if let Some(reason) = client.refusal_reason.as_deref().filter(|s| !s.is_empty()) {
        return ModReject::rejected(
            format!("Client refused mod handshake: {reason}"),
            vec![ModRejectIssue {
                reason: ModRejectReason::ClientRefused,
                mod_id: String::new(),
                min_version: String::new(),
                client_version: String::new(),
            }],
        );
    }

    let client_map: BTreeMap<&str, &str> = client
        .mods
        .iter()
        .map(|m| (m.mod_id.as_str(), m.version.as_str()))
        .collect();

    let mut issues = Vec::new();
    let mut parts = Vec::new();
    for required_mod in &server.mods {
        if !required_mod.required {
            continue;
        }
        match client_map.get(required_mod.mod_id.as_str()) {
            None => {
                parts.push(format!(
                    "{} (>= {}, missing)",
                    required_mod.mod_id, required_mod.min_version
                ));
                issues.push(ModRejectIssue {
                    reason: ModRejectReason::Missing,
                    mod_id: required_mod.mod_id.clone(),
                    min_version: required_mod.min_version.clone(),
                    client_version: String::new(),
                });
            }
            Some(&installed) => match version_satisfies_min(installed, &required_mod.min_version) {
                Ok(true) => {}
                Ok(false) => {
                    parts.push(format!(
                        "{} (>= {}, installed {})",
                        required_mod.mod_id, required_mod.min_version, installed
                    ));
                    issues.push(ModRejectIssue {
                        reason: ModRejectReason::Outdated,
                        mod_id: required_mod.mod_id.clone(),
                        min_version: required_mod.min_version.clone(),
                        client_version: installed.to_owned(),
                    });
                }
                Err(_) => {
                    parts.push(format!(
                        "{} (>= {}, invalid version '{}')",
                        required_mod.mod_id, required_mod.min_version, installed
                    ));
                    issues.push(ModRejectIssue {
                        reason: ModRejectReason::InvalidVersion,
                        mod_id: required_mod.mod_id.clone(),
                        min_version: required_mod.min_version.clone(),
                        client_version: installed.to_owned(),
                    });
                }
            },
        }
    }

    if issues.is_empty() {
        ModReject::accepted()
    } else {
        ModReject::rejected(
            format!("Required server mods missing or outdated: {}", parts.join(", ")),
            issues,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn semver_ordering_handles_release_prerelease_and_build() {
        assert_eq!(compare_semver("1.0.0", "1.0.0").unwrap(), Ordering::Equal);
        assert_eq!(compare_semver("v1.2.0+build42", "1.2").unwrap(), Ordering::Equal);
        assert_eq!(compare_semver("1.2.3", "1.2.4").unwrap(), Ordering::Less);
        assert_eq!(compare_semver("1.10.0", "1.2.0").unwrap(), Ordering::Greater);
        assert_eq!(compare_semver("2.0.0-alpha.1", "2.0.0-alpha.2").unwrap(), Ordering::Less);
        assert_eq!(compare_semver("2.0.0-alpha.2", "2.0.0-alpha.10").unwrap(), Ordering::Less);
        assert_eq!(compare_semver("2.0.0-rc.1", "2.0.0").unwrap(), Ordering::Less);
        assert!(version_satisfies_min("1.3.0", "1.2.5").unwrap());
        assert!(!version_satisfies_min("1.2.4", "1.2.5").unwrap());
        assert!(SemVer::parse("not-a-version").is_err());
    }

    #[test]
    fn manifest_handshake_and_reject_roundtrip_without_overreading() {
        let manifest = ModManifest {
            mods: vec![
                ModManifestEntry {
                    channel_id: 1,
                    mod_id: "custom-loot".into(),
                    min_version: "1.2.0".into(),
                    required: true,
                },
                ModManifestEntry {
                    channel_id: 2,
                    mod_id: "optional-hud".into(),
                    min_version: "0.1.0".into(),
                    required: false,
                },
            ],
        };
        let mut bytes = manifest.encode().unwrap();
        bytes.extend_from_slice(&[0xAF, 0x01]);
        let mut cur = Cursor::new(bytes);
        let decoded = ModManifest::read_from(&mut cur).unwrap();
        assert_eq!(decoded, manifest);
        let mut tail = [0u8; 2];
        cur.read_exact(&mut tail).unwrap();
        assert_eq!(tail, [0xAF, 0x01]);

        let handshake = ModHandshake {
            mods: vec![ClientModEntry {
                mod_id: "custom-loot".into(),
                version: "1.1.0".into(),
            }],
            refusal_reason: None,
        };
        let mut hbytes = handshake.encode().unwrap();
        hbytes.push(0x99);
        let mut hcur = Cursor::new(hbytes);
        let hdec = ModHandshake::read_from(&mut hcur).unwrap();
        assert_eq!(hdec, handshake);
        assert_eq!(hcur.position() as usize, hcur.get_ref().len() - 1);

        let reject = validate_mod_handshake(&manifest, &handshake);
        assert!(!reject.accepted);
        assert_eq!(reject.issues.len(), 1);
        assert_eq!(reject.issues[0].reason, ModRejectReason::Outdated);
        assert_eq!(reject.issues[0].mod_id, "custom-loot");
        assert_eq!(reject.issues[0].min_version, "1.2.0");
        assert_eq!(reject.issues[0].client_version, "1.1.0");

        let mut rbytes = reject.encode().unwrap();
        rbytes.extend_from_slice(&[0xAF, 0x01]);
        let mut rcur = Cursor::new(rbytes);
        let rdec = ModReject::read_from(&mut rcur).unwrap();
        assert_eq!(rdec, reject);
        let mut rtail = [0u8; 2];
        rcur.read_exact(&mut rtail).unwrap();
        assert_eq!(rtail, [0xAF, 0x01]);

        let ok_handshake = ModHandshake {
            mods: vec![ClientModEntry {
                mod_id: "custom-loot".into(),
                version: "1.2.0".into(),
            }],
            refusal_reason: None,
        };
        let accepted = validate_mod_handshake(&manifest, &ok_handshake);
        assert!(accepted.accepted);
        assert!(accepted.issues.is_empty());
        assert_eq!(ModReject::decode(&accepted.encode().unwrap()).unwrap(), accepted);
    }
}
