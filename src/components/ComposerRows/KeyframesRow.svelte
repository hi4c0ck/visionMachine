<script lang="ts">
	import type { PipeRow, PipeKeyframe, KeyframeType } from '$types';
	import { getVisibleKeyframeSlots } from '$lib/keyframeSlots';
	import { listPieceHistory } from '$lib/pieceGeneration';
	import { toMediaUrl, isLocalPath } from '$lib/mediaUrl';
	import { refDotState, type RefDotState } from '$lib/refReadiness';
	import ImageLightbox from '../ComposerModals/ImageLightbox.svelte';
	import ChromeIcon from '../ChromeIcon.svelte';
	import '../composer-row.css';

	// Keyframes row — display slots come from the shared keyframeSlots lib
	// (single source of truth, also used by the panel's next-slot default).
	// The panel owns the keyframe store actions; this component fires callbacks.
	let {
		pipe,
		maxKeyframes,
		onEditSlot,
		onRemoveKeyframe,
		aspect,
		containsBroken,
		containsWorking,
		onRegenerate,
		mediaActive = true,
		sessionId = undefined,
	} = $props<{
		pipe: PipeRow;
		sessionId?: string;
		maxKeyframes: number;
		onEditSlot: (slotIndex: number) => void;
		onRemoveKeyframe: (kfId: string) => void;
		/** Lazy-loading gate: false skips toMediaUrl resolution (placeholder). */
		mediaActive?: boolean;
		/** Scene aspect ratio ("W / H") — chips size to it so thumbnails
		 *  preview at the same shape as the generated frame. */
		aspect?: string;
		/** Red-out state for refs whose URL failed the accessibility check (D5). */
		containsBroken?: (id: string) => boolean;
		/** Live "in-queue / generating" cue — the chip dot shows a working
		 * state while a generation task for this ref is in flight. */
		containsWorking?: (id: string) => boolean;
		/** Queue a keyframe for regeneration on the next run (non-destructive:
		 *  the settled preview data stays). Fired by the status dot. */
		onRegenerate?: (kfId: string) => void;
	}>();

	const visibleSlots = () => getVisibleKeyframeSlots(pipe, maxKeyframes);

	// Resolve a keyframe image source to a renderable URL. Priority:
	//  1. previewLocalPath — the generated artifact (local media-tree file),
	//     the most current representation after a successful run.
	//  2. imageSrc — user-supplied remote URL (url-mode keyframes) or a
	//     locally-saved path. Remote URLs load directly; local paths go
	//     through the Tauri read_media_file command so the WebView can fetch them.
	let kfImageUrls = $state<Map<string, string>>(new Map());
	// The source string each cached URL was resolved FROM. Without this the
	// effect skips any ref already in `kfImageUrls` — so a newly-attached
	// local path (first run / a recovery backfill) and a re-linked artifact
	// would never resolve, leaving the chip on the "image not loaded" glyph.
	let kfImageUrlsFor = $state<Map<string, string>>(new Map());
	// The source that ACTUALLY feeds generation for the ACTIVE mode — so the
	// thumbnail answers "which image goes into generation" instead of showing
	// a leftover artifact from a previously-selected mode:
	//   url       -> the url source (imageSrc)
	//   txt2img   -> the generated output (previewLocalPath)
	//   img2img   -> the generated output (the reference is only INPUT)
	// Sibling fields survive a mode switch (the text isn't lost), but the
	// thumbnail must track the ACTIVE mode's source, not the stale one.
	function kfSourceFor(kf: PipeKeyframe): string {
		return kf.type === 'url' ? kf.imageSrc ?? '' : kf.previewLocalPath ?? '';
	}
	// Sources we've already attempted to resolve, so a `toMediaUrl` that
	// settled to null (file missing / not under a media root) doesn't
	// re-trigger an IPC call on every effect re-run. Cleared when the source
	// itself changes (below) so a freshly-attached path re-attempts.
	let kfAttempted = $state<Map<string, string>>(new Map());
	// Sources whose <img> failed to load (stale local paths, expired remote
	// URLs). Excluded from kfSrc so the chip falls back to the dashed
	// placeholder instead of the browser's broken-image glyph.
	let failedKfSources = $state<Set<string>>(new Set());
	// Keyframes whose preview sibling (.thumb.jpg) 404'd and were retried against
	// the full-resolution original (user-picked / new media before the thumbnail
	// backfill runs have no sibling).
	let kfOriginalTried = $state<Set<string>>(new Set());
	// S16: per-piece generation-history counts (badges on chips). Keyed by
	// ref id + current artifact so a fresh generation re-fetches; browser
	// dev has no backend and simply stays badge-less.
	let histCounts = $state<Record<string, number>>({});
	let histAttempted = $state<Set<string>>(new Set());
	$effect(() => {
		if (!sessionId) return;
		const sid = sessionId;
		for (const kf of pipe.keyframes ?? []) {
			const key = `${kf.id}:${kf.previewLocalPath ?? ''}`;
			if (histAttempted.has(key)) continue;
			histAttempted = new Set([...histAttempted, key]);
			void listPieceHistory(sid, pipe.id, kf.id, 'keyframe')
				.then((es) => {
					if (es.length > 0) histCounts = { ...histCounts, [kf.id]: es.length };
				})
				.catch(() => {});
		}
	});

	$effect(() => {
		if (!mediaActive) return;
		for (const kf of pipe.keyframes ?? []) {
			// Resolve the ACTIVE-mode source for each keyframe.
			const src = kfSourceFor(kf);
			if (!src || !isLocalPath(src)) continue;
			// Re-fetch when the source CHANGED since the last cached URL
			// (new artifact, backfill) — not just when the ref is new. A
			// changed source also voids the "already attempted" marker so the
			// new path gets a fresh resolve.
			if (kfImageUrlsFor.get(kf.id) === src) continue;
			if (kfAttempted.get(kf.id) === src) continue;
			// New source: retry the preview first, clearing any prior original-
			// fallback mark so a fresh artifact re-attempts the thumbnail.
			kfOriginalTried = new Set([...kfOriginalTried].filter((k) => k !== kf.id));
			// `toMediaUrl` resolves to null on failure (missing/stale path, path
			// not under a media root) — it never rejects in the null-settling
			// path, but guard anyway so a rejection can't crash the effect
			// loop. A null result simply leaves the chip on its placeholder.
			kfAttempted = new Map([...kfAttempted, [kf.id, src]]);
			// Preview variant: the keyframe chip shows a small thumbnail (the
			// 320px `.thumb.jpg` sibling) so a 6-pipe session's composer rows
			// don't pull full-resolution image bytes into the renderer's GPU
			// texture pool. Falls back to the original if no thumb sibling
			// exists (new media before the backfill runs).
			toMediaUrl(src, { variant: 'preview' })
				.then((url) => {
					if (url) {
						// A fresh URL supersedes any failed mark for this ref.
						failedKfSources = new Set([...failedKfSources].filter((k) => k !== kf.id));
						kfImageUrls = new Map([...kfImageUrls, [kf.id, url]]);
						kfImageUrlsFor = new Map([...kfImageUrlsFor, [kf.id, src]]);
					}
				})
				.catch(() => {});
		}
	});

	function kfSrc(kf: PipeKeyframe): string | null {
		// The ACTIVE mode's feeding source (see kfSourceFor) — not a stale
		// leftover artifact from a previously-selected mode.
		const src = kfSourceFor(kf) || null;
		if (!src || failedKfSources.has(kf.id)) return null;
		// A local path with a STALE cached URL (source changed) must not
		// render the old blob: fall back to the placeholder until the effect
		// re-resolves it.
		if (isLocalPath(src)) {
			const cached = kfImageUrls.get(kf.id);
			return cached !== undefined && kfImageUrlsFor.get(kf.id) === src ? cached : null;
		}
		return src;
	}

	/** A thumbnail failed to load. If it was the preview sibling (.thumb.jpg)
	 *  of a local source, fall back to the full-resolution original — user-picked
	 *  keyframes / new media before the backfill carry no thumbnail sibling, so
	 *  the preview variant 404s but the original loads. Only mark failed when the
	 *  original ALSO fails (or a remote source already failed). */
	function handleKfImgError(kf: PipeKeyframe) {
		const src = kfSourceFor(kf) || null;
		if (!src) return;
		if (isLocalPath(src) && !kfOriginalTried.has(kf.id)) {
			kfOriginalTried = new Set([...kfOriginalTried, kf.id]);
			void toMediaUrl(src).then((url) => {
				if (url) {
					failedKfSources = new Set([...failedKfSources].filter((k) => k !== kf.id));
					kfImageUrls = new Map([...kfImageUrls, [kf.id, url]]);
					kfImageUrlsFor = new Map([...kfImageUrlsFor, [kf.id, src]]);
				} else {
					markKfImageFailed(kf);
				}
			});
			return;
		}
		markKfImageFailed(kf);
	}

	/** Drop the cached entry so kfSrc() falls back to the placeholder instead
	 *  of the browser's broken-image glyph. Covers both local (toMediaUrl /
	 *  missing media file) and remote (expired provider URL) sources. */
	function markKfImageFailed(kf: PipeKeyframe) {
		const src = kfSourceFor(kf) || null;
		if (!src) return;
		if (isLocalPath(src)) {
			const next = new Map(kfImageUrls);
			next.delete(kf.id);
			kfImageUrls = next;
		}
		failedKfSources = new Set([...failedKfSources, kf.id]);
	}


	// Human-readable keyframe type (url / txt2img / img2img).
	const KF_TYPE_LABEL: Record<PipeKeyframe['type'], string> = {
		url: 'URL',
		txt2img: 'txt2img',
		img2img: 'img2img',
	};

	function kfTypeLabel(kf: PipeKeyframe): string {
		return KF_TYPE_LABEL[kf.type] ?? kf.type;
	}

	function kfDotTitleFor(kf: PipeKeyframe, state: RefDotState): string {
		if (kf.forceRegen === true) {
			return 'Queued — will regenerate on next run · click to cancel';
		}
		return state === 'ready'
			? 'Asset ready — click to regenerate'
			: state === 'broken'
				? 'Asset missing or failed — click to regenerate'
				: 'Not generated yet — click to force generate';
	}

	/**
	 * Readiness dot for a keyframe chip: green = settled asset (generated
	 * preview present, or a valid url-mode source), red = broken (url check
	 * failed / generated piece errored / empty URL), neutral = not yet
	 * generated. Clicking the dot force-regenerates the piece when a
	 * regenerate callback is wired.
	 */
	function kfDot(kf: PipeKeyframe): RefDotState {
		return refDotState(
			pipe.id,
			kf.id,
			{
				type: kf.type,
				// Only 'url' pieces carry a direct image source whose presence
				// defines readiness; img2img's referenceUrl is a *reference*
				// (the dot reflects the generated preview, not the reference).
				url: kf.type === 'url' ? kf.imageSrc : undefined,
				status: kf.status,
				previewRemoteUrl: kf.previewRemoteUrl,
				previewLocalPath: kf.previewLocalPath,
				forceRegen: kf.forceRegen,
			},
			brokenSet,
		);
	}

	// Derive the D5 broken set for this pipe's keyframes from containsBroken.
	const brokenSet = $derived.by((): Set<string> | undefined => {
		if (!containsBroken) return undefined;
		return new Set(
			(pipe.keyframes ?? [])
				.filter((k: PipeKeyframe) => containsBroken(k.id))
				.map((k: PipeKeyframe) => `${pipe.id}:${k.id}`),
		);
	});

	// Fullscreen zoom + pan preview of a keyframe thumbnail (click the thumb).
	let lbOpen = $state(false);
	let lbSrc = $state<string | null>(null);
	let lbTitle = $state('');
	function openKfPreview(kf: PipeKeyframe) {
		const src = kfSrc(kf);
		if (!src) return;
		lbSrc = src;
		lbTitle = `Keyframe ${kf.slotIndex} · ${kfTypeLabel(kf)}`;
		lbOpen = true;
	}
</script>

	<div class="row-group">
	<div class="row-header">
		<span class="row-label">KEYFRAMES</span>
		<span class="row-count">{pipe.keyframes.length}/{maxKeyframes}</span>
	</div>
	<div class="kf-row">
		{#each visibleSlots() as kfNum}
			{#each [pipe.keyframes.find((kf: PipeKeyframe) => kf.slotIndex === kfNum)] as kf}
				{#if kf}
					{@const broken = containsBroken?.(kf.id) ?? false}
					{@const working = containsWorking?.(kf.id) ?? false}
					{@const dot = kfDot(kf)}
					{@const kfSrcResolved = kfSrc(kf)}
					<div
						class="kf-chip kf-filled"
						class:kf-broken={broken}
						onclick={() => onEditSlot(kfNum)}
						onkeydown={(e) => e.key === 'Enter' && onEditSlot(kfNum)}
						role="button"
						tabindex="0"
						title={broken
							? `Frame ${kf.frame} · ${kfTypeLabel(kf)} · URL not accessible · Click to fix`
							: `Frame ${kf.frame} · ${kfTypeLabel(kf)} · Click to edit`}
						>
					{#if broken}
						<span class="kf-broken-mark" aria-hidden="true"><ChromeIcon id="warning" size={14} /></span>
					{/if}
					<!-- Media box: thumbnail when a source resolves, dashed
						 placeholder when not. The small status dot badge overlays
						 the box corner ALWAYS, so readiness is visible whether or
						 not a thumbnail is present (the dot the user asked for). -->
					<div class="kf-media" role="button" tabindex="0" aria-label="Preview keyframe" onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); openKfPreview(kf); } }} onclick={() => openKfPreview(kf)}>
						{#if kfSrcResolved}
							<img
								src={kfSrcResolved}
								class="kf-img"
								style={aspect ? `aspect-ratio: ${aspect};` : ''}
								alt="keyframe"
								onerror={() => handleKfImgError(kf)}
							/>
						{:else}
							<span class="kf-placeholder" style={aspect ? `aspect-ratio: ${aspect};` : ''}></span>
						{/if}
						<button
							class="kf-status"
							class:kf-status-ready={dot === 'ready' && !working}
							class:kf-status-broken={dot === 'broken'}
							class:kf-status-queued={kf.forceRegen === true}
							class:kf-status-working={working}
							onclick={(e) => { e.stopPropagation(); onRegenerate?.(kf.id); }}
							title={working ? 'Generating — in queue / running' : kfDotTitleFor(kf, dot)}
							aria-label={working ? 'Generating' : kfDotTitleFor(kf, dot)}
						></button>
					</div>
						<span class="kf-meta">
							<span class="kf-label">k{kfNum}</span>
							<span class="kf-type">{kfTypeLabel(kf)}</span>
							{#if (histCounts[kf.id] ?? 0) > 1}
								<span class="hist-badge" title="{histCounts[kf.id]} generations — open to compare / revert">×{histCounts[kf.id]}</span>
							{/if}
						</span>
						<button
							class="kf-del"
							onclick={(e) => { e.stopPropagation(); onRemoveKeyframe(kf.id); }}
							title="Remove keyframe">×</button>
					</div>
				{:else}
					<div
						class="kf-chip kf-empty"
						onclick={() => onEditSlot(kfNum)}
						onkeydown={(e) => e.key === 'Enter' && onEditSlot(kfNum)}
						role="button"
						tabindex="0"
						title="Click to configure keyframe {kfNum}">
						<span class="kf-placeholder kf-placeholder-empty" style={aspect ? `aspect-ratio: ${aspect};` : ''}></span>
						<span class="kf-meta">
							<span class="kf-empty-label">+ k{kfNum}</span>
						</span>
					</div>
				{/if}
			{/each}
		{/each}
	</div>
	<ImageLightbox bind:open={lbOpen} src={lbSrc} title={lbTitle} />
</div>

<style>
	.kf-row {
		display: flex;
		gap: 8px;
		align-items: stretch;
		min-height: 48px;
		width: 100%;
	}

	.kf-chip {
		display: flex;
		align-items: center;
		gap: 8px;
		/* Template A (Open Canvas): thumbnails float directly on the pipe
		   surface — no nested card frame (background/wash removed). The
		   thumbnail is the content; the state is carried by the status dot
		   and the inner placeholder, not a card behind it. */
		padding: 4px;
		background: transparent;
		border: 1px solid transparent;
		border-radius: 4px;
		flex: 1 1 0;
		min-width: 0;
	}

	.kf-filled {
		/* Filled slot = a genuine discrete object → one quiet 1px frame,
		   not a card-in-card wash. */
		border-color: var(--border-color);
	}

	.kf-empty {
		opacity: 0.6;
		cursor: pointer;
	}

	.kf-empty:hover {
		opacity: 1;
		border-color: var(--border-color);
	}

	/* Thumbnail sized to the scene aspect ratio (width fixed, height from
	   aspect-ratio) — no longer a square, so portrait scenes read correctly. */
	.kf-img {
		width: 48px;
		height: auto;
		max-height: 40px;
		object-fit: cover;
		border-radius: 4px;
		flex: 0 0 auto;
	}

	/* Empty thumbnail placeholder — a dashed frame of the same shape. */
	.kf-placeholder {
		width: 48px;
		height: 40px;
		border-radius: 4px;
		border: 1px dashed var(--border-color);
		background: var(--bg-tertiary);
		flex: 0 0 auto;
	}

	/* Media box: thumbnail or dashed placeholder + the persistent status-dot
	   badge in its corner. Green = settled asset, red = broken/failed,
	   neutral (accent) = not generated yet. Clicking the badge force-
	   regenerates the piece. */
	.kf-media {
		position: relative;
		flex: 0 0 auto;
	}

	/* Status badge — small dot overlaid on the media box corner, always
	   visible so readiness reads even when a thumbnail is present. */
	.kf-status {
		position: absolute;
		right: -3px;
		bottom: -3px;
		width: 12px;
		height: 12px;
		border-radius: 50%;
		background: var(--accent-color);
		border: 2px solid var(--bg-tertiary);
		padding: 0;
		cursor: pointer;
	}

	.kf-status-ready {
		background: #22c55e;
	}

	.kf-status-broken {
		background: #ef4444;
	}

	/* Queued-for-regeneration cue: a distinct amber color + pulsing ring so it
	   reads as "another state" at a glance — not just a green dot with motion. */
	.kf-status-queued {
		background: #f59e0b;
		animation: kf-status-pulse 1.4s ease-in-out infinite;
	}

	/* Live "in-queue / generating" cue: a blue dot with a soft rotating
	   spinner ring — reads as "moving forward, in the queue" (not a problem). */
	.kf-status-working {
		background: #3b82f6;
		animation: kf-status-spin 1s linear infinite;
	}

	@keyframes kf-status-spin {
		0%, 100% {
			box-shadow: 0 0 0 0 color-mix(in srgb, #3b82f6 60%, transparent);
		}
		50% {
			box-shadow: 0 0 0 4px color-mix(in srgb, #3b82f6 0%, transparent);
		}
	}

	@keyframes kf-status-pulse {
		0%, 100% {
			box-shadow: 0 0 0 0 color-mix(in srgb, #f59e0b 55%, transparent);
		}
		50% {
			box-shadow: 0 0 0 5px color-mix(in srgb, #f59e0b 0%, transparent);
		}
	}

	.kf-status:hover {
		transform: scale(1.3);
	}
	.kf-placeholder-empty {
		border-color: var(--border-light, var(--border-color));
		opacity: 0.5;
	}

	/* Left label block: slot name on top, type annotation below. */
	.kf-meta {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}

	.kf-label {
		font-weight: 600;
		font-size: 12px;
	}

	.kf-type {
		font-size: 10px;
		font-family: var(--font-mono, monospace);
		color: var(--text-muted, var(--text-secondary));
		text-transform: lowercase;
		white-space: nowrap;
	}

	.kf-empty-label {
		font-size: 12px;
	}

	.kf-del {
		background: none;
		border: none;
		color: var(--text-secondary);
		cursor: pointer;
		padding: 2px 4px;
		border-radius: 4px;
		flex: 0 0 auto;
	}

	.kf-del:hover {
		background: var(--bg-tertiary);
		color: var(--text-primary);
	}

	/* Broken URL state (D5): red-out the chip whose reference failed the
	   accessibility check. Persists until the ref is re-validated. */
	.kf-broken {
		border-color: #ef4444;
		background: rgba(239, 68, 68, 0.14);
	}

	.kf-broken-mark {
		color: #ef4444;
		font-weight: 700;
		flex: 0 0 auto;
		display: inline-flex;
		align-items: center;
	}
	@media (max-width: 900px) {
		.kf-img { width: 34px; }
		.kf-placeholder { width: 34px; height: 28px; }
	}

</style>
