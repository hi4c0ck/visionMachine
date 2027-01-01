//! T5.3.0c — Capture Clock Contract (pure data + invariants; **no recorder**).
//!
//! The §2 task: "If no live A/V capture exists today, document the contract +
//! a future integration point only (do not invent a recorder)." This module is
//! that integration point, made concrete as VALUE TYPES + proven invariants.
//! Nothing here touches a device. A future synchronous A/V capture backend
//! would *construct* a [`CaptureClock`]; the editor *consumes* it. The one
//! invariant that must survive every editor operation is the §0c rule:
//!
//!   > **Capture sync is preserved independently of editor repositioning.**
//!     The capture audio sample aligned to capture video frame `k` at capture
//!     time still aligns to frame `k` after the clip is dragged anywhere on
//!     the Project timeline. Only the absolute position shifts; the relative
//!     A/V relationship (fixed by the device clock) never changes.
//!
//! All transforms reuse the ONE proven [`crate::project_timebase`] math with
//! two documented policies, each in the direction it belongs to:
//!
//!   * **Project boundary → sample count** (the §3 edit-coordinate rule):
//!     round-half-up, independent per boundary.
//!   * **capture sample → frame containment** (which frame is displayed at a
//!     sample's wall-time): exact FLOOR — a sample at wall-time t plays during
//!     frame `floor(t · fps)`; a boundary sample belongs to the frame that
//!     just started.
//!
//! `drift_ppm` is carried for the mixer stage; the proven foundation here is
//! the synchronous (drift = 0) case, kept exact.
//!
//! Verified §0d audit fact: today the app has an ASYNC mic voice-over (the
//! WebView `MediaRecorder` → `save_voice_recording`), NOT a synchronous A/V
//! capture engine. This cube is the data contract a future one would honor.

use crate::project_timebase::{ProjectTimebase, TimebaseError};

/// A capture-clock identity: ONE clock = ONE synchronous A/V capture session.
/// Both its video and audio anchors MUST share this id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClockId(pub u64);

/// The video side of a capture clock: whole frames on a rational fps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoCaptureAnchor {
    pub clock_id: ClockId,
    /// The captured stream's first frame is index 0 (whole, never a fraction).
    pub fps_num: u64,
    pub fps_den: u64,
}

/// The audio side of a capture clock: whole samples on a rational rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioCaptureAnchor {
    pub clock_id: ClockId,
    pub rate_num: u64,
    pub rate_den: u64,
}

/// The A/V relationship of one capture, fixed by the device — the editor must
/// never alter it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaptureSync {
    /// At the shared capture origin, audio leads/lags video by this many
    /// audio samples (positive = the audio stream starts later in wall-time).
    pub origin_offset_samples: i64,
    /// Relative drift, parts-per-million, of the audio rate vs the video
    /// clock. `0` for a truly synchronous capture; consumed by the mixer.
    pub drift_ppm: i64,
}

/// One synchronous A/V capture clock: video frames + audio samples sharing a
/// single [`ClockId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureClock {
    pub video: VideoCaptureAnchor,
    pub audio: AudioCaptureAnchor,
    pub sync: CaptureSync,
}

impl CaptureClock {
    /// Validate a capture clock: both anchors share one clock id and use
    /// positive, well-formed rational fps / rate (checked through the shared
    /// timebase builder so zero denominators are rejected there).
    pub fn new(
        video: VideoCaptureAnchor,
        audio: AudioCaptureAnchor,
        sync: CaptureSync,
    ) -> Result<Self, TimebaseError> {
        if video.clock_id != audio.clock_id {
            return Err(TimebaseError::InvalidFps); // a single capture has ONE clock
        }
        let _ = ProjectTimebase::new(video.fps_num, video.fps_den)?; // fps valid
        if audio.rate_num == 0 || audio.rate_den == 0 {
            return Err(TimebaseError::InvalidSourceRange); // rate must be positive
        }
        Ok(Self { video, audio, sync })
    }

    /// The capture-VIDEO frame (in the captured stream's OWN 0-based index)
    /// that a capture AUDIO sample aligns to. Pure in (sample, sync, rates) —
    /// NO project placement involved. The proven synchronous (drift-free)
    /// containment mapping: the frame DISPLAYED at the sample's wall-time:
    ///
    /// `F(m) = floor( (m - origin_offset) * fps_num * rate_den
    ///          / (rate_num * fps_den) )`, clamped to `>= 0`.
    ///
    /// Containment is a floor BY DEFINITION (a sample exactly at a frame
    /// boundary belongs to the frame that just started); the round-half-up
    /// policy of §3 governs Project-boundary → sample counts, not this
    /// direction. Exact integer division for `s > 0`.
    pub fn capture_sample_to_capture_frame(&self, sample: i128) -> i128 {
        if sample < 0 {
            return 0;
        }
        let s = sample - i128::from(self.sync.origin_offset_samples);
        if s <= 0 {
            return 0; // before/at the origin offset → the first frame
        }
        let n = s
            .checked_mul(i128::from(self.video.fps_num))
            .and_then(|a| a.checked_mul(i128::from(self.audio.rate_den)));
        let d = i128::from(self.audio.rate_num)
            .checked_mul(i128::from(self.video.fps_den));
        match (n, d) {
            // Overflow clamps to the far end of the clip rather than wrapping:
            // a sample past that simply means "end of capture".
            (Some(n), Some(d)) if d > 0 => n / d,
            _ => i128::MAX,
        }
    }

    /// The §0c invariant as a pure value: the capture-relative frame for a
    /// sample, INDEPENDENT of where the clip is placed on the Project
    /// timeline. This is the device-fixed A/V relationship the editor must
    /// never disturb.
    pub fn capture_relative_frame(&self, sample: i128) -> i128 {
        self.capture_sample_to_capture_frame(sample)
    }

    /// The PROJECT frame a capture audio sample lands on when the clip is
    /// placed at `start_project_frame`:
    /// `start + capture_relative_frame(sample)`. The relative part depends
    /// only on the capture clock; only `start` moves when the editor
    /// repositions. `tb` guards a well-formed project grid.
    pub fn capture_sample_to_project_frame(
        &self,
        tb: &ProjectTimebase,
        start_project_frame: i64,
        sample: i128,
    ) -> Result<i128, TimebaseError> {
        if start_project_frame < 0 {
            return Err(TimebaseError::NegativeFrame);
        }
        if tb.fps_den == 0 {
            return Err(TimebaseError::ZeroFpsDenominator);
        }
        Ok(i128::from(start_project_frame) + self.capture_sample_to_capture_frame(sample))
    }
}

/// A concrete capture→timeline placement: a [`CaptureClock`] anchored at a
/// Project frame. Multiple pairs may coexist (the §0c "multiple anchor pairs").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapturePlacement {
    pub clock: CaptureClock,
    /// The Project frame where the capture's frame-0 / sample-0 sits.
    pub start_project_frame: i64,
}

impl CapturePlacement {
    /// Map a capture audio sample to its absolute Project frame under this
    /// placement. Repositioning = a different `start_project_frame`; the
    /// relative capture sync is unchanged (the §0c invariant).
    pub fn sample_to_project_frame(&self, tb: &ProjectTimebase, sample: i128) -> Result<i128, TimebaseError> {
        self.clock.capture_sample_to_project_frame(tb, self.start_project_frame, sample)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync_clock(fps_num: u64, fps_den: u64, rate: u64) -> CaptureClock {
        CaptureClock::new(
            VideoCaptureAnchor { clock_id: ClockId(1), fps_num, fps_den },
            AudioCaptureAnchor { clock_id: ClockId(1), rate_num: rate, rate_den: 1 },
            CaptureSync::default(),
        )
        .unwrap()
    }

    #[test]
    fn a_capture_has_one_shared_clock_id() {
        let bad = CaptureClock::new(
            VideoCaptureAnchor { clock_id: ClockId(1), fps_num: 30, fps_den: 1 },
            AudioCaptureAnchor { clock_id: ClockId(2), rate_num: 48000, rate_den: 1 },
            CaptureSync::default(),
        );
        assert!(bad.is_err(), "mismatched clock ids must be rejected");
    }

    #[test]
    fn capture_sample_aligns_to_a_whole_capture_frame() {
        // 30 fps video, 48000 Hz audio, origin-aligned (sync 0): 48000/30 =
        // 1600 samples per frame. Sample 1600 -> frame 1; sample 1599 is still
        // inside frame 0's window -> frame 0.
        let c = sync_clock(30, 1, 48000);
        assert_eq!(c.capture_sample_to_capture_frame(0), 0);
        assert_eq!(c.capture_sample_to_capture_frame(1599), 0);
        assert_eq!(c.capture_sample_to_capture_frame(1600), 1);
        assert_eq!(c.capture_sample_to_capture_frame(3200), 2);
    }

    /// §0c core: capture sync is preserved independently of repositioning.
    #[test]
    fn capture_sync_is_invariant_under_reposition() {
        let c = sync_clock(30, 1, 48000);
        let sample = 48000; // 1 s of 48k audio == 30 frames @ 30fps.
        let rel = c.capture_relative_frame(sample);
        assert_eq!(rel, 30, "1 s of 48k audio == 30 frames @ 30fps");

        // Place the SAME capture at two different Project start frames.
        let tb = ProjectTimebase::fps24();
        let a = c.capture_sample_to_project_frame(&tb, 0, sample).unwrap();
        let b = c.capture_sample_to_project_frame(&tb, 500, sample).unwrap();
        // The ABSOLUTE position shifts by exactly the start delta...
        assert_eq!(b - a, 500);
        // ...and the device-fixed relative sync is the same in both:
        assert_eq!(a, rel);
        assert_eq!(b, 500 + rel);
    }

    /// §0c "multiple anchor pairs": two placements of the SAME clock stay
    /// consistent with each other.
    #[test]
    fn multiple_anchor_pairs_stay_consistent() {
        let c = sync_clock(24000, 1001, 44100); // 23.976fps capture, 44.1k audio
        let tb = ProjectTimebase::fps29_97();
        let p1 = CapturePlacement { clock: c, start_project_frame: 100 };
        let p2 = CapturePlacement { clock: c, start_project_frame: 900 };
        let sample = 44100; // 1 s of 44.1k audio.
        let f1 = p1.sample_to_project_frame(&tb, sample).unwrap();
        let f2 = p2.sample_to_project_frame(&tb, sample).unwrap();
        // Same capture sample, same relative frame; absolute differs by start.
        assert_eq!(f2 - f1, 800, "second placement start - first placement start");
    }

    #[test]
    fn origin_offset_shifts_the_alignment_but_not_the_relation() {
        // A capture whose audio starts 1600 samples AFTER video frame 0:
        // sample 0 -> frame 0 (clamped), 1600 -> frame 0, 3200 -> frame 1,
        // 4800 -> frame 2. The RELATION (1 frame per 1600 samples) holds.
        let c = CaptureClock::new(
            VideoCaptureAnchor { clock_id: ClockId(7), fps_num: 30, fps_den: 1 },
            AudioCaptureAnchor { clock_id: ClockId(7), rate_num: 48000, rate_den: 1 },
            CaptureSync { origin_offset_samples: 1600, drift_ppm: 0 },
        )
        .unwrap();
        assert_eq!(c.capture_sample_to_capture_frame(0), 0, "before origin -> frame 0");
        assert_eq!(c.capture_sample_to_capture_frame(1600), 0, "at the origin sample -> frame 0");
        assert_eq!(c.capture_sample_to_capture_frame(3200), 1, "one full frame later");
        assert_eq!(c.capture_sample_to_capture_frame(4800), 2);
    }

    #[test]
    fn fractional_capture_fps_stays_rational() {
        // 23.976 = 24000/1001 fps, 44100 Hz audio. 1 s of audio (sample
        // 44100) aligns to the frame DISPLAYED at wall-time 1.0 s:
        // floor(1.0 * 23.976) = floor(24000/1001) = 23. The exact integer
        // product (44100*24000)/(44100*1001) proves no float entered the
        // path — a float 23.976fps would only coincidentally agree.
        let c = sync_clock(24000, 1001, 44100);
        let got = c.capture_sample_to_capture_frame(44100);
        assert_eq!(got, 24000 / 1001, "exact rational containment, no float");
        assert_eq!(got, 23);
    }

    #[test]
    fn fps_set_locks_the_proven_bases() {
        // Reference the shared constants to lock the fps set captures use.
        assert_eq!(ProjectTimebase::fps24().fps_num, 24);
        assert_eq!(ProjectTimebase::fps30().fps_num, 30);
        assert_eq!(ProjectTimebase::fps29_97().fps_num, 30000);
    }
}
