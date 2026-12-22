/**
 * Layout for the playground's history tree: one lane per branch, time flowing left to right.
 * Pure functions, no React, so the geometry can be reasoned about (and tested) on its own.
 */

export interface HistoryTouch {
  fqn: string;
  version?: string;
  rows?: number;
  snapshot_id?: string;
  code_status?: string;
}

export interface HistoryCheck {
  name: string;
  ok: boolean;
  pending?: boolean;
}

export interface HistoryEvent {
  ts_ms: number;
  kind: string;
  lane: string;
  from_lane?: string;
  actor: string;
  author?: string;
  approvers?: string[];
  title: string;
  detail: string;
  pr_number?: number;
  reason?: string;
  tables?: HistoryTouch[];
  checks?: HistoryCheck[];
  notes?: string[];
  live?: boolean;
}

export interface HistoryPerson {
  subject: string;
  role: string;
  display_name: string;
  title: string;
}

export interface HistoryResponse {
  scenario: string;
  caption?: string;
  start_ms?: number | null;
  end_ms?: number | null;
  people?: HistoryPerson[];
  events?: HistoryEvent[];
}

/** Event categories: each has one colour slot and one shape, and appears in the legend. */
export type Category = 'sched' | 'pr' | 'merge' | 'blocked' | 'revert' | 'lts' | 'tag' | 'external';

export const CATEGORY_ORDER: Category[] = ['sched', 'pr', 'merge', 'blocked', 'revert', 'lts', 'tag', 'external'];

export const CATEGORY_LABEL: Record<Category, string> = {
  sched: 'Scheduled build',
  pr: 'PR opened, updated or approved',
  merge: 'PR merged',
  blocked: 'Blocked, refused or closed',
  revert: 'Revert or hold',
  lts: 'LTS cut or backport',
  tag: 'Tag',
  external: 'Write from another engine',
};

export function categoryOf(kind: string): Category {
  switch (kind) {
    case 'scheduled_build':
    case 'bootstrap':
      return 'sched';
    case 'pr_merge':
      return 'merge';
    case 'merge_refused':
    case 'self_approval_refused':
    case 'pr_closed':
      return 'blocked';
    case 'revert':
    case 'hold_released':
      return 'revert';
    case 'lts_cut':
    case 'backport':
      return 'lts';
    case 'tag':
      return 'tag';
    case 'external_write':
      return 'external';
    default:
      return 'pr';
  }
}

export interface PlacedEvent {
  idx: number;
  ev: HistoryEvent;
  cat: Category;
  x: number;
  y: number;
  row: number;
}

export interface Segment {
  name: string;
  row: number;
  y: number;
  startIdx: number;
  endIdx: number;
  startX: number;
  endX: number;
  lts: boolean;
  /** How the branch ended: merged into main, closed, or still open. */
  end: 'merged' | 'closed' | 'open';
  /** Index of the event that forked it from main, if any. */
  forkIdx: number | null;
}

export interface Tick {
  x: number;
  label: string;
  ms: number;
}

export interface HistoryLayout {
  width: number;
  height: number;
  mainY: number;
  rows: number;
  placed: PlacedEvent[];
  segments: Segment[];
  ticks: Tick[];
  endX: number;
}

const DAY = 86_400_000;
const LEFT = 92;
const RIGHT = 40;
const MAIN_Y = 62;
const ROW_H = 44;
const DAY_PX = 15;

function labelWidth(name: string): number {
  return 12 + name.length * 6.4;
}

/** Place events on a time axis that stretches busy days so no two points collide. */
export function layoutHistory(events: HistoryEvent[]): HistoryLayout {
  const n = events.length;
  const t0 = n ? Math.floor(events[0].ts_ms / DAY) * DAY : 0;
  const scale = (t: number) => LEFT + ((t - t0) / DAY) * DAY_PX;

  // Weekly ticks interleave with the events so the axis stretches with them.
  const tickTimes: number[] = [];
  if (n) {
    for (let t = t0; t <= events[n - 1].ts_ms; t += 7 * DAY) tickTimes.push(t);
  }
  const xs: number[] = new Array(n);
  const ticks: Tick[] = [];
  let prevX = LEFT - 24;
  let prevCat: Category | null = null;
  let ti = 0;
  for (let i = 0; i < n; i++) {
    const ev = events[i];
    while (ti < tickTimes.length && tickTimes[ti] <= ev.ts_ms) {
      const x = Math.max(scale(tickTimes[ti]), prevX + 6);
      ticks.push({ x, ms: tickTimes[ti], label: shortDate(tickTimes[ti]) });
      prevX = x;
      ti++;
    }
    const cat = categoryOf(ev.kind);
    const gap = cat === 'sched' && prevCat === 'sched' ? 9 : 26;
    const x = Math.max(scale(ev.ts_ms), prevX + gap);
    xs[i] = x;
    prevX = x;
    prevCat = cat;
  }
  const endX = (n ? xs[n - 1] : LEFT) + 30;

  // Branch segments: a PR branch lives from its first event to its merge or close; an LTS
  // branch from its cut to the end.
  const open = new Map<string, Segment>();
  const segments: Segment[] = [];
  const segOf: (Segment | null)[] = new Array(n).fill(null);
  for (let i = 0; i < n; i++) {
    const ev = events[i];
    if (ev.lane !== 'main') {
      let seg = open.get(ev.lane);
      if (!seg) {
        seg = {
          name: ev.lane,
          row: -1,
          y: 0,
          startIdx: i,
          endIdx: i,
          startX: xs[i],
          endX: xs[i],
          lts: ev.kind === 'lts_cut' || /(^lts|_lts|-lts)/i.test(ev.lane),
          end: 'open',
          forkIdx: ev.from_lane === 'main' ? i : null,
        };
        open.set(ev.lane, seg);
        segments.push(seg);
      }
      seg.endIdx = i;
      seg.endX = xs[i];
      segOf[i] = seg;
      if (ev.kind === 'pr_closed') {
        seg.end = 'closed';
        open.delete(ev.lane);
      }
    }
    if (ev.kind === 'pr_merge' && ev.from_lane) {
      const seg = open.get(ev.from_lane);
      if (seg) {
        seg.end = 'merged';
        seg.endX = xs[i];
        open.delete(ev.from_lane);
      }
    }
  }
  for (const seg of segments) if (seg.end === 'open') seg.endX = endX;

  // Rows: LTS lines first (they live long), then PR branches packed greedily.
  const rowEnds: number[] = [];
  const assign = (seg: Segment, firstRow: number) => {
    const need = seg.startX - 22;
    let r = firstRow;
    while (r < rowEnds.length && rowEnds[r] > need) r++;
    seg.row = r;
    rowEnds[r] = Math.max(seg.endX, seg.startX + labelWidth(seg.name)) + 14;
  };
  const lts = segments.filter((s) => s.lts);
  for (const s of lts) assign(s, 0);
  const firstPrRow = rowEnds.length;
  for (const s of segments.filter((x) => !x.lts)) assign(s, firstPrRow);
  const rows = rowEnds.length;
  for (const s of segments) s.y = MAIN_Y + (s.row + 1) * ROW_H;

  const placed: PlacedEvent[] = events.map((ev, idx) => {
    const seg = segOf[idx];
    return {
      idx,
      ev,
      cat: categoryOf(ev.kind),
      x: xs[idx],
      y: seg ? seg.y : MAIN_Y,
      row: seg ? seg.row + 1 : 0,
    };
  });

  return {
    width: Math.ceil(endX + RIGHT),
    height: MAIN_Y + (rows + 1) * ROW_H + 34,
    mainY: MAIN_Y,
    rows,
    placed,
    segments,
    ticks,
    endX,
  };
}

export function shortDate(ms: number): string {
  return new Date(ms).toLocaleDateString(undefined, { month: 'short', day: 'numeric', timeZone: 'UTC' });
}

export function dateTime(ms: number): string {
  return new Date(ms).toLocaleString(undefined, {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    timeZone: 'UTC',
    timeZoneName: 'short',
  });
}

export function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return '?';
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
}

/** True if `subject` took part in the event: did it, wrote the PR, or approved it. */
export function involves(ev: HistoryEvent, subject: string): boolean {
  return ev.actor === subject || ev.author === subject || (ev.approvers ?? []).includes(subject);
}
