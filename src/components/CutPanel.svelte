<script lang="ts">
	// Cut page (final-presets R7 rev2): interactable compose list over the
	// existing compose engine. Ranges/transitions/gains/tracks are local
	// editor state; rendering/persistence lands with the audio rework (C6).
	import type { PipeRow, SessionData, FinalCutTrack, FinalCutTransition, SessionFinalCut, CompositionPreset, VoiceDraft } from '$types';
import { buildCut as buildCutModel, defaultPreset, rangeOf as rangeOfModel, transOf as transOfModel, nextRange, nextTrans, spansOf, nextSpans, nextSrcEdge, trackDuration, fmtTime, type WaveRec, buildPipeTimeline } from '$lib/cutStore';
	import { open as openDialog } from '@tauri-apps/plugin-dialog';
	import { invoke } from '@tauri-apps/api/core';
	import { toMediaUrl } from '$lib/mediaUrl';
	import ChromeIcon from './ChromeIcon.svelte';
	import CutMastering from './CutMastering.svelte';
	import CutSound from './CutSound.svelte';
	import CutSpine from './CutSpine.svelte';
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
	// Only the ADDED source-range sound lanes; the original lane is origGain.
	let tracks = $state<FinalCutTrack[]>([]);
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
		const n = tracks.length + 1;
		tracks = [
			...tracks,
			{
				id: `trk-${Date.now()}-${n}`,
				source: 'added',
				label: `Track ${n}`,
				assetPath: '',
				srcInSec: 0,
				srcOutSec: 0, // 0 = whole file (refined on import in S2d/S2f)
				placeAtFrame: 0,
				placeLenFrames: totalFramesUse,
				loop: true,
				fadeInSec: 1,
				fadeOutSec: 1,
				gainDb: -12,
				span: 'whole',
				spans: ['whole'],
			},
		];
		commit();
	}

	// The modal's open/close flag stays here (the trigger button in the sound
	// section drives it); CutVoice owns the whole 4-step flow + RVC-convert.
	let voiceModalOpen = $state(false);
	// The voice lane the modal is editing IN PLACE (null = add-a-new-lane mode).
	// Set by the ✎ button on a voice row in the sound section; the modal
	// pre-fills from it and every action patches that same lane (no dupes).
	let voiceEditTrack = $state<FinalCutTrack | null>(null);
	// NEW-LANE draft (mode + text + profile + tuning), persisted IN THE SESSION
	// SLICE (final_cut_json, via commit()) so the typed TTS text and the active
	// tab survive not just a modal close but an app restart. Kept in memory for
	// the modal's instant pre-fill; the debounced commit() is the durable copy.
	let voiceDraft = $state<VoiceDraft | null>(null);
	// ── Voice lane (source:'voice') handlers. The S3 modal flow (text → TTS, record →
	//    save, RVC convert) now lives in CutVoice (slice C3); the parent keeps the
	//    tracks array + commit and receives finished tracks back through the props.
	function addVoiceTrack(track: FinalCutTrack) {
		tracks = [...tracks, track];
		commit();
		// A recorded lane gets its live waveform now (exact old recToggle behavior);
		// the TTS lane keeps the old flat-curve behavior — no new invoke for it.
		if (track.voice?.mode === 'recorded') decodePeaks(track.id, track.assetPath ?? '');
	}
	// EDIT mode: patch the EXISTING voice lane (regenerated TTS / re-recorded /
	// RVC-repointed asset) — the lane id is preserved, so no duplicate row and
	// no lost placement/spans. decodePeaks refreshes the waveform from the
	// new asset so the owner sees the edited clip, not the old one.
	function editVoiceTrack(id: string, patch: Partial<FinalCutTrack>) {
		const next = tracks.map((t) => (t.id === id ? { ...t, ...patch } : t));
		if (!next.some((t) => t.id === id)) return;
		tracks = next;
		commit();
		const done = tracks.find((t) => t.id === id);
		if (done?.assetPath && done.assetPath !== (patch.assetPath ?? done.assetPath)) {
			void decodePeaks(id, done.assetPath);
		}
	}
	function reparentVoiceTrack(id: string, assetPath: string) {
		// This callback is ONLY the RVC-convert route (CutVoice calls it from
		// convertVoice, never a plain re-point), so mark the lane's label with a
		// "· RVC" marker: the CutSound row badge (/RVC/i) lights up from it, and
		// the owner can see from the list which lane was actually reshaped.
		const t = tracks.find((x) => x.id === id);
		const base = (t?.label ?? '').replace(/ · RVC$/g, '');
		patchTrack(id, { assetPath, label: base ? base + ' · RVC' : 'RVC' });
		void decodePeaks(id, assetPath);
	}

	function removeTrack(id: string) {
		tracks = tracks.filter((t) => t.id !== id);
		delete importErr[id];
		commit();
	}
	// Concrete import failures, surfaced inline on the track row. The previous
	// silent catch made a failed import read as "uploaded audio, nothing
	// happened" — now every failure has a visible, actionable reason.
	let importErr = $state<Record<string, string>>({});
	function patchTrack(id: string, patch: Partial<FinalCutTrack>) {
		tracks = tracks.map((t) => (t.id === id ? { ...t, ...patch } : t));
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
		const sidecar = buildCutModel({ rows, ranges, transitions, origGain, includeOrigAudio, tracks, rangeOf, transOf });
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
	async function loadCut() {
		const id = session?.id;
		if (!id) return;
		const fc = await invoke<SessionFinalCut | null>('get_final_cut', { sessionId: id });
		// The session may have switched while the fetch was in flight — only
		// apply to the session we actually loaded.
		if (id !== session?.id) return;
		ranges = {};
		transitions = {};
		tracks = [];
		origGain = 0;
		includeOrigAudio = fc?.includeOriginalAudio ?? true;
		// A session switch (or an app restart) loads THIS session's own draft —
		// the previous session's typed text must not leak into the new one.
		voiceDraft = fc?.voiceDraft ?? null;
		if (fc) {
			for (const r of fc.ranges ?? []) ranges[r.pipeId] = { in: r.in, out: r.out };
			for (const t of fc.transitions ?? []) transitions[t.pipeId] = t;
			origGain = fc.originalGainDb ?? 0;
			for (const t of fc.tracks ?? []) if (t.source === 'added' || t.source === 'voice') tracks.push({ ...t });
			// Re-derive the real waveforms for any persisted tracks that carry an
			// assetPath (the envelope itself is transient — never persisted).
			for (const t of fc.tracks ?? []) {
				if ((t.source === 'added' || t.source === 'voice') && t.assetPath) decodePeaks(t.id, t.assetPath);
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
			<button class="cut-compose" onclick={() => onComposeCut(buildCut(), buildPreset())}>Compose final</button>
		{:else if onCompose}
			<button class="cut-compose" onclick={onCompose}>Compose final</button>
		{/if}
	</div>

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
			onOpenVoice={() => { voiceEditTrack = null; voiceModalOpen = true; }}
			onEditVoice={(t) => { voiceEditTrack = t; voiceModalOpen = true; }} />


		<!-- Voice lane modal: 4-step "enter / record / listen / tune" -->
			<CutVoice
				session={session}
				open={voiceModalOpen}
				onOpenChange={(o) => {
					voiceModalOpen = o;
					if (!o) voiceEditTrack = null;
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
				editTrack={voiceEditTrack}
				onEditTrack={editVoiceTrack}
				draft={voiceEditTrack ? null : voiceDraft}
				onDraft={(d) => {
					if (voiceEditTrack) return;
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
	.cut-empty { color: var(--text-muted); font-size: 12px; padding: 12px 2px; }
	
</style>
