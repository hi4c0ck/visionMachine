<script lang="ts">
	import { untrack } from 'svelte';
	import type { SessionData, PipeRow, TagType, PipeKeyframe, TagElement, Segment, ComposerFocus, ModelSpec, GlobalElement, SoundElement, ResolutionPreset, Orientation } from '$types';
	import { effectiveTargetDims, targetDimsLabel } from '$types';
	import { effectiveMediaMode } from '$lib/settings';
	import KeyframeModal from './ComposerModals/KeyframeModal.svelte';
	import SubjectRefModal from './ComposerModals/SubjectRefModal.svelte';
	import SegmentModal from './ComposerModals/SegmentModal.svelte';
	import PipeLengthModal from './ComposerModals/PipeLengthModal.svelte';
	import GlobalPromptModal from './ComposerModals/GlobalPromptModal.svelte';
	import TagPromptModal from './ComposerModals/TagPromptModal.svelte';
	import AddTrackMenu from './ComposerMenus/AddTrackMenu.svelte';
	import TagSelectorMenu from './ComposerMenus/TagSelectorMenu.svelte';
	import PipeHeader from './ComposerRows/PipeHeader.svelte';
	import KeyframesRow from './ComposerRows/KeyframesRow.svelte';
	import SubjectRefsRow from './ComposerRows/SubjectRefsRow.svelte';
	import TimelineSection from './ComposerTimeline/TimelineSection.svelte';
	import ConfirmDeleteModal from './ConfirmDeleteModal.svelte';
	import { getFreeGaps, getMaxFrames, minZoneSpan, type FreeGap, placeTagInZone, evenSplitZone } from '$lib/frameMath';
	import { getVisibleKeyframeSlots, isKeyframeConfigured } from '$lib/keyframeSlots';
	import {
		addPipe as addPipeAction,
		removePipe as removePipeAction,
		removeKeyframe as removeKeyframeAction,
		addGlobalElement as addGlobalElementAction,
		toggleGlobalElement as toggleGlobalElementAction,
		removeGlobalElement as removeGlobalElementAction,
		updateGlobalPrompt as updateGlobalPromptAction,
		addSoundElement as addSoundElementAction,
		toggleSoundElement as toggleSoundElementAction,
		removeSoundElement as removeSoundElementAction,
		updateSoundPrompt as updateSoundPromptAction,
		addTimelineElement as addTimelineElementAction,
		addSegment as addSegmentAction,
		removeSegment as removeSegmentAction,
		resizeSegment as resizeSegmentAction,
		addTagElement as addTagElementAction,
		removeTagElement as removeTagElementAction,
		resizeTagElement as resizeTagElementAction,
		updateTagPrompt as updateTagPromptAction,
		removeSubjectRef as removeSubjectRefAction,
		movePipe as movePipeAction,
		duplicatePipe as duplicatePipeAction,
		setPipeLength as setPipeLengthAction,
		setMediaMode as setMediaModeAction,
		queueRefRegen as queueRefRegenAction,
		clearRefRegen as clearRefRegenAction,
		addKeyframe as addKeyframeAction,
		addSubjectRef as addSubjectRefAction,
	} from '$lib/composerStore';
import { flashToast } from '$lib/flashToast';
import { imageFilesFromTransfer, fileToDataUri } from '$lib/localImage';

	let {
			session,
			totalFrames: propTotalFrames = 241,
			selectedFrame,
			playheadPipeIdx = null,
			activePipeIdx = $bindable(null),
			focus = $bindable({ level: 'project' } as ComposerFocus),
			onframechange,
			brokenRefs,
			workingRefs,
			onRefSaved,
			videoModel = null,
			onmediamodechange,
			localFrameForPipe = null,
			pipeStartForPipe = null,
		} = $props<{
			session?: SessionData;
			totalFrames?: number;
			selectedFrame?: number;
			/** Scroll-only follow target: the pipe owning the global playhead
			 *  (session-video mode). Drives scrollIntoView WITHOUT changing
			 *  activePipeIdx/focus, so scrubbing never cascades a media re-eval. */
			playheadPipeIdx?: number | null;
			activePipeIdx?: number | null;
			/** Context-sensitive tool-panel focus. The panel is the source of
			 * truth for what the user has selected in the composer; the tool
			 * panel renders one inspector per level. */
			focus?: ComposerFocus;
			onframechange?: (frame: number) => void;
			/** Broken reference ids (D5), keyed `${pipeId}:${refId}` — chips are red-out. */
			brokenRefs?: Set<string>;
			/** Live "in-queue / generating" refs, keyed `${pipeId}:${refId}` — the
			 * chip dot shows a working cue (is my generation moving?). */
			workingRefs?: Set<string>;
			/** A keyframe/subject reference was just saved → re-validate its URL. */
			onRefSaved?: (pipeId: string, refId: string) => void;
			/** The configured video model spec — drives the pipe-level media-mode
			 * UI (keyframes ⇄ reference row visibility). null = unknown → both rows. */
			videoModel?: ModelSpec | null;
			/** Persist a pipe media-mode switch (composerStore.setMediaMode). */
			onmediamodechange?: (pipeId: string, mode: 'keyframes' | 'reference') => void;
			/**
			 * Session-video mode: convert the global session-video playhead to a
			 * pipe's local ruler frame (offset by the pipe's start in the spliced
			 * timeline). null = plain composer mode — each ruler takes the shared
			 * selectedFrame as-is.
			 */
			localFrameForPipe?: ((pipeIdx: number) => number) | null;
			/**
			 * Session-video mode: this pipe's raw spliced start (no clamping),
			 * so a local-frame write-back (ruler click / element drag) converts
			 * back to the GLOBAL playhead. 0 in plain composer mode.
			 */
			pipeStartForPipe?: ((pipeIdx: number) => number) | null;
		}>();

	const MAX_KEYFRAMES = 3;
	const MAX_SUBJECT_REFS = 5;
	const DEFAULT_FRAME_COUNT = 241;

	// ── Media mode (docs/agnes-model-catalog.md, Q7) ──────────────────────────────
	// Per-pipe row visibility is driven by the configured video model's media
	// capabilities: unknown / dual / shared-array models keep BOTH rows; on
	// exclusive models both rows stay available too (the toggle below decides
	// which kind ships) unless the lock is 'text' (a text-mode pipe has no
	// media at all).
	//
	// The stored pipe.mediaMode is a USER LOCK: it stays highlighted on the
	// toggle even when the model would cross-fall, and the effective wire mode
	// (effectiveMediaMode — the content-aware resolution the engine ships on
	// deploy) decides what actually sends. Rows are NEVER hidden on a lock
	// switch (the old XOR hid the "other" filled row, which read as a
	// keyframes/subjects conflict); on a single-kind model the unsupported
	// kind's row is hidden because it has no wire slot.
	function mediaState(pipe: PipeRow): {
		showKf: boolean;
		showSubjects: boolean;
		showToggle: boolean;
		effMode: 'keyframes' | 'reference' | 'text';
		/** The stored lock, independent of model capabilities — the toggle's source of truth. */
		locked: 'keyframes' | 'reference' | 'text';
		/** Effective wire mode will cross-fall away from the lock (deploy runs the other kind or text). */
		downgraded: boolean;
		/** Exclusive model with BOTH rows filled: only the locked kind ships — surface the note. */
		exclusiveBothFilled: boolean;
	} {
		const media = videoModel?.media;
		const locked: 'keyframes' | 'reference' | 'text' =
			pipe.mediaMode === 'reference'
				? 'reference'
				: pipe.mediaMode === 'text'
					? 'text'
					: 'keyframes';
		if (!media || media.modes.length === 0 || media.dual || media.sharedArray) {
			// S9: a text lock hides both media rows on any model class
			// (dynamic row visibility); the toggle appears as the escape
			// hatch back to a media kind.
			const textLocked = locked === 'text';
			return {
				showKf: !textLocked,
				showSubjects: !textLocked,
				showToggle: textLocked,
				effMode: locked,
				locked,
				downgraded: false,
				exclusiveBothFilled: false,
			};
		}
		const eff = effectiveMediaMode(pipe, media);
		const effMode: 'keyframes' | 'reference' | 'text' =
			eff === 'keyframe' ? 'keyframes' : eff;
		// Both media rows stay available (no keyframes/subjects conflict):
		// a lock switch or the empty-pipe cross-fall never hides a filled row.
		// Visibility follows the kinds the MODEL supports — a single-kind
		// model has no wire slot for the other row, so only it hides.
		const supportsKf = media.modes.includes('keyframes');
		const supportsRefs = media.modes.includes('reference');
		// Exclusive model + both rows filled: the engine ships only the
		// locked kind (effectiveMediaMode cross-falls only when the locked
		// kind is EMPTY), so the other row's media is kept locally but not
		// sent — an honest note instead of a silent drop.
		const exclusiveBothFilled =
			media.modes.length > 1 &&
			(pipe.keyframes?.length ?? 0) > 0 &&
			(pipe.subjectReferences?.length ?? 0) > 0;
		return {
			showKf: locked !== 'text' && supportsKf,
			showSubjects: locked !== 'text' && supportsRefs,
			// Text-locked pipes always get the toggle (escape hatch) even on
			// single-mode models; so does a lock the model doesn't support
			// (a text-only model defaulting to the 'keyframes' lock).
			showToggle:
				media.modes.length > 1 ||
				locked === 'text' ||
				(!supportsKf && locked === 'keyframes') ||
				(!supportsRefs && locked === 'reference'),
			effMode,
			locked,
			downgraded: effMode !== locked,
			exclusiveBothFilled,
		};
	}


	async function handleMediaModeChange(pipe: PipeRow, mode: 'keyframes' | 'reference' | 'text') {
		if (!session?.id) return;
		const result = await setMediaModeAction(session.id, pipe.id, mode);
		if (result.errors.length > 0) flashToast(`Failed to set media mode: ${result.errors.join(', ')}`);
	}

	// ── Derived state ──────────────────────────────────────────────────────────
	let pipes = $derived(session?.pipes ?? []);
	// Resolution cap (8n+1) the pipe length can grow to.
	let maxPipeFrames = $derived(getMaxFrames(session?.resolution ?? '720p'));
	// Read-time clamped pipe lookup. Deriveds evaluate DURING the render
	// pass, before any clamping $effect runs, so a stale/out-of-range
	// activePipeIdx (session switch, pipe removal) must never become
	// pipes[staleIdx] → getTimeline(undefined) → "Cannot read properties
	// of undefined (reading 'elements')". All render-path reads use this.
	const activePipe = $derived(
		activePipeIdx !== null && activePipeIdx >= 0 && activePipeIdx < pipes.length
			? pipes[activePipeIdx]
			: null
	);
	let totalFrames = $derived(
		pipes.length > 0
			? ((activePipe ?? pipes[0])?.lengthFrames ?? DEFAULT_FRAME_COUNT)
			: (propTotalFrames ?? DEFAULT_FRAME_COUNT)
	);
	// Scene aspect ratio (width:height) from the session's resolution preset
	// + orientation — the keyframe/subject-ref chip thumbnails carry it so
	// each chip previews at the same shape as the generated frame.
	const sceneAspect = $derived.by((): string => {
		const res = (session?.resolution ?? '720p') as ResolutionPreset;
		const ori = (session?.orientation ?? 'horizontal') as Orientation;
		// 0012: the effective target (custom W×H when set, else the preset dims).
		const dims = effectiveTargetDims(res, ori, session?.customWidth, session?.customHeight);
		return `${dims.width} / ${dims.height}`;
	});

	// 0012: the session target-size label shown at every pipe header (W×H ·
	// ratio), reflecting the custom override when set.
	const sessionTargetLabel = $derived.by((): string | null => {
		if (!session) return null;
		const res = (session.resolution ?? '720p') as ResolutionPreset;
		const ori = (session.orientation ?? 'horizontal') as Orientation;
		return targetDimsLabel(res, ori, session.customWidth, session.customHeight);
	});

	// ── UI state ─────────────────────────────────────────────────────────────
	// Clamp activePipeIdx when pipes shrink (removals) — prevents stale index
	$effect(() => {
		if (activePipeIdx !== null && activePipeIdx >= pipes.length) {
			activePipeIdx = null;
		}
	});

	// ── Auto-scroll: keep the composer column following the top-panel playhead.
	//    Sweeping the session video (or stepping frames) makes Workspace set
	//    activePipeIdx to the pipe the frame lands in — that pipe becomes
	//    `.pipe.active`. When a pipe is focused it must be visible, so we
	//    scroll the active pipe's element into view. block:'nearest' only
	//    scrolls the minimum needed, so a pipe that is already on screen is
	//    a no-op (manual clicks on a visible pipe never jump the view).
	//    The map is keyed by pipe index: when {#each} recreates a pipe's
	//    element the action re-runs and overwrites the entry, so no
	//    per-element cleanup is needed (component-level onDestroy below
	//    drops the whole map on unmount).
	const pipeEls = new Map<number, HTMLElement>();
	function pipeEl(node: HTMLElement, idx: number) {
		pipeEls.set(idx, node);
	}
	$effect(() => {
		if (activePipeIdx === null) return;
		pipeEls.get(activePipeIdx)?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
	});
	// Follow the global playhead: as the session-video carousel sweeps across
	// pipe boundaries, scroll the owning pipe into view so the composer tracks
	// the frame pins. Keys ONLY on playheadPipeIdx (changes at pipe boundaries,
	// not per frame) and never writes activePipeIdx — restoring the scroll hook
	// without reviving the per-tick mediaActive cascade.
	$effect(() => {
		if (playheadPipeIdx === null) return;
		pipeEls.get(playheadPipeIdx)?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
	});

	// ── Focus for the context-sensitive tool panel ─────────────────────────
	// Previous pipe in timeline order (for the slot-1 "use last frame" feature).
	const prevPipe = $derived(
		activePipe
			? (pipes.find((p: PipeRow) => p.orderIndex === activePipe.orderIndex - 1) ?? null)
			: null,
	);
	// (clicking a pipe, opening any of its modals/menus) focuses that pipe;
	// while a tag-prompt edit is in flight the focus refines to that tag.
	// Segment-level focus happens on segment add/edit (SegmentModal open).
	$effect(() => {
		if (activePipeIdx === null) {
			focus = { level: 'session', id: session?.id ?? '' };
			return;
		}
		const pipe = activePipe;
		if (!pipe) {
			focus = { level: 'session', id: session?.id ?? '' };
			return;
		}
		if (showTagPromptModal && editingTagId) {
			focus = { level: 'tag', pipeId: pipe.id, segmentId: editingSegmentId, tagId: editingTagId };
		} else if (showSegmentModal) {
			// Segment being created — focus the segment level so the inspector
			// shows pipe + segment context while the modal is up.
			focus = { level: 'pipe', pipeId: pipe.id };
		} else {
			focus = { level: 'pipe', pipeId: pipe.id };
		}
	});

	// ── Modal open-state (field state now lives in the ComposerModals components) ──
	// Keyframe modal
	let showKeyframeModal = $state(false);
	let editingKeyframeSlot = $state<number | null>(null);

	// Subject reference modal
	let showSubjectRefModal = $state(false);
	let editingSubjectRefId = $state<string | null>(null);

	// Segment modal — panel keeps the pre-seed start/end (handleAddSegment computes them)
	let showSegmentModal = $state(false);
	let segStart = $state(0);
	let segEnd = $state(8);
	// Free gaps the "+ Zone" modal can target — a zone may be placed in any of
	// them (before/between/after existing zones), not just the first one.
	let segGaps = $state<FreeGap[]>([]);

	// Pipe length editor modal (frames ↔ seconds, with trim preview).
	let showPipeLengthModal = $state(false);
	// Live preview of what would be trimmed when the pipe shrinks to
	// `pendingPipeLength` (recomputed as the user types in the modal).
	let pendingPipeLength = $state(0);
	let pendingPipeIdx = $state(0);
	// S1: pipe-remove confirm — idx into `pipes` awaiting confirmation.
	let pendingRemovePipeIdx = $state<number | null>(null);
	let pendingRemovePipe = $derived(
		pendingRemovePipeIdx != null ? (pipes[pendingRemovePipeIdx] ?? null) : null,
	);
	// Stable item identity for ConfirmDeleteModal (see Workspace).
	const pendingRemovePipeItem = $derived(
		pendingRemovePipe
			? { kind: 'pipe', name: pendingRemovePipe.name || `Pipe ${pendingRemovePipeIdx! + 1}` }
			: null,
	);

	// S8: Delete key removes the active pipe (via the typed-name confirm
	// modal). Window-level because ComposerPanel only mounts on the pipes
	// tab; yields while the confirm modal owns the keyboard or while typing.
	$effect(() => {
		function onKey(e: KeyboardEvent) {
			if (e.key !== 'Delete' || e.ctrlKey || e.metaKey || e.altKey) return;
			if (pendingRemovePipeIdx !== null) return; // confirm modal owns the keyboard
			const t = e.target as HTMLElement | null;
			if (
				t &&
				(t.tagName === 'INPUT' ||
					t.tagName === 'TEXTAREA' ||
					t.tagName === 'SELECT' ||
					t.isContentEditable)
			)
				return;
			const idx = activePipeIdx;
			if (idx === null || idx === undefined) return;
			e.preventDefault();
			void handleRemovePipe(idx);
		}
		window.addEventListener('keydown', onKey);
		return () => window.removeEventListener('keydown', onKey);
	});

	// Derived: zones/tags that would be trimmed (fully or partially
	// clipped) when committing the pending length. Empty when growing.
	let trimPreview = $derived.by(() => {
		const pipe = pipes[pendingPipeIdx];
		const empty = { trimmedZones: 0, trimmedTags: 0, lostZoneLabels: [] as string[], lostTagLabels: [] as string[] };
		if (!pipe || pendingPipeLength >= pipe.lengthFrames) return empty;
		const newMaxEnd = pendingPipeLength - 1;
		const tl = getTimeline(pipe);
		let trimmedZones = 0;
		let trimmedTags = 0;
		const lostZoneLabels: string[] = [];
		const lostTagLabels: string[] = [];
		const segs = (tl?.segments ?? []) as Segment[];
		for (let i = 0; i < segs.length; i++) {
			const seg = segs[i];
			// Zone fully past the new end → removed with all its tags.
			if (seg.frameStart > newMaxEnd) {
				lostZoneLabels.push(`Zone ${i + 1} (${seg.frameStart}–${seg.frameEnd})`);
				trimmedZones++;
				trimmedTags += seg.tags.length;
				lostTagLabels.push(...seg.tags.map((t) => t.tag));
				continue;
			}
			// Zone extending past the new end → trimmed down (partially trimmed).
			if (seg.frameEnd > newMaxEnd) {
				trimmedZones++;
			}
			for (const tag of seg.tags) {
				if (tag.frameStart > newMaxEnd) {
					trimmedTags++;
					lostTagLabels.push(`${tag.tag} (${tag.frameStart}–${tag.frameEnd})`);
				} else if (tag.frameEnd > newMaxEnd) {
					trimmedTags++;
				}
			}
		}
		return { trimmedZones, trimmedTags, lostZoneLabels, lostTagLabels };
	});

	// Tag prompt modal
	let showTagPromptModal = $state(false);
	let editingTagId = $state<string>('');
	let editingSegmentId = $state<string>('');
	let editingTagType = $state<TagType>('scene');
	let tagPrompt = $state('');

	// Global / Sound prompt modal (global-alike elements)
	let showGlobalPromptModal = $state(false);
	let globalPromptLabel = $state('');
	let globalPromptTarget = $state<{
		kind: 'global' | 'sound';
		elementId: string;
		pipeId: string;
	} | null>(null);
	let globalPromptText = $state('');

	// [+] menu
	let showAddMenu = $state(false);
	let addMenuX = $state(0);
	let addMenuY = $state(0);

	// Reset when the *first* pipe changes — a session-switch or pipe-list
	// swap is the moment the disclosure context becomes stale. Per-pipe
	// state (like TimelineSection's own) would be over-engineering here
	// because the panel is shared across all visible pipes.
	
	// Per-pipe [+] visibility: hide the button when the pipe already owns BOTH
	// addable track types (Timeline + Global) — the menu would be empty.
	const hasTimeline = (p: PipeRow | null | undefined): boolean =>
		!!p && Array.isArray(p.elements) && p.elements.some((e: any) => e.tag === 'timeline');
	const hasGlobal = (p: PipeRow | null | undefined): boolean =>
		!!p && Array.isArray(p.elements) && p.elements.some((e: any) => e.tag === 'global_style');
	const hasSound = (p: PipeRow | null | undefined): boolean =>
		!!p && Array.isArray(p.elements) && p.elements.some((e: any) => e.tag === 'sound');
	function showAddTrackButton(p: PipeRow): boolean {
		return !hasTimeline(p) || !hasGlobal(p) || !hasSound(p);
	}

	// Tag selector menu — selection state now lives in TagSelectorMenu
	let showTagMenu = $state(false);
	let selectedSegmentId = $state<string>('');
	let tagMenuX = $state(0);
	let tagMenuY = $state(0);
	// Bumped on every menu open so the menu re-seeds to the INVOKING zone each
	// time (a fresh menu, not a sticky zone choice from the previous open).
	let tagMenuVersion = $state(0);

	// Close menus on outside click (drag engine state now lives in TimelineSection)
	$effect(() => {
		function handler() {
			showAddMenu = false;
			showTagMenu = false;
		}
		document.addEventListener('click', handler);
		return () => document.removeEventListener('click', handler);
	});

	// ── LAYER-2: in-place session reset ─────────────────────────────────────
	// SessionView is now permanently mounted (no {#key} destroy+create). On a
	// session switch the ComposerPanel survives, so we must clear its
	// disclosure/modal/menu state and re-anchor the playhead + focus to the new
	// session. Latch on a plain `let` (NOT $state) so writing the latch does
	// not re-trigger this effect — only the `session?.id` read is tracked.
	let lastComposerSession: string | null = untrack(() => session?.id ?? null);
	$effect(() => {
		const sid = session?.id ?? null;
		if (sid === lastComposerSession) return; // same session — no reset
		const prev = lastComposerSession;
		lastComposerSession = sid; // plain write: untracked, no re-entry
		// Reset disclosure / modal / menu state so a switched session never
		// carries the previous session's open panels or selected segment.
		showKeyframeModal = false;
		editingKeyframeSlot = null;
		showSubjectRefModal = false;
		editingSubjectRefId = null;
		showSegmentModal = false;
		segStart = 0;
		segEnd = 8;
		segGaps = [];
		showPipeLengthModal = false;
		pendingPipeLength = 0;
		pendingPipeIdx = 0;
		showTagPromptModal = false;
		editingTagId = '';
		editingSegmentId = '';
		editingTagType = 'scene';
		tagPrompt = '';
		showGlobalPromptModal = false;
		globalPromptLabel = '';
		globalPromptText = '';
		showAddMenu = false;
		addMenuX = 0;
		addMenuY = 0;
		showTagMenu = false;
		selectedSegmentId = '';
		tagMenuX = 0;
		tagMenuY = 0;
		tagMenuVersion = 0;
		// Re-anchor the playhead + focus to the new session's default.
		activePipeIdx = null;
		focus = { level: 'session', id: sid ?? '' };
		pipeEls.clear(); // stale element map from the previous session
	});

	// ── Helpers ─────────────────────────────────────────────────────────────
	// Keyframe-row display slots come from $lib/keyframeSlots (single source
	// of truth, shared with KeyframesRow). openKeyframeModal uses it to
	// compute the default next slot.

	function getTimeline(pipe: PipeRow | null | undefined): any {
		if (!pipe || !Array.isArray(pipe.elements)) return null;
		return pipe.elements.find((e: any) => e.tag === 'timeline') ?? null;
	}

	// ── Actions ─────────────────────────────────────────────────────────────

	// Clicking a pipe (its chrome / empty space) selects it — the pipe you
	// point at is the pipe you edit. Interactive children keep working: their
	// clicks bubble here and select the owning pipe (the correct context).
	// Zone-pill menu clicks stopPropagation but set activePipeIdx themselves
	// (handleOpenTagMenu). The focus $effect follows the new activePipeIdx,
	// so the tools-panel inspector lands on pipe level.
	function handlePipeSelect(idx: number) {
		const pipe = pipes[idx];
		if (!pipe) return;
		activePipeIdx = idx;
		// P2: if the user browsed UP to session level via the tools-panel
		// breadcrumb, `activePipeIdx` already holds this pipe — re-assigning
		// it is a reactive no-op, so the focus $effect never re-runs and the
		// pipe appears "unselectable". Force the focus back down to pipe level.
		focus = { level: 'pipe', pipeId: pipe.id };
	}

	async function handleAddPipe() {
		if (!session?.id) return;
		const result = await addPipeAction(session.id);
		if (result.errors.length > 0) console.error('[ComposerPanel] addPipe:', result.errors);
	}

	async function handleRemovePipe(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		closeMenus();
		pendingRemovePipeIdx = idx;
	}

	async function confirmRemovePipe() {
		const pipe = pendingRemovePipe;
		pendingRemovePipeIdx = null;
		if (!pipe || !session?.id) return;
		const result = await removePipeAction(session.id, pipe.id);
		if (result.errors.length > 0) {
			flashToast(`Failed to remove pipe: ${result.errors.join(', ')}`);
			console.error('[ComposerPanel] removePipe:', result.errors);
		}
	}

	async function handleMovePipe(idx: number, dir: -1 | 1) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const target = idx + dir;
		if (target < 0 || target >= pipes.length) return;
		const result = await movePipeAction(session.id, pipe.id, target);
		if (result.errors.length > 0) {
			flashToast(`Failed to reorder pipe: ${result.errors.join(', ')}`);
		}
	}

	async function handleDuplicatePipe(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await duplicatePipeAction(session.id, pipe.id);
		if (result.errors.length > 0) {
			flashToast(`Failed to duplicate pipe: ${result.errors.join(', ')}`);
			console.error('[ComposerPanel] duplicatePipe:', result.errors);
		}
	}

	async function handlePipeLengthChange(idx: number, raw: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		if (!Number.isFinite(raw)) return;
		const clamped = Math.max(41, raw); // min 8*5+1
		const result = await setPipeLengthAction(session.id, pipe.id, clamped);
		if (result.errors.length > 0) {
			flashToast(`Failed to set pipe length: ${result.errors.join(', ')}`);
		}
	}

	// Pipe length editor modal — the modal is the primary precise path
	// (frames ↔ seconds + trim warnings); the quick input in the header
	// (handlePipeLengthChange) stays as a fast, no-questions set.
	function openPipeLengthModal(idx: number) {
		const pipe = pipes[idx];
		if (!pipe) return;
		pendingPipeIdx = idx;
		pendingPipeLength = pipe.lengthFrames;
		showPipeLengthModal = true;
		closeMenus();
	}

	// The modal fires this on every pending-frames change so the panel can
	// recompute the live trim preview (zones/tags that would be clipped).
	function handlePipeLengthPreview(frames: number) {
		pendingPipeLength = frames;
	}

	async function confirmPipeLength(frames: number) {
		const pipe = pipes[pendingPipeIdx];
		if (!pipe || !session?.id) return;
		const result = await setPipeLengthAction(session.id, pipe.id, frames);
		if (result.errors.length > 0) {
			flashToast(`Failed to set pipe length: ${result.errors.join(', ')}`);
			return;
		}
		if (result.warnings && result.warnings.length > 0) {
			flashToast(result.warnings.join(' '), 'info');
		}
	}

	// ── Keyframe ────────────────────────────────────────────────────────────

	// ── S12: drag-and-drop image import ───────────────────────────────────
	// Drop targets: the keyframes row, the subjects row, and the timeline
	// strip (all per pipe). Dropped files are read as data URIs in JS and
	// stored through the same addKeyframe/addSubjectRef paths the modals
	// use — no picker, no Rust resize/durable copy in v1 (see localImage).
	let dropTarget = $state<string | null>(null);

	function dropZoneHandlers(kind: 'keyframe' | 'subject', pipeId: string, zoneId: string = kind) {
		const key = `${zoneId}:${pipeId}`;
		return {
			ondragover: (e: DragEvent) => {
				if (!e.dataTransfer?.types.includes('Files')) return;
				e.preventDefault();
				dropTarget = key;
			},
			ondragleave: (e: DragEvent) => {
				// Ignore leave events that only move between descendants.
				if (
					e.currentTarget instanceof Node &&
					e.relatedTarget instanceof Node &&
					e.currentTarget.contains(e.relatedTarget)
				)
					return;
				if (dropTarget === key) dropTarget = null;
			},
			ondrop: (e: DragEvent) => {
				e.preventDefault();
				dropTarget = null;
				void handleImageDrop(kind, pipeId, e.dataTransfer);
			},
		};
	}

	async function handleImageDrop(kind: 'keyframe' | 'subject', pipeId: string, transfer: DataTransfer | null) {
		if (!session) return;
		const files = imageFilesFromTransfer(transfer);
		if (files.length === 0) {
			flashToast('Drop image files (PNG, JPG, WebP or GIF) to import', 'info');
			return;
		}
		let added = 0;
		for (const file of files) {
			const pipe = session.pipes.find((p: PipeRow) => p.id === pipeId);
			if (!pipe) break;
			try {
				const dataUri = await fileToDataUri(file);
				let result: Awaited<ReturnType<typeof addKeyframeAction>>;
				if (kind === 'keyframe') {
					// First unconfigured slot (progressive fill, same rule the
					// row's chips use) — never upsert over an existing keyframe.
					let slot = 0;
					for (let i = 1; i <= MAX_KEYFRAMES; i++) {
						if (!isKeyframeConfigured(pipe, i)) {
							slot = i;
							break;
						}
					}
					if (slot === 0) {
						flashToast(`Keyframe slots full (max ${MAX_KEYFRAMES}) — remaining drops skipped`, 'info');
						break;
					}
					result = await addKeyframeAction(session.id, pipeId, slot, pipe.keyframes[0]?.frame ?? 0, 'url', dataUri);
				} else {
					result = await addSubjectRefAction(session.id, pipeId, dataUri, false, undefined, undefined, 'url', '');
				}
				if (result.errors.length > 0) {
					flashToast(`Import failed: ${result.errors[0]}`);
					break;
				}
				added++;
			} catch {
				flashToast('Could not read a dropped image file');
				break;
			}
		}
		if (added > 0) {
			flashToast(
				`Imported ${added} image${added === 1 ? '' : 's'} as ${kind === 'keyframe' ? 'keyframe(s)' : 'subject reference(s)'}`,
				'success',
			);
		}
	}

	function openKeyframeModal(idx: number, slotIndex?: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		activePipeIdx = idx;
		editingKeyframeSlot = slotIndex ?? (getVisibleKeyframeSlots(pipe, MAX_KEYFRAMES).length + 1);
		showKeyframeModal = true;
		closeMenus();
	}

	async function handleRemoveKeyframe(idx: number, kfId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeKeyframeAction(session.id, pipe.id, kfId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeKeyframe:', result.errors);
	}

	// ── Subject Reference ───────────────────────────────────────────────────

	function openSubjectRefModal(idx: number, refId?: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		activePipeIdx = idx;
		editingSubjectRefId = refId ?? null;
		showSubjectRefModal = true;
		closeMenus();
	}

	async function handleRemoveSubjectRef(idx: number, refId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeSubjectRefAction(session.id, pipe.id, refId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeSubjectRef:', result.errors);
	}

	/**
	 * Toggle a piece's regeneration queue (fired by its status dot).
	 * Non-destructive either way: the settled preview data stays valid (the
	 * dot keeps its color), the registry just (un-)overrides the Ready-skip
	 * on the next run. A pulsing ring + tooltip show the queued state.
	 */
	async function handleQueueRegen(pipe: PipeRow, kind: 'keyframe' | 'subject', refId: string) {
		if (!session?.id) return;
		const ref =
			kind === 'keyframe'
				? pipe.keyframes.find((k) => k.id === refId)
				: (pipe.subjectReferences ?? []).find((r) => r.id === refId);
		// Already queued → cancel the queue (back to the Ready-skip on the
		// next run); otherwise queue it.
		const result = ref?.forceRegen
			? await clearRefRegenAction(session.id, pipe.id, kind, refId)
			: await queueRefRegenAction(session.id, pipe.id, kind, refId);
		if (result.errors.length > 0) {
			flashToast(`Regeneration request failed: ${result.errors.join(', ')}`, 'error');
			return;
		}
		flashToast(
			ref?.forceRegen
				? 'Unqueued — the current asset will be used on the next run'
				: 'Queued — a fresh asset will be made on the next generation run',
			'info',
		);
	}

	// ── Track add menu ──────────────────────────────────────────────────────

	function handleToggleAddMenu(pipeIdx: number, e: MouseEvent) {
		activePipeIdx = pipeIdx;
		showAddMenu = !showAddMenu;
		showTagMenu = false;
		if (showAddMenu) {
			const rect = (e.currentTarget as HTMLElement).getBoundingClientRect();
			// Clamp into the viewport: cap the right edge, and if the menu
			// would overflow the bottom, flip it above the trigger button.
			// magic numbers: track menu height 96px / width cap 180 — revisit
			// if AddTrackMenu content changes.
			const MENU_H = 96;
			addMenuX = Math.max(8, Math.min(rect.left, window.innerWidth - 180));
			let y = rect.bottom + 4;
			if (y + MENU_H > window.innerHeight) {
				y = Math.max(8, rect.top - MENU_H - 4);
			}
			addMenuY = y;
		}
	}

	function handleAddTimeline(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		addTimelineElementAction(session.id, pipe.id).then(r => {
			if (r.errors?.length) console.error('[ComposerPanel] addTimeline:', r.errors);
		});
		showAddMenu = false;
	}

	function handleAddGlobal(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		// Global spans the full length of THIS pipe (its own frame space).
		addGlobalElementAction(session.id, pipe.id, 0, pipe.lengthFrames - 1).then(r => {
			if (r.errors?.length) console.error('[ComposerPanel] addGlobal:', r.errors);
		});
		showAddMenu = false;
	}

		function handleAddSound(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		// Sound spans the full length of THIS pipe (its own frame space),
		// same default as Global — the user trims it via the lane grips.
		addSoundElementAction(session.id, pipe.id, 0, pipe.lengthFrames - 1).then(r => {
			if (r.errors?.length) console.error('[ComposerPanel] addSound:', r.errors);
		});
		showAddMenu = false;
	}

		function openGlobalPrompt(kind: 'global' | 'sound', pipe: PipeRow, element: any) {
		activePipeIdx = pipes.indexOf(pipe);
		globalPromptLabel = kind === 'sound' ? 'Sound' : 'Global';
		globalPromptTarget = { kind, elementId: element.id, pipeId: pipe.id };
		globalPromptText = (element.prompt ?? element.value ?? '');
		showGlobalPromptModal = true;
		closeMenus();
	}

		async function confirmGlobalPrompt(prompt: string) {
		if (!globalPromptTarget || !session?.id) return;
		const result = globalPromptTarget.kind === 'sound'
			? await updateSoundPromptAction(session.id, globalPromptTarget.pipeId, globalPromptTarget.elementId, prompt)
			: await updateGlobalPromptAction(session.id, globalPromptTarget.pipeId, globalPromptTarget.elementId, prompt);
		if (result.errors.length > 0) {
			console.error('[ComposerPanel] updateGlobalPrompt:', result.errors);
			return;
		}
		showGlobalPromptModal = false;
	}

	// Drag engine + geometry moved to TimelineSection (owns the coordinate
	// canvas, ResizeObserver, and temporal drag state).

	// ── Segment add ─────────────────────────────────────────────────────────

	function handleAddSegment(idx: number) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		// No timeline yet is fine — SegmentServiceImpl.add() auto-creates one
		const tl = getTimeline(pipe);
		activePipeIdx = idx;

		// Enumerate EVERY free gap (before/between/after zones) that can host a
		// new zone of the creation floor (≈1s at session fps, 8-grid). The
		// modal lets the user pick one, so a zone can be inserted anywhere
		// allowed — not just the first gap the old append found.
		const gaps = getFreeGaps(tl?.segments ?? [], pipe.lengthFrames, minZoneSpan(session.fps));
		if (gaps.length === 0) {
			// Pipe fully packed: no free space fits the 1s creation floor.
			// Opening the modal here would leave no place to put a zone, so
			// surface the reason instead of a dead confirm.
			flashToast('No free space for a new segment — shrink an existing segment first');
			closeMenus();
			return;
		}
		segGaps = gaps;
		// Default to the first gap (before Zone 1, or between zones if leading
		// space is gone) so the modal opens with a confirmable prefill. The
		// end frame defaults to the maximum available in the chosen gap —
		// filling it is the common intent — rather than a bare min span.
		segStart = gaps[0].start;
		segEnd = gaps[0].end;
		showSegmentModal = true;
		closeMenus();
	}

	// SegmentModal calls back with the snapped start/end it computed
	async function confirmSegment(start: number, end: number) {
		const pipe = activePipe;
		if (!pipe || !session?.id) return;
		const result = await addSegmentAction(session.id, pipe.id, start, end);
		if (result.errors.length > 0) {
			// Surface the reason (e.g. tight-pipe floor rejection) instead of
			// a silent no-op; the modal stays open so the user can adjust.
			flashToast(result.errors[0]);
			console.error('[ComposerPanel] addSegment:', result.errors);
			return;
		}
		showSegmentModal = false;
	}

	async function handleDeleteSegment(idx: number, segId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeSegmentAction(session.id, pipe.id, segId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeSegment:', result.errors);
	}

	// ── Tags ────────────────────────────────────────────────────────────────

	function handleOpenTagMenu(segId: string, e: MouseEvent, idx: number) {
		activePipeIdx = idx;
		selectedSegmentId = segId;
		// Clamp the tag menu into the viewport. The menu is tall (zone picker +
		// 7 tag types + actions) and the "+ Tag" button sits low on the page,
		// so open it *upward* when there isn't room below. Cap the menu height
		// (and make it scrollable) so the Add button is never below the fold.
		const MENU_H = 360;
		const menuTop = e.clientY + 8;
		const fitsBelow = menuTop + MENU_H <= window.innerHeight - 8;
		const fitsAbove = e.clientY - MENU_H >= 8;
		let y = menuTop;
		if (!fitsBelow) {
			// Prefer opening upward; if even that overflows the top, anchor to
			// the top of the viewport so the menu (now scrollable) stays in view.
			y = fitsAbove ? e.clientY - MENU_H : 8;
		}
		tagMenuX = Math.max(8, Math.min(e.clientX, window.innerWidth - 200));
		tagMenuY = y;
		// Clamp the menu BOTTOM into the viewport: the real menu is ~468px tall
		// (zone picker + 7 tag types + New segment + Add/Cancel), not the 360px
		// constant above. Without this the Add row lands below the fold when the
		// menu is anchored low (e.g. from a high zone row with 2+ zones).
		tagMenuY = Math.min(tagMenuY, Math.max(8, window.innerHeight - 480));
		tagMenuVersion++;
		showTagMenu = true;
		showAddMenu = false;
	}

	// Tag types already declared on the menu's target zone — passed to the
	// menu so it can grey them out (choice A). Derived per target zone, not
	// global, so each zone's own state drives its menu.
	let tagMenuDeclaredTypes = $derived.by(() => {
		if (!activePipe) return [];
		const tl = getTimeline(activePipe);
		const seg = (tl?.segments ?? []).find((s: Segment) => s.id === selectedSegmentId);
		if (!seg) return [];
		return seg.tags.map((t: TagElement) => t.tag);
	});

	// Types the target zone physically cannot host one more of: no free slot
	// AND the zone is too small to resplit for (n+1) same-type tags. The menu
	// disables those instead of promising a click that only errors.
	let tagMenuUnavailableTypes = $derived.by(() => {
		if (!activePipe) return [] as TagType[];
		const tl = getTimeline(activePipe);
		const seg = ((tl?.segments ?? []) as Segment[]).find((s: Segment) => s.id === selectedSegmentId);
		if (!seg) return [] as TagType[];
		const zone = { frameStart: seg.frameStart, frameEnd: seg.frameEnd };
		const out: TagType[] = [];
		for (const type of [...new Set(seg.tags.map((t: TagElement) => t.tag))]) {
			const ranges = seg.tags
				.filter((t: TagElement) => t.tag === type)
				.map((t: TagElement) => ({ frameStart: t.frameStart, frameEnd: t.frameEnd }));
			const hasSlot = placeTagInZone(zone, ranges, 8) !== null;
			const canResplit = evenSplitZone(zone, ranges.length + 1, 8) !== null;
			if (!hasSlot && !canResplit) out.push(type);
		}
		return out;
	});

	// Zones the tag menu can attach to (one entry per existing zone).
	// Derived, so it stays current when zones are added/removed.
	let tagMenuSegments = $derived.by(() => {
		if (!activePipe) return [];
		const tl = getTimeline(activePipe);
		return (tl?.segments ?? []).map((s: Segment, i: number) => ({ id: s.id, index: i + 1 }));
	});

	// TagSelectorMenu calls back with the chosen tag type + target zone
	async function confirmTagSelector(tagType: TagType, segId: string) {
		if (!session?.id) return;
		const pipe = activePipe;
		if (!pipe) return;
		const tl = getTimeline(pipe);
		if (!tl) return;
		const seg = tl.segments.find((s: Segment) => s.id === segId);
		if (!seg) return;
		const result = await addTagElementAction(session.id, pipe.id, segId, tagType);
		if (result.errors.length > 0) {
			// "No free slot…" from the store: surface it instead of failing
			// silently, so the user knows to shrink an existing tag first.
			flashToast(result.errors[0] || 'Failed to add tag');
			console.error('[ComposerPanel] addTag:', result.errors);
			return;
		}
		showTagMenu = false;
	}

	// "+ New segment" in the tag menu — choice (ii): just opens the existing
	// zone (gap-pick) modal; the user adds the tag to the new zone afterward.
	function handleTagMenuNewSegment() {
		closeMenus();
		handleAddSegment(activePipeIdx!);
	}

	function handleEditTagPrompt(idx: number, seg: Segment, tag: TagElement) {
		activePipeIdx = idx;
		editingTagId = tag.id;
		editingSegmentId = seg.id;
		editingTagType = tag.tag;
		tagPrompt = tag.prompt || '';
		showTagPromptModal = true;
		closeMenus();
	}

	// TagPromptModal calls back with its edited prompt on confirm
	async function confirmTagPrompt(prompt: string) {
		const pipe = activePipe;
		if (!pipe || !session?.id) return;
		const result = await updateTagPromptAction(session.id, pipe.id, editingSegmentId, editingTagId, prompt);
		if (result.errors.length > 0) {
			console.error('[ComposerPanel] updateTagPrompt:', result.errors);
			return;
		}
		tagPrompt = prompt;
		showTagPromptModal = false;
	}

	async function handleRemoveTag(idx: number, segId: string, tagId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeTagElementAction(session.id, pipe.id, segId, tagId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeTag:', result.errors);
	}

	async function handleRemoveGlobal(idx: number, globalId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeGlobalElementAction(session.id, pipe.id, globalId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeGlobal:', result.errors);
	}

	async function handleToggleGlobal(idx: number, globalId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await toggleGlobalElementAction(session.id, pipe.id, globalId);
		if (result.errors.length > 0) console.error('[ComposerPanel] toggleGlobal:', result.errors);
	}

		async function handleToggleSound(idx: number, soundId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await toggleSoundElementAction(session.id, pipe.id, soundId);
		if (result.errors.length > 0) console.error('[ComposerPanel] toggleSound:', result.errors);
	}

		async function handleRemoveSound(idx: number, soundId: string) {
		const pipe = pipes[idx];
		if (!pipe || !session?.id) return;
		const result = await removeSoundElementAction(session.id, pipe.id, soundId);
		if (result.errors.length > 0) console.error('[ComposerPanel] removeSound:', result.errors);
	}

	function closeMenus() {
		showAddMenu = false;
		showTagMenu = false;
	}
</script>

<!-- S12: never let a stray file drop navigate the webview — the drop
     zones above own actual imports; this only swallows the default. -->
<svelte:window
	ondragover={(e: DragEvent) => {
		if (e.dataTransfer?.types.includes('Files')) e.preventDefault();
	}}
	ondrop={(e: DragEvent) => {
		if (e.dataTransfer?.types.includes('Files')) e.preventDefault();
	}}
/>

	<div class="composer-panel">
	{#each pipes as pipe, pipeIdx (pipe.id)}
		<div class="pipe" class:active={activePipeIdx === pipeIdx} use:pipeEl={pipeIdx} role="button" tabindex="-1" aria-label="Select pipe {pipeIdx + 1}" onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); handlePipeSelect(pipeIdx); } }} onclick={() => handlePipeSelect(pipeIdx)}>
			<!-- S15: tag prompt edits inline as a popover anchored to this
			     pipe (over its timeline) instead of a centered modal. -->
			{#if showTagPromptModal && pipeIdx === activePipeIdx}
				<TagPromptModal
					anchored
					sessionId={session?.id}
					pipeId={pipe.id}
					segmentId={editingSegmentId}
					tagId={editingTagId}
					tagType={editingTagType}
					prompt={tagPrompt}
					refs={pipe.subjectReferences ?? []}
					bind:open={showTagPromptModal}
					onConfirm={(p) => confirmTagPrompt(p)}
				/>
			{/if}
			<!-- ═══ PIPE HEADER ═══ -->
			<PipeHeader
				{pipe}
				idx={pipeIdx}
				pipeCount={pipes.length}
				onMove={(dir) => handleMovePipe(pipeIdx, dir)}
				onDuplicate={() => handleDuplicatePipe(pipeIdx)}
				onRemove={() => handleRemovePipe(pipeIdx)}
				onLengthChange={(raw) => handlePipeLengthChange(pipeIdx, raw)}
				onLengthEdit={() => openPipeLengthModal(pipeIdx)}
				fps={session?.fps}
				targetLabel={sessionTargetLabel}
			/>

			<!-- ═══ MEDIA MODE (pipe-level, model-driven — docs/agnes-model-catalog.md Q7) ═══ -->
			{#if mediaState(pipe).downgraded}
				<div class="media-downgrade-note" role="note"
					title="This pipe has no media in the locked kind — deploy sends the other kind (or text) instead. Add media of the locked kind or switch the mode.">
					<span class="media-downgrade-mark" aria-hidden="true">·</span> {mediaState(pipe).locked === 'text' ? `Text locked → ships as ${mediaState(pipe).effMode === 'keyframes' ? 'keyframes' : 'reference'} (this model has no text mode)` : `${mediaState(pipe).locked === 'keyframes' ? 'Keyframes' : 'Subjects'} locked but empty here → ships as ${mediaState(pipe).effMode === 'text' ? 'text-only' : mediaState(pipe).effMode === 'keyframes' ? 'keyframes' : 'reference'}`}
				</div>
			{/if}
			{#if mediaState(pipe).exclusiveBothFilled}
				<div class="media-downgrade-note media-exclusive-note" role="note"
					title="Both media rows are filled, but this exclusive model ships only the locked kind. The other kind's media is kept on the pipe but not sent. Switch the mode or clear one row.">
					<span class="media-downgrade-mark" aria-hidden="true">·</span> {mediaState(pipe).locked === 'keyframes' ? 'Keyframes' : 'Subjects'} + the other kind are both filled, but this model ships only the locked kind — the rest is kept locally, not sent
				</div>
			{/if}
			{#if mediaState(pipe).showToggle}
				<div class="media-mode" role="group" aria-label="Media mode"
				>
					<span class="media-mode-label">Media</span>
					<button
						type="button"
						class="media-opt"
						class:active={mediaState(pipe).locked === 'keyframes'}
						onclick={(e) => { e.stopPropagation(); handleMediaModeChange(pipe, 'keyframes'); }}>
						Keyframes
					</button>
					<button
						type="button"
						class="media-opt"
						class:active={mediaState(pipe).locked === 'reference'}
						onclick={(e) => { e.stopPropagation(); handleMediaModeChange(pipe, 'reference'); }}>
						Reference
					</button>
					<!-- S9: Text segment — always offered in the toggle (the
					     engine resolves text content-aware; the downgrade note
					     above explains when the model can't send it). -->
					<button
						type="button"
						class="media-opt"
						class:active={mediaState(pipe).locked === 'text'}
						onclick={(e) => { e.stopPropagation(); handleMediaModeChange(pipe, 'text'); }}>
						Text
					</button>
				</div>
			{/if}

			<!-- ═══ KEYFRAME ROW ═══ (S12 drop zone: images -> keyframes) -->
			{#if mediaState(pipe).showKf}
				<div class="drop-zone" class:drop-active={dropTarget === `keyframe:${pipe.id}`} {...dropZoneHandlers('keyframe', pipe.id)}>
					<KeyframesRow
					{pipe}
					maxKeyframes={MAX_KEYFRAMES}
					sessionId={session.id}
					aspect={sceneAspect}
					mediaActive={activePipeIdx === pipeIdx}
					onEditSlot={(slotIndex) => openKeyframeModal(pipeIdx, slotIndex)}
					onRemoveKeyframe={(kfId) => handleRemoveKeyframe(pipeIdx, kfId)}
					onRegenerate={(kfId) => handleQueueRegen(pipe, 'keyframe', kfId)}
					containsBroken={(id) => brokenRefs?.has(`${pipe.id}:${id}`) ?? false}
					containsWorking={(id) => workingRefs?.has(`${pipe.id}:${id}`) ?? false}
					/>
				</div>
			{/if}

			<!-- ═══ SUBJECT REFERENCES ROW ═══ (S12 drop zone: images -> subjects) -->
			{#if mediaState(pipe).showSubjects}
				<div class="drop-zone" class:drop-active={dropTarget === `subject:${pipe.id}`} {...dropZoneHandlers('subject', pipe.id)}>
					<SubjectRefsRow
					{pipe}
					maxSubjectRefs={MAX_SUBJECT_REFS}
					sessionId={session.id}
					aspect={sceneAspect}
					mediaActive={activePipeIdx === pipeIdx}
					onRemove={(refId) => handleRemoveSubjectRef(pipeIdx, refId)}
					onAdd={() => openSubjectRefModal(pipeIdx)}
					onEdit={(refId) => openSubjectRefModal(pipeIdx, refId)}
					onRegenerate={(refId) => handleQueueRegen(pipe, 'subject', refId)}
					containsBroken={(id) => brokenRefs?.has(`${pipe.id}:${id}`) ?? false}
					containsWorking={(id) => workingRefs?.has(`${pipe.id}:${id}`) ?? false}
					/>
				</div>
			{/if}

			<!-- ═══ TIMELINE AREA ═══ (single coordinate canvas — now in TimelineSection; S12 drop zone: images -> keyframes) -->
			<div class="drop-zone" class:drop-active={dropTarget === `timeline:${pipe.id}`} {...dropZoneHandlers('keyframe', pipe.id, 'timeline')}>
				<TimelineSection
				{pipe}
				sessionId={session?.id}
				selectedFrame={localFrameForPipe ? localFrameForPipe(pipeIdx) : selectedFrame}
				pipeStart={pipeStartForPipe ? pipeStartForPipe(pipeIdx) : 0}
				fps={session?.fps}
				onFrameChange={(f) => onframechange?.(f)}
				onAddTrack={(e) => handleToggleAddMenu(pipeIdx, e)}
				onToggleGlobal={(globalId) => handleToggleGlobal(pipeIdx, globalId)}
				onRemoveGlobal={(globalId) => handleRemoveGlobal(pipeIdx, globalId)}
				onEditGlobalPrompt={(g) => openGlobalPrompt('global', pipe, g)}
				onToggleSound={(soundId) => handleToggleSound(pipeIdx, soundId)}
				onRemoveSound={(soundId) => handleRemoveSound(pipeIdx, soundId)}
				onEditSoundPrompt={(s) => openGlobalPrompt('sound', pipe, s)}
				onAddSegment={() => handleAddSegment(pipeIdx)}
				onDeleteSegment={(segId) => handleDeleteSegment(pipeIdx, segId)}
				onOpenTagMenu={(segId, e) => handleOpenTagMenu(segId, e, pipeIdx)}
				onRemoveTag={(segId, tagId) => handleRemoveTag(pipeIdx, segId, tagId)}
				onEditTagPrompt={(seg, tag) => handleEditTagPrompt(pipeIdx, seg, tag)}
				showAddTrack={showAddTrackButton(pipe)}
				/>
			</div>

				</div>
				{/each}

				<!-- ═══ ADD PIPE ═══ -->
	<button class="btn-add-pipe" onclick={handleAddPipe}>+ Add Pipe</button>

	<!-- ═══ [+] DROPDOWN MENU ═══ -->
	<AddTrackMenu
		open={showAddMenu}
		x={addMenuX}
		y={addMenuY}
		onAddTimeline={() => activePipeIdx !== null && handleAddTimeline(activePipeIdx)}
		onAddGlobal={() => activePipeIdx !== null && handleAddGlobal(activePipeIdx)}
		onAddSound={() => activePipeIdx !== null && handleAddSound(activePipeIdx)}
/>

	<!-- ═══ TAG SELECTOR DROPDOWN ═══ -->
	<TagSelectorMenu
		open={showTagMenu}
		x={tagMenuX}
		y={tagMenuY}
		segments={tagMenuSegments}
		defaultSegmentId={selectedSegmentId}
		declaredTypes={tagMenuDeclaredTypes}
		unavailableTypes={tagMenuUnavailableTypes}
		menuVersion={tagMenuVersion}
		onConfirm={(t, segId) => confirmTagSelector(t, segId)}
		onNewSegment={handleTagMenuNewSegment}
		onClose={() => closeMenus()}
	/>
</div>

<!-- ═══ KEYFRAME MODAL ═══ -->
{#if activePipe}
	<KeyframeModal
		pipe={activePipe}
		sessionId={session?.id}
		maxFrames={totalFrames}
		editingSlot={editingKeyframeSlot}
		prevPipe={prevPipe}
		bind:open={showKeyframeModal}
		onSaved={(refId) => onRefSaved?.(activePipe?.id ?? '', refId)}
	/>
{/if}

<!-- ═══ SUBJECT REFERENCE MODAL ═══ -->
{#if activePipe}
	<SubjectRefModal
		pipe={activePipe}
		sessionId={session?.id}
		maxFrames={totalFrames}
		editingRefId={editingSubjectRefId}
		maxSubjectRefs={MAX_SUBJECT_REFS}
		bind:open={showSubjectRefModal}
		onSaved={(refId) => onRefSaved?.(activePipe?.id ?? '', refId)}
	/>
{/if}

		<!-- ═══ SEGMENT MODAL ═══ -->
	<SegmentModal
		startFrame={segStart}
		endFrame={segEnd}
		totalFrames={totalFrames}
		gaps={segGaps}
		minSpan={session ? minZoneSpan(session.fps) : 8}
		bind:open={showSegmentModal}
		onConfirm={(s, e) => confirmSegment(s, e)}
	/>

	<!-- ═══ PIPE LENGTH MODAL ═══ -->
	{#if pipes[pendingPipeIdx]}
		<PipeLengthModal
			pipe={pipes[pendingPipeIdx]}
			fps={session?.fps ?? 24}
			maxFrames={maxPipeFrames}
			trimPreview={trimPreview}
			bind:open={showPipeLengthModal}
			onConfirm={confirmPipeLength}
			onPreview={handlePipeLengthPreview}
		/>
	{/if}

	<!-- ═══ TAG PROMPT POPOVER ═══ S15: mounted anchored inside its pipe
	     (see pipe template) — no longer a centered modal here. -->

	<!-- ═══ GLOBAL / SOUND PROMPT MODAL ═══ -->
	{#if activePipe}
		<GlobalPromptModal
			label={globalPromptLabel}
			prompt={globalPromptText}
			refs={activePipe.subjectReferences ?? []}
			bind:open={showGlobalPromptModal}
			onConfirm={(p) => confirmGlobalPrompt(p)}
		/>
	{/if}

	<!-- ═══ S1 REMOVE-PIPE CONFIRM ═══ -->
	<ConfirmDeleteModal
		item={pendingRemovePipeItem}
		detail="This removes the pipe from this session with its keyframes, zones, tags and prompts. Duplicate the pipe first if you might want it back."
		permanent={true}
		confirmLabel="Remove pipe"
		onConfirm={() => void confirmRemovePipe()}
		onCancel={() => (pendingRemovePipeIdx = null)}
	/>

<style>

	/* Base styles — the panel is now an orchestrator: pipe layout + Add-Pipe button.

       Pipe-header, keyframes, subject-refs, and timeline styles live in

       ComposerRows/* and ComposerTimeline/TimelineSection.svelte. */

	.composer-panel {

		display: flex;

		flex-direction: column;

		gap: 16px;

		padding: 16px;

		background: var(--bg-primary);

		color: var(--text-primary);

		min-height: 100%;

	}



	.pipe {

		display: flex;

		flex-direction: column;

		gap: 8px;

		padding: 12px;

		background: var(--bg-secondary);

		/* Template A (Open Canvas): square region geometry — the pipe sits
		   directly on the composer canvas; selection is a precise 1px accent
		   edge, not a glow ring. */
		border-radius: 0;

		border: 1px solid var(--border-color);

	}



	.pipe.active {

		border-color: var(--accent-color);

		box-shadow: none;

	}



	.btn-add-pipe {

		/* Template A: soft ghost button — translucent surface, hairline border,
	   generous radius; recedes on the canvas, accent wash on hover. */
		background: color-mix(in srgb, var(--text-primary) 5%, transparent);
		border: 1px solid var(--border-color);
		color: var(--text-secondary);
		cursor: pointer;
		padding: 6px 14px;
		border-radius: 10px;
		font-size: 12px;
		font-weight: 500;
		transition: all 0.2s;
		align-self: flex-start;

	}



	.btn-add-pipe:hover {

		border-color: color-mix(in srgb, var(--accent-color) 50%, transparent);

		color: var(--text-primary);

		background: var(--accent-bg);

	}

	/* ═══ Media mode toggle (docs/agnes-model-catalog.md, Q7) ═══ */
	.media-mode {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		margin: 2px 0 6px;
	}

	.media-mode-label {
		font-size: 11px;
		font-weight: 500;
		color: var(--text-secondary);
		margin-right: 2px;
	}

	.media-opt {
		padding: 2px 8px;
		font-size: 11px;
		font-family: inherit;
		border: 1px solid var(--border);
		border-radius: 999px;
		background: transparent;
		color: var(--text-secondary);
		cursor: pointer;
		transition: all 0.15s;
	}

	.media-opt:hover {
		color: var(--text-primary);
		border-color: var(--border-light, var(--border));
	}

	.media-opt.active {
		background: color-mix(in srgb, var(--accent-color) 45%, var(--bg-secondary));
		border-color: var(--border-light, #3a3a4a);
		color: var(--text-primary);
	}

	/* Downgrade hint: the locked kind is empty — the deploy ships the other kind.
		 Shown next to the toggle so the "right tumbler" the engine picks is visible. */
	.media-mode-note {
		font-size: 10px;
		color: var(--warning-color, var(--text-muted, #71717a));
		padding: 1px 6px;
		border: 1px dashed var(--border);
		border-radius: 999px;
		white-space: nowrap;
	}

	/* Pipe-level note: the user's locked media kind is empty — the engine's
		 content-aware resolution ships the other kind (or text). Quiet and
		 inline, not a blocking warning: this is informational, not an error.
		 Shown above the keyframes/subject rows, even when the toggle is hidden
		 (single-mode models that don't honor the stored lock). */
	.media-downgrade-note {
		margin: 2px 0 4px;
		font-size: 11px;
		color: var(--text-muted, #71717a);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.media-downgrade-mark {
		display: inline-block;
		margin-right: 2px;
		color: var(--text-muted, #71717a);
	}

	/* Narrow pipes (final-presets rev2): cards must shrink with the shell —
	   zones canvas and rows scale from the measured width, nothing forces
	   a minimum content width that clips under the border. */
	.pipe { min-width: 0; position: relative; }
	.composer-panel { min-width: 0; }

	/* S12: drag-and-drop import zones (keyframes row / subjects row /
	   timeline strip) — dashed accent outline while a file drag hovers. */
	.drop-zone {
		border-radius: 8px;
	}
	.drop-zone.drop-active {
		outline: 1.5px dashed var(--accent);
		outline-offset: -1.5px;
		background: color-mix(in srgb, var(--accent) 7%, transparent);
	}

</style>
