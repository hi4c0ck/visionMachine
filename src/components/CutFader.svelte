<script lang="ts">
	// D0 — the horizontal drag fader: the cut section's shared direct-manipulation
	// value control. No number entry anywhere: grab the handle (or click the
	// track to jump), drag, the value snaps to `step`. Arrows nudge ±step on a
	// focused handle, Shift ×10. The readout always shows the current value so
	// the owner sees the number without ever typing it. `log` maps the track
	// through log10 (for Hz knobs). Pure presentation — value + onValue, like
	// the other cut slices.
	let {
		label = '',
		min = 0,
		max = 1,
		step = 1,
		value = 0,
		unit = '',
		log = false,
		width = 96,
		onValue = () => {},
		disabled = false,
	} = $props<{
		/// Short left-side caption ('Thr', 'Target'…). Empty = no caption.
		label?: string;
		min?: number;
		max?: number;
		/// Step in VALUE space the handle snaps to.
		step?: number;
		value: number;
		/// Suffix rendered after the number (' dB', ' Hz'…).
		unit?: string;
		/// Log-space mapping (only when min >= 1).
		log?: boolean;
		/// Track width in px.
		width?: number;
		onValue?: (v: number) => void;
		/// Grey out and ignore input (e.g. the original lane while its toggle is off).
		disabled?: boolean;
	}>();

	const lo = $derived(Math.max(1, min));
	function toPct(v: number): number {
		if (log) {
			const a = Math.log10(lo);
			const b = Math.log10(Math.max(lo + 1, max));
			return b > a ? (Math.log10(Math.max(lo, v)) - a) / (b - a) : 0;
		}
		return (v - min) / Math.max(1e-9, max - min);
	}
	function fromPct(p: number): number {
		const t = Math.max(0, Math.min(1, p));
		let v: number;
		if (log) {
			const a = Math.log10(lo);
			const b = Math.log10(Math.max(lo + 1, max));
			v = Math.pow(10, a + t * (b - a));
		} else {
			v = min + t * Math.max(1e-9, max - min);
		}
		// Snap to the step grid in value space.
		const s = Math.round((v - min) / step) * step + min;
		return Math.max(min, Math.min(max, Math.round(s * 1000) / 1000));
	}

	let dragging = $state(false);
	function trackDown(e: PointerEvent) {
		if (disabled) return;
		const track = e.currentTarget as HTMLElement;
		const rect = track.getBoundingClientRect();
		if (rect.width <= 0) return;
		const move = (ev: PointerEvent) => {
			const v = fromPct((ev.clientX - rect.left) / rect.width);
			if (v !== value) onValue(v);
		};
		const up = () => {
			dragging = false;
			track.removeEventListener('pointermove', move);
			track.removeEventListener('pointerup', up);
			track.removeEventListener('pointercancel', up);
		};
		e.preventDefault();
		track.setPointerCapture(e.pointerId);
		track.addEventListener('pointermove', move);
		track.addEventListener('pointerup', up);
		track.addEventListener('pointercancel', up);
		dragging = true;
		move(e); // instant grab: the value jumps under the pointer
	}
	function handleKey(e: KeyboardEvent) {
		if (disabled) return;
		const s = e.shiftKey ? step * 10 : step;
		let d = 0;
		if (e.key === 'ArrowRight' || e.key === 'ArrowUp') d = s;
		else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') d = -s;
		else return;
		e.preventDefault();
		const v = value + d;
		const snapped = Math.round((v - min) / step) * step + min;
		const out = Math.max(min, Math.min(max, Math.round(snapped * 1000) / 1000));
		if (out !== value) onValue(out);
	}
	const shown = $derived(Math.round(value * 1000) / 1000);
</script>

<div class="fader" class:dragging class:disabled role="group" aria-label={label || 'fader'}
	aria-disabled={disabled}>
	{#if label}<span class="fl">{label}</span>{/if}
	<button
		class="ff" role="slider" tabindex="0"
		style="width:{width}px"
		aria-label={label || 'fader'}
		aria-valuemin={min}
		aria-valuemax={max}
		aria-valuenow={shown}
		aria-valuetext={`${shown}${unit}`}
		onpointerdown={trackDown}
		onkeydown={handleKey}
	>
		<span class="ff-fill" style="width:{Math.max(0, Math.min(1, toPct(value))) * 100}%"></span>
		<span class="ff-handle" style="left:calc({Math.max(0, Math.min(1, toPct(value))) * 100}% - 7px)"></span>
	</button>
	<span class="fr mono">{shown}{unit}</span>
</div>

<style>
	.fader { display: inline-flex; align-items: center; gap: 6px; }
	.fader.disabled { opacity: .4; pointer-events: none; }
	.fl {
		font-size: 9.5px;
		color: var(--text-muted);
		min-width: 44px;
		text-align: right;
		letter-spacing: .04em;
	}
	.ff {
		position: relative;
		height: 10px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: 5px;
		flex: none;
		padding: 0;
		cursor: ew-resize;
		display: block;
	}
	.ff-fill {
		position: absolute;
		left: 0;
		top: 0;
		bottom: 0;
		background: var(--accent-color, #59b5ff);
		opacity: .45;
		border-radius: 5px;
		transition: opacity .12s ease;
	}
	.dragging .ff-fill { opacity: .8; }
	.ff-handle {
		position: absolute;
		top: -5px;
		width: 14px;
		height: 18px;
		background: var(--bg-secondary);
		border: 1px solid var(--border-light);
		border-radius: 4px;
		opacity: .55;
		pointer-events: none;
		transition: opacity .12s ease;
	}
	.ff-handle::after {
		content: '';
		position: absolute;
		left: 6px;
		top: 3px;
		bottom: 3px;
		width: 2px;
		background: var(--accent-color, #59b5ff);
		opacity: .8;
		border-radius: 1px;
	}
	.ff:hover,
	.ff:focus-visible,
	.dragging .ff { border-color: var(--accent-color, #59b5ff); }
	.ff:hover .ff-handle,
	.ff:focus-visible .ff-handle,
	.dragging .ff-handle { opacity: 1; }
	.fr { font-size: 10px; min-width: 52px; color: var(--text-primary); }
	.mono { font-family: var(--font-mono, monospace); }
</style>
