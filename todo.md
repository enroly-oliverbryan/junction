# todo.md

## Next

- display feature environment name on card and card & feature environment deployment link in details pane
- tickets with merge conflicts should be in "Needs me"

## Next after that: open to Enroly colleagues

Planned as M7 in `PLAN.md`: settings foundation, onboarding, Settings window, build-from-source polish. Not started.

## Gaps

- **Jira description.** The ticket detail pane doesn't show the ticket's description.
- **T3 schema fallback.** If T3's projection `schema_version` changes, sessions only show an error. Fall back to T3's MCP server (`t3_thread_list`, `t3_pending_request`) instead; it needs a pairing token and returns less detail.
