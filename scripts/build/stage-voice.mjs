#!/usr/bin/env node
// Stage the modular voice block sidecar (vision-voice-engine) into
// src-tauri/binaries/vision-voice-engine-<target-triple> BEFORE the tauri
// build, run by the runner when the `bundled-voice` cargo feature is set.
//
// Unlike ffmpeg this is a LOCAL build (no download, no cache, no hash pins):
// the block is a tiny std-only crate in `voice-stand/` of this repo, so
// staging = `cargo build --release` (cached when up to date) + copy the
// binary into the Tauri sidecar staging name. Tauri's bundle.externalBin
// (tauri.super.conf.json / tauri.voice.conf.json) then ships it next to the
// app exe, where the voice stand's resolver (`voice_stand.rs`) picks it up
// on startup — exactly the ffmpeg two-variant pattern:
//
//   tiny   (default)   : no voice feature, no sidecar — the block is
//                        resolved from $PATH / VM_VOICE_ENGINE_PATH / exe dir
//                        when the owner places one (or not at all -> the
//                        honest silent placeholder).
//   voice  (--features bundled-voice)     : this script stages + bundles the
//                        block sidecar.
//   super  (--features bundled-ffmpeg,bundled-voice)
//                        : both sidecars in one ship.

import { chmodSync, copyFileSync, existsSync, mkdirSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const binariesDir = process.env.VOICE_STAGING_DIR || path.join(root, 'src-tauri', 'binaries');

// ── Target triple resolution (same order as fetch-ffmpeg.mjs) ───────────────
function hostTriple() {
  if (process.platform === 'win32') {
    return process.arch === 'x64'
      ? 'x86_64-pc-windows-msvc'
      : process.arch === 'arm64'
        ? 'aarch64-pc-windows-msvc'
        : 'i686-pc-windows-msvc';
  }
  if (process.platform === 'darwin') {
    return process.arch === 'arm64' ? 'aarch64-apple-darwin' : 'x86_64-apple-darwin';
  }
  return process.arch === 'arm64'
    ? 'aarch64-unknown-linux-gnu'
    : 'x86_64-unknown-linux-gnu';
}

function resolveTarget(explicit) {
  if (explicit) return explicit;
  if (process.env.TARGET_TRIPLE) return process.env.TARGET_TRIPLE;
  return hostTriple();
}

function sidecarName(target) {
  const ext = target.includes('windows') ? '.exe' : '';
  return `vision-voice-engine-${target}${ext}`;
}

/// Guard: a real block build is a real executable (PE/ELF), not a 0-byte
/// placeholder or a broken copy — the ffmpeg assertRealBinary analog.
function assertRealBinary(filePath) {
  const st = statSync(filePath);
  if (st.size < 10_000) {
    throw new Error(
      `staged voice block ${filePath} is only ${st.size} bytes — ` +
        `the voice-stand build failed or produced nothing. Check the cargo output above.`,
    );
  }
}

function buildBlock() {
  const blockDir = path.join(root, 'voice-stand');
  const isWin = process.platform === 'win32';
  console.log(`[stage-voice] building the voice-stand block (${isWin ? 'cargo build --release' : 'cargo build --release'})…`);
  const res = spawnSync('cargo', ['build', '--release', '--manifest-path', path.join(blockDir, 'Cargo.toml')], {
    stdio: 'inherit',
    cwd: root,
    shell: isWin, // cargo is a .cmd shim on Windows
  });
  if (res.status !== 0) {
    throw new Error(`voice-stand block build failed (exit ${res.status})`);
  }
}

// The block dir (config.json + tooling, e.g. voice-block/sapi-tts.ps1) lives
// NEXT TO THE SIDEcar exe, not the app exe: the sidecar's block_dir() resolver
// checks current_exe().parent()/voice-block after the VM_VOICE_BLOCK_DIR override.
// Tauri's externalBin ships only the .exe, so stage the directory explicitly into
// the release dir (where the sidecar resolves its block in dev/test).
function stageBlockDir() {
  const src = path.join(root, 'voice-block');
  if (!existsSync(src)) {
    console.log('[stage-voice] no voice-block/ source dir - skipping (pure binary sidecar, sine default).');
    return;
  }
  const destDir = path.join(root, 'src-tauri', 'target', 'release', 'voice-block');
  mkdirSync(destDir, { recursive: true });
  for (const f of readdirSync(src)) {
    if (!statSync(path.join(src, f)).isFile()) continue;
    copyFileSync(path.join(src, f), path.join(destDir, f));
    console.log(`[stage-voice] staged block file → ${path.relative(root, path.join(destDir, f))}`);
  }
}

function stageForTarget(target, { throwOnNoBlock = true } = {}) {
  buildBlock();
  const isWin = target.includes('windows');
  const src = path.join(root, 'voice-stand', 'target', 'release', isWin ? 'vision-voice-engine.exe' : 'vision-voice-engine');
  if (!existsSync(src)) {
    if (throwOnNoBlock) throw new Error(`block binary missing after build: ${src}`);
    return;
  }
  mkdirSync(binariesDir, { recursive: true });
  const dest = path.join(binariesDir, sidecarName(target));
  copyFileSync(src, dest);
  assertRealBinary(dest);
  stageBlockDir();
  if (!isWin && process.platform !== 'win32') {
    // Non-Windows sidecars are launched directly; keep the exec bit. A
    // Windows cross-build target ships to Windows where the bit is meaningless,
    // and a Windows host cannot chmod a Windows-targeted binary anyway.
    chmodSync(dest, 0o755);
  }
  console.log(`[stage-voice] staged block → ${path.relative(root, dest)} (${statSync(dest).size} bytes)`);
}

async function main() {
  const target = resolveTarget(process.argv[2]);
  console.log(`[stage-voice] target triple: ${target} (sidecar name: ${sidecarName(target)})`);
  await stageForTarget(target, { throwOnNoBlock: false });
}

export async function stageVoiceIfEnabled({ root: _root, features, target } = {}) {
  if (!features || !String(features).includes('bundled-voice')) {
    console.log('[stage-voice] bundled-voice feature not set — skipping block stage (tiny variant).');
    return;
  }
  await stageForTarget(resolveTarget(target));
}

if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  main().catch((e) => {
    console.error(`[stage-voice] ${e.message}`);
    process.exit(1);
  });
}
