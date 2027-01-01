//! Macro-driven, composable callback and hook registry.
//!
//! New hook points across the engine and client are declared in one line via [`define_hooks!`].
//! Native Rust plugins register typed closures with zero serialization overhead; sandboxed Wasm
//! plugins register serialized callbacks on the exact same hook table by string ID. All callbacks
//! for a hook execute in deterministic `(Phase, priority, registration_seq)` order and cooperate
//! by mutating the shared payload in sequence unless a callback returns [`HookFlow::Cancel`].

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::tsv::TsvTable;
use crate::{ModError, ModResult};

/// Validated unique identifier for a mod or plugin (ASCII alphanumeric, `-`, `_`, `.`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PluginId(String);

impl PluginId {
    pub fn new(raw: impl Into<String>) -> ModResult<Self> {
        let s = raw.into();
        if s.is_empty()
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        {
            return Err(ModError::InvalidPluginId(s));
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PluginId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for PluginId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for PluginId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for PluginId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Execution phase within a single hook dispatch.
///
/// Callbacks run in strict phase order: `Before` -> `Replace` -> `After`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Before = 0,
    Replace = 1,
    After = 2,
}

impl Phase {
    /// Converts the numeric Wasm hostcall ABI phase value to a [`Phase`].
    pub const fn from_abi(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Before),
            1 => Some(Self::Replace),
            2 => Some(Self::After),
            _ => None,
        }
    }
}

/// Cooperative flow-control verdict returned by a hook callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookFlow {
    /// Pass the (possibly mutated) payload to the next callback in order.
    Continue,
    /// Stop invoking remaining callbacks for this dispatch.
    Cancel,
}

/// Opaque handle returned when a callback is registered; pass to [`HookRegistry::deregister`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HookHandle(u64);

impl HookHandle {
    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn from_raw(raw: u64) -> Option<Self> {
        if raw == 0 { None } else { Some(Self(raw)) }
    }
}

/// The registrations invoked by a single JSON dispatch, in invocation order.
/// A receipt retains neither the registry nor its callbacks.
#[derive(Clone, Debug)]
pub struct HookReceipt {
    registry: Arc<()>,
    hook_id: String,
    handles: Vec<HookHandle>,
}

impl HookReceipt {
    pub fn handles(&self) -> &[HookHandle] {
        &self.handles
    }

    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }
}

enum DispatchScope<'a> {
    All,
    Record(&'a mut Vec<HookHandle>),
    Only(&'a [HookHandle]),
}

/// Outcome returned by a serialized (Wasm or dynamic) hook callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SerializedHookOutcome {
    /// Payload left intact.
    Unchanged(HookFlow),
    /// Payload replaced with updated UTF-8 JSON bytes.
    Mutated {
        payload_json: Vec<u8>,
        flow: HookFlow,
    },
}

/// Diagnostic summary returned by [`HookRegistry::dispatch`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispatchReport {
    /// Number of callbacks invoked during this dispatch.
    pub invoked: usize,
    /// True if a callback returned [`HookFlow::Cancel`].
    pub cancelled: bool,
    /// Isolated per-plugin errors encountered during dispatch (broken mods do not abort others).
    pub errors: Vec<HookDispatchError>,
}

impl DispatchReport {
    pub const fn unchanged() -> Self {
        Self {
            invoked: 0,
            cancelled: false,
            errors: Vec::new(),
        }
    }
}

/// Non-fatal error isolated to a single callback during dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookDispatchError {
    pub hook_id: String,
    pub plugin_id: PluginId,
    pub handle: HookHandle,
    pub message: String,
}

/// Trait implemented by every hook point declared through [`define_hooks!`].
pub trait HookPoint: 'static {
    /// Stable dotted string identifier used by Wasm guests and diagnostics (e.g. `"table.parse_tsv"`).
    const ID: &'static str;
    /// Shared mutable payload type passed through the callback chain.
    type Payload: Serialize + DeserializeOwned + Send + 'static;
}

/// Declares any number of typed hook points in one line each, with zero dispatch boilerplate.
///
/// ```rust
/// use d2_mod::define_hooks;
/// use serde::{Deserialize, Serialize};
///
/// #[derive(Serialize, Deserialize)]
/// pub struct DamageCalcPayload {
///     pub base: i32,
/// }
///
/// define_hooks! {
///     pub struct CombatDamageCalc => "combat.damage_calc" : DamageCalcPayload;
/// }
/// ```
#[macro_export]
macro_rules! define_hooks {
    (
        $(
            $(#[$meta:meta])*
            $vis:vis struct $name:ident => $id:literal : $payload:ty;
        )*
    ) => {
        $(
            $(#[$meta])*
            #[derive(Clone, Copy, Debug)]
            $vis struct $name;

            impl $crate::hooks::HookPoint for $name {
                const ID: &'static str = $id;
                type Payload = $payload;
            }
        )*

        /// All hook identifiers defined by this macro invocation.
        pub const HOOK_IDS: &[&str] = &[$($id),*];
    };
}

// ---------------------------------------------------------------------------
// Built-in engine & client hook payloads + catalog
// ---------------------------------------------------------------------------

/// Raw byte payload for `asset.read_raw`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetReadRawPayload {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Parsed JSON config/layout/string payload for `asset.parse_json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetParseJsonPayload {
    pub path: String,
    pub value: serde_json::Value,
}

/// Parsed D2 Excel `.txt` TSV table payload for `table.parse_tsv`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableParseTsvPayload {
    pub path: String,
    pub table_name: String,
    pub table: TsvTable,
}

/// Localized string resolution payload for `localization.resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalizationResolvePayload {
    pub key: String,
    pub locale: String,
    pub text: Option<String>,
}

/// Client/engine startup payload for `lifecycle.startup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleStartupPayload {
    pub mods_dir: Option<String>,
    pub enabled_mods: Vec<String>,
}

/// Shutdown payload for `lifecycle.shutdown`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleShutdownPayload {
    pub reason: String,
}

/// World-enter lifecycle payload for `lifecycle.world_enter`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleWorldEnterPayload {
    pub area_id: u32,
    pub act: u8,
    pub difficulty: u8,
}

/// World-leave lifecycle payload for `lifecycle.world_leave`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LifecycleWorldLeavePayload {
    pub area_id: u32,
}

/// Per-frame tick payload for `lifecycle.frame_tick`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LifecycleFrameTickPayload {
    pub frame_index: u64,
    pub dt_seconds: f32,
}

/// Item tooltip construction payload for `item.tooltip_build`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemTooltipBuildPayload {
    pub item_code: String,
    pub item_name: String,
    pub quality: u8,
    pub lines: Vec<String>,
}

/// Loot visibility / filter evaluation payload for `loot.evaluate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LootEvaluatePayload {
    pub item_code: String,
    pub item_name: String,
    pub quality: u8,
    pub item_level: u8,
    #[serde(default)]
    pub rarity: Option<String>,
    #[serde(default)]
    pub sockets: Option<u32>,
    pub visible: bool,
    #[serde(default)]
    pub glow: bool,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub alert: Option<String>,
    pub highlight_color: Option<String>,
    pub sound_cue: Option<String>,
}

/// Custom WGSL shader resolution payload for `shader.resolve_wgsl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderResolveWgslPayload {
    pub slot: String,
    pub wgsl: String,
}

define_hooks! {
    /// Inspect or replace raw bytes of any loaded game asset or config file by virtual path.
    pub struct AssetReadRaw => "asset.read_raw" : AssetReadRawPayload;
    /// Modify parsed JSON configuration, layout, entity, biome, or string files in code.
    pub struct AssetParseJson => "asset.parse_json" : AssetParseJsonPayload;
    /// Modify parsed D2 Excel `.txt` tables (`weapons.txt`, `armor.txt`, `misc.txt`, `skills.txt`, etc.) in code.
    pub struct TableParseTsv => "table.parse_tsv" : TableParseTsvPayload;
    /// Intercept or override resolved localization strings.
    pub struct LocalizationResolve => "localization.resolve" : LocalizationResolvePayload;
    /// Fired once mod initialization finishes at client startup.
    pub struct LifecycleStartup => "lifecycle.startup" : LifecycleStartupPayload;
    /// Fired before client shutdown tears down active mods.
    pub struct LifecycleShutdown => "lifecycle.shutdown" : LifecycleShutdownPayload;
    /// Fired when entering a game world / area.
    pub struct LifecycleWorldEnter => "lifecycle.world_enter" : LifecycleWorldEnterPayload;
    /// Fired when leaving a game world / area.
    pub struct LifecycleWorldLeave => "lifecycle.world_leave" : LifecycleWorldLeavePayload;
    /// Fired once per frame tick (use sparingly in Wasm mods due to per-frame cost).
    pub struct LifecycleFrameTick => "lifecycle.frame_tick" : LifecycleFrameTickPayload;
    /// Inspect, append, or rewrite item tooltip lines.
    pub struct ItemTooltipBuild => "item.tooltip_build" : ItemTooltipBuildPayload;
    /// Inspect or override loot filter visibility, highlight color, and drop sound cue.
    pub struct LootEvaluate => "loot.evaluate" : LootEvaluatePayload;
    /// Supply or override WGSL source for named shader slots.
    pub struct ShaderResolveWgsl => "shader.resolve_wgsl" : ShaderResolveWgslPayload;
}

/// Complete catalog of built-in hook IDs exported by `d2-mod`.
pub const BUILTIN_HOOK_IDS: &[&str] = HOOK_IDS;

/// Validates a custom inter-mod hook identifier (`"mod:<namespace>.<event>"`).
///
/// Both `<namespace>` and `<event>` must be non-empty ASCII segments containing only
/// alphanumeric characters, `-`, `_`, or `.` (with no empty dot segments).
pub fn is_custom_hook_id(hook_id: &str) -> bool {
    let Some(rest) = hook_id.strip_prefix("mod:") else {
        return false;
    };
    let Some((namespace, event)) = rest.split_once('.') else {
        return false;
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    valid_part(namespace) && event.split('.').all(valid_part)
}

// ---------------------------------------------------------------------------
// Unified HookRegistry implementation
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum CallbackHandler {
    Native {
        payload_type: TypeId,
        func: Arc<dyn Fn(&mut dyn Any) -> HookFlow + Send + Sync>,
        serialized_bridge:
            Arc<dyn Fn(&[u8]) -> Result<SerializedHookOutcome, String> + Send + Sync>,
    },
    Serialized(Arc<dyn Fn(&[u8]) -> Result<SerializedHookOutcome, String> + Send + Sync>),
}

#[derive(Clone)]
struct RegisteredCallback {
    handle: HookHandle,
    plugin_id: PluginId,
    phase: Phase,
    priority: i32,
    seq: u64,
    handler: CallbackHandler,
}

impl RegisteredCallback {
    fn sort_key(&self) -> (Phase, i32, u64) {
        (self.phase, self.priority, self.seq)
    }
}

/// Thread-safe, re-entrant hook registry shared by native Rust plugins, data-driven patches,
/// and `wasmi` WebAssembly guest plugins.
pub struct HookRegistry {
    // Handles are local to a registry. Keep identity stable across moves and address reuse.
    identity: Arc<()>,
    next_handle: AtomicU64,
    next_seq: AtomicU64,
    total_hooks: AtomicUsize,
    entries: RwLock<HashMap<String, Vec<RegisteredCallback>>>,
    handle_index: RwLock<HashMap<HookHandle, (String, PluginId)>>,
}

impl Default for HookRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl HookRegistry {
    pub fn new() -> Self {
        Self {
            identity: Arc::new(()),
            next_handle: AtomicU64::new(1),
            next_seq: AtomicU64::new(1),
            total_hooks: AtomicUsize::new(0),
            entries: RwLock::new(HashMap::new()),
            handle_index: RwLock::new(HashMap::new()),
        }
    }

    /// Zero-lock fast check: returns `false` when no hooks are registered anywhere.
    #[inline]
    pub fn has_any_hooks(&self) -> bool {
        self.total_hooks.load(Ordering::Relaxed) != 0
    }

    /// Total number of registered callbacks across all hooks.
    #[inline]
    pub fn total_hook_count(&self) -> usize {
        self.total_hooks.load(Ordering::Relaxed)
    }

    /// Returns `true` if at least one callback is registered on `hook_id`.
    pub fn has_hooks(&self, hook_id: &str) -> bool {
        if !self.has_any_hooks() {
            return false;
        }
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard.get(hook_id).is_some_and(|v| !v.is_empty())
    }

    /// Number of callbacks registered on a specific `hook_id`.
    pub fn hook_count(&self, hook_id: &str) -> usize {
        if !self.has_any_hooks() {
            return 0;
        }
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard.get(hook_id).map_or(0, Vec::len)
    }

    /// Number of callbacks currently registered by `plugin_id` across all hooks.
    pub fn plugin_hook_count(&self, plugin_id: &str) -> usize {
        if !self.has_any_hooks() {
            return 0;
        }
        let index = self.handle_index.read().unwrap_or_else(|e| e.into_inner());
        index
            .values()
            .filter(|(_, owner)| owner.as_str() == plugin_id)
            .count()
    }

    /// Lists all active hook IDs and their callback counts, sorted by hook ID.
    pub fn list_hooks(&self) -> Vec<(String, usize)> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, usize)> = guard
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| (k.clone(), v.len()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Registers a zero-serialization native Rust closure on typed hook `H`.
    pub fn register<H, F>(
        &self,
        plugin_id: impl Into<PluginId>,
        phase: Phase,
        priority: i32,
        callback: F,
    ) -> HookHandle
    where
        H: HookPoint,
        F: Fn(&mut H::Payload) -> HookFlow + Send + Sync + 'static,
    {
        let cb = Arc::new(callback);
        let cb_native = Arc::clone(&cb);
        let wrapped = Arc::new(move |any: &mut dyn Any| -> HookFlow {
            if let Some(payload) = any.downcast_mut::<H::Payload>() {
                cb_native(payload)
            } else {
                HookFlow::Continue
            }
        });
        let serialized_bridge =
            Arc::new(move |json_in: &[u8]| -> Result<SerializedHookOutcome, String> {
                let mut payload: H::Payload = serde_json::from_slice(json_in)
                    .map_err(|e| format!("failed to deserialize payload for native callback: {e}"))?;
                let flow = cb(&mut payload);
                let payload_json = serde_json::to_vec(&payload)
                    .map_err(|e| format!("failed to serialize payload from native callback: {e}"))?;
                Ok(SerializedHookOutcome::Mutated { payload_json, flow })
            });
        self.insert_entry(
            H::ID.to_owned(),
            plugin_id.into(),
            phase,
            priority,
            CallbackHandler::Native {
                payload_type: TypeId::of::<H::Payload>(),
                func: wrapped,
                serialized_bridge,
            },
        )
    }

    /// Registers a serialized callback (used by `wasmi` Wasm guests and dynamic observers)
    /// on any hook by string ID (built-in or custom `"mod:<namespace>.<event>"`).
    pub fn register_serialized<F>(
        &self,
        hook_id: impl Into<String>,
        plugin_id: impl Into<PluginId>,
        phase: Phase,
        priority: i32,
        callback: F,
    ) -> HookHandle
    where
        F: Fn(&[u8]) -> Result<SerializedHookOutcome, String> + Send + Sync + 'static,
    {
        self.insert_entry(
            hook_id.into(),
            plugin_id.into(),
            phase,
            priority,
            CallbackHandler::Serialized(Arc::new(callback)),
        )
    }

    /// Registers a dynamic JSON callback on any hook by string ID (useful for native Rust plugins
    /// hooking custom `"mod:<namespace>.<event>"` hooks without sharing a Rust payload struct).
    pub fn register_json<F>(
        &self,
        hook_id: impl Into<String>,
        plugin_id: impl Into<PluginId>,
        phase: Phase,
        priority: i32,
        callback: F,
    ) -> HookHandle
    where
        F: Fn(&mut serde_json::Value) -> HookFlow + Send + Sync + 'static,
    {
        self.register_serialized(hook_id, plugin_id, phase, priority, move |bytes| {
            let mut val: serde_json::Value = serde_json::from_slice(bytes)
                .map_err(|e| format!("invalid JSON payload: {e}"))?;
            let flow = callback(&mut val);
            let payload_json = serde_json::to_vec(&val)
                .map_err(|e| format!("failed to encode JSON payload: {e}"))?;
            Ok(SerializedHookOutcome::Mutated { payload_json, flow })
        })
    }

    fn insert_entry(
        &self,
        hook_id: String,
        plugin_id: PluginId,
        phase: Phase,
        priority: i32,
        handler: CallbackHandler,
    ) -> HookHandle {
        let handle = HookHandle(self.next_handle.fetch_add(1, Ordering::Relaxed));
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let entry = RegisteredCallback {
            handle,
            plugin_id: plugin_id.clone(),
            phase,
            priority,
            seq,
            handler,
        };
        {
            let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
            let list = entries.entry(hook_id.clone()).or_default();
            let pos = list
                .binary_search_by_key(&entry.sort_key(), RegisteredCallback::sort_key)
                .unwrap_or_else(|idx| idx);
            list.insert(pos, entry);
        }
        {
            let mut index = self.handle_index.write().unwrap_or_else(|e| e.into_inner());
            index.insert(handle, (hook_id, plugin_id));
        }
        self.total_hooks.fetch_add(1, Ordering::Relaxed);
        handle
    }

    /// Deregisters a single callback by [`HookHandle`]. Returns `true` if removed.
    pub fn deregister(&self, handle: HookHandle) -> bool {
        let Some((hook_id, _)) = self
            .handle_index
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&handle)
        else {
            return false;
        };
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        let mut removed = false;
        if let Some(list) = entries.get_mut(&hook_id) {
            let before = list.len();
            list.retain(|cb| cb.handle != handle);
            removed = list.len() < before;
            if list.is_empty() {
                entries.remove(&hook_id);
            }
        }
        if removed {
            self.total_hooks.fetch_sub(1, Ordering::Relaxed);
        }
        removed
    }

    /// Deregisters `handle` only if it belongs to `plugin_id` (enforces sandbox isolation for Wasm).
    pub fn deregister_for_plugin(&self, plugin_id: &str, handle: HookHandle) -> bool {
        let owned = {
            let index = self.handle_index.read().unwrap_or_else(|e| e.into_inner());
            index
                .get(&handle)
                .is_some_and(|(_, owner)| owner.as_str() == plugin_id)
        };
        if !owned {
            return false;
        }
        self.deregister(handle)
    }

    /// Deregisters every callback registered by `plugin_id` across all hooks.
    /// Returns the number of removed callbacks.
    pub fn deregister_plugin(&self, plugin_id: &str) -> usize {
        let handles_to_remove: Vec<(HookHandle, String)> = {
            let mut index = self.handle_index.write().unwrap_or_else(|e| e.into_inner());
            let matching: Vec<(HookHandle, String)> = index
                .iter()
                .filter(|(_, (_, owner))| owner.as_str() == plugin_id)
                .map(|(&h, (hook_id, _))| (h, hook_id.clone()))
                .collect();
            for (h, _) in &matching {
                index.remove(h);
            }
            matching
        };
        if handles_to_remove.is_empty() {
            return 0;
        }
        let mut removed = 0usize;
        let mut entries = self.entries.write().unwrap_or_else(|e| e.into_inner());
        for (_, hook_id) in &handles_to_remove {
            if let Some(list) = entries.get_mut(hook_id) {
                let before = list.len();
                list.retain(|cb| cb.plugin_id.as_str() != plugin_id);
                removed += before - list.len();
                if list.is_empty() {
                    entries.remove(hook_id);
                }
            }
        }
        if removed > 0 {
            self.total_hooks.fetch_sub(removed, Ordering::Relaxed);
        }
        removed
    }

    /// Dispatches typed hook `H` across all registered native and serialized callbacks in
    /// deterministic `(Phase, priority, seq)` order.
    ///
    /// No registry lock is held while callbacks execute, so callbacks may safely register or
    /// deregister hooks or trigger nested asset reads.
    pub fn dispatch<H: HookPoint>(&self, payload: &mut H::Payload) -> DispatchReport {
        if !self.has_any_hooks() {
            return DispatchReport::unchanged();
        }
        let snapshot: Vec<RegisteredCallback> = {
            let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
            match guard.get(H::ID) {
                Some(list) if !list.is_empty() => list.clone(),
                _ => return DispatchReport::unchanged(),
            }
        };

        let mut report = DispatchReport::default();
        for cb in snapshot {
            report.invoked += 1;
            let flow = match &cb.handler {
                CallbackHandler::Native {
                    payload_type,
                    func,
                    ..
                } => {
                    if *payload_type == TypeId::of::<H::Payload>() {
                        func(payload as &mut dyn Any)
                    } else {
                        report.errors.push(HookDispatchError {
                            hook_id: H::ID.to_owned(),
                            plugin_id: cb.plugin_id.clone(),
                            handle: cb.handle,
                            message: "native callback payload type mismatch".to_owned(),
                        });
                        HookFlow::Continue
                    }
                }
                CallbackHandler::Serialized(func) => match serde_json::to_vec(payload) {
                    Ok(json_in) => match func(&json_in) {
                        Ok(SerializedHookOutcome::Unchanged(flow)) => flow,
                        Ok(SerializedHookOutcome::Mutated { payload_json, flow }) => {
                            match serde_json::from_slice::<H::Payload>(&payload_json) {
                                Ok(updated) => {
                                    *payload = updated;
                                    flow
                                }
                                Err(err) => {
                                    report.errors.push(HookDispatchError {
                                        hook_id: H::ID.to_owned(),
                                        plugin_id: cb.plugin_id.clone(),
                                        handle: cb.handle,
                                        message: format!(
                                            "failed to deserialize mutated payload JSON: {err}"
                                        ),
                                    });
                                    HookFlow::Continue
                                }
                            }
                        }
                        Err(err) => {
                            report.errors.push(HookDispatchError {
                                hook_id: H::ID.to_owned(),
                                plugin_id: cb.plugin_id.clone(),
                                handle: cb.handle,
                                message: err,
                            });
                            HookFlow::Continue
                        }
                    },
                    Err(err) => {
                        report.errors.push(HookDispatchError {
                            hook_id: H::ID.to_owned(),
                            plugin_id: cb.plugin_id.clone(),
                            handle: cb.handle,
                            message: format!("failed to serialize hook payload: {err}"),
                        });
                        HookFlow::Continue
                    }
                },
            };

            if flow == HookFlow::Cancel {
                report.cancelled = true;
                break;
            }
        }
        report
    }

    /// Dispatches any hook by string ID using a UTF-8 JSON byte payload.
    ///
    /// Enables custom inter-mod hooks (such as `"mod:<namespace>.<event>"`) emitted by Rust or
    /// `wasmi` Wasm plugins without modifying engine code. Both serialized callbacks (Wasm /
    /// [`Self::register_serialized`] / [`Self::register_json`]) and typed native callbacks
    /// ([`Self::register`]) participate in deterministic `(Phase, priority, seq)` order.
    pub fn dispatch_serialized(
        &self,
        hook_id: &str,
        payload_json: &mut Vec<u8>,
    ) -> DispatchReport {
        self.dispatch_serialized_scoped(hook_id, payload_json, DispatchScope::All)
    }

    fn dispatch_serialized_scoped(
        &self,
        hook_id: &str,
        payload_json: &mut Vec<u8>,
        mut scope: DispatchScope<'_>,
    ) -> DispatchReport {
        if !self.has_any_hooks() {
            return DispatchReport::unchanged();
        }
        let snapshot: Vec<RegisteredCallback> = {
            let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
            let Some(list) = guard.get(hook_id) else {
                return DispatchReport::unchanged();
            };
            match &scope {
                DispatchScope::Only(handles) => list
                    .iter()
                    .filter(|cb| handles.contains(&cb.handle))
                    .cloned()
                    .collect(),
                _ => list.clone(),
            }
        };

        let mut report = DispatchReport::default();
        for cb in snapshot {
            report.invoked += 1;
            if let DispatchScope::Record(handles) = &mut scope {
                handles.push(cb.handle);
            }
            let outcome = match &cb.handler {
                CallbackHandler::Native {
                    serialized_bridge, ..
                } => serialized_bridge(payload_json),
                CallbackHandler::Serialized(func) => func(payload_json),
            };
            let flow = match outcome {
                Ok(SerializedHookOutcome::Unchanged(flow)) => flow,
                Ok(SerializedHookOutcome::Mutated {
                    payload_json: updated,
                    flow,
                }) => {
                    *payload_json = updated;
                    flow
                }
                Err(err) => {
                    report.errors.push(HookDispatchError {
                        hook_id: hook_id.to_owned(),
                        plugin_id: cb.plugin_id.clone(),
                        handle: cb.handle,
                        message: err,
                    });
                    HookFlow::Continue
                }
            };
            if flow == HookFlow::Cancel {
                report.cancelled = true;
                break;
            }
        }
        report
    }

    /// Convenience wrapper over [`Self::dispatch_serialized`] operating on a [`serde_json::Value`].
    pub fn dispatch_json(
        &self,
        hook_id: &str,
        payload: &mut serde_json::Value,
    ) -> DispatchReport {
        self.dispatch_json_scoped(hook_id, payload, DispatchScope::All)
    }

    /// Dispatch like [`Self::dispatch_json`] and record exactly the callbacks counted by
    /// [`DispatchReport::invoked`], including errors and the callback that cancels dispatch.
    pub fn dispatch_json_with_receipt(
        &self,
        hook_id: &str,
        payload: &mut serde_json::Value,
    ) -> (DispatchReport, HookReceipt) {
        let mut receipt = HookReceipt {
            registry: Arc::clone(&self.identity),
            hook_id: hook_id.to_owned(),
            handles: Vec::new(),
        };
        let report = self.dispatch_json_scoped(
            hook_id,
            payload,
            DispatchScope::Record(&mut receipt.handles),
        );
        (report, receipt)
    }

    /// Deliver a paired event on the original hook to registrations still present when
    /// dispatch takes its snapshot. A receipt from another registry has no recipients.
    /// Ordering, error isolation and cancellation follow [`Self::dispatch_json`].
    pub fn dispatch_json_to(
        &self,
        receipt: &HookReceipt,
        payload: &mut serde_json::Value,
    ) -> DispatchReport {
        if receipt.is_empty() || !Arc::ptr_eq(&self.identity, &receipt.registry) {
            return DispatchReport::unchanged();
        }
        self.dispatch_json_scoped(
            &receipt.hook_id,
            payload,
            DispatchScope::Only(&receipt.handles),
        )
    }

    fn dispatch_json_scoped(
        &self,
        hook_id: &str,
        payload: &mut serde_json::Value,
        scope: DispatchScope<'_>,
    ) -> DispatchReport {
        if !self.has_hooks(hook_id) {
            return DispatchReport::unchanged();
        }
        let mut bytes = match serde_json::to_vec(payload) {
            Ok(b) => b,
            Err(err) => {
                let mut report = DispatchReport::default();
                report.errors.push(HookDispatchError {
                    hook_id: hook_id.to_owned(),
                    plugin_id: PluginId::from("host"),
                    handle: HookHandle(0),
                    message: format!("failed to serialize JSON hook payload: {err}"),
                });
                return report;
            }
        };
        let mut report = self.dispatch_serialized_scoped(hook_id, &mut bytes, scope);
        if report.invoked > 0 {
            match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(updated) => *payload = updated,
                Err(err) => report.errors.push(HookDispatchError {
                    hook_id: hook_id.to_owned(),
                    plugin_id: PluginId::from("host"),
                    handle: HookHandle(0),
                    message: format!("failed to parse mutated JSON hook payload: {err}"),
                }),
            }
        }
        report
    }
}
