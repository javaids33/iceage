import type { AuditEvent } from '../api/types';
import { shortSha } from './format';

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function humanType(t: string): string {
  return (t || 'resource').replace(/_/g, ' ');
}

function detailsObj(ev: AuditEvent): Record<string, unknown> | null {
  const d = ev.details_json;
  return d && typeof d === 'object' && !Array.isArray(d) ? (d as Record<string, unknown>) : null;
}

/**
 * What to show for an audit event's resource. Prefers the server's resource_label
 * (e.g. "PR #2"), then a PR number from the details, then a readable resource id.
 * Never returns a bare UUID as the primary text; the id goes to `secondary` instead.
 */
export function auditResource(ev: AuditEvent): { primary: string; secondary?: string } {
  const id = ev.resource_id ?? '';
  if (ev.resource_label) {
    return { primary: ev.resource_label };
  }
  if (ev.resource_type === 'pull_request') {
    const d = detailsObj(ev);
    const n = d?.pr_number ?? d?.number;
    if (typeof n === 'number' || (typeof n === 'string' && n.trim() !== '')) {
      return { primary: `PR #${n}` };
    }
  }
  if (!id) return { primary: humanType(ev.resource_type) };
  if (UUID_RE.test(id)) {
    return { primary: humanType(ev.resource_type), secondary: `id ${shortSha(id, 8)}…` };
  }
  return { primary: `${humanType(ev.resource_type)} ${id}` };
}
