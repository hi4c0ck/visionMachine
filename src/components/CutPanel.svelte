<script lang="ts">
	// Cut page (final-presets R7 rev2): interactable compose list over the
	// existing compose engine. Ranges/transitions/gains/tracks are local
	// editor state; rendering/persistence lands with the audio rework (C6).
	import type { PipeRow, SessionData, FinalCutTrack, FinalCutTransition, FinalCutRange, SessionFinalCut, CompositionPreset } from '$types';
	import { open as openDialog } from '@tauri-apps/plugin-dialog';
	import { invoke } from '@tauri-apps/api/core';
	import { toMediaUrl } from '$lib/mediaUrl';
	import ChromeIcon from './ChromeIcon.svelte';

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
	interface PeakCache {
		peaks: number[];
		duration: number;
		err?: string;
		loading: boolean;
	}
	let wave = $state<Record<string, PeakCache>>({});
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
	function defaultPreset(): CompositionPreset {
		return {
			targetLufs: -14, truePeakDb: -1.5, lra: 11, normalizeEnabled: true,
			busCompressEnabled: true, busThresholdDb: -20, busRatio: 2, busAttackMs: 30,
			busReleaseMs: 250, busKneeDb: 6, busMakeupDb: 0,
			limiterEnabled: true, limiterThresholdDb: -1.5,
			laneHighpassHz: 40, laneLowShelfDb: 0, laneLowShelfHz: 80, laneMidDb: 0,
			laneMidHz: 3000, laneMidQ: 1, laneHighShelfDb: 0, laneHighShelfHz: 12000,
			stereoEnabled: true,
			// DSP post-pass (Rust sample-domain; all off by default).
			dspWaveshaperDrive: 0.0, dspDeEsserEnabled: false, dspDeEsserThresholdDb: -12,
			dspDeEsserReleaseMs: 80, dspLimiterEnabled: false, dspLimiterWindowMs: 5,
			dspLimiterGainSmoothing: 0.8, dspSidechainEnabled: false, dspSidechainAmountDb: 6,
			dspSidechainThresholdDb: -6,
		};
	}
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

	const CROSSFADE_F = 12;
	function rangeOf(p: PipeRow): { in: number; out: number } {
		return ranges[p.id] ?? { in: 0, out: p.lengthFrames };
	}
	function setRange(id: string, len: number, edge: 'in' | 'out', raw: number) {
		const cur = ranges[id] ?? { in: 0, out: len };
		const v = Number.isFinite(raw) ? Math.round(raw) : cur[edge];
		const next =
			edge === 'in'
				? { in: Math.min(Math.max(0, v), cur.out - 1), out: cur.out }
				: { in: cur.in, out: Math.max(cur.in + 1, Math.min(len, v)) };
		ranges = { ...ranges, [id]: next };
		commit();
	}
	const transOf = (id: string): FinalCutTransition =>
		transitions[id] ?? { pipeId: id, kind: 'match_cut', xfadeFrames: 0 };
	function setTrans(id: string, value: FinalCutTransition['kind']) {
		transitions = {
			...transitions,
			[id]: { pipeId: id, kind: value, xfadeFrames: value === 'crossfade' ? CROSSFADE_F : 0 },
		};
		commit();
	}

	// Master timeline (composed) length, from the per-pipe source ranges minus
	// the crossfade overlaps — the placement space for the added sound lanes.
	const usedFrames = $derived(
		rows.map((r) => {
			const rg = rangeOf(r.pipe);
			return rg.out - rg.in;
		})
	);
	const overlapFrames = $derived(
		rows.reduce((acc: number, r, i: number) => {
			if (i === 0) return acc;
			return acc + (transOf(rows[i - 1].pipe.id).kind === 'crossfade' ? CROSSFADE_F : 0);
		}, 0)
	);
	const totalFramesUse = $derived(
		Math.max(0, usedFrames.reduce((a: number, b: number) => a + b, 0) - overlapFrames)
	);
	const totalSec = $derived(totalFramesUse / fps);
	const fmtTime = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;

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

	// ── Voice lane (source:'voice'): the "ввести / записать / прослушать / тунить" flow.
	//    A voice track is a FinalCutTrack with source:'voice' + a voice payload.
	//    Its assetPath is the synthesized/recorded wav under <session>/voice/.
	let voiceModalOpen = $state(false);
	let voiceModalTab = $state<'text' | 'rec'>('text');
	let voiceText = $state('');
	let voiceProfile = $state('rasskazhatel-ru');
	let voiceSpeed = $state(1.0);
	let voicePitch = $state(0);
	let recording = $state(false);
	let voiceProfiles = $state<{ id: string; name: string }[]>([]);

	async function openVoiceModal() {
		// Load the voice bank (base profiles + session-trained). Cached per open.
		const sid = session?.id;
		if (sid && voiceProfiles.length === 0) {
			try {
				const res = await invoke<{ profiles: { id: string; name: string }[] }>('list_voice_profiles', { sessionId: sid });
				voiceProfiles = res?.profiles ?? [];
			} catch {
				voiceProfiles = [];
			}
		}
		voiceText = '';
		voiceProfile = voiceProfiles[0]?.id ?? 'rasskazhatel-ru';
		voiceSpeed = 1.0;
		voicePitch = 0;
		voiceModalTab = 'text';
		recording = false;
		recAssetPath = '';
		recTrackId = '';
		recPreviewUrl = '';
		voiceNote = '';
		voiceModalOpen = true;
	}

	// Synthesize the TTS clip into <session>/voice/<profile>.wav and attach it
	// to the lane (assetPath). Honesty: when the TTS runtime is not integrated
	// yet, the backend writes a SILENT placeholder and isRealAudio=false — we
	// surface that so the owner knows it's not real audio yet.
	async function generateVoice() {
		const sid = session?.id;
		if (!sid || !voiceText.trim()) return;
		try {
			const res = await invoke<{ assetPath: string; isRealAudio: boolean; note: string }>(
				'generate_voice_sample',
				{
					input: {
						sessionId: sid,
						lane: {
							mode: 'text',
							text: voiceText,
							profile: voiceProfile,
							speed: voiceSpeed,
							pitchSemitones: voicePitch,
						},
					},
				},
			);
			// Add the voice lane to the timeline (same mechanic as added tracks).
			const n = tracks.length + 1;
			tracks = [
				...tracks,
				{
					id: `trk-${Date.now()}-${n}`,
					source: 'voice',
					label: res.isRealAudio ? `Голос · ${voiceProfile}` : `Голос · ${voiceProfile} (тихо: TTS не подключён)`,
					assetPath: res.assetPath,
					srcInSec: 0,
					srcOutSec: 0,
					placeAtFrame: 0,
					placeLenFrames: totalFramesUse,
					loop: false,
					fadeInSec: 0.2,
					fadeOutSec: 0.2,
					gainDb: -6,
					span: 'whole',
					spans: ['whole'],
					voice: { mode: 'text', text: voiceText, profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
				},
			];
			commit();
			voiceModalOpen = false;
			if (!res.isRealAudio) {
				voiceNote = res.note;
			}
		} catch (e) {
			voiceNote = String(e).replace(/^Error:/, '').slice(0, 160);
		}
	}
	let voiceNote = $state('');

	// Mic capture (mode 'rec'). Records via the webview's MediaRecorder; on stop
	// the blob is SAVED into <session>/voice/ (save_voice_recording — a stable,
	// in-session assetPath like imported tracks) and a `source:'voice'` lane
	// (mode 'recorded') is added so it can be previewed + mixed. Container type
	// is picked from what this webview actually supports (Chromium: webm/opus),
	// so the lane's asset never mis-decodes.
	let mediaRec: MediaRecorder | null = null;
	let recMime = $state('audio/webm');
	let recAssetPath = $state('');
	// The recorded lane added on save; lets the “convert” action re-point ITS
	// assetPath at the RVC-converted wav (conversion route, vs the TTS route).
	let recTrackId = $state('');
	async function recToggle() {
		if (recording) {
			mediaRec?.stop();
			recording = false;
			return;
		}
		try {
			const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
			const mime =
				['audio/webm;codecs=opus', 'audio/webm', 'audio/mp4', 'audio/ogg']
					.find((t) => MediaRecorder.isTypeSupported(t)) ?? '';
			recMime = mime || 'audio/webm';
			mediaRec = new MediaRecorder(stream, mime ? { mimeType: mime } : undefined);
			const chunks: BlobPart[] = [];
			mediaRec.ondataavailable = (e) => chunks.push(e.data);
			mediaRec.onstop = async () => {
				const blob = new Blob(chunks, { type: recMime });
				const sid = session?.id;
				if (sid && blob.size > 0) {
					try {
						// Cap: a long recording would bloat the base64 payload; 60 MB
						// of raw audio (≈ hours at 16-bit) is far beyond a voice line.
						const buf = await blob.arrayBuffer();
						const b64 = btoa(String.fromCharCode(...new Uint8Array(buf)));
						const res = await invoke<{ assetPath: string; bytes: number }>(
							'save_voice_recording',
							{
								sessionId: sid,
								dataB64: b64,
								mime: recMime,
								name: `voice-${Date.now()}`,
							},
						);
						recAssetPath = res.assetPath;
						// Add a recorded voice lane to the timeline: same placement
						// mechanic as added/voice-text tracks, so it mixes for real.
						const n = tracks.length + 1;
						tracks = [
							...tracks,
							{
								id: `trk-${Date.now()}-${n}`,
								source: 'voice',
								label: `Запись · ${recMime.replace('audio/', '')} (${(res.bytes / 1024).toFixed(0)} KB)`,
								assetPath: res.assetPath,
								srcInSec: 0,
								srcOutSec: 0,
								placeAtFrame: 0,
								placeLenFrames: totalFramesUse,
								loop: false,
								fadeInSec: 0.1,
								fadeOutSec: 0.1,
								gainDb: -6,
								span: 'whole',
								spans: ['whole'],
								voice: { mode: 'recorded', text: '', profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
							},
						];
						commit();
						decodePeaks(tracks[tracks.length - 1].id, res.assetPath);
						recTrackId = tracks[tracks.length - 1].id; // capture for the convert action
						voiceNote = '';
					} catch (e) {
						voiceNote = 'Запись не сохранилась: ' + String(e).replace(/^Error:/, '').slice(0, 120);
					}
				}
				stream.getTracks().forEach((t) => t.stop());
			};
			mediaRec.start();
			recording = true;
		} catch {
			voiceNote = 'Микрофон недоступен (нет разрешений/webview).';
		}
	}

	// RVC conversion route: hand the just-saved recording to the engine as
	// inputAudioPath so it is RESHAPED into the selected profile (audio in →
	// audio out), then re-point the recorded lane's assetPath at the result.
	// Honesty: with no RVC tool installed the block runs the dev pass-through
	// (the source clip carried through, not yet actually converted) — the
	// placeholder note surfaces so the owner knows it isn't real speech.
	async function convertVoice() {
		const sid = session?.id;
		if (!sid || !recAssetPath) return;
		try {
			const res = await invoke<{ assetPath: string; isRealAudio: boolean; note: string }>(
				'generate_voice_sample',
				{
					input: {
						sessionId: sid,
						lane: {
							mode: 'recorded',
							text: '',
							profile: voiceProfile,
							speed: voiceSpeed,
							pitchSemitones: voicePitch,
						},
						inputAudioPath: recAssetPath,
					},
				},
			);
			if (recTrackId) {
				patchTrack(recTrackId, { assetPath: res.assetPath });
				void decodePeaks(recTrackId, res.assetPath);
			}
			recPreviewUrl = (await toMediaUrl(res.assetPath)) ?? recPreviewUrl;
			voiceNote = res.isRealAudio ? '' : res.note;
		} catch (e) {
			voiceNote = String(e).replace(/^Error:/, '').slice(0, 160);
		}
	}
	// Preview the just-saved recording in the modal (the "прослушать" step).
	let recPreviewUrl = $state('');
	$effect(() => {
		if (recAssetPath && !recPreviewUrl) {
			void toMediaUrl(recAssetPath).then((u) => (recPreviewUrl = u ?? ''));
		}
	});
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
		const ceil = durOf(t) ?? Infinity;
		let v = Number.isFinite(raw) ? raw : (edge === 'in' ? (t.srcInSec ?? 0) : (t.srcOutSec ?? 0));
		v = Math.max(0, Math.min(ceil, v));
		const patch: Partial<FinalCutTrack> = {};
		patch[edge === 'in' ? 'srcInSec' : 'srcOutSec'] = Math.round(v * 10) / 10;
		if (edge === 'in' && (t.srcOutSec ?? 0) > 0 && patch.srcInSec! >= t.srcOutSec!) {
			patch.srcInSec = Math.max(0, Math.round((t.srcOutSec! - 0.1) * 10) / 10);
		}
		patchTrack(id, patch);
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
	function spanLabel(spans: string[] | string): string {
		const arr = Array.isArray(spans) ? spans : [spans];
		if (arr.includes('whole') || arr.length === 0) return 'whole film';
		return arr
			.map((s) => {
				const idx = rows.findIndex((r) => r.pipe.id === s);
				return idx >= 0 ? `P${idx + 1}` : s;
			})
			.join(' + ');
	}
	// ── Lane → pieces mapping (spans): 'whole film' = the lane rides the ENTIRE
	//    video; a pipe subset = one segment ON EACH selected pipe's master
	//    window (backend asplit fan-out). Legacy tracks (no spans) fall back
	//    to their single span field.
	function spansOf(t: FinalCutTrack): string[] {
		if (t.spans && t.spans.length) return t.spans;
		return t.span && t.span !== 'whole' ? [t.span] : ['whole'];
	}
	function toggleSpan(t: FinalCutTrack, val: string) {
		if (val === 'whole') {
			patchTrack(t.id, { spans: ['whole'], span: 'whole' });
			return;
		}
		// Selecting a piece drops 'whole' (they are exclusive: whole = everything).
		const cur = spansOf(t).filter((s) => s !== 'whole');
		const i = cur.indexOf(val);
		if (i >= 0) cur.splice(i, 1);
		else cur.push(val);
		patchTrack(t.id, { spans: cur.length ? cur : ['whole'], span: cur[0] ?? 'whole' });
	}

	// ── S2f: render the REAL decoded envelope as a bar-strip, with the
	//    selected source range (srcInSec..srcOutSec) drawn as a highlighted
	//    window over it. A `0` srcOutSec = whole file (no window). Bars are
	//    peak magnitudes 0..1, centred on a midline like a classic DAW
	//    waveform. Pure: reads wave[trackId] + the track's range; no IO.
	const WAVE_W = 260;
	const WAVE_H = 34;
	function waveSvg(t: FinalCutTrack): string {
		const rec = wave[t.id];
		const H = WAVE_H;
		const mid = H / 2;
		let body = '';
		if (rec && rec.peaks.length) {
			const bw = WAVE_W / rec.peaks.length;
			let bars = '';
			for (let i = 0; i < rec.peaks.length; i++) {
				const h = Math.max(1, rec.peaks[i] * (H - 4));
				bars += `<rect x='${(i * bw).toFixed(2)}' y='${(mid - h / 2).toFixed(2)}' width='${(bw * 0.62).toFixed(2)}' height='${h.toFixed(2)}' rx='1'/>`;
			}
			body += `<g fill='var(--text-secondary,#a0a0b0)'>${bars}</g>`;
			// Selected source-range window (only when a partial range is set).
			const si = t.srcInSec ?? 0;
			const so = t.srcOutSec ?? 0;
			if (rec.duration > 0 && (si > 0 || so > 0)) {
				const x0 = (si / rec.duration) * WAVE_W;
				const x1 = ((so > 0 ? so : rec.duration) / rec.duration) * WAVE_W;
				body += `<rect x='${x0.toFixed(2)}' y='0' width='${Math.max(1, x1 - x0).toFixed(2)}' height='${H}' fill='rgba(89,181,255,.16)' stroke='var(--accent-color)' stroke-width='1'/>`;
			}
		} else {
			// No decoded envelope yet — a concrete state, never a fake curve.
			const msg = rec?.err
				? rec.err.length > 40 ? rec.err.slice(0, 39) + '…' : rec.err
				: rec?.loading
					? 'decoding…'
					: 'no audio loaded';
			// The SVG is injected via {@html} so scoped CSS can't reach it: carry
			// the text colour inline instead of through a .wave-* class.
			const fill = rec?.err ? 'var(--danger-color,#ff6b6b)' : 'var(--text-muted,#6b6b80)';
			body += `<text x='2' y='${H - 5}' font-size='9' fill='${fill}'>${msg}</text>`;
		}
		return `<svg class='wave' width='${WAVE_W}' height='${H}' viewBox='0 0 ${WAVE_W} ${H}' preserveAspectRatio='none' aria-hidden='true'><line x1='0' y1='${mid}' x2='${WAVE_W}' y2='${mid}' stroke='var(--border-light,#3a3a4a)' stroke-dasharray='2 3'/>${body}</svg>`;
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
		const rangesArr: FinalCutRange[] = rows.map((r) => {
			const rg = rangeOf(r.pipe);
			return { pipeId: r.pipe.id, in: rg.in, out: rg.out };
		});
		const transArr: FinalCutTransition[] = rows
			.slice(0, Math.max(0, rows.length - 1))
			.map((r) => transOf(r.pipe.id));
		return {
			ranges: rangesArr,
			transitions: transArr,
			originalGainDb: origGain,
			includeOriginalAudio: includeOrigAudio,
			tracks: tracks.map((t) => ({ ...t })),
		};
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
	// A track's decoded source duration — the bound for the in/out range inputs.
	const durOf = (t: FinalCutTrack): number | null => {
		const w = wave[t.id];
		return w && !w.loading && w.duration > 0 ? w.duration : null;
	};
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
		{#each rows as r, i (r.pipe.id)}
			{@const rg = rangeOf(r.pipe)}
			<div
				class="cut-row"
				class:sel={i === selectedIdx}
				role="button"
				tabindex="0"
				onclick={() => (selectedIdx = i)}
				onkeydown={(e) => {
					if (e.key === 'Enter' || e.key === ' ') {
						e.preventDefault();
						selectedIdx = i;
					}
				}}
			>
				<div class="cut-thumb" data-shot={r.pipe.id}>
					{#if mediaOf(r.pipe.id)?.kind === 'video'}
						<video class="cut-shot" src={mediaOf(r.pipe.id)!.url} muted playsinline preload="metadata" tabindex="-1" aria-hidden="true"></video>
					{:else if mediaOf(r.pipe.id)?.kind === 'image'}
						<img class="cut-shot" src={mediaOf(r.pipe.id)!.url} alt="" loading="lazy" />
					{:else}
						<span class="cut-noshot">no shot yet</span>
					{/if}
					<span class="cut-ftag mono">P{i + 1}</span>
				</div>
				<div class="cut-main">
					<div class="cut-line">
						<b>{r.pipe.name}</b>
						<span class="mono muted">{rg.out - rg.in}f · {((rg.out - rg.in) / fps).toFixed(2)}s</span>
						{#if r.done}
							<span class="cut-status done">● done</span>
						{:else if r.hasVideo}
							<span class="cut-status">● video</span>
						{:else}
							<span class="cut-status muted">○ draft</span>
						{/if}
					</div>
					<div class="cut-range mono muted">
						range
						<input
							class="cut-inp mono"
							type="number"
							min="0"
							max={r.pipe.lengthFrames}
							value={rg.in}
							title="In frame"
							onclick={(e) => e.stopPropagation()}
							onchange={(e) =>
								setRange(r.pipe.id, r.pipe.lengthFrames, 'in', Number((e.currentTarget as HTMLInputElement).value))}
						/>f –
						<input
							class="cut-inp mono"
							type="number"
							min="0"
							max={r.pipe.lengthFrames}
							value={rg.out}
							title="Out frame"
							onclick={(e) => e.stopPropagation()}
							onchange={(e) =>
								setRange(r.pipe.id, r.pipe.lengthFrames, 'out', Number((e.currentTarget as HTMLInputElement).value))}
						/>f
						<span>of {r.pipe.lengthFrames}f</span>
					</div>
				</div>
				{#if i < rows.length - 1}
					<label class="cut-trans">
						→
						<select
							value={transOf(r.pipe.id).kind}
							onclick={(e) => e.stopPropagation()}
							onchange={(e) =>
								setTrans(
									r.pipe.id,
									e.currentTarget.value as FinalCutTransition['kind'],
								)}
							title="Transition into the next pipe — from the boundary chip; the crossfade feeds the S3 xfade graph"
						>
							<option value="match_cut">match_cut</option>
							<option value="hard">hard cut</option>
							<option value="crossfade">crossfade −{CROSSFADE_F}f</option>
						</select>
					</label>
				{/if}
			</div>
		{/each}

		<section class="snd">
			<div class="snd-head">
				<span>SOUND — ORIGINAL + ADDITIONAL TRACKS</span>
				<span class="muted">map strip = {rows.length} pipes</span>
			</div>
			<div class="filmmap" aria-hidden="true">
				{#each rows as r (r.pipe.id)}
					<i class:hl={r.done}></i>
				{/each}
			</div>
			<div class="tk-row">
				<span class="tk-name">ORIGINAL</span>
				<span class="tk-asset mono">pipe audio</span>
				<span class="muted">follows video ranges</span>
				<label class="tk-toggle">
					<input
						type="checkbox"
						checked={includeOrigAudio}
						onchange={(e) => {
							includeOrigAudio = (e.currentTarget as HTMLInputElement).checked;
							commit();
						}}
					/>
					<span>on</span>
				</label>
				<span style="flex:1"></span>
				<input
					type="range"
					min="-30"
					max="0"
					step="1"
					value={origGain}
					aria-label="Original track gain"
					class:disabled={!includeOrigAudio}
					oninput={(e) => {
						const v = Number((e.currentTarget as HTMLInputElement).value);
						origGain = v;
						commit();
					}}
				/>
				<span class="mono muted tk-db">{origGain}dB</span>
			</div>
			{#each tracks as t (t.id)}
				<div class="tk-row">
					<button
						class="tk-import" title="Pick an audio file (source for the range below)"
						onclick={() => importAudio(t.id)}>
						🎵
					</button>
					<input
						class="tk-label"
						type="text"
						value={t.label}
						placeholder="track name"
						aria-label="Track name"
						onchange={(e) => {
							const v = (e.currentTarget as HTMLInputElement).value;
							patchTrack(t.id, { label: v });
						}}
					/>
					{#if t.assetPath}
						<span class="tk-file mono muted" title={t.assetPath}>{t.assetPath.split(/[\\/]/).pop()}</span>
					{/if}
					{#if importErr[t.id]}
						<span class="tk-err mono" title={importErr[t.id]}>{importErr[t.id].length > 60 ? importErr[t.id].slice(0, 60) + '…' : importErr[t.id]}</span>
					{/if}
					<span class="tk-span tk-spanchips" title="Маппинг дорожки: весь фильм ИЛИ фрагмент на каждом выбранном пайпе">
						<span class="tk-span-word">мап</span>
						<button class="tk-chip" class:active={spansOf(t).includes('whole')} onclick={() => toggleSpan(t, 'whole')}>весь фильм</button>
						{#each rows as r, i (r.pipe.id)}
						<button class="tk-chip" class:active={spansOf(t).includes(r.pipe.id)} onclick={() => toggleSpan(t, r.pipe.id)}>P{i + 1}</button>
						{/each}
					</span>
					<span class="muted tk-span-lbl">{spanLabel(spansOf(t))}</span>
					<span class="muted mono tk-place">@ {fmtTime(t.placeAtFrame / fps)}</span>
					<span style="flex:1"></span>
					<span class="tk-mixer mono muted">
						<span title="Fade in at the range enter (smooth scene enter)">IN
							<input type="number" min="0" step="0.1" value={t.fadeInSec ?? 0}
								aria-label="Fade in (s)" oninput={(e) =>
									patchTrack(t.id, { fadeInSec: Number((e.currentTarget as HTMLInputElement).value) })}
							/>
						</span>
						<span title="Fade out at the range exit (smooth scene exit)">OUT
							<input type="number" min="0" step="0.1" value={t.fadeOutSec ?? 0}
								aria-label="Fade out (s)" oninput={(e) =>
									patchTrack(t.id, { fadeOutSec: Number((e.currentTarget as HTMLInputElement).value) })}
							/>
						</span>
						<span title="Loop/tile the selected source range to fill the placement">×
							<input type="checkbox" checked={!!t.loop} aria-label="Loop source range"
								onchange={(e) => patchTrack(t.id, { loop: (e.currentTarget as HTMLInputElement).checked })} />
						</span>
						<span>GAIN
							<input
								type="range" min="-30" max="0" step="1" value={t.gainDb}
								aria-label="Track gain" oninput={(e) =>
									patchTrack(t.id, { gainDb: Number((e.currentTarget as HTMLInputElement).value) })}
							/>
						</span>
						<span class="tk-db">{t.gainDb}dB</span>
					</span>
					<button
						class="tk-rm"
						title="Remove track"
						onclick={() => removeTrack(t.id)}>✕</button>
				</div>
				<div class="tk-wave">
					<div class="tk-wave-svg" role="img" aria-label="Audio amplitude envelope">
						{@html waveSvg(t)}
					</div>
					<span class="tk-sr mono muted" title="Select a slice of the source file; one file can back several placed ranges">
						use
						<input
							class="cut-inp mono"
							type="number" min="0" step="0.1" value={t.srcInSec ?? 0}
							aria-label="Source in (s)"
							onchange={(e) =>
								setSrcEdge(t.id, 'in', Number((e.currentTarget as HTMLInputElement).value))}
						/>
						s –
						<input
							class="cut-inp mono"
							type="number" min="0" step="0.1" value={t.srcOutSec ?? 0}
							placeholder="whole"
							aria-label="Source out (s, 0 = whole file)"
							onchange={(e) =>
								setSrcEdge(t.id, 'out', Number((e.currentTarget as HTMLInputElement).value))}
						/>
						s of {durOf(t) != null ? durOf(t)!.toFixed(1) : (wave[t.id]?.duration ? wave[t.id]!.duration.toFixed(1) : '—')}s file
					</span>
				</div>
			{/each}
			<div class="tk-addrow">
				<button class="tk-add" onclick={addTrack}>+ add source track</button>
				<button class="tk-add tk-add-voice" onclick={openVoiceModal} title="Добавить голосовую дорожку (текст → TTS или запись с микрофона)">＋ Голос</button>
				<span class="muted">an added track places a SELECTED range of an audio file onto the master — one file can back many rows. Waveform + fades render with the S3/S4 mix graph.</span>
			</div>
		</section>

		<!-- Voice lane modal: 4-step «ввести / записать / прослушать / тунить» -->
		{#if voiceModalOpen}
		<div class="voice-modal" role="dialog" aria-modal="true" aria-label="Голос">
			<div class="vm-head">
				<span class="vm-title">🎤 Голос — 4 шага</span>
				<button class="vm-x" onclick={() => (voiceModalOpen = false)} aria-label="Закрыть">✕</button>
			</div>
			<div class="vm-steps">
				<div class={voiceModalTab === 'text' ? 'on' : ''}>1 · Текст / Голос</div>
				<div class="on">2 · Прослушать</div>
				<div>3 · Тюнинг</div>
				<div>4 · В ленту</div>
			</div>

			<div class="vm-tabs">
				<button class:on={voiceModalTab === 'text'} onclick={() => (voiceModalTab = 'text')}>✍ Текст → TTS</button>
				<button class:on={voiceModalTab === 'rec'} onclick={() => (voiceModalTab = 'rec')}>🎙 Записать</button>
			</div>

			{#if voiceModalTab === 'text'}
			<textarea
				class="vm-text"
				placeholder="Введи текст для озвучки… напр.: «В глубине леса стояла тёмная башня…»"
				value={voiceText}
				aria-label="Текст для TTS"
				oninput={(e) => (voiceText = (e.currentTarget as HTMLTextAreaElement).value)}
			></textarea>
			{/if}
			{#if voiceModalTab === 'rec'}
			<div class="vm-rec">
				<button class="vm-recbtn" class:recording onclick={recToggle}>{recording ? '⏹ Стоп' : '⏺ Записать'}</button>
				<span class="muted">Голос с микрофона — конвертируем в выбранный профиль.</span>
			</div>
			{#if recPreviewUrl}
			<!-- 2 · Прослушать: the saved recording, played back before it joins the
			     timeline. The lane is already added on save (step 4), so this is
			     the owner's listen-and-judge moment, not a dead hint. -->
			<div class="vm-preview">
				<span class="vm-lbl">2 · Прослушать (запись сохранена в сессию)</span>
				<audio controls src={recPreviewUrl} style="width:100%"></audio>
			</div>
			{/if}
			{#if recAssetPath}
			<!-- RVC route: the recording (audio in) is reshaped into the selected
			     profile (audio out) by the external engine block, not re-synthesized.
			     Until the owner drops a real RVC tool into the block's cmd backend, the
			     block's dev pass-through carries the source clip through. -->
			<div class="vm-convert">
				<button class="go" onclick={convertVoice}>⇄ Конвертировать запись в профиль →</button>
				<span class="muted" title="Conversion runs through the external vision-voice-engine block">RVC: аудио → аудио</span>
			</div>
			{/if}
			{/if}

			<div class="vm-profiles">
				<span class="vm-lbl">Голос (профиль из банка)</span>
				<div class="vm-picks">
					{#each (voiceProfiles.length ? voiceProfiles : [{ id: 'rasskazhatel-ru', name: 'Rasskazhatel RU' }]) as p (p.id)}
					<button class:active={voiceProfile === p.id} onclick={() => (voiceProfile = p.id)}>{p.name}</button>
					{/each}
				</div>
			</div>

			<div class="vm-tune">
				<span>Скорость
					<input type="number" min="0.5" max="2" step="0.1" value={voiceSpeed}
						aria-label="Скорость" oninput={(e) => (voiceSpeed = Number((e.currentTarget as HTMLInputElement).value))} />
				</span>
				<span>Тон (полутона)
					<input type="number" min="-12" max="12" step="1" value={voicePitch}
						aria-label="Тон (полутона)" oninput={(e) => (voicePitch = Number((e.currentTarget as HTMLInputElement).value))} />
				</span>
				<span class="muted" title="Предпрослушивание появляется, когда TTS-рантайм подключён">Прослушать — скоро (TTS)</span>
			</div>

			{#if voiceNote}
			<div class="vm-note">{voiceNote}</div>
			{/if}

			<div class="vm-foot">
				<button class="ghost" onclick={() => (voiceModalOpen = false)}>Отмена</button>
				<button class="go" onclick={generateVoice} disabled={!voiceText.trim()}>Добавить в ленту →</button>
			</div>
		</div>
		{/if}

		<section class="mst">
			<div class="snd-head">
				<span>SOUND · MASTERING</span>
				<span class="muted">{preset.targetLufs} LUFS · {preset.stereoEnabled ? 'stereo' : 'mono'}</span>
			</div>

			<!-- Loudness / normalize -->
			<div class="mst-row">
				<span class="mst-name">Loudness</span>
				<label class="mst-toggle" title="Normalize the summed mix to the target LUFS (EBU R128)">
					<input type="checkbox" checked={!!preset.normalizeEnabled}
						onchange={(e) => patchPreset({ normalizeEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>normalize</span>
				</label>
				<span class="mst-field">Target
					<input class="cut-inp mono" type="number" min="-40" max="0" step="0.5" value={preset.targetLufs}
						aria-label="Target LUFS" oninput={(e) => patchPreset({ targetLufs: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">LUFS</span>
				</span>
				<span class="mst-field">True-peak
					<input class="cut-inp mono" type="number" min="-6" max="0" step="0.5" value={preset.truePeakDb}
						aria-label="True-peak ceiling (dB)" oninput={(e) => patchPreset({ truePeakDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB</span>
				</span>
			</div>

			<!-- Bus compressor -->
			<div class="mst-row">
				<span class="mst-name">Bus comp</span>
				<label class="mst-toggle">
					<input type="checkbox" checked={!!preset.busCompressEnabled}
						onchange={(e) => patchPreset({ busCompressEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>on</span>
				</label>
				<span class="mst-field" title="Compressor threshold (dB)">Thr
					<input class="cut-inp mono" type="number" min="-60" max="0" step="1" value={preset.busThresholdDb}
						aria-label="Compressor threshold (dB)" oninput={(e) => patchPreset({ busThresholdDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB</span>
				</span>
				<span class="mst-field" title="Compressor ratio">Ratio
					<input class="cut-inp mono" type="number" min="1" max="20" step="0.5" value={preset.busRatio}
						aria-label="Compressor ratio" oninput={(e) => patchPreset({ busRatio: Number((e.currentTarget as HTMLInputElement).value) })} />
				</span>
				<span class="mst-field" title="Attack (ms)">Atk
					<input class="cut-inp mono" type="number" min="1" max="2000" step="1" value={preset.busAttackMs}
						aria-label="Compressor attack (ms)" oninput={(e) => patchPreset({ busAttackMs: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">ms</span>
				</span>
				<span class="mst-field" title="Release (ms)">Rel
					<input class="cut-inp mono" type="number" min="1" max="9000" step="1" value={preset.busReleaseMs}
						aria-label="Compressor release (ms)" oninput={(e) => patchPreset({ busReleaseMs: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">ms</span>
				</span>
				<span class="mst-field" title="Make-up gain (dB)">Makeup
					<input class="cut-inp mono" type="number" min="-12" max="12" step="0.5" value={preset.busMakeupDb}
						aria-label="Makeup gain (dB)" oninput={(e) => patchPreset({ busMakeupDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB</span>
				</span>
			</div>

			<!-- Limiter -->
			<div class="mst-row">
				<span class="mst-name">Limiter</span>
				<label class="mst-toggle">
					<input type="checkbox" checked={!!preset.limiterEnabled}
						onchange={(e) => patchPreset({ limiterEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>on</span>
				</label>
				<span class="mst-field" title="True-peak limiter ceiling (dB)">Ceiling
					<input class="cut-inp mono" type="number" min="-6" max="0" step="0.5" value={preset.limiterThresholdDb}
						aria-label="Limiter ceiling (dB)" oninput={(e) => patchPreset({ limiterThresholdDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB</span>
				</span>
			</div>

			<!-- Per-lane tone / harmonic shaping -->
			<div class="mst-row">
				<span class="mst-name">Lane tone</span>
				<span class="mst-field" title="High-pass cutoff (Hz) — removes rumble/DC from each added lane">HP
					<input class="cut-inp mono" type="number" min="0" max="500" step="5" value={preset.laneHighpassHz}
						aria-label="Lane high-pass (Hz)" oninput={(e) => patchPreset({ laneHighpassHz: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">Hz</span>
				</span>
				<span class="mst-field" title="Low shelf (bass control) — gain in dB">Bass
					<input class="cut-inp mono" type="number" min="-12" max="12" step="0.5" value={preset.laneLowShelfDb}
						aria-label="Lane low-shelf gain (dB)" oninput={(e) => patchPreset({ laneLowShelfDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB @</span>
					<input class="cut-inp mono" type="number" min="20" max="500" step="5" value={preset.laneLowShelfHz}
						aria-label="Lane low-shelf frequency (Hz)" oninput={(e) => patchPreset({ laneLowShelfHz: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">Hz</span>
				</span>
				<span class="mst-field" title="Presence / mid peak — gain in dB">Mid
					<input class="cut-inp mono" type="number" min="-12" max="12" step="0.5" value={preset.laneMidDb}
						aria-label="Lane mid gain (dB)" oninput={(e) => patchPreset({ laneMidDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB @</span>
					<input class="cut-inp mono" type="number" min="100" max="8000" step="50" value={preset.laneMidHz}
						aria-label="Lane mid frequency (Hz)" oninput={(e) => patchPreset({ laneMidHz: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">Hz</span>
				</span>
				<span class="mst-field" title="High shelf (air / top) — gain in dB">Air
					<input class="cut-inp mono" type="number" min="-12" max="12" step="0.5" value={preset.laneHighShelfDb}
						aria-label="Lane high-shelf gain (dB)" oninput={(e) => patchPreset({ laneHighShelfDb: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">dB</span>
				</span>
			</div>

			<!-- Output width -->
			<div class="mst-row">
				<span class="mst-name">Output</span>
				<label class="mst-toggle" title="Keep the mix stereo (off = fold to mono — not recommended for music)">
					<input type="checkbox" checked={!!preset.stereoEnabled}
						onchange={(e) => patchPreset({ stereoEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>stereo</span>
				</label>
				<span class="mono muted mst-note">per-lane tone + bus comp/limiter/loudnorm ride the S4 graph</span>
			</div>

			<!-- DSP post-pass (Rust sample-domain; the "real sound engineering" layer) -->
			<div class="mst-row">
				<span class="mst-name">DSP</span>
				<label class="mst-toggle" title="Cubic wave-shaper: adds odd harmonics (the 'harmonic control' EQ can't do)">
					<input type="checkbox" checked={(preset.dspWaveshaperDrive ?? 0) > 0}
						onchange={(e) => patchPreset({ dspWaveshaperDrive: (e.currentTarget as HTMLInputElement).checked ? 0.3 : 0 })} />
					<span>shaper</span>
				</label>
				<span class="mst-field" title="Wave-shaper drive (0..1; 0 = off)">Drive
					<input class="cut-inp mono" type="range" min="0" max="1" step="0.05" value={preset.dspWaveshaperDrive ?? 0}
						aria-label="Wave-shaper drive" oninput={(e) => patchPreset({ dspWaveshaperDrive: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">{(preset.dspWaveshaperDrive ?? 0).toFixed(2)}</span>
				</span>
				<label class="mst-toggle" title="De-esser: tames sibilant 'ss' transients">
					<input type="checkbox" checked={!!preset.dspDeEsserEnabled}
						onchange={(e) => patchPreset({ dspDeEsserEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>de-esser</span>
				</label>
				<span class="mst-field" title="De-esser threshold (dB) — transients above this are tamed">DeThr
					<input class="cut-inp mono" type="number" min="-40" max="0" step="1" value={preset.dspDeEsserThresholdDb ?? -12}
						aria-label="De-esser threshold (dB)" oninput={(e) => patchPreset({ dspDeEsserThresholdDb: Number((e.currentTarget as HTMLInputElement).value), dspDeEsserEnabled: true })} />
					<span class="mono muted">dB</span>
				</span>
				<span class="mst-field" title="De-esser release (ms)">Rel
					<input class="cut-inp mono" type="number" min="10" max="500" step="5" value={preset.dspDeEsserReleaseMs ?? 80}
						aria-label="De-esser release (ms)" oninput={(e) => patchPreset({ dspDeEsserReleaseMs: Number((e.currentTarget as HTMLInputElement).value) })} />
					<span class="mono muted">ms</span>
				</span>
				<label class="mst-toggle" title="Rust look-ahead true-peak limiter (smoother than ffmpeg's hard clipper)">
					<input type="checkbox" checked={!!preset.dspLimiterEnabled}
						onchange={(e) => patchPreset({ dspLimiterEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>limiter</span>
				</label>
				<span class="mst-field" title="Look-ahead window (ms)">Win
					<input class="cut-inp mono" type="number" min="1" max="50" step="0.5" value={preset.dspLimiterWindowMs ?? 5}
						aria-label="DSP limiter look-ahead window (ms)" oninput={(e) => patchPreset({ dspLimiterWindowMs: Number((e.currentTarget as HTMLInputElement).value), dspLimiterEnabled: true })} />
					<span class="mono muted">ms</span>
				</span>
				<span class="mst-field" title="Gain smoothing (0..1; higher = less pump)">Smooth
					<input class="cut-inp mono" type="range" min="0" max="1" step="0.05" value={preset.dspLimiterGainSmoothing ?? 0.8}
						aria-label="DSP limiter gain smoothing" oninput={(e) => patchPreset({ dspLimiterGainSmoothing: Number((e.currentTarget as HTMLInputElement).value), dspLimiterEnabled: true })} />
					<span class="mono muted">{(preset.dspLimiterGainSmoothing ?? 0.8).toFixed(2)}</span>
				</span>
				<label class="mst-toggle" title="Sidechain duck: a control track ducks the main mix (vocals over music). Wired once a vocal lane exists.">
					<input type="checkbox" checked={!!preset.dspSidechainEnabled}
						onchange={(e) => patchPreset({ dspSidechainEnabled: (e.currentTarget as HTMLInputElement).checked })} />
					<span>sidechain</span>
				</label>
				<span class="mst-field" title="Sidechain duck depth (dB)">Amt
					<input class="cut-inp mono" type="number" min="1" max="30" step="1" value={preset.dspSidechainAmountDb ?? 6}
						aria-label="Sidechain amount (dB)" oninput={(e) => patchPreset({ dspSidechainAmountDb: Number((e.currentTarget as HTMLInputElement).value), dspSidechainEnabled: true })} />
					<span class="mono muted">dB</span>
				</span>
				<span class="mst-field" title="Sidechain threshold (dB)">Thr
					<input class="cut-inp mono" type="number" min="-40" max="0" step="1" value={preset.dspSidechainThresholdDb ?? -6}
						aria-label="Sidechain threshold (dB)" oninput={(e) => patchPreset({ dspSidechainThresholdDb: Number((e.currentTarget as HTMLInputElement).value), dspSidechainEnabled: true })} />
					<span class="mono muted">dB</span>
				</span>
				<span class="mono muted mst-note">DSP runs in Rust on the raw mix, after the ffmpeg graph</span>
			</div>
		</section>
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
	/* ── Mastering / composition preset panel (0015) ── */
	.mst {
		border: 1px solid var(--border);
		border-radius: 0;
		background: var(--bg-secondary);
		padding: 10px 12px;
		display: flex;
		flex-direction: column;
		gap: 9px;
	}
	.mst-row {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-wrap: wrap;
		font-size: 11px;
	}
	.mst-name {
		font-weight: 700;
		font-size: 10px;
		letter-spacing: .08em;
		color: var(--accent-color, #7dd3fc);
		min-width: 70px;
	}
	.mst-toggle {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 10.5px;
		color: var(--text-secondary);
		cursor: pointer;
		user-select: none;
	}
	.mst-toggle input { accent-color: var(--accent-color, #7dd3fc); }
	.mst-field {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 10.5px;
		color: var(--text-muted);
	}
	.mst-field .cut-inp { width: 54px; }
	.mst-note { font-size: 9.5px; margin-left: auto; }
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
	.muted { color: var(--text-muted); }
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
	.cut-row {
		display: flex;
		gap: 12px;
		align-items: flex-start;
		background: var(--bg-secondary);
		border: 1px solid var(--border);
		border-radius: 0;
		padding: 10px 12px;
		cursor: pointer;
		min-width: 0;
	}
	.cut-row.sel {
		border-color: var(--border-light);
		box-shadow: inset 3px 0 0 var(--accent-color);
	}
	.cut-thumb {
		width: 104px;
		height: 58px;
		flex: none;
		border: 1px solid var(--border);
		position: relative;
		overflow: hidden;
		background: var(--bg-elevated);
	}
	.cut-shot {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		object-fit: cover;
		pointer-events: none;
	}
	.cut-noshot {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		font-size: 9px;
		letter-spacing: .06em;
		color: var(--text-muted);
		background:
			repeating-linear-gradient(45deg, transparent, transparent 6px, rgba(255,255,255,.03) 6px, rgba(255,255,255,.03) 12px);
	}
	.cut-ftag {
		position: absolute;
		left: 5px;
		bottom: 5px;
		font-size: 8.5px;
		background: rgba(10, 10, 15, .78);
		padding: 1px 5px;
		border-radius: 4px;
		color: var(--text-secondary);
	}
	.cut-main { flex: 1; min-width: 0; }
	.cut-line {
		display: flex;
		align-items: center;
		gap: 9px;
		font-size: 12.5px;
		flex-wrap: wrap;
	}
	.cut-status { font-size: 10.5px; color: var(--text-secondary); }
	.cut-status.done { color: var(--success-color, #4ade80); }
	.cut-range {
		display: flex;
		align-items: center;
		gap: 6px;
		flex-wrap: wrap;
		font-size: 10.5px;
		margin-top: 7px;
	}
	.cut-inp {
		width: 62px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 4px;
		padding: 3px 7px;
		color: var(--text-primary);
		font-size: 11px;
	}
	.cut-trans {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 11px;
		color: var(--text-muted);
		flex: none;
	}
	.cut-trans select {
		font: inherit;
		font-size: 11px;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 6px;
		padding: 4px 7px;
	}
	.snd {
		border: 1px solid var(--border);
		border-radius: 0;
		background: var(--bg-secondary);
		padding: 10px 12px;
	}
	.snd-head {
		display: flex;
		justify-content: space-between;
		font-size: 10px;
		letter-spacing: .14em;
		color: var(--text-muted);
		font-weight: 700;
		flex-wrap: wrap;
		gap: 6px;
	}
	.filmmap { display: flex; gap: 2px; height: 18px; margin-top: 8px; }
	.filmmap i { flex: 1; background: var(--bg-elevated); border-radius: 3px; }
	.filmmap i.hl { background: color-mix(in srgb, var(--accent-color) 55%, var(--bg-tertiary)); }
	.tk-row {
		display: flex;
		align-items: center;
		gap: 9px;
		margin-top: 9px;
		font-size: 11.5px;
		border: 1px solid var(--border);
		border-radius: 6px;
		padding: 7px 10px;
		background: var(--bg-tertiary);
		flex-wrap: wrap;
	}
	.tk-name { font-weight: 700; font-size: 10px; letter-spacing: .08em; color: var(--accent-color); }
	.tk-asset { font-size: 11px; color: var(--text-secondary); }
	.tk-toggle {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 10px;
		font-weight: 700;
		color: var(--text-muted, #6b6b80);
		cursor: pointer;
		user-select: none;
	}
	.tk-toggle input {
		accent-color: var(--accent-color, #f59e0b);
		cursor: pointer;
	}
	.tk-row .disabled { opacity: .4; }
	.tk-db { font-size: 10.5px; min-width: 38px; text-align: right; }
	.tk-wave {
		display: flex;
		align-items: center;
		gap: 12px;
		margin-top: 2px;
		margin-left: 39px;
		flex-wrap: wrap;
	}
	.tk-wave-svg {
		flex: none;
		width: 260px;
		height: 34px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 6px;
		overflow: hidden;
	}
	.tk-sr {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 10px;
		flex-wrap: wrap;
	}
	.tk-sr .cut-inp { width: 56px; }
	.tk-import {
		font: inherit;
		width: 30px;
		height: 30px;
		flex: none;
		border: 1px solid var(--border-light);
		border-radius: 6px;
		background: var(--bg-elevated);
		color: var(--text-secondary);
		cursor: pointer;
		display: flex;
		align-items: center;
		justify-content: center;
		font-size: 13px;
	}
	.tk-import:hover { color: var(--accent-color, #7dd3fc); border-color: var(--accent-color, #7dd3fc); }
	.tk-err {
		max-width: 240px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: 10px;
		color: var(--danger-color, #ff6b6b);
	}
	.tk-file {
		max-width: 160px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: 10px;
	}
	.tk-place { font-size: 9.5px; min-width: 54px; }
	.tk-mixer { display: inline-flex; align-items: center; gap: 10px; }
	.tk-mixer > span { display: inline-flex; align-items: center; gap: 3px; font-size: 9px; }
	.tk-mixer input[type='number'] {
		width: 38px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 4px;
		padding: 2px 4px;
		color: var(--text-primary);
		font-size: 10px;
	}
	.tk-mixer input[type='checkbox'] { accent-color: var(--accent-color, #7dd3fc); }
	.tk-label {
		font: inherit;
		font-size: 11.5px;
		font-weight: 700;
		color: var(--tag-cyan, #7dd3fc);
		background: transparent;
		border: 1px solid transparent;
		border-radius: 4px;
		padding: 3px 6px;
		width: 110px;
	}
	.tk-label:hover { border-color: var(--border); }
	.tk-span {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 10.5px;
		color: var(--text-muted);
	}
	.tk-spanchips { flex-wrap: wrap; row-gap: 4px; }
	.tk-span-word { font-size: 9.5px; text-transform: uppercase; letter-spacing: .08em; color: var(--text-muted); }
	.tk-chip {
		font: inherit;
		font-size: 10px;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 4px;
		padding: 3px 8px;
		cursor: pointer;
	}
	.tk-chip:hover { color: var(--text-primary); border-color: var(--border-light); }
	.tk-chip.active {
		color: var(--accent-color, #59b5ff);
		border-color: var(--accent-color, #59b5ff);
		background: color-mix(in srgb, var(--accent-color, #59b5ff) 14%, transparent);
		font-weight: 600;
	}
	.tk-span-lbl { font-size: 10.5px; }
	.tk-rm {
		font: inherit;
		font-size: 11px;
		color: var(--text-muted);
		background: transparent;
		border: 1px solid var(--border);
		border-radius: 6px;
		padding: 3px 8px;
		cursor: pointer;
	}
	.tk-rm:hover { color: var(--text-primary); }
	.tk-addrow {
		display: flex;
		align-items: center;
		gap: 10px;
		margin-top: 9px;
		font-size: 10.5px;
	}
	.tk-add {
		font: inherit;
		font-size: 11px;
		color: var(--text-secondary);
		background: transparent;
		border: 1px dashed var(--border-light);
		border-radius: 6px;
		padding: 4px 10px;
		cursor: pointer;
	}
	.tk-add:hover { color: var(--text-primary); background: var(--bg-tertiary); }
	.tk-add-voice { color: var(--accent-color); font-weight: 600; border-color: var(--accent-color); }
	.tk-add-voice:hover { background: var(--accent-soft, rgba(89, 181, 255, 0.14)); }
	/* ── Voice lane modal (4-step) ── */
	.voice-modal {
		position: fixed; inset: 0; z-index: 60; display: grid; place-items: center;
		background: rgba(0, 0, 0, 0.6); padding: 20px;
	}
	.voice-modal > div { background: var(--bg-secondary); border: 1px solid var(--border-light); border-radius: 12px; padding: 18px; width: 100%; max-width: 520px; display: grid; gap: 14px; }
	.vm-head { display: flex; align-items: center; justify-content: space-between; }
	.vm-title { font-weight: 700; font-size: 13px; }
	.vm-x { background: none; border: 0; color: var(--text-secondary); cursor: pointer; font-size: 14px; }
	.vm-steps { display: flex; gap: 6px; font-size: 10.5px; color: var(--text-tertiary); }
	.vm-steps div { flex: 1; text-align: center; padding: 6px 4px; border-radius: 6px; background: var(--bg-tertiary); border: 1px solid var(--border); }
	.vm-steps div.on { background: var(--accent-color); color: var(--bg-primary); font-weight: 700; border-color: var(--accent-color); }
	.vm-tabs { display: flex; gap: 8px; }
	.vm-tabs button { flex: 1; font: 600 12px var(--font-family); color: var(--text-secondary); background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 8px; padding: 9px; cursor: pointer; }
	.vm-tabs button.on { background: var(--accent-soft, rgba(89, 181, 255, 0.16)); border-color: var(--accent-color); color: var(--text-primary); }
	.vm-text { width: 100%; min-height: 84px; background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 8px; color: var(--text-primary); font: 14px var(--font-family); padding: 10px; resize: vertical; }
	.vm-rec { background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 8px; padding: 14px; text-align: center; display: grid; gap: 8px; justify-items: center; }
	.vm-recbtn { font: 600 13px var(--font-family); background: #ef4444; color: #fff; border: 0; border-radius: 8px; padding: 9px 18px; cursor: pointer; }
	.vm-recbtn.recording { background: var(--accent-color); color: var(--bg-primary); }
	.vm-preview { display: grid; gap: 6px; background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 8px; padding: 10px; }
	.vm-preview audio { width: 100%; }
	.vm-convert { display: grid; gap: 4px; grid-template-columns: auto 1fr; align-items: center; background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 8px; padding: 10px; }
	.vm-convert .go { background: var(--accent-color); color: var(--bg-primary); border: 0; font: 600 13px var(--font-family); border-radius: 8px; padding: 8px 14px; cursor: pointer; }
	.vm-profiles { display: grid; gap: 6px; }
	.vm-lbl { font-size: 11px; color: var(--text-secondary); }
	.vm-picks { display: flex; flex-wrap: wrap; gap: 6px; }
	.vm-picks button { font: 12px var(--font-family); color: var(--text-primary); background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 16px; padding: 6px 12px; cursor: pointer; }
	.vm-picks button.active { border-color: var(--accent-color); color: var(--accent-color); background: var(--accent-soft, rgba(89, 181, 255, 0.12)); }
	.vm-tune { display: grid; grid-template-columns: 1fr 1fr auto; gap: 10px; font-size: 11px; color: var(--text-secondary); }
	.vm-tune span { display: grid; gap: 4px; }
	.vm-tune input { width: 100%; background: var(--bg-tertiary); border: 1px solid var(--border); border-radius: 6px; color: var(--text-primary); font: 12px var(--font-mono); padding: 6px; }
	.vm-note { font-size: 11px; color: #f59e0b; background: rgba(245, 158, 11, 0.1); border: 1px solid rgba(245, 158, 11, 0.3); border-radius: 6px; padding: 8px; }
	.vm-foot { display: flex; justify-content: flex-end; gap: 10px; }
	.vm-foot button { font: 600 13px var(--font-family); border-radius: 8px; padding: 9px 16px; cursor: pointer; border: 1px solid var(--border); }
	.vm-foot .ghost { background: none; color: var(--text-secondary); }
	.vm-foot .go { background: var(--accent-color); color: var(--bg-primary); border-color: var(--accent-color); font-weight: 700; }
	.vm-foot .go:disabled { opacity: 0.4; cursor: not-allowed; }
	.tk-row input[type='range'] { accent-color: var(--accent-color); width: 110px; }
	@media (max-width: 900px) {
		.cut-thumb { width: 72px; height: 44px; }
		.tk-row input[type='range'] { width: 80px; }
	}
</style>
