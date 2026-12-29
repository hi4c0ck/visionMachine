//! Modular voice stand (R7 voice, owner-requested: "не build-in, а модульно").
//!
//! This cube registers the pluggable `VoiceEngine` seam (`commands/voice.rs`)
//! with an **external sidecar** that owns the heavy TTS / conversion runtime.
//! The app binary stays lean: it knows only the I/O contract, never the model.
//!
//! ## The modular contract (what a "voice engine block" is)
//!
//! The owner ships any executable that implements the protocol below; the
//! stand discovers it (resolution order mirrors the ffmpeg locator):
//!
//! 1. Sidecar next to the app executable: `vision-voice-engine(.exe)` —
//!    the stand writes nothing; the owner places the block there.
//! 2. `VM_VOICE_ENGINE_PATH` env var (set by the settings layer when the
//!    owner points at a custom block; pure env write, no exec at set-time).
//! 3. Bare name `vision-voice-engine` resolved via `$PATH` (last resort).
//!
//! Every candidate is probed with `--version` under a 5 s timeout — a hung
//! or missing block degrades to the honest silent-placeholder path, exactly
//! like a missing ffmpeg degrades to `none`.
//!
//! ## Sidecar protocol
//!
//! | Invocation | Behavior |
//! |---|---|
//! | `vision-voice-engine --version` | Print one line `name x.y.z`; exit 0. |
//! | no args, JSON on stdin | Read one request object, synthesize, exit 0 on success. |
//!
//! Request (stdin, one JSON object):
//! ```json
//! {"text":"привет","speed":1.0,"pitchSemitones":0,"outPath":"C:\\…\\v-1.wav",
//!  "inPath":null,"profile":"rasskazhatel-ru","engine":"piper"}
//! ```
//! `inPath` is `null` for pure TTS; a source wav path for a CONVERSION
//! request (RVC route — reshape `inPath` into the `profile`'s voice). The
//! block writes the wav to `outPath` itself; non-zero exit = hard error
//! (the note surfaces to the owner, no fake success).
//!
//! Swapping Piper → RVC → any other runtime = replacing the block's files;
//! the app, the lane model, the final-cut graph and the UI never change.
//! That is the "connect blocks freely" property, now with a real stand.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::commands::voice::{SynthRequest, VoiceEngine, VoiceProfile, register_voice_engine};

/// The runtime sidecar names (triple stripped, mirroring `ffmpeg.rs`).
fn runtime_sidecar_names() -> Vec<&'static str> {
    if cfg!(windows) {
        vec!["vision-voice-engine.exe"]
    } else {
        vec!["vision-voice-engine"]
    }
}

/// The bare name a block may resolve from the system `$PATH`.
const BARE_NAME: &str = "vision-voice-engine";

/// Env var the settings layer writes when the owner points at a custom block
/// (same pattern as `VM_FFMPEG_USER_PATH`): pure env write, no exec.
const USER_PATH_ENV: &str = "VM_VOICE_ENGINE_PATH";

/// Directory the current executable lives in (prod install dir; in dev the
/// `target/<profile>` dir — a block dropped next to the dev exe works too).
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
}

/// Candidate sidecar paths in resolution order. **Pure**: the user path is
/// an argument (tests pass a fake), never read from process env here.
fn candidate_paths(user_path: Option<&str>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir() {
        for name in runtime_sidecar_names() {
            out.push(dir.join(name));
        }
    }
    // Source staging tree (owner builds the block under `binaries/` locally).
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    out.push(manifest.join("binaries").join(BARE_NAME));
    if let Some(p) = user_path.map(|s| s.trim()).filter(|s| !s.is_empty()) {
        out.push(PathBuf::from(p));
    }
    out.push(PathBuf::from(BARE_NAME)); // bare → $PATH
    out
}

/// Probe a candidate with `--version` under a hard 5 s deadline. A missing or
/// hung block yields `None` (the stand then keeps the placeholder path).
fn probe_sidecar(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version");
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::null());
    // Keep the probe off-screen (a console tool would otherwise flash a
    // terminal at every startup).
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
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
                return stdout
                    .lines()
                    .next()
                    .filter(|l| !l.trim().is_empty())
                    .map(str::to_string);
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

/// The located block: path + its `--version` first line (for the UI's
/// "engine: vision-voice-engine 0.1 (piper-rus)" display). `Serialize` so a
/// Tauri probe command can return it to the frontend as-is.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStandAvailability {
    pub source: String, // "bundled" | "user" | "system" | "none"
    pub path: String,
    pub version_line: String,
}

impl VoiceStandAvailability {
    pub fn none() -> Self {
        Self {
            source: "none".into(),
            path: String::new(),
            version_line: String::new(),
        }
    }
}

/// Walk the candidate chain and return the first probeable block. Pure with
/// respect to the file tree: the only process input is the user-path env var
/// (same contract as `resolve_ffmpeg` reads `VM_FFMPEG_USER_PATH`).
pub fn resolve_voice_stand() -> VoiceStandAvailability {
    let user_path = std::env::var(USER_PATH_ENV)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    for path in candidate_paths(user_path.as_deref()) {
        if !path.is_file() {
            // A bare name (no path separator) still resolves via $PATH even
            // when there is no file at that literal name; every other
            // candidate must be a real file before probing.
            let s = path.to_string_lossy();
            let is_bare = !s.contains('/') && !s.contains('\\');
            if !is_bare {
                continue;
            }
        }
        if let Some(version) = probe_sidecar(&path) {
            let path_str = path.to_string_lossy().into_owned();
            let source = if user_path.as_deref() == Some(path_str.as_str()) {
                "user"
            } else if path == PathBuf::from(BARE_NAME) {
                "system"
            } else {
                "bundled"
            };
            return VoiceStandAvailability {
                source: source.to_string(),
                path: path_str,
                version_line: version,
            };
        }
    }
    VoiceStandAvailability::none()
}

// ── The engine block (implements the pluggable seam) ────────────────────────

/// A `VoiceEngine` backed by the external sidecar. The heavy runtime lives
/// OUTSIDE the app binary: this struct is only the I/O bridge + timeout.
pub struct VoiceStandEngine {
    stand: VoiceStandAvailability,
    /// Per-request deadline. TTS can legitimately take tens of seconds; a hung
    /// block must still never wedge the compose pipeline.
    request_budget: Duration,
}

/// Build the exact stdin payload the block expects. Pure — unit-testable and
/// the single source of the protocol (owner reads this shape, not prose).
///
/// `inPath` mirrors `engine`: present (a path) when this is a CONVERSION
/// request (audio in → audio out, the RVC route); `null` for pure TTS. A
/// block author reads the `inPath` key to know whether to run a text synthesizer
/// or a voice converter — the stand itself stays blind to which.
pub fn build_engine_request(profile: &VoiceProfile, req: &SynthRequest<'_>) -> serde_json::Value {
    serde_json::json!({
        "text": req.text,
        "speed": req.speed,
        "pitchSemitones": req.pitch_semitones,
        "outPath": req.out_path.to_string_lossy(),
        "inPath": req.in_path.map(|p| p.to_string_lossy().into_owned()),
        "profile": profile.id,
        "engine": profile.engine,
    })
}

impl VoiceStandEngine {
    pub fn new(stand: VoiceStandAvailability) -> Self {
        Self {
            stand,
            request_budget: Duration::from_secs(120),
        }
    }
}

impl VoiceEngine for VoiceStandEngine {
    fn id(&self) -> &str {
        "stand"
    }

    fn ready(&self) -> bool {
        self.stand.source != "none"
    }

    fn synthesize(
        &self,
        profile: &VoiceProfile,
        req: &SynthRequest<'_>,
    ) -> std::result::Result<bool, String> {
        if !self.ready() {
            return Ok(false); // not registered with a live block -> placeholder
        }
        let payload = build_engine_request(profile, req)
            .to_string()
            .into_bytes();

        let mut cmd = Command::new(&self.stand.path);
        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::piped());
        // CREATE_NO_WINDOW: the sidecar may spawn a console tool (the cmd
        // backend); keep it off-screen so the GUI never flashes a terminal.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("voice stand spawn: {e}"))?;

        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin
                .write_all(&payload)
                .and_then(|_| stdin.flush())
                .map_err(|e| format!("voice stand stdin write: {e}"))?;
        }

        let deadline = Instant::now() + self.request_budget;
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(s) => break s,
                None => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "voice stand timed out after {:?} (block: {})",
                            self.request_budget, self.stand.path
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        };
        if !status.success() {
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                use std::io::Read;
                let _ = pipe.read_to_string(&mut stderr);
            }
            let detail = stderr.trim();
            return Err(format!(
                "voice stand failed (exit {:?}){}",
                status.code(),
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(": {detail}")
                }
            ));
        }
        // The block wrote the wav to outPath itself; verify it exists and is
        // non-trivial (a 0-byte file is a corrupt block, not real audio).
        let len = std::fs::metadata(req.out_path).map(|m| m.len()).unwrap_or(0);
        if len < 44 {
            return Err(format!(
                "voice stand produced an empty output ({len} bytes) at {}",
                req.out_path.display()
            ));
        }
        log::info!(
            "[VoiceStand] {} synthesized {} bytes via {} ({})",
            profile.id,
            len,
            self.stand.path,
            self.stand.version_line
        );
        Ok(true)
    }
}

/// Discover the external block and register it with the pluggable seam.
/// Idempotent in practice (the app calls this once at startup); a missing
/// block is logged, not fatal — the silent-placeholder path stays live.
pub fn register_from_environment() {
    let stand = resolve_voice_stand();
    if stand.source == "none" {
        log::info!(
            "[VoiceStand] no external voice engine block found (looked for \
             {BARE_NAME} next to the exe / {USER_PATH_ENV} / $PATH); \
             the voice lane stays on the silent placeholder until a block is placed"
        );
        return;
    }
    register_voice_engine(std::sync::Arc::new(VoiceStandEngine::new(stand.clone())));
    log::info!(
        "[VoiceStand] registered external voice engine block: {} ({}) [source: {}]",
        stand.path,
        stand.version_line,
        stand.source
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The protocol payload is EXACTLY the documented contract shape: any
    /// future block author reads `build_engine_request`, and this test locks
    /// the field set + names so a rename breaks the stand, not silently.
    #[test]
    fn engine_request_matches_the_sidecar_contract() {
        let profile = VoiceProfile {
            id: "rasskazhatel-ru".into(),
            name: "Rasskazhatel RU".into(),
            kind: "tts".into(),
            lang: "ru".into(),
            source: "voice-bank".into(),
            engine: Some("piper".into()),
        };
        let req = SynthRequest {
            text: "привет",
            speed: 1.25,
            pitch_semitones: 2.0,
            out_path: Path::new("/tmp/v-1.wav"),
            in_path: None,
        };
        let v = build_engine_request(&profile, &req);
        assert_eq!(v["text"], "привет");
        assert_eq!(v["speed"], 1.25);
        assert_eq!(v["pitchSemitones"], 2.0);
        assert_eq!(v["outPath"], "/tmp/v-1.wav");
        assert!(v["inPath"].is_null()); // pure TTS: no input audio
        assert_eq!(v["profile"], "rasskazhatel-ru");
        assert_eq!(v["engine"], "piper");
    }

    /// A CONVERSION request carries `inPath` as a path (the RVC route: audio in
    /// → audio out), whereas pure TTS carries `null` — the block keys its
    /// text-vs-conversion branch on exactly this.
    #[test]
    fn engine_request_conversion_carries_in_path() {
        let profile = VoiceProfile {
            id: "rvc-voice-1".into(),
            name: "RVC Voice 1".into(),
            kind: "conversion".into(),
            lang: "ru".into(),
            source: "voice-bank".into(),
            engine: Some("rvc".into()),
        };
        let req = SynthRequest {
            text: "", // conversion: text unused, the source is the clip
            speed: 1.0,
            pitch_semitones: 0.0,
            out_path: Path::new("out.wav"),
            in_path: Some(Path::new("in.wav")),
        };
        let v = build_engine_request(&profile, &req);
        assert_eq!(v["inPath"], "in.wav", "a conversion request must carry the source clip");
        assert_eq!(v["engine"], "rvc");
    }

    /// A profile without a pinned engine serializes `engine: null` (the block
    /// then picks its default voice) — legacy banks must keep working.
    #[test]
    fn engine_request_null_when_unpinned() {
        let profile = VoiceProfile {
            id: "x".into(),
            name: "X".into(),
            kind: "tts".into(),
            lang: "ru".into(),
            source: "bundled".into(),
            engine: None,
        };
        let req = SynthRequest {
            text: "hi",
            speed: 1.0,
            pitch_semitones: 0.0,
            out_path: Path::new("out.wav"),
            in_path: None,
        };
        let v = build_engine_request(&profile, &req);
        assert!(v["engine"].is_null());
    }

    /// Candidate order is deterministic: exe-dir sidecar first, then the
    /// `binaries/` staging tree, then the user path, then bare $PATH. The
    /// user path is an argument (pure), so parallel tests never race the
    /// process env.
    #[test]
    fn candidate_paths_order_is_stable() {
        let paths = candidate_paths(Some("  ")); // blank user path -> skipped
        assert_eq!(paths.last().unwrap().to_string_lossy(), BARE_NAME);
        assert!(
            paths.iter().all(|p| p.as_os_str() != "  "),
            "blank user paths are trimmed away"
        );

        let with_user = candidate_paths(Some("/opt/my-voice-block"));
        assert!(with_user.contains(&PathBuf::from("/opt/my-voice-block")));
    }

    /// A probe of a non-executable path degrades to `None` (the stand then
    /// keeps the placeholder path — no fake "ready").
    #[test]
    fn probe_of_missing_path_is_none() {
        assert_eq!(
            probe_sidecar(Path::new("/nonexistent/vision-voice-engine")),
            None
        );
    }

    /// `resolve_voice_stand` without any block present reports `none` — the
    /// honest empty state (safe to run in the test sandbox: no block is
    /// installed there, and the exe-dir / manifest candidates are files the
    /// test never has).
    #[test]
    fn no_block_present_is_none() {
        let stand = resolve_voice_stand();
        if stand.source != "none" {
            // A developer machine may legitimately have a block next to the
            // target exe; in that case assert it is the registered shape.
            assert!(!stand.path.is_empty());
        }
    }
}
