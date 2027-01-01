#!/usr/bin/env python3
"""Put numbers on a screenshot, beside a picture you wish it looked like.

    python3 score.py mine.png reference.jpg …

Every picture is brought to 1280 wide first, so they compare. Needs Pillow
and numpy. What each column means is in README.md, "Score it".
"""
import sys

import numpy as np
from PIL import Image


def score(path):
    im = Image.open(path).convert("RGB")
    im = im.resize((1280, round(im.height * 1280 / im.width)), Image.LANCZOS)
    a = np.asarray(im).astype(np.float32)
    luma = a @ np.array([0.299, 0.587, 0.114], np.float32)
    h = len(a)
    near = a[h - int(h * 0.35):]
    top, low = near.max(2), near.min(2)
    # A step between neighbours along their own colour is light and shade;
    # across it, the hue jumped: noise.
    step = np.diff(near, axis=1)
    mean = near[:, :-1] + near[:, 1:]
    unit = mean / np.maximum(np.linalg.norm(mean, axis=2, keepdims=True), 1e-6)
    along = (step * unit).sum(2)
    across = np.linalg.norm(step - along[..., None] * unit, axis=2)
    return (
        *np.percentile(luma, (10, 50, 90)),
        luma[: h // 4].mean(),
        100 * ((top - low) / np.maximum(top, 1)).mean(),
        np.abs(np.diff(luma[h - int(h * 0.35):], axis=1)).mean(),
        across.mean() / max(np.abs(along).mean(), 1e-6),
    )


if len(sys.argv) < 2:
    sys.exit(__doc__)
print(f"{'':28}{'darks':>7}{'middle':>8}{'lights':>8}{'sky':>7}{'colour%':>9}{'grain':>7}{'noise':>7}")
for p in sys.argv[1:]:
    d, m, l, s, c, g, n = score(p)
    print(f"{p[-27:]:28}{d:7.0f}{m:8.0f}{l:8.0f}{s:7.0f}{c:9.0f}{g:7.1f}{n:7.2f}")
