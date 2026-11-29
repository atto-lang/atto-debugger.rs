# atto-debug-event-v1 (draft offline profile)

The v1 TSV admission profile is additive; legacy `summarize` remains unchanged.
Use `atto-debugger summarize-v1 < capture.tsv`. The machine-readable column descriptor is [schema/event-v1.json](../schema/event-v1.json).

Each row contains twelve columns in descriptor order. IDs are nonempty ASCII alphanumeric, dot, dash or underscore, at most 128 bytes. Digests are lowercase SHA-256 spellings, not verified hashes. All ordinals are canonical unsigned decimal u64; "-" is the sole missing-probe sentinel. LF and CRLF are accepted, and the last line may omit the terminator. No blank records, arbitrary payloads or extra fields. Limits: 1 MiB and 10,000 records; reject the whole capture on error. One build digest must consistently name the same artifact, static manifest and probe map within a capture. Within each instance/boot, identity is immutable and sequence strictly increasing; a gap counts one interval, not a proven loss count. Boot changes and different instances separate actor incarnations.

## Companion identity contract

AttoIndex [FACTS_V1](https://github.com/atto-lang/atto-index.rs/blob/main/docs/FACTS_V1.md) qualifies site IDs by unit and requires exact manifest binding. AttoCoverage [compiler instrumentation](https://github.com/atto-lang/atto-coverage.rs/blob/main/docs/compiler-instrumentation.md) independently derives the lowered map and links static_manifest_sha256. The debugger uses a distinct diagnostic probe-map digest, not a coverage counter index. Future resolution must verify actual artifact/manifest/map bytes, use a compiler-issued mapping from ordinal to qualified semantic ID, and preserve unknown/unmapped states. Do not equate ordinals across maps, infer causal delivery from event names, or treat coverage counters as histories.

This draft implements syntactic and within-capture consistency only. No authentication, actual manifest loading, site resolution, runtime event production, transport or backend parity. A site observation means a declared numeric ordinal, not a successful join. Host parsing may allocate; no guest allocation or GC claim.

The bounded abstract reference model is `node formal/event_identity_model.mjs`. Actual Rust admission tests are in `tests/event_v1.rs`; the model alone does not qualify the implementation.

## Shared instrumentation alignment

[atto-common-source #121](https://github.com/atto-lang/atto-common-source/pull/121) defines a separate proposed core diagnostics/trace API. Its numeric phase identifiers classify operation categories, not compiler-issued per-site ordinals. The debugger must not interpret those phase IDs as source sites or equate a trace span with an actor lifecycle event. Share exact build and static-manifest identity where producers can establish it; retain a distinct diagnostic map. Disabled probes must branch before clock reads, allocation and I/O in a future runtime adapter. For a same-artifact experiment require dormant, active and dormant-again observations and explicit loss/cleanup receipts. Current admission is offline only; none of these compiler/runtime conditions is established by the parser.
