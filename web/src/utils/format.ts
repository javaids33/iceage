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
  if (score >= 80) return 'green';
  if (score >= 55) return 'yellow';
  return 'red';
}

export function errorMessage(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (typeof err === 'string') return err;
  return 'Unexpected error';
}
