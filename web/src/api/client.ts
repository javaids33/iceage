import type {
  AlertItem,
  AssetHealthItem,
  AssetHealthSummary,
  BlastRadiusResponse,
  CatalogConfig,
  CatalogTreeResponse,
  CheckinRequest,
  CheckinResponse,
  CreateCatalogInput,
  CreateIntegrationInput,
  CreateMigrationInput,
  CreatePrInput,
  CreateStorageRouteInput,
  DataIntegration,
  GitCommit,
  GitRepo,
  GuardrailPolicy,
  HealthzResponse,
  HookExecution,
  IntegrationRun,
  LifecycleHook,
  LineageResponse,
  MigrationRecord,
  PluginExecuteResult,
  PluginItem,
  PullRequest,
  QueryResult,
  ReproduceResponse,
  RevertRequest,
  RevertResponse,
  StorageRoute,
  TableDetailResponse,
  TrustedKey,
  WebhookConfig,
  WorkflowDef,
  WorkflowRun,
} from './types';

export class ApiError extends Error {
  status: number;
  code?: string;
  details?: unknown;

  constructor(message: string, status: number, code?: string, details?: unknown) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers: Record<string, string> = {
    Accept: 'application/json',
    ...(init?.body ? { 'Content-Type': 'application/json' } : {}),
    ...(init?.headers as Record<string, string> | undefined),
  };

  let res: Response;
  try {
    res = await fetch(path, { ...init, headers });
  } catch (err) {
    const msg = err instanceof Error ? err.message : 'Network error';
    throw new ApiError(`Request failed (${path}): ${msg}`, 0, 'NETWORK_ERROR');
  }

  const text = await res.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = text;
    }
  }

  if (!res.ok) {
    const obj = typeof parsed === 'object' && parsed !== null ? (parsed as Record<string, unknown>) : null;
    const message =
      (obj?.error as string) ||
      (obj?.message as string) ||
      (typeof parsed === 'string' && parsed) ||
      `HTTP ${res.status} ${res.statusText}`;
    const code = (obj?.code as string) || undefined;
    throw new ApiError(message, res.status, code, parsed);
  }

  return parsed as T;
}

function unwrapArray<T>(data: unknown, key: string): T[] {
  if (Array.isArray(data)) return data as T[];
  if (data && typeof data === 'object' && Array.isArray((data as Record<string, unknown>)[key])) {
    return (data as Record<string, unknown>)[key] as T[];
  }
  return [];
}

function enc(value: string): string {
  return encodeURIComponent(value);
}

export const api = {
  // System
  healthz: () => request<HealthzResponse>('/api/healthz'),

  // Catalogs & Storage Routes
  listCatalogs: async (): Promise<CatalogConfig[]> =>
    unwrapArray<CatalogConfig>(await request('/api/catalogs'), 'catalogs'),
  createCatalog: (input: CreateCatalogInput) =>
    request<CatalogConfig>('/api/catalogs', { method: 'POST', body: JSON.stringify(input) }),
  deleteCatalog: (id: string) =>
    request<{ ok: boolean }>(`/api/catalogs/${enc(id)}`, { method: 'DELETE' }),

  listStorageRoutes: async (): Promise<StorageRoute[]> =>
    unwrapArray<StorageRoute>(await request('/api/storage-routes'), 'storage_routes'),
  createStorageRoute: (input: CreateStorageRouteInput) =>
    request<StorageRoute>('/api/storage-routes', { method: 'POST', body: JSON.stringify(input) }),
  deleteStorageRoute: (id: string) =>
    request<{ ok: boolean }>(`/api/storage-routes/${enc(id)}`, { method: 'DELETE' }),

  // Explorer, DAG, Check-in & Revert
  getCatalogTree: (catalogId: string) =>
    request<CatalogTreeResponse>(`/api/catalogs/${enc(catalogId)}/tree`),

  getTableDetail: (catalogId: string, fqn: string) =>
    request<TableDetailResponse>(`/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}`),

  checkinTable: (catalogId: string, fqn: string, payload: CheckinRequest) =>
    request<CheckinResponse>(`/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/checkin`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  reproduceTable: (catalogId: string, fqn: string, snapshotId?: string | number) =>
    request<ReproduceResponse>(`/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/reproduce`, {
      method: 'POST',
      body: JSON.stringify(snapshotId !== undefined ? { snapshot_id: snapshotId } : {}),
    }),

  revertTable: (catalogId: string, fqn: string, payload: RevertRequest) =>
    request<RevertResponse>(`/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/revert`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),

  setHold: (catalogId: string, fqn: string, hold: boolean) =>
    request<{ ok: boolean; hold: boolean }>(
      `/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/hold`,
      { method: 'POST', body: JSON.stringify({ hold }) }
    ),

  runSql: (catalogId: string, fqn: string, sql: string) =>
    request<QueryResult>(`/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/sql`, {
      method: 'POST',
      body: JSON.stringify({ sql }),
    }),

  // Lineage & Migrations
  getLineage: (catalogId: string) =>
    request<LineageResponse>(`/api/catalogs/${enc(catalogId)}/lineage`),

  getBlastRadius: (catalogId: string, fqn: string) =>
    request<BlastRadiusResponse>(
      `/api/catalogs/${enc(catalogId)}/lineage/blast-radius/${enc(fqn)}`
    ),

  listMigrations: async (): Promise<MigrationRecord[]> =>
    unwrapArray<MigrationRecord>(await request('/api/migrations'), 'migrations'),
  createMigration: (input: CreateMigrationInput) =>
    request<MigrationRecord>('/api/migrations', { method: 'POST', body: JSON.stringify(input) }),
  advanceMigration: (id: string) =>
    request<MigrationRecord>(`/api/migrations/${enc(id)}/advance`, { method: 'POST', body: '{}' }),
  retireMigration: (id: string) =>
    request<MigrationRecord>(`/api/migrations/${enc(id)}/retire`, { method: 'POST', body: '{}' }),

  // Pull Requests & A/B
  listPrs: async (): Promise<PullRequest[]> =>
    unwrapArray<PullRequest>(await request('/api/prs'), 'prs'),
  createPr: (input: CreatePrInput) =>
    request<PullRequest>('/api/prs', { method: 'POST', body: JSON.stringify(input) }),
  getPr: (id: string) => request<PullRequest>(`/api/prs/${enc(id)}`),
  approvePr: (id: string, approver = 'data-eng') =>
    request<PullRequest>(`/api/prs/${enc(id)}/approve`, {
      method: 'POST',
      body: JSON.stringify({ approver }),
    }),
  mergePr: (id: string) =>
    request<PullRequest>(`/api/prs/${enc(id)}/merge`, { method: 'POST', body: '{}' }),
  closePr: (id: string, reason?: string, reject = false) =>
    request<PullRequest>(`/api/prs/${enc(id)}/close`, {
      method: 'POST',
      body: JSON.stringify({ reject, reason: reason ?? 'Closed from Web UI' }),
    }),
  recheckPr: (id: string) =>
    request<PullRequest>(`/api/prs/${enc(id)}/recheck`, { method: 'POST', body: '{}' }),

  // Workflows / Actions
  listWorkflows: async (): Promise<WorkflowDef[]> =>
    unwrapArray<WorkflowDef>(await request('/api/workflows'), 'workflows'),
  createWorkflow: (input: { name: string; definition_yaml: string; enabled?: boolean }) =>
    request<WorkflowDef>('/api/workflows', { method: 'POST', body: JSON.stringify(input) }),
  triggerWorkflow: (id: string, payload?: { trigger_ref?: string; catalog_id?: string }) =>
    request<WorkflowRun>(`/api/workflows/${enc(id)}/trigger`, {
      method: 'POST',
      body: JSON.stringify(payload ?? {}),
    }),
  listWorkflowRuns: async (): Promise<WorkflowRun[]> =>
    unwrapArray<WorkflowRun>(await request('/api/workflow-runs'), 'runs'),
  getWorkflowRun: (id: string) => request<WorkflowRun>(`/api/workflow-runs/${enc(id)}`),

  // Git Repos
  listGitRepos: async (): Promise<GitRepo[]> =>
    unwrapArray<GitRepo>(await request('/api/git-repos'), 'repos'),
  createGitRepo: (input: {
    name: string;
    source_type: 'local' | 'remote';
    location: string;
    default_branch?: string;
    transforms_root?: string;
  }) => request<GitRepo>('/api/git-repos', { method: 'POST', body: JSON.stringify(input) }),
  deleteGitRepo: (id: string) =>
    request<{ ok: boolean }>(`/api/git-repos/${enc(id)}`, { method: 'DELETE' }),
  listGitCommits: async (id: string, subpath?: string): Promise<GitCommit[]> => {
    const q = subpath ? `?subpath=${enc(subpath)}` : '';
    return unwrapArray<GitCommit>(await request(`/api/git-repos/${enc(id)}/commits${q}`), 'commits');
  },
  getGitDiff: (id: string, base: string, head: string, subpath?: string) => {
    const params = new URLSearchParams({ base, head });
    if (subpath) params.set('subpath', subpath);
    return request<{ diff: string }>(`/api/git-repos/${enc(id)}/diff?${params.toString()}`);
  },
  openPrFromGit: (
    id: string,
    input: {
      git_ref: string;
      subpath?: string;
      catalog_id: string;
      target: string;
      title?: string;
      signing_key_id?: string;
    }
  ) =>
    request<PullRequest>(`/api/git-repos/${enc(id)}/open-pr`, {
      method: 'POST',
      body: JSON.stringify(input),
    }),

  // Data Integrations
  listIntegrations: async (): Promise<DataIntegration[]> =>
    unwrapArray<DataIntegration>(await request('/api/integrations'), 'integrations'),
  createIntegration: (input: CreateIntegrationInput) =>
    request<DataIntegration>('/api/integrations', { method: 'POST', body: JSON.stringify(input) }),
  deleteIntegration: (id: string) =>
    request<{ ok: boolean }>(`/api/integrations/${enc(id)}`, { method: 'DELETE' }),
  runIntegration: (id: string) =>
    request<IntegrationRun>(`/api/integrations/${enc(id)}/run`, { method: 'POST', body: '{}' }),
  listIntegrationRuns: async (id: string): Promise<IntegrationRun[]> =>
    unwrapArray<IntegrationRun>(
      await request(`/api/integrations/${enc(id)}/runs`),
      'runs'
    ),

  // Asset Health
  getAssetHealth: () => request<AssetHealthSummary>('/api/asset-health'),
  evaluateAssetHealth: (catalogId?: string) =>
    request<AssetHealthSummary>('/api/asset-health/evaluate', {
      method: 'POST',
      body: JSON.stringify(catalogId ? { catalog_id: catalogId } : {}),
    }),
  getAssetHealthDetail: (fqn: string) =>
    request<AssetHealthItem>(`/api/asset-health/${enc(fqn)}`),

  // Guardrails, Hooks, Keys, Alerts, Webhooks, Plugins
  listGuardrails: async (): Promise<GuardrailPolicy[]> => {
    const res = await request<GuardrailPolicy[] | { guardrails: GuardrailPolicy[] }>('/api/guardrails');
    if (Array.isArray(res)) return res;
    if (res && Array.isArray(res.guardrails)) return res.guardrails;
    return res && typeof res === 'object' ? [res as unknown as GuardrailPolicy] : [];
  },
  updateGuardrails: (policy: GuardrailPolicy) =>
    request<GuardrailPolicy>('/api/guardrails', { method: 'PUT', body: JSON.stringify(policy) }),

  listHooks: async (): Promise<LifecycleHook[]> =>
    unwrapArray<LifecycleHook>(await request('/api/hooks'), 'hooks'),
  createHook: (hook: Omit<LifecycleHook, 'id' | 'created_at'>) =>
    request<LifecycleHook>('/api/hooks', { method: 'POST', body: JSON.stringify(hook) }),
  deleteHook: (id: string) =>
    request<{ ok: boolean }>(`/api/hooks/${enc(id)}`, { method: 'DELETE' }),
  listHookExecutions: async (): Promise<HookExecution[]> =>
    unwrapArray<HookExecution>(await request('/api/hook-executions'), 'executions'),

  listKeys: async (): Promise<TrustedKey[]> =>
    unwrapArray<TrustedKey>(await request('/api/keys'), 'keys'),
  createOrGenerateKey: (input: {
    action: 'generate' | 'import';
    label: string;
    owner?: string;
    public_key_hex?: string;
  }) => request<TrustedKey>('/api/keys', { method: 'POST', body: JSON.stringify(input) }),
  rotateKey: (id: string) =>
    request<TrustedKey>(`/api/keys/${enc(id)}/rotate`, { method: 'POST', body: '{}' }),
  revokeKey: (id: string, reason?: string) =>
    request<TrustedKey>(`/api/keys/${enc(id)}/revoke`, {
      method: 'POST',
      body: JSON.stringify({ reason: reason ?? 'Revoked via UI' }),
    }),
  trustKey: (input: {
    idOrHex: string;
    public_key_hex?: string;
    label?: string;
    owner?: string;
    status?: 'ACTIVE' | 'HISTORICAL_VERIFY_ONLY';
  }) =>
    request<TrustedKey>(`/api/keys/${enc(input.idOrHex)}/trust`, {
      method: 'POST',
      body: JSON.stringify({
        public_key_hex: input.public_key_hex ?? input.idOrHex,
        label: input.label ?? 'demo-trusted-key',
        owner: input.owner ?? 'demo',
        status: input.status ?? 'HISTORICAL_VERIFY_ONLY',
      }),
    }),

  listAlerts: async (): Promise<AlertItem[]> =>
    unwrapArray<AlertItem>(await request('/api/alerts'), 'alerts'),
  ackAlert: (id: string) =>
    request<AlertItem>(`/api/alerts/${enc(id)}/ack`, { method: 'POST', body: '{}' }),
  resolveAlert: (id: string) =>
    request<AlertItem>(`/api/alerts/${enc(id)}/resolve`, { method: 'POST', body: '{}' }),

  listWebhooks: async (): Promise<WebhookConfig[]> =>
    unwrapArray<WebhookConfig>(await request('/api/webhooks'), 'webhooks'),
  createWebhook: (input: {
    name: string;
    url: string;
    secret?: string;
    events: string[];
    enabled?: boolean;
  }) => request<WebhookConfig>('/api/webhooks', { method: 'POST', body: JSON.stringify(input) }),
  deleteWebhook: (id: string) =>
    request<{ ok: boolean }>(`/api/webhooks/${enc(id)}`, { method: 'DELETE' }),
  testWebhook: (id: string) =>
    request<{ ok: boolean; http_status?: number; error?: string }>(
      `/api/webhooks/${enc(id)}/test`,
      { method: 'POST', body: '{}' }
    ),

  listPlugins: async (): Promise<PluginItem[]> =>
    unwrapArray<PluginItem>(await request('/api/plugins'), 'plugins'),
  discoverPlugins: async (): Promise<PluginItem[]> =>
    unwrapArray<PluginItem>(
      await request('/api/plugins/discover', { method: 'POST', body: '{}' }),
      'plugins'
    ),
  togglePlugin: (id: string, enabled: boolean) =>
    request<PluginItem>(`/api/plugins/${enc(id)}/toggle`, {
      method: 'POST',
      body: JSON.stringify({ enabled }),
    }),
  executePlugin: (
    id: string,
    payload: { action: string; inputs: Record<string, unknown>; context?: Record<string, unknown> }
  ) =>
    request<PluginExecuteResult>(`/api/plugins/${enc(id)}/execute`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
};
