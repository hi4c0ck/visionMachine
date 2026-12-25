//! Architecture layering gate (R7 "cubes" contract).
//!
//! This is the *static enforcement* of the layer map so that adding a new
//! "cube" of logic is safe: any block that reaches UP a layer (e.g. a
//! `generation/` module importing a `commands/` symbol) is caught by a unit
//! test at compile time, not discovered at runtime in the app. It mirrors the
//! `graph_validation.rs` precedent — a pure, dependency-free module that lints
//! source text and is unit-tested against (a) the real tree, which must pass,
//! and (b) synthetic violations, which must be caught.
//!
//! ## Layer map (top → bottom; a layer may only import the same layer or lower)
//!
//!   commands/      thin Tauri wrappers          height 4  (imports everything below)
//!   generation/    business logic / engines     height 3
//!   controllers/   request shaping              height 2
//!   storage/        persistence + pure helpers   height 1
//!   models/        data types                   height 0  (leaf)
//!
//! Root / top-level files (`lib.rs`, `dsp.rs`, `dashboard.rs`, …) have height 5
//! and may import any layer.
//!
//! A *pure block* (`dsp.rs`, `commands/graph_validation.rs`,
//! `storage/media_scan.rs`) must import NO app layer at all — those are the
//! drop-in "cubes" the whole point of the isolation: they carry no upstream
//! dependency, so they can be added or moved without touching the pipeline.
//!
//! `ALLOWED_UPWARD_EDGES` freezes the known upward debt (currently the 13 lines
//! where `generation/group.rs` + `generation/provider.rs` reach into
//! `commands/`). It is the technical debt to pay down: remove an edge from the
//! code AND its allowlist entry in the same step.

use std::collections::BTreeSet;

/// A single layering violation found by the gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerViolation {
    /// File relative to `src/` (forward slashes).
    pub file: String,
    pub line: u32,
    /// The offending import target (`commands`, `storage`, …).
    pub target: String,
    pub kind: ViolationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViolationKind {
    /// A lower layer imported a higher layer (upward dependency).
    UpwardImport,
    /// A pure block imported an app layer (it must stay dependency-free).
    ImpureBlock,
}

/// Layer directories and their heights. Root/top-level files = height 5.
fn layer_height(rel: &str) -> u8 {
    let top = rel.split('/').next().unwrap_or(rel);
    match top {
        "models" => 0,
        "storage" => 1,
        "controllers" => 2,
        "generation" => 3,
        "commands" => 4,
        _ => 5,
    }
}

/// Height of an import target. Only the five layer modules count; root/app
/// symbols (`AppState`, `dashboard`, `preflight`, `logger`, …) are exempt so a
/// high layer reaching for `crate::AppState` is NOT a false-positive.
fn seg_height(seg: &str) -> Option<u8> {
    match seg {
        "models" => Some(0),
        "storage" => Some(1),
        "controllers" => Some(2),
        "generation" => Some(3),
        "commands" => Some(4),
        _ => None,
    }
}

/// Files that must stay pure (no app-layer import).
const PURE_BLOCKS: &[&str] = &[
    "dsp.rs",
    "commands/graph_validation.rs",
    "storage/media_scan.rs",
];

/// App symbols a pure block must never import.
const APP_SYMBOLS: &[&str] = &[
    "models",
    "storage",
    "controllers",
    "generation",
    "commands",
    "AppState",
    "dashboard",
    "preflight",
    "logger",
];

/// The frozen upward debt. Each `(file, target)` pair is KNOWN upward access
/// that the gate tolerates for now. Keep this list in lock-step with
/// `ARCHITECTURE.md` → "Tracked debt". An entry is removed only in the same
/// step that removes the corresponding code edge.
///
/// As of 2026-12-25 this list is EMPTY: the two historical edges
/// (`generation/group.rs → commands::generation`, and
/// `generation/provider.rs → commands::settings`) were both paid down by
/// moving the shared symbols into their correct layer (`generation/
/// pipe_start.rs` for the five pipe-start primitives; `models/settings.rs`
/// for the settings data model). If a NEW upward edge is added anywhere in
/// the tree, the gate's `current_tree_has_only_the_frozen_debt` test will
/// start failing the moment it compiles — that's the guardrail doing its
/// job, and the correct response is to move the shared symbol down a layer
/// rather than adding a new allowlist entry.
pub const ALLOWED_UPWARD_EDGES: &[(&str, &str)] = &[];

fn is_pure_block(rel: &str) -> bool {
    PURE_BLOCKS.iter().any(|p| *p == rel)
}

fn is_allowed(rel: &str, target: &str) -> bool {
    ALLOWED_UPWARD_EDGES
        .iter()
        .any(|(f, t)| *f == rel && *t == target)
}

/// Scan one `crate::` line for layer-module / app-symbol segments, invoking
/// `f(target, abs_line_offset)` for each. `line` is the source line.
/// For every `crate::` occurrence in `line`, invoke `f` with the first
/// top-level segment that follows it (`commands`, `models`, …). Sub-segments
/// (`crate::commands::generation` → only `commands`) are handled because the
/// layer height is defined by that first segment.
fn each_crate_segment(line: &str, mut f: impl FnMut(&str)) {
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        match rest.find("crate::") {
            None => break,
            Some(pos) => {
                let start = i + pos + "crate::".len();
                let seg_end = line[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .count();
                let seg = &line[start..start + seg_end];
                f(seg);
                // advance past this segment; +1 when empty to guarantee progress
                i = start + seg_end.max(1);
            }
        }
    }
}

/// Check one source file's text. Pure, no I/O. Returns violations only for
/// edges that are NOT in `ALLOWED_UPWARD_EDGES` (i.e. genuinely new debt).
/// Use [`collect_upward_targets`] to enumerate *all* upward edges (allowed or
/// not) for the debt-lock test.
#[allow(dead_code)] // the architecture guardrail; exercised by tests and available to a future CI gate
pub fn check_file(rel: &str, text: &str) -> Vec<LayerViolation> {
    let mut out = Vec::new();
    let pure = is_pure_block(rel);
    let lh = layer_height(rel);

    for (idx, line) in text.lines().enumerate() {
        let lno = (idx + 1) as u32;
        each_crate_segment(line, |seg| {
            if pure {
                if APP_SYMBOLS.contains(&seg) {
                    out.push(LayerViolation {
                        file: rel.to_string(),
                        line: lno,
                        target: seg.to_string(),
                        kind: ViolationKind::ImpureBlock,
                    });
                }
                return;
            }
            // height rule: only fires for real layer files (lh < 5) importing a
            // higher layer module.
            if lh != 5 {
                if let Some(th) = seg_height(seg) {
                    if th > lh && !is_allowed(rel, seg) {
                        out.push(LayerViolation {
                            file: rel.to_string(),
                            line: lno,
                            target: seg.to_string(),
                            kind: ViolationKind::UpwardImport,
                        });
                    }
                }
            }
        });
    }
    out
}

/// Enumerate EVERY upward edge (allowed or not) as `(file, target)` — the
/// debt-lock set. A pure block importing an app symbol is reported too.
#[allow(dead_code)]
pub fn collect_upward_targets(rel: &str, text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let pure = is_pure_block(rel);
    let lh = layer_height(rel);
    for line in text.lines() {
        each_crate_segment(line, |seg| {
            if pure {
                if APP_SYMBOLS.contains(&seg) {
                    out.push((rel.to_string(), seg.to_string()));
                }
                return;
            }
            if lh != 5 {
                if let Some(th) = seg_height(seg) {
                    if th > lh {
                        out.push((rel.to_string(), seg.to_string()));
                    }
                }
            }
        });
    }
    out
}

/// Walk `root` (the crate `src/` dir) and run [`check_file`] over every `.rs`.
#[allow(dead_code)]
pub fn scan_workspace(root: &std::path::Path) -> Vec<LayerViolation> {
    let mut out = Vec::new();
    walk_rs(root, root, &mut out);
    out
}

/// Same as [`scan_workspace`] but returns the full debt set via
/// [`collect_upward_targets`].
#[allow(dead_code)]
pub fn scan_all_upward(root: &std::path::Path) -> BTreeSet<(String, String)> {
    let mut set: BTreeSet<(String, String)> = BTreeSet::new();
    walk_rs_all(root, root, &mut set);
    set
}

fn walk_rs(base: &std::path::Path, dir: &std::path::Path, out: &mut Vec<LayerViolation>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for e in rd {
        let entry = match e {
            Ok(x) => x,
            Err(_) => continue,
        };
        let p = entry.path();
        if p.is_dir() {
            walk_rs(base, &p, out);
        } else if p.extension().map(|x| x == "rs").unwrap_or(false) {
            let rel = p
                .strip_prefix(base)
                .ok()
                .map(|x| x.display().to_string().replace('\\', "/"))
                .unwrap_or_else(|| p.file_name().unwrap().to_string_lossy().into_owned());
            if let Ok(text) = std::fs::read_to_string(&p) {
                out.extend(check_file(&rel, &text));
            }
        }
    }
}

fn walk_rs_all(base: &std::path::Path, dir: &std::path::Path, set: &mut BTreeSet<(String, String)>) {
    let rd = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for e in rd {
        let entry = match e {
            Ok(x) => x,
            Err(_) => continue,
        };
        let p = entry.path();
        if p.is_dir() {
            walk_rs_all(base, &p, set);
        } else if p.extension().map(|x| x == "rs").unwrap_or(false) {
            let rel = p
                .strip_prefix(base)
                .ok()
                .map(|x| x.display().to_string().replace('\\', "/"))
                .unwrap_or_else(|| p.file_name().unwrap().to_string_lossy().into_owned());
            if let Ok(text) = std::fs::read_to_string(&p) {
                for t in collect_upward_targets(&rel, &text) {
                    set.insert(t);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real, current tree is layering-clean EXCEPT the two frozen edges in
    /// `ALLOWED_UPWARD_EDGES`. `scan_all_upward` over the actual `src/` dir must
    /// return exactly those — proving the gate is calibrated to the real code
    /// (zero false positives) and any NEW upward edge will start failing the
    /// moment it lands.
    #[test]
    fn current_tree_has_only_the_frozen_debt() {
        let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let src_dir = manifest_dir.join("src");
        let all = scan_all_upward(&src_dir);
        let frozen: std::collections::BTreeSet<(String, String)> =
            ALLOWED_UPWARD_EDGES
                .iter()
                .map(|(f, t)| (f.to_string(), t.to_string()))
                .collect();
        assert_eq!(all, frozen, "upward edges drifted from the frozen allowlist");

        // And `scan_workspace` reports ZERO *new* violations.
        let violations = scan_workspace(&src_dir);
        assert!(
            violations.is_empty(),
            "unexpected NEW layering violation: {:#?}",
            violations
        );
    }

    /// A lower layer reaching UP must be caught. (`generation` → `commands`.)
    #[test]
    fn upward_import_is_caught() {
        let text = "use crate::commands::generation::RunStats;\n";
        let v = check_file("generation/synth.rs", text);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].kind, ViolationKind::UpwardImport);
        assert_eq!(v[0].target, "commands");
    }

    /// The frozen allowlist is EMPTY: every historical upward edge has been
    /// paid down, so a `generation` module reaching into `commands` is a NEW
    /// violation and must be caught, not tolerated.
    #[test]
    fn no_edge_is_tolerated_anymore() {
        let text = "use crate::commands::generation::RunStats;\n";
        let v = check_file("generation/provider.rs", text);
        assert_eq!(v.len(), 1, "an upward edge must now always trip");
        assert_eq!(v[0].kind, ViolationKind::UpwardImport);
        assert_eq!(v[0].target, "commands");
    }

    /// Downward and same-layer imports must NOT trip the gate (no
    /// false-positive). `generation` importing `models`/`storage` is legal;
    /// `models` is a leaf.
    #[test]
    fn legal_edges_do_not_trip() {
        let v = check_file(
            "generation/mod.rs",
            "use crate::models::composer::Pipe;\nuse crate::storage::db::Database;\n",
        );
        assert!(v.is_empty(), "downward edges must be clean: {v:#?}");
        let v = check_file(
            "commands/a.rs",
            "use crate::commands::generation::RunStats;\n",
        );
        assert!(v.is_empty(), "same-layer must be clean: {v:#?}");
        let v = check_file("models/tool.rs", "use crate::models::composer::Pipe;\n");
        assert!(v.is_empty());
    }

    /// A pure block must stay dependency-free. Importing an app symbol is a
    /// violation even when it is "downward" — the point of a cube is isolation.
    #[test]
    fn pure_block_must_stay_isolated() {
        let v = check_file(
            "commands/graph_validation.rs",
            "let _ = crate::models::composer::Pipe;\n",
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].kind, ViolationKind::ImpureBlock);

        let ok = check_file("dsp.rs", "pub fn f(x: f32) -> f32 { x }\n");
        assert!(ok.is_empty());
    }

    /// Root/top-level files may import any layer (height 5) without tripping.
    #[test]
    fn root_files_may_import_anything() {
        let v = check_file(
            "lib.rs",
            "use crate::commands::generation::RunStats;\nuse crate::models::composer::Pipe;\n",
        );
        assert!(v.is_empty(), "root importing layers must be clean: {v:#?}");
    }

    /// Multiple `crate::` tokens on one line are all seen (no off-by-one).
    #[test]
    fn multiple_segments_on_one_line() {
        let v = check_file(
            "generation/x.rs",
            "let a = crate::commands::A; let b = crate::models::B;\n",
        );
        assert_eq!(v.len(), 1, "only the commands edge should trip: {v:#?}");
        assert_eq!(v[0].target, "commands");
    }
}
