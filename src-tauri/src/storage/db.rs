use sqlx::{sqlite::SqlitePool, Row};
use uuid::Uuid;

#[derive(Clone)]
pub struct Database {
    pub pool: SqlitePool,
    /// Local file path behind the pool (set by `Database::new`); used by the
    /// 0012 pre-migration backup. `None` for pool-only constructions (tests).
    db_file_path: Option<String>,
}

/// Pure prune selection for `visionmachine.db.bak-<ts>` files: given the
/// backup filenames present in a directory, return the ones to delete so
/// the newest 5 (by name — the `<ts>` suffix sorts chronologically) remain.
pub(crate) fn backup_prune_candidates(names: &[String]) -> Vec<String> {
    let mut sorted: Vec<String> = names.to_vec();
    sorted.sort();
    if sorted.len() <= 5 {
        return Vec::new();
    }
    let excess = sorted.len() - 5;
    sorted[..excess].to_vec()
}

impl Database {
    /// Create from an existing pool (for sync initialization)
    pub fn from_pool(pool: SqlitePool) -> Self {
        Self {
            pool,
            db_file_path: None,
        }
    }

    /// Create a new database connection (async - use during setup)
    pub async fn new(path: &str) -> Result<Self, String> {
        if path.contains("..") {
            return Err("Invalid path".to_string());
        }

        // Ensure parent directory exists
        if let Some(parent) = std::path::Path::new(path).parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create directory: {}", e))?;
        }

        // Connect with ?mode=rwc to allow creating/connecting to existing DB
        let pool = SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path))
            .await
            .map_err(|e| format!("Failed to connect to database: {}", e))?;

        // SQLite enforces FKs only when the pragma is ON per-connection.
        // Without it, all ON DELETE CASCADE declarations are inert.
        sqlx::query("PRAGMA foreign_keys = ON")
            .execute(&pool)
            .await
            .map_err(|e| format!("Failed to enable foreign keys: {}", e))?;

        Ok(Self {
            pool,
            db_file_path: Some(path.to_string()),
        })
    }

    /// Path of the DB file behind the pool (`None` for `from_pool`).
    pub(crate) fn db_file_path(&self) -> Option<&str> {
        self.db_file_path.as_deref()
    }

    /// Copy the live DB file next to itself as `visionmachine.db.bak-<ts>`
    /// and return the backup path. Best-effort: `None` when the path is
    /// unknown or the copy fails (callers must never block on this).
    fn backup_db_file(&self) -> Option<std::path::PathBuf> {
        let src = self.db_file_path.as_deref()?;
        let parent = std::path::Path::new(src).parent()?;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = parent.join(format!("visionmachine.db.bak-{ts}"));
        // Best-effort: SQLite's main file at idle is a consistent snapshot,
        // so a plain copy is reliable enough; a failure here must never
        // block startup.
        match std::fs::copy(src, &backup) {
            Ok(_n) => Some(backup),
            Err(e) => {
                log::warn!("[DB] pre-migration backup failed: {e}");
                None
            }
        }
    }

    /// Version-stamped pre-migration backup (S5): the first startup of a
    /// new app version copies the DB aside (`visionmachine.db.bak-<ts>`),
    /// prunes old backups to the newest 5, and records the stamp so later
    /// startups of the same version skip it. Entirely best-effort — logs
    /// and continues on any failure; `migrate()` must never fail here.
    async fn run_backup_stamp(&self) {
        let desired = env!("CARGO_PKG_VERSION");
        let _ = sqlx::query(
            "CREATE TABLE IF NOT EXISTS schema_meta (key TEXT PRIMARY KEY, value TEXT)",
        )
        .execute(&self.pool)
        .await;

        let current: Option<String> = sqlx::query_scalar(
            "SELECT value FROM schema_meta WHERE key = 'backup_stamp'",
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        if current.as_deref() == Some(desired) {
            return;
        }
        if self.db_file_path.is_none() {
            return;
        }
        // Only back up when there is data worth preserving; any query
        // error (e.g. projects table not created yet on a fresh DB) skips.
        let has_rows: bool =
            sqlx::query_scalar("SELECT COUNT(*) > 0 FROM projects")
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
        if !has_rows {
            return;
        }
        let Some(backup) = self.backup_db_file() else {
            return;
        };
        log::info!("[DB] version-stamp backup -> {}", backup.display());

        if let Some(parent) = std::path::Path::new(self.db_file_path.as_deref().unwrap_or(""))
            .parent()
            .map(|d| d.to_path_buf())
        {
            if let Ok(entries) = std::fs::read_dir(&parent) {
                let names: Vec<String> = entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("visionmachine.db.bak-"))
                    .collect();
                for name in backup_prune_candidates(&names) {
                    let _ = std::fs::remove_file(parent.join(&name));
                }
            }
        }

        let _ = sqlx::query(
            "INSERT INTO schema_meta (key, value) VALUES ('backup_stamp', ?) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(desired)
        .execute(&self.pool)
        .await;
    }

    pub async fn migrate(&self) -> Result<(), String> {
        // S5: best-effort version-stamp backup before any migration runs.
        self.run_backup_stamp().await;
        // Run migrations from SQL files - execute each file as a whole
        self.execute_migration_sql(include_str!("../../migrations/0001_create_schema.sql"))
            .await?;
        self.execute_migration_sql(include_str!("../../migrations/0002_composer_schema.sql"))
            .await?;
        self.run_additive_columns().await?;
        self.execute_migration_sql(include_str!(
            "../../migrations/0004_clean_composer_schema.sql"
        ))
        .await?;
        self.execute_migration_sql(include_str!(
            "../../migrations/0005_video_generation_tasks.sql"
        ))
        .await?;
        self.execute_migration_sql(include_str!("../../migrations/0006_settings_and_logs.sql"))
            .await?;
        self.run_additive_generation_group_columns().await?;
        self.execute_migration_sql(include_str!("../../migrations/0010_generation_groups.sql"))
            .await?;
        // 0011 adds a plain column, which hard-fails on databases that
        // already ran it — apply it tolerantly like the other additive columns.
        // 0011 is a plain column ADD; the file documents the shape, and the
        // tolerant application below mirrors `run_additive_*` (duplicate-column
        // errors on already-migrated DBs are ignored).
        self.run_additive_group_source_column().await?;
        self.run_additive_task_columns().await?;
        self.run_additive_session_columns().await?;
        // 0012: session target size + crop normalization columns (additive,
        // tolerant, applied only once per install).
        self.run_additive_session_size_columns().await?;
        // 0013 (S1): soft-delete tombstones on projects/sessions. Additive
        // and tolerant like 0011/0012 — duplicate-column errors on
        // already-migrated DBs are ignored.
        self.run_additive_soft_delete_columns().await?;
        // 0014 (R7 Cut tab): the final-cut slice as its own composer column,
        // read/written through its own commands — additive + tolerant like
        // 0011/0012/0013. Keeps the Cut data out of the config_json blob and
        // the session object undo/redo structuredClone()s.
        self.run_additive_final_cut_columns().await?;
        // 0015 (R7 mastering/composition preset): the mastering settings
        // (target LUFS, bus compressor, true-peak limiter, per-lane EQ
        // shelves, stereo) live in their OWN composer column, read/written
        // through their own commands (get/save_composition_preset).
        // Additive + tolerant like 0014.
        self.run_additive_composition_preset_column().await?;

        log::info!("[DB] All migrations completed");
        Ok(())
    }

    /// Additive session columns (0009): a bare `ALTER TABLE ADD COLUMN` in a
    /// migration file hard-fails on databases that already ran it, so apply
    /// it tolerantly like the other additive columns (duplicate-column
    /// errors ignored).
    async fn run_additive_generation_group_columns(&self) -> Result<(), String> {
        // The migration table is created below; this additive column is kept
        // tolerant so pre-0010 databases upgrade without a hard failure.
        let _ = sqlx::query("ALTER TABLE generation_logs ADD COLUMN group_id TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    async fn run_additive_session_columns(&self) -> Result<(), String> {
        let _ = sqlx::query("ALTER TABLE sessions ADD COLUMN directory_path TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// 0013 (S1): `deleted_at` tombstones on projects + sessions. A row with
    /// a non-NULL `deleted_at` is in Trash: invisible to list queries,
    /// restorable, and only hard-deleted by the existing cascade deletes
    /// when the user purges from Trash. Tolerant: duplicate-column errors
    /// on already-migrated DBs are ignored.
    async fn run_additive_soft_delete_columns(&self) -> Result<(), String> {
        let _ = sqlx::query("ALTER TABLE projects ADD COLUMN deleted_at TEXT")
            .execute(&self.pool)
            .await;
        let _ = sqlx::query("ALTER TABLE sessions ADD COLUMN deleted_at TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// 0014 (R7 Cut tab): the final-cut slice lives in its OWN column on the
    /// one-row-per-session `composers` table, so the Cut-tab model (per-pipe
    /// source ranges, junction transitions, session-level sound lanes,
    /// verify/archive state) is saved as a separate piece — never inside the
    /// `config_json` pipes blob and never on the session object that undo/redo
    /// `structuredClone()`. Tolerant: duplicate-column errors on
    /// already-migrated DBs are ignored (the composers table already exists by
    /// the time this runs — 0004 creates it).
    async fn run_additive_final_cut_columns(&self) -> Result<(), String> {
        let _ = sqlx::query("ALTER TABLE composers ADD COLUMN final_cut_json TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// 0015 (R7 mastering/composition preset): the mastering settings live in
    /// their OWN composer column (not the final-cut slice, not the pipes blob,
    /// not the session object undo/redo clones). Tolerant: duplicate-column
    /// errors on already-migrated DBs are ignored (the composers table exists
    /// by 0004).
    async fn run_additive_composition_preset_column(&self) -> Result<(), String> {
        let _ = sqlx::query("ALTER TABLE composers ADD COLUMN composition_preset_json TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// 0012: the group-level snapshot of the video-normalization params used
    /// by the last compose (stale-detect, G8). The session target size +
    /// crop mode themselves live in the composer blob (ComposerConfig) — the
    /// same layer as fps/resolution/orientation — so only the
    /// `generation_groups` snapshot columns are added here. Tolerant:
    /// duplicate-column errors on already-migrated DBs are ignored.
    async fn run_additive_session_size_columns(&self) -> Result<(), String> {
        // Product safeguard (post data-loss incident): before the first-ever
        // application of a schema change, copy the live DB next to it so a
        // bad migration can be rolled back by hand while the app is closed.
        // Gated: only when `crop_mode_used` is still absent AND the groups
        // table has rows (a fresh DB has nothing worth preserving).
        let migrated: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info('generation_groups') WHERE name = 'crop_mode_used'",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(1); // read failure -> assume migrated, skip
        if migrated == 0 {
            let has_rows: bool =
                sqlx::query_scalar("SELECT COUNT(*) > 0 FROM generation_groups")
                    .fetch_one(&self.pool)
                    .await
                    .unwrap_or(false);
            if has_rows {
                if let Some(backup) = self.backup_db_file() {
                    log::info!("[DB] backup before 0012 migration -> {}", backup.display());
                }
            }
        }
        let _ = sqlx::query("ALTER TABLE generation_groups ADD COLUMN crop_mode_used TEXT")
            .execute(&self.pool)
            .await;
        let _ = sqlx::query("ALTER TABLE generation_groups ADD COLUMN target_w_used INTEGER")
            .execute(&self.pool)
            .await;
        let _ = sqlx::query("ALTER TABLE generation_groups ADD COLUMN target_h_used INTEGER")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// 0011: group-run source records (`[{pipe_id, task_id, source_path,
    /// order_index}]` as JSON) stored ON the group row so the persisted
    /// row always describes the exact clips its composition used — a
    /// crashed run can never leave a group whose row claims more sources
    /// than it actually staged.
    async fn run_additive_group_source_column(&self) -> Result<(), String> {
        let _ = sqlx::query("ALTER TABLE generation_groups ADD COLUMN sources_json TEXT")
            .execute(&self.pool)
            .await;
        Ok(())
    }

    /// Additive columns for `video_generation_tasks` (migration 0007): a bare
    /// `ALTER TABLE ADD COLUMN` in a migration file hard-fails on databases
    /// that already ran it, so follow the same idempotent pattern as
    /// `run_additive_columns` above — the 0007 file documents the column, the
    /// code applies it tolerantly (duplicate-column errors ignored).
    async fn run_additive_task_columns(&self) -> Result<(), String> {
        let columns = [
            // E1: persist the redacted request-log path so the DB fallback in
            // `get_generation_task` can rebuild the task view after the
            // in-memory registry evicts a terminal task (or after restart).
            "ALTER TABLE video_generation_tasks ADD COLUMN request_log TEXT",
            // 0008: persist the task start timestamp (Unix ms) so the DB
            // fallback can rebuild the live elapsed timer after restart / the
            // registry evicted the task. NULL on pre-0008 rows (frontend
            // shows no timer rather than a bogus value).
            "ALTER TABLE video_generation_tasks ADD COLUMN started_at INTEGER",
        ];

        for sql in columns {
            // Ignore "duplicate column" errors on already-migrated DBs.
            let _ = sqlx::query(sql).execute(&self.pool).await;
        }

        Ok(())
    }

    /// Execute a complete SQL migration file - split by statement boundaries
    async fn execute_migration_sql(&self, sql: &str) -> Result<(), String> {
        // First, strip all comments from the SQL
        let sql_no_comments = Self::strip_all_comments(sql);

        log::info!(
            "[DB] SQL after comment stripping (first 500 chars):\n{}",
            &sql_no_comments[..sql_no_comments.len().min(500)]
        );

        // Split the SQL into individual statements by looking for semicolons
        // that are not inside parentheses
        let mut statements = Vec::new();
        let mut current = String::new();
        let mut paren_depth = 0;

        for line in sql_no_comments.lines() {
            let trimmed = line.trim();

            // Skip empty lines
            if trimmed.is_empty() {
                continue;
            }

            // Process character by character to track parentheses
            for ch in trimmed.chars() {
                match ch {
                    '(' => {
                        paren_depth += 1;
                        current.push(ch);
                    }
                    ')' => {
                        paren_depth -= 1;
                        current.push(ch);
                    }
                    ';' if paren_depth == 0 => {
                        // End of statement
                        if !current.trim().is_empty() {
                            statements.push(current.trim().to_string());
                        }
                        current.clear();
                    }
                    _ => {
                        current.push(ch);
                    }
                }
            }

            // Add newline to preserve formatting
            if !trimmed.is_empty() {
                current.push('\n');
            }
        }

        // Handle any remaining text
        if !current.trim().is_empty() {
            statements.push(current.trim().to_string());
        }

        log::info!(
            "[DB] Parsed {} statements from migration SQL",
            statements.len()
        );

        // Execute each statement
        for stmt in statements {
            if stmt.is_empty() {
                continue;
            }

            log::info!("[DB] Executing: {}", stmt);
            // Audited: statements are parsed from our own static migration
            // files (migrations/*.sql), never from user input.
            let r = sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
                .execute(&self.pool)
                .await;
            if let Err(e) = r {
                log::error!("[DB] Failed to execute: {:?}, error: {}", stmt, e);
                return Err(format!("Migration error: {}", e));
            }
        }

        Ok(())
    }

    /// Strip all SQL comments (both inline and multi-line)
    fn strip_all_comments(sql: &str) -> String {
        let mut result = String::with_capacity(sql.len());
        let mut chars = sql.chars().peekable();

        while let Some(ch) = chars.next() {
            // Check for -- comment
            if ch == '-' {
                if let Some(&next) = chars.peek() {
                    if next == '-' {
                        // Skip until end of line
                        for c in &mut chars {
                            if c == '\n' {
                                result.push(c);
                                break;
                            }
                        }
                        continue;
                    }
                }
            }

            // Check for /* */ multi-line comment
            if ch == '/' {
                if let Some(&next) = chars.peek() {
                    if next == '*' {
                        // Skip until */
                        chars.next(); // consume *
                        loop {
                            match chars.next() {
                                Some('*') => {
                                    if let Some(&next) = chars.peek() {
                                        if next == '/' {
                                            chars.next(); // consume /
                                            break;
                                        }
                                    }
                                }
                                Some(_) => continue,
                                None => break,
                            }
                        }
                        continue;
                    }
                }
            }

            result.push(ch);
        }

        result
    }

    async fn run_additive_columns(&self) -> Result<(), String> {
        // Add columns that live code writes but migration files don't have
        let columns = [
            "ALTER TABLE sessions ADD COLUMN fps INTEGER DEFAULT 24",
            "ALTER TABLE sessions ADD COLUMN resolution TEXT DEFAULT '720p'",
            "ALTER TABLE sessions ADD COLUMN orientation TEXT DEFAULT 'horizontal'",
            "ALTER TABLE sessions ADD COLUMN pipes_json TEXT",
            "ALTER TABLE sessions ADD COLUMN total_generated_frames INTEGER DEFAULT 0",
            "ALTER TABLE projects ADD COLUMN directory_path TEXT",
            "ALTER TABLE sessions ADD COLUMN files_metadata TEXT",
            "CREATE TABLE IF NOT EXISTS project_files (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                file_name TEXT NOT NULL,
                file_path TEXT NOT NULL,
                file_type TEXT DEFAULT 'other',
                file_size INTEGER DEFAULT 0,
                added_at DATETIME DEFAULT CURRENT_TIMESTAMP,
                FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE
            )",
        ];

        for sql in columns {
            // Ignore "duplicate column" errors
            let _ = sqlx::query(sql).execute(&self.pool).await;
        }

        Ok(())
    }

    /// Seed default profile if missing (Phase 1.4)
    pub async fn seed_default_profile(&self) -> Result<(), String> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM profiles WHERE id = ?")
            .bind("default")
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        if count == 0 {
            sqlx::query("INSERT INTO profiles (id, name) VALUES (?, ?)")
                .bind("default")
                .bind("Default User")
                .execute(&self.pool)
                .await
                .map_err(|e| e.to_string())?;
        }

        Ok(())
    }

    // Profile operations
    pub async fn create_profile(&self, name: &str) -> Result<String, String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO profiles (id, name) VALUES (?, ?)")
            .bind(&id)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok(id)
    }

    /// Get or create a profile for a given ID (uses upsert logic)
    pub async fn get_or_create_profile(
        &self,
        profile_id: &str,
        name: &str,
    ) -> Result<serde_json::Value, String> {
        // Try to get existing profile
        let row = sqlx::query("SELECT id, name, created_at FROM profiles WHERE id = ?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        if let Some(row) = row {
            return Ok(serde_json::json!({
                "id": row.get::<String, usize>(0),
                "name": row.get::<String, usize>(1),
                "created_at": row.get::<String, usize>(2),
            }));
        }

        // Create new profile
        sqlx::query("INSERT INTO profiles (id, name) VALUES (?, ?)")
            .bind(profile_id)
            .bind(name)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok(serde_json::json!({
            "id": profile_id,
            "name": name,
            "created_at": chrono::Utc::now().to_rfc3339(),
        }))
    }

    pub async fn list_profiles(&self) -> Result<Vec<serde_json::Value>, String> {
        let rows =
            sqlx::query("SELECT id, name, created_at FROM profiles ORDER BY created_at DESC")
                .fetch_all(&self.pool)
                .await
                .map_err(|e| e.to_string())?;

        let profiles: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.get::<String, usize>(0),
                    "name": row.get::<String, usize>(1),
                    "created_at": row.get::<String, usize>(2),
                })
            })
            .collect();

        Ok(profiles)
    }

    // Project operations
    pub async fn create_project(
        &self,
        profile_id: &str,
        name: &str,
        directory_path: Option<&str>,
    ) -> Result<String, String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO projects (id, profile_id, name, directory_path) VALUES (?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(profile_id)
        .bind(name)
        .bind(directory_path)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(id)
    }

    pub async fn list_projects(&self, profile_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let rows = sqlx::query("SELECT id, profile_id, name, directory_path, created_at FROM projects WHERE profile_id = ? AND deleted_at IS NULL ORDER BY created_at DESC")
            .bind(profile_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        let projects: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.get::<String, usize>(0),
                    "profile_id": row.get::<String, usize>(1),
                    "name": row.get::<String, usize>(2),
                    "directory_path": row.get::<Option<String>, usize>(3),
                    "created_at": row.get::<String, usize>(4),
                })
            })
            .collect();

        Ok(projects)
    }

    /// Deterministically remove a project and everything that hangs off it.
    /// Runs in one transaction and issues explicit deletes in FK-safe order,
    /// so it is correct even on pooled connections where the foreign-key
    /// pragma did not take effect.
    pub async fn delete_project(&self, project_id: &str) -> Result<(), String> {
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;

        // Composer blobs are keyed to session_id — clean them first.
        sqlx::query(
            "DELETE FROM composers WHERE session_id IN (SELECT id FROM sessions WHERE project_id = ?)",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Session-level settings rows are keyed to session_id too.
        sqlx::query(
            "DELETE FROM session_settings WHERE session_id IN (SELECT id FROM sessions WHERE project_id = ?)",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Generated frames are keyed to session_id as well.
        sqlx::query(
            "DELETE FROM generated_frames WHERE session_id IN (SELECT id FROM sessions WHERE project_id = ?)",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Generation tasks are keyed to session_id.
        sqlx::query(
            "DELETE FROM video_generation_tasks WHERE session_id IN (SELECT id FROM sessions WHERE project_id = ?)",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Portable generation log entries are keyed to session_id too.
        sqlx::query(
            "DELETE FROM generation_logs WHERE session_id IN (SELECT id FROM sessions WHERE project_id = ?)",
        )
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Project files are keyed to project_id.
        sqlx::query("DELETE FROM project_files WHERE project_id = ?")
            .bind(project_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        // Sessions are keyed to project_id.
        sqlx::query("DELETE FROM sessions WHERE project_id = ?")
            .bind(project_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        // Finally the project itself.
        sqlx::query("DELETE FROM projects WHERE id = ?")
            .bind(project_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    /// S1: move a project to Trash (tombstone only — sessions, composers and
    /// media files stay intact for restore; permanent removal is the
    /// existing `delete_project` cascade, reachable only from Trash).
    pub async fn soft_delete_project(&self, project_id: &str) -> Result<(), String> {
        let result = sqlx::query(
            "UPDATE projects SET deleted_at = datetime('now') WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if result.rows_affected() == 0 {
            return Err(format!(
                "Project not found or already in trash: {project_id}"
            ));
        }
        Ok(())
    }

    /// S1: restore a trashed project (clear tombstone). Its sessions ride
    /// along — they were never individually tombstoned.
    pub async fn restore_project(&self, project_id: &str) -> Result<(), String> {
        let result = sqlx::query(
            "UPDATE projects SET deleted_at = NULL WHERE id = ? AND deleted_at IS NOT NULL",
        )
        .bind(project_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if result.rows_affected() == 0 {
            return Err(format!("Project not found in trash: {project_id}"));
        }
        Ok(())
    }

    /// S1: trash contents for one profile: tombstoned projects (with live
    /// session counts) plus tombstoned sessions whose project is still
    /// active. Sessions under a trashed project are not listed — they are
    /// restored together with the project entry.
    pub async fn list_trash(&self, profile_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let project_rows = sqlx::query(
            "SELECT id, name, deleted_at, (SELECT COUNT(*) FROM sessions WHERE project_id = projects.id AND deleted_at IS NULL) FROM projects WHERE profile_id = ? AND deleted_at IS NOT NULL ORDER BY deleted_at DESC",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let mut items: Vec<serde_json::Value> = project_rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "kind": "project",
                    "id": row.get::<String, usize>(0),
                    "name": row.get::<String, usize>(1),
                    "deleted_at": row.get::<String, usize>(2),
                    "session_count": row.get::<i64, usize>(3),
                    "project_id": row.get::<String, usize>(0),
                })
            })
            .collect();

        let session_rows = sqlx::query(
            "SELECT s.id, s.name, s.project_id, p.name, s.deleted_at FROM sessions s JOIN projects p ON p.id = s.project_id WHERE p.profile_id = ? AND s.deleted_at IS NOT NULL AND p.deleted_at IS NULL ORDER BY s.deleted_at DESC",
        )
        .bind(profile_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        items.extend(session_rows.iter().map(|row| {
            serde_json::json!({
                "kind": "session",
                "id": row.get::<String, usize>(0),
                "name": row.get::<String, usize>(1),
                "project_id": row.get::<String, usize>(2),
                "project_name": row.get::<String, usize>(3),
                "deleted_at": row.get::<String, usize>(4),
                "session_count": 0,
            })
        }));

        Ok(items)
    }

    // Session operations
    pub async fn create_session(
        &self,
        project_id: &str,
        name: &str,
        pipes_json: Option<&str>,
        files_metadata: Option<&str>,
    ) -> Result<String, String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO sessions (id, project_id, name, pipes_json, files_metadata) VALUES (?, ?, ?, ?, ?)")
            .bind(&id)
            .bind(project_id)
            .bind(name)
            .bind(pipes_json)
            .bind(files_metadata)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok(id)
    }

    /// Duplicate a session: copy its copyable fields into a brand-new session
    /// row under the same project, with a fresh id + optional new name. The
    /// copy is fully independent — no shared rows.
    pub async fn duplicate_session(
        &self,
        source_session_id: &str,
        new_name: Option<&str>,
    ) -> Result<String, String> {
        let src = sqlx::query(
            "SELECT project_id, name, fps, resolution, orientation, files_metadata \
             FROM sessions WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(source_session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Source session not found: {source_session_id}"))?;

        let project_id: String = src.get(0);
        let source_name: String = src.get(1);
        // fps / resolution / orientation can be NULL on legacy rows
        // (pre-migration-0003) — read them tolerantly and fall back to the
        // schema defaults so a NULL column can never fail the whole copy.
        let fps: i64 = src
            .try_get::<Option<i64>, _>(2)
            .ok()
            .flatten()
            .unwrap_or(24);
        let resolution: String = src
            .try_get::<Option<String>, _>(3)
            .ok()
            .flatten()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| "720p".to_string());
        let orientation: String = src
            .try_get::<Option<String>, _>(4)
            .ok()
            .flatten()
            .filter(|o| !o.trim().is_empty())
            .unwrap_or_else(|| "horizontal".to_string());
        let files_metadata: Option<String> = src
            .try_get::<Option<String>, _>(5)
            .ok()
            .flatten()
            .filter(|m| !m.trim().is_empty());

        let new_id = Uuid::new_v4().to_string();
        let target_name: String = match new_name {
            Some(n) if !n.trim().is_empty() => n.trim().to_string(),
            _ => format!("{source_name} (copy)"),
        };

        // A copy's pipes live in its OWN composer row, re-keyed by the caller
        // (Pipe::rekeyed mints fresh ids so the copy never shares Svelte
        // `each` keys with the source). The legacy sessions.pipes_json column
        // must therefore stay NULL: copying the source's blob here would leave
        // stale, id-colliding pipe ids in the copy's session row. The
        // crop/custom size settings travel with the blob via
        // `mirror_copy_composer`, not through this sessions row.
        sqlx::query(
            "INSERT INTO sessions (id, project_id, name, fps, resolution, orientation, pipes_json, files_metadata, directory_path) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&new_id)
        .bind(&project_id)
        .bind(&target_name)
        .bind(&fps)
        .bind(&resolution)
        .bind(&orientation)
        .bind(Option::<String>::None)
        .bind(&files_metadata)
        .bind(Option::<String>::None) // a copy starts with no session-specific dir
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(new_id)
    }

    pub async fn list_sessions(&self, project_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let rows = sqlx::query(
            "SELECT s.id, s.project_id, s.name, s.fps, s.resolution, s.orientation, s.pipes_json, s.total_generated_frames, s.created_at, s.directory_path, p.directory_path \
             FROM sessions s LEFT JOIN projects p ON p.id = s.project_id \
             WHERE s.project_id = ? AND s.deleted_at IS NULL AND p.deleted_at IS NULL ORDER BY s.created_at DESC",
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let sessions: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.get::<String, usize>(0),
                    "project_id": row.get::<String, usize>(1),
                    "name": row.get::<String, usize>(2),
                    "fps": row.get::<i64, usize>(3),
                    "resolution": row.get::<String, usize>(4),
                    "orientation": row.get::<String, usize>(5),
                    "pipes_json": row.get::<Option<String>, usize>(6),
                    "total_generated_frames": row.get::<i64, usize>(7),
                    "created_at": row.get::<String, usize>(8),
                    "directory_path": row.get::<Option<String>, usize>(9).unwrap_or_default(),
                    "project_directory_path": row.get::<Option<String>, usize>(10).unwrap_or_default(),
                })
            })
            .collect();

        Ok(sessions)
    }

    pub async fn update_session(
        &self,
        session_id: &str,
        updates: &serde_json::Value,
    ) -> Result<(), String> {
        // Collect only the fields that are actually present AND type-correct.
        // Field names are hard-coded. The same vector drives both the SQL SET
        // clause and the bind order, so placeholders and values always match 1:1.
        //
        // Values are bound as TEXT. The fps / total_generated_frames columns
        // carry INTEGER affinity, so SQLite coerces a well-formed numeric
        // string back to an INTEGER on store; list_sessions reads them as i64.
        let mut sets: Vec<(&'static str, String)> = Vec::new();

        if let Some(name) = updates.get("name").and_then(|v| v.as_str()) {
            sets.push(("name", name.to_string()));
        }
        if let Some(fps) = updates.get("fps").and_then(|v| v.as_i64()) {
            sets.push(("fps", fps.to_string()));
        }
        if let Some(resolution) = updates.get("resolution").and_then(|v| v.as_str()) {
            sets.push(("resolution", resolution.to_string()));
        }
        if let Some(orientation) = updates.get("orientation").and_then(|v| v.as_str()) {
            sets.push(("orientation", orientation.to_string()));
        }
        if let Some(pipes_json) = updates.get("pipes_json").and_then(|v| v.as_str()) {
            sets.push(("pipes_json", pipes_json.to_string()));
        }
        if let Some(total_frames) = updates
            .get("total_generated_frames")
            .and_then(|v| v.as_i64())
        {
            sets.push(("total_generated_frames", total_frames.to_string()));
        }
        // 0009: the session's own media directory (the "open folder" action).
        // An empty string clears it (the engine then falls back to the project dir).
        if let Some(dir) = updates.get("directory_path").and_then(|v| v.as_str()) {
            sets.push(("directory_path", dir.to_string()));
        }

        if sets.is_empty() {
            // Nothing to change — still confirm the session exists.
            return self.assert_session_exists(session_id).await;
        }

        // Build SQL with one '?' per present field, in deterministic order.
        let mut sql = String::from("UPDATE sessions SET ");
        let mut first = true;
        for (field, _) in &sets {
            if !first {
                sql.push_str(", ");
            }
            sql.push_str(field);
            sql.push_str(" = ?");
            first = false;
        }
        sql.push_str(" WHERE id = ?");

        // Bind exactly the values for the present fields, in the same order,
        // then the session id. No NULLs, no bind-count mismatch.
        // Audited: `field` names come from the hard-coded `sets` literals
        // above (never user input); all values are bound as parameters.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.clone()));
        for (_, value) in &sets {
            query = query.bind(value);
        }
        query = query.bind(session_id);

        let result = query
            .execute(&self.pool)
            .await
            .map_err(|e| format!("Failed to update session: {e}"))?;

        if result.rows_affected() == 0 {
            return Err(format!(
                "Session not found: {session_id} (partial update affected 0 rows)"
            ));
        }

        Ok(())
    }

    /// Confirm the target session exists; used both when a partial update has
    /// no valid fields and to turn "0 rows affected" into a real error.
    async fn assert_session_exists(&self, session_id: &str) -> Result<(), String> {
        let exists = sqlx::query("SELECT 1 FROM sessions WHERE id = ?")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("Failed to check session existence: {e}"))?;
        if exists.is_none() {
            return Err(format!("Session not found: {session_id}"));
        }
        Ok(())
    }

    pub async fn delete_session(&self, session_id: &str) -> Result<(), String> {
        // Explicit cascade — do not rely on the per-connection FK pragma,
        // which is not guaranteed on every pooled connection.
        let mut tx = self.pool.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM composers WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM session_settings WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM generation_logs WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM generated_frames WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM video_generation_tasks WHERE session_id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(())
    }

    /// S1: move a session to Trash (tombstone only; permanent removal is
    /// the existing `delete_session` cascade, reachable only from Trash).
    pub async fn soft_delete_session(&self, session_id: &str) -> Result<(), String> {
        let result = sqlx::query(
            "UPDATE sessions SET deleted_at = datetime('now') WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if result.rows_affected() == 0 {
            return Err(format!(
                "Session not found or already in trash: {session_id}"
            ));
        }
        Ok(())
    }

    /// S1: restore a trashed session (clear tombstone). Refused while the
    /// parent project is itself in Trash — restore the project first (its
    /// sessions were never individually tombstoned in that case, and a
    /// directly-trashed session under a trashed project must not resurface
    /// inside an invisible project).
    pub async fn restore_session(&self, session_id: &str) -> Result<(), String> {
        let parent = sqlx::query(
            "SELECT p.deleted_at FROM sessions s JOIN projects p ON p.id = s.project_id WHERE s.id = ?",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        let Some(parent) = parent else {
            return Err(format!("Session not found: {session_id}"));
        };
        let parent_deleted: Option<String> = parent.try_get(0).ok().flatten();
        if parent_deleted.is_some() {
            return Err(
                "Session's project is in trash — restore the project first".to_string(),
            );
        }
        let result = sqlx::query(
            "UPDATE sessions SET deleted_at = NULL WHERE id = ? AND deleted_at IS NOT NULL",
        )
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if result.rows_affected() == 0 {
            return Err(format!("Session not found in trash: {session_id}"));
        }
        Ok(())
    }

    // File operations
    pub async fn add_file(
        &self,
        project_id: &str,
        file_name: &str,
        file_path: &str,
        file_type: &str,
        file_size: i64,
    ) -> Result<String, String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO project_files (id, project_id, file_name, file_path, file_type, file_size) VALUES (?, ?, ?, ?, ?, ?)"
        )
        .bind(&id)
        .bind(project_id)
        .bind(file_name)
        .bind(file_path)
        .bind(file_type)
        .bind(file_size)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        Ok(id)
    }

    pub async fn list_files(&self, project_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let rows = sqlx::query(
            "SELECT id, project_id, file_name, file_path, file_type, file_size, added_at FROM project_files WHERE project_id = ? ORDER BY added_at DESC"
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;

        let files: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "id": row.get::<String, usize>(0),
                    "project_id": row.get::<String, usize>(1),
                    "file_name": row.get::<String, usize>(2),
                    "file_path": row.get::<String, usize>(3),
                    "file_type": row.get::<String, usize>(4),
                    "file_size": row.get::<i64, usize>(5),
                    "added_at": row.get::<String, usize>(6),
                })
            })
            .collect();

        Ok(files)
    }

    pub async fn delete_file(&self, file_id: &str) -> Result<(), String> {
        sqlx::query("DELETE FROM project_files WHERE id = ?")
            .bind(file_id)
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())?;

        Ok(())
    }

    // ── Profile settings (per-user, Phase 1) ─────────────────────────────
    /// Load the raw settings JSON for a profile (None when never saved —
    /// the frontend seeds defaults in that case).
    pub async fn get_profile_settings(&self, profile_id: &str) -> Result<Option<String>, String> {
        let row = sqlx::query("SELECT settings_json FROM profile_settings WHERE profile_id = ?")
            .bind(profile_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(row.and_then(|r| r.try_get(0).ok()))
    }

    /// Upsert the profile's settings blob.
    pub async fn save_profile_settings(
        &self,
        profile_id: &str,
        settings_json: &str,
    ) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO profile_settings (profile_id, settings_json, updated_at) VALUES (?, ?, CURRENT_TIMESTAMP)\n             ON CONFLICT (profile_id) DO UPDATE SET settings_json = excluded.settings_json, updated_at = CURRENT_TIMESTAMP",
        )
        .bind(profile_id)
        .bind(settings_json)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    // ── Generation log (portable entries, P5) ────────────────────────────
    /// Upsert a redacted generation log entry (keyed by task id).
    pub async fn add_generation_log(&self, entry: &serde_json::Value) -> Result<(), String> {
        let task_id = entry
            .get("taskId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let session_id = entry
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let pipe_id = entry
            .get("pipeId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if task_id.is_empty() {
            return Err("generation log entry missing taskId".to_string());
        }
        // Bind as a JSON string (codebase pattern: composers/sessions store
        // their JSON blobs as TEXT; sqlx SQLite has no native Value bind).
        let group_id = entry.get("groupId").and_then(|v| v.as_str());
        let entry_json = entry.to_string();
        sqlx::query(
            "INSERT INTO generation_logs (task_id, session_id, pipe_id, group_id, entry_json, updated_at) VALUES (?, ?, ?, ?, ?, CURRENT_TIMESTAMP)\n             ON CONFLICT (task_id) DO UPDATE SET session_id = excluded.session_id, pipe_id = excluded.pipe_id, group_id = excluded.group_id, entry_json = excluded.entry_json, updated_at = CURRENT_TIMESTAMP",
        )
        .bind(&task_id)
        .bind(&session_id)
        .bind(&pipe_id)
        .bind(group_id)
        .bind(entry_json)
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub async fn get_generation_log(
        &self,
        task_id: &str,
    ) -> Result<Option<serde_json::Value>, String> {
        let row = sqlx::query("SELECT entry_json FROM generation_logs WHERE task_id = ?")
            .bind(task_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        Ok(row
            .and_then(|r| r.try_get::<String, _>(0).ok())
            .map(|json| serde_json::from_str(&json).unwrap_or(serde_json::Value::Null)))
    }

    /// All log entries for a session, newest first.
    pub async fn list_generation_logs(
        &self,
        session_id: &str,
    ) -> Result<Vec<serde_json::Value>, String> {
        let rows = sqlx::query(
            "SELECT entry_json FROM generation_logs WHERE session_id = ? ORDER BY created_at DESC",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        Ok(rows
            .iter()
            .map(|row| {
                row.try_get::<String, _>(0)
                    .ok()
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or(serde_json::Value::Null)
            })
            .collect())
    }
}

#[cfg(test)]
mod update_session_tests {
    use super::Database;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Each setup() gets its own DB file: the harness runs tests in parallel
    // on shared worker threads, and a shared file races on the seed profile.
    static SETUP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    async fn setup() -> (Database, String, String) {
        let n = SETUP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("vm_updsess_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir
            .join(format!("update_session_test_{}.db", n))
            .to_string_lossy()
            .to_string();
        let _ = std::fs::remove_file(&path);
        let db = Database::new(&path).await.unwrap();
        db.migrate().await.unwrap();
        db.seed_default_profile().await.unwrap();
        let project_id = db.create_project("default", "T", None).await.unwrap();
        let session_id = db
            .create_session(&project_id, "S", None, None)
            .await
            .unwrap();
        (db, project_id, session_id)
    }

    #[tokio::test]
    async fn test_name_only_update() {
        let (db, project_id, session_id) = setup().await;
        db.update_session(&session_id, &serde_json::json!({ "name": "Renamed" }))
            .await
            .unwrap();
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions[0]["name"], "Renamed");
        // Untouched fields keep their defaults.
        assert_eq!(sessions[0]["fps"], 24);
        assert_eq!(sessions[0]["orientation"], "horizontal");
    }

    #[tokio::test]
    async fn test_fps_only_update() {
        let (db, project_id, session_id) = setup().await;
        db.update_session(&session_id, &serde_json::json!({ "fps": 60 }))
            .await
            .unwrap();
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions[0]["fps"], 60);
        // name untouched
        assert_eq!(sessions[0]["name"], "S");
    }

    #[tokio::test]
    async fn test_resolution_only_update() {
        let (db, project_id, session_id) = setup().await;
        db.update_session(&session_id, &serde_json::json!({ "resolution": "1080p" }))
            .await
            .unwrap();
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions[0]["resolution"], "1080p");
    }

    #[tokio::test]
    async fn test_orientation_only_update() {
        let (db, project_id, session_id) = setup().await;
        db.update_session(
            &session_id,
            &serde_json::json!({ "orientation": "vertical" }),
        )
        .await
        .unwrap();
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions[0]["orientation"], "vertical");
    }

    #[tokio::test]
    async fn test_multi_field_update() {
        let (db, project_id, session_id) = setup().await;
        db.update_session(
            &session_id,
            &serde_json::json!({
                "name": "Multi",
                "fps": 30,
                "resolution": "4k",
                "orientation": "vertical",
                "total_generated_frames": 42
            }),
        )
        .await
        .unwrap();
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions[0]["name"], "Multi");
        assert_eq!(sessions[0]["fps"], 30);
        assert_eq!(sessions[0]["resolution"], "4k");
        assert_eq!(sessions[0]["orientation"], "vertical");
        assert_eq!(sessions[0]["total_generated_frames"], 42);
    }

    #[tokio::test]
    async fn test_nonexistent_session_errors() {
        let (db, _project_id, _session_id) = setup().await;
        let missing = "no-such-session-id";
        let res = db
            .update_session(missing, &serde_json::json!({ "name": "X" }))
            .await;
        assert!(res.is_err(), "expected error for missing session, got Ok");
        assert!(res.unwrap_err().contains("no-such-session-id"));
    }

    #[tokio::test]
    async fn test_rename_survives_composer_row() {
        let (db, _project_id, session_id) = setup().await;
        // Persist a composer row that embeds the original name — exactly
        // what the frontend's first saveSession produces.
        let composer = db.get_composer(&session_id).await.unwrap();
        assert_eq!(composer.name, "S");
        db.save_composer(&composer).await.unwrap();
        // Rename through the sessions table (the update_session path).
        db.update_session(&session_id, &serde_json::json!({ "name": "Renamed" }))
            .await
            .unwrap();
        // The composer row is still stale: get_composer must answer with
        // the sessions-table name, otherwise re-selecting the session in
        // the UI reverts the rename.
        let loaded = db.get_composer(&session_id).await.unwrap();
        assert_eq!(loaded.name, "Renamed");
    }
}

#[cfg(test)]
mod settings_logs_tests {
    use super::Database;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Per-test DB file: the harness runs tests in parallel on shared worker
    // threads, and a shared file races on the seed profile.
    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    async fn setup() -> (Database, String, String) {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("vm_setlogs_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir
            .join(format!("settings_logs_test_{n}.db"))
            .to_string_lossy()
            .to_string();
        let _ = std::fs::remove_file(&path);
        let db = Database::new(&path).await.unwrap();
        db.migrate().await.unwrap();
        db.seed_default_profile().await.unwrap();
        let project_id = db.create_project("default", "P", None).await.unwrap();
        let session_id = db
            .create_session(&project_id, "S", None, None)
            .await
            .unwrap();
        (db, project_id, session_id)
    }

    #[tokio::test]
    async fn profile_settings_round_trip_and_upsert() {
        let (db, _p, _s) = setup().await;
        assert_eq!(db.get_profile_settings("default").await.unwrap(), None);
        db.save_profile_settings("default", "{\"generationDefaults\":{\"fps\":30}}")
            .await
            .unwrap();
        let got = db.get_profile_settings("default").await.unwrap().unwrap();
        assert!(got.contains("\"fps\":30"));
        // Upsert overwrites and stays one row
        db.save_profile_settings("default", "{\"fps\":1}")
            .await
            .unwrap();
        let count: (i64,) =
            sqlx::query_as("SELECT COUNT(*) FROM profile_settings WHERE profile_id = 'default'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(count.0, 1);
        let got2 = db.get_profile_settings("default").await.unwrap().unwrap();
        assert!(got2.contains("\"fps\":1"));
    }

    #[tokio::test]
    async fn generation_log_upsert_and_list() {
        let (db, _p, session_id) = setup().await;
        let entry = serde_json::json!({
            "taskId": "t1",
            "sessionId": session_id,
            "pipeId": "p1",
            "groupId": "g1",
            "startedAt": 1,
            "status": "done",
            "pieces": []
        });
        db.add_generation_log(&entry).await.unwrap();
        let got = db.get_generation_log("t1").await.unwrap().unwrap();
        assert_eq!(got["taskId"], "t1");
        assert_eq!(got["groupId"], "g1");
        let tagged: (String,) =
            sqlx::query_as("SELECT group_id FROM generation_logs WHERE task_id = 't1'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(tagged.0, "g1");
        // Upsert the same task id (terminal-state update)
        let entry2 = serde_json::json!({
            "taskId": "t1",
            "sessionId": session_id,
            "pipeId": "p1",
            "groupId": "g1",
            "startedAt": 1,
            "finishedAt": 2,
            "status": "done",
            "pieces": []
        });
        db.add_generation_log(&entry2).await.unwrap();
        let got = db.get_generation_log("t1").await.unwrap().unwrap();
        assert_eq!(got["finishedAt"], 2);
        let entries = db.list_generation_logs(&session_id).await.unwrap();
        assert_eq!(entries.len(), 1);
        // Missing taskId is rejected (portable log contract)
        assert!(db
            .add_generation_log(&serde_json::json!({ "sessionId": session_id }))
            .await
            .is_err());
        // Unknown task reads back as None
        assert_eq!(db.get_generation_log("nope").await.unwrap(), None);
    }
}

/// S1 soft-delete (Trash tombstones): visibility, trash listing, restore
/// round-trips, purge, and the error edges. Temp-file DB per test, same
/// pattern as `update_session_tests` (parallel-safe).
#[cfg(test)]
mod soft_delete_tests {
    use super::Database;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SETUP_COUNTER: AtomicUsize = AtomicUsize::new(0);

    async fn setup() -> (Database, String, String) {
        let n = SETUP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("vm_softdel_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir
            .join(format!("soft_delete_test_{}.db", n))
            .to_string_lossy()
            .to_string();
        let _ = std::fs::remove_file(&path);
        let db = Database::new(&path).await.unwrap();
        db.migrate().await.unwrap();
        db.seed_default_profile().await.unwrap();
        let project_id = db.create_project("default", "Proj", None).await.unwrap();
        let session_id = db
            .create_session(&project_id, "Sess", None, None)
            .await
            .unwrap();
        (db, project_id, session_id)
    }

    #[tokio::test]
    async fn soft_deleted_project_hidden_listed_in_trash_and_restored() {
        let (db, project_id, session_id) = setup().await;
        db.soft_delete_project(&project_id).await.unwrap();

        assert!(db.list_projects("default").await.unwrap().is_empty());
        assert!(db.list_sessions(&project_id).await.unwrap().is_empty());

        let trash = db.list_trash("default").await.unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["kind"], "project");
        assert_eq!(trash[0]["id"], project_id);
        assert_eq!(trash[0]["session_count"], 1);
        assert!(trash[0]["deleted_at"].as_str().unwrap().len() >= 10);

        db.restore_project(&project_id).await.unwrap();
        assert_eq!(db.list_projects("default").await.unwrap().len(), 1);
        let sessions = db.list_sessions(&project_id).await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["id"], session_id);
        assert!(db.list_trash("default").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn soft_deleted_session_hidden_and_restored() {
        let (db, project_id, session_id) = setup().await;
        db.soft_delete_session(&session_id).await.unwrap();

        assert_eq!(db.list_projects("default").await.unwrap().len(), 1);
        assert!(db.list_sessions(&project_id).await.unwrap().is_empty());

        let trash = db.list_trash("default").await.unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["kind"], "session");
        assert_eq!(trash[0]["id"], session_id);
        assert_eq!(trash[0]["project_name"], "Proj");
        assert_eq!(trash[0]["session_count"], 0);

        db.restore_session(&session_id).await.unwrap();
        assert_eq!(db.list_sessions(&project_id).await.unwrap().len(), 1);
        assert!(db.list_trash("default").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn restore_session_under_trashed_project_errors() {
        let (db, project_id, session_id) = setup().await;
        db.soft_delete_session(&session_id).await.unwrap();
        db.soft_delete_project(&project_id).await.unwrap();

        let err = db.restore_session(&session_id).await.unwrap_err();
        assert!(err.contains("restore the project first"), "unexpected: {err}");

        // Under a trashed project the session is not listed separately;
        // the project entry's live-session count excludes it.
        let trash = db.list_trash("default").await.unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["kind"], "project");
        assert_eq!(trash[0]["session_count"], 0);

        db.restore_project(&project_id).await.unwrap();
        // Now the still-tombstoned session surfaces on its own.
        let trash = db.list_trash("default").await.unwrap();
        assert_eq!(trash.len(), 1);
        assert_eq!(trash[0]["kind"], "session");

        db.restore_session(&session_id).await.unwrap();
        assert_eq!(db.list_sessions(&project_id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn purge_project_removes_tombstone_and_children() {
        let (db, project_id, _session_id) = setup().await;
        db.soft_delete_project(&project_id).await.unwrap();
        // The existing hard cascade is the purge primitive.
        db.delete_project(&project_id).await.unwrap();

        assert!(db.list_projects("default").await.unwrap().is_empty());
        assert!(db.list_trash("default").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn double_soft_delete_and_live_restore_error() {
        let (db, project_id, session_id) = setup().await;
        db.soft_delete_session(&session_id).await.unwrap();
        let err = db.soft_delete_session(&session_id).await.unwrap_err();
        assert!(err.contains("already in trash"), "unexpected: {err}");

        let live_id = db
            .create_session(&project_id, "Live", None, None)
            .await
            .unwrap();
        let err = db.restore_session(&live_id).await.unwrap_err();
        assert!(err.contains("not found in trash"), "unexpected: {err}");
    }
}

#[cfg(test)]
mod backup_prune_tests {
    use super::backup_prune_candidates;

    #[test]
    fn prune_keeps_newest_five_deletes_oldest_three() {
        let names: Vec<String> = (1..=8)
            .map(|i| format!("visionmachine.db.bak-{i}"))
            .collect();
        let delete = backup_prune_candidates(&names);
        assert_eq!(
            delete,
            vec![
                "visionmachine.db.bak-1",
                "visionmachine.db.bak-2",
                "visionmachine.db.bak-3"
            ]
        );
    }

    #[test]
    fn prune_noop_at_or_below_five() {
        let names: Vec<String> = (1..=5)
            .map(|i| format!("visionmachine.db.bak-{i}"))
            .collect();
        assert!(backup_prune_candidates(&names).is_empty());
        assert!(backup_prune_candidates(&[]).is_empty());
    }
}
