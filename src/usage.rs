//! The context popover, from the chat composer's context indicator
//! (`chat_features::context_indicator`): the session's context used with Compact
//! (`State::compact_session`), then the Claude and ChatGPT plan limits behind Claude Code and
//! Codex, drawn as T3 Code draws them (`apps/web/src/components/usage/UsageLimits.tsx`):
//! a row per window with the share left, a bar of what's left, and when it resets. Which providers are read is a setting
//! (`Settings::usage`, Connections › Usage limits); `sources::usage` reads them.

use std::collections::BTreeMap;

use rune::{Color, El, col, el, row, text};
use rune_kit::{Kit, Placement, Popover, Spinner, Switch};

use crate::sources::usage::{Limits, Provider, Window, duration};
use crate::sync::Command;
use crate::view::{button, red};
use crate::State;

/// A read is asked for again when the popover opens and the last is older than this (ms).
const STALE_MS: i64 = 60_000;
const BAR_W: f32 = 150.0;

/// One provider's last read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub result: Option<Result<Limits, String>>,
    pub reading: bool,
}

#[derive(Default)]
pub struct Usage {
    pub reads: BTreeMap<Provider, Read>,
    pub open: bool,
}

impl State {
    /// Asks the worker to read `providers` now.
    pub fn read_usage(&mut self, providers: Vec<Provider>) {
        if providers.is_empty() {
            return;
        }
        for p in &providers {
            self.usage.reads.entry(*p).or_default().reading = true;
        }
        self.send(Command::ReadUsage(providers));
    }

    pub fn got_usage(&mut self, p: Provider, result: Result<Limits, String>) {
        self.usage.reads.insert(p, Read { result: Some(result), reading: false });
    }

    /// Opens or closes the popover; opening reads the providers whose limits are stale.
    pub fn toggle_usage(&mut self) {
        self.usage.open = !self.usage.open;
        if !self.usage.open {
            return;
        }
        let now = chrono::Utc::now().timestamp_millis();
        let stale: Vec<Provider> = self
            .settings
            .usage
            .iter()
            .copied()
            .filter(|p| {
                let r = self.usage.reads.get(p);
                !r.is_some_and(|r| r.reading) && !r.and_then(|r| r.result.as_ref()).is_some_and(|l| l.as_ref().is_ok_and(|l| now - l.checked_at < STALE_MS))
            })
            .collect();
        self.read_usage(stale);
    }

    /// Settings › Connections › Usage limits: reads `p` or stops.
    pub fn toggle_usage_provider(&mut self, p: Provider) {
        self.update_settings(|st| match st.usage.iter().position(|x| *x == p) {
            Some(i) => {
                st.usage.remove(i);
            }
            None => {
                st.usage.push(p);
                st.usage.sort();
            }
        });
        if !self.settings.usage.contains(&p) {
            self.usage.reads.remove(&p);
        }
    }
}

/// The bar colour: T3's (Claude's orange; Codex in the strongest text colour).
fn color(p: Provider, k: &Kit) -> Color {
    match p {
        Provider::Claude => rune::color::hex("#d97757").unwrap_or(k.c.text_accent),
        Provider::Codex => k.c.text_strong,
    }
}

/// The popover's anchor: the chat composer's context indicator (`chat_features`) keys itself so.
pub const ANCHOR: &str = "usage-trigger";

/// Whether the context indicator opens the popover: some provider is on.
pub fn available(s: &State) -> bool {
    !s.settings.usage.is_empty()
}

/// The popover, above the chat composer's context indicator, while it's open: the session's
/// context with Compact, then the plan limits while a provider's are read.
pub fn popover(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if !s.usage.open {
        return;
    }
    let Some(context) = context(s, k) else { return };
    let mut body = col().w(440.0).gap(16.0).child(context);
    if available(s) {
        body = body.child(limits(s, k));
    }
    // Wider than a popover's default 320 points: a window's row is T3's three columns.
    let wide = crate::theme::popover_kit(k, 200.0, 480.0);
    // Its trigger is the indicator, drawn in the composer's toolbar under `ANCHOR`.
    Popover::new("usage")
        .title("Context")
        .label("Context")
        .placement(Placement::TopEnd)
        .padding(12.0)
        .child(body)
        .open(true)
        .on_close(|s: &mut State| s.usage.open = false)
        .build(&wide, layer);
}

/// The session's context used, and Compact (`State::compact_session`), off with why while it
/// can't. None without a session in the chat.
fn context(s: &State, k: &Kit) -> Option<El> {
    let c = &k.c;
    let u = crate::chat_features::context_usage(s)?;
    let blocked = crate::chat_features::compact_blocked(s);
    let compact = button("Compact")
        .disabled(blocked.is_some())
        .on_press(|s: &mut State| {
            s.usage.open = false;
            s.compact_session();
        })
        .build(k)
        .key("context-compact")
        .help("Summarise the session to reduce its context");
    let mut words = col().grow(1.0).min_w(0.0).gap(2.0).child(text(crate::chat_features::context_summary(&u)).font(k.ty.small).color(c.text_base).wrap());
    if let Some(why) = blocked {
        words = words.child(text(why).font(k.ty.small).color(c.text_faint));
    }
    Some(row().key("context").w_full().gap(12.0).center_y().child(words).child(compact))
}

/// The plan limits: a section per provider, then when they were read and Refresh.
fn limits(s: &State, k: &Kit) -> El {
    let now = s.now * 1000;
    let mut body = col().w_full().gap(16.0).child(text("Usage limits").font(k.ty.ui_medium).color(k.c.text_base));
    for p in &s.settings.usage {
        body = body.child(provider(*p, s.usage.reads.get(p), now, k));
    }
    let reading = s.usage.reads.values().any(|r| r.reading);
    let checked = s.usage.reads.values().filter_map(|r| r.result.as_ref()?.as_ref().ok().map(|l| l.checked_at)).min();
    let mut foot = row().w_full().center_y().gap(8.0);
    foot = match (reading, checked) {
        (true, _) => foot.child(Spinner::new().size(12.0).build(k)).child(text("Reading").font(k.ty.small).color(k.c.text_faint)),
        (false, Some(at)) => foot.child(text(format!("Updated {}", ago(now - at))).font(k.ty.small).color(k.c.text_faint)),
        (false, None) => foot,
    };
    let refresh = button("Refresh")
        .disabled(reading)
        .on_press(|s: &mut State| {
            let all = s.settings.usage.clone();
            s.read_usage(all);
        })
        .build(k)
        .key("usage-refresh");
    body.child(foot.child(el().grow(1.0)).child(refresh))
}

/// "just now", "4m ago", "2h 10m ago".
fn ago(ms: i64) -> String {
    if ms < 60_000 { "just now".into() } else { format!("{} ago", duration(ms)) }
}

/// A provider's name and plan, then its windows, or why there are none.
fn provider(p: Provider, read: Option<&Read>, now: i64, k: &Kit) -> El {
    let c = &k.c;
    let plan = read.and_then(|r| r.result.as_ref()?.as_ref().ok()?.plan.clone());
    let mut head = row().gap(8.0).center_y().child(el().size(8.0, 8.0).radius(4.0).fill(color(p, k))).child(text(p.label()).font(k.ty.ui_medium).color(c.text_base));
    if let Some(plan) = plan {
        head = head.child(text(plan).font(k.ty.small).color(c.text_faint));
    }
    let mut sec = col().key(format!("usage-{}", p.key())).w_full().gap(6.0).child(head);
    match read.and_then(|r| r.result.as_ref()) {
        None => sec.child(row().gap(8.0).center_y().child(Spinner::new().size(12.0).build(k)).child(text("Reading its limits").font(k.ty.small).color(c.text_muted))),
        Some(Err(e)) => sec.child(text(format!("Couldn't read its limits: {e}")).font(k.ty.small).color(red(k)).wrap()),
        Some(Ok(l)) => {
            for w in &l.windows {
                sec = sec.child(window_row(p, w, now, k));
            }
            if let Some(note) = &l.note {
                sec = sec.child(text(note.clone()).font(k.ty.small).color(c.text_muted).wrap());
            }
            if l.reset_credits > 0 {
                let n = l.reset_credits;
                let label = if n == 1 { "1 free reset of every window, to use in Codex".to_owned() } else { format!("{n} free resets of every window, to use in Codex") };
                sec = sec.child(text(label).font(k.ty.small).color(c.text_faint));
            }
            sec
        }
    }
}

/// Label and share left, the bar, then when it resets.
fn window_row(p: Provider, w: &Window, now: i64, k: &Kit) -> El {
    let c = &k.c;
    let remaining = w.remaining();
    let resets_in = w.resets_in(now);
    let label = row()
        .w(140.0)
        .gap(6.0)
        .center_y()
        .child(text(w.label.clone()).font(k.ty.small).color(c.text_muted).truncate().shrink().min_w(0.0))
        .child(el().grow(1.0))
        .child(text(format!("{remaining}% left")).font(k.ty.small_medium).color(c.text_base));
    let mut summary = format!("{}: {remaining}% left", w.label);
    if let Some(r) = &resets_in {
        summary.push_str(&format!(", {r}"));
    }
    let track = |w: f32, fill: Color| el().w(w).h(6.0).pin(Some(0.0), Some(4.0), None, None).radius(3.0).fill(fill);
    let mut bar = el().w(BAR_W).h(14.0).role("img").label(summary).child(track(BAR_W, c.layer_03));
    if remaining > 0 {
        bar = bar.child(track(BAR_W * remaining as f32 / 100.0, color(p, k)));
    }
    let end = row().grow(1.0).child(el().grow(1.0)).child(text(resets_in.unwrap_or_default()).font(k.ty.small).color(c.text_faint));
    row().key(format!("usage-{}-{}", p.key(), w.id)).w_full().gap(12.0).center_y().child(label).child(bar).child(end)
}

/// Settings › Connections › Usage limits: which providers' limits the toolbar reads.
pub fn settings_section(s: &State, k: &Kit) -> El {
    let mut sec = crate::setup::section("setup-usage", "Usage limits", None, k);
    for p in Provider::ALL {
        let on = crate::setup::switch_row(
            Switch::new(s.settings.usage.contains(&p))
                .label(p.label())
                .on_toggle(move |s: &mut State| s.toggle_usage_provider(p))
                .build(k),
        )
        .key(format!("usage-{}-enabled", p.key()));
        sec = sec.child(on);
        if let Some(Read { result: Some(Err(e)), .. }) = s.usage.reads.get(&p) {
            sec = sec.child(text(format!("{}: {e}", p.label())).font(k.ty.small).color(red(k)).wrap());
        }
    }
    sec
}

/// The scenes' reads: a Team plan's Claude limits and a Plus plan's Codex ones.
pub fn fixture(now_ms: i64) -> BTreeMap<Provider, Read> {
    let hour = 3_600_000;
    let w = |id: &str, label: &str, used: f64, resets_in: Option<i64>, mins: Option<u32>| Window {
        id: id.into(),
        label: label.into(),
        used_percent: used,
        resets_at: resets_in.map(|r| now_ms + r),
        duration_mins: mins,
    };
    let claude = Limits {
        windows: vec![
            w("five_hour", "Session", 21.0, Some(4 * hour + 20 * 60_000), Some(300)),
            w("seven_day", "Weekly", 58.0, Some(60 * hour), Some(10080)),
            w("seven_day_fable", "Weekly · Fable", 0.0, Some(60 * hour), Some(10080)),
        ],
        plan: Some("Team".into()),
        checked_at: now_ms - 3 * 60_000,
        note: None,
        reset_credits: 0,
    };
    let codex = Limits {
        windows: vec![w("primary", "Session", 4.0, Some(3 * hour + 50 * 60_000), Some(300)), w("secondary", "Weekly", 23.0, Some(110 * hour), Some(10080))],
        plan: Some("Plus".into()),
        checked_at: now_ms - 3 * 60_000,
        note: None,
        reset_credits: 3,
    };
    BTreeMap::from([(Provider::Claude, Read { result: Some(Ok(claude)), reading: false }), (Provider::Codex, Read { result: Some(Ok(codex)), reading: false })])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_reads_only_stale_providers_and_a_provider_turned_off_is_forgotten() {
        let mut s = crate::init();
        s.settings.usage = vec![Provider::Claude, Provider::Codex];
        let now = chrono::Utc::now().timestamp_millis();
        s.usage.reads = fixture(now);
        let mut checked = |p: Provider, ago: i64| {
            if let Some(Ok(l)) = s.usage.reads.get_mut(&p).unwrap().result.as_mut() {
                l.checked_at = now - ago;
            }
        };
        checked(Provider::Claude, 30_000);
        checked(Provider::Codex, 10 * 60_000);
        s.toggle_usage();
        assert!(s.usage.open);
        assert!(!s.usage.reads[&Provider::Claude].reading, "read 30 seconds ago: kept");
        assert!(s.usage.reads[&Provider::Codex].reading, "read 10 minutes ago: read again");

        s.toggle_usage_provider(Provider::Codex);
        assert_eq!(s.settings.usage, [Provider::Claude]);
        assert!(!s.usage.reads.contains_key(&Provider::Codex));
        s.toggle_usage_provider(Provider::Claude);
        assert!(s.usage.open, "the context and Compact stay");
    }
}
