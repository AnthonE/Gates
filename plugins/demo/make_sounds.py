#!/usr/bin/env python3
"""The demo's sounds, made by rule: the same bytes every run."""
import math, random, struct, wave
from pathlib import Path

HZ = 24000
OUT = Path(__file__).parent / "assets"
rng = random.Random(7)


def save(name, secs, f):
    n = int(HZ * secs)
    s = [f(i / HZ) for i in range(n)]
    top = max(map(abs, s)) or 1
    with wave.open(str(OUT / name), "wb") as w:
        w.setparams((1, 2, HZ, n, "NONE", ""))
        w.writeframes(b"".join(struct.pack("<h", int(v / top * 29000)) for v in s))


def noise(hz):
    """Noise through a one-pole low-pass whose corner is hz(t)."""
    y = 0.0

    def f(t):
        nonlocal y
        y += (1 - math.exp(-math.tau * hz(t) / HZ)) * (rng.uniform(-1, 1) - y)
        return y

    return f


boom = noise(lambda t: 2500 * math.exp(-6 * t) + 90)
save("boom.wav", 1.4, lambda t: math.exp(-3.2 * t) * boom(t) * 3
     + 0.8 * math.exp(-5 * t) * math.sin(math.tau * (38 * t + 14 * (1 - math.exp(-9 * t)) / 9 * 9)))
hit = noise(lambda t: 7000)
save("hit.wav", 0.22, lambda t: math.exp(-38 * t) * hit(t)
     + 0.5 * math.exp(-22 * t) * (math.sin(math.tau * 2310 * t) + 0.6 * math.sin(math.tau * 3970 * t)))
save("chime.wav", 0.6, lambda t: sum(
    (t > d) * math.exp(-8 * max(0, t - d)) * math.sin(math.tau * f * t)
    for d, f in ((0, 988), (0.07, 1319), (0.14, 1976))))
splash = noise(lambda t: 1200 + 3500 * math.exp(-9 * t))
save("splash.wav", 0.5, lambda t: min(1, t * 60) * math.exp(-8 * t) * splash(t))
# One second at whole cycles, so it loops without a seam.
save("hum.wav", 1.0, lambda t: math.sin(math.tau * 110 * t) + 0.5 * math.sin(math.tau * 220 * t)
     + 0.3 * math.sin(math.tau * 331 * t))
