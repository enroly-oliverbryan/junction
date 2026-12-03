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

fn v(at: f32, f0: f32, len: f32, decay: f32, amp: f32) -> Voice {
    Voice { at, f0, f1: f0, len, decay, amp, partials: PURE, noise: false, attack: 0.004 }
}

/// What a hit sounds struck on. All start instantly on a short burst of noise, so each is a
/// little object being tapped; they differ in body, ring and weight.
#[derive(Clone, Copy)]
enum Mat {
    /// Send's tick: a 30 ms sine on a 12 ms click, like a key press.
    Tick,
    /// A small wood block: a short knock with a free bar's overtone, sagging in pitch.
    Wood,
    /// A low hollow block: a thud, more body than ring.
    Hollow,
    /// A marimba bar: round, ringing a little.
    Bar,
    /// A kalimba tine: glassy, bright overtone, rings longest.
    Glass,
}

/// One hit of `mat` at `f`.
fn hit(at: f32, f: f32, mat: Mat) -> [Voice; 2] {
    // (partials, length, decay, loudness, pitch at the end against the start), then the click's
    // (cutoff from, cutoff to, loudness).
    let (partials, len, decay, amp, drop, click): (&'static [(f32, f32)], f32, f32, f32, f32, (f32, f32, f32)) = match mat {
        Mat::Tick => (PURE, 0.03, 120.0, 0.18, 1.0, (6000.0, 3000.0, 0.1)),
        Mat::Wood => (&[(1.0, 1.0), (2.76, 0.25)], 0.05, 80.0, 0.2, 0.96, (5000.0, 2500.0, 0.1)),
        Mat::Hollow => (&[(1.0, 1.0), (1.5, 0.15), (3.0, 0.06)], 0.09, 55.0, 0.34, 0.85, (1800.0, 600.0, 0.14)),
        Mat::Bar => (&[(1.0, 1.0), (3.99, 0.08)], 0.3, 22.0, 0.16, 1.0, (4000.0, 2000.0, 0.05)),
        Mat::Glass => (&[(1.0, 1.0), (2.0, 0.05), (5.4, 0.12)], 0.25, 26.0, 0.13, 1.0, (9000.0, 5000.0, 0.06)),
    };
    let (c0, c1, camp) = click;
    [
        Voice { attack: 0.001, partials, f1: f * drop, ..v(at, f, len, decay, amp) },
        Voice { noise: true, f1: c1, attack: 0.001, ..v(at, c0, 0.012, 300.0, camp) },
    ]
}

/// Hits at (start, pitch, material), in order.
fn hits(notes: &[(f32, f32, Mat)]) -> Vec<Voice> {
    notes.iter().flat_map(|&(at, f, m)| hit(at, f, m)).collect()
}

fn voices(sound: Sound) -> Vec<Voice> {
    use Mat::*;
    use Sound::*;
    match sound {
        // "Ba dink!": a wooden knock, then a glassy tine a fifth and an octave up.
        NeedsMe => hits(&[(0.0, 587.3, Wood), (0.09, 1760.0, Glass)]),
        // Knock-knock on something hollow, the second higher: anyone there?
        Waiting => hits(&[(0.0, 392.0, Hollow), (0.13, 523.3, Hollow)]),
        // Marimba bars up a C major arpeggio: done, resolved.
        Finished => hits(&[(0.0, 1046.5, Bar), (0.05, 1318.5, Bar), (0.1, 1568.0, Bar), (0.15, 2093.0, Bar)]),
        // Marimba bars down a minor triad, unhurried.
        Failed => hits(&[(0.0, 784.0, Bar), (0.1, 622.3, Bar), (0.2, 523.3, Bar)]),
        // A clock's tick-tock in wood; a minute out, twice.
        MeetingSoon => hits(&[(0.0, 1568.0, Wood), (0.16, 1174.7, Wood)]),
        MeetingNow => hits(&[(0.0, 1568.0, Wood), (0.16, 1174.7, Wood), (0.32, 1568.0, Wood), (0.48, 1174.7, Wood)]),
        // Two glassy tines, high: a little sparkle.
        UpdateReady => hits(&[(0.0, 2093.0, Glass), (0.08, 2637.0, Glass)]),
        // A block set down: a thud with a wooden knock on top.
        Committed => hits(&[(0.0, 196.0, Hollow), (0.0, 1174.7, Wood)]),
        // Three wood blocks climbing fast: off it goes.
        Pushed => hits(&[(0.0, 880.0, Wood), (0.045, 1318.5, Wood), (0.09, 1975.5, Wood)]),
        // The tick on a little kick: a low sine dropping as it fades, for weight.
        Sent => {
            let mut v_ = hits(&[(0.0, 1900.0, Tick)]);
            v_.push(Voice { attack: 0.001, f1: 110.0, ..v(0.0, 160.0, 0.07, 45.0, 0.32) });
            v_
        }
        // A quick wooden up-tap for yes, a hollow knock for no.
        Approve => hits(&[(0.0, 1568.0, Wood), (0.035, 2093.0, Wood)]),
        Deny => hits(&[(0.0, 330.0, Hollow)]),
        // The smallest pip.
        Copy => hits(&[(0.0, 3136.0, Tick)]),
        // Two dead thuds, low and level: nuh-uh.
        Error => hits(&[(0.0, 233.1, Hollow), (0.1, 233.1, Hollow)]),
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
