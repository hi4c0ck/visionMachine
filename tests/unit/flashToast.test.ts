/**
 * S1 flashToast action support — the Undo button behind soft-delete.
 * Default (no opts) behavior must stay the plain auto-dismiss toast.
 */
import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest';
import { flashToast } from '$lib/flashToast';

beforeEach(() => {
	document.body.innerHTML = '';
});

afterEach(() => {
	vi.useRealTimers();
	document.body.innerHTML = '';
});

describe('flashToast (S1 actions)', () => {
	it('action button fires the callback and dismisses', () => {
		const onAction = vi.fn();
		flashToast('Session “Beta” moved to trash', 'info', {
			actionLabel: 'Undo',
			durationMs: 60000,
			onAction,
		});
		const toast = document.querySelector<HTMLElement>('.vm-toast');
		expect(toast).not.toBeNull();
		expect(toast!.textContent).toContain('moved to trash');

		const btn = Array.from(toast!.querySelectorAll('button')).find(
			(b) => b.textContent === 'Undo',
		);
		expect(btn).toBeTruthy();
		btn!.click();
		expect(onAction).toHaveBeenCalledTimes(1);
		expect(toast!.style.opacity).toBe('0');
	});

	it('no action opts: plain toast, no button (back-compat)', () => {
		flashToast('plain message', 'info');
		const toast = document.querySelector<HTMLElement>('.vm-toast');
		expect(toast).not.toBeNull();
		expect(toast!.querySelector('button')).toBeNull();
	});

	it('auto-dismiss honors durationMs then removes the node', () => {
		vi.useFakeTimers();
		flashToast('short', 'info', { durationMs: 1000 });
		const toast = document.querySelector<HTMLElement>('.vm-toast');
		expect(toast).not.toBeNull();
		vi.advanceTimersByTime(1000);
		expect(toast!.style.opacity).toBe('0');
		vi.advanceTimersByTime(350);
		expect(document.querySelector('.vm-toast')).toBeNull();
	});

	it('stacks above an already-visible toast instead of covering it', () => {
		flashToast('first', 'info', { durationMs: 60000 });
		flashToast('second', 'info', { durationMs: 60000 });
		const toasts = document.querySelectorAll<HTMLElement>('.vm-toast');
		expect(toasts.length).toBe(2);
		expect(toasts[1].style.bottom).toBe('74px');
	});
});
