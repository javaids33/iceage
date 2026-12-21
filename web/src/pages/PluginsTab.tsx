import React, { useEffect, useState } from 'react';
import { CheckCircle2, Play, Puzzle, RefreshCw, Search, XCircle } from 'lucide-react';
import { api } from '../api/client';
import type { PluginExecuteResult, PluginItem } from '../api/types';
import { errorMessage, plural } from '../utils/format';

interface PluginsTabProps {
  catalogId: string;
  plugins: PluginItem[];
  onRefresh: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

export const PluginsTab: React.FC<PluginsTabProps> = ({
  catalogId,
  plugins,
  onRefresh,
  notify,
}) => {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [actionName, setActionName] = useState('compile_and_test');
  const [inputsJson, setInputsJson] = useState(
    '{\n  "project_dir": "./plugins/dbt-iceage/sample_project",\n  "select": "stg_orders"\n}'
  );
  const [running, setRunning] = useState(false);
  const [discovering, setDiscovering] = useState(false);
  const [execResult, setExecResult] = useState<PluginExecuteResult | null>(null);

  useEffect(() => {
    if (!selectedId && plugins.length > 0) {
      setSelectedId(plugins[0].id);
    }
  }, [plugins, selectedId]);

  const selectedPlugin = plugins.find((p) => p.id === selectedId) ?? null;

  useEffect(() => {
    if (selectedPlugin?.actions?.length) {
      setActionName(selectedPlugin.actions[0].name);
    }
  }, [selectedPlugin]);

  async function handleDiscover() {
    setDiscovering(true);
    try {
      const found = await api.discoverPlugins();
      notify('ok', 'Plugin Discovery Complete', `Discovered ${plural(found.length, 'plugin')}`);
      await onRefresh();
    } catch (err) {
      notify('error', 'Discovery failed', errorMessage(err));
    } finally {
      setDiscovering(false);
    }
  }

  async function handleToggle(plugin: PluginItem) {
    try {
      await api.togglePlugin(plugin.id, !plugin.enabled);
      notify('info', `${plugin.name} ${!plugin.enabled ? 'Enabled' : 'Disabled'}`);
      await onRefresh();
    } catch (err) {
      notify('error', 'Toggle failed', errorMessage(err));
    }
  }

  async function handleExecute(e: React.FormEvent) {
    e.preventDefault();
    if (!selectedPlugin) return;
    setRunning(true);
    setExecResult(null);
    try {
      const parsed = inputsJson.trim() ? (JSON.parse(inputsJson) as Record<string, unknown>) : {};
      const res = await api.executePlugin(selectedPlugin.id, {
        action: actionName,
        inputs: parsed,
        context: { catalog_id: catalogId },
      });
      setExecResult(res);
      notify(
        res.status === 'passed' || res.status === 'ok' ? 'ok' : 'warn',
        `Plugin ${selectedPlugin.name}: ${res.status}`,
        `Action: ${actionName}`
      );
    } catch (err) {
      notify('error', 'Plugin execution failed', errorMessage(err));
    } finally {
      setRunning(false);
    }
  }

  return (
    <div className="split-explorer" data-testid="plugins-tab">
      {/* Plugin Registry */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <Puzzle size={16} />
            <span>Plugin Registry ({plugins.length})</span>
          </div>
          <button
            type="button"
            className="btn btn-sm"
            onClick={() => void handleDiscover()}
            disabled={discovering}
          >
            <Search size={12} /> {discovering ? 'Scanning...' : 'Discover'}
          </button>
        </div>
        <div className="panel-body stack-sm" style={{ padding: 10 }}>
          {plugins.length === 0 ? (
            <div className="empty-state">
              No plugins registered. Click <strong>Discover</strong> to scan{' '}
              <code>./plugins/*/iceage-plugin.yaml</code>.
            </div>
          ) : (
            plugins.map((p) => (
              <div
                key={p.id}
                onClick={() => setSelectedId(p.id)}
                style={{
                  padding: 10,
                  borderRadius: 6,
                  cursor: 'pointer',
                  border:
                    selectedId === p.id
                      ? '1px solid var(--accent-blue)'
                      : '1px solid var(--border-muted)',
                  background: selectedId === p.id ? 'var(--accent-blue-bg)' : 'var(--bg-subtle)',
                }}
              >
                <div className="flex-between">
                  <div>
                    <strong>{p.name}</strong>{' '}
                    <span className="mono text-muted text-sm">v{p.version}</span>
                  </div>
                  <button
                    type="button"
                    className={`btn btn-sm ${p.enabled ? 'btn-primary' : ''}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      void handleToggle(p);
                    }}
                  >
                    {p.enabled ? 'Enabled' : 'Disabled'}
                  </button>
                </div>
                {p.description && (
                  <div className="text-muted text-sm" style={{ marginTop: 4 }}>
                    {p.description}
                  </div>
                )}
                <div className="flex-row" style={{ marginTop: 6 }}>
                  <span className="pill pill-purple mono">{p.kind}</span>
                  {p.capabilities.map((cap) => (
                    <span key={cap} className="pill pill-muted">
                      {cap}
                    </span>
                  ))}
                </div>
              </div>
            ))
          )}
        </div>
      </div>

      {/* Plugin Interactive Action Runner */}
      <div className="panel" data-testid="plugin-runner">
        <div className="panel-header">
          <span>
            Interactive Plugin Runner{' '}
            {selectedPlugin ? `· ${selectedPlugin.id}` : ''}
          </span>
          <button type="button" className="btn btn-sm" onClick={() => void onRefresh()}>
            <RefreshCw size={12} />
          </button>
        </div>
        <div className="panel-body stack-md">
          {!selectedPlugin ? (
            <div className="empty-state">Select a plugin to inspect actions and run it.</div>
          ) : (
            <>
              <form onSubmit={(e) => void handleExecute(e)} className="form-grid">
                <div className="grid-2">
                  <div>
                    <label className="form-label">Action</label>
                    {selectedPlugin.actions?.length ? (
                      <select
                        className="select mono"
                        value={actionName}
                        onChange={(e) => setActionName(e.target.value)}
                      >
                        {selectedPlugin.actions.map((a) => (
                          <option key={a.name} value={a.name}>
                            {a.name}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <input
                        className="input mono"
                        value={actionName}
                        onChange={(e) => setActionName(e.target.value)}
                      />
                    )}
                  </div>
                  <div style={{ display: 'flex', alignItems: 'flex-end' }}>
                    <button
                      type="submit"
                      className="btn btn-primary"
                      data-testid="run-plugin-btn"
                      disabled={running || !selectedPlugin.enabled}
                    >
                      <Play size={13} />
                      {running ? 'Executing...' : `Execute ${actionName}`}
                    </button>
                  </div>
                </div>
                <div>
                  <label className="form-label">Action Inputs (JSON)</label>
                  <textarea
                    className="textarea"
                    rows={5}
                    value={inputsJson}
                    onChange={(e) => setInputsJson(e.target.value)}
                  />
                </div>
              </form>

              {execResult && (
                <div className="stack-md">
                  <div
                    className={`banner ${
                      execResult.status === 'passed' || execResult.status === 'ok'
                        ? 'banner-ok'
                        : 'banner-warn'
                    }`}
                  >
                    <strong>Result status: {execResult.status}</strong>
                  </div>

                  {execResult.checks && execResult.checks.length > 0 && (
                    <div className="stack-sm">
                      <div className="form-label">Plugin Checks</div>
                      {execResult.checks.map((c, idx) => (
                        <div key={idx} className="flex-row text-sm">
                          {c.ok ? (
                            <CheckCircle2 size={14} color="var(--accent-green)" />
                          ) : (
                            <XCircle size={14} color="var(--accent-red)" />
                          )}
                          <span className="mono" style={{ fontWeight: 600 }}>
                            {c.name}
                          </span>
                          {c.detail && <span className="text-muted">— {c.detail}</span>}
                        </div>
                      ))}
                    </div>
                  )}

                  {execResult.logs?.length > 0 && (
                    <div>
                      <div className="form-label">Execution Logs</div>
                      <pre className="code-block">{execResult.logs.join('\n')}</pre>
                    </div>
                  )}

                  {execResult.artifacts && (
                    <div>
                      <div className="form-label">Artifacts</div>
                      <pre className="code-block">
                        {JSON.stringify(execResult.artifacts, null, 2)}
                      </pre>
                    </div>
                  )}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
};
