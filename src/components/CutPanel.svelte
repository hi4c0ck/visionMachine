<script lang="ts">
	// Cut page (final-presets R7 rev2): interactable compose list over the
	// existing compose engine. Ranges/transitions/gains/tracks are local
	// editor state; rendering/persistence lands with the audio rework (C6).
	import type { PipeRow, SessionData, FinalCutTrack, FinalCutTransition, SessionFinalCut, CompositionPreset, VoiceDraft, SessionAudioComposition, AudioGraphIssue } from '$types';
import { buildCut as buildCutModel, defaultPreset, rangeOf as rangeOfModel, transOf as transOfModel, nextRange, nextTrans, spansOf, nextSpans, nextSrcEdge, trackDuration, fmtTime, type WaveRec, buildPipeTimeline } from '$lib/cutStore';
	// T5.2: the composition data-model cube. `composition` is the single source
	// of truth for the Cut's audio; `tracks` is a READ-ONLY projection of it
	// (compositionToTracks) the existing CutSound row template renders. Every
	// edit the template makes is mapped back through applyTrackEdit / the
	// composition ops, so `tracks[]` is never written to the sidecar.
	import {
		emptyComposition,
		addTrackLane,
		applyTrackEdit,
		hardDeleteLane,
		upsertSource,
		compositionToTracks,
		migrateLegacyToComposition,
		importTrack,
		laneSource,
		patchPlacement,
		partitionIssues,
		issueLine,
		hasBlockingIssue,
		type CompPipe,
	} from '$lib/cutComposition';
	import { APP_CONSTANTS } from '$constants';
	const S = APP_CONSTANTS.strings;
	import { open as openDialog } from '@tauri-apps/plugin-dialog';
	import { invoke } from '@tauri-apps/api/core';
	import { toMediaUrl } from '$lib/mediaUrl';
	import ChromeIcon from './ChromeIcon.svelte';
	import CutMastering from './CutMastering.svelte';
	import CutSound from './CutSound.svelte';
	import CutSpine from './CutSpine.svelte';
	import CutTimelineViewport from './CutTimelineViewport.svelte';
	import CutVoice from './CutVoice.svelte';

	let {
		session,
		onCompose = undefined,
		onComposeCut = undefined,
	} = $props<{
		session: SessionData | null;
		onCompose?: () => void;
		// Cut-mode compose (video backbone + mixed sound lanes via compose_final_cut).
		onComposeCut?: (cut: SessionFinalCut, mastering?: CompositionPreset) => void;
	}>();

	interface CutRow {
		pipe: PipeRow;
		idx: number;
		done: boolean;
		hasVideo: boolean;
	}
	const fps = $derived(session?.fps ?? 24);
	const rows = $derived<CutRow[]>(
		(session?.pipes ?? []).map((p: PipeRow, i: number) => ({
			pipe: p,
			idx: i,
			done: p.lastGeneration?.status === 'done',
			hasVideo: !!p.lastGeneration?.videoPath,
		}))
	);

	// ── Editor state. The cut is a SEPARATE session slice — its own
	//    composers.final_cut_json column, loaded via get_final_cut on a session
	//    switch and written back via save_final_cut on commit. It never enters
	//    the shared session store or the undo/redo history (which
	//    structuredClone can't carry a Svelte proxy), so there is nothing to
	//    clobber. The local $state is the live editor surface, and "what the
	//    owner arranged" (ranges / transitions / sound lanes) survives a
	//    restart through that slice.
	let selectedIdx = $state(0);
	let ranges = $state<Record<string, { in: number; out: number }>>({});
	let transitions = $state<Record<string, FinalCutTransition>>({});
	let origGain = $state(0);
	// Whether to include the original pipe audio in the final mix.
	let includeOrigAudio = $state(true);
	// T5.2: the AUDIO COMPOSITION is the single source of truth (contract §1).
	// `tracks` below is a derived, READ-ONLY projection of it (the legacy row
	// shape CutSound renders); every edit is translated back through
	// applyTrackEdit / the composition ops, so `tracks[]` is NEVER written to
	// the sidecar. A legacy sidecar (no v1 composition) is lifted on load via
	// migrateLegacyToComposition.
	let composition = $state<SessionAudioComposition>(emptyComposition());
	// The editor-facing pipe view (CompPipe) + a fresh composition ctx for the
	// cube ops (spans resolve onto these canonical windows).
	const compPipes = $derived<CompPipe[]>(
		rows.map((r) => ({ id: r.pipe.id, lengthFrames: r.pipe.lengthFrames, fps })),
	);
	function compCtx(): {
		pipes: CompPipe[];
		ranges: import('$lib/cutComposition').CompRanges;
		fps: number;
		totalFrames: number;
	} {
		return { pipes: compPipes, ranges, fps, totalFrames: totalFramesUse };
	}
	// The read-only legacy row view CutSound renders, re-derived from the
	// composition (one row per enabled lane that has ≥1 placement).
	const tracks = $derived(compositionToTracks(composition, compPipes, ranges, fps));
	// Real decoded amplitude envelopes (S2f), keyed by track id. Transient
	// derived data, NOT persisted on the sidecar — the waveform is re-derived
	// from the (persisted) assetPath on load, so a restart just re-decodes.
	// err = a concrete reason the decode couldn't run (no ffmpeg / bad file),
	// shown inline instead of a fabricated flat curve.
	let wave = $state<Record<string, WaveRec>>({});
	function decodePeaks(trackId: string, assetPath: string, replace = true) {
		if (!assetPath) return;
		if (!replace && wave[trackId] && !wave[trackId].loading && !wave[trackId].err) return;
		wave = { ...wave, [trackId]: { peaks: [], duration: 0, loading: true } };
		void (async () => {
			try {
				const res = (await invoke<{ peaks: number[]; duration: number }>(
					'read_audio_peaks',
					{ input: { path: assetPath, buckets: 128 } },
				)) ?? null;
				if (res && res.peaks.length) {
					wave = { ...wave, [trackId]: { peaks: res.peaks, duration: res.duration, loading: false } };
				}
			} catch (e) {
				wave = {
					...wave,
					[trackId]: {
						peaks: [],
						duration: 0,
						loading: false,
						err: String(e).slice(0, 160),
					},
				};
			}
		})();
	}
	// Re-seed the editor once per session identity (a new session or the first
	// Load the slice (get_final_cut) once per session identity (a new session
	// or the first load), never on every write (that would clobber in-flight
	// edits and drop focus). The fetch is async and deduped per session id.
	let seededFor = $state<string | null>(null);

	// ── Mastering / composition preset (0015): a SEPARATE save piece.
	//    Its own composers.composition_preset_json column, loaded via
	//    get_composition_preset and written via save_composition_preset — never
	//    through the cut sidecar or the shared session object. The owner arranges
	//    the sound-engineering settings on the "Sound / Mastering" panel; an
	//    absent/legacy preset falls back to a production default (−14 LUFS).
	let preset = $state<CompositionPreset>(defaultPreset());
	let presetSeedFor = $state<string | null>(null);
	let presetTimer: ReturnType<typeof setTimeout> | undefined;
	function buildPreset(): CompositionPreset { return { ...preset }; }
	function presetCommit() {
		const sid = session?.id;
		if (!sid) return;
		const snap = buildPreset();
		if (presetTimer) clearTimeout(presetTimer);
		presetTimer = setTimeout(() => {
			void invoke('save_composition_preset', { input: { session_id: sid, preset: snap } });
		}, 250);
	}
	async function loadPreset() {
		const id = session?.id;
		if (!id) return;
		preset = { ...defaultPreset(), ...(await invoke<CompositionPreset | null>('get_composition_preset', { sessionId: id })) ?? {} };
	}
	$effect(() => {
		const id = session?.id ?? null;
		if (id && id !== presetSeedFor) {
			presetSeedFor = id;
			void loadPreset();
		}
	});
	// Patch the live preset state and debounced-persist it.
	function patchPreset(patch: Partial<CompositionPreset>) {
		preset = { ...preset, ...patch };
		presetCommit();
	}

	function rangeOf(p: PipeRow): { in: number; out: number } {
		return rangeOfModel(ranges, p);
	}
	function setRange(id: string, len: number, edge: 'in' | 'out', raw: number) {
		const cur = ranges[id] ?? { in: 0, out: len };
		ranges = { ...ranges, [id]: nextRange(cur, len, edge, raw) };
		commit();
	}
	const transOf = (id: string): FinalCutTransition => transOfModel(transitions, id);
	function setTrans(id: string, value: FinalCutTransition['kind']) {
		transitions = { ...transitions, [id]: nextTrans(id, value) };
		commit();
	}

	// ── Master timeline (T1.3): the canonical `buildPipeTimeline` replaces the
	//    second approximation (usedFrames + overlapFrames float accumulation)
	//    with the same integer-frame math the Rust `PipeTimeline` service uses.
	//    Per-clip fps is unavailable today (PipeRow carries session-level fps
	//    only), so every window is timed at the session fps — byte-parity with
	//    the legacy formula; per-clip ffprobe fps arrives with the later phase.
	const cutPipes = $derived(
		rows.map((r) => {
			const rg = rangeOf(r.pipe);
			return { id: r.pipe.id, inFrame: rg.in, outFrame: rg.out, fps };
		})
	);
	const transList = $derived(Object.values(transitions));
	const timeline = $derived(buildPipeTimeline(cutPipes, fps, transList));
	const totalFramesUse = $derived(timeline.totalFrames);
	const totalSec = $derived(timeline.totalSec);
	// Frames cut at crossfade junctions, for the status-row display.
	const overlapFrames = $derived(
		transList.reduce(
			(acc: number, t: FinalCutTransition) =>
				acc + (t.kind === 'crossfade' ? (t.xfadeFrames ?? 0) : 0),
			0,
		)
	);

	function addTrack() {
		// T5.2: create a source + lane + default placement through the composition
		// cube (the legacy "add a track row" action, now model-driven).
		const n = composition.lanes.length + 1;
		const r = addTrackLane(composition, { label: `Track ${n}`, fps, totalFrames: totalFramesUse });
		composition = r.comp;
		commit();
	}

	// The modal's open/close flag stays here (the trigger button in the sound
	// section drives it); CutVoice owns the whole 4-step flow + RVC-convert.
	let voiceModalOpen = $state(false);
	// The voice lane the modal is editing IN PLACE (null = add-a-new-lane mode).
	// Set by the ✎ button on a voice row in the sound section; the modal
	// pre-fills from it and every action patches that same lane (no dupes).
	// T5.2: the voice lane the modal edits IN PLACE is identified by LANE id
	// (the composition's lane). The CutVoice modal speaks the legacy track
	// shape, so its `editTrack` prop is projected on demand from that lane.
	let voiceEditLaneId = $state<string | null>(null);
	// NEW-LANE draft (mode + text + profile + tuning), persisted IN THE SESSION
	// SLICE (final_cut_json, via commit()) so the typed TTS text and the active
	// tab survive not just a modal close but an app restart. Kept in memory for
	// the modal's instant pre-fill; the debounced commit() is the durable copy.
	let voiceDraft = $state<VoiceDraft | null>(null);
	// ── Voice lane (source:'voice') handlers. The S3 modal flow (text → TTS, record →
	//    save, RVC convert) now lives in CutVoice (slice C3); the parent keeps the
	//    tracks array + commit and receives finished tracks back through the props.
	function addVoiceTrack(track: FinalCutTrack) {
		// T5.2: import the voice lane through the composition cube (a fresh
		// lane + source + placements resolved from the track's spans).
		const r = importTrack(composition, track, compCtx());
		composition = r.comp;
		commit();
		if (track.voice?.mode === 'recorded') {
			// Decode the freshly recorded waveform under the new lane row.
			decodePeaks(r.laneId, track.assetPath ?? '');
		}
	}
	// EDIT mode: patch the EXISTING voice lane (regenerated TTS / re-recorded /
	// RVC-repointed asset) — the lane id is preserved, so no duplicate row and
	// no lost placement/spans. decodePeaks refreshes the waveform from the
	// new asset so the owner sees the edited clip, not the old one.
	function editVoiceTrack(id: string, patch: Partial<FinalCutTrack>) {
		// T5.2: patch the existing voice lane through the composition cube.
		// The lane id is preserved (no duplicate row, no lost placements).
		composition = applyTrackEdit(composition, id, patch, compCtx());
		commit();
		if (patch.assetPath) {
			// Refresh the waveform from the new asset so the owner sees the
			// edited clip, not the old one.
			void decodePeaks(id, patch.assetPath);
		}
	}
	function reparentVoiceTrack(id: string, assetPath: string) {
		// This callback is ONLY the RVC-convert route (CutVoice calls it from
		// convertVoice, never a plain re-point): re-point the lane's source at
		// the converted wav and mark the label with a "· RVC" marker (the
		// CutSound row badge lights up from it, so the owner sees which lane
		// was actually reshaped).
		const row = tracks.find((x) => x.id === id);
		const base = (row?.label ?? '').replace(/ · RVC$/g, '');
		composition = applyTrackEdit(composition, id, { assetPath, label: base ? `${base} · RVC` : 'RVC' }, compCtx());
		commit();
		void decodePeaks(id, assetPath);
	}

	function removeTrack(id: string) {
		// T5.2: hard-delete the lane + its placements through the cube.
		composition = hardDeleteLane(composition, id);
		delete importErr[id];
		commit();
	}

	// ── T5.4.2: the shared Cut Timeline viewport ──────────────────────────
	// The detail pxPerFrame zoom is CutPanel state; the viewport derives BOTH
	// its scales from it through the cube's one frameToPx (owner invariant 3).
	let timelinePpx = $state(8); // the detail px/frame (the composer grid step)
	// A viewport placement edit routes through the composition cube (no model
	// copy in the component) and persists through the single commit() path.
	function patchCutPlacement(placementId: string, patch: { startFrame?: number; durationFrames?: number }) {
		composition = patchPlacement(composition, placementId, patch);
		commit();
	}
	// Concrete import failures, surfaced inline on the track row. The previous
	// silent catch made a failed import read as "uploaded audio, nothing
	// happened" — now every failure has a visible, actionable reason.
	let importErr = $state<Record<string, string>>({});
	function patchTrack(id: string, patch: Partial<FinalCutTrack>) {
		// T5.2: the legacy patch surface → composition ops (applyTrackEdit
		// routes each field onto the right layer: source / lane / placement).
		composition = applyTrackEdit(composition, id, patch, compCtx());
		commit();
	}
	// Bound a source in/out edit to the file's decoded duration and keep in <
	// out when both are explicit (0 out = run to the file end). Without this
	// the two range inputs were unbounded dead numbers before a file decoded,
	// which is why "the track ranges couldn't be set".
	function setSrcEdge(id: string, edge: 'in' | 'out', raw: number) {
		const t = tracks.find((x) => x.id === id);
		if (!t) return;
		const patch = nextSrcEdge(t, edge, raw, trackDuration(wave[id]));
		if (patch) patchTrack(id, patch);
	}

	// Pick an audio file for an added track (source-range model: the file is
	// the source, a SELECTED range of it is placed on the master). The picked
	// file is COPIED into the session's audio/ subfolder by the backend
	// (copy_audio_to_session — session-level audio, same media tree the engine
	// writes into) and the registered assetPath is stored on the track, so a
	// restart finds it inside the session. The physical waveform + the ffmpeg
	// mix graph land with S2f/S3/S4; until then a copied track is honest-
	// ready but not yet rendered.
	async function importAudio(trackId: string) {
		let picked: string | string[] | null;
		try {
			picked = await openDialog({
				multiple: false,
				filters: [{ name: 'Audio', extensions: ['mp3', 'wav', 'ogg', 'm4a', 'flac', 'aac'] }],
			});
		} catch {
			return; // dialog plugin unavailable (browser dev) — nothing to import
		}
		if (typeof picked !== 'string') return; // cancelled
		const file = String(picked);
		if (!session?.id) return;
		importErr = { ...importErr, [trackId]: '' };
		// Copy into the session subfolder; on success the track's assetPath points
		// at the in-session copy (stable across restarts). Rust takes ONE struct
		// argument named `input` (CopyAudioInput) — nest the fields under `input`,
		// the same convention as read_media_file / start_session_generation. The
		// previous flat {session_id, source_path} call was rejected by the backend
		// and the silent catch hid it: the "uploaded audio, nothing happened" bug.
		try {
			const copied = await invoke<string>('copy_audio_to_session', {
				input: { session_id: session.id, source_path: file },
			});
			const target = typeof copied === 'string' && copied ? copied : file;
			patchTrack(trackId, { assetPath: target, label: target.split(/[\\/]/).pop() ?? target });
			decodePeaks(trackId, target); // S2f: draw the real envelope under the row
		} catch (e) {
			importErr = { ...importErr, [trackId]: String(e).replace(/^Error:\s*/, '').slice(0, 180) };
		}
	}
	// ── Lane → pieces mapping (spans): 'whole film' = the lane rides the ENTIRE
	//    video; a pipe subset = one segment ON EACH selected pipe's master
	//    window (backend asplit fan-out). The pure half (spansOf / nextSpans)
	//    lives in the cutStore cube (slice C4); this wrapper applies it through
	//    the track patcher.
	function toggleSpan(t: FinalCutTrack, val: string) {
		const next = nextSpans(spansOf(t), val);
		patchTrack(t.id, { spans: next, span: next[0] ?? 'whole' });
	}

	// ── Persist: the Cut is a SEPARATE session slice — its own
	//    composers.final_cut_json column, written through save_final_cut,
	//    NEVER through the shared session store / undo-redo history (whose
	//    structuredClone can't carry a live Svelte proxy). commit() mirrors the
	//    editor down; a restart re-loads it via get_final_cut.
	let commitTimer: ReturnType<typeof setTimeout> | undefined;
	// Build the full final-cut sidecar from the live editor state (no side
	// effects). Shared by commit() (persist) and "Compose final" (send to the
	// backend cut-graph).
	function buildCut(): SessionFinalCut {
		// T5.2: emit the v1 composition document as the audio source of truth.
		// `buildCut` writes `audioComposition` and OMITS `tracks[]` (contract §1).
		// Legacy `tracks` is no longer passed: the composition carries it all.
		const sidecar = buildCutModel({
			rows, ranges, transitions, origGain, includeOrigAudio,
			composition,
			rangeOf, transOf,
		});
		// The uncommitted voice draft rides along so it persists with the
		// session slice (survives an app restart, not just a modal close).
		return { ...sidecar, voiceDraft: voiceDraft ? { ...voiceDraft } : null };
	}
	function commit() {
		const sid = session?.id;
		if (!sid) return;
		// Freeze the sidecar NOW (plain data, before a later session switch can
		// mutate the reactive editor state) so the debounced flush always writes
		// the session that triggered it, not a switched-to one.
		const sidecar = buildCut();
		if (commitTimer) clearTimeout(commitTimer);
		// Debounce: a gain/slicer drag fires many oninput ticks; collapse them
		// into one DB write. invoke serializes args through JSON, so the
		// (possibly proxy-derived) sidecar crosses cleanly to the backend — no
		// structuredClone.
		commitTimer = setTimeout(() => {
			void invoke('save_final_cut', { input: { session_id: sid, cut: sidecar } });
		}, 250);
	}

	// ── T5.2 pre-compose validation gate (contract §7/§9) ──────────────────
	// The authoritative `validate_final_cut_audio` command builds the canonical
	// timeline + runs the structured graph check. We run it on the LIVE editor
	// sidecar (debounced, after a short settle so a lane-arrange drag doesn't
	// thrash the check) and classify the result: a FATAL issue blocks the
	// compose button (shown with its reason); warnings are listed but never
	// block. This catches a broken composition BEFORE the ffmpeg graph runs —
	// the FE half of the "transition is complete" guarantee the owner asked
	// for (not "the migrator function exists", but "the gate actually runs").
	let audioIssues = $state<AudioGraphIssue[]>([]);
	let validating = $state(false);
	let validateSeq = 0;
	let validateTimer: ReturnType<typeof setTimeout> | undefined;
	function scheduleValidation() {
		if (validateTimer) clearTimeout(validateTimer);
		validateTimer = setTimeout(() => void runValidation(), 300);
	}
	async function runValidation() {
		const sid = session?.id;
		if (!sid) return;
		const sidecar = buildCut();
		const seq = ++validateSeq;
		validating = true;
		try {
			const issues = await invoke<AudioGraphIssue[]>('validate_final_cut_audio', {
				cut: sidecar,
				fps,
			});
			// A later edit re-validated while this was in flight: drop the stale
			// result (the sequence guard), only apply the latest.
			if (seq === validateSeq && sid === session?.id) {
				audioIssues = Array.isArray(issues) ? issues : [];
			}
		} catch (e) {
			// A validator transport error (no backend / IPC down in browser dev)
			// must NOT block compose with a false fatal — surface it as advisory
			// state, never as a blocking error. The compose path re-validates.
			if (seq === validateSeq && sid === session?.id) {
				audioIssues = [{ code: 'VALIDATE_UNAVAILABLE', fatal: false, subject: '', detail: String(e).slice(0, 140) }];
			}
		} finally {
			if (seq === validateSeq) validating = false;
		}
	}
	$effect(() => {
		// Re-validate when the composition document (its reference) or the
		// timeline source of truth (ranges) changes.
		const _deps = [composition, ranges, session?.id];
		scheduleValidation();
	});
	const blocking = $derived(partitionIssues(audioIssues).blocking);
	const warnings = $derived(partitionIssues(audioIssues).warnings);
	// The compose gate: block on ANY fatal issue, allow (with a warning
	// count) when only advisory issues remain.
	const composeBlocked = $derived(blocking.length > 0);
	async function onComposeFinal() {
		if (!onComposeCut || composeBlocked) return;
		// Re-run the authoritative check one last time on the CURRENT sidecar
		// (the debounced background result may be a half-tick stale) so the
		// gate decision is made against exactly what we're about to compose.
		const sidecar = buildCut();
		let gate: AudioGraphIssue[] = [];
		try {
			gate = (await invoke<AudioGraphIssue[]>('validate_final_cut_audio', { cut: sidecar, fps })) ?? [];
		} catch (e) {
			// Transport error on the final gate: do NOT silently proceed — surface
			// it and let the owner decide (an unvalidated compose of a fresh
			// composition is the silent-failure class this whole arc exists to
			// kill). The compose is refused until the validator is reachable.
			const msg = String(e).slice(0, 160);
			console.error('[CutPanel] validate gate unreachable, compose refused:', msg);
			audioIssues = [{ code: 'VALIDATE_UNAVAILABLE', fatal: true, subject: '', detail: msg }];
			return;
		}
		const { blocking: bl } = partitionIssues(gate);
		if (bl.length > 0) {
			// Blocked: refresh the panel list so the reason is visible on the row.
			audioIssues = gate;
			return;
		}
		// Warnings only (or clean): proceed. The backend re-validates anyway.
		void onComposeCut(sidecar, buildPreset());
	}

	async function loadCut() {
		const id = session?.id;
		if (!id) return;
		const fc = await invoke<SessionFinalCut | null>('get_final_cut', { sessionId: id });
		// The session may have switched while the fetch was in flight — only
		// apply to the session we actually loaded.
		if (id !== session?.id) return;
		ranges = {};
		transitions = {};
		// Reset the composition to the honest empty seed; the v1 document (or a
		// legacy migration of it) is applied below once the ranges are in.
		composition = emptyComposition();
		origGain = 0;
		includeOrigAudio = fc?.includeOriginalAudio ?? true;
		// A session switch (or an app restart) loads THIS session's own draft —
		// the previous session's typed text must not leak into the new one.
		voiceDraft = fc?.voiceDraft ?? null;
		if (fc) {
			for (const r of fc.ranges ?? []) ranges[r.pipeId] = { in: r.in, out: r.out };
			for (const t of fc.transitions ?? []) transitions[t.pipeId] = t;
			origGain = fc.originalGainDb ?? 0;
			// T5.2: load the composition. A v1 document is used as-is; a legacy
			// sidecar (tracks[], no audioComposition) is migrated onto the
			// timeline NOW so the editor opens on the new model (P5 mirror).
			if (fc.audioComposition && fc.audioComposition.version >= 1) {
				composition = fc.audioComposition;
			} else {
				composition = migrateLegacyToComposition(fc, compPipes, ranges, fps);
			}
			// Re-derive the real waveforms for any lane whose source carries an
			// assetPath (the envelope itself is transient — never persisted).
			for (const lane of composition.lanes) {
				const pls = composition.placements.filter((p) => p.laneId === lane.id);
				const srcId = pls[0]?.sourceId;
				if (!srcId) continue;
				const src = composition.sources.find((s) => s.id === srcId);
				if (src?.assetPath) decodePeaks(lane.id, src.assetPath);
			}
		}
	}

	// Load the slice once per session identity — a fresh Cut-tab open or a
	// session switch. Decode-on-load is separate (per assetPath, deduped).
	$effect(() => {
		const id = session?.id ?? null;
		if (id && id !== seededFor) {
			seededFor = id;
			void loadCut();
		}
	});

	// Real shot media per pipe: the generated clip (lastGeneration.videoPath),
	// else the first keyframe's generated preview. Resolved to a media:// URL
	// so the compose row shows the ACTUAL shot, never a placeholder gradient.
	const mediaSrcFor = (p: PipeRow): { kind: 'video' | 'image'; path: string } | null => {
		const clip = p.lastGeneration?.videoPath;
		if (clip) return { kind: 'video', path: clip };
		const kf0 = p.keyframes[0];
		const img = kf0?.previewLocalPath || kf0?.previewRemoteUrl;
		if (img) return { kind: 'image', path: img };
		return null;
	};
	let mediaUrls = $state<Record<string, { kind: 'video' | 'image'; url: string }>>({});
	$effect(() => {
		let cancelled = false;
		const jobs = rows
			.map((r) => ({ id: r.pipe.id, src: mediaSrcFor(r.pipe) }))
			.filter((x): x is { id: string; src: { kind: 'video' | 'image'; path: string } } => !!x.src);
		void Promise.all(
			jobs.map(async ({ id, src }) => {
				const url = await toMediaUrl(src.path, { variant: 'preview' });
				if (!cancelled && url) mediaUrls = { ...mediaUrls, [id]: { kind: src.kind, url } };
			}),
		);
		return () => {
			cancelled = true;
		};
	});
	const mediaOf = (id: string) => mediaUrls[id];
</script>

<div class="cut-panel">
	<div class="cut-head">
		<span class="cut-title"><ChromeIcon id="crop" size={13} /> CUT</span>
		<span class="cut-meta mono">
			{rows.length} pipes · {totalFramesUse}f · {fmtTime(totalSec)}
			{#if overlapFrames > 0}(−{overlapFrames}f xfades){/if}
		</span>
		<span style="flex:1"></span>
		{#if onComposeCut}
			{#if composeBlocked}
				<button class="cut-compose" disabled title={S.cutValidateBlocking}>Compose final</button>
			{:else}
				<button class="cut-compose" onclick={onComposeFinal}>Compose final</button>
			{/if}
		{:else if onCompose}
			<button class="cut-compose" onclick={onCompose}>Compose final</button>
		{/if}
	</div>

	<!-- T5.2 pre-compose gate (contract §7/§9): the live validation state. A
	     blocking fatal issue is shown in full (one line each) so the owner sees
	     the reason to fix; warnings are a count; clean is a quiet check. This is
	     the FE proof the migration is real — the gate actually runs. -->
	{#if onComposeCut && (blocking.length > 0 || warnings.length > 0 || validating || !audioIssues.length)}
		<div class="cut-validate" role="status">
			{#if blocking.length > 0}
				<span class="cut-validate-ico" title={S.cutValidateBlocking}>✖</span>
				<span class="cut-validate-head">{S.cutValidateBlocking} ({blocking.length})</span>
				<ul class="cut-validate-list">
					{#each blocking as i} <li>{issueLine(i)}</li> {/each}
				</ul>
			{:else if validating}
				<span class="cut-validate-ico">…</span><span>{S.cutValidateClean}…</span>
			{:else if warnings.length > 0}
				<span class="cut-validate-ico" title={S.cutValidateWarnings}>⚠</span>
				<span>{S.cutValidateWarnings} ({warnings.length})</span>
			{:else}
				<span class="cut-validate-ico">✓</span><span>{S.cutValidateClean}</span>
			{/if}
		</div>
	{/if}

	{#if rows.length === 0}
		<p class="cut-empty">No pipes in this session yet.</p>
	{:else}
		<CutSpine
			rows={rows}
			fps={fps}
			selectedIdx={selectedIdx}
			{rangeOf}
			{transOf}
			{mediaOf}
			onSelect={(i) => (selectedIdx = i)}
			onSetRange={setRange}
			onSetTrans={setTrans} />

		<!-- T5.4.2: the shared Cut Timeline — the video backbone and the audio
			 composition on ONE Project-Frame scale. Placements are INDEPENDENT of
			 the Pipe boundaries; the overview + detail are two scales of one
			 frameToPx; edits route back through the composition cube (patchCut
			 Placement → patchPlacement + commit), the component owns no model. -->
		<CutTimelineViewport
			windows={timeline.windows}
			composition={composition}
			fps={fps}
			wave={wave}
			pixelsPerFrame={timelinePpx}
			onZoom={(lvl) => (timelinePpx = lvl)}
			onPatchPlacement={patchCutPlacement} />

		<CutSound
			rows={rows}
			fps={fps}
			tracks={tracks}
			wave={wave}
			importErr={importErr}
			includeOrigAudio={includeOrigAudio}
			origGain={origGain}
			onOriginalAudio={(on) => { includeOrigAudio = on; commit(); }}
			onOriginalGain={(db) => { origGain = db; commit(); }}
			onAddTrack={addTrack}
			onImportAudio={importAudio}
			onPatch={patchTrack}
			onRemove={removeTrack}
			onToggleSpan={(id, val) => {
				const t = tracks.find((x) => x.id === id);
				if (t) toggleSpan(t, val);
			}}
			onSetSrcEdge={setSrcEdge}
			onOpenVoice={() => { voiceEditLaneId = null; voiceModalOpen = true; }}
			onEditVoice={(t) => { voiceEditLaneId = t.id; voiceModalOpen = true; }} />


		<!-- Voice lane modal: 4-step "enter / record / listen / tune" -->
			<CutVoice
				session={session}
				open={voiceModalOpen}
				onOpenChange={(o) => {
					voiceModalOpen = o;
					if (!o) voiceEditLaneId = null;
				}}
				totalFrames={totalFramesUse}
				onAddTrack={(t) => {
					addVoiceTrack(t);
					// Only a committed TTS lane consumes the draft (its text went
					// onto the timeline) — clear it AND persist the clear, else a
					// restart re-loads the stale draft from the session slice.
					// The recorded lane auto-commits on mic stop and must NOT
					// wipe the owner's typed TTS text.
					if (t.voice?.mode === 'text') { voiceDraft = null; commit(); }
				}}
				onRepointTrack={reparentVoiceTrack}
				editTrack={voiceEditLaneId ? (tracks.find((t) => t.id === voiceEditLaneId) ?? null) : null}
				onEditTrack={editVoiceTrack}
				draft={voiceEditLaneId ? null : voiceDraft}
				onDraft={(d) => {
					if (voiceEditLaneId) return;
					voiceDraft = d;
					// Persist into the session slice (debounced one DB write)
					// so the draft survives an app restart, not just a close.
					commit();
				}} />


		<CutMastering preset={preset} onPatch={patchPreset} />
	{/if}
</div>

<style>
	.cut-panel {
		display: flex;
		flex-direction: column;
		gap: 9px;
		padding: 16px;
		min-height: 100%;
		min-width: 0;
	}
	.cut-head {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-wrap: wrap;
	}
	.cut-title {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-weight: 700;
		letter-spacing: .12em;
		font-size: 11px;
		color: var(--text-primary);
	}
	.cut-meta { font-size: 10.5px; color: var(--text-muted); }
	.mono { font-family: var(--font-mono, monospace); }
	.cut-compose {
		font: inherit;
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		background: var(--bg-elevated);
		border: 1px solid var(--border-light);
		border-radius: 6px;
		padding: 6px 14px;
		cursor: pointer;
	}
	.cut-compose:hover { background: var(--bg-tertiary); }
	.cut-compose:disabled { opacity: .5; cursor: not-allowed; }
	.cut-empty { color: var(--text-muted); font-size: 12px; padding: 12px 2px; }
	/* T5.2 pre-compose gate: a quiet status row under the head. A fatal issue
	   lists each line; warnings are a count; clean is a check. Colour comes
	   from the theme tokens so it stays theme-correct. */
	.cut-validate {
		display: flex;
		flex-direction: column;
		gap: 3px;
		padding: 8px 14px 0;
		font-size: 10.5px;
		color: var(--text-muted);
	}
	.cut-validate .cut-validate-ico { font-weight: 700; }
	.cut-validate-head { font-weight: 600; color: var(--danger-color, #ff6b6b); }
	.cut-validate-list {
		margin: 2px 0 0;
		padding-left: 20px;
		list-style: disc;
		color: var(--danger-color, #ff6b6b);
	}
	.cut-validate-list li { font-family: var(--font-mono, monospace); font-size: 10px; }
	
</style>
