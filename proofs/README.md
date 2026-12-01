# Offline evidence classification

| Artifact | Scope | Limitation |
| --- | --- | --- |
| formal/summary_model.mjs | Exhaustive bounded abstract aggregation | Not compiled Rust or an unbounded proof |
| tests/summary_differential.rs | Rust implementation vs grouped oracle over the same finite domain | Requires executed Cargo tests; not guest-runtime evidence |
| tests/offline_cli.rs | Public library vs CLI behavior on synthetic fixtures | No authenticated provenance |
| tests/*_model.rs | Bounded scheduler/activation/ownership models | Not concrete runtime implementation |

The finite domain is two boot IDs, three ordinals (0, 1, 3), two incarnations, and nonempty sequences of length at most four: 12 + 144 + 1728 + 20736 = 22620. This does not include arbitrary input strings or all event kinds. Evidence must identify the executed commit/tree, toolchain, actual jobs and observed outcomes; zero-job or skipped CI is not executed evidence. No backend receives a qualification claim from these artifacts alone.

`formal/event_identity_model.mjs` compares stream/build identity and gap aggregation against an independently grouped oracle in 14,424 cases (up to three events). Four intentional defects must be detected: map mismatch, boot/build change, non-increasing sequence, and suppressed gap counting. This models a finite subset, not Rust execution.

`formal/sqlite_store_reference.py` exercises the SQLite schema directly, including persistence, unsigned sequence ordering, pagination, and constraint-triggered rollback. It is not evidence of Rust adapter execution.

`formal/store_quota_model.mjs` checks the bounded sequential transaction quota with three intentional defects; it does not prove SQLite locking or Rust execution.
