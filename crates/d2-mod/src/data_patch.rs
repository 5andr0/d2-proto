//! Declarative `mod.toml` manifests and composable, conflict-aware data patches.
//!
//! Instead of replacing whole `.txt` or `.json` files, data-driven patches target individual
//! `(table, row_key, column)` cells or JSON pointers/keys. Two mods that edit different columns of
//! the same item row (or insert different rows) merge cleanly; same-cell writes compose
//! deterministically by load order and are logged in [`PatchLog`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hooks::{
    AssetParseJson, AssetReadRaw, HookFlow, LocalizationResolve, Phase, PluginId,
    ShaderResolveWgsl, TableParseTsv,
};
use crate::net::OpcodeMask;
use crate::plugin::{LogLevel, ModContext, ModPlugin, PluginMetadata};
use crate::tsv::TsvTable;
use crate::{ModError, ModResult};

fn default_true() -> bool {
    true
}

fn default_version() -> String {
    "0.1.0".to_owned()
}

fn default_key_column() -> String {
    "code".to_owned()
}

fn default_nth() -> usize {
    1
}

/// Execution side targeted by a mod package.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModSide {
    /// Loaded on both client and server (default).
    #[default]
    Both,
    /// Client-only mod (ignored by dedicated/embedded `d2-server`).
    Client,
    /// Server-side mod.
    Server,
}

/// Declarative packet opcode subscriptions in `mod.toml` (`[hooks]`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModHooksConfig {
    /// Client-to-server D2GS opcodes this mod wants to intercept (`0x00..=0xFF`).
    #[serde(default)]
    pub c2s_opcodes: Vec<u8>,
    /// Server-to-client D2GS opcodes this mod wants to intercept (`0x00..=0xFF`).
    #[serde(default)]
    pub s2c_opcodes: Vec<u8>,
}

/// Declarative mod manifest loaded from `mods/<mod-id>/mod.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    /// Minimum compatible version required during D2R mod handshake (defaults to `version`).
    #[serde(default)]
    pub min_version: Option<String>,
    /// Whether joining clients must have this server mod installed at `>= min_version` (default: `true`).
    #[serde(default = "default_true")]
    pub required: bool,
    /// Explicit client-only flag (e.g. visual/shader/ragdoll mods ignored by `d2-server`).
    #[serde(default)]
    pub client_only: bool,
    /// Optional execution scope (`"both"` [default], `"client"`, `"server"`).
    #[serde(default)]
    pub side: ModSide,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub load_order: i32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Optional relative path to a compiled Core WebAssembly module (`*.wasm`).
    #[serde(default)]
    pub wasm_module: Option<String>,
    /// Local capabilities such as `"world.command"`. Peers cannot grant them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    /// Optional name of a compiled-in Rust [`ModPlugin`] registered in [`crate::BuiltinPluginRegistry`].
    #[serde(default)]
    pub builtin_plugin: Option<String>,
    /// Declarative table and JSON patches merged via the hook pipeline.
    #[serde(default)]
    pub data_patches: DataPatches,
    /// Optional whole-file raw asset overrides keyed by virtual `data/...` path.
    #[serde(default)]
    pub raw_overrides: Vec<RawAssetOverride>,
    /// Optional custom WGSL shader overrides keyed by shader slot name.
    #[serde(default)]
    pub shader_overrides: Vec<ShaderOverride>,
    /// Optional localization string overrides keyed by localization key.
    #[serde(default)]
    pub localization_overrides: Vec<LocalizationOverride>,
    /// Optional declarative on-demand D2GS packet opcode subscriptions (`[hooks]`).
    #[serde(default)]
    pub hooks: ModHooksConfig,
}

impl ModManifest {
    /// Parses a `mod.toml` string and validates its plugin ID.
    pub fn parse_toml(input: &str) -> ModResult<Self> {
        let manifest: Self =
            toml::from_str(input).map_err(|e| ModError::Manifest(e.to_string()))?;
        PluginId::new(&manifest.id)?;
        for dep in &manifest.dependencies {
            PluginId::new(dep)?;
        }
        for conflict in &manifest.conflicts {
            PluginId::new(conflict)?;
        }
        Ok(manifest)
    }

    /// Reads and parses a `mod.toml` file from disk.
    pub fn load_from_file(path: &Path) -> ModResult<Self> {
        let raw = std::fs::read_to_string(path)?;
        Self::parse_toml(&raw)
    }

    pub fn has_data_layer(&self) -> bool {
        !self.data_patches.tables.is_empty()
            || !self.data_patches.json.is_empty()
            || !self.raw_overrides.is_empty()
            || !self.shader_overrides.is_empty()
            || !self.localization_overrides.is_empty()
    }

    /// Minimum compatible peer version advertised in `ModManifest` (`0xE9`).
    pub fn effective_min_version(&self) -> &str {
        self.min_version.as_deref().unwrap_or(&self.version)
    }

    /// Returns `true` when explicitly marked client-only (`client_only = true` or `side = "client"`).
    pub fn is_client_only(&self) -> bool {
        self.client_only || self.side == ModSide::Client
    }

    /// Returns `true` if this manifest carries any server-relevant content (table patches,
    /// server raw asset overrides, Wasm module, built-in plugin, or `side = "server"`).
    /// Pure visual/UI/shader/localization mods return `false` so `d2-server` skips them cleanly.
    pub fn has_server_content(&self) -> bool {
        if self.is_client_only() {
            return false;
        }
        if self.side == ModSide::Server
            || !self.data_patches.tables.is_empty()
            || !self.hooks.c2s_opcodes.is_empty()
            || !self.hooks.s2c_opcodes.is_empty()
            || self.wasm_module.is_some()
            || self.builtin_plugin.is_some()
        {
            return true;
        }
        self.raw_overrides
            .iter()
            .any(|r| is_server_raw_asset(&r.virtual_path))
    }

    pub fn to_metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: PluginId::from(self.id.as_str()),
            name: self.name.clone(),
            version: self.version.clone(),
            min_version: self.effective_min_version().to_owned(),
            required: self.required,
            description: self.description.clone(),
            load_order: self.load_order,
            dependencies: self
                .dependencies
                .iter()
                .map(|s| PluginId::from(s.as_str()))
                .collect(),
            conflicts: self
                .conflicts
                .iter()
                .map(|s| PluginId::from(s.as_str()))
                .collect(),
            c2s_opcodes: OpcodeMask::from_opcodes(&self.hooks.c2s_opcodes),
            s2c_opcodes: OpcodeMask::from_opcodes(&self.hooks.s2c_opcodes),
        }
    }
}

fn is_server_raw_asset(virtual_path: &str) -> bool {
    let lower = virtual_path.replace('\\', "/").to_ascii_lowercase();
    lower.contains("data/global/excel/")
        || lower.ends_with(".txt")
        || lower.ends_with(".bin")
        || lower.ends_with(".ds1")
        || lower.ends_with(".dt1")
}

/// Container for declarative table and JSON patches inside `mod.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DataPatches {
    #[serde(default)]
    pub tables: Vec<TablePatch>,
    #[serde(default)]
    pub json: Vec<JsonPatch>,
}

/// Operation applied to a keyed TSV table cell or row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TablePatchOp {
    Set,
    Add,
    Mul,
    Append,
    RemoveRow,
    InsertRow,
}

/// Keyed patch targeting a single D2 Excel `.txt` table row/cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TablePatch {
    /// Table name (`"weapons"`, `"armor"`, `"misc"`, `"skills"`, etc.) or virtual path.
    pub table: String,
    /// Key column name used to locate the target row (default: `"code"`).
    #[serde(default = "default_key_column")]
    pub key_column: String,
    /// Row key value matched in `key_column` (unused for `insert_row`).
    #[serde(default)]
    pub row_key: String,
    /// 1-based occurrence index when multiple rows share the same key (default: `1`).
    #[serde(default = "default_nth")]
    pub nth: usize,
    /// Target column header name (required for `set`, `add`, `mul`, `append`).
    #[serde(default)]
    pub column: Option<String>,
    pub op: TablePatchOp,
    /// String value for `set` / `append` (also accepted as a numeric string for `add` / `mul`).
    #[serde(default)]
    pub value: Option<String>,
    /// Numeric delta/factor for `add` / `mul`.
    #[serde(default)]
    pub number: Option<f64>,
    /// Column->value map for `insert_row`.
    #[serde(default)]
    pub cells: BTreeMap<String, String>,
    /// Optional hook phase override (default: `Phase::Before`).
    #[serde(default)]
    pub phase: Option<Phase>,
    /// Optional hook priority override (default: manifest `load_order`).
    #[serde(default)]
    pub priority: Option<i32>,
}

/// Operation applied to a JSON configuration or string file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JsonPatchOp {
    Set,
    Merge,
    Remove,
    Append,
}

/// Keyed JSON patch supporting both RFC 6901 JSON pointers and D2R string-array key matches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JsonPatch {
    /// Virtual asset path (normalized lowercase, e.g. `"data/local/lng/strings/item-names.json"`).
    pub path: String,
    /// RFC 6901 JSON Pointer (e.g. `"/hud/scale"` or `"/0/enUS"`).
    #[serde(default)]
    pub pointer: Option<String>,
    /// Key value to match inside a D2R JSON array of objects (e.g. `Key = "hax"`).
    #[serde(default)]
    pub match_key: Option<String>,
    /// Field name compared against `match_key` (default: `"Key"`).
    #[serde(default)]
    pub match_field: Option<String>,
    /// Field name to modify on the matched array object (e.g. `"enUS"`).
    #[serde(default)]
    pub field: Option<String>,
    pub op: JsonPatchOp,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub phase: Option<Phase>,
    #[serde(default)]
    pub priority: Option<i32>,
}

/// Raw byte override for an asset virtual path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawAssetOverride {
    pub virtual_path: String,
    pub file_path: String,
    #[serde(default)]
    pub priority: Option<i32>,
}

/// Custom WGSL shader override for a named engine/client shader slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShaderOverride {
    pub slot: String,
    #[serde(default)]
    pub wgsl_path: Option<String>,
    #[serde(default)]
    pub wgsl: Option<String>,
    #[serde(default)]
    pub priority: Option<i32>,
}

/// Declarative localization override registered onto `localization.resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalizationOverride {
    pub key: String,
    /// Optional locale filter (e.g. `"enUS"`); when omitted, applies to all locales.
    #[serde(default)]
    pub locale: Option<String>,
    pub text: String,
    #[serde(default)]
    pub priority: Option<i32>,
}

/// Classification of two mods writing the same `(table, row, column)` cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatchConflictKind {
    /// Later mod replaced the cell value (`Set` over an earlier mod's write).
    Override,
    /// Later mod composed on top of an earlier mod's write (`Add`, `Mul`, or `Append`).
    Composed,
}

/// Deterministic provenance record emitted whenever two distinct mods write the same cell.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatchConflict {
    pub target: String,
    pub previous_mod: PluginId,
    pub current_mod: PluginId,
    pub kind: PatchConflictKind,
    pub previous_value: String,
    pub new_value: String,
}

/// Shared conflict & provenance log across all active [`DataPatchPlugin`] instances.
#[derive(Clone, Debug, Default)]
pub struct PatchLog {
    inner: Arc<Mutex<PatchLogInner>>,
}

#[derive(Debug, Default)]
struct PatchLogInner {
    owners: HashMap<String, (PluginId, String)>,
    conflicts: Vec<PatchConflict>,
}

impl PatchLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_write(
        &self,
        target_key: String,
        mod_id: &PluginId,
        new_value: &str,
        composing: bool,
    ) -> Option<PatchConflict> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conflict = if let Some((prev_mod, prev_val)) = guard.owners.get(&target_key) {
            if prev_mod != mod_id {
                let c = PatchConflict {
                    target: target_key.clone(),
                    previous_mod: prev_mod.clone(),
                    current_mod: mod_id.clone(),
                    kind: if composing {
                        PatchConflictKind::Composed
                    } else {
                        PatchConflictKind::Override
                    },
                    previous_value: prev_val.clone(),
                    new_value: new_value.to_owned(),
                };
                guard.conflicts.push(c.clone());
                Some(c)
            } else {
                None
            }
        } else {
            None
        };
        guard
            .owners
            .insert(target_key, (mod_id.clone(), new_value.to_owned()));
        conflict
    }

    pub fn conflicts(&self) -> Vec<PatchConflict> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .conflicts
            .clone()
    }

    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.owners.clear();
        guard.conflicts.clear();
    }
}

/// Built-in [`ModPlugin`] that executes declarative `mod.toml` patches by registering onto the
/// standard `table.parse_tsv`, `asset.parse_json`, `asset.read_raw`, and `shader.resolve_wgsl`
/// hooks.
pub struct DataPatchPlugin {
    manifest: ModManifest,
    mod_dir: Option<PathBuf>,
    patch_log: PatchLog,
}

impl DataPatchPlugin {
    pub fn new(manifest: ModManifest, mod_dir: Option<PathBuf>, patch_log: PatchLog) -> Self {
        Self {
            manifest,
            mod_dir,
            patch_log,
        }
    }
}

impl ModPlugin for DataPatchPlugin {
    fn metadata(&self) -> PluginMetadata {
        self.manifest.to_metadata()
    }

    fn on_enable(&mut self, ctx: &mut ModContext) -> ModResult<()> {
        let default_prio = self.manifest.load_order;
        let plugin_id = ctx.plugin_id().clone();
        let logger = Arc::clone(ctx.logger());

        // 1. Register TSV table patches grouped by (phase, priority).
        let mut table_groups: BTreeMap<(Phase, i32), Vec<TablePatch>> = BTreeMap::new();
        for patch in &self.manifest.data_patches.tables {
            let phase = patch.phase.unwrap_or(Phase::Before);
            let prio = patch.priority.unwrap_or(default_prio);
            table_groups
                .entry((phase, prio))
                .or_default()
                .push(patch.clone());
        }
        for ((phase, prio), patches) in table_groups {
            let log = self.patch_log.clone();
            let pid = plugin_id.clone();
            let logger = Arc::clone(&logger);
            ctx.register_hook::<TableParseTsv, _>(phase, prio, move |payload| {
                let target_table = payload.table_name.to_ascii_lowercase();
                for patch in &patches {
                    if TsvTable::table_name_from_path(&patch.table) != target_table {
                        continue;
                    }
                    apply_table_patch(&mut payload.table, &target_table, patch, &pid, &log, &*logger);
                }
                HookFlow::Continue
            });
        }

        // 2. Register JSON patches grouped by (phase, priority).
        let mut json_groups: BTreeMap<(Phase, i32), Vec<JsonPatch>> = BTreeMap::new();
        for patch in &self.manifest.data_patches.json {
            let phase = patch.phase.unwrap_or(Phase::Before);
            let prio = patch.priority.unwrap_or(default_prio);
            json_groups
                .entry((phase, prio))
                .or_default()
                .push(patch.clone());
        }
        for ((phase, prio), patches) in json_groups {
            let log = self.patch_log.clone();
            let pid = plugin_id.clone();
            let logger = Arc::clone(&logger);
            ctx.register_hook::<AssetParseJson, _>(phase, prio, move |payload| {
                let norm = normalize_virtual_path(&payload.path);
                for patch in &patches {
                    let patch_norm = normalize_virtual_path(&patch.path);
                    if norm != patch_norm && !norm.ends_with(&patch_norm) {
                        continue;
                    }
                    apply_json_patch(&mut payload.value, &norm, patch, &pid, &log, &*logger);
                }
                HookFlow::Continue
            });
        }

        // 3. Register raw asset overrides.
        for ov in &self.manifest.raw_overrides {
            let target_path = normalize_virtual_path(&ov.virtual_path);
            let file_path = resolve_mod_file(self.mod_dir.as_deref(), &ov.file_path)?;
            let prio = ov.priority.unwrap_or(default_prio);
            let logger = Arc::clone(&logger);
            let pid = plugin_id.clone();
            ctx.register_hook::<AssetReadRaw, _>(Phase::Replace, prio, move |payload| {
                if normalize_virtual_path(&payload.path) == target_path {
                    match std::fs::read(&file_path) {
                        Ok(bytes) => payload.bytes = bytes,
                        Err(err) => logger.log(
                            pid.as_str(),
                            LogLevel::Error,
                            &format!("failed to read raw override '{}': {err}", file_path.display()),
                        ),
                    }
                }
                HookFlow::Continue
            });
        }

        // 4. Register WGSL shader overrides.
        for ov in &self.manifest.shader_overrides {
            let slot = ov.slot.clone();
            let wgsl_source = if let Some(inline) = &ov.wgsl {
                inline.clone()
            } else if let Some(rel) = &ov.wgsl_path {
                let full = resolve_mod_file(self.mod_dir.as_deref(), rel)?;
                std::fs::read_to_string(&full).map_err(|e| {
                    ModError::Asset(format!("failed to read shader override '{}': {e}", full.display()))
                })?
            } else {
                return Err(ModError::Manifest(format!(
                    "shader override for slot '{}' requires either 'wgsl' or 'wgsl_path'",
                    ov.slot
                )));
            };
            let prio = ov.priority.unwrap_or(default_prio);
            ctx.register_hook::<ShaderResolveWgsl, _>(Phase::Replace, prio, move |payload| {
                if payload.slot == slot {
                    payload.wgsl = wgsl_source.clone();
                }
                HookFlow::Continue
            });
        }

        // 5. Register localization overrides grouped by priority.
        let mut loc_groups: BTreeMap<i32, Vec<LocalizationOverride>> = BTreeMap::new();
        for ov in &self.manifest.localization_overrides {
            let prio = ov.priority.unwrap_or(default_prio);
            loc_groups.entry(prio).or_default().push(ov.clone());
        }
        for (prio, overrides) in loc_groups {
            ctx.register_hook::<LocalizationResolve, _>(Phase::Replace, prio, move |payload| {
                for ov in &overrides {
                    if payload.key != ov.key {
                        continue;
                    }
                    if let Some(target_locale) = &ov.locale {
                        if !payload.locale.eq_ignore_ascii_case(target_locale) {
                            continue;
                        }
                    }
                    payload.text = Some(ov.text.clone());
                }
                HookFlow::Continue
            });
        }

        Ok(())
    }
}

fn resolve_mod_file(mod_dir: Option<&Path>, rel: &str) -> ModResult<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(ModError::Manifest(format!(
            "mod file path '{rel}' must be relative and stay inside the mod directory"
        )));
    }
    match mod_dir {
        Some(dir) => Ok(dir.join(rel_path)),
        None => Ok(rel_path.to_path_buf()),
    }
}

pub(crate) fn normalize_virtual_path(path: &str) -> String {
    let s = path.replace('\\', "/").to_ascii_lowercase();
    s.strip_prefix("data:")
        .unwrap_or(&s)
        .trim_start_matches('/')
        .to_owned()
}

fn parse_numeric_operand(patch: &TablePatch) -> Option<f64> {
    patch
        .number
        .or_else(|| patch.value.as_deref().and_then(|s| s.trim().parse::<f64>().ok()))
}

fn format_table_number(val: f64, prefer_int: bool) -> String {
    if prefer_int || (val.fract().abs() < 1e-9 && val.abs() < 1e15) {
        format!("{}", val.round() as i64)
    } else {
        let s = format!("{val:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

fn apply_table_patch(
    table: &mut TsvTable,
    table_name: &str,
    patch: &TablePatch,
    plugin_id: &PluginId,
    patch_log: &PatchLog,
    logger: &dyn crate::plugin::ModLogger,
) {
    match patch.op {
        TablePatchOp::InsertRow => {
            table.insert_row(&patch.cells);
            let target = format!(
                "{table_name}[insert:{}]",
                patch
                    .cells
                    .get(&patch.key_column)
                    .map(String::as_str)
                    .unwrap_or("*")
            );
            patch_log.record_write(target, plugin_id, "inserted", false);
        }
        TablePatchOp::RemoveRow => {
            if let Some(row_idx) =
                table.find_row_index_nth(&patch.key_column, &patch.row_key, patch.nth)
            {
                table.remove_row(row_idx);
                let target = format!("{table_name}[{}={}]", patch.key_column, patch.row_key);
                if let Some(conflict) = patch_log.record_write(target, plugin_id, "removed", false) {
                    log_conflict(logger, &conflict);
                }
            }
        }
        TablePatchOp::Set | TablePatchOp::Add | TablePatchOp::Mul | TablePatchOp::Append => {
            let Some(col) = patch.column.as_deref() else {
                logger.log(
                    plugin_id.as_str(),
                    LogLevel::Warn,
                    &format!("table patch on '{table_name}' missing 'column'"),
                );
                return;
            };
            let Some(row_idx) =
                table.find_row_index_nth(&patch.key_column, &patch.row_key, patch.nth)
            else {
                return;
            };
            let Some(current) = table.get_cell(row_idx, col).map(str::to_owned) else {
                return;
            };

            let (new_val, composing) = match patch.op {
                TablePatchOp::Set => (patch.value.clone().unwrap_or_default(), false),
                TablePatchOp::Append => {
                    let suffix = patch.value.as_deref().unwrap_or("");
                    (format!("{current}{suffix}"), true)
                }
                TablePatchOp::Add => {
                    let Some(delta) = parse_numeric_operand(patch) else {
                        return;
                    };
                    let base: f64 = current.trim().parse().unwrap_or(0.0);
                    let prefer_int = !current.contains('.') && delta.fract().abs() < 1e-9;
                    (format_table_number(base + delta, prefer_int), true)
                }
                TablePatchOp::Mul => {
                    let Some(factor) = parse_numeric_operand(patch) else {
                        return;
                    };
                    let base: f64 = current.trim().parse().unwrap_or(0.0);
                    let prefer_int = !current.contains('.');
                    (format_table_number(base * factor, prefer_int), true)
                }
                TablePatchOp::RemoveRow | TablePatchOp::InsertRow => unreachable!(),
            };

            if table.set_cell(row_idx, col, new_val.clone()) {
                let target = format!(
                    "{table_name}[{}={}].{}",
                    patch.key_column.to_ascii_lowercase(),
                    patch.row_key.to_ascii_lowercase(),
                    col.to_ascii_lowercase()
                );
                if let Some(conflict) =
                    patch_log.record_write(target, plugin_id, &new_val, composing)
                {
                    log_conflict(logger, &conflict);
                }
            }
        }
    }
}

fn apply_json_patch(
    root: &mut Value,
    norm_path: &str,
    patch: &JsonPatch,
    plugin_id: &PluginId,
    patch_log: &PatchLog,
    logger: &dyn crate::plugin::ModLogger,
) {
    // Path 1: D2R string-array keyed entry match (`[{ "Key": "hax", "enUS": "..." }, ...]`).
    if let Some(match_key) = patch.match_key.as_deref() {
        let match_field = patch.match_field.as_deref().unwrap_or("Key");
        let Some(arr) = root.as_array_mut() else {
            return;
        };
        let Some(entry) = arr.iter_mut().find(|item| {
            item.get(match_field)
                .and_then(Value::as_str)
                .is_some_and(|k| k == match_key)
        }) else {
            return;
        };
        let Some(obj) = entry.as_object_mut() else {
            return;
        };
        if let Some(field) = patch.field.as_deref() {
            let target = format!("{norm_path}[{match_field}={match_key}].{field}");
            match patch.op {
                JsonPatchOp::Set => {
                    if let Some(val) = patch.value.clone() {
                        let rendered = val.to_string();
                        obj.insert(field.to_owned(), val);
                        if let Some(c) = patch_log.record_write(target, plugin_id, &rendered, false)
                        {
                            log_conflict(logger, &c);
                        }
                    }
                }
                JsonPatchOp::Remove => {
                    obj.remove(field);
                    if let Some(c) = patch_log.record_write(target, plugin_id, "removed", false) {
                        log_conflict(logger, &c);
                    }
                }
                JsonPatchOp::Append => {
                    if let (Some(Value::String(cur)), Some(Value::String(sfx))) =
                        (obj.get_mut(field), patch.value.as_ref())
                    {
                        cur.push_str(sfx);
                        let rendered = cur.clone();
                        if let Some(c) = patch_log.record_write(target, plugin_id, &rendered, true)
                        {
                            log_conflict(logger, &c);
                        }
                    }
                }
                JsonPatchOp::Merge => {
                    if let (Some(cur), Some(val)) = (obj.get_mut(field), patch.value.as_ref()) {
                        json_deep_merge(cur, val);
                        let rendered = cur.to_string();
                        if let Some(c) = patch_log.record_write(target, plugin_id, &rendered, true)
                        {
                            log_conflict(logger, &c);
                        }
                    }
                }
            }
        }
        return;
    }

    // Path 2: RFC 6901 JSON Pointer.
    let pointer = patch.pointer.as_deref().unwrap_or("");
    let target = format!("{norm_path}#{pointer}");
    match patch.op {
        JsonPatchOp::Set => {
            if let Some(val) = patch.value.clone() {
                let rendered = val.to_string();
                if set_json_pointer(root, pointer, val) {
                    if let Some(c) = patch_log.record_write(target, plugin_id, &rendered, false) {
                        log_conflict(logger, &c);
                    }
                }
            }
        }
        JsonPatchOp::Merge => {
            if let Some(val) = patch.value.as_ref() {
                let slot = if pointer.is_empty() {
                    Some(root)
                } else {
                    root.pointer_mut(pointer)
                };
                if let Some(slot) = slot {
                    json_deep_merge(slot, val);
                    let rendered = slot.to_string();
                    if let Some(c) = patch_log.record_write(target, plugin_id, &rendered, true) {
                        log_conflict(logger, &c);
                    }
                }
            }
        }
        JsonPatchOp::Append => {
            if let Some(val) = patch.value.clone() {
                let slot = if pointer.is_empty() {
                    Some(root)
                } else {
                    root.pointer_mut(pointer)
                };
                if let Some(slot) = slot {
                    match (slot, val) {
                        (Value::Array(arr), v) => {
                            arr.push(v);
                            if let Some(c) =
                                patch_log.record_write(target, plugin_id, "appended", true)
                            {
                                log_conflict(logger, &c);
                            }
                        }
                        (Value::String(s), Value::String(sfx)) => {
                            s.push_str(&sfx);
                            let rendered = s.clone();
                            if let Some(c) =
                                patch_log.record_write(target, plugin_id, &rendered, true)
                            {
                                log_conflict(logger, &c);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        JsonPatchOp::Remove => {
            if remove_json_pointer(root, pointer) {
                if let Some(c) = patch_log.record_write(target, plugin_id, "removed", false) {
                    log_conflict(logger, &c);
                }
            }
        }
    }
}

fn unescape_pointer_token(token: &str) -> String {
    token.replace("~1", "/").replace("~0", "~")
}

fn split_pointer(pointer: &str) -> Option<Vec<String>> {
    if pointer.is_empty() {
        return Some(Vec::new());
    }
    let rest = pointer.strip_prefix('/')?;
    Some(rest.split('/').map(unescape_pointer_token).collect())
}

fn set_json_pointer(root: &mut Value, pointer: &str, value: Value) -> bool {
    let Some(tokens) = split_pointer(pointer) else {
        return false;
    };
    if tokens.is_empty() {
        *root = value;
        return true;
    }
    let mut cur = root;
    for token in &tokens[..tokens.len() - 1] {
        match cur {
            Value::Object(map) => {
                cur = map
                    .entry(token.clone())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
            }
            Value::Array(arr) => {
                let Ok(idx) = token.parse::<usize>() else {
                    return false;
                };
                let Some(next) = arr.get_mut(idx) else {
                    return false;
                };
                cur = next;
            }
            _ => return false,
        }
    }
    let last = &tokens[tokens.len() - 1];
    match cur {
        Value::Object(map) => {
            map.insert(last.clone(), value);
            true
        }
        Value::Array(arr) => {
            if last == "-" {
                arr.push(value);
                true
            } else if let Ok(idx) = last.parse::<usize>() {
                if idx < arr.len() {
                    arr[idx] = value;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        }
        _ => false,
    }
}

fn remove_json_pointer(root: &mut Value, pointer: &str) -> bool {
    let Some(tokens) = split_pointer(pointer) else {
        return false;
    };
    if tokens.is_empty() {
        return false;
    }
    let mut cur = root;
    for token in &tokens[..tokens.len() - 1] {
        match cur {
            Value::Object(map) => {
                let Some(next) = map.get_mut(token) else {
                    return false;
                };
                cur = next;
            }
            Value::Array(arr) => {
                let Ok(idx) = token.parse::<usize>() else {
                    return false;
                };
                let Some(next) = arr.get_mut(idx) else {
                    return false;
                };
                cur = next;
            }
            _ => return false,
        }
    }
    let last = &tokens[tokens.len() - 1];
    match cur {
        Value::Object(map) => map.remove(last).is_some(),
        Value::Array(arr) => {
            if let Ok(idx) = last.parse::<usize>() {
                if idx < arr.len() {
                    arr.remove(idx);
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

fn json_deep_merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t_map), Value::Object(p_map)) => {
            for (k, v) in p_map {
                match t_map.get_mut(k) {
                    Some(existing) => json_deep_merge(existing, v),
                    None => {
                        t_map.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (t, p) => *t = p.clone(),
    }
}

fn log_conflict(logger: &dyn crate::plugin::ModLogger, conflict: &PatchConflict) {
    let verb = match conflict.kind {
        PatchConflictKind::Override => "overwrote",
        PatchConflictKind::Composed => "composed onto",
    };
    logger.log(
        conflict.current_mod.as_str(),
        LogLevel::Info,
        &format!(
            "patch {verb} '{}' previously modified by '{}' ('{}' -> '{}')",
            conflict.target, conflict.previous_mod, conflict.previous_value, conflict.new_value
        ),
    );
}
