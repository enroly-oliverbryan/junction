//! Pull request suggestions: agents in Junction's sessions suggest a pull request
//! (`sources::pr_tool`'s `suggest_pr`), or an update to the session's open one, and the user
//! opens it from the chat. Its row sits in the commit tray over the composer (`commits::tray`),
//! after the commits, with Open pull request (a popover with the title, body and base, editable)
//! and Dismiss. A session has one at a time: a newer suggestion replaces it. The call's row in
//! the timeline has a button of its own (`row_action`).
//!
//! Opening pushes the branch (`git::push`) and runs `gh pr create` (or `gh pr edit`) as the `gh`
//! account from Settings, on the worker (`sync::Command::Git`); the store keeps the suggestion
//! until it's opened or dismissed.

use std::collections::HashMap;

use rune::{El, ScrollSpec, TextEdit, col, row, text};
use rune_kit::{Field, IconButton, IconButtonVariant, Kit, Placement, Popover, Spinner, TextArea, TextInput, glyphs};

use crate::State;
use crate::commits::{GitDone, GitJob};
use crate::model::{PrState, PrSuggestion};
use crate::sounds::Sound;
use crate::sync::Command;
use crate::view::{amber, button, red};

#[derive(Default)]
pub struct Prs {
    /// Pending suggestions, at most one per session.
    pub list: Vec<PrSuggestion>,
    /// The Open pull request popover, while open.
    pub form: Option<PrForm>,
    /// The pull request last opened or updated here, per session: its title, its URL and
    /// whether it was an update. Shown under the tray until dismissed.
    pub opened: HashMap<String, (String, String, bool)>,
}

pub struct PrForm {
    pub id: i64,
    pub title: TextEdit,
    pub body: TextEdit,
    pub base: TextEdit,
    /// HEAD's branch: None until read, then `Ok(Some)` on a branch, `Ok(None)` when detached.
    pub branch: Option<Result<Option<String>, String>>,
    pub opening: bool,
    pub error: Option<String>,
}

/// The open popover's form, for its fields' edits.
fn editing(s: &mut State) -> &mut PrForm {
    s.agents.prs.form.as_mut().expect("form open while editing")
}

impl State {
    fn pr(&self, id: i64) -> Option<&PrSuggestion> {
        self.agents.prs.list.iter().find(|p| p.id == id)
    }

    /// The session's pending suggestion.
    pub fn pr_for(&self, session: &str) -> Option<&PrSuggestion> {
        self.agents.prs.list.iter().find(|p| p.session == session)
    }

    /// An agent suggested a pull request: record it in place of the session's pending one.
    pub fn got_pr(&mut self, mut p: PrSuggestion) {
        if let Some(db) = &self.db {
            match db.add_pr(&p) {
                Ok(id) => p.id = id,
                Err(e) => crate::log::error(format_args!("saving a pull request suggestion: {e}")),
            }
        }
        // Unrecorded, it takes a negative id the database's never reaches.
        if p.id == 0 {
            p.id = self.agents.prs.list.iter().map(|x| x.id).min().unwrap_or(0).min(0) - 1;
        }
        let prs = &mut self.agents.prs;
        let replaced: Vec<i64> = prs.list.iter().filter(|x| x.session == p.session).map(|x| x.id).collect();
        // A popover on the one replaced closes, unless it's opening: its answer still lands.
        if prs.form.as_ref().is_some_and(|f| replaced.contains(&f.id) && !f.opening) {
            prs.form = None;
        }
        prs.list.retain(|x| x.session != p.session);
        prs.opened.remove(&p.session);
        prs.list.push(p);
    }

    pub fn dismiss_pr(&mut self, id: i64) {
        self.settle_pr(id, PrState::Dismissed);
    }

    fn settle_pr(&mut self, id: i64, state: PrState) {
        self.persist(|db| db.settle_pr(id, &state));
        let prs = &mut self.agents.prs;
        prs.list.retain(|x| x.id != id);
        if prs.form.as_ref().is_some_and(|f| f.id == id) {
            prs.form = None;
        }
    }

    /// Opens the popover on `id`, reading the folder's branch.
    pub fn open_pr_form(&mut self, id: i64) {
        let Some(p) = self.pr(id).cloned() else { return };
        self.agents.prs.form = Some(PrForm {
            id,
            title: TextEdit::new(p.title),
            body: TextEdit::new(p.body),
            base: TextEdit::new(p.base),
            branch: None,
            opening: false,
            error: None,
        });
        self.send(Command::Git(GitJob::PrBranch { id, dir: p.directory }));
    }

    pub fn close_pr_form(&mut self) {
        if !self.agents.prs.form.as_ref().is_some_and(|f| f.opening) {
            self.agents.prs.form = None;
        }
    }

    /// Why the popover's Open can't go yet, if it can't.
    fn pr_blocked(&self, f: &PrForm) -> Option<&'static str> {
        if f.opening {
            return Some("Opening");
        }
        if self.settings.github_account.is_none() {
            return Some("Pick a GitHub account in Settings");
        }
        if f.title.text.trim().is_empty() {
            return Some("The title is empty");
        }
        match &f.branch {
            None => Some("Reading the branch"),
            Some(Ok(None)) => Some("HEAD isn't on a branch"),
            Some(Err(_)) => Some("Couldn't read the branch"),
            Some(Ok(Some(b))) if f.base.text.trim() == b => Some("Pick another base"),
            Some(Ok(Some(_))) => None,
        }
    }

    pub fn confirm_pr(&mut self) {
        let Some(f) = &self.agents.prs.form else { return };
        if self.pr_blocked(f).is_some() {
            return;
        }
        let (Some(p), Some(account)) = (self.pr(f.id), self.settings.github_account.clone()) else { return };
        let job = GitJob::OpenPr {
            id: p.id,
            session: p.session.clone(),
            dir: p.directory.clone(),
            account,
            title: f.title.text.trim().to_owned(),
            body: f.body.text.clone(),
            base: f.base.text.trim().to_owned(),
            number: p.number,
        };
        if let Some(f) = &mut self.agents.prs.form {
            f.opening = true;
            f.error = None;
        }
        self.send(Command::Git(job));
    }

    pub fn dismiss_opened_pr(&mut self, session: &str) {
        self.agents.prs.opened.remove(session);
    }

    /// The worker's answer to a `GitJob::PrBranch` or `GitJob::OpenPr`.
    pub fn got_pr_git(&mut self, done: GitDone) {
        match done {
            GitDone::PrBranch { id, result } => {
                if let Some(f) = self.agents.prs.form.as_mut().filter(|f| f.id == id) {
                    f.branch = Some(result);
                }
            }
            GitDone::PrOpened { id, session, result } => match result {
                Ok(url) => {
                    self.sound(Sound::Pushed);
                    let prs = &mut self.agents.prs;
                    let update = prs.list.iter().find(|p| p.id == id).is_some_and(|p| p.number.is_some());
                    let title = prs.form.as_ref().filter(|f| f.id == id).map(|f| f.title.text.trim().to_owned());
                    let title = title.or_else(|| prs.list.iter().find(|p| p.id == id).map(|p| p.title.clone())).unwrap_or_default();
                    prs.opened.insert(session.clone(), (title, url.clone(), update));
                    self.settle_pr(id, PrState::Opened(url));
                    // The push moved the branch, and the board's pull requests have a new one.
                    self.check_commits(&session);
                    self.send(Command::Sync);
                }
                Err(e) => {
                    self.sound(Sound::Error);
                    if let Some(f) = self.agents.prs.form.as_mut().filter(|f| f.id == id) {
                        f.opening = false;
                        f.error = Some(e);
                    }
                }
            },
            _ => {}
        }
    }
}

/// Whether a timeline tool call is `suggest_pr`, as code mode or OpenCode names it.
fn is_suggest_call(name: &str) -> bool {
    let tool = crate::sources::pr_tool::TOOL;
    name.strip_prefix(crate::sources::commit_tool::MCP_NAME).and_then(|rest| rest.strip_prefix(['.', '_'])) == Some(tool)
}

/// The pending suggestion a timeline call in `session` made, matched by its title. None for a
/// call that failed, or one opened, dismissed or replaced since.
pub fn for_call<'a>(s: &'a State, session: &str, call: &session_view::tools::Call) -> Option<&'a PrSuggestion> {
    if !is_suggest_call(call.name) || *call.status != opencode_kit::model::ToolStatus::Completed {
        return None;
    }
    let title = call.input["title"].as_str()?.trim();
    // A subagent's call shows in its own session; its suggestion is its root's (the chat's).
    let focused = s.agents.live.focused.as_deref();
    s.agents.prs.list.iter().find(|p| (p.session == session || Some(p.session.as_str()) == focused) && p.title == title)
}

/// A suggestion's call in the timeline: Open pull request, which opens its popover over the tray.
pub fn row_action(s: &State, session: &str, call: &session_view::tools::Call) -> Option<El> {
    let p = for_call(s, session, call)?;
    let id = p.id;
    let k = crate::theme::kit(&s.settings.look());
    let open = s.agents.prs.form.as_ref().is_some_and(|f| f.id == id);
    let label = if p.number.is_some() { "Update pull request" } else { "Open pull request" };
    let b = IconButton::new(&rune_theme_opencode::icons::CIRCLE_CHECK)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(rune_kit::ControlSize::Small)
        .label(label)
        .help(label)
        .disabled(open)
        .on_press(move |s: &mut State| s.open_pr_form(id))
        .build(&k);
    Some(b.key(format!("pr-row-{}", call.id)))
}

/// What `row_action` shows can change without the call changing: when suggestions are settled
/// or the popover opens.
pub fn row_action_version(s: &State) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in &s.agents.prs.list {
        p.id.hash(&mut h);
    }
    s.agents.prs.form.as_ref().map(|f| f.id).hash(&mut h);
    h.finish()
}

/// What the tray shows for the session: its pending suggestion and the pull request last opened
/// here. Empty when there's neither.
pub fn tray_rows(s: &State, k: &Kit, session: &str, layer: &mut Vec<El>) -> Vec<El> {
    let c = &k.c;
    let mut out = Vec::new();
    if let Some(p) = s.pr_for(session) {
        let label = match p.number {
            Some(n) => format!("Suggested update to #{n}"),
            None => "Suggested pull request".to_owned(),
        };
        out.push(text(label).font(k.ty.small).color(c.text_faint).key("pr-label"));
        out.push(suggestion_row(s, p, k, layer));
    }
    if let Some((title, url, update)) = s.agents.prs.opened.get(session) {
        let sid = session.to_owned();
        let close = IconButton::new(&glyphs::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(rune_kit::ControlSize::Small)
            .label("Dismiss")
            .help("Dismiss")
            .on_press(move |s: &mut State| s.dismiss_opened_pr(&sid))
            .build(k)
            .key("pr-opened-dismiss");
        let what = if *update { "Updated" } else { "Opened" };
        out.push(
            row()
                .key("pr-opened")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(format!("{what} pull request: {title}")).font(k.ty.small).color(crate::view::green(k)).truncate().grow(1.0).shrink().min_w(0.0))
                .child(crate::view::open_button("View", url, "pr-opened-view", k))
                .child(close),
        );
    }
    out
}

fn suggestion_row(s: &State, p: &PrSuggestion, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let id = p.id;
    let into = match (&p.number, p.base.is_empty()) {
        (Some(_), true) => "Its title and description".to_owned(),
        (Some(_), false) => format!("Its title, description and base ({})", p.base),
        (None, true) => "Into the default branch".to_owned(),
        (None, false) => format!("Into {}", p.base),
    };
    let body = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(text(p.title.clone()).font(k.ty.ui).color(c.text_base).truncate())
        .child(text(into).font(k.ty.small).color(c.text_faint).truncate());
    let form = s.agents.prs.form.as_ref().filter(|f| f.id == id);
    let opening = form.is_some_and(|f| f.opening);
    let label = if p.number.is_some() { "Update" } else { "Open" };
    let trigger = button(label).on_press(move |s: &mut State| s.open_pr_form(id)).build(k).key(format!("pr-open-{id}"));
    let open = popover(s, p, trigger, k, layer);
    let dismiss = IconButton::new(&glyphs::CLOSE)
        .variant(IconButtonVariant::GhostMuted)
        .label("Dismiss suggestion")
        .help("Dismiss")
        .disabled(opening)
        .on_press(move |s: &mut State| s.dismiss_pr(id))
        .build(k)
        .key(format!("pr-dismiss-{id}"));
    row()
        .key(format!("pr-{id}"))
        .w_full()
        .padding(8.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.sm)
        .border(1.0, c.border_muted)
        .fill(c.layer_01)
        .child(body)
        .child(open)
        .child(dismiss)
}

/// The popover: title, description and base, editable, the branch it goes from and the account
/// it goes as, then Cancel and Open (or Update).
fn popover(s: &State, p: &PrSuggestion, trigger: El, k: &Kit, layer: &mut Vec<El>) -> El {
    let form = s.agents.prs.form.as_ref().filter(|f| f.id == p.id);
    let heading = match p.number {
        Some(n) => format!("Update #{n}"),
        None => "Open pull request".to_owned(),
    };
    let pop = Popover::new(format!("pr-pop-{}", p.id)).trigger(trigger).title(heading.clone()).label(heading).placement(Placement::TopEnd).open(form.is_some()).on_close(|s: &mut State| s.close_pr_form());
    let Some(f) = form else { return pop.build(k, layer) };
    let c = &k.c;
    let title = TextInput::new(&f.title)
        .label("Title")
        .width(None)
        .invalid(f.title.text.trim().is_empty())
        .on_edit(|s: &mut State| &mut editing(s).title)
        .on_submit(|s: &mut State, _| s.confirm_pr())
        .build(k)
        .key("pr-title");
    let body = TextArea::new(&f.body).label("Description").auto_grow(6, 14).width(None).on_edit(|s: &mut State| &mut editing(s).body).build(k).key("pr-body");
    let base = TextInput::new(&f.base)
        .label("Base")
        .placeholder("The repository's default branch")
        .width(None)
        .on_edit(|s: &mut State| &mut editing(s).base)
        .on_submit(|s: &mut State, _| s.confirm_pr())
        .build(k)
        .key("pr-base");
    let mut col_ = col()
        .w_full()
        .gap(12.0)
        .child(Field::new().label("Title").control(title).build(k))
        .child(Field::new().label("Description").control(body).build(k))
        .child(Field::new().label("Base").control(base).build(k));
    let account = s.settings.github_account.as_deref().map(|a| format!(" as {a}")).unwrap_or_default();
    match &f.branch {
        None => col_ = col_.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Reading the branch").font(k.ty.small).color(c.text_muted))),
        Some(Ok(Some(b))) => {
            col_ = col_.child(text(format!("Pushes {b}, then opens it on GitHub{account}")).font(k.ty.small).color(c.text_muted).wrap().key("pr-branch"));
        }
        Some(Ok(None)) => col_ = col_.child(text("HEAD isn't on a branch: commit first (Commit creates one).").font(k.ty.small).color(amber(k)).wrap().key("pr-branch")),
        Some(Err(e)) => col_ = col_.child(text(format!("Couldn't read the branch: {e}")).font(k.ty.small).color(red(k)).wrap()),
    }
    if s.settings.github_account.is_none() {
        col_ = col_.child(text("Pick a GitHub account in Settings › Connections to open it.").font(k.ty.small).color(amber(k)).wrap().key("pr-no-account"));
    }
    let waiting = s.commits_for(&p.session).count();
    if waiting > 0 {
        let n = if waiting == 1 { "1 suggested commit isn't".to_owned() } else { format!("{waiting} suggested commits aren't") };
        col_ = col_.child(text(format!("{n} committed yet: the pull request won't have it until it is.")).font(k.ty.small).color(amber(k)).wrap().key("pr-uncommitted"));
    }
    if let Some(e) = &f.error {
        col_ = col_.child(col().w_full().max_h(160.0).scroll(ScrollSpec { stick_bottom: false }).child(text(e.clone()).font(k.ty.small).color(red(k)).wrap()).key("pr-error"));
    }
    let blocked = s.pr_blocked(f);
    let go_label = match (f.opening, p.number.is_some()) {
        (true, _) => "Opening",
        (false, true) => "Update",
        (false, false) => "Open",
    };
    let go = button(go_label).disabled(blocked.is_some()).on_press(|s: &mut State| s.confirm_pr()).build(k).key("pr-confirm");
    let cancel = button("Cancel").disabled(f.opening).on_press(|s: &mut State| s.close_pr_form()).build(k).key("pr-cancel");
    col_ = col_.child(row().w_full().justify_end().gap(8.0).child(cancel).child(go));
    let wide = crate::theme::popover_kit(k, 480.0, 480.0);
    pop.child(col_).build(&wide, layer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggestion(title: &str) -> PrSuggestion {
        PrSuggestion {
            id: 0,
            session: "ses_2".into(),
            directory: "/w".into(),
            title: title.into(),
            body: "Body".into(),
            base: "main".into(),
            number: None,
            created_at: 1,
            state: PrState::Pending,
        }
    }

    #[test]
    fn a_newer_suggestion_replaces_the_sessions_pending_one() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.got_pr(suggestion("First"));
        s.got_pr(suggestion("Second"));
        assert_eq!(s.agents.prs.list.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(), ["Second"]);
        s.got_pr(PrSuggestion { session: "ses_other".into(), ..suggestion("Elsewhere") });
        assert_eq!(s.agents.prs.list.len(), 2, "one per session");
    }

    #[test]
    fn opening_waits_for_the_branch_then_settles_with_its_url() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.settings.github_account = Some("sam".into());
        s.got_pr(suggestion("Copy button"));
        let id = s.pr_for("ses_2").unwrap().id;
        s.open_pr_form(id);
        let blocked = |s: &State| s.pr_blocked(s.agents.prs.form.as_ref().unwrap());
        assert_eq!(blocked(&s), Some("Reading the branch"));
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(None) });
        assert_eq!(blocked(&s), Some("HEAD isn't on a branch"));
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(Some("main".into())) });
        assert_eq!(blocked(&s), Some("Pick another base"), "main into main");
        s.agents.prs.form.as_mut().unwrap().base = TextEdit::new("");
        assert_eq!(blocked(&s), None, "an empty base is the default branch");
        s.settings.github_account = None;
        assert_eq!(blocked(&s), Some("Pick a GitHub account in Settings"));
        s.settings.github_account = Some("sam".into());

        s.confirm_pr();
        assert!(s.agents.prs.form.as_ref().unwrap().opening);
        s.close_pr_form();
        s.dismiss_opened_pr("ses_2");
        assert!(s.agents.prs.form.is_some(), "not closed mid-open");
        s.got_pr_git(GitDone::PrOpened { id, session: "ses_2".into(), result: Err("no remote".into()) });
        let f = s.agents.prs.form.as_ref().unwrap();
        assert_eq!((f.opening, f.error.as_deref()), (false, Some("no remote")));
        s.agents.prs.form.as_mut().unwrap().title = TextEdit::new("Copy button (edited)");
        s.got_pr_git(GitDone::PrOpened { id, session: "ses_2".into(), result: Ok("https://github.com/lumen-labs/lumen/pull/12".into()) });
        assert!(s.pr_for("ses_2").is_none() && s.agents.prs.form.is_none());
        assert_eq!(s.agents.prs.opened.get("ses_2"), Some(&("Copy button (edited)".into(), "https://github.com/lumen-labs/lumen/pull/12".into(), false)));
        s.dismiss_opened_pr("ses_2");
        assert!(s.agents.prs.opened.is_empty());
    }

    #[test]
    fn a_suggest_pr_call_in_the_timeline_finds_its_pending_suggestion() {
        use opencode_kit::model::ToolStatus;
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.got_pr(suggestion("Copy button"));
        let found = |s: &State, name: &str, status: ToolStatus, title: &str| {
            let input = serde_json::json!({"title": title, "body": ""});
            let call = session_view::tools::Call { id: "t1", name, status: &status, input: &input, metadata: &serde_json::Value::Null };
            for_call(s, "ses_2", &call).map(|p| p.title.clone())
        };
        assert_eq!(found(&s, "junction.suggest_pr", ToolStatus::Completed, "Copy button").as_deref(), Some("Copy button"));
        assert_eq!(found(&s, "junction_suggest_pr", ToolStatus::Completed, " Copy button ").as_deref(), Some("Copy button"), "trimmed as stored");
        assert_eq!(found(&s, "junction.suggest_commit", ToolStatus::Completed, "Copy button"), None);
        assert_eq!(found(&s, "junction.suggest_pr", ToolStatus::Error, "Copy button"), None);
        assert_eq!(found(&s, "junction.suggest_pr", ToolStatus::Completed, "An older one"), None, "replaced since");
        let before = row_action_version(&s);
        let id = s.pr_for("ses_2").unwrap().id;
        s.dismiss_pr(id);
        assert_ne!(row_action_version(&s), before);
        assert_eq!(found(&s, "junction.suggest_pr", ToolStatus::Completed, "Copy button"), None);
    }
}
