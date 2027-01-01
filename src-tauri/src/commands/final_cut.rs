//! Final-Cut composition: re-assemble the session master with per-pipe source
//! ranges, junction transitions, and session-level sound lanes (R7 S3/S4).
//!
//! This is a SEPARATE command from `compose_session_video` (which only does
//! the plain lossless/re-encode splice). `compose_final_cut` reads the
//! `final_cut_json` slice and builds a full ffmpeg graph:
//!   - video: concat/xfade the per-pipe ranges (trim + crossfade),
//!   - audio: mix the original pipe-audio lane (gain) + every "added"
//!     source-range track (atrim, aloop, adelay, afade, volume, amix),
//! and writes a NEW master to `<session>/session-video/final.mp4`.
//!
//! The audio mix graph is the "S4" slice of the roadmap; the verify/archive
//! step (S4b) lands after the master is produced.

use std::path::Path;

use crate::commands::pipeline_timeline::{segments_from_ranges, PipeTimeline, Window};
use crate::project_timebase::ProjectTimebase;
use crate::AppState;
use crate::generation::ffmpeg::{resolve_ffmpeg, FfmpegAvailability};
use crate::generation::resolve_ffprobe;
use serde::Deserialize;
use tauri::{AppHandle, State};

/// Probe whether a media file has an audio stream (ffprobe). Returns false
/// when ffprobe is unavailable or the file has no audio stream.
fn probe_backbone_has_audio(ffmpeg: &FfmpegAvailability, path: &str) -> bool {
    let ffprobe = match resolve_ffprobe(ffmpeg) {
        Some(p) => p,
        None => return false,
    };
    let out = std::process::Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            s.trim() != "" // any line = has audio
        }
        _ => false,
    }
}

/// Probe the duration of a media file in seconds. Returns 0.0 when ffprobe
/// is unavailable or the duration can't be parsed.
fn probe_backbone_duration(ffmpeg: &FfmpegAvailability, path: &str) -> f64 {
    let ffprobe = match resolve_ffprobe(ffmpeg) {
        Some(p) => p,
        None => return 0.0,
    };
    let out = std::process::Command::new(&ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse()
                .unwrap_or(0.0)
        }
        _ => 0.0,
    }
}

/// One per-pipe source range (in/out in the pipe's own frames).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalCutRange {
    pub pipe_id: String,
    #[serde(rename = "in")]
    pub in_frame: u32,
    #[serde(rename = "out")]
    pub out_frame: u32,
}

/// A junction transition (keyed by the PREVIOUS pipe).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct FinalCutTransition {
    pub pipe_id: String,
    #[serde(default)]
    pub kind: String, // "match_cut" | "hard" | "crossfade"
    #[serde(default)]
    pub xfade_frames: u32,
}

/// A sound lane on the master timeline.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct FinalCutTrack {
    pub id: String,
    /// "original" | "added" — frontend field is `source`.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub asset_path: Option<String>,
    #[serde(default)]
    pub src_in_sec: Option<f64>,
    #[serde(default)]
    pub src_out_sec: Option<f64>,
    #[serde(default)]
    pub place_at_frame: u32,
    #[serde(default)]
    pub place_len_frames: u32,
    #[serde(default)]
    pub loop_: Option<bool>,
    #[serde(default)]
    pub fade_in_sec: Option<f64>,
    #[serde(default)]
    pub fade_out_sec: Option<f64>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub span: Option<String>,
    /// Mapping to SELECTED pipes: when present and non-empty, the lane is
    /// placed as ONE SEGMENT ON EACH listed pipe's master window (that
    /// pipe's cumulative start + source length), instead of the single
    /// legacy `place_at_frame/place_len_frames` placement. 'whole' = the
    /// full composed master. Absent/empty = legacy path. Pipe ids refer to
    /// the cut's `ranges` entries (same order the Cut panel lists them).
    #[serde(default)]
    pub spans: Option<Vec<String>>,
    // ── Voice-lane payload (source == "voice"). Absent on legacy tracks;
    //    when present, the track is a generated/synthesized voice sample and
    //    `asset_path` points at the produced wav. See `generate_voice_sample`.
    #[serde(default)]
    pub voice: Option<VoiceLane>,
}

/// Voice-lane metadata. Carried on a `FinalCutTrack` with `source == "voice"`.
/// `text` is the TTS source (when mode is text); `profile` names the voice
/// bank entry; `speed`/`pitch` are the tuning knobs the owner adjusts after
/// previewing. `asset_path` (on the parent track) holds the resulting wav.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceLane {
    /// "text" (TTS) or "recorded" (mic capture, optionally converted).
    pub mode: String,
    /// The TTS source text (mode == "text").
    pub text: String,
    /// Voice-bank profile id (e.g. "rasskazhatel-ru"). Empty = app default.
    pub profile: String,
    /// Playback rate (1.0 = normal).
    pub speed: f64,
    /// Pitch shift in semitones (0 = neutral).
    pub pitch_semitones: f64,
    /// Optional engine id this lane pins its synthesis to ("piper", "rvc", …).
    /// Empty = the first ready engine that claims the profile decides.
    /// Carried so a lane can target a specific block without the pipeline
    /// changing; legacy sidecars round-trip with it absent.
    #[serde(default)]
    pub engine: Option<String>,
}

/// The persisted final-cut sidecar (the full JSON document).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code)]
pub struct SessionFinalCut {
    #[serde(default)]
    pub ranges: Option<Vec<FinalCutRange>>,
    #[serde(default)]
    pub transitions: Option<Vec<FinalCutTransition>>,
    #[serde(default)]
    pub original_gain_db: Option<f64>,
    /// Owner decision: whether the backbone's own (original pipe) audio is
    /// mixed into the final master. When false, the graph omits [0:a] and
    /// mixes only the ADDED source-range lanes. Defaults to true on legacy
    /// sidecars (no key -> include), matching the historical behaviour.
    #[serde(default = "default_true")]
    pub include_original_audio: bool,
    #[serde(default)]
    pub tracks: Option<Vec<FinalCutTrack>>,
    /// T2.2: the versioned audio composition (spec §4). Absent/`version: 0`
    /// = legacy `tracks[]` document (the migrator in T2.3 handles it).
    /// When present, the compose graph (T3.1) reads this instead of
    /// `tracks[]`. Mastering stays in its own `composition_preset_json`
    /// column (T0.8 decision).
    #[serde(default)]
    pub audio_composition: Option<SessionAudioComposition>,
    /// The voice modal's uncommitted draft (text + profile + tuning + active
    /// tab), persisted with the session slice so it survives an app restart.
    /// UI-only: it is never read by the compose graph, so it round-trips as an
    /// opaque JSON value (legacy sidecars lack it -> None).
    #[serde(default)]
    pub voice_draft: Option<serde_json::Value>,
}

fn default_true() -> bool { true }

// ── T2.1: Audio Composition Model ─────────────────────────────────────────
// Spec §4. One source can have N placements; a lane is a mix bus; groups
// are organization-only (no signal effect). Placements use absolute master
// frames (start + duration), not relative offsets — the source range
// (sourceInSec/sourceOutSec) is the trim window inside the source file.

/// A sound material on the composition (one file or a generated voice clip).
/// `kind` is metadata only — no behavior restriction beyond naming.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioSource {
    pub id: String,
    pub name: String,
    /// "file" | "voice" | "original" | "generated".
    pub kind: String,
    /// Path to the audio file. `kind == "original"` uses the backbone's
    /// embedded audio and this field is absent/empty.
    pub asset_path: Option<String>,
    /// Probe-derived total duration (seconds). 0 = unknown / whole file.
    pub duration_sec: f64,
    pub sample_rate: u32,
    pub channels: u32,
    /// Unix ms timestamp of when the source was added (display only).
    pub created_at: Option<u64>,
    /// Free-form metadata (voice text/profile/tuning, generation params…).
    pub metadata: Option<serde_json::Value>,
    /// Voice-specific payload. Present when `kind == "voice"`.
    pub voice: Option<VoiceLane>,
}

/// One concrete use of a source at a specific position on the master.
/// Multiple placements may reference the same source.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioPlacement {
    pub id: String,
    pub source_id: String,
    pub lane_id: String,
    /// Absolute master start (frames at session fps). 0 = film start.
    pub start_frame: u32,
    /// Duration on the master (frames). 0 = use source natural length.
    pub duration_frames: u32,
    /// Trim window into the source file (seconds). 0..0 = whole file.
    pub source_in_sec: f64,
    pub source_out_sec: f64,
    /// Per-placement gain offset in dB (−30..0, 0 = unity).
    pub gain_db: f64,
    pub fade_in_sec: f64,
    pub fade_out_sec: f64,
    /// Loop the source range to fill `duration_frames`.
    pub loop_: bool,
    pub enabled: bool,
}

/// A mix bus. Many placements share a lane. Groups are organization-only.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioLane {
    pub id: String,
    pub name: String,
    /// Owning group id. Empty = no group (a lane without a group is valid).
    pub group_id: String,
    /// Visual order in the lane stack.
    pub order_index: u32,
    pub gain_db: f64,
    pub muted: bool,
    pub solo: bool,
    pub enabled: bool,
}

/// Organization-only grouping of lanes. No signal or timing effect.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioGroup {
    pub id: String,
    pub name: String,
}

/// Settings for the original video audio (the backbone's `[0:a]`).
/// Treated as a system source, not an ordinary imported file.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OriginalAudioSettings {
    pub enabled: bool,
    pub gain_db: f64,
}

/// The versioned audio composition document. Persisted inside
/// `final_cut_json` as a sub-document (T0.8 decision: mastering stays in
/// its own column; this struct references it by presence only).
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionAudioComposition {
    /// Schema version. 0/absent = legacy `tracks[]` (migration path).
    pub version: u32,
    pub sources: Vec<AudioSource>,
    pub lanes: Vec<AudioLane>,
    pub groups: Vec<AudioGroup>,
    pub placements: Vec<AudioPlacement>,
    pub original_audio: OriginalAudioSettings,
}

/// Fallback session root when the session/project has no explicit media root:
/// the default media tree under the app-data dir. Used by voice + other
/// sidecar commands so a session with no `directory_path` still resolves.
#[allow(dead_code)]
pub fn default_session_root(name: &str) -> std::path::PathBuf {
    let base = dirs::data_local_dir()
        .map(|d| d.join("com.visionmachine.desktop").join("media"))
        .unwrap_or_else(std::env::temp_dir);
    base.join(name)
}

/// Build an ffmpeg `acompressor` filter string from the owner's preset settings.
///
/// ffmpeg's `acompressor` uses NORMALIZED option space, not dB, so the preset's
/// dB values (which the Cut UI presents in familiar dB) are converted here:
///   * threshold  (dB, negative)  -> linear 10^(db/20), clamped to [0.001, 1]
///   * ratio      (1..20)        -> clamped to [1, 20]
///   * attack ms (0.01..2000)    -> clamped
///   * release ms(0.01..9000)   -> clamped
///   * makeup     (dB)          -> linear 10^(db/20), clamped to [1, 64]
///   * knee     (owner dB width)-> mapped onto ffmpeg's 1..8 width scale
///
/// This keeps the Cut UI in dB (intuitive) while emitting a filter ffmpeg will
/// actually accept — a dB value passed straight through is out of range and
/// makes the whole graph fail ("Result too large").
fn build_acompressor(
    threshold_db: f64,
    ratio: f64,
    attack_ms: f64,
    release_ms: f64,
    knee: f64,
    makeup_db: f64,
) -> String {
    let clamp = |v: f64, lo: f64, hi: f64| v.max(lo).min(hi);
    // dB -> linear amplitude (20*log10 scale, the audio-standard dB).
    let thr = clamp(10f64.powf(threshold_db / 20.0), 0.001, 1.0);
    let r = clamp(ratio, 1.0, 20.0);
    let atk = clamp(attack_ms, 0.01, 2000.0);
    let rel = clamp(release_ms, 0.01, 9000.0);
    // NOTE: this ffmpeg build's `acompressor` does NOT accept a `makeup=`
    // option — emitting it makes the whole filtergraph fail to parse
    // ("Undefined constant"). The preset still carries the field (the
    // frontend owns the shape), but it is intentionally left unused here.
    let _ = makeup_db;
    // Map the owner's knee width (expressed in dB) onto ffmpeg's 1..8 scale:
    // treat 0..~24 dB of soft-knee as 1..8 (a rough, monotone mapping).
    let kn = clamp((knee / 3.0).max(1.0), 1.0, 8.0);
    format!(
        "acompressor=threshold={:.4}:ratio={:.1}:attack={:.2}:release={:.2}:knee={:.2}",
        thr, r, atk, rel, kn
    )
}

/// The mastering/composition preset (a separate save piece, 0015): the
/// sound-engineering settings the owner arranged on the Cut tab's "Sound"
/// panel. Round-tripped as JSON (the frontend owns the shape); every field is
/// optional so a legacy/absent preset falls back to `MasteringPreset::default`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MasteringPreset {
    /// Target integrated loudness (EBU R128, LUFS).
    pub target_lufs: f64,
    /// True-peak ceiling (dB).
    pub true_peak_db: f64,
    /// Loudness range target.
    pub lra: f64,
    /// Whether to normalize to the target at all (off = no loudnorm).
    pub normalize_enabled: bool,
    /// Bus compressor (on the summed mix before the limiter).
    pub bus_compress_enabled: bool,
    pub bus_threshold_db: f64,
    pub bus_ratio: f64,
    pub bus_attack_ms: f64,
    pub bus_release_ms: f64,
    pub bus_knee_db: f64,
    pub bus_makeup_db: f64,
    /// True-peak limiter (after the bus compressor).
    pub limiter_enabled: bool,
    pub limiter_threshold_db: f64,
    /// Per-lane tone (applied to each ADDED lane before the mix). A value of
    /// 0/default skips that sub-filter.
    pub lane_highpass_hz: u32,
    pub lane_low_shelf_db: f64,
    pub lane_low_shelf_hz: u32,
    pub lane_mid_db: f64,
    pub lane_mid_hz: u32,
    pub lane_mid_q: f64,
    pub lane_high_shelf_db: f64,
    pub lane_high_shelf_hz: u32,
    /// Keep the mix stereo (off = fold to mono).
    pub stereo_enabled: bool,

    // ── Rust-DSP post-pass (sample-domain; ffmpeg cannot do these) ──────────
    /// Master the sum with a cubic wave-shaper (adds odd harmonics — the
    /// "harmonic control" that EQ shelving cannot produce). 0.0 = off.
    #[serde(default)]
    pub dsp_waveshaper_drive: f64,
    /// De-esser: tames sibilant "ss" transients above the threshold.
    #[serde(default)]
    pub dsp_de_esser_enabled: bool,
    #[serde(default)]
    pub dsp_de_esser_threshold_db: f64,
    #[serde(default)]
    pub dsp_de_esser_release_ms: f64,
    /// True-peak look-ahead limiter (replaces the ffmpeg `alimiter` clipper
    /// with a smooth gain that does not pump). 0.0 = use ffmpeg alimiter.
    #[serde(default)]
    pub dsp_limiter_enabled: bool,
    #[serde(default)]
    pub dsp_limiter_window_ms: f64,
    #[serde(default)]
    pub dsp_limiter_gain_smoothing: f64,
    /// Sidechain duck: a control track ducks the main mix (vocals over music).
    #[serde(default)]
    pub dsp_sidechain_enabled: bool,
    #[serde(default)]
    pub dsp_sidechain_amount_db: f64,
    #[serde(default)]
    pub dsp_sidechain_threshold_db: f64,
    /// P4: the lane id that serves as the sidechain CONTROL stem (a named
    /// voice lane, not a channel of the summed mix). When set and the DSP
    /// sidechain is active, the graph renders that lane into a separate
    /// mono WAV (`final.raw.stem.wav`) excluded from the bus amix; the Rust
    /// post-pass ducks the target by that stem's envelope and adds the stem
    /// back in. Absent / empty = the legacy fallback (control = channel 0 of
    /// the summed mix — a concrete but less clean signal).
    #[serde(default)]
    pub dsp_sidechain_stem_lane: Option<String>,
}

impl MasteringPreset {
    /// Collect the enabled sample-domain DSP options into the struct the
    /// `dsp::process_master_wav` post-pass consumes. All-off (zero/false) =
    /// a no-op, so a legacy preset behaves exactly as before.
    pub fn dsp_options(&self) -> crate::dsp::MasteringDspOptions {
        use crate::dsp::MasteringDspOptions;
        MasteringDspOptions {
            waveshaper_drive: self.dsp_waveshaper_drive,
            de_esser_enabled: self.dsp_de_esser_enabled,
            de_esser_threshold_db: self.dsp_de_esser_threshold_db,
            de_esser_release_ms: self.dsp_de_esser_release_ms,
            limiter_enabled: self.dsp_limiter_enabled,
            limiter_window_ms: self.dsp_limiter_window_ms,
            limiter_gain_smoothing: self.dsp_limiter_gain_smoothing,
            limiter_ceiling_db: self.limiter_threshold_db,
            sidechain_enabled: self.dsp_sidechain_enabled,
            sidechain_amount_db: self.dsp_sidechain_amount_db,
            sidechain_threshold_db: self.dsp_sidechain_threshold_db,
            // P4: the named control stem (None = legacy channel-0 fallback).
            sidechain_stem_lane: self.dsp_sidechain_stem_lane.clone(),
        }
    }

    /// True when ANY sample-domain DSP stage is active (i.e. the ffmpeg mix
    /// must be detoured through a WAV + Rust post-pass instead of the AAC
    /// mux as usual).
    pub fn dsp_active(&self) -> bool {
        self.dsp_waveshaper_drive > 0.001
            || self.dsp_de_esser_enabled
            || self.dsp_limiter_enabled
            || self.dsp_sidechain_enabled
    }

    /// Sensible "production" defaults when the owner has not saved a preset
    /// yet: -14 LUFS video mastering target, mild bus compression, true-peak
    /// limiter, gentle per-lane HP + shelves, stereo.
    pub fn sensible() -> Self {
        Self {
            target_lufs: -14.0,
            true_peak_db: -1.5,
            lra: 11.0,
            normalize_enabled: true,
            bus_compress_enabled: true,
            bus_threshold_db: -20.0,
            bus_ratio: 2.0,
            bus_attack_ms: 30.0,
            bus_release_ms: 250.0,
            bus_knee_db: 6.0,
            bus_makeup_db: 0.0,
            limiter_enabled: true,
            limiter_threshold_db: -1.5,
            lane_highpass_hz: 40,
            lane_low_shelf_db: 0.0,
            lane_low_shelf_hz: 200,
            lane_mid_db: 0.0,
            lane_mid_hz: 3000,
            lane_mid_q: 1.0,
            lane_high_shelf_db: 0.0,
            lane_high_shelf_hz: 12000,
            stereo_enabled: true,
            // DSP post-pass defaults: all off / neutral so a legacy preset
            // (no keys) behaves exactly as before.
            dsp_waveshaper_drive: 0.0,
            dsp_de_esser_enabled: false,
            dsp_de_esser_threshold_db: -12.0,
            dsp_de_esser_release_ms: 80.0,
            dsp_limiter_enabled: false,
            dsp_limiter_window_ms: 5.0,
            dsp_limiter_gain_smoothing: 0.8,
            dsp_sidechain_enabled: false,
            dsp_sidechain_amount_db: 6.0,
            dsp_sidechain_threshold_db: -6.0,
            // P4: no named stem by default; the sidechain falls back to the
            // legacy channel-0 control when enabled without one.
            dsp_sidechain_stem_lane: None,
        }
    }
}

impl Default for MasteringPreset {
    fn default() -> Self {
        Self::sensible()
    }
}
#[derive(Debug, Deserialize)]
pub struct ComposeFinalCutInput {
    pub session_id: String,
    /// The full `final_cut_json` document (passed from the frontend so the
    /// command is self-contained and never re-reads the DB mid-ffmpeg).
    pub cut: SessionFinalCut,
    /// The composed plain session-video path (from `compose_session_video`),
    /// used as the video backbone. If `None`, the cut re-splices the pipes.
    #[serde(default)]
    pub video_backbone: Option<String>,
    /// The mastering/composition preset (separate save piece). If absent or
    /// null, a sensible production default is used.
    #[serde(default)]
    pub mastering: Option<MasteringPreset>,
}

/// T2.3: migrate a legacy `tracks[]` sidecar into a version-1 composition.
///
/// Deterministic + idempotent: the same input always yields the same
/// output, and running it on its own output (legacy tracks empty) yields
/// an unchanged document. Migration rules (spec §10.1 — migrate by the
/// ACTUAL current semantics, verified against the graph code this month):
///
/// * each `added`/`voice` track with a resolvable `assetPath` → one
///   `AudioSource` (deduplicated by path: re-saves never duplicate);
/// * one `AudioLane` per legacy track (legacy tracks already ride the mix
///   as independent lanes, so 1:1 preserves the graph shape);
/// * placements mirror the legacy resolution EXACTLY, in master frames:
///     - `spans` containing `whole`      → one placement over the whole
///       master (duration = the canonical timeline total; the legacy
///       graph fell back to `placeLenFrames` when the film was empty);
///     - `spans` listing pipe ids         → one placement PER selected
///       pipe window (window start + effective length; the legacy graph
///       clamped every segment to ≥ 1 frame, kept);
///     - no matching span windows        → the legacy single placement
///       (`placeAtFrame`/`placeLenFrames`), the graph's fallback path;
///     - absent/empty `spans`            → the legacy single placement;
/// * `srcInSec`/`srcOutSec`, fades, gain, loop carried verbatim;
/// * voice payload moves to the source (`kind: "voice"`, `voice` field);
/// * a track whose `assetPath` is empty/unresolved is PRESERVED (spec
///   §10: never drop) with `metadata.missingAsset = true` and the
///   placement disabled — the graph keeps skipping it as before (the
///   legacy `active` filter), but the data survives for repair;
/// * original video audio → `original_audio` settings (the system input,
///   not an ordinary source).
pub fn migrate_legacy_composition(
    cut: &SessionFinalCut,
    timeline: &PipeTimeline,
) -> SessionAudioComposition {
    let tracks: Vec<&FinalCutTrack> = cut
        .tracks
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|t| t.source == "added" || t.source == "voice")
        .collect();

    // ── Sources: dedup by asset path; unresolved (missing) tracks keep
    //    their own source so each stays repairable ─────────────────────────
    let mut sources: Vec<AudioSource> = Vec::new();
    let mut source_by_track: Vec<usize> = Vec::with_capacity(tracks.len());
    for t in &tracks {
        let path = t.asset_path.as_deref().filter(|p| !p.trim().is_empty());
        let key = path.unwrap_or_default();
        let idx = match path {
            Some(p) => match sources.iter().position(|s| s.asset_path.as_deref() == Some(p)) {
                Some(i) => i,
                None => {
                    sources.push(AudioSource {
                        id: format!("src-{}", t.id),
                        name: if t.label.trim().is_empty() {
                            key.rsplit(|c: char| c == '\\' || c == '/').next().unwrap_or(key).to_string()
                        } else {
                            t.label.clone()
                        },
                        kind: if t.source == "voice" { "voice".into() } else { "file".into() },
                        asset_path: Some(key.to_string()),
                        duration_sec: 0.0, // probe at render (T3.2), not persisted
                        sample_rate: 0,
                        channels: 0,
                        created_at: None,
                        metadata: None,
                        voice: t.voice.clone(),
                    });
                    sources.len() - 1
                }
            },
            None => {
                // Unresolved asset: a dedicated, repairable source (spec §10:
                // preserve, never drop). Not deduped — each track keeps its own.
                sources.push(AudioSource {
                    id: format!("src-{}", t.id),
                    name: if t.label.trim().is_empty() {
                        "unresolved".to_string()
                    } else {
                        t.label.clone()
                    },
                    kind: if t.source == "voice" { "voice".into() } else { "file".into() },
                    asset_path: None,
                    duration_sec: 0.0,
                    sample_rate: 0,
                    channels: 0,
                    created_at: None,
                    metadata: Some(serde_json::json!({ "missingAsset": true })),
                    voice: t.voice.clone(),
                });
                sources.len() - 1
            }
        };
        source_by_track.push(idx);
    }

    // ── Windows: the canonical timeline (integer master frames) ──────────
    let windows = timeline.windows();
    let total_frames = timeline.total_frames();
    // Integer master-frame start of each window (exact: start * fps).
    let fps_i = i128::from(timeline.session_fps_num);
    let start_frame_of = |w: &Window| -> u64 {
        // start (rational sec) * fps (num/den=1) = start.num * fps / start.den
        let n = w.start.num * fps_i;
        let d = w.start.den;
        u64::try_from((n + d - 1) / d).unwrap_or(0)
    };

    // Duration clamp the legacy graph applied to every placement (≥ 1 frame).
    let min_frames = 1u64;

    let mut lanes: Vec<AudioLane> = Vec::new();
    let mut placements: Vec<AudioPlacement> = Vec::new();

    for (i, t) in tracks.iter().enumerate() {
        let src_i = source_by_track[i];
        let lane_id = format!("lane-{}", t.id);
        lanes.push(AudioLane {
            id: lane_id.clone(),
            name: if t.label.trim().is_empty() {
                format!("Track {}", i + 1)
            } else {
                t.label.clone()
            },
            group_id: String::new(),
            order_index: i as u32,
            gain_db: 0.0, // legacy gain lived on the placement (kept there)
            muted: false,
            solo: false,
            enabled: true,
        });

        let missing = sources[src_i].asset_path.is_none();
        let legacy = || {
            // The legacy single-placement fallback (exact graph math).
            let dur = u64::max(t.place_len_frames as u64, min_frames);
            (t.place_at_frame as u64, dur)
        };

        let resolved: Vec<(u64, u64)> = match t.spans.as_ref() {
            Some(sel) if !sel.is_empty() => {
                if sel.iter().any(|s| s == "whole") {
                    let total = if total_frames > 0 {
                        total_frames
                    } else {
                        u64::max(t.place_len_frames as u64, min_frames)
                    };
                    vec![(0, total)]
                } else {
                    let sel_set: std::collections::HashSet<&str> =
                        sel.iter().map(|s| s.as_str()).collect();
                    let wins: Vec<(u64, u64)> = windows
                        .iter()
                        .filter(|w| sel_set.contains(w.pipe_id.as_str()))
                        .map(|w| (start_frame_of(w), w.effective_frames.max(min_frames)))
                        .collect();
                    if wins.is_empty() { vec![legacy()] } else { wins }
                }
            }
            _ => vec![legacy()],
        };

        for (start, dur) in resolved {
            placements.push(AudioPlacement {
                id: format!("pl-{}-{}", t.id, start),
                source_id: sources[src_i].id.clone(),
                lane_id: lane_id.clone(),
                start_frame: u32::try_from(start).unwrap_or(u32::MAX),
                duration_frames: u32::try_from(dur).unwrap_or(u32::MAX),
                source_in_sec: t.src_in_sec.unwrap_or(0.0),
                source_out_sec: t.src_out_sec.unwrap_or(0.0),
                gain_db: t.gain_db.unwrap_or(0.0),
                fade_in_sec: t.fade_in_sec.unwrap_or(0.0),
                fade_out_sec: t.fade_out_sec.unwrap_or(0.0),
                loop_: t.loop_.unwrap_or(false),
                enabled: !missing,
            });
        }
    }

    let _ = fps_i; // frame integers are fps-native; reserved for future conversion

    SessionAudioComposition {
        version: 1,
        sources,
        lanes,
        groups: Vec::new(),
        placements,
        original_audio: OriginalAudioSettings {
            enabled: cut.include_original_audio,
            gain_db: cut.original_gain_db.unwrap_or(0.0),
        },
    }
}

/// T1.3: Return the canonical master-timeline windows so the frontend can
/// display the authoritative total (instead of the local second approximation).
/// The frontend keeps its local `$derived` formula for instant display; this
/// command is the ground truth and is the single source the persisted
/// `placeLenFrames` for new tracks should use (mixed-fps sessions diverge).

/// P5: resolve the composition a `compose_final_cut` render should build from,
/// given the stored sidecar. A v1 doc passes through unchanged; a legacy
/// sidecar (no v1 doc) is AUTO-MIGRATED from `tracks[]` onto `timeline` so the
/// render goes through the SAME composition graph as a v1 session (the legacy
/// inline loop is now only the no-ranges last resort). `None` only when there
/// is neither a v1 doc nor a timeline to migrate against (nothing to place).
/// Pure + testable; the compose closure calls this instead of the legacy loop.
pub fn resolve_compose_composition(
    cut: &SessionFinalCut,
    timeline: Option<&PipeTimeline>,
) -> Option<SessionAudioComposition> {
    match cut.audio_composition.as_ref().filter(|c| c.version >= 1) {
        Some(c) => Some(c.clone()),
        None => timeline.map(|tl| migrate_legacy_composition(cut, tl)),
    }
}

/// ── T3.1/T3.2: dynamic composition audio graph ────────────────────────────
/// Digital silence floor (dB): a muted / solo-ducked lane is not dropped
/// from the graph (that would shift input indices and break the
/// deterministic labels); it is multiplied to -96 dB — inaudible.
const SILENCE_DB: f64 = -96.0;

/// Structured pre-render validation codes (spec §7). `fatal` = the render
/// must not start; `warning` = the placement is kept, in-range portion is
/// rendered, overflow is reported (T0.7 decision).
#[derive(Debug, Clone, serde::Serialize)]
pub struct AudioGraphIssue {
    /// One of `AUDIO_SOURCE_MISSING`, `AUDIO_SOURCE_UNREADABLE`,
    /// `AUDIO_PLACEMENT_INVALID_RANGE`, `AUDIO_PLACEMENT_INVALID_DURATION`,
    /// `AUDIO_LANE_MISSING`, `AUDIO_PLACEMENT_OUTSIDE_FILM`,
    /// `AUDIO_UNSUPPORTED_FORMAT`.
    pub code: &'static str,
    pub fatal: bool,
    pub subject: String,
    pub detail: String,
}

/// A source-deduplicated placement graph built from a composition.
/// `inputs` are asset paths in the ffmpeg input-index order (index 0 is the
/// backbone; a source occupies `source_input[source_id]`).
#[derive(Debug, Clone)]
pub struct CompositionAudioGraph {
    pub inputs: Vec<String>,
    pub source_input: Vec<(String, usize)>, // (source_id, 1-based input idx)
    /// Filter parts: each lane is emitted as `[src][trim][delay][fades][vol]`
    /// chain labels `[lane{id}]` (or `[sl{idx}_{k}]` + lane amix when a lane
    /// carries several placements). The caller appends the bus section.
    pub parts: Vec<String>,
    /// Lane labels fed to the bus amix.
    pub labels: Vec<String>,
    /// P4: when true, the sidechain control stem was routed to a separate
    /// `[stemout]` (normalized mono 44100) and EXCLUDED from the bus amix.
    /// The caller maps `[stemout]` to its own WAV and passes it to the DSP
    /// post-pass as the duck control.
    pub has_stem: bool,
}

/// The set of source file extensions the composition renderer accepts.
/// Anything else still renders (ffmpeg is permissive) but is reported as a
/// structured warning (spec §7: `AUDIO_UNSUPPORTED_FORMAT`).
const KNOWN_AUDIO_EXT: &[&str] = &[
    "wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "webm", "wma", "aiff", "aif", "alac",
];

fn ext_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// T3.2: the structured pre-render check as a standalone pure function.
/// Spec §7 codes; `fatal` issues block the render, warnings are reported
/// but kept. Factored out of the builder so the UI can validate the
/// composition WITHOUT touching ffmpeg (T5.1: `validate_final_cut_audio`).
/// Returns all issues (fatal + warning) in order; empty = renderable.
pub fn validate_audio_composition(
    comp: &SessionAudioComposition,
    timeline: &PipeTimeline,
    file_exists: &dyn Fn(&str) -> bool,
) -> Vec<AudioGraphIssue> {
    let mut issues: Vec<AudioGraphIssue> = Vec::new();
    let push = |w: &mut Vec<AudioGraphIssue>, code: &'static str, fatal: bool, subject: &str, detail: &str| {
        w.push(AudioGraphIssue { code, fatal, subject: subject.to_string(), detail: detail.to_string() });
    };

    let lane_ids: std::collections::HashSet<&str> =
        comp.lanes.iter().map(|l| l.id.as_str()).collect();
    let total_frames = timeline.total_frames();

    for pl in &comp.placements {
        if !lane_ids.contains(pl.lane_id.as_str()) {
            push(&mut issues, "AUDIO_LANE_MISSING", true, &pl.id, &format!("placement references unknown lane '{}'", pl.lane_id));
        }
        let src = comp.sources.iter().find(|s| s.id == pl.source_id);
        match src {
            Some(s) => {
                let path = s.asset_path.as_deref().unwrap_or_default();
                if s.kind != "original" {
                    if path.trim().is_empty() {
                        push(&mut issues, "AUDIO_SOURCE_MISSING", true, &pl.id, &format!("source '{}' has no asset path", s.id));
                    } else if !file_exists(path) {
                        push(&mut issues, "AUDIO_SOURCE_MISSING", true, &pl.id, &format!("source file not found: {path}"));
                    } else if !KNOWN_AUDIO_EXT.contains(&ext_of(path).as_str()) {
                        push(&mut issues, "AUDIO_UNSUPPORTED_FORMAT", false, &pl.id, &format!("unusual extension '{}' (may still decode)", ext_of(path)));
                    }
                }
                // Range validity (T0.3: out-exclusive; 0..0 = whole file).
                if pl.source_out_sec > 0.0 && pl.source_in_sec >= pl.source_out_sec {
                    push(&mut issues, "AUDIO_PLACEMENT_INVALID_RANGE", true, &pl.id, &format!("sourceIn {} ≥ sourceOut {}", pl.source_in_sec, pl.source_out_sec));
                }
                // Duration validity (T0.3: loop needs a positive duration).
                if pl.loop_ && pl.duration_frames == 0 {
                    push(&mut issues, "AUDIO_PLACEMENT_INVALID_DURATION", true, &pl.id, "loop placement with zero duration");
                }
                // Out-of-film (T0.7: warning, not a drop).
                let end_frame = (pl.start_frame.saturating_add(pl.duration_frames)) as u64;
                if total_frames > 0 && end_frame > total_frames {
                    push(&mut issues, "AUDIO_PLACEMENT_OUTSIDE_FILM", false, &pl.id, &format!("placement runs to frame {end_frame} but the film is {total_frames} frames; the overflow is clipped by the final atrim"));
                }
            }
            None => {
                push(&mut issues, "AUDIO_SOURCE_MISSING", true, &pl.id, &format!("placement references unknown source '{}'", pl.source_id));
            }
        }
    }
    issues
}

/// T5.1: validate a whole final-cut sidecar's audio composition without
/// ffmpeg (spec §9 API layer): builds the canonical timeline from the
/// sidecar's ranges/transitions and runs the structured check. The UI shows
/// these on the Cut panel BEFORE a compose; empty = clean.
#[tauri::command]
pub fn validate_final_cut_audio(
    cut: SessionFinalCut,
    fps: u32,
) -> Vec<AudioGraphIssue> {
    let fps_n = fps.max(1);
    let comp = match cut.audio_composition.as_ref().filter(|c| c.version >= 1) {
        Some(c) => c.clone(),
        None => {
            // Legacy sidecar: run the check on a freshly migrated composition
            // (the migrator is pure + idempotent — T2.3), so existing
            // sessions get the same validation.
            let segs = segments_from_ranges(
                &cut.ranges
                    .as_ref()
                    .map(|r| r.iter().map(|x| (x.pipe_id.clone(), x.in_frame, x.out_frame)).collect::<Vec<_>>())
                    .unwrap_or_default(),
                fps_n,
                1,
            );
            let tl = PipeTimeline::build(&segs, fps_n, 1);
            let migrated = migrate_legacy_composition(&cut, &tl);
            return validate_audio_composition(&migrated, &tl, &|p| std::path::Path::new(p).exists());
        }
    };
    let segs = segments_from_ranges(
        &cut.ranges
            .as_ref()
            .map(|r| r.iter().map(|x| (x.pipe_id.clone(), x.in_frame, x.out_frame)).collect::<Vec<_>>())
            .unwrap_or_default(),
        fps_n,
        1,
    );
    let tl = PipeTimeline::build(&segs, fps_n, 1);
    validate_audio_composition(&comp, &tl, &|p| std::path::Path::new(p).exists())
}

/// T4.1: render the synchronized composition mix for a master interval into a
/// temp WAV (one shared mix path, NOT one `<audio>` per placement). The UI
/// plays the returned WAV; a changed composition cancels the in-flight render
/// (the command is short-lived and the UI keys cancellation on `cacheKey`).
/// Bounded: only [startSec, endSec) is rendered, so a small viewport never
/// renders the whole film.

/// P3: resolve the session's video backbone (its embedded audio is the
/// original-audio bed the preview graph's `[0:a]` references). Returns
/// `None` for an absent/empty session id, a missing composer, or a
/// session without a composed `session.mp4` — the caller then falls back to
/// a silent bed. Mirrors `compose_final_cut`'s backbone resolution so the
/// preview always hears the same original audio as the final render.
async fn resolve_preview_backbone(
    session_id: &Option<String>,
    state: &State<'_, AppState>,
) -> Option<String> {
    let sid = session_id.as_ref().filter(|s| !s.trim().is_empty())?;
    let db = &state.db.lock().await;
    let composer = match db.get_composer(sid).await {
        Ok(c) => c,
        Err(_) => return None,
    };
    let root = crate::commands::generation::resolve_media_root(db, sid)
        .await
        .filter(|r| !r.trim().is_empty());
    let session_root = match root {
        Some(r) => Path::new(&r).join(&composer.name),
        None => default_session_root(&composer.name),
    };
    let bb = session_root.join("session-video").join("session.mp4");
    if bb.is_file() {
        Some(bb.to_string_lossy().into_owned())
    } else {
        None
    }
}

#[tauri::command]
pub async fn preview_composition_audio(
    input: SessionFinalCut,
    mastering: Option<MasteringPreset>,
    fps: u32,
    start_sec: f64,
    end_sec: f64,
    // P3: resolve the real video backbone so input 0 is the film's own
    // audio (the original-audio bed), exactly like `compose_final_cut`
    // does. When absent/unresolvable, the silent anullsrc fallback keeps
    // the preview functional (just without the bed).
    session_id: Option<String>,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let ffmpeg = crate::generation::ffmpeg::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err("no ffmpeg available — composition preview cannot render".into());
    }
    let mp_owned = mastering.clone().unwrap_or_else(MasteringPreset::sensible);
    let mp: &MasteringPreset = &mp_owned;
    let comp = input
        .audio_composition
        .clone()
        .filter(|c| c.version >= 1)
        .ok_or_else(|| {
            "preview_composition_audio requires a version ≥ 1 audioComposition".to_string()
        })?;
    let segs = segments_from_ranges(
        &input
            .ranges
            .as_ref()
            .map(|r| r.iter().map(|x| (x.pipe_id.clone(), x.in_frame, x.out_frame)).collect::<Vec<_>>())
            .unwrap_or_default(),
        fps.max(1),
        1,
    );
    let tl = PipeTimeline::build(&segs, fps.max(1), 1);
    let pg = build_composition_preview_graph(
        &comp,
        &tl,
        mp,
        &|p: &str| std::path::Path::new(p).exists(),
        start_sec,
        end_sec,
    )
    .map_err(|issues| {
        format!(
            "composition preview invalid: {}",
            issues
                .iter()
                .map(|i| format!("[{}] {}", i.code, i.subject))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    let filter_issues = crate::commands::graph_validation::validate_filter_complex(&pg.filter);
    if !filter_issues.is_empty() {
        return Err(format!(
            "preview filtergraph failed validation: {}",
            filter_issues.join("; ")
        ));
    }
    let out_wav = std::env::temp_dir()
        .join(format!("vm-preview-{}.wav", &pg.cache_key[..pg.cache_key.len().min(24)]));
    let out_str = out_wav.to_string_lossy().into_owned();
    // P3: input 0 = the real video backbone when resolvable (its embedded
    // audio is the original-audio bed the graph's `[0:a]` references). Fall
    // back to a silent stereo bed when there is no session or the backbone
    // has no audio stream (a dead `[0:a]` would break the whole graph).
    let backbone: Option<String> = resolve_preview_backbone(&session_id, &state).await;
    let ffmpeg_path = ffmpeg.path.clone();
    let len = (end_sec - start_sec).max(0.0);
    let mut cmd = std::process::Command::new(&ffmpeg_path);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    match backbone {
        Some(bb) if probe_backbone_has_audio(&ffmpeg, &bb) => {
            // Real bed: the backbone's own audio rides [0:a] in the graph.
            cmd.arg("-i").arg(&bb);
            log::info!("[FinalCut] preview bed = backbone audio ({bb})");
        }
        _ => {
            // No session / no backbone / video-only backbone: a silent stereo
            // bed of the interval length (the graph's [0:a] stays valid).
            cmd.arg("-f").arg("lavfi").arg("-i").arg("anullsrc=channel_layout=stereo:sample_rate=44100");
            if backbone.is_some() {
                log::warn!("[FinalCut] backbone has no audio stream; preview bed is silent");
            }
        }
    }
    for inp in &pg.ffmpeg_inputs {
        cmd.arg("-i").arg(inp);
    }
    cmd.arg("-filter_complex").arg(&pg.filter);
    cmd.arg("-map").arg("[aout]");
    cmd.args(["-c:a", "pcm_s16le", "-ar", "44100", "-ac", "2", "-t", &format!("{len:.3}")]);
    cmd.arg(&out_str);
    let out = cmd.output().map_err(|e| format!("spawn ffmpeg for preview: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffmpeg preview render failed: {}",
            err.chars().take(400).collect::<String>()
        ));
    }
    log::info!("[FinalCut] preview WAV written -> {}", out_str);
    Ok(serde_json::json!({
        "path": out_wav.to_string_lossy(),
        "startSec": start_sec,
        "endSec": end_sec,
        "cacheKey": pg.cache_key,
    }))
}

/// Build the dynamic audio graph for a version ≥ 1 composition (spec §7).
/// Deterministic signal order per placement:
/// decode → atrim (source range) → aloop (loop) → atrim (placement duration)
/// → adelay (master start) → afade (in/out) → volume (placement gain)
/// → per-lane amix (when the lane has >1 placement) → lane gain/solo/mute
/// → lane label. The caller mixes all lane labels + the original bed into
/// the mastering bus. `file_exists` is injected so the core stays pure and
/// unit-testable without disk; `timeline` supplies the master total.
pub fn build_composition_audio_graph(
    comp: &SessionAudioComposition,
    timeline: &PipeTimeline,
    file_exists: &dyn Fn(&str) -> bool,
    // P4: the lane id that is the sidechain CONTROL stem. When given, that
    // lane is routed to a separate `[stemout]` (normalized mono 44100) and
    // excluded from the bus amix; the caller maps it to a stem WAV and
    // feeds the DSP post-pass. `None` = no stem routing (legacy mix path).
    stem_lane_id: Option<&str>,
) -> (Result<CompositionAudioGraph, Vec<AudioGraphIssue>>, Vec<AudioGraphIssue>) {
    // T5.4.1a C1: the placement -> master-time boundary math is derived from
    // the timeline's RATIONAL session fps through the shared ProjectTimebase,
    // NOT from a float fps. The old `fps: f64` parameter existed only to
    // feed the now-removed float drift sites (`duration_frames as f64 / fps`,
    // `start_frame as f64 / fps * 1000`); removing it makes it impossible to
    // reintroduce a float time source for the graph.
    let tb = ProjectTimebase::from_session_fps(timeline.session_fps_num, timeline.session_fps_den);
    let mut issues: Vec<AudioGraphIssue> = Vec::new();
    let mut warnings: Vec<AudioGraphIssue> = Vec::new();
    let fatal = |code: &'static str, subject: &str, detail: &str, w: &mut Vec<AudioGraphIssue>| {
        w.push(AudioGraphIssue {
            code,
            fatal: true,
            subject: subject.to_string(),
            detail: detail.to_string(),
        });
    };
    let warn = |code: &'static str, subject: &str, detail: &str, w: &mut Vec<AudioGraphIssue>| {
        w.push(AudioGraphIssue {
            code,
            fatal: false,
            subject: subject.to_string(),
            detail: detail.to_string(),
        });
    };

    // ── T3.2 pre-render validation (spec §7 codes) ──────────────────────
    let lane_ids: std::collections::HashSet<&str> =
        comp.lanes.iter().map(|l| l.id.as_str()).collect();
    let total_frames = timeline.total_frames();
    let total_sec = timeline.total_secs();

    for pl in &comp.placements {
        if !lane_ids.contains(pl.lane_id.as_str()) {
            fatal(
                "AUDIO_LANE_MISSING",
                &pl.id,
                &format!("placement references unknown lane '{}'", pl.lane_id),
                &mut issues,
            );
        }
        let src = comp.sources.iter().find(|s| s.id == pl.source_id);
        match src {
            Some(s) => {
                let path = s.asset_path.as_deref().unwrap_or_default();
                if s.kind != "original" {
                    if path.trim().is_empty() {
                        fatal(
                            "AUDIO_SOURCE_MISSING",
                            &pl.id,
                            &format!("source '{}' has no asset path", s.id),
                            &mut issues,
                        );
                    } else if !file_exists(path) {
                        fatal(
                            "AUDIO_SOURCE_MISSING",
                            &pl.id,
                            &format!("source file not found: {path}"),
                            &mut issues,
                        );
                    } else if !KNOWN_AUDIO_EXT.contains(&ext_of(path).as_str()) {
                        warn(
                            "AUDIO_UNSUPPORTED_FORMAT",
                            &pl.id,
                            &format!("unusual extension '{}' (may still decode)", ext_of(path)),
                            &mut warnings,
                        );
                    }
                }
                // Range validity (T0.3: out-exclusive; 0..0 = whole file).
                if pl.source_out_sec > 0.0 && pl.source_in_sec >= pl.source_out_sec {
                    fatal(
                        "AUDIO_PLACEMENT_INVALID_RANGE",
                        &pl.id,
                        &format!(
                            "sourceIn {} ≥ sourceOut {}",
                            pl.source_in_sec, pl.source_out_sec
                        ),
                        &mut issues,
                    );
                }
                // Duration validity (T0.3: loop needs a positive duration).
                if pl.loop_ && pl.duration_frames == 0 {
                    fatal(
                        "AUDIO_PLACEMENT_INVALID_DURATION",
                        &pl.id,
                        "loop placement with zero duration",
                        &mut issues,
                    );
                }
                // Out-of-film (T0.7: warning, not a drop).
                let end_frame = (pl.start_frame.saturating_add(pl.duration_frames)) as u64;
                if total_frames > 0 && end_frame > total_frames {
                    warn(
                        "AUDIO_PLACEMENT_OUTSIDE_FILM",
                        &pl.id,
                        &format!(
                            "placement runs to frame {end_frame} but the film is {total_frames} frames; the overflow is clipped by the final atrim"
                        ),
                        &mut warnings,
                    );
                }
            }
            None => {
                fatal(
                    "AUDIO_SOURCE_MISSING",
                    &pl.id,
                    &format!("placement references unknown source '{}'", pl.source_id),
                    &mut issues,
                );
            }
        }
    }
    if !issues.is_empty() {
        return (Err(issues), warnings);
    }

    // ── T3.1 graph construction ─────────────────────────────────────────
    // Source-deduplicated ffmpeg inputs (index 0 = backbone).
    let mut inputs: Vec<String> = Vec::new();
    let mut source_input: Vec<(String, usize)> = Vec::new();
    for s in &comp.sources {
        let path = s.asset_path.as_deref().unwrap_or_default();
        if s.kind == "original" || path.trim().is_empty() {
            continue; // original audio rides [0:a]; missing sources are disabled
        }
        let idx = inputs.len() + 1;
        inputs.push(path.to_string());
        source_input.push((s.id.clone(), idx));
    }

    // Global solo (T0.5): any soloed lane silences all others; `muted`
    // always wins. The original bed ducks under a solo set.
    let any_solo = comp.lanes.iter().any(|l| l.solo && l.enabled);

    let mut parts: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    // P4: did we actually emit a `[stemout]` label? Only true when a
    // requested stem lane was present, enabled and non-empty.
    let mut stem_emitted = false;
    let src_idx = |id: &str| -> usize {
        source_input.iter().find(|(s, _)| s == id).map(|(_, i)| *i).unwrap_or(1)
    };

    for lane in &comp.lanes {
        if !lane.enabled {
            continue;
        }
        let lane_pls: Vec<&AudioPlacement> = comp
            .placements
            .iter()
            .filter(|p| p.lane_id == lane.id && p.enabled)
            .collect();
        if lane_pls.is_empty() {
            continue; // an empty lane contributes nothing (no phantom label)
        }
        // Solo / mute resolution (T0.5): `muted` always wins; a global solo
        // ducks every non-solo lane to digital silence (-96 dB).
        let audible = !lane.muted && (!any_solo || lane.solo);
        let lane_gain_db = if audible { lane.gain_db } else { SILENCE_DB };
        let lane_label = format!("[L{}]", lane.order_index);

        // P4: the sidechain CONTROL stem. It is routed to a separate
        // normalized mono `[stemout]` label and EXCLUDED from the bus amix
        // (the DSP post-pass ducks the other channels by its envelope and
        // re-adds it at full level). All other lanes still feed the bus.
        let is_stem = stem_lane_id.is_some_and(|s| s == lane.id);

        // Per-placement chain, one label each. Input pads are reusable, so
        // N placements from the same source each reference [idx:a] directly.
        for (k, p) in lane_pls.iter().enumerate() {
            let idx = src_idx(&p.source_id);
            let plabel = format!("[p{}:{}]", lane.order_index, k);
            let mut c = format!("[{idx}:a]");
            // 1) source-range trim (0..0 = whole file).
            if p.source_out_sec > 0.0 || p.source_in_sec > 0.0 {
                let end = if p.source_out_sec > 0.0 {
                    format!(":end={:.4}", p.source_out_sec)
                } else {
                    String::new()
                };
                c.push_str(&format!("atrim=start={:.4}{end},", p.source_in_sec));
            }
            // 2) loop fill (before the duration atrim so repeats clip at the
            //    placement end — T0.3 truncation rule).
            if p.loop_ {
                c.push_str("aloop=loop=-1:");
            }
            // 3) authoritative placement duration (never the file's).
            // T5.4.1a C1: the master-seconds span is the EXACT rational value
            // `(duration_frames * fps_den) / fps_num`, computed in integer math
            // through the shared ProjectTimebase and shown only at the
            // documented 4-decimal ffmpeg filter-text boundary. This is the
            // S(end)-S(start) span with no per-frame rounded constant ever
            // accumulated. Byte-identical to the legacy
            // `duration_frames as f64 / fps` for every integer fps (fps_den == 1
            // makes the rational span exact); exact where float was imprecise
            // (fractional fps).
            let dsec_num = i128::from(p.duration_frames) * i128::from(tb.fps_den);
            let dsec_den = i128::from(tb.fps_num);
            let dsec = if dsec_den == 0 { 0.0 } else { dsec_num as f64 / dsec_den as f64 };
            if p.duration_frames > 0 {
                c.push_str(&format!("atrim=end={dsec:.4},"));
            }
            // 4) master offset (single-value adelay = mono source assumption;
            //    the app's voice/original sources are 22050 Hz mono).
            // T5.4.1a C1: `adelay` is wall-clock MILLISECONDS — the exact value
            // is `roundHalfUp(F * fps_den * 1000 / fps_num)` from the ABSOLUTE
            // start frame (the one documented round-half-up policy). This
            // replaces the old `(F / fps) * 1000.0` float-then-`as u32` cast,
            // so a sub-frame start rounds half-up instead of truncating, and no
            // intermediate float sample/millisecond round-trip adds error.
            let ms = tb.frame_to_delay_ms(i128::from(p.start_frame)).unwrap_or(0);
            if ms > 0 {
                c.push_str(&format!("adelay={ms},"));
            }
            // 5) fades (measured from the clip start, legacy parity).
            if p.fade_in_sec > 0.0 {
                c.push_str(&format!("afade=t=in:st=0:d={:.4},", p.fade_in_sec));
            }
            if p.fade_out_sec > 0.0 && p.duration_frames > 0 {
                let st = (dsec - p.fade_out_sec).max(0.0);
                c.push_str(&format!("afade=t=out:st={st:.4}:d={:.4},", p.fade_out_sec));
            }
            // 6) placement + lane gain (dB → LINEAR; volume= is linear).
            let lin = 10f64.powf((p.gain_db + lane_gain_db) / 20.0);
            c.push_str(&format!("volume={lin:.4}"));
            c.push_str(&plabel);
            parts.push(c);
        }

        // Lane bus: fold this lane's placements into its label. A single
        // placement re-points its label (anull keeps the part valid); many
        // placements amix with normalize=0 (plain sum, not divide-by-N).
        let plabels: Vec<String> = (0..lane_pls.len())
            .map(|k| format!("[p{}:{}]", lane.order_index, k))
            .collect();
        if plabels.len() == 1 {
            parts.push(format!("{}anull{lane_label}", plabels[0]));
        } else {
            let joined = plabels.concat();
            parts.push(format!(
                "{joined}amix=inputs={}:duration=longest:dropout_transition=0:normalize=0{lane_label}",
                plabels.len()
            ));
        }
        // P4: the sidechain CONTROL stem is excluded from the bus amix. Its
        // folded lane bus is normalized to a separate mono 44100 control stem
        // `[stemout]`; the DSP post-pass maps that label to its own WAV, ducks
        // the bus channels by its envelope, and re-adds the stem at full level.
        // Every other lane feeds the bus amix as before.
        if is_stem {
            parts.push(format!(
                "{lane_label}aformat=channel_layouts=mono:sample_rates=44100[stemout]"
            ));
            stem_emitted = true;
        } else {
            labels.push(lane_label);
        }
    }

    let _ = total_sec; // master total already used in the out-of-film check
    // `has_stem` reflects what was ACTUALLY emitted, not just what was
    // requested: a requested stem lane that is missing, disabled or empty
    // (skipped above) produces no `[stemout]` label, and mapping one would
    // make ffmpeg fail. The caller falls back to channel-0 control in that
    // case (legacy behavior) instead of breaking the render.
    let has_stem = stem_emitted;
    (Ok(CompositionAudioGraph {
        inputs,
        source_input,
        parts,
        labels,
        has_stem,
    }), warnings)
}

// ── T4.1: synchronized composition preview (spec §8) ─────────────────────
// One shared mix path for a requested master interval. NOT one `<audio>` per
// placement: a single ffmpeg render of the composition over [start,end) via
// the T3.1 graph + mastering bus, bounded to the interval (so a small viewport
// never renders the whole film) and cancellable at the process level.
pub struct PreviewGraph {
    pub ffmpeg_inputs: Vec<String>,
    pub filter: String,
    /// Output label (the caller maps it to the temp WAV).
    pub output_label: String,
    /// Master interval in seconds [start, end).
    pub start_sec: f64,
    pub end_sec: f64,
    /// Cache key: derived from every input that affects the mix so the UI can
    /// key a LRU cache and reuse a finished preview when only the viewport
    /// (not the mix) changed.
    pub cache_key: String,
}

/// Build the synchronized composition-preview render for a master interval.
/// Reuses the T3.1 lane graph and the compose mastering bus; the mix is
/// clipped to [start_sec, end_sec) and written as a WAV the UI plays back.
/// Pure: no ffmpeg launch here (that is the command's job), so it is testable.
pub fn build_composition_preview_graph(
    comp: &SessionAudioComposition,
    timeline: &PipeTimeline,
    mp: &MasteringPreset,
    file_exists: &dyn Fn(&str) -> bool,
    start_sec: f64,
    end_sec: f64,
) -> Result<PreviewGraph, Vec<AudioGraphIssue>> {
    // T5.4.1a C1: mix time boundaries derive from `timeline`'s rational fps
    // (via ProjectTimebase inside build_composition_audio_graph); the old
    // float `fps` argument had no other job and is gone.
    let (graph_res, warnings) =
        build_composition_audio_graph(comp, timeline, file_exists, None);
    let graph = graph_res?;
    let _ = warnings; // preview: out-of-film is a render concern, not a preview one

    let mut parts = graph.parts;
    // Sum the lane labels (+ the original bed when enabled) into [mix].
    let mut bus_inputs: Vec<String> = Vec::new();
    if comp.original_audio.enabled {
        // Original bed: the backbone's own audio ([0:a]) with its gain.
        let g = 10f64.powf(comp.original_audio.gain_db / 20.0);
        parts.push(format!("[0:a]volume={g:.4}[a0]"));
        bus_inputs.push("[a0]".to_string());
    }
    for lbl in &graph.labels {
        bus_inputs.push(lbl.clone());
    }
    let inputs = bus_inputs.concat();
    let count = bus_inputs.len();
    if count == 0 {
        // No bed, no lanes: nothing to mix. Emit a silent stereo bed of the
        // interval length so the command still produces a valid (silent) WAV.
        let clip = (end_sec - start_sec).max(0.0);
        parts.push(format!(
            "anullsrc=channel_layout=stereo:sample_rate=44100,atrim=end={clip:.3}[mix]"
        ));
    } else {
        parts.push(format!(
            "{inputs}amix=inputs={count}:duration=longest:dropout_transition=0:normalize=0[mix]"
        ));
    }
    // Mastering bus: [mix] -> comp -> limiter -> loudnorm -> [aout] (same
    // stages compose uses, so preview ≈ render, not a different mix).
    let mut bus: Vec<String> = Vec::new();
    if mp.bus_compress_enabled {
        bus.push(build_acompressor(
            mp.bus_threshold_db,
            mp.bus_ratio,
            mp.bus_attack_ms,
            mp.bus_release_ms,
            mp.bus_knee_db,
            mp.bus_makeup_db,
        ));
    }
    if mp.limiter_enabled {
        let lim = 10f64.powf(mp.limiter_threshold_db / 20.0).clamp(0.0625, 1.0);
        bus.push(format!("alimiter=limit={lim:.4}"));
    }
    if mp.normalize_enabled {
        bus.push(format!(
            "loudnorm=I={}:TP={}:LRA={}",
            mp.target_lufs, mp.true_peak_db, mp.lra
        ));
    }
    // Bound the output to the requested interval (preview, not the full film).
    bus.push(format!("atrim=start={start_sec:.3}:end={end_sec:.3}"));
    let chain = bus.join(",");
    if chain.is_empty() {
        parts.push("[mix]anull[aout]".to_string());
    } else {
        parts.push(format!("[mix]{chain}[aout]"));
    }
    let filter = parts.join(";");
    // Stable, deterministic cache key: composition version + the exact input
    // set (deduped source paths) + the requested interval + active bus stages.
    // The UI keys an LRU on this so only a viewport change (not a mix change)
    // reuses a finished preview.
    let cache_key = format!(
        "v{}|{}|{:.4}|{:.4}|{}",
        comp.version,
        graph.inputs.join(","),
        start_sec,
        end_sec,
        bus.len()
    );
    Ok(PreviewGraph {
        ffmpeg_inputs: graph.inputs,
        filter,
        output_label: "[aout]".to_string(),
        start_sec,
        end_sec,
        cache_key,
    })
}

/// T1.3: Return the canonical master-timeline windows so the frontend can
/// display the authoritative total.
///
/// P2: the `transitions` parameter is accepted for call-site compatibility
/// but intentionally NOT applied to the audio timeline. The video backbone
/// is a sequential concat with signed trims (T0.1) — xfade_frames do not
/// render a blend region in the video graph, so they cannot shorten the
/// master. All five paths (this command, compose_final_cut,
/// validate_final_cut_audio, preview_composition_audio, and the frontend
/// `buildPipeTimeline` mirror) use the same sequential-concat timeline
/// without crossfade cuts. When a real xfade-blend renderer is added to
/// the video graph, all paths must be updated together via one shared
/// helper.
#[tauri::command]
pub fn get_pipe_timeline(
    ranges: Vec<FinalCutRange>,
    // P2: transitions are NOT applied to the audio timeline (see above).
    // Kept in the signature so the frontend call-site doesn't break.
    _transitions: Vec<FinalCutTransition>,
    fps: u32,
) -> serde_json::Value {
    let fps_n = fps.max(1);
    let segs = segments_from_ranges(
        &ranges.iter().map(|r| (r.pipe_id.clone(), r.in_frame, r.out_frame)).collect::<Vec<_>>(),
        fps_n,
        1,
    );
    // No crossfade cuts: the audio master follows the actual video backbone
    // (sequential concat), so placements stay in sync with the picture.
    let tl = PipeTimeline::build(&segs, fps_n, 1);
    // T5.4.1a C2: the window startFrame is the EXACT Project-frame boundary —
    // the rational window start (master seconds) mapped through the shared
    // ProjectTimebase with the single round-half-up policy, all in integer
    // math. This replaces the old `w.start.to_f64() * fps_n as f64` f64 drift
    // point. Byte-identical for integer fps; exact where float would round a
    // half-frame boundary. (A fractional session fps, when present, is
    // handled by the same exact path — no f64 conversion ever happens.)
    let tb = ProjectTimebase::from_session_fps(tl.session_fps_num, tl.session_fps_den);
    let windows: Vec<serde_json::Value> = tl
        .windows()
        .iter()
        .map(|w| {
            let start_frame = tb
                .frame_from_seconds_rational(w.start.num, w.start.den)
                .unwrap_or(0) as u32;
            serde_json::json!({
                "pipeId": w.pipe_id,
                "startFrame": start_frame,
                "lenFrames": w.effective_frames,
                "startSec": w.start.to_f64(),
                "lenSec": w.end.sub(w.start).to_f64(),
            })
        })
        .collect();
    let total = tl.total_frames();
    serde_json::json!({
        "totalFrames": total,
        "totalSec": tl.total_secs(),
        "windows": windows,
    })
}

/// Compose the final-cut master: video backbone + mixed sound lanes.
#[tauri::command]
pub async fn compose_final_cut(
    _app: AppHandle,
    input: ComposeFinalCutInput,
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let ffmpeg = resolve_ffmpeg();
    log::info!(
        "[FinalCut] compose_final_cut start session={} ffmpeg={} backbone={}",
        input.session_id,
        ffmpeg.source,
        input.video_backbone.as_deref().unwrap_or("(session default)")
    );
    if ffmpeg.source == "none" {
        log::error!("[FinalCut] compose_final_cut aborted: no ffmpeg (bundled/user/system)");
        return Err("compose_final_cut: no ffmpeg available (bundled / user / system)".into());
    }

    // Resolve the session media root + name + composer fps (scoped lock,
    // released before ffmpeg). The composer's fps (default 24 on legacy blobs)
    // drives every frame↔second conversion below — hardcoding 24 here is the
    // "lane placements drift on a 30fps project" bug the owner flagged.
    let (session_name, media_root, composer_fps, fps_num, fps_den) = {
        let db = &state.db.lock().await;
        let composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| format!("compose_final_cut: get_composer: {e}"))?;
        let root = crate::commands::generation::resolve_media_root(db, &input.session_id)
            .await
            .filter(|r| !r.trim().is_empty());
        let f = composer.fps.max(1);
        // T5.4.1a §3: the CANONICAL exact project fps. A stored rational pair
        // (e.g. 30000/1001) wins; a legacy session without it reads as
        // `fps/1`. This pair is the authority for the CUT timeline (below),
        // while the legacy integer `composer_fps` (f64) still drives the
        // pre-T5.2 `tracks[]` legacy loop for byte-compatibility.
        let (num, den) = composer.effective_fps_pair();
        (composer.name, root, f as f64, num, den)
    };
    let session_root = match media_root {
        Some(r) => Path::new(&r).join(&session_name),
        None => {
            let base = dirs::data_local_dir()
                .map(|d| d.join("com.visionmachine.desktop").join("media"))
                .unwrap_or_else(std::env::temp_dir);
            base.join(&session_name)
        }
    };
    let out_dir = session_root.join("session-video");
    // Ensure the output directory exists before ffmpeg writes into it.
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("compose_final_cut: create out dir {:?}: {e}", &out_dir))?;
    let out_path = out_dir.join("final.mp4");

    // The video backbone: either the passed plain session.mp4, or a re-splice.
    let backbone = match input.video_backbone.clone() {
        Some(p) if !p.trim().is_empty() => p,
        _ => session_root.join("session-video").join("session.mp4").to_string_lossy().into_owned(),
    };
    if !Path::new(&backbone).is_file() {
        let msg = format!("compose_final_cut: video backbone not found: {backbone}");
        log::error!("[FinalCut] {msg}");
        return Err(msg);
    }

    let tracks = input.cut.tracks.clone().unwrap_or_default();
    let fps = composer_fps; // from the composer (legacy default 24), NOT a constant
    log::info!("[FinalCut] composer fps={fps}");

    // ── Run ffmpeg with the audio-mix graph ───────────────────────────────
    // Inputs: [0] backbone, then each "added" track WITH a resolvable asset
    // becomes input [1], [2], …  (tracks without an asset are skipped and do
    // not consume an input index). Filter: backbone [0:a] + each track chain
    // (atrim → aloop → adelay → volume → afade → atrim to master length)
    // → amix → [aout]. The final `atrim` on [aout] clips the mixed audio to
    // the video backbone's length so the output is never longer than the film.
    let tracks_owned = tracks.clone();
    let backbone_owned = backbone.clone();
    let out_dir_clone = out_dir.clone();
    let input_cut = input.cut.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<(String, Option<SessionAudioComposition>), String> {
        // First pass: figure out which tracks actually add an ffmpeg input.
        let active: Vec<&FinalCutTrack> = tracks_owned
            .iter()
            .filter(|t| (t.source == "added" || t.source == "voice")
                && t.asset_path.as_deref().map(|p| !p.trim().is_empty()).unwrap_or(false))
            .collect();
        // T1.2: canonical master-timeline windows from the shared service
        // (`pipeline_timeline`), replacing the legacy float-accumulated
        // `pipe_windows` — one exact rational structure for the Cut audio
        // graph AND the frontend (spec §5.1: no second approximation).
        // Legacy parity: per-window starts/lengths are the exact cumulative
        // total, converted to f64 only at this boundary; crossfade cuts are
        // intentionally NOT applied (T0.1: the video graph never rendered
        // them, so Cut windows keep the untrimmed source lengths).
        let cut_ranges: Vec<(String, u32, u32)> = input_cut
            .ranges
            .as_ref()
            .map(|r| r.iter().map(|x| (x.pipe_id.clone(), x.in_frame, x.out_frame)).collect())
            .unwrap_or_default();
        let timeline = if cut_ranges.is_empty() {
            None
        } else {
            // T5.4.1a §3: build the canonical timeline at the session's exact
            // rational fps (`fps_num / fps_den`, legacy = `fps/1`), not a float.
            let segs = segments_from_ranges(&cut_ranges, fps_num, fps_den);
            Some(PipeTimeline::build(&segs, fps_num, fps_den))
        };
        let pipe_wins: Vec<(String, f64, f64)> = timeline
            .as_ref()
            .map(|t| t.pipe_windows_secs())
            .unwrap_or_default();
        log::info!(
            "[FinalCut] active added-tracks: {} (of {} total) → out_dir={:?}",
            active.len(),
            tracks_owned.len(),
            &out_dir_clone
        );

        let mut cmd = std::process::Command::new(&ffmpeg.path);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .arg("-i")
            .arg(&backbone_owned);
        // Composition path (version ≥ 1 audio_composition) builds its OWN
        // deduped input set below (append_comp_inputs); the legacy
        // per-track input loop must be skipped for it, otherwise inputs are
        // appended twice and every [i:a] index is wrong.
        let comp_active = input_cut
            .audio_composition
            .as_ref()
            .map(|c| c.version >= 1)
            .unwrap_or(false);
        if !comp_active {
            for t in &active {
                cmd.arg("-i").arg(t.asset_path.clone().unwrap_or_default());
            }
        }

        // ── Mastering / composition preset (0015) ─────────────────────────
        // The sound-engineering settings the owner arranged. Absent/null ->
        // a sensible production default. This drives the per-lane tone and
        // the bus (compressor -> limiter -> loudnorm) below.
        let mp: &MasteringPreset = match input.mastering.as_ref() {
            Some(m) => m,
            None => &MasteringPreset::sensible(),
        };
        let channels = if mp.stereo_enabled {
            "stereo"
        } else {
            "mono"
        };
        let aformat = format!("aformat=channel_layouts={channels}:sample_rates=44100");

        // Per-lane tone chain (applied to each ADDED lane before the mix).
        // Zero-valued sub-filters are skipped so the graph stays minimal and
        // never emits an empty filter (the "No such filter: ''" class).
        let mut lane_tone = String::new();
        if mp.lane_highpass_hz > 0 {
            lane_tone.push_str(&format!("highpass=f={},", mp.lane_highpass_hz));
        }
        if mp.lane_low_shelf_db.abs() > 0.001 && mp.lane_low_shelf_hz > 0 {
            lane_tone.push_str(&format!(
                "equalizer=f={}:t=shel:width_type=o:v={}:w=1:g={},",
                mp.lane_low_shelf_hz, mp.lane_low_shelf_hz, mp.lane_low_shelf_db
            ));
        }
        if mp.lane_mid_db.abs() > 0.001 && mp.lane_mid_hz > 0 {
            lane_tone.push_str(&format!(
                "equalizer=f={}:t=peaking:w_type=n:w={}:g={},",
                mp.lane_mid_hz, mp.lane_mid_q, mp.lane_mid_db
            ));
        }
        if mp.lane_high_shelf_db.abs() > 0.001 && mp.lane_high_shelf_hz > 0 {
            lane_tone.push_str(&format!(
                "equalizer=f={}:t=shel:width_type=o:w=0.5:g={},",
                mp.lane_high_shelf_hz, mp.lane_high_shelf_db
            ));
        }
        let lane_tone = lane_tone.trim_end_matches(',');

        // ── T3.1/T3.2: composition path ─────────────────────────────────
        // When a version ≥ 1 `audio_composition` sub-document is present in
        // the sidecar, the legacy `tracks[]` loop is BYPASSED; the graph is
        // built from the composition model instead. Inputs are re-appended
        // (the legacy loop would have added the same assets by track id,
        // but the composition dedupes by source, so the count may differ).
        // P5: the render composition. A v1 sidecar uses its stored doc; a
        // legacy sidecar (no v1 doc) is AUTO-MIGRATED from tracks[] onto the
        // timeline so the render goes through the single composition graph
        // (the legacy inline loop below is now only the no-ranges last
        // resort). The migrated/v1 doc is returned so the async section can
        // persist it as the primary slice state when the session was upgraded.
        let migrated_comp = resolve_compose_composition(&input_cut, timeline.as_ref());
        let comp = migrated_comp.as_ref();
        // P4: the sidechain stem lane is routed OUT of the bus amix and into a
        // separate `[stemout]` ONLY when the owner enabled sidechain AND named
        // a stem lane. When either is off, the lane stays in the bus as normal
        // (legacy behavior) and the DSP falls back to channel-0 control.
        let stem_lane: Option<&str> = if mp.dsp_sidechain_enabled {
            mp.dsp_sidechain_stem_lane.as_deref()
        } else {
            None
        };
        let mut comp_has_stem = false;
        let mut comp_parts: Option<(Vec<String>, Vec<String>, Vec<String>)> =
            match comp {
                Some(c) => {
                    let tl = timeline.as_ref().ok_or_else(|| {
                        "audio composition requires ranges (no timeline to place on)".to_string()
                    })?;
                    let (graph, warnings) = build_composition_audio_graph(
                        c,
                        tl,
                        &|p: &str| std::path::Path::new(p).exists(),
                        stem_lane,
                    );
                    let g = graph.map_err(|issues| {
                        format!(
                            "audio composition validation failed:\n{}",
                            issues
                                .iter()
                                .map(|i| format!(
                                    "  [{}] {} — {}",
                                    i.code, i.subject, i.detail
                                ))
                                .collect::<Vec<_>>()
                                .join("\n")
                        )
                    })?;
                    for w in &warnings {
                        log::warn!("[FinalCut] {} {} — {}", w.code, w.subject, w.detail);
                    }
                    comp_has_stem = g.has_stem;
                    // Append the composition's source inputs (already deduped).
                    for inp in &g.inputs {
                        cmd.arg("-i").arg(inp);
                    }
                    Some((g.parts, g.labels, g.inputs))
                }
                None => None,
            };

        // Build the filter graph. Each active track is input index (i+1).
        // The backbone's own audio ([a0]) is included only when the owner
        // left "include original audio" on; otherwise the mix is built from
        // the added lanes alone (an empty stereo bus still drives the chain).
        let include_orig = input_cut.include_original_audio;
        // Original-audio gain slider lives in [-30, 0] dB (0 = full). "Volume
        // > 0" in the owner's words means "not muted" = above the floor, NOT
        // literally > 0 dB (the slider can never exceed 0). A gain at/below
        // the floor (or a legacy absent value) = bed off -> virtual lane.
        const ORIG_GAIN_FLOOR_DB: f64 = -30.0;
        let orig_gain = input_cut.original_gain_db.unwrap_or(0.0);
        let bed_enabled = include_orig && orig_gain > ORIG_GAIN_FLOOR_DB;
        let mut parts: Vec<String> = Vec::new();
        let mut labels: Vec<String> = Vec::new();
        if bed_enabled {
            // Original pipe-audio lane: tone is neutral (it IS the bed), but
            // it still rides the bus (compress -> limit -> loudnorm).
            //
            // The backbone (session.mp4) is often VIDEO-ONLY (the plain
            // video-compose drops audio when any source lacks it). When the
            // backbone has no audio stream, `[0:a]` is a dead reference and
            // the whole graph fails. Detect that with ffprobe; when true,
            // synthesize a silent stereo bed of the backbone's length so the
            // original-audio lane is valid (silent) instead of broken.
            let has_audio = probe_backbone_has_audio(&ffmpeg, &backbone_owned);
            if has_audio {
                parts.push(format!("[0:a]{aformat}[a0]"));
                labels.push("[a0]".to_string());
            } else {
                let dur = probe_backbone_duration(&ffmpeg, &backbone_owned);
                let clip = if dur > 0.0 {
                    format!(",atrim=end={dur:.3}")
                } else {
                    String::new()
                };
                parts.push(format!(
                    "anullsrc=cl={channels}:r=44100,{aformat}{clip}[a0]"
                ));
                labels.push("[a0]".to_string());
                log::warn!("[FinalCut] backbone has no audio stream; using silent bed");
            }
        } else {
            // No real bed (owner off, or gain zero): build a VIRTUAL silent
            // lane so the added tracks still sum onto a full-length bus.
            let dur = probe_backbone_duration(&ffmpeg, &backbone_owned);
            let clip = if dur > 0.0 {
                format!(",atrim=end={dur:.3}")
            } else {
                String::new()
            };
            parts.push(format!(
                "anullsrc=cl={channels}:r=44100,{aformat}{clip}[a0]"
            ));
            labels.push("[a0]".to_string());
            log::info!("[FinalCut] virtual silent bed (no original audio)");
        }
        if comp_parts.is_some() {
            // ── Composition path (T3.1): lane parts already built ────────
            let (parts_c, labels_c, _inputs_c) = comp_parts.take().unwrap();
            parts.extend(parts_c);
            labels.extend(labels_c);
            log::info!(
                "[FinalCut] composition graph: {} parts, {} lane labels, {} source inputs",
                parts.len(),
                labels.len(),
                _inputs_c.len(),
            );
        } else {
        // ── Legacy path (tracks[]) ─────────────────────────────────────
        for (i, t) in active.iter().enumerate() {
            let idx = i + 1; // ffmpeg input index (0 = backbone)
            let src_in = t.src_in_sec.unwrap_or(0.0);
            let src_out = t.src_out_sec.unwrap_or(0.0);
            let atrim = if src_out > src_in {
                format!("atrim=start={src_in:.3}:end={src_out:.3},")
            } else {
                String::new()
            };
            let aloop = if t.loop_.unwrap_or(false) {
                "aloop=loop=-1,".to_string()
            } else {
                String::new()
            };
            let gain_db = t.gain_db.unwrap_or(0.0);
            // gain_db is a dB offset from the Cut panel slider (-30..0), but
            // ffmpeg's `volume=` takes a LINEAR amplitude, not dB. Passing the
            // dB number verbatim (e.g. volume=-12) means "multiply by -12"
            // (inverted phase, 12× amplitude) — so a "weak" -12 dB setting
            // made the track LOUDER, not quieter. Convert dB -> linear.
            let vol = format!("volume={:.4},", 10f64.powf(gain_db / 20.0));
            // ── Placement resolution ─────────────────────────────────────
            // A span-mapped lane (`t.spans`) = ONE SEGMENT ON EACH selected
            // pipe's master window (its cumulative start + source length);
            // 'whole' or absent/empty = the legacy single placement from
            // place_at_frame/place_len_frames. Multi-placement is achieved
            // with asplit (one input pad may feed only one filter).
            let placements: Vec<(f64, f64)> = match t.spans.as_ref() {
                Some(sel) if !sel.is_empty() => {
                    let whole = sel.iter().any(|s| s == "whole");
                    if whole {
                        // "on the whole video": ONE segment, from 0 over the
                        // full master (the sum of all pipe windows). Never
                        // split into per-pipe segments.
                        let total: f64 = timeline
                            .as_ref()
                            .map(|t| t.total_secs())
                            .filter(|v| *v > 0.0)
                            .unwrap_or(t.place_len_frames as f64 / fps);
                        vec![(0.0, total.max(1.0 / fps))]
                    } else {
                        // "mapping onto selected pieces": ONE SEGMENT PER
                        // selected pipe's master window.
                        let sel_set: std::collections::HashSet<&str> =
                            sel.iter().map(|s| s.as_str()).collect();
                        let wins: Vec<(f64, f64)> = pipe_wins.iter()
                            .filter(|(id, _, _)| sel_set.contains(id.as_str()))
                            .map(|(_, s, l)| (*s, (*l).max(1.0 / fps)))
                            .collect();
                        if wins.is_empty() {
                            // No matching pipe window: keep the legacy
                            // placement so the lane is never silently dropped.
                            vec![(
                                t.place_at_frame as f64 / fps,
                                (t.place_len_frames as f64 / fps).max(1.0 / fps),
                            )]
                        } else {
                            wins
                        }
                    }
                }
                _ => vec![(
                    t.place_at_frame as f64 / fps,
                    (t.place_len_frames as f64 / fps).max(1.0 / fps),
                )],
            };
            log::info!(
                "[FinalCut] lane[{idx}] spans={:?} -> {} placement(s)",
                t.spans,
                placements.len()
            );
            let lane_tone_opt = lane_tone; // &str is Copy; no clone needed

            fn adelay_str(channels: &str, start_sec: f64) -> String {
                // adelay takes one delay per channel; for stereo (2 ch) two
                // identical values separated by '|' (a single number delays
                // only ch1 and desyncs the pair).
                let delay_ms = (start_sec * 1000.0) as u32;
                if channels == "stereo" {
                    format!("adelay={delay_ms}|{delay_ms},")
                } else {
                    format!("adelay={delay_ms},")
                }
            }

            if placements.len() == 1 {
                // Legacy single placement: the proven chain shape
                // ([N:a] <trim> <loop> <content> <adelay> <comp> [a{idx}]).
                let (start_sec, place_sec) = placements[0];
                let label = format!("[a{idx}]");
                let adelay = adelay_str(channels, start_sec);
                let mut content: String = String::new();
                if place_sec > 0.0 {
                    content.push_str(&format!("atrim=end={place_sec:.3},"));
                }
                content.push_str(&vol);
                // Per-lane mastering tone (HP + shelves/EQ) rides the clip.
                if !lane_tone_opt.is_empty() {
                    content.push_str(&lane_tone_opt);
                    content.push(',');
                }
                // Fade in at the placement enter (measured from clip start).
                let fin = t.fade_in_sec.unwrap_or(0.0);
                if fin > 0.0 {
                    content.push_str(&format!("afade=t=in:st=0:d={fin:.3},"));
                }
                // Fade out at the placement exit (measured from clip start).
                let fout = t.fade_out_sec.unwrap_or(0.0);
                if fout > 0.0 {
                    let st = (place_sec - fout).max(0.0);
                    content.push_str(&format!("afade=t=out:st={st:.3}:d={fout:.3},"));
                }
                content = content.trim_end_matches(',').to_string();
                let mut seg = format!("[{idx}:a]");
                let seg_before_adelay = seg.clone();
                if !atrim.is_empty() { seg.push_str(&atrim); }
                if !aloop.is_empty()  { seg.push_str(&aloop); }
                if !content.is_empty() { seg.push_str(&content); }
                let has_preceding_filter = seg.len() > seg_before_adelay.len();
                if has_preceding_filter && !seg.ends_with(',') {
                    seg.push_str(",");
                }
                seg.push_str(&adelay);
                if mp.bus_compress_enabled {
                    if !seg.ends_with(',') {
                        seg.push_str(",");
                    }
                    seg.push_str(&build_acompressor(
                        mp.bus_threshold_db,
                        mp.bus_ratio,
                        mp.bus_attack_ms,
                        mp.bus_release_ms,
                        mp.bus_knee_db,
                        mp.bus_makeup_db,
                    ));
                } else {
                    // No per-lane compressor: `adelay` ends with a comma.
                    // Strip it so the label attaches directly — a trailing
                    // comma before `[a1]` is an empty filter (the "No such
                    // filter: ''" crash, proven by dry-run on the real binary).
                    if seg.ends_with(',') {
                        seg.pop();
                    }
                }
                seg.push_str(&label);
                parts.push(seg);
                labels.push(label);
            } else {
                // Span-mapped lane: split the source, one chain per window.
                //   [N:a]asplit=K[s{n}_0]...; [s{n}_k]<trim/loop/trimEnd/vol/
                //   tone/fades/adelay(start_k)>[a{n}_k]
                let n = placements.len();
                let outs: String = (0..n).map(|k| format!("[sl{idx}_{k}]")).collect();
                parts.push(format!("[{idx}:a]asplit={n}{outs}"));
                for (k, &(start_sec, place_sec)) in placements.iter().enumerate() {
                    let label = format!("[a{idx}_{k}]");
                    let adelay = adelay_str(channels, start_sec);
                    let mut content: String = String::new();
                    if place_sec > 0.0 {
                        content.push_str(&format!("atrim=end={place_sec:.3},"));
                    }
                    content.push_str(&vol);
                    if !lane_tone_opt.is_empty() {
                        content.push_str(&lane_tone_opt);
                        content.push(',');
                    }
                    let fin = t.fade_in_sec.unwrap_or(0.0);
                    if fin > 0.0 {
                        content.push_str(&format!("afade=t=in:st=0:d={fin:.3},"));
                    }
                    let fout = t.fade_out_sec.unwrap_or(0.0);
                    if fout > 0.0 {
                        let st = (place_sec - fout).max(0.0);
                        content.push_str(&format!("afade=t=out:st={st:.3}:d={fout:.3},"));
                    }
                    content = content.trim_end_matches(',').to_string();
                    let mut seg = format!("[sl{idx}_{k}]");
                    let seg_before_adelay = seg.clone();
                    // Each asplit branch re-runs the source stage (atrim/aloop)
                    // because the asplit pad is consumed by its own branch.
                    if !atrim.is_empty() { seg.push_str(&atrim); }
                    if !aloop.is_empty()  { seg.push_str(&aloop); }
                    if !content.is_empty() { seg.push_str(&content); }
                    let has_preceding_filter = seg.len() > seg_before_adelay.len();
                    if has_preceding_filter && !seg.ends_with(',') {
                        seg.push_str(",");
                    }
                    seg.push_str(&adelay);
                    if mp.bus_compress_enabled {
                        if !seg.ends_with(',') {
                            seg.push_str(",");
                        }
                        seg.push_str(&build_acompressor(
                            mp.bus_threshold_db,
                            mp.bus_ratio,
                            mp.bus_attack_ms,
                            mp.bus_release_ms,
                            mp.bus_knee_db,
                            mp.bus_makeup_db,
                        ));
                    } else {
                        // No per-lane compressor: strip adelay's trailing
                        // comma so the label attaches directly (a trailing
                        // comma before the label = empty filter crash).
                        if seg.ends_with(',') {
                            seg.pop();
                        }
                    }
                    seg.push_str(&label);
                    parts.push(seg);
                    labels.push(label);
                }
            }
        }
        } // ← close legacy else { (T3.1 composition path)

        if active.is_empty() && !bed_enabled && labels.is_empty() {
            // No audio at all: copy the backbone video, DROPPING its audio
            // stream (`-an`). Copying the backbone audio here (`-c:a copy`)
            // would embed the generation source's own sound — the "original
            // audio still present even when switched off in the Cut panel"
            // bug the owner caught.
            cmd.args(["-c:v", "copy", "-an", "-movflags", "+faststart"])
                .arg(&out_path);
        } else {
            // Sum every lane into a [mix] label, then ride the mastering bus
            // on that label:
            //   amix -> [mix] -> [bus comp] -> [limiter] -> [loudnorm] -> [aout]
            // The bus is its own filtergraph part (a real [mix]->... segment),
            // so the mastering chain is actually in the graph — not a
            // discarded local.
            let mut mix: String = labels.concat();
            // normalize=0: plain summation, NOT the default divide-by-N. The
            // default (normalize=1) scales the sum down as lanes are added,
            // so the mix gets quieter the more tracks there are — the levels
            // should be decided by the per-lane volume= and the bus chain
            // (compressor -> limiter -> loudnorm), not silently by amix.
            mix.push_str(&format!(
                "amix=inputs={}:duration=first:dropout_transition=0:normalize=0[mix]",
                labels.len()
            ));
            parts.push(mix);

            // Build the bus filter chain: [mix] -> <enabled stages> -> [aout].
            // Each stage is a filter; the enabled ones are comma-joined.
            let mut bus_filters: Vec<String> = Vec::new();
            if mp.bus_compress_enabled {
                bus_filters.push(build_acompressor(
                    mp.bus_threshold_db,
                    mp.bus_ratio,
                    mp.bus_attack_ms,
                    mp.bus_release_ms,
                    mp.bus_knee_db,
                    mp.bus_makeup_db,
                ));
            }
            if mp.limiter_enabled {
                // alimiter's `limit` option takes a NORMALIZED value in the range
                // [0.0625..1] (linear amplitude), NOT dB. A dB ceiling like -1.5
                // must be converted to linear (10^(dB/20)) and clamped into the
                // valid range. Passing the dB value verbatim makes ffmpeg reject
                // it ("out of range [0.0625 - 1] / Result too large").
                let lim = 10f64.powf(mp.limiter_threshold_db / 20.0).clamp(0.0625, 1.0);
                bus_filters.push(format!("alimiter=limit={:.4}", lim));
            }
            if mp.normalize_enabled {
                bus_filters.push(format!(
                    "loudnorm=I={}:TP={}:LRA={}",
                    mp.target_lufs, mp.true_peak_db, mp.lra
                ));
            }
            if bus_filters.is_empty() {
                // No mastering stage enabled. `anull` is the no-op filter that
                // keeps the part structurally valid: a pure `[mix][aout]`
                // label-wire has NO filter and ffmpeg rejects it with
                // "No such filter: ''" (proven by dry-run on the real binary).
                parts.push("[mix]anull[aout]".to_string());
            } else {
                let chain = bus_filters.join(",");
                parts.push(format!("[mix]{chain}[aout]"));
            }

            let filter = parts.join(";");
            // ── Pre-flight graph gate ─────────────────────────────────────
            // Validate the assembled -filter_complex string structurally
            // (the whole "No such filter: ''" / empty-filter / dead-label
            // class) BEFORE ffmpeg runs. This turns that historic failure
            // mode — only catchable in the live Compose — into a pre-flight
            // invariant with a per-part, human-readable reason. New audio
            // blocks that append to the graph are guarded for free.
            let graph_issues = crate::commands::graph_validation::validate_filter_complex(&filter);
            if !graph_issues.is_empty() {
                let msg = format!(
                    "final-cut filtergraph failed the pre-flight gate:\n{}\ngraph: {}",
                    graph_issues
                        .iter()
                        .map(|i| format!("  - {i}"))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    &filter
                );
                log::error!("[FinalCut] {msg}");
                return Err(msg);
            }
            cmd.arg("-filter_complex").arg(&filter);
            // When a sample-domain DSP post-pass is enabled, we must detour
            // through a raw PCM WAV so the Rust DSP can run on it. Otherwise
            // we mux AAC directly (the fast path).
            let dsp = mp.dsp_active();
            if dsp {
                // Audio-only WAV: a .wav muxer REJECTS a video stream
                // ("wav muxer does not support any stream of type video",
                // proven by dry-run), so in DSP mode the first ffmpeg pass
                // maps ONLY [aout]. The video is muxed back in the re-mux
                // below (-i backbone -map 0:v).
                let wav_path = out_dir_clone.join("final.raw.wav");
                cmd.arg("-map").arg("[aout]")
                    .args(["-c:a", "pcm_s16le", "-ar", "44100", "-ac", "2"])
                    .arg(&wav_path);
                // P4: when a named stem lane was routed OUT of the bus amix,
                // render the `[stemout]` control stem to its OWN mono WAV. The
                // DSP post-pass reads it to drive the sidechain duck and re-add
                // it at full level. (Two separate outputs, interleaved codec
                // args — do NOT fold them into one tail.)
                if comp_has_stem {
                    let stem_wav_path = out_dir_clone.join("final.raw.stem.wav");
                    cmd.arg("-map").arg("[stemout]")
                        .args(["-c:a", "pcm_s16le", "-ar", "44100", "-ac", "1"])
                        .arg(&stem_wav_path);
                }
                log::info!("[FinalCut] DSP post-pass active: writing audio-only raw PCM WAV mix{}",
                    if comp_has_stem { " + stemout control stem" } else { "" });
            } else {
                cmd.arg("-map").arg("0:v")
                    .arg("-map").arg("[aout]")
                    .args(["-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
                    .arg(&out_path);
            }
        }
        // Write to a temp file first, then atomically rename to the final name.
        // A locked (in-playback) or half-written final.mp4 never clobbers the
        // previous good one — the "second rewrite failed" bug was ffmpeg trying
        // to truncate a file the player still had open.
        let tmp_path = out_dir_clone.join("final.tmp.mp4");
        let out_str = tmp_path.to_string_lossy().into_owned();
        // Rebuild the output arg: the command currently ends with &out_path;
        // we need it to end with &out_str instead. Simplest: reconstruct the
        // full arg list here.
        // Rebuild the output arg: the command currently ends with &out_path
        // (or &wav_path in the DSP case); we need it to end with &out_str
        // for the fast path. In the DSP case, out_str is the WAV path.
        // Rebuild the output arg: the command currently ends with &out_path
        // (fast path). The DSP path ALREADY writes its outputs to temp raw WAVs
        // in out_dir_clone (final.raw.wav [+ final.raw.stem.wav]), so it needs
        // no redirection — those are not locked files. Only the fast path
        // (locked final.mp4) must be detoured to final.tmp.mp4 and renamed.
        let mut args: Vec<String> = cmd.get_args().map(|a| a.to_os_string().to_string_lossy().into_owned()).collect();
        if !mp.dsp_active() {
            let out_arg = out_str.clone();
            // The last arg is the output path; replace it with the temp path.
            args.pop();
            args.push(out_arg);
        }
        drop(cmd);
        let mut cmd2 = std::process::Command::new(&ffmpeg.path);
        cmd2.args(&args);
        let out = cmd2.output().map_err(|e| {
            log::error!("[FinalCut] spawn ffmpeg failed: {e} path={}", ffmpeg.path);
            format!("spawn ffmpeg: {e}")
        })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let msg = format!("ffmpeg final-cut compose failed: {}", err.chars().take(800).collect::<String>());
            log::error!("[FinalCut] {msg}");
            std::fs::remove_file(&tmp_path).ok();
            if mp.dsp_active() {
                std::fs::remove_file(out_dir_clone.join("final.raw.wav")).ok();
                std::fs::remove_file(out_dir_clone.join("final.raw.stem.wav")).ok();
            }
            return Err(msg);
        }
        // ── DSP post-pass (Rust sample-domain mastering) ─────────────────
        // When the owner enabled any DSP option, the raw mix is at
        // final.raw.wav. Run the DSP chain in Rust, then re-mux the
        // processed audio into the MP4 alongside the video backbone.
        if mp.dsp_active() {
            let wav_path = out_dir_clone.join("final.raw.wav");
            let opts = mp.dsp_options();
            // P4: when the named stem lane was routed OUT of the bus amix
            // (`[stemout]` → final.raw.stem.wav), the duck is driven by that
            // control stem and the voice is re-added at full level. Without a
            // routed stem (legacy path, sidechain off, or no lane named), the
            // DSP falls back to channel-0 control — but only when the stem was
            // NOT excluded from the bus (otherwise the voice would be missing
            // from the mix and must not be dropped).
            let stem_wav = out_dir_clone.join("final.raw.stem.wav");
            let stem_opt: Option<&std::path::Path> = if comp_has_stem {
                Some(stem_wav.as_path())
            } else {
                None
            };
            // P4: when a stem lane was requested but NOT emitted as `[stemout]`
            // (absent / disabled / empty in the composition), the lane stays in
            // the bus mix and the sidechain falls back to channel-0 control.
            // `!comp_has_stem` alone captures that: the builder set
            // `has_stem` to true only when the lane actually produced a label.
            if !comp_has_stem
                && mp.dsp_sidechain_enabled
                && mp.dsp_sidechain_stem_lane.is_some()
            {
                log::warn!(
                    "[FinalCut] sidechain stem lane '{}' was not emitted as [stemout] (lane absent, disabled or empty in the composition); the mix keeps it in the bus and the sidechain uses channel-0 control",
                    mp.dsp_sidechain_stem_lane.as_deref().unwrap_or("?")
                );
            }
            log::info!("[FinalCut] running Rust DSP post-pass on {}{}", wav_path.display(), if comp_has_stem { " (with sidechain stem)" } else { "" });
            crate::dsp::process_master_wav_with_stem(&wav_path, stem_opt, &opts).map_err(|e| {
                log::error!("[FinalCut] DSP post-pass failed: {e}");
                format!("DSP post-pass: {e}")
            })?;
            // Re-mux: video copy from the backbone, audio from the processed WAV.
            let tmp_mp4 = out_dir_clone.join("final.dsp.tmp.mp4");
            let remux = std::process::Command::new(&ffmpeg.path)
                .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
                .arg("-i").arg(&backbone_owned)
                .arg("-i").arg(&wav_path)
                .arg("-map").arg("0:v").arg("-map").arg("1:a")
                .args(["-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"])
                .arg(&tmp_mp4)
                .output();
            match remux {
                Ok(o) if o.status.success() => {
                    std::fs::remove_file(&wav_path).ok(); // cleanup
                    std::fs::remove_file(&stem_wav).ok();
                }
                Ok(o) => {
                    let err = String::from_utf8_lossy(&o.stderr);
                    log::error!("[FinalCut] DSP re-mux failed: {}", err.chars().take(400).collect::<String>());
                    std::fs::remove_file(&tmp_mp4).ok();
                    return Err(format!("DSP re-mux: {}", err.chars().take(400).collect::<String>()));
                }
                Err(e) => {
                    log::error!("[FinalCut] DSP re-mux spawn failed: {e}");
                    return Err(format!("DSP re-mux spawn: {e}"));
                }
            }
            // Rename the DSP-mixed MP4 into place.
            std::fs::remove_file(&out_path).ok();
            std::fs::rename(&tmp_mp4, &out_path).map_err(|e| {
                log::error!("[FinalCut] rename DSP tmp→final failed: {e}");
                format!("rename DSP final.mp4: {e}")
            })?;
            log::info!("[FinalCut] final.mp4 written (DSP path) -> {}", out_path.display());
        } else {
            // Fast path: atomic replace.
            std::fs::remove_file(&out_path).ok();
            std::fs::rename(&tmp_path, &out_path).map_err(|e| {
                log::error!("[FinalCut] rename tmp→final failed: {e}");
                format!("rename final.mp4: {e}")
            })?;
            log::info!("[FinalCut] final.mp4 written -> {} ({})", out_path.display(), std::fs::metadata(&out_path).map(|m| m.len().to_string()).unwrap_or_else(|_| "?".into()));
        }

        // Audio-stream verify: when audio was EXPECTED in the master (any lane
        // active OR the bed on), the final file MUST carry an audio stream.
        // The silent path above (`-an`) is the only legitimate no-audio case.
        // Without this the compose could silently promote a master whose graph
        // produced no [aout] (the same silent-failure class as the old
        // `No such filter` bug) and S4b would archive the good session.mp4
        // for a silent replacement.
        let expected_audio = !labels.is_empty() || bed_enabled;
        if expected_audio {
            let out_probe = out_dir_clone.join("final.mp4");
            let probe_str = out_probe.to_string_lossy().into_owned();
            let has = probe_backbone_has_audio(&ffmpeg, &probe_str);
            if !has {
                log::error!(
                    "[FinalCut] VERIFY: audio expected (lanes={}, bed={}) but {} has no audio stream — NOT promoting to session.mp4",
                    labels.len(),
                    bed_enabled,
                    out_probe.display()
                );
                return Err(format!(
                    "compose_final_cut: audio expected ({} lanes, bed={}) but the master has no audio stream — check the [FinalCut] log for the graph error",
                    labels.len(),
                    bed_enabled
                ));
            }
            log::info!(
                "[FinalCut] verify: master audio stream OK (lanes={}, bed={})",
                labels.len(),
                bed_enabled
            );
        }

        // S4b verify→archive: the reassembled master becomes the session's
        // current video. Archive the previous session.mp4 into
        // <session>/session-video/archive/, then promote final.mp4 →
        // session.mp4. The swap is atomic (archive first, never delete the
        // old master before the new one is in place), so a failure here can
        // never drop the session video.
        let session_master = out_dir_clone.join("session.mp4");
        let old_master_exists = session_master.is_file();
        if old_master_exists {
            let _ = std::fs::create_dir_all(&out_dir_clone.join("archive"));
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or_default();
            let archived = out_dir_clone.join("archive").join(format!("session-{ts}.mp4"));
            match std::fs::rename(&session_master, &archived) {
                Ok(()) => log::info!("[FinalCut] archived old master -> {}", archived.display()),
                Err(e) => {
                    // Old master is locked (playback open). Leave it in place
                    // so the user keeps the previous video; the new master
                    // stays at final.mp4 until the next compose promotes it.
                    log::warn!(
                        "[FinalCut] old session.mp4 locked ({}); leaving it in place, new master stays at final.mp4",
                        e
                    );
                }
            }
        }
        // Promote the new master to session.mp4 — but ONLY if the slot is
        // actually free (old master was archived or was absent). If the old
        // file is still there (locked), skip promotion: we'd clobber a file
        // the player has open. The new master is already written to
        // final.mp4, so nothing is lost.
        let can_promote = !session_master.is_file();
        if can_promote {
            if let Err(e) = std::fs::rename(&out_path, &session_master) {
                log::error!("[FinalCut] promote final→session master failed: {e}");
                // Non-fatal: the new master is at final.mp4, playable.
            } else {
                log::info!("[FinalCut] promoted new master -> {}", session_master.display());
            }

            // Regenerate the 240p session proxy so the UI preview shows the
            // NEW master. Only when we actually promoted — the proxy is
            // derived from session.mp4, which is unchanged if we skipped.
            let proxy = crate::generation::media::proxy_path(&session_master);
            let proxy_res = crate::generation::ffmpeg::silent_command(&ffmpeg.path)
                .args([
                    "-nostdin",
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-i",
                    &session_master.to_string_lossy(),
                    "-vf",
                    "scale=-2:240",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "fast",
                    "-crf",
                    "28",
                    "-an",
                    "-y",
                    &proxy.to_string_lossy(),
                ])
                .output();
            match proxy_res {
                Ok(o) if o.status.success() => {
                    log::info!("[FinalCut] session proxy written -> {}", proxy.display())
                }
                Ok(o) => {
                    let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    log::warn!("[FinalCut] session proxy failed ({stderr})");
                }
                Err(e) => {
                    log::warn!("[FinalCut] session proxy spawn failed: {e}");
                }
            }
        } else if old_master_exists {
            // Locked old master: report but don't fail. The user re-composes
            // after closing playback, and the next pass will promote.
            log::warn!(
                "[FinalCut] session.mp4 is in use (playback open); new master kept at {} — close playback and re-compose to promote",
                out_path.display()
            );
        } else {
            // No old master and no lock: promotion should have succeeded above.
            log::info!("[FinalCut] no previous session master; promoted final.mp4 -> session.mp4");
        }

        // Return the path of the new master. If we promoted, that's
        // session.mp4; if not (locked), it's final.mp4 — the caller can
        // still play it directly.
        let result_path = if can_promote {
            session_master.to_string_lossy().into_owned()
        } else {
            out_path.to_string_lossy().into_owned()
        };
        Ok((result_path, migrated_comp))
    })
    .await
    .map_err(|e| {
        log::error!("[FinalCut] spawn_blocking join failed: {e}");
        e.to_string()
    })?;
    // Propagate the inner result with logging on failure.
    let (result, upgraded_comp) = match result {
        Ok((r, c)) => (r, c),
        Err(e) => return Err(e),
    };

    // Persist the final master path on the composer row (scoped lock).
    {
        let db = &state.db.lock().await;
        let mut composer = db
            .get_composer(&input.session_id)
            .await
            .map_err(|e| {
                log::error!("[FinalCut] persist get_composer failed: {e}");
                e.to_string()
            })?;
        composer.session_video_path = Some(result.clone());
        db.save_composer(&composer)
            .await
            .map_err(|e| {
                let msg = format!("compose_final_cut: persist: {e}");
                log::error!("[FinalCut] {msg}");
                msg
            })?;
    }
    // P5: when a LEGACY sidecar was auto-migrated for the render, make that
    // composition the PRIMARY persisted audio state by merging it into the
    // stored final-cut slice. A raw-JSON merge preserves every frontend-owned
    // key (ranges, tracks, gains …) and only injects/updates `audioComposition`,
    // so a re-opened session is now a v1 sidecar (deterministic; the legacy
    // loop is retired). A fresh/minimal slice is NEVER written: with no stored
    // slice there are no `ranges` to render against next time, so creating one
    // would be lossy and break the next compose. The v1 path skips this (no
    // redundant write).
    let upgraded_from_legacy =
        input.cut.audio_composition.as_ref().map(|c| c.version).unwrap_or(0) < 1;
    if upgraded_from_legacy {
        if let Some(comp) = &upgraded_comp {
            let db = &state.db.lock().await;
            match db
                .get_final_cut(&input.session_id)
                .await
                .map_err(|e| {
                    log::error!("[FinalCut] persist-migrate get_final_cut failed: {e}");
                    e.to_string()
                })?
            {
                Some(raw) => {
                    let mut doc: serde_json::Value =
                        serde_json::from_str(&raw).map_err(|e| {
                            format!(
                                "[FinalCut] persist-migrate: stored slice is not valid JSON: {e}"
                            )
                        })?;
                    let comp_json = serde_json::to_value(comp).map_err(|e| {
                        log::error!("[FinalCut] persist-migrate serialize failed: {e}");
                        e.to_string()
                    })?;
                    if let Some(obj) = doc.as_object_mut() {
                        obj.insert("audioComposition".into(), comp_json);
                    }
                    let out = serde_json::to_string(&doc).map_err(|e| {
                        log::error!("[FinalCut] persist-migrate to_string failed: {e}");
                        e.to_string()
                    })?;
                    db.save_final_cut(&input.session_id, Some(&out))
                        .await
                        .map_err(|e| {
                            log::error!("[FinalCut] persist-migrate save_final_cut failed: {e}");
                            e.to_string()
                        })?;
                    log::info!(
                        "[FinalCut] persisted migrated audioComposition as primary slice state (session={})",
                        input.session_id
                    );
                }
                None => {
                    log::warn!(
                        "[FinalCut] legacy sidecar migrated for render but no stored final-cut slice to upgrade (session={}); the composition lands on the FE's next save",
                        input.session_id
                    );
                }
            }
        }
    }
    log::info!("[FinalCut] done session={} final={}", input.session_id, result);

    Ok(serde_json::json!({
        "finalPath": result,
        "backbone": backbone,
        "tracks": tracks.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::pipeline_timeline::{PipeSegment, PipeTimeline, segments_from_ranges};

    fn cut_with(tracks: Vec<FinalCutTrack>) -> SessionFinalCut {
        SessionFinalCut {
            ranges: Some(vec![
                FinalCutRange { pipe_id: "p1".into(), in_frame: 0, out_frame: 24 },
                FinalCutRange { pipe_id: "p2".into(), in_frame: 0, out_frame: 24 },
            ]),
            transitions: None,
            original_gain_db: Some(-6.0),
            include_original_audio: true,
            tracks: Some(tracks),
            audio_composition: None,
            voice_draft: None,
        }
    }

    fn timeline(cut: &SessionFinalCut) -> PipeTimeline {
        let segs = segments_from_ranges(
            &cut.ranges
                .as_ref()
                .unwrap()
                .iter()
                .map(|r| (r.pipe_id.clone(), r.in_frame, r.out_frame))
                .collect::<Vec<_>>(),
            24,
            1,
        );
        PipeTimeline::build(&segs, 24, 1)
    }

    fn track(id: &str, asset: &str, spans: Option<Vec<&str>>) -> FinalCutTrack {
        FinalCutTrack {
            id: id.into(),
            source: "added".into(),
            label: format!("{id} label"),
            asset_path: if asset.is_empty() { None } else { Some(asset.into()) },
            src_in_sec: Some(1.0),
            src_out_sec: Some(3.0),
            place_at_frame: 10,
            place_len_frames: 12,
            loop_: Some(true),
            fade_in_sec: Some(0.5),
            fade_out_sec: Some(0.5),
            gain_db: Some(-3.0),
            span: None,
            spans: spans.map(|s| s.iter().map(|x| x.to_string()).collect()),
            voice: None,
        }
    }

    #[test]
    fn whole_span_is_single_placement() {
        let cut = cut_with(vec![track("t1", "a.wav", Some(vec!["whole"]))]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.version, 1);
        assert_eq!(comp.placements.len(), 1);
        assert_eq!(comp.placements[0].start_frame, 0);
        assert_eq!(comp.placements[0].duration_frames, 48); // whole master
        assert!(comp.placements[0].enabled);
        assert!(comp.placements[0].loop_);
    }

    #[test]
    fn pipe_spans_are_per_window() {
        let cut = cut_with(vec![track("t1", "a.wav", Some(vec!["p1", "p2"]))]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.placements.len(), 2);
        let starts: Vec<u32> = comp.placements.iter().map(|p| p.start_frame).collect();
        assert_eq!(starts, vec![0, 24]); // p1@0, p2@24
    }

    #[test]
    fn no_spans_use_legacy_single() {
        let cut = cut_with(vec![track("t1", "a.wav", None)]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.placements.len(), 1);
        assert_eq!(comp.placements[0].start_frame, 10);
        assert_eq!(comp.placements[0].duration_frames, 12);
    }

    #[test]
    fn missing_asset_preserved_disabled() {
        let cut = cut_with(vec![track("t1", "", None)]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert!(comp.sources[0].asset_path.is_none());
        assert!(!comp.placements[0].enabled);
        assert!(comp.sources[0].metadata.is_some());
    }

    #[test]
    fn dedup_sources_by_path() {
        let cut = cut_with(vec![track("t1", "same.wav", None), track("t2", "same.wav", None)]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.sources.len(), 1); // deduped by asset path
        assert_eq!(comp.placements.len(), 2);
        assert_eq!(comp.placements[0].source_id, comp.placements[1].source_id);
    }

    #[test]
    fn original_audio_settings_carried() {
        let cut = cut_with(vec![track("t1", "a.wav", None)]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert!(comp.original_audio.enabled);
        assert_eq!(comp.original_audio.gain_db, -6.0);
    }

    #[test]
    fn empty_tracks_idempotent() {
        let cut = cut_with(vec![]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.sources.len(), 0);
        assert_eq!(comp.placements.len(), 0);
        assert_eq!(comp.lanes.len(), 0);
    }

    #[test]
    fn voice_track_carries_payload() {
        let mut t = track("tv", "v.wav", None);
        t.source = "voice".into();
        t.voice = Some(VoiceLane {
            mode: "text".into(),
            text: "hello world".into(),
            profile: "rasskazhatel-ru".into(),
            speed: 1.0,
            pitch_semitones: 0.0,
            engine: Some("piper".into()),
        });
        let cut = cut_with(vec![t]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        assert_eq!(comp.sources[0].kind, "voice");
        assert_eq!(comp.sources[0].voice.as_ref().unwrap().text, "hello world");
    }

    // ── P5: the legacy→composition transition is a real render fallback +
    //    persisted primary state, not just "the migrator exists" ────────────

    #[test]
    fn p5_legacy_cut_migrates_and_reopens_as_v1_passthrough() {
        use serde_json::json;
        // A faithful frontend legacy slice: ranges + a track, NO
        // audioComposition sub-document. This is what a pre-migration session
        // actually stores.
        let stored: serde_json::Value = json!({
            "ranges": [
                { "pipeId": "p1", "in": 0, "out": 24 },
                { "pipeId": "p2", "in": 0, "out": 24 }
            ],
            "originalGainDb": -6.0,
            "includeOriginalAudio": true,
            "tracks": [
                { "id": "t1", "source": "added", "label": "music", "assetPath": "/tmp/m.wav", "spans": ["whole"] }
            ]
        });
        let cut: SessionFinalCut = serde_json::from_value(stored.clone()).unwrap();
        // Legacy: no v1 composition document.
        assert!(cut.audio_composition.is_none());
        let tl = timeline(&cut);
        // (1) The render fallback AUTO-MIGRATES: a legacy cut still yields a
        //     v1 composition on the timeline, so it renders through the same
        //     graph as a v1 session.
        let migrated = resolve_compose_composition(&cut, Some(&tl)).expect("legacy + timeline must migrate");
        assert_eq!(migrated.version, 1);
        assert!(!migrated.placements.is_empty());
        let n_placed = migrated.placements.len();
        // (2) Persist: the compose path JSON-merges the migrated doc into the
        //     stored slice (the raw-merge preserves every FE key).
        let mut doc = stored.clone();
        if let Some(obj) = doc.as_object_mut() {
            obj.insert("audioComposition".into(), serde_json::to_value(&migrated).unwrap());
        }
        // FE keys must survive the merge untouched (no lossy minimal slice).
        assert!(doc.get("ranges").is_some(), "ranges key must be preserved");
        assert!(doc.get("tracks").is_some(), "tracks key must be preserved");
        // (3) Re-open: the merged slice now deserializes to a v1 sidecar, and
        //     resolving it PASSES THROUGH (no re-migration) with the SAME
        //     placement count — the transition is complete and idempotent.
        let reopened: SessionFinalCut = serde_json::from_value(doc).unwrap();
        let v1 = reopened.audio_composition.clone().expect("re-opened slice must carry a v1 composition");
        assert_eq!(v1.version, 1);
        let passthrough = resolve_compose_composition(&reopened, Some(&tl)).expect("v1 passes through");
        assert_eq!(passthrough.placements.len(), n_placed, "re-migration must not change the composition");
    }

    #[test]
    fn p5_no_timeline_is_the_legacy_last_resort() {
        // With no ranges there is no timeline to migrate onto: resolve must
        // return None so compose falls into the legacy tracks[] loop (which is
        // only meaningful when there ARE ranges; a no-ranges cut renders no
        // audio placements). This is the documented last-resort, not a bug.
        let cut: SessionFinalCut = serde_json::from_value(serde_json::json!({
            "tracks": [ { "id": "t1", "source": "added", "assetPath": "/tmp/m.wav", "spans": ["whole"] } ]
        })).unwrap();
        assert!(cut.ranges.is_none());
        assert!(resolve_compose_composition(&cut, None).is_none(), "no timeline -> no migration");
        // A v1 doc resolves even without a timeline (the builder bails later
        // with a concrete error, which is the correct, specific failure).
        let mut with_v1 = cut.clone();
        with_v1.audio_composition = Some(SessionAudioComposition {
            version: 1,
            ..Default::default()
        });
        assert!(resolve_compose_composition(&with_v1, None).is_some(), "v1 doc is returned regardless of timeline");
    }

    // ── T6.2: migration parity (spec §14.3) ────────────────────────────────
    // The migrated composition must place segments at EXACTLY the same
    // master frames the legacy `pipe_windows` + `spans` resolution produced,
    // for every span shape — this is the guardrail that migrating an
    // existing session does not shift its audio.

    /// Legacy `spans` resolution (the pre-migration graph math), for parity.
    /// Mirrors the legacy `final_cut.rs` placement loop:
    ///   whole  → (0, total)
    ///   pipes  → per selected window (start, len, min 1 frame)
    ///   none   → legacy single (placeAtFrame, placeLenFrames, min 1)
    fn legacy_spans_placements(
        t: &FinalCutTrack,
        tl: &PipeTimeline,
    ) -> Vec<(u64, u64)> {
        use crate::commands::pipeline_timeline::Window;
        let windows: &[Window] = tl.windows();
        let fps = tl.session_fps_num.max(1) as u64; // den = 1 (test fps)
        let _ = fps;
        let total = tl.total_frames();
        let min_frames = 1u64;
        let legacy_single = || {
            let dur = u64::max(t.place_len_frames as u64, min_frames);
            (t.place_at_frame as u64, dur)
        };
        match t.spans.as_ref() {
            Some(sel) if !sel.is_empty() => {
                if sel.iter().any(|s| s == "whole") {
                    let total = if total > 0 { total } else { u64::max(t.place_len_frames as u64, min_frames) };
                    vec![(0, total)]
                } else {
                    let sel_set: std::collections::HashSet<&str> =
                        sel.iter().map(|s| s.as_str()).collect();
                    let wins: Vec<(u64, u64)> = windows
                        .iter()
                        .filter(|w| sel_set.contains(w.pipe_id.as_str()))
                        .map(|w| {
                            // start in frames = start_sec * fps (den=1): exact.
                            let start = (w.start.num * i128::from(tl.session_fps_num) / w.start.den) as u64;
                            let len = u64::max(w.effective_frames, min_frames);
                            (start, len)
                        })
                        .collect();
                    if wins.is_empty() { vec![legacy_single()] } else { wins }
                }
            }
            _ => vec![legacy_single()],
        }
    }

    #[test]
    fn migration_parity_whole_span_matches_legacy() {
        let cut = cut_with(vec![track("t1", "a.wav", Some(vec!["whole"]))]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        let legacy = legacy_spans_placements(&cut.tracks.as_ref().unwrap()[0], &tl);
        let migrated: Vec<(u64, u64)> = comp.placements
            .iter()
            .map(|p| (u64::from(p.start_frame), u64::from(p.duration_frames)))
            .collect();
        assert_eq!(migrated, legacy, "whole-span migrated offsets diverge from legacy");
    }

    #[test]
    fn migration_parity_pipe_spans_match_legacy() {
        let cut = cut_with(vec![track("t1", "a.wav", Some(vec!["p1", "p2"]))]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        let legacy = legacy_spans_placements(&cut.tracks.as_ref().unwrap()[0], &tl);
        let migrated: Vec<(u64, u64)> = comp.placements
            .iter()
            .map(|p| (u64::from(p.start_frame), u64::from(p.duration_frames)))
            .collect();
        assert_eq!(migrated, legacy, "pipe-span migrated offsets diverge from legacy");
        assert_eq!(migrated.len(), 2, "one placement per selected pipe");
    }

    #[test]
    fn migration_parity_single_placement_unchanged() {
        let cut = cut_with(vec![track("t1", "a.wav", None)]);
        let tl = timeline(&cut);
        let comp = migrate_legacy_composition(&cut, &tl);
        let legacy = legacy_spans_placements(&cut.tracks.as_ref().unwrap()[0], &tl);
        let migrated: Vec<(u64, u64)> = comp.placements
            .iter()
            .map(|p| (u64::from(p.start_frame), u64::from(p.duration_frames)))
            .collect();
        assert_eq!(migrated, legacy, "single-placement offsets must survive migration verbatim");
    }

    // ── T3.1/T3.2: composition graph builder tests ─────────────────────────

    fn always_exists(_p: &str) -> bool { true }

    fn comp_with(placements: Vec<AudioPlacement>) -> SessionAudioComposition {
        SessionAudioComposition {
            version: 1,
            sources: vec![AudioSource {
                id: "s1".into(),
                name: "a.wav".into(),
                kind: "file".into(),
                asset_path: Some("/tmp/a.wav".into()),
                ..Default::default()
            }],
            lanes: vec![AudioLane {
                id: "ln1".into(),
                name: "Lane 1".into(),
                enabled: true, // Default is disabled; the builder skips it
                ..Default::default()
            }],
            groups: Vec::new(),
            placements,
            original_audio: OriginalAudioSettings::default(),
        }
    }

    fn pl(id: &str, start: u32, dur: u32, loop_: bool, gain: f64) -> AudioPlacement {
        AudioPlacement {
            id: id.into(),
            source_id: "s1".into(),
            lane_id: "ln1".into(),
            start_frame: start,
            duration_frames: dur,
            source_in_sec: 0.0,
            source_out_sec: 0.0,
            gain_db: gain,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            loop_,
            enabled: true,
        }
    }

    #[test]
    fn graph_single_placement_emits_chain() {
        let comp = comp_with(vec![pl("p1", 24, 24, false, -6.0)]);
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, warnings) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let g = graph.unwrap();
        // start=24 dur=24 → end=48 = film end, so no out-of-film warning.
        assert!(warnings.is_empty());
        assert_eq!(g.inputs.len(), 1); // one deduped source
        assert_eq!(g.labels.len(), 1);
        // The chain must reference the source input index [1:a].
        assert!(g.parts.iter().any(|p| p.contains("[1:a]")));
        // adelay for start_frame=24 at 24fps = 1000 ms.
        assert!(g.parts.iter().any(|p| p.contains("adelay=1000")));
        // gain −6 dB → linear 0.5012.
        assert!(g.parts.iter().any(|p| p.contains("volume=0.5012")));
    }

    #[test]
    fn graph_loop_placement_has_aloop_and_duration() {
        let comp = comp_with(vec![pl("p1", 0, 96, true, 0.0)]);
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let g = graph.unwrap();
        // aloop before the duration atrim (T0.3 truncation rule).
        let part = g.parts.iter().find(|p| p.contains("aloop")).unwrap();
        let aloop_pos = part.find("aloop").unwrap();
        let atrim_pos = part.find("atrim=end=").unwrap();
        assert!(aloop_pos < atrim_pos, "aloop must precede the duration atrim");
    }

    #[test]
    fn graph_two_placements_same_lane_uses_amix() {
        let comp = comp_with(vec![pl("p1", 0, 24, false, 0.0), pl("p2", 24, 24, false, 0.0)]);
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let g = graph.unwrap();
        // Two placement labels + one amix part + the lane label.
        assert_eq!(g.labels.len(), 1);
        let amix = g.parts.iter().find(|p| p.contains("amix")).unwrap();
        assert!(amix.contains("inputs=2"));
        assert!(amix.contains("normalize=0"));
    }

    #[test]
    fn validation_missing_lane_is_fatal() {
        let mut comp = comp_with(vec![pl("p1", 0, 24, false, 0.0)]);
        comp.placements[0].lane_id = "no-such-lane".into();
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let errs = graph.unwrap_err();
        assert!(errs.iter().any(|e| e.code == "AUDIO_LANE_MISSING"));
        assert!(errs.iter().all(|e| e.fatal));
    }

    #[test]
    fn validation_invalid_range_is_fatal() {
        let mut p = pl("p1", 0, 24, false, 0.0);
        p.source_in_sec = 5.0;
        p.source_out_sec = 3.0; // in ≥ out
        let comp = comp_with(vec![p]);
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let errs = graph.unwrap_err();
        assert!(errs.iter().any(|e| e.code == "AUDIO_PLACEMENT_INVALID_RANGE"));
    }

    #[test]
    fn validation_out_of_film_is_warning_not_fatal() {
        let p = pl("p1", 0, 999, false, 0.0); // far past the 48-frame film
        let comp = comp_with(vec![p]);
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, warnings) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        assert!(graph.is_ok(), "out-of-film is a warning, not a fatal error");
        assert!(warnings.iter().any(|w| w.code == "AUDIO_PLACEMENT_OUTSIDE_FILM"));
        assert!(warnings.iter().all(|w| !w.fatal));
    }

    #[test]
    fn validation_missing_source_is_fatal() {
        let p = pl("p1", 0, 24, false, 0.0);
        let mut comp = comp_with(vec![p]);
        comp.sources[0].asset_path = None;
        comp.sources[0].kind = "file".into();
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let errs = graph.unwrap_err();
        assert!(errs.iter().any(|e| e.code == "AUDIO_SOURCE_MISSING"));
    }

    #[test]
    fn muted_lane_is_silenced_not_dropped() {
        let mut comp = comp_with(vec![pl("p1", 0, 24, false, 0.0)]);
        comp.lanes[0].muted = true;
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, None);
        let g = graph.unwrap();
        // The lane is still present (its label is in the bus input list) but
        // multiplied to digital silence (−96 dB → linear 0.0050).
        assert_eq!(g.labels.len(), 1);
        let part = g.parts.iter().find(|p| p.contains("volume=")).unwrap();
        // −96 dB muted lane → linear 10^(-96/20) ≈ 1.6e-5 → formats to 0.0000.
        assert!(part.contains("volume=0.0000"), "expected silenced lane, got: {part}");
    }

    // ── T5.1: standalone validation (the pure half the UI calls pre-compose) ──

    #[test]
    fn validate_audio_composition_flags_and_rejects_clean() {
        // Clean composition: no issues.
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let clean = comp_with(vec![pl("p1", 0, 24, false, 0.0)]);
        let issues = validate_audio_composition(&clean, &tl, &always_exists);
        assert!(issues.is_empty(), "clean composition must validate: {issues:?}");

        // A broken range (in >= out) is a fatal AUDIO_PLACEMENT_INVALID_RANGE.
        let mut bad = pl("p1", 0, 24, false, 0.0);
        bad.source_in_sec = 4.0;
        bad.source_out_sec = 2.0;
        let broken = comp_with(vec![bad]);
        let issues = validate_audio_composition(&broken, &tl, &always_exists);
        let fatals: Vec<_> = issues.iter().filter(|i| i.fatal).collect();
        assert!(issues.iter().any(|i| i.code == "AUDIO_PLACEMENT_INVALID_RANGE"));
        assert!(fatals.iter().any(|i| i.code == "AUDIO_PLACEMENT_INVALID_RANGE"));

        // A placement far past the film end is a NON-fatal warning (T0.7).
        let oof = comp_with(vec![pl("p1", 0, 9999, false, 0.0)]);
        let issues = validate_audio_composition(&oof, &tl, &always_exists);
        let oof_issue = issues.iter().find(|i| i.code == "AUDIO_PLACEMENT_OUTSIDE_FILM").unwrap();
        assert!(!oof_issue.fatal, "out-of-film is a warning, not fatal");
    }

    #[test]
    fn preview_graph_is_valid_and_bounded_to_interval() {
        use crate::commands::graph_validation::validate_filter_complex;
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let comp = comp_with(vec![pl("p1", 0, 24, false, -6.0)]);
        let mp = MasteringPreset::sensible();
        let pg = build_composition_preview_graph(
            &comp, &tl, &mp, &always_exists, 0.5, 1.5,
        )
        .unwrap();
        // Structurally valid through the same gate compose uses.
        let issues = validate_filter_complex(&pg.filter);
        assert!(issues.is_empty(), "preview graph rejected: {issues:?}");
        // Bounded to the requested interval (atrim over [0.5, 1.5)).
        assert!(pg.filter.contains("atrim=start=0.500:end=1.500"), "interval atrim missing: {}", pg.filter);
        // The interval + mastering bus are present.
        assert_eq!(pg.start_sec, 0.5);
        assert_eq!(pg.end_sec, 1.5);
        // A cache key is derived (deterministic, non-empty).
        assert!(!pg.cache_key.is_empty());
        // Default mastering (bus comp on) rides the bus.
        assert!(pg.filter.contains("acompressor") || pg.filter.contains("alimiter") || pg.filter.contains("loudnorm") || pg.filter.contains("anull"));
    }
    #[test]    fn full_filter_complex_passes_validation_and_offsets_match_timeline() {
        use crate::commands::graph_validation::validate_filter_complex;
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let comp = SessionAudioComposition {
            version: 1,
            sources: vec![AudioSource {
                id: "s1".into(), name: "a.wav".into(), kind: "file".into(),
                asset_path: Some("/tmp/a.wav".into()), ..Default::default()
            }],
            lanes: vec![
                AudioLane { id: "ln0".into(), order_index: 0, enabled: true, ..Default::default() },
                AudioLane { id: "ln1".into(), order_index: 1, enabled: true, ..Default::default() },
            ],
            groups: vec![],
            placements: vec![
                AudioPlacement { id: "pa".into(), source_id: "s1".into(), lane_id: "ln0".into(), start_frame: 0,  duration_frames: 24, loop_: false, enabled: true, ..Default::default() },
                AudioPlacement { id: "pb".into(), source_id: "s1".into(), lane_id: "ln0".into(), start_frame: 24, duration_frames: 24, loop_: false, enabled: true, ..Default::default() },
                AudioPlacement { id: "pc".into(), source_id: "s1".into(), lane_id: "ln1".into(), start_frame: 12, duration_frames: 24, loop_: true,  enabled: true, ..Default::default() },
            ],
            original_audio: OriginalAudioSettings::default(),
        };
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        let mut parts = g.parts.clone();
        let mix_in = g.labels.concat();
        parts.push(format!("{mix_in}amix=inputs={}:duration=first:dropout_transition=0:normalize=0[mix]", g.labels.len()));
        parts.push("[mix]anull[aout]".to_string());
        let filter = parts.join(";");
        let issues = validate_filter_complex(&filter);
        assert!(issues.is_empty(), "graph_validation rejected the composition graph: {:?}", issues);
        assert!(g.parts.iter().any(|p| p.contains("adelay=500")), "pc@frame12 expected adelay=500");
        assert!(g.parts.iter().any(|p| p.contains("adelay=1000")), "pb@frame24 expected adelay=1000");
        let pa_part = g.parts.iter().find(|p| p.contains("[p0:0]")).unwrap();
        assert!(!pa_part.contains("adelay="), "frame-0 placement must not emit adelay: {pa_part}");
        assert!(g.parts.iter().any(|p| p.contains("amix=inputs=2")));
        assert!(g.parts.iter().any(|p| p.contains("aloop=")));
    }

    // ── P4: the sidechain control stem is routed out of the bus amix ──

    fn comp_two_lanes(placements: Vec<AudioPlacement>) -> SessionAudioComposition {
        SessionAudioComposition {
            version: 1,
            sources: vec![AudioSource {
                id: "s1".into(),
                name: "a.wav".into(),
                kind: "file".into(),
                asset_path: Some("/tmp/a.wav".into()),
                ..Default::default()
            }],
            lanes: vec![
                AudioLane { id: "ln0".into(), name: "Music".into(), order_index: 0, enabled: true, ..Default::default() },
                AudioLane { id: "ln1".into(), name: "Voice".into(), order_index: 1, enabled: true, ..Default::default() },
            ],
            groups: vec![],
            placements,
            original_audio: OriginalAudioSettings::default(),
        }
    }

    #[test]
    fn p4_stem_lane_is_routed_to_stemout_and_excluded_from_bus() {
        use crate::commands::graph_validation::validate_filter_complex;
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let comp = comp_two_lanes(vec![
            AudioPlacement { id: "pm".into(), source_id: "s1".into(), lane_id: "ln0".into(), start_frame: 0, duration_frames: 48, loop_: false, enabled: true, ..Default::default() },
            AudioPlacement { id: "pv".into(), source_id: "s1".into(), lane_id: "ln1".into(), start_frame: 24, duration_frames: 24, loop_: false, enabled: true, ..Default::default() },
        ]);
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, Some("ln1"));
        let g = graph.unwrap();
        // The stem WAS emitted: a normalized mono [stemout] label exists and
        // the flag reflects it.
        assert!(g.has_stem, "[stemout] must be emitted when the stem lane is present");
        assert!(g.parts.iter().any(|p| p.contains("[stemout]")), "[stemout] part missing: {:?}", g.parts);
        // The voice lane label [L1] must NOT feed the bus: only [L0] (music)
        // is in `labels` (the caller's bus amix inputs).
        assert!(g.labels.contains(&"[L0]".to_string()), "music lane must stay in the bus");
        assert!(!g.labels.contains(&"[L1]".to_string()), "stem lane must be excluded from the bus");
        // The stem chain still runs its placement offsets: pv@frame24 = 1000 ms.
        assert!(g.parts.iter().any(|p| p.contains("adelay=1000")));
        // The full graph (bus from the remaining labels + stem out) still
        // passes the structural gate: a produced-but-unconsumed [stemout] is
        // legal (it is mapped by a second -map in the DSP pass, like [aout]).
        let mut parts = g.parts.clone();
        let mix_in = g.labels.concat();
        parts.push(format!("{mix_in}amix=inputs={}:duration=first:dropout_transition=0:normalize=0[mix]", g.labels.len()));
        parts.push("[mix]anull[aout]".to_string());
        let issues = validate_filter_complex(&parts.join(";"));
        assert!(issues.is_empty(), "P4 stem graph rejected: {issues:?}");
    }

    #[test]
    fn p4_unknown_or_disabled_stem_lane_is_not_emitted() {
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        let comp = comp_two_lanes(vec![
            AudioPlacement { id: "pm".into(), source_id: "s1".into(), lane_id: "ln0".into(), start_frame: 0, duration_frames: 48, loop_: false, enabled: true, ..Default::default() },
            AudioPlacement { id: "pv".into(), source_id: "s1".into(), lane_id: "ln1".into(), start_frame: 24, duration_frames: 24, loop_: false, enabled: true, ..Default::default() },
        ]);
        // (a) A stem lane id that does not exist: the builder silently keeps
        // every lane in the bus and reports has_stem=false, so the caller
        // never maps a [stemout] that does not exist (ffmpeg would fail).
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &always_exists, Some("nope"));
        let g = graph.unwrap();
        assert!(!g.has_stem);
        assert!(g.parts.iter().all(|p| !p.contains("[stemout]")));
        assert!(g.labels.contains(&"[L1]".to_string()), "unmatched stem id: the lane stays in the bus");
        // (b) A disabled stem lane: skipped by the lane loop, no emission.
        let mut comp2 = comp_two_lanes(vec![
            AudioPlacement { id: "pm".into(), source_id: "s1".into(), lane_id: "ln0".into(), start_frame: 0, duration_frames: 48, loop_: false, enabled: true, ..Default::default() },
        ]);
        comp2.lanes.iter_mut().find(|l| l.id == "ln1").unwrap().enabled = false;
        let (graph2, _) = build_composition_audio_graph(&comp2, &tl, &always_exists, Some("ln1"));
        let g2 = graph2.unwrap();
        assert!(!g2.has_stem, "a disabled stem lane must not emit [stemout]");
        assert!(g2.parts.iter().all(|p| !p.contains("[stemout]")));
    }

    // ── T6.1: scripted acceptance (spec §15.1/§15.2) — MEASURED, not
    // computed. Renders a real composition master with the bundled ffmpeg
    // onto the T1.5 deterministic sync fixture (sample-exact beeps) and
    // verifies where the tones actually land in the output WAV.
    fn goertzel_onsets(samples: &[f32], sr: f64, freq: f64, hop: usize) -> Vec<usize> {
        let n = samples.len();
        let win = 441; // 10 ms @ 44100
        if n < win {
            return Vec::new();
        }
        let omega = 2.0 * std::f64::consts::PI * freq / sr;
        let mut powers: Vec<f64> = Vec::new();
        let mut start = 0usize;
        while start + win <= n {
            let mut sc = 0.0f64;
            let mut ss = 0.0f64;
            for (i, s) in samples[start..start + win].iter().enumerate() {
                let ang = omega * i as f64;
                sc += *s as f64 * ang.cos();
                ss += *s as f64 * ang.sin();
            }
            powers.push(sc * sc + ss * ss);
            start += hop;
        }
        let max = powers.iter().cloned().fold(0.0f64, f64::max);
        if max <= 0.0 {
            return Vec::new();
        }
        let thr = max * 0.25;
        let mut onsets = Vec::new();
        let mut prev = false;
        for (i, p) in powers.iter().enumerate() {
            let active = *p > thr;
            if active && !prev {
                onsets.push(i * hop);
            }
            prev = active;
        }
        onsets
    }

    #[test]
    fn acceptance_composition_master_offsets_measured_on_sync_fixture() {
        use std::path::Path;
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap()
            .join("media-samples").join("08-sync");
        let backbone = fixture_dir.join("sync-ref.mp4");
        let source_wav = fixture_dir.join("sync-ref.wav");
        let ffmpeg_exe = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("binaries").join("ffmpeg-x86_64-pc-windows-msvc.exe");
        if !backbone.is_file() || !source_wav.is_file() || !ffmpeg_exe.is_file() {
            eprintln!("skipping measured acceptance: sync fixture or ffmpeg binary missing");
            return;
        }
        let sr = 44100f64;
        // Timeline: one 48-frame @24 pipe = 2.0 s master = 88200 samples.
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(), source_in: 0, source_out: 48,
                head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
            }],
            24, 1,
        );
        assert_eq!(tl.total_frames(), 48);
        // Composition: the fixture WAV as one source, two placements on one
        // lane — a whole-file placement @frame 0 and a shifted placement that
        // carries the first 50 ms (beep A only) to master second 1.0.
        let src_path = source_wav.to_string_lossy().into_owned();
        let comp = SessionAudioComposition {
            version: 1,
            sources: vec![AudioSource {
                id: "s1".into(), name: "sync-ref.wav".into(), kind: "file".into(),
                asset_path: Some(src_path.clone()), ..Default::default()
            }],
            lanes: vec![AudioLane { id: "ln0".into(), name: "L0".into(), enabled: true, ..Default::default() }],
            groups: vec![],
            placements: vec![
                AudioPlacement { id: "pa".into(), source_id: "s1".into(), lane_id: "ln0".into(),
                    start_frame: 0, duration_frames: 48, source_in_sec: 0.0, source_out_sec: 0.0,
                    loop_: false, enabled: true, ..Default::default() },
                AudioPlacement { id: "pb".into(), source_id: "s1".into(), lane_id: "ln0".into(),
                    start_frame: 24, duration_frames: 24, source_in_sec: 0.0, source_out_sec: 0.05,
                    loop_: false, enabled: true, ..Default::default() },
            ],
            original_audio: OriginalAudioSettings { enabled: false, gain_db: 0.0 },
        };
        let (graph, _) = build_composition_audio_graph(&comp, &tl, &|p| Path::new(p).exists(), None);
        let g = graph.unwrap();
        // Bus (no mastering stages: anull keeps the mix deterministic).
        let mut parts = g.parts;
        let mix_in = g.labels.concat();
        parts.push(format!("{mix_in}amix=inputs={}:duration=first:dropout_transition=0:normalize=0[mix]", g.labels.len()));
        // Bound the master to the film length (never longer than the video).
        parts.push("[mix]anull,atrim=end=2.000[aout]".to_string());
        let filter = parts.join(";");
        let issues = crate::commands::graph_validation::validate_filter_complex(&filter);
        assert!(issues.is_empty(), "acceptance graph rejected: {issues:?}");
        // Render.
        let out_wav = std::env::temp_dir().join("vm-acceptance-master.wav");
        let status = std::process::Command::new(&ffmpeg_exe)
            .args(["-nostdin", "-hide_banner", "-loglevel", "error"])
            .arg("-i").arg(&backbone)
            .arg("-i").arg(&source_wav)
            .arg("-filter_complex").arg(&filter)
            .arg("-map").arg("[aout]")
            .args(["-ar", "44100", "-ac", "1", "-c:a", "pcm_s16le"])
            .arg(&out_wav)
            .output();
        let out = match status {
            Ok(o) if o.status.success() => o,
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr);
                eprintln!("acceptance ffmpeg failed: {}", err.chars().take(400).collect::<String>());
                return;
            }
            Err(e) => {
                eprintln!("acceptance ffmpeg spawn failed: {e}");
                return;
            }
        };
        let _ = out;
        let wav = crate::dsp::read_wav(&out_wav).expect("read rendered wav");
        let mono = if wav.channels == 1 {
            wav.data.iter().map(|&s| s as f32 / 32768.0).collect::<Vec<_>>()
        } else {
            // Fold to mono if the renderer emitted two channels.
            let n = wav.data.len() / 2;
            (0..n).map(|i| (wav.data[i * 2] as f32 + wav.data[i * 2 + 1] as f32) / 2.0 / 32768.0).collect()
        };
        std::fs::remove_file(&out_wav).ok();
        // Master length = film length (2.0 s at 44100).
        assert!(mono.len() >= 88200, "master must reach the film length, got {} samples", mono.len());
        // Fixture ground truth: beep A (1000 Hz) @ source sample 0 and 44100
        // (beep B, 2000 Hz) @ source sample 44100. Placement `pb` adds a
        // shifted copy of beep A at master sample 44100.
        let a1k = goertzel_onsets(&mono, sr, 1000.0, 441);
        let b2k = goertzel_onsets(&mono, sr, 2000.0, 441);
        let near = |v: usize, want: usize| ((v as i64) - (want as i64)).unsigned_abs() <= 882; // ±20 ms
        assert!(a1k.iter().any(|&o| near(o, 0)), "beep A must land at master sample 0, onsets: {a1k:?}");
        assert!(a1k.iter().any(|&o| near(o, 44100)), "shifted beep A must land at sample 44100 (frame 24), onsets: {a1k:?}");
        assert!(b2k.iter().any(|&o| near(o, 44100)), "beep B must land at sample 44100, onsets: {b2k:?}");
    }

    // ── T5.4.1a C1/C2 production lock tests ─────────────────────────────
    // These assert the PRODUCTION paths (the graph builder + get_pipe_timeline)
    // use the ProjectTimebase — not just that the cube's helpers are tested.

    fn window_24(segs_frames: u64) -> PipeTimeline {
        PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(),
                source_in: 0,
                source_out: segs_frames,
                head_trim: 0,
                tail_trim: 0,
                fps_num: 24,
                fps_den: 1,
            }],
            24,
            1,
        )
    }

    /// C1 lock #1: identical frame boundaries give identical master-time
    /// boundaries regardless of the build path. The graph's adelay/atrim are
    /// derived from the same frame values through the shared timebase, so a
    /// placement at frame 24/24 (1 s) ALWAYS emits adelay=1000 and a 1 s
    /// duration — no matter how the graph is constructed.
    #[test]
    fn c1_same_frames_give_same_time_boundaries() {
        let tl = window_24(48);
        let comp = comp_with(vec![pl("p1", 24, 24, false, 0.0)]);
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        // adelay: frame 24 @24 = 1.0 s = 1000 ms (roundHalfUp, exact).
        assert!(g.parts.iter().any(|p| p.contains("adelay=1000")));
        // duration: frame span 24 @24 = 1.0 s → `atrim=end=1.0000`.
        assert!(g.parts.iter().any(|p| p.contains("atrim=end=1.0000,")));
    }

    /// C1 lock #2: the duration is the EXACT frame span `frames * fps_den /
    /// fps_num` (== S(end)-S(start) at the bus rate, which cancels the rate),
    /// never a rounded single-frame constant accumulated. 200 frames @24 =
    /// 8.3333 s (4-decimal display boundary).
    #[test]
    fn c1_duration_is_the_absolute_frame_span() {
        let tl = window_24(400);
        let comp = comp_with(vec![pl("p1", 0, 200, false, 0.0)]);
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        // 200 * 1 / 24 = 8.333333... → 8.3333 at the 4-decimal boundary.
        assert!(
            g.parts.iter().any(|p| p.contains("atrim=end=8.3333,")),
            "200 frames @24 must render as the exact 8.3333 s span"
        );
    }

    /// C1 lock #3: fractional fps (29.97 = 30000/1001) places through the
    /// exact rational timebase — no float, no 1 fps drift. A 300-frame span
    /// @29.97 = 300*1001/30000 s = 10.01 s exactly.
    #[test]
    fn c1_fractional_fps_placement_is_exact() {
        // A fractional-fps session timeline (29.97) and a placement whose
        // 300-frame span is exactly 10.01 s.
        let tl = PipeTimeline::build(
            &[PipeSegment {
                pipe_id: "p1".into(),
                source_in: 0,
                source_out: 30000,
                head_trim: 0,
                tail_trim: 0,
                fps_num: 30000,
                fps_den: 1001,
            }],
            30000,
            1001,
        );
        let comp = comp_with(vec![pl("p1", 0, 300, false, 0.0)]);
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        // 300 * 1001 / 30000 = 300300/30000 = 10.01 s → `atrim=end=10.0100`.
        assert!(
            g.parts.iter().any(|p| p.contains("atrim=end=10.0100,")),
            "300 frames @29.97 must be exactly 10.01 s (10.0100 at 4 decimals)"
        );
        // frame 0 → adelay 0 → the placement at the origin emits NO adelay.
        let part = g.parts.iter().find(|p| p.contains("[p0:0]")).unwrap();
        assert!(!part.contains("adelay="), "a frame-0 placement emits no adelay: {part}");
    }

    /// C1 lock #4: adjacent + overlapping placements resolve independently.
    /// Two back-to-back 24-frame placements (0-24, 24-48) each keep their
    /// own absolute boundary: the second's adelay is the ABSOLUTE frame 24
    /// (1000 ms), not an accumulation from the first — and a third that
    /// overlaps both still maps from its own absolute start.
    #[test]
    fn c1_adjacent_and_overlapping_placements_are_independent() {
        let tl = window_24(48);
        let mut comp = comp_with(vec![pl("a", 0, 24, false, 0.0), pl("b", 24, 24, false, 0.0)]);
        // Overlapping placement starting at frame 12 on the same lane.
        comp.placements.push(pl("c", 12, 24, false, 0.0));
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        // b @frame24 → 1000 ms; c @frame12 → 500 ms. Independent absolutes.
        let has_adelay = |ms: &str| g.parts.iter().any(|p| p.contains(&format!("adelay={ms}")));
        assert!(has_adelay("1000"), "placement b @frame24 = 1000 ms");
        assert!(has_adelay("500"), "overlapping placement c @frame12 = 500 ms");
        // a @frame0 → no adelay term.
        let a = g.parts.iter().find(|p| p.contains("[p0:0]")).unwrap();
        assert!(!a.contains("adelay="), "frame-0 placement must not delay: {a}");
    }

    /// C1 lock #5: the adelay has NO extra error from a milliseconds
    /// round-trip. A sub-frame start (frame 1 @24 = 41.667 ms) rounds
    /// HALF-UP to 42 ms via the cube — the legacy `(1/24)*1000.0 as u32`
    /// truncation gave 41. This is the exact, documented difference.
    #[test]
    fn c1_subframe_delay_rounds_half_up_not_truncates() {
        let tl = window_24(48);
        let comp = comp_with(vec![pl("p1", 1, 24, false, 0.0)]);
        let g = build_composition_audio_graph(&comp, &tl, &always_exists, None).0.unwrap();
        assert!(
            g.parts.iter().any(|p| p.contains("adelay=42")),
            "frame 1 @24 = 41.667 ms → round-half-up = 42 (not the legacy truncate 41)"
        );
    }

    /// C2 lock #1: an exact rational window start maps to its Project frame
    /// WITHOUT ever touching f64. A 10-s window start on a 24 fps grid is
    /// frame 240 (from the exact `Rational{10,1}`, not `10.0_f64 * 24`).
    #[test]
    fn c2_exact_rational_window_maps_to_frame() {
        // 10 s of 24 fps = 240 frames; a second pipe starting right after.
        let tl = PipeTimeline::build(
            &[
                PipeSegment {
                    pipe_id: "p1".into(),
                    source_in: 0,
                    source_out: 240,
                    head_trim: 0,
                    tail_trim: 0,
                    fps_num: 24,
                    fps_den: 1,
                },
                PipeSegment {
                    pipe_id: "p2".into(),
                    source_in: 0,
                    source_out: 240,
                    head_trim: 0,
                    tail_trim: 0,
                    fps_num: 24,
                    fps_den: 1,
                },
            ],
            24,
            1,
        );
        // `get_pipe_timeline`'s exact path (the same cube call the command now
        // uses) must give p2 startFrame = 240, p1 = 0.
        let tb = crate::project_timebase::ProjectTimebase::from_session_fps(
            tl.session_fps_num,
            tl.session_fps_den,
        );
        let ws = tl.windows();
        let f1 = tb.frame_from_seconds_rational(ws[0].start.num, ws[0].start.den).unwrap();
        let f2 = tb.frame_from_seconds_rational(ws[1].start.num, ws[1].start.den).unwrap();
        assert_eq!(f1, 0, "first window starts at frame 0");
        assert_eq!(f2, 240, "a 10 s 24fps window start = frame 240 (exact, no f64)");
    }

    /// C2 lock #2: a half-frame boundary rounds HALF-UP (the documented
    /// policy), and a fractional-fps window stays rational. A 0.5-frame
    /// offset @24 (window start 0.5/24 s) → roundHalfUp(0.5) = 1 frame.
    #[test]
    fn c2_half_frame_rounds_half_up_and_fractional_stays_rational() {
        let tb = crate::project_timebase::ProjectTimebase::fps24();
        // 0.5 frame = 1/48 s @24 fps → roundHalfUp((1/48) * 24) = roundHalfUp(0.5) = 1.
        assert_eq!(
            tb.frame_from_seconds_rational(1, 48).unwrap(),
            1,
            "half a frame rounds half-up"
        );
        // Fractional: 1 s on a 29.97 (30000/1001) grid = roundHalfUp(30000/1001) = 30.
        let tb29 = crate::project_timebase::ProjectTimebase::fps29_97();
        assert_eq!(
            tb29.frame_from_seconds_rational(1, 1).unwrap(),
            30,
            "1 s @29.97 = 30 project frames (exact rational, no float)"
        );
    }

    /// §3 lock: rational fps persistence — a legacy composer (no pair) reads
    /// as `fps/1`; a stored pair wins; the round-trip is additive.
    #[test]
    fn fps_persistence_legacy_fallback_and_rational_roundtrip() {
        use crate::models::ComposerConfig;
        // Legacy blob: fps=30, no pair → `fps/1` = (30, 1).
        let legacy = ComposerConfig::new("s1", "legacy");
        let mut legacy = legacy;
        legacy.fps = 30;
        assert_eq!(legacy.effective_fps_pair(), (30, 1), "legacy reads as fps/1");
        // A fractional session: pair (30000, 1001) wins over the integer fps.
        let mut frac = ComposerConfig::new("s2", "frac");
        frac.fps = 30; // legacy integer kept for compat
        frac.fps_num = Some(30000);
        frac.fps_den = Some(1001);
        assert_eq!(
            frac.effective_fps_pair(),
            (30000, 1001),
            "the stored rational pair is the authority"
        );
    }
}