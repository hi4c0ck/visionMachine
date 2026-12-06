/**
 * S1 ProjectsPanel Trash section — hidden when empty; rows render both
 * kinds and emit restore/purge intent (Workspace owns the confirms).
 */
import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, cleanup, fireEvent } from '@testing-library/svelte';
import ProjectsPanel from '$components/ProjectsPanel.svelte';
import type { ProjectData, TrashItem } from '$types';

afterEach(() => {
	cleanup();
});

function baseProps(overrides: Record<string, unknown> = {}) {
	return {
		projects: [] as ProjectData[],
		selectedProjectId: null,
		selectedSessionId: null,
		onselectproject: vi.fn(),
		onselectsession: vi.fn(),
		oncreateproject: vi.fn(),
		ondeleteproject: vi.fn(),
		oncreatesession: vi.fn(),
		onrenamesession: vi.fn(),
		ondeletesession: vi.fn(),
		...overrides,
	};
}

const trashProject: TrashItem = {
	kind: 'project',
	id: 'p-trash',
	name: 'AlphaProj',
	deletedAt: '2026-12-01 10:00:00',
	projectId: 'p-trash',
	sessionCount: 2,
};

const trashSession: TrashItem = {
	kind: 'session',
	id: 's-trash',
	name: 'SessX',
	deletedAt: '2026-12-02 11:00:00',
	projectId: 'p-live',
	projectName: 'LiveProj',
	sessionCount: 0,
};

describe('ProjectsPanel Trash (S1)', () => {
	it('hides the Trash section when empty', () => {
		const { container } = render(ProjectsPanel, { props: baseProps() });
		expect(container.textContent).not.toContain('Trash (');
	});

	it('renders both kinds and dispatches restore/purge intent', async () => {
		const onrestoreproject = vi.fn();
		const onrestoresession = vi.fn();
		const onpurgeproject = vi.fn();
		const onpurgesession = vi.fn();
		const { container } = render(ProjectsPanel, {
			props: baseProps({
				trashedItems: [trashProject, trashSession],
				onrestoreproject,
				onrestoresession,
				onpurgeproject,
				onpurgesession,
			}),
		});

		const header = Array.from(container.querySelectorAll('button')).find((b) =>
			b.textContent?.includes('Trash (2)'),
		);
		expect(header).toBeTruthy();
		await fireEvent.click(header!);

		expect(container.textContent).toContain('AlphaProj');
		expect(container.textContent).toContain('2 sessions');
		expect(container.textContent).toContain('SessX');
		expect(container.textContent).toContain('in LiveProj');

		const restoreBtns = Array.from(container.querySelectorAll('button')).filter(
			(b) => b.textContent?.trim() === 'Restore',
		);
		expect(restoreBtns.length).toBe(2);
		await fireEvent.click(restoreBtns[0]);
		expect(onrestoreproject).toHaveBeenCalledWith('p-trash');
		await fireEvent.click(restoreBtns[1]);
		expect(onrestoresession).toHaveBeenCalledWith('s-trash');

		const purgeBtns = Array.from(
			container.querySelectorAll('button[title="Delete permanently"]'),
		);
		expect(purgeBtns.length).toBe(2);
		await fireEvent.click(purgeBtns[0]);
		expect(onpurgeproject).toHaveBeenCalledWith('p-trash');
		await fireEvent.click(purgeBtns[1]);
		expect(onpurgesession).toHaveBeenCalledWith('s-trash');
	});
});
