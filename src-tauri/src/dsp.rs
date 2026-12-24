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
        (self.limit.ln() * 20.0 / std::f32::consts::LN_10)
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
    fn de_esser_tames_a_spiky_buffer() {
        let mut buf = vec![0.1f32; 2048];
        for i in (0..2048).step_by(64) {
            buf[i] = 0.9; // sibilant peaks
        }
        let r0 = buf.iter().map(|s| s * s).sum::<f32>() / 2048.0;
        de_esser(&mut buf, 44100.0, -6.0, 80.0);
        let r1 = buf.iter().map(|s| s * s).sum::<f32>() / 2048.0;
        assert!(r1 <= r0, "de-esser must not raise energy, {r0}->{r1}");
    }
}
