//! Junction's sound effects: each one synthesised here into a WAV in the temp folder (once per
//! run) and played with `afplay`, so none ship as files. Settings › Customisation › Sounds turns
//! each group on or off and sets the volume (`Sounds`).
//!
//! - Events: something new in Needs me ("ba dink!", `chime.rs`), a session waiting on me, a run
//!   finished or failed, a meeting 5 minutes and 1 minute out, an update ready to restart onto.
//! - Actions: a commit made, a push, a prompt sent, a permission or question answered, a copy.
//! - Errors: a sync failing, a build failing, a commit or push refused.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::State;

/// Which groups play, and how loud.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sounds {
    pub events: bool,
    pub actions: bool,
    pub errors: bool,
    /// `afplay`'s volume, 0 to 1.
    pub volume: f32,
}

impl Default for Sounds {
    fn default() -> Self {
        Sounds { events: true, actions: true, errors: true, volume: 0.6 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// "Ba dink!": something new in Needs me.
    NeedsMe,
    /// A session asks a permission or a question.
    Waiting,
    Finished,
    Failed,
    /// A meeting 5 minutes out: one bell.
    MeetingSoon,
    /// A meeting a minute out: two bells.
    MeetingNow,
    UpdateReady,
    Committed,
    Pushed,
    Sent,
    /// A permission allowed or a question answered.
    Approve,
    /// A permission denied or a question dismissed.
    Deny,
    Copy,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Events,
    Actions,
    Errors,
}

impl Sound {
    /// Every sound, in Settings' order.
    pub const ALL: [Sound; 14] = [
        Sound::NeedsMe,
        Sound::Waiting,
        Sound::Finished,
        Sound::Failed,
        Sound::MeetingSoon,
        Sound::MeetingNow,
        Sound::UpdateReady,
        Sound::Committed,
        Sound::Pushed,
        Sound::Sent,
        Sound::Approve,
        Sound::Deny,
        Sound::Copy,
        Sound::Error,
    ];

    /// Its preview button's label in Settings.
    pub fn label(self) -> &'static str {
        use Sound::*;
        match self {
            NeedsMe => "Needs me",
            Waiting => "Agent waiting",
            Finished => "Run finished",
            Failed => "Run failed",
            MeetingSoon => "Meeting in 5 min",
            MeetingNow => "Meeting in 1 min",
            UpdateReady => "Update ready",
            Committed => "Commit",
            Pushed => "Push",
            Sent => "Send",
            Approve => "Allow",
            Deny => "Deny",
            Copy => "Copy",
            Error => "Error",
        }
    }

    pub fn group(self) -> Group {
        use Sound::*;
        match self {
            NeedsMe | Waiting | Finished | Failed | MeetingSoon | MeetingNow | UpdateReady => Group::Events,
            Committed | Pushed | Sent | Approve | Deny | Copy => Group::Actions,
            Error => Group::Errors,
        }
    }

    /// The least time between two plays: a burst (subagents' requests, a flaky network) plays once.
    fn gap(self) -> Duration {
        match self {
            Sound::Error => Duration::from_secs(30),
            _ => Duration::from_millis(250),
        }
    }

    fn name(self) -> String {
        format!("{self:?}").to_ascii_lowercase()
    }
}

impl Sounds {
    pub fn on(&self, g: Group) -> bool {
        match g {
            Group::Events => self.events,
            Group::Actions => self.actions,
            Group::Errors => self.errors,
        }
    }
}

impl State {
    /// Plays `sound` if its group is on. Never in headless runs and tests.
    pub fn sound(&self, sound: Sound) {
        if self.settings.sounds.on(sound.group()) && crate::live() {
            play(sound, self.settings.sounds.volume);
        }
    }
}

/// Plays `sound` without waiting for it, unless it played within its `gap`.
pub fn play(sound: Sound, volume: f32) {
    static LAST: Mutex<Option<HashMap<Sound, Instant>>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let last = last.get_or_insert_with(HashMap::new);
        if last.get(&sound).is_some_and(|at| at.elapsed() < sound.gap()) {
            return;
        }
        last.insert(sound, Instant::now());
    }
    let Some(path) = wav(sound) else { return };
    std::thread::spawn(move || {
        let run = std::process::Command::new("/usr/bin/afplay").arg("-v").arg(format!("{:.2}", volume.clamp(0.0, 1.0))).arg(path).status();
        if let Err(e) = run {
            crate::log::error(format_args!("playing a sound: {e}"));
        }
    });
}

/// `sound`'s file, written the first time it plays.
fn wav(sound: Sound) -> Option<PathBuf> {
    static WRITTEN: Mutex<Option<HashMap<Sound, PathBuf>>> = Mutex::new(None);
    let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    let written = written.get_or_insert_with(HashMap::new);
    if let Some(p) = written.get(&sound) {
        return Some(p.clone());
    }
    let dir = std::env::temp_dir().join("junction-sounds");
    let path = dir.join(format!("{}.wav", sound.name()));
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, encode(&render(sound)))) {
        crate::log::error(format_args!("writing a sound: {e}"));
        return None;
    }
    written.insert(sound, path.clone());
    Some(path)
}

/// Rings the meeting bells as a meeting comes within 5 minutes and within 1. From `poll`.
#[derive(Default)]
pub struct Bells {
    /// Unix seconds at the last look. None until the first, which only takes stock.
    last: Option<i64>,
    rung: HashSet<(String, i64)>,
}

/// How far out each bell rings, in seconds, and its sound.
const BELLS: [(i64, Sound); 2] = [(300, Sound::MeetingSoon), (60, Sound::MeetingNow)];

impl Bells {
    /// The bell to ring for a look at `now`: the nearest mark crossed since the last look.
    fn ring(&mut self, events: &[crate::model::CalEvent], now: i64) -> Option<Sound> {
        let last = self.last.replace(now)?;
        let mut out = None;
        for e in events.iter().filter(|e| !e.all_day && !e.declined && e.start > now) {
            for (ahead, sound) in BELLS {
                let at = e.start - ahead;
                if last < at && at <= now && self.rung.insert((e.id.clone(), ahead)) {
                    // The nearer mark wins when both passed at once.
                    out = Some(out.map_or(sound, |o: Sound| if ahead == 60 { sound } else { o }));
                }
            }
        }
        self.rung.retain(|(id, _)| events.iter().any(|e| e.id == *id && e.start > now));
        out
    }
}

/// Rings the meeting bells. From `poll`, which wakes at each minute's turn.
pub fn poll(s: &mut State) {
    let now = chrono::Utc::now().timestamp();
    if let Some(sound) = s.bells.ring(&s.events, now) {
        s.sound(sound);
    }
}

// --- Synthesis ---

const RATE: u32 = 44_100;

/// One note: a sine (with overtones) gliding from `f0` to `f1`, or noise through a lowpass
/// sweeping between those, under an attack, an exponential decay and a fade at its end.
#[derive(Clone, Copy)]
struct Voice {
    at: f32,
    f0: f32,
    f1: f32,
    len: f32,
    decay: f32,
    amp: f32,
    /// Overtones as (multiple of the frequency, gain).
    partials: &'static [(f32, f32)],
    noise: bool,
    /// Seconds to full volume.
    attack: f32,
}

const PURE: &[(f32, f32)] = &[(1.0, 1.0)];
const WARM: &[(f32, f32)] = &[(1.0, 1.0), (2.0, 0.25), (3.0, 0.08)];
/// A struck bell's inharmonic partials.
const BELL: &[(f32, f32)] = &[(1.0, 1.0), (2.76, 0.35), (5.4, 0.12), (0.5, 0.2)];
const HOLLOW: &[(f32, f32)] = &[(1.0, 1.0), (3.0, 0.2), (5.0, 0.06)];

fn v(at: f32, f0: f32, len: f32, decay: f32, amp: f32) -> Voice {
    Voice { at, f0, f1: f0, len, decay, amp, partials: WARM, noise: false, attack: 0.004 }
}

/// A soft square wave's odd harmonics: a chip-tune bleep without the harshness.
const BLEEP: &[(f32, f32)] = &[(1.0, 1.0), (3.0, 0.3), (5.0, 0.12), (7.0, 0.05)];

/// A short square-ish note, instant on and stopping clean: tactile, not ringing.
fn bleep(at: f32, f: f32, len: f32) -> Voice {
    Voice { partials: BLEEP, attack: 0.002, ..v(at, f, len, 12.0, 0.22) }
}

/// A key's tick under a bleep's onset.
fn click(at: f32) -> Voice {
    Voice { noise: true, f1: 3000.0, attack: 0.0005, ..v(at, 7000.0, 0.008, 400.0, 0.3) }
}

fn voices(sound: Sound) -> Vec<Voice> {
    use Sound::*;
    match sound {
        // A short G5, then a ringing E6.
        NeedsMe => vec![v(0.0, 784.0, 0.09, 30.0, 0.35), v(0.11, 1318.5, 0.45, 9.0, 0.45)],
        // E5, then B5 bending up: a question.
        Waiting => vec![v(0.0, 659.3, 0.08, 25.0, 0.3), Voice { f1: 1046.5, ..v(0.1, 987.8, 0.3, 8.0, 0.35) }],
        // A C major chord, strummed, settling.
        Finished => [523.3, 659.3, 784.0, 1046.5]
            .iter()
            .enumerate()
            .map(|(i, &f)| Voice { partials: PURE, attack: 0.01, ..v(i as f32 * 0.035, f, 0.9, 4.5, 0.16) })
            .collect(),
        // Two low notes falling, dull.
        Failed => vec![
            Voice { partials: HOLLOW, ..v(0.0, 293.7, 0.14, 14.0, 0.45) },
            Voice { partials: HOLLOW, f1: 185.0, ..v(0.15, 220.0, 0.32, 9.0, 0.45) },
        ],
        MeetingSoon => vec![Voice { partials: BELL, ..v(0.0, 1046.5, 1.6, 2.6, 0.32) }],
        MeetingNow => vec![Voice { partials: BELL, ..v(0.0, 1046.5, 0.9, 3.2, 0.32) }, Voice { partials: BELL, ..v(0.45, 1046.5, 1.6, 2.6, 0.32) }],
        // A small high ding.
        UpdateReady => vec![Voice { partials: BELL, ..v(0.0, 1568.0, 0.7, 6.0, 0.22) }],
        // Two bleeps stepping up a fifth, on a click: done, locked in.
        Committed => vec![
            click(0.0),
            bleep(0.0, 1046.5, 0.045),
            bleep(0.06, 1568.0, 0.07),
        ],
        // Three bleeps climbing fast: off it goes.
        Pushed => vec![
            click(0.0),
            bleep(0.0, 1046.5, 0.035),
            bleep(0.045, 1318.5, 0.035),
            bleep(0.09, 2093.0, 0.06),
        ],
        Sent => vec![
            Voice { partials: PURE, attack: 0.001, ..v(0.0, 1900.0, 0.03, 120.0, 0.18) },
            Voice { noise: true, f1: 3000.0, attack: 0.001, ..v(0.0, 6000.0, 0.012, 300.0, 0.1) },
        ],
        Approve => vec![Voice { partials: PURE, attack: 0.001, ..v(0.0, 1500.0, 0.035, 90.0, 0.28) }],
        Deny => vec![Voice { partials: PURE, attack: 0.001, ..v(0.0, 900.0, 0.04, 80.0, 0.3) }],
        Copy => vec![Voice { partials: PURE, attack: 0.001, ..v(0.0, 3000.0, 0.018, 200.0, 0.15) }],
        // A muted bonk, sagging.
        Error => vec![Voice { partials: HOLLOW, f1: 160.0, ..v(0.0, 220.0, 0.2, 14.0, 0.5) }],
    }
}

/// `sound` as samples in -1..1.
fn render(sound: Sound) -> Vec<f32> {
    let vs = voices(sound);
    let end = vs.iter().map(|v| v.at + v.len).fold(0.0, f32::max) + 0.02;
    let mut out = vec![0f32; (end * RATE as f32) as usize];
    let mut seed = 0x2545_f491u32;
    for v in vs {
        let from = (v.at * RATE as f32) as usize;
        let n = (v.len * RATE as f32) as usize;
        let mut phase = 0f32;
        let mut low = 0f32;
        for i in 0..n.min(out.len() - from) {
            let t = i as f32 / RATE as f32;
            let p = i as f32 / n as f32;
            let f = v.f0 + (v.f1 - v.f0) * p;
            // An attack, a decay, and the last 10% faded so nothing clicks off.
            let env = (t / v.attack).min(1.0) * (-v.decay * t).exp() * ((1.0 - p) / 0.1).min(1.0);
            let x = if v.noise {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                // One-pole lowpass at `f`.
                let a = 1.0 - (-std::f32::consts::TAU * f / RATE as f32).exp();
                low += a * (white - low);
                low
            } else {
                phase += std::f32::consts::TAU * f / RATE as f32;
                v.partials.iter().map(|(m, g)| g * (phase * m).sin()).sum()
            };
            out[from + i] += v.amp * env * x;
        }
    }
    out
}

/// 16-bit mono WAV.
fn encode(pcm: &[f32]) -> Vec<u8> {
    let data: Vec<u8> = pcm.iter().flat_map(|x| ((x.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes()).collect();
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CalEvent;

    #[test]
    fn every_sound_is_audible_and_doesnt_clip() {
        for s in Sound::ALL {
            let pcm = render(s);
            let peak = pcm.iter().fold(0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.05, "{s:?} is silent ({peak})");
            assert!(peak <= 1.0, "{s:?} clips ({peak})");
            let w = encode(&pcm);
            assert_eq!((&w[..4], &w[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
            assert_eq!(w.len(), 44 + pcm.len() * 2);
        }
    }

    #[test]
    fn actions_are_short() {
        for s in Sound::ALL.iter().filter(|s| s.group() == Group::Actions) {
            assert!(render(*s).len() < RATE as usize / 5, "{s:?} is too long for an action");
        }
    }

    fn meeting(id: &str, start: i64) -> CalEvent {
        CalEvent { id: id.into(), title: id.into(), start, end: start + 1800, all_day: false, join_url: None, url: String::new(), declined: false }
    }

    #[test]
    fn bells_ring_as_a_meeting_comes_near() {
        let mut b = Bells::default();
        let events = [meeting("standup", 10_000)];
        assert_eq!(b.ring(&events, 9_000), None, "the first look takes stock");
        assert_eq!(b.ring(&events, 9_660), None);
        assert_eq!(b.ring(&events, 9_700), Some(Sound::MeetingSoon));
        assert_eq!(b.ring(&events, 9_710), None, "once");
        assert_eq!(b.ring(&events, 9_940), Some(Sound::MeetingNow));
        assert_eq!(b.ring(&events, 10_100), None);
    }

    #[test]
    fn launching_inside_the_window_is_quiet_and_both_marks_at_once_ring_the_nearer() {
        let mut b = Bells::default();
        let events = [meeting("late", 10_000)];
        assert_eq!(b.ring(&events, 9_800), None);
        let mut b = Bells::default();
        b.ring(&events, 9_000);
        assert_eq!(b.ring(&events, 9_950), Some(Sound::MeetingNow), "asleep past both marks");
        let mut declined = meeting("no", 10_000);
        declined.declined = true;
        let mut b = Bells::default();
        b.ring(&[declined.clone()], 9_000);
        assert_eq!(b.ring(&[declined], 9_950), None);
    }
}
