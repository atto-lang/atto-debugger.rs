# Atto Studio integration

The debugger is a native tool, not a Wasm extension, so it integrates with
[Atto Studio](https://github.com/atto-studio) through the versioned
protocol (`atto-studio-protocol`, v1.0) and MCP — not through
`atto-studio-extensions` manifests, which require a Wasm entry.

## Descriptor

`atto-debug studio` prints a bounded JSON descriptor:

```json
{"id":"atto.debugger","version":"0.1.0","protocol_version":"1.0","kind":"native_tool",
 "capabilities":["live_attach","web_console","mcp"],
 "commands":[{"id":"debugger.web","title":"Open debugger web console"},
             {"id":"debugger.mcp","title":"Debugger MCP server"}],
 "permissions":[{"kind":"net","host":"127.0.0.1"},{"kind":"ui_notify"}],
 "limits":{"max_payload_bytes":65536,"max_headers":64}}
```

Permissions are requests, never grants — the host applies its own policy.

## Surfaces

- `atto-debug web TARGET... [--port 7431]` — loopback web console
  (`crates/cli/src/web.rs`): per-launch token in the URL fragment,
  loopback `Host` check, bounded headers/payloads, read timeouts.
- `atto-debug mcp TARGET...` — stdio JSON-RPC MCP server for Atto Studio
  hosts (via `atto-studio-mcp`): echoes the client's `protocolVersion`
  (`2025-06-18` / `2024-11-05`). `tools/list` output is conformance-tested
  against the `atto-studio-mcp` bounds (names, descriptions, schema
  size/depth/node counts), in both read-only and `--allow-mutation` modes.
- `atto-debug studio` — descriptor above.

## Hardening notes

- The web console binds `127.0.0.1` only; `/api/*` requires the
  per-launch token; responses carry `no-store`, `nosniff`, and a CSP.
- Trace/receipt parsing is size-bounded (1 MiB / 4 KiB caps).
- Do not expose the agent transport beyond loopback without a separate
  authentication boundary; `launch_plan`'s `0.0.0.0` capability is a
  launch-plan declaration, not a default bind.
