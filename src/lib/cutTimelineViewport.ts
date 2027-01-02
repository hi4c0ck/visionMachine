// T5.4.2 — the shared Cut Timeline VIEWPORT model (pure cube).
//
// This is the ONE frame→pixel mapping the whole Cut audio timeline shares.
// The owner's four pinned invariants are enforced HERE, not scattered across
// components:
//
//   1. Horizontal coordinate is the Project Frame ONLY. A `Viewport` carries
//      integer frames + a px-per-frame scale; wall-clock seconds are NEVER
//      stored or used to position anything — they are a DISPLAY value derived
//      from the frame (see `formatTimecode`), never fed back into the math.
//   2. The Pipe video backbone and the AudioPlacements are INDEPENDENT
//      objects on the same scale. `extentFrames` is `max(video total, last
//      placement end)` so an audio tail past the film stays visible + playable
//      (the T5.4.1a decision); a placement is never clipped to a Pipe bound.
//   3. Overview and detail are TWO pxPerFrame values of the SAME primitive
//      (`frameToPx`), not two timelines. There is exactly one frame→px
//      function; the overview strip and the detail lanes call it with
//      different `pxPerFrame` (and optionally a `scrollFrame` anchor).
//   4. Vertical lane scrolling is a concern the cube never mixes into the
//      horizontal math — no function here takes a vertical offset, and the
//      horizontal mapping is independent of which lane row is scrolled into
//      view.
//
// The cube is pure: no DOM, no Svelte, no network. It is unit-tested against
// the invariants above and reused verbatim by `CutTimelineViewport.svelte`
// (which owns the DOM/scroll/zoom state) — so the "one frameToPixel" rule
// lives in exactly one place.

/** The single time→pixel scale + horizontal scroll anchor.
 *  `pxPerFrame` is the ONE horizontal scale: a big value = overview (few
 *  frames across the strip), a small value = detail (many frames across the
 *  strip). Both are the same math, never two systems. `scrollFrame` is the
 *  leftmost visible Project Frame (0 = strip start). */
export interface ViewportScale {
	/** Whole (video) extent of the master in Project Frames (>= 1). */
	totalFrames: number;
	/** Horizontal px per Project Frame (the detail/overview scale knob). */
	pixelsPerFrame: number;
	/** Leftmost visible Project Frame (horizontal scroll position). */
	scrollFrame: number;
}

/** A visible horizontal slice of the master, in Project Frames. */
export interface VisibleRange {
	startFrame: number;
	endFrame: number; // exclusive
}

/** The overview+detail viewport for one Cut composition.
 *  `extentFrames` (inv. 2) is the shared horizontal extent the ruler, the
 *  Pipe backbone AND every audio placement lay out against. */
export interface CutViewport {
	extentFrames: number;
	/** The Pipe master total (the video backbone length); kept separate from
	 *  `extentFrames` so a placement tail past the film is still visible. */
	videoTotalFrames: number;
	overview: ViewportScale; // the whole-composition strip (a coarse pxPerFrame)
	detail: ViewportScale; // the frame-level editing scale (a fine pxPerFrame)
	playheadFrame: number;
	selectedPlacementId: string | null;
	/** The snap quantum for placement grips, in frames (1 = exact frame). */
	snapStep: number;
}

/** Validate + normalise a `ViewportScale`. Throws on a degenerate scale so a
 *  broken caller can't silently produce a non-rendering strip. */
export function newScale(totalFrames: number, pixelsPerFrame: number, scrollFrame = 0): ViewportScale {
	if (!Number.isInteger(totalFrames) || totalFrames < 1) {
		throw new Error(`extent must be >= 1 integer frame, got ${totalFrames}`);
	}
	if (!Number.isFinite(pixelsPerFrame) || pixelsPerFrame <= 0) {
		throw new Error(`pixelsPerFrame must be > 0, got ${pixelsPerFrame}`);
	}
	if (!Number.isFinite(scrollFrame) || scrollFrame < 0) {
		throw new Error(`scrollFrame must be >= 0, got ${scrollFrame}`);
	}
	return { totalFrames, pixelsPerFrame, scrollFrame };
}

/** The ONE frame→pixel primitive (owner inv. 3). Both the overview and the
 *  detail call THIS; nothing else converts frames to x. `frame` is a
 *  Project Frame (inv. 1); the result is a px offset from the strip origin.
 *  No seconds anywhere. */
export function frameToPx(frame: number, scale: ViewportScale): number {
	return (frame - scale.scrollFrame) * scale.pixelsPerFrame;
}

/** The inverse: a strip-px x → a Project Frame (unsnapped). */
export function pxToFrame(px: number, scale: ViewportScale): number {
	return scale.scrollFrame + px / scale.pixelsPerFrame;
}

/** Snap a frame to the nearest quantum (grips, playhead steps). */
export function snapFrame(frame: number, step: number): number {
	const s = Math.max(1, Math.floor(step));
	return Math.round(frame / s) * s;
}

/** Clamp a frame into [0, extent). */
export function clampFrame(frame: number, extentFrames: number): number {
	return Math.min(Math.max(0, Math.floor(frame)), extentFrames - 1);
}

/** The visible Project Frame slice for a viewport width (inv. 1 + 4: a
 *  horizontal-only range; a lane's vertical scroll can never widen it). */
export function visibleRange(scale: ViewportScale, viewWidthPx: number): VisibleRange {
	if (viewWidthPx <= 0) return { startFrame: 0, endFrame: 0 };
	const start = Math.max(0, scale.scrollFrame);
	const visible = Math.ceil(viewWidthPx / scale.pixelsPerFrame);
	return { startFrame: start, endFrame: start + visible };
}

/** A duration (in frames) → strip-px width (inv. 3, same primitive). */
export function framesToPx(frames: number, scale: ViewportScale): number {
	return Math.max(0, frames * scale.pixelsPerFrame);
}

/** The placement's visible source window [si, so) sliced from a decoded
 *  whole-file envelope (`peaks` spans `durationSec` at `peaks.length`
 *  buckets). The waveform therefore matches the ACTUAL source range shown
 *  inside a placement (contract §2.2) — never the whole file under a
 *  trimmed clip. `so` of 0 (or ≤ si) means "run to the file end". Pure. */
export function placementPeaksSlice(
	peaks: readonly number[],
	durationSec: number,
	siSec: number,
	soSec: number,
): { peaks: number[]; from: number; to: number } {
	if (!peaks.length || durationSec <= 0) return { peaks: [], from: 0, to: 0 };
	const si = Math.max(0, siSec);
	const so = soSec > siSec ? soSec : durationSec;
	const from = Math.min(peaks.length - 1, Math.floor((si / durationSec) * peaks.length));
	const to = Math.max(from, Math.min(peaks.length, Math.floor((so / durationSec) * peaks.length)));
	return { peaks: peaks.slice(from, to), from, to };
}

/** Render a placement's sliced envelope as an inline-SVG bar strip that
 *  fills the placement box (centred midline, like a classic DAW waveform).
 *  No decoded slice → a concrete state label, never a fabricated curve.
 *  Pure: reads slice + box size, returns an SVG string (injected via {@html},
 *  so colours are carried inline). */
export function placementWaveformSvg(
	slice: { peaks: number[]; from: number; to: number },
): string {
	// The cube renders this via {@html} inside a scoped Svelte component, so
	// the SVG carries its OWN inline sizing (scoped CSS selectors can't reach
	// injected HTML) and stretches to whatever placement box it is drawn in.
	const S = 'position:absolute;inset:0;width:100%;height:100%;display:block;';
	if (!slice.peaks.length) {
		return `<svg class="ctv-wave" viewBox="0 0 100 24" preserveAspectRatio="none" style="${S}" aria-hidden="true">` +
			`<line x1="0" y1="12" x2="100" y2="12" stroke="var(--border-light,#3a3a4a)" stroke-dasharray="2 3" vector-effect="non-scaling-stroke"/></svg>`;
	}
	const W = 100;
	const H = 24;
	const n = slice.peaks.length;
	const bw = W / n;
	let bars = '';
	for (let i = 0; i < n; i++) {
		const h = Math.max(1, slice.peaks[i] * (H - 4));
		bars += `<rect x='${(i * bw).toFixed(2)}' y='${((H / 2) - h / 2).toFixed(2)}' width='${(bw * 0.62).toFixed(2)}' height='${h.toFixed(2)}'/>`;
	}
	return `<svg class="ctv-wave" viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" style="${S}" aria-hidden="true">` +
		`<line x1="0" y1="${H / 2}" x2="${W}" y2="${H / 2}" stroke="rgba(255,255,255,.18)" vector-effect="non-scaling-stroke"/>` +
		`<g fill="rgba(255,255,255,.55)">${bars}</g></svg>`;
}

// ── The shared extent (owner inv. 2: audio tails stay visible) ──────────────

/** Compute the shared horizontal extent: `max(video total, last placement
 *  end)`, so a placement running past the film is visible + playable while
 *  the video backbone still reads its own length. Pure. */
export function sharedExtent(videoTotalFrames: number, placements: readonly { startFrame: number; durationFrames: number }[]): number {
	let tail = 0;
	for (const p of placements) {
		const end = p.startFrame + p.durationFrames;
		if (end > tail) tail = end;
	}
	const ext = Math.max(videoTotalFrames, tail, 1);
	return Math.max(1, Math.floor(ext));
}

// ── Scale derivation (inv. 3: two pxPerFrame of ONE primitive) ──────────────

/** The overview pxPerFrame that fits `extentFrames` across `widthPx` (never
 *  below a hair's 0.25 px/frame so ticks stay addressable). */
export function overviewPixelsPerFrame(extentFrames: number, widthPx: number): number {
	const fit = widthPx / Math.max(1, extentFrames);
	return Math.max(0.25, fit);
}

/** A fixed fine detail scale (frames per the editing surface). 8 px/frame
 *  mirrors the app's `frameGeometry.FRAME_STEP` so the detail ruler ticks
 *  line up with the composer's frame grid. */
export const DETAIL_PIXELS_PER_FRAME = 8;

// ── Ruler ticks (inv. 1: frame + timecode, both derived from frames) ────────

/** Evenly-spaced ruler ticks across a visible range, in Project Frames.
 *  The tick step is a whole-frame quantum sized to keep ~`targetTickCount`
 *  ticks across `windowFrames` visible frames (zoom density), falling back
 *  to the full range span when no window is given. No fractional frames. */
export function rulerTicks(
	range: VisibleRange,
	scale: ViewportScale,
	targetTickCount = 10,
	windowFrames?: number,
): number[] {
	const span = range.endFrame - range.startFrame;
	if (span <= 0) return [0];
	// A tick step in frames ≈ keep `targetTickCount` ticks across the window
	// (when zoomed, the visible window is far narrower than the full range).
	const window = windowFrames && windowFrames > 0 ? windowFrames : span;
	const rawStep = window / Math.max(1, targetTickCount);
	// Round to a "nice" whole-frame step (1,2,5 × 10^k) — no fractional frame.
	const step = niceStep(rawStep);
	const ticks: number[] = [];
	for (let f = Math.floor(range.startFrame / step) * step; f < range.endFrame; f += step) {
		if (f >= 0) ticks.push(f);
	}
	return ticks;
}

/** Nearest "nice" whole-frame step (1, 2 or 5 × a power of ten) at/above n. */
function niceStep(n: number): number {
	if (!Number.isFinite(n) || n <= 0) return 1;
	const pow = Math.pow(10, Math.floor(Math.log10(n)));
	const base = n / pow;
	const nice = base <= 1 ? 1 : base <= 2 ? 2 : base <= 5 ? 5 : 10;
	return Math.max(1, Math.floor(nice * pow));
}

// ── Timecode display (inv. 1: SECONDS ARE DISPLAY ONLY, never fed back) ─────

/** Project Frame → `HH:MM:SS:FF` timecode at a whole `fps`. This is the ONLY
 *  place seconds appear, and it is a pure display string: it never returns a
 *  seconds value into the geometry math. `fps` is the legacy integer (the
 *  fractional Cut timebase is a display concern for the ruler, kept exact). */
export function formatTimecode(frame: number, fps: number): string {
	const f = Math.max(0, Math.floor(frame));
	const per = Math.max(1, fps);
	const ff = f % per;
	const totalSec = Math.floor(f / per);
	const s = totalSec % 60;
	const m = Math.floor(totalSec / 60) % 60;
	const h = Math.floor(totalSec / 3600);
	const p = (n: number, w = 2) => String(n).padStart(w, '0');
	return `${p(h)}:${p(m)}:${p(s)}:${p(ff)}`;
}
