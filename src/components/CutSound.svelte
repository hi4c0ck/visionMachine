<script lang="ts">
	// SOUND — ORIGINAL + ADDITIONAL TRACKS section. Slice C4 of the CutPanel
	// decompose: the presentation of the sound editor (original-audio lane,
	// added source-range tracks with waveforms + fades + spans, the add/voice
	// buttons). All STATE stays in CutPanel (tracks / wave / importErr /
	// origGain / includeOrigAudio) — this slice reads it through props and
	// reports every edit back through callbacks. The pure half (wave-SVG,
	// spans mapping, src-edge clamp, time format) is in the cutStore cube and
	// is imported here directly, so this component carries no data-model
	// logic of its own. No visual change: markup + scoped CSS verbatim.
	import type { FinalCutTrack } from '$types';
	import {
		spansOf,
		spanLabel,
		waveSvgFor,
		trackDuration,
		fmtTime,
		type CutRow,
		type WaveRec,
	} from '$lib/cutStore';
	import { toMediaUrl } from '$lib/mediaUrl';
	import CutFader from './CutFader.svelte';

	let {
		rows,
		fps,
		tracks,
		wave,
		importErr,
		includeOrigAudio,
		origGain,
		onOriginalAudio,
		onOriginalGain,
		onAddTrack,
		onImportAudio,
		onPatch,
		onRemove,
		onToggleSpan,
		onSetSrcEdge,
		onOpenVoice,
		onEditVoice = () => {},
	} = $props<{
		rows: readonly CutRow[];
		fps: number;
		tracks: readonly FinalCutTrack[];
		wave: Readonly<Record<string, WaveRec>>;
		importErr: Readonly<Record<string, string>>;
		includeOrigAudio: boolean;
		origGain: number;
		onOriginalAudio: (on: boolean) => void;
		onOriginalGain: (db: number) => void;
		onAddTrack: () => void;
		onImportAudio: (trackId: string) => void;
		onPatch: (id: string, patch: Partial<FinalCutTrack>) => void;
		onRemove: (id: string) => void;
		onToggleSpan: (id: string, val: string) => void;
		onSetSrcEdge: (id: string, edge: 'in' | 'out', raw: number) => void;
		onOpenVoice: () => void;
		/// Open the voice modal in EDIT mode for this existing voice lane.
		onEditVoice?: (track: FinalCutTrack) => void;
	}>();

	// Pipe ids in session order — the span-label P-numbering reference. Derived
	// (re-runs on rows change), not a one-shot initial-value capture.
	const pipeIds = $derived(rows.map((r: CutRow) => r.pipe.id));

	// Fade faders cap at the decoded source duration when known, else 4 s.
	function fadeCap(t: FinalCutTrack): number {
		return trackDuration(wave[t.id]) ?? 4;
	}

	// ── Q3: per-row audio preview + a voice-type badge. Before this, a TTS
	//    lane, a recorded lane, and an RVC-converted lane looked identical in
	//    the list and the only way to hear one was reopening the voice modal.
	//    One shared <audio> element; ▶ re-points its src + plays. voiceKind()
	//    gives the self-explanatory code (TTS / REC / +RVC) off the lane's
	//    source + mode + RVC marker in its label.
	let playingId = $state('');
	let audioRef: HTMLAudioElement | null = null;
	function voiceKind(t: FinalCutTrack): { code: string; hint: string } | null {
		if (t.source !== 'voice') return null;
		const rvc = /RVC|конв/i.test(t.label ?? '');
		if (t.voice?.mode === 'recorded')
			return rvc
				? { code: 'REC·RVC', hint: 'запись с микрофона + RVC-конвертация' }
				: { code: 'REC', hint: 'запись с микрофона' };
		return rvc
			? { code: 'TTS·RVC', hint: 'текст → TTS + RVC-конвертация' }
			: { code: 'TTS', hint: 'текст → TTS' };
	}
	async function playTrack(t: FinalCutTrack) {
		if (!t.assetPath) return;
		const url = await toMediaUrl(t.assetPath);
		if (!url) return;
		if (playingId === t.id) {
			audioRef?.pause();
			playingId = '';
			return;
		}
		playingId = t.id;
		if (audioRef) {
			// Cache-bust: a conversion rewrites the SAME wav path on disk, and
			// the WebView may keep the previous response; force a fresh load so
			// the owner hears what the lane actually points at now.
			audioRef.src = url + '?v=' + Date.now();
			void audioRef.play().catch(() => {});
		}
	}

	// ── D2: waveform trim grips. The decoded duration bounds the drag; the
	//    parent clamps through nextSrcEdge (in < out, 0 out = whole file), so
	//    a grip can never produce an invalid range. No number entry here —
	//    the readout below the wave is live. Whole-frame… no: whole-0.1s snap.
	function trimDown(e: PointerEvent, t: FinalCutTrack, edge: 'in' | 'out') {
		const dur = trackDuration(wave[t.id]);
		if (dur == null) return; // not decoded yet — the grips render disabled
		e.preventDefault();
		const el = e.currentTarget as HTMLElement;
		const wrap = el.closest('.tk-wave-box') as HTMLElement | null;
		if (!wrap) return;
		const rect = wrap.getBoundingClientRect();
		if (rect.width <= 0) return;
		const move = (ev: PointerEvent) => {
			const pct = Math.max(0, Math.min(1, (ev.clientX - rect.left) / rect.width));
			onSetSrcEdge(t.id, edge, Math.round(pct * dur * 10) / 10);
		};
		const up = () => {
			el.removeEventListener('pointermove', move);
			el.removeEventListener('pointerup', up);
			el.removeEventListener('pointercancel', up);
		};
		el.setPointerCapture(e.pointerId);
		el.addEventListener('pointermove', move);
		el.addEventListener('pointerup', up);
		el.addEventListener('pointercancel', up);
	}
	function trimKey(e: KeyboardEvent, t: FinalCutTrack, edge: 'in' | 'out') {
		const dur = trackDuration(wave[t.id]);
		if (dur == null) return;
		const s = e.shiftKey ? 0.1 : 0.5;
		let d = 0;
		if (e.key === 'ArrowRight' || e.key === 'ArrowUp') d = s;
		else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') d = -s;
		else return;
		e.preventDefault();
		e.stopPropagation();
		const raw = edge === 'in' ? (t.srcInSec ?? 0) + d : (t.srcOutSec ?? 0) + d;
		onSetSrcEdge(t.id, edge, raw);
	}
</script>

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
				onchange={(e) => onOriginalAudio((e.currentTarget as HTMLInputElement).checked)}
			/>
			<span>on</span>
		</label>
		<span style="flex:1"></span>
		<CutFader
			label="" min={-30} max={0} step={1}
			value={origGain} unit="dB" width={96}
			disabled={!includeOrigAudio}
			onValue={(v) => onOriginalGain(v)} />
		<span class="mono muted tk-db">{origGain}dB</span>
	</div>
	{#each tracks as t (t.id)}
		<div class="tk-row">
			<button
				class="tk-import" title="Pick an audio file (source for the range below)"
				onclick={() => onImportAudio(t.id)}>
				🎵
			</button>
			{#if t.source === 'voice'}
				<button
					class="tk-import tk-edit" title="Редактировать голосовую дорожку (текст / запись / RVC)"
					onclick={() => onEditVoice(t)}>
					✎
				</button>
				{@const vk = voiceKind(t)}
				{#if vk}
					<span class="tk-kind" class:rvc={/RVC/.test(vk.code)} title={vk.hint}>{vk.code}</span>
				{/if}
				<button
					class="tk-play" class:playing={playingId === t.id}
					title="Прослушать дорожку (общий плеер)"
					onclick={() => playTrack(t)}>
					{playingId === t.id ? '⏸' : '▶'}
				</button>
			{/if}
			<input
				class="tk-label"
				type="text"
				value={t.label}
				placeholder="track name"
				aria-label="Track name"
				onchange={(e) => {
					const v = (e.currentTarget as HTMLInputElement).value;
					onPatch(t.id, { label: v });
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
				<button class="tk-chip" class:active={spansOf(t).includes('whole')} onclick={() => onToggleSpan(t.id, 'whole')}>весь фильм</button>
				{#each rows as r, i (r.pipe.id)}
				<button class="tk-chip" class:active={spansOf(t).includes(r.pipe.id)} onclick={() => onToggleSpan(t.id, r.pipe.id)}>P{i + 1}</button>
				{/each}
			</span>
			<span class="muted tk-span-lbl">{spanLabel(spansOf(t), pipeIds)}</span>
			<span class="muted mono tk-place">@ {fmtTime(t.placeAtFrame / fps)}</span>
			<span style="flex:1"></span>
			<span class="tk-mixer mono muted">
				<span title="Fade in at the range enter (smooth scene enter)">IN</span>
				<span class="tk-mixval">{(t.fadeInSec ?? 0).toFixed(1)}s</span>
				<span title="Fade out at the range exit (smooth scene exit)">OUT</span>
				<span class="tk-mixval">{(t.fadeOutSec ?? 0).toFixed(1)}s</span>
				<span title="Loop/tile the selected source range to fill the placement">×
					<input type="checkbox" checked={!!t.loop} aria-label="Loop source range"
						onchange={(e) => onPatch(t.id, { loop: (e.currentTarget as HTMLInputElement).checked })} />
				</span>
				<span class="tk-mixval">{t.gainDb}dB</span>
			</span>
			<button
				class="tk-rm"
				title="Remove track"
				onclick={() => onRemove(t.id)}>✕</button>
		</div>
		<div class="tk-wave">
			<!-- D2: the wave box carries two trim grips (in/out of the source
				     file) overlaid on the real envelope; the readout row below is
				     live — the two number inputs are gone. -->
			<div class="tk-wave-box" role="group" aria-label={`Source range ${t.label}`}
				class:armed={trackDuration(wave[t.id]) != null}>
				<div class="tk-wave-svg" role="img" aria-label="Audio amplitude envelope">
					{@html waveSvgFor(wave[t.id], t.srcInSec, t.srcOutSec)}
				</div>
				{#if trackDuration(wave[t.id]) != null}
					{@const dur = trackDuration(wave[t.id])!}
					{@const so = (t.srcOutSec ?? 0) > 0 ? t.srcOutSec! : dur}
					<button class="wave-grip wave-grip-in" role="slider" tabindex="0"
						aria-label="Source in — {t.label}"
						aria-valuemin={0} aria-valuemax={dur}
						aria-valuenow={Math.round((t.srcInSec ?? 0) * 10) / 10}
						aria-valuetext={`${(t.srcInSec ?? 0).toFixed(1)}s`}
						style="left:{(t.srcInSec ?? 0) / dur * 100}%"
						onpointerdown={(e) => trimDown(e, t, 'in')}
						onkeydown={(e) => trimKey(e, t, 'in')}></button>
					<button class="wave-grip wave-grip-out" role="slider" tabindex="0"
						aria-label="Source out — {t.label}"
						aria-valuemin={0} aria-valuemax={dur}
						aria-valuenow={Math.round((so) * 10) / 10}
						aria-valuetext={so === dur ? 'end' : so.toFixed(1) + 's'}
						style="left:{so / dur * 100}%"
						onpointerdown={(e) => trimDown(e, t, 'out')}
						onkeydown={(e) => trimKey(e, t, 'out')}></button>
				{/if}
			</div>
			<!-- D2: live readout + fade/gain faders — every number on this row is a
			     readout or a drag handle; no text/number entry. -->
			<span class="tk-sr mono muted" title="Select a slice of the source file; one file can back several placed ranges">
				use {(t.srcInSec ?? 0).toFixed(1)}s – {(t.srcOutSec ?? 0) > 0 ? t.srcOutSec!.toFixed(1) + 's' : 'end'}
				of {trackDuration(wave[t.id]) != null ? trackDuration(wave[t.id])!.toFixed(1) : (wave[t.id]?.duration ? wave[t.id]!.duration.toFixed(1) : '—')}s file
			</span>
			<span class="tk-faders">
				<CutFader label="IN" min={0} max={fadeCap(t)} step={0.1}
					value={t.fadeInSec ?? 0} unit="s" width={64}
					onValue={(v) => onPatch(t.id, { fadeInSec: v })} />
				<CutFader label="OUT" min={0} max={fadeCap(t)} step={0.1}
					value={t.fadeOutSec ?? 0} unit="s" width={64}
					onValue={(v) => onPatch(t.id, { fadeOutSec: v })} />
				<CutFader label="GAIN" min={-30} max={0} step={1}
					value={t.gainDb} unit="dB" width={80}
					onValue={(v) => onPatch(t.id, { gainDb: v })} />
			</span>
		</div>
	{/each}
	<!-- Q3: one shared player for the per-row ▶ buttons (the list has no way
	     to hear a lane before this; re-points src + plays on demand). -->
	<audio bind:this={audioRef} style="display:none" aria-hidden="true"></audio>
	<div class="tk-addrow">
		<button class="tk-add" onclick={onAddTrack}>+ add source track</button>
		<button class="tk-add tk-add-voice" onclick={onOpenVoice} title="Добавить голосовую дорожку (текст → TTS или запись с микрофона)">＋ Голос</button>
		<span class="muted">an added track places a SELECTED range of an audio file onto the master — one file can back many rows. Waveform + fades render with the S3/S4 mix graph.</span>
	</div>
</section>

<style>
	/* ── Sound section (carried verbatim from CutPanel; scoped here) ── */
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
	/* D2: the wave box — the svg strip + two overlaid trim grips */
	.tk-wave-box { position: relative; flex: none; }
	.wave-grip {
		position: absolute;
		top: -4px;
		width: 12px;
		height: 42px;
		margin-left: -6px;
		padding: 0;
		background: var(--bg-secondary);
		border: 1px solid var(--border-light);
		border-radius: 4px;
		cursor: ew-resize;
		z-index: 2;
		opacity: .55;
		transition: opacity .12s ease;
	}
	.wave-grip::after {
		content: '';
		position: absolute;
		left: 5px;
		top: 8px;
		bottom: 8px;
		width: 2px;
		background: var(--accent-color, #59b5ff);
		opacity: .8;
		border-radius: 1px;
	}
	.wave-grip:hover,
	.wave-grip:focus-visible,
	.wave-grip:active { opacity: 1; border-color: var(--accent-color, #59b5ff); }
	.tk-wave-box:not(.armed) .wave-grip { display: none; }
	/* D2: fade/gain fader row */
	.tk-faders { display: inline-flex; align-items: center; gap: 12px; flex-wrap: wrap; }
	.tk-sr {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 10px;
		flex-wrap: wrap;
	}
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
	.tk-edit { color: var(--text-secondary); border-color: var(--border-light, var(--border)); }
	.tk-edit:hover { color: var(--accent-color, #7dd3fc); border-color: var(--accent-color, #7dd3fc); }
	/* Q3: the voice-lane kind badge (TTS / REC / +RVC) — which lane is which,
	   visible without opening the modal. RVC variant is accent-tinted. */
	.tk-kind {
		flex: none;
		font: 700 9px var(--font-mono, monospace);
		letter-spacing: .06em;
		color: var(--accent-color, #7dd3fc);
		background: rgba(89, 181, 255, 0.12);
		border: 1px solid rgba(89, 181, 255, 0.35);
		border-radius: 4px;
		padding: 2px 5px;
	}
	.tk-kind.rvc { color: var(--success-color, #4ade80); background: rgba(74, 222, 128, 0.12); border-color: rgba(74, 222, 128, 0.35); }
	/* Q3: the per-row play/stop button (the shared hidden <audio> does the work). */
	.tk-play {
		flex: none;
		font: 600 11px var(--font-family);
		width: 26px;
		height: 26px;
		display: flex;
		align-items: center;
		justify-content: center;
		background: var(--bg-elevated);
		border: 1px solid var(--border-light);
		border-radius: 6px;
		color: var(--text-secondary);
		cursor: pointer;
	}
	.tk-play:hover { color: var(--accent-color, #7dd3fc); border-color: var(--accent-color, #7dd3fc); }
	.tk-play.playing { color: var(--accent-color, #7dd3fc); border-color: var(--accent-color, #7dd3fc); background: rgba(89, 181, 255, 0.12); }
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
	.tk-mixval { min-width: 34px; color: var(--text-primary); font-size: 9px; }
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
	@media (max-width: 900px) {
		.tk-faders { gap: 8px; }
	}

	.mono { font-family: var(--font-mono, monospace); }
	.muted { color: var(--text-muted); }
</style>
