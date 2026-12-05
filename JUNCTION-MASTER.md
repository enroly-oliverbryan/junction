# Junction Master

One long-running OpenCode session that watches everything Junction syncs, hears from every other session, and acts on what changes: queueing work into ticket sessions, starting new ones to fix things, and keeping the user up to date. Its chat is also the user's activity feed.

## Decisions

- **Wakes once per sync round with changes.** GitHub and Jira sync together, every 120 s. After a round finishes, the changes since the last round go to the master as one digest. A round with no changes sends nothing.
- **Acts without asking, within one rule.** It may start sessions that change files, but never in a folder where another agent is busy (see Busy). If the folder is busy, it queues the work into that folder's session instead.
- **Its chat is the activity feed.** Every digest lands there as a notice row, whether or not it acts. The pinned circle's label counts the digests unread.
- **Remembers through files.** Junction writes a timeline; the master keeps its own notes.
- **Picks compact vs fresh start itself.** At the threshold, Junction asks the master which is better, then applies its answer. The user is never asked.
- **Sessions can reach it.** Ordinary sessions get one tool, `tell_master`. This is the only Junction tool given to every session for the master's sake.
- **Briefs on launch.** Changes made while Junction was closed arrive as a "While you were away" digest.
- **Model and threshold are settings.** The default threshold is 400k tokens.

## Shape

### Its folder

`~/Library/Application Support/Junction/master/` holds:

- `.opencode/opencode.json`: the `junction-master` agent (`mode: primary`, `hidden: true`, `system`: its instructions). The system prompt goes with every request, so compaction can't lose it. Junction writes this file and keeps it current, as it does the `ticket` skill.
- `timeline.jsonl`: written by Junction only.
- `notes.md`: written by the master only.

The master tools are listed only on this folder's `junction` MCP connection, the same way `install_build` is listed only in Junction checkouts (`opencode_live/mcp.rs:19-29`). Each call is also checked against the recorded master's session id, so another session started in this folder gets nothing. The folder's connection lists nothing else: no `suggest_commit`, `suggest_pr`, `session_context` or `tell_master`.

### Its record

The master is an ordinary `agent_sessions` row with a new `role` column (`''`, `master`, `master-archived`), added as a new `MIGRATIONS` step. Because it's an ordinary row, watching, the chat, notifications and the MCP folders all work unchanged.

The master is filtered out of:

- the board's cards and Needs me (`board_sessions`)
- the widget's normal rows (`widget_sessions`)
- Connect existing
- Disconnect

## Signals

### Sync round

GitHub then Jira, as one round, every 120 s. Jira already waits on GitHub's PR keys. Refresh runs a round straight away.

### Diff

At the end of each round, Junction compares the new tickets and PRs with the previous round's (`Worker::finished`, before `replace_prs` / `replace_tickets`). The previous round is saved in the store, so the first round after launch compares with how things were when Junction closed. That comparison is the "While you were away" digest.

Changes that count:

| Pull requests | Tickets |
| --- | --- |
| CI to Failing (with the failing check names), CI back to Passing after a failure | status moved (column change) |
| conflicts appeared / cleared | assigned to me / unassigned |
| merged, closed without merging | flagged / unflagged |
| review decision changed, approvals met | appeared on the board / left it |
| review requested of me | |
| draft to ready | |
| new push (`headRefOid`) | |
| opened | |

Ignored: CI going to Pending, `updated` bumps, description edits.

GitHub fetch additions: `state`, `headRefOid`, and the failing checks' names. The names are already fetched for my PRs (`checkSuites`) but collapsed to one CI state.

### Session events

Junction also collects these between rounds and sends them with the next digest:

- a run finished or failed
- a question or permission asked
- a commit or PR suggested
- `tell_master` messages

`tell_master` waits for the next digest too. It's at most 2 minutes, and it keeps the master to one wake per round.

### Delivery

A digest goes in as a synthetic message (`POST /api/session/{id}/synthetic`) with:

- `text`: the full digest, grouped by ticket, naming the ticket's sessions and their state
- `description`: one line for the chat, e.g. "LUM-12 CI failing, LUM-9 merged, and 2 more"
- `metadata.source: "junction"`
- `id`: the round's id, so a retry never double-delivers

## Tools

### Master only

| Tool | Does |
| --- | --- |
| `board` | Tickets, their PRs (CI, reviews, conflicts), their sessions with state and folder, pending suggestions. |
| `session_transcript` | A session's recent messages, with the briefing stripped. |
| `ticket` | A ticket from Jira, through `session_context`'s reader. |
| `message_session` | Sends a synthetic to another session, shown there as "From Master: …". Defaults to `queue` (picked up when its run ends). `urgent: true` steers it into the running turn. |
| `start_session` | Starts a session: a ticket or none, plus either a folder (for work on an existing branch) or a checkout with an optional new worktree, and a prompt. Refused when the folder is busy, and the refusal names the busy session so the master can `message_session` it instead. |
| `stop_session` | Stops a session's run and the background jobs it left. |
| `recommend_reset` | `compact` or `fresh`, with a reason. Only used when Junction asks (see Compaction). |

### Every session

| Tool | Does |
| --- | --- |
| `tell_master` | A message for the master, delivered with the next digest under the sending session's name. |

### Busy

A folder is busy when any session in it (recorded or not):

- is running, including subagents and background shells
- is waiting on a question or permission
- or the folder has uncommitted changes or pending commit suggestions

Junction enforces this inside `start_session`, not the master's instructions.

The master doesn't get: answering other sessions' permissions or questions, moving Jira tickets, merging.

## Timeline and notes

- `timeline.jsonl` is one line per event: every digest sent (with its changes), every master tool call and its result, and every compaction or fresh start. Junction appends it, so nothing depends on the master remembering to.
- `notes.md` holds the master's unfinished business ("waiting on LUM-12's CI before telling its session"). Its instructions say to keep it current and to read it, and the timeline's last day, on a fresh start.

## Compaction

1. After each of the master's runs ends, Junction reads its newest messages (`GET /api/session/{id}/message?limit=5&order=desc`) and takes the newest step's tokens, all kinds summed (0 when a compaction follows it, finished or running). It's usually not the focused chat, so the chat's own usage reading doesn't see it.
2. At the threshold (Settings, default 400k), with nothing outstanding, Junction sends a synthetic (kind `reset-ask`, `resume`) asking: compact, or fresh start? Compact suits being in the middle of something big; fresh start suits a quiet moment, since the notes and timeline carry what matters. It's told to update `notes.md` before answering fresh. No second ask while one is unanswered, an answer is unapplied or a fresh start is under way.
3. The master answers with `recommend_reset`. Junction always applies it, never asking the user, once the master's run has ended (OpenCode refuses to compact a running session):
   - **Compact:** `POST /api/session/{id}/compact` with the model it runs (else the master's model from Settings). The compaction shows as its own row.
   - **Fresh start:** a new session in the master folder becomes `role = master`, and the old one becomes `master-archived` (kept, not shown, not watched). Its first message is a synthetic (kind `fresh-start`) telling it to read its notes and the timeline's last day. Digests built meanwhile wait and go to the new one; its chat, if on show, shows the new one. If the fresh start fails, Junction compacts the old one instead.
4. If the master doesn't answer within 5 minutes, Junction compacts (once it's idle). OpenCode's own auto-compaction stays on as the last fallback.
5. The timeline gets `reset-ask` (once delivered) and `reset` (`choice`, `reason`, and `old`/`new` for a fresh start or `timed_out` for a compaction).

## UI

- **Circle:** an accent-coloured circle pinned in the sessions header of the board's widget, visible when the list is folded. It shows a hub mark and the master's state dot; its accessibility label counts the digests unread (since it was last opened). A press opens its chat alone in the side pane, as a standalone session's does.
- **Header:** "Master", no rename, no Disconnect.
- **Rows:** digests, `tell_master` messages and resets render as notice rows, not user bubbles. opencode-kit already renders synthetics this way.
- **Ticket chats:** the master's messages show as "From Master: …" notice rows.
- **Settings › Connections › Master:** on/off, model (same picker as the Start agent dialog), and compaction threshold (default 400k).

## Code layout

`src/master/`:

| File | Holds |
| --- | --- |
| `mod.rs` | The UI side: the circle, opening, settings, delivering digests |
| `reset.rs` | Reading its tokens, asking compact or fresh, applying the answer |
| `signals.rs` | The snapshot diff (pure, unit-tested) |
| `digest.rs` | Grouping changes into a digest's text and description |
| `timeline.rs` | The timeline file |
| `folder.rs` | Writing the folder's agent config, creating the session (first and fresh) |
| `busy.rs` | The busy check |

The master tools live in `src/sources/master_tool.rs` (and `tell_master_tool.rs`), following `commit_tool.rs`'s pattern. Delivery and reading the master's tokens run on the live thread.

## Build

| Step | What | Depends on |
| --- | --- | --- |
| 1 | One sync round, GitHub then Jira, every 120 s | - |
| 2 | Snapshot diff + persisted snapshot + GitHub field additions | 1 |
| 3 | Master folder, agent config, `role` migration, session creation, circle, chat header, settings | - |
| 4 | Digest delivery via synthetic, timeline, unread count | 2, 3 |
| 5 | Master tools + busy check | 3 |
| 6 | `tell_master` | 4 |
| 7 | Compaction flow | 4, 5 |

One step at a time, in this checkout, in the order above. No worktrees. The steps share files (`store.rs`'s migrations, `settings.rs`, `sync.rs`), so running them in parallel in one folder would collide.

## Verified (OpenCode 2.4.4)

- **Project-level agents work.** A folder's `.opencode/opencode.json` `agents.junction-master` (with `system`) is used by a session created there with `agent: "junction-master"`. `POST /api/session` doesn't validate the agent name, so a misplaced folder fails silently. Check the reply's `agent` and the folder's config.
- **Synthetic messages work.**
  - `POST /api/session/{id}/synthetic` with `{id, text, description, metadata, resume}`.
  - `id` must be a message id (`msg_…`, `opencode_kit::client::ids::message_id`). Re-sending one returns the original unchanged.
  - `resume: false` leaves it in `GET /api/session/{id}/inbox` without waking the session, and it's delivered with the next run.
  - The transcript lists it as `type: "synthetic"` with `payload.{text, description, metadata}`.
- **Tokens:** each assistant message carries `tokens {input, output, reasoning, cache {read, write}}`. Junction reads the master's latest one after each of its runs ends (`GET /api/session/{id}/message?limit=5&order=desc`).
