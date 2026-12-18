//! Headless scenes: fixture data for `cargo run -- --snap target/out.png --scene <name>`, the
//! README's screenshots and the UI tests. Fixtures are the made-up "Lumen" product (`LUM-`
//! keys, `lumen-labs/lumen`, Sam Rivera), so screenshots can be shared.

use crate::settings::{self, Settings};
use crate::setup::Form;
use crate::*;

/// A tool call for fixtures.
fn tool_part(id: &str, name: &str, status: opencode_kit::model::ToolStatus, input: serde_json::Value, metadata: serde_json::Value) -> opencode_kit::model::Part {
    let payload = opencode_kit::model::ToolPayload::new(name, input, metadata);
    opencode_kit::model::Part::tool(id, name, status, Vec::new(), payload)
}

/// A tool call whose row's title reads `title`: OpenCode titles a call from its input.
fn titled_tool(id: &str, name: &str, status: opencode_kit::model::ToolStatus, title: &str) -> opencode_kit::model::Part {
    let input = match name {
        "bash" | "shell" | "task" => serde_json::json!({"description": title}),
        "read" | "write" | "edit" => serde_json::json!({"filePath": title}),
        "grep" | "glob" => serde_json::json!({"pattern": title}),
        _ if title.is_empty() => serde_json::json!({}),
        _ => serde_json::json!({"key": title}),
    };
    tool_part(id, name, status, input, serde_json::Value::Null)
}

/// Drops a reply's last part.
fn pop_part(a: &mut opencode_kit::model::Assistant) {
    let mut parts = a.parts.to_vec();
    parts.pop();
    a.parts = parts.into();
}

/// A scene: the name `--scene` takes, and what it sets up.
type Scene = (&'static str, fn(&mut State));

/// Every scene.
pub const ALL: &[Scene] = &[
    ("board", scene_board),
    ("board-list", scene_board_list),
    ("board-loading", scene_board_loading),
    ("detail", scene_detail),
    ("detail-list", scene_detail_list),
    ("detail-env", scene_detail_env),
    ("detail-watch", scene_detail_watch),
    ("light", scene_light),
    ("accent", scene_accent),
    ("meeting-now", scene_meeting_now),
    ("calendar-sign-in", scene_calendar_sign_in),
    ("sign-in", scene_sign_in),
    ("setup", scene_setup),
    ("setup-opencode-update", scene_setup_opencode_update),
    ("settings", scene_settings),
    ("settings-models", scene_settings_models),
    ("settings-master", scene_settings_master),
    ("settings-checkouts", scene_settings_checkouts),
    ("settings-pr-watch", scene_settings_pr_watch),
    ("settings-automations", scene_settings_automations),
    ("automations", scene_automations),
    ("settings-jira-moves", scene_settings_jira_moves),
    ("shortcuts", scene_shortcuts),
    ("usage", scene_usage),
    ("context", scene_context),
    ("update-available", scene_update_available),
    ("update-building", scene_update_building),
    ("update-ready", scene_update_ready),
    ("update-failed", scene_update_failed),
    ("update-done", scene_update_done),
    ("connections", scene_connections),
    ("opencode-down", scene_opencode_down),
    ("start-agent", scene_start_agent),
    ("start-agent-models", scene_start_agent_models),
    ("new-session", scene_new_session),
    ("start-agent-empty", scene_start_agent_empty),
    ("start-agent-existing", scene_start_agent_existing),
    ("agents", scene_agents),
    ("agent-live", scene_agent_live),
    ("agent-chat", scene_agent_chat),
    ("agent-reactions", scene_agent_reactions),
    ("agent-media", scene_agent_media),
    ("agent-standalone", scene_agent_standalone),
    ("master", scene_master),
    ("agent-pushed", scene_agent_pushed),
    ("agent-delete", scene_agent_delete),
    ("agent-disconnect", scene_agent_disconnect),
    ("agent-disconnect-widget", scene_agent_disconnect_widget),
    ("agent-disconnect-menu", scene_agent_disconnect_menu),
    ("agent-accent", scene_agent_accent),
    ("agent-suggestion", scene_agent_suggestion),
    ("agent-subagents", scene_agent_subagents),
    ("agent-subagents-list", scene_agent_subagents_list),
    ("agent-subagent", scene_agent_subagent),
    ("agent-commits", scene_agent_commits),
    ("agent-commit", scene_agent_commit),
    ("agent-commit-wrap", scene_agent_commit_wrap),
    ("agent-pr", scene_agent_pr),
    ("agent-pr-open", scene_agent_pr_open),
    ("agent-pr-update", scene_agent_pr_update),
    ("agent-todos", scene_agent_todos),
    ("agent-queued", scene_agent_queued),
    ("agent-todos-paused", scene_agent_todos_paused),
    ("agent-find", scene_agent_find),
    ("agent-reverted", scene_agent_reverted),
    ("agent-jump", scene_agent_jump),
    ("agent-mentions", scene_agent_mentions),
    ("agent-commands", scene_agent_commands),
    ("agent-question", scene_agent_question),
    ("agent-model", scene_agent_model),
    ("review", scene_review),
    ("review-comment", scene_review_comment),
    ("review-unified", scene_review_unified),
    ("review-long", scene_review_long),
    ("review-commit", scene_review_commit),
    ("terminal", scene_terminal),
];

/// A session's dev server in a terminal beside its chat (`terminal.rs`): its
/// output, the port it serves in the pane's strip, the ticket's header and the board's card.
pub(crate) fn scene_terminal(s: &mut State) {
    use opencode_feature_terminal_surface::ops;
    scene_review(s);
    let sid = s.panel_session().expect("the chat's session").to_owned();
    s.terminals.ports.insert(sid.clone(), 3104);
    let wk = ops::terminal_workspace_key_for_session(s, &sid);
    let prompt = "\x1b[1;34m~/lumen\x1b[0m \x1b[38;5;245mgit:(\x1b[1;36mlum-248-bulk-tags\x1b[0;38;5;245m)\x1b[0m \x1b[1;32m\u{276f}\x1b[0m ";
    let run = format!(
        "{prompt}PORT=$JUNCTION_PORT pnpm dev\r\n\r\n> lumen@0.18.0 dev /Users/sam/work/lumen\r\n> vite --port $PORT\r\n\r\n\
         \x1b[1;32m  VITE v6.2.1\x1b[0m  ready in \x1b[1m412\x1b[0m ms\r\n\r\n\
         \x1b[32m  ➜\x1b[0m  \x1b[1mLocal\x1b[0m:   \x1b[36mhttp://localhost:\x1b[1m3104\x1b[0;36m/\x1b[0m\r\n\
         \x1b[2m  ➜  Network: use --host to expose\x1b[0m\r\n\r\n\
         \x1b[2m10:42:18\x1b[0m \x1b[36m[vite]\x1b[0m \x1b[32mhmr update\x1b[0m \x1b[2m/src/tags/bulk-apply-menu.tsx\x1b[0m\r\n"
    );
    let theme = opencode_feature_terminal_surface::TerminalSurfaceHost::terminal_theme(s, true);
    let config = ::terminal::TerminalConfig { cols: 96, rows: 30, theme: theme.clone(), ..::terminal::TerminalConfig::default() };
    ops::insert_stream_terminal(s, &wk, "pty_run", "Terminal 1", 0, config, None, run.as_bytes());
    let config = ::terminal::TerminalConfig { cols: 96, rows: 30, theme, ..::terminal::TerminalConfig::default() };
    let tests = format!("{prompt}pnpm test tags\r\n\x1b[1;32m ✓\x1b[0m test/tag-service.test.ts \x1b[2m(12 tests)\x1b[0m 38ms\r\n\r\n\x1b[2m Test Files \x1b[0m \x1b[1;32m1 passed\x1b[0m\r\n{prompt}");
    ops::insert_stream_terminal(s, &wk, "pty_tests", "Terminal 2", 2, config, None, tests.as_bytes());
    s.terminals.serving.insert(sid.clone(), vec![3104]);
    s.terminals.tabs.insert(sid.clone(), crate::terminal::Tab::Terminal("pty_run".into()));
    s.agents.live.composer.focused = false;
}

/// The review beside the chat (`review/`): the session's three changed files, the first's
/// diff split.
pub(crate) fn scene_review(s: &mut State) {
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    s.review.fixture = review_fixture();
    // The board as a 1600-wide window lays it out beside the side pane, which the review's
    // width leaves room for.
    s.board_w = 940.0;
    s.toggle_review();
}

/// A comment on the diff's lines: under them, and waiting in the composer as a card.
pub(crate) fn scene_review_comment(s: &mut State) {
    use opencode_feature_annotations::line_comments::{self, Range};
    scene_review(s);
    let sid = s.review_session().expect("the review's session").to_owned();
    let path = "packages/tags/src/bulk-apply-menu.ts".to_owned();
    let mut tx = rune::Tx::default();
    opencode_feature_review::open_for_session(s, &sid, None, None, Some(&path), None, &mut tx);
    let range = Range { start: 14, end: 15, side: Some(rune_kit::diff::Side::New), end_side: None };
    line_comments::add_comment_with_id(
        s,
        &opencode_kit::servers::ServerKey::sidecar(),
        &sid,
        "lc-1".into(),
        path,
        range,
        "Filter archived tags in the query rather than here, so the count matches.".into(),
        Some(opencode_kit::model::CommentOrigin::Review),
        &mut tx,
    );
}

/// A long file's diff, its changes far apart: the overview rail along its right edge marks each
/// change where it is in the diff.
pub(crate) fn scene_review_long(s: &mut State) {
    scene_review(s);
    // As a 2400-wide window lays it out: the review at its own width.
    s.toggle_review();
    s.board_w = 1740.0;
    s.toggle_review();
    let sid = s.review_session().expect("the review's session").to_owned();
    let mut tx = rune::Tx::default();
    crate::review::view::show_file(s, &sid, "packages/tags/src/tag-store.ts", &mut tx);
}

/// The agent suggested two commits, and the review shows the first alone (its tray row's Open
/// diff): its two files' changes, the other commit's left out.
pub(crate) fn scene_review_commit(s: &mut State) {
    scene_review(s);
    let dir = s.agents.sessions[0].directory.clone();
    let suggest = |message: &str, files: &[&str]| model::CommitSuggestion {
        id: 0,
        session: "ses_2".into(),
        directory: dir.clone(),
        message: message.into(),
        files: files.iter().map(|f| f.to_string()).collect(),
        fingerprint: String::new(),
        created_at: view::FIXTURE_NOW,
        state: model::CommitState::Pending,
    };
    s.got_commit(suggest("Filter tags by name in the bulk-apply menu", &["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-service.ts"]));
    s.got_commit(suggest("Test TagService.list's name filter", &["packages/tags/test/tag-service.test.ts"]));
    let id = s.agents.commits.list[0].id;
    s.review_commit(Some(id), &mut rune::Tx::default());
}

/// The review in the unified layout, its file list shut.
pub(crate) fn scene_review_unified(s: &mut State) {
    scene_review(s);
    s.settings.review_split = false;
    s.settings.review_tree = false;
    crate::review::set_style(s, rune_kit::diff::DiffMode::Unified);
}

/// What the review scenes' session changed, as the engine reads a fixture.
fn review_fixture() -> serde_json::Value {
    let (long_patch, long_text, long_adds, long_dels) = long_file_change();
    let menu = "\
diff --git a/packages/tags/src/bulk-apply-menu.ts b/packages/tags/src/bulk-apply-menu.ts
--- a/packages/tags/src/bulk-apply-menu.ts
+++ b/packages/tags/src/bulk-apply-menu.ts
@@ -8,11 +8,14 @@ import { TagService } from \"./tag-service\";
 export function BulkApplyMenu({ selection }: Props) {
   const service = useTagService();
-  const tags = service.list();
+  const [query, setQuery] = useState(\"\");
+  const tags = useMemo(() => service.list({ query }), [service, query]);
 
   return (
     <Menu>
+      <MenuSearch value={query} onChange={setQuery} placeholder=\"Filter tags\" />
       {tags
-        .map((tag) => (
+        .filter((tag) => !tag.archived)
+        .map((tag) => (
           <MenuItem key={tag.id} onSelect={() => apply(selection, tag)}>
             {tag.name}
           </MenuItem>
";
    let service = "\
diff --git a/packages/tags/src/tag-service.ts b/packages/tags/src/tag-service.ts
--- a/packages/tags/src/tag-service.ts
+++ b/packages/tags/src/tag-service.ts
@@ -21,5 +21,8 @@ export class TagService {
-  list(): Tag[] {
-    return this.store.all();
+  list({ query = \"\" }: { query?: string } = {}): Tag[] {
+    const q = query.trim().toLowerCase();
+    return this.store
+      .all()
+      .filter((tag) => q === \"\" || tag.name.toLowerCase().includes(q));
   }
 
   archive(id: string) {
";
    let test = "\
diff --git a/packages/tags/test/tag-service.test.ts b/packages/tags/test/tag-service.test.ts
new file mode 100644
--- /dev/null
+++ b/packages/tags/test/tag-service.test.ts
@@ -0,0 +1,14 @@
+import { describe, expect, it } from \"vitest\";
+import { TagService } from \"../src/tag-service\";
+
+describe(\"TagService.list\", () => {
+  it(\"filters by name, ignoring case\", () => {
+    const service = TagService.withTags([\"Billing\", \"bug\", \"Design\"]);
+    expect(service.list({ query: \"B\" }).map((t) => t.name)).toEqual([\"Billing\", \"bug\"]);
+  });
+
+  it(\"lists every tag without a query\", () => {
+    const service = TagService.withTags([\"Billing\", \"Design\"]);
+    expect(service.list()).toHaveLength(2);
+  });
+});
";
    serde_json::json!({
        "vcs": { "branch": { "current": "lum-142-bulk-apply-filter", "default": "main" } },
        "diffs": { "default": [
            { "file": "packages/tags/src/bulk-apply-menu.ts", "status": "modified", "patch": menu, "additions": 5, "deletions": 2 },
            { "file": "packages/tags/src/tag-service.ts", "status": "modified", "patch": service, "additions": 5, "deletions": 2 },
            { "file": "packages/tags/test/tag-service.test.ts", "status": "added", "patch": test, "additions": 14, "deletions": 0 },
            { "file": "packages/tags/src/tag-store.ts", "status": "modified", "patch": long_patch, "additions": long_adds, "deletions": long_dels },
        ]},
        "file_contents": { "packages/tags/src/tag-store.ts": long_text },
    })
}

/// A long file changed in several places far apart, some of its lines long enough to wrap: for
/// the overview rail along the diff's right edge and folding unchanged lines.
fn long_file_change() -> (String, String, usize, usize) {
    let old: Vec<String> = (1..=220)
        .map(|n| match n % 9 {
            0 => format!("  // Tag store {n}: tags are kept by venue, then by name, so a bulk apply across a large guest list reads each venue's tags once and filters them in memory."),
            3 => format!("  readTags{n}(venue: VenueId): Tag[] {{ return this.byVenue.get(venue) ?? []; }}"),
            _ => format!("  private field{n} = new Map<string, Tag>();"),
        })
        .collect();
    // (old line, what it becomes): replaced, a line added after it, or dropped.
    enum Edit { Replace(&'static str), After(&'static str), Drop }
    let edits = [
        (12, Edit::Replace("  private archived = new Set<TagId>(); // archived tags stay stored but leave every list the menu and the catalog page show to guests")),
        (13, Edit::After("  private query = \"\";")),
        (70, Edit::Drop),
        (71, Edit::Replace("  listVisible(venue: VenueId, query = \"\"): Tag[] { return this.readTags3(venue).filter((t) => !this.archived.has(t.id) && t.name.toLowerCase().includes(query.toLowerCase())); }")),
        (140, Edit::After("  archive(id: TagId) { this.archived.add(id); }")),
        (141, Edit::After("  unarchive(id: TagId) { this.archived.delete(id); }")),
        (205, Edit::Replace("  // Archived tags are skipped by listVisible; readTags still returns them for the admin export, which lists every tag a venue has ever had.")),
    ];
    // The change as a run of context, removed and added lines, each with its line numbers.
    enum Op { Same(usize, usize), Del(usize), Add(usize, String) }
    let (mut ops, mut new, mut n) = (Vec::new(), Vec::new(), 0usize);
    for (i, line) in old.iter().enumerate() {
        let o = i + 1;
        match edits.iter().find(|(at, _)| *at == o).map(|(_, e)| e) {
            Some(Edit::Replace(t)) => {
                ops.push(Op::Del(o));
                n += 1;
                new.push(t.to_string());
                ops.push(Op::Add(n, t.to_string()));
            }
            Some(Edit::After(t)) => {
                n += 1;
                new.push(line.clone());
                ops.push(Op::Same(o, n));
                n += 1;
                new.push(t.to_string());
                ops.push(Op::Add(n, t.to_string()));
            }
            Some(Edit::Drop) => ops.push(Op::Del(o)),
            None => {
                n += 1;
                new.push(line.clone());
                ops.push(Op::Same(o, n));
            }
        }
    }
    // Hunks: each change with 3 lines around it, close ones merged.
    let changed: Vec<usize> = ops.iter().enumerate().filter(|(_, op)| !matches!(op, Op::Same(..))).map(|(i, _)| i).collect();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &i in &changed {
        let (a, b) = (i.saturating_sub(3), (i + 3).min(ops.len() - 1));
        match ranges.last_mut() {
            Some(r) if a <= r.1 + 1 => r.1 = b,
            _ => ranges.push((a, b)),
        }
    }
    let path = "packages/tags/src/tag-store.ts";
    let mut patch = format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n");
    let (mut adds, mut dels) = (0, 0);
    for (a, b) in ranges {
        let span = &ops[a..=b];
        let old_start = span.iter().find_map(|op| match op { Op::Same(o, _) | Op::Del(o) => Some(*o), Op::Add(..) => None }).unwrap_or(1);
        let new_start = span.iter().find_map(|op| match op { Op::Same(_, n) | Op::Add(n, _) => Some(*n), Op::Del(..) => None }).unwrap_or(1);
        let old_len = span.iter().filter(|op| !matches!(op, Op::Add(..))).count();
        let new_len = span.iter().filter(|op| !matches!(op, Op::Del(..))).count();
        patch.push_str(&format!("@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"));
        for op in span {
            match op {
                Op::Same(o, _) => patch.push_str(&format!(" {}\n", old[o - 1])),
                Op::Del(o) => {
                    dels += 1;
                    patch.push_str(&format!("-{}\n", old[o - 1]));
                }
                Op::Add(_, t) => {
                    adds += 1;
                    patch.push_str(&format!("+{t}\n"));
                }
            }
        }
    }
    (patch, new.join("\n") + "\n", adds, dels)
}

/// Settings that make the board show, for scenes and tests.
pub(crate) fn ready_settings() -> Settings {
    Settings {
        jira_site: Some("https://lumen.atlassian.net".into()),
        jira_project: "LUM".into(),
        github_account: Some("samrivera".into()),
        calendar: true,
        opencode: true,
        onboarded: true,
        ..Settings::default()
    }
}

/// OpenCode sessions for the board scenes, with their live state: one waiting on me on
/// LUM-880, one running on LUM-268, a finished one whose ticket isn't on the board, and an idle
/// standalone one.
pub(crate) fn agent_fixtures(s: &mut State) {
    use model::SessionState::*;
    let fixtures = [
        ("ses_t1", "LUM-880", "Invoice preview renders blank for multi-room bookings", WaitingInput),
        ("ses_t2", "LUM-268", "Tag catalog: hide archived tags from the bulk-apply menu", Running),
        ("ses_t3", "LUM-101", "Investigate flaky calendar import test", Finished),
        ("ses_t4", "", "Draft CDK migration notes", Idle),
    ];
    s.agents.sessions = fixtures
        .iter()
        .map(|&(id, key, title, _)| model::AgentSession {
            id: id.into(),
            ticket_key: key.into(),
            service: "mac.local".into(),
            checkout: "lumen".into(),
            directory: "/Users/sam/work/lumen".into(),
            worktree: false,
            title: if key.is_empty() { title.into() } else { format!("{key}: {title}") },
            created_at: view::FIXTURE_NOW - 3600,
            sent: true,
            error: None,
            owner: model::Owner::User,
        })
        .collect();
    s.agents.live.sessions = fixtures
        .iter()
        .map(|&(id, _, _, state)| sources::opencode_live::LiveSession {
            id: id.into(),
            title: String::new(),
            directory: String::new(),
            state,
            pending: vec![],
            model: Some(opencode_kit::model::ModelRef { provider: "openai".into(), id: "gpt-6.2-sol".into(), variant: String::new() }),
            agent: String::new(),
            updated: (view::FIXTURE_NOW - 1200) * 1000,
            idle: None,
            busy: (state == Running).then_some((view::FIXTURE_NOW - 11 * 60) * 1000),
            revert: None,
        })
        .collect();
}

/// Headless scenes with fixture data: `cargo run -- --snap target/out.png --scene board`.
pub(crate) fn scene_board(s: &mut State) {
    s.settings = ready_settings();
    s.form = Form::new(&s.settings);
    s.tickets = view::fixtures();
    s.prs = view::pr_fixtures();
    agent_fixtures(s);
    s.jira.last_ok = Some(1_795_780_000);
    s.github.last_ok = Some(1_795_780_030);
    s.now = view::FIXTURE_NOW;
    s.events = view::event_fixtures();
    s.calendar.last_ok = Some(1_795_780_040);
    // An installed build, so the toolbar's hover names it as people see it.
    s.updates.installed = Some(update::fixture_installed());
}

/// The Shortcuts dialog (⌘/) over the board.
fn scene_shortcuts(s: &mut State) {
    scene_board(s);
    s.shortcuts_open = true;
}

/// The first run's board: nothing from Jira yet, the first sync under way.
pub(crate) fn scene_board_loading(s: &mut State) {
    scene_board(s);
    s.tickets.clear();
    s.prs.clear();
    s.jira = SourceStatus { syncing: true, ..SourceStatus::default() };
    s.github = SourceStatus { syncing: true, ..SourceStatus::default() };
}

/// The board as one list, a section per column.
pub(crate) fn scene_board_list(s: &mut State) {
    scene_board(s);
    s.settings.board = settings::BoardLayout::List;
}

pub(crate) fn scene_detail_list(s: &mut State) {
    scene_detail(s);
    s.settings.board = settings::BoardLayout::List;
}

pub(crate) fn scene_meeting_now(s: &mut State) {
    scene_board(s);
    s.now = view::FIXTURE_NOW + 50 * 60;
}

pub(crate) fn scene_calendar_sign_in(s: &mut State) {
    scene_board(s);
    s.events.clear();
    s.calendar = SourceStatus { needs_sign_in: true, ..SourceStatus::default() };
}

/// The detail scene in the Light theme.
pub(crate) fn scene_light(s: &mut State) {
    scene_detail(s);
    s.settings.appearance = theme::Appearance::Light;
}

/// The detail scene in Dark with an orange accent.
pub(crate) fn scene_accent(s: &mut State) {
    scene_detail(s);
    s.settings.accent = Some("#f97316".into());
}

pub(crate) fn scene_detail(s: &mut State) {
    scene_board(s);
    s.selected = Some("LUM-268".into());
    s.inspector.set_open(true);
}

/// The detail with four pull requests, one per standing of PR watching: watched, paused after
/// its wakes, watched with no session to wake, and not watched.
pub(crate) fn scene_detail_watch(s: &mut State) {
    use sources::pr_watch::Row;
    scene_detail(s);
    let Some(base) = s.prs.iter().find(|p| p.ticket_keys.iter().any(|k| k == "LUM-268")).cloned() else { return };
    let pr = |number: u64, title: &str, ci: model::Ci| model::PullRequest {
        id: format!("lumen-labs/lumen#{number}"),
        number,
        title: format!("LUM-268: {title}"),
        url: format!("https://github.com/lumen-labs/lumen/pull/{number}"),
        ci,
        approvals: 0,
        ..base.clone()
    };
    let paused = pr(8987, "archived tags stay out of search", model::Ci::Failing);
    let unrouted = pr(8988, "migrate archived flags", model::Ci::Passing);
    let off = pr(8989, "copy for the empty menu", model::Ci::Pending);
    let row = |p: &model::PullRequest| Row { pr: p.id.clone(), looked: true, ..Row::default() };
    s.watches = vec![
        Row { wakes: 5, session: Some("ses_x".into()), ..row(&paused) },
        Row { unrouted: true, ..row(&unrouted) },
        Row { watch: Some(false), ..row(&off) },
    ];
    s.prs.extend([paused, unrouted, off]);
}

/// The detail with its pull request on a feature env: Open and copy the admin link.
pub(crate) fn scene_detail_env(s: &mut State) {
    scene_detail(s);
    // Feature envs are cas-shield's; the fixtures' repo isn't.
    s.prs.iter_mut().for_each(|p| p.repo = model::FEATURE_ENV_REPO.into());
}

pub(crate) fn scene_sign_in(s: &mut State) {
    s.jira.needs_sign_in = true;
    s.form.accounts = Some(Err(sources::github::NO_GH.into()));
}

/// First run, part way: Jira connected, GitHub accounts listed, Calendar on without a client.
pub(crate) fn scene_setup(s: &mut State) {
    s.settings.jira_site = Some("https://lumen.atlassian.net".into());
    s.settings.jira_project = "LUM".into();
    s.settings.github_account = Some("samrivera".into());
    s.settings.calendar = true;
    s.form.sites = view::site_fixtures();
    s.form.accounts = Some(Ok(vec![
        sources::github::Account { login: "samrivera".into(), active: true },
        sources::github::Account { login: "sam-personal".into(), active: false },
    ]));
    s.form.opencode_cli = Some(sources::opencode_install::Cli { installed: None, latest: Some("2.4.4".into()) });
}

/// The OpenCode CLI as installed in scenes, at `version`, with 2.4.4 the newest.
fn cli_fixture(version: &str) -> sources::opencode_install::Cli {
    let installed = sources::opencode_install::Installed { path: "/Users/sam/.opencode/bin/opencode".into(), version: version.into() };
    sources::opencode_install::Cli { installed: Some(installed), latest: Some("2.4.4".into()) }
}

/// Setup with OpenCode 1 installed: OpenCode 2 is required, so it offers the update.
pub(crate) fn scene_setup_opencode_update(s: &mut State) {
    scene_setup(s);
    s.form.opencode_cli = Some(cli_fixture("1.19.6"));
}

/// The usage popover open over the chat composer's context indicator, on Claude Code's and
/// Codex's limits.
pub(crate) fn scene_usage(s: &mut State) {
    scene_agent_chat(s);
    s.settings.usage = vec![sources::usage::Provider::Claude, sources::usage::Provider::Codex];
    s.usage.reads = usage::fixture(s.now * 1000);
    s.usage.open = true;
    scene_context_read(s);
}

/// The context popover open over an idle session's context indicator, no plan limits read:
/// its tokens and Compact.
pub(crate) fn scene_context(s: &mut State) {
    scene_agent_live(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Idle;
    l.pending.clear();
    s.settings.usage.clear();
    s.usage.open = true;
    scene_context_read(s);
}

/// The chat's session's context breakdown, read (`context::fixture`).
fn scene_context_read(s: &mut State) {
    let c = &mut s.usage.context;
    c.session = s.agents.live.focused.clone();
    c.key = s.agents.live.transcript_version;
    c.read = Some(Ok(crate::context::fixture()));
}

/// Master two commits past the running build, the update popover open on it.
pub(crate) fn scene_update_available(s: &mut State) {
    scene_board(s);
    s.updates.installed = Some(update::fixture_installed());
    s.updates.remote = Some(Ok(update::fixture_remote(s.now)));
    s.updates.open = true;
}

/// Building master's two new commits.
pub(crate) fn scene_update_building(s: &mut State) {
    scene_update_available(s);
    s.updates.build = Some(update::Build { id: 1, origin: update::Origin::Master, started: s.now - 150, phase: update::Phase::Building("Compiling rune-kit".into()) });
}

/// An agent's build of its Junction worktree, ready to restart onto.
pub(crate) fn scene_update_ready(s: &mut State) {
    scene_update_available(s);
    let version = sources::self_update::Version { rev: "9c2d41e7b0a3f5d8c1e4a7b0d3f6a9c2e5b8d1f4".into(), branch: Some("LUM-268".into()), dirty: true, number: Some(170), past: 1, ..Default::default() };
    let staged = sources::self_update::Staged { dir: "/Users/sam/Library/Caches/Junction/updates/1-9c2d41e".into(), version };
    let origin = update::Origin::Session { session: "ses_t2".into(), directory: "/Users/sam/work/junction-wt/LUM-268".into() };
    s.updates.build = Some(update::Build { id: 1, origin, started: s.now - 200, phase: update::Phase::Ready(staged) });
}

/// Master's build stopped on a compiler error.
pub(crate) fn scene_update_failed(s: &mut State) {
    scene_update_available(s);
    let error = "error[E0425]: cannot find value `agenda` in this scope\n   --> src/view.rs:212:17\n    |\n212 |         .child(agenda)\n    |                ^^^^^^ not found in this scope";
    s.updates.build = Some(update::Build { id: 1, origin: update::Origin::Master, started: s.now - 300, phase: update::Phase::Failed(error.into()) });
}

/// Just restarted onto Version 170: a toast says so.
pub(crate) fn scene_update_done(s: &mut State) {
    scene_board(s);
    let installed = update::fixture_installed();
    s.toast_succeed("Updated to Version 170", installed.label());
    s.updates.installed = Some(installed);
}

/// Master started, with a reply not yet read (its button's unread dot), and the widget's Master section with
/// the session it started on LUM-268 (marked on its card too) and a standalone one of its own
/// waiting on a permission.
pub(crate) fn scene_master(s: &mut State) {
    use model::SessionState::*;
    scene_board(s);
    let base = s.agents.sessions[3].clone();
    s.agents.sessions[1].owner = model::Owner::ByMaster;
    let master = model::AgentSession { id: "ses_m".into(), title: "Master".into(), checkout: "Master".into(), directory: "/Users/sam/Library/Application Support/Junction/master".into(), owner: model::Owner::Master, ..base.clone() };
    let child = model::AgentSession { id: "ses_m1".into(), title: "Audit the booking API's error codes".into(), owner: model::Owner::ByMaster, ..base };
    s.agents.sessions.extend([master, child]);
    let live = s.agents.live.sessions[3].clone();
    s.agents.live.sessions.push(sources::opencode_live::LiveSession { id: "ses_m".into(), state: Finished, ..live.clone() });
    s.agents.live.sessions.push(sources::opencode_live::LiveSession { id: "ses_m1".into(), state: WaitingApproval, ..live });
}

/// Settings › Master, with the service's models listed.
pub(crate) fn scene_settings_master(s: &mut State) {
    scene_settings(s);
    s.settings.opencode = true;
    list_models(s);
    s.form.page = setup::SettingsPage::Master;
}

/// Settings › Models with the service's models listed, two switched from their default and one
/// listed since the switches were seeded (so off).
pub(crate) fn scene_settings_models(s: &mut State) {
    scene_settings(s);
    s.settings.opencode = true;
    list_models(s);
    if let Some(Ok(m)) = &mut s.agents.models {
        let choice = settings::ModelChoice { provider: "opencode".into(), id: "kestrel-free".into() };
        m.list.push(sources::opencode::ModelOption { choice, name: "Kestrel Free".into(), group: "OpenCode".into(), shown_by_default: true });
    }
    s.settings.model_visibility.insert("openai/gpt-6.2-astra".into(), false);
    s.settings.model_visibility.insert("openai/gpt-5.6-luna".into(), true);
    s.form.page = setup::SettingsPage::Models;
}

/// Settings › Checkouts with six folders of sessions without a checkout, and Purge asking first.
pub(crate) fn scene_settings_checkouts(s: &mut State) {
    scene_settings(s);
    s.form.page = setup::SettingsPage::Checkouts;
    s.form.session_folders = Some(sources::session_folders::Usage { folders: 6, bytes: 48_300_000 });
    s.form.confirm_purge = true;
}

/// Settings › Jira with moving tickets on, and a sign-in from before Junction could write.
pub(crate) fn scene_settings_jira_moves(s: &mut State) {
    scene_settings(s);
    s.settings.jira_moves.on = true;
    s.form.jira_may_write = Some(false);
    s.form.page = setup::SettingsPage::Jira;
}

/// Settings › PR watching.
/// Lumen's automations: one pending approval, one active with runs (the latest running), one
/// failing.
fn automation_fixtures(s: &mut State) {
    use sources::automations::{Automation, Outcome, Remote, Rule, Run, Schedule, Snapshot, fingerprint, parse_model};
    let approved = |mut a: Automation| {
        a.approved = fingerprint(&a.prompt, &a.allow);
        a.opencode_id = Some(format!("aut_{}", a.id));
        a.home = Some(format!("ses_home{}", a.id));
        a
    };
    let triage = Automation {
        id: 1,
        name: "Ticket reproduction triage".into(),
        prompt: "Go through the backlog's tickets one by one and run a @demo of each one's steps to reproduce. Skip a ticket whose comments already have a demo. If the steps don't reproduce, show that in the video and mention the reporter in a comment.".into(),
        schedule: Some(Schedule::Every { minutes: 120 }),
        checkout: Some("lumen".into()),
        worktree: true,
        model: parse_model("anthropic/claude-sonnet-4-5"),
        allow: vec![Rule { action: "edit".into(), resource: "*".into() }, Rule { action: "shell".into(), resource: "npm run *".into() }, Rule { action: "jira_addCommentToJiraIssue".into(), resource: "*".into() }],
        state: "active".into(),
        ..Automation::default()
    };
    let digest = approved(Automation {
        id: 2,
        name: "Morning PR digest".into(),
        prompt: "List my open pull requests with their review state and CI, and the ones waiting on my review. Post nothing anywhere: reply with the digest.".into(),
        schedule: Some(Schedule::Weekly { hour: 9, minute: 0, days: vec![1, 2, 3, 4, 5] }),
        allow: vec![Rule { action: "shell".into(), resource: "gh pr *".into() }],
        state: "active".into(),
        ..Automation::default()
    });
    let deps = approved(Automation {
        id: 3,
        name: "Dependency audit".into(),
        prompt: "Run the dependency audit and suggest a commit for each safe upgrade.".into(),
        schedule: Some(Schedule::Weekly { hour: 17, minute: 30, days: vec![5] }),
        checkout: Some("lumen".into()),
        allow: vec![Rule { action: "shell".into(), resource: "npm audit*".into() }],
        state: "failing".into(),
        failures: 3,
        ..Automation::default()
    });
    let now = s.now;
    let run = |session: &str, automation, outcome, ago: i64| Run { session: session.into(), automation, outcome, cleaned: false, started_at: now - ago, ended_at: (outcome != Outcome::Running).then_some(now - ago + 120) };
    let runs = vec![
        run("ses_aut_2_3", 2, Outcome::Finished, 600),
        run("ses_aut_3_3", 3, Outcome::Failed, 3_600 * 20),
        run("ses_aut_2_2", 2, Outcome::Finished, 86_400),
        run("ses_aut_3_2", 3, Outcome::Failed, 86_400 * 7),
        Run { cleaned: true, ..run("ses_aut_2_1", 2, Outcome::Finished, 86_400 * 2) },
    ];
    let remote = [(2, Remote { status: "active".into(), next_due: Some(now + 3_600 * 20), last_run: Some(now - 600), run_count: 3 }), (3, Remote { status: "paused".into(), next_due: None, last_run: Some(now - 3_600 * 20), run_count: 3 })];
    s.automations.snap = Snapshot { automations: vec![triage, digest, deps], runs, remote: remote.into_iter().collect() };
}

/// Settings › Automations: one waiting for approval, one active, one failing.
pub(crate) fn scene_settings_automations(s: &mut State) {
    scene_settings(s);
    s.settings.opencode = true;
    automation_fixtures(s);
    s.form.page = setup::SettingsPage::Automations;
}

/// The widget's Automations section: the latest run of each.
pub(crate) fn scene_automations(s: &mut State) {
    use model::SessionState::*;
    scene_master(s);
    automation_fixtures(s);
    let base = s.agents.sessions[3].clone();
    let live = s.agents.live.sessions[3].clone();
    for (id, title, state) in [("ses_aut_2_3", "Morning PR digest", Idle), ("ses_aut_3_3", "Dependency audit", Failed)] {
        s.agents.sessions.push(model::AgentSession { id: id.into(), title: title.into(), ticket_key: String::new(), owner: model::Owner::Automation, ..base.clone() });
        s.agents.live.sessions.push(sources::opencode_live::LiveSession { id: id.into(), state, ..live.clone() });
    }
}

pub(crate) fn scene_settings_pr_watch(s: &mut State) {
    scene_settings(s);
    s.form.page = setup::SettingsPage::PrWatch;
}

pub(crate) fn scene_settings(s: &mut State) {
    scene_board(s);
    s.settings.columns.insert("code review".into(), model::Column::Doing);
    s.settings_open = true;
    s.form.sites = view::site_fixtures();
    s.form.accounts = Some(Ok(vec![sources::github::Account { login: "samrivera".into(), active: true }]));
    s.form.google_client = Some("1234567890-abcdefghijklmnop.apps.googleusercontent.com".into());
    s.form.editors = Some(vec!["vscode", "cursor", "zed"]);
    s.settings.editor = Some("zed".into());
    s.form.mono_fonts = Some(vec!["Menlo".into(), "Monaco".into(), "Courier New".into()]);
}

/// Settings › OpenCode, connected.
pub(crate) fn scene_connections(s: &mut State) {
    scene_settings(s);
    s.form.page = setup::SettingsPage::OpenCode;
    s.settings.opencode = true;
    s.settings.checkouts = checkout_fixtures();
    let form = Form::new(&s.settings);
    s.form.checkout_names = form.checkout_names;
    s.opencode = Some(sources::opencode::Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
    s.form.opencode_cli = Some(cli_fixture("2.4.3"));
    s.settings.usage = vec![sources::usage::Provider::Claude];
    s.updates.installed = Some(update::fixture_installed());
    s.settings.update_repo = Some("/Users/sam/work/junction".into());
}

/// Checkouts for scenes.
pub(crate) fn checkout_fixtures() -> Vec<settings::Checkout> {
    vec![settings::Checkout::at("/Users/sam/work/lumen"), settings::Checkout { name: "junction".into(), path: "/Users/sam/work/junction".into() }]
}

/// The service listed `model_fixtures`, Settings › Models' switches seeded from them.
fn list_models(s: &mut State) {
    let models = model_fixtures();
    s.settings.seed_models(&models.list);
    s.agents.models = Some(Ok(models));
}

/// Models as the service lists them, for scenes; OpenCode last used GPT-6.2 Sol.
pub(crate) fn model_fixtures() -> sources::opencode::Models {
    let m = |provider: &str, id: &str, name: &str, shown: bool| {
        let group = match provider {
            "openai" => "OpenAI",
            "claude-agent" => "Claude Agent",
            _ => "OpenCode",
        };
        sources::opencode::ModelOption { choice: settings::ModelChoice { provider: provider.into(), id: id.into() }, name: name.into(), group: group.into(), shown_by_default: shown }
    };
    sources::opencode::Models {
        list: vec![
            m("openai", "gpt-6.2-sol", "GPT-6.2 Sol", true),
            m("openai", "gpt-6.2-astra", "GPT-6.2 Astra", true),
            m("openai", "gpt-5.6-luna", "GPT-5.6 Luna", false),
            m("claude-agent", "opus", "Opus", true),
            m("claude-agent", "sonnet", "Sonnet", true),
            m("opencode", "big-pickle", "Big Pickle", true),
        ],
        recent: Some(settings::ModelChoice { provider: "openai".into(), id: "gpt-6.2-sol".into() }),
        catalog: catalog_fixture(),
    }
}

/// The service's lists behind `model_fixtures`, for the chat's model picker.
fn catalog_fixture() -> sources::opencode::Catalog {
    use serde_json::json;
    let effort = json!([{ "id": "low" }, { "id": "medium" }, { "id": "high" }]);
    let m = |provider: &str, id: &str, name: &str, variants: &serde_json::Value| {
        json!({ "id": id, "providerID": provider, "name": name, "type": "chat", "variants": variants, "time": { "released": 0 }, "limit": { "context": 400000 } })
    };
    sources::opencode::Catalog {
        models: json!([
            m("openai", "gpt-6.2-sol", "GPT-6.2 Sol", &effort),
            m("openai", "gpt-6.2-astra", "GPT-6.2 Astra", &effort),
            m("claude-agent", "opus", "Opus", &json!([])),
            m("claude-agent", "sonnet", "Sonnet", &json!([])),
            m("opencode", "big-pickle", "Big Pickle", &json!([])),
        ]),
        providers: json!([
            { "id": "openai", "name": "OpenAI" },
            { "id": "claude-agent", "name": "Claude Agent" },
            { "id": "opencode", "name": "OpenCode" },
        ]),
        agents: json!([{ "id": "build", "mode": "primary" }, { "id": "plan", "mode": "primary" }]),
        config: serde_json::Value::Null,
        prefs: json!({ "recent": [{ "providerID": "openai", "modelID": "gpt-6.2-sol" }] }),
    }
}

/// The detail scene with OpenCode on, two checkouts and the service's models listed.
pub(crate) fn scene_opencode_detail(s: &mut State) {
    scene_detail(s);
    s.settings.opencode = true;
    list_models(s);
    s.settings.checkouts = checkout_fixtures();
    s.form = Form::new(&s.settings);
    s.opencode = Some(sources::opencode::Status::Connected { version: "2.4.3".into(), url: "http://127.0.0.1:4096".into() });
}

/// The Start agent dialog on LUM-268, notes typed.
pub(crate) fn scene_start_agent(s: &mut State) {
    scene_opencode_detail(s);
    s.open_start_agent("LUM-268");
    if let Some(d) = &mut s.agents.dialog {
        d.notes = rune::TextEdit::new("The bulk-apply menu is built in the tag service; leave the catalog page alone.");
    }
}

/// New session (⌘N): the dialog with no ticket, a prompt typed, a screenshot pasted and a file
/// attached.
pub(crate) fn scene_new_session(s: &mut State) {
    scene_opencode_detail(s);
    s.open_new_session();
    if let Some(d) = &mut s.agents.dialog {
        d.notes = rune::TextEdit::new("Add a copy-link button beside each feature env's Open button.");
        d.files.push(opencode_kit::model::Attachment { mime: "image/png".into(), name: "pasted-image-1.png".into(), bytes: vec![0x89, b'P', b'N', b'G'].into(), media: None });
        d.paths.push(opencode_kit::client::PathAttachment { name: "envs.md".into(), mime: "text/plain".into(), path: "/Users/sam/work/lumen/docs/envs.md".into(), mentions: Vec::new() });
    }
}

/// A standalone session's chat open, in a worktree, listed under Sessions on the board.
pub(crate) fn scene_agent_standalone(s: &mut State) {
    scene_agent_chat(s);
    let a = &mut s.agents.sessions[0];
    a.ticket_key = String::new();
    a.title = "Add a copy-link button beside each feature env's Open button".into();
    a.checkout = "junction".into();
    a.worktree = true;
    a.directory = "/Users/sam/.local/share/opencode/worktree/misty-moon".into();
    s.open_chat(&s.agents.sessions[0].id.clone());
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
}

/// The session menu's Delete… asking first.
pub(crate) fn scene_agent_delete(s: &mut State) {
    scene_agent_chat(s);
    s.agents.confirm_delete = s.agents.live.focused.clone();
}

/// A standalone session's branch just pushed: its toast.
pub(crate) fn scene_agent_pushed(s: &mut State) {
    scene_agent_standalone(s);
    s.toast_succeed("Pushed", "junction-copy-link to origin");
    // An editor with a mark, so the header's Open in shows it.
    s.settings.editor = Some("vscode".into());
}

/// A standalone session's Disconnect in the chat's header, asking first in its popover.
pub(crate) fn scene_agent_disconnect(s: &mut State) {
    scene_agent_standalone(s);
    let id = s.agents.sessions[0].id.clone();
    s.ask_disconnect(&id, agent::DisconnectFrom::Chat);
}

/// A session's Disconnect in the board's widget, asking first in its popover.
pub(crate) fn scene_agent_disconnect_widget(s: &mut State) {
    scene_agent_standalone(s);
    s.settings.sessions_open = true;
    let id = s.agents.sessions[0].id.clone();
    s.ask_disconnect(&id, agent::DisconnectFrom::Widget);
}

/// The session menu's Disconnect… asking first, in a dialog.
pub(crate) fn scene_agent_disconnect_menu(s: &mut State) {
    scene_agent_chat(s);
    let id = s.agents.live.focused.clone().unwrap_or_default();
    s.ask_disconnect(&id, agent::DisconnectFrom::Menu);
}

/// The Start agent dialog with its model menu open.
pub(crate) fn scene_start_agent_models(s: &mut State) {
    scene_start_agent(s);
    if let Some(d) = &mut s.agents.dialog {
        d.open_menu = Some(agent::MODEL_MENU);
    }
}

/// The service's sessions for Connect existing: one naming LUM-268, a worktree's, one in
/// another folder, and one Junction already records (ses_t2, on LUM-268).
pub(crate) fn service_session_fixtures() -> Vec<opencode_kit::model::SessionInfo> {
    let x = |id: &str, title: &str, dir: &str, mins: i64| opencode_kit::model::SessionInfo {
        id: id.into(),
        title: title.into(),
        directory: dir.into(),
        updated: (view::FIXTURE_NOW - mins * 60) * 1000,
        ..Default::default()
    };
    vec![
        x("ses_s1", "Why does bulk-apply ignore the archived flag?", "/Users/sam/work/lumen", 12),
        x("ses_s2", "LUM-268 spike: archived tags in the tag query", "/Users/sam/work/worktrees/lumen/quiet-heron", 95),
        x("ses_s3", "Draft the release notes for 4.12", "/Users/sam/work/lumen-docs", 300),
        x("ses_t2", "LUM-268: Tag catalog: hide archived tags from the bulk-apply menu", "/Users/sam/work/lumen", 20),
        x("ses_s4", "Tidy the storybook stories for tag chips", "/Users/sam/work/lumen", 60 * 26),
    ]
}

/// The Start agent dialog's Connect existing mode, with a session picked.
pub(crate) fn scene_start_agent_existing(s: &mut State) {
    scene_opencode_detail(s);
    agent_fixtures(s);
    s.open_start_agent("LUM-268");
    s.agents.service_sessions = Some(Ok(service_session_fixtures()));
    if let Some(d) = &mut s.agents.dialog {
        d.mode = agent::StartMode::Existing;
        d.picked = Some("ses_s2".into());
    }
}

/// The Start agent dialog with no checkouts yet: No checkout is picked.
pub(crate) fn scene_start_agent_empty(s: &mut State) {
    scene_opencode_detail(s);
    s.settings.checkouts.clear();
    s.open_start_agent("LUM-268");
}

/// LUM-268's agents: one started in a worktree, one whose first prompt failed, one starting.
pub(crate) fn scene_agents(s: &mut State) {
    scene_opencode_detail(s);
    let session = |id: &str, worktree: bool, sent: bool, error: Option<&str>| model::AgentSession {
        id: id.into(),
        ticket_key: "LUM-268".into(),
        service: "mac.local".into(),
        checkout: "lumen".into(),
        directory: if worktree { "/Users/sam/.local/share/opencode/worktree/brave-otter".into() } else { "/Users/sam/work/lumen".into() },
        worktree,
        title: "LUM-268: Tag catalog: hide archived tags from the bulk-apply menu".into(),
        created_at: view::FIXTURE_NOW,
        sent,
        error: error.map(String::from),
        owner: model::Owner::User,
    };
    s.agents.sessions = vec![session("ses_2", true, true, None), session("ses_1", false, false, Some("OpenCode isn't answering at http://127.0.0.1:4096"))];
    s.agents.starting.push(("LUM-268".into(), "junction, new worktree".into()));
}

/// A transcript part way through planning, for scenes.
pub(crate) fn transcript_fixture(session: &str) -> opencode_kit::model::Transcript {
    use opencode_kit::model::{Assistant, Message, Part, ToolStatus};
    let tool = titled_tool;
    let reply = |id: &str, parts: Vec<Part>| Message::Assistant(Assistant { id: id.into(), parts: parts.into(), ..Assistant::default() });
    sources::opencode_live::transcript(
        session,
        vec![
            Message::User { id: "msg_1".into(), text: "Read the Jira ticket LUM-268 and this codebase, and come up with a plan.".into() },
            reply(
                "msg_2",
                vec![
                    Part::Text { text: "I'll start with the ticket, then find where the bulk-apply menu gets its tags.".into() },
                    tool("t1", "jira_get_issue", ToolStatus::Completed, "LUM-268"),
                    tool("t2", "grep", ToolStatus::Completed, "bulkApply|archived"),
                    tool("t3", "read", ToolStatus::Completed, "packages/tags/src/bulk-apply-menu.ts"),
                    Part::Text {
                        text: "The menu lists tags from `TagService.list()`, which has no **archived** filter. The catalog page uses the same call, so the filter belongs in the menu's query, not the service.\n\nFiles:\n\n- `packages/tags/src/tag-query.ts`\n- `packages/tags/src/bulk-apply-menu.ts`\n\nThe query would become:\n\n```ts\nconst tags = await TagService.list({ venueId, includeArchived: false, orderBy: { field: \"name\", direction: \"asc\" } });\n```".into(),
                    },
                    tool("t4", "bash", ToolStatus::Running, "Run the tag service tests"),
                ],
            ),
        ],
    )
}

/// LUM-268's agent waiting on approval to run tests, its transcript in focus; another
/// card's agent asking a question.
pub(crate) fn scene_agent_live(s: &mut State) {
    scene_agents(s);
    crate::pickers::load_catalog(s, &model_fixtures().catalog);
    s.agents.starting.clear();
    s.agents.sessions.retain(|a| a.sent);
    let permission = opencode_kit::model::parse_permission(&serde_json::json!({
        "id": "per_1", "sessionID": "ses_2", "action": "bash",
        "resources": ["pnpm --filter @lumen/tags test"],
        "message": "Run the tag service tests",
    }))
    .expect("permission parses");
    s.agents.live.sessions = vec![sources::opencode_live::LiveSession {
        id: "ses_2".into(),
        title: String::new(),
        directory: String::new(),
        state: model::SessionState::WaitingApproval,
        pending: vec![permission],
        model: Some(opencode_kit::model::ModelRef { provider: "openai".into(), id: "gpt-6.2-sol".into(), variant: String::new() }),
        agent: String::new(),
        updated: view::FIXTURE_NOW * 1000,
        idle: None,
        busy: None,
        revert: None,
    }];
    s.agents.live.online = Some(Ok(()));
    s.open_chat("ses_2");
    let mut t = transcript_fixture("ses_2");
    // Its last step's usage, for the composer's context indicator: 61.4K of GPT-6.2 Sol's 400K.
    if let Some(opencode_kit::model::Message::Assistant(a)) = t.messages.get_mut(1) {
        a.set_tokens(Some(opencode_kit::model::Tokens { input: 1_204, cache_read: 58_880, output: 1_310, ..Default::default() }));
        a.model = s.agents.live.sessions[0].model.clone().map(opencode_kit::model::intern_model);
    }
    s.agents.live.set_transcript(Some(t));
}

/// The agent running with nothing pending: the chat shows its composer.
pub(crate) fn scene_agent_chat(s: &mut State) {
    scene_agent_live(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Running;
    l.pending.clear();
    s.agents.live.composer = rune::TextEdit::new("Filter in the menu's query, and add a test for archived tags.");
    s.agents.live.paths.push(opencode_kit::client::PathAttachment {
        name: "bulk-apply-menu.ts".into(),
        mime: "text/plain".into(),
        path: "/Users/sam/work/lumen/packages/tags/src/bulk-apply-menu.ts".into(),
        mentions: Vec::new(),
    });
}

/// The agent reacted to the second prompt with emoji (`reactions.rs`).
pub(crate) fn scene_agent_reactions(s: &mut State) {
    scene_agent_two_prompts(s);
    s.agents.reactions.set("msg_3".into(), vec!["🧹".into(), "🕵️‍♀️".into(), "🧪".into()]);
}

/// The agent's run handed its plan's research to two subagents: an explorer still reading the
/// tag service, and a reviewer that finished. The running list's capsule counts the explorer.
pub(crate) fn scene_agent_subagents(s: &mut State) {
    use opencode_kit::model::{Message, Part, SessionInfo, ToolStatus};
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    // Its run started 42 seconds ago: "Running for 42s".
    for l in s.agents.live.sessions.iter_mut() {
        l.busy = Some((s.now - 42) * 1000);
    }
    let task = |id: &str, child: &str, agent: &str, about: &str, status: ToolStatus| {
        let metadata = serde_json::json!({"sessionID": child, "status": if status == ToolStatus::Completed { "completed" } else { "running" }});
        tool_part(id, "task", status, serde_json::json!({"description": about, "subagent_type": agent, "prompt": about}), metadata)
    };
    let t = s.agents.live.transcript_mut().expect("the chat's transcript");
    if let Some(Message::Assistant(a)) = t.messages.get_mut(1) {
        pop_part(a);
        a.parts.push(Part::Text { text: "Two things to check before changing the query: who else calls it, and how archiving is tested.".into() });
        a.parts.push(task("t5", "ses_c1", "explore", "Find every caller of TagService.list", ToolStatus::Running));
        a.parts.push(task("t6", "ses_c2", "reviewer", "Review the archived-tag tests", ToolStatus::Completed));
    }
    // Its run is over: the explorer alone keeps it going.
    let now = chrono::Utc::now().timestamp_millis();
    let dir = "/Users/sam/.local/share/opencode/worktree/brave-otter";
    let info = |id: &str, parent: Option<&str>, agent: &str, title: &str, created: i64, outcome: Option<&str>| SessionInfo {
        id: id.into(),
        parent: parent.into(),
        directory: dir.into(),
        agent: opencode_kit::model::intern_agent_opt(agent),
        title: title.into(),
        created,
        idle: outcome.map(|_| created + 48_000).into(),
        outcome: opencode_kit::model::SessionOutcome::parse(outcome).0,
        model: Some(opencode_kit::model::intern_model(opencode_kit::model::ModelRef { provider: "openai".into(), id: "gpt-6.2-sol".into(), variant: String::new() })),
        ..Default::default()
    };
    s.agents.live.family = vec![
        info("ses_2", None, "build", "", now - 600_000, None),
        info("ses_c1", Some("ses_2"), "explore", "Find every caller of TagService.list", now - 95_000, None),
        info("ses_c2", Some("ses_2"), "reviewer", "Review the archived-tag tests", now - 140_000, Some("succeeded")),
    ];
    s.agents.live.running = ["ses_c1".to_owned()].into();
}

/// The running list open over the composer.
pub(crate) fn scene_agent_subagents_list(s: &mut State) {
    scene_agent_subagents(s);
    opencode_feature_subagents::shells::set_open(s, true);
}

/// The explorer's page, opened from its row: its timeline, and its status bar in the
/// composer's place.
pub(crate) fn scene_agent_subagent(s: &mut State) {
    use opencode_kit::model::{Assistant, Message, Part, ToolStatus};
    scene_agent_subagents(s);
    crate::subagents::show(s, "ses_c1");
    let tool = titled_tool;
    s.agents.live.set_transcript(Some(sources::opencode_live::transcript(
        "ses_c1",
        vec![
            Message::User { id: "msg_c1".into(), text: "Find every caller of TagService.list and say which pass includeArchived.".into() },
            Message::Assistant(Assistant {
                id: "msg_c2".into(),
                parts: vec![
                    tool("c1", "grep", ToolStatus::Completed, "TagService\\.list\\("),
                    Part::Text { text: "Four callers. The catalog page and the export job want archived tags; the bulk-apply menu and the tag picker don't.".into() },
                    tool("c2", "read", ToolStatus::Completed, "packages/tags/src/tag-picker.ts"),
                    tool("c3", "read", ToolStatus::Running, "packages/exports/src/tag-export.ts"),
                ]
                .into(),
                ..Assistant::default()
            }),
        ],
    )));
}

/// The agent's run finished with three suggested commits: one as suggested, one whose files
/// changed since, one with nothing left to commit; and one committed earlier.
pub(crate) fn scene_agent_commits(s: &mut State) {
    scene_agent_chat(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let dir = s.agents.sessions[0].directory.clone();
    let suggest = |message: &str, files: &[&str]| model::CommitSuggestion {
        id: 0,
        session: "ses_2".into(),
        directory: dir.clone(),
        message: message.into(),
        files: files.iter().map(|f| f.to_string()).collect(),
        fingerprint: String::new(),
        created_at: view::FIXTURE_NOW,
        state: model::CommitState::Pending,
    };
    s.got_commit(suggest("Hide archived tags from the bulk-apply menu\n\nThe menu's query asks for unarchived tags; the catalog page still lists them all.", &["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-query.ts"]));
    s.got_commit(suggest("Test that archived tags stay out of the bulk-apply menu", &["packages/tags/src/bulk-apply-menu.test.ts"]));
    s.got_commit(suggest("Tidy the tag service's imports", &["packages/tags/src/tag-service.ts"]));
    // The agent's calls, as code mode records them: one `execute` making each suggestion.
    let calls: Vec<serde_json::Value> = s
        .agents
        .commits
        .list
        .iter()
        .map(|c| serde_json::json!({"tool": "junction.suggest_commit", "status": "completed", "input": {"message": c.message, "files": c.files}}))
        .collect();
    let execute = tool_part(
        "t9",
        "execute",
        opencode_kit::model::ToolStatus::Completed,
        serde_json::json!({"code": "await tools.junction.suggest_commit({ ... })"}),
        serde_json::json!({"toolCalls": calls}),
    );
    let summary = opencode_kit::model::Part::Text { text: "The change is in. I've suggested it as three commits for you to review.".into() };
    if let Some(t) = s.agents.live.transcript_mut() {
        t.messages.push(opencode_kit::model::Message::Assistant(opencode_kit::model::Assistant { id: "msg_3".into(), parts: vec![execute, summary].into(), ..Default::default() }));
    }
    use sources::git::Freshness;
    // Without a store the suggestions' ids are Junction's own (negative): take them from the list.
    let ids: Vec<i64> = s.agents.commits.list.iter().map(|c| c.id).collect();
    s.agents.commits.fresh.insert(ids[1], Ok(Freshness::Changed));
    s.agents.commits.fresh.insert(ids[2], Ok(Freshness::Clean));
}

/// Commit's popover open on a worktree's detached HEAD: the diff, the message and a branch to
/// create.
pub(crate) fn scene_agent_commit(s: &mut State) {
    scene_agent_commits(s);
    let id = s.agents.commits.list[0].id;
    s.open_commit(id);
    s.got_git(commits::GitDone::Branch { id, result: Ok(None) });
    s.got_git(commits::GitDone::Diff { id, result: Ok((sources::git::Freshness::Same, COMMIT_DIFF.into())) });
}

/// Commit's popover with its diff's long lines wrapped.
pub(crate) fn scene_agent_commit_wrap(s: &mut State) {
    scene_agent_commit(s);
    s.toggle_diff_wrap();
}

/// The first suggestion's diff in `scene_agent_commit`.
const COMMIT_DIFF: &str = "\
diff --git a/packages/tags/src/bulk-apply-menu.ts b/packages/tags/src/bulk-apply-menu.ts
index 3f1c2aa..8b90d4e 100644
--- a/packages/tags/src/bulk-apply-menu.ts
+++ b/packages/tags/src/bulk-apply-menu.ts
@@ -12,9 +12,9 @@ export async function bulkApplyOptions(venueId: string): Promise<MenuOption[]> {
-  const tags = await TagService.list({ venueId, orderBy: { field: \"name\", direction: \"asc\" } });
+  const tags = await TagService.list({ venueId, includeArchived: false, orderBy: { field: \"name\", direction: \"asc\" } });
   return tags.map((tag) => ({
     id: tag.id,
     label: tag.name,
     colour: tag.colour,
   }));
 }
diff --git a/packages/tags/src/tag-query.ts b/packages/tags/src/tag-query.ts
index 51d0e7c..c2a4f19 100644
--- a/packages/tags/src/tag-query.ts
+++ b/packages/tags/src/tag-query.ts
@@ -4,6 +4,8 @@ export interface TagQuery {
   venueId: string;
+  /** Archived tags are left out unless this is true. */
+  includeArchived?: boolean;
   orderBy?: { field: keyof Tag; direction: \"asc\" | \"desc\" };
 }
 
@@ -21,5 +23,8 @@ export function toWhere(query: TagQuery): Where<Tag> {
   const where: Where<Tag> = { venueId: query.venueId };
+  if (!query.includeArchived) {
+    where.archivedAt = null;
+  }
   return where;
 }
";

/// The agent's run finished with its commits made and a pull request suggested.
pub(crate) fn scene_agent_pr(s: &mut State) {
    scene_agent_chat(s);
    s.agents.live.sessions[0].state = model::SessionState::Finished;
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    s.settings.github_account = Some("sam-rivera".into());
    let body = "## What\n\nThe bulk-apply menu no longer lists archived tags.\n\n## Why\n\nLUM-268: archived tags were being applied to new posts.\n\n## Testing\n\n- Unit test for the menu's query\n- Checked the catalog page still lists every tag";
    s.got_pr(model::PrSuggestion {
        id: 0,
        session: "ses_2".into(),
        directory: s.agents.sessions[0].directory.clone(),
        title: "LUM-268: Hide archived tags from the bulk-apply menu".into(),
        body: body.into(),
        base: "main".into(),
        number: None,
        created_at: view::FIXTURE_NOW,
        state: model::PrState::Pending,
    });
    let call = serde_json::json!({"tool": "junction.suggest_pr", "status": "completed", "input": {"title": "LUM-268: Hide archived tags from the bulk-apply menu", "body": body, "base": "main"}});
    let execute = tool_part(
        "t9",
        "execute",
        opencode_kit::model::ToolStatus::Completed,
        serde_json::json!({"code": "await tools.junction.suggest_pr({ ... })"}),
        serde_json::json!({"toolCalls": [call]}),
    );
    let summary = opencode_kit::model::Part::Text { text: "Both commits are in. I've suggested the pull request for you to open.".into() };
    if let Some(t) = s.agents.live.transcript_mut() {
        t.messages.push(opencode_kit::model::Message::Assistant(opencode_kit::model::Assistant { id: "msg_3".into(), parts: vec![execute, summary].into(), ..Default::default() }));
    }
}

/// The pull request's popover open, on the session's branch.
pub(crate) fn scene_agent_pr_open(s: &mut State) {
    scene_agent_pr(s);
    let id = s.pr_for("ses_2").map(|p| p.id).unwrap_or_default();
    s.open_pr_form(id);
    let target = crate::sources::pr_tool::Target { branch: Some("lum-268-hide-archived-tags".into()), pr: None };
    s.got_git(commits::GitDone::PrBranch { id, result: Ok(target) });
}

/// An update to a stacked pull request's popover, from a folder on another branch: its base is
/// the one it has, and it doesn't push.
pub(crate) fn scene_agent_pr_update(s: &mut State) {
    scene_agent_pr(s);
    let p = s.pr_for("ses_2").cloned().expect("scene_agent_pr's suggestion");
    s.got_pr(model::PrSuggestion { base: String::new(), number: Some(412), ..p });
    let id = s.pr_for("ses_2").map(|p| p.id).unwrap_or_default();
    s.open_pr_form(id);
    // What #412 says now: the update changes its title, a section and a test line.
    let pr = crate::sources::github::PrRefs {
        head: "lum-268-archived-tags-2".into(),
        base: "lum-268-archived-tags-1".into(),
        title: "LUM-268: Hide archived tags".into(),
        body: "## What\n\nArchived tags are hidden.\n\n## Why\n\nLUM-268: archived tags were being applied to new posts.\n\n## Testing\n\n- Unit test for the menu's query".into(),
    };
    let target = crate::sources::pr_tool::Target { branch: Some("lum-268-hide-archived-tags".into()), pr: Some(pr) };
    s.got_git(commits::GitDone::PrBranch { id, result: Ok(target) });
}

/// The agent's run finished, the chat's box empty, with the next prompt it suggests.
pub(crate) fn scene_agent_suggestion(s: &mut State) {
    scene_agent_chat(s);
    let idle = view::FIXTURE_NOW * 1000;
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    l.idle = Some(idle);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    s.agents.live.suggestions.insert("ses_2".into(), (idle, "Add a test that archived tags stay out of the bulk-apply menu, and one that restoring a tag brings it back".into()));
}

/// The running agent's plan: its pill over the composer, its list open.
pub(crate) fn scene_agent_todos(s: &mut State) {
    use opencode_kit::model::{Message, ToolStatus};
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let plan = serde_json::json!({"todos": [
        {"content": "Read LUM-268 and the bulk-apply menu", "status": "completed"},
        {"content": "Filter archived tags in the menu's query", "status": "completed"},
        {"content": "Add a test that archived tags stay out of the menu", "status": "in_progress"},
        {"content": "Check the catalog page still lists them", "status": "pending"},
        {"content": "Open a pull request", "status": "pending"},
    ]});
    if let Some(t) = s.agents.live.transcript_mut()
        && let Some(Message::Assistant(a)) = t.messages.last_mut()
    {
        let mut parts = a.parts.to_vec();
        parts.insert(0, tool_part("todo1", "todowrite", ToolStatus::Completed, plan, serde_json::Value::Null));
        a.parts = parts.into();
    }
    s.agents.live.transcript_version += 1;
    s.agents.live.todo_open = true;
}

/// Prompts sent while the agent runs (`queue.rs`): two queued with ⌘Enter in the strip over the
/// composer, and one steered from another app, Pending at the timeline's end until delivered.
pub(crate) fn scene_agent_queued(s: &mut State) {
    use opencode_kit::model::{Delivery, InboxItem};
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let item = |id: &str, text: &str, delivery| InboxItem { id: id.into(), text: text.into(), delivery, files: Vec::new() };
    let inbox = s.agents.live.queue.inboxes.entry("ses_2".into()).or_default();
    inbox.upsert(item("msg_q1", "Then run the catalog page's tests too, archived tags must still list there.", Delivery::Queue));
    inbox.upsert(item("msg_q2", "Open a draft pull request once they pass.", Delivery::Queue));
    inbox.upsert(item("msg_q3", "Keep the menu's query change small, no new helper.", Delivery::Steer));
    s.agents.live.transcript_version += 1;
}

/// The plan's pill while the agent has stopped mid-plan to ask me something: it stays.
pub(crate) fn scene_agent_todos_paused(s: &mut State) {
    scene_agent_todos(s);
    for l in s.agents.live.sessions.iter_mut() {
        l.state = model::SessionState::WaitingInput;
        l.busy = None;
    }
    s.agents.live.todo_open = false;
}

/// A finished run with a second prompt and its answer, the chat's box empty.
pub(crate) fn scene_agent_two_prompts(s: &mut State) {
    use opencode_kit::model::{Assistant, Message, Part};
    scene_agent_chat(s);
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::Finished;
    l.idle = Some(view::FIXTURE_NOW * 1000);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    if let Some(t) = s.agents.live.transcript_mut() {
        if let Some(Message::Assistant(a)) = t.messages.last_mut() {
            pop_part(a);
            a.completed = Some(view::FIXTURE_NOW * 1000).into();
        }
        t.messages.push(Message::User { id: "msg_3".into(), text: "Filter in the menu's query, and add a test for archived tags.".into() });
        t.messages.push(Message::Assistant(Assistant {
            id: "msg_4".into(),
            parts: vec![Part::Text { text: "Done: the menu's query filters archived tags, and `bulk-apply-menu.test.ts` covers it.".into() }].into(),
            completed: Some(view::FIXTURE_NOW * 1000).into(),
            ..Assistant::default()
        }));
    }
    s.agents.live.transcript_version += 1;
}

/// The agent's reply names a recording of the change in inline code: a gallery under it with the
/// clip, which loads on Play (session-view's media, `transcript_media`). The file is written to a
/// scene folder in the temp directory, as the session's folder isn't on this machine.
pub(crate) fn scene_agent_media(s: &mut State) {
    use opencode_kit::model::{Message, Part};
    scene_agent_two_prompts(s);
    let dir = std::env::temp_dir().join("junction-scene");
    let clip = dir.join("bulk-apply-walkthrough.mp4");
    let _ = std::fs::create_dir_all(&dir);
    if !clip.exists() {
        let _ = std::fs::write(&clip, b"");
    }
    let t = s.agents.live.transcript_mut().expect("the chat's transcript");
    if let Some(Message::Assistant(a)) = t.messages.last_mut() {
        let text = format!("Done: the menu's query filters archived tags. I recorded the menu with an archived tag in the list:\n\n`{}`", clip.display());
        a.parts = vec![Part::Text { text: text.into() }].into();
    }
    s.agents.live.transcript_version += 1;
}

/// The second prompt rewound: it and its answer leave the timeline, the prompt is back in the box
/// and the bar over it offers Undo.
pub(crate) fn scene_agent_reverted(s: &mut State) {
    scene_agent_two_prompts(s);
    opencode_feature_history::rewind::rewind_to(s, "ses_2", "msg_3", &mut rune::Tx::default());
}

/// Jump to message (⌥⌘G) open on the conversation's prompts.
pub(crate) fn scene_agent_jump(s: &mut State) {
    scene_agent_two_prompts(s);
    opencode_feature_history::message_nav::jump::open(s, &mut rune::Tx::default());
}

/// Find open in the chat's transcript on "tags", its first match lit.
pub(crate) fn scene_agent_find(s: &mut State) {
    scene_agent_chat(s);
    s.agents.live.composer = rune::TextEdit::new("");
    s.agents.live.paths.clear();
    let mut tx = rune::Tx::default();
    opencode_feature_find::open(s, &mut tx);
    s.agents.live.find.input.replace_text(String::from("tags"));
    opencode_feature_find::typed(s, &mut tx);
}

/// The chat's `@` list open on the folder's skills, subagents and files (fixture data in the
/// server's shapes; a live run asks the service).
pub(crate) fn scene_agent_mentions(s: &mut State) {
    scene_agent_suggestion(s);
    s.agents.live.suggestions.clear();
    s.agents.live.menus.mentions.load(&serde_json::json!({
        "agent_list": [{"id": "explore", "description": "Fast codebase search", "mode": "subagent"}, {"id": "general", "description": "Multi-step research and tasks", "mode": "subagent"}],
        "skills": [{"id": "ticket", "name": "ticket", "description": "Read a Jira ticket and the codebase to make a plan"}, {"id": "release-notes", "name": "release-notes", "description": "Draft release notes from merged pull requests"}],
        "files": ["packages/tags/src/bulk-apply-menu.ts", "packages/tags/src/tag-service.ts", "packages/tags/test/bulk-apply-menu.test.ts"],
    }));
    s.agents.live.composer = rune::TextEdit::new("Check @");
    s.agents.live.composer.focused = true;
    s.menus_input(&mut rune::Tx::default());
}

/// The chat's `/` list open on the service's commands.
pub(crate) fn scene_agent_commands(s: &mut State) {
    scene_agent_suggestion(s);
    s.agents.live.suggestions.clear();
    s.agents.live.menus.slash.load_fixture(
        ["init", "review", "goal", "automation"]
            .iter()
            .map(|n| opencode_feature_composer_input::slash::Command { name: (*n).into(), description: format!("The {n} command") })
            .collect(),
    );
    s.agents.live.composer = rune::TextEdit::new("/");
    s.agents.live.composer.focused = true;
    s.menus_input(&mut rune::Tx::default());
}

/// The composer's model dialog open on the chat, Claude Agent's Opus picked earlier.
pub(crate) fn scene_agent_model(s: &mut State) {
    use session_view::pickers::{Kind, PickerHost};
    scene_agent_chat(s);
    s.agents.live.pickers.prefs.picked("claude-agent:opus");
    s.open_picker(Kind::Model);
}

/// The chat in Light with a teal accent.
pub(crate) fn scene_agent_accent(s: &mut State) {
    scene_agent_chat(s);
    s.settings.appearance = theme::Appearance::Light;
    s.settings.accent = Some("#14b8a6".into());
}

/// The agent asking a question with options.
pub(crate) fn scene_agent_question(s: &mut State) {
    scene_agent_live(s);
    let form = opencode_kit::model::parse_form(&serde_json::json!({"form": {
        "id": "frm_1", "sessionID": "ses_2", "state": "pending", "title": "Where should archived tags be filtered?",
        "fields": [{"key": "where", "title": "Filter in", "type": "string", "required": true,
            "options": [{"value": "menu", "label": "The bulk-apply menu"}, {"value": "service", "label": "TagService.list()"}]}]
    }}))
    .expect("form parses");
    let l = &mut s.agents.live.sessions[0];
    l.state = model::SessionState::WaitingInput;
    l.pending = vec![form];
    s.agents.live.dock.picks.insert("frm_1/where".into(), vec!["menu".into()]);
}

/// Settings › OpenCode with OpenCode on and no service answering.
pub(crate) fn scene_opencode_down(s: &mut State) {
    scene_connections(s);
    s.opencode = Some(sources::opencode::Status::NotRunning { url: "http://127.0.0.1:4096".into(), registered: false, reason: "nothing is listening".into() });
}

