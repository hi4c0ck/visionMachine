//! Thin generation commands: start / poll / cancel for pipe-level tasks.
//! The progress modal polls `get_generation_task`; live state comes from the
//! in-memory registry, terminal tasks fall back to the DB row.

use serde::Deserialize;
use sqlx::Row;
use tauri::State;

use crate::generation::{
    GenerationStageView, GenerationTaskView, ModelSpecWire, TaskStatus,
};
use crate::AppState;

// R7 debt paydown: the shared pipe-start primitives now live in
// `generation/pipe_start.rs` (their correct layer) and are re-exported here
// so every same-layer caller of `commands::generation` keeps working.
// `generation/group.rs` now imports them from `crate::generation` instead of
// reaching up into this command module.
// Re-exported so same-layer callers of `commands::generation` (e.g.
// `commands/director.rs`) keep resolving; `generation/group.rs` now imports
// these straight from `crate::generation` instead of reaching up into here.
pub use crate::generation::{build_pipe_start, safe_session_name, PipeStartParams};

/// Resolve the session media root for the provider engine. Precedence:
/// 1. the session's own `directory_path` (the "open folder" action, 0009),
/// 2. the owning project's `directory_path`,
/// 3. the default media tree under the app-data dir (created lazily).
pub(crate) async fn resolve_media_root(db: &crate::storage::db::Database, session_id: &str) -> Option<String> {
    // 1. session's own directory (0009).
    let session_dir = sqlx::query("SELECT directory_path FROM sessions WHERE id = ?")
        .bind(session_id)
        .fetch_optional(&db.pool)
        .await
        .ok()?
        .map(|r| r.try_get::<Option<String>, _>(0).ok())
        .flatten()
        .flatten();
    if let Some(dir) = session_dir {
        let trimmed = dir.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    // 2. owning project's directory_path.
    let row = sqlx::query(
        "SELECT p.directory_path FROM sessions s \
                  JOIN projects p ON p.id = s.project_id WHERE s.id = ?",
    )
    .bind(session_id)
    .fetch_optional(&db.pool)
    .await
    .ok()?
    .map(|r| r.try_get::<Option<String>, _>(0).ok())
    .flatten()
    .flatten();
    if let Some(dir) = row {
        let trimmed = dir.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    // 3. Default: the user's VisionMachine catalog container with a profile
    //    layer — <home>/VisionMachine/<profile>/Projects (the same shape the
    //    frontend project-creation default uses). User content belongs in
    //    the user's catalog, not in %LOCALAPPDATA%.
    let profile = profile_name_for_session(db, session_id)
        .await
        .filter(|p| !p.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    if let Some(home) = dirs::home_dir() {
        return Some(
            home.join("VisionMachine")
                .join(sanitize_dir_name(&profile))
                .join("Projects")
                .to_string_lossy()
                .into_owned(),
        );
    }
    Some(
        std::env::temp_dir()
            .join("visionmachine")
            .join("Projects")
            .to_string_lossy()
            .into_owned(),
    )
}

/// The profile that owns the session's project (sessions → projects →
/// profiles.name). None when the chain is broken (legacy rows without a
/// profile) — callers fall back to "default".
async fn profile_name_for_session(
    db: &crate::storage::db::Database,
    session_id: &str,
) -> Option<String> {
    sqlx::query(
        "SELECT pr.name FROM sessions s \
              JOIN projects p ON p.id = s.project_id \
              JOIN profiles pr ON pr.id = p.profile_id \
              WHERE s.id = ?",
    )
    .bind(session_id)
    .fetch_optional(&db.pool)
    .await
    .ok()
    .flatten()
    .and_then(|r| r.try_get::<Option<String>, _>(0).ok())
    .flatten()
}

/// Filesystem-safe name for a directory layer (profile names may carry
/// spaces; only the Windows-reserved characters are replaced). Shared with
/// the frontend project-creation default so both sides build the same
/// `<home>/VisionMachine/<profile>/Projects` shape.
pub fn sanitize_dir_name(s: &str) -> String {
    let cleaned: String = s
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

#[derive(Deserialize)]
pub struct StartGenerationInput {
    pub session_id: String,
    pub pipe_id: String,
    /// Final prompt string built by the frontend prompt engine.
    pub prompt: String,
    /// Per-piece model override from the generate modal (Phase 4). None = use
    /// the global provider setting. Recorded in the generation log; the
    /// provider engine consumes these when it lands.
    #[serde(default)]
    pub image_model: Option<String>,
    #[serde(default)]
    pub video_model: Option<String>,
    /// Reproducibility seed (docs/agnes-model-catalog.md). None = the
    /// provider picks; the value is recorded in the generation log.
    #[serde(default)]
    pub seed: Option<i64>,
    /// Provider profile that owns the API slots (docs/provider-engine-tasks.md,
    /// Phase A). Keys are read from the profile settings blob at request time only.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Resolved model specs from the frontend catalog (Phase A). Tolerant:
    /// old callers send no specs and the fields default to None.
    #[serde(default)]
    pub image_spec: Option<ModelSpecWire>,
    #[serde(default)]
    pub video_spec: Option<ModelSpecWire>,
    /// Per-run MCP tunable values (the active preset's `mcp.tunables`) chosen
    /// in the UI: a plain JSON object keyed by the exact WanGP settings keys
    /// (num_inference_steps, video_length, resolution, ...). Absent for
    /// non-MCP presets / when the UI sent none; merged over the catalog
    /// defaults in the MCP engine branch.
    #[serde(default)]
    pub mcp_settings: Option<serde_json::Value>,
}

// ── Run-scoped generation overrides (Option B: hybrid run-local + optional
//    persist) ──────────────────────────────────────────────────────────────
// The session-generation modal edits fps/res/orientation/Q/C run-locally and
// sends the DIFF on the group's start input. The backend substitutes the
// override values into the EngineInput when present; absent fields fall
// back to the composer/pipe rows (the per-pipe default). A separate
// "apply to session" toggle in the modal persists the edits through the
// store setters — the two paths never run simultaneously for the same run.

/// Wire-level backstop for the owner's live-verification gate.
///
/// A `pending` model spec is generation-blocked unless the owner explicitly
/// verified it via Settings > Providers > Live-verified models. Free-form
/// typed ids carry the same boolean (owner-typed against their own engine).
/// Pure: no settings lookup and NO Rust-side catalog/allowlist — the boolean
/// on the wire is the whole contract. `None` for ordinary specs.
///
/// `pub(crate)` since R7: the sibling `commands/piece_generation.rs` module
/// reuses the same owner-verification gate on its Tauri ingress.
pub(crate) fn pending_spec_error(spec: &ModelSpecWire) -> Option<String> {
    if spec.is_pending() && spec.owner_verified != Some(true) {
        Some(format!(
            "Model '{}' is pending owner verification; open Settings > Providers > Live-verified models and verify it before generating.",
            spec.id
        ))
    } else {
        None
    }
}

#[tauri::command]
pub async fn start_generation(
    input: StartGenerationInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    // Wire-level owner gate first: a pending spec without owner verification
    // never reaches the registry (no task enqueued, no HTTP).
    if let Some(err) = input
        .image_spec
        .as_ref()
        .and_then(pending_spec_error)
        .or_else(|| input.video_spec.as_ref().and_then(pending_spec_error))
    {
        return Err(err);
    }
    let composer = {
        let db = &state.db.lock().await;
        db.get_composer(&input.session_id).await.map_err(|e| {
            log::error!(
                "[Generation] start_generation: get_composer {} failed: {e}",
                input.session_id
            );
            e.to_string()
        })?
    };
    let pipe = composer
        .pipes
        .iter()
        .find(|p| p.id == input.pipe_id)
        .ok_or_else(|| {
            log::warn!(
                "[Generation] start_generation: pipe {} not found in session {}",
                input.pipe_id,
                input.session_id
            );
            "Pipe not found".to_string()
        })?
        .clone();

    // The media root already resolves in precedence: session's own dir (0009)
    // → project dir → default app-data tree. That root is the session root —
    // append the session name so the layout is <root>/<session-name>/...
    // even when the root is a project dir.
    let media_root = {
        let db = &state.db.lock().await;
        resolve_media_root(db, &input.session_id).await
    };
    let params = PipeStartParams {
        session_id: input.session_id.clone(),
        pipe_id: input.pipe_id.clone(),
        prompt: input.prompt,
        media_root,
        image_model: input.image_model,
        video_model: input.video_model,
        seed: input.seed,
        profile_id: input.profile_id,
        image_spec: input.image_spec,
        video_spec: input.video_spec,
        mcp_settings: input.mcp_settings.clone(),
        // The per-pipe flow has no run-scoped overrides — it always builds
        // from the composer + pipe rows.
        run_stats: None,
        pipe_params: None,
    };
    let (view, engine_input) = build_pipe_start(&composer, &pipe, &params);
    let task_id = view.task_id.clone();

    match state
        .generation
        .registry
        .start(view.clone(), engine_input)
        .await
    {
        Ok(()) => {
            log::info!(
                "[Generation] start_generation: task {} queued for pipe {}",
                task_id,
                input.pipe_id
            );
            // Hand the frontend the INITIAL view (stages already built, request_log
            // path precomputed) so the progress modal renders the full state from
            // the moment it opens instead of waiting for the first refresh tick.
            Ok(serde_json::json!({
                "task_id": task_id,
                "view": view,
            }))
        }
        Err(e) => {
            log::error!(
                "[Generation] start_generation: task {} rejected: {}",
                task_id,
                e
            );
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn start_session_generation(
    input: crate::generation::group::StartSessionGenerationInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    // Same backstop as the single-pipe ingress: reject a pending, unverified
    // spec before the group coordinator can enqueue any task or fire HTTP.
    if let Some(err) = input
        .image_spec
        .as_ref()
        .and_then(pending_spec_error)
        .or_else(|| input.video_spec.as_ref().and_then(pending_spec_error))
    {
        return Err(err);
    }
    // Resolve the session media root here (command layer — has db access)
    // and thread it into the group so every pipe starts with a concrete
    // media tree, exactly like the per-pipe `start_generation` command.
    let media_root = {
        let db = &state.db.lock().await;
        resolve_media_root(db, &input.session_id)
            .await
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty())
    };
    let mut input = input;
    input.media_root = media_root;
    let (group_id, task_id, view) = state.group.start_group(input).await?;
    Ok(serde_json::json!({"group_id":group_id,"first_task_id":task_id,"first_view":view}))
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_generation_group(
    group_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Some(view) = state.group.view(&group_id) {
        let mut value = serde_json::to_value(view).map_err(|e| e.to_string())?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert("live".to_string(), serde_json::Value::Bool(true));
        }
        return Ok(value);
    }
    let row = {
        let db = &state.db.lock().await;
        db.get_generation_group_row(&group_id)
            .await
            .map_err(|e| e.to_string())?
    }
    .ok_or_else(|| "Generation group not found".to_string())?;
    // The persisted fallback must report the same source records the live
    // view does, so a reader that restores a finished group can prove which
    // clips produced its session video instead of trusting a bare path.
    let sources: Vec<crate::storage::generation_groups_db::GroupSourceRecord> = row
        .sources_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default();
    Ok(
        serde_json::json!({"groupId":row.group_id,"sessionId":row.session_id,"status":row.status,"pipes":serde_json::from_str::<Vec<serde_json::Value>>(&row.pipes_json).unwrap_or_default(),"progress":row.progress,"sessionVideoPath":row.session_video_path,"composeState":row.compose_state,"composeError":row.compose_error,"error":row.error,"sources":sources,"startedAt":row.started_at,"live":false,"cropModeUsed":row.crop_mode_used,"targetWUsed":row.target_w_used,"targetHUsed":row.target_h_used}),
    )
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_latest_session_generation_group(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    // Pure read (house style, S10): the session's newest group row, or null
    // when the session has no group runs. Lets the UI restore a composed
    // session video on selection across app restarts — the per-run
    // localStorage bridge is gone by then, and this row is the only
    // source of truth that survives.
    let row = {
        let db = &state.db.lock().await;
        db.get_latest_generation_group_for_session(&session_id)
            .await
            .map_err(|e| e.to_string())?
    };
    let Some(row) = row else {
        return Ok(serde_json::Value::Null);
    };
    let sources: Vec<crate::storage::generation_groups_db::GroupSourceRecord> = row
        .sources_json
        .as_deref()
        .and_then(|j| serde_json::from_str(j).ok())
        .unwrap_or_default();
    Ok(
        serde_json::json!({"groupId":row.group_id,"sessionId":row.session_id,"status":row.status,"pipes":serde_json::from_str::<Vec<serde_json::Value>>(&row.pipes_json).unwrap_or_default(),"progress":row.progress,"sessionVideoPath":row.session_video_path,"composeState":row.compose_state,"composeError":row.compose_error,"error":row.error,"sources":sources,"startedAt":row.started_at,"live":false,"cropModeUsed":row.crop_mode_used,"targetWUsed":row.target_w_used,"targetHUsed":row.target_h_used}),
    )
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_generation_group(
    group_id: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.group.cancel_group(&group_id);
    Ok(())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_generation_task(
    task_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    if let Some(view) = state.generation.registry.get(&task_id) {
        return Ok(serde_json::to_value(view).map_err(|e| e.to_string())?);
    }

    // Terminal fallback: rebuild from the DB row.
    let row = {
        let db = &state.db.lock().await;
        db.get_generation_task_row(&task_id)
            .await
            .map_err(|e| e.to_string())?
    }
    .ok_or_else(|| "Task not found".to_string())?;

    let stages: Vec<GenerationStageView> = row
        .stages_json
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();
    let status = match row.status.as_str() {
        "queued" => TaskStatus::Queued,
        "running" => TaskStatus::Running,
        "done" => TaskStatus::Done,
        "cancelled" => TaskStatus::Cancelled,
        _ => TaskStatus::Error,
    };
    let view = GenerationTaskView {
        task_id: row.id,
        session_id: row.session_id,
        pipe_id: row.pipe_id,
        status,
        progress: row.progress as f32,
        stages,
        error: row.error,
        output_path: row.output_path,
        // Persisted at task start (0007) so the DB fallback can rebuild the
        // expander state after the in-memory registry evicted the task.
        request_log: row.request_log,
        // 0008: pre-migration rows carry NULL → 0 so the frontend shows no
        // elapsed timer rather than a garbage value.
        started_at: row.started_at.unwrap_or(0),
    };
    Ok(serde_json::to_value(view).map_err(|e| e.to_string())?)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_generation(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.generation.registry.cancel(&task_id)
}

#[tauri::command]
/// Cancel every non-terminal task in one call (the close-guard's "cancel all
/// active tasks" path). Returns how many tasks were actually cancelled.
pub async fn cancel_all_generation(state: State<'_, AppState>) -> Result<usize, String> {
    Ok(state.generation.registry.cancel_all())
}

#[tauri::command]
/// Number of generation tasks that are not yet terminal (queued + running).
/// The frontend's close-app guard queries this: closing the app while a task
/// is live cancels the provider job, so the user is warned first.
pub async fn generation_active_task_count(state: State<'_, AppState>) -> Result<usize, String> {
    Ok(state.generation.registry.active_task_count())
}

// ── Single-piece image generation + piece history ──────────────────────────────
// R7 god-file decomposition: `generate_piece_image`, `list_piece_history` and
// their input/result types moved to commands/piece_generation.rs. lib.rs
// registers them from there (Tauri commands can't be re-exported).

// ── Session image browser: enumerate every image artifact in a session ─────
//
// A read-only, bounded walk of the session media tree that classifies each
// artifact so the UI can offer "use this image in this pipe / piece" from
// anywhere. The shapes scanned mirror the writers in this module:
//   <session>/<pipe>/pieces/{keyframes,subjects}/<refId>/<ms>.png  (history)
//   <session>/<pipe>/user-images/<file>                             (user base)
//   <session>/<pipe>/<taskId>/images/<file>                         (task out)
// It never mutates; images are consumed via the existing read_media_file /
// read_user_image guards when the user picks one.

// ── Session image browsing + user/remote image ingest ──────────────────────────
// R7 god-file decomposition: list_session_images, read_user_image,
// download_remote_image and their image helpers moved to

// commands/session_images.rs. lib.rs registers the three Tauri commands
// from there (a Tauri command can't be re-exported; its macro scaffold is
// crate-private). 	o_data_uri stays imported here — extract_pipe_last_frame
// still builds a data URI from the last frame; the image helpers the test
// module below exercises are imported in the #[cfg(test)] block.


// ── Session video composition + last-frame extraction ─────────────────────────
// R7 god-file decomposition: extract_pipe_last_frame, compose_session_video,
// cancel_session_video_composition and their helpers (composition_error,
// map_composition_error) moved to commands/compose_session.rs. lib.rs registers
// the three Tauri commands from there. The test module below imports
// composition_error + map_composition_error for its error-envelope tests.

// ── Media-tree audio + OS media serving ────────────────────────────────────────
// R7 god-file decomposition: reveal_media_folder, read_media_file, copy_audio_to_session,
// read_audio_peaks (+ compute_audio_peaks helper), open_media_in_player moved to
// commands/media_audio.rs. lib.rs registers the five Tauri commands from there
// (a Tauri command can't be re-exported; its macro scaffold is crate-private).
// The test module below imports `compute_audio_peaks` directly.



// ── Media-proxy backfill + L3 video-download reheal ────────────────────────────
// R7 god-file decomposition: these two Tauri commands + their private helpers
// moved to commands/media_proxies.rs (its `media_roots` helper is imported
// there, not here). The two `#[tauri::command]`s cannot be re-exported through
// `pub use` (the macro generates a crate-private helper scaffold), so their
// registration in `lib.rs` is re-pointed to `commands::media_proxies::{...}`.



#[cfg(test)]
mod tests {
    use super::*;

    // R7: each cube now owns its own tests (media_audio/compose_session/
    // session_images carry the audio/image/composition test suites). This module keeps
    // only the tests that exercise THIS module's own symbols:
    // pending_spec_error (in-file) and StartGenerationInput (in-file).

    // ── wire-level owner-verification backstop ─────────────────────────────

    /// Build a spec through the camelCase wire shape so `ownerVerified` is
    /// exercised as a wire field, not just a struct field.
    fn wire_spec(pending: Option<bool>, owner_verified: Option<bool>) -> ModelSpecWire {
        serde_json::from_value(serde_json::json!({
            "id": "reserved-model",
            "kind": "video",
            "endpoint": "/videos",
            "sync": false,
            "requestFormat": "video-job",
            "pending": pending,
            "ownerVerified": owner_verified
        }))
        .unwrap()
    }

    #[test]
    fn pending_spec_without_owner_verification_is_rejected() {
        let spec = wire_spec(Some(true), None);
        assert!(spec.is_pending());
        let err = pending_spec_error(&spec).expect("pending spec must be blocked");
        assert!(err.contains("reserved-model"), "message must name the model id");
        assert!(err.contains("Settings > Providers > Live-verified models"));

        // Explicit `false` is the same as absent.
        let spec_false = wire_spec(Some(true), Some(false));
        assert!(pending_spec_error(&spec_false).is_some());
    }

    #[test]
    fn pending_spec_with_owner_verification_is_accepted() {
        let spec = wire_spec(Some(true), Some(true));
        assert!(spec.owner_verified == Some(true));
        assert!(pending_spec_error(&spec).is_none());
    }

    #[test]
    fn ordinary_spec_is_unaffected_by_owner_verification() {
        let plain = wire_spec(None, None);
        assert!(!plain.is_pending());
        assert!(plain.owner_verified.is_none());
        assert!(pending_spec_error(&plain).is_none());

        // Explicitly non-pending stays valid even with no verification flag.
        let generable = wire_spec(Some(false), None);
        assert!(pending_spec_error(&generable).is_none());
    }

    // - start_generation wire shape (in-file StartGenerationInput) -

    #[test]
    fn start_generation_input_seed_is_optional() {
        // No seed key (pre-seed callers) → None.
        let without: StartGenerationInput = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "pipe_id": "p",
            "prompt": "x"
        }))
        .unwrap();
        assert!(without.seed.is_none());

        // Explicit seed round-trips.
        let with: StartGenerationInput = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "pipe_id": "p",
            "prompt": "x",
            "seed": 42
        }))
        .unwrap();
        assert_eq!(with.seed, Some(42));
    }

    #[test]
    fn start_generation_input_tolerates_missing_specs_and_profile() {
        // Pre-Phase-A caller: no profile_id / no specs → all None.
        let legacy: StartGenerationInput = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "pipe_id": "p",
            "prompt": "x"
        }))
        .unwrap();
        assert!(legacy.profile_id.is_none());
        assert!(legacy.image_spec.is_none());
        assert!(legacy.video_spec.is_none());

        // New caller with a full spec round-trips into ModelSpecWire.
        let full: StartGenerationInput = serde_json::from_value(serde_json::json!({
            "session_id": "s",
            "pipe_id": "p",
            "prompt": "x",
            "profile_id": "prof-1",
            "video_spec": {
                "id": "agnes-video-2.5-flash",
                "kind": "video",
                "endpoint": "/v1/videos",
                "sync": false,
                "requestFormat": "video-job-seconds",
                "limits": { "seconds": [4.0, 12.0], "sizeMap": { "720p": "720P" } },
                "supportsSeed": true
            }
        }))
        .unwrap();
        assert_eq!(full.profile_id.as_deref(), Some("prof-1"));
        let vspec = full.video_spec.as_ref().unwrap();
        assert_eq!(vspec.id, "agnes-video-2.5-flash");
        assert!(vspec.supports_seed());
        assert_eq!(vspec.limits.seconds, Some([4.0, 12.0]));
    }
}

