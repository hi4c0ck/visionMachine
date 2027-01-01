use crate::AppState;
use serde::Deserialize;
use sqlx::Row;
use tauri::State;

// ── Request/Response types ───────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct SaveInput {
    pub session_id: String,
    pub name: String,
    pub pipes: Vec<serde_json::Value>,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default)]
    pub resolution: Option<String>,
    #[serde(default)]
    pub orientation: Option<String>,
    /// 0012: video-normalization crop mode (default "center").
    #[serde(default, alias = "cropMode")]
    pub crop_mode: Option<String>,
    /// 0012: optional custom session target size (both must be present to apply).
    #[serde(default, alias = "customWidth")]
    pub custom_width: Option<u32>,
    #[serde(default, alias = "customHeight")]
    pub custom_height: Option<u32>,
    /// 0012: explicit video aspect-ratio override (model `limits.ratios` entry).
    #[serde(default, alias = "videoRatio")]
    pub video_ratio: Option<String>,
    #[serde(default, alias = "totalGeneratedFrames")]
    pub total_generated_frames: Option<u32>,
    /// T5.4.1a §3: the optional CANONICAL exact project fps as a rational
    /// `fps_num / fps_den` pair (e.g. 30000/1001 = 29.97). Absent on legacy
    /// saves (the integer `fps` above stays the fallback). Only one of the two
    /// may be set when the other is absent; both are carried when the owner
    /// chooses a fractional project rate.
    #[serde(default, alias = "fpsNum")]
    pub fps_num: Option<u32>,
    #[serde(default, alias = "fpsDen")]
    pub fps_den: Option<u32>,
}

fn default_fps() -> u32 {
    24
}

// ── R7 Cut-tab slice: its OWN piece ──────────────────────────────────────
// The final-cut model (per-pipe source ranges, junction transitions, session
// level sound lanes, verify/archive state) is a separate save piece: the Cut
// tab reads/writes it through these two commands, and the pipe save path above
// NEVER touches it. This keeps the Cut data out of the composer `config_json`
// blob and out of the session object that undo/redo `structuredClone()`s —
// a live Svelte $state sidecar routed through the shared session object is not
// cloneable (DataCloneError), so a dedicated piece is the root fix, not a
// JSON-band-aid on the store boundary (owner decision 2026-12-21: "save by
// pieces").

/// The Cut slice's generic payload. The SHAPE is owned by the frontend
/// (`SessionFinalCut`); Rust round-trips it as a JSON document. Tauri's
/// `invoke` serializes command arguments through JSON (a $state proxy reads
/// cleanly) — NOT `structuredClone` — so a reactive sidecar crosses into the
/// backend without the clone the shared-session history path would hit.
#[derive(Debug, Deserialize)]
pub struct SaveFinalCutInput {
    pub session_id: String,
    #[serde(default, alias = "cut")]
    pub cut: Option<serde_json::Value>,
}

/// Read a session's final-cut slice. Returns the stored JSON document, or null
/// when the session has not arranged a Cut yet (the CutPanel re-seeds defaults
/// from the pipes).
#[tauri::command]
pub async fn get_final_cut(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let db = &state.db.lock().await;
    let raw = db.get_final_cut(&session_id).await.map_err(|e| e.to_string())?;
    match raw {
        Some(s) => s
            .parse::<serde_json::Value>()
            .map_err(|e| format!("parse final_cut_json: {e}")),
        None => Ok(serde_json::Value::Null),
    }
}

/// Write (upsert) a session's final-cut slice as a separate piece. A `null`
/// cut clears the slice (an untouched session); a composer row is created on
/// demand so arranging a Cut before the first pipe save never fails.
#[tauri::command]
pub async fn save_final_cut(
    input: SaveFinalCutInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let db = &state.db.lock().await;
    let payload = match input.cut {
        Some(v) if !v.is_null() => Some(v.to_string()),
        _ => None,
    };
    db.save_final_cut(&input.session_id, payload.as_deref())
        .await
        .map_err(|e| e.to_string())
}

// ── R7 mastering / composition preset: its OWN piece (0015) ──
// The mastering / sound-engineering settings (target LUFS, bus compressor,
// true-peak limiter, per-lane EQ shelves, stereo) are a separate save piece:
// the Cut tab reads/writes them through these two commands, and the pipe +
// final-cut paths above NEVER touch them. Keeps them out of the composer
// config_json blob and out of the session object that undo/redo
// structuredClone()s — same "save by pieces" rule as the final-cut slice.

/// The mastering preset's generic payload. The SHAPE is owned by the frontend
/// (a `CompositionPreset` document); Rust round-trips it as a JSON document.
#[derive(Debug, Deserialize)]
pub struct SaveCompositionPresetInput {
    pub session_id: String,
    #[serde(default, alias = "preset")]
    pub preset: Option<serde_json::Value>,
}

/// Read a session's mastering / composition preset. Returns the stored JSON
/// document, or null when the session has no stored preset yet (the UI
/// re-seeds sensible mastering defaults).
#[tauri::command]
pub async fn get_composition_preset(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let db = &state.db.lock().await;
    let raw = db
        .get_composition_preset(&session_id)
        .await
        .map_err(|e| e.to_string())?;
    match raw {
        Some(s) => s
            .parse::<serde_json::Value>()
            .map_err(|e| format!("parse composition_preset_json: {e}")),
        None => Ok(serde_json::Value::Null),
    }
}

/// Write (upsert) a session's mastering / composition preset as a separate
/// piece. A `null` preset clears the piece (an untouched session); a composer
/// row is created on demand so arranging mastering before the first pipe save
/// never fails.
#[tauri::command]
pub async fn save_composition_preset(
    input: SaveCompositionPresetInput,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let db = &state.db.lock().await;
    let payload = match input.preset {
        Some(v) if !v.is_null() => Some(v.to_string()),
        _ => None,
    };
    db.save_composition_preset(&input.session_id, payload.as_deref())
        .await
        .map_err(|e| e.to_string())
}

// ── Commands ─────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn get_composer(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let db = &state.db.lock().await;
    let composer = db
        .get_composer(&session_id)
        .await
        .map_err(|e| e.to_string())?;

    let pipes: Vec<serde_json::Value> = composer
        .pipes
        .iter()
        .map(|p| serde_json::to_value(p).unwrap_or_default())
        .collect();

    // The on-disk media tree lives under the owning project's directory_path,
    // so the frontend needs it to locate generated image logs for backfill.
    let directory_path: Option<String> = sqlx::query(
        "SELECT p.directory_path FROM sessions s \
          JOIN projects p ON p.id = s.project_id WHERE s.id = ?",
    )
    .bind(&session_id)
    .fetch_optional(&db.pool)
    .await
    .ok()
    .flatten()
    .and_then(|r| r.try_get::<Option<String>, _>(0).ok().flatten());
    let directory_path = directory_path.unwrap_or_default();

    Ok(serde_json::json!({
        "id": composer.id,
        "sessionId": composer.session_id,
        "name": composer.name,
        "pipes": pipes,
        "fps": composer.fps,
        // T5.4.1a §3: the canonical rational project fps (the CUT time-math
        // authority when present; `fps/1` when absent). Exposed so the
        // frontend session store can round-trip the exact value and drive the
        // ProjectTimebase instead of the legacy integer `fps`.
        "fpsNum": composer.fps_num,
        "fpsDen": composer.fps_den,
        "resolution": composer.resolution,
        "orientation": composer.orientation,
        "cropMode": composer.crop_mode,
        "customWidth": composer.custom_width,
        "customHeight": composer.custom_height,
        "videoRatio": composer.video_ratio,
        "totalGeneratedFrames": composer.total_generated_frames,
        // Session-level composed video artifact (persisted by the compose
        // writer paths; re-opened sessions re-attach it in the tool panel).
        "sessionVideoPath": composer.session_video_path,
        // Item 10: the signed boundary map the video was composed with —
        // the playhead→pipe layout subtracts these trims (trim-aware starts).
        "sessionVideoOverlap": composer.session_video_overlap,
        "directoryPath": directory_path,
    }))
}

#[tauri::command]
pub async fn save_composer(input: SaveInput, state: State<'_, AppState>) -> Result<(), String> {
    let db = &state.db.lock().await;

    // Convert JSON pipes to typed Pipes
    let pipes: Vec<crate::models::Pipe> = input
        .pipes
        .iter()
        .map(|p| serde_json::from_value(p.clone()).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;

    // Preserve existing composer id when one is already stored for this session
    let existing = db.get_composer(&input.session_id).await.ok();
    let composer = crate::models::ComposerConfig {
        id: existing
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        session_id: input.session_id.clone(),
        name: input.name,
        pipes,
        fps: input.fps,
        resolution: input.resolution.unwrap_or_else(|| "720p".to_string()),
        orientation: input
            .orientation
            .unwrap_or_else(|| "horizontal".to_string()),
        // 0012: crop/custom fall back to the existing blob so a legacy save
        // (which omits these keys) never wipes an already-set target.
        crop_mode: input
            .crop_mode
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| {
                existing
                    .as_ref()
                    .map(|e| e.crop_mode.clone())
                    .unwrap_or_else(crate::models::composer::default_crop_mode)
            }),
        custom_width: input.custom_width.or_else(|| existing.as_ref().and_then(|e| e.custom_width)),
        custom_height: input.custom_height.or_else(|| existing.as_ref().and_then(|e| e.custom_height)),
        video_ratio: input.video_ratio.or_else(|| existing.as_ref().and_then(|e| e.video_ratio.clone())),
        total_generated_frames: input.total_generated_frames.unwrap_or(0),
        // T5.4.1a §3: the canonical rational fps pair. Additive + preserve:
        // an absent pair keeps the existing blob's pair (never wiped by a
        // legacy save that doesn't carry the new keys); a present pair wins.
        fps_num: input.fps_num.or_else(|| existing.as_ref().and_then(|e| e.fps_num)),
        fps_den: input.fps_den.or_else(|| existing.as_ref().and_then(|e| e.fps_den)),
        // Preserve the session-level composed artifact so a pipe re-save
        // (which the frontend's saveSession triggers on any composer change)
        // never wipes the session-video path.
        session_video_path: existing
            .as_ref()
            .and_then(|e| e.session_video_path.clone()),
        // Item 10: preserve the composed video's boundary map like the path.
        session_video_overlap: existing
            .as_ref()
            .and_then(|e| e.session_video_overlap.clone()),
        created_at: None,
        updated_at: None,
    };

    db.save_composer(&composer).await.map_err(|e| e.to_string())
}
