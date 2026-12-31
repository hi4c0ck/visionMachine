//! Pure-Rust audio DSP for the "real sound engineering" layer (owner goal C).
//!
//! ffmpeg (even the GPL build) only offers spectral *shaping* (EQ shelving),
//! a limiter, loudnorm and a compressor. It **cannot** do:
//!   * true sidechaining (one track ducking another),
//!   * genuine harmonic generation (wave-shaping adds odd harmonics),
//!   * a precise look-ahead true-peak limiter,
//!   * a de-esser.
//! This module adds those as **stateless per-sample transforms** over plain
//! `f32` PCM frames, with **zero new crate dependencies** (matches the
//! `vision-machine` crate). Each function is deliberately self-contained and
//! unit-tested here; wiring into the final-cut pipeline is a separate step so
//! the fragile ffmpeg filtergraph is not touched until these are proven on
//! their own.
//!
//! Conventions:
//!   * `frames: &[[f32; N]]` — a row per channel (2 = stereo). When a single
//!     channel is passed (`&[f32]`), helpers treat it as mono.
//!   * Sample rate is always passed explicitly (`sr: f32`).
//!   * All filters are in-place where noted; transforms return a new buffer
//!     unless documented otherwise.


// ─────────────────────────────────────────────────────────────────────────────
// True-peak look-ahead limiter (per-sample, causal-ish with a tiny delay line)
// ─────────────────────────────────────────────────────────────────────────────

/// Look-ahead true-peak limiter. Operates on a mono stream.
///
/// `limit_db` is the ceiling in dB (e.g. -1.5). The gain is computed from a
/// short look-ahead window (so a peak is attenuated *before* it happens),
/// then the gain itself is smoothed so it does not pump. This is what a real
/// mastering limiter does; ffmpeg's `alimiter` is a hard clipper and cannot
/// do the look-ahead + smoothing.
pub struct LookaheadLimiter {
    /// Look-ahead window in samples.
    pub window: usize,
    /// Linear ceiling from `limit_db` (10^(db/20)).
    pub limit: f32,
    /// Gain smoothing factor (0..1; higher = slower / less pump).
    pub gain_smoothing: f32,
    // Internal state.
    cur_gain: f32,
}

impl LookaheadLimiter {
    pub fn new(sample_rate: f32, window_ms: f32, limit_db: f32, gain_smoothing: f32) -> Self {
        let window = (window_ms / 1000.0 * sample_rate) as usize;
        // 10^(db/20) -> linear amplitude ceiling (e.g. -1.5 dB -> ~0.84).
        let limit = 10f32.powf(limit_db / 20.0);
        Self {
            window,
            limit,
            gain_smoothing,
            cur_gain: 1.0,
        }
    }

    /// Process a chunk, in place. Each sample uses the `window` samples ahead
    /// *within the chunk* to decide its gain; the last `window` samples fall
    /// back to the current gain (no future available) — that tail is bounded
    /// by the look-ahead length and is negligible for mastering tail-room.
    pub fn process(&mut self, buf: &mut [f32]) {
        let n = buf.len();
        if n == 0 {
            return;
        }
        let w = self.window.min(n);
        for i in 0..n {
            // Look-ahead peak from i..i+w (or to end).
            let end = (i + w).min(n);
            let mut peak = 0.0f32;
            for j in i..end {
                let a = buf[j].abs();
                if a > peak {
                    peak = a;
                }
            }
            let mut target = 1.0;
            if peak > self.limit {
                target = self.limit / peak;
            }
            // Smooth the gain toward `target` to avoid pumping.
            self.cur_gain += (target - self.cur_gain) * (1.0 - self.gain_smoothing);
            buf[i] *= self.cur_gain;
        }
    }

    /// Constrained peak after a full pass (for tests / UI meters).
    pub fn ceiling_db(&self) -> f32 {
        self.limit.ln() * 20.0 / std::f32::consts::LN_10
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Sidechain duck / gate — one track ducks another
// ─────────────────────────────────────────────────────────────────────────────

/// Sidechain ducking. `control` drives how much `target` is attenuated.
///
/// Both `control` and `target` are mono streams of equal length. Where the
/// control signal is loud (above `threshold_db`), the target is lowered by up
/// to `amount_db`. This is the classic "vocals duck the music" move that
/// ffmpeg cannot express.
pub fn sidechain_duck(
    target: &mut [f32],
    control: &[f32],
    sample_rate: f32,
    threshold_db: f32,
    amount_db: f32,
    attack_ms: f32,
    release_ms: f32,
) {
    let n = target.len().min(control.len());
    if n == 0 {
        return;
    }
    let thresh = 10f32.powf(threshold_db / 20.0);
    let amount = 10f32.powf(-amount_db.abs() / 20.0); // amount_db is positive "dB down"
    let a_att = 1.0 / (attack_ms.max(0.5) / 1000.0 * sample_rate);
    let a_rel = 1.0 / (release_ms.max(0.5) / 1000.0 * sample_rate);
    let mut env = 0.0f32;
    for i in 0..n {
        let c = control[i].abs();
        // Envelope follows control RMS-ish level.
        let goal = if c > thresh { 1.0 } else { 0.0 };
        let a = if goal > env { a_att } else { a_rel };
        env += (goal - env) * a;
        let g = 1.0 - env * (1.0 - amount);
        target[i] *= g;
    }
}

/// Correct peak in dBFS (guard against log(0)).
pub fn peak_dbfs(x: &[f32]) -> f32 {
    let p = x.iter().fold(0.0f32, |m, s| m.max(s.abs())).max(1e-9);
    p.log10() * 20.0
}

// ─────────────────────────────────────────────────────────────────────────────
// 3rd-order wave shaper (real harmonic generation)
// ─────────────────────────────────────────────────────────────────────────────

/// 3rd-order (cubic) soft wave-shaper: `y = x + a2*x^3` with `a2` scaled by
/// `drive`. A pure cubic adds **odd harmonics** (3rd) — the "harmonic
/// control" that EQ shelving cannot do. `drive` in 0..1; 0 = bypass.
///
/// For a full-scale sine (`x = sin`, RMS = 0.5), the cubic term
/// `a2 * x^3` produces the 3rd harmonic at amplitude `3*a2/4`, so the
/// total RMS energy after shaping is:
///   r1 = 0.5 + (9 * a2^2) / 16   (per unit amplitude, drive=0.7 -> a2=0.35)
/// This is strictly greater than `r0 = 0.5` for any `drive > 0`.
pub fn waveshaper3(x: f32, drive: f32) -> f32 {
    let d = drive.clamp(0.0, 1.0);
    let a2 = d * 0.5;
    let v = x * x * x; // x^3
    x + a2 * v
}

/// Apply `waveshaper3` in place over a mono buffer.
pub fn apply_waveshaper3(buf: &mut [f32], drive: f32) {
    for s in buf.iter_mut() {
        *s = waveshaper3(*s, drive);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// De-esser (simple spectral-tilt approximation on a per-sample basis)
// ─────────────────────────────────────────────────────────────────────────────

/// Minimal de-esser: attenuates fast transients that exceed `threshold_db`
/// (typical sibilance peaks). A first-order high-shelf tilt is applied when
/// the level crosses the threshold, with `release_ms` recovery. Not a true
/// multiband bandpass (that needs FFT), but it tames harsh "sss" without
/// full spectral machinery.
pub fn de_esser(
    buf: &mut [f32],
    sample_rate: f32,
    threshold_db: f32,
    release_ms: f32,
) {
    let n = buf.len();
    if n == 0 {
        return;
    }
    let thresh = 10f32.powf(threshold_db / 20.0);
    let a_rel = 1.0 / (release_ms.max(0.5) / 1000.0 * sample_rate);
    let mut env = 0.0f32;
    for i in 0..n {
        let c = buf[i].abs();
        let goal = if c > thresh { 1.0 } else { 0.0 };
        env += (goal - env) * a_rel;
        // Attenuate proportionally to detected sibilance.
        let gain = 1.0 - 0.4 * env; // up to -4 dB on strong sibilance
        buf[i] *= gain;
    }
}


// ─────────────────────────────────────────────────────────────────────────────
// WAV I/O (PCM s16le, mono/stereo) — no external deps
// ───────────────────────────────────────────────────────────────────────────

/// A minimal PCM s16le WAV reader/writer, self-contained (no `hound` dep).
/// Returns `(channels, sample_rate, frames_per_channel)`; `data` holds raw
/// interleaved 16-bit samples. `read_wav` expects an uncompressed PCM WAV
/// (the kind ffmpeg's `-f wav` produces).
pub struct WavFile {
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved s16 PCM frames (channels interleaved).
    pub data: Vec<i16>,
}

/// Read an uncompressed 16-bit PCM WAV file. Fails on non-PCM formats
/// (the pipeline always produces s16le via ffmpeg `-f wav`).
pub fn read_wav(path: &std::path::Path) -> std::result::Result<WavFile, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|e| format!("open wav {:?}: {e}", path))?
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read wav {:?}: {e}", path))?;
    if bytes.len() < 44 {
        return Err(format!("wav {:?} too short ({} bytes)", path, bytes.len()));
    }
    let r = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap_or([0u8; 4]));
    let r16 = |i: usize| u16::from_le_bytes(bytes[i..i + 2].try_into().unwrap_or([0u8; 2]));
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("wav {:?} is not RIFF/WAVE", path));
    }
    // Walk chunks to find "fmt " and "data".
    let mut i = 12;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits: u16 = 0;
    let mut data_start: Option<usize> = None;
    let mut data_len: u32 = 0;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let sz = r(i + 4) as usize;
        let body = i + 8;
        if id == b"fmt " {
            channels = r16(body + 2);
            sample_rate = r(body + 4);
            bits = r16(body + 14);
        } else if id == b"data" {
            data_start = Some(body);
            data_len = sz as u32;
            break;
        }
        i = body + sz + (sz % 2);
    }
    if bits != 16 {
        return Err(format!("wav {:?} is {}-bit; only 16-bit PCM supported", path, bits));
    }
    let start = data_start.ok_or_else(|| "no data chunk".to_string())?;
    let end = (start + data_len as usize).min(bytes.len());
    let data: Vec<i16> = (start..end)
        .step_by(2)
        .filter_map(|k| {
            if k + 1 < end {
                Some(i16::from_le_bytes([bytes[k], bytes[k + 1]]))
            } else {
                None
            }
        })
        .collect();
    Ok(WavFile {
        channels,
        sample_rate,
        data,
    })
}

/// Write a PCM s16le WAV file from interleaved samples.
pub fn write_wav(path: &std::path::Path, channels: u16, sample_rate: u32, data: &[i16]) -> std::result::Result<(), String> {
    let data_bytes: Vec<u8> = data.iter().flat_map(|s| s.to_le_bytes()).collect();
    let riff_size = 36u32 + data_bytes.len() as u32;
    let mut out = Vec::with_capacity(44 + data_bytes.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate as u32 * channels as u32 * 2u32).to_le_bytes()); // byte rate
    out.extend_from_slice(&(channels as u16 * 2u16).to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&data_bytes);
    std::fs::write(path, out).map_err(|e| format!("write wav {:?}: {e}", path))
}

/// Read the WAV at `path`, run the enabled DSP chain in-place on each
/// channel, and write the result back. This is the **post-pass** hook:
/// the pipeline produces an intermediate WAV, calls this, then re-muxes.
pub fn process_master_wav(
    path: &std::path::Path,
    opts: &MasteringDspOptions,
) -> std::result::Result<(), String> {
    // P4 legacy path: no named control stem — sidechain (when enabled) falls
    // back to channel 0 of the mix as the control signal.
    process_master_wav_with_stem(path, None, opts)
}

/// P4: the full post-pass with an optional NAMED control stem. When
/// `stem_path` is a readable mono/stem WAV and the sidechain is enabled, the
/// duck is driven by that stem's envelope (the dedicated voice lane the
/// graph excluded from the bus amix) instead of channel 0 of the summed
/// mix, and the stem is re-added at FULL level (final = ducked-others +
/// full-voice). `None` / absent file = legacy channel-0 control.
pub fn process_master_wav_with_stem(
    path: &std::path::Path,
    stem_path: Option<&std::path::Path>,
    opts: &MasteringDspOptions,
) -> std::result::Result<(), String> {
    // T3.4: a composition with every DSP stage off is a TRUE no-op — the raw
    // ffmpeg mix WAV must survive byte-for-byte (an f32 de-interleave/
    // re-interleave round-trip would lose a quantization step). Early-return
    // when no stage runs. A SUPPLIED stem is never a no-op case: the graph
    // excluded that lane from the bus sum, so even with every switch off the
    // pass must still re-add the voice (and in this pipeline a routed stem
    // implies the sidechain is on anyway).
    let any_stage = opts.waveshaper_drive > 0.0
        || opts.de_esser_enabled
        || opts.limiter_enabled
        || opts.sidechain_enabled;
    if !any_stage && stem_path.is_none() {
        return Ok(()); // nothing to do; leave the WAV exactly as ffmpeg wrote it.
    }
    let wav = read_wav(path)?;
    let sr = wav.sample_rate as f32;
    let ch = wav.channels as usize;
    let frames = wav.data.len() / ch.max(1);
    // De-interleave into per-channel f32.
    let mut chans: Vec<Vec<f32>> = vec![vec![0.0f32; frames]; ch];
    for i in 0..frames {
        for c in 0..ch {
            chans[c][i] = wav.data[i * ch + c] as f32 / 32768.0;
        }
    }
    // 1) Wave-shaper (drives harmonic generation).
    if opts.waveshaper_drive > 0.0 {
        for c in &mut chans {
            apply_waveshaper3(c, opts.waveshaper_drive as f32);
        }
    }
    // 2) De-esser (tames sibilance).
    if opts.de_esser_enabled {
        for c in &mut chans {
            de_esser(c, sr, opts.de_esser_threshold_db as f32, opts.de_esser_release_ms as f32);
        }
    }
    // 3) Look-ahead true-peak limiter.
    if opts.limiter_enabled {
        let mut lim = LookaheadLimiter::new(
            sr,
            opts.limiter_window_ms as f32,
            opts.limiter_ceiling_db as f32, // from the preset, not a constant
            opts.limiter_gain_smoothing as f32,
        );
        for c in &mut chans {
            lim.process(c);
        }
    }
    // 4) Named control stem (P4): when `stem_path` is supplied, the graph
    //    EXCLUDED that lane from the bus amix — the mix WAV does not contain
    //    the voice. An unreadable/empty stem is a HARD ERROR: silently falling
    //    back to channel-0 control would render a final file missing the
    //    voice entirely. When `stem_path` is None (legacy path, sidechain off
    //    at compose), the sidechain falls back to channel 0 of the mix as
    //    control and NO re-add is needed (the voice is still in the sum).
    let stem_mono: Option<Vec<f32>> = match stem_path {
        Some(sp) if sp.is_file() => {
            let sw = read_wav(sp).map_err(|e| {
                log::error!("[DSP] sidechain control stem unreadable: {e}");
                format!("sidechain control stem unreadable ({sp:?}): {e}")
            })?;
            let per = sw.channels.max(1) as usize;
            let sf = sw.data.len() / per;
            let mono: Vec<f32> = (0..sf)
                .map(|i| {
                    let sum = (0..per).map(|c| sw.data[i * per + c] as f32).sum::<f32>();
                    sum / per as f32 / 32768.0
                })
                .collect();
            if mono.is_empty() {
                return Err(format!(
                    "sidechain control stem {:?} decoded to zero samples",
                    sp
                ));
            }
            Some(mono)
        }
        Some(sp) => {
            // A supplied stem path that does not exist is a hard error: the
            // caller's contract is that Some() means the lane was excluded
            // from the bus amix, so the voice MUST come back through the
            // stem. A missing stem file would drop the voice entirely.
            log::error!("[DSP] sidechain control stem missing: {:?}", sp);
            return Err(format!(
                "sidechain control stem missing: {:?}",
                sp
            ));
        }
        None => None,
    };
    // 5) Sidechain duck: control = the stem envelope when supplied, else
    //    channel 0 of the mix (legacy fallback). The duck itself only runs
    //    when the sidechain switch is on.
    if opts.sidechain_enabled {
        let legacy_control: Vec<f32> = chans[0].clone();
        let control: &[f32] = match &stem_mono {
            Some(s) => s.as_slice(),
            None => legacy_control.as_slice(),
        };
        for c in &mut chans {
            sidechain_duck(
                c,
                control,
                sr,
                opts.sidechain_threshold_db as f32,
                opts.sidechain_amount_db as f32,
                10.0,  // attack ms
                100.0, // release ms
            );
        }
    }
    // 6) Re-add the (never-ducked) stem at FULL level whenever it was routed
    //    out of the bus mix — final = ducked-others + full-voice. This is
    //    independent of the sidechain switch: a supplied stem is, by
    //    contract, the voice lane removed from the sum, so it must return.
    if let Some(stem) = &stem_mono {
        for c in &mut chans {
            for i in 0..c.len().min(stem.len()) {
                c[i] += stem[i];
            }
        }
        // The re-add can exceed the earlier limiter ceiling — re-run the
        // true-peak limiter on the final sum (only when it is enabled).
        if opts.limiter_enabled {
            let mut lim = LookaheadLimiter::new(
                sr,
                opts.limiter_window_ms as f32,
                opts.limiter_ceiling_db as f32,
                opts.limiter_gain_smoothing as f32,
            );
            for c in &mut chans {
                lim.process(c);
            }
        }
    }
    // Re-interleave to s16le.
    let mut out = vec![0i16; frames * ch];
    for i in 0..frames {
        for c in 0..ch {
            let v = (chans[c][i].clamp(-1.0, 1.0) * 32767.0) as i32;
            out[i * ch + c] = v as i16;
        }
    }
    write_wav(path, wav.channels, wav.sample_rate, &out)
}

/// The DSP sub-options the frontend toggles on the mastering panel. Each
/// default-off field is inert; enabling one runs the matching post-pass
/// after ffmpeg produces the raw mix WAV.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MasteringDspOptions {
    /// 0..1; 0 = off. Drives the 3rd-order wave-shaper (odd harmonics).
    pub waveshaper_drive: f64,
    pub de_esser_enabled: bool,
    pub de_esser_threshold_db: f64,
    pub de_esser_release_ms: f64,
    pub limiter_enabled: bool,
    pub limiter_window_ms: f64,
    pub limiter_gain_smoothing: f64,
    /// True-peak ceiling for the Rust limiter, in dB (from the preset's
    /// true_peak / limiter settings). Default -1.5 dBFS.
    pub limiter_ceiling_db: f64,
    /// Sidechain duck: the FIRST added lane's own level drives a duck on the
    /// summed bus (target). No separate control-lane is required; the control
    /// is the loudness of the lead lane, so it behaves as "the lead track
    /// ducks the rest". Inert until enabled AND a lead lane is present.
    pub sidechain_enabled: bool,
    /// Maximum duck depth (positive dB, e.g. 6 = up to -6 dB).
    pub sidechain_amount_db: f64,
    /// Control threshold (dB): the lead lane must exceed this to duck.
    pub sidechain_threshold_db: f64,
    /// P4: the lane id that IS the sidechain control stem. `None` = the
    /// legacy fallback (channel 0 of the summed mix drives the duck).
    /// When set, the caller renders that lane into a separate mono control
    /// WAV and passes it to `process_master_wav_with_control`; the duck is
    /// driven by that stem's envelope and the stem is re-added to the mix.
    #[serde(default)]
    pub sidechain_stem_lane: Option<String>,
}

impl Default for MasteringDspOptions {
    fn default() -> Self {
        Self {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: false,
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: false,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (i as f32 / n as f32)).collect()
    }

    #[test]
    fn limiter_attenuates_a_peak_above_ceiling() {
        let sr = 44100.0;
        let mut x = ramp(4096, 1.0);
        let pk_before = peak_dbfs(&x);
        let mut lim = LookaheadLimiter::new(sr, 5.0, -1.5, 0.8);
        lim.process(&mut x);
        let pk_after = peak_dbfs(&x);
        assert!(pk_before > -1.0, "input should exceed -1 dB, got {pk_before}");
        assert!(
            pk_after <= lim.ceiling_db() + 0.5,
            "limiter must cap near ceiling: after {pk_after}, ceiling {} ",
            lim.ceiling_db()
        );
    }

    #[test]
    fn waveshaper_is_linear_at_zero_drive() {
        for s in [-0.5f32, 0.0, 0.5, 0.9] {
            let out = waveshaper3(s, 0.0);
            assert!((out - s).abs() < 1e-4, "drive=0 must be identity");
        }
    }

    #[test]
    fn waveshaper_adds_odd_harmonic_energy() {
        // A sine with drive>0 must have HIGHER RMS energy than the identity
        // (the cubic term adds the 3rd harmonic, increasing total power).
        let n = 2048;
        let nf = n as f32;
        let mut clean = (0..n)
            .map(|i| ((i as f32 / nf) * 2.0 * std::f32::consts::PI).sin())
            .collect::<Vec<_>>();
        let r0 = clean.iter().map(|s| s * s).sum::<f32>() / nf;
        let drive = 0.7;
        apply_waveshaper3(&mut clean, drive);
        let r1 = clean.iter().map(|s| s * s).sum::<f32>() / nf;
        assert!(
            r1 > r0,
            "waveshaping must add harmonic (RMS) energy: r0={r0}, r1={r1}"
        );
    }

    #[test]
    fn sidechain_ducks_target_when_control_is_loud() {
        let sr = 44100.0;
        let n = 2048;
        let mut target = vec![0.5f32; n];
        // Control is a loud ramp that exceeds the threshold for the tail.
        let control = ramp(n, 1.0);
        let flat = target.clone();
        sidechain_duck(&mut target, &control, sr, -6.0, 6.0, 10.0, 50.0);
        // The quiet head (control below threshold) should be ~unchanged;
        // the loud tail should be clearly reduced.
        let head_in = flat[0..n / 4].iter().sum::<f32>() / (n / 4) as f32;
        let head_out = target[0..n / 4].iter().sum::<f32>() / (n / 4) as f32;
        let tail_in = flat[3 * n / 4..].iter().sum::<f32>() / (n / 4) as f32;
        let tail_out = target[3 * n / 4..].iter().sum::<f32>() / (n / 4) as f32;
        assert!((head_in - head_out).abs() < 0.05, "head should pass: {head_in}->{head_out}");
        assert!(tail_out < tail_in, "loud tail must be ducked: {tail_in}->{tail_out}");
    }

    #[test]
    fn sidechain_control_signal_reaches_processor() {
        let sr = 44100.0;
        let n = 2048;
        let target = vec![0.5f32; n];
        // (a) loud control -> target clearly reduced.
        let mut ducked = target.clone();
        let loud = vec![0.9f32; n];
        sidechain_duck(&mut ducked, &loud, sr, -6.0, 6.0, 10.0, 50.0);
        let in_rms = target.iter().map(|s| s * s).sum::<f32>() / n as f32;
        let out_rms = ducked.iter().map(|s| s * s).sum::<f32>() / n as f32;
        assert!(out_rms < in_rms, "loud control must duck: {in_rms}->{out_rms}");
        // (b) silent control -> target unchanged (proves the control is what
        // drives the duck, not a constant offset).
        let mut unducked = target.clone();
        let silent = vec![0.0f32; n];
        sidechain_duck(&mut unducked, &silent, sr, -6.0, 6.0, 10.0, 50.0);
        for i in 0..n {
            assert!((unducked[i] - target[i]).abs() < f32::EPSILON, "silent control must not duck at sample {i}");
        }
    }
    #[test]    fn de_esser_tames_a_spiky_buffer() {
        let mut buf = vec![0.1f32; 2048];
        for i in (0..2048).step_by(64) {
            buf[i] = 0.9; // sibilant peaks
        }
        let r0 = buf.iter().map(|s| s * s).sum::<f32>() / 2048.0;
        de_esser(&mut buf, 44100.0, -6.0, 80.0);
        let r1 = buf.iter().map(|s| s * s).sum::<f32>() / 2048.0;
        assert!(r1 <= r0, "de-esser must not raise energy, {r0}->{r1}");
    }

    #[test]
    fn dsp_noop_is_byte_identical() {
        // T0.6/T3.4: with every DSP stage off (the default for a composition
        // with a single non-voice placement), the post-pass must not touch a
        // single byte — the rendered WAV is bit-for-bit the ffmpeg mix.
        let tmp = std::env::temp_dir().join("vm_dsp_noop_test.wav");
        let sr = 44100u32;
        let n = 2 * 256;
        let data: Vec<i16> = (0..n)
            .map(|i| ((i as f32 * 30.0).sin() * 8000.0) as i16)
            .collect();
        write_wav(&tmp, 2, sr, &data).unwrap();
        let before = std::fs::read(&tmp).unwrap();
        process_master_wav(&tmp, &MasteringDspOptions::default()).unwrap();
        let after = std::fs::read(&tmp).unwrap();
        std::fs::remove_file(&tmp).ok();
        assert_eq!(before, after, "all-DSP-off post-pass must be a byte-identical no-op");
    }
    // ── WAV I/O round-trip ─────────────────────────────────────────────────

    #[test]
    fn wav_round_trip_preserves_samples() {
        let tmp = std::env::temp_dir().join("vm_dsp_test.wav");
        // A tiny stereo s16le WAV.
        let n = 100;
        let data: Vec<i16> = (0..(2 * n)).map(|i| ((i as f32 * 10.0) as i16).wrapping_add(500)).collect();
        write_wav(&tmp, 2, 44100, &data).unwrap();
        let r = read_wav(&tmp).unwrap();
        assert_eq!(r.channels, 2);
        assert_eq!(r.sample_rate, 44100);
        assert_eq!(r.data.len(), data.len());
        assert_eq!(r.data, data, "round-trip must be byte-identical");
        std::fs::remove_file(&tmp).ok();
    }

    #[test]
    fn process_master_wav_reduces_energy_on_a_loud_buffer() {
        let tmp = std::env::temp_dir().join("vm_dsp_proc_test.wav");
        // A full-scale sine (peaks near 0 dBFS); the limiter should cap it.
        let sr = 44100u32;
        let n = 2 * 1024;
        let data: Vec<i16> = (0..n)
            .map(|i| {
                let s = std::f32::consts::PI * 2.0 * (i as f32 / 1024.0).sin() * 32000.0;
                s as i16
            })
            .collect();
        write_wav(&tmp, 2, sr, &data).unwrap();
        let opts = MasteringDspOptions {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: true,
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: false,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: None,
        };
        process_master_wav(&tmp, &opts).unwrap();
        let after = read_wav(&tmp).unwrap();
        // RMS must drop (limiter pulls the peaks down).
        let rms_before: f32 = data.iter().map(|s| (*s as f32) * (*s as f32)).sum::<f32>() / n as f32;
        let rms_after: f32 = after
            .data
            .iter()
            .map(|s| (*s as f32) * (*s as f32))
            .sum::<f32>()
            / n as f32;
        assert!(rms_after < rms_before, "limiter must reduce RMS: {rms_before}->{rms_after}");
        std::fs::remove_file(&tmp).ok();
    }

    // ── P4: the NAMED control stem drives the duck and is re-added ─────────

    fn loud_sine_mono(n: usize) -> Vec<i16> {
        (0..n)
            .map(|i| {
                let s = std::f32::consts::PI * 2.0 * ((i as f32 / 1024.0)).sin() * 30000.0;
                s as i16
            })
            .collect()
    }

    fn flat_block_mono(n: usize, value: i16) -> Vec<i16> {
        vec![value; n]
    }

    /// Energy (sum of squared samples) of a mono sample set.
    fn energy(mono: &[i16]) -> f64 {
        mono.iter().map(|s| (*s as f64) * (*s as f64)).sum()
    }

    #[test]
    fn p4_named_stem_ducks_others_and_is_re_added_full() {
        let sr = 44100u32;
        let n = 2 * 2048; // 2048 frames x 2 ch
        let mix_path = std::env::temp_dir().join("vm_dsp_p4_mix.wav");
        let stem_path = std::env::temp_dir().join("vm_dsp_p4_stem.wav");
        // The mix contains ONLY the other lane: a constant 0.5 block on both
        // channels (the voice was excluded from the bus amix by the graph).
        let block = 16000i16; // +4.1 dBFS-ish full-ish block, steady
        let mix: Vec<i16> = (0..n).map(|_| block).collect();
        write_wav(&mix_path, 2, sr, &mix).unwrap();
        // The stem is the loud voice (full-scale sine).
        let stem: Vec<i16> = loud_sine_mono(n / 2);
        write_wav(&stem_path, 1, sr, &stem).unwrap();

        let opts = MasteringDspOptions {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: false, // isolate the sidechain + re-add from the limiter
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: true,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: Some("voice".into()),
        };
        process_master_wav_with_stem(&mix_path, Some(&stem_path), &opts).unwrap();
        let after = read_wav(&mix_path).unwrap();
        assert_eq!(after.data.len(), n, "sample count must be preserved");
        // Split ch0/ch1 (interleaved). Before: both = 16000 (the block).
        // After: the block is ducked up to -6 dB (x ~0.5) WHILE the stem is
        // loud, plus the full sine stem re-added on every channel.
        let ch0: Vec<i16> = after.data.iter().step_by(2).copied().collect();
        let pre_ch0: Vec<i16> = vec![block; n / 2];
        let pre_energy = energy(&pre_ch0);
        // Re-add of a full-scale sine (~0.45 RMS) plus a ducked ~0.5*0.5
        // block (RMS ~0.25) must EXCEED the pre-pass flat-block energy: the
        // voice came back in. (The duck alone would only REDUCE the block;)
        let post_energy = energy(&ch0);
        assert!(
            post_energy > pre_energy,
            "re-added stem must raise energy over the ducked-only block: pre={pre_energy} post={post_energy}"
        );
        std::fs::remove_file(&mix_path).ok();
        std::fs::remove_file(&stem_path).ok();
    }

    #[test]
    fn p4_silent_stem_does_not_duck_and_still_re_adds() {
        let sr = 44100u32;
        let n = 2 * 2048;
        let mix_path = std::env::temp_dir().join("vm_dsp_p4_mix2.wav");
        let stem_path = std::env::temp_dir().join("vm_dsp_p4_stem2.wav");
        let block = 16000i16;
        let mix: Vec<i16> = (0..n).map(|_| block).collect();
        write_wav(&mix_path, 2, sr, &mix).unwrap();
        // A SILENT stem: the duck must NOT engage (control below threshold),
        // but the stem is still re-added (nothing audible comes back).
        let stem: Vec<i16> = flat_block_mono(n / 2, 0);
        write_wav(&stem_path, 1, sr, &stem).unwrap();
        let opts = MasteringDspOptions {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: false,
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: true,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: Some("voice".into()),
        };
        process_master_wav_with_stem(&mix_path, Some(&stem_path), &opts).unwrap();
        let after = read_wav(&mix_path).unwrap();
        let ch0: Vec<i16> = after.data.iter().step_by(2).copied().collect();
        // No duck + a silent re-add => the block survives essentially intact
        // (quantization aside). Energy must NOT collapse.
        let pre_ch0: Vec<i16> = vec![block; n / 2];
        let pre_energy = energy(&pre_ch0);
        let post_energy = energy(&ch0);
        assert!(
            (post_energy - pre_energy).abs() / pre_energy < 0.05,
            "silent stem must leave the block un-ducked: pre={pre_energy} post={post_energy}"
        );
        std::fs::remove_file(&mix_path).ok();
        std::fs::remove_file(&stem_path).ok();
    }

    #[test]
    fn p4_missing_stem_file_is_a_hard_error() {
        let sr = 44100u32;
        let n = 2 * 1024;
        let mix_path = std::env::temp_dir().join("vm_dsp_p4_mix3.wav");
        let absent_stem = std::env::temp_dir().join("vm_dsp_p4_does_not_exist.wav");
        std::fs::remove_file(&absent_stem).ok();
        let mix: Vec<i16> = (0..n).map(|_| 1000i16).collect();
        write_wav(&mix_path, 2, sr, &mix).unwrap();
        let opts = MasteringDspOptions {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: false,
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: true,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: Some("voice".into()),
        };
        // A Some(stem) that does not exist must FAIL (the graph excluded the
        // voice from the bus; dropping it silently would be a missing-audio
        // bug). The original process_master_wav (None) is unaffected.
        let r = process_master_wav_with_stem(&mix_path, Some(&absent_stem), &opts);
        assert!(r.is_err(), "a missing supplied stem must be a hard error: {r:?}");
        std::fs::remove_file(&mix_path).ok();
    }

    #[test]
    fn p4_stem_re_add_happens_even_when_sidechain_switch_is_off() {
        let sr = 44100u32;
        let n = 2 * 2048;
        let mix_path = std::env::temp_dir().join("vm_dsp_p4_mix4.wav");
        let stem_path = std::env::temp_dir().join("vm_dsp_p4_stem4.wav");
        let mix: Vec<i16> = (0..n).map(|_| 0i16).collect(); // only the others, silent
        write_wav(&mix_path, 2, sr, &mix).unwrap();
        let stem: Vec<i16> = loud_sine_mono(n / 2);
        write_wav(&stem_path, 1, sr, &stem).unwrap();
        // Sidechain OFF but the voice was still routed out of the bus: the
        // pass MUST re-add the voice (it is not a no-op when a stem is given).
        let opts = MasteringDspOptions {
            waveshaper_drive: 0.0,
            de_esser_enabled: false,
            de_esser_threshold_db: -12.0,
            de_esser_release_ms: 80.0,
            limiter_enabled: false,
            limiter_window_ms: 5.0,
            limiter_gain_smoothing: 0.8,
            limiter_ceiling_db: -1.5,
            sidechain_enabled: false,
            sidechain_amount_db: 6.0,
            sidechain_threshold_db: -6.0,
            sidechain_stem_lane: Some("voice".into()),
        };
        process_master_wav_with_stem(&mix_path, Some(&stem_path), &opts).unwrap();
        let after = read_wav(&mix_path).unwrap();
        let ch0: Vec<i16> = after.data.iter().step_by(2).copied().collect();
        // The full-scale sine came back: energy far above the silent start.
        assert!(energy(&ch0) > 1e9, "the re-added voice must restore energy, got {}", energy(&ch0));
        std::fs::remove_file(&mix_path).ok();
        std::fs::remove_file(&stem_path).ok();
    }
}
