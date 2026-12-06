# S1 — Delete safety: confirm + soft-delete (trash) + undo

> Guide step **S1** (`docs/product-quality-guide.md` §P0.1). Execute surgically:
> only the fixes listed below. Gates: `cargo test`, `npx vitest run`
> (`npm test`), `npm run check`, `npm run build`. **Never commit/push without
> explicit owner order.** Branch: current working branch, changes left
> uncommitted for owner review.

## Evidence (2026-12-05)

- `ProjectsPanel.svelte:141-144,194-197` — trash buttons call delete
  handlers directly.
- `Workspace.svelte` `handleDeleteProject` / `handleDeleteSession` invoke
  backend `delete_project` / `delete_session` immediately (FK cascade:
  sessions, composers, session_settings, generated frames/files,
  generation tasks/logs — `storage/db.rs:509,813`). No confirm, no undo;
  backend errors are `console.error`-only.
- Precedent that already confirms: account delete
  (`WelcomeDeleteModal.svelte`, stats + opt-in checkbox).

## Locked decisions

1. **Soft-delete = tombstone.** New `deleted_at` columns on `projects` and
   `sessions`. All data/media stays on disk until explicit permanent purge.
2. **Purge = existing cascade.** `delete_project` / `delete_session`
   commands keep their hard-cascade implementations unchanged; from now on
   they are only called from Trash → "Delete permanently" (behind confirm).
3. **Projects require typed-name confirmation** (soft-delete and purge);
   sessions confirm with one click. Cancel is the default-focused button.
4. **Undo toast 15 s** after a soft-delete, via extended `flashToast`
   action button → restore command.
5. **Trash is visible** in `ProjectsPanel` (collapsed section, only when
   non-empty): Restore / Delete-permanently per item. No auto-purge timer
   in S1 (manual purge only; cadence is a later step).
6. **Pipe removal gets the same confirm modal** (no typing). Segment/tag/
   global/sound/keyframe/subject micro-removes stay immediate — see audit
   table; their undo needs a restore-with-id store API = **S2**, modal
   guards there would be click fatigue for frequent micro-ops.

## B1 — Backend: tombstone columns + storage methods (`storage/db.rs`)

- Additive tolerant columns, following the 0011/0012 pattern:
  `run_additive_soft_delete_columns()` called from `migrate()` —
  `ALTER TABLE projects ADD COLUMN deleted_at TEXT`,
  `ALTER TABLE sessions ADD COLUMN deleted_at TEXT`, duplicate-column
  errors ignored. Document the shape in
  `migrations/0013_soft_delete_tombstones.sql` (not `include_str!`d —
  same precedent as 0011/0012).
- `list_projects`: add `AND deleted_at IS NULL`.
- `list_sessions`: add `AND s.deleted_at IS NULL AND p.deleted_at IS NULL`
  (sessions under a trashed project stay invisible).
- `duplicate_session` source select: active rows only
  (`AND deleted_at IS NULL`).
- New methods:
  - `soft_delete_project(id)` / `soft_delete_session(id)` —
    `SET deleted_at = datetime('now') WHERE id = ? AND deleted_at IS NULL`;
    0 rows → `Err("… not found or already in trash")`.
  - `restore_project(id)` — clear tombstone; 0 rows → Err.
  - `restore_session(id)` — if parent project is tombstoned, Err
    ("restore its project first"); else clear tombstone.
  - `list_trash(profile_id)` → projects (`kind:"project"`, `session_count` =
    live session count) + sessions whose parent is active
    (`kind:"session"`, `project_name`), each ordered `deleted_at DESC`.
    Sessions under a trashed project are **not** listed individually
    (they ride with the project entry).

## B2 — Commands (`commands/projects.rs`, `commands/sessions.rs`, `lib.rs`)

- `soft_delete_project`, `restore_project`, `list_trash` (inputs mirror
  existing `DeleteProjectInput` / `ListProjectsInput` shapes).
- `soft_delete_session`, `restore_session` (mirror `DeleteSessionInput`).
- Register all five in `generate_handler!` next to their siblings.
- Update the `delete_project` / `delete_session` doc comments: permanent
  purge entry points, only reachable from Trash behind confirm.

## B3 — `flashToast` action support (`src/lib/flashToast.ts`)

- Backwards-compatible: `flashToast(message, kind?, opts?)` where
  `opts = { actionLabel?, onAction?, durationMs? }` (default 3500 ms).
- Optional action renders a real `<button>` after the message span;
  click → dismiss + `onAction()`. Toasts get class `vm-toast` and stack
  upward (bottom offset by existing toast count) so an Undo toast never
  hides under another toast.

## B4 — `ConfirmDeleteModal.svelte` (new, `src/components/`)

Modelled on `WelcomeDeleteModal` (shared `composer-modal.css` chrome).
Props: `item { kind, name } | null`, `detail: string`, `sessionCount?`,
`permanent?: boolean`, `requireTypedName?: boolean`, `busy?`, `onConfirm`,
`onCancel`.

- Title: soft → `Move “{name}” to trash?`;
  permanent → `Delete “{name}” permanently?`
- Body: soft → explains restore paths (Undo toast / Trash) and that nothing
  is deleted yet; permanent → cannot-be-undone warning. Project
  `sessionCount` shown when provided.
- Typed gate: input must equal the item name (trimmed) or confirm stays
  disabled; input resets on every (re)open.
- Esc and overlay pointer-down cancel (safe direction — nothing is lost);
  Cancel button focused on open; danger styling via `btn-confirm-danger`.

## B5 — `ProjectsPanel.svelte`

- Props: `trashedItems?: TrashItem[]`, `onrestoreproject?`,
  `onrestoresession?`, `onpurgeproject?`, `onpurgesession?`.
- Delete buttons: `title="Move to Trash"` (honest label), same callbacks
  (Workspace intercepts with the confirm modal — panel stays dumb).
- Trash section after the projects list, rendered only when non-empty:
  header `Trash (N)` toggles; rows show kind icon, name, subline
  (project: `{session_count} sessions · {date}`; session:
  `in {project_name} · {date}`), **Restore** text button and a
  permanent-delete trash button (`title="Delete permanently"`).

## B6 — `Workspace.svelte` wiring

- State: `trashedItems`, `pendingConfirm { mode: 'trash' | 'purge', kind,
  id, projectId?, name, sessionCount? }`, `confirmBusy`.
- `handleDeleteProject/Session` become *request* handlers: set
  `pendingConfirm` (counts from current state), never invoke delete.
- Confirm `mode:'trash'` (Tauri): invoke `soft_delete_*` → apply the old
  local-removal logic (extracted unchanged into local helpers: filter
  projects/sessions maps, cancel pending save timers, evict store
  sessions, clear selection) → `loadTrash()` → Undo toast (15 s).
  Backend error → error toast (no more silent return).
- Confirm `mode:'purge'`: invoke existing `delete_*` hard cascade →
  `loadTrash()`.
- `loadTrash()` after `loadProjects()` and after every
  soft/restore/purge. Restore handlers invoke `restore_*`, then
  `loadProjects()` + `loadTrash()`.
- Browser (non-Tauri) fallback: confirm still gates; removal is local
  with the removed project/session snapshot kept for the Undo toast
  reinsert (no persistence — dev/E2E mode only, documented limitation).
- Render `<ConfirmDeleteModal>` once, driven by `pendingConfirm`.

## B7 — Pipe-remove confirm (`ComposerPanel.svelte`)

- `handleRemovePipe` opens `ConfirmDeleteModal` (soft copy adapted:
  "Remove this pipe? Its keyframes, tags and prompts in this session will
  be removed. This cannot be undone from here — duplicate first if unsure"
  wording per final copy in code review); confirm runs the existing
  `removePipeAction`. No typed gate.

## B8 — Tests

- Rust: `soft_delete_tests` in `db.rs` (pattern of `update_session_tests`:
  per-test temp DB file + migrate + seed): soft-deleted project/session
  absent from lists; trash lists both kinds with counts; restore round-trip;
  restore-session-under-trashed-project errors; purge removes rows +
  cascade children; double soft-delete errors.
- Frontend (real component renders, jsdom tier — add files to
  `DOM_TEST_FILES` in `vitest.config.ts`):
  - `tests/unit/confirmDeleteModal.test.ts` — typed gate enables/disables,
    soft vs permanent copy, cancel paths.
  - `tests/unit/flashToast.test.ts` — action button fires callback and
    dismisses; default auto-dismiss unchanged.
  - Extend/add ProjectsPanel trash render test (real render): trash
    section hidden when empty, rows + Restore/permanent callbacks fire.

## Audit table — every delete path (disposition)

| Path | Handler | S1 disposition |
|---|---|---|
| Project | `Workspace.handleDeleteProject` | **confirm + soft + undo + purge** |
| Session | `Workspace.handleDeleteSession` | **confirm + soft + undo + purge** |
| Pipe | `ComposerPanel.handleRemovePipe` | **confirm modal** |
| Segment | `ComposerPanel.handleDeleteSegment` | immediate; undo = S2 (needs restore-with-id API) |
| Tag | `ComposerPanel.handleRemoveTag` | immediate; S2 |
| Global / Sound element | `handleRemoveGlobal/Sound` | immediate; S2 |
| Keyframe / Subject ref | `handleRemoveKeyframe/SubjectRef` | immediate; S2 |
| Account | `WelcomeDeleteModal` | already confirms — unchanged |
| Director regenerate (replace) | `DirectorPanel.applyPipes` | existing two-choice menu — unchanged, out of scope |

## Non-goals

S2 undo history for composer micro-edits · auto-purge cadence · trash
storage-size accounting · collaboration/mobile · any commit/push.
