# Final Presets — Implementation Plan (approved 2026-12-06)

Source of truth for the redesign: F1 (Desktop Pipes), F2 (Desktop Cut),
F3 (Mobile Pipes 390), F4 (Desktop Director) in this directory
(`F*.html` + `presets.css` + rendered `F*.png`).

## Standing rules

1. **Reuse-first styling.** Always prefer existing tokens/classes/components
   (`public/css/design-system.css`, Frame `.lbtn`/`.chip`, `.preview-meta`,
   `.harness-tabs`, `.composer-panel`, Template A `.pipe`,
   `SessionGenerateModal` controls, TimelineSection lane/tag styles).
   New classes only where no existing equivalent exists.
2. **Conflicts are asked, never resolved silently.** If the preset contradicts
   current code, stop and ask the owner with a concrete example (A/B).
3. **Decoupled components, tight to real logic.** Areas/panels are independent
   components wired only through existing store actions. No new state paths.
4. **No `$effect` loops.** Hydration only via latch/untrack patterns
   (DirectorPanel seed-fix rules). View-model states (side columns, status
   markers, tab states) are `$derived`, never effect-synced.
5. **Never commit/push without explicit owner order.**

## Decisions (owner-confirmed)

| # | Decision |
|---|---|
| C1 | Tabs follow confirmed preset — active tab merges into panel (`bg-primary` fill + bottom border), inactive raised `bg-tertiary`. Overrides existing `.harness-tab.on` accent style. |
| C2 | Areas decoupled as independent components; wired to real store logic; nested structure per system design (see rule 4). |
| C3 | Bins for narrow widths: multi-variant per breakpoint tier (drawer → sheet → column; Android `layout_*` pattern). Minimalistic on crucial edge cases is acceptable. |
| C4 | Side columns = PREV/NEXT tag descriptions over carousel overlay. Visual only (`pointer-events:none`); carousel scrub-drag must pass through untouched. Clicks optional later, never blocking drag. |
| C5 | Properties controls may be simplified, **if** functionality access is saved: same persistence paths (`updateResolution` etc.), full modal stays reachable. |
| C6 | Cut v1 simplified: compose list + existing trim + current concat engine; sound = original lane following ranges. Transitions stored as sidecar proposals; added tracks + `xfade`/`amix` deferred to the future audio rework. |
| C7 | Director run controls stay inside `DirectorPanel`; right panel = read-only params + log for now. Concrete panels revisited in a later pass. |

## Steps

- **R0 — Spec freeze (this directory).** Done with this file.
- **R1 — Meta strip + harness tabs** (`Workspace.svelte`): strip bg already
  `bg-primary` — reuse. Invert tab states per C1; icon-only variant at ≤900px
  (existing Frame breakpoint). See `R1-tabs-meta-brief.md`.
- **R2 — Frame side composition columns** (`Frame.svelte`): overlay inside the
  180px preview strip (Frame.svelte:716), rows derived from `selectedFrame`
  ±8 stops; width tiers by measured free space (≥160px → 196px columns,
  110–159px → 128px compact, <110px → 132px plates over deck). Center card and
  `frameDecoder` ladders untouched. Click-through per C4.
- **R3 — Decoupled Areas shell (desktop):** keep real `workspace-body` columns
  (ProjectsPanel | composer-area | ToolsPanel); Areas components map onto them
  with restyled headers (.tog segmented). Composer keeps `.composer-panel`
  `bg-primary` padding 16 (ComposerPanel.svelte:1153-1155).
- **R4 — Pipe card Template A:** `.pipe` radius 0, `bg-secondary`, 1px border,
  selected = precise 1px accent edge (ComposerPanel.svelte:1165-1182).
  Status = header marker (dot + done/in work/draft). Lane bars matte via
  `color-mix` over existing tag colors. Subtab selected = muted fill + underline.
- **R5 — Mobile (≤900px):** Frame breakpoints exist (1180 :1279 / 900 :1295);
  Workspace/ProjectsPanel have no media queries today. Bins drawer variants
  per C3 (HM button in frame-top, reuse `.lbtn` styles); stacked composer;
  Properties expanded sheet with simplified controls per C5; icon-only tabs.
- **R6 — Director page content:** restyle inside existing `DirectorPanel`
  (concern rows + concept chips reusing tag-chip styles); RUN placement per C7.
- **R7 — Cut v1:** new harness tab + page; rows reuse square `.pipe` styles;
  existing trim fields; engine unchanged per C6. Sidecar `finalcut.json`
  stores transition proposals + sound spans for the future audio milestone.
- **R8 — Gates (every step):** `npm run check`, Vitest both tiers, Playwright
  spot (frame/carousel/composer/harness), `cargo test` for backend steps,
  light production build; screenshots at 1440 + 390 compared against presets.

## Known non-goals / deferred

- Cut transitions rendering + added audio tracks (audio rework milestone).
- Scoreboard production tab (dev-only today, stays dev-only).
- Director concrete panel composition (later pass, C7).
- Extract page preset (same shell assumed; content unchanged).
