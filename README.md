# Junction

Desktop app that brings together:

- Jira
- GitHub PRs
- OpenCode agent sessions, started from tickets
- Google Calendar

See [`PLAN.md`](PLAN.md) and [`AGENTS.md`](AGENTS.md).

## Install

Junction builds from source on your Mac and installs as `~/Applications/Junction.app`.

Needs Rust 1.99.1 or later, the Xcode command line tools (`xcode-select --install`), and the
GitHub CLI (`brew install gh`, signed in with `gh auth login`).

```sh
scripts/create-signing-identity   # once per Mac; asks for your password
scripts/install-app
```

On first launch Junction shows setup:

- **Jira** (required): sign in with your Atlassian account, then check the site, project key and
  board type (Scrum or Kanban).
- **GitHub** (required): pick the `gh` account to read pull requests as.
- **Google Calendar** (optional): create your own Desktop OAuth client in Google Cloud. Setup lists
  the steps; the client ID and secret are kept in your Keychain.
- **OpenCode** (optional): connects to the OpenCode service running on your Mac (`opencode serve
  --service`, or OpenCode Desktop), so you can start an agent on a ticket and follow it on the board.
  Add the checkouts agents work in under Connections.

Everything can be changed later in Settings (⌘,), which also has the theme and which column each
Jira status goes in.

After that, Junction updates itself: it checks your checkout's `origin/master` every 30 minutes,
builds new commits in the background, and the toolbar offers **Restart to update** once the build
is ready. Restarting reopens the ticket and chat you had open, draft included. Agents working on
Junction itself offer their changes the same way (see [Updates](#updates)). `scripts/install-app`
still builds and installs by hand, relaunching a running copy. Turn on launch at login from the
app menu: Junction > Open at Login.

Without the signing identity the app is signed ad hoc, and macOS sees every rebuild as a new app.
Sign-ins are kept in your Keychain through Apple's `security` tool (as `gh` keeps its tokens), so
a rebuild doesn't ask for Keychain access again. The first run after updating from an older
Junction asks once per saved sign-in, to move it.

## Features

The screenshots use made-up data (a "Lumen" bookings product); see [Screenshots](#screenshots).

### The board

Your sprint's Jira tickets in five columns. **Needs me** pulls forward anything waiting on you: a
PR with failing CI or conflicts, a review you were asked for, an agent waiting for input. Each card
shows its pull requests' CI and approvals and its agent's status. A widget in the bottom-left
corner has OpenCode sessions not tied to a ticket and the next meeting with a Join button; its
header unfolds the rest of the day.

![The board](docs/screenshots/board.png)

Or as a list, switched in the toolbar: a section per column, folded with a click, and a row per
ticket with what needs you, its status, pull requests and agent on one line under the summary.

![The board as a list](docs/screenshots/board-list.png)

### Ticket detail

Select a card for its status, assignee, pull requests and description, with Open in Jira and
Start agent.

![A ticket's detail](docs/screenshots/detail.png)

### Start an agent on a ticket

Pick a checkout, a model and optionally a fresh worktree, add notes, and Junction starts an
OpenCode session that reads the ticket and the codebase and comes up with a plan. Or connect a
session you already started elsewhere: Connect existing lists OpenCode's sessions, the ones
naming the ticket first, and the one you pick shows under the ticket from then on.

![The Start agent dialog](docs/screenshots/start-agent.png)

### Chat with the agent

The agent's chat opens beside the board: its transcript, tool calls and code, with permission
requests answered in place.

![An agent asking permission to run tests](docs/screenshots/agent-live.png)

Questions with options, too:

![An agent asking a question](docs/screenshots/agent-question.png)

The agent's plan shows as a pill over the composer, its full list a click away. The chat also has
Find (⌘F), rewind and fork from any prompt, `@` mentions for files, skills and subagents, `/`
commands, and a suggested next prompt when a run finishes.

![The agent's plan](docs/screenshots/agent-todos.png)

### Commit suggestions

Agents suggest commits instead of making them. Each one lands in a tray over the composer with
Open diff and Commit, and is marked when its files changed since it was suggested.

![Suggested commits](docs/screenshots/agent-commits.png)

Pull requests work the same way: the agent suggests the title, description and base (or an update
to the session's open one), you edit it in a popover, and Junction pushes the branch and opens it
with `gh` as your GitHub account.

![A suggested pull request](docs/screenshots/agent-pr-open.png)

### Usage limits

The chat composer shows the session's context usage beside the send button: tokens in the context
window and their share of it. A click opens Claude Code's and Codex's plan limits: what's left in
each window and when it resets.

![Usage limits](docs/screenshots/usage.png)

### Updates

Junction builds its own updates while you work and installs one when you press Restart. Two
sources:

- **master**: a check (every 30 minutes, or Junction > Check for Updates…) fetches
  `origin/master` and lists the commits the running build doesn't have. Junction builds them in a
  worktree of its own, so your checkouts are never touched.
- **An agent's changes**: an agent working in a Junction checkout calls the `junction` MCP's
  `install_build` when a change is done, and Junction builds that folder as it is, uncommitted
  changes included.

Builds share one target directory in `~/Library/Caches/Junction`, so after the first they're
incremental. Restart hands the build to `scripts/install-app --staged`, which swaps the app
bundle, opens the new build, and puts the old one back if the new one doesn't start. Agents keep
running through it: they run in the OpenCode service, not in Junction.

![An agent's build ready to restart onto](docs/screenshots/update-ready.png)

### Settings and themes

Connections for Jira, GitHub, Google Calendar, OpenCode and usage limits; which models agents can
use; which column each Jira status goes in.

![Settings › Connections](docs/screenshots/connections.png)

Light or Dark, with an accent colour of your choice. The chat follows it.

![Light theme](docs/screenshots/light.png)

![Light with a teal accent](docs/screenshots/agent-accent.png)

## Develop

```sh
rune dev
```

`GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` in the environment override the Google client saved
in setup.

## Verify

```sh
rune check
cargo test
cargo run -- --snap target/out.png
```

## Screenshots

The screenshots in `docs/screenshots` are Junction's headless scenes, rendered from fixture data:

```sh
cargo build
for scene in board board-list detail start-agent agent-live agent-question agent-todos agent-commits agent-pr-open usage update-ready connections light agent-accent; do
  target/debug/junction --scene $scene --snap docs/screenshots/$scene.png
done
```
