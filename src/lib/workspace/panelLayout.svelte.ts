// S13/S20: side-panel layout state — resizable + collapsible panels,
// persisted per user in localStorage (`vm-layout-<userName>`; reactive
// read with the empty-userName latch pattern). Extracted from
// Workspace.svelte (monolith split): a runes factory meant to be called
// once during component init; callers pass a userName getter because
// App mounts Workspace before the profile name resolves.
//
// State is exposed through getters so template reads stay reactive
// (destructuring $state fields would freeze them).

const PANEL_LIMITS = { left: [180, 400], right: [232, 460] } as const;

function clampPanelW(v: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, Math.round(v)));
}

export function createPanelLayout(getUserName: () => string) {
  let leftPanelW = $state(240);
  let rightPanelW = $state(264);
  let leftCollapsed = $state(false);
  let rightCollapsed = $state(false);
  let layoutFor = '';

  $effect(() => {
    const userName = getUserName();
    if (!userName || layoutFor === userName) return;
    layoutFor = userName;
    try {
      const raw = localStorage.getItem(`vm-layout-${userName}`);
      if (raw) {
        const p = JSON.parse(raw);
        if (typeof p.leftW === 'number') leftPanelW = clampPanelW(p.leftW, ...PANEL_LIMITS.left);
        if (typeof p.rightW === 'number') rightPanelW = clampPanelW(p.rightW, ...PANEL_LIMITS.right);
        leftCollapsed = !!p.leftCollapsed;
        rightCollapsed = !!p.rightCollapsed;
      }
    } catch {
      // Storage unavailable / corrupt: defaults stand.
    }
  });

  function persistLayout() {
    try {
      localStorage.setItem(
        `vm-layout-${getUserName()}`,
        JSON.stringify({ leftW: leftPanelW, rightW: rightPanelW, leftCollapsed, rightCollapsed }),
      );
    } catch {
      // Storage unavailable: layout lasts for this mount only.
    }
  }

  function toggleLeftCollapsed() {
    leftCollapsed = !leftCollapsed;
    persistLayout();
  }

  function toggleRightCollapsed() {
    rightCollapsed = !rightCollapsed;
    persistLayout();
  }

  function startPanelDrag(side: 'left' | 'right', e: PointerEvent) {
    e.preventDefault();
    const startX = e.clientX;
    const startW = side === 'left' ? leftPanelW : rightPanelW;
    const move = (ev: PointerEvent) => {
      const dx = ev.clientX - startX;
      if (side === 'left') leftPanelW = clampPanelW(startW + dx, ...PANEL_LIMITS.left);
      else rightPanelW = clampPanelW(startW - dx, ...PANEL_LIMITS.right);
    };
    const up = () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      persistLayout();
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  }

  return {
    get leftPanelW() {
      return leftPanelW;
    },
    get rightPanelW() {
      return rightPanelW;
    },
    get leftCollapsed() {
      return leftCollapsed;
    },
    get rightCollapsed() {
      return rightCollapsed;
    },
    toggleLeftCollapsed,
    toggleRightCollapsed,
    startPanelDrag,
  };
}
