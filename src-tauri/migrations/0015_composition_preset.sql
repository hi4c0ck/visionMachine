-- VisionMachine Composition Mastering Preset (Migration 0015, R7 Cut tab S4/C)
-- An ADDITIVE column on composers, applied tolerantly in code
-- (run_additive_composition_preset_column in storage/db.rs, mirroring 0011/0012/
-- 0013/0014 so already-migrated DBs don't hard-fail).
--
-- The mastering / sound-engineering settings (target LUFS, bus compressor,
-- true-peak limiter, per-lane EQ shelves, stereo vs mono) are saved BY THEIR
-- OWN PIECE: a dedicated `composition_preset_json` column on the one-row-per-
-- session composers table, read/written through their OWN commands
-- (get_composition_preset / save_composition_preset in commands/composer.rs).
-- This keeps the preset as a separate piece WITHOUT touching the composer
-- config_json blob (the pipes), the final_cut_json slice, or the session
-- object the undo/redo history structuredClone()s.

ALTER TABLE composers ADD COLUMN composition_preset_json TEXT;
