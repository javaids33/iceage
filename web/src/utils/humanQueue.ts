import type {
  AlertItem,
  AuditChainVerification,
  AuthMe,
  PullRequest,
  ReleaseChannel,
  SchedulerStatus,
  WorkflowRun,
} from '../api/types';
import type { NavTarget } from '../components/Header';
import { formatRelative, shortSha } from './format';
import { isChecksFailing, isOpenPr, isOutOfDate } from './prStatus';

export type QueueSeverity = 'critical' | 'warning' | 'info';
export type QueueKind =
  | 'audit'
  | 'pr_blocked'
  | 'pr_ready'
  | 'alert'
  | 'sunset_overdue'
  | 'sunset_soon'
  | 'run_failed'
  | 'scheduler_paused';

export interface HumanQueueItem {
  key: string;
  kind: QueueKind;
  severity: QueueSeverity;
  title: string;
  detail: string;
  target: NavTarget;
  alertId?: string;
}

export interface HumanQueueInput {
  catalogId: string;
  prs: PullRequest[];
  channels: ReleaseChannel[];
  alerts: AlertItem[];
  workflowRuns: WorkflowRun[];
  scheduler: SchedulerStatus | null;
  auditVerify: AuditChainVerification | null;
  me: AuthMe | null;
  now?: number;
}

const SEV_RANK: Record<QueueSeverity, number> = { critical: 0, warning: 1, info: 2 };

/**
 * Single source of truth for "what needs a human". Used by Mission Control and by the
 * header badge so the two counts always match.
 */
export function buildHumanQueue(input: HumanQueueInput): HumanQueueItem[] {
  const { catalogId, prs, channels, alerts, workflowRuns, scheduler, auditVerify, me } = input;
  const now = input.now ?? Date.now();
  const q: HumanQueueItem[] = [];

  if (auditVerify && !auditVerify.valid) {
    q.push({
      key: 'audit-broken',
      kind: 'audit',
      severity: 'critical',
      title: 'Audit hash chain is broken',
      detail: auditVerify.error ?? `first bad event ${shortSha(auditVerify.broken_event_id, 12)}`,
      target: { tab: 'settings', settingsSubTab: 'access' },
    });
  }

  const catPrs = prs.filter((p) => !p.catalog_id || p.catalog_id === catalogId);
  for (const p of catPrs.filter(isChecksFailing)) {
    const v = p.diff_summary?.guardrail_verdict?.violations ?? [];
    q.push({
      key: `pr-blocked-${p.id}`,
      kind: 'pr_blocked',
      severity: 'critical',
      title: `PR #${p.number} checks failing — ${p.title}`,
      detail: `${p.branch_name} → ${(p.targets ?? []).join(', ')}${v.length ? ` · ${v[0]}` : ''}. Fix and re-check, or close.`,
      target: { tab: 'prs', prId: p.id },
    });
  }

  const openAlerts = alerts.filter((a) => a.status === 'OPEN');
  for (const a of openAlerts.filter((x) => x.severity === 'critical')) {
    q.push({
      key: `alert-${a.id}`,
      kind: 'alert',
      severity: 'critical',
      title: a.title,
      detail: `${a.category}${a.asset_fqn ? ` · ${a.asset_fqn}` : ''} · ${a.message}`,
      target: { tab: 'settings', settingsSubTab: 'alerts' },
      alertId: a.id,
    });
  }

  const live = channels.filter((c) => c.channel_tier !== 'RETIRED');
  for (const c of live.filter((x) => x.overdue)) {
    const active = c.consumers_on_lts + c.consumers_dual_reading;
    q.push({
      key: `ch-overdue-${c.id}`,
      kind: 'sunset_overdue',
      severity: active > 0 ? 'critical' : 'warning',
      title: `${c.logical_asset}:${c.channel_name} is past its sunset`,
      detail: `${active} consumer(s) still reading · ${c.reads_24h} reads/24h. Migrate them, waive, or extend.`,
      target: { tab: 'channels', channelId: c.id },
    });
  }

  for (const p of catPrs.filter(
    (x) => x.status === 'READY' || x.status === 'AWAITING_REVIEW' || (isOpenPr(x) && isOutOfDate(x))
  )) {
    const approvals = p.approvals?.length ?? 0;
    const own = me && p.author === me.subject;
    const stale = isOutOfDate(p);
    q.push({
      key: `pr-ready-${p.id}`,
      kind: 'pr_ready',
      severity: 'warning',
      title: stale
        ? `PR #${p.number} is out of date with main — ${p.title}`
        : p.status === 'AWAITING_REVIEW' || approvals === 0
          ? `PR #${p.number} awaiting review — ${p.title}`
          : `PR #${p.number} approved, ready to merge — ${p.title}`,
      detail: stale
        ? `${p.branch_name} by ${p.author} · main has moved; update the branch and re-run checks`
        : `${p.branch_name} by ${p.author}${own ? ' (you — needs a different approver)' : ''}`,
      target: { tab: 'prs', prId: p.id },
    });
  }

  for (const c of live) {
    if (c.overdue || c.days_to_sunset == null) continue;
    const active = c.consumers_on_lts + c.consumers_dual_reading;
    if (c.days_to_sunset <= 30 && active > 0) {
      q.push({
        key: `ch-soon-${c.id}`,
        kind: 'sunset_soon',
        severity: 'warning',
        title: `${c.channel_name} sunsets in ${c.days_to_sunset}d with ${active} reader(s)`,
        detail: `${c.logical_asset} · migrated ${c.consumer_progress_pct.toFixed(0)}% of consumers`,
        target: { tab: 'channels', channelId: c.id },
      });
    }
  }

  for (const a of openAlerts.filter((x) => x.severity !== 'critical')) {
    q.push({
      key: `alert-${a.id}`,
      kind: 'alert',
      severity: a.severity === 'warning' ? 'warning' : 'info',
      title: a.title,
      detail: `${a.category}${a.asset_fqn ? ` · ${a.asset_fqn}` : ''} · ${a.message}`,
      target: { tab: 'settings', settingsSubTab: 'alerts' },
      alertId: a.id,
    });
  }

  const dayAgo = now - 86_400_000;
  for (const r of workflowRuns.filter(
    (x) => x.status === 'FAILED' && new Date(x.finished_at ?? x.started_at).getTime() > dayAgo
  )) {
    q.push({
      key: `run-${r.id}`,
      kind: 'run_failed',
      severity: 'warning',
      title: `Workflow failed: ${r.workflow_name ?? r.workflow_id}`,
      detail: `${r.trigger_type}${r.trigger_ref ? ` · ${r.trigger_ref}` : ''} · ${formatRelative(r.finished_at ?? r.started_at)}`,
      target: { tab: 'actions' },
    });
  }

  if (scheduler?.paused) {
    q.push({
      key: 'sched-paused',
      kind: 'scheduler_paused',
      severity: 'info',
      title: 'Scheduler is paused',
      detail: 'Cron rebuilds, integrations and (if enabled) auto-backports will not run until resumed.',
      target: { tab: 'mission' },
    });
  }

  return q.sort((a, b) => SEV_RANK[a.severity] - SEV_RANK[b.severity]);
}
