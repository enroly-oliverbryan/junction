//! The speaker: Caramel-2 kept loaded in a Python process of its own
//! (`assets/voice/caramel_server.py`, run with Caramel-2's venv), and its audio played through
//! Rune's `AudioOutput` as it comes. One thread owns both; the UI sends it sentences and Stop,
//! and hears back whether the voice is ready and whether it's speaking.
//!
//! The process outlives nothing: it's killed when the speaker drops, and it quits by itself when
//! its stdin closes.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use rune::media::{AudioOutput, AudioOutputSpec, SampleFormat};
use serde_json::{Value, json};

/// The helper, compiled in and written beside Junction's other files when it differs.
const SERVER: &str = include_str!("../../assets/voice/caramel_server.py");
/// Caramel-2's rate.
const RATE: u32 = 48_000;
/// How often the thread looks at the output while it's speaking.
const TICK: Duration = Duration::from_millis(40);
/// Audio held back before playing from silence: Caramel-2 synthesises at about 0.4 times the
/// audio's length, but slower while the GPU is busy, and a stream started on its first 160 ms
/// runs dry mid-word, which crackles (more so over Bluetooth).
const PREROLL: usize = (RATE as usize) * 2 / 5;

/// What the speaker is to say and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    /// Caramel-2's folder (its `.venv` and `caramel.py`).
    pub caramel: PathBuf,
    /// `caramel-2-male` or `caramel-2-female`.
    pub voice: String,
    /// One of Caramel-2's tones: `serious`, `normal`, ...
    pub tone: String,
    /// 0..=1.
    pub volume: f32,
}

/// What the UI tells the speaker.
pub enum Cmd {
    /// A sentence to speak after the ones before it.
    Say(String),
    /// Stop speaking now and drop what's waiting.
    Stop,
    Volume(f32),
    /// Voice or tone changed: the next sentence takes them.
    Voice { voice: String, tone: String },
}

/// What the speaker tells the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The model loaded and compiled: sentences speak at once from now on.
    Ready,
    /// It couldn't start, or the process ended.
    Failed(String),
    /// Started or stopped speaking.
    Speaking(bool),
}

/// The speaker thread. Dropping it stops the thread and the process.
pub struct Speaker {
    tx: Sender<Msg>,
    pub events: Receiver<Event>,
}

impl Speaker {
    pub fn spawn(config: Config, wake: rune::Waker) -> Speaker {
        let (tx, rx) = mpsc::channel();
        let (ev_tx, events) = mpsc::channel();
        let emit = move |e: Event| {
            let _ = ev_tx.send(e);
            wake();
        };
        let own = tx.clone();
        let _ = std::thread::Builder::new().name("junction-voice".into()).spawn(move || run(config, own, rx, emit));
        Speaker { tx, events }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Quit);
    }
}

enum Msg {
    Cmd(Cmd),
    /// From the process's stdout.
    Out(Out),
    Quit,
}

/// One message from the process.
#[derive(Debug, PartialEq)]
enum Out {
    Ready,
    Audio { id: u64, samples: Vec<f32> },
    Done(u64),
    Error(String),
    /// Its stdout closed.
    Exited,
}

/// Where the helper is written.
fn server_path() -> PathBuf {
    crate::store::app_dir().join("voice/caramel_server.py")
}

/// Where the process's stderr goes.
pub fn log_path() -> PathBuf {
    crate::log::dir().join("voice.log")
}

/// Whether Caramel-2 is installed at `caramel`: its venv's Python and its model code.
pub fn installed(caramel: &Path) -> bool {
    super::install::installed(caramel)
}

fn start(caramel: &Path) -> Result<(Child, ChildStdin), String> {
    if !installed(caramel) {
        return Err(format!("Caramel-2 isn't installed at {}: install it in Settings › Master", caramel.display()));
    }
    let script = server_path();
    if std::fs::read_to_string(&script).ok().as_deref() != Some(SERVER) {
        if let Some(dir) = script.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        }
        std::fs::write(&script, SERVER).map_err(|e| format!("writing {}: {e}", script.display()))?;
    }
    let log = log_path();
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let stderr = std::fs::File::create(&log).map(Stdio::from).unwrap_or_else(|_| Stdio::null());
    let mut child = std::process::Command::new(caramel.join(".venv/bin/python"))
        .arg("-I")
        .arg(&script)
        .arg(caramel)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .map_err(|e| format!("starting Caramel-2: {e}"))?;
    let stdin = child.stdin.take().ok_or("Caramel-2 has no stdin")?;
    Ok((child, stdin))
}

/// Reads the process's messages until its stdout closes.
fn read_out(stdout: impl Read, tx: Sender<Msg>) {
    let mut r = BufReader::new(stdout);
    loop {
        let out = next_out(&mut r);
        let end = out == Out::Exited;
        if tx.send(Msg::Out(out)).is_err() || end {
            return;
        }
    }
}

/// One message: a JSON line, and an `audio` one's samples after it.
fn next_out(r: &mut impl BufRead) -> Out {
    let mut line = String::new();
    loop {
        line.clear();
        match r.read_line(&mut line) {
            Ok(0) | Err(_) => return Out::Exited,
            Ok(_) => {}
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if v["ready"] == true {
            return Out::Ready;
        }
        if let Some(id) = v["audio"].as_u64() {
            let mut bytes = vec![0u8; v["bytes"].as_u64().unwrap_or(0) as usize];
            if r.read_exact(&mut bytes).is_err() {
                return Out::Exited;
            }
            let samples = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
            return Out::Audio { id, samples };
        }
        if let Some(id) = v["done"].as_u64() {
            return Out::Done(id);
        }
        if let Some(e) = v["error"].as_str() {
            return Out::Error(e.to_owned());
        }
    }
}

/// The thread's state.
struct Run {
    config: Config,
    stdin: ChildStdin,
    output: Option<AudioOutput>,
    /// The next sentence's id.
    next: u64,
    /// Sentences sent and not yet done.
    unfinished: VecDeque<u64>,
    /// Every id up to this one was stopped: its audio is dropped.
    stopped: Option<u64>,
    /// Samples not yet given to the output: held back until there's `PREROLL` of them when it's
    /// silent, or it has no room yet.
    waiting: VecDeque<f32>,
    /// A line ended with its audio in `waiting`: it plays without waiting for `PREROLL`.
    ended: bool,
    speaking: bool,
}

fn run(config: Config, tx: Sender<Msg>, rx: Receiver<Msg>, emit: impl Fn(Event)) {
    let (mut child, stdin) = match start(&config.caramel) {
        Ok(started) => started,
        Err(e) => return emit(Event::Failed(e)),
    };
    if let Some(stdout) = child.stdout.take() {
        let tx = tx.clone();
        let _ = std::thread::Builder::new().name("junction-voice-out".into()).spawn(move || read_out(stdout, tx));
    }
    let mut r = Run { config, stdin, output: None, next: 0, unfinished: VecDeque::new(), stopped: None, waiting: VecDeque::new(), ended: false, speaking: false };
    loop {
        let wait = if r.speaking || !r.waiting.is_empty() { TICK } else { Duration::from_secs(3600) };
        match rx.recv_timeout(wait) {
            Ok(Msg::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Msg::Cmd(cmd)) => r.command(cmd),
            Ok(Msg::Out(Out::Ready)) => emit(Event::Ready),
            Ok(Msg::Out(Out::Audio { id, samples })) => {
                if r.stopped.is_none_or(|s| id > s) {
                    r.waiting.extend(samples);
                }
            }
            Ok(Msg::Out(Out::Done(id))) => {
                r.unfinished.retain(|&u| u != id);
                r.ended |= !r.waiting.is_empty();
            }
            Ok(Msg::Out(Out::Error(e))) => crate::log::error(format_args!("Caramel-2: {e}")),
            Ok(Msg::Out(Out::Exited)) => {
                let tail = std::fs::read_to_string(log_path()).unwrap_or_default();
                let why = tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it exited").to_owned();
                emit(Event::Failed(why));
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        r.feed();
        let speaking = !r.unfinished.is_empty() || !r.waiting.is_empty() || r.output.as_ref().is_some_and(|o| ahead(o) > 0);
        if speaking != r.speaking {
            r.speaking = speaking;
            emit(Event::Speaking(speaking));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Run {
    fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Say(text) => {
                let id = self.next;
                self.next += 1;
                self.unfinished.push_back(id);
                self.write(json!({ "say": id, "text": text, "voice": self.config.voice, "tone": self.config.tone }));
            }
            Cmd::Stop => {
                if let Some(last) = self.next.checked_sub(1) {
                    self.stopped = Some(last);
                    self.write(json!({ "cancel": last }));
                }
                self.unfinished.clear();
                self.waiting.clear();
                self.ended = false;
                if let Some(o) = &self.output {
                    o.flush();
                }
            }
            Cmd::Volume(v) => {
                self.config.volume = v;
                if let Some(o) = &self.output {
                    o.set_volume(v);
                }
            }
            Cmd::Voice { voice, tone } => {
                self.config.voice = voice;
                self.config.tone = tone;
            }
        }
    }

    fn write(&mut self, v: Value) {
        let _ = writeln!(self.stdin, "{v}").and_then(|()| self.stdin.flush());
    }

    /// Pushes what's waiting into the output, as much as it has room for, opening it first.
    fn feed(&mut self) {
        if self.waiting.is_empty() {
            return;
        }
        if self.output.is_none() {
            let spec = AudioOutputSpec::new(SampleFormat::F32, RATE, 1).buffer_duration(Duration::from_secs(10)).app_name("Junction").stream_name("Master").volume(self.config.volume);
            match AudioOutput::open(spec) {
                Ok(o) => {
                    o.play();
                    self.output = Some(o);
                }
                Err(e) => {
                    crate::log::error(format_args!("opening the audio output: {e:?}"));
                    self.waiting.clear();
                    return;
                }
            }
        }
        let Some(o) = &self.output else { return };
        // What the output went through: a device handoff mid-line can replay audio already sent.
        for e in o.take_events() {
            match e {
                // Running dry after a line is how a line ends.
                rune::AudioEvent::Ended => {}
                rune::AudioEvent::Underrun if self.unfinished.is_empty() => {}
                e => crate::log::error(format_args!("the master's voice output: {e:?} ({} lines still coming)", self.unfinished.len())),
            }
        }
        if !preroll_done(ahead(o), self.waiting.len(), self.ended) {
            return;
        }
        let room = o.free_frames().min(self.waiting.len());
        if room == 0 {
            return;
        }
        let chunk: Vec<f32> = self.waiting.drain(..room).collect();
        match o.push_f32(&chunk) {
            Ok(n) if n < chunk.len() => {
                for s in chunk[n..].iter().rev() {
                    self.waiting.push_front(*s);
                }
            }
            Ok(_) => {}
            Err(e) => crate::log::error(format_args!("playing the master's voice: {e:?}")),
        }
        if self.waiting.is_empty() {
            self.ended = false;
        }
        // A flush or a run dry leaves it stopped: play again.
        if !o.is_playing() {
            o.play();
        }
    }
}

/// Frames not yet heard: in the output's ring, and given to the device but not played yet.
/// `queued_frames` alone is only the ring, which the device empties well ahead of playing it: read
/// as silence, it held audio back while the device ran dry mid-line.
fn ahead(o: &AudioOutput) -> u64 {
    let p = o.position();
    p.queued_frames() + p.accepted_frames().saturating_sub(p.heard_frames())
}

/// Whether audio waiting can go to the output: it's playing (`queued` frames ahead), or there's
/// `PREROLL` waiting, or a whole line that's shorter.
fn preroll_done(queued: u64, waiting: usize, ended: bool) -> bool {
    queued > 0 || waiting >= PREROLL || ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_waits_for_enough_audio() {
        assert!(!preroll_done(0, RATE as usize / 10, false), "a first chunk alone waits");
        assert!(preroll_done(0, PREROLL, false));
        assert!(preroll_done(0, 10, true), "a short line that ended plays");
        assert!(preroll_done(4800, 10, false), "playing: keep it fed");
    }

    /// Loads Caramel-2 from its default folder and speaks a sentence out loud, stopping the
    /// second: `cargo test speaks_through_caramel -- --ignored`.
    #[test]
    #[ignore = "needs Caramel-2 installed, and plays sound"]
    fn speaks_through_caramel() {
        let config = crate::voice::VoiceSettings::default().config();
        let sp = Speaker::spawn(config, std::sync::Arc::new(|| {}));
        let next = |what: &str| sp.events.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|_| panic!("no {what}"));
        let started = std::time::Instant::now();
        assert_eq!(next("ready"), Event::Ready);
        eprintln!("ready after {:?}", started.elapsed());
        let said = std::time::Instant::now();
        sp.send(Cmd::Say("Your build finished, and every test passed on the first try.".into()));
        assert_eq!(next("speaking"), Event::Speaking(true));
        eprintln!("speaking after {:?}", said.elapsed());
        assert_eq!(next("quiet"), Event::Speaking(false));
        eprintln!("done after {:?}", said.elapsed());
        sp.send(Cmd::Say("This sentence is cut off after a second, so you should only hear its start.".into()));
        assert_eq!(next("speaking"), Event::Speaking(true));
        std::thread::sleep(Duration::from_secs(1));
        sp.send(Cmd::Stop);
        assert_eq!(next("stopped"), Event::Speaking(false));
    }

    /// A talk take ending as a reply starts: the microphone (`JUNCTION_MIC`, else the default)
    /// open for two seconds, then closed as the line begins, with the output's events logged:
    /// `cargo test mic_closing_under_a_reply -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs Caramel-2 and the microphone, and plays sound"]
    fn mic_closing_under_a_reply() {
        use rune::{AudioInputConfig, AudioInputStream};
        let sp = Speaker::spawn(crate::voice::VoiceSettings::default().config(), std::sync::Arc::new(|| {}));
        assert_eq!(sp.events.recv_timeout(Duration::from_secs(60)).unwrap(), Event::Ready);
        let config = AudioInputConfig::new(16_000, 1);
        let config = match std::env::var("JUNCTION_MIC") {
            Ok(id) => config.device_id(id),
            Err(_) => config,
        };
        sp.send(Cmd::Say("Warming the output up first.".into()));
        assert_eq!(sp.events.recv_timeout(Duration::from_secs(30)).unwrap(), Event::Speaking(true));
        assert_eq!(sp.events.recv_timeout(Duration::from_secs(30)).unwrap(), Event::Speaking(false));
        let mic = AudioInputStream::open(config).expect("the microphone opens");
        eprintln!("microphone open");
        std::thread::sleep(Duration::from_secs(2));
        sp.send(Cmd::Say("The Admin Audit Log stack is the most complex. It's eight pull requests deep.".into()));
        assert_eq!(sp.events.recv_timeout(Duration::from_secs(30)).unwrap(), Event::Speaking(true));
        mic.stop();
        drop(mic);
        eprintln!("microphone closed");
        assert_eq!(sp.events.recv_timeout(Duration::from_secs(60)).unwrap(), Event::Speaking(false));
    }

    #[test]
    fn reads_the_process_messages() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"{\"ready\": true}\n");
        bytes.extend_from_slice(b"{\"audio\": 3, \"bytes\": 8}\n");
        bytes.extend_from_slice(&0.5f32.to_le_bytes());
        bytes.extend_from_slice(&(-0.25f32).to_le_bytes());
        bytes.extend_from_slice(b"not json\n{\"done\": 3}\n{\"error\": \"bad\", \"id\": 4}\n");
        let mut r = BufReader::new(&bytes[..]);
        assert_eq!(next_out(&mut r), Out::Ready);
        assert_eq!(next_out(&mut r), Out::Audio { id: 3, samples: vec![0.5, -0.25] });
        assert_eq!(next_out(&mut r), Out::Done(3));
        assert_eq!(next_out(&mut r), Out::Error("bad".into()));
        assert_eq!(next_out(&mut r), Out::Exited);
    }
}
