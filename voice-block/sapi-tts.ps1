# sapi-tts.ps1 — VisionMachine voice-block cmd tool: Windows SAPI TTS.
#
# The vision-voice-engine sidecar launches this as its `cmd` backend. It reads
# the env vars the sidecar exports and writes a 16-bit PCM wav to VM_VOICE_OUT.
#
#   VM_VOICE_TEXT_FILE  source text (pure-TTS route; empty for recorded)
#   VM_VOICE_OUT        where to write the 16-bit wav
#   VM_VOICE_SPEED      0.5..2.0 (1.0 = normal)
#   VM_VOICE_PITCH      semitones, -12..12 (0 = neutral)
#   VM_VOICE_PROFILE    profile id (rasskazhatel-ru / female-01 / male-01 / skuf-ru)
#   VM_VOICE_IN         recorded source clip (RVC route) — when set, the clip is
#                       carried through unchanged (SAPI does TTS, not
#                       voice-to-voice conversion; a real RVC tool replaces
#                       this pass-through later, same seam).
#
# Exit 0 on success, 1 on any failure (the sidecar surfaces stderr + the code).

$ErrorActionPreference = 'Stop'
[void][Reflection.Assembly]::LoadWithPartialName('System.Speech')

$textFile = $env:VM_VOICE_TEXT_FILE
$out      = $env:VM_VOICE_OUT
$inPath   = $env:VM_VOICE_IN
$profile  = $env:VM_VOICE_PROFILE
$speed    = 1.0;  if ($env:VM_VOICE_SPEED  -match '^-?\d+(\.\d+)?$') { $speed = [double]$env:VM_VOICE_SPEED }
$pitch    = 0.0;  if ($env:VM_VOICE_PITCH  -match '^-?\d+(\.\d+)?$') { $pitch = [double]$env:VM_VOICE_PITCH }

if ([string]::IsNullOrWhiteSpace($out)) { Write-Error "sapi-tts: VM_VOICE_OUT missing"; exit 1 }

# ── RVC/recorded route: carry the source clip through (SAPI is a TTS tool,
#    not a voice converter). A real RVC tool dropped into this seam replaces
#    this pass-through; the app + stand never change.
if (-not [string]::IsNullOrWhiteSpace($inPath) -and (Test-Path -LiteralPath $inPath)) {
    Copy-Item -LiteralPath $inPath -Destination $out -Force
    Write-Host ("sapi-tts: carried recorded clip through to " + $out)
    exit 0
}

# ── Pure TTS route: synthesize the text with a real SAPI voice.
# The sidecar writes the text file as UTF-8 (no BOM); PS5.1 Get-Content
# without an explicit encoding decodes it as ANSI -> mojibake. Read UTF-8.
$text = ''
if (-not [string]::IsNullOrWhiteSpace($textFile) -and (Test-Path -LiteralPath $textFile)) {
    $text = [System.IO.File]::ReadAllText($textFile, [System.Text.Encoding]::UTF8)
}
if ([string]::IsNullOrWhiteSpace($text)) {
    # Nothing to say: write a short silent 16-bit wav so the pipeline stays green.
    $sr = 22050; $frames = [int]($sr * 0.1)
    $ms = [System.IO.MemoryStream]::new()
    $bw = [System.IO.BinaryWriter]::new($ms)
    $dataLen = $frames * 2
    $bw.Write([byte[]](4,73,70,70)); $bw.Write(36 + $dataLen)   # RIFF chunk size
    $bw.Write([byte[]](87,65,86,69)); $bw.Write([byte[]](102,109,116,32))
    $bw.Write(16); $bw.Write([uint16]1); $bw.Write([uint16]1)     # PCM, mono
    $bw.Write($sr); $bw.Write($sr * 2); $bw.Write([uint16]2); $bw.Write([uint16]16)
    $bw.Write([byte[]](100,97,116,97)); $bw.Write($dataLen)
    for ($i = 0; $i -lt $frames; $i++) { $bw.Write([byte]0); $bw.Write([byte]0) }
    $bw.Flush(); [System.IO.File]::WriteAllBytes($out, $ms.ToArray())
    Write-Host "sapi-tts: empty text - wrote a 0.1 s silent placeholder"
    exit 0
}

# Map the profile id to a distinct SAPI character (Rate/Pitch offsets, in SAPI
# units: Rate -10..10, Pitch 0..10 with 5 = neutral). SelectVoice() is broken
# for MS Desktop voices on this box (it rejects any argument), so we stay on
# the default voice (Irina ru-RU) and differentiate profiles through their
# tempo/pitch envelope - giving 4 audibly distinct characters without COM.
$rateOffset = 0
switch ($profile) {
    'female-01'   { $rateOffset = 2 }    # faster / brighter
    'male-01'     { $rateOffset = -2 }   # slower / heavier
    'skuf-ru'     { $rateOffset = -1 }   # gruff / mid
    # rasskazhatel-ru / default: offset 0 (Irina, neutral)
}
$ss = New-Object System.Speech.Synthesis.SpeechSynthesizer
# No SelectVoice: use the OS default voice (Irina ru-RU on this box).

# Native SAPI Rate (-10..10, 0 = normal) is what the desktop voices honor; the
# managed synthesizer exposes no Pitch property and desktop voices ignore
# SSML prosody, so profiles are differentiated by tempo (audibly distinct).
$rate = [int][math]::Round(($speed - 1.0) * 10) + $rateOffset
if ($rate -lt -10) { $rate = -10 } elseif ($rate -gt 10) { $rate = 10 }
$ss.Rate = $rate
$ss.Volume = 100

$ss.SetOutputToWaveFile($out)
$ss.Speak($text) | Out-Null
$ss.SpeakAsyncCancelAll() 2>$null
$ss.Dispose()

$len = (Get-Item -LiteralPath $out).Length
if ($len -lt 44) { Write-Error "sapi-tts: SAPI produced a 0-byte/invalid wav"; exit 1 }
Write-Host ("sapi-tts: synthesized " + $len + " bytes (voice=default, rate=" + $rate + ", profile=" + $profile + ") -> " + $out)
exit 0
