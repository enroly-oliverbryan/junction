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
use std::time::Instant;

use rune::{El, ScrollSpec, TextEdit, col, row, text};
use rune_kit::{Field, IconButton, IconButtonVariant, Kit, Placement, Popover, Spinner, TextArea, TextInput, glyphs};

use crate::State;
use crate::commits::{GitDone, GitJob};
use crate::model::{PrState, PrSuggestion};
use crate::sounds::Sound;
use crate::sources::pr_tool::Target;
use crate::sync::Command;
use crate::view::{amber, button, red};

#[derive(Default)]
pub struct Prs {
    /// Pending suggestions, at most one per session.
    pub list: Vec<PrSuggestion>,
    /// The Open pull request popover, while open.
    pub form: Option<PrForm>,
    /// The pull request last opened or updated here, per session. Shown under the tray for
    /// `commits::LAST_FOR` (`commits::expire`), or, with a note, until dismissed or replaced.
    pub opened: HashMap<String, OpenedPr>,
}

pub struct OpenedPr {
    pub title: String,
    pub url: String,
    pub update: bool,
    /// What didn't go as asked (a base GitHub refused for a stack).
    pub note: Option<String>,
    pub at: Instant,
}

pub struct PrForm {
    pub id: i64,
    pub title: TextEdit,
    pub body: TextEdit,
    pub base: TextEdit,
    /// What it goes from (`pr_tool::target`): None until read.
    pub branch: Option<Result<Target, String>>,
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

    /// An agent suggested a pull request: record it in place of the session's pending one,
    /// unless the MCP call already did.
    pub fn got_pr(&mut self, mut p: PrSuggestion) {
        if p.id == 0
            && let Some(db) = &self.db
        {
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

    /// The agent retracted `id` (already so in the store): it leaves the tray, unless it's being
    /// opened, whose outcome settles it.
    pub fn retracted_pr(&mut self, id: i64) {
        if !self.agents.prs.form.as_ref().is_some_and(|f| f.id == id && f.opening) {
            self.forget_pr(id);
        }
    }

    fn settle_pr(&mut self, id: i64, state: PrState) {
        self.persist(|db| db.settle_pr(id, &state));
        self.forget_pr(id);
    }

    fn forget_pr(&mut self, id: i64) {
        let prs = &mut self.agents.prs;
        prs.list.retain(|x| x.id != id);
        if prs.form.as_ref().is_some_and(|f| f.id == id) {
            prs.form = None;
        }
    }

    /// Opens the popover on `id`, reading the folder's branch (and an update's pull request).
    pub fn open_pr_form(&mut self, id: i64) {
        let Some(p) = self.pr(id).cloned() else { return };
        let account = self.settings.github_account.clone();
        self.agents.prs.form = Some(PrForm {
            id,
            title: TextEdit::new(p.title),
            body: TextEdit::new(p.body),
            base: TextEdit::new(p.base),
            branch: None,
            opening: false,
            error: None,
        });
        self.send(Command::Git(GitJob::PrBranch { id, dir: p.directory, account, number: p.number }));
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
        let update = self.pr(f.id).is_some_and(|p| p.number.is_some());
        match &f.branch {
            None if update => Some("Reading the pull request"),
            None => Some("Reading the branch"),
            Some(Err(_)) if update => Some("Couldn't read the pull request"),
            Some(Err(_)) => Some("Couldn't read the branch"),
            // An update needn't push: it's on GitHub already.
            Some(Ok(t)) if t.head().is_none() => Some("HEAD isn't on a branch"),
            Some(Ok(t)) if t.head() == Some(f.base.text.trim()) => Some("Pick another base"),
            Some(Ok(_)) => None,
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

    /// The worker's answer to a `GitJob::PrBranch` or `GitJob::OpenPr`.
    pub fn got_pr_git(&mut self, done: GitDone) {
        match done {
            GitDone::PrBranch { id, result } => {
                if let Some(f) = self.agents.prs.form.as_mut().filter(|f| f.id == id) {
                    // An update with no base asked for shows the one it has, which stays unless edited.
                    if let Ok(Target { pr: Some(pr), .. }) = &result
                        && f.base.text.trim().is_empty()
                    {
                        f.base = TextEdit::new(pr.base.clone());
                    }
                    f.branch = Some(result);
                }
            }
            GitDone::PrOpened { id, session, result } => match result {
                Ok(opened) => {
                    self.sound(Sound::Pushed);
                    let prs = &mut self.agents.prs;
                    let update = prs.list.iter().find(|p| p.id == id).is_some_and(|p| p.number.is_some());
                    let title = prs.form.as_ref().filter(|f| f.id == id).map(|f| f.title.text.trim().to_owned());
                    let title = title.or_else(|| prs.list.iter().find(|p| p.id == id).map(|p| p.title.clone())).unwrap_or_default();
                    let url = opened.url;
                    let text = opened_note(update, &url, &title, opened.note.as_deref());
                    let description = format!("{} pull request: {title}", if update { "Updated" } else { "Opened" });
                    prs.opened.insert(session.clone(), OpenedPr { title, url: url.clone(), update, note: opened.note, at: Instant::now() });
                    self.settle_pr(id, PrState::Opened(url));
                    self.tell_agent(&session, "pr-opened", description, text);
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

/// What the agent hears once its suggestion is opened or its update made (`State::tell_agent`).
fn opened_note(update: bool, url: &str, title: &str, note: Option<&str>) -> String {
    let did = if update { format!("updated pull request {url} as you suggested") } else { format!("pushed the branch and opened your pull request suggestion as {url}") };
    let note = note.map(|n| format!("\n\nNot everything went as asked: {n}")).unwrap_or_default();
    format!("The user {did}, titled \"{title}\".{note}")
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
    let input = call.payload.input();
    let title = input["title"].as_str()?.trim();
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
    if let Some(o) = s.agents.prs.opened.get(session) {
        let what = if o.update { "Updated" } else { "Opened" };
        let mut line = row()
            .key("pr-opened")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(text(format!("{what} pull request: {}", o.title)).font(k.ty.small).color(crate::view::green(k)).truncate().grow(1.0).shrink().min_w(0.0))
            .child(crate::view::open_button("View", &o.url, "pr-opened-view", k));
        if o.note.is_some() {
            let session = session.to_owned();
            let close = IconButton::new(&glyphs::CLOSE)
                .variant(IconButtonVariant::GhostMuted)
                .label("Dismiss")
                .help("Dismiss")
                .on_press(move |s: &mut State| {
                    s.agents.prs.opened.remove(&session);
                })
                .build(k)
                .key("pr-opened-dismiss");
            line = line.child(close);
        }
        out.push(line);
        if let Some(note) = &o.note {
            out.push(text(note.clone()).font(k.ty.small).color(amber(k)).wrap().key("pr-opened-note"));
        }
    }
    out
}

fn suggestion_row(s: &State, p: &PrSuggestion, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let id = p.id;
    let into = match (&p.number, p.base.is_empty()) {
        (Some(_), true) => "Its title and description, keeping its base".to_owned(),
        (Some(_), false) => format!("Its title and description, onto {}", p.base),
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
    let Some(f) = form else { return crate::view::popover(pop, k, layer) };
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
        .placeholder(if p.number.is_some() { "Its current base" } else { "The repository's default branch" })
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
    let note = |t: String, color| text(t).font(k.ty.small).color(color).wrap().key("pr-branch");
    match (&f.branch, p.number) {
        (None, n) => {
            let what = if n.is_some() { "Reading the pull request" } else { "Reading the branch" };
            col_ = col_.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text(what).font(k.ty.small).color(c.text_muted)));
        }
        (Some(Err(e)), Some(n)) => col_ = col_.child(note(format!("Couldn't read #{n}: {e}"), red(k))),
        (Some(Err(e)), None) => col_ = col_.child(note(format!("Couldn't read the branch: {e}"), red(k))),
        (Some(Ok(t)), Some(n)) => {
            if let Some(pr) = &t.pr {
                col_ = col_.child(changes_view(&changes(pr, &f.title.text, &f.body.text, &f.base.text), n, k));
            }
            let head = t.head().unwrap_or_default();
            let line = match (t.pushes(), t.branch.as_deref()) {
                (Some(b), _) => format!("Pushes {b}, then updates #{n} on GitHub{account}"),
                (None, Some(b)) => format!("Updates #{n} on GitHub{account}. Doesn't push: this folder is on {b}, not #{n}'s branch {head}."),
                (None, None) => format!("Updates #{n} on GitHub{account}. Doesn't push: this folder isn't on #{n}'s branch {head}."),
            };
            col_ = col_.child(note(line, c.text_muted));
        }
        (Some(Ok(t)), None) => match t.pushes() {
            Some(b) => col_ = col_.child(note(format!("Pushes {b}, then opens it on GitHub{account}"), c.text_muted)),
            None => col_ = col_.child(note("HEAD isn't on a branch: commit first (Commit creates one).".into(), amber(k))),
        },
    }
    if s.settings.github_account.is_none() {
        col_ = col_.child(text("Pick a GitHub account in Settings › GitHub to open it.").font(k.ty.small).color(amber(k)).wrap().key("pr-no-account"));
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
    // An update's diff wants the room.
    let w = if p.number.is_some() { 560.0 } else { 480.0 };
    let wide = crate::theme::popover_kit(k, w, w);
    crate::view::popover(pop.child(col_), &wide, layer)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Same,
    Added,
    Removed,
    /// Unchanged lines left out between two hunks.
    Gap,
}

/// A line of an update's diff, with the byte ranges of it that changed against its pair.
#[derive(Debug, PartialEq)]
struct DiffRow {
    kind: Kind,
    text: String,
    changes: Vec<std::ops::Range<usize>>,
}

/// What an update changes on the pull request as it is now: each part's diff, empty when it
/// stays as it is.
#[derive(Debug, Default, PartialEq)]
struct Changes {
    title: Vec<DiffRow>,
    /// The base it has and the one asked for.
    base: Option<(String, String)>,
    body: Vec<DiffRow>,
}

impl Changes {
    fn none(&self) -> bool {
        self.title.is_empty() && self.base.is_none() && self.body.is_empty()
    }
}

/// The popover's title, description and base against `pr`'s, as the update would send them
/// (`gh pr edit` trims the title; an empty base keeps the one it has).
fn changes(pr: &crate::sources::github::PrRefs, title: &str, body: &str, base: &str) -> Changes {
    let mut out = Changes::default();
    let (old, new) = (pr.title.trim(), title.trim());
    if old != new {
        let (a, b) = rune_kit::diff::word_diff(old, new);
        out.title.push(DiffRow { kind: Kind::Removed, text: old.to_owned(), changes: a.into_iter().collect() });
        out.title.push(DiffRow { kind: Kind::Added, text: new.to_owned(), changes: b.into_iter().collect() });
    }
    let base = base.trim();
    if !base.is_empty() && base != pr.base {
        out.base = Some((pr.base.clone(), base.to_owned()));
    }
    // GitHub hands descriptions written in its editor back with CRLFs.
    let (old, new) = (pr.body.replace("\r\n", "\n"), body.replace("\r\n", "\n"));
    if old.trim_end() != new.trim_end() {
        // Both ending in one newline, so a last line followed by more isn't read as changed.
        let (old, new) = (format!("{}\n", old.trim_end()), format!("{}\n", new.trim_end()));
        let diff = rune_kit::diff::FileDiff::from_texts_with_context("description", &old, &new, 2);
        for (i, h) in diff.hunks.iter().enumerate() {
            if i > 0 {
                out.body.push(DiffRow { kind: Kind::Gap, text: String::new(), changes: Vec::new() });
            }
            for l in &h.lines {
                let kind = match l.kind {
                    rune_kit::diff::LineKind::Context => Kind::Same,
                    rune_kit::diff::LineKind::Added => Kind::Added,
                    rune_kit::diff::LineKind::Removed => Kind::Removed,
                };
                out.body.push(DiffRow { kind, text: l.text.clone(), changes: l.changes.clone() });
            }
        }
    }
    out
}

/// The update's changes under the fields: the title's and description's lines red and green,
/// with the words changed lit, and the base's move.
fn changes_view(ch: &Changes, n: u64, k: &Kit) -> El {
    let c = &k.c;
    let mut out = col().w_full().gap(6.0).key("pr-changes");
    if ch.none() {
        return out.child(text(format!("Nothing changes on #{n}: its title, description and base stay as they are.")).font(k.ty.small).color(c.text_muted).wrap());
    }
    let label = |t: &str| text(t.to_owned()).font(k.ty.small_medium).color(c.text_faint);
    out = out.child(label(&format!("Changes to #{n}")));
    let frame = |key: &str| col().key(key.to_owned()).w_full().radius(k.radius.sm).border(1.0, c.border_muted).clip_rounded(k.radius.sm);
    if !ch.title.is_empty() {
        out = out.child(ch.title.iter().fold(frame("pr-changes-title"), |f, r| f.child(diff_row(r, k))));
    }
    if let Some((from, to)) = &ch.base {
        out = out.child(text(format!("Base: {from} → {to}")).font(k.ty.small).color(c.text_muted).wrap().key("pr-changes-base"));
    }
    if !ch.body.is_empty() {
        let rows = ch.body.iter().fold(col().w_full(), |f, r| f.child(diff_row(r, k)));
        out = out.child(frame("pr-changes-body").max_h(240.0).scroll(ScrollSpec { stick_bottom: false }).child(rows));
    }
    out
}

fn diff_row(r: &DiffRow, k: &Kit) -> El {
    let c = &k.c;
    let font = rune::TextStyle { size: 11.0, line_height: 16.0, ..k.ty.mono };
    if r.kind == Kind::Gap {
        return row().w_full().px(8.0).fill(c.layer_01).child(text("⋯").font(font).color(c.text_faint));
    }
    let (sign, tint) = match r.kind {
        Kind::Added => ("+", Some(crate::view::green(k))),
        Kind::Removed => ("-", Some(red(k))),
        _ => (" ", None),
    };
    // An empty line still takes a line's height.
    let line = if r.text.is_empty() { " ".to_owned() } else { r.text.clone() };
    let mut body = text(line).font(font).color(if tint.is_some() { c.text_base } else { c.text_muted }).wrap().grow(1.0).shrink().min_w(0.0);
    if let Some(t) = tint {
        body = body.text_highlights(r.changes.iter().map(|ch| rune::TextHighlight::new(ch.clone(), t.alpha(0.35))));
    }
    let mut out = row().w_full().px(8.0).gap(8.0).child(text(sign).font(font).color(tint.unwrap_or(c.text_faint))).child(body);
    if let Some(t) = tint {
        out = out.fill(t.alpha(0.12));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::pr_tool::Opened;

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
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(Target { branch: None, pr: None }) });
        assert_eq!(blocked(&s), Some("HEAD isn't on a branch"));
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(Target { branch: Some("main".into()), pr: None }) });
        assert_eq!(blocked(&s), Some("Pick another base"), "main into main");
        s.agents.prs.form.as_mut().unwrap().base = TextEdit::new("");
        assert_eq!(blocked(&s), None, "an empty base is the default branch");
        s.settings.github_account = None;
        assert_eq!(blocked(&s), Some("Pick a GitHub account in Settings"));
        s.settings.github_account = Some("sam".into());

        s.confirm_pr();
        assert!(s.agents.prs.form.as_ref().unwrap().opening);
        s.close_pr_form();
        assert!(s.agents.prs.form.is_some(), "not closed mid-open");
        s.got_pr_git(GitDone::PrOpened { id, session: "ses_2".into(), result: Err("no remote".into()) });
        let f = s.agents.prs.form.as_ref().unwrap();
        assert_eq!((f.opening, f.error.as_deref()), (false, Some("no remote")));
        s.agents.prs.form.as_mut().unwrap().title = TextEdit::new("Copy button (edited)");
        let url = "https://github.com/lumen-labs/lumen/pull/12";
        s.got_pr_git(GitDone::PrOpened { id, session: "ses_2".into(), result: Ok(Opened { url: url.into(), note: None }) });
        assert!(s.pr_for("ses_2").is_none() && s.agents.prs.form.is_none());
        let o = s.agents.prs.opened.get("ses_2").unwrap();
        assert_eq!((o.title.as_str(), o.url.as_str(), o.update), ("Copy button (edited)", url, false));
        let mut tx = rune::Tx::default();
        assert!(!crate::commits::expire(&mut s, &mut tx), "still showing");
        s.agents.prs.opened.get_mut("ses_2").unwrap().at = Instant::now() - crate::commits::LAST_FOR;
        assert!(crate::commits::expire(&mut s, &mut tx), "gone after LAST_FOR");
        assert!(s.agents.prs.opened.is_empty());
    }

    #[test]
    fn an_update_reads_its_pull_request_and_keeps_its_base() {
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.settings.github_account = Some("sam".into());
        s.got_pr(PrSuggestion { base: String::new(), number: Some(9), ..suggestion("Audit log, part 2") });
        let id = s.pr_for("ses_2").unwrap().id;
        s.open_pr_form(id);
        let blocked = |s: &State| s.pr_blocked(s.agents.prs.form.as_ref().unwrap());
        assert_eq!(blocked(&s), Some("Reading the pull request"));
        let pr = crate::sources::github::PrRefs { head: "audit-m2".into(), base: "audit-m1".into(), ..Default::default() };
        // The folder on another branch, or none: the update doesn't push, and isn't blocked.
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(Target { branch: None, pr: Some(pr.clone()) }) });
        assert_eq!(blocked(&s), None);
        assert_eq!(s.agents.prs.form.as_ref().unwrap().base.text, "audit-m1", "its current base, shown");
        s.agents.prs.form.as_mut().unwrap().base = TextEdit::new("audit-m2");
        assert_eq!(blocked(&s), Some("Pick another base"), "its own head, not the folder's branch");

        s.agents.prs.form.as_mut().unwrap().base = TextEdit::new("main");
        s.got_pr_git(GitDone::PrBranch { id, result: Ok(Target { branch: Some("feature/x".into()), pr: Some(pr) }) });
        assert_eq!(s.agents.prs.form.as_ref().unwrap().base.text, "main", "an edited base stays");

        // A refused base change still updates it, and the note stays until dismissed.
        let note = "GitHub won't move #9 onto main because it's part of a stack".to_owned();
        s.got_pr_git(GitDone::PrOpened { id, session: "ses_2".into(), result: Ok(Opened { url: "https://github.com/lumen-labs/lumen/pull/9".into(), note: Some(note) }) });
        s.agents.prs.opened.get_mut("ses_2").unwrap().at = Instant::now() - crate::commits::LAST_FOR;
        assert!(!crate::commits::expire(&mut s, &mut rune::Tx::default()));
        assert!(s.agents.prs.opened.get("ses_2").is_some_and(|o| o.update && o.note.is_some()));
    }

    #[test]
    fn an_updates_diff_is_against_the_pull_request_as_it_is() {
        let pr = crate::sources::github::PrRefs { head: "a".into(), base: "main".into(), title: "Audit log".into(), body: "One\r\nTwo\r\nThree\r\n".into() };
        // The same, give or take a trailing newline, CRLFs and a blank base: nothing changes.
        assert!(changes(&pr, " Audit log ", "One\nTwo\nThree", "").none());
        let ch = changes(&pr, "Audit log, part 2", "One\nTwo, edited\nThree", "dev");
        let kinds: Vec<(Kind, &str)> = ch.title.iter().map(|r| (r.kind, r.text.as_str())).collect();
        assert_eq!(kinds, [(Kind::Removed, "Audit log"), (Kind::Added, "Audit log, part 2")]);
        assert_eq!(ch.base, Some(("main".into(), "dev".into())));
        let body: Vec<(Kind, &str)> = ch.body.iter().map(|r| (r.kind, r.text.as_str())).collect();
        assert_eq!(body, [(Kind::Same, "One"), (Kind::Removed, "Two"), (Kind::Added, "Two, edited"), (Kind::Same, "Three")]);
        assert!(!ch.body[2].changes.is_empty(), "the words changed are lit");
        // A line added after the last one leaves that one unchanged.
        let body: Vec<Kind> = changes(&pr, "Audit log", "One\nTwo\nThree\nFour", "").body.iter().map(|r| r.kind).collect();
        assert_eq!(body, [Kind::Same, Kind::Same, Kind::Added]);
    }

    #[test]
    fn the_agent_hears_its_pull_request_opened_or_updated() {
        let opened = opened_note(false, "https://x/pull/12", "Copy button", None);
        assert_eq!(opened, "The user pushed the branch and opened your pull request suggestion as https://x/pull/12, titled \"Copy button\".");
        let updated = opened_note(true, "https://x/pull/9", "Audit log", Some("GitHub kept the base"));
        assert!(updated.starts_with("The user updated pull request https://x/pull/9 as you suggested") && updated.ends_with("Not everything went as asked: GitHub kept the base"));
    }

    #[test]
    fn a_suggest_pr_call_in_the_timeline_finds_its_pending_suggestion() {
        use opencode_kit::model::ToolStatus;
        let mut s = crate::init();
        crate::scene_agent_chat(&mut s);
        s.got_pr(suggestion("Copy button"));
        let found = |s: &State, name: &str, status: ToolStatus, title: &str| {
            let input = serde_json::json!({"title": title, "body": ""});
            let payload = opencode_kit::model::ToolPayload::new(name, input, serde_json::Value::Null);
            let call = session_view::tools::Call::from_payload("t1", name, &status, &payload);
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
