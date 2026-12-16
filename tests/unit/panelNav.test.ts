/**
 * Unit tests for ProjectsPanel navigation helpers (S11): search filtering,
 * Recent ordering, pinned partitioning.
 */
import { describe, it, expect } from 'vitest';
import { filterPanelProjects, recentPanelSessions, pinnedPanelEntries } from '../../src/lib/panelNav';
import type { ProjectData, SessionData } from '../../src/types/app';

function sess(id: string, name: string, updatedAt = 0): SessionData {
  return { id, name, updatedAt } as SessionData;
}

function proj(id: string, name: string, sessions: SessionData[]): ProjectData {
  return { id, name, sessions } as ProjectData;
}

const tree: ProjectData[] = [
  proj('p1', 'Alpha', [sess('s1', 'Sunrise', 300), sess('s2', 'Storm', 100)]),
  proj('p2', 'Beta', [sess('s3', 'Harbor', 200), sess('s4', 'Sunset', 400)]),
];

describe('filterPanelProjects', () => {
  it('empty/blank query passes the tree through untouched', () => {
    const all = filterPanelProjects(tree, '  ');
    expect(all.map((f) => f.project.id)).toEqual(['p1', 'p2']);
    expect(all[0].sessions.map((s) => s.id)).toEqual(['s1', 's2']);
  });

  it('project-name match keeps ALL its sessions (case-insensitive)', () => {
    const out = filterPanelProjects(tree, 'ALPH');
    expect(out).toHaveLength(1);
    expect(out[0].project.id).toBe('p1');
    expect(out[0].sessions.map((s) => s.id)).toEqual(['s1', 's2']);
  });

  it('session-name match keeps only the matching sessions', () => {
    const out = filterPanelProjects(tree, 'sun');
    expect(out.map((f) => f.project.id)).toEqual(['p1', 'p2']);
    expect(out[0].sessions.map((s) => s.id)).toEqual(['s1']);
    expect(out[1].sessions.map((s) => s.id)).toEqual(['s4']);
  });

  it('no match anywhere yields an empty result', () => {
    expect(filterPanelProjects(tree, 'zzz')).toEqual([]);
  });
});

describe('recentPanelSessions', () => {
  it('sorts by updatedAt desc and respects the limit', () => {
    const recent = recentPanelSessions(tree, 3);
    expect(recent.map((r) => r.session.id)).toEqual(['s4', 's1', 's3']);
    expect(recent[0].project.id).toBe('p2');
  });

  it('breaks ties by session name for a stable order', () => {
    const tied = [proj('p', 'P', [sess('a', 'Bravo', 100), sess('b', 'Alpha', 100)])];
    expect(recentPanelSessions(tied).map((r) => r.session.id)).toEqual(['b', 'a']);
  });

  it('missing updatedAt sorts last instead of crashing', () => {
    const sparse = [proj('p', 'P', [sess('x', 'NoDate', undefined as unknown as number), sess('y', 'Dated', 5)])];
    expect(recentPanelSessions(sparse).map((r) => r.session.id)).toEqual(['y', 'x']);
  });
});

describe('pinnedPanelEntries', () => {
  it('partitions pinned projects and sessions in tree order', () => {
    const pinned = pinnedPanelEntries(tree, ['p2'], ['s2', 's4']);
    expect(pinned.projects.map((p) => p.id)).toEqual(['p2']);
    expect(pinned.sessions.map((e) => e.session.id)).toEqual(['s2', 's4']);
    expect(pinned.sessions[0].project.id).toBe('p1');
  });

  it('stale pin ids match nothing', () => {
    const pinned = pinnedPanelEntries(tree, ['gone'], ['alsogone']);
    expect(pinned.projects).toEqual([]);
    expect(pinned.sessions).toEqual([]);
  });
});
