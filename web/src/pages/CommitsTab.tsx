import React, { useEffect, useMemo, useState } from 'react';
import { GitCommitHorizontal, KeyRound, RotateCcw, ShieldAlert, ShieldCheck } from 'lucide-react';
import { api } from '../api/client';
import type { CommitNode, TableDetailResponse, TreeNamespace } from '../api/types';
import { CommitDagSvg } from '../components/CommitDagSvg';
import { codeStatusBadge, errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface CommitsTabProps {
  catalogId: string;
  namespaces: TreeNamespace[];
  selectedFqn: string | null;
  onSelectFqn: (fqn: string) => void;
  tableDetail: TableDetailResponse | null;
  onRefreshDetail: (fqn: string) => Promise<void>;
  onRefreshKeys: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const CommitsTab: React.FC<CommitsTabProps> = ({
  catalogId,
  namespaces,
  selectedFqn,
  onSelectFqn,
  tableDetail,
  onRefreshDetail,
  onRefreshKeys,
  notify,
}) => {
  const [selectedSnapId, setSelectedSnapId] = useState<string | number | null>(null);
  const [holdOnRevert, setHoldOnRevert] = useState(true);
  const [reverting, setReverting] = useState(false);
  const [trusting, setTrusting] = useState(false);

  const allFqns = useMemo(
    () => namespaces.flatMap((ns) => ns.assets.map((a) => a.fqn)),
    [namespaces]
  );

  useEffect(() => {
    if (tableDetail?.snapshots?.length) {
      const hasCurrent = tableDetail.snapshots.some(
        (s) => String(s.snapshot_id) === String(selectedSnapId)
      );
      if (!hasCurrent) {
        setSelectedSnapId(
          tableDetail.current_snapshot_id ?? tableDetail.snapshots[0].snapshot_id
        );
      }
    } else {
      setSelectedSnapId(null);
    }
  }, [tableDetail, selectedSnapId]);

  const selectedCommit: CommitNode | null = useMemo(() => {
    if (!tableDetail?.snapshots?.length) return null;
    return (
      tableDetail.snapshots.find((s) => String(s.snapshot_id) === String(selectedSnapId)) ??
      tableDetail.snapshots[0]
    );
  }, [tableDetail, selectedSnapId]);

  async function handleRevert(snapId: string | number) {
    if (!selectedFqn) return;
    setReverting(true);
    try {
      const res = await api.revertTable(catalogId, selectedFqn, {
        snapshot_id: snapId,
        hold: holdOnRevert,
      });
      notify(
        'ok',
        '1-Commit Revert Succeeded',
        `${res.fqn} reverted to ${shortSha(res.reverted_to_snapshot_id)}${
          res.hold ? ' (HOLD active)' : ''
        }`
      );
      await onRefreshDetail(selectedFqn);
    } catch (err) {
      notify('error', 'Revert failed', errorMessage(err));
    } finally {
      setReverting(false);
    }
  }

  async function handleTrustSigner(signerHex: string) {
    setTrusting(true);
    try {
      await api.trustKey({
        idOrHex: signerHex,
        public_key_hex: signerHex,
        label: `trusted-demo-${shortSha(signerHex, 8)}`,
        status: 'HISTORICAL_VERIFY_ONLY',
      });
      notify('ok', 'Signer Key Trusted', `${shortSha(signerHex, 14)} marked HISTORICAL_VERIFY_ONLY`);
      await onRefreshKeys();
      if (selectedFqn) await onRefreshDetail(selectedFqn);
    } catch (err) {
      notify('error', 'Trust key failed', errorMessage(err));
    } finally {
      setTrusting(false);
    }
  }

  const badge = codeStatusBadge(selectedCommit?.code_status);

  return (
    <div className="stack-md">
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <GitCommitHorizontal size={16} />
            <span>Iceberg Snapshot Commit DAG</span>
          </div>
          <div className="flex-row">
            <span className="text-muted text-sm">Table:</span>
            <select
              className="select mono"
              style={{ width: 260 }}
              value={selectedFqn ?? ''}
              onChange={(e) => onSelectFqn(e.target.value)}
              data-testid="commits-table-select"
            >
              {allFqns.length === 0 && <option value="">No tables discovered</option>}
              {allFqns.map((fqn) => (
                <option key={fqn} value={fqn}>
                  {fqn}
                </option>
              ))}
            </select>
          </div>
        </div>
        <div className="panel-body">
          {!tableDetail ? (
            <div className="empty-state">Select a table to visualize its snapshot DAG.</div>
          ) : (
            <CommitDagSvg
              snapshots={tableDetail.snapshots}
              selectedSnapshotId={selectedSnapId}
              onSelectSnapshot={(id) => setSelectedSnapId(id)}
            />
          )}
        </div>
      </div>

      {selectedCommit && (
        <div className="grid-2">
          {/* Commit History List */}
          <div className="panel">
            <div className="panel-header">
              <span>Snapshots ({tableDetail?.snapshots.length ?? 0})</span>
              <label className="flex-row text-sm" style={{ fontWeight: 400, cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={holdOnRevert}
                  onChange={(e) => setHoldOnRevert(e.target.checked)}
                />
                Set hold on revert
              </label>
            </div>
            <div className="data-table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Snapshot</th>
                    <th>Refs / Branch</th>
                    <th>Code</th>
                    <th>Time</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {[...(tableDetail?.snapshots ?? [])]
                    .sort((a, b) => b.timestamp_ms - a.timestamp_ms)
                    .map((s) => {
                      const st = codeStatusBadge(s.code_status);
                      const isSel = String(s.snapshot_id) === String(selectedCommit.snapshot_id);
                      const isMain = String(s.snapshot_id) === String(tableDetail?.current_snapshot_id);
                      return (
                        <tr
                          key={String(s.snapshot_id)}
                          onClick={() => setSelectedSnapId(s.snapshot_id)}
                          style={{
                            cursor: 'pointer',
                            background: isSel ? 'var(--accent-blue-bg)' : undefined,
                          }}
                        >
                          <td className="mono">
                            <div style={{ fontWeight: 600 }}>{shortSha(s.snapshot_id, 12)}</div>
                            <div className="text-muted text-sm">{s.operation}</div>
                          </td>
                          <td>
                            <div className="flex-row" style={{ gap: 4 }}>
                              {s.refs.map((r) => (
                                <span
                                  key={r}
                                  className={`pill ${
                                    r === 'main'
                                      ? 'pill-blue'
                                      : r.startsWith('bad_')
                                        ? 'pill-red'
                                        : 'pill-purple'
                                  }`}
                                >
                                  {r}
                                </span>
                              ))}
                              {s.refs.length === 0 && <span className="text-muted text-sm">—</span>}
                            </div>
                          </td>
                          <td>
                            <span className={`pill pill-${st.tone}`}>{st.label}</span>
                          </td>
                          <td className="text-sm text-muted">{formatTimestamp(s.timestamp_ms)}</td>
                          <td onClick={(e) => e.stopPropagation()}>
                            {!isMain && (
                              <button
                                type="button"
                                className="btn btn-sm"
                                data-testid={`revert-btn-${s.snapshot_id}`}
                                disabled={reverting}
                                onClick={() => void handleRevert(s.snapshot_id)}
                                title="1-commit rollback restoring data and Puffin code"
                              >
                                <RotateCcw size={12} /> Revert
                              </button>
                            )}
                          </td>
                        </tr>
                      );
                    })}
                </tbody>
              </table>
            </div>
          </div>

          {/* Puffin & Git Provenance Inspector */}
          <div className="panel" data-testid="commit-inspector">
            <div className="panel-header">
              <span>
                Snapshot Inspector · <span className="mono">{shortSha(selectedCommit.snapshot_id, 14)}</span>
              </span>
              <span className={`pill pill-${badge.tone}`}>
                {selectedCommit.code_status === 'SIGNED_VERIFIED' ? (
                  <ShieldCheck size={12} />
                ) : (
                  <ShieldAlert size={12} />
                )}
                {badge.label}
              </span>
            </div>
            <div className="panel-body stack-md">
              <div className="grid-2">
                <div>
                  <div className="text-muted text-sm">Snapshot ID</div>
                  <div className="mono text-sm">{String(selectedCommit.snapshot_id)}</div>
                </div>
                <div>
                  <div className="text-muted text-sm">Parent Snapshot</div>
                  <div className="mono text-sm">
                    {selectedCommit.parent_snapshot_id
                      ? String(selectedCommit.parent_snapshot_id)
                      : 'Root commit'}
                  </div>
                </div>
                <div>
                  <div className="text-muted text-sm">Bundle SHA-256</div>
                  <div className="mono text-sm">
                    {selectedCommit.bundle_sha256 ||
                      selectedCommit.summary?.['table-code.sha256'] ||
                      '—'}
                  </div>
                </div>
                <div>
                  <div className="text-muted text-sm">Signer Key</div>
                  <div className="flex-row">
                    <span className="mono text-sm">
                      {selectedCommit.signer ? shortSha(selectedCommit.signer, 16) : '—'}
                    </span>
                    {selectedCommit.code_status === 'UNREGISTERED_SIGNER' &&
                      selectedCommit.signer && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          disabled={trusting}
                          onClick={() => void handleTrustSigner(selectedCommit.signer!)}
                        >
                          <KeyRound size={12} /> Trust Demo Key
                        </button>
                      )}
                  </div>
                </div>
              </div>

              {selectedCommit.git_provenance && (
                <div className="banner banner-info">
                  <div>
                    <strong>Git Provenance:</strong>{' '}
                    <span className="mono">
                      {selectedCommit.git_provenance.branch}@
                      {shortSha(selectedCommit.git_provenance.commit_sha, 10)}
                    </span>{' '}
                    — {selectedCommit.git_provenance.message}
                  </div>
                </div>
              )}

              {selectedCommit.entrypoint_preview && (
                <div>
                  <div className="form-label">Entrypoint Code</div>
                  <pre className="code-block">{selectedCommit.entrypoint_preview}</pre>
                </div>
              )}

              {selectedCommit.manifest && (
                <div>
                  <div className="form-label">Puffin Manifest</div>
                  <pre className="code-block">
                    {JSON.stringify(selectedCommit.manifest, null, 2)}
                  </pre>
                </div>
              )}

              <div>
                <div className="form-label">Snapshot Summary Properties</div>
                <pre className="code-block">
                  {JSON.stringify(selectedCommit.summary, null, 2)}
                </pre>
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
