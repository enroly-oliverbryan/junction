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

pub mod install;
pub mod listen;
pub mod prepare;
pub mod settings;
pub mod speaker;
pub mod spoken;

use std::path::PathBuf;
use std::time::Instant;

use listen::{Heard, Take};
use rune::{El, Icon, KeyEvent, Tx, icon, row, text};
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
    /// The microphone the talk key records (`AudioInputDevice::id`). None: the system default.
    pub input: Option<String>,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        VoiceSettings { on: false, caramel: None, speaker: "caramel-2-male".into(), tone: "serious".into(), volume: 0.8, input: None }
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
    /// The talk key was used this run: Caramel-2 stays loaded for its replies, whatever the
    /// toggle says.
    talked: bool,
    /// The take under way.
    pub talk: Option<Talk>,
    /// The next send is the take's words: a voice prompt.
    spoken: bool,
    /// Settings › Master › Voice (`settings.rs`).
    pub setup: settings::Setup,
}

/// A take of the talk key (⇧⌘M): a hold talks until the key comes up, a tap until the next press.
pub struct Talk {
    take: Take,
    pressed: Instant,
    /// The key that started it, to match its release.
    physical: Option<rune::PhysicalKeyCode>,
    /// The composer's draft before it: the words go after it.
    draft: String,
    /// Hex is listening (the microphone is open).
    pub listening: bool,
    /// The key came up or was pressed again: the words are on their way.
    pub finishing: bool,
    /// The words last sent to the master as a draft (`prepare.rs`).
    drafted: String,
}

impl Talk {
    fn new(take: Take, physical: Option<rune::PhysicalKeyCode>, draft: String) -> Talk {
        Talk { take, pressed: Instant::now(), physical, draft, listening: false, finishing: false, drafted: String::new() }
    }
}

/// While a take is under way the master's acting tools wait (`prepare::refused`).
impl Drop for Talk {
    fn drop(&mut self) {
        prepare::set_talking(false);
    }
}

/// A press held longer than this is push-to-talk: the take ends when the key comes up. Shorter is
/// a tap, and the next press ends it. As OpenCode Desktop's dictation.
const HOLD: f64 = 0.3;

/// The talk key: ⇧⌘M.
fn is_talk_key(ev: &KeyEvent) -> bool {
    ev.is_command('m') && ev.mods.shift
}

/// A microphone: the toggle while listening.
static MIC: Icon = Icon {
    name: "junction-voice-mic",
    view: 16.0,
    body: r#"<rect x="5.8" y="1.8" width="4.4" height="8" rx="2.2" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M3.6 7.6C3.6 10 5.6 12 8 12C10.4 12 12.4 10 12.4 7.6M8 12V14.2" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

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
        (self.settings.voice.on || self.voice.talked) && self.settings.master && crate::live()
    }

    /// Starts or stops the speaker to match the settings, and passes changes to one running.
    /// Cheap: called from `poll`.
    pub(crate) fn sync_voice(&mut self) {
        if !self.voice_wanted() {
            if self.voice.started.is_some() {
                self.voice_stop();
                let setup = std::mem::take(&mut self.voice.setup);
                self.voice = Voice { setup, ..Voice::default() };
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

    /// Whether a prompt to `session` now is a voice prompt: the talk key's words, or anything
    /// typed while the toggle is on.
    pub(crate) fn voice_prompt(&mut self, session: &str) -> bool {
        let spoken = std::mem::take(&mut self.voice.spoken);
        self.is_master(session) && !matches!(self.voice.status, Status::Failed(_)) && (spoken || (self.settings.voice.on && self.voice_wanted()))
    }

    /// The talk key and Escape while a take is under way. Whether it took the key.
    pub(crate) fn talk_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == rune::Key::Escape && self.voice.talk.is_some() {
            self.end_talk(true);
            return true;
        }
        if !is_talk_key(ev) {
            return false;
        }
        if tx.key_repeat() {
            return true;
        }
        match &mut self.voice.talk {
            // A tap's second press finishes it.
            Some(t) if !t.finishing => {
                t.finishing = true;
                t.take.send(listen::Cmd::Finish);
            }
            Some(_) => {}
            None => self.start_talk(tx),
        }
        tx.instant();
        true
    }

    /// The talk key coming up: a hold finishes.
    pub(crate) fn talk_key_up(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(t) = &mut self.voice.talk else { return false };
        let same = match (t.physical, tx.physical_key()) {
            (Some(down), Some(up)) => down == up,
            _ => matches!(&ev.key, rune::Key::Command(c) if c.eq_ignore_ascii_case(&'m')) || matches!(&ev.key, rune::Key::Text(s) if s.eq_ignore_ascii_case("m")),
        };
        if !same || t.finishing || t.pressed.elapsed().as_secs_f64() < HOLD {
            return false;
        }
        t.finishing = true;
        t.take.send(listen::Cmd::Finish);
        tx.instant();
        true
    }

    /// The window lost focus: a hold's key-up may never come, so it finishes.
    pub(crate) fn talk_unfocused(&mut self) {
        if let Some(t) = self.voice.talk.as_mut().filter(|t| !t.finishing && t.pressed.elapsed().as_secs_f64() >= HOLD) {
            t.finishing = true;
            t.take.send(listen::Cmd::Finish);
        }
    }

    fn start_talk(&mut self, tx: &mut Tx) {
        if !self.settings.master || !self.settings.opencode || self.master_session().is_none() {
            self.toast_fail("Talk to the master", "Turn the master on in Settings › Master first");
            return;
        }
        let Some(wake) = self.agents.live.waker.clone() else { return };
        self.open_master();
        self.sync_agent_focus();
        // What's being said stops: the take is the next thing it hears.
        self.voice_stop();
        self.voice.talked = true;
        self.sync_voice();
        let draft = self.agents.live.composer.text.trim_end().to_owned();
        let take = if crate::live() {
            // The master gets the board now, to answer from without a tool call (`prepare.rs`).
            if let Some(master) = self.master_session().map(|m| m.id.clone()) {
                prepare::set_talking(true);
                self.live(LiveCommand::VoiceBoard(master));
            }
            Take::start(wake, self.settings.voice.input.clone())
        } else {
            Take::dormant()
        };
        self.voice.talk = Some(Talk::new(take, tx.physical_key(), draft));
    }

    /// A take under way with `words` heard so far, for scenes.
    pub(crate) fn talk_fixture(&mut self, words: &str) {
        let draft = self.agents.live.composer.text.trim_end().to_owned();
        let mut talk = Talk::new(Take::dormant(), None, draft.clone());
        talk.listening = true;
        self.voice.talk = Some(talk);
        self.set_composer(&if draft.is_empty() { words.to_owned() } else { format!("{draft} {words}") });
    }

    /// Ends the take: cancelled, or done with its words (sent by `poll_talk`).
    fn end_talk(&mut self, cancel: bool) {
        if let Some(t) = self.voice.talk.take()
            && cancel
        {
            self.set_composer(&t.draft);
        }
    }

    /// The draft, then the words.
    fn set_composer(&mut self, text: &str) {
        let c = &mut self.agents.live.composer;
        let focused = c.focused;
        *c = rune::TextEdit::new(text);
        c.focused = focused;
        c.set_caret(text.len());
    }

    /// What the take heard: the words so far go in the composer after the draft, and all of them
    /// go to the master as a voice prompt. Whether anything shown changed.
    pub(crate) fn poll_talk(&mut self, tx: &mut Tx) -> bool {
        let Some(t) = &self.voice.talk else { return false };
        let heard: Vec<Heard> = t.take.heard.try_iter().collect();
        let changed = !heard.is_empty();
        for h in heard {
            let Some(t) = &mut self.voice.talk else { break };
            let draft = t.draft.clone();
            let with = |words: &str| if draft.is_empty() { words.to_owned() } else { format!("{draft} {words}") };
            match h {
                Heard::Listening => t.listening = true,
                Heard::Partial(words) => {
                    if !words.is_empty() {
                        self.set_composer(&with(&words));
                    }
                }
                // At a pause the master reads what it'll need while the user goes on (`prepare.rs`).
                Heard::Pause(words) => {
                    let words = with(&words);
                    let draft = prepare::worth_a_draft(&words, &t.drafted).then(|| words.clone());
                    if let Some(d) = draft {
                        t.drafted = d.clone();
                        if let Some(session) = self.master_session().map(|m| m.id.clone()) {
                            self.live(LiveCommand::VoiceDraft { session, words: d });
                        }
                    }
                    self.set_composer(&words);
                }
                Heard::Words(words) => {
                    self.voice.talk = None;
                    if words.is_empty() {
                        self.set_composer(&draft);
                        self.toast_fail("Talk to the master", "Hex heard nothing");
                        continue;
                    }
                    self.set_composer(&with(&words));
                    if self.agents.live.focused.as_deref().is_some_and(|f| self.is_master(f)) {
                        self.voice.spoken = true;
                        session_view::composer::ComposerHost::composer_send(self, tx);
                        self.voice.spoken = false;
                    }
                }
                Heard::Failed(why) => {
                    self.voice.talk = None;
                    self.set_composer(&draft);
                    self.toast_fail("Talk to the master", why);
                }
            }
        }
        changed
    }

    /// A voice prompt is going to `session`: what's being said stops, and its reply is spoken.
    pub(crate) fn voice_turn(&mut self, session: &str, prompt: &str) {
        self.voice_stop();
        self.voice.session = Some(session.to_owned());
        self.live(LiveCommand::Speak(Some(crate::sources::opencode_live::SpeakFor { session: session.to_owned(), prompt: prompt.to_owned() })));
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
    let talk = s.voice.talk.as_ref().map(|t| (t.listening, t.finishing));
    let on = s.settings.voice.on || talk.is_some();
    let (glyph, label, help) = match (&s.voice.status, s.voice.speaking) {
        _ if talk.is_some() => match talk {
            Some((_, true)) => (&MIC, "Transcribing…", "Hex is writing it down"),
            Some((true, _)) => (&MIC, "Listening", "Release ⇧⌘M, or press here, to send"),
            _ => (&MIC, "Starting…", "Opening the microphone"),
        },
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
            if let Some(t) = s.voice.talk.as_mut().filter(|t| !t.finishing) {
                t.finishing = true;
                t.take.send(listen::Cmd::Finish);
            } else if speaking {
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

    fn talk_key() -> KeyEvent {
        KeyEvent { key: rune::Key::Command('m'), mods: rune::Mods { cmd: true, shift: true, ..Default::default() } }
    }

    #[test]
    fn escape_cancels_a_take_and_puts_the_draft_back() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        s.agents.live.waker = Some(std::sync::Arc::new(|| {}));
        s.agents.live.composer = rune::TextEdit::new("About LUM-880:");
        let mut tx = Tx::default();
        assert!(s.talk_key(&talk_key(), &mut tx));
        assert!(s.voice.talk.is_some());
        assert!(s.talk_key(&KeyEvent { key: rune::Key::Escape, mods: Default::default() }, &mut tx));
        assert!(s.voice.talk.is_none());
        assert_eq!(s.agents.live.composer.text, "About LUM-880:");
    }

    #[test]
    fn a_tap_listens_until_the_next_press() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        s.agents.live.waker = Some(std::sync::Arc::new(|| {}));
        let mut tx = Tx::default();
        s.talk_key(&talk_key(), &mut tx);
        assert!(!s.talk_key_up(&talk_key(), &mut tx), "a quick release is a tap");
        assert!(!s.voice.talk.as_ref().unwrap().finishing);
        s.talk_key(&talk_key(), &mut tx);
        assert!(s.voice.talk.as_ref().unwrap().finishing, "the second press finishes");
    }

    #[test]
    fn pauses_send_the_master_drafts_with_new_words() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        let master = s.master_session().map(|m| m.id.clone()).unwrap();
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        s.link = Some(crate::sync::Link { commands, events: std::sync::mpsc::channel().1 });
        let (take, heard) = listen::Take::fake();
        s.voice.talk = Some(Talk::new(take, None, String::new()));
        let mut drafts = || {
            std::iter::from_fn(|| rx.try_recv().ok())
                .filter_map(|c| match c {
                    crate::sync::Command::Live(LiveCommand::VoiceDraft { session, words }) => Some((session, words)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for pause in ["What did the export session", "What did the export session get", "What did the export session get stuck on?"] {
            heard.send(Heard::Pause(pause.into())).unwrap();
        }
        s.poll_talk(&mut Tx::default());
        let sent = drafts();
        assert_eq!(sent, vec![(master.clone(), "What did the export session".to_owned()), (master, "What did the export session get stuck on?".to_owned())]);
        assert_eq!(s.agents.live.composer.text, "What did the export session get stuck on?");
    }

    #[test]
    fn the_words_go_to_the_master_as_a_voice_prompt() {
        let mut s = crate::init();
        crate::scene_master_chat(&mut s);
        let master = s.master_session().map(|m| m.id.clone()).unwrap();
        let (take, heard) = listen::Take::fake();
        let mut talk = Talk::new(take, None, String::new());
        talk.finishing = true;
        s.voice.talk = Some(talk);
        let before = s.agents.live.transcript.as_ref().map_or(0, |t| t.messages.len());
        heard.send(Heard::Partial("Anything new on".into())).unwrap();
        s.poll_talk(&mut Tx::default());
        assert_eq!(s.agents.live.composer.text, "Anything new on");
        heard.send(Heard::Words("Anything new on LUM-880?".into())).unwrap();
        s.poll_talk(&mut Tx::default());
        assert!(s.voice.talk.is_none());
        let t = s.agents.live.transcript.as_ref().unwrap();
        assert_eq!(t.session, master);
        assert_eq!(t.messages.len(), before + 1, "sent");
        assert!(s.agents.live.composer.text.is_empty());
        assert!(!s.voice.spoken, "only that send was a voice prompt");
    }
}
