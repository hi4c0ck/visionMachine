// T5.3.0a/0b — Project Timebase (frontend mirror of src-tauri/src/project_timebase.rs).
//
// ONE canonical editing coordinate: a whole Project Frame on the project's
// exact rational fps `fpsNum / fpsDen` (never a float-seconds value). Audio
// samples belong to the SOURCE material and to the PLAYBACK output only; both
// are derived from Project Frames with integer math and a single documented
// round-half-up policy. Every boundary is computed independently from its
// absolute Project position — a samples-per-frame value is NEVER pre-rounded
// and re-accumulated (see tests/unit/projectTimebase.test.ts).
//
// Numeric domain: all values are exact JS integers (< 2^53). The BE uses i128
// (a wider intermediate); the FE/BE parity tests cover every vector both sides
// assert, so any drift in the shared math fails in BOTH suites.

/** Validation/overflow error codes — mirror of the BE `TimebaseError` enum. */
export type TimebaseErrorCode =
	| 'zeroFpsDenominator'
	| 'invalidFps'
	| 'negativeFrame'
	| 'invertedRange'
	| 'invalidSourceRange'
	| 'overflow';

/** A timebase/validation error carrying its stable machine code. */
export class TimebaseError extends Error {
	readonly code: TimebaseErrorCode;
	constructor(code: TimebaseErrorCode, detail: string) {
		super(detail);
		this.name = 'TimebaseError';
		this.code = code;
	}
}

/** The canonical Project timebase: the exact rational fps `fpsNum / fpsDen`. */
export interface ProjectTimebase {
	fpsNum: number;
	fpsDen: number;
}

/** Build a timebase, validating the rational fps is well-formed. */
export function newTimebase(fpsNum: number, fpsDen: number): ProjectTimebase {
	if (!Number.isInteger(fpsNum) || !Number.isInteger(fpsDen)) {
		throw new TimebaseError('invalidFps', 'fps must be integer num/den');
	}
	if (fpsDen === 0) throw new TimebaseError('zeroFpsDenominator', 'fpsDen must be > 0');
	if (fpsNum === 0) throw new TimebaseError('invalidFps', 'fpsNum must be > 0');
	return { fpsNum, fpsDen };
}

/** Common project bases — the exact rationals (never a float approximation). */
export const FPS24: ProjectTimebase = { fpsNum: 24, fpsDen: 1 };
export const FPS25: ProjectTimebase = { fpsNum: 25, fpsDen: 1 };
export const FPS30: ProjectTimebase = { fpsNum: 30, fpsDen: 1 };
/** NTSC 29.97 = 30000/1001 (never the float 29.97). */
export const FPS29_97: ProjectTimebase = { fpsNum: 30000, fpsDen: 1001 };
/** NTSC 23.976 = 24000/1001. */
export const FPS23_976: ProjectTimebase = { fpsNum: 24000, fpsDen: 1001 };

/** A session's fps as read off the wire: the legacy integer `fps` plus the
 *  optional canonical rational pair (`fpsNum`/`fpsDen`). The pair, when
 *  present and valid, is the authority; otherwise the integer `fps` is the
 *  `fps/1` fallback. This mirrors the backend `ComposerConfig` resolver. */
export interface SessionFps {
	sessionFps: number;
	sessionFpsNum?: number;
	sessionFpsDen?: number;
}

/**
 * Resolve the canonical project timebase for a session (the FE mirror of the
 * backend `ComposerConfig::effective_fps_pair` + the T5.3 `ProjectTimebase`
 * contract). Rules:
 *
 *   - a PRESENT valid pair (integer, num > 0, den > 0) wins — the CUT time
 *     authority (29.97 = 30000/1001, 23.976 = 24000/1001, or an integer
 *     `n/1`).
 *   - an ABSENT pair falls back to `sessionFps / 1` (the legacy integer).
 *   - a PRESENT-but-INVALID pair is a HARD error (never a silent arbitrary
 *     rate) — a corrupt pair must not masquerade as a working fps.
 *
 * `sessionFps` is clamped to `>= 1` exactly like the store's validator, so a
 * 0/NaN legacy value degrades to the 24/1 default rather than a degenerate
 * timebase. Returns the strict cube type (validates the result too).
 */
export function sessionTimebase(input: SessionFps): ProjectTimebase {
	const legacyNum = Math.max(1, Math.floor(Number.isFinite(input.sessionFps) ? input.sessionFps : 24));
	const { sessionFpsNum: num, sessionFpsDen: den } = input;
	const hasPair = num !== undefined || den !== undefined;
	if (!hasPair) {
		// Legacy: `fps / 1`.
		return newTimebase(legacyNum, 1);
	}
	// A present pair must be a fully well-formed rational; partial/invalid
	// pairs are data corruption, not a fallback case.
	if (
		typeof num !== 'number' ||
		typeof den !== 'number' ||
		!Number.isInteger(num) ||
		!Number.isInteger(den) ||
		num <= 0 ||
		den <= 0
	) {
		throw new TimebaseError('invalidFps', `invalid rational fps pair (${num}/${den}) — a corrupt pair is not a valid fallback`);
	}
	return newTimebase(num, den);
}

/** A half-open `[startFrame, endFrame)` Project placement range. */
export interface FrameRange {
	startFrame: number;
	endFrame: number;
}

/** Validate a non-negative, non-inverted half-open range. */
export function newFrameRange(startFrame: number, endFrame: number): FrameRange {
	if (startFrame < 0 || endFrame < startFrame) {
		throw new TimebaseError('invertedRange', `range [${startFrame}, ${endFrame}) is inverted`);
	}
	return { startFrame, endFrame };
}

/** Whole Project Frames in the range (0 when start === end). */
export function rangeDurationFrames(r: FrameRange): number {
	return r.endFrame - r.startFrame;
}

/** The source material's own time base (NOT the editing unit): samples + rate. */
export interface SourceRange {
	startSample: number;
	endSample: number;
	sampleRate: number;
}

/**
 * Validate a SOURCE range. Strictly `end > start`: a zero-sample source range
 * carries no material (contrast an empty `[x, x)` placement, which is a
 * legitimate editor state).
 */
export function newSourceRange(startSample: number, endSample: number, sampleRate: number): SourceRange {
	if (sampleRate <= 0 || startSample < 0 || endSample <= startSample) {
		throw new TimebaseError('invalidSourceRange', 'source range must be non-empty at a positive rate');
	}
	return { startSample, endSample, sampleRate };
}

/** Whole samples in the source range (exact; the source's own base). */
export function sourceRangeDurationSamples(r: SourceRange): number {
	return r.endSample - r.startSample;
}

/** A derived playback position: a Project frame mapped to an output sample. */
export interface PlaybackPosition {
	projectFrame: number;
	outputSample: number;
	/** Whole-Hz numerator the position is denominated against (den is outRateDen). */
	outputSampleRate: number;
}

// ── exact integer helpers ────────────────────────────────────────────────────

const INT_MAX = 2 ** 53; // JS exact-integer bound (the BE i128 is wider).

/** Checked multiply of two exact integers; throws `overflow` at the bound. */
function checkedMul(a: number, b: number): number {
	const r = a * b;
	if (!Number.isSafeInteger(r)) throw new TimebaseError('overflow', `multiply ${a} * ${b} overflowed`);
	return r;
}

/**
 * Round-half-up for `num / den`, `den > 0`, `num >= 0` (0.5 rounds UP).
 * THE single documented rounding policy for every Project→sample boundary.
 */
export function roundHalfUpDiv(num: number, den: number): number {
	if (den <= 0) throw new TimebaseError('overflow', 'roundHalfUpDiv: denominator must be positive');
	const q = Math.floor(num / den);
	const r = num % den;
	return 2 * r >= den ? q + 1 : q;
}

// ── transforms ──────────────────────────────────────────────────────────────

/**
 * `S(F) = roundHalfUp(F * fpsDen * rateNum / (fpsNum * rateDen))`.
 * Each call computes from the ABSOLUTE frame — never from a per-frame delta.
 * `outRateDen === 0` is read as 1 (BE parity); a zero output rate yields 0.
 */
export function frameToOutputSamples(
	tb: ProjectTimebase,
	frame: number,
	outRateNum: number,
	outRateDen: number,
): number {
	if (!Number.isInteger(frame)) throw new TimebaseError('negativeFrame', 'frame must be a whole Project Frame');
	if (frame < 0) throw new TimebaseError('negativeFrame', `frame ${frame} is negative`);
	const rateDen = outRateDen === 0 ? 1 : outRateDen;
	const numerator = checkedMul(checkedMul(frame, tb.fpsDen), outRateNum);
	const denominator = checkedMul(tb.fpsNum, rateDen);
	if (denominator === 0) return 0; // a zero output rate produces a silent stream.
	if (numerator >= INT_MAX) throw new TimebaseError('overflow', 'sample position exceeded the integer domain');
	return roundHalfUpDiv(numerator, denominator);
}

/**
 * A half-open `[start, end)` range → `(S_start, S_end, S_dur)` output samples,
 * each boundary computed INDEPENDENTLY from its absolute frame; `S_dur` is
 * `S_end - S_start`, never a sum of rounded per-frame deltas.
 */
export function rangeToOutputSamples(
	tb: ProjectTimebase,
	r: FrameRange,
	outRateNum: number,
	outRateDen: number,
): { startSample: number; endSample: number; durationSamples: number } {
	const s = frameToOutputSamples(tb, r.startFrame, outRateNum, outRateDen);
	const e = frameToOutputSamples(tb, r.endFrame, outRateNum, outRateDen);
	return { startSample: s, endSample: e, durationSamples: e - s };
}

/** Map a Project frame to its output-sample position (the Playback Timeline). */
export function fromProjectFrame(
	tb: ProjectTimebase,
	projectFrame: number,
	outRateNum: number,
	outRateDen: number,
): PlaybackPosition {
	return {
		projectFrame,
		outputSample: frameToOutputSamples(tb, projectFrame, outRateNum, outRateDen),
		outputSampleRate: outRateNum,
	};
}
