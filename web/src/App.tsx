import React, { useCallback, useEffect, useMemo, useState } from 'react';
import {
  Bell,
  Code2,
  Eye,
  FolderGit2,
  Gauge,
  GitBranch,
  GitCommitHorizontal,
  GitFork,
  GitPullRequest,
  HeartPulse,
  Moon,
  PlayCircle,
  Puzzle,
  Radio,
  RefreshCw,
  Settings,
  Sparkles,
  Table2,
  UserCog,
  Webhook,
} from 'lucide-react';
import { api, describeApiError, MUTATION_EVENT } from './api/client';
import type {
  AlertItem,
  AuditChainVerification,
  AuthMe,
  ReleaseChannel,
  SchedulerStatus,
  SeedMultibranchResponse,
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
import { CommandPalette, type PaletteCommand } from './components/CommandPalette';
import { Header, type NavTabId, type NavTarget } from './components/Header';
import { ToastContainer, type ToastMessage } from './components/ToastContainer';
import { RefreshContext } from './components/RefreshContext';
import { ActionsTab } from './pages/ActionsTab';
import { AssetHealthTab } from './pages/AssetHealthTab';
import { BranchTopologyTab } from './pages/BranchTopologyTab';
import { MissionControlTab } from './pages/MissionControlTab';
import { ReleaseChannelsTab } from './pages/ReleaseChannelsTab';
import { CodeTablesTab } from './pages/CodeTablesTab';
import { CommitsTab } from './pages/CommitsTab';
import { IntegrationsTab } from './pages/IntegrationsTab';
import { LineageMigrationsTab } from './pages/LineageMigrationsTab';
import { PluginsTab } from './pages/PluginsTab';
import { PullRequestsTab } from './pages/PullRequestsTab';
import { UpstreamWatchTab } from './pages/UpstreamWatchTab';
import { SettingsTab, type SettingsSubTab } from './pages/SettingsTab';
import { errorMessage, humanizeError, plural } from './utils/format';
import { buildHumanQueue } from './utils/humanQueue';
import { isOpenPr, prStatusLabel } from './utils/prStatus';

const TAB_IDS: NavTabId[] = [
  'mission',
  'code',
  'commits',
  'branches',
  'prs',
  'actions',
  'channels',
  'integrations',
  'watch',
  'health',
  'lineage',
  'plugins',
  'settings',
];

/** Parse `#/<tab>[/<rest>]`, e.g. `#/prs/3`. */
function parseHash(): { tab: NavTabId; rest: string | null } {
  const raw = window.location.hash.replace(/^#\/?/, '');
  const [head, ...rest] = raw.split('/');
  const tab = TAB_IDS.includes(head as NavTabId) ? (head as NavTabId) : 'mission';
  const tail = rest.join('/');
  return { tab, rest: tail ? decodeURIComponent(tail) : null };
}

function initialTab(): NavTabId {
  return parseHash().tab;
}

/** PR number from `#/prs/<number>`, if any. */
function hashPrNumber(): number | null {
  const { tab, rest } = parseHash();
  if (tab !== 'prs' || !rest) return null;
  const n = Number.parseInt(rest, 10);
  return Number.isFinite(n) && n > 0 ? n : null;
}

const THEME_KEY = 'iceage.theme';

/**
 * Dark in the product. Demo builds (and any flavour built in demo mode, such as the playground)
 * start in __ICEAGE_DEMO_THEME__ (light) and remember the visitor's choice.
 */
function initialTheme(): 'dark' | 'light' {
  if (__ICEAGE_DEMO__) {
    try {
      const saved = window.localStorage.getItem(THEME_KEY);
      if (saved === 'dark' || saved === 'light') return saved;
    } catch {
      /* storage unavailable */
    }
    return __ICEAGE_DEMO_THEME__;
  }
  return 'dark';
}

/** Minimum gap between focus-triggered refreshes. */
const FOCUS_REFRESH_MIN_MS = 5000;

export const App: React.FC = () => {
  const [theme, setTheme] = useState<'dark' | 'light'>(initialTheme);
  const [activeTab, setActiveTabState] = useState<NavTabId>(initialTab);
  const setActiveTab = useCallback((tab: NavTabId) => {
    setActiveTabState(tab);
    // Keep a deeper hash such as #/prs/3 when it already points at this tab.
    if (parseHash().tab !== tab || !window.location.hash.startsWith(`#/${tab}`)) {
      window.history.replaceState(null, '', `#/${tab}`);
    }
  }, []);
  const [settingsSubTab, setSettingsSubTab] = useState<SettingsSubTab>('guardrails');

  const [healthz, setHealthz] = useState<HealthzResponse | null>(null);
  const [catalogs, setCatalogs] = useState<CatalogConfig[]>([]);
  const [activeCatalogId, setActiveCatalogId] = useState<string>('site-a');
  const activeCatalogIdRef = React.useRef(activeCatalogId);
  activeCatalogIdRef.current = activeCatalogId;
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

  const [channels, setChannels] = useState<ReleaseChannel[]>([]);
  const [channelsError, setChannelsError] = useState<unknown>(null);
  const [channelsLoading, setChannelsLoading] = useState(false);
  const [scheduler, setScheduler] = useState<SchedulerStatus | null>(null);
  const [schedulerError, setSchedulerError] = useState<unknown>(null);
  const [auditVerify, setAuditVerify] = useState<AuditChainVerification | null>(null);
  const [me, setMe] = useState<AuthMe | null>(null);
  const [seeding, setSeeding] = useState(false);
  const [seedResult, setSeedResult] = useState<SeedMultibranchResponse | null>(null);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [focusPrId, setFocusPrId] = useState<string | null>(null);
  const [focusPrNumber, setFocusPrNumber] = useState<number | null>(hashPrNumber);
  const [refreshKey, setRefreshKey] = useState(0);
  const [focusChannelId, setFocusChannelId] = useState<string | null>(null);

  const [backendBanner, setBackendBanner] = useState<string | null>(null);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);

  const notify = useCallback(
    (tone: ToastMessage['tone'], title: string, detail?: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
      const cleanDetail = detail ? humanizeError(detail) : detail;
      setToasts((prev) => [...prev.slice(-5), { id, tone, title, detail: cleanDetail }]);
      // Errors stay until dismissed so they are not missed; other toasts auto-hide.
      if (tone !== 'error') {
        window.setTimeout(() => {
          setToasts((prev) => prev.filter((t) => t.id !== id));
        }, 5000);
      }
    },
    []
  );

  useEffect(() => {
    document.documentElement.setAttribute('data-theme', theme);
    if (__ICEAGE_DEMO__) {
      try {
        window.localStorage.setItem(THEME_KEY, theme);
      } catch {
        /* storage unavailable */
      }
    }
  }, [theme]);

  const loadEnterpriseData = useCallback(async (opts?: { silent?: boolean }) => {
    if (!opts?.silent) setChannelsLoading(true);
    const [ch, sch, av, who] = await Promise.allSettled([
      api.listChannels(),
      api.schedulerStatus(),
      api.verifyAuditChain(),
      api.authMe(),
    ]);
    if (ch.status === 'fulfilled') {
      setChannels(ch.value);
      setChannelsError(null);
    } else {
      setChannelsError(ch.reason);
    }
    setChannelsLoading(false);
    if (sch.status === 'fulfilled') {
      setScheduler(sch.value);
      setSchedulerError(null);
    } else {
      setSchedulerError(sch.reason);
    }
    if (av.status === 'fulfilled') setAuditVerify(av.value);
    if (who.status === 'fulfilled') setMe(who.value);
    else setMe(null);
  }, []);

  const loadGlobalData = useCallback(async (opts?: { silent?: boolean }) => {
    void loadEnterpriseData(opts);
    const results = await Promise.allSettled([
      api.healthz(),
      api.listCatalogs(),
      api.listStorageRoutes(),
      api.listPrs(),
      api.listWorkflows(),
      api.listWorkflowRuns(),
      api.listGitRepos(),
      api.listIntegrations(),
      api.getAssetHealth(activeCatalogIdRef.current || undefined),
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
  }, [loadEnterpriseData]);

  const loadCatalogTree = useCallback(async (catId: string, opts?: { silent?: boolean }) => {
    if (!catId) return;
    if (!opts?.silent) setTreeLoading(true);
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
      } else if (!opts?.silent) {
        setNamespaces([]);
        setSelectedFqn(null);
      }
      if (linRes.status === 'fulfilled') {
        setLineage(linRes.value);
      } else if (!opts?.silent) {
        setLineage(null);
      }
    } finally {
      if (!opts?.silent) setTreeLoading(false);
    }
  }, []);

  const loadTableDetail = useCallback(async (catId: string, fqn: string, opts?: { silent?: boolean }) => {
    if (!opts?.silent) setDetailLoading(true);
    try {
      const detail = await api.getTableDetail(catId, fqn);
      setTableDetail(detail);
    } catch {
      if (!opts?.silent) setTableDetail(null);
    } finally {
      if (!opts?.silent) setDetailLoading(false);
    }
  }, []);

  const selectedFqnRef = React.useRef(selectedFqn);
  selectedFqnRef.current = selectedFqn;

  // Background refetch shared by tab switches, window focus and mutations. Runs at most
  // one at a time; a request that arrives mid-flight queues exactly one follow-up.
  const refreshInFlight = React.useRef(false);
  const refreshQueued = React.useRef(false);
  const lastRefreshAt = React.useRef(0);
  const backgroundRefresh = useCallback(async () => {
    if (refreshInFlight.current) {
      refreshQueued.current = true;
      return;
    }
    refreshInFlight.current = true;
    try {
      const cat = activeCatalogIdRef.current;
      await Promise.all([loadGlobalData({ silent: true }), loadCatalogTree(cat, { silent: true })]);
      const fqn = selectedFqnRef.current;
      if (fqn) await loadTableDetail(cat, fqn, { silent: true });
    } finally {
      lastRefreshAt.current = Date.now();
      refreshInFlight.current = false;
      setRefreshKey((k) => k + 1);
    }
    if (refreshQueued.current) {
      refreshQueued.current = false;
      void backgroundRefresh();
    }
  }, [loadGlobalData, loadCatalogTree, loadTableDetail]);

  const mutationTimer = React.useRef<number | null>(null);
  const requestRefresh = useCallback(() => {
    if (mutationTimer.current !== null) window.clearTimeout(mutationTimer.current);
    mutationTimer.current = window.setTimeout(() => {
      mutationTimer.current = null;
      void backgroundRefresh();
    }, 300);
  }, [backgroundRefresh]);

  // After any successful state-changing API call, refetch (debounced).
  useEffect(() => {
    const onMutated = () => requestRefresh();
    window.addEventListener(MUTATION_EVENT, onMutated);
    return () => window.removeEventListener(MUTATION_EVENT, onMutated);
  }, [requestRefresh]);

  // On window focus / tab becoming visible, refetch if the data is a few seconds old.
  useEffect(() => {
    const onFocus = () => {
      if (document.visibilityState === 'hidden') return;
      if (Date.now() - lastRefreshAt.current < FOCUS_REFRESH_MIN_MS) return;
      requestRefresh();
    };
    window.addEventListener('focus', onFocus);
    document.addEventListener('visibilitychange', onFocus);
    return () => {
      window.removeEventListener('focus', onFocus);
      document.removeEventListener('visibilitychange', onFocus);
    };
  }, [requestRefresh]);

  // Switching tabs refetches so the new page never shows stale data.
  const firstTabRender = React.useRef(true);
  useEffect(() => {
    if (firstTabRender.current) {
      firstTabRender.current = false;
      return;
    }
    requestRefresh();
  }, [activeTab, requestRefresh]);

  const refreshContextValue = useMemo(() => ({ refreshKey, requestRefresh }), [refreshKey, requestRefresh]);

  useEffect(() => {
    void loadGlobalData();
  }, [loadGlobalData]);

  useEffect(() => {
    void loadCatalogTree(activeCatalogId);
    // Keep asset-health scoped to the active catalog so header pill and tab agree.
    api
      .getAssetHealth(activeCatalogId)
      .then(setAssetHealth)
      .catch(() => undefined);
  }, [activeCatalogId, loadCatalogTree]);

  // Ctrl/Cmd+K command palette
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setPaletteOpen((o) => !o);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  useEffect(() => {
    const onHash = () => {
      setActiveTabState(initialTab());
      const n = hashPrNumber();
      if (n !== null) {
        setFocusPrId(null);
        setFocusPrNumber(n);
      }
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  const navigate = useCallback(
    (t: NavTarget) => {
      if (t.settingsSubTab) setSettingsSubTab(t.settingsSubTab);
      if (t.prId) {
        setFocusPrId(t.prId);
        setFocusPrNumber(null);
      }
      if (t.channelId) setFocusChannelId(t.channelId);
      if (t.fqn) setSelectedFqn(t.fqn);
      setActiveTab(t.tab);
      window.scrollTo({ top: 0 });
    },
    [setActiveTab]
  );

  const seedDemo = useCallback(async () => {
    setSeeding(true);
    try {
      const res = await api.seedMultibranchDemo(activeCatalogIdRef.current || undefined);
      setSeedResult(res);
      notify(
        'ok',
        'Multi-branch demo seeded',
        `${res.target_table}: ${plural(res.branches.length, 'ref')} · ${plural(res.channels.length, 'channel')} · ${plural(res.prs.length, 'PR')}`
      );
      if (res.catalog_id && res.catalog_id !== activeCatalogIdRef.current) setActiveCatalogId(res.catalog_id);
      await Promise.all([loadGlobalData(), loadCatalogTree(res.catalog_id || activeCatalogIdRef.current)]);
      setSelectedFqn(res.target_table);
    } catch (err) {
      notify('error', 'Demo seed failed', describeApiError(err));
    } finally {
      setSeeding(false);
    }
  }, [loadCatalogTree, loadGlobalData, notify]);

  const refreshAll = useCallback(async () => {
    await Promise.all([loadGlobalData(), loadCatalogTree(activeCatalogIdRef.current)]);
    if (selectedFqn) await loadTableDetail(activeCatalogIdRef.current, selectedFqn);
  }, [loadGlobalData, loadCatalogTree, loadTableDetail, selectedFqn]);

  const humanQueue = useMemo(
    () =>
      buildHumanQueue({
        catalogId: activeCatalogId,
        prs,
        channels,
        alerts,
        workflowRuns,
        scheduler,
        auditVerify,
        me,
      }),
    [activeCatalogId, prs, channels, alerts, workflowRuns, scheduler, auditVerify, me]
  );

  const ltsReaderCount = channels
    .filter((c) => c.channel_tier === 'LTS' || c.channel_tier === 'DEPRECATED')
    .reduce((s, c) => s + c.consumers_on_lts + c.consumers_dual_reading, 0);

  const paletteCommands: PaletteCommand[] = useMemo(() => {
    const go = (tab: NavTabId, label: string, icon: React.ReactNode, keywords?: string): PaletteCommand => ({
      id: `go-${tab}`,
      label,
      group: 'Go to',
      icon,
      keywords,
      run: () => navigate({ tab }),
    });
    const cmds: PaletteCommand[] = [
      go('mission', 'Mission Control', <Gauge size={14} />, 'home overview dashboard kpi queue'),
      go('code', 'Code & Tables', <Code2 size={14} />, 'explorer checkin'),
      go('commits', 'Commits (snapshot DAG)', <GitCommitHorizontal size={14} />, 'revert snapshot'),
      go('branches', 'Branch Topology', <GitBranch size={14} />, 'refs tags lanes merge fast-forward'),
      go('prs', 'Data pull requests', <GitPullRequest size={14} />, 'pr approve merge review update branch'),
      go('actions', 'Workflows / Actions', <PlayCircle size={14} />, 'ci runs'),
      go('channels', 'Release Channels (LTS)', <Radio size={14} />, 'lts sunset consumers backport'),
      go('integrations', 'Integrations', <Webhook size={14} />, 'ingest connectors'),
      go('watch', 'Upstream Watch', <Eye size={14} />, 'watched upstream tables pin hold partner metadata agent card'),
      go('health', 'Asset Health', <HeartPulse size={14} />, 'score freshness quality'),
      go('lineage', 'Lineage & Migrations', <GitFork size={14} />, 'blast radius'),
      go('plugins', 'Plugins', <Puzzle size={14} />),
      {
        id: 'go-access',
        label: 'Access & Audit (RBAC, tokens, audit log)',
        group: 'Go to',
        icon: <UserCog size={14} />,
        keywords: 'rbac roles tokens audit hash chain',
        run: () => navigate({ tab: 'settings', settingsSubTab: 'access' }),
      },
      {
        id: 'go-gitops',
        label: 'GitOps export / import',
        group: 'Go to',
        icon: <FolderGit2 size={14} />,
        keywords: 'git branch deploy bundle export import plan',
        run: () => navigate({ tab: 'settings', settingsSubTab: 'gitops' }),
      },
      {
        id: 'go-alerts',
        label: 'Alerts & Webhooks',
        group: 'Go to',
        icon: <Bell size={14} />,
        run: () => navigate({ tab: 'settings', settingsSubTab: 'alerts' }),
      },
      {
        id: 'go-settings',
        label: 'Settings (guardrails, hooks, keys, repos, storage)',
        group: 'Go to',
        icon: <Settings size={14} />,
        run: () => navigate({ tab: 'settings', settingsSubTab: 'guardrails' }),
      },
      {
        id: 'act-seed',
        label: 'Seed multi-branch demo',
        group: 'Action',
        icon: <Sparkles size={14} />,
        keywords: 'demo example lts feature hotfix',
        run: seedDemo,
      },
      {
        id: 'act-refresh',
        label: 'Refresh all data',
        group: 'Action',
        icon: <RefreshCw size={14} />,
        run: refreshAll,
      },
      {
        id: 'act-health',
        label: 'Evaluate asset health now',
        group: 'Action',
        icon: <HeartPulse size={14} />,
        run: async () => {
          try {
            const r = await api.evaluateAssetHealth(activeCatalogIdRef.current);
            setAssetHealth(r);
            if (r.overall_score === null) {
              notify('error', 'Catalog unreachable', 'Asset health could not be evaluated');
            } else {
              notify('ok', 'Asset health evaluated', `${r.overall_score}/100 across ${r.total_assets} assets`);
            }
          } catch (err) {
            notify('error', 'Evaluation failed', describeApiError(err));
          }
        },
      },
      {
        id: 'act-theme',
        label: 'Toggle light / dark theme',
        group: 'Action',
        icon: <Moon size={14} />,
        run: () => setTheme((t) => (t === 'dark' ? 'light' : 'dark')),
      },
    ];
    for (const item of humanQueue.slice(0, 8)) {
      cmds.push({
        id: `q-${item.key}`,
        label: item.title,
        group: 'Needs a human',
        icon: <Gauge size={14} />,
        run: () => navigate(item.target),
      });
    }
    for (const ns of namespaces) {
      for (const a of ns.assets) {
        cmds.push({
          id: `tbl-${a.fqn}`,
          label: a.fqn,
          group: 'Table',
          hint: (a.branches?.length ?? 0) > 1 ? `${a.branches?.length} refs` : undefined,
          icon: <Table2 size={14} />,
          keywords: 'table open',
          run: () => navigate({ tab: (a.branches?.length ?? 0) > 1 ? 'branches' : 'code', fqn: a.fqn }),
        });
      }
    }
    for (const c of channels) {
      cmds.push({
        id: `ch-${c.id}`,
        label: `${c.logical_asset}:${c.channel_name}`,
        group: 'Channel',
        hint: c.channel_tier,
        icon: <Radio size={14} />,
        run: () => navigate({ tab: 'channels', channelId: c.id }),
      });
    }
    for (const p of prs.filter(isOpenPr)) {
      cmds.push({
        id: `pr-${p.id}`,
        label: `PR #${p.number} ${p.title}`,
        group: 'Pull request',
        hint: prStatusLabel(p.status),
        icon: <GitPullRequest size={14} />,
        run: () => navigate({ tab: 'prs', prId: p.id }),
      });
    }
    return cmds;
  }, [navigate, seedDemo, refreshAll, humanQueue, namespaces, channels, prs, notify]);

  useEffect(() => {
    if (selectedFqn) {
      void loadTableDetail(activeCatalogId, selectedFqn);
    } else {
      setTableDetail(null);
    }
  }, [activeCatalogId, selectedFqn, loadTableDetail]);

  const openPrCount = prs.filter(isOpenPr).length;

  return (
    <RefreshContext.Provider value={refreshContextValue}>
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
          assetHealth && assetHealth.total_assets > 0 ? assetHealth.overall_score : null
        }
        ltsReaderCount={ltsReaderCount}
        humanQueueCount={humanQueue.length}
        theme={theme}
        onToggleTheme={() => setTheme((t) => (t === 'dark' ? 'light' : 'dark'))}
        onOpenPalette={() => setPaletteOpen(true)}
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

        {activeTab === 'mission' && (
          <MissionControlTab
            catalogId={activeCatalogId}
            namespaces={namespaces}
            treeLoading={treeLoading}
            prs={prs}
            channels={channels}
            alerts={alerts}
            workflowRuns={workflowRuns}
            assetHealth={assetHealth}
            scheduler={scheduler}
            schedulerError={schedulerError}
            auditVerify={auditVerify}
            me={me}
            seeding={seeding}
            seedResult={seedResult}
            onSeedDemo={seedDemo}
            onNavigate={navigate}
            onAckAlert={async (id) => {
              try {
                await api.ackAlert(id);
                await loadGlobalData();
              } catch (err) {
                notify('error', 'Ack failed', describeApiError(err));
              }
            }}
            onRefresh={refreshAll}
            notify={notify}
          />
        )}

        {activeTab === 'branches' && (
          <BranchTopologyTab
            catalogId={activeCatalogId}
            namespaces={namespaces}
            selectedFqn={selectedFqn}
            onSelectFqn={setSelectedFqn}
            tableDetail={tableDetail}
            detailLoading={detailLoading}
            prs={prs}
            channels={channels}
            onRefresh={refreshAll}
            onOpenPr={(id) => navigate({ tab: 'prs', prId: id })}
            onOpenChannels={() => navigate({ tab: 'channels' })}
            onSeedDemo={seedDemo}
            seeding={seeding}
            notify={notify}
          />
        )}

        {activeTab === 'channels' && (
          <ReleaseChannelsTab
            catalogId={activeCatalogId}
            channels={channels}
            channelsError={channelsError}
            loading={channelsLoading}
            namespaces={namespaces}
            focusChannelId={focusChannelId}
            onRefresh={loadEnterpriseData}
            onSeedDemo={seedDemo}
            seeding={seeding}
            onOpenTopology={(fqn) => navigate({ tab: 'branches', fqn })}
            notify={notify}
            devMode={healthz?.dev_mode ?? healthz?.auth_mode === 'dev_header'}
          />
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
            onRefreshPrs={async () => {
              await loadGlobalData();
              if (selectedFqn) await loadTableDetail(activeCatalogIdRef.current, selectedFqn);
            }}
            notify={notify}
            focusPrId={focusPrId}
            focusPrNumber={focusPrNumber}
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

        {activeTab === 'watch' && <UpstreamWatchTab notify={notify} />}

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

      <CommandPalette open={paletteOpen} onClose={() => setPaletteOpen(false)} commands={paletteCommands} />

      <ToastContainer
        toasts={toasts}
        onDismiss={(id) => setToasts((prev) => prev.filter((t) => t.id !== id))}
      />
    </div>
    </RefreshContext.Provider>
  );
};

export default App;
