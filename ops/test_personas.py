#!/usr/bin/env python3
"""Checks the house characters (`ops/personas/*.toml`, read by
`gates-agent --character`): each parses, fits the mind request's caps
(persona <= 600 characters, traits 0-100), and each unit's instance has one.

    python3 ops/test_personas.py
"""
import glob
import os
import re
import sys
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
KINDS = {"protagonist", "teammate", "villager", "buddy", "solo", "community", "other"}
TRAITS = {"ambition", "risk", "greed", "sociability", "honesty", "patience", "grit"}
# `[lines]`, as `agent::voices` reads them: the blanks each must have, with the
# longest thing that goes in one.
BLANKS = {
    "price": {"{lot}": "65535", "{ware}": "Metal Fragments", "{junk}": "65535"},
    "convoy": {"{road}": "NORTH-EAST"},
    "ask": {"{n}": "Seven", "{place}": "the Standing Stones"},
}
CUES = {"greet", "price", "warn", "again", "thanks", "taunt", "gate", "convoy",
        "ask", "welcome", "bye", "chair"}
LINE_MAX = 120
# What the island never says of itself (docs/WORLD.md), and names that are
# other people's.
UNSAID = re.compile(
    r"\b(si|a\.?i|agi|artificial|intelligence|machines?|simulat\w*|"
    r"resurrect\w*|pilots?|mechas?|gundams?|colony|colonies|space|orbit\w*|alignment|earth|"
    r"under(ground|neath)|beneath|below|buried|bunkers?|factory|experiments?|research\w*|facepunch|"
    r"scientists?|cobalt|nen|halo|the truth|secrets?)\b", re.I)
ADDRESS = re.compile(r"://|www\.|0x|[a-z0-9]\.[a-z]", re.I)
FAILED = []


def check(name, ok):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok:
        FAILED.append(name)


def character_ok(c, whole=True):
    if whole and not (c.get("name") and c.get("goal") and c.get("persona")):
        return "needs name, goal and persona"
    if len(c.get("persona", "")) > 600:
        return "persona over 600 characters"
    t = c.get("traits")
    if whole and set(t or {}) != TRAITS:
        return f"traits must be exactly {sorted(TRAITS)}"
    if any(not isinstance(v, int) or not 0 <= v <= 100 for v in (t or {}).values()):
        return "a trait outside 0-100"
    if any(not isinstance(q, str) or len(q) > 80 for q in c.get("quirks", [])):
        return "a quirk over 80 characters"
    return None


def line_bad(cue, text):
    """Why a line may not be said, None when it may."""
    if cue not in CUES:
        return "no such line"
    if not isinstance(text, str) or not re.fullmatch(r"[\x20-\x7e]+", text):
        return "not one printable line"
    said = text
    for blank, longest in BLANKS.get(cue, {}).items():
        if text.count(blank) != 1:
            return f"needs one {blank}"
        said = said.replace(blank, longest)
    if max(len(text), len(said)) > LINE_MAX:
        return f"over {LINE_MAX} bytes"
    if "{" in said or "}" in said:
        return "a blank nothing fills"
    if ADDRESS.search(said):
        return "an address"
    if UNSAID.search(said):
        return f"says {UNSAID.search(said).group(0)!r}"
    return None


def lines_bad(c):
    for cue, v in (c.get("lines") or {}).items():
        v = v if isinstance(v, list) else [v]
        if len(v) > 4:
            return f"{cue}: over 4 lines"
        for text in v:
            if line_bad(cue, text):
                return f"{cue}: {line_bad(cue, text)}: {text}"
    return None


# The check itself: a line of each kind it must stop, and one it must not.
for cue, text in (("greet", "a" * 121), ("greet", "See play.example.com"), ("greet", "0xabc"),
                  ("greet", "The machine is under us."), ("greet", "They raise pilots here."),
                  ("greet", "It is beneath the ziggurat."), ("convoy", "Come in."),
                  ("ask", "{n} to {place} " + "a" * 100), ("greet", "Hi {name}"), ("sing", "La.")):
    check(f"stopped: {cue}: {text[:30]}", line_bad(cue, text) is not None)
check("let by", line_bad("greet", "The shop outside sells wood.") is None)

files = sorted(glob.glob(os.path.join(HERE, "personas", "*.toml")))
check("there are characters", len(files) >= 5)
for p in files:
    name = os.path.basename(p)
    with open(p, "rb") as f:
        doc = tomllib.load(f)
    check(f"{name}: a kind we know", doc.get("kind") in KINDS)
    for c in (doc, doc.get("culture") or {}, *(doc.get("members") or {}).values()):
        check(f"{name}: {lines_bad(c) or 'its lines may be said'}", lines_bad(c) is None)
    if "culture" in doc:
        check(f"{name}: its culture is a whole character", character_ok(doc["culture"]) is None)
        for who, over in (doc.get("members") or {}).items():
            check(f"{name}: {who}'s override fits", re.match(r"^[\x20-\x7e]{1,16}$", who) and
                  character_ok(over, whole=False) is None)
    else:
        check(f"{name}: {character_ok(doc) or 'a whole character'}", character_ok(doc) is None)
# Each unit's instance has its character (`--character .../personas/%i.toml`).
for need in ("millers", "thatchers"):
    with open(os.path.join(HERE, "personas", need + ".toml"), "rb") as f:
        said = set(tomllib.load(f)["culture"].get("lines") or {})
    check(f"{need}: a line for everything", said == CUES)
for need in ("ryuzen", "millers", "thatchers", "flint", "doctor-wood"):
    check(f"{need}.toml is there", os.path.isfile(os.path.join(HERE, "personas", need + ".toml")))
print()
if FAILED:
    print(f"{len(FAILED)} FAILED")
    sys.exit(1)
print("all persona checks pass")
