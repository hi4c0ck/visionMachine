/**
 * Unit tests for S18 pure secret-location logic: account naming,
 * collection/dedup, sanitizing (keys retained, values blanked), applying.
 * The async keychain IPC in store.ts is not exercised here.
 */
import { describe, it, expect } from 'vitest';
import type { Settings } from '../../src/types';
import {
  secretAccount,
  collectAccounts,
  collectSecrets,
  sanitizedSettings,
  applySecrets,
} from '../../src/lib/settings/secrets';

function fakeSettings(): Settings {
  return {
    providers: {
      image: {
        preset: 'agnes',
        baseUrl: 'https://example.invalid',
        apiKey: 'live-key',
        model: 'm1',
        verified: [],
        apiKeysByPreset: { agnes: 'live-key', openai: 'other-key', empty: '' },
      },
      video: {
        preset: 'wan2gp',
        baseUrl: '',
        apiKey: '',
        model: 'm2',
        verified: [],
      },
    },
  } as unknown as Settings;
}

describe('secretAccount', () => {
  it('namespaces by profile, kind, preset', () => {
    expect(secretAccount('p1', 'image', 'agnes')).toBe('api-key:p1:image:agnes');
  });
});

describe('collectSecrets', () => {
  it('collects non-empty keys, map wins over live slot for same account', () => {
    const out = collectSecrets(fakeSettings(), 'p1');
    expect(out).toEqual([
      { account: 'api-key:p1:image:agnes', value: 'live-key' },
      { account: 'api-key:p1:image:openai', value: 'other-key' },
    ]);
  });

  it('empty settings still discover the live preset account from keychain', () => {
    const s = { providers: { image: { preset: 'x', apiKey: '', model: '' } } } as unknown as Settings;
    expect(collectSecrets(s, 'p1')).toEqual([]);
    // S18: even a fully-sanitized blob must discover the live preset account
    // so the keychain entry can be re-hydrated on load.
    expect(collectAccounts(s, 'p1')).toEqual(['api-key:p1:image:x']);
  });
});

describe('collectAccounts', () => {
  it('discovers accounts from map keys even when values are sanitized empty', () => {
    expect(collectAccounts(fakeSettings(), 'p1')).toContain('api-key:p1:image:empty');
    expect(collectAccounts(fakeSettings(), 'p1')).toContain('api-key:p1:image:agnes');
  });
});

describe('sanitizedSettings', () => {
  it('blanks values, retains map keys, leaves the original untouched', () => {
    const s = fakeSettings();
    const clean = sanitizedSettings(s);
    const slot = (clean as any).providers.image;
    expect(slot.apiKey).toBe('');
    expect(slot.apiKeysByPreset).toEqual({ agnes: '', openai: '', empty: '' });
    expect((s as any).providers.image.apiKey).toBe('live-key');
  });
});

describe('applySecrets', () => {
  it('fills map entries and the live slot key from keychain values', () => {
    const clean = sanitizedSettings(fakeSettings());
    const values = new Map([
      ['api-key:p1:image:agnes', 'kc-agnes'],
      ['api-key:p1:image:openai', 'kc-openai'],
    ]);
    const hydrated = applySecrets(clean, 'p1', values) as any;
    expect(hydrated.providers.image.apiKey).toBe('kc-agnes');
    expect(hydrated.providers.image.apiKeysByPreset.openai).toBe('kc-openai');
    // Sanitized input not mutated.
    expect((clean as any).providers.image.apiKey).toBe('');
  });

  it('round-trips: collect(sanitized(applySecrets(x))) returns the applied secrets', () => {
    const values = new Map([['api-key:p1:image:agnes', 'kc-agnes']]);
    const hydrated = applySecrets(sanitizedSettings(fakeSettings()), 'p1', values);
    expect(collectSecrets(hydrated, 'p1')).toEqual([{ account: 'api-key:p1:image:agnes', value: 'kc-agnes' }]);
  });
});
