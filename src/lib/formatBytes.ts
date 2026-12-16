// Human-readable byte sizes for storage/export readouts (S5).
// 1024-based: B / KiB / MiB / GiB / TiB. Non-finite or negative input is
// treated as 0 so a bad backend value never renders "NaN undefined".

const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB'] as const;

export function formatBytes(bytes: number): string {
	if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
	if (bytes < 1024) return `${Math.floor(bytes)} B`;

	let value = bytes;
	let unitIndex = 0;
	while (value >= 1024 && unitIndex < UNITS.length - 1) {
		value /= 1024;
		unitIndex += 1;
	}

	const decimals = value >= 100 ? 0 : value >= 10 ? 1 : 2;
	// toFixed, then trim trailing zeros (and a bare trailing dot) so
	// 1.50 KiB reads "1.5 KiB" and 1.00 MiB reads "1 MiB".
	const text = value.toFixed(decimals).replace(/\.?0+$/, '');
	return `${text} ${UNITS[unitIndex]}`;
}
