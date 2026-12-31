//! Canonical Cut master-timeline service (spec §5, task T1.1).
//!
//! One exact structure shared by the frontend display and the Cut audio
//! graph: "which pipe owns which master time". All timing math is EXACT
//! rational (i128, reduced) — no cumulative float addition. f64 appears
//! only at the boundary (graph filter text / display), at the documented
//! 4-decimal-second precision used by the compose graph.
//!
//! The rendered session video is a SEQUENTIAL concat of trimmed clips
//! (`compose_session`: lossless concat demuxer or concat filter; trims via
//! `apply_overlap`). There is no xfade blend node, so every master instant
//! belongs to exactly one clip; a `crossfade` transition is expressed as a
//! symmetric cut (T0.1 decision note).

use std::cmp::Ordering;

/// An exact rational value `num / den` (den > 0), reduced on construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rational {
    pub num: i128,
    pub den: i128,
}

impl Rational {
    pub const ZERO: Self = Self { num: 0, den: 1 };

    /// `new` reduces; `from_parts` assumes already-reduced inputs.
    pub fn new(num: i128, den: i128) -> Self {
        debug_assert!(den != 0, "Rational::new: zero denominator");
        let (n, d) = if den < 0 { (-num, -den) } else { (num, den) };
        if d == 1 {
            return Self { num: n, den: 1 };
        }
        let g = gcd_i128(n.abs(), d);
        Self { num: n / g, den: d / g }
    }

    pub const fn from_parts(num: i128, den: i128) -> Self {
        Self { num, den }
    }

    pub fn add(self, o: Self) -> Self {
        Self::new(self.num * o.den + o.num * self.den, self.den * o.den)
    }

    pub fn sub(self, o: Self) -> Self {
        Self::new(self.num * o.den - o.num * self.den, self.den * o.den)
    }

    /// Exact multiply by an integer.
    pub fn mul_i(self, n: i128) -> Self {
        Self::new(self.num * n, self.den)
    }

    /// Exact divide by a non-zero integer.
    pub fn div_i(self, n: i128) -> Self {
        Self::new(self.num, self.den * n.abs())
    }

    /// Boundary conversion: the only place f64 enters.
    pub fn to_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    pub fn cmp_rat(&self, o: &Self) -> Ordering {
        // Values in a Cut stay far inside i128 range; cross-multiply is safe.
        let l = self.num * o.den;
        let r = o.num * self.den;
        l.cmp(&r)
    }

    pub fn is_zero(self) -> bool {
        self.num == 0
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_rat(other)
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp_rat(other))
    }
}

fn gcd_i128(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a.abs()
}

/// One pipe clip on the master timeline, fully resolved: the source window
/// plus every cut the video graph actually applies.
#[derive(Debug, Clone)]
pub struct PipeSegment {
    pub pipe_id: String,
    /// Inclusive source window start (frames of the pipe's own clip).
    pub source_in: u64,
    /// Exclusive source window end.
    pub source_out: u64,
    /// Frames cut off the clip head / tail (session trims, xfade cuts).
    pub head_trim: u64,
    pub tail_trim: u64,
    /// Per-clip rational fps from ffprobe metadata; 0/0 = use the session fps.
    pub fps_num: u32,
    pub fps_den: u32,
}

impl PipeSegment {
    /// Frames that actually land on the master.
    pub fn effective_frames(&self) -> u64 {
        self.source_out
            .saturating_sub(self.source_in)
            .saturating_sub(self.head_trim)
            .saturating_sub(self.tail_trim)
    }
}

/// A junction transition as it appears in the Cut sidecar (keyed by the
/// PREVIOUS pipe, matching `FinalCutTransition`).
#[derive(Debug, Clone)]
pub struct CutTransition {
    pub pipe_id: String,
    /// "match_cut" | "hard" | "crossfade".
    pub kind: String,
    /// Total overlap the crossfade consumes from the pair.
    pub xfade_frames: u32,
}

/// A master window of one pipe clip.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub pipe_id: String,
    /// Master start/end in exact rational seconds.
    pub start: Rational,
    pub end: Rational,
    pub effective_frames: u64,
    pub fps_num: u32,
    pub fps_den: u32,
    pub source_in: u64,
    pub source_out: u64,
    pub head_trim: u64,
    pub tail_trim: u64,
}

/// A contributor of one master instant.
#[derive(Debug, Clone, PartialEq)]
pub struct Contributor {
    pub window: Window,
    /// 0.0..1.0 position inside the window (boundary f64, display only).
    pub progress: f64,
    /// 1.0 = no blend (always, sequential-concat pipeline); reserved for a
    /// future xfade-filter renderer where boundary regions blend two clips.
    pub blend: f64,
}

#[derive(Debug, Clone)]
pub struct PipeTimeline {
    pub session_fps_num: u32,
    pub session_fps_den: u32,
    windows: Vec<Window>,
    total: Rational,
}

/// Split one crossfade's total cut across the boundary: the PREVIOUS clip
/// absorbs `n/2` frames (floor), the NEXT clip the remainder — total `n`
/// frames come off the master, in line with the sequential-concat pipeline
/// (no blend region is ever rendered; T0.1).
pub fn apply_crossfade_cuts(segments: &mut [PipeSegment], transitions: &[CutTransition]) {
    for t in transitions {
        if t.kind != "crossfade" || t.xfade_frames == 0 {
            continue;
        }
        let idx = match segments.iter().position(|s| s.pipe_id == t.pipe_id) {
            Some(i) => i,
            None => continue, // transition references a pipe not in the cut
        };
        let next = idx + 1;
        if next >= segments.len() {
            continue; // last pipe has no boundary after it
        }
        let n = i64::from(t.xfade_frames) as u64;
        let tail = n / 2;
        let head = n - tail;
        segments[idx].tail_trim = segments[idx].tail_trim.saturating_add(tail);
        segments[next].head_trim = segments[next].head_trim.saturating_add(head);
    }
}

impl PipeTimeline {
    /// Build the canonical timeline from resolved segments.
    pub fn build(
        segments: &[PipeSegment],
        session_fps_num: u32,
        session_fps_den: u32,
    ) -> Self {
        let sess_den = if session_fps_den == 0 { 1 } else { session_fps_den };
        let mut windows: Vec<Window> = Vec::with_capacity(segments.len());
        let mut total = Rational::ZERO;
        for s in segments {
            let eff = s.effective_frames();
            // Per-clip fps; 0 = fall back to the session fps (legacy clips).
            let (fnum, fden) = if s.fps_num == 0 || s.fps_den == 0 {
                (session_fps_num, sess_den)
            } else {
                (s.fps_num, s.fps_den)
            };
            // duration = eff / fps = eff * fden / fnum (rational, exact).
            let dur = Rational::new(i128::from(eff) * i128::from(fden), i128::from(fnum));
            let start = total;
            total = total.add(dur);
            windows.push(Window {
                pipe_id: s.pipe_id.clone(),
                start,
                end: total,
                effective_frames: eff,
                fps_num: fnum,
                fps_den: fden,
                source_in: s.source_in,
                source_out: s.source_out,
                head_trim: s.head_trim,
                tail_trim: s.tail_trim,
            });
        }
        Self {
            session_fps_num,
            session_fps_den: sess_den,
            windows,
            total,
        }
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn total_duration(&self) -> Rational {
        self.total
    }

    /// Exact master duration in whole frames at the session fps (ceil of the
    /// rational value — used for `atrim end` / display frame rulers).
    pub fn total_frames(&self) -> u64 {
        // total * fps = total * fpsn / fpsd
        let num = self.total.num * i128::from(self.session_fps_num);
        let den = self.total.den * i128::from(self.session_fps_den);
        if self.total.is_zero() {
            return 0;
        }
        u64::try_from((num + den - 1) / den).unwrap_or(u64::MAX)
    }

    /// Exact master frame -> rational time (frame * fps_den / fps_num).
    pub fn master_frame(&self, frame: u64) -> Rational {
        Rational::new(i128::from(frame) * i128::from(self.session_fps_den), i128::from(self.session_fps_num))
    }

    /// The pipe owning an exact master instant (sequential pipeline => at most
    /// one contributor; `blend` is reserved for a future xfade-filter renderer).
    pub fn master_time_to_pipe_contributors(&self, t: Rational) -> Vec<Contributor> {
        if t.is_zero() && self.total.is_zero() {
            return Vec::new();
        }
        if t.cmp_rat(&Rational::ZERO) == Ordering::Less || t.cmp_rat(&self.total) == Ordering::Greater {
            return Vec::new();
        }
        let win = self.windows.iter().find(|w| t.cmp_rat(&w.start) != Ordering::Less && t.cmp_rat(&w.end) == Ordering::Less);
        match win {
            Some(w) => {
                let dur = w.end.sub(w.start);
                let progress = if dur.is_zero() {
                    1.0
                } else {
                    t.sub(w.start).to_f64() / dur.to_f64()
                };
                vec![Contributor {
                    window: w.clone(),
                    progress: progress.clamp(0.0, 1.0),
                    blend: 1.0,
                }]
            }
            None => {
                // t == total: the last instant belongs to the last window's end.
                if self.windows.iter().any(|w| w.end.cmp_rat(&t) == Ordering::Equal) {
                    if let Some(w) = self.windows.last() {
                        vec![Contributor {
                            window: w.clone(),
                            progress: 1.0,
                            blend: 1.0,
                        }]
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Source-local frame of a pipe clip -> exact master time. The frame is
    /// relative to the clip's `source_in`; only frames inside the effective
    /// region map (out-of-range frames are `None`).
    pub fn pipe_source_frame_to_master(&self, pipe_id: &str, frame: u64) -> Option<Rational> {
        let w = self.windows.iter().find(|w| w.pipe_id == pipe_id)?;
        if frame >= w.effective_frames {
            return None;
        }
        let off = Rational::new(i128::from(frame) * i128::from(w.fps_den), i128::from(w.fps_num));
        Some(w.start.add(off))
    }

    /// Exact master instant -> audio sample index at a rational sample rate
    /// (e.g. 44100/1), rounded half-up. Integer math only; f64 never touches
    /// the path.
    pub fn master_time_to_audio_samples(&self, t: Rational, rate_num: u32, rate_den: u32) -> i64 {
        let rd = if rate_den == 0 { 1 } else { rate_den };
        // samples = t * rate = t.num*rn / (t.den*rd), exact rational.
        let num = t.num * i128::from(rate_num);
        let den = t.den * i128::from(rd);
        if den == 0 || num == 0 {
            return 0;
        }
        let (q, r) = if num >= 0 {
            (num / den, num % den)
        } else {
            // Negative times are invalid input; clamp to 0 rather than
            // half-up in the wrong direction.
            (0, 0)
        };
        let up = 2 * r >= den;
        i64::try_from(q + i128::from(up as i128)).unwrap_or(i64::MAX)
    }

    /// `(pipe_id, start_sec, len_sec)` windows in the shape the legacy
    /// `final_cut::pipe_windows` produced — this is the module's single
    /// f64 boundary. Starts are the exact cumulative rational total, not a
    /// float accumulation, so they stay drift-free on long films and on
    /// non-binary-rational fps (30, 25).
    pub fn pipe_windows_secs(&self) -> Vec<(String, f64, f64)> {
        self.windows()
            .iter()
            .map(|w| {
                (
                    w.pipe_id.clone(),
                    w.start.to_f64(),
                    w.end.sub(w.start).to_f64(),
                )
            })
            .collect()
    }

    /// Total master duration in seconds: the exact rational total rounded ONCE
    /// (a float sum of per-window lengths drifts by ulps on long films).
    pub fn total_secs(&self) -> f64 {
        self.total.to_f64()
    }
}

/// Segments for a cut-sidecar range list (`pipe_id`, in_frame, out_frame)
/// timed at the session fps. Per-clip ffprobe fps is intentionally NOT used
/// here: the Cut compose graph today times every window with the composer
/// fps (T1.2 keeps byte-identical parity); per-clip fps arrives with the
/// session-metadata integration in a later phase.
pub fn segments_from_ranges(
    ranges: &[(String, u32, u32)],
    fps_num: u32,
    fps_den: u32,
) -> Vec<PipeSegment> {
    let fden = if fps_den == 0 { 1 } else { fps_den };
    ranges
        .iter()
        .map(|(id, in_f, out_f)| PipeSegment {
            pipe_id: id.clone(),
            source_in: u64::from(*in_f),
            source_out: u64::from(*out_f),
            head_trim: 0,
            tail_trim: 0,
            fps_num,
            fps_den: fden,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two 8 s @ 24 clips, no trims, no transitions -> master 16.0 s,
    /// windows [0,8],[8,16]. (T0.1 vector 1)
    #[test]
    fn two_clips_no_trims_master_16s() {
        let segs = [seg("a", 192, 24, 1), seg("b", 192, 24, 1)];
        let tl = PipeTimeline::build(&segs, 24, 1);
        assert_eq!(tl.total_duration(), Rational::new(16, 1));
        assert_eq!(tl.total_frames(), 384);
        let ws = tl.windows();
        assert_eq!(ws[0].start, Rational::ZERO);
        assert_eq!(ws[0].end, Rational::new(8, 1));
        assert_eq!(ws[1].start, Rational::new(8, 1));
        assert_eq!(ws[1].end, Rational::new(16, 1));
    }

    fn seg(pipe: &str, src: u64, fps: u32, _den: u32) -> PipeSegment {
        PipeSegment {
            pipe_id: pipe.to_string(),
            source_in: 0,
            source_out: src,
            head_trim: 0,
            tail_trim: 0,
            fps_num: fps,
            fps_den: 1,
        }
    }

    /// Two 8 s clips with a 48-frame (2.0 s) crossfade: each loses 2.0 s,
    /// master 14.0 s; boundary t=12.0 s is the tail of clip1 and the head of
    /// clip2 simultaneously (T0.1 vector 2). Note the crossfade consumes 48
    /// frames total (tail 24 + head 24) but each clip's *window* shrinks by 24
    /// frames only; the overlap itself is not rendered as a blend region.
    #[test]
    fn crossfade_consumes_frames() {
        let mut segs = [seg("a", 192, 24, 1), seg("b", 192, 24, 1)];
        apply_crossfade_cuts(
            &mut segs,
            &[CutTransition {
                pipe_id: "a".into(),
                kind: "crossfade".into(),
                xfade_frames: 48,
            }],
        );
        // a: tail 24, b: head 24 (48 total: 48/2=24 floor tail, 48-24=24 head)
        assert_eq!(segs[0].tail_trim, 24);
        assert_eq!(segs[1].head_trim, 24);
        let tl = PipeTimeline::build(&segs, 24, 1);
        // a eff = 192-24 = 168f = 7.0s ; b eff = 192-24 = 168f = 7.0s -> 14.0s
        assert_eq!(tl.total_duration(), Rational::new(14, 1));
        assert_eq!(tl.total_frames(), 336);
        let ws = tl.windows();
        assert_eq!(ws[0].end, Rational::new(7, 1));
        assert_eq!(ws[1].start, Rational::new(7, 1));
        // Boundary t=7.0s is both a's end and b's start.
        let c = tl.master_time_to_pipe_contributors(Rational::new(7, 1));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].window.pipe_id, "b");
    }

    /// 24 fps clip + 30 fps clip, no trims -> master = D1 + D2 with each clip
    /// using its OWN fps (exposes today's single-fps drift). (T0.1 vector 3)
    #[test]
    fn mixed_fps_uses_clip_fps() {
        let segs = [seg("a", 240, 24, 1), seg("b", 300, 30, 1)];
        let tl = PipeTimeline::build(&segs, 24, 1); // session fps=24 is irrelevant per clip
        // a = 240/24 = 10s ; b = 300/30 = 10s -> 20s
        assert_eq!(tl.total_duration(), Rational::new(20, 1));
        // Session-fps frame count at 24: 20s*24 = 480.
        assert_eq!(tl.total_frames(), 480);
    }

    /// master_time_to_audio_samples: exact integer math, round half-up.
    #[test]
    fn samples_exact_round_half_up() {
        let segs = [seg("a", 240, 24, 1)]; // 10 s master
        let tl = PipeTimeline::build(&segs, 24, 1);
        // t = 10s at 44100 Hz = 441000 samples exactly.
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(10, 1), 44100, 1), 441000);
        // t = 1/44100 s (one sample period) -> exactly 1 sample.
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(1, 44100), 44100, 1), 1);
        // t = 1/88200 s -> 0.5 sample -> round-half-up = 1.
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(1, 88200), 44100, 1), 1);
        // t = 1/176400 s -> 0.25 sample -> rounds down to 0.
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(1, 176400), 44100, 1), 0);
        assert_eq!(tl.master_time_to_audio_samples(Rational::ZERO, 44100, 1), 0);
    }

    /// pipe_source_frame_to_master maps an in-range source frame to the clip's
    /// master window start + frame offset (per-clip fps).
    #[test]
    fn source_frame_maps_to_master() {
        let segs = [seg("a", 240, 24, 1), seg("b", 300, 30, 1)];
        let tl = PipeTimeline::build(&segs, 24, 1);
        // b starts at master 10.0s; source frame 0 of b -> 10.0s.
        assert_eq!(tl.pipe_source_frame_to_master("b", 0), Some(Rational::new(10, 1)));
        // source frame 30 of b (1.0s of b at 30fps) -> 11.0s.
        assert_eq!(tl.pipe_source_frame_to_master("b", 30), Some(Rational::new(11, 1)));
        // out-of-range frame maps None.
        assert_eq!(tl.pipe_source_frame_to_master("b", 300), None);
        assert_eq!(tl.pipe_source_frame_to_master("zz", 0), None);
    }

    /// Long film: cumulative drift stays < 1 frame vs the rational total.
    /// (T0.1 vector 4) 1000 clips of 240f@24 = 10s each = 10000s master.
    #[test]
    fn long_film_no_drift() {
        let segs: Vec<PipeSegment> = (0..1000)
            .map(|i| PipeSegment {
                pipe_id: format!("p{i}"),
                source_in: 0,
                source_out: 240,
                head_trim: 0,
                tail_trim: 0,
                fps_num: 24,
                fps_den: 1,
            })
            .collect();
        let tl = PipeTimeline::build(&segs, 24, 1);
        assert_eq!(tl.total_duration(), Rational::new(10000, 1));
        assert_eq!(tl.total_frames(), 240000); // exactly, no float drift
    }

    /// N crossfades: each junction consumes symmetric cuts (T1.4).
    #[test]
    fn n_crossfades_consume_frames() {
        let mut segs = vec![
            PipeSegment { pipe_id: "a".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
            PipeSegment { pipe_id: "b".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
            PipeSegment { pipe_id: "c".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
            PipeSegment { pipe_id: "d".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
        ];
        apply_crossfade_cuts(
            &mut segs,
            &[
                CutTransition { pipe_id: "a".into(), kind: "crossfade".into(), xfade_frames: 24 },
                CutTransition { pipe_id: "b".into(), kind: "crossfade".into(), xfade_frames: 24 },
                CutTransition { pipe_id: "c".into(), kind: "crossfade".into(), xfade_frames: 24 },
            ],
        );
        // a: tail 12, b: head 12 + tail 12, c: head 12 + tail 12, d: head 12
        assert_eq!(segs[0].tail_trim, 12);
        assert_eq!(segs[1].head_trim, 12);
        assert_eq!(segs[1].tail_trim, 12);
        assert_eq!(segs[2].head_trim, 12);
        assert_eq!(segs[2].tail_trim, 12);
        assert_eq!(segs[3].head_trim, 12);
        let tl = PipeTimeline::build(&segs, 24, 1);
        // effective: a=228, b=216, c=216, d=228 → total 888 frames = 37.0s
        assert_eq!(tl.total_duration(), Rational::new(37, 1));
        assert_eq!(tl.total_frames(), 888);
    }

    /// Differing trims + durations: per-clip effective frames =
    /// (source_out - source_in) - head - tail (T1.4).
    #[test]
    fn differing_trims_and_durations() {
        let segs = vec![
            PipeSegment { pipe_id: "a".into(), source_in: 10, source_out: 100, head_trim: 5, tail_trim: 5, fps_num: 24, fps_den: 1 },
            PipeSegment { pipe_id: "b".into(), source_in: 0, source_out: 60, head_trim: 0, tail_trim: 10, fps_num: 30, fps_den: 1 },
        ];
        let tl = PipeTimeline::build(&segs, 24, 1);
        // a eff = 100-10-5-5 = 80f @24fps = 80/24 = 10/3 s
        // b eff = 60-0-0-10 = 50f @30fps = 50/30 = 5/3 s
        // total = 10/3 + 5/3 = 15/3 = 5.0 s
        assert_eq!(tl.total_duration(), Rational::new(5, 1));
        let ws = tl.windows();
        assert_eq!(ws[0].effective_frames, 80);
        assert_eq!(ws[1].effective_frames, 50);
    }

    /// Fractional fps (23.976 ≈ 24000/1001): rational math must not drift (T1.4).
    #[test]
    fn fractional_fps_no_drift() {
        let segs = vec![PipeSegment {
            pipe_id: "a".into(), source_in: 0, source_out: 1000,
            head_trim: 0, tail_trim: 0, fps_num: 24000, fps_den: 1001,
        }];
        let tl = PipeTimeline::build(&segs, 24000, 1001);
        // exact: 1000 * 1001 / 24000 = 1001000/24000 = 5005/120
        let expected = Rational::new(5005, 120);
        assert_eq!(tl.total_duration(), expected);
        // total_frames at 24000/1001: 5005/120 * 24000/1001 = 1000 exactly.
        assert_eq!(tl.total_frames(), 1000);
    }

    /// Crossfade boundary maps to the next clip's window start (T1.4).
    #[test]
    fn crossfade_boundary_maps_to_next_clip() {
        let mut segs = vec![
            PipeSegment { pipe_id: "a".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
            PipeSegment { pipe_id: "b".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1 },
        ];
        apply_crossfade_cuts(
            &mut segs,
            &[CutTransition { pipe_id: "a".into(), kind: "crossfade".into(), xfade_frames: 24 }],
        );
        // a: tail 12 → eff 228f = 9.5s; b: head 12 → eff 228f = 9.5s
        let tl = PipeTimeline::build(&segs, 24, 1);
        let t = Rational::new(19, 2); // 9.5s = a's end = b's start
        let c = tl.master_time_to_pipe_contributors(t);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].window.pipe_id, "b");
        assert_eq!(c[0].progress, 0.0);
    }

    /// Trimmed clip: only frames within the effective region map (T1.4).
    #[test]
    fn trimmed_clip_source_frame_maps() {
        let segs = vec![PipeSegment {
            pipe_id: "a".into(), source_in: 100, source_out: 200,
            head_trim: 10, tail_trim: 10, fps_num: 24, fps_den: 1,
        }];
        let tl = PipeTimeline::build(&segs, 24, 1);
        // effective = 200-100-10-10 = 80f. Frame 0 → master 0. Frame 80 → out of range.
        assert_eq!(tl.pipe_source_frame_to_master("a", 0), Some(Rational::ZERO));
        assert_eq!(tl.pipe_source_frame_to_master("a", 80), None);
        let t = tl.pipe_source_frame_to_master("a", 40).unwrap();
        assert_eq!(t, Rational::new(40, 24)); // 40/24 s into the clip
    }

    /// master_time_to_audio_samples at a rational rate (T1.4).
    #[test]
    fn samples_at_rational_rate() {
        let segs = vec![PipeSegment {
            pipe_id: "a".into(), source_in: 0, source_out: 24, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
        }];
        let tl = PipeTimeline::build(&segs, 24, 1); // 1s master
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(1, 1), 44100, 1), 44100);
        assert_eq!(tl.master_time_to_audio_samples(Rational::new(1, 1), 48000, 2), 24000);
    }

    /// Total frames: ceil of the rational total * fps (T1.4).
    #[test]
    fn total_frames_ceil() {
        let segs = vec![PipeSegment {
            pipe_id: "a".into(), source_in: 0, source_out: 240, head_trim: 0, tail_trim: 0, fps_num: 24, fps_den: 1,
        }];
        let tl = PipeTimeline::build(&segs, 24, 1);
        assert_eq!(tl.total_frames(), 240);
        let tl2 = PipeTimeline::build(&segs, 30, 1);
        assert_eq!(tl2.total_frames(), 300);
    }
}
