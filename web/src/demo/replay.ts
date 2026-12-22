/**
 * Recorded replay transport. Answers every API call from `recording.json`, which
 * `scripts/record-demo.py` captured from a real IceAge server. Nothing is invented here:
 * a request that was not recorded gets a clear "not part of the recorded demo" answer.
 */
import recordingJson from './recording.json';
import type { DemoConfig, DemoIdentity, Transport, TransportResponse } from './transport';
import { notice } from './transport';

interface RecordedResponse {
  status: number;
  body: string;
}

interface RecordedState {
  id: string;
  label: string;
  responses: Record<string, RecordedResponse>;
}

interface RecordedAction {
  id: string;
  label: string;
  kind: 'ui' | 'event';
  from: string;
  to: string;
  method: string;
  path: string;
  actor: string;
  role: string;
  request_body: unknown;
  match: Record<string, unknown>;
  status: number;
  body: string;
}

interface Recording {
  meta: { iceage_version: string; recorded_at: string; revert_reason?: string };
  states: RecordedState[];
  actions: RecordedAction[];
  bodies: Record<string, unknown>;
}

const rec = recordingJson as unknown as Recording;

export const RUN_IT_YOURSELF = 'Run it yourself: docker compose -f docker-compose.quickstart.yml up';
const NOT_RECORDED = `Not part of the recorded demo. ${RUN_IT_YOURSELF}`;
const LS_STATE = 'iceage.demo.state';

/** Matches the API's own convention; unknown paths are reported as not recorded. */
function notRecorded(message = NOT_RECORDED): TransportResponse {
  return { status: 501, body: { code: 'DEMO_NOT_RECORDED', error: message } };
}

/** Reads the UI asked for that the recording lacks, kept for whoever re-records the demo. */
function noteMiss(key: string): void {
  try {
    const seen: string[] = JSON.parse(window.sessionStorage.getItem('iceage.demo.misses') ?? '[]');
    if (!seen.includes(key)) window.sessionStorage.setItem('iceage.demo.misses', JSON.stringify([...seen, key].slice(-50)));
  } catch {
    /* storage unavailable */
  }
}

const IDENTITIES: DemoIdentity[] = [
  { id: 'admin', label: 'admin (local-dev)', actor: '', role: '', note: 'No identity headers: the quickstart default.' },
  { id: 'reviewer', label: 'reviewer (data-steward)', actor: 'data-steward', role: 'approver', note: 'Can approve and merge.' },
  { id: 'author', label: 'author (iceage-release-bot)', actor: 'iceage-release-bot', role: 'approver', note: 'Opened PR #1.' },
  { id: 'legacy', label: 'engineer (legacy-team)', actor: 'legacy-team', role: 'engineer', note: 'Opened PR #3.' },
];

function whoLabel(actor: string): string {
  return IDENTITIES.find((i) => i.actor === actor)?.label ?? (actor || 'admin (local-dev)');
}

/** Python's json.dumps(sort_keys=True) layout for the flat objects used as keys. */
function pyKey(body: unknown): string {
  if (!body || typeof body !== 'object') return JSON.stringify(body ?? null);
  const obj = body as Record<string, unknown>;
  return `{${Object.keys(obj)
    .sort()
    .map((k) => `${JSON.stringify(k)}: ${JSON.stringify(obj[k])}`)
    .join(', ')}}`;
}

function formatDate(iso: string): string {
  const d = new Date(iso);
  const months = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
  return `${d.getUTCDate()} ${months[d.getUTCMonth()]} ${d.getUTCFullYear()}`;
}

export function createReplayDemo(): Omit<DemoConfig, 'tours'> {
  const index = new Map(rec.states.map((s, i) => [s.id, i]));
  let current = rec.states[0].id;
  try {
    const saved = window.sessionStorage.getItem(LS_STATE);
    if (saved && index.has(saved)) current = saved;
  } catch {
    /* storage unavailable */
  }

  const setState = (id: string) => {
    current = id;
    try {
      window.sessionStorage.setItem(LS_STATE, id);
    } catch {
      /* storage unavailable */
    }
  };
  const announce = () => window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'demo', method: 'POST' } }));
  const answer = (r: { status: number; body: string }): TransportResponse => ({
    status: r.status,
    body: rec.bodies[r.body] ?? null,
  });
  const state = () => rec.states[index.get(current) ?? 0];
  const between = (from: string, to: string) => {
    const a = index.get(from) ?? 0;
    const b = index.get(to) ?? 0;
    return rec.actions.filter((x) => (index.get(x.from) ?? 0) >= a && (index.get(x.to) ?? 0) <= b);
  };

  /** Move to `action.to`, replaying any recorded steps in between. */
  const advance = (action: RecordedAction) => {
    if (action.from !== current) {
      const skipped = between(current, action.from).map((x) => x.label);
      if (skipped.length) {
        notice(`Jumped ahead in the recording. Steps replayed first, in the recorded order: ${skipped.join('; ')}.`);
      }
    }
    setState(action.to);
  };

  const fieldsMatch = (a: RecordedAction, body: unknown) => {
    const b = (body ?? {}) as Record<string, unknown>;
    return Object.entries(a.match ?? {}).every(([k, v]) => String(b[k]) === String(v));
  };

  const transport: Transport = async (method, path, body, who) => {
    const responses = state().responses;
    if (method === 'GET') {
      const hit = responses[`GET ${path} @${who.actor}`] ?? responses[`GET ${path}`];
      if (!hit) noteMiss(`GET ${path}`);
      return hit ? answer(hit) : notRecorded();
    }
    // Read-only previews (SQL) were recorded per state, keyed by their exact body.
    const preview = responses[`${method} ${path} ${pyKey(body)}`];
    if (preview) return answer(preview);

    const candidates = rec.actions.filter(
      (a) => a.kind === 'ui' && a.method === method && a.path === path && fieldsMatch(a, body),
    );
    if (!candidates.length) return notRecorded();
    const mine = candidates.filter((a) => a.actor === who.actor);
    if (!mine.length) {
      const recordedAs = [...new Set(candidates.map((a) => whoLabel(a.actor)))].join(' or ');
      return notRecorded(
        `Not part of the recorded demo as ${who.label}. In the recording this was done as ${recordedAs}: switch "Acting as" in the demo bar and try again.`,
      );
    }
    const action = mine.find((a) => a.from === current) ?? mine[0];
    const at = index.get(current) ?? 0;
    if (action.from === current || (index.get(action.from) ?? 0) > at) {
      advance(action);
    } else if (action.status < 400) {
      return notRecorded(`Already done at this point of the recording ("${action.label}"). Use Reset demo to start again.`);
    }
    // Refusals (403/409/422) are replayed wherever they are asked for; they change no data.
    const reason = (body as { reason?: unknown } | undefined)?.reason;
    const recordedReason = (action.request_body as { reason?: unknown } | null)?.reason;
    if (recordedReason && reason !== recordedReason) {
      notice(`The recorded revert used the reason "${String(recordedReason)}"; that is what the audit log shows.`);
    }
    return answer(action);
  };

  return {
    banner: `Recorded demo: every screen and response was captured from a real IceAge v${rec.meta.iceage_version} run on ${formatDate(
      rec.meta.recorded_at,
    )}. Nothing here talks to a server.`,
    identities: IDENTITIES,
    transport,
    reset: () => {
      setState(rec.states[0].id);
      announce();
    },
    goTo: (stateId: string) => {
      if (index.has(stateId) && stateId !== current) {
        setState(stateId);
        announce();
      }
    },
    runEvent: async (eventId: string) => {
      const ev = rec.actions.find((a) => a.id === eventId);
      if (!ev) return;
      const pending = (index.get(ev.from) ?? 0) >= (index.get(current) ?? 0);
      if (pending) advance(ev);
      if (ev.method) {
        const body = rec.bodies[ev.body] as { error?: string; code?: string } | null;
        const who = whoLabel(ev.actor);
        if (ev.status >= 400) {
          notice(`Recorded: ${ev.method} ${ev.path} as ${who} → HTTP ${ev.status} ${body?.code ?? ''}: ${body?.error ?? ''}`);
        } else if (pending) {
          notice(`Recorded: ${ev.method} ${ev.path} as ${who} → HTTP ${ev.status}.`);
        }
      }
      announce();
    },
    position: () => state().label,
    reached: (stateId: string) => (index.get(current) ?? 0) >= (index.get(stateId) ?? Number.MAX_SAFE_INTEGER),
  };
}
