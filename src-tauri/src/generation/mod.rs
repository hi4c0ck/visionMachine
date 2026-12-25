//! Pipe-level generation task engine.
//!
//! The provider engine (docs/provider-engine-tasks.md, Phase D) executes
//! image sync POSTs and video create→poll flows against the per-profile
//! provider slots. The engine slot is wired in `lib.rs` at startup.

mod compose;
mod engine;
pub(crate) mod ffmpeg;
pub mod group;
pub(crate) mod media;
pub mod media_protocol;
pub(crate) mod mcp;
pub mod memory_profile;
mod pipe_start;
mod provider;
pub use pipe_start::{
    build_pipe_start, now_unix_ms, safe_session_name, PipeParamOverride, PipeStartParams, RunStats,
};
mod registry;
mod shaper;
mod specs;
mod types;
mod video_adapter;
pub mod video_flow;

pub use compose::{
    apply_overlap, compose_session_video, ComposeCancel, ComposeError, ComposeRegistry,
    ComposeResult, ComposeStartError, SourceVideo, VideoMetadata, BOUNDARY_TRIM_FRAMES,
    resolve_ffprobe,
};
pub use engine::{BoxFuture, EngineInput, EngineStage, GenerationEngine, PieceGeneration};
pub use ffmpeg::{
    extract_last_frame, image_thumb_args, resolve_ffmpeg, video_proxy_args, FfmpegAvailability,
};
pub use media::{
    append_jsonl, append_request_log, archive_previous_session_video,
    clear_session_compose_artifacts, clear_staged_session_clips, is_remote_media_ref,
    is_staged_session_clip,
    piece_history_dirs, pipe_media_dirs, proxy_path, redact, redact_authorization,
    safe_dir_name, scrub_file_component, session_generation_dirs, session_media_root,
    thumb_path, user_image_dir, write_json, STAGED_CLIP_PREFIX,
};
pub use provider::ProviderEngine;
pub(crate) use provider::generate_video_proxy;
pub use registry::{MediaRootResolver, TaskRegistry};
pub use shaper::{
    clamp_to_range, format_seconds, guard_supported, pick_image_size, pick_ratio, shape_request,
    substitute_poll_template, StageContext, UpstreamOutput,
};
pub use specs::{ModelSpecLimits, ModelSpecMedia, ModelSpecWire};
pub use types::*;
pub use video_flow::{
    append_signal_jsonl,
    decompose_clauses,
    // Phase-0 backward-compat deterministic steps (off-mission, kept for callers)
    expand_raw_text,
    lower_to_elements,
    materialize_pipes,
    signal_line,
    structure_plan,
    validate_novel,
    validate_plan,
    AdditiveHead,
    Ambient,
    AssetRef,
    Clause,
    ClauseId,
    Critic,
    CriticInput,
    CriticSectionView,
    DefaultCritic,
    ElementTrace,
    ExpandResult,
    // orchestrator + config
    FlowConfig,
    // session-space artifact
    FlowDocument,
    // regeneration contract + lowering
    FlowElement,
    // error / result
    FlowError,
    FlowResult,
    // intent + provenance
    IntentSnapshot,
    Layer,
    LayerKind,
    LayeredExpander,
    Lowered,
    MarkerStructurer,
    ModelBase,
    // learned-model tiny build spec + resolver
    ModelBuildSpec,
    ModelHandle,
    ModelResolver,
    ModelRole,
    NodeKind,
    // layered narrative
    Novel,
    PassthroughExpander,
    PassthroughLayeredExpander,
    PlanPipe,
    PlanSection,
    RegenerationContract,
    ScoreNode,
    // critic (descendable score tree)
    ScoreTree,
    SignalKind,
    SignalLog,
    // preference signals
    SignalRecord,
    SpanId,
    StructureResult,
    // structured plan
    StructuredVideoPlan,
    StubModelResolver,
    TextExpander,
    TextStructurer,
    VFlow,
    VersionTriple,
    VideoFlow,
    VideoTag,
};

use crate::storage::db::Database;

/// Small service: task registry + DB access for the generation flow. Owns
/// the provider engine (Phase D) — the registry's no-engine fail-fast path is
/// unreachable in production because the engine slot is wired at startup.
#[derive(Clone)]
pub struct GenerationService {
    pub registry: TaskRegistry,
}

impl GenerationService {
    pub fn new(db: Database) -> Self {
        // The registry + engine share the media-root resolver (E3/O6):
        // project `directory_path` when set, else the default app-data media
        // tree. The engine falls back to it when an input carries no
        // pre-resolved root.
        let registry = TaskRegistry::new(db.clone());
        let engine = provider::ProviderEngine::default_wiring(db, registry.media_root_resolver());
        registry.set_engine(std::sync::Arc::new(engine));
        Self { registry }
    }

    /// Wire the UI event sink that pushes `GenTaskEvent`s (the `emit_to`
    /// closure from `lib.rs`). The registry stays tauri-free; this only
    /// routes the sink to the shared slot.
    pub fn set_event_sink(
        &self,
        f: impl Fn(crate::generation::types::GenTaskEvent) + Send + Sync + 'static,
    ) {
        self.registry.set_event_sink(f);
    }
}
