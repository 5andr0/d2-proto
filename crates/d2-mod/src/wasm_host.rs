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
//!   (`[abi_ver=1][count: u16 LE]` + `count` × 24-byte LE [`crate::WorldUnitSnapshot`] records)
//!   into `out_ptr`.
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
//! - `d2r_mod_on_packet(dir: i32, opcode: u32, peer_id: u32, bin_ptr: i32, bin_len: i32) -> i32`
//!   (optional; called on-demand for subscribed opcodes with canonical binary packet bytes;
//!   returns `0` Allow, `1` Block, `2` Modify)

use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use wasmi::{
    Caller, Config, Engine, Extern, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder,
    TrapCode, TypedFunc,
};

use crate::binary;
use crate::hooks::{
    is_custom_hook_id, HookFlow, HookHandle, HookRegistry, Phase, PluginId, SerializedHookOutcome,
};
use crate::net::{
    ModNetSender, ModNetTarget, ModWorldBridge, OpcodeMask, PacketDirection, PacketVerdict,
    MAX_MOD_MESSAGE_PAYLOAD, MAX_MOD_PACKET_BIN,
};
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
    plugin_id: PluginId,
    hooks: Arc<HookRegistry>,
    asset_reader: Option<Arc<dyn AssetReader>>,
    net_sender: Option<Arc<dyn ModNetSender>>,
    world_bridge: Option<Arc<dyn ModWorldBridge>>,
    c2s_mask: OpcodeMask,
    s2c_mask: OpcodeMask,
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
    on_net_message: Option<TypedFunc<(u32, u32, i32, i32), i32>>,
    on_packet: Option<TypedFunc<(i32, u32, u32, i32, i32), i32>>,
    /// Set by the first guest trap; a trapped instance is never entered again.
    stopped: bool,
}

impl WasmRuntime {
    /// Retires the instance after a guest trap and removes its hooks.
    ///
    /// A trap leaves the guest mid-function: the shadow stack pointer is never restored and locks held by the guest
    /// stay held, so the next call fails with a misleading out-of-bounds trap or `unreachable`.
    fn stop_after_trap(&mut self) {
        self.stopped = true;
        self.store.data().hooks.deregister_plugin(self.plugin_id.as_str());
    }

    fn invoke_callback(
        &mut self,
        callback_id: u32,
        payload_json: &[u8],
    ) -> Result<SerializedHookOutcome, String> {
        if self.stopped {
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

        if let Some(dealloc) = self.dealloc {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (in_ptr, payload_len));
        }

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
        let Some(on_net_message) = self.on_net_message.filter(|_| !self.stopped) else {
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

        let call_res =
            on_net_message.call(&mut self.store, (sender_id, u32::from(channel_id), in_ptr, payload_len));
        let ret = match call_res {
            Ok(ret) => ret,
            Err(e) => return Err(self.trapped_error("d2r_mod_on_net_message", e)),
        };

        if payload_len > 0
            && let Some(dealloc) = self.dealloc
        {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (in_ptr, payload_len));
        }
        if ret < 0 {
            return Err(ModError::Wasm(format!(
                "wasm mod '{}' d2r_mod_on_net_message returned error code {ret}",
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
        let Some(on_packet) = self.on_packet.filter(|_| !self.stopped) else {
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

        if bin_len > 0
            && let Some(dealloc) = self.dealloc
        {
            let _ = self.store.set_fuel(self.limits.cleanup_fuel);
            let _ = dealloc.call(&mut self.store, (in_ptr, bin_len));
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
            world_bridge: ctx.world_bridge().cloned(),
            c2s_mask: self.metadata.c2s_opcodes,
            s2c_mask: self.metadata.s2c_opcodes,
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
                        PacketDirection::C2S => caller.data_mut().c2s_mask.set(op),
                        PacketDirection::S2C => caller.data_mut().s2c_mask.set(op),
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
            on_packet,
            stopped: false,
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
            if let Some(shutdown) = rt.shutdown.filter(|_| !rt.stopped) {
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
        if let Some(bridge) = ctx.world_bridge() {
            rt.store.data_mut().world_bridge = Some(Arc::clone(bridge));
        }
        rt.invoke_net_message(sender_id, channel_id, payload)
    }

    fn subscribed_c2s_opcodes(&self) -> OpcodeMask {
        let mut mask = self.metadata.c2s_opcodes;
        if let Some(rt_arc) = self.runtime.as_ref() {
            let rt = rt_arc.lock().unwrap_or_else(|e| e.into_inner());
            mask = mask.union(rt.store.data().c2s_mask);
        }
        mask
    }

    fn subscribed_s2c_opcodes(&self) -> OpcodeMask {
        let mut mask = self.metadata.s2c_opcodes;
        if let Some(rt_arc) = self.runtime.as_ref() {
            let rt = rt_arc.lock().unwrap_or_else(|e| e.into_inner());
            mask = mask.union(rt.store.data().s2c_mask);
        }
        mask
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
        let mut rt = rt_arc.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sender) = ctx.net_sender() {
            rt.store.data_mut().net_sender = Some(Arc::clone(sender));
        }
        if let Some(bridge) = ctx.world_bridge() {
            rt.store.data_mut().world_bridge = Some(Arc::clone(bridge));
        }
        rt.invoke_on_packet(dir, peer_id, opcode, packet_bin)
    }
}
