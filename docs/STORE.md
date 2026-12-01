# Local SQLite store (draft)
Opt in with `cargo test --features sqlite-store`; the default Rust build stays dependency-free. This uses the same rusqlite 0.32 bundled SQLite convention as AttoIndex. Host-only; not a guest runtime dependency.

`Store::open` accepts an application-owned local database, not an arbitrary uploaded SQLite file. Version 0 must be empty; schema v1 is initialized transactionally. Unknown schema versions reject. Database file authenticity and migrations are not implemented.

A bounded v1 capture is parsed once, with the same parser as the summary API. In a single immediate transaction, the store binds build to artifact/static-manifest/probe-map, binds instance/boot to build, and appends strictly increasing local sequences. A duplicate or conflicting event rejects the entire capture; there is no silent overwrite, gap backfill or deduplication. Failure rolls back earlier inserts and sequence updates. Big-endian eight-byte BLOBs preserve the full unsigned 64-bit domain and numeric ordering, including values above signed SQLite INTEGER range.

Timeline queries use exact instance, boot, actor and incarnation, a mandatory limit of 1..1000, and an exclusive sequence cursor. This is local observed order, not cross-stream time or causal order. The public API returns typed host rows, not arbitrary SQL. Returned site ordinals remain unresolved, provenance unverified and completeness unknown. A disk-byte cap, retention, schema fingerprint, verified artifact joins, web/MCP adapters and backend qualification are future work. Capture summary counts are per input, not lifetime totals.

`cargo test --features sqlite-store` and release equivalent exercise the actual Rust adapter. No compiled results are claimed until CI executes. The schema and model do not establish concrete runtime correctness.

## Offline CLI

`cargo run --features sqlite-store -- ingest-v1 events.sqlite < capture.tsv`

`cargo run --features sqlite-store -- timeline events.sqlite i b a 0 - 100`

Timeline uses a read-only connection; it cannot create the database. The cursor is exclusive, including the maximum u64 terminal case. The command emits bounded TSV with explicit evidence limitations. The independent Python schema exercise (`python3 formal/sqlite_store_reference.py`) tests persistence, ordering, pagination, constraints and rollback; it does not execute the Rust adapter.

## Logical event quota

Each ingest reserves the SQLite writer before counting stored events (bounded at limit+1) and keeps that reservation until commit or rollback. Default cap 100,000 events; API may request a stricter cap. Rejection makes no partial writes. This bounds logical rows, not SQLite file size, journal space or existing externally modified databases. No retention/deletion policy yet. Timeline selector IDs use the same grammar as event admission. The finite model checks transaction admission and rollback with three mutations; compiled tests remain required.
