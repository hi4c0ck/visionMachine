// Pure final-cut data-model builders (R7 decompose, "cubes": own module, own
// tests, own contract — the commands/generation.rs precedent applied to the
// Cut slice). CutPanel.svelte keeps the live $state; this module owns the
// PURE functions that turn that state into the wire sidecar (buildCut) + the
// mastering default (defaultPreset) + the per-pipe range/transition accessors.
// No $state, no Tauri, no DOM — fully unit-testable, and buildCut is the
// byte-stable guardrail: a later slice that changes the emitted sidecar breaks
// THIS module's test, not the backend final-cut graph.
//
// The component re-exports these names so every call site keeps working; the
// behavioral test below locks the emitted shape so the hoist is provably
// zero-change.

import type {
	FinalCutRange,
	FinalCutTransition,
	FinalCutTrack,
	SessionAudioComposition,
	SessionFinalCut,
	CompositionPreset,
	PipeRow,
} from '$types';

/** The spine row as the cut builders consume it (id + lengthFrames carry the
 *  data; done/hasVideo are the UI status the template reads off the same row). */
export interface CutRow {
	pipe: PipeRow;
	idx: number;
	done: boolean;
	hasVideo: boolean;
}

// ── S2f: decoded waveform envelopes (pure) ───────────────────────────────────
// The live `wave` state (trackId → WaveRec) stays in the component; these
// builders are the pure half — they read a rec + the track's source range and
// emit the SVG / label strings the template injects. No IO, no $state.

/** One decoded amplitude envelope for a track (transient, re-derived from the
 *  persisted assetPath on load). */
export interface WaveRec {
	peaks: number[];
	duration: number;
	err?: string;
	loading: boolean;
}

/** Fixed envelope strip geometry (the .tk-wave-svg box). */
export const WAVE_W = 260;
export const WAVE_H = 34;

/** Render the REAL decoded envelope as a bar-strip, with the selected source
 *  range (srcInSec..srcOutSec) drawn as a highlighted window over it. A `0`
 *  srcOutSec = whole file (no window). Bars are peak magnitudes 0..1, centred
 *  on a midline like a classic DAW waveform. Pure: reads rec + the range.
 *  No decoded envelope yet → a concrete state, never a fabricated curve. */
export function waveSvgFor(
	rec: WaveRec | undefined,
	srcInSec?: number,
	srcOutSec?: number,
	W = WAVE_W,
	H = WAVE_H,
): string {
	const mid = H / 2;
	let body = '';
	if (rec && rec.peaks.length) {
		const bw = W / rec.peaks.length;
		let bars = '';
		for (let i = 0; i < rec.peaks.length; i++) {
			const h = Math.max(1, rec.peaks[i] * (H - 4));
			bars += `<rect x='${(i * bw).toFixed(2)}' y='${(mid - h / 2).toFixed(2)}' width='${(bw * 0.62).toFixed(2)}' height='${h.toFixed(2)}' rx='1'/>`;
		}
		body += `<g fill='var(--text-secondary,#a0a0b0)'>${bars}</g>`;
		// Selected source-range window (only when a partial range is set).
		const si = srcInSec ?? 0;
		const so = srcOutSec ?? 0;
		if (rec.duration > 0 && (si > 0 || so > 0)) {
			const x0 = (si / rec.duration) * W;
			const x1 = ((so > 0 ? so : rec.duration) / rec.duration) * W;
			body += `<rect x='${x0.toFixed(2)}' y='0' width='${Math.max(1, x1 - x0).toFixed(2)}' height='${H}' fill='rgba(89,181,255,.16)' stroke='var(--accent-color)' stroke-width='1'/>`;
		}
	} else {
		// No decoded envelope yet — a concrete state, never a fake curve.
		const msg = rec?.err
			? rec.err.length > 40
				? rec.err.slice(0, 39) + '…'
				: rec.err
			: rec?.loading
				? 'decoding…'
				: 'no audio loaded';
		// The SVG is injected via {@html} so scoped CSS can't reach it: carry
		// the text colour inline instead of through a .wave-* class.
		const fill = rec?.err ? 'var(--danger-color,#ff6b6b)' : 'var(--text-muted,#6b6b80)';
		body += `<text x='2' y='${H - 5}' font-size='9' fill='${fill}'>${msg}</text>`;
	}
	return `<svg class='wave' width='${W}' height='${H}' viewBox='0 0 ${W} ${H}' preserveAspectRatio='none' aria-hidden='true'><line x1='0' y1='${mid}' x2='${W}' y2='${mid}' stroke='var(--border-light,#3a3a4a)' stroke-dasharray='2 3'/>${body}</svg>`;
}

/** A track's decoded source duration — the bound for the in/out range inputs.
 *  Null when not decoded yet (the UI then shows the raw value, not a cap). */
export function trackDuration(rec: WaveRec | undefined): number | null {
	return rec && !rec.loading && rec.duration > 0 ? rec.duration : null;
}

// ── Lane → pieces mapping (spans) ───────────────────────────────────────────
// 'whole film' = the lane rides the ENTIRE video; a pipe subset = one segment
// ON EACH selected pipe's master window (backend asplit fan-out). Legacy
// tracks (no spans) fall back to their single span field.

/** Resolve the effective span list for a track (legacy fallback included). */
export function spansOf(t: { spans?: string[]; span?: string }): string[] {
	if (t.spans && t.spans.length) return t.spans;
	return t.span && t.span !== 'whole' ? [t.span] : ['whole'];
}

/** The next span list after toggling `val`: selecting a piece drops 'whole'
 *  (exclusive: whole = everything); dropping the last piece returns to
 *  'whole'. Pure — the component applies the result through its patcher. */
export function nextSpans(cur: string[], val: string): string[] {
	if (val === 'whole') return ['whole'];
	const pieces = cur.filter((s) => s !== 'whole');
	const i = pieces.indexOf(val);
	if (i >= 0) pieces.splice(i, 1);
	else pieces.push(val);
	return pieces.length ? pieces : ['whole'];
}

/** The human label for a span list ('whole film' or 'P1 + P3'); `pipeIds`
 *  carries the session's pipe order for the P-numbering. */
export function spanLabel(spans: string[], pipeIds: string[]): string {
	if (spans.includes('whole') || spans.length === 0) return 'whole film';
	return spans
		.map((s) => {
			const idx = pipeIds.indexOf(s);
			return idx >= 0 ? `P${idx + 1}` : s;
		})
		.join(' + ');
}

/** The next source-edge value after an in/out edit, clamped to the file's
 *  decoded duration (unbounded when none yet) and kept in < out. 0 out =
 *  run to the file end. Pure — was the SetSrcEdge math that let unbounded
 *  dead numbers in. */
export function nextSrcEdge(
	t: FinalCutTrack,
	edge: 'in' | 'out',
	raw: number,
	ceil: number | null,
): Partial<FinalCutTrack> | null {
	const hi = ceil ?? Infinity;
	let v = Number.isFinite(raw) ? raw : edge === 'in' ? (t.srcInSec ?? 0) : (t.srcOutSec ?? 0);
	v = Math.max(0, Math.min(hi, v));
	const patch: Partial<FinalCutTrack> = {};
	if (edge === 'in') {
		patch.srcInSec = Math.round(v * 10) / 10;
		if ((t.srcOutSec ?? 0) > 0 && patch.srcInSec! >= t.srcOutSec!) {
			patch.srcInSec = Math.max(0, Math.round((t.srcOutSec! - 0.1) * 10) / 10);
		}
	} else {
		patch.srcOutSec = Math.round(v * 10) / 10;
	}
	return patch;
}

// ── Time formatting (pure) ──────────────────────────────────────────────────

/** `m:ss` wall-clock for a seconds value (the cut-head / track placement
 *  labels). Pure — was an inline arrow in the component. */
export const fmtTime = (s: number): string =>
	`${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;


/** Crossfade overlap in frames (the 'crossfade' transition default). */
export const CROSSFADE_F = 12;

/**
 * Assemble the full final-cut sidecar from the live editor state (no side
 * effects). The ranges + transitions derive from the pipes; the sound tracks
 * and mastering knobs come straight through. This is the single source the
 * "Compose final" button and the debounced `save_final_cut` both send, so a
 * byte-stable test here is the whole decompose guardrail.
 *
 * T5.2: when a v1 `composition` document is supplied, it is emitted as the
 * `audioComposition` sub-document and `tracks` is OMITTED — the contract §1
 * rule (the UI works with the composition directly; `tracks[]` is never a
 * parallel system). Omitting composition keeps the pre-T5.2 byte shape for
 * legacy call sites (the P5 backend migrates those on the render path).
 */
export function buildCut(input: {
	rows: readonly CutRow[];
	ranges: Readonly<Record<string, { in: number; out: number }>>;
	transitions: Readonly<Record<string, FinalCutTransition>>;
	origGain: number;
	includeOrigAudio: boolean;
	tracks?: readonly FinalCutTrack[];
	composition?: SessionAudioComposition | null;
	rangeOf: (pipe: PipeRow) => { in: number; out: number };
	transOf: (id: string) => FinalCutTransition;
}): SessionFinalCut {
	const rangesArr: FinalCutRange[] = input.rows.map((r) => {
		const rg = input.rangeOf(r.pipe);
		return { pipeId: r.pipe.id, in: rg.in, out: rg.out };
	});
	const transArr: FinalCutTransition[] = input.rows
		.slice(0, Math.max(0, input.rows.length - 1))
		.map((r) => input.transOf(r.pipe.id));
	const side: SessionFinalCut = {
		ranges: rangesArr,
		transitions: transArr,
		originalGainDb: input.origGain,
		includeOriginalAudio: input.includeOrigAudio,
	};
	if (input.composition && input.composition.version >= 1) {
		// v1 composition: emit the document; the legacy tracks[] field is
		// deliberately absent (never a parallel system).
		side.audioComposition = input.composition;
	} else if (input.tracks) {
		// Pre-T5.2 caller (or a legacy session mid-migration): emit tracks[].
		side.tracks = input.tracks.map((t) => ({ ...t }));
	}
	return side;
}

/** The production-default mastering preset (target −14 LUFS, bus comp +
 *  limiter + loudnorm on, DSP post-pass all off). A component with no loaded
 *  preset seeds from here. */
export function defaultPreset(): CompositionPreset {
	return {
		targetLufs: -14,
		truePeakDb: -1.5,
		lra: 11,
		normalizeEnabled: true,
		busCompressEnabled: true,
		busThresholdDb: -20,
		busRatio: 2,
		busAttackMs: 30,
		busReleaseMs: 250,
		busKneeDb: 6,
		busMakeupDb: 0,
		limiterEnabled: true,
		limiterThresholdDb: -1.5,
		laneHighpassHz: 40,
		laneLowShelfDb: 0,
		laneLowShelfHz: 80,
		laneMidDb: 0,
		laneMidHz: 3000,
		laneMidQ: 1,
		laneHighShelfDb: 0,
		laneHighShelfHz: 12000,
		stereoEnabled: true,
		// DSP post-pass (Rust sample-domain; all off by default).
		dspWaveshaperDrive: 0.0,
		dspDeEsserEnabled: false,
		dspDeEsserThresholdDb: -12,
		dspDeEsserReleaseMs: 80,
		dspLimiterEnabled: false,
		dspLimiterWindowMs: 5,
		dspLimiterGainSmoothing: 0.8,
		dspSidechainEnabled: false,
		dspSidechainAmountDb: 6,
		dspSidechainThresholdDb: -6,
	};
}

/** Resolve the effective range for a pipe: the editor's override when present,
 *  else the full pipe (in 0 → out lengthFrames). */
export function rangeOf(
	ranges: Readonly<Record<string, { in: number; out: number }>>,
	pipe: PipeRow,
): { in: number; out: number } {
	return ranges[pipe.id] ?? { in: 0, out: pipe.lengthFrames };
}

/** Resolve the effective transition for a junction: the editor's override when
 *  present, else the match-cut default (no crossfade). */
export function transOf(
	transitions: Readonly<Record<string, FinalCutTransition>>,
	id: string,
): FinalCutTransition {
	return transitions[id] ?? { pipeId: id, kind: 'match_cut', xfadeFrames: 0 };
}

/** Pure clamp for a pipe source-range edge edit: `in` may never reach `out`
 *  (the range stays non-empty, out > in) and `out` may never go below `in+1`
 *  or past the pipe length. This is the exact invariant the editor used to
 *  enforce by hand in `setRange` — factored out so it is unit-testable and
 *  the slice components stay presentational. */
export function nextRange(
	cur: { in: number; out: number },
	len: number,
	edge: 'in' | 'out',
	raw: number,
): { in: number; out: number } {
	const v = Number.isFinite(raw) ? Math.round(raw) : cur[edge];
	return edge === 'in'
		? { in: Math.min(Math.max(0, v), cur.out - 1), out: cur.out }
		: { in: cur.in, out: Math.max(cur.in + 1, Math.min(len, v)) };
}

/** Pure next-transition for a junction: a crossfade carries the fixed
 *  CROSSFADE_F overlap, every other kind is a hard boundary (0 frames). */
export function nextTrans(
	id: string,
	value: FinalCutTransition['kind'],
): FinalCutTransition {
	return { pipeId: id, kind: value, xfadeFrames: value === 'crossfade' ? CROSSFADE_F : 0 };
}

// ── T1.3: canonical master-timeline mirror ───────────────────────────────────
// The frontend's second approximation (usedFrames + overlapFrames) is
// replaced by this PURE mirror of the Rust `PipeTimeline` service
// (src-tauri/src/commands/pipeline_timeline.rs). Same formulas: sequential
// concat windows, crossfade = symmetric cut (tail floor(n/2), head the
// rest), per-clip fps with session-fps fallback. Parity with the backend is
// locked by JSON-fixture tests in tests/unit/cutTimeline.test.ts (T1.4).
// The component keeps calling this SYNCHRONOUSLY for instant display; the
// backend command `get_pipe_timeline` is the ground truth for persisted
// `placeLenFrames` values on mixed-fps sessions.

export interface CutPipeWindow {
	pipeId: string;
	startFrame: number;
	lenFrames: number;
}

export interface CutPipeTimeline {
	totalFrames: number;
	totalSec: number;
	windows: CutPipeWindow[];
}

/** Canonical cut windows + total, exact integer-frame math (no float
 *  accumulation), mirroring the Rust service. `fps` per pipe, session fps
 *  when a pipe has none; `transitions` crossfade frames cut symmetrically. */
export function buildPipeTimeline(
	pipes: ReadonlyArray<{ id: string; inFrame: number; outFrame: number; fps?: number }>,
	sessionFps: number,
	// P2: `transitions` is accepted for call-site compatibility but
	// intentionally ignored. The audio master timeline is the SEQUENTIAL
	// CONCAT of the per-pipe source windows at their own fps — it follows
	// the actual video backbone, which is a sequential concat with signed
	// trims and does NOT render xfade blends (T0.1). Applying xfade cuts
	// to audio would desync every placement from the picture. When a real
	// xfade-blend renderer is added to the video graph, all five paths
	// (get_pipe_timeline / compose / validate / preview / this mirror) must
	// be updated together via one shared helper.
	_transitions?: ReadonlyArray<{ pipeId: string; kind: string; xfadeFrames?: number }>,
): CutPipeTimeline {
	const fps0 = Math.max(1, sessionFps || 24);
	let cursor = 0;
	const windows: CutPipeWindow[] = [];
	for (const p of pipes) {
		const fps = p.fps && p.fps > 0 ? p.fps : fps0;
		const base = Math.max(0, p.outFrame - p.inFrame);
		// The pipe's contribution in session-fps frames: (base × session_fps)
		// ÷ clip_fps, rounded — mirrors the Rust rational total_frames at the
		// session-fps grid. No float accumulation across the film.
		const eff = fps === fps0 ? base : Math.round((base * fps0) / fps);
		windows.push({ pipeId: p.id, startFrame: cursor, lenFrames: eff });
		cursor += eff;
	}
	return {
		totalFrames: cursor,
		totalSec: cursor / fps0,
		windows,
	};
}
