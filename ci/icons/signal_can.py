#!/usr/bin/env python3
"""Paint the signal can's icon (assets/icons/signal_can.png).

Our own work: a dull steel canister with a purple band, its pin pulled and
purple smoke coming off the top, drawn at 4x and reduced.
`python3 ci/icons/signal_can.py`.
"""
import os
from PIL import Image, ImageDraw, ImageFilter

S = 4
N = 128 * S
OUT = os.path.join(os.path.dirname(__file__), "..", "..", "assets", "icons")

STEEL = (112, 118, 124, 255)
STEEL_HI = (176, 182, 188, 255)
STEEL_LO = (62, 66, 72, 255)
BAND = (134, 62, 190, 255)
BAND_HI = (184, 116, 232, 255)
BAND_LO = (82, 32, 124, 255)
INK = (20, 20, 24, 255)


def s(*v):
    return tuple(int(x * S) for x in v)


def smoke():
    """Billows off the mouth, soft at the edge and darker underneath."""
    im = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    puffs = [(66, 40, 13), (56, 30, 15), (74, 24, 16), (60, 14, 14), (84, 12, 12), (46, 18, 9)]
    for lay, (dx, dy, c) in enumerate([(2, 3, (92, 40, 140)), (0, 0, (152, 84, 208)), (-3, -3, (198, 146, 238))]):
        one = Image.new("RGBA", (N, N), (*c, 0))
        d = ImageDraw.Draw(one)
        for x, y, r in puffs:
            r -= lay * 3
            d.ellipse(s(x + dx - r, y + dy - r, x + dx + r, y + dy + r), fill=(*c, 235 - 40 * lay))
        im.alpha_composite(one.filter(ImageFilter.GaussianBlur((1.2 + lay) * S)))
    return im


def paint():
    im = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    shadow = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    ImageDraw.Draw(shadow).ellipse(s(32, 110, 98, 124), fill=(0, 0, 0, 110))
    im.alpha_composite(shadow.filter(ImageFilter.GaussianBlur(4 * S)))
    im.alpha_composite(smoke())
    d = ImageDraw.Draw(im)

    # The can: a body, a lit and a dark side, and a band round it.
    d.rounded_rectangle(s(42, 54, 86, 118), 6 * S, fill=STEEL, outline=INK, width=2 * S)
    d.rectangle(s(48, 58, 54, 114), fill=STEEL_HI)
    d.rectangle(s(76, 58, 83, 114), fill=STEEL_LO)
    d.rectangle(s(42, 74, 86, 98), fill=BAND, outline=INK, width=S)
    d.rectangle(s(48, 76, 54, 96), fill=BAND_HI)
    d.rectangle(s(76, 76, 83, 96), fill=BAND_LO)
    # The cap, its lever and the ring hanging off it.
    d.rounded_rectangle(s(52, 44, 76, 56), 3 * S, fill=STEEL_LO, outline=INK, width=2 * S)
    d.polygon([s(74, 46), s(92, 52), s(94, 76), s(89, 76), s(87, 57), s(74, 52)], fill=STEEL_HI, outline=INK)
    d.ellipse(s(28, 44, 50, 66), outline=INK, width=5 * S)
    d.ellipse(s(29, 45, 49, 65), outline=STEEL_HI, width=3 * S)
    return im.resize((128, 128), Image.LANCZOS)


paint().save(os.path.join(OUT, "signal_can.png"), optimize=True)
