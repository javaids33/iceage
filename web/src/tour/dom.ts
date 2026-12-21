/**
 * DOM helpers for the tour engine. Targets are always found by `data-tour="…"` attributes on the
 * real components (plus `data-*` qualifiers such as `data-pr="9"`), never by class or text.
 */

/** `tourTarget('pr-item', { pr: 9 })` → `[data-tour="pr-item"][data-pr="9"]`. */
export function tourTarget(name: string, attrs?: Record<string, string | number>): string {
  const extra = Object.entries(attrs ?? {})
    .map(([k, v]) => `[data-${k}="${String(v).replace(/"/g, '\\"')}"]`)
    .join('');
  return `[data-tour="${name}"]${extra}`;
}

export function reducedMotion(): boolean {
  return typeof window !== 'undefined' && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

export const sleep = (ms: number) => new Promise<void>((r) => window.setTimeout(r, ms));

/** A pause long enough to follow what the tour does (shorter when motion is reduced). */
export function pace(ms = 650): Promise<void> {
  return sleep(reducedMotion() ? Math.round(ms * 0.4) : ms);
}

function isShown(el: Element): boolean {
  const r = el.getBoundingClientRect();
  if (r.width === 0 && r.height === 0) return false;
  const cs = window.getComputedStyle(el);
  return cs.visibility !== 'hidden' && cs.display !== 'none';
}

/** The first matching element that is rendered. */
export function findTarget(selector: string): HTMLElement | SVGElement | null {
  for (const el of Array.from(document.querySelectorAll(selector))) {
    if ((el instanceof HTMLElement || el instanceof SVGElement) && isShown(el)) return el;
  }
  return null;
}

export async function waitForTarget(selector: string, timeout = 6000): Promise<HTMLElement | SVGElement | null> {
  const end = Date.now() + timeout;
  for (;;) {
    const el = findTarget(selector);
    if (el) return el;
    if (Date.now() > end) return null;
    await sleep(120);
  }
}

/** True when `r` sits inside every scrolling ancestor of `el`, not just inside the window. */
function clearOfScrollers(el: Element, r: DOMRect): boolean {
  for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) {
    const cs = window.getComputedStyle(p);
    if (!/(auto|scroll|hidden)/.test(cs.overflowX + cs.overflowY)) continue;
    const b = p.getBoundingClientRect();
    if (r.left < b.left + 4 || r.right > b.right - 4 || r.top < b.top + 4 || r.bottom > b.bottom - 4) return false;
  }
  return true;
}

/** Scroll an element into the visible part of the screen, leaving `bottomInset` px free. */
export function reveal(el: Element, bottomInset = 0): void {
  const r = el.getBoundingClientRect();
  const top = 80;
  const bottom = window.innerHeight - bottomInset - 16;
  const fits = r.top >= top && r.bottom <= bottom && r.left >= 0 && r.right <= window.innerWidth && clearOfScrollers(el, r);
  if (fits) return;
  const h = el as HTMLElement;
  if (h.style) {
    h.style.scrollMarginTop = `${top}px`;
    h.style.scrollMarginBottom = `${bottomInset + 16}px`;
  }
  const tall = r.height > bottom - top;
  el.scrollIntoView({
    block: tall ? 'start' : 'center',
    // A point on a wide chart is centred in its own scroller rather than left at the clipped edge.
    inline: r.width < 120 ? 'center' : 'nearest',
    behavior: reducedMotion() ? 'auto' : 'smooth',
  });
}

/** Wait until the element stops moving (a smooth scroll has finished), at most `maxMs`. */
export async function settle(el: Element, maxMs = 1200): Promise<void> {
  const end = Date.now() + maxMs;
  let last = '';
  let still = 0;
  while (Date.now() < end && still < 3) {
    await new Promise((r) => window.requestAnimationFrame(() => r(undefined)));
    const r = el.getBoundingClientRect();
    const k = `${Math.round(r.left)},${Math.round(r.top)}`;
    still = k === last ? still + 1 : 0;
    last = k;
  }
}

/** Flash the element the tour is about to press, then press it. False if it never appeared or is disabled. */
export async function pressTarget(selector: string, timeout = 6000): Promise<boolean> {
  const el = await waitForTarget(selector, timeout);
  if (!el) return false;
  reveal(el);
  await pace(500);
  el.classList.add('tour-pressing');
  await pace(550);
  el.classList.remove('tour-pressing');
  if ((el as HTMLButtonElement).disabled) return false;
  if (el instanceof HTMLElement) el.click();
  else el.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  await pace(400);
  return true;
}

/** Type into a React-controlled input, a few characters at a time so it can be followed. */
export async function typeInto(selector: string, text: string, timeout = 4000): Promise<boolean> {
  const el = await waitForTarget(selector, timeout);
  if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)) return false;
  const proto = el instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
  if (!setter) return false;
  el.focus();
  const chunk = reducedMotion() ? text.length : 6;
  for (let i = chunk; i < text.length + chunk; i += chunk) {
    setter.call(el, text.slice(0, Math.min(i, text.length)));
    el.dispatchEvent(new Event('input', { bubbles: true }));
    await sleep(reducedMotion() ? 0 : 35);
  }
  return true;
}

/** Pick an option in a React-controlled `<select>`. */
export async function chooseOption(selector: string, value: string, timeout = 6000): Promise<boolean> {
  const el = await waitForTarget(selector, timeout);
  if (!(el instanceof HTMLSelectElement)) return false;
  if (!Array.from(el.options).some((o) => o.value === value)) return false;
  reveal(el);
  await pace(450);
  el.classList.add('tour-pressing');
  await pace(450);
  el.classList.remove('tour-pressing');
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value')?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event('change', { bubbles: true }));
  await pace(400);
  return true;
}

/** Current value of a `<select>` found by its tour target, or null. */
export function selectValue(selector: string): string | null {
  const el = document.querySelector(selector);
  return el instanceof HTMLSelectElement ? el.value : null;
}
