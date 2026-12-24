//! Thin generation commands: start / poll / cancel for pipe-level tasks.
//! The progress modal polls `get_generation_task`; live state comes from the
//! in-memory registry, terminal tasks fall back to the DB row.

use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::{AppHandle, Emitter, State};

use crate::generation::{
    ComposeError, EngineInput, FfmpegAvailability, GenerationStageView, GenerationTaskView,
    ModelSpecWire, PieceGeneration, SourceVideo, StageContext, TaskStatus, BOUNDARY_TRIM_FRAMES,
};
use crate::AppState;

/// Sanitize a human-readable session/pipe name for use as a directory
/// component (the name-consistent media layout). Rejects path-traversal
/// characters and Windows-illegal filename characters, and empty names;
/// falls back to "unnamed".
///
/// Shares the exact scrub rule with `media::safe_dir_name` via
/// `media::scrub_file_component` — one source, so the two name→path
/// sanitizers cannot drift apart (a session named `My:Session` used to
/// produce an `ERROR_INVALID_NAME` on `create_dir_all`, the same colon bug
/// that LLM scene titles like "Scene 1: Departure" hit in `pipe_media_dirs`).
pub fn safe_session_name(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let scrubbed = crate::generation::scrub_file_component(base);
    if scrubbed.trim().is_empty() {
        "unnamed".to_string()
    } else {
        scrubbed
    }
}

/// Unix ms since the epoch (0 on error, which the frontend treats as
/// "no timer" — pre-started_at DB rows carry 0 / NULL).
fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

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

/// Run-scoped session-stats override. Each field is `None` when the user
/// left it at the session's stored value (the backend builds the
/// EngineInput from the composer row in that case).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStats {
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    /// 0012: session video-normalization crop mode (pinned with res/orientation
    /// so a mid-run session edit never changes the shape of a live run).
    #[serde(default)]
    pub crop_mode: Option<String>,
    #[serde(default)]
    pub custom_width: Option<u32>,
    #[serde(default)]
    pub custom_height: Option<u32>,
    /// 0012: the concrete compose-normalize-to target (round-even'd W x H),
    /// pinned at `resolve_run_stats` time so the whole group run + final
    /// compose agree on one size. Absent in the standalone (non-group) path.
    #[serde(skip)]
    pub target_w: Option<u32>,
    #[serde(skip)]
    pub target_h: Option<u32>,
}

/// Per-pipe Q/C override for one pipe. Only the values the user actually
/// changed are set; the rest fall back to the pipe row's stored values.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipeParamOverride {
    #[serde(default)]
    pub q_value: Option<u32>,
    #[serde(default)]
    pub c_value: Option<f32>,
}

/// Every per-pipe generation start, whether it comes from the single-pipe
/// `start_generation` command or the session group coordinator, is built
/// here. Both callers pass the same params and therefore get identical
/// prompt/specs/media/task construction — the group flow cannot drift from
/// the normal one (a divergence here silently misplaces a run's artifacts or
/// drops its resolved specs, which fails the video stage with "no resolved
/// spec").
#[derive(Debug, Clone, Default)]
pub struct PipeStartParams {
    pub session_id: String,
    pub pipe_id: String,
    /// Final prompt string built by the frontend prompt engine.
    pub prompt: String,
    /// Resolved session media ROOT (session dir → project dir → app-data
    /// tree), as returned by `resolve_media_root`. The session-name folder
    /// is appended here, exactly as the per-pipe flow has always done.
    pub media_root: Option<String>,
    pub image_model: Option<String>,
    pub video_model: Option<String>,
    pub seed: Option<i64>,
    pub profile_id: Option<String>,
    pub image_spec: Option<ModelSpecWire>,
    pub video_spec: Option<ModelSpecWire>,
    /// Run-scoped session-stats override (fps/resolution/orientation).
    /// None = build from the composer row, as the per-pipe flow does.
    pub run_stats: Option<RunStats>,
    /// Run-scoped per-pipe Q/C override (diff map, only changed values).
    /// None = build from the pipe row.
    pub pipe_params: Option<PipeParamOverride>,
    /// Per-run MCP tunable values (see `StartGenerationInput::mcp_settings`);
    /// carried into the `EngineInput` and merged over the catalog defaults in
    /// the MCP engine branch.
    pub mcp_settings: Option<serde_json::Value>,
}

/// Build the initial task view + engine input for one pipe start. Pure: it
/// performs no IO beyond creating the request-log directory, and does not
/// register the task (the caller owns the `registry.start` call so it can
/// keep the group queue authoritative).
///
/// Layout: `<mediaRoot>/<safeSessionName>/<safePipeName>/<taskId>/` — the
/// name-consistent tree the engine writes artifacts into. `request_log` is
/// precomputed through the same `pipe_media_dirs` helper the engine uses to
/// write the file, so the INITIAL view the frontend receives already carries
/// the path.
pub fn build_pipe_start(
    composer: &crate::models::ComposerConfig,
    pipe: &crate::models::composer::Pipe,
    params: &PipeStartParams,
) -> (GenerationTaskView, EngineInput) {
    let task_id = uuid::Uuid::new_v4().to_string();
    let session_name = composer.name.clone();
    let pipe_name = pipe.name.clone();
    let session_root = match params
        .media_root
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        Some(r) => std::path::Path::new(r).join(safe_session_name(&session_name)),
        None => {
            let base = dirs::data_local_dir()
                .map(|d| d.join("com.visionmachine.desktop").join("media"))
                .unwrap_or_else(std::env::temp_dir);
            base.join(safe_session_name(&session_name))
        }
    };
    let mut view = GenerationTaskView {
        task_id: task_id.clone(),
        session_id: params.session_id.clone(),
        pipe_id: params.pipe_id.clone(),
        status: TaskStatus::Queued,
        progress: 0.0,
        stages: crate::generation::TaskRegistry::build_stages(&task_id, pipe),
        error: None,
        output_path: None,
        request_log: None,
        started_at: now_unix_ms(),
    };
    if let Ok((_, task_dir, _task_images_dir)) =
        crate::generation::pipe_media_dirs(&session_root, &pipe_name, &view.task_id)
    {
        view.request_log = Some(task_dir.join("request.log").to_string_lossy().into_owned());
    }
    let engine_input = EngineInput {
        task_id: task_id.clone(),
        media_root: Some(session_root.to_string_lossy().into_owned()),
        prompt: params.prompt.clone(),
        pipe_id: params.pipe_id.clone(),
        pipe_name: Some(pipe_name),
        fps: params
            .run_stats
            .as_ref()
            .and_then(|r| r.fps)
            .unwrap_or(composer.fps),
        resolution: params
            .run_stats
            .as_ref()
            .and_then(|r| r.resolution.clone())
            .unwrap_or_else(|| composer.resolution.clone()),
        orientation: params
            .run_stats
            .as_ref()
            .and_then(|r| r.orientation.clone())
            .unwrap_or_else(|| composer.orientation.clone()),
        // 0012: pinned session target size (0 = legacy/absent -> shaper falls
        // back to the orientation ratio map, preserving today's behavior).
        target_w: params
            .run_stats
            .as_ref()
            .and_then(|r| r.target_w)
            .unwrap_or(0),
        target_h: params
            .run_stats
            .as_ref()
            .and_then(|r| r.target_h)
            .unwrap_or(0),
        // 0012: explicit video aspect-ratio override (None = use orientation
        // ratio map as before).
        video_ratio: composer.video_ratio.clone(),
        // Item 3 (RC2): run-scoped overrides are clamped to the SAME range
        // the UI/store enforce (Q 5..30, C 0.5..15) — defense in depth so a
        // stale/malformed client can never push an out-of-range value into
        // the engine. Covers both the per-pipe and the session-group paths.
        q_value: params
            .pipe_params
            .as_ref()
            .and_then(|p| p.q_value)
            .unwrap_or(pipe.q_value)
            .clamp(5, 30),
        c_value: params
            .pipe_params
            .as_ref()
            .and_then(|p| p.c_value)
            .unwrap_or(pipe.c_value)
            .clamp(0.5, 15.0),
        image_model: params.image_model.clone(),
        video_model: params.video_model.clone(),
        seed: params.seed,
        profile_id: params.profile_id.clone(),
        image_spec: params.image_spec.clone(),
        video_spec: params.video_spec.clone(),
        stage: None,
        upstream: Vec::new(),
        force_media_mode: None,
        mcp_settings: params.mcp_settings.clone(),
    };
    (view, engine_input)
}

/// Wire-level backstop for the owner's live-verification gate.
///
/// A `pending` model spec is generation-blocked unless the owner explicitly
/// verified it via Settings > Providers > Live-verified models. Free-form
/// typed ids carry the same boolean (owner-typed against their own engine).
/// Pure: no settings lookup and NO Rust-side catalog/allowlist — the boolean
/// on the wire is the whole contract. `None` for ordinary specs.
fn pending_spec_error(spec: &ModelSpecWire) -> Option<String> {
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

// ── Standalone single-piece image generation + on-disk history ──────────────
// The keyframe / subject modal "Generate" button: fire one image POST, write
// the artifact into the piece's OWN append-only history tree
// (`<session>/<pipe>/pieces/<kind>/<refId>/`), and append a manifest line.
// Regenerating appends a NEW artifact + line — it never erases a previous
// generation (deliberately separate from the task-scoped <pipe>/<task>/
// images dir, which the full-pipe video run overwrites per task).

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PieceGenerationInput {
    pub session_id: String,
    pub pipe_id: String,
    /// The piece's stable reference id (keyframe id / subject ref id).
    pub ref_id: String,
    /// "keyframe" | "subject" — drives the history sub-tree.
    #[serde(default)]
    pub kind: String,
    /// Piece image preset: "txt2img" | "img2img" (the modal's mode).
    #[serde(default)]
    pub image_type: Option<String>,
    /// The piece's own prompt (txt2img / img2img).
    pub prompt: String,
    /// img2img reference image URL.
    #[serde(default)]
    pub reference_url: Option<String>,
    /// Reproducibility seed (sent only when the spec supports it).
    #[serde(default)]
    pub seed: Option<i64>,
    /// Provider profile that owns the image API slots.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Resolved image-model spec (frontend catalog → wire mirror).
    #[serde(default)]
    pub image_spec: Option<ModelSpecWire>,
}

/// One piece-history manifest entry (newest last).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PieceHistoryEntry {
    pub ts: i64,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub local_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

/// The next unique destination under a piece-history dir: `<unixMs>.png`,
/// bumping the counter if a same-millisecond collision exists.
fn next_piece_dest(dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let base = format!("{ms}");
    let mut seq = 0u32;
    loop {
        let name = if seq == 0 {
            format!("{base}.png")
        } else {
            format!("{base}-{seq}.png")
        };
        let path = dir.join(&name);
        if !path.exists() {
            return Ok(path);
        }
        seq += 1;
        if seq > 10_000 {
            return Err(format!(
                "no free piece-history name under {}",
                dir.display()
            ));
        }
    }
}

/// Standalone single-piece image generation (the modal "Generate" button).
#[tauri::command]
pub async fn generate_piece_image(
    input: PieceGenerationInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    // Same wire-level owner gate as the task ingresses — reject before any
    // engine call / HTTP request is made.
    if let Some(err) = input.image_spec.as_ref().and_then(pending_spec_error) {
        return Err(err);
    }
    let engine = state
        .generation
        .registry
        .engine()
        .ok_or_else(|| "generation engine not configured".to_string())?;

    // The piece-history tree lives under the SAME session root the task
    // flow uses, so the read allowlist (`media_roots`) already covers it.
    let media_root = {
        let db = &state.db.lock().await;
        match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => return Err("no media root resolved for this session".into()),
        }
    };
    let composer = {
        let db = &state.db.lock().await;
        db.get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?
    };
    let pipe_name = composer
        .pipes
        .iter()
        .find(|p| p.id == input.pipe_id)
        .map(|p| p.name.clone())
        .unwrap_or_else(|| input.pipe_id.clone());

    // Session root for the tree = <mediaRoot>/<session-name>/ (mirror the
    // task flow, so pieces/ sits beside the pipe's images/ + task dirs).
    let session_root = std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
    let kind = if input.kind.eq_ignore_ascii_case("subject") {
        "subjects"
    } else {
        "keyframes"
    };
    let (piece_dir, _manifest) =
        crate::generation::piece_history_dirs(&session_root, &pipe_name, kind, &input.ref_id)
            .map_err(|e| format!("piece history dir: {e}"))?;
    let dest = next_piece_dest(&piece_dir)?;

    let spec = input
        .image_spec
        .clone()
        .ok_or_else(|| "no resolved image model spec".to_string())?;
    let ctx = StageContext {
        prompt: input.prompt.clone(),
        length_frames: 0,
        fps: composer.fps,
        resolution: composer.resolution.clone(),
        orientation: composer.orientation.clone(),
        target_w: 0,
        target_h: 0,
        image_size: None,
        image_ratio: None,
        video_ratio: None,
        c_value: composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.c_value)
            .unwrap_or(0.0),
        q_value: composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.q_value)
            .unwrap_or(0),
        seed: input.seed,
        source_kind: kind.to_string(), // "keyframes" | "subjects"
        source_id: input.ref_id.clone(),
        image_type: input.image_type.clone(),
        reference_url: input.reference_url.clone(),
        media_mode: None,
        upstream: Vec::new(),
    };
    let req = PieceGeneration {
        spec: spec.clone(),
        ctx: ctx.clone(),
        profile_id: input.profile_id.clone(),
        dest: dest.clone(),
        request_log: Some(piece_dir.join("request.log")),
    };

    let out = engine
        .generate_piece(&req, &|_p| {}, &|_line| {})
        .await
        .map_err(|e| {
            log::error!("[PieceGen] generate failed: {e}");
            e
        })?;

    // Append the manifest line (append-only history — never overwrite).
    let entry = PieceHistoryEntry {
        ts: now_unix_ms(),
        model: spec.id.clone(),
        seed: input.seed,
        prompt: Some(ctx.prompt.clone()),
        local_path: out.local_path.clone(),
        remote_url: out.remote_url.clone(),
    };
    crate::generation::append_jsonl(
        &piece_dir.join("history.jsonl"),
        &serde_json::json!({
            "ts": entry.ts,
            "model": entry.model,
            "seed": entry.seed,
            "prompt": entry.prompt,
            "localPath": entry.local_path,
            "remoteUrl": entry.remote_url,
        }),
    )
    .map_err(|e| format!("append piece history: {e}"))?;

    Ok(serde_json::json!({
        "localPath": out.local_path,
        "remoteUrl": out.remote_url,
        "historyPath": piece_dir.join("history.jsonl").to_string_lossy(),
        "pieceDir": piece_dir.to_string_lossy(),
    }))
}

/// Input for the `list_piece_history` command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListPieceHistoryInput {
    pub session_id: String,
    pub pipe_id: String,
    pub ref_id: String,
    /// "keyframe" | "subject".
    pub kind: String,
}

/// List a piece's on-disk generation history (newest first).
#[tauri::command]
pub async fn list_piece_history(
    input: ListPieceHistoryInput,
    state: State<'_, AppState>,
) -> Result<Vec<PieceHistoryEntry>, String> {
    let media_root = {
        let db = &state.db.lock().await;
        match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => return Ok(Vec::new()),
        }
    };
    let composer = {
        let db = &state.db.lock().await;
        db.get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?
    };
    let pipe_name = composer
        .pipes
        .iter()
        .find(|p| p.id == input.pipe_id)
        .map(|p| p.name.clone())
        .unwrap_or(input.pipe_id.clone());
    let kind_dir = if input.kind.eq_ignore_ascii_case("subject") {
        "subjects"
    } else {
        "keyframes"
    };
    let session_root = std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
    let (_piece_dir, manifest) =
        crate::generation::piece_history_dirs(&session_root, &pipe_name, kind_dir, &input.ref_id)
            .ok()
            .unwrap_or_else(|| {
                let fallback = session_root
                    .join(crate::generation::safe_dir_name(&pipe_name))
                    .join("pieces")
                    .join(kind_dir)
                    .join(crate::generation::safe_dir_name(&input.ref_id));
                let _ = std::fs::create_dir_all(&fallback);
                (fallback.clone(), fallback.join("history.jsonl"))
            });
    let text = match std::fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(_) => return Ok(Vec::new()),
    };
    let mut entries: Vec<PieceHistoryEntry> = text
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            if t.is_empty() {
                return None;
            }
            serde_json::from_str::<PieceHistoryEntry>(t).ok()
        })
        .collect();
    entries.sort_by(|a, b| b.ts.cmp(&a.ts)); // newest first
    Ok(entries)
}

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

/// Input for `list_session_images`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListSessionImagesInput {
    pub session_id: String,
}

/// One enumerable image artifact in a session, classified for the browser.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionImageEntry {
    /// Absolute on-disk path (read back through the media-root guards).
    pub local_path: String,
    /// Human pipe name ("" for a session-level file with no pipe owner).
    pub pipe_name: String,
    /// Owning pipe id ("" when unknown / session-level).
    pub pipe_id: String,
    /// "piece" | "user" | "task" | "other".
    pub source_kind: String,
    /// Human label of the owning piece ("Keyframe slot 2 · txt2img",
    /// "Subject 3 · img2img", …) or the raw file name for non-piece kinds.
    pub label: String,
    /// 1-based generation ordinal within a piece's history dir (newest = the
    /// largest filename; 0 for non-piece kinds).
    pub generation_no: u32,
    pub mtime_ms: i64,
    pub size_bytes: u64,
}

/// Bound on the walk — a session's image tree is small in practice; this
/// protects a pathological tree from an unbounded recursive read.
const SESSION_IMAGE_MAX: usize = 500;

/// Enumerate the session's image artifacts, newest-first.
#[tauri::command]
pub async fn list_session_images(
    input: ListSessionImagesInput,
    state: State<'_, AppState>,
) -> Result<Vec<SessionImageEntry>, String> {
    let media_root = {
        let db = &state.db.lock().await;
        match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => return Ok(Vec::new()),
        }
    };
    let (session_name, pipes) = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        (composer.name, composer.pipes)
    };
    let session_root = std::path::Path::new(&media_root).join(safe_session_name(&session_name));
    if !session_root.is_dir() {
        return Ok(Vec::new());
    }
    Ok(collect_session_images(&session_root, &pipes))
}

/// Pure, filesystem-only scan of a session root (no DB): walk the image tree,
/// classify every artifact by the writer's layout, and number piece-history
/// generations. Extracted from `list_session_images` so the edge cases are
/// unit-testable against a temp dir without a live composer.
pub fn collect_session_images(
    session_root: &std::path::Path,
    pipes: &[crate::models::composer::Pipe],
) -> Vec<SessionImageEntry> {
    // Map sanitized pipe dir → (pipe_name, pipe_id) and the on-disk piece dir
    // (pipe_dir/pieces/<kind>/<refDir>) → human label, so a discovered file
    // can be annotated without re-opening the composer per file.
    let mut pipe_dir_to_pipe: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut piece_labels: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for p in pipes {
        let dir = crate::generation::safe_dir_name(&p.name);
        pipe_dir_to_pipe
            .entry(dir.clone())
            .or_insert((p.name.clone(), p.id.clone()));
        for (i, kf) in p.keyframes.iter().enumerate() {
            let refd = crate::generation::safe_dir_name(&kf.id);
            let kind = if kf.kind.is_empty() {
                "url"
            } else {
                kf.kind.as_str()
            };
            piece_labels.insert(
                format!("{dir}/pieces/keyframes/{refd}"),
                format!("Keyframe slot {} · frame {} · {kind}", i + 1, kf.frame),
            );
        }
        for (i, sr) in p.subject_references.iter().enumerate() {
            let refd = crate::generation::safe_dir_name(&sr.id);
            let kind = if sr.kind.is_empty() {
                "url"
            } else {
                sr.kind.as_str()
            };
            piece_labels.insert(
                format!("{dir}/pieces/subjects/{refd}"),
                format!("Subject {} · {kind}", i + 1),
            );
        }
    }

    // Recursive, bounded walk collecting image files (newest mtime last;
    // sorting happens at the end).
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    fn is_image(p: &std::path::Path) -> bool {
        match p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
        {
            Some(ext) => matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp"),
            None => false,
        }
    }
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) -> bool {
        let iter = match std::fs::read_dir(dir) {
            Ok(i) => i,
            Err(_) => return true,
        };
        for entry in iter.flatten() {
            if out.len() >= SESSION_IMAGE_MAX {
                return false; // stop the whole walk
            }
            let path = entry.path();
            if path.is_dir() {
                if !walk(&path, out) {
                    return false;
                }
            } else if is_image(&path) {
                out.push(path);
            }
        }
        true
    }
    walk(session_root, &mut files);

    // Pre-number each piece-history dir's generations (filename ascending →
    // a stable 1..N ordinal). Group the walked piece files by their owning
    // ref dir, then read + sort each dir once.
    let mut piece_files_by_dir: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for f in &files {
        let rel = f
            .strip_prefix(session_root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        let segs: Vec<&str> = rel.split('/').collect();
        if segs.len() >= 4 && segs[1] == "pieces" {
            let key = format!("{}/{}/{}/{}", segs[0], segs[1], segs[2], segs[3]);
            if let Some(name) = f.file_name().map(|n| n.to_string_lossy().to_string()) {
                piece_files_by_dir.entry(key).or_default().push(name);
            }
        }
    }
    // Per-file ordinal: within a ref dir, `<unixMs>.png` names sort
    // ascending == generation order, so a file's 1-based rank is its
    // position in the sorted list (newest = the largest).
    let mut gen_no: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for (key, names) in &piece_files_by_dir {
        let mut sorted = names.clone();
        sorted.sort();
        for (idx, name) in sorted.iter().enumerate() {
            // key is `<pipe>/pieces/<kind>/<ref>`; the file key appends the name.
            gen_no.insert(format!("{key}/{name}"), (idx + 1) as u32);
        }
    }

    let mut out: Vec<SessionImageEntry> = files
        .iter()
        .filter_map(|path| {
            let meta = std::fs::metadata(path).ok()?;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            // Relative-to-session-root path, forward-slashed for matching.
            let rel = path
                .strip_prefix(session_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let segs: Vec<&str> = rel.split('/').collect();
            // segs[0] = pipe dir; the remainder shapes the classification.
            let pipe_dir = segs[0];
            let (pipe_name, pipe_id) = pipe_dir_to_pipe.get(pipe_dir).cloned().unwrap_or_default();

            let (source_kind, label, generation_no): (&str, String, u32) =
                if segs.len() >= 4 && segs[1] == "pieces" {
                    // <pipe>/pieces/<kind>/<ref>/<file>
                    let key = format!("{pipe_dir}/pieces/{}/{}", segs[2], segs[3]);
                    let file_name = segs[4];
                    let gen = gen_no
                        .get(&format!("{key}/{file_name}"))
                        .copied()
                        .unwrap_or(0);
                    let label = piece_labels
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| format!("piece · {}", segs[3]));
                    ("piece", label, gen)
                } else if segs.len() >= 2 && segs[1] == "user-images" {
                    ("user", rel.rsplit('/').next().unwrap_or("").to_string(), 0)
                } else if segs.len() >= 3 && segs[2] == "images" {
                    // <pipe>/<taskId>/images/<file> → task-scoped output.
                    ("task", format!("generation · task {}", segs[1]), 0)
                } else {
                    ("other", rel.rsplit('/').next().unwrap_or("").to_string(), 0)
                };

            Some(SessionImageEntry {
                local_path: path.to_string_lossy().into_owned(),
                pipe_name,
                pipe_id,
                source_kind: source_kind.to_string(),
                label,
                generation_no,
                mtime_ms: mtime,
                size_bytes: meta.len(),
            })
        })
        .collect();

    // Newest-first (stable: ties keep walk order).
    out.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms));
    out
}

// ── User-sourced image assets (extracted last frames + local img2img bases) ──
//
// Both features surface a base64 `data:` URI to the modal, which stores it in
// the existing image fields (`imageSrc` / `referenceUrl` / `imageUrl`). The
// provider engine already accepts `data:` URIs (`assert_media_fetchable`),
// so these are provider-ready with zero engine/shaper changes. The extracted
// frame is ALSO persisted as a PNG under the owning pipe's `user-images/`
// dir (append-only, keyed by task id) so a re-extract never overwrites the
// prior snapshot.

/// Input for the `read_user_image` command (a locally-picked img2img base).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadUserImageInput {
    pub session_id: String,
    pub pipe_id: String,
    /// Stable piece reference id (keyframe id / subject ref id) — scopes the
    /// persisted copy so a re-pick of the same piece never collides.
    pub ref_id: String,
    /// Absolute path returned by the Tauri dialog plugin.
    pub file_path: String,
}

/// Read a user-picked image file and expose it as a base64 `data:` URI
/// (the value stored in the img2img reference field). The file is ALSO copied
/// into the pipe's `user-images/` scratch dir so the media tree keeps a
/// durable copy independent of the source location. The source is read directly
/// (no media-root guard — this is a user-selected local file, not an artifact).
#[tauri::command]
pub async fn read_user_image(
    input: ReadUserImageInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    const MAX_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB source cap (base64 ≈ 13.3 MiB in the composer JSON)

    let src = std::path::PathBuf::from(input.file_path.trim());
    if src.as_os_str().is_empty() {
        return Err("no file selected".to_string());
    }
    let meta =
        std::fs::metadata(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
    if !meta.is_file() {
        return Err(format!("not a file: {}", src.display()));
    }
    if meta.len() > MAX_BYTES {
        return Err("image too large (max 25 MiB)".to_string());
    }

    let mime = mime_from_ext(src.extension().and_then(|e| e.to_str()));
    let bytes = std::fs::read(&src).map_err(|e| format!("read {}: {e}", src.display()))?;

    // 0012 D4: preemptive downscale — the API's documented input cap
    // (MAX_INPUT_IMAGE_PX per dim) is enforced BEFORE the request ever
    // leaves the app. A picked image whose larger side exceeds it is
    // rescaled (larger side only, no crop) and the RESCALED bytes are what
    // gets stored/persisted. Unknown dims / no ffmpeg / downscale failure
    // -> keep the original (safe side: the provider may still accept it,
    // and the user is never blocked).
    let source_dims = read_image_dims(&src);
    let mut notification = serde_json::json!({
        "imageWidth": source_dims.map(|(w, _)| w),
        "imageHeight": source_dims.map(|(_, h)| h),
    });
    let persist_bytes = match downscale_box(source_dims, MAX_INPUT_IMAGE_PX) {
        Some((tw, th)) => {
            let ffmpeg = crate::generation::resolve_ffmpeg();
            let tmp = src.with_extension("resize-tmp");
            let mut resized: Option<Vec<u8>> = None;
            if ffmpeg.source != "none" && downscale_image_to(&ffmpeg, &src, &tmp, tw, th).is_ok() {
                resized = std::fs::read(&tmp).ok();
            }
            let _ = std::fs::remove_file(&tmp);
            match resized {
                Some(rb) => {
                    notification["resizedToWidth"] = serde_json::json!(tw);
                    notification["resizedToHeight"] = serde_json::json!(th);
                    rb
                }
                None => bytes.clone(),
            }
        }
        None => bytes.clone(),
    };
    let data_uri = to_data_uri(&persist_bytes, &mime);

    // Persist a copy under the pipe's user-images dir (best-effort: the data
    // URI already carries the full image, so a persistence hiccup is not fatal).
    // Write the SAME bytes that will be sent (persist_bytes) so the durable
    // copy never diverges from the data URI after a D4 downscale.
    let user_dir = {
        let db = &state.db.lock().await;
        let media_root = match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => {
                return Ok(result_with_notification(
                    &data_uri,
                    &mime,
                    None,
                    &notification,
                ))
            }
        };
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        let pipe_name = composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.name.clone())
            .unwrap_or(input.pipe_id.clone());
        let session_root =
            std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
        match crate::generation::user_image_dir(&session_root, &pipe_name) {
            Ok(d) => d,
            Err(_) => {
                return Ok(result_with_notification(
                    &data_uri,
                    &mime,
                    None,
                    &notification,
                ))
            }
        }
    };
    let local_path: Option<std::path::PathBuf> =
        persist_user_image(&user_dir, &input.ref_id, src.extension())
            .ok()
            .and_then(|p| std::fs::write(&p, &persist_bytes).ok().map(|_| p));

    Ok(result_with_notification(
        &data_uri,
        &mime,
        local_path.as_ref(),
        &notification,
    ))
}

/// 0012 D4: assemble the read_user_image result, always carrying the
/// notification fields (source dims + post-downscale dims when applied).
fn result_with_notification(
    data_uri: &str,
    mime: &str,
    local_path: Option<&std::path::PathBuf>,
    notification: &serde_json::Value,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "dataUri": data_uri,
        "mimeType": mime,
        "localPath": local_path.map(|p| p.to_string_lossy().into_owned()),
    });
    // Merge the notification object (imageWidth/Height + resizedTo* keys).
    if let (Some(obj), Some(ntf)) = (v.as_object_mut(), notification.as_object()) {
        for (k, val) in ntf {
            obj.insert(k.clone(), val.clone());
        }
    }
    v
}

/// Best-effort copy of the picked source into `user-images/`.
fn persist_user_image(
    dir: &std::path::Path,
    ref_id: &str,
    ext: Option<&std::ffi::OsStr>,
) -> Result<std::path::PathBuf, String> {
    let ext = ext
        .and_then(|e| e.to_str())
        .filter(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
        .unwrap_or("png");
    let name = format!(
        "local-{}-{ms}.{ext}",
        crate::generation::safe_dir_name(ref_id),
        ms = now_unix_ms()
    );
    Ok(dir.join(name))
}

fn mime_from_ext(ext: Option<&str>) -> String {
    let lower = ext.map(|e| e.to_ascii_lowercase());
    match lower.as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg".to_string(),
        Some("webp") => "image/webp".to_string(),
        _ => "image/png".to_string(),
    }
}

// ── Remote image ingest (Wan2GP I2V fix) ────────────────────────────────────
//
// A piece/keyframe can arrive as a remote URL (e.g. the ref the upload lane
// persisted). The MCP engine can only upload a LOCAL file, so this command
// pulls the bytes into the owning pipe's `user-images/` dir — plain GET, no
// API key — and returns the local path + detected MIME.

/// Input for the `download_remote_image` command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRemoteImageInput {
    pub session_id: String,
    pub pipe_id: String,
    pub ref_id: String,
    pub remote_url: String,
}

/// Sane upper bound for a user-sourced still (matches the 25 MiB local cap).
const DOWNLOAD_IMAGE_MAX_BYTES: usize = 25 * 1024 * 1024;

/// Only absolute http(s) URLs may be fetched — rejects `file:`, `data:`,
/// relative paths and malformed hosts before anything reaches the transport.
fn validate_remote_http_url(url: &str) -> Result<(), String> {
    let t = url.trim();
    if t.is_empty() {
        return Err("no remote image URL supplied".into());
    }
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(format!("remote image URL must be http(s): '{url}'"));
    }
    let parsed = reqwest::Url::parse(t).map_err(|e| format!("invalid remote image URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(format!("remote image URL scheme '{other}' is not allowed")),
    }
}

/// Detect a supported still-image signature, returning (extension, mime).
fn image_signature(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(("jpg", "image/jpeg"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("webp", "image/webp"))
    } else {
        None
    }
}

/// Plain, keyless GET with a streaming byte cap. `Response::chunk` avoids
/// buffering an unbounded body — the cap is enforced while streaming.
async fn fetch_remote_image_bytes(url: &str) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::new();
    let mut resp = client
        .get(url)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("fetch remote image: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("fetch remote image HTTP {}", resp.status()));
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = resp
            .chunk()
            .await
            .map_err(|e| format!("read remote image: {e}"))?;
        let Some(chunk) = chunk else { break };
        if bytes.len() + chunk.len() > DOWNLOAD_IMAGE_MAX_BYTES {
            return Err(format!(
                "remote image exceeds {DOWNLOAD_IMAGE_MAX_BYTES} byte cap"
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Transport-injected core: fetch -> cap -> signature -> persist -> result.
/// Kept separate from the Tauri wrapper so a stub can exercise the whole
/// path without a network (the `Fut` is boxed by the compiler per call site).
async fn download_remote_image_to<F, Fut>(
    user_dir: &std::path::Path,
    ref_id: &str,
    remote_url: &str,
    fetch: F,
) -> Result<serde_json::Value, String>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    validate_remote_http_url(remote_url)?;
    let bytes = fetch(remote_url.trim().to_string()).await?;
    if bytes.is_empty() {
        return Err("remote image body is empty".into());
    }
    if bytes.len() > DOWNLOAD_IMAGE_MAX_BYTES {
        return Err(format!(
            "remote image exceeds {DOWNLOAD_IMAGE_MAX_BYTES} byte cap"
        ));
    }
    let (ext, mime) = image_signature(&bytes).ok_or_else(|| {
        "remote image is not a supported PNG/JPEG/WebP (signature check failed)".to_string()
    })?;
    let path = persist_user_image(user_dir, ref_id, Some(std::ffi::OsStr::new(ext)))?;
    std::fs::write(&path, &bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(serde_json::json!({
        "localPath": path.to_string_lossy(),
        "remoteUrl": remote_url.trim(),
        "mimeType": mime,
    }))
}

/// Download a remote image into the session/pipe's `user-images/` dir so the
/// MCP engine can upload it as a local keyframe. Keyless plain GET, size-capped
/// and signature-checked; returns `{localPath, remoteUrl, mimeType}`.
#[tauri::command]
pub async fn download_remote_image(
    input: DownloadRemoteImageInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    validate_remote_http_url(&input.remote_url)?;
    let user_dir = {
        let db = &state.db.lock().await;
        let media_root = resolve_media_root(db, &input.session_id)
            .await
            .filter(|r| !r.trim().is_empty())
            .ok_or_else(|| "no media root for session; cannot store remote image".to_string())?;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        let pipe_name = composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| input.pipe_id.clone());
        let session_root =
            std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
        crate::generation::user_image_dir(&session_root, &pipe_name)
            .map_err(|e| format!("user image dir: {e}"))?
    };
    let url = input.remote_url.clone();
    download_remote_image_to(&user_dir, &input.ref_id, &url, |u| async move {
        fetch_remote_image_bytes(&u).await
    })
    .await
}

/// 0012 D4: the Agnes API's documented input-image limit (catalog, 2.5 paid
/// reference caps: "256–5760 px per dim"). A local image whose LARGER side
/// exceeds this would risk a provider 400, so we preemptively downscale the
/// larger side to it (R-4: downscale-only, no crop, no upscale, no aspect
/// change) and notify the user.
const MAX_INPUT_IMAGE_PX: u32 = 5760;

/// Parse (width, height) from an image file header: PNG, JPEG (SOF markers),
/// WebP (VP8 / VP8L / VP8X). `None` when the header is unrecognized — the
/// caller then skips the downscale and sends the original (safe side).
fn read_image_dims(path: &std::path::Path) -> Option<(u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 24 {
        return None;
    }
    // PNG: signature + IHDR (BE u32 width/height at offsets 16/20).
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // WebP: RIFF....WEBP + chunk type.
    if &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" {
            // 24-bit (width-1)/(height-1) little-endian.
            let w = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], 0]) + 1;
            let h = u32::from_le_bytes([bytes[27], bytes[28], bytes[29], 0]) + 1;
            return Some((w, h));
        }
        if chunk == b"VP8L" {
            let bits = u32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
            let w = (bits & 0x3FFF) as u32 + 1;
            let h = (bits >> 14 & 0x3FFF) as u32 + 1;
            return Some((w, h));
        }
        if chunk == b"VP8 " {
            // Lossy: start code 0x9D 0x01 0x2A at 16-18; LE16 & 0x3FFF dims.
            if bytes.len() > 30 && bytes[16] == 0x9d && bytes[17] == 0x01 && bytes[18] == 0x2a {
                let w = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3FFF;
                let h = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3FFF;
                return Some((w, h));
            }
            return None;
        }
        return None;
    }
    // JPEG: SOI, then walk segments to a SOFn (0xC0..=0xCF, not C4/C8/CC).
    if &bytes[0..2] == b"\xFF\xD8" {
        let mut i = 2;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            if (0xC0..=0xCF).contains(&marker) && ![0xC4, 0xC8, 0xCC].contains(&marker) {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return Some((w, h));
            }
            let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if len < 2 {
                return None;
            }
            i += 2 + len;
        }
    }
    None
}

/// 0012 D4: ffmpeg-rescale `src` to the exact (tw, th) box (both even),
/// keeping the same container extension. Returns the written path.
fn downscale_image_to(
    ffmpeg: &crate::generation::FfmpegAvailability,
    src: &std::path::Path,
    out: &std::path::Path,
    tw: u32,
    th: u32,
) -> Result<(), String> {
    let status = crate::generation::ffmpeg::silent_command(&ffmpeg.path)
        .args([
            "-y",
            "-i",
            src.to_str().ok_or("bad source path")?,
            "-vf",
            &format!("scale={tw}:{th}"),
            "-frames:v",
            "1",
            out.to_str().ok_or("bad output path")?,
        ])
        .output()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;
    if !status.status.success() {
        return Err(format!(
            "ffmpeg downscale failed: {}",
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    Ok(())
}

/// 0012 D4: compute the downscale box when `src`'s larger side exceeds
/// `max_px`: scale the larger side to `max_px`, the other side
/// proportionally, both sides rounded to even (ffmpeg yuv/h264 parity).
/// `None` when no downscale is needed or the dims are unknown.
fn downscale_box(dims: Option<(u32, u32)>, max_px: u32) -> Option<(u32, u32)> {
    let (w, h) = dims?;
    let larger = w.max(h);
    if larger <= max_px {
        return None;
    }
    let scale = |v: u32| ((v as f64 * max_px as f64 / larger as f64) as f64).round();
    let even = |v: f64| {
        let r = v as u32;
        r.div_ceil(2) * 2 // div_ceil(2)*2 rounds to even like the compose path
    };
    if w >= h {
        Some((max_px, even(scale(h)).clamp(2, max_px)))
    } else {
        Some((even(scale(w)).clamp(2, max_px), max_px))
    }
}

/// base64-encode bytes into a `data:` URI (the value the provider accepts).
fn to_data_uri(bytes: &[u8], mime: &str) -> String {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("data:{mime};base64,{b64}")
}

/// Input for the `extract_pipe_last_frame` command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractPipeLastFrameInput {
    pub session_id: String,
    /// The pipe whose immediately-preceding pipe's last-gen video is the source.
    pub pipe_id: String,
}

/// Grab the last decodable frame of the PREVIOUS pipe's last-gen video and
/// expose it as a base64 `data:` URI (stored into the current pipe's slot-1
/// keyframe). Requires a completed generation on the previous pipe and an
/// available ffmpeg binary (the tiny variant errors out cleanly).
#[tauri::command]
pub async fn extract_pipe_last_frame(
    input: ExtractPipeLastFrameInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let (prev, out_path) = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;

        // Find the current pipe and its predecessor in timeline order.
        let current = composer
            .pipes
            .iter()
            .find(|p| p.id == input.pipe_id)
            .ok_or_else(|| "pipe not found".to_string())?;
        // Predecessor in timeline order (order_index - 1); fall back to the
        // stored array position when order_index is stale or absent.
        let prev = composer
            .pipes
            .iter()
            .find(|p| p.id != current.id && p.order_index == current.order_index.saturating_sub(1))
            .or_else(|| {
                let idx = composer.pipes.iter().position(|p| p.id == current.id)?;
                composer.pipes.get(idx.saturating_sub(1))
            })
            .ok_or_else(|| "no previous pipe to extract a last frame from".to_string())?
            .clone();

        let video = prev
            .last_generation
            .as_ref()
            .filter(|lg| lg.status == "done")
            .ok_or_else(|| "previous pipe has no completed generation".to_string())?
            .video_path
            .clone();
        if video.trim().is_empty() {
            return Err("previous pipe has no last-gen video".to_string());
        }
        let src_video = std::path::Path::new(&video);
        if !src_video.is_file() {
            return Err(format!("previous pipe's video not found: {}", video));
        }

        let media_root = match resolve_media_root(db, &input.session_id).await {
            Some(r) if !r.trim().is_empty() => r,
            _ => return Err("no media root resolved for this session".to_string()),
        };
        let session_root =
            std::path::Path::new(&media_root).join(safe_session_name(&composer.name));
        let user_dir = crate::generation::user_image_dir(&session_root, &prev.name)
            .map_err(|e| format!("user-images dir: {e}"))?;

        let task_id = prev
            .last_generation
            .as_ref()
            .map(|lg| lg.task_id.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "frame".to_string());
        let out_path = user_dir.join(format!("last-frame-{task_id}.png"));

        (prev, out_path)
    };

    // Resolve ffmpeg OUTSIDE the DB lock (probing is slow); the tiny variant
    // errors out cleanly here instead of holding the lock during a probe.
    let ffmpeg = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err(
            "ffmpeg not available - extract last frame needs a bundled (Full) build, a user path, or a system ffmpeg"
                .to_string(),
        );
    }
    // The source video path (captured before the move into the worker).
    let src_video = prev
        .last_generation
        .as_ref()
        .map(|lg| lg.video_path.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_default();
    if src_video.is_empty() {
        return Err("previous pipe has no last-gen video".to_string());
    }

    // Run ffmpeg to extract the last frame (shared helper; blocking worker).
    // Clone the availability (cheap: three Strings) so the owned value moves
    // into the `spawn_blocking` future (which requires 'static).
    let ffmpeg_owned = ffmpeg.clone();
    let out = out_path.clone();
    let src = src_video.clone();
    tokio::task::spawn_blocking(move || {
        crate::generation::extract_last_frame(&ffmpeg_owned, &src, &out)
    })
    .await
    .map_err(|e| format!("ffmpeg worker: {e}"))?
    .map_err(|e| {
        let _ = std::fs::remove_file(&out_path);
        e
    })?;

    // Read back the PNG and base64-encode it into the data URI the modal stores.
    let bytes = std::fs::read(&out_path).map_err(|e| format!("read extracted frame: {e}"))?;
    let data_uri = to_data_uri(&bytes, "image/png");

    Ok(serde_json::json!({
        "dataUri": data_uri,
        "mimeType": "image/png",
        "localPath": out_path.to_string_lossy().into_owned(),
        "sourcePipeName": prev.name.clone(),
    }))
}

// ── Session video composition (A5: pipes' last-gen videos → one file) ──────

#[derive(Deserialize)]
pub struct ComposeSessionVideoInput {
    pub session_id: String,
    /// Optional explicit pipe ids in timeline order. None = all pipes with a
    /// last-gen video, in `order_index` order.
    #[serde(default)]
    pub pipe_ids: Option<Vec<String>>,
    /// Experimental "compose pipes" boundary-trim: pipe id → ON/OFF. A `true`
    /// entry drops `BOUNDARY_TRIM_FRAMES` (one 8n+1 keyframe interval) off that
    /// pipe's clip head so the splice lands in stable content instead of the
    /// model's settle region. Absent / `false` keeps the whole clip. When ANY
    /// pipe is ON the compose re-encodes (the lossless copy can't re-time a
    /// clip). Keyed by pipe id so the per-pipe toggles (KeyframeModal /
    /// SessionGenerateModal) map 1:1 onto the switch. Pipe 0 is never offered
    /// the toggle (nothing to trim before it).
    #[serde(default)]
    pub trim_boundary: Option<std::collections::HashMap<String, bool>>,
    /// Item 10: SIGNED per-boundary overlap (frames), keyed by the NEW pipe's
    /// id at each boundary. Positive cuts that many frames off the NEW clip's
    /// head; negative cuts |v| off the PREVIOUS clip's tail; 0 = classic
    /// splice. When present it WINS over the boolean trim_boundary map.
    /// Per-boundary sliders in the compose-select modal map 1:1 onto this.
    #[serde(default)]
    pub overlap_frames: Option<std::collections::HashMap<String, i32>>,
}

/// Stable error envelope returned as a JSON string because the existing
/// frontend expects command failures to be strings. New callers can parse
/// `code`/`details`; old callers can still display `message`.
fn composition_error(code: &str, message: impl Into<String>, details: serde_json::Value) -> String {
    serde_json::json!({
        "code": code,
        "message": message.into(),
        "details": details,
    })
    .to_string()
}

fn map_composition_error(error: ComposeError) -> String {
    match error {
        ComposeError::NoFfmpeg => composition_error(
            "COMPOSITION_FFMPEG_UNAVAILABLE",
            "No ffmpeg available for composition",
            serde_json::json!({ "hint": "Install a bundled Full build, configure a user path, or add ffmpeg to PATH" }),
        ),
        ComposeError::SourceMissing(label) => composition_error(
            "COMPOSITION_SOURCE_MISSING",
            "A requested source video is missing",
            serde_json::json!({ "pipe": label }),
        ),
        ComposeError::BothStrategiesFailed {
            copy_detail,
            filter_detail,
        } => composition_error(
            "COMPOSITION_FFMPEG_FAILED",
            "FFmpeg could not compose the selected videos",
            serde_json::json!({ "copy": copy_detail, "filter": filter_detail }),
        ),
        ComposeError::Cancelled => composition_error(
            "COMPOSITION_CANCELLED",
            "Session video composition cancelled",
            serde_json::json!({}),
        ),
        ComposeError::OutputMissing => composition_error(
            "COMPOSITION_OUTPUT_MISSING",
            "FFmpeg completed without producing the output video",
            serde_json::json!({}),
        ),
        ComposeError::OutputInvalid(detail) => composition_error(
            "COMPOSITION_OUTPUT_INVALID",
            "The composed video failed output validation",
            serde_json::json!({ "detail": detail }),
        ),
    }
}

/// Compose the session video: concatenate the selected pipes' last-gen
/// `video.mp4` (timeline order) into one file under the session's
/// `session_generation_dirs` tree, via the ffmpeg locator (bundled → user →
/// system; the tiny variant still works when a user path or system ffmpeg
/// resolves). Lossless `-c copy` first, re-encode fallback on mismatch.
/// Returns `{ outputPath, ffmpegSource }` or a concrete per-clip / ffmpeg
/// error string (the frontend surfaces it as a toast).
#[tauri::command]
pub async fn compose_session_video(
    app: AppHandle,
    input: ComposeSessionVideoInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let composer = {
        let db = &state.db.lock().await;
        db.get_composer(&input.session_id)
            .await
            .map_err(|e| e.to_string())?
    };
    // The media root needs the db too; keep it in the same scoped block so the
    // guard is released before the (long) ffmpeg work and before the persist
    // re-lock below. tokio's Mutex is NOT re-entrant — re-locking it in the
    // same task is a self-deadlock (the "stuck in finalizing for hours" bug).
    let media_root = {
        let db = &state.db.lock().await;
        resolve_media_root(db, &input.session_id).await
    };

    // Collect source clips: explicit ids (as given) or all pipes with a
    // last-gen video, ordered by `order_index` (timeline order).
    let mut pipes: Vec<&crate::models::composer::Pipe> = composer.pipes.iter().collect();
    if let Some(ids) = &input.pipe_ids {
        if ids.is_empty() {
            return Err(composition_error(
                "COMPOSITION_NO_PIPES",
                "No pipes selected for composition",
                serde_json::json!({}),
            ));
        }
        let set: std::collections::HashSet<&str> = ids.iter().map(|s| s.as_str()).collect();
        pipes.retain(|p| set.contains(p.id.as_str()));
        // Keep the requested order, stable by order_index otherwise.
        let ord: Vec<&crate::models::composer::Pipe> = ids
            .iter()
            .filter_map(|id| composer.pipes.iter().find(|p| p.id == *id))
            .collect();
        pipes = if ord.len() == ids.len() { ord } else { pipes };
    } else {
        pipes.sort_by_key(|p| p.order_index);
    }

    let ffmpeg: FfmpegAvailability = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        // Concrete guidance instead of a bare failure (tiny variant).
        return Err(composition_error(
            "COMPOSITION_FFMPEG_UNAVAILABLE",
            "No ffmpeg available — compose needs a bundled binary (Full build), a user path in Settings → Tools, or a system ffmpeg on PATH",
            serde_json::json!({ "hint": "Configure a bundled, user, or system ffmpeg binary" }),
        ));
    }

    let mut sources: Vec<SourceVideo> = pipes
        .iter()
        .filter_map(|p| {
            p.last_generation.as_ref().and_then(|lg| {
                let path = lg.video_path.trim();
                if path.is_empty() {
                    None
                } else {
                    // Degraded-download resilience (2026-11-11): a pipe whose
                    // video download was blocked by the CDN egress gate stores
                    // the provider's REMOTE url as `videoPath` (the render
                    // completed; only the local file is pending the L3
                    // re-heal). It is not a composable source — exclude it and
                    // report it in the result envelope instead of failing the
                    // whole session compose over one gated clip.
                    if crate::generation::is_remote_media_ref(path) {
                        return None;
                    }
                    Some(SourceVideo {
                        label: p.name.clone(),
                        path: path.to_string(),
                        task_id: p
                            .last_generation
                            .as_ref()
                            .map(|l| l.task_id.clone())
                            .unwrap_or_default(),
                        // Experimental boundary-trim: the per-pipe ON/OFF map
                        // (a `true` switch) resolves to the fixed one-interval
                        // head-trim; `false`/absent = 0 = keep the whole clip.
                        // When all are 0 the lossless-copy path still runs.
                        trim_frames: if input
                            .trim_boundary
                            .as_ref()
                            .and_then(|m| m.get(p.id.as_str()))
                            .copied()
                            .unwrap_or(false)
                        {
                            BOUNDARY_TRIM_FRAMES
                        } else {
                            0
                        },
                        // 0012 D2: this pipe's per-pipe crop-mode override
                        // (session crop when `None`); blank values -> None.
                        crop_mode: p.crop_override.clone().filter(|m| !m.is_empty()),
                        // Item 10: tail trims are resolved by apply_overlap
                        // from the signed boundary map (negative values cut
                        // the PREVIOUS clip's tail); 0 at construction.
                        tail_trim_frames: 0,
                    })
                }
            })
        })
        .collect();
    // Item 10: resolve the signed per-boundary overlap map. The source ids
    // mirror the filter_map predicate above (non-empty local video path).
    // When the signed map is present it WINS: zero the boolean-derived head
    // trims first, then apply head (+) / previous-tail (−) cuts per boundary.
    let source_ids: Vec<String> = pipes
        .iter()
        .filter(|p| {
            p.last_generation
                .as_ref()
                .map(|lg| {
                    let path = lg.video_path.trim();
                    !path.is_empty() && !crate::generation::is_remote_media_ref(path)
                })
                .unwrap_or(false)
        })
        .map(|p| p.id.clone())
        .collect();
    if let Some(ov) = input.overlap_frames.as_ref() {
        for s in sources.iter_mut() {
            s.trim_frames = 0;
        }
        crate::generation::apply_overlap(&mut sources, &source_ids, ov);
    }
    // The effective signed map persisted with the session video so the
    // playhead→pipe layout stays trim-aware after a restart (item 10).
    let effective_overlap: std::collections::HashMap<String, i32> =
        if let Some(ov) = input.overlap_frames.as_ref() {
            ov.iter()
                .filter(|(_, v)| **v != 0)
                .map(|(k, v)| (k.clone(), *v))
                .collect()
        } else {
            input
                .trim_boundary
                .as_ref()
                .map(|m| {
                    m.iter()
                        .filter(|(_, on)| **on)
                        .map(|(k, _)| (k.clone(), BOUNDARY_TRIM_FRAMES as i32))
                        .collect()
                })
                .unwrap_or_default()
        };
    let missing: Vec<String> = pipes
        .iter()
        .filter(|p| {
            p.last_generation
                .as_ref()
                .map(|lg| lg.video_path.trim().is_empty())
                .unwrap_or(true)
        })
        .map(|p| p.name.clone())
        .collect();
    // Degraded clips (remote url, local download pending the CDN re-heal)
    // are NOT "missing" — the render completed. Report them separately so
    // the user (and the L3 re-heal affordance) can tell a gated pipe apart
    // from a pipe that never generated a video.
    let degraded: Vec<String> = pipes
        .iter()
        .filter(|p| {
            p.last_generation
                .as_ref()
                .map(|lg| crate::generation::is_remote_media_ref(&lg.video_path))
                .unwrap_or(false)
        })
        .map(|p| p.name.clone())
        .collect();
    if sources.is_empty() {
        return Err(composition_error(
            "COMPOSITION_NO_SOURCES",
            if degraded.is_empty() {
                "No pipes with a generated video to compose"
            } else {
                "No locally-stored clips to compose (video download pending — retry the download, then compose)"
            },
            serde_json::json!({
                "missingPipes": missing.clone(),
                "degradedPipes": degraded.clone(),
                "pipeCount": pipes.len()
            }),
        ));
    }
    // Explicit selection is strict: never silently drop a requested pipe.
    if input.pipe_ids.is_some() && (!missing.is_empty() || !degraded.is_empty()) {
        return Err(composition_error(
            "COMPOSITION_MISSING_PIPES",
            "Cannot compose: selected pipes without a locally-stored last-gen video",
            serde_json::json!({ "missingPipes": missing.clone(), "degradedPipes": degraded.clone(), "selected": true }),
        ));
    }
    // All-pipe mode composes the locally-stored clips and reports the
    // degraded (gated) + missing pipes in the result envelope instead of
    // failing the whole session compose over one gated download.
    if input.pipe_ids.is_none() && !missing.is_empty() {
        return Err(composition_error(
            "COMPOSITION_MISSING_PIPES",
            "Cannot compose: some pipes lack a last-gen video",
            serde_json::json!({ "missingPipes": missing.clone(), "selected": false, "pipeCount": pipes.len() }),
        ));
    }

    // Output dir: the session-level generation tree under the session root
    // (same precedence as the provider engine: session dir → project dir →
    // default app-data tree, then the session-name folder).
    let session_name = composer.name.clone();
    let session_root = match media_root.clone().filter(|r| !r.trim().is_empty()) {
        Some(r) => std::path::Path::new(r.trim()).join(safe_session_name(&session_name)),
        None => {
            let base = dirs::data_local_dir()
                .map(|d| d.join("com.visionmachine.desktop").join("media"))
                .unwrap_or_else(std::env::temp_dir);
            base.join(safe_session_name(&session_name))
        }
    };
    let out_path = session_root.join("session-video").join("session.mp4");
    let out_dir = session_root.join("session-video");
    let out_dir_str = out_dir.to_string_lossy().into_owned();

    let manifest_entries: Vec<serde_json::Value> = sources
        .iter()
        .map(|s| serde_json::json!({ "label": s.label, "videoPath": s.path }))
        .collect();
    // All-pipe mode that skipped gated clips: say so in the success envelope
    // (and the on-disk output.json mirror) so the user knows which pipes are
    // waiting on the L3 re-heal instead of assuming the session video is
    // complete.
    let skipped_degraded_entries: Vec<serde_json::Value> = degraded
        .iter()
        .map(|name| serde_json::json!({ "label": name, "status": "download_degraded" }))
        .collect();

    let session_id = input.session_id.clone();
    // 0012: compose normalize-to target from the session's stored
    // resolution/orientation/custom size + crop mode. Legacy composer ->
    // (0,0)/"center" = classic byte-identical path.
    use crate::generation::target_dims;
    let (tw, th) = target_dims(
        &composer.resolution,
        &composer.orientation,
        composer.custom_width,
        composer.custom_height,
    );
    let target_w = tw;
    let target_h = th;
    let crop_mode = composer.crop_mode.clone();
    let emit_progress = |phase: &str, progress: Option<f64>, detail: &str| {
        let _ = app.emit_to(
            "main",
            "composition-progress",
            serde_json::json!({
                "sessionId": session_id,
                "phase": phase,
                "progress": progress,
                "detail": detail,
            }),
        );
    };

    emit_progress("preparing", Some(0.0), "Preparing sources");
    let (_operation_id, cancel) =
        state
            .compose_registry
            .start(&input.session_id)
            .map_err(|_| {
                composition_error(
                    "COMPOSITION_ALREADY_RUNNING",
                    "Session video composition is already running",
                    serde_json::json!({ "sessionId": input.session_id }),
                )
            })?;
    let worker_cancel = std::sync::Arc::clone(&cancel);
    let result = tokio::task::spawn_blocking(move || {
        let manifest_dir = std::path::Path::new(&out_dir_str);
        crate::generation::compose_session_video(
            &ffmpeg,
            &sources,
            &out_path,
            manifest_dir,
            &worker_cancel,
            target_w,
            target_h,
            &crop_mode,
        )
    })
    .await;
    state.compose_registry.finish(&input.session_id);
    let result = result
        .map_err(|e| {
            composition_error(
                "COMPOSITION_TASK_JOIN_FAILED",
                "Composition worker could not complete",
                serde_json::json!({ "error": e.to_string() }),
            )
        })?
        .map_err(map_composition_error)?;

    emit_progress("finalizing", Some(1.0), "Finalizing output");
    // output.json mirrors the provider convention so the backfill / log
    // paths can treat a session video like any generated artifact.
    let _ = crate::generation::write_json(
        &out_dir.join("output.json"),
        &serde_json::json!({
            "kind": "session",
            "videoPath": result.output_path,
            "ffmpegSource": result.ffmpeg_source,
            "sourcePipes": manifest_entries,
            "skippedPipes": skipped_degraded_entries,
        }),
    );

    // Persist the composed artifact AT THE SESSION LEVEL (the composer row),
    // not only in the (optional) generation-group row: re-opening the session
    // re-attaches it in the tool panel even after a restart.
    //
    // NON-FATAL: the video already exists on disk by the time we get here —
    // a DB hiccough must not reject the command (the frontend would surface
    // a failure for a compose that actually succeeded, and the progress
    // badge would be left stranded). Log + continue; re-persistence happens
    // naturally on the next composer save for that session.
    //
    // NB: the `state.db` guard taken at the top of this function lives to the
    // function's end (a temporary borrow), and `tokio::sync::Mutex` is NOT
    // re-entrant — re-locking it here from the same task is a self-deadlock
    // (the compose hangs forever on "finalizing" with ffmpeg already done).
    // The persist must therefore go through a FRESH, scoped lock: a
    // short-lived `match { … }` block whose guard drops on the block's end,
    // which is what this block does.
    match {
        let db = state.db.lock().await;
        let mut composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| e.to_string())?;
        composer.session_video_path = Some(result.output_path.clone());
        // Item 10: persist the effective boundary map with the artifact.
        composer.session_video_overlap = if effective_overlap.is_empty() {
            None
        } else {
            Some(effective_overlap.clone())
        };
        db.save_composer(&composer).await.map_err(|e| e.to_string())
    } {
        Ok(()) => {}
        Err(e) => {
            log::warn!("compose_session_video: persist session_video_path failed (non-fatal): {e}");
        }
    }

    Ok(serde_json::json!({
        "outputPath": result.output_path,
        "ffmpegSource": result.ffmpeg_source,
        "sourcePipes": manifest_entries.iter().map(|v| v["label"].clone()).collect::<Vec<_>>(),
        "skippedPipes": skipped_degraded_entries.iter().map(|v| v["label"].clone()).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
pub struct CancelCompositionInput {
    pub session_id: String,
}

/// Request cancellation of the active composition for one session. The
/// blocking worker observes the flag and terminates the current ffmpeg/ffprobe
/// child; the original compose command resolves with COMPOSITION_CANCELLED.
#[tauri::command]
pub async fn cancel_session_video_composition(
    input: CancelCompositionInput,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    Ok(state.compose_registry.cancel(&input.session_id))
}

/// Open the media folder for a session (or its owning project) in the OS file
/// explorer (Windows Explorer / Finder / xdg-open). The backend owns the
/// media-root resolution (session directory_path → project directory_path →
/// default app-data tree) so the UI just names the scope. Missing folders are
/// created first so the explorer always lands somewhere real.
#[tauri::command]
pub async fn reveal_media_folder(
    scope: String,
    id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let dir = match scope.as_str() {
        "project" => {
            let row = sqlx::query("SELECT directory_path FROM projects WHERE id = ?")
                .bind(&id)
                .fetch_optional(&state.db.lock().await.pool)
                .await
                .map_err(|e| e.to_string())?;
            match row
                .and_then(|r| r.try_get::<Option<String>, _>(0).ok())
                .flatten()
            {
                Some(dir) => {
                    let trimmed = dir.trim();
                    if trimmed.is_empty() {
                        return Err("project has no media folder set yet".to_string());
                    }
                    trimmed.to_string()
                }
                None => return Err("project not found".to_string()),
            }
        }
        "session" => {
            // Mirror start_generation exactly: resolve the base root
            // (session dir → project dir → app-data tree), then append the
            // session name — that is where the engine writes media.
            let db = state.db.lock().await;
            let session_name = db
                .get_composer(&id)
                .await
                .map(|c| c.name)
                .unwrap_or_default();
            let base = resolve_media_root(&db, &id).await;
            let root = match base.filter(|r| !r.trim().is_empty()) {
                Some(r) => std::path::Path::new(r.trim()).to_path_buf(),
                None => dirs::data_local_dir()
                    .map(|d| d.join("com.visionmachine.desktop").join("media"))
                    .unwrap_or_else(std::env::temp_dir),
            };
            root.join(safe_session_name(&session_name))
                .to_string_lossy()
                .into_owned()
        }
        _ => return Err(format!("unknown media scope: {scope}")),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {dir}: {e}"))?;
    reveal_dir_in_explorer(&dir)
}

/// Open `dir` in the OS file explorer, revealing the folder itself.
/// Windows: `explorer /select` (falls back to plain explorer); macOS:
/// `open -R`; Linux: `xdg-open`. *nix builds need no code changes.
fn reveal_dir_in_explorer(dir: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(dir)
            .spawn()
            .map_err(|e| format!("failed to open explorer: {e}"))?;
        Ok(dir.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        cmd.args(["-R", dir])
            .spawn()
            .map_err(|e| format!("failed to open Finder: {e}"))?;
        Ok(dir.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(dir)
            .spawn()
            .map_err(|e| format!("failed to open file manager: {e}"))?;
        Ok(dir.to_string())
    }
}

#[derive(Deserialize)]
pub struct ReadMediaFileInput {
    pub path: String,
}

/// Serve a media-tree artifact to the webview (Phase E): per-project media
/// roots can't be a static asset-protocol scope, so the command validates the
/// requested path against a known session/project media root and returns the
/// raw bytes. No arbitrary file reads — a path outside the media roots is
/// rejected.
#[tauri::command]
pub async fn read_media_file(
    input: ReadMediaFileInput,
    state: State<'_, AppState>,
) -> Result<Vec<u8>, String> {
    let requested = std::path::PathBuf::from(input.path.trim());
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!(
            "path not inside a known media root: {}",
            input.path
        ));
    }
    if !requested.is_file() {
        return Err(format!("media file not found: {}", input.path));
    }
    std::fs::read(&requested).map_err(|e| format!("read {}: {e}", requested.display()))
}

/// Final-cut audio import (R7 Cut tab, S2d): copy a user-picked audio file
/// into the session's `audio/` subfolder and return the registered on-disk
/// assetPath to store on the track's `assetPath`. Session audio is SESSION-
/// level, so it lives under the session's own media dir (the same tree the
/// engine writes media into: session dir -> project dir -> default app-data),
/// NOT under a pipe. The copy is byte-for-byte (std::fs::copy); a same-name
/// file is de-duplicated with a numeric suffix so a second import of a
/// differently-named-but-same-basename clip never clobbers the first. Only a
/// bounded set of audio extensions is accepted (a Cut-track source), and a
/// size cap keeps an accidental multi-GB import from wedging the compose.
#[derive(Deserialize)]
pub struct CopyAudioInput {
    pub session_id: String,
    pub source_path: String,
}

#[tauri::command]
pub async fn copy_audio_to_session(
    input: CopyAudioInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    const AUDIO_EXTS: &[&str] = &["mp3", "wav", "ogg", "m4a", "flac", "aac"];
    const AUDIO_MAX_BYTES: u64 = 200 * 1024 * 1024; // 200 MB
    let src = std::path::PathBuf::from(input.source_path.trim());
    if !src.is_file() {
        return Err(format!("audio source not found: {}", src.display()));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !AUDIO_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "unsupported audio type '{}' — expected one of {AUDIO_EXTS:?}",
            ext
        ));
    }
    let len = src
        .metadata()
        .map_err(|e| format!("stat audio source: {e}"))?
        .len();
    if len == 0 {
        return Err("audio source is empty".into());
    }
    if len > AUDIO_MAX_BYTES {
        return Err(format!(
            "audio source is {len} bytes — over the 200 MB cut-import cap"
        ));
    }
    // Session media dir: <root>/<safe session name>/audio/ (mirrors reveal_media_folder).
    let db = &state.db.lock().await;
    let session_name = db
        .get_composer(&input.session_id)
        .await
        .map(|c| c.name)
        .unwrap_or_default();
    let base = resolve_media_root(db, &input.session_id)
        .await
        .ok_or("no media root resolved for the session")?;
    let audio_dir = std::path::Path::new(base.as_str())
        .join(safe_session_name(&session_name))
        .join("audio");
    std::fs::create_dir_all(&audio_dir)
        .map_err(|e| format!("create audio dir {:?}: {e}", audio_dir))?;
    // De-dup a same-basename import: track.mp4 / track2.mp4 / track3.mp4…
    let base_name = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let mut n = 2;
    let mut dest = audio_dir.join(format!("{base_name}.{ext}"));
    while dest.exists() {
        dest = audio_dir.join(format!("{base_name}{n}.{ext}"));
        n += 1;
    }
    std::fs::copy(&src, &dest).map_err(|e| format!("copy audio into session: {e}"))?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Final-cut waveform source (R7 Cut tab, S2f): decode a copied audio file
/// into a REAL amplitude envelope — ffmpeg resamples it to mono 8 kHz raw
/// f32le, we read the PCM, and return per-bucket peak magnitudes (0..1)
/// plus the decoded duration in seconds. 8 kHz is far more than enough to
/// represent a waveform's amplitude shape while keeping the decode tiny
/// (a 10-minute clip is ~19 MB of samples, read once). This is what the
/// Cut panel draws under a track so the owner sees the true source and can
/// eyeball the selected `srcInSec..srcOutSec` range against it. No ffmpeg
/// (the tiny variant) is a clean, concrete error, not a fabricated curve.
#[derive(Deserialize)]
pub struct AudioPeaksInput {
    pub path: String,
    /// Number of amplitude buckets for the returned envelope.
    pub buckets: u32,
}

#[derive(Serialize, Clone)]
pub struct AudioPeaks {
    /// One peak magnitude per bucket, each clamped to 0.0..=1.0 (normalized
    /// against the loudest bucket so the tallest bar reads full-height).
    pub peaks: Vec<f32>,
    /// Decoded duration in seconds (0.0 when nothing decoded).
    pub duration: f32,
}

#[tauri::command]
pub async fn read_audio_peaks(
    input: AudioPeaksInput,
    state: State<'_, AppState>,
) -> Result<AudioPeaks, String> {
    let ffmpeg = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err("ffmpeg is not available — the amplitude graph can't be decoded in the tiny variant".into());
    }
    let path = input.path.trim().to_string();
    if path.is_empty() {
        return Err("no audio path given".into());
    }
    // Media-root guard (the same check as read_media_file): the waveform is
    // decoded only for a file that is already inside a known media tree — i.e.
    // the session-audio copy registered by copy_audio_to_session. Never an
    // arbitrary filesystem path.
    let requested = std::path::PathBuf::from(&path);
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!("path not inside a known media root: {path}"));
    }
    if !requested.is_file() {
        return Err(format!("audio file not found: {path}"));
    }
    let buckets = (input.buckets.clamp(24, 1000)).max(24) as usize;

    // The decode is CPU-bound; run it off the async runtime so a long file
    // never stalls the UI event loop (the same pattern the proxy/ffmpeg
    // generators in this crate use with spawn_blocking).
    let result = tokio::task::spawn_blocking(move || -> Result<AudioPeaks, String> {
        let mut cmd = crate::generation::ffmpeg::silent_command(&ffmpeg.path);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .arg("-i")
            .arg(&path)
            .args(["-ac", "1", "-ar", "8000", "-f", "f32le", "-"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let out = cmd
            .output()
            .map_err(|e| format!("spawn ffmpeg for peaks: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "ffmpeg failed to decode {path} for the waveform: {}",
                err.chars().take(240).collect::<String>()
            ));
        }
        let bytes = out.stdout;
        let (peaks, duration) = compute_audio_peaks(&bytes, buckets);
        Ok(AudioPeaks { peaks, duration })
    })
    .await
    .map_err(|e| format!("audio peak decode task: {e}"))?;
    result
}

/// Pure amplitude-envelope math for the Cut-tab waveform (S2f), split out of
/// `read_audio_peaks` so it is unit-testable WITHOUT ffmpeg. `bytes` is the
/// mono 8 kHz little-endian f32 PCM the decoder emits: for each of `buckets`
/// equal sample ranges, record the peak magnitude (max |sample|), then scale
/// every bucket against the loudest one so the tallest bar reads 1.0.
/// Returns the normalized peaks + the decoded duration in seconds (0 when no
/// samples). A `buckets` below 24 or over 1000 is clamped to that window
/// (callers pass 128). The last bucket always runs to the true sample end so
/// a sample count that isn't a multiple of `buckets` is never dropped.
fn compute_audio_peaks(bytes: &[u8], buckets_in: usize) -> (Vec<f32>, f32) {
    const RESAMPLE_HZ: f32 = 8000.0;
    let buckets = buckets_in.clamp(24, 1000).max(24);
    let n_samples = bytes.len() / 4;
    if n_samples == 0 {
        return (vec![0.0; buckets], 0.0);
    }
    let duration = n_samples as f32 / RESAMPLE_HZ;
    let mut peaks = vec![0.0f32; buckets];
    let per = n_samples / buckets;
    for b in 0..buckets {
        let start = b * per;
        let end = if b == buckets - 1 { n_samples } else { start + per };
        let mut m = 0.0f32;
        for c in bytes[start * 4..end * 4].chunks_exact(4) {
            let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs();
            if v > m {
                m = v;
            }
        }
        peaks[b] = m;
    }
    let gmax = peaks.iter().cloned().fold(0.0f32, f32::max).max(1e-6);
    for p in peaks.iter_mut() {
        *p = (*p / gmax).clamp(0.0, 1.0);
    }
    (peaks, duration)
}

/// Open a media-tree artifact (a generated or composed video) in the OS's
/// default player — the top panel's "play outside" affordance. Same
/// media-root guard as `read_media_file` (no arbitrary paths escape the
/// media trees), then hand the path to the platform opener: `start` on
/// Windows, `open` on macOS, `xdg-open` elsewhere. The spawn is fire-and-
/// forget like `reveal_dir_in_explorer`; a player that fails to start
/// surfaces the OS error, not a silent no-op.
#[tauri::command]
pub async fn open_media_in_player(
    input: ReadMediaFileInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let requested = std::path::PathBuf::from(input.path.trim());
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!(
            "path not inside a known media root: {}",
            input.path
        ));
    }
    if !requested.is_file() {
        return Err(format!("media file not found: {}", input.path));
    }

    #[cfg(target_os = "windows")]
    {
        // `start` needs the shell; a bare Command::new("start") would fail.
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", &requested.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(&requested)
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(&requested)
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
}

/// Input for the `backfill_media_proxies` command.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfillMediaProxiesInput {
    pub session_id: String,
}

/// Counts returned by `backfill_media_proxies` (camelCase on the wire).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfillMediaProxiesResult {
    pub videos_done: u64,
    pub images_done: u64,
    pub skipped: u64,
    pub errors: u64,
}

/// Bound on the backfill walk — a session tree is small in practice; this
/// protects a pathological tree from an unbounded recursive scan (and from
/// an unbounded number of ffmpeg encodes).
const BACKFILL_MAX_FILES: usize = 2000;

/// Proxy sibling for a video original (`video.mp4` -> `video.proxy.mp4`).
/// Mirrors `crate::generation::media::proxy_path` (not re-exported to this
/// module); kept local so the backfill walk stays self-contained.
fn backfill_proxy_path(original: &std::path::Path) -> std::path::PathBuf {
    let parent = original
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let stem = original
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    let ext = original.extension().and_then(|s| s.to_str());
    let name = match ext {
        Some(e) if !e.is_empty() => format!("{stem}.proxy.{e}"),
        _ => format!("{stem}.proxy"),
    };
    parent.join(name)
}

/// Thumb sibling for an image original (`ref.png` -> `ref.thumb.jpg`).
/// Mirrors `crate::generation::media::thumb_path` (see `backfill_proxy_path`).
fn backfill_thumb_path(original: &std::path::Path) -> std::path::PathBuf {
    let parent = original
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let stem = original
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("ref");
    parent.join(format!("{stem}.thumb.jpg"))
}

/// Collect backfill candidates under `dir`: original `*.mp4` videos and
/// `*.png|jpg|jpeg` images, excluding the derivatives themselves
/// (`*.proxy.mp4`, `*.thumb.jpg`). `budget` bounds the total scan.
fn backfill_collect(
    dir: &std::path::Path,
    videos: &mut Vec<std::path::PathBuf>,
    images: &mut Vec<std::path::PathBuf>,
    budget: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    let iter = match std::fs::read_dir(dir) {
        Ok(i) => i,
        Err(_) => return,
    };
    for entry in iter.flatten() {
        if *budget == 0 {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            backfill_collect(&path, videos, images, budget);
        } else if path.is_file() {
            *budget -= 1;
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "mp4" && !name.ends_with(".proxy.mp4") {
                videos.push(path);
            } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg")
                && !name.ends_with(".thumb.jpg")
            {
                images.push(path);
            }
        }
    }
}

/// Encode one 240p video proxy on the blocking pool (same args as the
/// provider engine's `generate_video_proxy`). `Ok(())` when the proxy was
/// written; `Err` carries the ffmpeg tail.
async fn backfill_video_proxy(ffmpeg_path: &str, original: &std::path::Path) -> Result<(), String> {
    let ffmpeg_path = ffmpeg_path.to_string();
    let original_owned = original.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let proxy = backfill_proxy_path(&original_owned);
        let out = crate::generation::ffmpeg::silent_command(&ffmpeg_path)
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &original_owned.to_string_lossy(),
                "-vf",
                "scale=-2:240",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-crf",
                "28",
                "-an",
                "-y",
                &proxy.to_string_lossy(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .map_err(|e| format!("spawn ffmpeg: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("proxy worker: {e}"))?
}

/// Encode one 320px JPEG thumb on the blocking pool (same args as the
/// provider engine's `generate_image_thumb`).
async fn backfill_image_thumb(ffmpeg_path: &str, original: &std::path::Path) -> Result<(), String> {
    let ffmpeg_path = ffmpeg_path.to_string();
    let original_owned = original.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let thumb = backfill_thumb_path(&original_owned);
        let out = crate::generation::ffmpeg::silent_command(&ffmpeg_path)
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &original_owned.to_string_lossy(),
                "-vf",
                "scale=320:-2",
                "-q:v",
                "2",
                "-y",
                &thumb.to_string_lossy(),
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .map_err(|e| format!("spawn ffmpeg: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("proxy worker: {e}"))?
}

/// Backfill missing proxies/thumbs for a session's existing media (legacy
/// artifacts written before proxy generation existed). Walks the session
/// media tree and, for every original `*.mp4` without a `.proxy.mp4`
/// sibling, encodes a 240p proxy; for every original PNG/JPG without a
/// `.thumb.jpg` sibling, encodes a 320px thumb. Idempotent: files that
/// already have their derivative are counted as `skipped` and left alone.
/// Derivative files themselves (`*.proxy.mp4`, `*.thumb.jpg`) are ignored.
/// Only files under known media roots are processed (same guard as
/// `read_media_file`). ffmpeg work runs on the blocking pool; per-file
/// failures are counted in `errors` and never fail the command.
#[tauri::command]
pub async fn backfill_media_proxies(
    input: BackfillMediaProxiesInput,
    state: State<'_, AppState>,
) -> Result<BackfillMediaProxiesResult, String> {
    // Resolve the session root (same precedence as the other commands:
    // session directory_path -> project directory_path -> default tree,
    // then the session-name folder).
    let (media_root, session_name) = {
        let db = &state.db.lock().await;
        let media_root = resolve_media_root(db, &input.session_id).await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("load composer: {e}"))?;
        (media_root, composer.name)
    };
    let media_root = match media_root.filter(|r| !r.trim().is_empty()) {
        Some(r) => r,
        None => {
            return Ok(BackfillMediaProxiesResult {
                videos_done: 0,
                images_done: 0,
                skipped: 0,
                errors: 0,
            })
        }
    };
    let session_root = std::path::Path::new(&media_root).join(safe_session_name(&session_name));
    // Media-root guard: only process files under known roots.
    {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        if !roots.iter().any(|root| session_root.starts_with(root)) {
            return Err(format!(
                "session media root not inside a known media root: {}",
                session_root.display()
            ));
        }
    }
    if !session_root.is_dir() {
        return Ok(BackfillMediaProxiesResult {
            videos_done: 0,
            images_done: 0,
            skipped: 0,
            errors: 0,
        });
    }
    // Resolve ffmpeg once (probing is slow; never per file).
    let ffmpeg = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err(
            "ffmpeg not available - backfill needs a bundled (Full) build, a user path, or a system ffmpeg"
                .to_string(),
        );
    }
    // Collect candidates (sync walk; the tree is small and bounded).
    let mut videos: Vec<std::path::PathBuf> = Vec::new();
    let mut images: Vec<std::path::PathBuf> = Vec::new();
    let mut budget = BACKFILL_MAX_FILES;
    backfill_collect(&session_root, &mut videos, &mut images, &mut budget);

    let mut result = BackfillMediaProxiesResult {
        videos_done: 0,
        images_done: 0,
        skipped: 0,
        errors: 0,
    };
    for video in &videos {
        if backfill_proxy_path(video).is_file() {
            result.skipped += 1;
            continue;
        }
        match backfill_video_proxy(&ffmpeg.path, video).await {
            Ok(()) => result.videos_done += 1,
            Err(e) => {
                result.errors += 1;
                log::warn!("[Backfill] video proxy failed for {}: {e}", video.display());
            }
        }
    }
    for image in &images {
        if backfill_thumb_path(image).is_file() {
            result.skipped += 1;
            continue;
        }
        match backfill_image_thumb(&ffmpeg.path, image).await {
            Ok(()) => result.images_done += 1,
            Err(e) => {
                result.errors += 1;
                log::warn!("[Backfill] image thumb failed for {}: {e}", image.display());
            }
        }
    }
    log::info!(
        "[Backfill] session {}: {} video(s), {} image(s), {} skipped, {} error(s)",
        input.session_id,
        result.videos_done,
        result.images_done,
        result.skipped,
        result.errors
    );
    Ok(result)
}

// ── L3 video-download heal (2026-11-11 CDN egress-gate flap) ──────────────
//
// `run_video_stage` no longer hard-fails a COMPLETED render when the
// provider CDN gates our client egress (403): it writes a `download_failed`
// marker into the task's `output.json` (videoUrl + providerTaskId survive)
// and degrades to the remote URL. This command heals those markers when
// the gate lifts — the same URL that 403s at 00:57 downloaded fine hours
// earlier (Nov 10), so a re-GET on session load recovers the burned
// render without re-paying for it.

/// Input for the `retry_failed_video_downloads` command. No rename attribute:
/// the wire arg is `session_id` (snake_case), exactly like the other
/// session-scoped commands (`BackfillMediaProxiesInput`); only the RESULT
/// is camelCase. A rename here would silently break deserialization
/// (`missing field sessionId`), the L3 pass would never run, and the
/// degraded markers would heal on no session load.
#[derive(Deserialize)]
pub struct RetryFailedVideoDownloadsInput {
    pub session_id: String,
}

/// Healed markers + a still-gated marker count, returned to the frontend
/// (camelCase on the wire) so the session can flip its pipe
/// `last_generation` row from error to done and persist it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryFailedVideoDownloadsResult {
    /// Task ids whose `download_failed` marker was re-fetched and
    /// rewritten to `done` (the frontend patches + persists those
    /// pipes' `last_generation`).
    pub healed: Vec<String>,
    /// Markers still 403 after all bounded attempts — the gate is closed
    /// right now; the next session load retries for free.
    pub still_gated: Vec<String>,
}

/// Bound on the heal walk — a session tree is small in practice; this
/// protects a pathological tree from an unbounded recursive scan (mirrors
/// `BACKFILL_MAX_FILES`).
const REHEAL_MAX_FILES: usize = 2000;

/// One pass over a session's media tree: for every task `output.json`
/// carrying a `download_failed` marker, re-GET the recorded `videoUrl`
/// (the same hardened plain→Bearer download the task used, bounded) and,
/// when the bytes land, rewrite the marker to `done`. A successful re-fetch
/// is the whole heal: the 240p proxy is the next `backfill_media_proxies`
/// pass's job (it already skips files that have one), and the composer row
/// is patched by the frontend from the `healed` list. Best-effort: each
/// marker's failure is logged, never fatal to the pass.
#[tauri::command]
pub async fn retry_failed_video_downloads(
    input: RetryFailedVideoDownloadsInput,
    state: State<'_, AppState>,
) -> Result<RetryFailedVideoDownloadsResult, String> {
    let mut healed: Vec<String> = Vec::new();
    let mut still_gated: Vec<String> = Vec::new();

    // Same root precedence as the task writer: session dir_path ->
    // project dir_path -> default tree, then the session-name folder. The
    // DB lock is held ONLY for this resolve block and dropped BEFORE the
    // network re-fetch — a heal must never hold the DB mutex across a
    // multi-minute CDN ride-out (that would stall every other DB op).
    let (session_root, video_key, session_profile) = {
        let db = &state.db.lock().await;
        let media_root = match resolve_media_root(db, &input.session_id).await {
            Some(r) => r,
            None => {
                log::warn!(
                    "[Reheal] session {}: no media root resolved — L3 heal skipped",
                    input.session_id
                );
                return Ok(RetryFailedVideoDownloadsResult { healed, still_gated });
            }
        };
        let composer = match db
            .get_composer(&input.session_id)
            .await
        {
            Ok(c) => c,
            Err(e) => {
                log::warn!(
                    "[Reheal] session {}: load composer failed ({e}) — L3 heal aborted",
                    input.session_id
                );
                return Err(format!("load composer: {e}"));
            }
        };
        let session_root =
            std::path::PathBuf::from(media_root).join(safe_session_name(&composer.name));
        // P5 cheap pre-check: a session with NO degraded task rows can't have a
        // `download_failed` marker, so skip the whole (bounded but still O(files)
        // + per-marker CDN ride-out) walk on session load. The L2 marker is only
        // ever written for a task whose row's `output_path` degraded to the
        // remote URL; a healed task flips that row back to a local path. Count
        // rows whose output is still a remote URL: zero → nothing to scan.
        let degraded_rows: i64 = sqlx::query(
            "SELECT COUNT(*) FROM video_generation_tasks \
             WHERE session_id = ? AND output_path LIKE 'http%'",
        )
        .bind(&input.session_id)
        .fetch_one(&db.pool)
        .await
        .map(|r| r.try_get::<i64, _>(0).unwrap_or(0))
        .unwrap_or(0);
        if degraded_rows == 0 {
            log::info!(
                "[Reheal] session {}: no degraded task rows — skipped file walk (pre-check)",
                input.session_id
            );
            return Ok(RetryFailedVideoDownloadsResult { healed, still_gated });
        }
        // The download key: the SESSION's OWN profile video slot first (the
        // tasks ran under it — e.g. profile "hi4"), then the default profile
        // (the task stage's fallback when its own profile carries no key).
        // An empty key is legal: a plain-GET-only retry. Note:
        // `profile_settings` is keyed by profile ID, so the session's profile
        // must be resolved to its ID (the session→project→profile join),
        // never the human-readable name.
        fn video_key_of(raw: Option<String>) -> Option<String> {
            raw.and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok())
                .map(|v| crate::commands::settings::normalize_settings(&v).providers.video.api_key)
                .filter(|k| !k.trim().is_empty())
        }
        let session_profile: Option<String> = sqlx::query(
            "SELECT pr.id FROM sessions s \
                 JOIN projects p ON p.id = s.project_id \
                 JOIN profiles pr ON pr.id = p.profile_id \
                 WHERE s.id = ?",
        )
        .bind(&input.session_id)
        .fetch_optional(&db.pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<Option<String>, _>(0).ok())
        .flatten()
        .filter(|p| !p.trim().is_empty());
        let video_key: String = match session_profile.clone() {
            Some(p) => {
                if let Some(k) = video_key_of(db.get_profile_settings(&p).await.ok().flatten()) {
                    k
                } else {
                    video_key_of(db.get_profile_settings("default").await.ok().flatten())
                        .unwrap_or_default()
                }
            }
            None => video_key_of(db.get_profile_settings("default").await.ok().flatten())
                .unwrap_or_default(),
        };
        (session_root, video_key, session_profile)
    };
    if !session_root.is_dir() {
        log::warn!(
            "[Reheal] session {}: media root {} does not exist — L3 heal skipped",
            input.session_id,
            session_root.display()
        );
        return Ok(RetryFailedVideoDownloadsResult { healed, still_gated });
    }
    log::info!(
        "[Reheal] session {} pass start: root={} video_key={} (profile={})",
        input.session_id,
        session_root.display(),
        if video_key.is_empty() { "none (plain GET)" } else { "present" },
        session_profile.as_deref().unwrap_or("default")
    );

    // Collect every task `output.json` under the session root (bounded,
    // no DB lock held).
    let mut output_files: Vec<std::path::PathBuf> = Vec::new();
    let mut budget = REHEAL_MAX_FILES;
    collect_output_json_files(&session_root, &mut output_files, &mut budget);
    if output_files.is_empty() {
        // A root with zero output.json is almost always a root-resolution
        // mismatch (the writer used a different tree) — say so explicitly.
        log::warn!(
            "[Reheal] session {}: no output.json under {} — nothing to scan (root mismatch?)",
            input.session_id,
            session_root.display()
        );
        return Ok(RetryFailedVideoDownloadsResult { healed, still_gated });
    }

    // Network re-fetch (NO DB lock held): ride out the CDN egress-gate flap.
    for path in &output_files {
        let raw = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(_) => continue,
        };
        let marker: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => continue,
        };
        // Only the L2 marker: status "download_failed" + a re-fetchable URL.
        if marker.get("status").and_then(|s| s.as_str()) != Some("download_failed") {
            continue;
        }
        let video_url = match marker.get("videoUrl").and_then(|v| v.as_str()) {
            Some(u) if !u.trim().is_empty() => u.to_string(),
            _ => continue,
        };
        let dest = match marker.get("videoPath").and_then(|v| v.as_str()) {
            Some(p) if !p.trim().is_empty() => std::path::PathBuf::from(p),
            _ => continue,
        };
        // The task id is the task-scoped dir this marker lives in
        // (<root>/<pipe>/<task_id>/output.json) — the DB row to repair.
        let task_id = dest
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        let ok = crate::generation::ProviderEngine::retry_fetch_video_download(
            &video_url,
            &dest,
            &video_key,
            2, // one 4xx is already bounded-retried inside; 2 outer passes ride the flap
        )
        .await
        .is_ok();
        if !ok {
            log::warn!(
                "[Reheal] video download still gated for task {task_id} ({video_url}); retried on the next session load"
            );
            still_gated.push(task_id);
            continue;
        }
        // Rewrote the artifact: flip the marker to done (the error fields
        // drop, so the NEXT load finds nothing to re-heal — idempotent).
        let done = serde_json::json!({
            "videoPath": dest.to_string_lossy(),
            "videoUrl": video_url,
            "status": "done",
        });
        if let Err(e) = crate::generation::write_json(path, &done) {
            log::warn!("[Reheal] task {task_id} marker rewrite failed: {e}");
            continue;
        }
        // 240p proxy for the 180px top panel (non-fatal; blocking pool) —
        // the next `backfill_media_proxies` pass would otherwise pick this
        // up, but a same-load refresh should already show the preview.
        crate::generation::generate_video_proxy(&dest).await;
        healed.push(task_id.clone());
        log::info!(
            "[Reheal] task {task_id} download recovered: {video_url} -> {}",
            dest.to_string_lossy()
        );
        if task_id.is_empty() {
            continue;
        }
        // ── DB repair (brief locks, no network) ─────────────────────────
        // 1) Task row: the DEGRADED path already persisted status "done"
        //    with output_path = the remote URL; a pre-fix row says "error".
        //    Either way the local file now exists → point at it. An
        //    "error" row becomes "done" (the render DID complete).
        let task_repair = {
            let db = &state.db.lock().await;
            let row = db.get_generation_task_row(&task_id).await.ok().flatten();
            if let Some(row_ref) = row.as_ref() {
                let status = if row_ref.status == "error" { "done" } else { row_ref.status.as_str() };
                let _ = db
                    .update_generation_task(
                        &task_id,
                        status,
                        row_ref.progress,
                        row_ref.stages_json.as_deref().unwrap_or("[]"),
                        Some(&dest.to_string_lossy()),
                        None,
                    )
                    .await;
            }
            row
        };
        // 2) Piece record (generation_logs): the terminal task event wrote a
        //    piece with an error / URL outputRef; flip it to done + local
        //    path so the session's piece history is consistent again.
        let log_entry = {
            let db = &state.db.lock().await;
            db.get_generation_log(&task_id).await.ok().flatten()
        };
        if let Some(mut entry) = log_entry {
            let mut changed = false;
            if let Some(pieces) = entry.get_mut("pieces").and_then(|p| p.as_array_mut()) {
                for piece in pieces.iter_mut() {
                    let is_video_piece = piece
                        .get("kind")
                        .and_then(|k| k.as_str())
                        .is_some_and(|k| k == "video");
                    if is_video_piece
                        && piece
                            .get("status")
                            .and_then(|s| s.as_str())
                            .is_some_and(|s| s != "done")
                    {
                        piece["status"] = serde_json::json!("done");
                        piece["outputRef"] =
                            serde_json::json!(dest.to_string_lossy().into_owned());
                        if let Some(obj) = piece.as_object_mut() {
                            obj.remove("error");
                        }
                        changed = true;
                    }
                }
            }
            if changed {
                let db = &state.db.lock().await;
                let _ = db.add_generation_log(&entry).await;
            }
        }
        // 3) Composer row (pipe.last_generation): the degrade path stored
        //    the remote URL as video_path with status done; point it at the
        //    recovered local file so session-video compose can stage it.
        if let Some(row) = task_repair {
            let repaired = {
                let db = &state.db.lock().await;
                match db.get_composer(&row.session_id).await {
                    Ok(mut composer) => {
                        let pipe_id = row.pipe_id.clone();
                        let mut changed = false;
                        for pipe in composer.pipes.iter_mut() {
                            if pipe.id != pipe_id {
                                continue;
                            }
                            if let Some(lg) = pipe.last_generation.as_mut() {
                                if lg.task_id == task_id
                                    && (lg.video_path.starts_with("http")
                                        || lg.video_path != dest.to_string_lossy())
                                {
                                    lg.video_path = dest.to_string_lossy().into_owned();
                                    lg.status = "done".into();
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            let _ = db.save_composer(&composer).await;
                        }
                        changed
                    }
                    Err(e) => {
                        log::warn!("[Reheal] task {task_id} composer repair failed: {e}");
                        false
                    }
                }
            };
            if repaired {
                log::info!(
                    "[Reheal] task {task_id} composer last_generation re-pointed to {}",
                    dest.to_string_lossy()
                );
            }
        }
    }

    log::info!(
        "[Reheal] session {}: {} marker(s) healed, {} still gated, of {} scanned",
        input.session_id,
        healed.len(),
        still_gated.len(),
        output_files.len()
    );
    Ok(RetryFailedVideoDownloadsResult { healed, still_gated })
}

/// Recursively collect every `output.json` under `dir` (task-scoped dir),
/// bounded by `budget` exactly like `backfill_collect` — a pathological
/// tree must not turn the heal pass into an unbounded scan.
fn collect_output_json_files(
    dir: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
    budget: &mut usize,
) {
    if *budget == 0 {
        return;
    }
    let iter = match std::fs::read_dir(dir) {
        Ok(i) => i,
        Err(_) => return,
    };
    for entry in iter.flatten() {
        if *budget == 0 {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_output_json_files(&path, out, budget);
        } else if path.file_name().and_then(|n| n.to_str()) == Some("output.json") {
            *budget -= 1;
            out.push(path);
        }
    }
}

/// All known media roots: the session `directory_path` trees (0009 — the
/// highest-precedence root `resolve_media_root` uses, and where a session's
/// composed video + generated artifacts land when the user picked a session
/// folder), the project `directory_path` trees, and the default app-data
/// media tree. Mirrors `resolve_media_root` in this module exactly — a root
/// the writer uses must be a root the reader (`read_media_file`) allows,
/// or the tool-panel/top-panel preview silently loses the video.
async fn media_roots(db: &crate::storage::db::Database) -> Vec<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Ok(rows) = sqlx::query("SELECT directory_path FROM sessions WHERE directory_path IS NOT NULL AND directory_path != ''")
        .fetch_all(&db.pool)
        .await
    {
        for r in rows {
            if let Ok(Some(dir)) = r.try_get::<Option<String>, _>(0) {
                let trimmed = dir.trim().to_string();
                if !trimmed.is_empty() {
                    roots.push(std::path::PathBuf::from(trimmed));
                }
            }
        }
    }
    if let Ok(rows) = sqlx::query("SELECT directory_path FROM projects WHERE directory_path IS NOT NULL AND directory_path != ''")
        .fetch_all(&db.pool)
        .await
    {
        for r in rows {
            if let Ok(Some(dir)) = r.try_get::<Option<String>, _>(0) {
                let trimmed = dir.trim().to_string();
                if !trimmed.is_empty() {
                    roots.push(std::path::PathBuf::from(trimmed));
                }
            }
        }
    }
    if let Some(d) = dirs::data_local_dir() {
        roots.push(d.join("com.visionmachine.desktop").join("media"));
    }
    // User catalog containers (the resolve_media_root fallback, one layer
    // per profile) — a reader must allow what the writer can produce.
    if let Some(home) = dirs::home_dir() {
        if let Ok(rows) = sqlx::query("SELECT name FROM profiles")
            .fetch_all(&db.pool)
            .await
        {
            for r in rows {
                if let Ok(Some(n)) = r.try_get::<Option<String>, _>(0) {
                    let n = n.trim().to_string();
                    if !n.is_empty() {
                        roots.push(
                            home.join("VisionMachine")
                                .join(sanitize_dir_name(&n))
                                .join("Projects"),
                        );
                    }
                }
            }
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── S2f: pure waveform peak math (no ffmpeg needed) ───────────────

    /// Build little-endian f32 PCM bytes from a sample list.
    fn pcm_bytes(samples: &[f32]) -> Vec<u8> {
        let mut v = Vec::with_capacity(samples.len() * 4);
        for s in samples {
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn audio_peaks_empty_is_all_zero_and_zero_duration() {
        let (peaks, dur) = compute_audio_peaks(&[], 128);
        assert_eq!(peaks.len(), 128);
        assert!(peaks.iter().all(|p| *p == 0.0));
        assert_eq!(dur, 0.0);
    }

    #[test]
    fn audio_peaks_normalize_to_loudest_bucket_and_compute_duration() {
        // 24 buckets, 2 samples each, at 8 kHz → 48 samples = 6 ms. Bucket
        // k has a uniform amplitude of (k+1)/4 so bucket 23 is the loudest.
        let mut samples = Vec::with_capacity(48);
        for b in 0..24u32 {
            let amp = (b as f32 + 1.0) / 4.0;
            samples.push(amp);
            samples.push(-amp); // abs() must be used for the peak
        }
        let (peaks, dur) = compute_audio_peaks(&pcm_bytes(&samples), 24);
        assert_eq!(peaks.len(), 24);
        // Loudest (bucket 23, raw 6.0) normalizes to 1.0; the softest
        // (bucket 0, raw 0.25) is 0.25/6.0 of the loudest.
        let peaks: Vec<f32> = peaks;
        assert!((peaks[23] - 1.0).abs() < 1e-6, "loudest must be 1.0, got {}", peaks[23]);
        assert!((peaks[0] - 0.25_f32 / 6.0).abs() < 1e-6,
            "first bucket must be raw/gmax = 0.25/6.0, got {}", peaks[0]);
        // Sign-independence: the negative sample in every bucket must not lower
        // the peak (abs() applied).
        for p in &peaks { assert!(*p > 0.0, "a bucket with real amplitude must be > 0"); }
        assert!((dur - 0.006).abs() < 1e-6, "duration must be 48/8000 s, got {dur}");
    }

    #[test]
    fn audio_peaks_last_bucket_reaches_true_sample_end() {
        // 25 samples, 24 buckets → 1 sample per bucket, last bucket takes the
        // remainder so the final sample is not dropped. A single loud tail
        // sample makes the last bucket the loudest (1.0).
        let mut samples = vec![0.1f32; 24];
        samples.push(2.0); // out of range; abs() clamps normalization below
        let (peaks, _) = compute_audio_peaks(&pcm_bytes(&samples), 24);
        let peaks: Vec<f32> = peaks;
        assert!((peaks[23] - 1.0).abs() < 1e-6, "tail sample must be the peak");
    }

    #[test]
    fn audio_peaks_buckets_are_clamped_to_the_24_1000_window() {
        let s = pcm_bytes(&[1.0f32; 256]);
        let (lo, _) = compute_audio_peaks(&s, 5); // < 24 → floor at 24
        assert_eq!(lo.len(), 24, "below-window request must clamp to 24");
        let (hi, _) = compute_audio_peaks(&s, 100_000); // > 1000 → cap at 1000
        assert_eq!(hi.len(), 1000, "above-window request must clamp to 1000");
    }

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

    #[test]
    fn composition_errors_are_stable_json_envelopes() {
        let error = map_composition_error(ComposeError::BothStrategiesFailed {
            copy_detail: "copy failed".into(),
            filter_detail: "filter failed".into(),
        });
        let payload: serde_json::Value = serde_json::from_str(&error).unwrap();
        assert_eq!(payload["code"], "COMPOSITION_FFMPEG_FAILED");
        assert_eq!(payload["details"]["copy"], "copy failed");
        assert_eq!(payload["details"]["filter"], "filter failed");
        assert!(payload["message"].as_str().unwrap().contains("compose"));
    }

    // ── collect_session_images edge cases (filesystem-only, no DB) ──────────

    use crate::models::composer::{Keyframe, Pipe, SubjectReference};
    use std::fs;

    /// Build a pipe with one keyframe and one subject ref, returning it plus
    /// the (stable) ref ids so a test can lay out the matching on-disk dirs.
    fn test_pipes() -> (Vec<Pipe>, String, String) {
        let mut pipe = Pipe::new("Pipe A", 121);
        let mut kf = Keyframe::new(1, 0);
        kf.id = "kf-1".into();
        pipe.keyframes.push(kf);
        let mut sr = SubjectReference::new("url".into(), false);
        sr.id = "sr-1".into();
        sr.kind = "txt2img".into();
        pipe.subject_references.push(sr);
        (vec![pipe], "kf-1".into(), "sr-1".into())
    }

    fn write_file(dir: &std::path::Path, rel: &str) -> std::path::PathBuf {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"img").unwrap();
        p
    }

    #[test]
    fn session_images_classifies_piece_user_task_and_session_level() {
        let (pipes, kf, sr) = test_pipes();
        let root = std::env::temp_dir().join(format!("sib-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::create_dir_all(&root);

        // Piece history (one generation each).
        write_file(
            &root,
            &format!("Pipe A/pieces/keyframes/{kf}/1111111111.png"),
        );
        write_file(
            &root,
            &format!("Pipe A/pieces/subjects/{sr}/2222222222.png"),
        );
        // User-picked base.
        write_file(&root, "Pipe A/user-images/local-x.png");
        // Task-scoped output.
        write_file(&root, "Pipe A/t9/images/last.png");
        // Session-level file with no pipe-owner shape.
        write_file(&root, "session-meta.png");

        let out = collect_session_images(&root, &pipes);
        let _ = fs::remove_dir_all(&root);

        let by_kind: std::collections::HashMap<&str, usize> =
            out.iter()
                .fold(std::collections::HashMap::new(), |mut m, e| {
                    *m.entry(e.source_kind.as_str()).or_insert(0) += 1;
                    m
                });
        assert_eq!(by_kind.get("piece"), Some(&2));
        assert_eq!(by_kind.get("user"), Some(&1));
        assert_eq!(by_kind.get("task"), Some(&1));
        assert_eq!(by_kind.get("other"), Some(&1));
    }

    #[test]
    fn session_images_numbers_piece_generations() {
        let (pipes, kf, _) = test_pipes();
        let root = std::env::temp_dir().join(format!("sib-gen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let base = root.join(format!("Pipe A/pieces/keyframes/{kf}"));
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("100.png"), b"a").unwrap();
        fs::write(base.join("200.png"), b"b").unwrap();
        fs::write(base.join("300.png"), b"c").unwrap();

        let out = collect_session_images(&root, &pipes);
        let _ = fs::remove_dir_all(&root);

        let gens: std::collections::HashMap<&str, u32> = out
            .iter()
            .map(|e| (e.local_path.as_str(), e.generation_no))
            .collect();
        assert_eq!(out.len(), 3);
        assert!(gens.values().any(|&g| g == 1));
        assert!(gens.values().any(|&g| g == 2));
        assert!(gens.values().any(|&g| g == 3));
        // The largest (newest) file is the highest generation.
        let newest = out
            .iter()
            .find(|e| e.label.ends_with("300.png") || e.local_path.ends_with("300.png"))
            .unwrap();
        assert_eq!(newest.generation_no, 3);
    }

    #[test]
    fn session_images_missing_root_is_empty() {
        let (pipes, _, _) = test_pipes();
        let root = std::env::temp_dir().join(format!("sib-none-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // The dir does not exist → collect must return empty, not panic.
        let out = collect_session_images(&root, &pipes);
        assert!(out.is_empty());
    }

    #[test]
    fn session_images_ignores_non_image_files() {
        let (pipes, _, _) = test_pipes();
        let root = std::env::temp_dir().join(format!("sib-nonimg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        write_file(&root, "Pipe A/t9/images/notes.txt");
        write_file(&root, "Pipe A/t9/images/video.mp4");
        write_file(&root, "Pipe A/t9/images/real.png");

        let out = collect_session_images(&root, &pipes);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(out.len(), 1, "only .png counted");
        assert!(out[0].local_path.ends_with("real.png"));
    }

    #[test]
    fn composition_error_preserves_frontend_string_compatibility() {
        let error = composition_error(
            "COMPOSITION_NO_PIPES",
            "No pipes selected",
            serde_json::json!({}),
        );
        let payload: serde_json::Value = serde_json::from_str(&error).unwrap();
        assert_eq!(payload["code"], "COMPOSITION_NO_PIPES");
        assert_eq!(payload["message"], "No pipes selected");
    }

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

    #[test]
    fn mime_from_ext_maps_known_and_defaults_png() {
        assert_eq!(mime_from_ext(Some("jpg")), "image/jpeg");
        assert_eq!(mime_from_ext(Some("jpeg")), "image/jpeg");
        assert_eq!(mime_from_ext(Some("webp")), "image/webp");
        assert_eq!(mime_from_ext(Some("png")), "image/png");
        // Case-insensitive.
        assert_eq!(mime_from_ext(Some("JPG")), "image/jpeg");
        // Unknown / absent -> png default.
        assert_eq!(mime_from_ext(Some("bmp")), "image/png");
        assert_eq!(mime_from_ext(None), "image/png");
    }

    #[test]
    fn to_data_uri_encodes_standard_base64_with_mime() {
        // b"i" -> "aQ==" in standard base64.
        let uri = to_data_uri(b"i", "image/png");
        assert_eq!(uri, "data:image/png;base64,aQ==");
        // Empty bytes still produce a well-formed (empty-payload) URI.
        let empty = to_data_uri(b"", "image/jpeg");
        assert_eq!(empty, "data:image/jpeg;base64,");
    }

    #[test]
    fn persist_user_image_builds_scoped_filename() {
        let dir = std::env::temp_dir().join(format!("vm_userimg_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        let p = persist_user_image(&dir, "kf-123", Some(std::ffi::OsStr::new("png"))).unwrap();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("local-kf-123-"), "name={name}");
        assert!(name.ends_with(".png"), "name={name}");
        // Scoped under the dir, never escapes it.
        assert!(p.starts_with(&dir));

        // Traversal in the ref id is neutralized by safe_dir_name.
        let evil = persist_user_image(&dir, "../evil", Some(std::ffi::OsStr::new("png"))).unwrap();
        assert!(
            evil.starts_with(&dir),
            "escape prevented: {}",
            evil.display()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_user_image_input_round_trips() {
        let v: ReadUserImageInput = serde_json::from_value(serde_json::json!({
            "sessionId": "s",
            "pipeId": "p",
            "refId": "r",
            "filePath": "C:\\x\\y.png"
        }))
        .unwrap();
        assert_eq!(v.session_id, "s");
        assert_eq!(v.file_path, "C:\\x\\y.png");
    }

    // ── 0012 D4: downscale_box ────────────────────────────────────────────────

    #[test]
    fn d4_downscale_box_omits_when_within_cap() {
        // 4000x3000 within 5760 -> no downscale.
        assert_eq!(downscale_box(Some((4000, 3000)), MAX_INPUT_IMAGE_PX), None);
        assert_eq!(downscale_box(Some((5760, 5760)), MAX_INPUT_IMAGE_PX), None);
    }

    #[test]
    fn d4_downscale_box_scales_larger_side_to_cap() {
        // 11520x8640 -> larger 11520 -> scale to 5760, other side
        // 8640 * 5760/11520 = 4320 (even).
        assert_eq!(
            downscale_box(Some((11520, 8640)), MAX_INPUT_IMAGE_PX),
            Some((5760, 4320))
        );
        // Portraits: larger is height.
        assert_eq!(
            downscale_box(Some((8640, 11520)), MAX_INPUT_IMAGE_PX),
            Some((4320, 5760))
        );
    }

    #[test]
    fn d4_downscale_box_unknown_dims_noop() {
        assert_eq!(downscale_box(None, MAX_INPUT_IMAGE_PX), None);
    }

    // ── 0012 D4: read_image_dims (PNG) ────────────────────────────────────────

    #[test]
    fn d4_read_png_dims() {
        // A minimal PNG: signature + IHDR with 16-bit BE w/h.
        let mut b = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // sig
            0x00, 0x00, 0x00, 0x0D, // IHDR length
            0x49, 0x48, 0x44, 0x52, // "IHDR"
        ];
        b.extend_from_slice(&1024u32.to_be_bytes()); // w
        b.extend_from_slice(&512u32.to_be_bytes()); // h
        let dir = std::env::temp_dir().join(format!("vm_d4_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("probe.png");
        std::fs::write(&f, &b).unwrap();
        assert_eq!(read_image_dims(&f), Some((1024, 512)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── download_remote_image (transport-injected stub tests) ────────────────

    #[test]
    fn remote_http_url_guard_rejects_non_http_schemes() {
        for bad in [
            "",
            "   ",
            "file:///C:/x.png",
            "data:image/png;base64,AAAA",
            "C:/x/y.png",
            "//cdn.test/x.png",
            "ftp://cdn.test/x.png",
            "http://",
            "https://",
        ] {
            assert!(validate_remote_http_url(bad).is_err(), "must reject {bad:?}");
        }
        assert!(validate_remote_http_url("https://cdn.test/k1.png").is_ok());
        assert!(validate_remote_http_url("  http://127.0.0.1:8765/a.png  ").is_ok());
    }

    #[test]
    fn image_signature_detects_supported_stills() {
        assert_eq!(
            image_signature(b"\x89PNG\r\n\x1a\nrest"),
            Some(("png", "image/png"))
        );
        assert_eq!(
            image_signature(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]),
            Some(("jpg", "image/jpeg"))
        );
        let mut webp = b"RIFF".to_vec();
        webp.extend_from_slice(&[0; 4]);
        webp.extend_from_slice(b"WEBPVP8 ");
        assert_eq!(image_signature(&webp), Some(("webp", "image/webp")));
        assert_eq!(image_signature(b"<html>nope</html>"), None);
        assert_eq!(image_signature(b""), None);
    }

    #[tokio::test]
    async fn download_remote_image_stub_writes_local_copy_and_returns_result() {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vm_download_image_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let png = b"\x89PNG\r\n\x1a\nstub-bytes";
        let mut fetched: Vec<String> = Vec::new();
        let out = download_remote_image_to(&dir, "k1", "  https://cdn.test/k1.png  ", |url| {
            fetched.push(url);
            let bytes = png.to_vec();
            async move { Ok::<Vec<u8>, String>(bytes) }
        })
        .await
        .unwrap();
        assert_eq!(fetched, vec!["https://cdn.test/k1.png".to_string()]);
        assert_eq!(out["remoteUrl"], "https://cdn.test/k1.png");
        assert_eq!(out["mimeType"], "image/png");
        let local = out["localPath"].as_str().unwrap();
        assert!(std::path::Path::new(local).is_file());
        assert!(local.contains("local-k1"), "safe filename from ref_id: {local}");
        assert!(local.ends_with(".png"), "extension from signature: {local}");
        assert_eq!(std::fs::read(local).unwrap(), png.to_vec());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn download_remote_image_stub_rejects_bad_signature_and_over_cap() {
        let dir = std::env::temp_dir().join(format!(
            "vm_download_bad_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // HTTP 200 with an HTML error page must fail the signature check.
        let err = download_remote_image_to(&dir, "k1", "https://cdn.test/x.png", |_| async {
            Ok::<Vec<u8>, String>(b"<html>not an image</html>".to_vec())
        })
        .await
        .unwrap_err();
        assert!(err.contains("signature"), "{err}");
        // An over-cap body is refused before anything is persisted.
        let err = download_remote_image_to(&dir, "k1", "https://cdn.test/x.png", |_| async {
            Ok::<Vec<u8>, String>(vec![0x89u8; DOWNLOAD_IMAGE_MAX_BYTES + 1])
        })
        .await
        .unwrap_err();
        assert!(err.contains("byte cap"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
