<script lang="ts">
	import type { ModelSpec, Orientation, PipeRow, ResolutionPreset, SessionData } from '$types';
	import { APP_CONSTANTS } from '$constants';
	import { flashToast } from '$lib/flashToast';
	import { getSettings } from '$lib/settings/store';
	import { unlockVerified, verificationGlyph } from '$lib/settings/guards';
	import { modelsFor, getPreset, resolveSpecs, capabilityNote } from '$lib/settings';
	import { pipePrechecks, secondsPreview, type PipeConflict } from '$lib/settings';
	import type { PipeParamOverride, RunStats } from '$lib/composerStore/sessionGeneration';
	import { masterState, setMaster } from '$lib/sessionMasters';
	import type { ModelSelection } from './GenerateModal.svelte';
	import { effectiveTargetDims, targetDimsLabel } from '$types';
	import { availableResolutionsForModel } from '$lib/settings/mediaMode';
	import { frameGridForModel, fitFramesToGrid, getMaxFrames, FRAME_GRID_WARNING } from '$lib/frameMath';
	import { reflowFrameGrid } from '$lib/composerStore';
	import '../composer-modal.css';

	export interface SessionGenerateStats {
		fps: number;
		resolution: ResolutionPreset;
		orientation: Orientation;
	}

	/** Inline icons — no icon dependency in the app. */
	const CHECK_ICON = `<svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M3 8.5 6.5 12 13 4.5"/></svg>`;

	let {
		open = $bindable(false),
		session,
		pipes,
		onConfirm,
		/** Store-level setters used ONLY when "apply to session" is ticked —
		 *  the canonical persistence path (updateFPS / updateResolution / …). */
		onFpsChange,
		onFpsRationalChange,
		onResolutionChange,
		onOrientationChange,
	} = $props<{
		open: boolean;
		session: SessionData;
		pipes: PipeRow[];
		onConfirm: (
			models: ModelSelection,
			seed: number | null,
			policy: 'stop' | 'continue',
			autoCompose: boolean,
			stats: SessionGenerateStats,
			runStats: RunStats | null,
			pipeParams: Record<string, PipeParamOverride> | null,
			forceLastFrames: Record<string, boolean> | null,
			trimBoundary: Record<string, boolean> | null,
		) => Promise<void> | void;
		onFpsChange?: (fps: number) => void;
		/** T5.4.1a.1: persist the CANONICAL Cut timebase as an exact rational
		 *  pair (num, den). The fractional options (29.97 / 23.976) live in
		 *  THIS setter, separate from the whole-number run-scoped `fps`. */
		onFpsRationalChange?: (num: number, den: number) => void;
		onResolutionChange?: (res: string) => void;
		onOrientationChange?: (o: string) => void;
	}>();

	let policy = $state<'stop' | 'continue'>('stop');
	let autoCompose = $state(true);
	/** Per-pipe "force first keyframe" toggles, keyed by pipe id. Shown ONLY
	 *  on pipes that sit after the group's first pipe (they can catch the
	 *  previous pipe's last frame), run in keyframe mode, AND already own a
	 *  settled slot-1 keyframe. Ticked → this pipe's settled slot-1 is
	 *  overwritten by the previous pipe's last frame during the run. Pipes
	 *  WITHOUT a settled slot-1 are always auto-filled (no toggle needed).
	 *  The decision is per pipe, never a single global switch. */
	let forceLastFramesLocal = $state<Record<string, boolean>>({});
	let trimBoundaryLocal = $state<Record<string, boolean>>({});
	let busy = $state(false);
	/** When ticked, confirm additionally persists the edits to the session
	 *  (store setters). Default OFF: edits are run-scoped only. */
	let applyToSession = $state(false);

	// ── Run-local stats (seeded from the open session; NEVER written back
	//    until Confirm with applyToSession ticked) ──
	// svelte-ignore state_referenced_locally — intentional: seed from session, sync via effect
	let fps = $state(session.fps);
	// svelte-ignore state_referenced_locally — intentional: seed from session, sync via effect
	let resolution = $state<ResolutionPreset>(session.resolution);
	// svelte-ignore state_referenced_locally — intentional: seed from session, sync via effect
	let orientation = $state<Orientation>(session.orientation);
	// T5.4.1a.1: the CUT timebase, seeded as an EXACT rational pair from the
	// session's canonical `fpsNum/fpsDen` (legacy sessions → `fps/1`). This is
	// the timeline coordinate; it never flows into the whole-number engine
	// `fps` above. Seeded run-local, persisted only on Confirm + apply-to-
	// session through the dedicated `onFpsRationalChange` setter.
	// svelte-ignore state_referenced_locally — intentional: seed from session, re-sync via the $effect below
	let timebase = $state({
		num: session.fpsNum ?? session.fps,
		den: session.fpsDen ?? 1,
	});
	// Which preset option (by its label) the current pair maps to; 'custom'
	// when the session carries a pair that no preset exactly matches.
	const timebaseSel = $derived(
		(() => {
			const hit = APP_CONSTANTS.fpsRationals.find(
				(o) => o.num === timebase.num && o.den === timebase.den,
			);
			return hit ? hit.label : 'custom';
		})(),
	);
	$effect(() => {
		if (!open) return;
		fps = session.fps;
		resolution = session.resolution;
		orientation = session.orientation;
		timebase = { num: session.fpsNum ?? session.fps, den: session.fpsDen ?? 1 };
		applyToSession = false;
	});
	const stats: SessionGenerateStats = $derived({ fps, resolution, orientation });

	function handleTimebase(e: Event) {
		const label = (e.target as HTMLSelectElement).value;
		if (label === 'custom') return; // a custom pair is only ever set programmatically
		const opt = APP_CONSTANTS.fpsRationals.find((o) => o.label === label);
		if (opt) timebase = { num: opt.num, den: opt.den };
	}

	// The run-scoped diff: only fields that actually differ from the session
	// value ride the wire (the backend builds the EngineInput from the
	// composer row when a field is absent).
	const runStats: RunStats = $derived.by(() => {
		const out: RunStats = {};
		if (fps !== session.fps) out.fps = fps;
		if (resolution !== session.resolution) out.resolution = resolution;
		if (orientation !== session.orientation) out.orientation = orientation;
		return out;
	});

	// ── Per-pipe "force first keyframe" (re-snap) — offered on every INTERIOR
	//    keyframe-mode pipe (not the group's first, and not reference-mode,
	//    which doesn't consume slot-1). Ticked → this pipe's first keyframe is
	//    (re)snap'd from the previous pipe's last frame: an EMPTY slot-1 gets
	//    created, a SETTLED one gets overwritten (the backend
	//    `upsert_slot1_image` does both). A pipe with no first kf is auto-filled
	//    by the catch regardless; the tick makes that explicit / forces the
	//    rewrite. Defaults to OFF. ──
	/** Pipes eligible for the per-pipe force toggle: interior + keyframe mode.
	 *  No settled-state gate — an empty first kf (like a pipe that has none
	 *  yet) is exactly where the user wants to pull the snapped cut in, so the
	 *  checkbox is shown on it too. */
	const forceEligible = $derived(
		new Set<string>(
			pipes
				.slice(1)
				.filter((p: PipeRow) => p.mediaMode !== 'reference')
				.map((p: PipeRow) => p.id),
		),
	);
	/** The diff the wire carries: only eligible pipes that are ticked. */
	const forceLastFrames: Record<string, boolean> = $derived.by(() => {
		const out: Record<string, boolean> = {};
		for (const [id, on] of Object.entries(forceLastFramesLocal)) {
			if (on && forceEligible.has(id)) out[id] = true;
		}
		return out;
	});
	$effect(() => {
		if (!open) return;
		forceLastFramesLocal = {};
		trimBoundaryLocal = {};
	});

	// ── Per-pipe "experimental compose pipes" boundary-trim (run-scoped).
	//    Offered on every INTERIOR pipe (the group's first pipe is never
	//    trimmed — nothing precedes it) and only when the master gate
	//    settings.experimental.composePipes is ON. Ticked → the session-video
	//    auto-compose drops BOUNDARY_TRIM_FRAMES (one 8n+1 interval) off that
	//    pipe's clip head so the splice lands in stable content. Run-scoped
	//    only: it rides the wire (StartSessionGenerationInput.trim_boundary),
	//    never written back to the session row by this modal. ──
	const composeGateOn = $derived(getSettings().experimental?.composePipes === true);
	const trimEligible = $derived(new Set<string>(pipes.slice(1).map((p: PipeRow) => p.id)));
	const trimBoundary: Record<string, boolean> = $derived.by(() => {
		const out: Record<string, boolean> = {};
		if (!composeGateOn) return out;
		for (const [id, on] of Object.entries(trimBoundaryLocal)) {
			if (on && trimEligible.has(id)) out[id] = true;
		}
		return out;
	});

	// ── Master toggles (bug batch nov19, item 9): check/uncheck ALL eligible
	//    pipes at once. Pure bulk edits of the same run-local state — the
	//    per-pipe diff maps and the wire are unchanged. ──
	const forceMaster = $derived(masterState(forceEligible, forceLastFramesLocal));
	const trimMaster = $derived(masterState(trimEligible, trimBoundaryLocal));
	function toggleForceAll(e: Event) {
		const on = (e.target as HTMLInputElement).checked;
		forceLastFramesLocal = setMaster(forceEligible, forceLastFramesLocal, on);
	}
	function toggleTrimAll(e: Event) {
		const on = (e.target as HTMLInputElement).checked;
		trimBoundaryLocal = setMaster(trimEligible, trimBoundaryLocal, on);
	}

	// 0012: session target size label + crop-method label + the compose
	// re-encode badge. `none` crop resolves to center for mixed-size sets, so
	// the badge reflects whether the session actually needs a re-encode pass.
	const targetLabel = $derived.by(() => {
		return targetDimsLabel(
			(resolution ?? session.resolution) as ResolutionPreset,
			(orientation ?? session.orientation) as Orientation,
			session.customWidth,
			session.customHeight,
		);
	});
	const cropModeActive: string = $derived(session.cropMode ?? 'center');
	const cropLabel = $derived.by(() => {
		switch (cropModeActive) {
			case 'fit': return 'Fit (letterbox)';
			case 'top': return 'Top crop';
			case 'bottom': return 'Bottom crop';
			case 'exact': return 'Exact';
			case 'none': return 'Auto (center if mixed)';
			default: return 'Center crop';
		}
	});
	// A re-encode happens when trim is active OR a non-none crop is set (the
	// lossless gate skips copy in either case).
	const anyTrimOn = $derived(Object.keys(trimBoundary).length > 0);
	const reencodeBadge = $derived(
		anyTrimOn && cropModeActive !== 'none'
			? 're-encode (trim + crop)'
			: anyTrimOn
				? 're-encode (trim)'
				: cropModeActive !== 'none'
					? 're-encode (size norm)'
					: null,
	);

	// ── Per-run model override (same pattern as GenerateModal) ──
	let imageModel = $state('');
	let videoModel = $state('');
	let imageModels = $state<ModelSpec[]>([]);
	let videoModels = $state<ModelSpec[]>([]);
	// Owner tick lists, captured from the live settings in the same effect
	// that rebuilds the model arrays — the glyph helper is a PURE function of
	// (spec, verified), never a `getSettings()` call inside the template.
	let imageVerified = $state<readonly string[] | undefined>(undefined);
	let videoVerified = $state<readonly string[] | undefined>(undefined);
	let seed = $state<number | null>(null);
	const selectedVideoModel = $derived(videoModels.find((m) => m.id === videoModel) ?? null);
	// Frame-grid drift across the WHOLE session: the warning appears only
	// when the picked model's grid would change at least one pipe's length.
	const gridChangeCount = $derived.by(() => {
		const grid = frameGridForModel(videoModel);
		const max = getMaxFrames(session?.resolution ?? '720p');
		return pipes.reduce(
			(n: number, p: PipeRow) => n + (fitFramesToGrid(p.lengthFrames, grid, max) !== p.lengthFrames ? 1 : 0),
			0,
		);
	});
	// 0012: offer only the resolution presets the active video model can emit.
	const resOptions = $derived(
		availableResolutionsForModel(selectedVideoModel, resolution),
	);

	// Reseed at most once per distinct model/preset config. The self-heal
	// check below READS the model arrays + models, and a plain run reassigns
	// those $state arrays on every pass — Svelte re-invalidates this very
	// effect until it aborts with `effect_update_depth_exceeded` (the
	// "frozen window / modal never appears" symptom). The key guard makes
	// re-runs no-ops; as a bonus the user's own select picks no longer snap
	// back to the settings default.
	let modelSeedKey = $state<string | null>(null);
	$effect(() => {
		if (!open) return;
		const s = getSettings();
		// Snapshot the owner tick lists for the display-only glyphs. The
		// effect re-runs whenever these change (they are in the seed key).
		imageVerified = s.providers.image.verified;
		videoVerified = s.providers.video.verified;
		// The verified id lists are part of the seed signature: a tick/untick
		// while the modal is open must refresh the unlocked model arrays —
		// otherwise the select keeps a stale (un)locked set.
		const key = [
			s.providers.image.model, s.providers.video.model,
			s.providers.image.preset, s.providers.video.preset,
			(s.providers.image.verified ?? []).join(','),
			(s.providers.video.verified ?? []).join(','),
		].join('|');
		if (modelSeedKey === key) return;
		modelSeedKey = key;
		imageModel = s.providers.image.model;
		videoModel = s.providers.video.model;
		const ip = getPreset(s.providers.image.preset);
		const vp = getPreset(s.providers.video.preset);
		imageModels = (ip ? modelsFor(ip, 'image') : [])
			.filter((m: ModelSpec) => !m.readOnly && !m.obsolete)
			.map((m) => unlockVerified(m, s.providers.image.verified));
		videoModels = (vp ? modelsFor(vp, 'video') : [])
			.filter((m: ModelSpec) => !m.readOnly && !m.obsolete)
			.map((m) => unlockVerified(m, s.providers.video.verified));
		// Self-heal: a saved default that is no longer selectable (read-only /
		// unknown) must not leave the select empty — fall back to the first
		// generable model of the kind.
		if (!imageModels.some((m) => m.id === imageModel)) imageModel = imageModels.find((m) => !m.pending)?.id ?? imageModel;
		if (!videoModels.some((m) => m.id === videoModel)) videoModel = videoModels.find((m) => !m.pending)?.id ?? videoModel;
		if (s.generationDefaults.alwaysNewSeed) seed = Math.floor(Math.random() * 100000);
	});

	const pair = $derived(resolveSpecs(imageModel, videoModel));

	// Per-pipe pre-checks against the CURRENT model picks (live, like GenerateModal).
	const rows = $derived(
		pipes.map((pipe: PipeRow) => ({
			pipe,
			conflicts: pipePrechecks(pipe, session, pair.image?.spec ?? null, pair.video?.spec ?? null),
		})) as Array<{ pipe: PipeRow; conflicts: PipeConflict[] }>,
	);
	const allConflicts = $derived(rows.flatMap((r) => r.conflicts));

	// A frames/seconds hint for the selected video model (clamped to its limits).
	const secHint = $derived.by(() => {
		const spec = selectedVideoModel;
		if (!spec || spec.requestFormat !== 'video-job-seconds') return null;
		const longest = pipes.reduce((acc: number, p: PipeRow) => Math.max(acc, p.lengthFrames ?? 0), 0);
		if (!longest) return null;
		return secondsPreview({ lengthFrames: longest } as PipeRow, session, spec);
	});

	// Block confirm only when the policy is 'stop' AND a conflict exists;
	// 'continue' policy flags conflicts but still allows the run to start.
	const canStart = $derived(
		pipes.length > 0 && (policy === 'continue' || allConflicts.length === 0),
	);

	const hasStatsEdits = $derived(
		runStats.fps !== undefined || runStats.resolution !== undefined || runStats.orientation !== undefined,
	);

	function handleFps(e: Event) {
		const next = Number((e.target as HTMLSelectElement).value);
		if (Number.isFinite(next)) fps = next;
	}
	function handleResolution(e: Event) {
		resolution = (e.target as HTMLSelectElement).value as ResolutionPreset;
	}
	function handleOrientation(e: Event) {
		orientation = (e.target as HTMLSelectElement).value as Orientation;
	}

	function statusClass(status: string): string {
		switch (status) {
			case 'done':
				return 'gen-status-chip done';
			case 'error':
				return 'gen-status-chip error';
			case 'cancelled':
			case 'rate-limited':
				return 'gen-status-chip cancelled';
			case 'running':
			case 'generating':
				return 'gen-status-chip running';
			default:
				return 'gen-status-chip';
		}
	}

	async function confirm() {
		if (busy || !canStart) return;
		busy = true;
		try {
			// Model-change reflow: re-fit EVERY session to the picked model's
			// grid before the session-generation command reads the timelines.
			if (gridChangeCount > 0) await reflowFrameGrid(videoModel);
			// "Apply to session": persist the run-local edits through the
			// canonical store path (the session row is updated + saved),
			// so the modal's values and the session's values agree after
			// the run. Run-scoped (toggle off): the session stays untouched.
			if (applyToSession) {
				if (runStats.fps !== undefined) onFpsChange?.(fps);
				if (runStats.resolution !== undefined) onResolutionChange?.(resolution);
				if (runStats.orientation !== undefined) onOrientationChange?.(orientation);
				// T5.4.1a.1: persist the exact CUT timebase pair only when it
				// actually differs from the session's stored pair, so a legacy
				// session that was never given a fractional rate is not rewritten
				// with a redundant `fps/1` pair (keep legacy rows byte-stable).
				const sessionNum = session.fpsNum ?? session.fps;
				const sessionDen = session.fpsDen ?? 1;
				if (timebase.num !== sessionNum || timebase.den !== sessionDen) {
					onFpsRationalChange?.(timebase.num, timebase.den);
				}
			}
			await onConfirm({ imageModel, videoModel }, seed, policy, autoCompose, stats,
				Object.keys(runStats).length > 0 ? runStats : null,
				null,
				Object.keys(forceLastFrames).length > 0 ? forceLastFrames : null,
				Object.keys(trimBoundary).length > 0 ? trimBoundary : null);
		} catch (e) {
			flashToast(e instanceof Error ? e.message : String(e), 'error');
		} finally {
			busy = false;
		}
	}
</script>

{#if open}
	<div class="modal-overlay" onclick={() => (open = false)} role="presentation">
		<div class="modal sg-modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') open = false; }} role="dialog" aria-modal="true" tabindex="-1">
			<div class="modal-header">
				<h3>{APP_CONSTANTS.strings.sessionGenerate}</h3>
				<span class="modal-sub">{APP_CONSTANTS.strings.sessionGenerateHint} · {session.name}</span>
			</div>
			<div class="modal-body sg-body">
				<!-- ── Two-pane body: scrollable pipes (left) + run controls (right). ── -->
				<div class="sg-split">
					<div class="sg-pane sg-pipes">
						<span class="gen-section-title">{APP_CONSTANTS.strings.sessionPipes} · {rows.length}</span>
						<!-- Item 9: master check-all controls above the pipe list. -->
						{#if forceEligible.size > 0 || (composeGateOn && trimEligible.size > 0)}
							<div class="sg-masters">
								{#if forceEligible.size > 0}
									<label class="gen-check sg-master" title={APP_CONSTANTS.strings.sessionPipeForceLastFrameHint}>
										<input type="checkbox" checked={forceMaster.all} indeterminate={forceMaster.mixed}
											onchange={toggleForceAll} />
										<span>{APP_CONSTANTS.strings.sessionForceAll}</span>
									</label>
								{/if}
								{#if composeGateOn && trimEligible.size > 0}
									<label class="gen-check sg-master" title={APP_CONSTANTS.strings.sessionTrimAllHint}>
										<input type="checkbox" checked={trimMaster.all} indeterminate={trimMaster.mixed}
											onchange={toggleTrimAll} />
										<span>{APP_CONSTANTS.strings.sessionTrimAll}</span>
									</label>
								{/if}
							</div>
						{/if}
						<div class="gen-pipe-list">
							{#each rows as row, i (row.pipe.id)}
								<div class="gen-pipe-row">
									<span class="gen-pipe-index" aria-hidden="true">{i + 1}</span>
									<span class="gen-pipe-name">{row.pipe.name}</span>
									<span class="gen-chips"><span>{row.pipe.lengthFrames}f</span></span>
									{#if forceEligible.has(row.pipe.id)}
										<label class="gen-check sg-force" title={APP_CONSTANTS.strings.sessionPipeForceLastFrameHint}>
											<input type="checkbox" checked={!!forceLastFramesLocal[row.pipe.id]}
												onchange={(e) => (forceLastFramesLocal = { ...forceLastFramesLocal, [row.pipe.id]: (e.target as HTMLInputElement).checked })} />
											<span class="sg-force-label">{APP_CONSTANTS.strings.sessionPipeForceLastFrame}</span>
										</label>
									{/if}
									{#if composeGateOn && trimEligible.has(row.pipe.id)}
										<label class="gen-check sg-trim" title="Experimental: drop one 8n+1 keyframe interval off this pipe's clip head so the session-video splice lands in stable content (off = classic lossless back-to-back splice)">
											<input type="checkbox" checked={!!trimBoundaryLocal[row.pipe.id]}
												onchange={(e) => (trimBoundaryLocal = { ...trimBoundaryLocal, [row.pipe.id]: (e.target as HTMLInputElement).checked })} />
											<span class="sg-trim-label">Trim 8f boundary</span>
										</label>
									{/if}
									{#if row.conflicts.length}
										<span class={statusClass('error')}>{row.conflicts[0].message}</span>
								{:else}
									<span class="sg-ready">{@html CHECK_ICON}{APP_CONSTANTS.strings.sessionReady}</span>
								{/if}
								</div>
							{/each}
						</div>
					</div>

					<div class="sg-pane sg-controls">
						<!-- ── Models (per-run override, seeded from global settings) ── -->
						<span class="gen-section-title">{APP_CONSTANTS.strings.sessionModels}</span>
						<div class="gen-grid">
							<div class="gen-fieldrow">
								<label for="sg-image-model">Image model</label>
								<select id="sg-image-model" value={imageModel} onchange={(e) => (imageModel = e.currentTarget.value)}>
									{#each imageModels as m (m.id)}
										{@const glyph = verificationGlyph(m, imageVerified)}
										<option value={m.id} disabled={m.pending}>{glyph ? `${glyph} ` : ''}{m.label ?? m.id}{m.pending ? (m.id === imageModel ? ' (details pending - selected, unverified)' : ' (details pending)') : ''}{capabilityNote(m) ? ` (${capabilityNote(m)})` : ''}</option>
									{/each}
									{#if imageModel && !imageModels.some((m) => m.id === imageModel)}
										<!-- Free-form preset: the Settings-typed model id (not in the catalog) — owner-typed = verified by construction -->
										<option value={imageModel}>✓ {imageModel} (custom)</option>
									{/if}
								</select>
							</div>
							<div class="gen-fieldrow">
								<label for="sg-video-model">Video model</label>
								<select id="sg-video-model" value={videoModel} onchange={(e) => (videoModel = e.currentTarget.value)}>
									{#each videoModels as m (m.id)}
										{@const glyph = verificationGlyph(m, videoVerified)}
										<option value={m.id} disabled={m.pending}>{glyph ? `${glyph} ` : ''}{m.label ?? m.id}{m.pending ? (m.id === videoModel ? ' (details pending - selected, unverified)' : ' (details pending)') : ''}{capabilityNote(m) ? ` (${capabilityNote(m)})` : ''}</option>
									{/each}
									{#if videoModel && !videoModels.some((m) => m.id === videoModel)}
										<!-- Free-form preset: the Settings-typed model id (not in the catalog) — owner-typed = verified by construction -->
										<option value={videoModel}>✓ {videoModel} (custom)</option>
									{/if}
								</select>
							</div>
							{#if selectedVideoModel?.supportsSeed}
								<div class="gen-fieldrow">
									<label for="sg-seed">Seed (video)</label>
									<input
										id="sg-seed"
										type="number"
										min="0"
										step="1"
										value={seed ?? ''}
										oninput={(e) => (seed = e.currentTarget.value === '' ? null : Number(e.currentTarget.value))}
									/>
								</div>
							{/if}
						</div>
						{#if secHint}
							<span class="gen-sec-hint">≈ {secHint.shown}s{secHint.clamped ? ' (clamped)' : ''} · longest pipe</span>
						{/if}

						<!-- ── Run stats (run-local; persist via the toggle below) ── -->
						<span class="gen-section-title">{APP_CONSTANTS.strings.sessionRunStats}</span>
						<div class="gen-grid three">
							<div class="gen-fieldrow">
								<label for="sg-fps">{APP_CONSTANTS.strings.fps}</label>
								<select id="sg-fps" value={String(fps)} onchange={handleFps}
									class:changed={fps !== session.fps}>
									{#each APP_CONSTANTS.fpsPresets as f (f)}
										<option value={String(f)}>{f}</option>
									{/each}
								</select>
							</div>
							<div class="gen-fieldrow">
								<label for="sg-res">{APP_CONSTANTS.strings.resolution}</label>
								<select id="sg-res" value={resolution} onchange={handleResolution}
									class:changed={resolution !== session.resolution}>
									{#each resOptions as r (r)}
										<option value={r}>{r}</option>
									{/each}
								</select>
							</div>
							<div class="gen-fieldrow">
								<label for="sg-orient">{APP_CONSTANTS.strings.orientation}</label>
								<select id="sg-orient" value={orientation} onchange={handleOrientation}
									class:changed={orientation !== session.orientation}>
									{#each APP_CONSTANTS.orientations as o (o)}
										<option value={o}>{o}</option>
									{/each}
								</select>
							</div>
							<!-- T5.4.1a.1: the CUT timebase as an EXACT rational rate —
								 the timeline coordinate. Kept apart from the whole-number
								 engine `fps` above. Fractional options carry exact num/den. -->
							<div class="gen-fieldrow">
								<label for="sg-timebase" title={APP_CONSTANTS.strings.sessionCutTimebaseHint}>
									{APP_CONSTANTS.strings.sessionCutTimebase}
								</label>
								<select id="sg-timebase" value={timebaseSel} onchange={handleTimebase}
									class:changed={timebaseSel !== 'custom' &&
										(timebase.num !== (session.fpsNum ?? session.fps) ||
										timebase.den !== (session.fpsDen ?? 1))}>
									{#each APP_CONSTANTS.fpsRationals as o (o.label)}
										<option value={o.label}>{o.label}</option>
									{/each}
									{#if timebaseSel === 'custom'}
										<option value="custom">{timebase.num}/{timebase.den}</option>
									{/if}
								</select>
							</div>
						</div>

						<!-- 0012: session target size + compose normalization badge -->
						<div class="sg-target-row">
							<span class="sg-target-label">Session target</span>
							<span class="sg-target-value">{targetLabel}</span>
							<span class="sg-target-crop">· {cropLabel}</span>
							{#if reencodeBadge}
								<span class="sg-badge">{reencodeBadge}</span>
							{/if}
						</div>

						<!-- ── Run options ── -->
						<span class="gen-section-title">{APP_CONSTANTS.strings.sessionRunOptions}</span>
						<div class="gen-grid">
							<div class="gen-fieldrow">
								<label for="sg-policy">{APP_CONSTANTS.strings.sessionFailurePolicy}</label>
								<select id="sg-policy" bind:value={policy}>
									<option value="stop">{APP_CONSTANTS.strings.sessionStopPolicy}</option>
									<option value="continue">{APP_CONSTANTS.strings.sessionContinuePolicy}</option>
								</select>
							</div>
							<div class="gen-fieldrow">
								<label class="gen-check">
									<input type="checkbox" bind:checked={autoCompose} />
									{APP_CONSTANTS.strings.sessionAutoCompose}
								</label>
							</div>
							<div class="gen-fieldrow">
								<span class="gen-hint sg-catch-note">{APP_CONSTANTS.strings.sessionCatchLastFrameNote}</span>
							</div>
						</div>

						<!-- ── Persist toggle (only when there's something to persist) ── -->
						{#if hasStatsEdits}
							<label class="gen-check apply-toggle" aria-label="Apply to session">
								<input type="checkbox" bind:checked={applyToSession} />
								{APP_CONSTANTS.strings.sessionApplyToSession}
								<span class="gen-hint">{APP_CONSTANTS.strings.sessionApplyToSessionHint}</span>
							</label>
						{/if}

						{#if allConflicts.length > 0}
							<ul class="gen-conflicts" aria-label="Generation conflicts">
								{#each allConflicts as c (c.message)}
									<li>{c.message}</li>
								{/each}
							</ul>
						{/if}
						{#if gridChangeCount > 0}
							<div class="gen-warning-box" role="note">
								<p>{FRAME_GRID_WARNING}</p>
							</div>
						{/if}
					</div>
				</div>
			</div>
			<div class="modal-footer">
				<button class="btn-cancel" onclick={() => (open = false)} disabled={busy}>
					{APP_CONSTANTS.strings.cancel}
				</button>
				<button class="btn-confirm" onclick={confirm} disabled={busy || !canStart}>
					{busy ? APP_CONSTANTS.strings.sessionGenerating : APP_CONSTANTS.strings.sessionGenerate}
				</button>
			</div>
		</div>
	</div>
{/if}

<style>
	/* Wide two-pane session modal: pipes scroll on the left, controls stay on the right. */
	.sg-modal {
		width: min(860px, 94vw);
		max-width: 860px;
	}

	.sg-body {
		padding: 14px 18px 18px;
		gap: 12px;
	}

	.sg-split {
		display: grid;
		grid-template-columns: minmax(300px, 44%) minmax(260px, 1fr);
		gap: 14px;
		align-items: start;
	}

	.sg-pane {
		display: flex;
		flex-direction: column;
		gap: 10px;
		min-width: 0;
	}

	/* Left pane: the pipe list owns the scroll (long sessions → no modal growth). */
	.sg-pipes .gen-pipe-list {
		max-height: min(46vh, 430px);
		overflow-y: auto;
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 8px;
		padding: 8px;
		gap: 6px;
		scrollbar-width: thin;
	}

	.sg-pipes .gen-pipe-row {
		grid-template-columns: 18px minmax(0, 1fr) auto auto;
		gap: 8px;
		padding: 7px 8px;
		border-radius: 6px;
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
	}

	.gen-pipe-index {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 18px;
		height: 18px;
		font-size: 10px;
		font-weight: 600;
		color: var(--text-muted, #71717a);
		background: var(--bg-secondary, #27272a);
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 50%;
		flex-shrink: 0;
	}

	.sg-ready {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		font-size: 11px;
		color: var(--success-color, #4ade80);
		white-space: nowrap;
	}

	.gen-pipe-name {
		font-size: 0.85rem;
		font-weight: 600;
		color: var(--text-primary, #fff);
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}


	/* Narrow viewports: stack the panes back into the classic single column. */
	@media (max-width: 640px) {
		.sg-split {
			grid-template-columns: 1fr;
		}
		.sg-pipes .gen-pipe-list {
			max-height: 30vh;
		}
	}

	/* Per-pipe "force first keyframe" toggle (shown only on eligible settled
	   non-first pipes). A compact inline checkbox inside the pipe row. */
	.sg-pipes .sg-force {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 11px;
		color: var(--text-muted, #71717a);
		cursor: pointer;
		padding: 0;
	}

	.sg-pipes .sg-force input {
		width: auto;
		margin: 0;
	}

	/* Item 9: master check-all row above the pipe list — same gen-check
	   chrome, hairline separator so the bulk controls read apart from rows. */
	.sg-masters {
		display: flex;
		flex-wrap: wrap;
		gap: 6px 16px;
		padding: 4px 2px 8px;
		margin-bottom: 8px;
		border-bottom: 1px solid var(--border-color);
	}
	.sg-masters .sg-master {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 11px;
		color: var(--text-secondary);
		cursor: pointer;
	}
	.sg-masters .sg-master input {
		width: auto;
		margin: 0;
	}

	.sg-pipes .sg-force .sg-force-label {
		white-space: nowrap;
	}

	/* Per-pipe experimental boundary-trim toggle (interior pipes only, when
	   the master gate is on). Same compact inline style as .sg-force, but the
	   accent border makes the "experimental" opt-in visually distinct. */
	.sg-pipes .sg-trim {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		font-size: 11px;
		color: var(--text-muted, #71717a);
		cursor: pointer;
		padding: 2px 6px;
		border: 1px dashed var(--border-color, #3f3f46);
		border-radius: 5px;
	}
	.sg-pipes .sg-trim:hover {
		border-color: var(--accent-color, #ff3e00);
	}
	.sg-pipes .sg-trim input {
		width: auto;
		margin: 0;
		accent-color: var(--accent-color, #ff3e00);
	}
	.sg-pipes .sg-trim .sg-trim-label {
		white-space: nowrap;
	}

	/* Explains the automatic per-pipe catch that runs in the background. */
	.sg-catch-note {
		display: block;
		padding: 8px 10px;
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 6px;
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
	}

	/* 0012: session target size + crop-method row with the compose re-encode
	   badge. Surfaces "Session: 1920×1080 · Center crop · re-encode (size norm)"
	   so the user sees what the final session video will look like. */
	.sg-target-row {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 8px 0 4px;
		padding: 8px 10px;
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 6px;
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
		font-size: 0.78rem;
		flex-wrap: wrap;
	}
	.sg-target-label {
		font-size: 10px;
		font-weight: 600;
		color: var(--text-muted);
		text-transform: uppercase;
		letter-spacing: 0.04em;
	}
	.sg-target-value {
		color: var(--text-primary);
		font-weight: 500;
	}
	.sg-target-crop {
		color: var(--text-secondary);
	}
	.sg-badge {
		margin-left: auto;
		font-size: 10px;
		color: var(--text-muted);
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 999px;
		padding: 2px 8px;
		white-space: nowrap;
	}

	.gen-check {
		display: flex;
		align-items: center;
		gap: 8px;
		font-size: 0.85rem;
		color: var(--text-secondary, #a1a1aa);
		cursor: pointer;
		padding: 9px 0;
	}

	.apply-toggle {
		padding: 8px 10px;
		border: 1px dashed var(--border-color, #3f3f46);
		border-radius: 7px;
	}

	.gen-hint {
		font-size: 11px;
		color: var(--text-muted, #71717a);
	}

	/* Run-stats selects: highlight the ones that differ from the session. */
	.gen-fieldrow select.changed {
		border-color: var(--warning-color, #fbbf24);
	}

	.gen-sec-hint {
		display: inline-block;
		margin-top: 6px;
		padding: 3px 8px;
		border: 1px solid var(--border-color, #3f3f46);
		border-radius: 5px;
		font-size: 12px;
		color: var(--text-muted, #71717a);
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
	}

	.gen-conflicts {
		list-style: none;
		padding: 8px 10px;
		margin: 0;
		display: flex;
		flex-direction: column;
		gap: 4px;
		border: 1px solid var(--danger-color, #ef4444);
		border-radius: 6px;
		background: var(--danger-bg, rgba(239, 68, 68, 0.08));
		color: var(--danger-color, #ef4444);
		font-size: 0.78rem;
	}
</style>
