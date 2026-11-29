# Debugger cross-backend integration inventory

Proposed dependency alignment, not support certification. Shared semantic IDs and compiler-native site inventories must join by exact executable/build identity; coverage counters are not debugger histories. An inactive probe should not perform clocks, allocation or I/O. No JIT is necessary for sealed guest AOT. Actual runtime and authorization remain separate from offline launch intent. Avoid duplicating the existing instrumentation candidates.

| Candidate | Relevant work | Integration obligation |
| --- | --- | --- |
| [atto-common-source #121](https://github.com/atto-lang/atto-common-source/pull/121) | Shared instrumentation / tracing proposal | Reconcile stable semantic IDs, typed diagnostic categories, scope, version and exact-build joins. |
| [atto-source.rs #897](https://github.com/atto-lang/atto-source.rs/pull/897) | Compiler-native coverage counters | Keep coverage counters separate from debugger event histories; share verified site identities where applicable. |
| [atto-source.rs #531](https://github.com/atto-lang/atto-source.rs/pull/531) | Backend-owned performance hooks and source trace sites | Reconcile disabled branch-before-clock and allocation-free host path; actual typed lowering pending. |
| [atto-source.rs #456](https://github.com/atto-lang/atto-source.rs/pull/456) | Independent source-ID verification | Require exact emitted site identity evidence. |
| [atto-source.llvm #1196](https://github.com/atto-lang/atto-source.llvm/pull/1196) | Native probe-plan and retained-site verification | Extend independently checked inventory to diagnostic sites; no debugger backend claim. |
| [atto-source.forge #419](https://github.com/atto-lang/atto-source.forge/pull/419) | Scheduler coverage and once-only publication | Keep repeatable observations distinct from once-only semantic receipts. |
| [atto-coverage.rs #21](https://github.com/atto-lang/atto-coverage.rs/pull/21) | Bounded actor snapshot aggregation | Keep snapshot ownership and quiescence separate from debugger session lifetime. |
| [atto-cli #39](https://github.com/atto-lang/atto-cli/pull/39) | CLI extension dispatch | Debugger launch flags belong to the trusted launch path, not the coverage extension. |

For Java/Graal, LLVM, Forge, Rust, .NET, JS and Wasm independently require: stripped artifact inspection; same-artifact dormant/active/disabled-again guest differential; known semantic sites; real actor/CONTROL progress and cleanup under full observation buffers; explicit drop accounting; no guest JIT fallback; measured inactive overhead; target-specific allocation/GC evidence. Browser/Wasm use host mediation where supported; unsupported profiles report unsupported. Managed host GC is not guest GC. Every backend remains NOT_VERIFIED for this debugger contract. These related candidates were inspected at metadata level on 2026-11-29; full diff review and executed exact-head evidence remain necessary.
