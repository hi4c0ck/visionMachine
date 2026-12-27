# VisionMachine modular voice block

The external half of the voice stand: an **independent binary** with its own
runtime (Piper / RVC / whatever) that the app discovers and shells out to.
The app binary does not rebuild when the model or backend is swapped.

## Contract (locked by tests on both sides)

- `vision-voice-engine --version` → `vision-voice-engine v0.1.0 [backend:<name>]`
- No arguments + JSON on stdin:
  `{"text","speed","pitchSemitones","outPath","inPath","profile","engine"}`
  → write the wav to `outPath`, exit code 0.
  `inPath` = `null` → pure TTS (synthesize from `text`);
  `inPath` = a wav path → **CONVERSION** (reshape that clip into the
  target voice — the RVC route, audio in → audio out).
- App-side resolver order:
  `vision-voice-engine(.exe)` next to the app executable →
  `VM_VOICE_ENGINE_PATH` → `$PATH`.

## Backends (`voice-block/config.json` next to the binary, or `VM_VOICE_BLOCK_DIR`)

```json
{"backend":"sine"}
```
The default dev backend: pure tone (TTS) / honest audio pass-through
(conversion), no dependencies. The pipeline is verified end-to-end; the
sound is a placeholder until a real runtime is installed.

```json
{"backend":"cmd","command":"piper","args":["--model","m.onnx","--output","{out}","--text-file","{text}"]}
```
Any external tool (a TTS synthesizer **or** a RVC converter): the argv
placeholders are `{out}` `{in}` `{text}` `{speed}` `{pitch}` `{profile}`
`{engine}` (`{in}` = the conversion source clip, empty for pure TTS). The
tool also receives the same values as environment variables
`VM_VOICE_IN` / `VM_VOICE_TEXT_FILE` / `VM_VOICE_OUT` / `VM_VOICE_SPEED`
/ `VM_VOICE_PITCH` (the installer's RVC tool reads `VM_VOICE_IN` +
`VM_VOICE_OUT`). The tool's exit code is the block's exit code.

## Build

```
cargo build --release
# → target/release/vision-voice-engine.exe
```

Place the binary next to `vision-machine.exe` (or set
`VM_VOICE_ENGINE_PATH` in the app's settings), and the stand
automatically picks it up on the next app startup.

## Switching to a real RVC converter (no rebuild)

The ship default is `voice-block/config.json` = `sine` (dev tone, keeps the
pipeline green). To use a real conversion runtime, the owner's installer drops
its tool + models into `voice-block/` and the owner copies the ready template:

```
copy voice-block\config.rvc.example.json voice-block\config.json
# …then fill command + args (or env-only args) in config.json…
```

The template pre-wires the `cmd` backend with `{in}`/`{out}`/`{speed}`/`{pitch}`/
`{profile}` argv placeholders AND the `VM_VOICE_IN`/`VM_VOICE_OUT`/… env pair, so
either a flag-based tool or an env-reading script works. Restart the app; the
stand re-probes the block with `--version` and the recorded-voice lane's
“convert” button now reshapes the source clip through the real runtime.

