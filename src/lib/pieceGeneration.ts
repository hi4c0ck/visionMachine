// Standalone single-piece image generation (keyframe / subject modal
// "Generate" button) + on-disk piece history.
//
// Mirrors the per-pipe `start_generation` flow's spec resolution (the
// frontend resolves the image-model spec from the catalog and hands it to
// Rust as a wire-safe mirror; Rust owns the HTTP + secrets + download).
// Unlike the full-pipe run, this fires ONE image POST and writes the
// artifact into the piece's OWN append-only history tree
// (`<session>/<pipe>/pieces/<kind>/<refId>/`), so regenerating never
// erases a previous generation.

import { invoke, isTauri } from '@tauri-apps/api/core';
import { resolveModelSpec } from '$lib/settings';
import { getSettings, getProfileId } from '$lib/settings/store';
import type { ModelSpec } from '$types';

export type PieceKind = 'keyframe' | 'subject';

/** One on-disk generation of a piece (newest last in the manifest). */
export interface PieceHistoryEntry {
  ts: number;
  model: string;
  seed?: number | null;
  prompt?: string | null;
  localPath: string;
  remoteUrl?: string | null;
}

export interface PieceGenerationResult {
  localPath: string;
  remoteUrl: string | null;
  historyPath: string;
  pieceDir: string;
}

export interface PieceGenerationInput {
  sessionId: string;
  pipeId: string;
  /** The piece's stable reference id (keyframe id / subject ref id). */
  refId: string;
  kind: PieceKind;
  /** Piece image preset: "txt2img" | "img2img" (the modal's mode). */
  imageType?: string;
  prompt: string;
  referenceUrl?: string;
  seed?: number | null;
  /** This-run image-model override. Absent = the profile's default. */
  imageModel?: string;
}

/**
 * Generate one piece's image standalone. Resolves the image-model spec on the
 * frontend (same catalog the generate modal uses), then invokes the backend
 * command which shapes the request, downloads the artifact into the piece's
 * append-only history tree, and appends a manifest line.
 */
export async function generatePiece(input: PieceGenerationInput): Promise<PieceGenerationResult> {
  const spec = resolveModelSpec('image', input.imageModel, getSettings().providers.image?.verified);
  const imageSpec: ModelSpec | undefined = spec?.spec;
  const raw = await invoke('generate_piece_image', {
    input: {
      sessionId: input.sessionId,
      pipeId: input.pipeId,
      refId: input.refId,
      kind: input.kind,
      imageType: input.imageType ?? null,
      prompt: input.prompt,
      referenceUrl: input.referenceUrl ?? null,
      seed: input.seed ?? null,
      profileId: getProfileId() ?? null,
      imageSpec: imageSpec ?? null,
    },
  }) as unknown as PieceGenerationResult;
  return raw;
}

/** List a piece's on-disk generation history, newest first. */
export async function listPieceHistory(
  sessionId: string,
  pipeId: string,
  refId: string,
  kind: PieceKind,
): Promise<PieceHistoryEntry[]> {
  if (!isTauri()) return [];
  const raw = await invoke('list_piece_history', {
    input: { sessionId, pipeId, refId, kind },
  });
  return Array.isArray(raw) ? (raw as PieceHistoryEntry[]) : [];
}

/** Indices of the two panes in the A/B history compare (S16): A = the
 *  generation currently saved on the record (matched by local path, else
 *  remote URL, else newest), B = the strip selection (else newest). */
export interface ComparePanes {
  a: number | null;
  b: number | null;
}

export function comparePanes(
  entries: PieceHistoryEntry[],
  savedLocal: string,
  savedRemote: string,
  bIdx: number | null,
): ComparePanes {
  if (entries.length === 0) return { a: null, b: null };
  let a = entries.findIndex(
    (e) => (savedLocal !== '' && e.localPath === savedLocal) || (savedRemote !== '' && e.remoteUrl === savedRemote),
  );
  if (a < 0) a = 0;
  const b = bIdx !== null && bIdx >= 0 && bIdx < entries.length ? bIdx : 0;
  return { a, b };
}

/** One enumerable image artifact in a session (from the browser command). */
export interface SessionImageEntry {
  /** Absolute on-disk path (read back via the media-root guards). */
  localPath: string;
  /** Human pipe name ("" for a session-level file with no pipe owner). */
  pipeName: string;
  /** Owning pipe id ("" when unknown / session-level). */
  pipeId: string;
  /** "piece" | "user" | "task" | "other". */
  sourceKind: string;
  /** Human label ("Keyframe slot 2 · txt2img", "Subject 3 · img2img", …). */
  label: string;
  /** 1-based generation ordinal within a piece's history (0 for non-piece). */
  generationNo: number;
  mtimeMs: number;
  sizeBytes: number;
}

/**
 * Enumerate every image artifact in the session's media tree, newest-first.
 * Backs the "browse session images" affordance: pick any previously generated
 * / extracted / user-picked image and drop it into the current piece.
 */
export async function listSessionImages(sessionId: string): Promise<SessionImageEntry[]> {
  if (!isTauri()) return [];
  const raw = await invoke('list_session_images', { input: { sessionId } });
  return Array.isArray(raw) ? (raw as SessionImageEntry[]) : [];
}
