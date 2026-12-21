/**
 * The catalog's history as a tree over time: one lane per branch, time left to right, every
 * scheduled build, PR, merge, refusal, revert, LTS backport, tag and outside write as a point.
 * Reads `GET /api/playground/history` from this tab's engine. Play builds only.
 */
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { PLAY_CHANGED_EVENT, peek } from './engine';
import {
  CATEGORY_LABEL,
  CATEGORY_ORDER,
  categoryOf,
  dateTime,
  initials,
  involves,
  layoutHistory,
  shortDate,
  type Category,
  type HistoryEvent,
  type HistoryPerson,
  type HistoryResponse,
  type PlacedEvent,
} from './historyLayout';
import './history.css';

/** Ask the tree to select an event (used by the guided tours). */
export const HISTORY_SELECT_EVENT = 'iceage:play-history-select';
/** The tree's selection changed; `detail` is the selected event's kind, PR and lane, or null. */
export const HISTORY_SELECTED_EVENT = 'iceage:play-history-selected';
export interface HistorySelectRequest {
  kind: string;
  pr_number?: number;
  lane?: string;
  /** Only the visitor's own (live) events. */
  live?: boolean;
}

const SYSTEM: Record<string, { name: string; title: string; short: string }> = {
  scheduler: { name: 'Scheduler', title: 'IceAge scheduler (no person)', short: 'SCH' },
  spark: { name: 'Spark job', title: 'Another engine, outside IceAge', short: 'SPARK' },
};

/** The mark for a category, centred on (x, y). */
function Mark({ cat, x, y, big, hollow }: { cat: Category; x: number; y: number; big?: boolean; hollow?: boolean }) {
  const cls = `ph-mark ph-c-${cat}${hollow ? ' is-hollow' : ''}`;
  switch (cat) {
    case 'sched':
      return <circle className={cls} cx={x} cy={y} r={big ? 6 : 3.5} />;
    case 'merge':
      return <circle className={cls} cx={x} cy={y} r={7} />;
    case 'blocked':
      return <rect className={cls} x={x - 5.5} y={y - 5.5} width={11} height={11} rx={1.5} />;
    case 'revert':
      return <path className={cls} d={`M${x - 6.5},${y} L${x + 5},${y - 6.5} L${x + 5},${y + 6.5} Z`} />;
    case 'tag':
      return <path className={cls} d={`M${x},${y - 7} L${x + 7},${y} L${x},${y + 7} L${x - 7},${y} Z`} />;
    case 'external': {
      const r = 7;
      const pts = Array.from({ length: 6 }, (_, k) => {
        const a = (Math.PI / 3) * k;
        return `${(x + r * Math.cos(a)).toFixed(1)},${(y + r * Math.sin(a)).toFixed(1)}`;
      }).join(' ');
      return <polygon className={cls} points={pts} />;
    }
    case 'lts':
      return <path className={cls} d={`M${x},${y - 7} L${x + 7},${y + 5.5} L${x - 7},${y + 5.5} Z`} />;
    default:
      return <circle className={cls} cx={x} cy={y} r={hollow ? 5.5 : 4.5} />;
  }
}

function LegendSwatch({ cat }: { cat: Category }) {
  return (
    <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
      <Mark cat={cat} x={9} y={9} big={cat === 'sched'} />
    </svg>
  );
}

export const HistoryTree: React.FC<{ onClose: () => void }> = ({ onClose }) => {
  const [data, setData] = useState<HistoryResponse | null>(null);
  const [cursor, setCursor] = useState(-1);
  const [playing, setPlaying] = useState(false);
  const [selected, setSelected] = useState<number | null>(null);
  const [hover, setHover] = useState<number | null>(null);
  const [person, setPerson] = useState<string | null>(null);
  const [list, setList] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const lastLen = useRef(0);

  const load = useCallback(async () => {
    const res = await peek<HistoryResponse>('/api/playground/history');
    setData(res);
  }, []);

  useEffect(() => {
    void load();
    let t: number | null = null;
    const onChanged = () => {
      if (t !== null) window.clearTimeout(t);
      t = window.setTimeout(() => void load(), 200);
    };
    window.addEventListener(PLAY_CHANGED_EVENT, onChanged);
    return () => {
      window.removeEventListener(PLAY_CHANGED_EVENT, onChanged);
      if (t !== null) window.clearTimeout(t);
    };
  }, [load]);

  const events = useMemo(() => data?.events ?? [], [data]);
  const layout = useMemo(() => layoutHistory(events), [events]);
  const n = events.length;

  // Show everything at first; when new events arrive and the cursor was at the end, follow them.
  useEffect(() => {
    if (n === 0) return;
    setCursor((c) => (c < 0 || c >= lastLen.current - 1 ? n - 1 : Math.min(c, n - 1)));
    lastLen.current = n;
  }, [n]);

  const people = useMemo(() => {
    const map = new Map<string, { name: string; title: string; short: string }>();
    for (const p of data?.people ?? ([] as HistoryPerson[])) {
      map.set(p.subject, { name: p.display_name, title: p.title, short: initials(p.display_name) });
    }
    for (const ev of events) {
      if (!map.has(ev.actor)) {
        map.set(ev.actor, SYSTEM[ev.actor] ?? { name: ev.actor, title: '', short: initials(ev.actor) });
      }
    }
    return map;
  }, [data, events]);
  const nameOf = (s: string | undefined) => (s ? people.get(s)?.name ?? s : '');
  const firstName = (s: string) => nameOf(s).split(' ')[0];

  // Who appears in the history, people first, in identity order.
  const cast = useMemo(() => {
    const seen = new Set(events.flatMap((e) => [e.actor, e.author ?? '', ...(e.approvers ?? [])]).filter(Boolean));
    const ids = (data?.people ?? []).map((p) => p.subject).filter((s) => seen.has(s));
    for (const s of Object.keys(SYSTEM)) if (seen.has(s)) ids.push(s);
    return ids;
  }, [data, events]);

  // ---- replay -------------------------------------------------------------------------------
  useEffect(() => {
    if (!playing) return;
    if (cursor >= n - 1) {
      setPlaying(false);
      return;
    }
    const next = events[cursor + 1];
    const delay = next && categoryOf(next.kind) === 'sched' ? 110 : 420;
    const t = window.setTimeout(() => setCursor((c) => Math.min(c + 1, n - 1)), delay);
    return () => window.clearTimeout(t);
  }, [playing, cursor, n, events]);

  const ensureVisible = useCallback(
    (idx: number) => {
      const el = scrollRef.current;
      const p = layout.placed[idx];
      if (!el || !p) return;
      const left = el.scrollLeft;
      const w = el.clientWidth;
      if (p.x < left + 40 || p.x > left + w - 60) {
        el.scrollTo({ left: Math.max(0, p.x - w * 0.6), behavior: 'auto' });
      }
    },
    [layout],
  );

  useEffect(() => {
    if (playing && cursor >= 0) ensureVisible(cursor);
  }, [playing, cursor, ensureVisible]);

  // Start scrolled to the present, where the open PRs are.
  const scrolledOnce = useRef(false);
  useEffect(() => {
    if (scrolledOnce.current || n === 0 || !scrollRef.current) return;
    scrolledOnce.current = true;
    scrollRef.current.scrollLeft = scrollRef.current.scrollWidth;
  }, [n]);

  const replay = () => {
    if (playing) {
      setPlaying(false);
      return;
    }
    setSelected(null);
    if (cursor >= n - 1) {
      setCursor(0);
      if (scrollRef.current) scrollRef.current.scrollLeft = 0;
    }
    setPlaying(true);
  };

  const visible = (idx: number) => idx <= cursor;
  const shown = playing ? cursor : selected;
  const shownEv = shown !== null && shown >= 0 ? events[shown] : null;

  const select = (idx: number | null) => {
    setPlaying(false);
    setSelected(idx);
    if (idx !== null) ensureVisible(idx);
  };

  // Tell the guided tours what is selected, so a step can wait for the visitor to pick an event.
  useEffect(() => {
    const ev = selected !== null ? events[selected] : null;
    window.dispatchEvent(
      new CustomEvent(HISTORY_SELECTED_EVENT, {
        detail: ev ? { kind: ev.kind, pr_number: ev.pr_number ?? null, lane: ev.lane, live: !!ev.live } : null,
      }),
    );
  }, [selected, events]);

  // A tour can select an event: the first one matching kind (and PR number or lane, if given).
  const selectRef = useRef(select);
  selectRef.current = select;
  useEffect(() => {
    const onSelect = (e: Event) => {
      const m = (e as CustomEvent<HistorySelectRequest>).detail;
      if (!m) return;
      const idx = events.findIndex(
        (ev) =>
          ev.kind === m.kind &&
          (m.pr_number === undefined || ev.pr_number === m.pr_number) &&
          (m.lane === undefined || ev.lane === m.lane) &&
          (m.live === undefined || Boolean(ev.live) === m.live),
      );
      if (idx < 0) return;
      setList(false);
      setPerson(null);
      setCursor(n - 1);
      selectRef.current(idx);
    };
    window.addEventListener(HISTORY_SELECT_EVENT, onSelect);
    return () => window.removeEventListener(HISTORY_SELECT_EVENT, onSelect);
  }, [events, n]);

  const onKey = (e: React.KeyboardEvent) => {
    if (n === 0) return;
    const step = (dir: 1 | -1) => {
      let i = selected ?? (dir === 1 ? -1 : cursor + 1);
      do {
        i += dir;
      } while (i >= 0 && i <= cursor && e.shiftKey && categoryOf(events[i].kind) === 'sched');
      if (i >= 0 && i <= cursor) select(i);
    };
    if (e.key === 'ArrowRight') step(1);
    else if (e.key === 'ArrowLeft') step(-1);
    else if (e.key === 'Home') select(0);
    else if (e.key === 'End') select(cursor);
    else if (e.key === 'Escape') select(null);
    else return;
    e.preventDefault();
  };

  const dim = (ev: HistoryEvent) => person !== null && !involves(ev, person);

  if (!data) {
    return (
      <section className="ph-root" aria-busy="true">
        <p className="ph-muted">Loading the history…</p>
      </section>
    );
  }
  if (n === 0) {
    return (
      <section className="ph-root" aria-labelledby="ph-title">
        <div className="ph-head">
          <h2 id="ph-title">History over time</h2>
          <button type="button" className="ph-btn" onClick={onClose}>
            Hide
          </button>
        </div>
        <p className="ph-muted">The six-week history is in the Acme Corp scenario. Switch scenario to see it.</p>
      </section>
    );
  }

  const { placed, segments, mainY } = layout;
  const cursorX = placed[Math.max(0, cursor)]?.x ?? 0;
  const counts = {
    builds: events.filter((e, i) => visible(i) && e.kind === 'scheduled_build').length,
    prs: new Set(events.filter((e, i) => visible(i) && e.kind === 'pr_open').map((e) => e.pr_number)).size,
    merged: events.filter((e, i) => visible(i) && e.kind === 'pr_merge').length,
    refused: events.filter((e, i) => visible(i) && categoryOf(e.kind) === 'blocked').length,
  };
  const spanDays = Math.round(((events[n - 1].ts_ms ?? 0) - events[0].ts_ms) / 86_400_000);

  // Revert arcs: from the revert back to the event that wrote the snapshot it restored.
  const revertArcs = placed
    .filter((p) => p.ev.kind === 'revert' && visible(p.idx))
    .map((p) => {
      const t = p.ev.tables?.[0];
      let target: PlacedEvent | undefined;
      if (t?.snapshot_id) {
        for (let j = p.idx - 1; j >= 0; j--) {
          if ((events[j].tables ?? []).some((x) => x.fqn === t.fqn && x.snapshot_id === t.snapshot_id)) {
            target = placed[j];
            break;
          }
        }
      }
      return target ? { from: p, to: target } : null;
    })
    .filter((a): a is { from: PlacedEvent; to: PlacedEvent } => a !== null);

  const hoverEv = hover !== null ? placed[hover] : null;

  return (
    <section className="ph-root" aria-labelledby="ph-title" data-testid="play-history" data-tour="history-tree">
      <div className="ph-head">
        <div>
          <h2 id="ph-title">How Acme&apos;s catalog got here: {Math.round(spanDays / 7)} weeks as a tree</h2>
          <p className="ph-caption" data-testid="play-history-caption">
            {data.caption ??
              'A simulated history: fictional people and data, but every step ran through the same IceAge rules this playground runs.'}
          </p>
        </div>
        <button type="button" className="ph-btn" onClick={onClose} data-testid="play-history-hide">
          Hide
        </button>
      </div>

      <p className="ph-stats" aria-live="off">
        <span>
          <strong>{counts.builds}</strong> scheduled builds
        </span>
        <span>
          <strong>{counts.prs}</strong> pull requests
        </span>
        <span>
          <strong>{counts.merged}</strong> merged
        </span>
        <span>
          <strong>{counts.refused}</strong> blocked, refused or closed
        </span>
        <span>
          <strong>{cast.filter((s) => !SYSTEM[s]).length}</strong> people
        </span>
      </p>

      <div className="ph-people" role="group" aria-label="Highlight one person's part" data-tour="history-people">
        <button
          type="button"
          className={`ph-chip${person === null ? ' is-on' : ''}`}
          aria-pressed={person === null}
          onClick={() => setPerson(null)}
        >
          Everyone
        </button>
        {cast.map((s) => {
          const p = people.get(s);
          return (
            <button
              key={s}
              type="button"
              className={`ph-chip${person === s ? ' is-on' : ''}`}
              aria-pressed={person === s}
              title={p?.title}
              onClick={() => setPerson(person === s ? null : s)}
            >
              <span className="ph-avatar" aria-hidden="true">
                {p?.short}
              </span>
              {p?.name.split(' ')[0]}
              {p?.title && <span className="ph-chip-role"> · {p.title}</span>}
            </button>
          );
        })}
      </div>

      <div className="ph-controls" data-tour="history-replay">
        <button type="button" className="ph-btn ph-btn-primary" onClick={replay} data-testid="play-history-replay">
          {playing ? 'Pause' : cursor >= n - 1 ? 'Replay from the start' : 'Play'}
        </button>
        <button
          type="button"
          className="ph-btn"
          aria-label="Previous event"
          disabled={cursor <= 0}
          onClick={() => {
            setPlaying(false);
            setCursor((c) => Math.max(0, c - 1));
          }}
        >
          ◀
        </button>
        <button
          type="button"
          className="ph-btn"
          aria-label="Next event"
          disabled={cursor >= n - 1}
          onClick={() => {
            setPlaying(false);
            setCursor((c) => Math.min(n - 1, c + 1));
          }}
        >
          ▶
        </button>
        <label className="ph-scrub">
          <span className="ph-visually-hidden">History up to</span>
          <input
            type="range"
            min={0}
            max={n - 1}
            step={1}
            value={Math.max(0, cursor)}
            aria-valuetext={events[Math.max(0, cursor)] ? `${dateTime(events[Math.max(0, cursor)].ts_ms)}: ${events[Math.max(0, cursor)].title}` : undefined}
            onChange={(e) => {
              setPlaying(false);
              setCursor(Number(e.target.value));
            }}
            data-testid="play-history-scrubber"
          />
        </label>
        <span className="ph-when" aria-hidden="true">
          {events[Math.max(0, cursor)] ? shortDate(events[Math.max(0, cursor)].ts_ms) : ''}
          {cursor >= n - 1 ? ' (today)' : ''}
        </span>
        <button type="button" className="ph-btn" aria-pressed={list} onClick={() => setList((l) => !l)}>
          {list ? 'Show the tree' : 'Show as a list'}
        </button>
      </div>

      {!list && (
        <div
          className="ph-scroll"
          ref={scrollRef}
          tabIndex={0}
          role="group"
          aria-label="History tree. Left and right arrows move between events (hold Shift to skip scheduled builds); Home and End jump to the first and last."
          onKeyDown={onKey}
          data-testid="play-history-chart"
          data-tour="history-chart"
          data-tour-own-keys=""
        >
          <div className="ph-canvas" style={{ width: layout.width, height: layout.height }}>
            <svg width={layout.width} height={layout.height} role="img" aria-label="Branch lanes over time">
              {/* axis */}
              {layout.ticks.map((t) => (
                <g key={t.ms} className="ph-tick">
                  <line x1={t.x} x2={t.x} y1={18} y2={layout.height - 26} />
                  <text x={t.x + 3} y={layout.height - 10}>
                    {t.label}
                  </text>
                </g>
              ))}
              <text className="ph-lane-name ph-lane-main" x={10} y={mainY + 4}>
                main
              </text>
              <line className="ph-main" x1={placed[0].x} x2={cursor >= n - 1 ? layout.endX : cursorX} y1={mainY} y2={mainY} />

              {/* branches */}
              {segments
                .filter((s) => visible(s.startIdx))
                .map((s) => {
                  const lastIdx = Math.min(s.endIdx, cursor);
                  let lastVisible = s.startIdx;
                  for (let i = s.startIdx; i <= lastIdx; i++) if (events[i].lane === s.name) lastVisible = i;
                  const endX =
                    s.end === 'open' && cursor >= n - 1 ? s.endX : s.end === 'open' ? Math.max(cursorX, placed[lastVisible].x) : placed[lastVisible].x;
                  const fork = s.forkIdx !== null ? placed[s.forkIdx] : null;
                  const d = dim(events[s.startIdx]) && (person === null || !events.some((e, i) => i >= s.startIdx && i <= s.endIdx && e.lane === s.name && involves(e, person)));
                  return (
                    <g key={`${s.name}-${s.startIdx}`} className={`ph-branch${s.lts ? ' is-lts' : ''}${d ? ' is-dim' : ''}`}>
                      {fork && <path className="ph-edge" d={`M${fork.x - 20},${mainY} C${fork.x - 8},${mainY} ${fork.x - 10},${s.y} ${fork.x},${s.y}`} />}
                      <line className="ph-lane" x1={s.startX} x2={endX} y1={s.y} y2={s.y} />
                      <text className="ph-lane-name" x={s.startX + 10} y={s.y + 16}>
                        {s.name}
                      </text>
                    </g>
                  );
                })}

              {/* merges and backports */}
              {placed
                .filter((p) => visible(p.idx))
                .map((p) => {
                  if (p.ev.kind === 'pr_merge' && p.ev.from_lane) {
                    const seg = segments.find((s) => s.name === p.ev.from_lane && s.startIdx < p.idx && s.end === 'merged' && s.endX === p.x);
                    if (!seg) return null;
                    const from = placed[seg.endIdx];
                    return (
                      <path
                        key={`m${p.idx}`}
                        className={`ph-edge ph-edge-merge${dim(p.ev) ? ' is-dim' : ''}`}
                        d={`M${from.x},${seg.y} C${from.x + 12},${seg.y} ${p.x - 12},${mainY} ${p.x},${mainY}`}
                      />
                    );
                  }
                  if (p.ev.kind === 'backport') {
                    return (
                      <path
                        key={`b${p.idx}`}
                        className={`ph-edge ph-edge-lts${dim(p.ev) ? ' is-dim' : ''}`}
                        d={`M${p.x - 22},${mainY} C${p.x - 8},${mainY} ${p.x - 12},${p.y} ${p.x},${p.y}`}
                      />
                    );
                  }
                  return null;
                })}
              {revertArcs.map(({ from, to }) => (
                <path
                  key={`r${from.idx}`}
                  className={`ph-edge ph-edge-revert${dim(from.ev) ? ' is-dim' : ''}`}
                  d={`M${from.x},${mainY - 8} C${from.x - 10},${mainY - 46} ${to.x + 10},${mainY - 46} ${to.x},${mainY - 8}`}
                  markerEnd="url(#ph-arrow)"
                />
              ))}
              <defs>
                <marker id="ph-arrow" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                  <path className="ph-arrow" d="M0 0 L10 5 L0 10 Z" />
                </marker>
              </defs>

              {/* points */}
              {placed
                .filter((p) => visible(p.idx))
                .map((p) => {
                  const isSel = shown === p.idx;
                  const person_ = p.ev.actor !== 'scheduler' ? people.get(p.ev.actor) : undefined;
                  const chip = person_?.short;
                  const w = chip ? 8 + chip.length * 6 : 0;
                  return (
                    <g
                      key={p.idx}
                      data-tour="history-node"
                      data-kind={p.ev.kind}
                      data-pr={p.ev.pr_number ?? undefined}
                      data-lane={p.ev.lane}
                      data-live={p.ev.live ? 'true' : undefined}
                      className={`ph-node${dim(p.ev) ? ' is-dim' : ''}${isSel ? ' is-sel' : ''}${p.ev.live ? ' is-live' : ''}`}
                      onMouseEnter={() => setHover(p.idx)}
                      onMouseLeave={() => setHover((h) => (h === p.idx ? null : h))}
                      onClick={() => select(selected === p.idx ? null : p.idx)}
                    >
                      {isSel && <circle className="ph-sel-ring" cx={p.x} cy={p.y} r={11} />}
                      <Mark cat={p.cat} x={p.x} y={p.y} big={p.ev.kind === 'bootstrap'} hollow={p.ev.kind === 'pr_open' || p.ev.kind === 'pr_update'} />
                      {chip && (
                        <g className="ph-chip-svg" aria-hidden="true">
                          <rect x={p.x - w / 2} y={p.y - 25} width={w} height={13} rx={6.5} />
                          <text x={p.x} y={p.y - 15.5}>
                            {chip}
                          </text>
                        </g>
                      )}
                      <circle className="ph-hit" cx={p.x} cy={p.y - 6} r={13} />
                    </g>
                  );
                })}
            </svg>
            {hoverEv && !playing && (
              <div
                className="ph-tip"
                role="tooltip"
                style={{ left: Math.min(Math.max(8, hoverEv.x - 130), layout.width - 268), top: hoverEv.y + 16 }}
              >
                <strong>{hoverEv.ev.title}</strong>
                <span>
                  {dateTime(hoverEv.ev.ts_ms)} · {nameOf(hoverEv.ev.actor)}
                </span>
                <span className="ph-muted">Click for details</span>
              </div>
            )}
          </div>
        </div>
      )}

      {list && (
        <div className="ph-table-wrap">
          <table className="ph-table">
            <caption className="ph-visually-hidden">History events up to the scrubber position</caption>
            <thead>
              <tr>
                <th scope="col">When (UTC)</th>
                <th scope="col">Event</th>
                <th scope="col">Branch</th>
                <th scope="col">Who</th>
              </tr>
            </thead>
            <tbody>
              {events.map((ev, i) =>
                visible(i) && !dim(ev) ? (
                  <tr key={i} className={shown === i ? 'is-sel' : ''}>
                    <td>{dateTime(ev.ts_ms)}</td>
                    <td>
                      <button type="button" className="ph-link" onClick={() => select(i)}>
                        {ev.title}
                      </button>
                    </td>
                    <td>
                      <code>{ev.lane}</code>
                    </td>
                    <td>{nameOf(ev.actor)}</td>
                  </tr>
                ) : null,
              )}
            </tbody>
          </table>
        </div>
      )}

      <ul className="ph-legend" aria-label="Legend">
        {CATEGORY_ORDER.map((c) => (
          <li key={c}>
            <LegendSwatch cat={c} />
            {CATEGORY_LABEL[c]}
          </li>
        ))}
        <li>
          <span className="ph-avatar ph-avatar-sm" aria-hidden="true">
            AM
          </span>
          Who did it
        </li>
      </ul>

      <div className="ph-detail" aria-live="polite" data-testid="play-history-detail" data-tour="history-detail">
        {!shownEv && (
          <p className="ph-muted">
            Click a point, or focus the tree and use the arrow keys, to see who did what, which code version ran, the
            rows and the check results. Press Play to watch the tree grow.
          </p>
        )}
        {shownEv && (
          <>
            <p className="ph-detail-kind">
              <LegendSwatch cat={categoryOf(shownEv.kind)} />
              {CATEGORY_LABEL[categoryOf(shownEv.kind)]}
              {shownEv.live && <span className="ph-badge">you did this</span>}
            </p>
            <h3>{shownEv.title}</h3>
            <dl className="ph-meta">
              <div>
                <dt>When</dt>
                <dd>{dateTime(shownEv.ts_ms)}</dd>
              </div>
              <div>
                <dt>Done by</dt>
                <dd>
                  {nameOf(shownEv.actor)}
                  {people.get(shownEv.actor)?.title ? `, ${people.get(shownEv.actor)?.title}` : ''}
                </dd>
              </div>
              {shownEv.author && (
                <div>
                  <dt>PR author</dt>
                  <dd>{nameOf(shownEv.author)}</dd>
                </div>
              )}
              {shownEv.pr_number !== undefined && (
                <div>
                  <dt>Approved by</dt>
                  <dd>{(shownEv.approvers ?? []).length ? (shownEv.approvers ?? []).map(firstName).join(', ') : 'nobody yet'}</dd>
                </div>
              )}
              <div>
                <dt>Branch</dt>
                <dd>
                  <code>{shownEv.lane}</code>
                  {shownEv.from_lane ? (
                    <>
                      {' '}
                      ← <code>{shownEv.from_lane}</code>
                    </>
                  ) : null}
                </dd>
              </div>
              {shownEv.pr_number !== undefined && (
                <div>
                  <dt>Pull request</dt>
                  <dd>
                    <a href={`#/prs/${shownEv.pr_number}`}>Open PR #{shownEv.pr_number}</a>
                  </dd>
                </div>
              )}
            </dl>
            <p>{shownEv.detail}</p>
            {shownEv.reason && (
              <blockquote className="ph-reason">
                <span className="ph-label">Reason recorded</span> {shownEv.reason}
              </blockquote>
            )}
            {(shownEv.tables ?? []).length > 0 && (
              <div className="ph-table-wrap">
                <table className="ph-table">
                  <thead>
                    <tr>
                      <th scope="col">Table</th>
                      <th scope="col">Code</th>
                      <th scope="col">Rows</th>
                      <th scope="col">Snapshot</th>
                      <th scope="col">Code status</th>
                    </tr>
                  </thead>
                  <tbody>
                    {(shownEv.tables ?? []).map((t) => (
                      <tr key={t.fqn}>
                        <td>
                          <code>{t.fqn}</code>
                        </td>
                        <td>{t.version ? `v${t.version}` : 'none'}</td>
                        <td>{t.rows ?? '—'}</td>
                        <td>
                          <code title={t.snapshot_id}>{t.snapshot_id ? `…${t.snapshot_id.slice(-6)}` : '—'}</code>
                        </td>
                        <td>{t.code_status ?? '—'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            {(shownEv.checks ?? []).length > 0 && (
              <ul className="ph-checks" aria-label="Checks">
                {(shownEv.checks ?? []).map((c, i) => (
                  <li key={i} className={c.ok ? 'is-ok' : c.pending ? 'is-pending' : 'is-fail'}>
                    <span className="ph-check-mark">{c.ok ? '✓ passed' : c.pending ? '◷ awaiting review' : '✗ failed'}</span>{' '}
                    {c.name}
                  </li>
                ))}
              </ul>
            )}
            {(shownEv.notes ?? []).map((note, i) => (
              <p key={i} className="ph-note">
                {note}
              </p>
            ))}
          </>
        )}
      </div>
    </section>
  );
};

export default HistoryTree;
