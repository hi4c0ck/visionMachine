//! Media-proxy backfill + L3 video-download reheal (R7 decomposed out of
//! the commands/generation.rs god file). Same Tauri-command layer; the
//! split is mechanical - these two commands + their private helpers form a
//! self-contained cluster. Re-exported from commands/generation.rs so the
//! lib.rs registry (commands::generation::backfill_media_proxies, ...)
//! and this module's media_roots consumers keep resolving unchanged.
//!
//! Cross-module refs (all arch_gate-legal: same-layer commands/* or
//! downward generation/models):
//! - super::generation::{resolve_media_root, sanitize_dir_name} (sibling)
//! - crate::generation::{safe_session_name, resolve_ffmpeg, ...} (downward)

use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::State;

use crate::AppState;
use crate::commands::generation::{resolve_media_root, sanitize_dir_name};
use crate::generation::{safe_session_name};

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
                .map(|v| crate::models::settings::normalize_settings(&v).providers.video.api_key)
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
pub(crate) async fn media_roots(db: &crate::storage::db::Database) -> Vec<std::path::PathBuf> {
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
