//! vision-voice-engine — VisionMachine modular voice block (sidecar).
//!
//! This binary is the EXTERNAL half of the voice stand: the app (Rust core,
//! `voice_stand.rs`) knows only the I/O contract below; THIS block owns the
//! heavy runtime and is swapped by dropping files — no app rebuild.
//!
//! ## Protocol (locked by the app-side tests in voice_stand.rs)
//!
//! - `vision-voice-engine --version`
//!     Print one line: `vision-voice-engine 0.1.0 [backend:<name>]`, exit 0.
//! - no args, one JSON object on stdin:
//!     `{"text","speed","pitchSemitones","outPath","inPath","profile","engine"}`
//!   The block writes a 16-bit PCM mono wav to `outPath` and exits 0.
//!   `inPath` = `null` → pure TTS (synthesize from `text`); `inPath` = a
//!   wav path → CONVERSION (reshape that clip into the target voice, RVC
//!   route). Any protocol/config error: exit 1 + a line on stderr.
//!
//! ## Backends (modular slot, chosen by `block-dir/config.json`)
//!
//! The block looks for its config in this order:
//!   1. `VM_VOICE_BLOCK_DIR` env var (the app can point a block instance
//!      at a specific model set without moving the binary),
//!   2. `./voice-block/` next to the binary.
//!
//! `config.json` shapes (unknown fields are ignored, so the owner can add
//! Piper/RVC knobs without breaking the block):
//! ```json
//! {"backend":"sine"}                       // dev pipeline: pure tone, std only
//! {"backend":"cmd","command":"piper-rus",  // any external TTS/voice tool:
//!  "args":["--model","m.onnx","--output","{out}","--text-file","{text}"]}
//! ```
//! `{cmd}` tokens: `{out}` wav path, `{in}` source wav (conversion, empty
//! when absent), `{text}` text (also written to
//! `VM_VOICE_TEXT_FILE`), `{speed}`, `{pitch}`, `{profile}`, `{engine}`.
//! Exit status of the spawned tool IS the block's; stderr passes through.

use serde::Deserialize;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "vision-voice-engine";
const VERSION: &str = "0.1.0";

// The request shape is locked by the app-side cube (`voice_stand.rs` tests):
// `build_engine_request` emits camelCase keys, so the block must parse
// camelCase — the two sides of the modular seam cannot drift.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
struct SynthIn {
    #[serde(default)]
    text: String,
    #[serde(default = "one")]
    speed: f64,
    #[serde(default)]
    pitch_semitones: f64,
    out_path: String,
    /// CONVERSION source clip (RVC route). `None` = pure TTS from `text`.
    #[serde(default)]
    in_path: Option<String>,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    engine: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
struct BlockConfig {
    #[serde(default = "default_backend")]
    backend: String,
    /// "cmd" backend: the executable to run (Piper, piper-rus, python …).
    #[serde(default)]
    command: String,
    /// "cmd" backend: argv with `{out}`/`{text}`/`{speed}`/`{pitch}`/
    /// `{profile}`/`{engine}` substitution.
    #[serde(default)]
    args: Vec<String>,
    /// Per-profile pitch factor (the quick DSP "voice preset", std-only).
    /// When the backend is `sine` and a conversion `inPath` is present, the
    /// clip is resampled by `pitch_table[profile]` (1.30 = higher/faster,
    /// 0.72 = deeper/slower) — a real, audible, model-free voice variation.
    /// Unknown fields / missing profile = factor 1.0 (pass-through).
    #[serde(default)]
    pitch_table: std::collections::BTreeMap<String, f64>,
}

impl Default for BlockConfig {
    fn default() -> Self {
        Self {
            backend: default_backend(),
            command: String::new(),
            args: Vec::new(),
            pitch_table: std::collections::BTreeMap::new(),
        }
    }
}

fn default_backend() -> String {
    "sine".into()
}

/// Built-in voice presets (model-free DSP). Each profile maps to a playback
/// speed factor applied to the conversion source clip: >1 = higher + shorter
/// (chipmunk), <1 = deeper + longer. Shipped INSIDE the block so the super
/// build has audible variation out of the box; a `pitchTable` in config.json
/// overrides these for the same profile. This is the quick "test the
/// variation" path — real neural RVC/TTS models drop in later via the `cmd`
/// backend without touching this code.
const BUILTIN_PITCH: &[(&str, f64)] = &[
    ("female-01", 1.38),
    ("male-01", 0.60),
    ("rasskazhatel-ru", 0.92),
    ("skuf-ru", 0.78),
];

/// The pitch factor for a profile: the config `pitch_table` wins, then the
/// built-in preset, else 1.0 (pass-through). Pure.
fn pitch_for(profile: &str, table: &std::collections::BTreeMap<String, f64>) -> f64 {
    if let Some(v) = table.get(profile) {
        return *v;
    }
    BUILTIN_PITCH
        .iter()
        .find(|(k, _)| *k == profile)
        .map(|(_, v)| *v)
        .unwrap_or(1.0)
}

/// Resample a 16-bit mono clip on the time axis by `speed`: >1 = shorter +
/// higher pitch, <1 = longer + deeper pitch (the classic chipmunk/deep DSP
/// trick, std-only). Linear interpolation, keeps the nominal sample rate.
fn resample_by_speed(samples: &[i16], rate: u32, speed: f64) -> Vec<i16> {
    let s = if speed > 0.1 { speed } else { 1.0 };
    let n = samples.len();
    let out_len = (n as f64 / s).max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = n.saturating_sub(1).max(1);
    for i in 0..out_len {
        let pos = i as f64 * s;
        let i0 = pos as usize;
        let i1 = (i0 + 1).min(last);
        let frac = (pos - i0 as f64).clamp(0.0, 1.0) as f32;
        let v = samples[i0] as f32 * (1.0 - frac) + samples[i1] as f32 * frac;
        out.push(v.round().clamp(-32767.0, 32767.0) as i16);
    }
    let _ = rate; // sample rate is preserved; only the time axis is resampled
    out
}

/// Resolve the block directory: `VM_VOICE_BLOCK_DIR` → `./voice-block`.
/// None when neither is set (the block then runs the pure-sine default,
/// which keeps the pipeline green even with zero config — honest note:
/// the app marks sine output as real audio only when a block answered,
/// which by definition means the owner placed something).
fn block_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("VM_VOICE_BLOCK_DIR") {
        let d = PathBuf::from(d.trim());
        if !d.as_os_str().is_empty() {
            return Some(d);
        }
    }
    let local = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.join("voice-block")));
    if let Some(local) = local {
        if local.join("config.json").is_file() {
            return Some(local);
        }
    }
    None
}

fn load_config() -> Result<BlockConfig, String> {
    let dir = match block_dir() {
        Some(d) => d,
        None => return Ok(BlockConfig::default()),
    };
    let raw = std::fs::read_to_string(dir.join("config.json"))
        .map_err(|e| format!("block config unreadable ({dir:?}): {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("block config.json invalid JSON: {e}"))
}

/// The `--version` line: `name vX [backend:<active>]` (the app's stand UI
/// shows exactly this string, so the owner sees which model set is live).
fn version_line() -> String {
    match load_config() {
        Ok(cfg) => match cfg.backend.as_str() {
            "sine" => format!("{NAME} v{VERSION} [backend:sine]"),
            "cmd" => format!("{NAME} v{VERSION} [backend:cmd/{}]", cfg.command.trim()),
            other => format!("{NAME} v{VERSION} [backend:{other}]"),
        },
        Err(e) => format!("{NAME} v{VERSION} [config error: {e}]"),
    }
}

fn substitute(tok: &str, in_: &SynthIn, out: &Path, block: Option<&Path>) -> String {
    let s = tok
        .replace("{out}", &out.to_string_lossy())
        .replace("{in}", in_.in_path.as_deref().unwrap_or(""))
        .replace("{text}", &in_.text)
        .replace("{speed}", &in_.speed.to_string())
        .replace("{pitch}", &in_.pitch_semitones.to_string())
        .replace("{profile}", &in_.profile)
        .replace("{engine}", in_.engine.as_deref().unwrap_or(""));
    // The block's own dir so a config can reference its bundled tool/models
    // portably (`{block}/sapi-tts.ps1`, `{block}/models/…`).
    match block {
        Some(b) => s.replace("{block}", &b.to_string_lossy()),
        None => s,
    }
}

/// Dev/pipeline backend: a 22 kHz sine wav whose length follows the text
/// (so timing/measurement flows through the graph realistically).
/// CONVERSION pass-through: when `inPath` names a source clip, the clip is
/// carried through the contract (16-bit mono PCM at the source rate) instead
/// of beeping — proving audio-in → audio-out without a model. The real RVC
/// tool (cmd backend, placed by the installer) replaces this with a real
/// conversion; the stand and the app never change.
fn synth_sine(in_: &SynthIn, out: &Path, pitch_table: &std::collections::BTreeMap<String, f64>) -> Result<(), String> {
    if let Some(src) = in_.in_path.as_deref() {
        if !src.trim().is_empty() {
            let (rate, mono) = read_wav_16_mono(Path::new(src))?;
            // The voice preset: resample the source clip into the selected
            // profile (a real, audible pitch/timbre variation, not a
            // pass-through). factor 1.0 = unchanged.
            let speed = pitch_for(&in_.profile, pitch_table);
            let shaped = resample_by_speed(&mono, rate, speed);
            write_wav_16_mono(out, rate, &shaped)
                .map_err(|e| format!("sine preset write: {e}"))?;
            return Ok(());
        }
    }
    const RATE: u32 = 22_050;
    // ~50 ms per character of text, floored at 0.2 s so a short lane always
    // has a measurable span; the speed knob shortens the rendered clip.
    let per_char_secs = 0.05;
    let base_secs = if in_.text.trim().is_empty() {
        0.5
    } else {
        (in_.text.chars().count() as f64 * per_char_secs).max(0.2)
    };
    let secs = (base_secs / in_.speed.max(0.25)).min(60.0); // cap runaway text
    let frames = ((RATE as f64 * secs) as usize).max(1);

    // Pitch shift in semitones re-frequencies the 220 Hz base tone.
    let freq = 220.0 * 2.0_f64.powf(in_.pitch_semitones / 12.0);
    let mut samples = Vec::with_capacity(frames);
    for n in 0..frames {
        let t = n as f64 / RATE as f64;
        // 10 ms fade in/out so the sine never clicks into the mix.
        // A real sine at `freq` Hz: phase = 2*pi*freq*t. The old expression
        // `freq * t * TAU.sin() * 0.25` evaluated sin(2*pi) ~ 0, so every sample
        // was 0 - the tone was literally silent (the "no sound" report).
        // The env fade-in was also unbounded (raw seconds), which made the
        // tone grow in amplitude across the clip - the "rising rumble".
        let fade_in = (t / 0.01).min(1.0); // 0..1 across the first 10 ms
        let fade_out = ((frames as f64 - n as f64) / (RATE as f64 * 0.01)).max(0.0);
        let env = fade_in.min(fade_out);
        let phase = std::f64::consts::TAU * freq * t;
        let s = phase.sin() * 0.35 * env;
        samples.push((s * 32_767.0).round().clamp(-32_767.0, 32_767.0) as i16);
    }
    write_wav_16_mono(out, RATE, &samples).map_err(|e| format!("sine write: {e}"))?;
    Ok(())
}

/// Generic modular slot: run the owner's tool with the substituted argv.
/// Environment carries the protocol so tools that don't parse argv (scripted
/// Piper/RVC wrappers) still work. The tool's exit code IS the block's.
fn synth_cmd(cfg: &BlockConfig, in_: &SynthIn, out: &Path) -> Result<(), String> {
    if cfg.command.trim().is_empty() {
        return Err("backend:cmd needs a \"command\"".into());
    }
    let text_file = out.with_extension("txt");
    // The block owns the "write the wav to outPath" contract: guarantee the
    // destination directory exists before spawning the tool or writing the
    // text sibling. Without this a missing <session>/voice dir makes the cmd
    // tool (powershell SAPI / python piper) fail with DirectoryNotFound ->
    // the stand reports a bare "exit Some(1)" with no useful detail.
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create output dir {} : {e}", out.display()))?;
    }
    let _ = std::fs::write(&text_file, &in_.text);
    let block = block_dir();
    let mut cmd = Command::new(&cfg.command);
    for a in &cfg.args {
        cmd.arg(substitute(a, in_, out, block.as_deref()));
    }
    // CREATE_NO_WINDOW: the block's tool (powershell / python / …) is a
    // console-subsystem process; without this flag every synthesis flashes a
    // visible console in front of the GUI. Piped stdio still works.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd.env("VM_VOICE_TEXT_FILE", text_file.as_os_str());
    cmd.env("VM_VOICE_OUT", out.as_os_str());
    cmd.env("VM_VOICE_SPEED", in_.speed.to_string());
    cmd.env("VM_VOICE_PITCH", in_.pitch_semitones.to_string());
    // Profile + engine let the tool pick a voice / model (README contract);
    // the block's own dir lets `{block}/tool` args + env-only tools resolve.
    cmd.env("VM_VOICE_PROFILE", in_.profile.as_str());
    cmd.env("VM_VOICE_ENGINE", in_.engine.as_deref().unwrap_or(""));
    if let Some(bd) = &block {
        cmd.env("VM_VOICE_BLOCK_DIR", bd.as_os_str());
    }
    // CONVERSION source clip (RVC route): the tool reshapes this clip into
    // the target voice. Empty for a pure-TTS request.
    cmd.env("VM_VOICE_IN", in_.in_path.as_deref().unwrap_or(""));
    let res = cmd
        .status()
        .map_err(|e| format!("spawn {NAME} cmd backend: {e}"))?;
    if !res.success() {
        return Err(format!(
            "cmd backend {} exited {:?}",
            cfg.command,
            res.code()
        ));
    }
    // The tool wrote the wav itself; guard against a 0-byte "success".
    if out.metadata().map(|m| m.len()).unwrap_or(0) < 44 {
        return Err("cmd backend reported success but the output wav is empty".into());
    }
    // CONVERSION honesty: a TTS-only tool (SAPI/Piper) carries the source clip
    // through byte-for-byte. Detect that exact case and apply the profile's
    // model-free DSP preset (chipmunk/deep resampling, the same table as the
    // sine backend) so "convert into profile X" is audibly different from the
    // source. A real RVC tool's output is never byte-identical to its input,
    // so it is left untouched.
    if let Some(src) = in_.in_path.as_deref().filter(|s| !s.trim().is_empty()) {
        if same_bytes(Path::new(src), out) {
            let (rate, mono) = read_wav_16_mono(out).map_err(|e| format!("preset read: {e}"))?;
            let speed = pitch_for(&in_.profile, &cfg.pitch_table);
            if (speed - 1.0).abs() > 0.001 {
                let shaped = resample_by_speed(&mono, rate, speed);
                write_wav_16_mono(out, rate, &shaped).map_err(|e| format!("preset write: {e}"))?;
                let _ = writeln!(
                    std::io::stdout(),
                    "{NAME}: conversion was a byte-identical pass-through; applied DSP preset factor {speed} for profile {}", in_.profile
                );
            }
        }
    }
    Ok(())
}

/// True when both files exist and hold exactly the same bytes (the pass-
/// through detector for conversion honesty, see `synth_cmd`).
fn same_bytes(a: &Path, b: &Path) -> bool {
    let va = match std::fs::read(a) {
        Ok(v) => v,
        Err(_) => return false,
    };
    match std::fs::read(b) {
        Ok(vb) => va == vb,
        Err(_) => false,
    }
}

/// Minimal 16-bit mono PCM wav writer (no crates needed for a dev backend).
fn write_wav_16_mono(path: &Path, rate: u32, samples: &[i16]) -> std::io::Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let total = 36 + data_len;
    let mut buf: Vec<u8> = Vec::with_capacity(total as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&total.to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&rate.to_le_bytes());
    buf.extend_from_slice(&((rate as u32) * 2u32).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, buf)?;
    Ok(())
}

/// Minimal 16-bit PCM mono wav reader (no crates): returns (rate, mono
/// samples). Accepts 16-bit little-endian PCM; multi-channel mixes to mono.
/// Anything else (float, 8-bit, non-PCM) is a hard error with a hint —
/// the installer's RVC tools always hand us 16-bit PCM, so this covers the
/// whole modular contract with std only.
fn read_wav_16_mono(path: &Path) -> Result<(u32, Vec<i16>), String> {
    let buf =
        std::fs::read(path).map_err(|e| format!("read source wav {}: {e}", path.display()))?;
    if buf.len() < 44 {
        return Err(format!("{}: too small to be a wav ({} bytes)", path.display(), buf.len()));
    }
    let r32 = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    let r16 = |b: &[u8], i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    if &buf[0..4] != b"RIFF" || &buf[8..12] != b"WAVE" {
        return Err(format!("{}: not a RIFF/WAVE file", path.display()));
    }
    let mut i = 12usize;
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut data_off = 0usize;
    let mut data_len = 0usize;
    while i + 8 <= buf.len() {
        let cid = std::str::from_utf8(&buf[i..i + 4]).unwrap_or("");
        let clen = r32(&buf, i + 4) as usize;
        let cbody = i + 8;
        match cid {
            "fmt " => {
                if cbody + 16 > buf.len() {
                    break;
                }
                channels = r16(&buf, cbody + 2);
                rate = r32(&buf, cbody + 4);
                bits = r16(&buf, cbody + 14);
            }
            "data" => {
                data_off = cbody;
                data_len = clen.min(buf.len() - cbody);
            }
            _ => {}
        }
        if clen == 0 {
            break;
        }
        i = cbody + clen + (clen & 1); // chunks are word-aligned
    }
    if rate == 0 || data_off == 0 {
        return Err(format!("{}: missing fmt/data chunks", path.display()));
    }
    if bits != 16 {
        return Err(format!(
            "{}: this stand reads 16-bit PCM, the source is {bits}-bit (convert it first)",
            path.display()
        ));
    }
    let ch = if channels == 0 { 1 } else { channels as usize };
    let frames = (data_len / 2) / ch;
    if frames == 0 {
        return Err(format!("{}: no decodable frames", path.display()));
    }
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut sum = 0i32;
        for c in 0..ch {
            let idx = data_off + (f * ch + c) * 2;
            sum += i16::from_le_bytes([buf[idx], buf[idx + 1]]) as i32;
        }
        mono.push((sum / ch as i32) as i16);
    }
    Ok((rate, mono))
}

fn one() -> f64 {
    1.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-v") {
        println!("{}", version_line());
        return;
    }
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("{NAME}: stdin read failed");
        std::process::exit(1);
    }
    let in_ = match serde_json::from_str::<SynthIn>(input.trim()) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("{NAME}: invalid request JSON: {e}");
            std::process::exit(1);
        }
    };
    if in_.out_path.is_empty() {
        eprintln!("{NAME}: request missing outPath");
        std::process::exit(1);
    }
    let out = Path::new(&in_.out_path);
    let cfg = match load_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{NAME}: {e}");
            std::process::exit(1);
        }
    };
    let result = match cfg.backend.as_str() {
        "sine" => synth_sine(&in_, out, &cfg.pitch_table),
        "cmd" => synth_cmd(&cfg, &in_, out),
        other => Err(format!("unknown backend {other:?} (config: block-dir/config.json)")),
    };
    match result {
        Ok(()) => {
            let _ = writeln!(std::io::stdout(), "{NAME}: wrote {}", out.display());
        }
        Err(e) => {
            eprintln!("{NAME}: {e}");
            std::process::exit(1);
        }
    }
}
