# AttoDebugger layout and boundaries

Align with the companion AttoIndex and AttoCoverage Rust tools, without copying their storage schemas or introducing runtime dependencies prematurely.

| Path | Responsibility |
| --- | --- |
| src/lib.rs | Shared offline analysis API |
| src/main.rs | CLI formatting and exit codes only |
| src/summary.rs | Bounded observed-event summaries |
| src/guest_receipt.rs | Structural fixture comparison |
| src/thread_trace.rs | Structural observed interval comparison |
| tests/ | Cargo unit/integration and existing abstract scheduler models |
| tests/fixtures/ | Synthetic inputs and expected CLI output |
| formal/ | Independent executable reference models |
| docs/ | Contracts, roadmap, evidence limitations |
| proofs/ | Evidence classification and future independently checked proof artifacts |
| tools/ | Reserved for reproducible fixture/evidence utilities |
| web/ | Reserved for a separate local read-only workbench; no server implemented |

Future static joins require exact compiler build/map identity. Coverage counters are not histories. Every output must preserve unknown provenance/completeness; do not promote fixture agreement to runtime parity. The offline core remains dependency-free; host allocations here do not imply guest allocations. Any future compiler instrumentation must independently qualify sealed AOT and zero guest tracing-GC.

## Qualification
Run cargo test and cargo test --release, plus node formal/summary_model.mjs. The finite model enumerates nonempty sequences of up to four events drawn from two boots, three ordinal values and two actor incarnations. It compares stream/actor/gap aggregation against a grouped oracle. It is deliberately not a Rust differential test. Cargo integration tests compare the real CLI and library using the same checked-in fixture.

The Rust differential integration test exhausts the same finite domain against the actual library; see [evidence classification](../proofs/README.md). No claim of passing Rust execution is made until CI or an exact-tree local run succeeds.

The additive [event v1 admission profile](EVENT_V1.md) lives in `src/event_v1.rs` and `schema/event-v1.json`. No actual companion-site join is implemented.

The optional host-only SQLite persistence layer is described in [STORE.md](STORE.md). The default core remains dependency-free.
