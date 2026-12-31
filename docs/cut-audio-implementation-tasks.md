# Cut Audio Composition — Implementation Task List

Task breakdown for `Cut_Audio_Composition_Implementation_Specification.docx`
(spec v1.0, 2026-12-31). Sequenced per spec §13; each task lists its
inputs, deliverable, done-criterion, and the spec section it satisfies.
Decisions from spec §16 are Phase 0 tasks: they produce a short decision
note + test vector, not code.

## Current-state facts (verified on `fix/upload-media-mode`, 2026-12-31)

- Audio today = `FinalCutTrack[]` inside `SessionFinalCut.tracks`
  (`final_cut_json` column, `get_final_cut` / `save_final_cut`), with
  `spans` (`whole` | per-pipe windows), `placeAtFrame`/`placeLenFrames`,
  `srcInSec`/`srcOutSec`, fades, gain, `voice` payload for TTS/recorded.
- Mastering is a **separate** persistence piece
  (`composers.composition_preset_json`, `save_composition_preset`) — spec
  §4.6 wants `mastering` inside the composition root; Phase 0 decides how.
- The master timeline is approximated **twice**: frontend `usedFrames`
  (`cutStore.ts`) and Rust `pipe_windows` (`final_cut.rs`) — spec §5.1
  forbids this; one canonical Rust `PipeTimeline` replaces both.
- The FFmpeg audio graph is static-per-track in `final_cut.rs`
  (`compose_final_cut`); DSP/sidechain in `dsp.rs`.
- `media-samples/` (repo) holds real pipeline-stage fixtures; the
  synchronization fixtures required by spec §14.3 (frame markers + beeps at
  known sample positions) do not exist yet — that is task T1.5.

---

## Status (2026-12-31, `fix/upload-media-mode`)

Completed & pushed (16 commits `4777254..471f645`):

- **Phase 0** — all 8 decision notes in `docs/cut-audio/decisions/` (`T0.1-video-timing.md`, `T0.2-0.8-decisions.md`).
- **T1.1/T1.2** — `pipeline_timeline.rs` canonical service (exact rational math); `final_cut.rs` audio graph routed through it; legacy float `pipe_windows` deleted.
- **T1.3** — `buildPipeTimeline` TS mirror + `get_pipe_timeline` command; `CutPanel` no longer second-approximates (`usedFrames`/`overlapFrames` sum replaced).
- **T1.4/T1.5** — 13 timeline tests (N-crossfades, fractional-fps, boundary, samples) + deterministic sync fixtures (`media-samples/08-sync/`, sample-exact beeps + 48f testsrc, regenerable).
- **T2.1/T2.2** — composition model (`AudioSource/Placement/Lane/Group/OriginalAudioSettings/SessionAudioComposition v1`) persisted inside `final_cut_json`.
- **T2.3** — `migrate_legacy_composition` (spans/voice/missing-asset rules) + 8 tests.
- **T2.4** — TS data contract (`src/types/app.ts`) + camelCase wire-shape parity test.
- **T3.1/T3.2** — `build_composition_audio_graph` (dynamic, source-deduped) + structured `AUDIO_*` validation; comp path wired into `compose_final_cut`.
- **T3.3** — full `filter_complex` integration test through the real `graph_validation` gate.
- **T3.4/T0.6** — DSP sidechain control-signal audit + all-DSP-off post-pass made a byte-identical no-op (early return).
- **T4.2** — viewport-aware waveform (`read_audio_peaks` `-ss/-t` slice decode).
- **T5.1** — `validate_final_cut_audio` command + pure `validate_audio_composition`.
- **T6.2** — migration parity tests (legacy spans resolution == migrated placement offsets).

Open (UI-last per spec §13, deliberately NOT started): **T5.2** minimal
functional interface. Backend + persistence + model + graph + validation +
preview engine (T4.1) + **measured acceptance pass (T6.1, renders through the
real ffmpeg onto the T1.5 sync fixture and verifies where the beeps actually
land)** are all in place and pushed; the UI has a clean API to consume
(`get_pipe_timeline`, `validate_final_cut_audio`, `preview_composition_audio`).

Guardrails green at `5a30afa`: `cargo test` 602/0, `svelte-check` 0/0,
cutStore cube 26/26.

---

## Phase 0 — Inspections & decisions (spec §16). Each task ends with a
## short decision note committed under `docs/cut-audio/decisions/` + a test
## vector where one is possible. Nothing in Phase 1+ may start until the
## decision it depends on is written.

| # | Task | Spec | Depends |
|---|---|---|---|
| T0.1 | Inspect the current FFmpeg **video** graph in `final_cut.rs` and document the exact transition timing: overlap duration in frames, crossfade offsets, frame rounding, how the total assembled duration is produced. Test vectors: (pipes, ranges, transitions) → expected total frames. | §5.2 | — |
| T0.2 | Define the serialized time representation for placement `start`/`duration`: integer master frames + sub-frame rational? sample-exact? Document the rounding policy for every conversion (frame ↔ rational time ↔ samples @ rate ↔ source-local samples). | §5.3, §16 | T0.1 |
| T0.3 | Define source-range and loop semantics: end-exclusive ranges, what `loop` means at the last repeat (truncation at placement end), min duration, zero-length rejection. | §4.2, §16 | T0.2 |
| T0.4 | Decide original-video-audio extraction under trims + crossfades: per-pipe segment extraction with the same overlap math as the video graph, mixed as one system source. | §4.5, §16 | T0.1 |
| T0.5 | Solo semantics: default **global** solo (any soloed lane → all others ducked/muted). | §16 | — |
| T0.6 | Audit `dsp.rs` sidechain/control routing: which channel drives voice-driven processing today; write a test proving the intended control signal reaches it. | §7.4 | — |
| T0.7 | Out-of-film placement policy: preview = play the in-range portion, report the overflow; final render = same + `AUDIO_PLACEMENT_OUTSIDE_FILM` warning; nothing silently dropped. | §6, §16 | T0.2 |
| T0.8 | Decide where `mastering` lives: keep the separate `composition_preset_json` piece and reference it from the composition root (recommended: avoids migrating an in-use column), or embed it. Either way the persisted document carries `version`. | §4.6, §10 | — |

## Phase 1 — Canonical `PipeTimeline` (spec §5, §13 step 1, tests §14.1)

| # | Task | Depends |
|---|---|---|
| T1.1 | Rust `PipeTimeline` service (new module under `src-tauri/src`): `build_pipe_timeline(ranges, transitions, fps_rational)`, `total_duration`, `pipe_windows`, `master_time_to_pipe_contributors` (returns BOTH contributors inside a crossfade + blend progress), `pipe_source_frame_to_master`, `master_time_to_audio_samples(sr)`. fps as rational num/den, no cumulative float adds. | T0.1, T0.2 |
| T1.2 | Replace `pipe_windows` in `final_cut.rs` with the service; compose output for existing fixtures must stay byte-identical in timing (regression test). | T1.1 |
| T1.3 | Frontend consumes backend-computed timeline (command returns the timeline; `cutStore` keeps only display math). No second approximation. If a TS mirror is unavoidable for instant display, add parity tests against shared JSON fixtures. | T1.1 |
| T1.4 | Timeline tests (§14.1): sequential no-transitions; 1 and N crossfades; differing trims/durations; fractional fps; very long film (rounding drift); crossfade dual-contribution mapping; FE/BE parity per fixture. | T1.1–T1.3 |
| T1.5 | Build the deterministic **sync fixtures** into `media-samples/`: video with visible frame markers + audio beeps at known sample positions (regenerable, documented in its README). All §14.3 synchronization tests use these. | T0.1 |

## Phase 2 — Data model, persistence, migration (spec §4, §10, §13 step 2, tests §14.3)

| # | Task | Depends |
|---|---|---|
| T2.1 | Types (TS `$types` + Rust structs, camelCase wire): `AudioSource`, `AudioPlacement`, `AudioLane`, `AudioGroup`, `OriginalAudioSettings`, `SessionAudioComposition { version, sources, lanes, groups, placements, originalAudio }`. Enforce the spec's field ownership rules (no placement fields on the source; no source-kind restrictions). | T0.2–T0.4 |
| T2.2 | Persist inside the existing boundary: `final_cut_json` document gains the versioned composition (field name per T0.8); `save_final_cut` stays the only writer (atomic, single column); `voiceDraft` untouched (it stays a draft concept until an explicit commit creates source+placement). | T2.1, T0.8 |
| T2.3 | **Migration** legacy `tracks[]` → composition: `spans:['whole']` → one continuous placement over the master; `spans:[p_i…]` → N placements at the *current* `pipe_windows` coordinates (documented: spans semantics = per-window segments, NOT one continuous piece); explicit `placeAtFrame`/`placeLenFrames` honored; `srcIn/OutSec`, fades, gain, loop carried; voice payload → `AudioSource.metadata`; unresolved/missing `assetPath` preserved with a repair flag (never dropped); one source per distinct `assetPath` (no file duplication, no source duplication on re-save = idempotent). | T2.1–T2.3 deps + T1.1 |
| T2.4 | Migration fixtures from **real** legacy saved sessions (pull `final_cut_json` docs from the owner's `hi4` project tree covering: whole-film tracks, selected pipe spans, explicit frame placement, loop, trims, fades, repeated source). Round-trip test: load → save → load is stable; migrated audio offsets match legacy `compose_final_cut` output within documented tolerance. | T2.3, T1.5 |

## Phase 3 — Dynamic FFmpeg audio graph (spec §7, §13 step 3)

| # | Task | Depends |
|---|---|---|
| T3.1 | Graph builder from composition: per enabled placement — decode → atrim (source range) → aloop/trim-to-duration → normalize resample/channels → adelay/asetpts at canonical offset → afade(in/out) → volume(placement gain) → per-lane amix → lane gain + mute/solo → sum with original audio → existing DSP/mastering chain. Input count = actual placements (no hard-coded N). Deterministic unique labels per stage. | T2.1, T0.3, T0.5 |
| T3.2 | Pre-render validation with structured codes (`AUDIO_SOURCE_MISSING`, `_SOURCE_UNREADABLE`, `_PLACEMENT_INVALID_RANGE`, `_PLACEMENT_INVALID_DURATION`, `_LANE_MISSING`, `_PLACEMENT_OUTSIDE_FILM`, `_UNSUPPORTED_FORMAT`); warnings (out-of-film) distinct from fatals; errors name the offending source/placement/lane. | T3.1 |
| T3.3 | Render integration tests on the sync fixtures (§14.2 list + §14.3): render the final, measure actual placement offsets vs expected within sample/frame tolerance — not just unit checks of computed numbers. | T3.1, T1.5 |
| T3.4 | DSP/sidechain regression: the T0.6 control-signal test must pass unchanged against the new graph; mastering behavior byte-identical for a composition with a single non-voice placement. | T3.1, T0.6 |

## Phase 4 — Synchronized composition preview (spec §8, §13 step 4)

| # | Task | Depends |
|---|---|---|
| T4.1 | Composition preview: one shared mix path (temporary preview render via the T3.1 graph over the requested master interval, or a synchronized playback engine) — explicitly NOT one `<audio>` per placement. Start from arbitrary master time; honor mute/solo/enable/gains/loops/fades; cancel in-flight render on composition change; cache key derived from all affecting inputs. | T3.1 |
| T4.2 | Waveform API: viewport-aware / multi-resolution (extend the current `decodePeaks` path; no full-source full-res decode for a small visible range). | T2.1 |
| T4.3 | Source preview kept separate (the current per-row ▶ becomes source-preview semantics) and never presented as synchronized final playback. | T4.1 |

## Phase 5 — API layer for the future UI (spec §9, §13 step 5)

| # | Task | Depends |
|---|---|---|
| T5.1 | Expose the commands the two future views need: timeline data (windows, contributors, duration), composition (sources/placements/lanes/groups), validation results, waveform slices. One command per concern; stable identifiers across calls so a selection in the overview keeps identity in the work area. | T1.1, T2.2, T4.2 |
| T5.2 | Minimal functional interface (deliberately unpolished) exercising: add source, add placement on lane, move/trim/fade/gain, mute/solo, original audio toggle, preview, validate, render. This is the §18 milestone UI, not the final design. | T5.1, T4.1 |

## Phase 6 — Acceptance (spec §15, §18)

| # | Task | Depends |
|---|---|---|
| T6.1 | Run all §15 acceptance criteria as a scripted pass on the minimal UI + sync fixtures; document results. | T5.2 |
| T6.2 | Migration parity sign-off: every real legacy fixture from T2.4 renders to the same offsets as legacy output. | T2.4, T3.3 |
| T6.3 | Repo hygiene: decision notes under `docs/cut-audio/decisions/`, sync fixtures documented in `media-samples/README.md`, no second timeline approximation left in frontend, old `FinalCutTrack`-only path deleted (not just bypassed). | all |

---

## Explicitly NOT in this milestone (spec §2–§3, §12)

- Final visual design, panels, gestures, styling (§3 out-of-scope).
- DAW features: MIDI, automation curves, VST, time-stretching (§3; loop only).
- Ripple/retime/Pipe-anchoring of audio on video edits — spec §11 fixes the
  first version to **absolute positions + structured warnings**.
- Any change to global session state, undo/redo, or composers outside the
  final-cut boundary (§2).

## Risks to track

1. **T0.1 is the critical gate** — every downstream formula is invalid until
   the actual video transition timing is documented; do not start Phase 1
   math on assumptions.
2. Two-timeline drift exists today (frontend `usedFrames` vs Rust
   `pipe_windows`); any work that changes ranges/transitions before T1.2
   lands will have to be re-done.
3. Crossfade regions mean the original-audio mapping (T0.4) is the only
   place where "audio follows video" is not a simple segment concat.
4. Migration idempotency (T2.3) — the biggest regression risk for existing
   sessions; T2.4 fixtures are the guardrail, build them before editing the
   migrator.
