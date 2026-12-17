//! Opt-in native session profile. Exchange these blocks on the raw connection,
//! before the normal greeting, compression, login or saved character data.
//! The caller owns the connection deadline and closes on any negotiation failure.

use std::io::{self, Error, ErrorKind, Read, Write};

use crate::layout::d2r_profile::D2rProfile;
pub use crate::d2r_events::{
    DIFFICULTY_SCALING, Event, HIRELING_SPEEDS, MONSTER_STATUS, TERROR_ZONE, TerrorLevel, TerrorZone,
    WARLOCK_SKILL_SUCCESS, WARLOCK_STATE, WarlockMinion, WarlockState, decode_difficulty_scaling_request,
    decode_mod_message, encode_difficulty_scaling_request, encode_mod_message, frame_len,
};
pub use crate::d2r_mods::{
    ClientModEntry, MAX_MOD_MANIFEST_ENTRIES, MAX_MOD_MESSAGE_PAYLOAD, MAX_MOD_STRING_LEN,
    MOD_HANDSHAKE, MOD_MANIFEST, MOD_MESSAGE, MOD_REJECT, ModHandshake, ModManifest,
    ModManifestEntry, ModNegotiationError, ModReject, ModRejectIssue, ModRejectReason, SemVer,
    compare_semver, validate_mod_handshake, version_satisfies_min,
};
pub use crate::d2r_proof::{
    CHALLENGE_LEN, MACHINE_HASH_SIZE, MAX_PROOF_DETAIL_LEN, MAX_PROOF_TTL_SECS, MAX_TOKEN_LEN,
    PRESENTATION_HEADER_LEN, PROOF_ACTION_CHALLENGE, PROOF_ACTION_PRESENTATION,
    PROOF_ACTION_RESULT, PROOF_OPCODE, PROOF_PROTOCOL_VERSION, PROOF_SIZE, ProofChallenge,
    ProofNegotiationError, ProofPresentation, ProofResult, ProofStatus, SESSION_EXPIRED_MESSAGE,
};

pub const CAP_NATIVE_TABLES: u32 = 1;
pub const CAP_NATIVE_SAVE: u32 = 1 << 1;
pub const CAP_TERROR_ZONES: u32 = 1 << 2;
pub const CAP_WARLOCK: u32 = 1 << 3;
pub const CAP_MONSTER_STATUS: u32 = 1 << 4;
pub const CAP_HIRELING_SPEEDS: u32 = 1 << 7;
pub const CAP_DIFFICULTY_SCALING: u32 = 1 << 8;
pub const CAP_MOD_PROTOCOL: u32 = 1 << 9;
/// Explicit opt-in TLS channel-bound realm eligibility proof handshake (single `0xED` opcode with
/// a Challenge/Presentation/Result action byte).
/// Deliberately excluded from [`ALL_CAPABILITIES`] and [`STASH_CAPABILITIES`] so stock 1.14d and
/// standard native sessions never negotiate or probe proof extensions unless explicitly opted in.
pub const CAP_REALM_PROOF: u32 = 1 << 10;
pub const REQUIRED_CAPABILITIES: u32 = CAP_NATIVE_TABLES | CAP_NATIVE_SAVE;
pub const ALL_CAPABILITIES: u32 = REQUIRED_CAPABILITIES
    | CAP_TERROR_ZONES
    | CAP_WARLOCK
    | CAP_MONSTER_STATUS
    | CAP_HIRELING_SPEEDS
    | CAP_DIFFICULTY_SCALING
    | CAP_MOD_PROTOCOL;
/// Dedicated edition-three shared storage. Ordinary native games keep their original capabilities.
pub const CAP_SHARED_STASH: u32 = 1 << 6;
pub const STASH_CAPABILITIES: u32 = ALL_CAPABILITIES | CAP_SHARED_STASH;
pub const PROFILE_LEN: usize = 24;
pub const PROTOCOL_VERSION: u16 = 1;
pub const SAVE_VERSION: u32 = 105;
pub const LAYOUT_VERSION: u32 = 2;
/// Explicit opt-in extended 1.14d profile constants (used exclusively with [`CAP_REALM_PROOF`]).
pub const CLASSIC_114D_BUILD: u32 = 114;
pub const CLASSIC_114D_SAVE_VERSION: u32 = 96;
pub const CLASSIC_114D_LAYOUT_VERSION: u32 = 1;
/// Mandatory TLS 1.3 ALPN identifier for connections negotiating [`CAP_REALM_PROOF`].
pub const REALM_PROOF_ALPN: &[u8] = b"d2-realm-proof/1";
/// RFC 5705 / RFC 8446 TLS exporter label for 32-byte realm-proof channel binding.
pub const REALM_PROOF_EXPORTER_LABEL: &[u8] = b"EXPORTER-Channel-Binding";

impl crate::d2gs_messages::c2s::NewGame {
    /// Set the creator's choice for a game using negotiated native layout 2.
    /// The host checks eligibility separately. Do not apply this to classic games.
    #[must_use]
    pub fn with_d2r_terror_zones(mut self, enabled: bool) -> Self {
        self.unused_2b = i8::from(enabled);
        self
    }

    /// Read the native game option only after profile negotiation. Classic requests
    /// retain both unused bytes verbatim, including values other than zero and one.
    pub fn d2r_terror_zones(&self) -> io::Result<bool> {
        match self.unused_2b {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("invalid native Terror Zone choice")),
        }
    }
}

const HELLO: u8 = 1;
const SELECT: u8 = 2;
const RESULT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    pub build: u32,
    pub save_version: u32,
    pub capabilities: u32,
    pub layout: u32,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, message.into())
}

impl Profile {
    /// Construct a local selection. Each endpoint validates it before writing.
    pub const fn new(build: u32, capabilities: u32) -> Self {
        Self { build, save_version: SAVE_VERSION, capabilities, layout: LAYOUT_VERSION }
    }

    /// Explicit opt-in extended 1.14d profile requiring the TLS channel-bound realm eligibility proof.
    /// Keeps 1.14d classic wire layout (`build = 114`, `save_version = 96`, `layout = 1`) after proof acceptance.
    pub const fn extended_114d_proof() -> Self {
        Self {
            build: CLASSIC_114D_BUILD,
            save_version: CLASSIC_114D_SAVE_VERSION,
            capabilities: CAP_REALM_PROOF,
            layout: CLASSIC_114D_LAYOUT_VERSION,
        }
    }

    /// Returns `true` iff this profile is the explicit opt-in extended 1.14d realm-proof profile.
    pub const fn is_extended_114d_proof(self) -> bool {
        self.build == CLASSIC_114D_BUILD
            && self.save_version == CLASSIC_114D_SAVE_VERSION
            && self.layout == CLASSIC_114D_LAYOUT_VERSION
            && self.capabilities == CAP_REALM_PROOF
    }

    /// Opt this profile into the TLS channel-bound realm eligibility proof handshake.
    #[must_use]
    pub const fn with_realm_proof(mut self) -> Self {
        self.capabilities |= CAP_REALM_PROOF;
        self
    }

    pub const fn supports(self, capability: u32) -> bool {
        self.capabilities & capability == capability
    }

    pub const fn shared_stash(self) -> bool {
        let base_caps = self.capabilities & !CAP_REALM_PROOF;
        self.build == 95032 && self.save_version == SAVE_VERSION && self.layout == LAYOUT_VERSION
            && base_caps == STASH_CAPABILITIES
    }

    pub fn validate(self) -> io::Result<()> {
        if self.is_extended_114d_proof() {
            return Ok(());
        }
        let base_caps = self.capabilities & !CAP_REALM_PROOF;
        let reason = if !matches!(self.build, 93847 | 95032) {
            "unsupported D2R data build"
        } else if self.save_version != SAVE_VERSION {
            "unsupported D2R save version"
        } else if self.layout != LAYOUT_VERSION {
            "unsupported D2R wire layout"
        } else if !self.shared_stash()
            && ((base_caps & REQUIRED_CAPABILITIES != REQUIRED_CAPABILITIES)
                || base_caps & !ALL_CAPABILITIES != 0)
        {
            "unsupported D2R capabilities"
        } else {
            return Ok(());
        };
        Err(Error::new(ErrorKind::InvalidInput, reason))
    }

    fn block(self, kind: u8, status: u8) -> io::Result<[u8; PROFILE_LEN]> {
        self.validate()?;
        D2rProfile {
            kind, status, protocol: PROTOCOL_VERSION, build: self.build,
            save_version: self.save_version, capabilities: self.capabilities, layout: self.layout,
            trailing: Vec::new(),
        }.encode().try_into().map_err(|_| invalid("invalid local profile length"))
    }

    fn check(self, data: &[u8], kind: u8) -> io::Result<u8> {
        self.validate()?;
        if data.len() != PROFILE_LEN {
            return Err(invalid("wrong D2R profile length"));
        }
        let profile = D2rProfile::decode(data).map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
        if profile.kind != kind || !profile.trailing.is_empty() {
            return Err(invalid("out-of-order D2R profile block"));
        }
        if profile.status != 0 {
            if kind != RESULT || profile.status > 5 {
                return Err(invalid("invalid D2R negotiation status"));
            }
            return Err(Error::new(ErrorKind::ConnectionRefused,
                format!("server rejected D2R profile (status {})", profile.status)));
        }
        // There is no common subset fallback. The selected profile is also the
        // contract for all table-dependent fields that follow this exchange.
        Ok(if profile.protocol != PROTOCOL_VERSION { 1 }
            else if profile.build != self.build { 2 }
            else if profile.save_version != self.save_version { 3 }
            else if profile.capabilities != self.capabilities { 4 }
            else if profile.layout != self.layout { 5 }
            else { 0 })
    }

    fn require(self, data: &[u8], kind: u8) -> io::Result<()> {
        match self.check(data, kind)? {
            0 => Ok(()),
            status => Err(invalid(format!("incompatible D2R profile (status {status})"))),
        }
    }

    /// The host writes this first, in place of sending an immediate greeting.
    pub fn hello(self) -> io::Result<[u8; PROFILE_LEN]> {
        self.block(HELLO, 0)
    }

    /// Check the offered profile before selecting it.
    pub fn select(self, hello: &[u8]) -> io::Result<[u8; PROFILE_LEN]> {
        self.require(hello, HELLO)?;
        self.block(SELECT, 0)
    }

    /// Send the returned block even on a well-formed mismatch. Only a true
    /// second value permits the host to send the greeting.
    pub fn answer(self, selection: &[u8]) -> io::Result<([u8; PROFILE_LEN], bool)> {
        let status = self.check(selection, SELECT)?;
        Ok((self.block(RESULT, status)?, status == 0))
    }

    /// The client waits for acceptance before sending the character.
    pub fn accepted(self, result: &[u8]) -> io::Result<()> {
        self.require(result, RESULT)
    }
}

fn receive(stream: &mut impl Read) -> io::Result<[u8; PROFILE_LEN]> {
    let mut block = [0; PROFILE_LEN];
    stream.read_exact(&mut block[..1])?;
    // In particular, never wait on a classic host that already sent 0xAF
    // and is itself waiting for the login request.
    if block[0] != b'D' {
        return Err(invalid("expected a D2R session profile"));
    }
    stream.read_exact(&mut block[1..])?;
    Ok(block)
}

pub fn negotiate_server<S: Read + Write>(stream: &mut S, profile: Profile) -> io::Result<()> {
    negotiate_server_with_mods(stream, profile, &ModManifest::default()).map(|_| ())
}

/// Negotiate the native D2R session profile and, when [`CAP_MOD_PROTOCOL`] is enabled on `profile`,
/// perform the 0xE9 (`ModManifest`) -> 0xEA (`ModHandshake`) -> 0xEB (`ModReject`) mod handshake
/// before the `0xAF` greeting.
pub fn negotiate_server_with_mods<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    manifest: &ModManifest,
) -> io::Result<ModHandshake> {
    if profile.supports(CAP_REALM_PROOF) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "profile requires realm proof negotiation (use negotiate_server_with_proof)",
        ));
    }
    if profile.supports(CAP_MOD_PROTOCOL) {
        manifest.validate()?;
    }
    negotiate_server_profile_blocks(stream, profile)?;
    if !profile.supports(CAP_MOD_PROTOCOL) {
        return Ok(ModHandshake::default());
    }
    negotiate_server_mod_blocks(stream, manifest)
}

fn negotiate_server_profile_blocks<S: Read + Write>(stream: &mut S, profile: Profile) -> io::Result<()> {
    stream.write_all(&profile.hello()?)?;
    stream.flush()?;
    let (result, accepted) = profile.answer(&receive(stream)?)?;
    stream.write_all(&result)?;
    stream.flush()?;
    if !accepted {
        return Err(invalid("client selected a different D2R profile"));
    }
    Ok(())
}

fn negotiate_server_mod_blocks<S: Read + Write>(
    stream: &mut S,
    manifest: &ModManifest,
) -> io::Result<ModHandshake> {
    stream.write_all(&manifest.encode()?)?;
    stream.flush()?;
    let handshake = ModHandshake::read_from(stream)?;
    let outcome = validate_mod_handshake(manifest, &handshake);
    stream.write_all(&outcome.encode()?)?;
    stream.flush()?;
    if outcome.accepted {
        Ok(handshake)
    } else {
        Err(Error::new(ErrorKind::PermissionDenied, outcome.message))
    }
}

/// Negotiate an explicit opt-in profile requiring [`CAP_REALM_PROOF`] (such as
/// [`Profile::extended_114d_proof`]) on the server side, executing `D2RX` followed by
/// the `0xED` Challenge/Presentation/Result exchange and leaving any subsequent protocol frames (`0xE9..0xEB` when
/// [`CAP_MOD_PROTOCOL`] is also set, or `0xAF` otherwise) on `stream`.
pub fn negotiate_server_profile_and_proof<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    challenge: &ProofChallenge,
    verify: impl FnOnce(&ProofPresentation) -> ProofResult,
) -> io::Result<ProofPresentation> {
    if !profile.supports(CAP_REALM_PROOF) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "negotiate_server_profile_and_proof requires CAP_REALM_PROOF",
        ));
    }
    challenge.validate()?;
    negotiate_server_profile_blocks(stream, profile)?;
    negotiate_server_proof_blocks(stream, challenge, verify)
}

/// Negotiate an explicit opt-in profile requiring [`CAP_REALM_PROOF`] without [`CAP_MOD_PROTOCOL`]
/// (such as [`Profile::extended_114d_proof`]) on the server side:
/// 1. `D2RX` `HELLO` / `SELECT` / `RESULT` (exact profile match, zero downgrade/fallback).
/// 2. `0xED` [`ProofChallenge`] -> `0xED` [`ProofPresentation`] -> `0xED` [`ProofResult`] (action byte).
///
/// Fails closed if `CAP_REALM_PROOF` is absent or if verification returns any status other than
/// [`ProofStatus::Accepted`]. Must be invoked over an authenticated TLS 1.3 stream (`ALPN =
/// d2-realm-proof/1`, session tickets disabled) where `verify` binds the live TLS exporter value.
pub fn negotiate_server_with_proof<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    challenge: &ProofChallenge,
    verify: impl FnOnce(&ProofPresentation) -> ProofResult,
) -> io::Result<ProofPresentation> {
    if profile.supports(CAP_MOD_PROTOCOL) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "profile also negotiates CAP_MOD_PROTOCOL (use negotiate_server_with_proof_and_mods)",
        ));
    }
    negotiate_server_profile_and_proof(stream, profile, challenge, verify)
}

/// Like [`negotiate_server_with_proof`], additionally performing the `0xE9..0xEB` mod handshake
/// after proof acceptance when [`CAP_MOD_PROTOCOL`] is also enabled on `profile`.
pub fn negotiate_server_with_proof_and_mods<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    challenge: &ProofChallenge,
    verify: impl FnOnce(&ProofPresentation) -> ProofResult,
    manifest: &ModManifest,
) -> io::Result<(ProofPresentation, ModHandshake)> {
    if !profile.supports(CAP_REALM_PROOF) {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "negotiate_server_with_proof_and_mods requires CAP_REALM_PROOF",
        ));
    }
    if profile.supports(CAP_MOD_PROTOCOL) {
        manifest.validate()?;
    }
    challenge.validate()?;
    negotiate_server_profile_blocks(stream, profile)?;
    let presentation = negotiate_server_proof_blocks(stream, challenge, verify)?;
    let handshake = if profile.supports(CAP_MOD_PROTOCOL) {
        negotiate_server_mod_blocks(stream, manifest)?
    } else {
        ModHandshake::default()
    };
    Ok((presentation, handshake))
}

fn negotiate_server_proof_blocks<S: Read + Write>(
    stream: &mut S,
    challenge: &ProofChallenge,
    verify: impl FnOnce(&ProofPresentation) -> ProofResult,
) -> io::Result<ProofPresentation> {
    stream.write_all(&challenge.encode()?)?;
    stream.flush()?;
    let presentation = match ProofPresentation::read_from(stream) {
        Ok(pres) => pres,
        Err(err) => {
            let status = match err.kind() {
                ErrorKind::Unsupported => Some(ProofStatus::VersionMismatch),
                ErrorKind::InvalidData => Some(ProofStatus::Malformed),
                _ => None,
            };
            if let Some(status) = status {
                let rej = ProofResult::rejected(status, err.to_string());
                if let Ok(encoded) = rej.encode() {
                    let _ = stream.write_all(&encoded);
                    let _ = stream.flush();
                }
            }
            return Err(err);
        }
    };
    let outcome = verify(&presentation);
    stream.write_all(&outcome.encode()?)?;
    stream.flush()?;
    if outcome.is_accepted() {
        Ok(presentation)
    } else {
        Err(Error::new(
            ErrorKind::PermissionDenied,
            if outcome.detail.is_empty() {
                format!("realm proof rejected ({:?})", outcome.status)
            } else {
                outcome.detail
            },
        ))
    }
}

pub fn negotiate_client<S: Read + Write>(stream: &mut S, profile: Profile) -> io::Result<()> {
    negotiate_client_with_mods(stream, profile, &[])
        .map(|_| ())
        .map_err(|err| match err {
            ModNegotiationError::Rejected(reject) => {
                Error::new(ErrorKind::ConnectionRefused, reject.message)
            }
            ModNegotiationError::Io(io_err) => io_err,
        })
}

/// Negotiate the native D2R session profile and, when [`CAP_MOD_PROTOCOL`] is enabled, respond
/// to the server's `0xE9` [`ModManifest`] with matching `installed_mods` (`0xEA`) and check the
/// server's `0xEB` [`ModReject`] decision before reading the `0xAF` greeting.
pub fn negotiate_client_with_mods<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    installed_mods: &[ClientModEntry],
) -> Result<ModManifest, ModNegotiationError> {
    exchange_client_mods(stream, profile, |manifest| {
        let mods = installed_mods
            .iter()
            .filter(|m| manifest.mods.iter().any(|s| s.mod_id == m.mod_id))
            .cloned()
            .collect();
        ModHandshake {
            mods,
            refusal_reason: None,
        }
    })
}

/// Like [`negotiate_client_with_mods`], allowing the caller to inspect the server's [`ModManifest`]
/// and construct a custom [`ModHandshake`] (including an optional `refusal_reason`).
pub fn exchange_client_mods<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    build_handshake: impl FnOnce(&ModManifest) -> ModHandshake,
) -> Result<ModManifest, ModNegotiationError> {
    if profile.supports(CAP_REALM_PROOF) {
        return Err(ModNegotiationError::Io(Error::new(
            ErrorKind::InvalidInput,
            "profile requires realm proof negotiation (use negotiate_client_with_proof)",
        )));
    }
    negotiate_client_profile_blocks(stream, profile)?;
    if !profile.supports(CAP_MOD_PROTOCOL) {
        return Ok(ModManifest::default());
    }
    negotiate_client_mod_blocks(stream, build_handshake)
}

fn negotiate_client_profile_blocks<S: Read + Write>(stream: &mut S, profile: Profile) -> io::Result<()> {
    profile.validate()?;
    let selection = profile.select(&receive(stream)?)?;
    stream.write_all(&selection)?;
    stream.flush()?;
    profile.accepted(&receive(stream)?)
}

fn negotiate_client_mod_blocks<S: Read + Write>(
    stream: &mut S,
    build_handshake: impl FnOnce(&ModManifest) -> ModHandshake,
) -> Result<ModManifest, ModNegotiationError> {
    let manifest = ModManifest::read_from(stream)?;
    let handshake = build_handshake(&manifest);
    stream.write_all(&handshake.encode()?)?;
    stream.flush()?;
    let outcome = ModReject::read_from(stream)?;
    if outcome.accepted {
        Ok(manifest)
    } else {
        Err(ModNegotiationError::Rejected(outcome))
    }
}

/// Negotiate an explicit opt-in profile requiring [`CAP_REALM_PROOF`] (such as
/// [`Profile::extended_114d_proof`]) on the client side:
/// 1. `D2RX` `HELLO` / `SELECT` / `RESULT` (rejects stock servers immediately without probing).
/// 2. `0xED` [`ProofChallenge`] -> `0xED` [`ProofPresentation`] -> `0xED` [`ProofResult`] (action byte).
pub fn negotiate_client_profile_and_proof<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    build_presentation: impl FnOnce(&ProofChallenge) -> Result<ProofPresentation, ProofNegotiationError>,
) -> Result<ProofChallenge, ProofNegotiationError> {
    if !profile.supports(CAP_REALM_PROOF) {
        return Err(ProofNegotiationError::Io(Error::new(
            ErrorKind::InvalidInput,
            "negotiate_client_profile_and_proof requires CAP_REALM_PROOF",
        )));
    }
    negotiate_client_profile_blocks(stream, profile)?;
    let challenge = ProofChallenge::read_from(stream)?;
    let presentation = build_presentation(&challenge)?;
    stream.write_all(&presentation.encode()?)?;
    stream.flush()?;
    let result = ProofResult::read_from(stream)?;
    if result.is_accepted() {
        Ok(challenge)
    } else {
        Err(ProofNegotiationError::Rejected(result))
    }
}

/// Negotiate an explicit opt-in profile requiring [`CAP_REALM_PROOF`] without [`CAP_MOD_PROTOCOL`]
/// (such as [`Profile::extended_114d_proof`]) on the client side.
pub fn negotiate_client_with_proof<S: Read + Write>(
    stream: &mut S,
    profile: Profile,
    build_presentation: impl FnOnce(&ProofChallenge) -> Result<ProofPresentation, ProofNegotiationError>,
) -> Result<ProofChallenge, ProofNegotiationError> {
    if profile.supports(CAP_MOD_PROTOCOL) {
        return Err(ProofNegotiationError::Io(Error::new(
            ErrorKind::InvalidInput,
            "profile also negotiates CAP_MOD_PROTOCOL",
        )));
    }
    negotiate_client_profile_and_proof(stream, profile, build_presentation)
}

#[cfg(test)]
#[path = "d2r_tests.rs"]
mod tests;
