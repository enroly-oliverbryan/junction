//! The master's voice: its replies to voice prompts spoken in Caramel-2's voice as they stream.
//!
//! - `spoken.rs`: a reply's streamed text split into sentences and cleaned to be read aloud.
//! - `speaker.rs`: Caramel-2 kept loaded in a Python process of its own, its audio played
//!   through Rune's `AudioOutput`.
//!
//! A voice prompt goes to the master with [`TAG`] ahead of its text (`prompt.md` asks for a
//! short spoken reply to those), and the live thread is told to speak the master's reply text
//! until its run ends (`LiveCommand::Speak`); its sentences come back as `LiveEvent::Spoken`
//! and go to the speaker. While voice is on, Caramel-2 stays loaded, so the first sentence is
//! heard about a tenth of a second after the master writes it.

pub mod speaker;
pub mod spoken;

use std::path::PathBuf;

use rune::{El, Icon, Tx, icon, row, text};
use session_view::palette::Pal;
use serde::{Deserialize, Serialize};
use speaker::{Cmd, Config, Event, Speaker};

use crate::State;
use crate::sources::opencode_live::LiveCommand;

/// What a voice prompt's text starts with, for the master's model (not shown in the chat).
pub const TAG: &str = "[voice]";

/// The voice's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceSettings {
    /// Caramel-2 stays loaded, and prompts typed to the master are voice prompts too.
    pub on: bool,
    /// Caramel-2's folder. None: `~/.local/share/caramel-2`, where the demo and explainer
    /// skills install it.
    pub caramel: Option<PathBuf>,
    /// `caramel-2-male` or `caramel-2-female`.
    pub speaker: String,
    /// Caramel-2's tone. `serious` adds the fewest words that aren't in the text.
    pub tone: String,
    /// 0..=1.
    pub volume: f32,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        VoiceSettings { on: false, caramel: None, speaker: "caramel-2-male".into(), tone: "serious".into(), volume: 0.8 }
    }
}

impl VoiceSettings {
    pub fn caramel_dir(&self) -> PathBuf {
        self.caramel.clone().unwrap_or_else(|| crate::sources::shell_env::home().join(".local/share/caramel-2"))
    }

    fn config(&self) -> Config {
        Config { caramel: self.caramel_dir(), voice: self.speaker.clone(), tone: self.tone.clone(), volume: self.volume }
    }
}

/// Where the voice is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Off,
    /// Caramel-2 is loading.
    Loading,
    Ready,
    /// It couldn't start, or stopped: not tried again until its settings change or voice is
    /// turned off and on.
    Failed(String),
}

/// The voice's side of the UI state.
#[derive(Default)]
pub struct Voice {
    speaker: Option<Speaker>,
    /// What the speaker was started with: a failure isn't retried with the same.
    started: Option<Config>,
    pub status: Status,
    /// Audio is playing or on its way.
    pub speaking: bool,
    /// The session whose reply is being spoken.
    session: Option<String>,
}

/// A speaker with sound waves: the composer's voice toggle.
static SPEAKER: Icon = Icon {
    name: "junction-voice",
    view: 16.0,
    body: r#"<path d="M2.5 6.2H5L8.2 3.4V12.6L5 9.8H2.5V6.2Z" stroke="currentColor" stroke-width="1.3" stroke-linejoin="round" fill="none"/><path d="M10.4 5.8C11.1 6.4 11.5 7.2 11.5 8C11.5 8.8 11.1 9.6 10.4 10.2M12.2 4C13.4 5 14 6.4 14 8C14 9.6 13.4 11 12.2 12" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// A square: stop speaking.
static STOP: Icon = Icon {
    name: "junction-voice-stop",
    view: 16.0,
    body: r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor"/>"#,
};

impl State {
    /// Whether Caramel-2 should be loaded: voice on, for a master that's on, in a windowed run.
    fn voice_wanted(&self) -> bool {
        self.settings.voice.on && self.settings.master && crate::live()
    }

    /// Starts or stops the speaker to match the settings, and passes changes to one running.
    /// Cheap: called from `poll`.
    pub(crate) fn sync_voice(&mut self) {
        if !self.voice_wanted() {
            if self.voice.started.is_some() {
                self.voice_stop();
                self.voice = Voice::default();
            }
            return;
        }
        let config = self.settings.voice.config();
        let Some(started) = self.voice.started.clone() else {
            return self.start_voice(config);
        };
        if started.caramel != config.caramel {
            return self.start_voice(config);
        }
        if let Some(sp) = &self.voice.speaker {
            if started.volume != config.volume {
                sp.send(Cmd::Volume(config.volume));
            }
            if (&started.voice, &started.tone) != (&config.voice, &config.tone) {
                sp.send(Cmd::Voice { voice: config.voice.clone(), tone: config.tone.clone() });
            }
        }
        self.voice.started = Some(config);
    }

    fn start_voice(&mut self, config: Config) {
        let Some(wake) = self.agents.live.waker.clone() else { return };
        self.voice.speaker = Some(Speaker::spawn(config.clone(), wake));
        self.voice.started = Some(config);
        self.voice.status = Status::Loading;
        self.voice.speaking = false;
    }

    /// The speaker's news. Whether anything shown changed.
    pub(crate) fn poll_voice(&mut self) -> bool {
        let Some(sp) = &self.voice.speaker else { return false };
        let events: Vec<Event> = sp.events.try_iter().collect();
        let changed = !events.is_empty();
        for e in events {
            match e {
                Event::Ready => self.voice.status = Status::Ready,
                Event::Speaking(on) => self.voice.speaking = on,
                Event::Failed(why) => {
                    self.voice.speaker = None;
                    self.voice.speaking = false;
                    self.voice.session = None;
                    self.voice.status = Status::Failed(why.clone());
                    self.toast_fail("The master's voice stopped", why);
                }
            }
        }
        changed
    }

    /// Whether a prompt to `session` now is a voice prompt.
    pub(crate) fn voice_prompt(&self, session: &str) -> bool {
        self.voice_wanted() && self.is_master(session) && !matches!(self.voice.status, Status::Failed(_))
    }

    /// A voice prompt is going to `session`: what's being said stops, and its reply is spoken.
    pub(crate) fn voice_turn(&mut self, session: &str) {
        self.voice_stop();
        self.voice.session = Some(session.to_owned());
        self.live(LiveCommand::Speak(Some(session.to_owned())));
    }

    /// Stops speaking, and the reply under way isn't spoken further.
    pub(crate) fn voice_stop(&mut self) {
        if let Some(sp) = &self.voice.speaker {
            sp.send(Cmd::Stop);
        }
        if self.voice.session.take().is_some() {
            self.live(LiveCommand::Speak(None));
        }
    }

    /// A sentence of the reply being spoken (`LiveEvent::Spoken`).
    pub(crate) fn voice_spoken(&mut self, session: &str, text: String) {
        if self.voice.session.as_deref() == Some(session)
            && let Some(sp) = &self.voice.speaker
        {
            sp.send(Cmd::Say(text));
        }
    }

    fn toggle_voice(&mut self) {
        self.settings.voice.on = !self.settings.voice.on;
        self.save_settings();
        self.sync_voice();
    }
}

/// The master's composer's voice toggle: a speaker, lit with its state while voice is on; a
/// press while it speaks stops it.
pub fn toggle(s: &State, p: &Pal) -> Option<El> {
    let focused = s.agents.live.focused.as_deref()?;
    if !s.is_master(focused) || !s.settings.master {
        return None;
    }
    let on = s.settings.voice.on;
    let (glyph, label, help) = match (&s.voice.status, s.voice.speaking) {
        (_, true) => (&STOP, "Speaking", "Stop speaking"),
        (Status::Loading, _) => (&SPEAKER, "Voice…", "Caramel-2 is loading. Press to turn voice off"),
        (Status::Failed(_), _) => (&SPEAKER, "Voice failed", "Caramel-2 stopped. Press to turn voice off"),
        _ if on => (&SPEAKER, "Voice", "The master speaks its replies. Press to turn off"),
        _ => (&SPEAKER, "", "Speak the master's replies"),
    };
    let speaking = s.voice.speaking;
    let mut b = row()
        .key("voice-toggle")
        .role("button")
        .label(if on { format!("Voice: {}", if label.is_empty() { "on" } else { label }) } else { "Voice: off".to_owned() })
        .help(help)
        .h(28.0)
        .px(if on { 8.0 } else { 6.0 })
        .gap(5.0)
        .center_y()
        .radius(6.0)
        .hover(p.hover)
        .press(p.pressed)
        .child(icon(glyph, 15.0).color(if on { p.text } else { p.icon_muted }))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if speaking {
                s.voice_stop();
            } else {
                s.toggle_voice();
            }
            tx.instant();
        });
    if on {
        b = b.child(text(label).font(session_view::style::UI).color(p.text));
    }
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_master_takes_voice_prompts_while_voice_is_on() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        let master = s.master_session().map(|m| m.id.clone()).unwrap();
        // Headless runs never load Caramel-2.
        s.settings.voice.on = true;
        assert!(!s.voice_prompt(&master));
        let p = crate::chat::palette(&crate::theme::kit(&s.settings.look()));
        assert!(toggle(&s, &p).is_some(), "the master's chat shows the toggle");
    }
}
