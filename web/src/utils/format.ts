import type { CodeStatus } from '../api/types';

export function shortSha(val?: string | number | null, len = 10): string {
  if (val === undefined || val === null || val === '') return '—';
  const s = String(val);
  return s.length > len ? s.slice(0, len) : s;
}

export function formatTimestamp(msOrIso?: number | string | null): string {
  if (msOrIso === undefined || msOrIso === null || msOrIso === '') return '—';
  const d = typeof msOrIso === 'number' ? new Date(msOrIso) : new Date(msOrIso);
  if (Number.isNaN(d.getTime())) return String(msOrIso);
  return d.toLocaleString(undefined, {
    year: 'numeric',
    month: 'short',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  });
}

export function formatRelativeCountdown(iso?: string | null): string {
  if (!iso) return 'No sunset set';
  const target = new Date(iso).getTime();
  if (Number.isNaN(target)) return iso;
  const diffMs = target - Date.now();
  const days = Math.round(diffMs / (1000 * 60 * 60 * 24));
  if (days < 0) return `Overdue by ${Math.abs(days)}d`;
  if (days === 0) return 'Due today';
  return `${days}d remaining`;
}

export function codeStatusBadge(status?: CodeStatus | null): {
  label: string;
  tone: 'green' | 'yellow' | 'red' | 'blue' | 'purple' | 'muted';
} {
  switch (status) {
    case 'SIGNED_VERIFIED':
      return { label: 'Signed & Verified', tone: 'green' };
    case 'TARGET_MISMATCH':
      return { label: 'Signed for Another Table', tone: 'yellow' };
    case 'UNREGISTERED_SIGNER':
      return { label: 'Unregistered Signer', tone: 'yellow' };
    case 'REVOKED_SIGNER':
      return { label: 'Revoked Key', tone: 'red' };
    case 'COMPACTION_INHERITED':
      return { label: 'Inherited (Compaction)', tone: 'blue' };
    case 'UNMANAGED_WRITE':
      return { label: 'Unmanaged Write', tone: 'yellow' };
    case 'STRIPPED_STATS':
      return { label: 'Stripped Stats', tone: 'red' };
    default:
      return { label: 'Plain Table', tone: 'muted' };
  }
}

export function scoreColorClass(score: number): 'green' | 'yellow' | 'red' {
  // Keep in sync with HEALTH_HEALTHY_MIN / HEALTH_WARNING_MIN (backend summarize_health thresholds).
  if (score >= 70) return 'green';
  if (score >= 40) return 'yellow';
  return 'red';
}

/**
 * Strip Rust `Debug` noise from server error text before it reaches a person:
 * `Some(123)` -> `123`, `expected Some(x)` -> `expected x`, `None` -> `none`.
 */
export function humanizeError(msg: string): string {
  if (!msg) return msg;
  let out = msg;
  // Unwrap Some(...) repeatedly so nested values like Some(Some(1)) also collapse.
  for (let i = 0; i < 5; i += 1) {
    const next = out.replace(/\bSome\(([^()]*)\)/g, '$1');
    if (next === out) break;
    out = next;
  }
  // Rust's None, but not the English word starting a phrase ("None of the ...").
  out = out.replace(/\bNone\b(?! [a-z])/g, 'none');
  return out;
}

export function errorMessage(err: unknown): string {
  if (err instanceof Error) return humanizeError(err.message);
  if (typeof err === 'string') return humanizeError(err);
  return 'Unexpected error';
}

/** English plural of a noun: branch -> branches, policy -> policies, snapshot -> snapshots. */
export function pluralWord(n: number, word: string): string {
  if (n === 1) return word;
  if (/(s|x|z|ch|sh)$/i.test(word)) return `${word}es`;
  if (/[^aeiou]y$/i.test(word)) return `${word.slice(0, -1)}ies`;
  return `${word}s`;
}

/** "1 branch", "2 branches", "0 snapshots". */
export function plural(n: number, word: string): string {
  return `${n} ${pluralWord(n, word)}`;
}

/** "3m ago", "in 2d", etc. */
export function formatRelative(iso?: string | null): string {
  if (!iso) return '—';
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return iso;
  const diff = t - Date.now();
  const abs = Math.abs(diff);
  const units: Array<[number, string]> = [
    [86_400_000, 'd'],
    [3_600_000, 'h'],
    [60_000, 'm'],
    [1000, 's'],
  ];
  for (const [ms, u] of units) {
    if (abs >= ms) {
      const n = Math.floor(abs / ms);
      return diff < 0 ? `${n}${u} ago` : `in ${n}${u}`;
    }
  }
  return 'just now';
}

/** Health thresholds — must match iceage-ops `summarize_health` (healthy >= 70, warning >= 40). */
export const HEALTH_HEALTHY_MIN = 70;
export const HEALTH_WARNING_MIN = 40;

export function tierTone(tier?: string | null): 'purple' | 'green' | 'yellow' | 'red' | 'muted' {
  switch ((tier ?? '').toUpperCase()) {
    case 'LTS':
      return 'purple';
    case 'CURRENT':
      return 'green';
    case 'CANARY':
      return 'yellow';
    case 'DEPRECATED':
      return 'red';
    default:
      return 'muted';
  }
}

export function consumerStatusTone(status?: string | null): 'purple' | 'blue' | 'green' | 'muted' {
  switch ((status ?? '').toUpperCase()) {
    case 'ON_LTS':
      return 'purple';
    case 'DUAL_READING':
      return 'blue';
    case 'MIGRATED':
      return 'green';
    default:
      return 'muted';
  }
}
