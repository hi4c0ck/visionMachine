/**
 * T5.4.2 — the shared Cut Timeline viewport (DOM proof of the four pinned
 * invariants). The cube's LOGIC tests (cutTimelineViewport.test.ts) prove the
 * math; this suite renders the REAL component and proves it actually LAYS OUT
 * through that cube — not a parallel seconds-based coordinate system.
 *
 *   1. Horizontal coordinate = Project Frame only: pipes, placements and ruler
 *      ticks sit at `frame * pixelsPerFrame` px. No persisted seconds appears in
 *      any layout attribute (the timecode is display-only `title`/readout text).
 *   2. Audio is INDEPENDENT of the Pipe boundaries: a placement running past the
 *      video total stays rendered — the detail track is the SHARED extent, and a
 *      tail status row reports it (a warning, never a clip).
 *   3. Overview + detail are TWO px/frame of ONE frameToPx: the overview strip
 *      and the detail strip are both `extent * px` at different px, so the whole
 *      composition stays a single timeline.
 *   4. Lane rows are plain vertical flow with their OWN vertical scroll; no
 *      horizontal position/scale ever depends on a vertical coordinate (every
 *      lane track shares one frame-0-aligned width).
 */
import { describe, it, expect, beforeAll } from 'vitest';
import { render } from '@testing-library/svelte';
import CutTimelineViewport from '$components/CutTimelineViewport.svelte';
import { emptyComposition, addTrackLane } from '$lib/cutComposition';
import { frameToPx, newScale } from '$lib/cutTimelineViewport';
import type { CutPipeWindow } from '$lib/cutStore';
import type { SessionAudioComposition } from '$types';

// jsdom has no ResizeObserver; the component's measure-effect constructs one.
// A no-op stub keeps the DOM deterministic (getBoundingClientRect width 0 → the
// cube's hair floor drives the overview scale, exactly as the logic tests pin).
beforeAll(() => {
	class ROStub {
		observe() {}
		unobserve() {}
		disconnect() {}
	}
	(globalThis as unknown as { ResizeObserver: typeof ROStub }).ResizeObserver = ROStub;
});

const P = 8; // the detail px/frame (DETAIL_PIXELS_PER_FRAME, the composer grid)

/** A 480-frame two-pipe video + two independent audio lanes: "music" runs to
 *  frame 600 (a 120-frame tail past the film — the T5.4.1a decision), "fx" to
 *  frame 400 (inside the film). Built through the SAME cube calls CutPanel
 *  uses, so the fixture is the real data shape, not a hand-rolled one. */
function fixture(): { windows: CutPipeWindow[]; composition: SessionAudioComposition } {
	const windows: CutPipeWindow[] = [
		{ pipeId: 'p1', startFrame: 0, lenFrames: 240 },
		{ pipeId: 'p2', startFrame: 240, lenFrames: 240 },
	];
	let composition = emptyComposition();
	composition = addTrackLane(composition, { label: 'music', fps: 24, totalFrames: 600 }).comp;
	composition = addTrackLane(composition, { label: 'fx', fps: 24, totalFrames: 400 }).comp;
	return { windows, composition };
}

describe('CutTimelineViewport — DOM proof of the four pinned invariants', () => {
	it('inv. 1: pipes, placements and ruler ticks are positioned at frame*pxPerFrame (no seconds in any coordinate)', () => {
		const { windows, composition } = fixture();
		const { container } = render(CutTimelineViewport, {
			props: { windows, composition, fps: 24, pixelsPerFrame: P },
		});
		const px = (f: number) => frameToPx(f, newScale(600, P, 0)); // the cube's ONE primitive
		// Video backbone: p1 @ frame 0, p2 @ frame 240 — exact px, whole frames.
		const pipes = Array.from(container.querySelectorAll<HTMLElement>('.ctv-backbone .ctv-pipe'));
		expect(pipes).toHaveLength(2);
		expect(pipes[0].style.left).toBe(`${px(0)}px`);
		expect(pipes[0].style.width).toBe(`${px(240)}px`);
		expect(pipes[1].style.left).toBe(`${px(240)}px`);
		expect(pipes[1].style.width).toBe(`${px(240)}px`);
		// Audio placements sit on the SAME frame scale (independent of pipes):
		// "music" spans frames 0..600, "fx" spans 0..400.
		const placements = Array.from(container.querySelectorAll<HTMLElement>('.ctv-lane .ctv-placement'));
		expect(placements.map((el) => el.style.width)).toContain(`${px(600)}px`);
		expect(placements.map((el) => el.style.width)).toContain(`${px(400)}px`);
		// Ruler ticks are whole Project Frames at exact px — the timecode is a
		// display-only title, never a layout coordinate.
		const ticks = Array.from(container.querySelectorAll<HTMLElement>('.ctv-tick'));
		expect(ticks.length).toBeGreaterThan(0);
		for (const t of ticks) {
			const frame = Number(t.textContent);
			expect(Number.isInteger(frame)).toBe(true);
			expect(t.style.left).toBe(`${px(frame)}px`);
			expect(t.getAttribute('title') ?? '').toMatch(/^(\d{2}:)+\d{2}:\d{2}$/); // HH:MM:SS:FF display
		}
	});
	it('inv. 2: the audio tail past the video stays visible (shared extent + tail status, never clipped)', () => {
		const { windows, composition } = fixture();
		const { container } = render(CutTimelineViewport, {
			props: { windows, composition, fps: 24, pixelsPerFrame: P },
		});
		// 600 > 480 video total → a tail status row is shown (a warning, not a clip).
		expect(container.querySelector('.ctv-status.ctv-tail')).not.toBeNull();
		// Every lane track is sized to the SHARED extent (600), not the video
		// total (480) — the "music" placement's end is still laid out + addressable.
		const trackWidths = Array.from(container.querySelectorAll<HTMLElement>('.ctv-lane .ctv-track')).map(
			(el) => el.style.width,
		);
		expect(trackWidths.length).toBeGreaterThan(0);
		for (const w of trackWidths) {
			expect(w).toBe(`${frameToPx(600, newScale(600, P, 0))}px`);
		}
	});
	it('inv. 3: overview + detail are two px/frame of ONE frameToPx (same timeline, two scales)', () => {
		const { windows, composition } = fixture();
		const { container } = render(CutTimelineViewport, {
			props: { windows, composition, fps: 24, pixelsPerFrame: P },
		});
		const parsePx = (v: string) => parseInt(v, 10); // jsdom style.width is "4800px"
		const detailW = parsePx(container.querySelector<HTMLElement>('.ctv-lane .ctv-track')!.style.width);
		const overviewW = parsePx(container.querySelector<HTMLElement>('.ctv-ov-track')!.style.width);
		// Both strips render the SAME 600-frame extent; the detail is the fine
		// scale (more px) and the overview the coarse scale (fewer px) — the
		// "two scales of one frameToPixel" the owner pinned.
		expect(detailW).toBe(frameToPx(600, newScale(600, P, 0))); // the fine scale, exactly
		expect(overviewW).toBeGreaterThan(0);
		expect(overviewW).toBeLessThan(detailW); // a coarser scale, never a second system
		// The overview strip carries the SAME pipes/lane spans, just at the coarse
		// px/frame (proves it is one coordinate system, not a parallel layout).
		expect(container.querySelectorAll('.ctv-ov-pipe').length).toBe(2);
		expect(container.querySelectorAll('.ctv-ov-lane').length).toBe(2);
	});
	it('inv. 4: lanes are plain vertical flow with their own vertical scroll (no horizontal dependency)', () => {
		const { windows, composition } = fixture();
		const { container } = render(CutTimelineViewport, {
			props: { windows, composition, fps: 24, pixelsPerFrame: P },
		});
		// The lane block scrolls VERTICALLY on its own; that scroll can never
		// shift the horizontal time mapping (no vertical argument to any cube fn).
		const wrap = container.querySelector<HTMLElement>('.ctv-lanes-wrap')!;
		expect(wrap).not.toBeNull();
		// Every lane row is a [sticky gutter] + [relative track in frame coords];
		// all tracks share ONE frame-0-aligned width, independent of row position.
		const widths = new Set(
			Array.from(container.querySelectorAll<HTMLElement>('.ctv-lane .ctv-track')).map((el) => el.style.width),
		);
		expect(widths.size).toBe(1);
		// And the two lanes are distinct rows (the vertical axis is real, not
		// folded into the horizontal math).
		expect(container.querySelectorAll('.ctv-lane').length).toBe(2);
	});
});
