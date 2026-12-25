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

## Tracked debt (frozen — remove edge + allowlist entry in the same step)

| file                         | edge          | note                                             |
|------------------------------|---------------|--------------------------------------------------|
| `generation/provider.rs`     | → `commands`  | pulls `settings::{normalize_settings, ProviderSlot}`. Next paydown: move `Settings`/`ProviderSlot` into `models/` (or a shared settings-model layer) and drop this last entry |

`generation/group.rs → commands` was paid down on 2026-12-25: the five shared
pipe-start primitives (`RunStats`, `PipeParamOverride`, `PipeStartParams`,
`build_pipe_start`, `safe_session_name`) moved from the `commands/generation.rs`
god-file into `generation/pipe_start.rs` (their correct layer), with a
`pub use` re-export left in the command module so same-layer callers keep
working. The allowlist shrank from 2 entries to 1; the gate's
debt-lock test enforces that count.

These two pairs are `arch_gate::ALLOWED_UPWARD_EDGES`. The goal: move the
shared symbols into `models/` or `generation/` so both edges disappear and the
allowlist empties. The gate's `current_tree_has_only_the_frozen_debt` test locks
the set — adding a *third* debt line breaks it.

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
