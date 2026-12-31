# T1.5 — deterministic synchronization fixtures (spec §14.3).
#
# Regenerates `sync-ref.wav` + `sync-ref.mp4` under this directory. The
# audio is written sample-exact in Python (no ffmpeg filter guesswork), then
# muxed with a 48-frame @24fps testsrc video. Run from the repo root or pass
# -RepoRoot. Idempotent: overwrites the two fixtures.
# Repo root = two levels up from this script (media-samples/08-sync -> repo).
$RepoRoot = (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)).ToString()
$ffmpeg  = Join-Path $RepoRoot "src-tauri\binaries\ffmpeg-x86_64-pc-windows-msvc.exe"
$python  = "python"
$scriptDir = $PSScriptRoot
$ErrorActionPreference = "Stop"

# ── 1) sample-exact reference wav (Python) ──────────────────────────────────
# 44100 Hz mono 16-bit, 2.0 s (88200 samples):
#   beep A: 1000 Hz sine, 882 samples (20 ms), starting at sample 0   (t = 0.000 s)
#   beep B: 2000 Hz sine, 882 samples (20 ms), starting at sample 44100 (t = 1.000 s)
$py = @'
import math, struct, sys, wave
SR = 44100
TOTAL = 88200                       # 2.0 s
samples = [0.0] * TOTAL
def beep(start, freq, n, amp=0.5):
    for i in range(n):
        s = start + i
        if 0 <= s < TOTAL:
            samples[s] = amp * math.sin(2 * math.pi * freq * i / SR)
beep(0,     1000, 882)              # A @ t=0.0 s
beep(44100, 2000, 882)              # B @ t=1.0 s
buf = bytearray()
for v in samples:
    buf += struct.pack("<h", int(v * 32767))
with wave.open(sys.argv[1], "wb") as w:
    w.setnchannels(1); w.setsampwidth(2); w.setframerate(SR)
    w.writeframes(bytes(buf))
print("sync-ref.wav written: TOTAL=%d SR=%d" % (TOTAL, SR))
'@
$ErrorActionPreference = "Stop"
$outWav = Join-Path $scriptDir "sync-ref.wav"
$py | Out-File -FilePath (Join-Path $RepoRoot ".agnes-tmp\syncwav.py") -Encoding utf8
& $python (Join-Path $RepoRoot ".agnes-tmp\syncwav.py") $outWav

# ── 2) 48-frame @24fps testsrc video, muxed with the wav ────────────────────
# ffmpeg prints its version banner to stderr; in PS5.1 that becomes a
# NativeCommandError false-negative, so route the invocation through a native
# command block that swallows the banner and surfaces a real failure code.
$mp4 = Join-Path $scriptDir "sync-ref.mp4"
$ffmpegArgs = @("-y","-f","lavfi","-i","testsrc=size=320x240:rate=24:duration=2","-i",$outWav,"-shortest","-c:v","libx264","-pix_fmt","yuv420p","-c:a","aac","-b:a","96k","$mp4")
& cmd /c "`"$ffmpeg`" $($ffmpegArgs -join ' ') 2>nul"
if ($LASTEXITCODE -ne 0) { throw "ffmpeg mux failed ($LASTEXITCODE)" }
if (-not (Test-Path $mp4)) { throw "ffmpeg did not produce $mp4" }

Write-Host "sync-ref.mp4 written: 48 frames @ 24fps (2.0 s) + 44100 Hz mono beeps"
Write-Host "  beep A: 1000 Hz, sample 0..881     (t = 0.000 s .. 0.020 s)"
Write-Host "  beep B: 2000 Hz, sample 44100..44981 (t = 1.000 s .. 1.020 s)"
