//! Settings › Master › Voice: Caramel-2 (installed or not, installing it), whether typed prompts
//! are spoken too, the voice, its tone and volume; and talking: Hex, microphone access and which
//! microphone the talk key records.

use rune::{El, MicPermission, Recorder, Tx, col};
use rune_kit::{Field, Kit, Progress, SegmentedControl, Select, Slider};

use super::install::{self, Install};
use super::{Status, listen};
use crate::State;
use crate::setup::{error, left, note, setting_switch};
use crate::view::button;

/// Caramel-2's tones (`caramel.py`'s `STYLES`).
pub const TONES: [&str; 6] = ["normal", "thinking", "happy", "excited", "serious", "shout"];
const VOICES: [(&str, &str); 2] = [("Male", "caramel-2-male"), ("Female", "caramel-2-female")];
const TONE_MENU: &str = "voice-tone";
const INPUT_MENU: &str = "voice-input";
const DEFAULT_INPUT: &str = "System default";

/// Hex on this Mac.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hex {
    Missing,
    Stopped,
    Running,
}

/// What the section shows, read when the Master page opens (`State::refresh_voice_setup`).
#[derive(Default)]
pub struct Setup {
    pub caramel: bool,
    pub hex: Option<Hex>,
    pub mic: Option<MicPermission>,
    /// Microphones: id and name, the system default first.
    pub inputs: Vec<(String, String)>,
    pub install: Option<Install>,
    /// The install's step, and the download's share done.
    pub step: Option<(String, Option<f32>)>,
    pub install_error: Option<String>,
}

impl State {
    /// Reads what the section shows: Caramel-2, Hex, microphone access and the microphones.
    pub(crate) fn refresh_voice_setup(&mut self) {
        let setup = &mut self.voice.setup;
        setup.caramel = install::installed(&self.settings.voice.caramel_dir());
        if !crate::live() {
            return;
        }
        let support = listen::hex_support();
        setup.hex = Some(if hex_client::discovery(&support).exists() {
            Hex::Running
        } else if std::path::Path::new("/Applications/Hex.app").exists() || crate::sources::shell_env::home().join("Applications/Hex.app").exists() {
            Hex::Stopped
        } else {
            Hex::Missing
        });
        setup.mic = Some(Recorder::permission());
        setup.inputs = rune::list_audio_input_devices().iter().map(|d| (d.id().to_owned(), d.name().to_owned())).collect();
    }

    fn install_caramel(&mut self) {
        let Some(wake) = self.agents.live.waker.clone() else { return };
        let setup = &mut self.voice.setup;
        setup.install_error = None;
        setup.step = Some(("Starting".into(), None));
        setup.install = Some(Install::start(self.settings.voice.caramel_dir(), wake));
    }

    /// The install's news. Whether anything shown changed.
    pub(crate) fn poll_caramel_install(&mut self) -> bool {
        let Some(i) = &self.voice.setup.install else { return false };
        let news: Vec<install::Progress> = i.progress.try_iter().collect();
        let changed = !news.is_empty();
        for p in news {
            match p {
                install::Progress::Step(step) => self.voice.setup.step = Some((step.into(), None)),
                install::Progress::Downloading(share) => {
                    if let Some((_, s)) = &mut self.voice.setup.step {
                        *s = Some(share);
                    }
                }
                install::Progress::Done(result) => {
                    let setup = &mut self.voice.setup;
                    setup.install = None;
                    setup.step = None;
                    match result {
                        Ok(()) => {
                            // A voice that failed for want of Caramel-2 starts again.
                            if matches!(self.voice.status, Status::Failed(_)) {
                                self.voice.started = None;
                                self.voice.status = Status::Off;
                            }
                            self.refresh_voice_setup();
                            self.toast_succeed("Caramel-2 is installed", "The master can speak its replies");
                        }
                        Err(e) => {
                            self.voice.setup.install_error = Some(e.clone());
                            self.toast_fail("Caramel-2 didn't install", e);
                        }
                    }
                }
            }
        }
        changed
    }
}

fn toggle_menu(s: &mut State, key: &str) {
    s.form.open = if s.form.open.as_deref() == Some(key) { None } else { Some(key.to_owned()) };
}

/// The Voice section of Settings › Master.
pub fn section(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let setup = &s.voice.setup;
    let v = &s.settings.voice;
    let state = match (&setup.step, setup.caramel, &s.voice.status) {
        (Some(_), ..) => ("Installing".to_owned(), k.c.text_muted),
        (_, false, _) => ("Not installed".to_owned(), crate::view::red(k)),
        (_, true, Status::Ready) => ("Loaded".to_owned(), crate::view::green(k)),
        (_, true, Status::Loading) => ("Loading".to_owned(), k.c.text_muted),
        (_, true, Status::Failed(_)) => ("Stopped".to_owned(), crate::view::red(k)),
        (_, true, Status::Off) => ("Installed".to_owned(), k.c.text_faint),
    };
    let mut sec = crate::setup::section("setup-voice", "Voice", Some(state), k).child(note(
        "Hold ⇧⌘M anywhere in Junction to talk to the master: Hex writes down what you say, and the master answers aloud in Caramel-2's voice.",
        k,
    ));
    sec = sec.child(caramel(s, k));
    if !setup.caramel {
        return sec.child(talking(s, k, layer));
    }
    if let Status::Failed(why) = &s.voice.status {
        sec = sec.child(error(why.clone(), k));
    }
    let switch = setting_switch(v.on, "Speak replies to typed prompts too", "voice-on", k, |s: &mut State| s.update_settings(|st| st.voice.on = !st.voice.on));
    let voice = SegmentedControl::new(&VOICES.map(|(l, _)| l), VOICES.iter().position(|(_, id)| *id == v.speaker))
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.update_settings(|st| st.voice.speaker = VOICES[i].1.to_owned()))
        .build(k)
        .key("voice-speaker");
    let labels: Vec<String> = TONES.iter().map(|t| capitalise(t)).collect();
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let current = capitalise(&v.tone);
    let tone = Select::new(TONE_MENU, &labels)
        .current(Some(current.as_str()))
        .open(s.form.open.as_deref() == Some(TONE_MENU))
        .on_toggle(|s: &mut State| toggle_menu(s, TONE_MENU))
        .on_close(|s: &mut State| s.form.open = None)
        .on_choose(|s: &mut State, label: &str, _: &mut Tx| {
            let tone = label.to_lowercase();
            s.form.open = None;
            s.update_settings(|st| st.voice.tone = tone);
        })
        .build(k, layer);
    let volume = Slider::new("voice-volume", v.volume)
        .label("Volume")
        .value_text(format!("{:.0}%", v.volume * 100.0))
        .step(0.05)
        .on_change(|s: &mut State, vol, done| {
            s.settings.voice.volume = vol;
            if done {
                s.save_settings();
            }
        })
        .build(k);
    sec.child(switch)
        .child(note("Prompts spoken with ⇧⌘M are always answered aloud.", k))
        .child(Field::new().label("Voice").control(left(voice)).build(k))
        .child(Field::new().label("Tone").control(tone).suffix("Serious reads the text most faithfully.").build(k))
        .child(volume)
        .child(talking(s, k, layer))
}

/// Caramel-2: where it is, or installing it.
fn caramel(s: &State, k: &Kit) -> El {
    let setup = &s.voice.setup;
    let dir = s.settings.voice.caramel_dir();
    let mut out = col().key("voice-caramel").w_full().gap(10.0);
    if let Some((step, share)) = &setup.step {
        let bar = Progress::new(*share).label(step.clone());
        let bar = if share.is_some() { bar.show_value() } else { bar };
        return out.child(bar.build(k)).child(note(format!("Into {}. Output in {}.", tilde(&dir), tilde(&install::log_path())), k));
    }
    if setup.caramel {
        return out.child(note(format!("Caramel-2 at {}", tilde(&dir)), k));
    }
    if let Some(e) = &setup.install_error {
        out = out.child(error(e.clone(), k));
    }
    let label = if setup.install_error.is_some() { "Try again" } else { "Install Caramel-2" };
    out.child(note(
        format!("Caramel-2 speaks the master's replies on this Mac. Junction installs it into {}: about 2.5 GB, for Apple silicon. It uses uv for Python, installing it first if it's missing.", tilde(&dir)),
        k,
    ))
    .child(left(button(label).on_press(|s: &mut State| s.install_caramel()).build(k).key("voice-install")))
}

/// Talking: Hex, microphone access, and the microphone.
fn talking(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let setup = &s.voice.setup;
    let mut out = col().key("voice-talking").w_full().gap(10.0);
    let hex = match setup.hex {
        None => None,
        Some(Hex::Running) => Some(("Hex is running: it writes down what you say.", None)),
        Some(Hex::Stopped) => Some(("Hex isn't running. Junction opens it on the first ⇧⌘M.", Some(("Open Hex", false)))),
        Some(Hex::Missing) => Some(("Talking needs Hex, which writes down what you say on this Mac.", Some(("Get Hex", true)))),
    };
    if let Some((msg, action)) = hex {
        let mut line = rune::row().w_full().gap(10.0).center_y().child(rune::el().grow(1.0).shrink().w(0.0).child(note(msg, k)));
        if let Some((label, download)) = action {
            line = line.child(
                button(label)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        if download {
                            let _ = tx.open_url(hex_client::DOWNLOAD);
                        } else if let Err(e) = hex_client::launch(&listen::hex_support(), true) {
                            s.toast_fail("Hex", e);
                        }
                    })
                    .build(k)
                    .key("voice-hex"),
            );
        }
        out = out.child(line);
    }
    let mic = match setup.mic {
        Some(MicPermission::Denied) => Some(("Junction can't use the microphone.", true)),
        Some(MicPermission::Restricted) => Some(("This Mac doesn't allow recording.", false)),
        Some(MicPermission::Undetermined) => Some(("macOS asks for the microphone on the first ⇧⌘M.", false)),
        _ => None,
    };
    if let Some((msg, fix)) = mic {
        let mut line = rune::row().w_full().gap(10.0).center_y().child(rune::el().grow(1.0).shrink().w(0.0).child(note(msg, k)));
        if fix {
            line = line.child(button("Microphone settings").on_press(|_: &mut State| hex_client::open_mic_settings()).build(k).key("voice-mic-settings"));
        }
        out = out.child(line);
    }
    if !setup.inputs.is_empty() {
        // The system default is listed first.
        let default = format!("{DEFAULT_INPUT} ({})", setup.inputs[0].1);
        let mut labels = vec![default.clone()];
        labels.extend(setup.inputs.iter().map(|(_, n)| n.clone()));
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let current = match &s.settings.voice.input {
            None => default.clone(),
            Some(id) => setup.inputs.iter().find(|(i, _)| i == id).map_or_else(|| default.clone(), |(_, n)| n.clone()),
        };
        let inputs = setup.inputs.clone();
        let picker = Select::new(INPUT_MENU, &refs)
            .current(Some(current.as_str()))
            .open(s.form.open.as_deref() == Some(INPUT_MENU))
            .on_toggle(|s: &mut State| toggle_menu(s, INPUT_MENU))
            .on_close(|s: &mut State| s.form.open = None)
            .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                let id = inputs.iter().find(|(_, n)| n == label).map(|(i, _)| i.clone());
                s.form.open = None;
                s.update_settings(|st| st.voice.input = id);
            })
            .build(k, layer);
        out = out.child(
            Field::new()
                .label("Microphone")
                .control(picker)
                .suffix("Bluetooth headphones drop to call quality while their microphone is open: the Mac's own keeps them at full quality.")
                .build(k),
        );
    }
    out
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// `path` with the home folder as `~`.
fn tilde(path: &std::path::Path) -> String {
    let home = crate::sources::shell_env::home();
    path.strip_prefix(&home).map_or_else(|_| path.display().to_string(), |p| format!("~/{}", p.display()))
}
