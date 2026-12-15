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
    pub description: String,
    pub load_order: i32,
    pub dependencies: Vec<PluginId>,
    pub conflicts: Vec<PluginId>,
}

impl PluginMetadata {
    pub fn new(id: impl Into<PluginId>, name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            version: version.into(),
            description: String::new(),
            load_order: 0,
            dependencies: Vec::new(),
            conflicts: Vec::new(),
        }
    }
}

/// Context passed to [`ModPlugin::on_enable`] and [`ModPlugin::on_disable`].
pub struct ModContext {
    plugin_id: PluginId,
    hooks: Arc<HookRegistry>,
    asset_reader: Option<Arc<dyn AssetReader>>,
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
            logger,
            mod_dir,
        }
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

    /// Returns all registered built-in plugin names in sorted order.
    pub fn names(&self) -> Vec<&str> {
        self.factories.keys().map(String::as_str).collect()
    }
}
