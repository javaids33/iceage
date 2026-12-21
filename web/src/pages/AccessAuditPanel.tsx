import React, { useCallback, useEffect, useState } from 'react';
import { CheckCircle2, Copy, KeyRound, Plus, RefreshCw, ScrollText, ShieldCheck, Trash2, UserCog, XCircle } from 'lucide-react';
import { api, describeApiError, getSessionIdentity, setSessionIdentity } from '../api/client';
import type {
  ApiToken,
  AuditChainVerification,
  AuditEvent,
  AuthConfig,
  AuthMe,
  CreatedApiToken,
  RoleBinding,
  RoleName,
} from '../api/types';
import { useConfirm } from '../components/ConfirmDialog';
import { EmptyState, ErrorState, LoadingState } from '../components/StateViews';
import { formatRelative, formatTimestamp, shortSha } from '../utils/format';
import { auditResource } from '../utils/audit';
import { useRefreshKey } from '../components/RefreshContext';

interface AccessAuditPanelProps {
  onIdentityChanged: () => Promise<void>;
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

const ROLES: RoleName[] = ['viewer', 'engineer', 'approver', 'admin'];

const ROLE_HELP: Record<RoleName, string> = {
  viewer: 'read everything, plan GitOps imports',
  engineer: 'check in code, open PRs, run workflows, manage channels & consumers',
  approver: 'approve & merge PRs (not their own), promote/retire channels, fast-forward/drop branches',
  admin: 'tokens, role bindings, GitOps import, scheduler pause/resume, force-retire',
};

function useAsync<T>(fn: () => Promise<T>, deps: React.DependencyList) {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState(false);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const run = useCallback(fn, deps);
  const reload = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setData(await run());
    } catch (err) {
      setError(err);
    } finally {
      setLoading(false);
    }
  }, [run]);
  useEffect(() => {
    void reload();
  }, [reload]);
  return { data, error, loading, reload };
}

export const AccessAuditPanel: React.FC<AccessAuditPanelProps> = ({ onIdentityChanged, notify }) => {
  const [nonce, setNonce] = useState(0);
  // App bumps refreshKey on tab switch, window focus and after mutations.
  const refreshKey = useRefreshKey();
  const me = useAsync<AuthMe>(() => api.authMe(), [nonce]);
  const cfg = useAsync<AuthConfig>(() => api.authConfig(), [nonce]);
  const bindings = useAsync<RoleBinding[]>(() => api.listRoleBindings(), [nonce, refreshKey]);
  const tokens = useAsync<ApiToken[]>(() => api.listTokens(), [nonce, refreshKey]);
  const verify = useAsync<AuditChainVerification>(() => api.verifyAuditChain(), [nonce, refreshKey]);

  const [auditFilter, setAuditFilter] = useState({ actor: '', action: '', resource_type: '', limit: 100 });
  const [appliedFilter, setAppliedFilter] = useState(auditFilter);
  const audit = useAsync<AuditEvent[]>(() => api.listAuditEvents(appliedFilter), [appliedFilter, nonce, refreshKey]);
  const [expandedEvent, setExpandedEvent] = useState<string | null>(null);

  const initial = getSessionIdentity();
  const [idToken, setIdToken] = useState(initial.token);
  const [idActor, setIdActor] = useState(initial.actor);
  const [idRole, setIdRole] = useState(initial.role);

  const [rbSubject, setRbSubject] = useState('');
  const [rbRole, setRbRole] = useState<RoleName>('engineer');
  const [rbProvider, setRbProvider] = useState('local');

  const [tkName, setTkName] = useState('');
  const [tkSubject, setTkSubject] = useState('');
  const [tkRole, setTkRole] = useState<RoleName>('engineer');
  const [tkDays, setTkDays] = useState('90');
  const [newToken, setNewToken] = useState<CreatedApiToken | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmEl, confirm] = useConfirm();

  const refreshAll = () => setNonce((n) => n + 1);

  async function applyIdentity(next: { token: string; actor: string; role: string }) {
    setSessionIdentity(next);
    setIdToken(next.token);
    setIdActor(next.actor);
    setIdRole(next.role);
    refreshAll();
    await onIdentityChanged();
    notify('info', 'Session identity updated', next.token ? 'Using API token' : next.actor || next.role ? 'Using dev headers' : 'Anonymous / local dev');
  }

  async function run(fn: () => Promise<unknown>, ok: string) {
    setBusy(true);
    try {
      await fn();
      notify('ok', ok);
      refreshAll();
    } catch (err) {
      notify('error', `${ok} failed`, describeApiError(err));
    } finally {
      setBusy(false);
    }
  }

  const enforced = cfg.data?.auth_mode === 'enforced';
  const dbBackend =
    cfg.data && typeof cfg.data.db_backend === 'object' && cfg.data.db_backend
      ? `${cfg.data.db_backend.backend}${cfg.data.db_backend.ha_ready ? ' (HA-ready)' : ''}`
      : String(cfg.data?.db_backend ?? '—');

  return (
    <div className="stack-md" data-testid="access-audit-panel">
      {confirmEl}
      <div className="grid-2">
        {/* Who am I */}
        <div className="panel">
          <div className="panel-header">
            <div className="flex-row">
              <UserCog size={15} />
              <span>Current session</span>
            </div>
            <button type="button" className="btn btn-sm" onClick={refreshAll}>
              <RefreshCw size={12} className={me.loading ? 'spin' : ''} />
            </button>
          </div>
          <div className="panel-body stack-sm">
            {me.loading && !me.data ? (
              <LoadingState />
            ) : me.error ? (
              <ErrorState error={me.error} context="Identity" />
            ) : me.data ? (
              <>
                <dl className="kv-grid">
                  <dt>subject</dt>
                  <dd className="mono" data-testid="auth-subject">
                    {me.data.subject}
                  </dd>
                  <dt>role</dt>
                  <dd>
                    <span className="pill pill-purple">{me.data.role}</span>{' '}
                    <span className="text-muted text-sm">{ROLE_HELP[me.data.role as RoleName] ?? ''}</span>
                  </dd>
                  <dt>auth method</dt>
                  <dd className="mono">{me.data.auth_method}</dd>
                  <dt>auth mode</dt>
                  <dd>
                    <span className={`pill ${enforced ? 'pill-green' : 'pill-yellow'}`}>{cfg.data?.auth_mode ?? '…'}</span>
                  </dd>
                  <dt>can</dt>
                  <dd className="flex-row" style={{ gap: 4, flexWrap: 'wrap' }}>
                    {Object.entries(me.data.permissions).map(([k, v]) => (
                      <span key={k} className={`pill ${v ? 'pill-green' : 'pill-muted'}`}>
                        {v ? '✓' : '✗'} {k}
                      </span>
                    ))}
                  </dd>
                  <dt>SSO</dt>
                  <dd className="text-sm">
                    OIDC {cfg.data?.oidc_configured ? `✓ ${cfg.data.oidc_issuer ?? ''}` : '✗'} · GitHub{' '}
                    {cfg.data?.github_sso_configured ? '✓' : '✗'} · bootstrap token{' '}
                    {cfg.data?.bootstrap_admin_token_configured ? '✓' : '✗'}
                  </dd>
                  <dt>state DB</dt>
                  <dd className="mono text-sm">{dbBackend}</dd>
                </dl>
                {!enforced && (
                  <div className="banner banner-warn">
                    <span>
                      Dev mode: requests without a token run as <code className="inline-code">local-dev</code> (Admin) and the
                      dev headers under “Act as” can assert any role. Set <code className="inline-code">ICEAGE_AUTH_MODE=enforced</code> in
                      production.
                    </span>
                  </div>
                )}
              </>
            ) : null}
          </div>
        </div>

        {/* Switch identity */}
        <div className="panel">
          <div className="panel-header">
            <div className="flex-row">
              <KeyRound size={15} />
              <span>Act as</span>
            </div>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              stored in this browser only
            </span>
          </div>
          <form
            className="panel-body form-grid"
            onSubmit={(e) => {
              e.preventDefault();
              void applyIdentity({ token: idToken, actor: idActor, role: idRole });
            }}
          >
            <div>
              <label className="form-label">API token (Authorization: Bearer)</label>
              <input
                className="input mono"
                type="password"
                autoComplete="off"
                placeholder="iceage_pat_…"
                value={idToken}
                onChange={(e) => setIdToken(e.target.value)}
              />
            </div>
            <div className="grid-2">
              <div>
                <label className="form-label">Dev actor (X-IceAge-Actor)</label>
                <input
                  className="input mono"
                  placeholder="alice@corp"
                  value={idActor}
                  disabled={enforced}
                  onChange={(e) => setIdActor(e.target.value)}
                />
              </div>
              <div>
                <label className="form-label">Dev role (X-IceAge-Role)</label>
                <select className="select" value={idRole} disabled={enforced} onChange={(e) => setIdRole(e.target.value)}>
                  <option value="">(from role binding)</option>
                  {ROLES.map((r) => (
                    <option key={r} value={r}>
                      {r}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="text-muted text-sm">
              Tip: act as the PR author and try to approve — the server rejects self-approval. Then switch to a different
              approver.
            </div>
            <div className="flex-row">
              <button type="submit" className="btn btn-primary btn-sm">
                Apply
              </button>
              <button
                type="button"
                className="btn btn-sm"
                onClick={() => void applyIdentity({ token: '', actor: '', role: '' })}
              >
                Clear
              </button>
            </div>
          </form>
        </div>
      </div>

      {/* Role bindings */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <ShieldCheck size={15} />
            <span>Role bindings ({bindings.data?.length ?? 0})</span>
          </div>
          <form
            className="flex-row"
            onSubmit={(e) => {
              e.preventDefault();
              if (!rbSubject.trim()) return;
              void run(
                () => api.upsertRoleBinding({ subject: rbSubject.trim(), role: rbRole, provider: rbProvider.trim() || undefined }),
                `Bound ${rbSubject.trim()} → ${rbRole}`
              ).then(() => setRbSubject(''));
            }}
          >
            <input
              className="input mono"
              style={{ width: 200 }}
              placeholder="subject (user / group)"
              value={rbSubject}
              onChange={(e) => setRbSubject(e.target.value)}
            />
            <select className="select" style={{ width: 120 }} value={rbRole} onChange={(e) => setRbRole(e.target.value as RoleName)}>
              {ROLES.map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
            <select className="select" style={{ width: 110 }} value={rbProvider} onChange={(e) => setRbProvider(e.target.value)}>
              <option value="local">local</option>
              <option value="oidc">oidc</option>
              <option value="github">github</option>
            </select>
            <button type="submit" className="btn btn-sm btn-primary" disabled={busy || !rbSubject.trim()}>
              <Plus size={12} /> Bind
            </button>
          </form>
        </div>
        {bindings.loading && !bindings.data ? (
          <LoadingState />
        ) : bindings.error ? (
          <ErrorState error={bindings.error} onRetry={() => void bindings.reload()} />
        ) : !bindings.data || bindings.data.length === 0 ? (
          <EmptyState title="No role bindings." detail="Unbound subjects fall back to the role carried by their token." />
        ) : (
          <div className="data-table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Subject</th>
                  <th>Role</th>
                  <th>Provider</th>
                  <th>Created</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {bindings.data.map((b) => (
                  <tr key={b.id}>
                    <td className="mono">{b.subject}</td>
                    <td>
                      <span className="pill pill-purple">{b.role}</span>
                    </td>
                    <td className="text-sm">{b.provider}</td>
                    <td className="text-sm">{formatRelative(b.created_at)}</td>
                    <td>
                      <button
                        type="button"
                        className="btn btn-sm"
                        disabled={busy}
                        aria-label={`Delete binding for ${b.subject}`}
                        onClick={async () => {
                          if (
                            await confirm({
                              title: 'Delete role binding',
                              message: `Remove ${b.subject} → ${b.role}?`,
                              confirmLabel: 'Delete',
                              danger: true,
                            })
                          )
                            void run(() => api.deleteRoleBinding(b.id), `Removed binding for ${b.subject}`);
                        }}
                      >
                        <Trash2 size={12} />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* API tokens */}
      <div className="panel">
        <div className="panel-header">
          <div className="flex-row">
            <KeyRound size={15} />
            <span>API tokens</span>
            <span className="text-muted text-sm" style={{ fontWeight: 400 }}>
              Admin
            </span>
          </div>
          <form
            className="flex-row"
            onSubmit={(e) => {
              e.preventDefault();
              if (!tkName.trim()) return;
              setBusy(true);
              api
                .createToken({
                  name: tkName.trim(),
                  subject: tkSubject.trim() || undefined,
                  role: tkRole,
                  expires_in_days: Number(tkDays) > 0 ? Number(tkDays) : undefined,
                })
                .then((t) => {
                  setNewToken(t);
                  setTkName('');
                  setTkSubject('');
                  notify('ok', 'Token created', `${t.name} (${t.role})`);
                  refreshAll();
                })
                .catch((err) => notify('error', 'Create token failed', describeApiError(err)))
                .finally(() => setBusy(false));
            }}
          >
            <input className="input" style={{ width: 150 }} placeholder="name (ci-bot)" value={tkName} onChange={(e) => setTkName(e.target.value)} />
            <input
              className="input mono"
              style={{ width: 160 }}
              placeholder="subject (defaults to name)"
              value={tkSubject}
              onChange={(e) => setTkSubject(e.target.value)}
            />
            <select className="select" style={{ width: 110 }} value={tkRole} onChange={(e) => setTkRole(e.target.value as RoleName)}>
              {ROLES.map((r) => (
                <option key={r} value={r}>
                  {r}
                </option>
              ))}
            </select>
            <input
              className="input"
              style={{ width: 80 }}
              type="number"
              min={0}
              title="Expires in days (0 = never)"
              value={tkDays}
              onChange={(e) => setTkDays(e.target.value)}
            />
            <button type="submit" className="btn btn-sm btn-primary" disabled={busy || !tkName.trim()}>
              <Plus size={12} /> Create
            </button>
          </form>
        </div>
        {newToken && (
          <div className="panel-body">
            <div className="token-reveal stack-sm" data-testid="new-token-reveal">
              <div style={{ fontWeight: 600 }}>Copy this token now — it is not shown again.</div>
              <div className="flex-row">
                <code className="inline-code" style={{ overflowWrap: 'anywhere', flex: 1, padding: '4px 6px' }}>
                  {newToken.token}
                </code>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => {
                    void navigator.clipboard?.writeText(newToken.token).then(
                      () => notify('ok', 'Token copied'),
                      () => notify('warn', 'Copy failed', 'Select and copy manually.')
                    );
                  }}
                >
                  <Copy size={12} /> Copy
                </button>
                <button
                  type="button"
                  className="btn btn-sm"
                  onClick={() => void applyIdentity({ token: newToken.token, actor: '', role: '' })}
                >
                  Use for this session
                </button>
                <button type="button" className="btn btn-sm" onClick={() => setNewToken(null)}>
                  Done
                </button>
              </div>
              <div className="text-sm text-muted">
                {newToken.subject} · {newToken.role} · expires {newToken.expires_at ? formatTimestamp(newToken.expires_at) : 'never'}
              </div>
            </div>
          </div>
        )}
        {tokens.loading && !tokens.data ? (
          <LoadingState />
        ) : tokens.error ? (
          <ErrorState error={tokens.error} onRetry={() => void tokens.reload()} context="Tokens" />
        ) : !tokens.data || tokens.data.length === 0 ? (
          <EmptyState title="No API tokens." detail="Create one for CI, dbt or a BI service account." />
        ) : (
          <div className="data-table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Name</th>
                  <th>Subject</th>
                  <th>Role</th>
                  <th>Created</th>
                  <th>Expires</th>
                  <th>Status</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {tokens.data.map((t) => {
                  const expired = t.expires_at ? new Date(t.expires_at).getTime() < Date.now() : false;
                  return (
                    <tr key={t.id}>
                      <td>{t.name}</td>
                      <td className="mono text-sm">{t.subject}</td>
                      <td>
                        <span className="pill pill-purple">{t.role}</span>
                      </td>
                      <td className="text-sm" title={t.created_at}>
                        {formatRelative(t.created_at)} by {t.created_by}
                      </td>
                      <td className="text-sm">{t.expires_at ? formatRelative(t.expires_at) : 'never'}</td>
                      <td>
                        {t.revoked_at ? (
                          <span className="pill pill-red">revoked</span>
                        ) : expired ? (
                          <span className="pill pill-yellow">expired</span>
                        ) : (
                          <span className="pill pill-green">active</span>
                        )}
                      </td>
                      <td>
                        {!t.revoked_at && (
                          <button
                            type="button"
                            className="btn btn-sm"
                            disabled={busy}
                            onClick={async () => {
                              if (
                                await confirm({
                                  title: 'Revoke token',
                                  message: `Revoke ${t.name} (${t.subject})? Clients using it get 401 immediately.`,
                                  confirmLabel: 'Revoke',
                                  danger: true,
                                })
                              )
                                void run(() => api.revokeToken(t.id), `Revoked ${t.name}`);
                            }}
                          >
                            Revoke
                          </button>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Audit log */}
      <div className="panel" data-testid="audit-log-panel" data-tour="audit-log">
        <div className="panel-header">
          <div className="flex-row">
            <ScrollText size={15} />
            <span>Audit log</span>
            {verify.loading && !verify.data ? (
              <span className="pill pill-muted">verifying…</span>
            ) : verify.error ? (
              <span className="pill pill-yellow" title={describeApiError(verify.error)}>
                verify failed
              </span>
            ) : verify.data ? (
              verify.data.valid ? (
                <span className="pill pill-green" data-testid="audit-chain-badge" title={`head ${verify.data.head_hash ?? ''}`}>
                  <CheckCircle2 size={11} /> hash chain intact · {verify.data.checked_events}/{verify.data.total_events}
                </span>
              ) : (
                <span className="pill pill-red" data-testid="audit-chain-badge" title={verify.data.error ?? ''}>
                  <XCircle size={11} /> chain broken at {shortSha(verify.data.broken_event_id, 10)}
                </span>
              )
            ) : null}
          </div>
          <form
            className="flex-row"
            onSubmit={(e) => {
              e.preventDefault();
              setAppliedFilter({ ...auditFilter });
            }}
          >
            <input
              className="input mono"
              style={{ width: 120 }}
              placeholder="actor"
              value={auditFilter.actor}
              onChange={(e) => setAuditFilter({ ...auditFilter, actor: e.target.value })}
            />
            <input
              className="input mono"
              style={{ width: 140 }}
              placeholder="action (pr.merge)"
              value={auditFilter.action}
              onChange={(e) => setAuditFilter({ ...auditFilter, action: e.target.value })}
            />
            <input
              className="input mono"
              style={{ width: 140 }}
              placeholder="resource type"
              value={auditFilter.resource_type}
              onChange={(e) => setAuditFilter({ ...auditFilter, resource_type: e.target.value })}
            />
            <select
              className="select"
              style={{ width: 80 }}
              value={auditFilter.limit}
              onChange={(e) => setAuditFilter({ ...auditFilter, limit: Number(e.target.value) })}
            >
              {[50, 100, 250, 500].map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
            <button type="submit" className="btn btn-sm">
              Filter
            </button>
            <button type="button" className="btn btn-sm" onClick={() => void verify.reload()} title="Re-verify SHA-256 hash chain">
              Verify
            </button>
          </form>
        </div>
        {verify.data && !verify.data.valid && verify.data.error && (
          <div className="banner banner-error" style={{ margin: 12 }}>
            <span>{verify.data.error}</span>
          </div>
        )}
        {audit.loading && !audit.data ? (
          <LoadingState label="Loading audit events…" />
        ) : audit.error ? (
          <ErrorState error={audit.error} onRetry={() => void audit.reload()} context="Audit log" />
        ) : !audit.data || audit.data.length === 0 ? (
          <EmptyState title="No audit events match." />
        ) : (
          <div className="data-table-wrap" style={{ maxHeight: 520, overflowY: 'auto' }}>
            <table className="data-table">
              <thead>
                <tr>
                  <th>Time</th>
                  <th>Actor</th>
                  <th>Action</th>
                  <th>Resource</th>
                  <th>Outcome</th>
                  <th>Hash (prev → this)</th>
                </tr>
              </thead>
              <tbody>
                {audit.data.map((ev) => {
                  const broken = verify.data?.broken_event_id === ev.id;
                  return (
                    <React.Fragment key={ev.id}>
                      <tr
                        onClick={() => setExpandedEvent((cur) => (cur === ev.id ? null : ev.id))}
                        style={{ cursor: 'pointer', background: broken ? 'var(--accent-red-bg)' : undefined }}
                      >
                        <td className="text-sm" title={ev.ts}>
                          {formatTimestamp(ev.ts)}
                        </td>
                        <td>
                          <div className="mono text-sm">{ev.actor}</div>
                          <div className="text-muted text-sm">
                            {ev.actor_role} · {ev.auth_method}
                          </div>
                        </td>
                        <td className="mono text-sm">{ev.action}</td>
                        <td className="text-sm" title={ev.resource_id ?? undefined}>
                          {auditResource(ev).primary}
                          {auditResource(ev).secondary && (
                            <div className="mono text-muted">{auditResource(ev).secondary}</div>
                          )}
                        </td>
                        <td>
                          <span className={`pill ${ev.outcome === 'SUCCESS' ? 'pill-green' : 'pill-red'}`}>
                            {ev.outcome} {ev.status_code}
                          </span>
                        </td>
                        <td className="hash-mono">
                          {shortSha(ev.prev_hash, 8)} → {shortSha(ev.event_hash, 8)}
                        </td>
                      </tr>
                      {expandedEvent === ev.id && (
                        <tr>
                          <td colSpan={6}>
                            <pre className="code-block" style={{ margin: 0 }}>
                              {JSON.stringify(
                                { id: ev.id, catalog_id: ev.catalog_id, details: ev.details_json, prev_hash: ev.prev_hash, event_hash: ev.event_hash },
                                null,
                                2
                              )}
                            </pre>
                          </td>
                        </tr>
                      )}
                    </React.Fragment>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
};
