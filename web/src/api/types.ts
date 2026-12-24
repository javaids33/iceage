export type CodeKind = 'sql' | 'wasm' | 'exec';
export type ExecRuntime = 'python' | 'node' | 'bash';
export type ExecProtocol = 'arrow' | 'jsonl' | 'tsv';
export type KeyStatus = 'ACTIVE' | 'HISTORICAL_VERIFY_ONLY' | 'REVOKED';
export type CodeStatus =
  | 'SIGNED_VERIFIED'
  | 'TARGET_MISMATCH'
  | 'UNREGISTERED_SIGNER'
  | 'REVOKED_SIGNER'
  | 'COMPACTION_INHERITED'
  | 'UNMANAGED_WRITE'
  | 'STRIPPED_STATS'
  | 'NONE';

export type PrStatus =
  | 'AWAITING_REVIEW'
  | 'CHECKS_FAILING'
  | 'OUT_OF_DATE'
  | 'READY'
  | 'MERGED'
  | 'CLOSED'
  | 'REJECTED'
  // Legacy values that older databases may still contain.
  | 'OPEN'
  | 'CHECKS_RUNNING'
  | 'BLOCKED';

export type WorkflowStatus = 'QUEUED' | 'RUNNING' | 'PASSED' | 'FAILED' | 'CANCELLED';
export type AlertSeverity = 'info' | 'warning' | 'critical';
export type AlertStatus = 'OPEN' | 'ACKED' | 'RESOLVED';
export type StorageProvider = 'minio' | 'aws_s3' | 'azure_blob' | 'gcp_gcs' | 'local';
export type ConnectorType = 'object_store' | 'postgres' | 'mysql' | 'http_api';
export type HookPoint = 'pre-build' | 'pre-merge' | 'post-merge' | 'pre-rollback' | 'post-rollback';
export type HookKind = 'sql' | 'exec' | 'plugin' | 'http';
export type SchemaChangePolicy = 'allow' | 'require_approval' | 'block_breaking';
export type MigrationMode = 'compat_view' | 'dual_table';
export type MigrationStatus = 'ACTIVE' | 'DEPRECATED' | 'SUNSET_READY' | 'RETIRED';

export interface RuntimeAvailability {
  sql: boolean;
  wasm: boolean;
  python: boolean;
  node: boolean;
  bash: boolean;
  docker_sandbox: boolean;
}

export interface HealthzResponse {
  status: string;
  version?: string;
  sail_reachable?: boolean;
  runtimes?: Partial<RuntimeAvailability>;
  catalogs_count?: number;
  active_catalog?: string;
  unread_alerts?: number;
  overall_health_score?: number | null;
  scheduler_leader?: boolean;
  scheduler_holder_id?: string;
  scheduler_fencing_token?: number;
  scheduler_paused?: boolean;
  last_tick_at?: string | null;
  db_backend?: string;
  auth_mode?: string;
  /** True when auth_mode is dev_header (dev-only helpers may be shown). */
  dev_mode?: boolean;
}

export interface CatalogConfig {
  id: string;
  name: string;
  uri: string;
  warehouse: string;
  storage_route_id?: string | null;
  sail_remote?: string | null;
  auth_type?: string;
  is_default?: boolean;
  created_at?: string;
}

export interface CreateCatalogInput {
  name: string;
  uri: string;
  warehouse: string;
  storage_route_id?: string;
  sail_remote?: string | null;
  auth_type?: string;
  auth_config?: Record<string, unknown>;
  is_default?: boolean;
}

export interface StorageRoute {
  id: string;
  name: string;
  scheme: string;
  prefix: string;
  provider: StorageProvider;
  config_json?: Record<string, unknown> | string;
  created_at?: string;
}

export interface CreateStorageRouteInput {
  name: string;
  scheme: string;
  prefix: string;
  provider: StorageProvider;
  config?: Record<string, unknown>;
  credentials?: Record<string, unknown>;
}

export interface TreeAsset {
  fqn: string;
  namespace: string;
  name: string;
  asset_kind: 'table' | 'view' | 'mv';
  snapshot_count: number;
  current_snapshot_id?: string | number | null;
  code_status: CodeStatus;
  code_kind?: CodeKind | null;
  code_version?: string | null;
  hold: boolean;
  branches?: string[];
  total_records?: number | null;
  health_score?: number | null;
}

export interface TreeNamespace {
  namespace: string;
  assets: TreeAsset[];
}

export interface CatalogTreeResponse {
  catalog_id: string;
  namespaces: TreeNamespace[];
}

export interface SchemaField {
  id?: number;
  name: string;
  type: string;
  required?: boolean;
  doc?: string;
}

export interface SnapshotRef {
  name: string;
  type: 'branch' | 'tag';
  snapshot_id: string | number;
  max_ref_age_ms?: number | null;
}

export interface GitProvenance {
  repo_id?: string;
  remote_url?: string;
  branch?: string;
  commit_sha?: string;
  author?: string;
  message?: string;
  dirty?: boolean;
  subpath?: string;
}

export interface TableManifest {
  name?: string;
  version?: string;
  kind?: CodeKind;
  runtime?: ExecRuntime;
  protocol?: ExecProtocol;
  target?: string;
  entrypoint?: string;
  inputs?: Record<string, string>;
  outputs?: Array<{ name: string; target: string; entrypoint: string }>;
  schedule?: string;
  gates?: Array<Record<string, unknown>>;
  after?: Array<Record<string, unknown>>;
  git?: GitProvenance;
}

export interface CommitNode {
  snapshot_id: string | number;
  parent_snapshot_id?: string | number | null;
  sequence_number?: number;
  timestamp_ms: number;
  operation: string;
  summary: Record<string, string>;
  refs: string[];
  has_puffin_stats: boolean;
  code_status: CodeStatus;
  signer?: string | null;
  bundle_sha256?: string | null;
  manifest?: TableManifest | null;
  git_provenance?: GitProvenance | null;
  entrypoint_preview?: string | null;
  source_files?: Record<string, string>;
  /** ref name -> "branch" | "tag" */
  ref_types?: Record<string, string>;
  schema_id?: number | null;
}

/** Mirrors iceage-server `BranchSummaryDto` (snapshot ids serialized as strings). */
export type BranchRole =
  | 'production'
  | 'lts'
  | 'release_tag'
  | 'candidate'
  | 'quarantined'
  | 'branch'
  | string;

export interface BranchSummary {
  name: string;
  ref_type: 'branch' | 'tag' | string;
  snapshot_id: string;
  schema_id?: number | null;
  max_ref_age_ms?: number | null;
  code_version?: string | null;
  code_status: CodeStatus;
  row_count?: number | null;
  channel_tier?: ChannelTier | null;
  role: BranchRole;
}

export interface CronStatus {
  schedule?: string | null;
  next_fire?: string | null;
  last_run?: string | null;
  is_due?: boolean;
  held?: boolean;
}

export interface QueryResult {
  columns: string[];
  rows: Array<Record<string, unknown>>;
  row_count: number;
  elapsed_ms?: number;
}

export interface TableDetailResponse {
  catalog_id: string;
  fqn: string;
  asset_kind: 'table' | 'view' | 'mv';
  location?: string;
  current_snapshot_id?: string | number | null;
  hold: boolean;
  schema: SchemaField[];
  refs: SnapshotRef[];
  branch_summaries?: BranchSummary[];
  raw_refs?: unknown;
  snapshots: CommitNode[];
  active_manifest?: TableManifest | null;
  active_source?: string | null;
  active_files?: Record<string, string>;
  active_signer?: string | null;
  active_code_status?: CodeStatus;
  git_provenance?: GitProvenance | null;
  cron_status?: CronStatus | null;
  preview?: QueryResult | null;
  /** Why the table could not be previewed (for example delete files IceAge cannot apply). */
  preview_error?: string | null;
  properties?: Record<string, string>;
}

export interface CheckinRequest {
  name?: string;
  version: string;
  kind: CodeKind;
  runtime?: ExecRuntime;
  protocol?: ExecProtocol;
  entrypoint: string;
  code: string;
  extra_files?: Record<string, string>;
  inputs?: Record<string, string>;
  schedule?: string;
  gates?: Array<Record<string, unknown>>;
  output_schema?: Record<string, string>;
  signing_key_id?: string;
  branch_name?: string;
  open_pr?: boolean;
  pr_title?: string;
  pr_description?: string;
  from_git?: {
    repo_id: string;
    git_ref: string;
    subpath?: string;
  };
}

export interface CheckinResponse {
  ok: boolean;
  branch_name: string;
  snapshot_id?: string | number | null;
  bundle_sha256?: string;
  pr_id?: string | null;
  pr_number?: number | null;
  sandbox_mode?: string;
  message?: string;
}

export interface ReproduceResponse {
  reproduced: boolean;
  snapshot_id: string | number;
  diff_rows: number;
  elapsed_ms?: number;
  details?: string;
}

export interface RevertRequest {
  snapshot_id?: string | number;
  run_id?: string;
  hold?: boolean;
  /** Free-text reason, recorded in the audit log. */
  reason?: string;
}

export interface RevertResponse {
  ok: boolean;
  fqn: string;
  reverted_to_snapshot_id: string | number;
  hold: boolean;
  elapsed_ms?: number;
}

export interface LineageNode {
  id: string;
  fqn: string;
  catalog_id: string;
  namespace: string;
  name: string;
  node_type: 'Table' | 'View' | 'MaterializedView' | 'IntegrationSource' | 'ExternalBucket' | string;
  code_status?: CodeStatus;
  hold?: boolean;
  health_score?: number | null;
}

export interface LineageEdge {
  from: string;
  to: string;
  edge_type: string;
  alias?: string;
}

export interface LineageResponse {
  nodes: LineageNode[];
  edges: LineageEdge[];
}

export interface BlastRadiusResponse {
  target: string;
  direct_dependents: string[];
  transitive_dependents: Array<{ fqn: string; depth: number; catalog_id?: string } | string>;
  affected_schemas: string[];
  affected_catalogs: string[];
  affected_views: string[];
  held_tables: string[];
  scheduled_pipelines_impacted: string[];
}

export interface MigrationRecord {
  id: string;
  name: string;
  catalog_id: string;
  v1_table: string;
  v2_table: string;
  compat_view?: string | null;
  mode: MigrationMode;
  status: MigrationStatus;
  sunset_at?: string | null;
  v1_reads_estimate?: number;
  notes?: string | null;
  created_at?: string;
  updated_at?: string;
}

export interface CreateMigrationInput {
  name: string;
  catalog_id: string;
  v1_table: string;
  v2_table: string;
  compat_view?: string;
  mode: MigrationMode;
  sunset_at?: string;
  notes?: string;
}

export interface SchemaDiffItem {
  column: string;
  change: 'added' | 'removed' | 'type_changed' | 'nullability_changed';
  before_type?: string | null;
  after_type?: string | null;
  breaking: boolean;
}

export interface PrDiffSummary {
  code_diff?: string;
  schema_diff?: SchemaDiffItem[];
  row_diff?: {
    base_rows: number;
    head_rows: number;
    except_all_count: number;
    delta_percent?: number;
    sample_added?: Array<Record<string, unknown>>;
    sample_removed?: Array<Record<string, unknown>>;
  };
  guardrail_verdict?: {
    passed: boolean;
    violations: string[];
    warnings?: string[];
  };
  /** Quality gates removed or loosened by this PR; need an independent approval. */
  weakened_checks?: string[];
  /** Guardrail messages that an approval would resolve. */
  awaiting_review?: string[];
  /** How the row diff baseline was produced. */
  comparison?: PrComparison | null;
}

export interface PrComparison {
  mode: 'main_snapshot' | 'control_rebuild' | 'new_table' | string;
  note: string;
  candidate_inputs?: Record<string, string>;
  main_inputs?: Record<string, string> | null;
  control_snapshot_id?: string | null;
}

export interface PullRequest {
  id: string;
  number: number;
  title: string;
  description?: string;
  catalog_id: string;
  author: string;
  status: PrStatus;
  branch_name: string;
  targets: string[];
  base_snapshots: Record<string, string | number>;
  head_snapshots: Record<string, string | number>;
  bundle_sha256?: string | null;
  git_repo_id?: string | null;
  git_ref?: string | null;
  git_commit_sha?: string | null;
  diff_summary?: PrDiffSummary | null;
  blast_radius?: BlastRadiusResponse | null;
  approvals: Array<{ approver: string; approved_at: string } | string>;
  approvals_detail?: PrApproval[];
  /** Inputs the PR was built on pinned snapshots of, and where each stands now (detail only). */
  input_pins?: PrInputPin[];
  /** Upstream-change notices this PR answers (detail only). */
  fixes_notices?: string[];
  /** main moved since the PR branch was built. */
  out_of_date?: boolean;
  workflow_runs?: WorkflowRun[];
  expires_at?: string | null;
  created_at: string;
  updated_at?: string;
  merged_at?: string | null;
}

/** What an approver weighed before approving; required of agent approvers. */
export interface ApprovalAssessment {
  risk: string;
  summary: string;
  factors: Array<{ name: string; finding: string; evidence?: string }>;
  relied_on?: string[];
}

export interface PrApproval {
  approver: string;
  approved_at: string | null;
  agent?: boolean;
  assessment?: ApprovalAssessment | null;
}

export interface PrInputPin {
  alias: string;
  table: string;
  pinned_snapshot_id: string;
  main_snapshot_id?: string | null;
  state: 'on_main' | 'merged' | 'waiting' | 'orphaned' | 'expired' | 'unknown' | string;
  next_step: string;
}

export interface CreatePrInput {
  title: string;
  description?: string;
  catalog_id: string;
  target?: string;
  targets?: string[];
  branch_name?: string;
  author?: string;
  kind?: CodeKind;
  runtime?: ExecRuntime;
  entrypoint?: string;
  code?: string;
  version?: string;
  inputs?: Record<string, string>;
  signing_key_id?: string;
  ab_candidates?: Array<{ label: string; kind: CodeKind; runtime?: ExecRuntime; entrypoint: string; code: string }>;
}

export interface WorkflowDef {
  id: string;
  name: string;
  source_path?: string | null;
  definition_yaml: string;
  triggers: Record<string, unknown>;
  enabled: boolean;
  created_at?: string;
  updated_at?: string;
}

export interface WorkflowStep {
  id: string;
  run_id: string;
  step_index: number;
  name: string;
  action_type: string;
  status: WorkflowStatus;
  exit_code?: number | null;
  duration_ms?: number | null;
  log_text?: string;
  output_json?: unknown;
  started_at?: string;
  finished_at?: string;
}

export interface WorkflowRun {
  id: string;
  workflow_id: string;
  workflow_name?: string;
  trigger_type: string;
  trigger_ref?: string | null;
  pr_id?: string | null;
  status: WorkflowStatus;
  started_at: string;
  finished_at?: string | null;
  summary_json?: Record<string, unknown>;
  steps?: WorkflowStep[];
}

export interface GitRepo {
  id: string;
  name: string;
  source_type: 'local' | 'remote';
  location: string;
  local_checkout_path?: string | null;
  default_branch: string;
  transforms_root?: string | null;
  last_synced_at?: string | null;
  created_at?: string;
}

export interface GitCommit {
  sha: string;
  short_sha?: string;
  author: string;
  timestamp: string;
  message: string;
  files?: string[];
}

export interface DataIntegration {
  id: string;
  name: string;
  connector_type: ConnectorType;
  config: Record<string, unknown>;
  target_catalog_id: string;
  target_table: string;
  write_mode: 'append' | 'overwrite';
  schedule?: string | null;
  trigger_downstream: boolean;
  enabled: boolean;
  last_run_at?: string | null;
  created_at?: string;
}

export interface CreateIntegrationInput {
  name: string;
  connector_type: ConnectorType;
  config: Record<string, unknown>;
  credentials?: Record<string, unknown>;
  target_catalog_id: string;
  target_table: string;
  write_mode: 'append' | 'overwrite';
  schedule?: string;
  trigger_downstream?: boolean;
}

export interface IntegrationRun {
  id: string;
  integration_id: string;
  status: 'RUNNING' | 'SUCCEEDED' | 'FAILED';
  rows_ingested: number;
  snapshot_id?: string | number | null;
  downstream_triggered: string[];
  error?: string | null;
  started_at: string;
  finished_at?: string | null;
  /** Outcome of the downstream rebuilds; `status` is the ingest's. */
  downstream_status?: 'SUCCEEDED' | 'FAILED' | 'SKIPPED' | null;
  downstream_errors?: string[];
}

export interface AssetHealthItem {
  id?: string;
  catalog_id: string;
  asset_fqn: string;
  asset_kind: 'table' | 'view' | 'mv' | 'integration';
  score: number;
  freshness_score: number;
  quality_score: number;
  contract_score: number;
  maintenance_score: number;
  stale_branches_count: number;
  unsigned_writes_count: number;
  issues: Array<{ severity: AlertSeverity; category: string; message: string } | string>;
  checked_at: string;
}

export interface AssetHealthSummary {
  /** null when every catalog was unreachable; show "unreachable", never a score. */
  overall_score: number | null;
  /** 'ok' | 'partial' (some tables errored or a catalog was unreachable) | 'unreachable' */
  status?: 'ok' | 'partial' | 'unreachable';
  errored_count?: number;
  errors?: Array<{ catalog_id: string; asset_fqn: string; message: string }>;
  unreachable_catalogs?: Array<{ catalog_id: string; error: string }>;
  total_assets: number;
  healthy_count: number;
  warning_count: number;
  critical_count: number;
  assets: AssetHealthItem[];
}

export interface GuardrailPolicy {
  id?: string;
  scope: string;
  require_signed_bundle: boolean;
  require_active_signer: boolean;
  require_gates_pass: boolean;
  schema_change_policy: SchemaChangePolicy;
  max_row_delta_percent: number | null;
  require_git_clean: boolean;
  max_branch_age_hours: number;
  require_approvals: number;
  updated_at?: string;
}

export interface LifecycleHook {
  id: string;
  name: string;
  point: HookPoint;
  scope: string;
  kind: HookKind;
  command_or_ref: string;
  critical: boolean;
  enabled: boolean;
  timeout_sec: number;
  created_at?: string;
}

export interface HookExecution {
  id: string;
  hook_id: string;
  hook_name?: string;
  point: HookPoint;
  context_id: string;
  status: string;
  auto_rolled_back: boolean;
  output_text?: string;
  duration_ms?: number;
  executed_at: string;
}

export interface TrustedKey {
  key_id: string;
  public_key_hex: string;
  label: string;
  owner: string;
  status: KeyStatus;
  created_at: string;
  rotated_at?: string | null;
  revoked_at?: string | null;
  reason?: string | null;
}

export interface AlertItem {
  id: string;
  severity: AlertSeverity;
  category: string;
  catalog_id?: string | null;
  asset_fqn?: string | null;
  title: string;
  message: string;
  details?: Record<string, unknown>;
  status: AlertStatus;
  created_at: string;
  resolved_at?: string | null;
}

export interface WebhookConfig {
  id: string;
  name: string;
  url: string;
  secret?: string;
  events: string[];
  enabled: boolean;
  last_status?: number | null;
  last_error?: string | null;
  last_delivered_at?: string | null;
  created_at?: string;
}

export interface PluginItem {
  id: string;
  name: string;
  version: string;
  kind: 'cli_jsonrpc' | 'wasi' | 'http';
  description?: string;
  manifest_path?: string;
  capabilities: string[];
  actions: Array<{ name: string; description?: string; inputs_schema?: Record<string, unknown> }>;
  enabled: boolean;
  installed_at?: string;
}

export interface PluginExecuteResult {
  status: string;
  logs: string[];
  artifacts?: Record<string, unknown>;
  checks?: Array<{ name: string; ok: boolean; detail?: string }>;
}


// ---------------------------------------------------------------------------
// Enterprise: Auth, RBAC, Audit, Scheduler HA
// ---------------------------------------------------------------------------

export type RoleName = 'viewer' | 'engineer' | 'approver' | 'admin';

export interface AuthMe {
  subject: string;
  role: RoleName | string;
  auth_method: string;
  token_id?: string | null;
  permissions: {
    read: boolean;
    write_data: boolean;
    approve_or_merge: boolean;
    admin: boolean;
  };
}

export interface DbBackendInfo {
  backend: string;
  ha_ready: boolean;
  notes?: string | null;
}

export interface AuthConfig {
  auth_mode: string;
  oidc_configured: boolean;
  oidc_issuer?: string | null;
  oidc_client_id?: string | null;
  github_sso_configured: boolean;
  bootstrap_admin_token_configured: boolean;
  db_backend?: DbBackendInfo | string | null;
}

/** `ApiTokenRecord` (token_hash is never serialized). */
export interface ApiToken {
  id: string;
  name: string;
  subject: string;
  role: string;
  created_by: string;
  created_at: string;
  expires_at?: string | null;
  revoked_at?: string | null;
}

/** Response of POST /api/auth/tokens — `token` is only ever shown once. */
export interface CreatedApiToken extends ApiToken {
  token: string;
}

export interface CreateTokenInput {
  name: string;
  subject?: string;
  role?: RoleName;
  expires_in_days?: number;
}

export interface RoleBinding {
  id: string;
  subject: string;
  role: string;
  provider: string;
  created_at: string;
}

export interface AuditEvent {
  id: string;
  ts: string;
  actor: string;
  actor_role: string;
  auth_method: string;
  action: string;
  resource_type: string;
  resource_id?: string | null;
  /** Human-readable resource name, e.g. "PR #2" or "channel v1-lts". */
  resource_label?: string | null;
  catalog_id?: string | null;
  outcome: string;
  status_code: number;
  details_json: unknown;
  prev_hash: string;
  event_hash: string;
}

export interface AuditChainVerification {
  valid: boolean;
  total_events: number;
  checked_events: number;
  broken_event_id?: string | null;
  error?: string | null;
  head_hash?: string | null;
}

export interface AuditQuery {
  limit?: number;
  actor?: string;
  action?: string;
  resource_type?: string;
}

export interface SchedulerStatus {
  scheduler_leader: boolean;
  scheduler_holder_id: string;
  local_node_id: string;
  scheduler_fencing_token: number;
  lease_acquired_at?: string | null;
  lease_expires_at?: string | null;
  paused: boolean;
  last_tick_at?: string | null;
  db_backend: string;
  db_ha_ready: boolean;
  db_notes?: string | null;
  auth_mode: string;
}

// ---------------------------------------------------------------------------
// LTS Release Channels (iceage-cicd/src/channels.rs)
// ---------------------------------------------------------------------------

export type ChannelTier = 'LTS' | 'CURRENT' | 'CANARY' | 'DEPRECATED' | 'RETIRED';
export type ChannelBackingMode = 'compat_view' | 'dual_table' | 'iceberg_branch';
export type ConsumerStatus = 'ON_LTS' | 'DUAL_READING' | 'MIGRATED' | 'WAIVED';

export interface ChannelBackport {
  id: string;
  source_channel_id: string;
  target_channel_id: string;
  trigger_kind: string;
  /** i64 in Rust; serialized as a JSON number (may lose precision past 2^53). */
  source_snapshot_id?: string | number | null;
  target_snapshot_id?: string | number | null;
  status: string;
  error?: string | null;
  started_at: string;
  finished_at?: string | null;
}

/** `ChannelView` = flattened `ReleaseChannelRecord` + computed telemetry. */
export interface ReleaseChannel {
  id: string;
  catalog_id: string;
  logical_asset: string;
  channel_name: string;
  channel_tier: ChannelTier | string;
  backing_mode: ChannelBackingMode | string;
  target_fqn: string;
  iceberg_ref?: string | null;
  schema_version: string;
  pinned_bundle_sha256?: string | null;
  migration_id?: string | null;
  auto_backport: boolean;
  sunset_at?: string | null;
  sunset_policy: string;
  last_published_snapshot_id?: string | number | null;
  last_published_at?: string | null;
  created_at: string;
  updated_at: string;
  consumers_total: number;
  consumers_on_lts: number;
  consumers_dual_reading: number;
  consumers_migrated: number;
  consumers_waived: number;
  consumer_progress_pct: number;
  traffic_progress_pct: number;
  reads_24h: number;
  reads_total: number;
  days_to_sunset?: number | null;
  overdue: boolean;
  latest_backport?: ChannelBackport | null;
}

export interface ChannelConsumer {
  id: string;
  channel_id: string;
  consumer_name: string;
  consumer_kind: string;
  owner: string;
  contact_channel?: string | null;
  migration_status: ConsumerStatus | string;
  read_count_total: number;
  read_count_24h: number;
  first_seen_at: string;
  last_seen_at: string;
  migrated_at?: string | null;
  metadata_json: unknown;
}

export interface ChannelDetail {
  channel: ReleaseChannel;
  consumers: ChannelConsumer[];
  backports: ChannelBackport[];
}

export interface CreateChannelInput {
  catalog_id: string;
  logical_asset: string;
  channel_name: string;
  channel_tier?: ChannelTier;
  backing_mode?: ChannelBackingMode;
  target_fqn: string;
  source_table?: string;
  iceberg_ref?: string;
  schema_version?: string;
  pinned_bundle_sha256?: string;
  migration_id?: string;
  auto_backport?: boolean;
  sunset_at?: string;
  sunset_policy?: string;
  compat_columns?: string[];
  create_compat_view?: boolean;
}

export interface AddConsumerInput {
  consumer_name: string;
  consumer_kind?: string;
  owner?: string;
  contact_channel?: string;
  migration_status?: ConsumerStatus;
  initial_reads?: number;
}

export interface HeartbeatInput {
  consumer_name: string;
  consumer_kind?: string;
  owner?: string;
  query_engine?: string;
  rows_scanned?: number;
  read_count?: number;
}

// ---------------------------------------------------------------------------
// GitOps (iceage-ops/src/gitops.rs)
// ---------------------------------------------------------------------------

export interface GitOpsSummary {
  catalogs: number;
  storage_routes: number;
  guardrails: number;
  hooks: number;
  workflows: number;
  integrations: number;
  migrations: number;
  release_channels: number;
  webhooks: number;
  role_bindings: number;
  trusted_keys: number;
  manifests: number;
  secret_placeholders: number;
}

export interface GitOpsBundle {
  exported_at: string;
  files: Record<string, string>;
  secret_placeholders: string[];
  summary: GitOpsSummary;
}

export interface GitOpsExportInput {
  repo_id: string;
  branch?: string;
  subpath?: string;
  commit_message?: string;
  push?: boolean;
}

export interface GitOpsExportResult {
  branch: string;
  commit_sha: string;
  files_written: number;
  pushed: boolean;
  secret_placeholders: string[];
  summary: GitOpsSummary;
  files: string[];
}

export interface GitOpsImportInput {
  repo_id?: string;
  git_ref?: string;
  subpath?: string;
  files?: Record<string, string>;
  env_overrides?: Record<string, string>;
  dry_run?: boolean;
}

export interface GitOpsDiffItem {
  resource_type: string;
  resource_id: string;
  action: 'create' | 'update' | 'unchanged' | string;
  detail: string;
}

export interface GitOpsPlan {
  actions: GitOpsDiffItem[];
  summary: { create: number; update: number; unchanged: number };
  warnings: string[];
  missing_secrets: string[];
}

export interface GitOpsImportResult {
  applied: boolean;
  dry_run: boolean;
  plan: GitOpsPlan;
}

// ---------------------------------------------------------------------------
// Demo seeder (iceage-server/src/demo.rs)
// ---------------------------------------------------------------------------

export interface SeedMultibranchResponse {
  ok: boolean;
  catalog_id: string;
  target_table: string;
  compat_view: string;
  sail_used: boolean;
  signing_key_id: string;
  v1_snapshot_id: string;
  branches: string[];
  channels: string[];
  prs: Array<{ id: string; number: number; status: string; branch: string; [k: string]: unknown }>;
  gitops_repo: { id?: string; name?: string; [k: string]: unknown } | null;
}

// ---------------------------------------------------------------------------
// Watched upstream tables (iceage-ops/src/watch.rs)
// ---------------------------------------------------------------------------

export interface WatchFinding {
  rule: string;
  what: string;
  column?: string;
}

export interface WatchFindings {
  facts: WatchFinding[];
  signals: WatchFinding[];
  blind: WatchFinding[];
  info: WatchFinding[];
  notes: string[];
}

export interface WatchContract {
  used_columns?: string[];
  key?: string | null;
  ranges?: Record<string, { min?: number | null; max?: number | null }>;
  allowed_values?: Record<string, string[]>;
  warmup_appends?: number;
  /** Hold every replace, even one whose totals, nulls and bounds match. */
  hold_replace?: boolean;
}

export interface WatchedTable {
  id: string;
  catalog_id: string;
  table_fqn: string;
  contract_json: WatchContract;
  status: 'watching' | 'held' | 'paused' | string;
  pinned_snapshot_id: string | null;
  last_seen_snapshot_id: string | null;
  table_uuid: string | null;
  created_by: string;
  created_at: string;
  updated_at: string;
  last_checked_at: string | null;
  last_error: string | null;
}

export interface WatchVerdict {
  id: string;
  watch_id: string;
  snapshot_id: string;
  parent_snapshot_id: string | null;
  operation: string | null;
  committed_at_ms: number;
  decision: 'ADVANCE' | 'HOLD' | string;
  findings_json: WatchFindings;
  manifest_bytes: number;
  judge_ms: number;
  created_at: string;
  accepted_by: string | null;
  accepted_at: string | null;
}

/** What a query sees at a snapshot (playground only: computed from file statistics). */
export interface WatchReads {
  snapshot_id: string;
  rows: number | null;
  max_amount: number | null;
}

/** A view IceAge keeps at the watch's pin: SELECT * FROM source_ref VERSION AS OF pin. */
export interface WatchView {
  id: string;
  watch_id: string;
  catalog_id: string;
  view_fqn: string;
  source_ref: string;
  published_snapshot_id: string | null;
  published_at: string | null;
  last_error: string | null;
  created_by: string;
  created_at: string;
  /** Playground only. */
  versions?: { version: number; pin: string; at: string }[];
  reads?: WatchReads;
  table_now?: WatchReads | null;
}

export interface WatchDetail {
  watched_table: WatchedTable;
  verdicts: WatchVerdict[];
  views?: WatchView[];
}

export interface WatchCheckReport {
  watch_id: string;
  table_fqn: string;
  status: string;
  pinned_snapshot_id: string | null;
  current_snapshot_id: string | null;
  judged: Array<{ snapshot_id: string | null; operation: string | null; decision: string; findings: WatchFindings }>;
  remaining: number;
}

export interface WatchAcceptReport {
  watch_id: string;
  pinned_snapshot_id: string | null;
  accepted_verdicts: number;
  absorbed_snapshots: number;
  status: string;
}

/** The table card: what an agent reads to explain a watched table. */
export type WatchCard = Record<string, unknown> & {
  table: string;
  status: string;
  pinned_snapshot_id: string | null;
  open_holds: number;
  rules: Record<string, string>;
  cannot_see: string[];
};

// ---- Experimental agents (locked until an admin sets a model provider and key) ----

export type AgentProvider = 'anthropic' | 'openai' | 'openai_compatible' | 'ollama';

export interface AgentSkill {
  id: string;
  version: string;
  title: string;
  job: string;
  optimized_for: string;
  evidence: string[];
  sends: string;
  never: string[];
  licence?: string | null;
  publisher?: string | null;
  source: string;
}

export interface AgentConfigView {
  enabled: boolean;
  provider: AgentProvider;
  base_url: string;
  model: string;
  key_source: string;
  max_output_tokens: number;
  daily_token_limit: number;
  request_timeout_secs: number;
  ollama_think: boolean;
  skills: Record<string, string>;
  updated_by?: string | null;
  updated_at?: string | null;
}

export interface AgentsState {
  experimental: boolean;
  forbidden: boolean;
  unlocked: boolean;
  config: AgentConfigView | null;
  providers: AgentProvider[];
  jobs: string[];
  skills: AgentSkill[];
  tokens_today: number;
}

export interface AgentConfigInput {
  enabled: boolean;
  provider: AgentProvider;
  base_url?: string;
  model: string;
  api_key?: string;
  api_key_env?: string;
  max_output_tokens?: number;
  daily_token_limit?: number;
  request_timeout_secs?: number;
  ollama_think?: boolean;
  skills?: Record<string, string>;
}

export interface AgentRun {
  id: string;
  job: string;
  skill: string;
  subject_kind: string;
  subject_id: string;
  provider: string;
  model: string;
  status: string;
  input_tokens: number;
  output_tokens: number;
  duration_ms: number;
  error?: string | null;
  created_by: string;
  created_at: string;
}

export interface HoldExplanation {
  headline: string;
  what_changed: string[];
  why_it_matters: string;
  blind_spots: string[];
  ask_the_producer: string[];
  next_steps: string[];
}

export interface ExplainResult {
  cached: boolean;
  verdict: { decision: string; decided_by: string; held_snapshots: string[]; pinned_snapshot_id?: string | null };
  explanation: HoldExplanation;
  run: AgentRun;
}

export type AgentImpact = 'none' | 'unclear' | 'changes_values' | 'breaks';

export interface CoordinatedDependent {
  fqn: string;
  impact: AgentImpact;
  model_impact?: AgentImpact | null;
  floor: AgentImpact;
  reason: string;
  notice?: string;
  fix_sql?: string | null;
  confidence?: string;
  fix_refused?: string | null;
}

export interface CoordinationReport {
  pr_number?: number;
  summary_for_upstream?: string;
  dependents: CoordinatedDependent[];
  notices: Array<{ fqn: string; notice_id: string; impact: AgentImpact }>;
  fix_prs: Array<{ fqn: string; pr_id: string; pr_number: number; status: string }>;
  fix_errors?: Array<{ fqn: string; error: string }>;
  model_error?: string;
  run?: AgentRun;
}
