<script lang="ts">
	import { onMount, onDestroy, untrack } from 'svelte';
	import Frame from './Frame.svelte';
	import ErrorModal from './ErrorModal.svelte';
	import ProjectsPanel from './ProjectsPanel.svelte';
	import SessionView from './SessionView.svelte';
import { applyFlow, runFlow, type DirectorTab } from '$lib/directorStore';
import { computeOnboardingSteps, type OnboardingStepId } from '$lib/onboarding';
import type { SideStopRow } from '$types';
	import ProfilePanel from './ProfilePanel.svelte';
	import ChromeIcon from './ChromeIcon.svelte';
	import ToolsPanel from './ToolsPanel.svelte';
	import GenerateModal from './ComposerModals/GenerateModal.svelte';
	import type { ModelSelection } from './ComposerModals/GenerateModal.svelte';
	import GenerationProgressModal from './ComposerModals/GenerationProgressModal.svelte';
	import SessionGenerateModal from './ComposerModals/SessionGenerateModal.svelte';
	import type { SessionGenerateStats } from './ComposerModals/SessionGenerateModal.svelte';
	import CompactPipesProgress from './ComposerModals/CompactPipesProgress.svelte';
	import ComposeSelectModal from './ComposerModals/ComposeSelectModal.svelte';
	import SettingsModal from './Settings/SettingsModal.svelte';
	import ConfirmDeleteModal from './ConfirmDeleteModal.svelte';
	import type { ProjectData, SessionData, PipeRow, ComposerFocus, ProjectFile, GenerationTaskView, Settings, GenerationLogEntry, GenerationLogPiece, ResolutionPreset, Orientation, MediaMode, TrashItem, TagType, CropMode } from '$types';
	import { getMaxFramesForResolution, RESOLUTION_DIMS } from '$types';
	import { APP_CONSTANTS } from '$constants';
	import { flashToast } from '$lib/flashToast';
	import { shuttleStep, nextShuttleSpeed } from '$lib/shuttle';
	import { formatBytes } from '$lib/formatBytes';
	import { save as saveDialog, open as openDialog } from '@tauri-apps/plugin-dialog';
import { recoverVideoDownloads } from '$lib/videoDownloadRecovery';
	import { summarizePipe } from '$lib/promptEngine';
	import { collectRemoteUrls, checkRemoteUrls, type RefUrlTarget } from '$lib/refCheck';
	import { pollTask, isTerminalTaskStatus, type PollHandle } from '$lib/taskPoller';
	import { subscribeGenTask } from '$lib/generationEvents';
	import { isStaleGroup } from '$lib/compactPipes';
	import { startSessionGeneration, fetchGenerationGroup, fetchLatestGenerationGroupForSession, cancelSessionGeneration, subscribeGroupEvent, isComposeStale, type FailurePolicy, type RunStats, type PipeParamOverride } from '$lib/composerStore/sessionGeneration';
	import { buildTrimBoundaryMap } from '$lib/composeTrim';
	import { applyCompositionProgress, subscribeCompositionProgress } from '$lib/compositionProgress';
	import { refOutcomes } from '$lib/generationOutcome';
	import { toMediaUrl, isLocalPath } from '$lib/mediaUrl';
	import { resetStallMeter } from '$lib/stallWatch';
	import { pipeEvent, tripEffect, logComponentEndpoint } from '$lib/pipelineDiag';
	import { setDashExtra } from '$lib/dashStore';
	import { migratePipe, attachLastGeneration, markRefStatus, attachGeneratedImage } from '$lib/composerStore';
	import { createPanelLayout } from '$lib/workspace/panelLayout.svelte';
	import { hydrateSessions, setOnUpdate, loadSession, saveSession, sessions, composerStore, undo, redo, canUndo, canRedo, updateFPS, updateFpsRational, updateResolution, updateOrientation, updateCropMode, updateVideoRatio, setMediaMode, takeMediaModeCoercions, setPipeCropOverride } from '$lib/composerStore';
		import { getSettings, loadSettings, setOnSettingsChange, unregisterSettingsChange, knownResolution, knownOrientation, logGeneration, getGenerationLog, getPreset, getModel, resolveSpecs, pipePrechecks, getProfileId, getProviderStatus, isSettingsLoading } from '$lib/settings';
		import { generationFailureMessage, stageErrorLines, plainFailureFor, buildDiagnosticsBundle } from '$lib/generationErrors';
	import { computeSessionVideoLayout, localFrameForPipe as localFrameForPipeLib, pipeStartForPipe as pipeStartForPipeLib } from '$lib/sessionVideoLayout';
	import { ICONS_BY_TAG_TYPE, type AtlasIcon } from '$lib/promptIcons';
	import TagPromptModal from './ComposerModals/TagPromptModal.svelte';
	import { invoke, isTauri } from '@tauri-apps/api/core';
	import { getCurrentWindow, LogicalSize } from '@tauri-apps/api/window';
	import { listen } from '@tauri-apps/api/event';
	import { swallow } from '$lib/swallow';

	let {
		userName,
		selectedTheme,
		layoutMode,
		showWelcome,
		onlogout,
		onthemeChange,
		onlayoutChange
	} = $props<{
		userName: string;
		selectedTheme: string;
		layoutMode: string;
		showWelcome: boolean;
		onlogout?: () => void;
		onthemeChange?: (theme: string) => void;
		onlayoutChange?: (mode: string) => void;
	}>();

	// User profile
	let userProfileId = $state<string | null>(null);
	/** The `userName` the current `userProfileId` was resolved for — a profile
	 *  switch (different userName) forces the id to re-resolve. */
	let lastLoadedProfile = $state<string | null>(null);
	let userProjectsFiles = $state<Record<string, ProjectFile[]>>({});
	const PROJECTS_FILES_CAP = 64;
	function evictOldUserProjectsFiles(): void {
		const keys = Object.keys(userProjectsFiles);
		if (keys.length <= PROJECTS_FILES_CAP) return;
		const toDelete = keys.slice(0, keys.length - PROJECTS_FILES_CAP);
		for (const k of toDelete) delete userProjectsFiles[k];
	}

	// State
	let projects = $state<ProjectData[]>([]);
	let selectedProjectId = $state<string | null>(null);
	let selectedSessionId = $state<string | null>(null);
	// S1 Trash (soft-delete): tombstoned items + the pending confirm request
	// (mode trash = move to Trash, mode purge = permanent delete from Trash).
	let trashedItems = $state<TrashItem[]>([]);
	let pendingConfirm = $state<{
		mode: 'trash' | 'purge';
		kind: 'project' | 'session';
		id: string;
		projectId?: string;
		name: string;
		sessionCount?: number;
	} | null>(null);
	let confirmBusy = $state(false);
	// Stable item identity for ConfirmDeleteModal: an inline object literal
	// in the template would mint a new prop object on every Workspace
	// render, re-firing the modal's focus/reset effect constantly.
	const pendingConfirmItem = $derived(
		pendingConfirm ? { kind: pendingConfirm.kind, name: pendingConfirm.name } : null,
	);
	let activeTool = $state<string | null>(null);
	// Director's-harness tabs (design doc §1): one $state owns both the
	// right-aligned tab group in .preview-meta and the composer body slot.
	// Per-session state lives in the director store (runStates map).
	let composerTab = $state<DirectorTab>('pipes');
	// Per-session tab memory (design: opening a session restores the tab the
	// user last had open in THAT session, not always Pipes). Keyed by session
	// id; a session with no recorded tab falls back to 'pipes'. Bounded cap so
	// a long-lived app switching across many sessions can't grow it without
	// limit (mirrors the other module Maps).
	const SESSION_TAB_CAP = 64;
	let sessionTabMemory = $state<Record<string, DirectorTab>>({});
	function harnessIconId(id: string): string {
		return ({ pipes: 'pipe-clip', director: 'proj-reel', cut: 'crop', extract: 'seg-block', scoreboard: 'stats' } as Record<string, string>)[id] ?? 'pipe-clip';
	}
	function rememberTab(id: string, tab: DirectorTab): void {
		if (!id) return;
		if (sessionTabMemory[id] === tab) return; // no-op
		const next = { ...sessionTabMemory, [id]: tab };
		const keys = Object.keys(next);
		if (keys.length > SESSION_TAB_CAP) delete next[keys[0]];
		sessionTabMemory = next;
	}
	// Prompt-atlas icon parsing for carousel chips (rev2): the tag-prompt
	// modal inserts canonical phrases (e.g. "dolly in") joined by ';' etc.
	// Parse ALL matched phrases (same-type pool first, longest match wins,
	// max 3), render every mark, and cut the matched phrases + separators
	// out of the display text — a prompt made only of phrases leaves an
	// icons-only chip.
	const ALL_PROMPT_ICONS: AtlasIcon[] = Object.values(ICONS_BY_TAG_TYPE).flat();
	function parsePromptIcons(text: string, tag: string): { iconIds: string[]; displayText: string } {
		const lower = text.toLowerCase();
		if (!lower) return { iconIds: [], displayText: text };
		const samePool = ((ICONS_BY_TAG_TYPE as Record<string, AtlasIcon[]>)[tag] ?? []) as AtlasIcon[];
		const candidates = [
			...samePool.map((ic) => ({ ic, same: true })),
			...ALL_PROMPT_ICONS.filter((ic) => !samePool.includes(ic)).map((ic) => ({ ic, same: false })),
		].sort((a, b) => (a.same === b.same ? b.ic.tag.length - a.ic.tag.length : a.same ? -1 : 1));
		const covered = new Array<boolean>(lower.length).fill(false);
		const matches: { start: number; end: number; id: string }[] = [];
		for (const { ic } of candidates) {
			if (matches.length >= 3) break;
			const t = ic.tag.toLowerCase();
			let from = 0;
			while (from < lower.length) {
				const i = lower.indexOf(t, from);
				if (i < 0) break;
				const end = i + t.length;
				const beforeOk = i === 0 || /[^a-z0-9]/.test(lower[i - 1]);
				const afterOk = end >= lower.length || /[^a-z0-9]/.test(lower[end]);
				const free = !covered.slice(i, end).some(Boolean);
				if (beforeOk && afterOk && free && !matches.some((m) => m.id === ic.id)) {
					matches.push({ start: i, end, id: ic.id });
					for (let k = i; k < end; k++) covered[k] = true;
					if (matches.length >= 3) break;
				}
				from = i + 1;
			}
		}
		if (matches.length === 0) return { iconIds: [], displayText: text };
		matches.sort((a, b) => a.start - b.start);
		let display = text;
		for (const m of [...matches].sort((a, b) => b.start - a.start))
			display = display.slice(0, m.start) + display.slice(m.end);
		display = display
			.replace(/[;,\u2022|/]+/g, ' ')
			.replace(/\s+/g, ' ')
			.replace(/^[\s;,•|/]+|[\s;,•|/]+$/g, '');
		return { iconIds: matches.map((m) => m.id), displayText: display };
	}
	// Current-frame tag chips for the carousel overlay (final-presets R2
	// rev2): pure $derived view-model — tags active at selectedFrame in the
	// previewed pipe's local frame space. Works for BOTH preview targets:
	// session video (playhead pipe via sessionVideoLayout) and single-pipe
	// preview (pipe matched by previewMediaPath). Global-style tags are
	// excluded (not frame-local content); first per type, capped at 6.
	const sideStops = $derived.by(() => {
		let idx: number | null = null;
		let lf = selectedFrame ?? 0;
		if (previewIsSessionVideo && sessionVideoLayout && playheadPipeIdx !== null) {
			idx = playheadPipeIdx;
			lf = (selectedFrame ?? 0) - (pipeStartForPipe?.(idx) ?? 0);
		} else if (!previewIsSessionVideo) {
			const byPath = previewMediaPath
				? pipes.findIndex((p) => p.lastGeneration?.videoPath === previewMediaPath)
				: -1;
			idx = byPath >= 0 ? byPath : activePipeIdx;
		}
		const pipe = idx !== null && idx >= 0 ? pipes[idx] : null;
		if (!pipe) return null;
		lf = Math.max(0, Math.min(pipe.lengthFrames - 1, lf));
		const codes: Record<string, string> = {
			scene: 'SC', camera: 'CA', lighting: 'LI', rotation: 'RO',
			effect: 'FX', zoom: 'ZM', transition: 'TR', sound: 'SO',
		};
		const rows: SideStopRow[] = [];
		const seen = new Set<string>();
		const push = (
			key: string,
			rawText: string,
			color: string,
			tagKey?: { pipeId: string; segmentId: string; tagId: string; tagType: TagType }
		) => {
			if (key === 'global_style' || seen.has(key) || rows.length >= 6) return;
			seen.add(key);
			const parsed =
				key === 'sound' ? { iconIds: [] as string[], displayText: rawText } : parsePromptIcons(rawText, key);
			rows.push({
				code: codes[key] ?? key.slice(0, 2).toUpperCase(),
				label: key,
				text: parsed.displayText,
				prompt: rawText,
				color,
				iconIds: parsed.iconIds,
				chromeIcon: key === 'sound' ? 'music' : undefined,
				tagKey,
			});
		};
		for (const el of pipe.elements) {
			if (el.tag === 'timeline') {
				for (const seg of el.segments)
					for (const tg of seg.tags)
						if (lf >= tg.frameStart && lf <= tg.frameEnd)
							push(tg.tag, tg.prompt ?? tg.spec?.name ?? '', tg.spec?.color ?? 'var(--accent-color)', {
								pipeId: pipe.id,
								segmentId: seg.id,
								tagId: tg.id,
								tagType: tg.tag,
							});
			} else if (lf >= el.frameStart && lf <= el.frameEnd) {
				push(el.tag, el.prompt ?? '', 'var(--accent-color)');
			}
		}
		// Priority order (rev2): when space forces a subset, the tags that
		// drive the shot survive first (scene/camera/light over zoom/rotation).
		const PRIO: Record<string, number> = { scene: 0, camera: 1, lighting: 2, effect: 3, transition: 4, zoom: 5, rotation: 6, sound: 7 };
		rows.sort((a, b) => (PRIO[a.label] ?? 9) - (PRIO[b.label] ?? 9));
		return { frame: selectedFrame ?? 0, rows };
	});
	// Chip click → the same TagPromptModal the pipe uses (rev2). The modal
	// persists via updateTagPromptAction itself; onConfirm just clears the
	// edit target (the store notify re-derives the chips).
	let chipTagEdit = $state<{ pipeId: string; segmentId: string; tagId: string; tagType: TagType; prompt: string } | null>(null);
	let chipTagOpen = $state(false);
	function openChipTag(row: SideStopRow) {
		if (!row.tagKey) return;
		chipTagEdit = { ...row.tagKey, prompt: row.prompt };
		chipTagOpen = true;
	}
	// Director-tab running indicator for the strip badge (design §1 guard:
	// an in-flight run must stay visible while the user is on another tab
	// of the same session). Session switch resets it with the tab.
	let directorRunning = $state(false);
	// Mobile Bins drawer (final-presets R5): open state for the ≤900px
	// off-canvas projects column. Desktop ignores it (CSS-gated).
	let binsOpen = $state(false);
	// Narrow/portrait bottom sheet (rev2): ToolsPanel slides up from the
	// bottom edge; closed = 37px handle peek. Desktop ignores it (contents).
	let toolsOpen = $state(false);
	// Narrow shell (final-presets R5 rev2): true phone widths AND the
	// portrait/single layout modes take the mobile variant (drawer Bins,
	// stacked sheet, icon tabs) at any window width. Resize listener only
	// writes viewportW (never reads it) — no effect loop.
	let viewportW = $state(typeof window !== 'undefined' ? window.innerWidth : 1440);
	$effect(() => {
		const onResize = () => {
			viewportW = window.innerWidth;
		};
		window.addEventListener('resize', onResize);
		return () => window.removeEventListener('resize', onResize);
	});
	const isNarrow = $derived(viewportW <= 900 || layoutMode === 'portrait'); // rev2: Portrait = mobile shell; Single keeps desktop shell (side panels hidden via .single-mode CSS)
	// Design §1 "badge ownership": the non-Pipes tab's own quiet badge (Extract
	// "n sections" / Scoreboard "stale"), pushed up from DirectorPanel so the
	// .preview-meta row shows it in place of pipe-count.
	let tabMeta = $state({ extractSections: 0, stale: false });
	// Reset the tab badge when the active tab or session changes (session-keyed
	// state, design §1 guard 2 — never carry a hidden tab's badge).
	$effect(() => {
		void composerTab;
		void selectedSessionId;
		tabMeta = { extractSections: 0, stale: false };
	});
	let error = $state<string | null>(null);
	let loading = $state(false);

	// Derived state
	let selectedProject = $derived(
		projects.find(p => p.id === selectedProjectId) || null
	);

	// PHASE 1 single-producer bridge. The composer DATA lives in the
	// `sessions` Map (composerStore) — loadSession / hydrateSessions / every
	// update* / attach* / markRefStatus path writes there. The `projects`
	// tree is demoted to a read-only INDEX (id / name / mtime / pipes:[]).
	// We must NOT deep-copy the composer row back into the tree (that was
	// Producer A/B and the heap ratchet). Instead: a per-session revision
	// counter, bumped by the store's single mutation trigger
	// (notifyUpdate → setOnUpdate) and the load/hydrate paths. `selectedSession`
	// tracks that revision and reads the store directly, returning a fresh
	// SHALLOW top-level shell so child props re-render — while the heavy
	// pipes/refs arrays stay shared by reference with the store (one copy
	// at a time, no deep clone, no whole-projects rebuild).
	let sessionRevisions = $state<Record<string, number>>({});
	// Idempotent: set when the store has real data for a session (beyond
	// the pre-load shell). Effects keyed on this fire exactly ONCE per
	// session load (empty→populated transition), not on every revision.
	// Plain object (not Set) because Svelte 5 reliably tracks plain-object
	// property sets in effects; Set.has() is not a reliable effect dep.
	let sessionLoaded = $state<Record<string, boolean>>({});
	function markSessionLoaded(id: string) {
		if (!sessionLoaded[id]) sessionLoaded[id] = true;
	}
	function clearSessionLoaded(id: string) {
		delete sessionLoaded[id];
	}
	function touchSession(id: string) {
		sessionRevisions[id] = (sessionRevisions[id] ?? 0) + 1;
	}

	// Per-session save state for the topbar chip (S4): 'unsynced' from the
	// moment a mutation lands (setOnUpdate), 'saving' while its debounced
	// persist runs, back to 'saved' only when that persist completes without
	// a newer mutation having landed mid-flight (revision compare).
	type SaveState = 'saved' | 'saving' | 'unsynced';
	let saveStates = $state<Record<string, SaveState>>({});
	const saveInFlight = new Map<string, Promise<void>>();

	// Undo/redo availability for the preview-meta buttons (S2): the store
	// history is plain TS, so re-derive off the session revision the store's
	// onUpdate already bumps on every mutation (and on undo/redo publish).
	const histState = $derived.by(() => {
		const id = selectedSessionId;
		if (!id) return { canUndo: false, canRedo: false };
		void sessionRevisions[id];
		return { canUndo: canUndo(id), canRedo: canRedo(id) };
	});

	// Save-chip state for the SELECTED session (S4). Reading
	// `saveStates[id]` on the $state record tracks that session's entry;
	// unknown/never-mutated sessions read as 'saved'.
	const saveChipState = $derived.by(() => {
		const id = selectedSessionId;
		if (!id) return null;
		return saveStates[id] ?? 'saved';
	});

	// PHASE 1 FIX (v4, final) — single-producer bridge, PURE, no loop hazard.
	//
	// v1 (lazy $derived over the plain Map) got stuck on one session. v2/v3
	// replaced it with a $state written by an $effect that produces a fresh
	// `{...}` object every re-run — a WRITE at the root of the tree that feeds
	// `pipes`, `activePipe` and every child prop. Combined with the child
	// effects that write back (e.g. DirectorPanel onApplied → touchSession),
	// that write-what-you-read shape pins the main thread — and on the
	// mount/restore path it freezes the app at STARTUP.
	//
	// v4: a pure $derived.by. It READS three reliably-tracked reactive inputs
	// — selectedSessionId ($state string), sessionRevisions[id] ($state
	// property bumped by touchSession on every store mutation), and the
	// projects index ($state array) — and returns store-first with a
	// pre-load shell fallback. A derived never writes, so this node cannot
	// participate in a write cycle; it re-evaluates only when a tracked
	// input changes and is cached otherwise. Fewer writes = less churn.
	let selectedSession = $derived.by(() => {
		const id = selectedSessionId;
		// Track the revision so any store mutation of this session re-runs
		// the derived; Svelte 5 tracks the in-place $state property read.
		const rev = id ? sessionRevisions[id] ?? 0 : 0;
		void rev;
		const proj = projects.find((p) => p.id === selectedProjectId) || null;
		if (!proj || !id) return null;
		const s = sessions.get(id);
		if (s) return { ...s };
		// Pre-load shell (pipes: []) while loadSession is in flight. The
		// shell is read-only here — a placeholder, not a second producer.
		const shell = proj.sessions.find((x) => x.id === id);
		return shell ? { ...shell } : null;
	});

	// Keyboard navigation for playhead
	let selectedFrame = $state<number>(0);
	let activePipeIdx = $state<number | null>(null);
	let pipes = $derived(selectedSession?.pipes ?? []);

	// Context-sensitive tool-panel focus. The ComposerPanel is the source of
	// truth (it refines focus as the user works: session → pipe → tag).
	// Project level = summary only; session = video settings + generation.
	let focus = $state<ComposerFocus>({ level: 'project' });
	$effect(() => {
		// Depend ONLY on the session ID. The effect reads session.id, which
		// is stable in both the pre-load tree shell and the loaded store data,
		// so no revision/loaded signal is needed here. Reading the session
		// via untrack avoids tracking the fresh shell object (infinite loops).
		void selectedSessionId;
		const session = untrack(() => selectedSession);
		// No active session → project summary view.
		if (!session) {
			focus = { level: 'project' };
			return;
		}
		// With a session, the panel drives session/pipe/tag; on session
		// change, fall back to the session level until the panel refines it.
		if (focus.level === 'project' || (focus.level === 'session' && focus.id !== session.id)) {
			focus = { level: 'session', id: session.id };
		}
	});
	// Restore the latest pipe preview after backend hydration. The preview is
	// scoped per session so switching away and back returns to the SAME pipe
	// the user last opened here (lastPreviewPipeBySession), not the first
	// pipe that happens to have a last-gen video.
	const LAST_PREVIEW_CAP = 24;
	let lastPreviewPipeBySession = new Map<string, string>();
	function evictOldLastPreview(): void {
		if (lastPreviewPipeBySession.size <= LAST_PREVIEW_CAP) return;
		for (const key of lastPreviewPipeBySession.keys()) {
			if (lastPreviewPipeBySession.size <= LAST_PREVIEW_CAP) break;
			lastPreviewPipeBySession.delete(key);
		}
	}
	// True when the top-panel preview shows the composed session video
	// (all pipes spliced) instead of a single pipe's last-gen clip. Drives
	// the frame bounds: a composed video spans the SUM of the pipes.
	let previewIsSessionVideo = $state(false);
	// Attach a composed session video to the top-panel preview AND mirror it
	// into the ToolsPanel's Preview section in one step. Returns false when the
	// media URL could not be resolved (path moved / not under a media root).
	// Fail fast if the active session changed while the media read was in
	// flight — a stale result must not clobber the preview the user just
	// attached on the NEW session (attachSessionVideo is async).
	async function attachSessionVideo(path: string, label: string): Promise<boolean> {
		const before = selectedSessionId;
		logComponentEndpoint(`[GEN] step ${selectedSessionId ?? '-'} attach-start path=${path}`);
		// Preview variant: the top-panel video uses the small `.proxy.mp4`
		// sibling (≈218KB, bounded by panel height) NOT the full-res
		// session.mp4 (10MB, 1280×720). This is the dominant GPU texture
		// term per switch: full-res video decode allocates ~80MB of
		// GPU textures for reference frames, the proxy ~15MB. Over 13
		// fast switches the old textures haven't been reclaimed before
		// the new ones start → 669MB GPU process spike → AMD driver
		// watchdog crash. If no proxy sibling exists the media handler
		// serves the original (backfill creates proxies on session open).
		const url = await toMediaUrl(path, { variant: 'preview' }).catch((e) => {
			swallow('attach-toMediaUrl preview resolve failed — falling back to no preview', e);
			return null;
		});
		logComponentEndpoint(`[GEN] step ${selectedSessionId ?? '-'} attach-toMediaUrl-done url=${url ? 'yes' : 'null'}`);
		if (url && before !== selectedSessionId) {
			// The user switched sessions mid-flight: only honor the attach when
			// it still targets the session that was selected at call time.
			return false;
		}
		if (!url) return false;
		// Bug batch nov19 (item 1): the composed session video lives at a FIXED
		// path (session-video/session.mp4 + its .proxy sibling), so every
		// re-compose resolves to the IDENTICAL URL string — the <video> src
		// attribute never changes and the element never reloads the new file
		// (the "loading…" overlay could stick over the OLD clip). A run-unique
		// query forces a fresh attribute + a new HTTP cache key. Safe: the
		// media handler decodes only request.uri().path() (media_protocol.rs),
		// the query is ignored server-side.
		const bustedUrl = `${url}${url.includes('?') ? '&' : '?'}v=${Date.now()}`;
		previewIsSessionVideo = true;
		previewVideo = { url: bustedUrl, label };
		previewMediaPath = path;
		toolsSessionVideo = { url: bustedUrl, label };
		if (selectedSessionId) lastComposedSessionVideo = { sessionId: selectedSessionId, url: bustedUrl, label, path };
		return true;
	}
	// Flip the top-panel ownership back off the session video when the user
	// deliberately picks a per-pipe preview. NOTE: lastComposedSessionVideo
	// (the record of the last composed session video) is intentionally KEPT —
	// the tool-panel "Open in preview" button uses it to re-attach the session
	// video to the top panel on demand.
	function detachSessionVideo() {
		previewIsSessionVideo = false;
	}
	// Last successfully composed session video, keyed to the session it was
	// composed for. Persists across top-panel preview switches so the
	// tool-panel "Open in preview" can re-attach it on demand.
	let lastComposedSessionVideo = $state<{ sessionId: string; url: string; label: string; path: string } | null>(null);
	// Re-attach the composed session video to the top panel (the tool-panel
	// "Open in preview" affordance). Restores the full-session frame space
	// after the user switched the top panel to a single pipe clip. No-op when
	// the top panel already shows it (avoids a needless blob reload).
	function openSessionPreview() {
		if (!lastComposedSessionVideo || lastComposedSessionVideo.sessionId !== selectedSessionId) return;
		if (previewVideo?.url === lastComposedSessionVideo.url) return;
		previewIsSessionVideo = true;
		previewVideo = { url: lastComposedSessionVideo.url, label: lastComposedSessionVideo.label };
		previewMediaPath = lastComposedSessionVideo.path;
		toolsSessionVideo = { url: lastComposedSessionVideo.url, label: lastComposedSessionVideo.label };
	}
	// Play outside (2a+): open the currently-attached preview's on-disk file
	// in the OS's default player. The backend command re-validates the path
	// against the media roots (same guard as read_media_file) and spawns the
	// platform opener. Browser/dev: no backend → affordance stays hidden.
	async function handlePlayOutside() {
		if (!isTauri() || !previewMediaPath) return;
		// A degraded generation (CDN egress gate blocked the local download)
		// leaves a REMOTE url in `lastGeneration.videoPath` — the backend
		// media-root guard rejects it, so a remote value must open in the
		// default browser instead of the OS player.
		if (!isLocalPath(previewMediaPath)) {
			try {
				const w = window.open(previewMediaPath, '_blank', 'noopener,noreferrer');
				if (w) flashToast('Opened in browser (local download pending)', 'info');
				else flashToast('Browser blocked the popup — copy the URL from the clip panel', 'error');
			} catch {
				flashToast('Could not open the remote video', 'error');
			}
			return;
		}
		try {
			await invoke('open_media_in_player', { input: { path: previewMediaPath } });
			flashToast('Opened in system player', 'info');
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		}
	}
	async function restoreSelectedPreview(session: SessionData | null) {
		const sid = session?.id;
		if (!sid || !session) return;
		// A successfully composed session video (group auto-compose) is the
		// top-level preview target — the full session timeline, not a single
		// pipe clip. It takes precedence over any pipe's last-gen video. The
		// attach runs through attachSessionVideo so it is also mirrored into
		// the ToolsPanel preview section (see syncCompose / compose button).
		//
		// P3 cross-session leak guard: `groupSessionVideoPath`/`groupComposeState`
		// are GLOBAL state armed asynchronously by the LAST finished group-restore,
		// so on a fast A→B swing they can still point at session A's video while we
		// are restoring session B. The owning session is tracked in
		// `groupSessionVideoOwner`; only attach when the owner matches the session
		// being restored (or no owner was claimed — the safe legacy behavior). A
		// foreign path falls through to B's own session video below, so B's panel
		// never shows A's composed video ("preview doesn't switch" bug).
		if (groupSessionVideoPath && groupComposeState === 'done' &&
			(!groupSessionVideoOwner || groupSessionVideoOwner === sid)) {
			// A composed session video owns the top panel even when a pipe
			// preview was attached earlier — always re-attach (refreshing
			// the tool-panel mirror too), never early-return.
			const ok = await attachSessionVideo(groupSessionVideoPath, `${session.name} — session video`);
			if (!ok) {
				// Media read failed (file missing / outside the media root):
				// leave whatever preview is showing rather than blanking it.
				return;
			}
			return;
		}
		// No session video for this session: clear whatever is attached so the
		// panels reflect the NEW session. This is the cross-session leak guard:
		// toolsSessionVideo / lastComposedSessionVideo can still hold the
		// PREVIOUS session's composed video (attachSessionVideo mirrors the
		// tool panel on the same attach), so without this the tool panel would
		// keep showing the other session's full video — exactly the "another
		// session's full video appears as the session preview" bug.
		if (previewIsSessionVideo || toolsSessionVideo || (lastComposedSessionVideo && lastComposedSessionVideo.sessionId !== sid)) {
			previewVideo = null;
			previewIsSessionVideo = false;
			previewMediaPath = null;
			toolsSessionVideo = null;
			lastComposedSessionVideo = null;
		}
		// Session-level composed video persisted in the composer row: a manual
		// "Compose video" (or a group auto-compose after a restart, when the
		// group row itself is not restorable) re-attaches here, so the tool
		// panel shows the full-session video on every re-open of the session.
		// A missing file falls through to the pipe-clip fallback.
		if (session.sessionVideoPath) {
			const ok = await attachSessionVideo(session.sessionVideoPath, `${session.name} — session video`);
			if (ok) return;
		}
		// Fall back to a single-pipe last-gen video only when nothing is
		// attached yet; a session video that's already showing wins. Note the
		// `previewIsSessionVideo` reset: single-pipe previews span only that
		// pipe's length, so the frame bounds must not stay on the composed sum.
		if (previewVideo) return;
		previewVideo = null;
		previewIsSessionVideo = false;
		previewMediaPath = null;
		const savedPipeId = lastPreviewPipeBySession.get(sid);
		// Prefer the previously-selected pipe (if it still has a video);
		// otherwise fall back to the first pipe with a last-gen video.
		const pipe =
			(savedPipeId
				? session.pipes.find((p) => p.id === savedPipeId && p.lastGeneration?.videoPath)
				: undefined) ??
			session.pipes.find((p) => p.lastGeneration?.videoPath);
		if (!pipe?.lastGeneration?.videoPath) return;
		// Preview variant: the top-panel <video> uses the small `.proxy.mp4`
		// sibling (≈218KB) so the decode buffer stays small on switch. The
		// media handler serves the original if the proxy is missing.
		const url = await toMediaUrl(pipe.lastGeneration.videoPath, { variant: 'preview' });
		if (url) {
			previewVideo = { url, label: pipe.name };
			previewMediaPath = pipe.lastGeneration.videoPath;
		}
	}

	$effect(() => {
		// Depend on the session ID and the idempotent loaded-flip so this
		// effect re-runs exactly ONCE when the store populates the session
		// (loadSession → markSessionLoaded), not on every composer keystroke
		// (which the per-mutation revision would cause).
		//
		// CRITICAL (Session-8 freeze root cause): the effect's ONLY reactive
		// deps must be `selectedSessionId` + the loaded-flip. restoreSelectedPreview
		// reads AND writes the preview $state (previewIsSessionVideo /
		// toolsSessionVideo / lastComposedSessionVideo / previewVideo); if this
		// effect tracked those reads, the attach write would invalidate its own
		// reads → re-run → re-attach → write → re-fire: a write-what-you-read
		// loop that pins the main thread (the 1300× attach-start flood in the
		// log). Group-state changes are handled by the group event handlers
		// directly, so this effect must NOT re-fire on them. Wrap the whole
		// restore in untrack() so no preview/group read becomes a tracked dep —
		// the effect is a single terminal producer, exactly once per load.
		void selectedSessionId;
		if (selectedSessionId) void sessionLoaded[selectedSessionId];
		const session = untrack(() => selectedSession);
		void untrack(() => restoreSelectedPreview(session));
	});

	// the generated pieces (its own artifact length) — NOT a mechanical sum of
	// the pipes. Until that artifact is persisted (session-video entity, not
	// yet modeled), the placeholder is the longest pipe (answer 1c). Pipes are
	// 8n+1, so the max stays 8n+1.
	// A composed session video concatenates EVERY pipe, so its length is the
	// SUM of the pipes' frame counts — not the longest single pipe. When the
	// session video is the preview target, the carousel/frame bounds must span
	// the full timeline; otherwise they stay on the longest pipe (composer
	// editing mode, where the user is still shaping one pipe at a time).
	let totalFrames = $derived.by(() => {
		const pipeMax = pipes.length > 0 ? Math.max(...pipes.map(p => p?.lengthFrames ?? 0)) : 241;
		if (previewIsSessionVideo && pipes.length > 0) {
			// Actual composed length: sum minus the signed overlap cuts the
			// video was composed with (rev2 — the raw sum overstated the
			// bounds and produced "out of range" slots past the real end).
			const sum = pipes.reduce((sum, p) => sum + (p?.lengthFrames ?? 0), 0);
			const overlap = selectedSession?.sessionVideoOverlap ?? null;
			let cuts = 0;
			if (overlap) for (const v of Object.values(overlap)) cuts += v > 0 ? v : -v;
			return Math.max(1, sum - cuts);
		}
		// Single-pipe preview: bounds are the PREVIEWED pipe's own length
		// (rev2 unifies the carousel frame space across both preview targets;
		// the longest-pipe placeholder let the center frame run past the clip).
		const previewIdx = previewMediaPath
			? pipes.findIndex((p) => p.lastGeneration?.videoPath === previewMediaPath)
			: -1;
		return previewIdx >= 0 ? (pipes[previewIdx]?.lengthFrames ?? pipeMax) : pipeMax;
	});
	let activePipe = $derived(selectedSession?.pipes[activePipeIdx ?? 0] ?? selectedSession?.pipes[0] ?? null);

	/** Video aspect ratio (width/height) for the current session — derived from
	 *  orientation + resolution via RESOLUTION_DIMS. Passed to Frame →
	 *  FrameCarousel so cards size to the true video aspect (no crop on
	 *  portrait sessions). null when no session is selected. */
	let videoAspect = $derived.by((): number | null => {
		// Portrait layout (rev2) = mobile mode: preview pinned to 9:16, the
		// most popular phone-native format, regardless of session preset.
		if (layoutMode === 'portrait') return 9 / 16;
		const session = selectedSession;
		if (!session) return null;
		try {
			const res = (session.resolution ?? '720p') as ResolutionPreset;
			const ori = (session.orientation ?? 'horizontal') as Orientation;
			const dims = RESOLUTION_DIMS[res][ori];
			return dims.width / dims.height;
		} catch {
			return null;
		}
	});

	// ── Session-video frame space ─────────────────────────────────────────────
	// The composed session video splices every pipe clip back-to-back in
	// orderIndex order (the Rust compose core's concat order), so its global
	// frame space is the SUM of the pipes' frame counts. The mapping below is
	// the inverse of that sum: a global frame belongs to the pipe whose
	// cumulative range contains it, and every pipe's composer ruler offsets
	// the global playhead by that pipe's start — the same walk, read two ways.
	// The mapping math (starts / frameToPipe / local clamp / raw start) is
	// unit-tested in src/lib/sessionVideoLayout.ts; the deriveds below just
	// thread it through the session-video vs. composer-mode switch.
	const sessionVideoLayout = $derived.by(() =>
		previewIsSessionVideo
			? computeSessionVideoLayout(pipes, selectedSession?.sessionVideoOverlap ?? null)
			: null
	);

	// Sliding the session-video carousel (or the top-panel frame step / arrow
	// keys) moves the GLOBAL playhead. When the spliced video is the preview
	// target, that move selects the pipe whose segment the frame lands in, so
	// the composer highlights the owning pipe as the user sweeps.
	// Pin the active pipe to the session-video playhead ONCE when session-video
	// mode activates (attachSessionVideo / session switch). The selectedFrame
	// read is UNTRACKED: the effect fires only on previewIsSessionVideo /
	// sessionVideoLayout changes, NOT on every carousel scrub tick. The old
	// tracked read re-ran the effect on every frame step → wrote activePipeIdx
	// → 11-pipe mediaActive / localFrameForPipe re-eval → 700 ms Svelte
	// scheduler flush (the "fed"-session cascade confirmed by the stallWatch
	// stack ring: `Fy` = Svelte scheduler, 703 ms RTT, every cycle). In
	// composer mode the pipe highlight follows the user's pipe-click directly;
	// in session-video mode it pins to the playhead on attach only.
	let lastPinnedGlobalFrame = $state<number | null>(null);
	$effect(() => {
		if (!previewIsSessionVideo || !sessionVideoLayout) return;
		const f = untrack(() => selectedFrame);
		if (lastPinnedGlobalFrame === f) return;
		lastPinnedGlobalFrame = f;
		activePipeIdx = sessionVideoLayout.frameToPipe(f);
		});

		// Scroll-follow hint: the pipe owning the global playhead, recomputed as the
		// carousel sweeps. Unlike activePipeIdx (writing it per scrub tick cascaded
		// an 11-pipe mediaActive/localFrameForPipe re-eval — the 700ms flush above),
		// this is a lightweight scroll-only target: it changes only when the playhead
		// crosses a pipe boundary, and ComposerPanel uses it purely for scrollIntoView
		// so the pipes column follows the frame pins without touching focus/media.
		const playheadPipeIdx = $derived(
		previewIsSessionVideo && sessionVideoLayout
			? sessionVideoLayout.frameToPipe(selectedFrame ?? 0)
			: null
		);

		// A per-pipe ruler renders its own frame space (0..pipe.lengthFrames). In
	// session-video mode the global playhead is offset by that pipe's start in
	// the spliced timeline, clamped to the pipe's bounds — so the pin sits at
	// the right local position on whichever pipe owns the current frame. null
	// = not in session-video mode (rulers take selectedFrame as-is).
	const localFrameForPipe = $derived.by(() => {
		if (!previewIsSessionVideo || !sessionVideoLayout) return null;
		return (pipeIdx: number): number =>
			localFrameForPipeLib(sessionVideoLayout, pipes, pipeIdx, selectedFrame);
	});

	// Sibling of the clamp above, WITHOUT it: the raw spliced start of pipe i,
	// passed to each ruler so a local-frame write-back (ruler click / element
	// drag) can be converted back to the GLOBAL session-video playhead.
	// 0 in plain composer mode.
	const pipeStartForPipe = $derived.by(() => {
		if (!previewIsSessionVideo || !sessionVideoLayout) return null;
		return (pipeIdx: number): number =>
			pipeStartForPipeLib(sessionVideoLayout, pipes, pipeIdx);
	});

	// Settings (Phase 2): live object + re-sync on store change. The store
	// replaces its object on every commit, so a plain reassignment re-renders.
	let settings = $state<Settings>(getSettings());
	// Provider status snapshot (P6): per-kind key presence + configured flag,
	// recomputed by the store on profile load and on every settings change.
	// The chip reads this instead of sniffing apiKey off the live settings.
	let providerStatus = $state(getProviderStatus());
	// Load-lifecycle flag (P6b): true while the active profile's settings are
	// still in flight. Re-read on every store notification (load settles →
	// false; a profile switch kicks off a new load → true), so the chip never
	// asserts key presence off the default-seeded snapshot.
	let providerLoading = $state(isSettingsLoading());

	// ── S6 onboarding ───────────────────────────────────────────────────────
	// The checklist derives from live workspace state (provider readiness =
	// any slot's documented `configured` flag in ProviderStatusSnapshot:
	// url + key + model present, keyless presets exempt). Content checks
	// read the composer store Map — the projects tree carries INDEX shells
	// (pipes: []), so it cannot answer "has anything been generated?".
	let createProjectSignal = $state(0);
	let sampleRunning = $state(false);
	let onboardingDismissed = $state(false);
	function onboardingKey(): string {
		return `vm-onboarding-dismissed-${userName}`;
	}
	// Read the dismissal reactively on userName, not in onMount: App
	// mounts Workspace with an empty userName and only restores the saved
	// name in its own onMount afterwards, so a one-shot mount read would
	// look up the wrong key ("vm-onboarding-dismissed-") and miss.
	let dismissedFor = '';
	$effect(() => {
		if (!userName || dismissedFor === userName) return;
		dismissedFor = userName;
		try {
			onboardingDismissed = localStorage.getItem(onboardingKey()) === '1';
		} catch (e) {
			// Storage unavailable (private mode / no DOM): checklist just shows.
			swallow('onboarding: localStorage unavailable — checklist shows every mount', e);
		}
	});
	const onboardingSteps = $derived.by(() => {
		// The store Map is plain (untracked): read the selected session's
		// revision so content changes in it re-derive the checklist.
		if (selectedSessionId) void sessionRevisions[selectedSessionId];
		return computeOnboardingSteps({
			userName,
			providerReady: Object.values(providerStatus).some((s) => s.configured),
			projectCount: projects.length,
			sessionCount: projects.reduce((n, p) => n + p.sessions.length, 0),
			hasContent: [...sessions.values()].some((s) =>
				s.pipes.some((p) => p.keyframes.length > 0 || p.subjectReferences.length > 0 || p.lastGeneration),
			),
		});
	});
	const onboardingVisible = $derived(!onboardingDismissed && onboardingSteps.some((s) => !s.done));
	function dismissOnboarding() {
		onboardingDismissed = true;
		try {
			localStorage.setItem(onboardingKey(), '1');
		} catch (e) {
			// Storage unavailable: dismissal lasts for this mount only.
			swallow('onboarding: localStorage unavailable — dismissal lasts this mount only', e);
		}
	}
	// S11: pinned projects/sessions for the panel's Pinned section.
	// Persisted per user in localStorage (same reactive-read pattern as
	// the onboarding dismissal above); stale ids simply match nothing.
	let pinnedProjectIds = $state<string[]>([]);
	let pinnedSessionIds = $state<string[]>([]);
	let pinnedFor = '';
	$effect(() => {
		if (!userName || pinnedFor === userName) return;
		pinnedFor = userName;
		try {
			const raw = localStorage.getItem(`vm-pinned-${userName}`);
			if (raw) {
				const parsed = JSON.parse(raw);
				pinnedProjectIds = Array.isArray(parsed?.projects) ? parsed.projects : [];
				pinnedSessionIds = Array.isArray(parsed?.sessions) ? parsed.sessions : [];
			}
		} catch (e) {
			// Storage unavailable / corrupt: pins start empty this mount.
			swallow('pins: localStorage unavailable/corrupt — pins start empty this mount', e);
		}
	});
	function togglePin(kind: 'project' | 'session', id: string) {
		if (kind === 'project') {
			pinnedProjectIds = pinnedProjectIds.includes(id)
				? pinnedProjectIds.filter((x) => x !== id)
				: [...pinnedProjectIds, id];
		} else {
			pinnedSessionIds = pinnedSessionIds.includes(id)
				? pinnedSessionIds.filter((x) => x !== id)
				: [...pinnedSessionIds, id];
		}
		try {
			localStorage.setItem(
				`vm-pinned-${userName}`,
				JSON.stringify({ projects: pinnedProjectIds, sessions: pinnedSessionIds }),
			);
		} catch (e) {
			// Storage unavailable: pins last for this mount only.
			swallow('pins: localStorage unavailable — pins last this mount only', e);
		}
	}
	// S13/S20: panel layout (resizable/collapsible, persisted per user)
	// lives in the panelLayout runes factory; widths feed CSS vars on
	// .workspace-body (--left-w / --tools-w).
	const panelLayout = createPanelLayout(() => userName);
	const { toggleLeftCollapsed, toggleRightCollapsed, startPanelDrag } = panelLayout;

	async function handleOnboardingStep(id: OnboardingStepId) {
		switch (id) {
			case 'provider':
				settingsTab = 'providers';
				showSettings = true;
				break;
			case 'project':
				createProjectSignal += 1;
				break;
			case 'session': {
				const pid = selectedProjectId ?? projects[0]?.id;
				if (pid) await handleCreateSession(pid);
				else createProjectSignal += 1;
				break;
			}
			case 'sample':
				void handleTrySample();
				break;
			case 'name':
				break;
		}
	}
	const SAMPLE_IDEA =
		'A lighthouse keeper watches a storm roll in over the sea at dawn, slow push-in as waves crash against the rocks.';
	async function handleTrySample() {
		if (sampleRunning) return;
		if (!isTauri()) {
			flashToast('The sample run needs the desktop app', 'info');
			return;
		}
		sampleRunning = true;
		try {
			// Bootstrap: both create handlers select their new record
			// synchronously (handleCreateProject sets selectedProjectId;
			// handleCreateSession sets selectedSessionId), so the $state
			// reads below are fresh once each await settles.
			let sid = selectedSessionId;
			if (!sid) {
				if (projects.length === 0) await handleCreateProject({ name: 'Sample project' });
				const pid = selectedProjectId ?? projects[0]?.id;
				if (!pid) throw new Error('No project available for the sample');
				await handleCreateSession(pid);
				sid =
					selectedSessionId ??
					projects.find((p) => p.id === pid)?.sessions.at(-1)?.id ??
					null;
			}
			if (!sid) throw new Error('Could not create a sample session');
			const doc = await runFlow(sid, SAMPLE_IDEA);
			await applyFlow(sid, doc.flowVersion, true);
			if (sid === selectedSessionId) composerTab = 'pipes';
			flashToast('Sample ready — explore the pipes, then make it yours', 'info');
		} catch (e) {
			flashToast(`Sample run failed: ${e}`, 'error');
		} finally {
			sampleRunning = false;
		}
	}
	const emptyPrimaryLabel = $derived(projects.length === 0 ? 'Create a project' : 'New session');
	async function handleEmptyPrimary() {
		if (projects.length === 0) {
			createProjectSignal += 1;
		} else {
			const pid = selectedProjectId ?? projects[0]?.id;
			if (pid) await handleCreateSession(pid);
		}
	}
	// Named + kept: setOnSettingsChange is ADDITIVE (multi-listener store), so
	// this settings/providerStatus re-sync must coexist with the ffmpeg
	// re-probe listener below — and onDestroy removes exactly this one.
	const onSettingsChangeSync = () => {
		settings = getSettings();
		providerStatus = getProviderStatus();
		providerLoading = isSettingsLoading();
	};
	setOnSettingsChange(onSettingsChangeSync);

	// Profile change: Workspace stays mounted across account switches (App
	// keeps it in the {:else} branch), so onMount never re-runs and the
	// provider key snapshot would stay stale for the NEW profile. Watch
	// userName: when it changes, resolve the NEW profile's id and load
	// settings under THAT id (the provider key + settings live under the
	// hashed profile id, and loadProjects lazily re-resolves it on next
	// call). The store then recomputes providerStatus + notifies, refreshing
	// the chip. Skips the initial run (the onMount path already loaded).
	// svelte-ignore state_referenced_locally — intentional: capture initial userName to detect changes
	let lastLoadedUserName = $state(userName);
	$effect(() => {
		if (userName === lastLoadedUserName) return;
		lastLoadedUserName = userName;
		if (!isTauri() || !userName) return;
		void (async () => {
			// Resolve the backend profile id for this userName BEFORE loading,
			// so the store never loads under the previous profile's id.
			let id = userProfileId && lastLoadedProfile === userName ? userProfileId : null;
			if (!id) {
				const profileResult = await invoke('get_user_profile', { input: { userName } });
				id = profileResult as string;
				userProfileId = id;
				lastLoadedProfile = userName;
			}
			// The store's generation guard keeps a slow in-flight load from
			// clobbering a just-saved key.
			await loadSettings(id);
		})();
	});

	// Media-mode UI driver (docs/agnes-model-catalog.md, Q7): the configured
	// video model spec carries the row-visibility rules for the pipe UI.
	const videoModelSpec = $derived.by(() => {
		const p = getPreset(settings.providers.video.preset);
		return p ? (getModel(p, settings.providers.video.model) ?? null) : null;
	});

	// ── Generation flow state (pipe-level, decisions D1–D9) ─────────────────
	// brokenRefs: `${pipeId}:${refId}` of references whose URL failed the
	// accessibility check (D5) — chips are red-out until re-validated.
	let brokenRefs = $state<Set<string>>(new Set());
	// Live "working" refs: `${pipeId}:${refId}` of image stages in an ACTIVE
	// (non-terminal) task that are queued / generating / rate-limited. Drives
	// a blue "in-queue" cue on the chip dot (the "is my generation moving?"
	// signal). Terminal errors already flip the ref's own status to 'error'
	// (red dot), so only the in-flight positive state needs this derived set.
	const workingRefs = $derived.by(() => {
		const s = new Set<string>();
		const views = [activeTask, ...Object.values(groupTaskViews)].filter(
			(v): v is GenerationTaskView => !!v && !isTerminalTaskStatus(v.status),
		);
		for (const v of views) {
			for (const stage of v.stages) {
				if (stage.kind === 'video') continue;
				if (
					stage.status === 'generating' ||
					stage.status === 'rate-limited' ||
					stage.status === 'pending'
				) {
					s.add(`${v.pipeId}:${stage.sourceId}`);
				}
			}
		}
		return s;
	});
	// Last task's terminal view, kept after the active watch ends so a later
	// refresh on the SAME task (focus / refresh button) still works: the
	// in-memory registry drops terminal tasks once it sees them, so the
	// backend fallback (DB row) no longer carries requestLog — re-seeding
	// from the cached view keeps the expander functional across re-syncs.
	let lastTaskView = $state<GenerationTaskView | null>(null);
	let generateModalPipeId = $state<string | null>(null);
	let showGenerateModal = $state(false);
	let showProgressModal = $state(false);
	let activeTask = $state<GenerationTaskView | null>(null);
	let activeTaskId = $state<string | null>(null);
	let poller: PollHandle | null = null;
	let genUnlisten: (() => void) | null = null;
	// Tasks whose terminal state we've already processed, so a live event + an
	// on-demand refresh (focus / refresh button) + the fallback poll don't
	// double-apply the terminal side-effects.
	let terminalHandled = new Set<string>();
	// P4: groups whose terminal (error/cancelled) reopen has already been
	// surfaced (toast + red pill) in this app session. The restore body runs on
	// EVERY visit to a session whose last group failed, so without this the
	// "Generation failed: …" toast + error pill re-fire on every switch away
	// and back — the "stale generation error on every session move" noise.
	// First visit surfaces it; later visits keep the pill marker (state, not a
	// re-toast). Bounded like the other module Maps.
	let terminalNotified = new Set<string>();
	let previewVideo = $state<{ url: string; label: string } | null>(null);
	// The on-disk path of the file currently attached to the top-panel preview
	// (the source of `previewVideo`'s blob URL). "Play outside" hands this to
	// the backend's default-player opener — the blob URL itself is useless to
	// an OS player, so the path travels alongside it. null = nothing attached
	// (or a non-file source) → the play-outside affordance is hidden.
	let previewMediaPath = $state<string | null>(null);
	// Portable generation log entry for the active task (Phase 4): the
	// progress modal shows WHICH model made each piece. Attached synchronously
	// when the watch starts, so the modal has the run's state from the moment
	// it opens; re-assigned on the terminal upsert; cleared when the watch ends.
	let activeLogEntry = $state<GenerationLogEntry | null>(null);
	// Last generate-params capture: models + seed from the most recent
	// `confirmGenerate`, kept so a "Reset generation" (stop this task + resend)
	// can replay the exact same run without re-opening the generate modal.
	let lastGenerateParams = $state<{ pipeId: string; models: ModelSelection; seed: number | null } | null>(null);
	let showSessionGenerateModal = $state(false);
	// Item 10: the compose-select modal (pipe selection + signed boundary cuts).
	let composeSelectOpen = $state(false);
	let activeGroupId = $state<string | null>(null);
	let groupUnlisten: (() => void) | null = null;
	let groupTaskId: string | null = null;
	let groupPipeTaskIds = $state<Record<string, string>>({});
	let groupTaskViews = $state<Record<string, GenerationTaskView>>({});
	let groupStatus = $state<string | null>(null);
	let groupStale = $state(false);
	// Session-composition outcome of the LAST finished group for this session.
	// Set from `fetchGenerationGroup` (restoration + compose-terminal poll) so
	// the group modal can show a persisted compose error / session video
	// instead of presenting completion as a silent success.
	let groupComposeState = $state<string | null>(null);
	let groupComposeError = $state<string | null>(null);
	// Run-level error of the restored group (e.g. a transport failure that
	// aborted the whole group before any pipe finished). Surfaced on reopen
	// so a "stubbed with error" run is not silently invisible.
	let groupRunError = $state<string | null>(null);
	let groupSessionVideoPath = $state<string | null>(null);
	// P3: the session that `groupSessionVideoPath` belongs to. The path is a
	// GLOBAL armed asynchronously by the LAST finished group-restore, so it can
	// transiently point at a DIFFERENT session than the one currently being
	// restored (a fast A→B swing). The restore effect must only attach it when
	// the owner matches the session it is restoring — otherwise a foreign
	// session's composed video leaks into the new session's top panel ("preview
	// doesn't switch / another session's video shows"). null = no owner claimed.
	let groupSessionVideoOwner = $state<string | null>(null);
	// 0012 G8: the video-normalization params the last compose ran with,
	// snapshotted on the group row. Compared against the session's CURRENT
	// target + crop mode to flag a stale session video (the user changed
	// size/crop after the compose) instead of silently trusting it.
	let groupComposeSnapshot = $state<{
		cropModeUsed: string | null;
		targetWUsed: number | null;
		targetHUsed: number | null;
	} | null>(null);
	// 0012 G8: is the session's stored composed video stale relative to the
	// session's current target size + crop mode? `true` = the user changed
	// size/crop after the last compose — the UI offers a re-compose.
	const sessionVideoStale = $derived.by(() => {
		if (!groupComposeSnapshot || !selectedSession) return false;
		return isComposeStale(groupComposeSnapshot, selectedSession);
	});
	// Overall group progress (0..=1, the backend's stage-count-weighted
	// average across the group's pipes) + the compose step's live phase,
	// shown in the group modal so a long run reads as progress, not a freeze.
	let groupProgress = $state(0);
	let groupComposePhase = $state<string | null>(null);
	let restoredGroupSessionId = $state<string | null>(null);
	// P2 (bounded): a per-GROUP live snapshot, keyed by group id, written on
	// every poll tick of the displayed group. When the user switches AWAY from
	// a still-running group and BACK, the restore hydrates the display globals
	// synchronously from this record (O(1), no 0% flash, no re-fetch window)
	// instead of waiting for the async re-fetch to land. The record persists
	// across switches, so the "coming back shows correct live progress" case
	// is instant. Bounded like the other module Maps (the live group is the
	// hot one; terminal groups drop out on the next visit).
	type GroupLiveSnapshot = {
		pipeTaskIds: Record<string, string>;
		taskViews: Record<string, GenerationTaskView>;
		status: string | null;
		progress: number;
		composeState: string | null;
		composeError: string | null;
		sessionVideoPath: string | null;
		at: number;
	};
	let groupLiveRecords = new Map<string, GroupLiveSnapshot>();
	// ARCHITECTURE (single-transaction session switch):
	//   sessionEpoch  — monotonic counter, bumped on every handleSessionSelect.
	//   sessionSwitching — while true, no other user-initiated async work
	//                      (generation start, compose, …) may begin.
	// Every async body that outlives a switch captures `sessionEpoch` at
	// entry and aborts if it has advanced (cheap, no Svelte reactivity, no
	// closure capture). This replaces the scattered `isStale()` closures
	// and per-call `sid !== sessionId` re-checks with ONE serialization point
	// at the top of the UI tree.
	let sessionEpoch = $state(0);
	// generationArmEpoch — a monotonic counter bumped every time a NEW user-
	// initiated run arms its task watcher (startWatchingTask, both the
	// per-pipe and the session-group confirm paths). An in-flight
	// session-restore captures it at entry (via `isStale`, so EVERY
	// checkpoint inherits the check); a bump mid-restore means a new run
	// started for this session AFTER the restore began, and the restore's
	// async tail must NOT clobber that run's live UI (the no-group teardown's
	// stopWatching / activeTask=null / showProgressModal=false = the "press
	// Generate on a freshly-switched session → instantly minimized, no
	// progress bar" symptom). The restore's own re-arm of an EXISTING live
	// group (subscribeGroupWatcher) does NOT bump — only a new task start
	// does, so a restore can never invalidate itself.
	let generationArmEpoch = 0;
	let sessionSwitching = $state(false);
	// Live poll timer: while a group is running the per-pipe task views +
	// the group progress only move on terminal events, so the modal's bars
	// would sit at 0% for a whole pipe. A 2 s poll of the authoritative
	// group view (live in-memory, persisted fallback) keeps them accurate.
	let groupPollTimer: number | null = null;
	function stopGroupPoll(reason?: string) {
		if (groupPollTimer !== null) {
			window.clearInterval(groupPollTimer);
			groupPollTimer = null;
			if (reason) pipeEvent(`group poll disarmed: ${reason}`);
		}
	}
	function startGroupPoll() {
		stopGroupPoll();
		if (!isTauri()) return;
		groupPollTimer = window.setInterval(() => {
			const gid = activeGroupId;
			if (!gid || groupStale) { stopGroupPoll(); return; }
			void fetchGenerationGroup(gid).then((g) => {
				if (gid !== activeGroupId) return; // a new group took over
				// Merge the live per-pipe progress so the compact rows +
				// status chips track the exact stage state, not just terminals.
				// The backend's `p.progress` only advances at PIPE-TERMINAL
				// (0.0 while a pipe is in flight), so merging it blindly would
				// CLOBBER the live task's accurate progress — the "minimized
				// shows 10% while the modal shows 80%" bug. Adopt the backend
				// value only when it is ahead (terminal / higher); otherwise
				// keep the live value.
				const merged: Record<string, GenerationTaskView> = { ...groupTaskViews };
				for (const p of g.pipes) {
					if (!p?.pipeId) continue;
					const task = groupTaskViews[p.pipeId];
					if (!task) continue;
					if (p.taskId && p.taskId === task.taskId && p.progress !== undefined) {
						merged[p.pipeId] = { ...task, progress: Math.max(task.progress ?? 0, p.progress) };
					}
				}
				groupTaskViews = merged;
			// P2: persist the group's live display state so a switch-away +
			// switch-back can re-hydrate the modal/pill synchronously (no 0%
			// flash). One record per group; the live group is the only one that
			// ticks, so the map stays tiny.
			groupLiveRecords.set(gid, {
				pipeTaskIds: { ...groupPipeTaskIds },
				taskViews: merged,
				status: groupStatus,
				progress: groupProgress,
				composeState: groupComposeState,
				composeError: groupComposeError,
				sessionVideoPath: groupSessionVideoPath,
				at: Date.now(),
			});
			// P2 bound: the map is per-LIVE-group and drops on terminal, but a
			// pathological many-group lifetime should still be capped. Keep the
			// most recent 32.
			if (groupLiveRecords.size > 32) {
				for (const k of groupLiveRecords.keys()) {
					if (groupLiveRecords.size <= 32) break;
					groupLiveRecords.delete(k);
				}
			}
				// Recompute the "Overall" bar from the LIVE per-pipe views. The
				// backend's `g.progress` is a terminal-only average (per-pipe
				// values sit at 0 until each pipe finishes), so trusting it
				// makes the Overall bar lag badly ("10%") while the live rows
				// read "80%". Averaging the live views keeps them consistent.
				const liveVals = Object.values(merged);
				groupProgress = liveVals.length
					? liveVals.reduce((a, v) => a + (v.progress ?? 0), 0) / liveVals.length
					: (g.progress ?? 0);
				// Keep the pill's live state fresh: mirror the merged pipe view
				// onto `activeTask` (the event stream only drives it while the
				// task watcher is armed — a closed/minimized modal would otherwise
				// show a frozen line while the group keeps running).
				if (activeTaskId) {
					const pid = Object.keys(groupPipeTaskIds).find((p) => groupPipeTaskIds[p] === activeTaskId);
					if (pid && merged[pid]) activeTask = merged[pid];
				}
				// Track the compose step's live phase ('running' = in flight,
				// 'done'/'error'/'cancelled' = terminal) so the modal can show
				// the exact stage instead of a frozen per-pipe bar.
				if (g.composeState !== undefined && g.composeState !== null) {
					groupComposePhase = g.composeState;
				}
				groupComposeState = g.composeState ?? groupComposeState;
				groupComposeError = g.composeError ?? groupComposeError;
				groupSessionVideoPath = g.sessionVideoPath ?? groupSessionVideoPath;
				// P3: this poller drives the currently-displayed session's group;
				// claim its id as the owner so a later restore can reject a
				// foreign session's path.
				if (g.sessionVideoPath) groupSessionVideoOwner = selectedSessionId;
				// Group reached a terminal state — stop polling.
				if (!['running'].includes(g.status)) {
					stopGroupPoll();
					groupLiveRecords.delete(gid); // P2: terminal group's snapshot no longer useful
					if (gid !== activeGroupId) return; // a new group took over mid-flight
					// Safety net: if the group-terminal event was lost (the
					// subscription dropped mid-session), the poller is the only
					// signal that the group ended — run the same cleanup as the
					// event handler so `activeGroupId` doesn't linger and the
					// session's Generate button silently no-ops forever.
					groupUnlisten?.(); groupUnlisten = null; activeGroupId = null; groupTaskId = null;
					groupStatus = g.status ?? 'done';
					if (progressMinimized) pillTerminal = (g.status ?? 'done') === 'done' ? 'done' : 'error';
					if (selectedSession) localStorage.removeItem(`visionmachine:generation-group:${selectedSession.id}`);
				}
			}).catch((e) => swallow('group poll tick failed (fetchGenerationGroup) — retrying next interval', e));
		}, 2000);
	}
	// Group event watcher (extracted from `confirmSessionGenerate` so the
	// session-restore path can re-arm the SAME callbacks after a session
	// switch dropped them — a live group without its terminal-event
	// subscription leaves `activeGroupId` set forever and silently no-ops
	// the session's Generate button). `logCtx` carries the per-run
	// generation-log params (models/seed): present only for a run confirmed
	// in this UI session; the restore path has no such context and skips
	// the log-start write.
	function subscribeGroupWatcher(gid: string, logCtx: { models: ModelSelection; seed: number | null } | null) {
		groupUnlisten?.();
		void subscribeGroupEvent(gid, (event) => {
			if (event.pipeId && event.taskId) {
				groupPipeTaskIds[event.pipeId] = event.taskId;
				void fetchGenerationTask(event.taskId).then((view) => { groupTaskViews[event.pipeId!] = view; }).catch((e) => swallow('fetchGenerationTask failed (group event pipe update)', e));
			}
			if (event.kind === 'pipe-started' && event.pipeId && event.taskId) {
				groupTaskId = event.taskId;
				activeTaskId = event.taskId;
				const startedPipe = selectedSession?.pipes.find((p) => p.id === event.pipeId);
				if (startedPipe && logCtx) {
					const groupLog = buildGenerationLogEntry(event.taskId, selectedSession!.id, startedPipe, logCtx.models, Date.now(), logCtx.seed);
					groupLog.groupId = event.groupId;
					void writeGenerationLogStart(groupLog);
				}
				void fetchGenerationTask(event.taskId).then((view) => { activeTask = view; groupTaskViews[event.pipeId!] = view; }).catch((e) => swallow('fetchGenerationTask failed (pipe-started event)', e));
			}
			if (event.kind === 'pipe-terminal' && event.taskId && event.pipeId) {
				void fetchGenerationTask(event.taskId).then((view) => {
					groupTaskViews[event.pipeId!] = view;
					if (view.taskId === activeTaskId) activeTask = view; // keep pill/modal live after the poller stopped
					void reconcileTerminal(view);
				}).catch((e) => swallow('fetchGenerationTask failed (pipe-terminal event)', e));
			}
			if (event.kind === 'compose-terminal') {
				if (activeGroupId) {
					void fetchGenerationGroup(activeGroupId).then((g) => {
						groupComposeState = g.composeState ?? null;
						groupComposeError = g.composeError ?? null;
						groupSessionVideoPath = g.sessionVideoPath ?? null;
						// P3: arm the owner from the session in front of us when
						// this event actually attached something, so a later
						// restore of a DIFFERENT session rejects the path.
						if (g.composeState === 'done' && g.sessionVideoPath) groupSessionVideoOwner = selectedSessionId;
						if (progressMinimized) {
							if (g.composeState === 'error' || g.composeState === 'cancelled') pillTerminal = 'error';
							// Compose success must not mask a failed pipe: a
							// 'done_with_errors' group already marked the pill red, and a
							// subset session video is not "Generation complete".
							else if (g.composeState === 'done' && g.sessionVideoPath && pillTerminal !== 'error') pillTerminal = 'done';
						}
						if (g.composeState === 'done' && g.sessionVideoPath && selectedSession) {
							void attachSessionVideo(g.sessionVideoPath, `${selectedSession.name} — session video`);
						}
					}).catch((e) => swallow('fetchGenerationGroup failed (compose-terminal event)', e));
				}
				return;
			}
			if (event.kind === 'group-terminal') {
				groupUnlisten?.(); groupUnlisten = null; activeGroupId = null; groupTaskId = null;
				groupLiveRecords.delete(gid); // P2: terminal group's snapshot no longer useful
				groupStatus = event.status ?? 'done'; groupStale = false;
				// Final pill marker: green only on a clean 'done' — 'error'
				// (stop policy), 'done_with_errors' (continue policy) and
				// 'cancelled' all read as a failed run. A later compose-terminal
				// event can downgrade 'done' to 'error' when the compose itself
				// fails (it never upgrades 'error' back to 'done').
				if (progressMinimized) pillTerminal = (event.status ?? 'done') === 'done' ? 'done' : 'error';
				stopGroupPoll();
				groupProgress = 1;
				groupComposePhase = null;
				const syncCompose = () => {
					void fetchGenerationGroup(gid).then((g) => {
						groupComposeState = g.composeState ?? null;
						groupComposeError = g.composeError ?? null;
						groupSessionVideoPath = g.sessionVideoPath ?? null;
						if (g.composeState === 'done' && g.sessionVideoPath && selectedSession) {
							void attachSessionVideo(g.sessionVideoPath, `${selectedSession.name} — session video`);
						}
					}).catch((e) => swallow('fetchGenerationGroup failed (group-terminal syncCompose)', e));
				};
				syncCompose();
				setTimeout(syncCompose, 1500);
				if (selectedSession) localStorage.removeItem(`visionmachine:generation-group:${selectedSession.id}`);
			}
		}).then((unlisten) => { groupUnlisten = unlisten; });
	}
	const groupActive = $derived(activeGroupId !== null && !groupStale);
	const groupProgressVisible = $derived(groupActive || groupStale || Object.keys(groupTaskViews).length > 0);

	// The ToolsPanel's Preview section mirrors the top panel's session-video target:
	// a composed session video (group auto-compose OR the standalone compose button)
	// takes precedence over any per-pipe last-gen video.
	let toolsSessionVideo = $state<{ url: string; label: string } | null>(null);
	// Set by the standalone compose button's success path; the group auto-compose
	// path flows through groupSessionVideoPath below instead.

	// Minimized progress modal (D10): the user hides the modal to keep working
	// while the task watcher (poller + event stream) stays live. A persistent
	// pill in the top panel shows the active task so the user can return to the
	// full modal with one click. Distinct from `closeProgressModal` (which stops
	// watching) — this only toggles the DOM visibility.
	let progressMinimized = $state(false);
	// The pill's terminal marker (D10): when a task finishes while the modal is
	// minimized, the pill flips to done/error so the outcome is visible in the
	// top panel even without re-opening the modal. Reset on the next task.
	let pillTerminal = $state<'done' | 'error' | null>(null);
	// Generation error for ToolsPanel indicator (shown once, cleared on new generation).
	let generationError = $state<string | null>(null);
	// S14: plain-language hint + redacted diagnostics bundle for the
	// ErrorModal (set alongside generationError at terminal surfacing).
	let generationErrorHint = $state<string | null>(null);
	let generationErrorBundle = $state<string | null>(null);
	let showErrorModal = $state(false);
	// A live group keeps the UI actionable even when the per-task watcher was
	// closed (modal OK/X mid-run): a null `activeTask` must not read as
	// "nothing running" while the session group is still in flight.
	const groupLivenessActive = $derived(groupActive);
	// Close-app guard (D10): the backend blocks a window close while a
	// generation task is live (closing would cancel the provider job) and
	// emits `close-blocked` with the active count. Show a confirm dialog; on
	// "close anyway" the user cancels the task(s) first, then re-issues the
	// close (which now finds 0 active tasks and succeeds). "Keep working"
	// just dismisses the dialog.
	let closeBlocked = $state(false);
	let closeBlockedCount = $state(0);
	let closeBlockedUnlisten: (() => void) | null = null;
// Close-flush latch (S4): once the first CloseRequested has flushed
// pending saves, later close requests fall through untouched to the
// backend generation guard (the close-blocked confirm flow, below).
let closeFlushed = false;
let closeFlushUnlisten: (() => void) | undefined;
	// "Cancel task & close" is in progress: cancel-all was issued, but the
	// engine hasn't reached its terminal state yet (cooperative cancel — it
	// notices between poll ticks). The guard stays open showing this state
	// so the user isn't stuck with no feedback; the close re-issue happens
	// only once the backend confirms 0 active tasks.
	let closeCancelling = $state(false);

	/** "Close anyway": cancel ALL active tasks, wait for the terminal
	 *  transition (the engine is cooperative — cancel is observed between
	 *  poll ticks, up to 10 s, or up to the 503 backoff hold), then re-issue
	 *  the window close. The backend finds 0 active tasks and allows it. */
	async function closeAnyway() {
		if (closeCancelling) return; // already in flight
		if (!isTauri()) return;
		closeCancelling = true;
		stopWatching();
		try {
			await invoke('cancel_all_generation');
			// Wait for the cooperative cancel to land (tasks reach terminal
			// `cancelled` → active count drops to 0). Bounded so a stuck
			// engine can't wedge the quit flow forever; on timeout we still
			// re-issue the close and let the backend guard decide.
			const deadline = Date.now() + 30_000;
			while (Date.now() < deadline) {
				const active = await invoke<number>('generation_active_task_count');
				if (active === 0) break;
				await new Promise((r) => setTimeout(r, 250));
			}
		} catch (e) {
			console.warn('[Workspace] cancel-all on close-anyway failed:', e);
		}
		closeCancelling = false;
		closeBlocked = false;
		// The backend re-checks the active count on the next close request.
		const { getCurrentWindow } = await import('@tauri-apps/api/window');
		getCurrentWindow().close();
	}

	/** "Keep working": dismiss the dialog, the app stays open. */
	function keepWorking() {
		if (closeCancelling) return; // cancel-all in flight: don't dismiss
		closeBlocked = false;
		// The user chose to keep the app open: disarm the backend's
		// force-close watchdog (it would otherwise cancel the live tasks
		// 60 s after the original X-click despite this explicit "stay"
		// choice).
		if (isTauri()) void invoke('close_dismissed').catch((e) => swallow('close_dismissed invoke failed (watchdog not disarmed)', e));
	}

	// Settings modal (Phase 3): opened from the profile panel (Defaults tab)
	// or, in Phase 4, the provider status chip (Providers tab).
	let showSettings = $state(false);
	let settingsTab = $state<'defaults' | 'providers' | 'tools'>('defaults');

	const anyTaskActive = $derived((activeTask !== null && !isTerminalTaskStatus(activeTask.status)) || groupLivenessActive);
	// The minimized pill's progress % mirrors the SAME aggregate the modal bar
	// renders (activeTask.progress) so the two can never disagree. Before this
	// the pill showed a single in-flight stage's line (e.g. "rendering 10%")
	// while the modal bar showed the aggregate (~80%) — the "minimized 10% vs
	// modal 80%" bug. Null = no live aggregate to display.
	const pillPct = $derived(
		activeTask && anyTaskActive ? Math.round((activeTask.progress ?? 0) * 100) : null,
	);
	// Terminal-but-not-minimized fallback: a task ended (not active) with a
	// non-`done` status but `pillTerminal` was never set (the group/pill
	// markers only flip when minimized) would otherwise fall into the
	// success catch-all and read as "Generation finished" on a FAILED run.
	// This is true for any terminal, non-active task that did NOT finish `done`.
	const pillIsError = $derived(
		pillTerminal === 'error' ||
		(activeTask !== null && !anyTaskActive && pillTerminal === null && activeTask.status !== 'done'),
	);
	// Live engine-state line for the minimized pill (e.g. "queue full —
	// retry in 120 s"): the newest lastEvent, preferring IN-FLIGHT stages
	// (generating / rate-limited) over finished ones. The preference matters
	// for stability: "newest timestamp across ALL stages" can flip between
	// a finished stage's stale line and the active stage's current line on
	// consecutive polls — that flip was the pill's fast blink. Without any
	// in-flight event the pill shows the neutral "Running…" placeholder.
	const pillLiveLine = $derived.by(() => {
		if (!activeTask || !anyTaskActive) return null;
		let inFlight: { ev: string; at: number } | null = null;
		let newest: { ev: string; at: number } | null = null;
		for (const s of activeTask.stages) {
			if (!s.lastEvent || !s.lastEventAt) continue;
			const cand = { ev: s.lastEvent, at: s.lastEventAt };
			if (s.status === 'generating' || s.status === 'rate-limited') {
				if (!inFlight || cand.at > inFlight.at) inFlight = cand;
			}
			if (!newest || cand.at > newest.at) newest = cand;
		}
		return (inFlight ?? newest)?.ev ?? null;
	});
	const generatePipe = $derived.by(() => {
		if (!generateModalPipeId || !selectedSession) return null;
		return selectedSession.pipes.find((p) => p.id === generateModalPipeId) ?? null;
	});
	// Session-ruler tick strip, generated to the (placeholder) session length
	// instead of a hardcoded [0..240] array that assumes 720p.
	// Ruler tick strip, generated to the (placeholder) session length.
	// Fed to the tiny global ruler overlay in the top-panel Frame strip.
	let previewTicks = $derived.by(() => {
		const ticks: number[] = [];
		const last = totalFrames - 1;
		for (let f = 0; f <= last; f += 8) ticks.push(f);
		return ticks;
	});

	// The global frame ruler overlay is disabled by default — it opts into a
	// special mode in future development. No UI toggle ships today.
	let showGlobalRuler = $state(false);

	// Reset composer-local UI state whenever the active session changes so a
	// stale activePipeIdx / selectedFrame from the previous session never
	// points at a pipe that doesn't exist in the new one (which would break
	// totalFrames + ruler alignment). Keyed on selectedSessionId: the effect
	// body only *reads* that value, so it re-runs exactly on session change.
	$effect(() => {
		const id = selectedSessionId; // read-only: re-runs when the session changes
		if (id !== undefined) {
			stopShuttle();
			activePipeIdx = 0;
			selectedFrame = 0;
		}
	});
	// S8: JKL shuttle — repeated presses in one direction escalate the
	// step speed (1 -> 2 -> 4 -> 1, via nextShuttleSpeed); switching
	// direction restarts at speed 1. Stepping stops at either bound.
	let shuttleTimer: number | null = null;
	let shuttleDir = 0;
	let shuttleSpeed = 1;
	function stopShuttle() {
		if (shuttleTimer !== null) {
			window.clearInterval(shuttleTimer);
			shuttleTimer = null;
		}
		shuttleDir = 0;
		shuttleSpeed = 1;
	}
	function shuttle(dir: -1 | 1) {
		if (shuttleDir === dir && shuttleTimer !== null) {
			shuttleSpeed = nextShuttleSpeed(shuttleSpeed);
			return;
		}
		stopShuttle();
		shuttleDir = dir;
		shuttleTimer = window.setInterval(() => {
			const f = selectedFrame ?? 0;
			const next = shuttleStep(f, dir, shuttleSpeed, totalFrames);
			if (next === f) {
				stopShuttle();
				return;
			}
			selectedFrame = next;
		}, 80);
	}
	async function saveNowShortcut() {
		const hadPending =
			saveTimers.size > 0 || Object.values(saveStates).some((s) => s !== 'saved');
		await flushPendingSaves();
		if (hadPending) flashToast('All changes saved', 'info');
	}
	async function handleKeyboardNewSession() {
		if (projects.length === 0) {
			createProjectSignal += 1;
			return;
		}
		const pid = selectedProjectId ?? projects[0]?.id;
		if (pid) await handleCreateSession(pid);
	}
	function handleKeyboardDuplicateSession() {
		if (!selectedSessionId) return;
		// The full duplicate is a backend operation (duplicate_session);
		// in the browser it would silently no-op, so say so instead.
		if (!isTauri()) {
			flashToast('Duplicate session needs the desktop app', 'info');
			return;
		}
		void handleCopySession(selectedSessionId);
	}
	function handleKeyDown(e: KeyboardEvent) {
		const mod = e.ctrlKey || e.metaKey;
		// Modifier shortcuts (S8) run BEFORE the typing guard: they are
		// safe — and wanted — even while typing (save-now, new/duplicate
		// session, generate). Ctrl+Z/Y are deliberately NOT here: they
		// stay in the guarded section below so native text-field undo
		// wins inside inputs.
		if (mod && !e.altKey) {
			const k = e.key.toLowerCase();
			if (k === 's') {
				e.preventDefault();
				void saveNowShortcut();
				return;
			}
			if (k === 'n') {
				e.preventDefault();
				void handleKeyboardNewSession();
				return;
			}
			if (k === 'd') {
				e.preventDefault();
				void handleKeyboardDuplicateSession();
				return;
			}
			if (e.key === 'Enter') {
				e.preventDefault();
				handleGenerate();
				return;
			}
		}
		// Never step the global playhead while typing — the composer modals
		// (keyframe prompt, etc.) render inside .workspace-body, so an Arrow
		// press in their textareas used to leak here, move the frame, switch
		// the active pipe, and re-seed the open modal (flipping its mode and
		// erasing the in-progress text). Matches the Frame.svelte guard.
		const t = e.target as HTMLElement | null;
		if (
			t &&
			(t.tagName === 'INPUT' ||
				t.tagName === 'TEXTAREA' ||
				t.tagName === 'SELECT' ||
				t.isContentEditable)
		) {
			return;
		}
		// Undo/redo (S2): after the typing guard above, so native text-field
		// undo inside inputs/modals is never intercepted.
		if (mod && selectedSessionId) {
			const k = e.key.toLowerCase();
			if (k === 'z' && !e.shiftKey) {
				e.preventDefault();
				undo(selectedSessionId);
			} else if ((k === 'z' && e.shiftKey) || k === 'y') {
				e.preventDefault();
				redo(selectedSessionId);
			}
		}
		// Plain transport keys (S8): J reverses, K stops, L advances.
		// Key-repeat is ignored here — a held key must not escalate twice
		// per press; escalation comes from distinct presses.
		if (!mod && !e.altKey && !e.repeat) {
			const k2 = e.key.toLowerCase();
			if (k2 === 'j') {
				e.preventDefault();
				shuttle(-1);
				return;
			}
			if (k2 === 'l') {
				e.preventDefault();
				shuttle(1);
				return;
			}
			if (k2 === 'k') {
				e.preventDefault();
				stopShuttle();
				return;
			}
		}
		// Manual ±1 steps + first/last (S8). Key-repeat is allowed so a
		// held ,/. walks frame by frame.
		if (e.key === ',') {
			stopShuttle();
			selectedFrame = Math.max(0, (selectedFrame || 0) - 1);
		} else if (e.key === '.') {
			stopShuttle();
			selectedFrame = Math.min(totalFrames - 1, (selectedFrame || 0) + 1);
		} else if (e.key === 'Home') {
			stopShuttle();
			selectedFrame = 0;
		} else if (e.key === 'End') {
			stopShuttle();
			selectedFrame = Math.max(0, totalFrames - 1);
		} else if (e.key === 'ArrowLeft') {
			stopShuttle();
			selectedFrame = Math.max(0, (selectedFrame || 0) - 8);
		} else if (e.key === 'ArrowRight') {
			stopShuttle();
			selectedFrame = Math.min(totalFrames - 1, (selectedFrame || 0) + 8);
		}
	}

	// Load projects from backend
	async function loadProjects() {
		try {
			loading = true;
			error = null;

			// Check if we're in Tauri environment
			if (!isTauri()) {
				console.warn('[Workspace] Not running in Tauri, skipping backend load');
				await loadFromLocalStorage();
				return;
			}

			// Get user profile first
			// Resolve the profile id only when the active profile changed: the
			// provider key + settings live under the hashed `profile_<hash>` id,
			// while `list_projects`/`get_or_create_profile` key off that same id.
			// Caching per `userName` keeps the lazy resolution stable across
			// repeated loads in one profile's lifetime.
			if (!userProfileId || lastLoadedProfile !== userName) {
				const profileResult = await invoke('get_user_profile', {
					input: { userName }
				});
				userProfileId = profileResult as string;
				lastLoadedProfile = userName;
			}

			// Call backend to get projects with profile_id
			const result = await invoke('list_projects', {
				input: { profile_id: userProfileId }
			});
			const backendProjectsResult = result as any[];

			// Convert backend format to frontend format
			let backendProjects = (backendProjectsResult || []).map((p: any) => ({
				id: p.id,
				name: p.name,
				createdAt: new Date(p.created_at).getTime(),
				directoryPath: p.directory_path || '',
				sessions: [], // Will be populated below
				totalGenerations: 0,
				updatedAt: Date.now(),
				profileId: p.profile_id || ''
			})) as ProjectData[];

			// Fetch sessions for each project
			for (const proj of backendProjects) {
				try {
					const sessionsResult = await invoke('list_sessions', {
						input: { project_id: proj.id }
					});
					const backendSessions = (sessionsResult as any[]).map((s: any) => ({
						id: s.id,
						name: s.name,
						createdAt: s.created_at ? new Date(s.created_at).getTime() : Date.now(),
						updatedAt: s.updated_at ? new Date(s.updated_at).getTime() : Date.now(),
						// 0009: the session's own media dir wins; fall back to the
						// project's dir when the session has none set.
						directoryPath: s.directory_path || s.project_directory_path || '',
						pipes: [], // Pipes loaded via get_composer when session is selected
						fps: s.fps || 24,
						resolution: s.resolution || '720p',
						orientation: s.orientation || 'horizontal',
						totalGeneratedFrames: s.total_generated_frames || 0
					}));
					proj.sessions = backendSessions;
				} catch (e) {
					console.error(`[Workspace] Failed to load sessions for project ${proj.id}:`, e);
				}
			}

			projects = backendProjects;
			// S1: refresh Trash contents alongside the live tree.
			void loadTrash();

			// Fetch files for each project
			for (const proj of projects) {
				try {
					const filesResult = await invoke('list_project_files', {
						input: { project_id: proj.id }
					});
					const files = (filesResult as any[]).map((f: any) => ({
						id: f.id,
						fileName: f.file_name,
						filePath: f.file_path,
						fileType: f.file_type,
						fileSize: f.file_size,
						addedAt: new Date(f.added_at).getTime()
					}));
					userProjectsFiles = { ...userProjectsFiles, [proj.id]: files };
					// Live dashboard: report the two workspace-local Map sizes
					// truthfully (they persist for the app lifetime).
					setDashExtra(lastPreviewPipeBySession.size, Object.keys(userProjectsFiles).length);
				} catch (e) {
					console.error(`[Workspace] Failed to load files for project ${proj.id}:`, e);
				}
			}

			// Try to restore selection from localStorage (migration path)
			const savedProject = localStorage.getItem(`vm-selected-project-${userName}`);
			const savedSession = localStorage.getItem(`vm-selected-session-${userName}`);

			if (savedProject && projects.length > 0) {
				const found = projects.find(p => p.id === savedProject);
				if (found) {
					selectedProjectId = savedProject;
					if (savedSession) {
						selectedSessionId = savedSession;
						// PHASE 1: `selectedSession` now reads the store, and
						// the tree shells carry `pipes: []`. Load the restored
						// session's composer data into the store so the composer
						// renders real data on startup (not an empty shell).
						const r = await loadSession(savedSession);
						if (r.errors.length === 0) {
							touchSession(savedSession);
							markSessionLoaded(savedSession);
						} else {
							const local = found.sessions.find((s: any) => s.id === savedSession);
							if (local) { hydrateSessions([local as any]); touchSession(savedSession); markSessionLoaded(savedSession); }
						}
					}
				}
			}
		} catch (e) {
			console.error('[Workspace] Failed to load projects:', e);
			error = `Failed to load projects: ${e}`;
			// Fallback to localStorage if backend fails
			await loadFromLocalStorage();
		} finally {
			loading = false;
		}
	}

	// Fallback: Load from localStorage (for migration)
	async function loadFromLocalStorage() {
			try {
				const saved = localStorage.getItem(`vm-projects-${userName}`);
				if (saved) {
					let parsed: any = JSON.parse(saved);
					// Ensure parsed is an array
					if (!Array.isArray(parsed)) {
						console.error('[Workspace] Invalid projects format in localStorage, resetting');
						parsed = [];
					}
					// Migrate old globalPrompt -> globalNodes format for each pipe in each session
					parsed = parsed.map((project: any) => ({
						...project,
						sessions: (project.sessions || []).map((session: any) => ({
							...session,
							pipes: (session.pipes || []).map((p: any) => migratePipe(p))
						}))
					}));
				projects = parsed;
				hydrateSessions(parsed.flatMap((p: any) => p.sessions));
				// S9: boot-time browser hydrate also normalizes (and may
				// coerce media modes) — surface those coercions here too.
				reportMediaCoercions();
				
				const savedProject = localStorage.getItem(`vm-selected-project-${userName}`);
				const savedSession = localStorage.getItem(`vm-selected-session-${userName}`);
				
				if (savedProject && projects.length > 0) {
					const found = projects.find(p => p.id === savedProject);
					if (found) {
						selectedProjectId = savedProject;
						if (savedSession) {
							selectedSessionId = savedSession;
						}
					}
				}
			}
		} catch (e) {
			console.error('[Workspace] Failed to load from localStorage:', e);
		}
	}

	// Register store update callback.
	// Two jobs:
	//  1. Re-sync the mutated store session back into `projects` so
	//     selectedSession -> ComposerPanel re-renders (store mutates in place).
	//  2. Persist composer mutations to SQLite via saveSession (debounced).
	//     SQLite is the source of truth; no longer routes through saveProjects.
	const saveTimers = new Map<string, number>();
	// PHASE 1 single-producer bridge. The store is the sole writer of
	// composer data; its single mutation trigger (notifyUpdate → setOnUpdate)
	// is the ONLY place that must fire the UI. Instead of the old
	// reconcileComposerIntoProjects (Producer B) which deep-copied the
	// composer row back into the projects tree on every keystroke (the heap
	// ratchet that froze the renderer on a session swing), we just bump the
	// per-session revision: `selectedSession` re-reads the store and returns
	// a fresh shallow shell. One copy at a time — the tree never holds a
	// second composer copy.

	// Persist one session NOW (the debounced timer body, factored out so
	// blur/close can flush it). Concurrent calls for the same session join
	// the in-flight promise. Completion recomputes the save state from the
	// revision captured at start: a mutation landing mid-save bumps the
	// revision (and re-marks 'unsynced' in setOnUpdate), so the state stays
	// 'unsynced' instead of falsely reading 'saved'.
	async function persistSessionNow(sessionId: string): Promise<void> {
		const existing = saveInFlight.get(sessionId);
		if (existing) return existing;
		const revAtStart = sessionRevisions[sessionId] ?? 0;
		saveStates[sessionId] = 'saving';
		let failed = false;
		const run = (async () => {
			try {
				if (!isTauri()) {
					// Browser dev mode: no backend - keep the legacy local path.
					// The store Map session is a different object from the
					// projects-tree session (load-fallback hydration), so mirror
					// the Map copy into the tree slot before serializing —
					// otherwise composer edits (zones/tags/prompts) never reach
					// localStorage and a reload silently loses them. Same-ref
					// assignment only; no clone (Tauri path below is untouched).
					const mapSession = sessions.get(sessionId);
					if (mapSession) {
						projects = projects.map((p) =>
							p.sessions.some((s) => s.id === sessionId)
								? { ...p, sessions: p.sessions.map((s) => (s.id === sessionId ? mapSession : s)) }
								: p,
						);
					}
					saveProjects();
					return;
				}
				const r = await saveSession(sessionId);
				if (r.errors.length > 0) {
					console.error('[Workspace] saveSession:', r.errors);
					failed = true;
				}
			} catch (e) {
				console.error('[Workspace] saveSession:', e);
				failed = true;
			} finally {
				saveStates[sessionId] =
					!failed && (sessionRevisions[sessionId] ?? 0) === revAtStart ? 'saved' : 'unsynced';
			}
		})();
		saveInFlight.set(sessionId, run);
		// Cleanup runs as a microtask AFTER registration: the browser branch
		// completes synchronously inside the IIFE, so deleting the map entry
		// in the inner finally would race the set below and leak a resolved
		// promise that makes every later persist a no-op (stuck 'unsynced').
		run.finally(() => {
			if (saveInFlight.get(sessionId) === run) saveInFlight.delete(sessionId);
		});
		return run;
	}

	// Flush every pending save immediately: cancel the debounce timers for
	// affected sessions, join any persist already in flight, then persist
	// whatever is still outstanding. Used on window blur and before a
	// close request completes its re-issue. Early-returns when nothing is
	// pending (blur fires often).
	async function flushPendingSaves(): Promise<void> {
		const targets = new Set<string>(saveTimers.keys());
		for (const [id, state] of Object.entries(saveStates)) {
			if (state === 'unsynced' || state === 'saving') targets.add(id);
		}
		if (targets.size === 0) return;
		for (const id of targets) {
			const pending = saveTimers.get(id);
			if (pending !== undefined) {
				window.clearTimeout(pending);
				saveTimers.delete(id);
			}
		}
		await Promise.all([...saveInFlight.values()]);
		for (const id of targets) {
			if (!saveInFlight.has(id)) await persistSessionNow(id);
		}
	}

	setOnUpdate((sessionId) => {
		// 1) UI re-sync: bump the revision so `selectedSession` re-reads
		//    the store. No tree-copy — the store is the single producer.
		//    Also mark the session unsaved until its persist completes.
		saveStates[sessionId] = 'unsynced';
		touchSession(sessionId);

		// 2) Persistence - debounced per session
		const pending = saveTimers.get(sessionId);
		if (pending !== undefined) window.clearTimeout(pending);
		saveTimers.set(sessionId, window.setTimeout(() => {
			saveTimers.delete(sessionId);
			void persistSessionNow(sessionId);
		}, 800));
	});

	// Persist UI selection + (browser-only) project snapshot.
	// In Tauri, SQLite is the source of truth for projects/sessions/composers,
	// so the localStorage project blob is intentionally NOT written - it would
	// be a shadow copy that can silently diverge. Selection prefs are harmless
	// UI state and stay in localStorage in both modes.
	async function saveProjects() {
		try {
			if (!isTauri()) {
				// Browser dev mode: localStorage is the only persistence available
				localStorage.setItem(`vm-projects-${userName}`, JSON.stringify(projects));
			}

			if (selectedProjectId) {
				localStorage.setItem(`vm-selected-project-${userName}`, selectedProjectId);
				if (selectedSessionId) {
					localStorage.setItem(`vm-selected-session-${userName}`, selectedSessionId);
				}
			}
		} catch (e) {
			console.error('[Workspace] Failed to save projects:', e);
		}
	}

	function handleLogout() {
		if (onlogout) {
			onlogout();
		}
	}

	function handleThemeChange(theme: string) {
		onthemeChange?.(theme);
	}

	// Portrait layout = real mobile window (rev2): entering Portrait resizes
	// the Tauri window to a 9:16 phone aspect (height preserved, centered);
	// leaving restores the pre-Portrait size. Plain (non-reactive) saved
	// size read/written untracked inside the effect — only layoutMode is a
	// dep, so this cannot loop.
	let prePortraitSize: { width: number; height: number } | null = null;
	let portraitSyncBusy = false;
	async function syncPortraitWindow(mode: string) {
		if (!isTauri() || portraitSyncBusy) return;
		if (mode === 'portrait') {
			if (prePortraitSize) return;
			portraitSyncBusy = true;
			try {
				const win = getCurrentWindow();
				const scale = await win.scaleFactor();
				const inner = await win.innerSize();
				const w = inner.width / scale;
				const h = inner.height / scale;
				prePortraitSize = { width: w, height: h };
				await win.unmaximize().catch((e) => {
					swallow('portrait window unmaximize failed (fallback size may not fit)', e);
					return undefined;
				});
				await win.setSize(new LogicalSize(Math.max(360, Math.round((h * 9) / 16)), h));
				await win.center();
			} catch (e) {
				console.warn('[Workspace] portrait window resize failed:', e);
				flashToast('Portrait window resize failed', 'error');
			} finally {
				portraitSyncBusy = false;
			}
		} else if (prePortraitSize) {
			const saved = prePortraitSize;
			prePortraitSize = null;
			try {
				const win = getCurrentWindow();
				await win.setSize(new LogicalSize(saved.width, saved.height));
				// Symmetric with portrait entry: grow back from the center,
				// not from the top-left anchor setSize keeps by default.
				await win.center();
			} catch (e) {
				console.warn('[Workspace] portrait window restore failed:', e);
				flashToast('Portrait window restore failed', 'error');
			}
		}
	}
	$effect(() => {
		void syncPortraitWindow(layoutMode);
	});

	function handleLayoutChange(mode: string) {
		void syncPortraitWindow(mode);
		onlayoutChange?.(mode);
	}

	function handleProjectSelect(projectId: string) {
		selectedProjectId = projectId;
		selectedSessionId = null;
		saveProjects();
	}

	// [GEN] endpoint (Phase 3). The generation/preview machinery is
	// DELIBERATELY app-level (survives a session switch so a live run keeps
	// running), so it cannot be keyed under SessionView. Instead this
	// diagnostic logs the live listener + taskView counts at the real
	// teardown/ready points so the capture trace reads:
	//   [SV] destroy <old> → [GEN] disarm <old> listeners=N taskViews=M
	//     → [SV] mount <new> → [GEN] ready <new> listeners=N taskViews=M
	// A leak = listeners or taskViews NOT returning to 0 after a disarm
	// when no group is live (the Tauri-listener ratchet).
	function logGenEndpoint(phase: string, sessionId: string) {
		const listeners =
			(groupUnlisten !== null ? 1 : 0) +
			(compositionUnlisten !== null ? 1 : 0) +
			(genUnlisten !== null ? 1 : 0) +
			(groupPollTimer !== null ? 1 : 0);
		logComponentEndpoint(
			`[GEN] ${phase} ${sessionId} listeners=${listeners} ` +
			`taskViews=${Object.keys(groupTaskViews).length} ` +
			`pipeTaskIds=${Object.keys(groupPipeTaskIds).length} ` +
			`activeTask=${activeTaskId ?? '-'}`,
		);
	}

	// DIAGNOSTIC (Session-8 freeze): a plain step marker on the same ledger.
	// The switch path is where the event loop freezes with 0% CPU (blocked,
	// not spinning — [RENDER] heartbeats stop). Placing a marker at every
	// await + every silent return in the restore/load chain means the LAST
	// [GEN] step line before total silence IS the stuck line. Logging-only:
	// no behavior change.
	function logGenStep(step: string, sessionId: string) {
		logComponentEndpoint(`[GEN] step ${sessionId} ${step}`);
	}

	async function restoreSessionGenerationGroup(sessionId: string) {
		// Cancellation guard (single-transaction model): this call belongs to
		// the switch transaction that fired it. `sessionEpoch` advances on
		// every handleSessionSelect, so an in-flight restore from an
		// ABANDONED switch detects itself at its next checkpoint via a single
		// plain-number compare (no per-call closure state). The
		// `selectedSessionId` half covers the clear path (project select →
		// no session). Check after each await — if stale, abort silently.
		const myEpoch = sessionEpoch;
		const myArmEpoch = generationArmEpoch;
		// `generationArmEpoch` is part of staleness: if a NEW run armed its
		// task watcher while this restore was in flight (user pressed
		// Generate on the settled session — the "restore still pending, run
		// already started" race), every checkpoint below bails instead of
		// the tail clobbering that run's live progress UI.
		const isStale = () =>
			myEpoch !== sessionEpoch ||
			selectedSessionId !== sessionId ||
			myArmEpoch !== generationArmEpoch;
		const key = `visionmachine:generation-group:${sessionId}`;
		const groupId = localStorage.getItem(key);
		// The localStorage key is only set for a run that STARTED in this
		// webview session, and is deleted the moment that group goes terminal.
		// So on a fresh launch (or after the last run finished) the key is
		// absent — and the composed session video would be unreachable. The DB
		// row is the source of truth that survives, so when the bridge is gone
		// fall back to the session's newest group row from the backend.
		let group: Awaited<ReturnType<typeof fetchGenerationGroup>> | null = null;
		logGenStep('restore-start', sessionId);
		if (groupId) {
			try {
				const t0 = performance.now();
				logGenStep('fetchGroup-await start', sessionId);
				group = await fetchGenerationGroup(groupId);
				logGenStep(`fetchGroup-await done ${Math.round(performance.now() - t0)}ms`, sessionId);
				if (isStale()) { logGenStep('bail stale after fetchGroup', sessionId); return; } // session changed mid-flight
			} catch (err) {
				logGenStep(`fetchGroup-await THREW ${String(err).slice(0, 80)}`, sessionId);
				localStorage.removeItem(key);
			}
		}
		if (!group && isTauri()) {
			// Pure-read DB fallback: the session's most recent group row. Null
			// when the session has never run a group — nothing to restore.
			const t0 = performance.now();
			logGenStep('fetchLatest-await start', sessionId);
			group = await fetchLatestGenerationGroupForSession(sessionId).catch((err: any) => { logGenStep(`fetchLatest-await THREW ${String(err).slice(0, 80)}`, sessionId); return null; });
			logGenStep(`fetchLatest-await done ${Math.round(performance.now() - t0)}ms group=${group ? 'yes' : 'null'}`, sessionId);
			if (isStale()) { logGenStep('bail stale after fetchLatest', sessionId); return; } // session changed mid-flight
		}
		if (!group) {
			// CROSS-SESSION GUARD: this restore may be STALE (a newer session
			// was selected while the fetch above was in flight). A stale
			// session must NOT tear down the CURRENT session's just-armed
			// group machinery, and must NOT write restoredGroupSessionId
			// (claiming the latch early in the trigger effect means this is
			// already set to the newer session's id by the time we get here
			// for a stale one) — the clobber that made the restore-once
			// effect re-fire and ratcheted the poller/listeners under fast
			// swings.
			if (isStale()) { logGenStep('bail stale no-group', sessionId); return; }
			logGenStep('no-group teardown start', sessionId);
			// No group run for this session: drop the previous session's group
			// machinery (event watcher + poller + state). Otherwise a foreign
			// live `activeGroupId` survives the session switch, the group-
			// terminal event never clears it (its subscription is lost), and
			// this session's Generate button silently no-ops — the "I press
			// Generate and nothing happens" stuck state.
			activeGroupId = null;
			groupUnlisten?.();
			groupUnlisten = null;
			groupTaskId = null;
			groupStatus = null;
			groupStale = false;
			groupProgress = 0;
			groupComposePhase = null;
			groupTaskViews = {};
			groupPipeTaskIds = {};
			groupComposeState = null;
			groupComposeError = null;
			groupSessionVideoPath = null;
			groupSessionVideoOwner = null;
			groupRunError = null;
			stopGroupPoll();
			stopWatching();
			activeTask = null;
			activeTaskId = null;
			activeLogEntry = null;
			showProgressModal = false;
			progressMinimized = false;
			pillTerminal = null;
			restoredGroupSessionId = sessionId;
			// [GEN] endpoint: after tearing down the previous session's group
			// machinery. A healthy no-group transition shows listeners=0 and
			// taskViews=0 — anything else is the Tauri-listener ratchet.
			logGenEndpoint('released', sessionId);
			return;
		}
		// CROSS-SESSION GUARD: a group WAS fetched, but this restore may still
		// be STALE (a newer session was picked while the group fetch was in
		// flight). A stale session must not arm/tear the CURRENT session's
		// group machinery or clobber its latch. The fetch above is guarded, so
		// staleness can only change at the await points below — this entry
		// check closes the no-await path.
		if (isStale()) return;
		// A group that is LIVE (running with a task) owns the session — arm the
		// active-group machinery (poller, watcher, cancel guard, Generate block).
		// A TERMINAL group restored from the DB (the common cross-restart case)
		// must NOT: leaving activeGroupId set would make groupActive true and
		// silently no-op the session-level Generate button for that session.
		const isLiveGroup = group.live && group.status === 'running';
		if (isLiveGroup) {
			activeGroupId = group.groupId;
			// Re-arm the live-group machinery: a session switch stopped the
			// poller (and the no-group reset above drops the watcher), so a
			// still-live group must be re-subscribed + re-polled — without
			// the watcher its group-terminal event never arrives and
			// `activeGroupId` (the Generate guard) stays set forever.
			// `logCtx` is null: a restored run has no per-run generation-log
			// context (the log-start entry, if any, was written at confirm).
			subscribeGroupWatcher(group.groupId, null);
			startGroupPoll();
			stopWatching();
			activeTask = null;
			activeTaskId = null;
		} else {
			activeGroupId = null;
		}
		groupStatus = group.status;
		groupStale = isStaleGroup(group.status, group.live);
		groupTaskId = null;
		// P2: hydrate the live-group display from the last poll-tick snapshot when
		// one exists (warm start on switch-back); fall back to the group's own
		// pipe→task map otherwise (cold reopen after a restart has no snapshot
		// yet — the P1 re-fetch below fills it).
		groupTaskViews = {};
		groupPipeTaskIds = {};
		if (isLiveGroup) {
			// P2: synchronously re-hydrate the live display from the last poll
			// tick's snapshot so the user does not see a 0% / empty-rows flash
			// while the P1 re-fetch is in flight. The snapshot holds exactly
			// what the poller would have written (views + merged progress +
			// compose phase), so it is a warm start, not a second source of
			// truth — the P1 fetch immediately after overwrites each view as
			// it lands and the poller keeps ticking.
			const snap = groupLiveRecords.get(group.groupId);
			if (snap && snap.at && Date.now() - snap.at < 30_000) {
				groupPipeTaskIds = snap.pipeTaskIds;
				groupTaskViews = snap.taskViews;
				groupStatus = snap.status;
				groupProgress = snap.progress;
				groupComposeState = snap.composeState;
				groupComposeError = snap.composeError;
				groupSessionVideoPath = snap.sessionVideoPath;
				groupSessionVideoOwner = snap.sessionVideoPath ? sessionId : null;
				// Never inherit the previous session's activeTask: null it first,
				// then adopt only a view that actually exists in the snapshot.
				activeTask = null;
				const lastTaskId = Object.values(snap.pipeTaskIds).pop() ?? null;
				activeTaskId = lastTaskId;
				if (lastTaskId) {
					const pipeKey = Object.entries(snap.pipeTaskIds).find(([, t]) => t === lastTaskId)?.[0];
					const view = pipeKey ? snap.taskViews[pipeKey] : null;
					if (view) activeTask = view;
				}
			} else {
				groupPipeTaskIds = Object.fromEntries(group.pipes.flatMap((pipe) => pipe.pipeId && pipe.taskId ? [[pipe.pipeId, pipe.taskId]] : []));
			}
			// P1: re-fetch the live task views for every pipe that still has an
			// in-flight task. Before this, a switch into a running session wiped
			// `groupTaskViews` to {} and the 2 s poller only merged progress for
			// pipes ALREADY present in that map — so the compact rows and the
			// "Overall" bar sat at 0% (the backend's pipe progress only advances
			// at pipe-terminal) until the first pipe-terminal event or a manual
			// row fetch: the "coming back shows incorrect progress" symptom.
			// Display the newest pipe task in the pill/modal immediately.
			const liveTaskIds = Object.values(groupPipeTaskIds);
			if (!activeTaskId) activeTaskId = liveTaskIds.length ? liveTaskIds[liveTaskIds.length - 1] : null;
			for (const taskId of liveTaskIds) {
				void fetchGenerationTask(taskId).then((view) => {
					if (group.groupId !== activeGroupId) return; // a newer session took over mid-flight
					if (view.pipeId) groupTaskViews[view.pipeId] = view;
					if (view.taskId === activeTaskId) activeTask = view;
				}).catch((e) => swallow('fetchGenerationTask failed (session switch rehydrate)', e));
			}
		}
		groupComposeState = group.composeState ?? null;
		groupComposeError = group.composeError ?? null;
		// Surface a terminal group's run-level error on reopen. The group
		// machinery below intentionally does NOT re-arm the live poller/watcher
		// for a restored (non-live) group, so without this a failed run
		// ("video create transport error", a cancelled run, …) was silently
		// invisible — the "stubbed with error, can't see it" symptom. Mark the
		// pill as errored and toast the reason so the user sees it immediately.
		groupRunError = group.error ?? null;
		if (!isLiveGroup && (group.status === 'error' || group.status === 'cancelled')) {
			// P4 once-per-app-session surfacing: the first reopen of a failed
			// group toasts + marks the red pill; later visits keep the pill
			// marker (state) but do NOT re-fire the "Generation failed: …" toast,
			// which previously re-fired on every switch away and back — the
			// "stale generation error on every session move" noise.
			pillTerminal = 'error';
			const detail = group.error ?? group.composeError ?? 'unknown reason';
			generationError = detail; // Show in ToolsPanel indicator
			// S14: plain-language layer (cause → next action) + redacted
			// diagnostics bundle for the ErrorModal's Copy button.
			const plain = plainFailureFor(detail, { cancelled: group.status === 'cancelled' });
			generationErrorHint = `${plain.cause} ${plain.nextAction}`;
			generationErrorBundle = buildDiagnosticsBundle({
				raw: detail,
				plain,
				taskId: group.groupId,
				status: group.status,
				appVersion: APP_CONSTANTS.strings.version,
			});
			if (!terminalNotified.has(group.groupId)) {
				terminalNotified.add(group.groupId);
				if (terminalNotified.size > 64) {
					const first = terminalNotified.values().next();
					if (!first.done) terminalNotified.delete(first.value);
				}
				flashToast(
					group.status === 'cancelled'
						? 'Generation cancelled'
						: `${plain.headline}. ${plain.nextAction}`,
					'error',
				);
			}
		}
		// The session video path is only meaningful when the compose SUCCEEDED.
		// A failed / cancelled latest compose must not leave a stale path from
		// another session attached — clear it so the preview can fall back (or
		// blank) rather than showing the previous session's video.
		groupSessionVideoPath = (group.composeState === 'done') ? (group.sessionVideoPath ?? null) : null;
		// P3: claim the owning session so a later restore can reject a path that
		// belongs to a DIFFERENT session (the cross-session leak).
		groupSessionVideoOwner = (group.composeState === 'done' && group.sessionVideoPath) ? sessionId : null;
		// 0012 G8: capture the compose-normalization snapshot so the stale
		// badge (ToolsPanel) can flag a session video that was produced with
		// a different target/crop than the session currently has.
		groupComposeSnapshot = (group.composeState === 'done')
			? {
				cropModeUsed: group.cropModeUsed ?? null,
				targetWUsed: group.targetWUsed ?? null,
				targetHUsed: group.targetHUsed ?? null,
			}
			: null;
		// The compose outcome landed but the video can't be attached: the file
		// is gone, or read_media_file rejected the path as outside every known
		// media root (a writer path whose root the reader doesn't allow — see
		// media_roots() in generation.rs). Used to be a silent no-op, which is
		// exactly the "placeholder + top panel never changes, no error" state;
		// surface the reason so the next run can tell which link broke.
		if (group.composeState === 'done' && group.sessionVideoPath) {
			const name = sessions.get(sessionId)?.name ?? 'Session';
			const path = group.sessionVideoPath;
			const ok = await attachSessionVideo(path, `${name} — session video`);
			if (!ok) {
				flashToast(`Session video unavailable: ${path} (missing file or outside media roots)`, 'error');
			}
			// CROSS-SESSION GUARD: this was the LAST await in the function —
			// a fast A→B switch interleaves here. Without the re-check the
			// tail below runs with A's stale values while the user is on B:
			// `showProgressModal` adopts A's group flags, and
			// `restoredGroupSessionId = A` clobbers B's latch → the trigger
			// effect re-fires for A → its `stopGroupPoll('session change
			// disarm')` disarms B's freshly-armed live-group poller (B's
			// progress UI freezes / Generate no-ops).
			if (isStale()) return;
		}
		stopWatching();
		// A stale (persisted, no live task) running group re-opens its
		// modal so the user can dismiss it; a LIVE group re-opens its
		// progress view too — without this the live group's compact panel
		// mounts but stays invisible (open=false), and the session shows
		// no progress UI at all.
		showProgressModal = (groupStale && group.live === false && group.status === 'running') || isLiveGroup;
		restoredGroupSessionId = sessionId;
		// [GEN] endpoint: capture the generation-machinery counts AFTER
		// restore for THIS session. A healthy transition shows listeners
		// + taskViews consistent with `isLiveGroup` (0 when no live group).
		logGenEndpoint('ready', sessionId);
	}

	$effect(() => {
		const sessionId = selectedSessionId;
		if (sessionId && restoredGroupSessionId !== sessionId) {
			// [GEN] endpoint: capture the generation-machinery counts BEFORE
			// the disarm so a leaked listener/taskView from the PREVIOUS
			// session is visible in the trace (the ratchet signature).
			logGenEndpoint('disarm', sessionId);
			stopGroupPoll('session change disarm');
			groupProgress = 0;
			groupComposePhase = null;
			// Start a fresh stall window for THIS selection so the in-app
			// monitor attributes any longtask / freeze to the session just
			// picked (the record carries the session id).
			resetStallMeter(sessionId);
			// CLAIM THE LATCH SYNCHRONOUSLY, BEFORE the async restore. This is
			// the "blocking gate set BEFORE the work, commit = one atomic
			// write" invariant: the latch makes THIS session's restore
			// exactly-once and stops a fast A→B→A swing from re-entering the
			 // root [GEN] machinery (subscribeGroupWatcher / startGroupPoll /
			// fetchLatestGenerationGroupForSession) N times per visit. The
			// latch was previously written only at the restore's async tail,
			// so during an in-flight restore the session read as "unlatched"
			// and rapid swings kept re-arming the poller + Tauri listeners —
			// the cumulative IPC churn that pins the main thread mid-restore
			// (the [SV] mount … list_flows done … no [GEN] ready signature).
			// The restore body still guards every post-await write with
			// isStale(), so claiming early cannot clobber a newer session:
			// a stale tail returns before it touches the shared state.
			restoredGroupSessionId = sessionId;
			// SYNCHRONOUSLY clean up the previous session's Tauri event listeners
			// + task watcher BEFORE any async restore work. The old code deferred
			// these to the restore body's teardown block, so a fast A→B→C swing
			// that abandoned B's restore at isStale() orphaned B's listeners —
			// they kept firing on group events, ratcheting IPC work per swing
			// until the main thread pinned (~13 swings in ~30s). Making the
			// cleanup synchronous guarantees every switch releases the PREVIOUS
			// session's handles regardless of whether the in-flight restore
			// ever completes.
			groupUnlisten?.();
			groupUnlisten = null;
			stopWatching();
			logGenStep('trigger-sync-done', sessionId);
			void restoreSessionGenerationGroup(sessionId);
		}
	});

	// S9: surface media-mode coercions collected during load normalization
	// (unknown stored mode -> 'keyframes') instead of swallowing them
	// silently. Drains the store collector, so repeat calls are no-ops.
	function reportMediaCoercions() {
		const coerced = takeMediaModeCoercions();
		if (coerced.length > 0) {
			flashToast(`Unsupported media mode on ${coerced.join(', ')} — switched to Keyframes`, 'info');
		}
	}

	async function handleSessionSelect(sessionId: string) {
		const foundProject = projects.find(p =>
			p.sessions.some(s => s.id === sessionId)
		);

		if (foundProject) {
			// Single-transaction switch: bump the epoch so any in-flight
			// async work (group restore, in-flight media, pending composer
			// save) recognizes itself as stale at its next checkpoint.
			// `sessionSwitching` gates user-initiated generation entry
			// points for the duration of the load, so a mid-switch click
			// cannot start a run against a half-updated session.
			sessionEpoch += 1;
			const myEpoch = sessionEpoch;
			sessionSwitching = true;
			try {
				selectedProjectId = foundProject.id;
				selectedSessionId = sessionId;
				// Harness tabs: restore the tab the user last had open in THIS
				// session (per-session memory), not a global default — so a
				// session the user left on Director re-opens on Director. A
				// session with no recorded tab falls back to Pipes. A stale
				// Extract/Scoreboard view of a DIFFERENT session must not
				// carry over (the memory is keyed by id, so it can't).
				composerTab = sessionTabMemory[sessionId] ?? 'pipes';
				directorRunning = false;

				// Load fresh data from backend
				const loadResult = await loadSession(sessionId);
				// The effect below (keyed on selectedSessionId) fired already
				// on the write above; if the user switched AGAIN mid-load,
				// myEpoch is stale and this tail must not run.
				if (myEpoch !== sessionEpoch) return;

				if (loadResult.errors.length === 0) {
					// The store now holds the session. Bump the revision so
					// the `selectedSession` derived re-reads it. No tree-copy.
					touchSession(sessionId);
					markSessionLoaded(sessionId);
					saveProjects();
					reportMediaCoercions();
				} else {
					// Backend load failed (no Tauri backend in browser/E2E mode, or
					// the composer row doesn't exist yet). Fall back to the local
					// tree metadata so the composer store has the session's data
					// instead of a blank phantom.
					if (!sessions.get(sessionId)) {
						const local = foundProject.sessions.find((s: any) => s.id === sessionId);
						if (local) {
							hydrateSessions([local as any]);
							touchSession(sessionId);
							markSessionLoaded(sessionId);
							reportMediaCoercions();
						}
					}
				}
			} finally {
				if (myEpoch === sessionEpoch) sessionSwitching = false;
			}
		}
	}

	async function handleCreateProject(input: { name: string; path?: string }) {
			try {
				loading = true;
				// Default container with the profile layer:
				// <home>\VisionMachine\<profile>\Projects\<name>.
				const basePath = input.path || `${getHomeDir()}\\VisionMachine\\${sanitizeDirName(userName ?? '')}\\Projects`;
				const projectPath = `${basePath}\\${input.name}`;

				// Get user profile if not loaded
				if (!userProfileId) {
					const profileResult = await invoke('get_user_profile', {
						input: { userName }
					});
					userProfileId = profileResult as string;
				}

				// Create via backend
					const result = await invoke('create_project', {
						input: {
							name: input.name,
							directory_path: projectPath,
							profile_id: userProfileId
						}
					});

				const newProjectId = result as string;

				// Add to local state
				const newProject: ProjectData = {
					id: newProjectId,
					name: input.name,
					createdAt: Date.now(),
					directoryPath: projectPath,
					sessions: [],
					totalGenerations: 0,
					updatedAt: Date.now(),
					profileId: userProfileId || ''
				};

				projects = [...projects, newProject];
				selectedProjectId = newProject.id;
				await saveProjects();
			} catch (e) {
				console.error('[Workspace] Failed to create project:', e);
				error = `Failed to create project: ${e}`;
				// Fallback
				handleCreateProjectFallback(input);
			} finally {
				loading = false;
			}
		}

	function handleCreateProjectFallback(input: { name: string; path?: string }) {
		const basePath = input.path || `${getHomeDir()}\\VisionMachine\\${sanitizeDirName(userName ?? '')}\\Projects`;
		const projectPath = `${basePath}\\${input.name}`;
		
		const newProject: ProjectData = {
			id: crypto.randomUUID(),
			name: input.name,
			createdAt: Date.now(),
			directoryPath: projectPath,
			sessions: [],
			totalGenerations: 0,
			updatedAt: Date.now(),
			profileId: ''
		};
		
		projects = [...projects, newProject];
		selectedProjectId = newProject.id;
		saveProjects();
	}

	// ── S1 Trash (soft-delete) ──────────────────────────────────────────────
	// Panel delete buttons are *requests*: they open ConfirmDeleteModal and
	// never delete directly. Soft-delete tombstones the row (restorable);
	// the hard cascade (`delete_project`/`delete_session`) is reachable
	// only as Trash purge behind the same modal.

	async function loadTrash() {
		if (!isTauri() || !userProfileId) {
			trashedItems = [];
			return;
		}
		try {
			const result = await invoke('list_trash', {
				input: { profile_id: userProfileId },
			});
			trashedItems = ((result as any[]) ?? []).map((t: any) => ({
				kind: t.kind,
				id: t.id,
				name: t.name,
				deletedAt: t.deleted_at ?? '',
				projectId: t.project_id ?? t.id,
				projectName: t.project_name,
				sessionCount: t.session_count ?? 0,
			}));
		} catch (e) {
			console.error('[Workspace] Failed to load trash:', e);
		}
	}

	function handleDeleteProject(projectId: string) {
		const project = projects.find(p => p.id === projectId);
		if (!project) return;
		pendingConfirm = {
			mode: 'trash',
			kind: 'project',
			id: projectId,
			name: project.name,
			sessionCount: project.sessions?.length ?? 0,
		};
	}

	function handleDeleteSession(projectId: string, sessionId: string) {
		const project = projects.find(p => p.id === projectId);
		const session = project?.sessions.find(s => s.id === sessionId);
		if (!session) return;
		pendingConfirm = {
			mode: 'trash',
			kind: 'session',
			id: sessionId,
			projectId,
			name: session.name,
		};
	}

	function handlePurgeProject(projectId: string) {
		const item = trashedItems.find(t => t.kind === 'project' && t.id === projectId);
		pendingConfirm = {
			mode: 'purge',
			kind: 'project',
			id: projectId,
			name: item?.name ?? 'Project',
			sessionCount: item?.sessionCount ?? 0,
		};
	}

	function handlePurgeSession(sessionId: string) {
		const item = trashedItems.find(t => t.kind === 'session' && t.id === sessionId);
		pendingConfirm = {
			mode: 'purge',
			kind: 'session',
			id: sessionId,
			projectId: item?.projectId,
			name: item?.name ?? 'Session',
		};
	}

	async function restoreTrashProject(projectId: string) {
		if (!isTauri()) return;
		const item = trashedItems.find(t => t.kind === 'project' && t.id === projectId);
		try {
			await invoke('restore_project', { input: { project_id: projectId } });
			await loadProjects();
			await loadTrash();
			flashToast(`Restored “${item?.name ?? 'Project'}”`, 'info');
		} catch (e) {
			console.error('[Workspace] Failed to restore project:', e);
			flashToast(e instanceof Error ? e.message : String(e));
		}
	}

	async function restoreTrashSession(sessionId: string) {
		if (!isTauri()) return;
		const item = trashedItems.find(t => t.kind === 'session' && t.id === sessionId);
		try {
			await invoke('restore_session', { input: { session_id: sessionId } });
			await loadProjects();
			await loadTrash();
			flashToast(`Restored “${item?.name ?? 'Session'}”`, 'info');
		} catch (e) {
			console.error('[Workspace] Failed to restore session:', e);
			flashToast(e instanceof Error ? e.message : String(e));
		}
	}

	function applyProjectRemovedLocally(projectId: string): { removed: ProjectData | null; index: number } {
		const index = projects.findIndex(p => p.id === projectId);
		const removedProject = index >= 0 ? projects[index] : null;
		const removedSessionIds = (removedProject?.sessions ?? []).map((s: any) => s.id);
		for (const sid of removedSessionIds) {
			const pending = saveTimers.get(sid);
			if (pending !== undefined) {
				window.clearTimeout(pending);
				saveTimers.delete(sid);
			}
			delete saveStates[sid];
			sessions.delete(sid);
		}
		projects = projects.filter(p => p.id !== projectId);
		if (selectedProjectId === projectId) {
			selectedProjectId = null;
			selectedSessionId = null;
		}
		hydrateSessions((projects || []).flatMap((p: any) => p.sessions || []));
		saveProjects();
		return { removed: removedProject, index };
	}

	function applySessionRemovedLocally(projectId: string, sessionId: string): { removed: SessionData | null; index: number } {
		const project = projects.find(p => p.id === projectId);
		if (!project) return { removed: null, index: -1 };
		const index = project.sessions.findIndex(s => s.id === sessionId);
		const removed = index >= 0 ? project.sessions[index] : null;
		const pending = saveTimers.get(sessionId);
		if (pending !== undefined) {
			window.clearTimeout(pending);
			saveTimers.delete(sessionId);
		}
		delete saveStates[sessionId];
		sessions.delete(sessionId);
		const updatedSessions = project.sessions.filter(s => s.id !== sessionId);
		const updatedProject: ProjectData = {
			...project,
			sessions: updatedSessions,
			updatedAt: Date.now(),
		};
		projects = (projects || []).map((p: any) =>
			p.id === projectId ? updatedProject : p
		);
		if (selectedSessionId === sessionId) {
			selectedSessionId = null;
		}
		clearSessionLoaded(sessionId);
		hydrateSessions(updatedSessions);
		saveProjects();
		return { removed, index };
	}

	async function confirmPendingDelete() {
		const pending = pendingConfirm;
		if (!pending || confirmBusy) return;
		if (pending.kind === 'session' && !pending.projectId && pending.mode === 'trash') return;
		confirmBusy = true;
		try {
			if (pending.mode === 'purge') {
				if (isTauri()) {
					try {
						await invoke(
							pending.kind === 'project' ? 'delete_project' : 'delete_session',
							{
								input:
									pending.kind === 'project'
										? { project_id: pending.id }
										: { session_id: pending.id },
							},
						);
					} catch (e) {
						console.error('[Workspace] Failed to purge from trash:', e);
						flashToast(e instanceof Error ? e.message : String(e));
						return;
					}
				}
				pendingConfirm = null;
				await loadTrash();
				flashToast(`Deleted permanently: “${pending.name}”`, 'info');
				return;
			}

			// mode: 'trash' — soft-delete only, nothing hard-deleted here.
			const label = pending.kind === 'project' ? 'Project' : 'Session';
			if (isTauri()) {
				try {
					await invoke(
						pending.kind === 'project' ? 'soft_delete_project' : 'soft_delete_session',
						{
							input:
								pending.kind === 'project'
									? { project_id: pending.id }
									: { session_id: pending.id },
						},
					);
				} catch (e) {
					console.error('[Workspace] Failed to move to trash:', e);
					flashToast(e instanceof Error ? e.message : String(e));
					return;
				}
				if (pending.kind === 'project') applyProjectRemovedLocally(pending.id);
				else applySessionRemovedLocally(pending.projectId!, pending.id);
				pendingConfirm = null;
				await loadTrash();
				flashToast(`${label} “${pending.name}” moved to trash`, 'info', {
					actionLabel: 'Undo',
					durationMs: 15000,
					onAction: async () => {
						if (pending.kind === 'project') await restoreTrashProject(pending.id);
						else await restoreTrashSession(pending.id);
					},
				});
			} else {
				// Browser dev/E2E fallback: no backend tombstones — keep a local
				// snapshot so the Undo toast can reinsert the removed entry.
				let restoreLocally: (() => void) | null = null;
				if (pending.kind === 'project') {
					const r = applyProjectRemovedLocally(pending.id);
					const snapshot = r.removed ? JSON.parse(JSON.stringify(r.removed)) : null;
					const index = r.index;
					if (snapshot) {
						restoreLocally = () => {
							const next = [...projects];
							next.splice(Math.min(Math.max(index, 0), next.length), 0, snapshot);
							projects = next;
							hydrateSessions(snapshot.sessions ?? []);
							saveProjects();
						};
					}
				} else {
					const r = applySessionRemovedLocally(pending.projectId!, pending.id);
					const snapshot = r.removed ? JSON.parse(JSON.stringify(r.removed)) : null;
					const index = r.index;
					const ownerId = pending.projectId!;
					if (snapshot) {
						restoreLocally = () => {
							const owner = projects.find(p => p.id === ownerId);
							if (!owner) return;
							const sessionsList = [...owner.sessions];
							sessionsList.splice(Math.min(Math.max(index, 0), sessionsList.length), 0, snapshot);
							projects = projects.map(p =>
								p.id === ownerId ? { ...p, sessions: sessionsList } : p,
							);
							hydrateSessions([snapshot]);
							saveProjects();
						};
					}
				}
				pendingConfirm = null;
				flashToast(`${label} “${pending.name}” moved to trash`, 'info', {
					actionLabel: 'Undo',
					durationMs: 15000,
					onAction: () => {
						restoreLocally?.();
					},
				});
			}
		} finally {
			confirmBusy = false;
		}
	}

	async function handleCreateSession(projectId: string) {
		try {
			loading = true;
			const project = projects.find(p => p.id === projectId);
			if (!project) return;

			// New sessions inherit the user's generation defaults (Phase 2);
			// free-form settings strings are coerced into known values.
			const d = getSettings().generationDefaults;
			const defaultResolution = knownResolution(d.resolution);
			const defaultOrientation = knownOrientation(d.orientation);
			const maxFrames = getMaxFramesForResolution(defaultResolution);
			const defaultPipe: PipeRow = {
				id: crypto.randomUUID(),
				name: 'Pipe 1',
				lengthFrames: maxFrames,
				keyframes: [],
				qValue: d.qValue,
				cValue: d.cValue,
				subjectReferences: [],
				elements: [{
					id: crypto.randomUUID(),
					tag: 'timeline',
					segments: [],
				}],
				orderIndex: 0,
			};

			const sessionName = `Session ${project.sessions.length + 1}`;

			// Auto-include project files in session
			const projectFiles = userProjectsFiles[projectId] || [];
			const filesMetadata = projectFiles.map(f => ({
				id: f.id,
				fileName: f.fileName,
				filePath: f.filePath,
				fileType: f.fileType,
				fileSize: f.fileSize
			}));

			const pipesJson = JSON.stringify([defaultPipe]);
			const result = await invoke('create_session', {
				input: {
					project_id: projectId,
					name: sessionName,
					pipes_json: pipesJson,
					files_metadata: filesMetadata.length > 0 ? JSON.stringify(filesMetadata) : null
				}
			});

			const newSessionId = result as string;
			
			const newSession: SessionData = {
				id: newSessionId,
				name: sessionName,
				createdAt: Date.now(),
				updatedAt: Date.now(),
				directoryPath: `${project.directoryPath}\\session_${Date.now()}`,
				pipes: [defaultPipe],
				fps: d.fps,
				resolution: defaultResolution,
				orientation: defaultOrientation,
				totalGeneratedFrames: 0,
			};
			
			const updatedProject: ProjectData = {
				...project,
				sessions: [...project.sessions, newSession],
				updatedAt: Date.now(),
			};
			
			projects = (projects || []).map((p: any) =>
				p.id === projectId ? updatedProject : p
			);

			selectedSessionId = newSession.id;
			hydrateSessions([newSession]);
			// Bump the revision so `selectedSession` re-reads the store now
			// that it holds the new session (hydrateSessions does not fire
			// the revision; only the store's notifyUpdate / explicit touches do).
			touchSession(newSession.id);
			markSessionLoaded(newSession.id);
			await saveProjects();
		} catch (e) {
			console.error('[Workspace] Failed to create session:', e);
			// Fallback
			createSessionFallback(projectId);
		} finally {
			loading = false;
		}
	}

	function createSessionFallback(projectId: string) {
		const project = projects.find(p => p.id === projectId);
		if (!project) return;
		
		const d = getSettings().generationDefaults;
		const defaultResolution = knownResolution(d.resolution);
		const defaultOrientation = knownOrientation(d.orientation);
		const maxFrames = getMaxFramesForResolution(defaultResolution);
		const defaultPipe: PipeRow = {
			id: crypto.randomUUID(),
			name: 'Pipe 1',
			lengthFrames: maxFrames,
			keyframes: [],
			qValue: d.qValue,
			cValue: d.cValue,
			subjectReferences: [],
			elements: [{
				id: crypto.randomUUID(),
				tag: 'timeline',
				segments: [],
			}],
			orderIndex: 0,
			};
		
		const newSession: SessionData = {
			id: crypto.randomUUID(),
			name: `Session ${project.sessions.length + 1}`,
			createdAt: Date.now(),
			updatedAt: Date.now(),
			directoryPath: `${project.directoryPath}\\session_${Date.now()}`,
			pipes: [defaultPipe],
			fps: d.fps,
			resolution: defaultResolution,
			orientation: defaultOrientation,
			totalGeneratedFrames: 0,
		};
		
		const updatedProject: ProjectData = {
			...project,
			sessions: [...project.sessions, newSession],
		};

		projects = (projects || []).map((p: any) =>
			p.id === projectId ? updatedProject : p
		);

		selectedSessionId = newSession.id;
		// Register the fallback session in the composer store so composer
		// mutations don't hit a missing-session error (browser/dev mode has no
		// backend to create it server-side).
		hydrateSessions([newSession]);
		saveProjects();
		}

	async function handleRenameSession(sessionId: string, newName: string) {
		if (!selectedProject || !newName.trim()) return;

		// Persist the rename to SQLite (sessions.name)
		if (isTauri()) {
			try {
				await invoke('update_session', {
					input: { session_id: sessionId, updates: { name: newName } }
				});
			} catch (e) {
				console.error('[Workspace] Failed to rename session in backend:', e);
				return;
			}
		}

		// Sync the store's in-memory copy so the next saveSession writes the new name
		const storeSession = sessions.get(sessionId);
		if (storeSession) {
			storeSession.name = newName;
			// Bump the revision so the `selectedSession` derived picks up the
			// new name (in-place store mutation that bypasses notifyUpdate).
			touchSession(sessionId);
		}

		const updatedSessions = (selectedProject?.sessions || []).map((s: any) =>
			s.id === sessionId ? { ...s, name: newName, updatedAt: Date.now() } : s
		);

		const updatedProject: ProjectData = {
			...selectedProject,
			sessions: updatedSessions,
			updatedAt: Date.now(),
		};

		projects = (projects || []).map((p: any) =>
			p.id === selectedProject.id ? updatedProject : p
		);
		saveProjects();
	}

	// handleDeleteSession: the S1 request handler lives with the other
	// Trash handlers above; confirmPendingDelete owns the destructive step.

	// ── Open folder (project / session media dir, 0009) ───────────────────────

	async function handleOpenProjectFolder(projectId: string) {
		if (!isTauri()) return;
		// Backend resolves the project's media root (or errors when unset) and
		// reveals it in the OS explorer — not a picker. *nix builds reuse the
		// same helper (platform-appropriate opener in Rust).
		try {
			const dir = await invoke<string>('reveal_media_folder', { scope: 'project', id: projectId });
			flashToast(`Opened project folder: ${dir}`, 'info');
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		}
	}

	async function handleOpenSessionFolder(sessionId: string) {
		if (!isTauri()) return;
		try {
			const dir = await invoke<string>('reveal_media_folder', { scope: 'session', id: sessionId });
			flashToast(`Opened session folder: ${dir}`, 'info');
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		}
	}

	// ── Project export / import (S5 portability) ──────────────────────────────
	// Rust input structs have no rename_all, so JSON keys are the snake_case
	// field names verbatim (mirrors the create_project call above).

	let exportingProjectId = $state<string | null>(null);
	let importingProject = $state(false);

	async function handleExportProject(projectId: string) {
		if (!isTauri() || exportingProjectId) return;
		const projectName = projects.find((p) => p.id === projectId)?.name ?? 'project';
		const safeName = projectName.replace(/[\\/:*?"<>|]/g, '-').trim() || 'project';
		const dest = await saveDialog({
			defaultPath: `${safeName}.vmproject.zip`,
			filters: [{ name: 'VisionMachine project', extensions: ['zip'] }],
		}).catch((e) => {
			swallow('saveDialog failed (project export)', e);
			return null;
		});
		if (!dest || Array.isArray(dest)) return;
		exportingProjectId = projectId;
		try {
			const report = await invoke<{ bytes: number; files: number; sessions: number }>(
				'export_project_zip',
				{ input: { project_id: projectId, dest_path: dest } }
			);
			flashToast(`Exported project — ${report.files} files, ${formatBytes(report.bytes)}`, 'info');
		} catch (e) {
			flashToast(`Export failed: ${e}`, 'error');
		} finally {
			exportingProjectId = null;
		}
	}

	async function handleImportProject() {
		if (!isTauri() || importingProject) return;
		const picked = await openDialog({
			multiple: false,
			filters: [{ name: 'VisionMachine project', extensions: ['zip'] }],
		}).catch((e) => {
			swallow('openDialog failed (project import)', e);
			return null;
		});
		if (!picked || Array.isArray(picked)) return;
		importingProject = true;
		try {
			if (!userProfileId) {
				const profileResult = await invoke('get_user_profile', {
					input: { userName }
				});
				userProfileId = profileResult as string;
				lastLoadedProfile = userName;
			}
			const report = await invoke<{ project_id: string; sessions: number }>(
				'import_project_zip',
				{ input: { zip_path: picked, profile_id: userProfileId } }
			);
			await loadProjects();
			flashToast(`Imported project — ${report.sessions} session(s)`, 'info');
		} catch (e) {
			flashToast(`Import failed: ${e}`, 'error');
		} finally {
			importingProject = false;
		}
	}

	// ── Copy session (full duplicate, new name + id) ──────────────────────────

	// Copy a session: full duplicate (new id + name) carrying the DESIGN
	// only — layout, prompts, user-provided URLs. No media-tree copy and no
	// carried artifacts: the backend re-mints every piece id and blanks the
	// previews / last-gen state, so the copy's runs mint artifacts of its
	// own (nothing re-rooted from the source — the uuid flow stays
	// unambiguous). The name suffixes "(copy)" until it is unique among the
	// project's sessions; the busy guard (reuses the project `loading`
	// flag) covers the short backend call.
	async function handleCopySession(sessionId: string) {
		if (!isTauri()) return;
		const src = (projects || []).flatMap((p: any) => p.sessions || []).find((s: any) => s.id === sessionId);
		const projectId = (projects || []).find((p: any) =>
			(p.sessions || []).some((s: any) => s.id === sessionId)
		)?.id;
		if (!src || !projectId) return;
		const baseName = src.name || 'Session';

		// "(copy)" → "(copy copy)" → … until unique within the project.
		const siblingNames = new Set(
			(projects || []).find((p: any) => p.id === projectId)?.sessions?.map((s: any) => s.name) ?? []
		);
		let newName = `${baseName} (copy)`;
		while (siblingNames.has(newName)) {
			newName = `${newName} (copy)`;
		}

		loading = true;
		try {
			const newId = await invoke<string>('duplicate_session', {
				input: { session_id: sessionId, new_name: newName },
			});
			if (!newId) return;

			// PHASE 1: the tree gets a read-only index shell (pipes: []),
			// NOT a deep clone of the composer data. The store is the
			// single producer — `loadSession(newId)` below puts the
			// backend's authoritative data into the sessions Map, and
			// `touchSession` fires the revision so `selectedSession`
			// re-reads it. No second copy of pipes ever enters the tree.
			const copySession: any = {
				...src,
				id: newId,
				name: newName,
				pipes: [], // index shell — the store holds the real data
			};
			projects = (projects || []).map((p: any) =>
				p.id === projectId ? { ...p, sessions: [...p.sessions, copySession] } : p
			);
			// Select the copy immediately so it opens without a second click, and
			// load the backend's rekeyed + re-rooted composer into the store.
			selectedSessionId = newId;
			selectedProjectId = projectId;
			const loadResult = await loadSession(newId);
			if (loadResult.errors.length === 0) {
				// The store now holds the new session. Bump the revision so
				// `selectedSession` re-reads it. No tree-copy.
				touchSession(newId);
				markSessionLoaded(newId);
			}
			// Hydrate the store from the tree index so the ProjectsPanel's
			// session list stays complete (metadata only; composer data
			// already lives in the store after loadSession).
			hydrateSessions((projects || []).flatMap((p: any) => p.sessions || []));
			flashToast(`Copied as "${newName}"`, 'success');
		} catch (e) {
			console.error('[Workspace] copy session:', e);
			flashToast('Failed to copy session', 'error');
		} finally {
			loading = false;
		}
	}

	// Settings (FPS / resolution / orientation) mutate through the
	// composerStore (updateFPS / updateResolution / updateOrientation), which
	// notifies onUpdate → UI re-sync + debounced saveSession() → SQLite.
	// There is no separate session-persistence path in this component.

	function handleGenerate() {
		if (!selectedSession || !selectedSession.pipes?.length) return;
		if (groupActive) { flashToast('Session generation is already in progress — open it from the pill, or wait for it to finish', 'info'); return; }
		showSessionGenerateModal = true;
	}

	async function confirmSessionGenerate(models: ModelSelection, seed: number | null, failurePolicy: FailurePolicy, autoCompose: boolean, _stats: SessionGenerateStats, runStats: RunStats | null, pipeParams: Record<string, PipeParamOverride> | null, forceLastFrames: Record<string, boolean> | null, trimBoundary: Record<string, boolean> | null) {
		if (!selectedSession) return;
		// Single-transaction gate: a session switch is in flight (loadSession
		// pending, project not yet settled). Starting a paid generation run
		// against a half-updated session would race the switch's own writes,
		// so block until the switch commits.
		if (sessionSwitching) { flashToast('Session is switching — wait a moment', 'info'); return; }
		if (groupActive) { flashToast('Session generation is already in progress', 'info'); return; }
		// Item 3 (RC3): the engine reads per-pipe q/c from SQLite — flush the
		// 800ms-debounced save so a slider edit made right before Generate is
		// not lost to the race (best-effort; the run reads the DB regardless).
		await saveSession(selectedSession.id);
		// Read-only (paid) model gate: the session flow's "continue" policy
		// tolerates per-pipe conflicts, but a paid-only model can never run —
		// block the whole run instead.
		const s = getSettings();
		const svp = getPreset(s.providers.video.preset);
		if (svp && getModel(svp, models.videoModel)?.readOnly) {
			flashToast('Video model is read-only (paid) — pick a generable model in Settings', 'error');
			return;
		}
		try {
			// Per-pipe prompts + profile + resolved specs, matching the per-pipe
			// `start_generation` flow — the provider engine REQUIRES the
			// resolved image/video specs, or every pipe's video stage fails
			// with "video stage has no resolved video spec".
			const pair = resolveSpecs(models.imageModel, models.videoModel);
			const prompts: Record<string, string> = {};
			for (const p of selectedSession.pipes) prompts[p.id] = summarizePipe(p, { fps: selectedSession?.fps ?? undefined });
			const result = await startSessionGeneration({ sessionId: selectedSession.id, imageModel: models.imageModel, videoModel: models.videoModel, seed, profileId: getProfileId() ?? undefined, failurePolicy, autoCompose, pipeIds: selectedSession.pipes.map((p) => p.id), prompts, imageSpec: pair.image?.spec ?? null, videoSpec: pair.video?.spec ?? null, runStats: runStats ?? null, pipeParams: pipeParams ?? null, forceLastFrames, trimBoundary });
			showSessionGenerateModal = false;
			activeGroupId = result.groupId;
			localStorage.setItem(`visionmachine:generation-group:${selectedSession.id}`, result.groupId);
			restoredGroupSessionId = selectedSession.id;
			groupStatus = 'running';
			groupStale = false;
			groupProgress = 0;
			groupComposePhase = null;
			groupTaskId = result.firstTaskId;
			groupPipeTaskIds = { [result.firstView.pipeId]: result.firstTaskId };
			groupTaskViews = { [result.firstView.pipeId]: result.firstView };
			startGroupPoll();
			const firstPipe = selectedSession.pipes.find((p) => p.id === result.firstView.pipeId);
			if (firstPipe) {
				const startedAt = Date.now();
				const groupLog = buildGenerationLogEntry(result.firstTaskId, selectedSession.id, firstPipe, models, startedAt, seed);
				groupLog.groupId = result.groupId;
				activeLogEntry = groupLog;
				void writeGenerationLogStart(groupLog);
			}
			startWatchingTask(result.firstTaskId, result.firstView);
			groupComposeState = null;
			groupComposeError = null;
			groupSessionVideoPath = null;
			groupSessionVideoOwner = null;
			subscribeGroupWatcher(result.groupId, { models, seed });
		} catch (e) { flashToast(e instanceof Error ? e.message : String(e), 'error'); }
	}

	async function cancelSessionGenerationGroup() {
		if (!activeGroupId) return;
		stopGroupPoll();
		try { await cancelSessionGeneration(activeGroupId); } catch (e) { flashToast(e instanceof Error ? e.message : String(e), 'error'); }
	}

	// ── Session video composition (A5): splice the pipes' last-gen videos ──

	let composing = $state(false);
	let compositionWasCancelled = false;
	let compositionProgress = $state<{ phase: 'preparing' | 'copy' | 'reencode' | 'finalizing' | 'complete'; progress: number; detail?: string } | null>(null);
	let compositionUnlisten: (() => void) | null = null;
	let ffmpegCapability = $state<{ source: string; path: string } | null>(null);
	// Own settings-change listener for the ffmpeg re-probe (kept so onDestroy
	// can remove exactly this one — the settings store is multi-listener).
	let syncFfmpegReprobe: (() => void) | null = null;

	function compositionLabel(state: typeof compositionProgress): string {
		if (!state) return 'Composing…';
		const percent = Math.round(state.progress * 100);
		if (state.phase === 'preparing') return 'Preparing…';
		if (state.phase === 'copy') return percent > 0 ? `Copying ${percent}%` : 'Copying…';
		if (state.phase === 'reencode') return percent > 0 ? `Encoding ${percent}%` : 'Encoding…';
		if (state.phase === 'finalizing') return 'Finalizing…';
		return 'Finalizing…';
	}

	onMount(() => {
		void subscribeCompositionProgress((event) => {
			if (composing && event.sessionId === selectedSessionId) {
				compositionProgress = applyCompositionProgress(compositionProgress, event);
			}
		}).then((unlisten) => { compositionUnlisten = unlisten; });
		if (!isTauri()) return;
		const reprobe = () => {
			void invoke<{ source: string; path: string; versionLine: string }>('probe_ffmpeg')
				.then((r) => { ffmpegCapability = { source: r.source, path: r.path }; })
				.catch(() => { ffmpegCapability = null; });
		};
		reprobe(); // initial probe on mount
		// Re-probe when a settings commit lands (a user-set ffmpeg path takes
		// effect without a restart). Own listener — additive store, so it
		// coexists with the settings/providerStatus re-sync listener.
		syncFfmpegReprobe = () => { void reprobe(); };
		setOnSettingsChange(syncFfmpegReprobe);
	});

	function cancelSessionVideoComposition() {
		if (!selectedSession || !composing) return;
		void invoke<boolean>('cancel_session_video_composition', {
			input: { session_id: selectedSession.id }
		}).then((cancelled) => {
			if (cancelled) compositionWasCancelled = true;
		}).catch((e) => {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		});
	}

	function composeSessionVideo() {
		if (!selectedSession || composing) return;
		// Single-transaction gate: don't start a compose against a session
		// that is still mid-switch (loadSession pending, project unsettled).
		if (sessionSwitching) { flashToast('Session is switching — wait a moment', 'info'); return; }
		const hasSources = selectedSession.pipes?.some((p: any) => p.lastGeneration?.videoPath);
		if (!hasSources) {
			flashToast(APP_CONSTANTS.strings.composeSessionNoSources, 'info');
			return;
		}
		if (ffmpegCapability?.source === 'none') {
			flashToast(APP_CONSTANTS.strings.composeSessionNoFfmpeg, 'error');
			return;
		}
		// Item 10: open the compose-select modal — the user picks WHICH pipes
		// to splice (partial sessions compose their generated subset) and sets
		// a signed cut per boundary. The invoke lives in runComposeSelected.
		composeSelectOpen = true;
	}

	/** Item 10: run the compose with the modal's selection + signed boundary
	 *  map. pipe_ids rides explicitly (backend keeps the requested order);
	 *  overlap_frames: negative cuts the PREVIOUS pipe's tail, positive the
	 *  NEW pipe's head, null = classic lossless splice. */
	function runComposeSelected(pipeIds: string[], overlap: Record<string, number> | null) {
		if (!selectedSession || composing) return;
		composing = true;
		compositionProgress = { phase: 'preparing', progress: 0, detail: 'Preparing sources' };
		invoke<{ outputPath: string; ffmpegSource: string; sourcePipes: string[] }>(
			'compose_session_video',
			{ input: { session_id: selectedSession.id, pipe_ids: pipeIds, trim_boundary: null, overlap_frames: overlap } },
		)
		.then((r) => {
			compositionProgress = { phase: 'complete', progress: 1, detail: 'Complete' };
			flashToast(
				overlap ? 'Session video ready (boundary-trimmed)' : APP_CONSTANTS.strings.composeSessionDone,
				'success',
			);
			// Point the top panel at the composed file (served via read_media_file).
			void attachSessionVideo(r.outputPath, `${selectedSession?.name ?? 'Session'} — video`);
			// 0012 G8: the manual compose just ran with the CURRENT target/crop,
			// so the snapshot is no longer stale — clear it.
			groupComposeSnapshot = null;
			// Item 10: refresh the session row so the trim-aware playhead
			// layout picks up the persisted boundary map immediately.
			void loadSession(selectedSession.id);
		})
		.catch((e) => {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		})
		.finally(() => { composing = false; });
	}

	/** Cut-mode "Compose final": build the plain video backbone (the session
	 *  splice), then run the cut audio-mix graph over it (compose_final_cut)
	 *  with the live final-cut sidecar the owner arranged in the Cut tab. The
	 *  cut's added sound lanes + original-audio gain land on the new master;
	 *  the result is attached to the top panel and persisted. */
	function composeFinalCut(cut: import('$types').SessionFinalCut, mastering?: import('$types').CompositionPreset) {
		if (!selectedSession || composing) return;
		const sessionId = selectedSession.id;
		const hasSources = selectedSession.pipes?.some((p: any) => p.lastGeneration?.videoPath);
		if (!hasSources) { flashToast(APP_CONSTANTS.strings.composeSessionNoSources, 'info'); return; }
		if (ffmpegCapability?.source === 'none') { flashToast(APP_CONSTANTS.strings.composeSessionNoFfmpeg, 'error'); return; }
		composing = true;
		compositionProgress = { phase: 'preparing', progress: 0, detail: 'Composing final cut…' };
		// 1. Build the plain video backbone (the session splice) — the cut graph
		//    mixes audio over this spine.
		invoke<{ outputPath: string }>('compose_session_video', {
			input: { session_id: sessionId, pipe_ids: null, trim_boundary: null, overlap_frames: null },
		})
			.then((r) => {
				compositionProgress = { phase: 'reencode', progress: 0.5, detail: 'Mixing sound…' };
				// 2. Run the cut audio-mix graph over the backbone + the owner's
				//    arranged sound lanes (added tracks + original-audio gain),
				//    driving the mastering preset (loudnorm -14 LUFS + bus
				//    compressor/limiter + per-lane tone).
				return invoke<{ finalPath: string; tracks: number }>('compose_final_cut', {
					input: { session_id: sessionId, cut, video_backbone: r.outputPath, mastering: mastering || undefined },
				});
			})
			.then((r) => {
				compositionProgress = { phase: 'complete', progress: 1, detail: 'Complete' };
				flashToast(`Final cut ready (${r.tracks} sound lane${r.tracks === 1 ? '' : 's'})`, 'success');
				void attachSessionVideo(r.finalPath, `${selectedSession?.name ?? 'Session'} — final`);
				groupComposeSnapshot = null;
				void loadSession(sessionId);
			})
			.catch((e) => {
				flashToast(e instanceof Error ? e.message : String(e), 'error');
				compositionProgress = null;
			})
			.finally(() => { composing = false; });
	}

	// ── Pipe-level generation flow (D1–D9) ──────────────────────────────────

	function openGenerateModal(pipeId: string) {
		if (!isTauri() || !selectedSession) return;
		generateModalPipeId = pipeId;
		showGenerateModal = true;
	}

	function markBrokenRefs(pipeId: string, broken: RefUrlTarget[]) {
		const prefix = `${pipeId}:`;
		brokenRefs = new Set(
			[...brokenRefs].filter((k) => !k.startsWith(prefix)).concat(broken.map((t) => `${pipeId}:${t.refId}`)),
		);
	}

	/** D5 gate: unreachable reference → no task, red-out chips, keep the modal open. */
	async function confirmGenerate(models: ModelSelection, seed: number | null = null) {
		if (!generatePipe || !selectedSession) return;
		// Single-transaction gate: block starting a per-pipe run against a
		// session that is still mid-switch.
		if (sessionSwitching) { flashToast('Session is switching — wait a moment', 'info'); return; }
		const pipe = generatePipe;
		// Item 3 (RC3): flush the debounced composer save before the engine
		// reads q/c from SQLite (slider edit → immediate Generate race).
		await saveSession(selectedSession.id);
		// Pass the video media spec so collectRemoteUrls can skip subjects
		// when the model is in plain keyframe mode (subjects are inert there).
		const videoSpecForCheck = getPreset(settings.providers.video.preset) ?
			getModel(getPreset(settings.providers.video.preset)!, models.videoModel) : undefined;
		const videoMedia = videoSpecForCheck?.media;
		const broken = await checkRemoteUrls(collectRemoteUrls(pipe, videoMedia));
		if (broken.length > 0) {
			markBrokenRefs(pipe.id, broken);
			flashToast(`${APP_CONSTANTS.strings.refNotAccessible}: ${broken[0].url}`, 'error');
			return;
		}
		// Read-only (paid) model gate (Q3): visible in Settings, never generable.
		const vp = getPreset(settings.providers.video.preset);
		const vidSpec = vp ? getModel(vp, models.videoModel) : undefined;
		if (vidSpec?.readOnly) {
			flashToast('Video model is read-only (paid) — pick a generable model in Settings', 'error');
			return;
		}
		// Phase A: resolve the model specs and run the concrete pre-checks
		// (E4/E6). Any conflict blocks generation with its specific message.
		const pair = resolveSpecs(models.imageModel, models.videoModel);
		const conflicts = pipePrechecks(pipe, selectedSession, pair.image?.spec ?? null, pair.video?.spec ?? null);
		if (conflicts.length > 0) {
			for (const c of conflicts) flashToast(c.message, 'error');
			return;
		}
		try {
			const startedAt = Date.now();
			// 10 s guard: `start_generation` should resolve in < 1 s normally
			// (DB lock + registry start). A hang means the backend is stuck —
			// surface it rather than leaving the button on “Starting…” forever.
			const res = await Promise.race([
				invoke<{ task_id: string; view?: GenerationTaskView }>('start_generation', {
					input: {
						session_id: selectedSession.id,
						pipe_id: pipe.id,
						prompt: summarizePipe(pipe, { fps: selectedSession?.fps ?? undefined }),
						// Per-run model override (Phase 4): recorded in the log now,
						// consumed by the provider engine when it lands.
						image_model: models.imageModel,
						video_model: models.videoModel,
						seed: seed ?? undefined,
						// Phase A: profile + resolved specs travel with the task.
						profile_id: getProfileId() ?? undefined,
						image_spec: pair.image?.spec ?? undefined,
						video_spec: pair.video?.spec ?? undefined,
					},
				}),
				new Promise<never>((_, reject) =>
					setTimeout(() => reject(new Error('start_generation timed out after 10 s — backend is stuck')), 10000),
				),
			]);
			showGenerateModal = false;
			// Capture the exact run params so a later "Reset generation" can
			// replay this same run (same models + seed) without re-picking.
			lastGenerateParams = { pipeId: pipe.id, models, seed: seed ?? null };
			startWatchingTask(res.task_id, res.view ?? null);
			// Portable generation log: which model made which piece (P4/P5).
			// Built AFTER startWatchingTask (which resets the entry) so the
			// progress modal shows the run's state (models + full stage list)
			// from the moment it opens.
			const entry = buildGenerationLogEntry(res.task_id, selectedSession.id, pipe, models, startedAt, seed);
			activeLogEntry = entry;
			void writeGenerationLogStart(entry);
		} catch (e) {
			// start_generation rejected (or timed out): log the concrete reason
			// so a failed start is diagnosable, then keep the modal open — the
			// user can read the toast and re-try (a broken modal would hide it).
			console.error('[Workspace] start_generation failed:', e);
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		}
	}

	// ── Portable generation log (P4/P5) ──────────────────────────────
	/** One piece per keyframe / subject + the video stage; models as chosen. */
	function buildGenerationLogEntry(
		taskId: string,
		sessionId: string,
		pipe: PipeRow,
		models: ModelSelection,
		startedAt: number,
		seed: number | null = null,
	): GenerationLogEntry {
		const s = getSettings();
		const sess = selectedSession;
		const params = {
			fps: sess?.fps ?? s.generationDefaults.fps,
			resolution: sess?.resolution ?? s.generationDefaults.resolution,
			q: pipe.qValue,
			c: pipe.cValue,
			seed: seed ?? undefined,
		};
		const pieces: GenerationLogPiece[] = [
			...pipe.keyframes.map((k): GenerationLogPiece => ({
				kind: 'keyframe',
				refId: k.id,
				provider: s.providers.image.preset,
				model: models.imageModel,
				status: 'pending',
				params,
			})),
			...(pipe.subjectReferences ?? []).map((r): GenerationLogPiece => ({
				kind: 'subject',
				refId: r.id,
				provider: s.providers.image.preset,
				model: models.imageModel,
				status: 'pending',
				params,
			})),
			{
				kind: 'video',
				refId: pipe.id,
				provider: s.providers.video.preset,
				model: models.videoModel,
				status: 'pending',
				params,
			},
		];
		return {
			taskId,
			sessionId,
			pipeId: pipe.id,
			startedAt,
			status: 'running',
			pieces,
		};
	}

	/** Persist the start entry (redacted before it leaves the process, P5). */
	async function writeGenerationLogStart(entry: GenerationLogEntry) {
		try {
			await logGeneration(entry);
		} catch (e) {
			console.error('[Workspace] log_generation (start):', e);
		}
	}

	/** Terminal state: upsert the entry with per-piece results + finishedAt. */
	async function updateGenerationLog(view: GenerationTaskView) {
		try {
			const existing = await getGenerationLog(view.taskId);
			if (!existing) return;
			for (const stage of view.stages) {
				const piece = existing.pieces.find(
					(p) => p.kind === stage.sourceKind && p.refId === stage.sourceId,
				);
				if (!piece) continue;
				if (stage.status === 'done' || stage.status === 'ready') piece.status = 'done';
				else if (stage.status === 'error') piece.status = 'error';
				else piece.status = 'cancelled';
				if (stage.imageOutput) piece.outputRef = stage.imageOutput;
				if (stage.error) piece.error = stage.error;
			}
			if (view.status === 'done' && view.outputPath) {
				const videoPiece = existing.pieces.find((p) => p.kind === 'video');
				if (videoPiece) videoPiece.outputRef = view.outputPath;
			}
			existing.status = view.status === 'done' ? 'done' : view.status === 'cancelled' ? 'cancelled' : 'error';
			existing.finishedAt = Date.now();
			if (activeLogEntry?.taskId === view.taskId) activeLogEntry = existing;
			await logGeneration(existing);
		} catch (e) {
			console.error('[Workspace] log_generation (terminal):', e);
		}
	}

	/** Re-validate one reference after its modal save; clears the red-out on success. */
	async function recheckRef(pipeId: string, refId: string) {
		const pipe = pipes.find((p) => p.id === pipeId);
		if (!pipe) return;
		const vs = getPreset(settings.providers.video.preset);
		const vm = vs?.models.find((m) => m.id === settings.providers.video.model)?.media;
		const targets = collectRemoteUrls(pipe, vm).filter((t) => t.refId === refId);
		const broken = await checkRemoteUrls(targets);
		if (broken.length === 0) {
			const key = `${pipeId}:${refId}`;
			brokenRefs = new Set([...brokenRefs].filter((k) => k !== key));
		} else {
			markBrokenRefs(pipeId, broken);
		}
	}

	async function fetchGenerationTask(taskId: string): Promise<GenerationTaskView> {
		return (await invoke('get_generation_task', { task_id: taskId })) as GenerationTaskView;
	}

	/** Apply the terminal side-effects exactly once per task. A live event + an
	 *  on-demand refresh (focus / refresh button) + the fallback poll can all see
	 *  the terminal state; this dedups so the effects run once. */
	async function reconcileTerminal(view: GenerationTaskView) {
		if (terminalHandled.has(view.taskId)) return;
		terminalHandled.add(view.taskId);
		// Cache the terminal view so the requestLog path (absent on DB-fallback
		// rows on pre-0007 DBs, always dropped by the evicted-registry path)
		// survives later re-syncs of the same task.
		if (view.requestLog) lastTaskView = view;
		await handleTaskTerminal(view);
	}

	/** Watch a task: subscribe to the backend state-machine events (primary,
	 *  low latency) AND keep a 5 s poll as a fallback in case an event is
	 *  dropped (webview reloaded, tab backgrounded). Both drive the same
	 *  `activeTask` view; terminal side-effects apply once via `reconcileTerminal`. */
	function startWatchingTask(taskId: string, initialView?: GenerationTaskView | null) {
		// NEW run armed: any in-flight session-restore for this session must
		// now bail at its next `isStale()` checkpoint instead of clobbering
		// this run's live progress UI (the "press Generate → instantly
		// minimized, no progress bar" race). The restore's own re-arm of an
		// EXISTING live group goes through subscribeGroupWatcher (no bump),
		// so a restore can never invalidate itself.
		generationArmEpoch += 1;
		stopWatching();
		lastTaskView = initialView ?? null;
		activeTaskId = taskId;
		activeTask = initialView ?? null;
		activeLogEntry = null;
		showProgressModal = true;
		// A fresh task: clear the previous task's terminal marker + minimize
		// flag so the pill reads as a new running task, not a stale outcome.
		pillTerminal = null;
		generationError = null; // Clear error indicator on new generation
		generationErrorHint = null;
		generationErrorBundle = null;
		progressMinimized = false;
		// Seed with the authoritative view right now (the machine may already be
		// ahead of the first event / tick), then follow the live stream.
		// The `start_generation` command returns the initial view so the modal
		// has state (stage list + progress) from the moment it opens instead of
		// waiting for the first refresh/event round-trip.
		void refreshActiveTask();
		// Fallback-only poll (backend events are the primary signal): a 5 s
		// cadence is plenty for "did the event stream die" recovery, and it
		// stops the pill/modal re-rendering every second.
		poller = pollTask({
			taskId,
			fetchTask: fetchGenerationTask,
			onTick: onTaskTick,
			intervalMs: 5000,
		});
		subscribeGenTask((ev) => {
			if (ev.taskId !== activeTaskId) return;
			activeTask = ev.view;
			if (ev.view.requestLog) lastTaskView = ev.view;
			if (ev.kind === 'terminal') void reconcileTerminal(ev.view);
		}).then((unlisten) => {
			genUnlisten = unlisten;
		});
	}

	function stopWatching() {
		stopPoller();
		genUnlisten?.();
		genUnlisten = null;
		activeTaskId = null;
	}

	function stopPoller() {
		poller?.stop();
		poller = null;
	}

	/** Fallback tick (5 s poll): drive `activeTask` the same way events do. */
	function onTaskTick(view: GenerationTaskView) {
		activeTask = view;
		if (view.requestLog) lastTaskView = view;
		if (isTerminalTaskStatus(view.status)) {
			stopPoller();
			void reconcileTerminal(view);
		}
	}

	/** On-demand refresh: re-read the authoritative view from the backend cache
	 *  (registry / DB fallback). Triggered by the modal's refresh button and by
	 *  window focus — the user's "am I on the latest?" gesture. The DB fallback
	 *  row drops `requestLog`, so re-seed it from the cached view when we have
	 *  one for this task: the expander must stay usable on re-syncs, not just
	 *  on the initial event stream. */
	async function refreshActiveTask() {
		if (!activeTaskId) return;
		try {
			const view = await fetchGenerationTask(activeTaskId);
			if (view.taskId !== activeTaskId) return; // task changed mid-fetch
			if (!view.requestLog && lastTaskView?.taskId === activeTaskId && lastTaskView.requestLog) {
				view.requestLog = lastTaskView.requestLog;
			}
			activeTask = view;
			if (isTerminalTaskStatus(view.status)) await reconcileTerminal(view);
		} catch (e) {
			console.error('[Workspace] refreshActiveTask:', e);
		}
	}

	/** Degraded-download retry (2026-11-11): the progress modal's "Retry
	 *  download now" affordance. The backend pass re-fetches every
	 *  `download_failed` marker in the session (bounded), repairs the task
	 *  row / piece log / composer last_generation, and returns which
	 *  markers healed vs. are still gated. On a heal, re-load the session
	 *  so the preview + `last_generation` flip to the recovered local
	 *  clip; return a note the modal can show. */
	async function retryVideoDownloads(): Promise<string | null> {
		const sid = activeTask?.sessionId ?? selectedSessionId;
		if (!isTauri() || !sid) return null;
		const result = await recoverVideoDownloads(sid);
		if (!result) return null; // browser dev / Tauri invoke failed
		if (result.healed.length > 0) {
			const reloaded = await loadSession(sid);
			const task = activeTask; // local capture: the .find() closure would
			// otherwise drop the `activeTask` null-narrowing (Svelte 5 `let`).
			if (reloaded.session && task) {
				// Re-point the live task view's terminal output at the local
				// file so the degraded band disappears on the next render.
				const local = reloaded.session.pipes.find(
					(p: any) => p.id === task.pipeId,
				)?.lastGeneration?.videoPath;
				if (local && /^https?:/i.test(task.outputPath ?? '')) {
					activeTask = { ...task, outputPath: local };
				}
			}
			flashToast(
				`Recovered ${result.healed.length} video download(s)`,
				'success',
			);
			return result.stillGated.length
				? `${result.stillGated.length} clip(s) still gated — retry again when the CDN frees up`
				: null;
		}
		return result.stillGated.length
			? `Still gated (${result.stillGated.length} clip(s)) — the CDN block is active right now; it re-heals automatically on the next session open`
			: 'No pending video downloads in this session';
	}

	/** Window focus may have let events be coalesced/throttled; re-sync. */
	function onWindowFocus() {
		if (activeTaskId && activeTask && !isTerminalTaskStatus(activeTask.status)) {
			void refreshActiveTask();
		}
	}

	/** Window blur: flush pending debounced saves now instead of waiting
	 *  out the 800 ms timer (which a close inside that window would lose). */
	function onWindowBlur() {
		void flushPendingSaves();
	}

	/** Terminal state: flip reference statuses + attach the artifact (D1/D4). */
	async function handleTaskTerminal(view: GenerationTaskView) {
		await updateGenerationLog(view);
		for (const o of refOutcomes(view)) {
			await markRefStatus(view.sessionId, view.pipeId, o.kind, o.refId, o.status);
		}
		// Link every completed image stage back to its keyframe/subject so the
		// chip shows the thumbnail and the next video run can prefer the
		// fetchable remote URL. Await each attach so the in-memory session is
		// fully updated before the forced save below persists it to SQLite —
		// the 800 ms notifyUpdate debounce alone is not enough: the user can
		// close the app before it fires, and the recovery backfill (session
		// load) has to re-do the work on every start.
		for (const stage of view.stages) {
			if (
				stage.imageOutput &&
				(stage.status === 'done' || stage.status === 'ready') &&
				stage.sourceKind !== 'video'
			) {
				await attachGeneratedImage(
					view.sessionId,
					view.pipeId,
					stage.sourceKind === 'keyframe' ? 'keyframe' : 'subject',
					stage.sourceId,
					stage.imageOutput,
					stage.imageRemoteUrl ?? undefined,
				);
			}
		}
		if (view.status === 'done' && view.outputPath) {
			await attachLastGeneration(view.sessionId, view.pipeId, {
				taskId: view.taskId,
				videoPath: view.outputPath,
				generatedAt: Date.now(),
				status: 'done',
			});
			// The terminal event is the ownership boundary for the artifact.
			// Persist it before reporting success; the normal update debounce
			// can otherwise lose the path if the app restarts immediately.
			if (isTauri()) {
				const saved = await saveSession(view.sessionId);
				if (saved.errors.length > 0) {
					console.error('[Workspace] generated video persistence failed:', saved.errors);
					flashToast('Generated video was created but could not be saved', 'error');
				}
			}
			// Bug batch nov19 (item 1): auto-refresh the top-panel preview on
			// terminal. The store attach above updates the DATA, but before
			// this nothing re-attached the preview — the panel kept whatever
			// was attached before the run. Rules: only the selected session;
			// never clobber a composed session video (session-video
			// precedence); attach when the panel is empty or shows THIS
			// pipe's previous clip (same pipe media dir). Another pipe the
			// user is inspecting is left alone. Group runs reach this same
			// hook via pipe-terminal → reconcileTerminal.
			if (view.sessionId === selectedSessionId && !previewIsSessionVideo) {
				const pipeDir = view.outputPath.replace(/[\\/][^\\/]+[\\/][^\\/]+$/, '');
				const showingThisPipe = !!previewMediaPath && previewMediaPath.startsWith(pipeDir);
				if (!previewVideo || showingThisPipe) {
					const freshPipe = selectedSession?.pipes.find((p) => p.id === view.pipeId);
					if (freshPipe) openPreview(freshPipe);
				}
			}
			flashToast(APP_CONSTANTS.strings.generationComplete, 'success');
		} else if (view.status === 'cancelled') {
			flashToast(APP_CONSTANTS.strings.generationCancelled, 'info');
		} else {
			// Terminal task error (or missing error): surface the concrete
			// reason (task-level error, else the failing stage's message).
			const reason = generationFailureMessage(view) ?? APP_CONSTANTS.strings.generationFailed;
			console.error('[Workspace] generation task failed:', {
				taskId: view.taskId,
				status: view.status,
				reason,
				stages: stageErrorLines(view),
			});
			flashToast(reason, 'error');
		}
		// D10 notification-on-terminal: when the user minimized the modal to
		// keep working, the toast above is the only in-app signal — the pill
		// (top panel) flips to the terminal color so it's visible even without
		// watching the modal. If the modal is open the user already sees the
		// outcome (OK footer), so no extra noise.
		// A per-pipe terminal INSIDE a live group must NOT mark the pill: the
		// group moves on to the next pipe — only the GROUP terminal carries the
		// final outcome (the group handlers above set the marker; compose-
		// terminal can downgrade it on a compose failure). Single-task runs
		// (no active group) keep the per-task marker.
		if (progressMinimized && !activeGroupId) {
			pillTerminal = view.status === 'done' ? 'done' : 'error';
		}
		// Force-persist the just-mutated session (ref statuses + preview
		// paths + last-generation artifact) so it survives an immediate app
		// close; the 800 ms notifyUpdate debounce is not guaranteed to fire.
		void saveSession(view.sessionId);
		// Keep the modal open on terminal state: the user must click OK to
		// acknowledge the outcome (success / error / cancel). Auto-closing hid
		// the result before the user could read it, especially when a task
		// failed fast right after start.
	}

	async function cancelActiveTask() {
		if (!activeTask) return;
		try {
			await invoke('cancel_generation', { task_id: activeTask.taskId });
			// the poller's next tick sees the terminal cancelled state
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		}
	}

	/** "Reset generation" (long 503/429 saturation): stop the current task and
	 *  immediately resend the same run. The cancel resolves to the terminal
	 *  `cancelled` state via the existing watcher; once the slot is free the
	 *  re-fired `confirmGenerate` starts a fresh task with identical params
	 *  (models + seed captured at the last confirm). Guarded against a double
	 *  click racing the terminal event. */
	async function resetGeneration() {
		const cancelledId = activeTaskId;
		if (!cancelledId || !anyTaskActive || !lastGenerateParams) return;
		const params = lastGenerateParams;
		try {
			await invoke('cancel_generation', { task_id: cancelledId });
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
			return;
		}
		// Wait until the cancelled task reaches its terminal state so the
		// sequential engine slot is free for the re-send, then replay.
		const reSend = () => {
			if (cancelledId === activeTaskId || anyTaskActive) {
				// Terminal not seen yet (or a different task took over) — poll.
				setTimeout(reSend, 250);
				return;
			}
			const pipe = selectedSession?.pipes.find((p) => p.id === params.pipeId);
			if (!pipe) {
				flashToast('Reset: pipe no longer available', 'error');
				return;
			}
			void confirmGenerate(params.models, params.seed ?? undefined);
		};
		reSend();
	}

	function closeProgressModal() {
			const closedId = activeTaskId;
			stopGroupPoll();
			stopWatching();
			showProgressModal = false;
			progressMinimized = false;
			activeTask = null;
			activeLogEntry = null;
			groupTaskViews = {};
			groupPipeTaskIds = {};
			// No longer watching: drop the cached view too (a fresh task re-seeds it).
			lastTaskView = null;
			// The task ended + the user acknowledged it; the dedup record is no
			// longer needed (a regenerate starts a fresh task id).
			if (closedId) terminalHandled.delete(closedId);
		}

	/** "Close app" is NOT offered from the generation progress modal footer —
	 *  after "Cancel all" the task simply reaches terminal `cancelled` and the
	 *  user dismisses with OK. The app-close guard modal owns the quit path
	 *  (its own cancel-all + settle + window close).
	 */

	/** Minimize the modal (D10): hide the DOM, keep the watcher (poller +
	 *  event stream) running so the task keeps advancing and the terminal
	 *  side-effects still fire. The persistent pill re-opens the modal. */
	function minimizeProgressModal() {
		if (!anyTaskActive) return; // terminal: just close it instead
		showProgressModal = false;
		progressMinimized = true;
	}

	/** Re-open the modal from the pill (D10). */
	async function restoreProgressModal() {
		if (!activeTaskId && !activeTask) {
			// The modal was closed mid-group (OK/X drops the task watcher, and the
			// compact widget renders nothing while closed) — re-seed the task
			// views from the backend group so the modal is actionable again
			// instead of silently no-op'ing (the stuck "nothing I can click" UI).
			if (activeGroupId) {
				try {
					const g = await fetchGenerationGroup(activeGroupId);
					if (g.groupId !== activeGroupId) return; // a different group took over
					groupPipeTaskIds = Object.fromEntries(g.pipes.flatMap((p) => p.pipeId && p.taskId ? [[p.pipeId, p.taskId]] : []));
					let lastTaskId: string | null = null;
					for (const p of g.pipes) if (p.taskId) lastTaskId = p.taskId;
					if (lastTaskId) {
						activeTaskId = lastTaskId;
						activeTask = await fetchGenerationTask(lastTaskId).catch((e) => {
							swallow('fetchGenerationTask failed (reopen progress modal)', e);
							return null;
						});
					}
					// Closing the modal stopped the group poller — re-arm the
					// terminal-detection safety net, so a lost event watcher can't
					// leave `activeGroupId` set (and the Generate button no-op'ing)
					// forever.
					startGroupPoll();
				} catch (e) {
					// The group is gone (evicted/closed) — nothing to re-open.
					swallow('progress modal re-hydrate: group gone (evicted/closed)', e);
				}
			}
			if (!activeTaskId && !activeTask) return;
		}
		showProgressModal = true;
		progressMinimized = false;
		if (activeTaskId) void refreshActiveTask(); // re-sync now that the user is back
	}

	/** ToolsPanel last-gen thumb → top-panel preview (D9, served via Phase E media command). */
	function openPreview(pipe: PipeRow) {
		// Remember which pipe the user opened for THIS session, so a
		// session switch away + back restores the same preview.
		const sid = selectedSessionId;
		if (sid) { lastPreviewPipeBySession.set(sid, pipe.id); evictOldLastPreview(); setDashExtra(lastPreviewPipeBySession.size, Object.keys(userProjectsFiles).length); }
		// Clear the current preview first: a fresh blob URL is about to take
		// over, and a stale/failed shell (0:00 <video>) must not linger in
		// the top panel while the new one loads.
		// A per-pipe preview hands the top panel back to the pipe's OWN frame
		// space — detach the session video so totalFrames drops from the
		// spliced SUM to the pipe's max. The tool-panel mirror is kept in sync
		// from lastComposedSessionVideo (the record that a session video exists
		// for this session — the "Open in preview" button re-attaches it).
		detachSessionVideo();
		// Mirror the tool panel ONLY from this session's own composed video.
		// When the record belongs to a different session (a cross-session
		// leak from a previous attach) it must be cleared, not re-shown —
		// otherwise the tool panel would display the OTHER session's full
		// video while the user is inspecting a pipe clip here.
		if (lastComposedSessionVideo?.sessionId === selectedSessionId) {
			toolsSessionVideo = { url: lastComposedSessionVideo.url, label: lastComposedSessionVideo.label };
		} else {
			toolsSessionVideo = null;
		}
		previewVideo = null;
		previewIsSessionVideo = false;
		previewMediaPath = null;
		// Preview variant: top-panel <video> uses the small `.proxy.mp4`
		// sibling (≈218KB) so the decode buffer stays small on switch.
		toMediaUrl(pipe.lastGeneration?.videoPath ?? null, { variant: 'preview' })
			.then((url) => {
				if (url) {
					previewVideo = { url, label: pipe.name };
					previewMediaPath = pipe.lastGeneration?.videoPath ?? null;
				}
			})
			.catch((e) => {
				// Media read failed (path moved / not under a media root): keep
				// the top panel on its empty state instead of a dead <video>,
				// and surface why so the user knows it's not a silent no-op.
				console.error('[Workspace] openPreview:', e);
				flashToast('Could not load the generated video preview', 'error');
			});
	}

	function handleFpsChange(fps: number) {
		if (!selectedSession) return;
		// Canonical path: mutate the store session, then notifyUpdate() drives
		// the UI re-sync + debounced saveSession() → SQLite. Never mutate
		// selectedSession directly — that diverges from the store and lets a
		// later composer mutation overwrite the setting with a stale value.
		updateFPS(selectedSession.id, fps);
	}

	// T5.4.1a.1: the CANONICAL CUT timebase (an exact rational pair, the
	// 29.97 / 23.976 options). The store setter is the sole authority for a
	// fractional rate and derives the legacy integer `fps` back (floor).
	function handleFpsRationalChange(num: number, den: number) {
		if (!selectedSession) return;
		updateFpsRational(selectedSession.id, num, den);
	}

	function handleResolutionChange(res: string) {
		if (!selectedSession) return;
		updateResolution(selectedSession.id, res);
	}

	function handleOrientationChange(orientation: string) {
		if (!selectedSession) return;
		// Orientation is a FILTER over the model's supported video sizes, so
		// changing it may exclude the explicitly-picked ratio. Reset the
		// explicit override to "default" (orientation-derived) when one is set.
		if (selectedSession.videoRatio != null) updateVideoRatio(selectedSession.id, null);
		// Size (resolution) is an INDEPENDENT session-level setting — the user
		// owns the size selector; changing orientation never rewrites it.
		updateOrientation(selectedSession.id, orientation);
	}

	function handleCropModeChange(cropMode: string) {
		if (!selectedSession) return;
		updateCropMode(selectedSession.id, cropMode);
	}

	function handleVideoRatioChange(ratio: string | null) {
		if (!selectedSession) return;
		updateVideoRatio(selectedSession.id, ratio);
	}

	function handleToolSelect(id: string) {
		activeTool = id;
	}

	function getHomeDir(): string {
		return typeof window !== 'undefined' 
			? (window as any).navigator?.userContext?.homeDirectory || 'C:\\Users\\user'
			: 'C:\\Users\\user';
	}

	/** Filesystem-safe directory layer for a profile name (spaces are fine,
	 *  Windows-reserved chars are not). Used for the media-container layer:
	 *  <home>\VisionMachine\<profile>\Projects. */
	function sanitizeDirName(name: string): string {
		const s = (name || '').replace(/[\\/:*?"<>|]+/g, '_').trim();
		return s || 'default';
	}

	onMount(async () => {
		// Wait for Tauri to be ready before loading projects
		await new Promise(resolve => setTimeout(resolve, 100));
		await loadProjects();
		// Settings follow the active profile (Tauri) or the username
		// (browser dev fallback); a failed load falls back to defaults.
		void loadSettings(userProfileId || userName);
		// On-demand re-sync: if the window regains focus while a task is live,
		// the event stream may have been throttled / the webview backgrounded —
		// pull the authoritative view so the modal catches up.
		window.addEventListener('focus', onWindowFocus);
		window.addEventListener('blur', onWindowBlur);
		// Keyboard map (S8) on window, not on .workspace-body: after a modal
		// closes, focus falls back to <body>, which is an ANCESTOR of
		// .workspace-body — keydowns from body never bubble through the div,
		// so every shortcut was dead until the next click inside it. The
		// handler's own typing guard keeps text fields safe anywhere.
		window.addEventListener('keydown', handleKeyDown);
		// Close-app guard (D10): the backend blocks a window close while a
		// generation task is live and tells us via `close-blocked`. Show the
		// confirm dialog so the user can cancel the task(s) and close for real.
		if (isTauri()) {
			void listen('close-blocked', (e) => {
				// A cancel-all is already in flight: the close re-issue is coming
				// as soon as the backend confirms 0 active tasks — don't re-open
				// the guard dialog on a close attempt that lands mid-cancel.
				if (closeCancelling) return;
				closeBlockedCount = (e.payload as number) ?? 0;
				closeBlocked = true;
			}).then((un) => closeBlockedUnlisten = un);
			// Close flush (S4): with no generation active the backend lets
			// the window close instantly, inside the 800 ms debounce window.
			// Hold the FIRST close request, flush pending saves, then
			// re-issue close(). The latch (`closeFlushed`) makes every later
			// CloseRequested fall through untouched to the BACKEND
			// generation guard — the close-blocked confirm flow is
			// unchanged, and this handler never destroys the window.
			void getCurrentWindow().onCloseRequested(async (e) => {
				if (closeFlushed) return;
				e.preventDefault();
				await flushPendingSaves();
				closeFlushed = true;
				void getCurrentWindow().close();
			}).then((un) => (closeFlushUnlisten = un));
		}
	});

	onDestroy(() => {
		stopShuttle();
		window.removeEventListener('focus', onWindowFocus);
		window.removeEventListener('blur', onWindowBlur);
		window.removeEventListener('keydown', handleKeyDown);
		closeBlockedUnlisten?.();
		closeFlushUnlisten?.();
			groupUnlisten?.();
			groupUnlisten = null;
			activeGroupId = null;
			groupTaskId = null;
			stopGroupPoll();
			stopWatching();
		// Remove BOTH settings listeners (the store is multi-listener — each
		// removal must pass the exact registered reference).
		unregisterSettingsChange(onSettingsChangeSync);
		if (syncFfmpegReprobe) unregisterSettingsChange(syncFfmpegReprobe);
	});
</script>

<div class={`workspace ${layoutMode}`}>
	<Frame
		{userName}
		{selectedTheme}
		{layoutMode}
		{showWelcome}
		video={previewVideo}
		fps={selectedSession?.fps ?? null}
		totalFrames={totalFrames}
		carouselFrame={selectedFrame ?? 0}
		videoAspect={videoAspect}
		sideStops={sideStops}
		onchipclick={openChipTag}
			ontogglebins={() => (binsOpen = !binsOpen)}
			binslabel={selectedProject?.name ?? null}
		isSessionVideo={previewIsSessionVideo}
		oncarouselSelect={(f: number) => (selectedFrame = f)}
		onframeSelect={(f: number) => (selectedFrame = f)}
		showRuler={showGlobalRuler}
		ruler={selectedSession ? { ticks: previewTicks, total: totalFrames, frame: selectedFrame ?? 0 } : null}
		onplayoutside={handlePlayOutside}
		onlogout={handleLogout}
		onthemeChange={handleThemeChange}
		onlayoutChange={handleLayoutChange}
		providers={settings.providers}
		providerStatus={providerStatus}
		saveState={saveChipState}
		providerLoading={providerLoading}
		onopenprovidersettings={() => {
			settingsTab = 'providers';
			showSettings = true;
		}}
	/>

	{#if chipTagEdit && selectedSessionId}
		<TagPromptModal
			sessionId={selectedSessionId}
			pipeId={chipTagEdit.pipeId}
			segmentId={chipTagEdit.segmentId}
			tagId={chipTagEdit.tagId}
			tagType={chipTagEdit.tagType}
			prompt={chipTagEdit.prompt}
			refs={pipes.find((p) => p.id === chipTagEdit?.pipeId)?.subjectReferences ?? []}
			bind:open={chipTagOpen}
			onConfirm={() => {
				chipTagEdit = null;
			}}
		/>
	{/if}

	{#if selectedSession && selectedProject}
	<div class="preview-area" class:narrow={isNarrow}>
		<div class="preview-meta">
			<span class="frame-indicator">Frame: <strong>{selectedFrame ?? 0}</strong> / {totalFrames}</span>
			<span class="hist-group">
				<button class="hist-btn" disabled={!histState.canUndo} onclick={() => selectedSessionId && undo(selectedSessionId)} title="Undo (Ctrl+Z)" aria-label="Undo"><ChromeIcon id="undo" size={13} /></button>
				<button class="hist-btn" disabled={!histState.canRedo} onclick={() => selectedSessionId && redo(selectedSessionId)} title="Redo (Ctrl+Y)" aria-label="Redo"><ChromeIcon id="redo" size={13} /></button>
			</span>
			{#if composerTab === 'pipes'}
				<span class="pipe-count">{pipes.length} pipe{(pipes.length !== 1 ? 's' : '')}</span>
			{:else if composerTab === 'extract'}
				<span class="pipe-count tab-badge">
					{tabMeta.extractSections} section{(tabMeta.extractSections !== 1 ? 's' : '')}
				</span>
			{:else if composerTab === 'scoreboard'}
				<span class="pipe-count tab-badge {tabMeta.stale ? 'tab-badge-stale' : ''}">
					{tabMeta.stale ? 'stale' : 'in sync'}
				</span>
			{:else}
				<!-- Director badge is the run dot on the tab itself (gap B). -->
			{/if}
			<!-- Harness tabs (v0.7.11): stay on the meta strip, but positioned
			     against the composer's borders — Pipes anchored at the composer's
			     left border (the project column's edge), Director/Extract at its
			     right border. Absolute inside the strip so the frame badges keep
			     their flow. Phase 4: Scoreboard is stub-only; hidden in production
			     builds, kept in dev for A/B/critic tooling. -->
			<div class="harness-tabs" role="tablist" aria-label="Composer">
				{#each (import.meta.env.DEV
					? [
							{ id: 'pipes', label: 'Pipes' },
							{ id: 'director', label: 'Director' },
							{ id: 'cut', label: 'Cut' },
							{ id: 'extract', label: 'Extract' },
							{ id: 'scoreboard', label: 'Scoreboard' },
						]
					: [
							{ id: 'pipes', label: 'Pipes' },
							{ id: 'director', label: 'Director' },
							{ id: 'cut', label: 'Cut' },
							{ id: 'extract', label: 'Extract' },
						]) as tab}
					<button
						class="harness-tab {composerTab === tab.id ? 'is-active' : ''}"
						role="tab"
						aria-selected={composerTab === tab.id}
						onclick={() => {
							composerTab = tab.id as DirectorTab;
							rememberTab(selectedSessionId ?? '', composerTab);
						}}
					>
						<span class="tab-ic" aria-hidden="true"><ChromeIcon id={harnessIconId(tab.id)} size={13} /></span><span class="tab-lbl">{tab.label}</span>
						<!-- Gap B (design §1 guard): in-flight run stays visible
						     even when the user sits on another tab of the session. -->
						{#if tab.id === 'director' && directorRunning}
							<span class="tab-run-dot" aria-label="run in progress"></span>
						{/if}
					</button>
				{/each}
			</div>
		</div>
	</div>
	{/if}

	<div class="workspace-body" class:narrow={isNarrow} class:single-mode={layoutMode === 'single'} style="--left-w:{panelLayout.leftPanelW}px; --tools-w:{panelLayout.rightPanelW}px" role="main">
		<!-- S13: the inspector lives in ONE snippet, rendered either in the
		     right sheet (landscape/portrait) or inline under the composer
		     (single layout) — previously it unmounted entirely in single. -->
		{#snippet toolsPanel()}
			<ToolsPanel
				session={selectedSession}
				project={selectedProject}
				{activeTool}
				{focus}
				unsynced={selectedSession ? (composerStore.unsynced.has(selectedSession.id) ?? false) : false}
				onselect={handleToolSelect}
				ongenerate={handleGenerate}
				ongeneratepipe={openGenerateModal}
				onopenpreview={openPreview}
				onopensessionpreview={openSessionPreview}
				oncomposesession={composeSessionVideo}
				ffmpegAvailable={ffmpegCapability ? ffmpegCapability.source !== 'none' : false}
				composing={composing}
				compositionLabel={compositionLabel(compositionProgress)}
				pipegenerating={anyTaskActive}
				groupActive={groupActive}
				onfpschange={handleFpsChange}
				onresolutionchange={handleResolutionChange}
				onorientationchange={handleOrientationChange}
				oncropmodechange={handleCropModeChange}
				oncropoverridechange={(pipeId: string, mode: CropMode | null) => {
					if (selectedSession) void setPipeCropOverride(selectedSession.id, pipeId, mode);
				}}
				onvideoratiochange={handleVideoRatioChange}
				sessionVideo={toolsSessionVideo}
				sessionVideoStale={sessionVideoStale}
				onfocuschange={(f: ComposerFocus) => (focus = f)}
				generationError={generationError}
				onshowerror={() => (showErrorModal = true)}
			/>
		{/snippet}
		{#if binsOpen}
			<button class="bins-backdrop" aria-label="Close projects" onclick={() => (binsOpen = false)}></button>
		{/if}
		{#if panelLayout.leftCollapsed && !isNarrow}
			<div class="panel-rail left">
				<button type="button" class="rail-btn" onclick={toggleLeftCollapsed} aria-expanded={false} aria-label="Show projects panel" title="Show projects panel">»</button>
			</div>
		{:else}
		<div class="left-column" class:bins-open={binsOpen}>
			{#if layoutMode !== 'single'}
				<ProjectsPanel
					{projects}
					{selectedProjectId}
					{selectedSessionId}
					onselectproject={handleProjectSelect}
					onselectsession={(id: string) => { binsOpen = false; void handleSessionSelect(id); }}
					oncreateproject={handleCreateProject}
					ondeleteproject={handleDeleteProject}
					oncreatesession={handleCreateSession}
					onrenamesession={handleRenameSession}
					ondeletesession={handleDeleteSession}
					onopenprojectfolder={handleOpenProjectFolder}
					onexportproject={isTauri() ? handleExportProject : undefined}
					exportBusyId={exportingProjectId}
					onimportproject={isTauri() ? handleImportProject : undefined}
					importBusy={importingProject}
					onopensessionfolder={handleOpenSessionFolder}
					oncopysession={handleCopySession}
					{trashedItems}
					onrestoreproject={restoreTrashProject}
					onrestoresession={restoreTrashSession}
					onpurgeproject={handlePurgeProject}
					onpurgesession={handlePurgeSession}
					onboardingSteps={onboardingVisible ? onboardingSteps : undefined}
				pinnedProjectIds={pinnedProjectIds}
				pinnedSessionIds={pinnedSessionIds}
				ontogglepin={togglePin}
					createProjectSignal={createProjectSignal}
					onstepaction={handleOnboardingStep}
					ondismissonboarding={dismissOnboarding}
				/>
			{/if}

			<ProfilePanel
				{userName}
				{projects}
				onopensettings={() => {
					settingsTab = 'defaults';
					showSettings = true;
				}}
				onlogout={handleLogout}
			/>
		</div>
		<div class="panel-grip left" role="separator" aria-label="Resize projects panel" title="Drag to resize panels" onpointerdown={(e) => startPanelDrag('left', e)}>
			<button type="button" class="grip-tab" aria-expanded="true" aria-label="Collapse projects panel" title="Collapse panel" onclick={(e) => { e.stopPropagation(); toggleLeftCollapsed(); }}>‹</button>
		</div>
		{/if}

		<div class="composer-area">
			<!-- PHASE 2 (session-scoped isolation): key the composer/director
			     subtree on the session so switching sessions DESTROYS and
			     RECREATES it. Every session-scoped $state (DirectorPanel
			     entry/doc/flows/lastSession, ComposerPanel local ref
			     state, per-pipe UI) re-initializes instead of surviving
			     the switch and leaking into the new session. The
			     persistent generation/preview machinery — the top
			     <Frame> panel, groupTaskViews/activeTask, the progress
			     modal, restoreSessionGenerationGroup — lives OUTSIDE
			     this boundary, so a live generation run survives a
			     session switch and the "I switch away mid-run" case
			     keeps working. -->
		<!-- LAYER-2: SessionView is permanently mounted. The {#key} destroy+create
		     cycle was the root of the Blink main-renderer ratchet (#18623 —
		     detached DOM subtrees retained after every destroy). Removing the
		     key means Svelte never destroys the subtree; instead the
		     session-change flows down as a prop change and ComposerPanel /
		     DirectorPanel do an in-place reset ($effect on session?.id).
		     The generation/preview machinery below this line stays outside
		     this boundary so a live run survives a switch. -->
		<SessionView
				session={selectedSession}
				project={selectedProject}
				epoch={sessionEpoch}
				composerTab={composerTab}
				directorRunning={directorRunning}
				{tabMeta}
				{totalFrames}
				{selectedFrame}
				playheadPipeIdx={playheadPipeIdx}
				bind:activePipeIdx
				bind:focus
				onframechange={(f: number) => (selectedFrame = f)}
				{localFrameForPipe}
				{pipeStartForPipe}
				{brokenRefs}
				{workingRefs}
				onRefSaved={recheckRef}
				videoModel={videoModelSpec}
				onmediamodechange={(pipeId: string, mode: MediaMode) => {
					if (selectedSession) void setMediaMode(selectedSession.id, pipeId, mode);
				}}
				onRunningChange={(b: boolean) => (directorRunning = b)}
				onMetaChange={(meta: { extractSections: number; stale: boolean }) => (tabMeta = meta)}
				onApplied={(id: string) => touchSession(id)}
				onCompose={composeSessionVideo}
				onComposeCut={composeFinalCut}
				onemptyprimary={handleEmptyPrimary}
				emptyPrimaryLabel={emptyPrimaryLabel}
				ontrsample={handleTrySample}
				sampleBusy={sampleRunning}
			/>
			<!-- S13: single layout keeps the inspector reachable inline
			     under the composer (previously ToolsPanel unmounted). -->
			{#if layoutMode === 'single'}
				<div class="tools-inline">
					<div class="tools-inline-head">Inspector</div>
					{@render toolsPanel()}
				</div>
			{/if}
		</div>

		{#if layoutMode !== 'single'}
			{#if panelLayout.rightCollapsed && !isNarrow}
				<div class="panel-rail right">
					<button type="button" class="rail-btn" onclick={toggleRightCollapsed} aria-expanded={false} aria-label="Show tools panel" title="Show tools panel">«</button>
				</div>
			{:else}
			<div class="tools-sheet" class:tools-open={toolsOpen}>
				<button type="button" class="tools-handle" onclick={() => (toolsOpen = !toolsOpen)} aria-expanded={toolsOpen} title="Tools panel">
					<span>Tools</span><span aria-hidden="true">{toolsOpen ? '▾' : '▴'}</span>
				</button>
			{@render toolsPanel()}
			<div class="panel-grip right" role="separator" aria-label="Resize tools panel" title="Drag to resize panels" onpointerdown={(e) => startPanelDrag('right', e)}>
				<button type="button" class="grip-tab" aria-expanded="true" aria-label="Collapse tools panel" title="Collapse panel" onclick={(e) => { e.stopPropagation(); toggleRightCollapsed(); }}>›</button>
			</div>
			</div>
			{/if}
		{/if}

			<!-- ── Generation flow modals (pipe-level, D1–D9) ── -->
			{#if composeSelectOpen && selectedSession}
				<ComposeSelectModal
					bind:open={composeSelectOpen}
					session={selectedSession}
					pipes={selectedSession.pipes}
					onConfirm={runComposeSelected}
				/>
			{/if}
			{#if showSessionGenerateModal && selectedSession}
				<SessionGenerateModal
					bind:open={showSessionGenerateModal}
					session={selectedSession}
					pipes={selectedSession.pipes}
					onConfirm={confirmSessionGenerate}
					onFpsChange={handleFpsChange}
					onFpsRationalChange={handleFpsRationalChange}
					onResolutionChange={handleResolutionChange}
					onOrientationChange={handleOrientationChange}
					/>
			{/if}
			{#if showGenerateModal && generatePipe && selectedSession}
				<GenerateModal
					pipe={generatePipe}
					session={selectedSession}
					bind:open={showGenerateModal}
					onConfirm={confirmGenerate}
				/>
			{/if}
			{#if groupProgressVisible && selectedSession}
				<CompactPipesProgress
					bind:open={showProgressModal}
					pipes={selectedSession.pipes}
					stale={groupStale}
					currentTaskId={activeTaskId}
					taskViews={Object.fromEntries(selectedSession.pipes.map((p) => [p.id, groupTaskViews[p.id] ?? null]).filter((entry): entry is [string, GenerationTaskView] => !!entry[1]))}
					taskIds={groupPipeTaskIds}
					busy={anyTaskActive}
					composeState={groupComposeState}
					composeError={groupComposeError}
					sessionVideoPath={groupSessionVideoPath}
					groupProgress={groupProgress}
					composePhase={groupComposePhase}
					onFetch={fetchGenerationTask}
					onLoaded={(view: GenerationTaskView) => { groupTaskViews[view.pipeId] = view; }}
					onCancel={cancelSessionGenerationGroup}
					onClose={closeProgressModal}
					onMinimize={minimizeProgressModal}
				/>
			{:else}
			<GenerationProgressModal
				task={activeTask}
				busy={anyTaskActive}
				bind:open={showProgressModal}
				onCancel={groupActive ? cancelSessionGenerationGroup : cancelActiveTask}
				onClose={closeProgressModal}
				onMinimize={minimizeProgressModal}
				onRefresh={refreshActiveTask}
				logEntry={activeLogEntry}
				onReset={resetGeneration}
				onRetryDownload={retryVideoDownloads}
			/>
			{/if}

			<!-- D10 persistent pill: visible when the progress modal is minimized
			 (or the task just went terminal while it was), so the user can
			 return to the full modal with one click instead of hunting for it.
			 Terminal color (done = green, error = red) signals the outcome
			 without needing to re-open the modal. Also a last-resort fallback:
			 whenever a task is live but no progress modal is open (e.g. the
			 group modal never rendered), the pill keeps the run visible. -->
			{#if (activeTask || groupActive) && !showProgressModal && (progressMinimized || pillTerminal !== null || anyTaskActive)}
				<button
					class="gen-pill"
					class:gen-pill-done={pillTerminal === 'done' && !pillIsError}
					class:gen-pill-error={pillIsError}
					onclick={restoreProgressModal}
					title="Generation task — click to open the progress modal"
				>
					<span class="gen-pill-dot" aria-hidden="true"></span>
					{#if pillIsError}
						<span class="gen-pill-text">Generation failed</span>
					{:else if pillTerminal === 'done'}
						<span class="gen-pill-text">Generation complete</span>
					{:else if activeTask && anyTaskActive}
						<!-- Compact, status-driven: the pill shows the live
					     request status (newest in-flight stage event —
					     "queue full — retry in 30 s", "rendering 42%"…),
					     not a raw task id (noise; the details live in
					     the progress modal). "Running…" until the engine
					     reports. Fixed-width box: the pill never resizes
					     while a task is live (the jump was the flicker). -->
						<span
							class="gen-pill-live"
							class:gen-pill-live-idle={!pillLiveLine}
							title={pillPct !== null ? `${pillPct}% overall — ${pillLiveLine ?? 'running'} · click to open the progress modal` : (pillLiveLine ? `${pillLiveLine} — click to open the progress modal` : 'Latest engine state — click to open the progress modal')}
						>{pillPct !== null ? `${pillPct}% · ` : ''}{pillLiveLine ?? 'Running…'}</span>
					{:else if groupActive}
						<!-- Group liveness between pipe tasks: the SAME
						     fixed-width running box (neutral), so the pill
						     never shrinks mid session generation. -->
						<span class="gen-pill-live gen-pill-live-idle">Session running</span>
					{:else if activeTask}
						<span class="gen-pill-text">Generation finished</span>
					{/if}
				</button>
			{/if}

			<!-- D10 close-app guard: the backend blocked a window close while a
			     task was live. "Close anyway" cancels the task(s) then re-issues
			     the close; "Keep working" dismisses. -->
			{#if closeBlocked || closeCancelling}
				<div class="modal-overlay" role="presentation">
					<div class="modal close-guard-modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') keepWorking(); }} role="dialog" aria-modal="true" tabindex="-1">
						<div class="modal-header">
							<h3>{closeCancelling ? 'Cancelling generation…' : `Running generation task${closeBlockedCount > 1 ? 's' : ''}`}</h3>
						</div>
						<div class="modal-body">
							{#if closeCancelling}
								<p>
									Cancelling {closeBlockedCount} generation task{closeBlockedCount > 1 ? 's' : ''}.
									The app will close as soon as the running stage finishes
									its current step — this can take up to a minute if the
									provider is mid-backoff.
								</p>
							{:else}
							<p>
									You have {closeBlockedCount} generation task{closeBlockedCount > 1 ? 's are' : ' is'} still running.
									Closing the app now will cancel them — the provider jobs will be
									aborted and any in-progress stage will be lost.
								</p>
							{/if}
						</div>
						<div class="modal-footer">
							{#if closeCancelling}
								<button class="btn-cancel" disabled>Waiting…</button>
							{:else}
								<button class="btn-cancel" onclick={keepWorking}>Keep working</button>
								<button class="btn-confirm" onclick={closeAnyway}>Cancel task &amp; close</button>
							{/if}
						</div>
					</div>
				</div>
			{/if}

			<SettingsModal bind:open={showSettings} initialTab={settingsTab} />

		<ConfirmDeleteModal
			item={pendingConfirmItem}
			sessionCount={pendingConfirm?.sessionCount ?? null}
			permanent={pendingConfirm?.mode === 'purge'}
			requireTypedName={pendingConfirm?.kind === 'project'}
			busy={confirmBusy}
			onConfirm={() => void confirmPendingDelete()}
			onCancel={() => {
				if (!confirmBusy) pendingConfirm = null;
			}}
		/>

		<ErrorModal
			open={showErrorModal}
			title="Generation Error"
			message={generationError ?? ''}
			hint={generationErrorHint ?? undefined}
			bundle={generationErrorBundle ?? undefined}
			onclose={() => (showErrorModal = false)}
		/>
	</div>
</div>

<style>
	.workspace {
		display: flex;
		flex-direction: column;
		height: 100vh;
		width: 100%;
		overflow: hidden;
		background: var(--bg-primary);
	}

	/* ── Session meta row (the global frame ruler now overlays the
	   top-panel Frame strip instead of a full-width canvas here) ── */
	.preview-area {
		height: 24px;
		background: var(--bg-secondary, #14141f);
		border-bottom: 1px solid var(--border, #2a2a3a);
		display: flex;
		flex-direction: column;
		flex-shrink: 0;
	}

	.preview-meta {
		height: 24px;
		background: var(--bg-primary, #0a0a0f);
		display: flex;
		align-items: center;
		padding: 0 12px;
		gap: 16px;
		position: relative;
	}

	/* ── Harness tabs (v0.7.11): on the meta strip, positioned against the
	   composer's borders ──
	   The row is absolute inside the strip so the frame badges keep their
	   flow: Pipes anchors at the composer's left border (the 240px project
	   column's edge), Director/Extract at its right border (the tools panel's
	   edge in landscape). Small 1px border, rounded top corners; the active
	   tab keeps the accent underline pointing down at the composer body. */
	.harness-tabs {
		position: absolute;
		left: 240px;
		right: 0;
		bottom: 0;
		height: 24px;
		display: flex;
		align-items: flex-end;
	}

	/* Landscape: the composer's right border sits at the tools panel's edge
	   (264px panel, border-box — its 1px border is inside the width). */
	:global(.workspace.landscape) .harness-tabs {
		right: 264px;
	}

	/* Single: no project column — the badges own the left of the strip, so
	   the tab group falls back to right-aligned flow instead of overlapping
	   them at x=0. */
	:global(.workspace.single) .harness-tabs {
		position: static;
		margin-left: auto;
	}

	.harness-tab {
		font: inherit;
		font-size: 12px;
		font-weight: 400;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border-light, #3a3a4a);
		border-radius: 6px 6px 0 0;
		padding: 0 14px;
		height: 22px;
		margin-bottom: -1px;
		cursor: pointer;
		transition: color var(--transition-sin, 0.3s),
			background var(--transition-sin, 0.3s);
	}

	.harness-tab + .harness-tab {
		margin-left: 4px;
	}
	/* The gap between Pipes and the right-aligned group. */
	.harness-tab:nth-child(2) {
		margin-left: auto;
	}

	.harness-tab:hover {
		color: var(--text-primary);
		background: var(--bg-elevated);
	}

	/* Undo/redo (S2): quiet icon buttons after the frame indicator — the
	   auto-margin pipe-count and absolute harness tabs keep their spots. */
	.hist-group {
		display: inline-flex;
		align-items: center;
		gap: 4px;
	}

	.hist-btn {
		font: inherit;
		display: inline-flex;
		align-items: center;
		justify-content: center;
		height: 20px;
		width: 24px;
		padding: 0;
		color: var(--text-secondary);
		background: var(--bg-tertiary);
		border: 1px solid var(--border-light, #3a3a4a);
		border-radius: 5px;
		cursor: pointer;
		transition: color var(--transition-fast, 0.15s),
			background var(--transition-fast, 0.15s);
	}

	.hist-btn:hover:not(:disabled) {
		color: var(--text-primary);
		background: var(--bg-elevated);
	}

	.hist-btn:disabled {
		opacity: 0.45;
		cursor: default;
	}

	.hist-btn:focus-visible {
		outline: none;
		border-color: var(--border-light);
		box-shadow: 0 0 0 1px var(--border-light);
	}

	/* Active = merged into the panel below (final-presets C1): fill and bottom
	   border match the composer panel background, so the tab reads as an inner
	   part of that panel — no accent line. Inactive = raised (lighter fill). */
	.harness-tab.is-active {
		color: var(--text-primary);
		font-weight: 600;
		background: var(--bg-primary);
		border-color: var(--border, #2a2a3a);
		border-bottom: 1px solid var(--bg-primary);
		height: 23px;
	}

	/* Mobile (≤900px, Frame breakpoint): tabs shrink to icons. */
	.tab-ic {
		display: none;
	}

	/* Narrow shell (≤900px viewport OR portrait/single layout — JS class):
	   tabs shrink to icons beside the Frame badge. */
	.preview-area.narrow .harness-tabs {
		left: 118px;
		right: 8px;
	}
	:global(.workspace.landscape) .preview-area.narrow .harness-tabs {
		right: 8px;
	}
	:global(.workspace.single) .preview-area.narrow .harness-tabs {
		position: absolute;
		margin-left: 0;
	}
	.preview-area.narrow .harness-tab {
		padding: 0 10px;
	}
	.preview-area.narrow .tab-lbl {
		display: none;
	}
	.preview-area.narrow .tab-ic {
		display: inline;
		font-size: 13px;
		line-height: 1;
	}

	/* In-flight run indicator on the Director tab (design §1 badge guard). */
	.tab-run-dot {
		display: inline-block;
		width: 5px;
		height: 5px;
		margin-left: 5px;
		border-radius: 50%;
		background: var(--accent-color);
		animation: tab-run-pulse 1.6s ease-in-out infinite;
		vertical-align: middle;
	}

	@keyframes tab-run-pulse {
		0%, 100% { opacity: 0.35; }
		50% { opacity: 1; }
	}

	/* ── D10 generation pill (minimized progress modal) ── */
	.gen-pill {
		position: fixed;
		right: 16px;
		bottom: 16px;
		z-index: 9999;
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 8px 14px;
		border-radius: 999px;
		border: 1px solid var(--border-color, #3f3f46);
		background: var(--bg-secondary, #1f1f2e);
		color: var(--text-primary, #fff);
		font-size: 12px;
		font-family: 'JetBrains Mono', monospace;
		cursor: pointer;
		box-shadow: 0 4px 16px rgba(0, 0, 0, 0.4);
		transition: border-color 0.2s, background 0.2s;
	}
	.gen-pill:hover {
		border-color: var(--accent-color, #ff3e00);
	}
	.gen-pill-dot {
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--accent-color, #ff3e00);
		animation: gen-pill-pulse 3s ease-in-out infinite;
	}
	.gen-pill-done .gen-pill-dot {
		background: #22c55e;
		animation: none;
	}
	.gen-pill-error .gen-pill-dot {
		background: #ef4444;
		animation: none;
	}
	.gen-pill-text {
		color: var(--text-muted, #a1a1aa);
	}
	.gen-pill-live {
		font-size: 11px;
		color: var(--warning-color, var(--text-muted, #71717a));
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		/* Fixed-width box shared by every RUNNING state — "Running…", progress
		   lines, 503/429 backoff lines, and "Session running" (group branch).
		   The capsule must never resize mid-task: the edge jumping between a
		   short line ("rendering 42%") and a long one ("queue full — retry
		   in 15 s") was the perceived flicker. 28ch = the width of
		   "rate-limited — retry in 15 s"; rarer longer lines ellipsize
		   (full text in the hover title + the progress modal). Terminal
		   states stay content-sized — a one-off settle, not a loop. */
		min-width: 28ch;
		max-width: 28ch;
	}
	/* The "Running…" placeholder (no engine event yet) reads neutral; a
	   real engine status keeps the warning tint. */
	.gen-pill-live-idle {
		color: var(--text-muted, #a1a1aa);
	}
	/* Slow, subtle breathing: the pill sits in the corner while the user
	   works — a fast blink reads like a fault indicator. 3s with a narrow
	   0.7↔1 range keeps "alive" without "blinking". */
	@keyframes gen-pill-pulse {
		0%, 100% { opacity: 0.7; }
		50% { opacity: 1; }
	}

	.frame-indicator {
		font-size: 11px;
		color: var(--text-secondary, #a0a0b0);
	}

	.frame-indicator strong {
		color: var(--accent, #59B5FF);
		font-weight: 600;
	}

	.pipe-count {
		font-size: 10px;
		color: var(--text-muted, #6b6b80);
		margin-left: auto;
	}

	/* Design §1 "badge ownership": a non-Pipes tab's own quiet badge reuses
	   the pipe-count slot (mono, 10px, --text-muted; stale = warning). */
	.tab-badge {
		font-family: var(--font-mono);
	}
	.tab-badge-stale {
		color: var(--warning-color);
	}

	.workspace-body {
		display: flex;
		flex: 1;
		overflow: hidden;
		min-height: 0; /* let the body shrink inside the 100vh column */
		/* Areas chrome (final-presets R3): flush columns become inset cards
		   on the primary canvas; components/logic unchanged (decoupling). */
		gap: 8px;
		padding: 8px;
		background: var(--bg-primary);
	}

	.left-column {
		/* S13: drag-resizable via the grip (width state -> --left-w). */
		width: var(--left-w, 240px);
		min-width: 180px;
		max-width: 400px;
		display: flex;
		flex-direction: column;
		min-height: 0; /* needed so the ProjectsPanel child can shrink/scroll
		                 instead of pushing the ProfilePanel out of the viewport */
		background: var(--bg-secondary, #14141f);
		border: 1px solid var(--panel-left-border, var(--border, #2a2a3a));
		border-radius: 8px;
		overflow: hidden;
		box-shadow: var(--shadow-panel-left, none);
	}

	.composer-area {
		flex: 1;
		position: relative;
		overflow-y: auto;
		overflow-x: hidden;
		background: var(--bg-secondary);
		border: 1px solid var(--panel-center-border, var(--border, #2a2a3a));
		border-radius: 8px;
	}

	.composer-empty {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		height: 100%;
		color: var(--text-muted, #6b6b80);
		gap: 16px;
	}

	/* The harness panel stays mounted (state survives Pipes → back); when
	   Pipes is active it is display:none. `contents` when visible keeps the
	   wrapper layout-transparent so .director-root sizes exactly as before. */
	.harness-mount {
		display: contents;
	}
	.harness-hidden {
		display: none;
	}


	.empty-icon {
		font-size: 64px;
		opacity: 0.4;
	}

	.empty-icon p {
		font-size: 13px;
		color: var(--text-secondary, #a0a0b0);
		max-width: 280px;
		text-align: center;
		line-height: 1.5;
	}
	/* Areas chrome (final-presets R3/R5): child panel roots take the same
	   card treatment; composer canvas goes transparent onto the card. */
	.composer-area :global(.composer-panel) {
		background: transparent !important;
	}
	.workspace-body :global(.tools-panel) {
		border: 1px solid var(--border) !important;
		border-radius: 8px;
		background: var(--bg-secondary);
	}

	/* Tools bottom sheet (rev2): desktop = display:contents (panel keeps
	   its flex-row slot, handle hidden); narrow/portrait = fixed sheet
	   sliding from the bottom edge, 37px handle peek when closed. */
	.tools-sheet { display: contents; }
	.tools-handle { display: none; }

	/* S13: panel resize grips + collapse rails. Grips are 8px flex items
	   straddling the column edge (negative margins overlap both sides);
	   the tab button rides the grip and toggles collapse. Hidden in
	   narrow (bottom-sheet / bins drawer own those edges) and single. */
	.panel-grip {
		flex: none;
		width: 8px;
		margin: 0 -4px;
		position: relative;
		z-index: 6;
		cursor: col-resize;
		touch-action: none;
	}
	.panel-grip:hover {
		background: color-mix(in srgb, var(--accent) 22%, transparent);
	}
	.grip-tab,
	.rail-btn {
		width: 14px;
		height: 34px;
		border: 1px solid var(--border);
		border-radius: 4px;
		background: var(--bg-tertiary);
		color: var(--text-secondary);
		font-size: 11px;
		line-height: 1;
		cursor: pointer;
		padding: 0;
		display: flex;
		align-items: center;
		justify-content: center;
	}
	.grip-tab {
		position: absolute;
		top: 50%;
		left: 50%;
		transform: translate(-50%, -50%);
	}
	.grip-tab:hover,
	.rail-btn:hover {
		color: var(--text-primary);
		border-color: var(--border-light);
	}
	.workspace-body.narrow .panel-grip,
	.workspace-body.single-mode .panel-grip {
		display: none;
	}
	.panel-rail {
		flex: none;
		width: 26px;
		display: flex;
		flex-direction: column;
		align-items: center;
		padding-top: 8px;
		background: var(--bg-secondary);
		border: 1px solid var(--panel-left-border, var(--border));
		border-radius: 8px;
	}
	.panel-rail.right {
		border-color: var(--panel-right-border, var(--border));
	}
	/* S13: inspector inline under the composer in single layout. */
	.tools-inline {
		border-top: 1px solid var(--border);
	}
	.tools-inline-head {
		padding: 8px 12px 0;
		font-size: 10.5px;
		font-weight: 600;
		letter-spacing: 0.06em;
		text-transform: uppercase;
		color: var(--text-muted);
	}
	.workspace-body.single-mode .tools-inline :global(.tools-panel) {
		width: auto;
		max-width: none;
		border-left: none;
	}

	/* Mobile Bins drawer backdrop (final-presets R5) — desktop: never shown. */
	.bins-backdrop {
		display: none;
		position: fixed;
		inset: 0;
		background: rgba(0, 0, 0, .5);
		z-index: 69;
		border: 0;
		padding: 0;
	}

	/* Narrow layout (final-presets R5, Frame ≤900px breakpoint tier):
	   Bins becomes an off-canvas drawer (variants per tier — drawer here,
	   column on desktop), composer stacks full-width, ToolsPanel docks as
	   a visible bottom sheet block. */
	/* Narrow shell (final-presets R5 rev2, .narrow JS class — ≤900px
	   viewport OR portrait/single layout): Bins becomes an off-canvas
	   drawer (variants per tier — drawer here, column on desktop),
	   composer stacks full-width, ToolsPanel docks as a visible bottom
	   sheet block. */
	.workspace-body.narrow {
		flex-direction: column;
		padding: 0;
		gap: 0;
	}
	.workspace-body.narrow .left-column {
		position: fixed;
		top: 0;
		left: 0;
		bottom: 0;
		width: min(300px, 85vw);
		z-index: 70;
		border-radius: 0;
		transform: translateX(-102%);
		transition: transform .25s ease;
	}
	.workspace-body.narrow .left-column.bins-open {
		transform: none;
		box-shadow: 8px 0 32px rgba(0, 0, 0, .5);
	}
	/* Single layout (rev2): side panels removed entirely (Bins column +
	   ToolsPanel), composer keeps the plain desktop row at full width —
	   no drawer/sheet transforms, no narrow shell. */
	.workspace-body.single-mode .left-column { display: none; }
	.workspace-body.single-mode .tools-handle { display: none; }
	.workspace-body.single-mode :global(.tools-panel) { display: none; }

	.workspace-body.narrow .composer-area {
		flex: 1;
		min-height: 0;
		border-radius: 0;
		border-left: none;
		border-right: none;
	}
	.workspace-body.narrow .tools-sheet {
		position: fixed;
		left: 0;
		right: 0;
		bottom: 0;
		z-index: 60;
		display: flex;
		flex-direction: column;
		background: var(--bg-secondary);
		border-top: 1px solid var(--border);
		transform: translateY(calc(100% - 37px));
		transition: transform .22s ease;
	}
	.workspace-body.narrow .tools-sheet.tools-open {
		transform: none;
	}
	.workspace-body.narrow .tools-handle {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		height: 37px;
		flex: none;
		padding: 0 14px;
		background: var(--bg-secondary);
		color: var(--text-secondary);
		border: 0;
		border-bottom: 1px solid var(--border);
		border-radius: 0;
		font: 700 10px var(--font-mono, monospace);
		letter-spacing: .14em;
		text-transform: uppercase;
		cursor: pointer;
	}
	.workspace-body.narrow :global(.tools-sheet .tools-panel) {
		width: 100%;
		max-width: none;
		border-radius: 0;
		border: 0;
		max-height: 46vh;
		overflow-y: auto;
	}
	.workspace-body.narrow .bins-backdrop {
		display: block;
	}
</style>

