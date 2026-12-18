//! Settings › Jira › Move tickets as work progresses (`sources/jira_moves.rs`): the switch, the
//! status each rule moves to, and a new sign-in when the stored one can't write. Also the UI's
//! side of a move: its toast, the board's copy and a sync.

use rune::{El, Tx};
use rune_kit::{Field, Kit, Select};

use crate::State;
use crate::model::{Column, column_for_status};
use crate::sync::{Command, Source};
use crate::view::button;

use super::{left, note, section, setting_switch};

/// The statuses a rule can pick: those on the board, Enroly's, and the one picked, by column
/// then name.
fn statuses(s: &State, picked: &str) -> Vec<String> {
    let mut out: Vec<String> = s.tickets.iter().map(|t| t.status.clone()).collect();
    out.extend(["In Progress", "Code Review", "Testing", "Awaiting Testing", "Awaiting Release"].map(String::from));
    out.push(picked.to_owned());
    out.retain(|x| !x.trim().is_empty());
    let col = |x: &str| Column::ALL.iter().position(|c| *c == column_for_status(x, "", &s.settings.columns)).unwrap_or(0);
    out.sort_by_key(|a| (col(a), a.to_lowercase()));
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

fn status_select(s: &State, k: &Kit, layer: &mut Vec<El>, key: &'static str, label: &str, picked: &str, set: fn(&mut crate::settings::JiraMoves, String)) -> El {
    let list = statuses(s, picked);
    Select::new(key, &list)
        .current(Some(picked))
        .label(label.to_owned())
        .open(s.form.open.as_deref() == Some(key))
        .on_toggle(move |s: &mut State| s.form.open = if s.form.open.as_deref() == Some(key) { None } else { Some(key.to_owned()) })
        .on_close(|s: &mut State| s.form.open = None)
        .on_choose(move |s: &mut State, status: &str, _: &mut Tx| {
            s.form.open = None;
            let status = status.to_owned();
            s.update_settings(|st| set(&mut st.jira_moves, status));
        })
        .build(k, layer)
}

pub(super) fn moves_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let moves = &s.settings.jira_moves;
    let on = setting_switch(moves.on, "Move my tickets as work progresses", "jira-moves", k, |s: &mut State| s.update_settings(|st| st.jira_moves.on = !st.jira_moves.on));
    let mut sec = section("setup-jira-moves", "Move tickets", None, k).child(on);
    if !moves.on {
        return sec.child(note("Moves tickets assigned to you forward, never back: when a session starts on one, and when a pull request of yours naming it is ready for review. Drafts wait until they're ready; pull requests already open when you turn this on don't count.", k));
    }
    let started = status_select(s, k, layer, "jira-moves-started", "When a session starts", &moves.started, |m, v| m.started = v);
    let ready = status_select(s, k, layer, "jira-moves-ready", "When a pull request is ready", &moves.ready, |m, v| m.ready = v);
    sec = sec
        .child(Field::new().label("When a session starts").control(started).build(k))
        .child(Field::new().label("When a pull request is ready for review").control(ready).suffix("Not drafts: they move once marked ready.").build(k))
        .child(note("Only tickets assigned to you, and only forward by the board's columns: a ticket already there or further along stays.", k));
    if s.form.jira_may_write == Some(false) {
        let sign_in = button("Sign in again").on_press(|s: &mut State| s.send(Command::SignIn(Source::Jira))).build(k).key("jira-moves-sign-in");
        sec = sec.child(note("Your Jira sign-in only lets Junction read. Sign in again to let it move tickets.", k)).child(left(sign_in));
    }
    sec
}

impl State {
    /// A move's outcome: a toast, the board's copy where it landed, and a sync for the rest.
    pub fn ticket_moved(&mut self, key: String, status: String, result: Result<String, String>) {
        match result {
            Ok(landed) => {
                if let Some(t) = self.tickets.iter_mut().find(|t| t.key == key) {
                    t.status = landed.clone();
                }
                self.toast_succeed(format!("Moved {key}"), format!("to {landed}"));
                self.send(Command::Sync);
            }
            Err(e) => {
                let e = if self.form.jira_may_write == Some(false) { format!("{e}\n\nSign in to Jira again in Settings › Jira to let Junction move tickets.") } else { e };
                self.toast_fail(format!("Couldn't move {key} to {status}"), e);
            }
        }
    }
}
