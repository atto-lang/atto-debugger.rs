# On-demand breakpoints

Use `resolve demo.atto 4` in the attach prompt or web command field. MCP clients call `debug_resolve_breakpoint` with file and line. This lookup reads up to 500 sites per connected process. Exact means one matching declared site in a complete catalog. `demo.atto` also names `src/demo.atto`, as in `break demo.atto:4`. A trace-only site does not imply support for suspension.

To stop there, use `break demo.atto:4` or the `debug_break` tool. See [breakpoints in a running program](LIVE_DEBUGGING.md#breakpoints-in-a-running-program).

## Runtime control contract

Points 1, 2 and 5 describe what programs built by `atto-llvm` do today. Points 3 and 4 are partly proposals: a stop is not yet scoped by tenant or activation, and it holds the thread that hit the breakpoint instead of parking its continuation, so an actor held there keeps its mail waiting.

1. The AOT compiler emits typed safe points, readable fields, source coordinates and a manifest tied to the build. A sealed process can publish an empty catalog.
2. A supervised diagnostic actor in the host control domain owns leases and the audit trail. It runs separately from the target's scheduler budget and mailbox. Its failure must never strand a target.
3. Authorize a scoped stop against instance, boot ID, manifest hash, site, tenant and target activation. Publish a bounded filter over declared fields. Reject unknown sites and stale identifiers. Keep production sessions observational unless explicitly enrolled.
4. On a match, park the selected continuation at a verified safe point. Release scheduler resources before waiting. Do not suspend a critical section, hold a borrow through an invalid lifetime or freeze an entire concurrent actor.
5. Expose a redacted immutable snapshot and a one-use continuation identity. Resume once on authorization, disconnect, expiry or diagnostic supervisor failure. The target runtime owns the deadline independently of the diagnostic actor.

The live checkout demo supplies its own opt-in arm and resume tools. No arbitrary program injection, caller-supplied native code or guest JIT is required.
