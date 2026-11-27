# Junction

Desktop app that brings together:

- Jira
- GitHub PRs
- T3 Code / Claude sessions
- Google Calendar

See [`PLAN.md`](PLAN.md) and [`AGENTS.md`](AGENTS.md).

## Install

Junction builds from source on your Mac and installs as `~/Applications/Junction.app`.

Needs Rust 1.99.1 or later, the Xcode command line tools (`xcode-select --install`), and the
GitHub CLI (`brew install gh`, signed in with `gh auth login`).

```sh
git clone <this repo> && cd junction
cp .env.example .env              # add GOOGLE_CLIENT_ID and GOOGLE_CLIENT_SECRET
scripts/create-signing-identity   # once per Mac; asks for your password
scripts/install-app
```

Run `scripts/install-app` again after pulling to rebuild; it replaces the installed app and
relaunches it if it's running. Turn on launch at login from the app menu: Junction > Open at Login.

The build reads `.env` from the clone's path, so keep the clone where it is after installing.
Without the signing identity the app is signed ad hoc, and macOS asks for Keychain access again
after every rebuild.

## Develop

```sh
rune dev
```

## Verify

```sh
rune check
cargo test
cargo run -- --snap target/out.png
```
