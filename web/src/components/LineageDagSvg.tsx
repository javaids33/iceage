import React, { useMemo } from 'react';
import type { BlastRadiusResponse, LineageEdge, LineageNode } from '../api/types';

interface LineageDagSvgProps {
  nodes: LineageNode[];
  edges: LineageEdge[];
  selectedFqn: string | null;
  blastRadius: BlastRadiusResponse | null;
  onSelectNode: (fqn: string) => void;
}

export const LineageDagSvg: React.FC<LineageDagSvgProps> = ({
  nodes,
  edges,
  selectedFqn,
  blastRadius,
  onSelectNode,
}) => {
  const layout = useMemo(() => {
    const inDeg = new Map<string, number>();
    const outAdj = new Map<string, string[]>();
    const byId = new Map<string, LineageNode>();

    for (const n of nodes) {
      byId.set(n.id, n);
      byId.set(n.fqn, n);
      inDeg.set(n.id, 0);
      outAdj.set(n.id, []);
    }

    const resolvedEdges: Array<{ fromId: string; toId: string; edge: LineageEdge }> = [];
    for (const e of edges) {
      const src = byId.get(e.from);
      const dst = byId.get(e.to);
      if (!src || !dst) continue;
      resolvedEdges.push({ fromId: src.id, toId: dst.id, edge: e });
      outAdj.get(src.id)?.push(dst.id);
      inDeg.set(dst.id, (inDeg.get(dst.id) ?? 0) + 1);
    }

    // BFS topological layer assignment
    const layer = new Map<string, number>();
    const queue: string[] = [];
    for (const n of nodes) {
      if ((inDeg.get(n.id) ?? 0) === 0) {
        layer.set(n.id, 0);
        queue.push(n.id);
      }
    }
    let idx = 0;
    while (idx < queue.length) {
      const cur = queue[idx++];
      const curL = layer.get(cur) ?? 0;
      for (const nxt of outAdj.get(cur) ?? []) {
        const nextL = Math.max(layer.get(nxt) ?? 0, curL + 1);
        layer.set(nxt, nextL);
        if (!queue.includes(nxt)) queue.push(nxt);
      }
    }
    for (const n of nodes) {
      if (!layer.has(n.id)) layer.set(n.id, 0);
    }

    const columns = new Map<number, LineageNode[]>();
    let maxLayer = 0;
    for (const n of nodes) {
      const l = layer.get(n.id) ?? 0;
      maxLayer = Math.max(maxLayer, l);
      const arr = columns.get(l) ?? [];
      arr.push(n);
      columns.set(l, arr);
    }

    const nodeW = 210;
    const nodeH = 58;
    const colGap = 72;
    const rowGap = 20;
    const pad = 24;

    const coords = new Map<string, { x: number; y: number; node: LineageNode }>();
    let maxRows = 1;
    for (let l = 0; l <= maxLayer; l++) {
      const colNodes = columns.get(l) ?? [];
      maxRows = Math.max(maxRows, colNodes.length);
      colNodes.forEach((node, r) => {
        coords.set(node.id, {
          x: pad + l * (nodeW + colGap),
          y: pad + r * (nodeH + rowGap),
          node,
        });
      });
    }

    const width = Math.max(640, pad * 2 + (maxLayer + 1) * nodeW + maxLayer * colGap);
    const height = Math.max(220, pad * 2 + maxRows * nodeH + Math.max(0, maxRows - 1) * rowGap);

    return { coords, resolvedEdges, nodeW, nodeH, width, height };
  }, [nodes, edges]);

  if (nodes.length === 0) {
    return (
      <div className="empty-state">
        No lineage dependencies discovered yet. Tables with <code>manifest.inputs</code> or data
        integrations will appear here.
      </div>
    );
  }

  const directSet = new Set(blastRadius?.direct_dependents ?? []);
  const transSet = new Set(
    (blastRadius?.transitive_dependents ?? []).map((t) => (typeof t === 'string' ? t : t.fqn))
  );

  return (
    <div style={{ overflowX: 'auto' }} data-testid="lineage-dag-svg">
      <svg
        width="100%"
        viewBox={`0 0 ${layout.width} ${layout.height}`}
        preserveAspectRatio="xMinYMin meet"
        style={{
          minWidth: Math.min(620, layout.width),
          maxWidth: layout.width,
          height: 'auto',
          display: 'block',
          margin: '0 auto',
        }}
      >
        <defs>
          <marker
            id="lineage-arrow"
            markerWidth="8"
            markerHeight="8"
            refX="7"
            refY="4"
            orient="auto"
          >
            <path d="M0,0 L8,4 L0,8 Z" fill="#6e7681" />
          </marker>
          <marker
            id="lineage-arrow-hot"
            markerWidth="8"
            markerHeight="8"
            refX="7"
            refY="4"
            orient="auto"
          >
            <path d="M0,0 L8,4 L0,8 Z" fill="#f85149" />
          </marker>
        </defs>

        {layout.resolvedEdges.map(({ fromId, toId, edge }, i) => {
          const a = layout.coords.get(fromId);
          const b = layout.coords.get(toId);
          if (!a || !b) return null;
          const x1 = a.x + layout.nodeW;
          const y1 = a.y + layout.nodeH / 2;
          const x2 = b.x;
          const y2 = b.y + layout.nodeH / 2;
          const cx = (x1 + x2) / 2;
          const isHot =
            (selectedFqn === a.node.fqn || directSet.has(a.node.fqn) || transSet.has(a.node.fqn)) &&
            (directSet.has(b.node.fqn) || transSet.has(b.node.fqn));
          return (
            <g key={`${fromId}->${toId}-${i}`}>
              <path
                d={`M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`}
                fill="none"
                stroke={isHot ? '#f85149' : '#484f58'}
                strokeWidth={isHot ? 2.4 : 1.6}
                markerEnd={isHot ? 'url(#lineage-arrow-hot)' : 'url(#lineage-arrow)'}
              />
              {edge.alias && (
                <text x={cx} y={(y1 + y2) / 2 - 5} fontSize={10} fill="#8b949e" textAnchor="middle">
                  {edge.alias}
                </text>
              )}
            </g>
          );
        })}

        {Array.from(layout.coords.values()).map(({ x, y, node }) => {
          const isSelected = selectedFqn === node.fqn;
          const isDirect = directSet.has(node.fqn);
          const isTrans = !isDirect && transSet.has(node.fqn);
          const border = isSelected
            ? '#58a6ff'
            : isDirect
              ? '#d29922'
              : isTrans
                ? '#f85149'
                : '#30363d';
          const fill = isSelected
            ? 'rgba(88, 166, 255, 0.14)'
            : isDirect
              ? 'rgba(210, 153, 34, 0.12)'
              : isTrans
                ? 'rgba(248, 81, 73, 0.12)'
                : 'rgba(22, 27, 34, 0.85)';

          return (
            <g
              key={node.id}
              style={{ cursor: 'pointer' }}
              onClick={() => onSelectNode(node.fqn)}
            >
              <rect
                x={x}
                y={y}
                width={layout.nodeW}
                height={layout.nodeH}
                rx={8}
                fill={fill}
                stroke={border}
                strokeWidth={isSelected || isDirect || isTrans ? 2 : 1.2}
              />
              <text
                x={x + 10}
                y={y + 21}
                fontSize={12.5}
                fontWeight={600}
                fontFamily="ui-monospace, Menlo, Consolas, monospace"
                fill="#f0f6fc"
              >
                {node.fqn.length > 25 ? `${node.fqn.slice(0, 24)}…` : node.fqn}
              </text>
              <text x={x + 10} y={y + 40} fontSize={10.5} fill="#8b949e">
                {node.catalog_id} · {node.node_type}
                {node.hold ? ' · HOLD' : ''}
              </text>
            </g>
          );
        })}
      </svg>
    </div>
  );
};
