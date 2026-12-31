//! Media-tree audio + OS media serving (R7 decomposed out of the
//! commands/generation.rs god file). Same Tauri-command layer; the
//! split is mechanical - these five commands + their helpers form a
//! self-contained cluster (audio import, waveform peaks, media read/open).

//! Commands: reveal_media_folder, read_media_file, copy_audio_to_session,
//! read_audio_peaks, open_media_in_player.

//! Cross-module refs (arch_gate-legal: same-layer or downward):
//! - crate::commands::generation::resolve_media_root (sibling, pub(crate))
//! - crate::commands::media_proxies::media_roots (sibling, pub(crate))
//! - crate::generation::{safe_session_name, resolve_ffmpeg, ...} (downward)

use serde::Deserialize;
use sqlx::Row;
use tauri::State;

use crate::AppState;
use crate::commands::generation::resolve_media_root;
use crate::commands::media_proxies::media_roots;
use crate::generation::{safe_session_name};

/// Open the media folder for a session (or its owning project) in the OS file
/// explorer (Windows Explorer / Finder / xdg-open). The backend owns the
/// media-root resolution (session directory_path → project directory_path →
/// default app-data tree) so the UI just names the scope. Missing folders are
/// created first so the explorer always lands somewhere real.
#[tauri::command]
pub async fn reveal_media_folder(
    scope: String,
    id: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let dir = match scope.as_str() {
        "project" => {
            let row = sqlx::query("SELECT directory_path FROM projects WHERE id = ?")
                .bind(&id)
                .fetch_optional(&state.db.lock().await.pool)
                .await
                .map_err(|e| e.to_string())?;
            match row
                .and_then(|r| r.try_get::<Option<String>, _>(0).ok())
                .flatten()
            {
                Some(dir) => {
                    let trimmed = dir.trim();
                    if trimmed.is_empty() {
                        return Err("project has no media folder set yet".to_string());
                    }
                    trimmed.to_string()
                }
                None => return Err("project not found".to_string()),
            }
        }
        "session" => {
            // Mirror start_generation exactly: resolve the base root
            // (session dir → project dir → app-data tree), then append the
            // session name — that is where the engine writes media.
            let db = state.db.lock().await;
            let session_name = db
                .get_composer(&id)
                .await
                .map(|c| c.name)
                .unwrap_or_default();
            let base = resolve_media_root(&db, &id).await;
            let root = match base.filter(|r| !r.trim().is_empty()) {
                Some(r) => std::path::Path::new(r.trim()).to_path_buf(),
                None => dirs::data_local_dir()
                    .map(|d| d.join("com.visionmachine.desktop").join("media"))
                    .unwrap_or_else(std::env::temp_dir),
            };
            root.join(safe_session_name(&session_name))
                .to_string_lossy()
                .into_owned()
        }
        _ => return Err(format!("unknown media scope: {scope}")),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {dir}: {e}"))?;
    reveal_dir_in_explorer(&dir)
}

/// Open `dir` in the OS file explorer, revealing the folder itself.
/// Windows: `explorer /select` (falls back to plain explorer); macOS:
/// `open -R`; Linux: `xdg-open`. *nix builds need no code changes.
fn reveal_dir_in_explorer(dir: &str) -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer");
        cmd.arg(dir)
            .spawn()
            .map_err(|e| format!("failed to open explorer: {e}"))?;
        Ok(dir.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        cmd.args(["-R", dir])
            .spawn()
            .map_err(|e| format!("failed to open Finder: {e}"))?;
        Ok(dir.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(dir)
            .spawn()
            .map_err(|e| format!("failed to open file manager: {e}"))?;
        Ok(dir.to_string())
    }
}

#[derive(Deserialize)]
pub struct ReadMediaFileInput {
    pub path: String,
}

/// Serve a media-tree artifact to the webview (Phase E): per-project media
/// roots can't be a static asset-protocol scope, so the command validates the
/// requested path against a known session/project media root and returns the
/// raw bytes. No arbitrary file reads — a path outside the media roots is
/// rejected.
#[tauri::command]
pub async fn read_media_file(
    input: ReadMediaFileInput,
    state: State<'_, AppState>,
) -> Result<Vec<u8>, String> {
    let requested = std::path::PathBuf::from(input.path.trim());
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!(
            "path not inside a known media root: {}",
            input.path
        ));
    }
    if !requested.is_file() {
        return Err(format!("media file not found: {}", input.path));
    }
    std::fs::read(&requested).map_err(|e| format!("read {}: {e}", requested.display()))
}

/// Final-cut audio import (R7 Cut tab, S2d): copy a user-picked audio file
/// into the session's `audio/` subfolder and return the registered on-disk
/// assetPath to store on the track's `assetPath`. Session audio is SESSION-
/// level, so it lives under the session's own media dir (the same tree the
/// engine writes media into: session dir -> project dir -> default app-data),
/// NOT under a pipe. The copy is byte-for-byte (std::fs::copy); a same-name
/// file is de-duplicated with a numeric suffix so a second import of a
/// differently-named-but-same-basename clip never clobbers the first. Only a
/// bounded set of audio extensions is accepted (a Cut-track source), and a
/// size cap keeps an accidental multi-GB import from wedging the compose.
#[derive(Deserialize)]
pub struct CopyAudioInput {
    pub session_id: String,
    pub source_path: String,
}

#[tauri::command]
pub async fn copy_audio_to_session(
    input: CopyAudioInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    const AUDIO_EXTS: &[&str] = &["mp3", "wav", "ogg", "m4a", "flac", "aac"];
    const AUDIO_MAX_BYTES: u64 = 200 * 1024 * 1024; // 200 MB
    let src = std::path::PathBuf::from(input.source_path.trim());
    if !src.is_file() {
        return Err(format!("audio source not found: {}", src.display()));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !AUDIO_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "unsupported audio type '{}' — expected one of {AUDIO_EXTS:?}",
            ext
        ));
    }
    let len = src
        .metadata()
        .map_err(|e| format!("stat audio source: {e}"))?
        .len();
    if len == 0 {
        return Err("audio source is empty".into());
    }
    if len > AUDIO_MAX_BYTES {
        return Err(format!(
            "audio source is {len} bytes — over the 200 MB cut-import cap"
        ));
    }
    // Session media dir: <root>/<safe session name>/audio/ (mirrors reveal_media_folder).
    let db = &state.db.lock().await;
    let session_name = db
        .get_composer(&input.session_id)
        .await
        .map(|c| c.name)
        .unwrap_or_default();
    let base = resolve_media_root(db, &input.session_id)
        .await
        .ok_or("no media root resolved for the session")?;
    let audio_dir = std::path::Path::new(base.as_str())
        .join(safe_session_name(&session_name))
        .join("audio");
    std::fs::create_dir_all(&audio_dir)
        .map_err(|e| format!("create audio dir {:?}: {e}", audio_dir))?;
    // De-dup a same-basename import: track.mp4 / track2.mp4 / track3.mp4…
    let base_name = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("track");
    let mut n = 2;
    let mut dest = audio_dir.join(format!("{base_name}.{ext}"));
    while dest.exists() {
        dest = audio_dir.join(format!("{base_name}{n}.{ext}"));
        n += 1;
    }
    std::fs::copy(&src, &dest).map_err(|e| format!("copy audio into session: {e}"))?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Final-cut waveform source (R7 Cut tab, S2f): decode a copied audio file
/// into a REAL amplitude envelope — ffmpeg resamples it to mono 8 kHz raw
/// f32le, we read the PCM, and return per-bucket peak magnitudes (0..1)
/// plus the decoded duration in seconds. 8 kHz is far more than enough to
/// represent a waveform's amplitude shape while keeping the decode tiny
/// (a 10-minute clip is ~19 MB of samples, read once). This is what the
/// Cut panel draws under a track so the owner sees the true source and can
/// eyeball the selected `srcInSec..srcOutSec` range against it. No ffmpeg
/// (the tiny variant) is a clean, concrete error, not a fabricated curve.
#[derive(Deserialize)]
pub struct AudioPeaksInput {
    pub path: String,
    /// Number of amplitude buckets for the returned envelope.
    pub buckets: u32,
    /// T4.2: optional viewport window (seconds). When both are present and
    /// `start_sec < end_sec`, only that slice is decoded — a small visible
    /// range on a long source never forces a full-file decode. Absent/None
    /// = the whole file (legacy behavior, byte-identical).
    #[serde(default)]
    pub start_sec: Option<f32>,
    #[serde(default)]
    pub end_sec: Option<f32>,
}

#[derive(serde::Serialize, Clone)]
pub struct AudioPeaks {
    /// One peak magnitude per bucket, each clamped to 0.0..=1.0 (normalized
    /// against the loudest bucket so the tallest bar reads full-height).
    pub peaks: Vec<f32>,
    /// Decoded duration in seconds (0.0 when nothing decoded).
    pub duration: f32,
}

#[tauri::command]
pub async fn read_audio_peaks(
    input: AudioPeaksInput,
    state: State<'_, AppState>,
) -> Result<AudioPeaks, String> {
    let ffmpeg = crate::generation::resolve_ffmpeg();
    if ffmpeg.source == "none" {
        return Err("ffmpeg is not available — the amplitude graph can't be decoded in the tiny variant".into());
    }
    let path = input.path.trim().to_string();
    if path.is_empty() {
        return Err("no audio path given".into());
    }
    // Media-root guard (the same check as read_media_file): the waveform is
    // decoded only for a file that is already inside a known media tree — i.e.
    // the session-audio copy registered by copy_audio_to_session. Never an
    // arbitrary filesystem path.
    let requested = std::path::PathBuf::from(&path);
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!("path not inside a known media root: {path}"));
    }
    if !requested.is_file() {
        return Err(format!("audio file not found: {path}"));
    }
    let buckets = (input.buckets.clamp(24, 1000)).max(24) as usize;
    // T4.2: viewport window (decode only the visible slice when requested).
    let win = match (input.start_sec, input.end_sec) {
        (Some(s), Some(e)) if e > s && s >= 0.0 => (s, e - s),
        _ => (0.0, 0.0), // 0 = whole file (legacy)
    };

    // The decode is CPU-bound; run it off the async runtime so a long file
    // never stalls the UI event loop (the same pattern the proxy/ffmpeg
    // generators in this crate use with spawn_blocking).
    let result = tokio::task::spawn_blocking(move || -> Result<AudioPeaks, String> {
        let mut cmd = crate::generation::ffmpeg::silent_command(&ffmpeg.path);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
        // T4.2: decode only the requested window (fast seek before the input
        // is accurate enough; `-t` bounds the output to the window length).
        if win.0 > 0.0 {
            cmd.arg("-ss").arg(format!("{:.3}", win.0));
        }
        cmd.arg("-i").arg(&path);
        if win.1 > 0.0 {
            cmd.arg("-t").arg(format!("{:.3}", win.1));
        }
        cmd.args(["-ac", "1", "-ar", "8000", "-f", "f32le", "-"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let out = cmd
            .output()
            .map_err(|e| format!("spawn ffmpeg for peaks: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!(
                "ffmpeg failed to decode {path} for the waveform: {}",
                err.chars().take(240).collect::<String>()
            ));
        }
        let bytes = out.stdout;
        let (peaks, duration) = compute_audio_peaks(&bytes, buckets);
        // When a window was requested, `duration` is the window length, not
        // the whole file. The UI uses it to position the envelope at
        // `start_sec` on the ruler, so report the absolute end instead.
        let reported = if win.1 > 0.0 { win.0 + duration } else { duration };
        Ok(AudioPeaks { peaks, duration: reported })
    })
    .await
    .map_err(|e| format!("audio peak decode task: {e}"))?;
    result
}

/// Pure amplitude-envelope math for the Cut-tab waveform (S2f), split out of
/// `read_audio_peaks` so it is unit-testable WITHOUT ffmpeg. `bytes` is the
/// mono 8 kHz little-endian f32 PCM the decoder emits: for each of `buckets`
/// equal sample ranges, record the peak magnitude (max |sample|), then scale
/// every bucket against the loudest one so the tallest bar reads 1.0.
/// Returns the normalized peaks + the decoded duration in seconds (0 when no
/// samples). A `buckets` below 24 or over 1000 is clamped to that window
/// (callers pass 128). The last bucket always runs to the true sample end so
/// a sample count that isn't a multiple of `buckets` is never dropped.
pub(crate) fn compute_audio_peaks(bytes: &[u8], buckets_in: usize) -> (Vec<f32>, f32) {
    const RESAMPLE_HZ: f32 = 8000.0;
    let buckets = buckets_in.clamp(24, 1000).max(24);
    let n_samples = bytes.len() / 4;
    if n_samples == 0 {
        return (vec![0.0; buckets], 0.0);
    }
    let duration = n_samples as f32 / RESAMPLE_HZ;
    let mut peaks = vec![0.0f32; buckets];
    let per = n_samples / buckets;
    for b in 0..buckets {
        let start = b * per;
        let end = if b == buckets - 1 { n_samples } else { start + per };
        let mut m = 0.0f32;
        for c in bytes[start * 4..end * 4].chunks_exact(4) {
            let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs();
            if v > m {
                m = v;
            }
        }
        peaks[b] = m;
    }
    let gmax = peaks.iter().cloned().fold(0.0f32, f32::max).max(1e-6);
    for p in peaks.iter_mut() {
        *p = (*p / gmax).clamp(0.0, 1.0);
    }
    (peaks, duration)
}

/// Open a media-tree artifact (a generated or composed video) in the OS's
/// default player — the top panel's "play outside" affordance. Same
/// media-root guard as `read_media_file` (no arbitrary paths escape the
/// media trees), then hand the path to the platform opener: `start` on
/// Windows, `open` on macOS, `xdg-open` elsewhere. The spawn is fire-and-
/// forget like `reveal_dir_in_explorer`; a player that fails to start
/// surfaces the OS error, not a silent no-op.
#[tauri::command]
pub async fn open_media_in_player(
    input: ReadMediaFileInput,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let requested = std::path::PathBuf::from(input.path.trim());
    let inside_root = {
        let db = &state.db.lock().await;
        let roots = media_roots(db).await;
        roots.iter().any(|root| requested.starts_with(root))
    };
    if !inside_root {
        return Err(format!(
            "path not inside a known media root: {}",
            input.path
        ));
    }
    if !requested.is_file() {
        return Err(format!("media file not found: {}", input.path));
    }

    #[cfg(target_os = "windows")]
    {
        // `start` needs the shell; a bare Command::new("start") would fail.
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", &requested.to_string_lossy()])
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        cmd.arg(&requested)
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        cmd.arg(&requested)
            .spawn()
            .map_err(|e| format!("failed to open default player: {e}"))?;
        Ok(input.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── S2f: pure waveform peak math (no ffmpeg needed) ───────────────

    /// Build little-endian f32 PCM bytes from a sample list.
    fn pcm_bytes(samples: &[f32]) -> Vec<u8> {
        let mut v = Vec::with_capacity(samples.len() * 4);
        for s in samples {
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn audio_peaks_empty_is_all_zero_and_zero_duration() {
        let (peaks, dur) = compute_audio_peaks(&[], 128);
        assert_eq!(peaks.len(), 128);
        assert!(peaks.iter().all(|p| *p == 0.0));
        assert_eq!(dur, 0.0);
    }

    #[test]
    fn audio_peaks_normalize_to_loudest_bucket_and_compute_duration() {
        // 24 buckets, 2 samples each, at 8 kHz → 48 samples = 6 ms. Bucket
        // k has a uniform amplitude of (k+1)/4 so bucket 23 is the loudest.
        let mut samples = Vec::with_capacity(48);
        for b in 0..24u32 {
            let amp = (b as f32 + 1.0) / 4.0;
            samples.push(amp);
            samples.push(-amp); // abs() must be used for the peak
        }
        let (peaks, dur) = compute_audio_peaks(&pcm_bytes(&samples), 24);
        assert_eq!(peaks.len(), 24);
        // Loudest (bucket 23, raw 6.0) normalizes to 1.0; the softest
        // (bucket 0, raw 0.25) is 0.25/6.0 of the loudest.
        let peaks: Vec<f32> = peaks;
        assert!((peaks[23] - 1.0).abs() < 1e-6, "loudest must be 1.0, got {}", peaks[23]);
        assert!((peaks[0] - 0.25_f32 / 6.0).abs() < 1e-6,
            "first bucket must be raw/gmax = 0.25/6.0, got {}", peaks[0]);
        // Sign-independence: the negative sample in every bucket must not lower
        // the peak (abs() applied).
        for p in &peaks { assert!(*p > 0.0, "a bucket with real amplitude must be > 0"); }
        assert!((dur - 0.006).abs() < 1e-6, "duration must be 48/8000 s, got {dur}");
    }

    #[test]
    fn audio_peaks_last_bucket_reaches_true_sample_end() {
        // 25 samples, 24 buckets → 1 sample per bucket, last bucket takes the
        // remainder so the final sample is not dropped. A single loud tail
        // sample makes the last bucket the loudest (1.0).
        let mut samples = vec![0.1f32; 24];
        samples.push(2.0); // out of range; abs() clamps normalization below
        let (peaks, _) = compute_audio_peaks(&pcm_bytes(&samples), 24);
        let peaks: Vec<f32> = peaks;
        assert!((peaks[23] - 1.0).abs() < 1e-6, "tail sample must be the peak");
    }

    #[test]
    fn audio_peaks_buckets_are_clamped_to_the_24_1000_window() {
        let s = pcm_bytes(&[1.0f32; 256]);
        let (lo, _) = compute_audio_peaks(&s, 5); // < 24 → floor at 24
        assert_eq!(lo.len(), 24, "below-window request must clamp to 24");
        let (hi, _) = compute_audio_peaks(&s, 100_000); // > 1000 → cap at 1000
        assert_eq!(hi.len(), 1000, "above-window request must clamp to 1000");
    }
}
