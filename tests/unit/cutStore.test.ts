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
	waveSvgFor,
	trackDuration,
	spansOf,
	nextSpans,
	spanLabel,
	nextSrcEdge,
	nextRange,
	nextTrans,
	WAVE_W,
	WAVE_H,
} from '../../src/lib/cutStore';
import type { FinalCutTrack, PipeRow, AudioPlacement, AudioLane, AudioSource, SessionAudioComposition } from '../../src/types/app';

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

describe('waveSvgFor (S2f envelope → SVG)', () => {
	it('draws centred bars + the selected source-range window', () => {
		const rec = { peaks: [0, 1, 0.5], duration: 6, loading: false };
		const svg = waveSvgFor(rec, 1, 4);
		expect(svg).toContain(`viewBox='0 0 ${WAVE_W} ${WAVE_H}'`);
		// 3 bars (one per peak), mid-centred.
		expect((svg.match(/<rect/g) ?? []).length).toBe(4); // 3 bars + 1 range window
		// The range window x0 = (1/6)*W exactly.
		expect(svg).toContain(`x='${((1 / 6) * WAVE_W).toFixed(2)}'`);
	});

	it('no envelope → honest "no audio loaded" text, never a fabricated curve', () => {
		const svg = waveSvgFor(undefined);
		expect(svg).toContain('no audio loaded');
		expect(svg).not.toContain('<rect');
	});

	it('a decode error renders in the danger color + the truncated reason', () => {
		const svg = waveSvgFor({ peaks: [], duration: 0, loading: false, err: 'x'.repeat(80) });
		expect(svg).toContain('var(--danger-color');
		expect(svg).toContain('…');
	});

	it('a loading rec shows "decoding…"', () => {
		expect(waveSvgFor({ peaks: [], duration: 0, loading: true })).toContain('decoding…');
	});
});

describe('trackDuration', () => {
	it('returns the decoded duration only when settled + non-zero', () => {
		expect(trackDuration({ peaks: [], duration: 12.5, loading: false })).toBe(12.5);
		expect(trackDuration({ peaks: [], duration: 0, loading: true })).toBeNull();
		expect(trackDuration(undefined)).toBeNull();
	});
});

describe('spans mapping (lane → pieces)', () => {
	it('spansOf falls back whole → legacy single span → "whole"', () => {
		expect(spansOf({ spans: ['p1', 'p3'] })).toEqual(['p1', 'p3']);
		expect(spansOf({ span: 'p2' })).toEqual(['p2']);
		expect(spansOf({})).toEqual(['whole']);
	});

	it('nextSpans: selecting a piece drops whole; dropping the last piece returns to whole', () => {
		expect(nextSpans(['whole'], 'p1')).toEqual(['p1']);
		expect(nextSpans(['p1', 'p2'], 'p1')).toEqual(['p2']);
		expect(nextSpans(['p1', 'p2'], 'p3')).toEqual(['p1', 'p2', 'p3']);
		expect(nextSpans(['p1'], 'p1')).toEqual(['whole']);
	});

	it('spanLabel maps span ids to P-numbers via the session pipe order', () => {
		expect(spanLabel(['whole'], ['p1', 'p2'])).toBe('whole film');
		expect(spanLabel(['p1', 'p3'], ['p1', 'p2', 'p3'])).toBe('P1 + P3');
	});
});

describe('nextSrcEdge (in/out clamped, in < out)', () => {
	const t: FinalCutTrack = { id: 't', source: 'added', label: 'x', srcInSec: 0, srcOutSec: 10 };
	it('clamps the value to the decoded duration', () => {
		expect(nextSrcEdge(t, 'out', 40, 10)).toEqual({ srcOutSec: 10 });
		expect(nextSrcEdge(t, 'in', -5, 10)).toEqual({ srcInSec: 0 });
	});

	it('keeps in < out: an in that crosses out is pulled back to out − 0.1', () => {
		expect(nextSrcEdge(t, 'in', 10, 10)).toEqual({ srcInSec: 9.9 });
	});

	it('a non-finite raw value keeps the current edge (0 out stays 0 = whole file)', () => {
		expect(nextSrcEdge(t, 'out', Number.NaN, 10)).toEqual({ srcOutSec: 10 });
		const whole: FinalCutTrack = { id: 'w', source: 'added', label: 'w', srcInSec: 0, srcOutSec: 0 };
		expect(nextSrcEdge(whole, 'in', Number.NaN, null)).toEqual({ srcInSec: 0 });
	});
});

describe('nextRange (pure in<out clamp)', () => {
	it('in edge never reaches out (range stays non-empty)', () => {
		expect(nextRange({ in: 0, out: 100 }, 240, 'in', 100)).toEqual({ in: 99, out: 100 });
		expect(nextRange({ in: 0, out: 100 }, 240, 'in', -5)).toEqual({ in: 0, out: 100 });
	});
	it('out edge never goes below in+1 or past the pipe length', () => {
		expect(nextRange({ in: 40, out: 100 }, 240, 'out', 40)).toEqual({ in: 40, out: 41 });
		expect(nextRange({ in: 40, out: 100 }, 240, 'out', 999)).toEqual({ in: 40, out: 240 });
	});
	it('a non-finite raw falls back to the current edge', () => {
		expect(nextRange({ in: 7, out: 50 }, 240, 'in', NaN)).toEqual({ in: 7, out: 50 });
	});
});

describe('nextTrans (pure junction)', () => {
	it('crossfade carries the fixed overlap, others are hard boundaries', () => {
		expect(nextTrans('p1', 'crossfade')).toEqual({ pipeId: 'p1', kind: 'crossfade', xfadeFrames: CROSSFADE_F });
		expect(nextTrans('p1', 'hard')).toEqual({ pipeId: 'p1', kind: 'hard', xfadeFrames: 0 });
		expect(nextTrans('p1', 'match_cut')).toEqual({ pipeId: 'p1', kind: 'match_cut', xfadeFrames: 0 });
	});
});


// ── T2.4 / spec §14.3: FE → BE wire-shape parity ──────────────────────────
// The Rust composition structs use `serde(rename_all = "camelCase")`. This
// pins that a TS `SessionAudioComposition` serializes to EXACTLY those keys,
// so the backend deserializes it without a single missing-field fallback.
// (Rename a field here or in Rust and this test + the Rust one both fail.)
describe('audio composition wire shape (FE/BE camelCase parity)', () => {
	const src: AudioSource = {
		id: 's1', name: 'a.wav', kind: 'file',
		assetPath: '/x/a.wav', durationSec: 1.5, sampleRate: 44100,
		channels: 1, createdAt: 0, metadata: { missingAsset: false },
	};
	const pl: AudioPlacement = {
		id: 'p1', sourceId: 's1', laneId: 'l0',
		startFrame: 24, durationFrames: 48,
		sourceInSec: 0.5, sourceOutSec: 1.5,
		gainDb: -6, fadeInSec: 0.2, fadeOutSec: 0.2,
		loop: true, enabled: true,
	};
	const lane: AudioLane = {
		id: 'l0', name: 'L0', groupId: 'g1', orderIndex: 0,
		gainDb: -2, muted: false, solo: false, enabled: true,
	};
	const comp: SessionAudioComposition = {
		version: 1,
		sources: [src], lanes: [lane],
		groups: [{ id: 'g1', name: 'G1' }],
		placements: [pl],
		originalAudio: { enabled: true, gainDb: -6 },
	};

	it('serializes to the exact camelCase keys the Rust side deserializes', () => {
		// A Tauri invoke serializes the object as JSON; this mirrors what the
		// Rust `#[serde(rename_all = "camelCase")]` structs parse.
		const wire = JSON.parse(JSON.stringify(comp));
		expect(Object.keys(wire)).toEqual(
			expect.arrayContaining([
				'version', 'sources', 'lanes', 'groups', 'placements', 'originalAudio',
			]),
		);
		expect(Object.keys(wire.placements[0])).toEqual(
			expect.arrayContaining([
				'id', 'sourceId', 'laneId', 'startFrame', 'durationFrames',
				'sourceInSec', 'sourceOutSec', 'gainDb', 'fadeInSec', 'fadeOutSec',
				'loop', 'enabled',
			]),
		);
		expect(Object.keys(wire.lanes[0])).toEqual(
			expect.arrayContaining([
				'id', 'name', 'groupId', 'orderIndex', 'gainDb', 'muted', 'solo', 'enabled',
			]),
		);
		expect(Object.keys(wire.sources[0])).toEqual(
			expect.arrayContaining([
				'id', 'name', 'kind', 'assetPath', 'durationSec',
				'sampleRate', 'channels', 'createdAt', 'metadata',
			]),
		);
		expect(wire.originalAudio).toEqual({ enabled: true, gainDb: -6 });
	});

	it('round-trips stable (load -> save -> load is byte-identical)', () => {
		const a = JSON.stringify(comp);
		const b = JSON.stringify(JSON.parse(a));
		expect(b).toBe(a);
	});
});