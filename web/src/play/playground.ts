/**
 * The playground flavour of the demo layer: a `DemoConfig` whose transport answers every API
 * call with the in-browser engine (`crates/iceage-playground` compiled to WebAssembly) instead of
 * a server or a recording.
 */
import type { DemoConfig, Transport } from '../demo/transport';
import { notice } from '../demo/transport';
import { call, currentScenario, currentSubject, resetTo } from './engine';

export const PLAY_BANNER =
  "Playground: IceAge's real review rules running in your browser via WebAssembly. Your changes stay in this tab; nobody else can see or change them. Storage is simulated in memory (no Iceberg files).";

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
