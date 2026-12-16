<script lang="ts">
	// Generation progress modal (D6): one dialog shows all stages
	// (sub-images first, then the final video), polled live. The modal is
	// NOT closable by backdrop click or Esc — only the footer button dismisses
	// it: "Cancel all" while the task is active, "OK" on a terminal state.
	import type { GenerationLogEntry, GenerationLogPiece, GenerationTaskView } from '$types';
	import { readMediaText } from '$lib/mediaUrl';
	import { generationFailureMessage } from '$lib/generationErrors';
	import { stageStatusWord, stageStateClass } from '$lib/compactPipes';
	import '../composer-modal.css';

	let {
		task,
		busy,
		open = $bindable(false),
		onCancel,
		onClose,
		onMinimize,
		onRefresh,
		onReset,
		logEntry = null,
		onRetryDownload,
	} = $props<{
		/** Latest polled task view (null = first tick pending) */
		task: GenerationTaskView | null;
		/** Task still active (queued/running) */
		busy: boolean;
		open: boolean;
		onCancel: () => void;
		onClose: () => void;
		/** Hide the modal but keep the task watcher running — the user can
		 *  return to the workspace and get back to the modal via the
		 *  persistent pill. No-op when the task is terminal (use onClose). */
		onMinimize?: () => void;
		/** Manual re-sync: pull the authoritative view from the backend cache
		 *  (the "am I on the latest?" gesture — also triggered on window focus). */
		onRefresh: () => void;
		/** Stop this task and start a fresh one (used by the "load looks
		 *  broken" reset notice). */
		onReset?: () => void;
		/** Portable generation log entry (Phase 4): shows WHICH MODEL made
		 * each piece + the taskId, so a later re-generation knows what to
		 * match or swap. null until the log write lands. */
		logEntry?: GenerationLogEntry | null;
		/** Re-fetch a degraded video download (the CDN egress gate blocked
		 * the local file, the render completed on the provider's url).
		 * Shown only when the task terminal `done` output is a remote url. */
		onRetryDownload?: () => void;
	}>();

	// ── Provider-overload notice ──────────────────────────────────────────────
	// A video stage stuck in the 503/429 backoff band for longer than this is
	// a bad sign the provider queue is effectively broken (the provider's
	// queue cap is ~45 min, so >6 min of sustained saturation is worth
	// offering a reset instead of making the user wait it out).
	const SATURATION_WARN_MS = 6 * 60 * 1000;
	const videoSaturated = $derived.by(() => {
		if (!task || !busy) return false;
		const video = task.stages.find((s: GenerationTaskView['stages'][number]) => s.kind === 'video');
		if (!video?.saturatedSince) return false;
		return now - video.saturatedSince >= SATURATION_WARN_MS;
	});

	// ── Degraded download recovery (2026-11-11) ───────────────────────────────
	// The CDN egress gate can block the local video download while the render
	// COMPLETES on the provider's url. The task terminal is `done` with a
	// REMOTE `outputPath` (not a local media-tree path). That is a "pending
	// download" state, not a failure — offer a bounded re-fetch (the L3
	// `retry_failed_video_downloads` pass) that re-heals the marker, the DB
	// row and the composer last_generation once the gate lifts.
	const isRemoteRef = (v?: string | null) =>
		!!v && /^https?:\/\//i.test(v.trim());
	const degradedDownload = $derived(
		!busy && task?.status === 'done' && isRemoteRef(task.outputPath),
	);
	let retrying = $state(false);
	let retryNote = $state<string | null>(null);
	async function runRetryDownload() {
		if (!onRetryDownload || retrying) return;
		retrying = true;
		retryNote = null;
		try {
			const out = await onRetryDownload();
			if (out) retryNote = out;
		} finally {
			retrying = false;
		}
	}

	// ── Live elapsed timer + "last activity" (drives the user's "is it alive?"
	//    question during long provider queue-full waits) ─────────────────────
	let now = $state(Date.now());
	$effect(() => {
		if (!task || task.status === 'running') {
			const id = setInterval(() => (now = Date.now()), 1000);
			return () => clearInterval(id);
		}
	});
	function formatElapsed(ms: number): string {
		const total = Math.max(0, Math.floor(ms / 1000));
		const h = Math.floor(total / 3600);
		const m = Math.floor((total % 3600) / 60);
		const s = total % 60;
		const pad = (n: number) => String(n).padStart(2, '0');
		return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
	}
	const elapsed = $derived(
		task && task.startedAt ? formatElapsed(now - task.startedAt) : null
	);

	// "Last activity" = the most recent stage event timestamp + its line, so
	// the user sees e.g. "queue full — retry in 120 s · 2 min ago" instead of
	// a frozen progress bar.
	const lastActivity = $derived.by(() => {
		if (!task) return null;
		const active = task.stages.find((s: GenerationTaskView['stages'][number]) => s.lastEventAt);
		if (!active?.lastEvent) return null;
		const secsAgo = Math.max(0, Math.floor((now - (active.lastEventAt ?? 0)) / 1000));
		const when =
			secsAgo < 10 ? `${secsAgo}s ago` : secsAgo < 60 ? `${Math.floor(secsAgo / 60)} min ago` : `${Math.floor(secsAgo / 60)} min ago`;
		return { text: active.lastEvent, when };
	});

	// eslint-disable-next-line @typescript-eslint/no-unused-vars
	// S15 (§P1.10): X / backdrop / Esc = close-to-pill while busy (the run
	// continues; the pill reopens), plain close when terminal.
	const canCloseNow = $derived(!busy || task === null || ['done', 'error', 'cancelled'].includes(task.status));
	function requestClose() {
		if (busy) onMinimize?.();
		else if (canCloseNow) onClose();
	}

	function statusLabel(status: GenerationTaskView['status']): string {
		return status === 'running' ? 'running…' : status;
	}

	// Model actually used for one stage (from the log entry, P4).
	function modelFor(stage: GenerationTaskView['stages'][number]): string | null {
		if (!logEntry) return null;
		const piece = logEntry.pieces.find(
			(p: GenerationLogPiece) => p.kind === stage.sourceKind && p.refId === stage.sourceId,
		);
		return piece ? piece.model : null;
	}

	// Distinct models for the header line: image pieces + video piece.
	const headerModels = $derived.by(() => {
		if (!logEntry) return [];
		const img = logEntry.pieces.find((p: GenerationLogPiece) => p.kind !== 'video');
		const vid = logEntry.pieces.find((p: GenerationLogPiece) => p.kind === 'video');
		const out: string[] = [];
		if (img) out.push(`img ${img.model}`);
		if (vid) out.push(`video ${vid.model}`);
		return out;
	});

		// The modal is NOT closable by any means other than the footer button:
		// no X, no backdrop click, no Esc. While the task is active the footer
		// offers "Cancel all"; on a terminal state it offers "OK" so the user
		// explicitly acknowledges the outcome. This is a generation task, not a
		// form — an accidental click outside must not dismiss it.

	// Redacted request-log expander (E1): the engine writes keys masked to
	// [API_KEY] on disk, so fetching + showing it is safe.
	let logExpanded = $state(false);
	let logText = $state<string | null>(null);
	let logLoading = $state(false);
	// Which task's requestLog the cached text belongs to. The modal is mounted
	// for the whole Workspace (only the DOM is gated on `open`), so this local
	// state survives across tasks — without the tag, task B would inherit task
	// A's cached text (or, if the first fetch was empty, never re-fetch at all).
	let logTextForTask = $state<string | null>(null);
	async function toggleRequestLog() {
		logExpanded = !logExpanded;
		if (!logExpanded) return;
		const taskId = task?.taskId ?? null;
		// "We know this log is empty" only when we read it FOR THIS task. The
		// task-scoped reset effect (below) runs before the next render, but the
		// click handler is synchronous — without this predicate the UI could
		// show the task-scoped "entries land as each stage runs" copy while the
		// fetch decision still saw the previous task's cached text.
		const logKnown = logTextForTask === taskId;
		const logEmpty = logKnown && (!logText || !logText.trim());
		if (logKnown && !logEmpty) return; // current task's log already loaded
		const path = task?.requestLog ?? null;
		if (!path) return;
		logLoading = true;
		try {
			logText = await readMediaText(path);
			logTextForTask = taskId;
		} finally {
			logLoading = false;
		}
	}
	// When a new task takes over, drop the previous task's cached log so the
	// expander reads the new task's request.log (and re-fetches if empty).
	$effect(() => {
		if (logTextForTask && task?.taskId && logTextForTask !== task.taskId) {
			logText = null;
			logTextForTask = null;
			logExpanded = false;
		}
	});
</script>

<svelte:window
	onkeydown={(e: KeyboardEvent) => {
		if (open && e.key === 'Escape') requestClose();
	}}
/>

{#if open}
	<div class="modal-overlay" role="presentation" onclick={() => requestClose()}>
		<div
			class="modal gen-progress-modal"
			onclick={(e) => e.stopPropagation()}
			onkeydown={(e) => { if (e.key === 'Escape') requestClose(); }}
			role="dialog"
			aria-modal="true"
			tabindex="-1"
		>
			<div class="modal-header">
				<h3>Generation {task ? `— ${task.pipeId.slice(0, 8)}` : ''}</h3>
				{#if task}
					<span class="modal-sub">Task {task.taskId.slice(0, 8)} · {statusLabel(task.status)}</span>
					{#if headerModels.length > 0}
						<span class="modal-sub gen-models-sub">{headerModels.join(' · ')}</span>
					{/if}
				{/if}
				<button
					type="button"
					class="gen-close"
					onclick={() => requestClose()}
					disabled={!busy && !canCloseNow}
					aria-label={busy ? 'Close — run continues in background' : 'Close'}
					title={busy ? 'Close — the run continues; click the pill to come back' : 'Close'}
				>×</button>
			</div>
			<div class="modal-body">
				{#if task}
					<div class="gen-progress-bar" role="progressbar" aria-valuenow={Math.round(task.progress * 100)} aria-valuemin={0} aria-valuemax={100}>
						<div class="gen-progress-fill" style={`width: ${Math.round(task.progress * 100)}%`}></div>
					</div>
					{#if task.status === 'running' || task.status === 'queued'}
						<p class="gen-eta-note">Providers don't report time remaining — this bar tracks completed steps, not minutes. Elapsed time is shown below.</p>
					{/if}
					{#if videoSaturated}
						<div class="gen-overload" role="alert">
							<p>Provider load looks broken — the video queue has been saturated for a while. Keep waiting, or reset to start over.</p>
							{#if onReset}
								<button class="btn-confirm gen-reset" onclick={onReset}>Reset generation</button>
							{/if}
						</div>
					{/if}
					<ul class="gen-stage-list">
						<!-- Key on id + label so the list stays collision-free even for
							 previously-persisted task rows whose stage ids predate the
							 unique-id fix (multiple keyframes shared one id). -->
						{#each task.stages as stage (stage.id + ':' + stage.label)}
							{@const stateCls = stageStateClass(stage.status)}
							<li class="gen-stage {stateCls ?? ''}" data-stage-status={stage.status}>
								<span class="gen-stage-dot" aria-hidden="true"></span>
								<div class="gen-stage-main">
									<span class="gen-stage-label">{stage.label}</span>
									{#if modelFor(stage)}
										<span class="gen-stage-model">{modelFor(stage)}</span>
									{/if}
									{#if stage.error}<span class="gen-stage-error">{stage.error}</span>{/if}
									<!-- Live engine state line (lastEvent): the terse "what it's
									     doing now" (e.g. "queue full — retry in 30 s", "rendering
									     42%") so a long provider wait reads as alive, not stuck.
									     Full detail stays in the redacted request log below. -->
									{#if stage.lastEvent}
										<span class="gen-stage-lastevent" aria-live="polite">{stage.lastEvent}</span>
									{/if}
								</div>
								<span class="gen-stage-status" aria-live="polite">
									{#if stage.status === 'rate-limited'}
										<span class="gen-stage-ratehint">rate-limited — waiting for provider window…</span>
									{:else}
										{stageStatusWord(stage.status)}
									{/if}
								</span>
							</li>
						{/each}
					</ul>
					<!-- Task-level error (if any) always shown; when missing on an
						     error terminal state, fall back to the concrete per-stage
						     summary so the user sees WHY it failed, not nothing. -->
					{#if task.status === 'error'}
						{@const errText = task.error?.trim() || generationFailureMessage(task) || 'Generation failed'}
						<p class="gen-task-error" role="alert">{errText}</p>
					{:else if task.status === 'cancelled'}
						<p class="gen-task-cancelled" role="status">Generation cancelled</p>
					{/if}
					{#if degradedDownload}
						<div class="gen-degraded" role="status">
							<p>
								The video finished, but the local download is pending — the
								provider's CDN blocked it. It stays safe as the remote link,
								and the app re-fetches it automatically when you open this
								session again.
							</p>
							<button
								class="btn-confirm gen-retry-download"
								onclick={runRetryDownload}
								disabled={retrying}
							>
							{retrying ? 'Retrying download…' : 'Retry download now'}
						</button>
						{#if retryNote}
							<p class="gen-degraded-note">{retryNote}</p>
						{/if}
					</div>
					{/if}
					{#if task.requestLog}
						{@const logKnown = logTextForTask === task.taskId}
						{@const logEmpty = logKnown && (!logText || !logText.trim())}
						<button class="gen-log-toggle" onclick={toggleRequestLog}>
							{logExpanded ? 'Hide request log' : 'Show request log (redacted)'}
						</button>
						{#if logExpanded}
							{#if logLoading}
								<span class="gen-log-loading">loading…</span>
							{:else if logText && logText.trim()}
								<pre class="gen-log-body">{logText}</pre>
							{:else}
								{#if logEmpty}
									<span class="gen-log-loading">no request log entries yet — entries land as each stage runs</span>
								{:else}
									<span class="gen-log-loading">no request log yet</span>
								{/if}
							{/if}
						{/if}
					{:else}
						<!-- No backend log path (DB-fallback row or browser dev):
						     keep the expander visible so the user can see the
						     state instead of a silently-missing feature. -->
						<button class="gen-log-toggle" onclick={toggleRequestLog} disabled>
							request log unavailable (live view required)
						</button>
					{/if}
				{:else}
					<!-- First poll tick pending: the task exists server-side but the
					     view has not been fetched yet. Show a loading line instead of
					     an empty modal so the user knows the start was registered. -->
					<p class="gen-task-pending" role="status">Task started — waiting for first progress report…</p>
				{/if}
			</div>
			<div class="modal-footer">
				<!-- Manual re-sync: re-pull the authoritative view so a
					 throttled/dropped event stream can't leave the modal stale. -->
				<button class="gen-refresh" onclick={onRefresh} title="Refresh current state">
					Refresh
				</button>
				{#if busy && elapsed}
					<span class="gen-elapsed" title="Elapsed since the task started">⏱ {elapsed}</span>
				{/if}
				{#if lastActivity && busy}
					<span class="gen-lastactivity" title="Most recent engine state line">last: {lastActivity.text} · {lastActivity.when}</span>
				{/if}
				{#if busy}
					<button class="btn-cancel gen-cancel-all" onclick={onCancel} disabled={!task}>
						Cancel all
					</button>
					{#if onMinimize}
						<button class="btn-minimize" onclick={onMinimize} title="Hide the modal — the task keeps running in the background; click the pill to come back">
							<span class="btn-minimize-icon" aria-hidden="true">—</span> Minimize
						</button>
					{/if}
				{:else}
					<!-- Not busy: either the task is terminal (the user acks the
					     real outcome before the modal closes) or the view is still
					     pending / failed to load — a missing view is NOT a live
					     task, so dismiss is allowed there too; without this the
					     modal is an unclosable dead end. Backdrop click and Esc
					     are disabled (the overlay carries no handler) — this
					     modal is not closable by any other means. -->
					{@const okEnabled = task === null || ['done', 'error', 'cancelled'].includes(task.status)}
					<button class="btn-confirm" onclick={onClose} disabled={!okEnabled}>
						OK
					</button>
				{/if}
			</div>
		</div>
	</div>
{/if}

<style>
	/* GPM-specific chrome. The shared stage anatomy (.gen-stage-*,
	   .gen-stage-list), progress tracks (.gen-progress-*), task notes
	   (.gen-task-*), the overload band (.gen-overload), the log expander
	   (.gen-log-*), and the minimize affordance (.btn-minimize) all live
	   in composer-modal.css — only the header/footer monospace pieces
	   below are specific to this full progress modal. */

	.gen-models-sub {
		display: block;
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		font-size: 11px;
		color: var(--text-muted, #71717a);
		margin-top: 4px;
	}

	.gen-cancel-all {
		border: 1px solid color-mix(in srgb, var(--error-color, #f87171) 40%, transparent);
	}

	.gen-cancel-all:hover {
		background: color-mix(in srgb, var(--error-color, #f87171) 12%, transparent);
	}

	.gen-progress-modal {
		position: relative;
	}
	.gen-close {
		position: absolute;
		top: 6px;
		right: 8px;
		width: 24px;
		height: 24px;
		border: 1px solid var(--border);
		border-radius: 4px;
		background: var(--bg-tertiary);
		color: var(--text-secondary);
		font-size: 14px;
		line-height: 1;
		cursor: pointer;
		padding: 0;
	}
	.gen-close:hover:not(:disabled) {
		color: var(--text-primary);
		border-color: var(--border-light);
	}
	.gen-close:disabled {
		opacity: 0.4;
		cursor: default;
	}
	.gen-eta-note {
		margin: 6px 0 0;
		font-size: 11px;
		color: var(--text-muted);
	}
	.gen-elapsed {
		margin-left: auto;
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		font-size: 11px;
		color: var(--text-muted, #71717a);
	}

	.gen-lastactivity {
		max-width: 220px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		font-size: 10px;
		color: var(--text-muted, #71717a);
		opacity: 0.8;
	}

	.gen-refresh {
		background: none;
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 6px;
		color: var(--text-muted, #71717a);
		font-size: 11px;
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		padding: 5px 10px;
		cursor: pointer;
	}

	.gen-refresh:hover {
		color: var(--text-primary, #fff);
		background: var(--bg-hover, rgba(255, 255, 255, 0.08));
	}

	/* Degraded-download band (2026-11-11): the render completed on the
	   provider's url; only the local fetch is pending. Mirrors .gen-overload
	   geometry; a calmer accent-tinted surface (not the error red) since this
	   is a "waiting for the CDN gate to lift" state, not a failure. */
	.gen-degraded {
		margin-top: 14px;
		padding: 12px 14px;
		border: 1px solid var(--border-color, #3f3f46);
		border-left: 3px solid var(--accent-color, #59b5ff);
		border-radius: 8px;
		background: var(--accent-bg, rgba(89, 181, 255, 0.08));
	}

	.gen-degraded p {
		margin: 0 0 10px;
		font-size: 12px;
		line-height: 1.5;
		color: var(--text-secondary, #a0a0b0);
	}

	.gen-degraded .gen-retry-download {
		display: inline-block;
		padding: 6px 14px;
		font-size: 12px;
		border-radius: 6px;
		border: none;
		background: var(--accent-color, #59b5ff);
		color: #0b0b0f;
		font-weight: 600;
		cursor: pointer;
		transition: all 0.15s ease;
	}

	.gen-degraded .gen-retry-download:disabled {
		opacity: 0.6;
		cursor: default;
	}

	.gen-degraded-note {
		margin: 10px 0 0;
		font-size: 11px;
		font-family: var(--font-mono, 'JetBrains Mono', monospace);
		color: var(--text-muted, #71717a);
	}
</style>
