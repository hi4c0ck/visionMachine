<script lang="ts">
	import type { PipeRow } from '$types';
	import { frameGridForModel } from '$lib/frameMath';
	import { getSettings, setOnSettingsChange, unregisterSettingsChange } from '$lib/settings/store';
	import ChromeIcon from '../ChromeIcon.svelte';

	// Pipe header row — pure chrome. The panel owns pipe ordering/length
	// store actions; this component just renders and fires callbacks.
	let {
		pipe,
		idx,
		pipeCount,
		onMove,
		onDuplicate,
		onRemove,
		onLengthChange,
		onLengthEdit,
		fps,
		targetLabel = null,
	} = $props<{
		pipe: PipeRow;
		idx: number;
		pipeCount: number;
		onMove: (dir: -1 | 1) => void;
		onDuplicate: () => void;
		onRemove: () => void;
		/** Quick set: apply a specific frame count directly. */
		onLengthChange: (raw: number) => void;
		/** Open the length editor modal (frames ↔ seconds + trim warnings). */
		onLengthEdit: () => void;
		/** Session fps — lets the header show the equivalent duration. */
		fps?: number;
		/** 0012: the session target size label (e.g. "1920×1080 (16:9)") to
		 *  surface in the pipe header. Null/absent = hidden. */
		targetLabel?: string | null;
	}>();

	// Model-owned grid: min/step come from the catalog, default 41/8 for every
	// legacy model. The settings store is a module singleton, so subscribe to
	// its change notification instead of reading it inside a $derived.
	let currentModelId = $state(getSettings().providers.video?.model ?? '');
	$effect(() => {
		const sync = () => { currentModelId = getSettings().providers.video?.model ?? ''; };
		setOnSettingsChange(sync);
		return () => unregisterSettingsChange(sync);
	});
	const grid = $derived(frameGridForModel(currentModelId));
	const minLength = $derived(grid.min);
	const frameStep = $derived(grid.step);

	// The bare <input type=number> spinners were the old path for the pipe
	// length — nudging was too fiddly and gave no way to reason in seconds.
	// The field now displays the value; clicking it (or the edit affordance)
	// opens the length-editor modal where the user sets a concrete frame or
	// seconds value and is warned about any segments/tags that would be
	// trimmed.
	function handleLenInput(e: Event) {
		const input = e.currentTarget as HTMLInputElement;
		const raw = Number(input.value);
		if (Number.isFinite(raw) && raw >= minLength) {
			onLengthChange(raw);
		}
		// Otherwise keep the stored value (invalid/out-of-range edits don't
		// propagate; the modal is the precise path).
		input.value = String(pipe.lengthFrames);
	}

	const durationSec = $derived(fps ? pipe.lengthFrames / fps : null);

	// Status marker (final-presets R4): content self-defines its state —
	// done (green) / in work (accent) / error (danger) / draft (muted dot),
	// derived from the pipe's own fields only. No effect sync.
	const statusKind = $derived(
		pipe.lastGeneration?.status === 'done'
			? 'done'
			: pipe.lastGeneration?.status === 'error'
				? 'error'
				: pipe.keyframes.length > 0 || pipe.elements.length > 0
					? 'work'
					: 'draft'
	);
	const statusLabel = $derived(
		statusKind === 'done' ? 'done' : statusKind === 'error' ? 'error' : statusKind === 'work' ? 'in work' : 'draft'
	);
</script>

<div class="pipe-header">
	<span class="pipe-label">{pipe.name}</span>
	<span class="pipe-meta">{pipe.lengthFrames}f{durationSec !== null ? ` · ${durationSec.toFixed(2)}s` : ''}</span>
	<span class="pipe-status kind-{statusKind}" title="Pipe status"><i aria-hidden="true"></i>{statusLabel}</span>
	{#if targetLabel}
		<span class="pipe-size-chip" title="Session target size (all session videos normalize to this)">
			{targetLabel}
		</span>
	{/if}
	<span class="pipe-ops">
		<button class="btn-icon" onclick={() => onMove(-1)} disabled={idx === 0} title="Move pipe up"><ChromeIcon id="step-prev" size={14} /></button>
		<button class="btn-icon" onclick={() => onMove(1)} disabled={idx === pipeCount - 1} title="Move pipe down"><ChromeIcon id="step-next" size={14} /></button>
		<button class="btn-icon" onclick={onDuplicate} title="Duplicate pipe" aria-label="Duplicate pipe"><ChromeIcon id="copy" size={14} /></button>
		<label class="pipe-len" title={`Pipe length in frames (min ${minLength}) — click to edit`}>
			<span>len</span>
			<input type="number" min={minLength} step={frameStep} value={pipe.lengthFrames}
				onchange={handleLenInput} onfocus={() => onLengthEdit()} />
		</label>
		<button class="btn-icon" onclick={onLengthEdit} title="Edit length (frames / seconds)" aria-label="Edit length (frames / seconds)"><ChromeIcon id="edit" size={14} /></button>
		<button class="btn-icon pipe-del" onclick={onRemove} title="Remove pipe">×</button>
	</span>
</div>

<style>
	.pipe-header {
		display: flex;
		align-items: center;
		gap: 8px;
		min-height: 28px;
	}

	.pipe-label {
		font-weight: 600;
		font-size: 14px;
	}

	.pipe-meta {
		font-size: 12px;
		color: var(--text-secondary);
		margin-left: auto;
	}

	.pipe-status {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 12px;
		color: var(--text-secondary);
		white-space: nowrap;
	}

	.pipe-status i {
		width: 6px;
		height: 6px;
		border-radius: 50%;
		background: currentColor;
		flex: none;
	}

	.pipe-status.kind-done { color: var(--success-color, #4ade80); }
	.pipe-status.kind-work { color: var(--accent-color); }
	.pipe-status.kind-error { color: var(--danger-color, #f87171); }

	/* 0012: session target-size chip (W×H · ratio), shown at the pipe header
	   so the composer always surfaces the size every video normalizes to. */
	.pipe-size-chip {
		font-size: 11px;
		font-variant-numeric: tabular-nums;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 999px;
		padding: 1px 8px;
		margin-left: 8px;
		white-space: nowrap;
	}

	.pipe-ops {
		display: flex;
		align-items: center;
		gap: 4px;
		margin-left: 4px;
	}

	.btn-icon {
		background: none;
		border: none;
		color: var(--text-secondary);
		cursor: pointer;
		padding: 4px 8px;
		border-radius: 4px;
		transition: background-color 160ms ease-out, color 160ms ease-out, transform 80ms ease-out;
		display: inline-flex;
		align-items: center;
		justify-content: center;
	}

	.btn-icon:hover {
		background: var(--bg-tertiary);
		color: var(--text-primary);
	}

	.btn-icon:active {
		transform: scale(0.95);
	}

	.pipe-ops .btn-icon {
		min-width: 24px;
		height: 24px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 6px;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
	}

	.pipe-ops .btn-icon:disabled {
		opacity: 0.35;
		cursor: not-allowed;
	}

	.pipe-len {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 12px;
		color: var(--text-secondary);
	}

	.pipe-len input {
		width: 52px;
		padding: 3px 5px;
		font-size: 12px;
		border: 1px solid var(--border);
		border-radius: 5px;
		background: var(--surface-2);
		color: var(--text-primary);
	}

	.pipe-len input:focus {
		outline: none;
		border-color: var(--accent);
	}

	.pipe-del {
		color: var(--text-secondary);
	}

	.pipe-del:hover {
		color: #ef4444;
	}
	/* Narrow pipe header (final-presets rev2): wrap instead of overflowing —
	   size chip and the "len" word drop, meta loses its auto-push. */
	@media (max-width: 900px) {
		.pipe-header { flex-wrap: wrap; }
		.pipe-size-chip { display: none; }
		.pipe-len span { display: none; }
		.pipe-meta { margin-left: 0; }
		.pipe-ops { flex-wrap: wrap; }
	}

</style>
