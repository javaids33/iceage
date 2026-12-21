/** Tour definitions shared by the recorded demo (/demo) and the playground (/play). */

/** Text, or text computed from the tour's context (e.g. a PR number resolved at start). */
export type Txt<C> = string | ((ctx: C) => string);

export interface TourStep<C> {
  /** Short title for the callout. */
  title: Txt<C>;
  /** One or two plain sentences: what this is and why it matters. */
  body: Txt<C>;
  /** Tour target selector, built with `tourTarget()` from a `data-tour` attribute. */
  target?: Txt<C>;
  /** Said before `done` when the step was already true on arrival. Default: "Already done in this tab." */
  already?: Txt<C>;
  /** What to point at once the step is done, when the action removes its own target. */
  doneTarget?: Txt<C>;
  /** Hash to open before the step, e.g. `#/prs`. */
  go?: Txt<C>;
  /** Identity the step needs (the flavour's own id, e.g. a playground subject). */
  actAs?: string;
  /** Flavour-specific preparation (e.g. open the history tree). Runs after `go`/`actAs`. */
  prepare?: (ctx: C) => Promise<void> | void;
  /**
   * The step's action, for action steps. `show` performs it ("Show me") and returns whether it
   * managed to; `check` reads the app's state to see whether it has happened ("Let me try").
   */
  task?: Txt<C>;
  show?: (ctx: C) => Promise<boolean>;
  check?: (ctx: C) => Promise<boolean> | boolean;
  /** What happened, said after the action (or straight away on a look-only step). */
  done?: Txt<C>;
  /** A button in the callout for something the UI cannot do (the recorded demo's replayed events). */
  event?: { label: string; run: (ctx: C) => Promise<void> };
  /** More `data-tour` areas where clicking does not pause the tour (e.g. the dialog a button opens). */
  allow?: string[];
}

export interface TourDef<C> {
  id: string;
  title: string;
  summary: string;
  /** Prepare the app for the tour (load a scenario or recorded state). */
  setup?: (ctx: C) => Promise<void>;
  steps: TourStep<C>[];
}

export function txt<C>(t: Txt<C> | undefined, ctx: C): string {
  if (t === undefined) return '';
  return typeof t === 'function' ? t(ctx) : t;
}

export function isActionStep<C>(s: TourStep<C>): boolean {
  return Boolean(s.show || s.check);
}

/** "6 steps · about 3 min" */
export function tourLength<C>(t: TourDef<C>): string {
  const actions = t.steps.filter(isActionStep).length;
  const minutes = Math.max(1, Math.round((t.steps.length * 20 + actions * 25) / 60));
  return `${t.steps.length} steps · about ${minutes} min`;
}

/** Window events the chrome uses to drive the tour host. */
export const TOUR_OPEN_PICKER_EVENT = 'iceage:tour-open-picker';
export const TOUR_START_EVENT = 'iceage:tour-start';
