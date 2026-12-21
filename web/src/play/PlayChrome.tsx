/**
 * Playground chrome: banner, scenario picker, "Acting as" switcher, Reset, and the challenges
 * panel with live checklists. Mounted above the app in play builds only.
 */
import React, { useCallback, useEffect, useRef, useState } from 'react';
import ReactDOM from 'react-dom/client';
import { loadDemo } from '../demo/config';
import { NOTICE_EVENT } from '../demo/transport';
import {
  PLAY_CHANGED_EVENT,
  SCENARIOS,
  call,
  currentScenario,
  currentSubject,
  identities as loadIdentities,
  peek,
  resetTo,
  setSubject,
  type PlayIdentity,
  type ScenarioId,
} from './engine';
import { PLAY_BANNER, PLAY_BANNER_SHORT } from './playground';
import { HistoryTree } from './HistoryTree';
import { OPEN_HISTORY_EVENT, PLAY_TOURS, createPlayTourCtx } from './tours';
import { TourHost } from '../tour/TourHost';
import { TOUR_OPEN_PICKER_EVENT } from '../tour/types';
import type { TourMode } from '../tour/machine';
import './play.css';

const CHALLENGE_HASH = /^#\/play\/challenge\/([a-z0-9-]+)/;
const SS_PANEL = 'iceage.play.panel';
const SS_HISTORY = 'iceage.play.history';
const HISTORY_HASH = /^#\/play\/history/;
export { OPEN_HISTORY_EVENT };

/** `?tour=<id>[&mode=try]` deep-links to a guided tour. */
function tourFromUrl(): { id: string; mode?: TourMode } | null {
  const q = new URLSearchParams(window.location.search);
  const id = q.get('tour');
  if (!id || !PLAY_TOURS.some((t) => t.id === id)) return null;
  const mode = q.get('mode');
  return { id, mode: mode === 'try' ? 'try' : mode === 'show' ? 'show' : undefined };
}

const WELCOME = {
  title: 'Welcome to the IceAge playground',
  text:
    'This is Acme Corp: six fictional people, 13 tables and six weeks of history, running in your browser. Take a guided tour that shows you around (it can do each step for you, or let you do it), or explore on your own.',
};

/** The history tree is the first thing a visitor sees, until they hide it. */
function historyOpenInitially(): boolean {
  try {
    return window.sessionStorage.getItem(SS_HISTORY) !== 'closed';
  } catch {
    return true;
  }
}

interface ChecklistItem {
  id: string;
  label: string;
  done: boolean;
}

interface Challenge {
  id: string;
  title: string;
  summary: string;
  hint: string;
  done: boolean;
  checklist: ChecklistItem[];
}

interface ChallengesResponse {
  challenges: Challenge[];
  completed?: number;
  total?: number;
  note?: string;
}

interface ShowMeStep {
  actor: string;
  method: string;
  path: string;
  note: string;
  status: number;
  result: { error?: string; code?: string; status?: string | null };
}

const ROLE_LABEL: Record<string, string> = {
  viewer: 'Viewer',
  engineer: 'Engineer',
  approver: 'Approver',
  admin: 'Admin',
};

function refreshApp(): void {
  window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'playground', method: 'POST' } }));
}

/** Below this width the challenges panel is a bottom sheet over the app, so it starts closed. */
const NARROW = '(max-width: 900px)';

function panelOpenInitially(): boolean {
  let saved: string | null = null;
  try {
    saved = window.sessionStorage.getItem(SS_PANEL);
  } catch {
    /* storage unavailable */
  }
  if (saved) return saved !== 'closed';
  return !window.matchMedia(NARROW).matches;
}

const PlayChrome: React.FC = () => {
  const [ready, setReady] = useState(false);
  const [scenario, setScenario] = useState<ScenarioId>('acme');
  const [ids, setIds] = useState<PlayIdentity[]>([]);
  const [subject, setSubjectState] = useState('');
  const [data, setData] = useState<ChallengesResponse>({ challenges: [] });
  const [open, setOpen] = useState(panelOpenInitially);
  const [historyOpen, setHistoryOpen] = useState(historyOpenInitially);
  const [focus, setFocus] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [steps, setSteps] = useState<{ id: string; steps: ShowMeStep[] } | null>(null);
  const [notices, setNotices] = useState<{ id: number; text: string }[]>([]);
  const refreshTimer = useRef<number | null>(null);
  const [tourCtx] = useState(createPlayTourCtx);
  const [initialTour] = useState(tourFromUrl);

  const refresh = useCallback(async () => {
    const [s, list, who, ch] = await Promise.all([
      currentScenario(),
      loadIdentities(),
      currentSubject(),
      peek<ChallengesResponse>('/api/playground/challenges'),
    ]);
    setScenario(s);
    setIds(list);
    setSubjectState(who);
    setData(ch);
    setReady(true);
  }, []);

  // First load, and refresh (debounced) after every engine call.
  useEffect(() => {
    void refresh();
    const onChanged = () => {
      if (refreshTimer.current !== null) window.clearTimeout(refreshTimer.current);
      refreshTimer.current = window.setTimeout(() => void refresh(), 150);
    };
    window.addEventListener(PLAY_CHANGED_EVENT, onChanged);
    return () => window.removeEventListener(PLAY_CHANGED_EVENT, onChanged);
  }, [refresh]);

  // Deep links: #/play/challenge/<id> opens the panel at that challenge.
  useEffect(() => {
    const onHash = () => {
      const m = CHALLENGE_HASH.exec(window.location.hash);
      if (m) {
        setOpen(true);
        setFocus(m[1]);
      }
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

  // The history tree: #/play/history or the app's link opens it and brings it into view.
  useEffect(() => {
    const show = (e?: Event) => {
      setHistoryOpen(true);
      // A guided tour opens the tree quietly and does its own scrolling and focus.
      if ((e as CustomEvent<{ quiet?: boolean }> | undefined)?.detail?.quiet) return;
      window.setTimeout(() => {
        const el = document.getElementById('play-history');
        el?.scrollIntoView({ block: 'start' });
        el?.querySelector<HTMLElement>('[data-testid="play-history-chart"]')?.focus({ preventScroll: true });
      }, 60);
    };
    const onHash = () => {
      if (HISTORY_HASH.test(window.location.hash)) show();
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    window.addEventListener(OPEN_HISTORY_EVENT, show);
    return () => {
      window.removeEventListener('hashchange', onHash);
      window.removeEventListener(OPEN_HISTORY_EVENT, show);
    };
  }, []);

  useEffect(() => {
    try {
      window.sessionStorage.setItem(SS_HISTORY, historyOpen ? 'open' : 'closed');
    } catch {
      /* storage unavailable */
    }
  }, [historyOpen]);

  useEffect(() => {
    if (!focus) return;
    const el = document.getElementById(`play-challenge-${focus}`);
    el?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  }, [focus, data]);

  // Make room for the panel so it never covers the app's buttons.
  const panelShown = open && (data.challenges ?? []).length > 0;
  useEffect(() => {
    document.body.classList.toggle('play-panel-open', panelShown);
  }, [panelShown]);

  useEffect(() => {
    try {
      window.sessionStorage.setItem(SS_PANEL, open ? 'open' : 'closed');
    } catch {
      /* storage unavailable */
    }
  }, [open]);

  useEffect(() => {
    let n = 0;
    const onNotice = (e: Event) => {
      const text = (e as CustomEvent<{ text: string }>).detail?.text;
      if (!text) return;
      n += 1;
      const id = Date.now() + n;
      setNotices((cur) => [...cur.slice(-2), { id, text }]);
      window.setTimeout(() => setNotices((cur) => cur.filter((x) => x.id !== id)), 12000);
    };
    window.addEventListener(NOTICE_EVENT, onNotice);
    return () => window.removeEventListener(NOTICE_EVENT, onNotice);
  }, []);

  const switchIdentity = (s: string) => {
    setSubject(s);
    setSubjectState(s);
    refreshApp();
  };

  const switchScenario = async (s: ScenarioId) => {
    setBusy('scenario');
    try {
      await resetTo(s);
      setSteps(null);
      setFocus(null);
      window.location.hash = '#/mission';
      refreshApp();
      await refresh();
    } finally {
      setBusy(null);
    }
  };

  const showMe = async (id: string) => {
    setBusy(id);
    try {
      const res = await call('POST', `/api/playground/challenges/${id}/show-me`, undefined, 'visitor');
      const body = res.body as { steps?: ShowMeStep[]; error?: string };
      setSteps({ id, steps: body.steps ?? [] });
      setFocus(id);
      refreshApp();
    } finally {
      setBusy(null);
    }
  };

  const who = ids.find((i) => i.subject === subject);
  const challenges = data.challenges ?? [];
  const completed = challenges.filter((c) => c.done).length;

  return (
    <>
      <div className="play-bar" role="region" aria-label="Playground controls">
        <p className="play-banner" data-testid="play-banner">
          <span className="play-banner-full">{PLAY_BANNER}</span>
          <span className="play-banner-short">{PLAY_BANNER_SHORT}</span>
        </p>
        <div className="play-controls">
          <label className="play-field play-field-scenario">
            <span>Scenario</span>
            <select
              value={scenario}
              disabled={!ready || busy !== null}
              onChange={(e) => void switchScenario(e.target.value as ScenarioId)}
              data-testid="play-scenario"
            >
              {SCENARIOS.map((s) => (
                <option key={s.id} value={s.id}>
                  {s.label}
                </option>
              ))}
            </select>
          </label>
          <label className="play-field play-field-who">
            <span>Acting as</span>
            <select
              value={subject}
              disabled={!ready}
              onChange={(e) => switchIdentity(e.target.value)}
              data-testid="play-identity"
              data-tour="acting-as"
              title={who ? `${who.title}. ${who.description}` : undefined}
            >
              {ids.map((i) => (
                <option key={i.subject} value={i.subject}>
                  {i.display_name} · {ROLE_LABEL[i.role] ?? i.role}
                </option>
              ))}
            </select>
          </label>
          {scenario === 'acme' && (
            <button
              type="button"
              className="play-btn play-btn-history"
              onClick={() => setHistoryOpen((o) => !o)}
              aria-expanded={historyOpen}
              aria-controls="play-history"
              data-testid="play-history-toggle"
              title="Six weeks of this catalog's history as a tree"
            >
              History
            </button>
          )}
          <button
            type="button"
            className="play-btn play-btn-tours"
            disabled={!ready}
            onClick={() => window.dispatchEvent(new CustomEvent(TOUR_OPEN_PICKER_EVENT))}
            data-testid="play-tours"
            data-tour="play-tours"
            title="Guided tours: the tour can do each step for you, or let you do it"
          >
            Tours
          </button>
          {challenges.length > 0 && (
            <button
              type="button"
              className="play-btn play-btn-challenges"
              onClick={() => setOpen((o) => !o)}
              aria-expanded={open}
              data-testid="play-challenges-toggle"
            >
              Challenges {completed}/{challenges.length}
            </button>
          )}
          <button
            type="button"
            className="play-btn play-btn-reset"
            disabled={!ready || busy !== null}
            onClick={() => void switchScenario(scenario)}
            data-testid="play-reset"
            title="Reseed this scenario in this tab"
          >
            Reset
          </button>
        </div>
      </div>

      {ready && scenario === 'acme' && historyOpen && (
        <div id="play-history" className="play-history-host">
          <HistoryTree onClose={() => setHistoryOpen(false)} />
        </div>
      )}

      {ready && (
        <TourHost
          tours={PLAY_TOURS}
          ctx={tourCtx}
          storageKey="iceage.play"
          welcome={scenario === 'acme' && !initialTour ? WELCOME : null}
          initialTour={initialTour}
          pickerNote="Tours run on the Acme Corp scenario in this tab. Nothing you do here is seen by anyone else."
        />
      )}

      {notices.length > 0 && (
        <div className="play-notices" role="status">
          {notices.map((n) => (
            <div key={n.id} className="play-notice" data-testid="play-notice">
              {n.text}
            </div>
          ))}
        </div>
      )}

      {open && challenges.length > 0 && (
        <aside className="play-panel" aria-label="Challenges" data-testid="play-panel">
          <div className="play-panel-head">
            <strong>
              Challenges · {completed} of {challenges.length} done
            </strong>
            <button type="button" className="play-x" onClick={() => setOpen(false)} aria-label="Hide challenges">
              –
            </button>
          </div>
          {who && (
            <p className="play-muted play-small">
              Acting as <strong>{who.display_name}</strong> ({who.title}, {ROLE_LABEL[who.role] ?? who.role}).
            </p>
          )}
          <ol className="play-list">
            {challenges.map((c) => (
              <li
                key={c.id}
                id={`play-challenge-${c.id}`}
                className={`play-challenge${c.done ? ' is-done' : ''}${focus === c.id ? ' is-focus' : ''}`}
                data-testid={`play-challenge-${c.id}`}
                data-done={c.done ? 'true' : 'false'}
              >
                <button type="button" className="play-challenge-title" onClick={() => setFocus(focus === c.id ? null : c.id)}>
                  <span className={`play-dot${c.done ? ' is-done' : ''}`} aria-hidden="true">
                    {c.done ? '✓' : ''}
                  </span>
                  {c.title}
                </button>
                {focus === c.id && (
                  <div className="play-challenge-body">
                    <p className="play-small">{c.summary}</p>
                    <ul className="play-checklist">
                      {c.checklist.map((i) => (
                        <li key={i.id} className={i.done ? 'is-done' : ''} data-testid={`play-check-${c.id}-${i.id}`}>
                          <span aria-hidden="true">{i.done ? '✓' : '○'}</span> {i.label}
                        </li>
                      ))}
                    </ul>
                    <p className="play-small play-muted">
                      <span className="play-label">Hint</span> {c.hint}
                    </p>
                    <button
                      type="button"
                      className="play-btn play-btn-primary"
                      disabled={busy !== null}
                      onClick={() => void showMe(c.id)}
                      data-testid={`play-showme-${c.id}`}
                    >
                      {busy === c.id ? 'Running…' : 'Show me'}
                    </button>
                    {steps && steps.id === c.id && (
                      <ol className="play-steps" data-testid="play-steps">
                        {steps.steps.map((s, idx) => (
                          <li key={idx}>
                            <code>
                              {s.actor} · {s.method} {s.path} → {s.status}
                            </code>
                            <span>{s.note}</span>
                            {s.result?.error && <span className="play-refused">{s.result.error}</span>}
                          </li>
                        ))}
                      </ol>
                    )}
                  </div>
                )}
              </li>
            ))}
          </ol>
          <p className="play-muted play-small">
            Checklists update from this tab's own state. "Show me" makes the same API calls the
            screens do, so every rule applies.
          </p>
        </aside>
      )}
    </>
  );
};

/** Mounts the playground chrome above the app. Only called in play builds. */
export async function mountPlay(): Promise<void> {
  await loadDemo();
  const host = document.createElement('div');
  host.id = 'iceage-play';
  document.body.insertBefore(host, document.body.firstChild);
  ReactDOM.createRoot(host).render(<PlayChrome />);
}
