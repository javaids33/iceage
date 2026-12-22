/**
 * The tour host: spotlight and callout for the running step, a "Resume tour" pill while paused,
 * the tour picker and the first-visit welcome. One engine for /demo and /play; each flavour
 * passes its own tours and context.
 */
import React, { useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { findTarget, reducedMotion, reveal, settle, waitForTarget } from './dom';
import { initialTourState, tourReducer, type TourMode, type TourState } from './machine';
import {
  TOUR_OPEN_PICKER_EVENT,
  TOUR_START_EVENT,
  isActionStep,
  tourLength,
  txt,
  type TourDef,
  type TourStep,
} from './types';
import './tour.css';

/** What every flavour's context provides to the engine. */
export interface TourBaseCtx {
  /** Open a hash route in the app. */
  go(hash: string): void;
  /** Act as this identity. */
  actAs(id: string): Promise<void> | void;
  /** Label for an identity, for "Acting as …". */
  identityLabel(id: string): string;
  /** Call `cb` whenever the app's state may have changed. Returns an unsubscribe function. */
  subscribe(cb: () => void): () => void;
}

interface Props<C extends TourBaseCtx> {
  tours: TourDef<C>[];
  ctx: C;
  /** localStorage / sessionStorage key prefix, e.g. `iceage.play`. */
  storageKey: string;
  /** Shown once on first visit (remembered); null for none. */
  welcome?: { title: string; text: string } | null;
  /** Start this tour on load (a deep link), skipping the welcome. */
  initialTour?: { id: string; mode?: TourMode } | null;
  /** A note under the picker's title. */
  pickerNote?: string;
}

interface Rect {
  top: number;
  left: number;
  width: number;
  height: number;
}

const NARROW = '(max-width: 640px)';
const CALLOUT_W = 360;

function lsGet(k: string): string | null {
  try {
    return window.localStorage.getItem(k);
  } catch {
    return null;
  }
}
function lsSet(k: string, v: string | null): void {
  try {
    if (v === null) window.localStorage.removeItem(k);
    else window.localStorage.setItem(k, v);
  } catch {
    /* storage unavailable */
  }
}
function ssGet(k: string): string | null {
  try {
    return window.sessionStorage.getItem(k);
  } catch {
    return null;
  }
}
function ssSet(k: string, v: string | null): void {
  try {
    if (v === null) window.sessionStorage.removeItem(k);
    else window.sessionStorage.setItem(k, v);
  } catch {
    /* storage unavailable */
  }
}

function sameRect(a: Rect | null, b: Rect | null): boolean {
  if (!a || !b) return a === b;
  return a.top === b.top && a.left === b.left && a.width === b.width && a.height === b.height;
}

function useNarrow(): boolean {
  const [narrow, setNarrow] = useState(() => window.matchMedia(NARROW).matches);
  useEffect(() => {
    const mq = window.matchMedia(NARROW);
    const on = () => setNarrow(mq.matches);
    mq.addEventListener('change', on);
    return () => mq.removeEventListener('change', on);
  }, []);
  return narrow;
}

export function TourHost<C extends TourBaseCtx>({ tours, ctx, storageKey, welcome, initialTour, pickerNote }: Props<C>) {
  const LS_MODE = `${storageKey}.tourMode`;
  const LS_WELCOME = `${storageKey}.welcome`;
  const SS_PROGRESS = `${storageKey}.tourProgress`;

  const [state, dispatch] = useReducer(
    tourReducer,
    undefined,
    (): TourState => initialTourState(lsGet(LS_MODE) === 'try' ? 'try' : 'show'),
  );
  const [pickerOpen, setPickerOpen] = useState(false);
  const [welcomeOpen, setWelcomeOpen] = useState(false);
  const [rect, setRect] = useState<Rect | null>(null);
  const [modalOpen, setModalOpen] = useState(false);
  /** The open dialog's box, so the callout can sit beside it instead of over its fields. */
  const [modalRect, setModalRect] = useState<Rect | null>(null);
  const [announce, setAnnounce] = useState('');
  /** False while a step is still routing, switching identity and scrolling its target into view. */
  const [ready, setReady] = useState(false);
  const narrow = useNarrow();
  const calloutRef = useRef<HTMLDivElement | null>(null);
  const headingRef = useRef<HTMLHeadingElement | null>(null);
  const pillRef = useRef<HTMLButtonElement | null>(null);
  // Dialog headings take focus once when their dialog opens (not on every re-render).
  const finishedHeadRef = useRef<HTMLHeadingElement | null>(null);
  const pickerHeadRef = useRef<HTMLHeadingElement | null>(null);
  const welcomeHeadRef = useRef<HTMLHeadingElement | null>(null);
  const stepToken = useRef(0);
  const prepared = useRef<Promise<void>>(Promise.resolve());
  const ctxRef = useRef(ctx);
  ctxRef.current = ctx;

  const tour = state.tourId ? tours.find((t) => t.id === state.tourId) : undefined;
  const step: TourStep<C> | undefined = tour?.steps[state.index];
  const active = Boolean(tour && step && state.phase !== 'idle');
  const showOverlay = active && !state.paused && state.phase !== 'finished';
  // Once a step is done its target may be gone (a merged PR has no Merge button); point at what changed.
  const targetSel = step ? txt(state.phase === 'done' && step.doneTarget ? step.doneTarget : step.target, ctx) : '';

  // ---- starting ---------------------------------------------------------------------------
  const start = useCallback(
    async (id: string, mode?: TourMode, index = 0) => {
      const t = tours.find((x) => x.id === id);
      if (!t) return;
      setPickerOpen(false);
      setWelcomeOpen(false);
      await t.setup?.(ctxRef.current);
      dispatch({ type: 'START', tourId: id, actions: t.steps.map(isActionStep), mode, index });
    },
    [tours],
  );

  // First visit: welcome, a deep link, or a tour left running before a reload (resumed paused).
  const started = useRef(false);
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    if (initialTour && tours.some((t) => t.id === initialTour.id)) {
      void start(initialTour.id, initialTour.mode);
      return;
    }
    const saved = ssGet(SS_PROGRESS);
    if (saved) {
      try {
        const p = JSON.parse(saved) as { id: string; index: number; mode: TourMode };
        if (tours.some((t) => t.id === p.id)) {
          const t = tours.find((x) => x.id === p.id)!;
          dispatch({ type: 'START', tourId: p.id, actions: t.steps.map(isActionStep), mode: p.mode, index: p.index });
          dispatch({ type: 'PAUSE' });
          return;
        }
      } catch {
        /* ignore */
      }
    }
    if (welcome && !lsGet(LS_WELCOME)) setWelcomeOpen(true);
  }, [initialTour, start, tours, welcome, SS_PROGRESS, LS_WELCOME]);

  // The chrome's "Tours" button and deep links elsewhere talk to the host through window events.
  useEffect(() => {
    const onOpen = () => {
      setWelcomeOpen(false);
      setPickerOpen(true);
    };
    const onStart = (e: Event) => {
      const d = (e as CustomEvent<{ id: string; mode?: TourMode }>).detail;
      if (d?.id) void start(d.id, d.mode);
    };
    window.addEventListener(TOUR_OPEN_PICKER_EVENT, onOpen);
    window.addEventListener(TOUR_START_EVENT, onStart);
    return () => {
      window.removeEventListener(TOUR_OPEN_PICKER_EVENT, onOpen);
      window.removeEventListener(TOUR_START_EVENT, onStart);
    };
  }, [start]);

  useEffect(() => {
    lsSet(LS_MODE, state.mode);
  }, [state.mode, LS_MODE]);

  useEffect(() => {
    if (state.tourId && state.phase !== 'finished' && state.phase !== 'idle') {
      ssSet(SS_PROGRESS, JSON.stringify({ id: state.tourId, index: state.index, mode: state.mode }));
    } else ssSet(SS_PROGRESS, null);
  }, [state.tourId, state.index, state.mode, state.phase, SS_PROGRESS]);

  // ---- entering a step: route, identity, reveal; then see whether it is already done ----------
  useEffect(() => {
    if (!tour || !step) return;
    const token = ++stepToken.current;
    const c = ctxRef.current;
    setReady(false);
    const run = async () => {
      const hash = txt(step.go, c);
      if (hash && window.location.hash !== hash) c.go(hash);
      if (step.actAs) await c.actAs(step.actAs);
      await step.prepare?.(c);
      const sel = txt(step.target, c);
      if (sel) {
        const el = await waitForTarget(sel, 5000);
        if (token !== stepToken.current) return;
        if (el) {
          const sheet = window.matchMedia(NARROW).matches ? calloutRef.current?.getBoundingClientRect().height ?? 260 : 0;
          reveal(el, sheet);
          await settle(el);
        }
      }
    };
    const p = run();
    prepared.current = p.catch(() => undefined);
    void prepared.current.then(() => {
      if (token === stepToken.current) setReady(true);
    });
    void p.then(async () => {
      if (token !== stepToken.current || !step.check) return;
      if (await step.check(c)) {
        if (token === stepToken.current) dispatch({ type: 'DETECTED', already: true });
      }
    });
    // The step changes on index or tour only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.tourId, state.index]);

  // ---- "Show me": perform the action --------------------------------------------------------
  useEffect(() => {
    if (state.phase !== 'running' || !step?.show) {
      if (state.phase === 'running' && step && !step.show) dispatch({ type: 'ACTION_DONE', ok: false });
      return;
    }
    const token = stepToken.current;
    let cancelled = false;
    void (async () => {
      await prepared.current;
      if (cancelled || token !== stepToken.current) return;
      const c = ctxRef.current;
      if (step.check && (await step.check(c))) {
        if (!cancelled && token === stepToken.current) dispatch({ type: 'DETECTED', already: true });
        return;
      }
      let ok = false;
      try {
        ok = await step.show!(c);
      } catch {
        ok = false;
      }
      if (ok && step.check) {
        // Give the app a moment, then confirm from its state rather than trusting the click.
        for (let i = 0; i < 20 && !(await step.check(c)); i++) await new Promise((r) => setTimeout(r, 150));
        ok = await step.check(c);
      }
      if (!cancelled && token === stepToken.current) dispatch({ type: 'ACTION_DONE', ok });
    })();
    return () => {
      cancelled = true;
    };
  }, [state.phase, state.tourId, state.index, step]);

  // ---- "Let me try": wait for the app's state to show the action ------------------------------
  useEffect(() => {
    if (state.phase !== 'waiting' || !step?.check) return;
    const token = stepToken.current;
    let busy = false;
    const poll = async () => {
      if (busy) return;
      busy = true;
      try {
        if (await step.check!(ctxRef.current)) {
          if (token === stepToken.current) dispatch({ type: 'DETECTED' });
        }
      } finally {
        busy = false;
      }
    };
    const unsub = ctxRef.current.subscribe(() => void poll());
    const id = window.setInterval(() => void poll(), 700);
    window.addEventListener('hashchange', poll);
    return () => {
      unsub();
      window.clearInterval(id);
      window.removeEventListener('hashchange', poll);
    };
  }, [state.phase, state.tourId, state.index, step]);

  // ---- follow the target -----------------------------------------------------------------
  useEffect(() => {
    if (!showOverlay || !targetSel) {
      setRect(null);
      return;
    }
    let raf = 0;
    let last: Rect | null = null;
    let el: Element | null = null;
    let lastLookup = 0;
    const tick = (t: number) => {
      if (!el || !el.isConnected || t - lastLookup > 400) {
        el = findTarget(targetSel);
        lastLookup = t;
      }
      let next: Rect | null = null;
      if (el) {
        const r = el.getBoundingClientRect();
        const onScreen = r.bottom > 0 && r.top < window.innerHeight && r.right > 0 && r.left < window.innerWidth;
        if (onScreen) next = { top: Math.round(r.top), left: Math.round(r.left), width: Math.round(r.width), height: Math.round(r.height) };
      }
      if (!sameRect(last, next)) {
        last = next;
        setRect(next);
      }
      const backdrop = document.querySelector('.modal-backdrop');
      const modal = Boolean(backdrop);
      setModalOpen((m) => (m === modal ? m : modal));
      const card = backdrop?.firstElementChild?.getBoundingClientRect();
      const mr: Rect | null = card
        ? { top: Math.round(card.top), left: Math.round(card.left), width: Math.round(card.width), height: Math.round(card.height) }
        : null;
      setModalRect((p) => (sameRect(p, mr) ? p : mr));
      raf = window.requestAnimationFrame(tick);
    };
    raf = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(raf);
  }, [showOverlay, targetSel]);

  // ---- focus and announcements ----------------------------------------------------------
  useEffect(() => {
    if (!showOverlay || !tour || !step) return;
    setAnnounce(`${tour.title}, step ${state.index + 1} of ${state.count}: ${txt(step.title, ctx)}`);
    const id = window.setTimeout(() => headingRef.current?.focus({ preventScroll: true }), 60);
    return () => window.clearTimeout(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showOverlay, state.tourId, state.index]);

  useEffect(() => {
    if (!active || !step) return;
    if (state.phase === 'done' && state.how && state.how !== 'look') setAnnounce(txt(step.done, ctx));
    if (state.phase === 'waiting') setAnnounce(`Your turn: ${txt(step.task, ctx)}`);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state.phase]);

  useEffect(() => {
    if (state.paused) pillRef.current?.focus({ preventScroll: true });
  }, [state.paused]);

  const isFinished = state.phase === 'finished';
  useEffect(() => {
    if (isFinished) finishedHeadRef.current?.focus({ preventScroll: true });
  }, [isFinished]);
  useEffect(() => {
    if (!pickerOpen) return;
    // Give focus back to whatever opened the picker (the Tours button) when it closes.
    const opener = document.activeElement as HTMLElement | null;
    pickerHeadRef.current?.focus({ preventScroll: true });
    return () => {
      const lost = !document.activeElement || document.activeElement === document.body;
      if (lost && opener?.isConnected) opener.focus({ preventScroll: true });
    };
  }, [pickerOpen]);
  useEffect(() => {
    if (welcomeOpen) welcomeHeadRef.current?.focus({ preventScroll: true });
  }, [welcomeOpen]);

  // ---- exploring pauses the tour -------------------------------------------------------
  useEffect(() => {
    if (!showOverlay) return;
    const onDown = (e: PointerEvent) => {
      const t = e.target as Element | null;
      if (!t || !t.closest) return;
      if (t.closest('[data-tour-ui]')) return;
      if (targetSel && t.closest(targetSel)) return;
      for (const a of step?.allow ?? []) if (t.closest(`[data-tour="${a}"]`)) return;
      // Dialogs opened by the step's own target (a confirm dialog) are part of the step.
      if (t.closest('.modal-backdrop') && state.phase !== 'done') return;
      dispatch({ type: 'PAUSE' });
    };
    document.addEventListener('pointerdown', onDown, true);
    return () => document.removeEventListener('pointerdown', onDown, true);
  }, [showOverlay, targetSel, step, state.phase]);

  // ---- keyboard ----------------------------------------------------------------------
  const next = useCallback(() => dispatch({ type: 'NEXT' }), []);
  const back = useCallback(() => dispatch({ type: 'BACK' }), []);
  const exit = useCallback(() => {
    dispatch({ type: 'EXIT' });
    setRect(null);
  }, []);

  useEffect(() => {
    if (!showOverlay) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.altKey || e.ctrlKey || e.metaKey) return;
      const t = e.target as HTMLElement | null;
      if (t?.closest?.('input, textarea, select, [contenteditable="true"], [data-tour-own-keys]')) return;
      if (t?.closest?.('.modal-backdrop')) return;
      if (e.key === 'ArrowRight') next();
      else if (e.key === 'ArrowLeft') back();
      else if (e.key === 'Escape') dispatch({ type: 'PAUSE' });
      else return;
      e.preventDefault();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [showOverlay, next, back]);

  // Dialog keyboard: Esc closes the picker or welcome.
  useEffect(() => {
    if (!pickerOpen && !welcomeOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      setPickerOpen(false);
      if (welcomeOpen) {
        lsSet(LS_WELCOME, 'explore');
        setWelcomeOpen(false);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [pickerOpen, welcomeOpen, LS_WELCOME]);

  // ---- callout placement ------------------------------------------------------------------
  const [calloutPos, setCalloutPos] = useState<{ top: number; left: number } | null>(null);
  useLayoutEffect(() => {
    if (!showOverlay || narrow) {
      setCalloutPos(null);
      return;
    }
    const box = calloutRef.current?.getBoundingClientRect();
    const h = box?.height ?? 240;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const pad = 14;
    if (modalRect) {
      // A dialog from the step is open: keep its fields and buttons clear.
      const right = modalRect.left + modalRect.width + pad;
      const left = modalRect.left - pad - CALLOUT_W;
      const top = Math.min(Math.max(modalRect.top, 70), Math.max(70, vh - h - 12));
      const pos =
        right + CALLOUT_W <= vw - 12
          ? { left: right, top }
          : left >= 12
            ? { left, top }
            : { left: vw - CALLOUT_W - 16, top: vh - h - 16 };
      setCalloutPos((p) => (p && p.top === pos.top && p.left === pos.left ? p : pos));
      return;
    }
    if (!rect) {
      setCalloutPos(null);
      return;
    }
    const clampTop = (t: number) => Math.min(Math.max(t, 70), Math.max(70, vh - h - 12));
    const clampLeft = (l: number) => Math.min(Math.max(l, 12), vw - CALLOUT_W - 12);
    let pos: { top: number; left: number };
    if (rect.left + rect.width + pad + CALLOUT_W <= vw - 12) {
      pos = { left: rect.left + rect.width + pad, top: clampTop(rect.top) };
    } else if (rect.left - pad - CALLOUT_W >= 12) {
      pos = { left: rect.left - pad - CALLOUT_W, top: clampTop(rect.top) };
    } else if (rect.top + rect.height + pad + h <= vh - 12) {
      pos = { left: clampLeft(rect.left), top: rect.top + rect.height + pad };
    } else if (rect.top - pad - h >= 70) {
      pos = { left: clampLeft(rect.left), top: rect.top - pad - h };
    } else {
      // The target fills the screen: sit in the corner over it.
      pos = { left: vw - CALLOUT_W - 16, top: vh - h - 16 };
    }
    setCalloutPos((p) => (p && p.top === pos.top && p.left === pos.left ? p : pos));
  }, [rect, modalRect, showOverlay, narrow, state.phase, state.index]);

  // ---- render ---------------------------------------------------------------------------
  const setMode = (mode: TourMode) => dispatch({ type: 'SET_MODE', mode });

  const modeSwitch = (
    <div className="tour-mode" role="radiogroup" aria-label="How the tour moves">
      {(['show', 'try'] as TourMode[]).map((m) => (
        <button
          key={m}
          type="button"
          role="radio"
          aria-checked={state.mode === m}
          className={state.mode === m ? 'is-on' : ''}
          onClick={() => setMode(m)}
          data-testid={`tour-mode-${m}`}
        >
          {m === 'show' ? 'Show me' : 'Let me try'}
        </button>
      ))}
    </div>
  );

  const pad = 6;
  const spot =
    // A dialog covers the target: the dialog is now what to look at, so no ring is drawn over it.
    showOverlay && rect && !modalOpen ? (
      <div
        className={`tour-spot${reducedMotion() ? ' no-motion' : ''}`}
        aria-hidden="true"
        style={{ top: rect.top - pad, left: rect.left - pad, width: rect.width + pad * 2, height: rect.height + pad * 2 }}
      />
    ) : showOverlay && !rect && !modalOpen ? (
      <div className="tour-dim" aria-hidden="true" />
    ) : null;

  let status: React.ReactNode = null;
  if (step && showOverlay) {
    if (state.phase === 'running') {
      status = (
        <p className="tour-status is-running" data-testid="tour-status">
          <span className="tour-dot" aria-hidden="true" /> Watch: the tour is doing this step for you…
        </p>
      );
    } else if (state.phase === 'waiting') {
      status = !ready ? (
        <p className="tour-status is-running" data-testid="tour-status">
          <span className="tour-dot" aria-hidden="true" /> Getting the screen ready…
        </p>
      ) : (
        <div className="tour-status is-waiting" data-testid="tour-status">
          {state.failed && <p className="tour-note">The tour could not do this one by itself. Over to you:</p>}
          <p>
            <span className="tour-label">Your turn</span> {txt(step.task, ctx)}
          </p>
          {step.actAs && <p className="tour-note">Acting as {ctx.identityLabel(step.actAs)}.</p>}
          <button type="button" className="tour-link" onClick={() => setMode('show')}>
            Show me instead
          </button>
        </div>
      );
    } else if (state.phase === 'done' && step.done) {
      const prefix = state.how === 'tried' ? 'Nice. ' : state.how === 'already' ? `${step.already ? txt(step.already, ctx) : 'Already done in this tab.'} ` : '';
      status = (
        <p className={`tour-status is-done${state.how === 'look' ? ' is-look' : ''}`} data-testid="tour-status">
          {state.how !== 'look' && <span className="tour-check" aria-hidden="true">✓</span>}
          {prefix}
          {txt(step.done, ctx)}
        </p>
      );
    }
  }

  const isLast = state.index >= state.count - 1;
  const callout =
    showOverlay && tour && step ? (
      <div
        ref={calloutRef}
        className={`tour-callout${narrow ? ' is-sheet' : ''}${narrow && modalOpen ? ' is-compact is-top' : ''}${!rect && !modalRect && !narrow ? ' is-center' : ''}`}
        style={calloutPos && !narrow ? { top: calloutPos.top, left: calloutPos.left } : undefined}
        role="dialog"
        aria-modal="false"
        aria-labelledby="tour-step-title"
        data-tour-ui=""
        data-testid="tour-callout"
        data-phase={state.phase}
        data-step={state.index}
        data-ready={ready ? 'true' : 'false'}
      >
        <div className="tour-callout-head">
          <span className="tour-count">
            {tour.title} · {state.index + 1} of {state.count}
          </span>
          {modeSwitch}
        </div>
        <h2 id="tour-step-title" ref={headingRef} tabIndex={-1}>
          {txt(step.title, ctx)}
        </h2>
        <p className="tour-body">{txt(step.body, ctx)}</p>
        {step.event && (
          <button
            type="button"
            className="tour-btn"
            onClick={() => void step.event!.run(ctx)}
            data-testid="tour-event"
          >
            {step.event.label}
          </button>
        )}
        {status}
        <div className="tour-nav">
          <button type="button" className="tour-btn" onClick={back} disabled={state.index === 0} data-testid="tour-back">
            Back
          </button>
          <button type="button" className="tour-btn" onClick={() => dispatch({ type: 'PAUSE' })} data-testid="tour-pause">
            Pause
          </button>
          <button type="button" className="tour-btn" onClick={exit} data-testid="tour-exit">
            Exit
          </button>
          <button
            type="button"
            className={`tour-btn tour-btn-primary${state.phase === 'done' ? '' : ' is-quiet'}`}
            onClick={next}
            data-testid="tour-next"
          >
            {state.phase === 'done' ? (isLast ? 'Finish' : 'Next') : 'Skip'}
          </button>
        </div>
        <p className="tour-keys" aria-hidden="true">
          ← → to move · Esc to pause · click anywhere to explore
        </p>
      </div>
    ) : null;

  const pill =
    active && state.paused && tour ? (
      <div className="tour-pill" data-tour-ui="" data-testid="tour-pill">
        <button type="button" ref={pillRef} onClick={() => dispatch({ type: 'RESUME' })} data-testid="tour-resume">
          Resume tour · {state.index + 1} of {state.count}
        </button>
        <button type="button" className="tour-pill-x" onClick={exit} aria-label="Exit tour">
          ×
        </button>
      </div>
    ) : null;

  const finished =
    tour && state.phase === 'finished' ? (
      <div className="tour-callout is-center tour-finished" role="dialog" aria-labelledby="tour-done-title" data-tour-ui="" data-testid="tour-finished">
        <h2 id="tour-done-title" tabIndex={-1} ref={finishedHeadRef}>
          Tour finished: {tour.title}
        </h2>
        <p className="tour-body">Everything you did stays in this tab. Keep exploring, or take another tour.</p>
        <div className="tour-nav">
          <button type="button" className="tour-btn" onClick={back}>
            Back
          </button>
          <button
            type="button"
            className="tour-btn"
            onClick={() => {
              exit();
              setPickerOpen(true);
            }}
          >
            Another tour
          </button>
          <button type="button" className="tour-btn tour-btn-primary" onClick={exit} data-testid="tour-close">
            Explore on my own
          </button>
        </div>
      </div>
    ) : null;

  const picker = pickerOpen ? (
    <div className="tour-modal-backdrop" data-tour-ui="" onClick={() => setPickerOpen(false)}>
      <div
        className="tour-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="tour-picker-title"
        onClick={(e) => e.stopPropagation()}
        data-testid="tour-picker"
      >
        <div className="tour-modal-head">
          <h2 id="tour-picker-title" tabIndex={-1} ref={pickerHeadRef}>
            Guided tours
          </h2>
          <button type="button" className="tour-x" onClick={() => setPickerOpen(false)} aria-label="Close">
            ×
          </button>
        </div>
        {pickerNote && <p className="tour-note">{pickerNote}</p>}
        <div className="tour-picker-mode">
          <span>How should a tour move?</span>
          {modeSwitch}
        </div>
        <p className="tour-note">
          <strong>Show me</strong> does each step for you, slowly, then explains it. <strong>Let me try</strong> points
          at what to do and waits for you. Switch at any time; click anywhere to explore and the tour pauses.
        </p>
        <ul className="tour-list">
          {tours.map((t) => (
            <li key={t.id}>
              <button type="button" onClick={() => void start(t.id)} data-testid={`tour-start-${t.id}`}>
                <strong>{t.title}</strong>
                <span>{t.summary}</span>
                <span className="tour-len">{tourLength(t)}</span>
              </button>
            </li>
          ))}
        </ul>
      </div>
    </div>
  ) : null;

  const welcomeEl =
    welcomeOpen && welcome ? (
      <div className="tour-modal-backdrop" data-tour-ui="">
        <div className="tour-modal tour-welcome" role="dialog" aria-modal="true" aria-labelledby="tour-welcome-title" data-testid="tour-welcome">
          <h2 id="tour-welcome-title" tabIndex={-1} ref={welcomeHeadRef}>
            {welcome.title}
          </h2>
          <p>{welcome.text}</p>
          <div className="tour-welcome-actions">
            <button
              type="button"
              className="tour-btn tour-btn-primary"
              onClick={() => {
                lsSet(LS_WELCOME, 'tour');
                setWelcomeOpen(false);
                setPickerOpen(true);
              }}
              data-testid="tour-welcome-tour"
            >
              Take the guided tour
            </button>
            <button
              type="button"
              className="tour-btn"
              onClick={() => {
                lsSet(LS_WELCOME, 'explore');
                setWelcomeOpen(false);
              }}
              data-testid="tour-welcome-explore"
            >
              Explore on my own
            </button>
          </div>
          <p className="tour-note">You can open the tours later from the Tours button.</p>
        </div>
      </div>
    ) : null;

  return createPortal(
    <>
      {spot}
      {callout}
      {pill}
      {finished}
      {picker}
      {welcomeEl}
      <div className="tour-sr" aria-live="polite" role="status">
        {announce}
      </div>
    </>,
    document.body,
  );
}
