# PLAN.md

## Goal

A personal macOS dashboard that answers "what work is pending, what am I doing, what am I waiting on, what's ready to release, and what meetings do I have?" in one window.

v1 is a **read-only work dashboard**. Acting on items (approving, transitioning, launching sessions) is a later expansion toward a command center, once the dashboard feels right.

## Constraints

- Single user (me) for now: hardcoded choices are fine, no onboarding, no multi-tenant config. Opening it to Enroly colleagues is planned as [M7](#m7---open-to-enroly-colleagues); until then, new hardcoding is fine but keep it in one place so it can become a setting.
- macOS only.
- Dark mode only.
- Built with Rust + [Rune](https://github.com/anomalyco/rune). See `AGENTS.md`.
- Work accounts only: Enroly Jira, `enroly-oliverbryan` GitHub, Enroly Google Workspace calendar.

## Layout

Status columns organised by state across services, with a sidebar for notes, sessions and today's calendar.

```
+-----------+----------+---------+---------+---------+---------+
| Notes     | [Show others' tickets]        Synced ... [Sync]  |
|  ...      +----------+---------+---------+---------+---------+
|           | Needs me | Todo    | Doing   | Waiting | Release |
| Sessions  | ENR-30   | ENR-12  | ENR-31  | ENR-22  | ENR-9   |
|  (no key) | #44 CI ✗ |         | +PR #44 | +PR #40 | +PR #38 |
|           | agent ?  | ENR-15  | +agent  |  CI ok  | ENR-4   |
| Today     |          |         |         | flagged | (done)  |
| next: 12m |          |         |         |         |         |
+-----------+----------+---------+---------+---------+---------+
                                    [ detail pane slides in ]
```

- Clicking a card opens a **detail pane** inside Junction, with "open in browser/app" actions.
- A **Sync** button in the top right forces an immediate refresh of every source, for when something hasn't appeared yet.
- Future layouts to explore: a single dashboard grid (one panel per service) and a sidebar with one full view per service.

### Cards

- **Ticket-key cards**: a Jira ticket is the anchor. PRs and Claude sessions attach to it when their branch, PR title, session title or first prompt contain the ticket key. Only `ENROLY-` keys count, matched case-insensitively (`(?i)\bENROLY-\d+`), so branches like `enroly-6781-...` match.
- PRs with no ticket key don't get a card. Sessions without one that need me go in the sidebar's Sessions list.
- A card shows: key, title, Jira status, flag (blocked) state, attached PR states (CI, review, mergeable), attached session state.

### Columns

| Column | Source |
|---|---|
| Needs me | Tickets with a PR where I'm a requested reviewer, or one of my PRs with failing CI, changes requested or merge conflicts; tickets with a Claude session waiting on input/approval, finished awaiting review, or errored |
| Todo | Jira `To Do`, `Backlog`, `Idea`, `Awaiting discovery`, `Awaiting Prioritisation` |
| Doing | Jira `In Progress` |
| Waiting | Jira `Code Review`, `Awaiting Testing`, `Testing` |
| Release | Jira `Awaiting Release`, plus tickets that moved to the Done category (e.g. `Released`) today, dimmed |
| Today (sidebar, below notes) | Today's agenda, prominent next-meeting countdown with join link |

- Unlisted statuses fall back to Jira's status category (To Do → Todo, In Progress → Doing, Done → Release). Mapping lives in `src/model.rs`.
- **Blocked**: Jira tickets with the flag set (`customfield_10026`) get a blocked badge in whichever column they sit in.
- **Show others' tickets** toggle (top left, off by default, saved in settings): when off, the status columns hold only my tickets; Needs me always shows others' tickets that wait on me. When on, my tickets get a light grey outline.
- **Ticket scope**: current sprint only. Tickets assigned to me, plus current-sprint tickets I'm involved in (I authored a linked PR or am a reviewer on one). Tickets outside the current sprint are ignored for now.
- Merged PRs that aren't released yet show through their ticket in Release.
- **PR linking** uses the PR title and branch only. Bodies often mention related tickets, which would attach PRs to the wrong card.
- **Tickets only**: the board shows ticket cards only. PRs show as lines on their ticket's card and in its detail pane. PRs that name no ticket on the board don't show, even when they need me.
- A ticket with a PR or session that needs me moves to Needs me, with the reason on the card, and returns to its status column once nothing does.
- **Requested reviewer** means me directly (`user-review-requested:@me`), not a team I'm on.
- Merged PRs from the last 14 days stay attached to their tickets.

## Integrations

| Source | Access | Freshness | Data |
|---|---|---|---|
| Jira | Atlassian MCP (remote, OAuth) | poll every 2 min (avoid rate limits) | current sprint tickets: assigned / involved, status, flag, transitions today |
| GitHub | GraphQL as `enroly-oliverbryan`, token from `gh auth token` | poll every 60s | my open PRs, review requested, reviewed, merged in the last 14 days; CI, review decision, mergeable, CodeRabbit state |
| Claude / T3 | T3 state DB `~/.t3/userdata/statev2.sqlite`, read-only (query: `src/sources/t3_sessions.sql`), guarded on its projection `schema_version` | check the projection `last_sequence` every 2s, re-query on change | running, waiting on me (pending approval / question), finished awaiting review (completed after T3's `lastVisitedAt`), failed; linked ticket key |
| Google Calendar | Google OAuth (desktop flow), Calendar API | poll every 5 min, tick countdown locally | today's events, join links |

All sources also refresh immediately when the Sync button is pressed.

## Storage

- **Keychain** (`rune::Credentials::system()`) for tokens: Google OAuth refresh token, Atlassian OAuth token. Read once per process (debug builds re-sign on every build, so each read can prompt).
- **SQLite** (local, app support dir) for the cache of fetched items, notes and settings. The UI renders from the cache, so it starts instantly and keeps working offline.

## Quick notes

- A system-wide hotkey, ⌃N (`App::global_shortcut`), opens a small note box near the cursor, like sticky notes. It is kept inside the display the cursor is on.
- Enter saves and dismisses, Escape cancels.
- Notes appear in the main window's left sidebar (⇧⌘B toggles it), where they can be marked done or deleted. Open notes first, newest first. The calendar (M4) goes at the bottom of the same sidebar.
- Closing the main window hides it and keeps the app running so the hotkey still works; the Dock icon brings it back.
- Notes are stored in SQLite, local only.

## Architecture

- One app crate, split into crates only when it helps:
  - `main.rs` / `view.rs` / `quick_note.rs` - Rune state, views, windows (main, note popup)
  - `sources/*` - one module per integration, each producing normalised items
  - `model` - normalised types, ticket-key linking, column assignment
  - `store` - SQLite cache, notes, settings
  - `sync` - background worker
- Integrations run off the UI thread and write to the store. The UI reads from state updated from the worker (`poll` / message channel).
- Column mapping and ticket-key matching live in one place in `model`, hardcoded for now.

## Milestones

### M0 - Spikes
- Scaffold with `rune new`, pin Rune `dev` rev, verify `--snap` / `--tree` headless loop.
- Atlassian MCP from Rust: OAuth flow + calling the Jira tools (e.g. with the `rmcp` crate). Fallback: Jira REST with an API token.
- T3 / Claude sessions: work out how to tell "running" from "waiting on me" from "finished", using Claude session files, T3 state db or T3 MCP. Pick one.
- Atlassian MCP: confirm its rate limits are fine at one poll every 2 min.
- Global hotkey + note popup near the cursor: confirm Rune can position an overlay window at the cursor and focus it from the background.

### M1 - Shell + Jira
- App window, dark theme, column layout, detail pane, SQLite store, Sync button.
- Jira source via MCP, status-to-column mapping, flag badge, done-today.

### M2 - GitHub
- PR source, ticket-key linking onto Jira cards, Needs me entries for reviews / failing CI / changes requested.

### M3 - Quick notes
- Global hotkey, popup, notes list.

### M4 - Calendar
- Google OAuth, today's agenda, next-meeting countdown.
- Built as the bottom of the left sidebar: next meeting (on now, else next today; skips all-day and declined) with a minute countdown and Join (Meet link, conference video link, or a Zoom/Meet/Teams URL in location/description), then the day's events. Declined events are struck through, past ones dimmed. Polls every 5 min; scope `calendar.events.readonly`.

### M5 - Claude / T3 sessions
- Session source, Needs me entries for waiting sessions, attach to ticket cards.
- Built: T3's state DB polled every 2 s (requeried only when the projection's `last_sequence` moves). A session links to the first ENROLY key in its title, else branch, else first prompt (`/ticket <url>` names it first). Sessions waiting for input/approval, finished-unreviewed or errored move their ticket to Needs me; sessions that need me with no ticket on the board are listed in the sidebar (between Notes and Today). Settled threads are ignored. Clicking a session opens its thread in T3 via `t3code://threads/<environment-id>/<thread-id>` (environment id from `~/.t3/userdata/environment-id`).

### M6 - App bundle
- Release `.app` built with Rune's `scripts/mac-app`, signed with a stable identity so Keychain "Always Allow" survives rebuilds, launch at login. Details in `todo.md`.

### M7 - Open to Enroly colleagues
Make Junction usable by other Enroly engineers. Decisions:

- **Audience:** Enroly colleagues first (same Jira site, GitHub org, Google Workspace). Enroly values stay as defaults; account-specific values become settings. Other companies are out of scope.
- **Distribution:** build from source (`scripts/create-signing-identity` + `scripts/install-app`). No notarized DMG, no Apple Developer account.
- **Configuration:** in-app onboarding plus a Settings window. No `.env`, no config file.
- **Required integrations:** Jira and GitHub. Calendar and T3 are optional and the UI hides them when not connected.
- **Google OAuth:** each user brings their own Desktop OAuth client, set up through in-app instructions.
- **Repo location:** undecided (stay on `hex248` or move to the Enroly org). Out of scope here.

#### 1. Settings foundation
- One `Settings` struct holding everything hardcoded today:
  - `jira.rs`: Atlassian site (the `"enroly"` URL match), project key and sprint filter in `jql()`, `FLAGGED_FIELD`.
  - `github.rs`: `ACCOUNT`.
  - `model.rs`: the `ENROLY-` ticket-key pattern (`ticket_keys`), status-to-column mapping (`column_for`).
  - `quick_note.rs`: `HOTKEY`.
- Non-secret values in a `settings` table in `junction.db`; secrets (Google client ID/secret) in the Keychain via `oauth.rs`.
- Defaults reproduce today's behaviour, so the existing install keeps working unchanged.
- Flagged field: look up the field id by name ("Flagged") from the site's field list instead of a setting.

#### 2. Onboarding
Shown on first run, and when a required integration was never set up.
- **Jira:** run the MCP OAuth, pick the site from `getAccessibleAtlassianResources` (default: the Enroly site), set the project key, choose sprint (`sprint in openSprints()`) or kanban (no sprint filter).
- **GitHub:** check `gh` is installed and logged in, pick an account from `gh auth status`. If not, show the install/login command and a retry button.
- **Calendar (skippable):** step-by-step Google Cloud setup (create a project, enable the Calendar API, OAuth consent screen, Desktop app client, the `calendar.events.readonly` scope), then fields for the client ID and secret, then sign in.
- **T3 (skippable):** auto-detected from `~/.t3/userdata/statev2.sqlite`; the step is a toggle.

#### 3. Settings window
- Everything from onboarding, editable later.
- **Status-to-column map:** list the Jira statuses seen in fetched tickets, each with a column picker. Unmapped statuses keep the `statusCategory` fallback.
- **Ticket-key pattern:** derived from the project key.
- **Quick note hotkey:** rebindable. Check first that Rune's `global_shortcut` can be re-registered at runtime with an arbitrary binding.
- A required integration that later loses auth (expired token, `gh` logged out) shows a banner with a reconnect button rather than sending the user back to onboarding.

#### 4. Build-from-source polish
- Remove the compile-time `.env` path and `GOOGLE_CLIENT_*` env reading in `google.rs` (keep an env override for development only if useful).
- README install guide: Rust toolchain (Rune's pinned version), `rune-cli`, `gh`, `scripts/create-signing-identity`, `scripts/install-app`.
- Update Constraints above (drop "single user" and "work accounts only"), `AGENTS.md`, and the sign-in copy that mentions `.env` (`view.rs`, `google.rs` `NOT_CONFIGURED`).
- Test fixtures keep their `ENROLY` sample data.

## Later

- Command-center actions: launch a T3/Claude session from a ticket, approve PRs, transition Jira tickets.
- Alternative layouts (dashboard grid, sidebar + views).
- Keyboard navigation and a command palette.
- Dock badge with the Needs me count, native notifications.
- Promote a note to a Jira ticket or a session prompt.
- Tickets outside the current sprint.

## There were once plans for Slack

Slack was planned as M6 and dropped before implementation. Kept here for reference.

**What it would have done**

- Mentions, DMs and threads I'm in that need a reply from me, in Needs me (attached to a ticket card when the message names a ticket key).
- Pinned channels, viewable in Junction:

  | Channel | Filter |
  |---|---|
  | `#pull-requests` | only new messages from my team: Jamie-Lee, Aidan, Michael, Thomas (matched by Slack user ID, resolved once from their names) |
  | `#cas-shield-dev` | all new messages |
  | `#team-casshield` | all new messages |
  | `#feature-branch-issue` | all new messages |
  | `#engineering-team` | all new messages |
  | `#releases` | only messages that mention me |

- Saved-for-later items (no usable API: Slack's stars API is deprecated and "Later" has none).

**Access**

- Custom Slack app with a user token (`xoxp-`) and an app-level token (`xapp-`, `connections:write`), Socket Mode for realtime events.
- User scopes: `channels:history`, `channels:read`, `groups:history`, `groups:read`, `im:history`, `im:read`, `mpim:history`, `mpim:read`, `users:read`, `search:read`, `reactions:read`.
- User events: `message.channels`, `message.groups`, `message.im`, `message.mpim`, `reaction_added` (plus `member_joined_channel` / `channel_left` for membership).
- The M0 spike confirmed Socket Mode delivers DMs, mentions, channel messages, thread replies and reactions.

**Event filtering**

User-token event subscriptions deliver messages from every public channel in the workspace, including ones I haven't joined (confirmed in M0). Nothing beyond my own access, but a firehose. Events would be dropped on arrival, before anything is stored, logged or sent to Claude, unless they are in a pinned channel, a channel I'm a member of, a DM or group DM I'm in, or a thread I've posted or reacted in.

**Needs a reply**

1. Candidates: mentions, DMs, and new replies in threads I'm in, posted after my last message or emoji reaction in that conversation/thread.
2. Each candidate goes to a Claude call (`claude-haiku-5-5`, Anthropic API key in the Keychain) with the message, the full thread or recent conversation, and who I am. The model returns `needs_reply: bool` plus a one-line reason (structured output).
3. `needs_reply: true` items go into Needs me with the reason on the card.
4. Results are cached in SQLite per message, so each message is classified once. Once I reply or react, the item drops out.
