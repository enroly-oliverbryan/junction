# todo.md

## Next

- **App icon.** The bundle has none; `scripts/install-app` passes extra args to `mac-app`, so add `--icon assets/icon.icns` once there is one.

## Later: open to other users

Junction is built for one person; `PLAN.md`'s constraints say "single user, hardcoded choices are fine, no onboarding". Opening it up means:

- **Connections set up in the app.** Each integration gets a setup screen with instructions and input fields, stored in the Keychain instead of `.env`.
  - Google Calendar: step-by-step Google Cloud setup (project, enable the Calendar API, OAuth consent screen, Desktop app client, the `calendar.events.readonly` scope), then fields for the client ID and secret.
  - Jira: pick the Atlassian site instead of matching "enroly".
  - GitHub: pick the `gh` account instead of `enroly-oliverbryan`.
- **Hardcoded choices to make settings:**
  - Jira project key (`ENROLY`) and the ticket-key pattern used for linking.
  - The status-to-column mapping and the Flagged field id (`customfield_10026`).
  - The quick note hotkey (⌃N).
- **Update `PLAN.md`'s constraints** once this starts.

## Gaps

- **Jira description.** The ticket detail pane doesn't show the ticket's description.
- **T3 schema fallback.** If T3's projection `schema_version` changes, sessions only show an error. Fall back to T3's MCP server (`t3_thread_list`, `t3_pending_request`) instead; it needs a pairing token and returns less detail.
