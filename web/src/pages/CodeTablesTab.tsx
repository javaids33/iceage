import React, { useEffect, useMemo, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  Code2,
  Eye,
  FileCode,
  GitBranch,
  KeyRound,
  Lock,
  Play,
  RefreshCw,
  Search,
  ShieldCheck,
  Table2,
  Unlock,
  Upload,
  X,
} from 'lucide-react';
import { api } from '../api/client';
import type {
  CodeKind,
  ExecProtocol,
  ExecRuntime,
  GitRepo,
  QueryResult,
  ReproduceResponse,
  TableDetailResponse,
  TreeAsset,
  TreeNamespace,
  TrustedKey,
} from '../api/types';
import { codeStatusBadge, errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface CodeTablesTabProps {
  catalogId: string;
  namespaces: TreeNamespace[];
  treeLoading: boolean;
  selectedFqn: string | null;
  onSelectFqn: (fqn: string) => void;
  tableDetail: TableDetailResponse | null;
  detailLoading: boolean;
  onRefreshTree: () => Promise<void>;
  onRefreshDetail: (fqn: string) => Promise<void>;
  onOpenCommits: () => void;
  keys: TrustedKey[];
  gitRepos: GitRepo[];
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const CodeTablesTab: React.FC<CodeTablesTabProps> = ({
  catalogId,
  namespaces,
  treeLoading,
  selectedFqn,
  onSelectFqn,
  tableDetail,
  detailLoading,
  onRefreshTree,
  onRefreshDetail,
  onOpenCommits,
  keys,
  gitRepos,
  notify,
}) => {
  const [search, setSearch] = useState('');
  const [collapsedNs, setCollapsedNs] = useState<Record<string, boolean>>({});
  const [innerTab, setInnerTab] = useState<'code' | 'schema' | 'preview'>('code');
  const [sqlText, setSqlText] = useState('');
  const [sqlResult, setSqlResult] = useState<QueryResult | null>(null);
  const [sqlLoading, setSqlLoading] = useState(false);
  const [sqlError, setSqlError] = useState<string | null>(null);
  const [reproResult, setReproResult] = useState<ReproduceResponse | null>(null);
  const [reproLoading, setReproLoading] = useState(false);
  const [holdBusy, setHoldBusy] = useState(false);

  // Check-in modal state
  const [showCheckin, setShowCheckin] = useState(false);
  const [checkinMode, setCheckinMode] = useState<'inline' | 'git'>('inline');
  const [ciKind, setCiKind] = useState<CodeKind>('sql');
  const [ciRuntime, setCiRuntime] = useState<ExecRuntime>('python');
  const [ciProtocol, setCiProtocol] = useState<ExecProtocol>('arrow');
  const [ciVersion, setCiVersion] = useState('1.0.0');
  const [ciEntrypoint, setCiEntrypoint] = useState('query.sql');
  const [ciCode, setCiCode] = useState('SELECT * FROM {{source}} LIMIT 100');
  const [ciInputsJson, setCiInputsJson] = useState('{}');
  const [ciSchedule, setCiSchedule] = useState('');
  const [ciKeyId, setCiKeyId] = useState('');
  const [ciBranch, setCiBranch] = useState('');
  const [ciOpenPr, setCiOpenPr] = useState(true);
  const [ciPrTitle, setCiPrTitle] = useState('');
  const [ciGitRepoId, setCiGitRepoId] = useState('');
  const [ciGitRef, setCiGitRef] = useState('main');
  const [ciGitSubpath, setCiGitSubpath] = useState('');
  const [ciSubmitting, setCiSubmitting] = useState(false);
  const [ciError, setCiError] = useState<string | null>(null);

  useEffect(() => {
    if (selectedFqn) {
      setSqlText(`SELECT * FROM ${selectedFqn} LIMIT 50`);
      setSqlResult(null);
      setSqlError(null);
      setReproResult(null);
      setCiPrTitle(`Update ${selectedFqn}`);
    }
  }, [selectedFqn, catalogId]);

  useEffect(() => {
    const activeKeys = keys.filter((k) => k.status === 'ACTIVE');
    if (activeKeys.length > 0 && !ciKeyId) {
      setCiKeyId(activeKeys[0].key_id);
    }
  }, [keys, ciKeyId]);

  useEffect(() => {
    if (gitRepos.length > 0 && !ciGitRepoId) {
      setCiGitRepoId(gitRepos[0].id);
    }
  }, [gitRepos, ciGitRepoId]);

  const filteredNamespaces = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return namespaces;
    return namespaces
      .map((ns) => ({
        ...ns,
        assets: ns.assets.filter(
          (a) =>
            a.fqn.toLowerCase().includes(q) ||
            a.namespace.toLowerCase().includes(q) ||
            a.name.toLowerCase().includes(q)
        ),
      }))
      .filter((ns) => ns.assets.length > 0 || ns.namespace.toLowerCase().includes(q));
  }, [namespaces, search]);

  async function handleRunSql(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedFqn || !sqlText.trim()) return;
    setSqlLoading(true);
    setSqlError(null);
    try {
      const res = await api.runSql(catalogId, selectedFqn, sqlText);
      setSqlResult(res);
    } catch (err) {
      setSqlError(errorMessage(err));
    } finally {
      setSqlLoading(false);
    }
  }

  async function handleReproduce() {
    if (!selectedFqn) return;
    setReproLoading(true);
    try {
      const res = await api.reproduceTable(
        catalogId,
        selectedFqn,
        tableDetail?.current_snapshot_id ?? undefined
      );
      setReproResult(res);
      notify(
        res.reproduced ? 'ok' : 'warn',
        res.reproduced ? 'Reproducibility Verified (0 row diffs)' : 'Reproduce Diff Detected',
        `${selectedFqn} · diff_rows=${res.diff_rows}`
      );
    } catch (err) {
      notify('error', 'Reproduce failed', errorMessage(err));
    } finally {
      setReproLoading(false);
    }
  }

  async function handleToggleHold() {
    if (!selectedFqn || !tableDetail) return;
    setHoldBusy(true);
    try {
      const nextHold = !tableDetail.hold;
      await api.setHold(catalogId, selectedFqn, nextHold);
      await onRefreshDetail(selectedFqn);
      await onRefreshTree();
      notify('info', nextHold ? 'Table Hold Enabled' : 'Table Hold Released', selectedFqn);
    } catch (err) {
      notify('error', 'Hold update failed', errorMessage(err));
    } finally {
      setHoldBusy(false);
    }
  }

  async function handleCheckinSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedFqn) return;
    setCiSubmitting(true);
    setCiError(null);
    try {
      let parsedInputs: Record<string, string> = {};
      if (ciInputsJson.trim()) {
        parsedInputs = JSON.parse(ciInputsJson) as Record<string, string>;
      }

      const res = await api.checkinTable(catalogId, selectedFqn, {
        version: ciVersion.trim() || '1.0.0',
        kind: ciKind,
        runtime: ciKind === 'exec' ? ciRuntime : undefined,
        protocol: ciKind === 'exec' ? ciProtocol : undefined,
        entrypoint: ciEntrypoint.trim() || 'query.sql',
        code: checkinMode === 'inline' ? ciCode : '',
        inputs: parsedInputs,
        schedule: ciSchedule.trim() || undefined,
        signing_key_id: ciKeyId || undefined,
        branch_name: ciBranch.trim() || undefined,
        open_pr: ciOpenPr,
        pr_title: ciPrTitle.trim() || `Update ${selectedFqn}`,
        from_git:
          checkinMode === 'git' && ciGitRepoId
            ? {
                repo_id: ciGitRepoId,
                git_ref: ciGitRef.trim() || 'main',
                subpath: ciGitSubpath.trim() || undefined,
              }
            : undefined,
      });

      setShowCheckin(false);
      notify(
        'ok',
        res.pr_number ? `Opened Data PR #${res.pr_number}` : `Built on branch ${res.branch_name}`,
        res.message || `Bundle ${shortSha(res.bundle_sha256, 12)}`
      );
      await onRefreshDetail(selectedFqn);
      await onRefreshTree();
    } catch (err) {
      setCiError(errorMessage(err));
    } finally {
      setCiSubmitting(false);
    }
  }

  const badge = codeStatusBadge(tableDetail?.active_code_status);
  const previewData = sqlResult ?? tableDetail?.preview ?? null;

  return (
    <div className="split-explorer">
      {/* Left Explorer Tree */}
      <aside className="panel" data-testid="namespace-tree">
        <div className="panel-header">
          <span>Namespaces & Assets</span>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void onRefreshTree()}
            disabled={treeLoading}
            title="Refresh catalog tree"
          >
            <RefreshCw size={12} className={treeLoading ? 'spin' : ''} />
          </button>
        </div>
        <div className="panel-body" style={{ padding: 10 }}>
          <div style={{ position: 'relative', marginBottom: 10 }}>
            <Search
              size={13}
              style={{ position: 'absolute', left: 10, top: 9, color: 'var(--text-muted)' }}
            />
            <input
              className="input"
              style={{ paddingLeft: 28 }}
              placeholder="Filter tables, views, MVs..."
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>

          {treeLoading && namespaces.length === 0 ? (
            <div className="text-muted text-sm" style={{ padding: 12 }}>
              Discovering Iceberg namespaces...
            </div>
          ) : filteredNamespaces.length === 0 ? (
            <div className="text-muted text-sm" style={{ padding: 12 }}>
              No matching tables found in <code>{catalogId}</code>.
            </div>
          ) : (
            <div className="stack-sm">
              {filteredNamespaces.map((ns) => {
                const isCollapsed = !!collapsedNs[ns.namespace];
                return (
                  <div key={ns.namespace}>
                    <button
                      type="button"
                      className="tree-ns-btn"
                      onClick={() =>
                        setCollapsedNs((prev) => ({
                          ...prev,
                          [ns.namespace]: !prev[ns.namespace],
                        }))
                      }
                    >
                      <span className="flex-row" style={{ gap: 6 }}>
                        {isCollapsed ? <ChevronRight size={14} /> : <ChevronDown size={14} />}
                        <span className="mono">{ns.namespace}</span>
                      </span>
                      <span className="pill pill-muted">{ns.assets.length}</span>
                    </button>
                    {!isCollapsed && (
                      <div style={{ marginTop: 2 }}>
                        {ns.assets.map((asset: TreeAsset) => {
                          const isSel = selectedFqn === asset.fqn;
                          const st = codeStatusBadge(asset.code_status);
                          return (
                            <button
                              key={asset.fqn}
                              type="button"
                              data-testid={`tree-asset-${asset.fqn}`}
                              className={`tree-asset-btn ${isSel ? 'selected' : ''}`}
                              onClick={() => onSelectFqn(asset.fqn)}
                            >
                              <span
                                className="flex-row"
                                style={{ gap: 6, overflow: 'hidden', textOverflow: 'ellipsis' }}
                              >
                                {asset.asset_kind === 'mv' ? (
                                  <FileCode size={13} color="var(--accent-cyan)" />
                                ) : asset.asset_kind === 'view' ? (
                                  <Eye size={13} color="var(--accent-purple)" />
                                ) : (
                                  <Table2 size={13} />
                                )}
                                <span className="mono" style={{ overflow: 'hidden', textOverflow: 'ellipsis' }}>
                                  {asset.name}
                                </span>
                              </span>
                              <span className="flex-row" style={{ gap: 4 }}>
                                {asset.hold && (
                                  <span title="Hold active">
                                    <Lock size={11} color="var(--accent-yellow)" />
                                  </span>
                                )}
                                {asset.code_kind && (
                                  <span className={`pill pill-${st.tone}`} style={{ fontSize: 10, padding: '0 5px' }}>
                                    {asset.code_kind}
                                  </span>
                                )}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </aside>

      {/* Right Table Workbench */}
      <section className="stack-md">
        {!selectedFqn ? (
          <div className="panel">
            <div className="panel-body empty-state">
              Select a table, view, or materialized view from the explorer to inspect its executable
              manifest, schema, and live data.
            </div>
          </div>
        ) : (
          <>
            <div className="panel">
              <div className="panel-header">
                <div className="flex-row" style={{ gap: 10 }}>
                  <span className="mono" style={{ fontSize: 15 }}>
                    {catalogId}.{selectedFqn}
                  </span>
                  {tableDetail && (
                    <>
                      <span className="pill pill-blue">{tableDetail.asset_kind.toUpperCase()}</span>
                      <span className={`pill pill-${badge.tone}`}>{badge.label}</span>
                      {tableDetail.hold && (
                        <span className="pill pill-yellow">
                          <Lock size={11} /> HOLD
                        </span>
                      )}
                    </>
                  )}
                </div>
                <div className="flex-row">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={onOpenCommits}
                    title="View commit DAG"
                  >
                    <GitBranch size={13} />
                    Commits ({tableDetail?.snapshots.length ?? 0})
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    data-testid="reproduce-btn"
                    onClick={() => void handleReproduce()}
                    disabled={reproLoading || !tableDetail?.active_manifest}
                  >
                    <ShieldCheck size={13} />
                    {reproLoading ? 'Verifying...' : 'Reproduce'}
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    data-testid="hold-toggle-btn"
                    onClick={() => void handleToggleHold()}
                    disabled={holdBusy || !tableDetail}
                  >
                    {tableDetail?.hold ? <Unlock size={13} /> : <Lock size={13} />}
                    {tableDetail?.hold ? 'Release Hold' : 'Set Hold'}
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary btn-sm"
                    data-testid="checkin-open-btn"
                    onClick={() => setShowCheckin(true)}
                  >
                    <Upload size={13} />
                    Check-In Code
                  </button>
                </div>
              </div>

              <div className="panel-body stack-md">
                {detailLoading && !tableDetail ? (
                  <div className="text-muted">Loading table metadata and Puffin blobs...</div>
                ) : tableDetail ? (
                  <>
                    {reproResult && (
                      <div
                        className={`banner ${reproResult.reproduced ? 'banner-ok' : 'banner-warn'}`}
                      >
                        <div>
                          <strong>
                            {reproResult.reproduced
                              ? 'Bit-for-bit reproducibility confirmed'
                              : 'Reproduce mismatch'}
                          </strong>{' '}
                          — snapshot <span className="mono">{shortSha(reproResult.snapshot_id)}</span>
                          , row diff: {reproResult.diff_rows}
                          {reproResult.details ? ` (${reproResult.details})` : ''}
                        </div>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => setReproResult(null)}
                        >
                          Dismiss
                        </button>
                      </div>
                    )}

                    {/* Quick metadata bar */}
                    <div className="grid-4">
                      <div className="stat-card">
                        <div className="stat-label">Current Snapshot</div>
                        <div className="stat-value mono" style={{ fontSize: 15 }}>
                          {shortSha(tableDetail.current_snapshot_id, 14)}
                        </div>
                      </div>
                      <div className="stat-card">
                        <div className="stat-label">Executable Kind & Version</div>
                        <div className="stat-value mono" style={{ fontSize: 15 }}>
                          {tableDetail.active_manifest
                            ? `${tableDetail.active_manifest.kind ?? '—'} · ${
                                tableDetail.active_manifest.version ?? '—'
                              }`
                            : 'Unmanaged'}
                        </div>
                      </div>
                      <div className="stat-card">
                        <div className="stat-label">Schedule / Cron</div>
                        <div className="stat-value mono" style={{ fontSize: 14 }}>
                          {tableDetail.cron_status?.schedule ||
                            tableDetail.active_manifest?.schedule ||
                            'On demand'}
                        </div>
                      </div>
                      <div className="stat-card">
                        <div className="stat-label">Refs / Branches</div>
                        <div className="stat-value" style={{ fontSize: 14 }}>
                          {tableDetail.refs.map((r) => r.name).join(', ') || 'main'}
                        </div>
                      </div>
                    </div>

                    <div className="subtab-bar" style={{ marginBottom: 4 }}>
                      <button
                        type="button"
                        className={`subtab-btn ${innerTab === 'code' ? 'active' : ''}`}
                        onClick={() => setInnerTab('code')}
                      >
                        <Code2 size={14} /> Executable Code & Manifest
                      </button>
                      <button
                        type="button"
                        className={`subtab-btn ${innerTab === 'schema' ? 'active' : ''}`}
                        onClick={() => setInnerTab('schema')}
                      >
                        <Table2 size={14} /> Schema ({tableDetail.schema.length})
                      </button>
                      <button
                        type="button"
                        className={`subtab-btn ${innerTab === 'preview' ? 'active' : ''}`}
                        onClick={() => setInnerTab('preview')}
                      >
                        <Play size={14} /> Data Preview & SQL
                      </button>
                    </div>

                    {innerTab === 'code' && (
                      <div className="stack-md">
                        {tableDetail.git_provenance && (
                          <div className="banner banner-info">
                            <div>
                              <strong>Git Provenance:</strong>{' '}
                              <span className="mono">
                                {tableDetail.git_provenance.branch}@
                                {shortSha(tableDetail.git_provenance.commit_sha, 8)}
                              </span>{' '}
                              — {tableDetail.git_provenance.message} (
                              {tableDetail.git_provenance.author})
                            </div>
                          </div>
                        )}

                        {tableDetail.active_manifest ? (
                          <div className="grid-2">
                            <div className="panel">
                              <div className="panel-header">
                                <span>
                                  Source:{' '}
                                  <span className="mono">
                                    {tableDetail.active_manifest.entrypoint || 'entrypoint'}
                                  </span>
                                </span>
                                {tableDetail.active_signer && (
                                  <span className="pill pill-muted mono" style={{ fontSize: 11 }}>
                                    <KeyRound size={11} /> {shortSha(tableDetail.active_signer, 12)}
                                  </span>
                                )}
                              </div>
                              <div className="panel-body">
                                <pre className="code-block">
                                  {tableDetail.active_source ||
                                    '// Compiled binary or entrypoint source unavailable in preview'}
                                </pre>
                              </div>
                            </div>
                            <div className="panel">
                              <div className="panel-header">
                                <span>Puffin manifest.json</span>
                                {tableDetail.cron_status?.next_fire && (
                                  <span className="text-muted text-sm">
                                    Next: {formatTimestamp(tableDetail.cron_status.next_fire)}
                                  </span>
                                )}
                              </div>
                              <div className="panel-body">
                                <pre className="code-block">
                                  {JSON.stringify(tableDetail.active_manifest, null, 2)}
                                </pre>
                              </div>
                            </div>
                          </div>
                        ) : (
                          <div className="empty-state">
                            This table currently has no attached{' '}
                            <code>rustlake-table-code-v1</code> Puffin executable on its active
                            snapshot. Use <strong>Check-In Code</strong> to attach SQL, WASM, or
                            polyglot code.
                          </div>
                        )}
                      </div>
                    )}

                    {innerTab === 'schema' && (
                      <div className="data-table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>ID</th>
                              <th>Column</th>
                              <th>Iceberg Type</th>
                              <th>Nullable</th>
                              <th>Doc</th>
                            </tr>
                          </thead>
                          <tbody>
                            {tableDetail.schema.map((col, idx) => (
                              <tr key={`${col.name}-${idx}`}>
                                <td className="mono text-muted">{col.id ?? idx + 1}</td>
                                <td className="mono" style={{ fontWeight: 600 }}>
                                  {col.name}
                                </td>
                                <td className="mono">{col.type}</td>
                                <td>
                                  {col.required ? (
                                    <span className="pill pill-blue">NOT NULL</span>
                                  ) : (
                                    <span className="text-muted">nullable</span>
                                  )}
                                </td>
                                <td className="text-muted">{col.doc || '—'}</td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    )}

                    {innerTab === 'preview' && (
                      <div className="stack-md">
                        <form onSubmit={(e) => void handleRunSql(e)} className="stack-sm">
                          <label className="form-label">LakeSail SQL Query Preview</label>
                          <div className="flex-row" style={{ alignItems: 'stretch' }}>
                            <textarea
                              className="textarea"
                              rows={3}
                              value={sqlText}
                              onChange={(e) => setSqlText(e.target.value)}
                              style={{ flex: 1 }}
                            />
                            <button
                              type="submit"
                              className="btn btn-primary"
                              disabled={sqlLoading}
                            >
                              <Play size={13} />
                              {sqlLoading ? 'Running...' : 'Run SQL'}
                            </button>
                          </div>
                        </form>

                        {sqlError && <div className="banner banner-warn">{sqlError}</div>}
                        {!sqlResult && tableDetail?.preview_error && (
                          <div className="banner banner-warn">
                            Preview unavailable: {tableDetail.preview_error}
                          </div>
                        )}

                        {previewData && previewData.rows.length > 0 ? (
                          <div className="panel">
                            <div className="panel-header">
                              <span>
                                Rows ({previewData.row_count}
                                {previewData.elapsed_ms !== undefined
                                  ? ` · ${previewData.elapsed_ms} ms`
                                  : ''}
                                )
                              </span>
                            </div>
                            <div className="data-table-wrap">
                              <table className="data-table">
                                <thead>
                                  <tr>
                                    {previewData.columns.map((col) => (
                                      <th key={col} className="mono">
                                        {col}
                                      </th>
                                    ))}
                                  </tr>
                                </thead>
                                <tbody>
                                  {previewData.rows.slice(0, 100).map((row, rIdx) => (
                                    <tr key={rIdx}>
                                      {previewData.columns.map((col) => (
                                        <td key={col} className="mono text-sm">
                                          {row[col] === null || row[col] === undefined
                                            ? 'NULL'
                                            : String(row[col])}
                                        </td>
                                      ))}
                                    </tr>
                                  ))}
                                </tbody>
                              </table>
                            </div>
                          </div>
                        ) : (
                          <div className="text-muted text-sm">
                            No preview rows loaded yet. Click <strong>Run SQL</strong> or ensure
                            the table has snapshots.
                          </div>
                        )}
                      </div>
                    )}
                  </>
                ) : null}
              </div>
            </div>
          </>
        )}
      </section>

      {/* Check-In Modal */}
      {showCheckin && selectedFqn && (
        <div className="modal-backdrop" onClick={() => setShowCheckin(false)}>
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>
                Code & Data Check-In · <span className="mono">{selectedFqn}</span>
              </span>
              <button type="button" className="btn btn-sm" onClick={() => setShowCheckin(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleCheckinSubmit(e)}>
              <div className="modal-body form-grid">
                {ciError && <div className="banner banner-error">{ciError}</div>}

                <div className="subtab-bar" style={{ marginBottom: 4 }}>
                  <button
                    type="button"
                    className={`subtab-btn ${checkinMode === 'inline' ? 'active' : ''}`}
                    onClick={() => setCheckinMode('inline')}
                  >
                    Inline Code Bundle
                  </button>
                  <button
                    type="button"
                    className={`subtab-btn ${checkinMode === 'git' ? 'active' : ''}`}
                    onClick={() => setCheckinMode('git')}
                  >
                    From Connected Git Repo
                  </button>
                </div>

                {checkinMode === 'git' ? (
                  <div className="grid-3">
                    <div>
                      <label className="form-label">Git Repository</label>
                      <select
                        className="select"
                        value={ciGitRepoId}
                        onChange={(e) => setCiGitRepoId(e.target.value)}
                      >
                        {gitRepos.length === 0 && <option value="">No Git repos connected</option>}
                        {gitRepos.map((r) => (
                          <option key={r.id} value={r.id}>
                            {r.name} ({r.source_type})
                          </option>
                        ))}
                      </select>
                    </div>
                    <div>
                      <label className="form-label">Git Ref / Commit</label>
                      <input
                        className="input mono"
                        value={ciGitRef}
                        onChange={(e) => setCiGitRef(e.target.value)}
                      />
                    </div>
                    <div>
                      <label className="form-label">Transform Subpath</label>
                      <input
                        className="input mono"
                        placeholder="transforms/my_table"
                        value={ciGitSubpath}
                        onChange={(e) => setCiGitSubpath(e.target.value)}
                      />
                    </div>
                  </div>
                ) : (
                  <>
                    <div className="grid-3">
                      <div>
                        <label className="form-label">Kind</label>
                        <select
                          className="select"
                          value={ciKind}
                          onChange={(e) => {
                            const k = e.target.value as CodeKind;
                            setCiKind(k);
                            if (k === 'sql') setCiEntrypoint('query.sql');
                            else if (k === 'wasm') setCiEntrypoint('transform.wasm');
                            else setCiEntrypoint('transform.py');
                          }}
                        >
                          <option value="sql">sql (LakeSail)</option>
                          <option value="wasm">wasm (WASI Sandbox)</option>
                          <option value="exec">exec (Polyglot)</option>
                        </select>
                      </div>
                      {ciKind === 'exec' && (
                        <>
                          <div>
                            <label className="form-label">Runtime</label>
                            <select
                              className="select"
                              value={ciRuntime}
                              onChange={(e) => setCiRuntime(e.target.value as ExecRuntime)}
                            >
                              <option value="python">python</option>
                              <option value="node">node</option>
                              <option value="bash">bash</option>
                            </select>
                          </div>
                          <div>
                            <label className="form-label">Protocol</label>
                            <select
                              className="select"
                              value={ciProtocol}
                              onChange={(e) => setCiProtocol(e.target.value as ExecProtocol)}
                            >
                              <option value="arrow">arrow</option>
                              <option value="jsonl">jsonl</option>
                              <option value="tsv">tsv</option>
                            </select>
                          </div>
                        </>
                      )}
                      <div>
                        <label className="form-label">Version</label>
                        <input
                          className="input mono"
                          value={ciVersion}
                          onChange={(e) => setCiVersion(e.target.value)}
                        />
                      </div>
                      <div>
                        <label className="form-label">Entrypoint</label>
                        <input
                          className="input mono"
                          value={ciEntrypoint}
                          onChange={(e) => setCiEntrypoint(e.target.value)}
                        />
                      </div>
                    </div>

                    <div>
                      <label className="form-label">
                        {ciKind === 'wasm'
                          ? 'WASM Payload (base64 encoded .wasm)'
                          : 'Executable Source Code'}
                      </label>
                      <textarea
                        className="textarea"
                        rows={7}
                        value={ciCode}
                        onChange={(e) => setCiCode(e.target.value)}
                      />
                    </div>
                  </>
                )}

                <div className="grid-2">
                  <div>
                    <label className="form-label">Inputs Map (JSON alias -&gt; table)</label>
                    <input
                      className="input mono"
                      value={ciInputsJson}
                      onChange={(e) => setCiInputsJson(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Schedule (Cron / EventBridge)</label>
                    <input
                      className="input mono"
                      placeholder="*/15 * * * * or rate(15 minutes)"
                      value={ciSchedule}
                      onChange={(e) => setCiSchedule(e.target.value)}
                    />
                  </div>
                </div>

                <div className="grid-2">
                  <div>
                    <label className="form-label">Signing Key (Ed25519)</label>
                    <select
                      className="select"
                      value={ciKeyId}
                      onChange={(e) => setCiKeyId(e.target.value)}
                    >
                      <option value="">Default active key</option>
                      {keys
                        .filter((k) => k.status === 'ACTIVE')
                        .map((k) => (
                          <option key={k.key_id} value={k.key_id}>
                            {k.label} ({shortSha(k.key_id, 10)})
                          </option>
                        ))}
                    </select>
                  </div>
                  <div>
                    <label className="form-label">Iceberg Branch (optional)</label>
                    <input
                      className="input mono"
                      placeholder="auto: pr_<id> or try_<sha>"
                      value={ciBranch}
                      onChange={(e) => setCiBranch(e.target.value)}
                    />
                  </div>
                </div>

                <div className="flex-row" style={{ justifyContent: 'space-between' }}>
                  <label className="flex-row" style={{ cursor: 'pointer' }}>
                    <input
                      type="checkbox"
                      checked={ciOpenPr}
                      onChange={(e) => setCiOpenPr(e.target.checked)}
                    />
                    <span>Open Data Pull Request & trigger CI/CD checks</span>
                  </label>
                  {ciOpenPr && (
                    <input
                      className="input"
                      style={{ maxWidth: 320 }}
                      placeholder="PR Title"
                      value={ciPrTitle}
                      onChange={(e) => setCiPrTitle(e.target.value)}
                    />
                  )}
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowCheckin(false)}
                  disabled={ciSubmitting}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={ciSubmitting}>
                  {ciSubmitting ? 'Packaging & Building...' : 'Sign & Submit'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
