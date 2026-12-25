#!/usr/bin/env python3
"""Paint the strange gear's icons (assets/icons/{humming_blade,still_helm,
bright_draught,warm_cell}.png): the longsword's, the coffee can's and the
tonic's, recoloured through a cold verdigris ramp, and the cell drawn here.
The gear wears the forged pieces' models until it has its own. `python3 ci/icons/strange_gear.py`.
"""
import os
from PIL import Image

OUT = os.path.join(os.path.dirname(__file__), "..", "..", "assets", "icons")
STOPS = [(0.0, (8, 22, 30)), (0.45, (60, 140, 150)), (0.8, (170, 235, 230)), (1.0, (250, 255, 250))]
# (source stem, new stem, gain on the source's luminance)
PAIRS = [
    ("longsword", "humming_blade", 1.25),
    ("coffee_can_helmet", "still_helm", 1.3),
    ("charcoal_tonic", "bright_draught", 1.6),
]


def ramp(t, stops=STOPS):
    for (a, ca), (b, cb) in zip(stops, stops[1:]):
        if t <= b:
            u = (t - a) / (b - a)
            return tuple(int(ca[i] + (cb[i] - ca[i]) * u) for i in range(3))
    return stops[-1][1]


LUT = [ramp(i / 255) for i in range(256)]

# The cell, drawn here: a ribbed pod split down one side, lit from inside.
EMBER = [(0.0, (24, 12, 16)), (0.4, (112, 40, 24)), (0.72, (240, 138, 52)), (1.0, (255, 242, 206))]


def cell(n=128, k=4):
    import math
    out = Image.new("RGBA", (n * k, n * k))
    px = out.load()
    turn = math.radians(-32)
    for y in range(n * k):
        for x in range(n * k):
            u, v = (x / (n * k) - 0.5) * 2, (y / (n * k) - 0.5) * 2
            a = u * math.cos(turn) + v * math.sin(turn)
            b = -u * math.sin(turn) + v * math.cos(turn)
            # A pod longer than wide, its ends drawn in, its ribs standing out.
            rib = math.cos(b * 17)
            half = 0.47 * max(0.0, 1 - (b / 0.86) ** 2) ** 0.42 * (1 + 0.045 * rib)
            if half <= 0:
                continue
            e = a / half
            if abs(e) < 1:
                round_ = (1 - e * e) ** 0.5
                lit = 0.16 + 0.26 * max(0.0, round_ * 0.6 - e * 0.55 - b * 0.3) + 0.05 * rib
                # The split, wandering, and the glow it throws on the hide.
                gap = abs(a - 0.07 * math.sin(b * 4.2) - 0.03) / (0.105 * max(0.0, 1 - (b / 0.7) ** 2) ** 0.8 + 1e-4)
                lit = max(lit, 1.0 - 0.32 * gap) if gap < 1 else lit + 0.42 * math.exp(-(gap - 1) * 0.55)
                edge = min(1.0, (1 - abs(e)) * half * n * 0.4)
                px[x, y] = ramp(max(0.0, min(1.0, lit)), EMBER) + (int(255 * edge),)
    out.resize((n, n), Image.LANCZOS).save(os.path.join(OUT, "warm_cell.png"), optimize=True)


cell()

for src, dst, gain in PAIRS:
    im = Image.open(os.path.join(OUT, src + ".png")).convert("RGBA")
    px = im.load()
    for y in range(im.height):
        for x in range(im.width):
            r, g, b, a = px[x, y]
            c = LUT[min(255, int((0.299 * r + 0.587 * g + 0.114 * b) * gain))]
            px[x, y] = (c[0], c[1], c[2], a)
    im.save(os.path.join(OUT, dst + ".png"), optimize=True)
