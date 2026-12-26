<script lang="ts">
	import { untrack } from 'svelte';
	import type { PipeRow, Segment, TagElement, GlobalElement, SoundElement } from '$types';
	import { TAG_SPECIFICATIONS, type TagType } from '$types';
	import { APP_CONSTANTS } from '$constants';
	import { swallow } from '$lib/swallow';
	import FrameRuler from '../FrameRuler.svelte';
	import ChromeIcon from '../ChromeIcon.svelte';
	import '../composer-timeline.css';
	import {
		createFrameGeometry,
		type FrameGeometry,
		frameToPx,
		clientXToFrame,
		rangeWidthPx,
	} from '$lib/frameGeometry';
	import { getFreeGaps, minZoneSpan, followZoneEdge } from '$lib/frameMath';
	import {
		calculateElementDrag,
		getDragBounds,
		resolveTagDragConflict,
		type TemporalDragState,
		type DragBounds,
	} from '$lib/dragMath';
	import {
		resizeSegment as resizeSegmentAction,
		resizeTagElement as resizeTagElementAction,
		updateGlobalRange as updateGlobalRangeAction,
		updateSoundRange as updateSoundRangeAction,
	} from '$lib/composerStore';
	import { logComponentEndpoint } from '$lib/pipelineDiag';

	// Timeline area: one frame coordinate canvas (ruler + global lanes +
	// timeline lane + [+]) for a single pipe. Owns its geometry (the
	// .timeline-coordinate element + ResizeObserver) and the temporal drag
	// engine; the panel fires action callbacks back.
	let {
		pipe,
		sessionId,
		selectedFrame,
		onFrameChange,
		onAddTrack,
		onToggleGlobal,
		onRemoveGlobal,
		onEditGlobalPrompt,
		onToggleSound,
		onRemoveSound,
		onEditSoundPrompt,
		onAddSegment,
		onDeleteSegment,
		onOpenTagMenu,
		onRemoveTag,
		onEditTagPrompt,
		// Per-pipe [+] visibility (hide when both tracks already exist).
		showAddTrack = true,
		fps,
		// Session-video mode: this pipe's FIRST frame in the spliced session-video
		// timeline (its start offset). The panel passes LOCAL frames as
		// `selectedFrame` and writes back local frames too, so the ruler adds
		// this offset on the way out to reach the GLOBAL playhead. 0 = plain
		// composer mode.
		pipeStart = 0
	} = $props<{
		pipe: PipeRow;
		sessionId?: string;
		selectedFrame?: number;
		onFrameChange: (f: number) => void;
		onAddTrack: (e: MouseEvent) => void;
		onToggleGlobal: (globalId: string) => void;
		onRemoveGlobal: (globalId: string) => void;
		onEditGlobalPrompt: (global: GlobalElement) => void;
		onToggleSound: (soundId: string) => void;
		onRemoveSound: (soundId: string) => void;
		onEditSoundPrompt: (sound: SoundElement) => void;
		onAddSegment: () => void;
		onDeleteSegment: (segId: string) => void;
		onOpenTagMenu: (segId: string, e: MouseEvent) => void;
		onRemoveTag: (segId: string, tagId: string) => void;
		onEditTagPrompt: (seg: Segment, tag: TagElement) => void;
		/** Panel hides the [+] button when the pipe already owns both
		   addable track types (Timeline + Global). */
		showAddTrack?: boolean;
		/** Session fps — drives the ruler pin notice seconds readout. */
		fps?: number;
		/** This pipe's first frame in the spliced session-video timeline.
		    0 in plain composer mode (no offset). */
		pipeStart?: number;
	}>();

	// Every element inside a pipe lives in THAT pipe's frame-length space
	// (8n+1 count → last usable frame = lengthFrames - 1). The section owns
	// its frame space, so it derives totalFrames from its own pipe rather
	// than receiving it from the panel (which would impose the *active*
	// pipe's length on every section).
	const DEFAULT_FRAME_COUNT = 241;
	let totalFrames = $derived(pipe?.lengthFrames ?? DEFAULT_FRAME_COUNT);

	// ── Geometry: this pipe's single canonical coordinate element ──────────
	// Every track (global/timeline/tags) and the ruler resolve px math
	// through this one element → one coordinate system.
	let rulerElement = $state<HTMLElement | null>(null);
	let rulerGeometry = $state<FrameGeometry | null>(null);

	// ── Hard write-bound (Session-8 freeze): make the loop TERMINATE ─────
	// The ResizeObserver callback + totalFrames effect both land in
	// updateRulerGeometry and both WRITE rulerGeometry. When all 11 pipes'
	// rulers re-compute at once (fed session: totalFrames flips 241 → 2651
	// as the session video attaches), the 11 writes re-render 11 rulers →
	// 11 layout shifts → 11 ResizeObserver callbacks → 11 more writes →
	// an unbounded layout-feedback ping-pong that pins the main thread
	// (the Svelte-scheduler `Fy` stall the stack ring captured). The
	// value-compare guard below stops a NO-OP write, but it does NOT stop
	// a write that shifts the box by a different px each pass. So we add
	// a hard bound: count writes per totalFrames value; after 4 real
	// writes for the SAME frame count in one "epoch" the write is capped —
	// the loop physically cannot continue and the main thread cannot pin
	// on this element. If the cap trips we log [TL] ruler-loop so the log
	// either CONFIRMS this site (11-pipe session) or clears it (0 trips).
	// The bound is per totalFrames value; switching to a new session's
	// frame count resets the counter, so normal multi-session swings never
	// trip it.
	let rulerWriteCount = 0;
	let rulerWriteEpochTotalFrames = -1;
	// svelte-ignore state_referenced_locally — plain log-once latch, not reactive
	let rulerCapLogged = false;
	const RULER_WRITE_CAP = 4;

	function updateRulerGeometry() {
		if (!rulerElement) {
			rulerGeometry = null;
			return;
		}
		const rect = rulerElement.getBoundingClientRect();
		if (rect.width <= 0) {
			rulerGeometry = null;
			return;
		}
		// Reset the write counter whenever the frame space itself changes —
		// a new totalFrames is a legitimate single recompute, not a loop.
		if (rulerWriteEpochTotalFrames !== totalFrames) {
			rulerWriteEpochTotalFrames = totalFrames;
			rulerWriteCount = 0;
			rulerCapLogged = false; // re-arm the log-once latch for the new epoch
		}
		// Value-compare guard (Session-8 freeze class): only write when the
		// inputs actually changed (same width + same totalFrames → no-op).
		if (
			rulerGeometry &&
			rulerGeometry.totalFrames === totalFrames &&
			rulerGeometry.width === rect.width
		) {
			return;
		}
		// HARD BOUND: cap writes per totalFrames epoch — but only against
		// micro-oscillation. Real resizes (shrink past the pipe border OR
		// grow back after a shrink, |Δ| ≥ 4px) always re-measure: a shrink
		// write converges (guard above no-ops once widths match), and a
		// grow write is what un-compresses lanes after the window expands
		// again (rev2: the shrink-only exemption left stale narrow geometry).
		const widthDelta = rulerGeometry ? Math.abs(rect.width - rulerGeometry.width) : Infinity;
		if (rulerWriteCount >= RULER_WRITE_CAP && widthDelta < 4) {
			if (!rulerCapLogged) {
				rulerCapLogged = true;
				logComponentEndpoint(
					`[TL] ruler-loop pipe=${pipe.id} totalFrames=${totalFrames} width=${Math.round(rect.width)} capped after ${rulerWriteCount} writes`
				);
			}
			return;
		}
		rulerWriteCount += 1;
		rulerGeometry = createFrameGeometry(totalFrames, rect.width);
	}

	$effect(() => {
		if (!rulerElement) return;
		updateRulerGeometry();
		const observer = new ResizeObserver(updateRulerGeometry);
		observer.observe(rulerElement);
		return () => observer.disconnect();
	});

	// Recompute geometry when totalFrames changes
	$effect(() => {
		if (rulerElement) updateRulerGeometry();
	});

	// ── Drag engine ─────────────────────────────────────────────────────────
	type DragState = TemporalDragState & {
		captureElement: HTMLElement;
		pointerId: number;
		startClientX: number;
	};

	// Transient preview state for visual feedback during drag
	let previewDragState = $state<{
		type: 'segment' | 'tag' | 'global' | 'sound';
		id: string;
		segmentId?: string;
		handle?: 'left' | 'right' | 'body';
		startFrame: number;
		endFrame: number;
	} | null>(null);

	// Actual drag state for tracking interaction
	let dragState = $state<DragState | null>(null);

	// Clear a dangling drag on outside click (defensive parity with panel)
	$effect(() => {
		function handler() {
			dragState = null;
		}
		document.addEventListener('click', handler);
		return () => document.removeEventListener('click', handler);
	});

	// Click on the zone pill opens the add-tag menu scoped to THAT zone.
	// The click stops propagation so the panel's document-level "close menus
	// on outside click" handler doesn't immediately close the menu we just
	// opened. A real pill/grip drag still emits a `click` on release;
	// lastPressWasDrag suppresses it so dragging never opens the menu.
	function onZonePillClick(e: MouseEvent, segId: string) {
		e.stopPropagation();
		if (lastPressWasDrag) return;
		onOpenTagMenu(segId, e);
	}

	function getTimeline(p: PipeRow | null | undefined): any {
		if (!p || !Array.isArray(p.elements)) return null;
		return p.elements.find((e: any) => e.tag === 'timeline') ?? null;
	}

	// Derived timeline for the lane template. The wrapper object is
	// deliberate: store mutations push into the SAME timeline object
	// (identity unchanged), and a $derived returning that identical
	// reference does not propagate to the template — the lane kept
	// rendering the pre-mutation segment list (seen in E2E: zone added via
	// modal, lane stayed empty until a window resize forced a re-render).
	// `{ ...t }` mints a fresh identity whenever the pipe shell changes
	// (touchPipeShells on every store mutation), so the lane always
	// re-reads tl.segments current contents.
	let tl = $derived.by(() => {
		const t = getTimeline(pipe);
		return t ? { ...t } : null;
	});
	// Tag lanes for the template, same identity lesson as `tl` above: the
	// keyed lane/pill blocks reuse by lane type / tag id across pipe-shell
	// replacements, so a pill only re-reads tag.prompt when the entry's tag
	// object is genuinely new. Fresh wrapper + tag copies per pipe change
	// make prompt edits show on the pill immediately (E2E: prompt modal
	// confirm left the pill on the type-name fallback until a resize).
	let tagLanes = $derived.by(() =>
		getTagLanes(pipe).map((lane) => ({
			...lane,
			entries: lane.entries.map((e) => ({ tag: { ...e.tag }, seg: e.seg })),
		})),
	);

	// + Zone affordance visibility: hide the button when no free gap fits the
	// creation floor (≈1s at session fps, 8-grid) — a dead modal is worse than
	// no button. With ZERO zones the guided empty state IS the only add-zone
	// affordance (single CTA), so the chrome button stays hidden too —
	// getFreeGaps() reports the whole track as one gap, which used to leak
	// a redundant second button next to the empty state.
	const hasFreeSpace = $derived.by(() => {
		const tl = getTimeline(pipe);
		const segments = tl?.segments ?? [];
		if (segments.length === 0) return false;
		const fpsVal = fps ?? 0;
		return getFreeGaps(segments, pipe?.lengthFrames ?? 0, minZoneSpan(fpsVal)).length > 0;
	});

	// ── Tag lanes (design: one horizontal line per tag TYPE) ───────────────
	// The reference layout groups tags by type across zones: all "Camera"
	// tags (from any zone) share one horizontal lane, placed left→right by
	// their frame ranges. Zones are the single slider rows; lanes are the
	// thin tracks under them. Pure render grouping — the data model is
	// unchanged (tags still live in segment.tags[], ranges stay parented
	// to their zone for drag bounds).
	//
	// LANES PERSIST ON THE SAME LINE: the lane list is anchored to the fixed
	// tag-type order (TagSelectorMenu TAG_TYPES), not to Map insertion order.
	// Every type that has ever been used in THIS pipe keeps its row forever
	// (even with zero pills right now); types not yet used stay hidden and
	// appear in canonical order when first added — so lanes never reorder
	// or jump when tags come and go.
	const LANE_TYPE_ORDER: TagType[] = ['scene', 'camera', 'rotation', 'lighting', 'effect', 'zoom', 'transition'];

	type TagLaneEntry = { tag: TagElement; seg: Segment };
	type TagLane = { type: string; color: string; name: string; entries: TagLaneEntry[] };

	// Types whose lane has ever been shown on THIS pipe stay on their line
	// (rendered faded when empty) — rows only grow, never shrink or shift.
	// Reset when the pipe changes so lanes are per-pipe, not session-wide.
	//
	// FIX (Session-8 freeze): `seenLanes` was a reactive $state Set that
	// getTagLanes BOTH read (lanes.has || seenLanes.has) and wrote
	// (seenLanes.add) while being called from a $derived (legend) AND a
	// {#each} render expression. Writing a tracked Set that the same render
	// pass reads = the busy main-thread freeze class (re-evaluates forever;
	// each tick is cheap so watchdogs miss it) — and it fires ONCE PER PIPE,
	// so Session 8 (6 pipes) pinned the thread while 0-pipe sessions were fine.
	// Making it a PLAIN (non-reactive) Set means getTagLanes' reads/writes are
	// just data, never a reactivity trigger — the loop cannot form.
	let seenLanes = new Set<string>();
	// svelte-ignore state_referenced_locally — intentional: reset lanes when pipe changes
	let seenPipeId = $state<string>(untrack(() => pipe?.id ?? ''));
	// svelte-ignore state_referenced_locally
	if (untrack(() => pipe?.id) !== seenPipeId) {
		seenPipeId = untrack(() => pipe?.id ?? '');
		seenLanes = new Set();
	}

	function getTagLanes(p: PipeRow): TagLane[] {
		const tl = getTimeline(p);
		if (!tl) return [];
		const lanes = new Map<string, TagLane>();
		for (const seg of (tl.segments ?? []) as Segment[]) {
			for (const tag of seg.tags) {
				let lane = lanes.get(tag.tag);
				if (!lane) {
					const spec = TAG_SPECIFICATIONS[tag.tag as TagType];
					lane = {
						type: tag.tag,
						color: spec?.color ?? tag.spec?.color ?? 'var(--accent-color)',
						name: spec?.name ?? tag.spec?.name ?? tag.tag,
						entries: [],
					};
					lanes.set(tag.tag, lane);
				}
				lane.entries.push({ tag, seg });
			}
		}
			// PURE: `getTagLanes` is called from a $derived (legend) AND the
		// {#each} below, so it must have NO $state writes. Persisting seen
		// lane types is a side effect on the seenLanes $state Set; doing it
		// here (during a derived/render pass) re-triggers the reactivity
		// flush every pass → the per-pipe main-thread runaway that pins
		// Session 8 (6 pipes = 6 parallel loops). The persist moved to the
		// $effect just below (runs after render, so it cannot re-trigger).
		// Lane order = canonical tag-type order (issue 8): never first-seen
		// order, so lanes stay in a stable, predictable sequence.
		const types: string[] = LANE_TYPE_ORDER.filter((t) => lanes.has(t) || seenLanes.has(t));
		// Unknown types (e.g. legacy/custom) sort to the end, stable.
		for (const t of lanes.keys()) {
			if (!LANE_TYPE_ORDER.includes(t as TagType)) {
				types.push(t);
			}
		}
		return types.map((t) => {
			const active = lanes.get(t);
			if (active) return active;
			const spec = TAG_SPECIFICATIONS[t as TagType];
			return {
				type: t,
				color: spec?.color ?? 'var(--accent-color)',
				name: spec?.name ?? t,
				entries: [] as TagLaneEntry[],
			};
		});
	}

	function getGlobal(p: PipeRow | null | undefined): any {
		if (!p || !Array.isArray(p.elements)) return null;
		return p.elements.find((e: any) => e.tag === 'global_style') ?? null;
	}

	function getSound(p: PipeRow | null | undefined): any {
		if (!p || !Array.isArray(p.elements)) return null;
		return p.elements.find((e: any) => e.tag === 'sound') ?? null;
	}

	// Persist ever-seen lane types AFTER render (not inside getTagLanes, which
	// is called from a $derived + {#each} and must stay pure). This effect
	// runs post-flush so writing seenLanes cannot re-trigger the derived.
	$effect(() => {
		const tl = getTimeline(pipe);
		if (!tl) return;
		for (const seg of (tl.segments ?? []) as Segment[]) {
			for (const tag of seg.tags) {
				seenLanes.add(tag.tag);
			}
		}
	});

	// ── Ruler legend: color key for the lane system (zone/global + tag types
	//    present in THIS pipe's timeline). Rendered inside the frame-ruler
	//    space so it aligns with the shared coordinate canvas. ─────────────
	let legend = $derived.by(() => {
		const lanes = getTagLanes(pipe);
		if (lanes.length === 0 && !getTimeline(pipe)) return null;
		return {
			zone: 'var(--accent-color)',
			global: '#59B5FF',
			sound: '#F5A623',
			tags: lanes.map((l) => ({ name: l.name, color: l.color })),
		};
	});



	// ── Timeline collapse: per-pipe UI state. Collapsing hides the zone
	//    slider rows + tag lanes, leaving a compact summary header. Per-pipe
	//    (not session-wide) so each section owns its own disclosure state.
	let timelineCollapsed = $state(false);
	// svelte-ignore state_referenced_locally — intentional: reset collapse when pipe changes
	let collapsedPipeId = $state(untrack(() => pipe?.id ?? ''));
	// svelte-ignore state_referenced_locally
	if (untrack(() => pipe?.id) !== collapsedPipeId) {
		collapsedPipeId = untrack(() => pipe?.id ?? '');
		timelineCollapsed = false;
	}
	// Total tag count on this pipe — shown on the collapsed summary line.
	let totalTags = $derived.by(() => {
		const tl = getTimeline(pipe);
		if (!tl) return 0;
		return (tl.segments ?? []).reduce((n: number, s: Segment) => n + s.tags.length, 0);
	});

	// ── Legend fold: a lane label floats over the track. When the FIRST pill
	//    on a lane starts under the label (its left edge crosses the label
	//    width), the text would collide with content — so the label folds to
	//    just its color swatch (a width clamp, not display:none: the text
	//    stays in the DOM so the lane-persistence tests keep reading it, and
	//    it re-expands on hover). Widths are measured live via use:measureLabel.
	const LABEL_CLEARANCE = 12; // px of slack beyond the label's own width
	let legendWidths = $state<Record<string, number>>({});
	/** Svelte action: measure a floating legend chip on mount.
	     Used as `use:measureLabel={id}` → called as measureLabel(node, id). */
	function measureLabel(node: HTMLElement, id: string) {
		legendWidths[id] = node.getBoundingClientRect().width + LABEL_CLEARANCE;
	}
	/** Is a lane's first pill under the floating legend (startPx < chip width)? */
	function laneStartsUnderLegend(startPx: number, id: string): boolean {
		return (legendWidths[id] ?? 0) > 0 && startPx < (legendWidths[id] ?? 0);
	}
	// Does a tag lane's first pill start under that lane's floating legend?
	function tagLaneFolded(lane: { type: string; entries: Array<{ tag: any }> }): boolean {
		if (!rulerGeometry || lane.entries.length === 0) return false;
		return laneStartsUnderLegend(
			frameToPx(lane.entries[0].tag.frameStart, rulerGeometry),
			lane.type
		);
	}

	// Left-grip disambiguation on the seam between two adjacent zones. When the
	// two 10px grip strips overlap on screen (the previous zone's right strip
	// and this zone's left strip share the same px, and whichever element is
	// later in the DOM wins the pointerdown — the grab then "feels random"),
	// the left half of this grip (offsetX < 5px, the side that visually
	// belongs to the PREVIOUS zone's right edge) forwards the drag to that
	// zone's right grip instead. The grab now follows the side you're on.
	function handleLeftGripDown(e: PointerEvent, segIdx: number, seg: Segment) {
		const prev = tl?.segments[segIdx - 1];
		if (
			prev &&
			rulerGeometry &&
			frameToPx(seg.frameStart, rulerGeometry) - frameToPx(prev.frameEnd, rulerGeometry) < 10 &&
			e.offsetX < 5
		) {
			handleElementPointerDown(e, 'segment', prev.id, prev.id, 'right', prev.frameStart, prev.frameEnd);
			return;
		}
		handleElementPointerDown(e, 'segment', seg.id, seg.id, 'left', seg.frameStart, seg.frameEnd);
	}

	// Get preview state for a segment during drag
	function getPreviewSegment(seg: Segment) {
		if (!previewDragState || previewDragState.type !== 'segment' || previewDragState.id !== seg.id) {
			return null;
		}
		return previewDragState;
	}

	// Get preview state for a tag during drag
	function getPreviewTag(tagId: string) {
		if (!previewDragState || previewDragState.type !== 'tag' || previewDragState.id !== tagId) {
			return null;
		}
		return previewDragState;
	}

	// Get preview state for the global range during drag
	function getPreviewGlobal(globalId: string) {
		if (!previewDragState || previewDragState.type !== 'global' || previewDragState.id !== globalId) {
			return null;
		}
		return previewDragState;
	}

	// Get preview state for the sound range during drag
	function getPreviewSound(soundId: string) {
		if (!previewDragState || previewDragState.type !== 'sound' || previewDragState.id !== soundId) {
			return null;
		}
		return previewDragState;
	}

	// Live range for a tag pill: its own direct-drag preview, else — when the
	// PARENT zone is being dragged — the followed position of the tags pinned
	// to that zone's moving edge (the same followZoneEdge math the commit
	// applies), else the tag's stored range. This is what makes the tag pills
	// track the zone edge while the owner drags it.
	function tagPreviewRange(seg: Segment, tag: TagElement) {
		const direct = getPreviewTag(tag.id);
		if (direct && direct.segmentId === seg.id) {
			return { startFrame: direct.startFrame, endFrame: direct.endFrame };
		}
		const zPrev = getPreviewSegment(seg);
		if (zPrev) {
			const followed = followZoneEdge(
				zPrev.handle ?? 'body',
				seg.frameStart,
				seg.frameEnd,
				zPrev.startFrame,
				zPrev.endFrame,
				[tag],
			)[0];
			return { startFrame: followed.frameStart, endFrame: followed.frameEnd };
		}
		return { startFrame: tag.frameStart, endFrame: tag.frameEnd };
	}

	// One pointerdown for every temporal element (segment thumb/body, tag thumb/body, global grips).
	
	// Track whether the last press turned into a real drag (>3px).
	// The browser still emits a `click` after a drag release; without this
	// flag that click would wrongly open the add-tag menu (zone pill) or the
	// prompt-edit modal (tag pill) after dragging.
	let lastPressWasDrag = $state(false);

	function handleElementPointerDown(
		e: PointerEvent,
		type: 'segment' | 'tag' | 'global' | 'sound',
		id: string,
		segmentId: string,
		handle: 'left' | 'right' | 'body',
		startFrame: number,
		endFrame: number
	) {
		e.preventDefault();
		e.stopPropagation();
		lastPressWasDrag = false;

		if (!rulerElement || !rulerGeometry) return;

		const element = e.currentTarget as HTMLElement;
		const rect = rulerElement.getBoundingClientRect();
		const pointerStartFrame = clientXToFrame(e.clientX, rect, rulerGeometry);

		element.setPointerCapture(e.pointerId);

		dragState = {
			type,
			id,
			segmentId,
			handle,
			startFrame,
			endFrame,
			pointerStartFrame,
			captureElement: element,
			pointerId: e.pointerId,
			startClientX: e.clientX
		};

		previewDragState = {
			type,
			id,
			segmentId,
			handle,
			startFrame,
			endFrame
		};
	}

	function handlePointerMove(e: PointerEvent) {
		if (!dragState || !rulerElement || !rulerGeometry) return;
		if (e.pointerId !== dragState.pointerId) return;

		const rect = rulerElement.getBoundingClientRect();
		const pointerFrame = clientXToFrame(e.clientX, rect, rulerGeometry);

		// Single math path for both element types — bounds resolved per type.
		// Capture a non-null local so the closure below keeps the narrowing.
		const d = dragState;
		const seg = d.type === 'tag'
			? getTimeline(pipe)?.segments.find((s: Segment) => s.id === d.segmentId)
			: undefined;
		const bounds: DragBounds = getDragBounds(d, totalFrames, seg);
		let [startFrame, endFrame] = calculateElementDrag(dragState, pointerFrame, bounds);

		// Same-type tags in a zone never overlap: constrain the live preview
		// against the zone's other same-type siblings (slide/clamp resolver).
		if (d.type === 'tag' && seg) {
			const dragged = seg.tags.find((t: TagElement) => t.id === d.id);
			if (dragged) {
				const occupied = seg.tags
					.filter((t: TagElement) => t.tag === dragged.tag && t.id !== dragged.id)
					.map((t: TagElement) => [t.frameStart, t.frameEnd] as [number, number]);
				if (occupied.length > 0) {
					[startFrame, endFrame] = resolveTagDragConflict(
						d.handle ?? 'body',
						[startFrame, endFrame],
						[d.startFrame, d.endFrame],
						occupied,
						bounds
					);
				}
			}
		}
		previewDragState = {
			type: dragState.type,
			id: dragState.id,
			segmentId: dragState.segmentId,
			handle: dragState.handle,
			startFrame,
			endFrame
		};

			// The local-frame pin follows every thumb/body move LIVE: the left
			// thumb tracks the moving start edge, the right thumb the end edge,
			// and a body drag the frame under the cursor. In session-video mode
			// the panel adds this pipe's spliced start back to reach the global
			// playhead (plain composer mode: local == global, offset 0).
			const pinFrame =
				dragState.handle === 'left'
					? startFrame
					: dragState.handle === 'right'
						? endFrame
						: pointerFrame;
		onFrameChange(pinFrame);
	}

	async function handlePointerUp(e: PointerEvent) {
		if (!dragState) return;
		if (e.pointerId !== dragState.pointerId) return;

		// Click-vs-drag guard: a zero-move release is a click, not a drag —
		// skip the (no-op) resize commit so the subsequent `click` event
		// can edit the tag prompt without a swallowed interaction.
		const startClientX = dragState.startClientX;
		const finalPreview = previewDragState;

		try {
			dragState.captureElement.releasePointerCapture(dragState.pointerId);
		} catch (e) {
			// Already released
			swallow('TimelineSection: releasePointerCapture on a settled drag', e);
		}

		dragState = null;

		if (Math.abs(e.clientX - startClientX) < 3) {
			previewDragState = null;
			return;
		}
		// A real drag happened (>3px). Flag it so the subsequent `click` on
		// the zone pill is not read as an add-tag press and the click on the
		// tag pill is not read as a prompt-edit press.
		lastPressWasDrag = true;

		// Commit to THIS section's pipe, never another pipe: each pipe renders
		// its own section, so the drag that started on pipe N must resize pipe N.
		if (!finalPreview || !sessionId || !pipe) {
			previewDragState = null;
			return;
		}

		if (finalPreview.type === 'segment') {
			const result = await resizeSegmentAction(
				sessionId,
				pipe.id,
				finalPreview.id,
				finalPreview.startFrame,
				finalPreview.endFrame
			);
			if (result.errors.length) {
				console.error('[TimelineSection] resizeSegment:', result.errors);
			}
		}

		if (finalPreview.type === 'tag') {
			const result = await resizeTagElementAction(
				sessionId,
				pipe.id,
				finalPreview.segmentId!,
				finalPreview.id,
				finalPreview.startFrame,
				finalPreview.endFrame
			);
			if (result.errors.length) {
				console.error('[TimelineSection] resizeTag:', result.errors);
			}
		}

		if (finalPreview.type === 'global') {
			const result = await updateGlobalRangeAction(
				sessionId,
				pipe.id,
				finalPreview.id,
				finalPreview.startFrame,
				finalPreview.endFrame
			);
			if (result.errors.length) {
				console.error('[TimelineSection] updateGlobalRange:', result.errors);
			}
		}

		if (finalPreview.type === 'sound') {
			const result = await updateSoundRangeAction(
				sessionId,
				pipe.id,
				finalPreview.id,
				finalPreview.startFrame,
				finalPreview.endFrame
			);
			if (result.errors.length) {
				console.error('[TimelineSection] updateSoundRange:', result.errors);
			}
		}

		previewDragState = null;
	}
</script>

<!-- ═══ TIMELINE AREA: single frame coordinate canvas + chrome column ═══ -->
<div class="timeline-area">
	<div class="timeline-coordinate" bind:this={rulerElement}>
		<div class="timeline-ruler">
			<FrameRuler
				{totalFrames}
				selectedFrame={selectedFrame ?? 0}
				geometry={rulerGeometry}
				legend={legend}
				fps={fps}
				onframeSelect={(f) => onFrameChange(f + pipeStart)}
			/>
		</div>

		<!-- ═══ GLOBAL LANES (in coordinate space) ═══ -->
		{#each [getGlobal(pipe)] as global}
			{#if global}
				<div class="global-lane" style="--lane-color: #59B5FF;">
					{#if rulerGeometry}
						{@const gPrev = getPreviewGlobal(global.id)}
						{@const gStart = gPrev?.startFrame ?? global.frameStart ?? 0}
						{@const gEnd = gPrev?.endFrame ?? global.frameEnd ?? totalFrames - 1}
						{@const gText = (global.prompt ?? global.value ?? '').trim()}
						<div
							class="pill" class:disabled={!global.enabled}
							style="left: {frameToPx(gStart, rulerGeometry)}px; width: {rangeWidthPx(gStart, gEnd, rulerGeometry)}px;"
							role="button" tabindex="0"
							title="Global: {gStart}–{gEnd} · click to edit prompt{gText ? ' · “' + gText + '”' : ''}"
							onclick={() => { if (lastPressWasDrag) return; onEditGlobalPrompt(global); }}
							onkeydown={(e) => e.key === 'Enter' && !lastPressWasDrag && onEditGlobalPrompt(global)}
							onpointerdown={(e) => handleElementPointerDown(e, 'global', global.id, global.id, 'body', global.frameStart ?? 0, global.frameEnd ?? totalFrames - 1)}
							onpointermove={handlePointerMove}
							onpointerup={handlePointerUp}>
								<span class="pill-label">Global</span>
								{#if gText}<span class="pill-text">{gText}</span>{/if}
								<button
									class="pill-toggle"
									onpointerdown={(e) => e.stopPropagation()}
									onclick={(e) => { e.stopPropagation(); onToggleGlobal(global.id); }}
									title={global.enabled ? 'Disable global' : 'Enable global'}>
									{#if global.enabled}◉{:else}○{/if}
								</button>
								<button
									class="pill-del"
									onpointerdown={(e) => e.stopPropagation()}
									onclick={(e) => { e.stopPropagation(); onRemoveGlobal(global.id); }}
									title="Remove global">×</button>
								<div
									class="pill-grip pill-grip-left"
									style="left: 0;"
									onpointerdown={(e) => handleElementPointerDown(e, 'global', global.id, global.id, 'left', global.frameStart ?? 0, global.frameEnd ?? totalFrames - 1)}
									onpointermove={handlePointerMove}
									onpointerup={handlePointerUp}
									role="slider" aria-orientation="horizontal" tabindex="0"
									aria-valuemin={0} aria-valuemax={totalFrames - 1}
									aria-valuenow={gStart}
									title="Drag to resize global range start"></div>
								<div
									class="pill-grip pill-grip-right"
									style="left: 100%;"
									onpointerdown={(e) => handleElementPointerDown(e, 'global', global.id, global.id, 'right', global.frameStart ?? 0, global.frameEnd ?? totalFrames - 1)}
									onpointermove={handlePointerMove}
									onpointerup={handlePointerUp}
									role="slider" aria-orientation="horizontal" tabindex="0"
									aria-valuemin={0} aria-valuemax={totalFrames - 1}
									aria-valuenow={gEnd}
									title="Drag to resize global range end"></div>
						</div>
					{/if}
				</div>
				{/if}
			{/each}

			<!-- ═══ SOUND LANE (global-alike, in coordinate space) ═══ -->
			{#each [getSound(pipe)] as sound}
				{#if sound}
					<div class="global-lane" style="--lane-color: #F5A623;">
						{#if rulerGeometry}
							{@const sPrev = getPreviewSound(sound.id)}
							{@const sStart = sPrev?.startFrame ?? sound.frameStart ?? 0}
							{@const sEnd = sPrev?.endFrame ?? sound.frameEnd ?? totalFrames - 1}
							{@const sText = (sound.prompt ?? '').trim()}
							<div
								class="pill" class:disabled={!sound.enabled}
								style="left: {frameToPx(sStart, rulerGeometry)}px; width: {rangeWidthPx(sStart, sEnd, rulerGeometry)}px;"
								role="button" tabindex="0"
								title="Sound: {sStart}–{sEnd} · click to edit prompt{sText ? ' · “' + sText + '”' : ''}"
								onclick={() => { if (lastPressWasDrag) return; onEditSoundPrompt(sound); }}
								onkeydown={(e) => e.key === 'Enter' && !lastPressWasDrag && onEditSoundPrompt(sound)}
								onpointerdown={(e) => handleElementPointerDown(e, 'sound', sound.id, sound.id, 'body', sound.frameStart ?? 0, sound.frameEnd ?? totalFrames - 1)}
								onpointermove={handlePointerMove}
								onpointerup={handlePointerUp}>
								<span class="pill-label"><ChromeIcon id="music" size={14} /> Sound</span>
								{#if sText}<span class="pill-text">{sText}</span>{/if}
								<button
									class="pill-toggle"
									onpointerdown={(e) => e.stopPropagation()}
									onclick={(e) => { e.stopPropagation(); onToggleSound(sound.id); }}
									title={sound.enabled ? 'Disable sound' : 'Enable sound'}>
									{#if sound.enabled}◉{:else}○{/if}
								</button>
								<button
									class="pill-del"
									onpointerdown={(e) => e.stopPropagation()}
									onclick={(e) => { e.stopPropagation(); onRemoveSound(sound.id); }}
									title="Remove sound">×</button>
								<div
									class="pill-grip pill-grip-left"
									style="left: 0;"
									onpointerdown={(e) => handleElementPointerDown(e, 'sound', sound.id, sound.id, 'left', sound.frameStart ?? 0, sound.frameEnd ?? totalFrames - 1)}
									onpointermove={handlePointerMove}
									onpointerup={handlePointerUp}
									role="slider" aria-orientation="horizontal" tabindex="0"
									aria-valuemin={0} aria-valuemax={totalFrames - 1}
									aria-valuenow={sStart}
									title="Drag to resize sound range start"></div>
								<div
									class="pill-grip pill-grip-right"
									style="left: 100%;"
									onpointerdown={(e) => handleElementPointerDown(e, 'sound', sound.id, sound.id, 'right', sound.frameStart ?? 0, sound.frameEnd ?? totalFrames - 1)}
									onpointermove={handlePointerMove}
									onpointerup={handlePointerUp}
									role="slider" aria-orientation="horizontal" tabindex="0"
									aria-valuemin={0} aria-valuemax={totalFrames - 1}
									aria-valuenow={sEnd}
									title="Drag to resize sound range end"></div>
						</div>
					{/if}
				</div>
				{/if}
			{/each}

			<!-- ═══ TIMELINE LANE (in coordinate space) ═══ -->
		<div class="timeline-lane">
				{#if tl}
					<!-- ═══ TIMELINE HEADER: collapse chevron + zone/pill summary ═══
						 Collapsed view: one compact line instead of all the
						 zone rows + tag lanes. -->
					<div class="timeline-header" role="button" tabindex="0"
						class:open={!timelineCollapsed}
						onclick={() => timelineCollapsed = !timelineCollapsed}
						onkeydown={(e) => e.key === 'Enter' && (timelineCollapsed = !timelineCollapsed)}>
						<span class="tl-chevron">{timelineCollapsed ? '▸' : '▾'}</span>
						<span class="tl-title">Timeline</span>
						<span class="tl-summary">
							{tl.segments.length} zone{(tl.segments.length !== 1 ? 's' : '')} · {totalTags} tag{(totalTags !== 1 ? 's' : '')}
						</span>
					</div>

					{#if !timelineCollapsed}
						<!-- ═══ ZONES: one shared lane — every zone pill sits on the same
						     horizontal line, placed left→right by frame range (like the
						     tag lanes below). Body drags move a zone; the round grips
						     resize it. Clicking a pill opens the tag menu scoped to
						     THAT zone; its × button (pill hover) deletes it. -->
						<!-- With zero zones the empty lane band + faded tag lanes are
						     dead space: the guided empty state below previews the shape
						     instead. (Lanes reappear the moment the first zone exists.) -->
						{#if tl.segments.length > 0}
						<div class="segment-lane">
							{#if rulerGeometry}
								{#each tl.segments as seg, segIdx (seg.id)}
									{@const sPrev = getPreviewSegment(seg)}
									{@const sStart = sPrev?.startFrame ?? seg.frameStart}
									{@const sEnd = sPrev?.endFrame ?? seg.frameEnd}
									<div
										class="segment-body"
										style="left: {frameToPx(sStart, rulerGeometry)}px; width: {rangeWidthPx(sStart, sEnd, rulerGeometry)}px;"
										onpointerdown={(e) => handleElementPointerDown(e, 'segment', seg.id, seg.id, 'body', seg.frameStart, seg.frameEnd)}
										onpointermove={handlePointerMove}
										onpointerup={handlePointerUp}
										role="button" tabindex="0"
										aria-label="Zone {segIdx + 1}, frames {sStart}–{sEnd}. Click to add a tag."
										title="Click to add a tag to Zone {segIdx + 1}"
										onclick={(e) => { e.stopPropagation(); onZonePillClick(e, seg.id); }}
										onkeydown={(e) => e.key === 'Enter' && onOpenTagMenu(seg.id, e as unknown as MouseEvent)}>
										<!-- Range readout, right-aligned: the Z-n remark is
										     redundant once the lane + ruler are visible. -->
										<span class="seg-label">{sStart}–{sEnd}</span>
										<button
											class="btn-icon-sm btn-del-sm seg-del"
											onpointerdown={(e) => e.stopPropagation()}
											onclick={(e) => { e.stopPropagation(); onDeleteSegment(seg.id); }}
											title={seg.tags.length > 0 ? `Delete zone ${segIdx + 1} and its ${seg.tags.length} tag${seg.tags.length !== 1 ? 's' : ''}` : `Delete zone ${segIdx + 1}`}>
											×{#if seg.tags.length > 0}<span class="seg-del-count">{seg.tags.length}</span>{/if}
										</button>
									</div>
									<div
										class="segment-handle segment-handle-left"
										style="left: {frameToPx(sStart, rulerGeometry)}px;"
										onpointerdown={(e) => handleLeftGripDown(e, segIdx, seg)}
										onpointermove={handlePointerMove}
										onpointerup={handlePointerUp}
										role="slider" aria-orientation="horizontal" tabindex="0"
										aria-valuemin={0} aria-valuemax={totalFrames - 1}
										aria-valuenow={sStart}
										title="Drag to resize zone start">
									</div>
									<div
										class="segment-handle segment-handle-right"
										style="left: {frameToPx(sEnd, rulerGeometry)}px;"
										onpointerdown={(e) => handleElementPointerDown(e, 'segment', seg.id, seg.id, 'right', seg.frameStart, seg.frameEnd)}
										onpointermove={handlePointerMove}
										onpointerup={handlePointerUp}
										role="slider" aria-orientation="horizontal" tabindex="0"
										aria-valuemin={0} aria-valuemax={totalFrames - 1}
										aria-valuenow={sEnd}
										title="Drag to resize zone end">
									</div>
								{/each}
							{/if}
						</div>
						{/if}

						<!-- ═══ TAG LANES: one line per tag TYPE across all zones ═══
							 Each tag type gets its own horizontal lane; every pill of
							 that type (from any zone) sits on the same line, placed
							 left→right by frame range. Body drags move the pill;
							 the round grips on its edges resize start/end within
							 the parent zone (8-grid snap). -->
						{#each tagLanes as lane (lane.type)}
							<div class="tag-lane" class:empty={lane.entries.length === 0} style="--lane-color: {lane.color};">
								<div class="tag-lane-track">
									<span class="tag-lane-label" use:measureLabel={lane.type} class:folded={tagLaneFolded(lane)} style="--lane-color: {lane.color};">{lane.name}</span>
									{#if rulerGeometry}
										{#each lane.entries as entry (entry.tag.id)}
											{@const tag = entry.tag}
											{@const seg = entry.seg}
											{@const zoneIndex = tl.segments.indexOf(seg) + 1}
											<div
												class="tag-body"
												style="left: {frameToPx(tagPreviewRange(seg, tag).startFrame, rulerGeometry)}px; width: {rangeWidthPx(tagPreviewRange(seg, tag).startFrame, tagPreviewRange(seg, tag).endFrame, rulerGeometry)}px; --tag-color: {tag.spec?.color};"
												role="button"
												tabindex="0"
												title="{tag.spec?.name}: {tag.frameStart}–{tag.frameEnd} · Zone {zoneIndex}{tag.prompt ? ' · \u201c' + tag.prompt + '\u201d' : ''} · Drag to move, grips to resize, click to edit prompt"
												onclick={() => { if (lastPressWasDrag) return; onEditTagPrompt(seg, tag); }}
												onkeydown={(e) => e.key === 'Enter' && !lastPressWasDrag && onEditTagPrompt(seg, tag)}
												onpointerdown={(e) => handleElementPointerDown(e, 'tag', tag.id, seg.id, 'body', tag.frameStart, tag.frameEnd)}
												onpointermove={handlePointerMove}
												onpointerup={handlePointerUp}>
												<span class="tag-pill-prompt">{tag.prompt ?? tag.spec?.name}</span>
												<button
													class="btn-del-tag"
													// The parent .tag-body's onpointerdown calls preventDefault()
													// (to prevent text selection during drag), which suppresses the
													// native click event on children. Stopping propagation here
													// keeps the drag handler from running on this button so its
													// onclick still fires.
													onpointerdown={(e) => e.stopPropagation()}
													onclick={(e) => { e.stopPropagation(); onRemoveTag(seg.id, tag.id); }}
													title="Remove tag">×</button>
												<div
													class="tag-handle tag-handle-left"
													style="left: 0;"
													onpointerdown={(e) => handleElementPointerDown(e, 'tag', tag.id, seg.id, 'left', tag.frameStart, tag.frameEnd)}
													onpointermove={handlePointerMove}
													onpointerup={handlePointerUp}
													role="slider" aria-orientation="horizontal" tabindex="0"
													aria-valuemin={seg.frameStart} aria-valuemax={seg.frameEnd}
													aria-valuenow={tagPreviewRange(seg, tag).startFrame}
													title="Drag to resize tag start"></div>
												<div
													class="tag-handle tag-handle-right"
													style="left: 100%;"
													onpointerdown={(e) => handleElementPointerDown(e, 'tag', tag.id, seg.id, 'right', tag.frameStart, tag.frameEnd)}
													onpointermove={handlePointerMove}
													onpointerup={handlePointerUp}
													role="slider" aria-orientation="horizontal" tabindex="0"
													aria-valuemin={seg.frameStart} aria-valuemax={seg.frameEnd}
													aria-valuenow={tagPreviewRange(seg, tag).endFrame}
													title="Drag to resize tag end"></div>
											</div>
										{/each}
									{/if}
								</div>
							</div>
						{/each}

							<!-- + Zone affordance: opens the modal with a picker of
						     every free gap (before/between/after zones). Hidden when
						     no gap fits the creation floor — the empty placeholder
						     covers the first-zone case. -->
						{#if hasFreeSpace}
						<div class="segment-chrome segment-chrome-append">
							<button
									class="btn-add-zone"
									onclick={onAddSegment}
									onkeydown={(e) => e.key === 'Enter' && onAddSegment()}
									title="Add a zone into any free space">+ Zone</button>
						</div>
						{/if}

						<!-- No zones yet (no timeline, or empty timeline).
						     GUIDED EMPTY STATE: instead of a bare dashed box, show the
						     shape that WILL appear (a ghost zone pill + a ghost tag pill)
						     and one line of plain-language explanation. The whole area
						     is the single CTA — the + Zone chrome row is hidden while it's
						     up so there's never two "add" affordances competing.
						     E2E contract preserved: .seg-empty.full-width, "Add first zone". -->
						{#if (tl.segments.length ?? 0) === 0}
							<div class="seg-empty full-width zone-empty" onclick={onAddSegment} role="button" tabindex="0"
								onkeydown={(e) => e.key === 'Enter' && onAddSegment()}>
								<span class="zone-empty-preview" aria-hidden="true">
									<span class="zone-empty-zone">
										<span class="zone-empty-badge">Z1</span>
										<span class="zone-empty-range">0–{totalFrames - 1}</span>
									</span>
									<span class="zone-empty-tag">{APP_CONSTANTS.strings.zonesEmptyGhostTag}</span>
								</span>
								<span class="zone-empty-copy">
									<strong>+ {APP_CONSTANTS.strings.zonesEmptyCta}</strong>
									<span class="zone-empty-hint">{APP_CONSTANTS.strings.zonesEmptyHint}</span>
								</span>
							</div>
						{/if}
					{/if}
				{/if}
		</div>

	<!-- ═══ [+] BUTTON (chrome column, outside coordinate space) ═══
		     Per-pipe visibility: hidden when the pipe already owns BOTH
		     addable track types (Timeline + Global) — the menu would be empty. -->
		<div class="timeline-actions">
			{#if showAddTrack}
				<button
					class="btn-add-track"
					onclick={(e) => { e.stopPropagation(); onAddTrack(e); }}
					title="Add track">
					+
				</button>
			{/if}
		</div>
	</div>
</div>


