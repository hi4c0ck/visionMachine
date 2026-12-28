<script lang="ts">
	// Voice-lane modal slice (S3: "ввести / записать / прослушать / тунить" +
	// the RVC-convert hook, slice C4 of the voice work). Slice C3 of the
	// CutPanel decompose: all voice state (tab, text, profile bank, speed/pitch,
	// recording, notes, recording asset/track ids, preview) moves here; the
	// parent keeps only the single open/close boolean and receives finished
	// FinalCutTrack objects back. No visual change: markup + scoped CSS are
	// verbatim, and the modal still renders only after the voice bank resolves
	// (modalReady) — the old openVoiceModal showed it only after the fetch.
	import type { FinalCutTrack, SessionData } from '$types';
	import { invoke } from '@tauri-apps/api/core';
	import { toMediaUrl } from '$lib/mediaUrl';
	import CutFader from './CutFader.svelte';

	let {
		session,
		open,
		onOpenChange,
		totalFrames,
		onAddTrack,
		onRepointTrack,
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
	}>();

	// ── Voice lane (source:'voice'): the "ввести / записать / прослушать / тунить" flow.
	//    A voice track is a FinalCutTrack with source:'voice' + a voice payload.
	//    Its assetPath is the synthesized/recorded wav under <session>/voice/.
	let modalReady = $state(false);
	let voiceModalTab = $state<'text' | 'rec'>('text');
	let voiceText = $state('');
	let voiceProfile = $state('rasskazhatel-ru');
	let voiceSpeed = $state(1.0);
	let voicePitch = $state(0);
	let recording = $state(false);
	let voiceProfiles = $state<{ id: string; name: string }[]>([]);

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
			voiceText = '';
			voiceProfile = voiceProfiles[0]?.id ?? 'rasskazhatel-ru';
			voiceSpeed = 1.0;
			voicePitch = 0;
			voiceModalTab = 'text';
			recording = false;
			stopRecTimer();
			stopLevelMeter();
			recSeconds = 0;
			recAssetPath = '';
			recTrackId = '';
			recPreviewUrl = '';
			voiceNote = '';
			modalReady = true;
		})();
	});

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
			onAddTrack({
				id: `trk-${Date.now()}`,
				source: 'voice',
				label: res.isRealAudio ? `Голос · ${voiceProfile}` : `Голос · ${voiceProfile} (тихо: TTS не подключён)`,
				assetPath: res.assetPath,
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
			onOpenChange(false);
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
	// Live recording feedback: elapsed seconds, driven by a 1 s interval so the
	// owner sees the capture actually running (not a dead button).
	let recSeconds = $state(0);
	let recTimer: ReturnType<typeof setInterval> | null = null;

	// Chunked base64. The old `btoa(String.fromCharCode(...wholeBuf))` spreads the
	// ENTIRE byte buffer into a single call-argument list: on any real recording
	// (multi-MB) that exceeds V8's argument-stack limit and the whole save throws
	// (“запись не сохранилась”). 32k-char chunks stay under the limit and are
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
						const track: FinalCutTrack = {
							id: `trk-${Date.now()}`,
							source: 'voice',
							label: `Запись · ${recMime.replace('audio/', '')} (${(res.bytes / 1024).toFixed(0)} KB)`,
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
						voiceNote = '';
					} catch (e) {
						voiceNote = 'Запись не сохранилась: ' + String(e).replace(/^Error:/, '').slice(0, 120);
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
			voiceNote = 'Микрофон недоступен: ' + String((e as Error)?.message ?? e).replace(/^Error:/, '').slice(0, 120);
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
				onRepointTrack(recTrackId, res.assetPath);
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
</script>

{#if open && modalReady}
<div class="voice-modal" role="dialog" aria-modal="true" aria-label="Голос">
	<div class="vm-head">
		<span class="vm-title">🎤 Голос — 4 шага</span>
		<button class="vm-x" onclick={() => onOpenChange(false)} aria-label="Закрыть">✕</button>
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
		<button class="vm-recbtn" class:recording onclick={recToggle}>
				{recording ? '⏹ Стоп · ' + fmtRec(recSeconds) : '⏺ Записать'}
			</button>
		{#if recording}
			<span class="vm-level" role="status" aria-label="Запись идёт — уровень с микрофона">
				<i style="width:{Math.round(recLevel * 100)}%"></i>
			</span>
		{/if}
		<span class="muted">Голос с микрофона ({recMime.replace('audio/', '')}) — конвертируем в выбранный профиль.</span>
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
			<CutFader label="" min={0.5} max={2} step={0.1}
				value={voiceSpeed} unit="×" width={100}
				onValue={(v) => (voiceSpeed = v)} />
		</span>
		<span>Тон (полутона)
			<CutFader label="" min={-12} max={12} step={1}
				value={voicePitch} unit="st" width={100}
				onValue={(v) => (voicePitch = v)} />
		</span>
		<span class="muted" title="Предпрослушивание появляется, когда TTS-рантайм подключён">Прослушать — скоро (TTS)</span>
	</div>

	{#if voiceNote}
	<div class="vm-note">{voiceNote}</div>
	{/if}

	<div class="vm-foot">
		<button class="ghost" onclick={() => onOpenChange(false)}>Отмена</button>
		<button class="go" onclick={generateVoice} disabled={!voiceText.trim()}>Добавить в ленту →</button>
	</div>
</div>
{/if}

<style>
	/* ── Voice modal (carried verbatim from CutPanel; scoped here) ── */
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
	.vm-level { display: block; width: 100%; height: 8px; background: var(--bg-elevated); border: 1px solid var(--border); border-radius: 4px; overflow: hidden; }
	.vm-level i { display: block; height: 100%; background: var(--accent-color, #59b5ff); opacity: .9; transition: width .08s linear; }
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
	.vm-tune { display: grid; grid-template-columns: 1fr 1fr auto; gap: 10px; font-size: 11px; color: var(--text-secondary); align-items: center; }
	.vm-tune span { display: grid; gap: 4px; grid-auto-flow: column; align-items: center; }
	.vm-note { font-size: 11px; color: #f59e0b; background: rgba(245, 158, 11, 0.1); border: 1px solid rgba(245, 158, 11, 0.3); border-radius: 6px; padding: 8px; }
	.vm-foot { display: flex; justify-content: flex-end; gap: 10px; }
	.vm-foot button { font: 600 13px var(--font-family); border-radius: 8px; padding: 9px 16px; cursor: pointer; border: 1px solid var(--border); }
	.vm-foot .ghost { background: none; color: var(--text-secondary); }
	.vm-foot .go { background: var(--accent-color); color: var(--bg-primary); border-color: var(--accent-color); font-weight: 700; }
	.vm-foot .go:disabled { opacity: 0.4; cursor: not-allowed; }

	/* ── Voice lane modal overlay (carried verbatim from CutPanel) ── */
	.voice-modal {
		position: fixed; inset: 0; z-index: 60; display: grid; place-items: center;
		background: rgba(0, 0, 0, 0.6); padding: 20px;
	}
	.voice-modal > div { background: var(--bg-secondary); border: 1px solid var(--border-light); border-radius: 12px; padding: 18px; width: 100%; max-width: 520px; display: grid; gap: 14px; }

	/* Shared utility this section consumes (.mono removed — the modal only uses
	   .muted; the tune inputs are styled via .vm-tune input). */
	.muted { color: var(--text-muted); }
</style>
