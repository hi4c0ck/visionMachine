<script lang="ts">
	import type { PipeRow, SubjectReference, KeyframeType } from '$types';
	import { toMediaUrl, isLocalPath } from '$lib/mediaUrl';
	import { listPieceHistory } from '$lib/pieceGeneration';
	import { refDotState, type RefDotState } from '$lib/refReadiness';
	import ImageLightbox from '../ComposerModals/ImageLightbox.svelte';
	import ChromeIcon from '../ChromeIcon.svelte';
	import '../composer-row.css';

	// Subject references row — pure chrome. The panel owns the subject-ref
	// store actions; this component fires callbacks. Collapses the empty and
	// non-empty branches into one row (chips render conditionally).
	let {
		pipe,
		maxSubjectRefs,
		onRemove,
		onAdd,
		onEdit,
		aspect,
		containsBroken,
		containsWorking,
		onRegenerate,
		mediaActive = true,
		sessionId = undefined,
	} = $props<{
		pipe: PipeRow;
		sessionId?: string;
		maxSubjectRefs: number;
		onRemove: (refId: string) => void;
		onAdd: () => void;
		/** Lazy-loading gate: false skips toMediaUrl resolution (placeholder). */
		mediaActive?: boolean;
		/** Open the subject-ref modal in EDIT mode for an existing ref. */
		onEdit?: (refId: string) => void;
		/** Scene aspect ratio ("W / H") — chips size to it so thumbnails
		 *  preview at the same shape as the generated frame. */
		aspect?: string;
		/** Red-out state for refs whose URL failed the accessibility check (D5). */
		containsBroken?: (id: string) => boolean;
		/** Live "in-queue / generating" cue — the chip dot shows a working
		 *  state while a generation task for this ref is in flight. */
		containsWorking?: (id: string) => boolean;
		/**
		 * Queue a piece for regeneration on the next run (non-destructive:
		 * the settled preview data stays). Fired by the status dot badge.
		 */
		onRegenerate?: (refId: string) => void;
	}>();

	// Store mutations replace pipe arrays, so the counts must stay derived.
	// The store keeps subjectReferences as a STABLE shared array and mutates it
	// IN PLACE (push / field assignment); touchPipeShells detaches only the pipe
	// shell. A stable array reference never bumps a Svelte 5 derived (strict ===
	// equality), so the keyed each below never reconciled after Confirm — the
	// chip froze on the old data ("confirmed but no preview"). Copy the array +
	// ref shells so every mutation yields a fresh value the each reconciles
	// (covers add AND in-place edit). Bounded (≤5 refs/pipe); the store's
	// shared-array invariant (and its tests) stay untouched.
	const refs = $derived((pipe.subjectReferences ?? []).map((r: SubjectReference) => ({ ...r })));

	// S16: per-piece generation-history counts (badges on chips),-keyed by
	// ref id + current artifact — mirrors KeyframesRow. Browser dev has
	// no backend and simply stays badge-less.
	let histCounts = $state<Record<string, number>>({});
	let histAttempted = $state<Set<string>>(new Set());
	$effect(() => {
		if (!sessionId) return;
		const sid = sessionId;
		for (const sr of refs) {
			const key = `${sr.id}:${sr.previewLocalPath ?? ''}`;
			if (histAttempted.has(key)) continue;
			histAttempted = new Set([...histAttempted, key]);
			void listPieceHistory(sid, pipe.id, sr.id, 'subject')
				.then((es) => {
					if (es.length > 0) histCounts = { ...histCounts, [sr.id]: es.length };
				})
				.catch(() => {});
		}
	});
	// The `visible` eye-mechanic is obsolete: every ref in the pipe renders and
	// counts. Numbering + the add-button gate key off the total count.
	const refNumber = $derived(refs.length);

	// Human-readable subject type (url / txt2img / img2img); legacy refs
	// without a preset read as 'url'.
	const SR_TYPE_LABEL: Record<KeyframeType, string> = {
		url: 'URL',
		txt2img: 'txt2img',
		img2img: 'img2img',
	};

	function srTypeLabel(sr: SubjectReference): string {
		const t = (sr.type ?? 'url') as KeyframeType;
		return SR_TYPE_LABEL[t] ?? t;
	}

	// The source that ACTUALLY feeds generation for the ACTIVE mode — so the
	// thumbnail answers "which image goes into generation" instead of a stale
	// leftover from a previously-selected mode:
	//   url     -> the url source (imageUrl)
	//   txt2img -> the generated output (previewLocalPath)
	//   img2img -> the generated output (imageUrl is only the INPUT)
	// Sibling fields survive a mode switch, but the thumbnail tracks the
	// ACTIVE mode's feeding source.
	function srSourceFor(sr: SubjectReference): string {
		const t = (sr.type ?? 'url') as KeyframeType;
		return t === 'url' ? sr.imageUrl ?? '' : sr.previewLocalPath ?? '';
	}

	// Resolve a subject image source to a renderable URL. Priority:
	//  1. previewLocalPath — the generated artifact (local media-tree file),
	//     the most current representation after a successful run.
	//  2. imageUrl — user-supplied remote URL (url-mode subjects). Remote
	//     URLs load directly; local paths go through read_media_file.
	let srImageUrls = $state<Map<string, string>>(new Map());
	// The source string each cached URL was resolved FROM — a source change
	// (new artifact, recovery backfill) must re-fetch, not reuse the stale
	// blob (the old `has(sr.id)` skip broke newly-attached local paths).
	let srImageUrlsFor = $state<Map<string, string>>(new Map());
	// Sources we've already attempted to resolve, so a `toMediaUrl` that
	// settled to null doesn't re-trigger an IPC call on every effect re-run.
	// Voided when the source changes (checked above) so a new path re-attempts.
	let srAttempted = $state<Map<string, string>>(new Map());
	// Sources whose <img> failed to load (stale local paths, expired remote
	// URLs). Excluded from srSrc so the chip falls back to the dot placeholder
	// instead of the browser's broken-image glyph.
	let failedSrSources = $state<Set<string>>(new Set());
	// Refs whose preview sibling (.thumb.jpg) 404'd and were retried against the
	// full-resolution original. User-picked reference images have no generated
	// thumbnail sibling, so the preview variant must fall back to the original
	// instead of stranding the chip on a dead placeholder.
	let srOriginalTried = $state<Set<string>>(new Set());
	$effect(() => {
		if (!mediaActive) return;
		for (const sr of refs) {
			const src = srSourceFor(sr);
			if (!src || !isLocalPath(src)) continue;
			if (srImageUrlsFor.get(sr.id) === src) continue;
			if (srAttempted.get(sr.id) === src) continue;
			// New source for this ref: retry the preview first, clearing any prior
			// original-fallback mark so a fresh artifact re-attempts the thumbnail.
			srOriginalTried = new Set([...srOriginalTried].filter((k) => k !== sr.id));
			srAttempted = new Map([...srAttempted, [sr.id, src]]);
			// Preview variant: subject-ref chips show the small `.thumb.jpg`
			// sibling (320px), not the full-resolution image — the composer
			// rows for a 6-pipe session must not load GB-scale image bytes
			// into the GPU texture pool on a session switch.
			toMediaUrl(src, { variant: 'preview' }).then((url) => {
				if (url) {
					failedSrSources = new Set([...failedSrSources].filter((k) => k !== sr.id));
					srImageUrls = new Map([...srImageUrls, [sr.id, url]]);
					srImageUrlsFor = new Map([...srImageUrlsFor, [sr.id, src]]);
				}
			});
		}
	});

	function srSrc(sr: SubjectReference): string | null {
		// The ACTIVE mode's feeding source (see srSourceFor) — not a stale
		// leftover artifact from a previously-selected mode.
		const src = srSourceFor(sr) || null;
		if (!src || failedSrSources.has(sr.id)) return null;
		if (isLocalPath(src)) {
			const cached = srImageUrls.get(sr.id);
			return cached !== undefined && srImageUrlsFor.get(sr.id) === src ? cached : null;
		}
		return src;
	}

	/** A thumbnail failed to load. If it was the preview sibling (.thumb.jpg)
	 *  of a local source, fall back to the full-resolution original — user-picked
	 *  reference images carry no generated thumbnail, so the preview variant
	 *  404s but the original loads fine. Only mark the chip failed when the
	 *  original ALSO fails (or the source is remote and already failed). */
	function handleSrImgError(sr: SubjectReference) {
		const src = srSourceFor(sr) || null;
		if (!src) return;
		if (isLocalPath(src) && !srOriginalTried.has(sr.id)) {
			srOriginalTried = new Set([...srOriginalTried, sr.id]);
			void toMediaUrl(src).then((url) => {
				if (url) {
					failedSrSources = new Set([...failedSrSources].filter((k) => k !== sr.id));
					srImageUrls = new Map([...srImageUrls, [sr.id, url]]);
					srImageUrlsFor = new Map([...srImageUrlsFor, [sr.id, src]]);
				} else {
					markSrImageFailed(sr);
				}
			});
			return;
		}
		markSrImageFailed(sr);
	}

	/** Drop the cached entry so srSrc() falls back to the placeholder instead
	 *  of the browser's broken-image glyph. */
	function markSrImageFailed(sr: SubjectReference) {
		const src = srSourceFor(sr) || null;
		if (!src) return;
		if (isLocalPath(src)) {
			const next = new Map(srImageUrls);
			next.delete(sr.id);
			srImageUrls = next;
		}
		failedSrSources = new Set([...failedSrSources, sr.id]);
	}

	function srDot(sr: SubjectReference): RefDotState {
		const ty = (sr.type ?? 'url') as KeyframeType;
		return refDotState(
			pipe.id,
			sr.id,
			{
				type: ty,
				// Only 'url' pieces carry a direct image source whose presence
				// defines readiness; img2img's imageUrl is a *reference* (the
				// dot reflects the generated preview, not the reference).
				url: ty === 'url' ? sr.imageUrl : undefined,
				status: sr.status,
				previewRemoteUrl: sr.previewRemoteUrl,
				previewLocalPath: sr.previewLocalPath,
				forceRegen: sr.forceRegen,
			},
			brokenSet,
		);
	}

	// Queued-for-regeneration cue: the dot keeps its readiness color; a
	// pulsing ring + the tooltip say a fresh asset will be made on the
	// next run. Non-destructive — the settled data is untouched. Re-click
	// cancels the queue (the dot returns to its readiness color at once).
	function dotTitleFor(sr: SubjectReference, state: RefDotState): string {
		if (sr.forceRegen === true) {
			return 'Queued — will regenerate on next run · click to cancel';
		}
		return state === 'ready'
			? 'Asset ready — click to regenerate'
			: state === 'broken'
				? 'Asset missing or failed — click to regenerate'
				: 'Not generated yet — click to force generate';
	}

	// Derive the D5 broken set for this pipe's refs from containsBroken.
	const brokenSet = $derived.by((): Set<string> | undefined => {
		if (!containsBroken) return undefined;
		return new Set(
			(refs as SubjectReference[])
				.filter((r: SubjectReference) => containsBroken(r.id))
				.map((r: SubjectReference) => `${pipe.id}:${r.id}`),
		);
	});

	// Fullscreen zoom + pan preview of a subject thumbnail (click the img).
	let lbOpen = $state(false);
	let lbSrc = $state<string | null>(null);
	let lbTitle = $state('');
	function openSrPreview(sr: SubjectReference) {
		const src = srSrc(sr);
		if (!src) return;
		lbSrc = src;
		lbTitle = `Subject · ${srTypeLabel(sr)}${sr.useFrames ? ` · ${sr.frameStart}–${sr.frameEnd}` : ''}`;
		lbOpen = true;
	}
</script>

	<div class="row-group">
	<div class="row-header">
		<span class="row-label">SUBJECT REFS</span>
		<span class="row-count">{refNumber}/{maxSubjectRefs}</span>
	</div>
	<div class="sr-row">
		{#each refs as sr (sr.id)}
			{@const broken = containsBroken?.(sr.id) ?? false}
			{@const working = containsWorking?.(sr.id) ?? false}
			{@const dot = srDot(sr)}
			{@const srSrcResolved = srSrc(sr)}
			<div
				class="sr-chip"
				class:sr-broken={broken}
				onclick={() => onEdit?.(sr.id)}
				onkeydown={(e) => e.key === 'Enter' && onEdit?.(sr.id)}
				role="button"
				tabindex={onEdit ? 0 : undefined}
				title={broken
					? `Frame ${sr.frameStart ?? '—'}–${sr.frameEnd ?? '—'} · ${srTypeLabel(sr)} · URL not accessible · Click to fix`
					: `Frame ${sr.frameStart ?? '—'}–${sr.frameEnd ?? '—'} · ${srTypeLabel(sr)} · Click to edit`}
				> 
					{#if broken}
						<span class="sr-broken-mark" aria-hidden="true"><ChromeIcon id="warning" size={14} /></span>
					{/if}
					<!-- Media box: thumbnail when a source resolves, dashed
						 placeholder when not. The small status dot badge overlays
						 the box corner ALWAYS, so readiness is visible whether or
						 not a thumbnail is present (the dot the user asked for). -->
					<div class="sr-media" role="button" tabindex="0" aria-label="Preview subject reference" onkeydown={(e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); openSrPreview(sr); } }} onclick={() => openSrPreview(sr)}>
						{#if srSrcResolved}
							<img
								src={srSrcResolved}
								class="sr-img"
								style={aspect ? `aspect-ratio: ${aspect};` : ''}
								alt="subject ref"
								onerror={() => handleSrImgError(sr)}
							/>
						{:else}
							<span class="sr-placeholder" style={aspect ? `aspect-ratio: ${aspect};` : ''}></span>
						{/if}
						<button
							class="sr-status"
							class:sr-status-ready={dot === 'ready' && !working}
							class:sr-status-broken={dot === 'broken'}
							class:sr-status-queued={sr.forceRegen === true}
							class:sr-status-working={working}
							onclick={(e) => { e.stopPropagation(); onRegenerate?.(sr.id); }}
							title={working ? 'Generating — in queue / running' : dotTitleFor(sr, dot)}
							aria-label={working ? 'Generating' : dotTitleFor(sr, dot)}
						></button>
					</div>
					<span class="sr-meta">
						{#if sr.useFrames}
							<span class="sr-range">{sr.frameStart}–{sr.frameEnd}</span>
						{:else}
							<span class="sr-label">full</span>
						{/if}
						<span class="sr-type">{srTypeLabel(sr)}</span>
						{#if (histCounts[sr.id] ?? 0) > 1}
							<span class="hist-badge" title="{histCounts[sr.id]} generations — open to compare / revert">×{histCounts[sr.id]}</span>
						{/if}
					</span>
					<button
						class="sr-del"
						onclick={(e) => { e.stopPropagation(); onRemove(sr.id); }}
						title="Remove subject reference">×</button>
				</div>
		{/each}
		{#if refNumber < maxSubjectRefs}
			<button
				class="sr-add"
				onclick={onAdd}
				title="Add subject reference">
				+ s{refNumber + 1}
			</button>
		{/if}
	</div>
	<ImageLightbox bind:open={lbOpen} src={lbSrc} title={lbTitle} />
</div>

<style>
	.sr-row {
		display: flex;
		gap: 8px;
		align-items: stretch;
		flex-wrap: wrap;
		min-height: 48px;
	}

	.sr-chip {
		display: flex;
		align-items: center;
		gap: 6px;
		/* Template A (Open Canvas): the thumbnail floats on the pipe surface —
	   no nested card. A quiet 1px frame marks the chip as a discrete,
	   clickable object without a card-in-card wash. */
		padding: 4px 6px;
		background: transparent;
		border: 1px solid var(--border-color);
		border-radius: 4px;
		font-size: 12px;
	}

	/* Thumbnail sized to the scene aspect ratio (width fixed, height from
	   aspect-ratio) — no longer a square, so portrait scenes read correctly. */
	.sr-img {
		width: 32px;
		height: auto;
		max-height: 36px;
		object-fit: cover;
		border-radius: 4px;
		flex: 0 0 auto;
	}

	/* Media box: thumbnail or dashed placeholder + the persistent status-dot
	   badge in its corner. Green = settled asset, red = broken/failed,
	   neutral (accent) = not generated yet. Clicking the badge force-
	   regenerates the piece. */
	.sr-media {
		position: relative;
		flex: 0 0 auto;
	}

	/* Dashed placeholder when no image source resolves. */
	.sr-placeholder {
		width: 32px;
		height: 36px;
		border-radius: 4px;
		border: 1px dashed var(--border-color);
		background: var(--bg-tertiary);
		display: block;
	}

	/* Status badge — small dot overlaid on the media box corner, always
	   visible so readiness reads even when a thumbnail is present. */
	.sr-status {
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

	.sr-status-ready {
		background: #22c55e;
	}

	.sr-status-broken {
		background: #ef4444;
	}

	/* Queued-for-regeneration cue: a distinct amber color + pulsing ring so it
	   reads as "another state" at a glance — not just a green dot with motion. */
	.sr-status-queued {
		background: #f59e0b;
		animation: sr-status-pulse 1.4s ease-in-out infinite;
	}

	/* Live "in-queue / generating" cue: a blue dot with a soft pulsing ring —
	   reads as "moving forward, in the queue" (not a problem). */
	.sr-status-working {
		background: #3b82f6;
		animation: sr-status-spin 1s linear infinite;
	}

	@keyframes sr-status-spin {
		0%, 100% {
			box-shadow: 0 0 0 0 color-mix(in srgb, #3b82f6 60%, transparent);
		}
		50% {
			box-shadow: 0 0 0 4px color-mix(in srgb, #3b82f6 0%, transparent);
		}
	}

	@keyframes sr-status-pulse {
		0%, 100% {
			box-shadow: 0 0 0 0 color-mix(in srgb, #f59e0b 55%, transparent);
		}
		50% {
			box-shadow: 0 0 0 5px color-mix(in srgb, #f59e0b 0%, transparent);
		}
	}

	.sr-status:hover {
		transform: scale(1.3);
	}

	/* Left meta block: frame range on top, type annotation below. */
	.sr-meta {
		display: flex;
		flex-direction: column;
		gap: 2px;
		min-width: 0;
	}

	.sr-range, .sr-label {
		font-size: 11px;
		color: var(--text-secondary);
	}

	.sr-type {
		font-size: 10px;
		font-family: var(--font-mono, monospace);
		color: var(--text-muted, var(--text-secondary));
		text-transform: lowercase;
		white-space: nowrap;
	}

	.sr-del {
		background: none;
		border: none;
		color: var(--text-secondary);
		cursor: pointer;
		padding: 2px 4px;
		border-radius: 4px;
		flex: 0 0 auto;
	}

	.sr-del:hover {
		background: var(--bg-tertiary);
		color: var(--text-primary);
	}

	.sr-add {
		/* Template A: soft ghost — translucent surface, hairline, generous
	   radius; recedes until hover. */
		background: color-mix(in srgb, var(--text-primary) 4%, transparent);
		border: 1px solid var(--border-color);
		color: var(--text-secondary);
		cursor: pointer;
		padding: 6px 14px;
		border-radius: 9px;
		font-size: 12px;
		font-weight: 500;
		align-self: center;
		transition: all 0.15s ease;
	}

	.sr-add:hover {
		border-color: color-mix(in srgb, var(--accent-color) 50%, transparent);
		color: var(--text-primary);
		background: var(--accent-bg);
	}

	/* Broken URL state (D5): red-out the chip whose reference failed the
	   accessibility check. Persists until the ref is re-validated. */
	.sr-broken {
		border-color: #ef4444;
		background: rgba(239, 68, 68, 0.14);
	}

	.sr-broken-mark {
		color: #ef4444;
		font-weight: 700;
		flex: 0 0 auto;
		display: inline-flex;
		align-items: center;
	}
</style>
