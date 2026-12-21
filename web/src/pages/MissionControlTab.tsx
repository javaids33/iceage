import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertTriangle,
  Bell,
  CheckCircle2,
  Clock,
  Database,
  GitBranch,
  GitPullRequest,
  HeartPulse,
  Pause,
  Play,
  PlayCircle,
  Radio,
  RefreshCw,
  ScrollText,
  ServerCog,
  ShieldX,
  Sparkles,
  XCircle,
} from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type {
  AlertItem,
  AssetHealthSummary,
  AuditChainVerification,
  AuditEvent,
  AuthMe,
  PullRequest,
  ReleaseChannel,
  SchedulerStatus,
  SeedMultibranchResponse,
  TreeNamespace,
  WorkflowRun,
} from '../api/types';
import { EmptyState, ErrorState, LoadingState } from '../components/StateViews';
import { formatRelative, HEALTH_HEALTHY_MIN, HEALTH_WARNING_MIN, plural } from '../utils/format';
import type { NavTarget } from '../components/Header';
import { buildHumanQueue, type QueueKind, type QueueSeverity } from '../utils/humanQueue';
import { isChecksFailing, isOpenPr, prStatusLabel } from '../utils/prStatus';
import { auditResource } from '../utils/audit';

interface MissionControlTabProps {
  catalogId: string;
  namespaces: TreeNamespace[];
  treeLoading: boolean;
  prs: PullRequest[];
  channels: ReleaseChannel[];
  alerts: AlertItem[];
  workflowRuns: WorkflowRun[];
  assetHealth: AssetHealthSummary | null;
  scheduler: SchedulerStatus | null;
  schedulerError: unknown;
  auditVerify: AuditChainVerification | null;
  me: AuthMe | null;
  seeding: boolean;
  seedResult: SeedMultibranchResponse | null;
  onSeedDemo: () => Promise<void>;
  onNavigate: (target: NavTarget) => void;
  onAckAlert: (id: string) => Promise<void>;
  onRefresh: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

const KIND_ICON: Record<QueueKind, React.ReactNode> = {
  audit: <ShieldX size={15} />,
  pr_blocked: <XCircle size={15} />,
  pr_ready: <GitPullRequest size={15} />,
  alert: <Bell size={15} />,
  sunset_overdue: <Clock size={15} />,
  sunset_soon: <Radio size={15} />,
  run_failed: <PlayCircle size={15} />,
  scheduler_paused: <Pause size={15} />,
};

const SEV_COLOR: Record<QueueSeverity, string> = {
  critical: 'var(--accent-red)',
  warning: 'var(--accent-yellow)',
  info: 'var(--accent-blue)',
};

const Kpi: React.FC<{
  label: string;
  icon: React.ReactNode;
  value: React.ReactNode;
  sub?: React.ReactNode;
  tone?: 'red' | 'yellow' | 'green' | 'blue';
  onClick: () => void;
  testId?: string;
}> = ({ label, icon, value, sub, tone, onClick, testId }) => (
  <button type="button" className={`kpi-tile ${tone ? `tone-${tone}` : ''}`} onClick={onClick} data-testid={testId}>
    <div className="kpi-label">
      {icon}
      {label}
    </div>
    <div className="kpi-value">{value}</div>
    {sub && <div className="kpi-sub">{sub}</div>}
  </button>
);

export const MissionControlTab: React.FC<MissionControlTabProps> = ({
  catalogId,
  namespaces,
  treeLoading,
  prs,
  channels,
  alerts,
  workflowRuns,
  assetHealth,
  scheduler,
  schedulerError,
  auditVerify,
  me,
  seeding,
  seedResult,
  onSeedDemo,
  onNavigate,
  onAckAlert,
  onRefresh,
  notify,
}) => {
  const [recentAudit, setRecentAudit] = useState<AuditEvent[] | null>(null);
  const [auditError, setAuditError] = useState<unknown>(null);
  const [schedBusy, setSchedBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);

  const loadAudit = useCallback(async () => {
    try {
      setRecentAudit(await api.listAuditEvents({ limit: 12 }));
      setAuditError(null);
    } catch (err) {
      setAuditError(err);
    }
  }, []);

  useEffect(() => {
    void loadAudit();
  }, [loadAudit, prs, channels]);

  const tables = useMemo(() => namespaces.flatMap((n) => n.assets), [namespaces]);
  const multiRefTables = tables.filter((t) => (t.branches?.length ?? 0) > 1);

  const catPrs = prs.filter((p) => !p.catalog_id || p.catalog_id === catalogId);
  const openPrs = catPrs.filter(isOpenPr);
  const readyPrs = openPrs.filter((p) => p.status === 'READY');
  const blockedPrs = openPrs.filter(isChecksFailing);
  const runningPrs = openPrs.filter((p) => !isChecksFailing(p) && p.status !== 'READY');

  const liveChannels = channels.filter((c) => c.channel_tier !== 'RETIRED');
  const ltsReaders = liveChannels
    .filter((c) => c.channel_tier === 'LTS' || c.channel_tier === 'DEPRECATED')
    .reduce((s, c) => s + c.consumers_on_lts + c.consumers_dual_reading, 0);
  const overdueChannels = liveChannels.filter((c) => c.overdue);

  const openAlerts = alerts.filter((a) => a.status === 'OPEN');
  const criticalAlerts = openAlerts.filter((a) => a.severity === 'critical');

  const dayAgo = Date.now() - 86_400_000;
  const failedRuns = workflowRuns.filter(
    (r) => r.status === 'FAILED' && new Date(r.finished_at ?? r.started_at).getTime() > dayAgo
  );

  const queue = useMemo(
    () => buildHumanQueue({ catalogId, prs, channels, alerts, workflowRuns, scheduler, auditVerify, me }),
    [catalogId, prs, channels, alerts, workflowRuns, scheduler, auditVerify, me]
  );

  const healthScore = assetHealth && assetHealth.total_assets > 0 ? assetHealth.overall_score : null;
  const healthTone =
    healthScore === null ? undefined : healthScore >= HEALTH_HEALTHY_MIN ? 'green' : healthScore >= HEALTH_WARNING_MIN ? 'yellow' : 'red';

  const leaseLeft = scheduler?.lease_expires_at ? formatRelative(scheduler.lease_expires_at) : '—';
  const workspaceEmpty = !treeLoading && tables.length === 0;
  const noDemo = !tables.some((t) => t.fqn === 'mart.orders_revenue');

  async function toggleScheduler() {
    if (!scheduler) return;
    setSchedBusy(true);
    try {
      if (scheduler.paused) await api.schedulerResume();
      else await api.schedulerPause();
      notify('ok', scheduler.paused ? 'Scheduler resumed' : 'Scheduler paused');
      await onRefresh();
    } catch (err) {
      notify('error', 'Scheduler change failed', describeApiError(err));
    } finally {
      setSchedBusy(false);
    }
  }

  return (
    <div className="stack-md" data-testid="mission-control-tab">
      <div className="flex-between" style={{ flexWrap: 'wrap', gap: 8 }}>
        <div>
          <h2 style={{ margin: 0, fontSize: 18 }}>Mission Control</h2>
          <div className="text-muted text-sm">
            Catalog <span className="mono">{catalogId}</span>
            {me && (
              <>
                {' '}
                · signed in as <span className="mono">{me.subject}</span> ({me.role})
              </>
            )}
          </div>
        </div>
        <div className="flex-row">
          <span className="text-muted text-sm">
            <span className="kbd">Ctrl</span> <span className="kbd">K</span> for commands
          </span>
          {!workspaceEmpty && (
            <button type="button" className="btn btn-sm" disabled={seeding} onClick={() => void onSeedDemo()} title="Idempotent">
              <Sparkles size={12} /> {seeding ? 'Seeding…' : noDemo ? 'Seed multi-branch demo' : 'Re-seed demo'}
            </button>
          )}
          <button
            type="button"
            className="btn btn-sm"
            disabled={refreshing}
            onClick={() => {
              setRefreshing(true);
              void Promise.all([onRefresh(), loadAudit()]).finally(() => setRefreshing(false));
            }}
          >
            <RefreshCw size={12} className={refreshing ? 'spin' : ''} /> Refresh
          </button>
        </div>
      </div>

      {workspaceEmpty && (
        <div className="panel" data-testid="seed-demo-panel">
          <div className="panel-header">
            <div className="flex-row">
              <Sparkles size={15} />
              <span>This catalog is empty</span>
            </div>
          </div>
          <div className="panel-body stack-sm">
            <div className="text-sm">
              Seed the multi-branch demo to see every feature at once. It creates <code className="inline-code">mart.orders_revenue</code>{' '}
              with:
            </div>
            <ul className="text-sm" style={{ margin: 0, paddingLeft: 20, lineHeight: 1.7 }}>
              <li>
                <code className="inline-code">main</code> on signed v1.0.0, an immutable tag <code className="inline-code">release_v1_0</code>{' '}
                and an LTS branch <code className="inline-code">lts_v1</code>
              </li>
              <li>
                Release channels <code className="inline-code">v2-current</code> and <code className="inline-code">v1-lts</code> with three
                BI/dbt consumers still on LTS
              </li>
              <li>
                Feature branch <code className="inline-code">feat_v2_enrichment</code> as a READY PR, and a quarantined{' '}
                <code className="inline-code">hotfix_bad_nulls</code> PR BLOCKED by a not_null gate
              </li>
              <li>A local GitOps repo for exporting the whole deployment</li>
            </ul>
            <div>
              <button type="button" className="btn btn-primary" disabled={seeding} onClick={() => void onSeedDemo()} data-testid="seed-demo-btn">
                <Sparkles size={13} /> {seeding ? 'Seeding… (builds snapshots, may take a few seconds)' : 'Seed multi-branch demo'}
              </button>
            </div>
          </div>
        </div>
      )}

      {seedResult && (
        <div className="banner banner-ok" style={{ display: 'block' }} data-testid="seed-result">
          <div style={{ fontWeight: 600 }}>
            Demo ready: <span className="mono">{seedResult.target_table}</span> on <span className="mono">{seedResult.catalog_id}</span>
            {seedResult.sail_used ? ' (built with LakeSail)' : ' (REST-only, no Sail)'}
          </div>
          <div className="text-sm" style={{ marginTop: 4 }}>
            refs: {seedResult.branches.map((b) => <code key={b} className="inline-code" style={{ marginRight: 4 }}>{b}</code>)} · channels:{' '}
            {seedResult.channels.join(', ')} · PRs: {seedResult.prs.map((p) => `#${p.number} ${prStatusLabel(p.status)}`).join(', ')}
          </div>
          <div className="flex-row" style={{ marginTop: 8 }}>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => onNavigate({ tab: 'branches', fqn: seedResult.target_table })}
            >
              <GitBranch size={12} /> Branch topology
            </button>
            <button type="button" className="btn btn-sm" onClick={() => onNavigate({ tab: 'channels' })}>
              <Radio size={12} /> Release channels
            </button>
            <button type="button" className="btn btn-sm" onClick={() => onNavigate({ tab: 'prs', prId: seedResult.prs[0]?.id })}>
              <GitPullRequest size={12} /> Pull requests
            </button>
            <button type="button" className="btn btn-sm" onClick={() => onNavigate({ tab: 'settings', settingsSubTab: 'gitops' })}>
              GitOps export
            </button>
          </div>
        </div>
      )}

      {/* KPI row */}
      <div className="kpi-grid" data-testid="mission-kpis">
        <Kpi
          label="Tables"
          icon={<Database size={12} />}
          value={treeLoading && tables.length === 0 ? '…' : tables.length}
          sub={`${multiRefTables.length} with branches/tags`}
          onClick={() => onNavigate({ tab: multiRefTables.length ? 'branches' : 'code', fqn: multiRefTables[0]?.fqn })}
          testId="kpi-tables"
        />
        <Kpi
          label="Open PRs"
          icon={<GitPullRequest size={12} />}
          value={openPrs.length}
          sub={`${readyPrs.length} ready · ${blockedPrs.length} checks failing · ${runningPrs.length} in review`}
          tone={blockedPrs.length ? 'red' : readyPrs.length ? 'yellow' : undefined}
          onClick={() => onNavigate({ tab: 'prs' })}
          testId="kpi-prs"
        />
        <Kpi
          label="Release channels"
          icon={<Radio size={12} />}
          value={liveChannels.length}
          sub={`${ltsReaders} consumer(s) still on LTS${overdueChannels.length ? ` · ${overdueChannels.length} overdue` : ''}`}
          tone={overdueChannels.length ? 'red' : ltsReaders ? 'blue' : undefined}
          onClick={() => onNavigate({ tab: 'channels' })}
          testId="kpi-channels"
        />
        <Kpi
          label="Open alerts"
          icon={<Bell size={12} />}
          value={openAlerts.length}
          sub={`${criticalAlerts.length} critical`}
          tone={criticalAlerts.length ? 'red' : openAlerts.length ? 'yellow' : 'green'}
          onClick={() => onNavigate({ tab: 'settings', settingsSubTab: 'alerts' })}
          testId="kpi-alerts"
        />
        <Kpi
          label="Asset health"
          icon={<HeartPulse size={12} />}
          value={healthScore === null ? '—' : `${healthScore}/100`}
          sub={
            assetHealth && assetHealth.total_assets > 0
              ? `${assetHealth.healthy_count} ok · ${assetHealth.warning_count} warn · ${assetHealth.critical_count} crit`
              : 'not evaluated yet'
          }
          tone={healthTone}
          onClick={() => onNavigate({ tab: 'health' })}
          testId="kpi-health"
        />
        <Kpi
          label="Scheduler"
          icon={<ServerCog size={12} />}
          value={
            schedulerError && !scheduler
              ? '?'
              : !scheduler
                ? '…'
                : scheduler.paused
                  ? 'paused'
                  : scheduler.scheduler_leader
                    ? 'leader'
                    : 'follower'
          }
          sub={scheduler ? `lease ${leaseLeft} · fence ${scheduler.scheduler_fencing_token}` : schedulerError ? describeApiError(schedulerError) : ''}
          tone={scheduler ? (scheduler.paused ? 'yellow' : scheduler.scheduler_leader ? 'green' : 'blue') : undefined}
          onClick={() => document.getElementById('scheduler-panel')?.scrollIntoView({ behavior: 'smooth' })}
          testId="kpi-scheduler"
        />
        <Kpi
          label="Audit chain"
          icon={<ScrollText size={12} />}
          value={!auditVerify ? '…' : auditVerify.valid ? '✓ intact' : '✗ broken'}
          sub={auditVerify ? `${auditVerify.checked_events}/${auditVerify.total_events} events verified` : ''}
          tone={!auditVerify ? undefined : auditVerify.valid ? 'green' : 'red'}
          onClick={() => onNavigate({ tab: 'settings', settingsSubTab: 'access' })}
          testId="kpi-audit"
        />
        <Kpi
          label="Failed runs 24h"
          icon={<PlayCircle size={12} />}
          value={failedRuns.length}
          sub={`${plural(workflowRuns.length, 'run')} recorded`}
          tone={failedRuns.length ? 'yellow' : undefined}
          onClick={() => onNavigate({ tab: 'actions' })}
          testId="kpi-runs"
        />
      </div>

      <div className="split-main-side" style={{ gridTemplateColumns: 'minmax(0, 1.4fr) minmax(0, 1fr)' }}>
        {/* Human queue */}
        <div className="panel" data-testid="human-queue">
          <div className="panel-header">
            <div className="flex-row">
              <AlertTriangle size={15} />
              <span>Needs a human ({queue.length})</span>
            </div>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              everything else is running on its own
            </span>
          </div>
          {queue.length === 0 ? (
            <EmptyState
              title="Nothing needs you right now."
              detail="No PRs with failing checks or awaiting review, overdue sunsets, open alerts or failed runs."
            />
          ) : (
            <div className="queue-list">
              {queue.map((item) => (
                <div key={item.key} className="queue-row">
                  <button type="button" className="queue-item" onClick={() => onNavigate(item.target)}>
                    <span style={{ color: SEV_COLOR[item.severity] }}>{KIND_ICON[item.kind]}</span>
                    <span style={{ minWidth: 0 }}>
                      <div className="queue-title">{item.title}</div>
                      <div className="queue-detail" title={item.detail}>
                        {item.detail}
                      </div>
                    </span>
                    <span className={`pill pill-${item.severity === 'critical' ? 'red' : item.severity === 'warning' ? 'yellow' : 'blue'}`}>
                      {item.severity}
                    </span>
                  </button>
                  {item.alertId && (
                    <button
                      type="button"
                      className="btn btn-sm"
                      style={{ marginRight: 10 }}
                      onClick={() => void onAckAlert(item.alertId!)}
                    >
                      Ack
                    </button>
                  )}
                </div>
              ))}
            </div>
          )}
        </div>

        <div className="stack-md">
          {/* Scheduler */}
          <div className="panel" id="scheduler-panel">
            <div className="panel-header">
              <div className="flex-row">
                <ServerCog size={15} />
                <span>Scheduler (HA lease)</span>
              </div>
              {scheduler && (
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={schedBusy}
                  onClick={() => void toggleScheduler()}
                  title="Admin only"
                >
                  {scheduler.paused ? <Play size={12} /> : <Pause size={12} />} {scheduler.paused ? 'Resume' : 'Pause'}
                </button>
              )}
            </div>
            {!scheduler && !schedulerError ? (
              <LoadingState />
            ) : !scheduler ? (
              <ErrorState error={schedulerError} context="Scheduler" />
            ) : (
              <div className="panel-body">
                <dl className="kv-grid">
                  <dt>this node</dt>
                  <dd className="mono">{scheduler.local_node_id}</dd>
                  <dt>lease holder</dt>
                  <dd className="mono">
                    {scheduler.scheduler_holder_id}{' '}
                    {scheduler.scheduler_leader ? (
                      <span className="pill pill-green">leader</span>
                    ) : (
                      <span className="pill pill-blue">follower</span>
                    )}
                  </dd>
                  <dt>fencing token</dt>
                  <dd className="mono">{scheduler.scheduler_fencing_token}</dd>
                  <dt>lease expires</dt>
                  <dd>{leaseLeft}</dd>
                  <dt>last tick</dt>
                  <dd>{formatRelative(scheduler.last_tick_at)}</dd>
                  <dt>state DB</dt>
                  <dd className="mono">
                    {scheduler.db_backend}{' '}
                    {scheduler.db_ha_ready ? (
                      <span className="pill pill-green">HA-ready</span>
                    ) : (
                      <span className="pill pill-yellow" title={scheduler.db_notes ?? ''}>
                        single-node
                      </span>
                    )}
                  </dd>
                  <dt>auth</dt>
                  <dd className="mono">{scheduler.auth_mode}</dd>
                </dl>
              </div>
            )}
          </div>

          {/* Recent autonomous activity */}
          <div className="panel">
            <div className="panel-header">
              <div className="flex-row">
                <ScrollText size={15} />
                <span>Recent activity</span>
              </div>
              <button type="button" className="btn btn-sm" onClick={() => onNavigate({ tab: 'settings', settingsSubTab: 'access' })}>
                Audit log
              </button>
            </div>
            {recentAudit === null && !auditError ? (
              <LoadingState />
            ) : auditError ? (
              <ErrorState error={auditError} onRetry={() => void loadAudit()} />
            ) : recentAudit && recentAudit.length === 0 ? (
              <EmptyState title="No recorded actions yet." />
            ) : (
              <div className="queue-list">
                {recentAudit!.map((ev) => (
                  <div key={ev.id} className="queue-item" style={{ cursor: 'default' }}>
                    <span style={{ color: ev.outcome === 'SUCCESS' ? 'var(--accent-green)' : 'var(--accent-red)' }}>
                      {ev.outcome === 'SUCCESS' ? <CheckCircle2 size={14} /> : <XCircle size={14} />}
                    </span>
                    <span style={{ minWidth: 0 }}>
                      <div className="queue-title mono" style={{ fontSize: 12.5 }}>
                        {ev.action}
                      </div>
                      <div className="queue-detail">
                        {ev.actor} · {auditResource(ev).primary}
                      </div>
                    </span>
                    <span className="text-muted text-sm">{formatRelative(ev.ts)}</span>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
