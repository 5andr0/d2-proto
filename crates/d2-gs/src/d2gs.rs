#[cfg(feature = "client")]
use std::io::{self, Read, Write};
#[cfg(feature = "client")]
use std::net::{SocketAddr, TcpStream};
#[cfg(feature = "client")]
use std::time::Duration;

#[cfg(feature = "client")]
use crate::layout::server_bootstrap::{packet as bootstrap_op, ServerBootstrap};

/// The server bootstrap messages `enter` waits for (`spec/d2gs/server_bootstrap.toml`).
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
enum Bootstrap {
    Greeting,
    GameFlags,
    Ready,
    LoadSuccess,
}

#[cfg(feature = "client")]
impl Bootstrap {
    fn opcode(self) -> u8 {
        let op = match self {
            Self::Greeting => bootstrap_op::GREETING,
            Self::GameFlags => bootstrap_op::GAME_FLAGS,
            Self::Ready => bootstrap_op::READY,
            Self::LoadSuccess => bootstrap_op::LOAD_SUCCESS,
        };
        op as u8
    }
}

#[cfg(feature = "client")]
fn bootstrap_error(error: d2_bits::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

// Every classic 1.14d world frame
// is sized before its decoder runs (`decode_world`), so an opcode without a decoder becomes `Other` instead of
// ending the session.
#[path = "d2gs_s2c_lengths.rs"]
#[allow(dead_code)] // the generated GAME_FLAGS_LEN is the bootstrap reader's width, kept with the table
mod d2gs_s2c_lengths;
#[cfg(feature = "client")]
#[path = "d2gs_s2c_variable.rs"]
mod d2gs_s2c_variable;

/// The pinned fixed width of a server id (`d2gs_s2c_lengths`, with its overrides), exposed
/// for the cross-check against the full 1.14d sizer of `d2gs_messages`.
pub fn framing_fixed_len(opcode: u8) -> Option<usize> {
    d2gs_s2c_lengths::fixed_len(opcode)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Position {
    pub x: u16,
    pub y: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SkillHand {
    Left,
    Right,
}

#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    Walk(Position),
    Run(Position),
    CastAt(Position),
    CastOn {
        unit_type: u32,
        unit_id: u32,
    },
    /// Client 0x04 `RunToEntity` (9 bytes: u32 unit type, u32 unit id): the server paths the player to the unit,
    /// re-planning around obstacles while the target unit is set (the client sends it for a click on a distant
    /// object). The same bytes as `movement::MoveCommand::RunToUnit` (`command_catalogue_tests`).
    RunToUnit {
        unit_type: u32,
        unit_id: u32,
    },
    SelectSkill {
        id: u16,
        hand: SkillHand,
        source: u32,
    },
    Enter,
    Leave,
    /// Client 0x40 `RequestQuestData` (1 byte): the server answers with the player's quest record (0x28), the quest
    /// values (0x50) and the status list (0x52) (`crate::quest_status` note).
    RequestQuestData,
}

#[cfg(feature = "client")]
impl Command {
    pub fn write(self, output: &mut impl Write) -> io::Result<()> {
        let mut frame = [0; 9];
        let length = match self {
            Self::Walk(pos) | Self::Run(pos) | Self::CastAt(pos) => {
                frame[0] = match self {
                    Self::Walk(_) => 0x01,
                    Self::Run(_) => 0x03,
                    _ => 0x0c,
                };
                frame[1..3].copy_from_slice(&pos.x.to_le_bytes());
                frame[3..5].copy_from_slice(&pos.y.to_le_bytes());
                5
            }
            Self::RunToUnit { unit_type, unit_id } => {
                frame[0] = 0x04;
                frame[1..5].copy_from_slice(&unit_type.to_le_bytes());
                frame[5..9].copy_from_slice(&unit_id.to_le_bytes());
                9
            }
            Self::CastOn { unit_type, unit_id } => {
                frame[0] = 0x0d;
                frame[1..5].copy_from_slice(&unit_type.to_le_bytes());
                frame[5..9].copy_from_slice(&unit_id.to_le_bytes());
                9
            }
            Self::SelectSkill { id, hand, source } => {
                frame[0] = 0x3c;
                frame[1..3].copy_from_slice(&id.to_le_bytes());
                frame[4] = if hand == SkillHand::Left { 0x80 } else { 0 };
                frame[5..9].copy_from_slice(&source.to_le_bytes());
                9
            }
            Self::Leave => {
                frame[0] = 0x69;
                1
            }
            Self::Enter => {
                frame[0] = 0x6b;
                1
            }
            Self::RequestQuestData => {
                frame[0] = 0x40;
                1
            }
        };
        output.write_all(&frame[..length])
    }
}

/// The two ordinary storage-panel close buttons in the 0x4F family.
#[cfg(feature = "client")]
#[derive(Clone, Copy, Debug)]
pub enum StorageClose {
    Stash,
    Cube,
}

#[cfg(feature = "client")]
pub struct GameLogon<'a> {
    pub game_hash: u32,
    pub game_token: u16,
    pub character_class: u8,
    pub locale: u8,
    pub character_name: &'a str,
}

#[cfg(feature = "client")]
impl GameLogon<'_> {
    pub fn encode(&self) -> io::Result<[u8; 37]> {
        self.encode_for(None)
    }

    fn encode_for(&self, profile: Option<crate::d2r::Profile>) -> io::Result<[u8; 37]> {
        let name = self.character_name.as_bytes();
        let invalid = if let Some(profile) = profile {
            profile.validate()?;
            if self.character_class > 7 || (self.character_class == 7 && !profile.supports(crate::d2r::CAP_WARLOCK)) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "unsupported native character class"));
            }
            self.character_name.chars().any(char::is_control)
        } else {
            !name.is_ascii() || name.contains(&0)
        };
        if name.is_empty() || name.len() > 15 || invalid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid character name",
            ));
        }
        let mut frame = [0; 37];
        frame[0] = 0x68;
        frame[1..5].copy_from_slice(&self.game_hash.to_le_bytes());
        frame[5..7].copy_from_slice(&self.game_token.to_le_bytes());
        frame[7] = self.character_class;
        frame[8..12].copy_from_slice(&crate::open_game::CLIENT_VERSION.to_le_bytes());
        frame[12..16].copy_from_slice(&crate::open_game::PRODUCT_EXPANSION.to_le_bytes());
        frame[16..20].copy_from_slice(&crate::open_game::JOIN_CONSTANT.to_le_bytes());
        frame[20] = self.locale;
        frame[21..21 + name.len()].copy_from_slice(name);
        Ok(frame)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GameFlags {
    pub difficulty: u8,
    pub flags: u32,
    pub expansion: bool,
    pub ladder: bool,
}

#[cfg(feature = "client")]
const PACKET_HEADER_PREFIX: &str = "[d2gs-header]";

#[cfg(feature = "client")]
struct PacketHeader {
    sequence: u64,
    phase: &'static str,
    direction: &'static str,
    opcode: u8,
}

#[cfg(feature = "client")]
struct PacketHeaders<W> {
    output: Option<W>,
    sequence: u64,
    world: Option<PacketHeader>,
}

#[cfg(feature = "client")]
impl<W: Write> PacketHeaders<W> {
    fn new(output: Option<W>) -> Self {
        Self { output, sequence: 0, world: None }
    }

    fn observe(&mut self, phase: &'static str, direction: &'static str, opcode: u8) -> Option<PacketHeader> {
        self.output.as_ref()?;
        self.sequence += 1;
        let header = PacketHeader { sequence: self.sequence, phase, direction, opcode };
        self.report(&header, "seen", None);
        Some(header)
    }

    fn finish(&mut self, header: Option<PacketHeader>, outcome: &str, length: Option<usize>) {
        if let Some(header) = header {
            self.report(&header, outcome, length);
        }
    }

    fn finish_world(&mut self, outcome: &str, length: Option<usize>) {
        let header = self.world.take();
        self.finish(header, outcome, length);
    }

    fn report(&mut self, header: &PacketHeader, outcome: &str, length: Option<usize>) {
        if let Some(output) = self.output.as_mut() {
            let length = if let Some(length) = length {
                length.to_string()
            } else {
                "?".into()
            };
            let _ = writeln!(
                output,
                "{PACKET_HEADER_PREFIX} seq={} subsystem=d2gs phase={} dir={} opcode=0x{:02x} outcome={outcome} len={length}",
                header.sequence, header.phase, header.direction, header.opcode,
            );
            let _ = output.flush();
        }
    }
}

#[cfg(feature = "client")]
mod combat_attribution;

#[cfg(feature = "client")]
pub struct Session {
    profile: Option<crate::d2r::Profile>,
    mod_manifest: Option<crate::d2r::ModManifest>,
    /// Server bytes inflated once the greeting or a later 0xAF turns compression on.
    stream: crate::d2gs_compression::Inbound<crate::d2gs_capture::Wire>,
    world_buffer: Vec<u8>,
    frame: Vec<u8>,
    headers: PacketHeaders<io::Stderr>,
    combat_attribution: Option<combat_attribution::Trace>,
    pub flags: GameFlags,
    /// The client commands written through [`Self::write_command`].
    commands_written: u64,
}

#[cfg(feature = "client")]
impl Session {
    /// Enter a game through the 1.14d game connection.
    pub fn connect(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        timeout: Duration,
    ) -> io::Result<Self> {
        Self::connect_uploading(address, logon, &[], timeout, None)
    }

    /// Enter a native realm game with a server-owned character. The realm ticket
    /// follows profile negotiation. No save parts are sent on this connection.
    pub fn connect_realm_d2r(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        timeout: Duration,
        profile: crate::d2r::Profile,
    ) -> io::Result<Self> {
        Self::connect_realm_d2r_with_mods(address, logon, timeout, profile, &[])
            .map_err(mod_negotiation_to_io)
    }

    /// Like [`Self::connect_realm_d2r`], advertising `installed_mods` during the `0xE9`–`0xEB`
    /// mod handshake and preserving structured [`crate::d2r::ModNegotiationError::Rejected`] errors.
    pub fn connect_realm_d2r_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        timeout: Duration,
        profile: crate::d2r::Profile,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        if profile.capabilities != crate::d2r::ALL_CAPABILITIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected the native realm profile",
            )
            .into());
        }
        Self::connect_uploading_with_mods(address, logon, &[], timeout, Some(profile), installed_mods)
    }

    /// Enter an open (TCP/IP) game: the join request, then the character save in 0x6C parts
    /// (`open_game::upload_parts`) before the server's game flags. `logon.game_token` is
    /// [`crate::open_game::OPEN_GAME_ID`] for an open game. A server refusal (0xB4) is an error of kind
    /// `ConnectionRefused` that names the code.
    pub fn connect_open(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        timeout: Duration,
    ) -> io::Result<Self> {
        Self::open_game_with_mods(address, logon, save, timeout, None, &[])
            .map_err(mod_negotiation_to_io)
    }

    /// Require an exact native profile before sending a login or any character bytes.
    pub fn connect_open_d2r(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        timeout: Duration,
        profile: crate::d2r::Profile,
    ) -> io::Result<Self> {
        Self::connect_open_d2r_with_mods(address, logon, save, timeout, profile, &[])
            .map_err(mod_negotiation_to_io)
    }

    /// Like [`Self::connect_open_d2r`], advertising `installed_mods` during the `0xE9`–`0xEB`
    /// mod handshake and preserving structured [`crate::d2r::ModNegotiationError::Rejected`] errors.
    pub fn connect_open_d2r_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        timeout: Duration,
        profile: crate::d2r::Profile,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        if profile.supports(crate::d2r::CAP_SHARED_STASH) {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "expected paired upload").into(),
            );
        }
        Self::open_game_with_mods(address, logon, save, timeout, Some(profile), installed_mods)
    }

    /// Native TCP/IP only. Negotiate the dedicated profile before sending either image.
    pub fn connect_open_stash_d2r(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        stash: &[u8],
        generation: u64,
        timeout: Duration,
        profile: crate::d2r::Profile,
    ) -> io::Result<Self> {
        Self::connect_open_stash_d2r_with_mods(
            address,
            logon,
            save,
            stash,
            generation,
            timeout,
            profile,
            &[],
        )
        .map_err(mod_negotiation_to_io)
    }

    /// Like [`Self::connect_open_stash_d2r`], advertising `installed_mods` during the `0xE9`–`0xEB`
    /// mod handshake and preserving structured [`crate::d2r::ModNegotiationError::Rejected`] errors.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_open_stash_d2r_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        stash: &[u8],
        generation: u64,
        timeout: Duration,
        profile: crate::d2r::Profile,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        if !profile.shared_stash() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected shared stash profile",
            )
            .into());
        }
        let frames = crate::stash::upload_frames(save, stash, generation)?;
        Self::connect_uploading_with_mods(
            address,
            logon,
            &frames,
            timeout,
            Some(profile),
            installed_mods,
        )
    }

    /// Native realm only. The realm owns both images and accepts no uploads.
    pub fn connect_realm_stash_d2r(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        timeout: Duration,
        profile: crate::d2r::Profile,
    ) -> io::Result<Self> {
        Self::connect_realm_stash_d2r_with_mods(address, logon, timeout, profile, &[])
            .map_err(mod_negotiation_to_io)
    }

    /// Like [`Self::connect_realm_stash_d2r`], advertising `installed_mods` during the `0xE9`–`0xEB`
    /// mod handshake and preserving structured [`crate::d2r::ModNegotiationError::Rejected`] errors.
    pub fn connect_realm_stash_d2r_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        timeout: Duration,
        profile: crate::d2r::Profile,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        if !profile.shared_stash() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected shared stash profile",
            )
            .into());
        }
        Self::connect_uploading_with_mods(address, logon, &[], timeout, Some(profile), installed_mods)
    }

    /// Wait for both the matching result and, on success, its following checkpoint.
    pub fn send_shared_stash(&mut self, request: &crate::stash::Request) -> io::Result<()> {
        if !self.profile.is_some_and(crate::d2r::Profile::shared_stash) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "shared stash not negotiated"));
        }
        let frame = request.encode()?;
        self.write_command(|wire| wire.write_all(&frame))
    }

    /// The profile acknowledged by both endpoints, absent on a classic connection.
    pub fn d2r_profile(&self) -> Option<crate::d2r::Profile> {
        self.profile
    }

    /// The server's `0xE9` mod manifest received during D2R profile negotiation, when
    /// `CAP_MOD_PROTOCOL` was negotiated.
    pub fn mod_manifest(&self) -> Option<&crate::d2r::ModManifest> {
        self.mod_manifest.as_ref()
    }

    fn open_game_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        save: &[u8],
        timeout: Duration,
        profile: Option<crate::d2r::Profile>,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        let parts = if profile.is_some() {
            crate::open_game::upload_parts_d2r(save)
        } else {
            crate::open_game::upload_parts(save)
        }
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let frames: Vec<Vec<u8>> = parts
            .into_iter()
            .map(|part| crate::d2gs_messages::ClientMessage::SaveUpload(part).encode())
            .collect();
        Self::connect_uploading_with_mods(address, logon, &frames, timeout, profile, installed_mods)
    }

    fn connect_uploading(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        upload: &[Vec<u8>],
        timeout: Duration,
        profile: Option<crate::d2r::Profile>,
    ) -> io::Result<Self> {
        Self::connect_uploading_with_mods(address, logon, upload, timeout, profile, &[])
            .map_err(mod_negotiation_to_io)
    }

    fn connect_uploading_with_mods(
        address: SocketAddr,
        logon: &GameLogon<'_>,
        upload: &[Vec<u8>],
        timeout: Duration,
        profile: Option<crate::d2r::Profile>,
        installed_mods: &[crate::d2r::ClientModEntry],
    ) -> Result<Self, crate::d2r::ModNegotiationError> {
        let request = logon.encode_for(profile)?;
        let (tcp, mod_manifest) =
            connect_socket_with_mods(address, timeout, profile, installed_mods)?;
        let mut stream = crate::d2gs_compression::Inbound::new(crate::d2gs_capture::Wire::new(tcp));
        let mut headers = PacketHeaders::new(
            (std::env::var_os("D2R_PACKET_HEADERS").as_deref() == Some(std::ffi::OsStr::new("1")))
                .then(io::stderr),
        );
        let flags = enter_uploading(&mut stream, &request, upload, &mut headers)?;
        Ok(Self {
            stream,
            profile,
            mod_manifest,
            world_buffer: Vec::new(),
            frame: Vec::new(),
            headers,
            combat_attribution: combat_attribution::Trace::configured(
                std::env::var_os(combat_attribution::ENV).as_deref(),
                logon.character_name,
            ),
            flags,
            commands_written: 0,
        })
    }

    pub fn send(&mut self, command: Command) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Wake a client event loop periodically while keeping incomplete packet bytes buffered.
    pub fn set_read_timeout(&self, timeout: Duration) -> io::Result<()> {
        self.stream.set_read_timeout(Some(timeout))
    }

    pub fn send_item(&mut self, command: &crate::item_commands::ItemCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x31 quest message (`crate::quest_status::QuestTextState::confirm`).
    pub fn send_quest_message(&mut self, message: &crate::quest_status::QuestMessage) -> io::Result<()> {
        self.write_command(|wire| message.write(wire))
    }

    pub fn send_ui(&mut self, command: &crate::ui_commands::UiCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    pub fn send_belt(&mut self, command: &crate::belt_commands::BeltCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    pub fn send_skill_point(&mut self, command: &crate::skill_packets::AddSkillPoint) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    pub fn send_stash(&mut self, command: &crate::stash_commands::StashCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Write an ordinary storage close. False means a transient error before any bytes were accepted.
    pub fn try_send_storage_close(&mut self, close: StorageClose) -> io::Result<bool> {
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| match close {
            StorageClose::Stash => crate::stash_commands::StashCommand::Close.write(wire),
            StorageClose::Cube => crate::cube_commands::CubeCommand::Close.write(wire),
        })
    }

    /// Client 0x4F cube buttons (`cube_commands::CubeCommand`): the close or transmute that `CubeGuard` accepted.
    pub fn send_cube(&mut self, command: &crate::cube_commands::CubeCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x49 (`waypoints::WaypointCommand`): the waypoint close or travel that `WaypointGuard` accepted.
    pub fn send_waypoint(&mut self, command: &crate::waypoints::WaypointCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// False leaves the accepted menu available for a fresh choice after a zero-byte transient.
    pub fn try_send_waypoint_choice(
        &mut self, choice: crate::waypoints::PreparedWaypointChoice,
    ) -> io::Result<bool> {
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| choice.command().write(wire))
    }

    /// Client 0x38 trade / gamble or 0x30 end (`merchant::MerchantCommand`): opens or closes a store. No purchase.
    pub fn send_merchant(&mut self, command: &crate::merchant::MerchantCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x13 / 0x2F / 0x30 on an NPC (`npc_menu::NpcCommand`): interact, dialog start, cancel.
    pub fn send_npc(&mut self, command: &crate::npc_menu::NpcCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Ordinary Sell (0x33) and Repair All (0x35). A zero-byte transient leaves a fresh click safe.
    pub fn send_recoverable_trade(&mut self, command: &crate::merchant_trade::TradeCommand) -> io::Result<bool> {
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| command.write(wire))
    }

    /// Close the accepted NPC interaction. `Ok(false)` means a transient failure
    /// before any bytes were accepted. An error must end the session: replaying a
    /// partially written packet would corrupt the command stream.
    pub fn send_npc_close(&mut self, npc: u32) -> io::Result<bool> {
        let command = crate::npc_menu::NpcCommand::Cancel { npc };
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| command.write(wire))
    }

    /// Init has the same byte-progress recovery contract as `send_npc_close`.
    pub fn send_npc_init(&mut self, npc: u32) -> io::Result<bool> {
        let command = crate::npc_menu::NpcCommand::Init { npc };
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| command.write(wire))
    }

    /// Client 0x34. A zero-byte transient failure returns false; any partial write is fatal to the stream.
    pub fn send_cain_identify(&mut self, request: crate::d2gs_messages::c2s::CainIdentify) -> io::Result<bool> {
        let frame = crate::d2gs_messages::ClientMessage::CainIdentify(request).encode();
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| wire.write_all(&frame))
    }

    /// Client 0x62. Only a zero-byte transient failure leaves the command safe to resend.
    pub fn send_resurrect_merc(&mut self, request: crate::d2gs_messages::c2s::ResurrectMerc) -> io::Result<bool> {
        let frame = crate::d2gs_messages::ClientMessage::ResurrectMerc(request).encode();
        write_recoverable_world_command(&mut self.stream, &mut self.headers, |wire| wire.write_all(&frame))
    }

    /// Client 0x5E invite / accept (`party_roster::PartyCommand`): the request that
    /// `PartyRequests` accepted on the published roster.
    pub fn send_party(&mut self, command: &crate::party_roster::PartyCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x5D action 1: set corpse-loot permission for one roster member.
    pub fn send_party_loot(&mut self, command: crate::party_roster::PartyLootCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x32 / 0x33 / 0x35 (`merchant_trade::TradeCommand`): buy, sell, repair all.
    pub fn send_trade(&mut self, command: &crate::merchant_trade::TradeCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    fn write_command(
        &mut self,
        encode: impl FnOnce(
            &mut WorldCommandWriter<'_, crate::d2gs_compression::Inbound<crate::d2gs_capture::Wire>, io::Stderr>,
        ) -> io::Result<()>,
    ) -> io::Result<()> {
        write_world_command(&mut self.stream, &mut self.headers, encode)?;
        self.commands_written += 1;
        Ok(())
    }

    /// How many client commands the `send_*` functions wrote (not the recoverable `try_send_*`
    /// ones): a caller that runs another owner's arm reads whether it wrote.
    pub fn commands_written(&self) -> u64 {
        self.commands_written
    }

    /// Client 0x01..=0x04 walk / run, 0x41 resurrect, 0x4B resync, 0x5F position and 0x6D ping
    /// (`movement::MoveCommand`).
    pub fn send_move(&mut self, command: &crate::movement::MoveCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Client 0x05..=0x11 skill casts (`skill_casts::CastCommand`): the cast that the client's
    /// cast guard accepted.
    pub fn send_cast(&mut self, command: &crate::skill_casts::CastCommand) -> io::Result<()> {
        self.write_command(|wire| command.write(wire))
    }

    /// Any client message of the 1.14d catalogue (`d2gs_messages::ClientMessage`; owner ids encode
    /// through their owner codecs).
    pub fn send_message(&mut self, message: &crate::d2gs_messages::ClientMessage) -> io::Result<()> {
        self.write_command(|wire| wire.write_all(&message.encode()))
    }

    /// Native D2R C2S `0xE8` difficulty scaling request (`None` restores automatic scaling;
    /// `Some(1..=8)` sets a custom `/players` level). Requires negotiated `CAP_DIFFICULTY_SCALING`.
    pub fn send_difficulty_scaling(&mut self, custom: Option<u8>) -> io::Result<()> {
        if !self.profile.is_some_and(|p| p.supports(crate::d2r::CAP_DIFFICULTY_SCALING)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "difficulty scaling not negotiated",
            ));
        }
        let encoded = crate::d2r::encode_difficulty_scaling_request(custom)?;
        self.write_command(|wire| wire.write_all(&encoded))
    }

    /// Native D2R C2S `0xEC` mod-channel message on a session-scoped `u16` channel assigned in
    /// `0xE9` (`ModManifest`). Requires negotiated `CAP_MOD_PROTOCOL`.
    pub fn send_mod_message(&mut self, channel_id: u16, payload: &[u8]) -> io::Result<()> {
        if !self.profile.is_some_and(|p| p.supports(crate::d2r::CAP_MOD_PROTOCOL)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "mod protocol not negotiated",
            ));
        }
        let encoded = crate::d2r::encode_mod_message(channel_id, payload)?;
        self.write_command(|wire| wire.write_all(&encoded))
    }

    /// Encode and send any typed C2S packet from its structured `d2_gs::mod_packets` JSON value.
    #[cfg(feature = "serde")]
    pub fn send_c2s_json(&mut self, packet: &serde_json::Value) -> io::Result<()> {
        let (_, encoded) = crate::mod_packets::encode_c2s_bytes_from_json(packet)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        self.write_command(|wire| wire.write_all(&encoded))
    }

    /// Encode and send any typed C2S packet from its canonical `d2_gs::mod_packets::binary`
    /// binary ABI buffer (`[abi_ver=1, dir=0, opcode, ...payload]`).
    #[cfg(feature = "serde")]
    pub fn send_c2s_bin(&mut self, packet_bin: &[u8]) -> io::Result<()> {
        let (_, encoded) = crate::mod_packets::encode_c2s_bytes_from_bin(packet_bin)
            .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
        self.write_command(|wire| wire.write_all(&encoded))
    }

    /// The next server message. 0xAF changes the compression table; 0xAE Warden requests are returned and get no
    /// 0x66 reply, as in a client without a Warden module (this client runs no Warden module).
    pub fn next_world_event(&mut self) -> io::Result<Option<WorldEvent>> {
        let mut frame = std::mem::take(&mut self.frame);
        let event = self.next_world_frame(&mut frame);
        self.frame = frame;
        event
    }

    /// [`Self::next_world_event`] plus the frame's bytes (`raw` is replaced with them); for test
    /// drivers and capture tools.
    pub fn next_world_frame(&mut self, raw: &mut Vec<u8>) -> io::Result<Option<WorldEvent>> {
        let event = next_world_frame(self.profile, &mut self.stream, &mut self.world_buffer, &mut self.headers, raw)?;
        if let (Some(trace), Some(event)) = (&mut self.combat_attribution, &event) {
            let sequence = self.headers.output.as_ref().map(|_| self.headers.sequence);
            trace.observe(event, sequence, &mut io::stderr());
        }
        Ok(event)
    }

    /// Whether the server compresses its messages (greeting or a later 0xAF with a nonzero mode).
    pub fn is_compressed(&self) -> bool {
        self.stream.is_compressed()
    }

    /// Poll before dispatch when a window request is already queued, retaining partial packet bytes.
    pub fn try_next_world_frame(&mut self, raw: &mut Vec<u8>) -> io::Result<Option<WorldEvent>> {
        self.stream.set_nonblocking(true)?;
        let next = self.next_world_frame(raw);
        self.stream.set_nonblocking(false)?;
        next
    }

    /// True when another complete receive message is already decoded into the session's input buffer.
    pub fn world_event_buffered(&self) -> bool {
        !matches!(decode_for_session(&self.world_buffer, self.profile), Ok(None))
    }

    /// Compressed frames the client dropped because their packets exceed its 1976-byte inflate buffer.
    pub fn dropped_frames(&self) -> usize {
        self.stream.dropped_frames()
    }
}

/// One world event; a 0xAF message changes the code table from the next compressed frame on, or turns compression on
/// (the bytes buffered after it are compressed and move back into the frame input).
#[cfg(feature = "client")]
fn next_world_frame<S: Read>(
    profile: Option<crate::d2r::Profile>,
    stream: &mut crate::d2gs_compression::Inbound<S>,
    buffer: &mut Vec<u8>,
    headers: &mut PacketHeaders<impl Write>,
    raw: &mut Vec<u8>,
) -> io::Result<Option<WorldEvent>> {
    let event = read_world_event(profile, stream, buffer, headers, Some(raw))?;
    if event.is_some() && raw.first() == Some(&crate::d2gs_compression::COMPRESSION_INFO) {
        stream.apply_compression_info(raw, buffer);
    }
    Ok(event)
}

/// Client ids a client never sends: the server's handlers of 0x2D (unselect object), 0x39 (buy health), 0x45
/// (change portal) and 0x52 return 3, and the server drops a client on a handler result of 3 or more outside game
/// type 3. The client never sends 0x39 or 0x52. Every [`Session`] send refuses them with `InvalidInput` before a
/// byte reaches the wire.
#[cfg(feature = "client")]
pub const CLIENT_NEVER_SEND: [u8; 4] = [0x2D, 0x39, 0x45, 0x52];

#[cfg(feature = "client")]
struct WorldCommandWriter<'a, W, H> {
    stream: &'a mut W,
    headers: &'a mut PacketHeaders<H>,
    header: Option<PacketHeader>,
    written: usize,
}

#[cfg(feature = "client")]
impl<W: Write, H: Write> Write for WorldCommandWriter<'_, W, H> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.written == 0 {
            if let Some(&opcode) = bytes.first() {
                if CLIENT_NEVER_SEND.contains(&opcode) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("client 0x{opcode:02X} is never sent: the server drops the client"),
                    ));
                }
                if self.header.is_none() {
                    self.header = self.headers.observe("world", "c2s", opcode);
                }
            }
        }
        let written = self.stream.write(bytes)?;
        self.written += written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(feature = "client")]
fn write_world_command<W: Write, H: Write>(
    stream: &mut W,
    headers: &mut PacketHeaders<H>,
    encode: impl FnOnce(&mut WorldCommandWriter<'_, W, H>) -> io::Result<()>,
) -> io::Result<()> {
    write_world_command_with_progress(stream, headers, encode).0
}

#[cfg(feature = "client")]
fn write_world_command_with_progress<W: Write, H: Write>(
    stream: &mut W,
    headers: &mut PacketHeaders<H>,
    encode: impl FnOnce(&mut WorldCommandWriter<'_, W, H>) -> io::Result<()>,
) -> (io::Result<()>, usize) {
    let mut writer = WorldCommandWriter { stream, headers, header: None, written: 0 };
    let result = encode(&mut writer);
    let (outcome, length) = if result.is_ok() {
        ("written", Some(writer.written))
    } else {
        ("write-error", None)
    };
    writer.headers.finish(writer.header, outcome, length);
    (result, writer.written)
}

#[cfg(feature = "client")]
fn write_recoverable_world_command<W: Write, H: Write>(
    stream: &mut W,
    headers: &mut PacketHeaders<H>,
    encode: impl FnOnce(&mut WorldCommandWriter<'_, W, H>) -> io::Result<()>,
) -> io::Result<bool> {
    let (result, written) = write_world_command_with_progress(stream, headers, encode);
    match result {
        Err(e) if written == 0 && matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => Ok(false),
        result => result.map(|()| true),
    }
}

/// A timed-out D2GS read on Windows can
/// return os error 997 (`ERROR_IO_PENDING`, "Overlapped I/O operation is in progress") instead of WSAETIMEDOUT. Std
/// sockets are created overlapped, and the read here has a timeout. Nothing was consumed: the buffered bytes and the
/// inflate state stay where they were, so the read is retried as a timeout (assumed to be the same socket state as
/// WSAETIMEDOUT). Off switch `D2R_CLIENT_IO_PENDING=0` (997 then ends the read).
#[cfg(feature = "client")]
pub const IO_PENDING_OFF_ENV: &str = "D2R_CLIENT_IO_PENDING";
#[cfg(feature = "client")]
const ERROR_IO_PENDING: i32 = 997;

#[cfg(feature = "client")]
fn io_pending(error: &io::Error) -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    error.raw_os_error() == Some(ERROR_IO_PENDING)
        && *ON.get_or_init(|| std::env::var(IO_PENDING_OFF_ENV).map_or(true, |v| v.trim() != "0"))
}

/// The 997 as a `TimedOut` error, so every read loop's timeout arm retries it. The first ones are logged.
#[cfg(feature = "client")]
fn io_pending_as_timeout(error: io::Error) -> io::Error {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEEN: AtomicU32 = AtomicU32::new(0);
    let seen = SEEN.fetch_add(1, Ordering::Relaxed) + 1;
    if seen <= 3 || seen.is_power_of_two() {
        eprintln!("d2-gs: D2GS read returned os error 997 (pending, {seen} so far); retried as a read timeout");
    }
    io::Error::new(io::ErrorKind::TimedOut, error)
}

// Only typed room and assignment fields. The launcher's timestamps align these rows with the client trace.
#[cfg(feature = "client")]
fn trace_monster_admission(event: &WorldEvent, sequence: Option<u64>) {
    use std::sync::{OnceLock, atomic::{AtomicUsize, Ordering}};
    static ON: OnceLock<bool> = OnceLock::new();
    static ASSIGN: AtomicUsize = AtomicUsize::new(0);
    static ROOM: AtomicUsize = AtomicUsize::new(0);
    if !*ON.get_or_init(|| std::env::var_os("D2R_CLIENT_MONSTER_ADMISSION").is_some_and(|v| v == "1")) {
        return;
    }
    let take = |count: &AtomicUsize| count.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 192).then_some(n + 1)).is_ok();
    match event {
        WorldEvent::Monster(crate::monsters::MonsterPacket::Assign(a)) if take(&ASSIGN) => {
            eprintln!("monster admission wire seq={sequence:?} op=ac id={} class={} x={} y={} mode={}",
                a.id.0, a.class.0, a.position.x, a.position.y, a.mode());
        }
        WorldEvent::Room(r) if take(&ROOM) => {
            eprintln!("monster admission wire seq={sequence:?} op={} level={} tile_x={} tile_y={}",
                if r.added { "07" } else { "08" }, r.level, r.tile_x, r.tile_y);
        }
        _ => {}
    }
}

#[cfg(feature = "client")]
fn decode_for_session(data: &[u8], profile: Option<crate::d2r::Profile>) -> io::Result<Option<(WorldEvent, usize)>> {
    use crate::d2r::{
        self, CAP_DIFFICULTY_SCALING, CAP_HIRELING_SPEEDS, CAP_MOD_PROTOCOL, CAP_MONSTER_STATUS,
        CAP_TERROR_ZONES, CAP_WARLOCK,
    };
    let Some(&opcode) = data.first() else { return Ok(None) };
    let required = match opcode {
        crate::stash::CHUNK | crate::stash::CONTROL => {
            if !profile.is_some_and(crate::d2r::Profile::shared_stash) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "shared stash not negotiated"));
            }
            return Ok(crate::stash::frame_len(data)?.map(|len| (WorldEvent::Other(opcode), len)));
        }
        d2r::TERROR_ZONE => CAP_TERROR_ZONES,
        d2r::WARLOCK_STATE | d2r::WARLOCK_SKILL_SUCCESS => CAP_WARLOCK,
        d2r::MONSTER_STATUS => CAP_MONSTER_STATUS,
        d2r::HIRELING_SPEEDS => CAP_HIRELING_SPEEDS,
        d2r::DIFFICULTY_SCALING => CAP_DIFFICULTY_SCALING,
        d2r::MOD_MESSAGE => CAP_MOD_PROTOCOL,
        _ => return decode_world_typed(data),
    };
    if !profile.is_some_and(|p| p.supports(required)) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "unnegotiated D2R event"));
    }
    Ok(d2r::frame_len(data)?.map(|len| (WorldEvent::Other(opcode), len)))
}

#[cfg(feature = "client")]
fn read_world_event(
    profile: Option<crate::d2r::Profile>,
    stream: &mut impl Read,
    buffer: &mut Vec<u8>,
    headers: &mut PacketHeaders<impl Write>,
    mut raw: Option<&mut Vec<u8>>,
) -> io::Result<Option<WorldEvent>> {
    loop {
        if let Some(&opcode) = buffer.first() {
            if headers.world.is_none() {
                headers.world = headers.observe("world", "s2c", opcode);
            }
            // The hand-written decoders, then the full 1.14d catalogue (`decode_world_typed`).
            match decode_for_session(buffer, profile) {
                Ok(Some((event, length))) => {
                    let outcome = if matches!(event, WorldEvent::Other(_)) { "skipped" } else { "decoded" };
                    let sequence = headers.world.as_ref().map(|header| header.sequence);
                    headers.finish_world(outcome, Some(length));
                    trace_monster_admission(&event, sequence);
                    if let Some(raw) = raw.as_mut() {
                        raw.clear();
                        raw.extend_from_slice(&buffer[..length]);
                    }
                    buffer.drain(..length);
                    return Ok(Some(event));
                }
                Ok(None) => {}
                Err(error) => {
                    headers.finish_world("rejected", None);
                    return Err(error);
                }
            }
        }
        let mut chunk = [0; 4096];
        let count = match stream.read(&mut chunk) {
            Ok(count) => count,
            Err(error) if io_pending(&error) => return Err(io_pending_as_timeout(error)),
            Err(error) => {
                if !matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted) {
                    headers.finish_world("read-error", None);
                }
                return Err(error);
            }
        };
        if count == 0 {
            return if buffer.is_empty() {
                Ok(None)
            } else {
                headers.finish_world("truncated", None);
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated D2GS world packet"))
            };
        }
        buffer.extend_from_slice(&chunk[..count]);
    }
}

#[cfg(feature = "client")]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorldEvent {
    Item(d2_items::items::ItemPacket),
    Monster(crate::monsters::MonsterPacket),
    GameMessage(u8),
    /// Combat result (0xAD). Only the explicit offline replay decoder creates this event.
    CombatResult(crate::combat_results::CombatResult),
    Ui(crate::ui_commands::ServerUiPacket),
    Skill(crate::skill_packets::SkillPacket),
    /// Item use replies 0x3E / 0x3F / 0x7C (`item_commands::UseReply`): feed `ItemInteraction` and
    /// `BeltGuard` via `on_use_reply`.
    ItemUse(crate::item_commands::UseReply),
    /// Server message 0x28 (`quest_record::QuestInfo`): `player_record()` is the player's normal quest record.
    QuestInfo(crate::quest_record::QuestInfo),
    /// Server message 0x29 (`quest_record::parse_game_quest_flags`): the game's own quest flags; feed
    /// `quest_status::QuestStatusState::on_game_flags`.
    GameQuestFlags(crate::quest_record::QuestRecord),
    /// Server message 0x52 (`quest_status::QuestLogStatus`): the status of every quest; feed
    /// `quest_status::QuestStatusState::on_log_status`.
    QuestLogStatus(crate::quest_status::QuestLogStatus),
    /// Server message 0x5D (`quest_status::QuestStatusMessage`): one quest message, kept raw
    /// (`QuestStatusState::on_status`).
    QuestStatus(crate::quest_status::QuestStatusMessage),
    /// Server message 0x50 (`quest_status::QuestValues`): quest-specific values, kept raw
    /// (`QuestStatusState::on_values`).
    QuestValues(crate::quest_status::QuestValues),
    /// Server message 0x51 for an object (`world_objects::ObjectAssign`): feed `world_objects::StashTracker`.
    Object(crate::world_objects::ObjectAssign),
    /// Server message 0x63 (`waypoints::WaypointMenu`): the waypoint menu opens with the player's history; feed
    /// `waypoints::WaypointSession::on_menu`.
    WaypointMenu(crate::waypoints::WaypointMenu),
    /// Server message 0x27 (`npc_menu::NpcInfo`): an NPC interaction starts (the original menu of a known class
    /// opens), or a quest scroll text for an object; feed `npc_menu::NpcMenuSession::on_npc_info`.
    NpcInfo(crate::npc_menu::NpcInfo),
    /// Server message 0x2A (`merchant_trade::TradeResult`): a merchant transaction's result; feed
    /// `d2r-client` `merchant_trade::TradeDesk::on_result` and the item sounds.
    TradeResult(crate::merchant_trade::TradeResult),
    /// Server message 0x2C: a unit sound event; feed `d2r-client` `item_sounds::unit_event`.
    UnitSound { unit_type: u8, id: u32, event: u16 },
    /// Server messages 0x07 / 0x08: a room joins or leaves the client's room set (`area_state::RoomMessage`); feed
    /// `area_state::AreaState`.
    Room(crate::area_state::RoomMessage),
    /// Server messages 0xA7 / 0xA8 / 0xA9 / 0xAA, raw and framed (`unit_states`). Decoding needs the installed send
    /// widths, so the receiver decodes them (`unit_states::decode_state_message`; the client's resistance feed).
    UnitState(Vec<u8>),
    /// Server message 0x7B (`skill_hotkeys::HotkeyPacket`): one server-confirmed skill hotkey slot; feed
    /// `skill_hotkeys::SkillHotkeys::apply`.
    SkillHotkey(crate::skill_hotkeys::HotkeyPacket),
    /// Server messages 0x7A / 0x7F / 0x81 / 0x9B / 0x9E..=0xA2 (`hirelings::PetPacket`, player-companions): feed
    /// `hirelings::PetSession::apply`.
    Pet(crate::hirelings::PetPacket),
    /// Server messages 0x5B / 0x5C / 0x75 / 0x8B / 0x8C / 0x8D (`party_roster::RosterPacket`, player-companions):
    /// feed `party_roster::PartyRoster::apply`.
    Roster(crate::party_roster::RosterPacket),
    PlayerAssigned {
        id: u32,
        class: u8,
        name: Vec<u8>,
        position: Position,
    },
    ActLoaded {
        act: u8,
        area: u16,
        seed: u32,
    },
    Position {
        unit_type: u8,
        id: u32,
        position: Position,
    },
    Movement {
        unit_type: u8,
        id: u32,
        origin: Position,
        target: Position,
        /// The 0x0F mode code (player message: WALK 0x01, RUN 0x17, KNOCKBACK 0x14;
        /// `movement::PlayerMessage`).
        mode: u8,
    },
    WalkVerified {
        position: Position,
        stamina: u16,
        /// Current position minus the dynamic path target, in subtiles (low signed bytes).
        target_offset: [i8; 2],
    },
    Vitals {
        life: u16,
        mana: u16,
        stamina: u16,
        position: Position,
    },
    SkillSelected {
        unit_type: u8,
        id: u32,
        hand: u8,
        skill: u16,
        source: u32,
    },
    Attribute {
        id: u8,
        raw: u32,
    },
    /// A local player XP gain (0x1A / 0x1B), relative to the last confirmed total.
    ExperienceGain(u32),
    /// Server messages 0x4C / 0x4D / 0x99 / 0x9A casts and 0x0C / 0x0D / 0x0E / 0x10 / 0x11 hits, object states,
    /// moves to a target and overlays (`skill_casts::CastPacket`).
    Cast(crate::skill_casts::CastPacket),
    /// Server messages 0x16 / 0x74 / 0x8E / 0x8F / 0xB0: unit positions, corpses, pong and the end of the game
    /// connection (`movement::ServerMotion`).
    Motion(crate::movement::ServerMotion),
    LoadComplete,
    /// Server message 0x05. The previous area has been unloaded.
    UnloadComplete,
    /// The server ended an interaction (0x62). An item stop closes the Cube session.
    InteractionStopped { unit_type: u8, id: u32 },
    /// A frame no decoder above takes, typed by the full 1.14d catalogue (`d2gs_messages`; produced by
    /// [`decode_world_typed`] and [`Session::next_world_event`]).
    Message(crate::d2gs_messages::ServerMessage),
    Other(u8),
}

/// One server world frame from the front of `data` (classic 1.14d, uncompressed).
///
/// The frame is sized first. A fixed-width opcode (`d2gs_s2c_lengths::fixed_len`, 128 ids) gives its
/// decoder exactly its own bytes, never bytes of the next frame. A decoder that consumes another width, or needs more
/// than its frame, is logged once per opcode and the frame is consumed as `Other`, so the next header stays intact.
/// Variable opcodes keep their own readers; 0x16 / 0x26 / 0xA6 / 0xAE / 0xB3 are sized by `d2gs_s2c_variable`. Only an
/// opcode with no known 1.14d width (for example 0x2B, an unused slot of both tables) or an out-of-domain length
/// ends the session, with its first bytes logged.
#[cfg(feature = "client")]
pub fn decode_world(data: &[u8]) -> io::Result<Option<(WorldEvent, usize)>> {
    let Some(&opcode) = data.first() else { return Ok(None) };
    let Some(length) = d2gs_s2c_lengths::fixed_len(opcode) else {
        return decode_world_frame(data, opcode, None).inspect_err(|e| unframed_log(opcode, data, e));
    };
    let Some(frame) = data.get(..length) else { return Ok(None) };
    let event = match decode_world_frame(frame, opcode, Some(length)) {
        Ok(Some((event, consumed))) if consumed == length => event,
        Ok(Some((_, consumed))) => {
            width_log(opcode, &format!("decoder consumed {consumed} bytes of a {length}-byte frame"));
            WorldEvent::Other(opcode)
        }
        Ok(None) => {
            width_log(opcode, &format!("decoder needs more than its {length}-byte frame"));
            WorldEvent::Other(opcode)
        }
        Err(e) => {
            width_log(opcode, &format!("decoder refused its {length}-byte frame ({e})"));
            WorldEvent::Other(opcode)
        }
    };
    Ok(Some((event, length)))
}

/// [`decode_world`], then every frame it leaves as `Other` typed by the full 1.14d catalogue
/// (`d2gs_messages::ServerMessage`, exact round trip). A frame `decode_world` cannot size (for example 0xAF or 0x01
/// outside the bootstrap) is sized by the full 1.14d sizer (`d2gs_messages::s2c_frame_len`). A frame the catalogue
/// refuses stays `Other` (logged once per opcode); an id no 1.14d sizer frames keeps `decode_world`'s error.
#[cfg(feature = "client")]
pub fn decode_world_typed(data: &[u8]) -> io::Result<Option<(WorldEvent, usize)>> {
    use crate::d2gs_messages::{s2c_frame_len, FrameLen, ServerMessage};
    match decode_world(data) {
        Ok(Some((WorldEvent::Other(opcode), length))) => {
            let event = match ServerMessage::decode(&data[..length]) {
                Ok(message) => WorldEvent::Message(message),
                Err(error) => {
                    typed_log(opcode, &error.to_string());
                    WorldEvent::Other(opcode)
                }
            };
            Ok(Some((event, length)))
        }
        Err(error) => match s2c_frame_len(data) {
            FrameLen::Complete(length) if data.len() < length => Ok(None),
            FrameLen::Complete(length) => match ServerMessage::decode(&data[..length]) {
                Ok(message) => Ok(Some((WorldEvent::Message(message), length))),
                // A Warden size above 0x1FD frames as three bytes with no data (1.14d receive framing); the
                // catalogue cannot hold that size, so the frame stays `Other`.
                Err(_) if data[0] == 0xAE && length == 3 => Ok(Some((WorldEvent::Other(0xAE), length))),
                Err(_) => Err(error),
            },
            FrameLen::Incomplete => Ok(None),
            FrameLen::Unsupported => Err(error),
        },
        other => other,
    }
}

/// One line per opcode and process: a frame the typed catalogue refused (kept as `Other`).
#[cfg(feature = "client")]
fn typed_log(opcode: u8, why: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SEEN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
    if !SEEN[usize::from(opcode)].swap(true, Ordering::Relaxed) {
        eprintln!("d2gs: world opcode 0x{opcode:02x} kept as Other: {why} (logged once)");
    }
}

/// One line per opcode and process: a fixed frame its decoder did not take (consumed as `Other`).
#[cfg(feature = "client")]
fn width_log(opcode: u8, why: &str) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static SEEN: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];
    if !SEEN[usize::from(opcode)].swap(true, Ordering::Relaxed) {
        eprintln!("d2gs: world opcode 0x{opcode:02x} skipped as Other: {why} (logged once)");
    }
}

/// The frame that ends the session: no known 1.14d width or an invalid length (first 16 bytes logged).
#[cfg(feature = "client")]
fn unframed_log(opcode: u8, data: &[u8], error: &io::Error) {
    let head: Vec<String> = data.iter().take(16).map(|b| format!("{b:02x}")).collect();
    eprintln!("d2gs: world opcode 0x{opcode:02x} cannot be framed ({error}); first bytes {}", head.join(" "));
}

/// A frame no decoder above took: its pinned fixed width, else the variable sizer (`d2gs_s2c_variable`).
#[cfg(feature = "client")]
fn unframed(data: &[u8], opcode: u8, fixed_length: Option<usize>) -> io::Result<Option<(WorldEvent, usize)>> {
    if let Some(length) = fixed_length {
        return Ok(Some((WorldEvent::Other(opcode), length)));
    }
    use d2gs_s2c_variable::{frame_len, VariableFrame};
    match frame_len(data) {
        VariableFrame::Complete(length) => Ok(Some((WorldEvent::Other(opcode), length))),
        VariableFrame::Incomplete => Ok(None),
        VariableFrame::InvalidLength => Err(io::Error::new(io::ErrorKind::InvalidData, format!("invalid D2GS world frame length for opcode 0x{opcode:02x}"))),
        VariableFrame::Unsupported => Err(io::Error::new(io::ErrorKind::InvalidData, format!("unsupported D2GS world opcode 0x{opcode:02x}"))),
    }
}

/// The decoders of one frame. `fixed_length`: the frame's pinned width (`data` is then exactly that frame).
#[cfg(feature = "client")]
fn decode_world_frame(
    data: &[u8],
    opcode: u8,
    fixed_length: Option<usize>,
) -> io::Result<Option<(WorldEvent, usize)>> {
    // The server sends byte and word XP gains, or a dword absolute total.
    // Without this branch 0x1A..0x1C reach the HUD as `Other`.
    if matches!(opcode, 0x1A..=0x1C) {
        let (event, len) = match data {
            [0x1A, gain, ..] => (WorldEvent::ExperienceGain(u32::from(*gain)), 2),
            [0x1B, lo, hi, ..] => (WorldEvent::ExperienceGain(u32::from(u16::from_le_bytes([*lo, *hi]))), 3),
            [0x1C, a, b, c, d, ..] => (WorldEvent::Attribute { id: 13, raw: u32::from_le_bytes([*a, *b, *c, *d]) }, 5),
            _ => return Ok(None),
        };
        return Ok(Some((event, len)));
    }
    if crate::skill_packets::is_skill_opcode(opcode) {
        use crate::skill_packets::{Parsed, SkillPacket};
        return match SkillPacket::parse(data) {
            Parsed::Packet(packet, len) => Ok(Some((WorldEvent::Skill(packet), len))),
            Parsed::Incomplete => Ok(None),
            Parsed::NotSkill => Err(io::Error::new(io::ErrorKind::InvalidData, "unknown skill packet")),
        };
    }
    if matches!(opcode, crate::ui_commands::SRV_GOLD_GAIN | crate::ui_commands::SRV_WEAPON_SWITCH | crate::ui_commands::SRV_TRADE_UI) {
        return Ok(crate::ui_commands::ServerUiPacket::parse(data)
            .map(|(packet, length)| (WorldEvent::Ui(packet), length)));
    }
    if matches!(opcode, d2_items::items::ITEM_WORLD | d2_items::items::ITEM_OWNED) {
        return d2_items::items::decode_item_packet(data)
            .map(|packet| packet.map(|(item, len)| (WorldEvent::Item(item), len)))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
    }
    if crate::monsters::is_monster_opcode(opcode) {
        return crate::monsters::decode(data)
            .map(|packet| packet.map(|(unit, len)| (WorldEvent::Monster(unit), len)))
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
    }
    // 1.14d receive framing: 0x3E is as long as its size byte, 0x3F is 8 and 0x7C 6 bytes. A frame whose payload
    // does not parse is consumed as `Other`, so the next header stays intact.
    if crate::item_commands::is_use_reply_opcode(opcode) {
        let Some(length) = crate::item_commands::use_reply_len(data) else { return Ok(None) };
        if length < 2 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("D2GS 0x{opcode:02x} with size byte {length}")));
        }
        let Some(packet) = data.get(..length) else { return Ok(None) };
        let event = crate::item_commands::UseReply::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::ItemUse);
        return Ok(Some((event, length)));
    }
    // 0x28 quest info: a fixed 103 bytes in the 1.14d size table and in the world layout.
    if opcode == crate::quest_record::SRV_QUEST_INFO {
        use crate::quest_record::{QuestInfo, QUEST_INFO_LEN};
        let Some(packet) = data.get(..QUEST_INFO_LEN) else { return Ok(None) };
        let event = QuestInfo::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::QuestInfo);
        return Ok(Some((event, QUEST_INFO_LEN)));
    }
    // 0x29 game quest flags: a fixed 97 bytes in the 1.14d size table and in the world layout
    // (`quest_log: opaque(96)`).
    if opcode == crate::quest_record::SRV_GAME_QUEST_FLAGS {
        use crate::quest_record::{parse_game_quest_flags, GAME_QUEST_FLAGS_LEN};
        let Some(packet) = data.get(..GAME_QUEST_FLAGS_LEN) else { return Ok(None) };
        let event = parse_game_quest_flags(packet).map_or(WorldEvent::Other(opcode), WorldEvent::GameQuestFlags);
        return Ok(Some((event, GAME_QUEST_FLAGS_LEN)));
    }
    // 0x50 / 0x52 / 0x5D quest values, quest log status, quest message: a fixed 15 / 42 / 6 bytes in the 1.14d size
    // table.
    if matches!(opcode, crate::quest_status::SRV_QUEST_VALUES | crate::quest_status::SRV_QUEST_LOG_STATUS | crate::quest_status::SRV_QUEST_STATUS) {
        use crate::quest_status::*;
        let length = match opcode {
            SRV_QUEST_VALUES => QUEST_VALUES_LEN,
            SRV_QUEST_LOG_STATUS => QUEST_LOG_STATUS_LEN,
            _ => QUEST_STATUS_LEN,
        };
        let Some(packet) = data.get(..length) else { return Ok(None) };
        let event = match opcode {
            SRV_QUEST_VALUES => QuestValues::parse(packet).map(WorldEvent::QuestValues),
            SRV_QUEST_LOG_STATUS => QuestLogStatus::parse(packet).map(WorldEvent::QuestLogStatus),
            _ => QuestStatusMessage::parse(packet).map(WorldEvent::QuestStatus),
        };
        return Ok(Some((event.unwrap_or(WorldEvent::Other(opcode)), length)));
    }
    // 0x7B skill hotkey: a fixed 8 bytes.
    if opcode == crate::skill_hotkeys::SRV_SKILL_HOTKEY {
        use crate::skill_hotkeys::{HotkeyPacket, SKILL_HOTKEY_LEN};
        let Some(packet) = data.get(..SKILL_HOTKEY_LEN) else { return Ok(None) };
        let event = HotkeyPacket::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::SkillHotkey);
        return Ok(Some((event, SKILL_HOTKEY_LEN)));
    }
    // 0x07 / 0x08 room add / remove: a fixed 6 bytes each in the 1.14d size table. The world
    // layout frames 0x07 only.
    if matches!(opcode, crate::area_state::SRV_ROOM_ADD | crate::area_state::SRV_ROOM_REMOVE) {
        use crate::area_state::{RoomMessage, ROOM_MSG_LEN};
        let Some(packet) = data.get(..ROOM_MSG_LEN) else { return Ok(None) };
        let event = RoomMessage::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::Room);
        return Ok(Some((event, ROOM_MSG_LEN)));
    }
    // 0xA7 / 0xA9 state on / off: 7 bytes. 0xA8 / 0xAA: the length byte at offset 6 is the whole message.
    if matches!(opcode, 0xA7..=0xAA) {
        let length = match opcode {
            0xA7 | 0xA9 => 7,
            _ => match data.get(6) {
                Some(&n) if usize::from(n) >= 7 => usize::from(n),
                Some(&n) => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("D2GS 0x{opcode:02x} with size byte {n}"))),
                None => return Ok(None),
            },
        };
        let Some(packet) = data.get(..length) else { return Ok(None) };
        return Ok(Some((WorldEvent::UnitState(packet.to_vec()), length)));
    }
    // 0x51 object assignment: a fixed 14 bytes in the 1.14d size table and in the world layout. A
    // frame that is not an object (unit type other than 2) is consumed as `Other`.
    if opcode == crate::world_objects::SRV_OBJECT_ASSIGN {
        use crate::world_objects::{ObjectAssign, OBJECT_ASSIGN_LEN};
        let Some(packet) = data.get(..OBJECT_ASSIGN_LEN) else { return Ok(None) };
        let event = ObjectAssign::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::Object);
        return Ok(Some((event, OBJECT_ASSIGN_LEN)));
    }
    // The server sends 7 bytes for 0x62, including one unused tail byte.
    if opcode == 0x62 {
        let Some(packet) = data.get(..7) else { return Ok(None) };
        let id = u32::from_le_bytes([packet[2], packet[3], packet[4], packet[5]]);
        return Ok(Some((WorldEvent::InteractionStopped { unit_type: packet[1], id }, 7)));
    }
    // 0x63 waypoint menu: a fixed 21 bytes in the 1.14d size table.
    if opcode == crate::waypoints::SRV_WAYPOINT_MENU {
        use crate::waypoints::{WaypointMenu, WAYPOINT_MENU_LEN};
        let Some(packet) = data.get(..WAYPOINT_MENU_LEN) else { return Ok(None) };
        let event = WaypointMenu::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::WaypointMenu);
        return Ok(Some((event, WAYPOINT_MENU_LEN)));
    }
    // 0x27 NPC interaction start: a fixed 40 bytes in the 1.14d size table.
    if opcode == crate::npc_menu::SRV_NPC_INFO {
        use crate::npc_menu::{NpcInfo, NPC_INFO_LEN};
        let Some(packet) = data.get(..NPC_INFO_LEN) else { return Ok(None) };
        let event = NpcInfo::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::NpcInfo);
        return Ok(Some((event, NPC_INFO_LEN)));
    }
    // 0x2A merchant transaction result: a fixed 15 bytes in the 1.14d size table.
    if opcode == crate::merchant_trade::SRV_TRADE_RESULT {
        use crate::merchant_trade::{TradeResult, TRADE_RESULT_LEN};
        let Some(packet) = data.get(..TRADE_RESULT_LEN) else { return Ok(None) };
        let event = TradeResult::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::TradeResult);
        return Ok(Some((event, TRADE_RESULT_LEN)));
    }
    // 0x2C unit sound event: a fixed 8 bytes, unit type u8, unit GUID u32, event u16 (1.14d size table).
    if opcode == 0x2C {
        let Some(p) = data.get(..8) else { return Ok(None) };
        let event = WorldEvent::UnitSound { unit_type: p[1], id: u32::from_le_bytes([p[2], p[3], p[4], p[5]]), event: u16::from_le_bytes([p[6], p[7]]) };
        return Ok(Some((event, 8)));
    }
    // 0x7A / 0x7F / 0x81 / 0x9B / 0x9E..=0xA2 pets and the hireling: fixed lengths in the 1.14d size table.
    if let Some(length) = crate::hirelings::frame_len(opcode) {
        let Some(packet) = data.get(..length) else { return Ok(None) };
        let event = crate::hirelings::PetPacket::parse(packet).map_or(WorldEvent::Other(opcode), WorldEvent::Pet);
        return Ok(Some((event, length)));
    }
    // 0x5B / 0x5C / 0x75 / 0x8B / 0x8C / 0x8D the player roster: the 1.14d size table (0x5B by its own length
    // field).
    match crate::party_roster::decode(data) {
        crate::party_roster::Decoded::NotRoster => {}
        crate::party_roster::Decoded::Incomplete => return Ok(None),
        crate::party_roster::Decoded::Invalid(why) => return Err(io::Error::new(io::ErrorKind::InvalidData, why)),
        crate::party_roster::Decoded::Frame(packet, length) => {
            return Ok(Some((packet.map_or(WorldEvent::Other(opcode), WorldEvent::Roster), length)));
        }
    }
    // 0x4C / 0x4D / 0x99 / 0x9A casts, 0x0C / 0x0D / 0x0E / 0x10 / 0x11 hits and unit messages:
    // fixed lengths in the 1.14d size table.
    // 0x16 / 0x74 / 0x8E / 0x8F / 0xB0 (`movement` note): 0x16 by its u16 size once 13 bytes are
    // buffered (1.14d receive framing), the others at their 1.14d widths 10 / 10 / 33 / 1.
    if crate::movement::is_motion_opcode(opcode) {
        use crate::movement::Parsed;
        return match crate::movement::parse(data) {
            Parsed::Incomplete => Ok(None),
            Parsed::Frame(motion, length) => Ok(Some((WorldEvent::Motion(motion), length))),
            Parsed::Invalid(why) => Err(io::Error::new(io::ErrorKind::InvalidData, why)),
        };
    }
    if crate::skill_casts::is_cast_opcode(opcode) {
        return Ok(crate::skill_casts::parse_cast(data).map(|(packet, length)| (WorldEvent::Cast(packet), length)));
    }
    world_tail(data, opcode, fixed_length)
}

/// The layout reader (`spec/d2gs/server_world.toml`) for the opcodes no decoder above takes.
#[cfg(feature = "client")]
fn world_tail(data: &[u8], opcode: u8, fixed_length: Option<usize>) -> io::Result<Option<(WorldEvent, usize)>> {
    use crate::layout::server_world::{message as op, ErrorKind, Params, Reader, ServerWorld};
    fn some<T>(field: &Option<T>) -> io::Result<&T> {
        field.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "D2GS world layout: missing field"))
    }
    let reader = &mut Reader::new(data);
    let packet = match ServerWorld::read(reader, &Params::default()) {
        Ok(packet) => packet,
        Err(error) if error.kind == ErrorKind::Eof => return Ok(None),
        // An opcode the layout does not list (its `in-enum` check) is framed by width.
        Err(error) if error.kind == ErrorKind::Invalid => return unframed(data, opcode, fixed_length),
        Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error.to_string())),
    };
    let event = match i64::from(packet.opcode) {
        op::ASSIGN_PLAYER => {
            let fields = some(&packet.assign_player)?;
            WorldEvent::PlayerAssigned {
                id: fields.unit_id,
                class: fields.character_class,
                // A fixed 16-byte field: the name ends at its first NUL.
                name: fields.name.split(|b| *b == 0).next().unwrap_or_default().to_vec(),
                position: Position { x: fields.x, y: fields.y },
            }
        }
        op::LOAD_ACT => {
            let fields = some(&packet.load_act)?;
            WorldEvent::ActLoaded { act: fields.act, area: fields.area, seed: fields.seed }
        }
        op::REASSIGN => {
            let fields = some(&packet.reassign)?;
            WorldEvent::Position { unit_type: fields.unit_type, id: fields.unit_id, position: Position { x: fields.x, y: fields.y } }
        }
        op::PLAYER_MOVE => {
            let fields = some(&packet.movement)?;
            WorldEvent::Movement {
                unit_type: fields.unit_type,
                id: fields.unit_id,
                origin: Position { x: fields.current_x, y: fields.current_y },
                target: Position { x: fields.target_x, y: fields.target_y },
                mode: fields.mode,
            }
        }
        op::WALK_VERIFY => {
            let fields = some(&packet.walk_verify)?;
            WorldEvent::WalkVerified {
                position: Position { x: fields.x, y: fields.y },
                stamina: fields.stamina,
                target_offset: [fields.velocity_x as i8, fields.velocity_y as i8],
            }
        }
        op::VITALS => {
            let fields = some(&packet.vitals)?;
            WorldEvent::Vitals {
                life: fields.life,
                mana: fields.mana,
                stamina: fields.stamina,
                position: Position { x: fields.x, y: fields.y },
            }
        }
        op::SELECTED_SKILL => {
            let fields = some(&packet.skill)?;
            WorldEvent::SkillSelected {
                unit_type: fields.unit_type,
                id: fields.unit_id,
                hand: fields.hand,
                skill: fields.skill_id,
                source: fields.skill_source,
            }
        }
        op::BYTE_ATTRIBUTE | op::WORD_ATTRIBUTE | op::DWORD_ATTRIBUTE => {
            let raw = match (packet.attribute_byte, packet.attribute_word, packet.attribute_dword) {
                (Some(v), _, _) => u32::from(v),
                (_, Some(v), _) => u32::from(v),
                (_, _, Some(v)) => v,
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "D2GS world layout: missing attribute")),
            };
            WorldEvent::Attribute { id: *some(&packet.attribute_id)?, raw }
        }
        op::LOAD_COMPLETE => WorldEvent::LoadComplete,
        op::UNLOAD_COMPLETE => WorldEvent::UnloadComplete,
        op::EVENT_MESSAGE => WorldEvent::GameMessage(data[1]),
        _ => WorldEvent::Other(opcode),
    };
    Ok(Some((event, reader.pos())))
}

/// Test an open-game server as the game's TCP/IP menu does: connect, wait for the greeting (0xAF), and close
/// without sending anything. Errors when the connection fails or times out, with `ConnectionRefused` when the
/// server ends the connection (0xB0), and with `InvalidData` when it starts with another message.
#[cfg(feature = "client")]
pub fn probe_open(address: SocketAddr, timeout: Duration) -> io::Result<()> {
    probe_greeting(connect_socket(address, timeout, None)?)
}

/// Negotiate a native profile and check the greeting without sending a login.
#[cfg(feature = "client")]
pub fn probe_open_d2r(address: SocketAddr, timeout: Duration, profile: crate::d2r::Profile) -> io::Result<()> {
    probe_greeting(connect_socket(address, timeout, Some(profile))?)
}

#[cfg(feature = "client")]
fn mod_negotiation_to_io(err: crate::d2r::ModNegotiationError) -> io::Error {
    match err {
        crate::d2r::ModNegotiationError::Rejected(reject) => {
            io::Error::new(io::ErrorKind::ConnectionRefused, reject.message)
        }
        crate::d2r::ModNegotiationError::Io(io_err) => io_err,
    }
}

#[cfg(feature = "client")]
fn connect_socket(
    address: SocketAddr,
    timeout: Duration,
    profile: Option<crate::d2r::Profile>,
) -> io::Result<TcpStream> {
    connect_socket_with_mods(address, timeout, profile, &[])
        .map(|(stream, _)| stream)
        .map_err(mod_negotiation_to_io)
}

#[cfg(feature = "client")]
fn connect_socket_with_mods(
    address: SocketAddr,
    timeout: Duration,
    profile: Option<crate::d2r::Profile>,
    installed_mods: &[crate::d2r::ClientModEntry],
) -> Result<(TcpStream, Option<crate::d2r::ModManifest>), crate::d2r::ModNegotiationError> {
    if let Some(profile) = profile {
        profile.validate()?;
    }
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    stream.set_nodelay(true)?;
    let mod_manifest = if let Some(profile) = profile {
        let manifest = crate::d2r::negotiate_client_with_mods(&mut stream, profile, installed_mods)?;
        profile
            .supports(crate::d2r::CAP_MOD_PROTOCOL)
            .then_some(manifest)
    } else {
        None
    };
    Ok((stream, mod_manifest))
}

#[cfg(feature = "client")]
fn probe_greeting(mut stream: TcpStream) -> io::Result<()> {
    let mut first = [0; 1];
    stream.read_exact(&mut first)?;
    match first[0] {
        // Read the mode byte too, so the close leaves nothing unread.
        op if op == bootstrap_op::GREETING as u8 => stream.read_exact(&mut first).map(|_| ()),
        0xB0 => Err(io::Error::new(io::ErrorKind::ConnectionRefused, "D2GS probe: the server ended the connection")),
        op => Err(io::Error::new(io::ErrorKind::InvalidData, format!("D2GS probe: first message 0x{op:02x}, not the greeting"))),
    }
}

/// The join: greeting, `request`, the `upload` frames (an open game's save parts), game flags, then the act.
#[cfg(feature = "client")]
fn enter_uploading<S: Read + Write>(
    stream: &mut crate::d2gs_compression::Inbound<S>,
    request: &[u8; 37],
    upload: &[Vec<u8>],
    headers: &mut PacketHeaders<impl Write>,
) -> io::Result<GameFlags> {
    let greeting = read_bootstrap::<2>(stream, Bootstrap::Greeting, headers)?;
    let parsed = ServerBootstrap::decode(&greeting).map_err(bootstrap_error)?;
    // A nonzero mode turns compression on for every later server byte (the greeting itself is raw;
    // `0x81` carries a code table in `mode - 1` more bytes, see `d2gs_compression`).
    let mode = parsed.compression.unwrap_or_default();
    let mut frame = greeting.to_vec();
    if mode != 0 {
        frame.resize(crate::d2gs_compression::compression_info_len(mode), 0);
        stream.read_exact(&mut frame[2..])?;
    }
    stream.apply_compression_info(&frame, &mut Vec::new());
    write_bootstrap(stream, request, headers)?;
    for part in upload {
        write_bootstrap(stream, part, headers)?;
    }

    let data = read_bootstrap::<{ d2gs_s2c_lengths::GAME_FLAGS_LEN }>(stream, Bootstrap::GameFlags, headers)?;
    let packet = ServerBootstrap::decode(&data).map_err(bootstrap_error)?;
    let flags = packet.flags.unwrap_or_default();
    let flags = GameFlags {
        difficulty: flags.difficulty,
        flags: flags.flags,
        expansion: flags.expansion != 0,
        ladder: flags.ladder != 0,
    };
    read_bootstrap::<1>(stream, Bootstrap::Ready, headers)?;
    write_bootstrap(stream, &[0x6b], headers)?;
    read_bootstrap::<1>(stream, Bootstrap::LoadSuccess, headers)?;
    Ok(flags)
}

#[cfg(feature = "client")]
fn write_bootstrap(
    stream: &mut impl Write,
    data: &[u8],
    headers: &mut PacketHeaders<impl Write>,
) -> io::Result<()> {
    let header = headers.observe("bootstrap", "c2s", data[0]);
    let result = stream.write_all(data);
    let outcome = if result.is_ok() { "written" } else { "write-error" };
    headers.finish(header, outcome, Some(data.len()));
    result
}

#[cfg(feature = "client")]
fn read_bootstrap<const N: usize>(
    stream: &mut impl Read,
    expected: Bootstrap,
    headers: &mut PacketHeaders<impl Write>,
) -> io::Result<[u8; N]> {
    let mut data = [0; N];
    stream.read_exact(&mut data[..1])?;
    let header = headers.observe("bootstrap", "s2c", data[0]);
    if data[0] != expected.opcode() {
        headers.finish(header, "rejected", None);
        if data[0] == 0xB4 {
            // The server refused the join (0xB4 and a 4-byte code).
            let mut code = [0; 4];
            stream.read_exact(&mut code)?;
            let code = u32::from_le_bytes(code);
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!(
                    "D2GS refused the join with code {code} ({}) while waiting for {expected:?}",
                    crate::system_error::system_error_key(code, false)
                ),
            ));
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "unexpected D2GS opcode 0x{:02x} while waiting for {expected:?}",
                data[0]
            ),
        ));
    }
    if let Err(error) = stream.read_exact(&mut data[1..]) {
        let outcome = if error.kind() == io::ErrorKind::UnexpectedEof { "truncated" } else { "read-error" };
        headers.finish(header, outcome, Some(N));
        return Err(error);
    }
    headers.finish(header, "framed", Some(N));
    Ok(data)
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod use_reply_tests {
    //! Grouped fixtures for the item use replies 0x3E / 0x3F in a stream (framing: the 1.14d size table).
    use super::{decode_world, WorldEvent};
    use crate::item_commands::{ItemGuid, ItemStat, UseReply, CURSOR_CLEAR, STAT_QUANTITY};

    /// Tome 0x99: quantity 4 (GUID 8 bits, bit 1, stat 70, value 8 bits, layer 8 bits; size byte 7).
    const STAT: [u8; 7] = [0x3E, 7, 0x32, 0x1B, 0x41, 0x00, 0x00];
    const CURSOR: [u8; 8] = [0x3F, 3, 0x99, 0, 0, 0, 0xDA, 0];
    const CLEAR: [u8; 8] = [0x3F, 0xFF, 0x99, 0, 0, 0, 0xFF, 0xFF];
    const DONE: [u8; 6] = [0x7C, 4, 0x99, 0, 0, 0];
    const PLAYER_DONE: [u8; 6] = [0x7C, 0, 1, 0, 0, 0];
    const LOAD_COMPLETE: [u8; 1] = [0x04];

    #[test]
    fn use_replies_keep_stream_boundaries() {
        let tome = ItemGuid(0x99);
        let expected = [
            (&CLEAR[..], WorldEvent::ItemUse(UseReply::Cursor { item: tome, cursor: CURSOR_CLEAR })),
            (&STAT[..], WorldEvent::ItemUse(UseReply::Stat(ItemStat { item: tome, stat: STAT_QUANTITY, value: 4, layer: 0 }))),
            (&DONE[..], WorldEvent::ItemUse(UseReply::Done(tome))),
            (&CURSOR[..], WorldEvent::ItemUse(UseReply::Cursor { item: tome, cursor: 3 })),
            (&PLAYER_DONE[..], WorldEvent::Other(0x7C)),
            (&LOAD_COMPLETE[..], WorldEvent::LoadComplete),
        ];
        let stream: Vec<u8> = expected.iter().flat_map(|(bytes, _)| bytes.iter().copied()).collect();
        let mut rest = &stream[..];
        for (bytes, event) in &expected {
            for cut in 0..bytes.len() {
                assert_eq!(decode_world(&rest[..cut]).unwrap(), None, "{event:?} cut at {cut}");
            }
            assert_eq!(decode_world(rest).unwrap(), Some((event.clone(), bytes.len())));
            rest = &rest[bytes.len()..];
        }
        assert!(rest.is_empty());
    }

    #[test]
    fn malformed_use_replies() {
        // A 0x3E size byte below 2 cannot advance the stream.
        assert!(decode_world(&[0x3E, 1, 0]).is_err());
        assert!(decode_world(&[0x3E, 0]).is_err());
        // A 0x3E frame whose bits run out is consumed whole as Other.
        assert_eq!(decode_world(&[0x3E, 3, 0xFF, 0x04]).unwrap(), Some((WorldEvent::Other(0x3E), 3)));
    }

    #[test]
    fn unit_sound_event() {
        // 0x2C: player 0x04030201, event 0x13 (a refused pickup); a short frame waits for more bytes
        let frame = [0x2C, 0, 1, 2, 3, 4, 0x13, 0, 0x99];
        assert_eq!(decode_world(&frame).unwrap(), Some((WorldEvent::UnitSound { unit_type: 0, id: 0x0403_0201, event: 0x13 }, 8)));
        assert_eq!(decode_world(&frame[..7]).unwrap(), None);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod quest_info_tests {
    //! Grouped fixtures for server message 0x28 in a stream (framing: the 1.14d size table).
    use super::{decode_world, WorldEvent};
    use crate::quest_record::tests::quest_info;
    use crate::quest_record::{NPC_RECORD_UNIT_TYPE, PLAYER_RECORD_UNIT_TYPE, QUEST_INFO_LEN};

    #[test]
    fn quest_info_keeps_stream_boundaries() {
        let player = quest_info(PLAYER_RECORD_UNIT_TYPE, 0, 0);
        let npc = quest_info(NPC_RECORD_UNIT_TYPE, 0x2A, 0x05);
        let stream: Vec<u8> = [&player[..], &npc[..], &[0x04][..]].concat();
        for cut in 0..QUEST_INFO_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let (first, len) = decode_world(&stream).unwrap().unwrap();
        assert_eq!(len, QUEST_INFO_LEN);
        let WorldEvent::QuestInfo(first) = first else { panic!("{first:?}") };
        assert_eq!(first.player_record().map(|r| r.word(1)), Some(Some(0x2001)));
        let (second, len2) = decode_world(&stream[len..]).unwrap().unwrap();
        let WorldEvent::QuestInfo(second) = second else { panic!("{second:?}") };
        assert_eq!((len2, second.unit_guid, second.player_record()), (QUEST_INFO_LEN, 0x2A, None));
        assert_eq!(decode_world(&stream[2 * QUEST_INFO_LEN..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod quest_status_tests {
    //! Grouped fixtures for the quest data reply in a stream: the join's 0x28 + 0x29, then the
    //! server's quest status order (0x50, 0x52), then a status 0x5D. Framing: the 1.14d size table.
    use super::{decode_world, WorldEvent};
    use crate::quest_record::tests::{game_quest_flags, quest_info};
    use crate::quest_record::{GAME_QUEST_FLAGS_LEN, PLAYER_RECORD_UNIT_TYPE, QUEST_INFO_LEN};
    use crate::quest_status::tests::{log_status, status, values};
    use crate::quest_status::{QuestStatusState, QUEST_LOG_STATUS_LEN, QUEST_STATUS_LEN, QUEST_VALUES_LEN};

    #[test]
    fn quest_data_reply_keeps_stream_boundaries() {
        let stream: Vec<u8> =
            [quest_info(PLAYER_RECORD_UNIT_TYPE, 0, 0), game_quest_flags(), values(), log_status(), status(1, 0, 3, 9), vec![0x04]].concat();
        let mut st = QuestStatusState::new();
        let (mut at, mut lens) = (0, Vec::new());
        while at < stream.len() {
            let rest = &stream[at..];
            let (event, len) = decode_world(rest).unwrap().unwrap();
            for cut in 0..len {
                assert_eq!(decode_world(&rest[..cut]).unwrap(), None, "frame at {at}, cut {cut}");
            }
            match &event {
                WorldEvent::QuestLogStatus(s) => st.on_log_status(s),
                WorldEvent::QuestStatus(m) => st.on_status(m),
                WorldEvent::QuestValues(v) => st.on_values(v),
                WorldEvent::GameQuestFlags(g) => st.on_game_flags(g),
                WorldEvent::QuestInfo(_) | WorldEvent::LoadComplete => {}
                other => panic!("{other:?}"),
            }
            lens.push(len);
            at += len;
        }
        assert_eq!(lens, [QUEST_INFO_LEN, GAME_QUEST_FLAGS_LEN, QUEST_VALUES_LEN, QUEST_LOG_STATUS_LEN, QUEST_STATUS_LEN, 1]);
        assert_eq!(st.game_flags().and_then(|g| g.flag(1, 13)), Some(true));
        assert_eq!(st.events().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4], "0x29, 0x50, 0x52, 0x5D in arrival order");
        assert_eq!(st.log_status().and_then(|s| s.get(1)), Some(2));
        assert_eq!(st.messages().map(|m| (m.quest_id, m.state, m.count)).collect::<Vec<_>>(), [(1, 3, 9)]);
        assert_eq!(st.values().map(|v| v.word(0)).collect::<Vec<_>>(), [Some(17)]);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod skill_hotkey_tests {
    //! Server message 0x7B in a stream (8 bytes).
    use super::{decode_world, WorldEvent};
    use crate::skill_hotkeys::tests::frame;
    use crate::skill_hotkeys::{HotkeyPacket, SKILL_HOTKEY_LEN};

    #[test]
    fn skill_hotkey_keeps_stream_boundaries() {
        let right = frame(0, 36, false, u32::MAX);
        let left = frame(1, 54, true, u32::MAX);
        let stream: Vec<u8> = [&right[..], &left[..], &[0x04][..]].concat();
        for cut in 0..SKILL_HOTKEY_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let (first, len) = decode_world(&stream).unwrap().unwrap();
        assert_eq!((first, len), (WorldEvent::SkillHotkey(HotkeyPacket::parse(&right).unwrap()), SKILL_HOTKEY_LEN));
        let (second, len2) = decode_world(&stream[len..]).unwrap().unwrap();
        assert_eq!((second, len2), (WorldEvent::SkillHotkey(HotkeyPacket::parse(&left).unwrap()), SKILL_HOTKEY_LEN));
        assert_eq!(decode_world(&stream[2 * SKILL_HOTKEY_LEN..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod object_tests {
    //! Grouped fixtures for the stash object in a stream: 0x51 and its 0x0A removal (decoded by `monsters`). Framing:
    //! the 1.14d size table.
    use super::{decode_world, Position, WorldEvent};
    use crate::monsters::{MonsterPacket, ServerUnitId, UnitRef};
    use crate::world_objects::tests::assign;
    use crate::world_objects::{StashTracker, OBJECT_ASSIGN_LEN, OBJECT_STASH, UNIT_OBJECT};

    #[test]
    fn stash_object_from_spawn_and_removal_messages() {
        let stash = assign(UNIT_OBJECT, 9, OBJECT_STASH, 25_117, 5_082, 0, 0);
        let portal = assign(UNIT_OBJECT, 7, 59, 25_120, 5_090, 0, 0);
        let not_object = assign(1, 9, OBJECT_STASH, 0, 0, 0, 0);
        let removed = [0x0A, UNIT_OBJECT, 9, 0, 0, 0];
        let stream: Vec<u8> = [&stash[..], &portal[..], &not_object[..], &removed[..], &[0x04][..]].concat();
        for cut in 0..OBJECT_ASSIGN_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let mut tracker = StashTracker::new();
        let mut at = 0;
        let mut events = Vec::new();
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            match &event {
                WorldEvent::Object(a) => {
                    tracker.on_assign(a);
                }
                WorldEvent::Monster(MonsterPacket::Removed { unit }) => {
                    assert!(tracker.stash().is_some());
                    tracker.on_removed(unit.unit_type, unit.id.0);
                }
                _ => {}
            }
            if at == 0 {
                assert_eq!(tracker.stash().map(|s| (s.guid, s.position)), Some((9, Position { x: 25_117, y: 5_082 })));
            }
            events.push((event, len));
            at += len;
        }
        assert_eq!(events.len(), 5);
        assert_eq!(events[2], (WorldEvent::Other(0x51), OBJECT_ASSIGN_LEN));
        assert_eq!(
            events[3],
            (WorldEvent::Monster(MonsterPacket::Removed { unit: UnitRef { unit_type: UNIT_OBJECT, id: ServerUnitId(9) } }), 6)
        );
        assert_eq!(events[4], (WorldEvent::LoadComplete, 1));
        assert_eq!(tracker.stash(), None);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod room_tests {
    //! Grouped fixtures for the town prerequisite in a stream: 0x03 act load, 0x07 / 0x08 rooms (framing: the 1.14d
    //! size table); the town table is the tiny fixture of `area_state::tests`.
    use super::{decode_world, WorldEvent};
    use crate::area_state::tests::{room, towns};
    use crate::area_state::{AreaState, ROOM_MSG_LEN};

    #[test]
    fn room_unload_keeps_the_next_act_and_room_boundaries() {
        let act = [0x03, 1, 1, 2, 3, 4, 40, 0, 5, 6, 7, 8];
        let room = room(true, 100, 200, 40);
        let stream = [&[0x05][..], &act, &room, &[0x04]].concat();
        assert_eq!(decode_world(&stream).unwrap(), Some((WorldEvent::UnloadComplete, 1)));
        for end in 1..1 + act.len() {
            assert_eq!(decode_world(&stream[1..end]).unwrap(), None);
        }
        assert_eq!(decode_world(&stream[1..]).unwrap(), Some((WorldEvent::ActLoaded {
            act: 1, area: 40, seed: 0x04030201,
        }, act.len())));
        let at = 1 + act.len();
        assert!(matches!(decode_world(&stream[at..]).unwrap(), Some((WorldEvent::Room(r), ROOM_MSG_LEN))
            if r.added && r.level == 40));
        assert_eq!(decode_world(&stream[at + ROOM_MSG_LEN..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }

    #[test]
    fn rooms_and_act_load_keep_stream_boundaries() {
        let towns = towns();
        // 0x03: act 0, game seed, town level 1, object seed.
        let act_load = [0x03, 0, 1, 2, 3, 4, 1, 0, 5, 6, 7, 8];
        let stream: Vec<u8> = [
            &act_load[..],
            &room(true, 100, 200, 1)[..],
            &room(true, 108, 200, 1)[..],
            &room(true, 116, 200, 2)[..],
            &room(false, 100, 200, 1)[..],
            &room(false, 108, 200, 1)[..],
            &[0x04][..],
        ]
        .concat();
        for cut in act_load.len()..act_load.len() + ROOM_MSG_LEN {
            assert_eq!(decode_world(&stream[act_load.len()..cut]).unwrap(), None, "room cut {cut}");
        }
        let mut area = AreaState::new();
        let mut seen = Vec::new();
        let mut at = 0;
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            match &event {
                WorldEvent::ActLoaded { area: town, .. } => area.on_act_load(*town),
                WorldEvent::Room(r) => {
                    assert_eq!(len, ROOM_MSG_LEN);
                    area.on_room(r);
                }
                _ => {}
            }
            seen.push(area.in_town(Some(&towns)));
            at += len;
        }
        assert_eq!(seen, [None, Some(true), Some(true), None, None, Some(false), Some(false)]);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod trade_result_tests {
    //! Grouped fixtures for merchant results in a stream: a refusal 0x2A and a sold 0x2A (as the server fills it),
    //! then a load complete. Framing: the 1.14d size table. GUIDs and gold are arbitrary.
    use super::{decode_world, WorldEvent};
    use crate::merchant_trade::{TradeResult, RESULT_SOLD, TRADE_RESULT_LEN};

    #[test]
    fn trade_results_frame_in_a_stream() {
        let refused = TradeResult { transaction_type: 0, result: 12, unknown: 0, unit_guid: u32::MAX, gold: 40 };
        let sold = TradeResult { transaction_type: 3, result: RESULT_SOLD, unknown: 0, unit_guid: 0x30, gold: 75 };
        let stream: Vec<u8> = [&refused.encode()[..], &sold.encode()[..], &[0x04][..]].concat();
        for cut in 0..TRADE_RESULT_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let (mut at, mut got, mut lens) = (0, Vec::new(), Vec::new());
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            if let WorldEvent::TradeResult(r) = event {
                got.push(r);
            }
            lens.push(len);
            at += len;
        }
        assert_eq!(lens, [TRADE_RESULT_LEN, TRADE_RESULT_LEN, 1]);
        assert_eq!(got, [refused, sold]);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod npc_info_tests {
    //! Grouped fixtures for the NPC interaction start in a stream: 0x27 (as the server sends it when an NPC
    //! interaction starts), the NPC's 0x0A removal and a load complete. Framing: the 1.14d size table. GUIDs are
    //! arbitrary.
    use super::{decode_world, WorldEvent};
    use crate::monsters::MonsterPacket;
    use crate::npc_menu::{MenuClosed, NpcCommand, NpcInfo, NpcMenuSession, NPC_INFO_LEN, UNIT_MONSTER};

    #[test]
    fn npc_info_frames_and_opens_the_menu_of_a_known_class() {
        let info = NpcInfo { unit_type: UNIT_MONSTER, guid: 0x31, count: 0, messages: [(0, 0); 8] }.encode();
        let removed = [0x0A, UNIT_MONSTER, 0x31, 0, 0, 0];
        let stream: Vec<u8> = [&info[..], &removed[..], &[0x04][..]].concat();
        for cut in 0..NPC_INFO_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let mut session = NpcMenuSession::new();
        let (mut at, mut lens, mut sent, mut closed) = (0, Vec::new(), Vec::new(), Vec::new());
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            match &event {
                WorldEvent::NpcInfo(i) => sent.push(session.on_npc_info(i, |g| (g == 0x31).then_some(147)).unwrap()),
                WorldEvent::Monster(MonsterPacket::Removed { unit }) => closed.extend(session.on_removed(unit.unit_type, unit.id.0)),
                _ => {}
            }
            lens.push(len);
            at += len;
        }
        assert_eq!(lens, [NPC_INFO_LEN, 6, 1]);
        assert_eq!(sent, [NpcCommand::Init { npc: 0x31 }]);
        assert_eq!(closed, [MenuClosed::NpcRemoved]);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod waypoint_tests {
    //! Grouped fixtures for the waypoint menu in a stream: 0x63 (built as the server sends it when a waypoint is
    //! operated), a second menu, the object's 0x0A removal and an act load. Framing: the 1.14d size table.
    use super::{decode_world, WorldEvent};
    use crate::monsters::MonsterPacket;
    use crate::waypoints::tests::menu_bytes;
    use crate::waypoints::{MenuClosed, WaypointSession, UNIT_OBJECT, WAYPOINT_MENU_LEN};

    #[test]
    fn waypoint_menu_open_replace_and_close_messages() {
        let first = menu_bytes(40, &[1]);
        let second = menu_bytes(41, &[1, 2, 9]);
        let removed = [0x0A, UNIT_OBJECT, 41, 0, 0, 0];
        let stream: Vec<u8> = [&first[..], &second[..], &removed[..], &[0x04][..]].concat();
        for cut in 0..WAYPOINT_MENU_LEN {
            assert_eq!(decode_world(&stream[..cut]).unwrap(), None, "cut {cut}");
        }
        let mut session = WaypointSession::new();
        let mut at = 0;
        let mut closed = Vec::new();
        let mut lens = Vec::new();
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            match &event {
                WorldEvent::WaypointMenu(menu) => {
                    session.on_menu(menu).unwrap();
                }
                WorldEvent::Monster(MonsterPacket::Removed { unit }) => closed.extend(session.on_removed(unit.unit_type, unit.id.0)),
                _ => {}
            }
            lens.push(len);
            at += len;
        }
        assert_eq!(lens, [WAYPOINT_MENU_LEN, WAYPOINT_MENU_LEN, 6, 1]);
        assert_eq!(closed, [MenuClosed::ObjectRemoved]);
        assert_eq!(session.opens(), 2);
        assert_eq!(session.availability().unwrap().activated().collect::<Vec<_>>(), [0, 1, 2, 9]);
    }

    /// 0xA7 / 0xA9 are 7 bytes, 0xA8 / 0xAA as long as their length byte; partial
    /// frames wait, a length below the header is invalid.
    #[test]
    fn unit_state_messages_are_framed_raw() {
        let on = [0xA7, 0, 5, 0, 0, 0, 83];
        let set = [0xA8, 0, 5, 0, 0, 0, 10, 83, 0xFF, 0x01];
        let all = [0xAA, 0, 5, 0, 0, 0, 8, 0xFF];
        let stream = [&on[..], &set[..], &all[..], &[0xA9u8, 0, 5, 0, 0, 0, 83, 0x04][..]].concat();
        let mut at = 0;
        let mut lens = Vec::new();
        while at < stream.len() {
            let (event, len) = decode_world(&stream[at..]).unwrap().unwrap();
            if let WorldEvent::UnitState(bytes) = &event {
                assert_eq!(bytes[..], stream[at..at + len]);
            }
            lens.push(len);
            at += len;
        }
        assert_eq!(lens, [7, 10, 8, 7, 1]);
        assert_eq!(decode_world(&set[..9]).unwrap(), None);
        assert_eq!(decode_world(&set[..6]).unwrap(), None);
        assert!(decode_world(&[0xAA, 0, 5, 0, 0, 0, 6, 0xFF]).is_err());
    }
}

/// The 1.14d framing.
#[cfg(all(test, feature = "client", feature = "server"))]
mod checked_world_framing_tests {
    use super::*;

    const ATTRIBUTE: [u8; 3] = [0x1d, 7, 0x34];

    #[test]
    fn relator_preserves_the_following_attribute_and_load_complete() {
        // Several relator payload bytes are also valid opcodes.
        let relator = [0x47, 0x04, 0x05, 0x19, 0x04, 0x07, 0x08, 0x04, 0x05, 0x19, 0x04];
        for prefix in 0..relator.len() {
            assert_eq!(decode_world(&relator[..prefix]).unwrap(), None, "prefix {prefix}");
        }
        let stream = [relator.as_slice(), &ATTRIBUTE, &[0x04]].concat();
        let (event, relator_len) = decode_world(&stream).unwrap().unwrap();
        assert_eq!((event, relator_len), (WorldEvent::Other(0x47), 11));
        let (event, attribute_len) = decode_world(&stream[relator_len..]).unwrap().unwrap();
        assert_eq!((event, attribute_len), (WorldEvent::Attribute { id: 7, raw: 0x34 }, 3));
        assert_eq!(decode_world(&stream[relator_len + attribute_len..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }

    #[test]
    fn generated_skips_preserve_a_normal_act_and_load_complete() {
        // 0x10 is 16 bytes, 0x89 is 2 and 0x25 is 90.
        let cases = [(0x10, 16), (0x89, 2), (0x25, 90)];
        let act = [0x03, 0, 0x44, 0x33, 0x22, 0x11, 1, 0, 0, 0, 0, 0];
        let mut stream = Vec::new();
        for (opcode, length) in cases {
            let mut frame = vec![0x04; length];
            frame[0] = opcode;
            for prefix in 1..length {
                assert_eq!(decode_world(&frame[..prefix]).unwrap(), None, "0x{opcode:02x}/{prefix}");
            }
            stream.extend(frame);
        }
        stream.extend(act);
        stream.push(0x04);
        let mut rest = stream.as_slice();
        for (opcode, length) in cases {
            let (event, consumed) = decode_world(rest).unwrap().unwrap();
            assert_eq!(consumed, length, "0x{opcode:02x}");
            // 0x10 (move to target) is a typed cast message.
            match opcode {
                0x10 => assert!(matches!(event, WorldEvent::Cast(crate::skill_casts::CastPacket::ToTarget { .. }))),
                _ => assert_eq!(event, WorldEvent::Other(opcode)),
            }
            rest = &rest[length..];
        }
        assert_eq!(decode_world(rest).unwrap(), Some((WorldEvent::ActLoaded { act: 0, area: 1, seed: 0x1122_3344 }, 12)));
        assert_eq!(decode_world(&rest[act.len()..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }

    #[test]
    fn width_override_uses_the_classic_server_boundary() {
        // The pinned 1.14d S2C 0x09 width is 11 bytes; the ProtoDef example alone implies 12.
        assert_eq!(decode_world(&[0x09, 0x04, 0x04]).unwrap(), None);
        let mut stream = [0x04; 12];
        stream[0] = 0x09;
        assert_eq!(decode_world(&stream).unwrap(), Some((WorldEvent::Other(0x09), 11)));
        assert_eq!(decode_world(&stream[11..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }

    #[test]
    fn every_pinned_fixed_width_completes_and_preserves_the_next_event() {
        let mut checked = 0;
        for opcode in 0..=u8::MAX {
            let Some(length) = d2gs_s2c_lengths::fixed_len(opcode) else { continue };
            checked += 1;
            for fill in [0x00, 0x04, 0xff] {
                let mut frame = vec![fill; length];
                frame[0] = opcode;
                for prefix in 1..length {
                    assert_eq!(decode_world(&frame[..prefix]).unwrap(), None, "0x{opcode:02x}/{fill:02x}, prefix {prefix}");
                }
                let (event, consumed) = decode_world(&frame)
                    .unwrap_or_else(|error| panic!("0x{opcode:02x}/{fill:02x} length {length}: {error}"))
                    .unwrap_or_else(|| panic!("0x{opcode:02x}/{fill:02x} should complete at {length}"));
                assert_eq!(consumed, length, "0x{opcode:02x}/{fill:02x}");
                frame.extend(ATTRIBUTE);
                assert_eq!(decode_world(&frame).unwrap(), Some((event, consumed)), "0x{opcode:02x}/{fill:02x}");
                assert_eq!(decode_world(&frame[consumed..]).unwrap(), Some((WorldEvent::Attribute { id: 7, raw: 0x34 }, 3)));
            }
        }
        assert_eq!(checked, 128);
    }

    #[test]
    fn the_fourteen_pinned_overrides_use_their_server_width() {
        for (opcode, length) in [
            (0x09, 11), (0x0e, 12), (0x4d, 17), (0x50, 15), (0x54, 3), (0x57, 14), (0x58, 7),
            (0x5d, 6), (0x63, 21), (0x6a, 12), (0x7a, 13), (0x7f, 10), (0xb2, 53), (0xb4, 5),
        ] {
            assert_eq!(d2gs_s2c_lengths::fixed_len(opcode), Some(length), "0x{opcode:02x}");
            let mut frame = vec![0; length + 1];
            frame[0] = opcode;
            frame[length] = 0x04;
            let (_, consumed) = decode_world(&frame).unwrap().unwrap();
            assert_eq!(consumed, length, "0x{opcode:02x}");
            assert_eq!(decode_world(&frame[consumed..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
        }
    }

    #[test]
    fn variable_and_relator_frames_preserve_the_next_event_at_every_split() {
        let chat = [0x26, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'A', 0, b'H', b'i', 0];
        let mut batch = [0; 22];
        batch[..4].copy_from_slice(&[0x16, 22, 0, 1]);
        let mut relator = [0x04; 11];
        let mut relator2 = relator;
        relator[0] = 0x47;
        relator2[0] = 0x48;
        let frames: &[&[u8]] = &[
            &batch, &chat, &[0xa6, 0, 4, 0], &[0xae, 1, 0, 0x42], &[0xb3, 1, 0, 0, 0, 0, 0, 0], &relator, &relator2, &[0x04],
        ];
        let wire: Vec<_> = frames.iter().flat_map(|frame| frame.iter().copied()).collect();
        let decode_chunks = |chunks: &[&[u8]]| {
            let mut pending = Vec::new();
            let mut lengths = Vec::new();
            for chunk in chunks {
                pending.extend_from_slice(chunk);
                while let Some((event, length)) = decode_world(&pending).unwrap() {
                    lengths.push((pending[0], length, event == WorldEvent::LoadComplete));
                    pending.drain(..length);
                }
            }
            assert!(pending.is_empty());
            lengths
        };
        let expected: Vec<_> = frames.iter().map(|frame| (frame[0], frame.len(), frame[0] == 0x04)).collect();
        for split in 0..=wire.len() {
            assert_eq!(decode_chunks(&[&wire[..split], &wire[split..]]), expected, "split {split}");
        }
        assert_eq!(decode_chunks(&wire.chunks(1).collect::<Vec<_>>()), expected);
    }

    #[test]
    fn opcodes_without_a_known_width_end_the_session_and_are_not_guessed() {
        // 0x2B has no 1.14d width in either pinned table; 0xFF is outside both tables.
        assert_eq!(d2gs_s2c_lengths::fixed_len(0x2b), None);
        for opcode in [0x2b, 0xff] {
            let error = decode_world(&[opcode, 0x04, 0x04]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), format!("unsupported D2GS world opcode 0x{opcode:02x}"));
        }
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod packet_header_tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Recording {
        bytes: Vec<u8>,
        flushes: usize,
    }

    impl Write for Recording {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    fn check(headers: PacketHeaders<Recording>, expected: &[&str]) {
        let output = headers.output.unwrap();
        assert_eq!(output.flushes, expected.len());
        let log = String::from_utf8(output.bytes).unwrap();
        let merged = expected.iter().map(|fields| format!("[d2gs-header] {fields}\n")).collect::<String>();
        assert_eq!(log, merged);
    }

    #[test]
    fn world_headers_survive_rejection_and_truncation_without_logging_payload() {
        for (packet, error, expected) in [
            (&[0xff, 0x04][..], io::ErrorKind::InvalidData, [
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0xff outcome=seen len=?",
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0xff outcome=rejected len=?",
            ]),
            (&[0x3e, 1, 0x04][..], io::ErrorKind::InvalidData, [
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x3e outcome=seen len=?",
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x3e outcome=rejected len=?",
            ]),
            (&[0x47, 0x04, 0x05][..], io::ErrorKind::UnexpectedEof, [
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x47 outcome=seen len=?",
                "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x47 outcome=truncated len=?",
            ]),
        ] {
            let mut headers = PacketHeaders::new(Some(Recording::default()));
            let mut input = packet;
            let result = read_world_event(None, &mut input, &mut Vec::new(), &mut headers, None);
            assert_eq!(result.unwrap_err().kind(), error);
            check(headers, &expected);
        }
    }

    struct BootstrapStream<'a>(&'a [u8], Vec<u8>);

    impl Read for BootstrapStream<'_> {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            self.0.read(output)
        }
    }

    impl Write for BootstrapStream<'_> {
        fn write(&mut self, input: &[u8]) -> io::Result<usize> {
            self.1.write(input)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn typed_bootstrap_flags_preserve_startup_and_world_boundaries() {
        let mut stream = crate::d2gs_compression::Inbound::new(BootstrapStream(
            &[0xaf, 0, 0x01, 2, 0x78, 0x56, 0x34, 0x12, 1, 0, 0x00, 0x02, 0x04],
            Vec::new(),
        ));
        let mut logon = [0xcd; 37];
        logon[0] = 0x68;
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        assert_eq!(
            enter_uploading(&mut stream, &logon, &[], &mut headers).unwrap(),
            GameFlags { difficulty: 2, flags: 0x1234_5678, expansion: true, ladder: false }
        );
        assert_eq!(stream.1, [logon.as_slice(), &[0x6b]].concat());
        assert_eq!(
            read_world_event(None, &mut stream, &mut Vec::new(), &mut headers, None).unwrap(),
            Some(WorldEvent::LoadComplete)
        );
        check(headers, &[
            "seq=1 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xaf outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xaf outcome=framed len=2",
            "seq=2 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x68 outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x68 outcome=written len=37",
            "seq=3 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x01 outcome=seen len=?",
            "seq=3 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x01 outcome=framed len=8",
            "seq=4 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x00 outcome=seen len=?",
            "seq=4 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x00 outcome=framed len=1",
            "seq=5 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x6b outcome=seen len=?",
            "seq=5 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x6b outcome=written len=1",
            "seq=6 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x02 outcome=seen len=?",
            "seq=6 subsystem=d2gs phase=bootstrap dir=s2c opcode=0x02 outcome=framed len=1",
            "seq=7 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=seen len=?",
            "seq=7 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=decoded len=1",
        ]);
    }

    #[test]
    fn compressed_sessions_inflate_the_bootstrap_and_follow_table_changes() {
        use crate::d2gs_compression::{custom_table_frame, Codebook, Inbound, DEFAULT_CODE_LENGTHS};
        // A 0x81 table: symbol 0 length 2 and symbol 1 length 9 (the mode byte), 2..=4 length 3, then 9 and 10.
        let mut lengths = DEFAULT_CODE_LENGTHS;
        for (symbol, length) in lengths.iter_mut().enumerate() {
            *length = match symbol { 0 => 2, 1 => 9, 2..=4 => 3, 5..=135 => 9, _ => 10 };
        }
        let table = custom_table_frame(&lengths).unwrap();
        let custom = Codebook::from_lengths(&lengths).unwrap();
        let default = Codebook::default();
        let mut logon = [0xcd; 37];
        logon[0] = 0x68;
        for greeting_table in [false, true] {
            // The greeting is raw; the bootstrap and the world come in frames, here two packets in one frame.
            let (mut raw, mut book) = if greeting_table { (table.clone(), &custom) } else { (vec![0xaf, 0x01], &default) };
            raw.extend(book.deflate_frame(&[0x01, 2, 0x78, 0x56, 0x34, 0x12, 1, 0, 0x00]).unwrap());
            raw.extend(book.deflate_frame(&[0x02]).unwrap());
            // A later 0xAF changes only the table, from the next frame on; one without a table changes nothing.
            let next = &custom;
            let change = if greeting_table { vec![0xaf, 0x01] } else { table.clone() };
            raw.extend(book.deflate_frame(&[&change[..], &[0x04]].concat()).unwrap());
            book = next;
            raw.extend(book.deflate_frame(&[0x04]).unwrap());
            let raw: &'static [u8] = raw.leak();

            let mut stream = Inbound::new(BootstrapStream(raw, Vec::new()));
            let mut headers = PacketHeaders::new(None::<Vec<u8>>);
            assert_eq!(
                enter_uploading(&mut stream, &logon, &[], &mut headers).unwrap(),
                GameFlags { difficulty: 2, flags: 0x1234_5678, expansion: true, ladder: false }
            );
            assert!(stream.is_compressed());
            assert_eq!(stream.1, [logon.as_slice(), &[0x6b]].concat());
            let (mut buffer, mut frame) = (Vec::new(), Vec::new());
            let event = next_world_frame(None, &mut stream, &mut buffer, &mut headers, &mut frame).unwrap();
            assert!(matches!(event, Some(WorldEvent::Message(_))), "{event:?}");
            assert_eq!(frame, change);
            assert_eq!(stream.codebook(), next);
            for _ in 0..2 {
                let event = next_world_frame(None, &mut stream, &mut buffer, &mut headers, &mut frame).unwrap();
                assert_eq!(event, Some(WorldEvent::LoadComplete));
            }
            assert_eq!(next_world_frame(None, &mut stream, &mut buffer, &mut headers, &mut frame).unwrap(), None);
            assert_eq!((stream.frames(), stream.dropped_frames()), (4, 0));
        }
    }

    /// An injected os error 997 between and inside frames reads as a timeout, and the frames
    /// around it decode as if it never happened.
    #[test]
    fn io_pending_reads_as_a_timeout_and_keeps_the_stream() {
        struct Pending(Vec<Result<Vec<u8>, i32>>);
        impl Read for Pending {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                match self.0.remove(0) {
                    Ok(bytes) => {
                        out[..bytes.len()].copy_from_slice(&bytes);
                        Ok(bytes.len())
                    }
                    Err(code) => Err(io::Error::from_raw_os_error(code)),
                }
            }
        }
        impl Write for Pending {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        // 0x04 load complete, 997, then a 0x8F pong (33 bytes) split by a 997.
        let mut pong = vec![0x8F];
        pong.resize(33, 0);
        let script = vec![Ok(vec![0x04]), Err(997), Ok(pong[..10].to_vec()), Err(997), Ok(pong[10..].to_vec())];
        let mut stream = crate::d2gs_compression::Inbound::new(Pending(script));
        let mut headers = PacketHeaders::new(None::<Vec<u8>>);
        let (mut buffer, mut frame) = (Vec::new(), Vec::new());
        let mut next = || next_world_frame(None, &mut stream, &mut buffer, &mut headers, &mut frame);
        assert_eq!(next().unwrap(), Some(WorldEvent::LoadComplete));
        assert_eq!(next().unwrap_err().kind(), io::ErrorKind::TimedOut, "997 between frames");
        assert_eq!(next().unwrap_err().kind(), io::ErrorKind::TimedOut, "997 inside a frame");
        let pong_event = next().unwrap();
        assert!(pong_event.is_some(), "the split frame decodes after the retry");
        assert_eq!(next().unwrap(), None);
        // Another os error still ends the read.
        let mut stream = crate::d2gs_compression::Inbound::new(Pending(vec![Err(10054)]));
        let err = next_world_frame(None, &mut stream, &mut Vec::new(), &mut headers, &mut Vec::new()).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(10054));
    }

    #[test]
    fn warden_requests_are_framed_and_left_unanswered() {
        // A client without a Warden module consumes 0xAE and sends no 0x66. A size above 0x1FD frames as
        // three bytes with no data (1.14d receive framing); the catalogue cannot hold that size, so the frame stays
        // `Other` and the stream stays framed.
        use crate::d2gs_compression::{Codebook, Inbound};
        use crate::d2gs_messages::{s2c, ServerMessage};
        let packets = [&[0xae, 0x03, 0x00, 0x67, 0x73, 0x7d][..], &[0xae, 0xfe, 0x01], &[0x04]].concat();
        let compressed = [&[0xaf, 0x01][..], &Codebook::default().deflate_frame(&packets).unwrap()].concat();
        for (raw, greeting) in [(&packets[..], 0), (&compressed[..], 2)] {
            let raw: &'static [u8] = raw.to_vec().leak();
            let mut stream = Inbound::new(BootstrapStream(raw, Vec::new()));
            let mut headers = PacketHeaders::new(None::<Vec<u8>>);
            let mut first = vec![0; greeting];
            stream.read_exact(&mut first).unwrap();
            stream.apply_compression_info(&first, &mut Vec::new());
            let (mut buffer, mut frame) = (Vec::new(), Vec::new());
            let mut events = Vec::new();
            while let Some(event) = next_world_frame(None, &mut stream, &mut buffer, &mut headers, &mut frame).unwrap() {
                events.push(event);
            }
            assert_eq!(events, [
                WorldEvent::Message(ServerMessage::Warden(s2c::Warden { data: vec![0x67, 0x73, 0x7d] })),
                WorldEvent::Other(0xae),
                WorldEvent::LoadComplete,
            ]);
            assert!(stream.1.is_empty(), "no 0x66 reply");
        }
    }

    struct Reads(VecDeque<io::Result<&'static [u8]>>);

    impl Read for Reads {
        fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
            self.0.pop_front().unwrap_or(Ok(&[])).and_then(|mut bytes| bytes.read(output))
        }
    }

    #[test]
    fn partial_world_header_has_one_sequence_across_a_timeout() {
        let mut stream = Reads(VecDeque::from([
            Ok(&[0x47, 0x04][..]),
            Err(io::ErrorKind::TimedOut.into()),
            Ok(&[0x04, 0x05, 0x19, 0x04, 0x07, 0x08, 0x04, 0x05, 0x19, 0x04][..]),
        ]));
        let mut buffer = Vec::new();
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        assert_eq!(
            read_world_event(None, &mut stream, &mut buffer, &mut headers, None).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(headers.output.as_ref().unwrap().flushes, 1);
        // The catalogue types 0x47 (relator 1), so it is decoded, not skipped.
        assert!(matches!(
            read_world_event(None, &mut stream, &mut buffer, &mut headers, None).unwrap(),
            Some(WorldEvent::Message(crate::d2gs_messages::ServerMessage::Relator1(_)))
        ));
        assert_eq!(
            read_world_event(None, &mut stream, &mut buffer, &mut headers, None).unwrap(),
            Some(WorldEvent::LoadComplete)
        );
        assert_eq!(read_world_event(None, &mut stream, &mut buffer, &mut headers, None).unwrap(), None);
        check(headers, &[
            "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x47 outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=world dir=s2c opcode=0x47 outcome=decoded len=11",
            "seq=2 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=decoded len=1",
        ]);
    }

    #[test]
    fn ordinary_command_encoders_log_only_their_actual_opcodes() {
        struct ShortWriter(Vec<u8>);
        impl Write for ShortWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.write(&bytes[..bytes.len().min(2)])
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }

        let mut wire = ShortWriter(Vec::new());
        let mut buffer = Vec::new();
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        let walk = Command::Walk(Position { x: 0x12ad, y: 0x34cd });
        write_world_command(&mut wire, &mut headers, |out| walk.write(out)).unwrap();
        assert_eq!(
            read_world_event(None, &mut &[0x04][..], &mut buffer, &mut headers, None).unwrap(),
            Some(WorldEvent::LoadComplete)
        );
        let cube = crate::cube_commands::CubeCommand::Transmute;
        write_world_command(&mut wire, &mut headers, |out| cube.write(out)).unwrap();
        assert_eq!(&wire.0[..5], &[0x01, 0xad, 0x12, 0xcd, 0x34]);
        assert_eq!(&wire.0[5..], &cube.encode());
        check(headers, &[
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x01 outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x01 outcome=written len=5",
            "seq=2 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=world dir=s2c opcode=0x04 outcome=decoded len=1",
            "seq=3 subsystem=d2gs phase=world dir=c2s opcode=0x4f outcome=seen len=?",
            "seq=3 subsystem=d2gs phase=world dir=c2s opcode=0x4f outcome=written len=7",
        ]);
    }

    #[test]
    fn never_send_client_ids_are_refused_before_the_wire() {
        use crate::d2gs_messages::ClientMessage;
        let mut wire = Vec::new();
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        for frame in [&[0x2Du8][..], &[0x39, 1, 0, 0, 0], &[0x45, 1, 0, 0, 0, 2, 0, 0, 0], &[0x52, 0, 0, 0, 0]] {
            let message = ClientMessage::decode(frame).unwrap();
            assert_eq!(message.encode(), frame);
            let error = write_world_command(&mut wire, &mut headers, |out| out.write_all(&message.encode())).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "0x{:02x}", frame[0]);
        }
        assert!(wire.is_empty());
        // Only the leading id is checked: a later byte with a refused value is payload.
        write_world_command(&mut wire, &mut headers, |out| out.write_all(&[0x69])).unwrap();
        write_world_command(&mut wire, &mut headers, |out| out.write_all(&[0x5E, 0x52, 0x2D, 0, 0, 0])).unwrap();
        assert_eq!(wire, [0x69, 0x5E, 0x52, 0x2D, 0, 0, 0]);
        check(headers, &[
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x69 outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x69 outcome=written len=1",
            "seq=2 subsystem=d2gs phase=world dir=c2s opcode=0x5e outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=world dir=c2s opcode=0x5e outcome=written len=6",
        ]);
    }

    #[test]
    fn a_failed_command_write_records_its_header_and_preserves_the_io_error() {
        struct BrokenWriter;
        impl Write for BrokenWriter {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> io::Result<()> { Ok(()) }
        }

        let mut headers = PacketHeaders::new(Some(Recording::default()));
        let error = write_world_command(&mut BrokenWriter, &mut headers, |out| {
            Command::RequestQuestData.write(out)
        }).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        check(headers, &[
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x40 outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x40 outcome=write-error len=?",
        ]);
    }

    #[test]
    fn bootstrap_records_first_byte_before_reading_or_writing_bodies() {
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        let mut unexpected = &[0xff, 0xdd][..];
        let error = read_bootstrap::<2>(&mut unexpected, Bootstrap::Greeting, &mut headers).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(unexpected, &[0xdd]);
        let error = read_bootstrap::<2>(&mut &[0xaf][..], Bootstrap::Greeting, &mut headers).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let mut output = Vec::new();
        let mut logon = [0xad; 37];
        logon[0] = 0x68;
        write_bootstrap(&mut output, &logon, &mut headers).unwrap();
        assert_eq!(output, logon);
        check(headers, &[
            "seq=1 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xff outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xff outcome=rejected len=?",
            "seq=2 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xaf outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=bootstrap dir=s2c opcode=0xaf outcome=truncated len=2",
            "seq=3 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x68 outcome=seen len=?",
            "seq=3 subsystem=d2gs phase=bootstrap dir=c2s opcode=0x68 outcome=written len=37",
        ]);
    }

    #[test]
    fn move_and_cast_commands_are_traced_like_every_world_command() {
        // `Session::send_cast` and `send_move` go through the same traced writer as the other
        // world commands, so the header trace shows the cast and the move.
        use crate::skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget};
        let cast = CastCommand {
            hand: CastHand::Left,
            repeat: CastRepeat::Press,
            target: CastTarget::Point { x: 5100, y: 5020 },
            stand: false,
        };
        let walk = crate::movement::MoveCommand::Run(Position { x: 5098, y: 5023 });
        let mut headers = PacketHeaders::new(Some(Recording::default()));
        let mut output = Vec::new();
        write_world_command(&mut output, &mut headers, |wire| cast.write(wire)).unwrap();
        write_world_command(&mut output, &mut headers, |wire| walk.write(wire)).unwrap();
        assert_eq!(output, [cast.encode(), walk.encode()].concat());
        check(headers, &[
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x05 outcome=seen len=?",
            "seq=1 subsystem=d2gs phase=world dir=c2s opcode=0x05 outcome=written len=5",
            "seq=2 subsystem=d2gs phase=world dir=c2s opcode=0x03 outcome=seen len=?",
            "seq=2 subsystem=d2gs phase=world dir=c2s opcode=0x03 outcome=written len=5",
        ]);
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod shipped_framing_tests {
    use super::*;

    #[test]
    fn generated_fallback_preserves_authored_variable_and_excluded_frames() {
        // The hand-written 0x3E reader still returns an item use reply.
        let stream = [0x3e, 7, 0x32, 0x1b, 0x41, 0, 0, 0x04];
        assert_eq!(decode_world(&stream[..6]).unwrap(), None);
        assert!(matches!(decode_world(&stream).unwrap(), Some((WorldEvent::ItemUse(_), 7))));
        assert_eq!(decode_world(&stream[7..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));

        // 0x01 and 0xAF are bootstrap; 0xFF has no known frame.
        for opcode in [0x01, 0xaf, 0xff] {
            let error = decode_world(&[opcode, 0x04, 0x04]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), format!("unsupported D2GS world opcode 0x{opcode:02x}"));
        }
    }

    #[test]
    fn typed_overhead_text_and_clear_preserve_unit_identity_and_frame_boundaries() {
        use crate::d2gs_messages::{FrameLen, ServerMessage, s2c, s2c_frame_len};

        // A test player and monster share a numeric ID but are distinct units.
        let overhead = |unit_type, message: &[u8]| {
            ServerMessage::Chat(s2c::Chat {
                chat_type: 5,
                unit_type,
                unit_id: 0x1234,
                message: message.to_vec(),
                ..s2c::Chat::default()
            })
        };
        let cases: [(ServerMessage, &[u8]); 4] = [
            (
                overhead(0, b"Near"),
                b"\x26\x05\x00\x00\x34\x12\x00\x00\x00\x00\x00Near\x00",
            ),
            (
                overhead(1, b"Here"),
                b"\x26\x05\x00\x01\x34\x12\x00\x00\x00\x00\x00Here\x00",
            ),
            (
                ServerMessage::PlayerInProximity(s2c::PlayerInProximity {
                    unit_type: 0,
                    unit_id: 0x1234,
                }),
                b"\x76\x00\x34\x12\x00\x00",
            ),
            (
                overhead(1, b"Still here"),
                b"\x26\x05\x00\x01\x34\x12\x00\x00\x00\x00\x00Still here\x00",
            ),
        ];
        let wire: Vec<_> = cases.iter().flat_map(|(message, _)| message.encode()).collect();
        let mut remaining = wire.as_slice();
        for (message, bytes) in cases {
            assert_eq!(s2c_frame_len(remaining), FrameLen::Complete(bytes.len()));
            assert_eq!(&remaining[..bytes.len()], bytes);
            for end in 0..bytes.len() {
                assert_eq!(decode_world_typed(&remaining[..end]).unwrap(), None);
            }
            assert_eq!(
                decode_world_typed(remaining).unwrap(),
                Some((WorldEvent::Message(message), bytes.len())),
            );
            remaining = &remaining[bytes.len()..];
        }
        assert!(remaining.is_empty());
    }

    #[test]
    fn the_chat_reader_uses_two_nul_terminators_inside_its_516_byte_limit() {
        let mut frame = vec![0; 10];
        frame[0] = 0x26;
        assert_eq!(decode_world(&frame).unwrap(), None);
        frame.extend([0, 0, 0x04]);
        assert_eq!(decode_world(&frame).unwrap(), Some((WorldEvent::Other(0x26), 12)));
        assert_eq!(decode_world(&frame[12..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));

        frame.resize(517, b'X');
        frame[11] = b'N';
        frame[12] = b'M';
        frame[516] = 0;
        assert_eq!(decode_world(&frame[..515]).unwrap(), None);
        assert_eq!(decode_world(&frame).unwrap_err().kind(), io::ErrorKind::InvalidData);
        frame[515] = 0;
        frame[516] = 0x04;
        assert_eq!(decode_world(&frame).unwrap(), Some((WorldEvent::Other(0x26), 516)));
        assert_eq!(decode_world(&frame[516..]).unwrap(), Some((WorldEvent::LoadComplete, 1)));
    }
}

#[cfg(all(test, feature = "client", feature = "server"))]
mod command_catalogue_tests {
    use super::*;
    use crate::d2gs_messages::ClientMessage;
    use crate::movement::MoveCommand;

    /// Every legacy `Command` is a catalogue client message, byte for byte, and 0x04 is the movement
    /// codec's `RunToUnit`.
    #[test]
    fn legacy_commands_are_exact_catalogue_messages() {
        let at = Position { x: 0x1234, y: 0x5678 };
        let commands = [
            Command::Walk(at),
            Command::Run(at),
            Command::CastAt(at),
            Command::CastOn { unit_type: 1, unit_id: 0x0102_0304 },
            Command::RunToUnit { unit_type: 2, unit_id: 0x8899_aabb },
            Command::SelectSkill { id: 0x36, hand: SkillHand::Left, source: 0xffff_ffff },
            Command::SelectSkill { id: 0x3b, hand: SkillHand::Right, source: 7 },
            Command::Enter,
            Command::Leave,
            Command::RequestQuestData,
        ];
        for command in commands {
            let mut bytes = Vec::new();
            command.write(&mut bytes).unwrap();
            let message = ClientMessage::decode(&bytes).unwrap_or_else(|e| panic!("{command:?}: {e:?}"));
            assert_eq!(message.encode(), bytes, "{command:?}");
            assert_eq!(message.opcode(), bytes[0], "{command:?}");
        }
        let mut bytes = Vec::new();
        Command::RunToUnit { unit_type: 2, unit_id: 0x8899_aabb }.write(&mut bytes).unwrap();
        assert_eq!(bytes, [0x04, 2, 0, 0, 0, 0xbb, 0xaa, 0x99, 0x88]);
        assert_eq!(
            ClientMessage::decode(&bytes).unwrap(),
            ClientMessage::Move(MoveCommand::RunToUnit { unit_type: 2, unit_id: 0x8899_aabb })
        );
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
fn d2r_events_require_their_own_negotiated_capability() {
    use crate::d2r::*;
    for (op, cap) in [
        (TERROR_ZONE, CAP_TERROR_ZONES),
        (WARLOCK_STATE, CAP_WARLOCK),
        (WARLOCK_SKILL_SUCCESS, CAP_WARLOCK),
        (MONSTER_STATUS, CAP_MONSTER_STATUS),
        (HIRELING_SPEEDS, CAP_HIRELING_SPEEDS),
        (DIFFICULTY_SCALING, CAP_DIFFICULTY_SCALING),
        (MOD_MESSAGE, CAP_MOD_PROTOCOL),
    ] {
        assert!(decode_for_session(&[op], None).is_err());
        let without = Profile::new(93847, ALL_CAPABILITIES & !cap);
        assert!(decode_for_session(&[op], Some(without)).is_err());
        let with = Profile::new(93847, REQUIRED_CAPABILITIES | cap);
        assert_eq!(decode_for_session(&[op], Some(with)).unwrap(), None);
    }
}

#[cfg(all(test, feature = "client"))]
#[test]
fn connect_realm_d2r_with_mods_exposes_manifest_and_preserves_rejection() {
    use crate::d2r::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let profile = Profile::new(95032, ALL_CAPABILITIES);
    let server_manifest = ModManifest {
        mods: vec![ModManifestEntry {
            channel_id: 7,
            mod_id: "ragdoll-physics".into(),
            min_version: "0.1.0".into(),
            required: true,
        }],
    };
    let logon = GameLogon {
        game_hash: 0x1122_3344,
        game_token: 0x5566,
        character_class: 4,
        locale: 0,
        character_name: "Tester",
    };

    // 1. Missing required mod -> structured ModNegotiationError::Rejected.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let manifest_clone = server_manifest.clone();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let err = negotiate_server_with_mods(&mut sock, profile, &manifest_clone).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    });
    let err = Session::connect_realm_d2r_with_mods(addr, &logon, Duration::from_secs(2), profile, &[])
        .err()
        .expect("missing required mod must reject");
    match err {
        ModNegotiationError::Rejected(reject) => {
            assert!(!reject.accepted);
            assert_eq!(reject.issues.len(), 1);
            assert_eq!(reject.issues[0].reason, ModRejectReason::Missing);
            assert_eq!(reject.issues[0].mod_id, "ragdoll-physics");
        }
        ModNegotiationError::Io(other) => panic!("expected Rejected, got Io: {other}"),
    }
    server.join().unwrap();

    // 2. Matching installed mod -> succeeds and exposes Session::mod_manifest().
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let manifest_clone = server_manifest.clone();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let hs = negotiate_server_with_mods(&mut sock, profile, &manifest_clone).unwrap();
        assert_eq!(hs.mods.len(), 1);
        assert_eq!(hs.mods[0].mod_id, "ragdoll-physics");
        // Greeting (0xAF, compression=0 = raw), read 37-byte logon, send GameFlags + Ready,
        // read 0x6B EnterGame, send LoadSuccess.
        sock.write_all(&[Bootstrap::Greeting.opcode(), 0x00]).unwrap();
        let mut req = [0u8; 37];
        sock.read_exact(&mut req).unwrap();
        let mut flags = [0u8; d2gs_s2c_lengths::GAME_FLAGS_LEN];
        flags[0] = Bootstrap::GameFlags.opcode();
        sock.write_all(&flags).unwrap();
        sock.write_all(&[Bootstrap::Ready.opcode()]).unwrap();
        sock.flush().unwrap();
        let mut enter = [0u8; 1];
        sock.read_exact(&mut enter).unwrap();
        assert_eq!(enter[0], 0x6b);
        sock.write_all(&[Bootstrap::LoadSuccess.opcode()]).unwrap();
        sock.flush().unwrap();
    });
    let installed = [ClientModEntry {
        mod_id: "ragdoll-physics".into(),
        version: "0.2.0".into(),
    }];
    let session = Session::connect_realm_d2r_with_mods(
        addr,
        &logon,
        Duration::from_secs(2),
        profile,
        &installed,
    )
    .expect("matching mod must succeed");
    assert_eq!(session.mod_manifest(), Some(&server_manifest));
    server.join().unwrap();
}
