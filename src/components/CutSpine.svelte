<script lang="ts">
	// Cut spine (slice C5): the per-pipe source-range + transition list.
	// Presentational: reads rows/fps/ranges through props, reports edits back.
	// The media thumbs are resolved by the parent (mediaOf) and passed in, since
	// the media:// url cache lives on the parent session.
	// D1 — interaction rework: the range number inputs are gone. Each pipe is
	// a strip with two draggable edge grips (the pipe-timeline grip mechanic);
	// numbers show only as live readouts. Transitions are tri-state chips
	// (click cycles the kind match_cut → hard → crossfade).
	import type { PipeRow, FinalCutTransition } from '$types';
	import type { CutRow } from '$lib/cutStore';
	import { CROSSFADE_F } from '$lib/cutStore';
	import { APP_CONSTANTS } from '$constants';
	// Edge-grip aria labels come from the shared strings layer (localizable).
	const S = APP_CONSTANTS.strings;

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

	// ── Direct manipulation: drag a strip edge grip. The parent clamps through
	//    nextRange (in ≤ out−1, 0 ≤ out ≤ len), so the grip can never produce
	//    an empty range. Snap = whole frame; keyboard nudges ±8f, Shift ±1f.
	function stripDown(e: PointerEvent, p: PipeRow, edge: 'in' | 'out') {
		e.stopPropagation();
		e.preventDefault();
		const el = e.currentTarget as HTMLElement;
		const strip = el.parentElement as HTMLElement;
		if (!strip) return;
		const rect = strip.getBoundingClientRect();
		if (rect.width <= 0) return;
		const len = p.lengthFrames;
		const move = (ev: PointerEvent) => {
			const raw = Math.max(0, Math.min(len, Math.round(((ev.clientX - rect.left) / rect.width) * len)));
			onSetRange(p.id, len, edge, raw);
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
	function gripKey(e: KeyboardEvent, p: PipeRow, edge: 'in' | 'out') {
		const s = e.shiftKey ? 1 : 8;
		let d = 0;
		if (e.key === 'ArrowRight' || e.key === 'ArrowUp') d = s;
		else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') d = -s;
		else return;
		e.preventDefault();
		e.stopPropagation();
		const rg = rangeOf(p);
		const raw = edge === 'in' ? rg.in + d : rg.out + d;
		onSetRange(p.id, p.lengthFrames, edge, raw);
	}

	// ── Transition kind chips (click = set; the kind cycles match_cut →
	//    hard → crossfade → match_cut on repeat). The xfade overlap width,
	//    when the junction is a crossfade, is its own fader.
	const KINDS: FinalCutTransition['kind'][] = ['match_cut', 'hard', 'crossfade'];
	const KIND_LBL: Record<FinalCutTransition['kind'], string> = {
		match_cut: 'match',
		hard: 'hard',
		crossfade: `xfade −${CROSSFADE_F}f`,
	};
	function cycleKind(k: FinalCutTransition['kind']): FinalCutTransition['kind'] {
		const i = KINDS.indexOf(k);
		return KINDS[(i + 1) % KINDS.length];
	}
</script>

{#if rows.length === 0}
	<p class="cut-empty">No pipes in this session yet.</p>
{:else}
	{#each rows as r, i (r.pipe.id)}
		{@const rg = rangeOf(r.pipe)}
		{@const len = r.pipe.lengthFrames}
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
				<!-- D1: the source-range strip. Drag either edge grip; the
				     readout below is live — no number entry on this surface. -->
				<div class="cut-strip" role="group" aria-label={`Range ${r.pipe.name} (in ${rg.in}f, out ${rg.out}f)`}>
					<i class="cut-strip-ticks" aria-hidden="true"></i>
					<div class="cut-strip-fill" style="left:{rg.in / len * 100}%; width:{(rg.out - rg.in) / len * 100}%"></div>
					<button
						class="cut-grip"
						role="slider"
						tabindex="0"
						aria-label={S.spineInEdge + ' — ' + r.pipe.name}
						aria-valuemin={0}
						aria-valuemax={len}
						aria-valuenow={rg.in}
						aria-valuetext={rg.in + 'f'}
						style="left:calc({rg.in / len * 100}% - 6px)"
						onpointerdown={(e) => stripDown(e, r.pipe, 'in')}
						onkeydown={(e) => gripKey(e, r.pipe, 'in')}
					></button>
					<button
						class="cut-grip"
						role="slider"
						tabindex="0"
						aria-label={S.spineOutEdge + ' — ' + r.pipe.name}
						aria-valuemin={0}
						aria-valuemax={len}
						aria-valuenow={rg.out}
						aria-valuetext={rg.out + 'f'}
						style="left:calc({rg.out / len * 100}% - 6px)"
						onpointerdown={(e) => stripDown(e, r.pipe, 'out')}
						onkeydown={(e) => gripKey(e, r.pipe, 'out')}
					></button>
				</div>
				<div class="cut-readout mono muted">
					{rg.in}f – {rg.out}f / {len}f · {((rg.out - rg.in) / fps).toFixed(2)}s
				</div>
			</div>
			{#if i < rows.length - 1}
				<div class="cut-trans">
					<span class="cut-trans-k mono muted" title="Transition into the next pipe; crossfade feeds the S3 xfade graph">→</span>
					<div class="cut-chips" role="group" aria-label="Transition into the next pipe">
						{#each KINDS as k (k)}
							<button
								class="cut-chip"
								class:active={transOf(r.pipe.id).kind === k}
								title={`Transition ${KIND_LBL[k]}`}
								onclick={(e) => { e.stopPropagation(); onSetTrans(r.pipe.id, k); }}
							>{KIND_LBL[k]}</button>
						{/each}
					</div>
				</div>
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
	/* ── D1: the source-range strip + edge grips ── */
	.cut-strip {
		position: relative;
		height: 24px;
		margin-top: 8px;
		background: var(--bg-elevated);
		border: 1px solid var(--border);
		border-radius: 5px;
		user-select: none;
		overflow: visible;
	}
	/* The ruler: a light 10%-interval tick band under the fill — the same
	   spatial reference a DAW timeline gives its trim handles. */
	.cut-strip-ticks {
		position: absolute;
		inset: 0;
		background:
			repeating-linear-gradient(
				90deg,
				transparent 0 calc(10% - 1px),
				var(--border) calc(10% - 1px) 10%
			);
		opacity: .5;
		pointer-events: none;
	}
	.cut-strip-fill {
		position: absolute;
		top: 3px;
		bottom: 3px;
		border-radius: 3px;
		background: color-mix(in srgb, var(--accent-color, #59b5ff) 18%, transparent);
		border-left: 2px solid var(--accent-color, #59b5ff);
		border-right: 2px solid var(--accent-color, #59b5ff);
		pointer-events: none;
	}
	.cut-grip {
		position: absolute;
		top: -3px;
		width: 12px;
		height: 30px;
		padding: 0;
		background: var(--bg-tertiary);
		border: 1px solid var(--border-light);
		border-radius: 4px;
		cursor: ew-resize;
		opacity: .6;
		transition: opacity .12s ease;
	}
	.cut-grip::after {
		content: '';
		position: absolute;
		left: 5px;
		top: 7px;
		bottom: 7px;
		width: 2px;
		background: var(--accent-color, #59b5ff);
		opacity: .7;
		border-radius: 1px;
	}
	.cut-grip:hover,
	.cut-grip:focus-visible,
	.cut-grip:active { opacity: 1; border-color: var(--accent-color, #59b5ff); }
	.cut-readout {
		display: block;
		font-size: 10px;
		margin-top: 4px;
	}
	/* ── D1: transition chips + xfade width ── */
	.cut-trans {
		display: flex;
		flex-direction: column;
		align-items: flex-end;
		gap: 6px;
		flex: none;
		user-select: none;
	}
	.cut-trans-k {
		font-size: 11px;
	}
	.cut-chips {
		display: flex;
		gap: 4px;
		flex-wrap: wrap;
		justify-content: flex-end;
	}
	.cut-chip {
		font: inherit;
		font-size: 10px;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 10px;
		padding: 2px 9px;
		cursor: pointer;
	}
	.cut-chip:hover { color: var(--text-primary); border-color: var(--border-light); }
	.cut-chip.active {
		color: var(--accent-color, #59b5ff);
		border-color: var(--accent-color, #59b5ff);
		background: var(--accent-soft, rgba(89, 181, 255, 0.14));
		font-weight: 700;
	}
	@media (max-width: 900px) {
		.cut-thumb { width: 72px; height: 44px; }
		.cut-trans { flex-direction: row; align-items: center; }
	}
</style>
