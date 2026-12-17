//! The talk key's listener: the microphone recorded at 16 kHz with Rune's `AudioInputStream` and
//! streamed to Hex (`hex_client`'s `/streams`), which transcribes it on its own model as it comes
//! and sends the words so far. Each take runs on a thread of its own, from the press to the words.
//!
//! Hex's capture API (`/dictations`, which OpenCode Desktop's dictation uses) records on Hex's own
//! microphone, but on macOS it sends no words until the end; a stream sends them while you talk.
//! Hex runs one stream at a time, and its own dictation (its hotkey) goes first.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use hex_client::{BACKLOG_FULL, Hex, STREAM_RATE, Stream, StreamEvent};
use rune::media::{AudioInputConfig, AudioInputStream, MicPermission, Recorder};

/// Who Hex says is recording.
const SOURCE: &str = "Junction";
/// How often recorded audio goes to Hex.
const PUSH_EVERY: Duration = Duration::from_millis(100);
/// How long a Hex this started gets to publish its endpoint.
const LAUNCH_WAIT: Duration = Duration::from_secs(20);

/// What the UI tells a take.
pub enum Cmd {
    /// Stop recording: the words come back as `Heard::Words`.
    Finish,
    /// Throw it away.
    Cancel,
}

/// What a take heard, in order: `Listening`, any `Partial`s, then `Words`, `Failed` or nothing
/// (cancelled).
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// The microphone is open and Hex is listening.
    Listening,
    /// The words so far.
    Partial(String),
    /// The words so far at a pause: a segment ended.
    Pause(String),
    /// All of it.
    Words(String),
    Failed(String),
}

/// A take. Dropping it cancels.
pub struct Take {
    tx: Sender<Cmd>,
    pub heard: Receiver<Heard>,
}

impl Take {
    /// A take on microphone `input` (None: the system default).
    pub fn start(wake: rune::Waker, input: Option<String>) -> Take {
        let (tx, rx) = mpsc::channel();
        let (heard_tx, heard) = mpsc::channel();
        let tell = move |h: Heard| {
            let _ = heard_tx.send(h);
            wake();
        };
        let _ = std::thread::Builder::new().name("junction-listen".into()).spawn(move || {
            if let Err(e) = run(&rx, &tell, input) {
                tell(Heard::Failed(e));
            }
        });
        Take { tx, heard }
    }

    /// A take that records nothing and hears nothing, for scenes and tests: they never open the
    /// microphone.
    pub fn dormant() -> Take {
        Take::fake().0
    }

    /// A dormant take and what it hears, which a test sends.
    pub fn fake() -> (Take, Sender<Heard>) {
        let (tx, _) = mpsc::channel();
        let (heard_tx, heard) = mpsc::channel();
        (Take { tx, heard }, heard_tx)
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for Take {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Cancel);
    }
}

/// Hex's Application Support folder, where it writes `local-api.json` while it runs.
pub fn hex_support() -> PathBuf {
    crate::sources::shell_env::home().join("Library/Application Support/hex")
}

/// The running Hex, starting it first when it's installed and not running.
fn connect() -> Result<Hex, String> {
    let support = hex_support();
    if let Ok(hex) = Hex::connect(&support, SOURCE) {
        return Ok(hex);
    }
    hex_client::launch(&support, false).map_err(|_| format!("Hex isn't running. Install it from {}", hex_client::DOWNLOAD))?;
    let deadline = Instant::now() + LAUNCH_WAIT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        if let Ok(hex) = Hex::connect(&support, SOURCE) {
            return Ok(hex);
        }
    }
    Err("Hex didn't start".into())
}

/// Microphone access, asking for it the first time.
fn permission() -> Result<(), String> {
    let answer = match Recorder::permission() {
        MicPermission::Undetermined => {
            let (tx, rx) = mpsc::channel();
            Recorder::request_permission(move |p| {
                let _ = tx.send(p);
            });
            rx.recv().unwrap_or(MicPermission::Denied)
        }
        p => p,
    };
    match answer {
        MicPermission::Granted => Ok(()),
        MicPermission::Denied => Err("Junction can't use the microphone: allow it in System Settings › Privacy & Security › Microphone".into()),
        _ => Err("The microphone can't be used on this Mac".into()),
    }
}

fn run(rx: &Receiver<Cmd>, tell: &(impl Fn(Heard) + Send + Sync), input: Option<String>) -> Result<(), String> {
    permission()?;
    let hex = connect()?;
    // A press can come up before Hex answers: a cancel then ends it here.
    if matches!(rx.try_recv(), Ok(Cmd::Cancel)) {
        return Ok(());
    }
    let stream = hex.stream()?;
    let config = || AudioInputConfig::new(STREAM_RATE, 1).buffer_duration(Duration::from_secs(4));
    // The microphone picked in Settings, else (unplugged) the system default.
    let picked = input.and_then(|id| AudioInputStream::open(config().device_id(id)).ok());
    let mic = picked.map_or_else(|| AudioInputStream::open(config()), Ok).map_err(|e| {
        hex.cancel_stream(&stream);
        format!("The microphone didn't open: {e:?}")
    })?;
    tell(Heard::Listening);
    // The words so far, on a thread of their own: the events are a long-lived response.
    if let Ok(events) = hex.stream_events(&stream) {
        let tell = |h| tell(h);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut words = Words::default();
                for e in events {
                    match e {
                        StreamEvent::Partial { segment, stable, tentative } => words.partial(segment, &stable, &tentative),
                        StreamEvent::Segment(s) => {
                            words.segment(s.segment, &s.text);
                            tell(Heard::Pause(words.text()));
                            continue;
                        }
                        _ => break,
                    }
                    tell(Heard::Partial(words.text()));
                }
            });
            record(&hex, &stream, &mic, rx, tell)
        })
    } else {
        record(&hex, &stream, &mic, rx, tell)
    }
}

/// Pushes the microphone to Hex until a finish or cancel, then reports the words.
fn record(hex: &Hex, stream: &Stream, mic: &AudioInputStream, rx: &Receiver<Cmd>, tell: impl Fn(Heard)) -> Result<(), String> {
    let mut buf = vec![0f32; STREAM_RATE as usize];
    let mut unsent: Vec<f32> = Vec::new();
    let mut push = |unsent: &mut Vec<f32>| {
        loop {
            let n = mic.try_read_samples(&mut buf);
            if n == 0 {
                break;
            }
            unsent.extend_from_slice(&buf[..n]);
        }
        if unsent.is_empty() {
            return Ok(());
        }
        match hex.push(stream, unsent) {
            Ok(()) => {
                unsent.clear();
                Ok(())
            }
            // Hex is behind: the same audio goes again next time.
            Err(code) if code == BACKLOG_FULL => Ok(()),
            Err(code) => Err(code),
        }
    };
    let finish = loop {
        match rx.recv_timeout(PUSH_EVERY) {
            Ok(Cmd::Finish) => break true,
            Ok(Cmd::Cancel) | Err(RecvTimeoutError::Disconnected) => break false,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if let Err(code) = push(&mut unsent) {
            mic.stop();
            hex.cancel_stream(stream);
            return Err(why(&code));
        }
    };
    if !finish {
        mic.stop();
        hex.cancel_stream(stream);
        return Ok(());
    }
    // A last word said as the key comes up still lands.
    std::thread::sleep(hex_client::TAIL);
    let pushed = push(&mut unsent);
    mic.stop();
    if let Err(code) = pushed {
        hex.cancel_stream(stream);
        return Err(why(&code));
    }
    let done = hex.finish_stream(stream).map_err(|code| why(&code))?;
    tell(Heard::Words(done.text.trim().to_owned()));
    Ok(())
}

/// What Hex's code means for the user.
fn why(code: &str) -> String {
    match code {
        "lease-expired" => "Hex stopped listening".into(),
        "model-changed" => "Hex's model changed while it listened".into(),
        "hex-quitting" => "Hex quit".into(),
        c if c.contains(' ') => c.to_owned(),
        c => format!("Hex couldn't transcribe it ({c})"),
    }
}

/// The words so far: finished segments, then the one being heard.
#[derive(Debug, Default)]
struct Words {
    segments: std::collections::BTreeMap<u64, String>,
    partial: Option<(u64, String)>,
}

impl Words {
    fn partial(&mut self, segment: u64, stable: &str, tentative: &str) {
        let text = format!("{stable}{tentative}");
        self.partial = Some((segment, text));
    }

    fn segment(&mut self, segment: u64, text: &str) {
        self.segments.insert(segment, text.to_owned());
        if self.partial.as_ref().is_some_and(|(s, _)| *s <= segment) {
            self.partial = None;
        }
    }

    fn text(&self) -> String {
        let partial = self.partial.as_ref().filter(|(s, _)| !self.segments.contains_key(s)).map(|(_, t)| t.as_str());
        let words: Vec<&str> = self.segments.values().map(String::as_str).chain(partial).map(str::trim).filter(|t| !t.is_empty()).collect();
        words.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Records three seconds through the running Hex and prints what it heard:
    /// `cargo test listens_through_hex -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs Hex running and the microphone"]
    fn listens_through_hex() {
        let take = Take::start(std::sync::Arc::new(|| {}), None);
        let started = Instant::now();
        let mut finished = false;
        loop {
            assert!(started.elapsed() < Duration::from_secs(40), "Hex didn't answer");
            match take.heard.recv_timeout(Duration::from_millis(200)) {
                Ok(Heard::Listening) => eprintln!("listening after {:?}", started.elapsed()),
                Ok(Heard::Partial(w) | Heard::Pause(w)) => eprintln!("partial at {:?}: {w}", started.elapsed()),
                Ok(Heard::Words(w)) => {
                    eprintln!("words at {:?}: {w:?}", started.elapsed());
                    break;
                }
                Ok(Heard::Failed(e)) => panic!("{e}"),
                Err(_) => {}
            }
            if !finished && started.elapsed() > Duration::from_secs(3) {
                finished = true;
                take.send(Cmd::Finish);
            }
        }
    }

    /// Transcribes each WAV in `JUNCTION_WAVS` through the running Hex.
    #[test]
    #[ignore = "needs Hex running and JUNCTION_WAVS"]
    fn transcribes_wavs() {
        let hex = connect().unwrap();
        let mut wavs: Vec<_> = std::fs::read_dir(std::env::var("JUNCTION_WAVS").unwrap()).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "wav")).collect();
        wavs.sort();
        for w in wavs {
            eprintln!("{}: {:?}", w.file_name().unwrap().to_string_lossy(), hex.transcribe(&w));
        }
    }

    /// Lists the microphones and opens each for a moment:
    /// `cargo test opens_each_microphone -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs the microphone"]
    fn opens_each_microphone() {
        for d in rune::list_audio_input_devices() {
            let mic = AudioInputStream::open(AudioInputConfig::new(STREAM_RATE, 1).device_id(d.id()));
            std::thread::sleep(Duration::from_millis(300));
            let mut buf = vec![0f32; STREAM_RATE as usize];
            let n = mic.as_ref().map_or(0, |m| m.try_read_samples(&mut buf));
            eprintln!("{} ({}){}: {}", d.name(), d.id(), if d.is_default() { ", default" } else { "" }, if mic.is_ok() { format!("{n} samples") } else { "didn't open".into() });
            assert!(mic.is_ok());
        }
    }

    /// Streams a recording (raw 16 kHz mono f32, `JUNCTION_SPEECH`) to the running Hex in real
    /// time and prints the words so far as they come.
    #[test]
    #[ignore = "needs Hex running and JUNCTION_SPEECH"]
    fn transcribes_a_recording_through_a_stream() {
        let raw = std::fs::read(std::env::var("JUNCTION_SPEECH").unwrap()).unwrap();
        let samples: Vec<f32> = raw.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        let hex = connect().unwrap();
        let stream = hex.stream().unwrap();
        let events = hex.stream_events(&stream).unwrap();
        let started = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut words = Words::default();
                for e in events {
                    match e {
                        StreamEvent::Partial { segment, stable, tentative } => words.partial(segment, &stable, &tentative),
                        StreamEvent::Segment(seg) => words.segment(seg.segment, &seg.text),
                        _ => break,
                    }
                    eprintln!("{:>5.2}s {}", started.elapsed().as_secs_f32(), words.text());
                }
            });
            for piece in samples.chunks(STREAM_RATE as usize / 10) {
                hex.push(&stream, piece).unwrap();
                std::thread::sleep(PUSH_EVERY);
            }
            let done = hex.finish_stream(&stream).unwrap();
            eprintln!("final at {:.2}s: {}", started.elapsed().as_secs_f32(), done.text);
        });
    }

    #[test]
    fn words_so_far_follow_segments_then_the_partial() {
        let mut w = Words::default();
        w.partial(0, "the build ", "fail");
        assert_eq!(w.text(), "the build fail");
        w.partial(0, "the build failed ", "again");
        w.segment(0, "The build failed again.");
        assert_eq!(w.text(), "The build failed again.");
        w.partial(1, "", "can you");
        assert_eq!(w.text(), "The build failed again. can you");
        w.segment(1, "Can you check it?");
        assert_eq!(w.text(), "The build failed again. Can you check it?");
    }
}
