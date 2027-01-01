# Web console

`atto-debug web` serves a console on loopback for one or more attached processes. Open the printed address: it holds a token that is new for each start.

- **Source** shows the code of the running build. Click a line number to set or remove a breakpoint. "Only when" and "Hold" apply to the next one.
- **Held threads** shows variables and the call stack, with Resume, Step and Evaluate.
- **Breakpoints and probes** counts hits, and how many threads passed while one was held.

`--observe` watches a process that someone else controls, such as an AI agent over MCP. It can still resume a held thread. `--read-only` changes nothing at all.

The module is compiled into `atto-debug` from `mod.rs`, `console.css` and `console.js`.
