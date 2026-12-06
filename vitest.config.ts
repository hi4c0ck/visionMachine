import { defineConfig } from 'vitest/config';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { resolve } from 'path';
import type { PluginOption } from 'vite';

// Svelte's package.json exports the SERVER entry under the default (node)
// condition, so vitest resolves `mount` to index-server.js and throws
// lifecycle_function_unavailable inside jsdom. Alias 'svelte' itself to the
// client build; leave svelte's own deep module ids ('svelte/src/...',
// 'svelte/internal/...') to its package.json exports map, which already picks
// the client entry under the browser condition (svelte/src/internal/client
// re-exports the client runtime, so both internal/client and internal/server
// specifiers resolve to working code).
function svelteClientAlias(): PluginOption {
  const clientEntry = resolve(import.meta.dirname, 'node_modules/svelte/src/index-client.js');
  return {
    name: 'svelte-client',
    enforce: 'pre',
    resolveId(id) {
      if (id === 'svelte') return { id: clientEntry, external: false };
      return null;
    },
  };
}

// Two-tier test projects (measured 2026-12-05):
//  - `logic`: pure-logic suites in the node environment — no jsdom creation,
//    no Testing Library setup. 48 files run in ~15 s.
//  - `dom`: suites that touch DOM APIs (document/window/localStorage/DOMRect
//    or render Svelte components) — jsdom + tests/setup.ts cleanup.
// Both use the vmThreads pool: measured 139s (forks+jsdom-everywhere) →
// 51s (vmThreads, jsdom everywhere) → two-tier split on top of that.
// A suite belongs in `dom` if it (transitively) touches window/document/
// localStorage — e.g. settings/store.ts window timers, refCheck.ts
// window.setTimeout, frameGeometry.test.ts DOMRect. Revisit when those
// modules move to globalThis (see docs/product-quality-guide.md, step T3).
const DOM_TEST_FILES = [
  'App.test.ts',
  'data-persistence.test.ts',
  'extractTab.test.ts',
  'frameCarouselPortraitGeometry.test.ts',
  'keyframeModalUrlPrompt.test.ts',
  'pieceGenPanelRepro.test.ts',
  'settings.test.ts',
  'settingsPersistence.test.ts',
  'freeFormSpec.test.ts',
  'wan2gpMcp.test.ts',
  'frameGeometry.test.ts',
  'refCheck.test.ts',
  'confirmDeleteModal.test.ts',
  'flashToast.test.ts',
  'projectsPanelTrash.test.ts',
];

function sharedProjectConfig() {
  return {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    plugins: [svelteClientAlias() as PluginOption, svelte({ compilerOptions: { dev: false } }) as any],
    resolve: {
      alias: {
        '$types': resolve(import.meta.dirname, 'src/types'),
        '$constants': resolve(import.meta.dirname, 'src/constants'),
        '$lib': resolve(import.meta.dirname, 'src/lib'),
        '$components': resolve(import.meta.dirname, 'src/components'),
      },
    },
  };
}

export default defineConfig({
  test: {
    projects: [
      {
        ...sharedProjectConfig(),
        test: {
          name: 'logic',
          environment: 'node',
          pool: 'vmThreads',
          include: ['tests/unit/**/*.test.ts', 'src/**/__tests__/**/*.test.ts'],
          exclude: [
            '**/node_modules/**',
            '**/.git/**',
            ...DOM_TEST_FILES.map((f) => `**/${f}`),
          ],
          globals: true,
        },
      },
      {
        ...sharedProjectConfig(),
        test: {
          name: 'dom',
          environment: 'jsdom',
          pool: 'vmThreads',
          setupFiles: ['./tests/setup.ts'],
          include: DOM_TEST_FILES.map((f) => `tests/unit/${f}`),
          globals: true,
        },
      },
    ],
  },
});
