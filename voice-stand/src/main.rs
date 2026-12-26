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
//!     `{"text","speed","pitchSemitones","outPath","profile","engine"}`
//!   The block writes a 16-bit PCM mono wav to `outPath` and exits 0.
//!   Any protocol/config error: exit 1 + a line on stderr.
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
//! `{cmd}` tokens: `{out}` wav path, `{text}` text (also written to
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
}

impl Default for BlockConfig {
    fn default() -> Self {
        Self {
            backend: default_backend(),
            command: String::new(),
            args: Vec::new(),
        }
    }
}

fn default_backend() -> String {
    "sine".into()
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

fn substitute(tok: &str, in_: &SynthIn, out: &Path) -> String {
    tok.replace("{out}", &out.to_string_lossy())
        .replace("{text}", &in_.text)
        .replace("{speed}", &in_.speed.to_string())
        .replace("{pitch}", &in_.pitch_semitones.to_string())
        .replace("{profile}", &in_.profile)
        .replace(
            "{engine}",
            in_.engine.as_deref().unwrap_or(""),
        )
}

/// Dev/pipeline backend: a 22 kHz sine wav whose length follows the text
/// (so timing/measurement flows through the graph realistically).
fn synth_sine(in_: &SynthIn, out: &Path) -> Result<(), String> {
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
        let env = t.min((frames as f64 - n as f64) / (RATE as f64 * 0.01)).max(0.0);
        // 10 ms fade in/out so the sine never clicks into the mix.
        let s = freq * t * std::f64::consts::TAU.sin() * 0.25 * env;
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
    let _ = std::fs::write(&text_file, &in_.text);
    let mut cmd = Command::new(&cfg.command);
    for a in &cfg.args {
        cmd.arg(substitute(a, in_, out));
    }
    cmd.env("VM_VOICE_TEXT_FILE", text_file.as_os_str());
    cmd.env("VM_VOICE_OUT", out.as_os_str());
    cmd.env("VM_VOICE_SPEED", in_.speed.to_string());
    cmd.env("VM_VOICE_PITCH", in_.pitch_semitones.to_string());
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
    Ok(())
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
        "sine" => synth_sine(&in_, out),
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
