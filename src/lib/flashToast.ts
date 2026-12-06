// Minimal dependency-free toast for validation/operation feedback.
// Renders a fixed bottom-right toast; auto-dismisses after 3.5s.

type ToastKind = 'error' | 'info' | 'success';

const TOAST_STYLE = `
  position: fixed; right: 16px; bottom: 16px; z-index: 10000;
  max-width: 340px; padding: 10px 14px; border-radius: 8px;
  font: 13px/1.4 var(--font-family, system-ui, sans-serif);
  color: #fff; box-shadow: 0 8px 24px rgba(0,0,0,.4);
  transition: opacity .3s ease; opacity: 1;
`;

const KIND_STYLE: Record<ToastKind, string> = {
  error: 'background:#b91c1c; border:1px solid #ef4444;',
  info: 'background:#1f2937; border:1px solid #4b5563;',
  success: 'background:#166534; border:1px solid #22c55e;',
};

export interface FlashToastOptions {
  actionLabel?: string;
  onAction?: () => void | Promise<void>;
  durationMs?: number;
}

export function flashToast(message: string, kind: ToastKind = 'error', opts?: FlashToastOptions): void {
  if (typeof document === 'undefined') return;
  const el = document.createElement('div');
  el.className = 'vm-toast';
  el.setAttribute('role', kind === 'error' ? 'alert' : 'status');
  el.style.cssText = `${TOAST_STYLE} ${KIND_STYLE[kind]}`;
  // Stack above any visible toasts instead of covering them (an Undo
  // toast must stay clickable after a preceding error/info toast).
  const stacked = document.querySelectorAll('.vm-toast').length;
  if (stacked > 0) el.style.bottom = `${16 + stacked * 58}px`;
  const text = document.createElement('span');
  text.textContent = message;
  el.appendChild(text);
  let dismissed = false;
  const dismiss = () => {
    if (dismissed) return;
    dismissed = true;
    el.style.opacity = '0';
    window.setTimeout(() => el.remove(), 350);
  };
  if (opts?.actionLabel && opts.onAction) {
    const onAction = opts.onAction;
    const action = document.createElement('button');
    action.type = 'button';
    action.textContent = opts.actionLabel;
    action.style.cssText =
      'margin-left:12px; padding:2px 10px; border:1px solid rgba(255,255,255,.55); border-radius:999px; background:transparent; color:#fff; font:inherit; font-weight:700; cursor:pointer;';
    action.addEventListener('click', () => {
      dismiss();
      void onAction();
    });
    el.appendChild(action);
  }
  document.body.appendChild(el);
  window.setTimeout(dismiss, opts?.durationMs ?? 3500);
}
