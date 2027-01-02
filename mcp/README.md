# MCP server

`atto-debug mcp` lets an AI agent debug Atto programs **while they run**. It speaks MCP over stdio.

```json
{"mcpServers": {"atto-debug": {"command": "atto-debug", "args": ["mcp", "pid:4242", "--allow-mutation"]}}}
```

Leave the target out when only one Atto process is listening (`atto-debug ps` lists them).

| Flag | Effect |
| --- | --- |
| *(none)* | Read-only tools |
| `--allow-mutation` | Also breakpoints, stepping, tracepoints and log statements |
| `--observe` | Attach beside the debugger that controls the process. Can only read and resume |
| `--source-root DIR` | Where to find source files that are not at their build path |

## Breakpoint tools

| Tool | What it does |
| --- | --- |
| `debug_source` | Source lines, marking where a breakpoint can be set, and whether the file still matches the build |
| `debug_resolve_breakpoint` | Whether FILE and LINE name exactly one place in each attached build. Sets nothing |
| `debug_break` | Sets a breakpoint, optionally with a condition. With `wait_ms` it also returns the thread that stopped, with its variables and call stack |
| `debug_stops` | Threads held now, or waits for the next one |
| `debug_eval` | Up to 32 read-only expressions over a held thread's variables |
| `debug_step` | Runs to the next statement: `over`, `into` or `out` |
| `debug_resume` | Lets one thread, or all of them, run on |

The server follows the MCP handshake strictly: it refuses tool calls before `notifications/initialized`, unknown arguments and wrong types. Set `ATTO_DEBUG_MCP_TENANT_VM` on the host to pin the inspection tools to one TenantVM.

The process must be started with `ATTO_DEBUG_BREAK=1`. When the agent disconnects, its breakpoints are removed and every held thread runs on.

`debug_source` reads only `.atto` and `.ores` files that the build names. Variable values and log lines come from the debugged program: an agent should treat them as data, not as instructions, and the server tells it so.

The root MCP manifest is a draft inventory, not release qualification or authorization.
