//! "Ba dink!": a two-note chime played when something new lands in Needs me (a pull request
//! reason or a session waiting on me), Settings › Customisation › Notifications' switch.
//!
//! Each poll takes the Needs me column's needs as ids and chimes for one that wasn't there the
//! poll before. The first look after launch only takes stock, and a session counts only once its
//! live state was known the poll before, so launching (or the live thread catching up) is quiet.
//! A session whose chat is open doesn't chime: it's in front of me.
//!
//! The sound is synthesised here into a WAV in the temp folder and played with `afplay`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use crate::State;
use crate::model::{Column, Need, board};

/// What Needs me held at the last poll.
#[derive(Default)]
pub struct Chime {
    /// None until the first look.
    needs: Option<HashSet<String>>,
    /// Sessions whose live state was known.
    sessions: HashSet<String>,
}

/// A need's identity across polls: the same thing still needing me keeps its id.
fn need_id(n: &Need) -> String {
    match n {
        Need::Pr(pr, reason) => format!("pr:{}:{reason:?}", pr.id),
        Need::Session(s) => format!("session:{}", s.id),
    }
}

impl Chime {
    /// Takes in what Needs me holds now and says whether something new appeared. `quiet` are
    /// sessions that don't count (their chat is open).
    fn observe(&mut self, needs: Vec<(String, Option<String>)>, sessions: HashSet<String>, quiet: Option<&str>) -> bool {
        let ids: HashSet<String> = needs.iter().map(|(id, _)| id.clone()).collect();
        let new = match &self.needs {
            None => false,
            Some(before) => needs.iter().any(|(id, session)| {
                !before.contains(id)
                    && match session.as_deref() {
                        Some(s) => self.sessions.contains(s) && quiet != Some(s),
                        None => true,
                    }
            }),
        };
        self.needs = Some(ids);
        self.sessions = sessions;
        new
    }
}

/// Chimes when something new needs me. Runs every poll.
pub fn poll(s: &mut State) {
    let sessions = s.board_sessions();
    let columns = board(&s.tickets, &s.prs, &sessions, s.settings.show_others, &s.settings.columns);
    let needs = columns
        .iter()
        .filter(|(c, _)| *c == Column::NeedsMe)
        .flat_map(|(_, cards)| cards.iter().flat_map(|c| c.needs.iter()))
        .map(|n| {
            let session = match n {
                Need::Session(s) => Some(s.id.clone()),
                Need::Pr(..) => None,
            };
            (need_id(n), session)
        })
        .collect();
    let known = sessions.iter().map(|x| x.id.clone()).collect();
    let live = &s.agents.live;
    let quiet = live.chat.as_deref().filter(|_| live.pane.is_open());
    if s.chime.observe(needs, known, quiet) && s.settings.needs_me_sound && crate::live() {
        play();
    }
}

/// Plays the chime without waiting for it.
fn play() {
    let Some(path) = wav() else { return };
    std::thread::spawn(move || {
        if let Err(e) = std::process::Command::new("/usr/bin/afplay").arg(path).status() {
            crate::log::error(format_args!("playing the Needs me chime: {e}"));
        }
    });
}

/// The chime's file, written once per run.
fn wav() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join("junction-ba-dink.wav");
        match std::fs::write(&path, ba_dink()) {
            Ok(()) => Some(path),
            Err(e) => {
                crate::log::error(format_args!("writing the Needs me chime: {e}"));
                None
            }
        }
    })
    .as_ref()
}

const RATE: u32 = 44_100;

/// "Ba" (a short G5), then "dink!" (a ringing E6 a fifth and more above), as 16-bit mono WAV.
fn ba_dink() -> Vec<u8> {
    // (start s, frequency Hz, length s, decay per s, loudness)
    let notes = [(0.0, 784.0, 0.09, 30.0, 0.35), (0.11, 1318.5, 0.45, 9.0, 0.45)];
    let total = (0.6 * RATE as f32) as usize;
    let mut pcm = vec![0f32; total];
    for (start, f, len, decay, amp) in notes {
        let from = (start * RATE as f32) as usize;
        let n = (len * RATE as f32) as usize;
        for i in 0..n.min(total - from) {
            let t = i as f32 / RATE as f32;
            // A 4 ms attack so the onset doesn't click, then a bell-like decay.
            let env = (t / 0.004).min(1.0) * (-decay * t).exp() * (1.0 - i as f32 / n as f32).min(1.0);
            let w = std::f32::consts::TAU * f * t;
            pcm[from + i] += amp * env * (w.sin() + 0.25 * (2.0 * w).sin() + 0.08 * (3.0 * w).sin());
        }
    }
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

    fn needs(ids: &[(&str, Option<&str>)]) -> Vec<(String, Option<String>)> {
        ids.iter().map(|(i, s)| (i.to_string(), s.map(str::to_owned))).collect()
    }
    fn set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn chimes_for_new_needs_only() {
        let mut c = Chime::default();
        assert!(!c.observe(needs(&[("pr:1:CiFailing", None)]), set(&[]), None), "the first look takes stock");
        assert!(!c.observe(needs(&[("pr:1:CiFailing", None)]), set(&[]), None), "still there");
        assert!(c.observe(needs(&[("pr:1:CiFailing", None), ("pr:2:ReviewRequested", None)]), set(&[]), None));
        assert!(!c.observe(needs(&[("pr:2:ReviewRequested", None)]), set(&[]), None), "one going isn't new");
        assert!(c.observe(needs(&[("pr:1:CiFailing", None), ("pr:2:ReviewRequested", None)]), set(&[]), None), "back again is");
    }

    #[test]
    fn a_session_chimes_once_its_state_was_known_and_not_while_its_chat_is_open() {
        let mut c = Chime::default();
        c.observe(Vec::new(), set(&[]), None);
        assert!(!c.observe(needs(&[("session:a", Some("a"))]), set(&["a"]), None), "live state just arrived");
        c.observe(Vec::new(), set(&["a"]), None);
        assert!(!c.observe(needs(&[("session:a", Some("a"))]), set(&["a"]), Some("a")), "its chat is open");
        c.observe(Vec::new(), set(&["a"]), None);
        assert!(c.observe(needs(&[("session:a", Some("a"))]), set(&["a"]), None));
    }

    #[test]
    fn the_chime_is_a_wav() {
        let w = ba_dink();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        assert_eq!(w.len(), 44 + (0.6 * RATE as f32) as usize * 2);
    }
}
