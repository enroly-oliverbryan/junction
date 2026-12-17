//! The context popover's breakdown of the chat's session context: OpenCode Desktop's Context tab
//! (OpenCode Desktop's `plugins/context/tab.js`, `analyze.js`, `palette.js`) drawn in Rust, since
//! Desktop's plugin host doesn't come apart from Desktop. The same reading
//! (`GET /api/experimental/session/{id}/context/usage`, `LiveCommand::ReadContext`) and the same
//! parts: the share of the window used with the auto-compact tick, the proportional map of what
//! fills it, its growth over time (Added, Total, Cache) and the ledger of Session and Setup &
//! rules, a category's largest items under it once picked. Hovering or picking a category lights
//! it in every part. Desktop's Raw dialog and JSON export aren't here; Compact is.

use std::collections::HashSet;

use rune::{Color, El, Icon, LineCap, Shape, TextStyle, Tx, col, el, icon, row, text};
use rune_theme_opencode::icons as ic;
use serde_json::Value;
use session_view::palette::Pal;

use crate::State;
use crate::sources::opencode_live::LiveCommand;

/// The popover's content width.
pub const W: f32 = 420.0;
/// A read is asked for at most this often (s) while the session's transcript changes.
const READ_EVERY: f64 = 1.5;
/// The map's small categories, folded into one tile.
const SMALL: &str = "__small";
const UNATTRIBUTED: &str = "unattributed";
const SESSION_IDS: [&str; 9] = ["compaction", "shell", "agents", "codemode", "files", "media", "chat", "reasoning", "notices"];
const SETUP_IDS: [&str; 6] = ["skills", "cm_catalog", "mcp", "agents_local", "agents_global", "baseline"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TimeMode {
    #[default]
    Added,
    Total,
    Cache,
}

/// The popover's breakdown: the last read of the chat's session and what's picked in it.
#[derive(Default)]
pub struct Context {
    pub session: Option<String>,
    /// The transcript version the last read asked for.
    pub key: u64,
    pub reading: bool,
    asked_at: f64,
    pub read: Option<Result<Snapshot, String>>,
    pub selected: Option<String>,
    pub hover: Option<String>,
    pub mode: TimeMode,
    /// Categories whose every item shows, not only the largest 8.
    pub show_all: HashSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub label: String,
    pub tokens: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bucket {
    pub id: String,
    pub est: u64,
    /// Scaled to the measured prompt (`analyze.js` `finalizeSnapshot`).
    pub disp: u64,
    pub share: f32,
    pub count: u64,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Step {
    pub prompt: u64,
    pub delta: u64,
    pub cache_read: u64,
    pub primary: String,
}

/// How the estimates meet the measured prompt (`computeReconcile`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Reconcile {
    #[default]
    NoRequest,
    Under,
    Tolerance,
    /// Scaled down by this many percent.
    Drift(u32),
    /// Over by this many percent: shares aren't shown.
    Mismatch(u32),
}

/// A read, as Desktop's `snapshotFromServer` and `finalizeSnapshot` make it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub measured: u64,
    pub limit: Option<u64>,
    pub trigger: Option<u64>,
    pub reconcile: Reconcile,
    pub unattributed: u64,
    /// Largest first.
    pub buckets: Vec<Bucket>,
    pub steps: Vec<Step>,
    pub cache_pct: u32,
    pub sess_cache_pct: f32,
    pub sess_read: u64,
    pub sess_in: u64,
    pub sess_write: u64,
    pub misses: u64,
    pub media_count: u64,
    pub media_bytes: u64,
    pub compacted: bool,
}

fn num(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0).map_or(0, |n| n.round() as u64)
}

impl Snapshot {
    /// The server's reading; `limit` is the catalog's window for when the server gives none.
    pub fn parse(v: &Value, limit: Option<u64>) -> Result<Snapshot, String> {
        let Some(raw) = v.get("buckets").and_then(Value::as_array) else {
            return Err("Context breakdown needs a newer OpenCode server".into());
        };
        let mut buckets: Vec<Bucket> = raw
            .iter()
            .filter_map(|b| {
                let id = b.get("id")?.as_str()?.to_owned();
                if !SESSION_IDS.contains(&id.as_str()) && !SETUP_IDS.contains(&id.as_str()) {
                    return None;
                }
                let items = b
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|it| {
                                let label = it.get("label").and_then(Value::as_str).unwrap_or_default();
                                let label = if id == "baseline" { label.trim_start_matches("ref:").trim_start() } else { label };
                                Item { label: label.to_owned(), tokens: num(it, "tokens") }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Bucket { est: num(b, "tokens"), count: num(b, "count"), items, id, ..Default::default() })
            })
            .collect();
        let est_total = buckets.iter().map(|b| b.est).sum::<u64>().max(num(v, "estimatedTotal"));
        let steps: Vec<Step> = v
            .get("steps")
            .and_then(Value::as_array)
            .map(|s| {
                s.iter()
                    .map(|s| {
                        let (inp, cr, cw) = (num(s, "input"), num(s, "cacheRead"), num(s, "cacheWrite"));
                        let prompt = if s.get("prompt").is_some() { num(s, "prompt") } else { inp + cr + cw };
                        Step { prompt, delta: num(s, "delta"), cache_read: cr, primary: s.get("primary").and_then(Value::as_str).unwrap_or("codemode").to_owned() }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let null = Value::Null;
        let win = v.get("window").unwrap_or(&null);
        let cache = v.get("cache").unwrap_or(&null);
        let (last, sess) = (cache.get("last").unwrap_or(&null), cache.get("session").unwrap_or(&null));
        let last_read = if last.get("cacheRead").is_some() { num(last, "cacheRead") } else { steps.last().map_or(0, |s| s.cache_read) };
        let last_write = num(last, "cacheWrite");
        let raw_measured = num(win, "measured");
        let last_in = if last.get("input").is_some() { num(last, "input") } else { raw_measured.saturating_sub(last_read + last_write) };
        let measured = if raw_measured > 0 {
            raw_measured
        } else {
            Some(last_in + last_read + last_write).filter(|n| *n > 0).unwrap_or_else(|| steps.last().map_or(0, |s| s.prompt))
        };
        let limit = Some(num(win, "limit")).filter(|l| *l > 0).or(limit);
        let reserve = num(win, "reserve");
        let trigger = Some(num(win, "compactionTrigger"))
            .filter(|t| *t > 0)
            .or_else(|| limit.map(|l| l.saturating_sub(if reserve > 0 { reserve } else { 16_000.max(l * 15 / 100) }).max(1)));

        let (reconcile, scale, unattributed) = reconcile(measured, est_total);
        let denom = if measured > 0 { measured } else { est_total.max(1) } as f32;
        buckets.retain(|b| b.est > 0);
        for b in &mut buckets {
            b.disp = match reconcile {
                Reconcile::Mismatch(_) => 0,
                _ if measured > 0 => (b.est as f32 * scale).round() as u64,
                _ => b.est,
            };
            let shown = if measured > 0 && !matches!(reconcile, Reconcile::Mismatch(_)) { b.disp } else { b.est };
            b.share = shown as f32 / denom;
        }
        buckets.sort_by_key(|b| std::cmp::Reverse(b.est));

        let last_denom = last_in + last_read + last_write;
        let cache_pct = if last_denom > 0 {
            (last_read as f32 / last_denom as f32 * 100.0).round() as u32
        } else if measured > 0 {
            (last_read as f32 / measured as f32 * 100.0).round() as u32
        } else {
            0
        };
        let pick = |k: &str, fb: u64| if sess.get(k).is_some() { num(sess, k) } else { fb };
        let (sess_in, sess_read, sess_write) = (pick("input", last_in), pick("cacheRead", last_read), pick("cacheWrite", last_write));
        let sess_denom = sess_in + sess_read + sess_write;
        let sess_cache_pct = if sess_denom > 0 { sess_read as f32 / sess_denom as f32 * 100.0 } else { cache_pct as f32 };
        let media = v.get("media").unwrap_or(&null);
        Ok(Snapshot {
            measured,
            limit,
            trigger,
            reconcile,
            unattributed,
            buckets,
            steps,
            cache_pct,
            sess_cache_pct,
            sess_read,
            sess_in,
            sess_write,
            misses: num(cache, "misses"),
            media_count: num(media, "count"),
            media_bytes: num(media, "bytes"),
            compacted: v.get("compacted").and_then(Value::as_bool).unwrap_or(false),
        })
    }

    pub fn usage_pct(&self) -> Option<u32> {
        self.limit.filter(|l| *l > 0 && self.measured > 0).map(|l| (self.measured as f64 / l as f64 * 100.0).round() as u32)
    }

    fn suppressed(&self) -> bool {
        matches!(self.reconcile, Reconcile::Mismatch(_))
    }

    /// Categories under 1.8% of the measured prompt: one tile on the map.
    fn small(&self) -> HashSet<&str> {
        let d = self.measured.max(1) as f32;
        self.buckets.iter().filter(|b| b.disp > 0 && (b.disp as f32 / d) < 0.018).map(|b| b.id.as_str()).collect()
    }

    fn show_cache(&self) -> bool {
        self.measured > 0 && (self.steps.len() > 1 || self.cache_pct > 0)
    }
}

/// `computeReconcile`: how the estimates meet `measured`, the scale they're shown at, and what's
/// unattributed.
fn reconcile(measured: u64, est_total: u64) -> (Reconcile, f32, u64) {
    if measured == 0 {
        return (Reconcile::NoRequest, 1.0, 0);
    }
    if est_total <= measured {
        return (Reconcile::Under, 1.0, measured - est_total);
    }
    let over = (est_total - measured) as f32 / measured as f32;
    let pct = ((over * 100.0).round() as u32).max(1);
    let scale = measured as f32 / est_total as f32;
    if over <= 0.05 {
        (Reconcile::Tolerance, scale, 0)
    } else if over <= 0.15 {
        (Reconcile::Drift(pct), scale, 0)
    } else {
        (Reconcile::Mismatch(pct), 0.0, 0)
    }
}

/// `fmtTok`: 412, 4.1k, 41k, 1.25M.
pub fn tok(n: u64) -> String {
    let n = n as f64;
    if n >= 1_000_000.0 {
        let v = n / 1_000_000.0;
        if v >= 10.0 || (v - v.round()).abs() < 0.004 {
            return format!("{}M", v.round());
        }
        if v < 2.0 && (v * 10.0 - (v * 10.0).round()).abs() >= 0.08 {
            return format!("{v:.2}M");
        }
        return format!("{v:.1}M");
    }
    if n >= 10_000.0 {
        return format!("{}k", (n / 1000.0).round());
    }
    if n >= 1000.0 {
        return format!("{:.1}k", n / 1000.0);
    }
    format!("{n}")
}

/// `fmtPct`.
fn pct(ratio: f32) -> String {
    let p = ratio * 100.0;
    if p <= 0.0 {
        "0%".into()
    } else if p < 0.1 {
        "<0.1%".into()
    } else if p < 1.0 {
        format!("{p:.1}%")
    } else {
        format!("{}%", p.round())
    }
}

fn bytes(b: u64) -> String {
    if b >= 1 << 20 {
        format!("{:.1} MB", b as f64 / (1 << 20) as f64)
    } else if b >= 1024 {
        format!("{} KB", (b as f64 / 1024.0).round())
    } else {
        format!("{b} B")
    }
}

impl State {
    /// The live thread's answer to a `ReadContext`.
    pub(crate) fn got_context(&mut self, session: String, key: u64, result: Result<Value, String>) {
        let limit = crate::chat_features::context_usage(self).and_then(|u| u.limit);
        let c = &mut self.usage.context;
        if c.session.as_deref() != Some(session.as_str()) {
            return;
        }
        if key == c.key {
            c.reading = false;
        }
        match result.and_then(|v| Snapshot::parse(&v, limit)) {
            Ok(snap) => c.read = Some(Ok(snap)),
            // A failed re-read keeps the last breakdown, as Desktop does.
            Err(e) => {
                crate::log::error(format_args!("reading {session}'s context: {e}"));
                if !matches!(c.read, Some(Ok(_))) {
                    c.read = Some(Err(e));
                }
            }
        }
    }
}

/// While the popover is open, reads the chat's session's breakdown, again as its transcript
/// changes (at most every `READ_EVERY`).
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !s.usage.open {
        return false;
    }
    let Some(session) = s.agents.live.focused.clone() else { return false };
    let version = s.agents.live.transcript_version;
    let c = &mut s.usage.context;
    let mut changed = false;
    if c.session.as_deref() != Some(session.as_str()) {
        *c = Context { session: Some(session.clone()), mode: c.mode, ..Default::default() };
        changed = true;
    }
    if c.reading || (c.read.is_some() && c.key == version) {
        return changed;
    }
    let wait = READ_EVERY - (now - c.asked_at);
    if c.read.is_some() && wait > 0.0 {
        tx.wake_after(std::time::Duration::from_secs_f64(wait));
        return changed;
    }
    c.key = version;
    c.reading = true;
    c.asked_at = now;
    s.live(LiveCommand::ReadContext { session, key: version });
    changed
}

// ---------------------------------------------------------------------------------------------
// Look
// ---------------------------------------------------------------------------------------------

fn line() -> TextStyle {
    opencode_ui::style::UI
}
fn line_med() -> TextStyle {
    opencode_ui::style::UI_MED
}
fn sub() -> TextStyle {
    opencode_ui::style::UI_SMALL.tracking(-0.02)
}
fn micro() -> TextStyle {
    TextStyle::new(11.0, 440.0).lh(14.0).tracking(0.02)
}
fn tnum(t: TextStyle) -> TextStyle {
    t.features("\"tnum\"")
}

/// `c` laid over the popover's ground, so mixes of it come out opaque.
fn flat(c: Color, ground: Color) -> Color {
    let a = c.a;
    ground.mix(c.alpha(1.0), a).alpha(1.0)
}

/// A category's look (`palette.js` `makeCat`): its dot (bars, the rail), tile fill and icon.
pub struct Cat {
    pub label: &'static str,
    pub short: &'static str,
    pub icon: &'static Icon,
    pub dot: Color,
    pub fill: Color,
    pub ink: Color,
}

/// The tray under the map and the over-time card (`surface-1`).
fn tray(p: &Pal) -> Color {
    flat(p.layer1, p.bg_base)
}

pub fn cat(p: &Pal, id: &str) -> Cat {
    // Desktop's restrained tints: a hue per category, quiet chroma, lifted for dark grounds.
    let hue = |h: f32, c: f32| if p.dark { rune::oklch(0.74, c, h) } else { rune::oklch(0.56, c * 1.15, h) };
    let (label, short, icon, dot): (&str, &str, &'static Icon, Color) = match id {
        "shell" => ("Shell", "Shell", &ic::CONSOLE, hue(150.0, 0.10)),
        "agents" => ("Subagents", "Subagents", &ic::BRANCH_OUT, hue(300.0, 0.10)),
        "codemode" => ("Code Mode", "Code Mode", &ic::CODE, hue(235.0, 0.045)),
        "files" => ("Files", "Files", &ic::FILE_DOCUMENT, hue(250.0, 0.10)),
        "skills" => ("Skills", "Skills", &ic::GRADUATION_CAP, hue(350.0, 0.10)),
        "agents_global" => ("AGENTS.md (global)", "Global AGENTS", &ic::GLOBE, hue(55.0, 0.10)),
        "agents_local" => ("AGENTS.md (project)", "Project AGENTS", &ic::FOLDER, hue(95.0, 0.10)),
        "mcp" => ("MCP instructions", "MCP", &ic::MCP, hue(200.0, 0.09)),
        "cm_catalog" => ("Tool catalog", "Catalog", &ic::BULLET_LIST, hue(270.0, 0.09)),
        "baseline" => ("System", "System", &ic::SLIDERS, p.faint),
        "chat" => ("Messages", "Messages", &ic::SPEECH_BUBBLE, p.text.mix(p.muted, 0.35)),
        "reasoning" => ("Thinking", "Thinking", &ic::BRAIN, hue(80.0, 0.11)),
        "media" => ("Images", "Images", &ic::PHOTO, hue(45.0, 0.08)),
        "compaction" => ("Checkpoint", "Checkpoint", &ic::ARCHIVE, hue(210.0, 0.04)),
        "notices" => ("Notices", "Notices", &ic::INFO, p.faint.mix(p.muted, 0.5)),
        _ => ("Unattributed", "Unattributed", &ic::OUTLINE_DOTS, p.faint),
    };
    let ground = tray(p);
    let dot = flat(dot, ground);
    let wash = match id {
        "baseline" | UNATTRIBUTED => 0.0,
        "chat" | "notices" => if p.dark { 0.07 } else { 0.1 },
        _ => if p.dark { 0.14 } else { 0.2 },
    };
    let fill = if id == "baseline" { flat(p.layer2, ground) } else { ground.mix(dot, wash) };
    let ink = if p.dark { dot.mix(flat(p.text, ground), 0.2) } else { dot };
    Cat { label, short, icon, dot, fill, ink }
}

fn bucket_label(b: &Bucket, fallback: &'static str) -> String {
    match b.id.as_str() {
        "agents_global" if b.count > 1 => format!("AGENTS.md ({} global)", b.count),
        "agents_local" if b.count > 1 => format!("AGENTS.md ({} dirs)", b.count),
        _ => fallback.to_owned(),
    }
}

fn focus_matches(focus: Option<&str>, id: &str, small: &HashSet<&str>) -> bool {
    match focus {
        Some(SMALL) => small.contains(id),
        Some(f) => f == id,
        None => false,
    }
}

/// Hovering a category lights it everywhere; leaving lets go only of the one left.
fn hover(e: El, id: String) -> El {
    e.on_hover_change(move |s: &mut State, inside: bool, _: &mut Tx| {
        let c = &mut s.usage.context;
        if inside {
            c.hover = Some(id.clone());
        } else if c.hover.as_deref() == Some(id.as_str()) {
            c.hover = None;
        }
    })
}

fn pick(id: String) -> impl Fn(&mut State) + 'static {
    move |s: &mut State| {
        let c = &mut s.usage.context;
        c.selected = if c.selected.as_deref() == Some(id.as_str()) { None } else { Some(id.clone()) };
    }
}

pub fn hairline(p: &Pal) -> El {
    el().w_full().h(0.5).fill(p.border_muted)
}

fn dot_sep(p: &Pal) -> El {
    el().size(2.0, 2.0).radius(1.0).fill(p.icon_faint)
}

/// A section's title, muted, with `right` at its end.
pub fn section_head(p: &Pal, title: &str, right: Option<El>) -> El {
    row().w_full().h(20.0).center_y().child(text(title.to_owned()).font(sub()).color(p.muted)).child(el().grow(1.0)).children(right)
}

/// Desktop's quiet text button (Raw, the over-time modes).
pub fn ghost(p: &Pal, key: &str, label: &str, active: bool) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(20.0)
        .px(5.0)
        .center_y()
        .radius(4.0)
        .fill(if active { p.hover } else { Color::TRANSPARENT })
        .hover(p.hover)
        .child(text(label.to_owned()).font(TextStyle { weight: if active { 530.0 } else { 440.0 }, ..micro() }).color(if active { p.text } else { p.faint }))
}

/// The ledger and limits cards: the base ground, a hairline edge.
pub fn card(p: &Pal) -> El {
    col().w_full().radius(6.0).fill(p.bg_base).border(0.5, p.border).clip_rounded(6.0)
}

fn right(t: String, w: f32, font: TextStyle, color: Color) -> El {
    row().w(w).justify_end().child(text(t).font(font).color(color))
}

/// A thin bar `w` wide, `ratio` of it filled with `fill`.
pub fn mini_bar(p: &Pal, w: f32, ratio: f32, fill: Color) -> El {
    let fw = (ratio.clamp(0.0, 1.0) * w).round();
    let track = el().w(w).h(3.0).radius(1.5).fill(flat(p.layer3, p.bg_base)).clip_rounded(1.5);
    if fw > 0.0 { track.child(el().w(fw.max(2.0)).h(3.0).fill(fill)) } else { track }
}

// ---------------------------------------------------------------------------------------------
// The breakdown
// ---------------------------------------------------------------------------------------------

/// The header, then the map, the over-time strip and the ledger; `compact` sits at the
/// header's end. With no breakdown read (yet), the header from the transcript's last step.
pub fn view(s: &State, p: &Pal, compact: El) -> Option<El> {
    let u = crate::chat_features::context_usage(s)?;
    let c = &s.usage.context;
    let snap = match &c.read {
        Some(Ok(snap)) => Some(snap),
        _ => None,
    };
    let mut body = col().key("context").w_full().gap(9.0);
    let Some(snap) = snap else {
        let fallback = Snapshot { measured: u.tokens, limit: u.limit, ..Default::default() };
        body = body.child(header(s, p, &fallback, compact)).child(rail(s, p, &fallback));
        let note = match &c.read {
            Some(Err(e)) => status(p, "Couldn't read the breakdown", Some(e.clone())),
            _ => status(p, "Reading the context…", None),
        };
        return Some(body.child(note));
    };
    body = body.child(header(s, p, snap, compact)).child(rail(s, p, snap));
    if snap.reconcile == Reconcile::NoRequest {
        return Some(body.child(status(p, "No context yet", Some("Send a message to see what fills the window.".into()))));
    }
    if snap.suppressed() {
        if let Reconcile::Mismatch(over) = snap.reconcile {
            body = body.child(text(format!("Estimates exceed the model's total by {over}%. Showing unscaled counts.")).font(micro()).color(p.warning).wrap());
        }
    } else if snap.measured > 0 {
        body = body.child(map(s, p, snap));
    }
    if let Reconcile::Drift(over) = snap.reconcile {
        body = body.child(text(format!("Breakdown scaled down {over}% to match the provider's prompt total.")).font(micro()).color(p.faint).wrap());
    }
    if !snap.steps.is_empty() {
        body = body.child(over_time(s, p, snap));
    }
    let tokens = |b: &Bucket| if snap.measured > 0 && !snap.suppressed() { b.disp } else { b.est };
    let session: Vec<&Bucket> = snap.buckets.iter().filter(|b| SESSION_IDS.contains(&b.id.as_str())).collect();
    let setup: Vec<&Bucket> = snap.buckets.iter().filter(|b| SETUP_IDS.contains(&b.id.as_str())).collect();
    for (key, title, list, footer) in [("sec-sess", "Session", &session, setup.is_empty()), ("sec-setup", "Setup & rules", &setup, true)] {
        if list.is_empty() {
            continue;
        }
        let sum: u64 = list.iter().map(|b| tokens(b)).sum();
        let head = section_head(p, title, Some(text(tok(sum)).font(tnum(micro())).color(p.faint)));
        body = body.child(col().key(key).w_full().gap(4.0).child(head).child(ledger(s, p, snap, list, footer)));
    }
    Some(body)
}

fn status(p: &Pal, title: &str, note: Option<String>) -> El {
    col()
        .w_full()
        .py(24.0)
        .px(16.0)
        .gap(4.0)
        .center()
        .radius(6.0)
        .fill(p.bg_base)
        .border(0.5, p.border)
        .child(text(title.to_owned()).font(line_med()).color(p.text))
        .children(note.map(|n| text(n).font(sub()).color(p.muted).wrap()))
}

/// The ring and share used, the tokens of the window, the cache's hit rate, and `compact`.
fn header(s: &State, p: &Pal, snap: &Snapshot, compact: El) -> El {
    let c = &s.usage.context;
    let pct = snap.usage_pct();
    let ring = session_view::composer::attachments::progress_circle(p, pct.unwrap_or(0));
    let hero = text(pct.map_or_else(|| tok(snap.measured), |p| format!("{p}%"))).font(tnum(TextStyle::new(16.0, 530.0).lh(20.0).tracking(-0.04))).color(p.text);
    let mut left = row().gap(7.0).center_y().shrink().min_w(0.0).child(ring).child(hero);
    let help = match snap.limit {
        Some(l) => format!("{} of {} tokens", crate::chat_features::grouped(snap.measured), crate::chat_features::grouped(l)),
        None => format!("{} tokens", crate::chat_features::grouped(snap.measured)),
    };
    if let Some(l) = snap.limit {
        left = left.child(dot_sep(p)).child(text(format!("{} / {}", tok(snap.measured), tok(l))).font(tnum(line())).color(p.muted));
    }
    left = left.help(help);
    if snap.show_cache() {
        let active = c.mode == TimeMode::Cache;
        let low = snap.steps.len() >= 3 && snap.sess_cache_pct < 50.0;
        let label = format!("Cache hit {:.1}%", snap.sess_cache_pct);
        let scope = if snap.compacted { "since compaction" } else { "full session" };
        let n = snap.steps.len();
        let mut help = format!(
            "Share of input tokens served from cache ({scope}, {n} request{})\n{} read · {} fresh",
            if n == 1 { "" } else { "s" },
            crate::chat_features::grouped(snap.sess_read),
            crate::chat_features::grouped(snap.sess_in)
        );
        if snap.sess_write > 0 {
            help.push_str(&format!(" · {} written", tok(snap.sess_write)));
        }
        help.push_str(&format!("\nLast request: {}%", snap.cache_pct));
        let button = row()
            .key("context-cache")
            .role("button")
            .label(label.clone())
            .h(22.0)
            .px(5.0)
            .center_y()
            .radius(4.0)
            .hover(p.hover)
            .help(help)
            .on_press(|s: &mut State| {
                let c = &mut s.usage.context;
                c.mode = if c.mode == TimeMode::Cache { TimeMode::Added } else { TimeMode::Cache };
            })
            .child(text(label).font(tnum(line())).color(if low { p.warning } else if active { p.text } else { p.faint }));
        left = left.child(dot_sep(p)).child(button.ml(-5.0));
    }
    if snap.limit.is_some_and(|l| snap.measured > l) {
        left = left.child(text("Over limit").font(micro()).color(p.danger));
    }
    row().w_full().center_y().gap(8.0).child(left).child(el().grow(1.0)).child(compact)
}

/// The window as a rail: each category's share in its colour, the rest free, and a tick at the
/// auto-compact trigger.
fn rail(s: &State, p: &Pal, snap: &Snapshot) -> El {
    let track = el().absolute(0.0, 2.0).w(W).h(4.0).radius(1.5).fill(flat(p.layer2, p.bg_base));
    let mut frame = el().key("context-rail").w(W).h(8.0).child(track);
    if snap.measured == 0 || snap.suppressed() {
        return frame;
    }
    let small = snap.small();
    let c = &s.usage.context;
    let focus = c.hover.as_deref().or(c.selected.as_deref());
    let denom = snap.limit.filter(|l| *l > 0).map_or(snap.measured.max(1), |l| l.max(snap.measured)) as f32;
    let mut segs: Vec<(&str, u64)> = snap.buckets.iter().filter(|b| b.disp as f32 / denom >= 0.0025).map(|b| (b.id.as_str(), b.disp)).collect();
    if snap.unattributed as f32 / denom >= 0.0025 {
        segs.push((UNATTRIBUTED, snap.unattributed));
    }
    let mut x = 0.0;
    for (id, v) in segs {
        let w = v as f32 / denom * W;
        let hi = focus_matches(focus, id, &small);
        let fill = if id == UNATTRIBUTED {
            flat(p.layer3, p.bg_base)
        } else if hi {
            p.text
        } else {
            cat(p, id).dot
        };
        let opacity = match (focus.is_some(), hi) {
            (false, _) => 0.92,
            (true, true) => 1.0,
            (true, false) if c.hover.is_some() => 0.36,
            _ => 0.28,
        };
        frame = frame.child(el().key(format!("rail-{id}")).absolute(x, 2.0).w((w - 1.0).max(1.0)).h(4.0).radius(1.0).fill(fill.alpha(opacity)));
        x += w;
    }
    if let Some(t) = snap.trigger.filter(|t| (*t as f32) < denom) {
        let at = t as f32 / denom * W;
        frame = frame
            .child(el().key("rail-notch").absolute(at - 0.75, 0.0).w(1.5).h(8.0).radius(0.75).fill(p.faint.alpha(0.85)))
            .help(format!("The tick marks auto-compact, at {}", tok(t)));
    }
    frame
}

/// A squarified treemap (Bruls, Huizing and van Wijk) of `values`, largest first, in `w`×`h`:
/// each value's rectangle (x, y, w, h), in order.
fn treemap(values: &[f32], w0: f32, h0: f32) -> Vec<[f32; 4]> {
    let total: f32 = values.iter().sum();
    let mut out = Vec::with_capacity(values.len());
    if values.is_empty() || total <= 0.0 || w0 <= 0.0 || h0 <= 0.0 {
        return out;
    }
    let worst = |row: &[f32], sum: f32, side: f32, rem: f32, area: f32| -> f32 {
        if sum <= 0.0 || side <= 0.0 || rem <= 0.0 || area <= 0.0 {
            return f32::INFINITY;
        }
        let thick = sum / rem * area / side;
        row.iter()
            .map(|v| {
                let len = v / rem * area / thick;
                if len > thick { len / thick } else { thick / len.max(0.0001) }
            })
            .fold(0.0, f32::max)
    };
    let (mut x, mut y, mut w, mut h, mut rem) = (0.0, 0.0, w0, h0, total);
    let mut i = 0;
    while i < values.len() {
        let horiz = w >= h;
        let side = if horiz { h } else { w };
        let area = w * h;
        let start = i;
        let mut sum = values[i];
        i += 1;
        while i < values.len() {
            let now = worst(&values[start..i], sum, side, rem, area);
            if worst(&values[start..=i], sum + values[i], side, rem, area) <= now {
                sum += values[i];
                i += 1;
            } else {
                break;
            }
        }
        let frac = (sum / rem.max(1e-9)).clamp(0.0, 1.0);
        if horiz {
            let sw = w * frac;
            let mut cy = y;
            for v in &values[start..i] {
                let ih = h * v / sum.max(1e-9);
                out.push([x, cy, sw, ih]);
                cy += ih;
            }
            x += sw;
            w = (w - sw).max(0.0);
        } else {
            let sh = h * frac;
            let mut cx = x;
            for v in &values[start..i] {
                let iw = w * v / sum.max(1e-9);
                out.push([cx, y, iw, sh]);
                cx += iw;
            }
            y += sh;
            h = (h - sh).max(0.0);
        }
        rem -= sum;
    }
    out
}

struct Tile {
    id: String,
    label: String,
    value: u64,
    share: f32,
    small: bool,
    other: bool,
}

/// What fills the window, proportionally: a tile per category (the small ones folded into one,
/// the unattributed rest a strip at the end).
fn map(s: &State, p: &Pal, snap: &Snapshot) -> El {
    let c = &s.usage.context;
    let small = snap.small();
    let d = snap.measured.max(1) as f32;
    let mut tiles: Vec<Tile> = Vec::new();
    let (mut small_sum, mut all_setup) = (0, true);
    for b in snap.buckets.iter().filter(|b| b.disp > 0) {
        if small.contains(b.id.as_str()) {
            small_sum += b.disp;
            all_setup &= SETUP_IDS.contains(&b.id.as_str());
            continue;
        }
        tiles.push(Tile { id: b.id.clone(), label: bucket_label(b, cat(p, &b.id).short), value: b.disp, share: b.share, small: false, other: false });
    }
    if small_sum > 0 && small_sum as f32 / d >= 0.008 {
        tiles.push(Tile { id: SMALL.into(), label: if all_setup { "Setup" } else { "Other" }.into(), value: small_sum, share: small_sum as f32 / d, small: true, other: false });
    }
    tiles.sort_by_key(|t| std::cmp::Reverse(t.value));
    const PAD: f32 = 3.0;
    let (map_w, map_h) = (W - PAD * 2.0 - 1.0, 96.0);
    let unattr = if snap.unattributed as f32 / d >= 0.015 { snap.unattributed } else { 0 };
    let known: u64 = tiles.iter().map(|t| t.value).sum();
    let unattr_w = if unattr > 0 { map_w * unattr as f32 / (known + unattr).max(1) as f32 } else { 0.0 };
    let values: Vec<f32> = tiles.iter().map(|t| t.value as f32).collect();
    let mut rects = treemap(&values, map_w - unattr_w, map_h);
    if unattr_w > 2.0 {
        tiles.push(Tile { id: UNATTRIBUTED.into(), label: "Unattributed".into(), value: unattr, share: unattr as f32 / d, small: false, other: true });
        rects.push([map_w - unattr_w, 0.0, unattr_w, map_h]);
    }
    let focus = c.hover.as_deref().or(c.selected.as_deref());
    let mut frame = el().key("context-map").w(map_w).h(map_h);
    for (t, r) in tiles.iter().zip(rects) {
        let (hx, hy) = (r[0].round(), r[1].round());
        let hw = (if r[0] + r[2] >= map_w - 0.5 { map_w } else { (r[0] + r[2]).round() } - hx).max(2.0);
        let hh = (if r[1] + r[3] >= map_h - 0.5 { map_h } else { (r[1] + r[3]).round() } - hy).max(2.0);
        let (rw, rh) = (hw - 2.0, hh - 2.0);
        let matches = |f: &str| if t.small { f == SMALL || small.contains(f) } else { f == t.id };
        let pinned = c.selected.as_deref().is_some_and(matches);
        let focused = focus.is_some_and(matches);
        let dim = focus.is_some() && !focused;
        let look = cat(p, if t.small { "baseline" } else { &t.id });
        let radius = (rw.min(rh) * 0.45).floor().clamp(2.0, 4.0);
        let ink = if t.other { p.muted } else { look.ink };
        let (pct_text, tok_text) = (pct(t.share), tok(t.value));
        let show_name = rw >= t.label.len() as f32 * 7.2 + 34.0 && rh >= 24.0;
        let tall = rw >= 90.0 && rh >= 56.0;
        let content = if show_name {
            let name = row().w_full().gap(5.0).center_y().child(icon(look.icon, 12.0).color(ink).a11y_hidden()).child(
                text(t.label.clone()).font(TextStyle::new(11.0, 530.0).lh(14.0).tracking(-0.02)).color(p.text).truncate().shrink().min_w(0.0),
            );
            let mut values = row().gap(5.0).child(
                text(pct_text.clone())
                    .font(tnum(if tall { TextStyle::new(14.0, 530.0).lh(16.0) } else { TextStyle::new(11.0, 440.0).lh(13.0) }.tracking(-0.03)))
                    .color(if tall { p.text } else { p.muted }),
            );
            if tall {
                values = values.child(text(tok_text.clone()).font(tnum(TextStyle::new(10.0, 440.0).lh(14.0))).color(p.faint));
            }
            let (px, py) = if tall { (9.0, 7.0) } else { (6.0, 5.0) };
            let mut body = col().absolute(px, py).w(rw - px * 2.0).h(rh - py * 2.0).gap(1.0).child(name);
            if tall {
                body = body.justify_between();
            }
            if rw >= 48.0 && rh >= 42.0 { body.child(values) } else { body }
        } else if rw >= 46.0 && rh >= 58.0 {
            col().absolute(7.0, 7.0)
                .w(rw - 13.0)
                .h(rh - 14.0)
                .justify_between()
                .child(icon(look.icon, 13.0).color(ink).a11y_hidden())
                .child(text(pct_text.clone()).font(tnum(TextStyle::new(12.0, 530.0).lh(14.0).tracking(-0.03))).color(if t.other { p.muted } else { p.text }))
        } else if rw >= 22.0 && rh >= 22.0 {
            row().absolute(0.0, 0.0).w(rw).h(rh).center().child(icon(look.icon, 14.0).color(ink).a11y_hidden())
        } else {
            el()
        };
        let bw = if pinned { 1.0 } else if focused { 0.75 } else { 0.5 };
        let edge = if focused { p.muted } else { p.border };
        let opacity = if !dim { 1.0 } else if c.hover.is_some() { 0.62 } else { 0.42 };
        let fill = if t.other { flat(p.layer1, p.bg_base).mix(p.bg_base, 0.15) } else { look.fill };
        let inner = el().w(rw).h(rh).radius(radius).fill(fill).border(bw, edge).clip_rounded(radius).hover(p.hover).opacity(opacity).child(content);
        let hint = if pinned { " · click again for all" } else { " · click to filter" };
        let tile = el()
            .key(format!("map-{}", t.id))
            .role("button")
            .label(t.label.clone())
            .absolute(hx, hy)
            .size(hw, hh)
            .padding(1.0)
            .help(format!("{} · {tok_text} ({pct_text}){hint}", t.label))
            .on_press(pick(t.id.clone()))
            .child(inner);
        frame = frame.child(hover(tile, t.id.clone()));
    }
    let tray_el = el().w_full().padding(PAD).radius(7.0).fill(tray(p)).border(0.5, p.border_muted).clip_rounded(7.0).child(frame);
    col().key("sec-map").w_full().gap(4.0).child(section_head(p, "Used context", None)).child(tray_el)
}

/// Steps `0..n` in `cols` bins: each bin's range.
fn bins(cols: usize, n: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..cols).map(move |b| {
        let s0 = b * n / cols;
        let s1 = n.min((s0 + 1).max((b + 1) * n / cols));
        (s0, s1)
    })
}

/// The context's growth over the session's requests: what each added (in the category that
/// added most), the running total against the auto-compact trigger, or the cache's hit rate.
fn over_time(s: &State, p: &Pal, snap: &Snapshot) -> El {
    let c = &s.usage.context;
    let steps = &snap.steps;
    let n = steps.len();
    let cols = n.clamp(1, 36);
    let (chart_h, pad_t, pad_b) = (44.0, 3.0, 1.0);
    let inner_h = chart_h - pad_t - pad_b;
    let inner_w = W - 20.0;
    let title = match c.mode {
        TimeMode::Added => "Added over time",
        TimeMode::Total => "Cumulative growth",
        TimeMode::Cache => "Cache hit rate",
    };
    let mode = |key: &str, label: &str, m: TimeMode| ghost(p, key, label, c.mode == m).on_press(move |s: &mut State| s.usage.context.mode = m);
    let modes = row().gap(2.0).child(mode("ut-a", "Added", TimeMode::Added)).child(mode("ut-t", "Total", TimeMode::Total)).child(mode("ut-c", "Cache", TimeMode::Cache));
    let bar = |key: String, h: f32, fill: Color| col().key(key).grow(1.0).min_w(1.0).max_w(28.0).h(inner_h).justify_end().child(el().w_full().h(h).radius(1.0).fill(fill));
    let bars_row = |bars: Vec<El>| row().absolute(0.0, pad_t).w(inner_w).h(inner_h).gap(2.0).children(bars);
    let first = steps.first().map(|s| s.prompt).unwrap_or(0);
    let last = steps.last().map(|s| s.prompt).unwrap_or(0);
    let (plot, axis) = match c.mode {
        TimeMode::Added => {
            let small = snap.small();
            let focus = c.hover.as_deref().or(c.selected.as_deref());
            let mut totals = Vec::with_capacity(cols);
            for (s0, s1) in bins(cols, n) {
                let mut sum = 0;
                let mut by: Vec<(&str, u64)> = Vec::new();
                for (i, st) in steps.iter().enumerate().take(s1).skip(s0) {
                    let add = if i == 0 { st.prompt } else { st.delta };
                    sum += add;
                    let id = if i == 0 { "baseline" } else { st.primary.as_str() };
                    match by.iter_mut().find(|(k, _)| *k == id) {
                        Some(e) => e.1 += add.max(1),
                        None => by.push((id, add.max(1))),
                    }
                }
                let top = by.iter().max_by_key(|(_, v)| *v).map_or("codemode", |(k, _)| *k);
                let any: Vec<&str> = by.iter().map(|(k, _)| *k).collect();
                totals.push((sum, top, any));
            }
            // The first request carries the setup: the peak is the rest's, when there's enough.
            let from = if cols >= 4 { 1 } else { 0 };
            let (peak_idx, peak) = totals.iter().enumerate().skip(from).map(|(i, t)| (i, t.0)).max_by_key(|(_, v)| *v).filter(|(_, v)| *v > 0).unwrap_or((0, totals[0].0.max(1)));
            let bars: Vec<El> = totals
                .iter()
                .enumerate()
                .map(|(b, (sum, top, any))| {
                    if *sum == 0 {
                        return col().key(format!("tb-{b}")).grow(1.0).min_w(1.0).max_w(28.0).h(inner_h).justify_end().child(el().w_full().h(1.0).fill(flat(p.layer3, p.bg_base)));
                    }
                    let h = ((*sum as f32 / peak as f32) * inner_h).round().clamp(3.0, inner_h);
                    let hi = focus.is_some_and(|f| any.iter().any(|id| focus_matches(Some(f), id, &small)) || (f == SMALL && small.contains(top)));
                    let (fill, a) = match (focus.is_some(), hi) {
                        (true, true) => (p.text, 0.96),
                        (true, false) => (cat(p, top).dot, 0.30),
                        (false, _) => (cat(p, top).dot, if b == peak_idx { 0.96 } else { 0.80 }),
                    };
                    bar(format!("tb-{b}"), h, fill.alpha(a))
                })
                .collect();
            let mid = if n > 1 { format!("peak +{}", tok(peak)) } else { String::new() };
            (el().w_full().h(chart_h).child(bars_row(bars)), [format!("#1 · {}", tok(first)), mid, format!("#{n} · {}", tok(last))])
        }
        TimeMode::Total => {
            let top = steps.iter().map(|s| s.prompt).max().unwrap_or(1).max(1) as f32 * 1.1;
            let x = |i: usize| if n > 1 { i as f32 / (n - 1) as f32 * inner_w } else { inner_w / 2.0 };
            let y = |v: u64| pad_t + inner_h - (v as f32 / top).min(1.0) * inner_h;
            let points: Vec<[f32; 2]> = steps.iter().enumerate().map(|(i, s)| [x(i), y(s.prompt)]).collect();
            let mut shape = Shape::new().view_box(inner_w, chart_h);
            if let Some(t) = snap.trigger.filter(|t| (*t as f32) <= top) {
                shape = shape.stroke_with(vec![[0.0, y(t)], [inner_w, y(t)]], false, 1.0, LineCap::Butt, p.faint.alpha(0.6));
            }
            let points = if points.len() == 1 { vec![[0.0, points[0][1]], [inner_w, points[0][1]]] } else { points };
            shape = shape.stroke_with(points, false, 1.5, LineCap::Round, p.muted);
            let mid = snap.trigger.map(|t| format!("compact {}", tok(t))).unwrap_or_default();
            (el().w(inner_w).h(chart_h).shape(shape), [format!("#1 · {}", tok(first)), mid, format!("#{n} · {}", tok(last))])
        }
        TimeMode::Cache => {
            let bars: Vec<El> = bins(cols, n)
                .enumerate()
                .map(|(b, (s0, s1))| {
                    let (mut read, mut prompt, mut miss) = (0, 0, false);
                    for (i, st) in steps.iter().enumerate().take(s1).skip(s0) {
                        read += st.cache_read;
                        prompt += st.prompt;
                        miss |= i > 0 && st.prompt > 0 && (st.cache_read as f32 / st.prompt as f32) < 0.5;
                    }
                    let share = if prompt > 0 { (read as f32 / prompt as f32).clamp(0.0, 1.0) } else { 0.0 };
                    if share <= 0.01 {
                        let fill = if b == 0 { flat(p.layer3, p.bg_base) } else { p.warning.alpha(0.85) };
                        return bar(format!("cb-{b}"), 2.0, fill);
                    }
                    let low = miss && share < 0.65;
                    let fill = if low { p.warning.alpha(0.82) } else { p.muted.alpha(if share >= 0.9 { 0.85 } else { 0.62 }) };
                    bar(format!("cb-{b}"), (share * inner_h).round().max(3.0), fill)
                })
                .collect();
            let mid = if snap.misses > 0 { format!("{:.1}% · {} misses", snap.sess_cache_pct, snap.misses) } else { format!("{:.1}%", snap.sess_cache_pct) };
            (el().w_full().h(chart_h).child(bars_row(bars)), ["0–100%".into(), mid, format!("last {}%", snap.cache_pct)])
        }
    };
    let [l, m, r] = axis;
    let axis_font = tnum(TextStyle::new(10.0, 440.0).lh(13.0));
    let axis = row().w_full().center_y().child(text(l).font(axis_font).color(p.faint)).child(el().grow(1.0)).child(text(m).font(axis_font).color(p.faint)).child(el().grow(1.0)).child(text(r).font(axis_font).color(p.muted));
    let card = col().w_full().px(10.0).pt(8.0).pb(5.0).gap(4.0).radius(6.0).fill(tray(p)).border(0.5, p.border_muted).clip_rounded(6.0).child(plot).child(axis);
    col().key("sec-time").w_full().gap(4.0).child(section_head(p, title, Some(modes))).child(card)
}

/// A ledger section: a row per category with its share as a bar, its tokens and share, and the
/// picked one's largest items under it; the last section ends with what's unattributed and the
/// session's images.
fn ledger(s: &State, p: &Pal, snap: &Snapshot, buckets: &[&Bucket], footer: bool) -> El {
    let c = &s.usage.context;
    let small = snap.small();
    let suppressed = snap.suppressed();
    let denom = if snap.measured > 0 { snap.measured } else { snap.buckets.iter().map(|b| b.est).sum::<u64>().max(1) } as f32;
    let bar_w = (W * 0.22).round().clamp(44.0, 116.0);
    let focus = c.hover.as_deref().or(c.selected.as_deref());
    let mut rows = card(p);
    for (i, b) in buckets.iter().enumerate() {
        let look = cat(p, &b.id);
        let selected = c.selected.as_deref() == Some(b.id.as_str());
        let in_group = c.selected.as_deref() == Some(SMALL) && small.contains(b.id.as_str());
        let focused = focus_matches(focus, &b.id, &small);
        let dim = focus.is_some() && !focused;
        let can_open = !b.items.is_empty();
        if i > 0 {
            rows = rows.child(hairline(p));
        }
        let label = bucket_label(b, look.label);
        let ratio = if suppressed { 0.0 } else { b.disp as f32 / denom.max(1.0) };
        let mut hint = None;
        if b.id == "media" && snap.media_count > 0 {
            let size = if snap.media_bytes > 0 { format!(" · {}", bytes(snap.media_bytes)) } else { String::new() };
            hint = Some(text(format!("{}{size}", snap.media_count)).font(tnum(micro())).color(p.faint.alpha(0.72)));
        }
        let tokens = if snap.measured > 0 && !suppressed { b.disp } else { b.est };
        let share = if suppressed { "—".into() } else { pct(b.share) };
        let opacity = if !dim { 1.0 } else if c.hover.is_some() { 0.70 } else { 0.54 };
        let inner = row()
            .w_full()
            .h(28.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .opacity(opacity)
            .child(icon(look.icon, 13.0).color(if focused { p.text } else { look.ink }).a11y_hidden())
            .child(text(label.clone()).font(if selected || in_group { line_med() } else { line() }).color(p.text).truncate().shrink().min_w(0.0).grow(1.0))
            .children(hint)
            .children((!suppressed).then(|| mini_bar(p, bar_w, ratio, if focused { p.text } else { look.dot })))
            .child(right(tok(tokens), 42.0, tnum(line_med()), p.text))
            .child(right(share, 36.0, tnum(micro()), p.faint));
        let mut r = el().key(format!("ledger-{}", b.id)).w_full().label(label);
        if selected || in_group {
            r = r.fill(flat(p.layer1, p.bg_base));
        } else if focused {
            r = r.fill(p.hover);
        }
        if can_open {
            r = r.role("button").hover(p.hover).on_press(pick(b.id.clone()));
        }
        rows = rows.child(hover(r.child(inner), b.id.clone()));
        if selected && can_open {
            rows = rows.child(items(s, p, b));
        }
    }
    let other = footer && snap.reconcile == Reconcile::Under && snap.unattributed as f32 >= (denom * 0.015).max(400.0);
    if other {
        let selected = c.selected.as_deref() == Some(UNATTRIBUTED);
        let dim = focus.is_some_and(|f| f != UNATTRIBUTED);
        if !buckets.is_empty() {
            rows = rows.child(el().w_full().h(0.5).fill(p.border));
        }
        let ratio = snap.unattributed as f32 / denom;
        let inner = row()
            .w_full()
            .h(30.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .opacity(if dim { 0.52 } else { 1.0 })
            .child(icon(&ic::OUTLINE_DOTS, 13.0).color(if selected { p.text } else { p.muted }).a11y_hidden())
            .child(text("Unattributed").font(line()).color(p.muted).shrink().min_w(0.0).grow(1.0))
            .child(mini_bar(p, bar_w, ratio, p.faint))
            .child(right(tok(snap.unattributed), 42.0, tnum(line()), p.muted))
            .child(right(pct(ratio), 36.0, tnum(micro()), p.faint));
        let mut r = el().key("ledger-other").role("button").label("Unattributed").w_full().hover(p.hover).on_press(pick(UNATTRIBUTED.into())).child(inner);
        if selected {
            r = r.fill(flat(p.layer1, p.bg_base));
        }
        rows = rows.child(hover(r, UNATTRIBUTED.into()));
        if selected {
            let note = "Includes tokenizer variance, unpersisted request-time additions (tool schemas or ephemeral plugin context hooks), and any unmeasured media.";
            rows = rows.child(col().w_full().min_w(0.0).pl(33.0).pr(12.0).py(7.0).fill(flat(p.layer1, p.bg_base)).child(text(note).font(micro()).color(p.faint).wrap()));
        }
    }
    let media_row = footer && snap.media_count > 0 && !snap.buckets.iter().any(|b| b.id == "media");
    if media_row {
        rows = rows.child(hairline(p)).child(
            row()
                .key("ledger-images")
                .w_full()
                .h(25.0)
                .px(12.0)
                .gap(8.0)
                .center_y()
                .help("Image tile tokens are opaque to the client")
                .child(icon(&ic::PHOTO, 13.0).color(cat(p, "media").ink).a11y_hidden())
                .child(text(format!("{} images", snap.media_count)).font(sub()).color(p.muted).grow(1.0))
                .child(text(bytes(snap.media_bytes)).font(tnum(micro())).color(p.faint)),
        );
    }
    rows
}

/// A picked category's items, largest first: 8 until Show more.
fn items(s: &State, p: &Pal, b: &Bucket) -> El {
    let all = s.usage.context.show_all.contains(&b.id);
    let mut list = col().key(format!("ledger-{}-items", b.id)).w_full().py(3.0).fill(flat(p.layer1, p.bg_base));
    let shown = if all { b.items.len() } else { b.items.len().min(8) };
    for (i, it) in b.items.iter().take(shown).enumerate() {
        list = list.child(
            row()
                .key(format!("ledger-{}-{i}", b.id))
                .w_full()
                .h(25.0)
                .pl(33.0)
                .pr(12.0)
                .gap(8.0)
                .center_y()
                .help(it.label.clone())
                .child(text(it.label.clone()).font(sub()).color(p.text).truncate().shrink().min_w(0.0).grow(1.0))
                .child(right(tok(it.tokens), 42.0, tnum(micro()), p.muted)),
        );
    }
    let foot = |key: String, words: String| row().key(key).w_full().h(24.0).pl(33.0).pr(12.0).center_y().child(text(words).font(tnum(micro())).color(p.faint));
    if b.items.len() > shown {
        let id = b.id.clone();
        list = list.child(
            foot(format!("ledger-{}-more", b.id), format!("Show {} more", b.items.len() - shown))
                .role("button")
                .hover(p.hover)
                .on_press(move |s: &mut State| {
                    s.usage.context.show_all.insert(id.clone());
                }),
        );
    }
    if b.count > b.items.len() as u64 {
        list = list.child(foot(format!("ledger-{}-of", b.id), format!("Largest {} of {}", b.items.len(), b.count)));
    }
    list
}

/// The scenes' breakdown: a session a few requests in, shaped like a real reading.
pub fn fixture() -> Snapshot {
    let v = serde_json::json!({
        "compacted": false,
        "estimatedTotal": 58_100,
        "window": { "measured": 61_400, "limit": 400_000, "compactionTrigger": 340_000, "reserve": 60_000 },
        "cache": { "last": { "input": 2, "cacheRead": 60_900, "cacheWrite": 498 }, "session": { "input": 24, "cacheRead": 401_200, "cacheWrite": 61_300 }, "misses": 0 },
        "media": { "count": 1, "bytes": 85_242 },
        "buckets": [
            { "id": "shell", "tokens": 16_100, "count": 8, "items": [
                { "label": "cargo test -p lumen-sync", "tokens": 5_000 },
                { "label": "rg -n \"fn reconcile\" crates", "tokens": 3_900 },
                { "label": "git log --oneline -20", "tokens": 2_600 },
                { "label": "cargo clippy --all-targets", "tokens": 2_200 },
                { "label": "ls crates/lumen-sync/src", "tokens": 1_400 },
                { "label": "git diff --stat", "tokens": 1_000 }
            ] },
            { "id": "agents_local", "tokens": 10_900, "count": 1, "items": [{ "label": "~/lumen/AGENTS.md", "tokens": 10_900 }] },
            { "id": "files", "tokens": 7_400, "count": 4, "items": [
                { "label": "crates/lumen-sync/src/reconcile.rs", "tokens": 4_100 },
                { "label": "crates/lumen-sync/src/lib.rs", "tokens": 2_300 },
                { "label": "Cargo.toml", "tokens": 1_000 }
            ] },
            { "id": "cm_catalog", "tokens": 6_200, "count": 3, "items": [{ "label": "codemode", "tokens": 3_700 }, { "label": "tool definitions", "tokens": 2_500 }] },
            { "id": "skills", "tokens": 6_000, "count": 1, "items": [{ "label": "skill-guidance", "tokens": 6_000 }] },
            { "id": "chat", "tokens": 3_900, "count": 9, "items": [] },
            { "id": "mcp", "tokens": 2_100, "count": 1, "items": [{ "label": "mcp-guidance", "tokens": 2_100 }] },
            { "id": "reasoning", "tokens": 1_900, "count": 7, "items": [] },
            { "id": "media", "tokens": 1_500, "count": 1, "items": [{ "label": "screenshot.png", "tokens": 1_500 }] },
            { "id": "baseline", "tokens": 800, "count": 5, "items": [{ "label": "reference-guidance", "tokens": 400 }] },
            { "id": "agents_global", "tokens": 700, "count": 1, "items": [{ "label": "~/.agents/AGENTS.md", "tokens": 700 }] },
            { "id": "notices", "tokens": 600, "count": 1, "items": [] }
        ],
        "steps": [
            { "prompt": 41_400, "delta": 41_400, "cacheRead": 3_400, "primary": "media" },
            { "prompt": 42_900, "delta": 1_500, "cacheRead": 41_300, "primary": "shell" },
            { "prompt": 44_100, "delta": 1_200, "cacheRead": 42_800, "primary": "shell" },
            { "prompt": 46_800, "delta": 2_700, "cacheRead": 44_000, "primary": "files" },
            { "prompt": 47_300, "delta": 500, "cacheRead": 46_700, "primary": "chat" },
            { "prompt": 52_300, "delta": 5_000, "cacheRead": 47_200, "primary": "shell" },
            { "prompt": 54_600, "delta": 2_300, "cacheRead": 52_200, "primary": "files" },
            { "prompt": 55_400, "delta": 800, "cacheRead": 54_500, "primary": "reasoning" },
            { "prompt": 59_300, "delta": 3_900, "cacheRead": 55_300, "primary": "shell" },
            { "prompt": 61_400, "delta": 2_100, "cacheRead": 60_900, "primary": "files" }
        ]
    });
    Snapshot::parse(&v, None).expect("the fixture parses")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_scales_to_the_measured_prompt_and_leaves_the_rest_unattributed() {
        let snap = fixture();
        assert_eq!(snap.measured, 61_400);
        assert_eq!(snap.usage_pct(), Some(15));
        assert_eq!(snap.reconcile, Reconcile::Under);
        assert_eq!(snap.unattributed, 61_400 - 58_100);
        assert_eq!(snap.buckets[0].id, "shell", "largest first");
        assert_eq!(snap.buckets[0].disp, 16_100);
        assert!(snap.small().contains("notices"));
        assert!(!snap.small().contains("shell"));
    }

    #[test]
    fn estimates_over_the_prompt_scale_down_then_stop_showing_shares() {
        assert_eq!(reconcile(1000, 1040).0, Reconcile::Tolerance);
        assert_eq!(reconcile(1000, 1100).0, Reconcile::Drift(10));
        assert_eq!(reconcile(1000, 1500).0, Reconcile::Mismatch(50));
        assert_eq!(reconcile(0, 500).0, Reconcile::NoRequest);
    }

    #[test]
    fn an_older_server_without_buckets_is_said_so() {
        assert!(Snapshot::parse(&serde_json::json!({ "error": "not found" }), None).is_err());
    }

    #[test]
    fn tokens_read_as_desktop_writes_them() {
        assert_eq!(tok(412), "412");
        assert_eq!(tok(4_130), "4.1k");
        assert_eq!(tok(61_400), "61k");
        assert_eq!(tok(1_000_000), "1M");
        assert_eq!(tok(1_250_000), "1.25M");
        assert_eq!(pct(0.0005), "<0.1%");
        assert_eq!(pct(0.004), "0.4%");
        assert_eq!(pct(0.26), "26%");
    }

    #[test]
    fn the_treemap_fills_its_box() {
        let r = treemap(&[6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0], 600.0, 400.0);
        assert_eq!(r.len(), 7);
        let area: f32 = r.iter().map(|r| r[2] * r[3]).sum();
        assert!((area - 240_000.0).abs() < 1.0);
    }

    #[test]
    fn the_popover_reads_the_chats_session_and_again_once_its_transcript_moves() {
        let mut s = crate::init();
        crate::scene_agent_live(&mut s);
        s.usage.open = true;
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        let mut reads = || std::iter::from_fn(|| rx.try_recv().ok()).filter(|c| matches!(c, crate::sync::Command::Live(LiveCommand::ReadContext { .. }))).count();
        poll(&mut s, 10.0, &mut Tx::default());
        assert_eq!(reads(), 1);
        poll(&mut s, 10.1, &mut Tx::default());
        assert_eq!(reads(), 0, "one read at a time");
        let key = s.usage.context.key;
        s.got_context("ses_2".into(), key, Ok(serde_json::json!({ "buckets": [], "window": { "measured": 100 } })));
        assert!(matches!(s.usage.context.read, Some(Ok(_))));
        poll(&mut s, 10.2, &mut Tx::default());
        assert_eq!(reads(), 0, "nothing changed");
        s.agents.live.transcript_version += 1;
        poll(&mut s, 10.3, &mut Tx::default());
        assert_eq!(reads(), 0, "too soon after the last");
        poll(&mut s, 12.0, &mut Tx::default());
        assert_eq!(reads(), 1);
        s.got_context("ses_2".into(), s.usage.context.key, Err("refused".into()));
        assert!(matches!(s.usage.context.read, Some(Ok(_))), "a failed re-read keeps the last");
    }
}
