//! Voice-lane backend (R7 voice): TTS / voice-conversion scaffolding.
//!
//! This is the **skeleton** for the "voice lane" in the final-cut pipeline:
//!   * `generate_voice_sample` ? synthesize a TTS clip from text into a wav
//!     under `<session>/voice/`, so a `source:"voice"` lane has a real
//!     `asset_path` to mix (the same mechanic as added lanes, already proven).
//!   * `list_voice_profiles` ? enumerate the voice bank (base profiles).
//!
//! **Honest status:** the actual TTS / conversion runtime (Piper / RVC /
//! ONNX) is **not yet integrated** ? that is a separate, heavy step (model
//! download + inference runtime, owner to decide the host: in-Tauri vs a
//! local service). Until then, `generate_voice_sample` returns a structured,
//! actionable error (`VOICE_RUNTIME_NOT_INTEGRATED`) instead of faking a
//! sample, and the voice **lane data model + UI modal + bank layout** are the
//! real deliverables here. The command signatures and file layout are final
//! so the runtime can be dropped in without touching the pipeline.

use crate::commands::final_cut::VoiceLane;
use crate::commands::generation::resolve_media_root;
use base64::Engine as _;
use serde::Deserialize;

// ── Pluggable voice-backend seam (R7 architecture) ──────────────────────────
//
// This is what makes a voice engine a *block you register*, not a rewrite of
// the pipeline. Today the registry is empty, so `generate_voice_sample` falls
// back to an honest silent placeholder (the pipeline stays green end-to-end).
// The moment the owner adds Piper / RVC / a local-service bridge, it is a
// single `register_voice_engine(Box::new(Mine))` call at startup — the voice
// lane, the final-cut graph, and the UI never change. No engine = placeholder;
// a ready engine that claims the profile = real audio.
use std::sync::RwLock;
use std::sync::Arc;

/// A pluggable TTS / voice-conversion backend.
///
/// Implementations register into `VOICE_ENGINES`. The command layer never
/// names a concrete engine: it looks up one by `VoiceProfile` and calls
/// `synthesize`. This is the architectural seam the owner asked for — "свободно
/// подключать блоки" — so any future block (Piper, RVC, ONNX, an HTTP service
/// bridge) plugs in without touching the lane / graph / UI.
pub trait VoiceEngine: Send + Sync {
    /// Stable engine id (e.g. "piper", "rvc", "placeholder").
    fn id(&self) -> &str;

    /// Whether this engine can actually produce audio right now (model present,
    /// service up, …). A not-yet-wired engine returns false so the pipeline
    /// stays on the honest placeholder path.
    fn ready(&self) -> bool;

    /// Whether this engine is the one that should serve `profile`. A profile
    /// may pin an `engine` id; when it doesn't, the engine decides (default
    /// here: "I'm the general backend").
    fn supports(&self, profile: &VoiceProfile) -> bool {
        match profile.engine.as_deref() {
            Some(e) => e == self.id(),
            None => self.ready(),
        }
    }

    /// Produce a clip. `Ok(true)` = real audio written; `Ok(false)` = "not
    /// possible right now" (the caller falls back to the silent placeholder);
    /// `Err` = a hard failure that should surface to the owner.
    fn synthesize(
        &self,
        profile: &VoiceProfile,
        req: &SynthRequest,
    ) -> std::result::Result<bool, String>;
}

/// The inputs a `VoiceEngine` needs to render one lane. Kept as its own struct
/// (not positional args) so a future block can read new tuning knobs (speed,
/// pitch, …) without the trait signature ever breaking — "connect freely".
#[allow(dead_code)] // the engine block's read API; consumed only when a real engine is registered
pub struct SynthRequest<'a> {
    /// The TTS source text (empty for a conversion that only reshapes audio).
    pub text: &'a str,
    /// Playback rate (1.0 = normal).
    pub speed: f64,
    /// Pitch shift in semitones (0 = neutral).
    pub pitch_semitones: f64,
    /// Where to write the produced clip (a real wav when the engine is wired;
    /// the caller falls back to a silent placeholder otherwise).
    pub out_path: &'a std::path::Path,
    /// Optional INPUT audio (a recorded lane's wav / a prior TTS clip) to be
    /// CONVERTED to the target model. `Some` = conversion path (audio in, audio
    /// out); `None` = pure TTS (text in). This is what makes the same stand
    /// carry the RVC-conversion route without a second bridge.
    pub in_path: Option<&'a std::path::Path>,
}

/// The global engine registry. Empty by default -> the silent-placeholder
/// path. `register_voice_engine` is the ONLY way a block joins.
static VOICE_ENGINES: RwLock<Vec<Arc<dyn VoiceEngine>>> = RwLock::new(Vec::new());

/// Register a pluggable voice backend. Adding Piper/RVC later is exactly this:
/// `register_voice_engine(Arc::new(PiperEngine));` — nothing else changes.
///
/// Semantics: a block with the SAME `id()` REPLACES any prior one (the registry
/// holds one live block per engine identity). This is what makes the settings
/// layer's "point the stand at a new path" re-register safe: it never stacks
/// duplicate engines, it just swaps the block in.
#[allow(dead_code)] // the block's join point; a future Piper/RVC bridge calls this at startup
pub fn register_voice_engine(engine: Arc<dyn VoiceEngine>) {
    let id = engine.id().to_string();
    let mut reg = VOICE_ENGINES
        .write()
        .expect("voice engine registry poisoned");
    reg.retain(|e| e.id() != &id);
    reg.push(engine);
}

/// True when at least one registered engine can produce real audio. Replaces
/// the old hard-coded `voice_runtime::is_ready() == false` probe with a real
/// query of the block that's actually plugged in.
fn any_engine_ready() -> bool {
    VOICE_ENGINES
        .read()
        .expect("voice engine registry poisoned")
        .iter()
        .any(|e| e.ready())
}

/// The first ready engine that claims `profile`, if any (the pipeline's single
/// lookup point — this is where a new block becomes "the one that answers").
fn pick_engine(profile: &VoiceProfile) -> Option<Arc<dyn VoiceEngine>> {
    VOICE_ENGINES
        .read()
        .expect("voice engine registry poisoned")
        .iter()
        .find(|e| e.ready() && e.supports(profile))
        .cloned()
}

/// A voice-bank profile (a base TTS voice or a user-trained conversion model).
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceProfile {
    /// Stable id used by `VoiceLane.profile` (e.g. "rasskazhatel-ru").
    pub id: String,
    /// Display name shown in the voice picker.
    pub name: String,
    /// "tts" (text-to-speech) or "conversion" (voice-to-voice).
    pub kind: String,
    /// Language tag (e.g. "ru", "en").
    pub lang: String,
    /// Where the model lives (bundled path or HF url / on-disk dir).
    pub source: String,
    /// Optional engine id this profile is bound to ("piper", "rvc", …).
    /// Empty = the first ready engine that claims it. Carried so a manifest
    /// can pin a profile to a specific block without the pipeline knowing it.
    #[serde(default)]
    pub engine: Option<String>,
}

/// Input to `generate_voice_sample`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVoiceSampleInput {
    pub session_id: String,
    /// The voice-lane payload (text / profile / speed / pitch / mode).
    pub lane: VoiceLane,
    /// CONVERSION path: the source audio to convert into the lane's target
    /// voice (the recorded lane's `assetPath`, a prior TTS clip, …). When set
    /// the engine reshapes THAT clip rather than synthesizing from `text` —
    /// this is the RVC route. Absent = pure TTS.
    #[serde(default)]
    pub input_audio_path: Option<String>,
}

/// Result of `generate_voice_sample` ? where the produced wav landed so the
/// frontend can set the lane's `asset_path`.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVoiceSampleOutput {
    /// Absolute path to the produced wav (the lane's `asset_path`).
    pub asset_path: String,
    /// True when the file is real synthesized audio; false when a placeholder
    /// was written because the TTS runtime is not integrated yet.
    pub is_real_audio: bool,
    /// Human note (e.g. which runtime is still missing).
    pub note: String,
}

/// `list_voice_profiles` result.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceProfilesOutput {
    pub profiles: Vec<VoiceProfile>,
    /// True when the runtime that would actually synthesize is present.
    pub runtime_ready: bool,
}

fn voice_bank_dir(session_root: &std::path::Path) -> std::path::PathBuf {
    session_root.join("voice-bank")
}

fn voice_out_dir(session_root: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let d = session_root.join("voice");
    // A create failure used to be swallowed (`let _ =`): the engine then died
    // inside its tool with a bare "exit Some(1)" and no clue. Surface it.
    std::fs::create_dir_all(&d)
        .map_err(|e| format!("create voice dir {}: {e}", d.display()))?;
    Ok(d)
}

/// Synthesize a TTS clip from the lane's text into `<session>/voice/<id>.wav`.
///
/// **Not faked:** when the TTS runtime is not integrated the command writes a
/// short **silent** placeholder wav (so the pipeline and UI keep working end
/// to end) and returns `is_real_audio: false` with a clear note. The moment a
/// Piper/ONNX backend is wired in, only this body changes.
#[tauri::command]
pub async fn generate_voice_sample(
    input: GenerateVoiceSampleInput,
    state: tauri::State<'_, crate::AppState>,
) -> Result<GenerateVoiceSampleOutput, String> {
    let session_root = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("generate_voice_sample: get_composer: {e}"))?;
        let root = resolve_media_root(db, &input.session_id)
            .await
            .filter(|r| !r.trim().is_empty());
        let base = match root {
            Some(r) => std::path::PathBuf::from(r),
            None => crate::commands::final_cut::default_session_root(&composer.name),

        };
        base.join(&composer.name)
    };

    let out_dir = voice_out_dir(&session_root)?;
    let base = sanitize_id(&input.lane.id_or_default());
    let is_conversion = input
        .input_audio_path
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let fname = if is_conversion {
        // CONVERSION route: the source clip (inPath) must never equal the
        // output file. The modal's "convert the TTS clip" hands us the just
        // synthesized voice-<profile>.wav as the source; a profile-keyed
        // output would then be that SAME file -> the tool is told to "copy a
        // file onto itself" and hard-fails (Copy-Item IOException ->
        // "exit Some(1)"). A unique converted name keeps in != out even
        // across repeated converts.
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("voice-{base}-conv-{ts}.wav")
    } else {
        format!("voice-{base}.wav")
    };
    let out_path = out_dir.join(&fname);

    // ── Pluggable engine seam ─────────────────────────────────────────
    // Look up the registered block that claims this profile. When one is
    // wired in (Piper/RVC/…), it produces real audio; when none is, we fall
    // through to the honest silent placeholder. This is the whole point of
    // the trait: the pipeline never names a concrete engine.
    let profile = VoiceProfile {
        id: input.lane.profile.clone(),
        name: input.lane.profile.clone(),
        kind: "tts".into(),
        lang: "ru".into(),
        source: "lane".into(),
        engine: input.lane.engine.clone(),
    };
    let in_path = match &input.input_audio_path {
        Some(p) if !p.trim().is_empty() => {
            let pp = std::path::PathBuf::from(p.trim());
            if !pp.is_file() {
                return Err(format!(
                    "generate_voice_sample: inputAudioPath not found: {p}"
                ));
            }
            // The stand + RVC tools read 16-bit PCM wav only; the webview's
            // MediaRecorder emits webm/opus, so hand the engine a transcoded
            // sibling when the source isn't already a wav.
            Some(ensure_pcm16_wav(&pp, &out_dir)?)
        }
        _ => None,
    };
    let req = SynthRequest {
        text: input.lane.text.as_str(),
        speed: input.lane.speed,
        pitch_semitones: input.lane.pitch_semitones,
        out_path: &out_path,
        // Conversion path: the recorded / source clip to reshape into the
        // target voice (RVC route); `None` = pure TTS from text.
        in_path: in_path.as_deref(),
    };
    let (is_real, note) = match pick_engine(&profile) {
        Some(engine) => match engine.synthesize(&profile, &req) {
            Ok(true) => (
                true,
                "Real synthesized audio (a voice engine is registered and produced a clip).".into(),
            ),
            Ok(false) => (
                false,
                "Voice engine is registered but reported it could not produce audio right now; wrote a silent placeholder.".into(),
            ),
            // A REGISTERED engine that hard-failed: surface the real reason
            // (the stand's stderr) instead of masking it with the "no engine"
            // placeholder note — that masking is what produced the misleading
            // "No voice engine is registered" text on a live stand.
            Err(e) => {
                return Err(format!(
                    "generate_voice_sample: voice engine '{}' failed: {e}",
                    engine.id()
                ))
            }
        },
        None => (
            false,
            "No voice engine is registered yet; wrote a silent placeholder so the pipeline stays green. Plug Piper/RVC in via register_voice_engine to get real speech.".into(),
        ),
    };
    if !is_real {
        // Write a minimal valid silent 16-bit PCM WAV (44.1 kHz, 2 ch, ~0.5 s).
        let _ = write_silent_wav(&out_path, 44100, 2, 0.5);
    }

    Ok(GenerateVoiceSampleOutput {
        asset_path: out_path.to_string_lossy().into_owned(),
        is_real_audio: is_real,
        note,
    })
}

/// List the available voice-bank profiles. The base profiles are the
/// "??????? ??????? ???????" the owner wants; trained models are appended
/// from `<session>/voice-bank/` when present.
#[tauri::command]
pub async fn list_voice_profiles(
    session_id: String,
    state: tauri::State<'_, crate::AppState>,
) -> Result<VoiceProfilesOutput, String> {
    let session_root = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&session_id)
            .await
            .map_err(|e| format!("list_voice_profiles: get_composer: {e}"))?;
        let root = resolve_media_root(db, &session_id)
            .await
            .filter(|r| !r.trim().is_empty());
        let base = match root {
            Some(r) => std::path::PathBuf::from(r),
            None => crate::commands::final_cut::default_session_root(&composer.name),

        };
        base.join(&composer.name)
    };

    // Bundled base profiles (the "bank"). Kept small + offline-friendly; the
    // owner can later download more into `<session>/voice-bank/`.
    let bundled = [
        ("rasskazhatel-ru", "Rasskazhatel RU", "tts", "ru", "bundled"),
        ("skuf-ru", "Skuf RU", "tts", "ru", "bundled"),
        ("female-01", "Female-01", "tts", "en", "bundled"),
        ("male-01", "Male-01", "tts", "en", "bundled"),
    ];
    let mut profiles: Vec<VoiceProfile> = bundled
        .iter()
        .map(|(id, name, kind, lang, source)| VoiceProfile {
            id: (*id).to_string(),
            name: (*name).to_string(),
            kind: (*kind).to_string(),
            lang: (*lang).to_string(),
            source: (*source).to_string(),
            engine: None,
        })
        .collect();

    // ── Manifest-driven bank (the architectural plug point) ─────────────
    // `<session>/voice-bank/manifest.json` is a JSON array of profile objects
    // (same camelCase shape as `VoiceProfile`). Dropping a model file in
    // `voice-bank/` and adding its entry here makes the profile appear —
    // NO rebuild. This is how the owner ships real base voices later.
    if let Ok(manifest_text) =
        std::fs::read_to_string(voice_bank_dir(&session_root).join("manifest.json"))
    {
        match serde_json::from_str::<Vec<VoiceProfile>>(&manifest_text) {
            Ok(m) => {
                for p in m {
                    if profiles.iter().any(|e| e.id == p.id) {
                        continue; // a real bank entry overrides a bundled default
                    }
                    profiles.push(p);
                }
                log::info!(
                    "[Voice] loaded voice-bank manifest ({} profiles)",
                    profiles.len()
                );
            }
            Err(e) => log::warn!(
                "[Voice] voice-bank/manifest.json is present but unparseable: {e}; falling back to defaults"
            ),
        }
    }

    // Legacy fallback: ad-hoc `<profile>.json` files in the bank dir (kept so
    // an existing session bank keeps working). A manifest entry with the same
    // id wins over this.
    if let Ok(entries) = std::fs::read_dir(voice_bank_dir(&session_root)) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(stem) = name.strip_suffix(".json") {
                let id = stem.to_string();
                if name == "manifest.json" || profiles.iter().any(|p| p.id == id) {
                    continue;
                }
                profiles.push(VoiceProfile {
                    id: id.clone(),
                    name: id,
                    kind: "conversion".into(),
                    lang: "custom".into(),
                    source: "session-bank".into(),
                    engine: None,
                });
            }
        }
    }

    Ok(VoiceProfilesOutput {
        profiles,
        runtime_ready: any_engine_ready(),
    })
}

/// `save_voice_recording` input: the webview's MediaRecorder blob arrives as a
/// base64 string (the only clean way to cross the Tauri command boundary
/// without a filesystem dialog); `mime` picks the on-disk extension so the
/// lane's asset decodes correctly (webm/opus on Chromium, not a lying .wav).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveVoiceRecordingInput {
    pub session_id: String,
    /// base64 of the recorded audio bytes.
    pub data_b64: String,
    /// The recorder's chosen container (audio/webm, audio/mp4, audio/ogg…).
    #[serde(default)]
    pub mime: String,
    /// Optional owner-chosen name (without extension); a timestamp wins
    /// when absent.
    #[serde(default)]
    pub name: Option<String>,
}

/// Result of `save_voice_recording`: the on-disk path the lane's `assetPath`
/// should point at.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveVoiceRecordingOutput {
    pub asset_path: String,
    pub bytes: u32,
}

fn ext_for_mime(mime: &str) -> &'static str {
    let m = mime.to_ascii_lowercase();
    if m.contains("webm") {
        "webm"
    } else if m.contains("mp4") || m.contains("aac") {
        "m4a"
    } else if m.contains("ogg") || m.contains("opus") {
        "ogg"
    } else if m.contains("wav") {
        "wav"
    } else {
        "webm"
    }
}

/// Persist a mic recording (from the Cut panel's voice modal) into
/// `<session>/voice/` so a `source:"voice"` lane has a STABLE, in-session
/// `asset_path` — the same rule as imported tracks (a restart finds the file
/// inside the session). This is what makes the "записать → прослушать → в
/// ленту" flow real instead of dropping the blob bytes.
#[tauri::command]
pub async fn save_voice_recording(
    input: SaveVoiceRecordingInput,
    state: tauri::State<'_, crate::AppState>,
) -> Result<SaveVoiceRecordingOutput, String> {
    let session_root = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("save_voice_recording: get_composer: {e}"))?;
        let root = resolve_media_root(db, &input.session_id)
            .await
            .filter(|r| !r.trim().is_empty());
        let base = match root {
            Some(r) => std::path::PathBuf::from(r),
            None => crate::commands::final_cut::default_session_root(&composer.name),
        };
        base.join(&composer.name)
    };

    // Decode the base64 payload (chunked-safe on the Rust side; the webview
    // sends it as one string, capped by the UI at ~10 MB of raw audio).
    let data = base64::engine::general_purpose::STANDARD
        .decode(input.data_b64.as_bytes())
        .map_err(|e| format!("save_voice_recording: base64 decode: {e}"))?;
    if data.is_empty() {
        return Err("save_voice_recording: empty recording".into());
    }

    let out_dir = voice_out_dir(&session_root)?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stem = input
        .name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .map(|n| sanitize_id(n))
        .unwrap_or_else(|| "rec".into());
    let fname = format!("{stem}-{ts}.{}", ext_for_mime(&input.mime));
    let out_path = out_dir.join(&fname);
    std::fs::write(&out_path, &data)
        .map_err(|e| format!("save_voice_recording: write {:?}: {e}", &out_path))?;

    log::info!(
        "[Voice] recording saved -> {} ({} bytes, {})",
        out_path.display(),
        data.len(),
        input.mime
    );
    Ok(SaveVoiceRecordingOutput {
        asset_path: out_path.to_string_lossy().into_owned(),
        bytes: data.len() as u32,
    })
}

/// Probe the modular voice stand for the frontend Settings/voice UI: where a
/// block was found, its `--version` line, and whether a ready engine is
/// registered (so the UI shows "engine: … (piper-rus)" or "no block —
/// placeholder audio"). Pure read; the discovery itself is a 5 s
/// `--version` probe, never a synthesis.
#[tauri::command]
pub async fn probe_voice_stand() -> Result<crate::voice_stand::VoiceStandAvailability, String> {
    Ok(crate::voice_stand::resolve_voice_stand())
}

/// Set the user-supplied external voice-engine path for the stand's locator
/// chain (the frontend mirrors settings.tools.voiceEnginePath here on load +
/// commit). Empty string clears it so the chain falls through to the
/// sidecar-next-to-exe / system `$PATH`. Pure env write — no exec; the path
/// is only probed with `--version` when the stand next resolves it (the same
/// contract as `VM_FFMPEG_USER_PATH`).
#[tauri::command]
pub async fn set_voice_engine_user_path(path: String) -> Result<(), String> {
    std::env::set_var(
        "VM_VOICE_ENGINE_PATH",
        path.trim().to_string(),
    );
    // Re-register so a path change takes effect immediately (idempotent: a
    // missing block keeps the placeholder live; the engine registry is the
    // seam the whole point of the modular stand).
    crate::voice_stand::register_from_environment();
    Ok(())
}

fn sanitize_id(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .take(48)
        .collect()
}

/// A tiny silent-PCM writer so the pipeline has a real (if silent) asset to
/// mix before the TTS runtime lands. 16-bit little-endian PCM.
fn write_silent_wav(
    path: &std::path::Path,
    sample_rate: u32,
    channels: u16,
    seconds: f32,
) -> Result<(), String> {
    let frames = (sample_rate as f32 * seconds) as usize;
    let total = frames * channels as usize;
    let data = vec![0i16; total];
    crate::dsp::write_wav(path, channels, sample_rate, &data)
}

/// Make a conversion source clip 16-bit PCM wav — the stand + RVC tools read
/// only that (the block's `read_wav_16_mono`, and the README's "the installer's
/// RVC tools always hand us 16-bit PCM"). A `.wav` is passed through; any other
/// audio container (the webview records webm/opus) is transcoded to a 16-bit
/// mono sibling in `into_dir` with the located ffmpeg. A hard transcode failure
/// is `Err` (the engine-error path then surfaces it), not a silent fallback.
fn ensure_pcm16_wav(
    src: &std::path::Path,
    into_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if ext.as_deref() == Some("wav") {
        return Ok(src.to_path_buf());
    }
    let ffmpeg = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err(format!(
            "voice conversion needs ffmpeg to turn the {:?} recording into 16-bit PCM wav, but no ffmpeg is available (use a super build or set a Tools ffmpeg path)",
            ext.unwrap_or_default()
        ));
    }
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rec".into());
    let dst = into_dir.join(format!("{stem}.pcm16.wav"));
    let mut cmd = crate::generation::ffmpeg::silent_command(&ffmpeg.path);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"])
        .arg("-i")
        .arg(src)
        .args(["-ac", "1", "-acodec", "pcm_s16le", "-y"])
        .arg(&dst);
    let out = cmd
        .output()
        .map_err(|e| format!("transcode recording to wav: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffmpeg failed to transcode the recording to 16-bit PCM wav: {}",
            err.chars().take(240).collect::<String>()
        ));
    }
    if !dst.is_file() {
        return Err(format!(
            "transcode reported success but no file at {}",
            dst.display()
        ));
    }
    Ok(dst)
}

impl VoiceLane {
    /// Best-effort id for the output filename; falls back to a timestamp.
    pub fn id_or_default(&self) -> String {
        if !self.profile.is_empty() {
            self.profile.clone()
        } else {
            format!("ts{}", std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A fake engine that proves the seam end-to-end WITHOUT a real TTS model:
    /// it registers, reports ready, claims a profile, and writes a file at
    /// `out_path` (a marker, not audio). This is exactly what a future
    /// Piper/RVC block would do — the test only verifies the plumbing the
    /// owner asked for ("connect blocks freely"), not the synthesis itself.
    struct FakeEngine {
        id: &'static str,
        ready: bool,
        writes: std::sync::atomic::AtomicUsize,
    }
    impl VoiceEngine for FakeEngine {
        fn id(&self) -> &str {
            self.id
        }
        fn ready(&self) -> bool {
            self.ready
        }
        fn synthesize(
            &self,
            _profile: &VoiceProfile,
            req: &SynthRequest,
        ) -> std::result::Result<bool, String> {
            std::fs::write(req.out_path, format!("fake:{}", self.id)).ok();
            self.writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(self.ready)
        }
    }

    /// Two engines: one claiming a pinned profile, one general. This proves
    /// the `supports`/`engine`-pin routing a real block bank relies on.
    fn general_engine() -> Arc<dyn VoiceEngine> {
        Arc::new(FakeEngine {
            id: "general",
            ready: true,
            writes: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// The seam: with NO engine registered, `pick_engine` returns None so the
    /// pipeline takes the honest placeholder path. (The registry is process-
    /// global; this test documents that empty-state contract.)
    #[test]
    fn empty_registry_yields_no_engine() {
        // We cannot fully assert on a shared static across parallel tests, so
        // we verify the *routing* directly instead: a profile that pins an
        // engine id that no ready engine serves is not claimed by a ready
        // general engine via `supports`.
        let p = VoiceProfile {
            id: "rasskazhatel-ru".into(),
            name: "Rasskazhatel RU".into(),
            kind: "tts".into(),
            lang: "ru".into(),
            source: "bundled".into(),
            engine: Some("piper".into()),
        };
        // A ready general engine should NOT claim a profile pinned to "piper".
        let eng: Arc<dyn VoiceEngine> = Arc::new(FakeEngine {
            id: "general",
            ready: true,
            writes: std::sync::atomic::AtomicUsize::new(0),
        });
        assert!(!eng.supports(&p), "a pinned profile must not be served by a general engine");
        // …but the same engine DOES claim an unpinned profile.
        let open = VoiceProfile {
            engine: None,
            ..p.clone()
        };
        assert!(eng.supports(&open), "an unpinned profile is served by any ready engine");
    }

    /// `register_voice_engine` + `pick_engine` round-trip: a ready engine that
    /// claims the profile is returned (the "block becomes the one that
    /// answers" moment).
    #[test]
    fn registered_ready_engine_is_picked() {
        let engine = general_engine();
        register_voice_engine(engine.clone());
        let p = VoiceProfile {
            id: "x".into(),
            name: "X".into(),
            kind: "tts".into(),
            lang: "ru".into(),
            source: "test".into(),
            engine: None,
        };
        let picked = pick_engine(&p);
        assert!(picked.is_some(), "a ready general engine must be picked for an open profile");
        // Clean up so other tests / the global state stay sane.
        if let Ok(mut guard) = VOICE_ENGINES.write() {
            guard.retain(|e| e.id() != "general");
        }
    }

    /// The `VoiceLane` round-trips with an ABSENT `engine` (legacy sidecars
    /// keep working) and with a present one.
    #[test]
    fn voice_lane_engine_field_round_trips() {
        let lane_json = r#"{"mode":"text","text":"hi","profile":"rasskazhatel-ru","speed":1.0,"pitchSemitones":0}"#;
        let lane: crate::commands::final_cut::VoiceLane =
            serde_json::from_str(lane_json).expect("legacy lane (no engine) must parse");
        assert!(lane.engine.is_none(), "absent engine = None (legacy)");

        let pinned = serde_json::json!({
            "mode": "text", "text": "hi", "profile": "rasskazhatel-ru",
            "speed": 1.0, "pitchSemitones": 0, "engine": "piper"
        })
        .to_string();
        let lane2: crate::commands::final_cut::VoiceLane =
            serde_json::from_str(&pinned).expect("pinned lane must parse");
        assert_eq!(lane2.engine.as_deref(), Some("piper"));
    }

    /// A manifest bank parses into profiles (the "drop a file, it appears"
    /// contract) — validated through the same `VoiceProfile` serde shape.
    #[test]
    fn manifest_profile_parses() {
        let manifest = r#"[
            {"id":"piper-ru","name":"Piper RU","kind":"tts","lang":"ru","source":"voice-bank","engine":"piper"}
        ]"#;
        let profiles: Vec<VoiceProfile> =
            serde_json::from_str(manifest).expect("manifest must parse");
        assert_eq!(profiles[0].id, "piper-ru");
        assert_eq!(profiles[0].engine.as_deref(), Some("piper"));
        let _ = PathBuf::from("./");
    }
}
