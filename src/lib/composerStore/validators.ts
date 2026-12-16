// Frame validation utilities for composer timeline
// Encapsulates 8n+1 rule logic

import { snapTo8, snapTo8nPlus1, getMaxFrames, frameGridForModel, fitFramesToGrid } from '$lib/frameMath';
import { defaultResolutionFor } from '$lib/resolutionPresets';
import type { PipeRow, SessionData, TagType } from '$types';
import { TAG_SPECIFICATIONS } from '$types';

// ── Constants ─────────────────────────────────────────────────────────────────

const MIN_SEGMENT_SPAN = 8;

// ── Validation Functions ──────────────────────────────────────────────────────

/**
 * Clamp a pipe length to the selected model's grid (when an id is given),
 * otherwise run the byte-identical legacy 8n+1 path. Every catalog model
 * without `frameGrid` resolves to the default grid, so omitting the id and
 * passing any legacy model id produce exactly the same value.
 */
export function validatePipeLength(frames: number, resolution: string, modelId?: string): number {
  const maxFrames = getMaxFrames(resolution);
  if (modelId) {
    return fitFramesToGrid(frames, frameGridForModel(modelId), maxFrames);
  }
  const MIN_LENGTH = 41; // 8*5+1 = 41
  const snapped = snapTo8nPlus1(frames);
  return Math.max(MIN_LENGTH, Math.min(snapped, maxFrames));
}

export function validateSegmentFrames(
  start: number,
  end: number,
  maxSegmentEnd: number,
): { snapped: [number, number]; valid: boolean; errors: string[] } {
  const errors: string[] = [];
  let snappedStart = snapTo8(start);
  let snappedEnd = snapTo8(end);

  // Snap to valid boundaries
  if (snappedStart < 0) {
    snappedStart = 0;
    errors.push('frameStart cannot be negative');
  }
  if (snappedEnd > maxSegmentEnd) {
    snappedEnd = maxSegmentEnd;
    errors.push(`frameEnd exceeds max (${maxSegmentEnd})`);
  }
  if (snappedEnd - snappedStart < MIN_SEGMENT_SPAN) {
    errors.push(`minimum segment span is ${MIN_SEGMENT_SPAN} frames`);
    // Try to fix by expanding
    if (snappedStart === snappedEnd) {
      snappedEnd = Math.min(snappedStart + MIN_SEGMENT_SPAN, maxSegmentEnd);
    }
  }

  return { snapped: [snappedStart, snappedEnd], valid: errors.length === 0, errors };
}

/**
 * Validate tag frames against parent segment bounds.
 */
export function validateTagFrames(
  start: number,
  end: number,
  parentStart: number,
  parentEnd: number,
  maxSegmentEnd: number,
): { snapped: [number, number]; valid: boolean; errors: string[] } {
  const errors: string[] = [];
  let snappedStart = snapTo8(start);
  let snappedEnd = snapTo8(end);

  // Clamp to parent bounds
  if (snappedStart < parentStart) {
    snappedStart = parentStart;
    errors.push('Tag start cannot be before parent segment start');
  }
  if (snappedEnd > parentEnd) {
    snappedEnd = parentEnd;
    errors.push('Tag end cannot be after parent segment end');
  }
  if (snappedEnd <= snappedStart) {
    errors.push('Tag end must be greater than start');
    snappedEnd = Math.max(snappedStart + MIN_SEGMENT_SPAN, snappedEnd);
  }
  if (snappedEnd > maxSegmentEnd) {
    snappedEnd = snapTo8(maxSegmentEnd);
    errors.push('Tag end exceeds pipe max frame');
  }

  return { snapped: [snappedStart, snappedEnd], valid: errors.length === 0, errors };
}

export function validateKeyframeFrame(
  frame: number,
  maxFrame: number,
): { snapped: number; valid: boolean; errors: string[] } {
  const errors: string[] = [];
  let snapped = snapTo8(frame);

  if (snapped < 0) {
    snapped = 0;
    errors.push('frame cannot be negative');
  }
  if (snapped > maxFrame) {
    snapped = snapTo8(maxFrame);
    errors.push(`frame exceeds pipe length (${maxFrame})`);
  }

  return { snapped, valid: errors.length === 0, errors };
}

// Bug batch nov19 (item 3, RC2): ONE range source for Q/C across the tools
// panel, the settings defaults, and the session modal — the modal used to
// offer Q 1–50 / C 1–30 while the store clamped 5–30 / 0.5–15, so the wire
// and the panel disagreed. Every Q/C input consumes these constants.
export const Q_RANGE = { min: 5, max: 30, step: 1 } as const;
export const C_RANGE = { min: 0.5, max: 15, step: 0.5 } as const;

export function validateQValue(qValue: number): number {
  return Math.max(Q_RANGE.min, Math.min(Q_RANGE.max, qValue));
}

export function validateCValue(cValue: number): number {
  return Math.max(C_RANGE.min, Math.min(C_RANGE.max, cValue));
}

/**
 * Return the next free Pipe-N ordinal that does not collide with any
 * existing pipe name. Walks forward past any ordinals already taken by
 * user-renamed pipes. Used when a new pipe (add or duplicate) is appended
 * to a session pipe list, so the copy of Pipe 1 becomes Pipe 2, and a
 * copy of Pipe 2 becomes Pipe 3, etc. - instead of cascading copy suffixes.
 */
export function nextFreePipeName(pipes: ReadonlyArray<{ name?: string }>): string {
  const taken = new Set(pipes.map((p) => p.name));
  let n = pipes.length + 1;
  while (taken.has(`Pipe ${n}`)) n += 1;
  return `Pipe ${n}`;
}

export function reindexPipes(pipes: any[]): void {
  pipes.forEach((p: any, i: number) => {
    p.orderIndex = i;
  });
}

/**
 * Normalize a raw (legacy or freshly-mapped) pipe into a valid PipeRow:
 * guarantees required arrays exist, required scalar fields have defaults,
 * and frame ranges are clamped into the pipe's own frame space. Prevents
 * "cannot read properties of undefined" crashes when the user re-enters an
 * app whose on-disk session data predates a data-shape change.
 */
/**
 * Normalize a raw (legacy or partial) session into a valid SessionData:
 * session-level scalars get defaults so the tools-panel selects (FPS etc.)
 * never render empty, `pipes` is guaranteed to be an array, and every pipe
 * is normalized. Composes normalizePipe — safe to run in place on any
 * session object (store hydration, localStorage legacy data, backend maps).
 */
export function normalizeSession(
  session: SessionData,
  onMediaModeCoerced?: (pipeName: string) => void,
): SessionData {
  if (!session.name) session.name = 'Session';
  if (!Array.isArray(session.pipes)) session.pipes = [];
  for (const pipe of session.pipes) normalizePipe(pipe, onMediaModeCoerced);
  if (!Number.isFinite(session.fps) || (session.fps as number) <= 0) session.fps = 24;
  // Missing resolution defaults to the orientation's generation preset
  // (placeholder — provider settings will own these values later).
  if (!session.resolution) session.resolution = defaultResolutionFor(session.orientation) ?? '720p';
  if (!session.orientation) session.orientation = 'horizontal';
  if (session.orientation !== 'horizontal' && session.orientation !== 'vertical' && session.orientation !== 'square') {
    session.orientation = 'horizontal';
  }
  // 0012: crop / custom target size defaults for legacy rows.
  if (!session.cropMode) session.cropMode = 'center';
  session.customWidth = Number.isFinite(session.customWidth as number) ? (session.customWidth as number) : null;
  session.customHeight = Number.isFinite(session.customHeight as number) ? (session.customHeight as number) : null;
  // 0012: video aspect-ratio override — keep only a non-empty string, else null
  // (a legacy/absent value must reset the shaper to the orientation default).
  session.videoRatio =
    typeof session.videoRatio === 'string' && session.videoRatio.trim() ? session.videoRatio.trim() : null;
  if (session.totalGeneratedFrames === undefined || session.totalGeneratedFrames === null) {
    session.totalGeneratedFrames = 0;
  }
  return session;
}

export function normalizePipe(
  pipe: PipeRow,
  onMediaModeCoerced?: (pipeName: string) => void,
): PipeRow {
  // Ensure structural arrays exist (legacy sessions may lack them).
  if (!Array.isArray(pipe.keyframes)) pipe.keyframes = [];
  if (!Array.isArray(pipe.subjectReferences)) pipe.subjectReferences = [];
  if (!Array.isArray(pipe.elements)) pipe.elements = [];

  // Required scalars with sane defaults.
  if (!Number.isFinite(pipe.lengthFrames) || pipe.lengthFrames < 41) {
    pipe.lengthFrames = pipe.lengthFrames && pipe.lengthFrames > 1 ? Math.round(pipe.lengthFrames) : 241;
  }
  if (!Number.isFinite(pipe.qValue)) pipe.qValue = 18;
  if (!Number.isFinite(pipe.cValue)) pipe.cValue = 7;
  if (pipe.orderIndex === undefined || pipe.orderIndex === null) pipe.orderIndex = 0;
  if (pipe.id === undefined || pipe.id === null || pipe.id === '') {
    pipe.id = crypto.randomUUID();
  }
  if (!pipe.name) pipe.name = 'Pipe';
  // Media mode (docs/agnes-model-catalog.md, Q7): 'keyframes' / 'reference'
  // / 'text' are valid locks; legacy pipes default to 'keyframes'. A present
  // but UNKNOWN stored value coerces back to 'keyframes' and is REPORTED via
  // onMediaModeCoerced so the UI can toast it instead of swallowing it
  // silently (guide §P1.9). Absent values just default — not a coercion.
  const rawMode = pipe.mediaMode as unknown;
  if (rawMode !== 'reference' && rawMode !== 'text' && rawMode !== 'keyframes') {
    pipe.mediaMode = 'keyframes';
    if (rawMode !== undefined && rawMode !== null && rawMode !== '') {
      onMediaModeCoerced?.(pipe.name || 'Pipe');
    }
  }

  // Ensure each element has a valid id so keys/stores don't get 'undefined'.
  for (const el of pipe.elements as any[]) {
    if (!el.id) el.id = crypto.randomUUID();
    if (el.tag === 'timeline') {
      if (!Array.isArray(el.segments)) el.segments = [];
      for (const seg of el.segments) {
        if (!seg.id) seg.id = crypto.randomUUID();
        if (!Number.isFinite(seg.frameStart)) seg.frameStart = 0;
        if (!Number.isFinite(seg.frameEnd)) seg.frameEnd = pipe.lengthFrames - 1;
        if (seg.frameStart < 0) seg.frameStart = 0;
        if (seg.frameEnd > pipe.lengthFrames - 1) seg.frameEnd = pipe.lengthFrames - 1;
        if (!Array.isArray(seg.tags)) seg.tags = [];
        for (const tag of seg.tags) {
          if (!tag.id) tag.id = crypto.randomUUID();
          // Tag ranges must stay within the parent segment and the pipe.
          if (!Number.isFinite(tag.frameStart) || tag.frameStart < seg.frameStart) tag.frameStart = seg.frameStart;
          if (!Number.isFinite(tag.frameEnd) || tag.frameEnd > Math.min(seg.frameEnd, pipe.lengthFrames - 1)) tag.frameEnd = seg.frameEnd;
          if (tag.frameEnd <= tag.frameStart) tag.frameEnd = Math.min(tag.frameStart + 8, seg.frameEnd);
          if (tag.spec === undefined || tag.spec === null) tag.spec = TAG_SPECIFICATIONS[tag.tag as TagType];
        }
      }
    } else if (el.tag === 'global_style' || el.tag === 'sound') {
      if (!Number.isFinite(el.frameStart) || el.frameStart < 0) el.frameStart = 0;
      if (!Number.isFinite(el.frameEnd) || el.frameEnd > pipe.lengthFrames - 1) el.frameEnd = pipe.lengthFrames - 1;
      if (el.enabled === undefined || el.enabled === null) el.enabled = true;
      // Prompt fallback: a legacy global element may carry only `value`.
      if (el.tag === 'global_style' && el.prompt === undefined && el.value !== undefined && el.value !== null) {
        el.prompt = String(el.value);
      }
    }
  }

  // Keyframe frames within pipe bounds.
  for (const kf of pipe.keyframes) {
    if (!Number.isFinite(kf.frame) || kf.frame < 0) kf.frame = 0;
    if (kf.frame > pipe.lengthFrames - 1) kf.frame = pipe.lengthFrames - 1;
    if (!kf.id) kf.id = crypto.randomUUID();
    if (!Number.isFinite(kf.slotIndex)) kf.slotIndex = 1;
    if (!kf.status) kf.status = 'pending';
    // Drop empty-string preview fields so stale data doesn't render as
    // a broken local-path chip after the media file has been removed.
    if (kf.previewRemoteUrl === '') delete kf.previewRemoteUrl;
    if (kf.previewLocalPath === '') delete kf.previewLocalPath;
  }

  // Subject-ref frame ranges within pipe bounds.
  for (const ref of pipe.subjectReferences) {
    if (!ref.id) ref.id = crypto.randomUUID();
    if (!ref.imageUrl) ref.imageUrl = '';
    if (ref.visible === undefined) ref.visible = true;
    if (ref.useFrames && (ref.frameStart !== undefined || ref.frameEnd !== undefined)) {
      if (!Number.isFinite(ref.frameStart) || ref.frameStart === undefined || ref.frameStart < 0) ref.frameStart = 0;
      if (!Number.isFinite(ref.frameEnd) || ref.frameEnd === undefined) ref.frameEnd = pipe.lengthFrames - 1;
      if (ref.frameEnd! > pipe.lengthFrames - 1) ref.frameEnd = pipe.lengthFrames - 1;
      if (ref.frameEnd! <= ref.frameStart!) ref.frameEnd = ref.frameStart! + 8;
    }
  }

  return pipe;
}
