//! Shared pipe-start primitives, home: `generation/` (the business layer).
//!
//! R7 debt paydown: these five symbols used to live in the 157 KB
//! `commands/generation.rs` god-file, which forced `generation/group.rs`
//! (and `commands/director.rs`) to reach UP into the command layer. They are
//! pure business primitives (no Tauri, no command plumbing), so their correct
//! layer is `generation/`. `commands/generation.rs` keeps a `pub use`
//! re-export so every same-layer caller of that module keeps working
//! unchanged; the group coordinator now imports them from `crate::generation`
//! instead — one of the two frozen `generation -> commands` edges paid down.
//!
//! See `ARCHITECTURE.md` → "Tracked debt" and `arch_gate.rs`.

use super::{
    pipe_media_dirs, scrub_file_component, EngineInput, GenerationTaskView, ModelSpecWire,
    TaskRegistry, TaskStatus,
};

/// Unix ms since the epoch (0 on error, which the frontend treats as
/// "no timer" — pre-started_at DB rows carry 0 / NULL).
pub fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Sanitize a human-readable session/pipe name for use as a directory
/// component (the name-consistent media layout). Rejects path-traversal
/// characters and Windows-illegal filename characters, and empty names;
/// falls back to "unnamed".
///
/// Shares the exact scrub rule with `media::safe_dir_name` via
/// `media::scrub_file_component` — one source, so the two name→path
/// sanitizers cannot drift apart.
pub fn safe_session_name(name: &str) -> String {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let scrubbed = scrub_file_component(base);
    if scrubbed.trim().is_empty() {
        "unnamed".to_string()
    } else {
        scrubbed
    }
}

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
        stages: TaskRegistry::build_stages(&task_id, pipe),
        error: None,
        output_path: None,
        request_log: None,
        started_at: now_unix_ms(),
    };
    if let Ok((_, task_dir, _task_images_dir)) =
        pipe_media_dirs(&session_root, &pipe_name, &view.task_id)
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
