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
//! - `subscribe_packet(dir: i32, opcode: u32) -> i32`
//!   Dynamically subscribes this Wasm mod to decoded D2GS packets for `(dir [0=C2S, 1=S2C], opcode)`
//!   during `d2r_mod_init`. Returns `0` on success or `-1` on invalid arguments.
//! - `set_packet_output(ptr: i32, len: i32) -> i32`
//!   Provides mutated canonical binary packet bytes (`[abi_ver=1][dir][opcode][payload...]`)
//!   during `d2r_mod_on_packet` before returning `2` (`Modify`).
//! - `send_packet(target_kind: i32, target_id: u32, opcode: u32, bin_ptr: i32, bin_len: i32) -> i32`
//!   Injects a canonical binary D2GS packet encoded back to wire bytes via `d2-gs`. Returns `0` on
//!   success or negative error.
//! - `query_monsters_and_corpses(out_ptr: i32, out_cap: i32) -> i32`
//!   Returns the byte length (when `out_cap == 0`) or writes the canonical binary world-unit list
//!   (`[abi_ver=1][count: u16 LE]` + `count` Ã— 24-byte LE [`crate::WorldUnitSnapshot`] records)
//!   into `out_ptr`.
//! - `world_command(player_id: u32, request_id: u32, ptr: i32, len: i32) -> i32`
//!   During `d2r_mod_on_net_message`, queue one command for the sender. Requires the local
//!   `world.command` permission, host approval and a `d2r_mod_on_world_reply` export.
//!   Returns `0` on acceptance, `-1` for invalid memory or length (1–16,380 bytes),
//!   `-3` for a second request or `-5` if denied. A failed callback discards the request.
//! - `set_corpse_airborne(unit_id: u32, airborne: i32) -> i32`
//!   Sets (`!= 0`) or clears (`0`) the authoritative airborne state on a dead monster corpse.
//! - `land_corpse(unit_id: u32, target_x: i32, target_y: i32) -> i64`
//!   Snaps `(target_x, target_y)` to the nearest walkable tile, updates the corpse's authoritative
//!   position, clears `airborne`, and returns `((x as u32 as i64) << 32) | (y as u32 as i64)` (or `< 0` on error).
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
//! - `d2r_mod_on_world_reply(player_id: u32, request_id: u32, ptr: i32, len: i32) -> i32`
//!   Receives the result after the inbound callback returns. The IDs match the queued request.
//!   Return a nonnegative value on success. A reply cannot queue another command.
//! - `d2r_mod_on_packet(dir: i32, opcode: u32, peer_id: u32, bin_ptr: i32, bin_len: i32) -> i32`
//!   (optional; called on-demand for subscribed opcodes with canonical binary packet bytes;
//!   returns `0` Allow, `1` Block, `2` Modify)

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use wasmi::{
    Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TrapCode, TypedFunc,
};

use crate::binary;
use crate::hooks::{
    is_custom_hook_id, HookFlow, HookHandle, HookRegistry, Phase, PluginId, SerializedHookOutcome,
};
use crate::net::{
    AtomicOpcodeMask, ModNetSender, ModNetTarget, ModWorldBridge, OpcodeMask, PacketDirection,
    PacketVerdict, MAX_MOD_MESSAGE_PAYLOAD, MAX_MOD_PACKET_BIN,
};
use crate::plugin::{AssetReader, LogLevel, ModContext, ModLogger, ModPlugin, PluginMetadata};
use crate::{ModError, ModResult};

const MAX_CUSTOM_DISPATCH_DEPTH: u32 = 8;
const REENTRANT_WASM_ERR: &str = "re-entrant wasm callback invocation rejected";
const NESTED_CONTENDED_WASM_ERR: &str = "nested cross-plugin wasm callback lock contended";

thread_local! {
    static CUSTOM_DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
    static ACTIVE_WASM_RUNTIMES: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

struct ActiveRuntimeGuard {
    rt_ptr: usize,
}

impl ActiveRuntimeGuard {
    fn push(rt_ptr: usize) -> Self {
        let _ = ACTIVE_WASM_RUNTIMES.try_with(|active| active.borrow_mut().push(rt_ptr));
        Self { rt_ptr }
    }
}

impl Drop for ActiveRuntimeGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_WASM_RUNTIMES.try_with(|active| {
            let mut stack = active.borrow_mut();
            if let Some(pos) = stack.iter().rposition(|&ptr| ptr == self.rt_ptr) {
                stack.remove(pos);
            }
        });
    }
}

struct LockedWasmRuntime<'a> {
    // Drop active marker before unlocking the mutex for strict LIFO cleanup.
    _active: ActiveRuntimeGuard,
    guard: MutexGuard<'a, WasmRuntime>,
}

impl Deref for LockedWasmRuntime<'_> {
    type Target = WasmRuntime;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for LockedWasmRuntime<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

fn lock_wasm_runtime(
    rt_arc: &Arc<Mutex<WasmRuntime>>,
) -> Result<LockedWasmRuntime<'_>, String> {
    let rt_ptr = Arc::as_ptr(rt_arc) as usize;
    let (reentrant, use_try_lock) = ACTIVE_WASM_RUNTIMES
        .try_with(|active| {
            let stack = active.borrow();
            (stack.contains(&rt_ptr), !stack.is_empty())
        })
        .unwrap_or((false, true));
    if reentrant {
        return Err(REENTRANT_WASM_ERR.to_owned());
    }
    let guard = if use_try_lock {
        match rt_arc.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(NESTED_CONTENDED_WASM_ERR.to_owned());
            }
        }
    } else {
        rt_arc.lock().unwrap_or_else(|e| e.into_inner())
    };
    let active = ActiveRuntimeGuard::push(rt_ptr);
    Ok(LockedWasmRuntime {
        _active: active,
        guard,
    })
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

impl WasmLimits {
    pub const fn with_init_fuel(mut self, init_fuel: u64) -> Self {
        self.init_fuel = init_fuel;
        self
    }

    pub const fn with_fuel_per_call(mut self, fuel_per_call: u64) -> Self {
        self.fuel_per_call = fuel_per_call;
        self
    }

    pub const fn with_cleanup_fuel(mut self, cleanup_fuel: u64) -> Self {
        self.cleanup_fuel = cleanup_fuel;
        self
    }

    pub const fn with_max_memory_bytes(mut self, max_memory_bytes: usize) -> Self {
        self.max_memory_bytes = max_memory_bytes;
        self
    }
}

struct WasmHostState {
    command_sender: Option<u32>,
    command: Option<(u32, Vec<u8>)>,
    plugin_id: PluginId,
    hooks: Arc<HookRegistry>,
    asset_reader: Option<Arc<dyn AssetReader>>,
    net_sender: Option<Arc<dyn ModNetSender>>,
    world_bridge: Option<Arc<dyn ModWorldBridge>>,
    c2s_mask: OpcodeMask,
    s2c_mask: OpcodeMask,
    c2s_atomic: Arc<AtomicOpcodeMask>,
    s2c_atomic: Arc<AtomicOpcodeMask>,
    packet_output: Option<Vec<u8>>,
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
    on_world_reply: Option<TypedFunc<(u32, u32, i32, i32), i32>>,
    on_net_message: Option<TypedFunc<(u32, u32, i32, i32), i32>>,
    on_packet: Option<TypedFunc<(i32, u32, u32, i32, i32), i32>>,
    // Includes failed initialization, guest traps and normal shutdown. Queued calls must skip all three.
    retired: bool,
}

impl WasmRuntime {
    /// Retires the instance after a guest trap and removes its hooks.
    ///
    /// A trap leaves the guest mid-function: the shadow stack pointer is never restored and locks held by the guest
    /// stay held, so the next call fails with a misleading out-of-bounds trap or `unreachable`.
    fn stop_after_trap(&mut self) {
        self.retired = true;
        self.store.data().hooks.deregister_plugin(self.plugin_id.as_str());
    }

    fn release_buffer(&mut self, ptr: i32, len: i32) -> Result<(), String> {
        if let Some(dealloc) = self.dealloc {
            self.store.set_fuel(self.limits.cleanup_fuel).map_err(|e| e.to_string())?;
            if let Err(e) = dealloc.call(&mut self.store, (ptr, len)) {
                return Err(self.trapped("d2r_mod_dealloc", e));
            }
        }
        Ok(())
    }

    fn invoke_callback(
        &mut self,
        callback_id: u32,
        payload_json: &[u8],
    ) -> Result<SerializedHookOutcome, String> {
        if self.retired {
            return Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue));
        }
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

        let in_ptr = match self.alloc.call(&mut self.store, payload_len) {
            Ok(ptr) => ptr,
            Err(e) => return Err(self.trapped("d2r_mod_alloc", e)),
        };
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
        let ret = match call_res {
            Ok(ret) => ret,
            Err(e) => return Err(self.trapped("d2r_mod_invoke", e)),
        };

        self.release_buffer(in_ptr, payload_len)?;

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

        self.release_buffer(out_ptr as i32, out_len as i32)?;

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

    fn invoke_message(
        &mut self,
        sender_id: u32,
        key: u32,
        payload: &[u8],
        reply: bool,
        allow: bool,
    ) -> ModResult<()> {
        if self.retired {
            return Ok(());
        }
        let (callback, name) = if reply {
            (self.on_world_reply, "d2r_mod_on_world_reply")
        } else {
            (self.on_net_message, "d2r_mod_on_net_message")
        };
        let Some(callback) = callback else {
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
            let ptr = match self.alloc.call(&mut self.store, payload_len) {
                Ok(ptr) => ptr,
                Err(e) => return Err(self.trapped_error("d2r_mod_alloc", e)),
            };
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

        self.store.data_mut().command_sender =
            (allow && !reply && self.on_world_reply.is_some()).then_some(sender_id);
        let call_res = callback.call(&mut self.store, (sender_id, key, in_ptr, payload_len));
        self.store.data_mut().command_sender = None;
        let ret = match call_res {
            Ok(ret) => ret,
            Err(e) => return Err(self.trapped_error(name, e)),
        };

        if payload_len > 0 {
            self.release_buffer(in_ptr, payload_len).map_err(ModError::Wasm)?;
        }
        if ret < 0 {
            return Err(ModError::Wasm(format!(
                "wasm mod '{}' {name} returned error code {ret}",
                self.plugin_id
            )));
        }
        Ok(())
    }

    fn invoke_on_packet(
        &mut self,
        dir: PacketDirection,
        peer_id: u32,
        opcode: u8,
        packet_bin: &mut Vec<u8>,
    ) -> ModResult<PacketVerdict> {
        if self.retired {
            return Ok(PacketVerdict::Allow);
        }
        let Some(on_packet) = self.on_packet else {
            return Ok(PacketVerdict::Allow);
        };
        if packet_bin.len() > MAX_MOD_PACKET_BIN || packet_bin.len() > self.limits.max_memory_bytes
        {
            return Err(ModError::Wasm(format!(
                "packet binary ({} bytes) exceeds limit for wasm mod '{}'",
                packet_bin.len(),
                self.plugin_id
            )));
        }
        let bin_len = i32::try_from(packet_bin.len())
            .map_err(|_| ModError::Wasm("packet binary exceeds i32::MAX".to_owned()))?;
        self.store.data_mut().packet_output = None;
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|e| ModError::Wasm(format!("failed to set wasm fuel: {e}")))?;

        let in_ptr = if bin_len > 0 {
            let ptr = match self.alloc.call(&mut self.store, bin_len) {
                Ok(ptr) => ptr,
                Err(e) => return Err(self.trapped_error("d2r_mod_alloc", e)),
            };
            if ptr < 0 {
                return Err(ModError::Wasm(format!(
                    "wasm mod '{}' d2r_mod_alloc returned negative pointer {ptr}",
                    self.plugin_id
                )));
            }
            self.memory
                .write(&mut self.store, ptr as usize, packet_bin)
                .map_err(|e| ModError::Wasm(format!("failed to write packet binary into wasm memory: {e}")))?;
            ptr
        } else {
            0
        };

        let call_res = on_packet.call(
            &mut self.store,
            (dir as i32, u32::from(opcode), peer_id, in_ptr, bin_len),
        );
        let ret = match call_res {
            Ok(ret) => ret,
            Err(e) => return Err(self.trapped_error("d2r_mod_on_packet", e)),
        };

        if bin_len > 0 {
            self.release_buffer(in_ptr, bin_len).map_err(ModError::Wasm)?;
        }

        match PacketVerdict::from_abi(ret) {
            Some(PacketVerdict::Allow) => Ok(PacketVerdict::Allow),
            Some(PacketVerdict::Block) => Ok(PacketVerdict::Block),
            Some(PacketVerdict::Modify) => {
                let Some(mutated_bytes) = self.store.data_mut().packet_output.take() else {
                    return Err(ModError::Wasm(format!(
                        "wasm mod '{}' returned Modify without calling set_packet_output",
                        self.plugin_id
                    )));
                };
                *packet_bin = mutated_bytes;
                Ok(PacketVerdict::Modify)
            }
            None => Err(ModError::Wasm(format!(
                "wasm mod '{}' d2r_mod_on_packet returned invalid verdict {ret}",
                self.plugin_id
            ))),
        }
    }

    /// Retires the instance after a trap in `fn_name` and describes it for the hook error.
    fn trapped(&mut self, fn_name: &str, err: wasmi::Error) -> String {
        let reason = if is_out_of_fuel(&err) {
            ModError::FuelExhausted {
                mod_id: self.plugin_id.as_str().to_owned(),
                budget: self.limits.fuel_per_call,
            }
            .to_string()
        } else {
            format!("wasm mod '{}' {fn_name} trapped: {err}", self.plugin_id)
        };
        self.stop_after_trap();
        format!("{reason}; the mod is stopped and its hooks removed (restart the game to reload it)")
    }

    fn trapped_error(&mut self, fn_name: &str, err: wasmi::Error) -> ModError {
        let fuel = is_out_of_fuel(&err);
        let message = self.trapped(fn_name, err);
        if fuel {
            ModError::FuelExhausted { mod_id: self.plugin_id.as_str().to_owned(), budget: self.limits.fuel_per_call }
        } else {
            ModError::Wasm(message)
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
    pub(crate) allow_command: bool,
    metadata: PluginMetadata,
    wasm_bytes: Vec<u8>,
    limits: WasmLimits,
    runtime: Option<Arc<Mutex<WasmRuntime>>>,
    c2s_mask: Arc<AtomicOpcodeMask>,
    s2c_mask: Arc<AtomicOpcodeMask>,
}

impl WasmPlugin {
    /// Creates a Wasm plugin from raw `.wasm` module bytes.
    pub fn from_bytes(metadata: PluginMetadata, wasm_bytes: Vec<u8>, limits: WasmLimits) -> Self {
        let c2s_mask = Arc::new(AtomicOpcodeMask::new());
        c2s_mask.store(metadata.c2s_opcodes);
        let s2c_mask = Arc::new(AtomicOpcodeMask::new());
        s2c_mask.store(metadata.s2c_opcodes);
        Self {
            metadata,
            wasm_bytes,
            allow_command: false,
            limits,
            runtime: None,
            c2s_mask,
            s2c_mask,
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

        self.c2s_mask.store(self.metadata.c2s_opcodes);
        self.s2c_mask.store(self.metadata.s2c_opcodes);

        let state = WasmHostState {
            command_sender: None,
            command: None,
            plugin_id: ctx.plugin_id().clone(),
            hooks: Arc::clone(ctx.hooks()),
            asset_reader: ctx.asset_reader().cloned(),
            net_sender: ctx.net_sender().cloned(),
            world_bridge: ctx.world_bridge().cloned(),
            c2s_mask: self.metadata.c2s_opcodes,
            s2c_mask: self.metadata.s2c_opcodes,
            c2s_atomic: Arc::clone(&self.c2s_mask),
            s2c_atomic: Arc::clone(&self.s2c_mask),
            packet_output: None,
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
                            let mut rt = lock_wasm_runtime(&rt_arc)?;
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

        // Hostcall: subscribe_packet(dir, opcode) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "subscribe_packet",
                |mut caller: Caller<'_, WasmHostState>, dir_raw: i32, opcode: u32| -> i32 {
                    let Some(dir) = PacketDirection::from_abi(dir_raw) else {
                        return -1;
                    };
                    let Ok(op) = u8::try_from(opcode) else {
                        return -1;
                    };
                    match dir {
                        PacketDirection::C2S => {
                            let data = caller.data_mut();
                            data.c2s_mask.set(op);
                            data.c2s_atomic.store(data.c2s_mask);
                        }
                        PacketDirection::S2C => {
                            let data = caller.data_mut();
                            data.s2c_mask.set(op);
                            data.s2c_atomic.store(data.s2c_mask);
                        }
                    }
                    0
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (subscribe_packet): {e}")))?;

        // Hostcall: set_packet_output(ptr, len) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "set_packet_output",
                |mut caller: Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
                    let Some(bytes) = read_guest_bytes(&caller, ptr, len, MAX_MOD_PACKET_BIN)
                    else {
                        return -1;
                    };
                    caller.data_mut().packet_output = Some(bytes);
                    0
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (set_packet_output): {e}")))?;

        // Hostcall: send_packet(target_kind, target_id, opcode, bin_ptr, bin_len) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "send_packet",
                |caller: Caller<'_, WasmHostState>,
                 target_kind: i32,
                 target_id: u32,
                 opcode: u32,
                 bin_ptr: i32,
                 bin_len: i32|
                 -> i32 {
                    let Some(target) = ModNetTarget::from_wasm_abi(target_kind, target_id) else {
                        return -2;
                    };
                    let Ok(op) = u8::try_from(opcode) else {
                        return -2;
                    };
                    let Some(bin_bytes) =
                        read_guest_bytes(&caller, bin_ptr, bin_len, MAX_MOD_PACKET_BIN)
                    else {
                        return -1;
                    };
                    let Some(sender) = caller.data().net_sender.as_ref() else {
                        return -3;
                    };
                    match sender.send_packet(target, op, &bin_bytes) {
                        Ok(()) => 0,
                        Err(_) => -4,
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (send_packet): {e}")))?;

        // Hostcall: query_monsters_and_corpses(out_ptr, out_cap) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "query_monsters_and_corpses",
                |mut caller: Caller<'_, WasmHostState>, out_ptr: i32, out_cap: i32| -> i32 {
                    let Some(bridge) = caller.data().world_bridge.clone() else {
                        return -1;
                    };
                    let Ok(units) = bridge.query_monsters_and_corpses() else {
                        return -1;
                    };
                    let Ok(bin_bytes) = binary::encode_world_units(&units) else {
                        return -3;
                    };
                    let Ok(len_i32) = i32::try_from(bin_bytes.len()) else {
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
                    if !bin_bytes.is_empty()
                        && memory
                            .write(&mut caller, out_ptr as usize, &bin_bytes)
                            .is_err()
                    {
                        return -3;
                    }
                    len_i32
                },
            )
            .map_err(|e| {
                ModError::Wasm(format!("linker error (query_monsters_and_corpses): {e}"))
            })?;

        // The sender is bound only during the permitted inbound callback, never
        // during initialization, allocator calls, replies or packet callbacks.
        linker
            .func_wrap(
                "d2r_host",
                "world_command",
                |mut caller: Caller<'_, WasmHostState>,
                 player: u32,
                 request: u32,
                 ptr: i32,
                 len: i32|
                 -> i32 {
                    if caller.data().command_sender != Some(player) {
                        return -5;
                    }
                    if caller.data().command.is_some() {
                        return -3;
                    }
                    let Some(bytes) =
                        read_guest_bytes(&caller, ptr, len, MAX_MOD_MESSAGE_PAYLOAD - 4)
                    else {
                        return -1;
                    };
                    if bytes.is_empty() {
                        return -1;
                    }
                    caller.data_mut().command = Some((request, bytes));
                    0
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (world_command): {e}")))?;

        // Hostcall: set_corpse_airborne(unit_id, airborne) -> i32
        linker
            .func_wrap(
                "d2r_host",
                "set_corpse_airborne",
                |caller: Caller<'_, WasmHostState>, unit_id: u32, airborne: i32| -> i32 {
                    let Some(bridge) = caller.data().world_bridge.as_ref() else {
                        return -2;
                    };
                    match bridge.set_corpse_airborne(unit_id, airborne != 0) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(_) => -3,
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (set_corpse_airborne): {e}")))?;

        // Hostcall: land_corpse(unit_id, target_x, target_y) -> i64
        linker
            .func_wrap(
                "d2r_host",
                "land_corpse",
                |caller: Caller<'_, WasmHostState>,
                 unit_id: u32,
                 target_x: i32,
                 target_y: i32|
                 -> i64 {
                    let Some(bridge) = caller.data().world_bridge.as_ref() else {
                        return -2;
                    };
                    match bridge.land_corpse(unit_id, target_x, target_y) {
                        Ok(Some((lx, ly))) => {
                            ((i64::from(lx as u32) & 0x7FFF_FFFF) << 32) | i64::from(ly as u32)
                        }
                        Ok(None) => -1,
                        Err(_) => -3,
                    }
                },
            )
            .map_err(|e| ModError::Wasm(format!("linker error (land_corpse): {e}")))?;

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
        let on_world_reply = instance
            .get_typed_func::<(u32, u32, i32, i32), i32>(&store, "d2r_mod_on_world_reply")
            .ok();
        let on_net_message = instance
            .get_typed_func::<(u32, u32, i32, i32), i32>(&store, "d2r_mod_on_net_message")
            .ok();
        let on_packet = instance
            .get_typed_func::<(i32, u32, u32, i32, i32), i32>(&store, "d2r_mod_on_packet")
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
            on_world_reply,
            on_packet,
            retired: false,
        }));

        {
            let mut rt = lock_wasm_runtime(&runtime).map_err(ModError::Wasm)?;
            rt.store.data_mut().runtime_weak = Arc::downgrade(&runtime);
            rt.store
                .set_fuel(self.limits.init_fuel)
                .map_err(|e| ModError::Wasm(format!("failed to set init fuel: {e}")))?;
            if let Err(err) = init.call(&mut rt.store, ()) {
                rt.retired = true;
                drop(rt);
                self.c2s_mask.store(self.metadata.c2s_opcodes);
                self.s2c_mask.store(self.metadata.s2c_opcodes);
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
            let res = lock_wasm_runtime(&rt_arc).map(|mut rt| {
                if let Some(shutdown) = rt.shutdown.filter(|_| !rt.retired) {
                    let cleanup_fuel = rt.limits.cleanup_fuel;
                    let _ = rt.store.set_fuel(cleanup_fuel);
                    let _ = shutdown.call(&mut rt.store, ());
                }
                rt.retired = true;
            });
            self.c2s_mask.store(self.metadata.c2s_opcodes);
            self.s2c_mask.store(self.metadata.s2c_opcodes);
            ctx.hooks().deregister_plugin(ctx.plugin_id().as_str());
            return res.map_err(ModError::Wasm);
        }
        self.c2s_mask.store(self.metadata.c2s_opcodes);
        self.s2c_mask.store(self.metadata.s2c_opcodes);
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
        let mut rt = lock_wasm_runtime(rt_arc).map_err(ModError::Wasm)?;
        if let Some(sender) = ctx.net_sender() {
            rt.store.data_mut().net_sender = Some(Arc::clone(sender));
        }
        if let Some(bridge) = ctx.world_bridge() {
            rt.store.data_mut().world_bridge = Some(Arc::clone(bridge));
        }
        let allow = self.allow_command && ctx.allow_command && ctx.command.is_none();
        let result = rt.invoke_message(sender_id, u32::from(channel_id), payload, false, allow);
        let pending = rt.store.data_mut().command.take();
        result?;
        if allow {
            ctx.command = pending;
        }
        Ok(())
    }

    fn on_world_reply(&mut self, sender: u32, request: u32, payload: &[u8]) -> ModResult<()> {
        if let Some(runtime) = &self.runtime {
            let mut rt = lock_wasm_runtime(runtime).map_err(ModError::Wasm)?;
            rt.invoke_message(sender, request, payload, true, false)?;
        }
        Ok(())
    }

    fn subscribed_c2s_opcodes(&self) -> OpcodeMask {
        self.metadata.c2s_opcodes.union(self.c2s_mask.load())
    }

    fn subscribed_s2c_opcodes(&self) -> OpcodeMask {
        self.metadata.s2c_opcodes.union(self.s2c_mask.load())
    }

    fn on_packet(
        &mut self,
        ctx: &mut ModContext,
        dir: PacketDirection,
        peer_id: u32,
        opcode: u8,
        packet_bin: &mut Vec<u8>,
    ) -> ModResult<PacketVerdict> {
        let Some(rt_arc) = self.runtime.as_ref() else {
            return Ok(PacketVerdict::Allow);
        };
        let mut rt = lock_wasm_runtime(rt_arc).map_err(ModError::Wasm)?;
        if let Some(sender) = ctx.net_sender() {
            rt.store.data_mut().net_sender = Some(Arc::clone(sender));
        }
        if let Some(bridge) = ctx.world_bridge() {
            rt.store.data_mut().world_bridge = Some(Arc::clone(bridge));
        }
        rt.invoke_on_packet(dir, peer_id, opcode, packet_bin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::time::Duration;

    use crate::hooks::DispatchReport;

    struct TestNoopLogger;

    impl ModLogger for TestNoopLogger {
        fn log(&self, _plugin_id: &str, _level: LogLevel, _message: &str) {}
    }

    const VAL_I32: u8 = 0x7F;
    const VAL_I64: u8 = 0x7E;

    fn push_uleb(out: &mut Vec<u8>, mut val: u32) {
        loop {
            let mut byte = (val & 0x7F) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn push_sleb_i32(out: &mut Vec<u8>, mut val: i32) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                break;
            }
        }
    }

    fn push_sleb_i64(out: &mut Vec<u8>, mut val: i64) {
        loop {
            let byte = (val & 0x7F) as u8;
            val >>= 7;
            let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
            out.push(if done { byte } else { byte | 0x80 });
            if done {
                break;
            }
        }
    }

    fn push_name(out: &mut Vec<u8>, s: &str) {
        push_uleb(out, s.len() as u32);
        out.extend_from_slice(s.as_bytes());
    }

    fn push_section(module: &mut Vec<u8>, id: u8, payload: &[u8]) {
        module.push(id);
        push_uleb(module, payload.len() as u32);
        module.extend_from_slice(payload);
    }

    fn encode_func_type(params: &[u8], results: &[u8]) -> Vec<u8> {
        let mut b = vec![0x60];
        push_uleb(&mut b, params.len() as u32);
        b.extend_from_slice(params);
        push_uleb(&mut b, results.len() as u32);
        b.extend_from_slice(results);
        b
    }

    fn encode_code_body(locals: &[(u32, u8)], body: &[u8]) -> Vec<u8> {
        let mut inner = Vec::new();
        push_uleb(&mut inner, locals.len() as u32);
        for &(count, ty) in locals {
            push_uleb(&mut inner, count);
            inner.push(ty);
        }
        inner.extend_from_slice(body);
        inner.push(0x0B);
        let mut out = Vec::new();
        push_uleb(&mut out, inner.len() as u32);
        out.extend_from_slice(&inner);
        out
    }

    fn push_data_segments(wasm: &mut Vec<u8>, segs: &[(i32, &[u8])]) {
        let mut sec = Vec::new();
        push_uleb(&mut sec, segs.len() as u32);
        for &(offset, bytes) in segs {
            sec.push(0x00);
            sec.push(0x41);
            push_sleb_i32(&mut sec, offset);
            sec.push(0x0B);
            push_uleb(&mut sec, bytes.len() as u32);
            sec.extend_from_slice(bytes);
        }
        push_section(wasm, 11, &sec);
    }

    fn build_concurrent_counter_wasm(expected_count: i32) -> Vec<u8> {
        let tick_hook = b"mod:test.tick";
        let verify_hook = b"mod:test.verify";
        let log_msg = b"tick";
        let off_tick: i32 = 0;
        let off_verify: i32 = 64;
        let off_msg: i32 = 128;

        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

        let types = [
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[]),
            encode_func_type(&[VAL_I32], &[VAL_I32]),
            encode_func_type(&[], &[]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
        ];
        let mut sec = Vec::new();
        push_uleb(&mut sec, types.len() as u32);
        for t in &types {
            sec.extend_from_slice(t);
        }
        push_section(&mut wasm, 1, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 2);
        for (name, ty_idx) in [("register_hook", 0u32), ("log", 1)] {
            push_name(&mut sec, "d2r_host");
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 2, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 3);
        for ty_idx in [2u32, 3, 4] {
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 3, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00);
        push_uleb(&mut sec, 1);
        push_section(&mut wasm, 5, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(VAL_I32);
        sec.push(0x01);
        sec.push(0x41);
        push_sleb_i32(&mut sec, 0);
        sec.push(0x0B);
        push_section(&mut wasm, 6, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 4);
        push_name(&mut sec, "memory");
        sec.push(0x02);
        push_uleb(&mut sec, 0);
        for (name, idx) in [
            ("d2r_mod_alloc", 2u32),
            ("d2r_mod_init", 3),
            ("d2r_mod_invoke", 4),
        ] {
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, idx);
        }
        push_section(&mut wasm, 7, &sec);

        let mut body_alloc = Vec::new();
        body_alloc.push(0x41);
        push_sleb_i32(&mut body_alloc, 1024);
        let code_alloc = encode_code_body(&[], &body_alloc);

        let mut body_init = Vec::new();
        for (off, len, cb_id) in [
            (off_tick, tick_hook.len() as i32, 1i32),
            (off_verify, verify_hook.len() as i32, 2i32),
        ] {
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, off);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, len);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, 0);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, 0);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, cb_id);
            body_init.extend_from_slice(&[0x10, 0x00, 0x1A]);
        }
        let code_init = encode_code_body(&[], &body_init);

        let mut body_invoke = Vec::new();
        body_invoke.extend_from_slice(&[0x20, 0x00, 0x41]);
        push_sleb_i32(&mut body_invoke, 1);
        body_invoke.extend_from_slice(&[0x46, 0x04, 0x40]);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, 2);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, off_msg);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, log_msg.len() as i32);
        body_invoke.extend_from_slice(&[0x10, 0x01]);
        body_invoke.extend_from_slice(&[0x41, 0x00, 0x21, 0x03]);
        body_invoke.extend_from_slice(&[0x03, 0x40]);
        body_invoke.extend_from_slice(&[0x20, 0x03, 0x41, 0x01, 0x6A, 0x21, 0x03]);
        body_invoke.extend_from_slice(&[0x20, 0x03, 0x41]);
        push_sleb_i32(&mut body_invoke, 256);
        body_invoke.extend_from_slice(&[0x48, 0x0D, 0x00, 0x0B]);
        body_invoke.extend_from_slice(&[0x23, 0x00, 0x41, 0x01, 0x6A, 0x24, 0x00]);
        body_invoke.extend_from_slice(&[0x42, 0x00, 0x0F, 0x0B]);
        body_invoke.extend_from_slice(&[0x23, 0x00, 0x41]);
        push_sleb_i32(&mut body_invoke, expected_count);
        body_invoke.extend_from_slice(&[0x46, 0x04, 0x40, 0x42, 0x00, 0x0F, 0x0B]);
        body_invoke.push(0x42);
        push_sleb_i64(&mut body_invoke, -2);
        let code_invoke = encode_code_body(&[(1, VAL_I32)], &body_invoke);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 3);
        sec.extend_from_slice(&code_alloc);
        sec.extend_from_slice(&code_init);
        sec.extend_from_slice(&code_invoke);
        push_section(&mut wasm, 10, &sec);

        push_data_segments(
            &mut wasm,
            &[
                (off_tick, tick_hook),
                (off_verify, verify_hook),
                (off_msg, log_msg),
            ],
        );
        wasm
    }

    fn build_reentrant_bounce_wasm() -> Vec<u8> {
        let target_hook = b"mod:test.target";
        let bounce_hook = b"mod:test.bounce";
        let payload = b"{}";
        let off_target: i32 = 0;
        let off_bounce: i32 = 64;
        let off_payload: i32 = 128;
        let off_out: i32 = 256;

        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

        let types = [
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
            encode_func_type(
                &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
                &[VAL_I32],
            ),
            encode_func_type(&[VAL_I32], &[VAL_I32]),
            encode_func_type(&[], &[]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I32]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I32]),
        ];
        let mut sec = Vec::new();
        push_uleb(&mut sec, types.len() as u32);
        for t in &types {
            sec.extend_from_slice(t);
        }
        push_section(&mut wasm, 1, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 2);
        for (name, ty_idx) in [("register_hook", 0u32), ("dispatch_hook", 1)] {
            push_name(&mut sec, "d2r_host");
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 2, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 5);
        for ty_idx in [2u32, 3, 4, 5, 6] {
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 3, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00);
        push_uleb(&mut sec, 1);
        push_section(&mut wasm, 5, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 6);
        push_name(&mut sec, "memory");
        sec.push(0x02);
        push_uleb(&mut sec, 0);
        for (name, idx) in [
            ("d2r_mod_alloc", 2u32),
            ("d2r_mod_init", 3),
            ("d2r_mod_invoke", 4),
            ("d2r_mod_on_net_message", 5),
            ("d2r_mod_on_packet", 6),
        ] {
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, idx);
        }
        push_section(&mut wasm, 7, &sec);

        let mut body_alloc = Vec::new();
        body_alloc.push(0x41);
        push_sleb_i32(&mut body_alloc, 1024);
        let code_alloc = encode_code_body(&[], &body_alloc);

        let mut body_init = Vec::new();
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, off_target);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, target_hook.len() as i32);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 1);
        body_init.extend_from_slice(&[0x10, 0x00, 0x1A]);
        let code_init = encode_code_body(&[], &body_init);

        let emit_bounce = |body: &mut Vec<u8>| {
            body.push(0x41);
            push_sleb_i32(body, off_bounce);
            body.push(0x41);
            push_sleb_i32(body, bounce_hook.len() as i32);
            body.push(0x41);
            push_sleb_i32(body, off_payload);
            body.push(0x41);
            push_sleb_i32(body, payload.len() as i32);
            body.push(0x41);
            push_sleb_i32(body, off_out);
            body.push(0x41);
            push_sleb_i32(body, 64);
            body.extend_from_slice(&[0x10, 0x01, 0x1A]);
        };

        let mut body_invoke = Vec::new();
        emit_bounce(&mut body_invoke);
        body_invoke.extend_from_slice(&[0x42, 0x00]);
        let code_invoke = encode_code_body(&[], &body_invoke);

        let mut body_net = Vec::new();
        emit_bounce(&mut body_net);
        body_net.extend_from_slice(&[0x41, 0x00]);
        let code_net = encode_code_body(&[], &body_net);

        let mut body_packet = Vec::new();
        emit_bounce(&mut body_packet);
        body_packet.extend_from_slice(&[0x41, 0x00]);
        let code_packet = encode_code_body(&[], &body_packet);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 5);
        sec.extend_from_slice(&code_alloc);
        sec.extend_from_slice(&code_init);
        sec.extend_from_slice(&code_invoke);
        sec.extend_from_slice(&code_net);
        sec.extend_from_slice(&code_packet);
        push_section(&mut wasm, 10, &sec);

        push_data_segments(
            &mut wasm,
            &[
                (off_target, target_hook),
                (off_bounce, bounce_hook),
                (off_payload, payload),
            ],
        );
        wasm
    }

    struct OverlapSyncLogger {
        first_call: AtomicBool,
        entered_barrier: Arc<Barrier>,
        calls: AtomicUsize,
    }

    impl ModLogger for OverlapSyncLogger {
        fn log(&self, _plugin_id: &str, _level: LogLevel, _message: &str) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.first_call.swap(true, Ordering::SeqCst) {
                self.entered_barrier.wait();
                // Hold the runtime mutex briefly so the peer thread collides on lock_wasm_runtime.
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn cross_thread_concurrent_callbacks_serialize_without_dropping() {
        const LOOP_ITERS_PER_THREAD: usize = 100;
        const TOTAL_INVOCATIONS: usize = 2 + 2 * LOOP_ITERS_PER_THREAD;

        let hooks = Arc::new(HookRegistry::new());
        let entered_barrier = Arc::new(Barrier::new(2));
        let logger = Arc::new(OverlapSyncLogger {
            first_call: AtomicBool::new(false),
            entered_barrier: Arc::clone(&entered_barrier),
            calls: AtomicUsize::new(0),
        });
        let meta = PluginMetadata::new("concurrent-wasm", "Concurrent Wasm", "1.0.0");
        let mut plugin = WasmPlugin::from_bytes(
            meta.clone(),
            build_concurrent_counter_wasm(TOTAL_INVOCATIONS as i32),
            WasmLimits::default(),
        );
        let mut ctx = ModContext::new(
            meta.id.clone(),
            Arc::clone(&hooks),
            None,
            logger.clone(),
            None,
        );
        plugin.on_enable(&mut ctx).expect("wasm plugin enable");

        let hooks_a = Arc::clone(&hooks);
        let hooks_b = Arc::clone(&hooks);
        let barrier_b = Arc::clone(&entered_barrier);
        let t1 = std::thread::spawn(move || {
            let mut payload = b"{}".to_vec();
            hooks_a.dispatch_serialized("mod:test.tick", &mut payload)
        });
        let t2 = std::thread::spawn(move || {
            barrier_b.wait();
            let mut payload = b"{}".to_vec();
            hooks_b.dispatch_serialized("mod:test.tick", &mut payload)
        });
        let r1 = t1.join().expect("thread 1 join");
        let r2 = t2.join().expect("thread 2 join");
        assert_eq!(r1.invoked, 1);
        assert!(r1.errors.is_empty(), "unexpected errors: {:?}", r1.errors);
        assert_eq!(r2.invoked, 1);
        assert!(r2.errors.is_empty(), "unexpected errors: {:?}", r2.errors);

        let start_barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let h = Arc::clone(&hooks);
            let b = Arc::clone(&start_barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for _ in 0..LOOP_ITERS_PER_THREAD {
                    let mut payload = b"{}".to_vec();
                    let report = h.dispatch_serialized("mod:test.tick", &mut payload);
                    assert_eq!(report.invoked, 1);
                    assert!(
                        report.errors.is_empty(),
                        "cross-thread callback failed: {:?}",
                        report.errors
                    );
                }
            }));
        }
        for handle in handles {
            handle.join().expect("worker join");
        }

        assert_eq!(logger.calls.load(Ordering::SeqCst), TOTAL_INVOCATIONS);
        let mut verify_payload = b"{}".to_vec();
        let verify = hooks.dispatch_serialized("mod:test.verify", &mut verify_payload);
        assert_eq!(verify.invoked, 1);
        assert!(
            verify.errors.is_empty(),
            "wasm global counter mismatch: {:?}",
            verify.errors
        );

        plugin.on_disable(&mut ctx).expect("wasm plugin disable");
    }

    #[test]
    fn same_thread_reentrant_callback_is_rejected_without_deadlock() {
        let hooks = Arc::new(HookRegistry::new());
        let logger = Arc::new(TestNoopLogger);
        let meta = PluginMetadata::new("reentrant-wasm", "Reentrant Wasm", "1.0.0");
        let mut plugin = WasmPlugin::from_bytes(
            meta.clone(),
            build_reentrant_bounce_wasm(),
            WasmLimits::default(),
        );
        let mut ctx = ModContext::new(meta.id.clone(), Arc::clone(&hooks), None, logger, None);
        plugin.on_enable(&mut ctx).expect("wasm plugin enable");

        let bounce_enabled = Arc::new(AtomicBool::new(true));
        let captured_reports: Arc<Mutex<Vec<DispatchReport>>> = Arc::new(Mutex::new(Vec::new()));
        let hooks_for_bounce = Arc::clone(&hooks);
        let bounce_flag = Arc::clone(&bounce_enabled);
        let reports_sink = Arc::clone(&captured_reports);
        hooks.register_serialized(
            "mod:test.bounce",
            PluginId::from("native-bounce"),
            Phase::Before,
            0,
            move |_| {
                if bounce_flag.load(Ordering::SeqCst) {
                    let mut nested = b"{}".to_vec();
                    let inner = hooks_for_bounce.dispatch_serialized("mod:test.target", &mut nested);
                    reports_sink.lock().unwrap().push(inner);
                }
                Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue))
            },
        );

        let mut payload = b"{}".to_vec();
        let outer = hooks.dispatch_serialized("mod:test.target", &mut payload);
        assert_eq!(outer.invoked, 1);
        assert!(outer.errors.is_empty(), "outer errors: {:?}", outer.errors);

        plugin
            .on_net_message(&mut ctx, 1, 7, b"ping")
            .expect("on_net_message should not deadlock on re-entry");

        let mut pkt = vec![1u8, 1, 0x01, 0xAA];
        let verdict = plugin
            .on_packet(&mut ctx, PacketDirection::S2C, 1, 0x01, &mut pkt)
            .expect("on_packet should not deadlock on re-entry");
        assert_eq!(verdict, PacketVerdict::Allow);

        let reports = captured_reports.lock().unwrap();
        assert_eq!(reports.len(), 3);
        for report in reports.iter() {
            assert_eq!(report.invoked, 1);
            assert_eq!(report.errors.len(), 1);
            assert_eq!(report.errors[0].message, REENTRANT_WASM_ERR);
        }
        drop(reports);

        ACTIVE_WASM_RUNTIMES.with(|active| assert!(active.borrow().is_empty()));

        bounce_enabled.store(false, Ordering::SeqCst);
        let mut after_payload = b"{}".to_vec();
        let after = hooks.dispatch_serialized("mod:test.target", &mut after_payload);
        assert_eq!(after.invoked, 1);
        assert!(after.errors.is_empty());

        plugin.on_disable(&mut ctx).expect("wasm plugin disable");
    }

    #[test]
    fn active_runtime_guard_pops_on_panic() {
        let sentinel: usize = 0xDEAD_BEEF;
        let res = std::panic::catch_unwind(|| {
            let _guard = ActiveRuntimeGuard::push(sentinel);
            ACTIVE_WASM_RUNTIMES.with(|active| assert!(active.borrow().contains(&sentinel)));
            panic!("simulated host panic");
        });
        assert!(res.is_err());
        ACTIVE_WASM_RUNTIMES.with(|active| assert!(!active.borrow().contains(&sentinel)));
    }

    fn build_simple_logger_hook_wasm(
        hook_name: &[u8],
        invoke_msg: &[u8],
        invoke_ret: i64,
        trap_in_init: bool,
        shutdown_msg: Option<&[u8]>,
    ) -> Vec<u8> {
        let off_hook: i32 = 0;
        let off_invoke_msg: i32 = 64;
        let off_extra_msg: i32 = 128;
        let extra_msg: &[u8] = if trap_in_init {
            b"init_trap"
        } else {
            shutdown_msg.unwrap_or(b"")
        };

        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

        let types = [
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[]),
            encode_func_type(&[VAL_I32], &[VAL_I32]),
            encode_func_type(&[], &[]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
        ];
        let mut sec = Vec::new();
        push_uleb(&mut sec, types.len() as u32);
        for t in &types {
            sec.extend_from_slice(t);
        }
        push_section(&mut wasm, 1, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 2);
        for (name, ty_idx) in [("register_hook", 0u32), ("log", 1)] {
            push_name(&mut sec, "d2r_host");
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 2, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 4);
        for ty_idx in [2u32, 3, 3, 4] {
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 3, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00);
        push_uleb(&mut sec, 1);
        push_section(&mut wasm, 5, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 5);
        push_name(&mut sec, "memory");
        sec.push(0x02);
        push_uleb(&mut sec, 0);
        for (name, idx) in [
            ("d2r_mod_alloc", 2u32),
            ("d2r_mod_init", 3),
            ("d2r_mod_shutdown", 4),
            ("d2r_mod_invoke", 5),
        ] {
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, idx);
        }
        push_section(&mut wasm, 7, &sec);

        let mut body_alloc = Vec::new();
        body_alloc.push(0x41);
        push_sleb_i32(&mut body_alloc, 1024);
        let code_alloc = encode_code_body(&[], &body_alloc);

        let mut body_init = Vec::new();
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, off_hook);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, hook_name.len() as i32);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 1);
        body_init.extend_from_slice(&[0x10, 0x00, 0x1A]);
        if trap_in_init {
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, 2);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, off_extra_msg);
            body_init.push(0x41);
            push_sleb_i32(&mut body_init, extra_msg.len() as i32);
            body_init.extend_from_slice(&[0x10, 0x01, 0x00]);
        }
        let code_init = encode_code_body(&[], &body_init);

        let mut body_shutdown = Vec::new();
        if shutdown_msg.is_some() {
            body_shutdown.push(0x41);
            push_sleb_i32(&mut body_shutdown, 2);
            body_shutdown.push(0x41);
            push_sleb_i32(&mut body_shutdown, off_extra_msg);
            body_shutdown.push(0x41);
            push_sleb_i32(&mut body_shutdown, extra_msg.len() as i32);
            body_shutdown.extend_from_slice(&[0x10, 0x01]);
        }
        let code_shutdown = encode_code_body(&[], &body_shutdown);

        let mut body_invoke = Vec::new();
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, 2);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, off_invoke_msg);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, invoke_msg.len() as i32);
        body_invoke.extend_from_slice(&[0x10, 0x01]);
        body_invoke.push(0x42);
        push_sleb_i64(&mut body_invoke, invoke_ret);
        let code_invoke = encode_code_body(&[], &body_invoke);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 4);
        sec.extend_from_slice(&code_alloc);
        sec.extend_from_slice(&code_init);
        sec.extend_from_slice(&code_shutdown);
        sec.extend_from_slice(&code_invoke);
        push_section(&mut wasm, 10, &sec);

        push_data_segments(
            &mut wasm,
            &[
                (off_hook, hook_name),
                (off_invoke_msg, invoke_msg),
                (off_extra_msg, extra_msg),
            ],
        );
        wasm
    }

    fn build_subscribe_packet_wasm() -> Vec<u8> {
        let hook_name = b"mod:test.sub";
        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

        let types = [
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
            encode_func_type(&[VAL_I32, VAL_I32], &[VAL_I32]),
            encode_func_type(&[VAL_I32], &[VAL_I32]),
            encode_func_type(&[], &[]),
            encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
        ];
        let mut sec = Vec::new();
        push_uleb(&mut sec, types.len() as u32);
        for t in &types {
            sec.extend_from_slice(t);
        }
        push_section(&mut wasm, 1, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 2);
        for (name, ty_idx) in [("register_hook", 0u32), ("subscribe_packet", 1)] {
            push_name(&mut sec, "d2r_host");
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 2, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 3);
        for ty_idx in [2u32, 3, 4] {
            push_uleb(&mut sec, ty_idx);
        }
        push_section(&mut wasm, 3, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 1);
        sec.push(0x00);
        push_uleb(&mut sec, 1);
        push_section(&mut wasm, 5, &sec);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 4);
        push_name(&mut sec, "memory");
        sec.push(0x02);
        push_uleb(&mut sec, 0);
        for (name, idx) in [
            ("d2r_mod_alloc", 2u32),
            ("d2r_mod_init", 3),
            ("d2r_mod_invoke", 4),
        ] {
            push_name(&mut sec, name);
            sec.push(0x00);
            push_uleb(&mut sec, idx);
        }
        push_section(&mut wasm, 7, &sec);

        let mut body_alloc = Vec::new();
        body_alloc.push(0x41);
        push_sleb_i32(&mut body_alloc, 1024);
        let code_alloc = encode_code_body(&[], &body_alloc);

        let mut body_init = Vec::new();
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, hook_name.len() as i32);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 1);
        body_init.extend_from_slice(&[0x10, 0x00, 0x1A]);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0x15);
        body_init.extend_from_slice(&[0x10, 0x01, 0x1A]);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 1);
        body_init.push(0x41);
        push_sleb_i32(&mut body_init, 0x2A);
        body_init.extend_from_slice(&[0x10, 0x01, 0x1A]);
        let code_init = encode_code_body(&[], &body_init);

        let mut body_invoke = Vec::new();
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, 1);
        body_invoke.push(0x41);
        push_sleb_i32(&mut body_invoke, 0x3B);
        body_invoke.extend_from_slice(&[0x10, 0x01, 0x1A]);
        body_invoke.extend_from_slice(&[0x42, 0x00]);
        let code_invoke = encode_code_body(&[], &body_invoke);

        let mut sec = Vec::new();
        push_uleb(&mut sec, 3);
        sec.extend_from_slice(&code_alloc);
        sec.extend_from_slice(&code_init);
        sec.extend_from_slice(&code_invoke);
        push_section(&mut wasm, 10, &sec);

        push_data_segments(&mut wasm, &[(0, hook_name)]);
        wasm
    }

    struct GateLogger {
        gate_enabled: AtomicBool,
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
        calls: AtomicUsize,
    }

    impl ModLogger for GateLogger {
        fn log(&self, _plugin_id: &str, _level: LogLevel, _message: &str) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.gate_enabled.load(Ordering::SeqCst) {
                self.entered.wait();
                self.release.wait();
            }
        }
    }

    #[test]
    fn nested_cross_plugin_lock_succeeds_uncontended_and_rejects_contention() {
        let hooks = Arc::new(HookRegistry::new());
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let logger_b = Arc::new(GateLogger {
            gate_enabled: AtomicBool::new(false),
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            calls: AtomicUsize::new(0),
        });

        let meta_a = PluginMetadata::new("plugin-a", "Plugin A", "1.0.0");
        let mut plugin_a = WasmPlugin::from_bytes(
            meta_a.clone(),
            build_reentrant_bounce_wasm(),
            WasmLimits::default(),
        );
        let mut ctx_a = ModContext::new(
            meta_a.id.clone(),
            Arc::clone(&hooks),
            None,
            Arc::new(TestNoopLogger),
            None,
        );
        plugin_a.on_enable(&mut ctx_a).expect("enable plugin A");

        let meta_b = PluginMetadata::new("plugin-b", "Plugin B", "1.0.0");
        let mut plugin_b = WasmPlugin::from_bytes(
            meta_b.clone(),
            build_simple_logger_hook_wasm(b"mod:test.b", b"b_call", 0, false, None),
            WasmLimits::default(),
        );
        let mut ctx_b = ModContext::new(
            meta_b.id.clone(),
            Arc::clone(&hooks),
            None,
            logger_b.clone(),
            None,
        );
        plugin_b.on_enable(&mut ctx_b).expect("enable plugin B");

        let captured: Arc<Mutex<Vec<DispatchReport>>> = Arc::new(Mutex::new(Vec::new()));
        let hooks_for_bounce = Arc::clone(&hooks);
        let captured_sink = Arc::clone(&captured);
        hooks.register_serialized(
            "mod:test.bounce",
            PluginId::from("native-bridge"),
            Phase::Before,
            0,
            move |_| {
                let mut nested = b"{}".to_vec();
                let inner = hooks_for_bounce.dispatch_serialized("mod:test.b", &mut nested);
                captured_sink.lock().unwrap().push(inner);
                Ok(SerializedHookOutcome::Unchanged(HookFlow::Continue))
            },
        );

        let mut payload = b"{}".to_vec();
        let uncontended = hooks.dispatch_serialized("mod:test.target", &mut payload);
        assert_eq!(uncontended.invoked, 1);
        assert!(uncontended.errors.is_empty());
        {
            let mut reports = captured.lock().unwrap();
            assert_eq!(reports.len(), 1);
            assert_eq!(reports[0].invoked, 1);
            assert!(reports[0].errors.is_empty());
            reports.clear();
        }
        assert_eq!(logger_b.calls.load(Ordering::SeqCst), 1);

        logger_b.gate_enabled.store(true, Ordering::SeqCst);
        let hooks_t2 = Arc::clone(&hooks);
        let t2 = std::thread::spawn(move || {
            let mut p = b"{}".to_vec();
            hooks_t2.dispatch_serialized("mod:test.b", &mut p)
        });

        entered.wait();
        let mut payload_contended = b"{}".to_vec();
        let outer = hooks.dispatch_serialized("mod:test.target", &mut payload_contended);
        assert_eq!(outer.invoked, 1);
        assert!(outer.errors.is_empty());
        release.wait();

        let t2_report = t2.join().expect("thread 2 join");
        assert_eq!(t2_report.invoked, 1);
        assert!(t2_report.errors.is_empty());

        let reports = captured.lock().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].invoked, 1);
        assert_eq!(reports[0].errors.len(), 1);
        assert_eq!(reports[0].errors[0].message, NESTED_CONTENDED_WASM_ERR);
        assert_eq!(logger_b.calls.load(Ordering::SeqCst), 2);

        plugin_a.on_disable(&mut ctx_a).expect("disable plugin A");
        plugin_b.on_disable(&mut ctx_b).expect("disable plugin B");
    }

    #[test]
    fn subscribed_opcodes_are_lock_free_while_runtime_is_locked() {
        let hooks = Arc::new(HookRegistry::new());
        let mut meta = PluginMetadata::new("sub-wasm", "Sub Wasm", "1.0.0");
        meta.c2s_opcodes.set(0x05);
        let mut plugin = WasmPlugin::from_bytes(
            meta.clone(),
            build_subscribe_packet_wasm(),
            WasmLimits::default(),
        );
        let mut ctx = ModContext::new(
            meta.id.clone(),
            Arc::clone(&hooks),
            None,
            Arc::new(TestNoopLogger),
            None,
        );
        plugin.on_enable(&mut ctx).expect("enable sub plugin");

        let held_rt = plugin
            .runtime
            .as_ref()
            .expect("runtime present")
            .lock()
            .unwrap();
        let c2s = plugin.subscribed_c2s_opcodes();
        let s2c = plugin.subscribed_s2c_opcodes();
        assert!(c2s.contains(0x05));
        assert!(c2s.contains(0x15));
        assert!(s2c.contains(0x2A));
        assert!(!s2c.contains(0x3B));
        drop(held_rt);

        let mut payload = b"{}".to_vec();
        let report = hooks.dispatch_serialized("mod:test.sub", &mut payload);
        assert_eq!(report.invoked, 1);
        assert!(report.errors.is_empty());
        assert!(plugin.subscribed_s2c_opcodes().contains(0x3B));

        plugin.on_disable(&mut ctx).expect("disable sub plugin");
        assert!(plugin.subscribed_c2s_opcodes().contains(0x05));
        assert!(!plugin.subscribed_c2s_opcodes().contains(0x15));
        assert!(!plugin.subscribed_s2c_opcodes().contains(0x2A));
        assert!(!plugin.subscribed_s2c_opcodes().contains(0x3B));
    }

    struct RetireSyncLogger {
        trigger_msg: &'static str,
        entered: Arc<Barrier>,
        invoke_calls: AtomicUsize,
    }

    impl ModLogger for RetireSyncLogger {
        fn log(&self, _plugin_id: &str, _level: LogLevel, message: &str) {
            if message == self.trigger_msg {
                self.entered.wait();
                // Hold the runtime lock briefly so the peer thread queues on rt_arc.lock().
                std::thread::sleep(Duration::from_millis(25));
            } else if message == "invoke" {
                self.invoke_calls.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn queued_callback_after_disable_or_failed_init_does_not_invoke_wasm() {
        let hooks = Arc::new(HookRegistry::new());
        let shutdown_barrier = Arc::new(Barrier::new(2));
        let shutdown_logger = Arc::new(RetireSyncLogger {
            trigger_msg: "shutdown",
            entered: Arc::clone(&shutdown_barrier),
            invoke_calls: AtomicUsize::new(0),
        });
        let meta = PluginMetadata::new("retire-disable", "Retire Disable", "1.0.0");
        let mut plugin = WasmPlugin::from_bytes(
            meta.clone(),
            build_simple_logger_hook_wasm(
                b"mod:test.retire",
                b"invoke",
                -2,
                false,
                Some(b"shutdown"),
            ),
            WasmLimits::default(),
        );
        let mut ctx = ModContext::new(
            meta.id.clone(),
            Arc::clone(&hooks),
            None,
            shutdown_logger.clone(),
            None,
        );
        plugin.on_enable(&mut ctx).expect("enable retire plugin");

        let hooks_waiter = Arc::clone(&hooks);
        let waiter = std::thread::spawn(move || {
            shutdown_barrier.wait();
            let mut p = b"{}".to_vec();
            hooks_waiter.dispatch_serialized("mod:test.retire", &mut p)
        });
        plugin.on_disable(&mut ctx).expect("disable retire plugin");

        let report = waiter.join().expect("disable waiter join");
        assert_eq!(report.invoked, 1);
        assert!(
            report.errors.is_empty(),
            "retired callback should not invoke wasm: {:?}",
            report.errors
        );
        assert_eq!(shutdown_logger.invoke_calls.load(Ordering::SeqCst), 0);

        let init_barrier = Arc::new(Barrier::new(2));
        let init_logger = Arc::new(RetireSyncLogger {
            trigger_msg: "init_trap",
            entered: Arc::clone(&init_barrier),
            invoke_calls: AtomicUsize::new(0),
        });
        let trap_meta = PluginMetadata::new("retire-init-trap", "Retire Init Trap", "1.0.0");
        let mut trap_plugin = WasmPlugin::from_bytes(
            trap_meta.clone(),
            build_simple_logger_hook_wasm(b"mod:test.init_trap", b"invoke", -2, true, None),
            WasmLimits::default(),
        );
        let mut trap_ctx = ModContext::new(
            trap_meta.id.clone(),
            Arc::clone(&hooks),
            None,
            init_logger.clone(),
            None,
        );

        let hooks_trap_waiter = Arc::clone(&hooks);
        let trap_waiter = std::thread::spawn(move || {
            init_barrier.wait();
            let mut p = b"{}".to_vec();
            hooks_trap_waiter.dispatch_serialized("mod:test.init_trap", &mut p)
        });
        let enable_res = trap_plugin.on_enable(&mut trap_ctx);
        assert!(enable_res.is_err(), "trapped init must fail on_enable");

        let trap_report = trap_waiter.join().expect("init trap waiter join");
        assert_eq!(trap_report.invoked, 1);
        assert!(
            trap_report.errors.is_empty(),
            "callback queued during trapped init should not invoke wasm: {:?}",
            trap_report.errors
        );
        assert_eq!(init_logger.invoke_calls.load(Ordering::SeqCst), 0);
    }
}
