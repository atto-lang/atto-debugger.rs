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
