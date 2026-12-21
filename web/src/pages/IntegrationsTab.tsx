import React, { useEffect, useState } from 'react';
import { Database, Play, Plus, RefreshCw, Trash2, Webhook, X } from 'lucide-react';
import { api } from '../api/client';
import type { ConnectorType, DataIntegration, IntegrationRun } from '../api/types';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

interface IntegrationsTabProps {
  catalogId: string;
  integrations: DataIntegration[];
  onRefresh: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const IntegrationsTab: React.FC<IntegrationsTabProps> = ({
  catalogId,
  integrations,
  onRefresh,
  notify,
}) => {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [runs, setRuns] = useState<IntegrationRun[]>([]);
  const [runsLoading, setRunsLoading] = useState(false);
  const [syncingId, setSyncingId] = useState<string | null>(null);

  // Add Connector Modal
  const [showAdd, setShowAdd] = useState(false);
  const [name, setName] = useState('');
  const [connectorType, setConnectorType] = useState<ConnectorType>('object_store');
  const [targetTable, setTargetTable] = useState('raw.ingested_events');
  const [writeMode, setWriteMode] = useState<'append' | 'overwrite'>('append');
  const [schedule, setSchedule] = useState('');
  const [triggerDownstream, setTriggerDownstream] = useState(true);
  const [sourceUri, setSourceUri] = useState('s3://warehouse/incoming/*.parquet');
  const [formatType, setFormatType] = useState('parquet');
  const [dbUrl, setDbUrl] = useState('postgres://user:pass@localhost:5432/app');
  const [dbQuery, setDbQuery] = useState('SELECT * FROM events');
  const [httpUrl, setHttpUrl] = useState('https://api.example.com/v1/records');
  const [jsonPointer, setJsonPointer] = useState('/data');
  const [saving, setSaving] = useState(false);
  const [formErr, setFormErr] = useState<string | null>(null);

  useEffect(() => {
    if (!selectedId && integrations.length > 0) {
      setSelectedId(integrations[0].id);
    }
  }, [integrations, selectedId]);

  useEffect(() => {
    if (!selectedId) {
      setRuns([]);
      return;
    }
    let cancelled = false;
    setRunsLoading(true);
    api
      .listIntegrationRuns(selectedId)
      .then((list) => {
        if (!cancelled) setRuns(list);
      })
      .catch(() => {
        if (!cancelled) setRuns([]);
      })
      .finally(() => {
        if (!cancelled) setRunsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedId]);

  async function handleRunSync(integ: DataIntegration) {
    setSyncingId(integ.id);
    try {
      const run = await api.runIntegration(integ.id);
      notify(
        run.status === 'SUCCEEDED' ? 'ok' : 'error',
        `Sync ${run.status}: ${integ.name}`,
        `Ingested ${run.rows_ingested} rows -> ${integ.target_table}`
      );
      setSelectedId(integ.id);
      const refreshedRuns = await api.listIntegrationRuns(integ.id);
      setRuns(refreshedRuns);
      await onRefresh();
    } catch (err) {
      notify('error', 'Integration sync failed', errorMessage(err));
    } finally {
      setSyncingId(null);
    }
  }

  async function handleDelete(integ: DataIntegration) {
    try {
      await api.deleteIntegration(integ.id);
      notify('info', 'Integration removed', integ.name);
      if (selectedId === integ.id) setSelectedId(null);
      await onRefresh();
    } catch (err) {
      notify('error', 'Delete failed', errorMessage(err));
    }
  }

  async function handleCreateSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!name.trim() || !targetTable.trim()) {
      setFormErr('Connector name and target table are required.');
      return;
    }
    setSaving(true);
    setFormErr(null);

    let config: Record<string, unknown> = {};
    if (connectorType === 'object_store') {
      config = { source_uri: sourceUri.trim(), format: formatType };
    } else if (connectorType === 'postgres' || connectorType === 'mysql') {
      config = { connection_url: dbUrl.trim(), query: dbQuery.trim() };
    } else {
      config = { url: httpUrl.trim(), json_pointer: jsonPointer.trim() };
    }

    try {
      const created = await api.createIntegration({
        name: name.trim(),
        connector_type: connectorType,
        config,
        target_catalog_id: catalogId,
        target_table: targetTable.trim(),
        write_mode: writeMode,
        schedule: schedule.trim() || undefined,
        trigger_downstream: triggerDownstream,
      });
      setShowAdd(false);
      setName('');
      notify('ok', 'Data Integration Added', `${created.name} -> ${created.target_table}`);
      await onRefresh();
      setSelectedId(created.id);
    } catch (err) {
      setFormErr(errorMessage(err));
    } finally {
      setSaving(false);
    }
  }

  const selectedInteg = integrations.find((i) => i.id === selectedId) ?? null;

  return (
    <div className="stack-md">
      <div className="panel" data-testid="integrations-panel">
        <div className="panel-header">
          <div className="flex-row">
            <Webhook size={16} />
            <span>Built-In Data Integrations ({integrations.length})</span>
          </div>
          <div className="flex-row">
            <button type="button" className="btn btn-sm" onClick={() => void onRefresh()}>
              <RefreshCw size={12} /> Refresh
            </button>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              data-testid="add-integration-btn"
              onClick={() => setShowAdd(true)}
            >
              <Plus size={12} /> Add Connector
            </button>
          </div>
        </div>
        <div className="data-table-wrap">
          {integrations.length === 0 ? (
            <div className="empty-state">
              No external data connectors configured yet. Add an S3/Azure/GCP/MinIO object-store,
              Postgres, MySQL, or HTTP REST API connector.
            </div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Connector</th>
                  <th>Target Table</th>
                  <th>Mode & Downstream</th>
                  <th>Last Run</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {integrations.map((integ) => (
                  <tr
                    key={integ.id}
                    onClick={() => setSelectedId(integ.id)}
                    style={{
                      cursor: 'pointer',
                      background: selectedId === integ.id ? 'var(--accent-blue-bg)' : undefined,
                    }}
                  >
                    <td style={{ fontWeight: 600 }}>{integ.name}</td>
                    <td>
                      <span className="pill pill-purple mono">{integ.connector_type}</span>
                    </td>
                    <td className="mono">
                      {integ.target_catalog_id}.{integ.target_table}
                    </td>
                    <td>
                      <span className="pill pill-muted">{integ.write_mode}</span>{' '}
                      {integ.trigger_downstream && (
                        <span className="pill pill-blue">auto-trigger DAG</span>
                      )}
                    </td>
                    <td className="text-sm text-muted">{formatTimestamp(integ.last_run_at)}</td>
                    <td onClick={(e) => e.stopPropagation()}>
                      <div className="flex-row">
                        <button
                          type="button"
                          className="btn btn-primary btn-sm"
                          data-testid={`sync-integration-${integ.id}`}
                          disabled={syncingId === integ.id}
                          onClick={() => void handleRunSync(integ)}
                        >
                          <Play size={12} />
                          {syncingId === integ.id ? 'Syncing...' : 'Run Sync Now'}
                        </button>
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => void handleDelete(integ)}
                          title="Delete connector"
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </div>

      {/* Selected Connector Run History */}
      {selectedInteg && (
        <div className="panel" data-testid="integration-runs-panel">
          <div className="panel-header">
            <span>
              Sync History · <strong>{selectedInteg.name}</strong>
            </span>
            <span className="mono text-sm text-muted">
              <Database size={12} style={{ verticalAlign: 'middle' }} />{' '}
              {selectedInteg.target_table}
            </span>
          </div>
          <div className="panel-body">
            {runsLoading ? (
              <div className="text-muted text-sm">Loading run history...</div>
            ) : runs.length === 0 ? (
              <div className="text-muted text-sm">
                No sync runs executed yet. Click <strong>Run Sync Now</strong> to ingest data.
              </div>
            ) : (
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Status</th>
                    <th>Rows Ingested</th>
                    <th>Snapshot ID</th>
                    <th>Downstream MVs Triggered</th>
                    <th>Started</th>
                    <th>Error</th>
                  </tr>
                </thead>
                <tbody>
                  {runs.map((r) => (
                    <tr key={r.id}>
                      <td>
                        <span
                          className={`pill ${
                            r.status === 'SUCCEEDED'
                              ? 'pill-green'
                              : r.status === 'FAILED'
                                ? 'pill-red'
                                : 'pill-blue'
                          }`}
                        >
                          {r.status}
                        </span>
                      </td>
                      <td className="mono">{r.rows_ingested}</td>
                      <td className="mono">{shortSha(r.snapshot_id, 14)}</td>
                      <td className="mono text-sm">
                        {r.downstream_triggered.length > 0
                          ? r.downstream_triggered.join(', ')
                          : '—'}
                        {r.downstream_status === 'FAILED' && (
                          <span className="pill pill-red" style={{ marginLeft: 6 }}>
                            downstream failed
                          </span>
                        )}
                      </td>
                      <td className="text-sm text-muted">{formatTimestamp(r.started_at)}</td>
                      <td className="text-sm" style={{ color: 'var(--accent-red)' }}>
                        {[r.error, ...(r.downstream_errors ?? [])].filter(Boolean).join('; ') ||
                          '—'}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </div>
      )}

      {/* Add Connector Modal */}
      {showAdd && (
        <div className="modal-backdrop" onClick={() => setShowAdd(false)}>
          <div className="modal-card" onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Add Data Integration Connector</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowAdd(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleCreateSubmit(e)}>
              <div className="modal-body form-grid">
                {formErr && <div className="banner banner-error">{formErr}</div>}
                <div className="grid-2">
                  <div>
                    <label className="form-label">Connector Name</label>
                    <input
                      className="input"
                      placeholder="e.g. s3-orders-ingest"
                      value={name}
                      onChange={(e) => setName(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Source Type</label>
                    <select
                      className="select"
                      value={connectorType}
                      onChange={(e) => setConnectorType(e.target.value as ConnectorType)}
                    >
                      <option value="object_store">Object Store (S3 / Azure / GCP / MinIO)</option>
                      <option value="postgres">PostgreSQL</option>
                      <option value="mysql">MySQL</option>
                      <option value="http_api">HTTP / REST API</option>
                    </select>
                  </div>
                </div>

                {connectorType === 'object_store' && (
                  <div className="grid-2">
                    <div>
                      <label className="form-label">Source URI / Prefix</label>
                      <input
                        className="input mono"
                        value={sourceUri}
                        onChange={(e) => setSourceUri(e.target.value)}
                      />
                    </div>
                    <div>
                      <label className="form-label">File Format</label>
                      <select
                        className="select"
                        value={formatType}
                        onChange={(e) => setFormatType(e.target.value)}
                      >
                        <option value="parquet">Parquet</option>
                        <option value="csv">CSV</option>
                        <option value="json">JSON / JSONL</option>
                      </select>
                    </div>
                  </div>
                )}

                {(connectorType === 'postgres' || connectorType === 'mysql') && (
                  <div className="form-grid">
                    <div>
                      <label className="form-label">Connection URI</label>
                      <input
                        className="input mono"
                        value={dbUrl}
                        onChange={(e) => setDbUrl(e.target.value)}
                      />
                    </div>
                    <div>
                      <label className="form-label">SQL Extract Query</label>
                      <textarea
                        className="textarea"
                        rows={3}
                        value={dbQuery}
                        onChange={(e) => setDbQuery(e.target.value)}
                      />
                    </div>
                  </div>
                )}

                {connectorType === 'http_api' && (
                  <div className="grid-2">
                    <div>
                      <label className="form-label">Endpoint URL</label>
                      <input
                        className="input mono"
                        value={httpUrl}
                        onChange={(e) => setHttpUrl(e.target.value)}
                      />
                    </div>
                    <div>
                      <label className="form-label">JSON Pointer (array path)</label>
                      <input
                        className="input mono"
                        value={jsonPointer}
                        onChange={(e) => setJsonPointer(e.target.value)}
                      />
                    </div>
                  </div>
                )}

                <div className="grid-3">
                  <div>
                    <label className="form-label">Target Iceberg Table</label>
                    <input
                      className="input mono"
                      value={targetTable}
                      onChange={(e) => setTargetTable(e.target.value)}
                    />
                  </div>
                  <div>
                    <label className="form-label">Write Mode</label>
                    <select
                      className="select"
                      value={writeMode}
                      onChange={(e) => setWriteMode(e.target.value as 'append' | 'overwrite')}
                    >
                      <option value="append">append</option>
                      <option value="overwrite">overwrite</option>
                    </select>
                  </div>
                  <div>
                    <label className="form-label">Schedule (optional)</label>
                    <input
                      className="input mono"
                      placeholder="*/30 * * * *"
                      value={schedule}
                      onChange={(e) => setSchedule(e.target.value)}
                    />
                  </div>
                </div>

                <label className="flex-row" style={{ cursor: 'pointer' }}>
                  <input
                    type="checkbox"
                    checked={triggerDownstream}
                    onChange={(e) => setTriggerDownstream(e.target.checked)}
                  />
                  <span>Automatically trigger downstream DAG / Materialized Views after ingest</span>
                </label>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowAdd(false)}
                  disabled={saving}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={saving}>
                  {saving ? 'Saving...' : 'Create Connector'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
};
