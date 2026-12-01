# todo.md

Known gaps, from the code review of December 2026. The rest of that review is done.

## OpenCode live thread

- `Runner::resync` reads each recorded root, its subagents and their pending requests one after another (about N×(2+2c)+1 blocking requests), and `Watch` refreshes new roots inline. Stream events and UI commands wait meanwhile. Read roots in parallel (a small pool), or refresh on a thread and apply the result as a message.
- Any `LiveEvent::Failed` clears every in-flight answer (`AgentLive::answered`), not just the failed session's. The answered set has no session per request; keep one.
- Maps that only grow while Junction runs: `Runner::suggested`, `AgentLive::code_links` and `viewed`, `History::infos` and `drafts`, `Notices::roots`. Prune them on `Watch` (sessions no longer recorded) or cap them.
- The `Runner`'s reconnect, rediscovery and close paths are only covered by the `#[ignore]` live tests; a fake `EventHub` would let them run in `cargo test`.

## Chat

- Attaching a file by path (`chat::attach_path`) reads it (up to 20 MB) on the UI thread. Read it on a thread and attach when it's in.
- The chat's resize grip takes drags and double-clicks only; give it arrow keys (`on_step`) like a slider.

## Threads

- The sync worker, the live thread and per-job threads are never joined on quit. Nothing they write is lost (the store commits per write), but a clean shutdown would close the MCP connections before the process goes.
