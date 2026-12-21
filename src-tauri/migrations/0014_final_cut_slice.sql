-- VisionMachine Final-Cut Slice (Migration 0014, R7 Cut tab)
-- An ADDITIVE column on composers, applied tolerantly in code
-- (run_additive_final_cut_columns in storage/db.rs, mirroring 0011/0012/0013
-- so already-migrated DBs don't hard-fail).
--
-- The R7 Cut-tab model is saved BY ITS OWN PIECE (owner decision 2026-12-21:
-- "save by pieces, never break the shared structure"). composers already
-- holds one row per session, so a dedicated `final_cut_json` column keeps the
-- Cut slice as its own piece WITHOUT touching the composer `config_json`
-- blob (the pipes) or the session object the undo/redo history clones.
--
-- Why a separate piece, not a key inside config_json: the Cut-tab editor is
-- live Svelte $state; routing it through the composer blob / the shared
-- session object would put a Svelte proxy where undo/redo structuredClone()s
-- the session, which is not cloneable (DataCloneError on the first commit).
-- A dedicated column read/written through its OWN commands
-- (get_final_cut / save_final_cut in commands/composer.rs) keeps the Cut data
-- out of the pipe save path and the undo/redo history entirely.

ALTER TABLE composers ADD COLUMN final_cut_json TEXT;
