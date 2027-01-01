use super::db::Database;
use crate::models::{ComposerConfig, Pipe};
use chrono::Utc;

impl Database {
    // ── Composer CRUD (JSON blob storage) ────────────────────────────────────────

    pub async fn get_composer(&self, session_id: &str) -> Result<ComposerConfig, String> {
        use sqlx::Row;

        let row = sqlx::query(
            "SELECT id, session_id, name, config_json, created_at, updated_at FROM composers WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        match row {
            Some(row) => {
                let config_json: String = row.get("config_json");
                let mut config: ComposerConfig = serde_json::from_str(&config_json)
                    .map_err(|e| format!("Failed to parse composer config: {}", e))?;
                // Invariant: the composer's id is the session's id — the
                // frontend keys session objects by it. Normalize here so
                // legacy rows that carried a stray uuid self-heal on read
                // instead of orphaning the session from its load path.
                config.id = session_id.to_string();
                // The sessions table is authoritative for the display name:
                // a rename goes through update_session (sessions.name),
                // while this row's embedded name only catches up on the
                // next save_composer. Without the override, re-selecting a
                // renamed session re-hydrated the store/tree from the stale
                // composer name and the rename visibly reverted. (Missing
                // session row — an orphaned composer — keeps the composer's
                // own name.)
                let session_name: Option<String> =
                    sqlx::query("SELECT name FROM sessions WHERE id = ?")
                        .bind(session_id)
                        .fetch_optional(&self.pool)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|r| r.try_get::<String, _>("name").ok());
                if let Some(name) = session_name {
                    config.name = name;
                }
                Ok(config)
            }
            None => {
                // Read from sessions.pipes_json without creating a composer entry
                use sqlx::Row;
                match sqlx::query(
                    "SELECT name, pipes_json, fps, resolution, orientation, total_generated_frames FROM sessions WHERE id = ?",
                )
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| e.to_string())?
                {
                    Some(row) => {
                        let session_name: String = row.get("name");
                        let pipes_json: Option<String> = row.get("pipes_json");
                        let fps: u32 = row
                            .try_get("fps")
                            .ok()
                            .flatten()
                            .unwrap_or(24);
                        let resolution: String = row
                            .try_get("resolution")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "720p".to_string());
                        let orientation: String = row
                            .try_get("orientation")
                            .ok()
                            .flatten()
                            .unwrap_or_else(|| "horizontal".to_string());
                        let total_generated_frames: u32 = row
                            .try_get("total_generated_frames")
                            .ok()
                            .flatten()
                            .unwrap_or(0);

                        let pipes = if let Some(pj) = pipes_json {
                            serde_json::from_str::<Vec<serde_json::Value>>(&pj)
                                .ok()
                                .unwrap_or_default()
                                .into_iter()
                                .map(|v| {
                                    serde_json::from_value::<Pipe>(v.clone())
                                        .unwrap_or_else(|e| {
                                            eprintln!("[composer_db] pipes_json row parse failed ({}); using default pipe: {v:?}", e);
                                            Pipe::new("unknown", 121)
                                        })
                                })
                                .collect()
                        } else {
                            vec![Pipe::new("Pipe 1", 121)]
                        };

                        // Return composer WITHOUT saving - just read-only fallback
                        Ok(ComposerConfig {
                            id: session_id.to_string(),
                            session_id: session_id.to_string(),
                            name: session_name,
                            pipes,
                            fps,
                            resolution,
                            orientation,
                            crop_mode: crate::models::composer::default_crop_mode(),
                            custom_width: None,
                            custom_height: None,
                            video_ratio: None,
                            total_generated_frames,
                            session_video_path: None,
                            session_video_overlap: None,
                            fps_num: None,
                            fps_den: None,
                            created_at: None,
                            updated_at: None,
                        })
                    }
                    None => {
                        // No session found, return empty composer
                        Ok(ComposerConfig::new(session_id, "Untitled Composer"))
                    }
                }
            }
        }
    }

    pub async fn save_composer(&self, composer: &ComposerConfig) -> Result<(), String> {
        use sqlx::Row;

        // First check if exists
        let existing = sqlx::query("SELECT id FROM composers WHERE session_id = ?")
            .bind(&composer.session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        let config_json = serde_json::to_string(composer)
            .map_err(|e| format!("Failed to serialize composer: {}", e))?;
        let now = Utc::now();

        if let Some(row) = existing {
            let id: String = row.get(0);
            sqlx::query("UPDATE composers SET config_json = ?, updated_at = ? WHERE id = ?")
                .bind(&config_json)
                .bind(&now)
                .bind(&id)
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            sqlx::query(
                "INSERT INTO composers (id, session_id, name, config_json, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&composer.session_id)
            .bind(&composer.name)
            .bind(&config_json)
            .bind(&now)
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        }

        Ok(())
    }

    // ── R7 Cut-tab slice: its OWN piece, not inside the pipes blob ────────
    // The final-cut model (per-pipe source ranges, junction transitions,
    // session-level sound lanes, verify/archive state) is stored as a
    // separate column so the Cut data never rides the `config_json` pipes
    // blob or the session object that undo/redo `structuredClone()`s. A Svelte
    // $state proxy routed through the shared session object is not
    // structuredClone-able (DataCloneError) — a dedicated piece avoids that
    // class of bug entirely (owner decision 2026-12-21).

    /// Read the session's final-cut slice as the raw JSON document the
    /// frontend owns. `None` when the session has no stored cut yet.
    pub async fn get_final_cut(&self, session_id: &str) -> Result<Option<String>, String> {
        use sqlx::Row;
        let row = sqlx::query("SELECT final_cut_json FROM composers WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        match row {
            Some(r) => Ok(r.try_get::<Option<String>, _>("final_cut_json").ok().flatten()),
            None => Ok(None),
        }
    }

    /// Write (upsert) the session's final-cut slice as a separate piece. A
    /// composer row is created on demand (the same fallback shape `get_composer`
    /// uses) so a cut can exist before the first pipe save. `None` clears the
    /// slice (an untouched session).
    pub async fn save_final_cut(&self, session_id: &str, cut: Option<&str>) -> Result<(), String> {
        use sqlx::Row;
        let existing = sqlx::query("SELECT id FROM composers WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        let now = Utc::now();
        if let Some(row) = existing {
            let id: String = row.get(0);
            sqlx::query("UPDATE composers SET final_cut_json = ?, updated_at = ? WHERE id = ?")
                .bind(cut)
                .bind(&now)
                .bind(&id)
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        } else {
            // No composer row yet: create a minimal one (the pipes blob stays
            // empty — the pipe save path fills it in). A new session that
            // only ever arranged a Cut must not 500 on the first save.
            sqlx::query(
                "INSERT INTO composers (id, session_id, name, config_json, final_cut_json, created_at, updated_at) \
                 VALUES (?, ?, 'Untitled', '{}', ?, ?, ?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(session_id)
            .bind(cut)
            .bind(&now)
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // ── R7 mastering / composition preset slice: its OWN piece (0015) ──
    // Mirrors the final-cut slice above: a dedicated column read/written
    // through its own commands, kept out of the config_json blob and the
    // session object undo/redo structuredClone()s.

    /// Read the session's mastering / composition preset as the raw JSON
    /// document the frontend owns. `None` when the session has no stored
    /// preset yet (the UI re-seeds defaults).
    pub async fn get_composition_preset(&self, session_id: &str) -> Result<Option<String>, String> {
        use sqlx::Row;
        let row = sqlx::query("SELECT composition_preset_json FROM composers WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        match row {
            Some(r) => Ok(r.try_get::<Option<String>, _>("composition_preset_json").ok().flatten()),
            None => Ok(None),
        }
    }

    /// Write (upsert) the session's mastering / composition preset as a
    /// separate piece. A composer row is created on demand (same fallback
    /// shape as `save_final_cut`) so a preset can exist before the first
    /// pipe save. `None` clears the preset (an untouched session).
    pub async fn save_composition_preset(
        &self,
        session_id: &str,
        preset: Option<&str>,
    ) -> Result<(), String> {
        use sqlx::Row;
        let existing = sqlx::query("SELECT id FROM composers WHERE session_id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        let now = Utc::now();
        if let Some(row) = existing {
            let id: String = row.get(0);
            sqlx::query(
                "UPDATE composers SET composition_preset_json = ?, updated_at = ? WHERE id = ?",
            )
            .bind(preset)
            .bind(&now)
            .bind(&id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        } else {
            sqlx::query(
                "INSERT INTO composers (id, session_id, name, config_json, composition_preset_json, created_at, updated_at) \
                 VALUES (?, ?, 'Untitled', '{}', ?, ?, ?)",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(session_id)
            .bind(preset)
            .bind(&now)
            .bind(&now)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    // ── Helper functions ─────────────────────────────────────────────────────────

    pub async fn get_pipe(&self, session_id: &str, pipe_id: &str) -> Result<Option<Pipe>, String> {
        let composer = self.get_composer(session_id).await?;
        Ok(composer.pipes.iter().find(|p| p.id == pipe_id).cloned())
    }

    pub async fn list_pipes(&self, session_id: &str) -> Result<Vec<Pipe>, String> {
        let composer = self.get_composer(session_id).await?;
        Ok(composer.pipes)
    }

    /// Find a composer that contains the given pipe_id by searching all sessions.
    /// Note: This is a simplified lookup. In production, pass session_id directly.
    pub async fn find_composer_by_pipe_id(&self, pipe_id: &str) -> Result<ComposerConfig, String> {
        // We need to search through all composers to find one containing this pipe
        // Since we don't have a list_all_composers method, we return an error
        // and let the caller handle it appropriately.
        // For now, we'll use an empty session_id which will create a new composer if not exists.
        // The actual lookup should be done by the frontend passing session_id.
        use sqlx::Row;

        let rows = sqlx::query("SELECT session_id FROM composers")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        for row in rows {
            let session_id: String = row.get("session_id");
            if let Ok(composer) = self.get_composer(&session_id).await {
                if composer.pipes.iter().any(|p| p.id == pipe_id) {
                    return Ok(composer);
                }
            }
        }

        Err(format!("Pipe {} not found in any composer", pipe_id))
    }
}
