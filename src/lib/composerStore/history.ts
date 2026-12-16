// Per-session undo/redo history for the composer store.
//
// Plain snapshots of SessionData (serializable data): `last` is the most
// recently recorded state, and the undo/redo stacks hold prior snapshots.
// Recording happens BEFORE publish in notifyUpdate, so `last` is always the
// pre-mutation state pushed onto the undo stack when the next mutation
// lands. Undo/redo restore IN PLACE into the live session object (callers
// hold references to it) and never alias a stack snapshot into it.

import type { SessionData } from '$types';

const HISTORY_CAP = 100;

interface HistoryEntry {
  undoStack: SessionData[];
  redoStack: SessionData[];
  last: SessionData | null;
}

const entries = new Map<string, HistoryEntry>();

function cloneSession(session: SessionData): SessionData {
  if (typeof structuredClone === 'function') {
    return structuredClone(session);
  }
  return JSON.parse(JSON.stringify(session)) as SessionData;
}

function getOrCreateEntry(sessionId: string): HistoryEntry {
  let entry = entries.get(sessionId);
  if (!entry) {
    entry = { undoStack: [], redoStack: [], last: null };
    entries.set(sessionId, entry);
  }
  return entry;
}

function pushCapped(stack: SessionData[], snapshot: SessionData): void {
  stack.push(snapshot);
  while (stack.length > HISTORY_CAP) stack.shift();
}

function restoreInPlace(live: SessionData, target: SessionData): void {
  for (const key of Object.keys(live)) {
    delete (live as unknown as Record<string, unknown>)[key];
  }
  // Fresh clone: the popped snapshot must never be aliased into the live
  // session, or later mutations would corrupt history snapshots.
  Object.assign(live, cloneSession(target));
}

/** Seed history for a newly registered session: last = clone, stacks cleared. */
export function seedHistory(sessionId: string, session: SessionData): void {
  entries.set(sessionId, {
    undoStack: [],
    redoStack: [],
    last: cloneSession(session),
  });
}

/** Drop a session's history (eviction). */
export function forgetHistory(sessionId: string): void {
  entries.delete(sessionId);
}

/**
 * Record the session's current (already-mutated) state. Runs inside
 * notifyUpdate before publish: the previous `last` becomes undoable and the
 * redo stack is invalidated by the new mutation. An unseeded entry
 * (last === null) only establishes the baseline — nothing to undo yet.
 */
export function recordHistory(sessionId: string, session: SessionData): void {
  const entry = getOrCreateEntry(sessionId);
  if (entry.last !== null) {
    pushCapped(entry.undoStack, entry.last);
    entry.redoStack.length = 0;
  }
  entry.last = cloneSession(session);
}

/** Pop the undo target, push the live state onto redo, restore in place. */
export function undoHistory(sessionId: string, live: SessionData): boolean {
  const entry = entries.get(sessionId);
  if (!entry || entry.undoStack.length === 0) return false;
  pushCapped(entry.redoStack, cloneSession(live));
  const target = entry.undoStack.pop()!;
  restoreInPlace(live, target);
  entry.last = cloneSession(live);
  return true;
}

/** Mirror of undoHistory. */
export function redoHistory(sessionId: string, live: SessionData): boolean {
  const entry = entries.get(sessionId);
  if (!entry || entry.redoStack.length === 0) return false;
  pushCapped(entry.undoStack, cloneSession(live));
  const target = entry.redoStack.pop()!;
  restoreInPlace(live, target);
  entry.last = cloneSession(live);
  return true;
}

export function canUndoHistory(sessionId: string): boolean {
  const entry = entries.get(sessionId);
  return !!entry && entry.undoStack.length > 0;
}

export function canRedoHistory(sessionId: string): boolean {
  const entry = entries.get(sessionId);
  return !!entry && entry.redoStack.length > 0;
}
