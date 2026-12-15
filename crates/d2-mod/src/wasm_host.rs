//! Sandboxed WebAssembly plugin runtime powered by `wasmi`.
//!
//! Uses a portable Core Wasm ABI that requires no JIT, enforces strict fuel budgets per call so
//! runaway guest loops can never hang the game, and bounds guest linear memory via
//! [`wasmi::StoreLimits`].
//!
//! ## Core Wasm ABI
//!
//! ### Host imports (module `"d2r_host"`)
//! - `register_hook(hook_name_ptr: i32, hook_name_len: i32, phase: i32, priority: i32, callback_id: u32) -> i64`
//!   Returns a positive [`HookHandle`] ID on success, or a negative error code (`-1` invalid memory/UTF-8,
//!   `-2` invalid phase, `-3` runtime unavailable).
//! - `deregister_hook(handle_id: i64) -> i32`
//!   Returns `1` if removed, `0` if not found or not owned by this plugin.
//! - `log(level: i32, ptr: i32, len: i32)`
//!   Logs a UTF-8 message (`0=Error, 1=Warn, 2=Info, 3=Debug`).
//! - `read_asset(path_ptr: i32, path_len: i32, out_ptr: i32, out_cap: i32) -> i32`
//!   If `out_cap == 0`, returns the asset byte length without copying. Otherwise copies up to
//!   `out_cap` bytes into `out_ptr` and returns bytes written (or negative error code).
//! - `dispatch_hook(name_ptr: i32, name_len: i32, payload_ptr: i32, payload_len: i32, out_ptr: i32, out_cap: i32) -> i32`
//!   Emits a custom inter-mod hook (`"mod:<namespace>.<event>"`) with a UTF-8 JSON payload.
//!   If `out_cap == 0`, returns the mutated payload length without copying. Otherwise writes the
//!   mutated JSON bytes into `out_ptr` and returns the byte count (or negative error code:
//!   `-1` invalid memory/UTF-8, `-2` output buffer too small, `-3` memory write failed,
//!   `-4` hook name is not a valid custom `"mod:<namespace>.<event>"` ID, `-5` recursion depth exceeded).
//! - `send_mod_message(target_kind: i32, target_id: u32, channel_id: u32, payload_ptr: i32, payload_len: i32) -> i32`
//!   Sends an outbound `0xEC` mod-channel message. `target_kind`: `0` = single player (`target_id`),
//!   `1` = broadcast, `2` = server. Passing `channel_id == 0` uses this mod's dynamically assigned
//!   channel ID. Returns `0` on success or negative error code (`-1` invalid memory/length,
//!   `-2` invalid target/channel, `-3` no network sender configured, `-4` send failed).
//! - `get_mod_channel_id() -> i32`
//!   Returns this mod's dynamically assigned session channel ID (`1..=65535`), or `0` if unassigned.
//!
//! ### Guest exports
//! - `memory` (linear memory)
//! - `d2r_mod_alloc(len: i32) -> i32` (allocates `len` bytes in guest linear memory)
//! - `d2r_mod_dealloc(ptr: i32, len: i32)` (optional; called to release host-allocated buffers)
//! - `d2r_mod_init()` (called once when the mod is enabled; typically calls `register_hook`)
//! - `d2r_mod_shutdown()` (optional; called before hooks are deregistered on disable)
//! - `d2r_mod_invoke(callback_id: u32, payload_ptr: i32, payload_len: i32) -> i64`
//!   Return value encoding:
//!   - `0`: payload unchanged, `HookFlow::Continue`
//!   - `-1`: payload unchanged, `HookFlow::Cancel`
//!   - `< -1`: guest error code
//!   - `> 0`: packed `((out_ptr as u64) << 32) | ((cancel_bit << 31) | (out_len & 0x7FFF_FFFF))`
//! - `d2r_mod_on_net_message(sender_id: u32, channel_id: u32, payload_ptr: i32, payload_len: i32) -> i32`
//!   (optional; called when a `0xEC` mod-channel message arrives for this mod; return `>= 0` on
//!   success or negative error code on failure)

use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use wasmi::{
    Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TrapCode, TypedFunc,
};

use crate::hooks::{
    is_custom_hook_id, HookFlow, HookHandle, HookRegistry, Phase, PluginId, SerializedHookOutcome,
};
use crate::net::{ModNetSender, ModNetTarget, MAX_MOD_MESSAGE_PAYLOAD};
use crate::plugin::{AssetReader, LogLevel, ModContext, ModLogger, ModPlugin, PluginMetadata};
use crate::{ModError, ModResult};

const MAX_CUSTOM_DISPATCH_DEPTH: u32 = 8;

thread_local! {
    static CUSTOM_DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct DispatchDepthGuard;

impl DispatchDepthGuard {
    fn enter() -> Option<Self> {
        CUSTOM_DISPATCH_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_CUSTOM_DISPATCH_DEPTH {
                None
            } else {
                depth.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for DispatchDepthGuard {
    fn drop(&mut self) {
        CUSTOM_DISPATCH_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Execution limits enforced on every `wasmi` guest mod instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WasmLimits {
    /// Fuel budget granted to `d2r_mod_init()`.
    pub init_fuel: u64,
    /// Fuel budget granted to each `d2r_mod_invoke(...)` callback execution.
    pub fuel_per_call: u64,
    /// Fuel budget granted to `d2r_mod_shutdown()` and `d2r_mod_dealloc(...)` cleanup.
    pub cleanup_fuel: u64,
    /// Maximum linear memory bytes a guest instance may grow to.
    pub max_memory_bytes: usize,
    /// Maximum elements in a Wasm function table.
    pub max_table_elements: usize,
}

impl Default for WasmLimits {
    fn default() -> Self {
        Self {
            init_fuel: 10_000_000,
            fuel_per_call: 5_000_000,
            cleanup_fuel: 250_000,
            max_memory_bytes: 16 * 1024 * 1024,
            max_table_elements: 10_000,
        }
    }
}

struct WasmHostState {
    plugin_id: PluginId,
    hooks: Arc<HookRegistry>,
    asset_reader: Option<Arc<dyn AssetReader>>,
    net_sender: Option<Arc<dyn ModNetSender>>,
    logger: Arc<dyn ModLogger>,
    limits: StoreLimits,
    runtime_weak: Weak<Mutex<WasmRuntime>>,
}

struct WasmRuntime {
    plugin_id: PluginId,
    limits: WasmLimits,
    store: Store<WasmHostState>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    dealloc: Option<TypedFunc<(i32, i32), ()>>,
    shutdown: Option<TypedFunc<(), ()>>,
    invoke: Option<TypedFunc<(u32, i32, i32), i64>>,
    on_net_message: Option<TypedFunc<(u32, u32, i32, i32), i32>>,
}

impl WasmRuntime {
    fn invoke_callback(
        &mut self,
        callback_id: u32,
        payload_json: &[u8],
    ) -> Result<SerializedHookOutcome, String> {
        let Some(invoke) = self.invoke else {
            return Err(format!(
                "wasm mod '{}' registered a hook but does not export 'd2r_mod_invoke'",
                self.plugin_id
            ));
        };
        let payload_len = i32::try_from(payload_json.len())
            .map_err(|_| "hook payload exceeds i32::MAX bytes".to_owned())?;
        if payload_json.len() > self.limits.max_memory_bytes {
            return Err(format!(
                "hook payload ({} bytes) exceeds wasm mod '{}' memory limit ({} bytes)",
                payload_json.len(),
                self.plugin_id,
                self.limits.max_memory_bytes
            ));
        }

        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|e| format!("failed to set wasm fuel: {e}"))?;

        let in_ptr = self
            .alloc
            .call(&mut self.store, payload_len)
            .map_err(|e| self.format_wasm_error("d2r_mod_alloc", e))?;
        if in_ptr < 0 {
            return Err(format!(
                "wasm mod '{}' d2r_mod_alloc returned negative pointer {in_ptr}",
                self.plugin_id
            ));
        }
        if payload_len > 0 {
            self.memory
                .write(&mut self.store, in_ptr as usize, payload_json)
                .map_err(|e| format!("failed to write payload into wasm memory: {e}"))?;
        }

        let call_res = invoke.call(&mut self.store, (callback_id, in_ptr, payload_len));

        if let Some(dealloc) = self.dealloc {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (in_ptr, payload_len));
        }

        let ret = call_res.map_err(|e| self.format_wasm_error("d2r_mod_invoke", e))?;

        if ret == 0 {
            return Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue));
        }
        if ret == -1 {
            return Ok(SerializedHookOutcome::Unchanged(HookFlow::Cancel));
        }
        if ret < -1 {
            return Err(format!(
                "wasm mod '{}' callback {callback_id} returned error code {ret}",
                self.plugin_id
            ));
        }

        let raw = ret as u64;
        let out_ptr = (raw >> 32) as usize;
        let len_and_flag = (raw & 0xFFFF_FFFF) as u32;
        let cancel = (len_and_flag & 0x8000_0000) != 0;
        let out_len = (len_and_flag & 0x7FFF_FFFF) as usize;
        if out_len > self.limits.max_memory_bytes {
            return Err(format!(
                "wasm mod '{}' returned oversized payload ({out_len} bytes)",
                self.plugin_id
            ));
        }

        let mut out_buf = vec![0u8; out_len];
        if out_len > 0 {
            self.memory
                .read(&self.store, out_ptr, &mut out_buf)
                .map_err(|e| format!("failed to read return payload from wasm memory: {e}"))?;
        }

        if let Some(dealloc) = self.dealloc {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (out_ptr as i32, out_len as i32));
        }

        let flow = if cancel {
            HookFlow::Cancel
        } else {
            HookFlow::Continue
        };
        Ok(SerializedHookOutcome::Mutated {
            payload_json: out_buf,
            flow,
        })
    }

    fn invoke_net_message(
        &mut self,
        sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        let Some(on_net_message) = self.on_net_message else {
            return Ok(());
        };
        if payload.len() > MAX_MOD_MESSAGE_PAYLOAD || payload.len() > self.limits.max_memory_bytes {
            return Err(ModError::Wasm(format!(
                "net message payload ({} bytes) exceeds limit for wasm mod '{}'",
                payload.len(),
                self.plugin_id
            )));
        }
        let payload_len = i32::try_from(payload.len())
            .map_err(|_| ModError::Wasm("net message payload exceeds i32::MAX".to_owned()))?;
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|e| ModError::Wasm(format!("failed to set wasm fuel: {e}")))?;

        let in_ptr = if payload_len > 0 {
            let ptr = self
                .alloc
                .call(&mut self.store, payload_len)
                .map_err(|e| ModError::Wasm(self.format_wasm_error("d2r_mod_alloc", e)))?;
            if ptr < 0 {
                return Err(ModError::Wasm(format!(
                    "wasm mod '{}' d2r_mod_alloc returned negative pointer {ptr}",
                    self.plugin_id
                )));
            }
            self.memory
                .write(&mut self.store, ptr as usize, payload)
                .map_err(|e| ModError::Wasm(format!("failed to write net payload into wasm memory: {e}")))?;
            ptr
        } else {
            0
        };

        let call_res =
            on_net_message.call(&mut self.store, (sender_id, u32::from(channel_id), in_ptr, payload_len));

        if payload_len > 0
            && let Some(dealloc) = self.dealloc
        {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (in_ptr, payload_len));
        }

        let ret = call_res.map_err(|e| {
            if is_out_of_fuel(&e) {
                ModError::FuelExhausted {
                    mod_id: self.plugin_id.as_str().to_owned(),
                    budget: self.limits.fuel_per_call,
                }
            } else {
                ModError::Wasm(self.format_wasm_error("d2r_mod_on_net_message", e))
            }
        })?;
        if ret < 0 {
            return Err(ModError::Wasm(format!(
                "wasm mod '{}' d2r_mod_on_net_message returned error code {ret}",
                self.plugin_id
            )));
        }
        Ok(())
    }

    fn format_wasm_error(&self, fn_name: &str, err: wasmi::Error) -> String {
        if is_out_of_fuel(&err) {
            ModError::FuelExhausted {
                mod_id: self.plugin_id.as_str().to_owned(),
                budget: self.limits.fuel_per_call,
            }
            .to_string()
        } else {
            format!("wasm mod '{}' {fn_name} trapped: {err}", self.plugin_id)
        }
    }
}

fn is_out_of_fuel(err: &wasmi::Error) -> bool {
    if matches!(err.as_trap_code(), Some(TrapCode::OutOfFuel)) {
        return true;
    }
    err.to_string().to_ascii_lowercase().contains("fuel")
}

fn read_guest_bytes(
    caller: &Caller<'_, WasmHostState>,
    ptr: i32,
    len: i32,
    max_len: usize,
) -> Option<Vec<u8>> {
    if ptr < 0 || len < 0 || (len as usize) > max_len {
        return None;
    }
    let memory = caller.get_export("memory").and_then(Extern::into_memory)?;
    let mut buf = vec![0u8; len as usize];
    if len > 0 {
        memory.read(caller, ptr as usize, &mut buf).ok()?;
    }
    Some(buf)
}

fn build_engine() -> Engine {
    let mut cfg = Config::default();
    cfg.consume_fuel(true);
    Engine::new(&cfg)
}

/// A sandboxed Core WebAssembly mod executed via `wasmi` and implementing [`ModPlugin`].
pub struct WasmPlugin {
    metadata: PluginMetadata,
    wasm_bytes: Vec<u8>,
    limits: WasmLimits,
    runtime: Option<Arc<Mutex<WasmRuntime>>>,
}

impl WasmPlugin {
    /// Creates a Wasm plugin from raw `.wasm` module bytes.
    pub fn from_bytes(metadata: PluginMetadata, wasm_bytes: Vec<u8>, limits: WasmLimits) -> Self {
        Self {
            metadata,
            wasm_bytes,
            limits,
            runtime: None,
        }
    }

    /// Loads a Wasm plugin from a `.wasm` file on disk.
    pub fn from_file(
        metadata: PluginMetadata,
        wasm_path: &Path,
        limits: WasmLimits,
    ) -> ModResult<Self> {
        let bytes = std::fs::read(wasm_path)?;
        Ok(Self::from_bytes(metadata, bytes, limits))
    }

    /// Returns the configured fuel and memory limits.
    pub fn limits(&self) -> WasmLimits {
        self.limits
    }
}

impl ModPlugin for WasmPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.metadata.clone()
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        let engine = build_engine();
        let module = Module::new(&engine, &self.wasm_bytes)
            .map_err(|e| ModError::Wasm(format!("module validation/compile failed: {e}")))?;

        let store_limits = StoreLimitsBuilder::new()
            .memory_size(self.limits.max_memory_bytes)
            .table_elements(self.limits.max_table_elements)
            .instances(1)
            .memories(1)
            .tables(4)
            .build();

        let state = WasmHostState {
            plugin_id: ctx.plugin_id().clone(),
            hooks: Arc::clone(ctx.hooks()),
            asset_reader: ctx.asset_reader().cloned(),
            net_sender: ctx.net_sender().cloned(),
            logger: Arc::clone(ctx.logger()),
            limits: store_limits,
            runtime_weak: Weak::new(),
        };

        let mut store = Store::new(&engine, state);
        store.limiter(|s| &mut s.limits);
        store
            .set_fuel(self.limits.init_fuel)
            .map_err(|e| ModError::Wasm(format!("failed to set init fuel: {e}")))?;

        let mut linker = <Linker<WasmHostState>>::new(&engine);

        // Hostcall: register_hook(hook_name_ptr, hook_name_len, phase, priority, callback_id) -> i64
        linker
            .func_wrap(
                "d2r_host",
                "register_hook",
                |caller: Caller<'_, WasmHostState>,
                 name_ptr: i32,
                 name_len: i32,
                 phase_raw: i32,
                 priority: i32,
                 callback_id: u32|
                 -> i64 {
                    let Some(name_bytes) = read_guest_bytes(&caller, name_ptr, name_len, 256)
                    else {
                        return -1;
                    };
                    let Ok(hook_name) = String::from_utf8(name_bytes) else {
                        return -1;
                    };
                    let Some(phase) = Phase::from_abi(phase_raw) else {
                        return -2;
                    };
                    let data = caller.data();
                    let weak = data.runtime_weak.clone();
                    let plugin_id = data.plugin_id.clone();
                    let hooks = Arc::clone(&data.hooks);

                    let handle = hooks.register_serialized(
                        hook_name,
                        plugin_id,
                        phase,
                        priority,
                        move |payload_json| {
                            let Some(rt_arc) = weak.upgrade() else {
                                return Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue));
                            };
                            let mut rt = match rt_arc.try_lock() {
                                Ok(guard) => guard,
                                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                                Err(std::sync::TryLockError::WouldBlock) => {
                                    return Err("re-entrant wasm callback invocation rejected".to_owned());
                                }
                            };
                            rt.invoke_callback(callback_id, payload_json)
                        },
                    );
                    handle.raw() as i64
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (register_hook): {e}")))?;

        // Hostcall: deregister_hook(handle_id) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "deregister_hook",
                |caller: Caller<'_, WasmHostState>, handle_raw: i64| -> i32 {
                    if handle_raw <= 0 {
                        return 0;
                    }
                    let Some(handle) = HookHandle::from_raw(handle_raw as u64) else {
                        return 0;
                    };
                    let data = caller.data();
                    if data
                        .hooks
                        .deregister_for_plugin(data.plugin_id.as_str(), handle)
                    {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (deregister_hook): {e}")))?;

        // Hostcall: log(level, ptr, len)
        linker
            .func_wrap(
                "d2r_host",
                "log",
                |caller: Caller<'_, WasmHostState>, level: i32, ptr: i32, len: i32| {
                    if let Some(bytes) = read_guest_bytes(&caller, ptr, len, 8192) {
                        if let Ok(msg) = String::from_utf8(bytes) {
                            let data = caller.data();
                            data.logger
                                .log(data.plugin_id.as_str(), LogLevel::from_abi(level), &msg);
                        }
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (log): {e}")))?;

        // Hostcall: read_asset(path_ptr, path_len, out_ptr, out_cap) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "read_asset",
                |mut caller: Caller<'_, WasmHostState>,
                 path_ptr: i32,
                 path_len: i32,
                 out_ptr: i32,
                 out_cap: i32|
                 -> i32 {
                    let Some(path_bytes) = read_guest_bytes(&caller, path_ptr, path_len, 1024)
                    else {
                        return -3;
                    };
                    let Ok(virtual_path) = String::from_utf8(path_bytes) else {
                        return -3;
                    };
                    let Some(reader) = caller.data().asset_reader.clone() else {
                        return -1;
                    };
                    let Ok(asset_bytes) = reader.read_asset(&virtual_path) else {
                        return -1;
                    };
                    let Ok(len_i32) = i32::try_from(asset_bytes.len()) else {
                        return -2;
                    };
                    if out_cap == 0 {
                        return len_i32;
                    }
                    if out_ptr < 0 || out_cap < len_i32 {
                        return -2;
                    }
                    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory)
                    else {
                        return -3;
                    };
                    if memory
                        .write(&mut caller, out_ptr as usize, &asset_bytes)
                        .is_err()
                    {
                        return -3;
                    }
                    len_i32
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (read_asset): {e}")))?;

        // Hostcall: dispatch_hook(name_ptr, name_len, payload_ptr, payload_len, out_ptr, out_cap) -> i32
        let max_payload_bytes = self.limits.max_memory_bytes;
        linker
            .func_wrap(
                "d2r_host",
                "dispatch_hook",
                move |mut caller: Caller<'_, WasmHostState>,
                      name_ptr: i32,
                      name_len: i32,
                      payload_ptr: i32,
                      payload_len: i32,
                      out_ptr: i32,
                      out_cap: i32|
                      -> i32 {
                    let Some(name_bytes) = read_guest_bytes(&caller, name_ptr, name_len, 256)
                    else {
                        return -1;
                    };
                    let Ok(hook_name) = String::from_utf8(name_bytes) else {
                        return -1;
                    };
                    if !is_custom_hook_id(&hook_name) {
                        return -4;
                    }
                    let Some(mut payload_bytes) =
                        read_guest_bytes(&caller, payload_ptr, payload_len, max_payload_bytes)
                    else {
                        return -1;
                    };
                    let Some(_depth_guard) = DispatchDepthGuard::enter() else {
                        return -5;
                    };
                    let hooks = Arc::clone(&caller.data().hooks);
                    hooks.dispatch_serialized(&hook_name, &mut payload_bytes);
                    let Ok(len_i32) = i32::try_from(payload_bytes.len()) else {
                        return -2;
                    };
                    if out_cap == 0 {
                        return len_i32;
                    }
                    if out_ptr < 0 || out_cap < len_i32 {
                        return -2;
                    }
                    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory)
                    else {
                        return -3;
                    };
                    if !payload_bytes.is_empty()
                        && memory
                            .write(&mut caller, out_ptr as usize, &payload_bytes)
                            .is_err()
                    {
                        return -3;
                    }
                    len_i32
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (dispatch_hook): {e}")))?;

        // Hostcall: send_mod_message(target_kind, target_id, channel_id, payload_ptr, payload_len) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "send_mod_message",
                |caller: Caller<'_, WasmHostState>,
                 target_kind: i32,
                 target_id: u32,
                 channel_id: u32,
                 payload_ptr: i32,
                 payload_len: i32|
                 -> i32 {
                    let Some(target) = ModNetTarget::from_wasm_abi(target_kind, target_id) else {
                        return -2;
                    };
                    let Some(payload) =
                        read_guest_bytes(&caller, payload_ptr, payload_len, MAX_MOD_MESSAGE_PAYLOAD)
                    else {
                        return -1;
                    };
                    let data = caller.data();
                    let Some(sender) = data.net_sender.as_ref() else {
                        return -3;
                    };
                    let resolved_channel = if channel_id == 0 {
                        let Some(ch) = sender.channel_for_mod(data.plugin_id.as_str()) else {
                            return -2;
                        };
                        ch
                    } else if let Ok(ch) = u16::try_from(channel_id) {
                        ch
                    } else {
                        return -2;
                    };
                    match sender.send_mod_message(target, resolved_channel, &payload) {
                        Ok(()) => 0,
                        Err(_) => -4,
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (send_mod_message): {e}")))?;

        // Hostcall: get_mod_channel_id() -> i32
        linker
            .func_wrap(
                "d2r_host",
                "get_mod_channel_id",
                |caller: Caller<'_, WasmHostState>| -> i32 {
                    let data = caller.data();
                    data.net_sender
                        .as_ref()
                        .and_then(|sender| sender.channel_for_mod(data.plugin_id.as_str()))
                        .map_or(0, i32::from)
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (get_mod_channel_id): {e}")))?;

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| {
                if is_out_of_fuel(&e) {
                    ModError::FuelExhausted {
                        mod_id: ctx.plugin_id().as_str().to_owned(),
                        budget: self.limits.init_fuel,
                    }
                } else {
                    ModError::Wasm(format!("instantiation failed: {e}"))
                }
            })?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| ModError::Wasm("guest module must export linear 'memory'".to_owned()))?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "d2r_mod_alloc")
            .map_err(|e| ModError::Wasm(format!("missing/invalid export 'd2r_mod_alloc': {e}")))?;
        let dealloc = instance
            .get_typed_func::<(i32, i32), ()>(&store, "d2r_mod_dealloc")
            .ok();
        let init = instance
            .get_typed_func::<(), ()>(&store, "d2r_mod_init")
            .map_err(|e| ModError::Wasm(format!("missing/invalid export 'd2r_mod_init': {e}")))?;
        let shutdown = instance
            .get_typed_func::<(), ()>(&store, "d2r_mod_shutdown")
            .ok();
        let invoke = instance
            .get_typed_func::<(u32, i32, i32), i64>(&store, "d2r_mod_invoke")
            .ok();
        let on_net_message = instance
            .get_typed_func::<(u32, u32, i32, i32), i32>(&store, "d2r_mod_on_net_message")
            .ok();

        let runtime = Arc::new(Mutex::new(WasmRuntime {
            plugin_id: ctx.plugin_id().clone(),
            limits: self.limits,
            store,
            memory,
            alloc,
            dealloc,
            shutdown,
            invoke,
            on_net_message,
        }));

        {
            let mut rt = runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.store.data_mut().runtime_weak = Arc::downgrade(&runtime);
            rt.store
                .set_fuel(self.limits.init_fuel)
                .map_err(|e| ModError::Wasm(format!("failed to set init fuel: {e}")))?;
            if let Err(err) = init.call(&mut rt.store, ()) {
                drop(rt);
                // Clean up any partial hook registrations made before the trap.
                ctx.hooks().deregister_plugin(ctx.plugin_id().as_str());
                return Err(if is_out_of_fuel(&err) {
                    ModError::FuelExhausted {
                        mod_id: ctx.plugin_id().as_str().to_owned(),
                        budget: self.limits.init_fuel,
                    }
                } else {
                    ModError::Wasm(format!("d2r_mod_init trapped: {err}"))
                });
            }
        }

        self.runtime = Some(runtime);
        Ok(())
    }

    fn on_disable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        if let Some(rt_arc) = self.runtime.take() {
            let mut rt = rt_arc.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(shutdown) = rt.shutdown {
                let cleanup_fuel = rt.limits.cleanup_fuel;
                let _ = rt.store.set_fuel(cleanup_fuel);
                let _ = shutdown.call(&mut rt.store, ());
            }
        }
        ctx.hooks().deregister_plugin(ctx.plugin_id().as_str());
        Ok(())
    }

    fn on_net_message(
        &mut self,
        ctx: &mut ModContext,
        sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> ModResult<()> {
        let Some(rt_arc) = self.runtime.as_ref() else {
            return Ok(());
        };
        let mut rt = rt_arc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sender) = ctx.net_sender() {
            rt.store.data_mut().net_sender = Some(Arc::clone(sender));
        }
        rt.invoke_net_message(sender_id, channel_id, payload)
    }
}
