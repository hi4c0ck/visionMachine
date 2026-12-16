<script lang="ts">
	// Settings modal (docs/settings-provider-tasks.md, Phase 3): shell with
	// three tabs (Defaults | Providers | Tools), a local draft, and an explicit
	// Save bar (dirty indicator — no auto-save for keys/URLs). The provider
	// status chip (Phase 4) opens this at the Providers tab; the Tools tab
	// hosts the ffmpeg path override (two-variant ship: tiny = user path).
	import type { ProviderKind, ProviderSlot, Settings } from '$types';
	import { getSettings, commitSettings } from '$lib/settings/store';
	import { settingsDirty } from '$lib/settings/dirty';
	import { frameGridForModel } from '$lib/frameMath';
	import { reflowFrameGrid } from '$lib/composerStore';
	import { flashToast } from '$lib/flashToast';
	import SettingsDefaults from './SettingsDefaults.svelte';
	import ProviderCard from './ProviderCard.svelte';
	import ToolsSettings from './ToolsSettings.svelte';
	import '../composer-modal.css';

	let {
		open = $bindable(false),
		initialTab = 'defaults',
	} = $props<{
		open?: boolean;
		initialTab?: 'defaults' | 'providers' | 'tools';
	}>();

	const KINDS: ProviderKind[] = ['text', 'image', 'video'];

	let tab = $state<'defaults' | 'providers' | 'tools'>('defaults');
	let draft = $state<Settings>(getSettings());
	let saving = $state(false);
	let confirmDiscard = $state(false);

	// Re-seed the draft on the closed→open TRANSITION only — edits are
	// local until Save commits them to the shared store. (Seeding on
	// every live-settings change clobbered in-progress edits whenever
	// the shared settings identity changed under the open modal.)
	let wasOpen = false;
	$effect(() => {
		if (!open) {
			wasOpen = false;
			return;
		}
		if (!wasOpen) {
			draft = JSON.parse(JSON.stringify(getSettings()));
			confirmDiscard = false;
			wasOpen = true;
		}
		tab = initialTab;
	});

	const dirty = $derived(settingsDirty(draft, getSettings()));

	function setSlot(kind: ProviderKind, slot: ProviderSlot) {
		draft.providers[kind] = slot;
	}

	function applyDefaults(mutator: (d: Settings) => void) {
		mutator(draft);
	}

	// Every close path (overlay click, Cancel button, Escape) funnels
	// through here. With unsaved edits — a typed API key above all — we
	// ask first instead of silently discarding them (S3).
	function cancel() {
		if (saving) return;
		if (dirty) {
			confirmDiscard = true;
			return;
		}
		confirmDiscard = false;
		open = false;
	}

	function onKeydown(e: KeyboardEvent) {
		if (e.key !== 'Escape') return;
		// Escape while the confirm is up just dismisses the confirm
		// (back to editing) — it must not fall through to cancel(),
		// which would re-open it.
		if (confirmDiscard) {
			confirmDiscard = false;
			return;
		}
		cancel();
	}

	async function save() {
		if (saving || !dirty) return;
		saving = true;
		try {
			// Pre-save slot value from the LIVE store (the draft is only a
			// local copy until commit). Compare after commit against the
			// normalized stored id, so a healed/unknown pick can't fake a grid
			// change.
			const previousVideoModel = getSettings().providers.video?.model;
			await commitSettings(draft);
			const newVideoModel = getSettings().providers.video?.model;
			if (
				newVideoModel !== previousVideoModel &&
				JSON.stringify(frameGridForModel(newVideoModel)) !== JSON.stringify(frameGridForModel(previousVideoModel))
			) {
				await reflowFrameGrid(newVideoModel);
			}
			flashToast('Settings saved', 'info');
			confirmDiscard = false;
			open = false;
		} catch (e) {
			console.error('[SettingsModal] save failed:', e);
			flashToast('Failed to save settings', 'error');
		} finally {
			saving = false;
		}
	}
</script>

{#if open}
	<div class="modal-overlay" onclick={cancel} role="presentation">
		<div
			class="modal settings-modal"
			role="dialog"
			aria-modal="true"
			onclick={(e) => e.stopPropagation()}
			onkeydown={onKeydown}
			tabindex="-1">
			<div class="modal-header">
				<h3>Settings <span class="modal-sub">per profile</span></h3>
				<div class="tab-row" role="tablist">
					<button
						class="tab-btn"
						role="tab"
						aria-selected={tab === 'defaults'}
						class:active={tab === 'defaults'}
						onclick={() => (tab = 'defaults')}>Defaults</button>
					<button
						class="tab-btn"
						role="tab"
						aria-selected={tab === 'providers'}
						class:active={tab === 'providers'}
						onclick={() => (tab = 'providers')}>Providers</button>
					<button
						class="tab-btn"
						role="tab"
						aria-selected={tab === 'tools'}
						class:active={tab === 'tools'}
						onclick={() => (tab = 'tools')}>Tools</button>
				</div>
			</div>

			<div class="modal-body settings-body">
				{#if tab === 'defaults'}
					<SettingsDefaults {draft} ondraftchange={applyDefaults} />
				{:else if tab === 'providers'}
					<div class="provider-list">
						{#each KINDS as kind (kind)}
							<ProviderCard {kind} slot={draft.providers[kind]} onslotchange={(s) => setSlot(kind, s)} />
						{/each}
					</div>
				{:else}
					<ToolsSettings {draft} ondraftchange={applyDefaults} />
				{/if}
			</div>

			<div class="modal-footer">
				<span class="save-hint" class:show={dirty} aria-live="polite">
					{dirty ? 'Unsaved changes' : 'Saved'}
				</span>
				<button class="btn-cancel" onclick={cancel} disabled={saving}>Cancel</button>
				<button class="btn-confirm" onclick={save} disabled={!dirty || saving}>
					{saving ? 'Saving…' : 'Save'}
				</button>
			</div>

			{#if confirmDiscard}
				<div class="discard-layer" role="presentation">
					<div class="discard-card" role="alertdialog" aria-modal="true" aria-labelledby="discard-title">
						<h4 id="discard-title">Discard changes?</h4>
						<p>You have unsaved settings changes. Closing will discard them — including any API key you just entered.</p>
						<div class="discard-actions">
							<button class="btn-cancel" onclick={() => { confirmDiscard = false; open = false; }}>Discard changes</button>
							<button class="btn-confirm" onclick={() => (confirmDiscard = false)}>Keep editing</button>
						</div>
					</div>
				</div>
			{/if}
		</div>
	</div>
{/if}

<style>
	/* Wider than the 480px composer modals; body scrolls when providers stack. */
	.settings-modal {
		position: relative;
		max-width: 560px;
	}

	.settings-body {
		max-height: 64vh;
		overflow-y: auto;
	}

	.tab-row {
		display: flex;
		gap: 6px;
		margin-top: 10px;
	}

	.tab-btn {
		position: relative;
		font-size: 0.78rem;
		padding: 6px 14px;
		border-radius: 6px;
		border: 1px solid var(--border-color, #3f3f46);
		background: var(--bg-tertiary);
		box-shadow: inset 1px 1px 0 rgba(255, 255, 255, 0.16), inset -1px -1px 0 rgba(0, 0, 0, 0.5);
		color: var(--text-secondary, #a1a1aa);
		cursor: pointer;
	}

	.tab-btn.active {
		background: #171724;
		border-color: var(--border-color, #3f3f46);
		color: var(--text-primary, #fff);
		box-shadow: inset -1px -1px 0 rgba(255, 255, 255, 0.14), inset 1px 1px 0 rgba(0, 0, 0, 0.6);
	}
	.tab-btn.active::after {
		content: '';
		position: absolute;
		bottom: 2px;
		left: 8px;
		right: 8px;
		height: 3px;
		background: repeating-linear-gradient(90deg, #e8e8f0 0 3px, transparent 3px 6px);
		pointer-events: none;
	}

	.provider-list {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}

	.save-hint {
		margin-right: auto;
		font-size: 0.72rem;
		color: var(--text-muted, #71717a);
	}

	.save-hint:not(.show) {
		visibility: hidden;
	}

	/* Discard confirmation (S3): dim layer over the whole settings modal.
	   Visual only — no click handler; dismissal is via the card buttons
	   or Escape (handled by the modal div's bubbled keydown). */
	.discard-layer {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		background: rgba(8, 8, 12, 0.62);
		border-radius: 12px;
		z-index: 5;
	}

	.discard-card {
		background: var(--bg-secondary);
		border: 1px solid var(--border-light, #3a3a4a);
		border-radius: 8px;
		padding: 16px 18px;
		max-width: 340px;
		box-shadow: 0 12px 40px rgba(0, 0, 0, 0.5);
	}

	.discard-card h4 {
		margin: 0 0 8px;
		font-size: 0.95rem;
		color: var(--text-primary, #fff);
	}

	.discard-card p {
		margin: 0 0 14px;
		font-size: 0.82rem;
		line-height: 1.45;
		color: var(--text-secondary, #a1a1aa);
	}

	.discard-actions {
		display: flex;
		justify-content: flex-end;
		gap: 8px;
	}
</style>
