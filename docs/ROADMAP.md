# Diagnostic roadmap

## P0 offline foundation
The prototype reads bounded TSV from standard input and counts observed events per instance/boot/build and actor incarnation. It does not authenticate event provenance, prove causality, infer missing transitions, or qualify any backend. The TSV is a prototype, not a stable wire contract. CLI usage: cargo run -- summarize < capture.tsv. Build and tests: cargo test and cargo test --release.

## P1 event semantics and compiler ABI
Define shared versioned semantic IDs and exact build/map bindings with AttoIndex and AttoCoverage. Record observed supervisor notices, restarts, actor incarnation, cancellation and termination, mailbox admission/dequeue/drop and scheduler delay. Distinguish attempted vs committed events, local order vs causal order, and instrumentation loss vs application loss. No raw payloads or unrestricted state inspection. Create deterministic synthetic actor fixtures and differential AOT tests across compiler backends.

## P2 interfaces and evidence
Typed read-only CLI, local web console and stdio MCP share a bounded query core. Provide supervisor tree, incident timeline, observed message edges, missing-evidence diagnostics, static source mapping, coverage-gap correlation and exportable incident reports. Validate provenance and privacy before storage. Do not treat a counter hit or timestamp ordering as causal proof.

## P3 opt-in operational observability
Use established authenticated telemetry infrastructure for explicitly enrolled instances; no default exposed debugger listener. Read-only sessions are the default; define operator-owned authorization, redaction, resource budgets, expiry and audit for enabling precompiled diagnostic settings. Synthetic/staging validation precedes production. Fleet UI displays each enrolled instance's compatibility and observation status; partial fleet state remains explicit.

Canary observation: use approved pseudonymous request cohorts, tenant isolation, bounded time and sampling budgets. Never change application logic or expose customer payloads. Cross-actor propagation must preserve scope and not cross tenant boundaries. Prefer pre-existing application-level feature flag deployment for functional behavior changes, separate from debugging.

## P4 formal methods
Model stream identity, actor reincarnation, observation loss, noninterference, diagnostic expiry, authorization separation and bounded buffering. Check safety and conditional liveness under explicit scheduler/network assumptions. Mutation tests must detect stale incarnation joins, false completeness, unauthorized observations and loss misclassification. A finite model is not a proof of compiler lowering or arbitrary execution.

## P5 JIT tiers
Probe programs run in a verified interpreter (T1) or a compiled closure tier (T2, the runtime `jit` switch), which needs no executable-memory patching. A machine-code tier for hybrid profiles can implement the same interface. Sealed guest AOT is unchanged: no guest code injection and no remote guest expression execution.

## Live attach (implemented against a simulated runtime)
[Live debugging](LIVE_DEBUGGING.md) adds the ADP protocol, the embeddable agent, the `atto-debug` CLI with fleet rollout and canaries, a local web console and an MCP server. Next: compiler-emitted site tables and guards in attoc (Java/LLVM), then per-backend differential tests; T3 precompiled patch modules; a formal model of the patch/lease lifecycle. Formal proof, compiler hooks and backend parity remain unimplemented.

## Dynamic activation contract (P0 design, P1 integration)
See [debugger activation](DEBUGGER_ACTIVATION.md) for the common CLI/runtime activation contract, stripped/dormant/active distinction, explicit local transport policy, and finite offline lifecycle model. No production listener or compiler integration is provided by this change.


## Live-attach draft reconciliation

The agent, ADP protocol and CLI workspace are experimental, against simulated runtimes only. Preserve the current main LocalFixture FIFO, supervisor event, loss/drain retirement receipts and advisory mask; the older competing capture module is not exposed. Keep offline event-v1, site correlation and optional artifact/SQLite features. The legacy workspace lockfile lacks the newer core optional dependencies: regenerate and independently review a unified lockfile before qualification. All preexisting main CI gates are retained and workspace tests added. No production listener, compiler parity, verified native execution or independent review claim. Remaining P0: authenticated endpoint lifecycle, bounded connection concurrency, token generation, absolute deadlines, session cleanup, host/guest identity and transport security.
