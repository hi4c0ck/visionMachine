# VisionMachine — Project Context

Director-style AI video studio (Tauri 2 + Svelte 5 + Rust/SQLite, local-first).
Package `visionmachine-desktop` 0.7.11. Repo: github.com/hi4c0ck/visionMachine.

## Layout

- `src/` — Svelte 5 frontend. Hub: `src/components/Workspace.svelte` (~3800 lines;
  projects/sessions, preview attach, generation group machinery, settings load).
- `src/lib/composerStore/` — session document store (pipes/elements/tags), revision-bumped.
- `src/components/Director/DirectorPanel.svelte` — Director flow doc, Extract tab,
  durable scratch (`director_scratch.json` per session via backend string store).
- `src/components/ComposerTimeline/TimelineSection.svelte` — per-pipe timeline lane.
- `src/lib/settings/` — provider slots; `guards.ts` is a strict whitelist sanitizer.
- `src-tauri/src/storage/db.rs` — SQLite schema + migrations (additive, numbered).
- `src-tauri/src/commands/` — Tauri invoke handlers.
- `tests/unit/` (Vitest two-tier, see below), `tests/e2e/` (Playwright).
- `docs/product-quality-guide.md` — audit + backlog (S/D/T steps). **Start here.**
- `scripts/build/runner.mjs` — desktop build runner (RAM guard, light preset).

## Workflow rules (owner-set, do not violate)

- **Never commit/push/merge without an explicit owner order for that action.**
- No PR flow: owner orders direct merges into `develop` when ready.
- `master` stays solid; experiments on branches.
- Session-start ritual: read this file + `.hermes/memory.md` + the first unchecked
  step in `docs/product-quality-guide.md`. Surgical changes only, listed fixes —
  no incidental refactor.

## Verify commands (run before claiming done)

- `npm run check` — svelte-check, must be 0 errors (79 warnings baseline).
- `npm test` — Vitest two-tier: `logic` project (node env) + `dom` project
  (jsdom, only files listed in `vitest.config.ts` DOM_TEST_FILES). ~10s, 817 tests.
- `npm run build` — frontend production build.
- `cargo test --manifest-path src-tauri/Cargo.toml` — Rust suite (~500 tests).
- `npx playwright test` — E2E 75 specs (own vite on :1420; kill any tauri-dev
  first). Never weaken spec expectations to pass — fix the cause.

## Desktop build

- `npm run build:desktop:light` — light preset (jobs=2, no LTO, RAM guard 128MB,
  low priority, tiny variant **without** bundled ffmpeg). ~4-7 min.
- Preflight: app window/process **closed** (exe locked otherwise), check free RAM.
- `npm run build:status` for progress. Artifacts:
  `src-tauri/target/release/vision-machine.exe` +
  `src-tauri/target/release/bundle/msi/VisionMachine_0.7.11_x64_en-US.msi`
  (unsigned → SmartScreen warning is expected).
- Verify freshness: exe mtime must be newer than the newest edited source.

## Debugging

- App log: `%LOCALAPPDATA%\com.visionmachine.desktop\logs\VisionMachine.log`
  (pipeline diag, `[GEN]`/`[SV]`/`[DIRECTOR]` markers, tripwire warnings,
  `[UI] js error` forwarded from the frontend).
- **Svelte error stacks are empty in the log** (`SvelteError.stack` undefined) —
  for a readable stack run `npm run tauri -- dev`, reproduce, then
  Ctrl+Shift+I → Console (WebView2 remote-debugging env var does NOT work;
  wry overrides browser arguments).
- Tripwire (`tripEffect`) flags suspected runaway effects per session; a
  5-runs warning is a lead, not proof — check the effect's write set.

## Hard-won invariants (do not regress)

- **No write-what-you-read $effect cycles.** Effects that restore/attach must use
  `untrack`/plain-var latches (`Workspace` preview restore, Director seed).
  Helpers called from effects must not both read and mutate the state the
  effect writes (the Session-8 scratch loop: apply edits to the plain seed
  list *before* `$state` publish).
- **Identity lessons (TimelineSection):** store mutations push into the same
  objects; template blocks keyed by id/type reuse without re-reading. Use
  fresh-identity deriveds (`{ ...t }`, copied tags) when a lane/pill must
  re-read mutated fields.
- `seenLanes` is a plain `Set` on purpose (was a `$state` Set inside a derived
  → freeze). Keep it non-reactive.
- Ruler geometry writes are capped (`RULER_WRITE_CAP`) with a log marker —
  ResizeObserver loops in WebView2 are real; keep the cap.
- **Settings:** `apiKey` fields are local-only — never log them. Provider slots
  carry per-preset memory (`apiKeysByPreset`, `baseUrlsByPreset`); any new slot
  field MUST be added to `guards.ts` normalizeSlot or it will be stripped on
  load. Preset switch must never carry one vendor's key into another preset.
- **Deletes:** tombstone model — `deleted_at` on projects/sessions (migration
  0013); lists hide tombstones, `list_trash` shows them, purge reuses FK
  cascades. Restore of a session under a trashed project is an error by design.
- Incremental cargo cache is precious on this machine (3.3GB sweep history):
  never `cargo clean`; delete only empirically orphaned incremental dirs.

## Current state (2026-12-06)

Branch `fix/upload-media-mode` (11 commits over `develop` + the 2026-12-06
stack: two-tier tests, S1 delete-safety, stale-lane E2E fixes, DirectorPanel
loop fix, per-preset settings key memory). Gates green: check 0 err, Vitest
817/817, Playwright 75/75, cargo 504 passed. Backlog: guide steps S2 onward.
Note: `src-tauri/src/generation/provider.rs` carries a pre-existing owner WIP
(unknown-MCP-job handling) — not part of the committed stack.

## UI basics (read before any UI change)

`docs/design/ui-fundamentals.md` is the canon: state via geometry/luminance/
glyph-fill (never saturated accent alone), accent budget (live content only),
calm flat matte chrome, atlas icons only, overlays in measured free space,
mockup QA (grayscale + all-on stress). Do not improvise against it.
