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


def periodic(rng, seconds, waves, t):
    """Slow wandering that comes round in `seconds`: `waves` are (times round, depth)."""
    return sum(depth * math.cos(2 * math.pi * k * t / seconds + at) for (k, depth), at in zip(waves, rng))


def resonate(samples, hz, q, gain=1.0):
    """Rings at `hz` (a list, one for each sample) when anything shakes it: a band-pass with
    a peak of `gain`. Run twice round, like `lowpass_loop`, so the loop has no seam."""
    b0 = a1 = a2 = 0.0
    x1 = x2 = y1 = y2 = 0.0
    out = []
    for _ in range(2):
        out = []
        for s, f in zip(samples, hz):
            w = 2 * math.pi * f / RATE
            alpha = math.sin(w) / (2 * q)
            norm = 1 + alpha
            b0, a1, a2 = alpha / norm, -2 * math.cos(w) / norm, (1 - alpha) / norm
            y = b0 * (s - x2) - a1 * y1 - a2 * y2
            x2, x1, y2, y1 = x1, s, y1, y
            out.append(gain * y)
    return out


def screech():
    """Tyres sliding on asphalt. The tread sticks and slips on the road so fast that it rings
    like a bowed string: noise through narrow resonances, whose pitch wavers by itself, with
    the dry scrub of rubber under it. Three seconds that repeat without a seam: everything
    that changes comes round a whole number of times in them."""
    seconds = 3
    n = RATE * seconds
    rng = random.Random(23)
    noise = [rng.uniform(-1, 1) for _ in range(n)]
    angles = [rng.uniform(0, 2 * math.pi) for _ in range(12)]
    times = [i / RATE for i in range(n)]
    # The pitch drifts, and warbles quickly as the grip comes and goes.
    drift = [(1, 0.045), (2, 0.03), (5, 0.015)]
    warble = [(19, 0.012), (29, 0.008), (41, 0.005)]
    pitch = [880 * (1 + periodic(angles[:3], seconds, drift, t) + periodic(angles[3:6], seconds, warble, t))
             for t in times]
    # The ring of the tread, and two overtones of it.
    squeal = [0.0] * n
    for multiple, q, loud in [(1, 110, 1.0), (2, 90, 0.5), (3, 80, 0.18)]:
        ring = resonate(noise, [multiple * f for f in pitch], q)
        squeal = [a + loud * b for a, b in zip(squeal, ring)]
    loud = rms(squeal)
    # It swells and fades, now and then almost letting go.
    swell = [0.65 + 0.35 * periodic(angles[6:9], seconds, [(2, 0.5), (7, 0.3), (13, 0.2)], t) for t in times]
    squeal = [a / loud * b for a, b in zip(squeal, swell)]
    # The rubber scraping the road: rough, quiet, and only low.
    scrub = highpass_loop(lowpass_loop(lowpass_loop(lowpass_loop(noise, 500), 600), 700), 80)
    loud = rms(scrub)
    save("screech", [q + 0.08 * x / loud for q, x in zip(squeal, scrub)], 0.6)


def drops(out, rng, count, pitch, ring, wraps):
    """Adds `count` drops, each a tiny ping: a bubble it makes in the water, which rings.
    `pitch` is (lowest, highest) Hz. Most are faint, and a few fall close by."""
    n = len(out)
    for _ in range(count):
        start, hz = rng.randrange(n), pitch[0] * (pitch[1] / pitch[0]) ** rng.random()
        loud, secs = 0.12 / (0.12 + rng.random() ** 0.7), ring * rng.uniform(0.5, 1.5)
        at = rng.uniform(0, 2 * math.pi)
        for i in range(round(secs * 6 * RATE)):
            if start + i >= n and not wraps:
                break
            t = i / RATE
            fade = min(1.0, t / 0.0004) * math.exp(-t / secs)
            out[(start + i) % n] += loud * fade * math.sin(2 * math.pi * hz * t + at)


def rain():
    """Rain on a street: thousands of drops too far away to tell apart, which are a soft noise,
    and the ones nearby, each by itself."""
    rng = random.Random(31)
    seconds = 5
    noise = [rng.uniform(-1, 1) for _ in range(RATE * seconds)]
    far = highpass_loop(lowpass_loop(lowpass_loop(noise, 2600), 5200), 500)
    angles = [rng.uniform(0, 2 * math.pi) for _ in range(3)]
    gusts = [1 + periodic(angles, seconds, [(1, 0.10), (2, 0.07), (5, 0.05)], i / RATE) for i in range(len(far))]
    loud = rms(far)
    far = [f / loud * g for f, g in zip(far, gusts)]
    near = [0.0] * len(noise)
    drops(near, rng, 2600, (1300, 6000), 0.0022, True)
    drops(near, rng, 160, (500, 1300), 0.006, True)
    loud = rms(near)
    save("rain", [f + 0.55 * d / loud for f, d in zip(far, near)], 0.6)


def bubbles(out, rng, count, pitch, times, loudest):
    """Adds `count` bubbles, which are what makes water sound wet: air that was dragged under
    rings, large bubbles low and small ones high, and higher as they come up. `times` gives
    each its moment (seconds)."""
    n = len(out)
    for _ in range(count):
        hz = pitch[0] * (pitch[1] / pitch[0]) ** (rng.random() ** 1.5)
        start = round(times(rng) * RATE)
        secs = rng.uniform(3, 6) / (math.pi * hz) + 0.004
        # The last ones are faint: by itself, each is a clear tone.
        loud = loudest * rng.random() ** 1.8 * (pitch[0] / hz) ** 0.35 * math.exp(-start / RATE / 0.35)
        rise, turn = rng.uniform(0.05, 0.35), 0.0
        for i in range(round(secs * 6 * RATE)):
            if start + i >= n:
                break
            t = i / RATE
            turn += 2 * math.pi * hz * (1 + rise * t / secs / 3) / RATE
            out[start + i] += loud * min(1.0, t / 0.006) * math.exp(-t / secs) * math.sin(turn)


def torn(rng, n, pieces, length, wraps=False):
    """How strong a sheet of water is that tears: many short swells, one after the other."""
    out = [0.0] * n
    for _ in range(pieces):
        start, size, strength = rng.randrange(n), round(rng.uniform(*length) * RATE), rng.random() ** 2
        for i in range(size):
            if start + i >= n and not wraps:
                break
            out[(start + i) % n] += strength * math.sin(math.pi * i / size) ** 2
    mean = sum(out) / n
    return [v / mean for v in out]


def wet_road():
    """Tyres on a wet road: they press the water out of the way, a low wash that never stands
    still. Little of it is high, or it's a hiss that gets on one's nerves."""
    rng = random.Random(32)
    seconds = 4
    n = RATE * seconds
    out = [0.0] * n
    for hz, q, strength, length in [(260, 0.7, 0.8, (0.05, 0.2)), (620, 0.7, 1.0, (0.03, 0.12)), (1300, 0.8, 0.45, (0.015, 0.06))]:
        noise = [rng.uniform(-1, 1) for _ in range(n)]
        band = resonate(noise, [hz] * n, q)
        loud = rms(band)
        tears = torn(rng, n, round(seconds * 12 / length[1]), length, True)
        out = [o + strength * b / loud * (0.6 + 0.4 * v) for o, b, v in zip(out, band, tears)]
    save("wet_road", highpass_loop(lowpass_loop(lowpass_loop(out, 1800), 2600), 90), 0.6)


def splash(name, seed):
    """A wheel through a puddle. Nothing in it is hard: water swells, is pushed aside in a few
    surges that run into each other, and pours back. No tones and no sudden beginnings, or it
    sounds like a drum or a sheet of metal."""
    rng = random.Random(seed)
    seconds = 1.6
    n = round(seconds * RATE)
    # Each surge: when it begins, how long it swells and dies away, how strong and how bright.
    surges = [(0.0, 0.09, 0.17, 1.0, 1.0)]
    surges.append((rng.uniform(0.10, 0.16), 0.07, 0.20, rng.uniform(0.6, 0.85), 0.75))
    surges.append((rng.uniform(0.27, 0.38), 0.10, 0.22, rng.uniform(0.32, 0.5), 0.55))
    surges.append((rng.uniform(0.50, 0.65), 0.12, 0.20, rng.uniform(0.12, 0.22), 0.45))
    out = [0.0] * n
    for start, rise, fade, strength, bright in surges:
        noise = [rng.uniform(-1, 1) for _ in range(n)]
        swell = []
        for i in range(n):
            t = i / RATE - start
            up = 0.0 if t <= 0 else math.sin(math.pi / 2 * min(1.0, t / rise)) ** 2
            swell.append(up * math.exp(-max(0.0, t - rise) / fade))
        for hz, q, loud, length in [(170, 0.6, 0.75, (0.08, 0.2)), (420, 0.6, 1.0, (0.05, 0.14)),
                                    (950, 0.6, 0.6, (0.03, 0.09)), (2100, 0.7, 0.22, (0.02, 0.06))]:
            # Opens as the water flies up, and closes as it falls: that's the slosh.
            pitch = [hz * (0.55 + 0.75 * bright * v) for v in swell]
            band, tears = resonate(noise, pitch, q), torn(rng, n, round(18 / length[1]), length)
            level = rms(band)
            if hz > 900:
                loud *= bright
            for i in range(n):
                out[i] += strength * loud * band[i] / level * swell[i] * (0.55 + 0.45 * tears[i])
    # It gurgles while it runs back together: soft, and under the rest.
    gurgle = [0.0] * n
    bubbles(gurgle, rng, 110, (220, 900), lambda r: 0.10 + r.expovariate(1 / 0.24), 1.0)
    gurgle = lowpass_loop(gurgle, 900)
    a, b = rms(out), rms(gurgle)
    out = [x / a + 0.30 * y / b for x, y in zip(out, gurgle)]
    out = lowpass_loop(out, 2300)
    save(name, [math.tanh(0.22 * s) * min(1.0, (seconds - i / RATE) / 0.3) for i, s in enumerate(out)], 0.85)


def wiper():
    """One stroke of a wiper: a motor's hum in the bodywork, rubber sweeping water off glass, and
    a soft knock where it turns round."""
    rng = random.Random(34)
    n = round(0.62 * RATE)
    noise = [rng.uniform(-1, 1) for _ in range(n)]
    sweep = [math.sin(math.pi * min(1.0, i / RATE / 0.55)) for i in range(n)]
    rub = [0.0] * n
    # It rings with the glass, a little higher the faster it goes.
    for hz, q, strength in [(420, 5, 1.0), (980, 6, 0.5), (2300, 2, 0.22)]:
        band = resonate(noise, [hz * (0.88 + 0.2 * s) for s in sweep], q)
        loud = rms(band)
        rub = [r + strength * b / loud for r, b in zip(rub, band)]
    knocks = [(0.0, 0.7), (0.55, 1.0)]
    out = []
    for i in range(n):
        t = i / RATE
        s = 0.5 * rub[i] * sweep[i] ** 1.5
        s += 0.10 * sweep[i] * (math.sin(2 * math.pi * 96 * t) + 0.5 * math.sin(2 * math.pi * 192 * t))
        for at, strength in knocks:
            if t >= at:
                since = t - at
                s += 1.6 * strength * math.sin(2 * math.pi * 118 * since) * min(1.0, since / 0.003) * math.exp(-since / 0.018)
        out.append(s * min(1.0, (n - 1 - i) / RATE / 0.01))
    save("wiper", out, 0.5)


def rms(samples):
    return math.sqrt(sum(s * s for s in samples) / len(samples))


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


def crash(name, seconds, body, boom, dull, crunch, glass, drive, peak):
    """Two cars meeting: the thud of the bodies, sheet metal that gives way, and splinters.

    `body` lists the (Hz, strength, seconds) of what rings, `boom` is the thud's strength,
    `dull` the highest frequency (Hz) of the crunch, which lasts about `crunch` seconds.
    `drive` squashes the peaks, which makes all of it louder: ears go by more than the peak.
    """
    rng = random.Random(23)
    n = round(seconds * RATE)
    # Metal doesn't bend evenly: it gives way in many small jerks, fewer and fewer.
    jerks, t = [], 0.0
    while t < crunch * 3:
        jerks.append((t, rng.uniform(0.4, 1.0) * math.exp(-t / crunch), rng.uniform(0.008, 0.03)))
        t += rng.uniform(0.006, 0.03) * (1 + 3 * t / crunch)
    rough = [0.0] * n
    for start, strength, length in jerks:
        for i in range(round(start * RATE), min(n, round((start + length * 5) * RATE))):
            rough[i] += strength * math.exp(-(i / RATE - start) / length) * rng.uniform(-1, 1)
    k, low = 1 - math.exp(-2 * math.pi * dull / RATE), 0.0
    tinkles = [(rng.uniform(0.04, seconds * 0.6), rng.uniform(3200, 7800), rng.uniform(0.3, 1.0)) for _ in range(glass)]
    out = []
    for i in range(n):
        t = i / RATE
        low += k * (rough[i] - low)
        # The thud falls in pitch while it dies away.
        s = boom * math.sin(2 * math.pi * (62 * t + 1.6 * (1 - math.exp(-t / 0.03)))) * math.exp(-t / 0.09)
        s += 3.2 * low + sum(a * math.sin(2 * math.pi * f * t) * math.exp(-t / d) for f, a, d in body)
        s += sum(0.10 * a * math.sin(2 * math.pi * f * (t - at)) * math.exp(-(t - at) / 0.03)
                 for at, f, a in tinkles if 0 <= t - at < 0.2)
        out.append(s * min(1.0, t / 0.001) * min(1.0, (seconds - t) / 0.05))
    top = max(abs(s) for s in out)
    save(name, [math.tanh(drive * s / top) for s in out], peak)


def tune(name, notes, seconds, peak, overtones=(1.0, 0.25, 0.08), ring=0.16):
    """Plucked notes, each with the time it starts. They die away in about `ring` seconds."""
    out = [0.0] * round(seconds * RATE)
    for start, hz in notes:
        for i in range(round(start * RATE), len(out)):
            t = i / RATE - start
            fade = min(1.0, t / 0.004) * math.exp(-t / ring) * min(1.0, (seconds - i / RATE) / 0.03)
            out[i] += fade * sum(a * math.sin(2 * math.pi * hz * (k + 1) * t) for k, a in enumerate(overtones))
    save(name, out, peak)


def reed(hz, t, overtones):
    """The steady sound of a horn: `overtones` says how strong each multiple of `hz` is."""
    return sum(a * math.sin(2 * math.pi * hz * k * t + k) for k, a in enumerate(overtones, 1))


# A diaphragm rattles, so the overtones are strong.
HORN = [1.0, 0.9, 0.8, 0.6, 0.5, 0.35, 0.25, 0.18, 0.12, 0.08]
TRUMPET = [1.0, 0.95, 0.85, 0.65, 0.5, 0.32, 0.2, 0.12]


def horn(name, pitches, overtones=HORN):
    """One second that can be repeated without a seam, as whole numbers of Hz all fit into it."""
    assert all(isinstance(hz, int) for hz in pitches)
    out = [sum(reed(hz, i / RATE, overtones) for hz in pitches) for i in range(RATE)]
    save(name, out, 0.6)


def air_horn_tune(name, beat, notes):
    """A musical air horn: one trumpet for each pitch, and a compressor behind them.

    `notes` are (Hz, beats). The melody is traditional.
    """
    out = []
    for hz, beats in notes:
        seconds = beat * beats
        sounding = seconds - 0.025
        for i in range(round(seconds * RATE)):
            t = i / RATE
            blow = min(1.0, t / 0.012) * max(0.0, min(1.0, (sounding - t) / 0.02))
            # The pitch rises while the pressure builds, and two trumpets are never quite in tune.
            bent = t - 0.0006 * math.exp(-t / 0.03)
            out.append(blow * (reed(hz, bent, TRUMPET) + 0.5 * reed(hz * 1.006, bent, TRUMPET)))
    out += [0.0] * round(0.25 * RATE)
    save(name, out, 0.6)


OUT.mkdir(parents=True, exist_ok=True)
road()
rain()
wet_road()
for k in range(4):
    splash(f"splash_{k + 1}", 40 + k)
wiper()
screech()
knock("indicator_on", 0.06, [(1900, 1.0, 0.005), (3100, 0.5, 0.003), (420, 0.5, 0.012)], 0.5, 0.6)
knock("indicator_off", 0.06, [(1350, 1.0, 0.006), (2300, 0.4, 0.003), (330, 0.5, 0.012)], 0.4, 0.5)
knock("click", 0.04, [(1100, 1.0, 0.006), (2200, 0.3, 0.003)], 0.1, 0.4)
crash("crash", 1.3, [(187, 0.35, 0.10), (311, 0.28, 0.13), (523, 0.20, 0.09), (842, 0.12, 0.06)], 1.5, 5500, 0.24, 18, 7.0, 0.97)
crash("bump", 0.35, [(142, 0.35, 0.05), (263, 0.2, 0.04)], 1.0, 2600, 0.05, 0, 5.0, 0.9)
tune("solved", [(0.0, 659.3), (0.09, 987.8)], 0.7, 0.5)
tune("finished", [(0.0, 523.3), (0.12, 659.3), (0.24, 784.0), (0.36, 1046.5)], 1.3, 0.55)
# The same four notes as "finished", then up to a chord that's left to ring.
tune("act_done", [(0.0, 523.3), (0.13, 659.3), (0.26, 784.0), (0.39, 1046.5), (0.62, 784.0), (0.75, 1046.5),
                  (0.95, 523.3), (0.95, 784.0), (0.97, 1046.5), (0.99, 1318.5), (1.01, 1568.0)], 2.6, 0.6, ring=0.45)
tune("wrong", [(0.0, 220.0), (0.13, 185.0)], 0.5, 0.5, (1.0, 0.4, 0.2))
tune("failed", [(0.0, 293.7), (0.18, 233.1), (0.36, 174.6)], 1.1, 0.55, (1.0, 0.4, 0.2))
horn("horn_hatchback", [520])
horn("horn_sedan", [415, 520])
horn("horn_wagon", [330, 415])
C, D, E, F, A = 523.3, 587.3, 659.3, 698.5, 880.0
air_horn_tune("horn_van", 0.13, [
    (C, 1), (C, 1), (C, 1), (F, 3), (A, 2),
    (C, 1), (C, 1), (C, 1), (F, 3), (A, 2),
    (F, 3), (F, 1), (E, 1), (E, 1), (D, 1), (D, 1), (C, 4),
])
