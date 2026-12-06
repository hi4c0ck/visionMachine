<script lang="ts">
	// Cut page (final-presets R7 rev2): interactable compose list over the
	// existing compose engine. Ranges/transitions/gains/tracks are local
	// editor state; rendering/persistence lands with the audio rework (C6).
	import type { PipeRow, SessionData } from '$types';
	import ChromeIcon from './ChromeIcon.svelte';

	let {
		session,
		onCompose = undefined,
	} = $props<{
		session: SessionData | null;
		onCompose?: () => void;
	}>();

	interface CutRow {
		pipe: PipeRow;
		idx: number;
		done: boolean;
		hasVideo: boolean;
	}
	interface AddedTrack {
		id: string;
		label: string;
		span: string;
		gain: number;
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

	let selectedIdx = $state(0);
	let ranges = $state<Record<string, { in: number; out: number }>>({});
	let transitions = $state<Record<string, string>>({});
	let origGain = $state(-6);
	let addedTracks = $state<AddedTrack[]>([]);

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
	}
	const transOf = (id: string) => transitions[id] ?? 'match_cut';
	function setTrans(id: string, value: string) {
		transitions = { ...transitions, [id]: value };
	}

	const usedFrames = $derived(
		rows.map((r) => {
			const rg = rangeOf(r.pipe);
			return rg.out - rg.in;
		})
	);
	const overlapFrames = $derived(
		rows.reduce((acc: number, r, i: number) => {
			if (i === 0) return acc;
			return acc + (transOf(rows[i - 1].pipe.id) === 'crossfade' ? CROSSFADE_F : 0);
		}, 0)
	);
	const totalFramesUse = $derived(
		Math.max(0, usedFrames.reduce((a: number, b: number) => a + b, 0) - overlapFrames)
	);
	const totalSec = $derived(totalFramesUse / fps);
	const fmtTime = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, '0')}`;

	function addTrack() {
		const n = addedTracks.length + 1;
		addedTracks = [
			...addedTracks,
			{ id: `trk-${Date.now()}-${n}`, label: `Track ${n}`, span: 'whole', gain: -12 },
		];
	}
	function removeTrack(id: string) {
		addedTracks = addedTracks.filter((t) => t.id !== id);
	}
	function spanLabel(span: string): string {
		if (span === 'whole') return 'whole film';
		const idx = rows.findIndex((r) => r.pipe.id === span);
		return idx >= 0 ? `P${idx + 1} · ${rows[idx].pipe.name}` : 'whole film';
	}

	const THUMBS = [
		'linear-gradient(140deg,#3a2f3a,#5a4a52)',
		'linear-gradient(140deg,#24333a,#3a4f55)',
		'linear-gradient(140deg,#33302a,#544e42)',
	];
</script>

<div class="cut-panel">
	<div class="cut-head">
		<span class="cut-title"><ChromeIcon id="crop" size={13} /> CUT</span>
		<span class="cut-meta mono">
			{rows.length} pipes · {totalFramesUse}f · {fmtTime(totalSec)}
			{#if overlapFrames > 0}(−{overlapFrames}f xfades){/if}
		</span>
		<span style="flex:1"></span>
		{#if onCompose}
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
				<div class="cut-thumb" style="background:{THUMBS[i % THUMBS.length]}">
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
							value={transOf(r.pipe.id)}
							onclick={(e) => e.stopPropagation()}
							onchange={(e) => setTrans(r.pipe.id, e.currentTarget.value)}
							title="Transition into the next pipe (proposal — rendering arrives with the audio rework)"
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
				<span style="flex:1"></span>
				<input
					type="range"
					min="-30"
					max="0"
					step="1"
					value={origGain}
					aria-label="Original track gain"
					oninput={(e) => (origGain = Number((e.currentTarget as HTMLInputElement).value))}
				/>
				<span class="mono muted tk-db">{origGain}dB</span>
				<span class="tk-on">on</span>
			</div>
			{#each addedTracks as t (t.id)}
				<div class="tk-row">
					<input
						class="tk-label"
						type="text"
						value={t.label}
						aria-label="Track name"
						onchange={(e) => {
							const v = (e.currentTarget as HTMLInputElement).value;
							addedTracks = addedTracks.map((x) => (x.id === t.id ? { ...x, label: v } : x));
						}}
					/>
					<label class="tk-span">
						span
						<select
							value={t.span}
							onchange={(e) => {
								const v = e.currentTarget.value;
								addedTracks = addedTracks.map((x) => (x.id === t.id ? { ...x, span: v } : x));
							}}
						>
							<option value="whole">whole film</option>
							{#each rows as r, i (r.pipe.id)}
								<option value={r.pipe.id}>P{i + 1} · {r.pipe.name}</option>
							{/each}
						</select>
					</label>
					<span class="muted tk-span-lbl">{spanLabel(t.span)}</span>
					<span style="flex:1"></span>
					<input
						type="range"
						min="-30"
						max="0"
						step="1"
						value={t.gain}
						aria-label="Track gain"
						oninput={(e) => {
							const v = Number((e.currentTarget as HTMLInputElement).value);
							addedTracks = addedTracks.map((x) => (x.id === t.id ? { ...x, gain: v } : x));
						}}
					/>
					<span class="mono muted tk-db">{t.gain}dB</span>
					<button
						class="tk-rm"
						title="Remove track"
						onclick={() => removeTrack(t.id)}>✕</button>
				</div>
			{/each}
			<div class="tk-addrow">
				<button class="tk-add" onclick={addTrack}>+ add track</button>
				<span class="muted">added tracks render with the audio rework — layout is final</span>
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
	.cut-trans select,
	.tk-span select {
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
	.tk-on {
		font-size: 10px;
		font-weight: 700;
		color: var(--success-color, #4ade80);
		border: 1px solid var(--border);
		border-radius: 999px;
		padding: 2px 8px;
	}
	.tk-db { font-size: 10.5px; min-width: 38px; text-align: right; }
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
	.tk-row input[type='range'] { accent-color: var(--accent-color); width: 110px; }
	@media (max-width: 900px) {
		.cut-thumb { width: 72px; height: 44px; }
		.tk-row input[type='range'] { width: 80px; }
	}
</style>
