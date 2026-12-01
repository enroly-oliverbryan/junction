# todo.md

- model selector in opencode view
- make "Show others' tickets" a checkbox instead (less text too)
- dark mode should be darker

Known gaps, from the code review of December 2026. The rest of that review is done.

- The live thread's reconnect, rediscovery and close paths (`Runner` in `sources/opencode_live/`) are only covered by the `#[ignore]` live tests; a fake `EventHub` would let them run in `cargo test`.
- The sync worker, the live thread and the per-job threads are never joined on quit. Nothing they write is lost (the store commits each write), but a clean shutdown would close the `junction` MCP connections before the process goes.
