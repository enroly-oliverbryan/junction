//! Scheduled automations, the UI's half (`docs/AUTOMATIONS.md`; the worker's is
//! `sources/automations.rs`): the snapshot the worker sends, Settings › Automations (each
//! automation's card with Approve, Pause or Resume, Run now and Delete, and its recent runs),
//! the widget's Automations section (each automation's latest run), and what a run's ending
//! does: its outcome counted by the worker, quiet when it finished, Master woken when it failed.

use std::collections::HashSet;

use rune::{El, Tx, col, row, text};
use rune_kit::{Kit, SegmentedControl};

use crate::State;
use crate::master::wake::{Ended as WakeEnded, Prompter};
use crate::model::{Owner, Session};
use crate::sources::automations::{Automation, Done, Ended, Job, Outcome, Rule, Snapshot, Standing};
use crate::sync::Command;
use crate::view::button;

/// The runs a card lists.
const CARD_RUNS: usize = 5;
/// Settings' choices for keeping finished runs, in days; 0 keeps them until deleted.
const KEEP_STEPS: [u32; 4] = [1, 7, 30, 0];

#[derive(Default)]
pub struct Automations {
    pub snap: Snapshot,
    /// Automations with a job under way (their buttons wait).
    pub busy: HashSet<i64>,
    /// The automation whose Delete asks to be confirmed.
    pub confirm_delete: Option<i64>,
    /// The pending automations already heard of; None before the first snapshot.
    known_pending: Option<HashSet<i64>>,
}

impl State {
    /// Sends an automation job for `id`; its buttons wait until it's done.
    pub fn automation_job(&mut self, id: i64, job: Job) {
        self.automations.confirm_delete = None;
        self.automations.busy.insert(id);
        self.send(Command::Automation(job));
    }

    /// The worker's snapshot. A newly pending automation gets a toast: it waits for the user.
    pub(crate) fn got_automations(&mut self, snap: Snapshot) {
        let pending: HashSet<i64> = snap.automations.iter().filter(|a| a.standing() == Standing::Pending).map(|a| a.id).collect();
        let new: Vec<String> = match &self.automations.known_pending {
            Some(known) => snap.automations.iter().filter(|a| pending.contains(&a.id) && !known.contains(&a.id)).map(|a| a.name.clone()).collect(),
            None => Vec::new(),
        };
        for name in new {
            self.toast_succeed("Automation waiting for your approval", format!("{name}: review it in Settings › Automations"));
        }
        self.automations.known_pending = Some(pending);
        self.automations.snap = snap;
    }

    pub(crate) fn automation_done(&mut self, d: Done) {
        self.automations.busy.remove(&d.id);
        match d.result {
            Ok(what) => self.toast_succeed(what, d.name),
            Err(e) => self.toast_fail(format!("Automation \"{}\"", d.name), e),
        }
    }

    /// A run ended: a failure wakes Master, and one that paused the automation is a toast too.
    pub(crate) fn automation_ended(&mut self, e: Ended) {
        if !e.failed {
            return;
        }
        let a = &e.automation;
        if e.paused {
            self.toast_fail(format!("Automation \"{}\" paused", a.name), format!("{} runs failed in a row. Resume it in Settings › Automations.", a.failures));
        }
        let Some(master) = self.master_session().map(|m| m.id.clone()) else { return };
        let Some(run) = self.automations.snap.runs.iter().find(|r| r.automation == a.id && r.outcome == Outcome::Failed).map(|r| r.session.clone()) else { return };
        let Some(session) = self.agents.sessions.iter().find(|s| s.id == run).cloned() else { return };
        let mut about = format!("\"{}\" (id {}), {} failed run{} in a row", a.name, a.id, a.failures, if a.failures == 1 { "" } else { "s" });
        if e.paused {
            about.push_str(", now paused");
        }
        let wake = crate::master::wake::Wake { master, session: session.id.clone(), title: session.title.clone(), ticket: None, ended: WakeEnded::Failed, by: Prompter::Automation(about) };
        self.live(crate::sources::opencode_live::LiveCommand::WakeMaster(Box::new(wake)));
    }

    /// A notice about one of an automation's runs (`LiveEvent::Notice`): a run's ending goes to
    /// the worker. Some(quiet) when it's a run: a finish is quiet (nobody is waiting on it), a
    /// failure, question or permission isn't. None for anything else.
    pub(crate) fn automation_notice(&mut self, ty: &str, session: &str, root: &str) -> Option<bool> {
        self.agents.sessions.iter().find(|a| a.id == root && a.owner == Owner::Automation)?;
        let ended = session == root && ty.starts_with("session.execution.");
        if ended && ty != "session.execution.interrupted" {
            let failed = ty == "session.execution.failed";
            self.send(Command::Automation(Job::RunEnded { session: root.to_owned(), failed }));
        }
        Some(matches!(ty, "session.execution.succeeded") || (ty.starts_with("session.execution.") && session != root))
    }

    /// Opens a run's chat, out of Settings.
    pub fn open_run(&mut self, session: &str) {
        self.close_settings();
        self.open_chat(session);
    }
}

/// The widget's Automations section: each automation's latest run, folded from its header
/// (`Settings::automations_open`). None while there are none.
pub fn section(s: &State, runs: &[&Session], k: &Kit, layer: &mut Vec<El>) -> Option<El> {
    if runs.is_empty() {
        return None;
    }
    let c = &k.c;
    let folded = !s.settings.automations_open;
    let header = row()
        .key("automation-sessions-header")
        .role("button")
        .label(if folded { "Show automations' runs" } else { "Hide automations' runs" })
        .w_full()
        .center_y()
        .gap(6.0)
        .px(4.0)
        .py(2.0)
        .radius(k.radius.sm)
        .child(rune::icon(if folded { &rune_kit::glyphs::CARET_RIGHT } else { &rune_kit::glyphs::TRIANGLE_DOWN }, 12.0).color(c.text_faint))
        .child(text("Automations").font(k.ty.small_medium).color(c.text_muted))
        .child(text(runs.len().to_string()).font(k.ty.small).color(c.text_faint))
        .child(rune::el().grow(1.0))
        .on_press(|s: &mut State| s.update_settings(|st| st.automations_open = !st.automations_open));
    let mut sec = col().key("automation-sessions").w_full().gap(2.0).child(k.interactive(header));
    if !folded {
        for sess in runs {
            sec = sec.child(crate::view::session_row(s, sess, k, layer));
        }
    }
    Some(sec)
}

fn standing_color(st: Standing, k: &Kit) -> rune::Color {
    match st {
        Standing::Pending => crate::view::amber(k),
        Standing::Active => crate::view::green(k),
        Standing::Paused => k.c.text_muted,
        Standing::Failing => crate::view::red(k),
    }
}

/// Settings › Automations: every automation's card, then how long finished runs are kept.
pub fn settings_sections(s: &State, k: &Kit) -> Vec<El> {
    use crate::setup::{note, section};
    let mut list = section("setup-automations", "Automations", None, k).child(note(
        "Prompts that run on a schedule, each in a fresh session. Ask Master to create one; nothing runs until you approve it here. OpenCode runs them, so they run while Junction is closed too.",
        k,
    ));
    if !s.settings.opencode {
        list = list.child(note("OpenCode is off: automations aren't read or run.", k));
    } else if s.automations.snap.automations.is_empty() {
        list = list.child(note("None yet.", k));
    }
    for a in &s.automations.snap.automations {
        list = list.child(card(s, a, k));
    }
    let picked = KEEP_STEPS.iter().position(|d| s.settings.automation_keep_days.unwrap_or(0) == *d);
    let labels = ["1 day", "7 days", "30 days", "Forever"];
    let keep = SegmentedControl::new(&labels, picked)
        .label("Keep finished runs")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.update_settings(|st| st.automation_keep_days = Some(KEEP_STEPS[i]).filter(|d| *d > 0)))
        .build(k)
        .key("automation-keep");
    let keep = section("setup-automation-runs", "Runs", None, k).child(keep).child(note(
        "A run that finished without leaving a commit or pull request suggestion is deleted after this long. Failed runs, and ones that left work behind, stay until you delete them.",
        k,
    ));
    vec![list, keep]
}

/// One automation: its name and standing, schedule and where it runs, prompt, allow-list,
/// actions and recent runs.
fn card(s: &State, a: &Automation, k: &Kit) -> El {
    let c = &k.c;
    let st = a.standing();
    let busy = s.automations.busy.contains(&a.id);
    let head = row()
        .w_full()
        .center_y()
        .gap(8.0)
        .child(text(a.name.clone()).font(k.ty.ui_medium).color(c.text_base).truncate().shrink())
        .child(rune::el().grow(1.0))
        .child(text(st.label()).font(k.ty.small_medium).color(standing_color(st, k)));
    let mut facts = vec![a.schedule_label()];
    if let Some(t) = s.automations.snap.remote.get(&a.id).filter(|r| st == Standing::Active && r.status == "active").and_then(|r| r.next_due) {
        facts.push(format!("next {}", crate::sources::automations::when(t, s.now)));
    }
    facts.push(format!("in {}", a.place()));
    if let Some(m) = a.model_label() {
        facts.push(m);
    }
    let mut body = col()
        .key(format!("automation-{}", a.id))
        .w_full()
        .gap(8.0)
        .padding(12.0)
        .radius(k.radius.md)
        .border(1.0, c.border_base)
        .child(head)
        .child(text(facts.join(" · ")).font(k.ty.small).color(c.text_muted).wrap())
        .child(text(a.prompt.clone()).font(rune::TextStyle { line_height: k.ty.small.size * 1.5, ..k.ty.small }).color(c.text_base).wrap().selectable(true).selection_color(k.selection()));
    let allow: Vec<String> = a.allow.iter().map(Rule::label).collect();
    let allow = if allow.is_empty() { "Nothing: every permission asks you.".to_owned() } else { allow.join(" · ") };
    body = body.child(text(format!("Allowed without asking: {allow}")).font(rune::TextStyle { size: 11.0, line_height: 16.0, ..k.ty.mono }).color(c.text_muted).wrap());
    if st == Standing::Pending {
        body = body.child(crate::setup::note(
            if a.approved.is_empty() { "Master drafted this. Check the prompt and what it may do without asking, then approve it." } else { "Its prompt or allow-list changed since you approved it: it's paused until you approve it again." },
            k,
        ));
    }
    if a.failures > 0 && st != Standing::Pending {
        body = body.child(crate::setup::error(format!("{} failed run{} in a row.", a.failures, if a.failures == 1 { "" } else { "s" }), k));
    }
    body = body.child(actions(s, a, st, busy, k));
    let runs: Vec<_> = s.automations.snap.runs.iter().filter(|r| r.automation == a.id).take(CARD_RUNS).collect();
    if !runs.is_empty() {
        let mut list = col().w_full().gap(2.0);
        for r in runs {
            let (word, color) = match r.outcome {
                Outcome::Running => ("Running", c.text_muted),
                Outcome::Finished => ("Finished", crate::view::green(k)),
                Outcome::Failed => ("Failed", crate::view::red(k)),
            };
            let line = row()
                .w_full()
                .center_y()
                .gap(8.0)
                .px(6.0)
                .py(3.0)
                .radius(k.radius.sm)
                .child(text(crate::sources::automations::when(r.started_at, s.now)).font(k.ty.small).color(c.text_muted))
                .child(text(word).font(k.ty.small).color(color))
                .child(rune::el().grow(1.0));
            let line = if r.cleaned {
                line.child(text("Cleaned up").font(k.ty.small).color(c.text_faint))
            } else {
                let id = r.session.clone();
                let open = line
                    .key(format!("automation-run-{}", r.session))
                    .role("button")
                    .label(format!("Open the run of {}", crate::sources::automations::when(r.started_at, s.now)))
                    .child(text("Open").font(k.ty.small).color(c.text_faint))
                    .child(rune::icon(&rune_kit::glyphs::CARET_RIGHT, 12.0).color(c.text_faint))
                    .on_press(move |s: &mut State| s.open_run(&id));
                k.interactive(open)
            };
            list = list.child(line);
        }
        body = body.child(list);
    }
    body
}

fn actions(s: &State, a: &Automation, st: Standing, busy: bool, k: &Kit) -> El {
    let id = a.id;
    let mut r = row().gap(8.0).center_y();
    if st == Standing::Pending {
        r = r.child(button("Approve").variant(rune_kit::ButtonVariant::Submit).disabled(busy).on_press(move |s: &mut State| s.automation_job(id, Job::Approve(id))).build(k).key(format!("automation-approve-{id}")));
    } else {
        let (label, job) = if st == Standing::Active { ("Pause", Job::Pause(id)) } else { ("Resume", Job::Resume(id)) };
        r = r
            .child(button(label).disabled(busy).on_press(move |s: &mut State| s.automation_job(id, job.clone())).build(k).key(format!("automation-pause-{id}")))
            .child(button("Run now").disabled(busy).on_press(move |s: &mut State| s.automation_job(id, Job::RunNow(id))).build(k).key(format!("automation-run-now-{id}")));
    }
    r = r.child(rune::el().grow(1.0));
    if s.automations.confirm_delete == Some(id) {
        r = r
            .child(text("Deletes its runs and worktree too.").font(k.ty.small).color(k.c.text_muted))
            .child(button("Cancel").on_press(|s: &mut State| s.automations.confirm_delete = None).build(k).key(format!("automation-delete-cancel-{id}")))
            .child(button("Delete").variant(rune_kit::ButtonVariant::Danger).disabled(busy).on_press(move |s: &mut State| s.automation_job(id, Job::Delete(id))).build(k).key(format!("automation-delete-confirm-{id}")));
    } else {
        r = r.child(button("Delete…").disabled(busy).on_press(move |s: &mut State| s.automations.confirm_delete = Some(id)).build(k).key(format!("automation-delete-{id}")));
    }
    r
}
