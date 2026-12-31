# Media samples — one sample per pipeline stage

Real media pulled from the app's own pipeline output
(`~\VisionMachine\hi4\Projects\HM`), one file per **stage of the app**,
each small enough to commit (~2.7 MB total). Use them to test a specific
stage of the UI without running a full generation first.

All files were re-encoded by the repo's bundled ffmpeg (`-crf 28, 720p`)
except where noted. Regeneration is not bit-stable (x264/opus), so treat
the files themselves as the fixtures.

```
01-source/          → 02-reference/ → 03-pipe-video/ → 04-proxy/
                                                  ↓
05-session-video/  ← composed splices of 03
06-cut-source-audio/   imported audio on the Cut tab (waveform / fades)
07-voice/               the voice stand's three shapes: TTS out, RVC-converted out, mic recording
```

## Stages

| # | File | Stage it exercises | Notes |
|---|---|---|---|
| 01 | `01-source/user-keyframe.png` | **Keyframes row** — user-supplied image | Real owner upload from `Pipe 1/user-images/`. Drop it on the keyframes row; the i2v route takes it as first/last frame |
| 02 | `02-reference/subject-reference.jpg` | **Subject refs row** (S12) | Real AI-generated subject (1 MB png, downscaled to 720p jpg). The reference-mode media; also the img2img base |
| 03 | `03-pipe-video/pipe-1-shot-1.mp4` | **Generated pipe clip** | A real 6.6 s generated shot (fed, Pipe 1), re-encoded 720p silent. This is what "Compose final" splices |
| 04 | `04-proxy/pipe-1-shot-1.proxy.mp4` | **Preview derivative** (`.proxy.mp4` sibling) | The app's own low-res proxy (420×240, 103 KB) that thumbnails/playback load instead of the full clip |
| 05 | `05-session-video/session-composed.mp4` | **Session compose** (splice + audio) | The composed session video: 10.1 s, h264+aac. Target of "Compose session video" / the cut tab's video backbone |
| 06 | `06-cut-source-audio/bell-source.wav` | **Cut tab → "add source track"** | Real 16-bit mono 22.05 kHz audio (8 s) to import as an added sound lane — waveform decode, trim grips, fades all work off it |
| 07 | `07-voice/*.wav` + `*.webm` | **Voice stand**, all three I/O shapes | `tts-rasskazhatel-ru.wav` = SAPI TTS out (16-bit mono PCM, the block's contract); `converted-female-01.wav` = an RVC-converted lane; `recorded-mic.webm` = the webview MediaRecorder container (`save_voice_recording` + `ensure_pcm16_wav` transcode path) |

## Conventions

- 16-bit mono PCM wav @ 22050 Hz is the voice-block I/O contract — files in
  `07-voice/` follow it exactly.
- Video is 720p H.264 (the tier every seconds model pins to); the proxy is
  the app's own 420×240 derivative format.
- `incoming/` (gitignored) is the drop spot for larger owner-supplied
  clips — keep heavy personal material out of the repo, copy it in locally.
