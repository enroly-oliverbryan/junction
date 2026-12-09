//! The `junction` client MCP's `session_context` tool: what Junction knows about the calling
//! session that an agent can't easily read itself. Its ticket from Jira (description, comments,
//! parent, subtasks, links), read through Junction's own Atlassian sign-in so the `junction-ticket` skill
//! needs no Atlassian MCP of its own; its pull requests from the board's last sync, with CI,
//! reviews and the cas-shield feature env they deploy; its branch, unpushed commits and pending
//! commit suggestions. Read-only. The live thread serves it (`opencode_live`'s `mcp`); a call
//! reads the store on its own connection and Jira through the worker's `jira::Reader`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use opencode_kit::client_mcp::McpTool;
use serde_json::json;

use super::{git, jira};
use crate::model::{AgentSession, Ci, CommitSuggestion, PrSuggestion, PullRequest, Review, Ticket, feature_env, feature_env_url};
use crate::store::Store;

pub const TOOL: &str = "session_context";

const DESCRIPTION: &str = "What Junction knows about this session: its Jira ticket (description, comments, parent, subtasks and linked tickets), \
its pull requests (number, CI, reviews, approvals, conflicts, CodeRabbit) and the feature env they deploy to, the branch, unpushed commits, \
and the commit and pull request suggestions waiting on the user. Read the session's ticket with this rather than other Jira tools, \
and call it again for the pull requests' current state. No arguments.";

pub const INSTRUCTIONS: &str = "This server's `session_context` tool has this session's Jira ticket (with comments, parent, subtasks and links), \
its pull requests and their CI and reviews, its feature env, branch and pending commit suggestions. Read the ticket with it rather than other Jira tools.";

/// Why a session that isn't Junction's has no context.
pub const NOT_JUNCTION: &str = "Junction has no context for this session: only sessions started or connected in Junction have one.";

pub fn tool() -> McpTool {
    McpTool::new(TOOL, DESCRIPTION, json!({ "type": "object", "properties": {} }))
}

/// Where a call reads from, handed to the live thread by the worker: the store's file, the
/// worker's Jira reader (None until Jira connects) and its runtime for the reader's calls.
#[derive(Clone)]
pub struct Reads {
    pub store: Option<PathBuf>,
    pub jira: Arc<Mutex<Option<jira::Reader>>>,
    pub rt: tokio::runtime::Handle,
}

#[cfg(test)]
impl Reads {
    /// Reads from nowhere: no store, no Jira.
    pub fn none() -> Reads {
        static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
        let rt = RT.get_or_init(|| tokio::runtime::Builder::new_current_thread().build().expect("runtime"));
        Reads { store: None, jira: Arc::default(), rt: rt.handle().clone() }
    }
}

/// The session's ticket as read: from Jira, or the board's copy when Jira can't be read.
#[derive(Debug, PartialEq)]
pub enum TicketRead {
    Jira(Box<jira::Issue>),
    Board { ticket: Box<Ticket>, error: String },
    Unread { key: String, error: String },
}

/// What a call answers with.
#[derive(Debug, PartialEq)]
pub struct Context {
    pub session: AgentSession,
    /// None for a standalone session.
    pub ticket: Option<TicketRead>,
    pub prs: Vec<PullRequest>,
    /// None on a detached HEAD.
    pub branch: Option<String>,
    pub unpushed: Result<usize, String>,
    pub commits: Vec<CommitSuggestion>,
    /// The pull request suggested and waiting on the user, if any.
    pub pr_suggestion: Option<PrSuggestion>,
}

/// Gathers the context of `root`, a recorded session. Blocking (the store, git, Jira).
pub fn gather(reads: &Reads, root: &str) -> Result<Context, String> {
    let path = reads.store.as_deref().ok_or("Junction's cache isn't on disk.")?;
    let store = Store::open(path).map_err(|e| format!("Junction's cache: {e}"))?;
    let session = store.agent_sessions().map_err(|e| format!("Junction's cache: {e}"))?.into_iter().find(|s| s.id == root).ok_or(NOT_JUNCTION)?;
    let dir = Path::new(&session.directory);
    let branch = git::branch(dir).ok().flatten();
    let prs = session_prs(store.prs().unwrap_or_default(), session.ticket(), branch.as_deref());
    let commits = store.pending_commits().unwrap_or_default().into_iter().filter(|c| c.session == root).collect();
    let pr_suggestion = store.pending_prs().unwrap_or_default().into_iter().find(|p| p.session == root);
    let ticket = session.ticket().map(|key| read_ticket(reads, &store, key));
    let unpushed = git::unpushed(dir);
    Ok(Context { session, ticket, prs, branch, unpushed, commits, pr_suggestion })
}

/// Ticket `key` from Jira, else the board's copy, else why neither. Blocking (Jira). The
/// master's `ticket` tool reads any ticket this way (`master_tool`).
pub fn read_ticket(reads: &Reads, store: &Store, key: &str) -> TicketRead {
    let board = || store.tickets().unwrap_or_default().into_iter().find(|t| t.key == key);
    let reader = reads.jira.lock().ok().and_then(|r| r.clone());
    let read = match reader {
        Some(r) => reads.rt.block_on(r.issue(key)).map_err(|e| e.to_string()),
        None => Err("Jira isn't connected in Junction".to_owned()),
    };
    match (read, board()) {
        (Ok(issue), _) => TicketRead::Jira(Box::new(issue)),
        (Err(error), Some(t)) => TicketRead::Board { ticket: Box::new(t), error },
        (Err(error), None) => TicketRead::Unread { key: key.to_owned(), error },
    }
}

/// The pull requests of `root`, a recorded session working in `dir`, as last synced: for
/// `suggest_pr` to steer a new one to an open one. Empty when the store can't be read.
/// Blocking (the store, git).
pub fn open_prs(reads: &Reads, root: &str, dir: &str) -> Vec<PullRequest> {
    let Some(store) = reads.store.as_deref().and_then(|p| Store::open(p).ok()) else { return Vec::new() };
    let ticket = store.agent_sessions().unwrap_or_default().into_iter().find(|s| s.id == root).map(|s| s.ticket_key);
    let branch = git::branch(Path::new(dir)).ok().flatten();
    session_prs(store.prs().unwrap_or_default(), ticket.as_deref().filter(|k| !k.is_empty()), branch.as_deref())
}

/// The pull requests that belong to a session: ones naming its ticket, or on its branch.
/// Open ones first, then the newest.
pub fn session_prs(mut prs: Vec<PullRequest>, ticket: Option<&str>, branch: Option<&str>) -> Vec<PullRequest> {
    prs.retain(|p| ticket.is_some_and(|k| p.ticket_keys.iter().any(|t| t == k)) || branch.is_some_and(|b| p.branch == b));
    prs.sort_by(|a, b| a.merged.cmp(&b.merged).then_with(|| b.updated.cmp(&a.updated)));
    prs
}

/// The context as the agent reads it: Markdown.
pub fn render(c: &Context) -> String {
    let mut o = String::new();
    let s = &c.session;
    let _ = writeln!(o, "# Session\n");
    match s.ticket() {
        Some(key) => {
            let _ = writeln!(o, "- Ticket: {key}");
        }
        None => {
            let _ = writeln!(o, "- Ticket: none (a standalone session)");
        }
    }
    let _ = writeln!(o, "- Folder: {}{}", s.directory, if s.worktree { " (a worktree)" } else { "" });
    let _ = writeln!(o, "- Branch: {}", c.branch.as_deref().unwrap_or("none (detached HEAD)"));
    match &c.unpushed {
        Ok(n) => {
            let _ = writeln!(o, "- Unpushed commits: {n}");
        }
        Err(e) => {
            let _ = writeln!(o, "- Unpushed commits: unknown ({e})");
        }
    }
    if c.commits.is_empty() {
        let _ = writeln!(o, "- Commit suggestions waiting on the user: none");
    } else {
        let _ = writeln!(o, "- Commit suggestions waiting on the user:");
        for cs in &c.commits {
            let subject = cs.message.lines().next().unwrap_or_default();
            let _ = writeln!(o, "  - id {}, \"{subject}\": {}", cs.id, cs.files.join(", "));
        }
    }
    if let Some(p) = &c.pr_suggestion {
        let what = match p.number {
            Some(n) => format!("an update to #{n}"),
            None if p.base.is_empty() => "a new one".to_owned(),
            None => format!("a new one into {}", p.base),
        };
        let _ = writeln!(o, "- Pull request suggestion waiting on the user: \"{}\" ({what})", p.title);
    }
    if let Some(t) = &c.ticket {
        render_ticket(&mut o, t);
    }
    let _ = writeln!(o, "\n# Pull requests\n");
    if c.prs.is_empty() {
        let _ = writeln!(o, "None found{}.", if s.ticket().is_some() { " naming the ticket or on this branch" } else { " on this branch" });
    }
    for p in &c.prs {
        render_pr(&mut o, p);
    }
    o.trim_end().to_owned()
}

/// A ticket as read (`read_ticket`), as a `# Ticket` section after a blank line.
pub fn render_ticket(o: &mut String, t: &TicketRead) {
    match t {
        TicketRead::Jira(i) => render_issue(o, i),
        TicketRead::Board { ticket: t, error } => {
            let _ = writeln!(o, "\n# Ticket {}: {}\n", t.key, t.summary);
            let _ = writeln!(o, "Jira couldn't be read just now ({error}): this is the board's last copy, without comments, links or subtasks. Read those with the Atlassian tools if you need them.\n");
            let _ = writeln!(o, "- URL: {}", t.url);
            fields(o, &t.status, t.issue_type.as_deref(), t.priority.as_deref(), t.assignee.as_deref(), None, &[]);
            if let Some(d) = &t.description {
                let _ = writeln!(o, "\n## Description\n\n{d}");
            }
        }
        TicketRead::Unread { key, error } => {
            let _ = writeln!(o, "\n# Ticket {key}\n\nJunction couldn't read it from Jira ({error}). Read it with the Atlassian tools.");
        }
    }
}

fn fields(o: &mut String, status: &str, ty: Option<&str>, priority: Option<&str>, assignee: Option<&str>, reporter: Option<&str>, labels: &[String]) {
    let _ = writeln!(o, "- Status: {status}");
    for (name, v) in [("Type", ty), ("Priority", priority), ("Assignee", assignee), ("Reporter", reporter)] {
        if let Some(v) = v {
            let _ = writeln!(o, "- {name}: {v}");
        }
    }
    if !labels.is_empty() {
        let _ = writeln!(o, "- Labels: {}", labels.join(", "));
    }
}

fn related(r: &jira::Related) -> String {
    let status = r.status.as_deref().map(|s| format!(" ({s})")).unwrap_or_default();
    let relation = if r.relation.is_empty() { String::new() } else { format!("{} ", r.relation) };
    format!("{relation}{}: {}{status}", r.key, r.summary)
}

fn render_issue(o: &mut String, i: &jira::Issue) {
    let _ = writeln!(o, "\n# Ticket {}: {}\n", i.key, i.summary);
    let _ = writeln!(o, "- URL: {}", i.url);
    fields(o, &i.status, i.issue_type.as_deref(), i.priority.as_deref(), i.assignee.as_deref(), i.reporter.as_deref(), &i.labels);
    if let Some(p) = &i.parent {
        let _ = writeln!(o, "- Parent: {}", related(p));
    }
    let _ = writeln!(o, "\n## Description\n\n{}", i.description.as_deref().unwrap_or("(none)"));
    for (title, list) in [("Subtasks", &i.subtasks), ("Linked tickets", &i.links)] {
        if !list.is_empty() {
            let _ = writeln!(o, "\n## {title}\n");
            for r in list {
                let _ = writeln!(o, "- {}", related(r));
            }
        }
    }
    if i.comment_total == 0 {
        return;
    }
    let shown = if i.comments.len() < i.comment_total { format!(" ({} newest of {})", i.comments.len(), i.comment_total) } else { String::new() };
    let _ = writeln!(o, "\n## Comments{shown}");
    for c in &i.comments {
        let when = c.created.as_deref().map(|t| format!(", {t}")).unwrap_or_default();
        let _ = writeln!(o, "\n### {}{when}\n\n{}", c.author, c.body);
    }
}

fn render_pr(o: &mut String, p: &PullRequest) {
    let state = if p.merged {
        "merged"
    } else if p.draft {
        "draft"
    } else {
        "open"
    };
    let _ = writeln!(o, "- {}: {} ({state})\n  - URL: {}", p.id, p.title, p.url);
    let base = if p.base.is_empty() { String::new() } else { format!(" into {}", p.base) };
    let _ = writeln!(o, "  - Branch: {}{base}", p.branch);
    if !p.merged {
        let ci = match p.ci {
            Ci::Passing => "passing",
            Ci::Failing => "failing",
            Ci::Pending => "running",
            Ci::None => "none",
        };
        let _ = writeln!(o, "  - CI: {ci}");
        let review = match p.review {
            Review::Approved => "approved",
            Review::ChangesRequested => "changes requested",
            Review::Required => "review required",
            Review::None => "no review decision",
        };
        let approvals =
            if p.required_approvals > 0 { format!(" ({} of {} approvals)", p.approvals, p.required_approvals) } else { format!(" ({} approvals)", p.approvals) };
        let _ = writeln!(o, "  - Review: {review}{approvals}");
        if p.conflicts {
            let _ = writeln!(o, "  - Merge conflicts with its base");
        }
        if let Some(cr) = &p.coderabbit {
            let _ = writeln!(o, "  - CodeRabbit: {}", cr.to_ascii_lowercase());
        }
    }
    if let Some(env) = feature_env(p) {
        let _ = writeln!(o, "  - Feature env: {env} ({})", feature_env_url(&env));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CommitState;

    fn pr(id: &str, branch: &str, keys: &[&str], merged: bool, updated: &str) -> PullRequest {
        PullRequest {
            id: id.into(),
            repo: "lumen-labs/lumen".into(),
            number: 1,
            title: format!("PR {id}"),
            url: format!("https://github.com/{id}"),
            branch: branch.into(),
            author: "sam".into(),
            mine: true,
            draft: false,
            merged,
            review: Review::Required,
            base: "main".into(),
            approvals: 1,
            required_approvals: 2,
            ci: Ci::Failing,
            failing_checks: Vec::new(),
            head: String::new(),
            conflicts: true,
            coderabbit: Some("SUCCESS".into()),
            review_requested: false,
            ticket_keys: keys.iter().map(|k| k.to_string()).collect(),
            updated: updated.into(),
        }
    }

    fn session(ticket: &str) -> AgentSession {
        AgentSession { id: "ses_1".into(), ticket_key: ticket.into(), directory: "/Users/sam/work/lumen".into(), ..Default::default() }
    }

    #[test]
    fn a_sessions_prs_name_its_ticket_or_sit_on_its_branch() {
        let all = vec![
            pr("a#1", "lum-1-old", &["LUM-1"], true, "2026-01-01"),
            pr("a#2", "elsewhere", &["LUM-2"], false, "2026-01-03"),
            pr("a#3", "lum-1-new", &["LUM-1"], false, "2026-01-02"),
            pr("a#4", "sam/branch", &[], false, "2026-01-04"),
        ];
        let ids = |v: Vec<PullRequest>| v.into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(session_prs(all.clone(), Some("LUM-1"), Some("sam/branch"))), ["a#4", "a#3", "a#1"], "open first, then newest");
        assert_eq!(ids(session_prs(all.clone(), None, Some("sam/branch"))), ["a#4"]);
        assert!(session_prs(all, None, None).is_empty());
    }

    #[test]
    fn renders_the_ticket_from_jira_and_the_prs() {
        let issue = jira::Issue {
            key: "LUM-1".into(),
            url: "https://lumen.atlassian.net/browse/LUM-1".into(),
            summary: "Copy button".into(),
            status: "In Progress".into(),
            issue_type: Some("Story".into()),
            description: Some("Add a copy button.".into()),
            parent: Some(jira::Related { key: "LUM-0".into(), summary: "Polish".into(), ..Default::default() }),
            links: vec![jira::Related { relation: "is blocked by".into(), key: "LUM-9".into(), summary: "API".into(), status: Some("Done".into()) }],
            comments: vec![jira::Comment { author: "Sam Rivera".into(), created: Some("2026-01-02T10:00:00Z".into()), body: "Use the kit's icon.".into() }],
            comment_total: 3,
            ..Default::default()
        };
        let c = Context {
            session: session("LUM-1"),
            ticket: Some(TicketRead::Jira(Box::new(issue))),
            prs: vec![pr("lumen-labs/lumen#7", "lum-1", &["LUM-1"], false, "x")],
            branch: Some("lum-1".into()),
            unpushed: Ok(2),
            commits: vec![CommitSuggestion {
                id: 1,
                session: "ses_1".into(),
                directory: String::new(),
                message: "Add the button\n\nBody".into(),
                files: vec!["src/a.rs".into()],
                fingerprint: String::new(),
                created_at: 0,
                state: CommitState::Pending,
            }],
            pr_suggestion: Some(PrSuggestion {
                id: 1,
                session: "ses_1".into(),
                directory: String::new(),
                title: "Copy button".into(),
                body: String::new(),
                base: String::new(),
                number: Some(7),
                created_at: 0,
                state: crate::model::PrState::Pending,
            }),
        };
        let out = render(&c);
        for want in [
            "- Ticket: LUM-1",
            "- Branch: lum-1",
            "- Unpushed commits: 2",
            "id 1, \"Add the button\": src/a.rs",
            "- Pull request suggestion waiting on the user: \"Copy button\" (an update to #7)",
            "# Ticket LUM-1: Copy button",
            "- Parent: LUM-0: Polish",
            "- is blocked by LUM-9: API (Done)",
            "## Comments (1 newest of 3)",
            "### Sam Rivera, 2026-01-02T10:00:00Z\n\nUse the kit's icon.",
            "- lumen-labs/lumen#7: PR lumen-labs/lumen#7 (open)",
            "  - CI: failing",
            "  - Review: review required (1 of 2 approvals)",
            "  - Merge conflicts with its base",
            "  - CodeRabbit: success",
        ] {
            assert!(out.contains(want), "missing {want:?} in:\n{out}");
        }
        assert!(!out.contains("Feature env"), "not cas-shield");
    }

    #[test]
    fn falls_back_to_the_boards_copy_and_says_so() {
        let t = Ticket {
            key: "LUM-1".into(),
            summary: "Copy button".into(),
            status: "To Do".into(),
            status_category: "To Do".into(),
            issue_type: None,
            priority: None,
            flagged: false,
            updated: None,
            url: "u".into(),
            assignee: None,
            mine: true,
            description: Some("Board text".into()),
        };
        let mut c = Context { session: session("LUM-1"), ticket: None, prs: vec![], branch: None, unpushed: Err("no repo".into()), commits: vec![], pr_suggestion: None };
        c.ticket = Some(TicketRead::Board { ticket: Box::new(t), error: "offline".into() });
        let out = render(&c);
        assert!(out.contains("Jira couldn't be read just now (offline)") && out.contains("Board text"), "{out}");
        assert!(out.contains("- Branch: none (detached HEAD)") && out.contains("unknown (no repo)"), "{out}");
        assert!(out.contains("None found naming the ticket or on this branch."), "{out}");

        c.ticket = Some(TicketRead::Unread { key: "LUM-1".into(), error: "offline".into() });
        assert!(render(&c).contains("Read it with the Atlassian tools"));
    }

    #[test]
    fn a_standalone_session_has_no_ticket() {
        let c = Context { session: session(""), ticket: None, prs: vec![], branch: Some("main".into()), unpushed: Ok(0), commits: vec![], pr_suggestion: None };
        let out = render(&c);
        assert!(out.contains("- Ticket: none (a standalone session)") && !out.contains("# Ticket"), "{out}");
        assert!(out.contains("None found on this branch."), "{out}");
    }

    #[test]
    fn gathers_a_recorded_session_from_the_store() {
        let repo = git::tests::Repo::new("context");
        let dir = std::env::temp_dir().join(format!("junction-context-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("junction.db");
        let store = Store::open(&path).unwrap();
        let s = AgentSession { directory: repo.0.to_string_lossy().into_owned(), ..session("") };
        store.add_agent_session(&s, &Default::default()).unwrap();
        let reads = Reads { store: Some(path), ..Reads::none() };
        let c = gather(&reads, "ses_1").unwrap();
        assert_eq!((c.branch.as_deref(), c.ticket.is_none(), c.unpushed.clone()), (Some("main"), true, Ok(1)));
        assert_eq!(gather(&reads, "ses_other").unwrap_err(), NOT_JUNCTION);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
