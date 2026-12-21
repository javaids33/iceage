import React, { useEffect, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  GitMerge,
  GitPullRequest,
  Plus,
  RefreshCw,
  ShieldCheck,
  X,
  XCircle,
} from 'lucide-react';
import { api } from '../api/client';
import type { CodeKind, ExecRuntime, PullRequest, TreeNamespace } from '../api/types';
import { CodeDiffView } from '../components/CodeDiffView';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface PullRequestsTabProps {
  catalogId: string;
  prs: PullRequest[];
  namespaces: TreeNamespace[];
  onRefreshPrs: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
  /** Deep-link from Mission Control / Branch Topology. */
  focusPrId?: string | null;
}

export const PullRequestsTab: React.FC<PullRequestsTabProps> = ({
  catalogId,
  prs,
  namespaces,
  onRefreshPrs,
  notify,
  focusPrId,
}) => {
  const [filterStatus, setFilterStatus] = useState<'ALL' | 'OPEN' | 'MERGED' | 'CLOSED'>('ALL');
  const [selectedPrId, setSelectedPrId] = useState<string | null>(focusPrId ?? null);

  useEffect(() => {
    if (focusPrId) {
      setFilterStatus('ALL');
      setSelectedPrId(focusPrId);
    }
  }, [focusPrId]);
  const [selectedPr, setSelectedPr] = useState<PullRequest | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [actionBusy, setActionBusy] = useState(false);

  // Create PR / A-B modal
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
    if (filterStatus === 'OPEN')
      return ['OPEN', 'CHECKS_RUNNING', 'READY', 'BLOCKED'].includes(p.status);
    if (filterStatus === 'MERGED') return p.status === 'MERGED';
    return p.status === 'CLOSED' || p.status === 'REJECTED';
  });

  useEffect(() => {
    if (!selectedPrId && filteredPrs.length > 0) {
      setSelectedPrId(filteredPrs[0].id);
    }
  }, [filteredPrs, selectedPrId]);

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

  async function runPrAction(
    fn: () => Promise<PullRequest>,
    successTitle: string
  ) {
    if (!selectedPr) return;
    setActionBusy(true);
    try {
      const updated = await fn();
      setSelectedPr(updated);
      notify('ok', successTitle, `PR #${updated.number} (${updated.status})`);
      await onRefreshPrs();
    } catch (err) {
      notify('error', 'PR action failed', errorMessage(err));
    } finally {
      setActionBusy(false);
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
      setSelectedPrId(created.id);
    } catch (err) {
      setPrError(errorMessage(err));
    } finally {
      setPrSubmitting(false);
    }
  }

  function prStatusPill(status: PullRequest['status']) {
    switch (status) {
      case 'READY':
      case 'MERGED':
        return <span className="pill pill-green">{status}</span>;
      case 'BLOCKED':
      case 'REJECTED':
        return <span className="pill pill-red">{status}</span>;
      case 'CHECKS_RUNNING':
      case 'OPEN':
        return <span className="pill pill-blue">{status}</span>;
      default:
        return <span className="pill pill-muted">{status}</span>;
    }
  }

  const allFqns = namespaces.flatMap((ns) => ns.assets.map((a) => a.fqn));

  return (
    <div className="split-explorer">
      {/* PR List */}
      <aside className="panel" data-testid="pr-list">
        <div className="panel-header">
          <span>Data PRs & A/B</span>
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
                {st}
              </button>
            ))}
          </div>

          {filteredPrs.length === 0 ? (
            <div className="text-muted text-sm" style={{ padding: 12 }}>
              No Pull Requests match filter.
            </div>
          ) : (
            filteredPrs.map((pr) => (
              <button
                key={pr.id}
                type="button"
                data-testid={`pr-item-${pr.number}`}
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
                  {prStatusPill(pr.status)}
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
              Select a Data Pull Request to inspect code diff, schema shape diff,{' '}
              <code>EXCEPT ALL</code> row diff, workflow checks, and blast radius.
            </div>
          </div>
        ) : (
          <div className="panel" data-testid="pr-detail">
            <div className="panel-header">
              <div>
                <div className="flex-row">
                  <GitPullRequest size={16} />
                  <span style={{ fontSize: 15 }}>
                    #{selectedPr.number} {selectedPr.title}
                  </span>
                  {prStatusPill(selectedPr.status)}
                  {selectedPr.targets.length > 1 && (
                    <span className="pill pill-purple">
                      Multi-table ({selectedPr.targets.length})
                    </span>
                  )}
                </div>
                <div className="text-muted text-sm mono" style={{ marginTop: 4, fontWeight: 400 }}>
                  branch: {selectedPr.branch_name} → main · catalog: {selectedPr.catalog_id} ·
                  author: {selectedPr.author}
                  {selectedPr.expires_at
                    ? ` · expires: ${formatTimestamp(selectedPr.expires_at)}`
                    : ''}
                </div>
              </div>

              <div className="flex-row">
                <button
                  type="button"
                  className="btn btn-sm"
                  disabled={actionBusy}
                  onClick={() =>
                    void runPrAction(() => api.recheckPr(selectedPr.id), 'Checks Re-Evaluated')
                  }
                >
                  <RefreshCw size={12} /> Recheck
                </button>
                {!['MERGED', 'CLOSED', 'REJECTED'].includes(selectedPr.status) && (
                  <>
                    <button
                      type="button"
                      className="btn btn-sm"
                      data-testid="pr-approve-btn"
                      disabled={actionBusy}
                      onClick={() =>
                        void runPrAction(() => api.approvePr(selectedPr.id), 'PR Approved')
                      }
                    >
                      <CheckCircle2 size={12} /> Approve ({selectedPr.approvals.length})
                    </button>
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      data-testid="pr-merge-btn"
                      disabled={actionBusy}
                      onClick={() =>
                        void runPrAction(
                          () => api.mergePr(selectedPr.id),
                          'Fast-Forward Merged to main'
                        )
                      }
                    >
                      <GitMerge size={12} /> Fast-Forward Merge
                    </button>
                    <button
                      type="button"
                      className="btn btn-danger btn-sm"
                      data-testid="pr-close-btn"
                      disabled={actionBusy}
                      onClick={() =>
                        void runPrAction(
                          () => api.closePr(selectedPr.id),
                          'Closed & Dropped Ephemeral Branch'
                        )
                      }
                    >
                      <XCircle size={12} /> Close & Drop Branch
                    </button>
                  </>
                )}
              </div>
            </div>

            <div className="panel-body stack-md">
              {detailLoading && <div className="text-muted text-sm">Refreshing PR details...</div>}

              {selectedPr.description && <div>{selectedPr.description}</div>}

              {/* Guardrail Verdict */}
              {selectedPr.diff_summary?.guardrail_verdict && (
                <div
                  className={`banner ${
                    selectedPr.diff_summary.guardrail_verdict.passed ? 'banner-ok' : 'banner-error'
                  }`}
                >
                  <div>
                    <strong>
                      <ShieldCheck size={14} style={{ verticalAlign: 'middle' }} /> Guardrails:{' '}
                      {selectedPr.diff_summary.guardrail_verdict.passed ? 'PASSED' : 'BLOCKED'}
                    </strong>
                    {selectedPr.diff_summary.guardrail_verdict.violations.length > 0 && (
                      <ul style={{ margin: '6px 0 0 18px', padding: 0 }}>
                        {selectedPr.diff_summary.guardrail_verdict.violations.map((v, i) => (
                          <li key={i}>{v}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                </div>
              )}

              {/* Row Diff & Targets */}
              <div className="grid-4">
                <div className="stat-card">
                  <div className="stat-label">Base Rows (main)</div>
                  <div className="stat-value mono">
                    {selectedPr.diff_summary?.row_diff?.base_rows ?? '—'}
                  </div>
                </div>
                <div className="stat-card">
                  <div className="stat-label">Branch Rows (head)</div>
                  <div className="stat-value mono">
                    {selectedPr.diff_summary?.row_diff?.head_rows ?? '—'}
                  </div>
                </div>
                <div className="stat-card">
                  <div className="stat-label">EXCEPT ALL Diff Rows</div>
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

              {/* Schema Shape Diff */}
              <div className="panel">
                <div className="panel-header">Schema Shape Diff</div>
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
                <div className="panel-header">Code Diff (Puffin / Git)</div>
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
                  <div className="panel-header">CI/CD Workflow Check Runs</div>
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
                  <div className="panel-header">Downstream Blast Radius</div>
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
              <span>Open Data Pull Request / A-B Branch</span>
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
                  {prSubmitting ? 'Creating PR...' : 'Create Data PR'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
