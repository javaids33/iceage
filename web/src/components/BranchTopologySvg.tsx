import React, { useMemo } from 'react';
import type { TopologyModel } from './branchModel';
import { ROLE_COLORS, roleColor } from './branchModel';
import { formatTimestamp, plural, shortSha } from '../utils/format';
import { prStatusLabel } from '../utils/prStatus';

interface BranchTopologySvgProps {
  model: TopologyModel;
  selectedRef: string | null;
  selectedSnapshot: string | null;
  onSelectRef: (name: string) => void;
  onSelectSnapshot: (id: string) => void;
}

interface Lane {
  key: string;
  label: string;
  sub: string;
  color: string;
  quarantined: boolean;
}

const GUTTER = 180;
const MIN_COL_W = 68;
const MAX_COL_W = 150;
const LANE_H = 46;
const TOP = 30;
const RIGHT_PAD = 190;
const MONO = 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';

function pillWidth(text: string): number {
  return Math.max(28, text.length * 6.6 + 14);
}

/**
 * Horizontal swim-lane view of an Iceberg table's branches and tags.
 * Time flows left → right; each branch gets a lane; tags sit in a top lane.
 * Rendered at natural pixel size inside a horizontally scrollable container so
 * text stays legible regardless of snapshot count.
 */
export const BranchTopologySvg: React.FC<BranchTopologySvgProps> = ({
  model,
  selectedRef,
  selectedSnapshot,
  onSelectRef,
  onSelectSnapshot,
}) => {
  const layout = useMemo(() => {
    const tags = model.refs.filter((r) => r.kind === 'tag');
    const branches = model.refs.filter((r) => r.kind === 'branch');
    const lanes: Lane[] = [];
    if (tags.length > 0) {
      lanes.push({
        key: '~tags',
        label: 'tags',
        sub: `${tags.length} immutable`,
        color: ROLE_COLORS.release_tag,
        quarantined: false,
      });
    }
    for (const b of branches) {
      const sub =
        b.name === 'main'
          ? plural(model.mainChain.length, 'snapshot')
          : b.containedInMain
            ? b.role === 'lts'
              ? `pinned · ${b.behind} behind`
              : `in main · ${b.behind} behind`
            : `+${b.ahead} / −${b.behind} vs main`;
      lanes.push({
        key: b.name,
        label: b.name,
        sub,
        color: roleColor(b.role === 'production' ? 'production' : b.quarantined ? 'quarantined' : b.role),
        quarantined: b.quarantined,
      });
    }
    const hasUnref = [...model.laneOf.values()].some((l) => l === '~unreferenced' || l.startsWith('tag:'));
    if (hasUnref) {
      lanes.push({
        key: '~unreferenced',
        label: '(unreferenced)',
        sub: 'dropped / expired refs',
        color: ROLE_COLORS.unreferenced,
        quarantined: false,
      });
    }

    const laneIndex = new Map<string, number>();
    lanes.forEach((l, i) => laneIndex.set(l.key, i));
    const laneY = (key: string): number => {
      const k = key.startsWith('tag:') ? '~unreferenced' : key;
      const i = laneIndex.get(k) ?? laneIndex.get('~unreferenced') ?? 0;
      return TOP + i * LANE_H + LANE_H / 2;
    };
    const laneColor = (key: string): string => {
      const k = key.startsWith('tag:') ? '~unreferenced' : key;
      return lanes.find((l) => l.key === k)?.color ?? ROLE_COLORS.unreferenced;
    };

    // Spread columns out when there are few snapshots so the diagram fills the panel.
    const colW = Math.max(MIN_COL_W, Math.min(MAX_COL_W, Math.floor(900 / Math.max(1, model.ordered.length))));
    const colOf = new Map<string, number>();
    model.ordered.forEach((n, i) => colOf.set(String(n.snapshot_id), i));
    const xOf = (id: string) => GUTTER + 30 + (colOf.get(id) ?? 0) * colW;

    const pos = new Map<string, { x: number; y: number; lane: string; color: string }>();
    for (const n of model.ordered) {
      const id = String(n.snapshot_id);
      const lane = model.laneOf.get(id) ?? '~unreferenced';
      pos.set(id, { x: xOf(id), y: laneY(lane), lane, color: laneColor(lane) });
    }

    const width = GUTTER + 30 + Math.max(1, model.ordered.length) * colW + RIGHT_PAD;
    const height = TOP + lanes.length * LANE_H + 14;
    return { lanes, laneY, pos, width, height, tags, branches, colW };
  }, [model]);

  const mergedBySnap = useMemo(() => {
    const m = new Map<string, number[]>();
    for (const { pr, snapshotId } of model.mergedPrs) {
      const arr = m.get(snapshotId) ?? [];
      arr.push(pr.number);
      m.set(snapshotId, arr);
    }
    return m;
  }, [model.mergedPrs]);

  const { lanes, laneY, pos, width, height, tags, branches, colW } = layout;

  return (
    <div className="topology-wrap" data-testid="branch-topology-svg">
      <svg
        width={width}
        height={height}
        viewBox={`0 0 ${width} ${height}`}
        preserveAspectRatio="xMinYMin meet"
        style={{ display: 'block', color: 'var(--text-primary)' }}
        role="img"
        aria-label="Iceberg branch and tag topology"
      >
        <defs>
          <marker id="topo-arrow" markerWidth="7" markerHeight="7" refX="6" refY="3.5" orient="auto">
            <path d="M0,0 L7,3.5 L0,7 z" fill="var(--text-muted)" />
          </marker>
        </defs>

        {/* Time axis */}
        <text x={GUTTER + 20} y={14} fontSize={10.5} fill="var(--text-muted)" fontFamily={MONO}>
          older
        </text>
        <line
          x1={GUTTER + 56}
          y1={10}
          x2={width - RIGHT_PAD + 10}
          y2={10}
          stroke="var(--border-default)"
          strokeWidth={1}
          markerEnd="url(#topo-arrow)"
        />
        <text x={width - RIGHT_PAD + 18} y={14} fontSize={10.5} fill="var(--text-muted)" fontFamily={MONO}>
          newer
        </text>

        {/* Lane backgrounds + labels */}
        {lanes.map((l, i) => {
          const y = TOP + i * LANE_H;
          const isSel = selectedRef === l.key;
          const clickable = !l.key.startsWith('~');
          return (
            <g
              key={l.key}
              style={{ cursor: clickable ? 'pointer' : 'default' }}
              onClick={() => clickable && onSelectRef(l.key)}
            >
              <rect
                x={0}
                y={y + 2}
                width={width}
                height={LANE_H - 4}
                rx={6}
                fill={
                  isSel
                    ? 'var(--accent-blue-bg)'
                    : l.quarantined
                      ? 'var(--accent-red-bg)'
                      : i % 2 === 0
                        ? 'var(--bg-subtle)'
                        : 'transparent'
                }
                stroke={isSel ? 'var(--accent-blue)' : 'none'}
                strokeWidth={1}
              />
              <rect x={6} y={y + 10} width={4} height={LANE_H - 20} rx={2} fill={l.color} />
              <text x={18} y={y + 20} fontSize={12.5} fontWeight={600} fontFamily={MONO} fill="currentColor">
                {l.label.length > 22 ? `${l.label.slice(0, 21)}…` : l.label}
              </text>
              <text x={18} y={y + 35} fontSize={10.5} fill="var(--text-secondary)">
                {l.sub}
              </text>
              {/* lane guide line */}
              <line
                x1={GUTTER}
                y1={y + LANE_H / 2}
                x2={width - 12}
                y2={y + LANE_H / 2}
                stroke={l.color}
                strokeOpacity={0.15}
                strokeDasharray="2 5"
              />
            </g>
          );
        })}

        {/* Parent → child edges */}
        {model.ordered.map((n) => {
          const id = String(n.snapshot_id);
          const parent = n.parent_snapshot_id;
          if (parent === undefined || parent === null || parent === '') return null;
          const pp = pos.get(String(parent));
          const cp = pos.get(id);
          if (!pp || !cp) return null;
          const d =
            pp.y === cp.y
              ? `M ${pp.x} ${pp.y} L ${cp.x} ${cp.y}`
              : `M ${pp.x} ${pp.y} C ${pp.x + colW * 0.6} ${pp.y}, ${cp.x - colW * 0.6} ${cp.y}, ${cp.x} ${cp.y}`;
          const quarantinedLane = lanes.find((l) => l.key === cp.lane)?.quarantined;
          return (
            <path
              key={`e-${id}`}
              d={d}
              fill="none"
              stroke={cp.color}
              strokeWidth={2.4}
              strokeOpacity={0.85}
              strokeDasharray={quarantinedLane ? '5 4' : undefined}
            />
          );
        })}

        {/* Branch pointers that sit on a snapshot in another lane (e.g. lts_v1 pinned on main history) */}
        {branches.map((b) => {
          if (b.name === 'main') return null;
          const tip = pos.get(b.snapshotId);
          if (!tip || tip.lane === b.name) return null;
          const ly = laneY(b.name);
          const color = roleColor(b.quarantined ? 'quarantined' : b.role);
          return (
            <g key={`ptr-${b.name}`} style={{ cursor: 'pointer' }} onClick={() => onSelectRef(b.name)}>
              <line
                x1={tip.x}
                y1={tip.y}
                x2={tip.x}
                y2={ly}
                stroke={color}
                strokeWidth={1.6}
                strokeDasharray="3 3"
              />
              <circle cx={tip.x} cy={ly} r={6} fill="var(--bg-canvas)" stroke={color} strokeWidth={2} />
            </g>
          );
        })}

        {/* Tag diamonds */}
        {tags.length > 0 &&
          (() => {
            const byTip = new Map<string, string[]>();
            for (const t of tags) {
              const arr = byTip.get(t.snapshotId) ?? [];
              arr.push(t.name);
              byTip.set(t.snapshotId, arr);
            }
            const ty = laneY('~tags');
            return [...byTip.entries()].map(([snap, names]) => {
              const tip = pos.get(snap);
              if (!tip) return null;
              const label = names.join(', ');
              const isSel = names.includes(selectedRef ?? '');
              return (
                <g key={`tag-${snap}`} style={{ cursor: 'pointer' }} onClick={() => onSelectRef(names[0])}>
                  <line
                    x1={tip.x}
                    y1={ty}
                    x2={tip.x}
                    y2={tip.y}
                    stroke={ROLE_COLORS.release_tag}
                    strokeWidth={1.4}
                    strokeDasharray="2 3"
                  />
                  <rect
                    x={tip.x - 6}
                    y={ty - 6}
                    width={12}
                    height={12}
                    transform={`rotate(45 ${tip.x} ${ty})`}
                    fill={ROLE_COLORS.release_tag}
                    stroke={isSel ? 'var(--accent-blue)' : 'var(--bg-canvas)'}
                    strokeWidth={2}
                  />
                  <text x={tip.x + 12} y={ty + 4} fontSize={11} fontFamily={MONO} fill="currentColor">
                    {label}
                  </text>
                </g>
              );
            });
          })()}

        {/* Snapshot nodes */}
        {model.ordered.map((n) => {
          const id = String(n.snapshot_id);
          const p = pos.get(id);
          if (!p) return null;
          const isSel = selectedSnapshot === id;
          const merged = mergedBySnap.get(id);
          const rows = n.summary?.['total-records'];
          const ver = n.manifest?.version ?? n.summary?.['table-code.version'];
          return (
            <g key={`n-${id}`} style={{ cursor: 'pointer' }} onClick={() => onSelectSnapshot(id)}>
              <title>
                {`snapshot ${id}\n${n.operation} · ${formatTimestamp(n.timestamp_ms)}${
                  ver ? `\nversion ${ver}` : ''
                }${rows ? `\nrows ${rows}` : ''}\n${n.code_status}`}
              </title>
              {merged && (
                <circle cx={p.x} cy={p.y} r={12} fill="none" stroke={ROLE_COLORS.candidate} strokeWidth={1.5} />
              )}
              <circle
                cx={p.x}
                cy={p.y}
                r={isSel ? 8 : 6.5}
                fill={p.color}
                stroke={isSel ? 'var(--text-primary)' : 'var(--bg-canvas)'}
                strokeWidth={2}
              />
              <text
                x={p.x}
                y={p.y + 21}
                textAnchor="middle"
                fontSize={9.5}
                fontFamily={MONO}
                fill="var(--text-muted)"
              >
                {shortSha(id, 7)}
              </text>
              {merged && (
                <text
                  x={p.x}
                  y={p.y - 15}
                  textAnchor="middle"
                  fontSize={9.5}
                  fontWeight={600}
                  fill={ROLE_COLORS.candidate}
                >
                  {`merged #${merged.join(', #')}`}
                </text>
              )}
            </g>
          );
        })}

        {/* Head labels (branch name at its tip) */}
        {branches.map((b) => {
          const tip = pos.get(b.snapshotId);
          if (!tip) return null;
          const onOwnLane = tip.lane === b.name || b.name === 'main';
          const y = onOwnLane ? tip.y : laneY(b.name);
          const text =
            b.pr && b.name !== 'main' ? `${b.name} · PR #${b.pr.number} ${prStatusLabel(b.pr.status)}` : `${b.name}${b.name === 'main' ? ' (HEAD)' : ''}`;
          const w = pillWidth(text);
          const color = roleColor(b.name === 'main' ? 'production' : b.quarantined ? 'quarantined' : b.role);
          const isSel = selectedRef === b.name;
          return (
            <g key={`head-${b.name}`} style={{ cursor: 'pointer' }} onClick={() => onSelectRef(b.name)}>
              <rect
                x={tip.x + 12}
                y={y - 9}
                width={w}
                height={18}
                rx={9}
                fill="var(--bg-canvas)"
                stroke={color}
                strokeWidth={isSel ? 2 : 1.2}
              />
              <text x={tip.x + 19} y={y + 4} fontSize={11} fontFamily={MONO} fontWeight={600} fill={color}>
                {text}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
};

export const TopologyLegend: React.FC = () => (
  <div className="topology-legend">
    <span>
      <i className="legend-swatch" style={{ background: ROLE_COLORS.production }} /> main (production)
    </span>
    <span>
      <i className="legend-swatch" style={{ background: ROLE_COLORS.lts }} /> LTS branch (pinned)
    </span>
    <span>
      <i className="legend-swatch" style={{ background: ROLE_COLORS.candidate }} /> candidate / feature
    </span>
    <span>
      <i className="legend-swatch" style={{ background: ROLE_COLORS.quarantined }} /> quarantined / checks failing
    </span>
    <span>
      <i className="legend-swatch" style={{ background: ROLE_COLORS.release_tag, borderRadius: 2, transform: 'rotate(45deg)' }} /> tag (immutable)
    </span>
    <span>
      <i className="legend-swatch" style={{ border: `2px solid ${ROLE_COLORS.lts}`, background: 'transparent' }} /> ref pointing at a snapshot in another lane
    </span>
    <span>
      <i className="legend-swatch" style={{ border: `1.5px solid ${ROLE_COLORS.candidate}`, background: 'transparent', width: 12, height: 12 }} /> merged PR (fast-forward)
    </span>
  </div>
);
