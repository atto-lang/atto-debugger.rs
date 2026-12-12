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

## Declared site correlation reference

The offline `DeclaredSiteMap` library accepts a bounded caller-provided mapping of probe ordinal to (unit, local site ID). All four declared build identity dimensions must match before lookup; absent ordinals and unmapped ordinals remain separate. Duplicate probe ordinals reject, and multiple probes may refer to one semantic site. Unit and local ID are stored separately, without inferring source positions or collapsing same-name keys across units. Limits are provisional (10,000 entries; 512 bytes per key component). The local site ID follows the optional `<fn>/site/<ordinal>` profile in AttoIndex FACTS_V1; this is not a producer manifest parser or shared ABI decision. Candidate matches are not verified site joins: actual manifest/map byte hashing, index membership, compiler provenance and producer completeness are outstanding. Coverage counter ordinals remain separate. No runtime or network capability is added.

Forge #419 is now merged; that scheduler coverage work is a candidate dependency, not debugger qualification. LLVM #1192 targets main but remains without independent review. All compiler-native debugger conformance cells remain unverified.

## Offline byte-matched map (experimental)

The optional `artifact-binding` feature uses SHA-256 (same sha2 0.10 dependency family as AttoIndex and AttoCoverage). `ByteMatchedSiteMap::from_bytes` checks supplied artifact, manifest and map bytes against their declared digests before parsing map rows from the checked bytes. The provisional map format is UTF-8 TSV: header `atto-debug-probe-map-v0`, then probe ordinal, unit, local site ID. Input limits: 64 MiB artifact, 16 MiB manifest, 1 MiB map, 10,000 rows, 512 bytes per key component. No file access or transport. The build identifier remains declared; no compiler signature, proof of execution, source membership, authenticated provenance, or release certification. An independently executed Python reference exercise checked eight combinations of modified/unmodified inputs (seven rejected), the SHA-256 abc known-answer vector, and six malformed-map cases. Rust tests are configured for debug and release all-features CI; actual compiled execution is pending. The format and budgets are provisional, not a normative producer contract.

## Static manifest is not a site receipt

AttoIndex `src/coverage.rs::manifest` hashes unit identity tuples (source digest, compiler/version/Git, schema and outcome); it does not hash site records. The separate PR snapshot algorithm includes fact receipts. Do not equate raw-byte matching of the debugger's provisional manifest input with proof of membership in an AttoIndex snapshot. Before a membership claim, pin the exact index fact receipts or a new canonical site-inventory receipt, derive the site records from the corresponding validated facts, and perform the membership lookup against that same immutable snapshot. Do not use a caller-supplied key list as evidence. The unit-path validator now follows the existing AttoIndex workspace-relative identity rule, not filesystem resolution.

The synthetic `formal/manifest_membership_reference.py` compares all 256 pairs of inventories over four possible sites. 240 distinct-inventory pairs share the same unit identity digest; 256 directed missing-site opportunities arise if membership is transferred between those inventories. A separate synthetic site receipt distinguishes the 16 inventories in this finite experiment. Independent Python execution reproduced the counts; it is not execution of AttoIndex, proof of collision resistance, or a verified producer contract. No new membership-certified outcome is exposed.

## Pinned index membership integration candidate

AttoIndex PR #34 (`dependency_store::site_membership`) now proposes the local read-snapshot query with expected static-manifest, exact stored fact inventory and configuration digests. It validates the canonical unit-qualified key and checks that the accepted unit and non-rejected owner contain the explicit site. Unknown membership is false, pin mismatch is an error. This is trusted local declared index membership only. The debugger still needs a producer-bound fact/configuration receipt and an adapter to call this API; never let an arbitrary caller assert membership. `formal/site_snapshot_pin_model.mjs` enumerates 4,096 synthetic cases (32 present, 32 absent, 4,032 rejected), detecting omission of any of the three pins. This is a finite abstract check, not compiled Rust, a database snapshot isolation proof or compiler-runtime qualification.

## Byte-matched pinned lookup request (draft v1)

The additive probe map v1 header has six TSV fields: `atto-debug-probe-map-v1`, build, artifact, static manifest, fact inventory and configuration SHA-256. Existing ordinal/unit/site rows follow. The first three digests must match the observed identity and the supplied artifact and canonical manifest bytes where applicable; the last two must be lowercase SHA-256 spellings. The whole map must match its declared SHA-256 before parsing. `index_lookup` returns an explicit no-ordinal, unmapped, missing-snapshot-pins or typed request outcome. A request supplies the five arguments required by AttoIndex #34 `site_membership`; it is not a membership result. A self-consistent replacement declaration remains untrusted. No index database is opened, and no cross-repository dependency, transport, guest instrumentation or provenance claim is introduced. The v0 format remains compatible. The v1 encoding is provisional until compiler and index producers agree.

## Local two-crate integration fixture

AttoIndex #34 now adds `capture_site_snapshot`, exporting the canonical manifest bytes and all three pins in a single read snapshot without changing the manifest hash profile. The debugger fixture `formal/index_join_fixture.rs` calls that API, builds a synthetic byte-matched v1 map, and calls the actual index membership API for present, absent and stale snapshot cases. It does not run a guest executable.

Run from already provisioned local checkouts with a populated Cargo cache:

```sh
python3 formal/run_index_join.py --index /local/atto-index.rs --index-sha INDEX_FULL_SHA --debugger /local/atto-debugger.rs --debugger-sha DEBUGGER_FULL_SHA
```

The runner checks clean local Git heads, uses local Cargo path dependencies in a temporary project, and requests debug/release offline Cargo tests. It does not obtain checkouts or transfer source. Offline Cargo is not a sandbox for dependency build scripts; use trusted checkouts and a controlled environment. A missing toolchain or dependency cache is NOT_EXECUTED, not success. The fixture has been authored but not compiled. Separate local Python SQLite 3.46.1 synthetic-table tests exercised the membership SQL predicate and abstract pin gate over 4,096 cases (32 present, 32 absent, 4,032 mismatched), not the production Rust adapter or the complete index schema. No compiler producer or backend is qualified.

## Native diagnostic gate reference

`bash formal/run_native_probe_reference.sh` compiles the standalone C reference with GCC and Clang at O0/O2, with stripped and dynamically enabled profiles. On the exact locally executed source Git blob `9c6bad5c2bc3642040d1f9e588e7040de849859f`, GCC 14.2 and Clang 17 produced 8/8 successful baseline configurations; all 12 intentionally defective builds failed the expected checks. Dynamic runs preserve a scalar result of 32896, 257 turns, 16 synthetic cleanup receipts, retain 8 events and count 249 drops; disabled phases do not increase sampling or loss counters. Four stripped binaries had no `diagnostic_state` or `diagnostic_probe` symbols in `nm` output. This is a single-thread synthetic C reference with no guest actors, actual resource reclamation, clock/allocation measurements, compiler-generated probes or full binary absence proof. The CI runner has been authored; its hosted execution is pending. Require actual Atto compiler-produced artifacts and target-specific evidence before assigning any backend support.

## Shared hook ABI (atto.tool-hooks.v1)

The compiler side of this tool now follows one cross-backend contract: [atto-common-source `docs/TOOL_HOOKS_V1.md`](https://github.com/atto-lang/atto-common-source/blob/main/docs/TOOL_HOOKS_V1.md), with its machine-readable form `contracts/v1/tool-hooks-v1.json` (merged in atto-common-source #319 and #323). The contract fixes:

- **Site identity:** the compiler-issued checked-body keys are canonical: function `<qname>/<arity>`, statement `<fn>/site/<n>`, guard `<fn>/g<n>`. Hooks with no static entity use the synthetic `<fn>/coverage/<n>`. The hashed `function_id` and `probe_id` are derived from these keys.
- **Hooks this tool requires:** see the catalogue's `required_for` column. A backend claims L2 for this tool only if every required hook is `supported` in its `attoc --instrument-capabilities` manifest.
- **Lowering modes:** `aot`, `aot_dormant` (runtime enable mask) and `jit`, with identical keys and semantics in every mode. Sealed AOT never needs a JIT.
- **Invariants I1–I8:** byte-identical erasure when off, no semantic change, a clock-free and allocation-free disabled path, bounded drop-and-count storage, no new identities at run time, and fail closed.

This repository's payload format, documented above, stays this tool's own. The contract decides only which hooks exist, how their sites are named, and how a compiler lowers them. `tools/atto-hooks-conform` in atto-common-source checks a backend's manifest and maps (L1/L2). L3 needs executed corpus receipts.

Backend status as of 2026-12-11: atto-source.rs declares this tool `L0` (unsupported). No backend has claimed it yet.
