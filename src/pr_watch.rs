//! PR watching, the UI's half: the eye on each of my open pull requests in the ticket's detail
//! (watched, not watched, paused, no session to wake; a press toggles it, or resumes a paused
//! one), a prompt from me resetting the wakes in a row of the pull requests its session was woken
//! for, and Settings › PR watching. The worker's half, reading GitHub and waking sessions, is
//! `sources/pr_watch.rs`.

use rune::{El, Tx, text};
use rune_kit::{Field, IconButton, IconButtonVariant, Kit, SegmentedControl, glyphs};

use crate::model::PullRequest;
use crate::settings::PAUSE_STEPS;
use crate::sources::pr_watch::{Row, watchable};
use crate::State;

/// How a pull request's watch stands, for its eye.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Watching,
    Off,
    /// `PrWatch::pause_after` wakes in a row.
    Paused,
    /// The last thing to wake for found no session.
    NoSession,
}

impl State {
    fn watch_row(&self, pr: &str) -> Option<&Row> {
        self.watches.iter().find(|r| r.pr == pr)
    }

    /// How `pr`'s watch stands; None for one that can't be watched (not mine, merged) or with
    /// OpenCode off.
    pub fn watch_standing(&self, pr: &PullRequest) -> Option<Standing> {
        if !self.settings.opencode || !watchable(pr) {
            return None;
        }
        let on = &self.settings.pr_watch;
        Some(match self.watch_row(&pr.id) {
            Some(r) if !r.watched(on) => Standing::Off,
            Some(r) if r.paused(on) => Standing::Paused,
            Some(r) if r.unrouted => Standing::NoSession,
            Some(_) => Standing::Watching,
            None if on.default_on => Standing::Watching,
            None => Standing::Off,
        })
    }

    /// The eye's press: watching stops, or starts (a paused one resumes), its wakes in a row
    /// counted afresh either way.
    pub fn toggle_watch(&mut self, pr: &str) {
        let on = self.settings.pr_watch;
        let row = self.watch_row(pr).cloned().unwrap_or_else(|| Row { pr: pr.to_owned(), ..Row::default() });
        let watch = !row.watched(&on) || row.paused(&on);
        self.persist(|db| db.set_pr_watch(pr, Some(watch)));
        let next = Row { watch: Some(watch), wakes: 0, unrouted: false, ..row };
        match self.watches.iter_mut().find(|r| r.pr == pr) {
            Some(r) => *r = next,
            None => self.watches.push(next),
        }
    }

    /// A prompt from me in `session`: the pull requests it was woken for count their wakes
    /// afresh.
    pub fn reset_pr_wakes(&mut self, session: &str) {
        let mine = |r: &Row| r.session.as_deref() == Some(session) && r.wakes > 0;
        if !self.watches.iter().any(mine) {
            return;
        }
        self.persist(|db| db.reset_pr_wakes(session).map(|_| ()));
        for r in self.watches.iter_mut().filter(|r| mine(r)) {
            r.wakes = 0;
        }
    }
}

/// What the watch does, for the eye's tooltip: "review feedback, failing CI and conflicts".
fn kinds(s: &State) -> String {
    let on = &s.settings.pr_watch;
    let list: Vec<&str> = [(on.feedback, "review feedback"), (on.ci, "failing CI"), (on.conflicts, "conflicts")].into_iter().filter(|(b, _)| *b).map(|(_, l)| l).collect();
    let mut out = match list.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    out.push_str(if out.is_empty() { "a merge or close" } else { ", and a merge or close" });
    out
}

/// The eye on a pull request's row in the ticket's detail, and its words when it has some
/// ("Watching paused", "No session to wake"). None when it can't be watched.
pub fn eye(s: &State, pr: &PullRequest, k: &Kit) -> Option<(El, Option<El>)> {
    let standing = s.watch_standing(pr)?;
    let amber = crate::view::amber(k);
    let (icon, color, help, words) = match standing {
        Standing::Watching => (&glyphs::EYE, k.c.icon_muted, format!("Watching: Junction wakes the session on {}. Press to stop.", kinds(s)), None),
        Standing::Off => (&glyphs::EYE_OFF, k.c.text_faint, "Not watching. Press to wake the session on what changes on GitHub.".to_owned(), None),
        Standing::Paused => {
            let n = s.settings.pr_watch.pause_after;
            (&glyphs::EYE, amber, format!("Watching paused after {n} wakes in a row with no prompt from you. Press to resume."), Some(("Watching paused", amber)))
        }
        Standing::NoSession => (&glyphs::EYE, k.c.text_faint, "Watching, but no session works on this pull request: start one to have it woken. Press to stop.".to_owned(), Some(("No session to wake", k.c.text_faint))),
    };
    let id = pr.id.clone();
    let label = match standing {
        Standing::Off => format!("Watch #{}", pr.number),
        Standing::Paused => format!("Resume watching #{}", pr.number),
        _ => format!("Stop watching #{}", pr.number),
    };
    let button = IconButton::from_el(rune::icon(icon, 14.0).color(color))
        .variant(IconButtonVariant::Ghost)
        .label(label)
        .help(help)
        .on_press(move |s: &mut State| s.toggle_watch(&id))
        .build(k)
        .key(format!("watch-{}", pr.id));
    let words = words.map(|(w, c)| text(w).font(k.ty.small).color(c));
    Some((button, words))
}

/// Settings › PR watching.
pub fn settings_section(s: &State, k: &Kit) -> El {
    use crate::setup::{note, section, setting_switch};
    let on = s.settings.pr_watch;
    let default = setting_switch(on.default_on, "Watch my pull requests by default", "pr-watch-default", k, |s: &mut State| s.update_settings(|st| st.pr_watch.default_on = !st.pr_watch.default_on));
    let default_note = note("Each pull request's eye, in its ticket's details, turns watching on or off for it alone.", k);
    let feedback = setting_switch(on.feedback, "Review feedback", "pr-watch-feedback", k, |s: &mut State| s.update_settings(|st| st.pr_watch.feedback = !st.pr_watch.feedback));
    let ci = setting_switch(on.ci, "Failing CI", "pr-watch-ci", k, |s: &mut State| s.update_settings(|st| st.pr_watch.ci = !st.pr_watch.ci));
    let conflicts = setting_switch(on.conflicts, "Conflicts", "pr-watch-conflicts", k, |s: &mut State| s.update_settings(|st| st.pr_watch.conflicts = !st.pr_watch.conflicts));
    let wakes_note = note(
        "A watched pull request wakes the session working on it (on its branch, else its ticket's newest) for each of these. Failing CI sends the failing jobs' logs; conflicts ask it to rebase. A merge or close always wakes it, once, and ends the watch.",
        k,
    );
    let labels: Vec<String> = PAUSE_STEPS.iter().map(|n| if *n == 0 { "Never".to_owned() } else { n.to_string() }).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let picked = PAUSE_STEPS.iter().position(|n| *n == on.pause_after);
    let pause = SegmentedControl::new(&labels, picked)
        .label("Pause after")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.update_settings(|st| st.pr_watch.pause_after = PAUSE_STEPS[i]))
        .build(k)
        .key("pr-watch-pause");
    let pause = Field::new().label("Pause after wakes in a row").control(pause).suffix("With no prompt from you between. Your next prompt in the session, or its eye, resumes it.").build(k);
    let mut sec = section("setup-pr-watch", "PR watching", None, k).child(default).child(default_note).child(feedback).child(ci).child(conflicts).child(wakes_note).child(pause);
    if !s.settings.opencode {
        sec = sec.child(note("OpenCode is off: nothing is watched.", k));
    }
    sec
}
