// Cube test suite: src/lib/cutStore.ts (the pure final-cut data-model builders
// hoisted out of CutPanel.svelte). Own module, own tests, own contract — the
// generation.rs precedent. These lock the emitted wire shape so every later
// CutPanel slice that touches buildCut/defaultPreset/rangeOf/transOf must pass
// here or the byte-stable sidecar contract is broken.
import { describe, expect, it } from 'vitest';
import {
	buildCut,
	defaultPreset,
	rangeOf,
	transOf,
	CROSSFADE_F,
} from '../../src/lib/cutStore';
import type { FinalCutTrack, PipeRow } from '../../src/types/app';

function pipe(id: string, len: number): PipeRow {
	return {
		id,
		name: id,
		lengthFrames: len,
	} as unknown as PipeRow;
}

describe('rangeOf', () => {
	it('falls back to the full pipe when no override exists', () => {
		const p = pipe('p1', 40);
		expect(rangeOf({}, p)).toEqual({ in: 0, out: 40 });
	});

	it('honours the editor override when present', () => {
		const p = pipe('p1', 40);
		expect(rangeOf({ p1: { in: 8, out: 24 } }, p)).toEqual({ in: 8, out: 24 });
	});
});

describe('transOf', () => {
	it('falls back to the match-cut default (no crossfade)', () => {
		expect(transOf({}, 'p1')).toEqual({ pipeId: 'p1', kind: 'match_cut', xfadeFrames: 0 });
	});

	it('honours a crossfade override with the locked overlap', () => {
		const t = transOf({ p1: { pipeId: 'p1', kind: 'crossfade', xfadeFrames: CROSSFADE_F } }, 'p1');
		expect(t.kind).toBe('crossfade');
		expect(t.xfadeFrames).toBe(CROSSFADE_F);
	});
});

describe('defaultPreset', () => {
	it('is the production −14 LUFS default (loudness + bus comp + limiter on)', () => {
		const p = defaultPreset();
		expect(p.targetLufs).toBe(-14);
		expect(p.normalizeEnabled).toBe(true);
		expect(p.busCompressEnabled).toBe(true);
		expect(p.limiterEnabled).toBe(true);
	});

	it('leaves the DSP post-pass entirely off by default', () => {
		const p = defaultPreset();
		expect(p.dspWaveshaperDrive).toBe(0.0);
		expect(p.dspDeEsserEnabled).toBe(false);
		expect(p.dspLimiterEnabled).toBe(false);
		expect(p.dspSidechainEnabled).toBe(false);
	});
});

describe('buildCut', () => {
	const rows = [pipe('p1', 40), pipe('p2', 56), pipe('p3', 88)].map((p, i) => ({
		pipe: p,
		idx: i,
		done: i < 2,
		hasVideo: i < 2,
	}));
	const rangeOfF = (p: PipeRow) => rangeOf({}, p);
	const transOfF = (id: string) => transOf({}, id);

	it('emits one range per pipe, but N-1 transitions (junctions, not the tail)', () => {
		const cut = buildCut({
			rows, ranges: {}, transitions: {}, origGain: -3, includeOrigAudio: true,
			tracks: [], rangeOf: rangeOfF, transOf: transOfF,
		});
		expect(cut.ranges).toHaveLength(3);
		expect(cut.transitions).toHaveLength(2);
		expect(cut.ranges?.[1]).toEqual({ pipeId: 'p2', in: 0, out: 56 });
		expect(cut.transitions?.[0]).toEqual({ pipeId: 'p1', kind: 'match_cut', xfadeFrames: 0 });
	});

	it('copies tracks by value (the sidecar must not alias the live editor array)', () => {
		const track: FinalCutTrack = { id: 't1', source: 'added', label: 'bed.mp3' };
		const live = [track];
		const cut = buildCut({
			rows, ranges: {}, transitions: {}, origGain: 0, includeOrigAudio: true,
			tracks: live, rangeOf: rangeOfF, transOf: transOfF,
		});
		expect(cut.tracks?.[0]).not.toBe(track);
		expect(cut.tracks?.[0]).toEqual(track);
	});

	it('round-trips the byte-stable sidecar shape (the whole decompose guardrail)', () => {
		const cut = buildCut({
			rows,
			ranges: { p1: { in: 4, out: 32 } },
			transitions: { p2: { pipeId: 'p2', kind: 'crossfade', xfadeFrames: CROSSFADE_F } },
			origGain: -3,
			includeOrigAudio: false,
			tracks: [{ id: 't1', source: 'voice', label: 'voice' }],
			rangeOf: (p) => rangeOf({ p1: { in: 4, out: 32 } }, p),
			transOf: (id) => transOf({ p2: { pipeId: 'p2', kind: 'crossfade', xfadeFrames: CROSSFADE_F } }, id),
		});
		expect(JSON.parse(JSON.stringify(cut))).toEqual({
			ranges: [
				{ pipeId: 'p1', in: 4, out: 32 },
				{ pipeId: 'p2', in: 0, out: 56 },
				{ pipeId: 'p3', in: 0, out: 88 },
			],
			transitions: [
				{ pipeId: 'p1', kind: 'match_cut', xfadeFrames: 0 },
				{ pipeId: 'p2', kind: 'crossfade', xfadeFrames: CROSSFADE_F },
			],
			originalGainDb: -3,
			includeOriginalAudio: false,
			tracks: [{ id: 't1', source: 'voice', label: 'voice' }],
		});
	});
});
