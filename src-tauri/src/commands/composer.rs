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
    /// Final-cut sidecar (R7 Cut tab, CUT1 form). Generic JSON round-trip —
    /// the shape is owned by the frontend (`SessionFinalCut`). Absent on a
    /// save that doesn't carry it (a legacy/pipe-only re-save) → the
    /// existing blob's value is preserved, mirroring session_video_path.
    #[serde(default, alias = "sessionFinalCut")]
    pub session_final_cut: Option<serde_json::Value>,
}

fn default_fps() -> u32 {
    24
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
        // Final-cut sidecar (R7 Cut tab, CUT1 form): generic JSON round-trip
        // — the shape is owned by the frontend (SessionFinalCut).
        "sessionFinalCut": composer.session_final_cut,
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
        // Final-cut sidecar: the frontend owns it (the Cut tab sends it on
        // compose/verify); an explicit null clears it, otherwise fall back to
        // the existing blob's value so a pipe re-save never wipes it.
        session_final_cut: match input.session_final_cut {
            Some(v) => Some(v),
            None => existing.as_ref().and_then(|e| e.session_final_cut.clone()),
        },
        created_at: None,
        updated_at: None,
    };

    db.save_composer(&composer).await.map_err(|e| e.to_string())
}
