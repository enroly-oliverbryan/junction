//! Settings › Checkouts: the checkouts agents work in, and the folders of sessions without one.

use rune::{El, Icon, col, icon, row, text};
use rune_kit::{IconButton, IconButtonVariant, Kit, SortableItem, SortableList, TextInput, glyphs};

use crate::State;
use crate::model::SessionState;
use crate::settings::Checkout;
use crate::sources::session_folders;
use crate::sync::Command;
use crate::view::button;

use super::{checkout_names, checkout_runs, error, left, note, section};

/// Six dots: a checkout's handle, dragged to reorder the list.
static GRIP: Icon = Icon {
    name: "junction-grip",
    view: 16.0,
    body: r#"<circle cx="6" cy="4" r="1.1" fill="currentColor"/><circle cx="10" cy="4" r="1.1" fill="currentColor"/><circle cx="6" cy="8" r="1.1" fill="currentColor"/><circle cx="10" cy="8" r="1.1" fill="currentColor"/><circle cx="6" cy="12" r="1.1" fill="currentColor"/><circle cx="10" cy="12" r="1.1" fill="currentColor"/>"#,
};

impl State {
    /// Adds a picked folder as a checkout, named after it. A folder already there isn't added twice.
    pub(crate) fn add_checkout(&mut self, path: std::path::PathBuf) {
        self.form.checkout_error = None;
        if !path.is_dir() {
            self.form.checkout_error = Some(format!("{} isn't a folder", path.display()));
            return;
        }
        let path = path.to_string_lossy().into_owned();
        if self.settings.checkouts.iter().any(|c| c.path == path) {
            self.form.checkout_error = Some(format!("{path} is already a checkout"));
            return;
        }
        self.update_settings(|s| s.checkouts.push(Checkout::at(&path)));
        self.reset_checkout_fields();
    }

    fn remove_checkout(&mut self, i: usize) {
        if i < self.settings.checkouts.len() {
            self.update_settings(|s| {
                s.checkouts.remove(i);
            });
        }
        self.reset_checkout_fields();
    }

    /// Moves checkout `from` to `to` (its place once it's out of the list). The order is the one
    /// the Start agent dialog offers them in.
    fn move_checkout(&mut self, from: usize, to: usize) {
        let len = self.settings.checkouts.len();
        if from < len && to < len {
            self.update_settings(|s| {
                let c = s.checkouts.remove(from);
                s.checkouts.insert(to, c);
            });
        }
        self.reset_checkout_fields();
    }

    /// The checkouts' name and Run fields, as saved.
    fn reset_checkout_fields(&mut self) {
        self.form.checkout_names = checkout_names(&self.settings);
        self.form.checkout_runs = checkout_runs(&self.settings);
        self.form.run_editing = None;
    }

    /// Checkout `i`'s Run pill becomes its field, focused with the command selected.
    fn edit_run_command(&mut self, i: usize) {
        self.reset_checkout_fields();
        let Some(edit) = self.form.checkout_runs.get_mut(i) else { return };
        edit.anchor = 0;
        edit.focus = edit.text.len();
        edit.focused = true;
        self.form.run_editing = Some(i);
    }

    /// Takes checkout `i`'s name field. A blank name goes back to the saved one. Its Run
    /// command and auto-accept choice follow it to the new name.
    fn rename_checkout(&mut self, i: usize) {
        let Some(edit) = self.form.checkout_names.get(i) else { return };
        let name = edit.text.trim().to_owned();
        if !name.is_empty() && i < self.settings.checkouts.len() && self.settings.checkouts[i].name != name {
            self.update_settings(|s| {
                let old = std::mem::replace(&mut s.checkouts[i].name, name.clone());
                if let Some(run) = s.run_commands.remove(&old) {
                    s.run_commands.insert(name.clone(), run);
                }
                if let Some(on) = s.auto_accept_checkouts.remove(&old) {
                    s.auto_accept_checkouts.insert(name, on);
                }
            });
        }
        self.reset_checkout_fields();
    }

    /// Takes checkout `i`'s Run field: what the terminal pane's Run starts in its sessions. A
    /// blank one has no Run.
    fn set_run_command(&mut self, i: usize) {
        let (Some(edit), Some(c)) = (self.form.checkout_runs.get(i), self.settings.checkouts.get(i)) else { return };
        let (run, name) = (edit.text.trim().to_owned(), c.name.clone());
        if self.settings.run_commands.get(&name).map_or("", String::as_str) != run {
            self.update_settings(|s| {
                if run.is_empty() {
                    s.run_commands.remove(&name);
                } else {
                    s.run_commands.insert(name, run);
                }
            });
        }
        self.reset_checkout_fields();
    }

    /// Purge in Settings › Checkouts: every folder of a session without a checkout but those of
    /// sessions running or waiting on me, and the records of the sessions in the ones removed.
    fn purge_session_folders(&mut self) {
        self.form.confirm_purge = false;
        if self.form.purging {
            return;
        }
        let keep: Vec<String> = self
            .agents
            .sessions
            .iter()
            .filter(|a| a.no_checkout() && self.agents.live.get(&a.id).is_some_and(|l| matches!(l.state, SessionState::Running | SessionState::WaitingApproval | SessionState::WaitingInput)))
            .map(|a| a.directory.clone())
            .collect();
        self.form.purging = true;
        self.send(Command::PurgeSessionFolders { keep });
    }

    /// The worker purged them.
    pub(crate) fn purged_session_folders(&mut self, p: session_folders::Purged) {
        self.form.purging = false;
        let mut said = match p.removed.len() {
            0 => "Nothing to purge".to_owned(),
            1 => format!("Purged 1 folder ({})", session_folders::bytes_label(p.bytes)),
            n => format!("Purged {n} folders ({})", session_folders::bytes_label(p.bytes)),
        };
        match p.sessions {
            0 => {}
            1 => said.push_str(" and 1 session"),
            n => said.push_str(&format!(" and {n} sessions")),
        }
        let kept = match p.kept {
            0 => String::new(),
            n => format!("Kept {n} in use"),
        };
        if p.errors.is_empty() {
            self.toast_succeed(said, kept);
        } else {
            self.toast_fail(said, p.errors.join("\n"));
        }
    }
}

/// Settings › Checkouts.
pub(super) fn checkouts_section(s: &State, k: &Kit) -> El {
    let count = match s.settings.checkouts.len() {
        0 => "None yet".to_owned(),
        1 => "1 checkout".to_owned(),
        n => format!("{n} checkouts"),
    };
    section("setup-checkouts", "Checkouts", Some((count, k.c.text_muted)), k).child(checkouts(s, k, false))
}

/// Settings › Checkouts' sessions without a checkout: where their folders are, what they hold,
/// and Purge, which asks first in a popover on the button.
pub(super) fn session_folders_section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let usage = s.form.session_folders;
    let state = usage.map(|u| match u.folders {
        0 => "None".to_owned(),
        1 => format!("1 folder, {}", session_folders::bytes_label(u.bytes)),
        n => format!("{n} folders, {}", session_folders::bytes_label(u.bytes)),
    });
    let mut sec = section("setup-session-folders", "Sessions without a checkout", state.map(|l| (l, k.c.text_muted)), k).child(note(
        format!("A session started with No checkout works in a new empty folder of its own, in {}.", session_folders::root_label()),
        k,
    ));
    let empty = usage.is_some_and(|u| u.folders == 0);
    let close = |s: &mut State| s.form.confirm_purge = false;
    let trigger = button(if s.form.purging { "Purging…" } else { "Purge standalone session data" })
        .disabled(s.form.purging || empty)
        .on_press(|s: &mut State| s.form.confirm_purge = !s.form.confirm_purge)
        .build(k)
        .key("purge-session-folders");
    let pop = rune_kit::Popover::new("purge-session-folders-pop")
        .trigger(trigger)
        .title("Purge standalone session data?")
        .placement(rune_kit::Placement::BottomStart)
        .open(s.form.confirm_purge)
        .on_close(close);
    let purge = if s.form.confirm_purge {
        let about = "Deletes every folder of a session without a checkout, with the files in it, and the sessions that worked there, from Junction and OpenCode, with their messages. Sessions running or waiting on you keep theirs.";
        let actions = row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(button("Cancel").on_press(close).build(k).key("purge-cancel"))
            .child(button("Purge").variant(rune_kit::ButtonVariant::Danger).on_press(|s: &mut State| s.purge_session_folders()).build(k).key("purge-confirm"));
        let body = col().w_full().gap(16.0).child(text(about).font(k.ty.small).color(k.c.text_base).wrap()).child(actions);
        crate::view::popover(pop.padding(12.0).child(body), &crate::theme::popover_kit(k, 200.0, 360.0), layer)
    } else {
        crate::view::popover(pop, k, layer)
    };
    sec = sec.child(left(purge));
    sec
}

/// Checkout `i`'s Run command as a pill: ▶ and the command in mono, or "Add Run command" when
/// it has none. A press opens it as a field in the path's place.
fn run_pill(s: &State, c: &Checkout, i: usize, k: &Kit) -> El {
    let run = s.settings.run_commands.get(&c.name).map(String::as_str).filter(|r| !r.is_empty());
    let label = match run {
        Some(r) => text(r.to_owned()).font(rune::TextStyle { size: 12.0, line_height: 16.0, ..k.ty.mono }).color(k.c.text_base),
        None => text("Add Run command").font(k.ty.small).color(k.c.text_muted),
    };
    row()
        .key(format!("checkout-run-pill-{i}"))
        .h(26.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .max_w(300.0)
        .shrink()
        .min_w(0.0)
        .radius(k.radius.sm)
        .border(1.0, if run.is_some() { k.c.border_muted } else { k.c.border_weak })
        .hover(k.c.hover)
        .role("button")
        .label(match run {
            Some(r) => format!("Run command for {}: {r}", c.name),
            None => format!("Add a Run command for {}", c.name),
        })
        .help(if run.is_some() { "Edit the Run command" } else { "What ▶ Run starts in this checkout's sessions" })
        .child(icon(&crate::terminal::RUN, 12.0).color(if run.is_some() { k.c.icon_base } else { k.c.icon_muted }))
        .child(label.truncate().shrink().min_w(0.0))
        .on_press(move |s: &mut State| s.edit_run_command(i))
}

/// The checkouts an agent can start in: a grip, a name field, the path, the Run pill and Remove for each, then
/// Add. A row drags by its grip (or lifts with Space from the keyboard) to a new place in the
/// list, the order the Start agent dialog offers them in. `heading` titles it, inside another
/// section.
pub(super) fn checkouts(s: &State, k: &Kit, heading: bool) -> El {
    let mut list = col()
        .key("checkouts")
        .w_full()
        .gap(10.0)
        .children(heading.then(|| text("Checkouts").font(k.ty.ui_medium).color(k.c.text_base)))
        .child(note("The local repositories an agent can work in. Starting an agent on a ticket asks which one, in this order: drag a checkout to move it.", k))
        .child(note("A checkout's Run command is what ▶ Run starts in the terminal beside a session's chat, e.g. PORT=$JUNCTION_PORT pnpm dev. Each session gets its own JUNCTION_PORT, so copies in different worktrees don't fight over one.", k));
    let mut rows = Vec::with_capacity(s.settings.checkouts.len());
    for (i, c) in s.settings.checkouts.iter().enumerate() {
        let Some(edit) = s.form.checkout_names.get(i) else { continue };
        let grip = row().key(format!("checkout-grip-{i}")).size(16.0, 28.0).center().cursor(rune::Cursor::Grab).child(icon(&GRIP, 16.0).color(k.c.icon_muted)).a11y_hidden();
        let name = TextInput::new(edit)
            .label(format!("Name of {}", c.path))
            .width(Some(180.0))
            .on_edit(move |s: &mut State| &mut s.form.checkout_names[i])
            .on_submit(move |s: &mut State, _| s.rename_checkout(i))
            .on_blur(move |s: &mut State, _| s.rename_checkout(i))
            .build(k)
            .key(format!("checkout-name-{i}"));
        let remove = IconButton::new(&glyphs::CLOSE)
            .variant(IconButtonVariant::GhostMuted)
            .label(format!("Remove {}", c.name))
            .help("Remove")
            .on_press(move |s: &mut State| s.remove_checkout(i))
            .build(k)
            .key(format!("checkout-remove-{i}"));
        let mut line = row().w_full().center_y().gap(12.0).child(grip).child(name);
        match s.form.checkout_runs.get(i).filter(|_| s.form.run_editing == Some(i)) {
            // Editing: the field takes the path's place until Enter or leaving it saves.
            Some(run_edit) => {
                let field = TextInput::new(run_edit)
                    .label(format!("Run command for {}", c.name))
                    .placeholder("PORT=$JUNCTION_PORT pnpm dev")
                    .on_edit(move |s: &mut State| &mut s.form.checkout_runs[i])
                    .on_submit(move |s: &mut State, _| s.set_run_command(i))
                    .on_blur(move |s: &mut State, _| s.set_run_command(i))
                    .build(k)
                    .key(format!("checkout-run-{i}"))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0);
                line = line.child(field);
            }
            None => {
                let path = text(c.path.clone()).font(k.ty.small).color(k.c.text_muted).truncate().grow(1.0).shrink().w(0.0);
                line = line.child(path).child(run_pill(s, c, i, k));
            }
        }
        let content = line.key(format!("checkout-{i}")).child(remove);
        rows.push(SortableItem::new(c.path.clone(), c.name.clone(), content));
    }
    if !rows.is_empty() {
        let sortable = SortableList::new("checkout-list")
            .label("Checkouts")
            .gap(6.0)
            .items(rows)
            .state(&s.form.checkout_order, |s: &mut State| &mut s.form.checkout_order)
            .on_move(|s: &mut State, mv| s.move_checkout(mv.from_index, mv.to_index))
            .build(k);
        list = list.child(sortable);
    }
    if let Some(err) = &s.form.checkout_error {
        list = list.child(error(err.clone(), k));
    }
    let add = button("Add checkout")
        .on_press(|_: &mut State, tx: &mut rune::Tx| {
            let options = rune::FileDialogOptions { title: "Choose a checkout".into(), ..Default::default() };
            tx.open_folder(options, |s: &mut State, picked, _| match picked {
                Ok(Some(path)) => s.add_checkout(path),
                Ok(None) => {}
                Err(e) => s.form.checkout_error = Some(e.0),
            });
        })
        .build(k)
        .key("checkout-add");
    list.child(left(add))
}
