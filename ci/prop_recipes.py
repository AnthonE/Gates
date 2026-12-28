"""The objects `ci/prop_kit.py` builds. One function per model; each places
parts on a `Kit` in Blender space (metres, Z up, a deployable's front
toward −Y). `size` is the `DEPLOY` row (w, h, d) a deployable is fitted
inside; a held item's height is whatever it measures, and its `HELD_MODELS`
row restates it.
"""
import math

RECIPES = {}


def recipe(name, out, kind="deploy", size=None, tex=1024):
    def deco(fn):
        RECIPES[name] = dict(fn=fn, out=out, kind=kind, size=size, tex=tex)
        return fn
    return deco


# ── deployables ─────────────────────────────────────────────────────────────

@recipe("furnace", "models/deploy/furnace.glb", size=(1.56, 1.14, 1.02))
def furnace(k):
    # Plinth, a stacked-stone body and a narrower hood, all stone.
    k.box((1.06, 0.80, 0.08), (0, 0, 0.04), "stone", bevel=0.02, segs=2)
    k.box((0.96, 0.70, 0.50), (0, 0, 0.33), "stone", bevel=0.035, segs=2)
    k.box((0.80, 0.58, 0.14), (0, 0.02, 0.65), "stone", bevel=0.035, segs=2)
    # Iron straps round the body.
    for z in (0.17, 0.50):
        k.box((0.98, 0.72, 0.035), (0, 0, z), "iron", bevel=0.004)
    # Chimney, back left, with a lip.
    k.cyl(0.11, 0.26, (-0.2, 0.12, 0.82), "iron", r2=0.09, n=14)
    k.torus(0.095, 0.018, (-0.2, 0.12, 0.95 - 0.018), "iron", n=14, m=6)
    # The mouth: an iron frame and a closed door with vent slots — an open
    # door would stand proud of the row and shrink the whole model to fit.
    for x in (-0.22, 0.22):
        k.box((0.04, 0.04, 0.32), (x, -0.36, 0.32), "iron", bevel=0.004)
    for z in (0.18, 0.46):
        k.box((0.48, 0.04, 0.04), (0, -0.36, z), "iron", bevel=0.004)
    k.box((0.40, 0.025, 0.24), (0, -0.37, 0.32), "rusty", bevel=0.004)
    for z in (0.28, 0.32, 0.36):
        k.box((0.26, 0.006, 0.016), (0.02, -0.384, z), "soot", bevel=0.0)
    for x in (-0.14, 0.14):
        k.cyl(0.02, 0.03, (-0.18, -0.385, 0.32 + x * 0.6), "dark", axis="Y", n=8)
    k.cyl(0.012, 0.05, (0.15, -0.40, 0.32), "dark", axis="Y", n=8)
    # Ash tray under the mouth.
    k.box((0.36, 0.08, 0.05), (0, -0.41, 0.105), "iron", bevel=0.004)
    # A charcoal bin against the right side.
    k.box((0.24, 0.40, 0.26), (0.62, -0.05, 0.13), "darkwood", bevel=0.01)
    k.box((0.20, 0.36, 0.04), (0.62, -0.05, 0.25), "char", bevel=0.0)
    for i in range(5):
        k.ball(0.035, (0.56 + (i % 3) * 0.05, -0.15 + i * 0.05, 0.28), "char", n=6)


@recipe("recycler", "models/deploy/recycler.glb", size=(1.69, 1.495, 1.17))
def recycler(k):
    # Squat painted machine on a steel skid; the hopper is the silhouette.
    for x in (-0.5, 0.5):
        for y in (-0.3, 0.3):
            k.box((0.1, 0.1, 0.06), (x, y, 0.03), "dark", bevel=0.006)
    k.box((1.16, 0.78, 0.08), (0, 0, 0.10), "dark", bevel=0.006)
    k.box((1.04, 0.70, 0.60), (0, 0, 0.44), "green", bevel=0.025, segs=2)
    k.box((1.06, 0.72, 0.05), (0, 0, 0.72), "dark", bevel=0.006)
    # Hopper: a square funnel, open, with a floor. n=4 lathe turned 45°.
    k.lathe([(0.30, 0.74), (0.52, 1.08), (0.49, 1.08), (0.27, 0.77), (0.0, 0.77)],
            surf="yellow", n=4, rot=(0, 0, 45))
    k.lathe([(0.535, 1.075), (0.535, 1.10), (0.49, 1.10), (0.49, 1.075)], surf="dark", n=4, rot=(0, 0, 45))
    # Warning band across the front: alternating yellow and black.
    for i in range(10):
        k.box((0.1, 0.012, 0.06), (-0.45 + i * 0.1, -0.354, 0.66), "yellow" if i % 2 else "rubber", bevel=0.0)
    # Flywheel on the right side.
    k.torus(0.22, 0.025, (0.56, 0.0, 0.46), "iron", axis="X", n=24, m=6)
    for a in range(0, 180, 45):
        k.box((0.02, 0.42, 0.03), (0.56, 0, 0.46), "iron", rot=(a, 0, 0), bevel=0.003)
    k.cyl(0.05, 0.08, (0.56, 0, 0.46), "dark", axis="X", n=12)
    k.cyl(0.015, 0.14, (0.62, 0.0, 0.62), "dark", axis="X", n=8)
    # Output chute at the front, sloping down, with cheeks.
    k.box((0.42, 0.24, 0.025), (0, -0.44, 0.24), "sheet", rot=(-25, 0, 0), bevel=0.003)
    for x in (-0.21, 0.21):
        k.box((0.02, 0.24, 0.08), (x, -0.44, 0.27), "sheet", rot=(-25, 0, 0), bevel=0.003)
    k.box((0.46, 0.02, 0.16), (0, -0.355, 0.32), "soot", bevel=0.0)
    # Big red button and a lever on the left.
    k.cyl(0.05, 0.03, (-0.35, -0.36, 0.48), "dark", axis="Y", n=14)
    k.cyl(0.035, 0.03, (-0.35, -0.38, 0.48), "red", axis="Y", n=14)
    k.box((0.05, 0.06, 0.05), (-0.55, 0.0, 0.40), "dark", bevel=0.004)
    k.cyl(0.012, 0.28, (-0.6, 0.0, 0.52), "steel", rot=(0, -20, 0), n=8)
    k.ball(0.03, (-0.65, 0.0, 0.65), "rubber", n=8)
    # Exhaust stack at the back.
    k.cyl(0.05, 0.36, (0.32, 0.26, 0.86), "rusty", n=12)
    k.cyl(0.065, 0.04, (0.32, 0.26, 1.04), "dark", n=12)
    # Rivets on the front corners.
    for x in (-0.48, 0.48):
        for z in (0.2, 0.62):
            k.cyl(0.012, 0.01, (x, -0.352, z), "steel", axis="Y", n=6, bevel=0.0)


@recipe("research_table", "models/deploy/research_table.glb", size=(1.8, 0.96, 0.96))
def research_table(k):
    top = 0.66
    k.box((1.46, 0.72, 0.05), (0, 0, top - 0.025), "darkwood", bevel=0.008)
    for x in (-0.66, 0.66):
        for y in (-0.32, 0.32):
            k.box((0.06, 0.06, top - 0.05), (x, y, (top - 0.05) / 2), "iron", bevel=0.004)
    for y in (-0.32, 0.32):
        k.box((1.30, 0.04, 0.05), (0, y, 0.12), "iron", bevel=0.004)
    k.box((1.32, 0.64, 0.025), (0, 0, 0.16), "planks", bevel=0.004)
    k.box((0.3, 0.22, 0.2), (-0.4, 0.05, 0.27), "darkwood", bevel=0.01)
    # On top: papers, a blueprint, an open book, calipers, a vice, a lamp.
    for i, (x, y, a) in enumerate([(-0.35, -0.12, 8), (-0.28, -0.05, -14), (-0.42, 0.02, 21)]):
        k.box((0.21, 0.297, 0.003), (x, y, top + 0.002 + i * 0.003), "paper", rot=(0, 0, a), bevel=0.0)
    k.box((0.42, 0.30, 0.003), (0.08, -0.08, top + 0.002), "blueprint", rot=(0, 0, -4), bevel=0.0)
    k.box((0.34, 0.24, 0.012), (0.10, 0.20, top + 0.006), "leather", rot=(0, 0, 10), bevel=0.002)
    for s in (-1, 1):
        k.box((0.155, 0.22, 0.012), (0.10 + s * 0.08, 0.20, top + 0.018), "paper", rot=(0, s * -6, 10), bevel=0.001)
    k.box((0.012, 0.16, 0.004), (0.32, -0.15, top + 0.003), "steel", rot=(0, 0, 30), bevel=0.0)
    k.box((0.04, 0.012, 0.004), (0.33, -0.08, top + 0.003), "steel", rot=(0, 0, 30), bevel=0.0)
    # Vice clamped over the front-right edge.
    vx = 0.55
    k.box((0.16, 0.12, 0.05), (vx, -0.30, top + 0.025), "blue", bevel=0.006)
    k.box((0.16, 0.04, 0.08), (vx, -0.36, top + 0.09), "blue", bevel=0.006)
    k.box((0.16, 0.04, 0.08), (vx, -0.27, top + 0.09), "blue", bevel=0.006)
    k.cyl(0.012, 0.10, (vx, -0.36, top + 0.07), "steel", axis="Y", n=8)
    k.cyl(0.008, 0.14, (vx, -0.405, top + 0.07), "steel", axis="X", n=6)
    # Lamp: a weighted base, an arm, a shade.
    k.cyl(0.07, 0.02, (-0.58, 0.24, top + 0.01), "dark", n=14)
    k.cyl(0.008, 0.12, (-0.58, 0.24, top + 0.08), "dark", n=6)
    k.lathe([(0.0, 0.0), (0.02, 0.0), (0.06, -0.06), (0.055, -0.06), (0.0, -0.005)], at=(-0.55, 0.20, top + 0.13),
            surf="green", n=14, rot=(25, 0, -40))


@recipe("workbench2", "models/deploy/workbench2.glb", size=(1.92, 1.2, 0.96))
def workbench2(k):
    # The wood bench grown a tool board: wood frame, metal fittings.
    top = 0.80
    k.box((1.56, 0.66, 0.06), (0, -0.05, top - 0.03), "planks", bevel=0.008)
    for x in (-0.72, 0.72):
        for y in (-0.32, 0.22):
            k.box((0.08, 0.08, top - 0.06), (x, y, (top - 0.06) / 2), "wood", bevel=0.006)
            k.box((0.09, 0.09, 0.06), (x, y, 0.03), "iron", bevel=0.004)
    for y in (-0.32, 0.22):
        k.box((1.40, 0.05, 0.08), (0, y, 0.2), "wood", bevel=0.005)
    k.box((1.40, 0.52, 0.03), (0, -0.05, 0.25), "planks", bevel=0.004)
    # Back board, steel corner plates, a shelf, and tools on pegs.
    k.box((1.56, 0.04, 0.20), (0, 0.30, 0.90), "planks", bevel=0.005)
    for x in (-0.74, 0.74):
        k.box((0.06, 0.06, 0.24), (x, 0.30, 0.88), "wood", bevel=0.005)
        k.box((0.07, 0.07, 0.07), (x, -0.36, top - 0.035), "iron", bevel=0.004)
    k.box((1.5, 0.12, 0.025), (0, 0.24, 0.99), "wood", bevel=0.004)
    # A saw, a wrench, a coil of rope on the board.
    k.slab([(-0.18, 0), (0.12, 0), (0.12, 0.08), (-0.18, 0.05)], 0.004, (-0.4, 0.275, 0.86), "steel", bevel=0.0)
    k.box((0.07, 0.025, 0.08), (-0.6, 0.275, 0.89), "wood", bevel=0.006)
    k.box((0.02, 0.01, 0.16), (0.2, 0.275, 0.88), "steel", rot=(0, 20, 0), bevel=0.002)
    k.torus(0.08, 0.018, (0.5, 0.27, 0.88), "rope", axis="Y", n=16, m=6)
    # On the top: a vice and a few planks.
    k.box((0.14, 0.12, 0.06), (0.55, -0.28, top + 0.03), "iron", bevel=0.005)
    k.box((0.14, 0.035, 0.07), (0.55, -0.34, top + 0.095), "iron", bevel=0.005)
    k.box((0.14, 0.035, 0.07), (0.55, -0.24, top + 0.095), "iron", bevel=0.005)
    k.cyl(0.01, 0.08, (0.55, -0.36, top + 0.08), "steel", axis="Y", n=8)
    for i in range(3):
        k.box((0.7, 0.12, 0.025), (-0.25 + i * 0.03, -0.12 + i * 0.13, top + 0.0125 + 0.002 * i), "wood",
              rot=(0, 0, 3 - i * 4), bevel=0.003)


@recipe("workbench3", "models/deploy/workbench3.glb", size=(2.07, 1.265, 0.92))
def workbench3(k):
    # The machine bench: a steel table with a drill press and a grinder.
    top = 0.84
    k.box((1.76, 0.76, 0.05), (0, 0, top - 0.025), "sheet", bevel=0.006)
    for x in (-0.82, 0.82):
        for y in (-0.33, 0.33):
            k.box((0.07, 0.07, top - 0.05), (x, y, (top - 0.05) / 2), "green", bevel=0.005)
    k.box((1.70, 0.70, 0.04), (0, 0, 0.18), "dark", bevel=0.004)
    # A drawer cabinet under the left end.
    k.box((0.5, 0.62, 0.52), (-0.5, 0.02, 0.48), "green", bevel=0.012)
    for z in (0.36, 0.6):
        k.box((0.44, 0.01, 0.2), (-0.5, -0.295, z), "green", bevel=0.004)
        k.box((0.14, 0.02, 0.02), (-0.5, -0.31, z + 0.06), "steel", bevel=0.003)
    # Drill press, back right: base, column, head, motor, chuck, handles.
    dx, dy = 0.45, 0.12
    k.box((0.26, 0.30, 0.04), (dx, dy, top + 0.02), "dark", bevel=0.006)
    k.cyl(0.03, 0.26, (dx, dy + 0.09, top + 0.17), "steel", n=12)
    k.box((0.16, 0.30, 0.10), (dx, dy, top + 0.20), "green", bevel=0.015)
    k.cyl(0.055, 0.12, (dx, dy + 0.18, top + 0.22), "dark", axis="Y", n=14)
    k.cyl(0.02, 0.06, (dx, dy - 0.08, top + 0.12), "steel", n=10)
    k.cyl(0.006, 0.05, (dx, dy - 0.08, top + 0.07), "steel", n=6)
    for a in (0, 120, 240):
        k.cyl(0.006, 0.14, (dx + 0.12, dy - 0.02, top + 0.2), "steel", axis="Y", rot=(0, 0, a - 30), n=6)
    # Bench grinder, front left of the top.
    gx = -0.2
    k.box((0.10, 0.12, 0.10), (gx, -0.18, top + 0.07), "green", bevel=0.012)
    for s in (-1, 1):
        k.cyl(0.07, 0.025, (gx + s * 0.10, -0.18, top + 0.12), "concrete", axis="X", n=16)
        k.lathe([(0.075, -0.02), (0.08, -0.02), (0.08, 0.02), (0.075, 0.02)], (gx + s * 0.10, -0.18, top + 0.12),
                "dark", axis="X", n=16)
    # Back rail with hanging wrenches and a steel back panel.
    k.box((1.76, 0.03, 0.22), (0, 0.37, 0.98), "sheet", bevel=0.004)
    for i in range(4):
        k.box((0.018, 0.008, 0.14 - i * 0.02), (-0.7 + i * 0.07, 0.35, 0.96), "steel", bevel=0.002)


@recipe("box_large", "models/deploy/box_large.glb", size=(1.9, 0.9, 0.9))
def box_large(k):
    # A long plank chest: skids, board walls between corner posts, a flat lid
    # overhanging the front, two iron straps and a hasp.
    for y in (-0.31, 0.31):
        k.box((1.80, 0.09, 0.08), (0, y, 0.04), "darkwood", bevel=0.006)
    k.box((1.80, 0.76, 0.64), (0, 0, 0.40), "planks", bevel=0.004)
    # A board along the foot and the head of each wall.
    for z in (0.145, 0.665):
        for y in (-0.39, 0.39):
            k.box((1.70, 0.03, 0.11), (0, y, z), "wood", bevel=0.006)
        for x in (-0.905, 0.905):
            k.box((0.03, 0.72, 0.11), (x, 0, z), "wood", bevel=0.006)
    # Corner posts shod in iron.
    for x in (-0.875, 0.875):
        for y in (-0.36, 0.36):
            k.box((0.10, 0.10, 0.66), (x, y, 0.41), "wood", bevel=0.010, segs=2)
            k.box((0.112, 0.112, 0.09), (x, y, 0.125), "iron", bevel=0.004)
            k.box((0.112, 0.112, 0.06), (x, y, 0.70), "iron", bevel=0.004)
    # The lid: boards across it between two rails, one a hair proud of the next.
    k.box((1.86, 0.80, 0.05), (0, 0, 0.765), "darkwood", bevel=0.004)
    for i in range(11):
        k.box((0.168, 0.82, 0.075), (-0.86 + i * 0.172, 0, 0.835 + (0.005 if i % 2 else 0.0)),
              "wood", bevel=0.008, segs=2)
    for y in (-0.42, 0.42):
        k.box((1.90, 0.03, 0.13), (0, y, 0.80), "wood", bevel=0.006)
    # Straps: over the lid, down the front and back, riveted.
    for x in (-0.58, 0.58):
        k.box((0.075, 0.88, 0.012), (x, 0, 0.884), "iron", bevel=0.003)
        for y in (-1, 1):
            k.box((0.075, 0.012, 0.14), (x, y * 0.438, 0.812), "iron", bevel=0.003)
            k.box((0.075, 0.012, 0.62), (x, y * 0.410, 0.405), "iron", bevel=0.003)
            for z in (0.15, 0.40, 0.64):
                k.ball(0.013, (x, y * 0.416, z), "steel", n=8)
        for y in (-0.34, -0.11, 0.11, 0.34):
            k.ball(0.013, (x, y, 0.889), "steel", n=8)
    # Hinge knuckles behind, the hasp's plate in front.
    for x in (-0.58, 0.58):
        k.cyl(0.016, 0.12, (x, 0.432, 0.735), "iron", axis="X", n=10)
    k.box((0.16, 0.010, 0.21), (0, -0.439, 0.745), "iron", bevel=0.003)
    k.box((0.12, 0.012, 0.16), (0, -0.408, 0.58), "iron", bevel=0.003)
    # Rope handles on the ends.
    for x in (-1, 1):
        k.tube([(x * 0.905, -0.13, 0.52), (x * 0.930, -0.10, 0.45), (x * 0.934, 0.0, 0.42),
                (x * 0.930, 0.10, 0.45), (x * 0.905, 0.13, 0.52)], 0.014, "rope", n=8)


# ── electricity (`sim_core::power`) ─────────────────────────────────────────
# Rows 24–30 of DEPLOY, greyboxes until these. Scrap-built like the rest of
# the base: tube frames, painted sheet, brass terminals, rubber cable.

@recipe("generator", "models/deploy/generator.glb", size=(1.0, 0.8, 0.6))
def generator(k):
    # Tube frame on rubber feet, carrying a tray.
    for x in (-0.46, 0.46):
        for y in (-0.26, 0.26):
            k.cyl(0.018, 0.74, (x, y, 0.39), "steel", n=10)
            k.cyl(0.03, 0.04, (x, y, 0.02), "rubber", n=10, bevel=0.0)
    for y in (-0.26, 0.26):
        for z in (0.06, 0.76):
            k.box((0.96, 0.036, 0.036), (0, y, z), "steel", bevel=0.004)
    for x in (-0.46, 0.46):
        for z in (0.06, 0.76):
            k.box((0.036, 0.56, 0.036), (x, 0, z), "steel", bevel=0.004)
    k.box((0.92, 0.52, 0.03), (0, 0, 0.095), "dark", bevel=0.004)
    # Engine block, finned head and the pull-start on its left end.
    k.box((0.42, 0.40, 0.30), (-0.15, 0, 0.26), "dark", bevel=0.012, segs=2)
    k.box((0.30, 0.26, 0.10), (-0.15, 0, 0.46), "dark", bevel=0.008)
    for i in range(5):
        k.box((0.33, 0.29, 0.010), (-0.15, 0, 0.415 + i * 0.022), "steel", bevel=0.0)
    k.cyl(0.13, 0.06, (-0.39, 0.05, 0.30), "red", axis="X", n=20)
    k.cyl(0.04, 0.02, (-0.43, 0.05, 0.30), "dark", axis="X", n=12)
    k.box((0.05, 0.03, 0.03), (-0.43, 0.05, 0.40), "rubber", bevel=0.004)
    # Alternator on the right: a green can with a vented end cap.
    k.cyl(0.15, 0.30, (0.20, 0.02, 0.27), "green", axis="X", n=20, bevel=0.008)
    k.cyl(0.12, 0.04, (0.37, 0.02, 0.27), "dark", axis="X", n=20)
    for z in (0.21, 0.27, 0.33):
        k.box((0.012, 0.16, 0.02), (0.395, 0.02, z), "rubber", bevel=0.0)
    # Fuel tank over everything, hazard band on its front, filler cap.
    k.box((0.60, 0.44, 0.18), (0, 0, 0.62), "red", bevel=0.03, segs=3)
    for i in range(6):
        k.box((0.1, 0.012, 0.05), (-0.25 + i * 0.1, -0.225, 0.60), "yellow" if i % 2 else "rubber", bevel=0.0)
    k.cyl(0.04, 0.03, (0.15, -0.10, 0.725), "dark", n=14)
    # Control panel on the front: two outlets and a switch.
    k.box((0.26, 0.03, 0.18), (0.28, -0.285, 0.40), "dark", bevel=0.004)
    for x in (0.22, 0.34):
        k.cyl(0.022, 0.02, (x, -0.305, 0.43), "plastic", axis="Y", n=12, bevel=0.0)
    k.cyl(0.015, 0.02, (0.28, -0.305, 0.345), "red", axis="Y", n=10, bevel=0.0)
    # Muffler and tail pipe along the back.
    k.cyl(0.06, 0.28, (-0.10, 0.22, 0.52), "rusty", axis="X", n=14)
    k.cyl(0.02, 0.08, (0.08, 0.22, 0.52), "rusty", axis="X", n=10)
    k.tube([(-0.15, 0.20, 0.41), (-0.15, 0.22, 0.46)], 0.025, "rusty", n=10)


@recipe("solar", "models/deploy/solar.glb", size=(1.6, 1.2, 1.0))
def solar(k):
    # A 1.56 x 1.10 panel tilted 35° to face the front, on a steel A-frame.
    tilt = 35.0
    s, c = math.sin(math.radians(tilt)), math.cos(math.radians(tilt))
    at = (0.0, 0.0, 0.80)

    def on_panel(u, v, off):
        return (at[0] + u, at[1] + v * c - off * s, at[2] + v * s + off * c)

    def panel_box(size, u, v, off, surf, bevel=0.0):
        k.box(size, on_panel(u, v, off), surf, rot=(tilt, 0, 0), bevel=bevel)

    # `off` runs along the panel's normal, toward the sky and the front.
    panel_box((1.56, 1.10, 0.04), 0, 0, 0, "steel", bevel=0.004)
    panel_box((1.50, 1.04, 0.006), 0, 0, 0.022, "cells")
    for i in range(1, 6):
        panel_box((0.008, 1.04, 0.004), -0.75 + i * 0.25, 0, 0.026, "white")
    for j in range(1, 4):
        panel_box((1.50, 0.008, 0.004), 0, -0.52 + j * 0.26, 0.026, "white")
    # Legs: tall at the back, short at the front, rails between, feet plates.
    for x in (-0.60, 0.60):
        k.box((0.04, 0.04, 1.04), (x, 0.40, 0.52), "steel", bevel=0.003)
        k.box((0.04, 0.04, 0.50), (x, -0.40, 0.25), "steel", bevel=0.003)
        k.box((0.03, 0.80, 0.03), (x, 0.0, 0.10), "steel", bevel=0.003)
        for y in (-0.40, 0.40):
            k.box((0.12, 0.12, 0.02), (x, y, 0.01), "dark", bevel=0.003)
    k.box((1.24, 0.03, 0.03), (0, 0.40, 0.50), "steel", bevel=0.003)
    k.box((1.24, 0.03, 0.03), (0, -0.40, 0.25), "steel", bevel=0.003)
    # Junction box under the panel, its cable down a back leg.
    k.box((0.18, 0.12, 0.06), (0.30, 0.30, 0.95), "dark", bevel=0.004)
    k.tube([(0.30, 0.30, 0.93), (0.45, 0.36, 0.86), (0.58, 0.40, 0.75), (0.58, 0.40, 0.10)],
           0.009, "rubber", n=8)


@recipe("battery", "models/deploy/battery.glb", size=(0.6, 0.5, 0.4), tex=512)
def battery(k):
    # Deep-cycle cell: green case, dark lid, lead posts under brass nuts.
    k.box((0.58, 0.38, 0.40), (0, 0, 0.20), "green", bevel=0.012, segs=2)
    k.box((0.60, 0.40, 0.03), (0, 0, 0.415), "dark", bevel=0.006)
    for x in (-0.19, 0.19):
        k.cyl(0.025, 0.05, (x, -0.05, 0.455), "steel", n=12)
        k.cyl(0.03, 0.02, (x, -0.05, 0.49), "brass", n=6, bevel=0.0)
    k.tube([(-0.19, -0.05, 0.47), (-0.27, -0.05, 0.45), (-0.305, -0.05, 0.30)], 0.012, "rubber", n=8)
    k.tube([(0.19, -0.05, 0.47), (0.27, -0.05, 0.45), (0.305, -0.05, 0.30)], 0.012, "red", n=8)
    for i in range(6):
        k.cyl(0.018, 0.012, (-0.20 + i * 0.08, 0.10, 0.436), "dark", n=10, bevel=0.0)
    for x in (-0.30, 0.30):
        for z in (0.12, 0.20, 0.28):
            k.box((0.006, 0.30, 0.02), (x, 0, z), "rubber", bevel=0.0)
    k.box((0.30, 0.004, 0.14), (0, -0.192, 0.22), "white", bevel=0.0)
    k.box((0.30, 0.004, 0.03), (0, -0.193, 0.27), "red", bevel=0.0)


@recipe("switch", "models/deploy/switch.glb", size=(0.25, 0.3, 0.15), tex=512)
def switch(k):
    # Knife switch in a wall box: back plate, box, a short lever, terminals.
    k.box((0.25, 0.01, 0.30), (0, 0.07, 0.15), "steel", bevel=0.002)
    k.box((0.22, 0.08, 0.26), (0, 0.03, 0.14), "dark", bevel=0.006)
    k.box((0.08, 0.006, 0.16), (0, -0.013, 0.14), "steel", bevel=0.0)
    s, c = math.sin(math.radians(35)), math.cos(math.radians(35))
    k.cyl(0.012, 0.055, (0, -0.015 - 0.0275 * c, 0.13 + 0.0275 * s), "steel", axis="Y", rot=(-35, 0, 0), n=8)
    k.ball(0.014, (0, -0.015 - 0.055 * c, 0.13 + 0.055 * s), "red", n=10)
    for x in (-0.05, 0.05):
        k.cyl(0.012, 0.03, (x, 0.03, 0.015), "brass", n=8, bevel=0.0)
    for x in (-0.09, 0.09):
        for z in (0.03, 0.25):
            k.cyl(0.006, 0.004, (x, -0.012, z), "steel", axis="Y", n=6, bevel=0.0)
    k.cyl(0.01, 0.006, (0.07, -0.013, 0.24), "red", axis="Y", n=8, bevel=0.0)
    k.box((0.05, 0.003, 0.02), (-0.06, -0.012, 0.24), "white", bevel=0.0)


def _junction(k, paint, band, front, back):
    # A junction box on a mounting plate: `front` brass ports toward −Y,
    # `back` toward +Y, a painted band across the lid, one indicator.
    k.box((0.30, 0.16, 0.012), (0, 0, 0.006), "steel", bevel=0.002)
    k.box((0.26, 0.14, 0.14), (0, 0, 0.082), paint, bevel=0.008, segs=2)
    k.box((0.10, 0.14, 0.004), (0, 0, 0.154), band, bevel=0.0)
    for x in (-0.11, 0.11):
        for y in (-0.055, 0.055):
            k.cyl(0.006, 0.004, (x, y, 0.154), "steel", n=6, bevel=0.0)
    for n, y, sign in ((front, -0.085, -1), (back, 0.085, 1)):
        for i in range(n):
            x = (i - (n - 1) / 2) * 0.08
            k.cyl(0.025, 0.012, (x, y - sign * 0.012, 0.08), "steel", axis="Y", n=12, bevel=0.0)
            k.cyl(0.02, 0.04, (x, y, 0.08), "brass", axis="Y", n=12, bevel=0.0)
    k.cyl(0.008, 0.006, (0.10, -0.072, 0.13), "kgreen", axis="Y", n=8, bevel=0.0)


@recipe("splitter", "models/deploy/splitter.glb", size=(0.3, 0.2, 0.2), tex=512)
def splitter(k):
    _junction(k, "dark", "yellow", front=3, back=1)


@recipe("combiner", "models/deploy/combiner.glb", size=(0.3, 0.2, 0.2), tex=512)
def combiner(k):
    _junction(k, "green", "white", front=1, back=3)


@recipe("light", "models/deploy/light.glb", size=(0.4, 0.15, 0.4), tex=512)
def light(k):
    # Bulkhead lamp: a round plate, a glass dome in a steel cage. Flat, so it
    # reads the same on a floor cell today and under a ceiling tomorrow.
    k.cyl(0.20, 0.02, (0, 0, 0.01), "dark", n=24)
    k.cyl(0.16, 0.02, (0, 0, 0.03), "steel", n=24)
    # The dome is a lathe, not a ball: a ball's lower half would hang below
    # the plate and the fit would shrink the whole lamp to keep it in row.
    k.lathe([(0.15, 0.03), (0.146, 0.06), (0.13, 0.09), (0.10, 0.115), (0.06, 0.135), (0.0, 0.14)],
            surf="glass", n=20)
    k.torus(0.15, 0.006, (0, 0, 0.05), "steel", n=20, m=6)
    k.torus(0.11, 0.006, (0, 0, 0.10), "steel", n=20, m=6)
    for i in range(6):
        a = i * 60.0
        r = 0.135
        k.box((0.01, 0.01, 0.11), (r * math.cos(math.radians(a)), r * math.sin(math.radians(a)), 0.075),
              "steel", rot=(0, -28, a), bevel=0.0)


# ── held items ──────────────────────────────────────────────────────────────
# Authored standing: the grip on the Z axis (x = y = 0), foot at z = 0, a
# head's long axis along +X (`ui::hold::HAFTED_LAY`'s assumption).

@recipe("metal_hatchet", "models/held/metal_hatchet.glb", kind="held")
def metal_hatchet(k):
    k.lathe([(0.0, 0.0), (0.019, 0.0), (0.021, 0.02), (0.016, 0.08), (0.015, 0.30), (0.0105, 0.46),
             (0.0, 0.47)], surf="wood", n=10)
    k.cyl(0.0195, 0.13, (0, 0, 0.095), "leather", n=10, bevel=0.0)
    # Forged head: an eye round the haft, a cheek flaring to a bearded edge.
    # The edge is to −X, the stone hatchet's side: the two share one carry
    # (`hold::HAFTED_YAW`), and to +X the blade faced back at the player.
    head = [(0.05, 0.455), (-0.03, 0.455), (-0.09, 0.43), (-0.135, 0.395), (-0.16, 0.40),
            (-0.17, 0.47), (-0.165, 0.548), (-0.12, 0.535), (-0.03, 0.525), (0.05, 0.525)]
    k.slab(head, 0.024, (0, 0, 0), "dark", bevel=0.004)
    k.slab([(-0.15, 0.402), (-0.162, 0.40), (-0.172, 0.47), (-0.167, 0.546), (-0.155, 0.543), (-0.158, 0.47)],
           0.012, (0, 0, 0), "steel", bevel=0.001)
    k.box((0.03, 0.032, 0.075), (0.035, 0, 0.49), "dark", bevel=0.006)


@recipe("metal_pickaxe", "models/held/metal_pickaxe.glb", kind="held")
def metal_pickaxe(k):
    k.lathe([(0.0, 0.0), (0.02, 0.0), (0.022, 0.02), (0.017, 0.10), (0.016, 0.40), (0.019, 0.60),
             (0.0, 0.62)], surf="wood", n=10)
    k.cyl(0.021, 0.14, (0, 0, 0.10), "leather", n=10, bevel=0.0)
    k.box((0.07, 0.05, 0.08), (0, 0, 0.6), "dark", bevel=0.008)
    # Pick to +X curving down to a point, adze to −X flattening to an edge.
    k.tube([(0.03, 0, 0.61), (0.12, 0, 0.615), (0.20, 0, 0.59), (0.27, 0, 0.545)], 0.02, "dark", n=8, r_end=0.003)
    adze = [(-0.03, 0.585), (-0.03, 0.635), (-0.15, 0.62), (-0.25, 0.575), (-0.255, 0.555), (-0.15, 0.585)]
    k.slab(adze, 0.04, (0, 0, 0), "dark", bevel=0.004)
    # The ground edge, half the adze thick like the hatchet's: at 0.044 it
    # sleeved the 0.04 adze and read as a cap on the end.
    k.slab([(-0.245, 0.556), (-0.262, 0.554), (-0.256, 0.578), (-0.24, 0.578)], 0.02, (0, 0, 0), "steel", bevel=0.0)


@recipe("metal_spear", "models/held/metal_spear.glb", kind="held")
def metal_spear(k):
    k.lathe([(0.0, 0.0), (0.017, 0.0), (0.018, 0.02), (0.016, 0.9), (0.015, 1.76), (0.0, 1.78)], surf="wood", n=10)
    k.lathe([(0.0, 1.70), (0.02, 1.70), (0.022, 1.74), (0.017, 1.80), (0.0, 1.80)], surf="iron", n=10)
    # Leaf blade: a diamond-section lathe flattened across Y.
    k.lathe([(0.0, 1.79), (0.02, 1.80), (0.042, 1.86), (0.036, 1.92), (0.0, 2.0)], surf="steel", n=4,
            rot=(0, 0, 45), scale=(1.0, 0.28, 1.0))
    k.tube([(0, 0, 1.66 + i * 0.012) for i in range(4)], 0.0195, "rope", n=10)
    for i in range(5):
        k.torus(0.0175, 0.004, (0, 0, 1.62 + i * 0.012), "rope", n=12, m=5)


@recipe("satchel_charge", "models/held/satchel_charge.glb", kind="held", tex=512)
def satchel_charge(k):
    k.box((0.22, 0.12, 0.17), (0, 0, 0.085), "burlap", bevel=0.03, segs=3)
    k.box((0.225, 0.125, 0.06), (0, 0.004, 0.15), "burlap", rot=(-6, 0, 0), bevel=0.02, segs=2)
    for x in (-0.06, 0.06):
        k.box((0.04, 0.128, 0.175), (x, 0, 0.085), "tape", bevel=0.01, segs=2)
    # The fuse: a cord out of the top with a brass igniter.
    k.tube([(0.05, 0, 0.17), (0.06, 0, 0.21), (0.03, 0, 0.25), (0.0, 0, 0.27)], 0.005, "rubber", n=6)
    k.cyl(0.009, 0.03, (0.0, 0, 0.28), "brass", n=8)
    # Carry strap over the top.
    k.torus(0.075, 0.008, (0, 0, 0.17), "olive", axis="Y", n=16, m=5, arc=180)


@recipe("bandage", "models/held/bandage.glb", kind="held", tex=512)
def bandage(k):
    k.cyl(0.035, 0.07, (0, 0, 0.035), "gauze", n=18, bevel=0.004)
    k.cyl(0.012, 0.072, (0, 0, 0.035), "white", n=10, bevel=0.0)
    k.box((0.07, 0.002, 0.066), (0.034, -0.03, 0.033), "gauze", rot=(0, 0, -20), bevel=0.0)


@recipe("medkit", "models/held/medkit.glb", kind="held", tex=512)
def medkit(k):
    k.box((0.24, 0.09, 0.17), (0, 0, 0.085), "olive", bevel=0.025, segs=3)
    k.box((0.245, 0.095, 0.05), (0, 0.003, 0.15), "olive", bevel=0.015, segs=2)
    # ISO 7010 E003 (first aid): a white cross on green — a safety sign, not
    # any organisation's emblem.
    k.box((0.08, 0.004, 0.08), (0, -0.047, 0.08), "signgreen", bevel=0.002)
    k.box((0.05, 0.004, 0.016), (0, -0.0495, 0.08), "signwhite", bevel=0.0)
    k.box((0.016, 0.004, 0.05), (0, -0.0505, 0.08), "signwhite", bevel=0.0)
    k.box((0.10, 0.03, 0.012), (0, 0, 0.176), "leather", bevel=0.004)
    k.cyl(0.01, 0.02, (0, -0.048, 0.155), "brass", axis="Y", n=8)


@recipe("berries", "models/held/berries.glb", kind="held", tex=512)
def berries(k):
    import random
    rnd = random.Random(7)
    pts = []
    for i in range(14):
        a = rnd.uniform(0, 2 * math.pi)
        r = rnd.uniform(0.0, 0.03)
        pts.append((r * math.cos(a), r * math.sin(a), 0.012 + rnd.uniform(0, 0.05)))
    for p in pts:
        k.ball(rnd.uniform(0.009, 0.013), p, "berry", n=8)
    k.tube([(0, 0, 0.02), (0.005, 0, 0.06), (0.0, 0.004, 0.09)], 0.002, "leaf", n=5)
    for a in (0, 130, 250):
        k.slab([(0, 0), (0.012, 0.015), (0, 0.04), (-0.012, 0.015)], 0.002, (0, 0, 0.075), "leaf",
               rot=(-50, 0, a), bevel=0.0)


@recipe("mushrooms", "models/held/mushrooms.glb", kind="held", tex=512)
def mushrooms(k):
    for (x, y, h, r, tilt) in ((0.0, 0.0, 0.09, 0.035, 0), (0.03, 0.01, 0.065, 0.026, 18), (-0.025, -0.012, 0.055, 0.022, -22)):
        stem = k.lathe([(0.0, 0.0), (0.011, 0.0), (0.008, h * 0.5), (0.007, h), (0.0, h)], surf="stem", n=10)
        stem.location = (x, y, 0)
        stem.rotation_euler = (0, math.radians(tilt), 0)
        cap = k.lathe([(0.0, h - 0.008), (r * 0.7, h - 0.01), (r, h - 0.002), (r * 0.8, h + 0.012), (0.0, h + 0.02)],
                      surf="cap", n=14)
        cap.location = (x, y, 0)
        cap.rotation_euler = (0, math.radians(tilt), 0)


@recipe("corn", "models/held/corn.glb", kind="held", tex=512)
def corn(k):
    k.lathe([(0.0, 0.0), (0.012, 0.0), (0.022, 0.02), (0.025, 0.08), (0.022, 0.15), (0.012, 0.19), (0.0, 0.2)],
            surf="corn", n=14)
    for i, a in enumerate((0, 120, 240)):
        leaf = [(-0.02, 0.0), (0.02, 0.0), (0.016, 0.09), (0.0, 0.14 - i * 0.02), (-0.016, 0.09)]
        k.slab(leaf, 0.002, (0, 0, 0), "husk", rot=(0, 0, a), bevel=0.0).location = (0.02 * math.cos(math.radians(a)), 0.02 * math.sin(math.radians(a)), 0)
    k.cyl(0.01, 0.03, (0, 0, -0.0), "husk", n=8)


def _drumstick(k, surf):
    k.lathe([(0.0, 0.0), (0.012, 0.0), (0.014, 0.008), (0.009, 0.02), (0.008, 0.05), (0.0, 0.06)], surf="bone", n=10)
    k.lathe([(0.0, 0.045), (0.016, 0.05), (0.035, 0.09), (0.045, 0.14), (0.04, 0.18), (0.022, 0.2), (0.0, 0.205)],
            surf=surf, n=14, scale=(1.0, 0.82, 1.0))


@recipe("raw_meat", "models/held/raw_meat.glb", kind="held", tex=512)
def raw_meat(k):
    _drumstick(k, "raw")


@recipe("cooked_meat", "models/held/cooked_meat.glb", kind="held", tex=512)
def cooked_meat(k):
    _drumstick(k, "cooked")


@recipe("burnt_meat", "models/held/burnt_meat.glb", kind="held", tex=512)
def burnt_meat(k):
    _drumstick(k, "burnt")


def _keycard(k, surf):
    k.box((0.054, 0.0024, 0.0856), (0, 0, 0.0428), surf, bevel=0.003, segs=2)
    k.box((0.054, 0.0026, 0.012), (0, 0, 0.068), "rubber", bevel=0.0)
    k.box((0.012, 0.0028, 0.010), (-0.012, 0, 0.035), "brass", bevel=0.0005)
    k.box((0.03, 0.0027, 0.004), (0.005, 0, 0.018), "white", bevel=0.0)


@recipe("green_keycard", "models/held/green_keycard.glb", kind="held", tex=512)
def green_keycard(k):
    _keycard(k, "kgreen")


@recipe("blue_keycard", "models/held/blue_keycard.glb", kind="held", tex=512)
def blue_keycard(k):
    _keycard(k, "kblue")


@recipe("red_keycard", "models/held/red_keycard.glb", kind="held", tex=512)
def red_keycard(k):
    _keycard(k, "kred")


# ── misc ────────────────────────────────────────────────────────────────────

@recipe("death_bag", "models/prop/death_bag.glb", kind="centre", size=(0.6, 0.35, 0.45))
def death_bag(k):
    # A rucksack dropped on its back, in the tan the cuboid wore so it still
    # reads against grass, with a rolled blanket strapped across the top.
    k.box((0.50, 0.36, 0.20), (0, 0, 0.10), "tan", bevel=0.06, segs=3)
    k.box((0.46, 0.30, 0.06), (0, -0.02, 0.21), "tan", rot=(4, 0, 0), bevel=0.025, segs=2)
    k.box((0.18, 0.08, 0.14), (0.0, -0.20, 0.09), "tan", bevel=0.03, segs=2)
    k.cyl(0.07, 0.56, (0, 0.13, 0.26), "olive", axis="X", n=16, bevel=0.015, segs=2)
    for x in (-0.16, 0.16):
        k.torus(0.075, 0.009, (x, 0.13, 0.26), "leather", axis="X", n=14, m=5)
        k.box((0.04, 0.36, 0.006), (x, -0.02, 0.243), "leather", rot=(4, 0, 0), bevel=0.0)
        k.box((0.03, 0.012, 0.02), (x, -0.20, 0.22), "brass", bevel=0.002)
    for x in (-0.12, 0.12):
        k.tube([(x, 0.17, 0.02), (x * 1.3, 0.24, 0.05), (x * 1.4, 0.26, 0.15), (x, 0.19, 0.19)], 0.012, "leather", n=6)


def _door(k, leaf, strap):
    # Thin along X, wide along Y, 2.2 tall: five boards, two ledges and a
    # brace behind, strap hinges and a ring pull in front. Authored 0.9 x 2.08
    # and stretched to the 1.2 x 2.19 doorway leaf (`W`, `H`): the shipped
    # GLBs were stretched the same way on 2026-10-17.
    W, H = 1.199 / 0.8996, 2.1858 / 2.0865
    for i in range(5):
        k.box((0.05, 0.172 * W, 2.08 * H), (0, (-0.36 + i * 0.18) * W, 1.04 * H), leaf, bevel=0.008)
    for z in (0.35, 1.75):
        k.box((0.035, 0.84 * W, 0.14), (0.042, 0, z * H), leaf, bevel=0.006)
    brace = math.degrees(math.atan2(math.sin(math.radians(26.5)) * W, math.cos(math.radians(26.5)) * H))
    span = 1.55 * math.hypot(math.sin(math.radians(26.5)) * W, math.cos(math.radians(26.5)) * H)
    k.box((0.035, 0.12, span), (0.042, 0, 1.05 * H), leaf, rot=(-brace, 0, 0), bevel=0.006)
    for z in (0.35, 1.75):
        k.box((0.012, 0.62 * W, 0.05), (-0.031, 0.13 * W, z * H), strap, bevel=0.003)
        k.cyl(0.022, 0.10, (-0.012, 0.43 * W, z * H), strap, n=10)
        for y in (-0.1, 0.1, 0.3):
            k.cyl(0.009, 0.008, (-0.038, y * W, z * H), strap, axis="X", n=6, bevel=0.0)
    k.cyl(0.03, 0.012, (-0.032, -0.33 * W, 1.0 * H), strap, axis="X", n=12)
    k.torus(0.04, 0.007, (-0.045, -0.33 * W, 0.97 * H), strap, axis="X", n=14, m=5)


# Rust's wooden barricade: a row of sharpened logs on two crossbeams,
# leaning back on a pair of struts. Front toward -Y.
@recipe("barricade", "models/deploy/barricade.glb", size=(1.8, 1.4, 0.6))
def barricade(k):
    lean = -8
    sa, ca = math.sin(math.radians(-lean)), math.cos(math.radians(lean))
    for i in range(7):
        x = -0.78 + i * 0.26
        h = 1.12 + (0.06 if i % 2 else 0.0)
        c = (x, -0.10, h / 2)
        k.cyl(0.085, h, c, "darkwood", rot=(lean, 0, 0), n=10, bevel=0.01)
        t = h / 2 + 0.12
        k.cyl(0.085, 0.24, (x, c[1] + t * sa, c[2] + t * ca), "wood", r2=0.0, rot=(lean, 0, 0),
              n=10, bevel=0.0)
    for z in (0.32, 0.86):
        y = -0.10 + (z - 0.56) * sa - 0.09
        k.cyl(0.06, 1.86, (0, y, z), "wood", axis="X", n=10, bevel=0.01)
        for i in range(7):
            k.torus(0.095, 0.012, (-0.78 + i * 0.26, y + 0.09, z), "rope", axis="X", n=12, m=6)
    for x in (-0.6, 0.6):
        k.cyl(0.045, 0.85, (x, 0.12, 0.38), "darkwood", rot=(28, 0, 0), n=8, bevel=0.008)


@recipe("door", "models/deploy/door.glb", size=(0.12, 2.2, 1.2))
def door(k):
    _door(k, "planks", "iron")


# ── animals ─────────────────────────────────────────────────────────────────
# Authored in the glTF frame of `render/mobs.rs` (+Z forward, feet at 0, a
# leg's hip at its origin) and exported as-is, so the anchor tables there
# still say where each leg hangs. `G` turns that frame into Blender's.

def G(x, y, z):
    return (x, -z, y)


def _pig_body(k):
    hide = "pighide"
    k.lathe([(0.0, -0.57), (0.13, -0.55), (0.21, -0.47), (0.25, -0.25), (0.26, 0.05), (0.24, 0.32),
             (0.18, 0.46), (0.0, 0.50)], G(0, 0.52, 0), hide, axis="Y", n=14, scale=(1.0, 1.0, 0.86))
    k.ball(0.22, G(0, 0.60, 0.16), hide, scale=(1.05, 1.25, 0.78), n=12)
    k.lathe([(0.0, 0.36), (0.16, 0.40), (0.165, 0.52), (0.13, 0.66), (0.09, 0.80), (0.08, 0.855),
             (0.0, 0.86)], G(0, 0.0, 0.0), hide, axis="Y", n=12, scale=(1.0, 1.0, 0.92)).location = G(0, 0.50, 0)
    k.cyl(0.072, 0.025, G(0, 0.47, 0.865), "skin", axis="Y", n=12, bevel=0.006)
    for s in (-1, 1):
        k.ball(0.009, G(s * 0.03, 0.47, 0.88), "eye", n=6)
        k.ball(0.014, G(s * 0.095, 0.585, 0.70), "eye", n=6)
        k.slab([(-0.045, 0.0), (0.045, 0.0), (0.0, 0.10)], 0.012, G(s * 0.11, 0.66, 0.56), hide,
               plane="XZ", rot=(15, s * 25, 0), bevel=0.0)
        k.cyl(0.012, 0.06, G(s * 0.075, 0.44, 0.80), "bone", r2=0.002, rot=(0, s * -30, 0), n=6)
    k.tube([G(0, 0.62, -0.55), G(0, 0.64, -0.6), G(0.03, 0.6, -0.62), G(0.0, 0.58, -0.6)], 0.012, hide,
           n=6, r_end=0.006)


@recipe("pig_body", "models/mob/pig_body.glb", kind="asis")
def pig_body(k):
    _pig_body(k)


def _pig_leg(k, at=(0, 0, 0)):
    x, y, z = at
    k.lathe([(0.0, 0.02), (0.075, 0.0), (0.07, -0.08), (0.05, -0.17), (0.04, -0.26), (0.043, -0.29),
             (0.0, -0.29)], G(x, y, z), "pighide", n=10)
    k.cyl(0.042, 0.03, G(x, y - 0.305, z), "hoof", n=10, bevel=0.004)


@recipe("pig_leg", "models/mob/pig_leg.glb", kind="asis", tex=512)
def pig_leg(k):
    _pig_leg(k)


def _wolf_body(k):
    fur = "wolffur"
    k.lathe([(0.0, -0.47), (0.12, -0.45), (0.17, -0.36), (0.18, -0.15), (0.19, 0.08), (0.21, 0.22),
             (0.17, 0.36), (0.0, 0.42)], G(0, 0.62, 0), fur, axis="Y", n=14, scale=(0.95, 1.0, 1.0))
    k.ball(0.19, G(0, 0.68, 0.14), fur, scale=(1.05, 1.3, 0.88), n=12)
    k.tube([G(0, 0.66, 0.30), G(0, 0.65, 0.42), G(0, 0.62, 0.54)], 0.12, fur, n=12, r_end=0.105)
    k.ball(0.11, G(0, 0.60, 0.62), fur, scale=(0.95, 1.1, 0.95), n=12)
    k.lathe([(0.0, 0.62), (0.07, 0.66), (0.06, 0.76), (0.04, 0.86), (0.032, 0.895), (0.0, 0.90)],
            G(0, 0.0, 0.0), fur, axis="Y", n=10, scale=(1.0, 1.0, 0.9)).location = G(0, 0.555, 0)
    k.ball(0.018, G(0, 0.565, 0.895), "eye", n=6)
    for s in (-1, 1):
        k.ball(0.012, G(s * 0.06, 0.63, 0.70), "eye", n=6)
        k.slab([(-0.035, 0.0), (0.035, 0.0), (0.0, 0.11)], 0.014, G(s * 0.065, 0.68, 0.60), fur,
               plane="XZ", rot=(-8, s * -12, 0), bevel=0.0)
    k.tube([G(0, 0.63, -0.42), G(0, 0.58, -0.52), G(0, 0.52, -0.62), G(0, 0.47, -0.72)], 0.05, fur,
           n=8, r_end=0.028)


@recipe("wolf_body", "models/mob/wolf_body.glb", kind="asis")
def wolf_body(k):
    _wolf_body(k)


def _wolf_leg(k, at=(0, 0, 0)):
    x, y, z = at
    # The thigh runs up past the hip into the body: the torso tapers over the
    # rear hips and a leg that stopped at its hip would hang below it.
    k.lathe([(0.0, 0.12), (0.045, 0.11), (0.064, 0.03), (0.052, -0.10), (0.032, -0.22), (0.028, -0.34),
             (0.034, -0.38), (0.0, -0.40)], G(x, y, z), "wolffur", n=10)
    k.ball(0.034, G(x, y - 0.385, z + 0.02), "hoof", scale=(1.0, 1.5, 0.5), n=8)


@recipe("wolf_leg", "models/mob/wolf_leg.glb", kind="asis", tex=512)
def wolf_leg(k):
    _wolf_leg(k)


def _stag_body(k):
    hide = "staghide"
    # Barrel, rump (-z) to chest (+z), higher and leaner than the pig's.
    k.lathe([(0.0, -0.64), (0.10, -0.62), (0.16, -0.52), (0.18, -0.30), (0.18, 0.0), (0.19, 0.20),
             (0.17, 0.36), (0.0, 0.44)], G(0, 0.88, 0), hide, axis="Y", n=14, scale=(0.92, 1.0, 1.05))
    # The neck carried up and forward, and the head on top of it.
    k.tube([G(0, 0.96, 0.32), G(0, 1.08, 0.46), G(0, 1.18, 0.58)], 0.09, hide, n=10, r_end=0.07)
    k.lathe([(0.0, 0.54), (0.075, 0.58), (0.07, 0.70), (0.05, 0.82), (0.038, 0.89), (0.0, 0.91)],
            G(0, 0.0, 0.0), hide, axis="Y", n=12, scale=(0.95, 1.0, 1.0)).location = G(0, 1.20, 0)
    k.ball(0.028, G(0, 1.19, 0.905), "hoof", n=8)
    for s in (-1, 1):
        k.ball(0.014, G(s * 0.062, 1.24, 0.70), "eye", n=6)
        k.slab([(-0.03, 0.0), (0.03, 0.0), (0.0, 0.10)], 0.012, G(s * 0.085, 1.26, 0.60), hide,
               plane="XZ", rot=(0, s * -55, 0), bevel=0.0)
        # The antlers: a beam back and out, two tines forward.
        k.tube([G(s * 0.035, 1.27, 0.64), G(s * 0.09, 1.40, 0.60), G(s * 0.15, 1.52, 0.52),
                G(s * 0.17, 1.60, 0.46)], 0.018, "bone", n=6, r_end=0.007)
        k.tube([G(s * 0.075, 1.37, 0.61), G(s * 0.07, 1.45, 0.69)], 0.011, "bone", n=6, r_end=0.004)
        k.tube([G(s * 0.13, 1.49, 0.54), G(s * 0.15, 1.57, 0.61)], 0.010, "bone", n=6, r_end=0.004)
    k.tube([G(0, 0.98, -0.62), G(0, 0.93, -0.68)], 0.035, "bone", n=6, r_end=0.015)


@recipe("stag_body", "models/mob/stag_body.glb", kind="asis")
def stag_body(k):
    _stag_body(k)


def _stag_leg(k, at=(0, 0, 0)):
    x, y, z = at
    k.lathe([(0.0, 0.10), (0.055, 0.08), (0.06, -0.06), (0.038, -0.24), (0.024, -0.42), (0.021, -0.62),
             (0.025, -0.665), (0.0, -0.67)], G(x, y, z), "staghide", n=10)
    k.cyl(0.026, 0.05, G(x, y - 0.695, z), "hoof", n=10, bevel=0.004)


@recipe("stag_leg", "models/mob/stag_leg.glb", kind="asis", tex=512)
def stag_leg(k):
    _stag_leg(k)


# A killed animal on its side (wire v84): body and legs at rest, rolled a
# quarter turn about its length and lifted onto the ground by the export.
PIG_HIPS = ((-0.16, 0.32, 0.34), (0.16, 0.32, 0.34), (-0.16, 0.32, -0.34), (0.16, 0.32, -0.34))
WOLF_HIPS = ((-0.14, 0.40, 0.34), (0.14, 0.40, 0.34), (-0.14, 0.40, -0.40), (0.14, 0.40, -0.40))


@recipe("pig_carcass", "models/mob/pig_carcass.glb", kind="held")
def pig_carcass(k):
    _pig_body(k)
    for h in PIG_HIPS:
        _pig_leg(k, h)
    k.turn_all((0, -90, 0))


STAG_HIPS = ((-0.13, 0.72, 0.36), (0.13, 0.72, 0.36), (-0.13, 0.72, -0.38), (0.13, 0.72, -0.38))


@recipe("stag_carcass", "models/mob/stag_carcass.glb", kind="held")
def stag_carcass(k):
    _stag_body(k)
    for h in STAG_HIPS:
        _stag_leg(k, h)
    k.turn_all((0, -90, 0))


@recipe("wolf_carcass", "models/mob/wolf_carcass.glb", kind="held")
def wolf_carcass(k):
    _wolf_body(k)
    for h in WOLF_HIPS:
        _wolf_leg(k, h)
    k.turn_all((0, -90, 0))


# ── the ziggurat's keycard crates ───────────────────────────────────────────
# The supply crate's volume (1.1 × 0.8 × 0.8, centred like its massing), as a
# painted steel locker per tier so the tier reads at a glance.

def _tier_crate(k, paint, stripe):
    k.box((1.04, 0.74, 0.58), (0, 0, 0.31), paint, bevel=0.025, segs=2)
    k.box((1.10, 0.80, 0.14), (0, 0, 0.70), paint, bevel=0.03, segs=2)
    k.box((1.08, 0.78, 0.03), (0, 0, 0.615), "dark", bevel=0.004)
    for x in (-0.5, 0.5):
        for y in (-0.35, 0.35):
            k.box((0.08, 0.08, 0.62), (x, y, 0.31), "dark", bevel=0.008)
    for x in (-0.25, 0.0, 0.25):
        k.box((0.05, 0.75, 0.56), (x, 0, 0.30), paint, bevel=0.008)
    k.box((1.105, 0.805, 0.04), (0, 0, 0.70), stripe, bevel=0.004)
    for s in (-1, 1):
        k.torus(0.07, 0.012, (s * 0.54, 0, 0.45), "dark", axis="X", n=14, m=5, arc=180, rot=(0, 0, 0))
    for x in (-0.3, 0.3):
        k.box((0.08, 0.03, 0.10), (x, -0.39, 0.60), "steel", bevel=0.004)
    k.box((0.16, 0.012, 0.10), (0, -0.375, 0.40), "rubber", bevel=0.0)
    k.box((0.10, 0.014, 0.03), (0, -0.378, 0.42), stripe, bevel=0.0)


@recipe("crate_green", "models/prop/crate_green.glb", kind="centre", size=(1.1, 0.8, 0.8))
def crate_green(k):
    _tier_crate(k, "green", "kgreen")


@recipe("crate_blue", "models/prop/crate_blue.glb", kind="centre", size=(1.1, 0.8, 0.8))
def crate_blue(k):
    _tier_crate(k, "blue", "white")


@recipe("crate_elite", "models/prop/crate_elite.glb", kind="centre", size=(1.1, 0.8, 0.8))
def crate_elite(k):
    _tier_crate(k, "red", "yellow")


# ── roadside junk ───────────────────────────────────────────────────────────
# Rust's roadside spawns (`terrain.rs` "Roadside junk"). The oil barrel, food
# box and tyre stack are centred like their massings; the sign and the wreck
# are authored as-is over `ROAD_SIGN_BOXES` / `CAR_WRECK_BOXES` (ground at 0,
# glTF +Z — Blender −Y — is the sign's face and the wreck's bonnet end).

@recipe("oil_barrel", "models/prop/oil_barrel.glb", kind="centre", size=(0.585, 0.88, 0.585))
def oil_barrel(k):
    # A 55-gallon drum: rolled chimes top and bottom, two rolling hoops, the
    # lid sunk inside the top chime.
    k.lathe([(0.0, 0.0), (0.268, 0.0), (0.284, 0.008), (0.2925, 0.026), (0.279, 0.044),
             (0.279, 0.285), (0.2925, 0.293), (0.2925, 0.307), (0.279, 0.315),
             (0.279, 0.565), (0.2925, 0.573), (0.2925, 0.587), (0.279, 0.595),
             (0.279, 0.836), (0.2925, 0.854), (0.289, 0.874), (0.276, 0.88), (0.262, 0.866),
             (0.0, 0.862)], (0, 0, 0), "drumred", n=28)
    # Rust creeping up from where it stood in the wet.
    k.lathe([(0.2805, 0.0), (0.2935, 0.026), (0.2805, 0.05)], (0, 0, 0), "rusty", n=28)
    # Two bungs on the lid.
    k.cyl(0.032, 0.018, (0.15, 0.04, 0.868), "steel", n=12, bevel=0.003)
    k.cyl(0.020, 0.016, (-0.16, -0.06, 0.867), "steel", n=10, bevel=0.003)
    # A hazard diamond on the front.
    k.slab([(0.0, -0.075), (0.075, 0.0), (0.0, 0.075), (-0.075, 0.0)], 0.004,
           (0, -0.281, 0.44), "signyellow", plane="XZ", bevel=0.0)
    k.slab([(0.0, -0.03), (0.03, 0.0), (0.0, 0.03), (-0.03, 0.0)], 0.003,
           (0, -0.2835, 0.44), "signblack", plane="XZ", bevel=0.0)


@recipe("road_sign", "models/prop/road_sign.glb", kind="asis", tex=1024)
def road_sign(k):
    # A punched square steel post, 2.2 m, set in a lump of concrete.
    k.box((0.06, 0.06, 2.2), (0, 0, 1.1), "steel", bevel=0.005)
    for i in range(26):
        z = 0.18 + i * 0.075
        for y in (-0.0305, 0.0305):
            k.box((0.018, 0.002, 0.018), (0, y, z), "soot", bevel=0.0)
    k.box((0.08, 0.08, 0.05), (0, 0, 0.025), "concrete", bevel=0.01)
    # The plate: galvanised sheet behind, yellow enamel in front, a black
    # border and three chevrons — a bend ahead.
    k.box((0.9, 0.010, 0.5), (0, -0.040, 1.95), "steel", bevel=0.003)
    k.box((0.88, 0.006, 0.48), (0, -0.048, 1.95), "signyellow", bevel=0.002)
    for z in (1.725, 2.175):
        k.box((0.88, 0.004, 0.022), (0, -0.0525, z), "signblack", bevel=0.0)
    for x in (-0.429, 0.429):
        k.box((0.022, 0.004, 0.48), (x, -0.0525, 1.95), "signblack", bevel=0.0)
    for x in (-0.24, 0.0, 0.24):
        k.slab([(-0.06, -0.15), (0.0, -0.15), (0.09, 0.0), (0.0, 0.15), (-0.06, 0.15), (0.03, 0.0)],
               0.004, (x, -0.0525, 1.95), "signblack", plane="XZ", bevel=0.0)
    # Two straps round the post.
    for z in (1.78, 2.12):
        k.box((0.075, 0.07, 0.024), (0, -0.002, z), "iron", bevel=0.004)
    # Someone used it for target practice.
    for x, z in ((0.31, 2.06), (-0.17, 1.83), (0.12, 1.79), (-0.33, 2.09)):
        k.cyl(0.011, 0.022, (x, -0.046, z), "soot", axis="Y", n=8, bevel=0.0)


@recipe("food_crate", "models/prop/food_crate.glb", kind="centre", size=(1.0, 0.4, 0.6))
def food_crate(k):
    # A plank box in a batten frame, a three-board lid, rope handles at the
    # ends and a stencilled label on the front.
    k.box((0.94, 0.54, 0.34), (0, 0, 0.2), "planks", bevel=0.006)
    for x in (-0.48, 0.48):
        for y in (-0.28, 0.28):
            k.box((0.04, 0.04, 0.40), (x, y, 0.2), "darkwood", bevel=0.006)
    for z in (0.025, 0.375):
        for y in (-0.28, 0.28):
            k.box((1.0, 0.04, 0.05), (0, y, z), "darkwood", bevel=0.006)
        for x in (-0.48, 0.48):
            k.box((0.04, 0.6, 0.05), (x, 0, z), "darkwood", bevel=0.006)
    for y in (-0.18, 0.0, 0.18):
        k.box((0.92, 0.165, 0.025), (0, y, 0.385), "planks", bevel=0.004)
    for x in (-0.49, 0.49):
        for y in (-0.29, 0.29):
            for z in (0.03, 0.37):
                k.box((0.03, 0.03, 0.06), (x, y, z), "iron", bevel=0.003)
    for s in (-1, 1):
        k.torus(0.07, 0.012, (s * 0.505, 0, 0.22), "rope", axis="X", n=12, m=5, arc=180)
    k.box((0.34, 0.004, 0.14), (0, -0.274, 0.2), "signwhite", bevel=0.0)
    k.box((0.30, 0.003, 0.03), (0, -0.2765, 0.23), "signblack", bevel=0.0)
    k.box((0.20, 0.003, 0.02), (-0.04, -0.2765, 0.175), "signblack", bevel=0.0)
