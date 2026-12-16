/**
 * Unit tests for the S16 A/B compare pane resolution (pure helper).
 */
import { describe, it, expect } from 'vitest';
import { comparePanes, type PieceHistoryEntry } from '../../src/lib/pieceGeneration';

const e = (localPath: string, remoteUrl?: string): PieceHistoryEntry => ({
  ts: 0,
  model: 'm',
  localPath,
  remoteUrl: remoteUrl ?? null,
});

const entries = [e('/new.png', 'https://cdn/new.png'), e('/mid.png'), e('/old.png', 'https://cdn/old.png')];

describe('comparePanes', () => {
  it('empty history yields no panes', () => {
    expect(comparePanes([], '/x.png', '', null)).toEqual({ a: null, b: null });
  });

  it('A matches the saved generation by local path', () => {
    expect(comparePanes(entries, '/old.png', '', null).a).toBe(2);
  });

  it('A falls back to remote URL match, then to newest (index 0)', () => {
    expect(comparePanes(entries, '', 'https://cdn/old.png', null).a).toBe(2);
    expect(comparePanes(entries, '/missing.png', '', null).a).toBe(0);
    expect(comparePanes(entries, '', '', null).a).toBe(0);
  });

  it('B follows the strip selection; out-of-range falls back to newest', () => {
    expect(comparePanes(entries, '/old.png', '', 1).b).toBe(1);
    expect(comparePanes(entries, '/old.png', '', 99).b).toBe(0);
    expect(comparePanes(entries, '/old.png', '', -1).b).toBe(0);
    expect(comparePanes(entries, '/old.png', '', null).b).toBe(0);
  });
});
