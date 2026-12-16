import { describe, it, expect } from 'vitest';
import { formatBytes } from '$lib/formatBytes';

describe('formatBytes', () => {
	it('zero renders as 0 B', () => {
		expect(formatBytes(0)).toBe('0 B');
	});

	it('sub-KiB values render as plain bytes', () => {
		expect(formatBytes(512)).toBe('512 B');
	});

	it('KiB boundary renders as 1 KiB', () => {
		expect(formatBytes(1024)).toBe('1 KiB');
	});

	it('fractional KiB renders as 1.5 KiB', () => {
		expect(formatBytes(1536)).toBe('1.5 KiB');
	});

	it('MiB boundary trims trailing zeros', () => {
		expect(formatBytes(1048576)).toBe('1 MiB');
	});

	it('GiB fractional value keeps one significant decimal', () => {
		expect(formatBytes(2684354560)).toBe('2.5 GiB');
	});

	it('negative and non-finite input fall back to 0 B', () => {
		expect(formatBytes(-5)).toBe('0 B');
		expect(formatBytes(NaN)).toBe('0 B');
		expect(formatBytes(Infinity)).toBe('0 B');
	});
});
