//! Modular modding foundation for the engine and client.
//!
//! Three composable tiers share a single deterministic callback/hook registry ([`HookRegistry`]):
//! 1. **Data-driven patches** ([`data_patch`]): declarative `mod.toml` manifests with keyed
//!    table-cell patches, JSON pointer / string-table patches, raw asset overrides, and WGSL
//!    shader overrides that merge cleanly across mods.
//! 2. **WebAssembly plugins** ([`wasm_host`], behind the default `wasm` feature): sandboxed Core
//!    Wasm modules executed by `wasmi` with fuel metering and memory limits, registering dynamic
//!    callbacks onto any hook by name.
//! 3. **Native Rust plugins** ([`plugin`]): compiled-in or workspace crates implementing
//!    [`ModPlugin`] with zero-serialization direct hook dispatch and full engine access.

pub mod binary;
pub mod data_patch;
pub mod hooks;
pub mod manager;
pub mod net;
pub mod plugin;
pub mod tsv;
#[cfg(feature = "wasm")]
pub mod wasm_host;

use std::sync::{Arc, OnceLock};

pub use data_patch::{
    DataPatchPlugin, JsonPatch, JsonPatchOp, LocalizationOverride, ModHooksConfig, ModManifest,
    ModSide, PatchConflict, PatchConflictKind, PatchLog, RawAssetOverride, ShaderOverride,
    TablePatch, TablePatchOp,
};
pub use hooks::{
    is_custom_hook_id, AssetParseJson, AssetParseJsonPayload, AssetReadRaw, AssetReadRawPayload,
    DispatchReport, HookFlow, HookHandle, HookPoint, HookReceipt, HookRegistry, ItemTooltipBuild,
    ItemTooltipBuildPayload, LifecycleFrameTick, LifecycleFrameTickPayload, LifecycleShutdown,
    LifecycleShutdownPayload, LifecycleStartup, LifecycleStartupPayload, LifecycleWorldEnter,
    LifecycleWorldEnterPayload, LifecycleWorldLeave, LifecycleWorldLeavePayload,
    LocalizationResolve, LocalizationResolvePayload, LootEvaluate, LootEvaluatePayload, Phase,
    PluginId, SerializedHookOutcome, ShaderResolveWgsl, ShaderResolveWgslPayload, TableParseTsv,
    TableParseTsvPayload, BUILTIN_HOOK_IDS,
};
pub use manager::{ModManager, ModSource, ModStatus};
pub use binary::{
    BinReader, BinWriter, MOD_BIN_ABI_VERSION, WORLD_UNIT_FLAG_AIRBORNE, WORLD_UNIT_FLAG_ALIVE,
    WORLD_UNIT_FLAG_CORPSE, WORLD_UNIT_RECORD_LEN,
};
pub use net::{
    AtomicOpcodeMask, ModChannelMap, ModNetSender, ModNetTarget, ModWorldBridge, OpcodeMask,
    OutboundModMessage, OutboundPacketInjection, PacketDirection, PacketVerdict,
    WorldUnitSnapshot, MAX_MOD_MESSAGE_PAYLOAD, MAX_MOD_PACKET_BIN,
};
pub use plugin::{
    AssetReader, BuiltinPluginRegistry, LogLevel, ModContext, ModLogger, ModPlugin, PluginMetadata,
};
pub use tsv::TsvTable;
#[cfg(feature = "wasm")]
pub use wasm_host::{WasmLimits, WasmPlugin};

/// Errors returned by the mod system.
#[derive(Debug, thiserror::Error)]
pub enum ModError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest parse error: {0}")]
    Manifest(String),
    #[error("invalid plugin id '{0}'")]
    InvalidPluginId(String),
    #[error("duplicate mod id '{0}'")]
    DuplicateMod(String),
    #[error("mod '{mod_id}' requires missing dependency '{dependency}'")]
    MissingDependency { mod_id: String, dependency: String },
    #[error("mod '{mod_id}' conflicts with enabled mod '{conflicts_with}'")]
    Conflict {
        mod_id: String,
        conflicts_with: String,
    },
    #[error("cyclic mod dependency involving: {}", .0.join(", "))]
    DependencyCycle(Vec<String>),
    #[error("unknown mod '{0}'")]
    UnknownMod(String),
    #[error("unknown built-in plugin '{0}'")]
    UnknownBuiltinPlugin(String),
    #[error("TSV parse error: {0}")]
    Tsv(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("asset error: {0}")]
    Asset(String),
    #[error("Wasm runtime error: {0}")]
    Wasm(String),
    #[error("Wasm fuel exhausted for mod '{mod_id}' (budget: {budget})")]
    FuelExhausted { mod_id: String, budget: u64 },
    #[error("plugin error: {0}")]
    Plugin(String),
}

pub type ModResult<T> = std::result::Result<T, ModError>;

static GLOBAL_HOOKS: OnceLock<Arc<HookRegistry>> = OnceLock::new();

/// Process-wide shared hook registry consulted by asset loaders and client systems.
///
/// When no hooks are registered, [`HookRegistry::has_any_hooks`] returns `false` via a single
/// relaxed atomic load, keeping unmodded runs on a zero-allocation fast path.
pub fn global_hooks() -> &'static Arc<HookRegistry> {
    GLOBAL_HOOKS.get_or_init(|| Arc::new(HookRegistry::new()))
}

/// Returns `true` if at least one hook is currently registered in the process-wide registry.
#[inline]
pub fn has_global_hooks() -> bool {
    GLOBAL_HOOKS
        .get()
        .is_some_and(|reg| reg.has_any_hooks())
}
