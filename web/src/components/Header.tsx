import React, { useState } from 'react';
import {
  Activity,
  Bell,
  Code2,
  Command,
  Database,
  GitBranch,
  GitCommitHorizontal,
  GitFork,
  GitPullRequest,
  Gauge,
  HeartPulse,
  Moon,
  PlayCircle,
  Plus,
  Puzzle,
  Radio,
  Settings,
  Sun,
  Webhook,
  X,
  Eye,
} from 'lucide-react';
import type { AlertItem, CatalogConfig, HealthzResponse } from '../api/types';

export type NavTabId =
  | 'mission'
  | 'branches'
  | 'channels'
  | 'code'
  | 'commits'
  | 'prs'
  | 'actions'
  | 'integrations'
  | 'watch'
  | 'health'
  | 'lineage'
  | 'plugins'
  | 'settings';

export type SettingsSubTabId =
  | 'guardrails'
  | 'hooks'
  | 'keys'
  | 'git'
  | 'storage'
  | 'alerts'
  | 'access'
  | 'gitops'
  | 'agents';

/** Deep-link target used by Mission Control, the command palette and cross-tab links. */
export interface NavTarget {
  tab: NavTabId;
  settingsSubTab?: SettingsSubTabId;
  prId?: string;
  fqn?: string;
  channelId?: string;
}

interface HeaderProps {
  activeTab: NavTabId;
  onSelectTab: (tab: NavTabId) => void;
  catalogs: CatalogConfig[];
  activeCatalogId: string;
  onSelectCatalog: (id: string) => void;
  onCreateCatalog: (input: {
    name: string;
    uri: string;
    warehouse: string;
    sail_remote?: string | null;
  }) => Promise<void>;
  healthz: HealthzResponse | null;
  alerts: AlertItem[];
  onAckAlert: (id: string) => Promise<void>;
  onOpenAlertsSettings: () => void;
  openPrCount: number;
  overallHealthScore: number | null;
  ltsReaderCount: number;
  humanQueueCount: number;
  theme: 'dark' | 'light';
  onToggleTheme: () => void;
  onOpenPalette: () => void;
}

export const Header: React.FC<HeaderProps> = ({
  activeTab,
  onSelectTab,
  catalogs,
  activeCatalogId,
  onSelectCatalog,
  onCreateCatalog,
  healthz,
  alerts,
  onAckAlert,
  onOpenAlertsSettings,
  openPrCount,
  overallHealthScore,
  ltsReaderCount,
  humanQueueCount,
  theme,
  onToggleTheme,
  onOpenPalette,
}) => {
  const [showAlertsPopover, setShowAlertsPopover] = useState(false);
  const [showAddCatalog, setShowAddCatalog] = useState(false);
  const [catName, setCatName] = useState('');
  const [catUri, setCatUri] = useState('http://127.0.0.1:18181');
  const [catWarehouse, setCatWarehouse] = useState('s3://warehouse/');
  const [catSail, setCatSail] = useState('');
  const [catSaving, setCatSaving] = useState(false);
  const [catError, setCatError] = useState<string | null>(null);

  const unreadAlerts = alerts.filter((a) => a.status === 'OPEN');
  const unreadCount = unreadAlerts.length;

  // Thresholds match the backend summarize_health buckets (healthy >= 70, warning >= 40).
  const healthTone =
    healthz?.status === 'ok' || healthz?.status === 'healthy'
      ? overallHealthScore !== null && overallHealthScore < 40
        ? 'crit'
        : overallHealthScore !== null && overallHealthScore < 70
          ? 'warn'
          : 'ok'
      : 'warn';

  const tabs: Array<{
    id: NavTabId;
    label: string;
    testId: string;
    icon: React.ReactNode;
    count?: number;
  }> = [
    {
      id: 'mission',
      label: 'Mission Control',
      testId: 'tab-mission',
      icon: <Gauge size={15} />,
      count: humanQueueCount > 0 ? humanQueueCount : undefined,
    },
    { id: 'code', label: 'Code & Tables', testId: 'tab-code', icon: <Code2 size={15} /> },
    {
      id: 'commits',
      label: 'Commits',
      testId: 'tab-commits',
      icon: <GitCommitHorizontal size={15} />,
    },
    { id: 'branches', label: 'Branches', testId: 'tab-branches', icon: <GitBranch size={15} /> },
    {
      id: 'prs',
      label: 'Pull Requests',
      testId: 'tab-prs',
      icon: <GitPullRequest size={15} />,
      count: openPrCount > 0 ? openPrCount : undefined,
    },
    { id: 'actions', label: 'Workflows / Actions', testId: 'tab-actions', icon: <PlayCircle size={15} /> },
    {
      id: 'channels',
      label: 'Release Channels',
      testId: 'tab-channels',
      icon: <Radio size={15} />,
      count: ltsReaderCount > 0 ? ltsReaderCount : undefined,
    },
    {
      id: 'integrations',
      label: 'Integrations',
      testId: 'tab-integrations',
      icon: <Webhook size={15} />,
    },
    { id: 'watch', label: 'Upstream Watch', testId: 'tab-watch', icon: <Eye size={15} /> },
    {
      id: 'health',
      label: 'Asset Health',
      testId: 'tab-health',
      icon: <HeartPulse size={15} />,
    },
    {
      id: 'lineage',
      label: 'Lineage & Migrations',
      testId: 'tab-lineage',
      icon: <GitFork size={15} />,
    },
    { id: 'plugins', label: 'Plugins', testId: 'tab-plugins', icon: <Puzzle size={15} /> },
    { id: 'settings', label: 'Settings', testId: 'tab-settings', icon: <Settings size={15} /> },
  ];

  async function handleAddCatalogSubmit(e: React.FormEvent) {
    e.preventDefault();
    if (!catName.trim() || !catUri.trim() || !catWarehouse.trim()) {
      setCatError('Name, URI, and Warehouse are required.');
      return;
    }
    setCatSaving(true);
    setCatError(null);
    try {
      await onCreateCatalog({
        name: catName.trim(),
        uri: catUri.trim(),
        warehouse: catWarehouse.trim(),
        sail_remote: catSail.trim() ? catSail.trim() : null,
      });
      setShowAddCatalog(false);
      setCatName('');
    } catch (err) {
      setCatError(err instanceof Error ? err.message : 'Failed to create catalog');
    } finally {
      setCatSaving(false);
    }
  }

  return (
    <header className="top-header">
      <div className="header-bar">
        <div className="header-left">
          <a
            href="#/"
            className="brand-lockup"
            onClick={(e) => {
              e.preventDefault();
              onSelectTab('mission');
            }}
            title="IceAge — code-aware change control for Apache Iceberg™"
          >
            <img
              src={`${import.meta.env.BASE_URL}iceage-logo.svg`}
              alt="IceAge"
              className="header-logo-img"
              data-testid="iceage-logo"
            />
          </a>

          <div className="header-divider" />

          <div className="catalog-switcher" data-testid="catalog-switcher">
            <Database size={14} color="#38bdf8" />
            <select
              aria-label="Active Iceberg Catalog"
              className="catalog-select"
              data-testid="catalog-select"
              value={activeCatalogId}
              onChange={(e) => onSelectCatalog(e.target.value)}
            >
              {catalogs.length === 0 ? (
                <option value={activeCatalogId}>{activeCatalogId || 'site-a'}</option>
              ) : (
                catalogs.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.name} · {c.warehouse}
                  </option>
                ))
              )}
            </select>
            <button
              type="button"
              className="btn btn-sm"
              style={{ padding: '2px 6px', fontSize: 11 }}
              title="Add Iceberg Catalog"
              onClick={() => setShowAddCatalog(true)}
            >
              <Plus size={12} />
            </button>
          </div>
        </div>

        <div className="header-right" style={{ position: 'relative' }}>
          <button
            type="button"
            className="header-pill"
            onClick={onOpenPalette}
            title="Command palette (Ctrl/Cmd + K)"
            data-testid="open-command-palette"
          >
            <Command size={13} />
            <span>Commands</span>
            <span className="kbd">Ctrl K</span>
          </button>

          <button
            type="button"
            className={`header-pill ${healthTone}`}
            onClick={() => onSelectTab('health')}
            title={`API: ${healthz?.status ?? 'connecting'} | LakeSail: ${
              healthz?.sail_reachable ? 'connected' : 'offline/unconfigured'
            }`}
            data-testid="global-health-pill"
          >
            <Activity size={13} />
            <span>
              {healthz?.status === 'ok' || healthz?.status === 'healthy' ? 'Healthy' : 'Status'}
              {overallHealthScore !== null ? ` · ${overallHealthScore}/100` : ''}
            </span>
          </button>

          {healthz?.sail_reachable !== undefined && (
            <span
              className={`header-pill ${healthz.sail_reachable ? 'ok' : ''}`}
              style={{ cursor: 'default' }}
            >
              Sail: {healthz.sail_reachable ? 'online' : 'REST-only'}
            </span>
          )}

          <button
            type="button"
            className="header-pill"
            data-testid="alerts-bell"
            onClick={() => setShowAlertsPopover((v) => !v)}
            title="Alert Inbox"
          >
            <Bell size={13} />
            <span>Alerts</span>
            {unreadCount > 0 && <span className="alert-badge-count">{unreadCount}</span>}
          </button>

          <button
            type="button"
            className="header-pill"
            onClick={onToggleTheme}
            title={`Switch to ${theme === 'dark' ? 'light' : 'dark'} theme`}
            aria-label="Toggle color theme"
          >
            {theme === 'dark' ? <Sun size={13} /> : <Moon size={13} />}
          </button>

          {showAlertsPopover && (
            <div
              className="panel"
              style={{
                position: 'absolute',
                top: '115%',
                right: 0,
                width: 380,
                maxWidth: '92vw',
                zIndex: 900,
                boxShadow: 'var(--shadow-lg)',
                color: 'var(--text-primary)',
              }}
            >
              <div className="panel-header">
                <span>Alert Inbox ({unreadCount} open)</span>
                <div className="flex-row">
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => {
                      setShowAlertsPopover(false);
                      onOpenAlertsSettings();
                    }}
                  >
                    Manage All
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => setShowAlertsPopover(false)}
                  >
                    <X size={12} />
                  </button>
                </div>
              </div>
              <div className="panel-body" style={{ maxHeight: 340, overflowY: 'auto' }}>
                {alerts.length === 0 ? (
                  <div className="text-muted text-sm">No alerts recorded.</div>
                ) : (
                  <div className="stack-sm">
                    {alerts.slice(0, 6).map((a) => (
                      <div
                        key={a.id}
                        style={{
                          border: '1px solid var(--border-muted)',
                          borderRadius: 6,
                          padding: 8,
                        }}
                      >
                        <div className="flex-between">
                          <span
                            className={`pill ${
                              a.severity === 'critical'
                                ? 'pill-red'
                                : a.severity === 'warning'
                                  ? 'pill-yellow'
                                  : 'pill-blue'
                            }`}
                          >
                            {a.severity.toUpperCase()}
                          </span>
                          <span className="text-muted text-sm">{a.status}</span>
                        </div>
                        <div style={{ fontWeight: 600, fontSize: 12.5, marginTop: 4 }}>
                          {a.title}
                        </div>
                        <div className="text-muted text-sm">{a.message}</div>
                        {a.status === 'OPEN' && (
                          <div style={{ marginTop: 6 }}>
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() => void onAckAlert(a.id)}
                            >
                              Acknowledge
                            </button>
                          </div>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      </div>

      <nav className="nav-tabs-bar" aria-label="Primary workbench navigation">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            data-testid={t.testId}
            data-tour={`nav-${t.id}`}
            className={`nav-tab ${activeTab === t.id ? 'active' : ''}`}
            onClick={() => onSelectTab(t.id)}
          >
            {t.icon}
            <span>{t.label}</span>
            {t.count !== undefined && <span className="nav-tab-count">{t.count}</span>}
          </button>
        ))}
      </nav>

      {showAddCatalog && (
        <div className="modal-backdrop" onClick={() => setShowAddCatalog(false)}>
          <div className="modal-card" style={{ maxWidth: 480 }} onClick={(e) => e.stopPropagation()}>
            <div className="modal-header">
              <span>Add Iceberg REST Catalog</span>
              <button type="button" className="btn btn-sm" onClick={() => setShowAddCatalog(false)}>
                <X size={14} />
              </button>
            </div>
            <form onSubmit={(e) => void handleAddCatalogSubmit(e)}>
              <div className="modal-body form-grid">
                {catError && <div className="banner banner-error">{catError}</div>}
                <div>
                  <label className="form-label">Catalog Name</label>
                  <input
                    className="input"
                    placeholder="e.g. prod-aws"
                    value={catName}
                    onChange={(e) => setCatName(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Iceberg REST URI</label>
                  <input
                    className="input mono"
                    value={catUri}
                    onChange={(e) => setCatUri(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Warehouse Bucket URI</label>
                  <input
                    className="input mono"
                    value={catWarehouse}
                    onChange={(e) => setCatWarehouse(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">LakeSail Remote (optional)</label>
                  <input
                    className="input mono"
                    placeholder="sc://127.0.0.1:15051"
                    value={catSail}
                    onChange={(e) => setCatSail(e.target.value)}
                  />
                </div>
              </div>
              <div className="modal-footer">
                <button
                  type="button"
                  className="btn"
                  onClick={() => setShowAddCatalog(false)}
                  disabled={catSaving}
                >
                  Cancel
                </button>
                <button type="submit" className="btn btn-primary" disabled={catSaving}>
                  {catSaving ? 'Adding...' : 'Add Catalog'}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </header>
  );
};
