#!/usr/bin/env python3
"""Makes the game's sounds, crates/hacars/assets/sounds/*.wav, from nothing.

The engine isn't one of them: the game makes it live (engine_sound.rs).

Needs only Python. The same script always makes the same files. They're in
git, so run this only after changing it.
"""

import math
import random
import struct
import wave
from pathlib import Path

RATE = 22050
OUT = Path(__file__).resolve().parent.parent / "crates/hacars/assets/sounds"


def save(name, samples, peak):
    top = max(abs(s) for s in samples)
    data = b"".join(struct.pack("<h", round(s / top * peak * 32767)) for s in samples)
    with wave.open(str(OUT / f"{name}.wav"), "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(data)


def lowpass_loop(samples, hz):
    """A one-pole low-pass that has no seam where the loop starts again."""
    k = 1 - math.exp(-2 * math.pi * hz / RATE)
    y, out = 0.0, []
    for _ in range(2):  # the first time round only settles the filter
        out = []
        for s in samples:
            y += k * (s - y)
            out.append(y)
    return out


def highpass_loop(samples, hz):
    """What `lowpass_loop` takes away."""
    return [s - low for s, low in zip(samples, lowpass_loop(samples, hz))]


def road():
    """Tyres on asphalt: a low rumble with some hiss."""
    rng = random.Random(7)
    noise = [rng.uniform(-1, 1) for _ in range(RATE * 3)]
    rumble = lowpass_loop(lowpass_loop(noise, 260), 400)
    hiss = lowpass_loop(noise, 1800)
    mixed = [3 * r + 0.35 * h for r, h in zip(rumble, hiss)]
    save("road", highpass_loop(mixed, 90), 0.6)


def knock(name, seconds, modes, noise, peak):
    """Something short and hard: a relay, a button."""
    rng = random.Random(11)
    out = []
    for i in range(round(seconds * RATE)):
        t = i / RATE
        s = sum(a * math.sin(2 * math.pi * f * t) * math.exp(-t / d) for f, a, d in modes)
        fade = min(1.0, t / 0.0005) * min(1.0, (seconds - t) / 0.005)
        out.append((s + noise * rng.uniform(-1, 1) * math.exp(-t / 0.002)) * fade)
    save(name, out, peak)


def tune(name, notes, seconds, peak, overtones=(1.0, 0.25, 0.08)):
    """Plucked notes, each with the time it starts."""
    out = [0.0] * round(seconds * RATE)
    for start, hz in notes:
        for i in range(round(start * RATE), len(out)):
            t = i / RATE - start
            fade = min(1.0, t / 0.004) * math.exp(-t / 0.16) * min(1.0, (seconds - i / RATE) / 0.03)
            out[i] += fade * sum(a * math.sin(2 * math.pi * hz * (k + 1) * t) for k, a in enumerate(overtones))
    save(name, out, peak)


OUT.mkdir(parents=True, exist_ok=True)
road()
knock("indicator_on", 0.06, [(1900, 1.0, 0.005), (3100, 0.5, 0.003), (420, 0.5, 0.012)], 0.5, 0.6)
knock("indicator_off", 0.06, [(1350, 1.0, 0.006), (2300, 0.4, 0.003), (330, 0.5, 0.012)], 0.4, 0.5)
knock("click", 0.04, [(1100, 1.0, 0.006), (2200, 0.3, 0.003)], 0.1, 0.4)
tune("solved", [(0.0, 659.3), (0.09, 987.8)], 0.7, 0.5)
tune("finished", [(0.0, 523.3), (0.12, 659.3), (0.24, 784.0), (0.36, 1046.5)], 1.3, 0.55)
tune("wrong", [(0.0, 220.0), (0.13, 185.0)], 0.5, 0.5, (1.0, 0.4, 0.2))
tune("failed", [(0.0, 293.7), (0.18, 233.1), (0.36, 174.6)], 1.1, 0.55, (1.0, 0.4, 0.2))
