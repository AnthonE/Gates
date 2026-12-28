#!/usr/bin/env python3
"""Draw the hammer wheel's grade glyphs: planks, blocks, a riveted sheet.

    python3 ci/icons/grade_icons.py    # writes assets/icons/grade_*.png

The shape glyphs' family (`shape_icons.py`): the same canvas, stroke and
fading fill, white on transparent so the client tints them. A grade is what
a face is made of, so each is a wall's face seen square on. Needs `cairosvg`.
"""
import pathlib

import cairosvg

OUT = pathlib.Path(__file__).resolve().parent.parent.parent / "assets/icons"
PX = 128
STROKE = 6.5
FILL = 0.5
X0, X1, Y0, Y1 = 12.0, 116.0, 14.0, 114.0


def rect(x0, y0, x1, y1, r=4.0):
    return (
        f'<rect x="{x0:.2f}" y="{y0:.2f}" width="{x1 - x0:.2f}" '
        f'height="{y1 - y0:.2f}" rx="{r:.2f}"/>'
    )


def rows(n, gap):
    h = (Y1 - Y0 - gap * (n - 1)) / n
    return [(Y0 + i * (h + gap), Y0 + i * (h + gap) + h) for i in range(n)]


def dots(points, r):
    return "".join(f'<circle cx="{x:.2f}" cy="{y:.2f}" r="{r}"/>' for x, y in points)


def wood():
    """Three planks, their ends out of line, a nail at each end."""
    ends = [(X0, X1 - 9), (X0 + 9, X1), (X0, X1 - 5)]
    planks = [(a, y0, b, y1) for (a, b), (y0, y1) in zip(ends, rows(3, 6.5))]
    nails = [(x, (y0 + y1) / 2) for a, y0, b, y1 in planks for x in (a + 14, b - 14)]
    return "".join(rect(*p, r=3) for p in planks), dots(nails, 3.6)


def stone():
    """Three courses of blocks, every joint broken by the course above."""
    cuts = [[0.42], [0.24, 0.72], [0.5]]
    out = []
    for (y0, y1), cut in zip(rows(3, 6.5), cuts):
        xs = [X0 - 3.25] + [X0 + (X1 - X0) * c for c in cut] + [X1 + 3.25]
        out += [rect(a + 3.25, y0, b - 3.25, y1, r=8) for a, b in zip(xs, xs[1:])]
    return "".join(out), ""


def metal():
    """Two sheets lapped at a seam, riveted down every edge."""
    seam = (X0 + X1) / 2
    xs = (X0 + 14, seam - 14, seam + 14, X1 - 14)
    ys = (Y0 + 15, (Y0 + Y1) / 2, Y1 - 15)
    return (
        rect(X0, Y0, X1, Y1, r=5)
        + f'<path fill="none" d="M{seam:.2f} {Y0:.2f}V{Y1:.2f}"/>',
        dots([(x, y) for x in xs for y in ys], 4.8),
    )


def svg(outline, solid):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {PX} {PX}">'
        f'<defs><linearGradient id="f" gradientUnits="userSpaceOnUse" x1="0" '
        f'y1="{Y0 + (Y1 - Y0) * 0.35:.2f}" x2="0" y2="{Y1:.2f}">'
        f'<stop offset="0" stop-color="#fff" stop-opacity="0"/>'
        f'<stop offset="1" stop-color="#fff" stop-opacity="{FILL}"/>'
        f"</linearGradient></defs>"
        f'<g fill="url(#f)" stroke="#fff" stroke-width="{STROKE}" '
        f'stroke-linejoin="round" stroke-linecap="round">{outline}</g>'
        f'<g fill="#fff">{solid}</g>'
        "</svg>"
    )


if __name__ == "__main__":
    for name, draw in (("wood", wood), ("stone", stone), ("metal", metal)):
        cairosvg.svg2png(
            bytestring=svg(*draw()).encode(),
            write_to=str(OUT / f"grade_{name}.png"),
            output_width=PX,
            output_height=PX,
        )
    print(f"drew the grade glyphs into {OUT}")
