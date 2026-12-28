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
	}>();

	// Pipe ids in session order — the span-label P-numbering reference. Derived
	// (re-runs on rows change), not a one-shot initial-value capture.
	const pipeIds = $derived(rows.map((r: CutRow) => r.pipe.id));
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
		<input
			type="range"
			min="-30"
			max="0"
			step="1"
			value={origGain}
			aria-label="Original track gain"
			class:disabled={!includeOrigAudio}
			oninput={(e) => onOriginalGain(Number((e.currentTarget as HTMLInputElement).value))}
		/>
		<span class="mono muted tk-db">{origGain}dB</span>
	</div>
	{#each tracks as t (t.id)}
		<div class="tk-row">
			<button
				class="tk-import" title="Pick an audio file (source for the range below)"
				onclick={() => onImportAudio(t.id)}>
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
				<span title="Fade in at the range enter (smooth scene enter)">IN
					<input type="number" min="0" step="0.1" value={t.fadeInSec ?? 0}
						aria-label="Fade in (s)" oninput={(e) =>
							onPatch(t.id, { fadeInSec: Number((e.currentTarget as HTMLInputElement).value) })}
					/>
				</span>
				<span title="Fade out at the range exit (smooth scene exit)">OUT
					<input type="number" min="0" step="0.1" value={t.fadeOutSec ?? 0}
						aria-label="Fade out (s)" oninput={(e) =>
							onPatch(t.id, { fadeOutSec: Number((e.currentTarget as HTMLInputElement).value) })}
					/>
				</span>
				<span title="Loop/tile the selected source range to fill the placement">×
					<input type="checkbox" checked={!!t.loop} aria-label="Loop source range"
						onchange={(e) => onPatch(t.id, { loop: (e.currentTarget as HTMLInputElement).checked })} />
				</span>
				<span>GAIN
					<input
						type="range" min="-30" max="0" step="1" value={t.gainDb}
						aria-label="Track gain" oninput={(e) =>
							onPatch(t.id, { gainDb: Number((e.currentTarget as HTMLInputElement).value) })}
					/>
				</span>
				<span class="tk-db">{t.gainDb}dB</span>
			</span>
			<button
				class="tk-rm"
				title="Remove track"
				onclick={() => onRemove(t.id)}>✕</button>
		</div>
		<div class="tk-wave">
			<div class="tk-wave-svg" role="img" aria-label="Audio amplitude envelope">
				{@html waveSvgFor(wave[t.id], t.srcInSec, t.srcOutSec)}
			</div>
			<span class="tk-sr mono muted" title="Select a slice of the source file; one file can back several placed ranges">
				use
				<input
					class="cut-inp mono"
					type="number" min="0" step="0.1" value={t.srcInSec ?? 0}
					aria-label="Source in (s)"
					onchange={(e) =>
						onSetSrcEdge(t.id, 'in', Number((e.currentTarget as HTMLInputElement).value))}
				/>
				s –
				<input
					class="cut-inp mono"
					type="number" min="0" step="0.1" value={t.srcOutSec ?? 0}
					placeholder="whole"
					aria-label="Source out (s, 0 = whole file)"
					onchange={(e) =>
						onSetSrcEdge(t.id, 'out', Number((e.currentTarget as HTMLInputElement).value))}
				/>
				s of {trackDuration(wave[t.id]) != null ? trackDuration(wave[t.id])!.toFixed(1) : (wave[t.id]?.duration ? wave[t.id]!.duration.toFixed(1) : '—')}s file
			</span>
		</div>
	{/each}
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
	.tk-row input[type='range'] { accent-color: var(--accent-color); width: 110px; }
	@media (max-width: 900px) {
		.tk-row input[type='range'] { width: 80px; }
	}

	/* Shared utilities this section consumes (still defined in CutPanel for
	   the remaining sections; duplicated here — Svelte scoped CSS cannot
	   cross components; a later slice may hoist them to a shared module). */
	.cut-inp {
		width: 62px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 4px;
		padding: 3px 7px;
		color: var(--text-primary);
		font-size: 11px;
	}
	.mono { font-family: var(--font-mono, monospace); }
	.muted { color: var(--text-muted); }
</style>
