// ProjectsPanel navigation helpers (guide §P1.12 / S11): search filtering,
// the Recent section ordering, and the Pinned partition. Pure functions over
// the projects tree — the panel renders exactly what these return.

import type { ProjectData, SessionData } from '$types';

export interface PanelProjectFilter {
  project: ProjectData;
  /** Sessions to show under the project (all of them on a project-name
   *  match or with an empty query; only the matches on a session-name
   *  match). */
  sessions: SessionData[];
}

/**
 * Filter projects/sessions by a case-insensitive substring query. Empty
 * query is a pass-through (every project with all its sessions, in tree
 * order). A project-name match keeps ALL its sessions so the list stays
 * stable while typing; a session-name match keeps only matching sessions.
 */
export function filterPanelProjects(
  projects: readonly ProjectData[],
  query: string,
): PanelProjectFilter[] {
  const q = query.trim().toLowerCase();
  if (!q) return projects.map((project) => ({ project, sessions: project.sessions }));
  const out: PanelProjectFilter[] = [];
  for (const project of projects) {
    if (project.name.toLowerCase().includes(q)) {
      out.push({ project, sessions: project.sessions });
      continue;
    }
    const sessions = project.sessions.filter((s) => s.name.toLowerCase().includes(q));
    if (sessions.length > 0) out.push({ project, sessions });
  }
  return out;
}

export interface RecentSessionEntry {
  session: SessionData;
  project: ProjectData;
}

/**
 * Most recently updated sessions across all projects (the Recent section),
 * newest first; name breaks ties so the order is stable between renders.
 */
export function recentPanelSessions(
  projects: readonly ProjectData[],
  limit = 5,
): RecentSessionEntry[] {
  const all: RecentSessionEntry[] = [];
  for (const project of projects) {
    for (const session of project.sessions) all.push({ session, project });
  }
  all.sort(
    (a, b) =>
      (b.session.updatedAt || 0) - (a.session.updatedAt || 0) ||
      a.session.name.localeCompare(b.session.name),
  );
  return all.slice(0, Math.max(0, limit));
}

export interface PinnedPanelEntries {
  projects: ProjectData[];
  sessions: RecentSessionEntry[];
}

/** Partition the tree by the user's pinned project/session ids (tree order
 *  preserved within each group; stale ids simply match nothing). */
export function pinnedPanelEntries(
  projects: readonly ProjectData[],
  pinnedProjectIds: readonly string[],
  pinnedSessionIds: readonly string[],
): PinnedPanelEntries {
  const pp = new Set(pinnedProjectIds);
  const ps = new Set(pinnedSessionIds);
  const sessions: RecentSessionEntry[] = [];
  for (const project of projects) {
    for (const session of project.sessions) {
      if (ps.has(session.id)) sessions.push({ session, project });
    }
  }
  return {
    projects: projects.filter((p) => pp.has(p.id)),
    sessions,
  };
}
