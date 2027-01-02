# T5.4.1b — Playback Architecture Audit

**Status:** audit-only. No production playback code, no dependency, no IPC
change. Every section is tagged: **[FACT]** (verified in this tree),
**[PROPOSAL]** (architecture recommendation for the b-series),
**[OPEN]** (needs experiment or owner decision before implementation).
The final section (§10) lists the owner decisions that gate T5.4.1b.1.

- **Audit base commit:** `583a989` (HEAD = `origin/fix/upload-media-mode`,
  the T5.4.2 viewport commit). Working-tree owner WIP was observed, not
  touched.
- **Scope anchors:** the T5.3.0d playback spike
  (`src-tauri/src/playback_engine.rs`), the T5.3 timebase cube
  (`src-tauri/src/project_timebase.rs`, frozen), the T5.4.0 integration
  contract (`docs/t54-integration-contract.md` §2 names
  `composition_revision` / `transport_epoch` as the production spellings of
  the spike's `(gen, seq)`), and the T5.4.2 viewport
  (`src/components/CutTimelineViewport.svelte`) whose `onPlaybackChange`
  frame hook is the FE-side position sink.

---

## 1. Map of the existing implementation (files and code regions)

**[FACT]** What exists today, all verified at `583a989`:

### 1.1 The playback spike — `src-tauri/src/playback_engine.rs` (~558 lines, 23 KB)
| Element | Location | What it proves / what it is |
|---|---|---|
| `PcmRing` | L44–110 | SPSC lock-free ring, power-of-two capacity, fixed memory at construction. `push` (writer) drops the NEWEST on overrun; `drain_into` (reader/callback) pads underrun with silence; `clear` resets both pointers atomically-enough (only called when no chunk is mid-flight — the `(gen,seq)` guard guarantees that in the controller). Slot soundness: `UnsafeCell<Vec<f32>>` + two `AtomicUsize` pointers, release/acquire. |
| `LaneSpec` + `Mixer` | L115–167 | Lane = `{gain, enabled}`. `mix` (allocating, writer side) and `mix_into` (no-allocation, callback-safe, hard-clips to [-1,1]). **Lane-level sum only** — no placement addressing, no fades, no solo, no source windows. This is a placeholder for the production mixer, not a production mixer. |
| `AudioSink` + `SinkError` | L173–186 | The ONE device seam: `write_frame(&mut [f32]) -> Result<(), SinkError>`; `SinkError::{DeviceLost, Unavailable}`. **Implementations that exist: two test doubles only** (`SilentSink`, `LosingSink`, L499–522 & L552–557). No device binding anywhere in the crate. |
| `PlaybackState` | L194–200 | `Idle / Playing / Paused / Stopping / DeviceLost`. Missing the production set required by the task: `Starting`, `Seeking`, `Error` (see §6). |
| `PlaybackController` | L204–362 | Transport state machine + `(gen, seq)` cancellation: `start/pause/resume/seek/stop/reset_device/swap_composition` each bump `seq` (swap also bumps `gen` = composition generation, so a previous composition's chunks are stale FOREVER). `submit_chunk(gen,seq,frame)` rejects stale work; accepts only while `Playing`; advances `pos` (output samples) by exactly the accepted chunk length. `poll(sink)` = the entire audio-callback body: `drain_into` + `write_frame`, `Unavailable` absorbed as one-frame silence, `DeviceLost` parks the session, `Stopping` completes to `Idle` when the ring drains. |
| Spike tests | L365–549 | 12 tests: wraparound + bounded memory, underrun silence, gain/mute/clip, allocation-free `mix_into`, seek/stop/swap/pause cancellation, device-loss park + recovery, **seek target derived through `ProjectTimebase::frame_to_output_samples`** (L526–541 — the spike never touches float seconds), and the shared round-half-up policy with the timebase cube. |

### 1.2 The timebase cube — `src-tauri/src/project_timebase.rs` (frozen, T5.3)
`ProjectTimebase{fpsNum,fpsDen}` (i128): `frame_to_output_samples`,
`range_to_output_samples` (independent S(end)−S(start) boundaries),
`frame_to_delay_ms` (round-half-up), `from_session_fps`,
`frame_from_seconds_rational`. **Not modified by this audit** (constraint),
and it is the ONLY source of project-frame ↔ output-sample math in the
production graph already (T5.4.1a C1/C2, commit `4ae71ad`). The FE mirror is
`src/lib/projectTimebase.ts` (exact-integer parity vectors, 20 tests).

### 1.3 The composition reference — `src-tauri/src/commands/final_cut.rs`
- `build_composition_audio_graph` (L1076): the authoritative composition
  semantics for the FINAL RENDER (see §5 for the full rule list). Since
  T5.4.1a its boundary math is rational through the timebase: duration span
  `(duration_frames·fpsDen)/fpsNum` at 4 decimals, `adelay` via
  `frame_to_delay_ms` (round-half-up, no float), fades against the exact
  span. 8 lock tests drive the production graph.
- `build_composition_preview_graph` (L1386): same lane graph bounded to a
  master interval `[start_sec, end_sec)` + a `cache_key` over every
  mix-affecting input (T4.1's LRU preview cache).
- `preview_composition_audio` (L956, registered in `lib.rs` L657): the only
  "playback-like" surface that runs today — a **synchronous ffmpeg render
  to a temp WAV** (stereo 44100 `pcm_s16le`), the bed resolved from the
  session video backbone or a silent `anullsrc`. It is a rendered-preview
  path; it is not continuous playback and stays untouched by this plan
  (contract §10.7: no temp-WAV surface growth).
- `compose_final_cut` (L1546): final master (video + mixed audio).

### 1.4 Audio decode paths — external `ffmpeg` process only
- `src-tauri/src/generation/ffmpeg.rs`: binary locator
  (bundled sidecar → user path → system `$PATH`), `silent_command`
  (`CREATE_NO_WINDOW` on Windows), 5 s probe timeout, `FfmpegAvailability`.
  **All decoding in this repo shells out to an external `ffmpeg`
  executable; there is no in-process decoder (no ffmpeg-sys/next) and no
  ffmpeg crate dependency.**
- `src-tauri/src/commands/media_audio.rs` — `read_audio_peaks` (L258):
  the only existing PCM-decode recipe in the tree:
  `ffmpeg -ss <win> -i <file> -t <win> -ac 1 -ar 8000 -f f32le -` piped to
  stdout, run in `spawn_blocking`, with the T4.2 viewport-window fast seek
  (`-ss` BEFORE `-i`, `-t` bounds output). Proves the pattern:
  **process-spawn + pipe + fast input seek + `-t` bound is already a
  working, tested mechanism in this codebase.**

### 1.5 Dependencies, platforms, IPC surface
- **[FACT]** `src-tauri/Cargo.toml`: **no audio-output dependency exists**
  — no `cpal`, `rodio`, `sndio`, `coreaudio`, `jack`; `Cargo.lock`
  contains none either. The only OS-sys dependency is
  `winapi 0.3` with feature `winbase` ONLY (no audio features enabled);
  `nix 0.32` (feature `fs`) on unix. `tokio` (full) and `sysinfo` are
  available for the worker side.
- **[FACT]** Target platforms: CI builds `x86_64-pc-windows-msvc` and
  `x86_64-unknown-linux-gnu`; the macOS target line is present but
  commented out (`build.yml`); bundle targets are `msi` + `appimage`
  (`tauri.conf.json`). So any backend choice must at least cover
  **Windows + Linux**; macOS is aspirational, not gated today.
- **[FACT]** `lib.rs`: **no `playback_*` commands registered** (grep
  verified). The whole command surface touching composition audio is:
  `compose_final_cut`, `get_pipe_timeline`, `validate_final_cut_audio`,
  `preview_composition_audio` — plus the media-audio cluster
  (`copy_audio_to_session`, `read_audio_peaks`, `read_media_file`,
  `reveal_media_folder`, `open_media_in_player`). The 7-command playback
  IPC proposed in T5.4.0 §2 is therefore **duplicative with nothing
  existing**.
- **[FACT]** FE side: today's "playback" is HTML5 `<audio>` over
  `media://` URLs — per-row preview in `CutSound.svelte` L94–111
  (`toMediaUrl` + one shared `HTMLAudioElement`, cache-busted src) and the
  rendered-preview temp WAV from `preview_composition_audio`. There is no
  transport, no position clock, no seek state.
- **[FACT]** `arch_gate` constraints for new BE modules:
  `ALLOWED_UPWARD_EDGES` is EMPTY and the pure-block list is frozen — a
  new playback module at crate root (like `playback_engine`) may import
  `crate::project_timebase`, `std`, `tokio` and crate-root pure blocks, but
  must not reach up into `commands/` or app layers; the mixer/decoder
  design below respects that (the graph builder stays where it is, the
  mixer is a new pure root-level module the command layer calls down into).

---
## 2. Reuse / extend / replace / missing (per element)

Legend: **REUSE** = unchanged today; **EXTEND** = keep shape, grow it;
**REPLACE** = the spike version is a placeholder, superseded in b-series;
**MISSING** = does not exist anywhere in the tree and must be created.

| Element | Verdict | Evidence | What the b-series does |
|---|---|---|---|
| `PcmRing` (bounded SPSC) | **REUSE** | L44–110; 2 tests prove bounded memory + underrun silence | Unchanged. One ring per session; the callback keeps the allocation-free `drain_into`. |
| `(gen, seq)` cancellation | **REUSE** (rename) | L210–213, L315–322; 4 tests | Keep the exact protocol; adopt the contract's public names `composition_revision` (=gen) and `transport_epoch` (=seq). |
| `PlaybackController` transport | **EXTEND** | L231–353 | Add states `Starting`/`Seeking`/`Error` (§6), a `pos_in_frame` field so position can be reported as `(project_frame, output_sample_in_frame)`, and a `request_seek(target)` that defers to `transport_epoch` bump. |
| `Mixer` (lane sum) | **REPLACE** | L115–167 is a lane-level placeholder | New pure `composition_mixer` module with per-placement addressing + fades + solo/mute + source windows (§5). The spike `Mixer::mix_into` stays as the *final bus sum* primitive the new mixer writes into. |
| `AudioSink` trait | **REUSE** (the seam is correct) | L183–186 | Keep the trait verbatim; implement it (§3). The two test doubles stay the unit-test seam. |
| **Concrete `AudioSink` implementation (real device)** | **MISSING** | only `SilentSink`/`LosingSink` exist; no `cpal`/`rodio` in `Cargo.lock` | Create one `AudioSink` impl over the chosen backend (owner decision §10.1). | 
| **Decoder worker(s)** — ffmpeg pipe decode + chunk tagging + backpressure | **MISSING** | no worker exists; `read_audio_peaks` is a one-shot peaks decoder, not a continuous PCM streamer | New async worker(s) producing `(revision, epoch, source_id, offset, pcm)` chunks into the ring (§4). |
| **Production composition mixer** (placement→master addressing) | **MISSING** | `build_composition_audio_graph` is an *ffmpeg filtergraph string builder*, not a sample-rate mixer | New pure module mirroring the graph one-to-one (§5), tested for parity against the graph's documented rules. |
| **Playback transport IPC** (7 commands) | **MISSING** | `lib.rs` has zero `playback_*` | New command cluster + `State` holding the controller (§6). |
| **FE position/playhead transport** | **MISSING** | FE has HTML5 `<audio>` previews only | `onPlaybackChange(frame)` already exists on the T5.4.2 viewport as a hook; a small FE store bridges backend `position` events into it (§6). |
| **Device-loss / underrun / restart monitoring** | **MISSING** (partially in spike) | spike models the *state*; no real device to lose | Backend impl + an explicit `playback_reset_device` path (§7). |
| `ProjectTimebase` | **REUSE, frozen** | constraint: not modified | The mixer + decoder address frames through it; no new math. |
| `SessionAudioComposition` | **REUSE, frozen** | constraint: not modified | Read-only input to the mixer. |

**What the presence of `AudioSink` is NOT evidence of:** the task says it
explicitly. The trait proves *the shape* of a device consumer. It does NOT
prove a working output backend, device enumeration, stream lifecycle, or
sample-rate negotiation — all of which are **MISSING** and must come from
the backend chosen in §3.

---

## 3. Output backend comparison (facts-first, no pre-pick)

**[FACT] Constraints from this project** (§1.5):
- Must run on **Windows (primary, dev target) + Linux (CI)**, macOS aspirational.
- Must sit in a **Tauri 2 / wry** app whose UI thread must stay responsive;
  the audio callback is the only code that may run on a real-time thread.
- The spike already defines the callback body as `PcmRing::drain_into` +
  `AudioSink::write_frame` — allocation-free, lock-free, bounded. So the
  backend must offer a **pull-style (callback) output stream** that hands the
  app a scratch buffer each cycle, or be trivially adapted to it.
- The mixer is single-channel f32 per the spike's `PcmRing`; a stereo/fixed-
  rate device needs a thin format-convert layer (channel-duplicate +
  f32→f32/f32→i16) before the sink. This is a well-defined, small bridge.

**Candidates, judged on what this repo can verify today (no new code):**

| Candidate | Windows | Linux | macOS | Pull-callback | Device enumeration | Sample-rate / format control | In-tree precedent | Why it wins / loses here |
|---|---|---|---|---|---|---|---|---|
| **`cpal`** (Rust, WASAPI/ALSA/CoreAudio/JACK) | ✅ WASAPI | ✅ ALSA (Jack optional) | ✅ CoreAudio | ✅ `stream.play` + `poll` gives a buffer to fill — matches `drain_into` exactly | ✅ built-in | ✅ `FromTrait`/`SampleRate` + `SampleFormat` per stream | spike comment L41/L181 names cpal as the intended impl; `UnsafeCell` slot pattern explicitly called a "cpal-style pattern" | **Best fit: the spike was authored against cpal's semantics** (the `UnsafeCell` doc, the "cpal-style pattern", the `AudioSink` seam). Pull-callback = the spike's callback body verbatim. Multi-backend under one API = covers Win+Linux now, macOS later, no re-arch. |
| `rodio` (built on cpal) | ✅ | ✅ | ✅ | indirect | via cpal | via cpal | — | Higher-level (plays whole `Stream` objects, less per-frame control); the app needs *per-frame* ring draining + explicit seek/restart semantics, which rodio's API hides. Reintroduces a *second* abstraction the spike deliberately avoided. |
| Raw **WASAPI/ALSA** via `winapi`/`alsa` | partial (winapi audio features NOT enabled) | via alsa-crate | ❌ | manual | manual | manual | `winapi` is present but `winbase` feature only — audio features (`mmdeviceapi`, `audiopolicy`) are **not** enabled | Most control, most code; re-implements what cpal already gives cross-platform. Not the minimal path for a Windows+Linux app. |
| System player (shell-out / OS media API) | `playsound`-class | — | — | ❌ fire-and-forget, no clock | no | no | existing `open_media_in_player` is this (L381) | **Rejected for playback:** no sample clock, no seek, no underrun semantics, can't sync to the project frame grid. Fine for "open in OS player", wrong for continuous composition playback. |

**[FACT]** The `winapi` feature set confirms raw-WASAPI is *not* already
partially wired: `winapi = { version="0.3", features=["winbase"] }` —
enabling `mmdeviceapi`/`audiopolicy` would itself be a dependency change,
and the task forbids new dependencies in the audit (implementation may add
the chosen backend, but the *choice* is what this audit justifies).

**[DECIDED, T5.4.1b.0 closed 2027-01-02]** On facts, **`cpal`** is the
backend. Owner confirmed on the measured footprint below. Fallback remains
raw WASAPI (Win) + ALSA (Linux) if the owner reverses the decision.

**Measured footprint (scratch A/B, `x86_64-pc-windows-msvc`, cpal 0.18.2,
this host):**
- Binary: empty release binary 112.5 KB → 139.5 KB with cpal force-linked
  = **+27 KB**; WASAPI import-table entries (`ole32`) verified present,
  i.e. the audio code is genuinely linked, not dead-stripped.
- Dependency graph delta for the Windows target: exactly **3 crates are new
  to this repo** — `cpal`, `dasp_sample`, `num-derive`. `num-traits` and
  the whole `windows 0.62` / `windows-core` FFI family are **already in
  `src-tauri/Cargo.lock`** (via Tauri/wry), so they add zero weight.
  The Linux-only leaves (`alsa`, `alsa-sys`, `coreaudio-rs`, `mach2`,
  `objc2-*`) never compile on a Windows build (target-gated).
- No bundled codec: cpal is a thin I/O binding; decoding stays on the
  project's existing external-ffmpeg workers (unlike `rodio`, which would
  pull Symphonia + five format decoders). No runtime memory/CPU footprint
  beyond the project's own `PcmRing` + device scratch buffer.
- CI consequence (documented by cpal, not yet applied): the Linux
  **release-installer** job must install `libasound2-dev` (ALSA headers).
  The PR Rust gate is Windows-only (`build.yml` `runs-on:
  windows-latest`), so PRs are unaffected. macOS (aspirational, disabled
  in CI) would pull the CoreAudio/objc2 leaves.
- MSRV: cpal 0.18.x needs Rust ≥ 1.85; the toolchain here is 1.97.1 —
  no toolchain change.
- These measurements were taken in a scratch project under `.agnes-tmp/
  cpal-footprint` (untracked); nothing in the repo changed for the audit.

---
## 4. Decoder worker contract

**[FACT] What already exists to build on** (§1.4):
- External-`ffmpeg` process decode is the *only* decode path in the tree;
  the working recipe is `read_audio_peaks`: fast input seek (`-ss <s>`
  before `-i`), `-t <win>` bound, `-ac 1 -ar <rate> -f f32le -` on piped
  stdout, run off the async runtime. So a continuous decoder is the same
  recipe minus the `-t` cap, streamed.
- `ffmpeg -ss` before the input is an *input* (fast, keyframe-approximate)
  seek for most codecs; combined with re-priming it is fine for
  interactive-playback latencies. A *sample-exact* seek is NOT free:
  the worker must decode from the previous keyframe and discard to the
  target — the ffmpeg process handles that internally when `-ss` is after
  `-i` (slow-but-exact). **[OPEN, needs experiment:]** measure
  fast-seek-vs-exact-seek error on the actual sources the app ingests
  (mp3/wav/ogg/m4a/flac/aac per `copy_audio_to_session`) and pick the
  seek style per transport (see §10.4).
- Sample-rate / channel conversion: delegated to ffmpeg (`-ar <R> -ac
  <ch>`); the mixer therefore sees uniform output-rate PCM and does NO
  resampling (contract §2: "no resampling in the mixer; decoder workers
  deliver at the output rate").
- Bounded prefetch: the `PcmRing` IS the prefetch buffer. Worker pushes;
  the ring's fixed capacity + drop-newest overrun bound memory by
  construction (§7).
- Missing / corrupt source files: the graph builder already treats them as
  *fatal issues* (`AUDIO_SOURCE_MISSING`, final_cut.rs L1133–1145) via the
  injected `file_exists`. The worker inherits the policy: a source whose
  file is absent or fails to decode → that source's placements go silent
  + a surfaced issue code; the session never hangs (contract §2 errors).

**[PROPOSAL] The worker contract.** One async decoder worker **per active
source** (a source can back many placements; one decode stream serves all
of them — source-dedup is already how the graph builds inputs, L1207–1215).
Chunks are tagged exactly as the task requires:

```
DecoderChunk {
    session_id,
    composition_revision,   // == spike `gen`: which composition document
    transport_epoch,        // == spike `seq`: which transport interval
    source_id,
    source_offset_sample,   // output-rate sample index the chunk starts at
    pcm: Vec<f32>           // or a borrowed slice; pushed into PcmRing
}
```

Rules:
- **Staleness = drop, never mix.** The controller's `submit_chunk(rev, epoch,
  …)` already rejects chunks whose `(rev, epoch)` != current (the spike's
  `submit_chunk`). After a seek or composition edit the epoch/revision
  bumps, so in-flight chunks from the old interval are rejected and never
  reach the ring — this is the whole point of the tags.
- **Seek/stop/composition-edit** → bump the relevant tag, kill/repoint the
  worker with `-ss` at the new source offset; the ring is cleared by the
  controller (spike `seek`/`stop` already call `ring.clear()`).
- **Backpressure** is the ring: a worker that outruns the ring has its
  newest samples dropped (bounded RAM), never its own unbounded queue.
- **Errors** on one source degrade that source to silence + issue code;
  the transport keeps running (no global hang, no panic in the callback).
- **Output rate** = the composition output rate (48 kHz / 44.1 kHz per the
  session's timebase; `ProjectTimebase::from_session_fps`). Workers deliver
  at that rate; the mixer is rate-uniform.

---

## 5. Composition mixer contract (production model)

**[PROPOSAL]** A new pure module (crate-root, arch_gate-legal) mirroring
`build_composition_audio_graph`'s documented semantics **one-to-one**, so
preview and final render never diverge. The ffmpeg graph (string) and the
sample-rate mixer (numbers) are two projections of ONE documented set of
rules; the b-series locks them with a parity test that builds both and
asserts agreement.

The mixer's input is, per placement, per revision, precomputed (contract §2
addressing):
- `(S_start, S_end) = ProjectTimebase::range_to_output_samples([start_frame,
  start_frame + duration_frames))` — the placement's master-time boundaries
  in output samples, computed *independently* (no per-frame accumulation).
- `(W_start, W_end) = (roundHalfUp(sourceInSec·R), roundHalfUp(sourceOutSec·R))`
  — the source window in output-sample indices (or the whole-file bounds
  when `sourceOutSec == 0`).

For a master output position `k` in `[S_start, S_end)`, the placement's
contribution is the decoder chunk sample at source index
`W_start + (k − S_start)`; **outside `[S_start, S_end)` the placement
contributes silence** (no sound outside a placement's range — the
acceptance criterion).

**[FACT] The rule list the mixer must mirror** (from the graph, L1217–1331):
1. **Overlapping placements** on a lane: lane bus = `amix normalize=0`
   (plain sum, not divide-by-N) → mixer sums, no normalization.
2. **Gain**: placement `gain_db` + lane `gain_db`, dB→linear
   (`10^((gdb+lgdb)/20)`), applied per placement.
3. **Mute / Solo** (T0.5): `muted` always wins (lane → `SILENCE_DB` =
   −96 dB digital silence); a global solo ducks every non-solo lane to
   `SILENCE_DB`; the original bed ducks under a solo set.
4. **Fades** measured from the clip start: `afade in` at `st=0` over
   `fadeInSec`; `afade out` starting at `(dsec − fadeOutSec)` over
   `fadeOutSec`. Mixer applies the same trapezoid in samples.
5. **Loop** fills the placement window (repeats clip, truncated at the
   placement end — T0.3).
6. **Silence outside source range** (the addressing above).
7. **Original-audio bed** (input 0, `[0:a]`): the session video backbone's
   embedded audio, ducked when a solo set is active; absent backbone →
   silent stereo bed.
8. **Sidechain control stem** (P4): a designated stem lane is routed to a
   separate normalized-mono output and *excluded* from the bus mix, re-added
   by a DSP post-pass. In playback this is a **preview-vs-final parity
   caveat**: the control stem is a final-render DSP feature; the
   interactive mixer either approximates it (duck the bus by the stem
   envelope) or explicitly excludes it from preview. **[OPEN, §10.5.]**
9. **Mastering bus**: the preview/final apply a `MasteringPreset` (sensible
   default). Playback should match the *bus gain*, but a heavy limiter is a
   render-stage concern; **[OPEN §10.5]** whether playback applies the full
   mastering preset or a lighted variant.

**Parity mechanism:** a test builds the `build_composition_audio_graph` for
a reference composition + a fixed `ProjectTimebase`, renders it via the
*existing* ffmpeg preview path, and independently drives the new sample-
mixer with the same composition; assert the two master streams agree
within a documented tolerance (or, cheaper: assert the *addressing + gain
+ fade* math is numerically identical to the graph's formulas, which is
unit-testable without ffmpeg). The second is the pragmatic b-series test.

---
## 6. Playback IPC contract (proposed, not yet created)

**[FACT]** No `playback_*` command exists in `lib.rs` (§1.5); the T5.4.0
contract §2 already pre-names the seven-command surface, so this section
just pins it down — nothing here duplicates an existing API.

**[PROPOSAL] Command surface (one new cluster, registered in `lib.rs`):**

| Command | Arg sketch | Effect |
|---|---|---|
| `playback_start` | `{ session_id, composition, output_rate, fps_num, fps_den }` | Builds/swap the `PlaybackController` for the session, spins up source workers, moves the sink stream to `Playing`. | 
| `playback_pause` | `{ session_id }` | `Paused`; epoch bump; workers stop feeding; ring kept. |
| `playback_resume` | `{ session_id }` | `Playing`; epoch bump; workers re-anchored at current position. |
| `playback_seek` | `{ session_id, project_frame }` | Frame → output sample via the timebase (never float seconds); `Seeking`; ring clear; workers reposition with fast `-ss`; `Playing` when the ring refills. |
| `playback_stop` | `{ session_id }` | `Stopping` → ring drain → `Idle`; workers killed; sink stream stopped. |
| `playback_update_composition` | `{ session_id, composition }` | Revision bump (composition_revision); the mixer re-derives all addressing; in-flight stale chunks rejected; position preserved when the new composition still covers it, else clamped/stopped. |
| `playback_get_state` | `{ session_id }` | `{ state, position: {project_frame, output_sample_in_frame, sample_in_frame}, epoch, revision, issues }` — one authoritative snapshot. |

Events to the FE (Tauri channel, not new HTTP): `playback_state_changed`
(state transitions incl. `DeviceLost`), `playback_position`
(`project_frame` + sample offset, throttled ≈10–20 Hz), `playback_issue`
(per-source degrade codes).

**Stale-event protection:** every event and every command effect carries
`(revision, epoch)`. The FE ignores `playback_position` events whose
`(revision, epoch)` < the last command it sent; the controller's
`submit_chunk` already enforces the same rule on the data path, so a
late-arriving pre-seek position can never move the playhead backwards in
time. This is the same `(gen, seq)` discipline, surfaced across IPC.

**Position flow into the T5.4.2 playhead:** the FE store takes
`playback_position` and converts `output_sample → project frame` with
`frame_from_seconds_rational` (inverse of the timebase, already in the FE
cube `projectTimebase.ts` via `fromProjectFrame`-style helpers) and feeds
`CutTimelineViewport.onPlaybackChange(frame)` — the viewport's single
shared playhead (the whole surface moves on one frame coordinate, exactly
what T5.4.2's invariant 3 guarantees visually). No float-seconds hop
anywhere in the loop; the only floats are the documented 4-decimal
filter-text boundary (render path) and UI display (timecode readout).

---

## 7. Lifecycle and cancellation model

**[FACT] The spike already models the core:** the state machine
`Idle/Playing/Paused/Stopping/DeviceLost` + `(gen, seq)` where every
transport transition bumps `seq` (cancelling in-flight decode) and every
composition swap bumps `gen` (cancelling it FOREVER). 4 tests lock this
behaviour.

**[PROPOSAL] Extended lifecycle (production):**

```
        start            resume
  Idle ───────▶ Starting ─▶ Playing ◀────── Paused
   ▲  ▲                │      │  │            │
   │  │                │      │  └─ seek ─▶ Seeking ─▶ Playing
   │  └─ reset_device ─┘      └─ stop ─▶ Stopping ─▶ Idle
   │        (from DeviceLost)      │  │
   │                               │  └─ (ring drained & sink silent) ─▶ Idle
   └──────────── Error ◀──────────┘   (any unrecoverable worker/sink error)
  Error ─▶ Idle (start)   // a new start clears issues
```

- `Starting`: workers spun up, sink stream being opened; not yet `Playing`
  (no position advances until the ring has its first chunk — prevents a
  "jump" to the wrong frame).
- `Seeking`: position re-pointed, workers re-anchoring; UI shows the
  playhead parked at the target; `Playing` when the ring refills.
- `Error`: a concrete surfaced reason (decode failure on ALL sources,
  sink failure that is not `DeviceLost`); a `start` from `Error` is the
  recovery path.
- **Cancellation rule (inherited from the spike):** every transition
  above bumps the epoch; `swap`/`update_composition` bumps the revision;
  stale chunks are rejected at `submit_chunk` — so a seek or an edit
  during playback can never replay an old tail after the new position
  (the ring is cleared on both, spike L269/L283).
- **Device loss:** sink `DeviceLost` → session parks in `DeviceLost`,
  callback returns silence, workers kept alive (their chunks just stop
  being consumed); `reset_device` (or `playback_start` again) re-opens the
  stream and resumes from the retained position.

---

## 8. Performance limits and failure modes (initial values, how to verify)

**[PROPOSAL] Initial parameters** — every number below states its
derivation, and each has a named check in §9's experiments (E1–E4), so
they are *measurable starting points*, not invented caps.

| Parameter | Initial value | Derivation | Check |
|---|---|---|---|
| `PcmRing` capacity | **16 384 samples/frame at 48 kHz ≈ 0.34 s** | 4× a 4 ms audio-callback quantum's worth × 2 (underrun margin). 16384 is power-of-two, 64 KiB f32 mono — tiny, fixed at construction (the ring's invariant). | E1: measure underrun count at 0.25 s / 0.5 s capacities under a real source; pick the smallest that gives <0.1 % underrun in a 5-min loop. |
| Prefetch window (worker ahead of playback) | **≈2 ring fills ≈ 0.7 s** | Two fills of the ring = the whole ring budget; the worker may be at most ~0.7 s ahead, then its overflow is dropped (backpressure by construction — bounded RAM, no unbounded queue). | E2: plot worker lead vs underruns while scrubbing; confirm the lead never exceeds ~2×capacity. |
| Decoder workers | **one per active source; global cap 4** | Each worker = one external ffmpeg process (the repo's only decode path) + one pipe reader; 4 concurrent decodes of compressed audio is well within 4 cores, and >4 rarely matters because lane counts are small (the Cut editor's realistic ceiling). A source shared by many placements uses ONE worker (source-dedup, §4). | E3: 4-source session, 2-core box, measure CPU% and seek latency; if it hurts, drop cap to 3. |
| Chunk size worker→ring | **1024 output samples ≈ 21 ms @48 kHz** | Matches typical audio-hardware period sizes (1024/2048/4096 @48k); 1024 keeps tail-latency on a seek ≤ one chunk. | E4: try 512 vs 1024 vs 2048; pick by seek-to-audible-latency. |
| Underrun | **silence pad (existing)** + count + optional 1-frame duck | The spike already pads underrun with silence — a brief gap, not a hang. The production layer adds an underrun counter into `playback_get_state.issues` so the UI can show "buffering". | Covered by E1's underrun rate. |
| Device loss | **park + `DeviceLost` + `reset_device`** (spike) | No auto-rescan storm; an explicit re-open on owner action (or a single re-probe after 2 s — [OPEN §10.6, auto vs manual]). | — |
| Repeated seeks | **each seek = epoch bump + ring clear + worker fast `-ss`** | Bounded: the ring is O(capacity) to clear; worker reposition is one ffmpeg re-seek; in-flight chunks are rejected (never played late). No accumulation. | E5: 50 rapid seeks across the timeline; assert zero audible tail of the pre-seek position (a pre-seek chunk's samples never appear after the seek — a spike test already proves the reject; this extends it to the real worker). |
| Fast composition edits during playback | **debounced revision bump (≈200 ms) + address re-derive; ring/position kept** | Mirrors the FE `commit()` 250 ms debounce pattern; a revision bump during `Playing` keeps playing the new addressing from the current sample (clamped into the new extent if shrunken). | E6: add/move/trim a placement every ~1 s while playing; assert no crash, position continuity, stale audio < one chunk. |
| Memory bound | **fixed: rings (N × cap) + worker buffers (1 chunk each) + source-decoder process RSS** | No per-frame allocation on the audio thread (spike invariant, test-locked); everything above is a constant per session. | assert in-process heap stable over a 10-min loop (E1). |

**Failure-mode table** (each row: trigger → behaviour → UI signal):
| Trigger | Behaviour | Signal |
|---|---|---|
| Source file missing/corrupt | that source's placements silent; session continues | `playback_issue` code (reuse `AUDIO_SOURCE_MISSING` family from the graph) |
| ffmpeg binary absent (tiny variant) | playback unavailable (the repo's existing `ffmpeg.source == "none"` gate, media_audio.rs L264) | concrete "no ffmpeg" message, not a crash |
| Sink `Unavailable` (transient) | one frame of silence absorbed (spike policy) | none unless it persists → `Error` |
| Sink `DeviceLost` | session parks, silence out | `state = DeviceLost` event + recovery affordance |
| All workers die | `Error`, transport stops | `state = Error` + reason |
| Ring overrun (worker faster than drain) | newest dropped (backpressure) | underrun/overrun counters in `get_state` |

---

## 9. Proposed T5.4.1b sequence (b.1 → b.n)

Ordered so each step is testable without a real device where possible, and
so the owner's §10 gates are hit *before* the irreversible work.

- **b.1 — Mixer module (pure, no device, no new deps).** The composition
  mixer of §5 + its parity test against `build_composition_audio_graph`
  (numeric agreement on addressing/gain/fade/loop/solo/mute). Self-
  contained and fully unit-testable; de-risks §5 before any IPC or backend
  work. *Gate:* parity test green.
- **b.2 — Decoder worker(s) + tagged chunk loop.** The §4 worker over the
  existing ffmpeg-pipe recipe, producing `(rev, epoch, source_id, offset,
  pcm)` chunks; wire into the *existing* `PcmRing` + `submit_chunk` so the
  staleness path is already real. *Gate:* a worker-driven session with a
  fake sink (the spike's `SilentSink`) advances position correctly and
  rejects stale chunks (extend `seek_cancels_stale_chunks` to a live
  worker).
- **b.3 — Backend: `cpal` (DECIDED, §10.1 closed) + one `AudioSink`
  impl.** Implement `AudioSink` over `cpal` (add `cpal = "0.18"` to
  `Cargo.toml`; expect `cpal` + `dasp_sample` + `num-derive` as the only
  new Windows-graph crates). Add the thin f32-mono → device-format bridge
  (channel-dup + sample format) as a separate, tested unit. *Gate:* a real
  device plays a tone through the pipeline; device-loss/recovery exercised
  per §7. Linux-installer CI gains `libasound2-dev`.
- **b.4 — Playback transport IPC + state machine (7 commands + 3 events).**
  §6 surface + `State` controller + `Starting/Seeking/Error` states. FE
  store bridges `playback_position` → `CutTimelineViewport.onPlayback
  Change`. *Gate:* start/pause/resume/seek/stop/update/get_state round-
  trips; stale-event protection (old-epoch position ignored) asserted.
- **b.5 — Position ↔ T5.4.2 playhead sync + failure-mode hardening.**
  Throttle/position events into the shared playhead; wire §8 failure
  signals (underrun counter, source-degrade issue, no-ffmpeg gate) into the
  UI; run experiments E1–E6 to *set* the §8 initial numbers rather than
  assume them. *Gate:* E1–E6 recorded; §8 values locked with their
  measured rationale.
- **b.6 — Preview/final parity soak + open-item closure.** Close §10.5
  (sidechain stem + mastering preset in playback) and §10.4 (seek style),
  then a soak: a full composition previewed vs the final render, same
  timebase, agreement within tolerance.

**[OPEN items that block b-series progress]** are §10 below; b.1 and b.2
have no owner dependency and can start immediately.

---

## 10. Open owner decisions (gates for T5.4.1b)

**T5.4.1b.0 CLOSED (2027-01-02).** The owner decided §10.1/§10.2/§10.4/
§10.5 during the live-check window; §10.3/§10.6/§10.7 are deferred to the
b-series with the default noted. Decisions:

| Gate | Decision | Rationale / consequence |
|---|---|---|
| §10.1 output backend | **`cpal`** | Measured footprint (§3): binary +27 KB, 3 new crates, no codecs |
| §10.2 rate / channels | **48 kHz stereo** | Production standard; consistent with `ProjectTimebase::from_session_fps` (no float seconds) |
| §10.4 seek style | **Fast input seek for playback, exact for render/preview** | Fast = `-ss` before `-i` (keyframe-approximate) for latency; exact = decode-and-discard for the final render. E4/E5 validate the fast-seek error. |
| §10.5 sidechain + mastering | **Full `MasteringPreset` + sidechain DSP (full parity with final render)** | b.6 parity test asserts preview ≈ final, not an approximation. |
| §10.3 source recovery | Deferred → b.5; default silent-until-reimport | Owner may flip to auto-retry in b.5. |
| §10.6 device-loss recovery | Deferred → b.3/b.5; default manual `reset_device` | Auto re-probe is a b-series tuning decision. |
| §10.7 no temp-WAV growth | Default accepted: playback does **not** reuse or grow the `preview_composition_audio` temp-WAV surface | b.4 stays clean of it; the preview path (T4.1) is untouched. |

After this gate, b.1 (mixer + parity) and b.2 (decoder workers) are
owner-ready; b.3 (cpal + `AudioSink` impl) is unblocked by §10.1.

---
1. **§10.1 Output backend.** CLOSED: **`cpal`** (recommended, confirmed on §3 measured footprint). *Drives b.3.*
2. **§10.2 Output sample rate + channel layout.** CLOSED: **48 kHz stereo**; consistent with `ProjectTimebase::from_session_fps` (no float seconds). The preview graph's current 44100 stereo (L1049) is a render-path detail; the playback output rate is 48 kHz per the decision. *Drives b.2/b.3.*
3. **§10.3 Stale-source tolerance.** Deferred → b.5; default silent-until-reimport.
4. **§10.4 Seek style.** CLOSED: **fast input seek for playback (`-ss` before `-i`, keyframe-approximate), exact decode-and-discard for render/preview.** E4/E5 to validate. *Drives b.2.*
5. **§10.5 Sidechain stem + mastering preset in interactive playback.** CLOSED: **full `MasteringPreset` + sidechain control (full parity with final render)**. *Drives b.6.*
6. **§10.6 Device-loss recovery.** Deferred → b.3/b.5; default manual `reset_device`.
7. **§10.7 No temp-WAV growth.** Default accepted: playback does **not** reuse or grow the `preview_composition_audio` temp-WAV surface (contract already says so; b.4 stays clean).

---

## Appendix A — Facts / proposals / unknowns (the required split)

- **Established FACTS** (verified in the tree at `583a989`): the §1 map —
  spike `PcmRing`/`Mixer`/`AudioSink`/`PlaybackController` + their 12
  tests; the external-ffmpeg-only decode path and the `read_audio_peaks`
  pipe recipe; the absence of any audio-output dependency and of any
  `playback_*` IPC; the Win+Linux CI targets and the disabled macOS line;
  `build_composition_audio_graph`'s rational-timebase boundary math
  (T5.4.1a C1/C2); the FE's HTML5 `<audio>` / `media://` preview-only
  state; the `arch_gate` empty-upward-edge + frozen-pure-block rules.
- **ARCHITECTURAL PROPOSALS** (for the b-series, not yet built): §2 reuse/
  extend/replace/missing verdicts; §3 the cpal recommendation; §4 the
  tagged-chunk decoder-worker contract; §5 the one-to-one mixer parity
  model; §6 the 7-command / 3-event IPC + stale-event rule; §7 the
  extended lifecycle + cancellation; §8 the initial performance values +
  failure-mode table; §9 the b.1–b.6 sequence.
- **UNKNOWN, needs experiment** (E1–E6, §9): underrun-rate vs ring
  capacity; worker lead vs underruns; worker count vs CPU; chunk size vs
  seek latency; rapid-seek tail rejection under a live worker; fast-edit
  continuity. Plus §10.4 the fast-vs-exact seek error on real ingested
  sources.
- **OWNER DECISIONS** (block specific b-steps): §10.1 backend, §10.2
  rate/layout, §10.3 source-recovery policy, §10.4 seek-style split,
  §10.5 stem/mastering scope, §10.6 auto-vs-manual device recovery,
  §10.7 no temp-WAV growth.

## Appendix B — Guardrail notes for the b-series
- New backend crate = a dependency change, so it belongs to **b.3**,
  which is explicitly gated by §10.1; the audit itself adds none.
- The new mixer + decoder modules are crate-root / pure, so they import
  `crate::project_timebase` downward only (arch_gate `ALLOWED_UPWARD_EDGES`
  stays empty); the command layer (b.4) calls them, never the reverse.
- `playback_engine.rs` is extended in place (new states, `pos_in_frame`,
  `request_seek`) — NOT replaced; its 12 tests must stay green through the
  extension.
- No changes to `SessionAudioComposition`, the viewport, or waveform
  (constraint); the only FE touch in b.4/b.5 is a new position store that
  calls the existing `onPlaybackChange` hook.

