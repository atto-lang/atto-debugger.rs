# Local SQLite store (draft)
Opt in with `cargo test --features sqlite-store`; the default Rust build stays dependency-free. This uses the same rusqlite 0.32 bundled SQLite convention as AttoIndex. Host-only; not a guest runtime dependency.

`Store::open` accepts an application-owned local database, not an arbitrary uploaded SQLite file. Version 0 must be empty; schema v1 is initialized transactionally. Unknown schema versions reject. Database file authenticity and migrations are not implemented.

A bounded v1 capture is parsed once, with the same parser as the summary API. In a single immediate transaction, the store binds build to artifact/static-manifest/probe-map, binds instance/boot to build, and appends strictly increasing local sequences. A duplicate or conflicting event rejects the entire capture; there is no silent overwrite, gap backfill or deduplication. Failure rolls back earlier inserts and sequence updates. Big-endian eight-byte BLOBs preserve the full unsigned 64-bit domain and numeric ordering, including values above signed SQLite INTEGER range.

Timeline queries use exact instance, boot, actor and incarnation, a mandatory limit of 1..1000, and an exclusive sequence cursor. This is local observed order, not cross-stream time or causal order. The public API returns typed host rows, not arbitrary SQL. Returned site ordinals remain unresolved, provenance unverified and completeness unknown. A cumulative database size cap, retention, schema fingerprint, verified artifact joins, CLI/web/MCP adapters and backend qualification are future work. Capture summary counts are per input, not lifetime totals.

`cargo test --features sqlite-store` and release equivalent exercise the actual Rust adapter. No compiled results are claimed until CI executes. The schema and model do not establish concrete runtime correctness.

## Offline CLI

`cargo run --features sqlite-store -- ingest-v1 events.sqlite < capture.tsv`

`cargo run --features sqlite-store -- timeline events.sqlite i b a 0 - 100`

Timeline uses a read-only connection; it cannot create the database. The cursor is exclusive, including the maximum u64 terminal case. The command emits bounded TSV with explicit evidence limitations. The independent Python schema exercise (`python3 formal/sqlite_store_reference.py`) tests persistence, ordering, pagination, constraints and rollback; it does not execute the Rust adapter.

## Bounded cursor work
The timeline uses separate first-page and exclusive cursor SQL statements. Both require the existing events_actor index; the cursor uses an ordered range seek on the full instance/boot/actor/incarnation key. There is no OR predicate disabling the sequence range. The SQL regression harness `python3 formal/store_timeline_check.py` (also with -O) reads the schema and query constants directly. The schema blob 186432decf17d4198ac01e8ad2c9224d23e9e144 and candidate query texts were exercised with Python SQLite 3.46.1: 1,944 boundary/isolation comparisons per mode and a 100,001-row sparse actor stream; old query 400,558 SQLite VM instructions, new query 32, identical result. These counts are specific to that SQLite version and dataset, not a general latency claim. The committed harness uses a broad 1,000-instruction cursor bound, not an exact optimizer-dependent count. Rust adapter compilation, bundled SQLite qualification and production runtime execution remain pending. The store is still cumulative and does not have a retention cap.

## Abrupt process termination checks
Run `python3 formal/store_crash_check.py` (also with -O). Actual local SQLite 3.46.1 execution used schema Git blob 186432decf17d4198ac01e8ad2c9224d23e9e144, synchronous FULL and DELETE/WAL journal modes. Twelve subprocess exit cases per Python mode cover five precommit interruption points and a postcommit exit in each journal mode. Precommit recovery must return the exact original tables; postcommit recovery checks counts and both stream watermarks. All cases check database and foreign-key integrity. Both executions passed. This exercises a synthetic multi-table transaction directly through SQLite; it does not run the Rust adapter, prove power-failure durability, or establish production runtime qualification. The offline store still requires a cumulative retention policy; do not delete stream watermarks merely to reclaim event rows.

Reconciliation preserves the foundation read-only connection and CLI, plus the explicitly indexed first-page and exclusive cursor queries, the independent foundation reference model, and both CI profiles.
