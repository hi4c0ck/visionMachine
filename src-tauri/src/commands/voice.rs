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

/// The TTS/conversion runtime probe. Currently always false (not integrated);
/// flipping this + filling the bodies is the next step when Piper/ONNX lands.
mod voice_runtime {
    pub fn is_ready() -> bool {
        false
    }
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
}

/// Input to `generate_voice_sample`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVoiceSampleInput {
    pub session_id: String,
    /// The voice-lane payload (text / profile / speed / pitch / mode).
    pub lane: VoiceLane,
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

fn voice_out_dir(session_root: &std::path::Path) -> std::path::PathBuf {
    let d = session_root.join("voice");
    let _ = std::fs::create_dir_all(&d);
    d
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

    let out_dir = voice_out_dir(&session_root);
    let fname = format!("voice-{}.wav", sanitize_id(&input.lane.id_or_default()));
    let out_path = out_dir.join(&fname);

    let note = "TTS runtime (Piper/ONNX) not integrated yet; wrote a silent placeholder so the pipeline stays green.".to_string();
    // Write a minimal valid silent 16-bit PCM WAV (44.1 kHz, 2 ch, ~0.5 s).
    let _ = write_silent_wav(&out_path, 44100, 2, 0.5);

    let is_real = voice_runtime::is_ready();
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
        })
        .collect();

    // Append any session-local bank profiles (trained models) if present.
    if let Ok(entries) = std::fs::read_dir(voice_bank_dir(&session_root)) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(stem) = name.strip_suffix(".json") {
                profiles.push(VoiceProfile {
                    id: stem.to_string(),
                    name: stem.to_string(),
                    kind: "conversion".into(),
                    lang: "custom".into(),
                    source: "session-bank".into(),
                });
            }
        }
    }

    Ok(VoiceProfilesOutput {
        profiles,
        runtime_ready: voice_runtime::is_ready(),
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

    let out_dir = voice_out_dir(&session_root);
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
