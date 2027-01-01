// T5.2: the composition data-model cube for the Cut slice.
//
// The FE/BE contract (docs/cut-audio-fe-be-contract.md §1) is the cardinal rule
// this module enforces: the UI works with `SessionAudioComposition` directly,
// and `tracks[]` is NEVER written as a parallel system. The legacy `tracks[]`
// document is read-only input — the migrator here (mirroring the Rust
// `migrate_legacy_composition`, P5) is the ONE place legacy data is lifted into
// the composition model, so a session that predates T5.2 still opens.
//
// Pure: no $state, no Tauri, no DOM. Unit-testable (tests/unit/
// cutComposition.test.ts) — the guardrail is that a session which migrates and
// re-saves round-trips to the SAME v1 document (idempotent).

import type {
	AudioGroup,
	AudioLane,
	AudioPlacement,
	AudioSource,
	FinalCutTrack,
	OriginalAudioSettings,
	SessionAudioComposition,
	SessionFinalCut,
	VoiceLane,
} from '$types';

// The timeline mirror the composition model builds on: the legacy migrator
// places a lane's spans onto the canonical master windows.
import { buildPipeTimeline } from './cutStore';

/** A pipe row the composition cube needs: identity, pipe source length, and an
 *  optional clip fps (session fps when the pipe has none — mirrors the
 *  `buildPipeTimeline` call in CutPanel where session fps is passed to every
 *  pipe). `fps` is intentionally NOT on PipeRow (it lives on the session), so
 *  this is a standalone structural type, not a Pick. */
export interface CompPipe {
	id: string;
	lengthFrames: number;
	fps?: number;
}

/** The per-pipe master windows the editor has set (the timeline source of
 *  truth). `in`/`out` are pipe-source frames; absent = the full pipe. */
export type CompRanges = Readonly<Record<string, { in: number; out: number }>>;

/** A fresh, empty v1 composition (the "new session" seed). The first import
 *  creates the first source + lane + placement together, so the honest empty
 *  state carries no lanes. */
export function emptyComposition(): SessionAudioComposition {
	return {
		version: 1,
		sources: [],
		lanes: [],
		groups: [],
		placements: [],
		originalAudio: { enabled: true, gainDb: 0 },
	};
}

// ── ID generation ────────────────────────────────────────────────────────────
// Deterministic-enough for a fresh object (monotonic + timestamp). The backend
// treats ids as opaque strings; uniqueness within the document is what matters.
let _idSeq = 0;
export function nextId(prefix: string): string {
	_idSeq += 1;
	return `${prefix}-${Date.now().toString(36)}-${_idSeq.toString(36)}`;
}

// ── Sources (contract §2) ────────────────────────────────────────────────────

/**
 * Add or REUSE a source. Contract §2: "one file can back many placements" —
 * importing a file already in `sources` (by `assetPath`) returns the existing
 * source id instead of creating a duplicate. A voice source without a
 * generated `assetPath` is NOT deduped: each voice lane keeps its own source so
 * it stays individually repairable (spec §10: preserve, never drop).
 */
export function upsertSource(
	comp: SessionAudioComposition,
	source: { name: string; kind: string; assetPath?: string; voice?: VoiceLane },
): { comp: SessionAudioComposition; sourceId: string; created: boolean } {
	const key = source.assetPath ?? '';
	const dedupable = key.length > 0 && source.kind !== 'voice';
	const existing = dedupable
		? comp.sources.find((s) => s.assetPath === key && s.kind === source.kind)
		: undefined;
	if (existing) {
		return { comp, sourceId: existing.id, created: false };
	}
	const src: AudioSource = {
		id: nextId('src'),
		name: source.name,
		kind: source.kind,
		...(key ? { assetPath: key } : {}),
		...(source.voice ? { voice: source.voice } : {}),
	};
	return {
		comp: { ...comp, sources: [...comp.sources, src] },
		sourceId: src.id,
		created: true,
	};
}

/**
 * Delete a source (contract §2: an explicit owner action, confirmed in the
 * UI). Its live placements are removed too — a placement referencing a missing
 * source is an `AUDIO_SOURCE_MISSING` fatal validation error.
 */
export function deleteSource(
	comp: SessionAudioComposition,
	sourceId: string,
): SessionAudioComposition {
	return {
		...comp,
		sources: comp.sources.filter((s) => s.id !== sourceId),
		placements: comp.placements.filter((p) => p.sourceId !== sourceId),
	};
}

/** Partial-update a source by id (rename, re-point the asset, swap the voice
 *  payload, …). No-op when the id is unknown. */
export function patchSource(
	comp: SessionAudioComposition,
	sourceId: string,
	patch: Partial<AudioSource>,
): SessionAudioComposition {
	return {
		...comp,
		sources: comp.sources.map((s) => (s.id === sourceId ? { ...s, ...patch, id: s.id } : s)),
	};
}

/** Repoint every placement of a lane onto a (new) source. */
export function setLaneSource(
	comp: SessionAudioComposition,
	laneId: string,
	sourceId: string,
): SessionAudioComposition {
	return {
		...comp,
		placements: comp.placements.map((p) =>
			p.laneId === laneId ? { ...p, sourceId } : p,
		),
	};
}

/** Drop sources no live placement references (placeholder / re-pointed-from
 *  sources). A source with a `missingAsset` metadata flag is kept (spec §10:
 *  preserve, never drop) so the owner can repair it. */
export function pruneOrphanSources(
	comp: SessionAudioComposition,
): SessionAudioComposition {
	const live = new Set(
		comp.placements.filter((p) => p.enabled !== false).map((p) => p.sourceId),
	);
	const sources = comp.sources.filter(
		(s) =>
			live.has(s.id) ||
			s.metadata?.missingAsset === true ||
			(s.kind === 'voice' && s.assetPath == null),
	);
	return sources.length === comp.sources.length ? comp : { ...comp, sources };
}

// ── Lanes / groups (contract §4) ────────────────────────────────────────────

/** Create a lane on the next free order index (keeps 0..N-1 contiguous). */
export function addLane(
	comp: SessionAudioComposition,
	name: string,
	groupId = '',
): { comp: SessionAudioComposition; lane: AudioLane } {
	const orderIndex = comp.lanes.reduce((m, l) => Math.max(m, l.orderIndex ?? 0), -1) + 1;
	const lane: AudioLane = {
		id: nextId('ln'),
		name,
		...(groupId ? { groupId } : {}),
		orderIndex,
		gainDb: 0,
		muted: false,
		solo: false,
		enabled: true,
	};
	return { comp: { ...comp, lanes: [...comp.lanes, lane] }, lane };
}

/** Soft-toggle a lane (enabled=false keeps it for repair — the P5 never-drop
 *  rule, mirrored on the UI side; the backend graph skips disabled lanes). */
export function setLaneEnabled(
	comp: SessionAudioComposition,
	laneId: string,
	enabled: boolean,
): SessionAudioComposition {
	return {
		...comp,
		lanes: comp.lanes.map((l) => (l.id === laneId ? { ...l, enabled } : l)),
	};
}

/** Hard-delete a lane AND its placements (an explicit owner action, §12.1). */
export function hardDeleteLane(
	comp: SessionAudioComposition,
	laneId: string,
): SessionAudioComposition {
	return {
		...comp,
		lanes: comp.lanes.filter((l) => l.id !== laneId),
		placements: comp.placements.filter((p) => p.laneId !== laneId),
	};
}

/** Reassign lane order indices to a new visual order (ids in new order). */
export function reorderLanes(
	comp: SessionAudioComposition,
	orderedIds: string[],
): SessionAudioComposition {
	const idx = new Map(orderedIds.map((id, i) => [id, i] as [string, number]));
	return {
		...comp,
		lanes: comp.lanes.map((l) => ({ ...l, orderIndex: idx.get(l.id) ?? l.orderIndex ?? 0 })),
	};
}

/** Create an organization-only group (contract §4: no signal-path effect). */
export function addGroup(
	comp: SessionAudioComposition,
	name: string,
): { comp: SessionAudioComposition; group: AudioGroup } {
	const group: AudioGroup = { id: nextId('grp'), name };
	return { comp: { ...comp, groups: [...comp.groups, group] }, group };
}

/** Mute / solo / gain toggles (the lane bus knobs the graph honours). */
export function patchLane(
	comp: SessionAudioComposition,
	laneId: string,
	patch: Partial<AudioLane>,
): SessionAudioComposition {
	return {
		...comp,
		lanes: comp.lanes.map((l) => (l.id === laneId ? { ...l, ...patch } : l)),
	};
}

// ── Placements (contract §3) ─────────────────────────────────────────────────

/**
 * Add a placement of `sourceId` on `laneId` at master `startFrame` for
 * `durationFrames` (0 = source natural length). Seconds → frames is the
 * CALLER's job (the UI slider); this takes frame integers, matching the wire
 * model (AudioPlacement.startFrame / durationFrames are session-fps frames).
 */
export function addPlacement(
	comp: SessionAudioComposition,
	input: {
		sourceId: string;
		laneId: string;
		startFrame: number;
		durationFrames?: number;
		gainDb?: number;
		fadeInSec?: number;
		fadeOutSec?: number;
		loop?: boolean;
		sourceInSec?: number;
		sourceOutSec?: number;
		enabled?: boolean;
	},
): { comp: SessionAudioComposition; placement: AudioPlacement } {
	const placement: AudioPlacement = {
		id: nextId('pl'),
		sourceId: input.sourceId,
		laneId: input.laneId,
		startFrame: input.startFrame,
		durationFrames: input.durationFrames ?? 0,
		...(input.gainDb != null ? { gainDb: input.gainDb } : {}),
		...(input.fadeInSec != null ? { fadeInSec: input.fadeInSec } : {}),
		...(input.fadeOutSec != null ? { fadeOutSec: input.fadeOutSec } : {}),
		...(input.loop != null ? { loop: input.loop } : {}),
		...(input.sourceInSec != null ? { sourceInSec: input.sourceInSec } : {}),
		...(input.sourceOutSec != null ? { sourceOutSec: input.sourceOutSec } : {}),
		enabled: input.enabled ?? true,
	};
	return { comp: { ...comp, placements: [...comp.placements, placement] }, placement };
}

/** Patch a placement by id (partial update). No-op if the id is unknown. */
export function patchPlacement(
	comp: SessionAudioComposition,
	placementId: string,
	patch: Partial<AudioPlacement>,
): SessionAudioComposition {
	return {
		...comp,
		placements: comp.placements.map((p) => (p.id === placementId ? { ...p, ...patch } : p)),
	};
}

export function deletePlacement(
	comp: SessionAudioComposition,
	placementId: string,
): SessionAudioComposition {
	return { ...comp, placements: comp.placements.filter((p) => p.id !== placementId) };
}

// ── Original-audio bed (contract §2/§8) ──────────────────────────────────────

export function setOriginalAudio(
	comp: SessionAudioComposition,
	settings: Partial<OriginalAudioSettings>,
): SessionAudioComposition {
	return {
		...comp,
		originalAudio: {
			enabled: settings.enabled ?? comp.originalAudio.enabled ?? true,
			gainDb: settings.gainDb ?? comp.originalAudio.gainDb ?? 0,
		},
	};
}

// ── Local legacy migration (P5 mirror, FE half) ─────────────────────────────
// The Rust `migrate_legacy_composition` is the render fallback + the persisted
// writer. This is the FE's read-time lift: when a loaded sidecar has legacy
// `tracks[]` and no v1 composition, convert it so the editor opens on the new
// model. Idempotent — a document that already has a v1 composition is passed
// through untouched (the "re-open as v1 passes through" guarantee, §8).

/** Resolve a legacy track's `spans` onto the editor's master windows:
 *  whole → (0, total); a pipe subset → one placement per selected window;
 *  absent/empty → the legacy single (placeAtFrame, placeLenFrames) placement.
 *  Same shapes as the Rust migrator; the windows come from the editor's
 *  per-pipe ranges (the real timeline source), not full pipe lengths. */
export function legacySpanPlacements(
	t: FinalCutTrack,
	pipes: readonly CompPipe[],
	ranges: CompRanges,
	fps: number,
): { startFrame: number; durationFrames: number }[] {
	const tl = buildPipeTimeline(
		pipes.map((p) => ({
			id: p.id,
			inFrame: ranges[p.id]?.in ?? 0,
			outFrame: ranges[p.id]?.out ?? p.lengthFrames,
			fps: p.fps,
		})),
		fps,
	);
	const byPipe = new Map(
		tl.windows.map((w) => [w.pipeId, w] as [string, { startFrame: number; lenFrames: number }]),
	);
	const total = tl.totalFrames;
	// Mirror the Rust migrator exactly: it keys on the RAW `spans` option, not
	// `spansOf` (which synthesizes 'whole' for the UI chips). Absent/empty
	// spans = the legacy single placement; a present list = whole (if 'whole'
	// is in it) or one segment per selected pipe window.
	const spans = t.spans && t.spans.length ? t.spans : null;
	if (spans == null) {
		return [{ startFrame: t.placeAtFrame ?? 0, durationFrames: Math.max(t.placeLenFrames ?? 0, 1) }];
	}
	if (spans.includes('whole')) {
		return [{ startFrame: 0, durationFrames: Math.max(total, 1) }];
	}
	const sel = new Set(spans);
	const wins = pipes
		.filter((p) => sel.has(p.id))
		.map((p) => byPipe.get(p.id))
		.filter((w): w is { startFrame: number; lenFrames: number } => !!w)
		.map((w) => ({ startFrame: w.startFrame, durationFrames: Math.max(w.lenFrames, 1) }));
	if (wins.length === 0) {
		return [{ startFrame: t.placeAtFrame ?? 0, durationFrames: Math.max(t.placeLenFrames ?? 0, 1) }];
	}
	return wins;
}

/**
 * Lift a legacy `SessionFinalCut.tracks` document into a v1 composition.
 * Faithful to the Rust migrator (P5): one lane per added/voice track, sources
 * deduped by asset path (voice tracks keep their own), a track with an
 * unresolved asset is preserved with `enabled: false` + a missingAsset flag,
 * and the original video audio → `originalAudio` settings. Idempotent: a v1
 * doc is returned as-is.
 */
export function migrateLegacyToComposition(
	cut: SessionFinalCut,
	pipes: readonly CompPipe[],
	ranges: CompRanges,
	fps: number,
): SessionAudioComposition {
	const existing = cut.audioComposition;
	if (existing && existing.version >= 1) {
		return { ...emptyComposition(), ...existing };
	}

	const tracks = (cut.tracks ?? []).filter((t) => t.source === 'added' || t.source === 'voice');

	// Sources: dedup by asset path; unresolved (missing) tracks keep their own.
	const sources: AudioSource[] = [];
	const sourceIdxByTrack: number[] = [];
	for (const t of tracks) {
		const key = (t.assetPath ?? '').trim() || null;
		let idx: number;
		if (key) {
			const found = sources.findIndex((s) => s.assetPath === key && s.kind !== 'voice');
			if (found >= 0) {
				idx = found;
			} else {
				const name = t.label?.trim() ? t.label : key.split(/[\\/]/).pop() ?? key;
				sources.push({
					id: nextId('src'),
					name,
					kind: t.source === 'voice' ? 'voice' : 'file',
					assetPath: key,
					...(t.voice ? { voice: t.voice } : {}),
				});
				idx = sources.length - 1;
			}
		} else {
			// Unresolved asset: a dedicated, repairable source (never drop).
			const name = t.label?.trim() || 'unresolved';
			sources.push({
				id: nextId('src'),
				name,
				kind: t.source === 'voice' ? 'voice' : 'file',
				assetPath: undefined,
				...(t.voice ? { voice: t.voice } : {}),
				metadata: { missingAsset: true },
			});
			idx = sources.length - 1;
		}
		sourceIdxByTrack.push(idx);
	}

	const lanes: AudioLane[] = [];
	const placements: AudioPlacement[] = [];
	tracks.forEach((t, i) => {
		const src = sources[sourceIdxByTrack[i]];
		const laneId = nextId('ln');
		const missing = src.assetPath == null;
		const laneName = t.label?.trim() || `Track ${i + 1}`;
		lanes.push({
			id: laneId,
			name: laneName,
			groupId: '',
			orderIndex: i,
			gainDb: 0,
			muted: false,
			solo: false,
			enabled: true,
		});

		for (const r of legacySpanPlacements(t, pipes, ranges, fps)) {
			placements.push({
				id: nextId('pl'),
				sourceId: src.id,
				laneId,
				startFrame: r.startFrame,
				durationFrames: r.durationFrames,
				...(t.srcInSec != null ? { sourceInSec: t.srcInSec } : {}),
				...(t.srcOutSec != null ? { sourceOutSec: t.srcOutSec } : {}),
				...(t.gainDb != null ? { gainDb: t.gainDb } : {}),
				...(t.fadeInSec != null ? { fadeInSec: t.fadeInSec } : {}),
				...(t.fadeOutSec != null ? { fadeOutSec: t.fadeOutSec } : {}),
				loop: t.loop ?? false,
				enabled: !missing,
			});
		}
	});

	return {
		version: 1,
		sources,
		lanes,
		groups: [],
		placements,
		originalAudio: {
			enabled: cut.includeOriginalAudio ?? true,
			gainDb: cut.originalGainDb ?? 0,
		},
	};
}

// ── Reverse projection (contract §1: the UI keeps its row template; the DATA
//    is the composition). ─────────────────────────────────────────────────────
// The legacy CutSound template renders `FinalCutTrack[]` rows (one row per
// lane: a source-range lane). This reverse projection re-derives that view
// FROM a v1 composition so the existing template keeps working while the
// source of truth becomes the composition document. It is read-only: every
// edit the owner makes in the template is mapped back to composition ops
// (patchPlacement / patchLane / …), never to a `tracks[]` write. The
// `spans`/`span` fields are re-derived from each lane's placements via
// `spansFromPlacements` (the exact inverse of `legacySpanPlacements`).

/** Reverse-derive the span list a lane's placements imply:
 *  one placement at frame 0 for the whole master = `['whole']`; one
 *  placement per selected pipe window = that pipe list; a single custom
 *  (startFrame, durationFrames) = the legacy single fallback (spans empty).
 *  `fps` times the session grid the placements live on. */
export function spansFromPlacements(
	placements: readonly AudioPlacement[],
	pipes: readonly CompPipe[],
	ranges: CompRanges,
	fps: number,
): string[] {
	const totalFramesUse = buildPipeTimeline(
		pipes.map((p) => ({
			id: p.id,
			inFrame: ranges[p.id]?.in ?? 0,
			outFrame: ranges[p.id]?.out ?? p.lengthFrames,
			fps: p.fps,
		})),
		fps,
	).totalFrames;
	if (placements.length === 0) return ['whole'];
	if (placements.length === 1) {
		const p = placements[0];
		if (p.startFrame === 0 && (p.durationFrames ?? 0) >= totalFramesUse) {
			return ['whole'];
		}
		return []; // a single custom placement: the legacy single fallback
	}
	// Multi-placement: one segment per selected pipe window. Match each
	// placement's startFrame against the canonical window starts.
	const tl = buildPipeTimeline(
		pipes.map((p) => ({
			id: p.id,
			inFrame: ranges[p.id]?.in ?? 0,
			outFrame: ranges[p.id]?.out ?? p.lengthFrames,
			fps: p.fps,
		})),
		fps,
	);
	const winStarts = new Map(tl.windows.map((w) => [w.startFrame, w.pipeId] as [number, string]));
	const matched = placements
		.map((p) => winStarts.get(p.startFrame))
		.filter((id): id is string => id != null);
	if (matched.length === placements.length && matched.length > 0) {
		// Preserve the session pipe order, deduped.
		const seen = new Set<string>();
		return pipes.map((p) => p.id).filter((id) => {
			if (!matched.includes(id) || seen.has(id)) return false;
			seen.add(id);
			return true;
		});
	}
	return ['whole'];
}

/** The inverse of `legacySpanPlacements`: a lane's placements → the legacy
 *  `spans` + `span` chip list the row template displays. */
export function laneSpans(
	comp: SessionAudioComposition,
	laneId: string,
	pipes: readonly CompPipe[],
	ranges: CompRanges,
	fps: number,
): { spans: string[]; span: string } {
	const placements = comp.placements.filter((p) => p.laneId === laneId);
	const spans = spansFromPlacements(placements, pipes, ranges, fps);
	return { spans, span: spans[0] ?? 'whole' };
}

/**
 * Project a v1 composition onto the legacy row view `CutSound` renders:
 *  one `FinalCutTrack` per enabled lane that has ≥1 placement. A lane with
 *  zero placements yields nothing (an empty bus contributes no row). This is
 *  the read-only bridge — edits flow back through composition ops, so the
 *  `tracks[]` wire field is NEVER written by the new editor.
 */
export function compositionToTracks(
	comp: SessionAudioComposition,
	pipes: readonly CompPipe[],
	ranges: CompRanges,
	fps: number,
): FinalCutTrack[] {
	const byLane = new Map<string, AudioPlacement[]>();
	for (const p of comp.placements) {
		if (p.enabled === false) continue; // a disabled placement contributes nothing
		let arr = byLane.get(p.laneId);
		if (!arr) {
			arr = [];
			byLane.set(p.laneId, arr);
		}
		arr.push(p);
	}
	const out: FinalCutTrack[] = [];
	for (const lane of comp.lanes) {
		if (lane.enabled === false) continue;
		const placements = byLane.get(lane.id) ?? [];
		if (placements.length === 0) continue; // an empty lane = no row
		const src = comp.sources.find((s) => s.id === placements[0].sourceId);
		if (!src) continue;
		const first = placements[0];
		const { spans, span } = laneSpans(comp, lane.id, pipes, ranges, fps);
		const dur = Math.max(first.durationFrames ?? 0, 1);
		const missing = src.assetPath == null;
		out.push({
			id: lane.id,
			source: src.kind === 'voice' ? 'voice' : 'added',
			label: src.name,
			...(src.assetPath ? { assetPath: src.assetPath } : {}),
			...(src.voice ? { voice: src.voice } : {}),
			srcInSec: first.sourceInSec ?? 0,
			srcOutSec: first.sourceOutSec ?? 0,
			placeAtFrame: first.startFrame ?? 0,
			placeLenFrames: dur,
			loop: first.loop ?? false,
			...(first.fadeInSec != null ? { fadeInSec: first.fadeInSec } : {}),
			...(first.fadeOutSec != null ? { fadeOutSec: first.fadeOutSec } : {}),
			gainDb: first.gainDb ?? lane.gainDb ?? 0,
			span: missing ? '' : span,
			spans: missing ? [] : spans,
		});
	}
	// Stable order = the lane orderIndex.
	out.sort((a, b) => {
		const ia = comp.lanes.find((l) => l.id === a.id)?.orderIndex ?? 0;
		const ib = comp.lanes.find((l) => l.id === b.id)?.orderIndex ?? 0;
		return ia - ib;
	});
	return out;
}

// ── T5.2 editor bridge: the legacy track-patch surface → composition ops ─────
// The existing CutSound template drives every edit through the legacy
// `FinalCutTrack` patch shape (patchTrack / removeTrack / toggleSpan /
// setSrcEdge / reparentVoice / addTrack / addVoiceTrack). These translators
// map each of those onto the composition model so the UI keeps its row shape
// while the DATA flows through `SessionAudioComposition`.
//
// One `applyTrackEdit` replaces one legacy `patchTrack` call; it patches the
// lane's source, lane-level knobs, and placements (per-placement where the
// field is placement-scoped, lane-level where it is lane-scoped). Span-list
// changes rebuild the lane's placements onto the canonical windows.

/** Resolve a lane's placements in placement order. */
export function lanePlacements(
	comp: SessionAudioComposition,
	laneId: string,
): AudioPlacement[] {
	return comp.placements.filter((p) => p.laneId === laneId);
}

/** The source a lane currently points at (its placements share one source).
 *  `null` when the lane has no placements yet. */
export function laneSource(
	comp: SessionAudioComposition,
	laneId: string,
): AudioSource | null {
	const first = lanePlacements(comp, laneId)[0];
	if (!first) return null;
	return comp.sources.find((s) => s.id === first.sourceId) ?? null;
}

/** The legacy patch surface: the exact `Partial<FinalCutTrack>` the existing
 *  CutSound rows emit. Translating this onto composition ops is what lets the
 *  row template keep working while the source of truth becomes v1. */
export type TrackPatch = Partial<
	Pick<
		FinalCutTrack,
		| 'label'
		| 'assetPath'
		| 'voice'
		| 'spans'
		| 'span'
		| 'srcInSec'
		| 'srcOutSec'
		| 'placeAtFrame'
		| 'placeLenFrames'
		| 'loop'
		| 'fadeInSec'
		| 'fadeOutSec'
		| 'gainDb'
	> &
	Partial<{ source: string }>
>;

/**
 * Apply a legacy `FinalCutTrack`-shaped patch to a composition. `trackId`
 * names the LANE (the legacy `track.id` is the lane id in the projection).
 * `ctx` carries the timeline source of truth (pipes + ranges + fps + total).
 *
 * Field routing (matching the existing CutSound semantics):
 *   label / assetPath / voice   → the lane's source (rename, re-point, swap)
 *   spans / span                → rebuild the lane's placements on the
 *                                  canonical windows (whole / pipe subset)
 *   srcInSec / srcOutSec / loop /
 *   fadeInSec / fadeOutSec      → every placement of the lane (uniform)
 *   gainDb                      → the lane's own gain when the first
 *                                  placement has no per-placement gain;
 *                                  otherwise the first placement's gain
 *   placeAtFrame / placeLenFrames
 *   (with a single-placement span) → the placement's start/duration
 */
export function applyTrackEdit(
	comp: SessionAudioComposition,
	trackId: string,
	patch: TrackPatch,
	ctx: { pipes: readonly CompPipe[]; ranges: CompRanges; fps: number; totalFrames: number },
): SessionAudioComposition {
	let next = comp;
	const lane = next.lanes.find((l) => l.id === trackId);
	if (!lane) {
		// A lane the template created before a placement existed: materialize
		// it (an empty bus the first import / span will populate).
		const created = addLane(next, trackId);
		next = created.comp;
	}

	// 1) Source-level edits (rename / re-point / voice-payload swap).
	const source = laneSource(next, trackId);
	if (source) {
		const sourcePatches: Partial<AudioSource> = {};
		if (patch.label !== undefined && patch.label !== source.name) {
			sourcePatches.name = patch.label;
		}
		if (patch.assetPath !== undefined && patch.assetPath !== source.assetPath) {
			if (patch.assetPath) {
				// Re-point: prefer an existing source for that path (dedup).
				const existing = next.sources.find(
					(s) => s.assetPath === patch.assetPath && s.id !== source.id,
				);
				if (existing) {
					next = setLaneSource(next, trackId, existing.id);
				} else {
					sourcePatches.assetPath = patch.assetPath;
				}
			} else {
				// Unresolved again (P5 never-drop): disable the placements.
				const pls = lanePlacements(next, trackId);
				const disabled = pls.map((p) => ({ ...p, enabled: false }));
				const others = next.placements.filter((p) => p.laneId !== trackId);
				next = { ...next, placements: [...others, ...disabled] };
				if (!source.metadata?.missingAsset) {
					sourcePatches.metadata = { ...(source.metadata ?? {}), missingAsset: true };
				}
			}
		}
		if (patch.voice !== undefined) sourcePatches.voice = patch.voice;
		if (Object.keys(sourcePatches).length) {
			next = patchSource(next, source.id, sourcePatches);
		}
	}

	// 2) Lane-level knobs.
	const lanePatches: Partial<AudioLane> = {};
	if (patch.gainDb != null) {
		// A per-placement gain wins (a placement-level offset); fall back to
		// the lane bus gain only when the first placement has no own gain.
		const firstPl = lanePlacements(next, trackId)[0];
		if (firstPl?.gainDb == null) lanePatches.gainDb = patch.gainDb;
	}
	if (Object.keys(lanePatches).length) {
		next = patchLane(next, trackId, lanePatches);
	}

	// 3) Uniform placement-level fields (fades, loop, source edges).
	const uniform: Partial<AudioPlacement> = {};
	if (patch.loop !== undefined) uniform.loop = patch.loop;
	if (patch.fadeInSec != null) uniform.fadeInSec = patch.fadeInSec;
	if (patch.fadeOutSec != null) uniform.fadeOutSec = patch.fadeOutSec;
	if (patch.srcInSec != null) uniform.sourceInSec = patch.srcInSec;
	if (patch.srcOutSec != null) uniform.sourceOutSec = patch.srcOutSec;
	// Per-placement gain when the lane already carries one (route to the
	// placement, not the lane bus).
	const firstPlNow = lanePlacements(next, trackId)[0];
	if (patch.gainDb != null && firstPlNow?.gainDb != null) {
		uniform.gainDb = patch.gainDb;
	}
	if (Object.keys(uniform).length) {
		const others = next.placements.filter((p) => p.laneId !== trackId);
		const patched = lanePlacements(next, trackId).map((p) => ({ ...p, ...uniform }));
		next = { ...next, placements: [...others, ...patched] };
	}

	// 4) Span-list change → rebuild the lane's placements onto the canonical
	//    windows. The current source id is resolved AFTER the source-level
	//    edits above (a re-point may have changed it).
	const spansChanged = patch.spans !== undefined || patch.span !== undefined;
	if (spansChanged) {
		const rawSpans: string[] = patch.spans ?? (patch.span ? [patch.span] : []);
		const whole = rawSpans.includes('whole') || rawSpans.length === 0;
		const sid = laneSource(next, trackId)?.id ?? next.sources[0]?.id;
		if (sid) {
			const shared = uniform; // carry the uniform edits into the rebuild
			const startFrame = patch.placeAtFrame ?? 0;
			const durFrames = patch.placeLenFrames ?? 0;
			const built = whole
				? [
						{
							id: `${trackId}-whole`,
							sourceId: sid,
							laneId: trackId,
							startFrame: 0,
							durationFrames: ctx.totalFrames,
							...(shared.loop != null ? { loop: shared.loop } : {}),
							...(shared.sourceInSec != null ? { sourceInSec: shared.sourceInSec } : {}),
							...(shared.sourceOutSec != null ? { sourceOutSec: shared.sourceOutSec } : {}),
							...(shared.fadeInSec != null ? { fadeInSec: shared.fadeInSec } : {}),
							...(shared.fadeOutSec != null ? { fadeOutSec: shared.fadeOutSec } : {}),
							...(shared.gainDb != null ? { gainDb: shared.gainDb } : {}),
							enabled: true,
						} as AudioPlacement,
					]
				: (() => {
						const tl = buildPipeTimeline(
							ctx.pipes.map((p) => ({
								id: p.id,
								inFrame: ctx.ranges[p.id]?.in ?? 0,
								outFrame: ctx.ranges[p.id]?.out ?? p.lengthFrames,
								fps: p.fps,
							})),
							ctx.fps,
						);
						const byPipe = new Map(
							tl.windows.map((w) => [w.pipeId, w] as [string, { startFrame: number; lenFrames: number }]),
						);
						const wins = rawSpans
							.map((s) => byPipe.get(s))
							.filter((w): w is { startFrame: number; lenFrames: number } => !!w)
							.map((w) => ({
								id: `${trackId}-s`,
								sourceId: sid,
								laneId: trackId,
								startFrame: w.startFrame,
								durationFrames: Math.max(w.lenFrames, 1),
								...(shared.loop != null ? { loop: shared.loop } : {}),
								...(shared.sourceInSec != null ? { sourceInSec: shared.sourceInSec } : {}),
								...(shared.sourceOutSec != null ? { sourceOutSec: shared.sourceOutSec } : {}),
								...(shared.fadeInSec != null ? { fadeInSec: shared.fadeInSec } : {}),
								...(shared.fadeOutSec != null ? { fadeOutSec: shared.fadeOutSec } : {}),
								...(shared.gainDb != null ? { gainDb: shared.gainDb } : {}),
								enabled: true,
							} as AudioPlacement));
						// No matching window → the legacy single placement.
						if (wins.length === 0) {
							return [
								{
									id: `${trackId}-single`,
									sourceId: sid,
									laneId: trackId,
									startFrame,
									durationFrames: Math.max(durFrames, 1),
									...(shared.loop != null ? { loop: shared.loop } : {}),
									...(shared.sourceInSec != null ? { sourceInSec: shared.sourceInSec } : {}),
									...(shared.sourceOutSec != null ? { sourceOutSec: shared.sourceOutSec } : {}),
									...(shared.fadeInSec != null ? { fadeInSec: shared.fadeInSec } : {}),
									...(shared.fadeOutSec != null ? { fadeOutSec: shared.fadeOutSec } : {}),
									...(shared.gainDb != null ? { gainDb: shared.gainDb } : {}),
									enabled: true,
								} as AudioPlacement,
							];
						}
						return wins;
					})();
				const others = next.placements.filter((p) => p.laneId !== trackId);
				next = { ...next, placements: [...others, ...built] };
			}
	}

	return next;
}

/** Create a new source + a fresh lane + one default placement (the legacy
 *  `addTrack` action: a row the owner will import a file onto). */
export function addTrackLane(
	comp: SessionAudioComposition,
	input: { label: string; kind?: string; fps: number; totalFrames: number },
): { comp: SessionAudioComposition; laneId: string; sourceId: string } {
	const src: AudioSource = {
		id: nextId('src'),
		name: input.label,
		kind: input.kind ?? 'file',
	};
	const withSource = { ...comp, sources: [...comp.sources, src] };
	const { comp: withLane, lane } = addLane(withSource, input.label);
	const withPlacement = addPlacement(withLane, {
		sourceId: src.id,
		laneId: lane.id,
		startFrame: 0,
		durationFrames: input.totalFrames,
		loop: true,
		gainDb: -12,
		fadeInSec: 1,
		fadeOutSec: 1,
	});
	return { comp: withPlacement.comp, laneId: lane.id, sourceId: src.id };
}

/**
 * Import a legacy `FinalCutTrack` (as the CutVoice modal emits) into the
 * composition: create its source (dedup by assetPath when resolvable) + a
 * fresh lane + the lane's placements resolved from the track's spans. Returns
 * the new lane id so the caller can re-point future edits at it.
 * An unresolved asset (empty assetPath) is preserved with `enabled: false`
 * placements + a missingAsset source flag (P5 never-drop).
 */
export function importTrack(
	comp: SessionAudioComposition,
	track: FinalCutTrack,
	ctx: { pipes: readonly CompPipe[]; ranges: CompRanges; fps: number; totalFrames: number },
): { comp: SessionAudioComposition; laneId: string } {
	const kind = track.source === 'voice' ? 'voice' : 'file';
	const assetPath = (track.assetPath ?? '').trim() || undefined;
	const label = track.label?.trim() || (assetPath ? assetPath.split(/[\\/]/).pop()! : 'unnamed');
	// 1) Source: dedup a resolvable file/voice by assetPath, else a fresh one.
	const dedupable = assetPath != null && kind !== 'voice';
	let source: AudioSource;
	let sourceId: string;
	if (dedupable) {
		const existing = comp.sources.find((s) => s.assetPath === assetPath && s.kind === kind);
		if (existing) {
			source = existing;
			sourceId = existing.id;
		} else {
			source = { id: nextId('src'), name: label, kind, assetPath, ...(track.voice ? { voice: track.voice } : {}) };
			sourceId = source.id;
		}
	} else {
		source = {
			id: nextId('src'),
			name: label,
			kind,
			...(assetPath ? { assetPath } : {}),
			...(track.voice ? { voice: track.voice } : {}),
			...(assetPath ? {} : { metadata: { missingAsset: true } }),
		};
		sourceId = source.id;
	}
	let next = comp.sources.some((s) => s.id === sourceId)
		? comp
		: { ...comp, sources: [...comp.sources, source] };

	// 2) Lane + placements (resolved from the track's spans via legacySpanPlacements).
	const { comp: withLane, lane } = addLane(next, label);
	next = withLane;
	const missing = source.assetPath == null;
	const resolved = legacySpanPlacements(track, ctx.pipes, ctx.ranges, ctx.fps);
	let placementsNext = next;
	for (const r of resolved) {
		const p = addPlacement(placementsNext, {
			sourceId,
			laneId: lane.id,
			startFrame: r.startFrame,
			durationFrames: r.durationFrames,
			...(track.srcInSec != null ? { sourceInSec: track.srcInSec } : {}),
			...(track.srcOutSec != null ? { sourceOutSec: track.srcOutSec } : {}),
			...(track.gainDb != null ? { gainDb: track.gainDb } : {}),
			...(track.fadeInSec != null ? { fadeInSec: track.fadeInSec } : {}),
			...(track.fadeOutSec != null ? { fadeOutSec: track.fadeOutSec } : {}),
			loop: track.loop ?? false,
			enabled: !missing,
		});
		placementsNext = p.comp;
	}
	return { comp: placementsNext, laneId: lane.id };
}

// ── Pre-compose validation gate (contract §7/§9) ─────────────────────────────
// The BE `validate_final_cut_audio` command is the authoritative check (it
// builds the canonical timeline and runs the structured graph validation,
// mirroring `validate_audio_composition`). These pure helpers classify the
// returned issues so the Cut panel can gate the compose button BEFORE the
// ffmpeg graph runs: a single fatal issue blocks compose; warnings are
// shown but do not block. They are the FE half of the gate — no IO.

import type { AudioGraphIssue } from '$types';

/** Partition the validator's issues into blocking (fatal) and advisory
 *  (non-fatal) sets. A fatal issue = the render MUST NOT start; a warning =
 *  the placement is kept and the in-range portion renders. Empty fatal set =
 *  the composition is renderable. */
export function partitionIssues(
	issues: readonly AudioGraphIssue[],
): { blocking: AudioGraphIssue[]; warnings: AudioGraphIssue[] } {
	const blocking: AudioGraphIssue[] = [];
	const warnings: AudioGraphIssue[] = [];
	for (const i of issues) {
		(i.fatal ? blocking : warnings).push(i);
	}
	return { blocking, warnings };
}

/** A short, stable label for an issue so the panel can list it without
 *  dumping the full detail string. `subject` names the offending placement/
 *  source/lane; the `code` is the machine-readable class. */
export function issueLine(i: AudioGraphIssue): string {
	const where = i.subject.trim() ? `(${i.subject}) ` : '';
	return `${i.code} ${where}${i.detail}`.trim();
}

/** True when the validator returned at least one FATAL issue — the compose
 *  must be blocked. Warnings alone never block. */
export function hasBlockingIssue(issues: readonly AudioGraphIssue[]): boolean {
	return issues.some((i) => i.fatal);
}

