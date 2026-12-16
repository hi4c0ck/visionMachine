/**
 * Unit tests for the S14 plain-language failure layer: error classification
 * (cause → next action), secret redaction, diagnostics bundle shape.
 */
import { describe, it, expect } from 'vitest';
import {
  plainFailureFor,
  redactDiagnostics,
  buildDiagnosticsBundle,
  stageKindLabel,
} from '../../src/lib/generationErrors';

describe('plainFailureFor classification', () => {
  it('auth failures point at the provider key settings', () => {
    const p = plainFailureFor('HTTP 401 Unauthorized: invalid api key');
    expect(p.headline).toContain('API key');
    expect(p.nextAction).toContain('Settings');
    expect(p.detail).toBe('HTTP 401 Unauthorized: invalid api key');
  });

  it('429 / rate limit is framed as provider-busy, not user error', () => {
    const p = plainFailureFor('HTTP 429 (agnes-img-2): rate limited');
    expect(p.headline).toContain('busy');
    expect(p.nextAction).toContain('minute');
  });

  it('timeouts/network errors say connection, check VPN/proxy', () => {
    const p = plainFailureFor('Error: connect ECONNREFUSED 10.0.0.1:443');
    expect(p.headline).toContain('reach the provider');
    expect(p.nextAction).toContain('connection');
  });

  it('policy refusals point at prompt wording', () => {
    const p = plainFailureFor('content policy violation: prompt refused by safety filter');
    expect(p.headline).toContain('refused');
    expect(p.nextAction).toContain('prompt');
  });

  it('compose/ffmpeg failures point at Output → Compose', () => {
    const p = plainFailureFor('ffmpeg compose failed: source missing');
    expect(p.headline).toContain('assemble');
    expect(p.nextAction).toContain('Compose');
  });

  it('5xx is provider-side; fallback keeps the raw first line as cause', () => {
    expect(plainFailureFor('HTTP 502 Bad Gateway').headline).toContain('internal error');
    const p = plainFailureFor('something entirely novel happened\nsecond line');
    expect(p.headline).toBe('Generation failed');
    expect(p.cause).toContain('something entirely novel');
    expect(p.detail).toContain('second line');
  });

  it('cancelled is its own plain outcome', () => {
    const p = plainFailureFor('', { cancelled: true });
    expect(p.headline).toBe('Generation cancelled');
    expect(p.nextAction).toContain('again');
  });
});

describe('redactDiagnostics', () => {
  it('scrubs assigned credentials and bearer tokens', () => {
    const out = redactDiagnostics('api_key=sk-live-1234567890 Authorization: Bearer abcdefghij token: tokval123');
    expect(out).not.toContain('sk-live');
    expect(out).not.toContain('abcdefghij');
    expect(out).not.toContain('tokval123');
    expect(out).toContain('<redacted>');
  });

  it('truncates long data URIs to a marker', () => {
    const uri = `data:image/png;base64,${'A'.repeat(500)}`;
    const out = redactDiagnostics(`image: ${uri}`);
    expect(out).not.toContain('A'.repeat(100));
    expect(out).toContain('<redacted');
    expect(out).toContain('chars>');
  });

  it('leaves ordinary prose untouched', () => {
    const s = 'HTTP 429 rate limited, retry in a minute';
    expect(redactDiagnostics(s)).toBe(s);
  });
});

describe('stageKindLabel', () => {
  it('maps engine kinds to user words, passes unknowns through', () => {
    expect(stageKindLabel('keyframe')).toBe('Keyframe image');
    expect(stageKindLabel('Video')).toBe('Video clip');
    expect(stageKindLabel('compose')).toBe('Stitching video');
    expect(stageKindLabel('upscale')).toBe('upscale');
  });
});

describe('buildDiagnosticsBundle', () => {
  it('contains headline/cause/action + redacted raw error and stage rollup', () => {
    const raw = 'HTTP 401 api_key=sk-secretvalue99';
    const plain = plainFailureFor(raw);
    const bundle = buildDiagnosticsBundle({
      raw,
      plain,
      taskId: 'task-1',
      status: 'error',
      appVersion: '0.7.11',
      when: new Date('2026-12-16T10:00:00.000Z'),
      stages: [
        { id: 's1', label: 'Keyframe 1', kind: 'keyframe', status: 'error', error: 'HTTP 401 api_key=sk-secretvalue99' },
        { id: 's2', label: 'Pipe 1 video', kind: 'video', status: 'pending' },
      ],
    });
    expect(bundle).toContain('VisionMachine diagnostics');
    expect(bundle).toContain('2026-12-16T10:00:00.000Z');
    expect(bundle).toContain('Version: 0.7.11');
    expect(bundle).toContain(`Headline: ${plain.headline}`);
    expect(bundle).toContain(`Next action: ${plain.nextAction}`);
    expect(bundle).toContain('[error] Keyframe image "Keyframe 1"');
    expect(bundle).toContain('[pending] Video clip "Pipe 1 video"');
    expect(bundle).not.toContain('sk-secretvalue99');
  });
});
