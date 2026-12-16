// Onboarding checklist derivation (S6): pure mapping from workspace state
// to the "Getting started" steps shown in ProjectsPanel. Kept free of
// Svelte/store imports so the progression logic is unit-testable and the
// panel stays a dumb renderer of the steps it is handed.

export type OnboardingStepId = 'name' | 'provider' | 'project' | 'session' | 'sample';

export interface OnboardingStep {
	id: OnboardingStepId;
	label: string;
	done: boolean;
	actionLabel?: string;
}

export interface OnboardingInput {
	userName: string | null | undefined;
	providerReady: boolean;
	projectCount: number;
	sessionCount: number;
	hasContent: boolean;
}

export function computeOnboardingSteps(input: OnboardingInput): OnboardingStep[] {
	return [
		{ id: 'name', label: 'Name your workspace', done: !!input.userName?.trim() },
		{ id: 'provider', label: 'Connect a provider (API key)', done: input.providerReady, actionLabel: 'Open settings' },
		{ id: 'project', label: 'Create a project', done: input.projectCount > 0, actionLabel: 'Create project' },
		{ id: 'session', label: 'Add a session', done: input.sessionCount > 0, actionLabel: 'Add session' },
		{ id: 'sample', label: 'Run the sample — or generate anything', done: input.hasContent, actionLabel: 'Try the sample' },
	];
}
