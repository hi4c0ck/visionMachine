// User-sourced image assets: locally-picked img2img bases + the extracted
// last frame of a previous pipe's last-gen video.
//
// Both surface a base64 `data:` URI, which the modal stores in the EXISTING
// image fields (keyframe `imageSrc`, img2img `referenceUrl`, subject
// `imageUrl`). The provider engine already accepts `data:` URIs
// (`assert_media_fetchable` whitelists `data:` alongside http(s)), so these
// are provider-ready with zero engine/shaper changes. A durable copy is also
// persisted under the pipe's `user-images/` dir (append-only, keyed by ref /
// task id) so the media tree keeps the bytes independent of the source file.

import { invoke, isTauri } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';

export interface ReadUserImageResult {
  dataUri: string;
  mimeType: string;
  /** Durable copy under the pipe's user-images dir (absent when the session
   *  has no resolvable media root — the data URI still carries the image). */
  localPath?: string;
  /** 0012 D4: source image dimensions (absent when the header is
   *  unrecognized — the original bytes are used as-is). */
  imageWidth?: number;
  imageHeight?: number;
  /** 0012 D4: set when the larger side exceeded the API's input cap and the
   *  image was preemptively downscaled; the data URI / persisted copy carry
   *  the RESIZED bytes, and these are the new dims. */
  resizedToWidth?: number;
  resizedToHeight?: number;
}

export interface ExtractLastFrameResult {
  dataUri: string;
  mimeType: string;
  localPath: string;
  /** Human name of the pipe the frame came from (tooltip / toast). */
  sourcePipeName: string;
}

/** Result of `download_remote_image`: a durable local copy of a remote image
 *  plus the original URL / MIME. The remote is kept intact on the record —
 *  cloud models keep using it; the local path is the local-engine fallback. */
export interface DownloadRemoteImageResult {
  localPath: string;
  remoteUrl: string;
  mimeType: string;
}

/** The persisted generated-preview pair (shared shape for keyframes and
 *  subject refs). Kept here so the pure pairing rule has one home. */
export interface RemoteLocalPreview {
  previewLocalPath?: string;
  previewRemoteUrl?: string;
}

/** Open the native image file picker. Returns the picked path, or null when
 *  the user cancels or we are not in a Tauri context (browser/E2E). */
export async function pickImageFile(): Promise<string | null> {
  if (!isTauri()) return null;
  try {
    const selected = await open({
      multiple: false,
      directory: false,
      filters: [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp'] }],
    });
    return typeof selected === 'string' && selected.trim().length > 0 ? selected : null;
  } catch {
    return null;
  }
}

/** Read a picked image file into a base64 `data:` URI (+ a persisted copy). */
export async function readUserImage(
  sessionId: string,
  pipeId: string,
  refId: string,
  filePath: string,
): Promise<ReadUserImageResult> {
  return invoke<ReadUserImageResult>('read_user_image', {
    input: { sessionId, pipeId, refId, filePath },
  });
}

/** Extract the last frame of the PREVIOUS pipe's last-gen video as a data URI. */
export async function extractPipeLastFrame(
  sessionId: string,
  pipeId: string,
): Promise<ExtractLastFrameResult> {
  return invoke<ExtractLastFrameResult>('extract_pipe_last_frame', {
    input: { sessionId, pipeId },
  });
}

/** Download a durable local copy of a remote (http/https) image. The Rust lane
 *  command writes the bytes into the session media tree and returns the local
 *  path; the ORIGINAL remote URL is returned alongside it and must stay on the
 *  record so cloud models keep using the source the user actually pasted. */
export async function downloadRemoteImage(
  sessionId: string,
  pipeId: string,
  refId: string,
  remoteUrl: string,
): Promise<DownloadRemoteImageResult> {
  return invoke<DownloadRemoteImageResult>('download_remote_image', {
    input: { sessionId, pipeId, refId, remoteUrl },
  });
}

/** Best-effort download: NEVER throws. A dead CDN must cost the user the
 *  keyframe/subject, so callers get `undefined` and save with the URL instead.
 *  The fetcher is injected so this rule stays pure and unit-testable. */
export async function bestEffortLocalCopy(
  remoteUrl: string,
  fetchLocalPath: () => Promise<string | undefined>,
): Promise<string | undefined> {
  void remoteUrl; // keeps the call-site intent explicit in the signature
  try {
    const local = await fetchLocalPath();
    return local?.trim() ? local : undefined;
  } catch {
    return undefined;
  }
}

/** Pure preview-pair update: keep the ORIGINAL remote URL (cloud models keep
 *  using it) and add the downloaded local copy for local engines. An existing
 *  non-empty remote is never overwritten or cleared; a missing one is seeded
 *  from the http(s) source URL. A failed download (`localPath` undefined)
 *  leaves the local side untouched, so confirm can still save with the URL. */
export function withRemoteLocalCopy(
  httpSourceUrl: string,
  localPath: string | undefined,
  current: RemoteLocalPreview = {},
): RemoteLocalPreview {
  const next: RemoteLocalPreview = { ...current };
  const remote = httpSourceUrl.trim();
  if (remote && !(next.previewRemoteUrl ?? '').trim()) next.previewRemoteUrl = remote;
  if ((localPath ?? '').trim()) next.previewLocalPath = localPath;
  return next;
}

/** True only for http(s) sources — `data:` URIs and local paths already carry
 *  their bytes and never need a remote download. */
export function isHttpUrl(value: string): boolean {
  return /^https?:\/\//i.test(value.trim());
}

// ── Drag-and-drop import (S12, guide §P0.4) ────────────────────────────────
// Dropped files arrive as File objects (no path needed): bytes are read in
// JS and stored as a data: URI, which the engine already accepts. Unlike
// the picker flow there is no Rust-side resize/durable copy in v1 — the
// data URI IS the stored record (same field the picker flow fills).

export const DROPPABLE_IMAGE_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'] as const;

export function isDroppableImageType(type: string): boolean {
  return (DROPPABLE_IMAGE_TYPES as readonly string[]).includes(type.toLowerCase());
}

/** Image files carried by a drag/drop transfer (non-image drops ignored). */
export function imageFilesFromTransfer(
  transfer: { files?: ArrayLike<File> } | null | undefined,
): File[] {
  if (!transfer?.files) return [];
  return Array.from(transfer.files).filter((f) => isDroppableImageType(f.type ?? ''));
}

/** Read a dropped File into a base64 `data:` URI (chunked btoa). */
export async function fileToDataUri(file: File): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = '';
  const CHUNK = 0x8000;
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return `data:${file.type || 'image/png'};base64,${btoa(binary)}`;
}
