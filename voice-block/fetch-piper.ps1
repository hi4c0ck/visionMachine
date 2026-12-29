# fetch-piper.ps1 — one-time download of the Russian Piper voices into
# voice-block\voices\ (local-only; the dir is gitignored and is NEVER staged
# into the build — the tiny variant stays model-free).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File fetch-piper.ps1
#
# Voices (ru_RU, medium quality, ~63 MB each from Hugging Face
# rhasspy/piper-voices): denis, dmitri, irina, natasha, ruslan.
# piper-tts.py maps: female-01->natasha, male-01->denis, skuf-ru->ruslan,
# default (rasskazhatel-ru)->irina. dmitri is extra for manual experiments.
#
# Resilient: each file retries up to 3x with a long timeout and resumes any
# partial download by starting fresh (HuggingFace LFS has no range here).
# A single voice failing does NOT abort the others — the script finishes,
# reports which are complete, and the probe only tests voices that exist.
$ErrorActionPreference = 'Stop'

$repo = $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($repo)) { $repo = (Get-Location).Path }
$voices = Join-Path $repo 'voices'
New-Item -ItemType Directory -Path $voices -Force | Out-Null
$names = @('denis', 'irina', 'natasha', 'ruslan', 'dmitri')  # required-first order
$required = @('denis', 'irina', 'natasha', 'ruslan')
$retries = 3
$timeoutSec = 120

function Get-File { param([string]$url, [string]$dst)
    for ($i = 1; $i -le $retries; $i++) {
        try {
            Write-Host ("    attempt " + $i + " -> " + (Split-Path $dst -Leaf))
            Invoke-WebRequest -Uri $url -OutFile $dst -UseBasicParsing -TimeoutSec $timeoutSec
            $sz = (Get-Item $dst).Length
            $min = if ($dst -like '*.json') { 1000 } else { 1000000 }
            if ($sz -ge $min) { return $true }
            Write-Host ("    short file (" + $sz + " bytes), retrying")
        } catch {
            Write-Host ("    attempt " + $i + " failed: " + $_.Exception.Message)
        }
        Remove-Item $dst -Force -ErrorAction SilentlyContinue
    }
    return $false
}

$complete = @()
foreach ($n in $names) {
    Write-Host ("voice " + $n)
    foreach ($f in @("ru_RU-$n-medium.onnx", "ru_RU-$n-medium.onnx.json")) {
        $url = "https://huggingface.co/rhasspy/piper-voices/resolve/main/ru/ru_RU/$n/medium/$f"
        $dst = Join-Path $voices $f
        if (Test-Path $dst -PathType Leaf) {
            $sz = (Get-Item $dst).Length
            $min = if ($f -like '*.json') { 1000 } else { 1000000 }
            if ($sz -ge $min) { Write-Host ("    skip (present) " + $f); continue }
            Remove-Item $dst -Force
        }
        if (-not (Get-File $url $dst)) {
            Write-Host ("    GAVE UP on " + $f + " (will retry next run)")
        }
    }
}

# Which voices are actually usable now?
foreach ($n in $names) {
    $onnx = Join-Path $voices ("ru_RU-$n-medium.onnx")
    $cfg  = Join-Path $voices ("ru_RU-$n-medium.onnx.json")
    if ((Test-Path $onnx) -and (Test-Path $cfg)) { $complete += $n }
}
Write-Host ("complete voices: " + ($(if ($complete) { $complete -join ', ' } else { '(none yet)' })))

# Probe a voice that exists, to prove piper really synthesizes speech.
$probeVoice = $complete | Select-Object -First 1
if ($probeVoice) {
    $probe = Join-Path $voices '.probe.wav'
    $probeTxt = Join-Path $voices '.probe.txt'
    Set-Content -LiteralPath $probeTxt -Value 'Пайпер работает' -Encoding UTF8
    $env:VM_VOICE_TEXT_FILE = $probeTxt
    $env:VM_VOICE_OUT = $probe
    $env:VM_VOICE_SPEED = '1.0'
    $env:VM_VOICE_PITCH = '0'
    $env:VM_VOICE_PROFILE = 'rasskazhatel-ru'   # default -> irina; override to a present one:
    $env:VM_VOICE_PROFILE = switch ($probeVoice) {
        'denis'   { 'male-01' }
        'natasha' { 'female-01' }
        'ruslan'  { 'skuf-ru' }
        default    { 'rasskazhatel-ru' }
    }
    $env:VM_VOICE_IN = ''
    $env:VM_VOICE_BLOCK_DIR = $repo
    & python (Join-Path $repo 'piper-tts.py') 2>&1
    $rc = $LASTEXITCODE
    if ($rc -eq 0 -and (Test-Path $probe)) {
        $sz = (Get-Item $probe).Length
        Write-Host ("probe ok: " + $sz + " bytes of real Piper speech (" + $probeVoice + ").")
        Remove-Item $probe, $probeTxt -Force
    } else {
        Write-Host ("probe FAILED for " + $probeVoice + " (exit " + $rc + ")")
    }
} else {
    Write-Host "no complete voice yet - run fetch-piper.ps1 again to finish the downloads."
}
Write-Host "piper voices staged into $voices (gitignored, never bundled)."
