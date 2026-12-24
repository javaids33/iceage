import React, { useCallback, useEffect, useState } from 'react';
import { Bot, CheckCircle2, Eye, Layers, PauseCircle, PlayCircle, RefreshCw, ShieldAlert } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { ExplainResult, WatchCard, WatchDetail, WatchedTable, WatchFinding, WatchVerdict, WatchView } from '../api/types';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface UpstreamWatchTabProps {
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

/** Partner commits the playground can simulate (crates/iceage-playground/src/upstream.rs). */
const PLAY_COMMITS: Array<{ kind: string; label: string; hint: string }> = [
  { kind: 'normal', label: 'Normal day', hint: 'about 1,000 rows, same shape' },
  { kind: 'rename', label: 'Rename amount', hint: 'amount -> amount_usd' },
  { kind: 'cents', label: 'Amounts in cents', hint: 'same column, x100' },
  { kind: 'new_currency', label: 'New currency ZAR', hint: 'a value never seen' },
  { kind: 'duplicates', label: 'Duplicate rows', hint: 'one row per event' },
  { kind: 'add_column', label: 'Add a column', hint: 'harmless' },
  { kind: 'rewind', label: 'Roll back', hint: 'main moves backwards' },
  { kind: 'expire', label: 'Expire snapshots', hint: 'old snapshots deleted' },
];

const STATUS_PILL: Record<string, string> = {
  watching: 'pill pill-green',
  held: 'pill pill-red',
  paused: 'pill pill-muted',
};

function FindingList({ title, items, tone }: { title: string; items: WatchFinding[]; tone: string }) {
  if (!items?.length) return null;
  return (
    <div style={{ marginTop: 4 }}>
      {items.map((f, i) => (
        <div key={i} className="text-sm" style={{ display: 'flex', gap: 6, alignItems: 'baseline' }}>
          <span className={`pill ${tone}`} style={{ minWidth: 54, textAlign: 'center' }}>
            {title} {f.rule}
          </span>
          <span>{f.what}</span>
        </div>
      ))}
    </div>
  );
}

function VerdictRow({ v }: { v: WatchVerdict }) {
  const f = v.findings_json ?? { facts: [], signals: [], blind: [], info: [], notes: [] };
  return (
    <div
      data-tour="watch-verdict"
      data-decision={v.decision}
      data-op={v.operation ?? ''}
      style={{ borderTop: '1px solid var(--border)', padding: '8px 0' }}
    >
      <div style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
        <span className={v.decision === 'HOLD' ? 'pill pill-red' : 'pill pill-green'}>{v.decision}</span>
        <span className="mono text-sm">{shortSha(v.snapshot_id, 12)}</span>
        <span className="text-sm text-muted">{v.operation ?? '?'}</span>
        <span className="text-sm text-muted">{formatTimestamp(v.committed_at_ms)}</span>
        {v.manifest_bytes > 0 && (
          <span className="text-sm text-muted">
            {(v.manifest_bytes / 1024).toFixed(1)} KB of manifests, {v.judge_ms} ms
          </span>
        )}
        {v.accepted_by && <span className="pill pill-blue">accepted by {v.accepted_by}</span>}
      </div>
      <FindingList title="fact" items={f.facts} tone="pill-red" />
      <FindingList title="signal" items={f.signals} tone="pill-yellow" />
      <FindingList title="blind" items={f.blind} tone="pill-purple" />
      <FindingList title="info" items={f.info} tone="pill-muted" />
      {(f.notes ?? []).map((n, i) => (
        <div key={i} className="text-sm text-muted">
          {n}
        </div>
      ))}
    </div>
  );
}

export const UpstreamWatchTab: React.FC<UpstreamWatchTabProps> = ({ notify }) => {
  const [watches, setWatches] = useState<WatchedTable[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<WatchDetail | null>(null);
  const [card, setCard] = useState<WatchCard | null>(null);
  const [showCard, setShowCard] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const list = await api.listWatches();
      setWatches(list);
      const id = selectedId && list.some((w) => w.id === selectedId) ? selectedId : list[0]?.id ?? null;
      setSelectedId(id);
      if (id) {
        const [d, c] = await Promise.all([api.getWatch(id), api.getWatchCard(id)]);
        setDetail(d);
        setCard(c);
      } else {
        setDetail(null);
        setCard(null);
      }
    } catch (e) {
      notify('error', 'Could not load watched tables', errorMessage(e));
    }
  }, [selectedId, notify]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    const t = window.setInterval(() => void load(), 5000);
    return () => window.clearInterval(t);
  }, [load]);

  async function act(name: string, fn: () => Promise<unknown>, ok: string) {
    setBusy(name);
    try {
      await fn();
      notify('ok', ok);
      await load();
    } catch (e) {
      notify('error', `${name} failed`, errorMessage(e));
    } finally {
      setBusy(null);
    }
  }

  async function partnerCommit(kind: string) {
    setBusy(kind);
    try {
      const res = await fetchPlay('/api/playground/upstream/commit', { kind });
      notify('info', 'The partner committed', String((res as { what?: string }).what ?? kind));
      await load();
    } catch (e) {
      notify('error', 'Partner commit failed', errorMessage(e));
    } finally {
      setBusy(null);
    }
  }

  const w = detail?.watched_table;
  const verdicts = detail?.verdicts ?? [];
  const heldOpen = verdicts
    .filter((v) => v.decision === 'HOLD' && !v.accepted_by)
    .sort((a, b) => a.committed_at_ms - b.committed_at_ms);
  const openHolds = heldOpen.length;
  // Accept one judged snapshot at a time, oldest first: the server refuses a snapshot it has not
  // judged, and a later hold stays held.
  const nextHeld = heldOpen[0];

  return (
    <div data-tour="watch-page">
      <div className="panel" style={{ marginBottom: 16 }}>
        <div className="panel-body text-sm">
          <strong>Upstream watch.</strong> Tables in someone else's catalog, judged from Iceberg metadata only (manifest
          lists and manifests, never a data file). Each new snapshot gets a verdict. <em>Facts</em> are certain from the
          metadata, <em>signals</em> are statistical, <em>blind</em> marks what the metadata cannot show. Any of them
          holds the pin your consumers read; only a human can accept a held snapshot. Agents read the card to explain.
        </div>
      </div>

      {__ICEAGE_PLAY__ && (
        <div className="panel" style={{ marginBottom: 16 }} data-tour="watch-partner">
          <div className="panel-header">
            <strong>The partner's Spark job (simulated)</strong>
            <span className="text-sm text-muted">
              {' '}
              commits to sales.payments in Partner Co's catalog; you only see its metadata
            </span>
          </div>
          <div className="panel-body" style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
            {PLAY_COMMITS.map((c) => (
              <button
                key={c.kind}
                className="btn btn-sm"
                data-tour="watch-partner-commit"
                data-kind={c.kind}
                disabled={busy !== null}
                title={c.hint}
                onClick={() => void partnerCommit(c.kind)}
              >
                {c.label}
              </button>
            ))}
          </div>
        </div>
      )}

      <div className="split-main-side" style={{ gridTemplateColumns: '300px minmax(0, 1fr)' }}>
        <div className="panel" data-tour="watch-list">
          <div className="panel-header">
            <Eye size={14} /> <strong>Watched tables</strong>
          </div>
          <div className="panel-body">
            {watches.length === 0 && (
              <div className="empty-state text-sm">
                Nothing watched yet. Register a table with POST /api/watched-tables (catalog, table and the columns
                you read).
              </div>
            )}
            {watches.map((x) => (
              <button
                key={x.id}
                className="btn"
                data-tour="watch-item"
                data-fqn={x.table_fqn}
                style={{
                  width: '100%',
                  textAlign: 'left',
                  marginBottom: 6,
                  display: 'block',
                  outline: x.id === selectedId ? '2px solid var(--accent-blue)' : undefined,
                }}
                onClick={() => setSelectedId(x.id)}
              >
                <div className="mono text-sm">{x.table_fqn}</div>
                <div className="text-sm text-muted">
                  <span className={STATUS_PILL[x.status] ?? 'pill pill-muted'}>{x.status}</span> catalog {x.catalog_id}
                </div>
              </button>
            ))}
          </div>
        </div>

        {w && (
          <div>
            <div className="panel" style={{ marginBottom: 16 }} data-tour="watch-detail" data-status={w.status}>
              <div className="panel-header" style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap' }}>
                <strong className="mono">{w.table_fqn}</strong>
                <span className={STATUS_PILL[w.status] ?? 'pill pill-muted'} data-tour="watch-status">
                  {w.status}
                </span>
                <span style={{ flex: 1 }} />
                <button
                  className="btn btn-sm"
                  disabled={busy !== null}
                  data-tour="watch-check"
                  onClick={() => void act('Check', () => api.checkWatch(w.id), 'Checked')}
                >
                  <RefreshCw size={13} /> Check now
                </button>
                {w.status === 'paused' ? (
                  <button
                    className="btn btn-sm"
                    disabled={busy !== null}
                    onClick={() => void act('Resume', () => api.setWatchStatus(w.id, 'watching'), 'Resumed')}
                  >
                    <PlayCircle size={13} /> Resume
                  </button>
                ) : (
                  <button
                    className="btn btn-sm"
                    disabled={busy !== null}
                    onClick={() => void act('Pause', () => api.setWatchStatus(w.id, 'paused'), 'Paused')}
                  >
                    <PauseCircle size={13} /> Pause
                  </button>
                )}
                <button
                  className="btn btn-primary btn-sm"
                  disabled={busy !== null || !nextHeld}
                  data-tour="watch-accept"
                  title="Human only: agent tokens are refused. Accepts the oldest held snapshot; later holds stay held."
                  onClick={() =>
                    nextHeld &&
                    void act(
                      'Accept',
                      () => api.acceptWatch(w.id, String(nextHeld.snapshot_id)),
                      `Accepted: the pin moved to snapshot ${shortSha(String(nextHeld.snapshot_id), 12)}`,
                    )
                  }
                >
                  <CheckCircle2 size={13} />{' '}
                  {nextHeld
                    ? `Accept held snapshot ${shortSha(String(nextHeld.snapshot_id), 8)}`
                    : 'Accept held snapshot'}
                </button>
              </div>
              <div className="panel-body">
                <dl className="kv-grid">
                  <dt>pin (what consumers read)</dt>
                  <dd className="mono" data-tour="watch-pin">
                    {w.pinned_snapshot_id ?? 'none yet'}
                  </dd>
                  <dt>latest snapshot seen</dt>
                  <dd className="mono">{w.last_seen_snapshot_id ?? 'none'}</dd>
                  <dt>open holds</dt>
                  <dd>{openHolds}</dd>
                  <dt>columns you read</dt>
                  <dd className="mono text-sm">
                    {(w.contract_json.used_columns ?? []).join(', ') || 'all'}
                    {w.contract_json.key ? `  (key ${w.contract_json.key})` : ''}
                  </dd>
                  <dt>last checked</dt>
                  <dd>{w.last_checked_at ? formatTimestamp(w.last_checked_at) : 'never'}</dd>
                  {w.last_error && (
                    <>
                      <dt>last error</dt>
                      <dd className="text-sm" style={{ color: 'var(--accent-red)' }}>
                        {w.last_error}
                      </dd>
                    </>
                  )}
                </dl>
                {w.status === 'held' && (
                  <div className="text-sm" style={{ marginTop: 8, display: 'flex', gap: 6 }}>
                    <ShieldAlert size={14} /> The pin is held. Consumers keep reading{' '}
                    <span className="mono">{shortSha(w.pinned_snapshot_id ?? '', 12)}</span> until a person accepts a
                    newer snapshot or the partner fixes the table.
                  </div>
                )}
                {w.status === 'held' && !__ICEAGE_PLAY__ && <ExplainHoldBox key={w.id} watchId={w.id} />}
              </div>
            </div>

            {(detail?.views ?? []).map((v) => (
              <PinnedViewPanel
                key={v.id}
                view={v}
                held={w.status === 'held'}
                onDelete={
                  __ICEAGE_PLAY__
                    ? undefined
                    : () => void act('Remove view', () => api.deleteWatchView(w.id, v.id), 'Pinned view removed')
                }
              />
            ))}
            {!__ICEAGE_PLAY__ && (
              <PublishViewForm
                busy={busy !== null}
                onPublish={(body) =>
                  void act('Publish view', () => api.createWatchView(w.id, body), 'Pinned view published')
                }
              />
            )}

            <div className="panel" style={{ marginBottom: 16 }} data-tour="watch-card">
              <div className="panel-header" style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
                <Bot size={14} /> <strong>The table card: what an agent reads</strong>
                <span style={{ flex: 1 }} />
                <button className="btn btn-sm" data-tour="watch-card-toggle" onClick={() => setShowCard((s) => !s)}>
                  {showCard ? 'Hide' : 'Show'} card JSON
                </button>
              </div>
              <div className="panel-body text-sm">
                The card is built from IceAge's own records (no catalog call, no data read): schema with field ids, the
                columns you read, the learned baseline and the last verdicts. An agent uses it to explain a hold in
                plain words. It cannot accept one.
                {card && (
                  <div style={{ marginTop: 8 }}>
                    <strong>What the metadata cannot show:</strong>
                    <ul style={{ margin: '4px 0 0 18px' }}>
                      {(card.cannot_see ?? []).map((c, i) => (
                        <li key={i}>{c}</li>
                      ))}
                    </ul>
                  </div>
                )}
                {showCard && card && (
                  <pre className="mono" style={{ maxHeight: 360, overflow: 'auto', fontSize: 11.5, marginTop: 8 }}>
                    {JSON.stringify(card, null, 2)}
                  </pre>
                )}
              </div>
            </div>

            <div className="panel" data-tour="watch-verdicts">
              <div className="panel-header">
                <strong>Verdicts</strong> <span className="text-sm text-muted">newest first</span>
              </div>
              <div className="panel-body">
                {verdicts.length === 0 && (
                  <div className="text-sm text-muted">No new snapshot since the watch started.</div>
                )}
                {verdicts.map((v) => (
                  <VerdictRow key={v.id} v={v} />
                ))}
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
};

/** Playground-only call that is not part of the product API (the simulated partner). */
async function fetchPlay(path: string, body: unknown): Promise<unknown> {
  const { demoFetch } = await import('../demo/transport');
  const res = await demoFetch(path, {
    method: 'POST',
    body: JSON.stringify(body),
    headers: { 'Content-Type': 'application/json' },
  });
  const text = await res.text();
  if (!res.ok) throw new Error(text || `HTTP ${res.status}`);
  window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path, method: 'POST' } }));
  return text ? JSON.parse(text) : null;
}

const money = (n: number | null | undefined) =>
  n == null ? 'n/a' : n.toLocaleString(undefined, { maximumFractionDigits: 2 });

/** Experimental: a model explains the hold the rules made. It cannot change or release it. */
function ExplainHoldBox({ watchId }: { watchId: string }) {
  const [result, setResult] = useState<ExplainResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function explain(refresh: boolean) {
    setBusy(true);
    setError(null);
    try {
      setResult(await api.explainWatch(watchId, refresh));
    } catch (err) {
      setError(describeApiError(err));
    } finally {
      setBusy(false);
    }
  }

  const e = result?.explanation;
  return (
    <div className="stack-sm" style={{ marginTop: 10 }} data-testid="explain-hold">
      <div className="flex-row">
        <button className="btn btn-sm" disabled={busy} onClick={() => void explain(false)}>
          <Bot size={13} /> {busy ? 'Asking the agent…' : 'Explain this hold'}
        </button>
        <span className="pill pill-yellow">experimental</span>
        {result && (
          <span className="text-muted text-sm">
            {result.cached ? 'saved answer' : 'new answer'} · {result.run.model} ·{' '}
            {(result.run.input_tokens + result.run.output_tokens).toLocaleString()} tokens
            {result.cached ? '' : ` · ${(result.run.duration_ms / 1000).toFixed(1)} s`}
          </span>
        )}
        {result && (
          <button className="btn btn-sm" disabled={busy} onClick={() => void explain(true)}>
            Ask again
          </button>
        )}
      </div>
      {error && <div className="text-sm text-muted">{error}</div>}
      {e && (
        <div className="text-sm stack-sm" style={{ borderLeft: '3px solid var(--border)', paddingLeft: 10 }}>
          <strong>{e.headline}</strong>
          {e.what_changed.length > 0 && (
            <ul style={{ margin: 0, paddingLeft: 18 }}>
              {e.what_changed.map((x) => (
                <li key={x}>{x}</li>
              ))}
            </ul>
          )}
          {e.why_it_matters && <div>{e.why_it_matters}</div>}
          {e.ask_the_producer.length > 0 && (
            <div>
              <span className="text-muted">Ask the producer:</span> {e.ask_the_producer.join(' ')}
            </div>
          )}
          {e.blind_spots.length > 0 && (
            <div className="text-muted">What the metadata cannot show: {e.blind_spots.join(' ')}</div>
          )}
          {e.next_steps.length > 0 && (
            <div>
              <span className="text-muted">Next:</span> {e.next_steps.join(' ')}
            </div>
          )}
          <div className="text-muted">
            The hold was decided by {result?.verdict.decided_by}; this text was written by a model from those findings.
          </div>
        </div>
      )}
    </div>
  );
}

/** A view kept at the pin: readers of the view (dashboards, other views) never see a held snapshot. */
function PinnedViewPanel({ view, held, onDelete }: { view: WatchView; held: boolean; onDelete?: () => void }) {
  const pin = view.published_snapshot_id;
  const differs =
    view.reads && view.table_now && view.reads.snapshot_id !== view.table_now.snapshot_id;
  return (
    <div className="panel" style={{ marginBottom: 16 }} data-tour="watch-view">
      <div className="panel-header" style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
        <Layers size={14} /> <strong>Pinned view</strong>
        <span className="mono text-sm">
          {view.catalog_id}.{view.view_fqn}
        </span>
        <span style={{ flex: 1 }} />
        {onDelete && (
          <button className="btn btn-sm" onClick={onDelete} title="Stop publishing and drop the view">
            Remove
          </button>
        )}
      </div>
      <div className="panel-body">
        <div className="text-sm text-muted" style={{ marginBottom: 8 }}>
          An Iceberg view in your own catalog. IceAge re-points it only when the pin moves, so dashboards and
          views built on it never read a snapshot the watch holds.
        </div>
        <pre className="mono text-sm" data-tour="watch-view-sql" style={{ margin: '0 0 10px', whiteSpace: 'pre-wrap' }}>
          {`SELECT * FROM ${view.source_ref} VERSION AS OF ${pin ?? '…'}`}
        </pre>
        {view.last_error && (
          <div className="text-sm" style={{ color: 'var(--accent-red)', marginBottom: 8 }}>
            Not re-pointed: {view.last_error}
          </div>
        )}
        {view.reads && (
          <table className="table text-sm" data-tour="watch-view-reads" style={{ marginBottom: 10 }}>
            <thead>
              <tr>
                <th>reading</th>
                <th>snapshot</th>
                <th>rows</th>
                <th>largest amount</th>
              </tr>
            </thead>
            <tbody>
              <tr>
                <td>the pinned view</td>
                <td className="mono">{shortSha(view.reads.snapshot_id, 12)}</td>
                <td>{money(view.reads.rows)}</td>
                <td>{money(view.reads.max_amount)}</td>
              </tr>
              {view.table_now && (
                <tr style={differs && held ? { color: 'var(--accent-red)' } : undefined}>
                  <td>the partner&apos;s table, latest</td>
                  <td className="mono">{shortSha(view.table_now.snapshot_id, 12)}</td>
                  <td>{money(view.table_now.rows)}</td>
                  <td>{money(view.table_now.max_amount)}</td>
                </tr>
              )}
            </tbody>
          </table>
        )}
        {view.versions && view.versions.length > 0 && (
          <details>
            <summary className="text-sm">View versions: each one is a pin move</summary>
            <ul className="text-sm mono" style={{ margin: '6px 0 0', paddingLeft: 18 }}>
              {view.versions.map((x) => (
                <li key={x.version}>
                  v{x.version} reads {x.pin} · {formatTimestamp(x.at)}
                </li>
              ))}
            </ul>
          </details>
        )}
      </div>
    </div>
  );
}

/** Publish a pinned view (server only). */
function PublishViewForm({
  busy,
  onPublish,
}: {
  busy: boolean;
  onPublish: (body: { catalog_id: string; view_fqn: string; source_ref?: string }) => void;
}) {
  const [catalogId, setCatalogId] = useState('');
  const [viewFqn, setViewFqn] = useState('');
  const [sourceRef, setSourceRef] = useState('');
  return (
    <div className="panel" style={{ marginBottom: 16 }}>
      <div className="panel-header" style={{ display: 'flex', gap: 8, alignItems: 'center' }}>
        <Layers size={14} /> <strong>Publish a pinned view</strong>
      </div>
      <div className="panel-body form-grid">
        <div className="text-sm text-muted">
          IceAge writes an Iceberg view to a catalog you manage (never a watch-only one) and keeps it at the pin. Point
          dashboards and your own views at it instead of the partner&apos;s table.
        </div>
        <div className="grid-2">
          <div>
            <label className="form-label">Catalog for the view</label>
            <input className="input mono" value={catalogId} onChange={(e) => setCatalogId(e.target.value)} />
          </div>
          <div>
            <label className="form-label">View name (namespace.view)</label>
            <input
              className="input mono"
              placeholder="partner.payments_pinned"
              value={viewFqn}
              onChange={(e) => setViewFqn(e.target.value)}
            />
          </div>
        </div>
        <div>
          <label className="form-label">The watched table as your engine names it (if the view is in another catalog)</label>
          <input
            className="input mono"
            placeholder="partner.sales.payments"
            value={sourceRef}
            onChange={(e) => setSourceRef(e.target.value)}
          />
        </div>
        <div>
          <button
            className="btn btn-primary btn-sm"
            disabled={busy || !catalogId.trim() || !viewFqn.trim()}
            onClick={() =>
              onPublish({
                catalog_id: catalogId.trim(),
                view_fqn: viewFqn.trim(),
                ...(sourceRef.trim() ? { source_ref: sourceRef.trim() } : {}),
              })
            }
          >
            Publish view
          </button>
        </div>
      </div>
    </div>
  );
}
