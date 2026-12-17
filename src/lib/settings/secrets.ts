// Pure secret-location logic for OS-keychain key storage (S18, §P3).
//
// Provider API keys must never rest in the settings JSON blob (SQLite /
// localStorage) on desktop: persistNow() extracts them into the OS
// keychain (Rust `keychain_*` commands) and persists sanitized settings;
// loadSettings hydrates them back BEFORE normalizeSettings (whose
// empty-value filtering would drop sanitized map entries). This module
// is the pure half — account naming, collection, sanitizing, applying;
// the async IPC lives in store.ts.
import type { Settings } from '$types';

export interface SecretEntry {
  account: string;
  value: string;
}

export function secretAccount(profileId: string, kind: string, presetId: string): string {
  return `api-key:${profileId}:${kind}:${presetId}`;
}

interface SlotLike {
  apiKey?: string;
  preset?: string;
  apiKeysByPreset?: Record<string, string>;
}

function slotsOf(settings: Settings): Array<[string, SlotLike]> {
  const providers = (settings as { providers?: Record<string, SlotLike> }).providers ?? {};
  return Object.entries(providers);
}

/**
 * Accounts that may hold keys (hydration discovery): every preset in the
 * per-preset map (keys survive sanitizing with empty values) plus the
 * live slot preset when its apiKey is set.
 */
export function collectAccounts(settings: Settings, profileId: string): string[] {
  const out = new Set<string>();
  for (const [kind, slot] of slotsOf(settings)) {
    for (const presetId of Object.keys(slot.apiKeysByPreset ?? {})) {
      out.add(secretAccount(profileId, kind, presetId));
    }
    // Always discover the live preset's keychain account, not just when
    // apiKey is non-empty: after S18 sanitization the blob has apiKey = ''
    // but the keychain entry for the active preset still exists and must
    // be re-hydrated on load. Without this, a fully-sanitized blob
    // discovers zero accounts and the key is silently lost on restart.
    const livePreset = slot.preset ?? 'current';
    out.add(secretAccount(profileId, kind, livePreset));
  }
  return [...out];
}

/** Non-empty secrets currently in the settings object (migration source).
 *  The per-preset map wins over the live slot key for the same account. */
export function collectSecrets(settings: Settings, profileId: string): SecretEntry[] {
  const byAccount = new Map<string, string>();
  for (const [kind, slot] of slotsOf(settings)) {
    if (slot.apiKey) byAccount.set(secretAccount(profileId, kind, slot.preset ?? 'current'), slot.apiKey);
    for (const [presetId, key] of Object.entries(slot.apiKeysByPreset ?? {})) {
      if (key) byAccount.set(secretAccount(profileId, kind, presetId), key);
    }
  }
  return [...byAccount].map(([account, value]) => ({ account, value }));
}

/** Deep clone with every secret blanked. Map KEYS are retained (values
 *  emptied) so hydration can rediscover accounts on the next load. */
export function sanitizedSettings(settings: Settings): Settings {
  const clone = JSON.parse(JSON.stringify(settings)) as Settings;
  for (const [, slot] of slotsOf(clone)) {
    if (typeof slot.apiKey === 'string') slot.apiKey = '';
    if (slot.apiKeysByPreset) {
      for (const k of Object.keys(slot.apiKeysByPreset)) slot.apiKeysByPreset[k] = '';
    }
  }
  return clone;
}

/** Deep clone with keychain values applied (pre-normalize hydration). */
export function applySecrets(settings: Settings, profileId: string, values: Map<string, string>): Settings {
  const clone = JSON.parse(JSON.stringify(settings)) as Settings;
  for (const [kind, slot] of slotsOf(clone)) {
    for (const presetId of Object.keys(slot.apiKeysByPreset ?? {})) {
      const v = values.get(secretAccount(profileId, kind, presetId));
      if (v && slot.apiKeysByPreset) slot.apiKeysByPreset[presetId] = v;
    }
    const livePreset = slot.preset ?? 'current';
    const live = values.get(secretAccount(profileId, kind, livePreset));
    if (live) {
      slot.apiKey = live;
      slot.apiKeysByPreset = { ...(slot.apiKeysByPreset ?? {}), [livePreset]: live };
    }
  }
  return clone;
}
