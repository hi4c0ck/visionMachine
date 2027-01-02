<!--
  T5.4.2 — the shared Cut Timeline viewport.

  Video backbone + audio composition on ONE horizontal Project-Frame scale,
  built on the pure cube `src/lib/cutTimelineViewport.ts` (the owner's four
  pinned invariants, enforced in the cube):
    1. Project Frame is the only horizontal coordinate; timecode strings are
       display-only and are never fed back into the geometry.
    2. Pipe windows are the video backbone; AudioPlacements are INDEPENDENT
       objects — an audio tail past the film stays visible (shared extent),
       never clipped to a Pipe boundary.
    3. Overview + detail are two pxPerFrame values of ONE frameToPx.
    4. The vertical lane scroll never touches the horizontal mapping.

  Layout model (the standard DAW structure, no transforms):
    - Content coordinates: every element sits at `frame * pixelsPerFrame`
      in its row's track. The detail surface pans through NATIVE horizontal
      scroll; `scrollLeft` is mirrored to whole frames and drives ruler tick
      density ONLY.
    - A sticky 120px label gutter keeps lane names visible while the ruler /
      backbone / lanes scroll under it.
    - The lane list has its own vertical scroll; the horizontal mapping is
      identical at any vertical position (inv. 4 — the cube has no vertical
      argument, so it can't leak in).

  This file owns DOM/scroll/zoom STATE only. Every frame→px value comes from
  the cube's single `frameToPx`; every placement edit routes back to the
  composition through `onPatchPlacement` (the component owns no model copy).
-->
<script lang="ts">
	import type { SessionAudioComposition, AudioPlacement, AudioLane, AudioSource } from '$types';
	import type { CutPipeWindow, WaveRec } from '$lib/cutStore';
	import {
		newScale,
		frameToPx,
		pxToFrame,
		visibleRange,
		sharedExtent,
		overviewPixelsPerFrame,
		rulerTicks,
		formatTimecode,
		clampFrame,
		framesToPx,
		placementPeaksSlice,
		placementWaveformSvg,
		type ViewportScale,
	} from '$lib/cutTimelineViewport';
	import { lanePlacements } from '$lib/cutComposition';
	import { APP_CONSTANTS } from '$constants';
	// Static UI copy comes from the shared strings layer (localizable); the
	// dynamic values (frame numbers, pipe/lane names) are rendered inline.
	const S = APP_CONSTANTS.strings;

	let {
		windows,
		composition,
		fps,
		wave = {} as Record<string, WaveRec>,
		pixelsPerFrame = 8, // the detail scale (inv. 3: the fine pxPerFrame value)
		onPlaybackChange,
		onSelectPlacement,
		onPatchPlacement,
		onZoom,
	} = $props<{
		/** Pipe master windows (the video backbone, canonical buildPipeTimeline). */
		windows: CutPipeWindow[];
		/** The audio composition (READ-only here; edits route via onPatchPlacement). */
		composition: SessionAudioComposition;
		/** Legacy whole-number fps, display-only (inv. 1: never fed into the math). */
		fps: number;
		/** Decoded lane envelopes (transient), keyed by lane id. */
		wave?: Record<string, WaveRec>;
		/** The detail pxPerFrame zoom value (the parent's knob). */
		pixelsPerFrame?: number;
		onPlaybackChange?: (frame: number) => void;
		onSelectPlacement?: (id: string | null) => void;
		/** Route a placement edit back to the composition (the parent applies
		 *  patchPlacement + commit). This component owns no model copy. */
		onPatchPlacement?: (placementId: string, patch: { startFrame?: number; durationFrames?: number }) => void;
		/** Report a zoom request; the parent re-sets `pixelsPerFrame`. */
		onZoom?: (pixelsPerFrame: number) => void;
	}>();

	// ── The one horizontal coordinate: Project Frames only (inv. 1) ──────
	let playheadFrame = $state(0);
	let selectedId = $state<string | null>(null);

	// ── The shared extent (inv. 2): max(video total, last placement end),
	//    so an audio tail past the film stays visible + playable.
	const videoTotal = $derived(
		windows.length ? Math.max(windows[windows.length - 1].startFrame + windows[windows.length - 1].lenFrames, 1) : 1,
	);
	const extent = $derived(sharedExtent(videoTotal, composition.placements.map((p: AudioPlacement) => ({ startFrame: p.startFrame, durationFrames: p.durationFrames }))));

	// ── The two scales of ONE frameToPx primitive (inv. 3) ────────────────
	// `layout` = absolute content coordinates (scroll 0): every element sits
	// at `frame * pixelsPerFrame` and the strip pans natively. `live` = the
	// visible slice, driven by the mirrored scrollFrame — tick density only.
	const ppx = $derived(Math.max(0.25, pixelsPerFrame));
	const layout = $derived<ViewportScale>(newScale(extent, ppx, 0));
	let scrollFrame = $state(0);
	const live = $derived<ViewportScale>(newScale(extent, ppx, scrollFrame));

	// The sticky label gutter width. Labels NEVER shift the horizontal math
	// (inv. 4) — they are a fixed flex box in front of each track.
	const GUTTER = 120;

	// Detail viewport width in px (content area, minus the gutter) — the
	// overview scale fits the composition across this width, and tick
	// density counts the visible frames.
	let detailEl = $state<HTMLElement | null>(null);
	let detailW = $state(600);
	$effect(() => {
		const el = detailEl; // capture: TS won't narrow the mutable $state across the closure
		if (!el) return;
		const measure = () => (detailW = Math.max(1, el.getBoundingClientRect().width - GUTTER));
		measure();
		const ro = new ResizeObserver(measure);
		ro.observe(el);
		return () => ro.disconnect();
	});

	const overview = $derived<ViewportScale>(newScale(extent, overviewPixelsPerFrame(extent, detailW), 0));
	const overviewW = $derived(framesToPx(extent, overview));

	// Native horizontal scroll → whole frames (the cube's only scroll input).
	function syncDetailScroll(el: HTMLElement) {
		scrollFrame = Math.max(0, Math.round(el.scrollLeft / ppx));
	}
	// Zoom re-anchors: keep the frame at the strip's LEFT EDGE under the same
	// position when the scale changes (a zoom must not teleport the view).
	// svelte-ignore state_referenced_locally — intentional: `prevPpx` latches
	// the last applied zoom so the effect detects a scale change.
	let prevPpx = $state(ppx);
	$effect(() => {
		if (detailEl && prevPpx !== ppx) {
			const keepFrame = prevPpx > 0 ? detailEl.scrollLeft / prevPpx : 0;
			detailEl.scrollLeft = Math.round(keepFrame * ppx);
		}
		prevPpx = ppx;
	});

	// ── Ruler ticks (whole frames, inv. 1; zoom-aware density) ───────────
	const detailRange = $derived(visibleRange(live, detailW));
	const ticks = $derived(rulerTicks(detailRange, live, 9, detailRange.endFrame - detailRange.startFrame));

	// ── Audio lanes: INDEPENDENT placements on the same scale (inv. 2) ───
	const laneRows = $derived.by(() => {
		const enabled = composition.lanes.filter((l: AudioLane) => l.enabled && lanePlacements(composition, l.id).length > 0);
		return enabled.map((lane: AudioLane) => {
			const pls = lanePlacements(composition, lane.id);
			const s = Math.min(...pls.map((p) => p.startFrame));
			const e = Math.max(...pls.map((p) => p.startFrame + p.durationFrames));
			const src = composition.sources.find((so: AudioSource) => so.id === pls[0].sourceId);
			return { lane, placements: pls, s, e, label: src?.name || lane.name || 'audio' };
		});
	});

	// A placement's ACTUAL source-range waveform (contract §2.2): the decoded
	// envelope sliced to [si, so) so the strip matches the audio it plays —
	// never the whole file under a trimmed clip.
	function placementWave(p: AudioPlacement, laneId: string): string {
		const rec = wave[laneId];
		if (!rec || rec.loading || !rec.peaks.length || rec.duration <= 0) {
			return placementWaveformSvg({ peaks: [], from: 0, to: 0 });
		}
		const slice = placementPeaksSlice(rec.peaks, rec.duration, p.sourceInSec ?? 0, p.sourceOutSec ?? 0);
		return placementWaveformSvg(slice);
	}

	// ── Interaction ─────────────────────────────────────────────────────────
	function onRulerClick(e: MouseEvent) {
		// The track's own left edge is the content origin (frame 0), so
		// clientX - rect.left is already absolute content space.
		const el = e.currentTarget as HTMLElement;
		const x = e.clientX - el.getBoundingClientRect().left;
		const f = clampFrame(Math.round(pxToFrame(x, layout)), extent);
		playheadFrame = f;
		onPlaybackChange?.(f);
	}
	function selectPlacement(id: string) {
		selectedId = id;
		onSelectPlacement?.(id);
	}
	function onOverviewClick(e: MouseEvent) {
		const el = e.currentTarget as HTMLElement;
		const x = e.clientX - el.getBoundingClientRect().left;
		const f = clampFrame(Math.round(pxToFrame(x, overview)), extent);
		playheadFrame = f;
		onPlaybackChange?.(f);
		if (detailEl) detailEl.scrollLeft = Math.round(f * ppx); // pan the detail to it
	}
	// Grip drags: whole-frame deltas through the SAME scale, routed back to
	// the composition via onPatchPlacement (the component owns no model).
	function dragEdge(e: PointerEvent, placementId: string, which: 'left' | 'right') {
		e.preventDefault();
		const p = composition.placements.find((x: AudioPlacement) => x.id === placementId);
		if (!p) return;
		const el = e.currentTarget as HTMLElement;
		el.setPointerCapture(e.pointerId);
		const startX = e.clientX;
		const startFrame = p.startFrame;
		const startDur = p.durationFrames;
		const move = (ev: PointerEvent) => {
			const df = Math.round((ev.clientX - startX) / ppx);
			if (which === 'left') {
				const ns = Math.max(0, startFrame + df);
				onPatchPlacement?.(placementId, { startFrame: ns, durationFrames: Math.max(1, startDur - (ns - startFrame)) });
			} else {
				onPatchPlacement?.(placementId, { durationFrames: Math.max(1, startDur + df) });
			}
		};
		const up = (ev: PointerEvent) => {
			el.releasePointerCapture(ev.pointerId);
			el.removeEventListener('pointermove', move);
			el.removeEventListener('pointerup', up);
		};
		el.addEventListener('pointermove', move);
		el.addEventListener('pointerup', up);
	}
	function zoomBy(factor: number) {
		onZoom?.(Math.max(0.25, Math.min(64, ppx * factor)));
	}
	// Keyboard activation for the role="button" / role="slider" surfaces
	// (a11y: a visible interactive element must be activatable without a
	// mouse). Home/End jump the playhead to the film start / extent; Enter
	// selects the focused placement. Concrete per-surface, no shared helper.
	function onPlayheadKey(e: KeyboardEvent) {
		if (e.key === 'Home') {
			e.preventDefault();
			playheadFrame = 0;
			onPlaybackChange?.(0);
		} else if (e.key === 'End') {
			e.preventDefault();
			onPlaybackChange?.(extent);
		}
	}
	function onPlacementKey(e: KeyboardEvent, id: string) {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			selectPlacement(id);
		}
	}
</script>

<div class="ctv">
	<!-- ── Head: zoom + the frame/timecode playhead readout (inv. 1) ─────── -->
	<div class="ctv-head">
		<span class="ctv-readout" title={S.ctvReadoutTitle}>
			<span class="ctv-frame">f {playheadFrame}</span>
			<span class="ctv-tc">{formatTimecode(playheadFrame, fps)}</span>
		</span>
		<span class="ctv-extent">
			{extent} frames{extent > videoTotal ? ' · ' + S.ctvAudioTail + ' ' + (extent - videoTotal) : ''}
		</span>
		<span class="ctv-spacer"></span>
		<button class="ctv-zoom" type="button" onclick={() => zoomBy(0.5)} aria-label={S.ctvZoomOut}>−</button>
		<button class="ctv-zoom" type="button" onclick={() => zoomBy(2)} aria-label={S.ctvZoomIn}>+</button>
	</div>

	<!-- ── Overview: the whole-composition strip (the coarse scale, inv. 3).
	     Clicking pans the detail to that frame — two scales, one timeline. -->
	<div class="ctv-overview" role="presentation">
		<div class="ctv-ov-gutter" aria-hidden="true">{S.ctvAll}</div>
		<div class="ctv-ov-track" style="width: {Math.max(overviewW, 1)}px" onclick={onOverviewClick} onkeydown={(e) => onPlayheadKey(e)} role="button" tabindex="0" aria-label={S.ctvPanTimeline}>
			{#each windows as w (w.pipeId)}
				<div
					class="ctv-ov-pipe"
					style="left: {frameToPx(w.startFrame, overview)}px; width: {Math.max(framesToPx(w.lenFrames, overview), 1)}px;"
				></div>
			{/each}
			{#each laneRows as row (row.lane.id)}
				<div
					class="ctv-ov-lane"
					style="left: {frameToPx(row.s, overview)}px; width: {Math.max(framesToPx(row.e - row.s, overview), 1)}px;"
				></div>
			{/each}
			<div class="ctv-ov-playhead" style="left: {frameToPx(playheadFrame, overview)}px;"></div>
		</div>
	</div>

	<!-- ── Detail: the frame-level editing surface (inv. 3, the fine scale).
	     One native horizontal scroll container; every row is [sticky gutter] +
	     [relative track in content coordinates]. The lane block scrolls
	     VERTICALLY on its own — inv. 4: it can never shift the horizontal
	     mapping. ─────────────────────────────────────────────────────────── -->
	<div class="ctv-detail" bind:this={detailEl} onscroll={(e) => syncDetailScroll(e.currentTarget as HTMLElement)}>
		<div class="ctv-inner">
			<!-- Ruler: whole-frame ticks + the derived timecode (inv. 1). -->
			<div class="ctv-row ctv-ruler">
				<div class="ctv-gutter" aria-hidden="true"></div>
			<div class="ctv-track ctv-ruler-track" style="width: {Math.max(framesToPx(extent, layout), 1)}px" onclick={onRulerClick} onkeydown={(e) => onPlayheadKey(e)} role="button" tabindex="0" aria-label={S.ctvSetPlayhead}>
					{#each ticks as t (t)}
						<span class="ctv-tick" style="left: {frameToPx(t, layout)}px;" title={formatTimecode(t, fps)}>{t}</span>
					{/each}
				</div>
			</div>

			<!-- Video backbone: the PICTURE windows, the reference grid. -->
			<div class="ctv-row ctv-backbone">
				<div class="ctv-gutter ctv-gutter-pipes" aria-hidden="true">{S.ctvVideo}</div>
				<div class="ctv-track" style="width: {Math.max(framesToPx(extent, layout), 1)}px">
					{#each windows as w (w.pipeId)}
						<div
							class="ctv-pipe"
							style="left: {frameToPx(w.startFrame, layout)}px; width: {Math.max(framesToPx(w.lenFrames, layout), 1)}px;"
							title={w.pipeId}
						>
							{w.pipeId}
						</div>
					{/each}
				</div>
			</div>

			<!-- Audio lanes: INDEPENDENT placements, one row per enabled lane
				 (inv. 2). Per-placement grips edit start/duration in whole
				 frames through onPatchPlacement. -->
			<div class="ctv-lanes-wrap">
				<div class="ctv-lanes">
					{#each laneRows as row (row.lane.id)}
						<div class="ctv-row ctv-lane" class:selected={selectedId && row.placements.some((p: AudioPlacement) => p.id === selectedId)}>
							<div class="ctv-gutter ctv-gutter-lane" title={row.label}>{row.label}</div>
							<div class="ctv-track" style="width: {Math.max(framesToPx(extent, layout), 1)}px">
								{#each row.placements as p (p.id)}
									<div
										class="ctv-placement"
										class:sel={p.id === selectedId}
										style="left: {frameToPx(p.startFrame, layout)}px; width: {Math.max(framesToPx(p.durationFrames, layout), 2)}px;"
										onclick={() => selectPlacement(p.id)}
										onkeydown={(e) => onPlacementKey(e, p.id)}
									role="button" tabindex="0" aria-label={S.ctvSelectPlacement}
									>
										{@html placementWave(p, row.lane.id)}
										<span class="ctv-grip ctv-grip-l" onpointerdown={(e) => dragEdge(e, p.id, 'left')} role="slider" tabindex="0" aria-orientation="horizontal" aria-label={S.ctvGripMove} aria-valuemin="0" aria-valuenow="{p.startFrame}" aria-valuetext="frame {p.startFrame}" title={S.ctvGripDragMove}></span>
										<span class="ctv-grip ctv-grip-r" onpointerdown={(e) => dragEdge(e, p.id, 'right')} role="slider" tabindex="0" aria-orientation="horizontal" aria-label={S.ctvGripResize} aria-valuemin="1" aria-valuenow="{p.durationFrames}" aria-valuetext="{p.durationFrames} frames" title={S.ctvGripDragResize}></span>
									</div>
								{/each}
							</div>
						</div>
					{/each}
					{#if laneRows.length === 0}
						<div class="ctv-row ctv-lane-empty">
							<div class="ctv-gutter" aria-hidden="true"></div>
							{S.ctvNoLanes}
						</div>
					{/if}
				</div>
			</div>

			<!-- The playhead: one overlay, the SAME coordinate in every row
				 (offset by the gutter so it aligns with the tracks). -->
			<div class="ctv-playhead" style="left: {GUTTER + frameToPx(playheadFrame, layout)}px;"></div>
		</div>
	</div>

	<!-- ── Status: the audio-tail state (inv. 2, the T5.4.1a decision) ─────
	     Surfaces, without changing the model, that a placement runs past the
	     video total (the warning the compose gate keeps as non-fatal). -->
	{#if extent > videoTotal}
		<div class="ctv-status ctv-tail">
			{S.ctvTailPrefix} {extent - videoTotal} {S.ctvTailMid}
		</div>
	{/if}
</div>

<style>
	/* The viewport owns only DOM/scroll/zoom STATE; the geometry math is the
	   pure cube. Scoped classes keep the Cut panel's other slices untouched. */
	.ctv { display: flex; flex-direction: column; gap: 6px; font: inherit; color: var(--text-primary, #e6e6f0); }
	/* Head: readout + zoom. */
	.ctv-head { display: flex; align-items: center; gap: 10px; font-size: 12px; }
	.ctv-readout { display: flex; gap: 8px; align-items: baseline; }
	.ctv-frame { font-variant-numeric: tabular-nums; font-weight: 600; }
	.ctv-tc { color: var(--text-muted, #8a8aa0); font-variant-numeric: tabular-nums; }
	.ctv-extent { color: var(--text-muted, #8a8aa0); }
	.ctv-spacer { flex: 1; }
	.ctv-zoom { width: 22px; height: 22px; line-height: 18px; text-align: center; border-radius: 4px; cursor: pointer;
		background: var(--bg-elevated, #2a2a3a); color: inherit; border: 1px solid var(--border-light, #3a3a4a); }
	.ctv-zoom:hover { background: var(--bg-hover, #33334a); }
	/* Overview strip: one coarse scale of the same primitive. */
	.ctv-overview { display: flex; overflow-x: auto; border: 1px solid var(--border-light, #3a3a4a); border-radius: 4px;
		background: var(--bg-inset, #14141c); height: 46px; }
	.ctv-ov-gutter { position: sticky; left: 0; flex: 0 0 120px; width: 120px; z-index: 2; background: var(--bg-elevated, #1e1e28);
		color: var(--text-muted, #8a8aa0); font-size: 10px; display: flex; align-items: center; padding: 0 8px; }
	.ctv-ov-track { position: relative; height: 100%; cursor: crosshair; min-height: 44px; }
	.ctv-ov-pipe { position: absolute; top: 4px; height: 18px; background: rgba(120, 130, 160, .28); border-radius: 2px; }
	.ctv-ov-lane { position: absolute; top: 26px; height: 12px; background: rgba(89, 181, 255, .30); border-radius: 2px; }
	.ctv-ov-playhead { position: absolute; top: 0; bottom: 0; width: 1px; background: var(--accent-color, #ff5d73); }
	/* Detail surface: ONE native horizontal scroll container (inv. 3, one
	   coordinate system). Every row is a flex [sticky gutter] + [relative
	   track in content coordinates]. */
	.ctv-detail { overflow-x: auto; overflow-y: hidden; border: 1px solid var(--border-light, #3a3a4a);
		border-radius: 4px; background: var(--bg-inset, #14141c); }
	.ctv-inner { position: relative; min-width: 100%; }
	.ctv-row { display: flex; align-items: stretch; }
	/* The sticky 120px gutter keeps labels aligned while the tracks scroll.
	   It is a fixed flex box — it can NEVER shift the horizontal mapping
	   (inv. 4). */
	.ctv-gutter { position: sticky; left: 0; flex: 0 0 120px; width: 120px; z-index: 2;
		background: var(--bg-elevated, #1e1e28); }
	.ctv-track { position: relative; flex: 1; min-width: 0; height: 100%; }
	/* Ruler. */
	.ctv-ruler { height: 22px; border-bottom: 1px solid var(--border-light, #3a3a4a); }
	.ctv-ruler-track { cursor: pointer; }
	.ctv-tick { position: absolute; bottom: 2px; font-size: 9px; color: var(--text-muted, #8a8aa0);
		transform: translateX(-50%); font-variant-numeric: tabular-nums; white-space: nowrap; }
	/* Video backbone row. */
	.ctv-backbone { height: 40px; border-bottom: 1px solid var(--border-light, #3a3a4a); }
	.ctv-gutter-pipes { color: var(--text-muted, #8a8aa0); font-size: 10px; display: flex; align-items: center; padding: 0 8px; }
	.ctv-pipe { position: absolute; top: 6px; height: 28px; display: flex; align-items: center; padding: 0 4px; overflow: hidden;
		background: rgba(120, 130, 160, .22); border: 1px solid rgba(150, 158, 190, .35); border-radius: 3px;
		font-size: 10px; color: var(--text-secondary, #c0c0d0); }
	/* Audio lanes: their own VERTICAL scroll (inv. 4) — the horizontal
	   mapping is untouched by it. */
	.ctv-lanes-wrap { overflow-y: auto; max-height: 300px; }
	.ctv-lanes { display: flex; flex-direction: column; }
	.ctv-lane { height: 44px; border-bottom: 1px solid var(--border-very-light, #26262f); }
	.ctv-lane.selected { background: rgba(89, 181, 255, .06); }
	.ctv-gutter-lane { color: var(--text-secondary, #c0c0d0); font-size: 11px; display: flex; align-items: center;
		padding: 0 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.ctv-placement { position: absolute; top: 8px; height: 28px; border-radius: 3px; background: rgba(89, 181, 255, .35);
		border: 1px solid rgba(89, 181, 255, .6); overflow: hidden; cursor: pointer; }
	.ctv-placement.sel { background: rgba(89, 181, 255, .6); border-color: var(--accent-color, #ff5d73); }
	/* The placement's source-range waveform (contract §2.2): the cube renders
	   a viewBox SVG with inline sizing, stretched to the box so the strip
	   always matches the actual range. */
	.ctv-grip { position: absolute; top: 0; bottom: 0; width: 8px; cursor: ew-resize; z-index: 2; }
	.ctv-grip-l { left: 0; } .ctv-grip-r { right: 0; }
	.ctv-grip:hover { background: rgba(255, 255, 255, .18); }
	.ctv-lane-empty { color: var(--text-muted, #8a8aa0); font-size: 12px; padding: 12px 8px; }
	/* The playhead: one overlay across the surface, offset by the gutter so
	   it aligns with the track content. */
	.ctv-playhead { position: absolute; top: 0; bottom: 0; width: 1px; background: var(--accent-color, #ff5d73);
		z-index: 5; pointer-events: none; }
	/* Status. */
	.ctv-status { font-size: 11px; padding: 4px 8px; border-radius: 4px; }
	.ctv-tail { color: #ffb454; background: rgba(255, 180, 84, .1); }
</style>
