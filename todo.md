# todo.md

## Next

- **App bundle.** Junction only runs through `cargo run`. Build a release `.app` so it can run all day and launch at login.
  - A stable signature also fixes the Keychain prompt on every rebuild: "Always Allow" is tied to the binary's signature, and debug builds are re-signed each time.
  - Rune ships `scripts/mac-app` for this (in the Rune checkout under `~/.cargo/git/checkouts/rune-*/9791b53/scripts/`; docs in `scripts/mac-app.md` and the "Relaunching a Mac app" section of `crates/rune/README.md`). It installs `~/Applications/NAME.app` from a release binary and relaunches it in place.
  - The `rune-mac` crate holds the app side: `launch()` first in `main`, `remember_frame()` / `saved_size()` to keep the window's position and size.
  - Sign with `MAC_APP_SIGN="<identity>"`. There's no code-signing identity on this machine yet; a self-signed one needs adding to the login keychain (asks for the Mac password).
  - Launch at login still to decide.
  - Check a Finder launch still finds `.env` (its path is baked in at compile time from `CARGO_MANIFEST_DIR`) and `gh` (looked up at `/opt/homebrew/bin` first).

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
