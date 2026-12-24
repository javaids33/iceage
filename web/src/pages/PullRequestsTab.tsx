import React, { useEffect, useRef, useState } from 'react';
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  GitMerge,
  GitPullRequest,
  Info,
  Plus,
  RefreshCw,
  ShieldAlert,
  ShieldCheck,
  X,
  XCircle,
} from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { AgentImpact, CodeKind, CoordinationReport, ExecRuntime, PullRequest, TreeNamespace } from '../api/types';
import { CodeDiffView } from '../components/CodeDiffView';
import { errorMessage, formatRelative, formatTimestamp, shortSha } from '../utils/format';
import {
  isOpenPr,
  isOutOfDate,
  isTerminalPr,
  prApprovals,
  prStatusLabel,
  prStatusTone,
} from '../utils/prStatus';

interface PullRequestsTabProps {
  catalogId: string;
  prs: PullRequest[];
  namespaces: TreeNamespace[];
  onRefreshPrs: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
  /** Deep-link from Mission Control / Branch Topology. */
  focusPrId?: string | null;
  /** Deep-link from the URL hash (#/prs/<number>). */
  focusPrNumber?: number | null;
}

type PrFilter = 'ALL' | 'OPEN' | 'MERGED' | 'CLOSED';
const FILTER_LABELS: Record<PrFilter, string> = {
  ALL: 'All',
  OPEN: 'Open',
  MERGED: 'Merged',
  CLOSED: 'Closed',
};

const SAMPLE_CAP = 10;

function renderCell(v: unknown): string {
  if (v === null || v === undefined) return 'NULL';
  if (typeof v === 'object') return JSON.stringify(v);
  return String(v);
}

function SampleTable({
  title,
  rows,
  tone,
}: {
  title: string;
  rows: Array<Record<string, unknown>>;
  tone: 'added' | 'removed';
}) {
  const shown = rows.slice(0, SAMPLE_CAP);
  const columns = Array.from(new Set(shown.flatMap((r) => Object.keys(r))));
  return (
    <div style={{ minWidth: 0 }}>
      <div className="text-sm" style={{ fontWeight: 600, marginBottom: 6 }}>
        {title}{' '}
        <span className="text-muted">
          ({rows.length > SAMPLE_CAP ? `first ${SAMPLE_CAP} of ${rows.length} sampled` : `${rows.length} sampled`})
        </span>
      </div>
      {shown.length === 0 ? (
        <div className="text-muted text-sm">None.</div>
      ) : (
        <div style={{ overflowX: 'auto' }}>
          <table className="data-table" data-testid={`pr-sample-${tone}`}>
            <thead>
              <tr>
                {columns.map((c) => (
                  <th key={c}>{c}</th>
                ))}
              </tr>
            </thead>
            <tbody>
              {shown.map((r, i) => (
                <tr key={i}>
                  {columns.map((c) => {
                    const v = r[c];
                    return (
                      <td
                        key={c}
                        className="mono"
                        style={v === null || v === undefined ? { color: 'var(--accent-red)' } : undefined}
                      >
                        {renderCell(v)}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

/** Sample of the rows the PR's branch adds and removes compared with the baseline. */
function SampleRowsPanel({
  added,
  removed,
  branch,
}: {
  added: Array<Record<string, unknown>>;
  removed: Array<Record<string, unknown>>;
  branch: string;
}) {
  return (
    <div className="panel" data-testid="pr-sample-rows" data-tour="pr-sample-rows">
      <div className="panel-header">Sample of rows this PR produces</div>
      <div className="panel-body">
        <div className="text-sm text-muted" style={{ marginBottom: 10 }}>
          These rows were built on the PR&apos;s own Iceberg branch <span className="mono">{branch}</span>.
          Readers of <span className="mono">main</span> do not see them until the PR is merged.
        </div>
        {added.length === 0 && removed.length === 0 ? (
          <div className="text-muted text-sm">No row differences sampled.</div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
            <SampleTable title="Rows the branch adds" rows={added} tone="added" />
            <SampleTable title="Rows the branch removes" rows={removed} tone="removed" />
          </div>
        )}
      </div>
    </div>
  );
}

const IMPACT_PILL: Record<AgentImpact, string> = {
  none: 'pill pill-green',
  unclear: 'pill pill-muted',
  changes_values: 'pill pill-yellow',
  breaks: 'pill pill-red',
};

/**
 * Experimental: before this PR merges, IceAge builds each downstream table's own code on the PR's
 * snapshot (a canary) and a model reads the results, writes notices and proposes fix PRs. The
 * canary's rating is a floor the model cannot lower; fix PRs need a person's approval.
 */
function CoordinatePanel({ prId }: { prId: string }) {
  const [report, setReport] = useState<CoordinationReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let live = true;
    api
      .getPrCoordination(prId)
      .then((r) => {
        if (live && r.output) setReport({ ...r.output, run: r.run ?? undefined });
      })
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [prId]);

  async function run() {
    setBusy(true);
    setError(null);
    try {
      setReport(await api.coordinatePr(prId));
    } catch (err) {
      setError(describeApiError(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="stack-sm" data-testid="pr-coordinate">
      <div className="flex-row">
        <button className="btn btn-sm" disabled={busy} onClick={() => void run()}>
          <Bot size={13} /> {busy ? 'Running canaries and asking the agent…' : 'Check downstream before merge'}
        </button>
        <span className="pill pill-yellow">experimental</span>
        {report?.run && (
          <span className="text-muted text-sm">
            {report.run.model} · {(report.run.input_tokens + report.run.output_tokens).toLocaleString()} tokens ·{' '}
            {(report.run.duration_ms / 1000).toFixed(1)} s · {formatRelative(report.run.created_at)}
          </span>
        )}
      </div>
      {error && <div className="text-sm text-muted">{error}</div>}
      {report?.model_error && (
        <div className="text-sm text-muted">The model&apos;s answer could not be used: {report.model_error}</div>
      )}
      {report && report.dependents.length > 0 && (
        <div className="data-table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Downstream table</th>
                <th>Impact</th>
                <th>Why</th>
                <th>Fix PR</th>
              </tr>
            </thead>
            <tbody>
              {report.dependents.map((d) => {
                const fix = report.fix_prs?.find((f) => f.fqn === d.fqn);
                const fixErr = report.fix_errors?.find((f) => f.fqn === d.fqn);
                return (
                  <tr key={d.fqn}>
                    <td className="mono text-sm">{d.fqn}</td>
                    <td>
                      <span className={IMPACT_PILL[d.impact]}>{d.impact.replace('_', ' ')}</span>
                      <div className="text-muted text-sm" title="The canary's rating is a floor the model cannot lower">
                        canary {d.floor.replace('_', ' ')}
                        {d.model_impact ? ` · model ${d.model_impact.replace('_', ' ')}` : ''}
                      </div>
                    </td>
                    <td className="text-sm">{d.reason}</td>
                    <td className="text-sm">
                      {fix ? (
                        <span className="mono">
                          #{fix.pr_number} ({fix.status})
                        </span>
                      ) : fixErr ? (
                        <span title={fixErr.error}>not opened</span>
                      ) : d.fix_refused ? (
                        <span className="text-muted" title={d.fix_refused}>
                          none
                        </span>
                      ) : (
                        <span className="text-muted">none</span>
                      )}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {report?.summary_for_upstream && (
        <div className="text-sm">
          <span className="text-muted">For the author:</span> {report.summary_for_upstream}
        </div>
      )}
      {report && (
        <div className="text-muted text-sm">
          Fix PRs are built on this PR&apos;s snapshot, cannot merge before it does, and need a person&apos;s approval.
        </div>
      )}
    </div>
  );
}

function StatusPill({ status }: { status: PullRequest['status'] }) {
  return (
    <span className={`pill pill-${prStatusTone(status)}`} title={status}>
      {prStatusLabel(status)}
    </span>
  );
}

export const PullRequestsTab: React.FC<PullRequestsTabProps> = ({
  catalogId,
  prs,
  namespaces,
  onRefreshPrs,
  notify,
  focusPrId,
  focusPrNumber,
}) => {
  const [filterStatus, setFilterStatus] = useState<PrFilter>('ALL');
  const [selectedPrId, setSelectedPrId] = useState<string | null>(focusPrId ?? null);

  useEffect(() => {
    if (focusPrId) {
      setFilterStatus('ALL');
      setSelectedPrId(focusPrId);
    }
  }, [focusPrId]);

  // #/prs/<number> deep link: resolve the number once the PR list is loaded.
  const appliedFocusNumber = useRef<number | null>(null);
  useEffect(() => {
    if (focusPrNumber == null || appliedFocusNumber.current === focusPrNumber) return;
    const match = prs.find((p) => p.number === focusPrNumber);
    if (!match) return;
    appliedFocusNumber.current = focusPrNumber;
    setFilterStatus('ALL');
    setSelectedPrId(match.id);
  }, [focusPrNumber, prs]);

  const [selectedPr, setSelectedPr] = useState<PullRequest | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);

  // Create PR modal
  const [showNewPr, setShowNewPr] = useState(false);
  const [prTitle, setPrTitle] = useState('');
  const [prDesc, setPrDesc] = useState('');
  const [prTargets, setPrTargets] = useState('');
  const [prBranch, setPrBranch] = useState('');
  const [prKind, setPrKind] = useState<CodeKind>('sql');
  const [prRuntime, setPrRuntime] = useState<ExecRuntime>('python');
  const [prEntrypoint, setPrEntrypoint] = useState('query.sql');
  const [prCode, setPrCode] = useState('SELECT * FROM {{source}}');
  const [prSubmitting, setPrSubmitting] = useState(false);
  const [prError, setPrError] = useState<string | null>(null);

  const filteredPrs = prs.filter((p) => {
    if (filterStatus === 'ALL') return true;
    if (filterStatus === 'OPEN') return isOpenPr(p);
    if (filterStatus === 'MERGED') return p.status === 'MERGED';
    return p.status === 'CLOSED' || p.status === 'REJECTED';
  });

  useEffect(() => {
    if (filteredPrs.length > 0) {
      // Functional update so a deep-link selection made in the same render wins.
      setSelectedPrId((cur) => cur ?? filteredPrs[0].id);
    }
  }, [filteredPrs]);

  // Keep the URL in step with the selected PR so it can be shared / reloaded.
  useEffect(() => {
    const pr = prs.find((p) => p.id === selectedPrId);
    if (!pr) return;
    const want = `#/prs/${pr.number}`;
    if (window.location.hash.startsWith('#/prs') && window.location.hash !== want) {
      window.history.replaceState(null, '', want);
    }
  }, [selectedPrId, prs]);

  useEffect(() => {
    if (!selectedPrId) {
      setSelectedPr(null);
      return;
    }
    let cancelled = false;
    setDetailLoading(true);
    api
      .getPr(selectedPrId)
      .then((pr) => {
        if (!cancelled) setSelectedPr(pr);
      })
      .catch(() => {
        const fallback = prs.find((p) => p.id === selectedPrId) ?? null;
        if (!cancelled) setSelectedPr(fallback);
      })
      .finally(() => {
        if (!cancelled) setDetailLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedPrId, prs]);

  async function runPrAction(fn: () => Promise<PullRequest>, successTitle: string) {
    if (!selectedPr) return;
    setActionBusy(true);
    try {
      const updated = await fn();
      setSelectedPr(updated);
      notify('ok', successTitle, `PR #${updated.number} · ${prStatusLabel(updated.status)}`);
    } catch (err) {
      notify('error', 'PR action failed', errorMessage(err));
    } finally {
      setActionBusy(false);
      // Refresh the list and header badge whether the action worked or not.
      await onRefreshPrs();
    }
  }

  async function handleCreatePr(e: React.FormEvent) {
    e.preventDefault();
    const targetsList = prTargets
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    if (!prTitle.trim() || targetsList.length === 0) {
      setPrError('Title and at least one target table (e.g. story.anomalies) are required.');
      return;
    }
    setPrSubmitting(true);
    setPrError(null);
    try {
      // No author field: the server records the authenticated actor as the author.
      const created = await api.createPr({
        title: prTitle.trim(),
        description: prDesc.trim() || undefined,
        catalog_id: catalogId,
        target: targetsList[0],
        targets: targetsList,
        branch_name: prBranch.trim() || undefined,
        kind: prKind,
        runtime: prKind === 'exec' ? prRuntime : undefined,
        entrypoint: prEntrypoint.trim() || 'query.sql',
        code: prCode,
      });
      setShowNewPr(false);
      setPrTitle('');
      setPrDesc('');
      notify('ok', `Opened PR #${created.number}`, created.title);
      await onRefreshPrs();
      setFilterStatus('ALL');
      setSelectedPrId(created.id);
    } catch (err) {
      setPrError(errorMessage(err));
    } finally {
      setPrSubmitting(false);
    }
  }

  const allFqns = namespaces.flatMap((ns) => ns.assets.map((a) => a.fqn));

  const terminal = selectedPr ? isTerminalPr(selectedPr) : false;
  const stale = selectedPr ? isOutOfDate(selectedPr) : false;
  const ds = selectedPr?.diff_summary ?? null;
  const verdict = ds?.guardrail_verdict ?? null;
  const weakened = ds?.weakened_checks ?? [];
  const awaiting = ds?.awaiting_review ?? [];
  const nonBlocking = new Set([...weakened, ...awaiting]);
  const blocking = (verdict?.violations ?? []).filter((v) => !nonBlocking.has(v));
  const comparison = ds?.comparison ?? null;
  const approvals = selectedPr ? prApprovals(selectedPr) : [];

  return (
    <div className="split-explorer">
      {/* PR List */}
      <aside className="panel" data-testid="pr-list" data-tour="pr-list">
        <div className="panel-header">
          <span>Data pull requests</span>
          <div className="flex-row">
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => {
                if (!prTargets && allFqns.length > 0) setPrTargets(allFqns[0]);
                setShowNewPr(true);
              }}
            >
              <Plus size={12} /> New PR
            </button>
          </div>
        </div>
        <div className="panel-body stack-sm" style={{ padding: 10 }}>
          <div className="flex-row" style={{ gap: 4 }}>
            {(['ALL', 'OPEN', 'MERGED', 'CLOSED'] as const).map((st) => (
              <button
                key={st}
                type="button"
                className={`btn btn-sm ${filterStatus === st ? 'btn-primary' : ''}`}
                onClick={() => setFilterStatus(st)}
              >
                {FILTER_LABELS[st]}
              </button>
            ))}
          </div>

          {filteredPrs.length === 0 ? (
            <div className="text-muted text-sm" style={{ padding: 12 }}>
              No pull requests match this filter.
            </div>
          ) : (
            filteredPrs.map((pr) => (
              <button
                key={pr.id}
                type="button"
                data-testid={`pr-item-${pr.number}`}
                data-tour="pr-item"
                data-pr={pr.number}
                onClick={() => setSelectedPrId(pr.id)}
                style={{
                  textAlign: 'left',
                  padding: 10,
                  borderRadius: 6,
                  border:
                    selectedPrId === pr.id
                      ? '1px solid var(--accent-blue)'
                      : '1px solid var(--border-muted)',
                  background: selectedPrId === pr.id ? 'var(--accent-blue-bg)' : 'var(--bg-subtle)',
                  color: 'var(--text-primary)',
                  cursor: 'pointer',
                }}
              >
                <div className="flex-between">
                  <span className="mono text-sm" style={{ fontWeight: 700 }}>
                    #{pr.number}
                  </span>
                  <StatusPill status={pr.status} />
                </div>
                <div style={{ fontWeight: 600, fontSize: 13, marginTop: 4 }}>{pr.title}</div>
                <div className="text-muted text-sm mono" style={{ marginTop: 2 }}>
                  {pr.targets.join(', ')} · {pr.branch_name}
                </div>
              </button>
            ))
          )}
        </div>
      </aside>

      {/* PR Detail View */}
      <section className="stack-md">
        {!selectedPr ? (
          <div className="panel">
            <div className="panel-body empty-state">
              Select a data pull request to inspect its code diff, schema diff,{' '}
              <code>EXCEPT ALL</code> row diff, workflow checks and blast radius.
            </div>
          </div>
        ) : (
          <div className="panel" data-testid="pr-detail" data-tour="pr-detail" data-pr={selectedPr.number} data-status={selectedPr.status}>
            <div className="panel-header">
              <div>
                <div className="flex-row">
                  <GitPullRequest size={16} />
                  <span style={{ fontSize: 15 }}>
                    #{selectedPr.number} {selectedPr.title}
                  </span>
                  <StatusPill status={selectedPr.status} />
                  {selectedPr.targets.length > 1 && (
                    <span className="pill pill-purple">
                      Multi-table ({selectedPr.targets.length})
                    </span>
                  )}
                </div>
                <div className="text-muted text-sm mono" style={{ marginTop: 4, fontWeight: 400 }}>
                  branch: {selectedPr.branch_name} → main · catalog: {selectedPr.catalog_id} ·
                  author: {selectedPr.author}
                  {!terminal && selectedPr.expires_at ? (
                    <span title={formatTimestamp(selectedPr.expires_at)}>
                      {' '}
                      · expires {formatRelative(selectedPr.expires_at)}
                    </span>
                  ) : null}
                  {selectedPr.status === 'MERGED' && selectedPr.merged_at
                    ? ` · merged ${formatRelative(selectedPr.merged_at)}`
                    : ''}
                </div>
                <div className="text-sm" style={{ marginTop: 4, fontWeight: 400 }} data-testid="pr-approvals" data-tour="pr-approvals">
                  {approvals.length === 0 ? (
                    <span className="text-muted">No approvals yet</span>
                  ) : (
                    approvals.map((a, i) => (
                      <span key={`${a.approver}-${i}`} className="text-muted">
                        {i > 0 ? ' · ' : ''}
                        <CheckCircle2 size={11} style={{ verticalAlign: 'middle', color: 'var(--accent-green)' }} />{' '}
                        approved by <strong style={{ color: 'var(--text-primary)' }}>{a.approver}</strong>
                        {a.agent ? <span className="pill pill-muted" style={{ marginLeft: 4 }}>agent</span> : null}
                        {a.approved_at ? (
                          <span title={formatTimestamp(a.approved_at)}> · {formatRelative(a.approved_at)}</span>
                        ) : null}
                      </span>
                    ))
                  )}
                </div>
                {approvals.filter((a) => a.assessment).map((a, i) => (
                  <details key={`assess-${a.approver}-${i}`} className="text-sm" style={{ marginTop: 6 }} data-testid="pr-assessment" open>
                    <summary>
                      {a.approver}'s assessment: <strong>{a.assessment!.risk}</strong> risk. {a.assessment!.summary}
                    </summary>
                    <ul style={{ margin: '4px 0 0 18px' }}>
                      {a.assessment!.factors.map((f, j) => (
                        <li key={j}>
                          <strong>{f.name}:</strong> {f.finding}
                          {f.evidence ? <span className="text-muted"> (evidence: {f.evidence})</span> : null}
                        </li>
                      ))}
                    </ul>
                    {a.assessment!.relied_on?.length ? (
                      <div className="text-muted" style={{ marginTop: 2 }}>Relied on: {a.assessment!.relied_on.join(', ')}</div>
                    ) : null}
                  </details>
                ))}
                {selectedPr.input_pins?.length ? (
                  <div className="text-sm" style={{ marginTop: 6 }} data-testid="pr-input-pins">
                    {selectedPr.input_pins.map((p) => (
                      <div key={p.alias}>
                        Input <code>{p.alias}</code> ({p.table}) pinned to {p.pinned_snapshot_id}: <strong>{p.state.replace('_', ' ')}</strong>.{' '}
                        <span className="text-muted">{p.next_step}</span>
                      </div>
                    ))}
                  </div>
                ) : null}
                {selectedPr.fixes_notices?.length ? (
                  <div className="text-sm text-muted" style={{ marginTop: 4 }}>
                    Answers {selectedPr.fixes_notices.length === 1 ? 'notice' : 'notices'} {selectedPr.fixes_notices.join(', ')}; merging resolves {selectedPr.fixes_notices.length === 1 ? 'it' : 'them'}.
                  </div>
                ) : null}
              </div>

              {!terminal && (
                <div className="flex-row">
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={actionBusy}
                    onClick={() => void runPrAction(() => api.recheckPr(selectedPr.id), 'Checks re-run')}
                  >
                    <RefreshCw size={12} /> Recheck
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    data-testid="pr-approve-btn"
                    data-tour="pr-approve"
                    disabled={actionBusy}
                    onClick={() => void runPrAction(() => api.approvePr(selectedPr.id), 'PR approved')}
                  >
                    <CheckCircle2 size={12} /> Approve ({approvals.length})
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    data-testid="pr-merge-btn"
                    data-tour="pr-merge"
                    disabled={actionBusy}
                    onClick={() =>
                      void runPrAction(() => api.mergePr(selectedPr.id), 'Fast-forward merged to main')
                    }
                  >
                    <GitMerge size={12} /> Fast-forward merge
                  </button>
                  <button
                    type="button"
                    className="btn btn-danger btn-sm"
                    data-testid="pr-close-btn"
                    data-tour="pr-close"
                    disabled={actionBusy}
                    onClick={() =>
                      void runPrAction(() => api.closePr(selectedPr.id), 'Closed and dropped branch')
                    }
                  >
                    <XCircle size={12} /> Close &amp; drop branch
                  </button>
                </div>
              )}
            </div>

            <div className="panel-body stack-md">
              {detailLoading && <div className="text-muted text-sm">Refreshing PR details...</div>}

              {selectedPr.description && <div>{selectedPr.description}</div>}

              {!terminal &&
                !__ICEAGE_PLAY__ &&
                !selectedPr.author.startsWith('agent:') &&
                (selectedPr.blast_radius?.direct_dependents?.length ?? 0) > 0 && (
                  <CoordinatePanel key={selectedPr.id} prId={selectedPr.id} />
                )}

              {stale && (
                <div className="banner banner-warn" data-testid="pr-out-of-date" data-tour="pr-out-of-date">
                  <div>
                    <strong>
                      <AlertTriangle size={14} style={{ verticalAlign: 'middle' }} /> main has moved since this
                      branch was built
                    </strong>
                    <div className="text-sm" style={{ marginTop: 4 }}>
                      Rebuild the branch on top of the current main so the checks and row diff reflect what a
                      merge would actually do.
                    </div>
                  </div>
                  <button
                    type="button"
                    className="btn btn-sm"
                    data-testid="pr-update-branch-btn"
                    data-tour="pr-update-branch"
                    disabled={actionBusy}
                    onClick={() =>
                      void runPrAction(() => api.updatePrBranch(selectedPr.id), 'Branch updated from main')
                    }
                  >
                    <RefreshCw size={12} /> Update branch
                  </button>
                </div>
              )}

              {/* Blocking failures */}
              {verdict && blocking.length > 0 && (
                <div className="banner banner-error" data-testid="pr-blocking" data-tour="pr-checks">
                  <div>
                    <strong>
                      <ShieldAlert size={14} style={{ verticalAlign: 'middle' }} /> Blocking failures
                    </strong>
                    <ul style={{ margin: '6px 0 0 18px', padding: 0 }}>
                      {blocking.map((v, i) => (
                        <li key={i}>{v}</li>
                      ))}
                    </ul>
                  </div>
                </div>
              )}

              {/* Weakened checks need an independent approval */}
              {weakened.length > 0 && (
                <div className="banner banner-warn" data-testid="pr-weakened-checks" data-tour="pr-checks">
                  <div>
                    <strong>
                      <AlertTriangle size={14} style={{ verticalAlign: 'middle' }} /> Checks weakened — needs an
                      independent approval
                    </strong>
                    <ul style={{ margin: '6px 0 0 18px', padding: 0 }}>
                      {weakened.map((v, i) => (
                        <li key={i} className="mono text-sm">
                          {v}
                        </li>
                      ))}
                    </ul>
                  </div>
                </div>
              )}

              {/* Awaiting review: an approval resolves these */}
              {awaiting.length > 0 && (
                <div className="banner banner-info" data-testid="pr-awaiting-review" data-tour="pr-checks">
                  <div>
                    <strong>
                      <Info size={14} style={{ verticalAlign: 'middle' }} /> Awaiting review — an approval resolves
                      these
                    </strong>
                    <ul style={{ margin: '6px 0 0 18px', padding: 0 }}>
                      {awaiting.map((v, i) => (
                        <li key={i}>{v}</li>
                      ))}
                    </ul>
                  </div>
                </div>
              )}

              {verdict && blocking.length === 0 && (
                <div className="banner banner-ok" data-tour="pr-checks">
                  <div>
                    <strong>
                      <ShieldCheck size={14} style={{ verticalAlign: 'middle' }} /> Guardrails: no blocking
                      failures
                    </strong>
                    {(verdict.warnings?.length ?? 0) > 0 && (
                      <ul style={{ margin: '6px 0 0 18px', padding: 0 }}>
                        {verdict.warnings!.map((w, i) => (
                          <li key={i}>{w}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                </div>
              )}

              {/* How the row diff baseline was built */}
              {comparison?.note && (
                <div className="text-sm text-muted flex-row" style={{ gap: 6 }} data-testid="pr-comparison-note">
                  <Info size={13} style={{ flexShrink: 0 }} />
                  <span>
                    <strong>
                      {comparison.mode === 'control_rebuild'
                        ? 'Compared against a control rebuild'
                        : comparison.mode === 'new_table'
                          ? 'New table'
                          : 'Compared against main'}
                      :
                    </strong>{' '}
                    {comparison.note}
                    {comparison.control_snapshot_id ? (
                      <span className="mono"> (control snapshot {shortSha(comparison.control_snapshot_id, 14)})</span>
                    ) : null}
                  </span>
                </div>
              )}

              {/* Row Diff & Targets */}
              <div className="grid-4" data-tour="pr-row-diff">
                <div className="stat-card">
                  <div className="stat-label">
                    {comparison?.mode === 'control_rebuild' ? 'Base rows (control)' : 'Base rows (main)'}
                  </div>
                  <div className="stat-value mono">
                    {selectedPr.diff_summary?.row_diff?.base_rows ?? '—'}
                  </div>
                </div>
                <div className="stat-card">
                  <div className="stat-label">Branch rows (head)</div>
                  <div className="stat-value mono">
                    {selectedPr.diff_summary?.row_diff?.head_rows ?? '—'}
                  </div>
                </div>
                <div className="stat-card">
                  <div className="stat-label">EXCEPT ALL diff rows</div>
                  <div className="stat-value mono">
                    {selectedPr.diff_summary?.row_diff?.except_all_count ?? '—'}
                  </div>
                </div>
                <div className="stat-card">
                  <div className="stat-label">Bundle SHA-256</div>
                  <div className="stat-value mono" style={{ fontSize: 15 }}>
                    {shortSha(selectedPr.bundle_sha256, 14)}
                  </div>
                </div>
              </div>

              {/* Sample of the rows this PR produces */}
              <SampleRowsPanel
                added={selectedPr.diff_summary?.row_diff?.sample_added ?? []}
                removed={selectedPr.diff_summary?.row_diff?.sample_removed ?? []}
                branch={selectedPr.branch_name}
              />

              {/* Schema Shape Diff */}
              <div className="panel">
                <div className="panel-header">Schema diff</div>
                <div className="panel-body">
                  {!selectedPr.diff_summary?.schema_diff?.length ? (
                    <div className="text-muted text-sm">No schema shape changes detected.</div>
                  ) : (
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Column</th>
                          <th>Change</th>
                          <th>Before</th>
                          <th>After</th>
                          <th>Impact</th>
                        </tr>
                      </thead>
                      <tbody>
                        {selectedPr.diff_summary.schema_diff.map((d, i) => (
                          <tr key={i}>
                            <td className="mono" style={{ fontWeight: 600 }}>
                              {d.column}
                            </td>
                            <td className="mono">{d.change}</td>
                            <td className="mono text-muted">{d.before_type ?? '—'}</td>
                            <td className="mono">{d.after_type ?? '—'}</td>
                            <td>
                              {d.breaking ? (
                                <span className="pill pill-red">
                                  <AlertTriangle size={11} /> Breaking
                                </span>
                              ) : (
                                <span className="pill pill-green">Additive / Safe</span>
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  )}
                </div>
              </div>

              {/* Code Diff */}
              <div className="panel">
                <div className="panel-header">Code diff (Puffin / Git)</div>
                <div className="panel-body">
                  <CodeDiffView
                    diffText={selectedPr.diff_summary?.code_diff}
                    emptyText="No textual code diff available for this PR."
                  />
                </div>
              </div>

              {/* CI/CD Workflow Check Runs & Blast Radius */}
              <div className="grid-2">
                <div className="panel">
                  <div className="panel-header">Workflow check runs</div>
                  <div className="panel-body">
                    {!selectedPr.workflow_runs?.length ? (
                      <div className="text-muted text-sm">No workflow check runs attached yet.</div>
                    ) : (
                      <div className="stack-sm">
                        {selectedPr.workflow_runs.map((run) => (
                          <div
                            key={run.id}
                            style={{
                              border: '1px solid var(--border-muted)',
                              borderRadius: 6,
                              padding: 8,
                            }}
                          >
                            <div className="flex-between">
                              <span style={{ fontWeight: 600 }}>
                                {run.workflow_name || run.workflow_id}
                              </span>
                              <span
                                className={`pill ${
                                  run.status === 'PASSED'
                                    ? 'pill-green'
                                    : run.status === 'FAILED'
                                      ? 'pill-red'
                                      : 'pill-blue'
                                }`}
                              >
                                {run.status}
                              </span>
                            </div>
                            <div className="text-muted text-sm">
                              Trigger: {run.trigger_type} · Started:{' '}
                              {formatTimestamp(run.started_at)}
                            </div>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                </div>

                <div className="panel">
                  <div className="panel-header">Downstream blast radius</div>
                  <div className="panel-body">
                    {!selectedPr.blast_radius ? (
                      <div className="text-muted text-sm">No downstream dependents affected.</div>
                    ) : (
                      <div className="stack-sm text-sm">
                        <div>
                          <strong>Direct dependents:</strong>{' '}
                          <span className="mono">
                            {selectedPr.blast_radius.direct_dependents.join(', ') || 'None'}
                          </span>
                        </div>
                        <div>
                          <strong>Affected schemas:</strong>{' '}
                          <span className="mono">
                            {selectedPr.blast_radius.affected_schemas.join(', ') || 'None'}
                          </span>
                        </div>
                        <div>
                          <strong>Held tables impacted:</strong>{' '}
                          <span className="mono">
                            {selectedPr.blast_radius.held_tables.join(', ') || 'None'}
                          </span>
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              </div>
            </div>
          </div>
        )}
      </section>

      {/* New PR Modal */}
      {showNewPr && (
        <div className="modal-backdrop" onClick={() => setShowNewPr(false)}>
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Open data pull request</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowNewPr(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleCreatePr(e)}>
              <div className="modal-body form-grid">
                {prError && <div className="banner banner-error">{prError}</div>}
                <div>
                  <label className="form-label">PR Title</label>
                  <input
                    className="input"
                    placeholder="e.g. Add z_score anomaly column (v2.0.0)"
                    value={prTitle}
                    onChange={(e) => setPrTitle(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Target Table(s) (comma-separated for multi-table PR)</label>
                  <input
                    className="input mono"
                    placeholder="story.anomalies or mart.clean_orders, mart.daily_revenue"
                    value={prTargets}
                    onChange={(e) => setPrTargets(e.target.value)}
                  />
                </div>
                <div className="grid-3">
                  <div>
                    <label className="form-label">Kind</label>
                    <select
                      className="select"
                      value={prKind}
                      onChange={(e) => setPrKind(e.target.value as CodeKind)}
                    >
                      <option value="sql">sql</option>
                      <option value="exec">exec</option>
                      <option value="wasm">wasm</option>
                    </select>
                  </div>
                  {prKind === 'exec' && (
                    <div>
                      <label className="form-label">Runtime</label>
                      <select
                        className="select"
                        value={prRuntime}
                        onChange={(e) => setPrRuntime(e.target.value as ExecRuntime)}
                      >
                        <option value="python">python</option>
                        <option value="node">node</option>
                        <option value="bash">bash</option>
                      </select>
                    </div>
                  )}
                  <div>
                    <label className="form-label">Entrypoint</label>
                    <input
                      className="input mono"
                      value={prEntrypoint}
                      onChange={(e) => setPrEntrypoint(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Branch Name (optional)</label>
                    <input
                      className="input mono"
                      placeholder="auto pr_..."
                      value={prBranch}
                      onChange={(e) => setPrBranch(e.target.value)}
                    />
                  </div>
                </div>
                <div>
                  <label className="form-label">Transform Code</label>
                  <textarea
                    className="textarea"
                    rows={6}
                    value={prCode}
                    onChange={(e) => setPrCode(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Description</label>
                  <input
                    className="input"
                    value={prDesc}
                    onChange={(e) => setPrDesc(e.target.value)}
                  />
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowNewPr(false)}
                  disabled={prSubmitting}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={prSubmitting}>
                  {prSubmitting ? 'Creating PR...' : 'Open pull request'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
