//! A blocking realm session: Battle.net logon and chat (BNCS), the realm character server
//! (MCP) and file transfer (BNFTP), in the order a classic client uses them.
//!
//! ```text
//! BncsSession::connect          protocol byte 0x01, SID_AUTH_INFO, SID_AUTH_CHECK
//!                               (modern challenge, A/B/C formula or lockdown; CD keys)
//!   .create_account / .logon    logon type 0: SID_CREATEACCOUNT2, SID_LOGONRESPONSE2
//!                               logon type 2 (NLS): SID_AUTH_ACCOUNTCREATE,
//!                               SID_AUTH_ACCOUNTLOGON + SID_AUTH_ACCOUNTLOGONPROOF
//!   .query_realms / .logon_realm SID_QUERYREALMS2, SID_LOGONREALMEX -> RealmTicket
//!   .enter_chat / .join_channel / .send_chat / .poll_events   (optional chat)
//! BncsSession::connect_historic protocol byte 0x01, SID_CLIENTID2 or SID_CLIENTID, SID_LOCALEINFO,
//!                               SID_STARTVERSIONING, SID_REPORTVERSION, SID_CDKEY3
//!   .create_account_historic / .logon_historic   SID_CREATEACCOUNT, SID_LOGONRESPONSE
//!   .change_password_nls        SID_AUTH_ACCOUNTCHANGE + SID_AUTH_ACCOUNTCHANGEPROOF
//! McpSession::connect(ticket)   protocol byte 0x01, MCP_STARTUP
//!   .char_list2 / .char_create / .char_delete / .char_logon
//!   .game_list / .game_info / .create_game / .join_game -> GameTicket (D2GS hand-off)
//! ```
//!
//! The session answers SID_PING by itself and queues chat events and other unsolicited
//! messages; nothing here stores or logs a password. The trace records direction, protocol,
//! id and length only.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::auth::{self, cdkey, lockdown, nls, revision};
use super::bncs_client as bc;
use super::bncs_server as bs;
use super::bnftp;
use super::frame::{self, Frame, PROTOCOL_BNCS, PROTOCOL_BNFTP};
use super::hash;
use super::mcp_client as mc;
use super::mcp_server as ms;
pub use super::mcp_server::CharacterAct;
use super::statstring::{self, CharacterSummary};
use super::wire::{Body, WireError};

/// The game server port the local realm configures (D2GS listens on 4000 there; MCP_JOINGAME
/// carries only the address).
pub const DEFAULT_GAME_PORT: u16 = 4000;
pub const DEFAULT_BNCS_PORT: u16 = 6112;
/// The most characters [`McpSession::char_list2`] asks for again when an account holds more than the caller's
/// capacity (a bound on a server's total; PvPGN's d2cs default is 18 per account, open-source server configuration).
pub const CHAR_LIST_MAX: u32 = 64;

#[derive(Debug)]
pub enum RealmError {
    Io(io::Error),
    Wire(WireError),
    /// The server refused a step with a status code.
    Refused { step: &'static str, code: u32, info: Option<String> },
    /// The server's answer does not fit the protocol (wrong request id, missing ticket, ...).
    Protocol(String),
    /// No answer before the timeout.
    Timeout { step: &'static str },
    /// The peer closed the connection.
    Closed,
    /// A call that the session's state does not allow.
    State { step: &'static str, state: &'static str },
}

impl fmt::Display for RealmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Wire(e) => write!(f, "wire error: {e}"),
            Self::Refused { step, code, info: Some(info) } => write!(f, "{step} refused (0x{code:x}): {info}"),
            Self::Refused { step, code, info: None } => write!(f, "{step} refused (0x{code:x})"),
            Self::Protocol(why) => write!(f, "protocol error: {why}"),
            Self::Timeout { step } => write!(f, "{step}: no answer before the timeout"),
            Self::Closed => write!(f, "the server closed the connection"),
            Self::State { step, state } => write!(f, "{step} is not allowed in state {state}"),
        }
    }
}

impl std::error::Error for RealmError {}

impl From<io::Error> for RealmError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<WireError> for RealmError {
    fn from(value: WireError) -> Self {
        Self::Wire(value)
    }
}

pub type RealmResult<T> = Result<T, RealmError>;

/// A message direction in the trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Sent,
    Received,
}

/// A protocol in the trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Protocol {
    Bncs,
    Mcp,
    Bnftp,
}

/// One traced frame: never a body, so no secret reaches a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceEntry {
    pub protocol: Protocol,
    pub direction: Direction,
    pub id: u8,
    pub length: usize,
}

/// Connection settings.
#[derive(Debug, Clone)]
pub struct Config {
    pub server: SocketAddr,
    pub timeout: Duration,
    /// The version string the modern check revision hashes.
    pub version: String,
    /// The CD-key owner name SID_AUTH_CHECK carries.
    pub key_owner: String,
    /// Whether MCP_STARTUP ends with the unique name (BNETDocs) or not (C# launcher).
    pub startup_unique_name: bool,
    /// The D2GS port to put into the game ticket.
    pub game_port: u16,
    /// SID_AUTH_INFO: product, version byte and the rest of the client description.
    pub auth_info: bc::AuthInfo,
    /// What the classic version check and the CD-key block need.
    pub classic: ClassicAuth,
}

/// The inputs of a classic SID_AUTH_CHECK. The local realmd needs none of them.
#[derive(Debug, Clone, Default)]
pub struct ClassicAuth {
    /// The game files the A/B/C formula or lockdown hashes, in the product's order (Diablo II
    /// 1.14: `Game.exe`; before 1.14: `Game.exe`, `Bnclient.dll`, `D2Client.dll`). PvPGN's default
    /// Lord of Destruction 1.14 check needs none (`revision::known_lod_114_answer`).
    pub files: Vec<PathBuf>,
    /// The folder holding `lockdown-IX86-##.dll` libraries.
    pub lockdown_dir: Option<PathBuf>,
    /// The video memory dump lockdown hashes (`STAR.bin`, `WAR2.bin`, ...).
    pub memdump: Option<PathBuf>,
    /// The CD keys, in order (Lord of Destruction: classic key, then expansion key).
    pub keys: Vec<String>,
    /// SID_AUTH_CHECK exe version; `None` reads it from the first file's version resource.
    pub exe_version: Option<u32>,
    /// SID_AUTH_CHECK exe information; `None` builds it from the first file.
    pub exe_info: Option<String>,
}

impl Config {
    pub fn new(server: SocketAddr) -> Self {
        Self {
            server,
            timeout: Duration::from_secs(10),
            version: hash::CLASSIC_VERSION.into(),
            key_owner: "D2ResTest".into(),
            startup_unique_name: true,
            game_port: DEFAULT_GAME_PORT,
            auth_info: bc::AuthInfo::classic_lod(),
            classic: ClassicAuth::default(),
        }
    }

    /// Resolves `host` (a name or an address, with or without a port) to its first IPv4.
    pub fn resolve(host: &str) -> RealmResult<Self> {
        let with_port = if host.contains(':') { host.to_string() } else { format!("{host}:{DEFAULT_BNCS_PORT}") };
        let server = with_port
            .to_socket_addrs()?
            .find(SocketAddr::is_ipv4)
            .ok_or_else(|| RealmError::Protocol(format!("{host} has no IPv4 address")))?;
        Ok(Self::new(server))
    }
}

/// A framed TCP connection.
struct Link {
    stream: TcpStream,
    buffer: Vec<u8>,
    protocol: Protocol,
    trace: Vec<TraceEntry>,
}

impl Link {
    fn open(addr: SocketAddr, timeout: Duration, protocol_byte: u8, protocol: Protocol) -> RealmResult<Self> {
        let stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_nodelay(true)?;
        stream.set_write_timeout(Some(timeout))?;
        let mut link = Self { stream, buffer: Vec::new(), protocol, trace: Vec::new() };
        link.stream.write_all(&[protocol_byte])?;
        Ok(link)
    }

    fn send(&mut self, id: u8, body: &[u8]) -> RealmResult<()> {
        let bytes = match self.protocol {
            Protocol::Bncs => frame::bncs_frame(id, body)?,
            Protocol::Mcp => frame::mcp_frame(id, body)?,
            Protocol::Bnftp => body.to_vec(),
        };
        self.trace.push(TraceEntry { protocol: self.protocol, direction: Direction::Sent, id, length: bytes.len() });
        self.stream.write_all(&bytes)?;
        Ok(())
    }

    fn take_frame(&mut self) -> RealmResult<Option<(u8, Vec<u8>)>> {
        let found = match self.protocol {
            Protocol::Bncs => frame::split_bncs(&self.buffer)?,
            Protocol::Mcp => frame::split_mcp(&self.buffer)?,
            Protocol::Bnftp => None,
        };
        let Some(Frame { id, body, size }) = found else {
            return Ok(None);
        };
        let out = (id, body.to_vec());
        self.trace.push(TraceEntry { protocol: self.protocol, direction: Direction::Received, id, length: size });
        self.buffer.drain(..size);
        Ok(Some(out))
    }

    /// Reads more bytes; `Ok(false)` when `deadline` passed first.
    fn fill(&mut self, deadline: Instant) -> RealmResult<bool> {
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        self.stream.set_read_timeout(Some((deadline - now).max(Duration::from_millis(1))))?;
        let mut chunk = [0u8; 4096];
        match self.stream.read(&mut chunk) {
            Ok(0) => Err(RealmError::Closed),
            Ok(n) => {
                self.buffer.extend_from_slice(&chunk[..n]);
                Ok(true)
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The next frame, or `None` at the deadline.
    fn recv(&mut self, deadline: Instant) -> RealmResult<Option<(u8, Vec<u8>)>> {
        loop {
            if let Some(frame) = self.take_frame()? {
                return Ok(Some(frame));
            }
            if !self.fill(deadline)? {
                return Ok(None);
            }
        }
    }
}

/// Where a Battle.net session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BncsState {
    /// The version check passed; account calls are allowed.
    VersionChecked,
    /// An account is logged on.
    LoggedOn,
    /// The account entered chat.
    InChat,
}

impl BncsState {
    fn name(self) -> &'static str {
        match self {
            Self::VersionChecked => "VersionChecked",
            Self::LoggedOn => "LoggedOn",
            Self::InChat => "InChat",
        }
    }
}

/// The server's answer to the version check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    pub logon_type: u32,
    pub server_token: u32,
    pub udp_value: u32,
    pub mpq_filetime: u64,
    pub mpq_filename: String,
}

/// A Battle.net (BNCS) connection.
pub struct BncsSession {
    link: Link,
    config: Config,
    client_token: u32,
    info: ServerInfo,
    state: BncsState,
    account: Option<String>,
    unique_name: Option<String>,
    events: VecDeque<bs::ChatEvent>,
    unsolicited: VecDeque<bs::BncsServer>,
    /// The cookie of the last SID_PING this session sent (its own ping or an echo). realmd
    /// echoes every SID_PING, so a ping carrying this cookie is the answer, not a new ping:
    /// echoing it again would bounce one cookie between client and server forever.
    sent_ping: Option<u32>,
}

/// How [`BncsSession::connect_historic`] asks for the server token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoricId {
    /// SID_CLIENTID2 (0x1E), as current clients send it; PvPGN answers SID_CLIENTID (0x05)
    /// and SID_LOGONCHALLENGEEX (0x1D).
    ClientId2,
    /// SID_CLIENTID (0x05), the older registration (BNETDocs, public documentation); PvPGN answers
    /// SID_CLIENTID (0x05) and SID_LOGONCHALLENGE (0x28).
    ClientId,
}

/// What the historic connect received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricInfo {
    pub client_id: bs::ClientId,
    /// SID_LOGONCHALLENGEEX's UDP token (the SID_CLIENTID2 path only).
    pub udp_token: Option<u32>,
    pub mpq_filetime: u64,
    pub mpq_filename: String,
    pub formula: String,
    /// SID_REPORTVERSION: PvPGN 0 bad version, 1 update (then the patch path), 2 accepted.
    pub version_result: u32,
    pub patch_path: Option<String>,
    /// SID_CDKEY3's result and text, when keys are configured.
    pub cdkey: Option<(u32, String)>,
}

/// The current time as a Windows FILETIME (100 ns since 1601), as SID_LOCALEINFO carries it.
fn filetime_now() -> u64 {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (unix.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(unix.subsec_nanos() / 100)
}

/// How long [`BncsSession::news`] waits for a further SID_NEWS_INFO of the same answer when no
/// timestamp-0 entry has ended it.
pub const NEWS_QUIET: Duration = Duration::from_millis(400);

/// One Location field supported by realmd's `profile_keys`.
const PROFILE_LOCATION: &str = "profile\\location";

/// A non-cryptographic random word (client tokens, disposable names).
pub fn random_u32() -> u32 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(Instant::now().elapsed().as_nanos());
    h.write_u64(std::process::id() as u64);
    (h.finish() >> 16) as u32 | 1
}

impl BncsSession {
    /// Connects, sends SID_AUTH_INFO and answers the modern version challenge.
    pub fn connect(config: Config) -> RealmResult<Self> {
        let link = Link::open(config.server, config.timeout, PROTOCOL_BNCS, Protocol::Bncs)?;
        let mut session = Self {
            link,
            client_token: random_u32(),
            info: ServerInfo { logon_type: 0, server_token: 0, udp_value: 0, mpq_filetime: 0, mpq_filename: String::new() },
            state: BncsState::VersionChecked,
            account: None,
            unique_name: None,
            events: VecDeque::new(),
            unsolicited: VecDeque::new(),
            sent_ping: None,
            config,
        };
        let reply = session.request("version check", session.config.auth_info.clone().into(), 0x50)?;
        let bs::BncsServer::AuthInfo(auth) = reply else { unreachable!() };
        session.info = ServerInfo {
            logon_type: auth.logon_type,
            server_token: auth.server_token,
            udp_value: auth.udp_value,
            mpq_filetime: auth.mpq_filetime,
            mpq_filename: auth.mpq_filename.clone(),
        };
        let check = session.auth_check(&auth)?;
        let reply = session.request("version check", check.into(), 0x51)?;
        let bs::BncsServer::AuthCheck(result) = reply else { unreachable!() };
        if result.result != 0 {
            return Err(RealmError::Refused { step: "version check", code: result.result, info: Some(result.info) });
        }
        Ok(session)
    }

    /// The historic connect, without SID_AUTH_INFO: the server token from SID_CLIENTID2
    /// (or SID_CLIENTID), SID_LOCALEINFO (no reply), SID_STARTVERSIONING for the archive and the
    /// A/B/C formula, SID_REPORTVERSION with the classic answer (see `classic_answer`; 2 = accepted),
    /// then SID_CDKEY3 with the configured keys. The account calls are
    /// [`Self::create_account_historic`] and [`Self::logon_historic`].
    ///
    /// Sources: BNETDocs (public documentation) and PvPGN's replies on the wire (current clients
    /// log on with SID_AUTH_INFO instead). realmd accepts these
    /// ids silently and answers none of them.
    pub fn connect_historic(config: Config, id: HistoricId) -> RealmResult<(Self, HistoricInfo)> {
        let link = Link::open(config.server, config.timeout, PROTOCOL_BNCS, Protocol::Bncs)?;
        let mut s = Self {
            link,
            client_token: random_u32(),
            info: ServerInfo { logon_type: 0, server_token: 0, udp_value: 0, mpq_filetime: 0, mpq_filename: String::new() },
            state: BncsState::VersionChecked,
            account: None,
            unique_name: None,
            events: VecDeque::new(),
            unsolicited: VecDeque::new(),
            sent_ping: None,
            config,
        };
        const STEP: &str = "historic connect";
        let (client_id, udp_token) = match id {
            HistoricId::ClientId2 => {
                let message = bc::ClientId2 { server_version: 1, computer_name: "d2r-client".into(), user_name: "d2r-client".into(), ..Default::default() };
                let bs::BncsServer::ClientId(cid) = s.request(STEP, message.into(), 0x05)? else { unreachable!() };
                let bs::BncsServer::LogonChallengeEx(ch) = s.wait_for(STEP, 0x1d, s.config.timeout)? else { unreachable!() };
                s.info.server_token = ch.server_token;
                (cid, Some(ch.udp_token))
            }
            HistoricId::ClientId => {
                let message = bc::ClientId {
                    computer_name: Some("d2r-client".into()),
                    user_name: Some("d2r-client".into()),
                    ..Default::default()
                };
                let bs::BncsServer::ClientId(cid) = s.request(STEP, message.into(), 0x05)? else { unreachable!() };
                let bs::BncsServer::LogonChallenge(ch) = s.wait_for(STEP, 0x28, s.config.timeout)? else { unreachable!() };
                s.info.server_token = ch.server_token;
                (cid, None)
            }
        };
        let now = filetime_now();
        s.send(
            bc::LocaleInfo {
                system_time: now,
                local_time: now,
                timezone_bias: 0,
                system_locale_id: 0x409,
                user_locale_id: 0x409,
                user_language_id: 0x409,
                language_abbreviation: "ENU".into(),
                country_code: "1".into(),
                country_abbreviation: s.config.auth_info.country_abbreviation.clone(),
                country: s.config.auth_info.country.clone(),
            }
            .into(),
        )?;
        let a = &s.config.auth_info;
        let (platform, product, version_byte) = (a.platform, a.product, a.version_byte);
        let message = bc::StartVersioning { platform, product, version_byte, unknown: 0 };
        let bs::BncsServer::StartVersioning(sv) = s.request(STEP, message.into(), 0x06)? else { unreachable!() };
        let formula = sv.formula.as_ref().map(|f| String::from_utf8_lossy(&f.0).into_owned()).unwrap_or_default();
        s.info.mpq_filetime = sv.mpq_file_time;
        s.info.mpq_filename = sv.mpq_filename.clone();
        let (exe_hash, exe_version, exe_info) = s.classic_answer(&sv.mpq_filename, &formula)?;
        let message = bc::ReportVersion { platform, product, version_byte, exe_version, exe_hash, exe_info: super::wire::CBytes(exe_info) };
        let bs::BncsServer::ReportVersion(rv) = s.request(STEP, message.into(), 0x07)? else { unreachable!() };
        if rv.result != 2 {
            return Err(RealmError::Refused { step: "historic version check", code: rv.result, info: rv.patch_path });
        }
        let mut cdkey = None;
        if !s.config.classic.keys.is_empty() {
            let mut keys = Vec::new();
            for key in &s.config.classic.keys {
                let d = cdkey::decode(key).ok_or_else(|| RealmError::Protocol("a configured CD key does not decode".into()))?;
                keys.push(bc::CdKey {
                    key_length: d.length,
                    product: d.product,
                    public_value: d.public,
                    unknown: 0,
                    hashed_key: d.hash(s.client_token, s.info.server_token),
                });
            }
            let message = bc::CdKey3 { client_token: s.client_token, unknown: 0, keys, key_owner: s.config.key_owner.clone() };
            let bs::BncsServer::CdKey3(reply) = s.request(STEP, message.into(), 0x42)? else { unreachable!() };
            if reply.result != 0 {
                return Err(RealmError::Refused { step: "historic CD key", code: reply.result, info: Some(reply.info) });
            }
            cdkey = Some((reply.result, reply.info));
        }
        let info = HistoricInfo {
            client_id,
            udp_token,
            mpq_filetime: sv.mpq_file_time,
            mpq_filename: sv.mpq_filename,
            formula,
            version_result: rv.result,
            patch_path: rv.patch_path,
            cdkey,
        };
        Ok((s, info))
    }

    /// SID_CREATEACCOUNT (0x2A), the historic OLS creation; PvPGN answers 1 for
    /// created and 0 for refused (`SERVER_CREATEACCTREPLY1_RESULT_*`).
    pub fn create_account_historic(&mut self, account: &str, password: &str) -> RealmResult<()> {
        self.require("historic account creation", &[BncsState::VersionChecked])?;
        let message = bc::CreateAccount { password_hash: hash::password_hash(password), account: account.into() };
        let bs::BncsServer::CreateAccount(reply) = self.request("historic account creation", message.into(), 0x2a)? else { unreachable!() };
        if reply.result != 1 {
            return Err(RealmError::Refused { step: "historic account creation", code: reply.result, info: None });
        }
        Ok(())
    }

    /// SID_LOGONRESPONSE (0x29), the historic OLS logon with the same double hash as
    /// SID_LOGONRESPONSE2; PvPGN answers 1 for success and 0 for failure
    /// (`SERVER_LOGINREPLY1_MESSAGE_*`).
    pub fn logon_historic(&mut self, account: &str, password: &str) -> RealmResult<()> {
        self.require("historic account logon", &[BncsState::VersionChecked])?;
        let message = bc::LogonResponse {
            client_token: self.client_token,
            server_token: self.info.server_token,
            password_proof: hash::password_proof(self.client_token, self.info.server_token, &hash::password_hash(password)),
            account: account.into(),
        };
        let bs::BncsServer::LogonResponse(reply) = self.request("historic account logon", message.into(), 0x29)? else { unreachable!() };
        if reply.result != 1 {
            return Err(RealmError::Refused { step: "historic account logon", code: reply.result, info: None });
        }
        self.account = Some(account.into());
        self.state = BncsState::LoggedOn;
        Ok(())
    }

    /// The NLS password change, SID_AUTH_ACCOUNTCHANGE (0x55) with the client key A
    /// of the old password, then SID_AUTH_ACCOUNTCHANGEPROOF (0x56) with M1, a new salt and the
    /// new verifier; the server's M2 is checked. Status codes: 0x55 0 accepted, 1 no such account;
    /// 0x56 0 changed, 2 wrong password.
    pub fn change_password_nls(&mut self, account: &str, old_password: &str, new_password: &str) -> RealmResult<()> {
        const STEP: &str = "NLS password change";
        self.require(STEP, &[BncsState::VersionChecked])?;
        let srp = nls::Nls::new(account, old_password, auth::random_bytes());
        let message = bc::AuthAccountChange { client_key: srp.client_key(), username: account.into() };
        let bs::BncsServer::AuthAccountChange(reply) = self.request(STEP, message.into(), 0x55)? else { unreachable!() };
        if reply.status != 0 {
            return Err(RealmError::Refused { step: STEP, code: reply.status, info: None });
        }
        let (m1, m2) = srp.proofs(&reply.salt, &reply.server_key);
        let v = nls::Nls::new(account, new_password, auth::random_bytes()).verifier(auth::random_bytes());
        let message = bc::AuthAccountChangeProof { client_proof: m1, new_salt: v.salt, new_verifier: v.verifier };
        let bs::BncsServer::AuthAccountChangeProof(proof) = self.request(STEP, message.into(), 0x56)? else { unreachable!() };
        if proof.status != 0 {
            return Err(RealmError::Refused { step: STEP, code: proof.status, info: None });
        }
        if proof.server_proof != m2 {
            return Err(RealmError::Protocol("the password change server proof M2 does not match".into()));
        }
        Ok(())
    }

    /// SID_AUTH_ACCOUNTUPGRADE (0x57, empty), waiting `wait` for an answer; `None`
    /// when none came (neither PvPGN nor realmd answers it).
    pub fn account_upgrade(&mut self, wait: Duration) -> RealmResult<Option<bs::AuthAccountUpgrade>> {
        self.send(bc::AuthAccountUpgrade {}.into())?;
        match self.wait_for("account upgrade", 0x57, wait) {
            Ok(bs::BncsServer::AuthAccountUpgrade(reply)) => Ok(Some(reply)),
            Ok(_) => unreachable!(),
            Err(RealmError::Timeout { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// SID_REPORTCRASH (0x5D, no reply): the client's stored crash dump, raw.
    pub fn report_crash(&mut self, dump: &[u8]) -> RealmResult<()> {
        self.send(bc::ReportCrash { dump: super::wire::Rest(dump.to_vec()) }.into())
    }

    /// SID_AUTH_CHECK for the challenge in SID_AUTH_INFO: the realmd base64 challenge, the
    /// A/B/C formula (`IX86ver`, `ver-IX86`) or lockdown, plus the configured CD keys.
    fn auth_check(&self, auth: &bs::AuthInfo) -> RealmResult<bc::AuthCheck> {
        let value = &auth.value_string.0;
        let text = String::from_utf8_lossy(value);
        let archive = revision::Archive::parse(&auth.mpq_filename);
        let formula = revision::Formula::parse(&text).filter(|f| !f.ops.is_empty());
        let classic = &self.config.classic;
        let files: Vec<&std::path::Path> = classic.files.iter().map(PathBuf::as_path).collect();
        let mut check = match (&archive, formula) {
            (Some(revision::Archive::Lockdown { .. }), _) => {
                let (dir, memdump) = classic.lockdown_dir.as_ref().zip(classic.memdump.as_ref()).ok_or_else(|| {
                    RealmError::Protocol(format!(
                        "the realm asks for the lockdown check {}; configure the lockdown folder and the memory dump",
                        auth.mpq_filename
                    ))
                })?;
                let library = dir.join(auth.mpq_filename.replace(".mpq", ".dll"));
                let (checksum, info) = lockdown::check_revision(value, &library, &files, memdump).map_err(RealmError::Protocol)?;
                bc::AuthCheck {
                    client_token: self.client_token,
                    exe_version: self.exe_version()?,
                    exe_hash: checksum,
                    exe_info: super::wire::CBytes(info),
                    key_owner: self.config.key_owner.clone(),
                    ..Default::default()
                }
            }
            (Some(revision::Archive::Formula { .. }), Some(_)) => {
                let (checksum, exe_version, info) = self.classic_answer(&auth.mpq_filename, &text)?;
                bc::AuthCheck {
                    client_token: self.client_token,
                    exe_version,
                    exe_hash: checksum,
                    exe_info: super::wire::CBytes(info),
                    key_owner: self.config.key_owner.clone(),
                    ..Default::default()
                }
            }
            _ => {
                let answer = hash::modern_check_revision(value, &self.config.version).ok_or_else(|| {
                    RealmError::Protocol(format!(
                        "the version challenge for {} is neither the realmd challenge nor an A/B/C formula",
                        auth.mpq_filename
                    ))
                })?;
                bc::AuthCheck::modern(self.client_token, &answer, &self.config.key_owner)?
            }
        };
        for key in &classic.keys {
            let decoded = cdkey::decode(key).ok_or_else(|| RealmError::Protocol("a configured CD key does not decode".into()))?;
            check.keys.push(bc::CdKey {
                key_length: decoded.length,
                product: decoded.product,
                public_value: decoded.public,
                unknown: 0,
                hashed_key: decoded.hash(self.client_token, auth.server_token),
            });
        }
        Ok(check)
    }

    /// The A/B/C answer (checksum, exe version, exe information) for SID_AUTH_CHECK and
    /// SID_REPORTVERSION. A Lord of Destruction 1.14 client answers PvPGN's default check with the
    /// fixed answer and reads no file; any other check hashes the configured game files.
    fn classic_answer(&self, archive: &str, formula: &str) -> RealmResult<(u32, u32, Vec<u8>)> {
        let a = &self.config.auth_info;
        let lod_114 = a.product == bc::PRODUCT_D2XP && a.version_byte == bc::VERSION_BYTE_114;
        if let Some(known) = revision::known_lod_114_answer(archive, formula).filter(|_| lod_114) {
            return Ok((known.checksum, known.exe_version, known.exe_info.as_bytes().to_vec()));
        }
        let classic = &self.config.classic;
        let files: Vec<&std::path::Path> = classic.files.iter().map(PathBuf::as_path).collect();
        if files.is_empty() {
            return Err(RealmError::Protocol(format!(
                "the realm asks for the classic version check {archive} with the equation {formula:?}; only PvPGN's default \
                 Diablo II: Lord of Destruction 1.14 check ({} with {:?}) is supported",
                revision::PVPGN_DEFAULT_ARCHIVE,
                revision::PVPGN_DEFAULT_FORMULA
            )));
        }
        let checksum = revision::check_revision(archive, formula, &files).map_err(RealmError::Protocol)?;
        let info = match &classic.exe_info {
            Some(info) => info.clone(),
            None => revision::exe_info_of(files[0]).map_err(RealmError::Protocol)?,
        };
        Ok((checksum, self.exe_version()?, info.into_bytes()))
    }

    /// The SID_AUTH_CHECK exe version: configured, or the first file's version resource.
    fn exe_version(&self) -> RealmResult<u32> {
        if let Some(v) = self.config.classic.exe_version {
            return Ok(v);
        }
        let path = &self.config.classic.files[0];
        let data = std::fs::read(path).map_err(|e| RealmError::Protocol(format!("{}: {e}", path.display())))?;
        revision::exe_version(&data).ok_or_else(|| RealmError::Protocol(format!("{} has no version resource", path.display())))
    }

    pub fn state(&self) -> BncsState {
        self.state
    }
    /// The version check's logon type (0: the legacy logon and SID_CREATEACCOUNT2; otherwise NLS and
    /// SID_AUTH_ACCOUNTCREATE). The refusal codes of an account creation depend on it.
    pub fn logon_type(&self) -> u32 {
        self.info.logon_type
    }
    pub fn server_info(&self) -> &ServerInfo {
        &self.info
    }
    pub fn client_token(&self) -> u32 {
        self.client_token
    }
    pub fn account(&self) -> Option<&str> {
        self.account.as_deref()
    }
    pub fn unique_name(&self) -> Option<&str> {
        self.unique_name.as_deref()
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    /// Every frame sent and received so far (ids and lengths only).
    pub fn trace(&self) -> &[TraceEntry] {
        &self.link.trace
    }

    fn require(&self, step: &'static str, allowed: &[BncsState]) -> RealmResult<()> {
        if allowed.contains(&self.state) {
            Ok(())
        } else {
            Err(RealmError::State { step, state: self.state.name() })
        }
    }

    /// Sends one message.
    pub fn send(&mut self, message: bc::BncsClient) -> RealmResult<()> {
        let body = message.encode_body()?;
        self.link.send(message.id(), &body)
    }

    /// Handles a received frame that is not the awaited answer.
    fn route(&mut self, message: bs::BncsServer) -> RealmResult<()> {
        match message {
            bs::BncsServer::Ping(ping) if self.sent_ping == Some(ping.cookie) => {
                self.sent_ping = None;
                Ok(())
            }
            bs::BncsServer::Ping(ping) => {
                self.sent_ping = Some(ping.cookie);
                self.send(bc::Ping { cookie: ping.cookie }.into())
            }
            bs::BncsServer::ChatEvent(event) => {
                self.events.push_back(event);
                Ok(())
            }
            other => {
                self.unsolicited.push_back(other);
                Ok(())
            }
        }
    }

    fn decode(id: u8, body: &[u8]) -> RealmResult<bs::BncsServer> {
        Ok(bs::BncsServer::decode(id, body)?)
    }

    /// Waits for message `id`, routing everything else.
    pub fn wait_for(&mut self, step: &'static str, id: u8, timeout: Duration) -> RealmResult<bs::BncsServer> {
        if let Some(at) = self.unsolicited.iter().position(|m| m.id() == id) {
            return Ok(self.unsolicited.remove(at).expect("position is in range"));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let Some((got, body)) = self.link.recv(deadline)? else {
                return Err(RealmError::Timeout { step });
            };
            let message = Self::decode(got, &body)?;
            if got == id {
                return Ok(message);
            }
            self.route(message)?;
        }
    }

    /// Sends `message` and waits for the answer `reply_id`.
    pub fn request(&mut self, step: &'static str, message: bc::BncsClient, reply_id: u8) -> RealmResult<bs::BncsServer> {
        self.send(message)?;
        self.wait_for(step, reply_id, self.config.timeout)
    }

    /// SID_PING round trip with a fresh cookie; returns the time to the echo. realmd echoes
    /// the cookie (apps/realmd/bncs.zig onPing); BNETDocs servers only ever send pings.
    pub fn ping(&mut self) -> RealmResult<Duration> {
        let cookie = random_u32();
        let start = Instant::now();
        self.sent_ping = Some(cookie);
        self.send(bc::Ping { cookie }.into())?;
        let deadline = start + self.config.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let bs::BncsServer::Ping(echo) = self.wait_for("ping", 0x25, left)? else { unreachable!() };
            if echo.cookie == cookie {
                self.sent_ping = None;
                return Ok(start.elapsed());
            }
            self.route(bs::BncsServer::Ping(echo))?;
        }
    }

    /// SID_AUTH_ACCOUNTLOGON (0x53), the first NLS logon step. Returns the status word; realmd
    /// is OLS only and answers 1 ("account does not exist"). The SRP proof steps are not
    /// implemented (no NLS realm to verify them against).
    pub fn auth_account_logon(&mut self, account: &str) -> RealmResult<u32> {
        self.require("NLS logon", &[BncsState::VersionChecked])?;
        let mut client_key = [0u8; 32];
        for chunk in client_key.chunks_exact_mut(4) {
            chunk.copy_from_slice(&random_u32().to_le_bytes());
        }
        let reply = self.request("NLS logon", bc::AuthAccountLogon { client_key, username: account.into() }.into(), 0x53)?;
        let bs::BncsServer::AuthAccountLogon(status) = reply else { unreachable!() };
        Ok(status.status)
    }

    /// Services the connection for `duration`: answers pings and queues events.
    pub fn pump(&mut self, duration: Duration) -> RealmResult<()> {
        let deadline = Instant::now() + duration;
        while let Some((id, body)) = self.link.recv(deadline)? {
            let message = Self::decode(id, &body)?;
            self.route(message)?;
        }
        Ok(())
    }

    /// Chat events received so far, oldest first.
    pub fn take_events(&mut self) -> Vec<bs::ChatEvent> {
        self.events.drain(..).collect()
    }

    /// Services the connection for `duration` and returns the events that arrived.
    pub fn poll_events(&mut self, duration: Duration) -> RealmResult<Vec<bs::ChatEvent>> {
        self.pump(duration)?;
        Ok(self.take_events())
    }

    /// Messages that arrived unasked (message boxes, ads, ...), oldest first.
    pub fn take_unsolicited(&mut self) -> Vec<bs::BncsServer> {
        self.unsolicited.drain(..).collect()
    }

    /// SID_CREATEACCOUNT2, or SID_AUTH_ACCOUNTCREATE for an NLS logon type. Returns the
    /// server's suggestion, if any.
    pub fn create_account(&mut self, account: &str, password: &str) -> RealmResult<Option<String>> {
        self.require("account creation", &[BncsState::VersionChecked])?;
        if self.info.logon_type != 0 {
            self.create_account_nls(account, password)?;
            return Ok(None);
        }
        let message = bc::CreateAccount2 { password_hash: hash::password_hash(password), account: account.into() };
        let bs::BncsServer::CreateAccount2(reply) = self.request("account creation", message.into(), 0x3d)? else { unreachable!() };
        if reply.status != 0 {
            return Err(RealmError::Refused { step: "account creation", code: reply.status, info: reply.suggestion });
        }
        Ok(reply.suggestion)
    }

    /// SID_AUTH_ACCOUNTCREATE (NLS): a random salt and the SRP verifier.
    pub fn create_account_nls(&mut self, account: &str, password: &str) -> RealmResult<()> {
        self.require("account creation", &[BncsState::VersionChecked])?;
        let v = nls::Nls::new(account, password, auth::random_bytes()).verifier(auth::random_bytes());
        let message = bc::AuthAccountCreate { salt: v.salt, verifier: v.verifier, username: account.into() };
        let bs::BncsServer::AuthAccountCreate(reply) = self.request("account creation", message.into(), 0x52)? else { unreachable!() };
        if reply.status != 0 {
            return Err(RealmError::Refused { step: "account creation", code: reply.status, info: None });
        }
        Ok(())
    }

    /// The NLS logon: SID_AUTH_ACCOUNTLOGON with the client key A, SID_AUTH_ACCOUNTLOGONPROOF
    /// with M1, then the check of the server's M2.
    pub fn logon_nls(&mut self, account: &str, password: &str) -> RealmResult<()> {
        self.require("account logon", &[BncsState::VersionChecked])?;
        if self.info.logon_type == 1 {
            return Err(RealmError::Protocol("NLS logon type 1 (the Warcraft III beta variant) is not implemented".into()));
        }
        let srp = nls::Nls::new(account, password, auth::random_bytes());
        let message = bc::AuthAccountLogon { client_key: srp.client_key(), username: account.into() };
        let bs::BncsServer::AuthAccountLogon(reply) = self.request("account logon", message.into(), 0x53)? else { unreachable!() };
        if reply.status != 0 {
            return Err(RealmError::Refused { step: "account logon", code: reply.status, info: None });
        }
        let (salt, server_key) = reply
            .salt_and_key()
            .ok_or_else(|| RealmError::Protocol("SID_AUTH_ACCOUNTLOGON carries no salt and server key".into()))?;
        let (m1, m2) = srp.proofs(&salt, &server_key);
        let message = bc::AuthAccountLogonProof { client_proof: m1 };
        let bs::BncsServer::AuthAccountLogonProof(proof) = self.request("account logon", message.into(), 0x54)? else { unreachable!() };
        // 0x0E: accepted, but the server wants an e-mail address (SID_SETEMAIL follows).
        if proof.status != 0 && proof.status != 0x0E {
            return Err(RealmError::Refused { step: "account logon", code: proof.status, info: None });
        }
        // The request is kept like a sent SID_SETEMAIL, for `take_email_request`
        if proof.status == 0x0E && !self.unsolicited.iter().any(|m| m.id() == 0x59) {
            self.unsolicited.push_back(bs::BncsServer::SetEmail(bs::SetEmail {}));
        }
        if proof.server_proof != m2 {
            return Err(RealmError::Protocol("the server proof M2 does not match; the server does not hold this password".into()));
        }
        self.account = Some(account.into());
        self.state = BncsState::LoggedOn;
        Ok(())
    }

    /// SID_LOGONRESPONSE2, or the NLS logon for an NLS logon type.
    pub fn logon(&mut self, account: &str, password: &str) -> RealmResult<()> {
        self.require("account logon", &[BncsState::VersionChecked])?;
        if self.info.logon_type != 0 {
            return self.logon_nls(account, password);
        }
        let proof = hash::password_proof(self.client_token, self.info.server_token, &hash::password_hash(password));
        let message = bc::LogonResponse2 {
            client_token: self.client_token,
            server_token: self.info.server_token,
            password_proof: proof,
            account: account.into(),
        };
        let bs::BncsServer::LogonResponse2(reply) = self.request("account logon", message.into(), 0x3a)? else { unreachable!() };
        if reply.status != 0 {
            return Err(RealmError::Refused { step: "account logon", code: reply.status, info: reply.info });
        }
        self.account = Some(account.into());
        self.state = BncsState::LoggedOn;
        Ok(())
    }

    /// SID_CHANGEPASSWORD (before or after logon on realmd; BNETDocs: before).
    pub fn change_password(&mut self, account: &str, old_password: &str, new_password: &str) -> RealmResult<()> {
        let message = bc::ChangePassword {
            client_token: self.client_token,
            server_token: self.info.server_token,
            old_password_proof: hash::password_proof(self.client_token, self.info.server_token, &hash::password_hash(old_password)),
            new_password_hash: hash::password_hash(new_password),
            account: account.into(),
        };
        let bs::BncsServer::ChangePassword(reply) = self.request("password change", message.into(), 0x31)? else { unreachable!() };
        // realmd answers 0 for success; BNETDocs documents 1 as success for Battle.net.
        if reply.status != 0 {
            return Err(RealmError::Refused { step: "password change", code: reply.status, info: None });
        }
        Ok(())
    }

    /// SID_QUERYREALMS2.
    pub fn query_realms(&mut self) -> RealmResult<Vec<bs::Realm>> {
        let bs::BncsServer::QueryRealms2(reply) = self.request("realm list", bc::QueryRealms2 {}.into(), 0x40)? else { unreachable!() };
        Ok(reply.realms)
    }

    /// SID_LOGONREALMEX: the MCP ticket of realm `title`.
    pub fn logon_realm(&mut self, title: &str) -> RealmResult<RealmTicket> {
        self.require("realm logon", &[BncsState::LoggedOn, BncsState::InChat])?;
        let message = bc::LogonRealmEx {
            client_token: self.client_token,
            realm_password_hash: hash::realm_password_proof(self.client_token, self.info.server_token),
            realm_title: title.into(),
        };
        let bs::BncsServer::LogonRealmEx(reply) = self.request("realm logon", message.into(), 0x3e)? else { unreachable!() };
        if reply.mcp_status != 0 || reply.ticket.is_none() {
            return Err(RealmError::Refused { step: "realm logon", code: reply.mcp_status, info: None });
        }
        let ticket = reply.ticket.clone().expect("checked above");
        if self.unique_name.is_none() {
            self.unique_name = Some(ticket.unique_name.clone());
        }
        Ok(RealmTicket {
            address: SocketAddr::from((ticket.ip_address.addr(), ticket.port.0)),
            startup: reply.startup(self.config.startup_unique_name).expect("ticket present"),
            unique_name: ticket.unique_name,
        })
    }

    /// SID_ENTERCHAT. D2 sends the character name and the statstring (product tag, or
    /// "PX2D" + "realm,character"); realmd answers with the unique name.
    pub fn enter_chat(&mut self, username: &str, statstring: &[u8]) -> RealmResult<bs::EnterChat> {
        self.require("enter chat", &[BncsState::LoggedOn, BncsState::InChat])?;
        let message = bc::EnterChat { username: username.into(), statstring: super::wire::CBytes(statstring.to_vec()) };
        let bs::BncsServer::EnterChat(reply) = self.request("enter chat", message.into(), 0x0a)? else { unreachable!() };
        self.unique_name = Some(reply.unique_name.clone());
        self.state = BncsState::InChat;
        Ok(reply)
    }

    /// SID_GETCHANNELLIST.
    pub fn channel_list(&mut self) -> RealmResult<Vec<String>> {
        let message = bc::GetChannelList { product: bc::PRODUCT_D2XP };
        let bs::BncsServer::ChannelList(reply) = self.request("channel list", message.into(), 0x0b)? else { unreachable!() };
        Ok(reply.channels)
    }

    /// SID_JOINCHANNEL, waiting for the channel event (or a channel error event). Returns
    /// the events that arrived up to it; later ones stay queued.
    pub fn join_channel(&mut self, flags: u32, channel: &str) -> RealmResult<Vec<bs::ChatEvent>> {
        self.require("join channel", &[BncsState::InChat])?;
        self.send(bc::JoinChannel { flags, channel: channel.into() }.into())?;
        let deadline = Instant::now() + self.config.timeout;
        let mut seen = Vec::new();
        loop {
            while let Some(event) = self.events.pop_front() {
                let id = event.event_id;
                seen.push(event);
                match id {
                    bs::chat_event::CHANNEL => {
                        // The member list follows the channel event at once.
                        self.pump(Duration::from_millis(300))?;
                        seen.extend(self.events.drain(..));
                        return Ok(seen);
                    }
                    bs::chat_event::CHANNEL_FULL | bs::chat_event::CHANNEL_DOES_NOT_EXIST | bs::chat_event::CHANNEL_RESTRICTED => {
                        return Err(RealmError::Refused { step: "join channel", code: id, info: Some(channel.into()) });
                    }
                    _ => {}
                }
            }
            let Some((id, body)) = self.link.recv(deadline)? else {
                return Err(RealmError::Timeout { step: "join channel" });
            };
            let message = Self::decode(id, &body)?;
            self.route(message)?;
        }
    }

    /// SID_CHATCOMMAND: a chat line or a slash command.
    ///
    /// A slash command (`/w *account text`, `/f l`, `/dnd`, `/away`) is allowed logged on outside a channel too (in
    /// a game the session is `LoggedOn` after SID_LEAVECHAT and SID_NOTIFYJOIN); a talk line needs a channel.
    /// PvPGN runs any text starting with `/` as a command with no channel check and sends talk only to a channel
    /// (server behaviour). How realmd answers a slash command outside a channel is not checked yet.
    pub fn send_chat(&mut self, text: &str) -> RealmResult<()> {
        self.require("chat", Self::chat_states(text))?;
        self.send(bc::ChatCommand { text: text.into() }.into())
    }

    /// The session states a SID_CHATCOMMAND line may be sent in (see [`Self::send_chat`]).
    pub fn chat_states(text: &str) -> &'static [BncsState] {
        if text.starts_with('/') { &[BncsState::LoggedOn, BncsState::InChat] } else { &[BncsState::InChat] }
    }

    /// A whisper (`/w name text`).
    pub fn whisper(&mut self, to: &str, text: &str) -> RealmResult<()> {
        self.send_chat(&format!("/w {to} {text}"))
    }

    /// SID_LEAVECHAT.
    pub fn leave_chat(&mut self) -> RealmResult<()> {
        self.send(bc::LeaveChat {}.into())?;
        if self.state == BncsState::InChat {
            self.state = BncsState::LoggedOn;
        }
        Ok(())
    }

    /// SID_NOTIFYJOIN: the client entered a realm game (no reply).
    pub fn notify_join(&mut self, game: &str, password: &str) -> RealmResult<()> {
        let message = bc::NotifyJoin {
            product: bc::PRODUCT_D2XP,
            product_version: bc::VERSION_BYTE_114,
            game_name: game.into(),
            game_password: password.into(),
        };
        self.send(message.into())?;
        if self.state == BncsState::InChat {
            self.state = BncsState::LoggedOn;
        }
        Ok(())
    }

    /// SID_LEAVEGAME (no reply).
    pub fn leave_game(&mut self) -> RealmResult<()> {
        self.send(bc::LeaveGame {}.into())
    }

    /// SID_NEWS_INFO, merged over every answer of one request. PvPGN sends
    /// one SID_NEWS_INFO per news entry newer than `newest_known`, then the welcome message with
    /// entry timestamp 0; realmd sends one message
    /// whose only entry is the timestamp-0 MOTD. The answer ends at the first entry with timestamp
    /// 0, or when no further SID_NEWS_INFO arrives within [`NEWS_QUIET`]; a single reply per
    /// request left the later messages for the next request.
    pub fn news(&mut self, newest_known: u32) -> RealmResult<bs::NewsInfo> {
        let bs::BncsServer::NewsInfo(mut merged) = self.request("news", bc::NewsInfo { newest_known }.into(), 0x46)? else { unreachable!() };
        while !merged.entries.iter().any(|e| e.timestamp == 0) {
            match self.wait_for("news", 0x46, NEWS_QUIET) {
                Ok(bs::BncsServer::NewsInfo(more)) => {
                    merged.oldest = merged.oldest.min(more.oldest);
                    merged.newest = merged.newest.max(more.newest);
                    merged.entries.extend(more.entries);
                }
                Ok(_) => unreachable!(),
                Err(RealmError::Timeout { .. }) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(merged)
    }

    /// SID_FRIENDSLIST.
    pub fn friends(&mut self) -> RealmResult<Vec<bs::Friend>> {
        let bs::BncsServer::FriendsList(reply) = self.request("friends list", bc::FriendsList {}.into(), 0x65)? else { unreachable!() };
        Ok(reply.friends)
    }

    /// SID_READUSERDATA. Use a fresh request ID for each read on this connection.
    pub fn read_user_data(&mut self, request_id: u32, accounts: &[&str], keys: &[&str]) -> RealmResult<bs::ReadUserData> {
        let message = bc::ReadUserData {
            request_id,
            accounts: accounts.iter().map(|s| s.to_string()).collect(),
            keys: keys.iter().map(|s| s.to_string()).collect(),
        };
        // A reply already routed by pump predates this request. Leave other queued messages
        // alone and discard wrong IDs while waiting for the current response.
        self.unsolicited.retain(|m| !matches!(m, bs::BncsServer::ReadUserData(_)));
        self.send(message.into())?;
        let deadline = Instant::now() + self.config.timeout;
        while Instant::now() < deadline {
            let Some((id, body)) = self.link.recv(deadline)? else { break };
            match Self::decode(id, &body)? {
                bs::BncsServer::ReadUserData(reply) if reply.request_id == request_id => return Ok(reply),
                bs::BncsServer::ReadUserData(_) => {}
                other => self.route(other)?,
            }
        }
        Err(RealmError::Timeout { step: "profile read" })
    }

    /// Read one account's Location. A zero-by-zero reply has no profile data. An empty field
    /// in a normal reply can be unset or withheld by the server.
    ///
    /// The reply has no account name. For another account, the caller must know the backend
    /// resolves the requested name. PvPGN falls back to the caller's own account for unknown names.
    pub fn read_profile_location(&mut self, request_id: u32, account: &str) -> RealmResult<Option<String>> {
        let mut reply = self.read_user_data(request_id, &[account], &[PROFILE_LOCATION])?;
        match (reply.num_accounts, reply.num_keys) {
            (0, 0) => Ok(None),
            (1, 1) => Ok(reply.values.pop()),
            _ => Err(RealmError::Protocol("unexpected profile Location reply dimensions".into())),
        }
    }

    /// Submit Location for the signed-in account and verify the resulting value with a fresh
    /// read. realmd's Location field accepts up to 64 bytes and strips ASCII control bytes.
    pub fn save_profile_location(&mut self, request_id: u32, location: &str) -> RealmResult<()> {
        self.require("profile write", &[BncsState::LoggedOn, BncsState::InChat])?;
        let account = self.account.clone().ok_or(RealmError::State { step: "profile write", state: self.state.name() })?;
        if location.len() > 64 || location.bytes().any(|b| b.is_ascii_control()) {
            return Err(RealmError::Protocol("profile Location must be at most 64 bytes without control characters".into()));
        }
        self.write_user_data(&account, &[(PROFILE_LOCATION, location)])?;
        if self.read_profile_location(request_id, &account)?.as_deref() != Some(location) {
            return Err(RealmError::Protocol("profile Location could not be confirmed by readback".into()));
        }
        Ok(())
    }

    /// SID_WRITEUSERDATA (no reply).
    pub fn write_user_data(&mut self, account: &str, values: &[(&str, &str)]) -> RealmResult<()> {
        let message = bc::WriteUserData {
            accounts: vec![account.into()],
            keys: values.iter().map(|(k, _)| k.to_string()).collect(),
            values: values.iter().map(|(_, v)| v.to_string()).collect(),
        };
        self.send(message.into())
    }

    /// SID_GETFILETIME.
    pub fn file_time(&mut self, request_id: u32, filename: &str) -> RealmResult<bs::GetFileTime> {
        let message = bc::GetFileTime { request_id, unknown: 0, filename: filename.into() };
        let bs::BncsServer::GetFileTime(reply) = self.request("file time", message.into(), 0x33)? else { unreachable!() };
        Ok(reply)
    }

    /// SID_CHECKAD. realmd answers only when an ad is configured, so this waits `wait`.
    pub fn check_ad(&mut self, last_ad_id: u32, current_time: u32, wait: Duration) -> RealmResult<Option<bs::CheckAd>> {
        let message = bc::CheckAd { platform: bc::PLATFORM_IX86, product: bc::PRODUCT_D2XP, last_ad_id, current_time };
        self.send(message.into())?;
        match self.wait_for("ad check", 0x15, wait) {
            Ok(bs::BncsServer::CheckAd(ad)) => Ok(Some(ad)),
            Ok(_) => unreachable!(),
            Err(RealmError::Timeout { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// SID_QUERYADURL.
    pub fn query_ad_url(&mut self, ad_id: u32) -> RealmResult<bs::QueryAdUrl> {
        let bs::BncsServer::QueryAdUrl(reply) = self.request("ad URL", bc::QueryAdUrl { ad_id }.into(), 0x41)? else { unreachable!() };
        Ok(reply)
    }

    /// SID_CLIENTID2.
    pub fn client_id(&mut self) -> RealmResult<bs::ClientId> {
        let message = bc::ClientId2 { server_version: 1, computer_name: "d2r-client".into(), user_name: "d2r-client".into(), ..Default::default() };
        let bs::BncsServer::ClientId(reply) = self.request("client id", message.into(), 0x05)? else { unreachable!() };
        Ok(reply)
    }

    /// SID_GETADVLISTEX (open Battle.net games; realmd lists none).
    pub fn adv_list(&mut self) -> RealmResult<bs::GetAdvListEx> {
        let message = bc::GetAdvListEx { num_games: 20, ..Default::default() };
        let bs::BncsServer::GetAdvListEx(reply) = self.request("open game list", message.into(), 0x09)? else { unreachable!() };
        Ok(reply)
    }

    /// SID_STARTADVEX3 (open Battle.net games; realmd acknowledges with 0).
    pub fn start_adv(&mut self, game_name: &str, password: &str) -> RealmResult<u32> {
        let message = bc::StartAdvEx3 { game_name: game_name.into(), game_password: password.into(), ..Default::default() };
        let bs::BncsServer::StartAdvEx3(reply) = self.request("open game advert", message.into(), 0x1c)? else { unreachable!() };
        Ok(reply.status)
    }

    /// SID_SETEMAIL (no reply).
    pub fn set_email(&mut self, email: &str) -> RealmResult<()> {
        self.send(bc::SetEmail { email: email.into() }.into())
    }

    /// True when the server asked for an e-mail address: a SID_SETEMAIL it sent (PvPGN sends it
    /// on a SID_LOGONRESPONSE2 logon of an account without one) or the NLS logon proof status
    /// 0x0E. Takes the request off the unsolicited queue. The client asks right after the
    /// logon.
    pub fn take_email_request(&mut self) -> bool {
        let before = self.unsolicited.len();
        self.unsolicited.retain(|m| m.id() != 0x59);
        before != self.unsolicited.len()
    }

    /// SID_RESETPASSWORD (0x5A, no reply), sent before a logon as the client's Get New
    /// Password does. realmd takes it before a logon and ignores it; PvPGN handles it.
    pub fn reset_password(&mut self, account: &str, email: &str) -> RealmResult<()> {
        self.send(bc::ResetPassword { account: account.into(), email: email.into() }.into())
    }

    /// SID_CHANGEEMAIL (0x5B, no reply), sent before a logon as the client's Change Email
    /// does. PvPGN changes it when the old address matches; realmd takes it only after a logon.
    pub fn change_email(&mut self, account: &str, old_email: &str, new_email: &str) -> RealmResult<()> {
        self.send(bc::ChangeEmail { account: account.into(), old_email: old_email.into(), new_email: new_email.into() }.into())
    }

    /// The password change for this server's logon type, before a logon: SID_CHANGEPASSWORD
    /// (0x31), or SID_AUTH_ACCOUNTCHANGE / SID_AUTH_ACCOUNTCHANGEPROOF (0x55 / 0x56) for NLS. A
    /// 0x31 status of 0 means changed, as clients read it (realmd answers so). PvPGN
    /// answers 1 for a change (as BNETDocs lists it), so there a change reads as a refusal.
    pub fn change_account_password(&mut self, account: &str, old_password: &str, new_password: &str) -> RealmResult<()> {
        self.require("password change", &[BncsState::VersionChecked])?;
        if self.info.logon_type != 0 {
            return self.change_password_nls(account, old_password, new_password);
        }
        self.change_password(account, old_password, new_password)
    }

    /// Downloads `filename` over a separate BNFTP connection to the same server.
    pub fn bnftp_fetch(&self, filename: &str) -> RealmResult<(bnftp::ReplyHeader, Vec<u8>)> {
        bnftp_fetch(self.config.server, self.config.timeout, filename)
    }
}

/// Downloads one file over BNFTP version 1.
pub fn bnftp_fetch(server: SocketAddr, timeout: Duration, filename: &str) -> RealmResult<(bnftp::ReplyHeader, Vec<u8>)> {
    let mut link = Link::open(server, timeout, PROTOCOL_BNFTP, Protocol::Bnftp)?;
    let request = bnftp::Request::new(bc::PLATFORM_IX86, bc::PRODUCT_D2XP, filename).to_body()?;
    link.send(0, &request)?;
    let deadline = Instant::now() + timeout;
    let header_length = loop {
        match bnftp::declared_header_length(&link.buffer) {
            Some(length) if link.buffer.len() >= length => break length,
            _ => {}
        }
        if !link.fill(deadline)? {
            return Err(RealmError::Timeout { step: "BNFTP header" });
        }
    };
    let header = bnftp::ReplyHeader::from_body(&link.buffer[..header_length])?;
    let size = header.file_size as usize;
    while link.buffer.len() < header_length + size {
        match link.fill(deadline) {
            Ok(true) => {}
            Ok(false) => return Err(RealmError::Timeout { step: "BNFTP data" }),
            Err(RealmError::Closed) => break,
            Err(e) => return Err(e),
        }
    }
    let end = (header_length + size).min(link.buffer.len());
    let data = link.buffer[header_length..end].to_vec();
    if data.len() != size {
        return Err(RealmError::Protocol(format!("BNFTP sent {} of {size} bytes", data.len())));
    }
    Ok((header, data))
}

/// The realm hand-off from SID_LOGONREALMEX.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealmTicket {
    /// The MCP address.
    pub address: SocketAddr,
    pub startup: mc::Startup,
    pub unique_name: String,
}

/// A character in the realm's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Character {
    pub name: String,
    pub expiration: u32,
    pub statstring: Vec<u8>,
    pub summary: Option<CharacterSummary>,
}

/// The D2GS hand-off from MCP_JOINGAME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameTicket {
    pub address: Ipv4Addr,
    pub port: u16,
    pub game_hash: u32,
    pub game_token: u16,
    pub game_name: String,
    /// The character as MCP_CHARLOGON chose it (class 0 = Amazon), when known.
    pub character: Option<(String, u8)>,
}

impl GameTicket {
    /// The d2r-client arguments the C# launcher passes: `play IP:PORT HASH TOKEN CLASS NAME`
    /// (decimal hash and token). `attach` selects the console client instead.
    pub fn client_args(&self, attach: bool) -> Option<Vec<String>> {
        let (name, class) = self.character.as_ref()?;
        Some(vec![
            if attach { "attach" } else { "play" }.into(),
            format!("{}:{}", self.address, self.port),
            self.game_hash.to_string(),
            self.game_token.to_string(),
            class.to_string(),
            name.clone(),
        ])
    }
}

/// Game settings for MCP_CREATEGAME.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewGame {
    pub name: String,
    pub password: String,
    pub description: String,
    pub difficulty: u32,
    pub level_difference: u8,
    pub max_players: u8,
}

impl NewGame {
    fn create_request(&self, request_id: u16) -> mc::CreateGame {
        mc::CreateGame {
            request_id,
            difficulty: self.difficulty,
            unknown: 1,
            level_difference: self.level_difference,
            max_players: self.max_players,
            game_name: self.name.clone(),
            password: self.password.clone(),
            description: self.description.clone(),
        }
    }

    /// The C# launcher's settings: Normal, no level restriction field set, 8 players.
    pub fn normal(name: &str, password: &str) -> Self {
        Self {
            name: name.into(),
            password: password.into(),
            description: String::new(),
            difficulty: mc::difficulty::NORMAL,
            level_difference: 0,
            max_players: 8,
        }
    }
}

/// Where a realm (MCP) session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpState {
    /// MCP_STARTUP passed; character calls are allowed.
    Started,
    /// A character is logged on; game calls are allowed.
    CharacterChosen,
    /// MCP_JOINGAME gave a ticket; the client now connects to D2GS.
    Joined,
}

impl McpState {
    fn name(self) -> &'static str {
        match self {
            Self::Started => "Started",
            Self::CharacterChosen => "CharacterChosen",
            Self::Joined => "Joined",
        }
    }
}

mod terror_zones;

/// A realm character server (MCP) connection.
pub struct McpSession {
    link: Link,
    timeout: Duration,
    game_port: u16,
    state: McpState,
    next_request: u16,
    // Available after the first successful list, independent of classic request IDs.
    character_acts_nonce: Option<u32>,
    terror_nonce: u32,
    terror_pending: Option<terror_zones::Pending>,
    character: Option<(String, u8)>,
    characters: Vec<Character>,
    queue_position: Option<u32>,
    unsolicited: VecDeque<ms::McpServer>,
}

impl McpSession {
    /// Connects to the ticket's MCP address and sends MCP_STARTUP.
    pub fn connect(ticket: &RealmTicket, config: &Config) -> RealmResult<Self> {
        let link = Link::open(ticket.address, config.timeout, PROTOCOL_BNCS, Protocol::Mcp)?;
        let mut session = Self {
            link,
            timeout: config.timeout,
            game_port: config.game_port,
            state: McpState::Started,
            next_request: 0,
            character_acts_nonce: None,
            terror_nonce: 0,
            terror_pending: None,
            character: None,
            characters: Vec::new(),
            queue_position: None,
            unsolicited: VecDeque::new(),
        };
        let ms::McpServer::Startup(reply) = session.request("realm startup", ticket.startup.clone().into(), 0x01)? else { unreachable!() };
        if reply.result != 0 {
            return Err(RealmError::Refused { step: "realm startup", code: reply.result, info: None });
        }
        Ok(session)
    }

    pub fn state(&self) -> McpState {
        self.state
    }
    pub fn trace(&self) -> &[TraceEntry] {
        &self.link.trace
    }
    /// The last character list.
    pub fn characters(&self) -> &[Character] {
        &self.characters
    }
    /// The last MCP_CREATEQUEUE position of the current or last create (cleared when a create begins).
    pub fn queue_position(&self) -> Option<u32> {
        self.queue_position
    }
    pub fn take_unsolicited(&mut self) -> Vec<ms::McpServer> {
        self.unsolicited.drain(..).collect()
    }

    fn require(&self, step: &'static str, allowed: &[McpState]) -> RealmResult<()> {
        if allowed.contains(&self.state) {
            Ok(())
        } else {
            Err(RealmError::State { step, state: self.state.name() })
        }
    }

    /// The next request id: 2, 4, 6, ... as the classic client counts (BNETDocs).
    fn request_id(&mut self) -> u16 {
        self.next_request = self.next_request.wrapping_add(2);
        self.next_request
    }

    pub fn send(&mut self, message: mc::McpClient) -> RealmResult<()> {
        // An unresolved private create cannot safely be retried or cancelled through legacy MCP.
        if self.terror_pending.is_some_and(|p| p.creating())
            && matches!(message.id(), 0x03 | 0x13 | mc::TERROR_ZONES_ID)
        {
            return Err(RealmError::State { step: "game creation", state: "private create pending" });
        }
        let body = message.encode_body()?;
        self.link.send(message.id(), &body)
    }

    /// Waits for message `id`; queue positions are recorded, other messages queued.
    pub fn wait_for(&mut self, step: &'static str, id: u8, timeout: Duration) -> RealmResult<ms::McpServer> {
        self.wait_for_until(step, id, Instant::now() + timeout)
    }

    fn wait_for_until(&mut self, step: &'static str, id: u8, deadline: Instant) -> RealmResult<ms::McpServer> {
        if let Some(at) = self.unsolicited.iter().position(|m| m.id() == id) {
            return Ok(self.unsolicited.remove(at).expect("position is in range"));
        }
        loop {
            let Some((got, body)) = self.link.recv(deadline)? else {
                return Err(RealmError::Timeout { step });
            };
            let message = ms::McpServer::decode(got, &body)?;
            if got == id {
                return Ok(message);
            }
            self.route(message);
        }
    }

    fn route(&mut self, message: ms::McpServer) {
        match message {
            ms::McpServer::CreateQueue(q) => self.queue_position = Some(q.position),
            other => self.unsolicited.push_back(other),
        }
    }

    /// Services the MCP socket between worker requests, including detecting EOF.
    pub fn pump(&mut self, duration: Duration) -> RealmResult<()> {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            let Some((id, body)) = self.link.recv(deadline)? else { break };
            self.route(ms::McpServer::decode(id, &body)?);
        }
        Ok(())
    }

    pub fn request(&mut self, step: &'static str, message: mc::McpClient, reply_id: u8) -> RealmResult<ms::McpServer> {
        self.send(message)?;
        self.wait_for(step, reply_id, self.timeout)
    }

    /// A delayed game-info or join reply cannot settle a later request. Only the current
    /// request ID can supply details or authorize a handoff, even after a timeout.
    fn request_game(&mut self, step: &'static str, message: mc::McpClient, id: u8, request_id: u16) -> RealmResult<ms::McpServer> {
        self.unsolicited.retain(|m| m.id() != id);
        self.send(message)?;
        let deadline = Instant::now() + self.timeout;
        while Instant::now() < deadline {
            let reply = self.wait_for_until(step, id, deadline)?;
            let answered = match &reply {
                ms::McpServer::GameInfo(r) => r.request_id,
                ms::McpServer::JoinGame(r) => r.request_id,
                _ => unreachable!("game info or join reply"),
            };
            if answered == request_id {
                return Ok(reply);
            }
        }
        Err(RealmError::Timeout { step })
    }

    fn check(step: &'static str, code: u32) -> RealmResult<()> {
        if code == 0 { Ok(()) } else { Err(RealmError::Refused { step, code, info: None }) }
    }

    /// MCP_CHARLIST2. When the answer fills `requested` and its account total (BNETDocs: "number of
    /// characters that exist on this account") is larger, the list is asked again for the total (at most
    /// [`CHAR_LIST_MAX`]), so a larger account is not cut at the caller's capacity.
    pub fn char_list2(&mut self, requested: u32) -> RealmResult<Vec<Character>> {
        let ms::McpServer::CharList2(mut reply) = self.request("character list", mc::CharList2 { requested }.into(), 0x19)? else { unreachable!() };
        let total = reply.total.min(CHAR_LIST_MAX);
        if reply.characters.len() as u32 >= requested && total > requested {
            let ms::McpServer::CharList2(all) = self.request("character list", mc::CharList2 { requested: total }.into(), 0x19)? else { unreachable!() };
            reply = all;
        }
        self.characters = reply
            .characters
            .into_iter()
            .map(|c| Character {
                summary: statstring::parse_character(&c.statstring.0),
                name: c.name,
                expiration: c.expiration,
                statstring: c.statstring.0,
            })
            .collect();
        self.character_acts_nonce.get_or_insert(0);
        Ok(self.characters.clone())
    }

    /// Ask our gateway for saved acts after [`Self::char_list2`]. Call only for a
    /// gateway known to support this extension. Classic realms are never probed.
    /// Match by name, as the list can change between requests.
    pub fn character_acts(&mut self) -> RealmResult<Vec<CharacterAct>> {
        let step = "character acts";
        self.require(step, &[McpState::Started, McpState::CharacterChosen])?;
        let Some(previous) = self.character_acts_nonce else {
            return Err(RealmError::State { step, state: "before MCP_CHARLIST2" });
        };
        let nonce = previous.wrapping_add(1);
        self.character_acts_nonce = Some(nonce);
        let request = mc::CharacterActs { version: mc::CHARACTER_ACTS_VERSION, nonce };
        self.unsolicited.retain(|m| !matches!(m, ms::McpServer::CharacterActs(_)));
        let ms::McpServer::CharacterActs(reply) = self.request(step, request.into(), 0xe2)? else { unreachable!() };
        if reply.nonce != nonce {
            return Err(RealmError::Protocol("character acts nonce mismatch".into()));
        }
        Ok(reply.characters)
    }

    /// MCP_CHARLIST (the older list; realmd does not answer it, so this times out there).
    pub fn char_list(&mut self, requested: u32) -> RealmResult<Vec<Character>> {
        let ms::McpServer::CharList(reply) = self.request("character list (0x17)", mc::CharList { requested }.into(), 0x17)? else { unreachable!() };
        Ok(reply
            .characters
            .into_iter()
            .map(|c| Character { summary: statstring::parse_character(&c.statstring.0), name: c.name, expiration: 0, statstring: c.statstring.0 })
            .collect())
    }

    /// MCP_CHARCREATE.
    pub fn char_create(&mut self, class: u32, flags: u16, name: &str) -> RealmResult<()> {
        self.require("character creation", &[McpState::Started, McpState::CharacterChosen])?;
        let message = mc::CharCreate { character_class: class, flags, name: name.into() };
        let ms::McpServer::CharCreate(reply) = self.request("character creation", message.into(), 0x02)? else { unreachable!() };
        Self::check("character creation", reply.result)
    }

    /// MCP_CHARDELETE.
    pub fn char_delete(&mut self, name: &str) -> RealmResult<()> {
        let request_id = self.request_id();
        let message = mc::CharDelete { request_id, name: name.into() };
        let ms::McpServer::CharDelete(reply) = self.request("character deletion", message.into(), 0x0a)? else { unreachable!() };
        // PvPGN d2cs answers request id 0; realmd echoes the request id, which clients
        // compare.
        if reply.request_id != request_id && reply.request_id != 0 {
            return Err(RealmError::Protocol(format!("character deletion answered request {} for {request_id}", reply.request_id)));
        }
        Self::check("character deletion", reply.result)
    }

    /// MCP_CHARUPGRADE.
    pub fn char_upgrade(&mut self, name: &str) -> RealmResult<()> {
        let ms::McpServer::CharUpgrade(reply) = self.request("character upgrade", mc::CharUpgrade { name: name.into() }.into(), 0x18)? else { unreachable!() };
        Self::check("character upgrade", reply.result)
    }

    /// MCP_CHARLOGON. The class comes from the last character list when the name is in it.
    pub fn char_logon(&mut self, name: &str) -> RealmResult<()> {
        let ms::McpServer::CharLogon(reply) = self.request("character logon", mc::CharLogon { name: name.into() }.into(), 0x07)? else { unreachable!() };
        Self::check("character logon", reply.result)?;
        let class = self
            .characters
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .and_then(|c| c.summary.as_ref().map(|s| s.class));
        self.character = class.map(|class| (name.to_string(), class));
        self.state = McpState::CharacterChosen;
        Ok(())
    }

    /// MCP_GAMELIST: every listed game, up to the end marker. PvPGN d2cs sends nothing at all
    /// for an empty list (it sends the end marker only after a game), so a timeout before the
    /// first entry is an empty list.
    pub fn game_list(&mut self, search: &str) -> RealmResult<Vec<ms::GameList>> {
        self.game_list_filtered(0, search)
    }

    /// MCP_GAMELIST with the client's filter word (the difficulty bits as in MCP_CREATEGAME); PvPGN d2cs
    /// filters on it, realmd ignores it. Same reply handling as [`Self::game_list`].
    pub fn game_list_filtered(&mut self, filter: u32, search: &str) -> RealmResult<Vec<ms::GameList>> {
        let request_id = self.request_id();
        self.send(mc::GameList { request_id, filter, search: search.into() }.into())?;
        let mut games = Vec::new();
        loop {
            let reply = match self.wait_for("game list", 0x05, self.timeout) {
                Err(RealmError::Timeout { .. }) if games.is_empty() => return Ok(games),
                other => other?,
            };
            let ms::McpServer::GameList(entry) = reply else { unreachable!() };
            if entry.request_id != request_id {
                continue;
            }
            if entry.is_end() {
                return Ok(games);
            }
            games.push(entry);
        }
    }

    /// MCP_GAMEINFO.
    pub fn game_info(&mut self, game: &str) -> RealmResult<ms::GameInfo> {
        let request_id = self.request_id();
        let ms::McpServer::GameInfo(reply) = self.request_game("game info", mc::GameInfo { request_id, game_name: game.into() }.into(), 0x06, request_id)? else { unreachable!() };
        Ok(reply)
    }

    /// MCP_CREATEGAME. Queue positions (MCP_CREATEQUEUE) are recorded on the way.
    pub fn create_game(&mut self, game: &NewGame) -> RealmResult<ms::CreateGame> {
        let request_id = self.begin_create_game(game)?;
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RealmError::Timeout { step: "game creation" });
            }
            if let Some(reply) = self.poll_create_game(request_id, left)? {
                return Ok(reply);
            }
        }
    }

    /// Sends MCP_CREATEGAME and returns its request id; `poll_create_game` reads the result. A server with a
    /// game-creation queue (PvPGN d2cs) answers with MCP_CREATEQUEUE positions first, which `queue_position` shows.
    pub fn begin_create_game(&mut self, game: &NewGame) -> RealmResult<u16> {
        self.require("game creation", &[McpState::CharacterChosen])?;
        self.terror_ready("game creation")?;
        let request_id = self.request_id();
        self.queue_position = None;
        // a result that came after MCP_CANCELGAMECREATE belongs to the cancelled request
        self.unsolicited.retain(|m| m.id() != 0x03);
        let message = game.create_request(request_id);
        self.send(message.into())?;
        Ok(request_id)
    }

    /// Waits up to `wait` for the MCP_CREATEGAME result of `request_id`: `None` while it has not come (queue
    /// positions are recorded meanwhile), the reply once the server accepted, an error for a refusal.
    pub fn poll_create_game(&mut self, request_id: u16, wait: Duration) -> RealmResult<Option<ms::CreateGame>> {
        let reply = match self.wait_for("game creation", 0x03, wait) {
            Ok(ms::McpServer::CreateGame(reply)) => reply,
            Ok(_) => unreachable!("wait_for returns the asked id"),
            Err(RealmError::Timeout { .. }) => return Ok(None),
            Err(e) => return Err(e),
        };
        if reply.request_id != request_id {
            return Err(RealmError::Protocol(format!("game creation answered request {} for {request_id}", reply.request_id)));
        }
        Self::check("game creation", reply.result)?;
        // the last position stays readable until the next create
        Ok(Some(reply))
    }

    /// MCP_JOINGAME: the D2GS ticket.
    pub fn join_game(&mut self, game: &str, password: &str) -> RealmResult<GameTicket> {
        self.require("game join", &[McpState::CharacterChosen])?;
        let request_id = self.request_id();
        let message = mc::JoinGame { request_id, game_name: game.into(), password: password.into() };
        let ms::McpServer::JoinGame(reply) = self.request_game("game join", message.into(), 0x04, request_id)? else { unreachable!() };
        Self::check("game join", reply.result)?;
        self.state = McpState::Joined;
        Ok(GameTicket {
            address: reply.game_server_ip.addr(),
            port: self.game_port,
            game_hash: reply.game_hash,
            game_token: reply.game_token,
            game_name: game.into(),
            character: self.character.clone(),
        })
    }

    /// After leaving a game the classic client stays on the MCP connection and may create
    /// or join another game.
    pub fn left_game(&mut self) {
        if self.state == McpState::Joined {
            self.state = McpState::CharacterChosen;
        }
    }

    /// MCP_MOTD.
    pub fn motd(&mut self) -> RealmResult<String> {
        let ms::McpServer::Motd(reply) = self.request("realm message of the day", mc::Motd {}.into(), 0x12)? else { unreachable!() };
        Ok(reply.text)
    }

    /// MCP_REQUESTLADDERDATA, assembling every piece.
    pub fn ladder(&mut self, ladder_type: u8, starting_position: u16) -> RealmResult<(u8, Vec<ms::LadderData>)> {
        self.send(mc::RequestLadderData { ladder_type, starting_position }.into())?;
        let mut assembler = ms::LadderAssembler::new();
        loop {
            let ms::McpServer::LadderChunk(chunk) = self.wait_for("ladder", 0x11, self.timeout)? else { unreachable!() };
            if let Some(done) = assembler.push(&chunk)? {
                return Ok(done);
            }
        }
    }

    /// The reply wait of the following calls (the ladder of an empty realm, for
    /// example, is never answered by PvPGN).
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Sends `message` and waits `wait` for a message with the same id; `None` when
    /// none came. For the ids without a public name (0x08..=0x10; their senders are
    /// UNRESOLVED and neither PvPGN d2cs nor realmd handles them).
    pub fn probe(&mut self, message: mc::McpClient, wait: Duration) -> RealmResult<Option<ms::McpServer>> {
        let id = message.id();
        self.send(message)?;
        match self.wait_for("MCP probe", id, wait) {
            Ok(reply) => Ok(Some(reply)),
            Err(RealmError::Timeout { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// MCP_CANCELGAMECREATE (no reply).
    pub fn cancel_create(&mut self) -> RealmResult<()> {
        self.send(mc::CancelGameCreate {}.into())
    }

    /// MCP_CHARRANK (no reply is known; realmd sends none).
    pub fn char_rank(&mut self, name: &str, hardcore: bool, expansion: bool) -> RealmResult<()> {
        self.send(mc::CharRank { name: name.into(), unknown1: hardcore.into(), unknown2: expansion.into() }.into())
    }
}
