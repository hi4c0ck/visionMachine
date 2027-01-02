//! T5.4.1b.3 (core) — the device-format bridge, pure and device-free.
//!
//! This module is the testable heart of the cpal output backend. It holds
//! NO cpal import, so its behaviour is locked by plain reference-vector
//! tests that run on any CI box with no audio device. `audio_output.rs` is
//! the thin cpal glue on top (device enumeration, stream build, the
//! no-allocation callback) and delegates every conversion to this module.
//!
//! It answers the two mismatch questions the owner pinned (acceptance #4)
//! with EXPLICIT, documented semantics:
//!   * CHANNEL mismatch: the ring is mono; the bridge UP-MIXES mono to every
//!     device channel (never down-mixes — the source has one channel).
//!   * SAMPLE-RATE mismatch: if the device rate != the ring rate the bridge
//!     LINEAR-RESAMPLES (stateful, fixed-point, deterministic, no float
//!     accumulation). Equal rates take the identity fast path.
//!   * FORMAT mismatch: the ring is f32; the bridge converts to the device
//!     sample format (i16/i32/i8) with clipping, or passes f32 through.
//!
//! arch_gate: crate-root pure cube; it imports nothing from the app layers.

// ── Device format + config (the abstract shape of "what the device wants") ─

/// The device's sample format, restricted to the formats the f32 ring can
/// produce. (cpal's `SampleFormat` is `#[non_exhaustive]`; this is the
/// producible subset.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFmt {
    F32,
    I16,
    I32,
    I8,
}

/// The negotiated output device config. Everything the callback must convert
/// to: rate × channels × format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceConfig {
    pub rate: u32,
    pub channels: u16,
    pub format: SampleFmt,
}

/// Pure negotiation: pick the best of a discrete candidate list for a target
/// playback rate. The candidate list is produced by the caller (the cpal
/// module flattens `supported_output_configs()` into these triples). Rules:
///   1. Prefer an EXACT target-rate match.
///   2. Otherwise the rate closest to the target (tie: the HIGHER rate).
///   3. Within the chosen rate, prefer the HIGHEST-precision format the ring
///      can produce (F32 > I32 > I16 > I8).
///   4. Within rate+format, prefer the FEWEST channels (1 over 2 over N) —
///      up-mixing is the bridge's job, so a mono-capable device is cheapest.
/// Returns `None` on an empty candidate list (no device, no supported config).
pub fn pick_output_config(target_rate: u32, candidates: &[(u32, u16, SampleFmt)]) -> Option<DeviceConfig> {
    if candidates.is_empty() {
        return None;
    }
    // Step 1: an exact rate match wins outright (best format + fewest chan
    // within that rate).
    let exact: Vec<&(u32, u16, SampleFmt)> = candidates
        .iter()
        .filter(|c| c.0 == target_rate)
        .collect();
    let pool = if !exact.is_empty() {
        exact
    } else {
        // Step 2: closest rate (tie -> higher rate).
        let mut best_rate = None; // (distance, rate)
        for c in candidates {
            let nd = c.0.abs_diff(target_rate);
            match best_rate {
                None => best_rate = Some((nd, c.0)),
                Some((d, r)) => {
                    if nd < d || (nd == d && c.0 > r) {
                        best_rate = Some((nd, c.0));
                    }
                }
            }
        }
        let br = best_rate.map(|(_, r)| r).unwrap();
        candidates.iter().filter(|c| c.0 == br).collect()
    };
    // Step 3 + 4: within the pool, best = highest-precision format (F32 >
    // I32 > I16 > I8), then fewest channels (1 over 2 over N) — up-mixing is
    // the bridge's job, so a mono-capable device is cheapest. min_by_key
    // prefers the SMALLEST key, so negate the precision rank.
    let fmt_rank = |f: SampleFmt| -> u8 {
        match f {
            SampleFmt::F32 => 3,
            SampleFmt::I32 => 2,
            SampleFmt::I16 => 1,
            SampleFmt::I8 => 0,
        }
    };
    pool
        .iter()
        .min_by_key(|c| ((4u8 - fmt_rank(c.2)), c.1))
        .map(|c| DeviceConfig {
            rate: c.0,
            channels: c.1,
            format: c.2,
        })
}

// ── Channel up-mix (mono -> N) ─────────────────────────────────────────────

/// Copy a mono frame buffer into an interleaved N-channel buffer (each
/// channel gets the same sample). Allocation-free: writes into `out`.
/// `out.len()` must be `frames * channels`.
pub fn upmix_mono_into(mono: &[f32], channels: u16, out: &mut [f32]) {
    let frames = out.len().div_euclid(channels.max(1) as usize);
    for f in 0..frames.min(mono.len()) {
        for ch in 0..channels {
            out[(f * channels as usize) + ch as usize] = mono[f];
        }
    }
}

// ── f32 -> integer format conversion (clipping, scale by full range) ───────

pub fn f32_to_i16_slice(src: &[f32], out: &mut [i16]) {
    for (i, &v) in src.iter().enumerate() {
        out[i] = (v.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
    }
}

pub fn f32_to_i32_slice(src: &[f32], out: &mut [i32]) {
    for (i, &v) in src.iter().enumerate() {
        out[i] = (v.clamp(-1.0, 1.0) * i32::MAX as f32).round() as i32;
    }
}

pub fn f32_to_i8_slice(src: &[f32], out: &mut [i8]) {
    for (i, &v) in src.iter().enumerate() {
        out[i] = (v.clamp(-1.0, 1.0) * i8::MAX as f32).round() as i8;
    }
}

// ── Stateful linear resampler (fixed-point, deterministic, no drift) ───────

/// A sample-accurate linear resampler from the ring rate to the device rate.
/// Position is a Q24 fixed-point source index so the rate ratio is exact and
/// never accumulates float error. The resampler "waits" on underrun (the
/// source position does not advance past the real data it was given), so a
/// short drain yields silence + a brief hold, not a jump — the documented
/// underrun policy.
#[derive(Debug, Clone, Copy)]
pub struct Resampler {
    /// Global fractional source position (ring-rate samples, Q24).
    pos_q24: u128,
    /// Per-device-frame advance in Q24 = ring_rate * 2^24 / device_rate.
    step_q24: u128,
}

impl Resampler {
    /// Build a resampler ring-rate -> device-rate. `None` when either rate is
    /// zero (degenerate, the caller must not resample).
    pub fn new(ring_rate: u32, device_rate: u32) -> Option<Self> {
        if ring_rate == 0 || device_rate == 0 {
            return None;
        }
        let step = (ring_rate as u128) * ((1u128 << 24)) / (device_rate as u128);
        Some(Self {
            pos_q24: 0,
            step_q24: step,
        })
    }

    pub fn reset(&mut self) {
        self.pos_q24 = 0;
    }

    /// The integer source frame the resampler is currently positioned at.
    /// (== the total ring samples consumed so far — the caller keeps this in
    /// step with the ring's drained count.)
    pub fn consumed_frames(&self) -> u64 {
        (self.pos_q24 >> 24) as u64
    }

    /// Render `out.len()` device-rate mono samples into `out` from the
    /// drained ring-rate buffer `avail` (a contiguous slice of the ring-rate
    /// stream starting at this resampler's current absolute position). Returns
    /// how many TRAILING frames of `avail` to carry forward: the resampler's
    /// look-ahead reads one frame past its last consumed frame, so those
    /// not-yet-reached drained frames are re-served on the next drain. 0 on
    /// underrun (the position clamps to the real data; nothing is retained).
    ///
    /// Policy (locked by tests): linear interpolation at the exact
    /// ring_rate/device_rate ratio (no float drift); at the slice edge the
    /// last sample is held (zero-order), not extrapolated; underrun fills the
    /// remainder with silence and CLAMPS the position to the end of the real
    /// data so the source "waits" (no skip, no repeat).
    pub fn render(&mut self, avail: &[f32], out: &mut [f32]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let base = (self.pos_q24 >> 24) as usize;
        let mut underrun = false;
        for i in 0..out.len() {
            let target_q24 = self.pos_q24 + (i as u128) * self.step_q24;
            let target_int = (target_q24 >> 24) as usize;
            let frac = ((target_q24 & ((1u128 << 24) - 1)) as f32) / 16777216.0_f32; // 2^24
            let local = target_int.saturating_sub(base);
            if local < avail.len() {
                let a = avail[local];
                let b = if local + 1 < avail.len() { avail[local + 1] } else { a };
                out[i] = a + (b - a) * frac; // linear interp (edge -> hold)
            } else {
                out[i] = 0.0; // underrun: silence, the source waits
                underrun = true;
            }
        }
        if underrun {
            // Clamp to the end of the real data; nothing to carry (the
            // resampler will re-derive from the next slice at this position).
            self.pos_q24 = ((base + avail.len()) as u128) << 24;
            0
        } else {
            // Normal: advance exactly out.len() device frames (the precise
            // ring_rate/device_rate ratio). The integer ring frames reached is
            // where the look-ahead begins; carry the not-yet-reached tail.
            let advance_int = ((out.len() as u128) * self.step_q24 >> 24) as usize;
            self.pos_q24 += (out.len() as u128) * self.step_q24;
            avail.len().saturating_sub(advance_int)
        }
    }
}

// ── The per-callback orchestrator (pure; the cpal callback calls this) ─────
//
// Holds EVERYTHING the real-time callback needs, pre-allocated at construction
// so the callback body allocates NOTHING: a carry-over tail (the resampler's
// look-ahead that was drained-but-not-consumed last call, so no sample is
// lost between callbacks), a fresh-drain scratch, a combined logical buffer,
// and the device-rate mono output (pre up-mix). The ring is NOT a field:
// the caller drains it and hands the result to [`step`], so this type stays
// ring-free and unit-testable without a PcmRing.
#[derive(Debug)]
pub struct BridgeState {
    pub resampler: Option<Resampler>, // None when ring rate == device rate
    pub ring_rate: u32,
    pub cfg: DeviceConfig,
    /// Pre-allocated carry-over (drained-but-unconsumed ring frames). Capacity
    /// is the worst-case look-ahead; `carry_len` is the live count.
    carry: Vec<f32>,
    pub carry_len: usize,
    /// Fresh-drain target (the cpal callback fills it from PcmRing).
    pub scratch_ring: Vec<f32>,
    /// Combined carry+fresh logical stream the resampler reads from.
    logical: Vec<f32>,
    /// Pre-allocated device-rate mono (post-resample, pre up-mix).
    pub scratch_dev_mono: Vec<f32>,
}

impl BridgeState {
    /// Build the pre-allocated callback state. `max_device_frames` is the
    /// cpal per-callback frame budget (from `Stream::buffer_size()` or a
    /// documented cap); every scratch is sized so the callback never allocates.
    pub fn new(ring_rate: u32, cfg: &DeviceConfig, max_device_frames: usize) -> Self {
        let resampler = if ring_rate == cfg.rate {
            None
        } else {
            Resampler::new(ring_rate, cfg.rate)
        };
        // Worst-case ring frames to fill `max_device_frames` at the device
        // rate (ceil of the ratio, +1 for the resampler's look-ahead).
        let ring_need = Self::ceil_ratio(max_device_frames, ring_rate, cfg.rate) + 1;
        Self {
            resampler,
            ring_rate,
            cfg: *cfg,
            carry: vec![0.0f32; ring_need],
            carry_len: 0,
            scratch_ring: vec![0.0f32; ring_need],
            logical: vec![0.0f32; ring_need * 2], // carry(≤ring_need) + fresh(≤ring_need)
            scratch_dev_mono: vec![0.0f32; max_device_frames],
        }
    }

    fn ceil_ratio(n: usize, num: u32, den: u32) -> usize {
        let num = num as usize;
        let den = den.max(1) as usize;
        n.checked_mul(num)
            .and_then(|x| x.checked_add(den - 1))
            .map(|x| x / den)
            .unwrap_or(n)
    }

    /// The number of ring-rate frames this callback must drain to fill
    /// `device_frames` device frames (look-ahead included). The caller drains
    /// exactly this many from the PcmRing and hands them to [`Self::step`].
    pub fn ring_frames_needed(&self, device_frames: usize) -> usize {
        match &self.resampler {
            None => device_frames, // 1:1, no look-ahead needed
            Some(_) => Self::ceil_ratio(device_frames, self.ring_rate, self.cfg.rate) + 1,
        }
    }

    /// Advance one callback: fold the freshly-drained ring frames (already in
    /// `self.scratch_ring`, filled by the caller via `PcmRing::drain_into`) into
    /// the carry, produce `device_frames` device-rate mono samples into
    /// `scratch_dev_mono` (silence + hold on underrun), and retain the
    /// unconsumed look-ahead as the new carry. No allocation. The caller passes
    /// ONLY the count of real drained frames — this method reads its own
    /// `scratch_ring`, so `&mut self` never aliases an external slice. Returns
    /// the number of device frames produced.
    pub fn step(&mut self, fresh_count: usize, device_frames: usize) -> usize {
        let n = device_frames.min(self.scratch_dev_mono.len());
        let out = &mut self.scratch_dev_mono[..n];
        match &mut self.resampler {
            None => {
                // Equal-rate 1:1: the drained frames ARE the output (no
                // look-ahead to retain; underrun already padded by the ring).
                let n = out.len().min(fresh_count);
                out[..n].copy_from_slice(&self.scratch_ring[..n]);
                for s in out[n..].iter_mut() {
                    *s = 0.0;
                }
                self.carry_len = 0;
                out.len() // the whole device frame is valid (real + silence pad)
            }
            Some(r) => {
                // Build the logical stream: carry[..] ++ fresh[..], in place.
                let fresh_n = self.scratch_ring.len().min(fresh_count);
                self.logical[..self.carry_len].copy_from_slice(&self.carry[..self.carry_len]);
                self.logical[self.carry_len..self.carry_len + fresh_n]
                    .copy_from_slice(&self.scratch_ring[..fresh_n]);
                let total = self.carry_len + fresh_n;
                // `render` returns the RETAIN count (the trailing frames the
                // resampler still looks ahead into, 0 on underrun). The new
                // carry is exactly that tail of the logical stream.
                let retain = r.render(&self.logical[..total], out);
                let retain = retain.min(total).min(self.carry.len());
                self.carry[..retain].copy_from_slice(&self.logical[total - retain..total]);
                self.carry_len = retain;
                out.len() // device frames produced (consistent with the 1:1 branch)
            }
        }
    }

    /// Reset the carry + resampler position (a seek / device loss / swap).
    pub fn reset(&mut self) {
        self.carry_len = 0;
        if let Some(r) = &mut self.resampler {
            r.reset();
        }
    }
}

// ── The final callback step, device-free: up-mix mono + f32→device-format ──
//
// `cpal`'s per-format `SizedSample` types are the 4 the f32 ring can produce
// (f32/i16/i32/i8). `IntoSample` gives each an explicit, deterministic
// f32→T conversion (clipped to the format's range), so the callback's last
// line is testable with no device. (cpal's own `FromSample` is not used: we
// want OUR clipping semantics, locked by reference-vector tests.)

pub trait IntoSample: Copy {
    fn from_f32(v: f32) -> Self;
}
impl IntoSample for f32 { fn from_f32(v: f32) -> f32 { v } }
impl IntoSample for i16 { fn from_f32(v: f32) -> i16 { (v.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16 } }
impl IntoSample for i32 { fn from_f32(v: f32) -> i32 { (v.clamp(-1.0, 1.0) * (i32::MAX as f32)).round() as i32 } }
impl IntoSample for i8  { fn from_f32(v: f32) -> i8  { (v.clamp(-1.0, 1.0) * i8::MAX as f32).round() as i8 } }

/// Up-mix a device-rate MONO frame buffer into an interleaved N-channel
/// device buffer and convert f32→`T` in one pass (no intermediate scratch).
/// `out.len()` must be `frames * channels`; `out` is filled for
/// `frames.min(mono.len())` frames and SILENCE beyond (underrun).
/// Allocation-free: writes directly into `out`.
pub fn fill_interleaved<T: IntoSample + Copy>(mono: &[f32], channels: u16, out: &mut [T]) {
    let ch = channels.max(1) as usize;
    let frames = out.len().div_euclid(ch);
    for f in 0..frames {
        let s = if f < mono.len() { T::from_f32(mono[f]) } else { T::from_f32(0.0) };
        for c in 0..ch {
            out[(f * ch) + c] = s;
        }
    }
}

// ── Tests (reference vectors — no device, no cpal) ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_prefers_exact_rate_then_precision_then_fewer_channels() {
        let c = vec![
            (44100, 2, SampleFmt::I16),
            (48000, 2, SampleFmt::I16),
            (48000, 1, SampleFmt::I16), // exact rate + mono + I16
            (48000, 2, SampleFmt::F32), // exact rate, stereo, F32
        ];
        let best = pick_output_config(48000, &c).unwrap();
        assert_eq!(best.rate, 48000);
        // Within 48000: F32 (highest precision) beats I16; within F32 only
        // the stereo one exists; so stereo F32 wins over mono I16.
        assert_eq!(best.format, SampleFmt::F32);
        assert_eq!(best.channels, 2);
    }

    #[test]
    fn pick_within_same_rate_prefers_precision_over_channel_count() {
        let c = vec![
            (48000, 2, SampleFmt::I16),
            (48000, 1, SampleFmt::F32), // mono but F32 (higher precision)
        ];
        let best = pick_output_config(48000, &c).unwrap();
        assert_eq!(best.format, SampleFmt::F32, "precision wins over channel count");
    }

    #[test]
    fn pick_closest_rate_when_no_exact_and_prefers_higher_on_tie() {
        // 48000 target; candidates 44100 and 48000-2=47976? no. Use 44100
        // (d=3900) vs 48000 exact present? make no exact: 40000 & 56000.
        let c = vec![(40000, 2, SampleFmt::I16), (56000, 2, SampleFmt::I16)];
        let best = pick_output_config(48000, &c).unwrap();
        // d(40000)=8000, d(56000)=8000 -> tie -> higher rate = 56000.
        assert_eq!(best.rate, 56000, "tie breaks to the higher rate");
    }

    #[test]
    fn fill_interleaved_upmixes_and_converts_f32()
    {
        let mono = [0.5f32, -1.0, 2.0]; // 3 frames, mono
        let mut out = [0f32; 6]; // 3 frames x 2 ch
        fill_interleaved::<f32>(&mono, 2, &mut out);
        assert_eq!(out, [0.5, 0.5, -1.0, -1.0, 2.0, 2.0]);
    }

    #[test]
    fn fill_interleaved_converts_to_i16_clipped()
    {
        let mono = [0.5f32, 2.0, -3.0]; // 0.5 -> half-scale; 2.0/-3.0 clip
        let mut out = [0i16; 3];
        fill_interleaved::<i16>(&mono, 1, &mut out);
        assert_eq!(out[0], (0.5f32 * i16::MAX as f32).round() as i16);
        assert_eq!(out[1], i16::MAX, "over-range clips to full scale");
        assert_eq!(out[2], -i16::MAX, "under-range clips to -full scale");
    }

    #[test]
    fn fill_interleaved_silences_beyond_the_mono_len()
    {
        let mono = [0.4f32]; // only 1 real frame
        let mut out = [0i16; 4]; // 4 frames x 1ch requested, only 1 real
        fill_interleaved::<i16>(&mono, 1, &mut out);
        assert_eq!(out[0], (0.4f32 * i16::MAX as f32).round() as i16);
        assert_eq!(out[1], 0, "beyond the real frames -> silence");
        assert_eq!(out[3], 0);
    }

    #[test]
    fn pick_empty_is_none() {
        assert_eq!(pick_output_config(48000, &[]), None);
    }

    #[test]
    fn upmix_fills_all_channels_identically() {
        let mono = [0.25f32, -0.5, 1.0];
        let mut out = vec![0.0f32; 3 * 2]; // 3 frames x 2 ch
        upmix_mono_into(&mono, 2, &mut out);
        assert_eq!(out, [0.25, 0.25, -0.5, -0.5, 1.0, 1.0]);
    }

    #[test]
    fn f32_to_i16_clips_and_scales() {
        let src = [0.0f32, 1.0, -1.0, 0.5, 2.0, -3.0];
        let mut out = [0i16; 6];
        f32_to_i16_slice(&src, &mut out);
        assert_eq!(out[0], 0);
        assert_eq!(out[1], i16::MAX);
        assert_eq!(out[2], i16::MIN.max(-i16::MAX)); // -1.0 -> -(32767)
        assert_eq!(out[3], (0.5 * i16::MAX as f32).round() as i16);
        assert_eq!(out[4], i16::MAX, "over-range clips to full scale");
        assert_eq!(out[5], i16::MIN.max(-i16::MAX), "under-range clips");
    }

    #[test]
    fn resampler_equal_rate_is_identity() {
        let mut r = Resampler::new(48000, 48000).unwrap();
        let avail = [0.1f32, 0.3, 0.5, 0.7];
        let mut out = [0.0f32; 4];
        // 48k -> 48k: 1:1, so out == avail (the resampler is the identity).
        // (The bridge fast-paths this, but the resampler must agree.)
        r.render(&avail, &mut out);
        assert!((out[0] - 0.1).abs() < 1e-6);
        assert!((out[3] - 0.7).abs() < 1e-6);
        assert_eq!(r.consumed_frames(), 4, "1:1 -> exactly the 4 ring frames consumed");
    }

    #[test]
    fn resampler_downsamples_with_correct_ratio() {
        // 48000 -> 24000 = factor 2: device sample i should equal the ring
        // frame at 2*i (no interpolation fraction).
        let mut r = Resampler::new(48000, 24000).unwrap();
        let avail: Vec<f32> = (0..16).map(|i| i as f32 * 0.1).collect();
        let mut out = [0.0f32; 8];
        r.render(&avail, &mut out);
        assert!((out[0] - 0.0).abs() < 1e-5, "device[0] ~ ring[0]");
        assert!((out[1] - 0.2).abs() < 1e-4, "device[1] ~ ring[2] (2x)");
        assert!((out[2] - 0.4).abs() < 1e-4, "device[2] ~ ring[4]");
        assert_eq!(r.consumed_frames(), 16, "8 device frames @2:1 -> 16 ring frames");
    }

    #[test]
    fn resampler_upsamples_interpolates() {
        // 44100 -> 48000: device frame i is at source i * 44100/48000.
        let mut r = Resampler::new(44100, 48000).unwrap();
        let avail: Vec<f32> = (0..64).map(|i| i as f32).collect();
        let mut out = [0.0f32; 10];
        r.render(&avail, &mut out);
        // device[0] ~ 0; device[9] ~ 9 * 44100/48000 = 8.26875.
        assert!((out[0] - 0.0).abs() < 1e-4);
        assert!((out[9] - 8.26875).abs() < 0.2, "linear interp at the 44.1/48 ratio");
        assert_eq!(
            r.consumed_frames(),
            9,
            "10 device frames @44.1/48 -> floor(9.1875) = ring frame 9"
        );
    }

    #[test]
    fn resampler_underrun_waits_at_last_real_sample() {
        // Only 4 real frames available but the resampler wants more for 16
        // device frames: the tail is silence and the position clamps to the
        // end of the real data (no skip, no repeat).
        let mut r = Resampler::new(48000, 24000).unwrap(); // 1 device = 2 ring
        let avail = [0.0f32, 1.0, 2.0, 3.0]; // only 4 real ring frames
        let mut out = [0.0f32; 16];
        let consumed = r.render(&avail, &mut out);
        assert!(consumed <= avail.len(), "never consume past the real data");
        // The tail (beyond the real data) must be silence:
        assert!(out[12..].iter().all(|&v| v == 0.0), "underrun tail is silence");
        // The position clamped: consumed_frames == the end of real data.
        assert_eq!(r.consumed_frames() as usize, 4, "position waits at the real data end");
    }

    #[test]
    fn bridge_state_needs_correct_ring_frames() {
        // Equal rate: 1:1. 48 device frames -> 48 ring frames.
        let cfg = DeviceConfig { rate: 48000, channels: 1, format: SampleFmt::F32 };
        let st = BridgeState::new(48000, &cfg, 48);
        assert_eq!(st.ring_frames_needed(48), 48);
        // Down to half rate: 48 device frames @44100 from a 48000 ring ->
        // ~ 48*48000/44100 + 1.
        let cfg2 = DeviceConfig { rate: 44100, channels: 1, format: SampleFmt::F32 };
        let st2 = BridgeState::new(48000, &cfg2, 48);
        let n = st2.ring_frames_needed(48);
        assert!(n >= 48 && n <= 48 * 48000 / 44100 + 2, "ceil ratio + look-ahead");
    }

    #[test]
    fn step_equal_rate_is_a_copy() {
        let cfg = DeviceConfig { rate: 48000, channels: 1, format: SampleFmt::F32 };
        let mut st = BridgeState::new(48000, &cfg, 8);
        let drained = [0.1f32, 0.2, 0.3];
        // The caller places the drained ring frames in scratch_ring, then
        // passes only the count.
        st.scratch_ring[..3].copy_from_slice(&drained);
        let n = st.step(3, 3);
        assert_eq!(n, 3);
        assert!((st.scratch_dev_mono[0] - 0.1).abs() < 1e-6);
        assert!((st.scratch_dev_mono[2] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn step_resample_continues_from_the_correct_ring_position() {
        // 48000 ring -> 24000 device = 2:1. The resampler tracks its own
        // absolute ring position, so consecutive callbacks must read
        // CONTIGUOUS ring frames (the look-ahead carry keeps the slice edge
        // correct). Ring value == frame index here, so the output directly
        // shows which ring frame each device sample hit.
        let cfg = DeviceConfig { rate: 24000, channels: 1, format: SampleFmt::F32 };
        let mut st = BridgeState::new(48000, &cfg, 4);
        let a: [f32; 4] = [0.0, 1.0, 2.0, 3.0];
        let b: [f32; 4] = [4.0, 5.0, 6.0, 7.0];
        // Step 1: device frames 0,1 -> ring frames 0,2.
        st.scratch_ring[..4].copy_from_slice(&a);
        st.step(4, 2);
        let o1a = st.scratch_dev_mono[0];
        let o1b = st.scratch_dev_mono[1];
        // Step 2: the resampler has advanced to ring frame 4; the next 2
        // device frames hit ring 4,6.
        st.scratch_ring[..4].copy_from_slice(&b);
        st.step(4, 2);
        let o2a = st.scratch_dev_mono[0];
        let o2b = st.scratch_dev_mono[1];
        assert!((o1a - 0.0).abs() < 0.15, "device[0] ~ ring 0");
        assert!((o1b - 2.0).abs() < 0.25, "device[1] ~ ring 2");
        assert!((o2a - 4.0).abs() < 0.3, "step 2 continues from ring 4");
        assert!((o2b - 6.0).abs() < 0.3, "device[3] ~ ring 6");
    }
}
