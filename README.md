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

Everything can be changed later in Settings (⌘,), which also has the quick note shortcut and
which column each Jira status goes in.

Run `scripts/install-app` again after pulling to rebuild; it replaces the installed app and
relaunches it if it's running. Turn on launch at login from the app menu: Junction > Open at Login.

Without the signing identity the app is signed ad hoc, and macOS sees every rebuild as a new app.
Sign-ins are kept in your Keychain through Apple's `security` tool (as `gh` keeps its tokens), so
a rebuild doesn't ask for Keychain access again. The first run after updating from an older
Junction asks once per saved sign-in, to move it.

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
