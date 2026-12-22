import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { Activity, ArrowUpCircle, Clock, GitBranch, History, Plus, RefreshCw, Radio, Users, X, Archive } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type {
  ChannelBackingMode,
  ChannelDetail,
  ChannelTier,
  ConsumerStatus,
  ReleaseChannel,
  TreeNamespace,
} from '../api/types';
import { useConfirm } from '../components/ConfirmDialog';
import { EmptyState, ErrorState, LoadingState, ProgressBar } from '../components/StateViews';
import { consumerStatusTone, formatRelative, formatTimestamp, shortSha, tierTone } from '../utils/format';

interface ReleaseChannelsTabProps {
  catalogId: string;
  channels: ReleaseChannel[];
  channelsError: unknown;
  loading: boolean;
  namespaces: TreeNamespace[];
  focusChannelId?: string | null;
  onRefresh: () => Promise<void>;
  onSeedDemo: () => Promise<void>;
  seeding: boolean;
  onOpenTopology: (fqn: string, ref?: string | null) => void;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
  /** Server runs with dev_header auth: show dev-only helpers such as simulated reads. */
  devMode?: boolean;
}

const TIER_ORDER: Record<string, number> = { CURRENT: 0, CANARY: 1, LTS: 2, DEPRECATED: 3, RETIRED: 4 };
const TIERS: ChannelTier[] = ['CURRENT', 'CANARY', 'LTS', 'DEPRECATED', 'RETIRED'];
const CONSUMER_STATUSES: ConsumerStatus[] = ['ON_LTS', 'DUAL_READING', 'MIGRATED', 'WAIVED'];
const BACKING_MODES: ChannelBackingMode[] = ['compat_view', 'iceberg_branch', 'dual_table'];
const SUNSET_POLICIES = ['WARN_ONLY', 'BLOCK_NEW_CONSUMERS', 'HARD_BLOCK'] as const;

/** Human label for a tier; CANARY is a manual tier only (nothing routes traffic to it). */
function tierLabel(tier: string): string {
  if (tier === 'CANARY') return 'Canary (manual tier — no traffic routing yet)';
  return tier;
}

/** Migration progress only makes sense for channels readers are moving away from. */
function showsMigrationProgress(tier: string): boolean {
  return tier === 'LTS' || tier === 'DEPRECATED';
}

function sunsetPolicyDescription(policy?: string | null): string {
  switch (policy) {
    case 'WARN_ONLY':
      return 'IceAge raises alerts after sunset; nothing is refused.';
    case 'BLOCK_NEW_CONSUMERS':
      return 'IceAge refuses to register new consumers.';
    case 'HARD_BLOCK':
      return 'After sunset IceAge refuses consumer registrations and heartbeats; it does not block reads in your query engine.';
    default:
      return '';
  }
}

function sunsetLabel(c: ReleaseChannel): { text: string; tone: 'red' | 'yellow' | 'muted' | 'green' } {
  if (c.channel_tier === 'RETIRED') return { text: 'retired', tone: 'muted' };
  if (c.days_to_sunset === null || c.days_to_sunset === undefined) return { text: 'no sunset', tone: 'muted' };
  if (c.overdue || c.days_to_sunset < 0) return { text: `overdue ${Math.abs(c.days_to_sunset)}d`, tone: 'red' };
  if (c.days_to_sunset <= 30) return { text: `${c.days_to_sunset}d to sunset`, tone: 'yellow' };
  return { text: `${c.days_to_sunset}d to sunset`, tone: 'green' };
}

const ChannelCard: React.FC<{ c: ReleaseChannel; selected: boolean; onClick: () => void }> = ({ c, selected, onClick }) => {
  const sunset = sunsetLabel(c);
  const active = c.consumers_on_lts + c.consumers_dual_reading;
  return (
    <button
      type="button"
      className={`channel-card tier-${c.channel_tier} ${selected ? 'selected' : ''}`}
      onClick={onClick}
      data-testid={`channel-card-${c.channel_name}`}
      data-tour="channel-card"
      data-channel={c.channel_name}
    >
      <div className="flex-between">
        <span className="mono" style={{ fontWeight: 700 }}>
          {c.channel_name}
        </span>
        <span className={`pill pill-${tierTone(c.channel_tier)}`} title={tierLabel(c.channel_tier)}>
          {c.channel_tier}
        </span>
      </div>
      <div className="mono text-sm text-muted" style={{ overflowWrap: 'anywhere' }}>
        {c.target_fqn}
        {c.iceberg_ref ? ` @ ${c.iceberg_ref}` : ''}
      </div>
      <div className="flex-row text-sm" style={{ gap: 6, flexWrap: 'wrap' }}>
        <span className="pill pill-muted">{c.backing_mode}</span>
        <span className="pill pill-muted">schema {c.schema_version}</span>
        <span className={`pill pill-${sunset.tone}`}>
          <Clock size={10} /> {sunset.text}
        </span>
      </div>
      {c.consumers_total > 0 && !showsMigrationProgress(c.channel_tier) ? (
        <div className="flex-between text-sm">
          <span>
            <Users size={11} /> {c.consumers_total} registered consumer{c.consumers_total === 1 ? '' : 's'}
          </span>
          <span className="text-muted">{c.reads_24h} reads/24h</span>
        </div>
      ) : c.consumers_total > 0 ? (
        <div className="stack-sm">
          <div className="flex-between text-sm">
            <span>
              <Users size={11} /> {active} of {c.consumers_total} still reading
            </span>
            <span className="text-muted">{c.reads_24h} reads/24h</span>
          </div>
          <div className="text-sm text-muted">Consumers migrated {c.consumer_progress_pct.toFixed(0)}%</div>
          <ProgressBar pct={c.consumer_progress_pct} tone="green" />
          <div className="text-sm text-muted">Traffic migrated {c.traffic_progress_pct.toFixed(0)}%</div>
          <ProgressBar pct={c.traffic_progress_pct} tone="blue" />
        </div>
      ) : (
        <div className="text-sm text-muted">No registered consumers</div>
      )}
    </button>
  );
};

export const ReleaseChannelsTab: React.FC<ReleaseChannelsTabProps> = ({
  catalogId,
  channels,
  channelsError,
  loading,
  namespaces,
  focusChannelId,
  onRefresh,
  onSeedDemo,
  seeding,
  onOpenTopology,
  notify,
  devMode = false,
}) => {
  const [selectedId, setSelectedId] = useState<string | null>(focusChannelId ?? null);
  const [detail, setDetail] = useState<ChannelDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<unknown>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirmEl, confirm] = useConfirm();

  const [showCreate, setShowCreate] = useState(false);
  const [showAddConsumer, setShowAddConsumer] = useState(false);
  const [promoteTier, setPromoteTier] = useState<string>('');
  const [promoteSchema, setPromoteSchema] = useState('');
  const [backportSource, setBackportSource] = useState('');

  useEffect(() => {
    if (focusChannelId) setSelectedId(focusChannelId);
  }, [focusChannelId]);

  useEffect(() => {
    if (!selectedId && channels.length > 0) {
      const lts = channels.find((c) => c.channel_tier === 'LTS') ?? channels[0];
      setSelectedId(lts.id);
    }
  }, [channels, selectedId]);

  const loadDetail = useCallback(async (id: string) => {
    setDetailLoading(true);
    setDetailError(null);
    try {
      setDetail(await api.getChannel(id));
    } catch (err) {
      setDetail(null);
      setDetailError(err);
    } finally {
      setDetailLoading(false);
    }
  }, []);

  useEffect(() => {
    if (selectedId) void loadDetail(selectedId);
    else setDetail(null);
  }, [selectedId, loadDetail, channels]);

  const grouped = useMemo(() => {
    const m = new Map<string, ReleaseChannel[]>();
    for (const c of channels) {
      const arr = m.get(c.logical_asset) ?? [];
      arr.push(c);
      m.set(c.logical_asset, arr);
    }
    for (const arr of m.values()) {
      arr.sort((a, b) => (TIER_ORDER[a.channel_tier] ?? 9) - (TIER_ORDER[b.channel_tier] ?? 9));
    }
    return [...m.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  }, [channels]);

  const selected = detail?.channel ?? channels.find((c) => c.id === selectedId) ?? null;
  const siblings = selected ? channels.filter((c) => c.logical_asset === selected.logical_asset && c.id !== selected.id) : [];

  const totals = useMemo(() => {
    const live = channels.filter((c) => c.channel_tier !== 'RETIRED');
    return {
      channels: live.length,
      lts: live.filter((c) => c.channel_tier === 'LTS').length,
      readers: live
        .filter((c) => c.channel_tier === 'LTS' || c.channel_tier === 'DEPRECATED')
        .reduce((s, c) => s + c.consumers_on_lts + c.consumers_dual_reading, 0),
      overdue: live.filter((c) => c.overdue).length,
      reads24: live.reduce((s, c) => s + c.reads_24h, 0),
    };
  }, [channels]);

  async function act<T>(key: string, fn: () => Promise<T>, okTitle: string, okDetail?: (r: T) => string) {
    setBusy(key);
    try {
      const r = await fn();
      notify('ok', okTitle, okDetail ? okDetail(r) : undefined);
      await onRefresh();
      if (selectedId) await loadDetail(selectedId);
    } catch (err) {
      notify('error', `${okTitle} failed`, describeApiError(err));
    } finally {
      setBusy(null);
    }
  }

  async function handleRetire(force: boolean) {
    if (!selected) return;
    const active = selected.consumers_on_lts + selected.consumers_dual_reading;
    const ok = await confirm({
      title: `Retire ${selected.channel_name}`,
      message: (
        <>
          Retiring sets the tier to RETIRED and disables auto-backport.
          {selected.backing_mode === 'compat_view' && (
            <>
              {' '}
              The compat view <code className="inline-code">{selected.target_fqn}</code> will be dropped.
            </>
          )}
          {active > 0 && (
            <div style={{ marginTop: 8, color: 'var(--accent-red)' }}>
              {active} consumer(s) still read this channel.{' '}
              {force ? 'Force retire (Admin) will break them.' : 'The server will refuse unless you force it.'}
            </div>
          )}
        </>
      ),
      confirmLabel: force ? 'Force retire' : 'Retire',
      danger: true,
    });
    if (!ok) return;
    await act('retire', () => api.retireChannel(selected.id, force), `Retired ${selected.channel_name}`);
  }

  async function handleBackport() {
    if (!selected) return;
    const isView = selected.backing_mode === 'compat_view';
    const source = siblings.find((s) => s.id === backportSource);
    const ok = await confirm({
      title: isView ? `Refresh LTS view ${selected.channel_name}` : `Backport into ${selected.channel_name}`,
      message: isView ? (
        <>
          Re-projects the v1 columns from main into{' '}
          <code className="inline-code">{selected.target_fqn}</code>. Fails if a v1 column is gone.
        </>
      ) : (
        <>
          Refreshes <code className="inline-code">{selected.target_fqn}</code>
          {selected.iceberg_ref ? ` @ ${selected.iceberg_ref}` : ''} from{' '}
          {source ? `${source.channel_name} (${source.channel_tier})` : 'the CURRENT channel'} and records a backport.
        </>
      ),
      confirmLabel: isView ? 'Refresh LTS view' : 'Backport',
    });
    if (!ok) return;
    await act(
      'backport',
      () => api.backportChannel(selected.id, backportSource || undefined),
      isView ? `Refresh LTS view ${selected.channel_name}` : `Backport into ${selected.channel_name}`,
      (r) => `${r.status}${r.error ? ` — ${r.error}` : ''}`
    );
  }

  if (loading && channels.length === 0) {
    return <LoadingState label="Loading release channels…" />;
  }

  return (
    <div className="stack-md" data-testid="channels-tab">
      {confirmEl}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <Radio size={16} />
            <span>Release Channels (LTS)</span>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              Dashboards that cannot migrate keep reading an LTS channel while CURRENT moves on.
            </span>
          </div>
          <div className="flex-row">
            <button type="button" className="btn btn-sm" onClick={() => void onRefresh()}>
              <RefreshCw size={12} className={loading ? 'spin' : ''} /> Refresh
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={() => setShowCreate(true)}>
              <Plus size={12} /> New channel
            </button>
          </div>
        </div>
        <div className="panel-body">
          <div className="kpi-grid">
            <div className="stat-card">
              <div className="stat-label">Live channels</div>
              <div className="stat-value">{totals.channels}</div>
            </div>
            <div className="stat-card">
              <div className="stat-label">LTS channels</div>
              <div className="stat-value" style={{ color: 'var(--accent-purple)' }}>
                {totals.lts}
              </div>
            </div>
            <div className="stat-card">
              <div className="stat-label">Consumers still on LTS</div>
              <div className="stat-value">{totals.readers}</div>
            </div>
            <div className="stat-card">
              <div className="stat-label">Overdue sunsets</div>
              <div className="stat-value" style={{ color: totals.overdue ? 'var(--accent-red)' : undefined }}>
                {totals.overdue}
              </div>
            </div>
            <div className="stat-card">
              <div className="stat-label">Reads / 24h</div>
              <div className="stat-value">{totals.reads24}</div>
            </div>
          </div>
        </div>
      </div>

      {channelsError && channels.length === 0 ? (
        <div className="panel">
          <ErrorState error={channelsError} onRetry={() => void onRefresh()} context="Release channels" />
        </div>
      ) : channels.length === 0 ? (
        <div className="panel">
          <EmptyState
            title="No release channels yet."
            detail="A channel publishes one logical dataset at a tier (CURRENT, LTS, CANARY…). The multi-branch demo creates v2-current and v1-lts with three BI/dbt consumers."
            action={
              <div className="flex-row" style={{ justifyContent: 'center' }}>
                <button type="button" className="btn btn-primary btn-sm" disabled={seeding} onClick={() => void onSeedDemo()}>
                  {seeding ? 'Seeding…' : 'Seed multi-branch demo'}
                </button>
                <button type="button" className="btn btn-sm" onClick={() => setShowCreate(true)}>
                  Create channel
                </button>
              </div>
            }
          />
        </div>
      ) : (
        <div className="split-main-side" style={{ gridTemplateColumns: 'minmax(0, 1fr) minmax(0, 1.25fr)' }}>
          <div className="stack-md" data-tour="channel-list">
            {grouped.map(([asset, list]) => (
              <div className="panel" key={asset}>
                <div className="panel-header">
                  <span className="mono">{asset}</span>
                  <button
                    type="button"
                    className="btn btn-sm"
                    title="Show branches for this table"
                    onClick={() => onOpenTopology(asset, null)}
                  >
                    <GitBranch size={12} /> Topology
                  </button>
                </div>
                <div className="panel-body stack-sm">
                  {list.map((c) => (
                    <ChannelCard key={c.id} c={c} selected={c.id === selectedId} onClick={() => setSelectedId(c.id)} />
                  ))}
                </div>
              </div>
            ))}
          </div>

          <div className="stack-md">
            {detailLoading && !detail ? (
              <div className="panel">
                <LoadingState label="Loading channel…" />
              </div>
            ) : detailError ? (
              <div className="panel">
                <ErrorState error={detailError} onRetry={() => selectedId && void loadDetail(selectedId)} />
              </div>
            ) : !selected || !detail ? (
              <div className="panel">
                <EmptyState title="Select a channel." />
              </div>
            ) : (
              <>
                <div className="panel" data-tour="channel-detail" data-channel={selected.channel_name}>
                  <div className="panel-header">
                    <div className="flex-row">
                      <span className="mono">{selected.channel_name}</span>
                      <span className={`pill pill-${tierTone(selected.channel_tier)}`}>{tierLabel(selected.channel_tier)}</span>
                    </div>
                    <button type="button" className="btn btn-sm" onClick={() => setSelectedId(null)}>
                      <X size={12} />
                    </button>
                  </div>
                  <div className="panel-body stack-sm">
                    <dl className="kv-grid">
                      <dt>logical asset</dt>
                      <dd className="mono">{selected.logical_asset}</dd>
                      <dt>served as</dt>
                      <dd className="mono">
                        {selected.target_fqn}
                        {selected.iceberg_ref ? ` @ ${selected.iceberg_ref}` : ''} ({selected.backing_mode})
                      </dd>
                      <dt>schema</dt>
                      <dd className="mono">{selected.schema_version}</dd>
                      <dt>published</dt>
                      <dd className="mono">
                        {selected.last_published_snapshot_id != null ? shortSha(String(selected.last_published_snapshot_id), 14) : '—'}{' '}
                        <span className="text-muted">{formatRelative(selected.last_published_at)}</span>
                      </dd>
                      <dt>pinned bundle</dt>
                      <dd className="mono">{shortSha(selected.pinned_bundle_sha256, 16)}</dd>
                      <dt>sunset</dt>
                      <dd>
                        {selected.sunset_at ? formatTimestamp(selected.sunset_at) : '—'}{' '}
                        <span className={`pill pill-${sunsetLabel(selected).tone}`}>{sunsetLabel(selected).text}</span>{' '}
                        <span className="text-muted text-sm">policy {selected.sunset_policy}</span>
                        {sunsetPolicyDescription(selected.sunset_policy) && (
                          <div className="text-muted text-sm">{sunsetPolicyDescription(selected.sunset_policy)}</div>
                        )}
                      </dd>
                      <dt>auto-backport</dt>
                      <dd>
                        {selected.auto_backport
                          ? 'on (experimental: runs only if the server has ICEAGE_AUTO_BACKPORT=1)'
                          : 'off'}
                      </dd>
                    </dl>

                    <div className="flex-row" style={{ flexWrap: 'wrap', gap: 6, marginTop: 6 }}>
                      <select
                        className="select"
                        style={{ width: 150 }}
                        value={promoteTier}
                        onChange={(e) => setPromoteTier(e.target.value)}
                        aria-label="Target tier"
                      >
                        <option value="">next tier (auto)</option>
                        {TIERS.filter((t) => t !== 'RETIRED').map((t) => (
                          <option key={t} value={t}>
                            {tierLabel(t)}
                          </option>
                        ))}
                      </select>
                      <input
                        className="input mono"
                        style={{ width: 120 }}
                        placeholder="schema ver"
                        value={promoteSchema}
                        onChange={(e) => setPromoteSchema(e.target.value)}
                      />
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busy !== null || selected.channel_tier === 'RETIRED'}
                        title="Approver: CANARY→CURRENT→LTS→DEPRECATED. Promoting to CURRENT demotes the old CURRENT to LTS."
                        onClick={() =>
                          void act(
                            'promote',
                            () => api.promoteChannel(selected.id, promoteTier || undefined, promoteSchema || undefined),
                            `Promoted ${selected.channel_name}`,
                            (r) => `now ${r.channel_tier}`
                          )
                        }
                      >
                        <ArrowUpCircle size={12} /> Promote
                      </button>
                    </div>

                    <div className="flex-row" style={{ flexWrap: 'wrap', gap: 6 }}>
                      {selected.backing_mode !== 'compat_view' && (
                        <select
                          className="select"
                          style={{ width: 200 }}
                          value={backportSource}
                          onChange={(e) => setBackportSource(e.target.value)}
                          aria-label="Backport source"
                        >
                          <option value="">from CURRENT (default)</option>
                          {siblings.map((s) => (
                            <option key={s.id} value={s.id}>
                              from {s.channel_name} ({s.channel_tier})
                            </option>
                          ))}
                        </select>
                      )}
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busy !== null || selected.channel_tier === 'RETIRED'}
                        title={
                          selected.backing_mode === 'compat_view'
                            ? 'Re-projects the v1 columns from main. Fails if a v1 column is gone.'
                            : 'Engineer: refresh this channel from CURRENT and record a backport'
                        }
                        onClick={() => void handleBackport()}
                        data-tour="channel-refresh"
                      >
                        <History size={12} />{' '}
                        {selected.backing_mode === 'compat_view' ? 'Refresh LTS view' : 'Backport'}
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm"
                        onClick={() => setShowAddConsumer(true)}
                        disabled={selected.channel_tier === 'RETIRED'}
                      >
                        <Plus size={12} /> Add consumer
                      </button>
                      <button
                        type="button"
                        className="btn btn-sm btn-danger"
                        disabled={busy !== null || selected.channel_tier === 'RETIRED'}
                        onClick={() => void handleRetire(false)}
                      >
                        <Archive size={12} /> Retire
                      </button>
                      {selected.consumers_on_lts + selected.consumers_dual_reading > 0 && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={busy !== null || selected.channel_tier === 'RETIRED'}
                          title="Admin only"
                          onClick={() => void handleRetire(true)}
                        >
                          Force retire
                        </button>
                      )}
                    </div>
                    {selected.backing_mode === 'compat_view' && (
                      <div className="text-muted text-sm">
                        Refresh LTS view: re-projects the v1 columns from main. Fails if a v1 column is gone.
                      </div>
                    )}
                  </div>
                </div>

                <div className="panel" data-tour="consumer-roster">
                  <div className="panel-header">
                    <span>
                      Consumers ({detail.consumers.length})
                      {showsMigrationProgress(selected.channel_tier) && (
                        <>
                          {' '}
                          · migrated {selected.consumer_progress_pct.toFixed(0)}% · traffic{' '}
                          {selected.traffic_progress_pct.toFixed(0)}%
                        </>
                      )}
                    </span>
                  </div>
                  {detail.consumers.length === 0 ? (
                    <EmptyState
                      title="No consumers registered on this channel."
                      detail="Add one, or let readers report themselves with POST /api/channels/{id}/heartbeat."
                    />
                  ) : (
                    <div className="data-table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Consumer</th>
                            <th>Owner</th>
                            <th>Status</th>
                            <th style={{ textAlign: 'right' }}>Reads 24h / total</th>
                            <th>Last read</th>
                            <th />
                          </tr>
                        </thead>
                        <tbody>
                          {detail.consumers.map((c) => (
                            <tr key={c.id}>
                              <td>
                                <div className="mono" style={{ fontWeight: 600 }}>
                                  {c.consumer_name}
                                </div>
                                <div className="text-muted text-sm">{c.consumer_kind}</div>
                              </td>
                              <td className="text-sm">
                                {c.owner}
                                {c.contact_channel && <div className="text-muted">{c.contact_channel}</div>}
                              </td>
                              <td>
                                <select
                                  className={`select pill-${consumerStatusTone(c.migration_status)}`}
                                  style={{ width: 140, fontWeight: 600, fontSize: 12 }}
                                  value={c.migration_status}
                                  disabled={busy !== null}
                                  aria-label={`Status for ${c.consumer_name}`}
                                  onChange={(e) =>
                                    void act(
                                      `status:${c.id}`,
                                      () => api.updateConsumerStatus(selected.id, c.id, e.target.value),
                                      `${c.consumer_name} → ${e.target.value}`
                                    )
                                  }
                                >
                                  {CONSUMER_STATUSES.map((s) => (
                                    <option key={s} value={s}>
                                      {s}
                                    </option>
                                  ))}
                                </select>
                              </td>
                              <td className="mono text-sm" style={{ textAlign: 'right' }}>
                                {c.read_count_24h} / {c.read_count_total}
                              </td>
                              <td className="text-sm" title={c.last_seen_at}>
                                {formatRelative(c.last_seen_at)}
                              </td>
                              <td>
                                {devMode && (
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  title="Dev only: record a simulated read (heartbeat) from this consumer"
                                  disabled={busy !== null}
                                  onClick={() =>
                                    void act(
                                      `hb:${c.id}`,
                                      () =>
                                        api.channelHeartbeat(selected.id, {
                                          consumer_name: c.consumer_name,
                                          consumer_kind: c.consumer_kind,
                                          owner: c.owner,
                                          read_count: 1,
                                        }),
                                      `Heartbeat from ${c.consumer_name}`
                                    )
                                  }
                                >
                                  <Activity size={11} /> Simulate read (dev)
                                </button>
                                )}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>

                <div className="panel">
                  <div className="panel-header">
                    <span>Backports ({detail.backports.length})</span>
                  </div>
                  {detail.backports.length === 0 ? (
                    <EmptyState title="No backports recorded." />
                  ) : (
                    <div className="data-table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Started</th>
                            <th>Trigger</th>
                            <th>Status</th>
                            <th>Source → target snapshot</th>
                          </tr>
                        </thead>
                        <tbody>
                          {detail.backports.map((b) => (
                            <tr key={b.id}>
                              <td className="text-sm">{formatTimestamp(b.started_at)}</td>
                              <td className="text-sm">{b.trigger_kind}</td>
                              <td>
                                <span
                                  className={`pill pill-${
                                    b.status === 'SUCCEEDED' || b.status === 'SUCCESS'
                                      ? 'green'
                                      : b.status === 'FAILED'
                                        ? 'red'
                                        : 'yellow'
                                  }`}
                                  title={b.error ?? undefined}
                                >
                                  {b.status}
                                </span>
                              </td>
                              <td className="mono text-sm">
                                {b.source_snapshot_id != null ? shortSha(String(b.source_snapshot_id), 10) : '—'} →{' '}
                                {b.target_snapshot_id != null ? shortSha(String(b.target_snapshot_id), 10) : '—'}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>
              </>
            )}
          </div>
        </div>
      )}

      {showAddConsumer && selected && (
        <AddConsumerModal
          channelName={selected.channel_name}
          onClose={() => setShowAddConsumer(false)}
          onSubmit={async (input) => {
            await api.addChannelConsumer(selected.id, input);
            notify('ok', 'Consumer added', `${input.consumer_name} on ${selected.channel_name}`);
            setShowAddConsumer(false);
            await onRefresh();
            await loadDetail(selected.id);
          }}
        />
      )}

      {showCreate && (
        <CreateChannelModal
          catalogId={catalogId}
          namespaces={namespaces}
          onClose={() => setShowCreate(false)}
          onSubmit={async (input) => {
            const created = await api.createChannel(input);
            notify('ok', 'Channel created', `${created.logical_asset}:${created.channel_name}`);
            setShowCreate(false);
            await onRefresh();
            setSelectedId(created.id);
          }}
        />
      )}
    </div>
  );
};

const AddConsumerModal: React.FC<{
  channelName: string;
  onClose: () => void;
  onSubmit: (input: {
    consumer_name: string;
    consumer_kind: string;
    owner: string;
    contact_channel?: string;
    migration_status: ConsumerStatus;
  }) => Promise<void>;
}> = ({ channelName, onClose, onSubmit }) => {
  const [name, setName] = useState('');
  const [kind, setKind] = useState('bi_dashboard');
  const [owner, setOwner] = useState('analytics');
  const [contact, setContact] = useState('');
  const [status, setStatus] = useState<ConsumerStatus>('ON_LTS');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<unknown>(null);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" style={{ maxWidth: 480 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <span>Add consumer to {channelName}</span>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <X size={14} />
          </button>
        </div>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!name.trim()) return;
            setSaving(true);
            setError(null);
            onSubmit({
              consumer_name: name.trim(),
              consumer_kind: kind,
              owner: owner.trim() || 'analytics',
              contact_channel: contact.trim() || undefined,
              migration_status: status,
            })
              .catch(setError)
              .finally(() => setSaving(false));
          }}
        >
          <div className="modal-body form-grid">
            {error ? <div className="banner banner-error">{describeApiError(error)}</div> : null}
            <div>
              <label className="form-label">Consumer name</label>
              <input
                className="input mono"
                placeholder="looker:cfo_daily_revenue"
                value={name}
                onChange={(e) => setName(e.target.value)}
                autoFocus
              />
            </div>
            <div>
              <label className="form-label">Kind</label>
              <select className="select" value={kind} onChange={(e) => setKind(e.target.value)}>
                <option value="bi_dashboard">bi_dashboard</option>
                <option value="dbt_model">dbt_model</option>
                <option value="notebook">notebook</option>
                <option value="service">service</option>
                <option value="ml_feature">ml_feature</option>
              </select>
            </div>
            <div>
              <label className="form-label">Owner</label>
              <input className="input" value={owner} onChange={(e) => setOwner(e.target.value)} />
            </div>
            <div>
              <label className="form-label">Contact (optional)</label>
              <input className="input" placeholder="#finance-data" value={contact} onChange={(e) => setContact(e.target.value)} />
            </div>
            <div>
              <label className="form-label">Status</label>
              <select className="select" value={status} onChange={(e) => setStatus(e.target.value as ConsumerStatus)}>
                {CONSUMER_STATUSES.map((s) => (
                  <option key={s} value={s}>
                    {s}
                  </option>
                ))}
              </select>
            </div>
          </div>
          <div className="modal-footer">
            <button type="button" className="btn" onClick={onClose} disabled={saving}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={saving || !name.trim()}>
              {saving ? 'Adding…' : 'Add consumer'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};

const CreateChannelModal: React.FC<{
  catalogId: string;
  namespaces: TreeNamespace[];
  onClose: () => void;
  onSubmit: (input: Parameters<typeof api.createChannel>[0]) => Promise<void>;
}> = ({ catalogId, namespaces, onClose, onSubmit }) => {
  const tables = namespaces.flatMap((n) => n.assets.map((a) => a.fqn));
  const [asset, setAsset] = useState(tables[0] ?? '');
  const [name, setName] = useState('v1-lts');
  const [tier, setTier] = useState<ChannelTier>('LTS');
  const [mode, setMode] = useState<ChannelBackingMode>('iceberg_branch');
  const [target, setTarget] = useState('');
  const [ref, setRef] = useState('lts_v1');
  const [schema, setSchema] = useState('1.0.0');
  const [sunset, setSunset] = useState('');
  const [sunsetPolicy, setSunsetPolicy] = useState<string>('WARN_ONLY');
  const [compatCols, setCompatCols] = useState('');
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<unknown>(null);

  const effectiveTarget = target.trim() || (mode === 'compat_view' ? `${asset}_${name.replace(/[^a-z0-9]+/gi, '_')}` : asset);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" style={{ maxWidth: 560 }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <span>New release channel</span>
          <button type="button" className="btn btn-sm" onClick={onClose}>
            <X size={14} />
          </button>
        </div>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            setSaving(true);
            setError(null);
            onSubmit({
              catalog_id: catalogId,
              logical_asset: asset.trim(),
              channel_name: name.trim(),
              channel_tier: tier,
              backing_mode: mode,
              target_fqn: effectiveTarget,
              source_table: mode === 'compat_view' ? asset.trim() : undefined,
              iceberg_ref: mode === 'iceberg_branch' ? ref.trim() || undefined : undefined,
              schema_version: schema.trim() || '1.0.0',
              sunset_at: sunset ? new Date(sunset).toISOString() : undefined,
              sunset_policy: sunsetPolicy,
              compat_columns: compatCols
                .split(',')
                .map((c) => c.trim())
                .filter(Boolean),
              create_compat_view: mode === 'compat_view',
            })
              .catch(setError)
              .finally(() => setSaving(false));
          }}
        >
          <div className="modal-body form-grid">
            {error ? <div className="banner banner-error">{describeApiError(error)}</div> : null}
            <div>
              <label className="form-label">Logical asset (table)</label>
              <input className="input mono" list="channel-asset-list" value={asset} onChange={(e) => setAsset(e.target.value)} />
              <datalist id="channel-asset-list">
                {tables.map((t) => (
                  <option key={t} value={t} />
                ))}
              </datalist>
            </div>
            <div className="grid-2">
              <div>
                <label className="form-label">Channel name</label>
                <input className="input mono" value={name} onChange={(e) => setName(e.target.value)} />
              </div>
              <div>
                <label className="form-label">Tier</label>
                <select className="select" value={tier} onChange={(e) => setTier(e.target.value as ChannelTier)}>
                  {TIERS.filter((t) => t !== 'RETIRED').map((t) => (
                    <option key={t} value={t}>
                      {tierLabel(t)}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div>
              <label className="form-label">Backing mode</label>
              <select className="select" value={mode} onChange={(e) => setMode(e.target.value as ChannelBackingMode)}>
                {BACKING_MODES.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
              <div className="text-muted text-sm" style={{ marginTop: 4 }}>
                {mode === 'iceberg_branch' && 'Readers query a pinned Iceberg branch of the same table.'}
                {mode === 'compat_view' && 'A view exposes the old column set on top of the new table.'}
                {mode === 'dual_table' && 'A separate physical table is kept up to date for old readers.'}
              </div>
            </div>
            {mode === 'iceberg_branch' && (
              <div>
                <label className="form-label">Iceberg ref</label>
                <input className="input mono" value={ref} onChange={(e) => setRef(e.target.value)} />
              </div>
            )}
            {mode === 'compat_view' && (
              <div>
                <label className="form-label">Compat columns (comma-separated, optional)</label>
                <input
                  className="input mono"
                  placeholder="day, orders, revenue"
                  value={compatCols}
                  onChange={(e) => setCompatCols(e.target.value)}
                />
              </div>
            )}
            <div>
              <label className="form-label">Target FQN (what readers query)</label>
              <input className="input mono" placeholder={effectiveTarget} value={target} onChange={(e) => setTarget(e.target.value)} />
            </div>
            <div className="grid-2">
              <div>
                <label className="form-label">Schema version</label>
                <input className="input mono" value={schema} onChange={(e) => setSchema(e.target.value)} />
              </div>
              <div>
                <label className="form-label">Sunset date (optional)</label>
                <input className="input" type="date" value={sunset} onChange={(e) => setSunset(e.target.value)} />
              </div>
            </div>
            <div>
              <label className="form-label">Sunset policy</label>
              <select className="select" value={sunsetPolicy} onChange={(e) => setSunsetPolicy(e.target.value)}>
                {SUNSET_POLICIES.map((p) => (
                  <option key={p} value={p}>
                    {p}
                  </option>
                ))}
              </select>
              <div className="text-muted text-sm" style={{ marginTop: 4 }}>
                {sunsetPolicyDescription(sunsetPolicy)}
              </div>
            </div>
          </div>
          <div className="modal-footer">
            <button type="button" className="btn" onClick={onClose} disabled={saving}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary" disabled={saving || !asset.trim() || !name.trim()}>
              {saving ? 'Creating…' : 'Create channel'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
