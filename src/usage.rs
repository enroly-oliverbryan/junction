//! The context popover, from the chat composer's context indicator
//! (`chat_features::context_indicator`): the session's context broken down as OpenCode
//! Desktop's Context tab shows it, with Compact (`context.rs`, `State::compact_session`), then
//! the Claude and ChatGPT plan limits behind Claude Code and Codex in the breakdown's look: a
//! card per provider, a ledger row per window with a bar of what's left, the share left and
//! when it resets. Which providers are read is a setting
//! (`Settings::usage`, Connections › Usage limits); `sources::usage` reads them.

use std::collections::BTreeMap;

use rune::{Color, El, col, el, row, text};
use rune_kit::{Kit, Placement, Popover, Switch};
use session_view::palette::Pal;

use crate::sources::usage::{Limits, Provider, Window, duration};
use crate::sync::Command;
use crate::view::red;
use crate::State;

/// A read is asked for again when the popover opens and the last is older than this (ms).
const STALE_MS: i64 = 60_000;
const BAR_W: f32 = 92.0;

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
    /// The context's breakdown (`context.rs`).
    pub context: crate::context::Context,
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

    /// Settings › Usage limits: reads `p` or stops.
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
fn color(prov: Provider, p: &Pal) -> Color {
    match prov {
        Provider::Claude => rune::color::hex("#d97757").unwrap_or(p.accent),
        Provider::Codex => p.text,
    }
}

/// The popover's anchor: the chat composer's context indicator (`chat_features`) keys itself so.
pub const ANCHOR: &str = "usage-trigger";

/// Whether the context indicator opens the popover: some provider is on.
pub fn available(s: &State) -> bool {
    !s.settings.usage.is_empty()
}

/// The popover, above the chat composer's context indicator, while it's open: the session's
/// context broken down as Desktop's Context tab shows it (`context.rs`) with Compact, then the
/// plan limits in the same look while a provider's are read. It scrolls when taller than
/// `MAX_H`.
pub fn popover(s: &State, k: &Kit, layer: &mut Vec<El>) {
    if !s.usage.open {
        return;
    }
    let pal = crate::chat::palette(k);
    let p = &*pal;
    let Some(context) = crate::context::view(s, p, compact(s, p)) else { return };
    let mut body = col().w(crate::context::W + 24.0).gap(9.0).child(context);
    if available(s) {
        body = body.child(el().h(4.0)).child(limits(s, p));
    }
    let body = col().key("usage-scroll").w(crate::context::W + 24.0).max_h(MAX_H).scroll(rune::ScrollSpec { stick_bottom: false }).child(body.px(12.0).pt(12.0).pb(14.0));
    let wide = crate::theme::popover_kit(k, 200.0, crate::context::W + 24.0);
    // Its trigger is the indicator, drawn in the composer's toolbar under `ANCHOR`.
    let pop = Popover::new("usage")
        .label("Context")
        .placement(Placement::TopEnd)
        .padding(0.0)
        .child(body)
        .open(true)
        .on_close(|s: &mut State| s.usage.open = false);
    crate::view::popover(pop, &wide, layer);
}

/// The popover's tallest before it scrolls.
const MAX_H: f32 = 640.0;

/// Compact (`State::compact_session`), in the quiet look of Desktop's Raw button; off with why
/// while it can't.
fn compact(s: &State, p: &Pal) -> El {
    let blocked = crate::chat_features::compact_blocked(s);
    let b = crate::context::ghost(p, "context-compact", "Compact", false).h(24.0).px(7.0);
    match blocked {
        Some(why) => b.opacity(0.45).help(why),
        None => b
            .help("Summarise the session to reduce its context")
            .on_press(|s: &mut State| {
                s.usage.open = false;
                s.compact_session();
            }),
    }
}

/// The plan limits, as the context's ledger draws its rows: a card per provider under a title
/// with when they were read and Refresh.
fn limits(s: &State, p: &Pal) -> El {
    let now = s.now * 1000;
    let reading = s.usage.reads.values().any(|r| r.reading);
    let checked = s.usage.reads.values().filter_map(|r| r.result.as_ref()?.as_ref().ok().map(|l| l.checked_at)).min();
    let when = match (reading, checked) {
        (true, _) => "Reading…".to_owned(),
        (false, Some(at)) => format!("Updated {}", ago(now - at)),
        (false, None) => String::new(),
    };
    let mut refresh = crate::context::ghost(p, "usage-refresh", "Refresh", false);
    refresh = if reading {
        refresh.opacity(0.45)
    } else {
        refresh.on_press(|s: &mut State| {
            let all = s.settings.usage.clone();
            s.read_usage(all);
        })
    };
    let right = row().gap(6.0).center_y().child(text(when).font(MICRO).color(p.faint)).child(refresh);
    let mut sec = col().key("usage-limits").w_full().gap(4.0).child(crate::context::section_head(p, "Usage limits", Some(right)));
    let mut cards = col().w_full().gap(6.0);
    for prov in &s.settings.usage {
        cards = cards.child(provider(*prov, s.usage.reads.get(prov), now, p));
    }
    sec = sec.child(cards);
    sec
}

const MICRO: rune::TextStyle = rune::TextStyle::new(11.0, 440.0).lh(14.0).tracking(0.02);

/// "just now", "4m ago", "2h 10m ago".
fn ago(ms: i64) -> String {
    if ms < 60_000 { "just now".into() } else { format!("{} ago", duration(ms)) }
}

/// A provider's card: its name and plan, then a row per window, or why there are none.
fn provider(prov: Provider, read: Option<&Read>, now: i64, p: &Pal) -> El {
    use opencode_ui::style::{UI, UI_MED, UI_SMALL};
    let plan = read.and_then(|r| r.result.as_ref()?.as_ref().ok()?.plan.clone());
    let head = row()
        .w_full()
        .h(28.0)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(el().size(7.0, 7.0).radius(3.5).fill(color(prov, p)))
        .child(text(prov.label()).font(UI_MED).color(p.text))
        .children(plan.map(|plan| text(plan).font(MICRO).color(p.faint)));
    let mut card = crate::context::card(p).key(format!("usage-{}", prov.key())).child(head);
    let note = |t: String, c: Color| row().w_full().min_w(0.0).px(12.0).py(6.0).child(text(t).font(UI_SMALL).color(c).wrap());
    match read.and_then(|r| r.result.as_ref()) {
        None => card.child(crate::context::hairline(p)).child(note("Reading its limits…".into(), p.muted)),
        Some(Err(e)) => card.child(crate::context::hairline(p)).child(note(format!("Couldn't read its limits: {e}"), p.danger)),
        Some(Ok(l)) => {
            for w in &l.windows {
                card = card.child(crate::context::hairline(p)).child(window_row(prov, w, now, p));
            }
            if let Some(n) = &l.note {
                card = card.child(crate::context::hairline(p)).child(note(n.clone(), p.muted));
            }
            if l.reset_credits > 0 {
                let n = l.reset_credits;
                let label = if n == 1 { "1 free reset of every window, to use in Codex".to_owned() } else { format!("{n} free resets of every window, to use in Codex") };
                card = card.child(crate::context::hairline(p)).child(note(label, p.faint));
            }
            let _ = UI;
            card
        }
    }
}

/// A window's row, as a ledger row: its name, a bar of what's left, the share left and when it
/// resets.
fn window_row(prov: Provider, w: &Window, now: i64, p: &Pal) -> El {
    use opencode_ui::style::{UI, UI_MED};
    let remaining = w.remaining();
    let resets_in = w.resets_in(now);
    let mut summary = format!("{}: {remaining}% left", w.label);
    if let Some(r) = &resets_in {
        summary.push_str(&format!(", {r}"));
    }
    let resets = resets_in.map(|r| r.trim_start_matches("resets in ").to_owned()).unwrap_or_default();
    let tnum = |t: rune::TextStyle| t.features("\"tnum\"");
    let low = remaining <= 10;
    row()
        .key(format!("usage-{}-{}", prov.key(), w.id))
        .w_full()
        .h(28.0)
        .px(12.0)
        .pl(27.0)
        .gap(8.0)
        .center_y()
        .label(summary.clone())
        .help(summary)
        .child(text(w.label.clone()).font(UI).color(p.text).truncate().shrink().min_w(0.0).grow(1.0))
        .child(crate::context::mini_bar(p, BAR_W, remaining as f32 / 100.0, if low { p.warning } else { color(prov, p) }))
        .child(row().w(62.0).justify_end().child(text(format!("{remaining}% left")).font(tnum(UI_MED)).color(if low { p.warning } else { p.text })))
        .child(row().w(52.0).justify_end().child(text(resets).font(tnum(MICRO)).color(p.faint)))
}

/// Settings › Usage limits: which providers' limits the toolbar reads.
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
