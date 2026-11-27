# todo.md

## Next

- **App bundle.** Junction only runs through `cargo run`. Build a release `.app` (Rune ships `scripts/mac-app` for bundling) so it can run all day and launch at login.
  - A stable signature also fixes the Keychain prompt on every rebuild: "Always Allow" is tied to the binary's signature, and debug builds are re-signed each time.

## Gaps

- **Jira description.** The ticket detail pane doesn't show the ticket's description.
- **T3 schema fallback.** If T3's projection `schema_version` changes, sessions only show an error. Fall back to T3's MCP server (`t3_thread_list`, `t3_pending_request`) instead; it needs a pairing token and returns less detail.
