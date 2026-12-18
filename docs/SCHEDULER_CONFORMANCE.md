# Scheduler conformance and diagnostic profiles (proposal)

## Scope
Every guest domain (main loop, supervisor, actor, continuation, timer, allocator lifecycle and asynchronous I/O completion) must be correct with one guest scheduler worker. A domain is a scheduling/ownership boundary, not necessarily a physical thread. Single-worker execution is cooperative concurrency, not sequential completion of each actor before another starts. Host runtime helper threads are distinct; process-wide one-OS-thread certification requires a separate target-specific test. Do not claim determinism merely from one worker: external I/O, clocks, and randomness are nondeterministic.

Canonical candidate from atto-spec#95: --single-threaded (equivalent --max-threads-per-space=1 and --mode=single-threaded) means one guest-executing OS thread per mutable memory space. --scheduler-workers=N is a separate proposed scheduler tuning option, not a synonym or proof of per-space confinement. atto-cli#4 is a restricted pinned Wasm candidate, not native parity. A deterministic test profile additionally controls event selection and virtual time. Domain-serial means no overlapping mutable execution in a domain, not necessarily dedicated OS threads. The debugger should report actual worker counts and domain state, not infer them from flags.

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

## Incarnation and ownership models

`tests/incarnation_model.rs`: 12 states, 18 edges, two rejected mutations. Stale completion cannot make a new generation runnable or change cleanup counts. The prior private carrier CI run 46301269027 executed debug and release Rust tests successfully at 337b3c7 (nine known file blobs matched).

`tests/ownership_transition_model.rs`: independent reference transcription checked 14 states and 27 edges and rejected four mutations: nonquiescent switch, duplicated resource during suspension, lost resource on wake, and duplicate cleanup. This is an abstract single-resource model; its wake/suspend cycles do not establish termination, fairness, actual memory ordering, borrow-checker soundness, or runtime implementation correctness. Rust execution at the new head is pending.

## Cross-backend integration candidates (2026-11-29)

Track existing work rather than create competing schedulers. These are open PR candidates, not verified parity evidence.

| Backend | Candidate | Required follow-up |
| --- | --- | --- |
| Java | atto-source.java#1804, #601 | CONTROL and descriptor completion on one guest worker |
| LLVM | atto-source.llvm#1192, #488 | cooperative I/O and incarnation ownership |
| .NET | atto-source.net#247, #139 | terminal notices and target-specific worker model |
| Forge | atto-source.forge#419 | scheduler coverage publication and differential execution |
| Rust | atto-source.rs#161, #50 | resumable guest Wasm and cooperative await |
| Wasm | atto-runtime.wasm#50 | frame ABI and worker quiescence |
| JavaScript | atto-source.js#359 | worker receipt/ownership and cooperative execution |
| CLI | atto-cli#4 | actual single-worker flag semantics |

For every target distinguish startup single-worker support, domain serialization, live transition support, deterministic replay, host helper threads, and process-wide single-OS-thread evidence. A supported target must independently execute a bounded fixture with two actors, suspension, completion, cancellation, restart, and exact cleanup assertions. Unsupported modes remain explicit; a passing host reference model cannot populate a compiler capability cell.

## Executable host differential fixture

`tests/worker_differential.rs` executes deterministic independent domain jobs on 1, 2, 4 and 8 Rust host workers at 1, 2, 17 and 257 domains (16 configurations). It compares sorted per-domain outcomes against an explicit oracle and four independently calculated fixed arithmetic vectors. Negative controls reject missing/duplicate domains, wrong value and duplicate cleanup receipt. The previous ownership-model carrier run 46301495097 actually passed cargo test and cargo test --release for source 05fff3d3. The new fixture uses host threads and a mutex, and its cleanup field is a synthetic receipt, not measured resource reclamation. It does not execute Atto code, establish process-wide single threading, test actor scheduling or prove guest parity. Native backend tests must replace this host oracle with independently observed actual guest effects and cleanup.

2026-11-29 integration recheck: Rust #50 and #161 remain nonmergeable with no workflow runs returned for their current heads; #50 cites an older tested head. LLVM #1192 is stacked and has queued/failed workflows, Forge #419 has failed workflows. Do not treat old receipts as current evidence or bypass required integration checks.

## Proposed portable guest fixture and offline comparison (v0)

The new `atto-debugger compare-guest` CLI consumes exactly two bounded TSV rows from stdin. Each row contains fixture name `scheduler-guest-v0`, compiler build SHA-256, executable artifact SHA-256, observed worker count (1 or 4), status (complete), result, cleanup count, stale completion effects, and remaining live resources. The fixed oracle is 42, 2, 0, 0. Same build and artifact, distinct worker counts and both complete are required. This checks declared outcomes only, not evidence provenance, OS-thread identity, actual cleanup, or guest parity; successful output explicitly says provenance=unverified and guest_parity_certified=false. Synthetic unit tests are not guest execution.

The compiler-native fixture is still to be implemented in atto-platform-conformance using the approved grammar: two actor domains, one waits on controlled I/O while the other advances; deliver cancellation and a delayed completion to the retired incarnation; observe real cleanup counters and resource ledger, with deterministic expected result 42. Count two declared resources (not actor exits). For reproducibility use synthetic I/O and data, compare actual effects across worker counts, record per-space guest thread identities and distinguish helper threads. Reject hangs with a watchdog. One-worker startup and live transition are separate tests. No backend is qualified by this proposal. The v0 comparator compares same-backend same-artifact runs only, not artifacts across backends. A separate verified receipt producer must bind source/tree/compiler, target, toolchain, fixture, executable, CI step and observed assertions before any qualification claim.

Existing integration candidates: atto-source.rs#161 restricted compiler-emitted Wasm frame; #50 cooperative await (actor suspension explicitly unsupported in that branch); atto-source.llvm#1192 native scheduler I/O runtime tests (stacked on #1167); atto-runtime.wasm#50 actor-frame reconciliation; atto-cli#4 pinned scalar single-threaded host. Rechecked 2026-11-29: no current cross-backend guest execution demonstrated. The Rust compiler README states its private-source export allowlist has zero destinations approved; do not mirror that compiler without separately approved export guard. Use source-owned CI or approved infrastructure.

## Observed per-space execution intervals (experimental)

`atto-debugger check-space-turns < turns.tsv` accepts a bounded flat trace with eight TSV fields: version `space-turn-v1`, run identifier, build SHA-256, ordinal (starting at zero), memory-space identifier, guest thread identifier, turn identifier, and action (enter or exit). Ordinals must be contiguous; all rows must declare the same run/build. An enter requires that neither its space nor its thread has an active turn; exits must match the exact space/thread/turn; turn identities cannot be reused within a space; all observed turns must close. Independent spaces can progress on distinct threads; successive turns in one space may migrate between threads. Nested callbacks are outside the flat trace profile and must not be silently flattened. A check is a structural check of declared observations only: no producer, complete instrumentation, real thread identity, alias-to-space mapping, provenance, or scheduler parity is authenticated. Never use this checker as proof that a runtime is single-threaded. Actual compiler-native fixtures must separately establish observed execution identities and instrumentation completeness.

The v0 outcome comparator passed actual debug and release Cargo tests in private carrier run 46302661946 at source bd21375a, but the new trace checker requires a fresh compiled test receipt. Source compiler export restrictions remain in force.


## Virtual-time replay reference (v0)

The source-free `formal/virtual_clock_replay_model.mjs` test models two independent actors with deadlines 2 and 3, abstract READY/WAITING/RUNNABLE/DONE states and outcomes 17 and 25. Ready work prevents clock advancement, due timers take priority, the next idle clock jump is to the earliest pending deadline, and every decision must be enabled in the current state. The local Node 22.16.0 execution of the exact file blob 96bf8f3bbac23051a417146411c67472f089fddb explored 10 states, 10 distinct edges and two complete traces, and rejected five invalid logs. This is a finite replay consistency test using one shared transition relation, not an independent runtime oracle, replay authentication, general liveness, real clock virtualization or guest execution.

### Portable acceptance requirements for backend adapters

| Fixture | Observed requirement | Qualification |
| --- | --- | --- |
| virtual-time-idle | time advances only at idle; earliest deadline fires first | actual compiled guest and scheduler, independently measured |
| virtual-time-tie | stable documented tie order for identical deadlines | same inputs and repeated runs |
| replay-decision | exact enabled decision sequence and final guest outputs | fresh process, same executable and initial inputs |
| replay-divergence | reject impossible, missing and trailing decisions | negative controls on actual replay driver |
| replay-external-input | declared synthetic inputs and completion order reproduced | no dependence on wall clock or live I/O |
| replay-cancel | cancelled generation cannot consume stale completion | actual cleanup and incarnation ledger |

Record backend, source and artifact digests, toolchain, scheduling mode, observed worker identity, initial input identity, event sequence, virtual clock policy version and terminal results. Bind these records to authenticated executed CI separately. Do not record private application payloads in this synthetic fixture; do not infer deterministic behavior from worker count, compare-guest output, or a structurally valid replay log. All real backend adapter statuses remain NOT_EXECUTED. Existing Rust #161 test compares restricted generated guest frames on one JS thread and Node workers, not virtual-time or full scheduler replay. The shared platform-conformance contract should adopt these cases after reconciling supervision #246 and event-sourcing #479; no claim that event-sourcing replay is scheduler replay.

## Simultaneous deadlines and CONTROL (reference policy)

`formal/timer_tie_cancel_model.mjs` explores two actors with identical virtual deadline 2, no cancellation or one synthetic cancellation of either actor at that deadline. Proposed deterministic test ordering: cancellation before due timers, then stable logical actor ID order; due timers are consumed before runnable work. Delayed timers for cancelled actors are discarded and cannot alter the cancelled phase. Cleanup is an abstract counter, not actual reclamation. Node 22.16.0 executed exact blob dd00a22d7adc8691d32683e54eecaa884a10593c: 28 states, 29 edges, 8 terminal traces, 3 rejected scheduler mutations, 3 rejected invalid logs. This is a proposed test-profile order, not a normative production tie-order requirement. It assumes atomic transitions and a bounded synthetic input, and does not model real clocks, restart, concurrent arrival races or arbitrary guest code. No compiler adapter or actual replay driver implemented.


## Offline decision recording and first divergence (synthetic v0)

`node formal/replay_record_v0.mjs` reads two LF-terminated TSV records separated by a line containing exactly three hyphens. Total stdin is capped at 4096 bytes, UTF-8 must decode, each record has at most ten decision rows, and the header is `scheduler-record-v0<TAB>two-timer-v0<TAB>build_sha256<TAB>input_sha256`. Each row is `zero_based_ordinal<TAB>decision`; only run:0, run:1, wake:0, wake:1, clock:2, clock:3 are admitted for this fixed synthetic fixture. Declared identity equality is necessary, not authenticated provenance. Exit 0 means identical valid reference traces; 1 means mismatch or invalid trace semantics; 2 means malformed input. Divergence reports the first unequal ordinal and whether the observed trace is independently valid under this same reference relation. Different valid scheduling traces can diverge while producing the same result. This does not execute an Atto guest or validate any arbitrary scheduler recording.

Exact source blob 3b062fcebe8676d59bb171a95444051734fe85de locally executed under Node 22.16.0: 102 single-edit cases passed, plus eight subprocess checks covering equal and different valid recordings, truncation, trailing decision, identity mismatch, malformed ordinal, oversize input and invalid UTF-8. CI now runs the self-test. The subprocess checks were local, not persisted as separate CI tests.

## TLA+ scheduler drain specification (unverified)

`formal/SchedulerDrain.tla` and `formal/SchedulerDrain.cfg` propose a two-domain, two-worker safety model with exclusive worker ownership, suspended and queued continuation states, one-way drain-to-single transition, and exactly-once abstract retirement. Run a separately provisioned TLC installation against the configuration. TLC was not available locally; the specification has not been parsed or model-checked by TLC. The model excludes memory-ordering, external I/O, multiple work items per domain, fairness and production reclamation. Deadlock checking is disabled in this safety-only configuration; no liveness claim follows from the invariants. Use the already executed finite reference models as separate bounded evidence, not as a TLC result.

## Wake-ticket outcome conformance (atomic reference)

Align with the proposed CONTROL_LOOP_V1 in atto-source.llvm#1192: one terminal outcome per transferred ticket, generation isolation and exactly-once retirement of abstract loans. The independent synthetic test `formal/wake_ticket_model.mjs` enumerates 40,320 orderings of four competing outcomes in each of two domains, plus 2,304 restart cases with one late old-generation signal preceding new-generation outcomes. Exact local Node 22.16.0 execution (blob dbc7d348acba9b7b3a695989301443a6731c6737) rejected four deliberate mutations: duplicate publication, stale generation acceptance, leaked loan, wrong outcome. The reference oracle assumes atomic first-winner publication and one abstract loan; it does not model STOP after publication, delivery/consumption, concurrent memory ordering, real descriptor release, allocation, or native execution. 

Backend acceptance: test explicit completion, timer, readiness and cancellation in each order on the actual implementation, independently observe ticket outcomes and loan accounting, then repeat against retired/restarted generations; compare normalized semantic results across runtime-owned run() and host-driven tick() implementations. Do not equate host callback threads with guest workers. LLVM #1167 merged; #1192 is already retargeted to main, with mixed workflow outcomes; run 46293550510 failed its LLVM/OpenSSL dependency gate before parser execution, and independent review is absent. Forge #425 already merged. No additional backend implementation or guest parity asserted. All real adapter qualification remains unverified by this reference.

## Wake publication versus delivery and retirement (reference)

`formal/wake_delivery_model.mjs` separates transferred, published, consumed and retired states. In this abstract profile a loan persists through publication until delivery or STOP; STOP prevents later delivery, releases the abstract loan once, and permits restart only after release. Old-generation callback is inert. Local Node 22.16.0 execution of blob bced84085297ac4fed6ccbf34c37d226e10cde3c explored 12 states and 14 transitions and detected four mutations (republish, leak on STOP, delivery after STOP and stale callback). This is a complementary one-ticket/two-generation atomic state model, not a claim about actual backend loan timing or physical quiescence. For native run() and host-driven tick() tests, distinguish publication from guest continuation delivery and observe STOP in the interval between them; verify actual resource cleanup and no guest action after STOP, including after restart. No backend implementation qualified here.

## One-keeper park/wake admission (reference)

`formal/park_wake_model.mjs` models two bounded submissions, work conservation, published park intent, a sticky wake signal, and execution. Node 22.16.0 locally executed exact blob 3744d3799d86fa300602b43d252e2231b7a31e5a: 25 states, 39 transitions, two rejected mutations (lost signal during park intent; parking despite queued work). Reverse reachability proves only existence of a path to drain already admitted work without further admission, not fairness or universal liveness. This assumes atomic abstract steps; it does not exercise a real OS poller, memory ordering, deadlines, multiple keepers or compiler-generated guests. Backend acceptance requires native run() tests for submission before/after park publication, submission during blocking wait and repeated wake/drain; host-driven tick() must separately check that ready work is not lost across RETURN. Compare observed outcomes and record actual guest worker identities, not host thread claims. Related LLVM #1192 remains unmerged; parser CI provisioning repair #1231 is pending hosted execution.

## Conditional bounded drain (ranked park/wake model)

The one-keeper atomic model in `formal/park_wake_model.mjs` now checks every reachable transition after admission stops while work is pending. The natural-number rank `3 * work + 2 * (phase != running) + sticky` strictly decreases on every non-submission step with pending work; such a step must exist in each pending state. With the modeled two-submission bound, the maximum initial rank is nine. Consequently every maximal non-stuttering modeled drain path reaches zero work within nine modeled steps, provided admission stops and the scheduler takes enabled steps. This is stronger than existential drain reachability, but not a wall-clock bound or a proof of host progress, external completion, real polling, weak memory ordering, or runtime refinement. Local Node.js 22.16.0 execution of blob `eb59d3d5111384751520b19a557fb26e5b010d3d`: 25 states, 39 transitions, 15 ranked drain edges, four rejected mutants (lost signal, blind park, retry wake, and missing dispatch). Hosted exact-head suite and all compiler-native parity cells remain unqualified by this model.
