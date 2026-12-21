import React, { useCallback, useEffect, useState } from 'react';
import ReactDOM from 'react-dom/client';
import { loadDemo } from './config';
import type { Tour } from './tours';
import type { DemoConfig } from './transport';
import { IDENTITY_EVENT, NOTICE_EVENT, currentIdentity, setIdentity } from './transport';
import './demo.css';

const TOUR_HASH = /^#\/tour\/([a-z0-9-]+)/;
const LS_TOUR = 'iceage.demo.tour';

interface ActiveTour {
  id: string;
  step: number;
}

function refreshApp(): void {
  window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'demo', method: 'POST' } }));
}

/** The banner on phones, where the full sentence would take a third of the screen. */
const BANNER_SHORT = 'Recorded demo: a replay of a real IceAge run. Nothing here talks to a server.';

/**
 * Brings the element a step points at into the part of the screen that neither the sticky demo
 * bar nor the tour panel covers. If it is already there, nothing moves, so the page does not jump
 * and the bar does not slide over what sits above the target (the PR filter tabs, for example).
 * `inline: 'nearest'` also scrolls #root sideways on phones, where the app is wider than the
 * screen. The app renders asynchronously, so wait for the element to appear.
 */
function revealTarget(selector: string): void {
  const started = Date.now();
  const tick = () => {
    const el = document.querySelector(selector);
    if (!(el instanceof HTMLElement)) {
      if (Date.now() - started < 5000) window.setTimeout(tick, 150);
      return;
    }
    const bar = document.querySelector('.demo-bar');
    // Leave some context above the target (on the PR page, the filter tabs above Approve).
    const top = (bar instanceof HTMLElement ? bar.getBoundingClientRect().bottom : 0) + Math.min(120, window.innerHeight * 0.12);
    let bottom = 12;
    const card = document.querySelector('.demo-tour, .demo-pill');
    if (card instanceof HTMLElement) {
      const c = card.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      const overlaps = c.left < r.right && c.right > r.left;
      const fullWidth = c.width > window.innerWidth * 0.8;
      if (overlaps || fullWidth) bottom = Math.max(12, window.innerHeight - c.top + 12);
    }
    el.style.scrollMarginTop = `${Math.round(top)}px`;
    el.style.scrollMarginBottom = `${Math.round(bottom)}px`;
    el.style.scrollMarginLeft = '12px';
    el.style.scrollMarginRight = '12px';
    const smooth = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: smooth ? 'smooth' : 'auto' });
  };
  window.setTimeout(tick, 250);
}

function readSavedTour(): ActiveTour | null {
  try {
    const raw = window.sessionStorage.getItem(LS_TOUR);
    return raw ? (JSON.parse(raw) as ActiveTour) : null;
  } catch {
    return null;
  }
}

function saveTour(t: ActiveTour | null): void {
  try {
    if (t) window.sessionStorage.setItem(LS_TOUR, JSON.stringify(t));
    else window.sessionStorage.removeItem(LS_TOUR);
  } catch {
    /* storage unavailable */
  }
}

const DemoChrome: React.FC<{ config: DemoConfig }> = ({ config }) => {
  const tours = config.tours ?? [];
  const [identity, setIdentityState] = useState(currentIdentity().id);
  const [active, setActive] = useState<ActiveTour | null>(readSavedTour);
  const [open, setOpen] = useState(true);
  const [notices, setNotices] = useState<{ id: number; text: string }[]>([]);
  const [position, setPosition] = useState(config.position?.() ?? '');
  const [eventBusy, setEventBusy] = useState(false);

  const tour: Tour | undefined = active ? tours.find((t) => t.id === active.id) : undefined;
  const step = tour && active ? tour.steps[Math.min(active.step, tour.steps.length - 1)] : undefined;

  const switchIdentity = useCallback((id: string) => {
    setIdentity(id);
    setIdentityState(id);
    refreshApp();
  }, []);

  const showStep = useCallback(
    (t: Tour, index: number) => {
      const s = t.steps[index];
      if (s.actAs && s.actAs !== currentIdentity().id) switchIdentity(s.actAs);
      if (s.go && window.location.hash !== s.go) window.location.hash = s.go;
      if (s.target) revealTarget(s.target);
      const next = { id: t.id, step: index };
      setActive(next);
      saveTour(next);
      setOpen(true);
    },
    [switchIdentity],
  );

  const startTour = useCallback(
    (id: string) => {
      const t = tours.find((x) => x.id === id);
      if (!t) return;
      config.goTo?.(t.start);
      setPosition(config.position?.() ?? '');
      showStep(t, 0);
    },
    [config, showStep, tours],
  );

  const exitTour = () => {
    setActive(null);
    saveTour(null);
  };

  // Deep links: #/tour/<id>, on load and later.
  useEffect(() => {
    const onHash = () => {
      const m = TOUR_HASH.exec(window.location.hash);
      if (m) startTour(m[1]);
    };
    onHash();
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, [startTour]);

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
    const onIdentity = () => setIdentityState(currentIdentity().id);
    const onMutated = () => setPosition(config.position?.() ?? '');
    window.addEventListener(NOTICE_EVENT, onNotice);
    window.addEventListener(IDENTITY_EVENT, onIdentity);
    window.addEventListener('iceage:mutated', onMutated);
    return () => {
      window.removeEventListener(NOTICE_EVENT, onNotice);
      window.removeEventListener(IDENTITY_EVENT, onIdentity);
      window.removeEventListener('iceage:mutated', onMutated);
    };
  }, [config]);

  const reset = () => {
    config.reset();
    exitTour();
    switchIdentity(config.identities[0].id);
    setPosition(config.position?.() ?? '');
    window.location.hash = '#/mission';
  };

  const runEvent = async (id: string) => {
    if (!config.runEvent) return;
    setEventBusy(true);
    try {
      await config.runEvent(id);
    } finally {
      setEventBusy(false);
      setPosition(config.position?.() ?? '');
    }
  };

  const who = config.identities.find((i) => i.id === identity) ?? config.identities[0];

  return (
    <>
      <div className="demo-bar" role="region" aria-label="Demo controls">
        <p className="demo-banner" data-testid="demo-banner">
          <span className="demo-banner-full">{config.banner}</span>
          <span className="demo-banner-short">{BANNER_SHORT}</span>
        </p>
        <div className="demo-controls">
          <label className="demo-field">
            <span className="demo-field-label">Acting as</span>
            <select
              value={identity}
              onChange={(e) => switchIdentity(e.target.value)}
              data-testid="demo-identity"
              title={who.note}
            >
              {config.identities.map((i) => (
                <option key={i.id} value={i.id}>
                  {i.label}
                </option>
              ))}
            </select>
          </label>
          {tours.length > 0 && (
            <button type="button" className="demo-btn" onClick={() => setOpen((o) => !o)} aria-expanded={open}>
              Tours
            </button>
          )}
          <button type="button" className="demo-btn" onClick={reset} data-testid="demo-reset" title={position}>
            Reset demo
          </button>
        </div>
      </div>

      {notices.length > 0 && (
        <div className="demo-notices" role="status">
          {notices.map((n) => (
            <div key={n.id} className="demo-notice">
              {n.text}
            </div>
          ))}
        </div>
      )}

      {tours.length > 0 && !open && (
        <button
          type="button"
          className="demo-pill"
          onClick={() => setOpen(true)}
          aria-label="Expand guided tour"
          data-testid="demo-pill"
        >
          {tour && active ? `Tour · step ${active.step + 1} of ${tour.steps.length}` : 'Guided tours'}
        </button>
      )}

      {tours.length > 0 && open && (
        <aside className="demo-tour" aria-label="Guided tour" data-testid="demo-tour">
          {!tour || !step || !active ? (
            <>
              <div className="demo-tour-head">
                <strong>Guided tours</strong>
                <button type="button" className="demo-x" onClick={() => setOpen(false)} aria-label="Collapse tours" title="Collapse">
                  –
                </button>
              </div>
              <p className="demo-muted">Each tour replays part of the recorded run. Pick one:</p>
              <ul className="demo-tour-list">
                {tours.map((t) => (
                  <li key={t.id}>
                    <a href={`#/tour/${t.id}`} data-testid={`demo-tour-${t.id}`}>
                      {t.title}
                    </a>
                    <span>{t.summary}</span>
                  </li>
                ))}
              </ul>
              <p className="demo-muted demo-small">Recorded position: {position}</p>
            </>
          ) : (
            <>
              <div className="demo-tour-head">
                <span className="demo-muted demo-small">
                  {tour.title} · step {active.step + 1} of {tour.steps.length}
                </span>
                <button type="button" className="demo-x" onClick={() => setOpen(false)} aria-label="Collapse tour" title="Collapse">
                  –
                </button>
              </div>
              <h2 className="demo-step-title">{step.title}</h2>
              {step.actAs && (
                <p className="demo-small demo-muted">
                  Acting as {config.identities.find((i) => i.id === step.actAs)?.label ?? step.actAs}
                </p>
              )}
              {step.event && (
                <button
                  type="button"
                  className="demo-btn demo-btn-primary"
                  disabled={eventBusy}
                  onClick={() => void runEvent(step.event!.id)}
                  data-testid="demo-event"
                >
                  {step.event.label}
                </button>
              )}
              <div className="demo-step-block">
                <span className="demo-label">Do</span>
                <p>{step.todo}</p>
              </div>
              <div className="demo-step-block">
                <span className="demo-label">What IceAge did</span>
                <p>{step.why}</p>
              </div>
              <div className="demo-step-nav">
                <button
                  type="button"
                  className="demo-btn"
                  disabled={active.step === 0}
                  onClick={() => showStep(tour, active.step - 1)}
                >
                  Back
                </button>
                {step.go && (
                  <button type="button" className="demo-btn" onClick={() => showStep(tour, active.step)}>
                    Take me there
                  </button>
                )}
                {active.step < tour.steps.length - 1 ? (
                  <button
                    type="button"
                    className="demo-btn demo-btn-primary"
                    onClick={() => showStep(tour, active.step + 1)}
                    data-testid="demo-next"
                  >
                    Next
                  </button>
                ) : (
                  <button type="button" className="demo-btn demo-btn-primary" onClick={exitTour}>
                    Finish
                  </button>
                )}
              </div>
            </>
          )}
        </aside>
      )}
    </>
  );
};

/** Mounts the demo bar and tour panel above the app. Only called in demo builds. */
export async function mountDemo(): Promise<void> {
  const config = await loadDemo();
  const host = document.createElement('div');
  host.id = 'iceage-demo';
  document.body.insertBefore(host, document.body.firstChild);
  ReactDOM.createRoot(host).render(<DemoChrome config={config} />);
}
