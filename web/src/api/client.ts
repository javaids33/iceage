import type {
  AddConsumerInput,
  AgentConfigInput,
  AgentConfigView,
  AgentRun,
  AgentsState,
  CoordinationReport,
  ExplainResult,
  WatchAcceptReport,
  WatchCard,
  WatchCheckReport,
  WatchContract,
  WatchDetail,
  WatchedTable,
  WatchView,
  AlertItem,
  ApiToken,
  AuditChainVerification,
  AuditEvent,
  AuditQuery,
  AuthConfig,
  AuthMe,
  ChannelBackport,
  ChannelConsumer,
  ChannelDetail,
  CreateChannelInput,
  CreatedApiToken,
  CreateTokenInput,
  GitOpsBundle,
  GitOpsExportInput,
  GitOpsExportResult,
  GitOpsImportInput,
  GitOpsImportResult,
  GitOpsPlan,
  HeartbeatInput,
  ReleaseChannel,
  RoleBinding,
  SchedulerStatus,
  SeedMultibranchResponse,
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
import { humanizeError } from '../utils/format';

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

// ---------------------------------------------------------------------------
// Session identity (RBAC). Stored in localStorage so a demo operator can switch
// between an API token (enforced mode) and dev actor headers (dev mode).
// ---------------------------------------------------------------------------

const LS_TOKEN = 'iceage.auth.token';
const LS_ACTOR = 'iceage.auth.actor';
const LS_ROLE = 'iceage.auth.role';

export interface SessionIdentity {
  token: string;
  actor: string;
  role: string;
}

function lsGet(key: string): string {
  try {
    return window.localStorage.getItem(key) ?? '';
  } catch {
    return '';
  }
}

function lsSet(key: string, value: string): void {
  try {
    if (value) window.localStorage.setItem(key, value);
    else window.localStorage.removeItem(key);
  } catch {
    /* storage unavailable */
  }
}

export function getSessionIdentity(): SessionIdentity {
  return { token: lsGet(LS_TOKEN), actor: lsGet(LS_ACTOR), role: lsGet(LS_ROLE) };
}

export function setSessionIdentity(id: Partial<SessionIdentity>): void {
  if (id.token !== undefined) lsSet(LS_TOKEN, id.token.trim());
  if (id.actor !== undefined) lsSet(LS_ACTOR, id.actor.trim());
  if (id.role !== undefined) lsSet(LS_ROLE, id.role.trim());
}

function authHeaders(): Record<string, string> {
  const { token, actor, role } = getSessionIdentity();
  const h: Record<string, string> = {};
  if (token) h.Authorization = `Bearer ${token}`;
  if (actor) h['X-IceAge-Actor'] = actor;
  if (role) h['X-IceAge-Role'] = role;
  return h;
}

/** True for 401/403 errors so views can show an RBAC-specific message. */
export function isAuthError(err: unknown): err is ApiError {
  return err instanceof ApiError && (err.status === 401 || err.status === 403);
}

/** Human-friendly message that explains 401/403 in RBAC terms. */
export function describeApiError(err: unknown): string {
  if (err instanceof ApiError) {
    if (err.status === 401) {
      return `Not authenticated: ${err.message}. Set an API token under Settings → Access & Audit.`;
    }
    if (err.status === 403) {
      return `Permission denied: ${err.message}. Your role cannot perform this action — ask an Admin for a role binding.`;
    }
    if (err.status === 0) return err.message;
    return err.message;
  }
  if (err instanceof Error) return humanizeError(err.message);
  return typeof err === 'string' ? humanizeError(err) : 'Unexpected error';
}

/** Window event fired after any successful state-changing API call. */
export const MUTATION_EVENT = 'iceage:mutated';

// POST endpoints that only read or preview; they do not change server state.
const READ_ONLY_POST = /\/(sql|reproduce|plan|bundle|test|verify)$/;

function announceMutation(path: string, method: string): void {
  if (method === 'GET' || method === 'HEAD') return;
  const bare = path.split('?')[0];
  if (READ_ONLY_POST.test(bare)) return;
  try {
    window.dispatchEvent(new CustomEvent(MUTATION_EVENT, { detail: { path: bare, method } }));
  } catch {
    /* non-browser environment */
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers: Record<string, string> = {
    Accept: 'application/json',
    ...(init?.body ? { 'Content-Type': 'application/json' } : {}),
    ...authHeaders(),
    ...(init?.headers as Record<string, string> | undefined),
  };

  let res: Response;
  try {
    // Demo builds (`npm run build:demo`) answer every call through one pluggable transport
    // (src/demo/transport.ts); normal builds compile this to a plain fetch.
    res = await (__ICEAGE_DEMO__
      ? import('../demo/transport').then((m) => m.demoFetch(path, { ...init, headers }))
      : fetch(path, { ...init, headers }));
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
    throw new ApiError(humanizeError(message), res.status, code, parsed);
  }

  announceMutation(path, (init?.method ?? 'GET').toUpperCase());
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

  // Pull Requests
  listPrs: async (): Promise<PullRequest[]> =>
    unwrapArray<PullRequest>(await request('/api/prs'), 'prs'),
  createPr: (input: CreatePrInput) =>
    request<PullRequest>('/api/prs', { method: 'POST', body: JSON.stringify(input) }),
  getPr: (id: string) => request<PullRequest>(`/api/prs/${enc(id)}`),
  // The server attributes the approval to the authenticated subject when no approver is sent,
  // which keeps the non-self-approval rule meaningful.
  approvePr: (id: string, approver?: string) =>
    request<PullRequest>(`/api/prs/${enc(id)}/approve`, {
      method: 'POST',
      body: JSON.stringify(approver ? { approver } : {}),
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
  /** Rebuild the PR branch on top of current main (used when the PR is out of date). */
  updatePrBranch: (id: string) =>
    request<PullRequest>(`/api/prs/${enc(id)}/update-branch`, { method: 'POST' }),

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
  getAssetHealth: (catalogId?: string) =>
    request<AssetHealthSummary>(
      catalogId ? `/api/asset-health?catalog=${enc(catalogId)}` : '/api/asset-health'
    ),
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

  // Scheduler HA lease
  schedulerStatus: () => request<SchedulerStatus>('/api/scheduler/status'),
  schedulerPause: () =>
    request<{ ok: boolean; paused: boolean }>('/api/scheduler/pause', { method: 'POST', body: '{}' }),
  schedulerResume: () =>
    request<{ ok: boolean; paused: boolean }>('/api/scheduler/resume', { method: 'POST', body: '{}' }),

  // Auth, RBAC & Audit
  authMe: () => request<AuthMe>('/api/auth/me'),
  authConfig: () => request<AuthConfig>('/api/auth/config'),
  listTokens: async (): Promise<ApiToken[]> =>
    unwrapArray<ApiToken>(await request('/api/auth/tokens'), 'tokens'),
  createToken: (input: CreateTokenInput) =>
    request<CreatedApiToken>('/api/auth/tokens', { method: 'POST', body: JSON.stringify(input) }),
  revokeToken: (id: string) =>
    request<{ ok: boolean }>(`/api/auth/tokens/${enc(id)}`, { method: 'DELETE' }),
  listRoleBindings: async (): Promise<RoleBinding[]> =>
    unwrapArray<RoleBinding>(await request('/api/auth/role-bindings'), 'role_bindings'),
  upsertRoleBinding: (input: { subject: string; role: string; provider?: string }) =>
    request<RoleBinding>('/api/auth/role-bindings', { method: 'POST', body: JSON.stringify(input) }),
  deleteRoleBinding: (id: string) =>
    request<{ ok: boolean }>(`/api/auth/role-bindings/${enc(id)}`, { method: 'DELETE' }),
  listAuditEvents: async (q: AuditQuery = {}): Promise<AuditEvent[]> => {
    const params = new URLSearchParams();
    if (q.limit) params.set('limit', String(q.limit));
    if (q.actor) params.set('actor', q.actor);
    if (q.action) params.set('action', q.action);
    if (q.resource_type) params.set('resource_type', q.resource_type);
    const qs = params.toString();
    return unwrapArray<AuditEvent>(
      await request(`/api/audit-events${qs ? `?${qs}` : ''}`),
      'events'
    );
  },
  verifyAuditChain: () => request<AuditChainVerification>('/api/audit-events/verify'),

  // Demo
  seedMultibranchDemo: (catalogId?: string) =>
    request<SeedMultibranchResponse>('/api/demo/seed-multibranch', {
      method: 'POST',
      body: JSON.stringify(catalogId ? { catalog_id: catalogId } : {}),
    }),

  // Branch ops
  dropBranch: (catalogId: string, fqn: string, branch: string) =>
    request<{ ok: boolean }>(
      `/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/branches/${enc(branch)}/drop`,
      { method: 'POST', body: '{}' }
    ),
  /** Admin-only break-glass move of main; refused while the branch has an open PR or if main moved. */
  fastForwardBranch: (catalogId: string, fqn: string, branch: string, expectedMainSnapshot?: string | null) =>
    request<{ ok: boolean }>(
      `/api/catalogs/${enc(catalogId)}/tables/${enc(fqn)}/branches/${enc(branch)}/fast-forward`,
      {
        method: 'POST',
        body: JSON.stringify(expectedMainSnapshot ? { expected_main_snapshot: String(expectedMainSnapshot) } : {}),
      }
    ),

  // LTS Release Channels
  listChannels: async (filter?: { catalog_id?: string; logical_asset?: string }): Promise<ReleaseChannel[]> => {
    const params = new URLSearchParams();
    if (filter?.catalog_id) params.set('catalog_id', filter.catalog_id);
    if (filter?.logical_asset) params.set('logical_asset', filter.logical_asset);
    const qs = params.toString();
    return unwrapArray<ReleaseChannel>(await request(`/api/channels${qs ? `?${qs}` : ''}`), 'channels');
  },
  getChannel: (id: string) => request<ChannelDetail>(`/api/channels/${enc(id)}`),
  createChannel: (input: CreateChannelInput) =>
    request<ReleaseChannel>('/api/channels', { method: 'POST', body: JSON.stringify(input) }),
  addChannelConsumer: (id: string, input: AddConsumerInput) =>
    request<ChannelConsumer>(`/api/channels/${enc(id)}/consumers`, {
      method: 'POST',
      body: JSON.stringify(input),
    }),
  updateConsumerStatus: (id: string, consumerId: string, status: string) =>
    request<ChannelConsumer>(
      `/api/channels/${enc(id)}/consumers/${enc(consumerId)}/status`,
      { method: 'POST', body: JSON.stringify({ status }) }
    ),
  channelHeartbeat: (id: string, input: HeartbeatInput) =>
    request<ChannelConsumer>(`/api/channels/${enc(id)}/heartbeat`, {
      method: 'POST',
      body: JSON.stringify(input),
    }),
  backportChannel: (id: string, sourceChannelId?: string) =>
    request<ChannelBackport>(`/api/channels/${enc(id)}/backport`, {
      method: 'POST',
      body: JSON.stringify({
        trigger_kind: 'manual',
        ...(sourceChannelId ? { source_channel_id: sourceChannelId } : {}),
      }),
    }),
  promoteChannel: (id: string, tier?: string, schemaVersion?: string) =>
    request<ReleaseChannel>(`/api/channels/${enc(id)}/promote`, {
      method: 'POST',
      body: JSON.stringify({
        ...(tier ? { tier } : {}),
        ...(schemaVersion ? { schema_version: schemaVersion } : {}),
      }),
    }),
  retireChannel: (id: string, force = false) =>
    request<ReleaseChannel>(`/api/channels/${enc(id)}/retire`, {
      method: 'POST',
      body: JSON.stringify({ force }),
    }),

  // Experimental agents
  getAgents: () => request<AgentsState>('/api/agents'),
  saveAgentConfig: (input: AgentConfigInput) =>
    request<{ config: AgentConfigView }>('/api/agents/config', { method: 'PUT', body: JSON.stringify(input) }),
  testAgents: () =>
    request<{ ok: boolean; followed_format: boolean; model: string; input_tokens: number; output_tokens: number; duration_ms: number }>(
      '/api/agents/test',
      { method: 'POST', body: '{}' },
    ),
  listAgentRuns: (limit = 50) =>
    request<{ runs: AgentRun[]; tokens_today: number }>(`/api/agents/runs?limit=${limit}`),
  explainWatch: (id: string, refresh = false) =>
    request<ExplainResult>(`/api/watched-tables/${enc(id)}/explain`, {
      method: 'POST',
      body: JSON.stringify({ refresh }),
    }),
  coordinatePr: (id: string) =>
    request<CoordinationReport>(`/api/prs/${enc(id)}/coordinate`, { method: 'POST', body: '{}' }),
  getPrCoordination: (id: string) =>
    request<{ run: AgentRun | null; output: CoordinationReport | null }>(`/api/prs/${enc(id)}/coordinate`),

  // Watched upstream tables
  listWatches: async (): Promise<WatchedTable[]> =>
    unwrapArray<WatchedTable>(await request('/api/watched-tables'), 'watched_tables'),
  getWatch: (id: string) => request<WatchDetail>(`/api/watched-tables/${enc(id)}?limit=100`),
  registerWatch: (input: { catalog_id: string; table_fqn: string; contract: WatchContract }) =>
    request<WatchedTable>('/api/watched-tables', { method: 'POST', body: JSON.stringify(input) }),
  checkWatch: (id: string) =>
    request<WatchCheckReport>(`/api/watched-tables/${enc(id)}/check`, { method: 'POST', body: '{}' }),
  acceptWatch: (id: string, snapshotId?: string) =>
    request<WatchAcceptReport>(`/api/watched-tables/${enc(id)}/accept`, {
      method: 'POST',
      body: JSON.stringify(snapshotId ? { snapshot_id: snapshotId } : {}),
    }),
  setWatchStatus: (id: string, status: 'paused' | 'watching') =>
    request<WatchedTable>(`/api/watched-tables/${enc(id)}/status`, {
      method: 'POST',
      body: JSON.stringify({ status }),
    }),
  deleteWatch: (id: string) =>
    request<{ deleted: boolean }>(`/api/watched-tables/${enc(id)}`, { method: 'DELETE' }),
  getWatchCard: (id: string) => request<WatchCard>(`/api/watched-tables/${enc(id)}/card`),
  createWatchView: (id: string, body: { catalog_id: string; view_fqn: string; source_ref?: string }) =>
    request<WatchView>(`/api/watched-tables/${enc(id)}/views`, { method: 'POST', body: JSON.stringify(body) }),
  deleteWatchView: (id: string, viewId: string) =>
    request<{ deleted: boolean; view_dropped: boolean }>(`/api/watched-tables/${enc(id)}/views/${enc(viewId)}`, {
      method: 'DELETE',
    }),

  // GitOps
  gitopsBundle: () => request<GitOpsBundle>('/api/gitops/bundle'),
  gitopsExport: (input: GitOpsExportInput) =>
    request<GitOpsExportResult>('/api/gitops/export', { method: 'POST', body: JSON.stringify(input) }),
  gitopsPlan: (input: GitOpsImportInput) =>
    request<GitOpsPlan>('/api/gitops/plan', { method: 'POST', body: JSON.stringify(input) }),
  gitopsImport: (input: GitOpsImportInput) =>
    request<GitOpsImportResult>('/api/gitops/import', { method: 'POST', body: JSON.stringify(input) }),
};
