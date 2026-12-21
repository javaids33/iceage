import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { Download, FileCode2, GitBranch, PlayCircle, RefreshCw, Upload } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { GitOpsBundle, GitOpsExportResult, GitOpsImportInput, GitOpsPlan, GitRepo } from '../api/types';
import { useConfirm } from '../components/ConfirmDialog';
import { EmptyState, ErrorState, LoadingState } from '../components/StateViews';
import { formatTimestamp, shortSha, plural } from '../utils/format';

interface GitOpsPanelProps {
  gitRepos: GitRepo[];
  onRefreshAll: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

function todayBranch(): string {
  const d = new Date();
  const pad = (n: number) => String(n).padStart(2, '0');
  return `iceage-gitops-${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}`;
}

function parseEnv(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split('\n')) {
    const t = line.trim();
    if (!t || t.startsWith('#')) continue;
    const i = t.indexOf('=');
    if (i <= 0) continue;
    out[t.slice(0, i).trim()] = t.slice(i + 1).trim();
  }
  return out;
}

const SUMMARY_LABELS: Array<[keyof GitOpsBundle['summary'], string]> = [
  ['catalogs', 'Catalogs'],
  ['storage_routes', 'Storage routes'],
  ['manifests', 'Table manifests'],
  ['release_channels', 'Release channels'],
  ['migrations', 'Migrations'],
  ['guardrails', 'Guardrails'],
  ['hooks', 'Hooks'],
  ['workflows', 'Workflows'],
  ['integrations', 'Integrations'],
  ['webhooks', 'Webhooks'],
  ['role_bindings', 'Role bindings'],
  ['trusted_keys', 'Trusted keys'],
  ['secret_placeholders', 'Secret placeholders'],
];

export const GitOpsPanel: React.FC<GitOpsPanelProps> = ({ gitRepos, onRefreshAll, notify }) => {
  const [bundle, setBundle] = useState<GitOpsBundle | null>(null);
  const [bundleLoading, setBundleLoading] = useState(false);
  const [bundleError, setBundleError] = useState<unknown>(null);
  const [selectedFile, setSelectedFile] = useState<string | null>(null);

  const defaultRepo = useMemo(
    () => gitRepos.find((r) => r.name === 'gitops-demo-repo')?.id ?? gitRepos[0]?.id ?? '',
    [gitRepos]
  );
  const [repoId, setRepoId] = useState('');
  const [branch, setBranch] = useState(todayBranch());
  const [subpath, setSubpath] = useState('');
  const [commitMsg, setCommitMsg] = useState('chore(iceage): export full deployment snapshot');
  const [push, setPush] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportResult, setExportResult] = useState<GitOpsExportResult | null>(null);

  const [importRef, setImportRef] = useState(todayBranch());
  const [envText, setEnvText] = useState('');
  const [planning, setPlanning] = useState(false);
  const [plan, setPlan] = useState<GitOpsPlan | null>(null);
  const [planSource, setPlanSource] = useState<string>('');
  const [planError, setPlanError] = useState<unknown>(null);
  const [importing, setImporting] = useState(false);
  const [showUnchanged, setShowUnchanged] = useState(false);
  const [confirmEl, confirm] = useConfirm();

  useEffect(() => {
    if (!repoId && defaultRepo) setRepoId(defaultRepo);
  }, [defaultRepo, repoId]);

  const loadBundle = useCallback(async () => {
    setBundleLoading(true);
    setBundleError(null);
    try {
      const b = await api.gitopsBundle();
      setBundle(b);
      setSelectedFile((cur) => (cur && b.files[cur] !== undefined ? cur : Object.keys(b.files)[0] ?? null));
    } catch (err) {
      setBundleError(err);
    } finally {
      setBundleLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadBundle();
  }, [loadBundle]);

  const importInput = (): GitOpsImportInput => ({
    repo_id: repoId,
    git_ref: importRef.trim() || 'main',
    subpath: subpath.trim() || undefined,
    env_overrides: parseEnv(envText),
  });

  async function handleExport() {
    if (!repoId) return;
    setExporting(true);
    try {
      const r = await api.gitopsExport({
        repo_id: repoId,
        branch: branch.trim() || undefined,
        subpath: subpath.trim() || undefined,
        commit_message: commitMsg.trim() || undefined,
        push,
      });
      setExportResult(r);
      setImportRef(r.branch);
      notify('ok', 'Deployment exported', `${r.files_written} files → ${r.branch} @ ${shortSha(r.commit_sha, 8)}`);
    } catch (err) {
      notify('error', 'Export failed', describeApiError(err));
    } finally {
      setExporting(false);
    }
  }

  async function runPlan(source: 'git' | 'live') {
    setPlanning(true);
    setPlanError(null);
    try {
      const input: GitOpsImportInput =
        source === 'live' && bundle
          ? { files: bundle.files, env_overrides: parseEnv(envText) }
          : importInput();
      const p = await api.gitopsPlan(input);
      setPlan(p);
      setPlanSource(source === 'live' ? 'live bundle (round-trip check)' : `${input.git_ref}${input.subpath ? `/${input.subpath}` : ''}`);
    } catch (err) {
      setPlan(null);
      setPlanError(err);
    } finally {
      setPlanning(false);
    }
  }

  async function handleImport() {
    if (!plan) return;
    const ok = await confirm({
      title: 'Apply GitOps import',
      message: (
        <>
          Apply <code className="inline-code">{importRef}</code> to this IceAge deployment?
          <div style={{ marginTop: 8 }}>
            <span className="pill pill-green">{plan.summary.create} create</span>{' '}
            <span className="pill pill-yellow">{plan.summary.update} update</span>{' '}
            <span className="pill pill-muted">{plan.summary.unchanged} unchanged</span>
          </div>
          {plan.missing_secrets.length > 0 && (
            <div style={{ marginTop: 8, color: 'var(--accent-yellow)' }}>
              {plan.missing_secrets.length} secret placeholder(s) have no override and will stay unresolved.
            </div>
          )}
          <div className="text-muted" style={{ marginTop: 8 }}>
            Requires Admin. Recorded in the audit log.
          </div>
        </>
      ),
      confirmLabel: 'Import',
      danger: true,
    });
    if (!ok) return;
    setImporting(true);
    try {
      const r = await api.gitopsImport({ ...importInput(), dry_run: false });
      setPlan(r.plan);
      notify(
        'ok',
        r.applied ? 'GitOps import applied' : 'GitOps import (not applied)',
        `${r.plan.summary.create} created · ${r.plan.summary.update} updated · ${r.plan.summary.unchanged} unchanged`
      );
      await onRefreshAll();
      await loadBundle();
    } catch (err) {
      notify('error', 'Import failed', describeApiError(err));
    } finally {
      setImporting(false);
    }
  }

  const visibleActions = plan ? plan.actions.filter((a) => showUnchanged || a.action !== 'unchanged') : [];

  return (
    <div className="stack-md" data-testid="gitops-panel">
      {confirmEl}
      <div className="banner banner-info">
        <span>
          GitOps stores the whole deployment — catalogs, storage routes, guardrails, hooks, workflows, release channels,
          role bindings, trusted keys and every table’s signed manifest — as plain files on a git branch. Secrets are
          replaced by placeholders. Export to a branch, review it like code, then plan and import it into another site.
        </span>
      </div>

      {/* Bundle summary */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <FileCode2 size={15} />
            <span>Live deployment bundle</span>
            {bundle && <span className="text-muted text-sm" style={{ fontWeight: 400 }}>generated {formatTimestamp(bundle.exported_at)}</span>}
          </div>
          <button type="button" className="btn btn-sm" onClick={() => void loadBundle()} disabled={bundleLoading}>
            <RefreshCw size={12} className={bundleLoading ? 'spin' : ''} /> Refresh
          </button>
        </div>
        {bundleLoading && !bundle ? (
          <LoadingState label="Collecting catalogs, manifests and refs…" />
        ) : bundleError && !bundle ? (
          <ErrorState error={bundleError} onRetry={() => void loadBundle()} context="Bundle" />
        ) : !bundle ? (
          <EmptyState title="No bundle." />
        ) : (
          <div className="panel-body stack-md">
            <div className="kpi-grid">
              {SUMMARY_LABELS.map(([k, label]) => (
                <div className="stat-card" key={k}>
                  <div className="stat-label">{label}</div>
                  <div className="stat-value" style={{ fontSize: 18 }}>
                    {bundle.summary[k]}
                  </div>
                </div>
              ))}
            </div>
            <div className="grid-2" style={{ gridTemplateColumns: 'minmax(0, 280px) minmax(0, 1fr)' }}>
              <div className="stack-sm" style={{ maxHeight: 340, overflowY: 'auto', overflowX: 'hidden' }}>
                <div className="form-label">{plural(Object.keys(bundle.files).length, 'file')}</div>
                {Object.keys(bundle.files).map((f) => (
                  <button
                    key={f}
                    type="button"
                    className={`ref-chip ${selectedFile === f ? 'active' : ''}`}
                    style={{ justifyContent: 'flex-start', width: '100%', overflowWrap: 'anywhere', textAlign: 'left' }}
                    onClick={() => setSelectedFile(f)}
                  >
                    {f}
                  </button>
                ))}
                {bundle.secret_placeholders.length > 0 && (
                  <>
                    <div className="form-label" style={{ marginTop: 8 }}>
                      Secret placeholders
                    </div>
                    {bundle.secret_placeholders.map((s) => (
                      <code key={s} className="inline-code" style={{ display: 'block', marginBottom: 2, overflowWrap: 'anywhere' }}>
                        {s}
                      </code>
                    ))}
                  </>
                )}
              </div>
              <pre className="code-block" style={{ margin: 0, maxHeight: 340, overflow: 'auto' }}>
                {selectedFile ? bundle.files[selectedFile] : 'Select a file'}
              </pre>
            </div>
          </div>
        )}
      </div>

      <div className="grid-2">
        {/* Export */}
        <div className="panel">
          <div className="panel-header">
            <div className="flex-row">
              <Upload size={15} />
              <span>Export to git branch</span>
            </div>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              Engineer
            </span>
          </div>
          <div className="panel-body form-grid">
            {gitRepos.length === 0 ? (
              <div className="banner banner-warn">
                <span>No git repos registered. Add one under Settings → Git Repos, or seed the multi-branch demo (it registers gitops-demo-repo).</span>
              </div>
            ) : null}
            <div>
              <label className="form-label">Repository</label>
              <select className="select" value={repoId} onChange={(e) => setRepoId(e.target.value)}>
                {gitRepos.map((r) => (
                  <option key={r.id} value={r.id}>
                    {r.name} · {r.location}
                  </option>
                ))}
              </select>
            </div>
            <div className="grid-2">
              <div>
                <label className="form-label">Branch</label>
                <input className="input mono" value={branch} onChange={(e) => setBranch(e.target.value)} />
              </div>
              <div>
                <label className="form-label">Subpath (optional)</label>
                <input className="input mono" placeholder="deploy/" value={subpath} onChange={(e) => setSubpath(e.target.value)} />
              </div>
            </div>
            <div>
              <label className="form-label">Commit message</label>
              <input className="input" value={commitMsg} onChange={(e) => setCommitMsg(e.target.value)} />
            </div>
            <label className="flex-row text-sm" style={{ cursor: 'pointer' }}>
              <input type="checkbox" checked={push} onChange={(e) => setPush(e.target.checked)} />
              Push to remote after commit
            </label>
            <div>
              <button
                type="button"
                className="btn btn-primary"
                disabled={exporting || !repoId}
                onClick={() => void handleExport()}
                data-testid="gitops-export-btn"
              >
                <GitBranch size={13} /> {exporting ? 'Exporting…' : 'Export deployment'}
              </button>
            </div>
            {exportResult && (
              <div className="banner banner-ok" style={{ display: 'block' }}>
                <div>
                  Committed <code className="inline-code">{shortSha(exportResult.commit_sha, 10)}</code> on{' '}
                  <code className="inline-code">{exportResult.branch}</code> · {exportResult.files_written} files
                  {exportResult.pushed ? ' · pushed' : ' · local only'}
                </div>
                <details style={{ marginTop: 6 }}>
                  <summary className="text-sm">Files</summary>
                  <div className="mono text-sm">{exportResult.files.join('\n')}</div>
                </details>
              </div>
            )}
          </div>
        </div>

        {/* Plan / Import */}
        <div className="panel">
          <div className="panel-header">
            <div className="flex-row">
              <Download size={15} />
              <span>Plan & import from git</span>
            </div>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              Plan: Viewer · Import: Admin
            </span>
          </div>
          <div className="panel-body form-grid">
            <div className="grid-2">
              <div>
                <label className="form-label">Repository</label>
                <select className="select" value={repoId} onChange={(e) => setRepoId(e.target.value)}>
                  {gitRepos.map((r) => (
                    <option key={r.id} value={r.id}>
                      {r.name}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="form-label">Git ref (branch / tag / sha)</label>
                <input
                  className="input mono"
                  value={importRef}
                  onChange={(e) => {
                    setImportRef(e.target.value);
                    setPlan(null);
                  }}
                />
              </div>
            </div>
            <div>
              <label className="form-label">Env overrides for secret placeholders (KEY=value per line)</label>
              <textarea
                className="textarea"
                rows={3}
                placeholder={'MINIO_SECRET_KEY=...\nWEBHOOK_SLACK_SECRET=...'}
                value={envText}
                onChange={(e) => setEnvText(e.target.value)}
              />
            </div>
            <div className="flex-row" style={{ flexWrap: 'wrap' }}>
              <button
                type="button"
                className="btn"
                disabled={planning || !repoId}
                onClick={() => void runPlan('git')}
                data-testid="gitops-plan-btn"
              >
                <PlayCircle size={13} /> {planning ? 'Planning…' : 'Plan'}
              </button>
              <button
                type="button"
                className="btn"
                disabled={planning || !bundle}
                title="Plan the live bundle against this deployment; should be all 'unchanged'"
                onClick={() => void runPlan('live')}
              >
                Round-trip check
              </button>
              <button
                type="button"
                className="btn btn-danger"
                disabled={importing || !plan || planSource.startsWith('live')}
                onClick={() => void handleImport()}
              >
                {importing ? 'Importing…' : 'Import…'}
              </button>
            </div>
          </div>
        </div>
      </div>

      {(plan || planError || planning) && (
        <div className="panel" data-testid="gitops-plan-result">
          <div className="panel-header">
            <span>Plan {planSource && <span className="mono text-sm">· {planSource}</span>}</span>
            {plan && (
              <div className="flex-row">
                <span className="pill pill-green">{plan.summary.create} create</span>
                <span className="pill pill-yellow">{plan.summary.update} update</span>
                <span className="pill pill-muted">{plan.summary.unchanged} unchanged</span>
                <label className="flex-row text-sm" style={{ fontWeight: 400, cursor: 'pointer' }}>
                  <input type="checkbox" checked={showUnchanged} onChange={(e) => setShowUnchanged(e.target.checked)} />
                  show unchanged
                </label>
              </div>
            )}
          </div>
          {planning ? (
            <LoadingState label="Diffing bundle against this deployment…" />
          ) : planError ? (
            <ErrorState error={planError} context="Plan" />
          ) : plan ? (
            <>
              {(plan.warnings.length > 0 || plan.missing_secrets.length > 0) && (
                <div className="panel-body stack-sm">
                  {plan.warnings.map((w) => (
                    <div key={w} className="banner banner-warn">
                      <span>{w}</span>
                    </div>
                  ))}
                  {plan.missing_secrets.length > 0 && (
                    <div className="banner banner-warn">
                      <span>
                        Missing secrets: {plan.missing_secrets.map((s) => <code key={s} className="inline-code">{s} </code>)}
                      </span>
                    </div>
                  )}
                </div>
              )}
              {visibleActions.length === 0 ? (
                <EmptyState
                  title={plan.actions.length === 0 ? 'Bundle is empty.' : 'Nothing would change.'}
                  detail={plan.actions.length > 0 ? 'Every resource in the bundle already matches this deployment.' : undefined}
                />
              ) : (
                <div className="data-table-wrap" style={{ maxHeight: 420, overflowY: 'auto' }}>
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Action</th>
                        <th>Resource type</th>
                        <th>Resource</th>
                        <th>Detail</th>
                      </tr>
                    </thead>
                    <tbody>
                      {visibleActions.map((a) => (
                        <tr key={`${a.resource_type}:${a.resource_id}`}>
                          <td>
                            <span
                              className={`pill pill-${a.action === 'create' ? 'green' : a.action === 'update' ? 'yellow' : 'muted'}`}
                            >
                              {a.action === 'create' ? '+ create' : a.action === 'update' ? '~ update' : '= unchanged'}
                            </span>
                          </td>
                          <td className="text-sm">{a.resource_type}</td>
                          <td className="mono text-sm">{a.resource_id}</td>
                          <td className="text-sm text-muted">{a.detail}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </>
          ) : null}
        </div>
      )}
    </div>
  );
};
