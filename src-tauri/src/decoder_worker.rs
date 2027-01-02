//! T5.4.1b.2 — Decoder worker: the tagged-chunk producer that feeds the
//! T5.3.0d playback spike (`playback_engine.rs`).
//!
//! The audit §4 contract, made concrete:
//!   * one (blocking, `spawn_blocking`) worker per active source — the
//!     source is deduplicated exactly like the render graph deduplicates
//!     its ffmpeg inputs;
//!   * chunks are tagged `(composition_revision, transport_epoch,
//!     source_id, source_offset)` — the T5.4.0 §2 names of the spike's
//!     `(gen, seq)` — and the ONLY consumer of those tags is
//!     `PlaybackController::submit_chunk`: after a seek/stop/swap the
//!     stale worker's next chunk is REJECTED and the worker exits, so an
//!     old tail can never be mixed in late;
//!   * backpressure is the `PcmRing` itself (bounded memory by
//!     construction); the worker keeps no queue of its own;
//!   * a missing/degraded source degrades to SILENCE + a flag (the
//!     session continues, never hangs — the contract §2 error policy);
//!   * decode/file I/O lives on the blocking pool, NEVER in the audio
//!     callback (the callback stays the spike's `drain_into +
//!     write_frame`).
//!
//! arch_gate: crate-root module (height 5); it imports downward only
//! (`playback_engine`, `generation::ffmpeg`). No upward edge.

use std::io::Read;
use std::process::{Child, ChildStdout, Stdio};
use std::sync::{Arc, Mutex};

use crate::generation::ffmpeg::{FfmpegAvailability, silent_command};
use crate::playback_engine::PlaybackController;

// ── The tagged chunk (the §2 wire shape of the decoder protocol) ─────────

/// One decoded chunk of one source, tagged with the transport tags it was
/// produced for. The controller's `submit_chunk` is the single place these
/// tags are consumed; a stale chunk is dropped, never played.
#[derive(Debug)]
pub struct DecodedChunk {
    /// == the spike's `gen`: which composition document this chunk was
    /// produced for. After a composition swap this value is stale FOREVER.
    pub composition_revision: u64,
    /// == the spike's `seq`: which transport interval (start/pause/resume/
    /// seek/stop). After any transport step, the previous interval's chunks
    /// are rejected.
    pub transport_epoch: u64,
    /// Which source produced this chunk (one worker per source, §4).
    pub source_id: String,
    /// Output-sample offset this chunk starts at (diagnostics; the
    /// authoritative clock is the controller's `position()`).
    pub source_offset: i64,
    /// Decoded f32 mono samples AT THE OUTPUT RATE (the mixer is
    /// rate-uniform — the §2 "no resampling in the mixer" rule).
    pub samples: Vec<f32>,
}

// ── The source seam (decode is pluggable; the worker logic is not) ────────

/// One source's PCM stream at the output rate, with a fast reposition.
/// Blocking reads are fine: workers run on `spawn_blocking`, and the audio
/// callback NEVER touches a source (only the ring).
pub trait PcmSource: Send {
    /// Fill up to `out.len()` output samples from the current read
    /// position. 0 = end of source OR a degraded source — the worker
    /// stops, it never blocks forever.
    fn read_chunk(&mut self, out: &mut [f32]) -> usize;
    /// Fast reposition to `offset` output samples (§10.4: keyframe-
    /// approximate for playback; the render path keeps the exact seek).
    /// Implementations may re-open the underlying stream.
    fn seek_to(&mut self, offset: usize);
    /// True when the source degraded (spawn/decode failure) and its lanes
    /// must go silent + surface an issue code (the session continues).
    fn failed(&self) -> bool {
        false
    }
}

/// In-memory source (tests, and any pre-decoded in-process stream).
#[derive(Debug, Default)]
pub struct VecPcmSource {
    data: Vec<f32>,
    pos: usize,
    failed: bool,
}

impl VecPcmSource {
    pub fn new(data: Vec<f32>) -> Self {
        Self {
            data,
            pos: 0,
            failed: false,
        }
    }
}

impl PcmSource for VecPcmSource {
    fn read_chunk(&mut self, out: &mut [f32]) -> usize {
        if self.failed || self.pos >= self.data.len() {
            return 0;
        }
        let n = out.len().min(self.data.len() - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        n
    }
    fn seek_to(&mut self, offset: usize) {
        self.pos = offset.min(self.data.len());
    }
    fn failed(&self) -> bool {
        self.failed
    }
}

// ── The ffmpeg pipe source (the production decode path) ───────────────────

/// The §4 production recipe: the repo's ONLY decode path is the external
/// ffmpeg process (no in-process codec anywhere in the tree), and the
/// working shape is `media_audio::read_audio_peaks` (fast input seek,
/// f32le on piped stdout) minus the `-t` cap — this is the continuous
/// version. Pure so the argument vector is unit-tested WITHOUT ffmpeg
/// (the `generation::ffmpeg::video_proxy_args` lock precedent).
pub fn ffmpeg_pcm_args(path: &str, seek_sec: f64, out_rate: u32) -> Vec<String> {
    let mut a = vec![
        "-nostdin".to_string(),
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
    ];
    // §10.4 fast seek: `-ss` BEFORE `-i` (keyframe-approximate). A zero
    // offset omits the pair entirely (byte-identical to legacy whole-file
    // decode — no fabricated seek).
    if seek_sec > 0.0 {
        a.push("-ss".to_string());
        a.push(format!("{seek_sec:.3}"));
    }
    a.push("-i".to_string());
    a.push(path.to_string());
    a.extend([
        "-f".to_string(),
        "f32le".to_string(),
        "-ar".to_string(),
        out_rate.to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "pipe:1".to_string(),
    ]);
    a
}

/// The external-ffmpeg implementation of [`PcmSource`]. A fast seek
/// KILLS + respawns the process at the new `-ss` offset (§10.4); a clean
/// EOF is the end of the source; ANY other fault degrades the source to
/// silence (the session never hangs on a dead source — the §2 error
/// policy).
pub struct FfmpegPcmSource {
    ffmpeg: FfmpegAvailability,
    path: String,
    out_rate: u32,
    seek_sec: f64,
    proc: Option<Child>,
    stdout: Option<ChildStdout>,
    eof: bool,
    failed: bool,
}

impl FfmpegPcmSource {
    pub fn new(ffmpeg: FfmpegAvailability, path: impl Into<String>, out_rate: u32) -> Self {
        Self {
            ffmpeg,
            path: path.into(),
            out_rate,
            seek_sec: 0.0,
            proc: None,
            stdout: None,
            eof: false,
            failed: false,
        }
    }

    /// Spawn/re-spawn the decode process for the current `seek_sec`.
    fn ensure_running(&mut self) -> bool {
        if self.ffmpeg.source == "none" {
            self.failed = true;
            return false; // tiny variant: the source degrades to silence
        }
        let mut cmd = silent_command(&self.ffmpeg.path);
        for a in ffmpeg_pcm_args(&self.path, self.seek_sec, self.out_rate) {
            cmd.arg(a);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                self.stdout = child.stdout.take();
                self.proc = Some(child);
                self.stdout.is_some()
            }
            Err(_) => {
                self.failed = true;
                false
            }
        }
    }

    /// One pipe-read pass (the worker calls it per chunk; a short read
    /// simply yields fewer samples, never a hang).
    fn read_out(&mut self, out: &mut [f32]) -> usize {
        if self.failed || self.eof {
            return 0;
        }
        if self.stdout.is_none() && !self.ensure_running() {
            return 0;
        }
        let mut b = vec![0u8; out.len() * 4];
        let so = match self.stdout.as_mut() {
            Some(s) => s,
            None => return 0, // (re)spawn failed: the source is degraded
        };
        match so.read(&mut b) {
            Ok(0) => {
                // Stream ended: a clean exit = end of source, anything else
                // = a degraded source (silence, never a hang).
                self.stdout = None;
                if let Some(mut c) = self.proc.take() {
                    match c.wait() {
                        Ok(st) if st.success() => self.eof = true,
                        _ => self.failed = true,
                    }
                } else {
                    self.failed = true; // we lost the process
                }
                0
            }
            Ok(nbytes) => {
                let f = nbytes / 4;
                for i in 0..f {
                    out[i] = f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                }
                f
            }
            Err(_) => {
                self.failed = true; // I/O fault: degrade to silence
                self.stdout = None;
                self.proc = None;
                0
            }
        }
    }
}

impl PcmSource for FfmpegPcmSource {
    fn read_chunk(&mut self, out: &mut [f32]) -> usize {
        self.read_out(out)
    }
    fn seek_to(&mut self, offset: usize) {
        // §10.4: fast input seek — the source domain is sample/seconds by
        // design (§2.2 source windows); only the MASTER domain is frames.
        self.seek_sec = offset as f64 / f64::from(self.out_rate.max(1));
        if let Some(mut c) = self.proc.take() {
            let _ = c.kill();
        }
        self.stdout = None;
        self.eof = false;
        self.failed = false;
        // The next read_chunk re-spawns at the new offset.
    }
    fn failed(&self) -> bool {
        self.failed
    }
}

// ── The worker (one per active source, §4) ────────────────────────────────

/// One source's decode loop. Tagged with the transport tags it must keep
/// producing; after any tag change the FIRST rejected chunk ends the
/// worker (the new interval spawns its own worker — §4 "seek/stop/
/// composition-edit → the epoch/revision bumps, worker re-positions").
pub struct DecoderWorker {
    pub source_id: String,
    pub composition_revision: u64,
    pub transport_epoch: u64,
    /// Output-sample offset to start reading from (0 = source start).
    /// The spawner (b.4) derives it from the placement addressing; b.2
    /// only honours it.
    pub start_offset: i64,
    /// Samples per chunk. Audit §8 initial value: 1024 ≈ 21 ms @48 kHz
    /// (matches common hardware period sizes); E4 tunes it in b.5.
    pub chunk_samples: usize,
}

impl DecoderWorker {
    /// Run the blocking decode loop to its natural end: source EOF, a
    /// degraded source, or the first stale rejection. Returns the number
    /// of samples ACCEPTED into the controller (rejected work exits the
    /// loop immediately — a stale chunk never advances the clock).
    pub fn run(
        mut self,
        controller: &Arc<Mutex<PlaybackController>>,
        mut source: Box<dyn PcmSource>,
    ) -> i64 {
        let size = self.chunk_samples.max(64);
        source.seek_to(self.start_offset.max(0) as usize);
        let mut buf = vec![0.0f32; size];
        let mut accepted = 0i64;
        loop {
            let n = source.read_chunk(&mut buf);
            if n == 0 {
                break; // EOF or degraded source: the lanes go silent
            }
            let chunk = DecodedChunk {
                composition_revision: self.composition_revision,
                transport_epoch: self.transport_epoch,
                source_id: self.source_id.clone(),
                source_offset: self.start_offset.max(0) + accepted,
                samples: buf[..n].to_vec(),
            };
            // The ONLY tag consumer: stale (gen/seq) or non-Playing →
            // rejected → this worker is done (the new interval's worker
            // takes over, §4).
            if !controller
                .lock()
                .unwrap()
                .submit_chunk(chunk.composition_revision, chunk.transport_epoch, &chunk.samples)
            {
                break;
            }
            accepted += n as i64;
        }
        accepted
    }

    /// Production spawn: the decode loop on the blocking pool (file I/O
    /// never on the audio callback, §4). The handle resolves to the
    /// accepted-sample count.
    pub fn spawn(
        self,
        controller: Arc<Mutex<PlaybackController>>,
        source: Box<dyn PcmSource>,
    ) -> tokio::task::JoinHandle<i64> {
        tokio::task::spawn_blocking(move || self.run(&controller, source))
    }
}

// ── Tests: the §9 gate (a LIVE worker, not just the spike's fake) ─────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::ffmpeg::resolve_ffmpeg;
    use crate::playback_engine::{AudioSink, LaneSpec, PlaybackState, SinkError};

    fn ctrl(capacity: usize) -> Arc<Mutex<PlaybackController>> {
        Arc::new(Mutex::new(PlaybackController::new(
            capacity,
            vec![LaneSpec::default()],
        )))
    }

    /// A source that serves its FIRST chunk normally, then parks inside its
    /// SECOND chunk until the test releases it. The gate is shared (Arc) so
    /// the test thread can drive it: wait_in_flight blocks until the
    /// worker is provably mid-read, then the test lands the transport step
    /// (seek/stop/swap) while the worker is guaranteed in-flight, then
    /// release lets the (now stale) read complete. No timing dependency.
    struct GateState {
        served: std::sync::atomic::AtomicUsize,
        in_flight: std::sync::atomic::AtomicBool,
        release: std::sync::atomic::AtomicBool,
    }
    #[derive(Clone)]
    struct Gate(std::sync::Arc<GateState>);
    impl Gate {
        fn new() -> Self {
            Self(std::sync::Arc::new(GateState {
                served: std::sync::atomic::AtomicUsize::new(0),
                in_flight: std::sync::atomic::AtomicBool::new(false),
                release: std::sync::atomic::AtomicBool::new(false),
            }))
        }
        /// Block until the worker has parked in its second chunk.
        fn wait_in_flight(&self) {
            while !self.0.in_flight.load(std::sync::atomic::Ordering::SeqCst) {
                std::thread::yield_now();
            }
        }
        /// Let the parked worker resume its (now stale) read.
        fn release(&self) {
            self.0.release.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    /// A gated source: first read served normally, second read parks until
    /// release.
    struct GatedSource {
        inner: VecPcmSource,
        gate: Gate,
    }
    impl GatedSource {
        fn new(data: Vec<f32>, gate: Gate) -> Self {
            Self {
                inner: VecPcmSource::new(data),
                gate,
            }
        }
    }
    impl PcmSource for GatedSource {
        fn read_chunk(&mut self, out: &mut [f32]) -> usize {
            let served = self.gate.0.served.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            // served == 1 means the FIRST read already returned; this is the
            // worker's second chunk — signal and park so the test controls
            // exactly when this read completes.
            if served >= 1 && !self.gate.0.release.load(std::sync::atomic::Ordering::SeqCst) {
                self.gate.0.in_flight.store(true, std::sync::atomic::Ordering::SeqCst);
                while !self.gate.0.release.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::yield_now();
                }
            }
            self.inner.read_chunk(out)
        }
        fn seek_to(&mut self, offset: usize) {
            self.inner.seek_to(offset);
        }
    }
    struct NullSink;
    impl AudioSink for NullSink {
        fn write_frame(&mut self, _pcm: &mut [f32]) -> Result<(), SinkError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn live_worker_feeds_the_controller_and_advances_position() {
        let c = ctrl(1024);
        c.lock().unwrap().start();
        let (rev, epoch) = c.lock().unwrap().transport_tag();
        let source = Box::new(VecPcmSource::new(vec![0.5f32; 5000]));
        let accepted = DecoderWorker {
            source_id: "src1".into(),
            composition_revision: rev,
            transport_epoch: epoch,
            start_offset: 0,
            chunk_samples: 1024,
        }
        .spawn(c.clone(), source)
        .await
        .unwrap();
        assert_eq!(accepted, 5000, "every chunk was accepted");
        assert_eq!(c.lock().unwrap().position(), 5000, "the clock advanced by accepted samples only");
    }

    #[tokio::test]
    async fn seek_rejects_the_inflight_worker_and_restarts_clean() {
        // Extends the spike's `seek_cancels_stale_chunks` to a LIVE
        // worker: a seek cancels the in-flight decode by epoch bump; the
        // old worker's next chunk is REJECTED, and the ring holds no old
        // tail (it was cleared by `seek`). The in-flight marker makes the
        // ordering deterministic (no sleep race).
        let c = ctrl(64);
        c.lock().unwrap().start();
        let (rev, epoch) = c.lock().unwrap().transport_tag();
        let data = vec![0.25f32; 4000];
        let gate = Gate::new();
        let source = Box::new(GatedSource::new(
            data,
            gate.clone(),
        ));
        let handle = DecoderWorker {
            source_id: "src1".into(),
            composition_revision: rev,
            transport_epoch: epoch,
            start_offset: 0,
            chunk_samples: 1024,
        }
        .spawn(c.clone(), source);
        // Deterministic: the worker has READ at least one chunk…
        gate.wait_in_flight();
        // …then the seek bumps the transport; the worker's NEXT chunk is
        // guaranteed stale and rejected.
        let target = 100_000i64;
        assert!(c.lock().unwrap().seek(target));
        gate.release();
        let accepted = handle.await.unwrap();
        assert!(accepted < 4000, "the stale worker exited early (rejected chunk)");
        assert_eq!(
            c.lock().unwrap().position(),
            target,
            "the position is exactly the seek target — no old tail leaked"
        );
        // A NEW worker for the NEW transport tag works from the new
        // position (the §4 re-anchor):
        let (rev2, epoch2) = c.lock().unwrap().transport_tag();
        assert_ne!(epoch2, epoch, "the epoch bumped on the seek");
        assert!(c
            .lock()
            .unwrap()
            .submit_chunk(rev2, epoch2, &[0.1f32; 8]));
        assert_eq!(c.lock().unwrap().position(), target + 8);
    }

    #[tokio::test]
    async fn composition_swap_makes_the_old_worker_stale_forever() {
        let c = ctrl(64);
        c.lock().unwrap().start();
        let (rev, epoch) = c.lock().unwrap().transport_tag();
        let data = vec![0.5f32; 8000];
        let gate = Gate::new();
        let source = Box::new(GatedSource::new(
            data,
            gate.clone(),
        ));
        let handle = DecoderWorker {
            source_id: "src1".into(),
            composition_revision: rev,
            transport_epoch: epoch,
            start_offset: 0,
            chunk_samples: 1024,
        }
        .spawn(c.clone(), source);
        gate.wait_in_flight();
        // A composition swap bumps the generation: the old tag is stale
        // FOREVER (not just until the next transport step).
        c.lock().unwrap().swap_composition(vec![LaneSpec::default()]);
        gate.release();
        let accepted = handle.await.unwrap();
        assert!(accepted < 8000, "the old-composition worker was cut off");
        // Even after restarting transport, the OLD revision is still
        // rejected (gen mismatch):
        c.lock().unwrap().start();
        let (_, new_epoch) = c.lock().unwrap().transport_tag();
        assert!(
            !c.lock()
                .unwrap()
                .submit_chunk(rev, new_epoch, &[0.5f32; 8]),
            "a previous-composition chunk stays rejected after a restart"
        );
    }

    #[tokio::test]
    async fn stop_rejects_the_worker_until_the_callback_completes() {
        let c = ctrl(64);
        c.lock().unwrap().start();
        let (rev, epoch) = c.lock().unwrap().transport_tag();
        let data = vec![0.5f32; 8000];
        let gate = Gate::new();
        let source = Box::new(GatedSource::new(
            data,
            gate.clone(),
        ));
        let handle = DecoderWorker {
            source_id: "src1".into(),
            composition_revision: rev,
            transport_epoch: epoch,
            start_offset: 0,
            chunk_samples: 1024,
        }
        .spawn(c.clone(), source);
        gate.wait_in_flight();
        // The stop bumps the transport: the worker's next chunk is stale +
        // the state is no longer Playing → rejected → the worker exits.
        assert!(c.lock().unwrap().stop());
        gate.release();
        let accepted = handle.await.unwrap();
        assert!(accepted < 8000, "the worker exited on the stop's epoch bump");
        assert_eq!(c.lock().unwrap().state(), PlaybackState::Stopping);
        // The audio callback finishes the (cleared) ring and parks Idle:
        let mut frame = [0.0f32; 64];
        let (real, _padded, st) = c.lock().unwrap().poll(&mut frame, &mut NullSink);
        assert_eq!(st, PlaybackState::Idle, "stop completes in the callback");
        assert_eq!(real, 0, "no old audio survived the stop");
    }

    #[tokio::test]
    async fn prefetch_is_bounded_by_the_ring_not_by_a_worker_queue() {
        // §8: the worker ran 5000 samples AHEAD of a consumer that never
        // drained — the lead collapses to the ring's 64-sample budget
        // (overrun drops the newest), so memory stays fixed at
        // construction, never unbounded.
        let c = ctrl(64);
        c.lock().unwrap().start();
        let (rev, epoch) = c.lock().unwrap().transport_tag();
        let source = Box::new(VecPcmSource::new(vec![0.5f32; 5000]));
        let accepted = DecoderWorker {
            source_id: "src1".into(),
            composition_revision: rev,
            transport_epoch: epoch,
            start_offset: 0,
            chunk_samples: 1024,
        }
        .spawn(c.clone(), source)
        .await
        .unwrap();
        assert_eq!(accepted, 5000, "the CLOCK saw all the audio");
        // The ring itself holds at most its capacity — the first callback
        // frame (128 slots) can therefore never get more than 64 real
        // samples:
        let mut frame = [0.0f32; 128];
        let (real, _padded, _st) = c.lock().unwrap().poll(&mut frame, &mut NullSink);
        assert!(real <= 64, "a 5000-sample lead is bounded to the ring cap");
    }

    #[test]
    fn ffmpeg_pcm_args_lock_the_recipe() {
        // §10.4: the fast input seek (-ss) comes BEFORE -i; f32le mono at
        // the output rate on piped stdout; a zero offset omits -ss
        // entirely (legacy whole-file byte-parity).
        let args = ffmpeg_pcm_args("/s/audio.wav", 3.5, 48000);
        assert_eq!(
            args,
            vec![
                "-nostdin", "-hide_banner", "-loglevel", "error", "-ss", "3.500", "-i", "/s/audio.wav", "-f", "f32le",
                "-ar", "48000", "-ac", "1", "pipe:1",
            ]
        );
        let args = ffmpeg_pcm_args("/s/audio.wav", 0.0, 48000);
        assert_eq!(
            args,
            vec![
                "-nostdin", "-hide_banner", "-loglevel", "error", "-i", "/s/audio.wav", "-f", "f32le",
                "-ar", "48000", "-ac", "1", "pipe:1",
            ]
        );
    }

    #[test]
    fn ffmpeg_source_smoke_sine_roundtrip() {
        // The ONLY test that needs a real ffmpeg: it synthesizes a short
        // WAV via lavfi, reads it back through the production
        // FfmpegPcmSource, and checks a real (non-silent) signal + a fast
        // seek repositioning. No ffmpeg (tiny variant) = clean skip, not
        // a fabricated pass.
        let ff = resolve_ffmpeg();
        if ff.source == "none" {
            eprintln!("ffmpeg unavailable — skipping the decode smoke test");
            return;
        }
        let wav = std::env::temp_dir().join(format!("vm-decoder-smoke-{}.wav", std::process::id()));
        let mut cmd = silent_command(&ff.path);
        cmd.args([
            "-nostdin", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=0.25",
            "-ar", "48000", "-ac", "1", "-y",
        ])
        .arg(&wav)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let out = cmd.output().expect("spawn wav synthesizer");
        if !out.status.success() || !wav.is_file() {
            eprintln!("wav synthesis failed — skipping the decode smoke test");
            return;
        }
        let mut src = FfmpegPcmSource::new(ff, wav.to_string_lossy().into_owned(), 48000);
        let mut buf = vec![0.0f32; 4800];
        let n = src.read_chunk(&mut buf);
        assert!(n > 0, "the ffmpeg pipe decoded at least one chunk");
        assert!(buf[..n].iter().any(|v| *v > 0.1), "a real sine, not silence");
        assert!(!src.failed(), "a healthy source must not self-degrade");
        // §10.4 fast seek to 0.08 s (sample 3840): reposition + keep
        // decoding (the signal is still there mid-file).
        src.seek_to(3840);
        let m = src.read_chunk(&mut buf);
        assert!(m > 0, "the re-seeked source keeps decoding");
        let _ = std::fs::remove_file(&wav);
    }
}
