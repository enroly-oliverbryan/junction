# todo.md

## Next


## Open to Enroly colleagues (M7)

Built; see `PLAN.md`. Left:

- **Repo location.** Colleagues need read access: make the `hex248` repo available to them or move it to the Enroly org.
- **Jira project picker.** The project key is typed. Atlassian's MCP may list projects; if it does, offer a menu.

## Gaps

- **Jira description.** The ticket detail pane doesn't show the ticket's description.
- **T3 schema fallback.** If T3's projection `schema_version` changes, sessions only show an error. Fall back to T3's MCP server (`t3_thread_list`, `t3_pending_request`) instead; it needs a pairing token and returns less detail.
