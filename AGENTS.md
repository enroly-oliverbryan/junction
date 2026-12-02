# AGENTS.md

## Project

Junction is a desktop application that brings together:

- Jira
- GitHub PRs
- OpenCode agent sessions, started from tickets
- Google Calendar

Layout:

- `src/` - the app crate (single crate, Rune pinned to `17d203e`)
  - `main.rs` - `State`, app wiring (one window), the keys the board takes (arrows walk the cards, Escape closes the detail)
  - `shortcuts.rs` - the Shortcuts dialog (⌘/, Help > Keyboard Shortcuts): every shortcut Junction takes, grouped General, Board, Chat and Composer. The chat's labels come from opencode-ui's keymap (`Bind`), the app's own are `rune::Keybind` chords, all drawn as opencode-ui's keycap chips. Add a row when adding a shortcut
  - `scenes.rs` - headless scenes and their fixtures, listed in `scenes::ALL` (`board`, `board-list`, `detail`, `detail-list`, `detail-env`, `light`, `custom`, `board-loading`, `others`, `meeting-now`, `calendar-sign-in`, `sign-in`, `setup`, `settings`, `settings-models`, `shortcuts`, `usage`, `update-available`, `update-building`, `update-ready`, `update-failed`, `connections`, `opencode-down`, `start-agent`, `start-agent-models`, `new-session`, `start-agent-empty`, `start-agent-existing`, `agents`, `agent-live`, `agent-chat`, `agent-standalone`, `agent-pushed`, `agent-disconnect`, `agent-custom`, `agent-suggestion`, `agent-commits`, `agent-commit`, `agent-todos`, `agent-find`, `agent-reverted`, `agent-jump`, `agent-mentions`, `agent-commands`, `agent-question`, `agent-model`)
  - `settings.rs` - per-user `Settings` (Jira site, project key, board type, `gh` account, optional integrations, OpenCode checkouts and whether to start its service, the editor file links open in, code block wrapping in the chat, suggested next prompts, which OpenCode events post a system notification, which OpenCode models the Start agent dialog offers, whose plan limits the usage popover reads (Claude Code, Codex), whether master is checked for updates and built straight away and Junction's repository for them, status-to-column overrides, the board's layout (columns or list), the list layout's folded sections, whether others' tickets show, UI zoom, pane widths (the chat's too), whether the calendar widget's day list is open, custom theme), one JSON row in the store's `settings` table
  - `setup.rs` - the setup page (shown until `Settings::ready`, connections only) and the Settings page (⌘,), one view. Settings has tabs (`SettingsTab`): Customisation (theme: Light / Dark / Custom maker, chat: editor, code wrapping and next-prompt suggestions, notifications, columns), Connections (Jira, GitHub, Calendar, OpenCode, Usage limits, and Updates outside first-run setup) and Models (a switch per OpenCode model, by provider; unswitched ones follow OpenCode Desktop's default list, through session-view's model picker)
  - `agent.rs` - starting OpenCode agents from a ticket, or standalone (the + beside Sessions in the board's widget, or ⌘N: any checkout or a folder picked there, which joins the checkouts; no ticket, recorded with an empty ticket key (`AgentSession::ticket`), the dialog's prompt sent as typed, its chat opened, named by OpenCode from that prompt as it runs (the record has the prompt's first line until then and follows OpenCode's title after, `LiveSession::title`); listed under Sessions in the board's widget, disconnected from its chat's header): the Start agent dialog (checkout from `Settings::checkouts`, model, optional worktree, notes, where Enter starts and Shift+Enter is a newline, and files for the first prompt: pasted, dropped on the dialog or picked with its +, attached as the chat's are (`chat::AttachTo`); the model and worktree choices are remembered in `Settings`), its Connect existing mode (the service's top-level sessions Junction doesn't record yet, ones naming the ticket first, searchable; the pick is recorded under the ticket as sent, as a fork is, its checkout named from its folder or the worktree's main repository), and the ticket's agent sessions in its detail pane
  - `agent_live.rs` - the live side of OpenCode sessions: board status (`State::board_sessions`, as `model::Session`s), status, Stop and Open chat on the ticket's detail, and the chat pane's state and focus
  - `chat.rs` - the chat pane `view.rs` puts between the board and the detail: opencode-rune's `session-view` (OpenCode Desktop's timeline, composer and approval/question dock), with `State` as its `TimelineHost`, `ComposerHost` and `DockHost`. A custom theme is registered as an OpenCode theme made from Junction's kit (`sync_theme`), so the chat follows it. File links and file paths in inline code open in the editor from Settings (`editor.rs`). A finished run's suggested next prompt is the empty composer's placeholder (`composer_ghost_text`); Tab or → takes it and Escape dismisses it (`composer_on_key`). A press on the header's title renames the session: a field in its place, Enter or leaving it saves (OpenCode's title, then Junction's record, on the worker: `sync::Command::RenameAgent`; a ticket's session keeps its "KEY: " in front), Escape cancels. The header's Open in (the editor's mark from OpenCode Desktop, or "Open in <editor>" for one without a mark) opens the session's folder in the editor from Settings (Finder without one); its Disconnect (a standalone session's; a broken link) asks first (`agent::disconnect_dialog`, as the × on a ticket's session card does); its Push (an up arrow) pushes the branch the session's folder is on, to its upstream or `origin` (`git::push`, on the worker, never prompting), and is off when there's nothing to push (`git::unpushed`: commits ahead of the upstream as last fetched, or on no remote; read with the suggestions' freshness, `check_commits`, and after a push)
  - `composer.rs` - the chat composer's `@` and `/` menus, from OpenCode Desktop's feature crates (`opencode-feature-mentions`, `opencode-feature-composer-input`'s `slash` and `suggestions`), with `State` as their host: `@` lists the session folder's skills, subagents, OpenCode sessions and the server's file search, `/` the server's commands; a pick puts a pill in the draft, and the send turns pills into the prompt's agents, skills and files and a `/command` draft into a command with arguments. Their client is made from the service's registration (`refresh_menus_server`, on each OpenCode status)
  - `pickers.rs` - the chat composer's model and effort pickers: OpenCode Desktop's (session-view's `pickers`: the model dialog with Recent and favourites, each model's efforts beside its row, the effort menu, ⌘' and ⇧⌘D), with `State` as their `PickerHost`. Their lists come with the Start agent dialog's (`Command::ListModels`, `opencode::Catalog`; OpenCode's `model.json` prefs read once, never written) and Settings › Models decides which models they list. A pick is kept per session and goes with the next prompt (`Prompt::model`), until the session reports running with it (`session.model.selected`, `pickers::settle`)
  - `chat_features.rs` - OpenCode Desktop's session features in the chat with `State` as their host: the agent's plan as a pill over the composer, its list on a press (`opencode-feature-timeline-extras`'s `todos`), the session's context usage left of the composer's send button (the last step's tokens against its model's window, as Desktop's Context plugin reads them through session-view's `usage`; a press opens the plan limits' popover, `usage.rs`), and Find in the transcript (`opencode-feature-find`: ⌘F, ⌘G, ⇧⌘G, its bar under the chat's header, matches lit in the timeline)
  - `history.rs` - a session's history in the chat (`opencode-feature-history`): each prompt's menu (its hover chevron, a native menu on macOS through opencode-ui's popup) with Copy, Fork from here, and Undo or Revert to here. A revert is staged: the prompt and what followed leave the timeline and the prompt goes back in the composer; a bar over the composer offers Undo, and a send commits it (`Write::SendFromRevert`). A fork is recorded under the same ticket (`Command::RecordFork`) and opens in the chat. ⌥⌘[ and ⌥⌘] step through prompts, ⌥⌘G opens Jump to message. The live thread makes the writes and reports them settled
  - `commits.rs` - commit suggestions: agents suggest commits through the `junction` MCP's `suggest_commit` (`sources/commit_tool.rs`) instead of committing, and a tray over the chat's composer lists the session's pending ones with Open diff (the session's folder in the editor from Settings, then the changed files in it), Commit (a popover with the message, editable, and a branch to create when HEAD is detached) and Dismiss, marking one whose files changed since it was suggested. The `suggest_commit` call's row in the timeline has a Commit button too (`TimelineHost::tool_row_action`), matched to its suggestion by message. Git runs on its own thread (`sync::Command::Git`)
  - `notifications.rs` - system notifications (`opencode-feature-notifications`) for Junction's sessions while Junction isn't in front: a permission or question asked, a run finished or failed, each a switch in Settings › Customisation. A click opens the session's chat; a permission's or question's buttons answer it from the notification
  - `usage.rs` - the popover of Claude Code's and Codex's plan limits, opened from the chat composer's context indicator (`chat_features`) and anchored to it (`usage::ANCHOR`), laid out as T3 Code's `LimitWindows` (share left, a bar, countdown), and the Connections section choosing which are read
  - `update.rs` - Junction updating itself, the UI's half: the toolbar's update button (in the window's middle, whether the detail is open or not) and popover (master's new commits, the build under way, Restart, a build's error), Settings › Connections › Updates, and Junction > Check for Updates…. A build comes from master (a check finds commits the installed build doesn't have; built straight away unless that's off) or from an agent's folder (the `junction` MCP's `install_build`, `LiveEvent::BuildRequested`); one at a time, a new one replacing the one under way. Restart saves what's open (`Restore`: the ticket, the chat and its draft, in the store's `settings` table) and starts the installer; the new build reads it back in `setup` and says it's updated, or the old one, put back, says the update didn't start
  - `editor.rs` - the editor file links open in: OpenCode Desktop's installed macOS editors (opencode-rune's `open-in`) or the system default; VS Code and Cursor open at the line. Settings picks it from a menu of the editors with their app icons (opencode-ui's drawn popup, the one the chat's prompt menus use; macOS's native menus can't show app icons)
  - `fonts.rs` - the window's faces: Inter (variable, from `rune-theme-opencode`) for the UI and Commit Mono for code, app-wide. Commit Mono's four cuts are in `assets/fonts` (SIL OFL, as OpenCode Desktop bundles them), with its weights declared so medium-weight code takes the Regular cut
  - `view.rs` - the main window: toolbar, the board (status columns of cards, or a list with a foldable section per column and a row per ticket, switched in the toolbar) with a widget floating over its bottom-left corner (sessions: every ticket's but a done (Released) one's that isn't running or waiting on me, each with its key, then a divider and standalone ones; today's next meeting and, unfolded, the day), detail pane (rune-kit `SplitView`, no sidebar)
  - `theme.rs` - themes: `Appearance` Dark / Light (rune-kit's neutral kits, Dark with darker grey grounds that the chat's OpenCode theme takes too) or Custom, a `Theme` of five colours (window, panel, card, text, accent) built on `Kit::from_palette`. The window builds its `Kit` with `theme::kit(..)`; Junction's own status colours (`view::red`, `green`, ...) take the kit so they read on light themes too
  - `login.rs` - "Open at Login" in the app menu (`SMAppService.mainApp`), bundled builds only. The one module allowed `unsafe`
  - `model.rs` - normalised items and the status-to-column mapping
  - `store.rs` - SQLite cache at `~/Library/Application Support/Junction/junction.db`. The schema is `MIGRATIONS`, steps recorded in `PRAGMA user_version`: add a step, never edit one that shipped. `agent_sessions` (with `first_prompt_files`, its first prompt's files until sent) and `commit_suggestions` are the tables that aren't a cache: the explicit Jira issue to OpenCode session link, recorded before the first prompt is sent, and the commits agents suggested, until committed or dismissed
  - `sync.rs` - background worker thread (tokio) that runs sources and reports to the UI via `poll`. Its loop never waits on the network: each source's sync and sign-in runs as its own task that takes the source's client and hands it back with its outcome (`Slot`, `Done`), and blocking work goes to the blocking pool. Starting an agent runs on its own thread with its own store connection, since a worktree's setup script can take minutes
  - `log.rs` - errors with no place in the UI: stderr, and `~/Library/Logs/Junction/junction.log` (a Finder-launched app's stderr goes nowhere). Log through `crate::log::error(format_args!(..))`, not `eprintln!`
  - `sources/` - one module per integration (`jira.rs`: Atlassian MCP, OAuth token in the Keychain; `github.rs`: GraphQL as the `gh` account picked in setup, token from `gh auth token`; `google.rs`: Calendar API, the user's own desktop OAuth client in the Keychain (`GOOGLE_CLIENT_ID`/`GOOGLE_CLIENT_SECRET` in the environment override it), refresh token in the Keychain; `oauth.rs`: shared loopback redirect and Keychain secrets, read once per process and kept through `/usr/bin/security` (as `gh` does) so they sit in its `apple-tool:` partition and no rebuild of Junction prompts for them; items an older Junction made are moved to `<service>.v2` on first read; `usage.rs`: Claude Code's and Codex's plan limits, read as T3 Code reads them (Claude Code in stream-json mode, `initialize` then `get_usage`; `codex app-server`, `initialize` then `account/rateLimits/read`), no prompt sent, every 5 minutes and when the popover opens on a read over a minute old; `shell_env.rs`: the login shell's environment, read once, and finding a CLI on its PATH; `git.rs`: git in a session's folder for commit suggestions (a file list's diff against HEAD through a temporary index, its fingerprint, which files changed, the branch, the commit), run with the login shell's environment so hooks find their tools; `self_update.rs`: Junction updating itself, the worker's half: the installed build's revision (`JUNCTION_REV`, `JUNCTION_BRANCH`, `JUNCTION_DIRTY` and, with uncommitted changes, `JUNCTION_TREE`, the tree built, compiled in by `scripts/install-app`), checking `origin/<default branch>` against it (a dirty build counts the commits made from its changes since as in it), building a checkout with `scripts/install-app --stage` (master in Junction's own worktree, `~/Library/Caches/Junction/master`; every build in one target directory there; output in `~/Library/Logs/Junction/update-build.log`), starting the staged installer detached, and the `junction` MCP's `install_build` tool, served only in Junction checkouts; `commit_tool.rs`: the `junction` client MCP's `suggest_commit` tool (its description, and a briefing sent with each session's first prompt but not shown in the chat, are how agents learn they suggest commits rather than make them; in a Junction checkout the briefing also tells them to call `install_build` once a change is done and `cargo test` passes) and what a call does; `opencode_service.rs`: starts `opencode serve --service` (detached, with the login shell's environment) when the service isn't running and Settings allows it, its output in `~/Library/Logs/Junction/opencode-service.log`; `opencode_live/`: a thread on `opencode-kit`'s `EventHub` (the OpenCode event stream; `live.rs` holds the family and status rules, no IO, `mcp.rs` the `junction` client MCP, `suggest.rs` next-prompt suggestions) reporting the recorded sessions' status (running while a run or a background job it left, such as a shell, goes on), pending approvals and questions, staged reverts, and the focused transcript, passing on the events notifications and Rewind need (`LiveEvent::Notice`, `Settled`, `Reverted`) and making Rewind's and Fork's writes (`LiveCommand::Write`, answered by `LiveEvent::Written`); it also serves the `junction` client MCP on the recorded sessions' folders (`LiveCommand::Folders`), taking `suggest_commit` (`LiveEvent::CommitSuggested`) and, in Junction checkouts, `install_build` (`LiveEvent::BuildRequested`) from their families only; as each run finishes it asks `/api/session/{id}/generate` (transient, history untouched) for the next prompt, as T3 Code samples Codex's thread; `opencode.rs`: probes the local OpenCode V2 service's `/api/info` through `opencode-kit` (opencode-rune's client, a git dependency pinned to an opencode-rune commit on Junction's Rune rev), found via its `service.json` registration. Also creates a ticket's session (optionally in a new worktree) and sends its first prompt, `@ticket <url>` and the dialog's notes with the service's `ticket` skill attached (Junction's own, `skills/ticket/SKILL.md`, is written to `~/.config/opencode/skills/ticket` when the service has none), and lists the service's sessions for Connect existing)
- `skills/ticket/SKILL.md` - Junction's `ticket` skill, what a ticket's first prompt (`@ticket <url>`) runs; compiled in by `sources/opencode.rs`
- `scripts/install-app` - release build installed as `~/Applications/Junction.app` (`dev.junction.app`) via Rune's `scripts/mac-app`; relaunches a running copy, and puts the old bundle back if the new one doesn't start. In two halves for Junction's own updates: `--stage DIR` builds into a self-contained DIR (binary, icon, Rune's installer, the script itself, the revision), `DIR/install-app --staged DIR` installs it. Stamps the build's revision (`JUNCTION_REV` and co.) unless they're set. Signs with `MAC_APP_SIGN`, else the self-signed "Junction Dev" identity in the login keychain (falls back to ad hoc), so macOS sees each rebuild as the same app. Keychain secrets don't depend on it (`oauth.rs`). A Finder launch has a bare PATH: `gh` falls back to `/opt/homebrew/bin` and `/usr/local/bin`
- `assets/icon.svg` - the app icon, the single source. `scripts/make-icon` rasterises it with `examples/render_icon.rs` (resvg) and `iconutil` into `Junction.icns` in the target directory (`CARGO_TARGET_DIR`, else `target/`), which `install-app` passes to `mac-app --icon`. Unbundled runs (`cargo run`) set the Dock icon from the SVG at launch with `rune::set_app_icon`
- `scripts/update-opencode-rune` - moves Junction to opencode-rune's latest `dev` (or a given commit) and the Rune it builds against: every opencode-rune and Rune pin in `Cargo.toml`, Rune's `[patch.crates-io]` list at that rev, the short revs these docs quote, `Cargo.lock`, and the rune CLI at the new Rune rev (installed whenever it's at another); then `rune check`, `cargo test` and the chat scenes rendered to `target/opencode-rune-update/`. `--dry-run` says what would change
- `scripts/create-signing-identity` - makes the self-signed "Junction Dev" code-signing identity in the login keychain, once per Mac (asks for the password to trust it)
- `docs/screenshots/` - the README's screenshots, rendered from the headless scenes (the README's Screenshots section has the command). Scene fixtures are a made-up "Lumen" product (`LUM-` keys, `lumen-labs/lumen`, Sam Rivera), not Enroly data, so screenshots can be shared; keep new fixtures that way
- `examples/spike_jira.rs` - M0 spike: Atlassian MCP OAuth + Jira. Spike-only crates are dev-dependencies
- `todo.md` - known gaps and next steps

Slack was planned and dropped; see the end of `PLAN.md`. T3 Code sessions were read from T3's state database until OpenCode replaced them (`OPENCODE.md`).

Junction is for Enroly colleagues: Enroly values (the Atlassian site match, the `ENROLY` project, its workflow statuses, cas-shield feature envs) are defaults, and anything account-specific is a setting. Don't hardcode a new per-user value; add it to `Settings`.

See [`PLAN.md`](PLAN.md) for scope, layout, integrations and milestones.

## Stack

Junction is a Rust app built on [Rune](https://github.com/anomalyco/rune), a native GPU-rendered UI framework (macOS, Windows, Linux, iOS, web) with its own renderer, text, layout and springs.

### Rune references

Read these before writing UI code:

- [`examples/hello`](https://github.com/anomalyco/rune/tree/dev/examples/hello) - minimal app, the starting point
- [`examples/README.md`](https://github.com/anomalyco/rune/blob/dev/examples/README.md) - every example grouped by what it teaches, with headless commands
- [`crates/rune/README.md`](https://github.com/anomalyco/rune/blob/dev/crates/rune/README.md) - framework docs, including "Depending on Rune"
- [`crates/rune-kit/README.md`](https://github.com/anomalyco/rune/blob/dev/crates/rune-kit/README.md) - prebuilt components
- [`crates/rune-cli/README.md`](https://github.com/anomalyco/rune/blob/dev/crates/rune-cli/README.md) - the `rune` CLI

Look for an existing Rune primitive or `rune-kit` component before building one by hand.

### Depending on Rune

- Rune is pre-release. Depend on it by git with a pinned `rev` from the `dev` branch (`dev` is never rewritten). Don't use a floating branch.
- Cargo doesn't inherit `[patch.crates-io]` from dependencies. The workspace root `Cargo.toml` must carry Rune's full `[patch.crates-io]` block (winit, wgpu-hal, naga, parley_engine, accesskit_*, etc.), with every entry on the same git URL and `rev` as `rune`.
- When bumping `rev`, copy the current `[patch.crates-io]` list from Rune's `Cargo.toml` at that rev, then run `rune check`. opencode-rune's crates must be on the same Rune rev: `scripts/update-opencode-rune` moves the two together and does all of this.
- Match Rune's toolchain: see its `rust-toolchain.toml` at the pinned rev.

### CLI

Install the CLI at the same rev as the dependency:

```sh
cargo install --git https://github.com/anomalyco/rune --rev <rev> rune-cli
```

- `rune new <name>` - scaffold an app with pins, patches, hot-reload profile and a headless test
- `rune dev` - hot-reload / watch-and-restart dev loop
- `rune check` - verify the git URL, rev, patch list and `Cargo.lock` match, then `cargo check`
- `rune doctor` - check toolchain and platform prerequisites

### Verifying UI changes headlessly

Debug builds include Rune's headless CLI. Use it to check your own work instead of asking the user to look at the app:

- `cargo run -- --snap target/out.png` - render a PNG (add `--scene <name>`, `--theme dark`, `--at <seconds>` as needed)
- `cargo run -- --tree` - dump the element tree as JSON
- `cargo run -- --script <file>` - drive the app with scripted input (click, type, key, scroll, etc.)
- `--list-scenes`, `--list-windows`, `--trace`, `--video`, `--html` are also available

Give interactive elements a `.key(..)`, and a `.role(..)` and `.label(..)` where relevant, so scripts and the tree can address them. After a UI change, render a PNG and inspect it before reporting the change as done.

When a task is finished, present the relevant screenshot(s) to the user in your final message.

### Upstream issues

Rune doesn't accept pull requests. Report bugs or missing features as issues on [anomalyco/rune](https://github.com/anomalyco/rune/issues). Ask the user before filing one.

## Git

- All git operations in this repo must use the `hex248` GitHub account.
  - `user.name`: `hex248`
  - `user.email`: `65399431+hex248@users.noreply.github.com`
  - Credentials come from `gh auth token --user hex248` via the repo-local credential helper.
- Check `git config --local user.name` before committing. Never commit with a work identity.
- When using `gh`, run it as `hex248` (for example `GH_TOKEN="$(gh auth token --user hex248)" gh ...`).

## Conventions

- Keep this file current as the stack and structure change.
- Reuse existing logic before writing new code.
- Text buttons use `ButtonVariant::Outline`. Build them with `view::button(..)`, not `Button::new` directly.
