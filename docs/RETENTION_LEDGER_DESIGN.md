# Proposed persistent retention accounting (design only)

Do not change schema v1 or migrate user databases in this PR. This proposal
extends the nonpersistent committed retention receipt in #5. PR #11 concerns
recorder saturation, not SQLite persistent accounting.

For each stream establish a migration baseline B = retained row count at the
chosen version boundary, I = committed post-baseline inserts, D = committed
post-baseline deletions, R = retained row count. Historic deletion counts are
unknown: neither sequence holes nor existing high-water marks establish them.

Inductive invariant over mathematical integers: B + I = R + D.
Initially I = D = 0 and B = R. An admitted batch of k new rows increments I
and R by k in the same transaction. A deletion of k actual rows decreases R
and increments D by k. A rejected or rolled-back transaction preserves the
entire previous committed state. Each of those transitions preserves equality.
This proof assumes exactly counted changes, atomic commits, independent
stream scope, and no outside mutations. Sequence watermarks remain separate;
pruning cannot lower them. Counts are not sequence ranges.

Proposed bounded counter policy: signed SQLite INTEGER counts with total
baseline + added <= 2^63-1, checked before increment; fail closed on exhaustion,
do not saturate or silently convert to REAL. Counter exhaustion policy and
migration behavior require review. The production schema would need a new
explicit version, validated migration inside one transaction, crash tests,
read-only compatibility rules, full unsigned sequence encoding, initial
ledger rows for newly created streams, invariant validation and a bounded
metadata strategy. No automatic migration or physical disk quota is proposed.

Run `python3 formal/retention_ledger_reference.py` and the optimized equivalent.
The synthetic schema deliberately uses small signed sequence values, not the
actual v1 schema. Actual local SQLite 3.46.1: 96 transaction cases plus one
synthetic counter boundary per mode (194 total). Scope, exact row counts,
conservation, watermark, rollback, integrity and foreign keys were checked.
The large-counter fixture is deliberately constructed, not billions of real
inserts. Tested script blob 8397075e8f816a131af017230d61519c5b7b9a92.
No Rust implementation, actual v1 migration, concurrent connections,
crash durability, or existing database modification is claimed.

## Symbolic proof obligations

`formal/retention-ledger-v1.smt2` uses QF_LIA over mathematical integers,
with the signed SQLite count ceiling and unsigned sequence ceiling explicit.
Locally executed against Z3 4.13.3.0 through the installed shared library:
seven UNSAT counterexample queries (initialization, guarded append, guarded
prune, prune bound, append bound, strict sequence fence, zero-row capacity
boundary) and three SAT negative controls (missing deletion accounting,
missing capacity guard, partial ledger update on rollback). Exact tested
Git blob 9ae3b50cb1b2e6682f51e92d62474faa6e532e78. The independent symbolic
proof workflow now checks the exact expected answer sequence. This is an
abstract transition argument, not a proof of actual Rust/SQLite transaction
atomicity, migration correctness, or bit-vector implementation equivalence.
The design remains non-implementing; no existing database is changed.

## Exact v1 schema migration reference

The synthetic `formal/retention_migration_reference.py` exercises an explicit
candidate migration using the actual v1 schema. It and two other checks pin the Git
blob of `src/schema.sql`: after a change, read them and update the pin in all three.
The blob was 186432decf17d4198ac01e8ad2c9224d23e9e144 until the event kinds `catch`,
`suspend` and `resume` were added; `tests/store.rs` checks that stores from before
still open and migrate. Under one immediate transaction it
checks the version and complete schema descriptors, creates a per-stream
ledger (instance, boot), initializes baseline counts from retained rows,
changes user_version to 2 and verifies foreign keys. No executescript call
occurs within the migration transaction. Reopening verifies that original
rows, unsigned sequence BLOBs, sparse ranges and the high watermark of an
empty stream survive. Synthetic failures after table creation, baseline
insertion and version assignment roll back every change. Repeat migration
and an unexpected schema are rejected. This is only a reference exercise,
not a schema v2 release or a production migration API.

Executed locally with SQLite 3.46.1, normal and optimized Python, 10 cases
per mode (20 total); exact test blob 7d5d6e256bbbbd1f5f81d2bc7c0ba5e9b0639da8.
The error injections exercise exception rollback, not process termination,
power loss, competing writers, or Rust integration. Only disposable
databases were modified. Before production migration, establish bounded
admission, consistency of existing rows with watermarks, new-stream
registration, validated schema v2, concrete ledger updates, and explicit
user/operator migration policy. Hosted execution remains pending.

## Explicit Rust implementation candidate

Version 1 remains the default for newly created databases. Existing v1
databases never migrate automatically. `Store::migrate_retention_ledger()`
explicitly migrates an already-open application-owned store under one immediate
transaction, validates v1 schema, row quotas, foreign keys and event/watermark
consistency, then creates v2 accounting and verifies its schema and conservation
before commit. Version 2 is supported by writable and read-only open; v2 opens
validate row quotas and ledger consistency. `retention_accounting` returns
baseline, added, removed and actual retained count in one read snapshot.

The candidate SQL creates one ledger row per new stream, and uses AFTER INSERT
and AFTER DELETE triggers on event rows to account for the exact changed rows.
Counter guard failure aborts the statement, and the Store's enclosing transaction
rolls back on error. No direct SQL writes or older application versions are
supported during migration or later use; stop other versions before migration.
External mutation, INSERT OR REPLACE, direct UPDATE of events, database
authenticity, physical disk limits and power-loss durability are not certified.
Existing v1 databases remain unchanged unless explicitly migrated.

Local SQLite 3.46.1 reference executed 17 cases each in normal and optimized
Python, 34 total. Tested v1 schema blob 186432decf17d4198ac01e8ad2c9224d23e9e144
and new SQL blob 03345da3ab2bfe58c70da0a4e71a103c6b2c007b. Tests cover existing/new
streams, exact unsigned row deletion, conservation, rollback and guarded counter
exhaustion. This is direct SQL evidence, not executed Rust. The newly added Rust
integration tests require hosted qualification; migration is explicit and no
actual user database has been modified. This section supersedes the earlier
design-only implementation status, not its stated evidence limitations.

The directly executed SQL trigger harness is `formal/retention_ledger_sql_check.py` (blob 655a9b78b48d9fe04cbb26e0b18722c3b0f334c9), also run in optimized Python. Bound ledger rows before foreign-key and conservation scans; the cross-capture Rust negative exercises transaction rollback of a newly registered stream before an existing stream replay fails. Rust tests are not yet executed.

## Abrupt process exit after migration

The exact v1 schema and v2 trigger SQL were exercised on disposable databases
under both DELETE and WAL journal modes, synchronous FULL. Six interruption
points per mode cover new stream registration, its first event, existing
stream watermark change, its next event, prefix deletion, and postcommit.
The child exits immediately without connection cleanup. All precommit cases
must restore every table byte-value snapshot; postcommit checks compare
ledger counts, exact event ordinals and high watermarks. Every reopening
checks integrity, foreign keys, stream ledger coverage and conservation.

SQLite 3.46.1: 12 normal + 12 optimized Python cases passed. Exact executed
script blob 1e1573df982db084a20aaeaf2c1fc508d4b8c7e8; schema and ledger blobs
are verified by the harness itself. This tests post-migration SQL process
interruption, not actual Rust execution, power loss or interruption of
migration DDL. No existing database was modified.

## Migration DDL process interruption

The exact six migration SQL statements are executed individually inside
one immediate transaction, with abrupt process exit after each statement
and after COMMIT. Both DELETE and WAL, synchronous FULL, are exercised.
All six precommit interruption points must restore the original v1 schema,
version, and every original row; postcommit must expose the complete v2
schema and correct initial ledger. Empty-stream and maximum unsigned
watermarks remain unchanged. Integrity and foreign keys checked on reopen.
Actual SQLite 3.46.1 local execution: 14/14 normal and 14/14 optimized
Python cases passed. Exact harness Git blob
0cab14d9f47f35f4ed4c559a5d34a192f8a38e68.
This is direct SQL process-exit evidence, not the Rust adapter, arbitrary
power-failure guarantees, or concurrent migration qualification.
Only disposable databases were modified.
