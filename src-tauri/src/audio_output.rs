//! T5.4.1b.3 (device glue) — the `cpal` output backend behind the T5.3 spike.
//!
//! This is the thin `cpal` layer on top of the device-free `audio_bridge` cube
//! (which holds every conversion + its reference-vector tests). What this
//! module owns: device enumeration, config negotiation (delegated to
//! `bridge::pick_output_config`), the `cpal` stream build, and a NO-ALLOC,
//! NO-LOCK, NO-IO, NO-LOG real-time data callback.
//!
//! Ownership boundary (owner-pinned): the `PcmRing` is the SOLE hand-off
//! between the producer (decoder/mixer thread) and the real-time consumer
//! (the `cpal` audio callback). This module carries NO transport state and
//! does NOT mix device lifecycle with the (generation, sequence) transport
//! protocol — that stays in `playback_engine` / b.4. Device errors are DATA
//! (`OutputError` / the lost flag), never a panic or a hang.
//!
//! `cpal` 0.18 is a full rework: the data callback is `FnMut(&mut [T],
//! &OutputCallbackInfo)` (no `OutputData` / `StreamHostError`), the config
//! comes from `default_output_config()` / `supported_output_configs()`,
//! `StreamConfig` has no `sample_format` field (the format is the callback
//! generic `T`), and there is no `stop()` (drop the stream to stop).

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::OutputCallbackInfo;

use crate::audio_bridge::{self as bridge, BridgeState, DeviceConfig, SampleFmt};
use crate::playback_engine::PcmRing;

/// A device / negotiation / start error, returned as DATA (acceptance #5).
#[derive(Debug, Clone)]
pub struct OutputError(pub String);

/// The `cpal` stream, kept so dropping the handle stops the device.
pub struct AudioOutput {
    #[allow(dead_code)] // dropping the handle stops the stream
    stream: Option<cpal::Stream>,
    /// The negotiated output config (rate × channels × format), exposed for
    /// introspection + tests.
    pub config: DeviceConfig,
    /// Set by the non-real-time error callback when the device dies.
    device_lost: Arc<AtomicBool>,
    /// Set by [`Self::reset`] to make the next callback clear its resampler
    /// carry (a seek/swap boundary). Read-and-cleared in the callback.
    reset_pending: Arc<AtomicBool>,
    /// The last device error's message (set by the error callback only —
    /// that callback is NOT the real-time data thread, so a `Mutex` here is
    /// safe and never blocks the audio path).
    last_error: Arc<Mutex<Option<cpal::ErrorKind>>>,
}

/// Single-threaded (the `cpal` audio callback is its only owner) interior
/// mutability for the bridge state, shared into the callback by `Arc`.
/// Sound under the same single-writer invariant as `PcmRing`: only the audio
/// thread ever writes the cell. No blocking lock, no allocation.
pub struct SharedBridge {
    inner: UnsafeCell<BridgeState>,
}
#[allow(unsafe_code)]
unsafe impl Sync for SharedBridge {}
impl SharedBridge {
    fn new(state: BridgeState) -> Self {
        Self {
            inner: UnsafeCell::new(state),
        }
    }
    #[allow(unsafe_code)]
    fn as_mut(&self) -> &mut BridgeState {
        unsafe { &mut *self.inner.get() }
    }
}

/// The device-free, device-FREE core of the real-time callback: drain the
/// bounded ring, apply the reset flag, advance the bridge by one device
/// frame-worth. No `cpal`, no device, no allocation — so it is the fake/test
/// sink the lifecycle + error paths are locked against (acceptance #6) and
/// the ONLY thing the `cpal` format arms wrap.
///
/// `device_frames` is the number of DEVICE frames this callback must fill
/// (`out.len() / channels`). Returns the number of device frames produced.
pub fn drain_and_bridge(
    ring: &PcmRing,
    bridge: &mut BridgeState,
    reset: &AtomicBool,
    device_frames: usize,
) -> usize {
    // A seek/swap boundary: clear the resampler carry so old-position
    // look-ahead never bleeds into the new transport position. Lock-free.
    if reset.load(Ordering::Acquire) {
        reset.store(false, Ordering::Release);
        bridge.reset();
    }
    // Drain exactly what this device frame needs (bounded by the pre-alloc).
    let need = bridge
        .ring_frames_needed(device_frames)
        .min(bridge.scratch_ring.len());
    let real = ring.drain_into(&mut bridge.scratch_ring[..need]);
    // `step` resamples (or copies 1:1) and pads underrun with silence itself,
    // so feed it ONLY the real frames (never the ring's silence pad).
    bridge.step(real, device_frames)
}

impl AudioOutput {
    /// Open the default output device, negotiate a format, and build a
    /// (paused) `cpal` stream. The caller calls [`Self::play`] to start.
    /// `ring_rate` is the rate the PcmRing is filled at (the §10.2 output
    /// rate); `max_device_frames` bounds the pre-allocated callback scratch
    /// (a documented cap; overflow silences, it never allocates).
    pub fn open(
        ring_rate: u32,
        ring: Arc<PcmRing>,
        max_device_frames: usize,
    ) -> Result<Self, OutputError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| OutputError("no default output device available".into()))?;

        // Build the discrete candidate list for `bridge::pick_output_config`.
        let mut candidates: Vec<(u32, u16, SampleFmt)> = Vec::new();
        let fmt_of = |f: cpal::SampleFormat| -> Option<SampleFmt> {
            match f {
                cpal::SampleFormat::F32 => Some(SampleFmt::F32),
                cpal::SampleFormat::I16 => Some(SampleFmt::I16),
                cpal::SampleFormat::I32 => Some(SampleFmt::I32),
                cpal::SampleFormat::I8 => Some(SampleFmt::I8),
                _ => None, // formats the f32 ring cannot produce
            }
        };
        if let Ok(ranges) = device.supported_output_configs() {
            for r in ranges {
                let f = match fmt_of(r.sample_format()) {
                    Some(f) => f,
                    None => continue,
                };
                // Clamp the target into the range (nearest boundary).
                let target = ring_rate.min(r.max_sample_rate()).max(r.min_sample_rate());
                candidates.push((target, r.channels(), f));
            }
        }
        if let Ok(dc) = device.default_output_config() {
            if let Some(f) = fmt_of(dc.sample_format()) {
                candidates.push((dc.sample_rate(), dc.channels(), f));
            }
        }
        let cfg = bridge::pick_output_config(ring_rate, &candidates)
            .ok_or_else(|| OutputError("device exposes no usable output config".into()))?;

        let stream_config = cpal::StreamConfig {
            channels: cfg.channels,
            sample_rate: cfg.rate,
            buffer_size: cpal::BufferSize::Default,
        };

        let bridge = BridgeState::new(ring_rate, &cfg, max_device_frames);
        let shared = Arc::new(SharedBridge::new(bridge));
        let device_lost = Arc::new(AtomicBool::new(false));
        let reset_pending = Arc::new(AtomicBool::new(false));
        let last_error = Arc::new(Mutex::new(None::<cpal::ErrorKind>));

        // One `cpal::Stream` type per sample format (the callback generic T).
        let ch = stream_config.channels;
        let lost = Arc::clone(&device_lost);
        let reset = Arc::clone(&reset_pending);
        let last = Arc::clone(&last_error);
        let ring2 = Arc::clone(&ring);
        let shared2 = Arc::clone(&shared);

        let err_cb = move |e: cpal::Error| {
            lost.store(true, Ordering::Release);
            *last.lock().unwrap() = Some(e.kind());
        };

        let stream = match cfg.format {
            SampleFmt::F32 => device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [f32], _info: &OutputCallbackInfo| {
                        Self::callback_body::<f32>(&ring2, &shared2, &reset, ch, out);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| OutputError(format!("build f32 stream: {:?}", e.kind())))?,
            SampleFmt::I16 => device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [i16], _info: &OutputCallbackInfo| {
                        Self::callback_body::<i16>(&ring2, &shared2, &reset, ch, out);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| OutputError(format!("build i16 stream: {:?}", e.kind())))?,
            SampleFmt::I32 => device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [i32], _info: &OutputCallbackInfo| {
                        Self::callback_body::<i32>(&ring2, &shared2, &reset, ch, out);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| OutputError(format!("build i32 stream: {:?}", e.kind())))?,
            SampleFmt::I8 => device
                .build_output_stream(
                    stream_config,
                    move |out: &mut [i8], _info: &OutputCallbackInfo| {
                        Self::callback_body::<i8>(&ring2, &shared2, &reset, ch, out);
                    },
                    err_cb,
                    None,
                )
                .map_err(|e| OutputError(format!("build i8 stream: {:?}", e.kind())))?,
        };

        Ok(Self {
            stream: Some(stream),
            config: cfg,
            device_lost,
            reset_pending,
            last_error,
        })
    }

    /// The real-time data callback body (per sample format). No allocation,
    /// no lock, no I/O, no log: drain the bounded ring, advance the bridge,
    /// up-mix + convert into `out`. Underrun already became silence in the
    /// bridge. This is the ONLY code that runs on the audio thread.
    fn callback_body<T: bridge::IntoSample>(
        ring: &Arc<PcmRing>,
        shared: &Arc<SharedBridge>,
        reset: &Arc<AtomicBool>,
        channels: u16,
        out: &mut [T],
    ) {
        let frames = out.len().div_euclid(channels.max(1) as usize);
        let b = shared.as_mut();
        let _ = drain_and_bridge(ring, b, reset, frames);
        bridge::fill_interleaved::<T>(&b.scratch_dev_mono, channels, out);
    }

    /// Start the stream (resume from the device's start). Errors are data.
    pub fn play(&mut self) -> Result<(), OutputError> {
        if let Some(s) = &self.stream {
            s.play().map_err(|e| OutputError(format!("play: {:?}", e.kind())))?;
        }
        Ok(())
    }

    /// Pause the stream (the device holds its last position). Errors as data.
    pub fn pause(&mut self) -> Result<(), OutputError> {
        if let Some(s) = &self.stream {
            s.pause().map_err(|e| OutputError(format!("pause: {:?}", e.kind())))?;
        }
        Ok(())
    }

    /// Signal the callback to clear its resampler carry on the next fill —
    /// call this on a seek / composition-swap boundary so the old position's
    /// look-ahead does not bleed into the new one. Lock-free.
    pub fn reset(&self) {
        self.reset_pending.store(true, Ordering::Release);
    }

    /// Whether the device has reported loss / error (acceptance #5: device
    /// loss is a state, not a panic).
    pub fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire)
    }

    /// The last device error kind, if any (data, for surfacing to the UI).
    pub fn last_error_kind(&self) -> Option<cpal::ErrorKind> {
        *self.last_error.lock().unwrap()
    }

    /// Stop the device (drop the stream). Idempotent.
    pub fn close(&mut self) {
        self.stream = None; // dropping the Stream stops the device
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.stream = None; // ensure the device stream is released
    }
}

// ── Tests ──────────────────────────────────────────────────────────────────
// No test REQUIRES a real audio device (acceptance #6): the device-free core
// (`drain_and_bridge` + the bridge) is locked against a real `PcmRing` + a
// `BridgeState`; the `cpal` path is an availability-gated smoke.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playback_engine::PcmRing;

    #[test]
    fn drain_and_bridge_feeds_the_bridge_from_a_real_ring() {
        let ring = PcmRing::with_capacity(64);
        let cfg = DeviceConfig { rate: 48000, channels: 1, format: SampleFmt::F32 };
        let mut b = BridgeState::new(48000, &cfg, 16);
        let reset = AtomicBool::new(false);
        // Push real frames the producer would.
        ring.push(&[0.5f32; 16]);
        // 1:1 (equal rate): draining 16 frames fills 16 device frames.
        let produced = drain_and_bridge(&ring, &mut b, &reset, 16);
        assert_eq!(produced, 16);
        assert!((b.scratch_dev_mono[0] - 0.5).abs() < 1e-6);
        assert_eq!(ring.available(), 0, "the ring is fully drained");
    }

    #[test]
    fn drain_and_bridge_underrun_is_silence_not_a_panic() {
        let ring = PcmRing::with_capacity(16);
        let cfg = DeviceConfig { rate: 48000, channels: 1, format: SampleFmt::F32 };
        let mut b = BridgeState::new(48000, &cfg, 8);
        let reset = AtomicBool::new(false);
        // No data pushed: an 8-frame device callback is all underrun.
        let produced = drain_and_bridge(&ring, &mut b, &reset, 8);
        assert_eq!(produced, 8);
        assert!(b.scratch_dev_mono.iter().all(|&v| v == 0.0), "underrun -> silence");
    }

    #[test]
    fn reset_flag_clears_the_resampler_carry() {
        let ring = PcmRing::with_capacity(64);
        // 48k ring -> 24000 device (resample). Push a ramp.
        let mut ramp = vec![0.0f32; 32];
        for (i, s) in ramp.iter_mut().enumerate() {
            *s = i as f32 * 0.1;
        }
        ring.push(&ramp);
        let cfg = DeviceConfig { rate: 24000, channels: 1, format: SampleFmt::F32 };
        let mut b = BridgeState::new(48000, &cfg, 16);
        let reset = AtomicBool::new(false);
        // A normal fill builds a non-empty carry (resample look-ahead).
        drain_and_bridge(&ring, &mut b, &reset, 8);
        assert!(b.carry_len > 0, "the resampler retains look-ahead carry");
        // Now a seek: set the reset flag; the next fill must clear it.
        reset.store(true, Ordering::Release);
        ring.push(&ramp);
        drain_and_bridge(&ring, &mut b, &reset, 8);
        assert!(!reset.load(Ordering::Acquire), "the callback consumed the reset");
        // After reset the carry is a fresh short value, not the stale tail.
        assert!(b.carry_len <= 8, "post-reset carry is bounded and fresh");
    }

    /// Availability-gated real-device smoke: run only when a default output
    /// device is present (headless CI / device-less boxes skip silently).
    #[test]
    fn real_device_smoke_when_a_device_is_available() {
        let ring = Arc::new(PcmRing::with_capacity(1024));
        let mut out = match AudioOutput::open(48000, ring.clone(), 4096) {
            Ok(o) => o,
            Err(OutputError(msg)) => {
                eprintln!("(real-device smoke skipped: {msg})");
                return; // no device on this box — not a failure
            }
        };
        // It opened + negotiated a sane config:
        assert!(out.config.rate > 0, "negotiated a real sample rate");
        assert!(out.config.channels >= 1, "negotiated >= 1 channel");
        assert!(!out.device_lost(), "no error on a fresh open");
        // Play / pause round-trip on the real device (device-loss -> data):
        let _ = out.play();
        let _ = out.pause();
        out.close();
    }
}
