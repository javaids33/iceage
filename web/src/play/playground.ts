/**
 * The playground flavour of the demo layer: a `DemoConfig` whose transport answers every API
 * call with the in-browser model of IceAge's rules (`crates/iceage-playground`, Rust compiled to WebAssembly) instead of
 * a server or a recording.
 */
import type { DemoConfig, Transport } from '../demo/transport';
import { notice } from '../demo/transport';
import { call, currentScenario, currentSubject, resetTo } from './engine';

export const PLAY_BANNER =
  "Playground: the real IceAge interface, running a Rust→WebAssembly model of IceAge's review rules in your browser (in-memory SQL, no Iceberg files). Your changes stay in this tab; nobody else can see or change them.";

/** The banner on phones, where the full sentence would take a third of the screen. */
export const PLAY_BANNER_SHORT = "Playground: a WebAssembly model of IceAge's rules, in this tab only. No Iceberg files.";

/**
 * The `actor` argument is ignored on purpose: the playground keeps "Acting as" per tab
 * (sessionStorage), while the shared demo identity lives in localStorage across tabs.
 */
const transport: Transport = async (method, path, body) => {
  const res = await call(method, path, body, await currentSubject());
  // Server-only features answer 501. Reads of them happen on every page load and stay quiet;
  // when the visitor asks for one, say so plainly.
  if (res.status === 501 && method !== 'GET') {
    const msg = (res.body as { error?: string } | null)?.error;
    if (msg) notice(msg);
  }
  return res;
};

export function createPlaygroundDemo(): DemoConfig {
  return {
    banner: PLAY_BANNER,
    identities: [
      { id: 'alice', label: 'Alice (Engineer)', actor: 'alice', role: 'engineer' },
      { id: 'bob', label: 'Bob (Approver)', actor: 'bob', role: 'approver' },
      { id: 'carol', label: 'Carol (Viewer)', actor: 'carol', role: 'viewer' },
      { id: 'dave', label: 'Dave (Admin)', actor: 'dave', role: 'admin' },
    ],
    transport,
    reset: () => {
      void currentScenario().then((s) => resetTo(s));
    },
  };
}
