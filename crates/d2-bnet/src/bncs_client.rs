//! BNCS messages from the client to the server (layout: spec/bncs/bncs_client.toml).
//!
//! Field layouts: BNETDocs packet pages (public protocol documentation), checked against what
//! realmd apps/realmd/bncs.zig reads (open-source server implementation). The empty messages
//! (0x00, 0x02, 0x10, 0x1f, 0x40, 0x57, 0x65) have no schema case: their body is empty.

use super::wire::{
    Body, CBytes, Field, Reader, WireError, WireResult, Writer, count_u32, dispatch, get_count,
    message, put_all,
};

/// "IX86" as the little-endian dword the wire holds.
pub const PLATFORM_IX86: u32 = u32::from_le_bytes(*b"68XI");
/// "D2XP" (Lord of Destruction).
pub const PRODUCT_D2XP: u32 = u32::from_le_bytes(*b"PX2D");
/// "D2DV" (classic Diablo II).
pub const PRODUCT_D2DV: u32 = u32::from_le_bytes(*b"VD2D");
/// The 1.14d version byte.
pub const VERSION_BYTE_114: u32 = 0x0e;

message!(
    /// 0x00 SID_NULL: a keep-alive with an empty body.
    KeepAlive {}
);
message!(
    /// 0x02 SID_STOPADV: an empty body. The client sends it only in open Battle.net games, and when a
    /// hosted game reaches four players (the id is BNETDocs' SID_STOPADV). Realm games never send it.
    StopAdv {}
);
message!(
    /// 0x09 SID_GETADVLISTEX: the open Battle.net game list (realmd lists none; realm games
    /// are listed over MCP).
    GetAdvListEx {
        game_type: u16,
        sub_game_type: u16,
        viewing_filter: u32,
        reserved: u32,
        num_games: u32,
        game_name: String,
        game_password: String,
        statstring: String,
    }
);
message!(
    /// 0x0A SID_ENTERCHAT. D2 sends the character name it wants and the statstring; realmd
    /// derives the unique name from it.
    EnterChat { username: String, statstring: CBytes }
);
message!(
    /// 0x0B SID_GETCHANNELLIST.
    GetChannelList { product: u32 }
);
message!(
    /// 0x0C SID_JOINCHANNEL. Flags: 0 normal, 1 first join, 2 forced, 5 first join (D2).
    JoinChannel { flags: u32, channel: String }
);
message!(
    /// 0x0E SID_CHATCOMMAND: a chat line or a slash command (/w, /f, /guild, ...).
    ChatCommand { text: String }
);
message!(
    /// 0x10 SID_LEAVECHAT.
    LeaveChat {}
);
message!(
    /// 0x15 SID_CHECKAD.
    CheckAd { platform: u32, product: u32, last_ad_id: u32, current_time: u32 }
);
message!(
    /// 0x16 SID_CLICKAD.
    ClickAd { ad_id: u32, request_type: u32 }
);
message!(
    /// 0x1C SID_STARTADVEX3 (open Battle.net games; closed realms use MCP).
    StartAdvEx3 {
        state: u32,
        elapsed: u32,
        game_type: u16,
        sub_type: u16,
        provider_version: u32,
        ladder: u32,
        game_name: String,
        game_password: String,
        statstring: CBytes,
    }
);
message!(
    /// 0x1E SID_CLIENTID2. BNETDocs swaps the two registration dwords for server version 0,
    /// so both are kept in wire order.
    ClientId2 {
        server_version: u32,
        registration_a: u32,
        registration_b: u32,
        account_number: u32,
        registration_token: u32,
        computer_name: String,
        user_name: String,
    }
);
message!(
    /// 0x1F SID_LEAVEGAME.
    LeaveGame {}
);
message!(
    /// 0x21 SID_DISPLAYAD.
    DisplayAd { platform: u32, product: u32, ad_id: u32, filename: String, url: String }
);
message!(
    /// 0x22 SID_NOTIFYJOIN: tells Battle.net the client entered a game.
    NotifyJoin { product: u32, product_version: u32, game_name: String, game_password: String }
);
message!(
    /// 0x25 SID_PING: the client echoes the server's cookie.
    Ping { cookie: u32 }
);

/// 0x26 SID_READUSERDATA: profile keys of one or more accounts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadUserData {
    pub request_id: u32,
    pub accounts: Vec<String>,
    pub keys: Vec<String>,
}

impl Body for ReadUserData {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        w.u32(count_u32(self.accounts.len(), "num_accounts")?);
        w.u32(count_u32(self.keys.len(), "num_keys")?);
        w.u32(self.request_id);
        put_all(w, &self.accounts, "accounts")?;
        put_all(w, &self.keys, "keys")
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let num_accounts = r.u32("num_accounts")? as usize;
        let num_keys = r.u32("num_keys")? as usize;
        let request_id = r.u32("request_id")?;
        Ok(Self {
            request_id,
            accounts: get_count(r, num_accounts, "accounts")?,
            keys: get_count(r, num_keys, "keys")?,
        })
    }
}

/// 0x27 SID_WRITEUSERDATA: `values` holds one value per account and key, account-major.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WriteUserData {
    pub accounts: Vec<String>,
    pub keys: Vec<String>,
    pub values: Vec<String>,
}

impl Body for WriteUserData {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        if self.values.len() != self.accounts.len() * self.keys.len() {
            return Err(WireError::InvalidValue { field: "values" });
        }
        w.u32(count_u32(self.accounts.len(), "num_accounts")?);
        w.u32(count_u32(self.keys.len(), "num_keys")?);
        put_all(w, &self.accounts, "accounts")?;
        put_all(w, &self.keys, "keys")?;
        put_all(w, &self.values, "values")
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let num_accounts = r.u32("num_accounts")? as usize;
        let num_keys = r.u32("num_keys")? as usize;
        let accounts = get_count(r, num_accounts, "accounts")?;
        let keys = get_count(r, num_keys, "keys")?;
        let total = num_accounts.checked_mul(num_keys).ok_or(WireError::InvalidValue { field: "values" })?;
        Ok(Self { accounts, keys, values: get_count(r, total, "values")? })
    }
}

message!(
    /// 0x31 SID_CHANGEPASSWORD: the old password proof and the new password hash.
    ChangePassword {
        client_token: u32,
        server_token: u32,
        old_password_proof: [u8; 20],
        new_password_hash: [u8; 20],
        account: String,
    }
);
message!(
    /// 0x33 SID_GETFILETIME.
    GetFileTime { request_id: u32, unknown: u32, filename: String }
);
message!(
    /// 0x3A SID_LOGONRESPONSE2.
    LogonResponse2 { client_token: u32, server_token: u32, password_proof: [u8; 20], account: String }
);
message!(
    /// 0x3D SID_CREATEACCOUNT2.
    CreateAccount2 { password_hash: [u8; 20], account: String }
);
message!(
    /// 0x3E SID_LOGONREALMEX.
    LogonRealmEx { client_token: u32, realm_password_hash: [u8; 20], realm_title: String }
);
message!(
    /// 0x40 SID_QUERYREALMS2.
    QueryRealms2 {}
);
message!(
    /// 0x41 SID_QUERYADURL.
    QueryAdUrl { ad_id: u32 }
);
message!(
    /// 0x45 SID_NETGAMEPORT (Warcraft III; modelled for completeness).
    NetGamePort { port: u16 }
);
message!(
    /// 0x46 SID_NEWS_INFO: asks for news newer than a timestamp.
    NewsInfo { newest_known: u32 }
);
message!(
    /// 0x50 SID_AUTH_INFO: the first message of the logon.
    AuthInfo {
        protocol_id: u32,
        platform: u32,
        product: u32,
        version_byte: u32,
        language: u32,
        local_ip: u32,
        timezone_bias: u32,
        locale_id: u32,
        language_id: u32,
        country_abbreviation: String,
        country: String,
    }
);

impl AuthInfo {
    /// The body the C# launcher and the python probe send: LoD on IX86, version 0x0e, every
    /// locale field zero, "USA" / "United States".
    pub fn classic_lod() -> Self {
        Self {
            platform: PLATFORM_IX86,
            product: PRODUCT_D2XP,
            version_byte: VERSION_BYTE_114,
            country_abbreviation: "USA".into(),
            country: "United States".into(),
            ..Self::default()
        }
    }
}

message!(
    /// One CD key of SID_AUTH_CHECK.
    CdKey { key_length: u32, product: u32, public_value: u32, unknown: u32, hashed_key: [u8; 20] }
);

/// 0x51 SID_AUTH_CHECK: the version check answer and the CD keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuthCheck {
    pub client_token: u32,
    pub exe_version: u32,
    pub exe_hash: u32,
    pub spawn: u32,
    pub keys: Vec<CdKey>,
    pub exe_info: CBytes,
    pub key_owner: String,
}

impl AuthCheck {
    /// The keyless check the local realm accepts: the C# launcher puts the first four bytes
    /// of the modern check-revision answer into the hash dword and the rest into the exe
    /// information, with exe version 0.
    pub fn modern(client_token: u32, answer: &[u8], key_owner: &str) -> WireResult<Self> {
        let head: [u8; 4] = answer
            .get(..4)
            .and_then(|b| b.try_into().ok())
            .ok_or(WireError::InvalidValue { field: "answer" })?;
        Ok(Self {
            client_token,
            exe_hash: u32::from_le_bytes(head),
            exe_info: CBytes(answer[4..].to_vec()),
            key_owner: key_owner.into(),
            ..Self::default()
        })
    }
}

impl Body for AuthCheck {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        w.u32(self.client_token);
        w.u32(self.exe_version);
        w.u32(self.exe_hash);
        w.u32(count_u32(self.keys.len(), "num_keys")?);
        w.u32(self.spawn);
        put_all(w, &self.keys, "keys")?;
        self.exe_info.put(w, "exe_info")?;
        self.key_owner.put(w, "key_owner")
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let client_token = r.u32("client_token")?;
        let exe_version = r.u32("exe_version")?;
        let exe_hash = r.u32("exe_hash")?;
        let num_keys = r.u32("num_keys")? as usize;
        let spawn = r.u32("spawn")?;
        Ok(Self {
            client_token,
            exe_version,
            exe_hash,
            spawn,
            keys: get_count(r, num_keys, "keys")?,
            exe_info: CBytes::get(r, "exe_info")?,
            key_owner: String::get(r, "key_owner")?,
        })
    }
}

message!(
    /// 0x52 SID_AUTH_ACCOUNTCREATE: NLS account creation, salt and verifier (BNETDocs).
    AuthAccountCreate { salt: [u8; 32], verifier: [u8; 32], username: String }
);
message!(
    /// 0x54 SID_AUTH_ACCOUNTLOGONPROOF: the NLS client proof M1.
    AuthAccountLogonProof { client_proof: [u8; 20] }
);

message!(
    /// 0x53 SID_AUTH_ACCOUNTLOGON: NLS logon, client key A and the account (BNETDocs).
    AuthAccountLogon { client_key: [u8; 32], username: String }
);

message!(
    /// 0x59 SID_SETEMAIL.
    SetEmail { email: String }
);
message!(
    /// 0x5A SID_RESETPASSWORD.
    ResetPassword { account: String, email: String }
);
message!(
    /// 0x5B SID_CHANGEEMAIL.
    ChangeEmail { account: String, old_email: String, new_email: String }
);
message!(
    /// 0x65 SID_FRIENDSLIST.
    FriendsList {}
);

// The ids below cover the rest of what a classic client sends and the historic logon that PvPGN
// still serves (BNETDocs packet pages; wire formats). realmd accepts 0x06, 0x07, 0x12, 0x29,
// 0x42 and 0x5D silently (`bncs.zig`).

message!(
    /// 0x05 SID_CLIENTID: the historic client registration (BNETDocs; PvPGN answers with 0x05
    /// and the server token in 0x28). Current clients send 0x1E instead. Both names are
    /// optional on PvPGN.
    ClientId {
        registration_version: u32,
        registration_authority: u32,
        account_number: u32,
        registration_token: u32,
        computer_name: Option<String>,
        user_name: Option<String>,
    }
);
message!(
    /// 0x06 SID_STARTVERSIONING: platform, product, version byte and a zero dword (16 bytes).
    StartVersioning { platform: u32, product: u32, version_byte: u32, unknown: u32 }
);
message!(
    /// 0x07 SID_REPORTVERSION: the version check answer of the historic logon.
    ReportVersion { platform: u32, product: u32, version_byte: u32, exe_version: u32, exe_hash: u32, exe_info: CBytes }
);
message!(
    /// 0x12 SID_LOCALEINFO: system and local FILETIMEs, the bias in minutes, the system and user
    /// locale ids, the user language id and four locale strings (the Windows locale values
    /// LOCALE_SABBREVLANGNAME, LOCALE_ICOUNTRY, LOCALE_SABBREVCTRYNAME, LOCALE_SENGCOUNTRY).
    LocaleInfo {
        system_time: u64,
        local_time: u64,
        timezone_bias: u32,
        system_locale_id: u32,
        user_locale_id: u32,
        user_language_id: u32,
        language_abbreviation: String,
        country_code: String,
        country_abbreviation: String,
        country: String,
    }
);
message!(
    /// 0x29 SID_LOGONRESPONSE: the historic logon, the same proof as 0x3A.
    LogonResponse { client_token: u32, server_token: u32, password_proof: [u8; 20], account: String }
);
message!(
    /// 0x2A SID_CREATEACCOUNT: the historic account creation (BNETDocs). Current clients
    /// do not send it.
    CreateAccount { password_hash: [u8; 20], account: String }
);

/// 0x42 SID_CDKEY3: client token, key count, a third dword, the key blocks of 0x51 and the
/// owner (0x31 + owner bytes for one key, 0x55 for two). The client fills the third
/// dword with its product id; PvPGN's sample shows 0.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CdKey3 {
    pub client_token: u32,
    pub unknown: u32,
    pub keys: Vec<CdKey>,
    pub key_owner: String,
}

impl Body for CdKey3 {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        w.u32(self.client_token);
        w.u32(count_u32(self.keys.len(), "num_keys")?);
        w.u32(self.unknown);
        put_all(w, &self.keys, "keys")?;
        self.key_owner.put(w, "key_owner")
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let client_token = r.u32("client_token")?;
        let num_keys = r.u32("num_keys")? as usize;
        let unknown = r.u32("unknown")?;
        Ok(Self { client_token, unknown, keys: get_count(r, num_keys, "keys")?, key_owner: String::get(r, "key_owner")? })
    }
}

/// 0x4B SID_EXTRAWORK: the answer to SID_OPTIONALWORK / SID_REQUIREDWORK (0x4A / 0x4C): game type, the
/// length of the work data, then the data (BNETDocs; the client sends game type 1, the length and
/// that many bytes). No server sends 0x4A / 0x4C to D2XP, so this is library completeness.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtraWork {
    pub game_type: u16,
    pub work: Vec<u8>,
}

impl Body for ExtraWork {
    fn encode_body(&self, w: &mut Writer) -> WireResult<()> {
        w.u16(self.game_type);
        w.u16(super::wire::count_u16(self.work.len(), "length")?);
        w.bytes(&self.work);
        Ok(())
    }
    fn decode_body(r: &mut Reader<'_>) -> WireResult<Self> {
        let game_type = r.u16("game_type")?;
        let length = r.u16("length")? as usize;
        Ok(Self { game_type, work: r.bytes(length, "work")?.to_vec() })
    }
}

message!(
    /// 0x55 SID_AUTH_ACCOUNTCHANGE: NLS password change, step one: client key A for the old
    /// password and the account.
    AuthAccountChange { client_key: [u8; 32], username: String }
);
message!(
    /// 0x56 SID_AUTH_ACCOUNTCHANGEPROOF: the old password's proof M1, then the new salt and
    /// verifier (84 bytes).
    AuthAccountChangeProof { client_proof: [u8; 20], new_salt: [u8; 32], new_verifier: [u8; 32] }
);
message!(
    /// 0x57 SID_AUTH_ACCOUNTUPGRADE: an empty body.
    AuthAccountUpgrade {}
);
message!(
    /// 0x58 SID_AUTH_ACCOUNTUPGRADEPROOF: client token, the OLS password proof for the server
    /// token of 0x57, then the NLS salt and verifier (88 bytes).
    AuthAccountUpgradeProof { client_token: u32, password_proof: [u8; 20], salt: [u8; 32], verifier: [u8; 32] }
);
message!(
    /// 0x5D SID_REPORTCRASH: the previous crash dump the client stored, at most 1500 bytes.
    /// Kept raw.
    ReportCrash { dump: super::wire::Rest }
);

dispatch!(
    /// Every client-to-server BNCS message this codec models.
    BncsClient {
        0x00 => KeepAlive,
        0x02 => StopAdv,
        0x05 => ClientId,
        0x06 => StartVersioning,
        0x07 => ReportVersion,
        0x09 => GetAdvListEx,
        0x0a => EnterChat,
        0x0b => GetChannelList,
        0x0c => JoinChannel,
        0x0e => ChatCommand,
        0x10 => LeaveChat,
        0x12 => LocaleInfo,
        0x15 => CheckAd,
        0x16 => ClickAd,
        0x1c => StartAdvEx3,
        0x1e => ClientId2,
        0x1f => LeaveGame,
        0x21 => DisplayAd,
        0x22 => NotifyJoin,
        0x25 => Ping,
        0x26 => ReadUserData,
        0x27 => WriteUserData,
        0x29 => LogonResponse,
        0x2a => CreateAccount,
        0x31 => ChangePassword,
        0x33 => GetFileTime,
        0x3a => LogonResponse2,
        0x3d => CreateAccount2,
        0x3e => LogonRealmEx,
        0x40 => QueryRealms2,
        0x41 => QueryAdUrl,
        0x42 => CdKey3,
        0x45 => NetGamePort,
        0x46 => NewsInfo,
        0x4b => ExtraWork,
        0x50 => AuthInfo,
        0x51 => AuthCheck,
        0x52 => AuthAccountCreate,
        0x53 => AuthAccountLogon,
        0x54 => AuthAccountLogonProof,
        0x55 => AuthAccountChange,
        0x56 => AuthAccountChangeProof,
        0x57 => AuthAccountUpgrade,
        0x58 => AuthAccountUpgradeProof,
        0x59 => SetEmail,
        0x5a => ResetPassword,
        0x5b => ChangeEmail,
        0x5d => ReportCrash,
        0x65 => FriendsList,
    }
);
