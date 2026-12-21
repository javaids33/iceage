import React, { useEffect, useState } from 'react';
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  GitBranch,
  GitMerge,
  Play,
  Plus,
  RefreshCw,
  Rocket,
  Trash2,
  X,
} from 'lucide-react';
import { api } from '../api/client';
import type {
  CodeKind,
  ExecRuntime,
  PullRequest,
  TreeNamespace,
  TrustedKey,
  WorkflowDef,
  WorkflowRun,
} from '../api/types';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface ActionsTabProps {
  catalogId: string;
  workflows: WorkflowDef[];
  runs: WorkflowRun[];
  prs: PullRequest[];
  namespaces: TreeNamespace[];
  keys: TrustedKey[];
  onOpenPrs: () => void;
  onRefresh: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

const DEFAULT_WORKFLOW_YAML = `name: Custom Table Validation CI
on:
  pull_request: {}
  schedule: ["*/30 * * * *"]
  manual: {}
jobs:
  validate:
    steps:
      - name: Verify Bundle Signature
        uses: iceage/verify-signature@v1
      - name: Run Quality Gates
        uses: iceage/quality-gates@v1
      - name: Evaluate Guardrails
        uses: iceage/evaluate-guardrails@v1`;

export const ActionsTab: React.FC<ActionsTabProps> = ({
  catalogId,
  workflows,
  runs,
  prs,
  namespaces,
  keys,
  onOpenPrs,
  onRefresh,
  notify,
}) => {
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [selectedRun, setSelectedRun] = useState<WorkflowRun | null>(null);
  const [expandedSteps, setExpandedSteps] = useState<Record<string, boolean>>({});
  const [triggerBusyId, setTriggerBusyId] = useState<string | null>(null);
  const [showYamlId, setShowYamlId] = useState<string | null>(null);
  const [prBusyId, setPrBusyId] = useState<string | null>(null);

  const [showCreate, setShowCreate] = useState(false);
  const [newName, setNewName] = useState('');
  const [newYaml, setNewYaml] = useState(DEFAULT_WORKFLOW_YAML);
  const [creating, setCreating] = useState(false);
  const [createErr, setCreateErr] = useState<string | null>(null);

  // Data-engineer Planned Release / A-B Candidate Push modal state
  const allTables = namespaces.flatMap((n) => n.assets.map((a) => a.fqn));
  const [showPush, setShowPush] = useState(false);
  const [pushTarget, setPushTarget] = useState(allTables[0] ?? 'story.anomalies');
  const [pushVersion, setPushVersion] = useState('2.1.0-ab');
  const [pushBranch, setPushBranch] = useState('ab_candidate_a');
  const [pushTitle, setPushTitle] = useState('Planned release: A/B candidate');
  const [pushSchedule, setPushSchedule] = useState('cron(0 6 * * ? *)');
  const [pushKind, setPushKind] = useState<CodeKind>('sql');
  const [pushRuntime, setPushRuntime] = useState<ExecRuntime>('python');
  const [pushKeyId, setPushKeyId] = useState(keys.find((k) => k.status === 'ACTIVE')?.key_id ?? '');
  const [pushCode, setPushCode] = useState(
    'SELECT * FROM {{source}} WHERE value IS NOT NULL'
  );
  const [pushing, setPushing] = useState(false);
  const [pushErr, setPushErr] = useState<string | null>(null);

  useEffect(() => {
    if (allTables.length > 0 && !allTables.includes(pushTarget)) {
      setPushTarget(allTables.includes('story.anomalies') ? 'story.anomalies' : allTables[0]);
    }
  }, [allTables, pushTarget]);

  useEffect(() => {
    if (!pushKeyId && keys.length > 0) {
      setPushKeyId(keys.find((k) => k.status === 'ACTIVE')?.key_id ?? keys[0].key_id);
    }
  }, [keys, pushKeyId]);

  const activeReleases = prs.filter((p) =>
    ['OPEN', 'CHECKS_RUNNING', 'READY', 'BLOCKED'].includes(p.status)
  );
  const recentMerged = prs.filter((p) => p.status === 'MERGED').slice(0, 4);

  async function handlePushRelease(e: React.FormEvent) {
    e.preventDefault();
    if (!pushTarget.trim() || !pushVersion.trim() || !pushCode.trim()) {
      setPushErr('Target table, release version, and transform code are required.');
      return;
    }
    setPushing(true);
    setPushErr(null);
    try {
      const entry =
        pushKind === 'sql'
          ? 'transform.sql'
          : pushKind === 'wasm'
            ? 'transform.wasm'
            : pushRuntime === 'python'
              ? 'transform.py'
              : pushRuntime === 'node'
                ? 'transform.mjs'
                : 'transform.sh';
      const res = await api.checkinTable(catalogId, pushTarget.trim(), {
        version: pushVersion.trim(),
        kind: pushKind,
        runtime: pushKind === 'exec' ? pushRuntime : undefined,
        entrypoint: entry,
        code: pushCode,
        schedule: pushSchedule.trim() || undefined,
        signing_key_id: pushKeyId || undefined,
        branch_name: pushBranch.trim() || undefined,
        open_pr: true,
        pr_title: pushTitle.trim() || `Planned release ${pushVersion.trim()}`,
        pr_description: `Pushed from CI/CD Release Pipeline (${pushSchedule.trim() || 'manual'}). Ready for A/B validation before promoting to main.`,
      });
      notify(
        'ok',
        `Pushed Planned Release ${pushVersion.trim()}`,
        `Branch ${res.branch_name}${res.pr_number ? ` · PR #${res.pr_number}` : ''}`
      );
      setShowPush(false);
      await onRefresh();
    } catch (err) {
      setPushErr(errorMessage(err));
    } finally {
      setPushing(false);
    }
  }

  async function handlePipelinePrAction(
    pr: PullRequest,
    action: 'recheck' | 'approve' | 'merge' | 'drop'
  ) {
    setPrBusyId(pr.id);
    try {
      if (action === 'recheck') {
        await api.recheckPr(pr.id);
        notify('info', `Re-ran CI checks for PR #${pr.number}`);
      } else if (action === 'approve') {
        await api.approvePr(pr.id);
        notify('ok', `Approved PR #${pr.number}`, 'Ready to fast-forward main');
      } else if (action === 'merge') {
        await api.mergePr(pr.id);
        notify('ok', `Promoted PR #${pr.number} -> main`, `${pr.branch_name} fast-forwarded`);
      } else {
        await api.closePr(pr.id, 'Dropped A/B candidate from CI/CD pipeline', true);
        notify('warn', `Dropped candidate PR #${pr.number}`, `${pr.branch_name} removed`);
      }
      await onRefresh();
    } catch (err) {
      notify('error', `Pipeline action failed (${action})`, errorMessage(err));
    } finally {
      setPrBusyId(null);
    }
  }

  useEffect(() => {
    if (!selectedRunId && runs.length > 0) {
      setSelectedRunId(runs[0].id);
    }
  }, [runs, selectedRunId]);

  useEffect(() => {
    if (!selectedRunId) {
      setSelectedRun(null);
      return;
    }
    let cancelled = false;
    api
      .getWorkflowRun(selectedRunId)
      .then((run) => {
        if (!cancelled) setSelectedRun(run);
      })
      .catch(() => {
        const local = runs.find((r) => r.id === selectedRunId) ?? null;
        if (!cancelled) setSelectedRun(local);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedRunId, runs]);

  async function handleTrigger(wf: WorkflowDef) {
    setTriggerBusyId(wf.id);
    try {
      const run = await api.triggerWorkflow(wf.id, { catalog_id: catalogId });
      notify('ok', `Triggered ${wf.name}`, `Run ${shortSha(run.id, 10)} (${run.status})`);
      await onRefresh();
      setSelectedRunId(run.id);
    } catch (err) {
      notify('error', 'Workflow trigger failed', errorMessage(err));
    } finally {
      setTriggerBusyId(null);
    }
  }

  async function handleCreateWorkflow(e: React.FormEvent) {
    e.preventDefault();
    if (!newName.trim() || !newYaml.trim()) {
      setCreateErr('Workflow name and YAML definition are required.');
      return;
    }
    setCreating(true);
    setCreateErr(null);
    try {
      await api.createWorkflow({
        name: newName.trim(),
        definition_yaml: newYaml,
        enabled: true,
      });
      setShowCreate(false);
      setNewName('');
      notify('ok', 'Workflow Saved', newName.trim());
      await onRefresh();
    } catch (err) {
      setCreateErr(errorMessage(err));
    } finally {
      setCreating(false);
    }
  }

  function statusPill(status: WorkflowRun['status']) {
    if (status === 'PASSED') return <span className="pill pill-green">PASSED</span>;
    if (status === 'FAILED') return <span className="pill pill-red">FAILED</span>;
    if (status === 'RUNNING') return <span className="pill pill-blue">RUNNING</span>;
    if (status === 'QUEUED') return <span className="pill pill-yellow">QUEUED</span>;
    return <span className="pill pill-muted">{status}</span>;
  }

  return (
    <div className="stack-md">
      {/* Planned Releases & Live A/B CI/CD Pipeline */}
      <div className="panel" data-testid="release-pipeline-panel">
        <div className="panel-header">
          <span className="flex-row">
            <Rocket size={14} />
            <strong>Planned Releases &amp; A/B Testing Pipeline ({activeReleases.length} active)</strong>
          </span>
          <div className="flex-row">
            <button type="button" className="btn btn-sm" onClick={onOpenPrs}>
              <GitBranch size={12} /> Open PRs ({prs.length})
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              data-testid="push-planned-release-btn"
              onClick={() => setShowPush(true)}
            >
              <Rocket size={12} /> Push Planned Release / A-B Candidate
            </button>
          </div>
        </div>
        <div className="panel-body stack-md">
          {/* Visual 6-Stage CI/CD Release Flow */}
          <div
            style={{
              display: 'grid',
              gridTemplateColumns: 'repeat(6, minmax(0, 1fr))',
              gap: 8,
            }}
          >
            {[
              ['1. Engineer Push', 'Commit code + cron to IceAge'],
              ['2. Sign & Verify', 'Ed25519 + Puffin .stats'],
              ['3. Branch Build', 'Isolated Iceberg WAP branch'],
              ['4. Gates & Hooks', 'Quality + Schema guardrails'],
              ['5. A/B Compare', 'EXCEPT ALL diff vs main'],
              ['6. Promote / Revert', 'Fast-forward or 1-commit undo'],
            ].map(([stage, desc]) => (
              <div
                key={stage}
                style={{
                  border: '1px solid var(--border-default)',
                  borderRadius: 6,
                  padding: '8px 10px',
                  background: 'var(--bg-subtle)',
                }}
              >
                <div style={{ fontWeight: 700, fontSize: 12, color: 'var(--accent-blue)' }}>
                  {stage}
                </div>
                <div className="text-muted text-sm" style={{ marginTop: 2 }}>
                  {desc}
                </div>
              </div>
            ))}
          </div>

          {/* Active A/B Candidates & Planned Releases Table */}
          {activeReleases.length === 0 ? (
            <div className="empty-state">
              No active planned releases or A/B candidate branches right now. Click{' '}
              <strong>Push Planned Release / A-B Candidate</strong> to commit a change onto an
              Iceberg branch, run guardrails, compare against <code>main</code>, and promote when
              ready.
            </div>
          ) : (
            <div style={{ overflowX: 'auto' }}>
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Release / PR</th>
                    <th>Target Table(s)</th>
                    <th>Iceberg Branch</th>
                    <th>A/B Row Diff</th>
                    <th>Schema</th>
                    <th>Guardrails</th>
                    <th>Status</th>
                    <th>Pipeline Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {activeReleases.map((pr) => {
                    const rowDiff = pr.diff_summary?.row_diff;
                    const schemaDiff = pr.diff_summary?.schema_diff ?? [];
                    const verdict = pr.diff_summary?.guardrail_verdict;
                    const busy = prBusyId === pr.id;
                    return (
                      <tr key={pr.id}>
                        <td>
                          <div style={{ fontWeight: 600 }}>
                            #{pr.number} {pr.title}
                          </div>
                          <div className="text-muted text-sm">
                            {pr.author || 'data-eng'} · {formatTimestamp(pr.created_at)}
                          </div>
                        </td>
                        <td className="mono text-sm">
                          {(pr.targets ?? []).join(', ') || '—'}
                        </td>
                        <td className="mono text-sm">
                          <span className="pill pill-blue">{pr.branch_name}</span>
                        </td>
                        <td className="mono text-sm">
                          {rowDiff ? (
                            <span
                              className={`pill ${
                                rowDiff.except_all_count === 0 ? 'pill-green' : 'pill-yellow'
                              }`}
                            >
                              {rowDiff.except_all_count} diff ({rowDiff.base_rows} →{' '}
                              {rowDiff.head_rows})
                            </span>
                          ) : (
                            <span className="text-muted">pending</span>
                          )}
                        </td>
                        <td className="mono text-sm">
                          {schemaDiff.length === 0 ? (
                            <span className="pill pill-green">unchanged</span>
                          ) : (
                            <span className="pill pill-yellow">
                              {schemaDiff.length} col change(s)
                            </span>
                          )}
                        </td>
                        <td>
                          {verdict ? (
                            <span className={`pill ${verdict.passed ? 'pill-green' : 'pill-red'}`}>
                              {verdict.passed
                                ? 'PASS'
                                : `${verdict.violations.length} violation(s)`}
                            </span>
                          ) : (
                            <span className="pill pill-muted">UNCHECKED</span>
                          )}
                        </td>
                        <td>
                          <span
                            className={`pill ${
                              pr.status === 'READY'
                                ? 'pill-green'
                                : pr.status === 'BLOCKED'
                                  ? 'pill-red'
                                  : 'pill-blue'
                            }`}
                          >
                            {pr.status}
                          </span>
                        </td>
                        <td>
                          <div className="flex-row">
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              onClick={() => void handlePipelinePrAction(pr, 'recheck')}
                            >
                              <RefreshCw size={11} /> Check
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              onClick={() => void handlePipelinePrAction(pr, 'approve')}
                            >
                              <CheckCircle2 size={11} /> Approve
                            </button>
                            <button
                              type="button"
                              className="btn btn-primary btn-sm"
                              disabled={busy}
                              onClick={() => void handlePipelinePrAction(pr, 'merge')}
                            >
                              <GitMerge size={11} /> Promote
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              disabled={busy}
                              onClick={() => void handlePipelinePrAction(pr, 'drop')}
                            >
                              <Trash2 size={11} /> Drop
                            </button>
                          </div>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}

          {recentMerged.length > 0 && (
            <div className="text-muted text-sm flex-row" style={{ flexWrap: 'wrap', gap: 10 }}>
              <strong>Recently Promoted:</strong>
              {recentMerged.map((pr) => (
                <span key={pr.id} className="pill pill-green mono">
                  #{pr.number} {pr.branch_name} → main
                </span>
              ))}
            </div>
          )}
        </div>
      </div>

      {/* Declarative Workflows */}
      <div className="panel" data-testid="workflows-panel">
        <div className="panel-header">
          <span>Declarative Workflows ({workflows.length})</span>
          <div className="flex-row">
            <button type="button" className="btn btn-sm" onClick={() => void onRefresh()}>
              <RefreshCw size={12} /> Refresh
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => setShowCreate(true)}
            >
              <Plus size={12} /> New Workflow
            </button>
          </div>
        </div>
        <div className="panel-body">
          {workflows.length === 0 ? (
            <div className="empty-state">No workflows configured yet.</div>
          ) : (
            <div className="stack-sm">
              {workflows.map((wf) => {
                const sched = (wf.triggers as Record<string, unknown>)?.schedule;
                const isYamlOpen = showYamlId === wf.id;
                return (
                  <div
                    key={wf.id}
                    style={{
                      border: '1px solid var(--border-default)',
                      borderRadius: 6,
                      padding: 10,
                    }}
                  >
                    <div className="flex-between">
                      <div>
                        <div className="flex-row">
                          <strong>{wf.name}</strong>
                          <span className={`pill ${wf.enabled ? 'pill-green' : 'pill-muted'}`}>
                            {wf.enabled ? 'Enabled' : 'Disabled'}
                          </span>
                          {Boolean(sched) && (
                            <span className="pill pill-blue mono">
                              <Clock size={11} /> {JSON.stringify(sched)}
                            </span>
                          )}
                        </div>
                        {wf.source_path && (
                          <div className="text-muted text-sm mono">{wf.source_path}</div>
                        )}
                      </div>
                      <div className="flex-row">
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => setShowYamlId(isYamlOpen ? null : wf.id)}
                        >
                          {isYamlOpen ? 'Hide YAML' : 'View YAML'}
                        </button>
                        <button
                          type="button"
                          className="btn btn-primary btn-sm"
                          data-testid={`trigger-workflow-${wf.id}`}
                          disabled={triggerBusyId === wf.id}
                          onClick={() => void handleTrigger(wf)}
                        >
                          <Play size={12} />
                          {triggerBusyId === wf.id ? 'Running...' : 'Run Workflow'}
                        </button>
                      </div>
                    </div>
                    {isYamlOpen && (
                      <pre className="code-block" style={{ marginTop: 10 }}>
                        {wf.definition_yaml}
                      </pre>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Runs & Step Logs */}
      <div className="split-explorer">
        <div className="panel" data-testid="workflow-runs-list">
          <div className="panel-header">Workflow Runs ({runs.length})</div>
          <div className="panel-body stack-sm" style={{ padding: 10 }}>
            {runs.length === 0 ? (
              <div className="text-muted text-sm">No workflow runs recorded yet.</div>
            ) : (
              runs.map((r) => (
                <button
                  key={r.id}
                  type="button"
                  onClick={() => setSelectedRunId(r.id)}
                  style={{
                    textAlign: 'left',
                    padding: 10,
                    borderRadius: 6,
                    border:
                      selectedRunId === r.id
                        ? '1px solid var(--accent-blue)'
                        : '1px solid var(--border-muted)',
                    background:
                      selectedRunId === r.id ? 'var(--accent-blue-bg)' : 'var(--bg-subtle)',
                    color: 'var(--text-primary)',
                    cursor: 'pointer',
                  }}
                >
                  <div className="flex-between">
                    <span className="mono text-sm" style={{ fontWeight: 600 }}>
                      {r.workflow_name || shortSha(r.workflow_id, 12)}
                    </span>
                    {statusPill(r.status)}
                  </div>
                  <div className="text-muted text-sm" style={{ marginTop: 4 }}>
                    {r.trigger_type}
                    {r.trigger_ref ? ` · ${r.trigger_ref}` : ''}
                  </div>
                  <div className="text-muted text-sm">{formatTimestamp(r.started_at)}</div>
                </button>
              ))
            )}
          </div>
        </div>

        <div className="panel" data-testid="workflow-run-detail">
          <div className="panel-header">
            <span>
              Run Steps & Logs{' '}
              {selectedRun ? (
                <span className="mono text-muted">· {shortSha(selectedRun.id, 12)}</span>
              ) : null}
            </span>
            {selectedRun && statusPill(selectedRun.status)}
          </div>
          <div className="panel-body">
            {!selectedRun ? (
              <div className="empty-state">Select a workflow run to inspect step-by-step logs.</div>
            ) : !selectedRun.steps?.length ? (
              <div className="text-muted text-sm">
                Run recorded with status <strong>{selectedRun.status}</strong>. No individual step
                logs attached.
              </div>
            ) : (
              <div className="stack-sm">
                {selectedRun.steps.map((step) => {
                  const open = expandedSteps[step.id] ?? step.status === 'FAILED';
                  return (
                    <div
                      key={step.id}
                      style={{
                        border: '1px solid var(--border-default)',
                        borderRadius: 6,
                        overflow: 'hidden',
                      }}
                    >
                      <button
                        type="button"
                        onClick={() =>
                          setExpandedSteps((prev) => ({ ...prev, [step.id]: !open }))
                        }
                        style={{
                          width: '100%',
                          display: 'flex',
                          alignItems: 'center',
                          justifyContent: 'space-between',
                          padding: '8px 12px',
                          background: 'var(--bg-subtle)',
                          border: 'none',
                          color: 'var(--text-primary)',
                          cursor: 'pointer',
                          fontWeight: 600,
                          fontSize: 13,
                        }}
                      >
                        <span className="flex-row">
                          {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                          <span>
                            {step.step_index + 1}. {step.name}
                          </span>
                          <span className="mono text-muted text-sm">({step.action_type})</span>
                        </span>
                        <span className="flex-row">
                          {step.duration_ms !== null && step.duration_ms !== undefined && (
                            <span className="mono text-muted text-sm">{step.duration_ms} ms</span>
                          )}
                          {statusPill(step.status)}
                        </span>
                      </button>
                      {open && (
                        <div style={{ padding: 10, background: 'var(--bg-inset)' }}>
                          <pre className="code-block" style={{ border: 'none', padding: 0 }}>
                            {step.log_text || '(no stdout/stderr output)'}
                          </pre>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </div>

      {/* Push Planned Release / A-B Candidate Modal */}
      {showPush && (
        <div className="modal-backdrop" onClick={() => setShowPush(false)}>
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Push Planned Release / A-B Candidate to IceAge</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowPush(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handlePushRelease(e)}>
              <div className="modal-body form-grid">
                {pushErr && <div className="banner banner-error">{pushErr}</div>}
                <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
                  <div>
                    <label className="form-label">Target Table</label>
                    <input
                      className="input mono"
                      list="iceage-tables-datalist"
                      value={pushTarget}
                      onChange={(e) => setPushTarget(e.target.value)}
                    />
                    <datalist id="iceage-tables-datalist">
                      {allTables.map((t) => (
                        <option key={t} value={t} />
                      ))}
                    </datalist>
                  </div>
                  <div>
                    <label className="form-label">Iceberg Branch (A/B Candidate)</label>
                    <input
                      className="input mono"
                      value={pushBranch}
                      onChange={(e) => setPushBranch(e.target.value)}
                    />
                  </div>
                </div>
                <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr 1fr', gap: 10 }}>
                  <div>
                    <label className="form-label">Release Version</label>
                    <input
                      className="input mono"
                      value={pushVersion}
                      onChange={(e) => setPushVersion(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Code Kind</label>
                    <select
                      className="input"
                      value={pushKind}
                      onChange={(e) => setPushKind(e.target.value as CodeKind)}
                    >
                      <option value="sql">SQL (LakeSail)</option>
                      <option value="exec">Polyglot Exec</option>
                      <option value="wasm">WASI WASM</option>
                    </select>
                  </div>
                  <div>
                    <label className="form-label">Planned Schedule (Cron / EventBridge)</label>
                    <input
                      className="input mono"
                      value={pushSchedule}
                      onChange={(e) => setPushSchedule(e.target.value)}
                    />
                  </div>
                </div>
                {pushKind === 'exec' && (
                  <div>
                    <label className="form-label">Polyglot Runtime</label>
                    <select
                      className="input"
                      value={pushRuntime}
                      onChange={(e) => setPushRuntime(e.target.value as ExecRuntime)}
                    >
                      <option value="python">Python 3.12 (Arrow IPC)</option>
                      <option value="node">Node.js (JSONL)</option>
                      <option value="bash">Bash / awk (TSV)</option>
                    </select>
                  </div>
                )}
                <div>
                  <label className="form-label">Planned Release Title</label>
                  <input
                    className="input"
                    value={pushTitle}
                    onChange={(e) => setPushTitle(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Transform Code</label>
                  <textarea
                    className="textarea mono"
                    rows={7}
                    value={pushCode}
                    onChange={(e) => setPushCode(e.target.value)}
                  />
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowPush(false)}
                  disabled={pushing}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={pushing}>
                  <Rocket size={12} /> {pushing ? 'Pushing to Branch...' : 'Push Planned Release'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}

      {/* Create Workflow Modal */}
      {showCreate && (
        <div className="modal-backdrop" onClick={() => setShowCreate(false)}>
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Create Declarative Workflow</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowCreate(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleCreateWorkflow(e)}>
              <div className="modal-body form-grid">
                {createErr && <div className="banner banner-error">{createErr}</div>}
                <div>
                  <label className="form-label">Workflow Name</label>
                  <input
                    className="input"
                    placeholder="e.g. Nightly Mart Quality CI"
                    value={newName}
                    onChange={(e) => setNewName(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">YAML Definition</label>
                  <textarea
                    className="textarea"
                    rows={12}
                    value={newYaml}
                    onChange={(e) => setNewYaml(e.target.value)}
                  />
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowCreate(false)}
                  disabled={creating}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={creating}>
                  {creating ? 'Saving...' : 'Save Workflow'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
