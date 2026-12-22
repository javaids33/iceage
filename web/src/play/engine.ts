/**
 * The playground engine: IceAge's rules compiled to WebAssembly (`crates/iceage-playground`).
 *
 * Isolation: one engine per browser tab. Its state lives in this tab's WebAssembly memory and is
 * saved to this tab's sessionStorage only, so a reload keeps your work and no other tab or
 * visitor can see or change it. Nothing here makes a network request except loading the
 * same-origin .wasm file.
 */
import type { IceAgePlayground } from 'iceage-playground-wasm';

export const SCENARIOS = [
  { id: 'acme', label: 'Acme Corp' },
  { id: 'starter', label: 'Starter: one table' },
] as const;
export type ScenarioId = (typeof SCENARIOS)[number]['id'];

const SS_STATE = 'iceage.play.state';
const SS_IDENTITY = 'iceage.play.identity';

/** Fired after every engine call, so the playground chrome can refresh its checklists. */
export const PLAY_CHANGED_EVENT = 'iceage:play-changed';

export interface EngineResponse {
  status: number;
  body: unknown;
}

export interface PlayIdentity {
  subject: string;
  role: string;
  display_name: string;
  title: string;
  description: string;
}

let loading: Promise<IceAgePlayground> | null = null;
let engine: IceAgePlayground | null = null;
let saveTimer: number | null = null;

function ssGet(key: string): string | null {
  try {
    return window.sessionStorage.getItem(key);
  } catch {
    return null;
  }
}

function ssSet(key: string, value: string | null): void {
  try {
    if (value === null) window.sessionStorage.removeItem(key);
    else window.sessionStorage.setItem(key, value);
  } catch {
    /* storage full or unavailable: the tab keeps working, it just won't survive a reload */
  }
}

function isScenario(s: string | null): s is ScenarioId {
  return SCENARIOS.some((x) => x.id === s);
}

/** `?scenario=acme|starter` from the address bar, if present. */
export function urlScenario(): ScenarioId | null {
  const s = new URLSearchParams(window.location.search).get('scenario');
  return isScenario(s) ? s : null;
}

/** Keep `?scenario=` in step with the loaded scenario, so a reload or a copied link matches. */
function syncUrl(scenario: string): void {
  const url = new URL(window.location.href);
  if (url.searchParams.get('scenario') === scenario) return;
  url.searchParams.set('scenario', scenario);
  window.history.replaceState(window.history.state, '', url.toString());
}

function saveNow(): void {
  saveTimer = null;
  if (engine) ssSet(SS_STATE, engine.exportState());
}

function scheduleSave(): void {
  if (saveTimer !== null) window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(saveNow, 300);
}

/** Loads the .wasm once per tab and restores this tab's saved state, if any. */
export function loadEngine(): Promise<IceAgePlayground> {
  if (!loading) {
    loading = (async () => {
      const mod = await import('iceage-playground-wasm');
      await mod.default();
      const wanted = urlScenario();
      let pg: IceAgePlayground | null = null;
      const saved = ssGet(SS_STATE);
      if (saved) {
        try {
          pg = mod.IceAgePlayground.fromState(saved);
        } catch {
          pg = null;
        }
      }
      if (pg && wanted && pg.scenario() !== wanted) pg.reset(wanted);
      if (!pg) pg = new mod.IceAgePlayground(wanted ?? 'acme');
      engine = pg;
      syncUrl(pg.scenario());
      saveNow();
      return pg;
    })();
  }
  return loading;
}

// A reload or tab close must not drop the last change.
window.addEventListener('pagehide', () => {
  if (saveTimer !== null) {
    window.clearTimeout(saveTimer);
    saveNow();
  }
});

/** Writes are saved at once (Acme exports ~1.1 MB in tens of ms); reads that only note progress are batched. */
function changed(method: string): void {
  if (method === 'GET') scheduleSave();
  else {
    if (saveTimer !== null) window.clearTimeout(saveTimer);
    saveNow();
  }
  window.dispatchEvent(new CustomEvent(PLAY_CHANGED_EVENT));
}

/** One API call through the engine, as `subject`. */
export async function call(method: string, path: string, body: unknown, subject: string): Promise<EngineResponse> {
  const pg = await loadEngine();
  const text = body === undefined || body === null ? '' : typeof body === 'string' ? body : JSON.stringify(body);
  const raw = pg.handle(method, path, text, JSON.stringify({ subject }));
  const res = JSON.parse(raw) as EngineResponse;
  changed(method.toUpperCase());
  return res;
}

/** Reads that never change state (the chrome's own polling); no save, no event. */
export async function peek<T>(path: string): Promise<T> {
  const pg = await loadEngine();
  return (JSON.parse(pg.handle('GET', path, '', '{}')) as EngineResponse).body as T;
}

export async function currentScenario(): Promise<ScenarioId> {
  const s = (await loadEngine()).scenario();
  return isScenario(s) ? s : 'acme';
}

/** Reseed this tab with `scenario`. Nobody else is affected. */
export async function resetTo(scenario: ScenarioId): Promise<void> {
  const pg = await loadEngine();
  pg.reset(scenario);
  ssSet(SS_IDENTITY, null);
  syncUrl(scenario);
  saveNow();
  window.dispatchEvent(new CustomEvent(PLAY_CHANGED_EVENT));
}

export async function identities(): Promise<PlayIdentity[]> {
  const r = await peek<{ identities: PlayIdentity[] }>('/api/playground/identities');
  return r.identities ?? [];
}

/** Who this tab is acting as (sessionStorage, so each tab picks its own). */
export async function currentSubject(): Promise<string> {
  const ids = await identities();
  const saved = ssGet(SS_IDENTITY);
  return ids.find((i) => i.subject === saved)?.subject ?? ids[0]?.subject ?? 'visitor';
}

export function setSubject(subject: string): void {
  ssSet(SS_IDENTITY, subject);
}
