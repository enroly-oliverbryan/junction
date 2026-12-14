//! Settings › Notifications: which OpenCode events post a system notification, and sounds.

use rune::El;
use rune_kit::{Kit, Slider};

use crate::State;

use super::{section, setting_switch};

/// Which OpenCode events post a system notification (`notifications.rs`).
pub(super) fn notify_section(s: &State, k: &Kit) -> El {
    use opencode_feature_notifications::Kind;
    let kinds = [
        (Kind::Permission, "A permission is asked", "notify-permissions"),
        (Kind::Question, "A question is asked", "notify-questions"),
        (Kind::Agent, "A run finishes", "notify-agent"),
        (Kind::Error, "A run fails", "notify-errors"),
    ];
    let mut sec = section("setup-notify", "Notifications", None, k);
    for (kind, label, key) in kinds {
        sec = sec.child(setting_switch(s.settings.notify.get(kind), label, key, k, move |s: &mut State| s.update_settings(|st| st.notify.set(kind, !st.notify.get(kind)))));
    }
    sec
}

/// Which groups of sound effects play, and how loud (`sounds.rs`). Turning one on, or letting go
/// of the volume, plays a sample.
pub(super) fn sounds_section(s: &State, k: &Kit) -> El {
    use crate::sounds::{Group, Sound};
    let groups = [
        (Group::Events, "Events: something needs me, an agent waits or finishes, a meeting's near, an update's ready", Sound::NeedsMe, "sounds-events"),
        (Group::Actions, "Actions: committing, pushing, sending, answering, copying", Sound::Committed, "sounds-actions"),
        (Group::Errors, "Errors: a sync, build, commit or push failing", Sound::Error, "sounds-errors"),
    ];
    let mut sec = section("setup-sounds", "Sounds", None, k);
    for (group, label, sample, key) in groups {
        sec = sec.child(setting_switch(s.settings.sounds.on(group), label, key, k, move |s: &mut State| {
            s.update_settings(|st| {
                let on = match group {
                    Group::Events => &mut st.sounds.events,
                    Group::Actions => &mut st.sounds.actions,
                    Group::Errors => &mut st.sounds.errors,
                };
                *on = !*on;
            });
            s.sound(sample);
        }));
    }
    let volume = s.settings.sounds.volume;
    sec.child(
        Slider::new("sounds-volume", volume)
            .label("Volume")
            .value_text(format!("{:.0}%", volume * 100.0))
            .step(0.05)
            // Saved, and a sample played, once let go.
            .on_change(|s: &mut State, v, done| {
                s.settings.sounds.volume = v;
                if done {
                    s.save_settings();
                    // Whichever groups are on: this is the volume's sample.
                    if crate::live() {
                        crate::sounds::play(Sound::NeedsMe, v);
                    }
                }
            })
            .build(k),
    )
}
