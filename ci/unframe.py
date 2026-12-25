#!/usr/bin/env python3
"""Name the callers in a stripped build's crash report.

    ci/unframe.py <build>-<platform>.sym.xz [report.md]

A player's build keeps no symbols, so its crash report lists offsets from one
known function (`a+1f3c`: `crates/client/src/report.rs`, `gates_anchor`).
`ci/depot.py` writes the symbol file as it strips; this reads the report (or
standard input) and prints it with a name beside every offset.
"""
import bisect
import lzma
import re
import sys

ANCHOR = "gates_anchor"


def load(path):
    """`nm -C --defined-only --numeric-sort`, xz'd or not: (addresses, names)."""
    addrs, names = [], []
    with (lzma.open if path.endswith(".xz") else open)(path, "rt", errors="replace") as f:
        for line in f:
            at, kind, name = (line.rstrip("\n").split(" ", 2) + ["", ""])[:3]
            if kind in tuple("tTwWiu") and name:
                addrs.append(int(at, 16))
                names.append(name)
    return addrs, names


def unframe(text, addrs, names):
    anchor = next((a for a, n in zip(addrs, names) if re.search(rf"\b{ANCHOR}\b", n)), None)
    if anchor is None:
        sys.exit(f"unframe: no `{ANCHOR}` in the symbol file")

    def name(m):
        # A frame's address is where its call returns to, which can be the
        # first byte of the next function.
        at = anchor + int(m[1] + m[2], 16) - 1
        i = bisect.bisect_right(addrs, at) - 1
        return f"{m[0]} {names[i] if i >= 0 else '?'}"

    return re.sub(r"\ba([+-])([0-9a-f]+)\b", name, text)


def main():
    if len(sys.argv) not in (2, 3) or sys.argv[1] in ("-h", "--help"):
        sys.exit(__doc__)
    text = open(sys.argv[2]).read() if len(sys.argv) == 3 else sys.stdin.read()
    print(unframe(text, *load(sys.argv[1])), end="")


if __name__ == "__main__":
    main()
