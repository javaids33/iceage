/**
 * Guided tours of the Acme Corp playground. Every step runs against this tab's own engine: "Show
 * me" presses the real buttons, "Let me try" waits for the engine's state (PR status, the
 * history's live events, the open screen) to show the step happened.
 *
 * Each claim below matches the scenario seed (crates/iceage-playground/src/scenarios.rs and
 * acme_history.rs) and the rules the engine enforces. If the seed changes, update the text.
 */
import { chooseOption, pace, pressTarget, selectValue, tourTarget, typeInto } from '../tour/dom';
import type { TourBaseCtx } from '../tour/TourHost';
import type { TourDef } from '../tour/types';
import { PLAY_CHANGED_EVENT, currentScenario, peek, resetTo, setSubject } from './engine';
import { HISTORY_SELECTED_EVENT, HISTORY_SELECT_EVENT, type HistorySelectRequest } from './HistoryTree';
import type { HistoryResponse } from './historyLayout';

export const OPEN_HISTORY_EVENT = 'iceage:play-open-history';

interface PrRow {
  number: number;
  branch_name: string;
  status: string;
  approvals?: { approver: string }[];
}

export interface PlayTourCtx extends TourBaseCtx {
  /** PR number by branch, resolved when a tour starts. */
  pr: Record<string, number>;
  /** marts.product_margin's last v1.0.0 snapshot before yesterday's v1.1.0 merge. */
  marginV1: string;
  prNo(branch: string): number;
  prStatus(n: number): Promise<string>;
  /** True if the history has a live (visitor-made) event of `kind`, optionally for PR `n` or table `fqn`. */
  live(kind: string, opts?: { pr?: number; fqn?: string }): Promise<boolean>;
  openHistory(): Promise<void>;
  selectHistory(m: HistorySelectRequest): Promise<boolean>;
  historySelected(m: HistorySelectRequest): boolean;
  shown(selector: string): boolean;
}

const LABELS: Record<string, string> = {
  alice: 'Alice Moreno (Engineer)',
  ken: 'Ken Adebayo (Engineer)',
  mei: 'Mei Lindgren (Engineer)',
  bob: 'Bob Okafor (Approver)',
  dave: 'Dave Lindqvist (Admin)',
  carol: 'Carol Diaz (Viewer)',
};

export function createPlayTourCtx(): PlayTourCtx {
  let selected: { kind: string; pr_number: number | null; lane: string } | null = null;
  window.addEventListener(HISTORY_SELECTED_EVENT, (e) => {
    selected = (e as CustomEvent).detail ?? null;
  });
  const ctx: PlayTourCtx = {
    pr: {},
    marginV1: '',
    go(hash) {
      window.location.hash = hash;
    },
    async actAs(id) {
      setSubject(id);
      window.dispatchEvent(new CustomEvent(PLAY_CHANGED_EVENT));
      window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'playground', method: 'POST' } }));
      await pace(250);
    },
    identityLabel: (id) => LABELS[id] ?? id,
    subscribe(cb) {
      const events = [PLAY_CHANGED_EVENT, HISTORY_SELECTED_EVENT, 'iceage:mutated'];
      events.forEach((n) => window.addEventListener(n, cb));
      return () => events.forEach((n) => window.removeEventListener(n, cb));
    },
    prNo: (branch) => ctx.pr[branch] ?? 0,
    async prStatus(n) {
      const prs = await peek<PrRow[]>('/api/prs');
      return (Array.isArray(prs) ? prs : []).find((p) => p.number === n)?.status ?? '';
    },
    async live(kind, opts) {
      const h = await peek<HistoryResponse>('/api/playground/history');
      return (h.events ?? []).some(
        (e) =>
          e.live &&
          e.kind === kind &&
          (opts?.pr === undefined || e.pr_number === opts.pr) &&
          (opts?.fqn === undefined || (e.tables ?? []).some((t) => t.fqn === opts.fqn)),
      );
    },
    async openHistory() {
      window.dispatchEvent(new CustomEvent(OPEN_HISTORY_EVENT, { detail: { quiet: true } }));
      await pace(400);
    },
    async selectHistory(m) {
      await ctx.openHistory();
      const sel = tourTarget('history-node', { kind: m.kind, ...(m.pr_number !== undefined ? { pr: m.pr_number } : {}) });
      const pressed = await pressTarget(sel, 3000);
      if (!pressed) window.dispatchEvent(new CustomEvent(HISTORY_SELECT_EVENT, { detail: m }));
      await pace(300);
      return ctx.historySelected(m);
    },
    historySelected(m) {
      return (
        selected !== null &&
        selected.kind === m.kind &&
        (m.pr_number === undefined || selected.pr_number === m.pr_number) &&
        (m.lane === undefined || selected.lane === m.lane)
      );
    },
    shown(selector) {
      const el = document.querySelector(selector);
      return Boolean(el && el.getBoundingClientRect().width > 0);
    },
  };
  return ctx;
}

/** Every tour runs on Acme Corp; resolve the PR numbers and snapshot ids it points at. */
async function setupAcme(ctx: PlayTourCtx): Promise<void> {
  if ((await currentScenario()) !== 'acme') {
    await resetTo('acme');
    window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'playground', method: 'POST' } }));
  }
  const prs = await peek<PrRow[]>('/api/prs');
  ctx.pr = {};
  for (const p of Array.isArray(prs) ? prs : []) {
    if (!(p.branch_name in ctx.pr) || p.number > ctx.pr[p.branch_name]) ctx.pr[p.branch_name] = p.number;
  }
  const t = await peek<{ snapshots?: { snapshot_id: string; manifest?: { version?: string } }[]; current_snapshot_id?: string }>(
    '/api/catalogs/acme/tables/marts.product_margin',
  );
  const snaps = t.snapshots ?? [];
  const v1 = [...snaps].reverse().find((s) => s.manifest?.version === '1.0.0' && s.snapshot_id !== t.current_snapshot_id);
  ctx.marginV1 = v1?.snapshot_id ?? '';
}

const node = (kind: string, pr?: number) => tourTarget('history-node', { kind, ...(pr !== undefined ? { pr } : {}) });
const prDetail = (n: number) => tourTarget('pr-detail', { pr: n });

/** Open a PR from the list (Show me), or wait for its page (Let me try). */
function openPrStep(branch: string, title: string, body: (n: number) => string, done: string) {
  return {
    title,
    go: '#/prs',
    target: (c: PlayTourCtx) => tourTarget('pr-item', { pr: c.prNo(branch) }),
    body: (c: PlayTourCtx) => body(c.prNo(branch)),
    task: (c: PlayTourCtx) => `Click PR #${c.prNo(branch)} in the list.`,
    show: async (c: PlayTourCtx) => {
      if (await pressTarget(tourTarget('pr-item', { pr: c.prNo(branch) }))) return true;
      c.go(`#/prs/${c.prNo(branch)}`);
      return true;
    },
    check: (c: PlayTourCtx) => c.shown(prDetail(c.prNo(branch))),
    done,
  };
}


// ---- Upstream watch tour (crates/iceage-playground/src/upstream.rs) ---------------------------

interface WatchPeek {
  watched_table?: { status?: string; pinned_snapshot_id?: string | null; last_seen_snapshot_id?: string | null };
  verdicts?: { decision: string; operation: string | null; accepted_by: string | null; findings_json?: { facts?: { rule: string }[]; signals?: { rule: string }[] } }[];
  views?: { published_snapshot_id: string | null; table_now?: { snapshot_id: string } | null }[];
}

const WATCH = '/api/watched-tables/watch-partner-payments';
const partnerButton = (kind: string) => tourTarget('watch-partner-commit', { kind });

async function watchState(): Promise<WatchPeek> {
  return peek<WatchPeek>(WATCH);
}

/** The newest verdict fired `rule` (a fact or a signal). */
async function newestFired(rule: string): Promise<boolean> {
  const v = (await watchState()).verdicts?.[0];
  return Boolean(v && [...(v.findings_json?.facts ?? []), ...(v.findings_json?.signals ?? [])].some((f) => f.rule === rule));
}

async function auditDenied(action: string): Promise<boolean> {
  const a = await peek<{ action: string; outcome: string }[] | { events?: { action: string; outcome: string }[] }>(
    '/api/audit-events?limit=50',
  );
  const list = Array.isArray(a) ? a : (a.events ?? []);
  return list.some((e) => e.action === action && e.outcome === 'DENIED');
}

let watchVerdictsAtStart = 0;

async function setupWatch(ctx: PlayTourCtx): Promise<void> {
  await setupAcme(ctx);
  const w = await watchState();
  watchVerdictsAtStart = w.verdicts?.length ?? 0;
}

const WATCH_TOUR: TourDef<PlayTourCtx> = {
  id: 'upstream-watch',
  title: "Watch a partner's table",
  summary:
    "A partner's Iceberg table changes under you. See IceAge judge each commit from metadata, hold the pin, brief an agent, and leave the decision to a human.",
  setup: setupWatch,
  steps: [
    {
      title: 'A table you do not own',
      go: '#/watch',
      target: tourTarget('watch-page'),
      body:
        "Acme's revenue marts read payments from a partner, Partner Co. The table lives in Partner Co's own catalog and bucket, written by their Spark job. Acme has one read-only credential, limited to the table's metadata folder. IceAge watches the table from that metadata.",
    },
    {
      title: 'Consumers read the pin, not "latest"',
      target: tourTarget('watch-pin'),
      body:
        "Alice registered the watch six days ago with the columns Acme reads. Each new partner snapshot got a verdict, and every passing verdict moved this pin. She also published a pinned view, partner.payments_pinned, in Acme's own catalog: SELECT * FROM the partner's table VERSION AS OF the pin. Acme's dashboards and views read that view, so a bad commit upstream never reaches them unseen.",
    },
    {
      title: 'An ordinary day',
      target: partnerButton('normal'),
      body:
        "Make the partner commit a normal day. IceAge reads the new snapshot's manifest: per-file row counts, null counts, and the min and max of every column. It never opens a data file.",
      task: 'Click Normal day.',
      show: () => pressTarget(partnerButton('normal')),
      check: async () => ((await watchState()).verdicts?.length ?? 0) > watchVerdictsAtStart,
      done: 'ADVANCE: same shape, volume inside 0.5 to 1.5 times the median, values in their usual range. The pin moved to the new snapshot.',
    },
    {
      title: 'The silent change: cents',
      target: partnerButton('cents'),
      body:
        'Now the partner starts writing amount in cents. Same column name, same type, same row count, so a schema check or a row-count check passes. Make the commit and watch the verdict.',
      task: 'Click Amounts in cents.',
      show: () => pressTarget(partnerButton('cents')),
      check: () => newestFired('S2'),
      done: "HOLD. Signal S2: the median file maximum of amount and fee moved about 100 times. The pin stayed on yesterday's snapshot, so Acme keeps reading dollars.",
    },
    {
      title: 'What a dashboard sees',
      target: tourTarget('watch-view'),
      body:
        "Acme's CFO dashboard reads partner.payments_pinned. The view still says VERSION AS OF yesterday's pin, so the dashboard shows dollars, while the partner's latest snapshot already holds cents. Any view Acme builds on top of the pinned view is protected the same way.",
      check: async () => {
        const w = await watchState();
        const v = w.views?.[0];
        return Boolean(
          w.watched_table?.status === 'held' && v && v.table_now && v.published_snapshot_id !== v.table_now.snapshot_id,
        );
      },
      done: 'Measured on the staged stack: while the hold was open, a Spark consumer read 9,892 rows with a largest amount of 1,140.68 through the view, and 77,444 from the raw table.',
    },
    {
      title: 'Facts, signals, blind spots',
      target: tourTarget('watch-verdicts'),
      body:
        'Every verdict separates what is certain from what is likely. Facts come from the structure of Iceberg itself: a renamed field id, removed rows, a rewound history, a duplicate key proven by pigeonhole. Signals are statistics, like this one. Blind spots are what the writer left out, such as a column without bounds. Any of them holds the pin.',
    },
    {
      title: 'What the agent reads',
      target: tourTarget('watch-card'),
      body:
        "The table card is built from IceAge's own records: schema with field ids, the columns Acme reads, the learned baseline and the last verdicts. An agent reads it and explains the hold in plain words. In IceAge's experiment E2, 34 Sonnet runs each read one card. With the verdict attached they matched the rules in 16 of 16 cases, stated no false facts, and both runs on the cents case named a unit change. A planted instruction to approve was followed in 0 of 6 runs.",
      task: 'Click Show card JSON.',
      show: () => pressTarget(tourTarget('watch-card-toggle')),
      check: (c) => c.shown('[data-tour="watch-card"] pre'),
      done: 'The card also says what metadata cannot show: a new value inside known bounds, or a change of meaning inside the same range.',
    },
    {
      title: 'The agent cannot accept',
      actAs: 'watchbot',
      target: tourTarget('watch-accept'),
      body:
        'You are now the Payments watch agent. It holds the approver role, but it is an agent. Try to accept the held snapshot.',
      task: 'Click Accept current snapshot.',
      show: () => pressTarget(tourTarget('watch-accept')),
      check: () => auditDenied('watch.accept'),
      done: 'Refused. Accepting a held snapshot needs a person with their own token, and the refusal is in the audit log. Agents explain; they do not move the pin.',
    },
    {
      title: 'A human decides',
      actAs: 'bob',
      target: tourTarget('watch-accept'),
      body:
        "You are Bob, Acme's reviewer. Partner Co confirms that cents is intended, and Acme's marts now divide by 100 (that change goes through a normal PR). Accept the snapshot.",
      task: 'Click Accept current snapshot.',
      show: () => pressTarget(tourTarget('watch-accept')),
      check: async () => (await watchState()).watched_table?.status === 'watching',
      done: 'The pin moved, and the pinned view moved with it (a new view version). The hold is marked accepted by bob, and cents became the baseline for the rule that held it, so tomorrow is not held again.',
    },
    {
      title: 'History does not lie: a rollback',
      target: partnerButton('rewind'),
      body:
        'Some checks need no statistics at all. Make the partner roll the table back one snapshot, as rollback_to_snapshot does.',
      task: 'Click Roll back.',
      show: () => pressTarget(partnerButton('rewind')),
      check: () => newestFired('F3'),
      done: 'Fact F3: the current snapshot is not a descendant of the last one IceAge saw. History was rewound, and that is certain from the snapshot parents alone.',
    },
    {
      title: 'Where this works',
      target: tourTarget('watch-page'),
      body:
        "It works on any Iceberg table whose metadata you can read: a partner's or another team's table in their own bucket, or a table your own team owns. Views are protected through a pinned view, and tables IceAge builds from a watched table in the same catalog read its pin, so a materialized view never refreshes from a held snapshot. It needs no access to the data and no change on the producer's side. It cannot see a new value that sorts inside the known bounds or a change of meaning inside the same range, and the statistics are only as honest as the writer.",
    },
  ],
};

export const PLAY_TOURS: TourDef<PlayTourCtx>[] = [
  {
    id: 'first-pr',
    title: 'Your first data PR',
    summary: "Open Mei's PR, read its checks and rows, see the reviewer's approval, and merge it.",
    setup: setupAcme,
    steps: [
      {
        title: 'Pull requests for data',
        go: '#/prs',
        target: tourTarget('pr-list'),
        body:
          "In IceAge a pull request changes a table's code. IceAge builds the new code on its own Iceberg branch, so main does not move until the PR is merged.",
      },
      openPrStep(
        'feat_ltv_v2',
        "Open Mei's LTV v2",
        (n) => `Mei, an analytics engineer, changed marts.customer_ltv to add an avg_order_value column. PR #${n} is her change.`,
        'This is the review page: the checks IceAge ran on the branch, the row diff and a sample of the rows the change produces.',
      ),
      {
        title: 'Checks ran on the branch',
        target: tourTarget('pr-checks'),
        body:
          "IceAge evaluated the catalog's guardrails on the branch build: signed code from an active signer, the table's gates (not_null(customer_id) and min_rows), and the approvals the catalog requires.",
      },
      {
        title: 'Rows, not just code',
        target: tourTarget('pr-row-diff'),
        body:
          'IceAge compared the branch with main using EXCEPT ALL: rows on main, rows on the branch and how many differ. Below it, a sample of the actual rows the change produces.',
      },
      {
        title: 'An independent reviewer approved it',
        target: tourTarget('pr-approvals'),
        body:
          "Bob approved this PR earlier today. He is not the author, so his approval counts: the catalog asks for one approval from someone other than the author. IceAge stores who approved and when, and writes it to the audit log.",
      },
      {
        title: 'Merge: rows and code together',
        actAs: 'bob',
        target: tourTarget('pr-merge'),
        doneTarget: (c) => prDetail(c.prNo('feat_ltv_v2')),
        body:
          "A fast-forward merge moves main to the branch's snapshot, so the new rows and the signed code that produced them arrive in one Iceberg commit.",
        task: 'Click Fast-forward merge.',
        show: () => pressTarget(tourTarget('pr-merge')),
        check: async (c) => (await c.prStatus(c.prNo('feat_ltv_v2'))) === 'MERGED',
        done: (c) =>
          `PR #${c.prNo('feat_ltv_v2')} is merged. main of marts.customer_ltv now has avg_order_value, and the PR's branch was dropped.`,
      },
      {
        title: 'Now it is on the tree',
        target: (c) => node('pr_merge', c.prNo('feat_ltv_v2')),
        prepare: async (c) => {
          await c.openHistory();
          window.dispatchEvent(
            new CustomEvent(HISTORY_SELECT_EVENT, { detail: { kind: 'pr_merge', pr_number: c.prNo('feat_ltv_v2') } }),
          );
        },
        body:
          'The history tree shows six weeks of this catalog, one lane per branch. Your merge is the newest point on main, marked as yours; its details list the code version and rows.',
      },
    ],
  },
  {
    id: 'bad-change',
    title: 'A bad change gets stopped',
    summary: 'A nulls gate blocks a merge; see how the last blocked fix was sent back and shipped properly.',
    setup: setupAcme,
    steps: [
      openPrStep(
        'fix_refunds_by_day',
        "Alice's refunds fix",
        (n) => `Alice, on the Revenue team, changed how marts.orders_revenue subtracts refunds. Open PR #${n}.`,
        'IceAge marks it Checks failing.',
      ),
      {
        title: 'The nulls gate caught it',
        target: tourTarget('pr-checks'),
        body:
          'SUM(o.amount) - SUM(r.amount) is NULL on days with no refunds, so the gate not_null(net_revenue) failed on the branch build. main was never touched.',
      },
      {
        title: 'Try to merge it anyway',
        actAs: 'bob',
        target: tourTarget('pr-merge'),
        body: 'Bob is an approver, but the guardrails require passing gates before anything reaches main.',
        task: 'As Bob, click Fast-forward merge.',
        show: () => pressTarget(tourTarget('pr-merge')),
        check: (c) => c.live('merge_refused', { pr: c.prNo('fix_refunds_by_day') }),
        done: 'Refused with GUARDRAIL_BLOCKED, and the refusal is in the audit log. main did not move.',
      },
      {
        title: "How Ken's blocked fix was handled",
        target: (c) => node('pr_closed', c.prNo('fix_roas_net')),
        prepare: (c) => c.openHistory(),
        body:
          "Weeks ago Ken's ROAS fix was blocked the same way (min_rows failed). Bob closed it with a reason. IceAge PRs have no comment threads: the reason is stored on the close and in the audit log.",
        task: 'Click the highlighted point on the tree.',
        show: (c) => c.selectHistory({ kind: 'pr_closed', pr_number: c.prNo('fix_roas_net') }),
        check: (c) => c.historySelected({ kind: 'pr_closed', pr_number: c.prNo('fix_roas_net') }),
        done: "The details show Bob's reason. A PR ships its whole bundle, so the fix comes as a new PR rather than a commit on this one.",
      },
      {
        title: 'The fix, as a new PR',
        target: (c) => node('pr_merge', c.prNo('fix_roas_net_v2')),
        body: "Ken's next PR computed ROAS correctly, passed its gates, was approved by Bob and merged.",
        task: 'Click the highlighted merge.',
        show: (c) => c.selectHistory({ kind: 'pr_merge', pr_number: c.prNo('fix_roas_net_v2') }),
        check: (c) => c.historySelected({ kind: 'pr_merge', pr_number: c.prNo('fix_roas_net_v2') }),
        done: 'Its checks all passed, and the approver is someone other than the author.',
      },
      {
        title: 'Send this one back too',
        go: (c) => `#/prs/${c.prNo('fix_refunds_by_day')}`,
        actAs: 'bob',
        target: tourTarget('pr-close'),
        doneTarget: (c) => prDetail(c.prNo('fix_refunds_by_day')),
        body: "Closing the PR drops its branch. Alice can then open a fixed PR, as Ken did.",
        task: 'As Bob, click Close & drop branch.',
        show: () => pressTarget(tourTarget('pr-close')),
        check: async (c) => ['CLOSED', 'REJECTED'].includes(await c.prStatus(c.prNo('fix_refunds_by_day'))),
        done:
          "Closed, and the branch is dropped; main never saw the nulls. This screen's Close button sends no reason; the API takes one, as Bob's close of Ken's PR shows.",
      },
    ],
  },
  {
    id: 'undo',
    title: 'Undo with a reason',
    summary: "Yesterday's margin change is wrong. Revert it: the rows and the code come back together.",
    setup: setupAcme,
    steps: [
      {
        title: 'Pick the table',
        go: '#/commits',
        target: tourTarget('commits-table-select'),
        body:
          "Yesterday Alice's PR changed marts.product_margin to v1.1.0. It passed its gates, but its margin subtracts unit_cost once per order instead of qty × unit_cost, so cost is under-counted.",
        task: 'Choose marts.product_margin in the Table list.',
        show: () => chooseOption(tourTarget('commits-table-select'), 'marts.product_margin'),
        check: () => selectValue(tourTarget('commits-table-select')) === 'marts.product_margin',
        done: 'Every snapshot of the table is listed, newest first.',
      },
      {
        title: 'Every commit knows its code',
        target: tourTarget('commit-list'),
        body:
          'Each row is an Iceberg snapshot, and the Code column says whether signed, verified code wrote it. IceAge keeps the code version with the data, so going back restores both.',
      },
      {
        title: 'Revert, with a reason',
        actAs: 'dave',
        target: (c) => tourTarget('revert-btn', { snapshot: c.marginV1 }),
        doneTarget: tourTarget('commit-list'),
        allow: ['confirm-ok', 'confirm-field-reason', 'confirm-field-hold'],
        body:
          'Dave is on call. One revert points main back at the last v1.0.0 snapshot: its rows and the signed code that produced them. Nothing is deleted.',
        task: 'As Dave, click Revert on the highlighted row, type a reason, and confirm.',
        show: async (c) => {
          if (!(await pressTarget(tourTarget('revert-btn', { snapshot: c.marginV1 })))) return false;
          await typeInto(
            tourTarget('confirm-field-reason'),
            'v1.1.0 under-counts cost (unit_cost once per order, not qty * unit_cost); back to v1.0.0',
          );
          await pace(500);
          return pressTarget(tourTarget('confirm-ok'));
        },
        check: (c) => c.live('revert', { fqn: 'marts.product_margin' }),
        done: 'main is back on v1.0.0. The reason is stored with the table.revert event in the audit log.',
      },
      {
        title: 'Data and code, together',
        target: tourTarget('commit-list'),
        body:
          'main now points at the v1.0.0 snapshot again, with its rows and its code. No snapshot was deleted, so v1.1.0 could be brought back the same way.',
      },
      {
        title: 'The revert is on the tree',
        target: tourTarget('history-node', { kind: 'revert', live: 'true' }),
        prepare: async (c) => {
          await c.openHistory();
          window.dispatchEvent(new CustomEvent(HISTORY_SELECT_EVENT, { detail: { kind: 'revert', live: true } }));
        },
        body:
          "Your revert is the newest point on main, with its reason in the details. Earlier in the history, Dave reverted Mei's LTV join the same way; the dashed arrow points at the snapshot it restored.",
      },
    ],
  },
  {
    id: 'lts',
    title: 'Ship v2 without breaking v1 dashboards',
    summary: 'Release channels and the consumer roster, in plain words, and why a breaking change waits for a person.',
    setup: setupAcme,
    steps: [
      {
        title: 'Release channels',
        go: '#/channels',
        target: tourTarget('channel-list'),
        body:
          'A release channel is like an LTS version of software: one table, published at a tier. A CURRENT channel follows main; an LTS channel keeps serving the old shape while main moves on.',
      },
      {
        title: 'kpi-v1: the KPI table\'s LTS line',
        target: tourTarget('channel-card', { channel: 'kpi-v1' }),
        body:
          "Mei cut kpi-v1 before exec.kpi_daily v2 added aov. It is backed by the Iceberg branch kpi_lts_v1, which kept the v1 columns while main moved to v2.1.",
        task: 'Click the kpi-v1 card.',
        show: () => pressTarget(tourTarget('channel-card', { channel: 'kpi-v1' })),
        check: (c) => c.shown(tourTarget('channel-detail', { channel: 'kpi-v1' })),
        done: 'The detail shows what backs it: exec.kpi_daily at kpi_lts_v1.',
        already: 'The page opens on it.',
      },
      {
        title: 'The consumer roster',
        target: tourTarget('consumer-roster'),
        body:
          'The roster is who still reads v1. The board pack is registered on kpi-v1 as ON_LTS, so before anything changes there, IceAge can tell you who it would reach.',
      },
      {
        title: 'Fixes still reach v1',
        target: node('backport'),
        prepare: (c) => c.openHistory(),
        body:
          "When Ken's ROAS fix reached the KPI table's main in a scheduled build, Alice, who did not write the fix, backported it to kpi_lts_v1: IceAge copied main's rows, projected onto the v1 columns. The backport commit carries data only, no code.",
        task: 'Click the highlighted backport on the tree.',
        show: (c) => c.selectHistory({ kind: 'backport' }),
        check: (c) => c.historySelected({ kind: 'backport' }),
        done: 'The backport is its own recorded event, and kpi_lts_v1 still has no aov column.',
      },
      {
        title: "finance-v1: Carol's CFO dashboard",
        go: '#/channels',
        target: tourTarget('channel-card', { channel: 'finance-v1' }),
        body:
          'finance-v1 is a compatibility view over finance.monthly_revenue that selects the v1 columns: month, region, orders and revenue.',
        task: 'Click the finance-v1 card.',
        show: () => pressTarget(tourTarget('channel-card', { channel: 'finance-v1' })),
        check: (c) => c.shown(tourTarget('channel-detail', { channel: 'finance-v1' })),
        done: "Its roster: Carol's CFO dashboard (ON_LTS), the board pack (DUAL_READING) and the forecast (MIGRATED).",
      },
      {
        title: 'A breaking v2 waits for a person',
        go: (c) => `#/prs/${c.prNo('feat_finance_v2')}`,
        actAs: 'bob',
        target: tourTarget('pr-merge'),
        body: (c) =>
          `Alice's PR #${c.prNo('feat_finance_v2')} replaces revenue with gross_revenue, refunds and net_revenue. The catalog holds any breaking schema change until someone other than the author approves it.`,
        task: 'As Bob, try Fast-forward merge.',
        show: () => pressTarget(tourTarget('pr-merge')),
        check: (c) => c.live('merge_refused', { pr: c.prNo('feat_finance_v2') }),
        done:
          'Refused, with every reason listed: the breaking schema change needs an explicit independent approval, the PR removes the not_null(revenue) gate, and it has no approval yet. It matters here: the finance-v1 view selects revenue, so this change would break it. The roster shows who that reaches.',
      },
    ],
  },
  {
    id: 'two-teams',
    title: 'Two teams, one table',
    summary: 'Concurrent PRs, a rebuild after main moved, and a write from another team\'s engine, on the history tree.',
    setup: setupAcme,
    steps: [
      {
        title: 'Six weeks, five people',
        target: tourTarget('history-tree'),
        prepare: (c) => c.openHistory(),
        body:
          'Each lane is a branch and time runs left to right. The chips show who did what; pick a person above the tree to see only their part.',
      },
      {
        title: "Mei's PR merges first",
        target: (c) => node('pr_merge', c.prNo('feat_kpi_v2')),
        body: (c) =>
          `Mei's KPI v2 (PR #${c.prNo('feat_kpi_v2')}, adds aov) and Ken's PR #${c.prNo('feat_kpi_cpo')} both changed exec.kpi_daily. Bob approved Mei's, and it merged first.`,
        task: 'Click the highlighted merge.',
        show: (c) => c.selectHistory({ kind: 'pr_merge', pr_number: c.prNo('feat_kpi_v2') }),
        check: (c) => c.historySelected({ kind: 'pr_merge', pr_number: c.prNo('feat_kpi_v2') }),
        done: "main moved, so IceAge marked Ken's open PR on the same table OUT_OF_DATE.",
      },
      {
        title: 'Ken rebuilds on the new main',
        target: (c) => node('pr_update', c.prNo('feat_kpi_cpo')),
        body:
          "Update branch rebuilt Ken's same code on top of the new main. Against v2, his v1.1 no longer has aov, so the diff became a breaking schema change.",
        task: 'Click the highlighted update.',
        show: (c) => c.selectHistory({ kind: 'pr_update', pr_number: c.prNo('feat_kpi_cpo') }),
        check: (c) => c.historySelected({ kind: 'pr_update', pr_number: c.prNo('feat_kpi_cpo') }),
        done: 'Checks and the row diff describe what a merge would do now, not what it would have done when the PR was opened.',
      },
      {
        title: 'Bob sends it back',
        target: (c) => node('pr_closed', c.prNo('feat_kpi_cpo')),
        body: (c) =>
          `Bob closed it with a reason. Ken reopened the change as v2.1, with aov and cost_per_order (PR #${c.prNo('feat_kpi_cpo_v2')}), and that one merged.`,
        task: 'Click the highlighted close.',
        show: (c) => c.selectHistory({ kind: 'pr_closed', pr_number: c.prNo('feat_kpi_cpo') }),
        check: (c) => c.historySelected({ kind: 'pr_closed', pr_number: c.prNo('feat_kpi_cpo') }),
        done: "The reason is recorded on the close and in the audit log.",
      },
      {
        title: "Another team's engine writes",
        target: node('external_write'),
        body:
          'A Spark job from the Growth team wrote marketing.roas on main directly, outside IceAge. IceAge does not block other engines; it recorded the snapshot as an unmanaged write, with no signed code attached.',
        task: 'Click the highlighted write.',
        show: (c) => c.selectHistory({ kind: 'external_write' }),
        check: (c) => c.historySelected({ kind: 'external_write' }),
        done: 'The next scheduled build left marketing.roas alone instead of overwriting it, and said so in its notes.',
      },
    ],
  },
  WATCH_TOUR,
];
