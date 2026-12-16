// Concrete generation error messages, shared by the progress modal and the
// terminal-state toasts so the user always sees the REAL reason a generation
// failed, not just "Generation failed".

export interface GenerationFailure {
  taskId: string;
  status: string;
  pipeId?: string;
  taskError?: string | null;
  stages?: Array<{
    id: string;
    label: string;
    kind: string;
    sourceKind?: string;
    sourceId?: string;
    status: string;
    error?: string | null;
  }>;
}

/**
 * Human-readable failure summary for a terminal generation task:
 * - 'done' → null (no failure)
 * - 'cancelled' → a friendly cancel note
 * - 'error' → the concrete task error; when the task-level error is missing,
 *   fall back to the first stage that carries its own error text.
 */
export function generationFailureMessage(v: GenerationFailure): string | null {
  if (v.status === 'done') return null;
  if (v.status === 'cancelled') return 'Generation cancelled';
  if (v.status === 'error') {
    const taskErr = v.taskError?.trim();
    if (taskErr) return taskErr;
    const stageErr = (v.stages ?? [])
      .find((s) => s.status === 'error' && s.error?.trim())
      ?.error?.trim();
    if (stageErr) return stageErr;
    return 'Generation failed — no details recorded';
  }
  // Non-terminal (queued/running): not a failure yet.
  return null;
}

/**
 * Compact per-piece breakdown for the console log: one line per stage that
 * carries an error, e.g.
 *   stage "Keyframe 1" (keyframe:abc123) → HTTP 429 (agnes-img-2): rate limited
 */
export function stageErrorLines(v: GenerationFailure): string[] {
  return (v.stages ?? [])
    .filter((s) => s.status === 'error' && s.error?.trim())
    .map((s) => `  stage ${s.label} (${s.sourceKind ?? s.kind}:${s.sourceId ?? s.id}) → ${s.error?.trim()}`);
}

// ── Plain-language failure layer (S14, guide §P1.11) ───────────────────────
// Raw provider/engine errors stay available as `detail`, but the UI leads
// with cause → next action in user words. Classification is regex-based
// over the raw text (auth / rate limit / network / policy / compose /
// server / bad request), most-specific first.

export interface PlainFailure {
  /** One-line plain headline. */
  headline: string;
  /** Why it likely happened, in one sentence. */
  cause: string;
  /** What the user can do next, one sentence. */
  nextAction: string;
  /** The raw provider/engine error, untouched. */
  detail: string;
}

const AUTH_RE = /\b401\b|\b403\b|unauthor|invalid api key|api key.*(invalid|rejected|missing)|permission denied|authentication failed/i;
const RATE_RE = /\b429\b|rate.?limit|quota|too many requests|capacity/i;
const POLICY_RE = /content.?polic|safety filter|moderation|prompt.*(refused|rejected|blocked)|refused.*prompt|nsfw/i;
const NETWORK_RE = /timed? ?out|timeout|connect(ion)? (refused|failed|reset)|econn|dns|network|unreachable|socket|fetch failed/i;
const COMPOSE_RE = /ffmpeg|compose|stitch|source (missing|not found)|no frames|assembly/i;
const SERVER_RE = /\b5\d\d\b|internal server|bad gateway|service unavailable|provider.*(error|failed)|upstream/i;
const BAD_REQUEST_RE = /\b400\b|bad request|invalid (request|prompt|image|input)|unprocessable/i;

export function plainFailureFor(raw: string, opts: { cancelled?: boolean } = {}): PlainFailure {
  const detail = raw?.trim() ?? '';
  if (opts.cancelled) {
    return {
      headline: 'Generation cancelled',
      cause: 'The run was stopped before it finished.',
      nextAction: 'Run it again whenever you are ready.',
      detail,
    };
  }
  if (AUTH_RE.test(detail)) {
    return {
      headline: 'The provider rejected your API key',
      cause: 'The key for this provider is missing, expired, or not accepted.',
      nextAction: 'Open Settings → Providers, check the key for this provider, then retry.',
      detail,
    };
  }
  if (RATE_RE.test(detail)) {
    return {
      headline: 'The provider is busy right now',
      cause: 'Too many requests reached the provider at once (rate limit).',
      nextAction: 'Wait at least a minute and retry — nothing is broken on your side.',
      detail,
    };
  }
  if (POLICY_RE.test(detail)) {
    return {
      headline: 'The prompt or image was refused',
      cause: "The provider's safety filter rejected this prompt or reference image.",
      nextAction: 'Reword the prompt or use a different reference image, then retry.',
      detail,
    };
  }
  if (COMPOSE_RE.test(detail)) {
    return {
      headline: "Couldn't assemble the final video",
      cause: 'The generation finished, but stitching the clips together failed.',
      nextAction: 'Use Compose in the Output section to retry assembling the session video.',
      detail,
    };
  }
  if (NETWORK_RE.test(detail)) {
    return {
      headline: "Couldn't reach the provider",
      cause: 'The request never completed — a network problem between you and the provider.',
      nextAction: 'Check your connection (or VPN/proxy), then retry.',
      detail,
    };
  }
  if (SERVER_RE.test(detail)) {
    return {
      headline: 'The provider hit an internal error',
      cause: 'Something went wrong on the provider side — not caused by your settings.',
      nextAction: 'Retry in a few minutes; if it persists, copy the diagnostics below and share them.',
      detail,
    };
  }
  if (BAD_REQUEST_RE.test(detail)) {
    return {
      headline: 'The provider rejected this request',
      cause: 'The prompt or media settings were not acceptable to the provider.',
      nextAction: 'Check the prompt and media settings for this run, then retry.',
      detail,
    };
  }
  return {
    headline: 'Generation failed',
    cause: detail ? `The provider reported: ${detail.split('\n')[0].slice(0, 160)}` : 'No details were recorded for this failure.',
    nextAction: 'Retry once; if it fails again, copy the diagnostics and share them.',
    detail,
  };
}

/** Plain-words name for a generation stage kind (engine jargon → user words). */
export function stageKindLabel(kind: string): string {
  switch (kind?.toLowerCase()) {
    case 'keyframe':
      return 'Keyframe image';
    case 'subject':
      return 'Subject image';
    case 'video':
      return 'Video clip';
    case 'compose':
      return 'Stitching video';
    case 'image':
      return 'Image';
    default:
      return kind;
  }
}

/**
 * Scrub secrets out of text destined for the clipboard/share: API keys,
 * bearer tokens, assigned credentials, data URIs and long opaque tokens.
 * Applied to the whole diagnostics bundle as the last step.
 */
export function redactDiagnostics(text: string): string {
  return text
    .replace(/data:[^\s"']+/g, (m) => (m.length > 60 ? `${m.slice(0, 30)}…<redacted ${m.length} chars>` : m))
    // Authorization scheme first, so "Bearer <token>" is scrubbed as a unit
    // (the generic rule below would consume only the word "Bearer").
    .replace(/authorization\s*:\s*bearer\s+\S+/gi, 'Authorization: Bearer <redacted>')
    .replace(/\b(authorization|bearer|api[_-]?key|apikey|token|secret|password|passwd)\b(\s*[:=]\s*|\s+)(\S+)/gi, '$1: <redacted>')
    .replace(/\bsk-[A-Za-z0-9_-]{6,}\b/g, '<redacted>')
    .replace(/\bghp_[A-Za-z0-9]{6,}\b/g, '<redacted>')
    .replace(/\b[A-Za-z0-9_-]{40,}\b/g, '<redacted>');
}

export interface DiagnosticsBundleInput {
  raw: string;
  plain: PlainFailure;
  taskId?: string;
  status?: string;
  appVersion?: string;
  stages?: GenerationFailure['stages'];
  when?: Date;
}

/**
 * Copy-paste diagnostics bundle for bug reports: plain headline/cause/
 * action, the raw error, per-stage rollup — fully redacted. One `when`
 * snapshot so the bundle is deterministic for tests.
 */
export function buildDiagnosticsBundle(input: DiagnosticsBundleInput): string {
  const when = (input.when ?? new Date()).toISOString();
  const lines: string[] = [
    'VisionMachine diagnostics',
    `When: ${when}`,
  ];
  if (input.appVersion) lines.push(`Version: ${input.appVersion}`);
  if (input.taskId) lines.push(`Task: ${input.taskId}${input.status ? ` (${input.status})` : ''}`);
  lines.push(
    '',
    `Headline: ${input.plain.headline}`,
    `Cause: ${input.plain.cause}`,
    `Next action: ${input.plain.nextAction}`,
    '',
    'Raw error:',
    input.raw?.trim() || '(none recorded)',
  );
  if (input.stages && input.stages.length > 0) {
    lines.push('', 'Stages:');
    for (const s of input.stages) {
      const err = s.error?.trim() ? ` — ${s.error.trim()}` : '';
      lines.push(`- [${s.status}] ${stageKindLabel(s.kind)} "${s.label}"${err}`);
    }
  }
  return redactDiagnostics(lines.join('\n'));
}
