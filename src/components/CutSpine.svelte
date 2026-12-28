<script lang="ts">
	// Cut spine (slice C5): the per-pipe source-range + transition list.
	// Presentational: reads rows/fps/ranges through props, reports edits back.
	// The media thumbs are resolved by the parent (mediaOf) and passed in, since
	// the media:// url cache lives on the parent session.
	import type { PipeRow, FinalCutTransition } from '$types';
	import type { CutRow } from '$lib/cutStore';
	import { CROSSFADE_F } from '$lib/cutStore';
	import ChromeIcon from './ChromeIcon.svelte';

	let {
		rows,
		fps,
		selectedIdx,
		rangeOf,
		transOf,
		mediaOf,
		onSelect,
		onSetRange,
		onSetTrans,
	} = $props<{
		rows: readonly CutRow[];
		fps: number;
		selectedIdx: number;
		rangeOf: (p: PipeRow) => { in: number; out: number };
		transOf: (id: string) => FinalCutTransition;
		mediaOf: (id: string) => { kind: 'video' | 'image'; url: string } | undefined;
		onSelect: (idx: number) => void;
		onSetRange: (id: string, len: number, edge: 'in' | 'out', raw: number) => void;
		onSetTrans: (id: string, value: FinalCutTransition['kind']) => void;
	}>();
</script>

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
			onclick={() => onSelect(i)}
			onkeydown={(e) => {
				if (e.key === 'Enter' || e.key === ' ') {
					e.preventDefault();
					onSelect(i);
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
							onSetRange(r.pipe.id, r.pipe.lengthFrames, 'in', Number((e.currentTarget as HTMLInputElement).value))}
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
							onSetRange(r.pipe.id, r.pipe.lengthFrames, 'out', Number((e.currentTarget as HTMLInputElement).value))}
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
							onSetTrans(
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
{/if}

<style>
	.mono { font-family: var(--font-mono, monospace); }
	.muted { color: var(--text-muted); }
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
	@media (max-width: 900px) {
		.cut-thumb { width: 72px; height: 44px; }
	}</style>
