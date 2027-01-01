//! T5.3.0a — Project Timebase: the canonical editing coordinate for the Cut.
//!
//! One pure cube (no app-layer imports, `arch_gate`-clean) that fixes the time
//! model so a later stage builds a timeline + playback on a PROVEN foundation
//! instead of re-inventing coordinates. Three separate time spaces, one rule:
//!
//!   * **Project Timeline** — the editing base. A [`ProjectTimebase`] is the
//!     exact rational fps `fps_num / fps_den`; placement start/end are whole
//!     Project Frames in a half-open `[start, end)` range.
//!   * **Source Timeline** — the material's own samples + sample rate (its own
//!     base, never the editing unit).
//!   * **Playback Timeline** — output PCM samples, DERIVED from the Project
//!     Timeline; never a float-seconds intermediate.
//!
//! Every transform below is exact integer (i128) math with ONE documented
//! round-half-up policy and explicit overflow checks. A samples-per-frame value
//! is NEVER pre-rounded and re-accumulated (§3: each boundary is computed
//! independently from its absolute Project position — see the `no_accumulation`
//! tests). `PipeTimeline` (commands/pipeline_timeline.rs) already owns the
//! cumulative per-pipe windows with per-clip fps; this cube is the shared
//! coordinate + transform contract it and the frontend both rely on.

/// A validation/overflow error from the timebase transforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimebaseError {
    /// `fps_den == 0` (an undefined fps).
    ZeroFpsDenominator,
    /// `fps_num == 0` (an fps of 0 is not a usable editing base).
    InvalidFps,
    /// A negative Project Frame.
    NegativeFrame,
    /// `end < start` in a [`FrameRange`].
    InvertedRange,
    /// A source range with a non-positive sample rate or inverted bounds.
    InvalidSourceRange,
    /// An intermediate i128 multiply/product overflowed.
    Overflow,
}

/// The canonical Project timebase: the exact rational fps `fps_num / fps_den`.
/// This is the single source of truth for editing coordinates — stored frames
/// are integer Project Frames, never float seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectTimebase {
    pub fps_num: u64,
    pub fps_den: u64,
}

impl ProjectTimebase {
    /// Build a timebase, validating the rational fps is well-formed.
    pub fn new(fps_num: u64, fps_den: u64) -> Result<Self, TimebaseError> {
        if fps_den == 0 {
            return Err(TimebaseError::ZeroFpsDenominator);
        }
        if fps_num == 0 {
            return Err(TimebaseError::InvalidFps);
        }
        Ok(Self { fps_num, fps_den })
    }

    /// Common project bases (the §6 required fps set, as exact rationals).
    pub const fn fps24() -> Self { Self::named(24, 1) }
    pub const fn fps25() -> Self { Self::named(25, 1) }
    pub const fn fps30() -> Self { Self::named(30, 1) }
    /// NTSC 29.97 = 30000/1001 (never the float 29.97).
    pub const fn fps29_97() -> Self { Self::named(30000, 1001) }
    /// NTSC 23.976 = 24000/1001.
    pub const fn fps23_976() -> Self { Self::named(24000, 1001) }
    const fn named(n: u64, d: u64) -> Self { Self { fps_num: n, fps_den: d } }

    /// Exact Project Frame → seconds as an (unreduced) rational `(num, den)`:
    /// `T(F) = F * fps_den / fps_num`. Display may reduce/f64; the stored
    /// editing coordinate stays the integer `F`.
    pub fn frame_to_seconds_rational(&self, frame: i128) -> (i128, i128) {
        (frame * i128::from(self.fps_den), i128::from(self.fps_num))
    }

    /// Build a timebase from an already-resolved session rational fps
    /// `(num, den)` — the infallible constructor for the production paths
    /// (`PipeTimeline` / the composer resolver), which always supply a usable
    /// pair. `den == 0` is normalized to 1 (the same convention the exact
    /// math uses). This does NOT re-validate: a zero `num` degenerates the
    /// transforms to the silent (0-sample) result already guarded in
    /// `frame_to_output_samples`, never a panic. (Contrast `new`, which
    /// rejects the pair; the timeline path has already resolved `num >= 1`.)
    pub fn from_session_fps(num: u32, den: u32) -> Self {
        Self {
            fps_num: u64::from(num),
            fps_den: if den == 0 { 1 } else { u64::from(den) },
        }
    }

    /// Exact Project Frame → audio DELAY in whole milliseconds (the `adelay`
    /// unit ffmpeg supports), via the ONE round-half-up policy:
    /// `roundHalfUp(F * fps_den * 1000 / fps_num)`. Derived straight from the
    /// absolute frame — no intermediate sample value and no float, so a delay
    /// gains no extra error from a milliseconds round-trip (§C1 lock #4).
    pub fn frame_to_delay_ms(&self, frame: i128) -> Result<i128, TimebaseError> {
        if frame < 0 {
            return Err(TimebaseError::NegativeFrame);
        }
        let numerator = frame
            .checked_mul(i128::from(self.fps_den))
            .and_then(|a| a.checked_mul(1000))
            .ok_or(TimebaseError::Overflow)?;
        let denominator = i128::from(self.fps_num);
        if denominator == 0 {
            return Ok(0);
        }
        Ok(round_half_up_div(numerator, denominator))
    }

    /// Exact rational SECONDS `num/den` (den > 0) → whole Project Frame, the
    /// inverse of [`Self::frame_to_seconds_rational`], via the ONE
    /// round-half-up policy: `roundHalfUp(num * fps_num / (den * fps_den))`.
    /// This is the C2 conversion — a Pipe window's rational start in seconds
    /// mapped to a Project frame WITHOUT ever touching f64 (the old
    /// `w.start.to_f64() * fps as f64` drift point).
    pub fn frame_from_seconds_rational(&self, num: i128, den: i128) -> Result<i128, TimebaseError> {
        if den <= 0 {
            return Err(TimebaseError::InvertedRange);
        }
        let n = num
            .checked_mul(i128::from(self.fps_num))
            .ok_or(TimebaseError::Overflow)?;
        let d = den
            .checked_mul(i128::from(self.fps_den))
            .ok_or(TimebaseError::Overflow)?;
        if num < 0 {
            return Err(TimebaseError::NegativeFrame);
        }
        Ok(round_half_up_div(n, d))
    }

    /// Exact Project Frame → output-sample position at a rational output rate
    /// `out_rate_num / out_rate_den` (`rate_den == 0` is read as `1`, matching
    /// the existing `master_time_to_audio_samples`). `S(F) =
    /// roundHalfUp(F * fps_den * rate_num / (fps_num * rate_den))`. Each call
    /// computes from the absolute `F` — never from a per-frame delta.
    ///
    /// Returns the position in `i128` (real content fits `i64`; `i128` keeps
    /// pathological inputs exact). A zero output rate yields 0.
    pub fn frame_to_output_samples(
        &self,
        frame: i128,
        out_rate_num: u64,
        out_rate_den: u64,
    ) -> Result<i128, TimebaseError> {
        if frame < 0 {
            return Err(TimebaseError::NegativeFrame);
        }
        let rate_den = if out_rate_den == 0 { 1u64 } else { out_rate_den };
        // numerator = frame * fps_den * rate_num (exact, overflow-checked).
        let numerator = frame
            .checked_mul(i128::from(self.fps_den))
            .and_then(|a| a.checked_mul(i128::from(out_rate_num)))
            .ok_or(TimebaseError::Overflow)?;
        // denominator = fps_num * rate_den (both > 0 after validation).
        let denominator = i128::from(self.fps_num)
            .checked_mul(i128::from(rate_den))
            .ok_or(TimebaseError::Overflow)?;
        if denominator == 0 {
            return Ok(0); // a zero output rate produces a silent stream.
        }
        Ok(round_half_up_div(numerator, denominator))
    }

    /// A half-open `[start, end)` Project range → `(S_start, S_end, S_dur)`
    /// output-sample positions, each boundary computed INDEPENDENTLY from its
    /// absolute frame (the §3 critical rule — `S_dur` is `S_end - S_start`,
    /// never a sum of rounded per-frame deltas).
    pub fn range_to_output_samples(
        &self,
        r: &FrameRange,
        out_rate_num: u64,
        out_rate_den: u64,
    ) -> Result<(i128, i128, i128), TimebaseError> {
        let s = self.frame_to_output_samples(i128::from(r.start_frame), out_rate_num, out_rate_den)?;
        let e = self.frame_to_output_samples(i128::from(r.end_frame), out_rate_num, out_rate_den)?;
        Ok((s, e, e - s))
    }
}

impl Default for ProjectTimebase {
    fn default() -> Self {
        Self::fps24()
    }
}

/// A half-open `[start_frame, end_frame)` Project placement range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRange {
    pub start_frame: i64,
    pub end_frame: i64,
}

impl FrameRange {
    /// Validate `start >= 0` and `end >= start` (non-empty or empty, never inverted).
    pub fn new(start_frame: i64, end_frame: i64) -> Result<Self, TimebaseError> {
        if start_frame < 0 || end_frame < start_frame {
            return Err(TimebaseError::InvertedRange);
        }
        Ok(Self { start_frame, end_frame })
    }
    /// Whole number of Project Frames in the range (0 when start == end).
    pub fn duration_frames(&self) -> u64 {
        u64::try_from(self.end_frame - self.start_frame).unwrap_or(u64::MAX)
    }
}

/// The source material's own time base (NOT the editing unit). Samples + rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRange {
    pub start_sample: i64,
    pub end_sample: i64,
    pub sample_rate: i64,
}

impl SourceRange {
    /// Validate a non-positive sample rate and inverted or EMPTY bounds. A
    /// source range is material: zero samples carry nothing, so `end > start`
    /// strictly (contrast `FrameRange`, where an empty `[x, x)` placement is
    /// a legitimate editor state).
    pub fn new(start_sample: i64, end_sample: i64, sample_rate: i64) -> Result<Self, TimebaseError> {
        if sample_rate <= 0 || start_sample < 0 || end_sample <= start_sample {
            return Err(TimebaseError::InvalidSourceRange);
        }
        Ok(Self { start_sample, end_sample, sample_rate })
    }
    /// Whole samples in the source range (exact; the source's own base).
    pub fn duration_samples(&self) -> i64 {
        self.end_sample - self.start_sample
    }
}

/// A derived playback position: a Project frame mapped to an output-sample
/// index at a concrete output rate. Pure data (no clock; that is §0c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybackPosition {
    pub project_frame: i128,
    pub output_sample: i128,
    pub output_sample_rate: u64,
}

impl PlaybackPosition {
    /// Map a Project frame to its output-sample position using the timebase +
    /// output rate (the §2.3 Playback Timeline derivation).
    pub fn from_project_frame(
        tb: &ProjectTimebase,
        project_frame: i128,
        out_rate_num: u64,
        out_rate_den: u64,
    ) -> Result<Self, TimebaseError> {
        let output_sample = tb.frame_to_output_samples(project_frame, out_rate_num, out_rate_den)?;
        // The position is computed against the FULL rational output rate
        // `out_rate_num / out_rate_den`; `output_sample_rate` records that
        // rate's whole-Hz numerator (exact only when den == 1 — for a
        // fractional rate the effective Hz is `num / den`).
        Ok(Self {
            project_frame,
            output_sample,
            output_sample_rate: out_rate_num,
        })
    }
}

/// Round-half-up for `num / den` with `den > 0` and `num >= 0` (0.5 rounds UP).
/// The single, documented rounding policy for every Project→sample boundary.
pub fn round_half_up_div(num: i128, den: i128) -> i128 {
    debug_assert!(den > 0, "round_half_up_div: denominator must be positive");
    let q = num / den;
    let r = num % den;
    if 2 * r >= den { q + 1 } else { q }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── round-half-up policy ───────────────────────────────────────────────
    #[test]
    fn round_half_up_policy() {
        assert_eq!(round_half_up_div(0, 1), 0);
        assert_eq!(round_half_up_div(3, 2), 2); // 1.5 -> 2 (half rounds up)
        assert_eq!(round_half_up_div(1, 2), 1); // 0.5 -> 1 (half rounds up)
        assert_eq!(round_half_up_div(1, 4), 0); // 0.25 -> 0 (below half)
        assert_eq!(round_half_up_div(44100, 1), 44100); // exact
        assert_eq!(round_half_up_div(44099, 1), 44099);
    }

    // ── timebase validation ────────────────────────────────────────────────
    #[test]
    fn timebase_rejects_zero_or_inverted_fps() {
        assert_eq!(ProjectTimebase::new(24, 0), Err(TimebaseError::ZeroFpsDenominator));
        assert_eq!(ProjectTimebase::new(0, 1), Err(TimebaseError::InvalidFps));
        assert_eq!(ProjectTimebase::fps24().fps_num, 24);
        assert_eq!(ProjectTimebase::fps29_97().fps_num, 30000);
        assert_eq!(ProjectTimebase::fps29_97().fps_den, 1001);
        assert_eq!(ProjectTimebase::fps23_976().fps_num, 24000);
    }

    // ── §6.10: Project Frame → Playback samples, whole fps ─────────────────
    #[test]
    fn whole_fps_frame_to_samples_exact() {
        let tb24 = ProjectTimebase::fps24();
        // 24 fps @ 44100 Hz: S(F) = F*44100/24. Frame 1 = 44100/24 = 1837.5 -> 1838.
        assert_eq!(tb24.frame_to_output_samples(1, 44100, 1).unwrap(), 1838);
        // Frame 24 (= 1.0 s) = 44100 exactly.
        assert_eq!(tb24.frame_to_output_samples(24, 44100, 1).unwrap(), 44100);
        let tb30 = ProjectTimebase::fps30();
        // 30 fps @ 48000 Hz: S(30) = 30*48000/30 = 48000 exactly (1 s).
        assert_eq!(tb30.frame_to_output_samples(30, 48000, 1).unwrap(), 48000);
        let tb25 = ProjectTimebase::fps25();
        assert_eq!(tb25.frame_to_output_samples(25, 44100, 1).unwrap(), 44100);
    }

    // ── §6.4/§6.5: fractional NTSC fps as rationals ─────────────────────────
    #[test]
    fn fractional_fps_is_rational_not_float() {
        // 29.97 = 30000/1001 @ 48000 Hz. 300 frames = 300*(1001/30000) s =
        // 10.01 s = 480480 samples exactly (300*48000*1001/30000).
        let tb = ProjectTimebase::fps29_97();
        let n: i128 = 300 * 48000 * 1001;
        let d: i128 = 30000;
        assert_eq!(tb.frame_to_output_samples(300, 48000, 1).unwrap(), round_half_up_div(n, d), "300f @29.97 == 480480 samples");
        assert_eq!(round_half_up_div(n, d), 480480);

        // 23.976 = 24000/1001 @ 44100 Hz. 24000 frames = 24000*(1001/24000) s
        // = 1001 s = 44,144,100 samples exactly (the 24000 cancels fps_num).
        let tb2 = ProjectTimebase::fps23_976();
        assert_eq!(tb2.frame_to_output_samples(24000, 44100, 1).unwrap(), 44144100, "24000f @23.976 == 1001s");

        // Proving we use the RATIONAL, not a float approximation: 29.97 (float)
        // per-frame period would drift; under 30000/1001 the 300-frame vector
        // above is EXACTLY 480480 (300*1001/30000 s = 10.01 s), an integer
        // only the rational form reproduces. A float 29.97 would land on a
        // non-terminating binary fraction and drift off that exact integer.
    }

    // ── §6.6/§6.9: long timeline + NO per-frame accumulation error ─────────
    #[test]
    fn long_timeline_no_accumulation() {
        let tb = ProjectTimebase::fps24();
        // A 1000-frame master @ 44100 = 1000*44100/24 = 1837500 exactly.
        assert_eq!(tb.frame_to_output_samples(1000, 44100, 1).unwrap(), 1837500);
        // §6.9: consecutive placements. Each boundary is computed from its
        // ABSOLUTE frame; S_duration of [a,b) = S(b) - S(a). A per-frame
        // round-then-add accumulator must NOT match a long non-integral
        // span. 29.97 fps @ 48000 Hz: whole seconds are exact only when
        // the frame count is a multiple of 30000/1001*... so use 300 frames.
        let tb2 = ProjectTimebase::fps29_97();
        let s_start = tb2.frame_to_output_samples(0, 48000, 1).unwrap();
        let s_end = tb2.frame_to_output_samples(300, 48000, 1).unwrap();
        // 300 frames @ 29.97 = 300 * 1001/30000 s = 10.01 s = 480480 samples exact.
        assert_eq!(s_end - s_start, 480480);
        // The forbidden approach: round samples-per-frame once, add 300 times.
        // S(1) = 48000*1001/30000 = 1601.6 -> 1602 (half up). 1602*300 = 480600,
        // which DRIFTS from the true 480480 by 120 samples (a whole frame). That
        // is exactly the accumulation error §3 forbids — our independent
        // boundaries do not accumulate it.
        let per_frame_rounded = tb2.frame_to_output_samples(1, 48000, 1).unwrap();
        let accumulated = per_frame_rounded * 300;
        assert_eq!(accumulated, 1602 * 300, "sanity: per-frame round is 1602");
        assert_ne!(accumulated, s_end - s_start, "per-frame accumulation must differ");
        assert_eq!(s_end - s_start, 480480, "independent boundaries stay exact");
    }

    // ── §6.7/§6.8: first/last boundary + one-frame placements ──────────────
    #[test]
    fn boundary_frames_and_single_frame_placement() {
        let tb = ProjectTimebase::fps30();
        // Frame 0 = 0 samples always.
        assert_eq!(tb.frame_to_output_samples(0, 48000, 1).unwrap(), 0);
        // A one-frame placement [F, F+1) has duration S(F+1) - S(F).
        // 30 fps @ 48000: one frame = 48000/30 = 1600 samples exactly.
        let (s, e, d) = tb.range_to_output_samples(&FrameRange::new(100, 101).unwrap(), 48000, 1).unwrap();
        assert_eq!(d, 1600);
        assert_eq!(e - s, d, "duration is S_end - S_start (never a float)");
        // At 44100, one 30fps frame = 44100/30 = 1470 exactly.
        let (_, _, d2) = tb.range_to_output_samples(&FrameRange::new(0, 1).unwrap(), 44100, 1).unwrap();
        assert_eq!(d2, 1470);
    }

    // ── §6.11: different output sample rates ───────────────────────────────
    #[test]
    fn different_sample_rates() {
        let tb = ProjectTimebase::fps24();
        // 1 s of master @ 24 fps: 24 frames.
        assert_eq!(tb.frame_to_output_samples(24, 44100, 1).unwrap(), 44100);
        assert_eq!(tb.frame_to_output_samples(24, 48000, 1).unwrap(), 48000);
        assert_eq!(tb.frame_to_output_samples(24, 88200, 1).unwrap(), 88200);
        assert_eq!(tb.frame_to_output_samples(24, 96000, 1).unwrap(), 96000);
        // A fractional output rate (48000/2 = 24000 Hz) is exact too.
        assert_eq!(tb.frame_to_output_samples(24, 48000, 2).unwrap(), 24000);
    }

    // ── §6.12: mixed-FPS pipe (source frame -> project frame -> samples) ───
    #[test]
    fn mixed_fps_pipe_source_to_project_to_samples() {
        // A 30fps pipe: source frame f sits at project-second f/30.
        // The Project timeline for that clip is timed at its OWN 30fps base.
        let pipe30 = ProjectTimebase::fps30();
        // Source frame 90 of a 30fps clip = 3.0 s. On a 24fps project grid,
        // 3.0 s = 72 project frames. The transform source->project uses the
        // pipe's own fps, then project frames drive samples at the project fps.
        let source_frame: i128 = 90;
        let source_fps = ProjectTimebase::fps30();
        let project_fps = ProjectTimebase::fps24();
        // seconds(rational) = source_frame * source_fps_den / source_fps_num = 90/30 = 3.
        let secs_num: i128 = source_frame * i128::from(source_fps.fps_den);
        let secs_den: i128 = i128::from(source_fps.fps_num);
        // project frame = seconds * project_fps_num / project_fps_den = 3*24 = 72.
        let proj_frame = round_half_up_div(secs_num * i128::from(project_fps.fps_num), secs_den * i128::from(project_fps.fps_den));
        assert_eq!(proj_frame, 72, "90f @30fps == 3.0s == 72 project frames @24fps");
        // Now those 72 project frames -> output samples @ 44100 = 72*44100/24 = 132300.
        let _ = pipe30; // source base used above via source_fps
        let samples = project_fps.frame_to_output_samples(proj_frame, 44100, 1).unwrap();
        assert_eq!(samples, 132300);
    }

    // ── §6.13: source-trim independence (SourceRange has its own base) ─────
    #[test]
    fn source_range_uses_its_own_sample_base() {
        // A source clip of 44100 samples @ 44100 Hz = exactly 1.0 s of material
        // (its OWN base, not the project's editing unit).
        let src = SourceRange::new(10000, 54100, 44100).unwrap();
        assert_eq!(src.duration_samples(), 44100);
        // 1.0 s of material on a 24fps project grid = 24 project frames. The
        // source-sample duration is a SOURCE-Timeline value; converting it to
        // Project Frames is a separate, exact step (44100 samples / 44100 Hz
        // = 1 s = 24 frames @ 24 fps).
        let seconds_whole = src.duration_samples() / 44100; // 44100/44100 = 1
        let project_frames = seconds_whole * 24;
        assert_eq!(project_frames, 24);
        // A trimmed 5 s clip (5000 samples @ 1000 Hz) = 5.0 s = 120 frames @ 24fps.
        let src2 = SourceRange::new(0, 5000, 1000).unwrap();
        assert_eq!(src2.duration_samples() / 1000 * 24, 120);
        // Inverted / zero-rate source ranges are rejected (never a silent negative).
        assert!(SourceRange::new(50, 50, 44100).is_err());
        assert!(SourceRange::new(0, 0, 0).is_err());
    }

    // ── §6.14: overflow + invalid coordinates ──────────────────────────────
    #[test]
    fn overflow_and_invalid_coordinates_are_rejected() {
        let tb = ProjectTimebase::fps24();
        // Negative frames never map (clamped, not wrapped).
        assert_eq!(tb.frame_to_output_samples(-1, 44100, 1), Err(TimebaseError::NegativeFrame));
        // Inverted placement ranges are rejected.
        assert_eq!(FrameRange::new(10, 5), Err(TimebaseError::InvertedRange));
        assert_eq!(FrameRange::new(-1, 5), Err(TimebaseError::InvertedRange));
        // A zero output rate yields a silent (0-sample) stream, not an error.
        assert_eq!(tb.frame_to_output_samples(100, 0, 1).unwrap(), 0);
    }

    // ── §6.15: the frontend and backend must agree (hand vectors) ──────────
    // These are the reference values the FE mirror (src/lib/cutStore.ts / a
    // timebase util) must reproduce bit-for-bit. A regression in either side
    // that changes any of these numbers is a sync bug.
    #[test]
    fn cross_language_reference_vectors() {
        let v: &[(u64, u64, u64, u64, i128, i128)] = &[
            // (fps_num, fps_den, rate, frame, expected_samples, expected_dur_of_[0,F))
            (24, 1, 44100, 24, 44100, 44100),
            (30, 1, 48000, 30, 48000, 48000),
            (25, 1, 44100, 25, 44100, 44100),
            (24, 1, 44100, 1, 1838, 1838), // 44100/24 = 1837.5 -> 1838 (half up)
            (30, 1, 44100, 1, 1470, 1470), // 44100/30 = 1470 exactly
            (30000, 1001, 48000, 300, 480480, 480480), // 300f@29.97 = 10.01s
            (24000, 1001, 44100, 24000, 44144100, 44144100), // 24000f@23.976 = 1001s
        ];
        for &(fpsn, fd, rate, frame, expected, _dur) in v {
            let tb = ProjectTimebase::new(fpsn, fd).unwrap();
            let got = tb.frame_to_output_samples(i128::from(frame), rate, 1).unwrap();
            assert_eq!(got, expected, "fps={}/{} rate={} frame={}", fpsn, fd, rate, frame);
        }
        // And the [0,F) duration equals S(F) - S(0) = S(F): the whole range
        // from the origin is the same number (no accumulation).
        for &(fpsn, fd, rate, frame, expected, _) in v {
            let tb = ProjectTimebase::new(fpsn, fd).unwrap();
            let (s, e, d) = tb.range_to_output_samples(&FrameRange::new(0, i64::try_from(frame).unwrap()).unwrap(), rate, 1).unwrap();
            assert_eq!(s, 0);
            assert_eq!(d, expected, "[0,F) duration == S(F)");
            assert_eq!(e, expected);
        }
    }

    // ── T5.4.1a C1: exact adelay milliseconds (no float, no extra rounding) ─
    #[test]
    fn frame_to_delay_ms_is_exact_and_no_float() {
        // 24 fps: frame 24 = 1.0 s -> exactly 1000 ms (the compose lock vector
        // `adelay=1000` for start_frame=24). An integral delay needs no
        // rounding at all.
        let tb = ProjectTimebase::fps24();
        assert_eq!(tb.frame_to_delay_ms(24).unwrap(), 1000);
        // frame 12 = 0.5 s -> 500 ms (the `adelay=500` lock vector).
        assert_eq!(tb.frame_to_delay_ms(12).unwrap(), 500);
        // frame 0 -> 0 ms (and callers skip the adelay term when it is 0).
        assert_eq!(tb.frame_to_delay_ms(0).unwrap(), 0);
        // A SUB-frame start rounds HALF-UP, not truncating like the old
        // `(start_sec * 1000.0) as u32` float path: frame 1 @24 = 41.67 ms
        // -> 42, whereas the legacy float truncate gave 41.
        assert_eq!(tb.frame_to_delay_ms(1).unwrap(), 42);
        // Fractional NTSC fps stays rational: frame 1001 @29.97 (30000/1001)
        // = 33.4 s -> exactly 33400 ms (roundHalfUp(1001*1001*1000/30000)).
        let tb29 = ProjectTimebase::fps29_97();
        assert_eq!(tb29.frame_to_delay_ms(1001).unwrap(), 33400);
        // Negative frames are rejected, never a wrapped delay.
        assert_eq!(tb.frame_to_delay_ms(-1), Err(TimebaseError::NegativeFrame));
    }

    // ── T5.4.1a: the production resolver (PipeTimeline / composer -> timebase) ─
    #[test]
    fn from_session_fps_is_the_infallible_production_path() {
        // Integer fps (den 1) and the fractional NTSC bases resolve to the
        // same objects the const constructors give, so the graph and the
        // timeline share ONE timebase with no float in between.
        assert_eq!(ProjectTimebase::from_session_fps(24, 1), ProjectTimebase::fps24());
        assert_eq!(ProjectTimebase::from_session_fps(30000, 1001), ProjectTimebase::fps29_97());
        assert_eq!(ProjectTimebase::from_session_fps(24000, 1001), ProjectTimebase::fps23_976());
        // A zero denominator is normalized to 1 (the PipeTimeline convention)
        // rather than panicking.
        assert_eq!(ProjectTimebase::from_session_fps(24, 0), ProjectTimebase::fps24());
        // And the transforms agree with the validating constructor for a
        // well-formed pair (no semantic fork between the two entry points).
        let a = ProjectTimebase::from_session_fps(30, 1);
        let b = ProjectTimebase::fps30();
        assert_eq!(a.frame_to_output_samples(30, 44100, 1).unwrap(), b.frame_to_output_samples(30, 44100, 1).unwrap());
        assert_eq!(a.frame_to_delay_ms(15).unwrap(), b.frame_to_delay_ms(15).unwrap());
    }

    // ── T5.4.1a C2: rational seconds → Project frame, no f64 ────────────
    #[test]
    fn frame_from_seconds_rational_is_exact_and_no_float() {
        let tb = ProjectTimebase::fps24();
        // A Pipe window starting at exactly 8.0 s (8/1) on a 24 fps grid is
        // frame 192, independent of any float. This is the `get_pipe_timeline`
        // C2 conversion: the old `w.start.to_f64() * fps_n as f64` path.
        assert_eq!(tb.frame_from_seconds_rational(8, 1).unwrap(), 192);
        // 0 s -> frame 0.
        assert_eq!(tb.frame_from_seconds_rational(0, 1).unwrap(), 0);
        // A non-terminating rational: 1/24 s on a 24 fps grid is exactly 1 frame
        // (1*24 / (24*1) = 1). No float involved.
        assert_eq!(tb.frame_from_seconds_rational(1, 24).unwrap(), 1);
        // Half-frame boundary rounds HALF-UP: 1/48 s @24 = 0.5 frame -> 1.
        assert_eq!(tb.frame_from_seconds_rational(1, 48).unwrap(), 1);
        // Fractional fps (29.97 = 30000/1001): 1 s of wall time is
        // roundHalfUp(1 * 30000 / (1 * 1001)) = roundHalfUp(29.970...) = 30 frames.
        let tb29 = ProjectTimebase::fps29_97();
        assert_eq!(tb29.frame_from_seconds_rational(1, 1).unwrap(), 30);
        // Round-trip stability at a fractional fps: frame 300 forward-maps to
        // T(300) = 300*1001/30000 = 300300/30000 s; mapping that back gives
        // roundHalfUp(300300*30000 / (30000*1001)) = 300300/1001 = exactly 300,
        // so a whole frame is a fixed point of forward∘backward.
        let sec_num: i128 = 300 * 1001; // T(300) numerator (seconds * 30000)
        let sec_den: i128 = 30000; // T(300) denominator
        assert_eq!(tb29.frame_from_seconds_rational(sec_num, sec_den).unwrap(), 300, "forward-then-backward is a fixed point for a whole frame");
        // A non-positive denominator is rejected (never a silent divide-by-zero).
        assert_eq!(tb.frame_from_seconds_rational(1, 0), Err(TimebaseError::InvertedRange));
        // A negative seconds value is rejected (frames are non-negative).
        assert_eq!(tb.frame_from_seconds_rational(-1, 1), Err(TimebaseError::NegativeFrame));
    }
}
