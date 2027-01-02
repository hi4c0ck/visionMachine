// T5.4.2 — the shared Cut Timeline VIEWPORT cube (src/lib/cutTimelineViewport.ts).
//
// These lock the owner's four pinned invariants:
//   1. horizontal coordinate is the Project Frame ONLY (no persisted seconds;
//      seconds appear as a DISPLAY string only, never fed back into the math);
//   2. Pipe backbone and AudioPlacement are INDEPENDENT on one scale (audio
//      tails past the film stay visible — the shared extent is max of both);
//   3. overview + detail are two pxPerFrame values of ONE frameToPx primitive;
//   4. vertical lane scrolling never affects the horizontal mapping.
// Plus the rational-fps timecode display stays a pure frame-derived string.
import { describe, expect, it } from 'vitest';
import {
	newScale,
	frameToPx,
	pxToFrame,
	snapFrame,
	clampFrame,
	visibleRange,
	framesToPx,
	sharedExtent,
	overviewPixelsPerFrame,
	DETAIL_PIXELS_PER_FRAME,
	rulerTicks,
	formatTimecode,
	placementPeaksSlice,
	placementWaveformSvg,
} from '../../src/lib/cutTimelineViewport';

describe('T5.4.2 invariant 1 — Project Frame is the only horizontal coordinate', () => {
	it('frameToPx / pxToFrame round-trip through frames, never seconds', () => {
		const s = newScale(480, 8, 0); // 480 frames @ 8 px/frame
		expect(frameToPx(24, s)).toBe(192); // 24 * 8, exact
		expect(pxToFrame(192, s)).toBe(24); // back to the same frame
		// scrollFrame shifts the origin in FRAMES, not seconds:
		const s2 = newScale(480, 8, 100);
		expect(frameToPx(100, s2)).toBe(0); // frame 100 is the left edge
		expect(pxToFrame(80, s2)).toBe(110); // 100 + 80/8
	});
	it('a timecode is a DISPLAY string derived from frames (never reused in math)', () => {
		expect(formatTimecode(0, 24)).toBe('00:00:00:00');
		expect(formatTimecode(24, 24)).toBe('00:00:01:00'); // frame 24 @24 = 1s
		expect(formatTimecode(2400, 24)).toBe('00:01:40:00'); // 2400/24 = 100s
		// The string has no numeric channel back into the scale: it is only
		// ever rendered, so it cannot drift the geometry (inv. 1).
	});
});

describe('T5.4.2 invariant 2 — Pipe and AudioPlacement are independent on one scale', () => {
	it('the shared extent is max(video total, last placement end)', () => {
		const placements = [
			{ startFrame: 0, durationFrames: 100 }, // inside the film
			{ startFrame: 400, durationFrames: 200 }, // tail runs to frame 600
		];
		// A 480-frame video with an audio tail to 600: the extent is 600, so
		// the tail is VISIBLE + playable, not clipped to the video bound.
		expect(sharedExtent(480, placements)).toBe(600);
	});
	it('a placement with no tail keeps the video total (never shrinks it)', () => {
		expect(sharedExtent(480, [{ startFrame: 0, durationFrames: 10 }])).toBe(480);
	});
	it('an empty composition still has a >= 1 extent (a degenerate strip)', () => {
		expect(sharedExtent(0, [])).toBe(1);
		expect(sharedExtent(24, [])).toBe(24);
	});
	it('a placement BEFORE / ACROSS pipe boundaries is unaffected by pipe math', () => {
		// A placement spanning from before a pipe to after it lays on the SAME
		// extent; no per-pipe clipping function exists in the cube (inv. 2).
		const ext = sharedExtent(300, [{ startFrame: 280, durationFrames: 120 }]); // end 400
		expect(ext).toBe(400);
	});
});

describe('T5.4.2 invariant 3 — overview + detail are ONE frameToPx primitive', () => {
	it('frameToPx is identical math at overview and detail (only pxPerFrame differs)', () => {
		const ext = 480;
		const overview = newScale(ext, 1, 0); // coarse: 1 px/frame
		const detail = newScale(ext, DETAIL_PIXELS_PER_FRAME, 0); // fine: 8 px/frame
		// The SAME frame maps through the SAME function; only the scale knob moves.
		const f = 24;
		expect(frameToPx(f, overview)).toBe(f); // 24 * 1
		expect(frameToPx(f, detail)).toBe(24 * 8); // 24 * 8
		// The two are the two scales of one timeline, not two timelines: there
		// is exactly one frameToPx, and detail = overview at 8× density.
		expect(frameToPx(f, detail)).toBe(frameToPx(f, overview) * 8);
	});
	it('overviewPixelsPerFrame fits the extent across a width (coarse but addressable)', () => {
		expect(overviewPixelsPerFrame(480, 480)).toBe(1); // 1px/frame fits exactly
		expect(overviewPixelsPerFrame(480, 240)).toBeCloseTo(0.5);
		expect(overviewPixelsPerFrame(480, 24)).toBe(0.25); // hair-floor, not 0
		// The floor keeps ticks addressable even for very long compositions.
		expect(overviewPixelsPerFrame(100000, 480)).toBeGreaterThan(0);
	});
});

describe('T5.4.2 invariant 4 — vertical lane scroll never affects the horizontal mapping', () => {
	it('visibleRange / frameToPx take only horizontal state (no vertical input)', () => {
		const s = newScale(480, 8, 0);
		const r = visibleRange(s, 640);
		// 640 px @ 8 px/frame = 80 visible frames; start 0.
		expect(r).toEqual({ startFrame: 0, endFrame: 80 });
		// Scrolling a LANE vertically (not modelled here at all) cannot widen
		// this: the range depends only on scrollFrame + pixelsPerFrame + width.
		// There is no vertical argument to any cube function (inv. 4).
		const sScrolled = newScale(480, 8, 40);
		expect(visibleRange(sScrolled, 640)).toEqual({ startFrame: 40, endFrame: 120 });
	});
});

describe('T5.4.2 — grips, snapping, and ruler ticks', () => {
	it('snapFrame snaps to a whole-frame quantum (never a fractional frame)', () => {
		expect(snapFrame(4, 1)).toBe(4); // 1-frame snap = exact
		expect(snapFrame(7, 8)).toBe(8); // 8-frame snap
		expect(snapFrame(3, 8)).toBe(0); // rounds to the nearest quantum
		expect(snapFrame(2.0, 0)).toBe(2); // a 0/negative step clamps to 1
	});
	it('clampFrame bounds a frame into [0, extent)', () => {
		expect(clampFrame(-5, 100)).toBe(0);
		expect(clampFrame(150, 100)).toBe(99);
		expect(clampFrame(42, 100)).toBe(42);
	});
	it('framesToPx is a duration→width via the same primitive (inv. 3)', () => {
		expect(framesToPx(24, newScale(480, 8, 0))).toBe(192);
		expect(framesToPx(-5, newScale(480, 8, 0))).toBe(0); // no negative width
	});
	it('rulerTicks emit whole-frame, evenly-spaced ticks (1/2/5×10^k step)', () => {
		const s = newScale(480, 8, 0);
		const range = visibleRange(s, 800); // ~100 visible frames
		const ticks = rulerTicks(range, s);
		expect(ticks.length).toBeGreaterThan(1);
		// Every tick is a whole frame and monotonically increasing.
		for (let i = 1; i < ticks.length; i++) {
			expect(ticks[i]).toBeGreaterThan(ticks[i - 1]);
			expect(Number.isInteger(ticks[i])).toBe(true);
		}
	});
	it('the detail scale matches the composer frame grid (FRAME_STEP = 8)', () => {
		expect(DETAIL_PIXELS_PER_FRAME).toBe(8);
	});
	it('rulerTicks adapt density to the VISIBLE window (zoom-aware)', () => {
		// Same range, two zoom levels: zoomed IN (few visible frames) the step
		// is finer — more ticks across the same window — without ever a
		// fractional frame (inv. 1: whole frames at any zoom).
		const s = newScale(480, 8, 0);
		const range = visibleRange(s, 800);
		const zoomedOut = rulerTicks(range, s, 9, range.endFrame - range.startFrame); // full span
		const zoomedIn = rulerTicks(range, s, 9, 24); // only 24 frames visible
		expect(zoomedIn.length).toBeGreaterThan(zoomedOut.length);
		for (const t of zoomedIn) expect(Number.isInteger(t)).toBe(true);
	});
});

describe('T5.4.2 — placement waveform = the ACTUAL source range (contract §2.2)', () => {
	// A 64-bucket envelope of a 64-second file, all ones (the shape only
	// matters: the slice window indexes buckets by time, not by pixels).
	const peaks = Array.from({ length: 64 }, (_, i) => 0.5 + 0.5 * Math.abs(Math.sin(i / 8)));
	it('slices the decoded envelope to [si, so) so the strip matches the audio', () => {
		// 16s..32s of a 64s file = buckets 16..32 (256/16 s-per-bucket... here
		// 64 buckets / 64 s = 1 bucket/s → [16,32) exactly).
		const slice = placementPeaksSlice(peaks, 64, 16, 32);
		expect(slice.from).toBe(16);
		expect(slice.to).toBe(32);
		expect(slice.peaks).toHaveLength(16);
		expect(slice.peaks).toEqual(peaks.slice(16, 32));
	});
	it('a zero `so` means "run to the file end" (the whole-file placement)', () => {
		const slice = placementPeaksSlice(peaks, 64, 10, 0);
		expect(slice.from).toBe(10);
		expect(slice.to).toBe(64); // through the last bucket
	});
	it('clamps a negative / over-long window to the decoded range', () => {
		expect(placementPeaksSlice(peaks, 64, -5, 4).from).toBe(0);
		expect(placementPeaksSlice(peaks, 64, 0, 999).to).toBe(64);
	});
	it('an empty envelope / zero duration yields a concrete empty slice', () => {
		expect(placementPeaksSlice([], 0, 0, 0)).toEqual({ peaks: [], from: 0, to: 0 });
	});
	it('the SVG renders a stretched viewBox strip, never a fixed-width curve', () => {
		const svg = placementWaveformSvg(placementPeaksSlice(peaks, 64, 16, 32));
		expect(svg).toContain('viewBox="0 0 100 24"');
		expect(svg).toContain('preserveAspectRatio="none"');
		expect(svg).toContain('position:absolute'); // inline sizing (scoped CSS can\'t reach {@html})
		// 16 buckets → 16 bar rects.
		expect(svg.match(/<rect /g)?.length).toBe(16);
	});
	it('an empty slice renders the dashed midline state, not a fabricated curve', () => {
		const svg = placementWaveformSvg({ peaks: [], from: 0, to: 0 });
		expect(svg).toContain('stroke-dasharray');
		expect(svg).not.toContain('<rect');
	});
});
