// Settings dirty check (S3 — guarded close).
//
// The Settings modal compares its local draft against the live store to
// drive the save hint / Save button and to gate closing with unsaved
// changes. A plain JSON.stringify compare is order-sensitive: the same
// settings rebuilt with keys in a different order (e.g. after a JSON
// round-trip through persistence) would read as dirty forever. Sorting
// keys recursively makes key order irrelevant, undefined-valued
// properties are treated as absent (JSON semantics), and array order
// stays significant (a reordered list IS a change).

import type { Settings } from '$types';

function stableStringify(value: unknown): string {
	if (Array.isArray(value)) {
		return `[${value.map((v) => stableStringify(v)).join(',')}]`;
	}
	if (value !== null && typeof value === 'object') {
		const record = value as Record<string, unknown>;
		const keys = Object.keys(record)
			.filter((k) => record[k] !== undefined)
			.sort();
		return `{${keys.map((k) => `${JSON.stringify(k)}:${stableStringify(record[k])}`).join(',')}}`;
	}
	// Primitives + null. JSON.stringify(undefined) is undefined at the top
	// level (not reachable for Settings) and 'null' for NaN/Infinity —
	// normalize the undefined case so array slots stay positional.
	return JSON.stringify(value) ?? 'null';
}

/** True when the draft differs from the live settings in any value. */
export function settingsDirty(draft: Settings, current: Settings): boolean {
	return stableStringify(draft) !== stableStringify(current);
}
