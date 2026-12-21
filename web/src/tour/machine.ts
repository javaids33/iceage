/**
 * The tour engine's state machine. Pure: no DOM, no timers, so it can be tested on its own
 * (`npm run test:tour`).
 *
 * A tour is a list of steps. A step either has an action (open the PR, press Approve, revert the
 * table) or is something to look at. Two modes move through action steps:
 *
 * - `show` ("Show me"): the tour performs the action itself (`running`), then explains it (`done`).
 * - `try` ("Let me try"): the tour points at what to do and waits (`waiting`) until the app's state
 *   says it happened, then confirms (`done`).
 *
 * Look-only steps start `done`. The visitor can switch mode at any time, pause (the tour stays on
 * its step and keeps listening), resume, go back, go on, or exit.
 */

export type TourMode = 'show' | 'try';

export type Phase =
  /** No tour. */
  | 'idle'
  /** "Show me": the tour is doing the step's action. */
  | 'running'
  /** "Let me try": the tour waits for the visitor to do the step's action. */
  | 'waiting'
  /** The step's action has happened (or it has none): explain, then Next. */
  | 'done'
  /** The last step was finished. */
  | 'finished';

export interface TourState {
  tourId: string | null;
  index: number;
  /** Number of steps in the running tour. */
  count: number;
  /** Which steps have an action, by index. */
  actions: boolean[];
  mode: TourMode;
  phase: Phase;
  paused: boolean;
  /** How the current step reached `done`: by the tour, by the visitor, already true, or no action. */
  how: 'shown' | 'tried' | 'already' | 'look' | null;
  /** Set when "Show me" could not perform the action; the visitor is asked to do it instead. */
  failed: boolean;
}

export type TourEvent =
  | { type: 'START'; tourId: string; actions: boolean[]; mode?: TourMode; index?: number }
  | { type: 'NEXT' }
  | { type: 'BACK' }
  | { type: 'GOTO'; index: number }
  | { type: 'SET_MODE'; mode: TourMode }
  /** "Show me" finished the action; `ok: false` hands the step to the visitor. */
  | { type: 'ACTION_DONE'; ok: boolean }
  /** The app's state shows the step's action has happened (whoever did it). */
  | { type: 'DETECTED'; already?: boolean }
  | { type: 'PAUSE' }
  | { type: 'RESUME' }
  | { type: 'EXIT' };

export const initialTourState = (mode: TourMode = 'show'): TourState => ({
  tourId: null,
  index: 0,
  count: 0,
  actions: [],
  mode,
  phase: 'idle',
  paused: false,
  how: null,
  failed: false,
});

function enter(state: TourState, index: number): TourState {
  const hasAction = state.actions[index] ?? false;
  return {
    ...state,
    index,
    phase: !hasAction ? 'done' : state.mode === 'show' ? 'running' : 'waiting',
    how: hasAction ? null : 'look',
    failed: false,
  };
}

export function tourReducer(state: TourState, ev: TourEvent): TourState {
  switch (ev.type) {
    case 'START': {
      if (ev.actions.length === 0) return state;
      const base: TourState = {
        ...state,
        tourId: ev.tourId,
        count: ev.actions.length,
        actions: ev.actions,
        mode: ev.mode ?? state.mode,
        paused: false,
      };
      const i = Math.min(Math.max(ev.index ?? 0, 0), ev.actions.length - 1);
      return enter(base, i);
    }
    case 'EXIT':
      return { ...initialTourState(state.mode) };
    // The mode can be chosen before a tour starts (the picker), as well as during one.
    case 'SET_MODE': {
      if (ev.mode === state.mode) return state;
      const next = { ...state, mode: ev.mode };
      // Switching while the tour waits hands the action to the tour, and back.
      if (state.phase === 'waiting' && ev.mode === 'show') return { ...next, phase: 'running', failed: false };
      // A running action cannot be taken back halfway; it finishes, then the next step uses the new mode.
      return next;
    }
  }
  if (state.tourId === null || state.phase === 'idle') return state;

  switch (ev.type) {
    case 'NEXT':
      if (state.phase === 'finished') return state;
      if (state.index >= state.count - 1) return { ...state, phase: 'finished', paused: false };
      return { ...enter(state, state.index + 1), paused: false };
    case 'BACK':
      if (state.phase === 'finished') return { ...enter(state, state.count - 1), paused: false };
      if (state.index === 0) return state;
      return { ...enter(state, state.index - 1), paused: false };
    case 'GOTO':
      if (ev.index < 0 || ev.index >= state.count) return state;
      return { ...enter(state, ev.index), paused: false };
    case 'ACTION_DONE':
      if (state.phase !== 'running') return state;
      return ev.ok
        ? { ...state, phase: 'done', how: 'shown', failed: false }
        : { ...state, phase: 'waiting', failed: true };
    case 'DETECTED':
      if (state.phase !== 'waiting' && state.phase !== 'running') return state;
      // While the tour itself is acting, its own action will report back; only an action that
      // was already done before the step started counts here.
      if (state.phase === 'running' && !ev.already) return state;
      return { ...state, phase: 'done', how: ev.already ? 'already' : 'tried', failed: false };
    case 'PAUSE':
      return state.phase === 'finished' ? state : { ...state, paused: true };
    case 'RESUME':
      return { ...state, paused: false };
    default:
      return state;
  }
}

/** True when Next should be the obvious thing to press. */
export function canAdvance(s: TourState): boolean {
  return s.phase === 'done';
}
