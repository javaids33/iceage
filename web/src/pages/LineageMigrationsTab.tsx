import React, { useEffect, useState } from 'react';
import { ArrowRight, GitFork, Layers, Plus, RefreshCw, X } from 'lucide-react';
import { api } from '../api/client';
import type {
  BlastRadiusResponse,
  LineageResponse,
  MigrationMode,
  MigrationRecord,
} from '../api/types';
import { LineageDagSvg } from '../components/LineageDagSvg';
import { errorMessage, formatRelativeCountdown, formatTimestamp } from '../utils/format';

interface LineageMigrationsTabProps {
  catalogId: string;
  lineage: LineageResponse | null;
  migrations: MigrationRecord[];
  onRefresh: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const LineageMigrationsTab: React.FC<LineageMigrationsTabProps> = ({
  catalogId,
  lineage,
  migrations,
  onRefresh,
  notify,
}) => {
  const [selectedFqn, setSelectedFqn] = useState<string | null>(null);
  const [blastRadius, setBlastRadius] = useState<BlastRadiusResponse | null>(null);
  const [blastLoading, setBlastLoading] = useState(false);

  const [showNewMig, setShowNewMig] = useState(false);
  const [migName, setMigName] = useState('');
  const [v1Table, setV1Table] = useState('story.anomalies_v1');
  const [v2Table, setV2Table] = useState('story.anomalies');
  const [compatView, setCompatView] = useState('story.anomalies_legacy');
  const [migMode, setMigMode] = useState<MigrationMode>('compat_view');
  const [sunsetAt, setSunsetAt] = useState('');
  const [migNotes, setMigNotes] = useState('');
  const [creatingMig, setCreatingMig] = useState(false);
  const [migErr, setMigErr] = useState<string | null>(null);

  useEffect(() => {
    if (!selectedFqn && lineage?.nodes?.length) {
      setSelectedFqn(lineage.nodes[0].fqn);
    }
  }, [lineage, selectedFqn]);

  useEffect(() => {
    if (!selectedFqn) {
      setBlastRadius(null);
      return;
    }
    let cancelled = false;
    setBlastLoading(true);
    api
      .getBlastRadius(catalogId, selectedFqn)
      .then((res) => {
        if (!cancelled) setBlastRadius(res);
      })
      .catch(() => {
        if (!cancelled) setBlastRadius(null);
      })
      .finally(() => {
        if (!cancelled) setBlastLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [catalogId, selectedFqn]);

  async function handleAdvance(id: string) {
    try {
      const m = await api.advanceMigration(id);
      notify('ok', `Migration ${m.name} -> ${m.status}`);
      await onRefresh();
    } catch (err) {
      notify('error', 'Advance migration failed', errorMessage(err));
    }
  }

  async function handleRetire(id: string) {
    try {
      const m = await api.retireMigration(id);
      notify('info', `Migration ${m.name} retired (${m.status})`);
      await onRefresh();
    } catch (err) {
      notify('error', 'Retire migration failed', errorMessage(err));
    }
  }

  async function handleCreateMigration(e: React.FormEvent) {
    e.preventDefault();
    if (!migName.trim() || !v1Table.trim() || !v2Table.trim()) {
      setMigErr('Name, v1 table, and v2 table are required.');
      return;
    }
    setCreatingMig(true);
    setMigErr(null);
    try {
      await api.createMigration({
        name: migName.trim(),
        catalog_id: catalogId,
        v1_table: v1Table.trim(),
        v2_table: v2Table.trim(),
        compat_view: compatView.trim() || undefined,
        mode: migMode,
        sunset_at: sunsetAt.trim() ? new Date(sunsetAt).toISOString() : undefined,
        notes: migNotes.trim() || undefined,
      });
      setShowNewMig(false);
      setMigName('');
      notify('ok', 'Migration Created', migName.trim());
      await onRefresh();
    } catch (err) {
      setMigErr(errorMessage(err));
    } finally {
      setCreatingMig(false);
    }
  }

  return (
    <div className="stack-md" data-testid="lineage-migrations-tab">
      {/* Lineage DAG */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <GitFork size={16} />
            <span>Cross-Schema & Cross-Bucket Lineage DAG</span>
          </div>
          <div className="flex-row">
            <span className="text-muted text-sm">Blast-Radius Target:</span>
            <select
              className="select mono"
              style={{ width: 240 }}
              value={selectedFqn ?? ''}
              onChange={(e) => setSelectedFqn(e.target.value)}
              data-testid="blast-radius-select"
            >
              {!lineage?.nodes?.length && <option value="">No nodes</option>}
              {(lineage?.nodes ?? []).map((n) => (
                <option key={n.id} value={n.fqn}>
                  {n.catalog_id}.{n.fqn}
                </option>
              ))}
            </select>
            <button type="button" className="btn btn-sm" onClick={() => void onRefresh()}>
              <RefreshCw size={12} />
            </button>
          </div>
        </div>
        <div className="panel-body stack-md">
          <LineageDagSvg
            nodes={lineage?.nodes ?? []}
            edges={lineage?.edges ?? []}
            selectedFqn={selectedFqn}
            blastRadius={blastRadius}
            onSelectNode={(fqn) => setSelectedFqn(fqn)}
          />

          {/* Blast Radius Panel */}
          {selectedFqn && (
            <div className="panel" data-testid="blast-radius-panel">
              <div className="panel-header">
                <span>
                  Blast Radius Analysis · <span className="mono">{selectedFqn}</span>
                </span>
                {blastLoading && <span className="text-muted text-sm">Calculating...</span>}
              </div>
              <div className="panel-body">
                {blastRadius ? (
                  <div className="grid-4">
                    <div className="stat-card">
                      <div className="stat-label">Direct Dependents</div>
                      <div className="stat-value mono">
                        {blastRadius.direct_dependents.length}
                      </div>
                      <div className="text-muted text-sm mono">
                        {blastRadius.direct_dependents.join(', ') || 'None'}
                      </div>
                    </div>
                    <div className="stat-card">
                      <div className="stat-label">Transitive Dependents</div>
                      <div className="stat-value mono">
                        {blastRadius.transitive_dependents.length}
                      </div>
                      <div className="text-muted text-sm mono">
                        {blastRadius.transitive_dependents
                          .map((t) => (typeof t === 'string' ? t : `${t.fqn} (d=${t.depth})`))
                          .join(', ') || 'None'}
                      </div>
                    </div>
                    <div className="stat-card">
                      <div className="stat-label">Affected Schemas / Catalogs</div>
                      <div className="stat-value mono" style={{ fontSize: 15 }}>
                        {blastRadius.affected_schemas.join(', ') || 'None'}
                      </div>
                      <div className="text-muted text-sm mono">
                        Catalogs: {blastRadius.affected_catalogs.join(', ') || catalogId}
                      </div>
                    </div>
                    <div className="stat-card">
                      <div className="stat-label">Held / Views / Pipelines</div>
                      <div className="text-sm mono" style={{ marginTop: 6 }}>
                        Held: {blastRadius.held_tables.join(', ') || 'None'}
                      </div>
                      <div className="text-sm mono">
                        Views: {blastRadius.affected_views.join(', ') || 'None'}
                      </div>
                    </div>
                  </div>
                ) : (
                  <div className="text-muted text-sm">
                    Select a node to compute downstream blast radius.
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Dual-Version Migrations */}
      <div className="panel" data-testid="migrations-panel">
        <div className="panel-header">
          <div className="flex-row">
            <Layers size={16} />
            <span>Dual-Version Migrations (v1 + v2 Compatibility & Sunset)</span>
          </div>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => setShowNewMig(true)}
          >
            <Plus size={12} /> New Migration
          </button>
        </div>
        <div className="data-table-wrap">
          {migrations.length === 0 ? (
            <div className="empty-state">
              No dual-version schema migrations tracked. Create a <code>compat_view</code> or{' '}
              <code>dual_table</code> migration to manage legacy <code>v1</code> sunset dates.
            </div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>v1 -&gt; v2 Path</th>
                  <th>Mode</th>
                  <th>Status</th>
                  <th>Sunset Countdown</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {migrations.map((m) => (
                  <tr key={m.id}>
                    <td>
                      <div style={{ fontWeight: 600 }}>{m.name}</div>
                      {m.notes && <div className="text-muted text-sm">{m.notes}</div>}
                    </td>
                    <td className="mono text-sm">
                      {m.v1_table} <ArrowRight size={12} style={{ verticalAlign: 'middle' }} />{' '}
                      {m.v2_table}
                      {m.compat_view && (
                        <div className="text-muted">view: {m.compat_view}</div>
                      )}
                    </td>
                    <td>
                      <span className="pill pill-purple mono">{m.mode}</span>
                    </td>
                    <td>
                      <span
                        className={`pill ${
                          m.status === 'ACTIVE'
                            ? 'pill-blue'
                            : m.status === 'DEPRECATED'
                              ? 'pill-yellow'
                              : m.status === 'SUNSET_READY'
                                ? 'pill-red'
                                : 'pill-muted'
                        }`}
                      >
                        {m.status}
                      </span>
                    </td>
                    <td>
                      <div className="text-sm">{formatRelativeCountdown(m.sunset_at)}</div>
                      {m.sunset_at && (
                        <div className="text-muted text-sm">{formatTimestamp(m.sunset_at)}</div>
                      )}
                    </td>
                    <td>
                      {m.status !== 'RETIRED' && (
                        <div className="flex-row">
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() => void handleAdvance(m.id)}
                          >
                            Advance
                          </button>
                          <button
                            type="button"
                            className="btn btn-danger btn-sm"
                            onClick={() => void handleRetire(m.id)}
                          >
                            Retire
                          </button>
                        </div>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>

      {/* Create Migration Modal */}
      {showNewMig && (
        <div className="modal-backdrop" onClick={() => setShowNewMig(false)}>
          <div className="modal-card" style={{ maxWidth: 540 }} onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Create Dual-Version Migration</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowNewMig(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleCreateMigration(e)}>
              <div className="modal-body form-grid">
                {migErr && <div className="banner banner-error">{migErr}</div>}
                <div>
                  <label className="form-label">Migration Name</label>
                  <input
                    className="input"
                    placeholder="e.g. anomalies-v1-to-v2"
                    value={migName}
                    onChange={(e) => setMigName(e.target.value)}
                  />
                </div>
                <div className="grid-2">
                  <div>
                    <label className="form-label">Legacy v1 Table</label>
                    <input
                      className="input mono"
                      value={v1Table}
                      onChange={(e) => setV1Table(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Modern v2 Table</label>
                    <input
                      className="input mono"
                      value={v2Table}
                      onChange={(e) => setV2Table(e.target.value)}
                    />
                  </div>
                </div>
                <div className="grid-2">
                  <div>
                    <label className="form-label">Mode</label>
                    <select
                      className="select"
                      value={migMode}
                      onChange={(e) => setMigMode(e.target.value as MigrationMode)}
                    >
                      <option value="compat_view">compat_view (Iceberg View)</option>
                      <option value="dual_table">dual_table (Synchronized)</option>
                    </select>
                  </div>
                  <div>
                    <label className="form-label">Compatibility View (optional)</label>
                    <input
                      className="input mono"
                      value={compatView}
                      onChange={(e) => setCompatView(e.target.value)}
                    />
                  </div>
                </div>
                <div>
                  <label className="form-label">Sunset Date</label>
                  <input
                    type="date"
                    className="input"
                    value={sunsetAt}
                    onChange={(e) => setSunsetAt(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Notes</label>
                  <input
                    className="input"
                    value={migNotes}
                    onChange={(e) => setMigNotes(e.target.value)}
                  />
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowNewMig(false)}
                  disabled={creatingMig}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={creatingMig}>
                  {creatingMig ? 'Creating...' : 'Create Migration'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
