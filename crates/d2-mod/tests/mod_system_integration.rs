//! End-to-end integration tests for `d2-mod`:
//! - Macro-driven hook declarations (`define_hooks!`) and deterministic `(Phase, priority, seq)` dispatch
//! - Cooperative 3-tier merge on `weapons.txt` combining:
//!   - Mod A: declarative `mod.toml` data patch
//!   - Mod B: real Core WebAssembly binary executed inside `wasmi` (inspecting & rewriting JSON
//!     table rows in Wasm linear memory + calling `d2r_host.read_asset` and `d2r_host.log`)
//!   - Mod C: native Rust `ModPlugin` crate
//! - Dynamic `register_hook` / `deregister_hook` / `disable_mod` cleanup and ownership isolation
//! - `wasmi` fuel exhaustion stopping an infinite-loop guest cleanly without hanging or breaking
//!   other mods
//! - Dependency resolution, conflict detection, cycle detection, and `BuiltinPluginRegistry`

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use d2_mod::{
    define_hooks, is_custom_hook_id, AssetParseJson, AssetParseJsonPayload, AssetReader,
    BuiltinPluginRegistry, HookFlow, HookRegistry, ItemTooltipBuild, ItemTooltipBuildPayload,
    LocalizationResolve, LocalizationResolvePayload, LogLevel, LootEvaluate, LootEvaluatePayload,
    ModContext, ModError, ModLogger, ModManager, ModManifest, ModPlugin, PatchConflictKind, Phase,
    PluginId, PluginMetadata, SerializedHookOutcome, ShaderResolveWgsl, ShaderResolveWgslPayload,
    TableParseTsv, TableParseTsvPayload, TsvTable, WasmLimits, WasmPlugin, BUILTIN_HOOK_IDS,
};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Minimal pure-Rust Core Wasm binary encoder for real `wasmi` test fixtures
// ---------------------------------------------------------------------------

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
    inner.push(0x0B); // end function
    let mut out = Vec::new();
    push_uleb(&mut out, inner.len() as u32);
    out.extend_from_slice(&inner);
    out
}

/// Builds a real Core Wasm module that:
/// - Imports `d2r_host.register_hook`, `d2r_host.deregister_hook`, `d2r_host.log`, `d2r_host.read_asset`
/// - On `d2r_mod_init`: logs a message, reads `"data/global/excel/itemtypes.txt"` via `read_asset`,
///   and registers callback `7` on `"table.parse_tsv"` at `Phase::Replace`, priority `0`.
/// - On `d2r_mod_invoke(7, ptr, len)`: scans the incoming JSON payload in Wasm linear memory for
///   the exact needle `\"28\"` (Hand Axe durability), allocates a fresh output buffer via
///   `d2r_mod_alloc(len + 1)`, copies prefix + `\"280\"` + suffix byte-by-byte in Wasm loops, and
///   returns `((out_ptr as i64) << 32) | (out_len as i64)`.
fn build_table_mutator_wasm() -> Vec<u8> {
    let hook_name = b"table.parse_tsv";
    let init_msg = b"wasm table mod enabled";
    let shutdown_msg = b"wasm table mod disabled";
    let asset_path = b"data/global/excel/itemtypes.txt";
    let needle = br#""28""#; // 4 bytes
    let replacement = br#""280""#; // 5 bytes (+1 byte length change!)

    // Static memory layout (below bump-allocator base 4096):
    let off_hook: i32 = 0;
    let off_init: i32 = 64;
    let off_shut: i32 = 128;
    let off_asset: i32 = 192;
    let off_needle: i32 = 256;
    let off_repl: i32 = 288;
    let off_asset_buf: i32 = 512;

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Section 1: Types
    // 0: (i32, i32, i32, i32, i32) -> i64   (register_hook)
    // 1: (i64) -> i32                       (deregister_hook)
    // 2: (i32, i32, i32) -> ()              (log)
    // 3: (i32, i32, i32, i32) -> i32        (read_asset)
    // 4: (i32) -> i32                       (d2r_mod_alloc)
    // 5: (i32, i32) -> ()                   (d2r_mod_dealloc)
    // 6: () -> ()                           (d2r_mod_init / d2r_mod_shutdown)
    // 7: (i32, i32, i32) -> i64             (d2r_mod_invoke)
    let types = [
        encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
        encode_func_type(&[VAL_I64], &[VAL_I32]),
        encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[]),
        encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I32]),
        encode_func_type(&[VAL_I32], &[VAL_I32]),
        encode_func_type(&[VAL_I32, VAL_I32], &[]),
        encode_func_type(&[], &[]),
        encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]),
    ];
    let mut sec = Vec::new();
    push_uleb(&mut sec, types.len() as u32);
    for t in &types {
        sec.extend_from_slice(t);
    }
    push_section(&mut wasm, 1, &sec);

    // Section 2: Imports (indices 0..=3)
    // func 0 = register_hook (type 0)
    // func 1 = deregister_hook (type 1)
    // func 2 = log (type 2)
    // func 3 = read_asset (type 3)
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    for (name, ty_idx) in [
        ("register_hook", 0u32),
        ("deregister_hook", 1u32),
        ("log", 2u32),
        ("read_asset", 3u32),
    ] {
        push_name(&mut sec, "d2r_host");
        push_name(&mut sec, name);
        sec.push(0x00); // func import
        push_uleb(&mut sec, ty_idx);
    }
    push_section(&mut wasm, 2, &sec);

    // Section 3: Functions (defined funcs: indices 4..=8)
    // func 4 = d2r_mod_alloc (type 4)
    // func 5 = d2r_mod_dealloc (type 5)
    // func 6 = d2r_mod_init (type 6)
    // func 7 = d2r_mod_shutdown (type 6)
    // func 8 = d2r_mod_invoke (type 7)
    let mut sec = Vec::new();
    push_uleb(&mut sec, 5);
    for ty_idx in [4u32, 5, 6, 6, 7] {
        push_uleb(&mut sec, ty_idx);
    }
    push_section(&mut wasm, 3, &sec);

    // Section 5: Memory (initial 4 pages = 256 KiB, max 16 pages)
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x01); // has max
    push_uleb(&mut sec, 4);
    push_uleb(&mut sec, 16);
    push_section(&mut wasm, 5, &sec);

    // Section 6: Globals
    // global 0: mut i32 bump_ptr = 4096
    // global 1: mut i64 saved_handle = 0
    // global 2: mut i32 asset_bytes_read = 0
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    // global 0
    sec.push(VAL_I32);
    sec.push(0x01); // mut
    sec.push(0x41);
    push_sleb_i32(&mut sec, 4096);
    sec.push(0x0B);
    // global 1
    sec.push(VAL_I64);
    sec.push(0x01); // mut
    sec.push(0x42);
    push_sleb_i64(&mut sec, 0);
    sec.push(0x0B);
    // global 2
    sec.push(VAL_I32);
    sec.push(0x01); // mut
    sec.push(0x41);
    push_sleb_i32(&mut sec, 0);
    sec.push(0x0B);
    push_section(&mut wasm, 6, &sec);

    // Section 7: Exports
    let mut sec = Vec::new();
    push_uleb(&mut sec, 6);
    // memory 0
    push_name(&mut sec, "memory");
    sec.push(0x02);
    push_uleb(&mut sec, 0);
    // funcs
    for (name, idx) in [
        ("d2r_mod_alloc", 4u32),
        ("d2r_mod_dealloc", 5),
        ("d2r_mod_init", 6),
        ("d2r_mod_shutdown", 7),
        ("d2r_mod_invoke", 8),
    ] {
        push_name(&mut sec, name);
        sec.push(0x00);
        push_uleb(&mut sec, idx);
    }
    push_section(&mut wasm, 7, &sec);

    // Section 10: Code
    // func 4: d2r_mod_alloc(len: i32) -> i32 (local 1 = ptr)
    let mut body_alloc = Vec::new();
    body_alloc.extend_from_slice(&[0x23, 0x00, 0x21, 0x01]); // ptr = global.get 0
    body_alloc.extend_from_slice(&[0x20, 0x01, 0x20, 0x00, 0x6A, 0x24, 0x00]); // global 0 = ptr + len
    body_alloc.extend_from_slice(&[0x20, 0x01]); // return ptr
    let code_alloc = encode_code_body(&[(1, VAL_I32)], &body_alloc);

    // func 5: d2r_mod_dealloc(ptr: i32, len: i32) -> () (no-op)
    let code_dealloc = encode_code_body(&[], &[]);

    // func 6: d2r_mod_init()
    let mut body_init = Vec::new();
    // log(2, off_init, init_msg.len())
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 2);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_init);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, init_msg.len() as i32);
    body_init.extend_from_slice(&[0x10, 0x02]); // call log
    // global 2 = read_asset(off_asset, asset_path.len(), off_asset_buf, 256)
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_asset);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, asset_path.len() as i32);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_asset_buf);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 256);
    body_init.extend_from_slice(&[0x10, 0x03]); // call read_asset
    body_init.extend_from_slice(&[0x24, 0x02]); // global.set 2
    // global 1 = register_hook(off_hook, hook_name.len(), phase=1 (Replace), prio=0, cb_id=7)
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_hook);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, hook_name.len() as i32);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 1); // Phase::Replace
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 0); // priority 0
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 7); // callback_id 7
    body_init.extend_from_slice(&[0x10, 0x00]); // call register_hook
    body_init.extend_from_slice(&[0x24, 0x01]); // global.set 1
    let code_init = encode_code_body(&[], &body_init);

    // func 7: d2r_mod_shutdown()
    let mut body_shut = Vec::new();
    body_shut.push(0x41);
    push_sleb_i32(&mut body_shut, 2);
    body_shut.push(0x41);
    push_sleb_i32(&mut body_shut, off_shut);
    body_shut.push(0x41);
    push_sleb_i32(&mut body_shut, shutdown_msg.len() as i32);
    body_shut.extend_from_slice(&[0x10, 0x02]); // call log
    let code_shut = encode_code_body(&[], &body_shut);

    // func 8: d2r_mod_invoke(cb_id: 0, in_ptr: 1, in_len: 2) -> i64
    // Locals (i32):
    //   3: i (scan index)
    //   4: match_pos (-1 if not found)
    //   5: out_ptr
    //   6: out_len
    //   7: j (copy loop index)
    //   8: limit (in_len - 4)
    let mut b = Vec::new();
    // If asset_bytes_read <= 0, return -10 (verify read_asset worked during init)
    b.extend_from_slice(&[0x23, 0x02, 0x41, 0x00, 0x4C, 0x04, 0x40]); // if global2 <= 0
    b.push(0x42);
    push_sleb_i64(&mut b, -10);
    b.extend_from_slice(&[0x0F, 0x0B]); // return -10; end if

    // If cb_id != 7, return 0
    b.extend_from_slice(&[0x20, 0x00]);
    b.push(0x41);
    push_sleb_i32(&mut b, 7);
    b.extend_from_slice(&[0x47, 0x04, 0x40]); // if cb_id != 7
    b.push(0x42);
    push_sleb_i64(&mut b, 0);
    b.extend_from_slice(&[0x0F, 0x0B]); // return 0; end if

    // match_pos = -1; i = 0; limit = in_len - 4
    b.push(0x41);
    push_sleb_i32(&mut b, -1);
    b.extend_from_slice(&[0x21, 0x04]);
    b.extend_from_slice(&[0x41, 0x00, 0x21, 0x03]);
    b.extend_from_slice(&[0x20, 0x02, 0x41, 0x04, 0x6B, 0x21, 0x08]);

    // block $done { loop $scan {
    //   if i > limit { br $done }
    //   if mem[in_ptr+i+0] == needle[0] && ... && mem[in_ptr+i+3] == needle[3] {
    //     match_pos = i; br $done
    //   }
    //   i += 1; br $scan
    // }}
    b.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
    // if i > limit -> br 1 ($done)
    b.extend_from_slice(&[0x20, 0x03, 0x20, 0x08, 0x4A, 0x0D, 0x01]);
    // check all 4 bytes of needle against mem[off_needle + k]
    for k in 0..4i32 {
        // load mem[in_ptr + i + k]
        b.extend_from_slice(&[0x20, 0x01, 0x20, 0x03, 0x6A]);
        b.push(0x41);
        push_sleb_i32(&mut b, k);
        b.extend_from_slice(&[0x6A, 0x2D, 0x00, 0x00]);
        // load mem[off_needle + k]
        b.push(0x41);
        push_sleb_i32(&mut b, off_needle + k);
        b.extend_from_slice(&[0x2D, 0x00, 0x00]);
        // if eq { ... }
        b.extend_from_slice(&[0x46, 0x04, 0x40]);
    }
    // All 4 matched: match_pos = i; br 5 (4 nested ifs + loop + block => depth 5 = $done)
    b.extend_from_slice(&[0x20, 0x03, 0x21, 0x04, 0x0C, 0x05]);
    for _ in 0..4 {
        b.push(0x0B); // end if
    }
    // i = i + 1; br 0 ($scan)
    b.extend_from_slice(&[0x20, 0x03, 0x41, 0x01, 0x6A, 0x21, 0x03, 0x0C, 0x00]);
    b.extend_from_slice(&[0x0B, 0x0B]); // end loop, end block

    // if match_pos < 0 -> return 0 (unchanged)
    b.extend_from_slice(&[0x20, 0x04, 0x41, 0x00, 0x48, 0x04, 0x40]);
    b.push(0x42);
    push_sleb_i64(&mut b, 0);
    b.extend_from_slice(&[0x0F, 0x0B]);

    // out_len = in_len + 1; out_ptr = d2r_mod_alloc(out_len)
    b.extend_from_slice(&[0x20, 0x02, 0x41, 0x01, 0x6A, 0x21, 0x06]);
    b.extend_from_slice(&[0x20, 0x06, 0x10, 0x04, 0x21, 0x05]);

    // Copy prefix [0 .. match_pos)
    b.extend_from_slice(&[0x41, 0x00, 0x21, 0x07]); // j = 0
    b.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x07, 0x20, 0x04, 0x4E, 0x0D, 0x01]); // if j >= match_pos br $done
    // mem[out_ptr + j] = mem[in_ptr + j]
    b.extend_from_slice(&[0x20, 0x05, 0x20, 0x07, 0x6A]);
    b.extend_from_slice(&[0x20, 0x01, 0x20, 0x07, 0x6A, 0x2D, 0x00, 0x00]);
    b.extend_from_slice(&[0x3A, 0x00, 0x00]);
    b.extend_from_slice(&[0x20, 0x07, 0x41, 0x01, 0x6A, 0x21, 0x07, 0x0C, 0x00]);
    b.extend_from_slice(&[0x0B, 0x0B]);

    // Copy 5-byte replacement `"280"` to mem[out_ptr + match_pos + k]
    for k in 0..5i32 {
        b.extend_from_slice(&[0x20, 0x05, 0x20, 0x04, 0x6A]);
        b.push(0x41);
        push_sleb_i32(&mut b, k);
        b.push(0x6A);
        b.push(0x41);
        push_sleb_i32(&mut b, off_repl + k);
        b.extend_from_slice(&[0x2D, 0x00, 0x00, 0x3A, 0x00, 0x00]);
    }

    // Copy suffix: j = match_pos + 4 .. in_len -> out_ptr + j + 1
    b.extend_from_slice(&[0x20, 0x04, 0x41, 0x04, 0x6A, 0x21, 0x07]);
    b.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x07, 0x20, 0x02, 0x4E, 0x0D, 0x01]); // if j >= in_len br $done
    // mem[out_ptr + j + 1] = mem[in_ptr + j]
    b.extend_from_slice(&[0x20, 0x05, 0x20, 0x07, 0x6A, 0x41, 0x01, 0x6A]);
    b.extend_from_slice(&[0x20, 0x01, 0x20, 0x07, 0x6A, 0x2D, 0x00, 0x00]);
    b.extend_from_slice(&[0x3A, 0x00, 0x00]);
    b.extend_from_slice(&[0x20, 0x07, 0x41, 0x01, 0x6A, 0x21, 0x07, 0x0C, 0x00]);
    b.extend_from_slice(&[0x0B, 0x0B]);

    // return ((out_ptr as u64) << 32) | (out_len as u64)
    b.extend_from_slice(&[0x20, 0x05, 0xAD]); // i64.extend_i32_u(out_ptr)
    b.push(0x42);
    push_sleb_i64(&mut b, 32);
    b.push(0x86); // i64.shl
    b.extend_from_slice(&[0x20, 0x06, 0xAD, 0x84]); // | i64.extend_i32_u(out_len)
    let code_invoke = encode_code_body(&[(6, VAL_I32)], &b);

    let mut sec = Vec::new();
    push_uleb(&mut sec, 5);
    sec.extend_from_slice(&code_alloc);
    sec.extend_from_slice(&code_dealloc);
    sec.extend_from_slice(&code_init);
    sec.extend_from_slice(&code_shut);
    sec.extend_from_slice(&code_invoke);
    push_section(&mut wasm, 10, &sec);

    // Section 11: Data segments
    let segs: [(i32, &[u8]); 6] = [
        (off_hook, hook_name),
        (off_init, init_msg),
        (off_shut, shutdown_msg),
        (off_asset, asset_path),
        (off_needle, needle),
        (off_repl, replacement),
    ];
    let mut sec = Vec::new();
    push_uleb(&mut sec, segs.len() as u32);
    for (offset, bytes) in segs {
        sec.push(0x00); // active segment, memory 0
        sec.push(0x41);
        push_sleb_i32(&mut sec, offset);
        sec.push(0x0B);
        push_uleb(&mut sec, bytes.len() as u32);
        sec.extend_from_slice(bytes);
    }
    push_section(&mut wasm, 11, &sec);

    wasm
}

/// Builds a Core Wasm module whose `d2r_mod_invoke` enters an infinite loop `(loop (br 0))`
/// to verify `wasmi` fuel metering terminates runaway mods cleanly.
fn build_infinite_loop_wasm() -> Vec<u8> {
    let hook_name = b"table.parse_tsv";
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Types: 0 register_hook, 1 alloc, 2 init, 3 invoke
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    sec.extend_from_slice(&encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I64],
    ));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32], &[VAL_I32]));
    sec.extend_from_slice(&encode_func_type(&[], &[]));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]));
    push_section(&mut wasm, 1, &sec);

    // Import func 0 = d2r_host.register_hook
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    push_name(&mut sec, "d2r_host");
    push_name(&mut sec, "register_hook");
    sec.push(0x00);
    push_uleb(&mut sec, 0);
    push_section(&mut wasm, 2, &sec);

    // Functions: 1=alloc (ty 1), 2=init (ty 2), 3=invoke (ty 3)
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 1);
    push_uleb(&mut sec, 2);
    push_uleb(&mut sec, 3);
    push_section(&mut wasm, 3, &sec);

    // Memory: 1 page
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    push_uleb(&mut sec, 1);
    push_section(&mut wasm, 5, &sec);

    // Exports
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    push_name(&mut sec, "memory");
    sec.push(0x02);
    push_uleb(&mut sec, 0);
    for (name, idx) in [
        ("d2r_mod_alloc", 1u32),
        ("d2r_mod_init", 2),
        ("d2r_mod_invoke", 3),
    ] {
        push_name(&mut sec, name);
        sec.push(0x00);
        push_uleb(&mut sec, idx);
    }
    push_section(&mut wasm, 7, &sec);

    // Code
    let code_alloc = encode_code_body(&[], &[0x41, 0x80, 0x08]); // return 1024
    let mut body_init = Vec::new();
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 0);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, hook_name.len() as i32);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 0); // Before
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, -100);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 1);
    body_init.extend_from_slice(&[0x10, 0x00, 0x1A]); // call register_hook; drop
    let code_init = encode_code_body(&[], &body_init);
    // Infinite loop: (loop (br 0)) (i64.const 0)
    let code_invoke = encode_code_body(&[], &[0x03, 0x40, 0x0C, 0x00, 0x0B, 0x42, 0x00]);

    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    sec.extend_from_slice(&code_alloc);
    sec.extend_from_slice(&code_init);
    sec.extend_from_slice(&code_invoke);
    push_section(&mut wasm, 10, &sec);

    // Data segment at offset 0: hook_name
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    sec.push(0x41);
    push_sleb_i32(&mut sec, 0);
    sec.push(0x0B);
    push_uleb(&mut sec, hook_name.len() as u32);
    sec.extend_from_slice(hook_name);
    push_section(&mut wasm, 11, &sec);

    wasm
}

/// Builds a Core Wasm module that registers a hook on `"item.tooltip_build"` during init,
/// saves the returned handle in a global, and deregisters itself on its very first invocation.
fn build_self_deregistering_wasm() -> Vec<u8> {
    let hook_name = b"item.tooltip_build";
    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    let mut sec = Vec::new();
    push_uleb(&mut sec, 5);
    sec.extend_from_slice(&encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I64],
    )); // 0: register_hook
    sec.extend_from_slice(&encode_func_type(&[VAL_I64], &[VAL_I32])); // 1: deregister_hook
    sec.extend_from_slice(&encode_func_type(&[VAL_I32], &[VAL_I32])); // 2: alloc
    sec.extend_from_slice(&encode_func_type(&[], &[])); // 3: init
    sec.extend_from_slice(&encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64])); // 4: invoke
    push_section(&mut wasm, 1, &sec);

    // Imports: func 0 = register_hook, func 1 = deregister_hook
    let mut sec = Vec::new();
    push_uleb(&mut sec, 2);
    push_name(&mut sec, "d2r_host");
    push_name(&mut sec, "register_hook");
    sec.push(0x00);
    push_uleb(&mut sec, 0);
    push_name(&mut sec, "d2r_host");
    push_name(&mut sec, "deregister_hook");
    sec.push(0x00);
    push_uleb(&mut sec, 1);
    push_section(&mut wasm, 2, &sec);

    // Functions: 2=alloc (ty 2), 3=init (ty 3), 4=invoke (ty 4)
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 2);
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 4);
    push_section(&mut wasm, 3, &sec);

    // Memory: 1 page
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    push_uleb(&mut sec, 1);
    push_section(&mut wasm, 5, &sec);

    // Global 0: mut i64 saved_handle = 0
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(VAL_I64);
    sec.push(0x01);
    sec.push(0x42);
    push_sleb_i64(&mut sec, 0);
    sec.push(0x0B);
    push_section(&mut wasm, 6, &sec);

    // Exports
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

    // Code
    let code_alloc = encode_code_body(&[], &[0x41, 0x80, 0x08]); // 1024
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
    body_init.extend_from_slice(&[0x10, 0x00, 0x24, 0x00]); // global 0 = register_hook(...)
    let code_init = encode_code_body(&[], &body_init);
    // invoke: deregister_hook(global 0); drop; return 0
    let code_invoke = encode_code_body(&[], &[0x23, 0x00, 0x10, 0x01, 0x1A, 0x42, 0x00]);

    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    sec.extend_from_slice(&code_alloc);
    sec.extend_from_slice(&code_init);
    sec.extend_from_slice(&code_invoke);
    push_section(&mut wasm, 10, &sec);

    // Data
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    sec.push(0x41);
    push_sleb_i32(&mut sec, 0);
    sec.push(0x0B);
    push_uleb(&mut sec, hook_name.len() as u32);
    sec.extend_from_slice(hook_name);
    push_section(&mut wasm, 11, &sec);

    wasm
}

// ---------------------------------------------------------------------------
// Test helpers: in-memory AssetReader, Logger, and Native Rust ModPlugin
// ---------------------------------------------------------------------------

struct MemoryAssetReader {
    files: BTreeMap<String, Vec<u8>>,
}

impl AssetReader for MemoryAssetReader {
    fn read_asset(&self, virtual_path: &str) -> Result<Vec<u8>, String> {
        self.files
            .get(virtual_path)
            .cloned()
            .ok_or_else(|| format!("missing asset: {virtual_path}"))
    }
}

#[derive(Default)]
struct CaptureLogger {
    lines: Mutex<Vec<(String, LogLevel, String)>>,
}

impl ModLogger for CaptureLogger {
    fn log(&self, plugin_id: &str, level: LogLevel, message: &str) {
        self.lines.lock().unwrap().push((
            plugin_id.to_owned(),
            level,
            message.to_owned(),
        ));
    }
}

struct RustTableAfterPlugin;

impl ModPlugin for RustTableAfterPlugin {
    fn metadata(&self) -> PluginMetadata {
        let mut meta = PluginMetadata::new("rust-after-plugin", "Rust After Plugin", "1.0.0");
        meta.load_order = 30;
        meta
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> d2_mod::ModResult<()> {
        ctx.register_hook::<TableParseTsv, _>(Phase::After, 0, |payload| {
            if payload.table_name == "weapons" {
                payload.table.ensure_column("mod_tag");
                if let Some(row) = payload.table.find_row_index("code", "hax") {
                    // Verify Mod A's maxdam ("15") and Mod B's Wasm durability ("280") are already present!
                    let saw_a = payload.table.get_cell(row, "maxdam") == Some("15");
                    let saw_b = payload.table.get_cell(row, "durability") == Some("280");
                    payload.table.set_cell(row, "mindam", "9");
                    payload.table.set_cell(
                        row,
                        "mod_tag",
                        if saw_a && saw_b { "merged-abc" } else { "missing-prior" },
                    );
                }
            }
            HookFlow::Continue
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn three_tier_merge_data_wasm_and_rust_plugins_on_item_table() {
    let hooks = Arc::new(HookRegistry::new());
    let logger = Arc::new(CaptureLogger::default());

    let mut asset_files = BTreeMap::new();
    asset_files.insert(
        "data/global/excel/itemtypes.txt".to_owned(),
        b"ItemType\tCode\r\nAxe\taxe\r\n".to_vec(),
    );

    let mut manager = ModManager::new(Arc::clone(&hooks));
    manager.set_asset_reader(Arc::new(MemoryAssetReader { files: asset_files }));
    manager.set_logger(logger.clone());

    // Mod A: Declarative data-driven patch setting weapons[code=hax].maxdam = "15" in Before phase
    let manifest_a = ModManifest::parse_toml(
        r#"
id = "mod-a-data"
name = "Mod A Data Patch"
version = "1.0.0"
load_order = 10

[[data_patches.tables]]
table = "weapons"
key_column = "code"
row_key = "hax"
column = "maxdam"
op = "set"
value = "15"
"#,
    )
    .expect("parse mod A manifest");
    manager
        .register_manifest(manifest_a, None)
        .expect("register mod A");

    // Mod B: Real Core WebAssembly binary running in `wasmi` hooking `table.parse_tsv` in Replace phase
    let mut meta_b = PluginMetadata::new("mod-b-wasm", "Mod B Wasm Mutator", "1.0.0");
    meta_b.load_order = 20;
    let wasm_plugin = WasmPlugin::from_bytes(meta_b, build_table_mutator_wasm(), WasmLimits::default());
    manager
        .register_plugin(Box::new(wasm_plugin))
        .expect("register mod B");

    // Mod C: Native Rust ModPlugin hooking `table.parse_tsv` in After phase
    manager
        .register_plugin(Box::new(RustTableAfterPlugin))
        .expect("register mod C");

    let order = manager.enable_all().expect("enable all 3 mods");
    assert_eq!(
        order.iter().map(PluginId::as_str).collect::<Vec<_>>(),
        vec!["mod-a-data", "mod-b-wasm", "rust-after-plugin"]
    );
    assert_eq!(hooks.hook_count("table.parse_tsv"), 3);

    // Verify Wasm mod logged during d2r_mod_init
    {
        let logs = logger.lines.lock().unwrap();
        assert!(
            logs.iter()
                .any(|(id, lvl, msg)| id == "mod-b-wasm" && *lvl == LogLevel::Info && msg == "wasm table mod enabled"),
            "expected init log from wasm mod, got: {logs:?}"
        );
    }

    // Dispatch `table.parse_tsv` on a weapons.txt sample
    let raw_weapons = "name\tcode\tmindam\tmaxdam\tdurability\r\nHand Axe\thax\t3\t6\t28\r\nShort Sword\tssd\t2\t7\t24\r\n";
    let mut payload = TableParseTsvPayload {
        path: "data/global/excel/weapons.txt".to_owned(),
        table_name: "weapons".to_owned(),
        table: TsvTable::parse_str(raw_weapons),
    };
    let report = hooks.dispatch::<TableParseTsv>(&mut payload);
    assert_eq!(report.invoked, 3);
    assert!(!report.cancelled);
    assert!(
        report.errors.is_empty(),
        "unexpected dispatch errors: {:?}",
        report.errors
    );

    let hax_row = payload.table.find_row_index("code", "hax").expect("hax row");
    assert_eq!(payload.table.get_cell(hax_row, "maxdam"), Some("15")); // Mod A (data-driven)
    assert_eq!(payload.table.get_cell(hax_row, "durability"), Some("280")); // Mod B (wasmi Wasm)
    assert_eq!(payload.table.get_cell(hax_row, "mindam"), Some("9")); // Mod C (Rust ModPlugin)
    assert_eq!(
        payload.table.get_cell(hax_row, "mod_tag"),
        Some("merged-abc")
    );
    // Unrelated row untouched
    let ssd_row = payload.table.find_row_index("code", "ssd").expect("ssd row");
    assert_eq!(payload.table.get_cell(ssd_row, "maxdam"), Some("7"));
    assert_eq!(payload.table.get_cell(ssd_row, "durability"), Some("24"));

    // Disable Mod B (Wasm): verify shutdown log + clean hook removal while A and C remain active
    let removed_b = manager.disable_mod("mod-b-wasm").expect("disable mod B");
    assert_eq!(removed_b, 1);
    assert_eq!(hooks.hook_count("table.parse_tsv"), 2);
    {
        let logs = logger.lines.lock().unwrap();
        assert!(
            logs.iter()
                .any(|(id, _, msg)| id == "mod-b-wasm" && msg == "wasm table mod disabled"),
            "expected shutdown log from wasm mod"
        );
    }

    // Disable remaining mods: zero hooks left behind
    manager.disable_all();
    assert!(!hooks.has_any_hooks());
    assert_eq!(hooks.total_hook_count(), 0);
}

#[test]
fn wasmi_fuel_limit_stops_infinite_loop_and_isolates_failure() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));

    let limits = WasmLimits {
        init_fuel: 200_000,
        fuel_per_call: 25_000,
        ..WasmLimits::default()
    };
    let meta = PluginMetadata::new("runaway-wasm", "Runaway Loop Mod", "0.1.0");
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            meta,
            build_infinite_loop_wasm(),
            limits,
        )))
        .expect("register runaway wasm");

    // Register a healthy Rust mod after it to verify failure isolation
    manager
        .register_plugin(Box::new(RustTableAfterPlugin))
        .expect("register healthy rust plugin");

    manager.enable_all().expect("enable both");

    let mut payload = TableParseTsvPayload {
        path: "data/global/excel/weapons.txt".to_owned(),
        table_name: "weapons".to_owned(),
        table: TsvTable::parse_str("name\tcode\tmindam\tmaxdam\r\nHand Axe\thax\t3\t6\r\n"),
    };
    let report = hooks.dispatch::<TableParseTsv>(&mut payload);
    assert_eq!(report.invoked, 2);
    assert_eq!(report.errors.len(), 1);
    assert_eq!(report.errors[0].plugin_id.as_str(), "runaway-wasm");
    assert!(
        report.errors[0].message.to_ascii_lowercase().contains("fuel"),
        "expected fuel exhaustion error, got: {}",
        report.errors[0].message
    );
    // Downstream Rust plugin still executed cleanly
    let hax = payload.table.find_row_index("code", "hax").unwrap();
    assert_eq!(payload.table.get_cell(hax, "mindam"), Some("9"));
}

#[test]
fn a_trapped_wasm_instance_is_stopped_and_its_hooks_removed() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));
    let limits = WasmLimits { init_fuel: 200_000, fuel_per_call: 25_000, ..WasmLimits::default() };
    let meta = PluginMetadata::new("runaway-wasm", "Runaway Loop Mod", "0.1.0");
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(meta, build_infinite_loop_wasm(), limits)))
        .expect("register runaway wasm");
    manager.enable_all().expect("enable");
    assert_eq!(hooks.plugin_hook_count("runaway-wasm"), 1);

    let dispatch = || {
        let mut payload = TableParseTsvPayload {
            path: "data/global/excel/weapons.txt".to_owned(),
            table_name: "weapons".to_owned(),
            table: TsvTable::parse_str("name\tcode\r\nHand Axe\thax\r\n"),
        };
        hooks.dispatch::<TableParseTsv>(&mut payload)
    };

    let first = dispatch();
    assert_eq!((first.invoked, first.errors.len()), (1, 1));
    assert!(first.errors[0].message.contains("fuel"), "{}", first.errors[0].message);
    assert!(first.errors[0].message.contains("stopped"), "{}", first.errors[0].message);
    assert_eq!(hooks.plugin_hook_count("runaway-wasm"), 0, "a trapped instance must lose its hooks");

    let second = dispatch();
    assert_eq!((second.invoked, second.errors.len()), (0, 0), "the dead instance is never entered again");
    manager.disable_all();
}

#[test]
fn wasm_mod_dynamic_self_deregister_and_handle_ownership() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));

    let meta = PluginMetadata::new("one-shot-wasm", "One-Shot Wasm", "1.0.0");
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            meta,
            build_self_deregistering_wasm(),
            WasmLimits::default(),
        )))
        .expect("register one-shot wasm");
    manager.enable_all().expect("enable one-shot wasm");
    assert_eq!(hooks.hook_count("item.tooltip_build"), 1);

    // Register a second plugin's handle and confirm cross-plugin deregister is rejected
    let other_handle = hooks.register::<ItemTooltipBuild, _>("other-mod", Phase::After, 0, |p| {
        p.lines.push("From Other Mod".to_owned());
        HookFlow::Continue
    });
    assert!(!hooks.deregister_for_plugin("one-shot-wasm", other_handle));

    let mut payload = ItemTooltipBuildPayload {
        item_code: "hax".to_owned(),
        item_name: "Hand Axe".to_owned(),
        quality: 2,
        lines: vec!["Damage: 3 to 6".to_owned()],
    };
    let first = hooks.dispatch::<ItemTooltipBuild>(&mut payload);
    assert_eq!(first.invoked, 2);
    assert_eq!(hooks.hook_count("item.tooltip_build"), 1); // one-shot-wasm deregistered itself!

    let second = hooks.dispatch::<ItemTooltipBuild>(&mut payload);
    assert_eq!(second.invoked, 1);
    assert!(hooks.deregister(other_handle));
    assert!(!hooks.has_any_hooks());
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct CustomSkillPayload {
    skill: String,
    mana_cost: i32,
}

define_hooks! {
    /// Downstream custom hook declared in a single line.
    struct CustomSkillMana => "custom.skill_mana" : CustomSkillPayload;
}

#[test]
fn define_hooks_macro_ordering_cancel_and_zero_overhead_fast_path() {
    let hooks = HookRegistry::new();
    assert!(!hooks.has_any_hooks());
    assert!(BUILTIN_HOOK_IDS.contains(&"table.parse_tsv"));
    assert!(BUILTIN_HOOK_IDS.contains(&"asset.read_raw"));
    assert!(BUILTIN_HOOK_IDS.contains(&"asset.parse_json"));
    assert!(BUILTIN_HOOK_IDS.contains(&"shader.resolve_wgsl"));

    // Fast path with zero hooks registered
    let mut payload = CustomSkillPayload {
        skill: "Fireball".to_owned(),
        mana_cost: 20,
    };
    let empty = hooks.dispatch::<CustomSkillMana>(&mut payload);
    assert_eq!(empty.invoked, 0);
    assert!(!empty.cancelled);
    assert_eq!(payload.mana_cost, 20);

    let trace = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let t1 = Arc::clone(&trace);
    let h_after = hooks.register::<CustomSkillMana, _>("m1", Phase::After, -10, move |p| {
        t1.lock().unwrap().push("after");
        p.mana_cost += 1;
        HookFlow::Continue
    });
    let t2 = Arc::clone(&trace);
    let h_before_hi = hooks.register::<CustomSkillMana, _>("m2", Phase::Before, 5, move |p| {
        t2.lock().unwrap().push("before-5");
        p.mana_cost *= 2;
        HookFlow::Continue
    });
    let t3 = Arc::clone(&trace);
    let h_before_lo = hooks.register::<CustomSkillMana, _>("m3", Phase::Before, -5, move |p| {
        t3.lock().unwrap().push("before--5");
        p.mana_cost += 5;
        HookFlow::Continue
    });
    let t4 = Arc::clone(&trace);
    let h_replace = hooks.register_serialized("custom.skill_mana", "m4", Phase::Replace, 0, move |bytes| {
        t4.lock().unwrap().push("replace-serialized");
        let mut p: CustomSkillPayload = serde_json::from_slice(bytes).unwrap();
        p.mana_cost -= 10;
        Ok(SerializedHookOutcome::Mutated {
            payload_json: serde_json::to_vec(&p).unwrap(),
            flow: HookFlow::Continue,
        })
    });

    // Order must be: before--5 (+5 => 25), before-5 (*2 => 50), replace-serialized (-10 => 40), after (+1 => 41)
    let report = hooks.dispatch::<CustomSkillMana>(&mut payload);
    assert_eq!(report.invoked, 4);
    assert_eq!(payload.mana_cost, 41);
    assert_eq!(
        *trace.lock().unwrap(),
        vec!["before--5", "before-5", "replace-serialized", "after"]
    );

    // Add a cancelling callback in Replace with priority -1 (before m4)
    let h_cancel = hooks.register::<CustomSkillMana, _>("m5", Phase::Replace, -1, |p| {
        p.mana_cost = 0;
        HookFlow::Cancel
    });
    let mut payload2 = CustomSkillPayload {
        skill: "Teleport".to_owned(),
        mana_cost: 24,
    };
    let cancelled = hooks.dispatch::<CustomSkillMana>(&mut payload2);
    assert!(cancelled.cancelled);
    assert_eq!(cancelled.invoked, 3); // before--5, before-5, cancel
    assert_eq!(payload2.mana_cost, 0);

    // Deregister individually
    for h in [h_after, h_before_hi, h_before_lo, h_replace, h_cancel] {
        assert!(hooks.deregister(h));
    }
    assert!(!hooks.has_any_hooks());
}

#[test]
fn data_patches_compose_across_mods_and_log_same_cell_conflicts() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));

    // Mod 1: sets maxdam = 10, inserts a new weapon row, and patches JSON string + pointer
    let m1 = ModManifest::parse_toml(
        r#"
id = "balance-base"
name = "Balance Base"
load_order = 10

[[data_patches.tables]]
table = "weapons"
key_column = "code"
row_key = "hax"
column = "maxdam"
op = "set"
value = "10"

[[data_patches.tables]]
table = "weapons"
op = "insert_row"
[data_patches.tables.cells]
name = "Runic Hatchet"
code = "rhx"
mindam = "12"
maxdam = "24"

[[data_patches.json]]
path = "data/local/lng/strings/item-names.json"
match_key = "hax"
field = "enUS"
op = "set"
value = "Balanced Hand Axe"

[[shader_overrides]]
slot = "world/terrain"
wgsl = "// custom terrain shader"
"#,
    )
    .unwrap();

    // Mod 2: multiplies maxdam by 2 (composing onto Mod 1: 10 -> 20) and appends suffix to JSON
    let m2 = ModManifest::parse_toml(
        r#"
id = "balance-double"
name = "Balance Double"
load_order = 20
dependencies = ["balance-base"]

[[data_patches.tables]]
table = "weapons"
key_column = "code"
row_key = "hax"
column = "maxdam"
op = "mul"
number = 2.0

[[data_patches.json]]
path = "data/local/lng/strings/item-names.json"
match_key = "hax"
field = "enUS"
op = "append"
value = " +"
"#,
    )
    .unwrap();

    manager.register_manifest(m2, None).unwrap(); // registered out of order!
    manager.register_manifest(m1, None).unwrap();
    let order = manager.enable_all().expect("resolve deps & enable");
    assert_eq!(
        order.iter().map(PluginId::as_str).collect::<Vec<_>>(),
        vec!["balance-base", "balance-double"]
    );

    // Table dispatch
    let mut tsv_payload = TableParseTsvPayload {
        path: "data/global/excel/weapons.txt".to_owned(),
        table_name: "weapons".to_owned(),
        table: TsvTable::parse_str("name\tcode\tmindam\tmaxdam\r\nHand Axe\thax\t3\t6\r\n"),
    };
    hooks.dispatch::<TableParseTsv>(&mut tsv_payload);
    let hax = tsv_payload.table.find_row_index("code", "hax").unwrap();
    assert_eq!(tsv_payload.table.get_cell(hax, "maxdam"), Some("20"));
    let rhx = tsv_payload.table.find_row_index("code", "rhx").unwrap();
    assert_eq!(tsv_payload.table.get_cell(rhx, "name"), Some("Runic Hatchet"));

    // JSON string-table dispatch
    let mut json_payload = AssetParseJsonPayload {
        path: "data/local/lng/strings/item-names.json".to_owned(),
        value: serde_json::json!([
            { "id": 1, "Key": "hax", "enUS": "Hand Axe" }
        ]),
    };
    hooks.dispatch::<AssetParseJson>(&mut json_payload);
    assert_eq!(json_payload.value[0]["enUS"], "Balanced Hand Axe +");

    // Shader override dispatch
    let mut shader_payload = ShaderResolveWgslPayload {
        slot: "world/terrain".to_owned(),
        wgsl: "// default".to_owned(),
    };
    hooks.dispatch::<ShaderResolveWgsl>(&mut shader_payload);
    assert_eq!(shader_payload.wgsl, "// custom terrain shader");

    // Verify deterministic conflict provenance log recorded composed writes
    let conflicts = manager.patch_log().conflicts();
    assert_eq!(conflicts.len(), 2);
    assert!(conflicts.iter().all(|c| c.kind == PatchConflictKind::Composed));
}

#[test]
fn manager_detects_missing_deps_conflicts_cycles_and_supports_builtin_plugins() {
    // 1. Cycle detection
    let hooks = Arc::new(HookRegistry::new());
    let mut mgr = ModManager::new(Arc::clone(&hooks));
    let a = ModManifest::parse_toml(
        r#"
id = "a"
name = "A"
dependencies = ["b"]
"#,
    )
    .unwrap();
    let b = ModManifest::parse_toml(
        r#"
id = "b"
name = "B"
dependencies = ["a"]
"#,
    )
    .unwrap();
    mgr.register_manifest(a, None).unwrap();
    mgr.register_manifest(b, None).unwrap();
    assert!(matches!(mgr.enable_all(), Err(ModError::DependencyCycle(_))));

    // 2. Conflict detection
    let mut mgr2 = ModManager::new(Arc::new(HookRegistry::new()));
    let c1 = ModManifest::parse_toml(
        r#"
id = "overhaul-a"
name = "Overhaul A"
conflicts = ["overhaul-b"]
"#,
    )
    .unwrap();
    let c2 = ModManifest::parse_toml(
        r#"
id = "overhaul-b"
name = "Overhaul B"
"#,
    )
    .unwrap();
    mgr2.register_manifest(c1, None).unwrap();
    mgr2.register_manifest(c2, None).unwrap();
    assert!(matches!(mgr2.enable_all(), Err(ModError::Conflict { .. })));

    // 3. BuiltinPluginRegistry toggleable compiled-in Rust plugin
    let hooks3 = Arc::new(HookRegistry::new());
    let mut mgr3 = ModManager::new(Arc::clone(&hooks3));
    mgr3.builtins_mut()
        .register("rust-after", || Box::new(RustTableAfterPlugin));
    assert_eq!(mgr3.builtins_mut().names(), vec!["rust-after"]);

    let m_builtin = ModManifest::parse_toml(
        r#"
id = "bundled-rust-mod"
name = "Bundled Rust Mod"
builtin_plugin = "rust-after"
enabled = false
"#,
    )
    .unwrap();
    mgr3.register_manifest(m_builtin, None).unwrap();
    mgr3.enable_all().unwrap();
    // Disabled by default -> zero hooks registered
    assert!(!hooks3.has_any_hooks());

    // Toggle on at runtime
    mgr3.enable_mod("bundled-rust-mod").unwrap();
    assert_eq!(hooks3.hook_count("table.parse_tsv"), 1);

    // Toggle off at runtime
    let removed = mgr3.disable_mod("bundled-rust-mod").unwrap();
    assert_eq!(removed, 1);
    assert!(!hooks3.has_any_hooks());

    // Verify standalone BuiltinPluginRegistry errors on unknown name
    let reg = BuiltinPluginRegistry::new();
    assert!(matches!(
        reg.create("nonexistent"),
        Err(ModError::UnknownBuiltinPlugin(_))
    ));
}

/// Builds a generic Core Wasm module that registers a callback on `hook_name` and replaces the
/// first occurrence of `needle` with `replacement` in the JSON payload bytes.
fn build_generic_replacer_wasm(
    hook_name: &str,
    phase: i32,
    priority: i32,
    needle: &[u8],
    replacement: &[u8],
) -> Vec<u8> {
    let hook_bytes = hook_name.as_bytes();
    let off_hook: i32 = 0;
    let off_needle: i32 = 256;
    let off_repl: i32 = 512;
    let n_len = needle.len() as i32;
    let r_len = replacement.len() as i32;
    let delta = r_len - n_len;

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Types: 0 register_hook, 1 alloc, 2 init, 3 invoke
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    sec.extend_from_slice(&encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I64],
    ));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32], &[VAL_I32]));
    sec.extend_from_slice(&encode_func_type(&[], &[]));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]));
    push_section(&mut wasm, 1, &sec);

    // Import func 0 = d2r_host.register_hook
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    push_name(&mut sec, "d2r_host");
    push_name(&mut sec, "register_hook");
    sec.push(0x00);
    push_uleb(&mut sec, 0);
    push_section(&mut wasm, 2, &sec);

    // Functions: 1=alloc, 2=init, 3=invoke
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 1);
    push_uleb(&mut sec, 2);
    push_uleb(&mut sec, 3);
    push_section(&mut wasm, 3, &sec);

    // Memory: 4 pages
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    push_uleb(&mut sec, 4);
    push_section(&mut wasm, 5, &sec);

    // Global 0: mut i32 bump_ptr = 4096
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(VAL_I32);
    sec.push(0x01);
    sec.push(0x41);
    push_sleb_i32(&mut sec, 4096);
    sec.push(0x0B);
    push_section(&mut wasm, 6, &sec);

    // Exports
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    push_name(&mut sec, "memory");
    sec.push(0x02);
    push_uleb(&mut sec, 0);
    for (name, idx) in [
        ("d2r_mod_alloc", 1u32),
        ("d2r_mod_init", 2),
        ("d2r_mod_invoke", 3),
    ] {
        push_name(&mut sec, name);
        sec.push(0x00);
        push_uleb(&mut sec, idx);
    }
    push_section(&mut wasm, 7, &sec);

    // Code: alloc
    let mut body_alloc = Vec::new();
    body_alloc.extend_from_slice(&[0x23, 0x00, 0x21, 0x01]);
    body_alloc.extend_from_slice(&[0x20, 0x01, 0x20, 0x00, 0x6A, 0x24, 0x00, 0x20, 0x01]);
    let code_alloc = encode_code_body(&[(1, VAL_I32)], &body_alloc);

    // Code: init
    let mut body_init = Vec::new();
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_hook);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, hook_bytes.len() as i32);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, phase);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, priority);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 1);
    body_init.extend_from_slice(&[0x10, 0x00, 0x1A]); // call register_hook; drop
    let code_init = encode_code_body(&[], &body_init);

    // Code: invoke(cb=0, in_ptr=1, in_len=2) -> i64
    // locals: 3=i, 4=match_pos, 5=out_ptr, 6=out_len, 7=j, 8=limit, 9=k, 10=matched
    let mut b = Vec::new();
    // match_pos = -1; i = 0; limit = in_len - n_len
    b.push(0x41);
    push_sleb_i32(&mut b, -1);
    b.extend_from_slice(&[0x21, 0x04, 0x41, 0x00, 0x21, 0x03, 0x20, 0x02, 0x41]);
    push_sleb_i32(&mut b, n_len);
    b.extend_from_slice(&[0x6B, 0x21, 0x08]);

    // scan loop
    b.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x03, 0x20, 0x08, 0x4A, 0x0D, 0x01]); // if i > limit br $done
    // matched = 1; k = 0
    b.extend_from_slice(&[0x41, 0x01, 0x21, 0x0A, 0x41, 0x00, 0x21, 0x09]);
    b.extend_from_slice(&[0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x09, 0x41]);
    push_sleb_i32(&mut b, n_len);
    b.extend_from_slice(&[0x4E, 0x0D, 0x01]); // if k >= n_len br $inner_done
    // if mem[in_ptr + i + k] != mem[off_needle + k] { matched = 0; br $inner_done }
    b.extend_from_slice(&[0x20, 0x01, 0x20, 0x03, 0x6A, 0x20, 0x09, 0x6A, 0x2D, 0x00, 0x00]);
    b.push(0x41);
    push_sleb_i32(&mut b, off_needle);
    b.extend_from_slice(&[0x20, 0x09, 0x6A, 0x2D, 0x00, 0x00]);
    b.extend_from_slice(&[0x47, 0x04, 0x40, 0x41, 0x00, 0x21, 0x0A, 0x0C, 0x02, 0x0B]);
    b.extend_from_slice(&[0x20, 0x09, 0x41, 0x01, 0x6A, 0x21, 0x09, 0x0C, 0x00, 0x0B, 0x0B]);
    // if matched != 0 { match_pos = i; br $done }
    b.extend_from_slice(&[0x20, 0x0A, 0x04, 0x40, 0x20, 0x03, 0x21, 0x04, 0x0C, 0x02, 0x0B]);
    b.extend_from_slice(&[0x20, 0x03, 0x41, 0x01, 0x6A, 0x21, 0x03, 0x0C, 0x00, 0x0B, 0x0B]);

    // if match_pos < 0 return 0
    b.extend_from_slice(&[0x20, 0x04, 0x41, 0x00, 0x48, 0x04, 0x40, 0x42, 0x00, 0x0F, 0x0B]);

    // out_len = in_len + delta; out_ptr = alloc(out_len)
    b.extend_from_slice(&[0x20, 0x02, 0x41]);
    push_sleb_i32(&mut b, delta);
    b.extend_from_slice(&[0x6A, 0x21, 0x06, 0x20, 0x06, 0x10, 0x01, 0x21, 0x05]);

    // Copy prefix [0..match_pos)
    b.extend_from_slice(&[0x41, 0x00, 0x21, 0x07, 0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x07, 0x20, 0x04, 0x4E, 0x0D, 0x01]);
    b.extend_from_slice(&[0x20, 0x05, 0x20, 0x07, 0x6A, 0x20, 0x01, 0x20, 0x07, 0x6A, 0x2D, 0x00, 0x00, 0x3A, 0x00, 0x00]);
    b.extend_from_slice(&[0x20, 0x07, 0x41, 0x01, 0x6A, 0x21, 0x07, 0x0C, 0x00, 0x0B, 0x0B]);

    // Copy replacement [0..r_len)
    b.extend_from_slice(&[0x41, 0x00, 0x21, 0x07, 0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x07, 0x41]);
    push_sleb_i32(&mut b, r_len);
    b.extend_from_slice(&[0x4E, 0x0D, 0x01]);
    b.extend_from_slice(&[0x20, 0x05, 0x20, 0x04, 0x6A, 0x20, 0x07, 0x6A]);
    b.push(0x41);
    push_sleb_i32(&mut b, off_repl);
    b.extend_from_slice(&[0x20, 0x07, 0x6A, 0x2D, 0x00, 0x00, 0x3A, 0x00, 0x00]);
    b.extend_from_slice(&[0x20, 0x07, 0x41, 0x01, 0x6A, 0x21, 0x07, 0x0C, 0x00, 0x0B, 0x0B]);

    // Copy suffix [match_pos + n_len .. in_len) -> out_ptr + j + delta
    b.extend_from_slice(&[0x20, 0x04, 0x41]);
    push_sleb_i32(&mut b, n_len);
    b.extend_from_slice(&[0x6A, 0x21, 0x07, 0x02, 0x40, 0x03, 0x40]);
    b.extend_from_slice(&[0x20, 0x07, 0x20, 0x02, 0x4E, 0x0D, 0x01]);
    b.extend_from_slice(&[0x20, 0x05, 0x20, 0x07, 0x6A, 0x41]);
    push_sleb_i32(&mut b, delta);
    b.extend_from_slice(&[0x6A, 0x20, 0x01, 0x20, 0x07, 0x6A, 0x2D, 0x00, 0x00, 0x3A, 0x00, 0x00]);
    b.extend_from_slice(&[0x20, 0x07, 0x41, 0x01, 0x6A, 0x21, 0x07, 0x0C, 0x00, 0x0B, 0x0B]);

    // return ((out_ptr as u64) << 32) | (out_len as u64)
    b.extend_from_slice(&[0x20, 0x05, 0xAD, 0x42]);
    push_sleb_i64(&mut b, 32);
    b.extend_from_slice(&[0x86, 0x20, 0x06, 0xAD, 0x84]);
    let code_invoke = encode_code_body(&[(8, VAL_I32)], &b);

    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    sec.extend_from_slice(&code_alloc);
    sec.extend_from_slice(&code_init);
    sec.extend_from_slice(&code_invoke);
    push_section(&mut wasm, 10, &sec);

    // Data segments
    let segs: [(i32, &[u8]); 3] = [
        (off_hook, hook_bytes),
        (off_needle, needle),
        (off_repl, replacement),
    ];
    let mut sec = Vec::new();
    push_uleb(&mut sec, segs.len() as u32);
    for (offset, bytes) in segs {
        sec.push(0x00);
        sec.push(0x41);
        push_sleb_i32(&mut sec, offset);
        sec.push(0x0B);
        push_uleb(&mut sec, bytes.len() as u32);
        sec.extend_from_slice(bytes);
    }
    push_section(&mut wasm, 11, &sec);

    wasm
}

/// Builds a Core Wasm module that listens on `listen_hook`, attempts an illegal dispatch on
/// `"asset.read_raw"` (expecting `-4`), and then dispatches a valid custom `"mod:*"` hook,
/// returning the custom hook's mutated JSON directly via `log`.
fn build_custom_emitter_wasm(
    listen_hook: &str,
    emit_hook: &str,
    emit_payload: &[u8],
) -> Vec<u8> {
    let bad_hook = b"asset.read_raw";
    let off_listen: i32 = 0;
    let off_emit: i32 = 128;
    let off_payload: i32 = 256;
    let off_bad: i32 = 512;
    let off_out: i32 = 1024;

    let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];

    // Types:
    // 0: register_hook (i32*5)->i64
    // 1: dispatch_hook (i32*6)->i32
    // 2: log (i32*3)->()
    // 3: alloc (i32)->i32
    // 4: init ()->()
    // 5: invoke (i32*3)->i64
    let mut sec = Vec::new();
    push_uleb(&mut sec, 6);
    sec.extend_from_slice(&encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I64],
    ));
    sec.extend_from_slice(&encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I32],
    ));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[]));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32], &[VAL_I32]));
    sec.extend_from_slice(&encode_func_type(&[], &[]));
    sec.extend_from_slice(&encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]));
    push_section(&mut wasm, 1, &sec);

    // Imports: 0 register_hook, 1 dispatch_hook, 2 log
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    for (name, ty) in [("register_hook", 0u32), ("dispatch_hook", 1), ("log", 2)] {
        push_name(&mut sec, "d2r_host");
        push_name(&mut sec, name);
        sec.push(0x00);
        push_uleb(&mut sec, ty);
    }
    push_section(&mut wasm, 2, &sec);

    // Functions: 3=alloc, 4=init, 5=invoke
    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 3);
    push_uleb(&mut sec, 4);
    push_uleb(&mut sec, 5);
    push_section(&mut wasm, 3, &sec);

    // Memory: 2 pages
    let mut sec = Vec::new();
    push_uleb(&mut sec, 1);
    sec.push(0x00);
    push_uleb(&mut sec, 2);
    push_section(&mut wasm, 5, &sec);

    // Exports
    let mut sec = Vec::new();
    push_uleb(&mut sec, 4);
    push_name(&mut sec, "memory");
    sec.push(0x02);
    push_uleb(&mut sec, 0);
    for (name, idx) in [
        ("d2r_mod_alloc", 3u32),
        ("d2r_mod_init", 4),
        ("d2r_mod_invoke", 5),
    ] {
        push_name(&mut sec, name);
        sec.push(0x00);
        push_uleb(&mut sec, idx);
    }
    push_section(&mut wasm, 7, &sec);

    // Code: alloc returns 2048
    let mut body_alloc = Vec::new();
    body_alloc.push(0x41);
    push_sleb_i32(&mut body_alloc, 2048);
    let code_alloc = encode_code_body(&[], &body_alloc);

    // Code: init registers listen_hook
    let mut body_init = Vec::new();
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, off_listen);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, listen_hook.len() as i32);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 0);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 0);
    body_init.push(0x41);
    push_sleb_i32(&mut body_init, 1);
    body_init.extend_from_slice(&[0x10, 0x00, 0x1A]);
    let code_init = encode_code_body(&[], &body_init);

    // Code: invoke
    // local 3: i32 rc
    let mut b = Vec::new();
    // 1. Call dispatch_hook("asset.read_raw", ...) -> expect -4; if != -4 return -99
    b.push(0x41);
    push_sleb_i32(&mut b, off_bad);
    b.push(0x41);
    push_sleb_i32(&mut b, bad_hook.len() as i32);
    b.push(0x41);
    push_sleb_i32(&mut b, off_payload);
    b.push(0x41);
    push_sleb_i32(&mut b, emit_payload.len() as i32);
    b.push(0x41);
    push_sleb_i32(&mut b, off_out);
    b.push(0x41);
    push_sleb_i32(&mut b, 512);
    b.extend_from_slice(&[0x10, 0x01, 0x41]);
    push_sleb_i32(&mut b, -4);
    b.extend_from_slice(&[0x47, 0x04, 0x40, 0x42]);
    push_sleb_i64(&mut b, -99);
    b.extend_from_slice(&[0x0F, 0x0B]);

    // 2. Call dispatch_hook(emit_hook, emit_payload, off_out, 512) -> local 3 (written len)
    b.push(0x41);
    push_sleb_i32(&mut b, off_emit);
    b.push(0x41);
    push_sleb_i32(&mut b, emit_hook.len() as i32);
    b.push(0x41);
    push_sleb_i32(&mut b, off_payload);
    b.push(0x41);
    push_sleb_i32(&mut b, emit_payload.len() as i32);
    b.push(0x41);
    push_sleb_i32(&mut b, off_out);
    b.push(0x41);
    push_sleb_i32(&mut b, 512);
    b.extend_from_slice(&[0x10, 0x01, 0x21, 0x03]);

    // 3. log(2, off_out, local 3)
    b.push(0x41);
    push_sleb_i32(&mut b, 2);
    b.push(0x41);
    push_sleb_i32(&mut b, off_out);
    b.extend_from_slice(&[0x20, 0x03, 0x10, 0x02]);
    // return 0 (unchanged continue)
    b.extend_from_slice(&[0x42, 0x00]);
    let code_invoke = encode_code_body(&[(1, VAL_I32)], &b);

    let mut sec = Vec::new();
    push_uleb(&mut sec, 3);
    sec.extend_from_slice(&code_alloc);
    sec.extend_from_slice(&code_init);
    sec.extend_from_slice(&code_invoke);
    push_section(&mut wasm, 10, &sec);

    let segs: [(i32, &[u8]); 4] = [
        (off_listen, listen_hook.as_bytes()),
        (off_emit, emit_hook.as_bytes()),
        (off_payload, emit_payload),
        (off_bad, bad_hook),
    ];
    let mut sec = Vec::new();
    push_uleb(&mut sec, segs.len() as u32);
    for (offset, bytes) in segs {
        sec.push(0x00);
        sec.push(0x41);
        push_sleb_i32(&mut sec, offset);
        sec.push(0x0B);
        push_uleb(&mut sec, bytes.len() as u32);
        sec.extend_from_slice(bytes);
    }
    push_section(&mut wasm, 11, &sec);

    wasm
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EconomyPricePayload {
    pub item_code: String,
    pub price: i32,
}

mod custom_economy_hooks {
    use super::EconomyPricePayload;
    use d2_mod::define_hooks;

    define_hooks! {
        pub struct EconomyPriceCalc => "mod:economy.price_calc" : EconomyPricePayload;
    }
}

use custom_economy_hooks::EconomyPriceCalc;

struct RustEconomyBonusPlugin;

impl ModPlugin for RustEconomyBonusPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata::new("rust-economy-bonus", "Rust Economy Bonus", "1.0.0")
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> d2_mod::ModResult<()> {
        // Native typed hook participating even when dispatched via Wasm `dispatch_hook`!
        ctx.register_hook::<EconomyPriceCalc, _>(Phase::Before, 0, |payload| {
            payload.price += 50;
            HookFlow::Continue
        });
        // Dynamic JSON hook in After phase.
        ctx.register_json_hook("mod:economy.price_calc", Phase::After, 0, |val| {
            if let Some(p) = val.get("price").and_then(serde_json::Value::as_i64) {
                val["price"] = serde_json::json!(p + 7);
            }
            HookFlow::Continue
        });
        Ok(())
    }
}

#[test]
fn custom_inter_mod_hooks_bridge_rust_json_typed_and_wasm_plugins() {
    // 1. Custom hook ID validation
    assert!(is_custom_hook_id("mod:economy.price_calc"));
    assert!(is_custom_hook_id("mod:loot-ext.drop.scored"));
    assert!(!is_custom_hook_id("asset.read_raw"));
    assert!(!is_custom_hook_id("mod:"));
    assert!(!is_custom_hook_id("mod:economy"));
    assert!(!is_custom_hook_id("mod:.price"));
    assert!(!is_custom_hook_id("mod:economy."));

    let hooks = Arc::new(HookRegistry::new());
    let logger = Arc::new(CaptureLogger::default());
    let mut manager = ModManager::new(Arc::clone(&hooks));
    manager.set_logger(logger.clone());

    // Mod A (Wasm): listens on `loot.evaluate`, verifies built-in spoofing is blocked (-4),
    // and emits custom hook `"mod:economy.price_calc"` with `{"item_code":"r30","price":100}`.
    let emitter_wasm = build_custom_emitter_wasm(
        "loot.evaluate",
        "mod:economy.price_calc",
        br#"{"item_code":"r30","price":100}"#,
    );
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            PluginMetadata::new("wasm-emitter", "Wasm Emitter", "1.0.0"),
            emitter_wasm,
            WasmLimits::default(),
        )))
        .unwrap();

    // Mod B (Rust): registers typed Before (+50 => 150) and dynamic JSON After (+7).
    manager
        .register_plugin(Box::new(RustEconomyBonusPlugin))
        .unwrap();

    // Mod C (Wasm): registers Replace hook on `"mod:economy.price_calc"` rewriting `150` -> `300`.
    let replacer_wasm = build_generic_replacer_wasm(
        "mod:economy.price_calc",
        1, // Phase::Replace
        0,
        b"150",
        b"300",
    );
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            PluginMetadata::new("wasm-price-doubler", "Wasm Price Doubler", "1.0.0"),
            replacer_wasm,
            WasmLimits::default(),
        )))
        .unwrap();

    manager.enable_all().unwrap();
    assert_eq!(hooks.hook_count("mod:economy.price_calc"), 3);

    // Trigger `loot.evaluate` -> Wasm Mod A emits `mod:economy.price_calc` ->
    // Rust Before (100+50=150) -> Wasm Replace (150->300) -> Rust JSON After (300+7=307)!
    let mut loot_payload = LootEvaluatePayload {
        item_code: "r30".to_owned(),
        item_name: "Ber Rune".to_owned(),
        quality: 2,
        item_level: 85,
        rarity: Some("normal".to_owned()),
        sockets: Some(0),
        visible: true,
        glow: false,
        label: None,
        alert: None,
        highlight_color: None,
        sound_cue: None,
    };
    let report = hooks.dispatch::<LootEvaluate>(&mut loot_payload);
    assert_eq!(report.invoked, 1);
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    let logged_json = logger
        .lines
        .lock()
        .unwrap()
        .iter()
        .find(|(id, _, _)| id == "wasm-emitter")
        .map(|(_, _, msg)| msg.clone())
        .expect("expected emitter log with mutated custom hook JSON");
    let parsed: serde_json::Value = serde_json::from_str(&logged_json).expect("valid json");
    assert_eq!(parsed["item_code"], "r30");
    assert_eq!(parsed["price"], 307);

    // Direct Rust `dispatch_json` also exercises the exact same 3-mod pipeline cleanly.
    let mut direct = serde_json::json!({"item_code": "r31", "price": 100});
    let direct_report = hooks.dispatch_json("mod:economy.price_calc", &mut direct);
    assert_eq!(direct_report.invoked, 3);
    assert!(direct_report.errors.is_empty());
    assert_eq!(direct["price"], 307);

    // Clean teardown removes all custom and built-in hooks.
    manager.disable_all();
    assert!(!hooks.has_any_hooks());
}

#[test]
fn localization_override_manifest_rust_and_wasm_compose_with_clean_teardown() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));

    let manifest = ModManifest::parse_toml(
        r#"
id = "loc-data"
name = "Loc Data"
load_order = 10

[[localization_overrides]]
key = "hax"
locale = "enUS"
text = "Mod Axe"
"#,
    )
    .unwrap();
    manager.register_manifest(manifest, None).unwrap();

    // Wasm plugin in After phase rewrites `"Mod Axe"` -> `"Wasm Axe"`
    let wasm_loc = build_generic_replacer_wasm(
        "localization.resolve",
        2, // Phase::After
        0,
        br#""Mod Axe""#,
        br#""Wasm Axe""#,
    );
    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            PluginMetadata::new("loc-wasm", "Loc Wasm", "1.0.0"),
            wasm_loc,
            WasmLimits::default(),
        )))
        .unwrap();

    manager.enable_all().unwrap();

    let mut en_payload = LocalizationResolvePayload {
        key: "hax".to_owned(),
        locale: "enUS".to_owned(),
        text: Some("Hand Axe".to_owned()),
    };
    let report = hooks.dispatch::<LocalizationResolve>(&mut en_payload);
    assert_eq!(report.invoked, 2);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(en_payload.text.as_deref(), Some("Wasm Axe"));

    // Locale-filtered override does not touch deDE.
    let mut de_payload = LocalizationResolvePayload {
        key: "hax".to_owned(),
        locale: "deDE".to_owned(),
        text: Some("Handaxt".to_owned()),
    };
    hooks.dispatch::<LocalizationResolve>(&mut de_payload);
    assert_eq!(de_payload.text.as_deref(), Some("Handaxt"));

    assert_eq!(manager.disable_mod("loc-wasm").unwrap(), 1);
    assert_eq!(manager.disable_mod("loc-data").unwrap(), 1);
    assert!(!hooks.has_any_hooks());
}

struct RecordingNetSender {
    channels: d2_mod::ModChannelMap,
    sent: Mutex<Vec<d2_mod::OutboundModMessage>>,
}

impl d2_mod::ModNetSender for RecordingNetSender {
    fn send_mod_message(
        &self,
        target: d2_mod::ModNetTarget,
        channel_id: u16,
        payload: &[u8],
    ) -> Result<(), String> {
        self.sent.lock().unwrap().push(d2_mod::OutboundModMessage {
            target,
            channel_id,
            payload: payload.to_vec(),
        });
        Ok(())
    }

    fn channel_for_mod(&self, mod_id: &str) -> Option<u16> {
        self.channels.channel_for(mod_id)
    }
}

/// Builds a Core Wasm module that:
/// - Imports `d2r_host.send_mod_message(i32, i32, i32, i32, i32) -> i32` and `d2r_host.get_mod_channel_id() -> i32`
/// - Exports `memory`, `d2r_mod_alloc`, `d2r_mod_init`, and `d2r_mod_on_net_message(sender, ch, ptr, len) -> i32`
/// - In `d2r_mod_on_net_message`, echoes the received payload back to `Player(sender)` on `channel_id = 0`
///   (auto-resolving its assigned channel) AND broadcasts the same payload on its queried channel ID.
fn build_net_echo_wasm() -> Vec<u8> {
    let mut module = Vec::new();
    module.extend_from_slice(&[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);

    // Types:
    // 0: (i32, i32, i32, i32, i32) -> i32   (send_mod_message)
    // 1: () -> i32                          (get_mod_channel_id)
    // 2: (i32) -> i32                       (d2r_mod_alloc)
    // 3: () -> ()                           (d2r_mod_init)
    // 4: (i32, i32, i32, i32) -> i32        (d2r_mod_on_net_message)
    let mut types = Vec::new();
    push_uleb(&mut types, 5);
    types.extend(encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I32]));
    types.extend(encode_func_type(&[], &[VAL_I32]));
    types.extend(encode_func_type(&[VAL_I32], &[VAL_I32]));
    types.extend(encode_func_type(&[], &[]));
    types.extend(encode_func_type(&[VAL_I32, VAL_I32, VAL_I32, VAL_I32], &[VAL_I32]));
    push_section(&mut module, 1, &types);

    // Imports (fn 0 = send_mod_message, fn 1 = get_mod_channel_id)
    let mut imports = Vec::new();
    push_uleb(&mut imports, 2);
    push_name(&mut imports, "d2r_host");
    push_name(&mut imports, "send_mod_message");
    imports.push(0x00);
    push_uleb(&mut imports, 0);
    push_name(&mut imports, "d2r_host");
    push_name(&mut imports, "get_mod_channel_id");
    imports.push(0x00);
    push_uleb(&mut imports, 1);
    push_section(&mut module, 2, &imports);

    // Defined functions: fn 2 = alloc, fn 3 = init, fn 4 = on_net_message
    let mut funcs = Vec::new();
    push_uleb(&mut funcs, 3);
    push_uleb(&mut funcs, 2);
    push_uleb(&mut funcs, 3);
    push_uleb(&mut funcs, 4);
    push_section(&mut module, 3, &funcs);

    // Memory: 1 page (64 KiB)
    let mut mem = Vec::new();
    push_uleb(&mut mem, 1);
    mem.push(0x00);
    push_uleb(&mut mem, 1);
    push_section(&mut module, 5, &mem);

    // Global 0: bump allocator cursor starting at 1024
    let mut globals = Vec::new();
    push_uleb(&mut globals, 1);
    globals.push(VAL_I32);
    globals.push(0x01); // mut
    globals.push(0x41); // i32.const
    push_sleb_i32(&mut globals, 1024);
    globals.push(0x0B);
    push_section(&mut module, 6, &globals);

    // Exports
    let mut exports = Vec::new();
    push_uleb(&mut exports, 4);
    push_name(&mut exports, "memory");
    exports.push(0x02);
    push_uleb(&mut exports, 0);
    push_name(&mut exports, "d2r_mod_alloc");
    exports.push(0x00);
    push_uleb(&mut exports, 2);
    push_name(&mut exports, "d2r_mod_init");
    exports.push(0x00);
    push_uleb(&mut exports, 3);
    push_name(&mut exports, "d2r_mod_on_net_message");
    exports.push(0x00);
    push_uleb(&mut exports, 4);
    push_section(&mut module, 7, &exports);

    // Code bodies
    let mut code = Vec::new();
    push_uleb(&mut code, 3);

    // fn 2: alloc(len) -> ptr
    let mut alloc_body = Vec::new();
    alloc_body.extend([0x23, 0x00, 0x21, 0x01]); // local 1 = global 0
    alloc_body.extend([0x20, 0x01, 0x20, 0x00, 0x6A, 0x24, 0x00]); // global 0 = ptr + len
    alloc_body.extend([0x20, 0x01]); // return ptr
    code.extend(encode_code_body(&[(1, VAL_I32)], &alloc_body));

    // fn 3: init() -> ()
    code.extend(encode_code_body(&[], &[]));

    // fn 4: on_net_message(sender: 0, ch: 1, ptr: 2, len: 3) -> i32
    let mut net_body = Vec::new();
    // call send_mod_message(0 [Player], sender, 0 [self channel], ptr, len) -> drop
    net_body.extend([0x41, 0x00]); // target_kind = 0 (Player)
    net_body.extend([0x20, 0x00]); // target_id = sender
    net_body.extend([0x41, 0x00]); // channel_id = 0 (auto)
    net_body.extend([0x20, 0x02]); // payload_ptr
    net_body.extend([0x20, 0x03]); // payload_len
    net_body.extend([0x10, 0x00]); // call send_mod_message
    net_body.push(0x1A);           // drop
    // call send_mod_message(1 [Broadcast], 0, get_mod_channel_id(), ptr, len) -> return rc
    net_body.extend([0x41, 0x01]); // target_kind = 1 (Broadcast)
    net_body.extend([0x41, 0x00]); // target_id = 0
    net_body.extend([0x10, 0x01]); // call get_mod_channel_id
    net_body.extend([0x20, 0x02]); // payload_ptr
    net_body.extend([0x20, 0x03]); // payload_len
    net_body.extend([0x10, 0x00]); // call send_mod_message
    code.extend(encode_code_body(&[], &net_body));

    push_section(&mut module, 10, &code);
    module
}

struct RustEchoPlugin {
    meta: PluginMetadata,
}

impl ModPlugin for RustEchoPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.meta.clone()
    }

    fn on_enable(&mut self, _ctx: &mut ModContext) -> d2_mod::ModResult<()> {
        Ok(())
    }

    fn on_net_message(
        &mut self,
        ctx: &mut ModContext,
        sender_id: u32,
        channel_id: u16,
        payload: &[u8],
    ) -> d2_mod::ModResult<()> {
        assert_eq!(ctx.channel_id(), Some(channel_id));
        let mut reply = b"ack:".to_vec();
        reply.extend_from_slice(payload);
        ctx.send_mod_message(d2_mod::ModNetTarget::Player(sender_id), &reply)
    }
}

#[test]
fn server_mode_skips_client_only_mods_and_routes_wasm_and_rust_net_messages() {
    let dir = std::env::temp_dir().join(format!(
        "d2_mod_server_net_test_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("ragdoll-physics")).unwrap();
    std::fs::create_dir_all(dir.join("shader-bloom")).unwrap();
    std::fs::create_dir_all(dir.join("server-tables")).unwrap();
    std::fs::create_dir_all(dir.join("wasm-echo")).unwrap();

    // 1. Client-only builtin plugin (like ragdoll-physics) with no server layers.
    std::fs::write(
        dir.join("ragdoll-physics/mod.toml"),
        r#"
id = "ragdoll-physics"
name = "Ragdoll Physics"
version = "1.0.0"
builtin_plugin = "ragdoll-physics"
"#,
    )
    .unwrap();

    // 2. Client-only visual shader mod.
    std::fs::write(
        dir.join("shader-bloom/mod.toml"),
        r#"
id = "shader-bloom"
name = "Bloom"
version = "0.2.0"

[[shader_overrides]]
slot = "post_bloom"
wgsl = "// bloom"
"#,
    )
    .unwrap();

    // 3. Server gameplay table mod with explicit min_version & required = false.
    std::fs::write(
        dir.join("server-tables/mod.toml"),
        r#"
id = "server-tables"
name = "Server Tables"
version = "1.4.2"
min_version = "1.2.0"
required = false

[[data_patches.tables]]
table = "weapons"
row_key = "hax"
column = "maxdam"
op = "add"
number = 1
"#,
    )
    .unwrap();

    // 4. Server Wasm mod with net callback.
    std::fs::write(dir.join("wasm-echo/mod.wasm"), build_net_echo_wasm()).unwrap();
    std::fs::write(
        dir.join("wasm-echo/mod.toml"),
        r#"
id = "wasm-echo"
name = "Wasm Echo"
version = "2.1.0"
min_version = "2.0.0"
wasm_module = "mod.wasm"
"#,
    )
    .unwrap();

    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));
    manager.set_server_mode(true);
    let discovered = manager.discover_dir(&dir).unwrap();
    assert_eq!(discovered.len(), 2);
    assert!(discovered.iter().any(|id| id.as_str() == "server-tables"));
    assert!(discovered.iter().any(|id| id.as_str() == "wasm-echo"));

    // Also register a Tier 3 Rust plugin.
    let mut rust_meta = PluginMetadata::new("rust-echo", "Rust Echo", "1.0.0");
    rust_meta.min_version = "1.0.0".into();
    manager
        .register_plugin(Box::new(RustEchoPlugin { meta: rust_meta }))
        .unwrap();

    let enabled = manager.enable_all().unwrap();
    assert_eq!(enabled.len(), 3);

    // Assign dynamic u16 channels in load order.
    let mut channels = d2_mod::ModChannelMap::new();
    for meta in manager.enabled_metadata() {
        channels.assign(meta.id.as_str()).unwrap();
    }
    let wasm_ch = channels.channel_for("wasm-echo").unwrap();
    let rust_ch = channels.channel_for("rust-echo").unwrap();
    assert_ne!(wasm_ch, 0);
    assert_ne!(rust_ch, 0);
    assert_ne!(wasm_ch, rust_ch);

    let tables_meta = manager.metadata_for("server-tables").unwrap();
    assert_eq!(tables_meta.min_version, "1.2.0");
    assert!(!tables_meta.required);
    let wasm_meta = manager.metadata_for("wasm-echo").unwrap();
    assert_eq!(wasm_meta.min_version, "2.0.0");
    assert!(wasm_meta.required);

    let sender = Arc::new(RecordingNetSender {
        channels: channels.clone(),
        sent: Mutex::new(Vec::new()),
    });
    manager.set_net_sender(Arc::clone(&sender) as Arc<dyn d2_mod::ModNetSender>);

    // Route inbound C2S message to Wasm mod -> produces unicast + broadcast replies.
    assert!(manager
        .dispatch_net_message("wasm-echo", 42, wasm_ch, b"ping")
        .unwrap());
    // Route inbound C2S message to Rust mod -> produces unicast ack.
    assert!(manager
        .dispatch_net_message("rust-echo", 77, rust_ch, b"hello")
        .unwrap());
    // Unknown mod returns Ok(false).
    assert!(!manager
        .dispatch_net_message("no-such-mod", 1, 99, b"x")
        .unwrap());

    let sent = sender.sent.lock().unwrap();
    assert_eq!(sent.len(), 3);
    assert_eq!(
        sent[0],
        d2_mod::OutboundModMessage {
            target: d2_mod::ModNetTarget::Player(42),
            channel_id: wasm_ch,
            payload: b"ping".to_vec(),
        }
    );
    assert_eq!(
        sent[1],
        d2_mod::OutboundModMessage {
            target: d2_mod::ModNetTarget::Broadcast,
            channel_id: wasm_ch,
            payload: b"ping".to_vec(),
        }
    );
    assert_eq!(
        sent[2],
        d2_mod::OutboundModMessage {
            target: d2_mod::ModNetTarget::Player(77),
            channel_id: rust_ch,
            payload: b"ack:hello".to_vec(),
        }
    );

    let _ = std::fs::remove_dir_all(&dir);
}

struct MockWorldBridge {
    units: Mutex<Vec<d2_mod::WorldUnitSnapshot>>,
}

impl d2_mod::ModWorldBridge for MockWorldBridge {
    fn query_monsters_and_corpses(&self) -> Result<Vec<d2_mod::WorldUnitSnapshot>, String> {
        Ok(self.units.lock().unwrap().clone())
    }

    fn set_corpse_airborne(&self, unit_id: u32, airborne: bool) -> Result<bool, String> {
        let mut units = self.units.lock().unwrap();
        if let Some(u) = units.iter_mut().find(|u| u.unit_id == unit_id && u.is_corpse) {
            u.airborne = airborne;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn land_corpse(
        &self,
        unit_id: u32,
        target_x: i32,
        target_y: i32,
    ) -> Result<Option<(i32, i32)>, String> {
        let mut units = self.units.lock().unwrap();
        if let Some(u) = units.iter_mut().find(|u| u.unit_id == unit_id && u.is_corpse) {
            u.x = target_x;
            u.y = target_y;
            u.airborne = false;
            Ok(Some((target_x, target_y)))
        } else {
            Ok(None)
        }
    }
}

struct PacketRecordingSender {
    injected: Mutex<Vec<(d2_mod::ModNetTarget, u8, Vec<u8>)>>,
}

impl d2_mod::ModNetSender for PacketRecordingSender {
    fn send_mod_message(
        &self,
        _target: d2_mod::ModNetTarget,
        _channel_id: u16,
        _payload: &[u8],
    ) -> Result<(), String> {
        Ok(())
    }

    fn channel_for_mod(&self, _mod_id: &str) -> Option<u16> {
        Some(1)
    }

    fn send_packet(
        &self,
        target: d2_mod::ModNetTarget,
        opcode: u8,
        packet_bin: &[u8],
    ) -> Result<(), String> {
        self.injected
            .lock()
            .unwrap()
            .push((target, opcode, packet_bin.to_vec()));
        Ok(())
    }
}

/// Core Wasm module that:
/// - In `d2r_mod_init()`: subscribes to C2S `0x01` and C2S `0x15` via `subscribe_packet`.
/// - In `d2r_mod_on_packet(dir, op, peer, ptr, len)`:
///   - On `op == 0x15`: returns `1` (`Block`).
///   - On `op == 0x01`: calls `query_monsters_and_corpses(256, 128)` and checks the binary
///     header + `unit_id == 50`, calls `set_corpse_airborne(50, 1)`, `land_corpse(50, 320, 440)`,
///     `set_packet_output(static_bin)` and `send_packet(Player(peer), 0x26, static_bin)`,
///     and returns `2` (`Modify`).
///   - Otherwise returns `0` (`Allow`).
fn build_packet_hook_wasm() -> Vec<u8> {
    // Canonical binary C2S 0x01 Walk: [abi_ver=1, dir=0, op=0x01, x=999 LE, y=888 LE]
    let mutated_bin: [u8; 7] = [1, 0, 0x01, 0xE7, 0x03, 0x78, 0x03];
    let bin_off: i32 = 64;
    let query_buf: i32 = 256;

    let mut module = Vec::new();
    module.extend_from_slice(&[0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00]);

    // Types:
    // 0: (i32, i32) -> i32                  (subscribe_packet, set_packet_output, set_corpse_airborne, query_monsters_and_corpses)
    // 1: (i32, i32, i32, i32, i32) -> i32   (send_packet, d2r_mod_on_packet)
    // 2: (i32, i32, i32) -> i64             (land_corpse)
    // 3: (i32) -> i32                       (d2r_mod_alloc)
    // 4: () -> ()                           (d2r_mod_init)
    let mut types = Vec::new();
    push_uleb(&mut types, 5);
    types.extend(encode_func_type(&[VAL_I32, VAL_I32], &[VAL_I32]));
    types.extend(encode_func_type(
        &[VAL_I32, VAL_I32, VAL_I32, VAL_I32, VAL_I32],
        &[VAL_I32],
    ));
    types.extend(encode_func_type(&[VAL_I32, VAL_I32, VAL_I32], &[VAL_I64]));
    types.extend(encode_func_type(&[VAL_I32], &[VAL_I32]));
    types.extend(encode_func_type(&[], &[]));
    push_section(&mut module, 1, &types);

    // Imports:
    // fn 0: subscribe_packet
    // fn 1: set_packet_output
    // fn 2: send_packet
    // fn 3: set_corpse_airborne
    // fn 4: land_corpse
    // fn 5: query_monsters_and_corpses
    let mut imports = Vec::new();
    push_uleb(&mut imports, 6);
    for (name, ty) in [
        ("subscribe_packet", 0u32),
        ("set_packet_output", 0),
        ("send_packet", 1),
        ("set_corpse_airborne", 0),
        ("land_corpse", 2),
        ("query_monsters_and_corpses", 0),
    ] {
        push_name(&mut imports, "d2r_host");
        push_name(&mut imports, name);
        imports.push(0x00);
        push_uleb(&mut imports, ty);
    }
    push_section(&mut module, 2, &imports);

    // Defined functions: fn 6 = alloc, fn 7 = init, fn 8 = on_packet
    let mut funcs = Vec::new();
    push_uleb(&mut funcs, 3);
    push_uleb(&mut funcs, 3);
    push_uleb(&mut funcs, 4);
    push_uleb(&mut funcs, 1);
    push_section(&mut module, 3, &funcs);

    // Memory: 1 page
    let mut mem = Vec::new();
    push_uleb(&mut mem, 1);
    mem.push(0x00);
    push_uleb(&mut mem, 1);
    push_section(&mut module, 5, &mem);

    // Global 0: bump ptr at 1024
    let mut globals = Vec::new();
    push_uleb(&mut globals, 1);
    globals.push(VAL_I32);
    globals.push(0x01);
    globals.push(0x41);
    push_sleb_i32(&mut globals, 1024);
    globals.push(0x0B);
    push_section(&mut module, 6, &globals);

    // Exports
    let mut exports = Vec::new();
    push_uleb(&mut exports, 4);
    push_name(&mut exports, "memory");
    exports.push(0x02);
    push_uleb(&mut exports, 0);
    push_name(&mut exports, "d2r_mod_alloc");
    exports.push(0x00);
    push_uleb(&mut exports, 6);
    push_name(&mut exports, "d2r_mod_init");
    exports.push(0x00);
    push_uleb(&mut exports, 7);
    push_name(&mut exports, "d2r_mod_on_packet");
    exports.push(0x00);
    push_uleb(&mut exports, 8);
    push_section(&mut module, 7, &exports);

    // Code
    let mut code = Vec::new();
    push_uleb(&mut code, 3);

    // fn 6: alloc
    let mut alloc_body = Vec::new();
    alloc_body.extend([0x23, 0x00, 0x21, 0x01]);
    alloc_body.extend([0x20, 0x01, 0x20, 0x00, 0x6A, 0x24, 0x00]);
    alloc_body.extend([0x20, 0x01]);
    code.extend(encode_code_body(&[(1, VAL_I32)], &alloc_body));

    // fn 7: init -> subscribe C2S 0x01 and C2S 0x15
    let mut init_body = Vec::new();
    init_body.extend([0x41, 0x00, 0x41, 0x01, 0x10, 0x00, 0x1A]); // subscribe_packet(0, 0x01)
    init_body.extend([0x41, 0x00, 0x41, 0x15, 0x10, 0x00, 0x1A]); // subscribe_packet(0, 0x15)
    code.extend(encode_code_body(&[], &init_body));

    // fn 8: on_packet(dir:0, op:1, peer:2, ptr:3, len:4) -> i32
    let mut pkt_body = Vec::new();
    // if op == 0x15 -> return 1 (Block)
    pkt_body.extend([0x20, 0x01, 0x41, 0x15, 0x46]); // op == 0x15
    pkt_body.extend([0x04, 0x40]); // if
    pkt_body.extend([0x41, 0x01, 0x0F]); // return 1
    pkt_body.push(0x0B); // end if
    // if op == 0x01 -> query_monsters_and_corpses + airborne + land + set_packet_output + send_packet + return 2
    pkt_body.extend([0x20, 0x01, 0x41, 0x01, 0x46]); // op == 0x01
    pkt_body.extend([0x04, 0x40]); // if
    // query_monsters_and_corpses(query_buf, 128): expect 3 + 24 = 27 bytes
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, query_buf);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 128);
    pkt_body.extend([0x10, 0x05]); // call query_monsters_and_corpses
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 27);
    pkt_body.extend([0x47, 0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B]); // if rc != 27 -> return 0 (Allow)
    // Verify binary record unit_id at query_buf + 3 == 50
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, query_buf + 3);
    pkt_body.extend([0x28, 0x00, 0x00]); // i32.load align=0 offset=0
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 50);
    pkt_body.extend([0x47, 0x04, 0x40, 0x41, 0x00, 0x0F, 0x0B]); // if unit_id != 50 -> return 0
    // set_corpse_airborne(50, 1)
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 50);
    pkt_body.extend([0x41, 0x01, 0x10, 0x03, 0x1A]);
    // land_corpse(50, 320, 440)
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 50);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 320);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, 440);
    pkt_body.extend([0x10, 0x04, 0x1A]);
    // set_packet_output(bin_off, len)
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, bin_off);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, mutated_bin.len() as i32);
    pkt_body.extend([0x10, 0x01, 0x1A]);
    // send_packet(0 [Player], peer, 0x26, bin_off, len)
    pkt_body.extend([0x41, 0x00, 0x20, 0x02, 0x41, 0x26]);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, bin_off);
    pkt_body.push(0x41);
    push_sleb_i32(&mut pkt_body, mutated_bin.len() as i32);
    pkt_body.extend([0x10, 0x02, 0x1A]);
    pkt_body.extend([0x41, 0x02, 0x0F]); // return 2 (Modify)
    pkt_body.push(0x0B); // end if
    pkt_body.extend([0x41, 0x00]); // return 0 (Allow)
    code.extend(encode_code_body(&[], &pkt_body));
    push_section(&mut module, 10, &code);

    // Data segment with mutated_bin at bin_off
    let mut data = Vec::new();
    push_uleb(&mut data, 1);
    data.push(0x00);
    data.push(0x41);
    push_sleb_i32(&mut data, bin_off);
    data.push(0x0B);
    push_uleb(&mut data, mutated_bin.len() as u32);
    data.extend_from_slice(&mutated_bin);
    push_section(&mut module, 11, &data);

    module
}

#[test]
fn on_demand_opcode_masks_wasm_packet_verdicts_and_corpse_bridge() {
    let hooks = Arc::new(HookRegistry::new());
    let mut manager = ModManager::new(Arc::clone(&hooks));
    let world = Arc::new(MockWorldBridge {
        units: Mutex::new(vec![d2_mod::WorldUnitSnapshot {
            unit_id: 50,
            class_id: 1,
            x: 100,
            y: 200,
            hp: 0,
            alive: false,
            is_corpse: true,
            airborne: false,
            rarity: 0,
        }]),
    });
    let sender = Arc::new(PacketRecordingSender {
        injected: Mutex::new(Vec::new()),
    });
    manager.set_world_bridge(Arc::clone(&world) as Arc<dyn d2_mod::ModWorldBridge>);
    manager.set_net_sender(Arc::clone(&sender) as Arc<dyn d2_mod::ModNetSender>);

    manager
        .register_plugin(Box::new(WasmPlugin::from_bytes(
            PluginMetadata::new("pkt-wasm", "Packet Wasm", "1.0.0"),
            build_packet_hook_wasm(),
            WasmLimits::default().with_fuel_per_call(10_000_000),
        )))
        .unwrap();
    manager.enable_all().unwrap();

    // Only C2S 0x01 and 0x15 are subscribed; everything else is 0 in the 256-bit mask.
    let c2s = manager.c2s_opcode_mask();
    assert!(c2s.contains(0x01));
    assert!(c2s.contains(0x15));
    assert!(!c2s.contains(0x03));
    assert!(manager.s2c_opcode_mask().is_empty());

    // Unsubscribed opcode short-circuits immediately.
    let mut untouched = vec![1, 0, 0x03, 1, 0, 2, 0];
    assert_eq!(
        manager.dispatch_packet(d2_mod::PacketDirection::C2S, 7, 0x03, &mut untouched),
        d2_mod::PacketVerdict::Allow
    );

    // Subscribed 0x15 -> Block.
    let mut chat = vec![1, 0, 0x15, 0x01, 0x00];
    assert_eq!(
        manager.dispatch_packet(d2_mod::PacketDirection::C2S, 7, 0x15, &mut chat),
        d2_mod::PacketVerdict::Block
    );

    // Subscribed 0x01 -> Modify + binary world query verified + corpse landed + outbound packet injected.
    let mut walk = vec![1, 0, 0x01, 10, 0, 20, 0];
    assert_eq!(
        manager.dispatch_packet(d2_mod::PacketDirection::C2S, 7, 0x01, &mut walk),
        d2_mod::PacketVerdict::Modify
    );
    assert_eq!(walk, vec![1, 0, 0x01, 0xE7, 0x03, 0x78, 0x03]);

    let units = world.units.lock().unwrap();
    assert_eq!((units[0].x, units[0].y, units[0].airborne), (320, 440, false));

    let injected = sender.injected.lock().unwrap();
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].0, d2_mod::ModNetTarget::Player(7));
    assert_eq!(injected[0].1, 0x26);
    assert_eq!(injected[0].2, vec![1, 0, 0x01, 0xE7, 0x03, 0x78, 0x03]);
}

/// A minimal guest also exercises calls that a well-behaved command forwarder never makes.
#[test]
fn world_command_is_bound_to_one_permitted_inbound_sender() {
    fn guest(body: &[u8]) -> Vec<u8> {
        let mut wasm = b"\0asm\x01\0\0\0".to_vec();
        let mut types = vec![3];
        types.extend(encode_func_type(&[VAL_I32; 4], &[VAL_I32]));
        types.extend(encode_func_type(&[VAL_I32], &[VAL_I32]));
        types.extend(encode_func_type(&[], &[]));
        push_section(&mut wasm, 1, &types);
        let mut imports = vec![1];
        push_name(&mut imports, "d2r_host");
        push_name(&mut imports, "world_command");
        imports.extend([0, 0]);
        push_section(&mut wasm, 2, &imports);
        push_section(&mut wasm, 3, &[3, 1, 2, 0]);
        push_section(&mut wasm, 5, &[1, 0, 1]);
        let mut exports = vec![5];
        for (name, kind, index) in [
            ("memory", 2, 0),
            ("d2r_mod_alloc", 0, 1),
            ("d2r_mod_init", 0, 2),
            ("d2r_mod_on_net_message", 0, 3),
            ("d2r_mod_on_world_reply", 0, 3),
        ] {
            push_name(&mut exports, name);
            exports.extend([kind, index]);
        }
        push_section(&mut wasm, 7, &exports);
        let mut code = vec![3];
        code.extend(encode_code_body(&[], &[0x41, 0]));
        code.extend(encode_code_body(&[], &[]));
        code.extend(encode_code_body(&[], body));
        push_section(&mut wasm, 10, &code);
        wasm
    }
    let dir = std::env::temp_dir().join(format!("world_command_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let load = |body: &[u8], allowed: bool| {
        std::fs::write(dir.join("guest.wasm"), guest(body)).unwrap();
        let mut manifest =
            ModManifest::parse_toml("id='probe'\nname='Probe'\nwasm_module='guest.wasm'").unwrap();
        if allowed {
            manifest.permissions.push("world.command".into());
        }
        let mut manager = ModManager::new(Arc::new(HookRegistry::new()));
        manager.set_server_mode(true);
        manager
            .register_manifest(manifest, Some(dir.clone()))
            .unwrap();
        manager.enable_all().unwrap();
        manager
    };
    // Forward local parameters as player, request key, pointer and length.
    let call = [0x20, 0, 0x20, 1, 0x20, 2, 0x20, 3, 0x10, 0];
    let mut m = load(&call, true);
    let payload = vec![42; 16380];
    assert_eq!(
        m.dispatch_with_commands("probe", 77, 9, &payload, true)
            .unwrap(),
        (true, Some((9, payload)))
    );
    assert!(
        m.dispatch_world_reply("probe", 77, 9, b"again")
            .unwrap_err()
            .to_string()
            .contains("-5")
    );
    assert!(
        m.dispatch_net_message("probe", 77, 9, b"x")
            .unwrap_err()
            .to_string()
            .contains("-5")
    );
    for data in [&[][..], &vec![42; 16381][..]] {
        assert!(
            m.dispatch_with_commands("probe", 77, 9, data, true)
                .unwrap_err()
                .to_string()
                .contains("-1")
        );
    }
    for (body, allowed, expected) in [
        (call.to_vec(), false, "-5"),
        ([&[0x41, 1][..], &call[2..]].concat(), true, "-5"),
        ([&call[..4], &[0x41, 0x7f], &call[6..]].concat(), true, "-1"),
        ([&call[..], &[0x1a], &call].concat(), true, "-3"),
    ] {
        let mut m = load(&body, allowed);
        let error = m
            .dispatch_with_commands("probe", 77, 9, b"x", true)
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
