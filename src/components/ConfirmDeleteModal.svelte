<script lang="ts">
	// S1 delete-safety confirmation. One modal for both steps of the
	// two-step delete: soft (move to Trash — restorable) and permanent
	// (purge from Trash — irreversible). Modelled on
	// WelcomeDeleteModal: shared composer-modal.css chrome, danger-tinted
	// confirm, Cancel is the safe default and receives focus on open.
	//
	// `requireTypedName` gates the confirm button until the user types
	// the item name (projects, both steps). Esc / overlay pointer-down
	// cancels — safe because cancelling never loses data.
	import './composer-modal.css';

	export interface ConfirmDeleteItem {
		kind: string;
		name: string;
	}

	let {
		item = null,
		detail = '',
		sessionCount = null,
		permanent = false,
		requireTypedName = false,
		busy = false,
		confirmLabel = '',
		onConfirm,
		onCancel,
	} = $props<{
		item: ConfirmDeleteItem | null;
		detail?: string;
		sessionCount?: number | null;
		permanent?: boolean;
		requireTypedName?: boolean;
		busy?: boolean;
		confirmLabel?: string;
		onConfirm: () => void;
		onCancel: () => void;
	}>();

	let typed = $state('');
	let cancelBtn = $state<HTMLButtonElement | null>(null);

	// Every (re)open starts clean: typed gate reset, focus on Cancel.
	// Guarded by item NAME (plain var, untracked): parents may pass a
	// fresh item object on unrelated re-renders, and resetting `typed`
	// on every effect run would wipe the typed-name input mid-typing
	// (and steal focus back to Cancel on every parent render).
	let lastItemName: string | null = null;
	$effect(() => {
		const name = item?.name ?? null;
		if (name !== lastItemName) {
			lastItemName = name;
			typed = '';
		}
		if (item) cancelBtn?.focus();
	});

	const canConfirm = $derived(
		!!item && !busy && (!requireTypedName || typed.trim() === item.name.trim()),
	);

	const defaultDetail = $derived(
		permanent
			? 'This cannot be undone. All of its data will be removed permanently.'
			: 'It will be moved to Trash — nothing is deleted yet. You can undo right away or restore it from Trash later.',
	);

	function handleKeydown(e: KeyboardEvent) {
		if (e.key === 'Escape' && !busy) {
			onCancel();
		} else if (e.key === 'Enter' && canConfirm) {
			onConfirm();
		}
	}
</script>

{#if item}
	<div
		class="modal-overlay"
		role="presentation"
		onpointerdown={() => !busy && onCancel()}
	>
		<div
			class="modal"
			role="dialog"
			aria-modal="true"
			aria-label={permanent ? `Delete ${item.name} permanently` : `Move ${item.name} to trash`}
			tabindex="-1"
			onpointerdown={(e) => e.stopPropagation()}
			onkeydown={handleKeydown}
		>
			<div class="modal-header">
				<h3>{permanent ? `Delete “${item.name}” permanently?` : `Move “${item.name}” to trash?`}</h3>
			</div>

			<div class="modal-body">
				{#if sessionCount != null}
					<div class="delete-stats">
						<div class="stat">
							<span class="stat-value">{sessionCount}</span>
							<span class="stat-label">session{sessionCount === 1 ? '' : 's'}</span>
						</div>
					</div>
				{/if}

				<p class="confirm-line">{detail || defaultDetail}</p>

				{#if requireTypedName}
					<label class="typed-label" for="confirm-delete-typed">
						Type “{item.name}” to confirm
					</label>
					<input
						id="confirm-delete-typed"
						class="typed-input"
						type="text"
						bind:value={typed}
						placeholder={item.name}
						autocomplete="off"
						disabled={busy}
					/>
				{/if}
			</div>

			<div class="modal-footer">
				<button
					type="button"
					class="btn-cancel"
					bind:this={cancelBtn}
					disabled={busy}
					onclick={onCancel}
				>
					Cancel
				</button>
				<button
					type="button"
					class="btn-confirm btn-confirm-danger"
					disabled={!canConfirm}
					onclick={onConfirm}
				>
					{busy
						? permanent
							? 'Deleting…'
							: 'Moving…'
						: confirmLabel || (permanent ? 'Delete permanently' : 'Move to Trash')}
				</button>
			</div>
		</div>
	</div>
{/if}

<style>
	/* Body-only chrome: overlay, dialog shell and footer buttons come
	   from the shared composer-modal.css (same flow as
	   WelcomeDeleteModal). */
	.delete-stats {
		display: flex;
		gap: 10px;
		margin-bottom: 12px;
	}

	.stat {
		flex: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 2px;
		padding: 10px 6px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border-color);
		border-radius: 10px;
	}

	.stat-value {
		font-size: 1.3rem;
		font-weight: 700;
		color: var(--text-primary);
	}

	.stat-label {
		font-size: 0.7rem;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		color: var(--text-muted);
	}

	.confirm-line {
		font-size: 0.9rem;
		line-height: 1.45;
		color: var(--text-primary);
		margin: 0;
	}

	.typed-label {
		display: block;
		margin-top: 14px;
		margin-bottom: 6px;
		font-size: 0.82rem;
		color: var(--text-secondary);
	}

	.typed-input {
		width: 100%;
		box-sizing: border-box;
		padding: 9px 12px;
		background: var(--bg-primary);
		border: 1px solid var(--border-color);
		border-radius: 8px;
		color: var(--text-primary);
		font-size: 0.95rem;
		font-family: inherit;
	}

	.typed-input:focus {
		outline: none;
		border-color: var(--accent-color);
	}
</style>
