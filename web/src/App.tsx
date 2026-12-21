import React, { useCallback, useEffect, useState } from 'react';
import { api } from './api/client';
import type {
  AlertItem,
  AssetHealthSummary,
  CatalogConfig,
  DataIntegration,
  GitRepo,
  GuardrailPolicy,
  HealthzResponse,
  HookExecution,
  LifecycleHook,
  LineageResponse,
  MigrationRecord,
  PluginItem,
  PullRequest,
  StorageRoute,
  TableDetailResponse,
  TreeNamespace,
  TrustedKey,
  WebhookConfig,
  WorkflowDef,
  WorkflowRun,
} from './api/types';
import { Header, type NavTabId } from './components/Header';
import { ToastContainer, type ToastMessage } from './components/ToastContainer';
import { ActionsTab } from './pages/ActionsTab';
import { AssetHealthTab } from './pages/AssetHealthTab';
import { CodeTablesTab } from './pages/CodeTablesTab';
import { CommitsTab } from './pages/CommitsTab';
import { IntegrationsTab } from './pages/IntegrationsTab';
import { LineageMigrationsTab } from './pages/LineageMigrationsTab';
import { PluginsTab } from './pages/PluginsTab';
import { PullRequestsTab } from './pages/PullRequestsTab';
import { SettingsTab, type SettingsSubTab } from './pages/SettingsTab';
import { errorMessage } from './utils/format';

export const App: React.FC = () => {
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [activeTab, setActiveTab] = useState<NavTabId>('code');
  const [settingsSubTab, setSettingsSubTab] = useState<SettingsSubTab>('guardrails');

  const [healthz, setHealthz] = useState<HealthzResponse | null>(null);
  const [catalogs, setCatalogs] = useState<CatalogConfig[]>([]);
  const [activeCatalogId, setActiveCatalogId] = useState<string>('site-a');
  const [storageRoutes, setStorageRoutes] = useState<StorageRoute[]>([]);

  const [namespaces, setNamespaces] = useState<TreeNamespace[]>([]);
  const [treeLoading, setTreeLoading] = useState(false);
  const [selectedFqn, setSelectedFqn] = useState<string | null>(null);
  const [tableDetail, setTableDetail] = useState<TableDetailResponse | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  const [lineage, setLineage] = useState<LineageResponse | null>(null);
  const [migrations, setMigrations] = useState<MigrationRecord[]>([]);
  const [prs, setPrs] = useState<PullRequest[]>([]);
  const [workflows, setWorkflows] = useState<WorkflowDef[]>([]);
  const [workflowRuns, setWorkflowRuns] = useState<WorkflowRun[]>([]);
  const [gitRepos, setGitRepos] = useState<GitRepo[]>([]);
  const [integrations, setIntegrations] = useState<DataIntegration[]>([]);
  const [assetHealth, setAssetHealth] = useState<AssetHealthSummary | null>(null);
  const [guardrails, setGuardrails] = useState<GuardrailPolicy[]>([]);
  const [hooks, setHooks] = useState<LifecycleHook[]>([]);
  const [hookExecutions, setHookExecutions] = useState<HookExecution[]>([]);
  const [keys, setKeys] = useState<TrustedKey[]>([]);
  const [alerts, setAlerts] = useState<AlertItem[]>([]);
  const [webhooks, setWebhooks] = useState<WebhookConfig[]>([]);
  const [plugins, setPlugins] = useState<PluginItem[]>([]);

  const [backendBanner, setBackendBanner] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);

  const notify = useCallback(
    (tone: ToastMessage['tone'], title: string, detail?: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
      setToasts((prev) => [...prev.slice(-4), { id, tone, title, detail }]);
      window.setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id));
      }, 5000);
    },
    []
  );

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
  }, [theme]);

  const loadGlobalData = useCallback(async () => {
    const results = await Promise.allSettled([
      api.healthz(),
      api.listCatalogs(),
      api.listStorageRoutes(),
      api.listPrs(),
      api.listWorkflows(),
      api.listWorkflowRuns(),
      api.listGitRepos(),
      api.listIntegrations(),
      api.getAssetHealth(),
      api.listMigrations(),
      api.listGuardrails(),
      api.listHooks(),
      api.listHookExecutions(),
      api.listKeys(),
      api.listAlerts(),
      api.listWebhooks(),
      api.listPlugins(),
    ]);

    const val = <T,>(idx: number): T | null => {
      const r = results[idx];
      return r.status === 'fulfilled' ? (r.value as T) : null;
    };

    const hz = val<HealthzResponse>(0);
    if (hz) {
      setHealthz(hz);
      setBackendBanner(null);
    } else if (results[0].status === 'rejected') {
      setBackendBanner(
        `Unable to reach IceAge API (${errorMessage(results[0].reason)}). Start 'iceage serve' on port 18095.`
      );
    }

    const cats = val<CatalogConfig[]>(1);
    if (cats && cats.length > 0) {
      setCatalogs(cats);
      setActiveCatalogId((cur) => {
        if (cats.some((c) => c.id === cur || c.name === cur)) return cur;
        const def = cats.find((c) => c.is_default) ?? cats[0];
        return def.id;
      });
    }

    const sr = val<StorageRoute[]>(2);
    if (sr) setStorageRoutes(sr);
    const prList = val<PullRequest[]>(3);
    if (prList) setPrs(prList);
    const wfList = val<WorkflowDef[]>(4);
    if (wfList) setWorkflows(wfList);
    const wfRuns = val<WorkflowRun[]>(5);
    if (wfRuns) setWorkflowRuns(wfRuns);
    const repos = val<GitRepo[]>(6);
    if (repos) setGitRepos(repos);
    const integList = val<DataIntegration[]>(7);
    if (integList) setIntegrations(integList);
    const health = val<AssetHealthSummary>(8);
    if (health) setAssetHealth(health);
    const migs = val<MigrationRecord[]>(9);
    if (migs) setMigrations(migs);
    const gr = val<GuardrailPolicy[]>(10);
    if (gr) setGuardrails(gr);
    const hk = val<LifecycleHook[]>(11);
    if (hk) setHooks(hk);
    const hkEx = val<HookExecution[]>(12);
    if (hkEx) setHookExecutions(hkEx);
    const keyList = val<TrustedKey[]>(13);
    if (keyList) setKeys(keyList);
    const al = val<AlertItem[]>(14);
    if (al) setAlerts(al);
    const wh = val<WebhookConfig[]>(15);
    if (wh) setWebhooks(wh);
    const pl = val<PluginItem[]>(16);
    if (pl) setPlugins(pl);
  }, []);

  const loadCatalogTree = useCallback(async (catId: string) => {
    if (!catId) return;
    setTreeLoading(true);
    try {
      const [treeRes, linRes] = await Promise.allSettled([
        api.getCatalogTree(catId),
        api.getLineage(catId),
      ]);
      if (treeRes.status === 'fulfilled') {
        const nsList = treeRes.value.namespaces ?? [];
        setNamespaces(nsList);
        const flat = nsList.flatMap((n) => n.assets.map((a) => a.fqn));
        setSelectedFqn((cur) => {
          if (cur && flat.includes(cur)) return cur;
          if (flat.includes('story.anomalies')) return 'story.anomalies';
          return flat[0] ?? null;
        });
      } else {
        setNamespaces([]);
        setSelectedFqn(null);
      }
      if (linRes.status === 'fulfilled') {
        setLineage(linRes.value);
      } else {
        setLineage(null);
      }
    } finally {
      setTreeLoading(false);
    }
  }, []);

  const loadTableDetail = useCallback(async (catId: string, fqn: string) => {
    setDetailLoading(true);
    try {
      const detail = await api.getTableDetail(catId, fqn);
      setTableDetail(detail);
    } catch {
      setTableDetail(null);
    } finally {
      setDetailLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadGlobalData();
  }, [loadGlobalData]);

  useEffect(() => {
    void loadCatalogTree(activeCatalogId);
  }, [activeCatalogId, loadCatalogTree]);

  useEffect(() => {
    if (selectedFqn) {
      void loadTableDetail(activeCatalogId, selectedFqn);
    } else {
      setTableDetail(null);
    }
  }, [activeCatalogId, selectedFqn, loadTableDetail]);

  const openPrCount = prs.filter((p) =>
    ['OPEN', 'CHECKS_RUNNING', 'READY', 'BLOCKED'].includes(p.status)
  ).length;

  return (
    <div className="app-shell">
      <Header
        activeTab={activeTab}
        onSelectTab={setActiveTab}
        catalogs={catalogs}
        activeCatalogId={activeCatalogId}
        onSelectCatalog={(id) => {
          setSelectedFqn(null);
          setTableDetail(null);
          setActiveCatalogId(id);
        }}
        onCreateCatalog={async (input) => {
          const created = await api.createCatalog(input);
          notify('ok', 'Catalog Added', `${created.name} · ${created.warehouse}`);
          await loadGlobalData();
          setActiveCatalogId(created.id);
        }}
        healthz={healthz}
        alerts={alerts}
        onAckAlert={async (id) => {
          await api.ackAlert(id);
          await loadGlobalData();
        }}
        onOpenAlertsSettings={() => {
          setSettingsSubTab('alerts');
          setActiveTab('settings');
        }}
        openPrCount={openPrCount}
        overallHealthScore={
          assetHealth?.overall_score ?? healthz?.overall_health_score ?? null
        }
        theme={theme}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
      />

      <main className="main-content">
        {backendBanner && (
          <div className="banner banner-warn" style={{ marginBottom: 14 }}>
            <span>{backendBanner}</span>
            <button
              type="button"
              className="btn btn-sm"
              onClick={() => void loadGlobalData()}
            >
              Retry
            </button>
          </div>
        )}

        {activeTab === 'code' && (
          <CodeTablesTab
            catalogId={activeCatalogId}
            namespaces={namespaces}
            treeLoading={treeLoading}
            selectedFqn={selectedFqn}
            onSelectFqn={setSelectedFqn}
            tableDetail={tableDetail}
            detailLoading={detailLoading}
            onRefreshTree={() => loadCatalogTree(activeCatalogId)}
            onRefreshDetail={(fqn) => loadTableDetail(activeCatalogId, fqn)}
            onOpenCommits={() => setActiveTab('commits')}
            keys={keys}
            gitRepos={gitRepos}
            notify={notify}
          />
        )}

        {activeTab === 'commits' && (
          <CommitsTab
            catalogId={activeCatalogId}
            namespaces={namespaces}
            selectedFqn={selectedFqn}
            onSelectFqn={setSelectedFqn}
            tableDetail={tableDetail}
            onRefreshDetail={(fqn) => loadTableDetail(activeCatalogId, fqn)}
            onRefreshKeys={loadGlobalData}
            notify={notify}
          />
        )}

        {activeTab === 'prs' && (
          <PullRequestsTab
            catalogId={activeCatalogId}
            prs={prs}
            namespaces={namespaces}
            onRefreshPrs={loadGlobalData}
            notify={notify}
          />
        )}

        {activeTab === 'actions' && (
          <ActionsTab
            catalogId={activeCatalogId}
            workflows={workflows}
            runs={workflowRuns}
            prs={prs}
            namespaces={namespaces}
            keys={keys}
            onOpenPrs={() => setActiveTab('prs')}
            onRefresh={async () => {
              await Promise.all([loadGlobalData(), loadCatalogTree(activeCatalogId)]);
            }}
            notify={notify}
          />
        )}

        {activeTab === 'integrations' && (
          <IntegrationsTab
            catalogId={activeCatalogId}
            integrations={integrations}
            onRefresh={loadGlobalData}
            notify={notify}
          />
        )}

        {activeTab === 'health' && (
          <AssetHealthTab
            catalogId={activeCatalogId}
            healthSummary={assetHealth}
            onRefresh={async (evaluated) => {
              if (evaluated) setAssetHealth(evaluated);
              await loadGlobalData();
            }}
            notify={notify}
          />
        )}

        {activeTab === 'lineage' && (
          <LineageMigrationsTab
            catalogId={activeCatalogId}
            lineage={lineage}
            migrations={migrations}
            onRefresh={async () => {
              await Promise.all([loadCatalogTree(activeCatalogId), loadGlobalData()]);
            }}
            notify={notify}
          />
        )}

        {activeTab === 'plugins' && (
          <PluginsTab
            catalogId={activeCatalogId}
            plugins={plugins}
            onRefresh={loadGlobalData}
            notify={notify}
          />
        )}

        {activeTab === 'settings' && (
          <SettingsTab
            initialSubTab={settingsSubTab}
            catalogId={activeCatalogId}
            guardrails={guardrails}
            hooks={hooks}
            hookExecutions={hookExecutions}
            keys={keys}
            gitRepos={gitRepos}
            storageRoutes={storageRoutes}
            catalogs={catalogs}
            alerts={alerts}
            webhooks={webhooks}
            onRefreshAll={loadGlobalData}
            notify={notify}
          />
        )}
      </main>

      <ToastContainer
        toasts={toasts}
        onDismiss={(id) => setToasts((prev) => prev.filter((t) => t.id !== id))}
      />
    </div>
  );
};

export default App;
