// Offline finite resource-accounting model. No runtime or transport implementation.
// Two generations and two independent synthetic resource slots.
function check(mutation) {
  const initial = { generation: 0, phase: "off", pending: 0, held: 0, acquired: 0, released: 0 };
  const key = s => JSON.stringify(s);
  const seen = new Map([[key(initial), initial]]);
  const queue = [initial], predecessors = new Map(), terminals = [];
  let edges = 0, actionChecks = 0;
  const bad = reason => ({ error: reason });
  const actions = [{ kind: "start" }, { kind: "stop" }, { kind: "retire" }];
  for (let generation = 0; generation <= 2; generation++) {
    for (const bit of [1, 2]) {
      for (const kind of ["acquire", "fail", "release"]) actions.push({ kind, generation, bit });
    }
  }
  function step(s, a) {
    const { kind, generation, bit } = a;
    const n = { ...s };
    if (kind === "start" && s.phase === "off" && s.generation < 2) {
      return { generation: s.generation + 1, phase: "starting", pending: 3, held: 0, acquired: 0, released: 0 };
    }
    if (kind === "stop" && ["starting", "ready"].includes(s.phase)) n.phase = "stopping";
    if (kind === "retire" && s.phase === "stopping" && ((!s.pending && !s.held) || mutation === "early-retire")) {
      n.phase = "off";
    }
    if (generation !== s.generation && mutation !== "stale-generation") return n;
    if (["starting", "stopping"].includes(s.phase) && (s.pending & bit) && ["acquire", "fail"].includes(kind)) {
      n.pending &= ~bit;
      if (kind === "acquire") {
        n.acquired |= bit;
        if (!(mutation === "lost-late-resource" && s.phase === "stopping")) n.held |= bit;
      } else n.phase = "stopping";
      if (n.phase === "starting" && ((!n.pending && n.held === 3) || mutation === "partial-ready")) {
        n.phase = "ready";
      }
    }
    if (kind === "release" && s.phase === "stopping" && (s.held & bit)) {
      n.held &= ~bit;
      n.released |= bit;
    }
    return n;
  }
  while (queue.length) {
    const s = queue.shift(), sk = key(s);
    if ((s.held & s.released) || ((s.held | s.released) !== s.acquired) || (s.pending & s.acquired)) return bad("resource conservation");
    if (s.phase === "off" && (s.pending || s.held)) return bad("retired with outstanding work");
    if (s.phase === "ready" && (s.pending || s.held !== 3)) return bad("partial readiness");
    if (s.phase === "off") terminals.push(sk);
    for (const a of actions) {
      actionChecks++;
      const n = step(s, a), nk = key(n);
      if (a.generation !== undefined && a.generation !== s.generation && nk !== sk) return bad("stale completion changed state");
      if (s.phase === "stopping" && n.phase === "ready") return bad("resurrection while retiring");
      if (nk === sk) continue;
      edges++;
      if (!predecessors.has(nk)) predecessors.set(nk, []);
      predecessors.get(nk).push(sk);
      if (!seen.has(nk)) { seen.set(nk, n); queue.push(n); }
    }
  }
  const reachable = new Set(terminals);
  while (terminals.length) {
    for (const p of predecessors.get(terminals.pop()) || []) {
      if (!reachable.has(p)) { reachable.add(p); terminals.push(p); }
    }
  }
  if (reachable.size !== seen.size) return bad("state cannot reach retirement");
  return { states: seen.size, edges, actionChecks };
}
const expected = {"states":49,"edges":85,"actionChecks":1029};
const baseline = check("none");
if (JSON.stringify(baseline) !== JSON.stringify(expected)) throw Error("baseline mismatch: " + JSON.stringify(baseline));
for (const mutation of ["partial-ready","early-retire","stale-generation","lost-late-resource"]) {
  const outcome = check(mutation);
  if (!outcome.error) throw Error("surviving mutation: " + mutation);
  console.log(mutation + ": " + outcome.error);
}
console.log(JSON.stringify(baseline));
