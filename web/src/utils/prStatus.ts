import type { PrStatus, PullRequest } from '../api/types';

/** Statuses counted as "open" (includes legacy values older databases may hold). */
export const OPEN_PR_STATUSES: ReadonlyArray<string> = [
  'AWAITING_REVIEW',
  'CHECKS_FAILING',
  'OUT_OF_DATE',
  'READY',
  'OPEN',
  'CHECKS_RUNNING',
  'BLOCKED',
];

export const TERMINAL_PR_STATUSES: ReadonlyArray<string> = ['MERGED', 'CLOSED', 'REJECTED'];

export function isOpenPr(p: Pick<PullRequest, 'status'>): boolean {
  return OPEN_PR_STATUSES.includes(p.status);
}

export function isTerminalPr(p: Pick<PullRequest, 'status'>): boolean {
  return TERMINAL_PR_STATUSES.includes(p.status);
}

/** Checks failing (legacy BLOCKED maps here too). */
export function isChecksFailing(p: Pick<PullRequest, 'status'>): boolean {
  return p.status === 'CHECKS_FAILING' || p.status === 'BLOCKED';
}

export function isOutOfDate(p: Pick<PullRequest, 'status' | 'out_of_date'>): boolean {
  if (isTerminalPr(p)) return false;
  return p.status === 'OUT_OF_DATE' || p.out_of_date === true;
}

export type PillTone = 'green' | 'red' | 'yellow' | 'blue' | 'purple' | 'muted';

export function prStatusLabel(status: PrStatus | string): string {
  switch (status) {
    case 'AWAITING_REVIEW':
      return 'Awaiting review';
    case 'CHECKS_FAILING':
    case 'BLOCKED':
      return 'Checks failing';
    case 'OUT_OF_DATE':
      return 'Out of date';
    case 'READY':
      return 'Ready';
    case 'MERGED':
      return 'Merged';
    case 'CLOSED':
      return 'Closed';
    case 'REJECTED':
      return 'Rejected';
    case 'OPEN':
      return 'Open';
    case 'CHECKS_RUNNING':
      return 'Checks running';
    default:
      return String(status);
  }
}

export function prStatusTone(status: PrStatus | string): PillTone {
  switch (status) {
    case 'READY':
      return 'green';
    case 'CHECKS_FAILING':
    case 'BLOCKED':
    case 'REJECTED':
      return 'red';
    case 'AWAITING_REVIEW':
    case 'OPEN':
    case 'CHECKS_RUNNING':
      return 'blue';
    case 'OUT_OF_DATE':
      return 'yellow';
    case 'MERGED':
      return 'purple';
    default:
      return 'muted';
  }
}

/** Approvals as {approver, approved_at}, using approvals_detail when the server sends it. */
export function prApprovals(p: PullRequest): Array<{ approver: string; approved_at: string | null }> {
  if (p.approvals_detail && p.approvals_detail.length > 0) return p.approvals_detail;
  return (p.approvals ?? []).map((a) =>
    typeof a === 'string' ? { approver: a, approved_at: null } : { approver: a.approver, approved_at: a.approved_at ?? null }
  );
}
