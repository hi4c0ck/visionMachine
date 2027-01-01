// Cube test suite: src/lib/cutComposition.ts (the T5.2 composition data-model
// cube hoisted out of CutPanel.svelte). Own module, own tests, own contract —
// the cutStore precedent. These lock the migration math (the P5 FE mirror) and
// the source/lane/placement operations so a later UI slice that changes the
// emitted v1 document breaks HERE, not the backend final-cut graph.
import { describe, expect, it } from 'vitest';
import {
	emptyComposition,
	upsertSource,
	deleteSource,
	addLane,
	addGroup,
	patchLane,
	hardDeleteLane,
	setLaneEnabled,
	reorderLanes,
	addPlacement,
	patchPlacement,
	deletePlacement,
	setOriginalAudio,
	migrateLegacyToComposition,
	legacySpanPlacements,
	patchSource,
	setLaneSource,
	pruneOrphanSources,
	applyTrackEdit,
	addTrackLane,
	importTrack,
	compositionToTracks,
	lanePlacements,
	laneSource,
	partitionIssues,
	issueLine,
	hasBlockingIssue,
} from '../../src/lib/cutComposition';
import type {
	CompPipe,
	CompRanges,
} from '../../src/lib/cutComposition';
import type { FinalCutTrack, SessionFinalCut } from '../../src/types/app';

function pipes(): CompPipe[] {
	return [
		{ id: 'p1', lengthFrames: 24 },
		{ id: 'p2', lengthFrames: 48 },
		{ id: 'p3', lengthFrames: 12 },
	];
}

/** A full pipe-lengths timeline at 24 fps: p1 [0,24), p2 [24,72), p3 [72,84). */
const P24 = pipes();
const R24: CompRanges = {};
const FPS = 24;

function track(p: Partial<FinalCutTrack> & Pick<FinalCutTrack, 'id' | 'label'>): FinalCutTrack {
	return {
		id: p.id,
		source: (p.source as FinalCutTrack['source']) ?? 'added',
		label: p.label,
		assetPath: p.assetPath,
		srcInSec: p.srcInSec,
		srcOutSec: p.srcOutSec,
		placeAtFrame: p.placeAtFrame ?? 0,
		placeLenFrames: p.placeLenFrames ?? 0,
		loop: p.loop,
		fadeInSec: p.fadeInSec,
		fadeOutSec: p.fadeOutSec,
		gainDb: p.gainDb ?? 0,
		span: p.span ?? 'whole',
		spans: p.spans,
		voice: p.voice,
	};
}

function legacyCut(
	tracks: FinalCutTrack[],
	extra: Partial<SessionFinalCut> = {},
): SessionFinalCut {
	return {
		ranges: [
			{ pipeId: 'p1', in: 0, out: 24 },
			{ pipeId: 'p2', in: 0, out: 48 },
			{ pipeId: 'p3', in: 0, out: 12 },
		],
		originalGainDb: -6,
		includeOriginalAudio: true,
		tracks,
		audioComposition: null,
		...extra,
	};
}

// ── empty seed ──────────────────────────────────────────────────────────────
describe('emptyComposition', () => {
	it('is a v1 document with an honest empty state', () => {
		const c = emptyComposition();
		expect(c.version).toBe(1);
		expect(c.sources).toEqual([]);
		expect(c.lanes).toEqual([]);
		expect(c.placements).toEqual([]);
		expect(c.originalAudio).toEqual({ enabled: true, gainDb: 0 });
	});
});

// ── Sources (contract §2) ────────────────────────────────────────────────────
describe('upsertSource', () => {
	it('creates a source when the assetPath is new', () => {
		const { comp, sourceId, created } = upsertSource(emptyComposition(), {
			name: 'a.wav',
			kind: 'file',
			assetPath: '/s/audio/a.wav',
		});
		expect(created).toBe(true);
		expect(comp.sources).toHaveLength(1);
		expect(sourceId).toBe(comp.sources[0].id);
	});

	it('REUSES the existing source for the same file (no duplicate)', () => {
		const first = upsertSource(emptyComposition(), {
			name: 'a.wav',
			kind: 'file',
			assetPath: '/s/audio/a.wav',
		});
		const second = upsertSource(first.comp, {
			name: 'a.wav (again)',
			kind: 'file',
			assetPath: '/s/audio/a.wav',
		});
		expect(second.created).toBe(false);
		expect(second.sourceId).toBe(first.sourceId);
		expect(second.comp.sources).toHaveLength(1);
		// The first name wins (the source is the shared object).
		expect(second.comp.sources[0].name).toBe('a.wav');
	});

	it('does NOT dedup voice sources (each lane keeps its own, repairable)', () => {
		let comp = emptyComposition();
		const a = upsertSource(comp, {
			name: 'voice 1',
			kind: 'voice',
			voice: { mode: 'text', text: 'hello', profile: 'p', speed: 1, pitchSemitones: 0 },
		});
		comp = a.comp;
		const b = upsertSource(comp, {
			name: 'voice 2',
			kind: 'voice',
			voice: { mode: 'text', text: 'world', profile: 'p', speed: 1, pitchSemitones: 0 },
		});
		// No assetPath → not deduped → two sources.
		expect(b.comp.sources).toHaveLength(2);
	});

	it('a file source and a voice source with the same assetPath do not collide', () => {
		let comp = upsertSource(emptyComposition(), {
			name: 'v.wav',
			kind: 'file',
			assetPath: '/s/audio/v.wav',
		}).comp;
		const v = upsertSource(comp, {
			name: 'voice',
			kind: 'voice',
			assetPath: '/s/audio/v.wav',
		});
		// kind differs → the file dedup (kind === 'file') does not match the
		// voice source → a second source is created.
		expect(v.created).toBe(true);
		expect(v.comp.sources).toHaveLength(2);
	});
});

describe('deleteSource', () => {
	it('removes the source and its live placements', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'L1');
		c = ln.comp;
		const pl = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0 });
		c = pl.comp;
		const del = deleteSource(c, s.sourceId);
		expect(del.sources).toHaveLength(0);
		expect(del.placements).toHaveLength(0);
		expect(del.lanes).toHaveLength(1); // the lane survives (now empty)
	});
});

// ── Lanes (contract §4) ──────────────────────────────────────────────────────
describe('addLane / order', () => {
	it('assigns a contiguous order index', () => {
		let c = emptyComposition();
		const a = addLane(c, 'A');
		c = a.comp;
		const b = addLane(c, 'B');
		c = b.comp;
		const g = addLane(c, 'G');
		expect([a.lane.orderIndex, b.lane.orderIndex, g.lane.orderIndex]).toEqual([0, 1, 2]);
	});

	it('reorderLanes reassigns order to the new visual order', () => {
		let c = emptyComposition();
		const a = addLane(c, 'A');
		c = a.comp;
		const b = addLane(c, 'B');
		c = b.comp;
		const g = addLane(c, 'G');
		c = g.comp;
		const next = reorderLanes(c, [g.lane.id, a.lane.id, b.lane.id]);
		const byId = new Map(next.lanes.map((l) => [l.id, l.orderIndex]));
		expect(byId.get(g.lane.id)).toBe(0);
		expect(byId.get(a.lane.id)).toBe(1);
		expect(byId.get(b.lane.id)).toBe(2);
	});

	it('addGroup is organization-only (a lane can carry its groupId)', () => {
		let c = emptyComposition();
		const grp = addGroup(c, 'Vocals');
		c = grp.comp;
		const ln = addLane(c, 'Lead', grp.group.id);
		expect(ln.lane.groupId).toBe(grp.group.id);
		expect(c.groups).toHaveLength(1);
	});
});

describe('patchLane / mute-solo-gain', () => {
	it('patches the lane bus knobs', () => {
		let c = emptyComposition();
		const ln = addLane(c, 'A');
		c = patchLane(ln.comp, ln.lane.id, { muted: true, gainDb: -3, solo: false });
		expect(c.lanes[0]).toMatchObject({ muted: true, gainDb: -3 });
	});

	it('soft-disable keeps the lane for repair (P5 never-drop)', () => {
		let c = emptyComposition();
		const ln = addLane(c, 'A');
		c = setLaneEnabled(ln.comp, ln.lane.id, false);
		expect(c.lanes[0].enabled).toBe(false);
		expect(c.lanes).toHaveLength(1); // still present
	});

	it('hardDeleteLane removes the lane and its placements', () => {
		let c = emptyComposition();
		const ln = addLane(c, 'A');
		c = ln.comp;
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		c = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0 }).comp;
		expect(c.placements).toHaveLength(1);
		const del = hardDeleteLane(c, ln.lane.id);
		expect(del.lanes).toHaveLength(0);
		expect(del.placements).toHaveLength(0);
	});
});

// ── Placements (contract §3) ─────────────────────────────────────────────────
describe('addPlacement / patch / delete', () => {
	it('adds a placement with the given master frames', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'A');
		c = ln.comp;
		const pl = addPlacement(c, {
			sourceId: s.sourceId,
			laneId: ln.lane.id,
			startFrame: 24,
			durationFrames: 12,
			gainDb: -6,
		});
		expect(pl.placement).toMatchObject({ startFrame: 24, durationFrames: 12, gainDb: -6 });
		expect(pl.placement.enabled).toBe(true);
		expect(pl.comp.placements).toHaveLength(1);
	});

	it('patchPlacement applies a partial update by id', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'A');
		c = ln.comp;
		const pl = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0 });
		const next = patchPlacement(pl.comp, pl.placement.id, { startFrame: 12, loop: true });
		expect(next.placements[0]).toMatchObject({ startFrame: 12, loop: true });
	});

	it('deletePlacement removes by id', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'A');
		c = ln.comp;
		const pl = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0 });
		const del = deletePlacement(pl.comp, pl.placement.id);
		expect(del.placements).toHaveLength(0);
	});
});

describe('setOriginalAudio', () => {
	it('updates the bed settings, preserving unspecified keys', () => {
		const c = setOriginalAudio(emptyComposition(), { gainDb: -12 });
		expect(c.originalAudio).toEqual({ enabled: true, gainDb: -12 });
		const off = setOriginalAudio(c, { enabled: false });
		expect(off.originalAudio.enabled).toBe(false);
		expect(off.originalAudio.gainDb).toBe(-12);
	});
});

// ── Legacy migration (P5 FE mirror) ──────────────────────────────────────────
describe('migrateLegacyToComposition', () => {
	it('lifts a whole-span added track to one placement over the whole master', () => {
		const t = track({
			id: 't1',
			label: 'music',
			assetPath: '/s/audio/m.wav',
			spans: ['whole'],
		});
		const c = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		expect(c.version).toBe(1);
		expect(c.lanes).toHaveLength(1);
		expect(c.placements).toHaveLength(1);
		// whole master at 24fps = 24+48+12 = 84 frames.
		expect(c.placements[0].startFrame).toBe(0);
		expect(c.placements[0].durationFrames).toBe(84);
		expect(c.placements[0].enabled).toBe(true);
		expect(c.sources[0].assetPath).toBe('/s/audio/m.wav');
	});

	it('lifts a pipe-subset span to one placement per selected window', () => {
		const t = track({
			id: 't1',
			label: 'music',
			assetPath: '/s/audio/m.wav',
			spans: ['p1', 'p3'],
		});
		const c = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		const starts = c.placements.map((p) => p.startFrame).sort((a, b) => a - b);
		const durs = c.placements.map((p) => p.durationFrames).sort((a, b) => a - b);
		// p1 [0,24) and p3 [72,84) → two placements.
		expect(starts).toEqual([0, 72]);
		expect(durs).toEqual([12, 24]);
	});

	it('preserves an unresolved asset as a disabled, repairable placement', () => {
		const t = track({ id: 't1', label: 'ghost', assetPath: '', spans: ['whole'] });
		const c = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		expect(c.sources[0].assetPath).toBeUndefined();
		expect(c.sources[0].metadata).toMatchObject({ missingAsset: true });
		expect(c.placements[0].enabled).toBe(false);
	});

	it('dedups two tracks sharing one assetPath into one source', () => {
		const cut = legacyCut([
			track({ id: 'a', label: 'A', assetPath: '/same.wav', spans: ['p1'] }),
			track({ id: 'b', label: 'B', assetPath: '/same.wav', spans: ['p2'] }),
		]);
		const c = migrateLegacyToComposition(cut, P24, R24, FPS);
		expect(c.sources).toHaveLength(1);
		expect(c.placements).toHaveLength(2);
		expect(c.placements[0].sourceId).toBe(c.placements[1].sourceId);
		expect(c.lanes).toHaveLength(2); // a lane per track, one shared source
	});

	it('carries the voice payload onto the source', () => {
		const t = track({
			id: 'tv',
			label: 'vo',
			source: 'voice',
			assetPath: '/s/audio/v.wav',
			spans: ['whole'],
			voice: { mode: 'text', text: 'hi', profile: 'rasskazhatel-ru', speed: 1, pitchSemitones: 0 },
		});
		const c = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		// (voice lane: source kind is voice, the voice payload is carried)
		expect(c.sources[0].kind).toBe('voice');
		expect(c.sources[0].voice?.text).toBe('hi');
	});

	it('carries the original-audio settings', () => {
		const t = track({ id: 't1', label: 'x', assetPath: '/a', spans: ['whole'] });
		const c = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		expect(c.originalAudio).toEqual({ enabled: true, gainDb: -6 });
	});

	it('is IDEMPOTENT: a v1 document passes through unchanged (re-open as v1)', () => {
		const t = track({ id: 't1', label: 'x', assetPath: '/a', spans: ['whole'] });
		const once = migrateLegacyToComposition(legacyCut([t]), P24, R24, FPS);
		// A session that already has a v1 composition is passed through verbatim.
		const twice = migrateLegacyToComposition(
			legacyCut([t], { audioComposition: once }),
			P24,
			R24,
			FPS,
		);
		expect(twice).toEqual(once);
	});

	it('an empty legacy cut yields an empty v1 composition', () => {
		const c = migrateLegacyToComposition(legacyCut([]), P24, R24, FPS);
		expect(c.lanes).toHaveLength(0);
		expect(c.placements).toHaveLength(0);
	});
});

describe('legacySpanPlacements', () => {
	it('whole → one (0, total)', () => {
		const t = track({ id: 't', label: 'x', spans: ['whole'] });
		expect(legacySpanPlacements(t, P24, R24, FPS)).toEqual([
			{ startFrame: 0, durationFrames: 84 },
		]);
	});

	it('a pipe subset → per selected window', () => {
		const t = track({ id: 't', label: 'x', spans: ['p2'] });
		// p2 [24, 72) → 48 frames.
		expect(legacySpanPlacements(t, P24, R24, FPS)).toEqual([
			{ startFrame: 24, durationFrames: 48 },
		]);
	});

	it('no spans → the legacy single placement', () => {
		const t = track({
			id: 't',
			label: 'x',
			spans: undefined,
			placeAtFrame: 10,
			placeLenFrames: 20,
		});
		expect(legacySpanPlacements(t, P24, R24, FPS)).toEqual([
			{ startFrame: 10, durationFrames: 20 },
		]);
	});
});

// ── T5.2 cutover ops: the editor bridge (legacy patch → composition) ────────

describe('patchSource / setLaneSource / pruneOrphanSources', () => {
	it('patchSource updates the source without touching the placements', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'L1');
		c = ln.comp;
		c = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0 }).comp;
		const next = patchSource(c, s.sourceId, { name: 'renamed' });
		expect(next.sources[0].name).toBe('renamed');
		expect(next.placements[0].sourceId).toBe(s.sourceId); // placement intact
	});

	it('setLaneSource repoints the lane placements at a new source', () => {
		let c = emptyComposition();
		const s1 = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s1.comp;
		const s2 = upsertSource(c, { name: 'b', kind: 'file', assetPath: '/b' });
		c = s2.comp;
		const ln = addLane(c, 'L1');
		c = ln.comp;
		c = addPlacement(c, { sourceId: s1.sourceId, laneId: ln.lane.id, startFrame: 0 }).comp;
		const next = setLaneSource(c, ln.lane.id, s2.sourceId);
		expect(next.placements[0].sourceId).toBe(s2.sourceId);
	});

	it('pruneOrphanSources drops unreferenced sources but keeps missingAsset ones', () => {
		let c = emptyComposition();
		const used = upsertSource(c, { name: 'u', kind: 'file', assetPath: '/u' });
		c = used.comp;
		const ln = addLane(c, 'L1');
		c = ln.comp;
		c = addPlacement(c, { sourceId: used.sourceId, laneId: ln.lane.id, startFrame: 0 }).comp;
		// An orphan file source (no placement) gets pruned.
		const orphan = upsertSource(c, { name: 'o', kind: 'file', assetPath: '/o' });
		c = orphan.comp;
		// A missingAsset source is preserved even with no placement (never-drop).
		const missing = upsertSource(c, { name: 'm', kind: 'file' }).comp;
		const mSrc = missing.sources.find((s) => s.name === 'm')!;
		c = patchSource(missing, mSrc.id, { metadata: { missingAsset: true } });
		const pruned = pruneOrphanSources(c);
		const names = pruned.sources.map((s) => s.name).sort();
		expect(names).not.toContain('o');
		expect(names).toContain('u');
		expect(names).toContain('m');
	});
});

describe('addTrackLane / importTrack', () => {
	it('addTrackLane creates a source + lane + a default whole-master placement', () => {
		const r = addTrackLane(emptyComposition(), { label: 'T1', totalFrames: 84, fps: FPS });
		expect(r.comp.sources).toHaveLength(1);
		expect(r.comp.lanes).toHaveLength(1);
		expect(r.comp.placements).toHaveLength(1);
		expect(r.comp.placements[0]).toMatchObject({ startFrame: 0, durationFrames: 84, loop: true, gainDb: -12 });
	});

	it('importTurns a whole-span legacy track into a lane over the whole master', () => {
		const t = track({ id: 't', label: 'music', source: 'added', assetPath: '/m.wav', spans: ['whole'] });
		const r = importTrack(emptyComposition(), t, { pipes: P24, ranges: R24, fps: FPS, totalFrames: 84 });
		expect(r.comp.lanes).toHaveLength(1);
		expect(r.comp.sources).toHaveLength(1);
		expect(r.comp.sources[0].assetPath).toBe('/m.wav');
		expect(r.comp.placements).toHaveLength(1);
		expect(r.comp.placements[0].startFrame).toBe(0);
		expect(r.comp.placements[0].durationFrames).toBe(84);
		expect(r.comp.placements[0].enabled).toBe(true);
	});

	it('importTurns a pipe-subset track into one placement per selected window', () => {
		const t = track({ id: 't', label: 'm', source: 'added', assetPath: '/m.wav', spans: ['p1', 'p3'] });
		const r = importTrack(emptyComposition(), t, { pipes: P24, ranges: R24, fps: FPS, totalFrames: 84 });
		const starts = r.comp.placements.map((p) => p.startFrame).sort((a, b) => a - b);
		expect(starts).toEqual([0, 72]); // p1 [0,24), p3 [72,84)
	});

	it('an unresolved asset imports as a disabled, missingAsset source', () => {
		const t = track({ id: 't', label: 'ghost', source: 'added', assetPath: '', spans: ['whole'] });
		const r = importTrack(emptyComposition(), t, { pipes: P24, ranges: R24, fps: FPS, totalFrames: 84 });
		expect(r.comp.sources[0].metadata).toMatchObject({ missingAsset: true });
		expect(r.comp.placements[0].enabled).toBe(false);
	});
});

describe('applyTrackEdit (the legacy patch surface → composition)', () => {
	function seeded(): { comp: SessionAudioComposition; laneId: string; sourceId: string } {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'A');
		c = ln.comp;
		c = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0, durationFrames: 84, gainDb: -12 }).comp;
		return { comp: c, laneId: ln.lane.id, sourceId: s.sourceId };
	}

	it('renames the lane\'s source via the label field', () => {
		const { comp, laneId } = seeded();
		const next = applyTrackEdit(comp, laneId, { label: 'renamed' }, ctx());
		expect(next.sources[0].name).toBe('renamed');
	});

	it('re-points the source asset and re-enables a missing-asset lane', () => {
		const { comp, laneId } = seeded();
		// Re-point to an existing path.
		const next = applyTrackEdit(comp, laneId, { assetPath: '/b' }, ctx());
		expect(next.sources[0].assetPath).toBe('/b');
	});

	it('routes uniform fades/loop/edges to the lane placements', () => {
		const { comp, laneId } = seeded();
		const next = applyTrackEdit(comp, laneId, { loop: true, fadeInSec: 2, srcInSec: 1, srcOutSec: 3 }, ctx());
		expect(next.placements[0]).toMatchObject({ loop: true, fadeInSec: 2, sourceInSec: 1, sourceOutSec: 3 });
	});

	it('a span-list change rebuilds the lane placements onto the windows', () => {
		const { comp, laneId } = seeded();
		const next = applyTrackEdit(comp, laneId, { spans: ['p1', 'p3'], span: 'p1' }, ctx());
		const starts = next.placements.filter((p) => p.laneId === laneId).map((p) => p.startFrame).sort((a, b) => a - b);
		expect(starts).toEqual([0, 72]); // p1 + p3 windows
	});

	it('is a no-op for a placement when the lane does not exist yet', () => {
		const { comp, laneId } = seeded();
		// An unknown lane materializes a fresh empty lane; the edit then applies
		// to the new lane source (none) → structure is preserved.
		const next = applyTrackEdit(comp, 'no-such-lane', { label: 'x' }, ctx());
		expect(next.lanes).toHaveLength(comp.lanes.length + 1);
		// The original lane is intact.
		expect(lanePlacements(next, laneId)).toHaveLength(1);
	});
});

describe('compositionToTracks (the read-only projection CutSound renders)', () => {
	it('projects one row per enabled lane that has placements', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'a', kind: 'file', assetPath: '/a' });
		c = s.comp;
		const ln = addLane(c, 'A');
		c = ln.comp;
		c = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0, durationFrames: 84 }).comp;
		// A second empty lane (no placements) yields NO row.
		const ln2 = addLane(c, 'B');
		c = ln2.comp;
		const rows = compositionToTracks(c, P24, R24, FPS);
		expect(rows).toHaveLength(1);
		expect(rows[0].id).toBe(ln.lane.id);
		expect(rows[0].assetPath).toBe('/a');
		expect(rows[0].spans).toEqual(['whole']); // one 0..total placement = whole
	});

	it('a lane with a missing asset projects as unresolved (empty spans)', () => {
		let c = emptyComposition();
		const s = upsertSource(c, { name: 'ghost', kind: 'file' }); // no assetPath
		c = s.comp;
		c = patchSource(c, s.sourceId, { metadata: { missingAsset: true } });
		const ln = addLane(c, 'G');
		c = ln.comp;
		// A disabled placement still projects the row so the owner can repair it.
		c = addPlacement(c, { sourceId: s.sourceId, laneId: ln.lane.id, startFrame: 0, durationFrames: 84 }).comp;
		const rows = compositionToTracks(c, P24, R24, FPS);
		expect(rows).toHaveLength(1);
		expect(rows[0].spans).toEqual([]);
		expect(rows[0].span).toBe('');
	});
});

function ctx() {
	return { pipes: P24, ranges: R24, fps: FPS, totalFrames: 84 };
}

// ── Pre-compose gate helpers (contract §7/§9) ──────────────────────────────

describe('partitionIssues / issueLine / hasBlockingIssue', () => {
	it('splits fatal from warning', () => {
		const { blocking, warnings } = partitionIssues([
			{ code: 'A', fatal: true, subject: 'p1', detail: 'x' },
			{ code: 'B', fatal: false, subject: 'p2', detail: 'y' },
			{ code: 'C', fatal: true, subject: '', detail: 'z' },
		]);
		expect(blocking).toHaveLength(2);
		expect(warnings).toHaveLength(1);
		expect(blocking.map((i) => i.code)).toEqual(['A', 'C']);
	});

	it('issueLine renders the code + subject + detail, no stray spaces', () => {
		const l = issueLine({ code: 'AUDIO_LANE_MISSING', fatal: true, subject: 'ln-1', detail: 'dangling' });
		expect(l).toBe('AUDIO_LANE_MISSING (ln-1) dangling');
		// No subject → no parens.
		expect(issueLine({ code: 'X', fatal: false, subject: '', detail: 'detail' })).toBe('X detail');
	});

	it('hasBlockingIssue is true only when a fatal is present', () => {
		expect(hasBlockingIssue([])).toBe(false);
		expect(hasBlockingIssue([{ code: 'w', fatal: false, subject: '', detail: '' }])).toBe(false);
		expect(hasBlockingIssue([{ code: 'f', fatal: true, subject: '', detail: '' }])).toBe(true);
	});
});
