import React, { useCallback, useEffect, useState } from 'react';
import ReactDOM from 'react-dom/client';
import { TourHost } from '../tour/TourHost';
import { TOUR_OPEN_PICKER_EVENT, TOUR_START_EVENT } from '../tour/types';
import { loadDemo } from './config';
import type { DemoTourCtx } from './tours';
import type { DemoConfig } from './transport';
import { IDENTITY_EVENT, NOTICE_EVENT, currentIdentity, setIdentity } from './transport';
import './demo.css';

const TOUR_HASH = /^#\/tour\/([a-z0-9-]+)/;

function refreshApp(): void {
  window.dispatchEvent(new CustomEvent('iceage:mutated', { detail: { path: 'demo', method: 'POST' } }));
}

/** The banner on phones, where the full sentence would take a third of the screen. */
const BANNER_SHORT = 'Recorded demo: a replay of a real IceAge run. Nothing here talks to a server.';

/** `?tour=<id>[&mode=try]` or `#/tour/<id>` deep-links to a tour. */
function tourFromUrl(config: DemoConfig): { id: string; mode?: 'show' | 'try' } | null {
  const q = new URLSearchParams(window.location.search);
  const m = TOUR_HASH.exec(window.location.hash);
  const id = q.get('tour') ?? m?.[1] ?? null;
  if (!id || !(config.tours ?? []).some((t) => t.id === id)) return null;
  const mode = q.get('mode');
  return { id, mode: mode === 'try' ? 'try' : mode === 'show' ? 'show' : undefined };
}

function createDemoTourCtx(config: DemoConfig): DemoTourCtx {
  return {
    go(hash) {
      window.location.hash = hash;
    },
    actAs(id) {
      if (currentIdentity().id !== id) {
        setIdentity(id);
        refreshApp();
      }
    },
    identityLabel: (id) => config.identities.find((i) => i.id === id)?.label ?? id,
    subscribe(cb) {
      const events = ['iceage:mutated', IDENTITY_EVENT];
      events.forEach((n) => window.addEventListener(n, cb));
      return () => events.forEach((n) => window.removeEventListener(n, cb));
    },
    reached: (stateId) => config.reached?.(stateId) ?? false,
    goTo: (stateId) => config.goTo?.(stateId),
    async runEvent(id) {
      await config.runEvent?.(id);
    },
    shown(selector) {
      const el = document.querySelector(selector);
      return Boolean(el && el.getBoundingClientRect().width > 0);
    },
  };
}

const DemoChrome: React.FC<{ config: DemoConfig }> = ({ config }) => {
  const tours = config.tours ?? [];
  const [identity, setIdentityState] = useState(currentIdentity().id);
  const [notices, setNotices] = useState<{ id: number; text: string }[]>([]);
  const [position, setPosition] = useState(config.position?.() ?? '');
  const [ctx] = useState(() => createDemoTourCtx(config));
  const [initialTour] = useState(() => tourFromUrl(config));

  const switchIdentity = useCallback((id: string) => {
    setIdentity(id);
    setIdentityState(id);
    refreshApp();
  }, []);

  // Deep links after load: #/tour/<id>.
  useEffect(() => {
    const onHash = () => {
      const m = TOUR_HASH.exec(window.location.hash);
      if (m) window.dispatchEvent(new CustomEvent(TOUR_START_EVENT, { detail: { id: m[1] } }));
    };
    window.addEventListener('hashchange', onHash);
    return () => window.removeEventListener('hashchange', onHash);
  }, []);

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
    switchIdentity(config.identities[0].id);
    setPosition(config.position?.() ?? '');
    window.location.hash = '#/mission';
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
              data-tour="acting-as"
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
            <button
              type="button"
              className="demo-btn demo-btn-primary"
              onClick={() => window.dispatchEvent(new CustomEvent(TOUR_OPEN_PICKER_EVENT))}
              data-testid="demo-tours"
              data-tour="demo-tours"
            >
              Guided tours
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

      {tours.length > 0 && (
        <TourHost
          tours={tours}
          ctx={ctx}
          storageKey="iceage.demo"
          welcome={{
            title: 'A recorded IceAge run',
            text:
              'Every screen here replays responses captured from a real IceAge server. Take a guided tour (it can do each step for you, or let you do it), or explore on your own.',
          }}
          initialTour={initialTour}
          pickerNote={`Each tour starts from a point in the recording. Recorded position: ${position}`}
        />
      )}
    </>
  );
};

/** Mounts the demo bar and the guided tours above the app. Only called in demo builds. */
export async function mountDemo(): Promise<void> {
  const config = await loadDemo();
  const host = document.createElement('div');
  host.id = 'iceage-demo';
  document.body.insertBefore(host, document.body.firstChild);
  ReactDOM.createRoot(host).render(<DemoChrome config={config} />);
}
