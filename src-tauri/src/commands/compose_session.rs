//! Session video composition + last-frame extraction (R7 decomposed out of
//! the commands/generation.rs god file). Same Tauri-command layer; the
//! split is mechanical - these three commands + their helpers form the
//! fattest self-contained cluster (A5: pipes' last-gen videos -> one file).
//!
//! Commands: extract_pipe_last_frame, compose_session_video,
//! cancel_session_video_composition.
//!
//! Cross-module refs (arch_gate-legal: same-layer or downward):
//! - crate::commands::generation::{resolve_media_root} (sibling, pub(crate))
//! - crate::commands::session_images::to_data_uri (sibling, pub(crate))
//! - crate::generation::{compose_session_video, extract_last_frame, ...} (downward)

use serde::Deserialize;
use tauri::{AppHandle, Emitter, State};

use crate::AppState;
use crate::commands::generation::resolve_media_root;
use crate::commands::session_images::to_data_uri;
use crate::generation::{
    FfmpegAvailability, BOUNDARY_TRIM_FRAMES, ComposeError, SourceVideo, safe_session_name,
};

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
pub(crate) fn composition_error(code: &str, message: impl Into<String>, details: serde_json::Value) -> String {
    serde_json::json!({
        "code": code,
        "message": message.into(),
        "details": details,
    })
    .to_string()
}

pub(crate) fn map_composition_error(error: ComposeError) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
