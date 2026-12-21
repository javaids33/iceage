/**
 * Guided tours of the recorded demo, on the shared tour engine (web/src/tour). Every "what
 * happened" line describes a response that is in recording.json; if a re-recording changes
 * behaviour, update the text here.
 *
 * "Show me" presses the real buttons, which the replay answers from the recording. "Let me try"
 * waits until the replay has reached the recorded state that action leads to.
 */

import { chooseOption, pace, pressTarget, tourTarget, typeInto } from '../tour/dom';
import type { TourBaseCtx } from '../tour/TourHost';
import type { TourDef, TourStep } from '../tour/types';
import recordingJson from './recording.json';

const recording = recordingJson as unknown as {
  meta: { revert_reason?: string };
  actions: { id: string; match: Record<string, unknown> }[];
};
/** The snapshot the recorded revert went back to (main before v2.0.0 merged). */
const V1_SNAPSHOT_ID = String(recording.actions.find((a) => a.id === 'revert')?.match.snapshot_id ?? '');
const V1_SNAPSHOT = V1_SNAPSHOT_ID.slice(0, 12);
const REVERT_REASON = recording.meta.revert_reason ?? 'Roll back v2.0.0';

export interface DemoTourCtx extends TourBaseCtx {
  /** True once the replay has reached (or passed) this recorded state. */
  reached(stateId: string): boolean;
  /** Jump to a recorded state before a tour starts. */
  goTo(stateId: string): void;
  /** Replay a recorded event the UI cannot trigger (e.g. a write made outside IceAge). */
  runEvent(id: string): Promise<void>;
  shown(selector: string): boolean;
}

export type Tour = TourDef<DemoTourCtx>;

const SAMPLE_ROWS = tourTarget('pr-sample-rows');
const APPROVE = tourTarget('pr-approve');
const MERGE = tourTarget('pr-merge');
const V1_REVERT = tourTarget('revert-btn', { snapshot: V1_SNAPSHOT_ID });

const start = (stateId: string) => async (ctx: DemoTourCtx) => {
  ctx.goTo(stateId);
  await pace(300);
};

/** Press a button; the replay moves to `state` when the recorded call is made. */
function press(target: string, state: string): Pick<TourStep<DemoTourCtx>, 'show' | 'check'> {
  return {
    show: () => pressTarget(target),
    check: (c) => c.reached(state),
  };
}

const auditStep = (why: string, actAs?: string): TourStep<DemoTourCtx> => ({
  title: 'See the record',
  go: '#/settings',
  actAs,
  target: tourTarget('settings-access'),
  body: 'Every allowed and refused action is written to a hash-chained audit log.',
  task: 'Open Access & Audit in Settings and read the newest audit events.',
  show: () => pressTarget(tourTarget('settings-access')),
  check: (c) => c.shown(tourTarget('audit-log')),
  done: why,
});

export const TOURS: Tour[] = [
  {
    id: 'ship-v2',
    title: 'Ship v2 without breaking v1 readers',
    summary: 'Review real sample rows, approve, merge, and keep the v1-lts table on 3 columns.',
    setup: start('s3'),
    steps: [
      {
        title: 'Read the rows PR #1 produces',
        go: '#/prs/1',
        actAs: 'reviewer',
        target: SAMPLE_ROWS,
        body:
          'IceAge built feat_v2_enrichment on its own Iceberg branch and compared it with main using EXCEPT ALL. The reviewer sees the rows the change produces: each day gains avg_order_value (200, 300, 500).',
      },
      {
        title: 'Approve as the reviewer',
        go: '#/prs/1',
        actAs: 'reviewer',
        target: APPROVE,
        body: 'data-steward is not the author, so the approval counts.',
        task: 'You are acting as data-steward. Click Approve.',
        ...press(APPROVE, 's4'),
        done: 'The approval is stored on the PR with a timestamp and written to the hash-chained audit log.',
      },
      {
        title: 'Merge',
        go: '#/prs/1',
        actAs: 'reviewer',
        target: MERGE,
        doneTarget: tourTarget('pr-detail'),
        body: 'Checks passed and the PR is approved, so it can reach main.',
        task: 'Click Fast-forward merge.',
        ...press(MERGE, 's5'),
        done:
          'main of mart.orders_revenue moved to the branch snapshot. Data and the signed code that produced it moved together in one Iceberg commit.',
      },
      {
        title: 'Refresh the v1-lts channel',
        go: '#/channels',
        actAs: 'admin',
        // The page opens on the first LTS channel; make sure it is v1-lts before pointing at Refresh.
        prepare: async () => {
          if (!document.querySelector(tourTarget('channel-detail', { channel: 'v1-lts' }))) {
            await pressTarget(tourTarget('channel-card', { channel: 'v1-lts' }), 4000);
          }
        },
        target: tourTarget('channel-refresh'),
        allow: ['channel-card', 'confirm-ok'],
        body: 'v1-lts is a compatibility view over main that projects only the v1 columns, for readers that still expect them.',
        task: 'Click Refresh LTS view, then confirm.',
        show: async () => {
          if (!(await pressTarget(tourTarget('channel-refresh')))) return false;
          return pressTarget(tourTarget('confirm-ok'));
        },
        check: (c) => c.reached('s6'),
        done: 'The refresh succeeded, so its 3 registered consumers keep their contract.',
      },
      {
        title: 'Compare the two tables',
        go: '#/code',
        body:
          'Under Namespaces & Assets, pick mart → orders_revenue_v1_lts, open Data Preview & SQL and click Run SQL; then do the same for mart → orders_revenue. The LTS view returns day, orders, revenue; main adds avg_order_value.',
      },
    ],
  },
  {
    id: 'blocked-hotfix',
    title: 'A bad hotfix that cannot reach main',
    summary: 'PR #2 writes nulls. Its sample rows show it, the gate fails, the merge is refused, and so is an admin shortcut.',
    setup: start('s0'),
    steps: [
      {
        title: 'Look at what PR #2 produces',
        go: '#/prs/2',
        actAs: 'reviewer',
        target: SAMPLE_ROWS,
        body:
          'The branch hotfix_bad_nulls sets revenue to null for all 3 days; the removed rows show the values it would destroy (400, 600, 1000). The not_null(revenue) gate failed, so the PR is Checks failing.',
      },
      {
        title: 'Try to merge it',
        go: '#/prs/2',
        actAs: 'reviewer',
        target: MERGE,
        body: 'data-steward can merge, but only through the guardrails.',
        task: 'Click Fast-forward merge.',
        ...press(MERGE, 's1'),
        done:
          'The server answered 422 GUARDRAIL_BLOCKED: "quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1". main did not move.',
      },
      {
        title: 'Try the admin shortcut',
        go: '#/branches',
        actAs: 'admin',
        target: tourTarget('branch-topology'),
        body:
          'hotfix_bad_nulls has no fast-forward button here, because the UI does not offer one for a branch with an open PR. What if an admin calls the API directly?',
        task: 'Click the replay button in this card to see what the server said.',
        event: { label: 'Replay: admin calls the fast-forward API', run: (c) => c.runEvent('fast-forward-hotfix') },
        show: async (c) => {
          await c.runEvent('fast-forward-hotfix');
          return true;
        },
        check: (c) => c.reached('s2'),
        done:
          'The server answered 409: "branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply". The server enforces the rule; the UI only reflects it.',
      },
      auditStep('Both refusals are in the audit log as DENIED, with who tried, as which role, and when.'),
    ],
  },
  {
    id: 'no-self-approval',
    title: 'Authors cannot approve their own change',
    summary: 'The author of PR #1 tries to approve it and is refused; the refusal is audited.',
    setup: start('s2'),
    steps: [
      {
        title: 'Approve as the author',
        go: '#/prs/1',
        actAs: 'author',
        target: APPROVE,
        body: 'iceage-release-bot opened PR #1. The guardrail for mart.orders_revenue requires an independent approver.',
        task: 'You are acting as iceage-release-bot. Click Approve.',
        ...press(APPROVE, 's3'),
        done:
          'The server answered 403: "self-approval forbidden: PR #1 author \'iceage-release-bot\' cannot approve their own PR (require_independent_approver is enabled)".',
      },
      auditStep(
        'The attempt is logged as DENIED for iceage-release-bot. Each event carries the hash of the one before it, and the chain check reports the log as valid.',
        'admin',
      ),
    ],
  },
  {
    id: 'revert',
    title: 'Roll back data and code in one commit',
    summary: 'After v2.0.0 ships, revert mart.orders_revenue to v1 with a reason for the audit log.',
    setup: start('s6'),
    steps: [
      {
        title: 'Find the v1 commit',
        go: '#/commits',
        actAs: 'admin',
        target: V1_REVERT,
        body: `main is the v2.0.0 merge. Commit ${V1_SNAPSHOT} is tagged release_v1_0 and still on lts_v1. Each Iceberg snapshot is a commit, and IceAge stores the signed code that produced it next to the data.`,
      },
      {
        title: 'Give a reason and revert',
        go: '#/commits',
        actAs: 'admin',
        target: V1_REVERT,
        doneTarget: tourTarget('commit-list'),
        allow: ['confirm-ok', 'confirm-field-reason', 'confirm-field-hold'],
        body: 'A revert moves main back to that snapshot in one commit, and the reason goes into the audit log.',
        task: `Click Revert on commit ${V1_SNAPSHOT}, type a reason (the recording used "${REVERT_REASON}") and confirm.`,
        show: async () => {
          if (!(await pressTarget(V1_REVERT))) return false;
          await typeInto(tourTarget('confirm-field-reason'), REVERT_REASON);
          await pace(400);
          return pressTarget(tourTarget('confirm-ok'));
        },
        check: (c) => c.reached('s7'),
        done:
          'main moved back to the v1 snapshot in one commit: data and the code that produced it are restored together. No snapshots were deleted, so v2.0.0 can be restored the same way.',
      },
      {
        title: 'Check the data',
        go: '#/code',
        body: 'Under Namespaces & Assets, pick mart → orders_revenue, open Data Preview & SQL and click Run SQL. The table is back to day, orders, revenue.',
      },
      auditStep('The reason is stored with the table.revert event, alongside who reverted and which snapshot main went back to.'),
    ],
  },
  {
    id: 'branches',
    title: 'Every branch in flight',
    summary: 'One table, five refs: production, LTS, a release tag, a candidate and a quarantined hotfix.',
    setup: start('s0'),
    steps: [
      {
        title: 'The branch view',
        go: '#/branches',
        target: tourTarget('branch-topology'),
        body:
          'mart.orders_revenue has main (code 1.0.0), lts_v1, the tag release_v1_0, feat_v2_enrichment (code 2.0.0) and hotfix_bad_nulls (code 1.0.1-hotfix-bad). They are ordinary Iceberg refs, so any engine can read them.',
      },
      {
        title: 'Which PR owns which branch',
        go: '#/prs',
        target: tourTarget('pr-list'),
        body: 'PR #1 is Ready and builds feat_v2_enrichment; PR #2 is Checks failing and builds hotfix_bad_nulls. Branches only reach main through a PR.',
      },
      {
        title: 'Who reads what',
        go: '#/channels',
        target: tourTarget('channel-list'),
        body: 'v2-current follows main; v1-lts serves the v1 columns to its 3 registered consumers.',
      },
    ],
  },
  {
    id: 'adopt',
    title: 'Adopt a table IceAge did not create',
    summary: 'A PyIceberg job writes a table; IceAge shows its history from Iceberg metadata, then a PR attaches the code.',
    setup: start('s7'),
    steps: [
      {
        title: 'A job outside IceAge writes a table',
        go: '#/commits',
        target: tourTarget('commits-table-select'),
        body:
          'PyIceberg creates legacy.orders_daily and appends 3 times. IceAge reads the Iceberg metadata and shows the snapshots as history, marked as unmanaged writes. Nothing is copied or rewritten.',
        task: 'Click the replay button, then pick legacy.orders_daily in the table selector.',
        event: { label: 'Replay: PyIceberg writes legacy.orders_daily', run: (c) => c.runEvent('legacy-write') },
        show: async (c) => {
          await c.runEvent('legacy-write');
          await pace(600);
          await chooseOption(tourTarget('commits-table-select'), 'legacy.orders_daily');
          return true;
        },
        check: (c) => c.reached('s8'),
        done: 'Three snapshots, each an unmanaged write: no IceAge code made them.',
      },
      {
        title: 'Attach the code with a PR',
        go: '#/prs',
        target: tourTarget('pr-list'),
        body:
          'legacy-team opens PR #3 with the SQL that builds the table from raw.orders. IceAge runs it on a branch and compares with main.',
        task: 'Click the replay button, then open PR #3.',
        event: { label: 'Replay: legacy-team opens PR #3', run: (c) => c.runEvent('open-adoption-pr') },
        show: async (c) => {
          await c.runEvent('open-adoption-pr');
          await pace(600);
          c.go('#/prs/3');
          return true;
        },
        check: (c) => c.reached('s9'),
        done: '3 rows each side and an EXCEPT ALL count of 0: the code reproduces the table exactly.',
      },
      {
        title: 'Approve',
        go: '#/prs/3',
        actAs: 'reviewer',
        target: APPROVE,
        body: 'data-steward is not the author, so the approval counts.',
        task: 'Acting as data-steward, click Approve.',
        ...press(APPROVE, 's10'),
        done: 'Approved and recorded in the audit log.',
      },
      {
        title: 'Merge',
        go: '#/prs/3',
        actAs: 'reviewer',
        target: MERGE,
        doneTarget: tourTarget('pr-detail'),
        body: 'From here on the table is managed.',
        task: 'Click Fast-forward merge.',
        ...press(MERGE, 's11'),
        done: 'The new commit on main carries signed, verified code 1.0.0; the 3 earlier snapshots stay in the history as they were.',
      },
      {
        title: 'See the history',
        go: '#/commits',
        target: tourTarget('commit-list'),
        body: "Three unmanaged appends, then one signed commit: the table's history from before adoption is kept.",
      },
    ],
  },
];
