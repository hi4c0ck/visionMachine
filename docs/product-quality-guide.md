# VisionMachine — Product Quality Guide & Steps Backlog

> **How to use this file:** this is the standing backlog. When no task is on
> the table and the owner asks "what's next?", the answer is the first
> unchecked step below (P0 first). Check steps off as they ship and note the
> commit/date. Audit performed 2026-12-05 against branch
> `fix/upload-media-mode` @ `8ca46e3` + dirty `provider.rs`, version 0.7.11.

## Inventory at audit time

- 572 tracked files: `src` 154, `src-tauri` 165, `tests` 77, `harness` 38, `docs` 33.
- Frontend: 58 Svelte files / 30,297 LOC · 74 TS files / 14,730 LOC.
- Backend: 85 Rust files / 48,784 LOC · 78 Tauri commands · SQLite migrations 0001–0012.
- Tests: 60 files / 807 tests. svelte-check: 0 errors, 79 warnings (28 files).
- Bundle: single chunk, JS ~598 KB / gzip ~176 KB, CSS ~240 KB.
- Working tree on disk: **14 GB** (see §5 — source is ~1 GB of it).

## What's already excellent — do not regress

- Generation resilience: 10 s poll floor, 429 retry at fixed 30 s, 503 backoff
  ladder + saturation warning (~6 min) + Reset replaying exact params/seed,
  transport-error retry, video-download retry.
- Reproducibility: seeds first-class, per-zone model/seed, frame ruler traces
  every frame to its prompt/settings.
- Safety plumbing: prechecks + live-verify gate, pre-run cost pill, redacted
  request logs (tests prove keys never emitted), task-scoped media dirs.
- Director takes never overwrite; re-run-from-step; restart-proof persistence.
- Progress UX: pinned "now" strip, minimized pill with live status, close
  guard that cancels then quits cleanly.
- Background/idle GPU gate (animations + display videos pause when unfocused).

## P0 — trust destroyers

1. **Destructive delete is instant and silent.** Project/session trash buttons
   cascade-delete via backend with no confirm, no undo, no trash
   (`ProjectsPanel.svelte` → `Workspace.svelte` `handleDeleteProject/Session`).
   Fix: confirm modal naming item + contents; soft-delete + undo toast for
   sessions/pipes/tags; audit every delete handler (pipe/segment/tag/keyframe).
2. **No undo/redo anywhere** (grep: zero). Timeline editing without history.
   Fix: command/snapshot history in `composerStore`, Ctrl+Z / Ctrl+Shift+Z,
   toolbar buttons.
3. **Settings discard trap.** Esc / overlay click / Cancel throws away dirty
   edits including a fresh API key, no guard (`SettingsModal.svelte`).
   Fix: dirty-close confirm; overlays/Esc never silently discard.
4. **First run is a dead end.** Welcome = name only; empty state is text with
   no CTA (`SessionView.svelte`); provider setup buried in Settings; no
   in-app help/manual link anywhere in UI; no drag-and-drop anywhere.
   Fix: onboarding checklist (name → test provider → create session → first
   keyframe → generate) with deep links, plus a "Try a sample" Director run —
   the deterministic template fallback works with no provider key, so a cold
   user sees pipes in ~30 s. CTA buttons inside empty states.
5. **No backup/export/migration.** Only Director seed-card + copy-extract.
   No project export/import, no data-folder/storage view (roadmap "folder
   structure masterpiece" still open). Fix: project zip export/import,
   backup-before-migration, storage usage + prune UI.
6. **Install/update trust.** Unsigned MSI (SmartScreen), no updater, tag
   builds double-build installers. Fix: code-sign, `tauri-plugin-updater`,
   single installer build per tag, finish asset renaming.

## P1 — user flow & experience

7. **Two mental models compete** (manual composer: Project→Session→Pipe→
   Segment→Tag→Zone… vs Director idea→pipes). Make Director/templates the
   primary path, composer the detail editor; surface word "Shot", not "Pipe".
8. **Inspector scope ambiguity** (roadmap: ToolsPanel session-vs-pipe writes
   silent, no divergence flag). Fix: "Editing:" header chip, explicit
   apply-to-pipe/session, amber dot on diverged values.
9. **Silent media-mode coercion + no text mode** (`validators.ts` coerces
   unsupported mode to keyframes silently). Fix: toast/badge on coercion;
   ship `text` mode with dynamic row visibility.
10. **Modal-heavy editing; progress modal unclosable by design.** Fix: inline
    prompt popovers anchored to timeline; X = close-to-pill ("run continues").
11. **Generation comprehension.** Fix: honest ETA/queue wording, plain-language
    errors (cause → next action → copy-diagnostics bundle, redacted), stage
    names in user words over engine jargon. Today: generic ErrorModal + dev log.
12. **Library navigation doesn't scale.** ProjectsPanel has no
    search/filter/sort/recent/pin. Fix: search, Recent, pin/favorite, collapse.
13. **Keyboard layer is 3 shortcuts** (←/→ ±8 frames, Space, Esc). Fix: ±1
    frame step, JKL shuttle, Home/End, Ctrl+Z/S/N/D, Delete, Ctrl+Enter —
    and list them all in the kb popover.
14. **Save state invisible.** Debounced autosave; `unsynced` badge buried in
    ToolsPanel; close guard covers generation, not unsynced edits. Fix:
    topbar save-state chip; flush on close/blur.
15. **Layout rigidity.** Fixed 240 px left column; ToolsPanel mounts only in
    `landscape` layout (verify Generate/Compose reachable in single mode);
    no panel/preview resize handles; no `minWidth/minHeight` on the window.
    Fix: min window ~1100×700, collapsible/resizable panels persisted per
    session, inspector actions available in single layout.

## P2 — polish

- A11y: burn 79 svelte warnings to 0; 202 `title=` tooltips are not labels;
  10–11 px muted meta text likely fails contrast; `prefers-reduced-motion`
  only in Director components — make it global; focus-visible audit.
- Director learnability: preset idea gallery, stub lamps in plain words
  ("skipped — no model"), first-run glossary per block.
- Provider setup: guided card (preset → key → Test → done) + topbar
  chip reads "Ready / Needs setup".
- Surface generation history per pipe (`list_piece_history` exists in
  backend): history strip, revert, A/B compare.
- Keep zero telemetry; state privacy in About/README.

## P3 — engineering quality

- Monoliths: `Workspace.svelte` 3,764 · `provider.rs` 6,616 ·
  `video_flow/engine/seed.rs` 4,385 · `commands/generation.rs` 3,648 LOC.
  Split on next touch by concern (roadmap module-debt item).
- Code-split Director/Settings chunks behind tabs (single 598 KB chunk today).
- Security: `csp: null` + `withGlobalTauri: true` in `tauri.conf.json`;
  no OS-keychain usage found for API keys — move keys to DPAPI/keychain,
  set a real CSP. Log redaction is already exemplary; extend to storage.
- Release hygiene: land Wan2GP branch to `develop`, bump 0.8.0, prune stale
  branches, protect `develop`, commit the dirty `provider.rs` poll-tolerance
  fix. Migrations: 0002 vs 0004 duplicate composer schema + `project_files`
  created in code (`db.rs`) — make migrations the single path.
- CI: Playwright E2E is not a gate (15 specs exist); shard + nightly/smoke.

## 5. Disk & cleanup (14 GB working tree)

Measured 2026-12-05 (D: 79% used, 108 GB free — housekeeping, not urgent):

| Path | Size | Verdict |
|---|---|---|
| `src-tauri/target/debug/deps` | 4.4 GB | Compiled crates — expensive to rebuild (local `cargo test` timed out >260 s cold). Keep. |
| `src-tauri/target/debug/incremental` | 3.3 GB | 5 parallel `vision_machine` unit caches (185 MB–922 MB each). Incremental compilation is what makes debug/test rebuilds hot — sweep orphaned units only (see D2); blanket delete costs a full main-crate recompile, though `deps/` survives. |
| `src-tauri/target/debug/build` | 254 MB | Build-script outputs. Keep with deps. |
| `src-tauri/target/release` | 1.7 GB | Keep if shipping soon; otherwise regenerable. |
| `.agnes/` scratch | 1.9 GB | Mostly ffmpeg platform archives (below). |
| `src-tauri/binaries/` ffmpeg ×4 | 659 MB | Keep host pair `pc-windows-msvc` (~330 MB). Linux pair re-staged by `scripts/build/fetch-ffmpeg.mjs`. |
| `build-state/` | 415 MB | ffmpeg cache + logs, re-downloads. Regenerable. |
| `node_modules` / `.git` / source+assets | 235 MB / 123 MB / ~1 GB | Keep. |

### D1. Non-host / duplicate ffmpeg cleanup — done 2026-12-05 (~2.1 GB reclaimed, verified)

All paths below are gitignored agent/build scratch; canonical copies stay in
`src-tauri/binaries/*pc-windows-msvc*` + pinned source in `NOTICE.txt`.
Reclaim ≈ 1.9 GB:

- `src-tauri/binaries/ffmpeg-x86_64-unknown-linux-gnu` (165 MB)
- `src-tauri/binaries/ffprobe-x86_64-unknown-linux-gnu` (165 MB)
- `.agnes/work/ffmpeg-x1/` (linux64 extracted, ~351 MB)
- `.agnes/work/ffmpeg-x2/` (linuxarm64 extracted, ~266 MB)
- `.agnes/work/ffmpeg-assets/*linux64-gpl.tar.xz`, `*linuxarm64-gpl.tar.xz`,
  `*winarm64-gpl.zip` (~420 MB)
- `.agnes/work/ffmpeg.zip` (57 MB)
- `.agnes/work/ffmpeg-test/` (duplicate win copies, ~337 MB)
- `.agnes/work/ffmpeg-assets/*win64-gpl.zip` (200 MB archive; re-downloadable
  pinned BtbN asset — confirm before including)
- `build-state/ffmpeg-cache/` (verify contents first; ~415 MB incl. logs)

### D2. Target hygiene

- [x] **Sweep done 2026-12-05 — don't blanket-prune `target/debug/incremental`:** it held 5
      parallel `vision_machine` unit caches (185 MB–922 MB each, Nov 22–25).
      Incremental compilation (dev profile, `Cargo.toml`) is what makes
      debug/test rebuilds hot — deleting the active unit's cache costs a full
      main-crate recompile. Orphaned units from feature/profile churn are the
      reclaimable part (the Nov 22 pair alone is ~1.5 GB): use `cargo-sweep`
      (keeps artifacts matching current fingerprints/toolchain) or delete only
      dirs whose mtime does not advance after a fresh build+test touch.
      Never full `cargo clean` unless something is actually broken — the
      `deps/` (4.4 GB) rebuild is the cold path.
      Result 2026-12-05: build+test touch identified 3 active dirs; 6 orphan
      dirs deleted, 3.38 GB → 934 MB (~2.45 GB reclaimed), verify build fresh
      in 0.94 s, active 933 MB cache kept.
- [ ] Add a cleanup script (`scripts/clean.ps1` with `-KeepRelease`) so this
      is one command, and run it on a cadence (e.g. monthly / pre-release).

## 6. Test speed & strength (T-steps)

Measured 2026-12-05, all runs 60 files / 807 tests:

| Config | Duration |
|---|---|
| Before: forks pool, jsdom for every file | 139.11 s |
| `--pool=vmThreads`, jsdom everywhere | 51.02 s |
| Node-env tier alone (52 pure files, 740 tests; 4 files/15 tests fail on window/localStorage) | 15.24 s |
| **Implemented: two Vitest projects (`logic` node / `dom` jsdom, both vmThreads)** | **8.35 s** |

- [x] **T1+T2 done** (`vitest.config.ts`, uncommitted at audit write time):
      vmThreads pool + two-tier projects + Testing Library setup only in the
      `dom` project + `__dirname` → `import.meta.dirname` (kills the Vite
      native-config-loader warning). Verified: 807/807 pass, svelte-check
      0 errors, `npm run build` ✓.
- [x] **T3 done 2026-12-16** Move `src/lib` browser globals to `globalThis`
      (`refCheck.ts` + `settings/store.ts` timers → `globalThis.setTimeout`/
      `clearTimeout`, `saveTimer` typed `ReturnType<typeof setTimeout>`;
      `localStorage` stays dom-tier — no adapter needed by the moved suites;
      `frameGeometry.test.ts` now passes plain rect objects instead of
      `new DOMRect`) so `refCheck` / `freeFormSpec` / `wan2gpMcp` /
      `frameGeometry` run in the node (`logic`) tier. Verified: both shards
      green with the exact CI commands (logic 795, dom 63).
- [x] **T4 done 2026-12-16** Weak-test audit: re-ran the static-import scan
      (71 files now; the suite grew real-import coverage since the audit —
      only 9 files lack a value import from production code). Deleted 7
      tautologies that asserted against inline re-implementations/mocks of
      themselves (`App.test.ts` localStorage self-test,
      `data-persistence.test.ts` mock self-test, `composeSessionVideo.test.ts`
      TS mirrors of Rust builders, `Workspace.test.ts` /
      `ComposerPanel.test.ts` / `ProjectsPanel.test.ts` /
      `session-selection-bug.test.ts` type-only mock-literal finds) — 36
      tests removed (894 → 858), real coverage for those surfaces lives in
      Playwright flows + real-import unit suites. Kept and already labelled:
      `meta-sync.test.ts` (meta/version-sync) and `ffmpegSidecar.test.ts`
      (loads the real shipped staging script). Every remaining suite imports
      and exercises production code.
- [x] **T5 done 2026-12-16** CI: vitest sharded into parallel matrix jobs
      (`unit-tests` logic/dom shards in build.yml; verified locally with the
      exact `--project=` commands), Playwright added as an `e2e` gate job
      (PR/push + nightly schedule), svelte-check warnings budget pinned to
      exactly 0 in the frontend job (S19 made it 0; any regression fails CI).

## Steps backlog (the queue — first unchecked = "what's next")

### Phase 0 — trust
- [x] S1. Confirm + soft-delete + undo toast for project/session; audit all deletes (§P0.1) — **done 2026-12-05** (uncommitted; gates: cargo 504✓, vitest 817✓, svelte-check 0 err, build✓, Playwright 75/75✓ after TimelineSection stale-lane fix, see T5)
  - **2026-12-06 follow-ups:** (a) Session-8 `effect_update_depth_exceeded` root-caused + fixed in `DirectorPanel.svelte` seed effect — `applyScratchEdits` read+mutated `localExtract` inside the effect that writes it (infinite rebuild loop on sessions with stored scratch edits; heap +380MB/switch). Fix: apply edits to the plain seed list before `$state` publish + equality guard + untracked hydration. Verified live in tauri-dev (2× Session-8 restore, 0 errors). (b) Provider preset switch no longer erases the API key: per-preset key/URL memory (`apiKeysByPreset`/`baseUrlsByPreset` on the slot, preserved by settings guards; synthesizes from legacy stored values).
- [x] S2. Undo/redo history in composerStore + Ctrl+Z/Y (§P0.2) — **done 2026-12-16**: snapshot history in `composerStore/history.ts` hooked into `notifyUpdate` (record-before-publish, cap 100/stack, in-place restore; seeded at load/hydrate/resolve, forgotten on eviction). Workspace: Ctrl+Z / Ctrl+Shift+Z / Ctrl+Y (after the typing guard) + undo/redo icon buttons in the preview-meta strip (atlas `undo`/`redo` glyphs). Gates: svelte-check 0 err/80 warn, Vitest 823/823 (6 new `composerHistory` tests), build ✓, Playwright 75/75 + live probe (add-pipe → button undo → Ctrl+Y redo → Ctrl+Z, geometry/no-overlap verified)
- [x] S3. Settings dirty-close guard (§P0.3) — **done 2026-12-16**: all close paths (Esc/overlay/Cancel) funnel through guarded `cancel()` — dirty draft opens an inline discard-confirm (Keep editing / Discard changes); Esc on the confirm only dismisses it; Save never gated. Dirty compare moved to stable key-sorted `settingsDirty()` (`src/lib/settings/dirty.ts`) so key order can't fake dirt. Gates: svelte-check 0 err/80 warn, Vitest 828/828 (5 new settingsDirty tests), build ✓, Playwright 75/75 + live probe (clean Esc silent; dirty Esc → confirm → keep (draft intact) / overlay → discard → key gone on reopen; confirm buttons styled via shared `.discard-actions` button rules in composer-modal.css)
- [x] S4. Topbar save-state chip + flush-on-close (§P1.14) — **done 2026-12-16**: Frame topbar chip (Saved/Saving…/Unsaved, gold dot only when unsaved) driven by per-session save states in Workspace (`persistSessionNow` factored out of the 800 ms debounce, in-flight join, revision-compare completion). `flushPendingSaves()` on window blur and on first Tauri CloseRequested (latch falls through to the backend generation guard — close-blocked flow unchanged, never destroy()). Gates: svelte-check 0 err/80 warn, Vitest 828/828, build ✓, Playwright 75/75 + live probe (Saved→Unsaved on mutation→Saved after debounce; blur flush lands in ~66 ms vs the 800 ms timer; topbar screenshot verified). Probe caught + fixed an in-flight-map leak (sync-complete browser branch raced the map registration → stuck 'unsynced')
- [x] S5. Project export/import + backup-before-migration (§P0.5) — **done 2026-12-16**: `portability.rs` commands — zip export (manifest with project/session rows + composer blobs, full media tree under `media/`, atomic tmp+rename), zip import (new ids, name-clash suffix, media extracted first with zip-slip guard, structural root-path + session-id rewrite in composer blobs, single transaction + cleanup-on-error), `storage_usage` accounting, backup delete (basename-validated), open-data-folder. Version-stamped DB backup generalized in `db.rs::migrate()` (once per app version when data exists, prune to newest 5; 0012 block refactored onto the shared helper). UI: Export button per project + Import in panel header (Workspace handlers, Tauri-only), Storage section in Settings→Tools (data folder, DB/backups/projects sizes, backup delete; never touches the settings draft). Gates: cargo **509 passed**/2 ignored (roundtrip + zip-slip + storage + prune tests), svelte-check 0 err/80 warn, Vitest 835/835 (+7 formatBytes), build ✓, Playwright 75/75 + browser probe (export/import/storage affordances correctly hidden in browser mode; Tauri dialog wiring follows DirectorPanel patterns, not live-probed)
- [x] D1. Non-host/duplicate ffmpeg cleanup per exact list in §5 — **done 2026-12-05**, ~2.1 GB reclaimed, host pair verified intact
- [x] D2. Selective incremental sweep (keep active units, §5) — **done 2026-12-05** (~2.45 GB reclaimed); cleanup script still pending in §5

### Phase 1 — first five minutes
- [x] S6. Onboarding checklist + "Try a sample" Director run + empty-state CTAs (§P0.4) — **done 2026-12-16**: "Getting started" card in ProjectsPanel (5 derived steps via pure `computeOnboardingSteps` in `src/lib/onboarding.ts` — name/provider/project/session/sample, deep-link actions: settings tab, create-project signal, create session, sample run; dismiss persisted per user in localStorage, read reactively on userName). SessionView empty state gains primary CTA (Create a project / New session by context) + Try a sample. Sample bootstrap in Workspace: ensure project+session via existing create handlers, `runFlow(SAMPLE_IDEA)` + `applyFlow(replace)`, land on Pipes tab; browser mode toasts desktop-only. Gates: svelte-check 0 err/80 warn, Vitest 840/840 (+5 onboarding tests), build ✓, Playwright 75/75 + live probe (card 1-of-5 fresh state, CTA/step actions open create modal, sample browser toast, dismissal survives reload — probe caught an empty-userName mount-read bug, fixed with a reactive read; checklist buttons nowrap per vision QA)
- [x] S7. In-app help/manual links; provider readiness in topbar chip (§P0.4, §P2) — **done 2026-12-16**: help popover in Frame topbar (info icon; User guide / releases / issues links via new allowlisted Rust `open_url` command — boundary-checked repo prefix, platform opener spawn; shortcuts list + version footer; Esc/outside-click dismissal) and provider chip now leads with readiness (`Ready · …` / `Needs setup · …`, dot severity unchanged; `transition: all` narrowed). `.topbar-status` overflow fix un-clips both popovers; dev-only RAM chip host moved below the 44px topbar strip so it no longer steals topbar clicks in dev. Gates: cargo **511 passed**/2 ignored (open_url validator tests), svelte-check 0 err/80 warn, Vitest 840/840, build ✓, Playwright 75/75 (chip-wording expectations updated) + live probe (chip reads "Needs setup · Agnes · …", popover open/Esc/outside/toggle all verified)

### Phase 2 — daily editing
- [x] S8. Full keyboard map + popover (§P1.13) — **done 2026-12-16**: `,`/`.` ±1 frame, JKL shuttle (80ms ticks, repeated presses escalate 1→2→4 frames/tick, K/internal stops at bounds; pure `shuttleStep`/`nextShuttleSpeed` in `src/lib/shuttle.ts` + 7 tests), Home/End, Ctrl+S save-now (flush + toast only when work was pending), Ctrl+N new session, Ctrl+D duplicate session (browser mode toasts desktop-only — duplicate is a backend op), Ctrl+Enter generate modal, Delete = active-pipe removal through the existing typed ConfirmDeleteModal (ComposerPanel-owned listener, pipes tab only). Pre-guard modifier block keeps native text undo intact (Ctrl+Z/Y stay behind the typing guard). Handler moved from `.workspace-body` div to window (focus-to-body after modal close made every shortcut dead — probe-caught). Both kb popovers now render one shared grouped snippet (Playback/Editing, strings in constants.ts). Gates: svelte-check 0 err/**79** warn (one fewer), Vitest 847/847, build ✓, Playwright 75/75 + live probe of every key (transport, shuttle start/stop/reverse, Ctrl+S flush+toast, Delete confirm+cancel, Ctrl+Enter modal, Ctrl+N count, Ctrl+D browser toast, both popovers)
- [x] S9. Text media mode + coercion toast (§P1.9) — **done 2026-12-16**: `text` is now a first-class lockable pipe media mode — PipeRow type, store `setMediaMode` chain (MediaMode widened through interfaces/index/pipes/SessionView/Workspace), `effectiveMediaMode` mirror + Rust `seconds_mode_wire` both gained the text flag arm and the text gate fallback (text → keyframe → reference → text; previously a text preferred mode on a text-less model re-sent unsupported text). ComposerPanel toggle gains a Text segment (always offered when the toggle shows; downgrade note explains model fallbacks, wording split for text locks) and rows hide dynamically on text lock on every model class (escape-hatch toggle stays). validators no longer swallow unknown stored modes: normalizePipe reports real coercions (absent legacy values just default), the store collects them (`takeMediaModeCoercions`, drained once) and Workspace toasts "Unsupported media mode on … — switched to Keyframes" after select-loads and boot hydrate. Catalog note: no video model declares `text` in media.modes yet, so the segment relies on the content-aware engine resolution + downgrade note. Gates: cargo **515 passed**/2 ignored (+4 text-lock shaper tests), svelte-check 0 err/79 warn, Vitest 853/853 (+6), build ✓, Playwright 75/75 + live probe (3-segment toggle, text lock hides both rows, keyframes restores, tampered-LS coercion toast on boot hydrate; delegate died on HTTP 429, lane executed in-session)
- [x] S10. Inspector divergence flags + explicit apply scope (§P1.8) — **done 2026-12-16**: VIDEO SETTINGS header carries an "Editing: Session" chip (the fields always write the session, even at pipe focus — previously silent), a scope note while viewing a pipe/segment/tag ("settings below apply to the whole session"), and an amber dot when the focused pipe's crop override diverges (`cropScopeState` pure helper in mediaMode.ts + 3 tests). Crop method is scope-explicit in pipe focus: the select writes the per-pipe override (`setPipeCropOverride` threaded ToolsPanel→Workspace), with "Apply to session" (writes session value) and "Use session value" (clears override) actions; session focus keeps writing the session directly. Gates: svelte-check 0 err/79 warn, Vitest 856/856, build ✓, Playwright 75/75 + live probe (chip, scope note on pipe focus, override sets amber dot, clear restores session value, apply writes session — verified back at session level; cargo unchanged from S9's 515)
- [x] S11. ProjectsPanel search/recent/pin (§P1.12) — **done 2026-12-16**: search input filters projects/sessions by name across the whole library (project-name match keeps all its sessions, session-name match keeps only matches; sessions force-open while searching; explicit "No matches" empty state; Pinned/Recent hide during search), collapsible **Pinned** and **Recent** (top-5 by updatedAt) quick-nav sections above the list, pin toggles on project + session rows (new `pin`/`search` atlas symbols; pinned = pressed-well + full-opacity glyph). Pure helpers `filterPanelProjects`/`recentPanelSessions`/`pinnedPanelEntries` in `src/lib/panelNav.ts` (+9 tests); pins persist per user in localStorage (`vm-pinned-<user>`, reactive read incl. the empty-userName mount case). Gates: svelte-check 0 err/79 warn, Vitest 865/865, build ✓, Playwright 75/75 + live probe (recent order, cross-project search, clear restores, pin session+project, pins survive reload, unpin)
- [x] S12. Drag-and-drop import (keyframe/subject/timeline) (§P0.4) — **done 2026-12-16**: image files can be dropped onto three per-pipe zones in ComposerPanel — the keyframes row and the timeline strip (both import as keyframes into the first unconfigured slot, progressive fill via `isKeyframeConfigured`, slots-full toast) and the subjects row (subject references). Hover shows a dashed accent outline on exactly the hovered zone; a window-level guard swallows stray file drops so the webview never navigates. Files are read in JS to data URIs (`fileToDataUri`/`imageFilesFromTransfer`/`isDroppableImageType` in localImage.ts, +6 tests — png/jpeg/webp/gif only, non-image drops refused with guidance) and stored through the same addKeyframe/addSubjectRef paths as the modals; no Rust resize/durable copy in v1 (data URI is the record, engine accepts `data:`). Gates: svelte-check 0 err/78 warn, Vitest 871/871, build ✓, Playwright 75/75 + live probe (hover outline, keyframe drop 0/3→1/3, timeline drop →2/3, text-file refusal, subject drop in Reference mode; probe caught + fixed a shared hover-key lighting two zones and an off-by-one slot formula upserting slot 2)
- [x] S13. Layout: min window size, collapsible/resizable panels, single-mode actions (§P1.15) — **done 2026-12-16 (probe debt)**: window `minWidth 1100 / minHeight 700` in tauri.conf.json; left column and ToolsPanel are drag-resizable via edge grips (180–400 / 232–460, widths via CSS vars on `.workspace-body`) and collapsible to slim rails via tab buttons on the grips; layout state persists per user in localStorage (`vm-layout-<user>` — deviation from the guide's "per session": layout is workspace chrome, not session content). ToolsPanel moved into a single snippet rendered in the right sheet (landscape/portrait) OR inline under the composer in **single** layout (previously unmounted there — Generate/Compose unreachable). Gates: check 0/79, Vitest 883 (with S14), build ✓, Playwright 75/75 (full suite over this tree). **Live probe debt:** left drag measured live (240→306px); persist-after-reload, collapse rails, right drag and the single-inline mount were NOT re-verified after the probe timed out twice past the first step — re-run a __s13probe-style check when convenient (temp spec removed from tree)

### Phase 3 — generation clarity
- [x] S14. Plain-language errors + diagnostics bundle + ETA wording (§P1.11) — **done 2026-12-16**: `plainFailureFor()` classifies raw provider/engine errors into headline → cause → next action (auth→key settings, 429→busy/wait, network→connection, policy→reword prompt, compose→Output Compose, 5xx→provider-side, fallback keeps raw first line); terminal toast now speaks plain; ErrorModal leads with the hint paragraph above the raw detail and its Copy button emits a **redacted diagnostics bundle** (`buildDiagnosticsBundle`: version/task/plain/raw/stage rollup with `stageKindLabel` user words; `redactDiagnostics` scrubs assigned credentials, Bearer tokens as a unit, sk-/ghp_ keys, long tokens and truncates data URIs — chained-credential bug caught by test and fixed). GenerationProgressModal gains an honest ETA line under the bar ("Providers don't report time remaining — this bar tracks completed steps, not minutes"). +12 unit tests. Gates: check 0 err/79 warn, Vitest 883/883, build ✓, Playwright 75/75 (ErrorModal wiring not live-probeable in browser — no backend tasks; logic covered by unit tests)
- [x] S15. Inline prompt editing; progress X = close-to-pill (§P1.10) — **done 2026-12-16**: tag prompt editing is now an inline popover anchored inside its pipe over the timeline (`TagPromptModal` gained `anchored` mode: transparent full-pipe overlay, compact icon ring, click-outside/Cancel discards, Confirm writes through the same `updateTagPrompt` path; mounted per-pipe in ComposerPanel instead of a centered screen modal). GenerationProgressModal is closable by design now: header ×, backdrop click and Esc all route through `requestClose()` — busy = close-to-pill (run continues, pill reopens), terminal = plain close. Gates: check 0 err/79 warn, Vitest 883/883, build ✓, Playwright 75/75 + live probe (create zone+tag, click chip → single anchored popover inside pipe, edit→confirm persists, reopen shows saved text, cancel discards; vision-QA: no backdrop dim, unclipped; progress X not live-probeable in browser — no backend tasks). Remaining modal-heavy surfaces (global/segment prompt modals) unchanged
- [x] S16. Per-pipe generation history + revert/A-B (§P2) — **done 2026-12-16**: piece history (`list_piece_history`, on-disk per-piece manifest) was already surfaced inside PieceGenPanel (strip + click-to-persist selection = revert); S16 adds the missing compare + row surfacing. **A/B compare** in PieceGenPanel: toggle in the history header (shown at 2+ entries) freezes A at the saved generation (snapshot of initialLocal/Remote at toggle-on) while B follows strip selection (`comparePanes` pure helper + 4 tests); split panes labeled by model/date with explicit **Use B (revert)** (disabled when A===B); thumb clicks now also move B, and the currently-persisted thumb carries an accent ring. **History badges** on KeyframesRow/SubjectRefsRow chips (`×N` when a piece has 2+ generations; counts fetched per ref via `listPieceHistory`, keyed by ref+artifact so fresh generations re-fetch; browser dev stays badge-less). Gates: check 0 err/79 warn, Vitest 887/887, build ✓, Playwright 75/75 + browser probe (graceful degradation: no badges/toggle without backend). Tauri-live A/B + badge verification pending desktop (same class as S5 dialogs); known pre-existing quirk: generations made pre-save under `kf-slotN` refIds don't count toward the saved record's badge

### Phase 4 — ship quality
- [ ] S17. Code-signing + updater + single tag build (§P0.6)
- [x] S18. CSP + OS-keychain key storage (§P3) — **done 2026-12-16**: `security.csp` was `null`; now a strict directive set (self + data/blob/https/media-protocol images & media, ipc/localhost connect incl. ws for WanGP/HMR, inline styles for Svelte style attrs, no unsafe-eval in prod — dev origin localhost:1420 allowed for script/connect). Provider API keys moved out of the settings blob into the OS keychain (`keyring` crate, service `visionmachine`, accounts `api-key:<profile>:<kind>:<preset>`): pure layer `src/lib/settings/secrets.ts` (collect/sanitize/apply, +7 tests); store wires it — persistNow extracts secrets first and stores the sanitized blob only after the keychain holds them, loadSettings hydrates pre-normalize and migrates legacy plaintext blobs (one sanitized re-persist); any keychain failure falls back to the pre-S18 blob behavior, never dropping a key. Rust mirror gained `apiKeysByPreset`/`baseUrlsByPreset` passthrough (previously dropped on desktop save/load — per-preset memory now actually survives; +1 cargo test pinning sanitized-account roundtrip). Gates: cargo 516 passed/2 ignored, check 0/79, Vitest 894/894, build ✓, Playwright 75/75. Desktop-unverified: CSP enforcement + keychain roundtrip need a real Tauri run (browser dev unaffected — keys stay in localStorage there); tauri dev HMR may still want `unsafe-eval` if Vite complains
- [x] S19. Global reduced-motion + contrast/a11y pass, warnings → 0 (§P2, §P3) — **done 2026-12-16**: svelte-check **79 warnings → 0** (verified twice). Global floors in design-system.css: reduced-motion media query completed with `scroll-behavior: auto`, one `:focus-visible` ring everywhere. Contrast: all four themes' `--text-muted` failed 4.5:1 for 10–11px meta (measured 2.27–3.80) — raised to computed ≥4.6 values (root #7e7e93, jetbrains #acacac, steel #939393, light #727272). Warning burn-down by category: modal overlays moved Escape handling to the inner dialog (the pattern SettingsModal already used — Svelte credits the dialog, not the backdrop; also gives every modal a real Esc-close), dialog tabindex ×5, label for/id pairing ×17 (gap-picker group label became role=group + span), icon-button aria-labels (12 scripted, icon-only), img-click previews moved to wrapper buttons (Svelte rejects role on <img>) in Frame/rows/PieceGenPanel, FrameRuler became a real slider (role+aria-valuenow+Arrow/Home/End keys), pipe container keyboard-selectable, untrack() for intentional initial captures (ComposerPanel latch, TimelineSection lane/collapse resets), moveDir/sessionEpoch declared $state, <slot> migrated to children snippet (DirectorHotPath), dead CSS removed (found + fixed a real S13 bug: tools-inline rule needed :global to reach ToolsPanel root). Gates: check **0 err/0 warn**, Vitest 894/894, build ✓, Playwright 75/75
- [x] S20. Monolith splits + code-splitting (§P3) — **done 2026-12-16 (frontend scope)**: code-splitting via vite `manualChunks` (stable `svelte` 49.8kB + `tauri` 15.8kB vendor chunks; app index 616kB). First Workspace monolith seam: panel-layout state/drag/persist extracted to `src/lib/workspace/panelLayout.svelte.ts` runes factory (getters keep template reactivity; Workspace 5156→~5090 lines) — the pattern for further extractions (onboarding/save-state blocks are the next seams). NOT done: Rust monolith splits (provider.rs ~6.6k, seed.rs ~4.4k, generation.rs ~3.6k) — separate follow-up steps, no behavior change attempted there. Gates: check 0/0, Vitest 894/894, build ✓ (chunk list verified), Playwright 75/75
- [ ] S21. Branch/release hygiene: land Wan2GP, 0.8.0, prune branches (§P3)
- [x] T3. `globalThis` for lib timers/storage adapter; move 4 suites to node tier (§6) — **done 2026-12-16** (see §6)
- [x] T4. Weak-test audit (§6) — **done 2026-12-16**: 7 tautology suites deleted (36 tests), remaining 858 all import production code (see §6)
- [x] T5. CI sharding + Playwright gate (§6) — **done 2026-12-16**: vitest matrix shards + e2e gate job + warnings budget 0 in build.yml (see §6); suite 75/75 green
