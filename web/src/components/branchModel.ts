import type { BranchSummary, CommitNode, PullRequest, SnapshotRef } from '../api/types';
import { isChecksFailing, isOpenPr } from '../utils/prStatus';

/**
 * Pure model of an Iceberg table's refs (branches + tags) derived from the snapshot DAG.
 * Used by the Branch Topology SVG and the plain-English explanation panel.
 */

export type RefKind = 'branch' | 'tag';

export interface RefInfo {
  name: string;
  kind: RefKind;
  role: string;
  snapshotId: string;
  channelTier?: string | null;
  codeVersion?: string | null;
  rowCount?: number | null;
  /** Snapshot ids from tip back to root (inclusive). */
  chain: string[];
  /** Snapshots reachable from this ref but not from main. */
  ahead: number;
  /** Snapshots reachable from main but not from this ref. */
  behind: number;
  /** Snapshot where the ref's history joins main's history (null if disjoint). */
  forkPoint: string | null;
  /** Tip is in main's history (nothing new vs. main). */
  containedInMain: boolean;
  /** main tip is an ancestor of this ref's tip and the ref has new snapshots. */
  fastForwardable: boolean;
  pr?: PullRequest;
  quarantined: boolean;
}

export interface TopologyModel {
  nodes: Map<string, CommitNode>;
  ordered: CommitNode[];
  mainTip: string | null;
  mainChain: string[];
  mainSet: Set<string>;
  refs: RefInfo[];
  /** snapshot id -> lane key (ref name, or "~unreferenced") */
  laneOf: Map<string, string>;
  /** Merged PRs whose head snapshot landed in main history. */
  mergedPrs: Array<{ pr: PullRequest; snapshotId: string }>;
}

const ROLE_ORDER: Record<string, number> = {
  production: 0,
  lts: 1,
  candidate: 2,
  branch: 3,
  quarantined: 4,
  release_tag: 5,
};

export function classifyRole(name: string, kind: RefKind): string {
  if (name === 'main') return 'production';
  if (kind === 'tag') return 'release_tag';
  const lower = name.toLowerCase();
  if (lower.startsWith('lts') || lower.includes('_lts') || lower.includes('-lts')) return 'lts';
  if (
    lower.startsWith('bad_') ||
    lower.startsWith('hotfix_bad') ||
    lower.includes('quarantine') ||
    lower.includes('broken')
  )
    return 'quarantined';
  if (
    lower.startsWith('pr_') ||
    lower.startsWith('try_') ||
    lower.startsWith('feat_') ||
    lower.startsWith('canary')
  )
    return 'candidate';
  return 'branch';
}

function walkChain(tip: string, nodes: Map<string, CommitNode>): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  let cur: string | undefined = tip;
  while (cur && !seen.has(cur)) {
    seen.add(cur);
    out.push(cur);
    const n = nodes.get(cur);
    const parent = n?.parent_snapshot_id;
    cur = parent !== undefined && parent !== null && parent !== '' ? String(parent) : undefined;
  }
  return out;
}

export function buildTopology(
  snapshots: CommitNode[],
  rawRefs: SnapshotRef[],
  summaries: BranchSummary[] | undefined,
  prs: PullRequest[],
  fqn: string
): TopologyModel {
  const nodes = new Map<string, CommitNode>();
  for (const s of snapshots) nodes.set(String(s.snapshot_id), s);

  const ordered = [...snapshots].sort((a, b) => {
    const sa = a.sequence_number ?? 0;
    const sb = b.sequence_number ?? 0;
    if (a.timestamp_ms !== b.timestamp_ms) return a.timestamp_ms - b.timestamp_ms;
    return sa - sb;
  });

  // Merge refs from summaries (preferred, has role/tier) and raw refs.
  const refMap = new Map<string, { name: string; kind: RefKind; snapshotId: string; s?: BranchSummary }>();
  for (const r of rawRefs ?? []) {
    refMap.set(r.name, {
      name: r.name,
      kind: r.type === 'tag' ? 'tag' : 'branch',
      snapshotId: String(r.snapshot_id),
    });
  }
  for (const s of summaries ?? []) {
    refMap.set(s.name, {
      name: s.name,
      kind: s.ref_type === 'tag' ? 'tag' : 'branch',
      snapshotId: String(s.snapshot_id),
      s,
    });
  }

  const mainRef = refMap.get('main');
  const mainTip = mainRef ? mainRef.snapshotId : null;
  const mainChain = mainTip ? walkChain(mainTip, nodes) : [];
  const mainSet = new Set(mainChain);

  const prFor = (branch: string): PullRequest | undefined => {
    const candidates = prs.filter(
      (p) => p.branch_name === branch && (p.targets?.length ? p.targets.includes(fqn) : true)
    );
    // Prefer an open PR, else most recent.
    const open = candidates.find((p) => isOpenPr(p));
    if (open) return open;
    return [...candidates].sort((a, b) => (b.created_at ?? '').localeCompare(a.created_at ?? ''))[0];
  };

  const refs: RefInfo[] = [];
  for (const r of refMap.values()) {
    const chain = walkChain(r.snapshotId, nodes);
    const chainSet = new Set(chain);
    const ahead = chain.filter((id) => !mainSet.has(id)).length;
    const behind = mainChain.filter((id) => !chainSet.has(id)).length;
    const forkPoint = chain.find((id) => mainSet.has(id)) ?? null;
    const role = r.s?.role ?? classifyRole(r.name, r.kind);
    const pr = r.kind === 'branch' && r.name !== 'main' ? prFor(r.name) : undefined;
    refs.push({
      name: r.name,
      kind: r.kind,
      role,
      snapshotId: r.snapshotId,
      channelTier: r.s?.channel_tier ?? null,
      codeVersion: r.s?.code_version ?? null,
      rowCount: r.s?.row_count ?? null,
      chain,
      ahead,
      behind,
      forkPoint,
      containedInMain: mainSet.has(r.snapshotId),
      fastForwardable: r.name !== 'main' && ahead > 0 && behind === 0 && !!mainTip,
      pr,
      quarantined: role === 'quarantined' || (!!pr && isChecksFailing(pr)),
    });
  }

  refs.sort((a, b) => {
    const ra = ROLE_ORDER[a.role] ?? 3;
    const rb = ROLE_ORDER[b.role] ?? 3;
    if (ra !== rb) return ra - rb;
    return a.name.localeCompare(b.name);
  });

  // Lane assignment: main history -> main; otherwise first branch (by role order) that reaches it.
  const laneOf = new Map<string, string>();
  for (const id of mainChain) laneOf.set(id, 'main');
  for (const r of refs) {
    if (r.kind !== 'branch' || r.name === 'main') continue;
    for (const id of r.chain) {
      if (!laneOf.has(id)) laneOf.set(id, r.name);
    }
  }
  for (const r of refs) {
    if (r.kind !== 'tag') continue;
    for (const id of r.chain) {
      if (!laneOf.has(id)) laneOf.set(id, `tag:${r.name}`);
    }
  }
  for (const s of ordered) {
    const id = String(s.snapshot_id);
    if (!laneOf.has(id)) laneOf.set(id, '~unreferenced');
  }

  const mergedPrs: TopologyModel['mergedPrs'] = [];
  for (const p of prs) {
    if (p.status !== 'MERGED') continue;
    const head = p.head_snapshots?.[fqn];
    if (head !== undefined && head !== null && mainSet.has(String(head))) {
      mergedPrs.push({ pr: p, snapshotId: String(head) });
    }
  }

  return { nodes, ordered, mainTip, mainChain, mainSet, refs, laneOf, mergedPrs };
}

export const ROLE_COLORS: Record<string, string> = {
  // Theme variables, so the graph reads on both themes (dark values are unchanged).
  production: 'var(--accent-blue)',
  lts: 'var(--accent-purple)',
  candidate: 'var(--accent-green)',
  branch: 'var(--accent-yellow)',
  quarantined: 'var(--accent-red)',
  release_tag: 'var(--graph-tag)',
  unreferenced: 'var(--text-muted)',
};

export function roleColor(role: string): string {
  return ROLE_COLORS[role] ?? ROLE_COLORS.branch;
}

export function roleLabel(role: string): string {
  switch (role) {
    case 'production':
      return 'production';
    case 'lts':
      return 'LTS (pinned)';
    case 'candidate':
      return 'candidate';
    case 'quarantined':
      return 'quarantined';
    case 'release_tag':
      return 'release tag';
    default:
      return 'branch';
  }
}
