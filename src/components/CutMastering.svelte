<script lang="ts">
	// Mastering / composition preset panel (SOUND · MASTERING). Slice C2 of the
	// CutPanel decompose: the most isolated section — it only reads the live
	// `preset` and reports edits back through `onPatch` (which CutPanel wires
	// to patchPreset → the debounced save_composition_preset commit). Pure UI,
	// no state of its own; the mastering default + byte-stable sidecar live in
	// the cutStore cube. Scoped styles carry the .mst* block plus the shared
	// utility classes this section uses (duplicated from CutPanel; a later
	// slice may hoist them to a shared style module).
	import type { CompositionPreset } from '$types';
	import CutFader from './CutFader.svelte';

	let {
		preset,
		onPatch,
	} = $props<{
		preset: CompositionPreset;
		onPatch: (patch: Partial<CompositionPreset>) => void;
	}>();
</script>

<section class="mst">
	<div class="snd-head">
		<span>SOUND · MASTERING</span>
		<span class="muted">{preset.targetLufs} LUFS · {preset.stereoEnabled ? 'stereo' : 'mono'}</span>
	</div>

	<!-- Loudness / normalize -->
	<div class="mst-row">
		<span class="mst-name">Loudness</span>
		<label class="mst-toggle" title="Normalize the summed mix to the target LUFS (EBU R128)">
			<input type="checkbox" checked={!!preset.normalizeEnabled}
				onchange={(e) => onPatch({ normalizeEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>normalize</span>
		</label>
		<span class="mst-field">Target
			<CutFader label="" min={-40} max={0} step={0.5} value={preset.targetLufs}
				unit=" LUFS" width={80} onValue={(v) => onPatch({ targetLufs: v })} />
		</span>
		<span class="mst-field">True-peak
			<CutFader label="" min={-6} max={0} step={0.5} value={preset.truePeakDb}
				unit=" dB" width={80} onValue={(v) => onPatch({ truePeakDb: v })} />
		</span>
	</div>

	<!-- Bus compressor -->
	<div class="mst-row">
		<span class="mst-name">Bus comp</span>
		<label class="mst-toggle">
			<input type="checkbox" checked={!!preset.busCompressEnabled}
				onchange={(e) => onPatch({ busCompressEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>on</span>
		</label>
		<span class="mst-field" title="Compressor threshold (dB)">Thr
			<CutFader label="" min={-60} max={0} step={1} value={preset.busThresholdDb}
				unit="dB" width={72} onValue={(v) => onPatch({ busThresholdDb: v })} />
		</span>
		<span class="mst-field" title="Compressor ratio">Ratio
			<CutFader label="" min={1} max={20} step={0.5} value={preset.busRatio}
				unit="" width={72} onValue={(v) => onPatch({ busRatio: v })} />
		</span>
		<span class="mst-field" title="Attack (ms)">Atk
			<CutFader label="" min={1} max={2000} step={1} value={preset.busAttackMs} log
				unit="ms" width={72} onValue={(v) => onPatch({ busAttackMs: v })} />
		</span>
		<span class="mst-field" title="Release (ms)">Rel
			<CutFader label="" min={1} max={9000} step={1} value={preset.busReleaseMs} log
				unit="ms" width={72} onValue={(v) => onPatch({ busReleaseMs: v })} />
		</span>
		<span class="mst-field" title="Make-up gain (dB)">Makeup
			<CutFader label="" min={-12} max={12} step={0.5} value={preset.busMakeupDb}
				unit="dB" width={72} onValue={(v) => onPatch({ busMakeupDb: v })} />
		</span>
	</div>

	<!-- Limiter -->
	<div class="mst-row">
		<span class="mst-name">Limiter</span>
		<label class="mst-toggle">
			<input type="checkbox" checked={!!preset.limiterEnabled}
				onchange={(e) => onPatch({ limiterEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>on</span>
		</label>
		<span class="mst-field" title="True-peak limiter ceiling (dB)">Ceiling
			<CutFader label="" min={-6} max={0} step={0.5} value={preset.limiterThresholdDb}
				unit="dB" width={80} onValue={(v) => onPatch({ limiterThresholdDb: v })} />
		</span>
	</div>

	<!-- Per-lane tone / harmonic shaping -->
	<div class="mst-row">
		<span class="mst-name">Lane tone</span>
		<span class="mst-field" title="High-pass cutoff (Hz) — removes rumble/DC from each added lane">HP
			<CutFader label="" min={0} max={500} step={5} value={preset.laneHighpassHz} log
				unit="Hz" width={72} onValue={(v) => onPatch({ laneHighpassHz: v })} />
		</span>
		<span class="mst-field" title="Low shelf (bass control) — gain in dB">Bass
			<CutFader label="" min={-12} max={12} step={0.5} value={preset.laneLowShelfDb}
				unit="dB" width={56} onValue={(v) => onPatch({ laneLowShelfDb: v })} />
			<CutFader label="@" min={20} max={500} step={5} value={preset.laneLowShelfHz} log
				unit="Hz" width={56} onValue={(v) => onPatch({ laneLowShelfHz: v })} />
		</span>
		<span class="mst-field" title="Presence / mid peak — gain in dB">Mid
			<CutFader label="" min={-12} max={12} step={0.5} value={preset.laneMidDb}
				unit="dB" width={56} onValue={(v) => onPatch({ laneMidDb: v })} />
			<CutFader label="@" min={100} max={8000} step={50} value={preset.laneMidHz} log
				unit="Hz" width={56} onValue={(v) => onPatch({ laneMidHz: v })} />
		</span>
		<span class="mst-field" title="High shelf (air / top) — gain in dB">Air
			<CutFader label="" min={-12} max={12} step={0.5} value={preset.laneHighShelfDb}
				unit="dB" width={56} onValue={(v) => onPatch({ laneHighShelfDb: v })} />
		</span>
	</div>

	<!-- Output width -->
	<div class="mst-row">
		<span class="mst-name">Output</span>
		<label class="mst-toggle" title="Keep the mix stereo (off = fold to mono — not recommended for music)">
			<input type="checkbox" checked={!!preset.stereoEnabled}
				onchange={(e) => onPatch({ stereoEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>stereo</span>
		</label>
		<span class="mono muted mst-note">per-lane tone + bus comp/limiter/loudnorm ride the S4 graph</span>
	</div>

	<!-- DSP post-pass (Rust sample-domain; the "real sound engineering" layer) -->
	<div class="mst-row">
		<span class="mst-name">DSP</span>
		<label class="mst-toggle" title="Cubic wave-shaper: adds odd harmonics (the 'harmonic control' EQ can't do)">
			<input type="checkbox" checked={(preset.dspWaveshaperDrive ?? 0) > 0}
				onchange={(e) => onPatch({ dspWaveshaperDrive: (e.currentTarget as HTMLInputElement).checked ? 0.3 : 0 })} />
			<span>shaper</span>
		</label>
		<span class="mst-field" title="Wave-shaper drive (0..1; 0 = off)">Drive
			<CutFader label="" min={0} max={1} step={0.05} value={preset.dspWaveshaperDrive ?? 0}
				unit="" width={72} onValue={(v) => onPatch({ dspWaveshaperDrive: v })} />
		</span>
		<label class="mst-toggle" title="De-esser: tames sibilant 'ss' transients">
			<input type="checkbox" checked={!!preset.dspDeEsserEnabled}
				onchange={(e) => onPatch({ dspDeEsserEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>de-esser</span>
		</label>
		<span class="mst-field" title="De-esser threshold (dB) — transients above this are tamed">DeThr
			<CutFader label="" min={-40} max={0} step={1} value={preset.dspDeEsserThresholdDb ?? -12}
				unit="dB" width={64} onValue={(v) => onPatch({ dspDeEsserThresholdDb: v, dspDeEsserEnabled: true })} />
		</span>
		<span class="mst-field" title="De-esser release (ms)">Rel
			<CutFader label="" min={10} max={500} step={5} value={preset.dspDeEsserReleaseMs ?? 80}
				unit="ms" width={64} onValue={(v) => onPatch({ dspDeEsserReleaseMs: v })} />
		</span>
		<label class="mst-toggle" title="Rust look-ahead true-peak limiter (smoother than ffmpeg's hard clipper)">
			<input type="checkbox" checked={!!preset.dspLimiterEnabled}
				onchange={(e) => onPatch({ dspLimiterEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>limiter</span>
		</label>
		<span class="mst-field" title="Look-ahead window (ms)">Win
			<CutFader label="" min={1} max={50} step={0.5} value={preset.dspLimiterWindowMs ?? 5}
				unit="ms" width={64} onValue={(v) => onPatch({ dspLimiterWindowMs: v, dspLimiterEnabled: true })} />
		</span>
		<span class="mst-field" title="Gain smoothing (0..1; higher = less pump)">Smooth
			<CutFader label="" min={0} max={1} step={0.05} value={preset.dspLimiterGainSmoothing ?? 0.8}
				unit="" width={72} onValue={(v) => onPatch({ dspLimiterGainSmoothing: v, dspLimiterEnabled: true })} />
		</span>
		<label class="mst-toggle" title="Sidechain duck: a control track ducks the main mix (vocals over music). Wired once a vocal lane exists.">
			<input type="checkbox" checked={!!preset.dspSidechainEnabled}
				onchange={(e) => onPatch({ dspSidechainEnabled: (e.currentTarget as HTMLInputElement).checked })} />
			<span>sidechain</span>
		</label>
		<span class="mst-field" title="Sidechain duck depth (dB)">Amt
			<CutFader label="" min={1} max={30} step={1} value={preset.dspSidechainAmountDb ?? 6}
				unit="dB" width={64} onValue={(v) => onPatch({ dspSidechainAmountDb: v, dspSidechainEnabled: true })} />
		</span>
		<span class="mst-field" title="Sidechain threshold (dB)">Thr
			<CutFader label="" min={-40} max={0} step={1} value={preset.dspSidechainThresholdDb ?? -6}
				unit="dB" width={64} onValue={(v) => onPatch({ dspSidechainThresholdDb: v, dspSidechainEnabled: true })} />
		</span>
		<span class="mono muted mst-note">DSP runs in Rust on the raw mix, after the ffmpeg graph</span>
	</div>
</section>

<style>
	/* ── Mastering / composition preset panel (0015) — carried from CutPanel ── */
	.mst {
		border: 1px solid var(--border);
		border-radius: 0;
		background: var(--bg-secondary);
		padding: 10px 12px;
		display: flex;
		flex-direction: column;
		gap: 9px;
	}
	.mst-row {
		display: flex;
		align-items: center;
		gap: 10px;
		flex-wrap: wrap;
		font-size: 11px;
	}
	.mst-name {
		font-weight: 700;
		font-size: 10px;
		letter-spacing: .08em;
		color: var(--accent-color, #7dd3fc);
		min-width: 70px;
	}
	.mst-toggle {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 10.5px;
		color: var(--text-secondary);
		cursor: pointer;
		user-select: none;
	}
	.mst-toggle input { accent-color: var(--accent-color, #7dd3fc); }
	.mst-field {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 10.5px;
		color: var(--text-muted);
	}
	.mst-note { font-size: 9.5px; margin-left: auto; }

	/* ── Shared utilities this section consumes (duplicated from CutPanel; a
	     later slice may hoist them to a shared style module) ── */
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
	.mono { font-family: var(--font-mono, monospace); }
	.muted { color: var(--text-muted); }
</style>
