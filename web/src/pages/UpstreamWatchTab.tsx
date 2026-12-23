import React, { useCallback, useEffect, useState } from 'react';
import { Bot, CheckCircle2, Eye, PauseCircle, PlayCircle, RefreshCw, ShieldAlert } from 'lucide-react';
import { api } from '../api/client';
import type { WatchCard, WatchDetail, WatchedTable, WatchFinding, WatchVerdict } from '../api/types';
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
  const openHolds = verdicts.filter((v) => v.decision === 'HOLD' && !v.accepted_by).length;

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
                  disabled={busy !== null || openHolds === 0}
                  data-tour="watch-accept"
                  title="Human only: agent tokens are refused"
                  onClick={() =>
                    void act('Accept', () => api.acceptWatch(w.id), 'Accepted: the pin moved to the current snapshot')
                  }
                >
                  <CheckCircle2 size={13} /> Accept current snapshot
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
              </div>
            </div>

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
