//! Zero-dependency `wasm32-unknown-unknown` guest mod template for `d2-mod`.
//!
//! Compile directly to a Core WebAssembly module with no external crates:
//!
//! ```text
//! rustc --edition 2024 --target wasm32-unknown-unknown --crate-type cdylib -O \
//!     crates/d2-mod/examples/wasm_guest_mod.rs -o mod.wasm
//! ```
//!
//! Then pair `mod.wasm` with a `mod.toml`:
//!
//! ```toml
//! id = "example-wasm-mod"
//! name = "Example Wasm Mod"
//! version = "0.1.0"
//! wasm_module = "mod.wasm"
//! ```
//!
//! This file also compiles cleanly on host targets so workspace builds and `--examples` checks
//! stay warning-free.

#![allow(dead_code)]

/// Reusable copy-paste ABI glue for `d2r_host` imports and `d2r_mod_*` exports.
pub mod guest_abi {
    pub const PHASE_BEFORE: i32 = 0;
    pub const PHASE_REPLACE: i32 = 1;
    pub const PHASE_AFTER: i32 = 2;

    pub const LOG_ERROR: i32 = 0;
    pub const LOG_WARN: i32 = 1;
    pub const LOG_INFO: i32 = 2;
    pub const LOG_DEBUG: i32 = 3;

    #[cfg(target_arch = "wasm32")]
    #[link(wasm_import_module = "d2r_host")]
    unsafe extern "C" {
        fn register_hook(
            name_ptr: i32,
            name_len: i32,
            phase: i32,
            priority: i32,
            callback_id: u32,
        ) -> i64;
        fn deregister_hook(handle_id: i64) -> i32;
        fn log(level: i32, ptr: i32, len: i32);
        fn read_asset(path_ptr: i32, path_len: i32, out_ptr: i32, out_cap: i32) -> i32;
        fn dispatch_hook(
            name_ptr: i32,
            name_len: i32,
            payload_ptr: i32,
            payload_len: i32,
            out_ptr: i32,
            out_cap: i32,
        ) -> i32;
    }

    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn register_hook(_: i32, _: i32, _: i32, _: i32, _: u32) -> i64 {
        0
    }
    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn deregister_hook(_: i64) -> i32 {
        0
    }
    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn log(_: i32, _: i32, _: i32) {}
    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn read_asset(_: i32, _: i32, _: i32, _: i32) -> i32 {
        -1
    }
    #[cfg(not(target_arch = "wasm32"))]
    unsafe fn dispatch_hook(_: i32, _: i32, _: i32, _: i32, _: i32, _: i32) -> i32 {
        -1
    }

    pub fn host_register_hook(hook_id: &str, phase: i32, priority: i32, callback_id: u32) -> i64 {
        unsafe {
            register_hook(
                hook_id.as_ptr() as i32,
                hook_id.len() as i32,
                phase,
                priority,
                callback_id,
            )
        }
    }

    pub fn host_deregister_hook(handle_id: i64) -> bool {
        unsafe { deregister_hook(handle_id) != 0 }
    }

    pub fn host_log(level: i32, message: &str) {
        unsafe { log(level, message.as_ptr() as i32, message.len() as i32) }
    }

    pub fn host_read_asset(virtual_path: &str) -> Option<Vec<u8>> {
        let len = unsafe {
            read_asset(
                virtual_path.as_ptr() as i32,
                virtual_path.len() as i32,
                0,
                0,
            )
        };
        if len < 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let written = unsafe {
            read_asset(
                virtual_path.as_ptr() as i32,
                virtual_path.len() as i32,
                buf.as_mut_ptr() as i32,
                len,
            )
        };
        if written < 0 {
            return None;
        }
        buf.truncate(written as usize);
        Some(buf)
    }

    /// Emits a custom inter-mod hook (`"mod:<namespace>.<event>"`) and returns the mutated JSON.
    pub fn host_dispatch_custom_hook(hook_id: &str, payload_json: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; payload_json.len().max(256) * 2];
        let written = unsafe {
            dispatch_hook(
                hook_id.as_ptr() as i32,
                hook_id.len() as i32,
                payload_json.as_ptr() as i32,
                payload_json.len() as i32,
                out.as_mut_ptr() as i32,
                out.len() as i32,
            )
        };
        if written < 0 {
            return None;
        }
        out.truncate(written as usize);
        Some(out)
    }

    /// Leave the payload unchanged and continue running downstream callbacks.
    pub const fn unchanged_continue() -> i64 {
        0
    }

    /// Leave the payload unchanged and short-circuit downstream callbacks.
    pub const fn unchanged_cancel() -> i64 {
        -1
    }

    /// Return a freshly allocated mutated JSON payload back to the host.
    /// The host copies the bytes out and calls `d2r_mod_dealloc(ptr, len)`.
    pub fn return_mutated(mut json: Vec<u8>, cancel: bool) -> i64 {
        json.shrink_to_fit();
        let len = json.len() as u32;
        let ptr = json.as_mut_ptr() as u32;
        core::mem::forget(json);
        let low = (len & 0x7FFF_FFFF) | if cancel { 0x8000_0000 } else { 0 };
        (((ptr as u64) << 32) | (low as u64)) as i64
    }
}

use guest_abi::{
    host_dispatch_custom_hook, host_log, host_register_hook, return_mutated, unchanged_continue,
    LOG_INFO, PHASE_AFTER, PHASE_REPLACE,
};

const CB_TABLE_PARSE: u32 = 1;
const CB_LOOT_EVALUATE: u32 = 2;
const CB_LOCALIZATION: u32 = 3;

#[unsafe(no_mangle)]
pub extern "C" fn d2r_mod_alloc(len: i32) -> i32 {
    if len <= 0 {
        return 0;
    }
    let mut buf = Vec::<u8>::with_capacity(len as usize);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn d2r_mod_dealloc(ptr: i32, len: i32) {
    if ptr <= 0 || len <= 0 {
        return;
    }
    unsafe {
        let _ = Vec::from_raw_parts(ptr as *mut u8, 0, len as usize);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn d2r_mod_init() {
    host_log(LOG_INFO, "example-wasm-mod initializing");
    host_register_hook("table.parse_tsv", PHASE_AFTER, 0, CB_TABLE_PARSE);
    host_register_hook("loot.evaluate", PHASE_AFTER, 0, CB_LOOT_EVALUATE);
    host_register_hook("localization.resolve", PHASE_REPLACE, 0, CB_LOCALIZATION);
}

#[unsafe(no_mangle)]
pub extern "C" fn d2r_mod_shutdown() {
    host_log(LOG_INFO, "example-wasm-mod shutting down");
}

#[unsafe(no_mangle)]
pub extern "C" fn d2r_mod_invoke(callback_id: u32, payload_ptr: i32, payload_len: i32) -> i64 {
    if payload_ptr <= 0 || payload_len <= 0 {
        return unchanged_continue();
    }
    let slice = unsafe { core::slice::from_raw_parts(payload_ptr as *const u8, payload_len as usize) };
    let Ok(text) = core::str::from_utf8(slice) else {
        return unchanged_continue();
    };

    match callback_id {
        // 1. Example `table.parse_tsv`: buff Hand Axe durability cell `"28"` -> `"40"` in weapons.txt.
        CB_TABLE_PARSE => {
            if text.contains(r#""table_name":"weapons""#) && text.contains(r#""28""#) {
                let updated = text.replacen(r#""28""#, r#""40""#, 1);
                return return_mutated(updated.into_bytes(), false);
            }
            unchanged_continue()
        }
        // 2. Example `loot.evaluate`: highlight Ber Rune (`r30`) with glow + sound and emit a
        //    custom `"mod:example.loot_scored"` inter-mod hook other mods can listen to.
        CB_LOOT_EVALUATE => {
            if text.contains(r#""item_code":"r30""#) {
                let _ = host_dispatch_custom_hook(
                    "mod:example.loot_scored",
                    br#"{"item_code":"r30","score":100}"#,
                );
                let updated = text
                    .replacen(r#""glow":false"#, r#""glow":true"#, 1)
                    .replacen(r#""highlight_color":null"#, r#""highlight_color":"gold""#, 1)
                    .replacen(r#""sound_cue":null"#, r#""sound_cue":"item_rune""#, 1);
                return return_mutated(updated.into_bytes(), false);
            }
            unchanged_continue()
        }
        // 3. Example `localization.resolve`: rename key `"hax"` to `"Runic Hand Axe"`.
        CB_LOCALIZATION => {
            if text.contains(r#""key":"hax""#) {
                let updated = r#"{"key":"hax","locale":"enUS","text":"Runic Hand Axe"}"#;
                return return_mutated(updated.as_bytes().to_vec(), false);
            }
            unchanged_continue()
        }
        _ => unchanged_continue(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    println!(
        "Compile this example for wasm32-unknown-unknown with:\n\
         rustc --edition 2024 --target wasm32-unknown-unknown --crate-type cdylib -O \
         crates/d2-mod/examples/wasm_guest_mod.rs -o mod.wasm"
    );
}
