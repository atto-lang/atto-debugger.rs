# On-demand breakpoints

Use `resolve demo.atto 4` in the attach prompt or web command field. MCP clients call `debug_resolve_breakpoint` with file and line. This lookup reads up to 500 sites per connected process. Exact means one matching declared site in a complete catalog. A trace-only site does not imply support for suspension.

## Proposed runtime control contract

1. The AOT compiler emits typed safe points, readable fields, source coordinates and a manifest tied to the build. A sealed process can publish an empty catalog.
2. A supervised diagnostic actor in the host control domain owns leases and the audit trail. It runs separately from the target's scheduler budget and mailbox. Its failure must never strand a target.
3. Authorize a scoped stop against instance, boot ID, manifest hash, site, tenant and target activation. Publish a bounded filter over declared fields. Reject unknown sites and stale identifiers. Keep production sessions observational unless explicitly enrolled.
4. On a match, park the selected continuation at a verified safe point. Release scheduler resources before waiting. Do not suspend a critical section, hold a borrow through an invalid lifetime or freeze an entire concurrent actor.
5. Expose a redacted immutable snapshot and a one-use continuation identity. Resume once on authorization, disconnect, expiry or diagnostic supervisor failure. The target runtime owns the deadline independently of the diagnostic actor.

## Checkout extension implemented here

Start the checkout with ADP_PORT and an ephemeral ATTO_ADP_CONTROL_TOKEN. Provide the same value through ATTO_DEBUG_TOKEN to the client. The loopback demo advertises control with a bp1- session prefix after authentication. A connection owns at most one one-shot stop. Each breakpoint request includes the boot ID and catalog digest from hello. Other agents retain normal ADP operations.

In a persistent attach prompt or writable web command field run `break demos/02-agent-debug/debug.probe.atto 4` on the rs build, then `stopped` and `resume`. Use `clear-break` before a hit. MCP requires --allow-mutation and exposes debug_set_breakpoint, debug_stopped, debug_continue and debug_clear_breakpoint. Keep the client connected. The checkout worker releases on disconnect or a 30 second pause timeout. Closing a web tab leaves the web server attached.

The demo parks a dedicated worker at declared sites. General scheduler continuation parking and the supervised runtime actor above remain proposed.
