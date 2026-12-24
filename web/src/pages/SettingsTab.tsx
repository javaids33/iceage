import React, { useEffect, useState } from 'react';
import {
  Bell,
  Bot,
  Cloud,
  FolderGit2,
  UserCog,
  GitBranch,
  KeyRound,
  Plus,
  RefreshCw,
  RotateCw,
  Save,
  Shield,
  Trash2,
  Webhook,
} from 'lucide-react';
import { api } from '../api/client';
import type {
  AlertItem,
  CatalogConfig,
  GitCommit,
  GitRepo,
  GuardrailPolicy,
  HookExecution,
  HookKind,
  HookPoint,
  LifecycleHook,
  SchemaChangePolicy,
  StorageProvider,
  StorageRoute,
  TrustedKey,
  WebhookConfig,
} from '../api/types';
import { CodeDiffView } from '../components/CodeDiffView';
import type { SettingsSubTabId } from '../components/Header';
import { AccessAuditPanel } from './AccessAuditPanel';
import { GitOpsPanel } from './GitOpsPanel';
import { AgentsPanel } from './AgentsPanel';
import { errorMessage, formatTimestamp, shortSha } from '../utils/format';

export type SettingsSubTab = SettingsSubTabId;

interface SettingsTabProps {
  initialSubTab?: SettingsSubTab;
  catalogId: string;
  guardrails: GuardrailPolicy[];
  hooks: LifecycleHook[];
  hookExecutions: HookExecution[];
  keys: TrustedKey[];
  gitRepos: GitRepo[];
  storageRoutes: StorageRoute[];
  catalogs: CatalogConfig[];
  alerts: AlertItem[];
  webhooks: WebhookConfig[];
  onRefreshAll: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

const DEFAULT_GUARDRAIL: GuardrailPolicy = {
  scope: 'global',
  require_signed_bundle: true,
  require_active_signer: true,
  require_gates_pass: true,
  schema_change_policy: 'require_approval',
  max_row_delta_percent: 25,
  require_git_clean: false,
  max_branch_age_hours: 24,
  require_approvals: 1,
};

export const SettingsTab: React.FC<SettingsTabProps> = ({
  initialSubTab = 'guardrails',
  catalogId,
  guardrails,
  hooks,
  hookExecutions,
  keys,
  gitRepos,
  storageRoutes,
  catalogs,
  alerts,
  webhooks,
  onRefreshAll,
  notify,
}) => {
  const [subTab, setSubTab] = useState<SettingsSubTab>(initialSubTab);

  useEffect(() => {
    setSubTab(initialSubTab);
  }, [initialSubTab]);

  // Guardrails state
  const [policy, setPolicy] = useState<GuardrailPolicy>(DEFAULT_GUARDRAIL);
  const [savingPolicy, setSavingPolicy] = useState(false);

  useEffect(() => {
    const g = guardrails.find((x) => x.scope === 'global') ?? guardrails[0];
    if (g) setPolicy(g);
  }, [guardrails]);

  async function handleSaveGuardrails(e: React.FormEvent) {
    e.preventDefault();
    setSavingPolicy(true);
    try {
      await api.updateGuardrails(policy);
      notify('ok', 'Guardrails Updated', `Scope: ${policy.scope}`);
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Guardrail update failed', errorMessage(err));
    } finally {
      setSavingPolicy(false);
    }
  }

  // Hooks state
  const [hookName, setHookName] = useState('');
  const [hookPoint, setHookPoint] = useState<HookPoint>('post-merge');
  const [hookKind, setHookKind] = useState<HookKind>('sql');
  const [hookCmd, setHookCmd] = useState('');
  const [hookCritical, setHookCritical] = useState(true);
  const [hookScope, setHookScope] = useState('global');

  async function handleAddHook(e: React.FormEvent) {
    e.preventDefault();
    if (!hookName.trim() || !hookCmd.trim()) return;
    try {
      await api.createHook({
        name: hookName.trim(),
        point: hookPoint,
        scope: hookScope.trim() || 'global',
        kind: hookKind,
        command_or_ref: hookCmd.trim(),
        critical: hookCritical,
        enabled: true,
        timeout_sec: 30,
      });
      setHookName('');
      setHookCmd('');
      notify('ok', 'Lifecycle Hook Added');
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Failed to add hook', errorMessage(err));
    }
  }

  // Keys state
  const [keyLabel, setKeyLabel] = useState('');
  const [keyOwner, setKeyOwner] = useState('data-eng');
  const [importHex, setImportHex] = useState('');

  async function handleGenerateKey(e: React.FormEvent) {
    e.preventDefault();
    if (!keyLabel.trim()) return;
    try {
      await api.createOrGenerateKey({
        action: importHex.trim() ? 'import' : 'generate',
        label: keyLabel.trim(),
        owner: keyOwner.trim() || 'data-eng',
        public_key_hex: importHex.trim() || undefined,
      });
      setKeyLabel('');
      setImportHex('');
      notify('ok', importHex.trim() ? 'Public Key Imported' : 'Ed25519 Key Generated');
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Key operation failed', errorMessage(err));
    }
  }

  // Git repos state
  const [repoName, setRepoName] = useState('');
  const [repoSourceType, setRepoSourceType] = useState<'local' | 'remote'>('local');
  const [repoLocation, setRepoLocation] = useState('');
  const [repoSubpath, setRepoSubpath] = useState('transforms');
  const [selectedRepoId, setSelectedRepoId] = useState<string | null>(null);
  const [gitCommits, setGitCommits] = useState<GitCommit[]>([]);
  const [gitDiff, setGitDiff] = useState<string>('');
  const [prTarget, setPrTarget] = useState('story.anomalies');
  const [prRef, setPrRef] = useState('HEAD');

  useEffect(() => {
    if (!selectedRepoId && gitRepos.length > 0) setSelectedRepoId(gitRepos[0].id);
  }, [gitRepos, selectedRepoId]);

  useEffect(() => {
    if (!selectedRepoId) {
      setGitCommits([]);
      return;
    }
    api
      .listGitCommits(selectedRepoId)
      .then((c) => setGitCommits(c))
      .catch(() => setGitCommits([]));
  }, [selectedRepoId]);

  async function handleAddRepo(e: React.FormEvent) {
    e.preventDefault();
    if (!repoName.trim() || !repoLocation.trim()) return;
    try {
      const r = await api.createGitRepo({
        name: repoName.trim(),
        source_type: repoSourceType,
        location: repoLocation.trim(),
        transforms_root: repoSubpath.trim() || undefined,
      });
      setRepoName('');
      setRepoLocation('');
      setSelectedRepoId(r.id);
      notify('ok', 'Git Repository Connected', r.name);
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Connect repo failed', errorMessage(err));
    }
  }

  async function handleLoadGitDiff(base: string, head: string) {
    if (!selectedRepoId) return;
    try {
      const res = await api.getGitDiff(selectedRepoId, base, head);
      setGitDiff(res.diff);
    } catch (err) {
      notify('error', 'Git diff failed', errorMessage(err));
    }
  }

  async function handleOpenPrFromGit() {
    if (!selectedRepoId || !prTarget.trim()) return;
    try {
      const pr = await api.openPrFromGit(selectedRepoId, {
        git_ref: prRef.trim() || 'HEAD',
        subpath: repoSubpath.trim() || undefined,
        catalog_id: catalogId,
        target: prTarget.trim(),
      });
      notify('ok', `Opened PR #${pr.number} from Git`, `${pr.git_ref} -> ${pr.targets.join(', ')}`);
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Open PR from Git failed', errorMessage(err));
    }
  }

  // Storage routes state
  const [routeName, setRouteName] = useState('');
  const [routeProvider, setRouteProvider] = useState<StorageProvider>('aws_s3');
  const [routePrefix, setRoutePrefix] = useState('s3://my-bucket/');
  const [routeEndpoint, setRouteEndpoint] = useState('');
  const [routeRegion, setRouteRegion] = useState('us-east-1');
  const [routeAuthHint, setRouteAuthHint] = useState('');

  async function handleAddStorageRoute(e: React.FormEvent) {
    e.preventDefault();
    if (!routeName.trim() || !routePrefix.trim()) return;
    const scheme = routePrefix.split('://')[0] || 's3';
    try {
      await api.createStorageRoute({
        name: routeName.trim(),
        scheme,
        prefix: routePrefix.trim(),
        provider: routeProvider,
        config: {
          endpoint: routeEndpoint.trim() || undefined,
          region: routeRegion.trim() || undefined,
          auth_mode: routeAuthHint.trim() || undefined,
        },
      });
      setRouteName('');
      notify('ok', 'Storage Route Added', routePrefix.trim());
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Add storage route failed', errorMessage(err));
    }
  }

  // Webhooks state
  const [whName, setWhName] = useState('');
  const [whUrl, setWhUrl] = useState('http://127.0.0.1:9009/webhook');
  const [whSecret, setWhSecret] = useState('');

  async function handleAddWebhook(e: React.FormEvent) {
    e.preventDefault();
    if (!whName.trim() || !whUrl.trim()) return;
    try {
      await api.createWebhook({
        name: whName.trim(),
        url: whUrl.trim(),
        secret: whSecret.trim() || undefined,
        events: ['critical', 'warning', 'hook_failure', 'drift'],
        enabled: true,
      });
      setWhName('');
      notify('ok', 'Webhook Saved');
      await onRefreshAll();
    } catch (err) {
      notify('error', 'Add webhook failed', errorMessage(err));
    }
  }

  const subTabs: Array<{ id: SettingsSubTab; label: string; icon: React.ReactNode }> = [
    { id: 'guardrails', label: 'Guardrails', icon: <Shield size={14} /> },
    { id: 'hooks', label: 'Lifecycle Hooks', icon: <RotateCw size={14} /> },
    { id: 'keys', label: 'Ed25519 Keys', icon: <KeyRound size={14} /> },
    { id: 'git', label: 'Git Repos', icon: <GitBranch size={14} /> },
    { id: 'storage', label: 'Storage & Catalogs', icon: <Cloud size={14} /> },
    { id: 'alerts', label: 'Alerts & Webhooks', icon: <Bell size={14} /> },
    { id: 'access', label: 'Access & Audit', icon: <UserCog size={14} /> },
    { id: 'gitops', label: 'GitOps', icon: <FolderGit2 size={14} /> },
    { id: 'agents', label: 'Agents (experimental)', icon: <Bot size={14} /> },
  ];

  return (
    <div className="stack-md" data-testid="settings-tab">
      <div className="subtab-bar">
        {subTabs.map((t) => (
          <button
            key={t.id}
            type="button"
            data-testid={`settings-subtab-${t.id}`}
            data-tour={`settings-${t.id}`}
            className={`subtab-btn ${subTab === t.id ? 'active' : ''}`}
            onClick={() => setSubTab(t.id)}
          >
            {t.icon} {t.label}
          </button>
        ))}
      </div>

      {subTab === 'access' && <AccessAuditPanel onIdentityChanged={onRefreshAll} notify={notify} />}

      {subTab === 'agents' && <AgentsPanel notify={notify} />}

      {subTab === 'gitops' && <GitOpsPanel gitRepos={gitRepos} onRefreshAll={onRefreshAll} notify={notify} />}

      {/* 1. GUARDRAILS */}
      {subTab === 'guardrails' && (
        <div className="panel" data-testid="guardrails-panel">
          <div className="panel-header">
            <span>Branch-Protection Guardrail Policies (7 Rules)</span>
            <select
              className="select mono"
              style={{ width: 220 }}
              value={policy.scope}
              onChange={(e) => {
                const found = guardrails.find((g) => g.scope === e.target.value);
                setPolicy(found ?? { ...DEFAULT_GUARDRAIL, scope: e.target.value });
              }}
            >
              <option value="global">global</option>
              <option value={`catalog:${catalogId}`}>catalog:{catalogId}</option>
              {guardrails
                .filter((g) => g.scope !== 'global' && g.scope !== `catalog:${catalogId}`)
                .map((g) => (
                  <option key={g.scope} value={g.scope}>
                    {g.scope}
                  </option>
                ))}
            </select>
          </div>
          <form onSubmit={(e) => void handleSaveGuardrails(e)} className="panel-body form-grid">
            <div className="grid-2">
              <label className="flex-row" style={{ cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={policy.require_signed_bundle}
                  onChange={(e) =>
                    setPolicy({ ...policy, require_signed_bundle: e.target.checked })
                  }
                />
                <span>
                  <strong>require_signed_bundle</strong> — Require valid Ed25519 signature
                </span>
              </label>

              <label className="flex-row" style={{ cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={policy.require_active_signer}
                  onChange={(e) =>
                    setPolicy({ ...policy, require_active_signer: e.target.checked })
                  }
                />
                <span>
                  <strong>require_active_signer</strong> — Reject HISTORICAL_VERIFY_ONLY on merge
                </span>
              </label>

              <label className="flex-row" style={{ cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={policy.require_gates_pass}
                  onChange={(e) =>
                    setPolicy({ ...policy, require_gates_pass: e.target.checked })
                  }
                />
                <span>
                  <strong>require_gates_pass</strong> — Require manifest gates & CI workflow pass
                </span>
              </label>

              <label className="flex-row" style={{ cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={policy.require_git_clean}
                  onChange={(e) =>
                    setPolicy({ ...policy, require_git_clean: e.target.checked })
                  }
                />
                <span>
                  <strong>require_git_clean</strong> — Block dirty Git working tree bundles
                </span>
              </label>
            </div>

            <div className="grid-4">
              <div>
                <label className="form-label">schema_change_policy</label>
                <select
                  className="select"
                  value={policy.schema_change_policy}
                  onChange={(e) =>
                    setPolicy({
                      ...policy,
                      schema_change_policy: e.target.value as SchemaChangePolicy,
                    })
                  }
                >
                  <option value="allow">allow</option>
                  <option value="require_approval">require_approval</option>
                  <option value="block_breaking">block_breaking</option>
                </select>
              </div>
              <div>
                <label className="form-label">max_row_delta_percent</label>
                <input
                  type="number"
                  step="0.1"
                  className="input mono"
                  value={policy.max_row_delta_percent ?? ''}
                  onChange={(e) =>
                    setPolicy({
                      ...policy,
                      max_row_delta_percent: e.target.value === '' ? null : Number(e.target.value),
                    })
                  }
                />
              </div>
              <div>
                <label className="form-label">max_branch_age_hours</label>
                <input
                  type="number"
                  className="input mono"
                  value={policy.max_branch_age_hours}
                  onChange={(e) =>
                    setPolicy({ ...policy, max_branch_age_hours: Number(e.target.value) || 24 })
                  }
                />
              </div>
              <div>
                <label className="form-label">require_approvals</label>
                <input
                  type="number"
                  min={0}
                  className="input mono"
                  value={policy.require_approvals}
                  onChange={(e) =>
                    setPolicy({ ...policy, require_approvals: Number(e.target.value) || 0 })
                  }
                />
              </div>
            </div>

            <div>
              <button type="submit" className="btn btn-primary" disabled={savingPolicy}>
                <Save size={13} /> {savingPolicy ? 'Saving...' : 'Save Guardrail Policy'}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* 2. HOOKS */}
      {subTab === 'hooks' && (
        <div className="stack-md" data-testid="hooks-panel">
          <div className="panel">
            <div className="panel-header">Add Git-Style Lifecycle Hook</div>
            <form onSubmit={(e) => void handleAddHook(e)} className="panel-body form-grid">
              <div className="grid-4">
                <div>
                  <label className="form-label">Hook Name</label>
                  <input
                    className="input"
                    placeholder="e.g. post-merge-audit"
                    value={hookName}
                    onChange={(e) => setHookName(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Lifecycle Point</label>
                  <select
                    className="select"
                    value={hookPoint}
                    onChange={(e) => setHookPoint(e.target.value as HookPoint)}
                  >
                    <option value="pre-build">pre-build</option>
                    <option value="pre-merge">pre-merge</option>
                    <option value="post-merge">post-merge (auto-rollback if critical)</option>
                    <option value="pre-rollback">pre-rollback</option>
                    <option value="post-rollback">post-rollback</option>
                  </select>
                </div>
                <div>
                  <label className="form-label">Kind</label>
                  <select
                    className="select"
                    value={hookKind}
                    onChange={(e) => setHookKind(e.target.value as HookKind)}
                  >
                    <option value="sql">sql</option>
                    <option value="exec">exec</option>
                    <option value="plugin">plugin</option>
                    <option value="http">http</option>
                  </select>
                </div>
                <div>
                  <label className="form-label">Scope</label>
                  <input
                    className="input mono"
                    value={hookScope}
                    onChange={(e) => setHookScope(e.target.value)}
                  />
                </div>
              </div>
              <div className="flex-row" style={{ alignItems: 'flex-end' }}>
                <div style={{ flex: 1 }}>
                  <label className="form-label">Command / SQL Assertion / Ref</label>
                  <input
                    className="input mono"
                    placeholder="SELECT COUNT(*) > 0 AS ok FROM {{target}}"
                    value={hookCmd}
                    onChange={(e) => setHookCmd(e.target.value)}
                  />
                </div>
                <label className="flex-row" style={{ cursor: 'pointer', paddingBottom: 6 }}>
                  <input
                    type="checkbox"
                    checked={hookCritical}
                    onChange={(e) => setHookCritical(e.target.checked)}
                  />
                  <span>Critical (triggers auto-rollback on post-merge failure)</span>
                </label>
                <button type="submit" className="btn btn-primary">
                  <Plus size={13} /> Add Hook
                </button>
              </div>
            </form>
          </div>

          <div className="grid-2">
            <div className="panel">
              <div className="panel-header">Registered Hooks ({hooks.length})</div>
              <div className="data-table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>Point</th>
                      <th>Kind</th>
                      <th>Critical</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {hooks.map((h) => (
                      <tr key={h.id}>
                        <td>
                          <strong>{h.name}</strong>
                          <div className="mono text-muted text-sm">{h.command_or_ref}</div>
                        </td>
                        <td>
                          <span className="pill pill-blue mono">{h.point}</span>
                        </td>
                        <td className="mono">{h.kind}</td>
                        <td>
                          {h.critical ? (
                            <span className="pill pill-red">CRITICAL</span>
                          ) : (
                            <span className="pill pill-muted">advisory</span>
                          )}
                        </td>
                        <td>
                          <button
                            type="button"
                            className="btn btn-sm"
                            onClick={() =>
                              void api
                                .deleteHook(h.id)
                                .then(onRefreshAll)
                                .catch((err) => notify('error', 'Delete failed', errorMessage(err)))
                            }
                          >
                            <Trash2 size={12} />
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            <div className="panel">
              <div className="panel-header">Hook Execution History ({hookExecutions.length})</div>
              <div className="data-table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Point</th>
                      <th>Status</th>
                      <th>Auto-Rollback</th>
                      <th>When</th>
                    </tr>
                  </thead>
                  <tbody>
                    {hookExecutions.map((ex) => (
                      <tr key={ex.id}>
                        <td className="mono">
                          {ex.hook_name || shortSha(ex.hook_id, 8)} · {ex.point}
                        </td>
                        <td>
                          <span
                            className={`pill ${
                              ex.status === 'PASSED' || ex.status === 'OK'
                                ? 'pill-green'
                                : 'pill-red'
                            }`}
                          >
                            {ex.status}
                          </span>
                        </td>
                        <td>
                          {ex.auto_rolled_back ? (
                            <span className="pill pill-red">ROLLED BACK + HELD</span>
                          ) : (
                            '—'
                          )}
                        </td>
                        <td className="text-muted text-sm">{formatTimestamp(ex.executed_at)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 3. KEYS */}
      {subTab === 'keys' && (
        <div className="stack-md" data-testid="keys-panel">
          <div className="panel">
            <div className="panel-header">Ed25519 Signing Keyring</div>
            <form onSubmit={(e) => void handleGenerateKey(e)} className="panel-body form-grid">
              <div className="grid-3">
                <div>
                  <label className="form-label">Key Label</label>
                  <input
                    className="input"
                    placeholder="e.g. prod-release-key"
                    value={keyLabel}
                    onChange={(e) => setKeyLabel(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Owner</label>
                  <input
                    className="input"
                    value={keyOwner}
                    onChange={(e) => setKeyOwner(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Public Key Hex (optional: import only)</label>
                  <input
                    className="input mono"
                    placeholder="Leave blank to generate new keypair"
                    value={importHex}
                    onChange={(e) => setImportHex(e.target.value)}
                  />
                </div>
              </div>
              <div>
                <button type="submit" className="btn btn-primary btn-sm">
                  <Plus size={12} /> {importHex.trim() ? 'Import Public Key' : 'Generate Keypair'}
                </button>
              </div>
            </form>
          </div>

          <div className="panel">
            <div className="data-table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Key ID / Label</th>
                    <th>Owner</th>
                    <th>Public Key (Hex)</th>
                    <th>Status</th>
                    <th>Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {keys.map((k) => (
                    <tr key={k.key_id}>
                      <td>
                        <strong>{k.label}</strong>
                        <div className="mono text-muted text-sm">{k.key_id}</div>
                      </td>
                      <td>{k.owner}</td>
                      <td className="mono text-sm">{shortSha(k.public_key_hex, 24)}…</td>
                      <td>
                        <span
                          className={`pill ${
                            k.status === 'ACTIVE'
                              ? 'pill-green'
                              : k.status === 'HISTORICAL_VERIFY_ONLY'
                                ? 'pill-yellow'
                                : 'pill-red'
                          }`}
                        >
                          {k.status}
                        </span>
                      </td>
                      <td>
                        <div className="flex-row">
                          {k.status === 'ACTIVE' && (
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() =>
                                void api
                                  .rotateKey(k.key_id)
                                  .then(() => {
                                    notify('ok', 'Key Rotated');
                                    return onRefreshAll();
                                  })
                                  .catch((e) => notify('error', 'Rotate failed', errorMessage(e)))
                              }
                            >
                              Rotate
                            </button>
                          )}
                          {k.status !== 'REVOKED' && (
                            <button
                              type="button"
                              className="btn btn-danger btn-sm"
                              onClick={() =>
                                void api
                                  .revokeKey(k.key_id)
                                  .then(() => {
                                    notify('warn', 'Key Revoked', k.label);
                                    return onRefreshAll();
                                  })
                                  .catch((e) => notify('error', 'Revoke failed', errorMessage(e)))
                              }
                            >
                              Revoke
                            </button>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {/* 4. GIT REPOS */}
      {subTab === 'git' && (
        <div className="stack-md" data-testid="git-repos-panel">
          <div className="panel">
            <div className="panel-header">Connect User Git Repository</div>
            <form onSubmit={(e) => void handleAddRepo(e)} className="panel-body grid-4">
              <div>
                <label className="form-label">Name</label>
                <input
                  className="input"
                  placeholder="e.g. analytics-transforms"
                  value={repoName}
                  onChange={(e) => setRepoName(e.target.value)}
                />
              </div>
              <div>
                <label className="form-label">Source Type</label>
                <select
                  className="select"
                  value={repoSourceType}
                  onChange={(e) => setRepoSourceType(e.target.value as 'local' | 'remote')}
                >
                  <option value="local">Local Path</option>
                  <option value="remote">Remote URL</option>
                </select>
              </div>
              <div>
                <label className="form-label">Path or URL</label>
                <input
                  className="input mono"
                  placeholder="/path/to/repo or https://github.com/..."
                  value={repoLocation}
                  onChange={(e) => setRepoLocation(e.target.value)}
                />
              </div>
              <div style={{ display: 'flex', alignItems: 'flex-end' }}>
                <button type="submit" className="btn btn-primary">
                  <Plus size={13} /> Connect Repo
                </button>
              </div>
            </form>
          </div>

          <div className="grid-2">
            <div className="panel">
              <div className="panel-header">Connected Git Repos ({gitRepos.length})</div>
              <div className="panel-body stack-sm">
                {gitRepos.map((r) => (
                  <div
                    key={r.id}
                    onClick={() => setSelectedRepoId(r.id)}
                    style={{
                      padding: 10,
                      borderRadius: 6,
                      cursor: 'pointer',
                      border:
                        selectedRepoId === r.id
                          ? '1px solid var(--accent-blue)'
                          : '1px solid var(--border-muted)',
                      background:
                        selectedRepoId === r.id ? 'var(--accent-blue-bg)' : 'var(--bg-subtle)',
                    }}
                  >
                    <div className="flex-between">
                      <strong>{r.name}</strong>
                      <span className="pill pill-muted">{r.source_type}</span>
                    </div>
                    <div className="mono text-muted text-sm">{r.location}</div>
                  </div>
                ))}
                {selectedRepoId && (
                  <div className="panel" style={{ marginTop: 8 }}>
                    <div className="panel-header">Package & Open Data PR from Git Ref</div>
                    <div className="panel-body grid-3">
                      <input
                        className="input mono"
                        placeholder="git ref (HEAD/main/sha)"
                        value={prRef}
                        onChange={(e) => setPrRef(e.target.value)}
                      />
                      <input
                        className="input mono"
                        placeholder="subpath"
                        value={repoSubpath}
                        onChange={(e) => setRepoSubpath(e.target.value)}
                      />
                      <div className="flex-row">
                        <input
                          className="input mono"
                          placeholder="target table"
                          value={prTarget}
                          onChange={(e) => setPrTarget(e.target.value)}
                        />
                        <button
                          type="button"
                          className="btn btn-primary btn-sm"
                          onClick={() => void handleOpenPrFromGit()}
                        >
                          Open PR
                        </button>
                      </div>
                    </div>
                  </div>
                )}
              </div>
            </div>

            <div className="panel">
              <div className="panel-header">Git Commit History & Diff</div>
              <div className="panel-body stack-sm">
                {gitCommits.length === 0 ? (
                  <div className="text-muted text-sm">Select a connected repo to view commits.</div>
                ) : (
                  gitCommits.slice(0, 12).map((c, idx) => (
                    <div
                      key={c.sha}
                      className="flex-between"
                      style={{ borderBottom: '1px solid var(--border-muted)', paddingBottom: 6 }}
                    >
                      <div>
                        <span className="mono" style={{ fontWeight: 600 }}>
                          {shortSha(c.sha, 8)}
                        </span>{' '}
                        <span>{c.message}</span>
                        <div className="text-muted text-sm">{c.author}</div>
                      </div>
                      {idx < gitCommits.length - 1 && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          onClick={() => void handleLoadGitDiff(gitCommits[idx + 1].sha, c.sha)}
                        >
                          Diff
                        </button>
                      )}
                    </div>
                  ))
                )}
                {gitDiff && <CodeDiffView diffText={gitDiff} />}
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 5. STORAGE & CATALOGS */}
      {subTab === 'storage' && (
        <div className="stack-md" data-testid="storage-panel">
          <div className="panel">
            <div className="panel-header">Add Multi-Cloud Object Store Route (AWS / Azure / GCP / MinIO)</div>
            <form onSubmit={(e) => void handleAddStorageRoute(e)} className="panel-body form-grid">
              <div className="grid-3">
                <div>
                  <label className="form-label">Route Name</label>
                  <input
                    className="input"
                    placeholder="e.g. prod-aws-lake"
                    value={routeName}
                    onChange={(e) => setRouteName(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Cloud Provider</label>
                  <select
                    className="select"
                    value={routeProvider}
                    onChange={(e) => setRouteProvider(e.target.value as StorageProvider)}
                  >
                    <option value="aws_s3">AWS S3 (IAM / STS)</option>
                    <option value="azure_blob">Azure Blob (Managed Identity / SP)</option>
                    <option value="gcp_gcs">GCP Cloud Storage (Workload Identity / SA)</option>
                    <option value="minio">MinIO / S3-Compatible</option>
                    <option value="local">Local Filesystem</option>
                  </select>
                </div>
                <div>
                  <label className="form-label">URI Prefix</label>
                  <input
                    className="input mono"
                    placeholder="s3://bucket/ | az://container/ | gs://bucket/"
                    value={routePrefix}
                    onChange={(e) => setRoutePrefix(e.target.value)}
                  />
                </div>
              </div>
              <div className="grid-3">
                <div>
                  <label className="form-label">Endpoint (MinIO/custom)</label>
                  <input
                    className="input mono"
                    value={routeEndpoint}
                    onChange={(e) => setRouteEndpoint(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Region / Account</label>
                  <input
                    className="input mono"
                    value={routeRegion}
                    onChange={(e) => setRouteRegion(e.target.value)}
                  />
                </div>
                <div>
                  <label className="form-label">Identity Mode (STS / MI / Workload ID)</label>
                  <input
                    className="input mono"
                    placeholder="sts_assume_role / managed_identity / workload_identity"
                    value={routeAuthHint}
                    onChange={(e) => setRouteAuthHint(e.target.value)}
                  />
                </div>
              </div>
              <div>
                <button type="submit" className="btn btn-primary btn-sm">
                  <Plus size={12} /> Add Storage Route
                </button>
              </div>
            </form>
          </div>

          <div className="grid-2">
            <div className="panel">
              <div className="panel-header">Storage Routes ({storageRoutes.length})</div>
              <div className="data-table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>Provider</th>
                      <th>Prefix</th>
                    </tr>
                  </thead>
                  <tbody>
                    {storageRoutes.map((sr) => (
                      <tr key={sr.id}>
                        <td>{sr.name}</td>
                        <td>
                          <span className="pill pill-blue mono">{sr.provider}</span>
                        </td>
                        <td className="mono">{sr.prefix}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            <div className="panel">
              <div className="panel-header">Configured Iceberg REST Catalogs ({catalogs.length})</div>
              <div className="data-table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>REST URI</th>
                      <th>Warehouse</th>
                      <th>Sail</th>
                    </tr>
                  </thead>
                  <tbody>
                    {catalogs.map((c) => (
                      <tr key={c.id}>
                        <td style={{ fontWeight: 600 }}>{c.name}</td>
                        <td className="mono text-sm">{c.uri}</td>
                        <td className="mono text-sm">{c.warehouse}</td>
                        <td className="mono text-sm">{c.sail_remote || 'REST-only'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 6. ALERTS & WEBHOOKS */}
      {subTab === 'alerts' && (
        <div className="stack-md" data-testid="alerts-webhooks-panel">
          <div className="panel">
            <div className="panel-header">
              <span>Alert Inbox ({alerts.length})</span>
              <button type="button" className="btn btn-sm" onClick={() => void onRefreshAll()}>
                <RefreshCw size={12} /> Refresh
              </button>
            </div>
            <div className="data-table-wrap">
              {alerts.length === 0 ? (
                <div className="empty-state">No alerts in inbox.</div>
              ) : (
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Severity</th>
                      <th>Category / Asset</th>
                      <th>Message</th>
                      <th>Status</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {alerts.map((a) => (
                      <tr key={a.id}>
                        <td>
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
                        </td>
                        <td className="mono text-sm">
                          <div>{a.category}</div>
                          {a.asset_fqn && <div className="text-muted">{a.asset_fqn}</div>}
                        </td>
                        <td>
                          <strong>{a.title}</strong>
                          <div className="text-muted text-sm">{a.message}</div>
                        </td>
                        <td>
                          <span className="pill pill-muted">{a.status}</span>
                        </td>
                        <td>
                          <div className="flex-row">
                            {a.status === 'OPEN' && (
                              <button
                                type="button"
                                className="btn btn-sm"
                                onClick={() =>
                                  void api
                                    .ackAlert(a.id)
                                    .then(onRefreshAll)
                                    .catch((e) => notify('error', 'Ack failed', errorMessage(e)))
                                }
                              >
                                Ack
                              </button>
                            )}
                            {a.status !== 'RESOLVED' && (
                              <button
                                type="button"
                                className="btn btn-primary btn-sm"
                                onClick={() =>
                                  void api
                                    .resolveAlert(a.id)
                                    .then(onRefreshAll)
                                    .catch((e) => notify('error', 'Resolve failed', errorMessage(e)))
                                }
                              >
                                Resolve
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          </div>

          <div className="panel">
            <div className="panel-header">
              <span>
                <Webhook size={14} style={{ verticalAlign: 'middle' }} /> HTTP Alert Webhooks (
                {webhooks.length})
              </span>
            </div>
            <div className="panel-body stack-md">
              <form onSubmit={(e) => void handleAddWebhook(e)} className="grid-4">
                <input
                  className="input"
                  placeholder="Webhook Name"
                  value={whName}
                  onChange={(e) => setWhName(e.target.value)}
                />
                <input
                  className="input mono"
                  placeholder="https://hooks.slack.com/..."
                  value={whUrl}
                  onChange={(e) => setWhUrl(e.target.value)}
                />
                <input
                  className="input mono"
                  placeholder="HMAC Secret (optional)"
                  value={whSecret}
                  onChange={(e) => setWhSecret(e.target.value)}
                />
                <button type="submit" className="btn btn-primary">
                  <Plus size={13} /> Add Webhook
                </button>
              </form>

              {webhooks.length > 0 && (
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Name</th>
                      <th>URL</th>
                      <th>Last Status</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {webhooks.map((w) => (
                      <tr key={w.id}>
                        <td style={{ fontWeight: 600 }}>{w.name}</td>
                        <td className="mono text-sm">{w.url}</td>
                        <td className="mono text-sm">
                          {w.last_status ?? '—'} {w.last_error ? `(${w.last_error})` : ''}
                        </td>
                        <td>
                          <div className="flex-row">
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() =>
                                void api
                                  .testWebhook(w.id)
                                  .then((res) => {
                                    notify(
                                      res.ok ? 'ok' : 'error',
                                      res.ok ? 'Webhook Test Delivered' : 'Webhook Test Failed',
                                      res.error || `HTTP ${res.http_status}`
                                    );
                                    return onRefreshAll();
                                  })
                                  .catch((e) => notify('error', 'Webhook test failed', errorMessage(e)))
                              }
                            >
                              Test Delivery
                            </button>
                            <button
                              type="button"
                              className="btn btn-sm"
                              onClick={() =>
                                void api
                                  .deleteWebhook(w.id)
                                  .then(onRefreshAll)
                                  .catch((e) => notify('error', 'Delete failed', errorMessage(e)))
                              }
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
        </div>
      )}
    </div>
  );
};
