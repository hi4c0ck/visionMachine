//! ffmpeg binary locator + probe (two-variant ship: bundled sidecar / user-path / system).
//!
//! Resolution order:
//! 1. Sidecar next to the executable: the triple-stripped `ffmpeg(.exe)` +
//!    `ffprobe(.exe)` (staged next to the exe by the `bundled-ffmpeg` build
//!    step — production: install dir; dev: `target/<profile>`), then the
//!    source `binaries/` staging tree with the triple-suffixed names.
//!    Probed UNCONDITIONALLY: the feature only controls *staging*
//!    (download/copy of the binaries), never the runtime lookup — a sidecar
//!    that already sits next to the exe is used even by a tiny-variant
//!    build.
//! 2. User-set path from settings (`tools.ffmpegPath`) — probed via `-version`.
//! 3. System `$PATH` — last-resort, probed once.
//!
//! The tiny variant does not stage a binary, but a leftover/adjacent
//! sidecar is still picked up; user-path + system remain the fallbacks.
//! This module is pure std (no shell plugin needed) — the sidecar is
//! executed via `std::process::Command` against a path we resolve
//! ourselves, matching the existing `compose.rs` design.
//!
//! Cross-compilation safety: the target triple is baked in at compile time
//! (via `build.rs` → `cargo:rustc-env=TARGET_TRIPLE`), so a Windows binary
//! compiled from a WSL/Linux host looks for
//! `binaries/ffmpeg-x86_64-pc-windows-msvc.exe` in the staging tree
//! regardless of the host that built it.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Build a `Command` for a console-subsystem child (ffmpeg/ffprobe) that does
/// NOT pop a console window on Windows. In release the app is a GUI-subsystem
/// process (see main.rs), so spawning a console child without CREATE_NO_WINDOW
/// makes Windows allocate a visible terminal for every probe/compose call.
/// On other platforms this is a plain `Command::new`.
pub(crate) fn silent_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Probed availability of an ffmpeg binary.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FfmpegAvailability {
    /// Where the winning binary lives: "bundled" | "user" | "system" | "none".
    pub source: String,
    /// Resolved absolute path (empty when source = "none").
    pub path: String,
    /// The `-version` first line (for UI display; empty when not probed).
    pub version_line: String,
}

impl FfmpegAvailability {
    pub fn none() -> Self {
        Self {
            source: "none".into(),
            path: String::new(),
            version_line: String::new(),
        }
    }
}

/// The target triple this binary was compiled for (set by `build.rs`).
/// Falls back to a sane guess (host-ish x86_64) if the env var is absent
/// (e.g. when the crate is compiled outside Tauri's build pipeline).
fn compile_target_triple() -> &'static str {
    option_env!("TARGET_TRIPLE").unwrap_or("x86_64-unknown-linux-gnu")
}

/// Staged sidecar names for the FULL ffmpeg + ffprobe sidecar set, e.g.
/// `ffmpeg-x86_64-pc-windows-msvc.exe` + `ffprobe-x86_64-pc-windows-msvc.exe`
/// (Windows) or `ffmpeg-x86_64-unknown-linux-gnu` + `ffprobe-…` (Linux).
/// These are the names `fetch-ffmpeg.mjs` writes and `externalBin` references
/// at build time. The bundled-ffmpeg variant ships BOTH executables: the
/// BtbN GPL asset always contains the two in the same `bin/` dir, and
/// composition prefers a real `ffprobe` over the fragile ffmpeg-stderr
/// metadata fallback.
fn staged_sidecar_names() -> Vec<String> {
    let triple = compile_target_triple();
    let is_win = triple.contains("windows");
    let ext = if is_win { ".exe" } else { "" };
    vec![
        format!("ffmpeg-{}{ext}", triple),
        format!("ffprobe-{}{ext}", triple),
    ]
}

/// Runtime on-disk sidecar names for the full set (ffmpeg + ffprobe).
///
/// tauri-build's `copy_binaries` strips the `-<target-triple>` suffix when it
/// copies the staged binary into the target dir, so at runtime the shipped
/// binaries are simply `ffmpeg(.exe)` / `ffprobe(.exe)` — no triple suffix.
fn runtime_sidecar_names() -> Vec<&'static str> {
    if cfg!(windows) {
        vec!["ffmpeg.exe", "ffprobe.exe"]
    } else {
        vec!["ffmpeg", "ffprobe"]
    }
}

/// Directory the current executable lives in (where tauri-build places the
/// sidecar in production; in dev this is the `target/<profile>` dir).
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
}

/// Candidate binary paths in resolution order.
fn candidate_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();

    // 1. Sidecar binaries (probed unconditionally — see module docs):
    //    a) Shipped binaries next to the executable (production install, or
    //       the tauri-build output dir in dev): `ffmpeg(.exe)` (+ ffprobe),
    //       triple stripped. The `bundled-ffmpeg` feature only controls
    //       *staging* (download/copy into that dir), so a tiny-variant
    //       build with a sidecar already next to the exe still uses it.
    //    b) Source staging tree fallback for local checkouts: the
    //       triple-suffixed names `fetch-ffmpeg.mjs` writes under `binaries/`.
    if let Some(dir) = exe_dir() {
        for name in runtime_sidecar_names() {
            out.push(dir.join(name));
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for name in staged_sidecar_names() {
        out.push(manifest.join("binaries").join(name));
    }

    // 2. User-set path: read from the environment variable the app sets
    //    at startup (from settings). In production the settings command
    //    writes it; in tests the caller sets it directly.
    if let Ok(user_path) = std::env::var("VM_FFMPEG_USER_PATH") {
        let trimmed = user_path.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }

    // 3. System PATH.
    out.push(PathBuf::from(ffmpeg_exe_name())); // bare name → resolved via $PATH
    out
}

fn ffmpeg_exe_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Probe a single path with a hard timeout. A hung executable must never
/// block startup, Settings probing, or composition indefinitely.
pub(crate) fn probe(path: &Path) -> Option<String> {
    let mut child = silent_command(path)
        .arg("-version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait().ok()? {
            Some(status) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    use std::io::Read;
                    let _ = pipe.read_to_string(&mut stdout);
                }
                return stdout.lines().next().map(str::to_owned);
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}

/// Resolve ffmpeg: walk candidates in order, return the first that probes.
/// Returns `FfmpegAvailability::none()` when nothing works.
pub fn resolve_ffmpeg() -> FfmpegAvailability {
    for path in candidate_paths() {
        // Bare-name candidates (system PATH) are probed as-is;
        // absolute paths must exist first.
        if !path.is_file() {
            // Bare names resolved via PATH don't have a file on disk at that
            // literal path; try the probe anyway (Command::new handles PATH).
            let is_bare =
                !path.to_string_lossy().contains('/') && !path.to_string_lossy().contains('\\');
            if !is_bare {
                continue;
            }
        }
        if let Some(version) = probe(&path) {
            let source = source_label(&path);
            return FfmpegAvailability {
                source,
                path: path.to_string_lossy().into_owned(),
                version_line: version,
            };
        }
    }
    FfmpegAvailability::none()
}

/// Extract the last decodable frame of a video into a PNG, using the
/// full-decode + overwrite (`-update 1`) strategy: every decoded frame is
/// written to the same output file, so the final write is the last frame.
/// Bulletproof against seek/undecodable-region issues (a tight `-sseof`
/// window can land mid-GOP and produce a 0-byte output on a successful exit).
/// Blocking (caller wraps in `spawn_blocking`). Shared by the `extract_pipe_last_frame`
/// command and the group coordinator's auto-catch so the ffmpeg call lives in
/// exactly one place. Returns `Ok(())` only when a non-trivial PNG was written.
pub fn extract_last_frame(
    ffmpeg: &FfmpegAvailability,
    src_video: &str,
    out_png: &Path,
) -> Result<(), String> {
    if ffmpeg.source == "none" {
        return Err("no ffmpeg available (bundled/user/system)".into());
    }
    let mut cmd = silent_command(&ffmpeg.path);
    cmd.args([
        "-nostdin",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        src_video,
        "-update",
        "1",
        "-q:v",
        "2",
        "-y",
    ]);
    cmd.arg(out_png);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let result = cmd
        .output()
        .map_err(|e| format!("spawn ffmpeg: {e}"))?;
    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr).trim().to_string();
        return Err(format!("ffmpeg last-frame extract failed: {stderr}"));
    }
    if !out_png.is_file() {
        return Err("ffmpeg succeeded but the frame file is missing".to_string());
    }
    // Guard: a corrupt/empty source can make ffmpeg exit 0 yet write a 0-byte
    // PNG. Treat a file under 100 bytes as a failure.
    let len = std::fs::metadata(out_png).map(|m| m.len()).unwrap_or(0);
    if len < 100 {
        return Err(format!("extracted frame is empty or corrupt ({len} bytes)"));
    }
    Ok(())
}

/// The ffmpeg argument recipe for encoding a 240p video proxy of `original`
/// into its `out` sibling. One source of the scale/encoder args so the
/// provider engine's on-write proxy generation (`generate_video_proxy`) and
/// the backfill L2/L3 heal (`backfill_video_proxy`) can never drift apart —
/// before this they were byte-identical copies in two files. Pure: returns
/// the arg list only; the caller wraps it in `silent_command(..).args(..)`
/// and owns the ffmpeg-path + error contract.
pub fn video_proxy_args(original: &Path, out: &Path) -> Vec<String> {
    vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        original.to_string_lossy().into_owned(),
        "-vf".into(),
        "scale=-2:240".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "fast".into(),
        "-crf".into(),
        "28".into(),
        "-an".into(),
        "-y".into(),
        out.to_string_lossy().into_owned(),
    ]
}

/// The ffmpeg argument recipe for encoding a 320px-wide JPEG thumb of
/// `original` into its `out` sibling. Same single-source-of-truth rationale
/// as `video_proxy_args` (shared by `generate_image_thumb` +
/// `backfill_image_thumb`). Pure: arg list only.
pub fn image_thumb_args(original: &Path, out: &Path) -> Vec<String> {
    vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        original.to_string_lossy().into_owned(),
        "-vf".into(),
        "scale=320:-2".into(),
        "-q:v".into(),
        "2".into(),
        "-y".into(),
        out.to_string_lossy().into_owned(),
    ]
}

fn source_label(path: &Path) -> String {
    let s = path.to_string_lossy();
    // Bare name = resolved via $PATH.
    if !s.contains('/') && !s.contains('\\') {
        return "system".into();
    }
    // A path is the bundled sidecar when it lives next to the executable
    // (shipped, triple-stripped name — ffmpeg OR ffprobe) or in the source
    // `binaries/` staging tree (triple-suffixed name).
    let stripped = runtime_sidecar_names();
    if stripped.iter().any(|n| s.ends_with(n)) && !s.contains("binaries") {
        return "bundled".into();
    }
    let triple = compile_target_triple();
    if s.contains("binaries")
        && (s.contains(&format!("ffmpeg-{}", triple)) || s.contains(&format!("ffprobe-{}", triple)))
    {
        return "bundled".into();
    }
    // Absolute or user-set path (env var must be set for the candidate to exist).
    "user".into()
}

// ── Tests (pure, no network / no real ffmpeg required) ─────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_when_no_candidate_resolves() {
        // In the test environment no ffmpeg is expected on PATH;
        // if one IS present the test still passes (it just returns a
        // non-none result). We assert the struct shape instead.
        let a = FfmpegAvailability::none();
        assert_eq!(a.source, "none");
        assert!(a.path.is_empty());
    }

    /// Lock the exact ffmpeg argument recipes so the provider-engine
    /// `generate_video_proxy` / `generate_image_thumb` and the backfill
    /// `backfill_video_proxy` / `backfill_image_thumb` cannot drift apart —
    /// this is the DRY seam (one source, two consumers).
    #[test]
    fn encoder_arg_recipes_are_stable() {
        let src = std::path::Path::new("/session/pipe1/orig.mp4");
        let proxy = std::path::Path::new("/session/pipe1/orig.proxy.mp4");
        let thumb = std::path::Path::new("/session/pipe1/ref.thumb.jpg");

        let proxy_args = video_proxy_args(src, proxy);
        assert_eq!(
            proxy_args,
            vec![
                "-nostdin", "-hide_banner", "-loglevel", "error", "-i",
                "/session/pipe1/orig.mp4", "-vf", "scale=-2:240", "-c:v",
                "libx264", "-preset", "fast", "-crf", "28", "-an", "-y",
                "/session/pipe1/orig.proxy.mp4",
            ]
        );

        let thumb_src = std::path::Path::new("/session/pipe1/ref.png");
        let thumb_args = image_thumb_args(thumb_src, thumb);
        assert_eq!(
            thumb_args,
            vec![
                "-nostdin", "-hide_banner", "-loglevel", "error", "-i",
                "/session/pipe1/ref.png", "-vf", "scale=320:-2", "-q:v", "2",
                "-y", "/session/pipe1/ref.thumb.jpg",
            ]
        );
    }

    #[test]
    fn resolve_returns_valid_shape() {
        let a = resolve_ffmpeg();
        // Whatever the environment, the shape must be well-formed:
        // source ∈ {bundled, user, system, none}; path non-empty iff source ≠ none.
        match a.source.as_str() {
            "none" => assert!(a.path.is_empty()),
            _ => assert!(!a.path.is_empty()),
        }
    }

    #[test]
    fn sidecar_names_have_target_suffix() {
        // The *staged* names must embed the compile-time target triple and
        // carry the .exe extension only on Windows targets. The full set is
        // ffmpeg + ffprobe (both shipped as sidecars in the bundled variant).
        let names = staged_sidecar_names();
        assert_eq!(names.len(), 2, "staged set: {names:?}");
        let triple = compile_target_triple();
        for staged in &names {
            assert!(
                staged.contains(triple),
                "name {staged} does not embed triple {triple}"
            );
            if triple.contains("windows") {
                assert!(
                    staged.ends_with(".exe"),
                    "windows staged sidecar must end .exe: {staged}"
                );
            } else {
                assert!(
                    !staged.ends_with(".exe"),
                    "non-windows staged sidecar must not end .exe: {staged}"
                );
            }
        }
        assert!(names[0].starts_with("ffmpeg-"), "ffmpeg name: {}", names[0]);
        assert!(
            names[1].starts_with("ffprobe-"),
            "ffprobe name: {}",
            names[1]
        );
        // The *runtime* names (next to the exe, triple stripped by
        // tauri-build) are bare `ffmpeg(.exe)` / `ffprobe(.exe)` —
        // host-extension, no triple.
        let runtime = runtime_sidecar_names();
        assert_eq!(runtime.len(), 2, "runtime set: {runtime:?}");
        for name in &runtime {
            assert!(
                !name.contains('-'),
                "runtime name must be triple-free: {name}"
            );
            if cfg!(windows) {
                assert!(name.ends_with(".exe"), "windows runtime name: {name}");
            } else {
                assert!(!name.ends_with(".exe"), "unix runtime name: {name}");
            }
        }
        assert!(
            runtime[0].starts_with("ffmpeg"),
            "ffmpeg runtime: {}",
            runtime[0]
        );
        assert!(
            runtime[1].starts_with("ffprobe"),
            "ffprobe runtime: {}",
            runtime[1]
        );
    }

    #[test]
    fn candidate_paths_shape() {
        let paths = candidate_paths();
        // At minimum the system bare-name candidate is always present.
        assert!(!paths.is_empty());
        let last = paths.last().unwrap();
        assert_eq!(last.to_string_lossy(), ffmpeg_exe_name());
    }
}
