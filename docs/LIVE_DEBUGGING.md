# Live debugging: `atto debug`

Attach to one running Atto process or a whole fleet, insert tracepoints and
log statements at runtime, watch supervisor/actor boundaries, and roll changes
out to a canary first. The executable stays a fully AOT-compiled, sealed
binary: the debugger arms probe sites the compiler already emitted. It never
patches machine code or sends guest code.

```
 atto-debug attach | launch | web | mcp          (crates/cli)
        │  command language (commands.rs) ─ one meaning on every surface
        │  Fleet: parallel fan-out, staged rollout, rollback, merged events
        ▼
   ADP frames (4-byte length + JSON)   over TCP · Unix socket · stdio · reverse-connect
        ▼
 atto-debug-agent (crates/agent), embedded in the runtime
   probe table: one AtomicU8 per site ── compiler guard: if armed(S) { fire(S, ctx, fields) }
   patches: selector → verified predicate → cohort → sample → rate/budget → action
   tiers: bytecode interpreter ⇄ compiled closure tier   (the `jit` switch)
   session lease (activation::Controller), TTLs, dead-man switch, loss counters
   boundary monitor: cross-supervisor edges, restart storms, escalations
```

## Crates

| Crate | Role |
| --- | --- |
| `crates/proto` (`atto-debug-proto`) | ADP wire types and framing, probe-site schema and selectors, the probe-program language (parser, type checker, bytecode verifier, interpreter, compiled tier), log templates, canary cohorts with a pinned stable hash |
| `crates/agent` (`atto-debug-agent`) | Embeddable agent: probe table, patch engine, JIT switch, transports, sessions, boundary monitor, the `probe!` guard macro |
| `crates/cli` (`atto-debug` binary) | `attach`, `launch`, `web`, `mcp`, `demo-target`; fleet rollout and rollback |
| root (`atto-debugger`) | Existing offline analysis and `activation::Controller`, which the agent now uses for session lifecycle |

## Runtime integration (compiler contract)

The compiler emits, per executable:

1. A **static site table** (`SiteDecl`): ordinal, `semantic_id` (the same identity
   AttoIndex and AttoCoverage use), kind (`fn.entry`, `actor.send`,
   `supervisor.restart`, `boundary.cross`, …), symbol, source location, and the
   **declared readable fields** with types. Fields are values the compiler
   chooses to expose, already redacted. A probe cannot read anything else: no
   object walking, no raw payloads.
2. At each site, a **guard**: `probe!(agent, SITE, &ctx, [field, …])`. When
   disarmed this costs one relaxed byte load and a branch. Measured on the host:
   about 0.14 ns over an empty loop
   (`cargo run --release -p atto-debug-agent --example probe_overhead`).
3. Request context propagation (`RequestCtx`: user, tenant, request, actor,
   actor id, supervisor path, tags). This is the same baggage a tracing system
   carries. Canary cohorts and predicates read it.
4. Optionally, a **tree provider** that walks the runtime's real supervisor
   table when a debugger asks for `tree`. It runs on the debugger thread, never
   on a probe path.

Boundary analysis uses naming conventions on declared fields: `actor_id`,
`actor_type`, `supervisor`, `reason` on spawn/exit/restart/escalate sites, and
`to_supervisor`, `to_actor_type` on send/receive/boundary sites.

A debug-off build is `Capability::Stripped`: every listener is refused.
Real compiler backends do not emit this table yet. `demo-target` is a
simulated runtime that embeds the agent exactly as generated code would.

## "Inserting code" without breaking sealed AOT

The request was for the debugger to insert tracing calls and log statements at
runtime, using JIT generation, and to be able to flip a boolean that triggers a
JIT compilation phase. Org policy
([AOT/zero-GC dynamism](https://github.com/atto-lang/.github/blob/main/docs/AOT_ZERO_GC_DYNAMISM_POLICY.md))
forbids guest eval, arbitrary executable patching and silent JIT fallback in
sealed AOT. The design reconciles the two with four tiers:

| Tier | What changes at runtime | Available in sealed AOT | Status |
| --- | --- | --- | --- |
| T0 arm | A site's enable byte flips | yes | implemented |
| T1 probe program, interpreted | A verified, read-only predicate or log template is attached to armed sites and run by the bytecode interpreter | yes | implemented |
| T2 probe program, compiled | `jit on`: hot (or all) predicates are lowered once to pre-built closure trees. This needs no W+X memory, so it is valid on W^X platforms and in AOT images. A machine-code backend (for example Cranelift) can sit behind the same `Compiled` interface for hybrid profiles. | yes (closure tier) | implemented; measured 2.4× faster than T1 on a 3-clause predicate |
| T3 precompiled patch module | Behavior changes, such as replacing a function body, via a signed, manifest-admitted, AOT-compiled module swapped at a safe point through an indirection slot | policy-allowed ("hot-loaded precompiled modules") | **design only** |

Probe programs (T1/T2) are the eBPF model, not guest code:

- parsed and verified **inside the agent** against that site's field schema
  (the debugger sends source, never bytecode);
- no loops, calls, writes, allocation or unbounded recursion. Jumps are
  forward-only. Size ≤ 256 ops, stack ≤ 32, nesting ≤ 24;
- a type error, unknown field or out-of-range index is rejected before
  arming, with the site's readable fields listed in the error;
- both tiers share one semantics. A differential test runs 3,000 random
  well-typed programs on both tiers and requires identical results.

The `jit` switch is the boolean. `jit on threshold N` promotes a patch after N
evaluations. Promotion happens on the agent's sweeper thread, off the probe
path. `jit on threshold 0` promotes every patch now. `jit off` returns every
patch to the interpreter.

## Probe-path guarantees

- No guest-state writes and no guest allocation. Event rendering allocates on
  the host Rust heap, never the guest heap.
- Never parks a guest worker. Every lock on the probe path is a bounded
  `try_lock` spin. Contention is counted as loss (`events_dropped`,
  `lost_observations`), never hidden.
- Bounded fan-out: at most 8 patches per site and 64 per instance.
- Every patch has a TTL (≤ 24h), a rate limit, an event budget (exhausted
  patches disarm themselves) and optional 1-in-N sampling.
- The event ring drops oldest first when full. Sequence numbers make gaps
  visible to clients.

## Sessions, leases and the dead-man switch

`hello` opens a session through `activation::Controller` (≤ 300s lease). Only
one debugger session per instance at a time; a second debugger is refused
explicitly. Front ends renew the lease every 30s, including idle REPL, web and
MCP sessions. When a session ends, every `on_detach: revert` patch (the
default) is removed. A session ends on explicit detach, on connection close,
or when the lease lapses because the debugger died or the network partitioned.
`keep` patches survive until their TTL, for example a fleet-wide log statement
during an incident.

## Fleet and canaries

`atto-debug attach A B C …` treats every target as a fleet member and runs
each command on all members in parallel. Patches roll out through
`Fleet::rollout`:

- **Instance canary**: `--stages 1,25,100` sets cumulative percentages of
  instances. Each stage rounds down, with a minimum of one instance, so a
  stage never touches more instances than asked. Instances are ordered by a
  stable hash of their name and the patch salt, so the order is deterministic.
  `--hold SECS` waits between stages, then checks health on the instances just
  patched: patch still active, and no more than `--max-dropped` new dropped
  events.
- **Request canary**: `cohort pct:5 | users:… | tenants:… | actor:… | sup:… | tag:k=v`,
  combined with `+`. Fleets share one patch id and one cohort salt, so a given
  user is inside the cohort on every instance or on none. Anonymous traffic
  is never sampled into a partial percentage.
- **Rollback**: any apply failure (unreachable member, a predicate that does
  not verify on one build) or a failed health check removes the patch from
  every instance already patched. Every instance reports its own outcome
  (`applied` with stage, `not_selected`, `failed`, `rolled_back`,
  `unreachable`). There is no claim of atomic fleet-wide activation.
- **Mixed builds**: ordinal selectors (`#N`) are refused on a mixed-build
  fleet. Use `id:`, `fn:`, `kind:` or `file:`, which resolve per build.

## Transports and security

| Runtime `ATTO_DEBUG=` | Use |
| --- | --- |
| *(unset)* / `off` | default: no listener |
| `tcp:127.0.0.1:7420` | local attach; a non-loopback bind is refused without `ATTO_DEBUG_TOKEN` |
| `unix:/run/app/debug.sock` | socket mode 0600; reach it through your access layer |
| `stdio` | host dedicates stdin/stdout to ADP (`atto-debug launch --via stdio`) |
| `connect:tcp:H:P`, `connect:unix:P` | reverse attach to a waiting debugger (`atto-debug launch`) |

Tokens are compared in constant time. For production, put mTLS in front of
the agent, for example a sidecar or service mesh. The web console binds
loopback only, requires a per-launch token, which travels in the URL fragment
so it is never sent cross-site, and rejects non-loopback `Host` headers to
block DNS rebinding. The MCP server exposes read-only tools unless started with
`--allow-mutation`. Even then it can only apply verified, bounded, expiring
probe patches.

## Quick start

```bash
cargo build --workspace
target/debug/atto-debug demo-target --listen tcp:127.0.0.1:7420 --instance api-1 --storm-every 200 &
target/debug/atto-debug attach tcp:127.0.0.1:7420
> sites
> trace fn:Worker.query_db where attempt >= 2 && ctx.tenant == "acme" cohort pct:10 ttl 120
> log kind:supervisor.restart "restart {actor_type} #{actor_id}: {reason}" level warn
> boundaries on
> jit on threshold 0
> follow 10
> boundaries
> detach
```

Run against several instances: `atto-debug attach tcp:…:7420 tcp:…:7421 --stages 25,100 --hold 30`.
Web console: `atto-debug web tcp:…:7420 tcp:…:7421`. MCP: `atto-debug mcp tcp:…:7420 [--allow-mutation]`.
Through the atto CLI: `atto debug …` delegates to `atto-debug` on `PATH`.

## Evidence

- `cargo test --workspace` (also in `--release`): proto (parser, verifier
  mutations, tier differential, cohort pinning), agent (arming, JIT promotion,
  cohort/rate/budget, TTL, lease lapse and renewal, caps, auth, stripped
  builds, boundary monitor, a 6-thread fire-versus-patch churn stress), fleet
  (staged rollout with shared salt, mid-rollout rollback across mixed builds,
  unreachable members), and end-to-end tests that drive the real binary
  against live `demo-target` processes (attach/trace/log/JIT/boundaries/detach,
  fleet canary with cohort, launch over TCP and stdio, token and exclusive
  session, MCP mutation gating).
- Microbenchmark: `examples/probe_overhead.rs`.

## Not done (explicit)

- No compiler backend emits the site table or guards yet. The next step is
  AttoCoverage-style site maps from attoc (Java/LLVM) plus the guard lowering,
  then differential tests per backend.
- T3 precompiled patch modules (behavior changes) are design only.
- No machine-code JIT tier; the closure tier is the compiled tier today.
- TLS is not built in; deploy behind mTLS or Unix sockets.
- The agent is Rust. Java/.NET/JS runtimes need a host-side port of the agent,
  or a C ABI over this crate. The JS transpiler target is a JS runtime and is
  out of scope for sealed AOT.
- Not formally modeled: the patch lifecycle and lease interplay. The existing
  `formal/` models cover activation only.
