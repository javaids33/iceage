import React, { useMemo } from 'react';
import type { CommitNode } from '../api/types';
import { shortSha } from '../utils/format';
import { classifyRole } from './branchModel';

interface CommitDagSvgProps {
  snapshots: CommitNode[];
  selectedSnapshotId: string | number | null;
  onSelectSnapshot: (snapshotId: string | number) => void;
}

interface PositionedNode {
  node: CommitNode;
  idStr: string;
  lane: number;
  row: number;
  x: number;
  y: number;
  color: string;
}

const LANE_COLORS = [
  'var(--accent-cyan)',
  'var(--accent-red)',
  'var(--accent-purple)',
  'var(--accent-yellow)',
  'var(--accent-green)',
];

export const CommitDagSvg: React.FC<CommitDagSvgProps> = ({
  snapshots,
  selectedSnapshotId,
  onSelectSnapshot,
}) => {
  const layout = useMemo(() => {
    const sorted = [...snapshots].sort((a, b) => b.timestamp_ms - a.timestamp_ms);
    const idToNode = new Map<string, CommitNode>();
    for (const s of sorted) {
      idToNode.set(String(s.snapshot_id), s);
    }

    // Trace main lineage starting from whichever node has ref 'main'
    const mainNodes = new Set<string>();
    const mainTip = sorted.find((s) => s.refs.includes('main'));
    let cursor = mainTip ? String(mainTip.snapshot_id) : undefined;
    while (cursor && !mainNodes.has(cursor)) {
      mainNodes.add(cursor);
      const n = idToNode.get(cursor);
      cursor = n?.parent_snapshot_id ? String(n.parent_snapshot_id) : undefined;
    }

    // Assign lanes: main = 0, branches = 1, 2, ...
    const branchLanes = new Map<string, number>();
    let nextLane = 1;

    const getLane = (node: CommitNode): number => {
      const idStr = String(node.snapshot_id);
      if (mainNodes.has(idStr)) return 0;
      const branchRef = node.refs.find((r) => r !== 'main') ?? `orphan-${idStr}`;
      if (!branchLanes.has(branchRef)) {
        branchLanes.set(branchRef, nextLane);
        nextLane += 1;
      }
      return branchLanes.get(branchRef) ?? 1;
    };

    const rowHeight = 52;
    const laneSpacing = 28;
    const leftPad = 24;
    const topPad = 24;

    const positioned: PositionedNode[] = sorted.map((node, row) => {
      const lane = getLane(node);
      const hasBadRef = node.refs.some((r) => classifyRole(r, 'branch') === 'quarantined');
      const color =
        lane === 0
          ? 'var(--accent-cyan)'
          : hasBadRef
            ? 'var(--accent-red)'
            : LANE_COLORS[lane % LANE_COLORS.length];
      return {
        node,
        idStr: String(node.snapshot_id),
        lane,
        row,
        x: leftPad + lane * laneSpacing,
        y: topPad + row * rowHeight,
        color,
      };
    });

    const posMap = new Map<string, PositionedNode>();
    for (const p of positioned) {
      posMap.set(p.idStr, p);
    }

    const maxLane = positioned.reduce((m, p) => Math.max(m, p.lane), 0);
    const graphWidth = leftPad + (maxLane + 1) * laneSpacing + 16;
    const svgWidth = Math.max(580, graphWidth + 460);
    const svgHeight = Math.max(120, topPad + positioned.length * rowHeight + 12);

    return { positioned, posMap, graphWidth, svgWidth, svgHeight };
  }, [snapshots]);

  if (snapshots.length === 0) {
    return <div className="empty-state">No Iceberg snapshots discovered for this table yet.</div>;
  }

  return (
    <div style={{ overflowX: 'auto' }} data-testid="commit-dag-svg">
      <svg
        width="100%"
        viewBox={`0 0 ${layout.svgWidth} ${layout.svgHeight}`}
        preserveAspectRatio="xMinYMin meet"
        // Never upscale past natural size (keeps 12px text at 12px on wide screens);
        // shrink proportionally on narrow ones, scrolling below minWidth.
        style={{
          minWidth: Math.min(560, layout.svgWidth),
          maxWidth: layout.svgWidth,
          height: 'auto',
          display: 'block',
          color: 'var(--text-primary)',
        }}
      >
        {/* Parent -> Child edges */}
        {layout.positioned.map((p) => {
          const parentId = p.node.parent_snapshot_id ? String(p.node.parent_snapshot_id) : null;
          if (!parentId) return null;
          const parentPos = layout.posMap.get(parentId);
          if (!parentPos) return null;
          const midY = (p.y + parentPos.y) / 2;
          const pathD =
            p.x === parentPos.x
              ? `M ${p.x} ${p.y} L ${parentPos.x} ${parentPos.y}`
              : `M ${p.x} ${p.y} C ${p.x} ${midY}, ${parentPos.x} ${midY}, ${parentPos.x} ${parentPos.y}`;
          return (
            <path
              key={`${p.idStr}->${parentId}`}
              d={pathD}
              fill="none"
              stroke={p.color}
              strokeWidth={2.2}
              strokeOpacity={0.75}
            />
          );
        })}

        {/* Commit Nodes + Inline Summary */}
        {layout.positioned.map((p) => {
          const isSelected = String(selectedSnapshotId) === p.idStr;
          const textX = layout.graphWidth + 8;
          const ver = p.node.manifest?.version || p.node.summary?.['table-code.version'] || '';
          const kind = p.node.manifest?.kind || p.node.summary?.['table-code.kind'] || '';
          const refsText = p.node.refs.join(', ');
          return (
            <g
              key={p.idStr}
              style={{ cursor: 'pointer' }}
              onClick={() => onSelectSnapshot(p.node.snapshot_id)}
            >
              <rect
                x={textX - 8}
                y={p.y - 19}
                width={layout.svgWidth - textX}
                height={38}
                rx={6}
                fill={isSelected ? 'var(--accent-blue-bg)' : 'transparent'}
                stroke={isSelected ? 'var(--accent-blue)' : 'transparent'}
                strokeWidth={1}
              />
              <circle
                cx={p.x}
                cy={p.y}
                r={isSelected ? 7.5 : 6}
                fill={p.color}
                stroke="var(--bg-canvas)"
                strokeWidth={2}
              />
              {p.node.has_puffin_stats && (
                <circle
                  cx={p.x}
                  cy={p.y}
                  r={10}
                  fill="none"
                  stroke="var(--accent-green)"
                  strokeWidth={1.2}
                  strokeDasharray="2 2"
                />
              )}
              <text
                x={textX}
                y={p.y - 2}
                fontSize={12}
                fontFamily="ui-monospace, Menlo, Consolas, monospace"
                fontWeight={600}
                fill="currentColor"
              >
                {shortSha(p.idStr, 12)} · {p.node.operation}
                {ver ? ` · ${ver}` : ''}
                {kind ? ` (${kind})` : ''}
              </text>
              <text
                x={textX}
                y={p.y + 13}
                fontSize={11}
                fill="var(--text-secondary)"
                fontFamily="ui-monospace, Menlo, Consolas, monospace"
              >
                {refsText ? `[${refsText}] ` : ''}
                {p.node.code_status}
                {p.node.summary?.['total-records']
                  ? ` · rows: ${p.node.summary['total-records']}`
                  : ''}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
};
