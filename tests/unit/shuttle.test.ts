import { describe, it, expect } from 'vitest';
import { shuttleStep, nextShuttleSpeed } from '$lib/shuttle';

describe('shuttleStep', () => {
	it('steps forward within bounds', () => {
		expect(shuttleStep(10, 1, 1, 100)).toBe(11);
	});

	it('steps backward within bounds', () => {
		expect(shuttleStep(10, -1, 1, 100)).toBe(9);
	});

	it('clamps at 0', () => {
		expect(shuttleStep(0, -1, 1, 100)).toBe(0);
		expect(shuttleStep(1, -1, 4, 100)).toBe(0);
	});

	it('clamps at total - 1', () => {
		expect(shuttleStep(99, 1, 1, 100)).toBe(99);
		expect(shuttleStep(98, 1, 4, 100)).toBe(99);
	});

	it('jumps by speed 4', () => {
		expect(shuttleStep(10, 1, 4, 100)).toBe(14);
		expect(shuttleStep(10, -1, 4, 100)).toBe(6);
	});

	it('returns 0 when total is 0', () => {
		expect(shuttleStep(5, 1, 1, 0)).toBe(0);
		expect(shuttleStep(5, -1, 1, 0)).toBe(0);
	});
});

describe('nextShuttleSpeed', () => {
	it('cycles 1 -> 2 -> 4 -> 1', () => {
		expect(nextShuttleSpeed(1)).toBe(2);
		expect(nextShuttleSpeed(2)).toBe(4);
		expect(nextShuttleSpeed(4)).toBe(1);
	});
});
