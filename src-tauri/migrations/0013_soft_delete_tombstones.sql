-- VisionMachine Soft-Delete Tombstones (Migration 0013, S1)
-- Shape documentation only — applied tolerantly in code
-- (run_additive_soft_delete_columns in storage/db.rs), mirroring
-- 0011/0012, so already-migrated DBs don't hard-fail on duplicate columns.
--
-- A NULL deleted_at means live. A timestamp means the row is in Trash:
-- hidden from list queries, restorable, and only removed permanently by
-- the existing delete_project/delete_session cascades from Trash.

ALTER TABLE projects ADD COLUMN deleted_at TEXT;
ALTER TABLE sessions ADD COLUMN deleted_at TEXT;
