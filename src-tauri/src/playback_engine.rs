//! T5.3.0d — Continuous audio-output SPIKE (device-agnostic, pure + one trait seam).
//!
//! §8 target architecture, made concrete as value types whose invariants are
//! proven by tests — NOT a second playback mechanism, NOT a device binding:
//!
//!   `Tauri IPC → Playback Controller → Decoder Workers → PCM Buffers →
//!    Mixer → Audio Output`
//!
//! What this module PROVES (each test below is the evidence):
//!   * one bounded PCM ring per session — memory is fixed at construction
//!     (power-of-two), overrun drops the newest, underrun fills silence;
//!   * the audio callback does ONLY `PcmRing::drain_into` + `AudioSink::
//!     write_frame`: no file I/O, no decoding, no locks, no allocation
//!     (the caller's frame buffer is reused);
//!   * seek/stop/composition-swap CANCEL stale in-flight work through a
//!     (generation, sequence) pair — old decoder chunks are rejected, never
//!     mixed in late;
//!   * the playback clock is in OUTPUT SAMPLES, derived from the Project
//!     Timeline via [`crate::project_timebase`] — never float seconds;
//!   * device errors are a first-class state (`DeviceLost`), not panics.
//!
//! The decoder workers themselves (ffmpeg/codec) and the concrete output
//! device (`cpal`/WASAPI or a system player) are DELIBERATELY not chosen
//! here: [`AudioSink`] is the seam the owner's next phase implements. No
//! new IPC command is registered — today's `media://` HTML5 audio and
//! `preview_composition_audio` (temp WAV) paths stay untouched (§10.7).

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicUsize, Ordering};

// ── Bounded PCM ring (single-writer / single-reader, lock-free) ────────────

/// One session's bounded master-PCM buffer. The writer (decoder worker)
/// owns `tail`; the reader (audio callback) owns `head`. No locks, no
/// allocation after construction, fixed memory.
///
/// Slot soundness: each slot is written ONLY by the writer, only at indices
/// `[tail, tail+n)` before `tail` is published with a release fence; the
/// reader only touches `[head, tail)` after acquiring `tail`. The two
/// atomic pointers (never the raw slots) are the shared state, so the
/// slot cell is `UnsafeCell` rather than an atomic — the cpal-style
/// pattern, sound under the single-writer/single-reader invariant.
#[derive(Debug)]
pub struct PcmRing {
    slots: UnsafeCell<Vec<f32>>,
    head: AtomicUsize, // reader-owned: next slot to consume
    tail: AtomicUsize, // writer-owned: next slot to write
    cap: usize,        // power of two, >= 2
}

impl PcmRing {
    /// Allocate the ring once. `capacity` is rounded up to a power of two.
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.next_power_of_two().max(2);
        Self {
            slots: UnsafeCell::new(vec![0.0f32; cap]),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            cap,
        }
    }

    /// Writer side: push as many of `samples` as fit; the overflow is
    /// DROPPED (bounded memory by construction). Returns how many were kept.
    /// Sound under the single-writer invariant (see struct docs).
    pub fn push(&self, samples: &[f32]) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        let free = self.cap - tail.saturating_sub(head);
        let n = free.min(samples.len());
        let slots = unsafe { &mut *self.slots.get() };
        for i in 0..n {
            slots[(tail + i) % self.cap] = samples[i];
        }
        self.tail.store(tail + n, Ordering::Release);
        n
    }

    /// Reader side (the audio callback body): fills `out` completely,
    /// padding an underrun with silence. No allocation, no lock, bounded
    /// work; sound under the single-reader invariant (see struct docs).
    pub fn drain_into(&self, out: &mut [f32]) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        let avail = tail.saturating_sub(head);
        let n = avail.min(out.len());
        let slots = unsafe { &mut *self.slots.get() };
        for i in 0..n {
            out[i] = slots[(head + i) % self.cap];
        }
        for i in n..out.len() {
            out[i] = 0.0;
        }
        self.head.store(head + n, Ordering::Release);
        n
    }

    /// Drop everything in flight (seek / stop / composition swap). Both
    /// pointers reset together so no reader/writer sees a torn state: this
    /// is only called when no chunk is mid-flight (the (gen, seq) guard
    /// guarantees that in the controller).
    pub fn clear(&self) {
        self.head.store(0, Ordering::Release);
        self.tail.store(0, Ordering::Release);
    }
    /// Slots currently readable.
    pub fn available(&self) -> usize {
        self.tail.load(Ordering::Acquire).saturating_sub(self.head.load(Ordering::Acquire))
    }
}

// Shared across threads via `Arc` (the producer thread `push`es, the cpal
// audio thread `drain_into`s). Soundness: the only non-atomic field is
// `slots: UnsafeCell<Vec<f32>>`, and it is touched ONLY through the
// single-writer (tail) / single-reader (head) protocol already enforced by
// the `AtomicUsize` head/tail + release/acquire fences documented on the
// struct. No field is ever written by two threads at once, so `Sync` holds.
// (`Send` is automatic: every field is `Send`.)
#[allow(unsafe_code)]
unsafe impl Sync for PcmRing {}

// ── Mixer (device-agnostic; runs on the writer side, NOT in the callback) ──

/// Per-lane mixer settings (the §9 mute/gain surface, minimal form).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LaneSpec {
    pub gain: f32,
    pub enabled: bool,
}

/// Sums the enabled lanes into master PCM. Pure function of its inputs.
#[derive(Debug)]
pub struct Mixer {
    lanes: Vec<LaneSpec>,
}

impl Mixer {
    pub fn new(lanes: Vec<LaneSpec>) -> Self {
        Self { lanes }
    }

    /// Allocated variant (writer side; allocation is allowed there).
    pub fn mix(&self, inputs: &[&[f32]]) -> Vec<f32> {
        let mut out = vec![0.0f32; self.frame_len(inputs)];
        self.mix_into(inputs, &mut out);
        out
    }

    /// Bounded, no-allocation variant (also callback-safe). `out` must
    /// already be large enough for the longest input; it is filled
    /// (short inputs are padded with silence), hard-clipped to [-1, 1].
    /// A mastering limiter is a LATER production stage (§8 scope note) —
    /// clipping keeps this spike deterministic.
    pub fn mix_into(&self, inputs: &[&[f32]], out: &mut [f32]) {
        for v in out.iter_mut() {
            *v = 0.0;
        }
        for (i, chan) in inputs.iter().enumerate() {
            let spec = self.lanes.get(i).copied().unwrap_or_default();
            if !spec.enabled {
                continue;
            }
            for (j, &v) in chan.iter().enumerate() {
                if j < out.len() {
                    out[j] += v * spec.gain;
                }
            }
        }
        for v in out.iter_mut() {
            *v = v.clamp(-1.0, 1.0);
        }
    }

    fn frame_len(&self, inputs: &[&[f32]]) -> usize {
        inputs.iter().map(|s| s.len()).max().unwrap_or(0)
    }
}

// ── Audio output seam (the device is chosen in a later phase) ──────────────

/// Device errors are data, not panics: the controller parks in
/// `DeviceLost` and the UI can surface a concrete recovery action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkError {
    /// The output device disappeared mid-session (unplugged / restarted).
    DeviceLost,
    /// The device is present but cannot serve the stream right now.
    Unavailable,
}

/// The ONE device-specific seam. `cpal`/WASAPI or a system sink implements
/// this in the next phase; everything above it is device-independent.
pub trait AudioSink: Send {
    /// Consume one already-mixed frame of master PCM.
    fn write_frame(&mut self, pcm: &mut [f32]) -> Result<(), SinkError>;
}

// ── Playback controller (state machine + cancellation protocol) ───────────

/// Transport states. `Stopping` proves in-flight cancellation: a stop
/// bumps the sequence, so a decoder chunk that arrives AFTER the stop is
/// rejected by `submit_chunk`, not merely ignored by the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaybackState {
    Idle,
    Playing,
    Paused,
    Stopping,
    DeviceLost,
}

/// One playback session for one composition: bounded buffers + transport
/// state + the (generation, sequence) cancellation protocol.
pub struct PlaybackController {
    ring: PcmRing,
    pub mixer: Mixer,
    state: PlaybackState,
    /// Composition generation: `swap_composition` bumps it, so chunks from
    /// the previous composition are stale FOREVER (no leftover callback).
    gen: u64,
    /// Transport sequence: start/pause/seek/stop/swap bump it, so any
    /// in-flight decode from the previous transport is cancelled.
    seq: u64,
    /// Current master position in output samples (the Playback Timeline).
    pos: i64,
}

impl PlaybackController {
    pub fn new(ring_capacity: usize, lanes: Vec<LaneSpec>) -> Self {
        Self {
            ring: PcmRing::with_capacity(ring_capacity),
            mixer: Mixer::new(lanes),
            state: PlaybackState::Idle,
            gen: 0,
            seq: 0,
            pos: 0,
        }
    }

    // ── transport ─────────────────────────────────────────────────────────
    pub fn start(&mut self) -> bool {
        if !matches!(self.state, PlaybackState::Idle) {
            return false;
        }
        self.state = PlaybackState::Playing;
        self.seq = self.seq.wrapping_add(1);
        true
    }

    pub fn pause(&mut self) -> bool {
        if self.state != PlaybackState::Playing {
            return false;
        }
        // Pause cancels the in-flight decode: the old sequence's chunks are
        // now stale, so the decoder worker stops supplying.
        self.state = PlaybackState::Paused;
        self.seq = self.seq.wrapping_add(1);
        true
    }

    pub fn resume(&mut self) -> bool {
        if self.state != PlaybackState::Paused {
            return false;
        }
        self.state = PlaybackState::Playing;
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// Seek to an OUTPUT SAMPLE position (derived by the caller through
    /// [`crate::project_timebase::ProjectTimebase::frame_to_output_samples`]
    /// — the controller never sees float seconds). Cancels in-flight work
    /// and empties the ring: audio restarts exactly at the new position.
    pub fn seek(&mut self, output_sample: i64) -> bool {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return false;
        }
        self.pos = output_sample.max(0);
        self.ring.clear();
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// Stopping is a STATE, not just a flag: in-flight chunks are rejected
    /// by the sequence bump, and the audio callback finishes the ring and
    /// then parks in `Idle` (see [`Self::poll`]).
    pub fn stop(&mut self) -> bool {
        if matches!(self.state, PlaybackState::Idle | PlaybackState::Stopping) {
            return false;
        }
        self.state = PlaybackState::Stopping;
        self.seq = self.seq.wrapping_add(1);
        self.ring.clear();
        true
    }

    /// Device error recovery: a new output device is available.
    pub fn reset_device(&mut self) -> bool {
        if self.state != PlaybackState::DeviceLost {
            return false;
        }
        self.state = PlaybackState::Idle;
        self.ring.clear();
        self.seq = self.seq.wrapping_add(1);
        true
    }

    /// Composition swap: the previous session's chunks are stale FOREVER
    /// (generation bump) and its buffers are emptied (no leftover audio or
    /// callback from the old composition).
    pub fn swap_composition(&mut self, lanes: Vec<LaneSpec>) {
        self.gen = self.gen.wrapping_add(1);
        self.seq = self.seq.wrapping_add(1);
        self.mixer = Mixer::new(lanes);
        self.state = PlaybackState::Idle;
        self.pos = 0;
        self.ring.clear();
    }

    // ── the cancellation protocol ──────────────────────────────────────────

    /// Decoder-worker contract: a mixed master frame arrives tagged with the
    /// (gen, seq) it was produced for. Stale work (after a seek/stop/swap)
    /// is REJECTED, never mixed in late. Accepted only while `Playing`.
    pub fn submit_chunk(&mut self, gen: u64, seq: u64, frame: &[f32]) -> bool {
        if gen != self.gen || seq != self.seq || self.state != PlaybackState::Playing {
            return false;
        }
        self.ring.push(frame);
        self.pos += i64::try_from(frame.len()).unwrap_or(i64::MAX / 2);
        true
    }

    /// The AUDIO CALLBACK body — the only thing that runs in the audio
    /// thread: drain the bounded ring into the caller's frame buffer (zero
    /// allocation) and hand it to the sink. Device errors are data.
    /// Returns (real samples consumed, padded-silence count, new state).
    pub fn poll<S: AudioSink>(&mut self, out: &mut [f32], sink: &mut S) -> (usize, usize, PlaybackState) {
        let real = self.ring.drain_into(out);
        match sink.write_frame(out) {
            Ok(()) => {}
            Err(SinkError::DeviceLost) => {
                self.state = PlaybackState::DeviceLost;
                self.ring.clear();
                for v in out.iter_mut() {
                    *v = 0.0;
                }
                return (0, out.len(), self.state);
            }
            Err(SinkError::Unavailable) => {
                // A one-shot unavailability is absorbed as silence; the
                // session survives (documented policy, no panic in-callback).
                for v in out.iter_mut() {
                    *v = 0.0;
                }
            }
        }
        if self.state == PlaybackState::Stopping {
            // The ring drained dry while stopping → the stop is complete.
            self.state = PlaybackState::Idle;
        }
        (real, out.len() - real, self.state)
    }

    pub fn state(&self) -> PlaybackState {
        self.state
    }
    /// Current master position in output samples.
    pub fn position(&self) -> i64 {
        self.pos
    }
    /// The transport tags a decoder chunk must carry (T5.4.1b.2): the spike's
    /// `(gen, seq)` by the T5.4.0 §2 contract names — `composition_revision`
    /// (bump on a composition swap; stale forever) and `transport_epoch`
    /// (bump on every transport step; stale from that point on). A worker
    /// reads these ONCE at spawn and tags every chunk with them; the
    /// controller's `submit_chunk` is the single consumer of those tags.
    pub fn transport_tag(&self) -> (u64, u64) {
        (self.gen, self.seq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_timebase::{ProjectTimebase, round_half_up_div};

    // ── bounded ring ──────────────────────────────────────────────────────
    #[test]
    fn ring_wraparound_and_bounded_memory() {
        let r = PcmRing::with_capacity(4);
        // Fill exactly to capacity (wraparound is modulo, no realloc).
        assert_eq!(r.push(&[1.0, 2.0, 3.0, 4.0]), 4);
        assert_eq!(r.available(), 4);
        // Overrun: a fifth sample is DROPPED, not appended (memory is
        // fixed at construction — the §8 bounded-buffers requirement).
        assert_eq!(r.push(&[5.0, 6.0]), 0);
        let mut out = [0.0f32; 4];
        assert_eq!(r.drain_into(&mut out), 4);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(r.available(), 0);
    }

    #[test]
    fn ring_underrun_fills_silence() {
        let r = PcmRing::with_capacity(8);
        r.push(&[1.0, 2.0]);
        let mut out = [0.0f32; 8];
        // Only 2 real samples → 6 of silence, but the frame is complete:
        // the callback always gets exactly its frame length.
        assert_eq!(r.drain_into(&mut out), 2);
        assert_eq!(out, [1.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    // ── mixer ──────────────────────────────────────────────────────────────
    #[test]
    fn mixer_gain_enabled_and_silence() {
        let m = Mixer::new(vec![
            LaneSpec { gain: 1.0, enabled: true },
            LaneSpec { gain: 0.5, enabled: true },
            LaneSpec { gain: 10.0, enabled: false }, // muted: contributes 0
        ]);
        let a = [0.5f32, -0.5];
        let b = [0.2f32, 0.2];
        let c = [9.0f32]; // muted lane — its 9.0 must NOT appear
        let out = m.mix(&[&a, &b, &c]);
        assert_eq!(out[0], 0.5 * 1.0 + 0.2 * 0.5, "lane sum with gains");
        assert_eq!(out[1], -0.5 + 0.1);
        assert_eq!(out.len(), 2, "frame length = longest input");
    }

    #[test]
    fn mixer_clips_to_unit_range() {
        let m = Mixer::new(vec![LaneSpec { gain: 2.0, enabled: true }]);
        let out = m.mix(&[&[0.8f32]]);
        assert_eq!(out, [1.0], "overflow hard-clips (documented spike policy)");
    }

    #[test]
    fn mix_into_is_allocation_free_and_callback_safe() {
        let m = Mixer::new(vec![LaneSpec { gain: 1.0, enabled: true }]);
        let mut out = [0.0f32; 2];
        m.mix_into(&[&[0.3f32, 0.4]], &mut out);
        assert_eq!(out, [0.3, 0.4]);
    }

    // ── cancellation protocol (the §8 seek/stop/swap guarantees) ──────────
    #[test]
    fn seek_cancels_stale_chunks() {
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        let live = (c.gen, c.seq);
        assert!(c.submit_chunk(live.0, live.1, &[1.0; 8]));
        // The accepted chunk advanced the position to 8; the seek REPOINTS
        // (it does not add to the old position):
        c.seek(1000);
        assert_eq!(c.position(), 1000, "seek repositions the master clock exactly");
        // A chunk produced BEFORE the seek must now be rejected (stale seq):
        assert!(!c.submit_chunk(live.0, live.1, &[1.0; 8]), "stale-seq chunk rejected");
        // …and the NEXT transport step works with the new sequence:
        let now = (c.gen, c.seq);
        assert!(c.submit_chunk(now.0, now.1, &[0.5; 8]));
        assert_eq!(c.position(), 1008);
    }

    #[test]
    fn stop_rejects_chunks_until_the_callback_completes_it() {
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        let in_flight = c.seq; // the sequence the decoder worker is producing for
        assert!(c.stop());
        assert_eq!(c.state(), PlaybackState::Stopping);
        // The in-flight chunk carries the pre-stop sequence → rejected, so
        // no audio from a stopped session leaks in late:
        assert!(!c.submit_chunk(c.gen, in_flight, &[1.0; 4]), "stale in-flight chunk rejected after stop");
        // The audio callback finishes the (already-cleared) ring and the
        // session parks in Idle:
        let mut frame = [0.0f32; 4];
        let sink = &mut SilentSink;
        let (_, _, st) = c.poll(&mut frame, sink);
        assert_eq!(st, PlaybackState::Idle, "Stopping completes in the callback");
    }

    #[test]
    fn composition_swap_leaves_no_stale_work() {
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        let old = (c.gen, c.seq);
        assert!(c.submit_chunk(old.0, old.1, &[1.0; 8]));
        c.swap_composition(vec![LaneSpec::default()]);
        // The old composition's in-flight chunk is stale FOREVER:
        assert!(!c.submit_chunk(old.0, old.1, &[1.0; 8]));
        // …and its audio buffers are empty (no leftover sound):
        let mut frame = [0.0f32; 8];
        c.start();
        c.submit_chunk(c.gen, c.seq, &[]); // no-op frame, just to drive poll
        let (real, _, _) = c.poll(&mut frame, &mut SilentSink);
        assert_eq!(real, 0, "the new session starts silent");
        // The new generation works:
        let live = (c.gen, c.seq);
        assert!(c.submit_chunk(live.0, live.1, &[0.5; 8]));
    }

    #[test]
    fn pause_cancels_inflight_and_resume_continues() {
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        let playing = (c.gen, c.seq);
        assert!(c.pause());
        assert!(!c.submit_chunk(playing.0, playing.1, &[1.0; 8]), "paused rejects in-flight");
        assert!(c.resume());
        let live = (c.gen, c.seq);
        assert!(c.submit_chunk(live.0, live.1, &[1.0; 8]));
        assert_eq!(c.position(), 8, "position keeps accumulating only accepted audio");
    }

    // ── device errors are data ────────────────────────────────────────────
    struct LosingSink;
    impl AudioSink for LosingSink {
        fn write_frame(&mut self, _pcm: &mut [f32]) -> Result<(), SinkError> {
            Err(SinkError::DeviceLost)
        }
    }

    #[test]
    fn device_loss_parks_the_session_and_recovery_restarts() {
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        let mut frame = [0.0f32; 4];
        let mut sink = LosingSink;
        let (_, _, st) = c.poll(&mut frame, &mut sink);
        assert_eq!(st, PlaybackState::DeviceLost, "the device error is observed");
        // The frame the callback emitted is silence, not garbage:
        assert!(frame.iter().all(|&v| v == 0.0));
        // No transport command is allowed on a lost device…
        assert!(!c.start());
        // …but explicit recovery resets it to a clean Idle:
        assert!(c.reset_device());
        assert_eq!(c.state(), PlaybackState::Idle);
        assert!(c.start());
    }

    // ── sample-accurate position via the Project Timebase (no float) ─────
    #[test]
    fn seek_position_is_derived_from_the_project_timebase() {
        // The caller derives the seek target through the shared timebase,
        // NOT through a float-seconds value (the §2.3 rule):
        // 24 fps project, 44100 Hz output, frame 48 → S(48) samples.
        let tb = ProjectTimebase::fps24();
        let frame = 48i128;
        let target = i64::try_from(tb.frame_to_output_samples(frame, 44100, 1).unwrap()).unwrap();
        assert_eq!(target, 48 * 44100 / 24, "S(48) = 88200 samples exactly");
        let mut c = PlaybackController::new(64, vec![LaneSpec::default()]);
        c.start();
        assert!(c.seek(target));
        assert_eq!(c.position(), 88200, "the session resumes at the exact sample");
        // The position advances by exactly the real frames consumed:
        c.submit_chunk(c.gen, c.seq, &[0.0; 1024]);
        assert_eq!(c.position(), 88200 + 1024);
    }

    #[test]
    fn round_half_up_policy_is_shared_with_the_timebase_cube() {
        // The spike and the timebase must agree on the single rounding
        // policy (one documented rule, two cubes).
        assert_eq!(round_half_up_div(44100, 24), 1838); // 1837.5 -> 1838
        assert_eq!(round_half_up_div(44099, 24), 1837); // 1837.45 -> 1837
    }

    // A no-op chunk must not advance the position by more than 0.
    struct SilentSink;
    impl AudioSink for SilentSink {
        fn write_frame(&mut self, _pcm: &mut [f32]) -> Result<(), SinkError> {
            Ok(())
        }
    }
}
