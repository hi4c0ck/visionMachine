# R1 Brief — Meta Strip + Harness Tabs Inversion

**Status: DRAFT — awaiting owner sign-off. No code before approval.**
Spec: `F1.html` / `F3.html` (meta strip), decisions C1 in `IMPLEMENTATION-PLAN.md`.

## Goal

Make the middle meta strip match the confirmed preset:
active harness tab merges into the panel below; inactive tabs are raised;
on mobile (≤900px) tabs shrink to icons. Visual-only change — no behavior,
no layout structure changes.

## Scope (in)

1. `src/components/Workspace.svelte` — `.preview-meta` / `.harness-tabs` /
   `.harness-tab` CSS (locate by class; strip bg is already
   `var(--bg-primary)` at `.preview-meta` — verify, do not restyle the strip):
   - inactive `.harness-tab`: `background: var(--bg-tertiary)`,
     `color: var(--text-secondary)`, `border: 1px solid var(--border-light)`.
   - active `.harness-tab.on`: `background: var(--bg-primary)`,
     `border-color: var(--border)`,
     `border-bottom: 1px solid var(--bg-primary)` (merges into the panel
     below), `color: var(--text-primary)`, keep `font-weight: 600`,
     `height: 23px`. This **overrides** the current
     `background: var(--bg-tertiary)` + accent bottom border (decision C1).
2. Tab markup: wrap label text in `<span class="lbl">…</span>` where missing
   (icons already exist for Director/Extract; Pipes tab is text-only today —
   add the same simple glyph treatment as preset only if trivial, otherwise
   leave Pipes icon-less; do not invent an icon system in this step).
3. `@media (max-width: 900px)` in the same style block (Frame's existing
   breakpoint): `.harness-tab .lbl { display: none; }`,
   `.harness-tab { padding: 0 10px; }` — icon-only tabs, height unchanged.
   Composer border anchoring (`left: 240px` / `right: 264px`) unchanged.

## Scope (out)

- No changes to tab list (Pipes/Director/Extract + dev Scoreboard untouched;
  Cut tab is R7), no `composerTab` logic changes, no `$effect` touches.
- No Frame.svelte, ComposerPanel, or backend changes.
- `src-tauri/src/generation/provider.rs` (owner WIP) — do not touch.

## Acceptance

- Desktop 1440: active tab visually dissolved into strip+panel (no accent
  line, no raised fill); inactive tabs lighter/raised. Screenshot vs F1.
- Mobile 390: tabs icon-only, same merged active state. Screenshot vs F3.
- Tab switching behavior identical (click, hotkeys, director run-dot).

## Gates

- `npm run check` — 0 errors.
- `npm test` — full Vitest green.
- Playwright spot: harness/frame/composer specs green.
- Visual diff: meta-strip crop at 1440 and 390 vs presets (attach to report).

## Risks / notes

- The active tab's bottom border disappearing into `bg-primary` relies on the
  strip and composer panel both being `bg-primary` (verified:
  `.preview-meta` Workspace.svelte:3740, `.composer-panel`
  ComposerPanel.svelte:1155). If a future theme breaks that equality, the tab
  seam reappears — acceptable, tokens are paired by design.
- Keep the diff surgical: CSS values + label spans only.
