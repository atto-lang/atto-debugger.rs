> **AI agent instructions:** Follow the [organization AGENTS.md](https://github.com/atto-lang/.github/blob/main/AGENTS.md) and [AOT/zero-GC policy](https://github.com/atto-lang/.github/blob/main/docs/AOT_ZERO_GC_DYNAMISM_POLICY.md).

# AttoDebugger

Distributed actor-aware diagnostics for AttoLang. Companion to [AttoIndex](https://github.com/atto-lang/atto-index.rs) (static facts) and [AttoCoverage](https://github.com/atto-lang/atto-coverage.rs) (test evidence).

**Status: initial design; no production runtime attachment or compiler integration yet.**

## Goals

- Rust-first shared diagnostic core, CLI, local web console and typed read-only MCP.
- Inspect supervisor trees, actor lifecycles, mailbox pressure, message causality, cancellation, failures, restarts, and scheduling delays across explicitly enrolled runtime instances.
- Resolve compiler-emitted semantic IDs using the exact build and static manifest. Coverage counters are not event histories. Missing/lost events remain unknown.
- Enable precompiled tracing/logging at runtime without rebuilding a diagnostic-enabled executable. Preserve full sealed guest AOT, zero guest tracing-GC, ownership and actor isolation.
- Multi-instance observation with independently authorized, time-limited, resource-bounded diagnostic sessions. Canary cohorts limit diagnostic overhead to approved requests/actors; use synthetic traffic first.
- Keep production application behavior unchanged. No remote guest eval, arbitrary code injection, process memory modification, unrestricted object inspection, or guest JIT fallback.

## Architecture

CLI / local web / MCP → shared host query core → diagnostic event store → exact-build joins to AttoIndex and AttoCoverage.

A future opt-in runtime integration exports bounded, typed events through authenticated diagnostic infrastructure. No default listener, discovery by network scanning, implicit attach, or unauthenticated fallback. Prefer existing managed telemetry infrastructure for transport. Production is read-only by default; operator-approved changes to predefined diagnostic settings are distinct from query access. MCP and web are not remote execution surfaces.

Strict sealed AOT uses compiler-emitted probes and enable masks. A separate host-side optional JIT may optimize analytics over already exported events; it does not generate code inside a running guest. Debug-off builds must have no debugger linkage/probe storage, and enabled-but-inactive overhead must be measured. No blanket process zero-GC claim for managed hosts.

## Acceptance gates (proposed)

1. Exact compiler/build/semantic map identity; stable instance and boot identity; actor incarnation and event sequencing; explicit loss.
2. Actor/supervisor events reflect actual state transitions, not merely attempted actions.
3. Bounded event recording without guest allocation, exceptions, suspension, unbounded waits, or per-event I/O.
4. Diagnostic enablement has no guest functional effects, respects privacy, quotas and expiry, and never blocks CONTROL delivery.
5. Authorized fleet and canary observation with explicit instance outcomes, mixed-build compatibility checks and safe expiry; no claim of distributed atomic activation.
6. Offline and read-only queries with bounded input/output; redaction at the source; no arbitrary expression evaluation or raw payload capture.
7. Real compiler-native differential tests, independent instrumentation inspection, failure/cancellation/overload tests, and formal models with explicit assumptions.
8. No claims of implementation, backend parity or production readiness until actual evidence exists.

## Repository layout

See [architecture and qualification](docs/architecture.md). The offline CLI delegates to the shared Rust library; synthetic fixtures and independent reference models live in `tests/fixtures/` and `formal/`.
