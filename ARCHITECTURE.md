# VisionMachine — layering contract ("cubes")

This page is the **contract** the `arch_gate.rs` test enforces. If a layer or
a cube changes, update this page in the same commit. The gate is green **today
by construction**; any *new* edge that breaks a rule starts failing the build.

## Layer map (top → bottom)

| height | layer         | role                                    | may import                     |
|-------:|---------------|-----------------------------------------|--------------------------------|
| 5      | root files     | `lib.rs`, `main.rs`, `dashboard.rs`, …  | anything                       |
| 4      | `commands/`   | thin Tauri command wrappers + pure cubes| all layers + root              |
| 3      | `generation/` | business logic, engines, providers      | layers 0–3 + root              |
| 2      | `controllers/`| request shaping                         | layers 0–2 + root              |
| 1      | `storage/`    | persistence + pure helpers              | layers 0–1 + root              |
| 0      | `models/`     | data types (leaf)                       | layer 0 + root only            |

**Rule 1 — no upward imports.** A layer may import only the same layer or a
lower one. A `crate::commands` reference inside `generation/` is a violation
unless it is in the *Tracked debt* table below.

**Rule 2 — pure cubes stay isolated.** A "cube" is a drop-in block that carries
*no upstream app dependency* so it can be added or moved without touching the
pipeline. These are the cubes:

| cube                                    | imports (allowed)         | why it's a cube                          |
|-----------------------------------------|---------------------------|------------------------------------------|
| `dsp.rs`                                | none (pure Rust + std)    | audio post-pass; tested in isolation      |
| `commands/graph_validation.rs`          | none                      | filtergraph pre-flight gate               |
| `storage/media_scan.rs`                 | none (serde_json + std)  | archival scanner                          |

A cube that starts importing an app symbol is a `ViolationKind::ImpureBlock`
and fails `arch_gate::tests`.

**Rule 3 — voice engines register, they don't rewrite.** The pipeline never
names a concrete TTS/voice-conversion backend. `crate::commands::voice` exposes
`register_voice_engine(Arc<dyn VoiceEngine>)` as the only join point; a
Piper/RVC/ONNX block plugs in with one call at startup. No engine = the
pipeline stays on the honest silent-placeholder path.

## `commands/` god-file decomposition (R7)

`commands/generation.rs` started as a 149 KB / 3722-line god file where every
"request → validate → ffmpeg/DB → reply" requirement landed. It is now being
split into self-contained **command-cluster cubes** by the proven 3-rule
mechanical pattern — no behavior change, every split verified by the gate
suites:

1. **plain types & functions** move with a `pub use` re-export (or a
   `pub(crate)` helper import) so no caller changes;
2. **`#[tauri::command]`s** are *not* re-exportable (the macro emits a
   crate-private `__cmd__*` scaffold) — their one `lib.rs` registration line
   is re-pointed to the new module instead (the wire command name is
   unchanged, so the frontend is unaffected);
3. **`arch_gate`** catches any new upward edge the split might introduce.

| slice | module (new)                     | contents                                                    | commit    |
|------:|----------------------------------|-------------------------------------------------------------|-----------|
| 1     | `commands/media_proxies.rs`      | `backfill_media_proxies`, `retry_failed_video_downloads` + 7 helpers (`media_roots`→`pub(crate)`) | `1ec9d38` |
| 2     | `commands/piece_generation.rs`   | `generate_piece_image`, `list_piece_history` + types + `next_piece_dest` | `453cd74` |
| 3     | `commands/session_images.rs`     | `list_session_images`, `read_user_image`, `download_remote_image` + 13 image helpers | `ad86b52` |
| 4     | `commands/media_audio.rs`        | `reveal_media_folder`, `read_media_file`, `copy_audio_to_session`, `read_audio_peaks` (+`compute_audio_peaks`→`pub(crate)`), `open_media_in_player` | `ff85e94` |
| 5     | `commands/compose_session.rs`    | `extract_pipe_last_frame`, `compose_session_video`, `cancel_session_video_composition` + `composition_error`/`map_composition_error` (the fattest, ~590 lines) | this commit |

**Test ownership (rule 4).** Every cube owns its tests: after the slices the
ex-resident test-dump that had leaked back into the god file (≈540 lines of
audio/image/composition tests re-imported via `pub(crate)`) was moved home —
`media_audio.rs` carries the waveform tests, `compose_session.rs` the
error-envelope tests, `session_images.rs` the image-cluster tests. The god
file keeps only the tests that exercise its own remaining symbols
(`pending_spec_error`, `StartGenerationInput`). Result: the god file is now
~520 lines of real hub code, not 1058 with a test tail. The hub itself
(start/poll/cancel + `resolve_media_root`) stays as the module center — that
is the legitimate core, not debt.

**Note on `models/composer.rs`:** the ~1k composer data model is NOT a god
object — it is a pure leaf document (schema structs + its own 10 schema
tests, zero I/O/logic/upward edges). It was deliberately left whole;
fragmenting a serde document across files adds re-export noise without
isolation gain.

**DRY pass (shared handlers / closed loops):** `commands/media_proxies.rs`
carried byte-identical local copies of the canonical `generation::media` path
helpers `proxy_path` / `thumb_path` (its own doc said "Mirrors, not
re-exported; kept local"). Both are now re-exported at the `crate::generation`
level and the copies are deleted — one source of the `video.proxy.mp4` /
`ref.thumb.jpg` naming. The second DRY target — the ffmpeg-encoder argument
blocks duplicated between `media_proxies.rs` (`backfill_video_proxy` /
`backfill_image_thumb`) and the provider engine's `generate_video_proxy` /
`generate_image_thumb` — is now closed the same way: both recipes live in
`generation/ffmpeg.rs` as the pure arg-list helpers `video_proxy_args` /
`image_thumb_args` (one source of the `scale=-2:240` + `libx264` / `scale=320:-2`
+ `-q:v 2` flags), re-exported at the `crate::generation` level. Each call site
keeps its own ffmpeg-resolution and error contract (the provider is
non-fatal log-and-skip; the backfill is a `Result`), so only the *argument
recipe* is shared. Locked by the `generation::ffmpeg::tests` recipe test so the
two consumers can never drift apart.

## Tracked debt (frozen — remove edge + allowlist entry in the same step)

| file                         | edge          | note                                             |
|------------------------------|---------------|--------------------------------------------------|
| *(none)*                      | —             | `ALLOWED_UPWARD_EDGES` is empty as of this commit. Both historical edges were paid down: `group.rs → commands` on 2026-12-25 (move 5 shared pipe-start primitives into `generation/pipe_start.rs`), `provider.rs → commands` on the same day (move settings data model into `models/settings.rs`) |

The gate's `current_tree_has_only_the_frozen_debt` test locks the empty set —
any new upward edge introduced anywhere in `src/` breaks the build on
`cargo test --lib arch_gate`. Paying down is moving shared symbols to
their correct layer + dropping the allowlist entry in the same commit;
adding entries is not allowed — that is what the test enforces.

## How to add a new cube

1. **Pure helper / algorithm** → new file in `models/` or `storage/`, zero
   `crate::` app imports. The gate's `ImpureBlock` rule doesn't apply to new
   files unless they're registered in `PURE_BLOCKS` — add them there when they
   become cubes.
2. **TTS/voice backend** → implement `VoiceEngine`, call
   `register_voice_engine(Arc::new(MyEngine))` from `lib.rs` `setup`. The
   pipeline is unchanged.
3. **Filtergraph / DSP post-block** → add a pure module, wire it behind the
   existing `graph_validation` pre-flight and `dsp` post-pass seams.
4. **A new business layer** → extend `layer_height` in `arch_gate.rs` and add
   the layer to this table.

## The gate itself

`src-tauri/src/arch_gate.rs` — a pure module (no I/O at call time; the test
reads `CARGO_MANIFEST_DIR/src` when it walks the real tree).

- `check_file(rel, text)` — single-file lint, returns `Vec<LayerViolation>`.
- `scan_workspace(src_dir)` — walks the real tree, returns *new* violations.
- `scan_all_upward(src_dir)` — the full debt set (allowed or not).
- 7 unit tests: (a) real tree has only the frozen debt, (b) an upward import
  is caught, (c) a frozen edge is tolerated, (d) legal edges don't trip,
  (e) a pure block must stay isolated, (f) root files may import anything,
  (g) multiple segments on one line are all seen.

## Frontend layering (the "cubes under the UI" side)

Already clean — no gate needed yet:

- `src/types/**` has zero imports (pure types).
- `src/lib/**` never imports `src/components/**`.
- No `.svelte` file imports another `.svelte` via a relative path.

A new UI cube is a file in `src/lib/` (logic) + a file in `src/components/`
(presentation). Do not reach down into `types/` from components, do not reach
up from `lib/` into `components/`.
