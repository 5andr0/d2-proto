//! Realm eligibility proof wire handshake carried over a single `0xED` D2GS opcode.
//!
//! One opcode ([`PROOF_OPCODE`] = `0xED`) carries three frames distinguished by a one-byte action
//! discriminator (second byte):
//! - [`PROOF_ACTION_CHALLENGE`] (`1`, server -> client): [`ProofChallenge`] with a bounded
//!   `ttl_secs`, a single-use 32-byte `nonce`, and the verifier-owned `audience` bytes.
//! - [`PROOF_ACTION_PRESENTATION`] (`2`, client -> server): [`ProofPresentation`] carrying the
//!   fixed-size `bnet-crypt-vm` credential proof blob and nothing else.
//! - [`PROOF_ACTION_RESULT`] (`3`, server -> client): [`ProofResult`]. Only
//!   [`ProofStatus::Accepted`] permits the session to proceed; every other status closes
//!   immediately with zero fallback.
//!
//! The handshake runs over an authenticated TLS 1.3 stream (`ALPN = "d2-realm-proof/1"`, session
//! tickets disabled) immediately after `D2RX` profile negotiation whenever
//! [`crate::d2r::CAP_REALM_PROOF`] is negotiated, and before any mod handshake (`0xE9..0xEB`) or
//! D2GS greeting (`0xAF`). Only the 32-byte `nonce` (challenge) and the VM proof blob
//! (presentation) cross the wire: no token, signature, audience echo, or channel-binding value is
//! ever transmitted. The `audience` is identical trusted realm bytes known to both ends, and the
//! TLS exporter channel binding is derived locally, never read from the peer.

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

/// Wire version for realm proof frames.
pub const PROOF_PROTOCOL_VERSION: u8 = 1;
/// Fixed byte length of a `bnet-crypt-vm` credential proof blob (`prove_cookie` output).
pub const PROOF_SIZE: usize = 4125;
/// Maximum byte length of [`ProofChallenge::audience`].
pub const MAX_PROOF_AUDIENCE_LEN: usize = 4096;
/// Maximum challenge TTL advertised in [`ProofChallenge::ttl_secs`].
pub const MAX_PROOF_TTL_SECS: u16 = 300;
/// Maximum UTF-8 byte length of [`ProofResult::detail`].
pub const MAX_PROOF_DETAIL_LEN: usize = 256;

const CHALLENGE_HEADER_LEN: usize = 40;
const PRESENTATION_HEADER_LEN: usize = 6;
const RESULT_HEADER_LEN: usize = 5;

fn invalid_data(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, msg.into())
}

fn invalid_input(msg: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidInput, msg.into())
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofChallenge {
    pub version: u8,
    pub flags: u8,
    pub ttl_secs: u16,
    pub nonce: [u8; 32],
    pub audience: Vec<u8>,
}

impl ProofChallenge {
    pub fn new(ttl_secs: u16, nonce: [u8; 32], audience: impl Into<Vec<u8>>) -> Self {
        Self {
            version: PROOF_PROTOCOL_VERSION,
            flags: 0,
            ttl_secs,
            nonce,
            audience: audience.into(),
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.version != PROOF_PROTOCOL_VERSION {
            return Err(invalid_input("unsupported ProofChallenge version"));
        }
        if self.flags != 0 {
            return Err(invalid_input("ProofChallenge reserved flags must be zero"));
        }
        if self.ttl_secs == 0 || self.ttl_secs > MAX_PROOF_TTL_SECS {
            return Err(invalid_input("ProofChallenge ttl_secs must be 1..=300"));
        }
        if self.audience.is_empty() || self.audience.len() > MAX_PROOF_AUDIENCE_LEN {
            return Err(invalid_input("ProofChallenge audience length must be 1..=4096"));
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let aud_len = self.audience.len() as u16;
        let mut out = Vec::with_capacity(CHALLENGE_HEADER_LEN + self.audience.len());
        out.push(PROOF_OPCODE);
        out.push(PROOF_ACTION_CHALLENGE);
        out.push(self.version);
        out.push(self.flags);
        out.extend_from_slice(&self.ttl_secs.to_le_bytes());
        out.extend_from_slice(&aud_len.to_le_bytes());
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.audience);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() < CHALLENGE_HEADER_LEN {
            return Err(invalid_data("short ProofChallenge frame"));
        }
        if data[0] != PROOF_OPCODE || data[1] != PROOF_ACTION_CHALLENGE {
            return Err(invalid_data("not a ProofChallenge frame"));
        }
        let aud_len = u16::from_le_bytes([data[6], data[7]]) as usize;
        if data.len() != CHALLENGE_HEADER_LEN + aud_len {
            return Err(invalid_data("ProofChallenge length mismatch or trailing bytes"));
        }
        let mut nonce = [0u8; 32];
        nonce.copy_from_slice(&data[8..40]);
        let challenge = Self {
            version: data[2],
            flags: data[3],
            ttl_secs: u16::from_le_bytes([data[4], data[5]]),
            nonce,
            audience: data[CHALLENGE_HEADER_LEN..].to_vec(),
        };
        challenge.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(challenge)
    }

    /// Reads one exact ProofChallenge frame without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; CHALLENGE_HEADER_LEN];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != PROOF_OPCODE {
            return Err(invalid_data(format!(
                "expected realm proof opcode 0x{PROOF_OPCODE:02X}, got 0x{:02X}",
                hdr[0]
            )));
        }
        if hdr[1] != PROOF_ACTION_CHALLENGE {
            return Err(invalid_data(format!(
                "expected ProofChallenge action {PROOF_ACTION_CHALLENGE}, got {}",
                hdr[1]
            )));
        }
        let aud_len = usize::from(u16::from_le_bytes([hdr[6], hdr[7]]));
        if aud_len == 0 || aud_len > MAX_PROOF_AUDIENCE_LEN {
            return Err(invalid_data("invalid ProofChallenge audience_len"));
        }
        let mut raw = Vec::with_capacity(CHALLENGE_HEADER_LEN + aud_len);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, aud_len)?);
        Self::decode(&raw)
    }
}

/// Realm credential presentation (`0xED`, action [`PROOF_ACTION_PRESENTATION`], client -> server).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofPresentation {
    pub version: u8,
    pub flags: u8,
    pub proof: Vec<u8>,
}

impl ProofPresentation {
    pub fn new(proof: Vec<u8>) -> Self {
        Self {
            version: PROOF_PROTOCOL_VERSION,
            flags: 0,
            proof,
        }
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.version != PROOF_PROTOCOL_VERSION {
            return Err(invalid_input("unsupported ProofPresentation version"));
        }
        if self.flags != 0 {
            return Err(invalid_input("ProofPresentation reserved flags must be zero"));
        }
        if self.proof.len() != PROOF_SIZE {
            return Err(invalid_input("ProofPresentation proof must be exactly PROOF_SIZE bytes"));
        }
        Ok(())
    }

    pub fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let proof_len = self.proof.len() as u16;
        let mut out = Vec::with_capacity(PRESENTATION_HEADER_LEN + self.proof.len());
        out.push(PROOF_OPCODE);
        out.push(PROOF_ACTION_PRESENTATION);
        out.push(self.version);
        out.push(self.flags);
        out.extend_from_slice(&proof_len.to_le_bytes());
        out.extend_from_slice(&self.proof);
        Ok(out)
    }

    pub fn decode(data: &[u8]) -> io::Result<Self> {
        if data.len() < PRESENTATION_HEADER_LEN {
            return Err(invalid_data("short ProofPresentation frame"));
        }
        if data[0] != PROOF_OPCODE || data[1] != PROOF_ACTION_PRESENTATION {
            return Err(invalid_data("not a ProofPresentation frame"));
        }
        let proof_len = u16::from_le_bytes([data[4], data[5]]) as usize;
        if data.len() != PRESENTATION_HEADER_LEN + proof_len {
            return Err(invalid_data("ProofPresentation length mismatch or trailing bytes"));
        }
        let pres = Self {
            version: data[2],
            flags: data[3],
            proof: data[PRESENTATION_HEADER_LEN..].to_vec(),
        };
        pres.validate().map_err(|e| invalid_data(e.to_string()))?;
        Ok(pres)
    }

    /// Reads one exact ProofPresentation frame without over-reading past its end.
    pub fn read_from<R: Read>(stream: &mut R) -> io::Result<Self> {
        let mut hdr = [0u8; PRESENTATION_HEADER_LEN];
        stream.read_exact(&mut hdr)?;
        if hdr[0] != PROOF_OPCODE {
            return Err(invalid_data(format!(
                "expected realm proof opcode 0x{PROOF_OPCODE:02X}, got 0x{:02X}",
                hdr[0]
            )));
        }
        if hdr[1] != PROOF_ACTION_PRESENTATION {
            return Err(invalid_data(format!(
                "expected ProofPresentation action {PROOF_ACTION_PRESENTATION}, got {}",
                hdr[1]
            )));
        }
        let proof_len = usize::from(u16::from_le_bytes([hdr[4], hdr[5]]));
        if proof_len != PROOF_SIZE {
            return Err(invalid_data("invalid ProofPresentation proof_len"));
        }
        let mut raw = Vec::with_capacity(PRESENTATION_HEADER_LEN + proof_len);
        raw.extend_from_slice(&hdr);
        raw.extend_from_slice(&read_exact_vec(stream, proof_len)?);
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
            _ => Err(invalid_data("unknown ProofStatus")),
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
        if hdr[2] > ProofStatus::InternalError as u8 || detail_len > MAX_PROOF_DETAIL_LEN {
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
    fn proof_frames_roundtrip_without_overreading() {
        let challenge = ProofChallenge::new(60, [0x22; 32], b"realm.example:4000".to_vec());
        let mut challenge_wire = challenge.encode().unwrap();
        assert_eq!(challenge_wire[0], PROOF_OPCODE);
        assert_eq!(challenge_wire[1], PROOF_ACTION_CHALLENGE);
        assert_eq!(challenge_wire.len(), CHALLENGE_HEADER_LEN + "realm.example:4000".len());
        challenge_wire.extend_from_slice(&[0xAF, 0x01]);
        let mut cur = Cursor::new(challenge_wire);
        assert_eq!(ProofChallenge::read_from(&mut cur).unwrap(), challenge);
        assert_eq!(cur.position() as usize, CHALLENGE_HEADER_LEN + "realm.example:4000".len());

        let presentation = ProofPresentation::new(vec![0xAB; PROOF_SIZE]);
        let mut pres_wire = presentation.encode().unwrap();
        assert_eq!(pres_wire[0], PROOF_OPCODE);
        assert_eq!(pres_wire[1], PROOF_ACTION_PRESENTATION);
        assert_eq!(pres_wire.len(), PRESENTATION_HEADER_LEN + PROOF_SIZE);
        pres_wire.extend_from_slice(&[0xDE, 0xAD]);
        let mut cur = Cursor::new(pres_wire);
        assert_eq!(ProofPresentation::read_from(&mut cur).unwrap(), presentation);
        assert_eq!(cur.position() as usize, PRESENTATION_HEADER_LEN + PROOF_SIZE);

        let accepted = ProofResult::accepted();
        let mut acc_wire = accepted.encode().unwrap();
        assert_eq!(acc_wire, [PROOF_OPCODE, PROOF_ACTION_RESULT, 0, 0, 0]);
        acc_wire.extend_from_slice(&[0xAF, 0x01]);
        let mut cur = Cursor::new(acc_wire);
        assert_eq!(ProofResult::read_from(&mut cur).unwrap(), accepted);
        assert_eq!(cur.position(), RESULT_HEADER_LEN as u64);

        let rejected = ProofResult::rejected(ProofStatus::InvalidProof, "vm proof verification failed");
        let rej_wire = rejected.encode().unwrap();
        assert_eq!(ProofResult::decode(&rej_wire).unwrap(), rejected);
    }

    #[test]
    fn proof_frames_reject_malformed_fields_and_trailing_bytes() {
        let challenge = ProofChallenge::new(60, [2; 32], b"realm.test".to_vec());
        let mut wire = challenge.encode().unwrap();
        wire.push(0);
        assert_eq!(ProofChallenge::decode(&wire).unwrap_err().kind(), ErrorKind::InvalidData);

        let mut bad_ver = challenge.clone();
        bad_ver.version = 2;
        assert_eq!(bad_ver.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        let mut bad_ttl = challenge.clone();
        bad_ttl.ttl_secs = 0;
        assert_eq!(bad_ttl.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        let mut bad_aud = challenge;
        bad_aud.audience.clear();
        assert_eq!(bad_aud.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        let short_proof = ProofPresentation::new(vec![0; PROOF_SIZE - 1]);
        assert_eq!(short_proof.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        let long_proof = ProofPresentation::new(vec![0; PROOF_SIZE + 1]);
        assert_eq!(long_proof.encode().unwrap_err().kind(), ErrorKind::InvalidInput);

        let bad_accepted = ProofResult { status: ProofStatus::Accepted, detail: "unexpected".into() };
        assert_eq!(bad_accepted.encode().unwrap_err().kind(), ErrorKind::InvalidInput);
    }
}
