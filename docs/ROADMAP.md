# VisionMachine Roadmap

Living roadmap. Items marked **[x]** are shipped and verified in code (status
re-checked 2026-11-20 against `feat/bug-batch-nov19` @ v0.7.11 release prep,
pushed to origin). Open items are small and shippable — each links to the
doc/component that owns the detail. Anything "parked" is a known improvement
we deferred on purpose, not forgotten.

---

## ✅ Shipped (verified in code)

- **Session-level "generate all"** — `SessionGenerateModal` + `CompactPipesProgress`
      group runner + auto-compose. Shipped v0.7.3. `docs/session-generation-plan.md`.
- **Session video compose** — "Compose session video" button + auto-compose +
      frame-carousel spliced-frame mapping. Shipped v0.7.3.
      `docs/plan-session-video-and-carousel.md`.
- **Provider engine** — image/video HTTP stages, media tree + secret redaction,
      reference-accessibility pre-check, artifact retry/atomic-rename.
      `docs/provider-engine-tasks.md` (Phases A–E).
- **Agnes model catalog + settings** — catalog, seed, settings store/modal UI,
      per-run model override, keyless-provider red-dot.
      `docs/agnes-model-catalog.md`, `docs/settings-provider-tasks.md`.
- **Keyframe / subject thumbnails** — generated-preview thumbnails with
      readiness dots + force-regenerate. `KeyframesRow` / `SubjectRefsRow`.
- **Folder / media structure (tier 1)** — the E3 per-session/pipe media tree +
      secret redaction (`src-tauri/src/generation/media.rs` `session_media_root`
      + per-pipe layout) is shipped. **This is only tier 1.** The "folder
      structure masterpiece" (profile-level roots, better session/project
      organization, user-visible browsing/management of the on-disk tree) is a
      separate larger task — see the dedicated section below.
- **Two-variant ship** — `tiny` (no ffmpeg) / `full` (bundled ffmpeg sidecar)
      MSI + AppImage. `release-notes.md` v0.7.2–v0.7.4.

### v0.7.11 batch (in release prep — awaiting owner sign-off)

- **Director mode — film-set identity** — idea → novel → film structure →
      step chain; slate take line, tally lamps, script-page scene cards,
      Extract cue sheet; re-run from any step (RETAKE, upstream locked);
      regenerate pipes from the plan (replace / append, per-step replay).
      `docs/manuals/director-mode.md`.
- **Director persistence, end to end** — every take persists as
      `flow.v{N}.json` under the session; restart restores the newest readable
      take (the seed effect's self-cancelling latch is fixed — the restore
      loop now actually loads); take identity stamped on save and re-stamped
      on load so the TAKE line shows the file's real number.
- **Context-driven pacing** — shot density reads the idea: narrative ideas
      breathe, action ideas cut fast; mood steers look, not tempo.
- **Session progress redesign** — pinned "now" strip (active pipe + stage +
      elapsed), single-expand accordion with lazy stage fetch, overall band
      with phase chip, compose outcome band. `docs/manuals/session-generation.md`.
- **Compose selection + junction trim** — pick which pipes to join; per-
      junction signed overlap map (trim/extend) keyed by pipe id, persisted
      with the session; preview a subset without generating the rest.
- **Q/C abolition** — Quality/Creativity controls removed from every UI
      surface (the provider ignores them on almost every route); the data
      model stays — stored defaults still flow silently on img2img.
- **Composer-aligned folder tabs** — Pipes / Director / Extract stay on the
      meta strip, aligned to the composer's left/right edges; active tab
      raised, inactive recessed.
- **Dev-only diagnostics** — Scoreboard tab, RAM/stall pill, and the
      localhost monitor dashboard are DEV-gated; release builds bind no
      diagnostic port (support opt-in: `VM_DASHBOARD=1`).
- **Manuals** — Director mode + session generation/progress guides, English,
      illustrated with live app screenshots; README carries the Director
      value proposition + manual links.

---

## v0.7.11 — release prep status

Prep complete on `feat/bug-batch-nov19` (pushed): version bump, release
notes, manuals, debug audit, diagnostics gating. Remaining gate: **owner
test sign-off**, then merge → `develop` → `production`, tag `v0.7.11`,
push, verify CI + release assets.

Carried items verified against the current code:

- [x] **Remove legacy Agnes Video V2.0** — DONE 2026-11-11 (P1-7): the retired
      `agnes-video-v2.0` catalog entry, the dead `video-job-frames` fps-native
      engine branch + its prechecks block, and the TS `video-job-frames`
      request format are gone; the 2.5-series is the only video engine. Saved
      settings naming the retired id self-heal on load.
- [x] **Per-model video size selection** — SHIPPED: the session resolution
      dropdown offers only the tiers the active model declares
      (`availableResolutionsForModel`), ratios are orientation-filtered, and
      `effectiveVideoAspect` mirrors the Rust shaper.
- [x] **Remove frames from keyframe / subject modals** — verified 2026-11-20:
      no frame-position input remains in `KeyframeModal` / `SubjectRefModal`;
      frame position stays owned by the composer (the remaining frame math
      is the slot-1 "use last frame" action, which is composer-owned).
- [x] **Session generation modal quality pass** — superseded by the v0.7.11
      progress redesign: pinned now-strip tracks the active pipe on terminal
      advance, the accordion expands one pipe's stage list at a time (lazy
      fetch), cancel-all stops the group, and the compact-pipes/group logic
      is pinned by vitest (`compactPipes.test.ts` et al. in the 712-test suite).

### Module-size debt (P3, track-don't-block)
Large single-file modules a future refactor should split (no correctness
issue today; all gates stay green): `provider.rs`, `commands/generation.rs`,
`generation/group.rs`, `generation/compose.rs`, `commands/director.rs`
(sizes as of v0.7.4 — re-measure when splitting). Split by concern when one
of these files next gets a behavior change.

---

## Next target (v0.7.12) — lead 2026-11-20, re-scoped 2026-12-17

Two workstreams, one theme — widen what can generate beyond the free Agnes
tier. **Owner re-scope 2026-12-17:**

- **A — Paid models: OPEN (design deep-dive).** The owner carries a batch of
  survey notes (опросы) to bring in; the billing/entitlement model is settled
  from that before A2–A4 are engineered. Until then A2–A4 stay blocked on A1.
- **B — ComfyUI protocol (THIS RELEASE).** Narrowed from "full local-models
  abstraction" to: **make a valid ComfyUI run ship-proven**. A ComfyUI-class
  server hosts many models × presets, so the release gate is a **correct,
  stable protocol on the common metrics** — not the full hardware-aware
  catalog. Text-only local endpoints (Ollama / LM Studio / llama.cpp) stay
  deferred.
- **C — UI/Product: PARKED.** The open UI/design questions are not ready to
  decide this cycle (see `## Product`).
- **D — Folder structure (Tier 2+): APPROVED** (see dedicated section).

### A. Paid models support (lead — design pending owner material)

Today paid models are **read-only** (visible in Settings, parameters shown,
but can't be confirmed for generation — the `readOnly` gate in `Workspace` /
`ProviderCard` / `GenerateModal`).

- [ ] **A1 — Pick a paid-model billing model** (credit / subscription /
      pay-per-generation) and define the entitlement surface. **BLOCKED on the
      owner's survey/опрос material (to be brought in this cycle).**
- [ ] A2 — Wire an **entitlement / quota check** into the generation start
      path so a paid model becomes generable once the user has access.
- [ ] A3 — Surface **quota / credit state** in the provider chip + Settings.
- [ ] A4 — Backend: persist entitlement + meter usage per generation run.

### B. ComfyUI protocol — release gate (re-scoped 2026-12-17)

The ComfyUI-class workflow server is the concrete local image/video path and
**must work validly for this release**. It fronts many models × presets, so
the v0.7.12 scope is protocol correctness on the shared metrics:

**B1/B2/B3 shipped 2026-12-20 on `fix/upload-media-mode` (mock-proven, no live
engine required — the owner does not probe local engines):**

- [x] **B1 — ComfyUI run is valid end-to-end (transport level)** — the
      reserved `LOCAL_VIDEO_ADAPTER` is now the REAL ComfyUI wire, grounded in
      ComfyUI's own source (`server.py` + `execution.py`, fetched 2026-12-20):
      `POST /prompt {prompt: graph} → {prompt_id}`; `GET /history/{id}` returns
      `{}` while queued/running and, when finished, the record is **SELF-KEYED**
      under the dynamic prompt-id (`{ "<id>": { status: { status_str, completed,
      messages }, outputs: { "<node>": { videos: [{filename, subfolder, type}] } } }`);
      `GET /view?filename=…&subfolder=…&type=…` streams the bytes. Two GENERIC
      transport primitives were added (no vendor-specific code in the engine):
      a `*` "single-child" wildcard in the adapter dot-paths (descends one dynamic
      key level — the history record + the dynamic node-id `outputs` map), and a
      `content` artifact `filenamePath` → `content_view_url` builder for the
      dynamic `/view` URL. Proven WITHOUT a live engine by two mock-ComfyUI
      tests through the REAL `run_video_adapter` (`b1_comfyui_class_protocol_is_
      valid_end_to_end` + the error-status half): upload-media swap → `/prompt` →
      self-keyed `/history` poll (queued `{}` = still running, terminal record =
      success/error) → dynamic `/view` download → media-tree + `output.json`
      landing. The per-preset WORKFLOW GRAPH (node ids + class types) remains
      the Tier-B slice — the transport proves the protocol; the graph is preset
      data. The owner's single live run on a real engine flips the rows
      `pending` → live-verified (F-style, no mocks shipped).
- [x] **B2 — Protocol on the common metrics** — progress/terminal/cost ride
      the SAME shared `VideoAdapterSpecWire` as every cloud adapter (the
      re-scope rule: per-model/preset variance rides the catalog, never the
      transport). ComfyUI adds nothing to the transport beyond the two
      generic primitives above; its variance (graph payload, `/view` filename
      path, upload route) is catalog data.
- [x] **B3 — Settings: keyless endpoint + health probe** — the `local-video`
      preset is keyless (`auth: "none"`) and its health route is the kind-aware
      `pingPath.video = /system_stats` (ComfyUI's public device/queue JSON, no
      auth), wired through `ProviderCard`'s `testProvider({pingPath, auth,
      transport})`. The probe plan is a pure unit-tested seam
      (`resolve_probe_plan` in `commands/settings.rs`): keyless + `/system_stats`
      = a bare GET that sends NO key header (a `none` scheme never leaks a
      present key), and `describe_provider_status` already splits
      transport-offline (`None` = "cannot reach") from server-up incl. 5xx
      (`Some(code)` = reachable) — distinct from provider outages. Verified by
      `keyless_local_probe_plan_is_a_bare_get_with_no_key`.
- *Deferred to a later release:* full local-text abstraction (Ollama / LM
      Studio / llama.cpp), hardware-aware catalog + capability limits, and the
      per-preset ComfyUI WORKFLOW GRAPH templates (node ids / class types /
      input links — the Tier-B slice; the transport is proven, the graph data
      ships per-preset when a preset owner verifies it live).

### Backlog (carried, not leading)

- [x] **Tools panel view pass — closed by S10 (2026-12-16).** The
      session-vs-pipe divergence UX shipped as the inspector scope
      (`docs/product-quality-guide.md` S10): "Editing: Session" header chip,
      a scope note while a pipe is focused, and an amber divergence dot when a
      pipe's crop override differs from the session value. (Carried from
      v0.7.8/v0.7.9 targets.)

---

## Release pipeline (GitHub Actions → GitHub Release)

The tag-pushed release flow works end-to-end (`v0.7.4` proves it):
guard → Windows MSI (tiny + full) → Linux AppImage (full) → single published
release.

> **Owner status 2026-12-17 (E).** Split into **light updates** (cheap,
> lands with a near-term tag) and **heavy items** (separate, blocked on a
> signing cert / external assets). The goal is cheap, frequent updates;
> the heavy work is carved out so it does not hold the light path.

### E-light — land with a near-term tag

- [ ] **Rename release assets to `VisionMachine_tiny` / `VisionMachine_full` /
      `VisionMachine_full.AppImage`** (drop the platform extension, keep the
      variant). Touches the capture + publish steps in
      `.github/workflows/release.yml` and the release-notes body.
- [ ] **Stop the `build.yml` tag-run from double-building installers.** CI's
      `release` job still builds the same installers on tag push as compile
      gates; now that `release.yml` owns publishing, that's redundant. Gate the
      CI `release` job out of the tag trigger to cut tag-push build cost.
- [ ] **AppArmor guidance on Linux** — document the allow step (or ship a
      signed/patched AppImage) so first-launch isn't blocked on AppArmor.
- [ ] **Per-platform install layout doc** — document expected on-disk
      locations (and where generated frames / composed videos land) for
      support — the media-tree root resolution is in `media.rs`
      `session_media_root`.

### E-heavy — separate, blocked on a signing cert / external assets

- [ ] **Code-sign the Windows MSIs.** No cert configured; SmartScreen shows an
      "unknown publisher" warning today (noted in the release body). Add a
      signing step + secret once a cert is available.
- [ ] **Auto-update channel.** No updater wired yet. Once a signing cert
      exists, add `tauri-plugin-updater` + a release-update manifest so full-
      variant users can pick up patches without a manual re-download.
      *(Blocked on the signing cert above.)*
- [ ] **Wire a macOS installer.** Btbn publishes no darwin ffmpeg asset, so the
      `macos-arm64` row in `build.yml` is commented out; Linux/Windows are the
      only published platforms. See the 3-step re-enable note block in
      `.github/workflows/build.yml`.

---

## Repo / community profile

GitHub's community page reports **no license + missing profile files** even
though `LICENSE`/`NOTICE.md`/`CONTRIBUTING.md`/`CODE_OF_CONDUCT.md` are
committed. Root cause: **the repo's default branch is `main`, a stale
ancestor of `production`**. GitHub reads the community profile (license
badge, contributing, CoC, CODEOWNERS/dependabot/issue+PR templates) from the
*default branch only*, and `main` predates the GPL-3.0 `LICENSE` and the
`.github` config that landed on `production`. So the detector sees none of it.

Two distinct fixes (do both):

- [x] **Default branch: keep `main` (decision 2026-10-26 — do not switch
      to `production`)**. `main` stays the repo default branch. Trade-off
      accepted: GitHub's community page reads the profile (license badge,
      `CONTRIBUTING`/`CODE_OF_CONDUCT`, issue+PR templates, `CODEOWNERS`/
      dependabot config) from the *default branch* only, so it will keep
      showing "no license / missing files" — the license itself lives in the
      repo (`LICENSE` = verbatim GPL-3.0 + `NOTICE.md`) and on every GitHub
      Release. Re-open this item only if the community-page badge ever
      becomes a requirement.
- [x] **Make `LICENSE` the verbatim canonical GPL-3.0 text** (shipped
      v0.7.10): the file is now a byte-exact copy of the GNU distributed
      `gpl-3.0.txt` (verified against two independent mirrors), no custom
      preamble, complete tail. The copyright + the full `VISIONMACHINE
      ATTRIBUTION ADDENDUM` live in `NOTICE.md` (the standards-compliant home
      for copyright + extra conditions; the §4/§14 legal effect is
      unchanged), and `NOTICE.md`'s stale "addendum is in LICENSE" reference
      was fixed.

---

## Folder structure masterpiece (bigger, separate task)

Tier 1 (the media tree) is done. The rest is a dedicated workstream.

> **Owner status 2026-12-17 — APPROVED (D).** The whole tier-2+ workstream is
> green-lit; it is on the active roadmap, not parked.

- [ ] **Profile-level roots** — a stable per-profile on-disk root so multiple
      accounts don't collide under one app-data dir.
- [ ] **Better session organization** — a project → session → pipe tree the
      user can actually browse/rename/relocate, not just an implicit E3 layout.
- [ ] **User-visible media management** — in-app view of where frames / composed
      videos / sidecars land, with open-in-explorer + cleanup/prune actions.
- [ ] **Document the layout** for support (pairs with the "Per-platform install
      layout doc" item above).

---

## Product

> **Owner status 2026-12-17 — PARKED (C).** The open UI/design questions in
> this section are NOT ready to decide this cycle; they stay parked, not
> dropped. (Right-panel divergence and the text-mode items below are already
> closed by the S-batch — marked `[x]`.)

### UI — top panel (design, resizing, more functions)

`Frame.svelte` is a static preview surface with no resize logic:

- [ ] **Top-panel resize** — let the frame/preview region be resized (drag
      handle or a fixed set of sizes), persist the chosen size per session.
- [ ] **More functions** — add the playback controls that the carousel +
      preview need (play/pause, frame step, loop, speed) beyond the current
      frame-carousel sweep.
- [ ] Design pass: confirm the layout hierarchy (preview vs. carousel vs.
      composed session video) reads well and the "Open in preview" restore path
      is discoverable.

### Right panel — better session/pipe divergence

- [x] **Closed by S10 (2026-12-16, §P1.8).** The session-vs-pipe divergence
      UX shipped as the inspector scope: an "Editing: Session" header chip,
      a scope note while a pipe/segment/tag is focused, and an amber
      divergence dot when a pipe's crop override differs from the session
      value; crop is scope-explicit with "Apply to session" / "Use session
      value" actions. See `docs/product-quality-guide.md` S10. The remaining
      length/fps/resolution divergence flag stays open under
      Resolution / size selection below.

### Resolution / size selection

Session-level 480p/720p/1080p exists in `ToolsPanel`, but `resolutionPresets.ts`
is a **placeholder** pending provider-sourced sizes:

- [ ] Source the **sizes each provider actually supports** from the provider
      API / catalog and surface them (replace the hard-coded 480/720/1080p
      options with per-model limits, e.g. the `1K/2K/3K/4K` sets in
      `catalog.ts`).
- [ ] Orientation-driven default already maps to a resolution
      (`resolutionPresets.ts`); keep it, but make it respect the provider's
      supported set.
- [ ] Validate the chosen resolution against the active model's `limits`
      (already partially in `prechecks.ts`).

### Keyframes / subjects — preview

Thumbnails + readiness dots + regenerate are shipped. Open polish:

- [ ] **Live preview of the generated frame** at the keyframe/subject position
      in the top-panel frame (not just the chip thumbnail) — "where does this
      keyframe land on the timeline" scrubbing.
- [ ] Batch-preview / hover-zoom on the chip thumbnails.

### Save the selected mode (keyframes / subjects / text) + dynamic UI

A **`pipe.mediaMode`** persists (Rust `media_mode` with a `'keyframes'
default, carried in the composer JSON blob). **Owner status 2026-12-17:
closed by S9 (2026-12-16, §P1.9).**

- [x] **Add a `text` mode** — SHIPPED S9: `text` is a first-class lockable
      pipe media mode; the ComposerPanel toggle gained a Text segment and
      rows hide dynamically on a text lock on every model class.
- [x] **Dynamic row visibility** — SHIPPED S9 with the same media-mode
      wiring (rows driven by the effective mode, not a two-mode pair).
- [x] **Round-trip coercion surfaced** — SHIPPED S9: `normalizePipe`
      reports real coercions, the store collects them
      (`takeMediaModeCoercions`, drained once) and Workspace toasts "
      Unsupported media mode on … — switched to Keyframes" after
      select-loads and boot hydrate.
- *Note for the record:* no video model declares `text` in `media.modes`
      yet, so the Text segment relies on the content-aware engine resolution
      + the downgrade note.

### Provider catalog / model list

- [ ] Surface the full Agnes model catalog in the provider picker with the
      paid/free + per-model `limits` (resolutions, seconds, tags) already in
      `catalog.ts`.

### Known limitations to close (from the v0.3.0 doc)

> **Owner status 2026-12-17 — OUT OF SCOPE for now (F).** Tracked, not
> dropped, but explicitly excluded from the current cycle. Re-opened only
> when the owner lifts the deferral.

- [ ] **Multi-user isolation** — profiles exist but cross-user isolation is
      untested.
- [ ] **Mobile / responsive** — timeline UI is desktop-first; responsive pass
      needed.
- [ ] **Real-time collaboration** — no multi-editor sync yet.
- [ ] **Playwright E2E gate** — CLOSED by T5 (2026-12-16): Playwright is a
      CI `e2e` gate job (PR/push + nightly), the 75-spec suite is green.
      Marked done below once verified against the running CI.

---

## Build / tooling

> **Owner status 2026-12-17 (G).** Keep the `--light` release build — do NOT
> move to larger runners this cycle; the larger-runner path stays deferred.

- [ ] **Larger runners.** `--light` keeps release builds inside GitHub's
      default-runner RAM. **Deferred by owner decision 2026-12-17 (G):** keep
      `--light` for now; re-open only when we move to larger self-hosted
      runners, which would let us drop `--light` to restore full LTO / codegen
      units.
- [x] **`fresh-reef` branch — RESOLVED 2026-11-20, deleted.** Verified
      obsolete: its prompt-engine XML rewrite + fps-inherited seconds math
      already landed on `develop` as `10d372d` (rebased equivalent of
      `39c476f`); `tests/unit/promptEngine.test.ts` is byte-identical, and
      develop's `promptEngine.ts` is one cast-fix ahead. Its settings
      additions are superseded (Q/C abolished). Local branch deleted with
      owner approval; it never existed on origin.
- [ ] **cargo + ffmpeg cache warm on CI** — both already cached; confirm the
      cache-hit path holds across the double-build consolidation above.

---

## How to ship a version (checklist)

1. Bump `version` in `package.json` (**the single source of truth** — the
   release-version-rules skill owns this; never hand-edit the derived files).
2. `npm run sync:meta` (or let `beforeBuildCommand` run it) to align
   `src-tauri/tauri.conf.json`, `Cargo.toml`, `Cargo.lock`, and
   `src/constants.ts` FROM `package.json`.
3. Commit on `production`, push.
4. `git tag vX.Y.Z && git push origin vX.Y.Z` — the guard only builds tags
   reachable from `production`.
5. Watch the `Release (build on tag)` run; the release page gets
   `VisionMachine_tiny` / `VisionMachine_full` / `VisionMachine_full.AppImage`
   (once the asset-rename task above lands) plus the release-notes body.

> The release-notes text lives in the `publish-release` step of
> `.github/workflows/release.yml` — edit it there and future tags inherit it.
