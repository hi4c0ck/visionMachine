# T5.4.0 — Audio Timeline & Continuous Playback: Integration Contract

Gate document for T5.4 (Cut Audio Timeline & Continuous Playback). Audited at
HEAD `3b146b4` (branch `fix/upload-media-mode`). No implementation here — the
map, the missing links, the two interface schemes and the FE/BE contract
list. T5.3 cubes are **not** rewritten; integration changes are listed as
proposals that preserve the T5.3 contract.

---

## 1. Map of the existing implementation (what really runs today)

### 1.1 Where Project-Time ↔ Sample conversions actually happen

| Path | Location | Current math | Verdict |
|---|---|---|---|
| Compose graph (placement time) | `commands/final_cut.rs` L1256–1291 | `atrim=start/end` from `sourceInSec/OutSec` f64; `atrim=end` from `duration_frames as f64 / fps`; `adelay` ms from `start_frame as f64 / fps` × 1000, cast `as u32` | **Drift point #1** — project-domain → time/sample boundary goes through f64 seconds and a `u32` fps; not the T5.3 `frame_to_output_samples` path |
| Compose graph (source trim) | `final_cut.rs` L1256–1262 | `sourceInSec/OutSec` (f64 seconds, source domain) | Source-domain seconds are legitimate *for ffmpeg* (`atrim` takes source seconds). Kept as-is; exact-sample migration is additive (§3.3) |
| Pipe timeline (FE mirror) | `cutStore.ts` `buildPipeTimeline` L334–366 | float fps, `Math.round((base*fps0)/fps)` per pipe | Documented P2 sequential-concat mirror; per-pipe windows only — acceptable; **not** the placement boundary math |
| Pipe timeline (BE) | `commands/pipeline_timeline.rs` `PipeTimeline` | exact i128 `Rational`, per-clip fps | Canonical — untouched by T5.3/T5.4.0 |
| Pipe windows → frames (BE IPC) | `final_cut.rs` `get_pipe_timeline` L1495 | `w.start.to_f64() * fps_n as f64 .round()` → u32 | **Drift point #2** — the exact rational window start is mapped through f64; should be integer-exact (i128 `round(start·fps)`), same semantics, no float |
| Sample-exact mapping | `pipeline_timeline.rs` `master_time_to_audio_samples` (L322) | exact i128 round-half-up | **Exists but is unused in production** (tests only). This is the anchor the production mixer must consume |
| Placement boundaries (BE) | `final_cut.rs` validation L854, L1151 | `sourceInSec ≥ sourceOutSec` f64 compare | Fine as validation; the *mixer* (T5.4.1) will use sample-exact windows instead |
| Time display (FE) | `cutStore.ts` `fmtTime` L168 | `m:ss` from float seconds | Display only (§2.1 allows display seconds; the stored coordinate stays a frame) |
| Waveform (BE IPC) | `commands/media_audio.rs` `read_audio_peaks` L259 | decodes `{path, buckets, startSec?, endSec?}` (f32 s) → `{peaks: f32[], duration: f32}`; T4.2 viewport-window decode already exists | Source-domain window in seconds — the FE computes that window via the timebase (§3.2 item W) |
| Preview (BE IPC) | `final_cut.rs` `preview_composition_audio` | one-shot rendered temp WAV | Stays as the "listen to rendered preview" path; **not** the live transport (§10.7: no temp-file IPC bypass; live playback = new IPC surface, T5.4.1) |
| Session fps storage | `models/composer.rs` L593 `fps: u32`, `SessionData.fps: number` | integer fps | **Cannot represent 29.97/23.976.** Migration proposal §3.4 (owner-gated) |

**Headline:** T5.3's `ProjectTimebase` / `projectTimebase.ts` are proven
standalone cubes; **no production path consumes them yet.** The two drift
points above are the concrete integration work (a list, not a rewrite):

1. `final_cut.rs` L1256–1291 — route the placement time boundary
   (`start_frame`, `duration_frames`) through `ProjectTimebase::
   frame_to_output_samples` / `range_to_output_samples` instead of
   f64-seconds + `as u32` ms cast. Source-domain `atrim` seconds stay
   (ffmpeg's own domain); only the **project→output** boundary changes.
2. `get_pipe_timeline` L1495 — integer-exact `startFrame` from the rational
   window start (`round(start.num·fps / start.den)` in i128), replacing the
   f64 multiply.
3. Production mixer (T5.4.1) consumes `master_time_to_audio_samples`-class
   exact mapping (the `PipeTimeline` helper + `ProjectTimebase`), never f64.

All three **preserve** the T5.3 contract (same round-half-up policy, same
independent-boundary rule); they only route existing work through the proven
cube.

### 1.2 Composition model (what the editor stores)

`src/types/app.ts` L618–688 (mirrored in Rust wire `final_cut.rs`):

- `SessionAudioComposition { version, sources[], lanes[], groups[], placements[], originalAudio }` — the T5.2 single source of truth; persisted inside `final_cut_json`; legacy `tracks[]` sidecars auto-migrate on load (P5) and reopen unchanged (round-trip test `p5_legacy_cut_migrates_and_reopens_as_v1_passthrough` green).
- `AudioPlacement { startFrame, durationFrames, sourceInSec?, sourceOutSec?, gainDb?, fadeInSec?, fadeOutSec?, loop?, enabled? }` — **project-domain** in frames (session fps), **source-domain** trims in seconds.
- `AudioLane { orderIndex, gainDb, muted, solo, enabled }` — a mix bus (vertical organization only; never a time coordinate).
- `AudioGroup` — organization only.
- `AudioSource { assetPath?, durationSec?, sampleRate?, channels?, metadata?, voice? }` — the source's own domain; `sampleRate` already probe-derived.

The T5.4.2 contract **pins** exactly these invariants:

| Rule | Contract |
|---|---|
| Pipe | video backbone via `PipeTimeline` (trim, mixed FPS, sequential concat) — untouched |
| AudioPlacement | independent on the Project Timeline; absolute `startFrame`; may start before, cross, or end after pipe boundaries |
| Overlap | multiple placements overlap freely; mixed per lane bus (graph: `amix normalize=0`; mixer mirrors) |
| Source range | never mixed with timeline range: `sourceInSec/OutSec` (+`loop`) define the material window; `startFrame/durationFrames` define the timeline window — two separate coordinates, one mapping rule (§3.2 M) |
| Vertical organization | lane `orderIndex` / groups change the drawing row only; zero effect on the time coordinate |

**Product decision (recorded, not decided here, §10-style):** behavior of
audio tails beyond the video end — the validation issue
`AUDIO_PLACEMENT_OUTSIDE_FILM` already exists as a warning; the playback
session duration = `max(video total, last placement end)` is the proposed
default for the ruler/playback. Owner confirms.

---

## 2. Playback interface (contract on top of the T5.3.0d spike)

The spike (`playback_engine.rs`) provides: bounded `PcmRing` (overrun drop /
underrun silence, fixed memory), allocation-free `mix_into`, the
`(generation, sequence)` cancellation protocol, `AudioSink` seam, device
errors as data. T5.4.1 extends it with the **production composition mixer**.
Semantics (names are not mandatory, semantics are):

- **`session_id`** — one playback session per composition instance; a new
  session supersedes the old (old session's chunks are stale forever).
- **`composition_revision`** — monotonic counter on the composition doc (or
  its content hash). Decoder chunks carry the revision they were produced
  for; after a revision bump the controller rejects all older chunks
  (the spike's `gen` field).
- **`transport_epoch`** — bumps on start/pause/resume/seek/stop/swap
  (the spike's `seq` field). In-flight decode from the previous transport is
  cancelled; seek/stop never replay old buffer tails after the new position
  (the ring is cleared on both).
- **Position** — `(project_frame, output_sample_in_frame)`; the
  output-sample cursor is the Playback-Timeline clock. Frame boundaries are
  computed **independently** through `ProjectTimebase::
  frame_to_output_samples` per placement per revision — no per-frame
  accumulation (§3 of T5.3).
- **Mixer addressing (the new piece):** for each placement, per revision,
  precompute `(S_start, S_end) = range_to_output_samples([start, end))` and
  the source window in output samples
  `(W_start, W_end) = (roundHalfUp(sourceInSec·R), roundHalfUp(sourceOutSec·R))`
  (or the whole-file bounds). For master output position `k` in
  `[S_start, S_end)`: source output index = `W_start + (k − S_start)`; no
  resampling in the mixer (decoder workers deliver at the output rate via
  ffmpeg `-ar R`); outside the range the placement contributes silence
  (no sound outside a placement's range — acceptance criterion).
- **Mixer rules mirror the compose graph one-to-one** (one documented
  place, tested against the graph): mute always wins; global solo ducks
  non-solo lanes to −96 dB (`SILENCE_DB`); lane gain + placement gain dB
  linearized; fades measured from the clip start (`fadeInSec` at 0,
  `fadeOutSec` ending at the placement end); `loop` fills the placement
  window.
- **Decoder workers:** async, one per active source, ffmpeg pipe decode
  (`-ac <ch> -ar <R> -f f32le -`), chunked, each chunk tagged
  `(composition_revision, transport_epoch, source_id, source_offset)`;
  backpressure bounded by the ring (drop-ahead, never unbounded RAM);
  seek → epoch bump cancels in-flight chunks, worker re-positions with
  `-ss` at the source offset. Decode/file I/O/locks/allocation: **never in
  the audio callback** (the callback body stays the spike's
  `drain_into + write_frame` only).
- **Errors:** decode error on one source → that source's lanes go silent +
  a surfaced issue code (session continues, no hang); device loss →
  `DeviceLost` state, callback returns silence, explicit recovery command
  (spike `reset_device`).
- **IPC (new, T5.4.1):** `playback_start / playback_pause / playback_resume /
  playback_seek / playback_stop / playback_update_composition /
  playback_get_state` — verified absent from `lib.rs` today (no duplicates;
  `preview_composition_audio` stays the rendered-preview path). No temp-WAV
  file access surface (§10.7 respected).
- **Output backend:** the spike's `AudioSink` is the seam. Investigation
  (first sub-step of T5.4.1): `cpal` (WASAPI on Windows target) vs system
  sink — chosen from the audit, not pre-picked.

---

## 3. Contract lists

### 3.1 FE/BE timebase contract (T5.3, verified)
- `ProjectTimebase{fpsNum,fpsDen}` + `FrameRange/SourceRange/PlaybackPosition`
  + `roundHalfUpDiv`: BE `project_timebase.rs` (i128) ↔ FE
  `projectTimebase.ts` (exact integers). Parity vectors asserted on both
  sides (BE 11 + FE 20 tests green). **Do not fork the math.**

### 3.2 Required changes (the T5.4.1/T5.4.2 pre-work list)
| # | File | Change | Why |
|---|---|---|---|
| C1 | `commands/final_cut.rs` L1256–1291 | project→output boundary via `ProjectTimebase` (frames→samples at the graph rate), keep source-domain `atrim` seconds | Drift point #1; one rounding policy |
| C2 | `commands/final_cut.rs` `get_pipe_timeline` L1495 | integer-exact `startFrame` from the rational window | Drift point #2 |
| C3 | new production mixer module (T5.4.1) | §2 addressing; tests vs `build_composition_audio_graph` | one documented mixer semantics |
| C4 | `lib.rs` | register the 7 playback commands (T5.4.1) | new IPC surface |
| C5 | FE viewport (T5.4.2) | `frameToPixel`/`pixelToFrame` on a `ProjectTimebase` (today `fps` number ⇒ `fpsNum=fps, fpsDen=1`) | single mapping for pipes + placements |
| C6 | FE waveform windows (T5.4.3) | visible source-seconds window computed from the placement window + `SourceRange` at the source rate; buckets ∝ visible px | long files never fully decoded (T4.2 windowing already on the wire) |

### 3.3 Source-range migration (deterministic, non-destructive)
Additive optional fields: `AudioSource.sampleRate` (already present),
`AudioPlacement.sourceInSample?/sourceOutSample?` +
`sampleRate?` fallback reference. Migrator (T5.3 load-time pattern):
`sample = roundHalfUp(sec × rate)` **only when the source rate is known**;
otherwise the legacy seconds value stays untouched (no fabricated rate).
Old docs round-trip byte-identically; new saves may carry both.

### 3.4 `Composer.fps: u32` → rational fps (owner-gated proposal, no storage change yet)
- Generation (`generation/*`) keeps `fps: u32` — rational fps is not needed
  there.
- The **project timebase** would be an additive optional session/composer
  field `fpsDen` (default 1) next to the existing `fps` ⇒ existing sessions
  read as `fps/1` (29.97 projects get `fps=30000/1001`… note: numeric —
  `fpsNum` is a new additive field too: `{fpsNum?, fpsDen?}`, both default
  absent → `fps/1`). Zero migration of stored bytes; legacy untouched.
- Open for the owner: where it lives (session doc vs composer row) and
  whether 29.97/23.976 projects are in scope at all for T5.4 (integer-fps
  work is unblocked either way — `fpsDen=1` covers all existing data).

### 3.5 Timeline & Playback schemes (the two figures in text form)

**Timeline (T5.4.2, one viewport, two zoom levels):**
```
Ruler        [ Project frames + timecode + zoom ]
Video spine  | Pipe1 ▮▮▮ | Pipe2 ▮▮▮▮ | Pipe3 ▮▮ |          ← PipeTimeline windows
Audio lanes  Lane V: [Voice A ▓▓][Voice B ▓▓▓]               ← placements, may cross pipes
             Lane M: [Music ▓▓▓▓▓▓▓▓▓▓▓▓▓ (tail > video ok)]
             Lane S: [SFX ▓]
```
One `CutTimelineViewport` owns: zoom (px/frame), visible
`FrameRange`, `frameToPixel` (shared by video + audio + ruler), playhead
(frame), selection (placement ids), snapping (frame/pipe boundaries),
independent vertical scroll. **Overview** = zoom-to-fit of
`max(video total, last placement end)`; **Detail** = arbitrary zoom to
single-frame resolution. Two scales of ONE mapping — never two timelines.
Pipe boundaries never clip a placement (drawn across, tail region marked).

**Playback (T5.4.1):**
```
IPC(7 cmds) → CompositionPlaybackController{session_id, composition_revision,
  transport_epoch, state, position(frame, sample)}
    → per-source Decoder Workers (ffmpeg pipe, chunked, (rev, epoch)-tagged,
      bounded prefetch, -ss reposition on seek)
    → bounded PcmRing(s) (spike; overrun drop / underrun silence)
    → Composition Mixer (revision-cached (S,W) windows; gain/mute/solo/fades
      mirror the graph; silence outside placement ranges)
    → AudioSink (cpal/WASAPI candidate; device errors as data)
```
Edit-during-playback: revision bump → stale chunks rejected, position kept
when the edit permits, ring cleared (no old tails after a seek).

---

## 4. FE/BE contract summary (machine-readable)

| Contract | BE | FE | Status |
|---|---|---|---|
| Timebase math | `project_timebase.rs` | `projectTimebase.ts` | ✅ verified (parity tests both sides) |
| Pipe windows | `get_pipe_timeline` (C2 pending) | `buildPipeTimeline` mirror | ✅ green; C2 = drift fix |
| Placement graph | compose/validate/preview (C1 pending) | `cutComposition.ts` cube | ✅ green; C1 = drift fix |
| Waveform | `read_audio_peaks` (T4.2 windowing) | viewport window via timebase (C6) | ✅ windowing on wire; C6 in T5.4.3 |
| Playback | 7 new IPC + mixer (T5.4.1) | transport controls (T5.4.2) | ❌ missing — T5.4.1 |
| fps rational | additive `{fpsNum?,fpsDen?}` (owner-gated §3.4) | `SessionData` read path | ❌ open decision |

## 5. Dependencies & parallel order

**T5.4.0 = this document only** (the gate): the map (§1), the missing-links
list (§3.2), the two schemes (§3.5) and the FE/BE contract table (§4) are the
deliverables. No production code is written at the gate. The drift-point
fixes (C1, C2) are **documented, not yet implemented** — they are the first
sub-step of T5.4.1, gated on a byte-identical regression lock for all
integer-fps data (the compose graph and `get_pipe_timeline` output must be
unchanged for every existing session before the mixer lands).

Order:
1. **T5.4.0 (this gate):** contract + §4 table verified against HEAD
   `3b146b4`. Owner confirms the two open decisions (§3.4 storage, §1.2
   audio-tail behavior).
2. **T5.4.1 (production playback), sub-steps in order:** (a) C1+C2 drift
   fixes + byte-identical lock test; (b) output-backend audit (cpal/WASAPI vs
   system sink — chosen from the audit, not pre-picked); (c) decoder workers
   (ffmpeg pipe, `(composition_revision, transport_epoch)`-tagged chunks, bounded
   prefetch); (d) production composition mixer (§2 addressing, tested against
   `build_composition_audio_graph` for one-to-one parity); (e) the 7 playback
   IPC commands (C4). Each step's tests must pass before the next.
3. **T5.4.2 (shared viewport)** runs **parallel to T5.4.1.c–e** — it depends
   only on the timebase + composition doc, not on the output backend. (a)
   `CutTimelineViewport` owns zoom/scroll/ruler/playhead/selection/snapping on
   a single `frameToPixel` (C5); (b) video spine from `get_pipe_timeline`
   (post-C2); (c) audio placements + lane rows; (d) two-level zoom
   (overview / detail) as two scales of one mapping.
4. **T5.4.3 (waveform streaming)** starts **parallel to T5.4.2** once the
   viewport exposes `visibleRange`; it computes the source-seconds window from
   the placement window + source rate (C6) and reuses the existing T4.2
   `read_audio_peaks` windowing — no full-file decode.
5. Owner-gated, non-blocking: §3.4 rational-fps storage location; §1.2
   audio-tail playback default; waveform cache eviction policy.

**Do not start** T5.4.1/2/3 before this contract is confirmed against
`3b146b4` — that is the explicit gate requirement.
