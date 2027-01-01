//! Native Rust [`ModPlugin`] trait, execution context, and built-in plugin registry.
//!
//! Rust plugins run directly in-process with zero serialization overhead and full access to
//! engine types, rendering/shader hooks, and asset hooks. Built-in plugins can be compiled into
//! the binary and toggled individually via configuration or `mod.toml`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::hooks::{
    DispatchReport, HookFlow, HookHandle, HookPoint, HookRegistry, Phase, PluginId,
    SerializedHookOutcome,
};
use crate::net::{
    ModNetSender, ModNetTarget, ModWorldBridge, OpcodeMask, PacketDirection, PacketVerdict,
    WorldUnitSnapshot, MAX_MOD_MESSAGE_PAYLOAD, MAX_MOD_PACKET_BIN,
};
use crate::{ModError, ModResult};

/// Severity level for mod log messages (also used by the Wasm `log` hostcall).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogLevel {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl LogLevel {
    pub const fn from_abi(value: i32) -> Self {
        match value {
            0 => Self::Error,
            1 => Self::Warn,
            2 => Self::Info,
            _ => Self::Debug,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }
}

/// Sink for log lines emitted by Rust, data-driven, and Wasm mods.
pub trait ModLogger: Send + Sync {
    fn log(&self, plugin_id: &str, level: LogLevel, message: &str);
}

/// Default logger that writes mod diagnostics to `stderr`.
pub struct StderrLogger;

impl ModLogger for StderrLogger {
    fn log(&self, plugin_id: &str, level: LogLevel, message: &str) {
        eprintln!("[mod:{plugin_id}] {}: {message}", level.label());
    }
}

/// Host asset reader abstraction exposed to plugins and Wasm hostcalls.
///
/// Implementations (such as a `GameFiles` adapter in `d2r-assets`) should read base asset bytes
/// without re-triggering recursive `asset.read_raw` loops for the same path.
pub trait AssetReader: Send + Sync {
    fn read_asset(&self, virtual_path: &str) -> Result<Vec<u8>, String>;
}

/// Metadata describing a plugin's identity, ordering, and dependency edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginMetadata {
    pub id: PluginId,
    pub name: String,
    pub version: String,
    /// Minimum compatible peer version advertised in D2R `ModManifest` (`0xE9`).
    pub min_version: String,
    /// Whether clients must have this mod at `>= min_version` when active on a server.
    pub required: bool,
    pub description: String,
    pub load_order: i32,
    pub dependencies: Vec<PluginId>,
    pub conflicts: Vec<PluginId>,
    /// Declarative C2S opcodes subscribed in `mod.toml` (`[hooks] c2s_opcodes`).
    pub c2s_opcodes: OpcodeMask,
    /// Declarative S2C opcodes subscribed in `mod.toml` (`[hooks] s2c_opcodes`).
    pub s2c_opcodes: OpcodeMask,
}

impl PluginMetadata {
    pub fn new(id: impl Into<PluginId>, name: impl Into<String>, version: impl Into<String>) -> Self {
        let version = version.into();
        Self {
            id: id.into(),
            name: name.into(),
            min_version: version.clone(),
            version,
            required: true,
            description: String::new(),
            load_order: 0,
            dependencies: Vec::new(),
            conflicts: Vec::new(),
            c2s_opcodes: OpcodeMask::EMPTY,
            s2c_opcodes: OpcodeMask::EMPTY,
        }
    }
}

/// Context passed to [`ModPlugin::on_enable`], [`ModPlugin::on_disable`],
/// [`ModPlugin::on_net_message`], and [`ModPlugin::on_packet`].
pub struct ModContext {
    pub(crate) allow_command: bool,
    pub(crate) command: Option<(u32, Vec<u8>)>,
    plugin_id: PluginId,
    hooks: Arc<HookRegistry>,
    asset_reader: Option<Arc<dyn AssetReader>>,
    net_sender: Option<Arc<dyn ModNetSender>>,
    world_bridge: Option<Arc<dyn ModWorldBridge>>,
    logger: Arc<dyn ModLogger>,
    mod_dir: Option<PathBuf>,
}

impl ModContext {
    pub fn new(
        plugin_id: PluginId,
        hooks: Arc<HookRegistry>,
        asset_reader: Option<Arc<dyn AssetReader>>,
        logger: Arc<dyn ModLogger>,
        mod_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            plugin_id,
            hooks,
            asset_reader,
            allow_command: false,
            command: None,
            net_sender: None,
            world_bridge: None,
            logger,
            mod_dir,
        }
    }

    pub fn with_net_sender(mut self, net_sender: Option<Arc<dyn ModNetSender>>) -> Self {
        self.net_sender = net_sender;
        self
    }

    pub fn with_world_bridge(mut self, world_bridge: Option<Arc<dyn ModWorldBridge>>) -> Self {
        self.world_bridge = world_bridge;
        self
    }

    pub fn plugin_id(&self) -> &PluginId {
        &self.plugin_id
    }

    pub fn hooks(&self) -> &Arc<HookRegistry> {
        &self.hooks
    }

    pub fn asset_reader(&self) -> Option<&Arc<dyn AssetReader>> {
        self.asset_reader.as_ref()
    }

    pub fn net_sender(&self) -> Option<&Arc<dyn ModNetSender>> {
        self.net_sender.as_ref()
    }

    pub fn world_bridge(&self) -> Option<&Arc<dyn ModWorldBridge>> {
        self.world_bridge.as_ref()
    }

    /// Queries the authoritative live monsters and corpses on-demand (server-side).
    pub fn query_monsters_and_corpses(&self) -> ModResult<Vec<WorldUnitSnapshot>> {
        let bridge = self
            .world_bridge
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no world bridge configured".to_owned()))?;
        bridge
            .query_monsters_and_corpses()
            .map_err(ModError::Plugin)
    }

    /// Marks or clears the authoritative `airborne` (in-transport) state on a dead monster corpse.
    pub fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> ModResult<bool> {
        let bridge = self
            .world_bridge
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no world bridge configured".to_owned()))?;
        bridge
            .set_corpse_airborne(unit_id, airborne)
            .map_err(ModError::Plugin)
    }

    /// Lands an airborne corpse at the nearest valid walkable tile to `(target_x, target_y)`,
    /// updating its authoritative coordinates and clearing `airborne = false`.
    pub fn land_corpse(
        &self,
        unit_id: u32,
        target_x: i32,
        target_y: i32,
    ) -> ModResult<Option<(i32, i32)>> {
        let bridge = self
            .world_bridge
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no world bridge configured".to_owned()))?;
        bridge
            .land_corpse(unit_id, target_x, target_y)
            .map_err(ModError::Plugin)
    }

    /// Injects a structured D2GS packet in canonical binary ABI format
    /// (`[abi_ver=1][dir][opcode][payload...]`) encoded through the official `d2-gs` codec to `target`.
    pub fn send_packet(
        &self,
        target: ModNetTarget,
        opcode: u8,
        packet_bin: &[u8],
    ) -> ModResult<()> {
        if packet_bin.len() > MAX_MOD_PACKET_BIN {
            return Err(ModError::Plugin(format!(
                "injected packet binary ({} bytes) exceeds limit ({MAX_MOD_PACKET_BIN})",
                packet_bin.len()
            )));
        }
        let sender = self
            .net_sender
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no mod network sender configured".to_owned()))?;
        sender
            .send_packet(target, opcode, packet_bin)
            .map_err(ModError::Plugin)
    }

    /// Returns the session-scoped `u16` channel ID dynamically assigned to this mod, if any.
    pub fn channel_id(&self) -> Option<u16> {
        self.net_sender
            .as_ref()
            .and_then(|sender| sender.channel_for_mod(self.plugin_id.as_str()))
    }

    /// Sends an outbound `0xEC` mod-channel message on this mod's dynamically assigned channel.
    pub fn send_mod_message(&self, target: ModNetTarget, payload: &[u8]) -> ModResult<()> {
        let sender = self
            .net_sender
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no mod network sender configured".to_owned()))?;
        let channel_id = sender
            .channel_for_mod(self.plugin_id.as_str())
            .ok_or_else(|| {
                ModError::Plugin(format!(
                    "mod '{}' has no assigned session channel ID",
                    self.plugin_id
                ))
            })?;
        self.send_mod_message_on_channel(target, channel_id, payload)
    }

    /// Sends an outbound `0xEC` mod-channel message on an explicit non-zero `channel_id`.
    pub fn send_mod_message_on_channel(
        &self,
        target: ModNetTarget,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        if channel_id == 0 {
            return Err(ModError::Plugin("mod channel_id must be non-zero".to_owned()));
        }
        if payload.len() > MAX_MOD_MESSAGE_PAYLOAD {
            return Err(ModError::Plugin(format!(
                "mod message payload ({} bytes) exceeds limit ({MAX_MOD_MESSAGE_PAYLOAD})",
                payload.len()
            )));
        }
        let sender = self
            .net_sender
            .as_ref()
            .ok_or_else(|| ModError::Plugin("no mod network sender configured".to_owned()))?;
        sender
            .send_mod_message(target, channel_id, payload)
            .map_err(ModError::Plugin)
    }

    pub fn logger(&self) -> &Arc<dyn ModLogger> {
        &self.logger
    }

    pub fn mod_dir(&self) -> Option<&Path> {
        self.mod_dir.as_deref()
    }

    /// Registers a typed native callback automatically owned by this plugin.
    pub fn register_hook<H, F>(&self, phase: Phase, priority: i32, callback: F) -> HookHandle
    where
        H: HookPoint,
        F: Fn(&mut H::Payload) -> HookFlow + Send + Sync + 'static,
    {
        self.hooks
            .register::<H, F>(self.plugin_id.clone(), phase, priority, callback)
    }

    /// Registers a serialized callback on any hook by string ID (built-in or custom
    /// `"mod:<namespace>.<event>"`), automatically owned by this plugin.
    pub fn register_serialized_hook<F>(
        &self,
        hook_id: impl Into<String>,
        phase: Phase,
        priority: i32,
        callback: F,
    ) -> HookHandle
    where
        F: Fn(&[u8]) -> Result<SerializedHookOutcome, String> + Send + Sync + 'static,
    {
        self.hooks
            .register_serialized(hook_id, self.plugin_id.clone(), phase, priority, callback)
    }

    /// Registers a dynamic JSON callback on any hook by string ID (such as a custom
    /// `"mod:<namespace>.<event>"` hook), automatically owned by this plugin.
    pub fn register_json_hook<F>(
        &self,
        hook_id: impl Into<String>,
        phase: Phase,
        priority: i32,
        callback: F,
    ) -> HookHandle
    where
        F: Fn(&mut serde_json::Value) -> HookFlow + Send + Sync + 'static,
    {
        self.hooks
            .register_json(hook_id, self.plugin_id.clone(), phase, priority, callback)
    }

    /// Dispatches a custom or built-in hook by string ID with a UTF-8 JSON byte payload.
    pub fn dispatch_serialized(
        &self,
        hook_id: &str,
        payload_json: &mut Vec<u8>,
    ) -> DispatchReport {
        self.hooks.dispatch_serialized(hook_id, payload_json)
    }

    /// Dispatches a custom or built-in hook by string ID with a [`serde_json::Value`] payload.
    pub fn dispatch_json(
        &self,
        hook_id: &str,
        payload: &mut serde_json::Value,
    ) -> DispatchReport {
        self.hooks.dispatch_json(hook_id, payload)
    }

    /// Deregisters a hook handle owned by this plugin.
    pub fn deregister_hook(&self, handle: HookHandle) -> bool {
        self.hooks
            .deregister_for_plugin(self.plugin_id.as_str(), handle)
    }

    /// Reads an installed game asset by virtual `data/...` path if an [`AssetReader`] is wired.
    pub fn read_asset(&self, virtual_path: &str) -> ModResult<Vec<u8>> {
        let reader = self
            .asset_reader
            .as_ref()
            .ok_or_else(|| ModError::Asset("no asset reader configured".to_owned()))?;
        reader
            .read_asset(virtual_path)
            .map_err(ModError::Asset)
    }

    /// Emits a structured log message attributed to this plugin.
    pub fn log(&self, level: LogLevel, message: &str) {
        self.logger.log(self.plugin_id.as_str(), level, message);
    }
}

/// Core trait implemented by native Rust mod plugins, data-driven patch plugins, and Wasm plugins.
pub trait ModPlugin: Send + Sync {
    fn metadata(&self) -> PluginMetadata;

    /// Called when the mod is enabled; register hooks through `ctx`.
    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()>;

    /// Called before the mod is disabled. Any remaining hooks owned by this plugin are
    /// automatically deregistered by [`crate::ModManager`] even if not manually removed here.
    fn on_disable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        let _ = ctx;
        Ok(())
    }

    /// Called when an inbound `0xEC` mod-channel message arrives on this mod's dynamically
    /// assigned `channel_id`. On the server `sender_id` is the sending player's live unit ID;
    /// on the client `sender_id` is `0` (from the server).
    fn on_net_message(
        &mut self,
        ctx: &mut ModContext,
        sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        let _ = (ctx, sender_id, channel_id, payload);
        Ok(())
    }

    /// Deliver the result after the game has regained exclusive access to its world.
    fn on_world_reply(&mut self, _sender: u32, _request: u32, _payload: &[u8]) -> ModResult<()> {
        Ok(())
    }

    /// C2S D2GS opcodes this plugin wants to intercept on-demand.
    fn subscribed_c2s_opcodes(&self) -> OpcodeMask {
        OpcodeMask::EMPTY
    }

    /// S2C D2GS opcodes this plugin wants to intercept on-demand.
    fn subscribed_s2c_opcodes(&self) -> OpcodeMask {
        OpcodeMask::EMPTY
    }

    /// Called on-demand for decoded D2GS packets matching this plugin's subscribed opcode bitmask.
    ///
    /// `packet_bin` holds the canonical binary ABI envelope (`[abi_ver=1][dir][opcode][payload...]`).
    /// Return [`PacketVerdict::Allow`] to leave unchanged, [`PacketVerdict::Block`] to suppress
    /// the packet, or [`PacketVerdict::Modify`] after replacing/mutating `packet_bin`.
    fn on_packet(
        &mut self,
        ctx: &mut ModContext,
        dir: PacketDirection,
        peer_id: u32,
        opcode: u8,
        packet_bin: &mut Vec<u8>,
    ) -> ModResult<PacketVerdict> {
        let _ = (ctx, dir, peer_id, opcode, packet_bin);
        Ok(PacketVerdict::Allow)
    }
}

type BuiltinFactory = Box<dyn Fn() -> Box<dyn ModPlugin> + Send + Sync>;

/// Registry of compiled-in Rust [`ModPlugin`] factories that can be toggled on/off by name.
///
/// Disabled built-in plugins are never instantiated and incur zero runtime overhead.
#[derive(Default)]
pub struct BuiltinPluginRegistry {
    factories: BTreeMap<String, BuiltinFactory>,
}

impl BuiltinPluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a factory for a compiled-in Rust plugin under `name`.
    pub fn register<F>(&mut self, name: impl Into<String>, factory: F)
    where
        F: Fn() -> Box<dyn ModPlugin> + Send + Sync + 'static,
    {
        self.factories.insert(name.into(), Box::new(factory));
    }

    /// Instantiates a built-in plugin by registered `name`.
    pub fn create(&self, name: &str) -> ModResult<Box<dyn ModPlugin>> {
        let factory = self
            .factories
            .get(name)
            .ok_or_else(|| ModError::UnknownBuiltinPlugin(name.to_owned()))?;
        Ok(factory())
    }

    /// Returns `true` if a built-in plugin factory is registered under `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.factories.contains_key(name)
    }

    /// Returns all registered built-in plugin names in sorted order.
    pub fn names(&self) -> Vec<&str> {
        self.factories.keys().map(String::as_str).collect()
    }
}
