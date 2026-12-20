//! Provider engine (docs/provider-engine-tasks.md, Phase D).
//!
//! `ProviderEngine` implements `GenerationEngine` for one stage run:
//! image sync POST, video create-and-poll (503 backoff + cancel), artifact
//! download into the E3 media tree, redacted `request.log` + `output.json`
//! writes, and real progress callbacks (never simulated - D1).
//!
//! Secrets: the API key is read from the per-profile settings blob only
//! while building the outbound request (E1). It is masked to `[API_KEY]`
//! everywhere it is persisted or shown (P6/E1).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::time::sleep;

use crate::commands::settings::{normalize_settings, ProviderSlot};
use crate::generation::engine::{
    BoxFuture, EngineInput, EngineStage, GenerationEngine, PieceGeneration, StageOutput,
};
use crate::generation::media::{
    append_jsonl, append_request_log, pipe_media_dirs, proxy_path, thumb_path, write_json,
};
use crate::generation::shaper::StageContext;
use crate::generation::shaper::{shape_request, substitute_poll_template};
use crate::generation::specs::{McpSpecWire, ModelSpecWire};
use crate::generation::video_adapter;
use crate::generation::types::SourceKind;
use crate::storage::db::Database;

/// Sleep up to `d`, waking immediately when `cancel` flips (the cancel
/// flag is checked between poll/backoff ticks AND *during* the sleeps
/// themselves — a user who clicks Cancel while the engine sits in a
/// 30/60/120 s 503 hold must not wait it out). Returns `true` when the
/// sleep was interrupted by a cancel; callers `return Err(Cancelled)`.
async fn cancel_aware_sleep(cancel: &AtomicBool, d: Duration) -> bool {
    tokio::select! {
        _ = sleep(d) => false,
        _ = cancel_watcher(cancel) => true,
    }
}

/// Polls the cancel flag every 500 ms until it is set (or the future is
/// dropped when the racing sleep finishes first).
async fn cancel_watcher(cancel: &AtomicBool) {
    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        sleep(Duration::from_millis(500)).await;
    }
}

/// Generate a 240p proxy for a finalized video original (non-fatal).
/// Uses the existing ffmpeg locator; skips silently (debug) when no ffmpeg
/// is available. The probe + encode run on the blocking pool
/// (`spawn_blocking`) so the async worker is never stalled; a
/// `spawn_blocking` failure logs and continues — the frontend falls back
/// to the original. `pub(crate)`: the app-start video backfill (L3, the
/// `download_failed` marker heal) re-generates a proxy for a re-fetched
/// artifact.
pub(crate) async fn generate_video_proxy(original: &std::path::Path) {
    let original_owned = original.to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        let ffmpeg = crate::generation::ffmpeg::resolve_ffmpeg();
        if ffmpeg.source == "none" {
            log::debug!(
                "[Generation] no ffmpeg available, skipping video proxy for {}",
                original_owned.display()
            );
            return;
        }
        let proxy = proxy_path(&original_owned);
        let result = crate::generation::ffmpeg::silent_command(&ffmpeg.path)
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
            .output();
        match result {
            Ok(out) if out.status.success() => {
                log::info!("[Generation] video proxy written -> {}", proxy.display());
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                log::warn!(
                    "[Generation] video proxy failed for {} ({stderr})",
                    original_owned.display()
                );
            }
            Err(e) => {
                log::warn!(
                    "[Generation] video proxy spawn failed for {}: {e}",
                    original_owned.display()
                );
            }
        }
    })
    .await;
    if let Err(e) = result {
        log::warn!(
            "[Generation] video proxy worker failed for {}: {e}",
            original.display()
        );
    }
}

/// Generate a 320px-wide JPEG thumb for a finalized PNG original
/// (non-fatal). Same skip/warn policy as the video proxy; the probe +
/// encode run on the blocking pool (`spawn_blocking`).
async fn generate_image_thumb(original: &std::path::Path) {
    let original_owned = original.to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        let ffmpeg = crate::generation::ffmpeg::resolve_ffmpeg();
        if ffmpeg.source == "none" {
            log::debug!(
                "[Generation] no ffmpeg available, skipping image thumb for {}",
                original_owned.display()
            );
            return;
        }
        let thumb = thumb_path(&original_owned);
        let result = crate::generation::ffmpeg::silent_command(&ffmpeg.path)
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
            .output();
        match result {
            Ok(out) if out.status.success() => {
                log::info!("[Generation] image thumb written -> {}", thumb.display());
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                log::warn!(
                    "[Generation] image thumb failed for {} ({stderr})",
                    original_owned.display()
                );
            }
            Err(e) => {
                log::warn!(
                    "[Generation] image thumb spawn failed for {}: {e}",
                    original_owned.display()
                );
            }
        }
    })
    .await;
    if let Err(e) = result {
        log::warn!(
            "[Generation] image thumb worker failed for {}: {e}",
            original.display()
        );
    }
}

/// Poll cadence floor for async video jobs. The provider's shared-endpoint
/// rate limits mean a video render — which takes minutes — is not a UX
/// problem when polled slowly; a tighter-than-10 s cadence only burns quota
/// and keeps us off the 429 radar.
const POLL_INTERVAL: Duration = Duration::from_secs(10);
/// 503 backoff sequence (user decision 2026-10-04): steady 15 s. Queue
/// contention is won by steady re-entry — the old 30/60/120 s hold sat idle
/// for two minutes doing nothing; 429s on the re-entry are tolerated (still
/// transient, still retried). Applies to ANY transient 503 cause, not just
/// `video_queue_full` (see `is_transient_503`): provider-side availability
/// outages (`fail_to_fetch_task` / `no available server` / gateway 503s)
/// are transient in exactly the same way — the request is fine, the
/// provider just can't serve it right now.
const BACKOFF_SECS: [u64; 3] = [15, 15, 15];
/// 429 backoff (owner rule 2026-11-22): the 10 rpm model wants a 30 s
/// rate-limit clearance on 429 — five request slots — instead of the 15 s
/// 503-ladder step. 429 is always 30 s; 503 stays on the steady ladder.
const RATE_LIMIT_BACKOFF_SECS: u64 = 30;
/// Image generation timeout (catalog: 60-360 s; typical ~15-18 s).
const IMAGE_TIMEOUT: Duration = Duration::from_secs(360);
/// Poll transport timeout (transient network, not the job itself).
const POLL_TIMEOUT: Duration = Duration::from_secs(30);
/// Non-blocking MCP submit (wait=false): the server returns a job_id at once,
/// so the submit itself is fast — a short bound covers handshake overhead.
const MCP_SUBMIT_TIMEOUT: Duration = Duration::from_secs(60);
/// Server-side `get_job` long-poll window per watch round (Wan2GP caps it at
/// 600). The call returns as soon as the job is terminal OR the window
/// elapses, with the latest progress snapshot either way.
///
/// This window is ALSO the worst-case remote-cancel latency: WanGP serves
/// `get_job` and `cancel_job` through the same single MCP tool queue, so an
/// in-flight long-poll makes a queued cancel wait for the window to expire.
/// Keep it short (~2 s) for near-interactive cancellation; a UI cancel must
/// reach the server in ~2 s, not up to 30 s.
const MCP_POLL_WAIT_S: u32 = 2;
/// Client HTTP timeout for one `get_job` long-poll (must cover the server
/// window + transport overhead, but not hold the shared tool queue for long).
const MCP_POLL_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Consecutive watch rounds with no progress change before flagging a stalled
/// job (~MCP_STALL_ROUNDS * MCP_POLL_WAIT_S seconds ≈ 10 min at 300 * 2 s).
/// A regressing/resetting progress re-arms the counter; the cancel flag is
/// the real escape hatch for a genuinely hung render. Scaled up with the
/// shorter poll window so the stall warning keeps its old ~10 min cadence.
const MCP_STALL_ROUNDS: u32 = 300;
fn is_unknown_mcp_job_error(e: &str) -> bool {
    e.contains("Unknown WanGP job_id")
        || e.contains("Jobs are not kept across a WanGP restart")
}

/// Consecutive `get_job` transport failures tolerated before giving up. A
/// WanGP restart drops its job store (the server reports "Unknown job_id"),
/// so an endless retry would pin a task to a job that can never finish.
/// A busy WanGP server can drop several long-poll requests back-to-back while
/// a 2-step H3 job is still rendering. Five failures used to declare a live
/// job "lost" after ~3 min and hid the server's real terminal error. Keep
/// retrying for ~20 min at 10 s timeout + 30 s backoff; a successful get_job
/// resets the counter, and cancellation still wins immediately.
const MCP_POLL_MAX_FAILURES: u32 = 30;

/// Whether a 503 body describes a TRANSIENT provider-side condition that the
/// backoff should absorb (retry on the steady 15 s schedule).
///
/// HTTP 503 by definition means "service unavailable" — the provider could
/// not serve the request right now. Whether the cause is its own render
/// queue (`video_queue_full`) or an upstream gateway error surfaced by the
/// API layer (litellm `ServiceUnavailableError` / `no available server`,
/// wrapped as code `fail_to_fetch_task`), the correct client behavior is
/// the same: back off and retry. Only a 503 that explicitly says the
/// request itself is bad (maintenance-style codes) is terminal.
///
/// Matched causes:
/// - `video_queue_full` — the provider's own queue saturation.
/// - `fail_to_fetch_task` — the API layer's upstream fetch failure
///   (wraps the gateway's `no available server` / litellm 503 body).
/// - bodies whose text mentions `no available server` or `ServiceUnavailable`
///   (the raw litellm payload the gateway inlines in the `message` field —
///   match on the human text so a differently-wrapped variant still hits).
fn is_transient_503(body: &Value) -> bool {
    let code = body.get("code").and_then(|c| c.as_str()).unwrap_or("");
    if code.contains("video_queue_full") || code.contains("fail_to_fetch_task") {
        return true;
    }
    let text = format!("{} {}", code, body.to_string()).to_lowercase();
    text.contains("no available server")
        || text.contains("serviceunavailable")
        || text.contains("service unavailable")
}

/// A short, user-facing label for a 503 cause (shown in the modal's live
/// state line; the full body stays in the redacted request log).
fn transient_503_label(body: &Value) -> &'static str {
    let code = body.get("code").and_then(|c| c.as_str()).unwrap_or("");
    if code.contains("video_queue_full") {
        "queue full"
    } else if code.contains("fail_to_fetch_task") {
        "provider unavailable"
    } else {
        "unavailable"
    }
}

/// Fail fast when the shaped payload carries a non-fetchable media source
/// (a local file path). After `inline_local_media_fields` has run, any
/// local file that exists on disk has been rewritten to a base64 `data:`
/// URI (the image stage requests `response_format: b64_json` — the Agnes
/// image CDN URL is 403-gated — so `record_upstream` hands the video stage
/// the materialized local artifact); this check therefore only sees
/// values it could not inline: a MISSING / unreadable / oversized local
/// file, or a bare path that was never a file. The video API cannot fetch
/// such a path, so sending it would burn a multi-minute render on a
/// guaranteed failure.
fn assert_media_fetchable(payload: &Value) -> Result<(), String> {
    let mut urls: Vec<(&str, &str)> = Vec::new();
    for key in ["image", "first_frame", "last_frame"] {
        if let Some(v) = payload.get(key).and_then(|v| v.as_str()) {
            urls.push((key, v));
        }
    }
    if let Some(arr) = payload.get("images").and_then(|v| v.as_array()) {
        for v in arr.iter().filter_map(|v| v.as_str()) {
            urls.push(("images", v));
        }
    }
    if let Some(arr) = payload
        .get("extra_body")
        .and_then(|v| v.get("image"))
        .and_then(|v| v.as_array())
    {
        for v in arr.iter().filter_map(|v| v.as_str()) {
            urls.push(("extra_body.image", v));
        }
    }
    for (field, u) in &urls {
        let fetchable =
            u.starts_with("http://") || u.starts_with("https://") || u.starts_with("data:");
        if !fetchable {
            return Err(format!(
                "video media '{field}' is not fetchable by the provider ({u}) — \
                 the image stage produced no remote URL; use a URL reference or \
                 re-run the image stage"
            ));
        }
    }
    Ok(())
}

/// Inline a local media file as a base64 `data:` URI. Returns `None` for
/// values that must pass through untouched (remote URLs, already-`data:`
/// URIs, empty strings) or when the file is absent / unreadable /
/// oversized — those stay local and the fetchability precheck reports them
/// concretely.
/// Media-hint key test shared by the inliner / precheck / upload paths.
fn is_local_media_ref(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty()
        && !t.starts_with("http://")
        && !t.starts_with("https://")
        && !t.starts_with("data:")
        && (t.contains(":\\")
            || t.contains(":/")
            || t.starts_with('/')
            || t.starts_with("./")
            || t.starts_with("../"))
}

/// Shared cap for local media sent to providers — inlining (data: URI) and
/// engine upload ('upload' media mode) alike.
const MEDIA_FILE_MAX_BYTES: u64 = 32 * 1024 * 1024;

fn local_media_data_uri(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
    {
        return None;
    }
    let path = std::path::Path::new(trimmed);
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MEDIA_FILE_MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
    let lower = trimmed.to_ascii_lowercase();
    let mime = if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else {
        "image/png"
    };
    Some(format!("data:{mime};base64,{b64}"))
}

/// Inline every local media field of a shaped video payload as a base64
/// `data:` URI, in place. The image stage now asks `response_format:
/// "b64_json"` (the Agnes image CDN URL is 403-gated), so
/// `record_upstream` hands the video stage the materialized LOCAL artifact
/// as `UpstreamOutput.primary` — the exact case the `UpstreamOutput` doc
/// already anticipates ("the provider engine can base64-encode this [local
/// path] if the remote primary is unreachable"). The video API accepts
/// Data-URIs (catalog), so inlining restores the i2v route without
/// re-introducing a flaky CDN dependency.
///
/// Fields covered: `image`, `first_frame`, `last_frame` (scalar) and
/// `images`, `extra_body.image` (arrays). Idempotent: remote/`data:`
/// values pass through untouched; a missing local file stays a local path
/// so `assert_media_fetchable` still produces the concrete error.
fn inline_local_media_fields(payload: &mut Value) {
    for key in ["image", "first_frame", "last_frame"] {
        if let Some(v) = payload.get(key).and_then(|v| v.as_str()) {
            if let Some(uri) = local_media_data_uri(v) {
                payload[key] = Value::String(uri);
            }
        }
    }
    if let Some(arr) = payload.get_mut("images").and_then(|v| v.as_array_mut()) {
        inline_local_media_array(arr);
    }
    if let Some(ef) = payload
        .get_mut("extra_body")
        .and_then(|v| v.get_mut("image"))
        .and_then(|v| v.as_array_mut())
    {
        inline_local_media_array(ef);
    }
}

fn inline_local_media_array(arr: &mut Vec<Value>) {
    for slot in arr.iter_mut() {
        if let Value::String(s) = slot {
            if let Some(uri) = local_media_data_uri(s) {
                *slot = Value::String(uri);
            }
        }
    }
}

/// Whether a payload key names a media slot. Adapter templates use arbitrary
/// vendor field names (promptImage, image_url, keyframes.frame0.url,
/// first_frame_image, input.image…) — the hint filter keeps PROMPT text out
/// of the media inlining/precheck path (a prompt that happens to look like
/// a path must never be base64-inlined or rejected).
fn is_media_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["image", "img", "frame", "photo", "picture", "video", "reference", "media", "url"]
        .iter()
        .any(|h| k.contains(h))
}

/// Inline local media files as data: URIs across an adapter payload — only
/// under media-hint keys (is_media_key), recursively. Idempotent; remote /
/// data: values pass through untouched (same semantics as the Agnes inliner).
fn inline_local_media_generic(payload: &mut Value) {
    fn walk(v: &mut Value, media: bool) {
        match v {
            Value::String(s) if media => {
                if let Some(uri) = local_media_data_uri(s) {
                    *s = uri;
                }
            }
            Value::Object(m) => {
                for (k, val) in m.iter_mut() {
                    walk(val, media || is_media_key(k));
                }
            }
            Value::Array(a) => {
                for val in a.iter_mut() {
                    walk(val, media);
                }
            }
            _ => {}
        }
    }
    walk(payload, false)
}

/// First non-fetchable media leaf: a local path that survived inlining
/// (missing / unreadable / oversized file, or a bare path). Media-hint keys
/// only — prompt text is never inspected. Concrete E4-style error source.
fn local_media_leaf(payload: &Value) -> Option<String> {
    fn walk(v: &Value, key: &str, media: bool) -> Option<String> {
        match v {
            Value::String(s) if media && is_local_media_ref(s) => Some(key.to_string()),
            Value::Object(m) => m
                .iter()
                .find_map(|(k, val)| walk(val, k, media || is_media_key(k))),
            Value::Array(a) => a.iter().find_map(|val| walk(val, key, media)),
            _ => None,
        }
    }
    walk(payload, "payload", false)
}

/// All local media references in a payload (deduped, in first-seen order) —
/// the 'upload' media mode uploads each unique file once, then swaps every
/// reference for the engine-side name.
fn collect_local_media_refs(payload: &Value) -> Vec<String> {
    fn walk(v: &Value, media: bool, out: &mut Vec<String>) {
        match v {
            Value::String(s) if media && is_local_media_ref(s) => {
                let t = s.trim();
                if !out.iter().any(|o| o.as_str() == t) {
                    out.push(t.to_string());
                }
            }
            Value::Object(m) => {
                for (k, val) in m {
                    walk(val, media || is_media_key(k), out);
                }
            }
            Value::Array(a) => {
                for val in a {
                    walk(val, media, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(payload, false, &mut out);
    out
}

/// Swap every local-path string for `engine_ref` in place ('upload' mode:
/// the ComfyUI graph node takes the uploaded filename, not the path).
fn replace_local_media_refs(payload: &mut Value, from: &str, engine_ref: &str) {
    fn walk(v: &mut Value, media: bool, from: &str, engine_ref: &str) {
        match v {
            Value::String(s) if media && s.trim() == from => {
                *s = engine_ref.to_string();
            }
            Value::Object(m) => {
                for (k, val) in m.iter_mut() {
                    walk(val, media || is_media_key(k), from, engine_ref);
                }
            }
            Value::Array(a) => {
                for val in a.iter_mut() {
                    walk(val, media, from, engine_ref);
                }
            }
            _ => {}
        }
    }
    walk(payload, false, from, engine_ref);
}

/// A concrete engine error carrying the concrete-cause rule (E4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// User cancelled - the registry maps this to `TaskStatus::Cancelled`.
    Cancelled,
    /// A concrete, user-actionable message (transport / 4xx / 5xx / config).
    Failure(String),
}

impl EngineError {
    fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
    fn message(&self) -> String {
        match self {
            Self::Cancelled => "cancelled".to_string(),
            Self::Failure(m) => m.clone(),
        }
    }
}

/// The provider engine: executes one stage of a generation task against the
/// configured provider slots. Constructed with the DB (for the settings
/// blob) and a media-root resolver; HTTP is pluggable via `HttpClient`
/// (production = reqwest, tests = a stubbed client).
pub struct ProviderEngine {
    db: Database,
    /// Resolves the session media root for a task (E3/O6 resolution order).
    media_root: Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>,
    http: Arc<dyn HttpClient + Send + Sync>,
    /// Poll cadence for async video jobs (tests use a tiny interval).
    poll_interval: Duration,
    /// 503 backoff sequence; holds at the last value after exhaustion.
    backoff_secs: [u64; 3],
}

/// HTTP abstraction so the engine is unit-testable with a stub (Phase D
/// tests use a mock transport; production uses `ReqwestClient`).
#[async_trait::async_trait]
pub trait HttpClient: Send + Sync {
    /// POST a JSON body to `url` with a Bearer token; returns
    /// `(status, body-json-or-error-string)`.
    async fn post(
        &self,
        url: &str,
        body: &serde_json::Value,
        api_key: &str,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String>;
    /// GET `url` with a Bearer token; returns `(status, body)`.
    async fn get(
        &self,
        url: &str,
        api_key: &str,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String>;
    /// Download `url` into `dest`. Plain GET first (provider artifact URLs are
    /// usually public or pre-signed); on 401/403 the transport retries with the
    /// `api_key` Bearer — some providers (Agnes video S3 output bucket) gate
    /// the finished-clip URL behind the same key the create/poll calls use,
    /// and a plain GET there is a 403 AccessDenied. Plain-first (never
    /// Bearer-first): a pre-signed URL with a conflicting Authorization
    /// header is itself rejected by S3, so the bearer must be the fallback.
    async fn download(
        &self,
        url: &str,
        dest: &std::path::Path,
        api_key: &str,
    ) -> Result<(), String>;
    /// Scheme-aware request for the Tier-A adapter path (expanded provider
    /// system): any method, optional JSON body, auth bundle (bearer /
    /// key-header / x-api-key / query-key / none + static adapter headers).
    /// The legacy Agnes path keeps the Bearer-only post/get above.
    async fn request_auth(
        &self,
        method: &str,
        url: &str,
        body: Option<&serde_json::Value>,
        auth: &RequestAuth,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String>;
    /// Scheme-aware artifact download: plain GET first, then the scheme's
    /// authorized retry on 401/403 (Replicate output URLs are auth-gated).
    async fn download_auth(
        &self,
        url: &str,
        dest: &std::path::Path,
        auth: &RequestAuth,
    ) -> Result<(), String>;
    /// Multipart upload of one local media file to an engine upload route
    /// (the 'upload' media input mode — ComfyUI-class local engines, e.g.
    /// POST /upload/image). reqwest infers the part's MIME from the
    /// filename. Returns `(status, body-json)`.
    async fn upload_auth(
        &self,
        url: &str,
        form_field: &str,
        filename: &str,
        bytes: &[u8],
        auth: &RequestAuth,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String>;
}

/// Auth scheme + key + static headers for adapter-path requests (expanded
/// provider system). Built from the wire spec's resolved `auth` (preset
/// scheme) + the slot key at request time only (E1 — never persisted).
#[derive(Debug, Clone, Default)]
pub struct RequestAuth {
    /// "bearer" | "key-header" | "x-api-key" | "query-key" | "none".
    pub scheme: String,
    pub key: String,
    /// Static adapter headers (e.g. X-Runway-Version), sorted for determinism.
    pub headers: Vec<(String, String)>,
}

impl RequestAuth {
    pub fn from_spec(spec: &ModelSpecWire, slot_key: &str) -> Self {
        let mut headers: Vec<(String, String)> = spec
            .adapter
            .as_ref()
            .and_then(|a| a.headers.as_ref())
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        headers.sort();
        Self {
            scheme: spec.auth.clone().unwrap_or_else(|| "bearer".into()),
            key: slot_key.trim().to_string(),
            headers,
        }
    }

    /// Apply the scheme + static headers to a request builder. 'none' sends
    /// no credential header (keyless local servers); static headers always.
    pub fn apply_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if !self.key.is_empty() {
            req = match self.scheme.as_str() {
                "key-header" => {
                    req.header(reqwest::header::AUTHORIZATION, format!("Key {}", self.key))
                }
                "x-api-key" => req.header("x-api-key", &self.key),
                // query-key rides the URL (url_with_query_key); none = no header.
                "none" | "query-key" => req,
                _ => req.bearer_auth(&self.key),
            };
        }
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        req
    }

    /// query-key scheme: append the key as a URL query param (reserved).
    pub fn url_with_query_key(&self, url: &str) -> String {
        if self.scheme == "query-key" && !self.key.is_empty() {
            let sep = if url.contains('?') { '&' } else { '?' };
            format!("{url}{sep}key={}", self.key)
        } else {
            url.to_string()
        }
    }

    /// Masked header rendering for request.log (P6): the ACTUAL auth header
    /// form with [API_KEY], plus the non-secret static headers verbatim.
    pub fn log_headers(&self) -> Value {
        let mut h = serde_json::Map::new();
        if !self.key.is_empty() {
            match self.scheme.as_str() {
                "key-header" => {
                    h.insert("Authorization".into(), json!("Key [API_KEY]"));
                }
                "x-api-key" => {
                    h.insert("x-api-key".into(), json!("[API_KEY]"));
                }
                "query-key" => {
                    h.insert("query".into(), json!("key=[API_KEY]"));
                }
                "none" => {}
                _ => {
                    h.insert("Authorization".into(), json!("Bearer [API_KEY]"));
                }
            }
        }
        for (k, v) in &self.headers {
            h.insert(k.clone(), json!(v));
        }
        h.insert("Content-Type".into(), json!("application/json"));
        Value::Object(h)
    }
}

impl ProviderEngine {
    /// The full engine: DB for the settings blob, a media-root resolver,
    /// the reqwest transport, and the default poll/backoff cadence.
    pub fn new(
        db: Database,
        media_root: Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>,
        poll_interval: Duration,
        backoff_secs: [u64; 3],
    ) -> Self {
        Self {
            db,
            media_root,
            http: Arc::new(ReqwestClient::new()),
            poll_interval,
            backoff_secs,
        }
    }

    /// Production wiring: 10 s poll cadence + steady 15 s 503 backoff.
    pub fn default_wiring(
        db: Database,
        media_root: Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>,
    ) -> Self {
        Self::new(db, media_root, POLL_INTERVAL, BACKOFF_SECS)
    }

    /// Test-only: swap in a stubbed HTTP transport.
    #[cfg(test)]
    pub fn with_http(
        db: Database,
        media_root: Arc<dyn Fn() -> Option<std::path::PathBuf> + Send + Sync>,
        http: Arc<dyn HttpClient + Send + Sync>,
        poll_interval: Duration,
        backoff_secs: [u64; 3],
    ) -> Self {
        Self {
            db,
            media_root,
            http,
            poll_interval,
            backoff_secs,
        }
    }

    /// Load the provider slot for a stage kind from the profile settings
    /// blob, normalizing a possibly-missing row to the seeded defaults
    /// (the frontend seeds these; `normalize_settings` reseeds empties).
    async fn provider_slot(
        &self,
        input: &EngineInput,
        kind: String,
        auth_scheme: &str,
    ) -> Result<ProviderSlot, EngineError> {
        let profile_id = match &input.profile_id {
            Some(p) if !p.is_empty() => p.clone(),
            _ => "default".to_string(),
        };
        let raw = self
            .db
            .get_profile_settings(&profile_id)
            .await
            .map_err(|e| {
                let msg = format!("load settings: {e}");
                log::error!(
                    "[Generation] task {} provider slot failed: {}",
                    input.task_id,
                    msg
                );
                EngineError::Failure(msg)
            })?;
        let raw = raw.unwrap_or_else(|| json!({}).to_string());
        let value: serde_json::Value =
            serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
        let settings = normalize_settings(&value);
        let mut slot = match kind.as_str() {
            "image" => settings.providers.image.clone(),
            _ => settings.providers.video.clone(),
        };
        // S18: the settings blob is sanitized; if the key was persisted to the
        // OS credential store, hydrate it here so generation can still find it.
        if slot.api_key.trim().is_empty() {
            let preset = slot.preset.clone();
            let preset = if preset.is_empty() { "current".to_string() } else { preset };
            let account = format!("api-key:{profile_id}:{kind}:{preset}");
            if let Ok(entry) = keyring::Entry::new("visionmachine", &account) {
                match entry.get_password() {
                    Ok(secret) => {
                        if !secret.trim().is_empty() {
                            slot.api_key = secret;
                        }
                    }
                    Err(e) => {
                        log::warn!("[Generation] keychain read failed for {account}: {e}");
                    }
                }
            }
        }
        if slot.base_url.trim().is_empty() {
            let msg = format!("provider base URL is empty for profile {profile_id}");
            log::error!(
                "[Generation] task {} provider slot failed: {}",
                input.task_id,
                msg
            );
            return Err(EngineError::Failure(msg));
        }
        // Keyless presets (auth 'none' — local servers) need no API key;
        // every keyed scheme keeps the concrete config error (E4).
        if slot.api_key.trim().is_empty() && auth_scheme != "none" {
            let msg = format!("API key is not set for profile {profile_id} ({kind} slot)");
            log::error!(
                "[Generation] task {} provider slot failed: {}",
                input.task_id,
                msg
            );
            return Err(EngineError::Failure(msg));
        }
        Ok(slot)
    }
}

impl GenerationEngine for ProviderEngine {
    fn run<'a>(
        &'a self,
        input: &'a EngineInput,
        cancel: &'a AtomicBool,
        on_progress: &'a (dyn Fn(f32) + Sync),
        on_event: &'a (dyn Fn(&str) + Sync),
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<StageOutput, String>> + Send + 'a>>
    {
        let this = self;
        let input = input.clone();
        Box::pin(async move {
            match this
                .execute_stage(&input, cancel, on_progress, on_event)
                .await
            {
                Ok(out) => Ok(out),
                Err(e) => {
                    if e.is_cancelled() {
                        cancel.store(true, Ordering::Release);
                    }
                    Err(e.message())
                }
            }
        })
    }

    fn generate_piece<'a>(
        &'a self,
        req: &PieceGeneration,
        on_progress: &'a (dyn Fn(f32) + Sync),
        on_event: &'a (dyn Fn(&str) + Sync),
    ) -> BoxFuture<'a, Result<StageOutput, String>> {
        let this = self;
        let req = req.clone();
        Box::pin(async move {
            this.run_piece(&req, on_progress, on_event)
                .await
                .map_err(|e| e.message())
        })
    }
}

impl ProviderEngine {
    /// Standalone single-piece image generation (the keyframe / subject modal
    /// "Generate" button). Reuses the slot-lookup + shaper + backoff + download
    /// path of `run_image_stage`, but writes to the caller-chosen `req.dest`
    /// and (best-effort) appends a redacted request line to `req.request_log`.
    /// No task registry is involved — the caller owns the on-disk history.
    async fn run_piece(
        &self,
        req: &PieceGeneration,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<StageOutput, EngineError> {
        let spec = &req.spec;
        // provider_slot reads only `profile_id` off the input, so a minimal
        // EngineInput carrying just the profile is enough.
        let input = EngineInput {
            task_id: "piece".into(),
            prompt: String::new(),
            pipe_id: String::new(),
            pipe_name: None,
            fps: 0,
            resolution: String::new(),
            orientation: String::new(),
            q_value: 0,
            c_value: 0.0,
            media_root: None,
            image_model: None,
            video_model: None,
            seed: None,
            profile_id: req.profile_id.clone(),
            image_spec: None,
            video_spec: None,
            stage: None,
            upstream: Vec::new(),
            force_media_mode: None,
            target_w: 0,
            target_h: 0,
            video_ratio: None,
            mcp_settings: None,
        };
        let slot = self
            .provider_slot(&input, spec.kind.clone(), spec.auth.as_deref().unwrap_or("bearer"))
            .await?;
        let payload = shape_request(spec, &req.ctx).map_err(|e| {
            log::error!("[Piece] payload shape failed: {e}");
            EngineError::Failure(e)
        })?;
        let base = slot.base_url.trim().trim_end_matches('/');
        let url = format!("{base}{}", spec.endpoint);
        let secrets: Vec<String> = vec![slot.api_key.trim().to_string()];
        let secrets_refs: Vec<&str> = secrets.iter().map(|k| k.as_str()).collect();

        on_progress(0.1);
        on_event("piece image request in flight");

        // 429 → fixed 30 s (owner rule 2026-11-22: 10 rpm model — five
        // request slots of clearance); 503 walks the steady ladder.
        let (status, resp) = {
            let mut backoff_idx = 0usize;
            loop {
                let (st, rs) = self
                    .http
                    .post(&url, &payload, slot.api_key.trim(), IMAGE_TIMEOUT)
                    .await
                    .map_err(|e| EngineError::Failure(format!("transport: {e}")))?;
                if st != 429 && st != 503 {
                    break (st, rs);
                }
                let delay = if st == 429 {
                    RATE_LIMIT_BACKOFF_SECS
                } else {
                    self
                        .backoff_secs
                        .get(backoff_idx.min(self.backoff_secs.len() - 1))
                        .copied()
                        .unwrap_or(15)
                };
                backoff_idx += 1;
                on_event(&format!(
                    "retrying after {} — in {} s",
                    if st == 429 {
                        "rate-limited (429)"
                    } else {
                        "unavailable (503)"
                    },
                    delay
                ));
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
        };
        on_progress(0.5);
        on_event("piece downloading image artifact");

        if status >= 400 {
            let body = resp.get("error").cloned().unwrap_or(resp);
            return Err(EngineError::Failure(format!(
                "piece image generation HTTP {status} ({}): {}",
                spec.id,
                body.to_string()
            )));
        }
        let data0 = resp
            .get("data")
            .and_then(|d| d.get(0))
            .cloned()
            .ok_or_else(|| EngineError::Failure("piece image response missing data[0]".into()))?;
        // The API returns url XOR b64_json; the unselected field is
        // present-but-empty (live-verified 2026-11-09) - filter empty so
        // it normalizes to None.
        let remote_url = data0
            .get("url")
            .and_then(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let b64 = data0
            .get("b64_json")
            .and_then(|b| b.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);

        // Best-effort redacted request/response line to the piece log.
        if let Some(log_path) = &req.request_log {
            let entry = json!({
                "stage": "piece-image",
                "model": spec.id, "seed": req.ctx.seed, "prompt": req.ctx.prompt, "status": status,
                "response": resp, "request": { "method": "POST", "url": url, "body": payload },
            });
            let _ = append_request_log(log_path, &entry, &secrets_refs);
        }

        // Materialize to the caller-chosen destination.
        if let Some(parent) = req.dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| EngineError::Failure(format!("create {}: {e}", parent.display())))?;
        }
        let remote_url_ret = remote_url.clone();
        match remote_url {
            Some(u) => {
                if self.http.download(&u, &req.dest, slot.api_key.trim()).await.is_err() {
                    // The CDN client-egress gate (live-verified 2026-11-09)
                    // 403s our download of the just-minted url. The image API
                    // itself is reachable, so rescue the local artifact from a
                    // b64_json re-issue (one extra $0 call, failure-only).
                    // A piece's CDN url is consumed by NOTHING downstream
                    // (unlike the task stage, where it drives the video
                    // first_frame), so a failed rescue is a real failure: the
                    // user's only usable artifact is the local file.
                    log::warn!(
                        "[Piece] CDN download of {u} failed (client-egress gate) — b64_json rescue"
                    );
                    let bytes = self
                        .refetch_image_b64_bytes(&payload, &url, &secrets)
                        .await
                        .map_err(|e| {
                            EngineError::Failure(format!(
                                "piece image materialization failed: CDN download gated and b64 \
                                 rescue failed ({}) — the image was generated but no local \
                                 artifact could be stored",
                                e.message()
                            ))
                        })?;
                    std::fs::write(&req.dest, bytes).map_err(|e| {
                        EngineError::Failure(format!("write {}: {e}", req.dest.display()))
                    })?;
                }
            }
            None => {
                let b64 = b64.ok_or_else(|| {
                    EngineError::Failure(
                        "piece image response carried neither url nor b64_json".into(),
                    )
                })?;
                use base64::Engine as _;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| EngineError::Failure(format!("piece b64 decode: {e}")))?;
                std::fs::write(&req.dest, bytes).map_err(|e| {
                    EngineError::Failure(format!("write {}: {e}", req.dest.display()))
                })?;
            }
        }
        if req.dest.exists() {
            generate_image_thumb(&req.dest).await;
        }
        on_progress(1.0);
        on_event("piece image complete");
        log::info!("[Piece] ok ({})", req.dest.display());
        Ok(StageOutput {
            local_path: req.dest.to_string_lossy().into_owned(),
            remote_url: remote_url_ret,
        })
    }
}

impl ProviderEngine {
    /// Resolve the session media root, falling back to the resolver when the
    /// caller didn't pre-resolve one (E3/O6).
    fn media_root_for(&self, input: &EngineInput) -> Option<std::path::PathBuf> {
        if let Some(root) = &input.media_root {
            let trimmed = root.trim();
            if !trimmed.is_empty() {
                return Some(std::path::PathBuf::from(trimmed));
            }
        }
        (self.media_root)()
    }

    /// Run one stage (docs/provider-engine-tasks.md, Phase D).
    async fn execute_stage(
        &self,
        input: &EngineInput,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<StageOutput, EngineError> {
        if cancel.load(Ordering::Acquire) {
            log::warn!(
                "[Generation] stage for task {} skipped: cancel already set",
                input.task_id
            );
            return Err(EngineError::Cancelled);
        }
        let stage = input.stage.clone().unwrap_or_else(|| EngineStage {
            kind: SourceKind::Video,
            ..Default::default()
        });
        log::info!(
            "[Generation] execute task {} stage kind={:?} spec_kind={:?}",
            input.task_id,
            stage.kind,
            match stage.kind {
                SourceKind::Keyframe | SourceKind::Subject => input
                    .image_spec
                    .as_ref()
                    .map(|s| s.id.as_str())
                    .unwrap_or("")
                    .to_string(),
                SourceKind::Video => input
                    .video_spec
                    .as_ref()
                    .map(|s| s.id.as_str())
                    .unwrap_or("")
                    .to_string(),
            }
        );
        match stage.kind {
            SourceKind::Keyframe | SourceKind::Subject => {
                let (local, remote_url) = self
                    .run_image_stage(input, cancel, on_progress, on_event)
                    .await?;
                Ok(StageOutput {
                    local_path: local,
                    remote_url,
                })
            }
            SourceKind::Video => {
                let local = self
                    .run_video_stage(input, cancel, on_progress, on_event)
                    .await?;
                Ok(StageOutput {
                    local_path: local,
                    remote_url: None,
                })
            }
        }
    }
}

impl ProviderEngine {
    /// Sync image stage: POST, parse `data[0].url` / `b64_json`, download
    /// into `<mediaRoot>/<pipe>/images/<refId>.png`, append `log.jsonl`,
    /// record the redacted request line (docs/provider-engine-tasks.md,
    /// Phase D step 4). Returns `(local path, provider remote URL)`.
    async fn run_image_stage(
        &self,
        input: &EngineInput,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<(String, Option<String>), EngineError> {
        let stage = input.stage.clone().unwrap_or_default();
        let spec = input.image_spec.clone().ok_or_else(|| {
            let msg = format!("image stage {:?} has no resolved image spec", stage.kind);
            log::error!("[Generation] image task {} failed: {}", input.task_id, msg);
            EngineError::Failure(msg)
        })?;
        let slot = self
            .provider_slot(input, spec.kind.clone(), spec.auth.as_deref().unwrap_or("bearer"))
            .await
            .map_err(|e| {
                log::error!(
                    "[Generation] image task {} provider slot failed: {}",
                    input.task_id,
                    e.message()
                );
                e
            })?;

        // Build the payload with the stage shaper (pure, Phase C).
        let ctx = self.stage_context(input, &stage, &spec)?;
        let payload = shape_request(&spec, &ctx).map_err(|e| {
            log::error!(
                "[Generation] image task {} payload shape failed: {}",
                input.task_id,
                e
            );
            EngineError::Failure(e)
        })?;

        // The key/secret are used ONLY while issuing the request (E1);
        // everything persisted is masked below.
        let base = slot.base_url.trim().trim_end_matches('/');
        let url = format!("{base}{}", spec.endpoint);
        let secrets: Vec<String> = vec![slot.api_key.trim().to_string()];
        let secrets_refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();

        // Publish progress at each phase of the image stage so the UI shows
        // per-piece motion (original design): 0.0 start, 0.4 request in
        // flight, 0.6 response received, 1.0 artifact materialized.
        on_progress(0.0);
        on_event("image request in flight");

        // 429 rate-limited → fixed 30 s retry (owner rule 2026-11-22: the
        // 10 rpm model — five request slots of clearance), not a
        // hard failure. 503 (any provider cause — queue-full, maintenance,
        // upstream gateway unavailable) is likewise TRANSIENT by definition:
        // it means the provider cannot serve the request right now, not that
        // the request itself is invalid, so it walks the same ladder instead
        // of killing the stage on the first occurrence. After the ladder is
        // exhausted a persistent 429/503 still surfaces through the >=400
        // check below as a concrete error.
        let (status, resp) = {
            let mut backoff_idx = 0usize;
            loop {
                on_progress(0.4); // request in flight
                let (st, rs) = self
                    .http
                    .post(&url, &payload, slot.api_key.trim(), IMAGE_TIMEOUT)
                    .await
                    .map_err(|e| {
                        log::error!(
                            "[Generation] image task {} transport failed: {}",
                            input.task_id,
                            e
                        );
                        EngineError::Failure(format!("transport: {e}"))
                    })?;
                if st != 429 && st != 503 {
                    break (st, rs);
                }
                // 429 → fixed 30 s (owner rule 2026-11-22: 10 rpm model);
                // 503 walks the steady ladder.
                let delay = if st == 429 {
                    RATE_LIMIT_BACKOFF_SECS
                } else {
                    self
                        .backoff_secs
                        .get(backoff_idx.min(self.backoff_secs.len() - 1))
                        .copied()
                        .unwrap_or(15)
                };
                backoff_idx += 1;
                let label = if st == 429 {
                    "rate-limited (429)"
                } else {
                    "unavailable (503)"
                };
                log::warn!(
                    "[Generation] image task {} {}, backing off {} s (consecutive transient #{})",
                    input.task_id,
                    label,
                    delay,
                    backoff_idx
                );
                // Live state line so the modal shows "retrying — N s" instead
                // of a frozen bar (the request/response detail stays in the
                // redacted log, not here).
                on_event(&format!("retrying after {label} — in {} s", delay));
                if cancel.load(Ordering::Acquire) {
                    return Err(EngineError::Cancelled);
                }
                if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                    return Err(EngineError::Cancelled);
                }
            }
        };

        on_progress(0.5); // response received, parsing + download next
        on_event("downloading image artifact");

        // Append the full redacted request + response to the task log so a
        // later replay / diagnosis sees exactly what was sent and returned
        // (URL, method, redacted headers, payload, status, full body).
        let media = self.media_root_for(input);
        if let Some(root) = &media {
            let pipe_dir = input
                .pipe_name
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(&input.pipe_id);
            if let Ok((_, task_dir, _)) = pipe_media_dirs(root, pipe_dir, &input.task_id) {
                let entry = json!({
                    "stage": "image",
                    "model": spec.id,
                    "request": {
                        "method": "POST",
                        "url": url,
                        "headers": { "Authorization": "Bearer [API_KEY]", "Content-Type": "application/json" },
                        "body": payload,
                    },
                    "status": status,
                    "response": resp,
                });
                let _ = append_request_log(&task_dir.join("request.log"), &entry, &secrets_refs);
            }
        }

        if status >= 400 {
            let body = resp.get("error").cloned().unwrap_or(resp);
            let msg = format!(
                "image generation HTTP {status} ({}): {}",
                spec.id,
                body.to_string()
            );
            log::error!("[Generation] image task {} failed: {}", input.task_id, msg);
            return Err(EngineError::Failure(msg));
        }

        // Parse the artifact location: prefer a URL, else b64_json.
        let data0 = resp.get("data").and_then(|d| d.get(0)).cloned();
        let Some(data0) = data0 else {
            log::error!(
                "[Generation] image task {} response missing data[0] (body: {})",
                input.task_id,
                resp.to_string()
            );
            return Err(EngineError::Failure(
                "image response missing data[0]".into(),
            ));
        };
        // The API returns `url` XOR `b64_json` (live-verified 2026-11-09); the
        // non-selected field is present-but-EMPTY, so filter empty strings to
        // normalize to `None`. In `url` mode: remote_url=Some, b64=None.
        let remote_url = data0
            .get("url")
            .and_then(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let remote_url_for_log = remote_url.clone();
        let b64 = data0
            .get("b64_json")
            .and_then(|b| b.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);

        // `url` mode (fluent chain): the response carries the provider's CDN
        // URL, which becomes `UpstreamOutput.primary` -> the video stage's
        // `first_frame`. We request `url` (not `b64_json`) so that remote
        // source is ALWAYS populated — that is what the i2v route consumes.
        //
        // Materializing the LOCAL file is BEST-EFFORT and never fatal when a
        // remote URL is present: the Agnes image CDN gates its output objects
        // behind client egress we can't reach (live-verified 2026-11-09 —
        // fresh + stale urls, plain/Bearer/Chrome UAs all 403 from our
        // IP, while the provider's own video backend fetches the url
        // server-side). So a failed local download degrades the preview
        // cache (black until the CDN gate lifts and a backfill re-materializes)
        // but does NOT fail the task — the fluent remote chain (url -> video
        // API) is what carries the i2v route. Task success is decoupled from
        // the CDN client-download policy (architectural idempotency).
        let materialize_url = if b64.is_some() { None } else { remote_url.clone() };

        // Resolve the artifact into the media tree. Keep the provider's remote
        // URL alongside the local path: the registry links both back to the
        // keyframe/subject (previewRemoteUrl / previewLocalPath).
        let local = match self
            .materialize_image(
                materialize_url,
                b64,
                &input.pipe_id,
                &input.task_id,
                &stage,
                input,
                &secrets,
            )
            .await
        {
            Ok(l) => l,
            Err(dl_err) if remote_url.is_some() && self.media_root_for(input).is_some() => {
                // Degrade is only meaningful when a media root exists to
                // persist into. A missing media root is a hard config error
                // (the next arm), NOT a CDN gate — it must still fail loudly.
                // The fluent remote chain is intact (remote_url drives the
                // video stage), so a failed local download must NOT kill the
                // task. But keep the local preview cache alive: re-issue the
                // SAME prompt in `b64_json` mode and write the in-band bytes
                // to the same dest. Failure-only; if the rescue also fails
                // we degrade to no-local-file (black preview until the CDN
                // client-gate lifts and a backfill re-materializes).
                let rescued = self
                    .rescue_local_via_b64(
                        &payload,
                        &url,
                        &secrets,
                        &stage,
                        input,
                    )
                    .await;
                match rescued {
                    Ok(local) => {
                        log::info!(
                            "[Generation] image task {} local CDN download failed ({}) — rescued local preview via b64_json; fluent remote chain still active via {:?}",
                            input.task_id,
                            dl_err.message(),
                            remote_url_for_log
                        );
                        local
                    }
                    Err(rescue_err) => {
                        log::warn!(
                            "[Generation] image task {} local materialize failed (CDN download: {}; b64 rescue: {}) — fluent remote chain active via {:?}; preview cache degraded until backfill",
                            input.task_id,
                            dl_err.message(),
                            rescue_err.message(),
                            remote_url_for_log
                        );
                        String::new()
                    }
                }
            }
            Err(e) => {
                log::error!(
                    "[Generation] image task {} materialize failed: {}",
                    input.task_id,
                    e.message()
                );
                return Err(e);
            }
        };

        // Append the artifact history line. The log stays in the PIPE-level
        // images dir (append-only, shared by all of this pipe's tasks), but
        // `refId` is the stage's stable reference id (keyframe id / subject
        // id) and `localPath` points at the task-scoped artifact, so the
        // frontend can link the latest generation onto its piece.
        if let Some(root) = &media {
            let pipe_dir = input
                .pipe_name
                .as_deref()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(&input.pipe_id);
            if let Ok((images_dir, _, _)) = pipe_media_dirs(root, pipe_dir, &input.task_id) {
                let ref_id = stage
                    .ref_id
                    .clone()
                    .filter(|r| !r.trim().is_empty())
                    .unwrap_or_else(|| "latest".into());
                let line = json!({
                    "ts": std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0),
                    "refId": ref_id,
                    "model": spec.id,
                    "seed": input.seed,
                    "remoteUrl": remote_url_for_log,
                    "localPath": local,
                });
                let _ = append_jsonl(&images_dir.join("log.jsonl"), &line);
            }
        }

        if cancel.load(Ordering::Acquire) {
            log::warn!(
                "[Generation] image task {} cancelled after artifact produced",
                input.task_id
            );
            return Err(EngineError::Cancelled);
        }
        on_progress(1.0);
        on_event("image complete");
        log::info!("[Generation] image task {} ok ({})", input.task_id, local);
        Ok((local, remote_url))
    }
}
impl ProviderEngine {
    /// Build the pure shaper context for a stage from the task-level input +
    /// the per-stage context (docs/provider-engine-tasks.md, Phase D step 2).
    fn stage_context(
        &self,
        input: &EngineInput,
        stage: &EngineStage,
        _spec: &ModelSpecWire,
    ) -> Result<StageContext, EngineError> {
        let source_kind = match stage.kind {
            SourceKind::Keyframe => "keyframe",
            SourceKind::Subject => "subject",
            SourceKind::Video => "video",
        };
        let prompt = if stage.kind == SourceKind::Video {
            input.prompt.clone()
        } else {
            stage.prompt.clone().unwrap_or_default()
        };
        let source_id = match stage.kind {
            SourceKind::Video => input.pipe_id.clone(),
            SourceKind::Keyframe | SourceKind::Subject => stage
                .ordinal
                .map(|o| o.to_string())
                .unwrap_or_else(|| source_kind.to_string()),
        };
        Ok(StageContext {
            prompt,
            length_frames: stage.length_frames,
            fps: input.fps,
            resolution: input.resolution.clone(),
            orientation: input.orientation.clone(),
            target_w: input.target_w,
            target_h: input.target_h,
            // 0012 Phase 4: per-piece explicit size/ratio override (None = the
            // session default via resolve_target_size).
            image_size: stage.image_size.clone(),
            image_ratio: stage.image_ratio.clone(),
            // 0012: explicit session video aspect-ratio override (None = legacy).
            video_ratio: input.video_ratio.clone(),
            c_value: input.c_value,
            q_value: input.q_value,
            seed: input.seed,
            source_kind: source_kind.to_string(),
            source_id,
            image_type: stage.image_type.clone(),
            reference_url: stage.reference_url.clone(),
            media_mode: stage.media_mode.clone(),
            upstream: input.upstream.clone(),
        })
    }

    /// Resolve the on-disk destination for a generated image artifact:
    /// `<task>/images/<safeRefName>.png`, where the ref name is the stage's
    /// stable reference id (keyframe id / subject id) so no two artifacts
    /// ever stack onto one file. Shared by `materialize_image` and the
    /// b64-rescue so both write to the identical path.
    fn image_artifact_dest(
        &self,
        task_id: &str,
        stage: &EngineStage,
        input: &EngineInput,
    ) -> Result<std::path::PathBuf, EngineError> {
        let root = match &input.media_root {
            Some(r) if !r.trim().is_empty() => std::path::PathBuf::from(r.trim()),
            _ => match (self.media_root)() {
                Some(r) => r,
                None => {
                    return Err(EngineError::Failure(
                        "no media root configured; image artifact cannot be stored".into(),
                    ))
                }
            },
        };
        let pipe_dir = input
            .pipe_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(input.pipe_id.as_str());
        let (_, _, task_images_dir) =
            pipe_media_dirs(&root, pipe_dir, task_id).map_err(EngineError::Failure)?;
        let ref_id = stage
            .ref_id
            .clone()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| "latest".into());
        let safe_ref = crate::generation::media::safe_dir_name(&ref_id);
        Ok(task_images_dir.join(format!("{safe_ref}.png")))
    }

    /// Materialize a generated image into the media tree: remote URL or
    /// in-band base64 -> `<task>/images/<refName>.png`, where the ref name
    /// is the stage's stable reference id (keyframe id / subject id) so no
    /// two artifacts ever stack onto one file.
    async fn materialize_image(
        &self,
        remote_url: Option<String>,
        b64: Option<String>,
        _pipe_id: &str,
        task_id: &str,
        stage: &EngineStage,
        input: &EngineInput,
        secrets: &[String],
    ) -> Result<String, EngineError> {
        let dest = self.image_artifact_dest(task_id, stage, input)?;
        match remote_url {
            Some(url) => {
                let dest_str = dest.to_string_lossy().into_owned();
                let secrets_refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
                // No `slot` in this helper: the provider key arrives via `secrets`
                // (element 0 is the slot's api_key, built by the caller).
                let key = secrets.first().map(|s| s.as_str()).unwrap_or_default();
                match self.http.download(&url, &dest, key).await {
                    Ok(()) => {
                        self.log_entry(
                            input,
                            &secrets_refs,
                            &json!({
                                "stage": "image-download",
                                "url": url,
                                "dest": dest_str,
                                "bytes": true,
                            }),
                        )
                        .await
                    }
                    Err(e) => {
                        self.log_entry(
                            input,
                            &secrets_refs,
                            &json!({
                                "stage": "image-download",
                                "url": url,
                                "error": e,
                            }),
                        )
                        .await;
                        log::error!(
                            "[Generation] image task {} download failed: {}",
                            input.task_id,
                            e
                        );
                        return Err(EngineError::Failure(format!("image download {url}: {e}")));
                    }
                }
            }
            None => {
                let Some(b64) = b64 else {
                    return Err(EngineError::Failure(
                        "image response carried neither url nor b64_json".into(),
                    ));
                };
                use base64::Engine as _;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(b64)
                    .map_err(|e| EngineError::Failure(format!("b64 decode: {e}")))?;
                std::fs::write(&dest, bytes)
                    .map_err(|e| EngineError::Failure(format!("write {}: {e}", dest.display())))?;
            }
        }
        // 320px JPEG thumb for fast preview (non-fatal; blocking pool).
        generate_image_thumb(&dest).await;
        Ok(dest.to_string_lossy().into_owned())
    }

    /// Failure-only b64 re-issue: POST the original image request switched to
    /// `b64_json` mode and return the decoded bytes. The image API returns
    /// url XOR b64_json (live-verified 2026-11-09), so this is exactly one
    /// extra $0 image call, taken ONLY when a CDN download failed. The fluent
    /// remote chain is unaffected; only the local cache is at stake.
    async fn refetch_image_b64_bytes(
        &self,
        payload: &Value,
        post_url: &str,
        secrets: &[String],
    ) -> Result<Vec<u8>, EngineError> {
        let mut rescue_payload = payload.clone();
        // Switch the response format to in-band base64 (same prompt/size/ratio
        // maps; PITFALL-locked: response_format lives inside extra_body).
        rescue_payload
            .get_mut("extra_body")
            .ok_or_else(|| {
                EngineError::Failure("image payload has no extra_body to rescue".into())
            })?
            .as_object_mut()
            .ok_or_else(|| {
                EngineError::Failure("image payload extra_body is not an object".into())
            })?
            .insert("response_format".to_string(), json!("b64_json"));
        let key = secrets.first().cloned().unwrap_or_default();
        let (status, resp) = self
            .http
            .post(post_url, &rescue_payload, &key, IMAGE_TIMEOUT)
            .await
            .map_err(|e| EngineError::Failure(format!("rescue transport: {e}")))?;
        if status >= 400 {
            let body = resp.get("error").cloned().unwrap_or(resp);
            return Err(EngineError::Failure(format!(
                "rescue HTTP {status}: {}",
                body.to_string()
            )));
        }
        let b64 = resp
            .get("data")
            .and_then(|d| d.get(0))
            .and_then(|d0| d0.get("b64_json"))
            .and_then(|b| b.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                EngineError::Failure("rescue response carried no in-band b64_json".into())
            })?
            .to_string();
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| EngineError::Failure(format!("rescue b64 decode: {e}")))
    }

    /// Failure-only b64 rescue for the task image stage: re-issue the request
    /// in `b64_json` mode and write the in-band bytes to the SAME dest the
    /// primary materialize used (the task's `<refName>.png`), so local
    /// previews stay alive even when the CDN client-egress gate 403s our
    /// download.
    async fn rescue_local_via_b64(
        &self,
        payload: &Value,
        post_url: &str,
        secrets: &[String],
        stage: &EngineStage,
        input: &EngineInput,
    ) -> Result<String, EngineError> {
        let bytes = self
            .refetch_image_b64_bytes(payload, post_url, secrets)
            .await?;
        let dest = self.image_artifact_dest(&input.task_id, stage, input)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| EngineError::Failure(format!("create {}: {e}", parent.display())))?;
        }
        std::fs::write(&dest, bytes)
            .map_err(|e| EngineError::Failure(format!("rescue write {}: {e}", dest.display())))?;
        generate_image_thumb(&dest).await;
        Ok(dest.to_string_lossy().into_owned())
    }

    /// Async video stage: POST create -> poll -> download -> `output.json`
    /// (docs/provider-engine-tasks.md, Phase D steps 3-5). Progress is
    /// monotonic: 0.45 creating -> 0.51–0.53 backoff rungs (rate-limited
    /// band) -> 0.54–0.90 provider render -> 0.9 download -> 1.0 done.
    async fn run_video_stage(
        &self,
        input: &EngineInput,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<String, EngineError> {
        let stage = input.stage.clone().unwrap_or_default();
        let spec = input.video_spec.clone().ok_or_else(|| {
            let msg = format!(
                "video stage has no resolved video spec (pipe {})",
                input.pipe_id
            );
            log::error!("[Generation] video task {} failed: {}", input.task_id, msg);
            EngineError::Failure(msg)
        })?;
        let slot = self
            .provider_slot(input, spec.kind.clone(), spec.auth.as_deref().unwrap_or("bearer"))
            .await
            .map_err(|e| {
                log::error!(
                    "[Generation] video task {} provider slot failed: {}",
                    input.task_id,
                    e.message()
                );
                e
            })?;

        // Stateless JSON-RPC MCP transport (local Wan2GP preset): ONE additive
        // branch ahead of the Agnes path — the byte-stable Agnes flow below is
        // untouched (owner scope S3). requestFormat 'mcp' owns its config.
        if spec.request_format == "mcp" {
            return self
                .run_video_mcp(input, &spec, &slot, cancel, on_progress, on_event)
                .await;
        }
        // Tier-A configurable adapter (expanded provider system): the
        // generic create→poll→artifact interpreter. The Agnes path below
        // stays byte-stable (owner scope S3).
        if spec.request_format == "video-adapter" {
            return self
                .run_video_adapter(input, &spec, &slot, cancel, on_progress, on_event)
                .await;
        }
        let ctx = self.stage_context(input, &stage, &spec)?;
        let mut payload = shape_request(&spec, &ctx).map_err(|e| {
            log::error!(
                "[Generation] video task {} payload shape failed: {}",
                input.task_id,
                e
            );
            EngineError::Failure(e)
        })?;
        // The image stage now requests `response_format: b64_json` (the
        // Agnes image CDN URL is 403-gated), so `record_upstream` hands a
        // LOCAL materialized artifact to the video stage's media fields.
        // Inline it as a base64 `data:` URI — the documented load-bearing
        // path ("the provider engine can base64-encode this") — so the i2v
        // route works without a CDN dependency.
        let inlined_fields = {
            let mut fields: Vec<String> = Vec::new();
            for key in ["image", "first_frame", "last_frame"] {
                if let Some(v) = payload.get(key).and_then(|v| v.as_str()) {
                    if !v.starts_with("http://")
                        && !v.starts_with("https://")
                        && !v.starts_with("data:")
                        && !v.trim().is_empty()
                    {
                        fields.push(key.to_string());
                    }
                }
            }
            fields
        };
        inline_local_media_fields(&mut payload);
        if !inlined_fields.is_empty() {
            log::info!(
                "[Generation] video task {} media inlined as data: URIs: {}",
                input.task_id,
                inlined_fields.join(", ")
            );
        }
        // Fail fast on non-fetchable media (local paths) before burning a
        // multi-minute render on a guaranteed provider 4xx. A local file
        // that could NOT be inlined (missing / oversized) still reaches
        // this check and is reported concretely.
        assert_media_fetchable(&payload).map_err(|e| {
            log::error!(
                "[Generation] video task {} media precheck failed: {e}",
                input.task_id
            );
            EngineError::Failure(e)
        })?;

        let base = slot.base_url.trim().trim_end_matches('/');
        let create_url = format!("{base}{}", spec.endpoint);
        let secrets = vec![slot.api_key.trim()];
        on_event("creating video job");

        // 1) Create the job. ANY transient 503 cause — the provider's own
        //    queue saturation (`video_queue_full`), an upstream gateway
        //    unavailability surfaced as `fail_to_fetch_task` (litellm
        //    `no available server`), or a 503 with no recognisable code —
        //    backs off and retries on the 30/60/120 s ladder instead of
        //    failing the stage on the first occurrence. A 503 that is NOT
        //    transient (e.g. an explicit `maintenance` code) is a real
        //    failure and stops here with the concrete body.
        let mut last_pub = 0.0f32;
        let mut backoff_idx = 0usize;
        let create_resp = loop {
            if cancel.load(Ordering::Acquire) {
                return Err(EngineError::Cancelled);
            }
            // First attempt: mark the stage as "creating" so the modal shows
            // motion instead of a frozen 0.0 bar. 0.45 sits below the
            // rate-limited band (>0.5) — creating is not yet rate-limited.
            if backoff_idx == 0 {
                last_pub = last_pub.max(0.45);
                on_progress(last_pub);
            }
            let (status, resp) = self
                .http
                .post(&create_url, &payload, slot.api_key.trim(), IMAGE_TIMEOUT)
                .await
                .map_err(|e| EngineError::Failure(format!("video create transport: {e}")))?;
            if status != 503 {
                break Ok((status, resp));
            }
            // Transient 503 → walk the backoff ladder and retry. The specific
            // cause label drives the live modal line; the full body stays in
            // the redacted request log below.
            let label = transient_503_label(&resp);
            let cause_code = resp
                .get("code")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string();
            if !is_transient_503(&resp) {
                break Err(EngineError::Failure(format!(
                    "video create HTTP 503 ({cause_code} or unknown): {}",
                    resp.to_string()
                )));
            }
            let delay = self
                .backoff_secs
                .get(backoff_idx.min(self.backoff_secs.len() - 1))
                .copied()
                .unwrap_or(15);
            backoff_idx += 1;
            // Live state line: the modal shows "<cause> — retry in N s"
            // instead of a frozen bar while the provider is unavailable
            // (the full 503 body stays in the redacted log, not here).
            on_event(&format!("{label} — retry in {delay} s"));
            // Publish the in-backoff state so the stage row shows the amber
            // rate-limited hint. Ladder rungs 0.51–0.53 map to `RateLimited`
            // in the registry; capped at 0.53 so the 4th+ rung stays in-band.
            last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
            on_progress(last_pub);
            self.log_entry(
                input,
                &secrets,
                &json!({
                    "stage": "video-create-503",
                    "cause": label,
                    "backoff": delay,
                    "request": {
                        "method": "POST",
                        "url": create_url,
                        "headers": { "Authorization": "Bearer [API_KEY]", "Content-Type": "application/json" },
                        "body": payload.clone(),
                    },
                    "resp": resp,
                }),
            )
            .await;
            if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                return Err(EngineError::Cancelled);
            }
        };
        let (create_status, create_body) = match create_resp {
            Ok(v) => v,
            Err(e) => {
                log::error!(
                    "[Generation] video task {} create failed: {}",
                    input.task_id,
                    e.message()
                );
                return Err(e);
            }
        };
        self.log_entry(
                input,
                &secrets,
                &json!({
                    "stage": "video-create",
                    "request": {
                        "method": "POST",
                        "url": create_url,
                        "headers": { "Authorization": "Bearer [API_KEY]", "Content-Type": "application/json" },
                        "body": payload.clone(),
                    },
                    "status": create_status,
                    "resp": create_body.clone(),
                }),
            )
            .await;
        if create_status >= 400 {
            let msg = format!(
                "video create HTTP {create_status} ({}): {}",
                spec.id,
                create_body.get("error").cloned().unwrap_or(create_body)
            );
            log::error!("[Generation] video task {} failed: {}", input.task_id, msg);
            return Err(EngineError::Failure(msg));
        }

        // 2) Job id from the create response (defensive: catalog shape is
        // live-verified in Phase F; accept the common field spellings).
        let video_id = create_body
            .get("video_id")
            .or_else(|| create_body.get("videoId"))
            .or_else(|| create_body.get("id"))
            .or_else(|| create_body.get("task_id"))
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| {
                let msg = format!(
                    "video create response missing job id (body: {})",
                    create_body.to_string()
                );
                log::error!("[Generation] video task {} failed: {}", input.task_id, msg);
                EngineError::Failure(msg)
            })?;

        let poll_tpl = spec.poll_endpoint.clone().ok_or_else(|| {
            let msg = format!("model {} has no poll endpoint", spec.id);
            log::error!("[Generation] video task {} failed: {}", input.task_id, msg);
            EngineError::Failure(msg)
        })?;
        last_pub = last_pub.max(0.50);
        on_progress(last_pub);
        on_event("job created — rendering");
        log::info!(
            "[Generation] video task {} job created ({})",
            input.task_id,
            video_id
        );

        // 3) Poll until terminal. 429 rate-limited retries on a fixed 30 s
        // (owner rule 2026-11-22: the 10 rpm model — five request slots of
        // clearance); 503 queue-full backs off on the steady 15 s ladder;
        // cancel aborts. A TRANSIENT
        // transport failure (network blip, DNS, connection reset) is NOT
        // fatal: it is logged and retried on the same ladder — only three
        // CONSECUTIVE transport failures abort the task.
        //
        // 429/503 backoff: the ladder resets after 3 consecutive clean 200
        // polls (`clean_polls`), so a 429/200/429 pattern escalates instead
        // of stalling at 30 s, but sustained recovery re-arms the ladder.
        //
        // Live progress: the provider's poll responses carry a `progress`
        // field (0–100). We publish it scaled into the 0.54–0.90 band so the
        // UI's top bar moves during the multi-minute render. All progress
        // values are monotonically non-decreasing (tracked via `last_pub`).
        let mut backoff_idx = 0usize;
        let mut clean_polls = 0usize;
        let mut transport_failures = 0usize;
        const MAX_TRANSPORT_FAILURES: usize = 3;
/// Bounded in-run attempts for the FINAL video artifact download (the
/// provider CDN's client-egress gate flaps — fresh objects 403 for our
/// IP for hours, then lift; catalog Q8). Distinct from the transport
/// retry inside `fetch_artifact_to` (which skips 403 as non-retryable):
/// this loop is the gate-flap ride-out, cancel-aware between attempts.
const VIDEO_DOWNLOAD_ATTEMPTS: usize = 4;
        let final_body = loop {
            if cancel.load(Ordering::Acquire) {
                return Err(EngineError::Cancelled);
            }
            // Cancel-aware: a user who clicks Cancel while the poll cadence
            // is in flight wakes this within 500 ms instead of waiting out
            // the full interval.
            if cancel_aware_sleep(cancel, self.poll_interval).await {
                return Err(EngineError::Cancelled);
            }
            let poll_path = substitute_poll_template(&poll_tpl, &video_id, &spec.id);
            let poll_url = if poll_path.starts_with("http") {
                poll_path.clone()
            } else {
                format!("{base}{poll_path}")
            };
            match self
                .http
                .get(&poll_url, slot.api_key.trim(), POLL_TIMEOUT)
                .await
            {
                Ok((503, body)) => {
                    transport_failures = 0;
                    let delay = self
                        .backoff_secs
                        .get(backoff_idx.min(self.backoff_secs.len() - 1))
                        .copied()
                        .unwrap_or(15);
                    backoff_idx += 1;
                    clean_polls = 0;
                    last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
                    on_progress(last_pub);
                    self.log_entry(input, &secrets, &json!({
                        "stage": "video-poll-503",
                        "backoff": delay,
                        "request": { "method": "GET", "url": poll_url, "headers": { "Authorization": "Bearer [API_KEY]" } },
                        "resp": body.clone(),
                    })).await;
                    log::warn!(
                        "[Generation] video task {} poll queue-full (503), backing off {} s",
                        input.task_id,
                        delay
                    );
                    // Live state line: "poll queue full — retry in N s" so the
                    // modal shows the task is alive, not stuck.
                    on_event(&format!("poll queue full — retry in {} s", delay));
                    if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                        return Err(EngineError::Cancelled);
                    }
                    continue;
                }
                Ok((429, body)) => {
                    // Rate-limited: fixed 30 s retry (owner rule 2026-11-22:
                    // the 10 rpm model — five request slots of clearance).
                    // `clean_polls` still tracks consecutive clean 200s so
                    // a 429/200/429 pattern keeps escalating on the ladder
                    // index; the 429 delay itself is the flat 30 s.
                    transport_failures = 0;
                    let delay = RATE_LIMIT_BACKOFF_SECS;
                    backoff_idx += 1;
                    clean_polls = 0;
                    self.log_entry(input, &secrets, &json!({
                        "stage": "video-poll-429",
                        "backoff": delay,
                        "request": { "method": "GET", "url": poll_url, "headers": { "Authorization": "Bearer [API_KEY]" } },
                        "resp": body.clone(),
                    })).await;
                    log::warn!(
                        "[Generation] video task {} poll rate-limited (429), backing off {} s",
                        input.task_id,
                        delay
                    );
                    // Publish the in-backoff state live so the modal shows
                    // "waiting for provider window" instead of a frozen bar.
                    // Capped at 0.53 so the 4th+ rung stays in the band.
                    last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
                    on_progress(last_pub);
                    on_event(&format!("rate-limited — retry in {} s", delay));
                    if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                        return Err(EngineError::Cancelled);
                    }
                    continue;
                }
                Ok((status, body)) => {
                    let s = body
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string();
                    match s.to_lowercase().as_str() {
                        "failed" | "error" => {
                            let msg = format!(
                                "video job {video_id} failed ({}): {}",
                                spec.id,
                                body.get("error").cloned().unwrap_or(body)
                            );
                            log::error!(
                                "[Generation] video task {} job {} failed: {}",
                                input.task_id,
                                video_id,
                                msg
                            );
                            return Err(EngineError::Failure(msg));
                        }
                        "completed" | "succeeded" | "success" => {
                            log::info!(
                                "[Generation] video task {} job {} completed",
                                input.task_id,
                                video_id
                            );
                            break body;
                        }
                        _ => {
                            transport_failures = 0;
                            // Clean in_progress 200: count consecutive clean
                            // polls. After 3 in a row, reset the backoff
                            // ladder — the provider has recovered. A
                            // 429/200/429 pattern (only 1 clean poll between
                            // 429s) does NOT reset, so the ladder escalates
                            // instead of stalling at the 30 s rung.
                            clean_polls += 1;
                            if clean_polls >= 3 {
                                backoff_idx = 0;
                                clean_polls = 0;
                            }
                            // The provider's own job progress (0–100) —
                            // publish it live so the UI's top bar moves during
                            // the multi-minute render. Scaled into the
                            // 0.54–0.90 band (above the 0.51–0.53 backoff
                            // band) so a clean poll always exits
                            // rate-limited state.
                            let provider_pct = body
                                .get("progress")
                                .and_then(|v| v.as_f64())
                                .map(|p| (p.clamp(0.0, 100.0) / 100.0) as f32);
                            if let Some(pct) = provider_pct {
                                last_pub = last_pub.max((0.54 + 0.36 * pct).min(0.9));
                                on_progress(last_pub);
                            }
                            // Live state line: "rendering N%" (or "in progress"
                            // when the provider doesn't report a percentage).
                            let pct_display = body
                                .get("progress")
                                .and_then(|v| v.as_f64())
                                .map(|p| format!("rendering {}%", (p / 100.0 * 100.0) as u32))
                                .unwrap_or_else(|| "rendering — in progress".to_string());
                            on_event(&pct_display);
                            self.log_entry(
                                input,
                                &secrets,
                                &json!({
                                    "stage": "video-poll",
                                    "http": status,
                                    "status": s,
                                    "request": { "method": "GET", "url": poll_url, "headers": { "Authorization": "Bearer [API_KEY]" } },
                                    "resp": body.clone(),
                                }),
                            )
                            .await;
                        }
                    }
                }
                Err(e) => {
                    // Transient transport failure: log it (so the request log
                    // shows exactly which poll attempt failed and why), back
                    // off, and retry. Aborting a long provider render on one
                    // dropped request was the old, unforgiving behavior.
                    transport_failures += 1;
                    let delay = self
                        .backoff_secs
                        .get(transport_failures - 1)
                        .copied()
                        .unwrap_or(15);
                    self.log_entry(input, &secrets, &json!({
                        "stage": "video-poll-transport-error",
                        "error": e.clone(),
                        "attempt": transport_failures,
                        "backoff": delay,
                        "request": { "method": "GET", "url": poll_url, "headers": { "Authorization": "Bearer [API_KEY]" } },
                    })).await;
                    log::warn!(
                        "[Generation] video task {} poll transport failed ({}): {} — retrying in {} s",
                        input.task_id,
                        transport_failures,
                        e,
                        delay
                    );
                    if transport_failures >= MAX_TRANSPORT_FAILURES {
                        let msg = format!(
                            "video poll transport failed {MAX_TRANSPORT_FAILURES}x in a row: {e}"
                        );
                        log::error!(
                            "[Generation] video task {} poll gave up: {msg}",
                            input.task_id
                        );
                        return Err(EngineError::Failure(msg));
                    }
                    on_event(&format!("poll connection error — retry in {} s", delay));
                    if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                        return Err(EngineError::Cancelled);
                    }
                    continue;
                }
            }
        };

        // 4) Final video URL (defensive key check; live-verified in Phase F).
        last_pub = last_pub.max(0.9); // job completed, downloading artifact next
        on_progress(last_pub);
        on_event("downloading video");
        let video_url = final_body
            .get("video_url")
            .or_else(|| final_body.get("videoUrl"))
            .or_else(|| final_body.get("url"))
            .or_else(|| final_body.get("download_url"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                let msg = format!(
                    "video job {video_id} completed but no video url in response: {}",
                    final_body.to_string()
                );
                log::error!("[Generation] video task {} failed: {}", input.task_id, msg);
                EngineError::Failure(msg)
            })?
            .to_string();

        // 5) Download into the media tree + write output.json (redacted).
        let media = self.media_root_for(input);
        let local = match &media {
            Some(root) => {
                let pipe_dir = input
                    .pipe_name
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(input.pipe_id.as_str());
                let (_images_dir, task_dir, _task_images_dir) =
                    pipe_media_dirs(root, pipe_dir, &input.task_id)
                        .map_err(EngineError::Failure)?;
                let dest = task_dir.join("video.mp4");
                // Bounded in-run download retry (2026-11-11): the Agnes
                // platform-outputs CDN IP-gates our desktop egress and the
                // gate FLAPS — the same URL downloaded fine hours earlier,
                // then 403s for plain and Bearer GETs for the next hours
                // (catalog Q8; live probes 2026-11-11 confirmed the Nov-10
                // "working" url now 403s too). Riding out a short flap in
                // the ~80 s window costs nothing; a still-gated download
                // must NOT hard-fail a COMPLETED render: the object is
                // retrievable later, so we write a `download_failed` marker
                // into output.json (videoPath + videoUrl survive for the
                // backfill) and degrade to the remote URL, mirroring the
                // image stage's "task success decoupled from CDN
                // client-download policy" architecture.
                let mut dl_err: Option<String> = None;
                for attempt in 1..=VIDEO_DOWNLOAD_ATTEMPTS {
                    match self
                        .http
                        .download(&video_url, &dest, slot.api_key.trim())
                        .await
                    {
                        Ok(()) => {
                            dl_err = None;
                            break;
                        }
                        Err(e) => {
                            dl_err = Some(e.clone());
                            if attempt < VIDEO_DOWNLOAD_ATTEMPTS {
                                let delay = self
                                    .backoff_secs
                                    .get(2)
                                    .copied()
                                    .unwrap_or(15);
                                log::warn!(
                                    "[Generation] video task {} final download attempt {attempt}/{} failed: {e} — retrying in {delay} s (CDN egress gate)",
                                    input.task_id,
                                    VIDEO_DOWNLOAD_ATTEMPTS
                                );
                                on_event(&format!(
                                    "final video download gated — retrying in {delay} s"
                                ));
                                if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                                    return Err(EngineError::Cancelled);
                                }
                            }
                        }
                    }
                }
                match dl_err {
                    None => {
                        self.log_entry(
                            input,
                            &secrets,
                            &json!({
                                "stage": "video-download",
                                "url": video_url,
                                "dest": dest.to_string_lossy(),
                                "bytes": true,
                            }),
                        )
                        .await
                    }
                    Some(e) => {
                        // `json!` owns its values: clone into the request-log
                        // entry, keep `e` for the marker (the final use).
                        self.log_entry(
                            input,
                            &secrets,
                            &json!({
                                "stage": "video-download-failed",
                                "url": video_url,
                                "error": e.clone(),
                            }),
                        )
                        .await;
                        log::warn!(
                            "[Generation] video task {} final download failed after {VIDEO_DOWNLOAD_ATTEMPTS} attempts: {e} — marking output.json download_failed; task degrades to the remote URL, backfill re-fetches when the CDN gate lifts",
                            input.task_id
                        );
                        let out = json!({
                            "videoPath": dest.to_string_lossy(),
                            "videoUrl": video_url,
                            "model": spec.id,
                            "seed": input.seed,
                            "params": payload,
                            "status": "download_failed",
                            "downloadFailed": true,
                            "providerTaskId": video_id,
                            "downloadError": e,
                        });
                        // The marker is the L3 backfill's trigger: app start /
                        // session-select walk re-GETs videoUrl and rewrites
                        // this file to "done". Best-effort — a marker-write
                        // failure must not turn a completed render into a
                        // task failure.
                        if let Err(w) = write_json(&task_dir.join("output.json"), &out) {
                            log::warn!(
                                "[Generation] video task {} download-failed marker write failed: {w}",
                                input.task_id
                            );
                        }
                    }
                }
                if dest.is_file() {
                    // 240p proxy for the 180px top panel (non-fatal; blocking pool).
                    generate_video_proxy(&dest).await;
                    let out = json!({
                        "videoPath": dest.to_string_lossy(),
                        "videoUrl": video_url,
                        "model": spec.id,
                        "seed": input.seed,
                        "params": payload,
                        "status": "done",
                    });
                    write_json(&task_dir.join("output.json"), &out).map_err(EngineError::Failure)?;
                    dest.to_string_lossy().into_owned()
                } else {
                    // Degraded: the render completed, only the client-side
                    // fetch is gated. Keep the task alive on the remote URL.
                    video_url
                }
            }
            None => {
                // No media tree available: the provider artifact stays remote.
                video_url
            }
        };

        on_progress(1.0);
        on_event("complete");
        log::info!("[Generation] video task {} ok ({})", input.task_id, local);
        Ok(local)
    }

    /// L3 backfill re-fetch (2026-11-11): engine/task-free re-GET of a video
    /// artifact whose in-run download was blocked by the provider CDN's
    /// client-egress gate (the `download_failed` marker). Drives the SAME
    /// hardened `ReqwestClient` download (plain GET, then a Bearer-authorized
    /// GET on 401/403) with a bounded outer loop that rides out the gate
    /// flap; a persistent 403 (gate still closed) returns `Err` — the caller
    /// retries later, it is never a user-facing failure.
    pub(crate) async fn retry_fetch_video_download(
        url: &str,
        dest: &std::path::Path,
        api_key: &str,
        attempts: u32,
    ) -> Result<(), String> {
        let http: Arc<dyn HttpClient + Send + Sync> = Arc::new(ReqwestClient::new());
        let key = api_key.trim().to_string();
        let bound = attempts.max(1);
        for attempt in 1..=bound {
            match http.download(url, dest, &key).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    log::warn!(
                        "[Backfill] video re-fetch attempt {attempt}/{bound} of {url} failed: {e}",
                    );
                    if attempt < bound {
                        sleep(Duration::from_secs(BACKOFF_SECS.get(2).copied().unwrap_or(15)))
                            .await;
                    }
                }
            }
        }
        Err(format!(
            "video re-fetch {url} still blocked after {bound} attempts (CDN egress gate)"
        ))
    }

    /// Append a redacted stage entry to the task request.log (best-effort).
    async fn log_entry(&self, input: &EngineInput, secrets: &[&str], entry: &serde_json::Value) {
        let Some(root) = self.media_root_for(input) else {
            return;
        };
        let pipe_dir = input
            .pipe_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(input.pipe_id.as_str());
        if let Ok((_images_dir, task_dir, _task_images_dir)) =
            pipe_media_dirs(&root, pipe_dir, &input.task_id)
        {
            let _ = append_request_log(&task_dir.join("request.log"), entry, secrets);
        }
    }
}

// ── Stateless MCP video transport (Tier-B, generation/mcp.rs) ───────────────
//
// One additive engine branch for requestFormat 'mcp'. The Agnes path and the
// Tier-A adapter interpreter are byte-stable — this block shares only the
// existing HTTP abstraction, media tree and progress/event plumbing.

impl ProviderEngine {
    async fn run_video_mcp(
        &self,
        input: &EngineInput,
        spec: &ModelSpecWire,
        slot: &ProviderSlot,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<String, EngineError> {
        let mcp = spec.mcp.as_ref().ok_or_else(|| {
            EngineError::Failure(format!(
                "model {} declares requestFormat 'mcp' but carries no mcp config — re-resolve the spec from the catalog",
                spec.id
            ))
        })?;
        if mcp.tools.generate.trim().is_empty() || mcp.tools.session.trim().is_empty() {
            return Err(EngineError::Failure(format!(
                "MCP config for {} is incomplete (tools.generate + tools.session required)",
                spec.id
            )));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(EngineError::Cancelled);
        }
        let stage = input.stage.clone().unwrap_or_default();
        let ctx = self.stage_context(input, &stage, spec)?;

        // Build the flat WanGP settings object from PORTABLE catalog defaults
        // plus this run's values. No config path / checkpoint / output
        // filename ever enters the wire (P5, owner-local config policy).
        let mut settings = mcp.settings_defaults.clone();
        settings.insert("model_type".into(), Value::String(spec.id.clone()));
        // Data-driven wire prompt shaping: only models declaring
        // `promptStyle: "plain-timed"` get the plain, timecoded prompt;
        // every other model sends ctx.prompt byte-for-byte unchanged.
        let wire_prompt = crate::generation::mcp::transform_prompt_for_model(
            spec,
            &ctx.prompt,
            ctx.fps,
        );
        settings.insert("prompt".into(), Value::String(wire_prompt));
        if spec.supports_seed() {
            if let Some(seed) = ctx.seed {
                settings.insert("seed".into(), json!(seed));
            }
        }
        if ctx.length_frames > 0 {
            settings.insert("video_length".into(), json!(ctx.length_frames));
        }
        if let Some(size) = spec
            .limits
            .size_map
            .as_ref()
            .and_then(|m| m.get(&ctx.resolution))
        {
            settings.insert("resolution".into(), Value::String(size.clone()));
        }
        // Guidance/steps ride only when the spec declares wire names (the
        // Wan2GP preset does not — its generic probe defaults stay untouched).
        if let Some(name) = spec.guidance.as_deref() {
            settings.insert(name.into(), json!(ctx.c_value));
        }
        if let Some(name) = spec.steps.as_deref() {
            settings.insert(name.into(), json!(ctx.q_value));
        }
        // User-chosen MCP tunable values (the preset's `mcp.tunables` UI block)
        // override the catalog defaults and this run's inserts — a value the
        // owner set in the Tools panel / generation modal wins. Only keys the
        // UI knows about reach the wire (never arbitrary input).
        if let Some(obj) = input.mcp_settings.as_ref().and_then(Value::as_object) {
            for (key, value) in obj {
                settings.insert(key.clone(), value.clone());
            }
        }

        let base = slot.base_url.trim().trim_end_matches('/');
        let endpoint = mcp.endpoint.trim();
        let url = if endpoint.starts_with("http") {
            endpoint.to_string()
        } else {
            format!("{base}{}", if endpoint.starts_with('/') { endpoint.to_string() } else { format!("/{endpoint}") })
        };

        // Stateless JSON-RPC handshake: no session id is issued, but the
        // server still expects `initialize` before any `tools/call`.
        crate::generation::mcp::initialize(
            &*self.http,
            &url,
            &mcp.protocol_version,
            POLL_TIMEOUT,
        )
        .await
        .map_err(|e| EngineError::Failure(format!("MCP initialize failed: {e}")))?;
        on_event("MCP session initialized");

        // I2V: local keyframes must become AUTHORIZED references through the
        // WanGP v2.1 chunked upload. Never send an arbitrary filesystem path
        // or data: URI — if the upload cannot be completed, FAIL with an
        // actionable message (never silently drop the image input).
        // Selection: PREFER a readable local_path when the upstream has one
        // (a generated piece carries both a remote primary and a local
        // mirror) — the local file is the only thing wangp_session can upload.
        // Fall back to primary for legacy local-path-only upstreams.
        // T2V (no upstream media) just omits `image_start`.
        let media_refs: Vec<String> = ctx
            .upstream
            .iter()
            .map(|u| {
                let local = u.local_path.trim();
                if !local.is_empty() && std::path::Path::new(local).is_file() {
                    local.to_string()
                } else {
                    u.primary.trim().to_string()
                }
            })
            .filter(|s| !s.is_empty())
            .collect();
        if !media_refs.is_empty() {
            let mut authorized = Vec::new();
            for reference in &media_refs {
                if reference.starts_with("http://")
                    || reference.starts_with("https://")
                    || reference.starts_with("data:")
                {
                    return Err(EngineError::Failure(format!(
                        "Wan2GP MCP i2v needs an authorized local image; media '{reference}' is remote/in-band — supply a local keyframe so wangp_session can upload it"
                    )));
                }
                let authorized_ref = crate::generation::mcp::upload_media(
                    &*self.http, &url, mcp, reference, POLL_TIMEOUT,
                )
                .await
                .map_err(EngineError::Failure)?;
                authorized.push(authorized_ref);
            }
            settings.insert(
                "image_start".into(),
                if authorized.len() == 1 {
                    Value::String(authorized.remove(0))
                } else {
                    json!(authorized)
                },
            );
        }

        let mut args = serde_json::Map::new();
        args.insert("settings".into(), Value::Object(settings.clone()));
        args.insert("wait".into(), Value::Bool(mcp.generate.wait));
        if let Some(t) = mcp.generate.timeout_s {
            args.insert("timeout_s".into(), json!(t));
        }
        let secrets: Vec<String> = if slot.api_key.trim().is_empty() {
            Vec::new()
        } else {
            vec![slot.api_key.trim().to_string()]
        };
        let secrets_refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();

        on_progress(0.45);
        on_event("calling MCP generate tool");
        // wait=false returns a job_id fast, so a short submit bound fails a
        // hung submit early; wait=true blocks for the whole generation and
        // needs the long image bound (this is the 360s early-drop the owner
        // flagged — wait=false sidesteps it by polling instead of blocking).
        let submit_timeout = if mcp.generate.wait {
            IMAGE_TIMEOUT
        } else {
            MCP_SUBMIT_TIMEOUT
        };
        let payload = crate::generation::mcp::call_tool(
            &*self.http,
            &url,
            &mcp.tools.generate,
            Value::Object(args),
            submit_timeout,
        )
        .await
        .map_err(EngineError::Failure)?;
        if cancel.load(Ordering::Acquire) {
            return Err(EngineError::Cancelled);
        }
        self.log_entry(
            input,
            &secrets_refs,
            &json!({
                "stage": "mcp-generate",
                "request": { "method": "POST", "url": url, "tool": mcp.tools.generate,
                             "headers": crate::generation::mcp::mcp_auth().log_headers(),
                             "settings": settings },
                "result": payload,
            }),
        )
        .await;

        // TASK 1: a WanGP business failure rides INSIDE a successful JSON-RPC
        // tool result (top-level status error/interrupted and/or
        // result.success=false). Report the real cause BEFORE any artifact
        // lookup — otherwise a failed job degrades into the misleading
        // "no generated_files" error and the owner's error text is lost.
        if let Some(failure) = crate::generation::mcp::generate_failure_message(&payload) {
            log::error!(
                "[Generation] MCP video task {} generate failed: {}",
                input.task_id,
                failure
            );
            return Err(EngineError::Failure(failure));
        }
        // Non-blocking submit (wait=false): the payload is a job submission,
        // not a finished generation. Watch the job to completion — progress,
        // stall watchdog, cancel — before retrieving the artifact. wait=true
        // keeps the synchronous retrieval below, byte-identical.
        if !mcp.generate.wait {
            let job_id = match crate::generation::mcp::job_id(&payload) {
                Some(id) => id,
                None => {
                    return Err(EngineError::Failure(format!(
                        "MCP generate for model {} (wait=false) returned no job_id to watch",
                        spec.id
                    )));
                }
            };
            return self
                .watch_mcp_job(
                    input,
                    spec,
                    mcp,
                    &url,
                    &job_id,
                    &settings,
                    cancel,
                    on_progress,
                    on_event,
                )
                .await;
        }

        self
            .materialize_mcp_video(
                input,
                spec,
                mcp,
                &url,
                &payload,
                crate::generation::mcp::job_id(&payload).as_deref(),
                &settings,
                on_progress,
                on_event,
            )
            .await
    }

    /// Ask WanGP to abort a submitted job, making the outcome observable.
    /// `cancel_job` and `get_job` share the server's single MCP tool queue,
    /// so the abort's latency is bounded by the short `MCP_POLL_WAIT_S`
    /// long-poll window. The RPC is logged at info on success (with the
    /// snapshot's status) and warn on failure; failure never masks the user's
    /// cancel — callers still emit "generation cancelled" and return
    /// `EngineError::Cancelled`.
    async fn request_mcp_cancel(
        &self,
        url: &str,
        mcp: &McpSpecWire,
        job_id: &str,
        task_id: &str,
    ) {
        match crate::generation::mcp::cancel_job(
            &*self.http, url, mcp, job_id, POLL_TIMEOUT,
        )
        .await
        {
            Ok(snapshot) => {
                let status = snapshot
                    .get("status")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        snapshot
                            .get("progress")
                            .and_then(|p| p.get("status"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("unknown");
                log::info!(
                    "[Generation] MCP video task {} job {} cancel_job ok: status={}",
                    task_id,
                    job_id,
                    status
                );
            }
            Err(e) => {
                log::warn!(
                    "[Generation] MCP video task {} job {} cancel_job failed: {}",
                    task_id,
                    job_id,
                    e
                );
            }
        }
    }

    /// Masterpiece polling for a non-blocking MCP submit (wait=false). Holds the
    /// submitted job_id and loops `get_job` long-polls (server window
    /// MCP_POLL_WAIT_S, transient-retry via POLL_TIMEOUT) until the job is
    /// terminal, streaming progress % / step counts, re-arming a stall
    /// watchdog when progress stops moving, and honouring the cancel flag by
    /// asking the server to abort the render. Terminal success reuses the same
    /// artifact-retrieval shape as the synchronous path. wait=true never
    /// reaches here (the caller branches on it first).
    async fn watch_mcp_job(
        &self,
        input: &EngineInput,
        spec: &ModelSpecWire,
        mcp: &McpSpecWire,
        url: &str,
        job_id: &str,
        settings: &serde_json::Map<String, Value>,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<String, EngineError> {
        on_event("watching MCP job");
        let mut last_fraction: f64 = 0.0;
        let mut stall_rounds: u32 = 0;
        let mut poll_failures: u32 = 0;

        loop {
            // Cancel before a round: tell the server to abort, then surface it.
            if cancel.load(Ordering::Acquire) {
                self.request_mcp_cancel(url, mcp, job_id, &input.task_id)
                    .await;
                on_event("generation cancelled");
                return Err(EngineError::Cancelled);
            }

            // One long-poll round; transport errors retry (the job keeps
            // running server-side), they never abort the watch.
            let snapshot = match crate::generation::mcp::get_job(
                &*self.http,
                url,
                mcp,
                job_id,
                MCP_POLL_WAIT_S,
                MCP_POLL_HTTP_TIMEOUT,
            )
            .await
            {
                Ok(s) => {
                    poll_failures = 0;
                    s
                }
                Err(e) => {
                    if is_unknown_mcp_job_error(&e) {
                        return Err(EngineError::Failure(format!(
                            "MCP job {job_id} no longer exists on WanGP (server restarted); resubmit the generation: {e}"
                        )));
                    }
                    poll_failures += 1;
                    if poll_failures >= MCP_POLL_MAX_FAILURES {
                        return Err(EngineError::Failure(format!(
                            "MCP endpoint unreachable after {poll_failures} consecutive get_job failures; job {job_id} may still be running on WanGP — check its queue/gallery: {e}"
                        )));
                    }
                    log::warn!(
                        "[Generation] MCP video task {} job {} poll transient error ({}/{}): {}",
                        input.task_id,
                        job_id,
                        poll_failures,
                        MCP_POLL_MAX_FAILURES,
                        e
                    );
                    if cancel_aware_sleep(cancel, POLL_TIMEOUT).await {
                        on_event("generation cancelled");
                        return Err(EngineError::Cancelled);
                    }
                    // Sleep finished normally (no cancel) — this is only a
                    // transient get_job error, so retry the SAME job. Never
                    // interpret `false` as cancellation: that inverted branch
                    // silently killed live jobs exactly 30 s after one blip.
                    continue;
                }
            };

            // Cancel while a round was in flight.
            if cancel.load(Ordering::Acquire) {
                self.request_mcp_cancel(url, mcp, job_id, &input.task_id)
                    .await;
                on_event("generation cancelled");
                return Err(EngineError::Cancelled);
            }

            // Terminal? A job error/interrupted is a real failure; otherwise
            // retrieve the artifact the job reported and finish.
            if crate::generation::mcp::job_terminal(&snapshot) {
                if let Some(failure) =
                    crate::generation::mcp::generate_failure_message(&snapshot)
                {
                    log::error!(
                        "[Generation] MCP video task {} job {} failed: {}",
                        input.task_id,
                        job_id,
                        failure
                    );
                    return Err(EngineError::Failure(failure));
                }

                return self
                    .materialize_mcp_video(
                        input,
                        spec,
                        mcp,
                        url,
                        &snapshot,
                        Some(job_id),
                        settings,
                        on_progress,
                        on_event,
                    )
                    .await;
            }

            // Live progress band (submit = 0.45 .. artifact = 0.9). A rising
            // fraction re-arms the watchdog; a stalled one counts toward it.
            let (fraction, label) = crate::generation::mcp::job_progress(&snapshot);
            if fraction > last_fraction {
                last_fraction = fraction;
                stall_rounds = 0;
                on_progress((0.45 + fraction * 0.45) as f32);
                if !label.is_empty() {
                    on_event(&format!("MCP job: {label}"));
                }
            } else {
                stall_rounds += 1;
                if stall_rounds == MCP_STALL_ROUNDS {
                    log::warn!(
                        "[Generation] MCP video task {} job {} no progress change for ~{}s; still watching (cancel to abort)",
                        input.task_id,
                        job_id,
                        stall_rounds * MCP_POLL_WAIT_S
                    );
                    on_event("MCP job stalled — no progress change; still watching (cancel to abort)");
                }
            }
        }
    }

    /// Materialize a finished MCP video job (its JSON-RPC result snapshot) into
    /// `media_root/<pipe>/<task>/video.mp4` + `output.json`, streaming progress
    /// to 0.9 then 1.0. Shared by the synchronous wait=true tail and the
    /// wait=false poll terminal so both write artifacts identically.
    /// `provider_task_id` is the job id (always `Some` on the poll path;
    /// optional on the sync path).
    async fn materialize_mcp_video(
        &self,
        input: &EngineInput,
        spec: &ModelSpecWire,
        mcp: &McpSpecWire,
        url: &str,
        snapshot: &Value,
        provider_task_id: Option<&str>,
        settings: &serde_json::Map<String, Value>,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<String, EngineError> {
        on_progress(0.9);
        let references = crate::generation::mcp::artifact_references(snapshot);
        if references.is_empty() {
            return Err(EngineError::Failure(format!(
                "MCP video job for model {} finished but reported no usable artifact reference (checked generated_files, result.gallery_items and result.artifacts)",
                spec.id
            )));
        }
        on_event("retrieving MCP artifact");
        let media_root = self.media_root_for(input);
        let local = match media_root {
            Some(root) => {
                let pipe_dir = input
                    .pipe_name
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(&input.pipe_id);
                let (_images, task_dir, _task_images) =
                    pipe_media_dirs(&root, pipe_dir, &input.task_id).map_err(EngineError::Failure)?;
                let dest = task_dir.join("video.mp4");
                let mut last_err: Option<String> = None;
                let mut retrieved = false;
                for reference in &references {
                    match crate::generation::mcp::retrieve_artifact(
                        &*self.http, url, mcp, reference, &dest, POLL_TIMEOUT,
                    )
                    .await
                    {
                        Ok(()) => {
                            retrieved = true;
                            break;
                        }
                        Err(e) => {
                            log::warn!(
                                "[Generation] MCP video task {} artifact handle '{}' failed: {}",
                                input.task_id, reference, e
                            );
                            last_err = Some(e);
                        }
                    }
                }
                if !retrieved {
                    return Err(EngineError::Failure(format!(
                        "MCP video job for model {} produced {} artifact reference(s) but none could be retrieved: {}",
                        spec.id,
                        references.len(),
                        last_err.unwrap_or_else(|| "unknown retrieval failure".into())
                    )));
                }
                if dest.is_file() {
                    generate_video_proxy(&dest).await;
                }
                let mut out = json!({
                    "videoPath": dest.to_string_lossy(),
                    "videoUrl": null,
                    "model": spec.id,
                    "seed": input.seed,
                    "params": settings,
                    "status": "done",
                });
                if let Some(id) = provider_task_id {
                    out["providerTaskId"] = json!(id);
                }
                write_json(&task_dir.join("output.json"), &out).map_err(EngineError::Failure)?;
                dest.to_string_lossy().into_owned()
            }
            None => {
                return Err(EngineError::Failure(
                    "no media root configured; MCP video artifact cannot be stored".into(),
                ));
            }
        };

        on_progress(1.0);
        on_event("complete");
        log::info!(
            "[Generation] MCP video task {} ok ({})",
            input.task_id,
            local
        );
        Ok(local)
    }
}

// ── Tier-A configurable video adapter (expanded provider system) ───────────
//
// Generic create→poll→artifact interpreter driven by the merged
// VideoAdapterSpecWire DATA (catalog). Reuses the Agnes runtime machinery:
// cancel-aware sleeps, 429/503 steady ladder, transport-failure tolerance,
// monotonic progress bands, redacted request.log, media tree + output.json
// (+ download_failed marker / L3 backfill). The Agnes path above is
// untouched (owner scope S3). Uniques that need logic beyond flat config
// (ComfyUI workflow graphs, Kling legacy JWT) stay Tier-B code shapers.

impl ProviderEngine {
    async fn run_video_adapter(
        &self,
        input: &EngineInput,
        spec: &ModelSpecWire,
        slot: &ProviderSlot,
        cancel: &AtomicBool,
        on_progress: &(dyn Fn(f32) + Sync),
        on_event: &(dyn Fn(&str) + Sync),
    ) -> Result<String, EngineError> {
        let adapter = spec.adapter.as_ref().ok_or_else(|| {
            EngineError::Failure(format!(
                "model {} declares video-adapter but carries no adapter config — re-resolve the spec from the catalog",
                spec.id
            ))
        })?;
        if adapter.create.endpoint.is_empty()
            || adapter.poll.endpoint.is_empty()
            || adapter.response.job_id_path.is_empty()
            || adapter.response.status_path.is_empty()
        {
            return Err(EngineError::Failure(format!(
                "adapter config for {} is incomplete (create/poll endpoints + response jobId/status paths required)",
                spec.id
            )));
        }
        let stage = input.stage.clone().unwrap_or_default();
        let ctx = self.stage_context(input, &stage, spec)?;
        let params = video_adapter::resolve_params(spec, &ctx);
        let mut payload =
            video_adapter::resolve_payload(&adapter.payload, &params).map_err(EngineError::Failure)?;

        let auth = RequestAuth::from_spec(spec, slot.api_key.trim());
        let base = slot.base_url.trim().trim_end_matches('/');

        // Media contract: 'url-only' routes reject local media BEFORE the
        // create (never burn a render); 'url-or-data' (default) inlines local
        // files as data: URIs (the existing ≤32MB path), then fails fast on
        // anything still non-fetchable; 'upload' (ComfyUI-class local
        // engines) multipart-POSTs each local file to the engine's upload
        // route first, then swaps every payload reference for the
        // engine-side name. Media-hint keys only — prompts are untouched.
        // Upload contract unverified-live until a local engine is probed.
        let media_input = adapter
            .media
            .as_ref()
            .map(|m| m.input.as_str())
            .unwrap_or("url-or-data");
        if media_input == "url-only" {
            if let Some(field) = local_media_leaf(&payload) {
                return Err(EngineError::Failure(format!(
                    "model {} accepts remote media URLs only — '{field}' is a local file; use a URL reference",
                    spec.id
                )));
            }
        } else if media_input == "upload" {
            let upload = adapter
                .media
                .as_ref()
                .and_then(|m| m.upload.clone())
                .ok_or_else(|| {
                    EngineError::Failure(format!(
                        "model {} uses upload media mode but has no media.upload descriptor (endpoint + field + namePath)",
                        spec.id
                    ))
                })?;
            for path in collect_local_media_refs(&payload) {
                let filename = std::path::Path::new(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|f| !f.is_empty())
                    .unwrap_or_else(|| "media".to_string());
                let bytes = std::fs::read(&path).map_err(|e| {
                    EngineError::Failure(format!(
                        "cannot read media file for upload ({path}): {e}"
                    ))
                })?;
                if bytes.is_empty() || bytes.len() as u64 > MEDIA_FILE_MAX_BYTES {
                    return Err(EngineError::Failure(format!(
                        "media file '{path}' is missing, empty, or exceeds the 32 MB upload cap"
                    )));
                }
                let ep = upload.endpoint.trim();
                let upload_url = if ep.starts_with("http") {
                    ep.to_string()
                } else {
                    format!("{base}{}", if ep.starts_with('/') { ep.to_string() } else { format!("/{ep}") })
                };
                let (status, body) = self
                    .http
                    .upload_auth(&upload_url, &upload.field, &filename, &bytes, &auth, POLL_TIMEOUT)
                    .await
                    .map_err(|e| {
                        EngineError::Failure(format!(
                            "media upload for '{path}' failed (engine {upload_url}): {e}"
                        ))
                    })?;
                let engine_ref = body
                    .get(upload.name_path.as_str())
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if status != 200 || engine_ref.is_empty() {
                    let snippet = if body.is_null() {
                        "{}".to_string()
                    } else {
                        serde_json::to_string(&body).unwrap_or_default().chars().take(300).collect()
                    };
                    return Err(EngineError::Failure(format!(
                        "media upload returned {status} for '{path}' (engine {upload_url}); response {snippet}"
                    )));
                }
                replace_local_media_refs(&mut payload, &path, &engine_ref);
            }
        } else {
            inline_local_media_generic(&mut payload);
            if let Some(field) = local_media_leaf(&payload) {
                return Err(EngineError::Failure(format!(
                    "video media '{field}' is not fetchable by the provider (missing/oversized local file) — re-run the image stage or use a URL reference"
                )));
            }
        }

        let secrets: Vec<String> = if slot.api_key.trim().is_empty() {
            Vec::new()
        } else {
            vec![slot.api_key.trim().to_string()]
        };
        let secrets_refs: Vec<&str> = secrets.iter().map(|s| s.as_str()).collect();
        let model = spec.id.clone();
        let join = |path: String| -> String {
            if path.starts_with("http") {
                path
            } else {
                format!("{base}{path}")
            }
        };

        // 1) Create the job (429 → fixed 30 s / 503 → steady ladder,
        //    cancel-aware).
        let create_url = join(video_adapter::substitute(&adapter.create.endpoint, "", &model, ""));
        let mut last_pub = 0.45f32;
        on_progress(last_pub);
        on_event("creating video job");
        let mut backoff_idx = 0usize;
        let (create_status, create_body) = loop {
            if cancel.load(Ordering::Acquire) {
                return Err(EngineError::Cancelled);
            }
            let (st, body) = self
                .http
                .request_auth("POST", &create_url, Some(&payload), &auth, IMAGE_TIMEOUT)
                .await
                .map_err(|e| EngineError::Failure(format!("video create transport: {e}")))?;
            if st != 429 && st != 503 {
                break (st, body);
            }
            // 429 → fixed 30 s (owner rule 2026-11-22: 10 rpm model); 503
            // walks the steady ladder.
            let delay = if st == 429 {
                RATE_LIMIT_BACKOFF_SECS
            } else {
                self
                    .backoff_secs
                    .get(backoff_idx.min(self.backoff_secs.len() - 1))
                    .copied()
                    .unwrap_or(15)
            };
            backoff_idx += 1;
            last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
            on_progress(last_pub);
            on_event(&format!(
                "{} — retry in {delay} s",
                if st == 429 { "rate-limited (429)" } else { "unavailable (503)" }
            ));
            self.log_entry(input, &secrets_refs, &json!({
                "stage": "video-create-transient", "http": st, "backoff": delay,
                "request": { "method": "POST", "url": create_url, "headers": auth.log_headers(), "body": payload.clone() },
                "resp": body.clone(),
            })).await;
            if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                return Err(EngineError::Cancelled);
            }
        };
        self.log_entry(input, &secrets_refs, &json!({
            "stage": "video-create",
            "request": { "method": "POST", "url": create_url, "headers": auth.log_headers(), "body": payload.clone() },
            "status": create_status, "resp": create_body.clone(),
        })).await;
        if create_status >= 400 {
            return Err(EngineError::Failure(format!(
                "video create HTTP {create_status} ({}): {}",
                spec.id,
                create_body.get("error").cloned().unwrap_or(create_body.clone())
            )));
        }
        if let Some(env) = &adapter.response.envelope {
            if let Some(e) = video_adapter::envelope_error(&create_body, env) {
                return Err(EngineError::Failure(format!("video create ({}): {e}", spec.id)));
            }
        }
        let job_id = video_adapter::path_string(&create_body, &adapter.response.job_id_path)
            .ok_or_else(|| {
                EngineError::Failure(format!(
                    "video create response missing job id at '{}' (body: {})",
                    adapter.response.job_id_path, create_body
                ))
            })?;
        last_pub = last_pub.max(0.50);
        on_progress(last_pub);
        on_event("job created — rendering");
        log::info!(
            "[Generation] adapter video task {} job created ({})",
            input.task_id, job_id
        );

        // 2) Poll until terminal. Canonical states come from the statusMap;
        // THROTTLED rides the backoff band (Runway: queued behind rate limit,
        // NOT an error). Unknown statuses = running + logged (defensive).
        let interval = adapter
            .poll
            .interval_secs
            .map(Duration::from_secs)
            .unwrap_or(self.poll_interval);
        let mut backoff_idx = 0usize;
        let mut clean_polls = 0usize;
        let mut transport_failures = 0usize;
        const MAX_TRANSPORT_FAILURES: usize = 3;
        let final_body = loop {
            if cancel.load(Ordering::Acquire) {
                self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth).await;
                return Err(EngineError::Cancelled);
            }
            if cancel_aware_sleep(cancel, interval).await {
                self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth).await;
                return Err(EngineError::Cancelled);
            }
            let poll_url = join(video_adapter::substitute(&adapter.poll.endpoint, &job_id, &model, ""));
            match self.http.request_auth("GET", &poll_url, None, &auth, POLL_TIMEOUT).await {
                Ok((st, body)) if st == 429 || st == 503 => {
                    transport_failures = 0;
                    // 429 → fixed 30 s (owner rule 2026-11-22: 10 rpm model);
                    // 503 walks the steady ladder.
                    let delay = if st == 429 {
                        RATE_LIMIT_BACKOFF_SECS
                    } else {
                        self
                            .backoff_secs
                            .get(backoff_idx.min(self.backoff_secs.len() - 1))
                            .copied()
                            .unwrap_or(15)
                    };
                    backoff_idx += 1;
                    clean_polls = 0;
                    last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
                    on_progress(last_pub);
                    on_event(&format!(
                        "{} — retry in {delay} s",
                        if st == 429 { "rate-limited" } else { "poll unavailable" }
                    ));
                    self.log_entry(input, &secrets_refs, &json!({
                        "stage": "video-poll-transient", "http": st, "backoff": delay,
                        "request": { "method": "GET", "url": poll_url, "headers": auth.log_headers() },
                        "resp": body.clone(),
                    })).await;
                    if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                        self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth).await;
                        return Err(EngineError::Cancelled);
                    }
                    continue;
                }
                Ok((st, body)) if st >= 400 => {
                    return Err(EngineError::Failure(format!(
                        "video poll HTTP {st} ({}): {}",
                        spec.id, body
                    )));
                }
                Ok((_st, body)) => {
                    if let Some(env) = &adapter.response.envelope {
                        if let Some(e) = video_adapter::envelope_error(&body, env) {
                            return Err(EngineError::Failure(format!(
                                "video job {job_id} ({}): {e}",
                                spec.id
                            )));
                        }
                    }
                    let raw = video_adapter::path_string(&body, &adapter.response.status_path)
                        .unwrap_or_else(|| "unknown".into());
                    match video_adapter::job_state(&raw, &adapter.response.status_map) {
                        video_adapter::JobState::Failed => {
                            let msg = adapter
                                .response
                                .error_path
                                .as_deref()
                                .and_then(|p| video_adapter::path_string(&body, p))
                                .unwrap_or_else(|| body.to_string());
                            return Err(EngineError::Failure(format!(
                                "video job {job_id} failed ({}): {msg}",
                                spec.id
                            )));
                        }
                        video_adapter::JobState::Cancelled => {
                            return Err(EngineError::Cancelled);
                        }
                        video_adapter::JobState::Succeeded => break body,
                        video_adapter::JobState::Throttled => {
                            let delay = self
                                .backoff_secs
                                .get(backoff_idx.min(self.backoff_secs.len() - 1))
                                .copied()
                                .unwrap_or(15);
                            backoff_idx += 1;
                            clean_polls = 0;
                            last_pub = last_pub.max((0.50 + 0.01 * (backoff_idx as f32)).min(0.53));
                            on_progress(last_pub);
                            on_event(&format!("throttled — retry in {delay} s"));
                            self.log_entry(input, &secrets_refs, &json!({
                                "stage": "video-poll-throttled", "backoff": delay,
                                "request": { "method": "GET", "url": poll_url, "headers": auth.log_headers() },
                                "resp": body.clone(),
                            })).await;
                            if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                                self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth).await;
                                return Err(EngineError::Cancelled);
                            }
                            continue;
                        }
                        _ => {
                            // Pending / Running / Unknown — clean poll.
                            transport_failures = 0;
                            clean_polls += 1;
                            if clean_polls >= 3 {
                                backoff_idx = 0;
                                clean_polls = 0;
                            }
                            let mut showed = false;
                            if let Some(pp) = &adapter.response.progress_path {
                                if let Some(pv) = video_adapter::path_f64(&body, pp) {
                                    let scale = adapter.response.progress_scale.unwrap_or(100.0);
                                    let frac = (pv / scale).clamp(0.0, 1.0) as f32;
                                    last_pub = last_pub.max((0.54 + 0.36 * frac).min(0.9));
                                    on_progress(last_pub);
                                    on_event(&format!("rendering {}%", (frac * 100.0) as u32));
                                    showed = true;
                                }
                            }
                            if !showed {
                                if let Some(qp) = &adapter.response.queue_position_path {
                                    if let Some(q) = video_adapter::path_f64(&body, qp) {
                                        on_event(&format!("queue position {}", q as u32));
                                        showed = true;
                                    }
                                }
                            }
                            if !showed {
                                on_event("rendering — in progress");
                            }
                            self.log_entry(input, &secrets_refs, &json!({
                                "stage": "video-poll", "status": raw,
                                "request": { "method": "GET", "url": poll_url, "headers": auth.log_headers() },
                                "resp": body.clone(),
                            })).await;
                        }
                    }
                }
                Err(e) => {
                    transport_failures += 1;
                    let delay = self
                        .backoff_secs
                        .get(transport_failures - 1)
                        .copied()
                        .unwrap_or(15);
                    self.log_entry(input, &secrets_refs, &json!({
                        "stage": "video-poll-transport-error", "error": e.clone(),
                        "attempt": transport_failures, "backoff": delay,
                        "request": { "method": "GET", "url": poll_url, "headers": auth.log_headers() },
                    })).await;
                    if transport_failures >= MAX_TRANSPORT_FAILURES {
                        return Err(EngineError::Failure(format!(
                            "video poll transport failed {MAX_TRANSPORT_FAILURES}x in a row: {e}"
                        )));
                    }
                    on_event(&format!("poll connection error — retry in {delay} s"));
                    if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                        self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth).await;
                        return Err(EngineError::Cancelled);
                    }
                    continue;
                }
            }
        };

        // 3) Two-stage result (fal): COMPLETED INCLUDES failed/cancelled jobs
        // — the result fetch decides success and carries the artifact.
        let mut artifact_body = final_body.clone();
        if let Some(tpl) = &adapter.poll.result_endpoint {
            let result_url = join(video_adapter::substitute(tpl, &job_id, &model, ""));
            let (st, body) = self
                .http
                .request_auth("GET", &result_url, None, &auth, POLL_TIMEOUT)
                .await
                .map_err(|e| EngineError::Failure(format!("video result transport: {e}")))?;
            self.log_entry(input, &secrets_refs, &json!({
                "stage": "video-result",
                "request": { "method": "GET", "url": result_url, "headers": auth.log_headers() },
                "status": st, "resp": body.clone(),
            })).await;
            if st >= 400 {
                return Err(EngineError::Failure(format!(
                    "video result HTTP {st} ({}): {}",
                    spec.id, body
                )));
            }
            if let Some(env) = &adapter.response.envelope {
                if let Some(e) = video_adapter::envelope_error(&body, env) {
                    return Err(EngineError::Failure(format!(
                        "video job {job_id} ({}): {e}",
                        spec.id
                    )));
                }
            }
            if let Some(ep) = &adapter.response.error_path {
                if let Some(e) = video_adapter::path_string(&body, ep) {
                    return Err(EngineError::Failure(format!(
                        "video job {job_id} failed ({}): {e}",
                        spec.id
                    )));
                }
            }
            artifact_body = body;
        }

        // 4) Artifact resolution (url / retrieve / content modes).
        last_pub = last_pub.max(0.9);
        on_progress(last_pub);
        on_event("downloading video");
        let cost = video_adapter::cost_snapshot(&final_body, adapter)
            .or_else(|| video_adapter::cost_snapshot(&artifact_body, adapter));
        let art = &adapter.response.artifact;
        let video_url: Option<String> = match art.mode.as_str() {
            "url" => {
                let p = art.path.as_deref().ok_or_else(|| {
                    EngineError::Failure(format!(
                        "adapter artifact mode 'url' needs a path (model {})",
                        spec.id
                    ))
                })?;
                Some(video_adapter::artifact_url(&artifact_body, p).ok_or_else(|| {
                    EngineError::Failure(format!(
                        "video job {job_id} completed but no artifact URL at '{p}' (body: {})",
                        artifact_body
                    ))
                })?)
            }
            "retrieve" => {
                let fid_path = art.file_id_path.as_deref().ok_or_else(|| {
                    EngineError::Failure(format!(
                        "adapter artifact mode 'retrieve' needs fileIdPath (model {})",
                        spec.id
                    ))
                })?;
                let file_id = video_adapter::path_string(&final_body, fid_path).ok_or_else(|| {
                    EngineError::Failure(format!(
                        "video job {job_id} succeeded but no file id at '{fid_path}' (body: {})",
                        final_body
                    ))
                })?;
                let tpl = art.endpoint.as_deref().ok_or_else(|| {
                    EngineError::Failure(format!(
                        "adapter artifact mode 'retrieve' needs an endpoint (model {})",
                        spec.id
                    ))
                })?;
                let retrieve_url = join(video_adapter::substitute(tpl, &job_id, &model, &file_id));
                let (st, body) = self
                    .http
                    .request_auth("GET", &retrieve_url, None, &auth, POLL_TIMEOUT)
                    .await
                    .map_err(|e| EngineError::Failure(format!("video retrieve transport: {e}")))?;
                self.log_entry(input, &secrets_refs, &json!({
                    "stage": "video-retrieve",
                    "request": { "method": "GET", "url": retrieve_url, "headers": auth.log_headers() },
                    "status": st, "resp": body.clone(),
                })).await;
                if st >= 400 {
                    return Err(EngineError::Failure(format!(
                        "video retrieve HTTP {st} ({}): {}",
                        spec.id, body
                    )));
                }
                if let Some(env) = &adapter.response.envelope {
                    if let Some(e) = video_adapter::envelope_error(&body, env) {
                        return Err(EngineError::Failure(format!(
                            "video retrieve ({}): {e}",
                            spec.id
                        )));
                    }
                }
                let ap = art.artifact_path.as_deref().ok_or_else(|| {
                    EngineError::Failure(format!(
                        "adapter artifact mode 'retrieve' needs artifactPath (model {})",
                        spec.id
                    ))
                })?;
                Some(video_adapter::artifact_url(&body, ap).ok_or_else(|| {
                    EngineError::Failure(format!(
                        "retrieve response carries no download URL at '{ap}' (body: {})",
                        body
                    ))
                })?)
            }
            // content: the endpoint itself streams the bytes (reserved for
            // Sora-shaped / local-view artifacts; no URL in the body).
            "content" => None,
            other => {
                return Err(EngineError::Failure(format!(
                    "unknown adapter artifact mode '{other}' (model {})",
                    spec.id
                )));
            }
        };

        // 5) Media tree + download + output.json (with the cost block) —
        // mirrors the Agnes tail: bounded gate-flap retry, download_failed
        // marker + remote degrade, 240p proxy.
        let media = self.media_root_for(input);
        let local = match &media {
            Some(root) => {
                let pipe_dir = input
                    .pipe_name
                    .as_deref()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(&input.pipe_id);
                let (_images_dir, task_dir, _task_images_dir) =
                    pipe_media_dirs(root, pipe_dir, &input.task_id).map_err(EngineError::Failure)?;
                let dest = task_dir.join("video.mp4");
                const ADAPTER_DOWNLOAD_ATTEMPTS: usize = 4;
                let mut dl_err: Option<String> = None;
                for attempt in 1..=ADAPTER_DOWNLOAD_ATTEMPTS {
                    let res = match (&video_url, art.mode.as_str()) {
                        (Some(u), _) => self.http.download_auth(u, &dest, &auth).await,
                        (None, "content") => {
                            let tpl = art.endpoint.as_deref().ok_or_else(|| {
                                EngineError::Failure(
                                    "content artifact mode needs an endpoint".into(),
                                )
                            })?;
                            let base_content =
                                join(video_adapter::substitute(tpl, &job_id, &model, ""));
                            // Dynamic-filename content route (ComfyUI /view):
                            // resolve the terminal body's filename value (a bare
                            // string or a {filename, subfolder?, type?} object
                            // under the self-keyed history outputs map) and build
                            // the fully-qualified view URL. Absent filenamePath
                            // = the legacy static content endpoint (Sora-shaped).
                            let content_url = match art.filename_path.as_deref() {
                                Some(fp) => {
                                    let val =
                                        video_adapter::read_path(&artifact_body, fp)
                                        .ok_or_else(|| {
                                            EngineError::Failure(format!(
                                                "content artifact filename not found at '{fp}' (body: {artifact_body})"
                                            ))
                                        })?;
                                    video_adapter::content_view_url(&base_content, val)
                                        .map_err(EngineError::Failure)?
                                }
                                None => base_content,
                            };
                            self.http.download_auth(&content_url, &dest, &auth).await
                        }
                        _ => Err("no artifact source".into()),
                    };
                    match res {
                        Ok(()) => {
                            dl_err = None;
                            break;
                        }
                        Err(e) => {
                            dl_err = Some(e.clone());
                            if attempt < ADAPTER_DOWNLOAD_ATTEMPTS {
                                let delay = self.backoff_secs.get(2).copied().unwrap_or(15);
                                on_event(&format!(
                                    "final video download gated — retrying in {delay} s"
                                ));
                                if cancel_aware_sleep(cancel, Duration::from_secs(delay)).await {
                                    self.fire_remote_cancel(adapter, &join, &job_id, &model, &auth)
                                        .await;
                                    return Err(EngineError::Cancelled);
                                }
                            }
                        }
                    }
                }
                match dl_err {
                    None => {
                        self.log_entry(input, &secrets_refs, &json!({
                            "stage": "video-download",
                            "url": video_url.clone().unwrap_or_else(|| "<content endpoint>".into()),
                            "dest": dest.to_string_lossy(), "bytes": true,
                        })).await;
                        if dest.is_file() {
                            generate_video_proxy(&dest).await;
                        }
                        let mut out = json!({
                            "videoPath": dest.to_string_lossy(),
                            "videoUrl": video_url,
                            "model": spec.id,
                            "seed": input.seed,
                            "params": payload,
                            "status": "done",
                            "providerTaskId": job_id,
                        });
                        if let Some(c) = &cost {
                            out["cost"] = c.clone();
                        }
                        write_json(&task_dir.join("output.json"), &out).map_err(EngineError::Failure)?;
                        dest.to_string_lossy().into_owned()
                    }
                    Some(e) => {
                        self.log_entry(input, &secrets_refs, &json!({
                            "stage": "video-download-failed", "error": e.clone(),
                        })).await;
                        // content mode has no remote fallback — a failed byte
                        // fetch is a real failure, not a degrade.
                        let Some(u) = video_url.clone() else {
                            return Err(EngineError::Failure(format!(
                                "video artifact download failed: {e}"
                            )));
                        };
                        log::warn!(
                            "[Generation] adapter video task {} download failed after {ADAPTER_DOWNLOAD_ATTEMPTS} attempts: {e} — download_failed marker, degrade to remote URL",
                            input.task_id
                        );
                        let out = json!({
                            "videoPath": dest.to_string_lossy(),
                            "videoUrl": u,
                            "model": spec.id,
                            "seed": input.seed,
                            "params": payload,
                            "status": "download_failed",
                            "downloadFailed": true,
                            "providerTaskId": job_id,
                            "downloadError": e,
                            "cost": cost,
                        });
                        if let Err(w) = write_json(&task_dir.join("output.json"), &out) {
                            log::warn!(
                                "[Generation] adapter video task {} marker write failed: {w}",
                                input.task_id
                            );
                        }
                        u
                    }
                }
            }
            None => video_url.clone().ok_or_else(|| {
                EngineError::Failure(
                    "no media root configured and no remote artifact URL".into(),
                )
            })?,
        };
        on_progress(1.0);
        on_event("complete");
        log::info!(
            "[Generation] adapter video task {} ok ({})",
            input.task_id, local
        );
        Ok(local)
    }

    /// Best-effort remote cancel (Runway DELETE /v1/tasks/{id}, fal PUT
    /// …/cancel, Replicate POST …/cancel): stops provider-side billing on an
    /// abandoned render. Fires once on user cancel; the outcome is logged,
    /// never blocks the cancel itself.
    async fn fire_remote_cancel(
        &self,
        adapter: &crate::generation::specs::VideoAdapterSpecWire,
        join: &impl Fn(String) -> String,
        job_id: &str,
        model: &str,
        auth: &RequestAuth,
    ) {
        let Some(c) = &adapter.cancel else {
            return;
        };
        let url = join(video_adapter::substitute(&c.endpoint, job_id, model, ""));
        let method = if c.method.is_empty() { "DELETE" } else { c.method.as_str() };
        match self
            .http
            .request_auth(method, &url, None, auth, Duration::from_secs(10))
            .await
        {
            Ok((st, _)) => {
                log::info!("[Generation] remote cancel {method} {url} -> {st}");
            }
            Err(e) => {
                log::warn!("[Generation] remote cancel {method} {url} failed: {e} (best-effort)");
            }
        }
    }
}

// ── Production HTTP transport (reqwest) ─────────────────────────────────────

struct ReqwestClient {
    client: reqwest::Client,
}

impl ReqwestClient {
    fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
        }
    }
}

#[async_trait::async_trait]
impl HttpClient for ReqwestClient {
    async fn post(
        &self,
        url: &str,
        body: &serde_json::Value,
        api_key: &str,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String> {
        let key = api_key.trim();
        let mut req = self.client.post(url).json(body).timeout(timeout);
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        Ok((status, body))
    }

    async fn get(
        &self,
        url: &str,
        api_key: &str,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String> {
        let key = api_key.trim();
        let mut req = self.client.get(url).timeout(timeout);
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        Ok((status, body))
    }

    async fn download(
        &self,
        url: &str,
        dest: &std::path::Path,
        api_key: &str,
    ) -> Result<(), String> {
        let client = self.client.clone();
        let url_owned = url.to_string();
        // Plain GET first (public / pre-signed artifact), then a Bearer-
        // authorized GET on 401/403 — the Agnes video output bucket gates
        // the finished clip behind the provider API key.
        fetch_artifact_to(dest, url, move || {
            let client = client.clone();
            let url = url_owned.clone();
            let key = api_key.trim().to_string();
            async move {
                let resp = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| format!("transport: {e}"))?;
                let status = resp.status().as_u16();
                if matches!(status, 401 | 403) && !key.is_empty() {
                    let resp = client
                        .get(&url)
                        .bearer_auth(&key)
                        .send()
                        .await
                        .map_err(|e| format!("transport: {e}"))?;
                    let authed_status = resp.status().as_u16();
                    log::info!(
                        "[Artifact] plain GET {url} -> {status}, Bearer retry -> {authed_status}"
                    );
                    return Ok((authed_status, response_body_stream(resp)));
                }
                Ok((status, response_body_stream(resp)))
            }
        })
        .await
    }

    async fn request_auth(
        &self,
        method: &str,
        url: &str,
        body: Option<&serde_json::Value>,
        auth: &RequestAuth,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String> {
        let m = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let url = auth.url_with_query_key(url);
        let mut req = self.client.request(m, &url).timeout(timeout);
        if let Some(b) = body {
            req = req.json(b);
        }
        req = auth.apply_headers(req);
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        Ok((status, body))
    }

    async fn download_auth(
        &self,
        url: &str,
        dest: &std::path::Path,
        auth: &RequestAuth,
    ) -> Result<(), String> {
        // Plain GET first (pre-signed artifact), then the scheme's authorized
        // GET on 401/403 — Replicate output URLs are auth-gated; fal/Runway/
        // Luma/Kling/MiniMax URLs are pre-signed (plain-first is correct).
        let client = self.client.clone();
        let url_owned = url.to_string();
        let auth = auth.clone();
        fetch_artifact_to(dest, url, move || {
            let client = client.clone();
            let url = url_owned.clone();
            let auth = auth.clone();
            async move {
                let resp = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| format!("transport: {e}"))?;
                let status = resp.status().as_u16();
                if matches!(status, 401 | 403) && !auth.key.is_empty() {
                    let req = auth.apply_headers(client.get(&url));
                    let resp = req.send().await.map_err(|e| format!("transport: {e}"))?;
                    let authed_status = resp.status().as_u16();
                    log::info!(
                        "[Artifact] plain GET {url} -> {status}, {} retry -> {authed_status}",
                        auth.scheme
                    );
                    return Ok((authed_status, response_body_stream(resp)));
                }
                Ok((status, response_body_stream(resp)))
            }
        })
        .await
    }

    async fn upload_auth(
        &self,
        url: &str,
        form_field: &str,
        filename: &str,
        bytes: &[u8],
        auth: &RequestAuth,
        timeout: Duration,
    ) -> Result<(u16, serde_json::Value), String> {
        // Multipart part with the engine's form field + original filename
        // (ComfyUI /upload/image stores under the filename graph nodes take;
        // reqwest infers the part's MIME from the extension).
        let part = reqwest::multipart::Part::bytes(bytes.to_vec()).file_name(filename.to_string());
        let form = reqwest::multipart::Form::new().part(form_field.to_string(), part);
        let url = auth.url_with_query_key(url);
        let mut req = self.client.post(&url).multipart(form).timeout(timeout);
        req = auth.apply_headers(req);
        let resp = req.send().await.map_err(|e| format!("transport: {e}"))?;
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap_or(serde_json::Value::Null);
        Ok((status, body))
    }
}

// ── Hardened artifact download ──────────────────────────────────────────────
//
// Provider artifact CDNs (Agnes et al.) routinely drop a body mid-transfer:
// the connection resets after the 200 + headers, which surfaces as
// "error decoding response body" from `Response::bytes()`. Retrying the whole
// GET is the only remedy, so the fetch is bounded-retried, streamed to a
// task-scoped `.part` file under a size cap, verified, then atomically
// renamed into place. A failed attempt never leaves a partial or a stale
// artifact behind.

/// Bounded attempts for one artifact fetch (1 initial + 2 retries).
const ARTIFACT_FETCH_ATTEMPTS: u32 = 3;
/// Backoff between artifact attempts. Short: the CDN is usually still
/// propagating the object, not rate-limiting us.
const ARTIFACT_RETRY_BACKOFF: Duration = Duration::from_millis(400);
/// Upper bound on a decoded image artifact. A generated frame is ~1 MB; 64 MB
/// leaves headroom for lossless stills while bounding a hostile/looping body.
const ARTIFACT_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Leading bytes of every PNG (ISO/IEC 15948 signature).
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Failure classes for a streaming write. Only `Transient` is worth a retry;
/// an over-limit body or a non-PNG payload will fail identically every time.
enum ArtifactWriteError {
    Transient(String),
    Fatal(String),
}

/// Wrap a reqwest response body as a byte-chunk stream. `reqwest::Response`
/// only exposes incremental reads through `&mut self`, so the response is
/// threaded as unfold state.
fn response_body_stream(
    resp: reqwest::Response,
) -> impl futures::Stream<Item = Result<Vec<u8>, String>> + Send + Unpin {
    let stream = futures::stream::unfold(Some(resp), |state| async move {
        let mut resp = state?;
        match resp.chunk().await {
            Ok(Some(bytes)) => Some((Ok(bytes.to_vec()), Some(resp))),
            Ok(None) => None,
            Err(e) => Some((Err(format!("body read: {e}")), None)),
        }
    });
    // Boxed so the retry loop can be generic over the stream type (tests
    // substitute a scripted stream) instead of over reqwest's concrete type.
    Box::pin(stream)
}

/// Task-scoped temp path for `dest`: `<name>.part` beside the final file, so
/// the closing rename stays on one filesystem and is therefore atomic.
fn artifact_part_path(dest: &std::path::Path) -> std::path::PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    dest.with_file_name(name)
}

/// Stream a response body into `dest.part`, enforce the size cap, verify
/// non-empty + PNG signature, fsync, then atomically rename onto `dest`.
///
/// On any error the temp file is removed, so a failed attempt cannot leave a
/// truncated file that a later stage would treat as a finished artifact.
async fn write_artifact_atomic<S>(
    dest: &std::path::Path,
    body: S,
) -> Result<u64, ArtifactWriteError>
where
    S: futures::Stream<Item = Result<Vec<u8>, String>> + Unpin,
{
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt as _;

    let part = artifact_part_path(dest);
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| ArtifactWriteError::Fatal(format!("create {}: {e}", parent.display())))?;
    }
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| ArtifactWriteError::Fatal(format!("create {}: {e}", part.display())))?;

    let mut written: u64 = 0;
    let mut head: Vec<u8> = Vec::with_capacity(PNG_SIGNATURE.len());
    let mut body = body;
    let write_result: Result<(), ArtifactWriteError> = async {
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(ArtifactWriteError::Transient)?;

            written += chunk.len() as u64;
            if written > ARTIFACT_MAX_BYTES {
                return Err(ArtifactWriteError::Fatal(format!(
                    "artifact exceeds {} byte limit",
                    ARTIFACT_MAX_BYTES
                )));
            }
            if head.len() < PNG_SIGNATURE.len() {
                let take = PNG_SIGNATURE.len() - head.len();
                head.extend(chunk.iter().copied().take(take));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| ArtifactWriteError::Fatal(format!("write {}: {e}", part.display())))?;
        }
        Ok(())
    }
    .await;

    if let Err(e) = write_result {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }
    if written == 0 {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(ArtifactWriteError::Fatal("artifact body is empty".into()));
    }
    // A `.png` destination must actually hold a PNG: a 200 + HTML error page
    // or an empty S3 key is the classic silent-corruption case.
    if dest
        .extension()
        .map(|e| e.eq_ignore_ascii_case("png"))
        .unwrap_or(false)
        && head != PNG_SIGNATURE
    {
        drop(file);
        let _ = tokio::fs::remove_file(&part).await;
        return Err(ArtifactWriteError::Fatal(format!(
            "artifact is not a PNG (leading bytes {:02x?})",
            head
        )));
    }
    file.sync_all()
        .await
        .map_err(|e| ArtifactWriteError::Fatal(format!("fsync {}: {e}", part.display())))?;
    drop(file);
    tokio::fs::rename(&part, dest).await.map_err(|e| {
        let _ = std::fs::remove_file(&part);
        ArtifactWriteError::Fatal(format!("rename to {}: {e}", dest.display()))
    })?;
    Ok(written)
}

/// Whether a failing status is worth another attempt. 4xx (except the two
/// explicitly transient ones) means the object is missing or forbidden —
/// retrying only burns time and hammers the CDN.
fn status_is_retryable(status: u16) -> bool {
    status >= 500 || status == 408 || status == 429
}

/// Bounded-retry artifact fetch: GET, stream to `.part`, verify, rename.
async fn fetch_artifact_to<S, A, Fut>(
    dest: &std::path::Path,
    url: &str,
    mut attempt: A,
) -> Result<(), String>
where
    S: futures::Stream<Item = Result<Vec<u8>, String>> + Unpin,
    A: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(u16, S), String>>,
{
    use futures::StreamExt;
    let mut last = String::new();

    for n in 1..=ARTIFACT_FETCH_ATTEMPTS {
        if n > 1 {
            tokio::time::sleep(ARTIFACT_RETRY_BACKOFF * n).await;
        }
        let (status, body) = match attempt().await {
            Ok(v) => v,
            Err(e) => {
                last = format!("GET {url} attempt {n}: {e}");
                log::warn!("[Generation] artifact fetch {url} attempt {n} failed: {e}");
                continue;
            }
        };

        if !(200..300).contains(&status) {
            // Read a bounded preview off the error body so the task log shows
            // what the CDN actually said.
            let mut preview = String::new();
            let mut body = body;
            while let Some(chunk) = body.next().await {
                match chunk {
                    Ok(b) if preview.chars().count() < 500 => {
                        preview.push_str(&String::from_utf8_lossy(&b))
                    }
                    Ok(_) => break,
                    Err(e) => {
                        preview.push_str(&format!("<{e}>"));
                        break;
                    }
                }
            }
            let preview: String = preview.chars().take(500).collect();
            last = format!("GET {url} HTTP {status}: {preview}");
            if !status_is_retryable(status) {
                // Non-transient 4xx: report now rather than retrying.
                return Err(last);
            }
            log::warn!("[Generation] artifact fetch {url} attempt {n}: HTTP {status}");
            continue;
        }

        match write_artifact_atomic(dest, body).await {
            Ok(n_bytes) => {
                log::info!(
                    "[Generation] artifact {} -> {} ({} bytes, attempt {n})",
                    url,
                    dest.display(),
                    n_bytes
                );
                return Ok(());
            }
            Err(ArtifactWriteError::Fatal(m)) => {
                // The temp file is already gone; nothing else will change the
                // verdict (bad signature, over limit, disk error).
                return Err(format!("GET {url} attempt {n}: {m}"));
            }
            Err(ArtifactWriteError::Transient(m)) => {
                last = format!("GET {url} attempt {n}: {m}");
                log::warn!("[Generation] artifact body read failed: {last}");
            }
        }
    }

    Err(format!(
        "{last} (giving up after {ARTIFACT_FETCH_ATTEMPTS} attempts)"
    ))
}

// ── Phase D tests (docs/provider-engine-tasks.md) ─────────────────────────────
//
// A scripted, in-process `HttpClient` stub drives the real `ProviderEngine`
// (no wiremock / no network): success path (artifacts + output.json + redacted
// request.log land in the media tree), 4xx/5xx → concrete stage error, cancel
// mid-poll → Cancelled, 503 queue-full backoff sequencing.

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::generation::shaper::UpstreamOutput;
    use crate::generation::specs::ModelSpecLimits;

    #[test]
    fn unknown_mcp_job_error_is_terminal() {
        assert!(is_unknown_mcp_job_error(
            "Error executing tool wangp_session: 'Unknown WanGP job_id: abc. Jobs are not kept across a WanGP restart'"
        ));
        assert!(is_unknown_mcp_job_error(
            "Unknown WanGP job_id: abc"
        ));
        assert!(!is_unknown_mcp_job_error(
            "error sending request for url (http://127.0.0.1:8765/mcp)"
        ));
    }

    /// Scripted HTTP stub. Each call pops the next queued response per method;
    /// when exhausted it falls back to a sensible default.
    struct StubHttp {
        posts: StdMutex<VecDeque<Result<(u16, serde_json::Value), String>>>,
        gets: StdMutex<VecDeque<Result<(u16, serde_json::Value), String>>>,
        download_ok: StdMutex<bool>,
        /// Per-attempt scripted download results (FIFO). When non-empty a
        /// `download` pops the front, so tests can simulate "fail, fail,
        /// succeed" for the video-download retry loop without touching the
        /// global `download_ok` flag.
        download_results: StdMutex<VecDeque<Result<(), String>>>,
        /// Records every download destination so tests can assert artifacts.
        downloads: StdMutex<Vec<String>>,
        /// Records every download URL so content-mode tests can assert the
        /// exact /view URL the engine built (dynamic filename + query).
        download_urls: StdMutex<Vec<String>>,
        /// Records every scheme-aware request (method, url, auth) so adapter
        /// tests can assert remote-cancel fires + auth schemes.
        auth_requests: StdMutex<Vec<(String, String, RequestAuth)>>,
        /// Records every create-request body so media tests can assert
        /// inlining happened (data: URI) or not (url-only kept the path).
        posted_bodies: StdMutex<Vec<serde_json::Value>>,
        /// Per-attempt scripted upload results (FIFO) — the 'upload' media
        /// mode: ComfyUI /upload/image-style responses ({name} on 200).
        upload_results: StdMutex<VecDeque<Result<(u16, serde_json::Value), String>>>,
        /// Records every multipart upload (url, form field, filename) so
        /// tests can assert the engine route was hit with the right file.
        upload_calls: StdMutex<Vec<(String, String, String)>>,
    }

    impl StubHttp {
        fn new() -> Self {
            Self {
                posts: StdMutex::new(VecDeque::new()),
                gets: StdMutex::new(VecDeque::new()),
                download_ok: StdMutex::new(true),
                download_results: StdMutex::new(VecDeque::new()),
                downloads: StdMutex::new(Vec::new()),
                download_urls: StdMutex::new(Vec::new()),
                auth_requests: StdMutex::new(Vec::new()),
                posted_bodies: StdMutex::new(Vec::new()),
                upload_results: StdMutex::new(VecDeque::new()),
                upload_calls: StdMutex::new(Vec::new()),
            }
        }
        /// Script one 'upload'-mode multipart POST result (ComfyUI-style:
        /// 200 + {"name": "uploaded.png"}).
        fn queue_upload(self, status: u16, body: serde_json::Value) -> Self {
            self.upload_results.lock().unwrap().push_back(Ok((status, body)));
            self
        }
        /// Script a transport-level upload failure (engine down, etc.).
        fn queue_upload_transport_error(self, msg: &str) -> Self {
            self.upload_results.lock().unwrap().push_back(Err(msg.to_string()));
            self
        }
        fn queue_post(self, r: Result<(u16, serde_json::Value), String>) -> Self {
            self.posts.lock().unwrap().push_back(r);
            self
        }
        fn queue_get(self, r: Result<(u16, serde_json::Value), String>) -> Self {
            self.gets.lock().unwrap().push_back(r);
            self
        }
        /// Simulate a failing artifact download (non-2xx, status embedded).
        fn fail_download(self) -> Self {
            *self.download_ok.lock().unwrap() = false;
            self
        }
        /// Script a single download attempt (used FIFO). Let the artifact
        /// bytes land only on `Ok` so the `dest.is_file()` degrade check
        /// reflects a real 403 (no bytes) vs. a landed download.
        fn queue_download(self, r: Result<(), String>) -> Self {
            self.download_results.lock().unwrap().push_back(r);
            self
        }
    }

    #[async_trait::async_trait]
    impl HttpClient for StubHttp {
        async fn post(
            &self,
            _url: &str,
            _body: &serde_json::Value,
            _api_key: &str,
            _timeout: Duration,
        ) -> Result<(u16, serde_json::Value), String> {
            self.posted_bodies.lock().unwrap().push(_body.clone());
            let mut q = self.posts.lock().unwrap();
            match q.pop_front() {
                Some(r) => r,
                None => Ok((
                    200,
                    json!({ "data": [{ "url": "https://cdn.test/img.png" }] }),
                )),
            }
        }
        async fn get(
            &self,
            _url: &str,
            _api_key: &str,
            _timeout: Duration,
        ) -> Result<(u16, serde_json::Value), String> {
            let mut q = self.gets.lock().unwrap();
            match q.pop_front() {
                Some(r) => r,
                None => Ok((200, json!({ "status": "running" }))),
            }
        }
        async fn download(
            &self,
            url: &str,
            dest: &std::path::Path,
            _api_key: &str,
        ) -> Result<(), String> {
            self.downloads
                .lock()
                .unwrap()
                .push(dest.to_string_lossy().into_owned());
            self.download_urls
                .lock()
                .unwrap()
                .push(url.to_string());
            // Per-attempt scripted result takes precedence (FIFO): lets a test
            // model "gate closed for the first N attempts, then lifted".
            if let Some(scripted) = self.download_results.lock().unwrap().pop_front() {
                return match scripted {
                    Ok(()) => {
                        if let Some(parent) = dest.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(dest, "fake-artifact-bytes");
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
            }
            if !*self.download_ok.lock().unwrap() {
                return Err(format!("GET {url} HTTP 503: simulated provider outage"));
            }
            // Provide an artifact file so download-style assertions see real bytes.
            if let Some(parent) = dest.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(dest, "fake-artifact-bytes");
            Ok(())
        }

        async fn request_auth(
            &self,
            method: &str,
            url: &str,
            body: Option<&serde_json::Value>,
            auth: &RequestAuth,
            timeout: Duration,
        ) -> Result<(u16, serde_json::Value), String> {
            self.auth_requests
                .lock()
                .unwrap()
                .push((method.to_string(), url.to_string(), auth.clone()));
            match method {
                "POST" => self.post(url, body.unwrap_or(&serde_json::Value::Null), &auth.key, timeout).await,
                "GET" => self.get(url, &auth.key, timeout).await,
                // Remote cancel (DELETE/PUT/POST-no-body): scripted success.
                _ => Ok((200, json!({ "ok": true }))),
            }
        }

        async fn download_auth(
            &self,
            url: &str,
            dest: &std::path::Path,
            auth: &RequestAuth,
        ) -> Result<(), String> {
            self.download(url, dest, &auth.key).await
        }

        async fn upload_auth(
            &self,
            url: &str,
            form_field: &str,
            filename: &str,
            _bytes: &[u8],
            _auth: &RequestAuth,
            _timeout: Duration,
        ) -> Result<(u16, serde_json::Value), String> {
            self.upload_calls.lock().unwrap().push((
                url.to_string(),
                form_field.to_string(),
                filename.to_string(),
            ));
            match self.upload_results.lock().unwrap().pop_front() {
                Some(r) => r,
                // Default: ComfyUI-style success ({name} keyed by the
                // uploaded filename).
                None => Ok((200, serde_json::json!({ "name": filename }))),
            }
        }
    }

    // ── Fixtures ────────────────────────────────────────────────────────────────

    /// Each media root is uniquely suffixed by a process-wide counter: the
    /// harness runs these tests in parallel on shared worker threads, and a
    /// timestamp-only path collides whenever two fixtures are created within
    /// the same millisecond — then one test's `remove_dir_all` wipes the
    /// shared tree while the other is still in flight (losing its
    /// best-effort request.log lines).
    static MEDIA_ROOT_COUNTER: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    fn temp_media_root() -> std::path::PathBuf {
        let n = MEDIA_ROOT_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::env::temp_dir().join(format!("vm_provider_test_{}_{}", std::process::id(), n))
    }

    async fn db_with_slots(image_key: &str, video_key: &str) -> (Database, std::path::PathBuf) {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .in_memory(true)
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        let db = Database::from_pool(pool);
        db.migrate().await.unwrap();
        db.get_or_create_profile("default", "default")
            .await
            .unwrap();
        let settings = json!({
            "providers": {
                "image": {
                    "preset": "agnes",
                    "baseUrl": "https://api.test",
                    "apiKey": image_key,
                    "model": "agnes-image-2.5-flash"
                },
                "video": {
                    "preset": "agnes",
                    "baseUrl": "https://api.test",
                    "apiKey": video_key,
                    "model": "agnes-video-2.5-flash"
                }
            }
        });
        db.save_profile_settings("default", &settings.to_string())
            .await
            .unwrap();
        (db, temp_media_root())
    }

    fn image_spec() -> ModelSpecWire {
        ModelSpecWire {
            id: "agnes-image-2.5-flash".into(),
            kind: "image".into(),
            endpoint: "/v1/images/generations".into(),
            sync: true,
            poll_endpoint: None,
            request_format: "image-gen".into(),
            limits: ModelSpecLimits::default(),
            pending: None,
            owner_verified: None,
            label: None,
            read_only: None,
            supports_seed: Some(true),
            guidance: None,
            steps: None,
            guidance_range: None,
            img2img_only: None,
            media: None,
            auth: None,
            adapter: None,
            mcp: None,
            media_input: None,
            structured_output: None,
            thinking_toggle: None,
            pricing: None,
            prompt_style: None,
        }
    }

    fn video_spec() -> ModelSpecWire {
        ModelSpecWire {
            id: "agnes-video-2.5-flash".into(),
            kind: "video".into(),
            endpoint: "/v1/video/jobs".into(),
            sync: false,
            poll_endpoint: Some("/v1/video/jobs/{videoId}".into()),
            request_format: "video-job".into(),
            limits: ModelSpecLimits::default(),
            pending: None,
            owner_verified: None,
            label: None,
            read_only: None,
            supports_seed: Some(true),
            guidance: None,
            steps: None,
            guidance_range: None,
            img2img_only: None,
            media: None,
            auth: None,
            adapter: None,
            mcp: None,
            media_input: None,
            structured_output: None,
            thinking_toggle: None,
            pricing: None,
            prompt_style: None,
        }
    }

    fn image_input(media: &std::path::Path) -> EngineInput {
        EngineInput {
            task_id: "task1".into(),
            prompt: "prompt".into(),
            pipe_id: "pipe1".into(),
            pipe_name: None,
            fps: 24,
            resolution: "720p".into(),
            orientation: "horizontal".into(),
            q_value: 18,
            c_value: 7.0,
            media_root: Some(media.to_string_lossy().into_owned()),
            image_model: None,
            video_model: None,
            seed: Some(42),
            profile_id: Some("default".into()),
            image_spec: Some(image_spec()),
            video_spec: Some(video_spec()),
            stage: Some(EngineStage {
                kind: SourceKind::Keyframe,
                prompt: Some("piece prompt".into()),
                ordinal: Some(1),
                ref_id: Some("kf-1".into()),
                image_type: Some("txt2img".into()),
                reference_url: None,
                image_src: None,
                media_mode: None,
                length_frames: 121,
                image_size: None,
                image_ratio: None,
            }),
            upstream: Vec::new(),
            force_media_mode: None,
            target_w: 0,
            target_h: 0,
            video_ratio: None,
            mcp_settings: None,
        }
    }

    fn video_input(media: &std::path::Path) -> EngineInput {
        let mut input = image_input(media);
        input.stage = Some(EngineStage {
            kind: SourceKind::Video,
            prompt: Some("video prompt".into()),
            ordinal: None,
            ref_id: None,
            image_type: None,
            reference_url: None,
            image_src: None,
            media_mode: Some("keyframes".into()),
            length_frames: 121,
            image_size: None,
            image_ratio: None,
        });
        input.upstream = vec![UpstreamOutput {
            source_id: "k1".into(),
            kind: "keyframe".into(),
            primary: "https://cdn.test/k1.png".into(),
            local_path: String::new(),
        }];
        input
    }

    fn engine_with(
        db: Database,
        media: std::path::PathBuf,
        http: Arc<StubHttp>,
        backoff_secs: [u64; 3],
    ) -> ProviderEngine {
        ProviderEngine::with_http(
            db,
            Arc::new(move || Some(media.clone())),
            http,
            Duration::from_millis(5),
            backoff_secs,
        )
    }

    // ── Success paths ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn image_success_writes_artifact_log_and_redacted_request_log() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(StubHttp::new().queue_post(Ok((
            200,
            json!({ "data": [{ "url": "https://cdn.test/k1.png" }] }),
        ))));
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = image_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("image stage should succeed");
        // Task-scoped artifact dir: <root>/pipe1/task1/images/kf-1.png
        let task_images_dir = media.join("pipe1").join("task1").join("images");
        assert_eq!(
            out.local_path,
            task_images_dir
                .join("kf-1.png")
                .to_string_lossy()
                .into_owned()
        );
        // The provider's remote URL is carried through StageOutput.
        assert_eq!(out.remote_url.as_deref(), Some("https://cdn.test/k1.png"));
        assert!(
            task_images_dir.join("kf-1.png").is_file(),
            "artifact written"
        );
        // The log stays in the pipe-level images dir (append-only, shared).
        let images_dir = media.join("pipe1").join("images");
        assert!(
            images_dir.join("log.jsonl").is_file(),
            "artifact history appended"
        );

        let history = std::fs::read_to_string(images_dir.join("log.jsonl")).unwrap();
        // The log is shared across test runs (a temp-tree quirk), so assert
        // on the LAST line this run appended rather than an absolute count.
        let lines: Vec<serde_json::Value> = history
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert!(!lines.is_empty(), "log.jsonl empty: {history}");
        let line = lines.last().unwrap();
        assert_eq!(line["refId"], "kf-1");
        assert_eq!(line["localPath"], out.local_path);
        assert_eq!(line["model"], "agnes-image-2.5-flash");

        // The raw key never appears; it's absent from these entries entirely.
        let req_log =
            std::fs::read_to_string(media.join("pipe1").join("task1").join("request.log")).unwrap();
        assert!(!req_log.contains("sk-image-key"));
        let _ = std::fs::remove_dir_all(&media);
    }

    /// Two different image stages of the same task (a keyframe + a subject)
    /// must produce DIFFERENT artifact files under the same task dir —
    /// the bug this layout change fixes (previously they stacked on one
    /// "latest"-style name).
    #[tokio::test]
    async fn distinct_stages_produce_distinct_artifact_files() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let resp_a: serde_json::Value =
            serde_json::json!({ "data": [{ "url": "https://cdn.test/a.png" }] });
        let resp_b: serde_json::Value =
            serde_json::json!({ "data": [{ "url": "https://cdn.test/b.png" }] });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200u16, resp_a)))
                .queue_post(Ok((200u16, resp_b))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));

        // Stage 1: keyframe kf-1.
        let kf_input = image_input(&media);
        let out_a = engine
            .run(&kf_input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("keyframe stage should succeed");

        // Stage 2: a subject with its own stable id.
        let mut subject_input = image_input(&media);
        subject_input.stage = Some(EngineStage {
            kind: SourceKind::Subject,
            prompt: Some("subject prompt".into()),
            ordinal: None,
            ref_id: Some("subj-1".into()),
            image_type: Some("txt2img".into()),
            reference_url: None,
            image_src: None,
            media_mode: None,
            length_frames: 121,
            image_size: None,
            image_ratio: None,
        });
        let out_b = engine
            .run(&subject_input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("subject stage should succeed");

        let task_images_dir = media.join("pipe1").join("task1").join("images");
        let path_a = task_images_dir.join("kf-1.png");
        let path_b = task_images_dir.join("subj-1.png");
        assert_eq!(out_a.local_path, path_a.to_string_lossy().into_owned());
        assert_eq!(out_b.local_path, path_b.to_string_lossy().into_owned());
        assert_ne!(
            out_a.local_path, out_b.local_path,
            "distinct stages must not stack onto one file"
        );
        assert!(path_a.is_file(), "keyframe artifact written");
        assert!(path_b.is_file(), "subject artifact written");

        // Both history lines live in the pipe-level log, each with its own
        // stable refId pointing at its task-scoped file. The log is shared
        // across test runs (a temp-tree quirk), so assert on the LAST two
        // lines this run appended rather than an absolute count.
        let images_dir = media.join("pipe1").join("images");
        let history = std::fs::read_to_string(images_dir.join("log.jsonl")).unwrap();
        let lines: Vec<serde_json::Value> = history
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert!(
            lines.len() >= 2,
            "expected at least two log lines: {history}"
        );
        let last = lines.len() - 1;
        assert_eq!(lines[last - 1]["refId"], "kf-1");
        assert_eq!(lines[last - 1]["localPath"], out_a.local_path);
        assert_eq!(lines[last]["refId"], "subj-1");
        assert_eq!(lines[last]["localPath"], out_b.local_path);
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn video_success_polls_to_completion_and_writes_output_json() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-42" }))))
                .queue_get(Ok((200, json!({ "status": "running" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                ))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let seen: StdMutex<Vec<f32>> = StdMutex::new(Vec::new());
        let out = engine
            .run(
                &input,
                &cancel,
                &|p| seen.lock().unwrap().push(p),
                &|_line| {},
            )
            .await
            .expect("video stage should succeed");

        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(
            out.local_path,
            task_dir.join("video.mp4").to_string_lossy().into_owned()
        );
        assert!(
            task_dir.join("video.mp4").is_file(),
            "video artifact written"
        );
        let out_json = serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(task_dir.join("output.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(out_json["videoUrl"], "https://cdn.test/out.mp4");
        assert_eq!(out_json["status"], "done");
        // Progress: 0.5 on job accepted, 1.0 on success.
        let seen = seen.lock().unwrap();
        assert!(seen.contains(&0.5), "0.5 reported after create: {seen:?}");
        assert!(seen.contains(&1.0), "1.0 reported on success: {seen:?}");

        let req_log = std::fs::read_to_string(task_dir.join("request.log")).unwrap();
        assert!(!req_log.contains("sk-video-key"));
        let _ = std::fs::remove_dir_all(&media);
    }

    // ── Video-download 403 resilience (L1 retry + L2 degrade marker) ─────────

    #[tokio::test]
    async fn video_download_retries_then_succeeds_writes_done_marker() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-42" }))))
                .queue_get(Ok((200, json!({ "status": "running" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                )))
                // The CDN egress gate flaps closed for the first two in-run
                // attempts, then lifts: the bounded L1 loop lands the bytes
                // and the marker is `done` (no `download_failed`).
                .queue_download(Err(
                    "GET https://cdn.test/out.mp4 HTTP 403: simulated egress gate".into(),
                ))
                .queue_download(Err(
                    "GET https://cdn.test/out.mp4 HTTP 403: simulated egress gate".into(),
                ))
                .queue_download(Ok(())),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("video stage must succeed once the gate lifts mid-retry");

        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(
            out.local_path,
            task_dir.join("video.mp4").to_string_lossy().into_owned(),
            "the retry-then-success path must yield the local artifact, not the remote URL"
        );
        let out_json = serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(task_dir.join("output.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(out_json["status"], "done");
        assert!(out_json.get("downloadFailed").is_none());
        // Exactly three download attempts: 403, 403, then the landed bytes.
        assert_eq!(http.downloads.lock().unwrap().len(), 3);
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn video_download_always_gated_writes_download_failed_marker_and_degrades_to_remote_url() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        // Every in-run attempt is 403 (gate closed for the whole render):
        // the L2 marker must be written and the task must DEGRADE to the
        // remote URL instead of hard-failing a completed render.
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-42" }))))
                .queue_get(Ok((200, json!({ "status": "running" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                )))
                .queue_download(Err("GET https://cdn.test/out.mp4 HTTP 403".into()))
                .queue_download(Err("GET https://cdn.test/out.mp4 HTTP 403".into()))
                .queue_download(Err("GET https://cdn.test/out.mp4 HTTP 403".into()))
                .queue_download(Err("GET https://cdn.test/out.mp4 HTTP 403".into())),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        // The render completed: the task succeeds and reports the remote URL
        // (the L3 re-heal re-GETs it on the next session load).
        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("a completed render must never hard-fail on a gated download");
        assert_eq!(out.local_path, "https://cdn.test/out.mp4");

        let task_dir = media.join("pipe1").join("task1");
        assert!(
            !task_dir.join("video.mp4").exists(),
            "gated download must not leave a partial local artifact"
        );
        let out_json = serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(task_dir.join("output.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(out_json["status"], "download_failed");
        assert_eq!(out_json["downloadFailed"], true);
        assert_eq!(out_json["videoUrl"], "https://cdn.test/out.mp4");
        assert_eq!(out_json["providerTaskId"], "vid-42");
        assert!(out_json.get("downloadError").is_some());
        let _ = std::fs::remove_dir_all(&media);
    }

    // ── Error paths ─────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn image_http_400_returns_concrete_stage_error() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(StubHttp::new().queue_post(Ok((
            400,
            json!({ "error": { "message": "prompt too short" } }),
        ))));
        let engine = engine_with(db, temp_media_root(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = image_input(std::path::Path::new("/unused"));
        input.media_root = None; // no media tree → log writes skipped, fine
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("HTTP 400"), "got: {err}");
        assert!(err.contains("prompt too short"), "got: {err}");
    }

    #[tokio::test]
    async fn video_failed_status_returns_concrete_error() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-1" }))))
                .queue_get(Ok((
                    200,
                    json!({ "status": "failed", "error": "content policy" }),
                ))),
        );
        let engine = engine_with(db, temp_media_root(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(std::path::Path::new("/unused"));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("vid-1 failed"), "got: {err}");
        assert!(err.contains("content policy"), "got: {err}");
    }

    #[tokio::test]
    async fn missing_media_root_reported_for_artifact_stages() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let engine = ProviderEngine::with_http(
            db,
            Arc::new(|| -> Option<std::path::PathBuf> { None }),
            Arc::new(StubHttp::new()),
            Duration::from_millis(5),
            [0, 0, 0],
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = image_input(std::path::Path::new("/unused"));
        input.media_root = None; // neither the input nor the resolver offers a root
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("no media root"), "got: {err}");
    }

    #[tokio::test]
    async fn cancel_before_start_returns_cancelled() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let engine = engine_with(db, temp_media_root(), Arc::new(StubHttp::new()), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(true));
        let input = image_input(std::path::Path::new("/unused"));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert_eq!(err, "cancelled");
    }

    #[tokio::test]
    async fn cancel_mid_poll_aborts_video_stage() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-7" }))))
                .queue_get(Ok((200, json!({ "status": "running" }))))
                .queue_get(Ok((200, json!({ "status": "running" })))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        // Flip the flag after the first poll.
        let flipper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            flipper.store(true, Ordering::Release);
        });
        let input = video_input(&media);
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert_eq!(err, "cancelled");
        let _ = std::fs::remove_dir_all(&media);
    }

    // ── 503 backoff sequencing ───────────────────────────────────────────────────

    #[tokio::test]
    async fn queue_full_503s_back_off_then_succeed() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((503, json!({ "code": "video_queue_full" }))))
                .queue_post(Ok((503, json!({ "code": "video_queue_full" }))))
                .queue_post(Ok((200, json!({ "videoId": "vid-9" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                ))),
        );
        // Zero backoff so the test runs fast; the 503 index walk is still
        // exercised (0 → 1 → hold).
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap();
        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(
            out.local_path,
            task_dir.join("video.mp4").to_string_lossy().into_owned()
        );
        // The 503 entries were logged (redacted) before the successful create.
        let req_log = std::fs::read_to_string(task_dir.join("request.log")).unwrap();
        assert!(
            req_log.contains("video-create-503"),
            "503 backoff logged: {req_log}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn poll_transport_error_retries_then_succeeds_and_logs_failure() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-t1" }))))
                // First two polls drop (network blips), the third completes.
                .queue_get(Err("connection reset by peer".into()))
                .queue_get(Err("dns error".into()))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                ))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap();
        assert!(out.local_path.ends_with("video.mp4"));
        // Both failed polls were logged for diagnostics before the retry
        // succeeded.
        let req_log =
            std::fs::read_to_string(media.join("pipe1").join("task1").join("request.log")).unwrap();
        assert_eq!(
            req_log.matches("video-poll-transport-error").count(),
            2,
            "both transport failures logged: {req_log}"
        );
        assert!(req_log.contains("connection reset by peer"));
        assert!(req_log.contains("dns error"));
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn poll_transport_errors_exhaust_ladder_then_fail_task() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-t2" }))))
                .queue_get(Err("net down 1".into()))
                .queue_get(Err("net down 2".into()))
                .queue_get(Err("net down 3".into())),
        );
        let engine = engine_with(db, temp_media_root(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(std::path::Path::new("/unused"));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("3x in a row"), "got: {err}");
        assert!(err.contains("net down 3"), "got: {err}");
    }

    #[tokio::test]
    async fn non_transient_503_is_a_real_failure() {
        let (db, _media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http =
            Arc::new(StubHttp::new().queue_post(Ok((503, json!({ "code": "maintenance" })))));
        let engine = engine_with(db, temp_media_root(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(std::path::Path::new("/unused"));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("maintenance"), "got: {err}");
    }

    // The user's exact failure mode: the gateway's litellm ServiceUnavailable
    // ("no available server") wrapped as code `fail_to_fetch_task`. This is a
    // TRANSIENT upstream condition, NOT a bad request — the engine must back
    // off and retry, not fail the video stage on the first 503.
    #[tokio::test]
    async fn fail_to_fetch_task_503_backs_off_then_succeeds() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let unavailable = json!({
            "code": "fail_to_fetch_task",
            "message": "{\"error\":{\"message\":\"litellm.ServiceUnavailableError: no available server\",\"code\":\"503\"}}"
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((503, unavailable.clone())))
                .queue_post(Ok((503, unavailable.clone())))
                .queue_post(Ok((200, json!({ "videoId": "vid-503" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                ))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap();
        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(
            out.local_path,
            task_dir.join("video.mp4").to_string_lossy().into_owned()
        );
        // Both transient-503 retries were logged (redacted) before the
        // successful create — proof the ladder absorbed the provider outage
        // instead of failing the stage.
        let req_log = std::fs::read_to_string(task_dir.join("request.log")).unwrap();
        assert_eq!(
            req_log.matches("video-create-503").count(),
            2,
            "transient 503s logged: {req_log}"
        );
        assert!(
            req_log.contains("fail_to_fetch_task"),
            "cause recorded: {req_log}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn missing_api_key_is_a_concrete_config_error() {
        let (db, _media) = db_with_slots("", "sk-video-key").await;
        let engine = engine_with(db, temp_media_root(), Arc::new(StubHttp::new()), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = image_input(std::path::Path::new("/unused"));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap_err();
        assert!(err.contains("API key is not set"), "got: {err}");
    }

    // ── Download diagnostics ───────────────────────────────────────────────────

    // A failed CDN download (403 client-egress gate, live-verified
    // 2026-11-09) must NOT kill the task: the fluent remote chain
    // (response url -> video stage first_frame) stays active, the b64
    // rescue runs (and its own miss degrades, never fails), and the
    // stage completes with an empty local path. The download error is
    // still logged for replay/diagnosis.
    #[tokio::test]
    async fn image_download_failure_degrades_not_fails_with_remote_chain() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((
                    200,
                    json!({ "data": [{ "url": "https://cdn.test/k1.png" }] }),
                )))
                .fail_download(),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = image_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("a CDN download failure must degrade, not fail the task");
        // The fluent remote chain is preserved in the stage output.
        assert_eq!(out.remote_url.as_deref(), Some("https://cdn.test/k1.png"));
        // The local artifact is empty (download failed; rescue carried no
        // in-band b64 in this stub) - previews degrade, task succeeds.
        assert_eq!(out.local_path, "");

        let req_log =
            std::fs::read_to_string(media.join("pipe1").join("task1").join("request.log")).unwrap();
        assert!(
            req_log.contains("image-download"),
            "download entry logged: {req_log}"
        );
        assert!(
            req_log.contains("HTTP 503"),
            "error carried in entry: {req_log}"
        );
        // The provider key never leaks through the new entry.
        assert!(!req_log.contains("sk-image-key"));
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn video_download_success_is_logged_with_url() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "videoId": "vid-dl" }))))
                .queue_get(Ok((
                    200,
                    json!({
                        "status": "completed",
                        "videoUrl": "https://cdn.test/out.mp4"
                    }),
                ))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = video_input(&media);

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .unwrap();
        assert!(out.local_path.ends_with("video.mp4"));

        let req_log =
            std::fs::read_to_string(media.join("pipe1").join("task1").join("request.log")).unwrap();
        assert!(
            req_log.contains("video-download"),
            "download entry logged: {req_log}"
        );
        assert!(req_log.contains("https://cdn.test/out.mp4"));
        assert!(!req_log.contains("sk-video-key"));
        let _ = std::fs::remove_dir_all(&media);
    }

    // ── Hardened artifact download ──────────────────────────────────────────
    //
    // A provider CDN that returns 200 + image/png and then resets the
    // connection mid-body was killing image tasks with a bare
    // "error decoding response body". These tests drive `fetch_artifact_to`
    // with scripted body streams (no network, no wiremock) and assert the four
    // properties that matter: retry, no-retry on 4xx, temp cleanup, atomic
    // rename.

    /// A minimally valid PNG: signature + IHDR + filler. Only the signature is
    /// verified, but real bytes keep the tests honest about chunk framing.
    fn png_bytes(pad: usize) -> Vec<u8> {
        let mut b = PNG_SIGNATURE.to_vec();
        b.extend_from_slice(&[0x00, 0x00, 0x00, 0x0D, b'I', b'N', b'H', b'D', b'R']);
        b.extend(std::iter::repeat(0xABu8).take(pad));
        b
    }

    /// A scripted body stream: an ordered list of chunk outcomes. An `Err`
    /// entry models the connection reset that `Response::bytes()` turned into
    /// "error decoding response body".
    fn scripted_body(
        chunks: Vec<Result<Vec<u8>, String>>,
    ) -> impl futures::Stream<Item = Result<Vec<u8>, String>> + Unpin {
        futures::stream::iter(chunks)
    }

    /// Unique temp dir per test so parallel `cargo test` runs cannot collide.
    fn artifact_test_dir(tag: &str) -> std::path::PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let dir = std::env::temp_dir().join(format!(
            "vm_artifact_dl_{}_{}_{}",
            std::process::id(),
            tag,
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A mid-body reset on attempt 1, then a clean 200: the artifact must land
    /// intact and only the reset attempt may have failed.
    #[tokio::test]
    async fn artifact_body_read_failure_retries_then_writes() {
        let dir = artifact_test_dir("retry");
        let dest = dir.join("kf-1.png");
        let expected = png_bytes(4096);
        let png = expected.clone();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let c = calls.clone();
        let result = fetch_artifact_to(&dest, "https://cdn.test/kf-1.png", move || {
            let c = c.clone();
            let png = png.clone();
            let full = png.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    // 200 + headers arrived, body died halfway.
                    Ok((
                        200,
                        scripted_body(vec![
                            Ok(png[..32].to_vec()),
                            Err("error decoding response body".into()),
                        ]),
                    ))
                } else {
                    Ok((200, scripted_body(vec![Ok(full)])))
                }
            }
        })
        .await;

        result.expect("retry after read failure succeeds");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "exactly one retry");
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            expected,
            "artifact bytes are from the successful attempt"
        );
        assert!(
            !artifact_part_path(&dest).exists(),
            "temp file removed by the rename"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 404 means the object is gone: one attempt, status preserved in the
    /// error, nothing written.
    #[tokio::test]
    async fn artifact_404_is_not_retried_and_writes_nothing() {
        let dir = artifact_test_dir("404");
        let dest = dir.join("kf-1.png");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let c = calls.clone();
        let err = fetch_artifact_to(&dest, "https://cdn.test/gone.png", move || {
            let c = c.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok((
                    404,
                    scripted_body(vec![Ok(b"<Error>NoSuchKey</Error>".to_vec())]),
                ))
            }
        })
        .await
        .expect_err("404 is a failure");

        assert_eq!(calls.load(Ordering::SeqCst), 1, "4xx must not be retried");
        assert!(err.contains("404"), "status preserved: {err}");
        assert!(err.contains("NoSuchKey"), "body preview preserved: {err}");
        assert!(!dest.exists(), "no artifact written for a 404");
        assert!(!artifact_part_path(&dest).exists(), "no temp file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every attempt reset mid-body: the error names the final cause, attempts
    /// are bounded, and no `.part` file or truncated destination survives.
    #[tokio::test]
    async fn artifact_exhausted_retries_clean_up_temp_and_report_final_cause() {
        let dir = artifact_test_dir("exhaust");
        let dest = dir.join("kf-1.png");
        let png = png_bytes(64);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let c = calls.clone();
        let err = fetch_artifact_to(&dest, "https://cdn.test/flaky.png", move || {
            let c = c.clone();
            let png = png.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok((
                    200,
                    scripted_body(vec![Ok(png), Err("error decoding response body".into())]),
                ))
            }
        })
        .await
        .expect_err("all attempts fail");

        assert_eq!(
            calls.load(Ordering::SeqCst),
            ARTIFACT_FETCH_ATTEMPTS as usize,
            "retries are bounded"
        );
        assert!(
            err.contains("error decoding response body"),
            "final cause preserved: {err}"
        );
        assert!(err.contains("attempt 3"), "last attempt identified: {err}");
        assert!(
            !artifact_part_path(&dest).exists(),
            "temp file removed after each failed attempt"
        );
        assert!(!dest.exists(), "no truncated artifact published");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The happy path: body streamed across several chunks, task dir created,
    /// destination complete, temp file gone.
    #[tokio::test]
    async fn artifact_success_streams_and_atomically_renames() {
        let dir = artifact_test_dir("ok");
        // Parent does not exist yet — download must create the task dir.
        let dest = dir.join("images").join("kf-1.png");
        let png = png_bytes(9000);
        let png2 = png.clone();

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = calls.clone();
        fetch_artifact_to(&dest, "https://cdn.test/kf-1.png", move || {
            let c = c.clone();
            let png2 = png2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                let third = png2.len() / 3;
                Ok((
                    200,
                    scripted_body(vec![
                        Ok(png2[..third].to_vec()),
                        Ok(png2[third..third * 2].to_vec()),
                        Ok(png2[third * 2..].to_vec()),
                    ]),
                ))
            }
        })
        .await
        .expect("first attempt succeeds");

        assert_eq!(calls.load(Ordering::SeqCst), 1, "no retry on success");
        assert_eq!(std::fs::read(&dest).unwrap(), png, "full body written");
        assert!(
            !artifact_part_path(&dest).exists(),
            "temp file consumed by the rename"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A 200 carrying an HTML error page must not be published as a `.png`.
    /// This is the silent-corruption case retries cannot fix, so it fails fast.
    #[tokio::test]
    async fn artifact_non_png_body_is_rejected_and_temp_cleaned() {
        let dir = artifact_test_dir("notpng");
        let dest = dir.join("kf-1.png");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let c = calls.clone();
        let err = fetch_artifact_to(&dest, "https://cdn.test/page.png", move || {
            let c = c.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok((
                    200,
                    scripted_body(vec![Ok(b"<!DOCTYPE html><html>err</html>".to_vec())]),
                ))
            }
        })
        .await
        .expect_err("HTML is not a PNG");

        assert_eq!(calls.load(Ordering::SeqCst), 1, "bad signature is fatal");
        assert!(err.contains("not a PNG"), "error names the cause: {err}");
        assert!(!dest.exists(), "no artifact published");
        assert!(!artifact_part_path(&dest).exists(), "temp file removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An empty 200 body is rejected rather than materialized as a 0-byte file.
    #[tokio::test]
    async fn artifact_empty_body_is_rejected_and_temp_cleaned() {
        let dir = artifact_test_dir("empty");
        let dest = dir.join("kf-1.png");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let c = calls.clone();
        let err = fetch_artifact_to(&dest, "https://cdn.test/void.png", move || {
            let c = c.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok((200, scripted_body(vec![])))
            }
        })
        .await
        .expect_err("empty body is a failure");

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(err.contains("empty"), "error names the cause: {err}");
        assert!(!dest.exists());
        assert!(!artifact_part_path(&dest).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 5xx IS transient and is retried within the bound; 403 is not.
    #[test]
    fn artifact_status_retryability_classification() {
        assert!(status_is_retryable(500));
        assert!(status_is_retryable(502));
        assert!(status_is_retryable(503));
        assert!(status_is_retryable(429));
        assert!(status_is_retryable(408));
        assert!(!status_is_retryable(400));
        assert!(!status_is_retryable(403));
        assert!(!status_is_retryable(404));
    }

    // ── local media inlining (b64_json image stage -> i2v first_frame) ────

    #[test]
    fn local_media_data_uri_passes_through_remote_and_data_values() {
        assert_eq!(local_media_data_uri("https://a.com/k.png"), None);
        assert_eq!(local_media_data_uri("http://a.com/k.png"), None);
        assert_eq!(local_media_data_uri("data:image/png;base64,AAA"), None);
        assert_eq!(local_media_data_uri(""), None);
        assert_eq!(local_media_data_uri("   "), None);
    }

    #[test]
    fn local_media_data_uri_encodes_a_local_file_with_mime_from_extension() {
        let dir = artifact_test_dir("vm-media-inline");
        let png = dir.join("frame.png");
        std::fs::write(&png, vec![0u8, 1, 2, 3]).unwrap();
        let uri = local_media_data_uri(png.to_str().unwrap()).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"), "got {uri}");
        use base64::Engine as _;
        let round = base64::engine::general_purpose::STANDARD
            .decode(&uri["data:image/png;base64,".len()..])
            .unwrap();
        assert_eq!(round, vec![0u8, 1, 2, 3]);
        assert!(!dir.join("frame.JPG").exists());
        let jpg = dir.join("frame.JPG");
        std::fs::write(&jpg, vec![9u8]).unwrap();
        let uri_j = local_media_data_uri(jpg.to_str().unwrap()).unwrap();
        assert!(uri_j.starts_with("data:image/jpeg;base64,"), "got {uri_j}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_media_data_uri_rejects_missing_and_directory_paths() {
        assert_eq!(
            local_media_data_uri("C:\\vm-inline\\does-not-exist\\x.png"),
            None
        );
        let dir = artifact_test_dir("vm-media-inline-dir");
        let d = dir.join("sub");
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(local_media_data_uri(d.to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_local_media_fields_rewrites_scalars_and_arrays_in_place() {
        let dir = artifact_test_dir("vm-media-inline-payload");
        let a = dir.join("k1.png");
        let b = dir.join("k2.jpg");
        std::fs::write(&a, vec![1u8]).unwrap();
        std::fs::write(&b, vec![2u8]).unwrap();
        let mut payload = json!({
            "model": "m",
            "first_frame": a.to_string_lossy(),
            "last_frame": "https://cdn.test/k2.png",
            "images": [ b.to_string_lossy(), "data:image/png;base64,QQ==" ],
            "extra_body": { "image": [ a.to_string_lossy() ] },
            "prompt": "p",
        });
        inline_local_media_fields(&mut payload);
        assert!(payload["first_frame"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        // Remote URL is untouched.
        assert_eq!(payload["last_frame"], "https://cdn.test/k2.png");
        let arr = payload["images"].as_array().unwrap();
        assert!(arr[0].as_str().unwrap().starts_with("data:image/jpeg;base64,"));
        // Already-inlined data URI is untouched.
        assert_eq!(arr[1], "data:image/png;base64,QQ==");
        let ef = payload["extra_body"]["image"].as_array().unwrap();
        assert!(ef[0].as_str().unwrap().starts_with("data:image/png;base64,"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inline_then_precheck_accepts_inlined_payload_and_still_rejects_missing_file() {
        let dir = artifact_test_dir("vm-media-inline-precheck");
        let a = dir.join("k1.png");
        std::fs::write(&a, vec![1u8, 2u8]).unwrap();
        // Missing file: stays a bare path -> precheck still fails concretely.
        let mut payload = json!({
            "first_frame": dir.join("gone.png").to_string_lossy(),
        });
        inline_local_media_fields(&mut payload);
        assert!(assert_media_fetchable(&payload).is_err());

        let mut payload = json!({
            "first_frame": a.to_string_lossy(),
            "last_frame": "https://cdn.test/k2.png",
        });
        inline_local_media_fields(&mut payload);
        assert!(assert_media_fetchable(&payload).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── Tier-A configurable video adapter (expanded provider system) ──────

    /// Runway-shaped adapter spec (researched contract 2026-11-21): version
    /// header, 0-1 progress, THROTTLED, output[] artifact, cost.credits.
    fn runway_adapter_spec(auth: &str) -> serde_json::Value {
        json!({
            "id": "gen4.5", "kind": "video", "endpoint": "/v1/image_to_video",
            "sync": false, "requestFormat": "video-adapter", "auth": auth,
            "limits": { "seconds": [2, 10], "ratios": ["1280:720", "720:1280"],
                        "ratioMap": { "horizontal": "1280:720", "vertical": "720:1280" } },
            "supportsSeed": true,
            "adapter": {
                "headers": { "X-Runway-Version": "2024-11-06" },
                "create": { "endpoint": "/v1/image_to_video" },
                "poll": { "endpoint": "/v1/tasks/{jobId}", "intervalSecs": 0 },
                "cancel": { "endpoint": "/v1/tasks/{jobId}", "method": "DELETE" },
                "payload": { "model": "{{model}}", "promptText": "{{prompt}}",
                             "promptImage": "{{media:first}}", "ratio": "{{ratio}}",
                             "duration": "{{seconds:int}}", "seed": "{{seed}}" },
                "response": {
                    "jobIdPath": "id", "statusPath": "status",
                    "statusMap": { "PENDING": "pending", "THROTTLED": "throttled",
                                   "RUNNING": "running", "SUCCEEDED": "succeeded",
                                   "FAILED": "failed", "CANCELLED": "cancelled" },
                    "progressPath": "progress", "progressScale": 1,
                    "artifact": { "mode": "url", "path": "output" },
                    "errorPath": "failure",
                    "reportedCost": { "path": "cost.credits", "unit": "credits" }
                },
                "media": { "input": "url-or-data" }
            }
        })
    }

    fn adapter_input(media: &std::path::Path, spec: serde_json::Value) -> EngineInput {
        let mut input = video_input(media);
        input.video_spec = Some(serde_json::from_value(spec).unwrap());
        input
    }

    #[tokio::test]
    async fn adapter_runway_success_writes_cost_and_provider_task_id() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "id": "task-1" }))))
                .queue_get(Ok((200, json!({ "status": "RUNNING", "progress": 0.4 }))))
                .queue_get(Ok((200, json!({
                    "status": "SUCCEEDED",
                    "output": ["https://cdn.test/out.mp4"],
                    "cost": { "credits": 120 }
                })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, runway_adapter_spec("bearer"));
        let events: StdMutex<Vec<String>> = StdMutex::new(Vec::new());
        let out = engine
            .run(&input, &cancel, &|_p| {}, &|l| events.lock().unwrap().push(l.into()))
            .await
            .expect("adapter video stage should succeed");
        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(out.local_path, task_dir.join("video.mp4").to_string_lossy().into_owned());
        let out_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(task_dir.join("output.json")).unwrap(),
        ).unwrap();
        assert_eq!(out_json["status"], "done");
        assert_eq!(out_json["providerTaskId"], "task-1");
        assert_eq!(out_json["cost"]["reported"]["value"], json!(120.0));
        assert_eq!(out_json["cost"]["reported"]["unit"], "credits");
        // 0-1 progress scaled into the render band + live event line.
        assert!(events.lock().unwrap().iter().any(|e| e == "rendering 40%"));
        // The version header rode the create; the payload shaped via tokens.
        let reqs = http.auth_requests.lock().unwrap();
        assert_eq!(reqs[0].0, "POST");
        assert!(reqs[0].2.headers.iter().any(|(k, v)| k == "X-Runway-Version" && v == "2024-11-06"));
        // Key never persisted.
        let req_log = std::fs::read_to_string(task_dir.join("request.log")).unwrap();
        assert!(!req_log.contains("sk-video-key"));
        let _ = std::fs::remove_dir_all(&media);
    }

    /// fal trap: COMPLETED includes FAILED jobs — the result fetch decides.
    #[tokio::test]
    async fn adapter_fal_completed_with_error_result_is_a_failure() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "fal-ai/kling-video/v2.5-turbo/pro/image-to-video", "kind": "video",
            "endpoint": "/fal-ai/kling-video/v2.5-turbo/pro/image-to-video",
            "sync": false, "requestFormat": "video-adapter", "auth": "key-header",
            "adapter": {
                "create": { "endpoint": "/{model}" },
                "poll": { "endpoint": "/{model}/requests/{jobId}/status",
                          "resultEndpoint": "/{model}/requests/{jobId}", "intervalSecs": 0 },
                "payload": { "prompt": "{{prompt}}", "image_url": "{{media:first}}" },
                "response": {
                    "jobIdPath": "request_id", "statusPath": "status",
                    "statusMap": { "IN_QUEUE": "pending", "IN_PROGRESS": "running", "COMPLETED": "succeeded" },
                    "queuePositionPath": "queue_position",
                    "artifact": { "mode": "url", "path": "video.url" },
                    "errorPath": "detail"
                },
                "media": { "input": "url-or-data" }
            }
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "status": "IN_QUEUE", "request_id": "r1" }))))
                .queue_get(Ok((202, json!({ "status": "IN_QUEUE", "queue_position": 2 }))))
                .queue_get(Ok((200, json!({ "status": "COMPLETED" }))))
                .queue_get(Ok((200, json!({ "detail": "content moderation violation" })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        let events: StdMutex<Vec<String>> = StdMutex::new(Vec::new());
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|l| events.lock().unwrap().push(l.into()))
            .await
            .expect_err("COMPLETED-with-error must fail");
        assert!(err.contains("content moderation"), "{err}");
        assert!(events.lock().unwrap().iter().any(|e| e == "queue position 2"));
        // fal auth scheme is Key, not Bearer.
        let reqs = http.auth_requests.lock().unwrap();
        assert_eq!(reqs[0].2.scheme, "key-header");
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn adapter_fal_two_stage_success_extracts_result_artifact() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "fal-ai/wan/v2.2-5b/image-to-video", "kind": "video",
            "endpoint": "/fal-ai/wan/v2.2-5b/image-to-video",
            "sync": false, "requestFormat": "video-adapter", "auth": "key-header",
            "adapter": {
                "create": { "endpoint": "/{model}" },
                "poll": { "endpoint": "/{model}/requests/{jobId}/status",
                          "resultEndpoint": "/{model}/requests/{jobId}", "intervalSecs": 0 },
                "payload": { "prompt": "{{prompt}}", "image_url": "{{media:first}}" },
                "response": {
                    "jobIdPath": "request_id", "statusPath": "status",
                    "statusMap": { "IN_QUEUE": "pending", "IN_PROGRESS": "running", "COMPLETED": "succeeded" },
                    "artifact": { "mode": "url", "path": "video.url" },
                    "errorPath": "detail",
                    "predictTimePath": "metrics.inference_time"
                },
                "media": { "input": "url-or-data" }
            }
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "request_id": "r2" }))))
                .queue_get(Ok((200, json!({ "status": "COMPLETED" }))))
                .queue_get(Ok((200, json!({
                    "video": { "url": "https://cdn.test/f.mp4" },
                    "metrics": { "inference_time": 12.5 }
                })))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        let out = engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect("fal success");
        let out_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(media.join("pipe1").join("task1").join("output.json")).unwrap(),
        ).unwrap();
        assert_eq!(out_json["videoUrl"], "https://cdn.test/f.mp4");
        assert_eq!(out_json["cost"]["usage"]["predictTimeSecs"], json!(12.5));
        assert!(out.local_path.ends_with("video.mp4"));
        let _ = std::fs::remove_dir_all(&media);
    }

    /// Kling: envelope business-error on HTTP 200 + 'succeed' casing +
    /// final_unit_deduction string → cost units.
    #[tokio::test]
    async fn adapter_kling_envelope_error_is_concrete() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "kling-v2-6", "kind": "video", "endpoint": "/v1/videos/image2video",
            "sync": false, "requestFormat": "video-adapter", "auth": "bearer",
            "adapter": {
                "create": { "endpoint": "/v1/videos/image2video" },
                "poll": { "endpoint": "/v1/videos/image2video/{jobId}", "intervalSecs": 0 },
                "payload": { "model_name": "{{model}}", "prompt": "{{prompt}}", "image": "{{media:first}}" },
                "response": {
                    "jobIdPath": "data.task_id", "statusPath": "data.task_status",
                    "statusMap": { "submitted": "pending", "processing": "running",
                                   "succeed": "succeeded", "succeeded": "succeeded", "failed": "failed" },
                    "artifact": { "mode": "url", "path": "data.task_result.videos" },
                    "errorPath": "data.task_status_msg",
                    "envelope": { "codePath": "code", "okValue": 0, "messagePath": "message" }
                },
                "media": { "input": "url-or-data" }
            }
        });
        let http = Arc::new(StubHttp::new().queue_post(Ok((
            200,
            json!({ "code": 1002, "message": "Authentication error", "request_id": "x" }),
        ))));
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        let err = engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect_err("envelope error");
        assert!(err.contains("1002") && err.contains("Authentication error"), "{err}");
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn adapter_kling_succeed_casing_and_units_cost() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "kling-v2-6", "kind": "video", "endpoint": "/v1/videos/image2video",
            "sync": false, "requestFormat": "video-adapter", "auth": "bearer",
            "adapter": {
                "create": { "endpoint": "/v1/videos/image2video" },
                "poll": { "endpoint": "/v1/videos/image2video/{jobId}", "intervalSecs": 0 },
                "payload": { "model_name": "{{model}}", "prompt": "{{prompt}}", "image": "{{media:first}}" },
                "response": {
                    "jobIdPath": "data.task_id", "statusPath": "data.task_status",
                    "statusMap": { "submitted": "pending", "processing": "running",
                                   "succeed": "succeeded", "succeeded": "succeeded", "failed": "failed" },
                    "artifact": { "mode": "url", "path": "data.task_result.videos" },
                    "errorPath": "data.task_status_msg",
                    "envelope": { "codePath": "code", "okValue": 0, "messagePath": "message" },
                    "reportedCost": { "path": "data.final_unit_deduction", "unit": "units" }
                },
                "media": { "input": "url-or-data" }
            }
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "code": 0, "data": { "task_id": "t1" } }))))
                .queue_get(Ok((200, json!({
                    "code": 0,
                    "data": { "task_status": "succeed",
                              "task_result": { "videos": [{ "url": "https://cdn.test/k.mp4" }] },
                              "final_unit_deduction": "4.0" }
                })))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect("kling succeed");
        let out_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(media.join("pipe1").join("task1").join("output.json")).unwrap(),
        ).unwrap();
        assert_eq!(out_json["videoUrl"], "https://cdn.test/k.mp4");
        assert_eq!(out_json["cost"]["reported"]["value"], json!(4.0));
        assert_eq!(out_json["cost"]["reported"]["unit"], "units");
        let _ = std::fs::remove_dir_all(&media);
    }

    /// MiniMax retrieve mode: file_id (string) → secondary GET → download_url.
    #[tokio::test]
    async fn adapter_minimax_retrieve_mode_fetches_download_url() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "MiniMax-Hailuo-2.3", "kind": "video", "endpoint": "/v1/video_generation",
            "sync": false, "requestFormat": "video-adapter", "auth": "bearer",
            "limits": { "seconds": [6, 10], "secondsEnum": [6, 10],
                        "resolutions": ["768P", "1080P"],
                        "sizeMap": { "720p": "768P", "1080p": "1080P" } },
            "adapter": {
                "create": { "endpoint": "/v1/video_generation" },
                "poll": { "endpoint": "/v1/query/video_generation?task_id={jobId}", "intervalSecs": 0 },
                "payload": { "model": "{{model}}", "prompt": "{{prompt}}",
                             "duration": "{{seconds:enum}}", "resolution": "{{size}}",
                             "prompt_optimizer": true },
                "response": {
                    "jobIdPath": "task_id", "statusPath": "status",
                    "statusMap": { "Preparing": "pending", "Queueing": "pending",
                                   "Processing": "running", "Success": "succeeded", "Fail": "failed" },
                    "artifact": { "mode": "retrieve",
                                  "endpoint": "/v1/files/retrieve?file_id={fileId}",
                                  "fileIdPath": "file_id", "artifactPath": "file.download_url" },
                    "errorPath": "base_resp.status_msg",
                    "envelope": { "codePath": "base_resp.status_code", "okValue": 0,
                                  "messagePath": "base_resp.status_msg" }
                }
            }
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "task_id": "t9", "base_resp": { "status_code": 0 } }))))
                .queue_get(Ok((200, json!({ "status": "Success", "file_id": "777",
                                            "base_resp": { "status_code": 0 } }))))
                .queue_get(Ok((200, json!({ "file": { "download_url": "https://cdn.test/m.mp4" },
                                            "base_resp": { "status_code": 0 } })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect("minimax retrieve");
        let reqs = http.auth_requests.lock().unwrap();
        assert!(reqs.iter().any(|(m, u, _)| m == "GET" && u.contains("file_id=777")));
        let out_json: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(media.join("pipe1").join("task1").join("output.json")).unwrap(),
        ).unwrap();
        assert_eq!(out_json["videoUrl"], "https://cdn.test/m.mp4");
        // 121 frames / 24fps = 5.04 → clamp [6,10] → 6 → enum snap 6.
        assert_eq!(out_json["params"]["duration"], json!(6));
        assert_eq!(out_json["params"]["resolution"], "768P");
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn adapter_throttled_rides_backoff_band_then_succeeds() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "id": "task-2" }))))
                .queue_get(Ok((200, json!({ "status": "THROTTLED" }))))
                .queue_get(Ok((200, json!({ "status": "SUCCEEDED", "output": ["https://cdn.test/t.mp4"] })))),
        );
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, runway_adapter_spec("bearer"));
        let events: StdMutex<Vec<String>> = StdMutex::new(Vec::new());
        engine
            .run(&input, &cancel, &|_p| {}, &|l| events.lock().unwrap().push(l.into()))
            .await
            .expect("throttled then succeeded");
        assert!(events.lock().unwrap().iter().any(|e| e.starts_with("throttled")));
        let _ = std::fs::remove_dir_all(&media);
    }

    /// Keyless local-shaped job (auth 'none', empty slot key) must run —
    /// the engine key gate relaxes only for 'none'.
    #[tokio::test]
    async fn adapter_keyless_local_job_succeeds() {
        let (db, media) = db_with_slots("", "").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "id": "local-1" }))))
                .queue_get(Ok((200, json!({ "status": "SUCCEEDED", "output": ["https://cdn.test/l.mp4"] })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, runway_adapter_spec("none"));
        engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect("keyless job");
        let reqs = http.auth_requests.lock().unwrap();
        assert_eq!(reqs[0].2.scheme, "none");
        assert!(reqs[0].2.key.is_empty());
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn adapter_remote_cancel_fires_on_user_cancel() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "id": "task-9" }))))
                .queue_get(Ok((200, json!({ "status": "RUNNING" })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, runway_adapter_spec("bearer"));
        let cancel2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel2.store(true, Ordering::Release);
        });
        let err = engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect_err("cancelled");
        assert_eq!(err, "cancelled");
        let reqs = http.auth_requests.lock().unwrap();
        assert!(
            reqs.iter().any(|(m, u, _)| m == "DELETE" && u.contains("task-9")),
            "remote cancel must fire: {reqs:?}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    /// url-only media contract: a local reference blocks BEFORE the create
    /// (never burns a render on a guaranteed provider rejection).
    #[tokio::test]
    async fn adapter_url_only_media_precheck_blocks_create() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let mut spec = runway_adapter_spec("bearer");
        spec["adapter"]["media"]["input"] = json!("url-only");
        let http = Arc::new(StubHttp::new());
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = "C:/vm-missing/k1.png".into();
        let err = engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect_err("url-only precheck");
        assert!(err.contains("remote media URLs only"), "{err}");
        assert!(http.auth_requests.lock().unwrap().is_empty(), "no create may fire");
        let _ = std::fs::remove_dir_all(&media);
    }

    /// G2 regression (h3-max emulation): url-or-data + an EXISTING local
    /// keyframe file must be inlined into the create body as a data: URI —
    /// the adapter run itself (not just the inliner unit) is what this
    /// proves: the run succeeds and the wire payload carries the inliner's
    /// output, never the raw local path.
    #[tokio::test]
    async fn adapter_url_or_data_inlines_local_keyframe_in_create_body() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("k1.png");
        std::fs::write(&kf, vec![1u8, 2u8, 3u8]).unwrap();
        let spec = json!({
            "id": "minimax/h3-max/image-to-video", "kind": "video",
            "endpoint": "/minimax/h3-max/image-to-video",
            "sync": false, "requestFormat": "video-adapter", "auth": "key-header",
            "adapter": {
                "create": { "endpoint": "/{model}" },
                "poll": { "endpoint": "/{model}/requests/{jobId}/status",
                          "resultEndpoint": "/{model}/requests/{jobId}", "intervalSecs": 0 },
                "payload": { "prompt": "{{prompt}}", "image_url": "{{media:first}}" },
                "response": {
                    "jobIdPath": "request_id", "statusPath": "status",
                    "statusMap": { "IN_QUEUE": "pending", "IN_PROGRESS": "running", "COMPLETED": "succeeded" },
                    "artifact": { "mode": "url", "path": "video.url" },
                    "errorPath": "detail"
                },
                "media": { "input": "url-or-data" }
            }
        });
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "status": "IN_QUEUE", "request_id": "r1" }))))
                .queue_get(Ok((200, json!({ "status": "COMPLETED" }))))
                .queue_get(Ok((200, json!({ "video": { "url": "https://cdn.test/out.mp4" } }))))
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect("existing local keyframe must inline and the run must succeed");
        let bodies = http.posted_bodies.lock().unwrap();
        assert!(
            bodies.iter().any(|b| {
                b.get("image_url")
                    .and_then(|v| v.as_str())
                    .map(|s| s.starts_with("data:image/png;base64,"))
                    .unwrap_or(false)
            }),
            "create body must carry the inlined data: URI, got: {bodies:?}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    /// 'upload' media mode (ComfyUI-class local engines): each local media
    /// file is multipart-POSTed to the engine's upload route, and every
    /// payload reference is swapped for the engine-side name from the
    /// response's namePath. Contract unverified-live (Tier-B).
    #[tokio::test]
    async fn adapter_upload_media_uploads_and_swaps_refs() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("k1.png");
        std::fs::write(&kf, vec![1u8, 2u8, 3u8]).unwrap();
        let spec = json!({
            "id": "local/wan-2.2-5b/image-to-video", "kind": "video",
            "endpoint": "/local/wan-2.2-5b/image-to-video",
            "sync": false, "requestFormat": "video-adapter", "auth": "none",
            "adapter": {
                "create": { "endpoint": "/prompt" },
                "poll": { "endpoint": "/history/{jobId}",
                          "resultEndpoint": "/history/{jobId}", "intervalSecs": 0 },
                "payload": { "prompt": "1", "image_url": "{{media:first}}" },
                "response": {
                    "jobIdPath": "prompt_id", "statusPath": "status",
                    "statusMap": { "RUNNING": "running", "SUCCESS": "succeeded" },
                    "artifact": { "mode": "url", "path": "video.url" },
                    "errorPath": "error"
                },
                "media": { "input": "upload",
                           "upload": { "endpoint": "/upload/image" } }
            }
        });
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        let http = Arc::new(
            StubHttp::new()
                .queue_upload(200, json!({ "name": "uploaded-abc.png" }))
                .queue_post(Ok((200, json!({ "status": "SUCCESS", "prompt_id": "p1" }))))
                .queue_get(Ok((200, json!({ "status": "SUCCESS" }))))
                .queue_get(Ok((200, json!({ "video": { "url": "http://localhost:8188/view?filename=out.mp4" } }))))
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect("upload-mode local media must upload and the run must succeed");
        let calls = http.upload_calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "one local file, one upload call");
        assert!(
            calls[0].0.ends_with("/upload/image"),
            "upload must hit the engine's multipart route, got {}",
            calls[0].0
        );
        assert_eq!(&calls[0].1, "image", "default form field");
        assert_eq!(&calls[0].2, "k1.png", "original filename travels with the part");
        let bodies = http.posted_bodies.lock().unwrap();
        assert!(
            bodies.iter().any(|b| {
                b.get("image_url")
                    .and_then(|v| v.as_str())
                    .map(|s| s == "uploaded-abc.png")
                    .unwrap_or(false)
            }),
            "create body must carry the engine-side name, got: {bodies:?}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    /// 'upload' media mode: a non-200 engine response fails the run BEFORE
    /// the create (no render burned) with the engine's status + snippet.
    #[tokio::test]
    async fn adapter_upload_media_engine_reject_fails_before_create() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("k1.png");
        std::fs::write(&kf, vec![1u8, 2u8]).unwrap();
        let mut spec = runway_adapter_spec("none");
        spec["adapter"]["media"] = json!({
            "input": "upload", "upload": { "endpoint": "/upload/image" }
        });
        let http = Arc::new(
            StubHttp::new().queue_upload(500, json!({ "error": "unsupported type" })),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect_err("engine upload reject must fail the run");
        assert!(err.contains("media upload returned 500"), "{err}");
        assert!(err.contains("unsupported type"), "{err}");
        assert!(
            http.posted_bodies.lock().unwrap().is_empty(),
            "no create request may fire when the upload is rejected"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    /// 'upload' media mode without a media.upload descriptor is a concrete
    /// config error (never a silent fall-through to inlining).
    #[tokio::test]
    async fn adapter_upload_media_missing_descriptor_is_a_concrete_error() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("k1.png");
        std::fs::write(&kf, vec![1u8, 2u8]).unwrap();
        let mut spec = runway_adapter_spec("none");
        spec["adapter"]["media"] = json!({ "input": "upload" });
        let http = Arc::new(StubHttp::new());
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect_err("upload mode without a descriptor must fail");
        assert!(err.contains("media.upload descriptor"), "{err}");
        let _ = std::fs::remove_dir_all(&media);
    }

    /// B1 PROOF — ComfyUI-class protocol end-to-end through the REAL
    /// `run_video_adapter` transport, no live engine: a mock ComfyUI server
    /// (upload route + /prompt + self-keyed /history + dynamic /view).
    ///
    /// Grounded in ComfyUI's own source (server.py / execution.py, read
    /// 2026-12-20):
    ///   POST /prompt            -> { "prompt_id": "<uuid>" }
    ///   GET  /history/{promptid}-> {} while queued/running (empty object);
    ///                               when finished, the record is SELF-KEYED
    ///                               under the dynamic prompt-id key:
    ///                               { "<id>": { status: { status_str:
    ///                               "success"|"error", completed, messages },
    ///                               outputs: { "<node_id>": { videos: [
    ///                               { filename, subfolder, type } ] } } } }
    ///   GET  /view?filename=…&subfolder=…&type=…  -> artifact bytes
    ///   GET  /upload/image      -> { "name": "<engine-side filename>" }
    ///
    /// This exercises, on the generic adapter transport: the `*` wildcard
    /// descent (the dynamic-keyed history record AND the dynamic node-id
    /// outputs map), the content artifact's dynamic-filename resolution via
    /// `filenamePath` -> `content_view_url`, the upload media-input swap, and
    /// the media-tree + output.json landing. It is the B1/B2 ship-prove gate
    /// that ships WITHOUT the owner: it proves the wire is valid; the owner's
    /// one live run on a real engine flips `pending` -> live-verified.
    #[tokio::test]
    async fn b1_comfyui_class_protocol_is_valid_end_to_end() {
        let (db, media) = db_with_slots("", "").await; // keyless local engine
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("first_frame.png");
        std::fs::write(&kf, vec![1u8, 2u8, 3u8, 4u8]).unwrap();

        // The real reserved LOCAL_VIDEO_ADAPTER shape (catalog.ts), with a
        // per-model graph template standing in for the Tier-B workflow graph
        // (ComfyUI's /prompt body is { "prompt": { <node_id>: { class_type,
        // inputs } } } — the token only fills the prompt text; the graph node
        // ids + class types are the per-preset template, not the transport).
        let spec = json!({
            "id": "wan-2.2-14b-fp8", "kind": "video",
            "endpoint": "/prompt", "sync": false, "requestFormat": "video-adapter",
            "auth": "none",
            "adapter": {
                "create": { "endpoint": "/prompt" },
                "poll": { "endpoint": "/history/{jobId}", "intervalSecs": 0 },
                "payload": {
                    "prompt": {
                        "3": { "class_type": "WanVideoTextEncode", "inputs": { "text": "{{prompt}}" } },
                        "5": { "class_type": "WanVideoSample", "inputs": { "first_frame": "{{media:first}}" } },
                        "7": { "class_type": "SaveVideo", "inputs": { "filename_prefix": "vm" } }
                    }
                },
                "response": {
                    "jobIdPath": "prompt_id",
                    "statusPath": "*.status.status_str",
                    "statusMap": { "success": "succeeded", "error": "failed" },
                    "errorPath": "*.status.messages",
                    "artifact": { "mode": "content", "endpoint": "/view",
                                  "filenamePath": "*.outputs.*.videos.0" }
                },
                "media": { "input": "upload",
                           "upload": { "endpoint": "/upload/image", "field": "image", "namePath": "name" } }
            }
        });

        // Mock ComfyUI: upload -> /prompt -> {} (queued) -> self-keyed record
        // -> the engine then builds the /view URL and streams the bytes.
        let http = Arc::new(
            StubHttp::new()
                .queue_upload(200, json!({ "name": "first_frame.png", "subfolder": "", "type": "temp" }))
                .queue_post(Ok((200, json!({ "prompt_id": "uuid-1" }))))
                .queue_get(Ok((200, json!({})))) // queued — {} — wildcard finds nothing -> running
                .queue_get(Ok((200, json!({
                    "uuid-1": {
                        "status": { "status_str": "success", "completed": true, "messages": [] },
                        "outputs": { "7": { "videos": [
                            { "filename": "vm_00001.mp4", "subfolder": "", "type": "output" }
                        ] } }
                    }
                })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        input.upstream[0].kind = "keyframe".into();

        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect("ComfyUI-class run must succeed end-to-end");

        // Media-tree landing: video.mp4 + output.json under pipe/task.
        let task_dir = media.join("pipe1").join("task1");
        assert_eq!(out.local_path, task_dir.join("video.mp4").to_string_lossy().into_owned());
        assert!(task_dir.join("video.mp4").is_file(), "artifact must land");
        let out_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(task_dir.join("output.json")).unwrap()).unwrap();
        assert_eq!(out_json["status"], "done");
        assert_eq!(out_json["providerTaskId"], "uuid-1");

        // The upload route was hit with the local keyframe; the create body
        // carries the engine-side name, not the local path.
        let up_calls = http.upload_calls.lock().unwrap();
        assert!(up_calls.iter().any(|(u, f, n)| u.ends_with("/upload/image") && f == "image" && n == "first_frame.png"),
            "upload must POST the local keyframe, got {up_calls:?}");
        let bodies = http.posted_bodies.lock().unwrap();
        assert!(bodies.iter().any(|b| b
            .pointer("/prompt/5/inputs/first_frame")
            .and_then(|v| v.as_str())
            .map(|s| s == "first_frame.png")
            .unwrap_or(false)),
            "create graph must reference the engine-side name, got {bodies:?}");

        // The engine built the dynamic /view URL from the record's filename
        // value (type=output kept, empty subfolder omitted) and downloaded it.
        let dls = http.download_urls.lock().unwrap();
        assert!(
            dls.iter().any(|u| u == "https://api.test/view?filename=vm_00001.mp4&type=output"),
            "content download must target the resolved /view URL, got {dls:?}"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    /// B1 failure half: a self-keyed /history record that reports an error
    /// status is a concrete failure (the wildcard reaches status_str='error'),
    /// and the errorPath (the record's status.messages is a List[str]) is
    /// surfaced via the `*.status.messages.0` first-error string.
    #[tokio::test]
    async fn b1_comfyui_history_error_status_is_a_concrete_failure() {
        let (db, media) = db_with_slots("", "").await;
        std::fs::create_dir_all(&media).unwrap();
        let spec = json!({
            "id": "ltx-video-2b", "kind": "video",
            "endpoint": "/prompt", "sync": false, "requestFormat": "video-adapter",
            "auth": "none",
            "adapter": {
                "create": { "endpoint": "/prompt" },
                "poll": { "endpoint": "/history/{jobId}", "intervalSecs": 0 },
                "payload": { "prompt": { "3": { "class_type": "WanVideoTextEncode", "inputs": { "text": "{{prompt}}" } } } },
                "response": {
                    "jobIdPath": "prompt_id", "statusPath": "*.status.status_str",
                    "statusMap": { "success": "succeeded", "error": "failed" },
                    "errorPath": "*.status.messages.0",
                    "artifact": { "mode": "content", "endpoint": "/view", "filenamePath": "*.outputs.*.videos.0" }
                },
                "media": { "input": "url-only" }
            }
        });
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, json!({ "prompt_id": "uuid-2" }))))
                .queue_get(Ok((200, json!({
                    "uuid-2": { "status": { "status_str": "error", "completed": false,
                        "messages": ["Model not found: 'ltx2' in models folder", "at node 5"] },
                        "outputs": {} }
                })))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect_err("an error-status ComfyUI record must fail concretely");
        // The FIRST message string is surfaced (not the whole record body).
        assert!(err.contains("Model not found: 'ltx2'"), "first errorPath message must surface, got {err}");
        assert!(!err.contains("at node 5"), "only messages[0] is the errorPath, got {err}");
        let _ = std::fs::remove_dir_all(&media);
    }

    /// G2 counter-contract: url-only must NEVER inline, even for an EXISTING
    /// local file — if the inliner call ever moves ahead of the branch, this
    /// test fails and the url-only promise ("never burn a render on local
    /// media the vendor can't fetch") is broken.
    #[tokio::test]
    async fn adapter_url_only_never_inlines_even_existing_local_media() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let kf = media.join("k1.png");
        std::fs::write(&kf, vec![1u8, 2u8]).unwrap();
        let mut spec = runway_adapter_spec("bearer");
        spec["adapter"]["media"]["input"] = json!("url-only");
        let http = Arc::new(StubHttp::new());
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut input = adapter_input(&media, spec);
        input.upstream[0].primary = kf.to_string_lossy().into();
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_l| {})
            .await
            .expect_err("url-only + local media must fail fast");
        assert!(err.contains("remote media URLs only"), "{err}");
        assert!(
            http.posted_bodies.lock().unwrap().is_empty(),
            "no create request may fire on url-only local media"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn adapter_missing_config_is_a_concrete_error() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let spec = json!({
            "id": "broken", "kind": "video", "endpoint": "/x", "sync": false,
            "requestFormat": "video-adapter", "auth": "bearer"
        });
        let http = Arc::new(StubHttp::new());
        let engine = engine_with(db, media.clone(), http, [0, 0, 0]);
        let cancel = Arc::new(AtomicBool::new(false));
        let input = adapter_input(&media, spec);
        let err = engine.run(&input, &cancel, &|_p| {}, &|_l| {}).await.expect_err("missing adapter");
        assert!(err.contains("no adapter config"), "{err}");
        let _ = std::fs::remove_dir_all(&media);
    }

    #[test]
    fn generic_inlining_touches_media_keys_only() {
        let dir = artifact_test_dir("vm-adapter-inline");
        let png = dir.join("k1.png");
        std::fs::write(&png, vec![1u8, 2u8]).unwrap();
        let p = png.to_string_lossy().to_string();
        let mut payload = json!({
            "promptImage": p,
            "prompt": p,                       // prompt text must NEVER inline
            "keyframes": { "frame0": { "type": "image", "url": p } },
            "mode": "pro"
        });
        inline_local_media_generic(&mut payload);
        assert!(payload["promptImage"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert_eq!(payload["prompt"], json!(p));
        assert!(payload["keyframes"]["frame0"]["url"].as_str().unwrap().starts_with("data:"));
        assert_eq!(payload["keyframes"]["frame0"]["type"], "image");
        assert!(local_media_leaf(&payload).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_media_leaf_flags_missing_media_not_prompt() {
        let payload = json!({
            "prompt": "C:/looks/like/a/path.png",
            "image_url": "C:/vm-missing/ref.png"
        });
        assert_eq!(local_media_leaf(&payload).as_deref(), Some("image_url"));
        let remote = json!({ "image_url": "https://cdn.test/ref.png", "prompt": "C:/x/y.png" });
        assert!(local_media_leaf(&remote).is_none());
    }

    // ── Wan2GP MCP transport (stub HTTP — no server, no GPU work) ────────────

    fn mcp_spec() -> ModelSpecWire {
        serde_json::from_value(json!({
            "id": "ti2v_2_2", "kind": "video", "endpoint": "/mcp", "sync": false,
            "requestFormat": "mcp", "auth": "none", "supportsSeed": true,
            "limits": {},
            "mcp": {
                "endpoint": "/mcp", "protocolVersion": "2025-06-18",
                "tools": { "generate": "wangp_generate", "session": "wangp_session" },
                "generate": { "wait": true, "timeout_s": null },
                "settingsDefaults": {
                    "model_type": "ti2v_2_2", "seed": -1, "resolution": "1280x720",
                    "video_length": 121, "num_inference_steps": 50, "guidance_scale": 5,
                    "flow_shift": 5, "image_mode": 0, "image_prompt_type": "T"
                },
                "actions": {
                    "upload": {
                        "action": "create_file_upload", "filenameArg": "filename",
                        "sizeArg": "size_bytes", "tokenPaths": ["token"],
                        "chunkAction": "upload_chunk", "finishAction": "finish_upload",
                        "refPaths": ["path", "media_id"]
                    },
                    "download": { "action": "create_file_download", "pathArg": "source",
                                  "refPaths": ["path"] }
                }
            }
        }))
        .unwrap()
    }

    /// A pre-set cancel flag must issue exactly one `wangp_session cancel_job`
    /// RPC and surface `Cancelled` immediately — no `get_job` long-poll (which
    /// would otherwise cost MCP_POLL_WAIT_S) and no artifact/download work.
    /// Pre-setting the flag keeps this test instant (no real 2 s waits).
    #[tokio::test]
    async fn mcp_watch_preset_cancel_issues_cancel_job_without_artifact_work() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(StubHttp::new().queue_post(Ok((
            200,
            json!({
                "jsonrpc": "2.0", "id": 2,
                "result": {
                    "structuredContent": {
                        "status": "interrupted", "done": true, "job_id": "api_cancel_me"
                    },
                    "content": [{ "type": "text", "text": "{}" }],
                    "isError": false
                }
            }),
        ))));
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let spec = mcp_spec();
        let mcp = spec.mcp.as_ref().unwrap();
        let input = video_input(&media);
        let cancel = Arc::new(AtomicBool::new(true));
        let events = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let events_for_cb = Arc::clone(&events);

        let err = engine
            .watch_mcp_job(
                &input,
                &spec,
                mcp,
                "http://127.0.0.1:8765/mcp",
                "api_cancel_me",
                &mcp.settings_defaults,
                &cancel,
                &|_p| {},
                &move |line: &str| {
                    if let Ok(mut e) = events_for_cb.lock() {
                        e.push(line.to_string());
                    }
                },
            )
            .await
            .expect_err("pre-set cancel must surface Cancelled");

        assert_eq!(err, EngineError::Cancelled, "{err:?}");
        {
            let ev = events.lock().unwrap();
            assert!(
                ev.iter().any(|e| e == "generation cancelled"),
                "{ev:?}"
            );
        }

        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1, "only cancel_job may fire: {bodies:?}");
        assert_eq!(bodies[0]["method"], "tools/call");
        assert_eq!(bodies[0]["params"]["name"], "wangp_session");
        assert_eq!(bodies[0]["params"]["arguments"]["action"], "cancel_job");
        assert_eq!(
            bodies[0]["params"]["arguments"]["arguments"]["job_id"],
            "api_cancel_me"
        );
        drop(bodies);
        assert!(
            http.downloads.lock().unwrap().is_empty(),
            "cancel must not retrieve any artifact"
        );
        assert!(
            !media.join("pipe1/task1/video.mp4").exists(),
            "cancel must not write a video artifact"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn mcp_initialize_handshake_parses_server_info_from_stub() {
        let http = StubHttp::new().queue_post(Ok((
            200,
            json!({
                "jsonrpc": "2.0", "id": 1,
                "result": { "protocolVersion": "2025-06-18",
                            "serverInfo": { "name": "WanGP", "version": "1.30.0" } }
            }),
        )));
        let result = crate::generation::mcp::initialize(
            &http,
            "http://127.0.0.1:8765/mcp",
            crate::generation::mcp::DEFAULT_PROTOCOL_VERSION,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(result["serverInfo"]["name"], "WanGP");
        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["method"], "initialize");
        assert_eq!(bodies[0]["params"]["protocolVersion"], "2025-06-18");
    }

    #[tokio::test]
    async fn mcp_t2v_generate_writes_output_json_from_stub_http() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap(); // db_with_slots returns an uncreated root
        let source = media.join("mcp-source.mp4");
        std::fs::write(&source, b"fake-mcp-artifact").unwrap();
        let artifact = source.to_string_lossy().to_string();
        let http = Arc::new(StubHttp::new()
            .queue_post(Ok((
                200,
                json!({
                    "jsonrpc": "2.0", "id": 1,
                    "result": { "protocolVersion": "2025-06-18",
                                "serverInfo": { "name": "WanGP", "version": "1.30.0" } }
                }),
            )))
            .queue_post(Ok((
                200,
                json!({
                    "jsonrpc": "2.0", "id": 2,
                    "result": {
                        "structuredContent": {
                            "status": "done", "job_id": "job-mcp-1",
                            "generated_files": [artifact]
                        },
                        "content": [{ "type": "text", "text": "{}" }],
                        "isError": false
                    }
                }),
            ))));
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = {
            let mut i = video_input(&media);
            i.prompt = "video prompt".into();
            i.upstream.clear(); // t2v — no image input
            i.video_spec = Some(mcp_spec());
            i
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("mcp t2v should succeed");
        assert!(out.local_path.ends_with("video.mp4"));
        assert!(std::path::Path::new(&out.local_path).is_file());
        let out_json: Value =
            serde_json::from_str(&std::fs::read_to_string(media.join("pipe1/task1/output.json")).unwrap())
                .unwrap();
        assert_eq!(out_json["status"], "done");
        assert_eq!(out_json["model"], "ti2v_2_2");
        assert_eq!(out_json["providerTaskId"], "job-mcp-1");
        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "initialize handshake + one JSON-RPC tools/call for t2v");
        assert_eq!(bodies[0]["method"], "initialize");
        assert_eq!(bodies[1]["method"], "tools/call");
        assert_eq!(bodies[1]["params"]["name"], "wangp_generate");
        assert_eq!(bodies[1]["params"]["arguments"]["wait"], true);
        let st = &bodies[1]["params"]["arguments"]["settings"];
        assert_eq!(st["prompt"], "video prompt");
        assert_eq!(st["model_type"], "ti2v_2_2");
        assert_eq!(st["seed"], 42);
        assert_eq!(st["video_length"], 121);
        assert!(st.get("image_start").is_none(), "t2v must not send image_start");
        drop(bodies);
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn mcp_i2v_remote_media_fails_actionably_without_a_call() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(StubHttp::new().queue_post(Ok((
            200,
            json!({
                "jsonrpc": "2.0", "id": 1,
                "result": { "protocolVersion": "2025-06-18",
                            "serverInfo": { "name": "WanGP", "version": "1.30.0" } }
            }),
        ))));
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = {
            let mut i = video_input(&media); // upstream primary = https://cdn.test/k1.png
            i.video_spec = Some(mcp_spec());
            i
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect_err("remote image media must fail for MCP i2v");
        assert!(err.contains("authorized local image"), "{err}");
        assert!(
            !http
                .posted_bodies
                .lock()
                .unwrap()
                .iter()
                .any(|b| b["method"] == "tools/call"),
            "no generate call may fire on un-uploadable media (initialize is expected)"
        );
        let _ = std::fs::remove_dir_all(&media);
    }

    // ── WanGP v2.1 chunked-upload flow (StubHttp) ──────────────────────────

    fn mcp_init_result() -> Value {
        json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "protocolVersion": "2025-06-18",
                        "serverInfo": { "name": "WanGP", "version": "1.30.0" } }
        })
    }

    fn mcp_tool_result(payload: Value) -> Value {
        json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {
                "structuredContent": payload,
                "content": [{ "type": "text", "text": "{}" }],
                "isError": false
            }
        })
    }

    /// One upstream with a REMOTE primary and a readable LOCAL mirror. This
    /// is the generated-piece shape the old selection logic mishandled.
    fn mcp_i2v_input(media: &std::path::Path, local: &std::path::Path) -> EngineInput {
        let mut input = video_input(media);
        input.video_spec = Some(mcp_spec());
        input.upstream = vec![UpstreamOutput {
            source_id: "k1".into(),
            kind: "keyframe".into(),
            primary: "https://cdn.test/k1.png".into(),
            local_path: local.to_string_lossy().into_owned(),
        }];
        input
    }

    #[tokio::test]
    async fn mcp_i2v_local_and_remote_keyframe_uses_local_copy() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let local = media.join("kf-local.png");
        let keyframe_bytes = b"fake-keyframe";
        std::fs::write(&local, keyframe_bytes).unwrap();
        let artifact = media.join("mcp-source.mp4");
        std::fs::write(&artifact, b"fake-mcp-artifact").unwrap();

        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, mcp_init_result())))
                // create_file_upload -> token
                .queue_post(Ok((200, mcp_tool_result(json!({ "token": "tok-1" })))))
                // upload_chunk -> ok
                .queue_post(Ok((200, mcp_tool_result(json!({ "ok": true })))))
                // finish_upload -> the ref that goes into image_start
                .queue_post(Ok((200, mcp_tool_result(json!({
                    "path": "@outputs/kf-1.png", "media_id": "media-1"
                })))))
                // generate -> artifact
                .queue_post(Ok((200, mcp_tool_result(json!({
                    "status": "done", "job_id": "job-mcp-i2v",
                    "generated_files": [artifact.to_string_lossy().to_string()]
                }))))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = mcp_i2v_input(&media, &local);
        let cancel = Arc::new(AtomicBool::new(false));
        let out = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect("local keyframe must be uploaded and generation succeed");
        assert!(out.local_path.ends_with("video.mp4"));
        assert!(std::path::Path::new(&out.local_path).is_file());

        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 5, "initialize + create + chunk + finish + generate");
        assert_eq!(bodies[0]["method"], "initialize");
        // 1. create: bare sanitized filename + decoded size, never a path.
        assert_eq!(bodies[1]["params"]["name"], "wangp_session");
        assert_eq!(bodies[1]["params"]["arguments"]["action"], "create_file_upload");
        let create_args = &bodies[1]["params"]["arguments"]["arguments"];
        assert_eq!(create_args["filename"], "kf-local.png");
        assert_eq!(create_args["size_bytes"], keyframe_bytes.len());
        assert!(create_args.get("path").is_none(), "no raw filesystem path on the wire");
        // 2. chunk: token + byte offset + base64 of the LOCAL file.
        assert_eq!(bodies[2]["params"]["arguments"]["action"], "upload_chunk");
        let chunk_args = &bodies[2]["params"]["arguments"]["arguments"];
        assert_eq!(chunk_args["token"], "tok-1");
        assert_eq!(chunk_args["offset"], 0);
        use base64::Engine as _;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(chunk_args["data_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(decoded, keyframe_bytes.to_vec());
        // 3. finish: token only; 4. generate uses the returned ref.
        assert_eq!(bodies[3]["params"]["arguments"]["action"], "finish_upload");
        assert_eq!(bodies[3]["params"]["arguments"]["arguments"]["token"], "tok-1");
        assert_eq!(bodies[4]["params"]["name"], "wangp_generate");
        let st = &bodies[4]["params"]["arguments"]["settings"];
        assert_eq!(st["image_start"], "@outputs/kf-1.png");
        // The remote primary was never sent anywhere.
        let all = serde_json::to_string(&*bodies).unwrap();
        assert!(!all.contains("cdn.test"), "remote primary must never ship: {all}");
        drop(bodies);
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn mcp_i2v_missing_upload_token_fails_without_generate_call() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let local = media.join("kf-local.png");
        std::fs::write(&local, b"fake-keyframe").unwrap();
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, mcp_init_result())))
                // create returns no token.
                .queue_post(Ok((200, mcp_tool_result(json!({ "status": "pending" }))))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = mcp_i2v_input(&media, &local);
        let cancel = Arc::new(AtomicBool::new(false));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect_err("missing token must fail");
        assert!(err.contains("no upload token"), "{err}");
        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "no chunk/finish/generate after a missing token");
        drop(bodies);
        let _ = std::fs::remove_dir_all(&media);
    }

    #[tokio::test]
    async fn mcp_i2v_missing_finish_ref_fails_without_generate_call() {
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        std::fs::create_dir_all(&media).unwrap();
        let local = media.join("kf-local.png");
        std::fs::write(&local, b"fake-keyframe").unwrap();
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, mcp_init_result())))
                .queue_post(Ok((200, mcp_tool_result(json!({ "token": "tok-1" })))))
                .queue_post(Ok((200, mcp_tool_result(json!({ "ok": true })))))
                // finish returns no reference.
                .queue_post(Ok((200, mcp_tool_result(json!({ "status": "done" }))))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = mcp_i2v_input(&media, &local);
        let cancel = Arc::new(AtomicBool::new(false));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect_err("missing finish reference must fail");
        assert!(err.contains("no media reference"), "{err}");
        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 4, "initialize + create + chunk + finish, no generate");
        drop(bodies);
        let _ = std::fs::remove_dir_all(&media);
    }

    /// The owner's observed WanGP failure, verbatim: `--offline` lacks the
    /// umt5 tokenizer file, so the job fails before diffusion. The JSON-RPC
    /// call itself succeeds and the job is `done`, but `status: error` +
    /// `result.success: false` carry the real cause in `errors[0].message` and
    /// there is NO generated_files. The engine must surface that text and
    /// must not fall through to artifact discovery / a download call.
    #[tokio::test]
    async fn mcp_t2v_job_error_surfaces_wangp_message_without_artifact_lookup() {
        const OFFLINE_ERROR: &str =
            "special_tokens_map.json is missing and WanGP runs offline (--offline)...";
        let failed_payload = json!({
            "status": "error",
            "done": true,
            "job_id": "job-offline-1",
            "result": {
                "success": false,
                "artifacts": [],
                "errors": [
                    { "message": OFFLINE_ERROR, "stage": "generation" },
                    { "message": "second error must not win", "stage": "queue" }
                ],
                "failed_tasks": 1,
                "gallery_items": [],
                "successful_tasks": 0,
                "total_tasks": 1
            }
        });
        let (db, media) = db_with_slots("sk-image-key", "sk-video-key").await;
        let http = Arc::new(
            StubHttp::new()
                .queue_post(Ok((200, mcp_init_result())))
                .queue_post(Ok((200, mcp_tool_result(failed_payload)))),
        );
        let engine = engine_with(db, media.clone(), http.clone(), [0, 0, 0]);
        let input = {
            let mut i = video_input(&media);
            i.prompt = "video prompt".into();
            i.upstream.clear(); // t2v — no image input
            i.video_spec = Some(mcp_spec());
            i
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let err = engine
            .run(&input, &cancel, &|_p| {}, &|_line| {})
            .await
            .expect_err("a failed WanGP job must fail the generation");
        assert!(err.contains(OFFLINE_ERROR), "verbatim WangGP cause missing: {err}");
        assert!(
            !err.contains("no generated_files"),
            "must not degrade into the artifact error: {err}"
        );
        let bodies = http.posted_bodies.lock().unwrap();
        assert_eq!(
            bodies.len(),
            2,
            "initialize + generate only — failure short-circuits before artifact lookup"
        );
        assert!(
            !bodies
                .iter()
                .any(|b| b["params"]["arguments"]["action"] == "create_file_download"),
            "no artifact/download call may fire on a failed job"
        );
        drop(bodies);
        let _ = std::fs::remove_dir_all(&media);
    }
}
