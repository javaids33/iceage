/**
 * Demo-mode API transport.
 *
 * In a demo build (`npm run build:demo`) every call made by `api/client.ts` goes through one
 * function with this shape instead of `fetch`. The recorded replay (`replay.ts`) is one
 * implementation; an in-browser engine (for example a WASM build of `crates/iceage-playground`,
 * whose `handle(method, path, body_json, actor_json)` mirrors the server's routes) can be
 * another. Normal builds never load this module.
 */

/** Who the visitor is acting as. An empty actor means no identity headers: the local-dev admin. */
export interface DemoIdentity {
  /** Stable id used by the switcher, e.g. "admin", "reviewer", "author". */
  id: string;
  /** Short label for the switcher. */
  label: string;
  /** Value the server would read from `X-IceAge-Actor`; "" for none. */
  actor: string;
  /** Value the server would read from `X-IceAge-Role`; "" for none. */
  role: string;
  /** One line on what this identity can do. */
  note?: string;
}

export interface TransportResponse {
  /** HTTP status the server returned (or would return). */
  status: number;
  /** Parsed JSON body; `null` for an empty body. */
  body: unknown;
}

/**
 * One API call: method (upper case), path including any query string (e.g. `/api/prs`),
 * parsed JSON request body (or `undefined`), and the identity the visitor is acting as.
 */
export type Transport = (
  method: string,
  path: string,
  body: unknown,
  actor: DemoIdentity,
) => Promise<TransportResponse>;

/**
 * Everything a demo flavour supplies. The starting theme is not here: it has to apply before this
 * config loads, so it is the build-time constant __ICEAGE_DEMO_THEME__ (light), which every
 * flavour built with `--mode demo` inherits.
 */
export interface DemoConfig {
  /** Banner text shown on every screen. */
  banner: string;
  /** Identities offered by the "Acting as" switcher; the first is the default. */
  identities: DemoIdentity[];
  /** The transport that answers API calls. */
  transport: Transport;
  /** Resets the transport to its starting state (the "Reset demo" control). */
  reset: () => void;
  /** Optional guided tours. */
  tours?: import('./tours').Tour[];
  /** Optional: jump to a named starting point before a tour (replay only). */
  goTo?: (stateId: string) => void;
  /** Optional: trigger an event the UI cannot (e.g. a write made outside IceAge). */
  runEvent?: (eventId: string) => Promise<void>;
  /** Optional: label of the current position, shown next to Reset. */
  position?: () => string;
  /** Optional: whether the replay has reached (or passed) a recorded state (replay only). */
  reached?: (stateId: string) => boolean;
}

let config: DemoConfig | null = null;
const LS_IDENTITY = 'iceage.demo.identity';

export function setDemoConfig(c: DemoConfig): void {
  config = c;
}

export function getDemoConfig(): DemoConfig {
  if (!config) throw new Error('demo config not loaded');
  return config;
}

export function currentIdentity(): DemoIdentity {
  const c = getDemoConfig();
  let id = '';
  try {
    id = window.localStorage.getItem(LS_IDENTITY) ?? '';
  } catch {
    /* storage unavailable */
  }
  return c.identities.find((i) => i.id === id) ?? c.identities[0];
}

export function setIdentity(id: string): void {
  try {
    window.localStorage.setItem(LS_IDENTITY, id);
  } catch {
    /* storage unavailable */
  }
  window.dispatchEvent(new CustomEvent(IDENTITY_EVENT, { detail: { id } }));
}

/** Fired when the visitor switches identity. */
export const IDENTITY_EVENT = 'iceage:demo-identity';
/** Fired with `{ detail: { text } }` when the demo wants to tell the visitor something. */
export const NOTICE_EVENT = 'iceage:demo-notice';

export function notice(text: string): void {
  window.dispatchEvent(new CustomEvent(NOTICE_EVENT, { detail: { text } }));
}

/**
 * Drop-in for `fetch` used by `api/client.ts` in demo builds: parses the request, calls the
 * configured transport as the current identity, and wraps the answer in a `Response`.
 */
export async function demoFetch(path: string, init: RequestInit): Promise<Response> {
  const { loadDemo } = await import('./config');
  const c = await loadDemo();
  const method = (init.method ?? 'GET').toUpperCase();
  let body: unknown;
  if (typeof init.body === 'string' && init.body) {
    try {
      body = JSON.parse(init.body);
    } catch {
      body = init.body;
    }
  }
  const res = await c.transport(method, path, body, currentIdentity());
  const status = res.status >= 200 && res.status <= 599 ? res.status : 500;
  return new Response(res.body === null || res.body === undefined ? '' : JSON.stringify(res.body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  });
}
