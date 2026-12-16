<script lang="ts">
	// Phase-1 hot path of the Director tab. Presentational child of
	// DirectorPanel — all shared state (entry, doc, engine, stepChain,
	// runError, runDurationMs, feedback) is parent-owned; this component
	// only renders and writes back via $bindable (entry) / callbacks.
	//
	// Layout (2026-11-11 "front-load advanced options + fix the collapse"):
	//   ① DIRECTION      — idea block (always open in-flight) + Run CTA + lock
	//   ② PARAMETERS     — G0 seed knobs, FRONT-LOADED (steer the next run)
	//   ③ STRUCTURE      — S0.5 structural tree
	//   ④ NOVEL / ⑤ STEP CHAIN — the run's result + watch-it-think log
	// The G0 params used to hide behind a completed run; now they sit in the
	// hot path so the pre-generation knobs are reachable up front.
	import type { Snippet } from 'svelte';
	import {
		expansionLabel,
		type EngineEntryInput,
		type EngineRun,
		type NovelScene,
	} from '$lib/directorStore/engine';
	import { timelineRows } from '$lib/directorStore/engine';
	import { onRunProgress, type RunProgressEvent } from '$lib/directorStore/runProgress';
	import type { FlowDocument, RerunStep } from '$lib/directorStore/types';
	import TextBlock from '../TextBlock.svelte';
	import DirectorG0Params from './DirectorG0Params.svelte';
	import RunLog from './RunLog.svelte';
	import TimelinePreview from './TimelinePreview.svelte';
	import StructurePanel from './StructurePanel.svelte';

	type StepRow = {
		name: string;
		ver: string;
		src: string;
		state: string;
		stateClass: string;
	};

	let {
		engine,
		doc,
		running,
		entry = $bindable(),
		stepChain,
		runDurationMs,
		runError,
		pipeCount,
		applyWorking,
		feedback,
		seedWorking,
		canExportSeed,
		onRun,
		onRerunFrom,
		onAnnotate,
		onApply,
		onExtractPipes,
		extractedPrompt = $bindable(''),
		onCopyExtracted,
		onClearExtracted,
		onExportSeed,
		onImportSeed,
		children,
	} = $props<{
		engine: EngineRun | null;
		doc: FlowDocument | null;
		running: boolean;
		/** G0 entry (parent-owned canonical state; TextBlock writes back
		 via this $bindable prop — the parent persists it per session). */
		entry: EngineEntryInput;
		/** The 4-row step chain (parent-derived; null before a run). */
		stepChain: StepRow[] | null;
		/** Wall-clock ms for the last run (M1's RunLog will consume it). */
		runDurationMs: number | null;
		runError: string | null;
		pipeCount: number;
		applyWorking: boolean;
		feedback: { text: string; tone: string } | null;
		/** M2: seed-card export/import in-flight flag. */
		seedWorking: boolean;
		/** M2: whether the G0 idea is non-empty (export enabled). */
		canExportSeed: boolean;
		/** Run S0→S5 (parent's handleRun). */
		onRun: () => void;
		/** C11: re-run from a ⑤ step — upstream outputs locked, S5
		 * re-verifies, result persists as flow.v{K+1} (parent's handler).
		 * Omit the prop to hide the per-step affordance. */
		onRerunFrom?: (step: RerunStep) => void;
		/** Accept / Reject run annotation (parent's annotateRun). */
		onAnnotate: (kind: 'accept' | 'reject') => Promise<void>;
		/** Destructive regenerate pipes (parent's applyPipes). */
		onApply: (replace: boolean) => Promise<void>;
		/** Extract the session's composer pipes into prompt text (parent's handler). */
		onExtractPipes?: () => void;
		/** The last-extracted prompt text (parent-owned, bindable — the user
		 can edit it in the panel; re-extracting replaces it). */
		extractedPrompt: string;
		/** Copy the on-screen extracted text to the clipboard. */
		onCopyExtracted?: () => void;
		/** Clear the on-screen extracted text. */
		onClearExtracted?: () => void;
		/** M2: export the G0 entry to a .vmseed.json (parent's exportSeedCard). */
		onExportSeed?: () => Promise<void>;
		/** M2: import a .vmseed.json into the G0 controls (parent's importSeedCard). */
		onImportSeed?: () => Promise<void>;
		/** Advanced disclosure content injected by the parent (was <slot/>). */
		children?: Snippet;
	}>();

	// ── M1 "watch it think": local run-progress log + timeline preview ──
	// logLines accumulates events from the backend's director_run_progress
	// channel (see runProgress.ts). Cap at last 40 to keep the DOM light.
	let logLines = $state<RunProgressEvent[]>([]);
	// The S4-verified shot strip (derived from the engine after a run).
	let previewRows = $derived(engine ? timelineRows(engine) : []);
	// Label for the extracted-prompt block (the pipe count it came from).
	let extractedPipeLabel = $derived(
		extractedPrompt ? `${pipeCount} pipe${pipeCount !== 1 ? 's' : ''}` : '',
	);

	// ── Compact mode (visual-only, no data changes) ──
	// One toggle on ① DIRECTION compresses the flow: the G0 grid collapses
	// to a single summary line, the novel becomes a scene-strip, and the
	// step chain + watch-it-think log fold into a status rail. A second
	// $state holds the expanded grid open while compact (click-through).
	// The preference is per app-session (a plain $state) — it resets on
	// remount, which matches "a mode", not "the document".
	let compact = $state(false);
	let compactParamsOpen = $state(false);
	// Scene totals for the ④ NOVEL heading (readability cue in both modes).
	const novelTotals = $derived.by(() => {
		const scenes: NovelScene[] = engine?.novel.scenes ?? [];
		const shots = scenes.reduce((n, s) => n + s.shots.length, 0);
		return { scenes: scenes.length, shots };
	});
	// The G0 summary line (compact mode replaces the grid with this).
	const g0Summary = $derived(
		`${entry.genre.name} · ${entry.ratio} · ${entry.scale.scenes}×${entry.scale.shots_per_scene} · ` +
		`${entry.time_of_day} · ${entry.weather} · mood ${entry.mood ?? 50}`,
	);
	// The last run's duration, human-readable ("1.8s" / "420ms") — the
	// compact step rail drops the full step rows, so the ⑤ heading carries
	// the "the run happened, and it took N" cue instead of the row states.
	const runDurationLabel = $derived(
		runDurationMs == null ? '' : runDurationMs < 1000 ? `${runDurationMs}ms` : `${(runDurationMs / 1000).toFixed(1)}s`,
	);
	// B6: the regenerate dropdown on the slim action row (opens UP — the row
	// sits at the tab's bottom edge, so a down-menu would clip off-panel).
	let regenOpen = $state(false);
	// B7/B8: the ONE film-context line under ④ (full and compact) — the film
	// look the run resolved to (S1 saturation of the G0 axes). Empty fields
	// drop out of the line; no new store data (engine.novel.film is the
	// existing S1 artifact).
	const filmContext = $derived.by(() => {
		if (!engine) return '';
		const f = engine.novel.film;
		const parts: string[] = [];
		if (f.logline) parts.push(`logline: ${f.logline}`);
		if (f.world) parts.push(`world: ${f.world}`);
		if (f.palette) parts.push(`palette: ${f.palette}`);
		if (f.time_of_day) parts.push(f.time_of_day);
		if (f.weather) parts.push(f.weather);
		return parts.join(' · ');
	});

	// Reset the log when a new run starts (running: false → true).
	// prevRunning is deliberately NON-reactive bookkeeping: the effect's
	// only tracked dependency is `running`, so it re-runs exactly when
	// the run state flips — not on the bookkeeping write itself.
	let prevRunning = false;
	$effect(() => {
		if (running && !prevRunning) logLines = [];
		prevRunning = running;
	});

	// Subscribe once on mount; accumulate events into logLines.
	$effect(() => {
		const unsub = onRunProgress((e) => {
			logLines = [...logLines, e].slice(-40);
		});
		return unsub;
	});
</script>

<!-- ── Phase 1 hot path: ① DIRECTION · ② NOVEL · ③ STEP CHAIN ──
	     The creator's primary control flow is three blocks. All the
	     expert-level detail (gate strip, G0 grid, S2/S3/S4, timeline, S5)
	     is demoted into the Advanced disclosure at the bottom of this tab
	     so the hot path never shows it. -->

	<!-- ① DIRECTION — the idea (primary control). The block stays OPEN while a
	     run is in flight (generating={running}), so its progress ring + the
	     live "watch it think" log below are always visible; it never
	     auto-collapses on a run start or completion — that was the
	     "instantly minimized, can't see progress" bug. The idea is the
	     *source* of the flow, so it is never auto-locked: after a run you can
	     tweak it and re-run freely. The Run button is the always-available
	     primary trigger; ◉ inside the block is a secondary trigger. -->
	<section class="stage hot dir-direction">
		<div class="dir-direction-head">
			<h3 class="block-heading">① DIRECTION <span class="muted">· idea</span></h3>
			<div class="dir-direction-actions">
				<!-- Compact-mode toggle (visual only): compresses ②/④/⑤ into
				     summary + rail forms. The data is unchanged — the same
				     entry / engine / doc renders denser, and "expand"
				     restores the full panels in place. -->
				<button
					class="btn compact-toggle"
					aria-pressed={compact}
					title={compact ? 'Expand the full panels' : 'Compress the tab into a compact view'}
					onclick={() => (compact = !compact)}>
					{compact ? '⊞ Full' : '⊟ Compact'}
				</button>
				<button
					class="btn"
					disabled={pipeCount === 0}
					title={pipeCount ? `Copy ${pipeCount} composer pipe(s) as prompt text` : 'Add pipes in the Pipes tab first'}
					onclick={onExtractPipes}>
					Extract pipes to prompt
				</button>
				<button
					class="btn primary dir-run"
					disabled={running || !entry.idea.trim()}
					title={!entry.idea.trim() ? 'Write the idea first' : 'Build the S0→S5 flow'}
					onclick={onRun}>
					{running ? 'Running…' : 'Run S0→S5'}
				</button>
			</div>
		</div>
		<TextBlock
			label="Idea"
			bind:value={entry.idea}
			generating={running}
			locked={false}
			onRun={onRun}
		/>
		{#if extractedPrompt}
			<!-- The extracted pipe-prompt text is VISIBLE, editable and
			     copyable — extraction is not a silent clipboard-only op. -->
			<div class="extracted-prompt">
				<header class="extracted-head">
					<span class="k">Extracted prompt ({extractedPipeLabel})</span>
					<div class="extracted-actions">
						<button class="btn" disabled={!extractedPrompt.trim()} onclick={onCopyExtracted}>Copy</button>
						<button class="btn" onclick={onClearExtracted}>Clear</button>
					</div>
				</header>
				<textarea
					class="extracted-text"
					rows="8"
					bind:value={extractedPrompt}
					oninput={() => { /* bindable write-back only */ }}
				></textarea>
			</div>
		{/if}
	</section>

	<!-- ② PARAMETERS — the G0 seed knobs, FRONT-LOADED and always visible.
	     They steer the NEXT run (mood / format / scale / time / weather), so
	     they live in the hot path instead of hidden behind a completed run.
	     Read-only while a run is in flight. Compact mode: the full grid is
	     replaced by one summary line (click to expand in place); the data is
	     the SAME `entry` binding, not a separate compact copy. -->
	{#if compact && !compactParamsOpen}
		<button
			class="g0-summary"
			disabled={running}
			title="Expand the full parameter grid"
			onclick={() => (compactParamsOpen = true)}>
			<code class="g0-summary-label">② params</code>
			<span class="g0-summary-text">{g0Summary}</span>
			<span class="g0-summary-caret" aria-hidden="true">⊞</span>
		</button>
	{:else}
		<DirectorG0Params bind:entry disabled={running} />
	{/if}

	<!-- ③ STRUCTURE — the S0.5 structural tree ("brief, not a cage").
	     The manual-override pins write back into entry.overrides so the next
	     run re-derives the tree WITH the user's pins. -->
	<StructurePanel tree={engine?.tree ?? null} bind:overrides={entry.overrides} disabled={running} />

	{#if engine}
		<!-- ④ NOVEL — read-only (the S1 visual novel state).
		     Full mode: the three summary rows. Compact mode: a scene strip —
		     one card per scene (id · title · prose · shot count · hand-off),
		     so the story's shape reads at a glance. Same engine.novel data;
		     the hand-off chip surfaces the connectivity line (f07a15e Stage 2)
		     that was previously only visible in the step chain. -->
		<section class="stage hot">
			<h3 class="block-heading">
				④ NOVEL
				<span class="muted chip {engine.expansion === 'llm' ? 'chip-llm' : 'chip-fallback'}"
					title={engine.expansion_note ?? ''}>
					{expansionLabel(engine)}
				</span>
				<span class="muted novel-totals">{novelTotals.scenes} scene(s) · {novelTotals.shots} shot(s)</span>
			</h3>
			{#if compact}
				{#if filmContext}
					<!-- B7: the film-context line the compact strip used to lose
					     (logline · world · palette · time · weather) — "compact
					     and same-informative" holds with it under the heading. -->
					<p class="novel-context" title="Film context — the look the run resolved (S1 saturation of the G0 axes)">{filmContext}</p>
				{/if}
				<!-- Story-flow pacing bar: one segment per scene, width ∝ shot
				     count — the film's shape (where the story lingers vs
				     rushes) reads at a glance, before the cards. -->
				<div class="story-flow" role="img"
					aria-label="Story pacing: {novelTotals.scenes} scenes, {novelTotals.shots} shots total">
					{#each engine.novel.scenes as s, i}
						<span class="story-flow-seg" style="flex-grow: {s.shots.length || 1}"
							title="S{i + 1} · {s.shots.length} shot(s)">
							<span class="story-flow-label">S{i + 1}</span>
						</span>
					{/each}
				</div>
				<div class="scene-strip" role="list" aria-label="Novel scenes">
					{#each engine.novel.scenes as s, i}
						<article class="scene-card" role="listitem">
							<header class="scene-card-head">
								<code class="scene-card-id">S{i + 1}</code>
								<span class="scene-card-title">{s.title || 'untitled'}</span>
								{#if doc}
									<code class="rev-stamp" title="Revision {doc.flowVersion} · flow.v{doc.flowVersion}.json">REV {doc.flowVersion}</code>
								{/if}
							</header>
							<p class="scene-card-prose">{s.prose}</p>
							<footer class="scene-card-meta">
								<span>{s.shots.length} shot(s)</span>
								{#if s.hand_off}
									<span class="scene-card-handoff" title="Hand-off: the state this scene leaves the story in">
										→ {s.hand_off}
									</span>
								{/if}
							</footer>
						</article>
					{/each}
				</div>
			{:else}
				<!-- B8: per-scene rows instead of the two joined-string walls —
				     scene boundaries read in a 6-scene run, and the union of the
				     row texts equals the old walls (scene prose + shot prose +
				     logline, nothing dropped). The film-context line is the
				     same one compact mode carries under the ④ heading, so full
				     and compact share one data shape. -->
				{#if filmContext}
					<p class="novel-context" title="Film context — the look the run resolved (S1 saturation of the G0 axes)">{filmContext}</p>
				{/if}
				<ul class="novel-scenes">
					{#each engine.novel.scenes as s, i}
						<li class="scene-row">
							<div class="scene-row-head">
								<code class="scene-row-id">S{i + 1}</code>
								<span class="scene-row-title">{s.title || 'untitled'}</span>
								<code class="scene-row-shots">{s.shots.length} shot{s.shots.length !== 1 ? 's' : ''}</code>
								{#if doc}
									<code class="rev-stamp" title="Revision {doc.flowVersion} · flow.v{doc.flowVersion}.json">REV {doc.flowVersion}</code>
								{/if}
							</div>
							<p class="scene-row-prose">{s.prose}</p>
							{#if s.shots.length}
								<ul class="scene-beats">
									{#each s.shots as sh, k}
										<li class="scene-beat"><code class="scene-beat-num">{k + 1}</code><span>{sh.prose}</span></li>
									{/each}
								</ul>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<!-- ⑤ STEP CHAIN — the 4 steps + annotation / seed actions.
		     Full mode: vertical step rows + the watch-it-think log + shot
		     timeline. Compact mode: the log/timeline fold away and the four
		     steps render as a dense horizontal status rail (one row of
		     step "pips", same data, half the height). -->
		<section class="stage hot" class:compact-stage={compact}>
			<h3 class="block-heading">
				⑤ STEP CHAIN
				{#if doc}
					<!-- D2 · slate take line: the run reads as a TAKE on a film
					     slate — hero numeral + frames/runtime cells + doc chip +
					     a RETAKE stamp when this doc came from a C11 re-run.
					     All values from the existing engine/doc props. -->
					<span class="slate-cells">
						<span class="slate-take" title="Take {doc.flowVersion} · flow.v{doc.flowVersion}.json">TAKE <b>{doc.flowVersion}</b></span>
						{#if engine}
							<span class="slate-cell" title="S4-verified total frames · 24 fps">{engine.verify.total_frames}f · 24fps · {(engine.verify.total_frames / 24).toFixed(1)}s</span>
						{/if}
						<code class="slate-doc">flow.v{doc.flowVersion}</code>
						{#if doc.rerunFrom}
							<code class="slate-retake" title={`C11 re-run from ${doc.rerunFrom} — upstream outputs locked · S5 re-verified · persisted as v${doc.flowVersion}`}>↻ RETAKE {doc.rerunFrom}</code>
						{/if}
					</span>
				{:else}
					<span class="muted">· —</span>
				{/if}
				{#if runDurationLabel}
					<span class="muted run-duration" title="Last S0→S5 run duration">· {runDurationLabel}</span>
				{/if}
				{#if running}
					<!-- D4 · leader ring: the run in flight reads as a film-leader
					     countdown sweep, not a generic spinner. -->
					<span class="leader-ring" aria-hidden="true"></span>
				{/if}
			</h3>
			{#if compact}
				<div class="step-rail" role="list" aria-label="Engine steps">
					{#if stepChain}
						{#each stepChain as row}
							<span
								class="step-pip {row.stateClass} {runError ? 'step-fail' : ''}"
								role="listitem"
								title="{row.name} {row.ver} · {row.src}">
								<span class="tally {runError ? 'step-fail' : row.stateClass}" aria-hidden="true"></span>
								<code class="step-pip-name">{row.name}</code>
								<span class="step-pip-state">{row.state}</span>
								{#if onRerunFrom}
									<button
										class="step-pip-rerun"
										disabled={running}
										title={`↻ re-run from ${row.name} — upstream locked · S5 re-verifies`}
										aria-label={`Re-run from ${row.name}`}
										onclick={() => onRerunFrom(row.name as RerunStep)}>↻</button>
								{/if}
							</span>
						{/each}
					{:else}
						<span class="hint">No run yet.</span>
					{/if}
				</div>
			{:else}
				<!-- M1 "watch it think": the run-progress log + shot timeline strip
				     are ADDITIVE to the step chain below (not a replacement).
				     RunLog accumulates backend director_run_progress events;
				     TimelinePreview builds in from the S4-verified rows. -->
				<RunLog lines={logLines} {running} />
				<TimelinePreview rows={previewRows} active={!!engine} />
				<ul class="step-chain">
					{#if stepChain}
						{#each stepChain as row}
							<li class="step {row.stateClass} {runError ? 'step-fail' : ''}">
								<span class="tally {runError ? 'step-fail' : row.stateClass}" aria-hidden="true"></span>
								<code class="step-name">{row.name}</code>
								<span class="step-src">{row.src}</span>
								<span class="step-state">{row.state}</span>
								{#if onRerunFrom}
									<button
										class="step-rerun"
										disabled={running}
										title={`↻ re-run from ${row.name} — upstream locked · S5 re-verifies · saves as v${(doc?.flowVersion ?? 0) + 1}`}
										aria-label={`Re-run from ${row.name}`}
										onclick={() => onRerunFrom(row.name as RerunStep)}>↻</button>
								{/if}
							</li>
						{/each}
					{:else}
						<li class="hint">No run yet — type an idea and press Run.</li>
					{/if}
				</ul>
			{/if}
			{#if runError}
				<p class="flow-error" role="alert">{runError}</p>
			{/if}
			</section>

		<!-- Advanced disclosure (gate strip + G0 grid + S2–S5): injected by
		     the parent via this slot so DOM order stays exactly as the
		     monolith had it (details sits between ③ and the action row). -->
		     {@render children?.()}
	{:else if doc}
		<div class="phase0-notice">
			<span class="muted">This run predates the engine — rebuild it below with one click to see the S0→S5 flow.</span>
		</div>
	{/if}

	<!-- B6: the ONE action row — annotation (accept/reject), seed card
	     (export/import) and the destructive regenerate, in a single slim
	     icon-chip row (≈28px chips, 9px mono labels). Replaces both the ⑤
	     card's foot buttons and the standalone apply card. Same handlers as
	     before (onAnnotate / onExportSeed / onImportSeed / onApply) — zero
	     behavior change; the destructive edge (regenerate) stays loud. -->
	<div class="action-row">
		{#if !doc}
			<span class="action-row-hint">run first — Run S0→S5 builds the doc (export / import stay available)</span>
		{/if}
		<div class="act-group">
			<button class="act-chip" disabled={!engine}
				title={engine ? 'Accept this run (annotation → training data)' : 'Run S0→S5 first'}
				onclick={() => void onAnnotate('accept')}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 12l5 5L20 7"/></svg>accept</button>
			<button class="act-chip" disabled={!engine}
				title={engine ? 'Reject this run' : 'Run S0→S5 first'}
				onclick={() => void onAnnotate('reject')}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>reject</button>
		</div>
		<span class="act-divider" aria-hidden="true"></span>
		<div class="act-group">
			<button class="act-chip" disabled={seedWorking || !canExportSeed}
				title={canExportSeed ? 'Export the G0 entry as a shareable seed file' : 'Write the idea first'}
				onclick={() => void onExportSeed?.()}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3v10m0 0l-4-4m4 4l4-4M5 19h14"/></svg>export</button>
			<button class="act-chip" disabled={seedWorking}
				title="Import a .vmseed.json into the G0 controls"
				onclick={() => void onImportSeed?.()}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 13V3m0 0L8 7m4-4l4 4M5 19h14"/></svg>import</button>
		</div>
		<div class="act-right">
			{#if regenOpen}
				<button class="menu-backdrop" aria-hidden="true" tabindex="-1"
					onclick={() => (regenOpen = false)}></button>
			{/if}
			<button class="act-chip danger" disabled={!doc || applyWorking}
				aria-haspopup="menu" aria-expanded={regenOpen}
				title={doc ? 'Regenerate the composer pipes (destructive)' : 'Run S0→S5 first'}
				onclick={() => (regenOpen = !regenOpen)}>
				<svg viewBox="0 0 24 24" aria-hidden="true"><polyline points="22 4 22 10 16 10"/><path d="M20.5 15a8.5 8.5 0 1 1-2-9.4L22 10"/></svg>regenerate
				<svg class="act-chevron" viewBox="0 0 24 24" aria-hidden="true">{#if regenOpen}<polyline points="6 15 12 9 18 15"/>{:else}<polyline points="6 9 12 15 18 9"/>{/if}</svg>
			</button>
			{#if regenOpen && doc}
				<div class="regen-menu" role="menu" aria-label="Regenerate pipes">
					<button class="regen-item" role="menuitem"
						onclick={() => { regenOpen = false; void onApply(true); }}>
						<code class="regen-item-k danger">replace</code>
						<span>no fallback · replay v{doc.regen.version.flowVersion}</span>
					</button>
					<button class="regen-item" role="menuitem"
						onclick={() => { regenOpen = false; void onApply(false); }}>
						<code class="regen-item-k">append</code>
						<span>keep the existing {pipeCount} pipe{pipeCount !== 1 ? 's' : ''}</span>
					</button>
				</div>
			{/if}
		</div>
	</div>

	{#if feedback}
		<p class="action-feedback {feedback.tone}" role="status">{feedback.text}</p>
	{/if}

<style>
	/* Design tokens only (Template A): no new colors, hairlines, quiet.
	   Motion uses --transition-sin (additive token, design doc §6). */

	.phase0-notice {
		padding: 8px 10px;
		border: 1px dashed var(--border-color);
		font-size: 12px;
	}

	/* Section heading: quiet hairline text + the theme's accent tick, so a
	   theme switch is visible at the panel level (steel's orange vs
	   jetbrains' blue accent shows up here first). */
	.block-heading {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 12px;
		font-weight: 600;
		letter-spacing: 0.02em;
		color: var(--text-secondary);
		margin: 4px 0 2px;
	}
	.block-heading::before {
		content: '';
		flex-shrink: 0;
		width: 3px;
		height: 12px;
		border-radius: 2px;
		background: var(--accent-color);
	}
	.block-heading .muted {
		font-weight: 400;
	}
	.block-heading .muted {
		color: var(--text-muted);
		font-weight: 400;
	}
	.muted {
		color: var(--text-muted);
		font-weight: 400;
	}

	/* S1 expansion-source chip: LLM (green tint) vs template fallback
		(neutral). Design: quiet template-a, hairline, no new color families. */
	.block-heading .chip {
		display: inline-block;
		margin-left: 0.35rem;
		padding: 0.12rem 0.5rem;
		border: 1px solid var(--border-color);
		border-radius: 999px;
		font-size: 0.7rem;
		font-weight: 500;
		letter-spacing: 0.02em;
		max-width: 24rem;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		vertical-align: baseline;
		background: var(--bg-tertiary);
	}
	.chip-llm {
		color: var(--success-color, var(--text-secondary));
		border-color: color-mix(in srgb, var(--success-color, #4ade80) 45%, transparent);
		background: color-mix(in srgb, var(--success-color, #4ade80) 10%, transparent);
	}
	.chip-fallback {
		color: var(--text-muted);
	}

	.flow-error {
		color: var(--danger-color);
		background: var(--danger-bg);
		padding: 8px 10px;
		font-size: 12px;
		border-left: 2px solid var(--danger-color);
	}

	/* Transient action feedback (confirm / accept / reject / apply) so a
		click is never silent. Quiet template-a: hairline left border, tone. */
	.action-feedback {
		font-size: 12px;
		padding: 6px 10px;
		border-left: 2px solid var(--border-color);
		color: var(--text-secondary);
	}
	.action-feedback.tone-ok {
		color: var(--text-primary);
		border-left-color: var(--success-color, var(--accent-color));
	}
	.action-feedback.tone-warn {
		color: var(--text-primary);
		border-left-color: var(--warning-color, #e0a34e);
	}
	.action-feedback.tone-danger {
		color: var(--danger-color);
		border-left-color: var(--danger-color);
	}
	.action-feedback.tone-neutral {
		color: var(--text-muted);
	}

	/* ── Stages ── */
	.stage {
		display: flex;
		flex-direction: column;
		gap: 8px;
		border-top: 1px solid var(--border-color);
		padding-top: 12px;
	}
	.stage:first-of-type {
		border-top: none;
		padding-top: 0;
	}

	/* ── Phase-1 hot path (① DIRECTION · ② NOVEL · ③ STEP CHAIN) ──
	   The primary control flow is elevated into a card surface, so it reads
	   as "the thing you do first" and stays visually distinct from the
	   demoted Advanced hairline rows below it. */
	.stage.hot {
		border-top: none;
		gap: 10px;
		background: var(--bg-secondary);
		border: 1px solid var(--border-color);
		border-radius: 12px;
		padding: 14px 16px;
		box-shadow: var(--shadow-sm, none);
	}
	/* Consistent vertical rhythm between the stacked section cards: the parent
	   `.director-root` supplies the inter-card gap, so no per-card margin. */
	.stage.hot .block-heading {
		margin: 0;
	}
	.stage.hot .block-heading .muted {
		letter-spacing: 0.04em;
	}

	.novel-context {
		margin: 0;
		padding: 4px 8px;
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		color: var(--text-muted);
		border: 1px solid var(--border-color);
		border-radius: 4px;
		background: var(--bg-tertiary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	/* B8: per-scene rows (full mode) — one row per scene, its shots' prose
	   indented under it. Same text as the old joined walls, structured. */
	.novel-scenes {
		margin: 0;
		padding: 0;
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: 4px;
	}
	/* Two-tier scene card: a header row (S-id · title · shot count, right-
	   aligned), then the scene prose at full width, then the shot beats
	   with a hanging number — every tier flush-left at the same edge.
	   Replaces the old single flex strip where the prose column sat on one
	   baseline line and the beats hung off a 26px indent that aligned to
	   nothing. */
	.scene-row {
		padding: 6px 8px;
		border: 1px solid var(--border-color);
		border-radius: 4px;
		background: var(--bg-elevated);
	}
	.scene-row-head {
		display: flex;
		gap: 8px;
		align-items: baseline;
	}
	.scene-row-id {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		color: var(--accent-color, var(--text-secondary));
		min-width: 18px;
	}
	.scene-row-title {
		flex: 1;
		min-width: 0;
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.scene-row-shots {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		color: var(--text-muted);
		white-space: nowrap;
	}
	.scene-row-prose {
		margin: 6px 0 0;
		font-size: 12px;
		line-height: 1.5;
		color: var(--text-secondary);
	}
	.scene-beats {
		margin: 4px 0 0;
		padding: 0;
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: 2px;
	}
	.scene-beat {
		display: flex;
		gap: 6px;
		align-items: baseline;
		font-size: 11px;
		line-height: 1.4;
		color: var(--text-muted);
	}
	.scene-beat-num {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		min-width: 12px;
		text-align: right;
		color: var(--text-muted);
		opacity: 0.7;
	}

	.step-chain {
		margin: 0;
		padding: 0;
		list-style: none;
		display: flex;
		flex-direction: column;
		gap: 4px;
	}
	.step {
		display: grid;
		/* D3: the tally lamp is the first column (auto → collapses to the
		   8px dot); the state border-left it replaces is gone. */
		grid-template-columns: auto 72px 1fr auto auto;
		gap: 8px;
		align-items: center;
		padding: 6px 8px;
		border: 1px solid var(--border-color);
		border-radius: 4px;
	}
	/* D3 · tally lamps — step state as camera light: green PRINT (ok),
	   dim amber stub (mut), red fail. Same information the border-left
	   stripe carried, new grammar. */
	.tally {
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--border-color);
	}
	.tally.step-ok {
		background: var(--success-color, #22c55e);
		box-shadow: 0 0 6px color-mix(in srgb, var(--success-color, #22c55e) 55%, transparent);
	}
	.tally.step-mut { background: var(--warning-color, #fbbf24); opacity: 0.55; }
	.tally.step-fail {
		background: var(--danger-color, #ef4444);
		box-shadow: 0 0 6px color-mix(in srgb, var(--danger-color, #ef4444) 55%, transparent);
	}
	/* C11: the per-step "↻ re-run from here" affordance — a small icon
	   button at each ⑤ row's end. Muted at rest (hairline on hover),
	   disabled while a run is in flight. The 4th grid column is auto, so
	   it collapses to 0 when the affordance prop is absent. */
	.step-rerun {
		width: 20px;
		height: 20px;
		display: grid;
		place-items: center;
		font-size: 12px;
		line-height: 1;
		color: var(--text-secondary);
		background: transparent;
		border: 1px solid transparent;
		border-radius: 4px;
		cursor: pointer;
		padding: 0;
	}
	.step-rerun:hover:not(:disabled) {
		color: var(--text-primary);
		border-color: var(--border-color);
	}
	.step-rerun:disabled { opacity: 0.35; cursor: default; }
	/* C11 compact: the same affordance inside a step-pip (tiny, 14px). */
	.step-pip-rerun {
		width: 14px;
		height: 14px;
		display: grid;
		place-items: center;
		font-size: 11px;
		line-height: 1;
		color: var(--text-secondary);
		background: transparent;
		border: 0;
		border-radius: 3px;
		cursor: pointer;
		padding: 0;
	}
	.step-pip-rerun:hover:not(:disabled) { color: var(--text-primary); }
	.step-pip-rerun:disabled { opacity: 0.35; cursor: default; }
	.step-name, .step-src, .step-state {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
	}
	.step-src { color: var(--text-secondary); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.step-name, .step-state { color: var(--text-primary); }
	/* D3: state lives in the tally lamp now — the border-left stripes are
	   retired (ok / mut / fail map 1:1 to the lamp colors above). */

	/* D2 · slate take line — the ⑤ heading's run meta reads as slate cells:
	   TAKE hero numeral · frames/runtime · doc chip · RETAKE stamp. */
	.slate-cells {
		display: inline-flex;
		align-items: center;
		gap: 10px;
		margin-left: 4px;
		min-width: 0;
	}
	.slate-take {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		letter-spacing: 0.14em;
		color: var(--text-muted);
	}
	.slate-take b {
		font-size: 17px;
		font-weight: 700;
		letter-spacing: 0.02em;
		color: var(--accent-color);
		margin-left: 4px;
	}
	.slate-cell {
		font-family: var(--font-mono, monospace);
		font-size: 9.5px;
		color: var(--text-secondary);
		border-left: 1px solid var(--border-color);
		padding-left: 10px;
		white-space: nowrap;
	}
	.slate-doc {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		color: var(--text-muted);
		border: 1px solid var(--border-color);
		border-radius: 4px;
		padding: 2px 6px;
	}
	.slate-retake {
		font-family: var(--font-mono, monospace);
		font-size: 8.5px;
		font-weight: 700;
		letter-spacing: 0.1em;
		color: var(--accent-color);
		border: 1.5px solid color-mix(in srgb, var(--accent-color) 55%, transparent);
		border-radius: 3px;
		padding: 2px 6px;
		transform: rotate(-2deg);
	}

	/* D4 · leader ring — a film-leader countdown sweep for the run in
	   flight. One revolution ≈ 1.6s; reduced-motion users get a static
	   three-quarter ring (still reads as "in flight"). */
	.leader-ring {
		width: 22px;
		height: 22px;
		flex: none;
		border-radius: 50%;
		background: conic-gradient(var(--accent-color) 0 270deg, transparent 270deg 360deg);
		-webkit-mask: radial-gradient(circle, transparent 52%, #000 54%);
		mask: radial-gradient(circle, transparent 52%, #000 54%);
		animation: leader-sweep 1.6s linear infinite;
	}
	@keyframes leader-sweep {
		to { transform: rotate(360deg); }
	}
	@media (prefers-reduced-motion: reduce) {
		.leader-ring { animation: none; }
	}

	/* B6: the single slim action row — icon chips (≈28px, 9px mono label,
	   hairline border). The destructive edge is the regenerate chip (danger
	   color family) with an up-opening replace/append menu. Template A: no
	   new color families — accent / danger / hairlines only. */
	.action-row {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 8px 12px;
		border: 1px solid var(--border-color);
		border-radius: 10px;
		background: var(--bg-secondary);
		position: relative;
	}
	.action-row-hint {
		font-size: 11px;
		color: var(--text-muted);
	}
	.act-group {
		display: flex;
		gap: 6px;
	}
	.act-divider {
		width: 1px;
		height: 18px;
		background: var(--border-color);
	}
	.act-right {
		margin-left: auto;
		position: relative;
		display: flex;
		align-items: center;
	}
	.act-chip {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		height: 28px;
		padding: 0 10px;
		border: 1px solid var(--border-color);
		border-radius: 6px;
		background: var(--bg-elevated);
		color: var(--text-primary);
		font: 500 9px var(--font-mono, monospace);
		letter-spacing: 0.02em;
		cursor: pointer;
		transition: border-color var(--transition-fast, 0.15s ease);
	}
	.act-chip svg {
		width: 13px;
		height: 13px;
		flex: none;
		stroke: currentColor;
		fill: none;
		stroke-width: 2;
		stroke-linecap: round;
		stroke-linejoin: round;
	}
	.act-chip:hover:not(:disabled) {
		border-color: var(--accent-color);
	}
	.act-chip:focus-visible {
		outline: none;
		box-shadow: 0 0 0 3px var(--accent-bg, rgba(89, 181, 255, 0.25));
	}
	.act-chip:disabled {
		opacity: 0.45;
		cursor: not-allowed;
	}
	.act-chip.danger {
		color: var(--danger-color);
		border-color: color-mix(in srgb, var(--danger-color) 50%, var(--border-color));
		background: var(--danger-bg, transparent);
	}
	.act-chip.danger:hover:not(:disabled) {
		border-color: var(--danger-color);
	}
	.act-chevron {
		width: 9px;
		height: 9px;
	}
	.menu-backdrop {
		position: fixed;
		inset: 0;
		z-index: 40;
		border: 0;
		padding: 0;
		background: transparent;
		cursor: default;
	}
	.regen-menu {
		position: absolute;
		bottom: 36px;
		right: 0;
		z-index: 41;
		width: 300px;
		display: flex;
		flex-direction: column;
		background: var(--bg-elevated);
		border: 1px solid var(--border-light, var(--border-color));
		border-radius: 8px;
		box-shadow: 0 -8px 24px rgba(0, 0, 0, 0.35);
		overflow: hidden;
	}
	.regen-item {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 8px 12px;
		border: 0;
		border-top: 1px solid var(--border-color);
		background: transparent;
		color: var(--text-secondary);
		font-size: 11px;
		text-align: left;
		cursor: pointer;
	}
	.regen-item:first-child {
		border-top: 0;
	}
	.regen-item:hover {
		background: var(--bg-hover, var(--bg-tertiary));
	}
	.regen-item-k {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		min-width: 52px;
	}
	.regen-item-k.danger {
		color: var(--danger-color);
	}

	/* ── ① DIRECTION head: the idea label + the always-available Run CTA.
	   The block below it never auto-collapses while a run is in flight —
	   the Run button is the primary trigger; the secondary trigger (◉)
	   lives inside the TextBlock. */
	.dir-direction-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
	}
	.dir-direction-actions {
		display: flex;
		align-items: center;
		gap: 8px;
		flex-wrap: wrap;
	}
	.dir-run {
		white-space: nowrap;
	}

	/* ── Extracted pipe-prompt block (visible + editable, not clipboard-only) ── */
	.extracted-prompt {
		border: 1px solid var(--border-color);
		border-radius: 8px;
		background: var(--bg-tertiary);
		overflow: hidden;
	}
	.extracted-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 6px 10px;
		border-bottom: 1px solid var(--border-color);
		background: var(--bg-elevated);
	}
	.extracted-head .k {
		color: var(--text-muted);
		font-size: 11px;
		font-weight: 600;
		letter-spacing: 0.05em;
		text-transform: uppercase;
	}
	.extracted-actions {
		display: flex;
		gap: 6px;
	}
	.extracted-text {
		display: block;
		width: 100%;
		box-sizing: border-box;
		margin: 0;
		padding: 8px 10px;
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		line-height: 1.5;
		border: none;
		outline: none;
		resize: vertical;
		min-height: 96px;
		background: transparent;
		color: var(--text-primary);
	}

	/* ── Run + destructive apply ── */
	.btn {
		font: inherit;
		font-size: 12px;
		font-weight: 500;
		color: var(--text-primary);
		background: var(--bg-elevated);
		border: 1px solid var(--border-color);
		border-radius: 6px;
		padding: 6px 12px;
		cursor: pointer;
		display: inline-flex;
		align-items: center;
		gap: 8px;
		transition: border-color var(--transition-fast, 0.15s ease),
			background var(--transition-fast, 0.15s ease),
			box-shadow var(--transition-fast, 0.15s ease);
	}
	.btn:hover:not(:disabled) {
		border-color: var(--accent-color);
	}
	.btn:focus-visible {
		outline: none;
		box-shadow: 0 0 0 3px var(--accent-bg, rgba(89, 181, 255, 0.25));
	}
	.btn:disabled {
		opacity: 0.45;
		cursor: not-allowed;
	}
	.btn.primary {
		background: var(--accent-color);
		color: var(--text-inverse);
		border-color: transparent;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.22), inset -1px -1px 0 rgba(0, 0, 0, 0.35);
	}
	.btn.primary:hover:not(:disabled) {
		background: var(--accent-hover, var(--accent-color));
		border-color: transparent;
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.3), inset -1px -1px 0 rgba(0, 0, 0, 0.35);
	}
	.btn.danger {
		color: var(--danger-color);
		border-color: color-mix(in srgb, var(--danger-color) 50%, var(--border-color));
		background: var(--danger-bg, transparent);
	}
	.btn.danger:hover:not(:disabled) {
		border-color: var(--danger-color);
		background: var(--danger-bg, var(--bg-hover));
	}
	.hint {
		color: var(--text-muted);
		font-size: 11px;
	}

	/* Respect the user's motion preference: drop the sine tweens, keep the
	   state changes instant (design doc §6 motion is additive, not load-bearing). */
	@media (prefers-reduced-motion: reduce) {
		* {
			transition-duration: 0.001ms !important;
			transition-timing-function: linear !important;
		}
	}

	/* ── Compact mode (visual-only density switch on ① DIRECTION) ──
	   No new color families: every compact primitive reuses the existing
	   stage-card / chip / lane tokens. The toggle is a quiet icon-button;
	   the compact forms are the FULL panels rendered denser, never a
	   second data source. */
	.compact-toggle {
		min-width: 92px;
		justify-content: center;
	}
	.compact-toggle[aria-pressed='true'] {
		border-color: var(--accent-color);
		background: var(--accent-bg, color-mix(in srgb, var(--accent-color) 10%, transparent));
	}

	/* ② compact: the G0 grid folds to one summary line (click = expand in
	   place, via the parent's compactParamsOpen flag). */
	.g0-summary {
		font: inherit;
		display: flex;
		align-items: baseline;
		gap: 8px;
		width: 100%;
		padding: 10px 12px;
		border: 1px solid var(--border-color);
		border-radius: 8px;
		background: var(--bg-secondary);
		color: var(--text-primary);
		cursor: pointer;
		text-align: left;
		transition: border-color var(--transition-fast, 0.15s ease);
	}
	.g0-summary:hover:not(:disabled) {
		border-color: var(--accent-color);
	}
	.g0-summary-label {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		letter-spacing: 0.05em;
		text-transform: uppercase;
		color: var(--text-muted);
		flex: none;
	}
	.g0-summary-text {
		font-size: 12px;
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-width: 0;
	}
	.g0-summary-caret {
		margin-left: auto;
		font-size: 11px;
		color: var(--text-muted);
		flex: none;
	}

	/* ④ compact: the scene strip. One card per scene, wrapping; the
	   hand-off chip (Stage-2 connectivity line) is quiet so it reads as
   a cue, not the story. */
	.novel-totals {
		margin-left: 6px;
		font-size: 11px;
		letter-spacing: 0;
	}
	/* Story-flow pacing bar: a proportional segment per scene (flex-grow =
	   shot count) so the film's temporal shape reads BEFORE the cards.
	   Quiet: bg-tertiary fill + the accent on the active (first) segment. */
	.story-flow {
		display: flex;
		gap: 3px;
		height: 10px;
		margin-bottom: 2px;
	}
	.story-flow-seg {
		display: block;
		border-radius: 3px;
		background: var(--bg-tertiary, rgba(128, 128, 128, 0.15));
		overflow: hidden;
		position: relative;
		min-width: 14px;
	}
	.story-flow-seg:hover {
		background: var(--accent-bg, color-mix(in srgb, var(--accent-color) 18%, transparent));
	}
	.story-flow-label {
		position: absolute;
		left: 4px;
		top: 50%;
		transform: translateY(-50%);
		font-family: var(--font-mono, monospace);
		font-size: 7px;
		line-height: 1;
		color: var(--text-muted);
		pointer-events: none;
	}
	.scene-strip {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.scene-card {
		flex: 1 1 180px;
		max-width: 260px;
		border: 1px solid var(--border-color);
		border-radius: 8px;
		background: var(--bg-elevated);
		padding: 8px 10px;
		display: flex;
		flex-direction: column;
		gap: 4px;
		min-width: 0;
	}
	.scene-card-head {
		display: flex;
		align-items: baseline;
		gap: 6px;
		min-width: 0;
	}
	.scene-card-id {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		color: var(--accent-color, var(--text-secondary));
		flex: none;
	}
	.scene-card-title {
		font-size: 12px;
		font-weight: 600;
		color: var(--text-primary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		min-width: 0;
	}
	.scene-card-prose {
		margin: 0;
		font-size: 11px;
		line-height: 1.45;
		color: var(--text-secondary);
		/* Two-line clamp: the strip is a GLANCE surface; the full prose
	   stays one click away in the full-mode rows / the scene's own data. */
		display: -webkit-box;
		line-clamp: 2;
		-webkit-line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}
	.scene-card-meta {
		display: flex;
		flex-wrap: wrap;
		gap: 4px 10px;
		font-size: 11px;
		color: var(--text-muted);
		font-family: var(--font-mono, monospace);
	}
	.scene-card-handoff {
		color: var(--text-secondary);
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 100%;
	}

	/* ⑤ compact: the status rail — one row of step pips, same data as the
	   vertical step rows, half the height. Pips carry the state color via
   the existing step-* left-border tokens (re-purposed as a top tick). */
	.compact-stage {
		gap: 6px;
		padding: 10px 12px;
	}
	/* The ⑤ heading's run-duration cue (compact mode): the full step rows
	   carry "the run happened, and it took N" — in compact the heading does. */
	.run-duration {
		font-family: var(--font-mono, monospace);
		letter-spacing: 0;
	}
	.step-rail {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
	}
	.step-pip {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 4px 8px;
		border: 1px solid var(--border-color);
		border-top: 2px solid var(--border-color);
		border-radius: 5px;
		background: var(--bg-elevated);
		min-width: 0;
	}
	/* D3: the pip's state lives in its tally lamp — the border-top color
	   stripes are retired (same ok/mut/fail mapping as the full rows). */
	.step-pip .tally { width: 7px; height: 7px; }
	.step-pip-name {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		font-weight: 600;
		color: var(--text-primary);
	}
	.step-pip-state {
		font-family: var(--font-mono, monospace);
		font-size: 11px;
		color: var(--text-muted);
	}
	.step-pip.step-fail .step-pip-state { color: var(--danger-color, #ef4444); }

	/* D5 · script-page grammar — the novel reads as a screenplay page:
	   slugline titles (mono, uppercase), a reading-column prose measure,
	   marginalia beat ticks, and a REV stamp carrying the doc version.
	   Applies to BOTH the full-mode scene rows and the compact cards. */
	.scene-row-title,
	.scene-card-title {
		font-family: var(--font-mono, monospace);
		font-size: 11.5px;
		text-transform: uppercase;
		letter-spacing: 0.06em;
	}
	.scene-row-prose,
	.scene-card-prose {
		line-height: 1.7;
		max-width: 68ch;
	}
	.scene-beat-num {
		display: inline-flex;
		flex-direction: column;
		align-items: flex-end;
		gap: 2px;
		color: var(--accent-color, var(--text-secondary));
		opacity: 0.9;
	}
	.scene-beat-num::after {
		content: '';
		width: 10px;
		height: 1.5px;
		border-radius: 1px;
		background: linear-gradient(90deg, var(--accent-color), transparent);
	}
	.rev-stamp {
		margin-left: auto;
		flex: none;
		font-family: var(--font-mono, monospace);
		font-size: 8.5px;
		font-weight: 700;
		letter-spacing: 0.12em;
		color: var(--accent-color);
		border: 1.5px solid color-mix(in srgb, var(--accent-color) 55%, transparent);
		border-radius: 3px;
		padding: 2px 6px;
		transform: rotate(-2deg);
	}
</style>
