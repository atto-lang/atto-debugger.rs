# Canonical actor-trace v2 offline reference

The public shared lifecycle contract and checker are pinned from [atto-common-source commit ecbcf9f824c872d25017ccf9f6727a4a031e6381](https://github.com/atto-lang/atto-common-source/commit/ecbcf9f824c872d25017ccf9f6727a4a031e6381). These files are an independent offline reference, not an extension of the debugger TSV event schema or a Rust runtime integration.

The shared checker retains the distinction between admission, receive start, completion, CONTROL fencing, close and retirement. Do not infer those transitions from generic debugger event categories. The checker verifies supplied observations only; it does not authenticate them, prove physical quiescence, or establish native runtime parity.

Run `python3 tests/actor_trace_lifecycle_model.py` and `python3 -O tests/actor_trace_lifecycle_model.py`. The public upstream file blobs were verified and executed in [shared qualification](https://github.com/drone-mngr/atto-ci/actions/runs/46322830906) and the [four-compiler matrix](https://github.com/drone-mngr/atto-ci/actions/runs/46323086818). These receipts qualify the identical public reference files only; the private debugger tree and Rust integration have not been executed by that carrier.

Next: build a typed offline importer with provenance and exact-build identity preserved, rather than silently translating incomplete traces into certified lifecycle receipts.

## Concurrent receiver differential

Pinned common-source #189 adds the independent interval-order oracle for same-actor and cross-actor concurrency, critical locks, and two-generation retirement. Public reference qualification: https://github.com/drone-mngr/atto-ci/actions/runs/46323659691 (13,080 permutations and six invalid histories per normal/optimized run). It does not qualify native instrumentation or physical reclamation.
