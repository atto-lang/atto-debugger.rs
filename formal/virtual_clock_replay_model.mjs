// Finite, source-free virtual-clock/replay reference model; no runtime adapter.
import assert from 'node:assert/strict';
const initial = () => ({ now: 0, phase: [0, 0], result: [0, 0] });
// phase: 0 ready, 1 waiting, 2 runnable after timer, 3 done.
// Fixed virtual deadlines, no real clocks, external I/O or random inputs.
const deadline = [2, 3];
function enabled(s) {
  const due = deadline.flatMap((t, i) => s.phase[i] === 1 && t <= s.now ? ['wake:' + i] : []);
  if (due.length) return due;
  const runnable = s.phase.flatMap((p, i) => p === 0 || p === 2 ? ['run:' + i] : []);
  if (runnable.length) return runnable;
  const next = Math.min(...deadline.filter((_, i) => s.phase[i] === 1));
  return Number.isFinite(next) ? ['clock:' + next] : [];
}
function step(s, decision) {
  assert.ok(enabled(s).includes(decision), 'decision not enabled');
  const n = { now: s.now, phase: [...s.phase], result: [...s.result] };
  const [kind, value] = decision.split(':');
  const i = Number(value);
  if (kind === 'clock') n.now = i;
  else if (kind === 'wake') n.phase[i] = 2;
  else if (n.phase[i] === 0) n.phase[i] = 1;
  else { n.phase[i] = 3; n.result[i] = i === 0 ? 17 : 25; }
  assert.ok(n.now >= s.now);
  return n;
}
function replay(log) {
  assert.ok(Array.isArray(log) && log.length <= 10);
  let s = initial();
  for (const decision of log) s = step(s, decision);
  assert.deepEqual(s.phase, [3, 3], 'incomplete replay');
  return s;
}
const states = new Set();
const edges = new Set();
const traces = [];
function walk(s, log) {
  assert.ok(log.length <= 10);
  const key = JSON.stringify(s);
  states.add(key);
  const choices = enabled(s);
  if (!choices.length) {
    assert.deepEqual(s.phase, [3, 3]);
    assert.deepEqual(s.result, [17, 25]);
    assert.deepEqual(replay(log), s);
    traces.push(log);
  }
  for (const choice of choices) {
    const n = step(s, choice);
    edges.add(JSON.stringify([s, choice, n]));
    walk(n, [...log, choice]);
  }
}
walk(initial(), []);
assert.ok(traces.length > 1);
const sample = traces[0];
const bad = [
  sample.slice(0, -1),
  [...sample, 'run:0'],
  ['clock:2', ...sample],
  ['wake:0', ...sample.slice(1)],
  sample.map(x => x === 'clock:2' ? 'clock:3' : x),
];
for (const log of bad) assert.throws(() => replay(log));
console.log(JSON.stringify({states: states.size, edges: edges.size, completeTraces: traces.length, invalidLogsRejected: bad.length}));
