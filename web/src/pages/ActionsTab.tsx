import React, { useEffect, useState } from 'react';
import { ChevronDown, ChevronRight, Clock, Play, Plus, RefreshCw, X } from 'lucide-react';
import { api } from '../api/client';
import type { WorkflowDef, WorkflowRun } from '../api/types';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface ActionsTabProps {
  catalogId: string;
  workflows: WorkflowDef[];
  runs: WorkflowRun[];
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
  onRefresh,
  notify,
}) => {
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const [selectedRun, setSelectedRun] = useState<WorkflowRun | null>(null);
  const [expandedSteps, setExpandedSteps] = useState<Record<string, boolean>>({});
  const [triggerBusyId, setTriggerBusyId] = useState<string | null>(null);
  const [showYamlId, setShowYamlId] = useState<string | null>(null);

  const [showCreate, setShowCreate] = useState(false);
  const [newName, setNewName] = useState('');
  const [newYaml, setNewYaml] = useState(DEFAULT_WORKFLOW_YAML);
  const [creating, setCreating] = useState(false);
  const [createErr, setCreateErr] = useState<string | null>(null);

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
