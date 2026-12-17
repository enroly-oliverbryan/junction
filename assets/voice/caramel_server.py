"""Junction's Caramel-2 voice: speaks the master's replies as they stream (`src/voice/`).

Run with Caramel-2's own venv Python, the model's folder as the first argument:

    <caramel>/.venv/bin/python -I caramel_server.py <caramel>

It loads the engine once, synthesises a throwaway line so MLX compiles its steps before the first
real one (the first synthesis after a load takes about 13 s), and then serves forever.

stdin, a JSON object per line:
    {"say": <id>, "text": "...", "voice": "caramel-2-male", "tone": "serious"}
    {"cancel": <id>}       drop every line with an id up to <id>, the one speaking too
stdout, a JSON object per line, each "audio" one followed by its bytes:
    {"ready": true}
    {"audio": <id>, "bytes": <n>}   then n bytes of mono 48 kHz little-endian f32 samples
    {"done": <id>}
    {"error": "...", "id": <id or null>}

Lines are spoken in the order they come. A cancel is read while a line is synthesising and stops
it between patches (each about 160 ms of audio, synthesised in 15-30 ms). Streaming takes 7 flow
steps, as Caramel's own `stream` does: measured on an M5 it synthesises at about 0.4 times the
audio's length, with the first audio 0.1 s after the text. More steps didn't sound cleaner or
slower, and 16 fell behind playback with the GPU busy.

Each line is finished as `caramel._master_audio` finishes a take, as far as a stream can be: the
same 72 Hz high-pass (the vocoder's rumble) and +1 dB presence at 2.7 kHz, run across its chunks
with their state kept, a 10 ms fade in, and GAP of silence after it, as the narration skills put
between sentences; back to back, sentences sound rushed.
"""

import json
import queue
import sys
import threading
from pathlib import Path

CARAMEL = Path(sys.argv[1])
sys.path.insert(0, str(CARAMEL))

import math  # noqa: E402

import mlx.core as mx  # noqa: E402
import numpy as np  # noqa: E402
from caramel import SAMPLE_RATE, STYLES, VOICES, CaramelEngine  # noqa: E402
from scipy import signal  # noqa: E402

# Flow steps per patch. At 7, some phrases come with a second sound under the voice, heard as
# laughing ("this reply is being spoken back to you" at seed 5): over 32 replies, 24% of voiced
# 100 ms frames lost their pitch, against 20% at 8, and that sentence's 9 such frames fell to 2.
# 8 also reads at a steadier pace (3.4 to 3.6 words a second). 9 and up run slower than real time
# on an M-series laptop (0.9x against 1.6x), so the voice would run dry mid-line.
STEPS = 8
# Caramel-2 reads at a pace its seed sets. Measured over four replies at 7 steps in the serious
# tone, seed 5 read at 2.8 words a second with the least spread between sentences (0.5) and a
# clean noise floor; seeds 1, 2 and 9 read at 3.5 to 3.7 and hissed, and 697, Caramel's default,
# spread twice as wide.
SEED = 5
GAP = 0.3  # seconds of silence after each line
FADE = 0.01  # seconds faded in at each line's start
SCHEDULE = "cosine125_180"
# The first chunk is one patch, so the voice starts as soon as it can; later ones are two, as
# Caramel's own `stream` decodes them, so the vocoder runs half as often.
FIRST_CHUNK = 1
CHUNK = 2

out = sys.stdout.buffer
out_lock = threading.Lock()
lines: "queue.Queue[dict]" = queue.Queue()
cancelled = -1  # every id up to this one is dropped
cancel_lock = threading.Lock()


def send(header: dict, body: bytes = b"") -> None:
    with out_lock:
        out.write(json.dumps(header).encode() + b"\n")
        if body:
            out.write(body)
        out.flush()


def is_cancelled(line_id: int) -> bool:
    with cancel_lock:
        return line_id <= cancelled


def read_stdin() -> None:
    global cancelled
    for raw in sys.stdin.buffer:
        try:
            msg = json.loads(raw)
        except ValueError:
            continue
        if "cancel" in msg:
            with cancel_lock:
                cancelled = max(cancelled, int(msg["cancel"]))
        elif "say" in msg:
            lines.put(msg)
    lines.put({"quit": True})


def _filters():
    """`_master_audio`'s high-pass and presence peak, as one cascade of second-order sections."""
    hp = signal.butter(2, 72, btype="highpass", fs=SAMPLE_RATE, output="sos")
    w = 2.0 * math.pi * 2700.0 / SAMPLE_RATE
    a = 10.0 ** (1.0 / 40.0)
    alpha = math.sin(w) / 1.6
    mid = -2.0 * math.cos(w)
    b = np.array([1.0 + alpha * a, mid, 1.0 - alpha * a])
    den = np.array([1.0 + alpha / a, mid, 1.0 - alpha / a])
    peak = np.concatenate([b / den[0], den / den[0]])[None, :]
    return np.vstack([hp, peak])


SOS = _filters()


class Finish:
    """One line's finishing: the filters' state across its chunks, and its fade in."""

    def __init__(self):
        self.zi = np.zeros((SOS.shape[0], 2))
        self.done = 0

    def __call__(self, samples: np.ndarray) -> np.ndarray:
        y, self.zi = signal.sosfilt(SOS, np.asarray(samples, dtype=np.float64), zi=self.zi)
        fade = round(FADE * SAMPLE_RATE)
        if self.done < fade:
            n = min(len(y), fade - self.done)
            y[:n] *= np.arange(self.done, self.done + n) / fade
        self.done += len(y)
        return y


def speak(engine: CaramelEngine, line_id: int, text: str, voice: str, tone: str) -> None:
    state: dict = {}
    finish = Finish()
    pending = []
    first = True
    for patch in engine._patches(text, voice, SEED, STEPS, tone, SCHEDULE):
        if line_id >= 0 and is_cancelled(line_id):
            return
        pending.append(patch)
        if len(pending) == (FIRST_CHUNK if first else CHUNK):
            emit(engine, line_id, pending, state, finish)
            pending = []
            first = False
    if pending:
        emit(engine, line_id, pending, state, finish)
    if line_id >= 0 and not is_cancelled(line_id):
        send_pcm(line_id, np.zeros(round(GAP * SAMPLE_RATE)))


def emit(engine: CaramelEngine, line_id: int, pending: list, state: dict, finish: Finish) -> None:
    samples = finish(engine.vocoder.decode(mx.concatenate(pending, axis=1), state))
    if line_id >= 0:
        send_pcm(line_id, samples)


def send_pcm(line_id: int, samples: np.ndarray) -> None:
    pcm = np.clip(np.asarray(samples, dtype=np.float32), -1.0, 1.0).astype("<f4").tobytes()
    send({"audio": line_id, "bytes": len(pcm)}, pcm)


def main() -> None:
    try:
        engine = CaramelEngine()
        # Compiles the steps; nothing is sent for a negative id.
        speak(engine, -1, "Ready when you are.", "caramel-2-male", "serious")
    except Exception as e:  # noqa: BLE001
        send({"error": f"Caramel-2 didn't load: {e}", "id": None})
        sys.exit(1)
    threading.Thread(target=read_stdin, daemon=True).start()
    send({"ready": True})
    while True:
        msg = lines.get()
        if msg.get("quit"):
            return
        line_id = int(msg["say"])
        if is_cancelled(line_id):
            continue
        voice = msg.get("voice") if msg.get("voice") in VOICES else "caramel-2-male"
        tone = msg.get("tone") if msg.get("tone") in STYLES else "serious"
        try:
            speak(engine, line_id, msg.get("text", ""), voice, tone)
        except Exception as e:  # noqa: BLE001
            send({"error": str(e), "id": line_id})
        send({"done": line_id})
        mx.clear_cache()


if __name__ == "__main__":
    main()
