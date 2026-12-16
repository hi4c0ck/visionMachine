// Pure shuttle-step math for the Workspace keyboard layer (S8).
// J/L keys step the playhead repeatedly at an escalating speed; these
// helpers keep the arithmetic (and its clamping) out of the component.

/** Next frame after one shuttle tick, clamped into [0, total - 1]. */
export function shuttleStep(frame: number, dir: -1 | 1, speed: number, total: number): number {
	if (total <= 0) return 0;
	const max = total - 1;
	return Math.min(max, Math.max(0, frame + dir * speed));
}

/** Escalate a shuttle speed on repeat J/L presses: 1 -> 2 -> 4 -> 1 … */
export function nextShuttleSpeed(current: number): number {
	return current >= 4 ? 1 : current * 2;
}
