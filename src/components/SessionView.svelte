<script lang="ts">
	// SessionView — the trunk of the session hierarchy.
	//
	// Sits directly under `{#key selectedSessionId}` in Workspace.svelte.
	// Svelte destroys the old subtree (this component's onDestroy) BEFORE
	// it creates the new one (this component's onMount), giving us a
	// structural mount/destroy log endpoint per session swing:
	//
	//   [SV] destroy <oldId>  →  [SV] mount <newId> epoch=N  →  ready
	//
	// Children:
	//   ComposerPanel  (only when tab === 'pipes')
	//   DirectorPanel  (always mounted; hidden via display:none when pipes)
	//
	// The component itself holds NO $state — it is purely a structural
	// boundary with visible lifecycle endpoints. All reactive state
	// (composerTab, directorRunning, tabMeta, etc.) lives in Workspace
	// and flows down as props; child→parent events flow up.

	import { logComponentEndpoint } from '$lib/pipelineDiag';
	import ComposerPanel from './ComposerPanel.svelte';
	import DirectorPanel from './Director/DirectorPanel.svelte';
import CutPanel from './CutPanel.svelte';
	import { logSignal, type DirectorTab } from '$lib/directorStore';
	import ChromeIcon from './ChromeIcon.svelte';
	import type {
		ProjectData,
		SessionData,
		ComposerFocus,
		ModelSpec,
	} from '$types';

	let {
		session,
		project,
		epoch,
		composerTab,
		directorRunning,
		tabMeta,
		totalFrames,
		selectedFrame,
		playheadPipeIdx = null,
		activePipeIdx = $bindable(null),
		focus = $bindable({ level: 'project' } as ComposerFocus),
		onframechange,
		localFrameForPipe,
		pipeStartForPipe,
		brokenRefs,
		workingRefs,
		onRefSaved,
		videoModel = null,
		onmediamodechange,
		onRunningChange,
		onMetaChange,
		onApplied,
		onCompose = undefined,
		onComposeCut = undefined,
		onemptyprimary = undefined,
		emptyPrimaryLabel = undefined,
		ontrsample = undefined,
		sampleBusy = false,
	} = $props<{
		session: SessionData | null;
		project: ProjectData | null;
		/** Monotonic epoch (bumped on every handleSessionSelect) — logged
		 * at the endpoint so the trace shows which switch transaction
		 * this mount/destroy belongs to. */
		epoch: number;
		composerTab: DirectorTab;
		directorRunning: boolean;
		tabMeta: { extractSections: number; stale: boolean };
		totalFrames: number;
		selectedFrame: number;
		playheadPipeIdx?: number | null;
		activePipeIdx: number | null;
		focus: ComposerFocus;
		onframechange: (frame: number) => void;
		localFrameForPipe: ((pipeIdx: number) => number) | null;
		pipeStartForPipe: ((pipeIdx: number) => number) | null;
		brokenRefs: Set<string>;
		workingRefs: Set<string>;
		onRefSaved: (pipeId: string, refId: string) => void;
		videoModel: ModelSpec | null;
		onmediamodechange: (pipeId: string, mode: 'keyframes' | 'reference' | 'text') => void;
		// child → parent events
		onRunningChange: (running: boolean) => void;
		onMetaChange: (meta: { extractSections: number; stale: boolean }) => void;
		onApplied: (sessionId: string) => void;
		onCompose?: () => void;
		// Cut-mode compose (video backbone + mixed sound lanes): receives the live
		// final-cut sidecar the owner arranged, and runs compose_final_cut.
		onComposeCut?: (cut: import('$types').SessionFinalCut, mastering?: import('$types').CompositionPreset) => void;
		// S6: empty-state CTAs (create project/session, try the sample run).
		onemptyprimary?: () => void;
		emptyPrimaryLabel?: string;
		ontrsample?: () => void;
		sampleBusy?: boolean;
	}>();

	const sessionId = $derived(session?.id ?? null);

	// LAYER-2: SessionView is permanently mounted — no onMount/onDestroy
	// endpoints. Instead, log the in-place session switch via $effect so the
	// pipeline ledger still shows [SV] switch <old> → <new> epoch=N. This is a
	// no-op the first render (prev is null) and fires once per switch.
	let lastSwitchedSession: string | null = null; // plain let — not $state, no re-entry
	$effect(() => {
		const id = sessionId;
		const prev = lastSwitchedSession;
		lastSwitchedSession = id; // plain write: not tracked, no loop
		if (prev !== null && prev !== id) {
			logComponentEndpoint(`[SV] switch ${prev} → ${id} epoch=${epoch}`);
		}
	});
</script>

{#if session && project}
	{#if composerTab === 'pipes'}
		<ComposerPanel
			{session}
			{totalFrames}
			{selectedFrame}
			{playheadPipeIdx}
			bind:activePipeIdx
			bind:focus
			{onframechange}
			{localFrameForPipe}
			{pipeStartForPipe}
			{brokenRefs}
			{workingRefs}
			{onRefSaved}
			{videoModel}
			{onmediamodechange}
		/>
	{/if}
	<div class="harness-mount" class:harness-hidden={composerTab === 'pipes' || composerTab === 'cut'}>
		<DirectorPanel
			activeTab={composerTab}
			{session}
			sessionId={session.id}
			sessionName={session.name}
			pipeCount={session.pipes.length}
			onLogSignal={(kind: 'edit_diff' | 'accept' | 'reject' | 'rate', targetSpan: string, note?: string) =>
				logSignal(session.id, kind, targetSpan, note)}
			{onRunningChange}
			{onMetaChange}
			{onApplied}
		/>
	</div>
	<div class="harness-mount" class:harness-hidden={composerTab !== 'cut'}>
		<CutPanel {session} {onCompose} {onComposeCut} />
	</div>
{:else}
	<div class="composer-empty">
		<div class="empty-icon"><ChromeIcon id="proj-reel" size={40} /></div>
		<h2>Select a Session</h2>
		<p>Create a project and add a session to start editing</p>
		<div class="empty-actions">
			{#if onemptyprimary}<button class="empty-cta empty-cta-primary" onclick={onemptyprimary}>{emptyPrimaryLabel ?? 'Get started'}</button>{/if}
			{#if ontrsample}<button class="empty-cta empty-cta-secondary" onclick={ontrsample} disabled={sampleBusy}>{sampleBusy ? 'Running…' : 'Try a sample'}</button>{/if}
		</div>
	</div>
{/if}

<style>
	/* The harness panel stays mounted (state survives Pipes → back); when
	   Pipes is active it is display:none. `contents` when visible keeps the
	   wrapper layout-transparent so .director-root sizes exactly as before. */
	.harness-mount {
		display: contents;
	}
	.harness-hidden {
		display: none;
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

	.empty-icon {
		font-size: 64px;
		opacity: 0.4;
	}

	/* S6: empty-state CTAs. Local styles — the composer-modal footer button
	   classes are scoped to .modal-footer and do not apply here. */
	.empty-actions {
		display: flex;
		gap: 10px;
		margin-top: 4px;
	}
	.empty-cta {
		font: inherit;
		font-size: 13px;
		padding: 9px 18px;
		border-radius: 6px;
		cursor: pointer;
		border: 1px solid var(--border-color, #3f3f46);
		transition: background var(--transition-fast, 0.15s), color var(--transition-fast, 0.15s);
	}
	.empty-cta-primary {
		background: var(--accent-color);
		color: var(--text-inverse, #fff);
		border-color: transparent;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
	}
	.empty-cta-primary:hover {
		opacity: 0.92;
	}
	.empty-cta-secondary {
		background: var(--bg-tertiary);
		color: var(--text-primary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
	}
	.empty-cta-secondary:hover:not(:disabled) {
		background: var(--bg-hover);
	}
	.empty-cta:disabled {
		opacity: 0.5;
		cursor: default;
	}
	.empty-cta:focus-visible {
		outline: none;
		border-color: var(--border-light);
		box-shadow: 0 0 0 1px var(--border-light);
	}
</style>
