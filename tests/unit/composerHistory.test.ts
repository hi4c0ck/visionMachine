/**
 * Unit tests for composerStore undo/redo history
 * (src/lib/composerStore/history.ts, via src/lib/composerStore/index.ts).
 *
 * Sessions are seeded through hydrateSessions (the production registration
 * path that seeds history). The sessions Map is a module singleton, so each
 * test uses a UNIQUE session id instead of clearing shared state.
 */
import { describe, it, expect, vi } from 'vitest';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

import {
  sessions,
  hydrateSessions,
  addPipe,
  updateQ,
  undo,
  redo,
  canUndo,
  canRedo,
} from '../../src/lib/composerStore';
import type { SessionData, PipeRow } from '../../src/types/app';

let counter = 0;
function uniqueId(prefix: string): string {
  counter += 1;
  return `${prefix}-${counter}-${Date.now()}`;
}

function makePipe(id: string, overrides: Partial<PipeRow> = {}): PipeRow {
  return {
    id,
    name: 'Pipe 1',
    lengthFrames: 121,
    qValue: 10,
    cValue: 7,
    orderIndex: 0,
    keyframes: [],
    subjectReferences: [],
    elements: [],
    lastGeneration: null,
    ...overrides,
  };
}

function createMockSession(id: string, pipes: PipeRow[] = []): SessionData {
  return {
    id,
    name: 'Test',
    createdAt: 1700000000000,
    updatedAt: 1700000000000,
    directoryPath: 'C:/t',
    pipes,
    fps: 24,
    resolution: '720p',
    orientation: 'horizontal',
    totalGeneratedFrames: 0,
  };
}

/** Seed via the bound hydrateSessions export (registers + seeds history). */
async function seed(id: string, pipes: PipeRow[] = []): Promise<SessionData> {
  const session = createMockSession(id, pipes);
  await hydrateSessions([session]);
  return sessions.get(id)!;
}

function snapshot(id: string): SessionData {
  return JSON.parse(JSON.stringify(sessions.get(id))) as SessionData;
}

describe('Composer store undo/redo history', () => {
  it('the final-cut slice is NOT part of the shared session object (separate save piece)', async () => {
    const id = uniqueId('hist-cut');
    const session = await seed(id);
    // Architectural invariant (owner decision 2026-12-21: "save by pieces"): the
    // R7 Cut-tab model lives in its OWN composers.final_cut_json column, read /
    // written through get_final_cut / save_final_cut. It is NOT a key on the
    // shared SessionData, so the store's session object — the one undo/redo
    // structuredClone()s — can never carry a live Svelte proxy and therefore
    // never hits the DataCloneError the earlier embedded-sidecar build did.
    expect('sessionFinalCut' in session).toBe(false);
    // The shared object is cloneable by construction (the history path).
    const cloned = structuredClone(sessions.get(id)!);
    expect(cloned.id).toBe(session.id);
    expect(cloned.pipes).toEqual(session.pipes);
  });

  it('addPipe -> canUndo -> undo restores seeded 0 pipes -> redo brings the pipe back', async () => {
    const id = uniqueId('hist-basic');
    const session = await seed(id);
    expect(session.pipes).toHaveLength(0);
    expect(canUndo(id)).toBe(false);
    expect(canRedo(id)).toBe(false);

    await addPipe(id);
    expect(sessions.get(id)!.pipes).toHaveLength(1);
    expect(canUndo(id)).toBe(true);

    expect(undo(id)).toBe(true);
    expect(sessions.get(id)!.pipes).toHaveLength(0);
    expect(canRedo(id)).toBe(true);
    expect(canUndo(id)).toBe(false);

    expect(redo(id)).toBe(true);
    expect(sessions.get(id)!.pipes).toHaveLength(1);
    expect(canUndo(id)).toBe(true);
    expect(canRedo(id)).toBe(false);
  });

  it('seed-state pin: one mutation then undo returns EXACTLY to the seeded state', async () => {
    const id = uniqueId('hist-seed');
    const pipeId = uniqueId('pipe-seed');
    await seed(id, [makePipe(pipeId, { qValue: 10 })]);
    const seeded = snapshot(id);

    await updateQ(id, pipeId, 20);
    expect(sessions.get(id)!.pipes[0].qValue).toBe(20);
    expect(canUndo(id)).toBe(true);

    expect(undo(id)).toBe(true);
    expect(sessions.get(id)).toEqual(seeded);
    expect(canUndo(id)).toBe(false);

    expect(redo(id)).toBe(true);
    expect(sessions.get(id)!.pipes[0].qValue).toBe(20);
  });

  it('a new mutation after undo clears the redo stack', async () => {
    const id = uniqueId('hist-clear-redo');
    await seed(id);

    await addPipe(id);
    expect(undo(id)).toBe(true);
    expect(canRedo(id)).toBe(true);

    await addPipe(id);
    expect(canRedo(id)).toBe(false);
    expect(redo(id)).toBe(false);
  });

  it('undo/redo on empty stacks return false and leave state untouched', async () => {
    const id = uniqueId('hist-empty');
    await seed(id, [makePipe(uniqueId('pipe-empty'))]);
    const before = snapshot(id);

    expect(undo(id)).toBe(false);
    expect(redo(id)).toBe(false);
    expect(sessions.get(id)).toEqual(before);

    // Unknown session ids are likewise inert.
    const unknown = uniqueId('hist-unknown');
    expect(canUndo(unknown)).toBe(false);
    expect(canRedo(unknown)).toBe(false);
    expect(undo(unknown)).toBe(false);
    expect(redo(unknown)).toBe(false);
  });

  it('two sessions are independent: undo on A does not touch B', async () => {
    const idA = uniqueId('hist-a');
    const idB = uniqueId('hist-b');
    await seed(idA);
    await seed(idB);

    await addPipe(idA);
    await addPipe(idB);
    const bBefore = snapshot(idB);

    expect(undo(idA)).toBe(true);
    expect(sessions.get(idA)!.pipes).toHaveLength(0);
    expect(sessions.get(idB)).toEqual(bBefore);
    expect(sessions.get(idB)!.pipes).toHaveLength(1);
    expect(canUndo(idB)).toBe(true);
    expect(canRedo(idB)).toBe(false);

    expect(undo(idB)).toBe(true);
    expect(sessions.get(idB)!.pipes).toHaveLength(0);
    expect(sessions.get(idA)!.pipes).toHaveLength(0);
  });

  it('cap: 1 addPipe + 105 updateQ mutations yield exactly 100 successful undos', async () => {
    const id = uniqueId('hist-cap');
    await seed(id);

    await addPipe(id);
    const pipeId = sessions.get(id)!.pipes[0].id;
    for (let i = 0; i < 105; i++) {
      // Distinct input values per mutation (store clamps to its Q range;
      // every successful updateQ still routes through notifyUpdate).
      await updateQ(id, pipeId, 1000 + i);
    }

    let undos = 0;
    while (undo(id)) undos += 1;
    expect(undos).toBe(100);
    expect(canUndo(id)).toBe(false);
  });
});
