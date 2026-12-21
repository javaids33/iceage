// Unit tests for the tour engine's state machine (web/src/tour/machine.ts).
// The repo has no JS test runner, so this bundles the module with esbuild (already a dev
// dependency through Vite) and runs it under node:test.
//
//   npm run test:tour
import { build } from 'esbuild';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL, fileURLToPath } from 'node:url';
import test from 'node:test';
import assert from 'node:assert/strict';

const here = fileURLToPath(new URL('.', import.meta.url));
const out = mkdtempSync(join(tmpdir(), 'tour-test-'));
const file = join(out, 'machine.mjs');
await build({ entryPoints: [join(here, '../src/tour/machine.ts')], bundle: true, format: 'esm', outfile: file, logLevel: 'silent' });
const { tourReducer, initialTourState, canAdvance } = await import(pathToFileURL(file).href);
rmSync(out, { recursive: true, force: true });

const run = (state, ...events) => events.reduce((s, e) => tourReducer(s, e), state);
// Step 0 look, step 1 action, step 2 action, step 3 look.
const ACTIONS = [false, true, true, false];
const started = (mode = 'show') => run(initialTourState(mode), { type: 'START', tourId: 't', actions: ACTIONS });

test('starts on a look step that is already done', () => {
  const s = started();
  assert.equal(s.tourId, 't');
  assert.equal(s.index, 0);
  assert.equal(s.phase, 'done');
  assert.equal(s.how, 'look');
  assert.ok(canAdvance(s));
});

test('show me: an action step runs, then is done when the action reports back', () => {
  let s = run(started('show'), { type: 'NEXT' });
  assert.equal(s.phase, 'running');
  assert.ok(!canAdvance(s));
  // A detection while the tour is acting does not pre-empt its own report.
  s = run(s, { type: 'DETECTED' });
  assert.equal(s.phase, 'running');
  s = run(s, { type: 'ACTION_DONE', ok: true });
  assert.equal(s.phase, 'done');
  assert.equal(s.how, 'shown');
});

test('show me: a failed action hands the step to the visitor', () => {
  const s = run(started('show'), { type: 'NEXT' }, { type: 'ACTION_DONE', ok: false });
  assert.equal(s.phase, 'waiting');
  assert.equal(s.failed, true);
  const t = run(s, { type: 'DETECTED' });
  assert.equal(t.phase, 'done');
  assert.equal(t.how, 'tried');
  assert.equal(t.failed, false);
});

test('let me try: waits until the app state shows the action', () => {
  let s = run(started('try'), { type: 'NEXT' });
  assert.equal(s.phase, 'waiting');
  s = run(s, { type: 'ACTION_DONE', ok: true }); // ignored: the tour is not acting
  assert.equal(s.phase, 'waiting');
  s = run(s, { type: 'DETECTED' });
  assert.equal(s.phase, 'done');
  assert.equal(s.how, 'tried');
});

test('an action already done when the step starts counts as done in either mode', () => {
  for (const mode of ['show', 'try']) {
    const s = run(started(mode), { type: 'NEXT' }, { type: 'DETECTED', already: true });
    assert.equal(s.phase, 'done', mode);
    assert.equal(s.how, 'already', mode);
  }
});

test('switching to show me while waiting runs the action; switching back keeps a running action', () => {
  let s = run(started('try'), { type: 'NEXT' }, { type: 'SET_MODE', mode: 'show' });
  assert.equal(s.mode, 'show');
  assert.equal(s.phase, 'running');
  s = run(s, { type: 'SET_MODE', mode: 'try' });
  assert.equal(s.mode, 'try');
  assert.equal(s.phase, 'running');
  s = run(s, { type: 'ACTION_DONE', ok: true }, { type: 'NEXT' });
  assert.equal(s.index, 2);
  assert.equal(s.phase, 'waiting', 'the next action step uses the new mode');
});

test('pause keeps the step and still accepts detection; resume continues', () => {
  let s = run(started('try'), { type: 'NEXT' }, { type: 'PAUSE' });
  assert.equal(s.paused, true);
  assert.equal(s.index, 1);
  s = run(s, { type: 'DETECTED' });
  assert.equal(s.phase, 'done');
  assert.equal(s.paused, true);
  s = run(s, { type: 'RESUME' });
  assert.equal(s.paused, false);
  assert.equal(s.index, 1);
});

test('back and next move between steps and clear a pause', () => {
  let s = run(started('try'), { type: 'NEXT' }, { type: 'PAUSE' }, { type: 'BACK' });
  assert.equal(s.index, 0);
  assert.equal(s.paused, false);
  s = run(s, { type: 'BACK' });
  assert.equal(s.index, 0, 'no step before the first');
  s = run(s, { type: 'GOTO', index: 3 });
  assert.equal(s.index, 3);
  assert.equal(s.phase, 'done');
});

test('next on the last step finishes; back from finished returns to it', () => {
  let s = run(started(), { type: 'GOTO', index: 3 }, { type: 'NEXT' });
  assert.equal(s.phase, 'finished');
  assert.equal(run(s, { type: 'NEXT' }).phase, 'finished');
  assert.equal(run(s, { type: 'PAUSE' }).paused, false);
  s = run(s, { type: 'BACK' });
  assert.equal(s.index, 3);
  assert.equal(s.phase, 'done');
});

test('exit returns to idle and keeps the chosen mode', () => {
  const s = run(started('try'), { type: 'NEXT' }, { type: 'EXIT' });
  assert.equal(s.tourId, null);
  assert.equal(s.phase, 'idle');
  assert.equal(s.mode, 'try');
  // Events without a tour do nothing.
  assert.deepEqual(run(s, { type: 'NEXT' }, { type: 'DETECTED' }, { type: 'PAUSE' }), s);
});

test('the mode can be chosen before any tour starts, and the next tour uses it', () => {
  const idle = initialTourState('show');
  const s = run(idle, { type: 'SET_MODE', mode: 'try' });
  assert.equal(s.mode, 'try');
  assert.equal(s.phase, 'idle');
  const t = run(s, { type: 'START', tourId: 't', actions: ACTIONS });
  assert.equal(t.mode, 'try');
});

test('start can resume at a given step and ignores an empty tour', () => {
  const s = run(initialTourState('show'), { type: 'START', tourId: 't', actions: ACTIONS, index: 2, mode: 'try' });
  assert.equal(s.index, 2);
  assert.equal(s.mode, 'try');
  assert.equal(s.phase, 'waiting');
  const none = run(initialTourState(), { type: 'START', tourId: 'x', actions: [] });
  assert.equal(none.tourId, null);
});
