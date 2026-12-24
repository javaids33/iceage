import React, { useCallback, useEffect, useState } from 'react';
import { Bot, PlugZap, RefreshCw, Save } from 'lucide-react';
import { api, describeApiError } from '../api/client';
import type { AgentConfigInput, AgentProvider, AgentRun, AgentsState } from '../api/types';
import { EmptyState, ErrorState, LoadingState } from '../components/StateViews';
import { formatRelative } from '../utils/format';

interface AgentsPanelProps {
  notify: (tone: 'ok' | 'error' | 'info' | 'warn', title: string, detail?: string) => void;
}

const MODEL_HINT: Record<AgentProvider, string> = {
  anthropic: 'claude-opus-5-5',
  openai: 'the model id your OpenAI account uses',
  openai_compatible: 'the served model id',
  ollama: 'qwen3.5:9b',
};

const BASE_HINT: Record<AgentProvider, string> = {
  anthropic: 'https://api.anthropic.com (default)',
  openai: 'https://api.openai.com/v1 (default)',
  openai_compatible: 'a vLLM, LM Studio or gateway URL ending in /v1',
  ollama: 'http://127.0.0.1:11434 (default)',
};

const JOB_LABEL: Record<string, string> = {
  explain_hold: 'Explain a hold',
  coordinate_downstream: 'Coordinate downstream before merge',
  test: 'Connection test',
};

type KeyMode = 'stored' | 'env' | 'none';

export function AgentsPanel({ notify }: AgentsPanelProps) {
  const [state, setState] = useState<AgentsState | null>(null);
  const [runs, setRuns] = useState<AgentRun[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const [form, setForm] = useState<AgentConfigInput>({
    enabled: false,
    provider: 'anthropic',
    model: '',
  });
  const [keyMode, setKeyMode] = useState<KeyMode>('stored');
  const [keyInput, setKeyInput] = useState('');

  const load = useCallback(async () => {
    try {
      const [s, r] = await Promise.all([api.getAgents(), api.listAgentRuns(30)]);
      setState(s);
      setRuns(r.runs);
      setError(null);
      if (s.config) {
        const c = s.config;
        setForm({
          enabled: c.enabled,
          provider: c.provider,
          base_url: c.base_url,
          model: c.model,
          max_output_tokens: c.max_output_tokens,
          daily_token_limit: c.daily_token_limit,
          request_timeout_secs: c.request_timeout_secs,
          ollama_think: c.ollama_think,
          skills: c.skills,
        });
        setKeyMode(c.key_source.startsWith('env:') ? 'env' : c.key_source === 'none' ? 'none' : 'stored');
        if (c.key_source.startsWith('env:')) setForm((f) => ({ ...f, api_key_env: c.key_source.slice(4) }));
      }
    } catch (err) {
      setError(err);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    try {
      const body: AgentConfigInput = { ...form };
      if (keyMode === 'env') {
        body.api_key = '';
      } else {
        delete body.api_key_env;
        if (keyMode === 'none') body.api_key = '';
        else if (keyInput.trim()) body.api_key = keyInput.trim();
      }
      await api.saveAgentConfig(body);
      setKeyInput('');
      notify('ok', form.enabled ? 'Agents unlocked' : 'Agent settings saved');
      await load();
    } catch (err) {
      notify('error', 'Saving agent settings failed', describeApiError(err));
    } finally {
      setBusy(false);
    }
  }

  async function test() {
    setBusy(true);
    try {
      const r = await api.testAgents();
      notify(
        r.followed_format ? 'ok' : 'warn',
        r.followed_format ? 'The provider answered' : 'The provider answered, but not in the format asked',
        `${r.model}: ${r.input_tokens} in, ${r.output_tokens} out, ${(r.duration_ms / 1000).toFixed(1)} s`,
      );
      await load();
    } catch (err) {
      notify('error', 'Connection test failed', describeApiError(err));
    } finally {
      setBusy(false);
    }
  }

  if (error) return <ErrorState error={error} onRetry={() => void load()} />;
  if (!state) return <LoadingState label="Loading agents" />;

  const limit = state.config?.daily_token_limit ?? 0;
  const status = state.forbidden ? (
    <span className="pill pill-red">turned off on this server (ICEAGE_AGENTS=off)</span>
  ) : state.unlocked ? (
    <span className="pill pill-green">unlocked</span>
  ) : (
    <span className="pill pill-muted">locked</span>
  );

  return (
    <div className="stack-md" data-testid="agents-panel">
      <div className="panel">
        <div className="panel-header flex-between">
          <span className="flex-row">
            <Bot size={16} /> Agents <span className="pill pill-yellow">experimental</span> {status}
          </span>
          <span className="text-muted text-sm">
            {state.tokens_today.toLocaleString()} tokens today
            {limit > 0 ? ` of ${limit.toLocaleString()}` : ''}
          </span>
        </div>
        <div className="panel-body stack-sm text-sm">
          <p>
            IceAge&apos;s rules judge every change from Iceberg metadata. Agents do two jobs on top of that, the two the
            experiments found worth paying for: they <strong>explain a hold</strong> the rules made, and they{' '}
            <strong>coordinate downstream tables</strong> before an upstream PR merges, with canaries IceAge runs, notices
            and fix PRs a person approves. A model never approves, merges or releases a hold.
          </p>
          <p className="text-muted">
            Bring your own provider and key: Anthropic, OpenAI, or any OpenAI-compatible endpoint. A local endpoint such as
            Ollama keeps table metadata, SQL and sample rows on your network. Each skill pack below says what it sends.
          </p>
        </div>
        <form className="panel-body form-grid" onSubmit={(e) => void save(e)} data-testid="agents-config-form">
          <label className="flex-row" style={{ cursor: 'pointer' }}>
            <input
              type="checkbox"
              checked={form.enabled}
              onChange={(e) => setForm({ ...form, enabled: e.target.checked })}
              data-testid="agents-enabled"
            />
            <span>
              <strong>Unlock agents</strong> with the provider below
            </span>
          </label>
          <div className="grid-2">
            <label>
              <span className="form-label">Provider</span>
              <select
                className="select"
                value={form.provider}
                onChange={(e) => setForm({ ...form, provider: e.target.value as AgentProvider })}
                data-testid="agents-provider"
              >
                <option value="anthropic">Anthropic (Claude)</option>
                <option value="openai">OpenAI</option>
                <option value="ollama">Ollama (local; sizes the context to each prompt)</option>
                <option value="openai_compatible">OpenAI-compatible (local or hosted)</option>
              </select>
            </label>
            <label>
              <span className="form-label">Model</span>
              <input
                className="input mono"
                value={form.model}
                placeholder={MODEL_HINT[form.provider]}
                onChange={(e) => setForm({ ...form, model: e.target.value })}
                data-testid="agents-model"
              />
            </label>
            <label>
              <span className="form-label">Base URL</span>
              <input
                className="input mono"
                value={form.base_url ?? ''}
                placeholder={BASE_HINT[form.provider]}
                onChange={(e) => setForm({ ...form, base_url: e.target.value })}
              />
            </label>
            <label>
              <span className="form-label">API key</span>
              <select className="select" value={keyMode} onChange={(e) => setKeyMode(e.target.value as KeyMode)}>
                <option value="stored">Paste a key (stored by IceAge, never shown again)</option>
                <option value="env">Read from an environment variable</option>
                <option value="none">No key (local endpoint)</option>
              </select>
            </label>
            {keyMode === 'stored' && (
              <label>
                <span className="form-label">Key</span>
                <input
                  className="input mono"
                  type="password"
                  autoComplete="off"
                  value={keyInput}
                  placeholder={state.config?.key_source === 'stored' ? 'A key is stored; leave blank to keep it' : 'Paste the key'}
                  onChange={(e) => setKeyInput(e.target.value)}
                  data-testid="agents-key"
                />
              </label>
            )}
            {keyMode === 'env' && (
              <label>
                <span className="form-label">Variable name</span>
                <input
                  className="input mono"
                  value={form.api_key_env ?? ''}
                  placeholder="ANTHROPIC_API_KEY"
                  onChange={(e) => setForm({ ...form, api_key_env: e.target.value })}
                />
              </label>
            )}
            <label>
              <span className="form-label">Daily token limit (0 = none)</span>
              <input
                className="input mono"
                type="number"
                min={0}
                value={form.daily_token_limit ?? 2000000}
                onChange={(e) => setForm({ ...form, daily_token_limit: Number(e.target.value) })}
              />
            </label>
            <label>
              <span className="form-label">Request timeout, seconds (30–3600)</span>
              <input
                className="input mono"
                type="number"
                min={30}
                max={3600}
                value={form.request_timeout_secs ?? 300}
                onChange={(e) => setForm({ ...form, request_timeout_secs: Number(e.target.value) })}
              />
            </label>
            {form.provider === 'ollama' && (
              <label className="flex-row text-sm" style={{ cursor: 'pointer' }}>
                <input
                  type="checkbox"
                  checked={form.ollama_think ?? false}
                  onChange={(e) => setForm({ ...form, ollama_think: e.target.checked })}
                />
                <span>Let the model think first (slower; only for models that support thinking)</span>
              </label>
            )}
          </div>
          {state.jobs.map((job) => {
            const options = state.skills.filter((s) => s.job === job);
            return (
              <label key={job}>
                <span className="form-label">Skill for {JOB_LABEL[job] ?? job}</span>
                <select
                  className="select"
                  value={form.skills?.[job] ?? ''}
                  onChange={(e) => {
                    const skills = { ...(form.skills ?? {}) };
                    if (e.target.value) skills[job] = e.target.value;
                    else delete skills[job];
                    setForm({ ...form, skills });
                  }}
                >
                  <option value="">Default ({options[0]?.id ?? 'none installed'})</option>
                  {options.map((s) => (
                    <option key={s.id} value={s.id}>
                      {s.id}@{s.version} ({s.source})
                    </option>
                  ))}
                </select>
              </label>
            );
          })}
          <div className="flex-row">
            <button type="submit" className="btn btn-primary btn-sm" disabled={busy} data-testid="agents-save">
              <Save size={14} /> Save
            </button>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy || !state.unlocked}
              onClick={() => void test()}
              data-testid="agents-test"
            >
              <PlugZap size={14} /> Test connection
            </button>
            <button type="button" className="btn btn-sm" onClick={() => void load()}>
              <RefreshCw size={14} /> Refresh
            </button>
          </div>
        </form>
      </div>

      <div className="panel" data-testid="agents-skills">
        <div className="panel-header">Skill packs ({state.skills.length})</div>
        <div className="panel-body stack-md">
          <p className="text-muted text-sm">
            A skill pack holds the instructions for one job and the evidence behind them. It can change how the model is
            told to work, never what IceAge lets it do. Install more packs by pointing ICEAGE_SKILLS_DIR at a folder of
            packs.
          </p>
          {state.skills.map((s) => (
            <div key={s.id} className="stack-sm" style={{ borderTop: '1px solid var(--border)', paddingTop: 10 }}>
              <div className="flex-row">
                <strong>{s.title}</strong>
                <span className="pill pill-blue mono">
                  {s.id}@{s.version}
                </span>
                <span className="pill pill-muted">{JOB_LABEL[s.job] ?? s.job}</span>
                <span className="text-muted text-sm">
                  {s.source}
                  {s.licence ? ` · ${s.licence}` : ''}
                  {s.publisher ? ` · ${s.publisher}` : ''}
                </span>
              </div>
              <div className="text-sm">{s.optimized_for}</div>
              {s.evidence.length > 0 && (
                <ul className="text-sm" style={{ margin: 0, paddingLeft: 18 }}>
                  {s.evidence.map((e) => (
                    <li key={e}>{e}</li>
                  ))}
                </ul>
              )}
              {s.sends && (
                <div className="text-muted text-sm">
                  <strong>Sends to the provider:</strong> {s.sends}
                </div>
              )}
              {s.never.length > 0 && (
                <div className="text-muted text-sm">
                  <strong>Never:</strong> {s.never.join('; ')}
                </div>
              )}
            </div>
          ))}
        </div>
      </div>

      <div className="panel" data-testid="agents-runs">
        <div className="panel-header">Recent runs</div>
        {runs.length === 0 ? (
          <EmptyState title="No agent runs yet" />
        ) : (
          <div className="data-table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>When</th>
                  <th>Job</th>
                  <th>Skill</th>
                  <th>Model</th>
                  <th>Status</th>
                  <th>Tokens in / out</th>
                  <th>Time</th>
                  <th>Asked by</th>
                </tr>
              </thead>
              <tbody>
                {runs.map((r) => (
                  <tr key={r.id}>
                    <td className="text-sm">{formatRelative(r.created_at)}</td>
                    <td className="text-sm">{JOB_LABEL[r.job] ?? r.job}</td>
                    <td className="mono text-sm">{r.skill}</td>
                    <td className="mono text-sm">{r.model}</td>
                    <td>
                      <span className={`pill ${r.status === 'ok' ? 'pill-green' : r.status === 'running' ? 'pill-yellow' : 'pill-red'}`} title={r.error ?? ''}>
                        {r.status}
                      </span>
                    </td>
                    <td className="mono text-sm">
                      {r.input_tokens.toLocaleString()} / {r.output_tokens.toLocaleString()}
                    </td>
                    <td className="mono text-sm">{(r.duration_ms / 1000).toFixed(1)} s</td>
                    <td className="text-sm">{r.created_by}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
