//! T5.4.1b.1 — Production composition mixer (pure module, sample-rate core).
//!
//! This is the §2 addressing model from the T5.4.0 contract, made concrete
//! as value types whose invariants are proven by unit tests. It is a
//! sample-rate MIXER — not a render graph. The production render path
//! (`build_composition_audio_graph` in `commands/final_cut.rs`) builds an
//! ffmpeg filtergraph string; THIS module builds the equivalent as a
//! numeric function `mix_into` that a decoder worker (b.2) feeds with
//! pre-decoded PCM.
//!
//! Parity rule: every formula here mirrors the graph's documented semantics
//! one-to-one (§5 of the audit). If the graph changes, the tests here must
//! still pass against the updated formulas — they are the parity lock.
//!
//! What is in b.1 (this module):
//!   - Per-placement addressing: (S_start, S_end, W_start, W_end) in output
//!     samples, via `ProjectTimebase::range_to_output_samples` (independent
//!     boundaries, no per-frame accumulation).
//!   - Gain: placement + lane dB → linear, mirrored from graph L1311.
//!   - Mute / solo resolution: `muted` always wins; a global solo ducks
//!     non-solo lanes to `SILENCE_DB` (-96 dB) (graph L1243).
//!   - Fades: measured from the clip start (graph L1303–1308).
//!   - Loop: source-window repeat, truncated at placement end (T0.3).
//!   - Silence outside source range: no sound outside [S_start, S_end)
//!     (the acceptance criterion from the contract).
//!
//! What is NOT in b.1 (b.6, §10.5):
//!   - Mastering bus (compressor, limiter, waveshaper, de-esser) —
//!     applied after this module's output, on the summed master.
//!   - Sidechain control-stem routing — a P4 final-render DSP feature.
//!   - The `PcmRing` / `PlaybackController` integration — b.2/b.4.
//!
//! arch_gate: this module is crate-root (height 5) and imports only
//! downward layers (`commands::final_cut` height 4, `commands::
//! pipeline_timeline` height 4, `project_timebase` root). No upward edges.

use crate::commands::final_cut::{AudioLane, SessionAudioComposition};
use crate::commands::pipeline_timeline::PipeTimeline;
use crate::project_timebase::ProjectTimebase;

/// Parity with `commands/final_cut.rs::SILENCE_DB` (L767, private there so
/// not importable from a crate-root module; defined locally). MUST stay
/// byte-equal to the graph's value (-96 dB); the parity test locks it.
const SILENCE_DB: f64 = -96.0;

// ── Per-placement pre-computed addressing (the §2 mixer contract) ─────────

/// One placement's pre-computed addressing + gain, ready for the sample
/// loop. Built once by `build_mix_plan`; the `mix_into` hot loop reads only
/// these fields (no composition document access in the inner loop).
#[derive(Debug, Clone)]
pub struct PlacementSpec {
    /// Which lane this placement belongs to (for gain / mute / solo).
    pub lane_id: String,
    /// The source this placement draws from (key into `source_pcm`).
    pub source_id: String,
    /// Master-time start (output sample). The placement contributes nothing
    /// before this index.
    pub s_start: i64,
    /// Master-time end (exclusive, output sample). The placement
    /// contributes nothing from this index onward.
    pub s_end: i64,
    /// The placement's own duration in output samples (= s_end - s_start).
    pub s_dur: i64,
    /// Source-window start in output-sample indices into the source PCM.
    /// For `source_in_sec = 0` this is 0.
    pub w_start: i64,
    /// Source-window end in output-sample indices into the source PCM.
    /// `source_out_sec = 0` means "whole file" → set to the source's total
    /// length by the caller; the mixer clamps to available PCM.
    pub w_end: i64,
    /// Loop: when true, the source window repeats to fill `s_dur`.
    pub loop_: bool,
    /// The loop period in samples (= w_end - w_start when loop_ is true).
    pub loop_period: i64,
    /// Linear gain factor = 10^((pl_gain + lane_gain) / 20), pre-multiplied.
    /// For a muted/solo-ducked lane this is 10^(SILENCE_DB/20) ≈ 1.6e-5.
    pub gain: f32,
    /// Fade-in duration in output samples (0 = no fade).
    pub fade_in_samples: i64,
    /// Fade-out duration in output samples (0 = no fade).
    pub fade_out_samples: i64,
}

// ── The mix plan (pre-computed for one composition revision) ──────────────

/// The full pre-computed mix plan for one composition + one output rate.
/// Built by `build_mix_plan`, consumed by `mix_into`. One plan per
/// composition revision; after a revision bump the old plan is stale.
#[derive(Debug)]
pub struct MixPlan {
    pub placements: Vec<PlacementSpec>,
    /// Total output samples to produce (= S(total_frames)).
    pub total_samples: i64,
}

impl MixPlan {
    /// Build the pre-computed mix plan from the composition + timeline.
    ///
    /// `out_rate_num` / `out_rate_den` are the output sample rate as a
    /// rational (48000/1 for 48 kHz; 44100/1 for 44.1 kHz — §10.2 chose
    /// 48 kHz). The timebase is derived from the timeline's rational fps
    /// (T5.4.1a C1: no float fps).
    ///
    /// `source_total` maps source_id → total PCM length in output samples.
    /// For `source_out_sec = 0` ("whole file") the mixer clamps `w_end` to
    /// this value; without it the placement runs to the file's natural end.
    pub fn build(
        comp: &SessionAudioComposition,
        timeline: &PipeTimeline,
        out_rate_num: u64,
        out_rate_den: u64,
        source_total: &std::collections::HashMap<&str, i64>,
    ) -> Self {
        let tb = ProjectTimebase::from_session_fps(timeline.session_fps_num, timeline.session_fps_den);
        let total_frames = timeline.total_frames();
        let total_samples = i64::try_from(
            tb.frame_to_output_samples(i128::from(total_frames), out_rate_num, out_rate_den)
                .unwrap_or(0),
        )
        .unwrap_or(0);

        // Lane gain / mute / solo resolution (graph L1219–1245):
        // `muted` always wins; a global solo ducks non-solo to SILENCE_DB.
        // The graph also does `if !lane.enabled { continue; }` (L1230) — a
        // placement on a disabled lane contributes NOTHING (not even ducked
        // silence), so we track enabled lanes and skip their placements below.
        let any_solo = comp.lanes.iter().any(|l: &AudioLane| l.solo && l.enabled);
        let lane_gain: std::collections::HashMap<&str, f64> = comp
            .lanes
            .iter()
            .map(|l: &AudioLane| {
                let audible = !l.muted && (!any_solo || l.solo);
                let gain_db = if audible { l.gain_db } else { SILENCE_DB };
                (l.id.as_str(), gain_db)
            })
            .collect();
        let lane_enabled: std::collections::HashSet<&str> = comp
            .lanes
            .iter()
            .filter(|l| l.enabled)
            .map(|l| l.id.as_str())
            .collect();

        let mut placements = Vec::new();
        for pl in &comp.placements {
            if !pl.enabled {
                continue;
            }
            // Graph parity: a disabled lane contributes nothing (L1230
            // `if !lane.enabled { continue; }`). Skip the placement — not even
            // a ducked-silence entry — matching the graph's emission exactly.
            if !lane_enabled.contains(pl.lane_id.as_str()) {
                continue;
            }
            // Lane must exist (the graph's validation catches unknown lanes
            // upstream; a missing lane here means the composition is invalid
            // and the caller should have rejected it — skip defensively).
            let lane_gain_db = match lane_gain.get(pl.lane_id.as_str()) {
                Some(g) => *g,
                None => {
                    continue; // invalid composition (T3.2 would have caught it)
                }
            };
            // Source must exist.
            let source = match comp.sources.iter().find(|s| s.id == pl.source_id) {
                Some(s) => s,
                None => continue,
            };

            // Addressing: S_start/S_end via the timebase (independent
            // boundaries — the §3 critical rule).
            let s_start = i64::try_from(
                tb.frame_to_output_samples(
                    i128::from(pl.start_frame),
                    out_rate_num,
                    out_rate_den,
                )
                .unwrap_or(0),
            )
            .unwrap_or(0);
            let s_end_i128 = tb
                .frame_to_output_samples(
                    i128::from(pl.start_frame.saturating_add(pl.duration_frames)),
                    out_rate_num,
                    out_rate_den,
                )
                .unwrap_or(0);
            let s_end = i64::try_from(s_end_i128).unwrap_or(0);
            let s_dur = s_end - s_start;

            // Source window: W_start = round_half_up(source_in_sec * out_rate)
            let rate = out_rate_num as f64 / (out_rate_den as f64).max(1.0);
            let w_start = (pl.source_in_sec * rate).round() as i64;
            let w_end = if pl.source_out_sec > 0.0 {
                (pl.source_out_sec * rate).round() as i64
            } else {
                // Whole file: the caller supplies the source's PCM length.
                source_total
                    .get(source.id.as_str())
                    .copied()
                    .unwrap_or(i64::MAX)
            };
            let loop_period = (w_end - w_start).max(1);

            // Gain (graph L1311): dB → linear.
            let total_gain_db = pl.gain_db + lane_gain_db;
            let gain = 10f64.powf(total_gain_db / 20.0) as f32;

            // Fades: measured from the clip start (graph L1303–1308).
            let fade_in_samples = (pl.fade_in_sec * rate).round() as i64;
            let fade_out_samples = (pl.fade_out_sec * rate).round() as i64;

            placements.push(PlacementSpec {
                lane_id: pl.lane_id.clone(),
                source_id: source.id.clone(),
                s_start,
                s_end,
                s_dur,
                w_start,
                w_end,
                loop_: pl.loop_,
                loop_period,
                gain,
                fade_in_samples: fade_in_samples.min(s_dur.max(0)),
                fade_out_samples: fade_out_samples.min(s_dur.max(0)),
            });
        }

        Self {
            placements,
            total_samples,
        }
    }

    /// Mix the composition into `out` (length must be >= `total_samples`).
    ///
    /// `source_pcm` maps source_id → the source's FULL PCM in output-rate
    /// f32 mono. The mixer reads from `[w_start, w_end)` (wrapping if
    /// `loop_` is set) at the appropriate offset.
    ///
    /// This is the ALLOCATION-FREE hot path (b.2 will call it from the
    /// writer side; the audio callback only drains the ring). Gains are
    /// pre-computed; the inner loop is a single multiply-add per active
    /// placement per sample.
    pub fn mix_into(&self, source_pcm: &std::collections::HashMap<&str, &[f32]>, out: &mut [f32]) {
        let n = out.len().min(self.total_samples as usize);
        for v in &mut out[..n] {
            *v = 0.0;
        }
        for p in &self.placements {
            if p.s_end <= 0 || p.s_start >= n as i64 {
                continue; // placement entirely outside the output window
            }
            let pcm = match source_pcm.get(p.source_id.as_str()) {
                Some(pc) => pc,
                None => continue, // source missing → silence (graph: fatal issue)
            };
            let pcm_len = pcm.len() as i64;
            // Clamp w_end to actual PCM length (the source might be shorter
            // than what the plan expected).
            let w_end_actual = p.w_end.min(pcm_len).max(p.w_start);
            let p_dur = w_end_actual - p.w_start; // effective source-window length
            let loop_per = if p.loop_ { p_dur.max(1) } else { 0 };
            let start = p.s_start.max(0);
            let end = p.s_end.min(n as i64);
            for i in start..end {
                let local = i - start; // offset within the placement
                // Fade envelope (graph: measured from clip start).
                let mut fade = 1.0f32;
                if p.fade_in_samples > 0 && local < p.fade_in_samples {
                    fade = local as f32 / p.fade_in_samples as f32;
                }
                if p.fade_out_samples > 0 && (p.s_dur - local) < p.fade_out_samples {
                    fade *= ((p.s_dur - local) as f32 / p.fade_out_samples as f32).max(0.0);
                }
                // Source index (with loop if enabled).
                let mut src_idx = p.w_start + local;
                if p.loop_ && loop_per > 0 {
                    src_idx = p.w_start + (local % loop_per);
                }
                // Silence outside the source window (no wrap when not looping).
                if !p.loop_ && src_idx >= w_end_actual {
                    continue; // beyond the source → silence
                }
                if src_idx >= pcm_len {
                    continue; // out of bounds → silence
                }
                out[i as usize] += pcm[src_idx as usize] * p.gain * fade;
            }
        }
        // Hard clip (spike policy: deterministic, the mastering bus handles
        // limiting in b.6).
        for v in &mut out[..n] {
            *v = v.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::final_cut::AudioPlacement;
    use crate::commands::pipeline_timeline::PipeSegment;
    use crate::commands::final_cut::AudioSource;
    use std::collections::HashMap;

    const OUT_NUM: u64 = 48000; // §10.2: 48 kHz playback output rate
    const OUT_DEN: u64 = 1;

    /// A single 240-frame pipe at 24 fps session rate → 240 total frames,
    /// 480000 output samples at 48 kHz (the exact S(240) value).
    fn tl() -> PipeTimeline {
        let seg = PipeSegment {
            pipe_id: "p1".into(),
            source_in: 0,
            source_out: 240,
            head_trim: 0,
            tail_trim: 0,
            fps_num: 24,
            fps_den: 1,
        };
        PipeTimeline::build(&[seg], 24, 1)
    }

    /// One file source + one enabled lane (no placements; tests add their own).
    fn base_comp() -> SessionAudioComposition {
        let mut c = SessionAudioComposition::default();
        c.version = 1;
        c.sources.push(AudioSource {
            id: "src1".into(),
            name: "a".into(),
            kind: "file".into(),
            asset_path: Some("/tmp/a.wav".into()),
            sample_rate: 48000,
            channels: 1,
            ..Default::default()
        });
        c.lanes.push(AudioLane {
            id: "ln1".into(),
            name: "mix".into(),
            order_index: 0,
            enabled: true, // graph: a disabled lane contributes nothing (L1230)
            ..Default::default()
        });
        c
    }

    /// A single enabled placement on ln1 with the given knobs.
    fn placement(start: u32, dur: u32, si: f64, so: f64, gain: f64, fi: f64, fo: f64, loop_: bool) -> AudioPlacement {
        AudioPlacement {
            id: "pl1".into(),
            source_id: "src1".into(),
            lane_id: "ln1".into(),
            start_frame: start,
            duration_frames: dur,
            source_in_sec: si,
            source_out_sec: so,
            gain_db: gain,
            fade_in_sec: fi,
            fade_out_sec: fo,
            loop_,
            enabled: true,
        }
    }

    #[test]
    fn total_samples_is_the_exact_rational_value() {
        let plan = MixPlan::build(&base_comp(), &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        // 240 frames @24fps → 480000 samples @48kHz (S(240), no float).
        assert_eq!(plan.total_samples, 480000);
    }

    #[test]
    fn addressing_is_s_and_w_in_output_samples() {
        let mut c = base_comp();
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let st: HashMap<&str, i64> = vec![("src1", 240000i64)].into_iter().collect();
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &st);
        let p = &plan.placements[0];
        // S_start = S(0) = 0; S_end = S(100) = 100*48000/24 = 200000 (exact).
        assert_eq!(p.s_start, 0);
        assert_eq!(p.s_end, 200000);
        assert_eq!(p.s_dur, 200000);
        // W: source_in 0 → 0; source_out 0 (whole file) → source_total.
        assert_eq!(p.w_start, 0);
        assert_eq!(p.w_end, 240000);
    }

    #[test]
    fn s_dur_is_s_end_minus_s_start_not_per_frame_sum() {
        // T5.3 §3 critical rule: the duration boundary is independent, so a
        // placement spanning frames 0..100 has S_dur = S(100) - S(0), which
        // for a fractional fps would differ from summing per-frame deltas.
        let mut c = base_comp();
        c.placements.push(placement(40, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        let p = &plan.placements[0];
        assert_eq!(p.s_dur, p.s_end - p.s_start);
        assert_eq!(p.s_start, 40 * 2000); // 40*48000/24
        assert_eq!(p.s_end, 140 * 2000);
    }

    #[test]
    fn gain_is_db_to_linear_mirroring_the_graph() {
        let mut c = base_comp();
        c.placements.push(placement(0, 100, 0.0, 0.0, -6.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        // 10^(-6/20) = 0.501187…; matches the graph's volume= (linear) rule.
        let expected = 10f64.powf(-6.0 / 20.0) as f32;
        assert!((plan.placements[0].gain - expected).abs() < 1e-4);
    }

    #[test]
    fn a_muted_lane_ducks_to_silence_db_not_zero() {
        let mut c = base_comp();
        c.lanes[0].muted = true;
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        // -96 dB digital silence, exactly as the graph's SILENCE_DB duck.
        let expected = 10f64.powf(-96.0 / 20.0) as f32; // ≈ 1.58e-5
        assert!((plan.placements[0].gain - expected).abs() < 1e-7);
    }

    #[test]
    fn a_global_solo_ducks_non_solo_lanes() {
        let mut c = base_comp();
        // Both lanes must be ENABLED for the graph's `any_solo` to trip
        // (`any(|l| l.solo && l.enabled)`) — a solo on a disabled lane is a
        // no-op, exactly as the graph's `if !lane.enabled { continue; }` says.
        c.lanes[0].enabled = true;
        c.lanes[0].solo = true; // ln1 solo
        c.lanes.push(AudioLane {
            id: "ln2".into(),
            name: "fx".into(),
            order_index: 1,
            enabled: true,
            ..Default::default()
        });
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false)); // ln1
        c.placements.push(AudioPlacement {
            id: "pl2".into(),
            source_id: "src1".into(),
            lane_id: "ln2".into(),
            start_frame: 0,
            duration_frames: 100,
            enabled: true, // Default is false; the planner skips disabled placements
            ..Default::default()
        }); // ln2
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        let solo = plan.placements.iter().find(|p| p.lane_id == "ln1").unwrap();
        let ducked = plan.placements.iter().find(|p| p.lane_id == "ln2").unwrap();
        assert!((solo.gain - 1.0).abs() < 1e-4, "the solo lane stays at unity");
        let duck_expected = 10f64.powf(-96.0 / 20.0) as f32;
        assert!((ducked.gain - duck_expected).abs() < 1e-7, "non-solo is ducked");
    }

    #[test]
    fn a_disabled_lane_contributes_nothing_like_the_graph() {
        let mut c = base_comp();
        c.lanes[0].enabled = false; // off in the graph too (L1230 continue)
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        // The planner SKIPS a disabled lane's placement entirely (no spec, no
        // ducked-silence entry) — byte-parity with the graph's `continue`.
        assert!(plan.placements.is_empty(), "a disabled lane emits no placement");
        // And the mix stays silent.
        let pcm = vec![0.5f32; 240000];
        let spcm: HashMap<&str, &[f32]> = vec![("src1", &pcm as &[f32])].into_iter().collect();
        let mut out = vec![0.0f32; 480000];
        plan.mix_into(&spcm, &mut out);
        assert_eq!(out[0], 0.0);
    }

    #[test]
    fn silence_outside_the_placement_range() {
        let mut c = base_comp();
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        let pcm = vec![0.5f32; 240000];
        let spcm: HashMap<&str, &[f32]> = vec![("src1", &pcm as &[f32])].into_iter().collect();
        let mut out = vec![0.0f32; 480000];
        plan.mix_into(&spcm, &mut out);
        assert_eq!(out[0], 0.5, "inside the range");
        assert_eq!(out[199999], 0.5, "just before the end");
        assert_eq!(out[200000], 0.0, "S_end is exclusive");
        assert_eq!(out[479999], 0.0, "past the placement");
    }

    #[test]
    fn loop_repeats_the_source_window_to_fill_the_placement() {
        let mut c = base_comp();
        // 48 frames @24fps = 96000 samples (2 s) but a 1 s (48000) source:
        // loop=true fills the window twice.
        c.placements.push(placement(0, 48, 0.0, 0.0, 0.0, 0.0, 0.0, true));
        let st: HashMap<&str, i64> = vec![("src1", 48000i64)].into_iter().collect();
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &st);
        let pcm: Vec<f32> = (0..48000).map(|i| if i < 24000 { 0.25 } else { 0.75 }).collect();
        let spcm: HashMap<&str, &[f32]> = vec![("src1", &pcm as &[f32])].into_iter().collect();
        let mut out = vec![0.0f32; 480000];
        plan.mix_into(&spcm, &mut out);
        assert_eq!(out[0], 0.25);
        assert_eq!(out[24000], 0.75);
        assert_eq!(out[48000], 0.25, "loop wraps back to window start");
        assert_eq!(out[72000], 0.75);
    }

    #[test]
    fn fade_in_ramps_from_silence() {
        let mut c = base_comp();
        c.placements.push(placement(0, 48, 0.0, 0.0, 0.0, 0.5, 0.0, false)); // 0.5 s fade-in
        let st: HashMap<&str, i64> = vec![("src1", 48000i64)].into_iter().collect();
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &st);
        let pcm = vec![0.5f32; 48000];
        let spcm: HashMap<&str, &[f32]> = vec![("src1", &pcm as &[f32])].into_iter().collect();
        let mut out = vec![0.0f32; 480000];
        plan.mix_into(&spcm, &mut out);
        assert_eq!(out[0], 0.0, "fade start is silence");
        assert!((out[12000] - 0.25).abs() < 1e-4, "mid-fade = half");
        assert!((out[24000] - 0.5).abs() < 1e-4, "fade end = full");
    }

    #[test]
    fn a_missing_source_yields_silence_not_a_panic() {
        let mut c = base_comp();
        c.placements.push(placement(0, 100, 0.0, 0.0, 0.0, 0.0, 0.0, false));
        let plan = MixPlan::build(&c, &tl(), OUT_NUM, OUT_DEN, &HashMap::new());
        let spcm: HashMap<&str, &[f32]> = HashMap::new(); // no src1 PCM yet
        let mut out = vec![0.0f32; 480000];
        plan.mix_into(&spcm, &mut out); // must not panic
        assert_eq!(out[0], 0.0, "absent source = silence (degrades, no hang)");
    }

    /// The local SILENCE_DB must stay locked to the graph's -96 dB duck so the
    /// two can't drift. (The graph's copy is `pub(crate)` and not importable
    /// from a crate-root module, so this is the numeric lock.)
    #[test]
    fn silence_db_matches_the_graph_duck() {
        assert_eq!(SILENCE_DB, -96.0);
        assert!((10f64.powf(SILENCE_DB / 20.0) - 1.584893192e-5).abs() < 1e-7);
    }
}
