/**
 * S1 ConfirmDeleteModal — soft (trash) vs permanent copy, the typed-name
 * gate for projects, and the safe cancel paths (button / Esc).
 */
import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, cleanup, fireEvent } from '@testing-library/svelte';
import ConfirmDeleteModal from '$components/ConfirmDeleteModal.svelte';

afterEach(() => {
	cleanup();
});

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement {
	const btn = Array.from(container.querySelectorAll('button')).find(
		(b) => b.textContent?.trim() === text,
	);
	if (!btn) throw new Error(`button not found: ${text}`);
	return btn as HTMLButtonElement;
}

describe('ConfirmDeleteModal (S1)', () => {
	it('soft mode: trash copy, session count, confirm fires', async () => {
		const onConfirm = vi.fn();
		const { container } = render(ConfirmDeleteModal, {
			props: {
				item: { kind: 'project', name: 'Alpha' },
				sessionCount: 3,
				onConfirm,
				onCancel: vi.fn(),
			},
		});
		expect(container.textContent).toContain('Move “Alpha” to trash?');
		expect(container.textContent).toContain('nothing is deleted yet');
		expect(container.textContent).toContain('3');
		const confirm = buttonByText(container, 'Move to Trash');
		expect(confirm.disabled).toBe(false);
		await fireEvent.click(confirm);
		expect(onConfirm).toHaveBeenCalledTimes(1);
	});

	it('typed gate: confirm stays disabled until the exact name is typed', async () => {
		const onConfirm = vi.fn();
		const { container } = render(ConfirmDeleteModal, {
			props: {
				item: { kind: 'project', name: 'Alpha' },
				requireTypedName: true,
				onConfirm,
				onCancel: vi.fn(),
			},
		});
		const confirm = buttonByText(container, 'Move to Trash');
		expect(confirm.disabled).toBe(true);

		const input = container.querySelector<HTMLInputElement>('#confirm-delete-typed');
		expect(input).not.toBeNull();
		await fireEvent.input(input!, { target: { value: 'Alph' } });
		expect(confirm.disabled).toBe(true);

		await fireEvent.input(input!, { target: { value: 'Alpha' } });
		expect(confirm.disabled).toBe(false);
		await fireEvent.click(confirm);
		expect(onConfirm).toHaveBeenCalledTimes(1);
	});

	it('permanent mode: irreversible copy + Esc cancels', async () => {
		const onCancel = vi.fn();
		const { container } = render(ConfirmDeleteModal, {
			props: {
				item: { kind: 'session', name: 'Beta' },
				permanent: true,
				onConfirm: vi.fn(),
				onCancel,
			},
		});
		expect(container.textContent).toContain('Delete “Beta” permanently?');
		expect(container.textContent).toContain('cannot be undone');
		expect(buttonByText(container, 'Delete permanently').disabled).toBe(false);

		const dialog = container.querySelector('[role="dialog"]');
		await fireEvent.keyDown(dialog!, { key: 'Escape' });
		expect(onCancel).toHaveBeenCalledTimes(1);
	});

	it('Cancel button fires onCancel', async () => {
		const onCancel = vi.fn();
		const { container } = render(ConfirmDeleteModal, {
			props: {
				item: { kind: 'session', name: 'Beta' },
				onConfirm: vi.fn(),
				onCancel,
			},
		});
		await fireEvent.click(buttonByText(container, 'Cancel'));
		expect(onCancel).toHaveBeenCalledTimes(1);
	});
});
