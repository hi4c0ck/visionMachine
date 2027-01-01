// T5.3.0b FE mirror + FE/BE parity proof for src/lib/projectTimebase.ts.
// These vectors are the SAME numbers the BE asserts in
// src-tauri/src/project_timebase.rs (`cross_language_reference_vectors`):
// identical (fpsNum, fpsDen, rate, frame) → samples pairs on both sides.
// If the frontend ever rounds a samples-per-frame constant and accumulates
// it, `longTimelineNoAccumulation` fails HERE and in the BE suite together.
import { describe, expect, it } from 'vitest';
import {
	roundHalfUpDiv,
	newTimebase,
	newFrameRange,
	newSourceRange,
	rangeDurationFrames,
	sourceRangeDurationSamples,
	frameToOutputSamples,
	rangeToOutputSamples,
	fromProjectFrame,
	TimebaseError,
	FPS24,
	FPS25,
	FPS30,
	FPS29_97,
	FPS23_976,
} from '../../src/lib/projectTimebase';

describe('projectTimebase — round-half-up policy', () => {
	it('0.5 rounds UP, below-half truncates, exact stays exact', () => {
		expect(roundHalfUpDiv(0, 1)).toBe(0);
		expect(roundHalfUpDiv(3, 2)).toBe(2); // 1.5 -> 2
		expect(roundHalfUpDiv(1, 2)).toBe(1); // 0.5 -> 1
		expect(roundHalfUpDiv(1, 4)).toBe(0); // 0.25 -> 0
		expect(roundHalfUpDiv(44100, 1)).toBe(44100);
	});
	it('rejects a non-positive denominator', () => {
		expect(() => roundHalfUpDiv(1, 0)).toThrowError(TimebaseError);
	});
});

describe('projectTimebase — construction & validation', () => {
	it('rejects zero den / zero num / non-integer fps', () => {
		expect(() => newTimebase(24, 0)).toThrowError(TimebaseError);
		expect(() => newTimebase(0, 1)).toThrowError(TimebaseError);
		expect(() => newTimebase(24, 0.5)).toThrowError(TimebaseError);
		expect(newTimebase(24, 1)).toEqual({ fpsNum: 24, fpsDen: 1 });
		expect(FPS29_97).toEqual({ fpsNum: 30000, fpsDen: 1001 });
		expect(FPS23_976).toEqual({ fpsNum: 24000, fpsDen: 1001 });
	});
	it('FrameRange rejects inverted and negative ranges', () => {
		expect(() => newFrameRange(10, 5)).toThrowError(TimebaseError); // inverted
		expect(() => newFrameRange(-1, 5)).toThrowError(TimebaseError); // negative start
		expect(newFrameRange(0, 0)).toEqual({ startFrame: 0, endFrame: 0 }); // empty is a valid state
	});
});

describe('projectTimebase — whole-fps frame→samples (§6.10, BE parity)', () => {
	it('24fps @44100: frame 1 -> 1838 (44100/24 = 1837.5 -> half up)', () => {
		expect(frameToOutputSamples(FPS24, 1, 44100, 1)).toBe(1838);
	});
	it('whole-second boundaries are exact', () => {
		expect(frameToOutputSamples(FPS24, 24, 44100, 1)).toBe(44100);
		expect(frameToOutputSamples(FPS30, 30, 48000, 1)).toBe(48000);
		expect(frameToOutputSamples(FPS25, 25, 44100, 1)).toBe(44100);
	});
	it('frame 0 is always 0; a zero output rate yields a silent stream', () => {
		expect(frameToOutputSamples(FPS24, 0, 48000, 1)).toBe(0);
		expect(frameToOutputSamples(FPS24, 100, 0, 1)).toBe(0);
	});
	it('negative frames are rejected (clamped, never wrapped)', () => {
		expect(() => frameToOutputSamples(FPS24, -1, 44100, 1)).toThrowError(TimebaseError);
	});
});

describe('projectTimebase — fractional NTSC fps (§6.4/§6.5, BE parity)', () => {
	it('300 frames @29.97 (30000/1001) @48000 = 480480 samples (10.01 s)', () => {
		expect(frameToOutputSamples(FPS29_97, 300, 48000, 1)).toBe(480480);
	});
	it('24000 frames @23.976 (24000/1001) @44100 = 44144100 samples (1001 s)', () => {
		expect(frameToOutputSamples(FPS23_976, 24000, 44100, 1)).toBe(44144100);
	});
});

describe('projectTimebase — no per-frame accumulation (§6.6/§6.9, BE parity)', () => {
	it('independent boundaries stay exact where round-then-add drifts', () => {
		// 29.97 @ 48000: S(300) - S(0) = 480480 exactly (300*1001/30000 s = 10.01 s).
		const { durationSamples } = rangeToOutputSamples(FPS29_97, newFrameRange(0, 300), 48000, 1);
		expect(durationSamples).toBe(480480);
		// The forbidden approach: round samples-per-frame once, add 300 times.
		// S(1) = 48000*1001/30000 = 1601.6 -> 1602 (half up). 1602*300 = 480600
		// — a 120-sample (one-frame) drift vs the true 480480. That drift is
		// exactly what §3 forbids; our independent boundaries never accumulate it.
		const perFrame = frameToOutputSamples(FPS29_97, 1, 48000, 1);
		expect(perFrame).toBe(1602);
		expect(perFrame * 300).toBe(480600);
		expect(perFrame * 300).not.toBe(durationSamples);
	});
	it('1000 frames @24fps @44100 = 1837500 samples (long timeline)', () => {
		expect(frameToOutputSamples(FPS24, 1000, 44100, 1)).toBe(1837500);
	});
});

describe('projectTimebase — boundaries & one-frame placements (§6.7/§6.8, BE parity)', () => {
	it('a one-frame placement duration = S(F+1) - S(F)', () => {
		// 30 fps @ 48000: one frame = 48000/30 = 1600 samples exactly.
		const { startSample, endSample, durationSamples } = rangeToOutputSamples(
			FPS30,
			newFrameRange(100, 101),
			48000,
			1,
		);
		expect(durationSamples).toBe(1600);
		expect(endSample - startSample).toBe(durationSamples);
		// 30 fps @ 44100: one frame = 44100/30 = 1470 exactly.
		expect(rangeToOutputSamples(FPS30, newFrameRange(0, 1), 44100, 1).durationSamples).toBe(1470);
	});
	it('an empty placement [x, x) is a valid editor state with 0 duration', () => {
		expect(rangeDurationFrames(newFrameRange(5, 5))).toBe(0);
		expect(rangeToOutputSamples(FPS24, newFrameRange(5, 5), 44100, 1).durationSamples).toBe(0);
	});
});

describe('projectTimebase — output sample rates & source base (§6.11/§6.13, BE parity)', () => {
	it('the same frame maps to each output rate independently', () => {
		expect(frameToOutputSamples(FPS24, 24, 44100, 1)).toBe(44100);
		expect(frameToOutputSamples(FPS24, 24, 48000, 1)).toBe(48000);
		expect(frameToOutputSamples(FPS24, 24, 88200, 1)).toBe(88200);
		expect(frameToOutputSamples(FPS24, 24, 96000, 1)).toBe(96000);
		// Fractional output rate: 48000/2 = 24000 Hz, exact.
		expect(frameToOutputSamples(FPS24, 24, 48000, 2)).toBe(24000);
	});
	it('SourceRange has its own sample base and rejects empty/zero-rate ranges', () => {
		const src = newSourceRange(10000, 54100, 44100);
		expect(sourceRangeDurationSamples(src)).toBe(44100); // 44100 samples @44100 = 1 s
		expect(() => newSourceRange(50, 50, 44100)).toThrowError(TimebaseError); // empty
		expect(() => newSourceRange(0, 0, 0)).toThrowError(TimebaseError); // zero rate
	});
});

describe('projectTimebase — mixed-FPS pipe mapping (§6.12, BE parity)', () => {
	it('90 source frames @30fps == 3.0 s == 72 project frames @24fps == 132300 samples @44100', () => {
		// source->seconds (rational): 90 * 1 / 30 = 3 s.
		// seconds->project frames @24fps: roundHalfUp(3 * 24 * 1 / (1 * 1)) = 72.
		const sourceFps = newTimebase(30, 1);
		const projectFps = newTimebase(24, 1);
		const sourceFrame = 90;
		const secsNum = sourceFrame * sourceFps.fpsDen; // 90
		const secsDen = sourceFps.fpsNum; // 30
		const projectFrame = roundHalfUpDiv(
			secsNum * projectFps.fpsNum, // 90*24 = 2160
			secsDen * projectFps.fpsDen, // 30*1 = 30
		);
		expect(projectFrame).toBe(72);
		// project frames -> output samples @44100: 72*44100/24 = 132300.
		expect(frameToOutputSamples(projectFps, projectFrame, 44100, 1)).toBe(132300);
	});
});

describe('projectTimebase — overflow & invalid coordinates (§6.14, BE parity)', () => {
	it('out-of-domain positions are rejected, not wrapped', () => {
		// JS exact-integer bound (the BE i128 is wider; the FE/BE parity
		// vectors all stay far below it, so both sides agree).
		const big = 2 ** 52; // safe integer, but its sample mapping overflows 2^53
		expect(() => frameToOutputSamples(FPS24, big, 48000, 1)).toThrowError(TimebaseError);
	});
});

describe('projectTimebase — cross-language reference vectors (§6.15, BE parity)', () => {
	// (fpsNum, fpsDen, rate, frame, expected S(frame), expected [0,frame) duration)
	const vectors: Array<[number, number, number, number, number, number]> = [
		[24, 1, 44100, 24, 44100, 44100],
		[30, 1, 48000, 30, 48000, 48000],
		[25, 1, 44100, 25, 44100, 44100],
		[24, 1, 44100, 1, 1838, 1838],
		[30, 1, 44100, 1, 1470, 1470],
		[30000, 1001, 48000, 300, 480480, 480480],
		[24000, 1001, 44100, 24000, 44144100, 44144100],
	];
	it('every vector matches the BE-asserted number', () => {
		for (const [fn, fd, rate, frame, expected, dur] of vectors) {
			const tb = newTimebase(fn, fd);
			expect(frameToOutputSamples(tb, frame, rate, 1)).toBe(expected);
			const r = rangeToOutputSamples(tb, newFrameRange(0, frame), rate, 1);
			expect(r.startSample).toBe(0);
			expect(r.durationSamples).toBe(dur);
			expect(r.endSample).toBe(expected);
		}
	});
});

describe('projectTimebase — PlaybackPosition derivation', () => {
	it('fromProjectFrame records the frame, its sample position and the rate numerator', () => {
		const p = fromProjectFrame(FPS30, 30, 48000, 1);
		expect(p).toEqual({ projectFrame: 30, outputSample: 48000, outputSampleRate: 48000 });
	});
});
