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

/** Crossfade overlap in frames (the 'crossfade' transition default). */
export const CROSSFADE_F = 12;

/**
 * Assemble the full final-cut sidecar from the live editor state (no side
 * effects). The ranges + transitions derive from the pipes; the sound tracks
 * and mastering knobs come straight through. This is the single source the
 * "Compose final" button and the debounced `save_final_cut` both send, so a
 * byte-stable test here is the whole decompose guardrail.
 */
export function buildCut(input: {
	rows: readonly CutRow[];
	ranges: Readonly<Record<string, { in: number; out: number }>>;
	transitions: Readonly<Record<string, FinalCutTransition>>;
	origGain: number;
	includeOrigAudio: boolean;
	tracks: readonly FinalCutTrack[];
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
	return {
		ranges: rangesArr,
		transitions: transArr,
		originalGainDb: input.origGain,
		includeOriginalAudio: input.includeOrigAudio,
		tracks: input.tracks.map((t) => ({ ...t })),
	};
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
