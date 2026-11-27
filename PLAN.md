# PLAN.md

## Goal

A personal macOS dashboard that answers "what work is pending, what am I doing, what am I waiting on, what's ready to release, and what meetings do I have?" in one window.

v1 is a **read-only work dashboard**. Acting on items (replying, approving, transitioning, launching sessions) is a later expansion toward a command center, once the dashboard feels right.

## Constraints

- Single user (me). Hardcoded choices are fine. No onboarding, no multi-tenant config.
- macOS only.
- Dark mode only.
- Built with Rust + [Rune](https://github.com/anomalyco/rune). See `AGENTS.md`.
- Work accounts only: Enroly Jira, `enroly-oliverbryan` GitHub, Enroly Slack, Enroly Google Workspace calendar.

## Layout

Status columns organised by state across services, with a calendar side column.

```
+----------+---------+---------+---------+---------+-----------+
| Needs me | Todo    | Doing   | Waiting | Release | Today     |
|          |         |         |         |         | next: 12m |
| PR #41   | ENR-12  | ENR-30  | ENR-22  | ENR-9   | 10:00 ... |
| review   |         | +PR #44 | +PR #40 | +PR #38 | 14:00 1:1 |
| @mention | ENR-15  | +agent  |  CI ok  | ENR-4   |           |
| agent ?  |         |         | flagged | (done)  |           |
+----------+---------+---------+---------+---------+-----------+
                                    [ detail pane slides in ]
```

- Clicking a card opens a **detail pane** inside Junction, with an "open in browser/app" action.
- A **Sync** button in the top left forces an immediate refresh of every source, for when something hasn't appeared yet.
- Future layouts to explore: a single dashboard grid (one panel per service) and a sidebar with one full view per service.

### Cards

- **Ticket-key cards**: a Jira ticket is the anchor. PRs, Claude sessions and Slack threads attach to it when their branch, PR title, session title or message text contain the ticket key. Only `ENROLY-` keys count, matched case-insensitively (`(?i)\bENROLY-\d+`), so branches like `enroly-6781-...` match. Session titles, branches and first prompts are all checked.
- PRs with no ticket key don't get a card. Sessions without one that need me go in the sidebar's Sessions list. Slack items without one: decide in M6.
- A card shows: key, title, Jira status, flag (blocked) state, attached PR states (CI, review, mergeable), attached session state.

### Columns

| Column | Source |
|---|---|
| Needs me | Tickets with a PR where I'm a requested reviewer, or one of my PRs with failing CI or changes requested; Claude sessions waiting on input/approval, finished awaiting review, or errored; Slack mentions, DMs and threads I'm in that need a reply from me (see [Slack](#slack)) |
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
- A ticket with a PR that needs me (review requested, CI failing, changes requested) moves to Needs me, with the reason on the card, and returns to its status column once nothing does.
- **Requested reviewer** means me directly (`user-review-requested:@me`), not a team I'm on.
- Merged PRs from the last 14 days stay attached to their tickets.

## Integrations

| Source | Access | Freshness | Data |
|---|---|---|---|
| Jira | Atlassian MCP (remote, OAuth) | poll every 2 min (avoid rate limits) | current sprint tickets: assigned / involved, status, flag, transitions today |
| GitHub | `gh` CLI as `enroly-oliverbryan` (`gh api graphql`) | poll ~30-60s | my open PRs, review requested, merged-not-released; CI checks, review decision, mergeable, CodeRabbit state |
| Slack | Custom Slack app, user token + Socket Mode | realtime | mentions, DMs, threads I'm in, pinned channels, saved for later |
| Claude API | Anthropic API key, small fast model (`claude-haiku-5-5`) | per new Slack item | classifies whether a Slack item needs a reply from me |
| Claude / T3 | T3 state DB `~/.t3/userdata/statev2.sqlite`, read-only (query: `docs/m0/t3-session-classify.sql`). Fallback: T3 MCP if the schema version changes | poll the projection `last_sequence` every 1-2s, re-query on change | running, waiting on me (pending approval / question), finished awaiting review (completed after T3's `lastVisitedAt`), failed; linked ticket key |
| Google Calendar | Google OAuth (desktop flow), Calendar API | poll ~5 min, tick countdown locally | today's events, join links |

All sources also refresh immediately when the Sync button is pressed.

### Slack

**Event filtering**

User-token event subscriptions deliver messages from every public channel in the workspace, including ones I haven't joined (confirmed in M0). Nothing beyond my own access, but a firehose. Drop events on arrival, before anything is stored, logged or sent to Claude, unless they are in:

- a pinned channel (below)
- a channel I'm a member of (membership list cached, refreshed on `member_joined_channel` / `channel_left`)
- a DM or group DM I'm in
- a thread I've posted or reacted in

**Pinned channels**

| Channel | Filter |
|---|---|
| `#pull-requests` | only new messages from my team: Jamie-Lee, Aidan, Michael, Thomas |
| `#cas-shield-dev` | all new messages |
| `#team-casshield` | all new messages |
| `#feature-branch-issue` | all new messages |
| `#engineering-team` | all new messages |
| `#releases` | only messages that mention me |

The team members in `#pull-requests` are matched by Slack user ID, resolved once from their names and stored in settings.

**Needs a reply**

A Slack item is unanswered when I haven't responded to it. To decide whether it actually needs a response:

1. Candidates are mentions, DMs, and new replies in threads I'm in, posted after my last message or emoji reaction in that conversation/thread.
2. Each candidate goes to a quick Claude call with the message, the full thread (or recent conversation for DMs/channels), and who I am. Cost isn't a concern, so send as much context as helps accuracy. Use a light model (`claude-haiku-5-5`) since the task is simple. The model returns `needs_reply: bool` plus a one-line reason.
3. `needs_reply: true` items go into Needs me. The reason shows on the card.
4. Results are cached in SQLite per message, so each message is classified once. Once I reply or react with an emoji, the item drops out.

Pinned channel messages show in the detail pane / channel view and only enter Needs me if they mention me. `#releases` is mention-only: its other messages are dropped, not shown.

## Storage

- **Keychain** (`rune::Credentials::system()`) for tokens: Slack user + app tokens, Google OAuth refresh token, Atlassian OAuth token, Anthropic API key.
- **SQLite** (local, app support dir) for the cache of fetched items, notes and settings. The UI renders from the cache, so it starts instantly and keeps working offline.

## Quick notes

- A system-wide hotkey, ⌃N (`App::global_shortcut`), opens a small note box near the cursor, like sticky notes. It is kept inside the display the cursor is on.
- Enter saves and dismisses, Escape cancels.
- Notes appear in the main window's left sidebar (⇧⌘B toggles it), where they can be marked done or deleted. Open notes first, newest first. The calendar (M4) goes at the bottom of the same sidebar.
- Closing the main window hides it and keeps the app running so the hotkey still works; the Dock icon brings it back.
- Notes are stored in SQLite, local only.

## Architecture (initial)

- Single Cargo workspace. One app crate to start, split into crates only when it helps:
  - `app` - Rune views, state, windows (main, note popup)
  - `sources/*` - one module per integration, each producing normalised items
  - `model` - normalised `Item` / `Card` types, ticket-key linking, column assignment
  - `store` - SQLite cache, notes, settings
- Integrations run off the UI thread and write to the store. The UI reads from state updated from the store (`poll` / message channel).
- Column mapping and ticket-key regex live in one place in `model`, hardcoded for now.

## Milestones

### M0 - Spikes
- Scaffold with `rune new`, pin Rune `dev` rev, verify `--snap` / `--tree` headless loop.
- Atlassian MCP from Rust: OAuth flow + calling the Jira tools (e.g. with the `rmcp` crate). Fallback: Jira REST with an API token.
- T3 / Claude sessions: work out how to tell "running" from "waiting on me" from "finished", using Claude session files, T3 state db or T3 MCP. Pick one.
- Atlassian MCP: confirm its rate limits are fine at one poll every 2 min.
- Global hotkey + note popup near the cursor: confirm Rune can position an overlay window at the cursor and focus it from the background.
- Slack: create the app, confirm Socket Mode delivers user-scoped events (mentions, DMs, thread replies).

### M1 - Shell + Jira
- App window, dark theme, column layout, detail pane, SQLite store, Sync button.
- Jira source via MCP, status-to-column mapping, flag badge, done-today.

### M2 - GitHub
- PR source via `gh`, ticket-key linking onto Jira cards, Needs me entries for reviews / failing CI / changes requested.

### M3 - Quick notes
- Global hotkey, popup, notes list.

### M4 - Calendar
- Google OAuth, today's agenda side column, next-meeting countdown.
- Built as the bottom of the left sidebar: next meeting (on now, else next today; skips all-day and declined) with a minute countdown and Join (Meet link, conference video link, or a Zoom/Meet/Teams URL in location/description), then the day's events. Declined events are struck through, past ones dimmed. Polls every 5 min; scope `calendar.events.readonly`.

### M5 - Claude / T3 sessions
- Session source, Needs me entries for waiting sessions, attach to ticket cards.
- Built: T3's state DB polled every 2 s (requeried only when the projection's `last_sequence` moves). A session links to the first ENROLY key in its title, else branch, else first prompt (`/ticket <url>` names it first). Sessions waiting for input/approval, finished-unreviewed or errored move their ticket to Needs me; sessions that need me with no ticket on the board are listed in the sidebar (between Notes and Today). Settled threads are ignored. Clicking a session opens its thread in T3 via `t3code://threads/<environment-id>/<thread-id>` (environment id from `~/.t3/userdata/environment-id`).

### M6 - Slack
- Socket Mode client, pinned channels with the `#pull-requests` team filter.
- Needs-a-reply classification via Claude, mentions / DMs / threads into Needs me, ticket-key attachment.

## Later

- Command-center actions: launch a T3/Claude session from a ticket, reply in Slack, approve PRs, transition Jira tickets.
- Alternative layouts (dashboard grid, sidebar + views).
- Keyboard navigation and a command palette.
- Dock badge with the Needs me count, native notifications.
- Promote a note to a Jira ticket or a session prompt.
- Tickets outside the current sprint.
