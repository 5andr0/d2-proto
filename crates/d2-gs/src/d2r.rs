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

pub const CAP_NATIVE_TABLES: u32 = 1;
pub const CAP_NATIVE_SAVE: u32 = 1 << 1;
pub const CAP_TERROR_ZONES: u32 = 1 << 2;
pub const CAP_WARLOCK: u32 = 1 << 3;
pub const CAP_MONSTER_STATUS: u32 = 1 << 4;
pub const CAP_HIRELING_SPEEDS: u32 = 1 << 7;
pub const CAP_DIFFICULTY_SCALING: u32 = 1 << 8;
pub const CAP_MOD_PROTOCOL: u32 = 1 << 9;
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

    pub const fn supports(self, capability: u32) -> bool {
        self.capabilities & capability == capability
    }

    pub const fn shared_stash(self) -> bool {
        self.build == 95032 && self.save_version == SAVE_VERSION && self.layout == LAYOUT_VERSION
            && self.capabilities == STASH_CAPABILITIES
    }

    pub fn validate(self) -> io::Result<()> {
        let reason = if !matches!(self.build, 93847 | 95032) {
            "unsupported D2R data build"
        } else if self.save_version != SAVE_VERSION {
            "unsupported D2R save version"
        } else if self.layout != LAYOUT_VERSION {
            "unsupported D2R wire layout"
        } else if !self.shared_stash() && (!self.supports(REQUIRED_CAPABILITIES) || self.capabilities & !ALL_CAPABILITIES != 0) {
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
    if profile.supports(CAP_MOD_PROTOCOL) {
        manifest.validate()?;
    }
    stream.write_all(&profile.hello()?)?;
    stream.flush()?;
    let (result, accepted) = profile.answer(&receive(stream)?)?;
    stream.write_all(&result)?;
    stream.flush()?;
    if !accepted {
        return Err(invalid("client selected a different D2R profile"));
    }
    if !profile.supports(CAP_MOD_PROTOCOL) {
        return Ok(ModHandshake::default());
    }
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
    profile.validate()?;
    let selection = profile.select(&receive(stream)?)?;
    stream.write_all(&selection)?;
    stream.flush()?;
    profile.accepted(&receive(stream)?)?;
    if !profile.supports(CAP_MOD_PROTOCOL) {
        return Ok(ModManifest::default());
    }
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

#[cfg(test)]
#[path = "d2r_tests.rs"]
mod tests;
