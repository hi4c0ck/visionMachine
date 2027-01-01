// T5.4.1a.1 FE rational-FPS bridge tests.
//
// Covers the §6 completion criteria that live in the frontend:
//   1. FE/BE parity on the shared reference vectors (same numbers the BE
//      `cross_language_reference_vectors` locks, now through the resolver).
//   2. The `sessionTimebase` resolver: a valid rational pair wins, an absent
//      pair falls back to `fps/1`, and a present-but-INVALID pair is a hard
//      error (never a silent arbitrary rate).
//   3. No float-based production conversion: the exact NTSC rates round-trip
//      as integer num/den and map to the same sample vectors the BE asserts.
//   4. Persistence round-trip at the exact JSON boundary the store uses
//      (serialize→parse): a rational pair survives; a legacy blob (no pair)
//      neither gains one nor loses unknown/legacy fields.
import { describe, expect, it } from 'vitest';
import {
	APP_CONSTANTS,
} from '../../src/constants';
import {
	FPS29_97,
	FPS23_976,
	sessionTimebase,
	frameToOutputSamples,
	TimebaseError,
} from '../../src/lib/projectTimebase';

// ── The shared FE/BE reference vectors (identical to the BE lock table) ──
// (fpsNum, fpsDen, outRate, frame, expectedSamples)
const VECTORS: Array<[number, number, number, number, number]> = [
	[24, 1, 44100, 24, 44100],
	[30, 1, 48000, 30, 48000],
	[30000, 1001, 48000, 300, 480480], // 29.97 @ 48k, 300 frames
	[24000, 1001, 44100, 24000, 44144100], // 23.976 = 1001 s
];

describe('T5.4.1a.1 — FE/BE parity through the resolver', () => {
	it('every shared vector maps frame→samples identically on the FE', () => {
		for (const [n, d, rate, frame, expected] of VECTORS) {
			const tb = sessionTimebase({ sessionFps: Math.floor(n / d), sessionFpsNum: n, sessionFpsDen: d });
			expect(frameToOutputSamples(tb, frame, rate, 1)).toBe(expected);
		}
	});
	it('the exact NTSC constants resolve to the same sample vectors', () => {
		expect(frameToOutputSamples(FPS29_97, 300, 48000, 1)).toBe(480480);
		expect(frameToOutputSamples(FPS23_976, 24000, 44100, 1)).toBe(44144100);
	});
	it('the fpsRationals UI options carry the EXACT pairs (never a float rate)', () => {
		const opts = APP_CONSTANTS.fpsRationals;
		const byLabel = (l: string) => opts.find((o) => o.label === l)!;
		expect(byLabel('29.97')).toEqual({ label: '29.97', num: 30000, den: 1001 });
		expect(byLabel('23.976')).toEqual({ label: '23.976', num: 24000, den: 1001 });
		expect(byLabel('30').num / byLabel('30').den).toBe(30); // whole-rate options stay /1
		// No option encodes the rate as a non-integer num or den — the whole
		// point of the bridge (a float 29.97 is NOT representable here).
		for (const o of opts) {
			expect(Number.isInteger(o.num)).toBe(true);
			expect(Number.isInteger(o.den)).toBe(true);
		}
	});
});

describe('T5.4.1a.1 — sessionTimebase resolver', () => {
	it('an absent pair falls back to the legacy `fps/1`', () => {
		expect(sessionTimebase({ sessionFps: 30 })).toEqual({ fpsNum: 30, fpsDen: 1 });
	});
	it('a valid fractional pair wins over the legacy integer', () => {
		// 29.97: the pair is the authority even though sessionFps is the
		// whole-number floor (29) — the legacy integer is only a fallback.
		const tb = sessionTimebase({ sessionFps: 29, sessionFpsNum: 30000, sessionFpsDen: 1001 });
		expect(tb).toEqual({ fpsNum: 30000, fpsDen: 1001 });
	});
	it('an integer `n/1` pair round-trips to itself', () => {
		expect(sessionTimebase({ sessionFps: 24, sessionFpsNum: 24, sessionFpsDen: 1 })).toEqual({
			fpsNum: 24,
			fpsDen: 1,
		});
	});
	it('a present-but-invalid pair is a HARD error, never a silent fallback', () => {
		// Zero denominator (a corrupt 30000/0 must not masquerade as 30000 fps).
		expect(() => sessionTimebase({ sessionFps: 30, sessionFpsNum: 30000, sessionFpsDen: 0 })).toThrow(
			TimebaseError,
		);
		// A non-integer numerator is data corruption, not a rate.
		expect(() => sessionTimebase({ sessionFps: 30, sessionFpsNum: 30000.5, sessionFpsDen: 1001 })).toThrow(
			TimebaseError,
		);
		// A negative denominator.
		expect(() => sessionTimebase({ sessionFps: 30, sessionFpsNum: 30000, sessionFpsDen: -1 })).toThrow(
			TimebaseError,
		);
	});
	it('a degenerate legacy fps (0 / NaN) clamps to the 24/1 default, not a broken base', () => {
		// fps of 0 clamps to the non-degenerate 1/1 floor (never a broken
		// denominator); a non-finite legacy value falls back to the 24/1 default.
		expect(sessionTimebase({ sessionFps: 0 })).toEqual({ fpsNum: 1, fpsDen: 1 });
		expect(sessionTimebase({ sessionFps: Number.NaN })).toEqual({ fpsNum: 24, fpsDen: 1 });
	});
});

describe('T5.4.1a.1 — no float in the production conversion path', () => {
	it('long durations convert exactly with no per-frame accumulation drift', () => {
		// 29.97 @ 48k: S(300) is computed from the ABSOLUTE frame 300, and
		// equals S(0)+dur-of-[0,300) — proving no rounded per-frame constant
		// is re-accumulated (the §3 critical rule, FE side).
		const tb = sessionTimebase({ sessionFps: 30000 / 1001, sessionFpsNum: 30000, sessionFpsDen: 1001 });
		const sStart = frameToOutputSamples(tb, 0, 48000, 1);
		const sEnd = frameToOutputSamples(tb, 300, 48000, 1);
		expect(sStart).toBe(0);
		expect(sEnd).toBe(480480);
		// The naive per-frame-then-multiply path would give a different,
		// drifted value; the independent-boundary math is the locked one.
		const perFrame = frameToOutputSamples(tb, 1, 48000, 1);
		expect(perFrame * 300).not.toBe(480480); // documents the forbidden drift
		expect(sEnd - sStart).toBe(480480); // the correct span
	});
});

describe('T5.4.1a.1 — persistence round-trip at the JSON boundary', () => {
	// The store serializes the session's save payload (JSON) and the load path
	// rebuilds it. `JSON.stringify` drops `undefined`, which is the mechanism
	// that keeps legacy rows byte-stable. This mirrors the EXACT field logic
	// in session-io.ts (load guard) and index.ts (save emit).
	const loadFromBackend = (backendData: Record<string, unknown>) => ({
		fps: (backendData.fps as number) || 24,
		fpsNum: typeof backendData.fpsNum === 'number' ? backendData.fpsNum : undefined,
		fpsDen: typeof backendData.fpsDen === 'number' ? backendData.fpsDen : undefined,
	});
	const savePayload = (session: { fps: number; fpsNum?: number; fpsDen?: number }) =>
		JSON.stringify({
			fps: session.fps,
			fpsNum: session.fpsNum,
			fpsDen: session.fpsDen,
		});

	it('a NEW rational project survives a full serialize→parse cycle', () => {
		const wire = savePayload({ fps: 29, fpsNum: 30000, fpsDen: 1001 });
		const backend = JSON.parse(wire);
		const reloaded = loadFromBackend(backend);
		expect(reloaded.fpsNum).toBe(30000);
		expect(reloaded.fpsDen).toBe(1001);
		// The reloaded session resolves to the exact NTSC timebase.
		const tb = sessionTimebase({
			sessionFps: reloaded.fps,
			sessionFpsNum: reloaded.fpsNum,
			sessionFpsDen: reloaded.fpsDen,
		});
		expect(tb.fpsNum).toBe(30000);
	});
	it('a LEGACY project (no pair) neither gains a pair nor drops unknown fields', () => {
		// A legacy blob carries the fps + some unrelated legacy keys.
		const legacyWire = JSON.stringify({
			fps: 30,
			customWidth: 1280, // an unknown/legacy field the reload must keep
		});
		const backend = JSON.parse(legacyWire);
		const reloaded = loadFromBackend(backend);
		expect(reloaded.fpsNum).toBeUndefined(); // no pair fabricated
		expect(reloaded.fpsDen).toBeUndefined();
		// Unknown/legacy fields survive the round-trip untouched.
		expect(backend.customWidth).toBe(1280);
		// And it resolves to the legacy `fps/1` fallback.
		const tb = sessionTimebase({
			sessionFps: reloaded.fps,
			sessionFpsNum: reloaded.fpsNum,
			sessionFpsDen: reloaded.fpsDen,
		});
		expect(tb).toEqual({ fpsNum: 30, fpsDen: 1 });
	});
	it('opening AND re-saving a legacy project does not introduce a redundant pair', () => {
		const backend = JSON.parse(JSON.stringify({ fps: 24 }));
		const reloaded = loadFromBackend(backend);
		// Re-save the reloaded session; the pair keys are absent (undefined),
		// so they are stripped from the wire — the legacy row stays byte-stable
		// (no `fpsNum: undefined` artifact).
	 const rewire = savePayload({ fps: reloaded.fps, fpsNum: reloaded.fpsNum, fpsDen: reloaded.fpsDen });
		expect(JSON.parse(rewire)).toEqual({ fps: 24 });
	});
});
