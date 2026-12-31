# 08-sync — deterministic synchronization fixtures

Regenerable reference material for the Cut audio render tests
(spec §14.3, task T1.5). The whole point is **measured** sync: every
`compose_final_cut` test renders the film, then checks that a known
beep appears at a known master time — not just that the computed
offsets look right in a unit test.

## Files

| file | what it is | ground truth |
|---|---|---|
| `sync-ref.wav` | 44100 Hz mono 16-bit, 88200 samples (2.0 s), written sample-exact in Python | beep A: 1000 Hz sine, samples 0–881 (t 0.000–0.020 s); beep B: 2000 Hz sine, samples 44100–44981 (t 1.000–1.020 s) |
| `sync-ref.mp4` | 48 frames @ 24 fps (2.0 s) testsrc video muxed with `sync-ref.wav` | frame N covers master time `N/24 s`; audio stream carries the two beeps at the exact sample positions above |

## Regenerating

```powershell
# from the repo root (uses the bundled ffmpeg + python 3):
& media-samples\08-sync\generate-sync-fixtures.ps1
```

Idempotent — overwrites the two fixtures. Requires:
`src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe` and `python` on PATH.

## Why these shapes

- The wav is generated **sample-exactly in Python** (sine tables at
  44100 Hz), so the expected sample index of every beep is an integer,
  not an ffmpeg-filter approximation.
- The video is a trivial testsrc pattern: its *content* is irrelevant,
  only the frame count / fps / duration matter — the fixtures pin the
  master timeline (spec §5), not the pixels.
- Both files are tiny (≈ 190 KB total) so they stay committed; the
  owner's heavy clips remain in `01-source/../incoming/` (gitignored).
