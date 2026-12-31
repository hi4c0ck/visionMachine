<script lang="ts">
	// Voice-lane modal slice (S3: "enter / record / listen / tune" +
	// the RVC-convert hook, slice C4 of the voice work). Slice C3 of the
	// CutPanel decompose: all voice state (tab, text, profile bank, speed/pitch,
	// recording, notes, recording asset/track ids, preview) moves here; the
	// parent keeps only the single open/close boolean and receives finished
	// FinalCutTrack objects back. No visual change: markup + scoped CSS are
	// verbatim, and the modal still renders only after the voice bank resolves
	// (modalReady) — the old openVoiceModal showed it only after the fetch.
	import type { FinalCutTrack, SessionData } from '$types';
	import { APP_CONSTANTS } from '$constants';
	import { invoke } from '@tauri-apps/api/core';
	import { toMediaUrl } from '$lib/mediaUrl';
	import CutFader from './CutFader.svelte';
	// UI copy for this modal lives in the shared strings layer (localizable);
	// the component itself carries no language literals.
	const S = APP_CONSTANTS.strings;

	let {
		session,
		open,
		onOpenChange,
		totalFrames,
		onAddTrack,
		onRepointTrack,
		editTrack = null,
		onEditTrack = () => {},
		draft = null,
		onDraft = () => {},
	} = $props<{
		session: SessionData | null;
		open: boolean;
		onOpenChange: (open: boolean) => void;
		/// Master timeline length (frames) — the default placement span for a new lane.
		totalFrames: number;
		/// A finished voice/recorded track: the parent appends it to its tracks + commits.
		onAddTrack: (track: FinalCutTrack) => void;
		/// RVC route: re-point the recorded lane's assetPath at the converted wav.
		onRepointTrack: (id: string, assetPath: string) => void;
		/// EDIT mode: the lane this modal edits in place (the ✎ on a voice lane in
		/// the sound section). Absent/null = "add a new lane" mode.
		editTrack?: FinalCutTrack | null;
		/// EDIT mode: apply a patch to the existing lane (the parent does
		/// patchTrack + commit; no new lane is ever created).
		onEditTrack?: (id: string, patch: Partial<FinalCutTrack>) => void;
		/// NEW-LANE draft (mode + text + tuning) persisted by the parent across
		/// modal open/close, so closing the modal never wipes the typed text or
		/// the active tab (text → TTS vs record).
		draft?: { mode: 'text' | 'rec'; text: string; profile: string; speed: number; pitch: number } | null;
		/// NEW-LANE: called on close with the current values so the parent can
		/// keep them for the next open. Edit mode never writes the draft.
		onDraft?: (d: { mode: 'text' | 'rec'; text: string; profile: string; speed: number; pitch: number }) => void;
	}>();

	// ── Voice lane (source:'voice'): the "enter / record / listen / tune" flow.
	//    A voice track is a FinalCutTrack with source:'voice' + a voice payload.
	//    Its assetPath is the synthesized/recorded wav under <session>/voice/.
	let modalReady = $state(false);
	// A long-running engine call is in flight (TTS synthesize / convert): the
	// progress bar + disabled actions keep the owner from re-clicking into the
	// same 120 s window.
	let busy = $state(false);
	let voiceModalTab = $state<'text' | 'rec'>('text');
	let voiceText = $state('');
	let voiceProfile = $state('rasskazhatel-ru');
	let voiceSpeed = $state(1.0);
	let voicePitch = $state(0);
	let recording = $state(false);
	let voiceProfiles = $state<{ id: string; name: string }[]>([]);
	// The live voice engine (probe_voice_stand on open): '' = no stand (the
	// silent placeholder), '[backend:sine]' = the dev tone/preset stand,
	// '[backend:cmd/…]' = a real tool. The UI's honest captions key off this —
	// the sine stand reports "real audio" by its own contract, but a tone is
	// NOT speech, so the modal must not claim "real dubbing" for it.
	let engineLine = $state('');
	const engineTag = $derived(engineLine ? engineLine.slice(engineLine.indexOf('[')) : '');

	// Open handler (the old openVoiceModal body): load the voice bank (base
	// profiles + session-trained, cached per open) then show the modal, exactly
	// like the old code did — it only set voiceModalOpen=true after the fetch.
	$effect(() => {
		if (!open) {
			modalReady = false;
			return;
		}
		void (async () => {
			const sid = session?.id;
			if (sid && voiceProfiles.length === 0) {
				try {
					const res = await invoke<{ profiles: { id: string; name: string }[] }>('list_voice_profiles', { sessionId: sid });
					voiceProfiles = res?.profiles ?? [];
				} catch {
					voiceProfiles = [];
				}
			}
			// Which engine is live right now (the stand's --version line, or
			// '' when no block is registered). A pure read; the whole honest
			// caption scheme in the modal hangs off this one string.
			lastMode = editTrack ? 'edit' : 'new';
			try {
				const st = await invoke<{ source: string; versionLine: string }>('probe_voice_stand');
				engineLine = st.source && st.source !== 'none' ? st.versionLine : '';
			} catch {
				engineLine = '';
			}
			// NEW-LANE: pre-fill from the persisted draft (blank slate when
			// there is none). The text now persists with the session slice, so it
			// survives an app restart. Tab rule: typed text always wins -> open
			// on "text → TTS" (never hide the owner's unsaved text behind the
			// record tab); with no text, restore the tab they last sat on.
			voiceText = draft?.text ?? '';
			voiceProfile = draft?.profile || voiceProfiles[0]?.id || 'rasskazhatel-ru';
			voiceSpeed = draft?.speed ?? 1.0;
			voicePitch = draft?.pitch ?? 0;
			voiceModalTab = draft?.text?.trim() ? 'text' : (draft?.mode ?? 'text');
			recording = false;
			stopRecTimer();
			stopLevelMeter();
			recSeconds = 0;
			recAssetPath = '';
			recTrackId = '';
			recPreviewUrl = '';
			ttsAssetPath = '';
			ttsPreviewUrl = '';
			ttsRealAudio = false;
			ttsConverted = false;
			engineLine = '';
			voiceNote = '';
			// EDIT mode: pre-fill from the lane being edited so the actions
			// below (regenerate / re-record / RVC) update THAT lane in place.
			if (editTrack) {
				const et = editTrack;
				voiceText = et.voice?.text ?? '';
				voiceProfile = et.voice?.profile || voiceProfiles[0]?.id || 'rasskazhatel-ru';
				voiceSpeed = et.voice?.speed ?? 1.0;
				voicePitch = et.voice?.pitchSemitones ?? 0;
				voiceModalTab = et.voice?.mode === 'recorded' ? 'rec' : 'text';
				recAssetPath = et.voice?.mode === 'recorded' ? (et.assetPath ?? '') : '';
				ttsAssetPath = et.voice?.mode === 'recorded' ? '' : (et.assetPath ?? '');
				recTrackId = et.id; // the RVC convert acts on this same lane
			}
			modalReady = true;
		})();
	});

	let voiceNote = $state('');

	// Which mode the modal was opened in (the parent nulls editTrack the moment
	// the modal closes, so the prop can't be read reliably on close). Set in
	// the open handler; drives whether a closing snapshot is taken.
	let lastMode: 'edit' | 'new' = 'new';

	// NEW-LANE: keep the typed text + active tab (mode) + tuning across
	// close/reopen so closing the modal without "Add to timeline" never
	// wipes the draft. Called from the two close buttons; a successful commit
	// (commitTts) closes directly and skips this, so the next open starts clean.
	function requestClose() {
		if (lastMode === 'new') {
			onDraft({ mode: voiceModalTab, text: voiceText, profile: voiceProfile, speed: voiceSpeed, pitch: voicePitch });
		}
		onOpenChange(false);
	}

	// ── TTS in-modal flow (Q2): generate a clip, PREVIEW it in the modal,
	//    optionally RVC-convert it, THEN commit. The lane is not created until
	//    “Add to timeline”, so the owner hears + converts before committing.
	async function generateTtsPreview() {
		const sid = session?.id;
		if (!sid || !voiceText.trim() || busy) return;
		busy = true;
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
			ttsAssetPath = res.assetPath;
			ttsRealAudio = res.isRealAudio;
			ttsConverted = false;
			// The media protocol re-serves current on-disk bytes on every load;
			// a cache-buster keeps the <audio> element from keeping a stale clip.
			ttsPreviewUrl = ((await toMediaUrl(res.assetPath)) ?? '') + '?v=' + Date.now();
			voiceNote = res.isRealAudio ? '' : res.note;
		} catch (e) {
			voiceNote = String(e).replace(/^Error:/, '').slice(0, 400);
		} finally {
			busy = false;
		}
	}

	// RVC-convert the just-generated TTS clip (audio → audio into the profile),
	// then re-point the modal preview at the converted wav.
	async function convertTts() {
		const sid = session?.id;
		if (!sid || !ttsAssetPath || busy) return;
		busy = true;
		try {
			const res = await invoke<{ assetPath: string; isRealAudio: boolean; note: string }>(
				'generate_voice_sample',
				{
					input: {
						sessionId: sid,
						lane: {
							mode: 'text',
							text: '',
							profile: voiceProfile,
							speed: voiceSpeed,
							pitchSemitones: voicePitch,
						},
						inputAudioPath: ttsAssetPath,
					},
				},
			);
			ttsAssetPath = res.assetPath;
			ttsConverted = true;
			// Same output file as the TTS step: force the player to re-fetch.
			ttsPreviewUrl = ((await toMediaUrl(res.assetPath)) ?? ttsPreviewUrl) + '?v=' + Date.now();
			voiceNote = res.isRealAudio ? '' : res.note;
		} catch (e) {
			voiceNote = String(e).replace(/^Error:/, '').slice(0, 400);
		} finally {
			busy = false;
		}
	}

	// Commit the (optionally converted) TTS clip to the timeline — either a new
	// lane or an in-place patch of the lane being edited. Uses ttsAssetPath so
	// the owner commits what they actually listened to.
	async function commitTts() {
		const sid = session?.id;
		if (!sid || !ttsAssetPath) return;
		if (editTrack) {
			onEditTrack(editTrack.id, {
				assetPath: ttsAssetPath,
				voice: { mode: 'text', text: voiceText, profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
				label: `${S.voiceLabelPrefix} · ${voiceProfile}${ttsConverted ? ' · RVC' : ''}${ttsRealAudio ? '' : ` ${S.voiceQuiet}`}`,
			});
		} else {
			onAddTrack({
				id: `trk-${Date.now()}`,
				source: 'voice',
				label: `${S.voiceLabelPrefix} · ${voiceProfile}${ttsConverted ? ' · RVC' : ''}${ttsRealAudio ? '' : ` ${S.voiceQuiet}`}`,
				assetPath: ttsAssetPath,
				srcInSec: 0,
				srcOutSec: 0,
				placeAtFrame: 0,
				placeLenFrames: totalFrames,
				loop: false,
				fadeInSec: 0.2,
				fadeOutSec: 0.2,
				gainDb: -6,
				span: 'whole',
				spans: ['whole'],
				voice: { mode: 'text', text: voiceText, profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
			});
		}
		onOpenChange(false);
	}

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
	// Live recording feedback: elapsed seconds, driven by a 1 s interval so the
	// owner sees the capture actually running (not a dead button).
	let recSeconds = $state(0);
	let recTimer: ReturnType<typeof setInterval> | null = null;

	// TTS preview state (Q2): generate a clip in-modal, preview it, optionally
	// RVC-convert it, THEN commit to the timeline. No lane is created until
	// “Add to timeline” — the owner can listen + convert before committing.
	let ttsAssetPath = $state('');
	let ttsPreviewUrl = $state('');
	let ttsRealAudio = $state(false);
	let ttsConverted = $state(false);

	// Chunked base64. The old `btoa(String.fromCharCode(...wholeBuf))` spreads the
	// ENTIRE byte buffer into a single call-argument list: on any real recording
	// (multi-MB) that exceeds V8's argument-stack limit and the whole save throws
	// 32k-char chunks stay under the limit and are
	// safe for arbitrarily large recordings. Pure — no state.
	function bufToB64(bytes: Uint8Array): string {
		let bin = '';
		const CH = 0x8000;
		for (let i = 0; i < bytes.length; i += CH) {
			bin += String.fromCharCode.apply(null, bytes.subarray(i, i + CH) as unknown as number[]);
		}
		return btoa(bin);
	}
	function stopRecTimer() {
		if (recTimer) { clearInterval(recTimer); recTimer = null; }
	}
	const fmtRec = (s: number) =>
		`${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;

	// Live input level: an AnalyserNode on the mic track so the owner sees a
	// moving meter while recording (the old UI gave no feedback that capture
	// was actually running). Non-reactive handles; only `recLevel` is state.
	let audioCtx: AudioContext | null = null;
	let analyser: AnalyserNode | null = null;
	let levelRaf = 0;
	let recLevel = $state(0);
	function startLevelMeter(stream: MediaStream) {
		stopLevelMeter();
		const AC =
			window.AudioContext ??
			(window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
		if (!AC) return;
		audioCtx = new AC();
		const src = audioCtx.createMediaStreamSource(stream);
		analyser = audioCtx.createAnalyser();
		analyser.fftSize = 256;
		analyser.smoothingTimeConstant = 0.75;
		src.connect(analyser);
		const data = new Uint8Array(analyser.frequencyBinCount);
		const tick = () => {
			if (analyser) {
				analyser.getByteTimeDomainData(data);
				let peak = 0;
				for (let i = 0; i < data.length; i++) peak = Math.max(peak, Math.abs(data[i] - 128) / 128);
				recLevel = peak;
			}
			levelRaf = requestAnimationFrame(tick);
		};
		levelRaf = requestAnimationFrame(tick);
	}
	function stopLevelMeter() {
		if (levelRaf) cancelAnimationFrame(levelRaf);
		levelRaf = 0;
		analyser = null;
		if (audioCtx) { void audioCtx.close().catch(() => {}); audioCtx = null; }
		recLevel = 0;
	}
	async function recToggle() {
		if (recording) {
			mediaRec?.stop();
			recording = false;
			stopRecTimer();
			return;
		}
		// No capture API in this webview → say exactly that instead of a silent no-op
		// (the old catch lumped every failure into one generic “microphone
		// unavailable”, which hid both “permission denied” and “API missing”).
		if (!navigator.mediaDevices?.getUserMedia || typeof MediaRecorder === 'undefined') {
			voiceNote = 'Recording is unavailable in this build (the webview exposes no getUserMedia/MediaRecorder).';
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
				stopRecTimer();
				stopLevelMeter();
				const blob = new Blob(chunks, { type: recMime });
				const sid = session?.id;
				stream.getTracks().forEach((t) => t.stop());
				if (sid && blob.size > 0) {
					try {
						// Chunked base64 — the old `...new Uint8Array(buf)` spread
						// overflowed the argument stack on real recordings.
						const b64 = bufToB64(new Uint8Array(await blob.arrayBuffer()));
						// Rust takes ONE struct argument named `input` (SaveVoiceRecordingInput) —
						// nest the fields the same way generate_voice_sample / save_final_cut
						// do. The previous flat {sessionId, dataB64, …} call was rejected by
						// Tauri ("missing required key input"), which is why the save failed.
						const res = await invoke<{ assetPath: string; bytes: number }>(
							'save_voice_recording',
							{
								input: {
									sessionId: sid,
									dataB64: b64,
									mime: recMime,
									name: `voice-${Date.now()}`,
								},
							},
						);
						recAssetPath = res.assetPath;
						if (editTrack && recTrackId) {
							// EDIT mode: re-recording replaces THIS lane's asset in
							// place — the same lane id is patched, no duplicate row.
							onEditTrack(recTrackId, {
								assetPath: res.assetPath,
								label: `${S.voiceRecordingPrefix} · ${recMime.replace('audio/', '')} (${(res.bytes / 1024).toFixed(0)} KB)`,
								voice: { mode: 'recorded', text: '', profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
							});
						} else {
							// Add a recorded voice lane to the timeline: same placement
							// mechanic as added/voice-text tracks, so it mixes for real.
							const track: FinalCutTrack = {
								id: `trk-${Date.now()}`,
								source: 'voice',
								label: `${S.voiceRecordingPrefix} · ${recMime.replace('audio/', '')} (${(res.bytes / 1024).toFixed(0)} KB)`,
								assetPath: res.assetPath,
								srcInSec: 0,
								srcOutSec: 0,
								placeAtFrame: 0,
								placeLenFrames: totalFrames,
								loop: false,
								fadeInSec: 0.1,
								fadeOutSec: 0.1,
								gainDb: -6,
								span: 'whole',
								spans: ['whole'],
								voice: { mode: 'recorded', text: '', profile: voiceProfile, speed: voiceSpeed, pitchSemitones: voicePitch },
							};
							onAddTrack(track);
							recTrackId = track.id; // capture for the convert action
						}
						voiceNote = '';
					} catch (e) {
						voiceNote = S.voiceRecNotSaved + String(e).replace(/^Error:/, '').slice(0, 200);
					}
				}
			};
			mediaRec.start(250); // timeslice: emit chunks while recording, not only on stop
			recSeconds = 0;
			recording = true;
			recTimer = setInterval(() => (recSeconds = recSeconds + 1), 1000);
			startLevelMeter(stream);
		} catch (e) {
			stopRecTimer();
			recording = false;
			voiceNote = S.voiceMicUnavailable + String((e as Error)?.message ?? e).replace(/^Error:/, '').slice(0, 200);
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
		if (!sid || !recAssetPath || busy) return;
		busy = true;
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
				// The repointed lane is the SAME wav path (pass-through), but the
				// DSP preset in the block may have reshaped the bytes on disk, so
				// the track row's <audio> must re-fetch: cache-bust the url.
				onRepointTrack(recTrackId, res.assetPath);
			}
			recPreviewUrl = ((await toMediaUrl(res.assetPath)) ?? recPreviewUrl) + '?v=' + Date.now();
			voiceNote = res.isRealAudio ? '' : res.note;
		} catch (e) {
			voiceNote = String(e).replace(/^Error:/, '').slice(0, 400);
		} finally {
			busy = false;
		}
	}
	// Preview the just-saved recording in the modal (the "listen" step).
	let recPreviewUrl = $state('');
	$effect(() => {
		if (recAssetPath && !recPreviewUrl) {
			void toMediaUrl(recAssetPath).then((u) => (recPreviewUrl = u ?? ''));
		}
	});
</script>

{#if open && modalReady}
<div class="voice-modal" role="dialog" aria-modal="true" aria-label={S.voiceTitle}>
	<div class="vm">
		<div class="vm-head">
			<span class="vm-title">🎤 {editTrack ? S.voiceTitle + ' · ' + (editTrack.label || S.voiceTrackWord) : S.voiceTitle}</span>
			<span class="vm-sub muted">{editTrack ? S.voiceEditSub : S.voiceAddSub}</span>
			{#if engineLine}
				<span class="vm-engine" title={engineLine}>{S.voiceEngine} {engineLine.includes('cmd') ? S.voiceEngineExternal : engineLine.includes('sine') ? S.voiceEngineSine : S.voiceEngineStand}</span>
			{:else}
				<span class="vm-engine off" title={S.voiceEngineNoneTitle}>{S.voiceEngine} {S.voiceEngineNone}</span>
			{/if}
			<button class="vm-x" onclick={requestClose} aria-label={S.voiceClose}>✕</button>
		</div>

		<div class="vm-body">
			<!-- Progress: a long-running engine call (TTS / convert) is in flight.
			     An indeterminate bar + a disabled tab set keep the owner from
			     double-firing the 120 s window. -->
			{#if busy}
				<div class="vm-busy" role="status" aria-label={S.voiceBusyAria}>
					<span class="vm-busy-lbl">{S.voiceBusyLabel}</span>
					<span class="vm-bar"><i></i></span>
				</div>
			{/if}
			<div class="vm-tabs" role="tablist">
				<button role="tab" class:on={voiceModalTab === 'text'} onclick={() => (voiceModalTab = 'text')} disabled={busy}>✍ {S.voiceTabText}</button>
				<button role="tab" class:on={voiceModalTab === 'rec'} onclick={() => (voiceModalTab = 'rec')} disabled={busy}>🎙 {S.voiceTabRec}</button>
			</div>

			{#if voiceModalTab === 'text'}
			<textarea
				class="vm-text"
				placeholder={S.voiceTextPlaceholder}
				value={voiceText}
				aria-label={S.voiceTextAria}
				oninput={(e) => (voiceText = (e.currentTarget as HTMLTextAreaElement).value)}
			></textarea>
			<div class="vm-tts-actions">
				<button class="go" onclick={generateTtsPreview} disabled={!voiceText.trim() || busy}>{busy ? '…' : '▶ ' + S.voiceGenerate}</button>
				{#if ttsAssetPath}
					<button onclick={convertTts} disabled={busy}>{busy ? '…' : '⇄ ' + S.voiceConvertTo + ' “' + voiceProfile + '”'}</button>
				{/if}
			</div>
			{#if ttsPreviewUrl}
				<div class="vm-preview">
					<span class="vm-lbl">{S.voiceListenTts} {ttsConverted ? '· RVC' : ''}</span>
					<audio controls src={ttsPreviewUrl} style="width:100%"></audio>
					<span class="vm-cap" class:ok={engineLine.includes('cmd')} class:muted={!engineLine.includes('cmd')}>
						{engineLine.includes('cmd')
							? S.voiceRealAudio
							: engineLine.includes('sine')
							? S.voiceSineCaption
							: S.voiceNoneCaption}
					</span>
				</div>
			{/if}
			{/if}

			{#if voiceModalTab === 'rec'}
			<!-- 1 · record: button + live level + timer -->
			<div class="vm-rec">
				<button class="vm-recbtn" class:recording onclick={recToggle}>
					{recording ? '⏹ ' + S.voiceRecStop + ' · ' + fmtRec(recSeconds) : recAssetPath ? '⏺ ' + S.voiceRecAgain : '⏺ ' + S.voiceRec}
				</button>
				{#if recording}
					<span class="vm-level" role="status" aria-label={S.voiceRecLevelAria}>
						<i style="width:{Math.round(recLevel * 100)}%"></i>
					</span>
				{/if}
				<span class="vm-cap muted">{S.voiceMicCap} · {recMime.replace('audio/', '')}</span>
			</div>

			<!-- 2 · listen: the base use case — the player straight after the recording stops -->
			{#if recPreviewUrl}
				<div class="vm-preview">
					<span class="vm-lbl">{S.voiceListenRec}</span>
					<audio controls src={recPreviewUrl} style="width:100%"></audio>
					<span class="vm-cap ok">✓ {S.voiceRecAdded} “{S.voiceRecordingPrefix} · {recMime.replace('audio/', '')}”</span>
				</div>
			{/if}

			<!-- 3 · optional: RVC-convert into the selected profile -->
			{#if recAssetPath}
				<div class="vm-convert">
					<button onclick={convertVoice} disabled={busy}>{busy ? '…' : '⇄ ' + S.voiceConvertTo + ' “' + voiceProfile + '”'}</button>
					<span class="vm-cap muted">{S.voiceRvcCap}</span>
				</div>
			{/if}
			{/if}

			<!-- shared: profile + tuning -->
			<div class="vm-section">
				<span class="vm-lbl">{S.voiceProfileLbl}</span>
				<div class="vm-picks">
					{#each (voiceProfiles.length ? voiceProfiles : [{ id: 'rasskazhatel-ru', name: 'Rasskazhatel RU' }]) as p (p.id)}
					<button class:active={voiceProfile === p.id} onclick={() => (voiceProfile = p.id)}>{p.name}</button>
					{/each}
				</div>
			</div>

			<div class="vm-section">
				<span class="vm-lbl">{S.voiceTuningLbl}</span>
				<div class="vm-tune">
					<div class="vm-tune-row">
						<span class="vm-tune-lbl">{S.voiceSpeedLbl}</span>
						<CutFader label="" min={0.5} max={2} step={0.1}
							value={voiceSpeed} unit="×" width={140}
							onValue={(v) => (voiceSpeed = v)} />
					</div>
					<div class="vm-tune-row">
						<span class="vm-tune-lbl">{S.voicePitchLbl}</span>
						<CutFader label="" min={-12} max={12} step={1}
							value={voicePitch} unit={S.voicePitchUnit} width={140}
							onValue={(v) => (voicePitch = v)} />
					</div>
				</div>
			</div>

			{#if voiceNote}
				<div class="vm-note">{voiceNote}</div>
			{/if}
		</div>

		<div class="vm-foot">
			{#if voiceModalTab === 'text'}
				<button class="go" onclick={commitTts} disabled={!ttsAssetPath}>{ttsConverted ? S.voiceCommitTtsRvc + ' →' : S.voiceCommitTts + ' →'}</button>
			{/if}
			<button class="ghost" onclick={requestClose}>
				{recAssetPath ? S.voiceDoneRec : S.voiceCancel}
			</button>
		</div>
	</div>
</div>
{/if}

<style>
	/* ── Voice modal overlay ── */
	.voice-modal {
		position: fixed;
		inset: 0;
		z-index: 60;
		display: grid;
		place-items: center;
		background: rgba(0, 0, 0, 0.6);
		padding: 20px;
	}
	/* The card: fixed head + scrollable body + sticky foot — the buttons can
	   never run off-screen no matter how much content the tabs carry. */
	.vm {
		background: var(--bg-secondary);
		border: 1px solid var(--border-light);
		border-radius: 12px;
		width: 100%;
		max-width: 520px;
		max-height: 84vh;
		display: flex;
		flex-direction: column;
		overflow: hidden;
	}
	.vm-head {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
		flex: none;
	}
	.vm-title { font-weight: 700; font-size: 14px; }
	.vm-sub { font-size: 10.5px; letter-spacing: .04em; }
	.vm-engine {
		font: 600 9.5px var(--font-family);
		letter-spacing: .03em;
		color: var(--accent-color, #59b5ff);
		background: var(--accent-soft, rgba(89, 181, 255, 0.12));
		border: 1px solid rgba(89, 181, 255, 0.35);
		border-radius: 10px;
		padding: 2px 8px;
		max-width: 220px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.vm-engine.off { color: var(--text-muted); background: var(--bg-tertiary); border-color: var(--border); }
	.vm-x {
		margin-left: auto;
		background: none;
		border: 0;
		color: var(--text-secondary);
		cursor: pointer;
		font-size: 14px;
		padding: 4px;
		border-radius: 6px;
	}
	.vm-x:hover { color: var(--text-primary); background: var(--bg-tertiary); }
	.vm-body {
		padding: 14px 16px;
		display: grid;
		gap: 12px;
		overflow-y: auto;
		flex: 1;
		min-height: 0;
	}
	/* Indeterminate progress bar shown while an engine call (TTS / convert)
	   is in flight. A looping fill, not a % — the block's duration is unknown
	   up front and a fake percentage would read as a lie. */
	.vm-busy {
		display: grid;
		grid-template-columns: auto 1fr;
		align-items: center;
		gap: 10px;
		padding: 8px 10px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
	}
	.vm-busy-lbl {
		font: 600 11px var(--font-family);
		color: var(--accent-color, #59b5ff);
		white-space: nowrap;
	}
	.vm-bar {
		display: block;
		height: 4px;
		border-radius: 3px;
		background: var(--bg-elevated);
		overflow: hidden;
	}
	.vm-bar i {
		display: block;
		height: 100%;
		width: 40%;
		border-radius: 3px;
		background: linear-gradient(90deg, transparent, var(--accent-color, #59b5ff), transparent);
		animation: vm-busy-slide 1.1s ease-in-out infinite;
	}
	@keyframes vm-busy-slide {
		0%   { transform: translateX(-120%); }
		100% { transform: translateX(320%); }
	}
	.vm-tabs {
		display: flex;
		gap: 8px;
		flex: none;
	}
	.vm-tabs button:disabled, .vm-tts-actions button:disabled, .vm-convert button:disabled {
		opacity: .5;
		cursor: not-allowed;
	}
	.vm-tabs button {
		flex: 1;
		font: 600 12px var(--font-family);
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		padding: 9px;
		cursor: pointer;
	}
	.vm-tabs button.on {
		background: var(--accent-soft, rgba(89, 181, 255, 0.16));
		border-color: var(--accent-color);
		color: var(--text-primary);
	}
	/* ── text tab ── */
	.vm-text {
		width: 100%;
		min-height: 84px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		color: var(--text-primary);
		font: 14px var(--font-family);
		padding: 10px;
		resize: vertical;
		box-sizing: border-box;
	}
	/* TTS in-modal flow: generate/preview/convert actions above the preview player. */
	.vm-tts-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.vm-tts-actions button {
		font: 600 12px var(--font-family);
		color: var(--text-primary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border-light);
		border-radius: 8px;
		padding: 8px 12px;
		cursor: pointer;
	}
	.vm-tts-actions button:hover { border-color: var(--accent-color); color: var(--accent-color); }
	.vm-tts-actions button.go {
		background: var(--accent-color);
		color: var(--bg-primary);
		border-color: var(--accent-color);
		font-weight: 700;
	}
	.vm-tts-actions button.go:hover { opacity: .9; }
	.vm-tts-actions button:disabled { opacity: .4; cursor: not-allowed; }
	/* ── recording flow (record → listen → optional RVC) ── */
	.vm-rec {
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		padding: 14px;
		display: grid;
		gap: 8px;
		justify-items: center;
		text-align: center;
	}
	.vm-recbtn {
		font: 600 13px var(--font-family);
		background: #ef4444;
		color: #fff;
		border: 0;
		border-radius: 8px;
		padding: 9px 22px;
		cursor: pointer;
	}
	.vm-recbtn.recording { background: var(--accent-color); color: var(--bg-primary); }
	.vm-level {
		display: block;
		width: 100%;
		height: 8px;
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: 4px;
		overflow: hidden;
	}
	.vm-level i {
		display: block;
		height: 100%;
		width: 0;
		background: var(--accent-color, #59b5ff);
		opacity: .9;
		transition: width .08s linear;
	}
	.vm-preview {
		display: grid;
		gap: 6px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		padding: 10px;
	}
	.vm-preview audio { width: 100%; }
	.vm-convert {
		display: grid;
		gap: 4px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 8px;
		padding: 10px;
	}
	.vm-convert > button {
		font: 600 12px var(--font-family);
		color: var(--text-primary);
		background: transparent;
		border: 1px solid var(--border-light);
		border-radius: 8px;
		padding: 8px 12px;
		cursor: pointer;
	}
	.vm-convert > button:hover { border-color: var(--accent-color); color: var(--accent-color); }
	/* ── shared sections ── */
	.vm-section { display: grid; gap: 6px; }
	.vm-lbl { font-size: 11px; color: var(--text-secondary); font-weight: 600; }
	.vm-cap { font-size: 10px; color: var(--text-muted); display: block; }
	.vm-cap.ok { color: var(--success-color, #4ade80); font-weight: 600; }
	.vm-picks { display: flex; flex-wrap: wrap; gap: 6px; }
	.vm-picks button {
		font: 12px var(--font-family);
		color: var(--text-primary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 16px;
		padding: 6px 12px;
		cursor: pointer;
	}
	.vm-picks button.active {
		border-color: var(--accent-color);
		color: var(--accent-color);
		background: var(--accent-soft, rgba(89, 181, 255, 0.12));
	}
	/* The tune row: a clean 2-column grid — label + fader per row, no
	   off-screen overflow even at narrow modal widths. */
	.vm-tune { display: grid; grid-template-columns: 1fr; gap: 8px; }
	.vm-tune-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		font-size: 11px;
		color: var(--text-secondary);
	}
	.vm-tune-lbl { min-width: 52px; }
	.vm-note {
		font-size: 11px;
		color: #f59e0b;
		background: rgba(245, 158, 11, 0.1);
		border: 1px solid rgba(245, 158, 11, 0.3);
		border-radius: 6px;
		padding: 8px;
	}
	/* ── sticky footer: never runs off the screen ── */
	.vm-foot {
		display: flex;
		justify-content: flex-end;
		gap: 10px;
		padding: 12px 16px;
		border-top: 1px solid var(--border);
		background: var(--bg-secondary);
		flex: none;
	}
	.vm-foot button {
		font: 600 13px var(--font-family);
		border-radius: 8px;
		padding: 9px 16px;
		cursor: pointer;
		border: 1px solid var(--border);
	}
	.vm-foot .ghost { background: none; color: var(--text-secondary); }
	.vm-foot .go { background: var(--accent-color); color: var(--bg-primary); border-color: var(--accent-color); font-weight: 700; }
	.vm-foot .go:disabled { opacity: 0.4; cursor: not-allowed; }
	.muted { color: var(--text-muted); }
</style>
