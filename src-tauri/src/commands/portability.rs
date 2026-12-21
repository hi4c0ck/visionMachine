//! S5 portability + storage commands: project zip export/import, storage
//! usage accounting, DB-backup deletion, and opening the data folder.
//!
//! The Tauri commands are thin wrappers (sibling style: `State<'_, AppState>`,
//! `state.db.lock().await`); the real work lives in `pub async fn`s taking
//! `&Database` so tests can call them directly without a Tauri state.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{Column, Row, TypeInfo};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tauri::State;
use uuid::Uuid;

use crate::storage::db::Database;
use crate::AppState;

/// Prefix of the pre-migration / version-stamp DB backups that live next to
/// the database file (`visionmachine.db.bak-<unix-ts>`; see db.rs).
const BACKUP_PREFIX: &str = "visionmachine.db.bak-";

// ── Command I/O types ───────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct ExportProjectZipInput {
    pub project_id: String,
    pub dest_path: String,
}

#[derive(Debug, Serialize)]
pub struct ExportReport {
    pub bytes: u64,
    pub files: u64,
    pub sessions: u64,
}

#[derive(Deserialize)]
pub struct ImportProjectZipInput {
    pub zip_path: String,
    pub profile_id: String,
}

#[derive(Debug, Serialize)]
pub struct ImportReport {
    pub project_id: String,
    pub sessions: u64,
}

#[derive(Debug, Serialize)]
pub struct BackupInfo {
    pub name: String,
    pub bytes: u64,
    pub modified_unix: u64,
}

#[derive(Debug, Serialize)]
pub struct ProjectUsage {
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct StorageUsage {
    pub db_bytes: u64,
    pub data_dir: String,
    pub backups: Vec<BackupInfo>,
    pub projects: Vec<ProjectUsage>,
    pub total_bytes: u64,
}

#[derive(Deserialize)]
pub struct DeleteDbBackupInput {
    pub name: String,
}

// ── Small helpers ───────────────────────────────────────────────────────────

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Parent directory of the live DB file (where backups live), if known.
fn data_dir(db: &Database) -> Option<PathBuf> {
    db.db_file_path()
        .and_then(|p| Path::new(p).parent().map(|d| d.to_path_buf()))
}

/// Recursively collect regular files under `root` (symlinks skipped),
/// sorted by path for deterministic zip entry order.
fn collect_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                walk(&path, out);
            } else if ft.is_file() {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    if root.is_dir() {
        walk(root, &mut out);
    }
    out.sort();
    out
}

/// Recursive byte size of a media tree (0 when missing/empty).
fn dir_bytes(root: &Path) -> u64 {
    collect_files(root)
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

/// Convert one SQLite row to a JSON object (`column name -> value`), decoding
/// per the column's declared type so TEXT numerics stay strings.
fn row_to_json(row: &sqlx::sqlite::SqliteRow) -> Value {
    let mut map = Map::new();
    for (i, col) in row.columns().iter().enumerate() {
        let name = col.name().to_string();
        let type_name = col.type_info().name().to_ascii_uppercase();
        let value: Value = match type_name.as_str() {
            "INTEGER" => row
                .try_get::<Option<i64>, _>(i)
                .ok()
                .flatten()
                .map(Value::from)
                .unwrap_or(Value::Null),
            "REAL" => row
                .try_get::<Option<f64>, _>(i)
                .ok()
                .flatten()
                .map(|v| json!(v))
                .unwrap_or(Value::Null),
            _ => row
                .try_get::<Option<String>, _>(i)
                .ok()
                .flatten()
                .map(Value::String)
                .unwrap_or(Value::Null),
        };
        map.insert(name, value);
    }
    Value::Object(map)
}

// ── Export ──────────────────────────────────────────────────────────────────

/// Export a project (rows + media tree) to `dest_path` as a zip:
/// `manifest.json` at the root plus `media/<relpath>` for every file under
/// the project's `directory_path`. Written atomically via `<dest>.tmp`.
pub async fn run_export_project_zip(
    db: &Database,
    project_id: &str,
    dest_path: &str,
) -> Result<ExportReport, String> {
    let project_row = sqlx::query(
        "SELECT * FROM projects WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(project_id)
    .fetch_optional(&db.pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("Project not found (or in trash): {project_id}"))?;
    let project = row_to_json(&project_row);
    let root_string: String = project
        .get("directory_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let session_rows = sqlx::query(
        "SELECT * FROM sessions WHERE project_id = ? AND deleted_at IS NULL ORDER BY created_at",
    )
    .bind(project_id)
    .fetch_all(&db.pool)
    .await
    .map_err(|e| e.to_string())?;
    let sessions: Vec<Value> = session_rows.iter().map(row_to_json).collect();

    // Composer config blobs, keyed by (old) session id; null when absent.
    let mut composers: BTreeMap<String, Value> = BTreeMap::new();
    // Final-cut slices (R7 Cut tab), keyed by (old) session id; a separate
    // piece — the cut JSON document, null when the session has none.
    let mut final_cuts: BTreeMap<String, Value> = BTreeMap::new();
    for s in &sessions {
        let sid = s.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let config: Option<String> = sqlx::query_scalar(
            "SELECT config_json FROM composers WHERE session_id = ?",
        )
        .bind(sid)
        .fetch_optional(&db.pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
        composers.insert(
            sid.to_string(),
            config.map(Value::String).unwrap_or(Value::Null),
        );
        let cut: Option<String> = sqlx::query_scalar(
            "SELECT final_cut_json FROM composers WHERE session_id = ?",
        )
        .bind(sid)
        .fetch_optional(&db.pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
        final_cuts.insert(
            sid.to_string(),
            match cut {
                Some(raw) => raw
                    .parse::<Value>()
                    .unwrap_or(Value::Null),
                None => Value::Null,
            },
        );
    }

    let manifest = json!({
        "format": "visionmachine-project",
        "version": 1,
        "exported_at": unix_now(),
        "project": project,
        "sessions": sessions,
        "composers": composers,
        "finalCuts": final_cuts,
    });
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|e| format!("Failed to serialize manifest: {e}"))?;

    // Media files under the project root (director flow docs included —
    // they live under <root>/<session>/flow/).
    let media_files: Vec<(PathBuf, String)> = if root_string.is_empty() {
        Vec::new()
    } else {
        let root = PathBuf::from(&root_string);
        collect_files(&root)
            .into_iter()
            .filter_map(|p| {
                let rel = p.strip_prefix(&root).ok()?;
                let rel_slash = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                Some((p, format!("media/{rel_slash}")))
            })
            .collect()
    };

    // Atomic write: serialize fully to "<dest>.tmp", then rename over dest.
    let dest = PathBuf::from(dest_path);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create destination dir: {e}"))?;
        }
    }
    let mut tmp_os = dest.clone().into_os_string();
    tmp_os.push(".tmp");
    let tmp_path = PathBuf::from(tmp_os);

    let file = std::fs::File::create(&tmp_path)
        .map_err(|e| format!("Failed to create {}: {e}", tmp_path.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("manifest.json", options.clone())
        .map_err(|e| format!("Failed to start manifest entry: {e}"))?;
    zip.write_all(&manifest_bytes)
        .map_err(|e| format!("Failed to write manifest: {e}"))?;

    let mut file_count: u64 = 0;
    for (path, entry_name) in &media_files {
        zip.start_file(entry_name.clone(), options.clone())
            .map_err(|e| format!("Failed to start entry {entry_name}: {e}"))?;
        let mut f = std::fs::File::open(path)
            .map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
        std::io::copy(&mut f, &mut zip)
            .map_err(|e| format!("Failed to write {entry_name}: {e}"))?;
        file_count += 1;
    }
    zip.finish()
        .map_err(|e| format!("Failed to finalize zip: {e}"))?;

    match std::fs::rename(&tmp_path, &dest) {
        Ok(()) => {}
        Err(e) => {
            // Windows rename may refuse to replace an existing dest.
            let _ = std::fs::remove_file(&dest);
            std::fs::rename(&tmp_path, &dest)
                .map_err(|e2| format!("Failed to move {tmp_path:?} into place ({e}; {e2})"))?;
        }
    }
    let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
    Ok(ExportReport {
        bytes,
        files: file_count,
        sessions: sessions_len(&manifest),
    })
}

fn sessions_len(manifest: &Value) -> u64 {
    manifest
        .get("sessions")
        .and_then(|v| v.as_array())
        .map(|a| a.len() as u64)
        .unwrap_or(0)
}

// ── Import ──────────────────────────────────────────────────────────────────

/// Reject absolute entries and any `..` component (zip-slip guard). Both
/// `/` and `\` count as separators here, and a leading `X:` (Windows drive)
/// is absolute too.
fn validate_entry_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    if name.starts_with('/') || name.starts_with('\\') {
        return Err(format!("Unsafe zip entry (absolute path): {name}"));
    }
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(format!("Unsafe zip entry (absolute path): {name}"));
    }
    for part in name.split(['/', '\\']) {
        if part == ".." {
            return Err(format!("Unsafe zip entry (path traversal): {name}"));
        }
    }
    Ok(())
}

/// The separator-flipped twin of a stored path (`\` <-> `/`).
fn flip_separators(p: &str) -> String {
    p.chars()
        .map(|c| match c {
            '\\' => '/',
            '/' => '\\',
            other => other,
        })
        .collect()
}

/// Recursively replace every occurrence of the old root (and its flipped
/// twin) inside string values with the new root.
fn rewrite_paths_in_value(v: &mut Value, old_variants: &[String], new_root: &str) {
    match v {
        Value::String(s) => {
            for old in old_variants {
                if !old.is_empty() && s.contains(old.as_str()) {
                    *s = s.replace(old.as_str(), new_root);
                }
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                rewrite_paths_in_value(item, old_variants, new_root);
            }
        }
        Value::Object(map) => {
            for val in map.values_mut() {
                rewrite_paths_in_value(val, old_variants, new_root);
            }
        }
        _ => {}
    }
}

/// Rewrite a stored JSON blob (composer config / pipes_json / ...): paths
/// pointing at the old project root are repointed at the new root. Absolute
/// references outside the old root are left untouched — they may be
/// intentional user picks. Structured rewrite first (JSON string values are
/// unescaped there); textual fallback for unparseable blobs, covering both
/// raw and JSON-escaped (`\\`) separator spellings.
fn rewrite_paths_in_json_text(raw: &str, old_root: &str, new_root: &str) -> String {
    if old_root.is_empty() {
        return raw.to_string();
    }
    let variants = [old_root.to_string(), flip_separators(old_root)];
    if let Ok(mut v) = serde_json::from_str::<Value>(raw) {
        rewrite_paths_in_value(&mut v, &variants, new_root);
        return v.to_string();
    }
    let mut s = raw.to_string();
    for old in &variants {
        if !old.is_empty() {
            s = s.replace(old, new_root);
            let escaped = old.replace('\\', "\\\\");
            if escaped != *old {
                let new_escaped = new_root.replace('\\', "\\\\");
                s = s.replace(&escaped, &new_escaped);
            }
        }
    }
    s
}

/// Rewrite a composer config blob for import: repoint old-root paths and
/// remap the embedded session id (`id` / `sessionId`) to the new session.
/// Pipe ids inside the blob stay unchanged — they are scoped per session.
fn rewrite_composer_config(raw: &str, old_root: &str, new_root: &str, new_session: &str) -> String {
    let rewritten = rewrite_paths_in_json_text(raw, old_root, new_root);
    if let Ok(mut v) = serde_json::from_str::<Value>(&rewritten) {
        if let Some(obj) = v.as_object_mut() {
            for key in ["id", "sessionId", "session_id"] {
                if obj.contains_key(key) {
                    obj.insert(key.to_string(), Value::String(new_session.to_string()));
                }
            }
        }
        return v.to_string();
    }
    rewritten
}

/// Default media root for an imported project, mirroring the frontend
/// project-creation default (`<home>/VisionMachine/<profile>/Projects/
/// <project name>`, see Workspace.svelte `handleCreateProject`) — with a
/// uniqueness suffix when that directory already exists so an import can
/// never merge into (or later delete) an unrelated project's tree.
async fn default_import_root(
    db: &Database,
    profile_id: &str,
    project_id: &str,
    project_name: &str,
) -> PathBuf {
    let profile_name: Option<String> = sqlx::query_scalar(
        "SELECT name FROM profiles WHERE id = ?",
    )
    .bind(profile_id)
    .fetch_optional(&db.pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let profile_layer =
        crate::commands::generation::sanitize_dir_name(profile_name.as_deref().unwrap_or("default"));
    let base = match dirs::home_dir() {
        Some(home) => home
            .join("VisionMachine")
            .join(&profile_layer)
            .join("Projects"),
        None => std::env::temp_dir()
            .join("visionmachine")
            .join("Projects"),
    };
    let leaf = crate::commands::generation::sanitize_dir_name(project_name);
    let candidate = base.join(&leaf);
    if !candidate.exists() {
        return candidate;
    }
    let short = &project_id[..project_id.len().min(8)];
    let uniquified = base.join(format!("{leaf}-{short}"));
    if !uniquified.exists() {
        return uniquified;
    }
    base.join(format!("{leaf}-{project_id}"))
}

/// Import a project zip (see `export_project_zip`) into `profile_id`.
/// Media is extracted first; session/composer rows land in one transaction.
/// On any failure after the project row exists, the row (cascade) and the
/// extracted tree are removed, so a failed import leaves nothing behind.
pub async fn run_import_project_zip(
    db: &Database,
    zip_path: &str,
    profile_id: &str,
) -> Result<ImportReport, String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("Failed to open {zip_path}: {e}"))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| format!("Failed to read zip {zip_path}: {e}"))?;

    // Validate every entry name before any side effect (zip-slip guard).
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        validate_entry_name(entry.name())?;
    }

    // Manifest.
    let mut manifest_text = String::new();
    {
        let mut entry = archive
            .by_name("manifest.json")
            .map_err(|_| "Zip has no manifest.json".to_string())?;
        entry
            .read_to_string(&mut manifest_text)
            .map_err(|e| format!("Failed to read manifest.json: {e}"))?;
    }
    let manifest: Value = serde_json::from_str(&manifest_text)
        .map_err(|e| format!("Invalid manifest.json: {e}"))?;
    if manifest.get("format").and_then(|v| v.as_str()) != Some("visionmachine-project") {
        return Err("Not a VisionMachine project export (bad manifest format)".to_string());
    }
    if manifest.get("version").and_then(|v| v.as_i64()) != Some(1) {
        return Err("Unsupported project export version".to_string());
    }
    let project_obj = manifest
        .get("project")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "Manifest is missing the project object".to_string())?;
    let old_root: String = project_obj
        .get("directory_path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let base_name: String = project_obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Imported project")
        .trim()
        .to_string();
    let base_name = if base_name.is_empty() {
        "Imported project".to_string()
    } else {
        base_name
    };
    let sessions_arr: Vec<Value> = manifest
        .get("sessions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let composers_obj: Map<String, Value> = manifest
        .get("composers")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    // Final-cut slices (R7 Cut tab), keyed by (old) session id — a separate
    // piece in the manifest; absent in legacy zips so an empty map means
    // "no cut was carried" (the import skips it).
    let final_cuts_obj: Map<String, Value> = manifest
        .get("finalCuts")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    // Name clash within the target profile: append " (imported)".
    let clash: bool = sqlx::query_scalar(
        "SELECT COUNT(*) > 0 FROM projects WHERE profile_id = ? AND name = ? AND deleted_at IS NULL",
    )
    .bind(profile_id)
    .bind(&base_name)
    .fetch_one(&db.pool)
    .await
    .map_err(|e| e.to_string())?;
    let final_name = if clash {
        format!("{base_name} (imported)")
    } else {
        base_name.clone()
    };

    // `create_project` binds the directory path verbatim (no defaulting —
    // callers pass None -> NULL), so pass None here and set the derived
    // root explicitly in the import transaction below.
    let project_id = db
        .create_project(profile_id, &final_name, None)
        .await?;
    let new_root = default_import_root(db, profile_id, &project_id, &final_name).await;
    let new_root_string = new_root.to_string_lossy().into_owned();

    let import_result: Result<u64, String> = async {
        std::fs::create_dir_all(&new_root)
            .map_err(|e| format!("Failed to create import root {}: {e}", new_root.display()))?;

        // Extract media/* under the new root first.
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
            let name = entry.name().to_string();
            let Some(rel) = name.strip_prefix("media/") else {
                continue;
            };
            if rel.is_empty() {
                continue;
            }
            validate_entry_name(rel)?;
            let mut target = new_root.clone();
            for part in rel.split('/') {
                if part.is_empty() || part == "." {
                    continue;
                }
                target.push(part);
            }
            if entry.is_dir() {
                std::fs::create_dir_all(&target)
                    .map_err(|e| format!("Failed to create {}: {e}", target.display()))?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
            }
            // Stream to disk (media can be large videos — never buffer in RAM).
            let mut out = std::fs::File::create(&target)
                .map_err(|e| format!("Failed to create {}: {e}", target.display()))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Failed to write entry {name}: {e}"))?;
        }

        // Which columns does this DB's sessions table actually have?
        let actual_cols: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('sessions')")
                .fetch_all(&db.pool)
                .await
                .map_err(|e| e.to_string())?;

        let mut tx = db.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE projects SET directory_path = ? WHERE id = ?")
            .bind(&new_root_string)
            .bind(&project_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        let mut imported: u64 = 0;
        for session in &sessions_arr {
            let Some(obj) = session.as_object() else {
                continue;
            };
            let old_session_id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let new_session_id = Uuid::new_v4().to_string();

            let mut cols: Vec<String> = vec![
                "id".to_string(),
                "project_id".to_string(),
                "directory_path".to_string(),
            ];
            let mut values: Vec<Value> = vec![
                Value::String(new_session_id.clone()),
                Value::String(project_id.clone()),
                Value::String(new_root_string.clone()),
            ];
            for (key, val) in obj.iter() {
                if matches!(key.as_str(), "id" | "project_id" | "deleted_at" | "directory_path")
                    || !actual_cols.iter().any(|c| c == key)
                {
                    continue;
                }
                // Repoint path-bearing legacy text blobs at the new root
                // (same rule as the composer config rewrite).
                let val = if matches!(key.as_str(), "pipes_json" | "files_metadata") {
                    match val.as_str() {
                        Some(s) => Value::String(rewrite_paths_in_json_text(
                            s,
                            &old_root,
                            &new_root_string,
                        )),
                        None => val.clone(),
                    }
                } else {
                    val.clone()
                };
                cols.push(key.clone());
                values.push(val);
            }
            let placeholders = vec!["?"; cols.len()].join(", ");
            let sql = format!(
                "INSERT INTO sessions ({}) VALUES ({})",
                cols.join(", "),
                placeholders
            );
            // Audited: `cols` are restricted to real sessions-table columns
            // (pragma-checked above); every value is a bound parameter.
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
            for v in &values {
                query = match v {
                    Value::String(s) => query.bind(s.clone()),
                    Value::Number(n) => {
                        if let Some(i) = n.as_i64() {
                            query.bind(i)
                        } else if let Some(f) = n.as_f64() {
                            query.bind(f)
                        } else {
                            query.bind(n.to_string())
                        }
                    }
                    Value::Null => query.bind(Option::<String>::None),
                    other => query.bind(other.to_string()),
                };
            }
            query
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed to insert imported session: {e}"))?;

            // Composer blob (if the export carried one for this session).
            if let Some(Value::String(raw_config)) = composers_obj.get(&old_session_id) {
                let rewritten = rewrite_composer_config(
                    raw_config,
                    &old_root,
                    &new_root_string,
                    &new_session_id,
                );
                let session_name = obj
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Untitled");
                sqlx::query(
                    "INSERT INTO composers (id, session_id, name, config_json) VALUES (?, ?, ?, ?)",
                )
                .bind(Uuid::new_v4().to_string())
                .bind(&new_session_id)
                .bind(session_name)
                .bind(&rewritten)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed to insert imported composer: {e}"))?;
            }

            // Final-cut slice (R7 Cut tab) — a separate piece in the manifest.
            // Upserted with ON CONFLICT(session_id): it either fills the
            // final_cut_json on the row the composer block just created, or
            // creates a minimal composer row when the export carried a cut but
            // no blob. The cut's assetPath refs are repointed at the new root
            // with the same rewrite the composer config gets.
            if let Some(cut) = final_cuts_obj.get(&old_session_id) {
                if !cut.is_null() {
                    let rewritten =
                        rewrite_paths_in_json_text(&cut.to_string(), &old_root, &new_root_string);
                    sqlx::query(
                        "INSERT INTO composers (id, session_id, name, config_json, final_cut_json, created_at, updated_at) \
                         VALUES (?, ?, 'Untitled', '{}', ?, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP) \
                         ON CONFLICT(session_id) DO UPDATE SET \
                         final_cut_json = excluded.final_cut_json, updated_at = CURRENT_TIMESTAMP",
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&new_session_id)
                    .bind(&rewritten)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| format!("Failed to upsert imported final cut: {e}"))?;
                }
            }
            imported += 1;
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(imported)
    }
    .await;

    match import_result {
        Ok(sessions) => Ok(ImportReport {
            project_id,
            sessions,
        }),
        Err(e) => {
            // Cleanup-on-error: hard-delete the just-created project (its
            // cascade removes any rows the transaction managed to insert)
            // and remove the extracted tree.
            let _ = db.delete_project(&project_id).await;
            let _ = std::fs::remove_dir_all(&new_root);
            Err(e)
        }
    }
}

// ── Storage usage ───────────────────────────────────────────────────────────

/// App-level storage accounting: DB file, its `visionmachine.db.bak-*`
/// siblings, and every live project's media tree.
pub async fn run_storage_usage(db: &Database) -> Result<StorageUsage, String> {
    let dir = data_dir(db);
    let data_dir_string = dir
        .as_ref()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    let db_bytes = db
        .db_file_path()
        .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
        .unwrap_or(0);

    let mut backups: Vec<BackupInfo> = Vec::new();
    if let Some(d) = &dir {
        if let Ok(entries) = std::fs::read_dir(d) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with(BACKUP_PREFIX) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                let modified_unix = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                backups.push(BackupInfo {
                    name,
                    bytes: meta.len(),
                    modified_unix,
                });
            }
        }
    }
    backups.sort_by(|a, b| a.name.cmp(&b.name));

    let rows = sqlx::query(
        "SELECT id, name, directory_path FROM projects WHERE deleted_at IS NULL ORDER BY name",
    )
    .fetch_all(&db.pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut projects: Vec<ProjectUsage> = Vec::new();
    for row in &rows {
        let id: String = row.try_get(0).unwrap_or_default();
        let name: String = row.try_get(1).unwrap_or_default();
        let dir_path: Option<String> = row.try_get(2).ok().flatten();
        let bytes = match dir_path {
            Some(p) if !p.trim().is_empty() => dir_bytes(Path::new(p.trim())),
            _ => 0,
        };
        projects.push(ProjectUsage { id, name, bytes });
    }

    let total_bytes: u64 = db_bytes
        + backups.iter().map(|b| b.bytes).sum::<u64>()
        + projects.iter().map(|p| p.bytes).sum::<u64>();
    Ok(StorageUsage {
        db_bytes,
        data_dir: data_dir_string,
        backups,
        projects,
        total_bytes,
    })
}

/// Delete one `visionmachine.db.bak-*` file next to the DB. `name` must be a
/// plain basename (no separators, no `..`) carrying the backup prefix.
pub async fn run_delete_db_backup(db: &Database, name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.starts_with(BACKUP_PREFIX)
    {
        return Err(format!("Invalid backup name: {name}"));
    }
    let dir = data_dir(db).ok_or_else(|| "Database file location unknown".to_string())?;
    let target = dir.join(name);
    std::fs::remove_file(&target)
        .map_err(|e| format!("Failed to delete {}: {e}", target.display()))
}

// ── Open data folder ────────────────────────────────────────────────────────

/// Open the DB's directory in the platform file manager (best-effort spawn).
pub async fn run_open_data_folder(db: &Database) -> Result<(), String> {
    let dir = data_dir(db).ok_or_else(|| "Database file location unknown".to_string())?;
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(&dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Failed to open {} with {program}: {e}", dir.display()))
}

// ── Tauri commands (thin wrappers) ──────────────────────────────────────────

#[tauri::command]
pub async fn export_project_zip(
    input: ExportProjectZipInput,
    state: State<'_, AppState>,
) -> Result<ExportReport, String> {
    let db = state.db.lock().await;
    run_export_project_zip(&db, &input.project_id, &input.dest_path).await
}

#[tauri::command]
pub async fn import_project_zip(
    input: ImportProjectZipInput,
    state: State<'_, AppState>,
) -> Result<ImportReport, String> {
    let db = state.db.lock().await;
    run_import_project_zip(&db, &input.zip_path, &input.profile_id).await
}

#[tauri::command]
pub async fn storage_usage(
    state: State<'_, AppState>,
) -> Result<StorageUsage, String> {
    let db = state.db.lock().await;
    run_storage_usage(&db).await
}

#[tauri::command]
pub async fn delete_db_backup(
    input: DeleteDbBackupInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let db = state.db.lock().await;
    run_delete_db_backup(&db, &input.name).await
}

#[tauri::command]
pub async fn open_data_folder(state: State<'_, AppState>) -> Result<(), String> {
    let db = state.db.lock().await;
    run_open_data_folder(&db).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Row;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    /// Unique temp workspace per test (parallel-safe), removed up front.
    fn fresh_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "vm_port_{}_{}_{}",
            tag,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn setup(tag: &str) -> (Database, PathBuf, String) {
        let dir = fresh_dir(tag);
        let db_path = dir.join("test.db").to_string_lossy().into_owned();
        let db = Database::new(&db_path).await.unwrap();
        db.migrate().await.unwrap();
        let profile_id = db.create_profile("Tester").await.unwrap();
        (db, dir, profile_id)
    }

    fn write_file(path: &Path, content: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[tokio::test]
    async fn export_import_roundtrip() {
        let (db, dir, profile_id) = setup("roundtrip").await;
        let old_root = dir.join("proj-a");
        write_file(&old_root.join("a.txt"), "alpha");
        write_file(&old_root.join("sub").join("b.txt"), "beta!");

        let project_id = db
            .create_project(
                &profile_id,
                "Roundtrip",
                Some(&old_root.to_string_lossy()),
            )
            .await
            .unwrap();
        let session_id = db
            .create_session(&project_id, "Sess", None, None)
            .await
            .unwrap();
        // Composer blob carrying an old-root absolute path (session video).
        let mut composer = db.get_composer(&session_id).await.unwrap();
        composer.session_video_path = Some(
            old_root
                .join("Sess")
                .join("session-video")
                .join("session.mp4")
                .to_string_lossy()
                .into_owned(),
        );
        db.save_composer(&composer).await.unwrap();
        let pipe_id = composer.pipes[0].id.clone();

        let zip_path = dir.join("export.zip").to_string_lossy().into_owned();
        let report = run_export_project_zip(&db, &project_id, &zip_path)
            .await
            .unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(report.sessions, 1);
        assert!(report.bytes > 0);

        // Zip entry shape: manifest at root, media/* below.
        {
            let f = std::fs::File::open(&zip_path).unwrap();
            let mut archive = zip::ZipArchive::new(f).unwrap();
            let names: Vec<String> = (0..archive.len())
                .map(|i| archive.by_index(i).unwrap().name().to_string())
                .collect();
            assert!(names.contains(&"manifest.json".to_string()), "{names:?}");
            assert!(names.contains(&"media/a.txt".to_string()), "{names:?}");
            assert!(names.contains(&"media/sub/b.txt".to_string()), "{names:?}");
        }

        // Remove the original project + tree, then import fresh.
        db.delete_project(&project_id).await.unwrap();
        std::fs::remove_dir_all(&old_root).unwrap();

        let imported = run_import_project_zip(&db, &zip_path, &profile_id)
            .await
            .unwrap();
        assert_ne!(imported.project_id, project_id);
        assert_eq!(imported.sessions, 1);

        let row = sqlx::query(
            "SELECT directory_path, deleted_at FROM projects WHERE id = ?",
        )
        .bind(&imported.project_id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        let new_root: String = row.get(0);
        assert!(row.get::<Option<String>, _>(1).is_none());
        let new_root_path = PathBuf::from(&new_root);

        // Media re-extracted under the new root with identical content.
        assert_eq!(
            std::fs::read_to_string(new_root_path.join("a.txt")).unwrap(),
            "alpha"
        );
        assert_eq!(
            std::fs::read_to_string(new_root_path.join("sub").join("b.txt")).unwrap(),
            "beta!"
        );

        let sessions = db.list_sessions(&imported.project_id).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["directory_path"], new_root);
        let new_session_id = sessions[0]["id"].as_str().unwrap().to_string();
        assert_ne!(new_session_id, session_id);

        // Composer config repointed: new root present, old root gone,
        // pipe ids unchanged.
        let new_composer = db.get_composer(&new_session_id).await.unwrap();
        let svp = new_composer.session_video_path.unwrap();
        assert!(svp.contains(&new_root), "unexpected session_video_path: {svp}");
        assert!(
            !svp.contains(&old_root.to_string_lossy().as_ref()),
            "old root leaked into composer: {svp}"
        );
        assert!(new_composer.pipes.iter().any(|p| p.id == pipe_id));

        let raw: String =
            sqlx::query_scalar("SELECT config_json FROM composers WHERE session_id = ?")
                .bind(&new_session_id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert!(!raw.contains(&old_root.to_string_lossy().as_ref()), "{raw}");

        // Cleanup: imported root lives under the real home catalog.
        let _ = db.delete_project(&imported.project_id).await;
        let _ = std::fs::remove_dir_all(&new_root_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_rejects_zip_slip() {
        let (db, dir, profile_id) = setup("zipslip").await;
        let zip_path = dir.join("evil.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zip = zip::ZipWriter::new(f);
            let options = zip::write::SimpleFileOptions::default();
            let manifest = json!({
                "format": "visionmachine-project",
                "version": 1,
                "exported_at": 1,
                "project": {"name": "Evil", "directory_path": ""},
                "sessions": [],
                "composers": {}
            });
            zip.start_file("manifest.json", options.clone()).unwrap();
            zip.write_all(manifest.to_string().as_bytes()).unwrap();
            zip.start_file("media/../evil.txt", options).unwrap();
            zip.write_all(b"pwned").unwrap();
            zip.finish().unwrap();
        }
        let err = run_import_project_zip(&db, &zip_path.to_string_lossy(), &profile_id)
            .await
            .unwrap_err();
        assert!(err.contains("Unsafe zip entry"), "unexpected error: {err}");
        // Nothing was imported.
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM projects")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn storage_usage_counts_db_backups_and_projects() {
        let (db, dir, profile_id) = setup("usage").await;
        let root = dir.join("proj");
        write_file(&root.join("a.txt"), "12345");
        write_file(&root.join("sub").join("b.txt"), "123");
        db.create_project(&profile_id, "UsageProj", Some(&root.to_string_lossy()))
            .await
            .unwrap();
        // Fabricated backup next to the DB file.
        std::fs::write(dir.join("visionmachine.db.bak-123"), b"backup-bytes").unwrap();

        let usage = run_storage_usage(&db).await.unwrap();
        assert!(usage.db_bytes > 0, "db_bytes must reflect the live DB file");
        assert_eq!(usage.data_dir, dir.to_string_lossy().as_ref());
        assert_eq!(usage.backups.len(), 1);
        assert_eq!(usage.backups[0].name, "visionmachine.db.bak-123");
        assert_eq!(usage.backups[0].bytes, 12);
        assert_eq!(usage.projects.len(), 1);
        assert_eq!(usage.projects[0].bytes, 8);
        assert_eq!(
            usage.total_bytes,
            usage.db_bytes
                + usage.backups.iter().map(|b| b.bytes).sum::<u64>()
                + usage.projects.iter().map(|p| p.bytes).sum::<u64>()
        );

        // delete_db_backup validation + happy path.
        assert!(run_delete_db_backup(&db, "../visionmachine.db.bak-123")
            .await
            .is_err());
        assert!(run_delete_db_backup(&db, "not-a-backup.txt").await.is_err());
        run_delete_db_backup(&db, "visionmachine.db.bak-123")
            .await
            .unwrap();
        assert!(!dir.join("visionmachine.db.bak-123").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
