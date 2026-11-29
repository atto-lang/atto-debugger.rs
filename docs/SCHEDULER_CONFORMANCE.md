# Scheduler conformance and diagnostic profiles (proposal)

## Scope
Every guest domain (main loop, supervisor, actor, continuation, timer, allocator lifecycle and asynchronous I/O completion) must be correct with one guest scheduler worker. A domain is a scheduling/ownership boundary, not necessarily a physical thread. Single-worker execution is cooperative concurrency, not sequential completion of each actor before another starts. Host runtime helper threads are distinct; process-wide one-OS-thread certification requires a separate target-specific test. Do not claim determinism merely from one worker: external I/O, clocks, and randomness are nondeterministic.

Proposed startup options (not implemented): --scheduler-workers=1 and --scheduler-workers=N. A deterministic test profile additionally controls event selection and virtual time. Domain-serial means no overlapping mutable execution in a domain, not necessarily dedicated OS threads. The debugger should report actual worker counts and domain state, not infer them from flags.

## Conformance
- No guest blocking wait for a future, channel, worker, supervisor or I/O completion that must make progress on the same scheduler.
- Suspension preserves owned/pinned continuation state; no borrow escape or lock held across a suspension that prevents progress.
- CONTROL delivery and cancellation remain independent of diagnostic backpressure. No diagnostic pause while holding a critical resource.
- A scheduler transition must never lose, duplicate or concurrently execute a continuation. Quiescence and unsupported transitions must be reported explicitly. If safe progress cannot be established, leave the original execution mode intact.
- Full AOT and zero guest tracing-GC remain independent of worker count. Compare normalized functional outcomes and permitted happens-before constraints, not arbitrary interleaving equality.
- Runtime mode changes are privileged operational changes and not ordinary MCP queries. This proposal does not expose an attach endpoint or production reconfiguration implementation.

## Debug instrumentation
Sealed AOT: compiler-generated diagnostic variants and predeclared event sites, bounded local enablement. No arbitrary executable patching. Hybrid experiments may evaluate local JIT-generated diagnostic computations in a separate test/host environment against synthetic data. No implicit guest JIT fallback, unrestricted remote expression execution, or fleet-wide executable injection. Any new guest-code profile must be reviewed independently against the org AOT policy.

## Finite model
The test in tests/scheduler_model.rs explores two abstract execution domains, two workers, two queued work items per domain, and a one-way transition from parallel to draining to single. Dispatch is stopped while draining; in-flight work may finish; activation requires no active work. Check conservation per domain, exclusive domain execution, single-worker capacity, transition guard, and reachability of completed work. Mutation checks intentionally violate these rules.

Assumptions: finite input, atomic abstract steps, work units eventually finish if scheduled, no network/IO/real mutex implementation. Reachability of a terminal state is not universal liveness. This model does not prove actual runtime behavior, thread migration, memory ordering, cancellation, fair scheduling, CONTROL priority or production safety. Real compiler/runtime fixtures must check these separately.

## Backend acceptance
Run the same compiler-native corpus under one and multiple workers for each supported atto-source.* backend. Include mailbox close/send, await/select, timers, cancellation during suspension, supervisor panic/restart, allocator exhaustion, and async I/O. Verify expected semantic outcomes, exact cleanup counts, no leaked ownership, explicit deadlock watchdogs, and no hidden fallback. Record exact source/build/fixture identity and actual executed steps. Embedded targets may only support one worker; do not invent unsupported parallel capability.

## Single-worker cancellation model

The second finite test, `tests/suspension_control_model.rs`, models an actor moving through ready, suspended, resumed, and done, with independent background work and a supervisor cancellation notice. A full diagnostic buffer is modeled independently from the control path. For the finite input, every reachable state has a path to terminal completion. A pending notice must take priority over background work, an externally supplied completion is available while suspended, and cleanup occurs exactly once. Four mutants violate these requirements: blocked control under diagnostic pressure, ignored control, lost wake, double cleanup.

An independently executed JavaScript transcription on 2026-11-29 found 42 reachable states and 70 transitions, all states able to finish, and rejected all four mutants. This is not executed Rust test evidence. Cancellation is abstract and atomic at modeled boundaries; the model assumes completion availability, does not model arbitrary native blocking, mutexes, races, real I/O, or supervisor panic semantics, and proves existential reachability rather than universal liveness.
