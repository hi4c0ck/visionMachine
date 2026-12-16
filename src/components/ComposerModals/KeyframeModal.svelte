<script lang="ts">
	import type { PipeRow, PipeKeyframe, CropMode } from '$types';
	import { addKeyframe as addKeyframeAction, setTrimBoundary, setPipeCropOverride } from '$lib/composerStore';
	import { getSettings } from '$lib/settings/store';
	import PieceGenPanel from './PieceGenPanel.svelte';
	import ChromeIcon from '../ChromeIcon.svelte';
	import { flashToast } from '$lib/flashToast';
	import { snapTo8 } from '$lib/frameMath';
	import { isTauri } from '@tauri-apps/api/core';
	import { pickImageFile, readUserImage, extractPipeLastFrame, downloadRemoteImage, bestEffortLocalCopy, withRemoteLocalCopy, isHttpUrl } from '$lib/localImage';
	import SessionImageBrowser from './SessionImageBrowser.svelte';

	let {
		pipe,
		sessionId,
		maxFrames,
		editingSlot,
		prevPipe = null,
		open = $bindable(false),
		onSaved,
	} = $props<{
		pipe: PipeRow;
		sessionId: string | undefined;
		maxFrames: number;
		editingSlot: number | null;
		/** The pipe just before this one in timeline order — the source of
		 *  the slot-1 "use last frame" action (its last-gen video's final
		 *  frame). Null when this is the first pipe. */
		prevPipe?: PipeRow | null;
		open: boolean;
		/** Fires after a successful save so the caller can re-validate the
		 * reference's URL accessibility (D5 red-out clears on success). */
		onSaved?: (refId: string) => void;
	}>();

	import '../composer-modal.css';

	let kfType = $state<'url' | 'txt2img' | 'img2img'>('url');
	// url mode and the prompt modes are INDEPENDENT fields: a URL pasted into
	// the url section must NOT bleed into the txt2img/img2img prompt box when
	// the user flips the mode tabs (previously one shared `kfValue`).
	let kfUrl = $state('');
	let kfPrompt = $state('');
	// img2img carries two independent fields: the reference image and the prompt.
	let kfReferenceUrl = $state('');
	let kfFrame = $state(0);
	// Stable piece id for this slot: an existing keyframe keeps its own id, a
	// new slot gets a provisional one so a pre-save "Generate" writes to the
	// same on-disk history the saved piece will own.
	let kfRefId = $state('');
	// The modal's standalone generation result (previewed live + carried onto
	// the record at Confirm so the chip shows a thumbnail immediately).
	let kfGenLocal = $state('');
	let kfGenRemote = $state('');

	// Seed values when the modal opens (moved verbatim from openKeyframeModal)
	$effect(() => {
		if (!open || editingSlot === null) return;
		const existing = pipe.keyframes.find((k: PipeKeyframe) => k.slotIndex === editingSlot);
		if (existing) {
			kfType = existing.type;
			kfUrl = existing.imageSrc ?? '';
			kfPrompt = existing.prompt ?? '';
			kfReferenceUrl = existing.referenceUrl ?? '';
			kfFrame = existing.frame;
			kfRefId = existing.id;
			kfGenLocal = existing.previewLocalPath ?? '';
			kfGenRemote = existing.previewRemoteUrl ?? '';
		} else {
			kfType = 'url';
			kfUrl = '';
			kfPrompt = '';
			kfReferenceUrl = '';
			kfFrame = snapTo8(pipe.keyframes.length > 0 ? pipe.keyframes[0].frame : 0);
			kfRefId = `kf-slot${editingSlot}`;
			kfGenLocal = '';
			kfGenRemote = '';
		}
	});

	// url needs a URL; txt2img needs a prompt; img2img needs both.
	const kfValid = $derived(
		kfType === 'url'
			? kfUrl.trim().length > 0
			: kfType === 'txt2img'
				? kfPrompt.trim().length > 0
				: kfReferenceUrl.trim().length > 0 && kfPrompt.trim().length > 0,
	);

	// #5 by-design preview: a url-mode keyframe holds a DIRECT image source —
	// a `data:` URI (the last-frame catch / a picked local image) or a remote
	// https URL. The PieceGenPanel thumbnails above only cover txt2img/img2img,
	// so render a compact thumbnail here for url-mode so a captured last frame
	// (or any pasted URL) is visible when the modal opens.
	const kfUrlPreviewable = $derived(/^data:image\/?|^https?:\/\//i.test(kfUrl.trim()));

	// The value that's ACTIVE for the current mode: the URL field in url mode,
	// the prompt field in the generation modes. This is what gets persisted
	// (imageSrc vs prompt) and validated.
	const kfActiveValue = $derived(kfType === 'url' ? kfUrl : kfPrompt);

	// ── User-sourced image assets ────────────────────────────────────────────
	// "Use last frame" (slot 1 only): grab the previous pipe's last-gen video's
	// final frame into this keyframe. "Browse local": pick an image file as
	// the img2img reference base. Both yield a base64 data URI (provider-ready)
	// and also persist a durable copy under the pipe's user-images dir.
	// The panel's standalone generation lifecycle: while a piece image is in
	// flight the modal's Confirm is held (a saved record must not race the
	// running generation, and re-open must not orphan it).
	let pieceBusy = $state(false);
	let lastFrameBusy = $state(false);
	let localBusy = $state(false);
	// Confirm-time auto-save of a local copy for an http(s) source (local
	// engines need bytes, not a CDN URL). Held alongside pieceBusy so a saved
	// record never races its own download.
	let localCopyBusy = $state(false);
	// Session-image browser ("browse session images" affordance next to the
	// "pick local file" button). Reuses readUserImage so the provider gets a
	// data URI + a durable copy under this pipe's user-images dir. `browserMode`
	// routes the pick to the right field: 'url' (the Image URL field) or
	// 'ref' (the img2img reference field).
	let browserOpen = $state(false);
	let browserMode = $state<'url' | 'ref'>('ref');
	function openBrowser(mode: 'url' | 'ref') {
		browserMode = mode;
		browserOpen = true;
	}
	// When the parent modal closes, force the browser sub-state closed too so
	// it never auto-reopens when the parent is re-opened (stale `true` bug).
	$effect(() => {
		if (!open) browserOpen = false;
	});
	async function pickFromSession(entry: import('$lib/pieceGeneration').SessionImageEntry) {
		if (!sessionId || localBusy) return;
		localBusy = true;
		try {
			const res = await readUserImage(sessionId, pipe.id, kfRefId || 'local', entry.localPath);
			kfReferenceUrl = res.dataUri;
			kfGenLocal = res.localPath || '';
			kfGenRemote = '';
			flashToast(`From ${entry.pipeName || 'session'} · ${entry.label}`, 'success');
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			flashToast(msg.startsWith('{') ? 'Could not load session image' : msg, 'error');
		} finally {
			localBusy = false;
		}
	}
	// URL-tab variant: drop a session image straight into the url field (this
	// keyframe becomes a `url` preset whose source is a session artifact).
	async function pickFromSessionUrl(entry: import('$lib/pieceGeneration').SessionImageEntry) {
		if (!sessionId || localBusy) return;
		localBusy = true;
		try {
			const res = await readUserImage(sessionId, pipe.id, kfRefId || 'local', entry.localPath);
			kfUrl = res.dataUri;
			kfType = 'url';
			// A session-sourced url keyframe's own preview = the source itself.
			kfGenLocal = res.localPath || '';
			kfGenRemote = '';
			flashToast(`From ${entry.pipeName || 'session'} · ${entry.label}`, 'success');
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			flashToast(msg.startsWith('{') ? 'Could not load session image' : msg, 'error');
		} finally {
			localBusy = false;
		}
	}
	const canUseLastFrame = $derived(
		isTauri() &&
			kfType === 'url' &&
			editingSlot === 1 &&
			!!prevPipe &&
			prevPipe.lastGeneration?.status === 'done' &&
			(prevPipe.lastGeneration?.videoPath ?? '').trim().length > 0,
	);

	async function useLastFrame() {
		if (!sessionId || !prevPipe || lastFrameBusy) return;
		lastFrameBusy = true;
		try {
			const res = await extractPipeLastFrame(sessionId, pipe.id);
			kfUrl = res.dataUri;
			// A locally-sourced keyframe's own preview = the source itself.
			kfGenLocal = res.localPath || '';
			kfGenRemote = '';
			flashToast(`Last frame of ${res.sourcePipeName} → keyframe ${editingSlot}`, 'success');
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			flashToast(msg.startsWith('{') ? 'Could not extract last frame' : msg, 'error');
		} finally {
			lastFrameBusy = false;
		}
	}

	async function browseLocal() {
		if (!sessionId || localBusy) return;
		const path = await pickImageFile();
		if (!path) return; // cancelled / non-Tauri
		localBusy = true;
		try {
			const res = await readUserImage(sessionId, pipe.id, kfRefId || 'local', path);
			kfReferenceUrl = res.dataUri;
			// Keep a live preview of the picked base in the generated panel.
			kfGenLocal = res.localPath || '';
			kfGenRemote = '';
			// 0012 D4: notify when the image was preemptively downscaled to
			// fit the API's input cap (the data URI already carries the
			// resized bytes — this is informational, not a failure).
			const note =
				res.resizedToWidth != null && res.resizedToHeight != null
					? ` (${res.imageWidth}×${res.imageHeight} → ${res.resizedToWidth}×${res.resizedToHeight}, downscaled to fit API limit)`
					: '';
			flashToast(`Local image loaded as img2img reference${note}`, 'success');
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			flashToast(msg.startsWith('{') ? 'Could not load local image' : msg, 'error');
		} finally {
			localBusy = false;
		}
	}

	async function confirm() {
		if (!sessionId || editingSlot === null) return;
		if (!kfValid) return;
		// Source image for this piece: url → pasted URL, img2img → reference.
		// txt2img has no source image to copy. `data:`/local paths already
		// carry their bytes and are never downloaded.
		const sourceUrl = kfType === 'url' ? kfUrl : kfType === 'img2img' ? kfReferenceUrl : '';
		const httpSource = isHttpUrl(sourceUrl) ? sourceUrl.trim() : '';
		let localFromDownload: string | undefined;
		if (httpSource && !kfGenLocal.trim()) {
			localCopyBusy = true;
			try {
				localFromDownload = await bestEffortLocalCopy(httpSource, async () => {
					const res = await downloadRemoteImage(
						sessionId, pipe.id, kfRefId || `kf-slot${editingSlot}`, httpSource,
					);
					return res.localPath;
				});
			} finally {
				localCopyBusy = false;
			}
			// Non-blocking: a failed copy still saves the keyframe with its URL.
			flashToast(
				localFromDownload
					? 'Local copy saved for local engines · remote URL kept for cloud'
					: 'Saved with the remote URL — local engines need a local copy (download failed)',
				localFromDownload ? 'success' : 'info',
			);
		}
		// Pair rule: keep the ORIGINAL remote, add the local copy. imageSrc /
		// referenceUrl are NOT touched — a disappeared CDN must never cost us
		// the keyframe, and cloud models keep fetching the pasted original.
		const preview = withRemoteLocalCopy(httpSource, localFromDownload, {
			previewLocalPath: kfGenLocal,
			previewRemoteUrl: kfGenRemote,
		});
		const result = await addKeyframeAction(
			sessionId,
			pipe.id,
			editingSlot,
			kfFrame,
			kfType,
			kfActiveValue,
			kfType === 'img2img' ? kfReferenceUrl : undefined,
			// Stable piece id + the pre-save generation preview (local + remote).
			kfRefId || undefined,
			preview.previewLocalPath || undefined,
			preview.previewRemoteUrl || undefined,
		);
		if (result.errors.length > 0) {
			flashToast(result.errors[0] || 'Failed to save keyframe');
			console.error('[KeyframeModal] confirm:', result.errors);
			return;
		}
		open = false;
		kfUrl = '';
		kfPrompt = '';
		kfReferenceUrl = '';
		// upsert keeps the id stable — resolve it and let the caller re-check
		const savedKf = pipe.keyframes.find((k: PipeKeyframe) => k.slotIndex === editingSlot);
		if (savedKf) onSaved?.(savedKf.id);
	}
</script>

{#if open}
	<div class="modal-overlay" onclick={() => open = false} role="presentation">
		<div class="modal" onclick={(e) => e.stopPropagation()} onkeydown={(e) => { if (e.key === 'Escape') open = false; }} role="dialog" aria-modal="true" tabindex="-1">
			<div class="modal-header">
				<h3>{editingSlot ? 'Edit Keyframe' : 'Add Keyframe'} <span class="modal-sub">Slot {editingSlot ?? '?'}</span></h3>
			</div>
			<div class="modal-body">
				<div class="mode-selector">
					<button class="mode-btn {kfType === 'url' ? 'active' : ''}" onclick={() => kfType = 'url'}>URL</button>
					<button class="mode-btn {kfType === 'txt2img' ? 'active' : ''}" onclick={() => kfType = 'txt2img'}>Txt2Img</button>
					<button class="mode-btn {kfType === 'img2img' ? 'active' : ''}" onclick={() => kfType = 'img2img'}>Img2Img</button>
				</div>
				{#if kfType === 'url'}
					<div class="modal-field">
						<label id="kf-url-label" for="kf-url-input">Image URL</label>
						<div class="modal-url-row">
							<input id="kf-url-input" type="text" bind:value={kfUrl} placeholder="https://... or a data URI" class="modal-input" aria-labelledby="kf-url-label" />
							{#if canUseLastFrame}
								<button
									class="btn-icon"
									type="button"
									disabled={lastFrameBusy}
									onclick={useLastFrame}
									title={`Use last frame of ${prevPipe?.name ?? 'previous pipe'} (its last-gen video)`}
									aria-label="Use previous pipe last frame"
								>{#if lastFrameBusy}
									…
								{:else}
									<ChromeIcon id="step-prev" size={16} />
								{/if}</button>
							{/if}
							{#if isTauri()}
								<button
									class="btn-icon"
									type="button"
									disabled={localBusy}
									onclick={() => openBrowser('url')}
									title="Browse images generated in this session"
									aria-label="Browse session images"
								><ChromeIcon id="eye" size={16} /></button>
							{/if}
						</div>
						{#if kfUrlPreviewable}
							<div class="kf-url-thumb" title="Keyframe preview">
								<img src={kfUrl} alt="Keyframe preview" />
								<span>{canUseLastFrame && prevPipe ? 'Last frame of ' + prevPipe.name : 'Keyframe'}</span>
							</div>
						{/if}
					</div>
				{:else if kfType === 'txt2img'}
					<div class="modal-field">
						<label id="kf-prompt-label" for="kf-prompt-input">Prompt</label>
						<textarea id="kf-prompt-input" bind:value={kfPrompt} placeholder="Describe the image..." class="modal-textarea" aria-labelledby="kf-prompt-label"></textarea>
					</div>
				{:else if kfType === 'img2img'}
					<div class="modal-field">
						<label id="kf-ref-label" for="kf-ref-input">Reference Image</label>
						<div class="modal-url-row">
							<input id="kf-ref-input" type="text" bind:value={kfReferenceUrl} placeholder="https://... or pick a file" class="modal-input" aria-labelledby="kf-ref-label" />
							{#if isTauri()}
								<button
									class="btn-icon"
									type="button"
									disabled={localBusy}
									onclick={browseLocal}
									title="Pick a local image as the img2img base"
									aria-label="Browse local reference image"
								>{#if localBusy}
									…
								{:else}
									<ChromeIcon id="open-folder" size={16} />
								{/if}</button>
								<button
									class="btn-icon"
									type="button"
									disabled={localBusy}
									onclick={() => openBrowser('ref')}
									title="Browse images generated in this session"
									aria-label="Browse session images"
								><ChromeIcon id="eye" size={16} /></button>
							{/if}
						</div>
					</div>
					<div class="modal-field">
						<label id="kf-img2img-prompt-label" for="kf-img2img-prompt-input">Prompt</label>
						<textarea id="kf-img2img-prompt-input" bind:value={kfPrompt} placeholder="Describe the image..." class="modal-textarea" aria-labelledby="kf-img2img-prompt-label"></textarea>
					</div>
				{/if}

				{#if kfType !== 'url' && kfRefId && sessionId}
					<PieceGenPanel
						kind="keyframe"
						refId={kfRefId}
						sessionId={sessionId}
						pipeId={pipe.id}
						imageType={kfType}
						prompt={kfPrompt}
						referenceUrl={kfType === 'img2img' ? kfReferenceUrl : undefined}
						onGenerated={(l, r) => { kfGenLocal = l; kfGenRemote = r ?? ''; }}
						onBusyChange={(b) => { pieceBusy = b; }}
						initialLocal={kfGenLocal || null}
						initialRemote={kfGenRemote || null}
					/>
				{/if}

								{#if getSettings().experimental?.composePipes === true && prevPipe != null}
					<label class="kf-trim-check" title="Experimental: drop one 8n+1 keyframe interval off this pipe's clip head when the session video is composed">
						<input
							type="checkbox"
							checked={pipe.trimBoundary === true}
							onchange={(e) => void setTrimBoundary(sessionId!, pipe.id, (e.target as HTMLInputElement).checked)}
						/>
						<span>Trim 8-frame boundary at compose</span>
					</label>
				{/if}

				<!-- 0012 D2: per-pipe crop-mode override for the session-video
				     compose. "Use session" = fall back to the session-global crop
				     method; a specific choice normalizes ONLY this pipe's clip
				     under its own crop, independent of the session. -->
				<div class="kf-crop-override">
					<span class="kf-crop-label">Pipe crop override</span>
					<select
						class="kf-crop-select"
						value={pipe.cropOverride ?? 'session'}
						onchange={(e) =>
							void setPipeCropOverride(
								sessionId!,
								pipe.id,
								e.currentTarget.value === 'session' ? null : (e.currentTarget.value as CropMode),
							)}
						title="Override how THIS pipe's clip is normalized to the session target at compose (default = use the session crop method)"
					>
						<option value="session">Use session crop</option>
						<option value="center">Center crop</option>
						<option value="fit">Fit (letterbox)</option>
						<option value="top">Top crop</option>
						<option value="bottom">Bottom crop</option>
						<option value="exact">Exact (stretch)</option>
						<option value="none">Auto (center if mixed)</option>
					</select>
				</div>
			</div>
			<div class="modal-footer">
				<button class="btn-cancel" onclick={() => open = false}>Cancel</button>
				<button
					class="btn-confirm"
					onclick={confirm}
					disabled={!kfValid || pieceBusy || localCopyBusy}
					title={pieceBusy ? 'Wait for the in-flight generation to finish' : localCopyBusy ? 'Saving a local copy of the source image' : undefined}
				>
					{pieceBusy ? 'Confirm (waiting…)' : localCopyBusy ? 'Confirm (saving copy…)' : 'Confirm'}
				</button>
			</div>
		</div>
	</div>
	<SessionImageBrowser
		bind:open={browserOpen}
		sessionId={sessionId}
		onPick={(e) => (browserMode === 'url' ? pickFromSessionUrl(e) : pickFromSession(e))}
	/>
{/if}

<style>
	/* Experimental "compose pipes" per-pipe boundary-trim toggle. Inline row
	   under the generation panel; visible only on interior pipes when the
	   master gate (Settings > Tools > Experimental) is on. */
	.kf-trim-check {
		display: flex;
		align-items: center;
		gap: 8px;
		margin-top: 10px;
		padding: 8px 10px;
		border: 1px dashed var(--border-color, #3f3f46);
		border-radius: 7px;
		font-size: 0.8rem;
		color: var(--text-secondary, #a1a1aa);
		cursor: pointer;
	}
	.kf-trim-check input {
		accent-color: var(--accent-color, #ff3e00);
	}
	.kf-trim-check:hover {
		border-color: var(--accent-color, #ff3e00);
	}

	/* 0012 D2: per-pipe crop-mode override control — reskinned to match the
	   modal input/select geometry so it reads as theme-native, not a foreign
	   widget. */
	.kf-crop-override {
		display: flex;
		align-items: center;
		gap: 8px;
		margin-top: 4px;
		padding: 8px 10px;
		border: 1px dashed var(--border-color, #3f3f46);
		border-radius: 7px;
		font-size: 0.8rem;
		color: var(--text-secondary, #a1a1aa);
	}
	.kf-crop-label {
		flex-shrink: 0;
		font-size: 0.72rem;
		font-weight: 500;
		color: var(--text-secondary, #a1a1aa);
	}
	.kf-crop-select {
		flex: 1;
		min-width: 0;
		padding: 10px 12px;
		border-radius: 6px;
		border: 1px solid var(--border-color, #3f3f46);
		background: var(--bg-tertiary, rgba(255, 255, 255, 0.04));
		color: var(--text-primary, #fff);
		font-size: 0.85rem;
	}
	.kf-crop-select:focus {
		outline: none;
		border-color: var(--accent-color, #ff3e00);
	}

	.kf-url-thumb {
		display: flex;
		flex-direction: column;
		gap: 4px;
		margin-top: 8px;
	}
	.kf-url-thumb img {
		width: 100%;
		max-width: 260px;
		aspect-ratio: 16 / 9;
		object-fit: cover;
		border-radius: 6px;
		border: 1px solid var(--border-color);
		background: var(--bg-tertiary);
	}
	.kf-url-thumb span {
		font-size: 0.68rem;
		color: var(--text-muted);
	}

</style>
