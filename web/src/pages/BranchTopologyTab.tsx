import React, { useEffect, useMemo, useState } from 'react';
import { GitBranch, GitMerge, RefreshCw, Tag, Trash2 } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { PullRequest, ReleaseChannel, TableDetailResponse, TreeNamespace } from '../api/types';
import { BranchTopologySvg, TopologyLegend } from '../components/BranchTopologySvg';
import { buildTopology, roleColor, roleLabel, type RefInfo, type TopologyModel } from '../components/branchModel';
import { EmptyState, LoadingState } from '../components/StateViews';
import { useConfirm } from '../components/ConfirmDialog';
import { codeStatusBadge, formatTimestamp, plural, shortSha } from '../utils/format';
import { isTerminalPr, prStatusLabel } from '../utils/prStatus';

interface BranchTopologyTabProps {
  catalogId: string;
  namespaces: TreeNamespace[];
  selectedFqn: string | null;
  onSelectFqn: (fqn: string) => void;
  tableDetail: TableDetailResponse | null;
  detailLoading: boolean;
  prs: PullRequest[];
  channels: ReleaseChannel[];
  onRefresh: () => Promise<void>;
  onOpenPr: (prId: string) => void;
  onOpenChannels: () => void;
  onSeedDemo: () => Promise<void>;
  seeding: boolean;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

function Snap({ id }: { id: string | null | undefined }) {
  if (!id) return <code>—</code>;
  return <code title={id}>{shortSha(id, 12)}</code>;
}


/** Plain-English explanation of a ref's state for data engineers. */
const RefExplanation: React.FC<{
  ref_: RefInfo;
  model: TopologyModel;
  fqn: string;
  channels: ReleaseChannel[];
}> = ({ ref_: r, model, fqn, channels }) => {
  const mainRef = model.refs.find((x) => x.name === 'main');
  const tipNode = model.nodes.get(r.snapshotId);
  const tipVer = tipNode?.manifest?.version ?? tipNode?.summary?.['table-code.version'];
  const tipRows = tipNode?.summary?.['total-records'];
  const linkedChannels = channels.filter(
    (c) => c.iceberg_ref === r.name || (r.name === 'main' && c.channel_tier === 'CURRENT' && c.logical_asset === fqn)
  );
  const others = model.refs.filter((x) => x.kind === 'branch' && x.name !== 'main');

  const readSql =
    r.kind === 'tag'
      ? `SELECT * FROM ${fqn} VERSION AS OF '${r.name}';`
      : r.name === 'main'
        ? `SELECT * FROM ${fqn};  -- reads main`
        : `SELECT * FROM ${fqn} VERSION AS OF '${r.name}';\n-- or: SELECT * FROM ${fqn}.branch_${r.name};`;

  const paragraphs: React.ReactNode[] = [];

  paragraphs.push(
    <p key="tip">
      <strong>{r.name}</strong> is {r.kind === 'tag' ? 'a tag' : 'a branch'} pointing at snapshot <Snap id={r.snapshotId} />
      {tipNode && (
        <>
          {' '}
          ({tipNode.operation}
          {tipVer ? `, code v${tipVer}` : ''}
          {tipRows ? `, ${tipRows} rows` : ''}, {formatTimestamp(tipNode.timestamp_ms)})
        </>
      )}
      .
    </p>
  );

  if (r.name === 'main') {
    const ahead = others.filter((o) => o.ahead > 0);
    paragraphs.push(
      <p key="main">
        This is the production ref: any reader that does not name a branch or tag reads this snapshot. Its history holds{' '}
        {plural(model.mainChain.length, 'snapshot')}.{' '}
        {ahead.length > 0 ? (
          <>
            {plural(ahead.length, 'branch')} {ahead.length === 1 ? 'has' : 'have'} work not yet on main:{' '}
            {ahead.map((o, i) => (
              <span key={o.name}>
                {i > 0 ? ', ' : ''}
                <code>{o.name}</code> (+{o.ahead}
                {o.pr ? `, PR #${o.pr.number} ${prStatusLabel(o.pr.status).toLowerCase()}` : ''})
              </span>
            ))}
            .
          </>
        ) : (
          'No branch has unmerged snapshots.'
        )}
      </p>
    );
  } else if (r.kind === 'tag') {
    paragraphs.push(
      <p key="tag">
        Tags never move. Use this one to reproduce or audit exactly what readers saw at release time.{' '}
        {r.containedInMain
          ? `It sits on main's history; main has moved ${plural(r.behind, 'snapshot')} past it.`
          : 'Its snapshot is not on main’s history.'}
      </p>
    );
  } else if (r.role === 'lts') {
    paragraphs.push(
      <p key="lts">
        This is a long-term-support branch. Dashboards that do not want to migrate keep reading it while main moves on.{' '}
        {r.containedInMain
          ? `It is pinned on main's history at ${shortSha(r.forkPoint, 12)}; main is ${plural(r.behind, 'snapshot')} ahead.`
          : `It has ${plural(r.ahead, 'snapshot')} of its own (backports) since it forked from main at ${shortSha(
              r.forkPoint,
              12
            )}.`}{' '}
        Backports refresh this ref without touching main.
      </p>
    );
  } else if (r.containedInMain) {
    paragraphs.push(
      <p key="contained">
        Everything on this branch is already in main’s history.{' '}
        {r.pr?.status === 'MERGED'
          ? `PR #${r.pr.number} merged it by fast-forwarding main.`
          : 'It has no new snapshots.'}{' '}
        {r.behind > 0 && `Main has moved ${plural(r.behind, 'snapshot')} past it.`} It is safe to drop.
      </p>
    );
  } else {
    paragraphs.push(
      <p key="branch">
        It forked from main at <Snap id={r.forkPoint} /> and is <strong>{plural(r.ahead, 'snapshot')} ahead</strong>
        {r.behind > 0 ? (
          <>
            {' '}
            and <strong>{r.behind} behind</strong>
          </>
        ) : null}{' '}
        of main. Readers of main do not see these snapshots.
      </p>
    );
    if (r.quarantined) {
      const violations = r.pr?.diff_summary?.guardrail_verdict?.violations ?? [];
      paragraphs.push(
        <p key="q" style={{ color: 'var(--accent-red)' }}>
          This branch is <strong>quarantined</strong>
          {r.pr ? ` — PR #${r.pr.number} is ${prStatusLabel(r.pr.status).toLowerCase()}` : ''}
          {violations.length > 0 ? `: ${violations.join('; ')}` : ' because a gate or guardrail failed'}. Its data stays isolated
          on the branch, so main and LTS readers are not affected. Push a fix and re-check, or drop the branch.
        </p>
      );
    } else if (r.fastForwardable) {
      paragraphs.push(
        <p key="ff">
          Main has not moved since the fork, so merging is a <strong>fast-forward</strong>: main’s pointer moves from{' '}
          <Snap id={model.mainTip} /> to <Snap id={r.snapshotId} />. No data files are rewritten, and the previous main
          snapshot stays available for time travel and rollback.
          {r.pr && ` PR #${r.pr.number} is ${prStatusLabel(r.pr.status).toLowerCase()}${r.pr.approvals?.length ? ` with ${plural(r.pr.approvals.length, 'approval')}` : ''}.`}
        </p>
      );
    } else if (r.behind > 0) {
      paragraphs.push(
        <p key="div">
          Main has moved {plural(r.behind, 'snapshot')} since this branch forked, so it can no longer be fast-forwarded.
          {r.pr ? ' Update the PR branch (or re-run its checks) to rebuild it on top of the current main.' : ''}
        </p>
      );
    }
  }

  if (linkedChannels.length > 0) {
    paragraphs.push(
      <p key="ch">
        Release channels served from this ref:{' '}
        {linkedChannels.map((c, i) => (
          <span key={c.id}>
            {i > 0 ? ', ' : ''}
            <code>{c.channel_name}</code> ({c.channel_tier}, {plural(c.consumers_on_lts + c.consumers_dual_reading, 'active reader')})
          </span>
        ))}
        .
      </p>
    );
  }

  return (
    <div className="explain-panel">
      {paragraphs}
      <div className="form-label" style={{ marginTop: 6 }}>
        Read this ref
      </div>
      <pre className="code-block" style={{ margin: 0, whiteSpace: 'pre-wrap', wordBreak: 'break-word' }}>
        {readSql}
      </pre>
      {mainRef && r.name !== 'main' && (
        <div className="text-muted text-sm" style={{ marginTop: 6 }}>
          Fork point <Snap id={r.forkPoint} /> · main tip <Snap id={model.mainTip} />
        </div>
      )}
    </div>
  );
};

export const BranchTopologyTab: React.FC<BranchTopologyTabProps> = ({
  catalogId,
  namespaces,
  selectedFqn,
  onSelectFqn,
  tableDetail,
  detailLoading,
  prs,
  channels,
  onRefresh,
  onOpenPr,
  onOpenChannels,
  onSeedDemo,
  seeding,
  notify,
}) => {
  const [selectedRef, setSelectedRef] = useState<string | null>('main');
  const [selectedSnap, setSelectedSnap] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [confirmEl, confirm] = useConfirm();

  const allTables = useMemo(
    () => namespaces.flatMap((ns) => ns.assets.filter((a) => a.asset_kind !== 'view')),
    [namespaces]
  );
  // Prefer tables that actually have more than one ref.
  const multiRef = allTables.filter((a) => (a.branches?.length ?? 0) > 1);

  const model = useMemo(() => {
    if (!tableDetail || !tableDetail.snapshots) return null;
    return buildTopology(
      tableDetail.snapshots,
      tableDetail.refs ?? [],
      tableDetail.branch_summaries,
      prs,
      tableDetail.fqn
    );
  }, [tableDetail, prs]);

  useEffect(() => {
    if (!model) return;
    if (!selectedRef || !model.refs.some((r) => r.name === selectedRef)) {
      setSelectedRef(model.refs.some((r) => r.name === 'main') ? 'main' : model.refs[0]?.name ?? null);
    }
  }, [model, selectedRef]);

  const ref = model?.refs.find((r) => r.name === selectedRef) ?? null;
  const snapNode = selectedSnap && model ? model.nodes.get(selectedSnap) : null;

  async function runBranchOp(kind: 'ff' | 'drop', r: RefInfo) {
    if (!tableDetail) return;
    const verb = kind === 'ff' ? 'Fast-forward main to' : 'Drop branch';
    const msg =
      kind === 'ff'
        ? `Fast-forward main on ${tableDetail.fqn} to ${r.name} (${shortSha(r.snapshotId, 12)})? This bypasses the PR flow; prefer merging the PR.`
        : `Drop branch ${r.name} on ${tableDetail.fqn}? Snapshots only reachable from it become unreferenced and may be expired.`;
    const ok = await confirm({
      title: kind === 'ff' ? `Fast-forward main → ${r.name}` : `Drop branch ${r.name}`,
      message: msg,
      confirmLabel: kind === 'ff' ? 'Fast-forward' : 'Drop branch',
      danger: kind === 'drop',
    });
    if (!ok) return;
    setBusy(`${kind}:${r.name}`);
    try {
      if (kind === 'ff') {
        const mainRef = tableDetail.refs?.find((x) => x.name === 'main');
        await api.fastForwardBranch(catalogId, tableDetail.fqn, r.name, mainRef ? String(mainRef.snapshot_id) : null);
      }
      else await api.dropBranch(catalogId, tableDetail.fqn, r.name);
      notify('ok', `${verb} ${r.name}`, tableDetail.fqn);
      await onRefresh();
    } catch (err) {
      notify('error', `${verb} failed`, describeApiError(err));
    } finally {
      setBusy(null);
    }
  }

  return (
    <div className="stack-md" data-testid="branch-topology-tab" data-tour="branch-topology">
      {confirmEl}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <GitBranch size={16} />
            <span>Branch Topology</span>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              Iceberg branches & tags as lanes · time flows left → right
            </span>
            {__ICEAGE_PLAY__ && (
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => window.dispatchEvent(new CustomEvent('iceage:play-open-history'))}
                data-testid="play-open-history"
              >
                See the whole catalog&apos;s history as a tree
              </button>
            )}
          </div>
          <div className="flex-row">
            <select
              className="select mono"
              style={{ width: 280 }}
              value={selectedFqn ?? ''}
              onChange={(e) => onSelectFqn(e.target.value)}
              aria-label="Table"
              data-testid="topology-table-select"
            >
              {allTables.length === 0 && <option value="">No tables discovered</option>}
              {multiRef.length > 0 && (
                <optgroup label="Tables with multiple refs">
                  {multiRef.map((a) => (
                    <option key={a.fqn} value={a.fqn}>
                      {a.fqn} ({a.branches?.length} refs)
                    </option>
                  ))}
                </optgroup>
              )}
              <optgroup label="All tables">
                {allTables.map((a) => (
                  <option key={`all-${a.fqn}`} value={a.fqn}>
                    {a.fqn}
                  </option>
                ))}
              </optgroup>
            </select>
            <button type="button" className="btn btn-sm" onClick={() => void onRefresh()} disabled={detailLoading}>
              <RefreshCw size={12} className={detailLoading ? 'spin' : ''} /> Refresh
            </button>
          </div>
        </div>

        {detailLoading && !model ? (
          <LoadingState label="Loading snapshot DAG…" />
        ) : allTables.length === 0 ? (
          <EmptyState
            title="No tables in this catalog yet."
            detail="Seed the multi-branch demo to create mart.orders_revenue with main, an LTS branch, a release tag, a feature branch and a quarantined hotfix."
            action={
              <button type="button" className="btn btn-primary btn-sm" disabled={seeding} onClick={() => void onSeedDemo()}>
                {seeding ? 'Seeding…' : 'Seed multi-branch demo'}
              </button>
            }
          />
        ) : !model ? (
          <EmptyState title="Select a table to see its branches and tags." />
        ) : model.ordered.length === 0 ? (
          <EmptyState title="This table has no snapshots yet." />
        ) : (
          <>
            {model.refs.length <= 1 && (
              <div className="banner banner-info" style={{ margin: 12 }}>
                <span>
                  This table only has <code className="inline-code">main</code>. Pick a table with multiple refs, or seed the
                  multi-branch demo (<code className="inline-code">mart.orders_revenue</code>).
                </span>
                <button type="button" className="btn btn-sm" disabled={seeding} onClick={() => void onSeedDemo()}>
                  {seeding ? 'Seeding…' : 'Seed demo'}
                </button>
              </div>
            )}
            <div style={{ padding: '8px 0' }}>
              <BranchTopologySvg
                model={model}
                selectedRef={selectedRef}
                selectedSnapshot={selectedSnap}
                onSelectRef={(n) => {
                  setSelectedRef(n);
                  setSelectedSnap(null);
                }}
                onSelectSnapshot={setSelectedSnap}
              />
            </div>
            <TopologyLegend />
          </>
        )}
      </div>

      {model && model.ordered.length > 0 && (
        <div className="split-main-side">
          <div className="panel">
            <div className="panel-header">
              <span>Refs on {tableDetail?.fqn}</span>
              <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
                ahead / behind are counted against main
              </span>
            </div>
            <div className="data-table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Ref</th>
                    <th>Role</th>
                    <th>Snapshot</th>
                    <th>vs main</th>
                    <th>State</th>
                    <th>PR</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {model.refs.map((r) => {
                    const state =
                      r.name === 'main'
                        ? { label: 'HEAD', tone: 'blue' }
                        : r.kind === 'tag'
                          ? { label: 'immutable', tone: 'muted' }
                          : r.quarantined
                            ? { label: 'quarantined', tone: 'red' }
                            : r.containedInMain
                              ? r.role === 'lts'
                                ? { label: 'pinned', tone: 'purple' }
                                : r.pr?.status === 'MERGED'
                                  ? { label: 'merged', tone: 'green' }
                                  : { label: 'in main', tone: 'muted' }
                              : r.fastForwardable
                                ? { label: 'fast-forwardable', tone: 'green' }
                                : { label: 'diverged', tone: 'yellow' };
                    return (
                      <tr
                        key={r.name}
                        onClick={() => setSelectedRef(r.name)}
                        style={{
                          cursor: 'pointer',
                          background: selectedRef === r.name ? 'var(--accent-blue-bg)' : undefined,
                        }}
                      >
                        <td className="mono">
                          {r.kind === 'tag' ? <Tag size={11} /> : <GitBranch size={11} />}{' '}
                          <span style={{ color: roleColor(r.quarantined ? 'quarantined' : r.role), fontWeight: 600 }}>
                            {r.name}
                          </span>
                        </td>
                        <td className="text-sm">
                          {roleLabel(r.role)}
                          {r.channelTier && <span className="pill pill-purple" style={{ marginLeft: 6 }}>{r.channelTier}</span>}
                        </td>
                        <td className="mono text-sm" title={r.snapshotId}>
                          {shortSha(r.snapshotId, 12)}
                        </td>
                        <td className="mono text-sm">
                          {r.name === 'main' ? '—' : `+${r.ahead} / −${r.behind}`}
                        </td>
                        <td>
                          <span className={`pill pill-${state.tone}`}>{state.label}</span>
                        </td>
                        <td>
                          {r.pr ? (
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={(e) => {
                                e.stopPropagation();
                                onOpenPr(r.pr!.id);
                              }}
                            >
                              #{r.pr.number} {prStatusLabel(r.pr.status)}
                            </button>
                          ) : (
                            <span className="text-muted text-sm">—</span>
                          )}
                        </td>
                        <td>
                          {r.kind === 'branch' && r.name !== 'main' && (
                            <div className="flex-row" style={{ gap: 4 }}>
                              {r.fastForwardable &&
                                !r.quarantined &&
                                !(r.pr && !isTerminalPr(r.pr)) && (
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  title="Break-glass: fast-forward main to this branch outside the PR flow (Admin only)"
                                  disabled={busy !== null}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    void runBranchOp('ff', r);
                                  }}
                                >
                                  <GitMerge size={11} />
                                </button>
                              )}
                              {r.role !== 'lts' && (
                                <button
                                  type="button"
                                  className="btn btn-sm"
                                  title="Drop branch (Approver)"
                                  disabled={busy !== null}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    void runBranchOp('drop', r);
                                  }}
                                >
                                  <Trash2 size={11} />
                                </button>
                              )}
                            </div>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>

          <div className="stack-md">
            <div className="panel">
              <div className="panel-header">
                <span>What is going on with {ref ? <code className="inline-code">{ref.name}</code> : 'this ref'}?</span>
                {channels.some((c) => c.iceberg_ref === ref?.name) && (
                  <button type="button" className="btn btn-sm" onClick={onOpenChannels}>
                    Channels
                  </button>
                )}
              </div>
              <div className="panel-body">
                {ref && tableDetail ? (
                  <RefExplanation ref_={ref} model={model} fqn={tableDetail.fqn} channels={channels} />
                ) : (
                  <div className="text-muted text-sm">Click a lane, a ref label or a row to explain it.</div>
                )}
              </div>
            </div>

            {snapNode && (
              <div className="panel">
                <div className="panel-header">
                  <span className="mono">snapshot {shortSha(String(snapNode.snapshot_id), 14)}</span>
                  <button type="button" className="btn btn-sm" onClick={() => setSelectedSnap(null)}>
                    Close
                  </button>
                </div>
                <div className="panel-body">
                  <dl className="kv-grid">
                    <dt>id</dt>
                    <dd className="mono">{String(snapNode.snapshot_id)}</dd>
                    <dt>parent</dt>
                    <dd className="mono">{snapNode.parent_snapshot_id ? String(snapNode.parent_snapshot_id) : '— (root)'}</dd>
                    <dt>operation</dt>
                    <dd>{snapNode.operation}</dd>
                    <dt>time</dt>
                    <dd>{formatTimestamp(snapNode.timestamp_ms)}</dd>
                    <dt>refs here</dt>
                    <dd className="mono">{snapNode.refs.length ? snapNode.refs.join(', ') : '—'}</dd>
                    <dt>lane</dt>
                    <dd className="mono">{model.laneOf.get(String(snapNode.snapshot_id))}</dd>
                    <dt>code</dt>
                    <dd>
                      <span className={`pill pill-${codeStatusBadge(snapNode.code_status).tone}`}>
                        {codeStatusBadge(snapNode.code_status).label}
                      </span>
                      {snapNode.manifest?.version && <span className="mono text-sm"> v{snapNode.manifest.version}</span>}
                    </dd>
                    <dt>rows</dt>
                    <dd>{snapNode.summary?.['total-records'] ?? '—'}</dd>
                    <dt>signer</dt>
                    <dd className="mono">{snapNode.signer ?? '—'}</dd>
                  </dl>
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
};
