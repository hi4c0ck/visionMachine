<script lang="ts">
	import { snapTo8 } from '$lib/frameMath';
	import type { FreeGap } from '$lib/frameMath';

	let {
		startFrame,
		endFrame,
		totalFrames,
		/** Free gaps a new zone may be placed into (before/between/after zones). */
		gaps = [],
		/** Minimum zone span to allow on creation (≈1s at session fps, 8-grid). */
		minSpan = 8,
		open = $bindable(false),
		onConfirm,
	} = $props<{
		startFrame: number;
		endFrame: number;
		totalFrames: number;
		gaps?: FreeGap[];
		minSpan?: number;
		open: boolean;
		onConfirm: (start: number, end: number) => void;
	}>();

	import '../composer-modal.css';

	let segStart = $state(0);
	let segEnd = $state(8);

	// Which gap the user is targeting; picking one re-seeds the inputs.
	let selectedGap = $state<number>(0);

	// Seed the inputs and the gap selection when the modal opens
	$effect(() => {
		if (!open) return;
		segStart = startFrame;
		segEnd = endFrame;
		selectedGap = gaps.findIndex(
			(g: FreeGap) => g.start === startFrame || (g.start <= startFrame && startFrame < g.end)
		);
		if (selectedGap < 0) selectedGap = 0;
	});

	function pickGap(i: number) {
		selectedGap = i;
		const g = gaps[i];
		if (g) {
			segStart = g.start;
			// Default end to the maximum available in the gap (fills the free
			// space); the user can shrink it via the start/end fields.
			segEnd = g.end;
		}
	}

	function confirm() {
		const start = snapTo8(segStart);
		const end = Math.min(snapTo8(segEnd), totalFrames - 1);
		if (end - start < minSpan) return;
		onConfirm(start, end);
	}

	// Live below-floor check drives the Confirm-button disabled state + hint.
	const belowMin = $derived(
		Math.min(snapTo8(segEnd), totalFrames - 1) - snapTo8(segStart) < minSpan
	);
</script>

{#if open}
	<div class="modal-overlay" onclick={() => open = false} role="presentation">
		<div class="modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') open = false; }} role="dialog" aria-modal="true" tabindex="-1">
			<div class="modal-header">
				<h3>Add Segment</h3>
			</div>
			<div class="modal-body">
				{#if gaps.length > 0}
					<div class="modal-field">
						<span id="seg-gap-label" class="modal-field-label">Place in free space</span>
						<div class="gap-picker" role="group" aria-labelledby="seg-gap-label">
							{#each gaps as g, i (i)}
								<button
									class="gap-chip"
									class:active={selectedGap === i}
									onclick={() => pickGap(i)}
									title="Frames {g.start}–{g.end}">
									<span class="gap-label">{g.label}</span>
									<span class="gap-range">{g.start}–{g.end}</span>
								</button>
							{/each}
						</div>
					</div>
				{/if}
				<div class="modal-field">
					<label id="seg-start-label" for="seg-start-input">Start Frame</label>
					<input id="seg-start-input" type="number" bind:value={segStart} step={8} min={0} max={totalFrames - 1} class="modal-input" aria-labelledby="seg-start-label" />
				</div>
				<div class="modal-field">
					<label id="seg-end-label" for="seg-end-input">End Frame</label>
					<input id="seg-end-input" type="number" bind:value={segEnd} step={8} min={0} max={totalFrames - 1} class="modal-input" aria-labelledby="seg-end-label" />
					{#if belowMin}
						<div class="seg-min-hint">Zones need at least {minSpan} frames (≈1s at session fps)</div>
					{/if}
				</div>
			</div>
			<div class="modal-footer">
				<button class="btn-cancel" onclick={() => open = false}>Cancel</button>
				<button class="btn-confirm" onclick={confirm} disabled={belowMin}>Confirm</button>
			</div>
		</div>
	</div>
{/if}

	<style>
	.gap-picker {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.seg-min-hint {
		margin-top: 4px;
		font-size: 11px;
		color: var(--text-secondary);
		opacity: 0.8;
	}
	.gap-chip {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 1px;
		padding: 6px 10px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border-color);
		border-radius: 6px;
		color: var(--text-secondary);
		font-size: 11px;
		cursor: pointer;
		transition: all 0.15s;
	}
	.gap-chip:hover {
		border-color: var(--accent-color);
		color: var(--accent-color);
	}
	.gap-chip.active {
		background: var(--accent-bg);
		border-color: var(--accent-color);
		color: var(--accent-color);
	}
	.gap-label {
		font-weight: 600;
	}
	.gap-range {
		font-size: 10px;
		opacity: 0.7;
	}
</style>
