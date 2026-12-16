/**
 * Unit tests for settingsDirty (S3 — guarded close).
 * Pins the stable-compare semantics the Settings modal's dirty gate and
 * discard confirmation rely on: key order irrelevant, undefined == absent,
 * array order significant, nested value changes detected.
 */
import { describe, it, expect } from 'vitest';
import type { Settings } from '../../src/types';
import { DEFAULT_SETTINGS } from '../../src/lib/settings/guards';
import { settingsDirty } from '../../src/lib/settings/dirty';

function makeSettings(): Settings {
  return JSON.parse(JSON.stringify(DEFAULT_SETTINGS)) as Settings;
}

describe('settingsDirty', () => {
  it('reports identical deep-equal settings as clean', () => {
    expect(settingsDirty(makeSettings(), makeSettings())).toBe(false);
  });

  it('ignores object key order at every depth (stable stringify)', () => {
    // Hand-reordered JSON: top-level and nested keys in a different order
    // than the first fixture. A plain JSON.stringify compare would call
    // these different — that is exactly the bug class this pins.
    const a = JSON.parse(
      '{"profile":{"displayName":"n","theme":"t","layout":"l"},' +
        '"providers":{"video":{"preset":"agnes","baseUrl":"https://x","apiKey":"k","model":"m"}}}',
    ) as Settings;
    const b = JSON.parse(
      '{"providers":{"video":{"model":"m","apiKey":"k","baseUrl":"https://x","preset":"agnes"}},' +
        '"profile":{"layout":"l","theme":"t","displayName":"n"}}',
    ) as Settings;
    expect(JSON.stringify(a)).not.toBe(JSON.stringify(b));
    expect(settingsDirty(a, b)).toBe(false);
  });

  it('detects a nested provider-slot apiKey change', () => {
    const draft = makeSettings();
    draft.providers.video.apiKey = 'sk-just-entered';
    expect(settingsDirty(draft, makeSettings())).toBe(true);
  });

  it('treats an undefined-valued field as absent', () => {
    const withUndefined = makeSettings();
    withUndefined.providers.video.apiKeysByPreset = undefined;
    expect(settingsDirty(withUndefined, makeSettings())).toBe(false);
    // And the reverse direction (absent vs undefined) is equally clean.
    expect(settingsDirty(makeSettings(), withUndefined)).toBe(false);
  });

  it('treats array order as significant', () => {
    const draft = makeSettings();
    draft.providers.video.verified = ['agnes-video-2.5', 'agnes-video-2.5-flash'];
    const reordered = makeSettings();
    reordered.providers.video.verified = ['agnes-video-2.5-flash', 'agnes-video-2.5'];
    expect(settingsDirty(draft, reordered)).toBe(true);
    // Same order is clean.
    const same = makeSettings();
    same.providers.video.verified = ['agnes-video-2.5', 'agnes-video-2.5-flash'];
    expect(settingsDirty(draft, same)).toBe(false);
  });
});
