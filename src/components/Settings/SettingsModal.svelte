<script lang="ts">
	// Settings modal (docs/settings-provider-tasks.md, Phase 3): shell with
	// three tabs (Defaults | Providers | Tools), a local draft, and an explicit
	// Save bar (dirty indicator — no auto-save for keys/URLs). The provider
	// status chip (Phase 4) opens this at the Providers tab; the Tools tab
	// hosts the ffmpeg path override (two-variant ship: tiny = user path).
	import type { ProviderKind, ProviderSlot, Settings } from '$types';
	import { getSettings, commitSettings } from '$lib/settings/store';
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
			wasOpen = true;
		}
		tab = initialTab;
	});

	const dirty = $derived(JSON.stringify(draft) !== JSON.stringify(getSettings()));

	function setSlot(kind: ProviderKind, slot: ProviderSlot) {
		draft.providers[kind] = slot;
	}

	function applyDefaults(mutator: (d: Settings) => void) {
		mutator(draft);
	}

	function cancel() {
		open = false;
	}

	function onKeydown(e: KeyboardEvent) {
		if (e.key === 'Escape') cancel();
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
		</div>
	</div>
{/if}

<style>
	/* Wider than the 480px composer modals; body scrolls when providers stack. */
	.settings-modal {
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
</style>
