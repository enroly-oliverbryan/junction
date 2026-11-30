# todo.md

- opencode integration
- "usage providers"
  - select where the usage stats can come from, codex and claude are the only ones we should support for now
- a model section in the settings where we can enable/disable individual models from opencode

- t3 schema fallback
  - **T3 schema fallback.** If T3's projection `schema_version` changes, sessions only show an error. Fall back to T3's MCP server (`t3_thread_list`, `t3_pending_request`) instead; it needs a pairing token and returns less detail.
