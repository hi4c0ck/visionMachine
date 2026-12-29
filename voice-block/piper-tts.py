# piper-tts.py — VisionMachine voice-block cmd tool: Piper TTS (offline, CPU).
#
# The vision-voice-engine sidecar launches this as its `cmd` backend. It reads
# the env vars the sidecar exports, picks a bundled Russian Piper voice from
# the local model cache, and writes a 16-bit PCM wav to VM_VOICE_OUT.
#
#   VM_VOICE_TEXT_FILE  source text (pure-TTS route; empty for recorded)
#   VM_VOICE_OUT        where to write the 16-bit wav
#   VM_VOICE_SPEED      0.5..2.0 (1.0 = normal) -> Piper --length-scale 1/speed
#   VM_VOICE_PITCH      semitones — Piper has no pitch axis; logged + ignored
#   VM_VOICE_PROFILE    profile id -> Russian voice map below
#   VM_VOICE_IN         recorded source clip (RVC route) — when set and the
#                       file exists, it is carried through unchanged (Piper
#                       is a text synthesizer, not a voice converter; a real
#                       RVC tool replaces this pass-through later, same seam)
#   VM_VOICE_BLOCK_DIR  the block dir (models live in <block>\voices\)
#
# Piper + models are NOT part of the app or the build (the tiny variant stays
# model-free): `pip install piper-tts` once on the machine, then run
#   powershell -File fetch-piper.ps1
# to download the ru_RU voices into voice-block\voices\ (gitignored).
#
# Piper itself is driven through its CLI (`python -m piper`): the flags
# (-m model, -i input, -f output, --length-scale) are stable across piper
# 1.0..1.3 where the in-process Python API is not.
#
# Exit 0 on success, 1 on any failure (the sidecar surfaces stderr + the code).

import os
import subprocess
import sys

# ── Block env protocol (exported by vision-voice-engine's synth_cmd) ───────
block = os.environ.get("VM_VOICE_BLOCK_DIR", "").strip()
out = os.environ.get("VM_VOICE_OUT", "").strip()
in_path = os.environ.get("VM_VOICE_IN", "").strip()
text_file = os.environ.get("VM_VOICE_TEXT_FILE", "").strip()
profile = os.environ.get("VM_VOICE_PROFILE", "rasskazhatel-ru").strip()
speed = os.environ.get("VM_VOICE_SPEED", "1.0").strip() or "1.0"
pitch = os.environ.get("VM_VOICE_PITCH", "0").strip() or "0"

if not out:
    print("piper-tts: VM_VOICE_OUT missing")
    sys.exit(1)

# ── RVC/recorded route: carry the source clip through unchanged. ─────────
if in_path and os.path.exists(in_path):
    with open(in_path, "rb") as src, open(out, "wb") as dst:
        dst.write(src.read())
    print(f"piper-tts: carried recorded clip through to {out}")
    sys.exit(0)

# ── Pure TTS route: text -> Piper Russian voice. ──────────────────────────
if not text_file or not os.path.exists(text_file):
    print("piper-tts: no text file and no recorded clip — nothing to do")
    sys.exit(0)

# profile -> voice (ru_RU). 4 bank profiles -> 4 distinct real voices:
#   irina (f, warm narrator) / natasha (f, bright) / denis (m, clean) /
#   ruslan (m, deep). female-01 -> natasha, male-01 -> denis, skuf -> ruslan.
voice = {
    "female-01": "natasha",
    "male-01": "denis",
    "skuf-ru": "ruslan",
}.get(profile, "irina")

try:
    speed_f = float(speed)
except ValueError:
    speed_f = 1.0
# Piper length-scale: smaller = faster. 1.0/speed keeps "speed" semantics.
length_scale = max(0.5, min(2.0, 1.0 / speed_f if speed_f > 0 else 1.0))
if pitch not in ("0", "0.0"):
    print(f"piper-tts: note: pitch {pitch} st not supported by Piper — ignored")

# Voices dir candidates (models are local-only, gitignored, never bundled):
#   1. VM_PIPER_VOICES_DIR   explicit owner override (e.g. point the running
#                            sidecar at the repo's downloaded voices)
#   2. <VM_VOICE_BLOCK_DIR>/voices   the block dir the sidecar resolved
#   3. <this script>/voices          the repo copy, when the script is run
#                                     straight from voice-block/
voices_dir = None
_cands = []
if os.environ.get("VM_PIPER_VOICES_DIR", "").strip():
    _cands.append(os.environ["VM_PIPER_VOICES_DIR"].strip())
if block:
    _cands.append(os.path.join(block, "voices"))
_cands.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "voices"))
for _c in _cands:
    if os.path.isdir(_c):
        voices_dir = _c
        break

model = os.path.join(voices_dir or "<missing>", f"ru_RU-{voice}-medium.onnx")
if not os.path.exists(model):
    print(
        f"piper-tts: model not found: {model}\n"
        f"  candidates tried: " + "; ".join(_cands) + "\n"
        f"  run once:  powershell -NoProfile -ExecutionPolicy Bypass -File fetch-piper.ps1\n"
        f"  (downloads the ru_RU voices into voice-block\\voices\\; local-only, gitignored)"
    )
    sys.exit(1)

# Drive piper via its CLI (stable across piper 1.0..1.3; the in-process API
# differs between them). Text goes through -i, output wav through -f.
cmd = [
    sys.executable, "-m", "piper",
    "-m", model,
    "-i", text_file,
    "-f", out,
    "--length-scale", f"{length_scale:.3f}",
]
res = subprocess.run(cmd, capture_output=True, text=False)
if res.returncode != 0:
    err = res.stderr.decode("utf-8", "replace") if res.stderr else ""
    print(f"piper-tts: piper CLI failed (exit {res.returncode})")
    for line in err.splitlines()[-8:]:
        print("  piper: " + line)
    sys.exit(1)

size = os.path.getsize(out) if os.path.exists(out) else 0
if size < 44:
    print("piper-tts: Piper produced a 0-byte/invalid wav")
    sys.exit(1)
print(f"piper-tts: synthesized {size} bytes with ru_RU-{voice}-medium (length_scale={length_scale:.2f}, profile={profile}) -> {out}")
sys.exit(0)
