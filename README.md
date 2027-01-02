> **AI agent instructions:** Follow the [organization AGENTS.md](https://github.com/atto-lang/.github/blob/main/AGENTS.md) and [AOT/zero-GC policy](https://github.com/atto-lang/.github/blob/main/docs/AOT_ZERO_GC_DYNAMISM_POLICY.md).

# AttoDebugger

Distributed actor-aware diagnostics for AttoLang. Companion to [AttoIndex](https://github.com/atto-lang/atto-index.rs) (static facts) and [AttoCoverage](https://github.com/atto-lang/atto-coverage.rs) (test evidence).

**Status:** a live-attach agent, the `atto-debug` CLI (attach, launch, fleet), a local web console and an MCP server are experimental candidates intended for a simulated runtime (`atto-debug demo-target`). `atto-llvm --emit-debug-probes` builds emit real line sites, so you can set breakpoints in a running native program; the other compilers do not emit sites yet. See [live debugging](docs/LIVE_DEBUGGING.md).

What works with compiled programs today: native programs with general actors, from atto-source.llvm and atto-source.cranelift, can record what their actors did. `atto-debugger actors` and `atto-debugger actor-timeline` read the recording. See [actor events](docs/NATIVE_ACTOR_EVENTS.md).

```bash
cargo build --workspace
target/debug/atto-debug demo-target --listen tcp:127.0.0.1:7420 &
target/debug/atto-debug attach tcp:127.0.0.1:7420     # then: sites, trace, log, boundaries on, jit on, follow
```

## Running the tests

Rust tests need a Rust 1.82 or newer toolchain. They build and spawn the `atto-debugger` and `atto-debug` executables and bind loopback TCP ports; they do not contact any other host.

```bash
cargo test --workspace                                  # all crates, default features
cargo test --all-features                               # core with artifact-binding and sqlite-store
cargo clippy --workspace --all-targets -- -D warnings
```

`sqlite-store` builds bundled SQLite, so it needs a C compiler. CI also repeats `cargo test` in `--release`.

The independent reference models next to the Rust tests are run directly:

```bash
node formal/summary_model.mjs                    # formal/*.mjs need Node 22 or newer
python3 tests/actor_trace_lifecycle_model.py     # python3 only, no packages; CI repeats each with -O
bash formal/run_native_probe_reference.sh        # needs bash, gcc, clang and nm
z3 -smt2 formal/diagnostic-accounting-v1.smt2    # formal/*.smt2 need z3
```

The web console checks live in [`tests/e2e-web/`](tests/e2e-web/README.md) and need Node and Playwright browsers (`npm ci && npm run install:browsers && npm test`).

[`.github/workflows/ci.yml`](.github/workflows/ci.yml) lists every command that gates a change, including each model and check not named above; the two `diagnostic-*` workflows run the z3 obligations. A skipped or zero-step run is not executed evidence.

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

Strict sealed AOT uses compiler-emitted probes and enable masks. Runtime "inserted code" means verified, read-only probe programs (predicates and log templates over declared site fields). The agent parses and checks them, runs them in a bytecode interpreter, and can switch them to a compiled closure tier with the `jit` switch. They are not guest code and cannot change guest state. Behavior changes are reserved for signed, precompiled patch modules (design only). See the [tiers](docs/LIVE_DEBUGGING.md#inserting-code-without-breaking-sealed-aot). Debug-off builds must have no debugger linkage/probe storage, and enabled-but-inactive overhead must be measured. No blanket process zero-GC claim for managed hosts.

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


## Live-attach draft reconciliation

The agent, ADP protocol and CLI workspace are experimental, against simulated runtimes only. Preserve the current main LocalFixture FIFO, supervisor event, loss/drain retirement receipts and advisory mask; the older competing capture module is not exposed. Keep offline event-v1, site correlation and optional artifact/SQLite features. The legacy workspace lockfile lacks the newer core optional dependencies: regenerate and independently review a unified lockfile before qualification. All preexisting main CI gates are retained and workspace tests added. No production listener, compiler parity, verified native execution or independent review claim. Remaining P0: authenticated endpoint lifecycle, bounded connection concurrency, token generation, absolute deadlines, session cleanup, host/guest identity and transport security.

## Repository interfaces

`src/` is the reusable core; `cli/` contains the existing live and offline frontends, `agent/` and `proto/` are workspace crates, and `mcp/` and `web/` contain the existing CLI-linked interface modules. `formal/` and `tests/` retain their existing evidence. `.atto.cli.toml` describes the experimental live executable using the current launcher manifest shape; `.atto.mcp.toml` is a draft inventory only. Neither manifest certifies distribution or runtime support. The existing `atto-debugger` offline executable remains available.

## CLI contract

The v1 inventory distinguishes `atto debugger` (capture-analysis extension, executable `atto-debugger`, explicit override `ATTO_DEBUGGER_CLI` per launcher README) from `atto debug` (separate proposed launcher integration). Existing experimental standalone `atto-debug` attach/launch/fleet and simulated target examples do not prove launcher registration or compiler probe support. Keep capture analysis and live debugging distinct; arguments and structured streams are component-owned.

### Specification and qualification

Candidate v1 sources: [commands](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/commands-v1.md), [dispatch](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/dispatch-v1.md), [manifest/distribution](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/cli-manifest-v1.md), [Rust repository layout](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/repository-layout-v1.md), [conformance](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/conformance-v1.md). These are contract requirements, not release evidence. The component owns its parser; generic dispatch preserves native arguments and structured stdout. Managed installation requires a reviewed exact-version catalog, verified artifacts and qualified direct/launcher operation tests; layout/help alone is not qualification. Record unsupported and not-executed cases explicitly.


<!-- atto-cli-bootstrap:begin -->

## AttoLang CLI component

AttoLang debugger and execution capture analysis.

### Responsibilities

Analyze saved execution captures and diagnostic evidence.

### Command-line interface

Target launcher interface:

```bash
atto debugger --help
```

Command availability depends on implementation,
launcher registration and release qualification.

### Architecture requirements

- All user-facing executables must be written in Rust.
- Use flags-2-env for command-line argument parsing.
- Maintain a versioned .cli-flags.toml.
- Use atto-cli-core.rs for shared CLI infrastructure.
- Support independent installation and versioning.
- Support delegation from the canonical atto launcher.
- Preserve argument ordering, boundaries and exit codes.
- Do not require Python for CLI execution.
- Preserve explicit error handling.
- Reject unsupported operations instead of silently succeeding.

### Installation and distribution

Qualified components should support:

- Atto managed component catalogs.
- Versioned HTTPS release archives.
- Homebrew, where an approved package exists.
- Local Rust source builds.

Installation instructions must distinguish available
release channels from planned distribution methods.

### Testing and conformance

Maintain appropriate:

- Rust unit tests.
- Integration tests.
- CLI argument parsing tests.
- Positive and negative acceptance tests.
- Property-based tests.
- Direct executable conformance tests.
- Launcher-mediated conformance tests.
- Cross-backend equivalence tests.
- Formal models and verification where applicable.

Tests must distinguish:

- PASSED
- FAILED
- UNSUPPORTED
- NOT_EXECUTED
- INCONCLUSIVE

A source-only check, skipped test or zero-step CI
workflow does not establish executable conformance.

### Repository metadata

| Property | Desired value |
| --- | --- |
| Repository | atto-lang/atto-debugger.rs |
| Language | Rust |
| Category | debugging |
| Homepage | https://atto-lang.github.io |
| Topics | atto-lang, rust, cli, developer-tools, debugging |

### Related repositories

- [AttoLang](https://github.com/atto-lang)
- [atto-cli](https://github.com/atto-lang/atto-cli)
- [atto-cli-core.rs](https://github.com/atto-lang/atto-cli-core.rs)
- [atto-spec](https://github.com/atto-lang/atto-spec)
- [atto-cli-spec.md](https://github.com/atto-lang/atto-cli-spec.md)
- [atto-cli-conformance](https://github.com/atto-lang/atto-cli-conformance)
- [atto-platform-conformance](https://github.com/atto-lang/atto-platform-conformance)
- [atto-tooling-conformance](https://github.com/atto-lang/atto-tooling-conformance)
- [atto-formal-verification](https://github.com/atto-lang/atto-formal-verification)
- [flags-2-env](https://github.com/flags-2-env/flags-2-env)

### Implementation status

Consult the repository implementation, exact-commit
test evidence and qualified release catalog.

This documentation does not independently establish
feature availability or backend parity.

<!-- atto-cli-bootstrap:end -->
