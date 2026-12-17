//! Realm eligibility proof wire handshake carried over a single `0xED` D2GS opcode (format v2).
//!
//! One opcode ([`PROOF_OPCODE`] = `0xED`) carries three frames distinguished by a one-byte action
//! discriminator (second byte), all multi-byte integers little-endian:
//! - [`PROOF_ACTION_CHALLENGE`] (`1`, server -> client): [`ProofChallenge`], fixed 38-byte frame:
//!   `ED 01 | version=2 | flags=0 | ttl_secs u16 | nonce [32]`.
//!   The `nonce` comes from `bnet_crypt_vm::PendingLogin::nonce()`. Format v2 drops the legacy
//!   `audience` field because `bnet-crypt-vm` binds proofs directly to `(nonce, tls_exporter)`.
//! - [`PROOF_ACTION_PRESENTATION`] (`2`, client -> server): [`ProofPresentation`]:
//!   `ED 02 | version=2 | flags=0 | proof_len u16 (=4125) | token_len u16 (1..=4096) |
//!    machine_hash [20] | proof [proof_len] | token [token_len]`.
//!   Carries the raw 20-byte binary `machine_hash` (never hex text), fixed 4125-byte VM proof
//!   blob, and variable-length encrypted token (`1..=4096` bytes). The credential signature never
//!   leaves the client.
//! - [`PROOF_ACTION_RESULT`] (`3`, server -> client): [`ProofResult`]:
//!   `ED 03 | status u8 | detail_len u16 (0..=256) | detail [detail_len]`.
//!   Only [`ProofStatus::Accepted`] permits the session to proceed; every other status closes
//!   immediately with zero fallback.
//!
//! Format version 1 is refused with [`ProofStatus::VersionMismatch`], with no fallback.
//!
//! The handshake runs over an authenticated TLS 1.3 stream (`ALPN = "d2-realm-proof/1"`, session
//! tickets disabled) immediately after `D2RX` profile negotiation whenever
//! [`crate::d2r::CAP_REALM_PROOF`] is negotiated, and before any mod handshake (`0xE9..0xEB`) or
//! D2GS greeting (`0xAF`). The TLS exporter channel binding is derived locally on both ends and
//! never transmitted on the wire.

use std::fmt;
use std::io::{self, Error, ErrorKind, Read};

/// Single D2GS opcode shared by every realm proof frame.
pub const PROOF_OPCODE: u8 = 0xed;
/// Action discriminator (second byte): server eligibility challenge.
pub const PROOF_ACTION_CHALLENGE: u8 = 1;
/// Action discriminator (second byte): client credential presentation.
pub const PROOF_ACTION_PRESENTATION: u8 = 2;
/// Action discriminator (second byte): server verification result.
pub const PROOF_ACTION_RESULT: u8 = 3;

/// Explicit wire format version for `0xED` realm proof frames. Version 1 is refused with no fallback.
pub const PROOF_PROTOCOL_VERSION: u8 = 2;
/// Fixed byte length of a `bnet-crypt-vm` credential proof blob (`PreparedLogin::prove` output).
pub const PROOF_SIZE: usize = 4125;
/// Maximum byte length of the encrypted token (`bnet_crypt_vm::MAX_TOKEN`).
pub const MAX_TOKEN_LEN: usize = 4096;
/// Fixed byte length of the raw binary machine hash (`bnet_crypt_vm::MACHINE_HASH_SIZE`).
pub const MACHINE_HASH_SIZE: usize = 20;
/// Maximum challenge TTL advertised in [`ProofChallenge::ttl_secs`].
pub const MAX_PROOF_TTL_SECS: u16 = 300;
/// Maximum UTF-8 byte length of [`ProofResult::detail`].
pub const MAX_PROOF_DETAIL_LEN: usize = 256;

/// Exact byte length of a v2 [`ProofChallenge`] frame (`2 + 1 + 1 + 2 + 32 = 38`).
pub const CHALLENGE_LEN: usize = 38;
/// Fixed header length of a v2 [`ProofPresentation`] frame (`2 + 1 + 1 + 2 + 2 + 20 = 28`).
pub const PRESENTATION_HEADER_LEN: usize = 28;
const RESULT_HEADER_LEN: usize = 5;

/// User-facing message for expired Battle.net sessions (`ProofStatus::SessionExpired`).
pub const SESSION_EXPIRED_MESSAGE: &str = "Your Battle.net session has expired. Start Diablo II: Resurrected once through the Battle.net app to refresh it.";

fn invalid_data(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}

fn invalid_input(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, msg.into())
}

fn version_mismatch_err(actual: u8) -> Error {
    Error::new(
        ErrorKind::Unsupported,
        format!(
            "unsupported realm proof version {actual} (expected {PROOF_PROTOCOL_VERSION})"
        ),
    )
}

fn read_exact_vec<R: Read>(stream: &mut R, len: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut buf)?;
    }
    Ok(buf)
}

fn utf8_field(bytes: Vec<u8>, field: &str) -> io::Result<String> {
    String::from_utf8(bytes)
        .map_err(|_| invalid_data(format!("non-UTF-8 {field} in realm proof frame")))
}

/// Realm eligibility proof challenge (`0xED`, action [`PROOF_ACTION_CHALLENGE`], server -> client).
///
/// Format v2 fixed layout (38 bytes, little-endian):
/// `ED 01 | version u8 (= 2) | flags u8 (= 0) | ttl_secs u16 (1..=300) | nonce [32]`.
/// Format v2 drops the legacy `audience` field because `bnet-crypt-vm` no longer uses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofChallenge {
    pub version: u8,
    pub flags: u8,
    pub ttl_secs: u16,
    pub nonce: [u8; 32],
}

impl ProofChallenge {
    pub fn new(ttl_secs: u16, nonce: [u8; 32]) -> Self {
        Self {
            version: PROOF_PROTOCOL_VERSION,
            flags: 0,
            ttl_secs,
            nonce,
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.version != PROOF_PROTOCOL_VERSION {
            return Err(invalid_input(format!(
                "unsupported ProofChallenge version {} (expected {PROOF_PROTOCOL_VERSION})",
                self.version
            )));
        }
        if self.flags != 0 {
            return Err(invalid_input("ProofChallenge reserved flags must be zero"));
        }
        if self.ttl_secs == 0 || self.ttl_secs > MAX_PROOF_TTL_SECS {
            return Err(invalid_input("ProofChallenge ttl_secs must be 1..=300"));
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<[u8; CHALLENGE_LEN]> {
        self.validate()?;
        let mut out = [0u8; CHALLENGE_LEN];
        out[0] = PROOF_OPCODE;
        out[1] = PROOF_ACTION_CHALLENGE;
        out[2] = self.version;
        out[3] = self.flags;
        out[4..6].copy_from_slice(&self.ttl_secs.to_le_bytes());
        out[6..38].copy_from_slice(&self.nonce);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() < 4 {
            return Err(invalid_data("short ProofChallenge frame"));
        }
        if data[0] != PROOF_OPCODE || data[1] != PROOF_ACTION_CHALLENGE {
            return Err(invalid_data("not a ProofChallenge frame"));
        }
        if data[2] != PROOF_PROTOCOL_VERSION {
            return Err(version_mismatch_err(data[2]));
        }
        if data.len() != CHALLENGE_LEN {
            return Err(invalid_data("ProofChallenge length mismatch or trailing bytes"));
        }
        let mut nonce = [0u8; 32];
        nonce.copy_from_slice(&data[6..38]);
        let challenge = Self {
            version: data[2],
            flags: data[3],
            ttl_secs: u16::from_le_bytes([data[4], data[5]]),
            nonce,
        };
        challenge.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(challenge)
    }

    /// Reads one exact v2 ProofChallenge frame (38 bytes) without over-reading past its end.
    /// Rejects format v1 immediately on the 4-byte prefix with [`ErrorKind::Unsupported`].
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut prefix = [0u8; 4];
        stream.read_exact(&mut prefix)?;
        if prefix[0] != PROOF_OPCODE {
            return Err(invalid_data(format!(
                "expected realm proof opcode 0x{PROOF_OPCODE:02X}, got 0x{:02X}",
                prefix[0]
            )));
        }
        if prefix[1] != PROOF_ACTION_CHALLENGE {
            return Err(invalid_data(format!(
                "expected ProofChallenge action {PROOF_ACTION_CHALLENGE}, got {}",
                prefix[1]
            )));
        }
        if prefix[2] != PROOF_PROTOCOL_VERSION {
            return Err(version_mismatch_err(prefix[2]));
        }
        let mut raw = [0u8; CHALLENGE_LEN];
        raw[..4].copy_from_slice(&prefix);
        stream.read_exact(&mut raw[4..])?;
        Self::decode(&raw)
    }
}

/// Realm credential presentation (`0xED`, action [`PROOF_ACTION_PRESENTATION`], client -> server).
///
/// Format v2 layout (all integers little-endian):
/// `ED 02 | version u8 (= 2) | flags u8 (= 0) | proof_len u16 (= 4125) |
///  token_len u16 (1..=4096) | machine_hash [20] | proof [proof_len] | token [token_len]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofPresentation {
    pub version: u8,
    pub flags: u8,
    pub machine_hash: [u8; MACHINE_HASH_SIZE],
    pub proof: Vec<u8>,
    pub token: Vec<u8>,
}

impl ProofPresentation {
    pub fn new(
        proof: Vec<u8>,
        token: Vec<u8>,
        machine_hash: [u8; MACHINE_HASH_SIZE],
    ) -> Self {
        Self {
            version: PROOF_PROTOCOL_VERSION,
            flags: 0,
            machine_hash,
            proof,
            token,
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.version != PROOF_PROTOCOL_VERSION {
            return Err(invalid_input(format!(
                "unsupported ProofPresentation version {} (expected {PROOF_PROTOCOL_VERSION})",
                self.version
            )));
        }
        if self.flags != 0 {
            return Err(invalid_input("ProofPresentation reserved flags must be zero"));
        }
        if self.proof.len() != PROOF_SIZE {
            return Err(invalid_input(
                "ProofPresentation proof must be exactly PROOF_SIZE bytes",
            ));
        }
        if self.token.is_empty() || self.token.len() > MAX_TOKEN_LEN {
            return Err(invalid_input(
                "ProofPresentation token length must be 1..=4096 bytes",
            ));
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let proof_len = self.proof.len() as u16;
        let token_len = self.token.len() as u16;
        let mut out = Vec::with_capacity(
            PRESENTATION_HEADER_LEN + self.proof.len() + self.token.len(),
        );
        out.push(PROOF_OPCODE);
        out.push(PROOF_ACTION_PRESENTATION);
        out.push(self.version);
        out.push(self.flags);
        out.extend_from_slice(&proof_len.to_le_bytes());
        out.extend_from_slice(&token_len.to_le_bytes());
        out.extend_from_slice(&self.machine_hash);
        out.extend_from_slice(&self.proof);
        out.extend_from_slice(&self.token);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() < 4 {
            return Err(invalid_data("short ProofPresentation frame"));
        }
        if data[0] != PROOF_OPCODE || data[1] != PROOF_ACTION_PRESENTATION {
            return Err(invalid_data("not a ProofPresentation frame"));
        }
        if data[2] != PROOF_PROTOCOL_VERSION {
            return Err(version_mismatch_err(data[2]));
        }
        if data.len() < PRESENTATION_HEADER_LEN {
            return Err(invalid_data("short ProofPresentation header"));
        }
        let proof_len = usize::from(u16::from_le_bytes([data[4], data[5]]));
        let token_len = usize::from(u16::from_le_bytes([data[6], data[7]]));
        if proof_len != PROOF_SIZE {
            return Err(invalid_data("invalid ProofPresentation proof_len"));
        }
        if token_len == 0 || token_len > MAX_TOKEN_LEN {
            return Err(invalid_data("invalid ProofPresentation token_len"));
        }
        let expected_len = PRESENTATION_HEADER_LEN + proof_len + token_len;
        if data.len() != expected_len {
            return Err(invalid_data(
                "ProofPresentation length mismatch or trailing bytes",
            ));
        }
        let mut machine_hash = [0u8; MACHINE_HASH_SIZE];
        machine_hash.copy_from_slice(&data[8..28]);
        let proof_end = PRESENTATION_HEADER_LEN + proof_len;
        let pres = Self {
            version: data[2],
            flags: data[3],
            machine_hash,
            proof: data[PRESENTATION_HEADER_LEN..proof_end].to_vec(),
            token: data[proof_end..].to_vec(),
        };
        pres.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(pres)
    }

    /// Reads one exact v2 ProofPresentation frame without over-reading past its end.
    /// Rejects format v1 immediately on the 4-byte prefix with [`ErrorKind::Unsupported`].
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut prefix = [0u8; 4];
        stream.read_exact(&mut prefix)?;
        if prefix[0] != PROOF_OPCODE {
            return Err(invalid_data(format!(
                "expected realm proof opcode 0x{PROOF_OPCODE:02X}, got 0x{:02X}",
                prefix[0]
            )));
        }
        if prefix[1] != PROOF_ACTION_PRESENTATION {
            return Err(invalid_data(format!(
                "expected ProofPresentation action {PROOF_ACTION_PRESENTATION}, got {}",
                prefix[1]
            )));
        }
        if prefix[2] != PROOF_PROTOCOL_VERSION {
            return Err(version_mismatch_err(prefix[2]));
        }
        let mut hdr = [0u8; PRESENTATION_HEADER_LEN];
        hdr[..4].copy_from_slice(&prefix);
        stream.read_exact(&mut hdr[4..])?;
        if hdr[3] != 0 {
            return Err(invalid_data("ProofPresentation reserved flags must be zero"));
        }
        let proof_len = usize::from(u16::from_le_bytes([hdr[4], hdr[5]]));
        let token_len = usize::from(u16::from_le_bytes([hdr[6], hdr[7]]));
        if proof_len != PROOF_SIZE {
            return Err(invalid_data("invalid ProofPresentation proof_len"));
        }
        if token_len == 0 || token_len > MAX_TOKEN_LEN {
            return Err(invalid_data("invalid ProofPresentation token_len"));
        }
        let mut raw = Vec::with_capacity(PRESENTATION_HEADER_LEN + proof_len + token_len);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, proof_len)?);
        raw.extend_from_slice(&read_exact_vec(stream, token_len)?);
        Self::decode(&raw)
    }
}

/// Wire status code carried by [`ProofResult`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ProofStatus {
    Accepted = 0,
    Malformed = 1,
    VersionMismatch = 2,
    UnknownOrReplayedNonce = 3,
    Expired = 4,
    InvalidProof = 5,
    ChannelBindingMismatch = 6,
    AudienceMismatch = 7,
    DuplicateIdentity = 8,
    InternalError = 9,
    /// Battle.net cookie/token session expired (`bnet-crypt-vm` `STATUS_EXPIRED = 3`).
    SessionExpired = 10,
    /// Account lacks a required entitlement (e.g. `ROTW_DLC` for Reign of the Warlock or wrong game id).
    EntitlementMissing = 11,
    /// Server verification concurrency limit reached (`bnet-crypt-vm` `STATUS_BUSY = 7`); retry later.
    Busy = 12,
}

impl ProofStatus {
    pub fn from_wire(value: u8) -> io::Result<Self> {
        match value {
            0 => Ok(Self::Accepted),
            1 => Ok(Self::Malformed),
            2 => Ok(Self::VersionMismatch),
            3 => Ok(Self::UnknownOrReplayedNonce),
            4 => Ok(Self::Expired),
            5 => Ok(Self::InvalidProof),
            6 => Ok(Self::ChannelBindingMismatch),
            7 => Ok(Self::AudienceMismatch),
            8 => Ok(Self::DuplicateIdentity),
            9 => Ok(Self::InternalError),
            10 => Ok(Self::SessionExpired),
            11 => Ok(Self::EntitlementMissing),
            12 => Ok(Self::Busy),
            _ => Err(invalid_data("unknown ProofStatus")),
        }
    }

    /// Map every `bnet-crypt-vm` 0.5.0 status code (`0..=7`) to its wire [`ProofStatus`].
    ///
    /// - `0` (`STATUS_OK`) -> [`Self::Accepted`]
    /// - `1` (`STATUS_NO_ENTRY`) -> [`Self::InvalidProof`]
    /// - `2` (`STATUS_INVALID_SIGNATURE`) -> [`Self::InvalidProof`]
    /// - `3` (`STATUS_EXPIRED`) -> [`Self::SessionExpired`]
    /// - `4` (`STATUS_WRONG_GAME_ID`) -> [`Self::EntitlementMissing`]
    /// - `5` (`STATUS_DECRYPT_FAILED`) -> [`Self::InvalidProof`]
    /// - `6` (`STATUS_INVALID`) -> [`Self::InvalidProof`]
    /// - `7` (`STATUS_BUSY`) -> [`Self::Busy`]
    /// - any other code -> [`Self::InternalError`]
    pub const fn from_vm_status(code: u32) -> Self {
        match code {
            0 => Self::Accepted,
            1 | 2 | 5 | 6 => Self::InvalidProof,
            3 => Self::SessionExpired,
            4 => Self::EntitlementMissing,
            7 => Self::Busy,
            _ => Self::InternalError,
        }
    }

    /// Human-readable detail message for a non-zero `bnet-crypt-vm` status code.
    pub const fn vm_status_detail(code: u32) -> &'static str {
        match code {
            0 => "",
            1 => "no session entry for this game",
            2 => "credential proof or signature invalid",
            3 => SESSION_EXPIRED_MESSAGE,
            4 => "session is not entitled for this game",
            5 => "token could not be opened with supplied machine hash",
            6 => "invalid proof input or challenge expired/reused",
            7 => "server login verification busy; please retry",
            _ => "unexpected verification error",
        }
    }
}

/// Realm eligibility proof verification outcome (`0xED`, action [`PROOF_ACTION_RESULT`],
/// server -> client).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofResult {
    pub status: ProofStatus,
    pub detail: String,
}

impl ProofResult {
    pub fn accepted() -> Self {
        Self {
            status: ProofStatus::Accepted,
            detail: String::new(),
        }
    }

    pub fn rejected(status: ProofStatus, detail: impl Into<String>) -> Self {
        debug_assert_ne!(status, ProofStatus::Accepted);
        let mut detail = detail.into();
        if detail.len() > MAX_PROOF_DETAIL_LEN {
            let mut end = MAX_PROOF_DETAIL_LEN;
            while !detail.is_char_boundary(end) {
                end -= 1;
            }
            detail.truncate(end);
        }
        Self { status, detail }
    }

    /// Build a [`ProofResult`] from a `bnet-crypt-vm` status code (`0` = Accepted; non-zero = rejected).
    pub fn from_vm_status(code: u32) -> Self {
        let status = ProofStatus::from_vm_status(code);
        if status == ProofStatus::Accepted {
            Self::accepted()
        } else {
            Self::rejected(status, ProofStatus::vm_status_detail(code))
        }
    }

    pub fn is_accepted(&self) -> bool {
        self.status == ProofStatus::Accepted
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.detail.len() > MAX_PROOF_DETAIL_LEN {
            return Err(invalid_input("ProofResult detail exceeds 256 bytes"));
        }
        if self.status == ProofStatus::Accepted && !self.detail.is_empty() {
            return Err(invalid_input("accepted ProofResult must have empty detail"));
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let detail = self.detail.as_bytes();
        let detail_len = detail.len() as u16;
        let mut out = Vec::with_capacity(RESULT_HEADER_LEN + detail.len());
        out.push(PROOF_OPCODE);
        out.push(PROOF_ACTION_RESULT);
        out.push(self.status as u8);
        out.extend_from_slice(&detail_len.to_le_bytes());
        out.extend_from_slice(detail);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() < RESULT_HEADER_LEN {
            return Err(invalid_data("short ProofResult frame"));
        }
        if data[0] != PROOF_OPCODE || data[1] != PROOF_ACTION_RESULT {
            return Err(invalid_data("not a ProofResult frame"));
        }
        let detail_len = u16::from_le_bytes([data[3], data[4]]) as usize;
        if data.len() != RESULT_HEADER_LEN + detail_len {
            return Err(invalid_data("ProofResult length mismatch or trailing bytes"));
        }
        let result = Self {
            status: ProofStatus::from_wire(data[2])?,
            detail: utf8_field(data[RESULT_HEADER_LEN..].to_vec(), "detail")?,
        };
        result.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(result)
    }

    /// Reads one exact ProofResult frame without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; RESULT_HEADER_LEN];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != PROOF_OPCODE {
            return Err(invalid_data(format!(
                "expected realm proof opcode 0x{PROOF_OPCODE:02X}, got 0x{:02X}",
                hdr[0]
            )));
        }
        if hdr[1] != PROOF_ACTION_RESULT {
            return Err(invalid_data(format!(
                "expected ProofResult action {PROOF_ACTION_RESULT}, got {}",
                hdr[1]
            )));
        }
        let detail_len = usize::from(u16::from_le_bytes([hdr[3], hdr[4]]));
        if hdr[2] > ProofStatus::Busy as u8 || detail_len > MAX_PROOF_DETAIL_LEN {
            return Err(invalid_data("ProofResult header bounds exceeded"));
        }
        let mut raw = Vec::with_capacity(RESULT_HEADER_LEN + detail_len);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, detail_len)?);
        Self::decode(&raw)
    }
}

/// Error returned by client-side realm proof negotiation.
#[derive(Debug)]
pub enum ProofNegotiationError {
    /// Server rejected the realm eligibility proof with a structured [`ProofResult`].
    Rejected(ProofResult),
    /// Underlying transport, profile, or framing error.
    Io(io::Error),
}

impl fmt::Display for ProofNegotiationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(res) => {
                if !res.detail.is_empty() {
                    write!(f, "realm proof rejected ({:?}): {}", res.status, res.detail)
                } else {
                    write!(f, "realm proof rejected ({:?})", res.status)
                }
            }
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for ProofNegotiationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rejected(_) => None,
            Self::Io(err) => Some(err),
        }
    }
}

impl From<io::Error> for ProofNegotiationError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn v2_proof_frames_roundtrip_without_overreading() {
        let challenge = ProofChallenge::new(60, [0x22; 32]);
        let ch_bytes = challenge.encode().unwrap();
        assert_eq!(ch_bytes[0], PROOF_OPCODE);
        assert_eq!(ch_bytes[1], PROOF_ACTION_CHALLENGE);
        assert_eq!(ch_bytes[2], 2);
        assert_eq!(ch_bytes[3], 0);
        assert_eq!(u16::from_le_bytes([ch_bytes[4], ch_bytes[5]]), 60);
        assert_eq!(&ch_bytes[6..38], &[0x22; 32]);
        assert_eq!(ch_bytes.len(), CHALLENGE_LEN);

        let mut challenge_wire = ch_bytes.to_vec();
        challenge_wire.extend_from_slice(&[0xAF, 0x01]);
        let mut cur = Cursor::new(challenge_wire);
        assert_eq!(ProofChallenge::read_from(&mut cur).unwrap(), challenge);
        assert_eq!(cur.position() as usize, CHALLENGE_LEN);

        let machine_hash = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x10, 0x20,
            0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xA0, 0xB0, 0xC0,
        ];
        let token = vec![0x5A; 137];
        let presentation = ProofPresentation::new(vec![0xAB; PROOF_SIZE], token.clone(), machine_hash);
        let mut pres_wire = presentation.encode().unwrap();
        assert_eq!(pres_wire[0], PROOF_OPCODE);
        assert_eq!(pres_wire[1], PROOF_ACTION_PRESENTATION);
        assert_eq!(pres_wire[2], 2);
        assert_eq!(pres_wire[3], 0);
        assert_eq!(u16::from_le_bytes([pres_wire[4], pres_wire[5]]) as usize, PROOF_SIZE);
        assert_eq!(u16::from_le_bytes([pres_wire[6], pres_wire[7]]) as usize, token.len());
        assert_eq!(&pres_wire[8..28], &machine_hash);
        assert_eq!(pres_wire.len(), PRESENTATION_HEADER_LEN + PROOF_SIZE + token.len());
        pres_wire.extend_from_slice(&[0xDE, 0xAD]);
        let mut cur = Cursor::new(pres_wire);
        assert_eq!(ProofPresentation::read_from(&mut cur).unwrap(), presentation);
        assert_eq!(
            cur.position() as usize,
            PRESENTATION_HEADER_LEN + PROOF_SIZE + token.len()
        );

        let accepted = ProofResult::accepted();
        let mut acc_wire = accepted.encode().unwrap();
        assert_eq!(acc_wire, [PROOF_OPCODE, PROOF_ACTION_RESULT, 0, 0, 0]);
        acc_wire.extend_from_slice(&[0xAF, 0x01]);
        let mut cur = Cursor::new(acc_wire);
        assert_eq!(ProofResult::read_from(&mut cur).unwrap(), accepted);
        assert_eq!(cur.position(), RESULT_HEADER_LEN as u64);

        for status in [
            ProofStatus::SessionExpired,
            ProofStatus::EntitlementMissing,
            ProofStatus::Busy,
            ProofStatus::DuplicateIdentity,
        ] {
            let rejected = ProofResult::rejected(status, "detail");
            let rej_wire = rejected.encode().unwrap();
            let mut cur = Cursor::new(rej_wire.clone());
            assert_eq!(ProofResult::decode(&rej_wire).unwrap(), rejected);
            assert_eq!(ProofResult::read_from(&mut cur).unwrap(), rejected);
        }
    }

    #[test]
    fn v1_frames_are_refused_with_version_mismatch_and_malformed_bounds_rejected() {
        // Version 1 Challenge and Presentation must fail immediately with Unsupported (VersionMismatch).
        let v1_challenge = [PROOF_OPCODE, PROOF_ACTION_CHALLENGE, 1, 0, 60, 0];
        assert_eq!(
            ProofChallenge::decode(&v1_challenge).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            ProofChallenge::read_from(&mut Cursor::new(v1_challenge))
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );

        let v1_pres = [PROOF_OPCODE, PROOF_ACTION_PRESENTATION, 1, 0, 0x1D, 0x10];
        assert_eq!(
            ProofPresentation::decode(&v1_pres).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            ProofPresentation::read_from(&mut Cursor::new(v1_pres))
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );

        // Trailing bytes rejected on Challenge, Presentation, Result.
        let challenge = ProofChallenge::new(60, [2; 32]);
        let mut wire = challenge.encode().unwrap().to_vec();
        wire.push(0);
        assert_eq!(ProofChallenge::decode(&wire).unwrap_err().kind(), ErrorKind::InvalidData);

        let pres = ProofPresentation::new(vec![0xAB; PROOF_SIZE], vec![1, 2, 3], [9; 20]);
        let mut pres_wire = pres.encode().unwrap();
        pres_wire.push(0);
        assert_eq!(ProofPresentation::decode(&pres_wire).unwrap_err().kind(), ErrorKind::InvalidData);

        // Zero and >4096 token lengths rejected; exact 4096 accepted.
        let zero_tok = ProofPresentation::new(vec![0; PROOF_SIZE], Vec::new(), [0; 20]);
        assert_eq!(zero_tok.encode().unwrap_err().kind(), ErrorKind::InvalidInput);
        let too_big_tok = ProofPresentation::new(vec![0; PROOF_SIZE], vec![1; MAX_TOKEN_LEN + 1], [0; 20]);
        assert_eq!(too_big_tok.encode().unwrap_err().kind(), ErrorKind::InvalidInput);
        let max_tok = ProofPresentation::new(vec![0x11; PROOF_SIZE], vec![0x22; MAX_TOKEN_LEN], [0x33; 20]);
        let max_tok_wire = max_tok.encode().unwrap();
        assert_eq!(ProofPresentation::decode(&max_tok_wire).unwrap(), max_tok);

        // Wrong proof lengths rejected.
        let short_proof = ProofPresentation::new(vec![0; PROOF_SIZE - 1], vec![1], [0; 20]);
        assert_eq!(short_proof.encode().unwrap_err().kind(), ErrorKind::InvalidInput);
        let long_proof = ProofPresentation::new(vec![0; PROOF_SIZE + 1], vec![1], [0; 20]);
        assert_eq!(long_proof.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        // Every VM status code maps cleanly.
        assert_eq!(ProofStatus::from_vm_status(0), ProofStatus::Accepted);
        assert_eq!(ProofStatus::from_vm_status(1), ProofStatus::InvalidProof);
        assert_eq!(ProofStatus::from_vm_status(2), ProofStatus::InvalidProof);
        assert_eq!(ProofStatus::from_vm_status(3), ProofStatus::SessionExpired);
        assert_eq!(ProofStatus::from_vm_status(4), ProofStatus::EntitlementMissing);
        assert_eq!(ProofStatus::from_vm_status(5), ProofStatus::InvalidProof);
        assert_eq!(ProofStatus::from_vm_status(6), ProofStatus::InvalidProof);
        assert_eq!(ProofStatus::from_vm_status(7), ProofStatus::Busy);
        assert_eq!(ProofStatus::from_vm_status(99), ProofStatus::InternalError);
        assert_eq!(ProofResult::from_vm_status(3).detail, SESSION_EXPIRED_MESSAGE);
    }
}
