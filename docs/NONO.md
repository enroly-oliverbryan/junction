# nono sandboxing in Junction

A sketch of how Junction's OpenCode sessions could run inside a [nono](https://nono.sh) kernel sandbox, reusing what `enroly/claude-nono-sandbox` (`claude-nono`) already does for Claude Code.

## What claude-nono gives us

`claude-nono` is a host-side wrapper around `nono run`. Most of it is independent of the agent:

- **Credential denies** (`profiles/claude-base.jsonc`): `~/.ssh`, `~/.aws`, `~/.config/gh`, the login keychain, `~/.config/nono` and the rest, unreadable from inside the sandbox.
- **Brokered credentials** (`lib/credentials.sh`): an 8-hour GitHub App token (`gh_token_acquire`) and aws-vault signing, kept on the host and added to requests by nono's proxy. The sandbox only sees placeholders.
- **Egress**: everything through a logged proxy, a deny list of exfiltration sinks, raw TCP, DNS and `ssh` blocked by the kernel, an `--offline` mode.
- **Command policies**: soft guards on `gh`, `aws`, `curl` and friends.

The Claude-specific parts are the `~/.claude` grants, the Claude token handling, the refused `claude` flags and the rules it appends to Claude's system prompt.

## The constraint

nono sandboxes a process tree from launch, and its grants can't widen while it runs. nono's own OpenCode 2 pack runs `nono run --profile nolabs-ai/opencode -- opencode --standalone`, so the server that runs the tools is inside the sandbox. nono's docs warn that a client attached to an outside server is not contained.

Junction is a client of the shared background service (`opencode serve --service`, `src/sources/opencode_service.rs`), one process that runs every session's tools in every checkout. Sandboxing has to happen at that server.

## Option 1: the service under nono (recommended first step)

Junction starts the service as `nono run --profile junction-opencode <grants> -- opencode serve --service` instead of bare `opencode serve --service`.

- **Profile** `junction-opencode`: extends `nolabs-ai/opencode` for OpenCode's own paths, and copies `claude-base`'s denies, `deny_domain` list, credential routes and command policies. Kept in `claude-nono-sandbox` beside `claude-base` if its owners agree, so there's one set of rules.
- **Grants**: `--allow` for each of `Settings::checkouts`. Worktrees OpenCode creates outside a checkout need their parent granted too.
- **Credentials**: Junction runs `credentials.sh`'s GitHub (and optionally AWS) steps on the host before launch and passes the same `cred_flags` `claude-nono` builds. The token lasts 8 hours, so Junction restarts the service on expiry (`opencode service restart`), when nothing is running.
- **Provider sign-ins**: OpenCode keeps them in its data folder (`auth.json`), which the pack grants. Moving them behind the proxy, as `claude-nono` does the Claude token, is a follow-up.
- **Settings**: a switch under Connections › OpenCode ("Run in nono sandbox"), plus GitHub and AWS switches. Changing checkouts or switches restarts the service.
- **Agent briefing**: the `sandbox_note` `claude-nono` appends to Claude's system prompt goes in the hidden first-prompt briefing (`sources/commit_tool.rs`) instead.

Trade-off: one sandbox covers every checkout, so a session can read the other repos. Credentials and dotfiles stay out of reach, which is most of the value.

## Option 2: a sandboxed server per checkout

One `nono run ... -- opencode serve` (not `--service`, on its own port) per checkout, granted that checkout only. This matches `claude-nono`'s "this repo only" model.

Junction assumes a single service found through `service.json`. The client, `EventHub`, the `@`/`/` menus, the model pickers, Connect existing and the `junction` client MCP would all need a server per session (`AgentSession` records which). Sessions in different servers no longer share history or sign-ins the way they do now. Only worth it if per-repo isolation is required.

## Things that keep working

- **`junction` MCP** (`suggest_commit`, `suggest_pr`, `session_context`, `install_build`): Junction dials the server's WebSocket (`opencode-kit`'s `client/mcp`), so the sandboxed server makes no loopback call back to Junction and `deny_domain`'s `localhost` entry doesn't touch it.
- **Commit suggestions**: Junction runs git on the host, outside the sandbox, as now.

## Open questions

- Whether nono's macOS profile lets the server listen on loopback for Junction to connect to. If not, the profile needs a listen grant.
- Whether `opencode serve --service` writes `service.json` and its state anywhere the pack doesn't grant.
- How to show a sandbox denial in the chat. nono exits a blocked command with 126 and the rule's name, which reaches the timeline as a failed tool call.
- `--offline` sessions: the proxy allow-list is fixed per launch, so with one service it's every session or none.
