import { describe, it, expect } from 'vitest';
import { computeOnboardingSteps, type OnboardingInput } from '$lib/onboarding';

const fresh: OnboardingInput = {
	userName: null,
	providerReady: false,
	projectCount: 0,
	sessionCount: 0,
	hasContent: false,
};

describe('computeOnboardingSteps', () => {
	it('fresh user: no step is done, labels and actions are as specified', () => {
		const steps = computeOnboardingSteps(fresh);
		expect(steps.map((s) => s.id)).toEqual(['name', 'provider', 'project', 'session', 'sample']);
		expect(steps.every((s) => !s.done)).toBe(true);
		expect(steps.map((s) => s.label)).toEqual([
			'Name your workspace',
			'Connect a provider (API key)',
			'Create a project',
			'Add a session',
			'Run the sample — or generate anything',
		]);
		expect(steps.find((s) => s.id === 'provider')?.actionLabel).toBe('Open settings');
		expect(steps.find((s) => s.id === 'project')?.actionLabel).toBe('Create project');
		expect(steps.find((s) => s.id === 'session')?.actionLabel).toBe('Add session');
		expect(steps.find((s) => s.id === 'sample')?.actionLabel).toBe('Try the sample');
		expect(steps.find((s) => s.id === 'name')?.actionLabel).toBeUndefined();
	});

	it('each step toggles independently of the others', () => {
		const cases: Array<[Partial<OnboardingInput>, string]> = [
			[{ userName: 'Ada' }, 'name'],
			[{ providerReady: true }, 'provider'],
			[{ projectCount: 1 }, 'project'],
			[{ sessionCount: 2 }, 'session'],
			[{ hasContent: true }, 'sample'],
		];
		for (const [patch, doneId] of cases) {
			const steps = computeOnboardingSteps({ ...fresh, ...patch });
			expect(steps.filter((s) => s.done).map((s) => s.id)).toEqual([doneId]);
		}
	});

	it('all-done input marks every step done', () => {
		const steps = computeOnboardingSteps({
			userName: 'Ada',
			providerReady: true,
			projectCount: 1,
			sessionCount: 1,
			hasContent: true,
		});
		expect(steps.every((s) => s.done)).toBe(true);
	});

	it('whitespace-only userName does not complete the name step', () => {
		const steps = computeOnboardingSteps({ ...fresh, userName: '   ' });
		expect(steps.find((s) => s.id === 'name')?.done).toBe(false);
	});

	it('undefined userName does not complete the name step', () => {
		const steps = computeOnboardingSteps({ ...fresh, userName: undefined });
		expect(steps.find((s) => s.id === 'name')?.done).toBe(false);
	});
});
