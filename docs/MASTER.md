# Junction Master

## What is it?

A centralised agent that manages all junction functionalities. The user interacts with it to manage their sessions and active work. It will also manage automations, and what PRs are being watched. Junction already has PR watching functionality, but it is entirely programmatic, nothing agentic involved. This should be kept that way, but the Master will have visibility over this activity. The automations are yet to be implemented and will be implemented as part of this Master work.

## How will users interact with it?

An icon on the top bar of the sessions list which opens a long running opencode session. There, the user can ask the master to spin off new sessions in specific checkouts with an objective. The Master will then manage that session itself, and report findings/responses back to the user. The user can also ask the Master to create new automations for them. See [AUTOMATIONS.md](AUTOMATIONS.md).

## Decisions

### One session, forever

Master is a single OpenCode session that lives for as long as Junction does: the icon always opens the same chat. It runs in a No-checkout session folder of its own and is compacted by OpenCode as it grows.

What must survive compaction lives outside the chat:

- Data Junction already stores (sessions Master started and their objectives, automations, PR watches), read back through Master's tools.
- A notes file in Master's folder (`MASTER_NOTES.md`) for the user's standing preferences and Master's working notes, which Master keeps up to date and rereads after each compaction.

Master's model is a setting (`Settings`), defaulting to the model last picked in the Start agent dialog.

### Tools

Master acts only through `junction` MCP tools, served to the Master session alone (a child session can't start sessions or edit automations):

| Area | Tools |
|---|---|
| Sessions | `list_sessions`, `start_session` (checkout, objective, optional ticket, worktree, model), `send_prompt`, `read_session` (latest reply or recent messages), `stop_session`, `close_session` (stop, delete its OpenCode automations, archive, remove its worktree when clean), `answer_question` |
| Automations | `create_automation`, `list_automations`, `update_automation` (including pause and resume), `delete_automation`, `run_automation_now` |
| PR watching | `list_watches`, `set_watch` (watch, stop, resume; any pull request) |
| Attention | `notify_user` (a system notification) |

Each tool runs the same code as the user's own action: `start_session` takes the Start agent dialog's path (worktree naming, a ticket's first prompt, Jira moves), `send_prompt` the composer's. A session Master starts is recorded like any other, so it shows on the board and PR watching can wake it. Master gets no raw OpenCode API; anything it needs beyond these becomes a new tool.

### Hearing back from its sessions

Sessions Master starts are recorded with a "started by Master" mark. When one of them ends a run (finished, failed, or stopped on a permission or question), Junction wakes Master with a synthetic message, as PR watching wakes a session: queued behind Master's current turn if it's running. The note names the session, says how the run ended and carries its final reply, trimmed, so Master rarely needs `read_session`.

If the user prompts a Master-started session directly, Master is still woken when that run ends, and the note says the user sent the prompt. The user's own sessions never reach Master unless handed over.

Master never polls. If wakes get noisy, Junction batches them into one note.

### Questions and permissions

- **Questions** a child asks (clarifying intent) go to Master, which answers from the objective it gave through `answer_question`, or asks the user in its own chat when it can't tell.
- **Permissions** stay with the user: the usual card and notification, unless auto-accept is on for that checkout. Master is told the child is waiting on the user and can mention it, but can't grant permissions or turn auto-accept on. Auto-accept per checkout is the user's lever for unattended Master sessions.

### Getting the user's attention

Master's chat is the record. Master's own run endings don't post the usual run-finished notification; Master decides what deserves one:

| Event | What the user sees |
|---|---|
| Master replies with routine progress | An unread dot on the Master icon |
| Master calls `notify_user` | A system notification; a click opens Master's chat |
| A Master-started session needs a permission | The usual permission notification |
| A Master-started session finishes or asks a question | Nothing; Master is woken instead |

`notify_user` is also served to automation runs, so an automation can alert the user.

### Where Master's sessions show

In the board's widget, Master's sessions sit in a collapsible Master section of the Sessions list, apart from the user's own, so many of them don't crowd it. Its folded state is kept in `Settings`. A Master session on a ticket also shows on that ticket's card and as a tab over its chat, as any ticket session does, with a small Master mark.

The user can open and prompt any of them directly. The session's right-click menu changes who owns it:

| Action | On | Effect |
|---|---|---|
| Take over | A Master session | Drops the mark: it moves to the user's own sessions, Master stops being woken for it and is told the user took it |
| Hand to Master | One of the user's sessions | Adds the mark at once, with no instruction asked for, and wakes Master with the session. Master reads it (`read_session`) and asks the user in its chat what they want done |

### PR watching

PR watching stays programmatic; Master observes and steers it but never replaces it.

- `list_watches` returns every watched pull request: watching, paused or no session to wake, wakes in a row, and what last woke it (feedback, failing CI, conflict).
- When PR watching wakes a Master session, the note Master gets when that run ends says why it was woken ("woken by PR watching: 2 new review comments").
- `set_watch` watches, stops or resumes a paused watch on any pull request, the user's own included. It sets the same per-PR choice the eye does, so the eye shows Master's change.
## Store

New schema steps in `store.rs`'s `MIGRATIONS`. None of these tables is a cache: they're the user's record.

**`agent_sessions`** gains `owner TEXT NOT NULL DEFAULT ''`: `''` the user's own, `'master'` the Master session itself, `'by-master'` one Master started or was handed, `'automation'` an automation's run (recorded when Junction hears of it; the home session the runs are children of isn't recorded). Take over and Hand to Master flip it between `''` and `'by-master'`. Named `owner` rather than `role`, the column the first Master used (added and dropped in `4a15233`'s migrations).

**`automations`** (scheduling itself is OpenCode's: `docs/AUTOMATIONS.md`)

| Column | |
|---|---|
| `id` | INTEGER PRIMARY KEY |
| `name`, `prompt` | the prompt is a template for event automations (`{pr.url}`, ...) |
| `schedule` | JSON `automations::Schedule`: `{"type": "every", "minutes": 120}`, `{"type": "weekly", "hour": 9, "minute": 0, "days": [1,2,3,4,5]}` or `{"type": "once", "at": "2026-12-19T09:00"}`, turned into OpenCode's trigger (`every`, `cron`, `at`) on approval. Event automations (step 4) add a variant |
| `checkout`, `worktree`, `model` | run settings |
| `allow` | JSON allow-list: OpenCode permission rules |
| `state` | `active`, `paused`, `failing`; pending is a mismatched `approved` |
| `approved` | hash of `prompt` and `allow` as approved; a mismatch means pending |
| `failures` | failed runs in a row; 3 sets `failing` |
| `opencode_id` | its OpenCode automation (`aut_…`) once approved; NULL for event ones |
| `home`, `directory` | its home session and that session's folder, once approved |
| `created_at`, `updated_at` | |

**`automation_runs`**, the runs Junction heard of (OpenCode's skipped and late slots come from its list)

| Column | |
|---|---|
| `session_id` | PRIMARY KEY: the run's child session; kept after cleanup, marked `cleaned` |
| `automation` | its automation's id |
| `outcome` | `running`, `finished`, `failed` |
| `cleaned` | its session was deleted by cleanup |
| `started_at`, `ended_at` | |

Events need no table: each sync round compares with the last in memory, and the first round after launch is the baseline.

**`Settings`** gains Master's model, the Master and Automations sections' folded states, and the run retention in days (7).

## Build order

Each phase ships on its own and is usable without the next.

1. **Master session** (built). The icon over the Sessions list, Master's folder and notes file, `owner`, the session tools (`list_sessions`, `start_session`, `send_prompt`, `read_session`, `stop_session`, `answer_question`), wake notes, the Master section, Master's model setting.
2. **Attention and ownership** (built). `notify_user` and quiet Master run endings with the unread dot, `list_watches` and `set_watch`, Take over and Hand to Master.
3. **Scheduled automations** (built), on OpenCode's scheduler. `automations` and `automation_runs`, home sessions with the allow-list as their permissions, approval, OpenCode automations created, paused, resumed, run and deleted through its API, runs heard through the home session's family and their section, Settings › Automations, cleanup, pausing on failures, Master's automation tools (`create_automation`, `list_automations`, `update_automation`, `delete_automation`, `run_automation_now`).
4. **Event automations.** The event list from sync rounds' comparisons, filters, templates, one run per event (a child of the home session Junction starts itself) with the per-automation cap. Jira's "new comment" needs more from the round: its search (`jira::Jira::tickets`) reads no comments, so it would add the `comment` field's total to the search and read a ticket's newest comments (`Reader::issue`) when the total grows.
