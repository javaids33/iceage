/**
 * Guided tours of the recorded demo. Every "what happened" line describes a response that is
 * in recording.json; if a re-recording changes behaviour, update the text here.
 */

import recordingJson from './recording.json';

const recording = recordingJson as unknown as {
  actions: { id: string; match: Record<string, unknown> }[];
};
/** The snapshot the recorded revert went back to (main before v2.0.0 merged). */
const V1_SNAPSHOT_ID = String(recording.actions.find((a) => a.id === 'revert')?.match.snapshot_id ?? '');
const V1_SNAPSHOT = V1_SNAPSHOT_ID.slice(0, 12);
const SAMPLE_ROWS = '[data-testid="pr-sample-rows"]';
const APPROVE = '[data-testid="pr-approve-btn"]';
const MERGE = '[data-testid="pr-merge-btn"]';
const V1_REVERT = `[data-testid="revert-btn-${V1_SNAPSHOT_ID}"]`;

export interface TourStep {
  title: string;
  /** Hash to open when the step starts, e.g. "#/prs/1". */
  go?: string;
  /** Identity the step needs ("admin", "reviewer", "author", "legacy"). */
  actAs?: string;
  /** A recorded event the visitor replays with a button (something the UI cannot do). */
  event?: { id: string; label: string };
  /** CSS selector of the element the step is about; it is scrolled into view, clear of the panel. */
  target?: string;
  /** What to click. */
  todo: string;
  /** What IceAge did and why it matters. */
  why: string;
}

export interface Tour {
  id: string;
  title: string;
  summary: string;
  /** Recorded state the tour starts from. */
  start: string;
  steps: TourStep[];
}

export const TOURS: Tour[] = [
  {
    id: 'ship-v2',
    title: 'Ship v2 without breaking v1 readers',
    summary: 'Review real sample rows, approve, merge, and keep the v1-lts table on 3 columns.',
    start: 's3',
    steps: [
      {
        title: 'Open PR #1',
        go: '#/prs/1',
        target: SAMPLE_ROWS,
        actAs: 'reviewer',
        todo: 'Read PR #1. Scroll to "Sample of rows this PR produces".',
        why:
          'IceAge built the branch feat_v2_enrichment on its own Iceberg branch and compared it with main using EXCEPT ALL. ' +
          'The reviewer sees the rows the change produces: each day gains avg_order_value (200, 300, 500), not just a code diff.',
      },
      {
        title: 'Approve as the reviewer',
        go: '#/prs/1',
        target: APPROVE,
        actAs: 'reviewer',
        todo: 'You are acting as data-steward. Click Approve.',
        why:
          'data-steward is not the author, so the approval counts. It is stored on the PR with a timestamp and written to the hash-chained audit log.',
      },
      {
        title: 'Merge',
        go: '#/prs/1',
        target: MERGE,
        actAs: 'reviewer',
        todo: 'Click Fast-forward merge.',
        why:
          'Checks passed and the PR is approved, so main of mart.orders_revenue moves to the branch snapshot. ' +
          'Data and the signed code that produced it move together in one Iceberg commit.',
      },
      {
        title: 'Refresh the v1-lts channel',
        go: '#/channels',
        actAs: 'admin',
        todo: 'Select v1-lts, then click Refresh LTS view.',
        why:
          'v1-lts is a compatibility view over main that projects only the v1 columns. The refresh succeeded, so its 3 registered consumers keep their contract.',
      },
      {
        title: 'Compare the two tables',
        go: '#/code',
        todo:
          'Under Namespaces & Assets, pick mart → orders_revenue_v1_lts, open Data Preview & SQL and click Run SQL. Then do the same for mart → orders_revenue.',
        why:
          'The LTS view returns day, orders, revenue. Main returns those plus avg_order_value. Old readers are not broken by a release: this is an LTS table.',
      },
    ],
  },
  {
    id: 'blocked-hotfix',
    title: 'A bad hotfix that cannot reach main',
    summary: 'PR #2 writes nulls. Its sample rows show it, the gate fails, the merge is refused, and so is an admin shortcut.',
    start: 's0',
    steps: [
      {
        title: 'Look at what PR #2 produces',
        go: '#/prs/2',
        target: SAMPLE_ROWS,
        actAs: 'reviewer',
        todo: 'Read PR #2 and its "Sample of rows this PR produces".',
        why:
          'The branch hotfix_bad_nulls sets revenue to null for all 3 days. The removed rows show the values it would destroy (400, 600, 1000). ' +
          'The not_null(revenue) quality gate failed, so the PR is marked Checks failing.',
      },
      {
        title: 'Try to merge it',
        go: '#/prs/2',
        target: MERGE,
        actAs: 'reviewer',
        todo: 'Click Fast-forward merge.',
        why:
          'The server answered 422 GUARDRAIL_BLOCKED: "quality gates failed: mart.orders_revenue: not_null(revenue); PR has 0 distinct approval(s), requires at least 1". main did not move.',
      },
      {
        title: 'Try the admin shortcut',
        go: '#/branches',
        actAs: 'admin',
        event: { id: 'fast-forward-hotfix', label: 'Replay: admin calls the fast-forward API' },
        todo:
          'With mart.orders_revenue selected, look at the refs table: hotfix_bad_nulls has no fast-forward button, because the UI does not offer one for a branch with an open PR. ' +
          'Click the replay button to see what the server said when an admin called the API directly.',
        why:
          'The server answered 409: "branch hotfix_bad_nulls belongs to open PR #2 (CHECKS_FAILING); merge it through the PR so gates and approvals apply". The rule is enforced by the server, not just hidden in the UI.',
      },
      {
        title: 'See the record',
        go: '#/settings',
        todo: 'Open Access & Audit in Settings and read the newest audit events.',
        why: 'Both refusals are in the audit log as DENIED, with who tried, as which role, and when.',
      },
    ],
  },
  {
    id: 'no-self-approval',
    title: 'Authors cannot approve their own change',
    summary: 'The author of PR #1 tries to approve it and is refused; the refusal is audited.',
    start: 's2',
    steps: [
      {
        title: 'Approve as the author',
        go: '#/prs/1',
        target: APPROVE,
        actAs: 'author',
        todo: 'You are acting as iceage-release-bot, who opened PR #1. Click Approve.',
        why:
          'The server answered 403: "self-approval forbidden: PR #1 author \'iceage-release-bot\' cannot approve their own PR (require_independent_approver is enabled)". ' +
          'The guardrail for mart.orders_revenue requires an independent approver.',
      },
      {
        title: 'Check the audit log',
        go: '#/settings',
        actAs: 'admin',
        todo: 'Open Access & Audit in Settings. Find the pr.approve event and the audit chain check.',
        why:
          'The attempt is logged as DENIED for iceage-release-bot. Each event carries the hash of the one before it, and the chain check reports the log as valid.',
      },
    ],
  },
  {
    id: 'revert',
    title: 'Roll back data and code in one commit',
    summary: 'After v2.0.0 ships, revert mart.orders_revenue to v1 with a reason for the audit log.',
    start: 's6',
    steps: [
      {
        title: 'Find the v1 commit',
        go: '#/commits',
        target: V1_REVERT,
        actAs: 'admin',
        todo:
          `With mart.orders_revenue selected, look at the commit list: main is the v2.0.0 merge. Find commit ${V1_SNAPSHOT}, tagged release_v1_0 and still on lts_v1, and click its Revert button.`,
        why: 'Each Iceberg snapshot is a commit, and IceAge stores the signed code version that produced it next to the data.',
      },
      {
        title: 'Give a reason and revert',
        go: '#/commits',
        target: V1_REVERT,
        actAs: 'admin',
        todo:
          'In the dialog, type a reason (the recording used "Roll back v2.0.0: avg_order_value is not signed off by finance yet") and click Revert.',
        why:
          'main moved back to the v1 snapshot in one commit: data and the code that produced it are restored together. No snapshots were deleted, so v2.0.0 can be restored the same way.',
      },
      {
        title: 'Check the data',
        go: '#/code',
        todo: 'Under Namespaces & Assets, pick mart → orders_revenue, open Data Preview & SQL and click Run SQL.',
        why: 'The table is back to day, orders, revenue.',
      },
      {
        title: 'Check the audit log',
        go: '#/settings',
        todo: 'Open Access & Audit in Settings and find the table.revert event.',
        why: 'The reason is stored with the event, alongside who reverted and which snapshot main went back to.',
      },
    ],
  },
  {
    id: 'branches',
    title: 'Every branch in flight',
    summary: 'One table, five refs: production, LTS, a release tag, a candidate and a quarantined hotfix.',
    start: 's0',
    steps: [
      {
        title: 'Open the branch view',
        go: '#/branches',
        todo: 'Select mart.orders_revenue if it is not already selected.',
        why:
          'mart.orders_revenue has main (production, code 1.0.0), lts_v1 (LTS), the tag release_v1_0, feat_v2_enrichment (candidate, code 2.0.0) and hotfix_bad_nulls (quarantined, code 1.0.1-hotfix-bad). They are ordinary Iceberg refs, so any engine can read them.',
      },
      {
        title: 'See which PR owns which branch',
        go: '#/prs',
        todo: 'Look at the open pull requests.',
        why: 'PR #1 is Ready and builds feat_v2_enrichment; PR #2 is Checks failing and builds hotfix_bad_nulls. Branches only reach main through a PR.',
      },
      {
        title: 'See who reads what',
        go: '#/channels',
        todo: 'Open Release Channels.',
        why: 'v2-current follows main; v1-lts serves the v1 columns to its 3 registered consumers.',
      },
    ],
  },
  {
    id: 'adopt',
    title: 'Adopt a table IceAge did not create',
    summary: 'A PyIceberg job writes a table; IceAge shows its history from Iceberg metadata, then a PR attaches the code.',
    start: 's7',
    steps: [
      {
        title: 'A job outside IceAge writes a table',
        go: '#/commits',
        event: { id: 'legacy-write', label: 'Replay: PyIceberg writes legacy.orders_daily' },
        todo:
          'Click the replay button, then pick legacy.orders_daily in the table selector.',
        why:
          'PyIceberg created legacy.orders_daily and appended 3 times. IceAge read the table\'s Iceberg metadata and shows the 3 snapshots as history, marked as unmanaged writes because no IceAge code made them. Nothing was copied or rewritten.',
      },
      {
        title: 'Attach the code with a PR',
        go: '#/prs/3',
        target: SAMPLE_ROWS,
        event: { id: 'open-adoption-pr', label: 'Replay: legacy-team opens PR #3' },
        todo: 'Click the replay button, then read PR #3.',
        why:
          'PR #3 adds the SQL that builds the table from raw.orders. IceAge ran it on a branch and compared with main: 3 rows each side and an EXCEPT ALL count of 0, so the code reproduces the table exactly.',
      },
      {
        title: 'Approve and merge',
        go: '#/prs/3',
        target: APPROVE,
        actAs: 'reviewer',
        todo: 'Acting as data-steward, click Approve, then Fast-forward merge.',
        why:
          'From here on the table is managed: the new commit on main carries signed, verified code 1.0.0, and the 3 earlier snapshots stay in the history as they were.',
      },
      {
        title: 'See the history',
        go: '#/commits',
        todo: 'Look at legacy.orders_daily in Commits.',
        why: 'Three unmanaged appends, then one signed commit: the table\'s history from before adoption is kept.',
      },
    ],
  },
];
