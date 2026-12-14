# AttoTracer and deterministic replay (draft proposal)

Status: **design note; no AttoTracer component exists yet.** This document
names the component, its boundary against AttoDebugger, and the smallest
replay contract worth building first.

## Why a separate tracer

AttoDebugger (this repo) answers *observational* questions: what happened,
per instance/boot/incarnation, with explicit loss. Its ROADMAP P1-P2 define
event semantics and bounded queries over recorded events.

AttoTracer would answer a different question: *reproduce it*. Same inputs,
same scheduler decisions, same message order — bit-for-bit semantic replay.
The two share the event vocabulary but not the commitment: a debugger record
may be lossy and still useful; a replay trace must be complete or explicitly
declare its gaps.

## Existing evidence to build on

- `ACTOR_TRACE_REFERENCE.md`: the canonical actor-trace v2 lifecycle contract
  and checker pinned from atto-common-source (admission, receive start,
  completion, CONTROL fencing, close, retirement), with an independent
  interval-order oracle for concurrency.
- `SCHEDULER_CONFORMANCE.md`: the deterministic test profile — controlled
  event selection and virtual time, one guest scheduler worker per mutable
  memory space, domain-serial semantics. Replay inherits these controls.
- atto-platform-conformance open PR #1972: portable logical mailbox replay
  identity mapping — the cross-backend identity a replay trace needs.

## Replay contract (proposal)

1. **Trace record.** An ordered log of (virtual time, scheduler decision,
   message admission/receive, suspension/resume, cancellation, CONTROL
   fencing) with actor incarnation identity. Logical ordering only; wall
   clocks are advisory.
2. **Completeness declaration.** Every gap is an explicit interval record,
   never inferred silence — the same discipline as the debugger's loss
   accounting.
3. **Determinism envelope.** Replay is defined only under the documented
   profile: fixed scheduler worker count, controlled event selection, virtual
   time, and enumerated nondeterminism sources (external I/O, clocks,
   randomness) pinned or recorded.
4. **Verification.** A replay pass compares outcome equivalence (normalized
   functional outcomes, cleanup counts, mailbox close behavior), not raw
   interleaving equality — the conformance rule from
   `SCHEDULER_CONFORMANCE.md`.

## Placement and next steps

Candidate home: this repo, as a sibling crate to the debugger core, sharing
the trace v2 vocabulary and the exact-build binding to AttoIndex/AttoCoverage.
First step: a synthetic fixture that records a trace under the deterministic
profile, replays it, and checks outcome equivalence plus one deliberate
divergence mutant. No production runtime attachment claimed until a real
compiler emits the trace.