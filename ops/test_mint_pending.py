#!/usr/bin/env python3
"""Checks for the minter (`ops/mint_pending.py`): what is pending, and how the
morr side's answer is read. No ssh, no chain.

    python3 ops/test_mint_pending.py
"""
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mint_pending as mp  # noqa: E402

REAL_POST_HOLD = mp.post_hold

A = "0x" + "a1" * 20
B = "0x" + "b2" * 20
FAILS = []


def check(name, ok):
    print(("ok   " if ok else "FAIL ") + name)
    if not ok:
        FAILS.append(name)


mints = f"# header\n100 {A} 10\n101 {B} 10\nbad line\n102 {A.upper()} 10\n100 {A} 10\n"
check("a sale is read once, in order, and a bad line skipped",
      mp.pending(mints, "") == [("100", A, 10), ("101", B, 10)])
check("a sent sale is not pending",
      mp.pending(mints, f"100 {A} 10 0xabc\n") == [("101", B, 10)])
check("a rebuy is a new sale", mp.pending(f"200 {A} 10\n", f"100 {A} 10 0xabc\n") == [("200", A, 10)])

asked = [("100", A, 10), ("101", B, 10)]
out = (f"ok 100 {A} 10 0xdead\nfail 101 {B} 10 refused\n"
       f"ok 999 {A} 10 0xbeef\ngarbage\n")
sent, failed = mp.results(out, asked)
check("an ok is logged with its tx", sent == [f"100 {A} 10 0xdead"])
check("a refusal is reported, not logged", failed == [f"101 {B} 10: refused"])
check("an answer for a sale not asked is ignored", all("999" not in s for s in sent))
sent, _ = mp.results(f"used 101 {B} 10 -\n", asked)
check("a sale the chain already holds is logged as sent", sent == [f"101 {B} 10 -"])

with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    calls = []
    mp.run_remote = lambda host, batch: (calls.append(batch) or
                                         "".join(f"ok {r} {w} {c} 0x{i:x}\n" for i, (r, w, c) in enumerate(batch)))
    check("no queue, no ssh", mp.main(["--world", str(world)]) == 0 and not calls)
    Path(f"{world}.mints").write_text(f"100 {A} 10\n")
    check("a sale is sent", mp.main(["--world", str(world)]) == 0 and len(calls) == 1)
    check("and logged", Path(f"{world}.minted").read_text() == f"100 {A} 10 0x0\n")
    check("and not sent again", mp.main(["--world", str(world)]) == 0 and len(calls) == 1)

# ── copies ───────────────────────────────────────────────────────────────
import json  # noqa: E402
G = "0x" + "0" * 40
online = json.dumps({"at": 1, "online": [
    {"wallet": A, "agent": False}, {"wallet": B, "agent": True},
    {"wallet": G, "agent": False}, {"wallet": A, "agent": False}, {"name": "no wallet"}]})
check("people, not agents or guests, each once", mp.copies_todo(online, "") == [A])
check("a wallet looked at is not again", mp.copies_todo(online, f"{A} had -\n") == [])
check("an unreadable online file is no one", mp.copies_todo("{not json", "") == [])
logged, failed = mp.copy_results(f"ok {A} 0xfeed\nhad {B} -\nfail {G} shut\nok 0x{'c3'*20} 0x1\n", [A, B, G])
check("given and already-held are logged", logged == [f"{A} ok 0xfeed", f"{B} had -"])
check("a shut door is reported and retried", failed == [f"{G}: shut"])

with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    asked = []
    mp.run_remote_copies = lambda host, ws, mode="send": (asked.append(list(ws)) or
                                                          "".join(f"ok {w} 0xc0" + "\n" for w in ws))
    Path(f"{world}.online.json").write_text(online)
    NOV = ["--now", "2026-11-01T00:00:00+00:00"]  # inside the free window, whatever today is
    check("a person online is given a copy", mp.main(["--world", str(world), *NOV]) == 0 and asked == [[A]])
    check("and it is logged", Path(f"{world}.copies").read_text() == f"{A} ok 0xc0\n")
    check("and never asked again", mp.main(["--world", str(world), *NOV]) == 0 and len(asked) == 1)
    check("--no-copies leaves them", mp.main(["--world", str(world), "--no-copies", *NOV]) == 0 and len(asked) == 1)

# ── free with no end, and with one ─────────────────────────────────────────
with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    asked.clear()
    Path(f"{world}.online.json").write_text(online)
    closed = []
    shut, mp.close_free_door = mp.close_free_door, lambda host: closed.append(host) or 0
    check("no end date is set", mp.FREE_UNTIL is None)
    check("a copy is given today", mp.main(["--world", str(world)]) == 0 and asked == [[A]])
    check("and the close posts nothing",
          mp.main(["--world", str(world), "--close-free-door"]) == 0 and not closed)
    mp.close_free_door = shut

mp.FREE_UNTIL = mp.datetime.datetime(2026, 12, 1, tzinfo=mp.datetime.timezone.utc)
with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    asked.clear()
    Path(f"{world}.online.json").write_text(online)
    check("no copy is given from December on",
          mp.main(["--world", str(world), "--now", "2026-12-01T00:00:00+00:00"]) == 0 and not asked)
    check("one is given on the last day of November",
          mp.main(["--world", str(world), "--now", "2026-11-30T23:59:00+00:00"]) == 0 and asked == [[A]])
    closed = []
    mp.close_free_door = lambda host: closed.append(host) or 0
    check("the door stays open in November",
          mp.main(["--world", str(world), "--close-free-door", "--now", "2026-11-30T23:59:00+00:00"]) == 0
          and not closed)
    check("and closes in December",
          mp.main(["--world", str(world), "--close-free-door", "--now", "2026-12-01T00:00:05+00:00"]) == 0
          and closed == ["morr"])
mp.FREE_UNTIL = None

# ── accounts (v151) ─────────────────────────────────────────────────────────
ACCT = "acct_" + "0123456789abcdef0123"
with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    held_rows, minted_calls = [], []
    mp.post_hold = lambda row: held_rows.append(row) or "held"
    mp.run_remote = lambda host, batch: (minted_calls.append(batch) or
                                         "".join(f"ok {r} {w} {c} 0x{i:x}\n" for i, (r, w, c) in enumerate(batch)))
    Path(f"{world}.mints").write_text(f"300 {ACCT} 10\n301 {A} 10\n")
    check("an account's sale is held on the platform and a wallet's is minted",
          mp.main(["--world", str(world), "--no-copies"]) == 0
          and held_rows == [{"account": ACCT, "game": "gates", "kind": "item", "catalog_id": 10,
                             "ref": "gates:buy:300"}]
          and minted_calls == [[("301", A, 10)]])
    check("the held sale is logged, so the shard reads the locker and it is not held again",
          f"300 {ACCT} 10 held" in Path(f"{world}.minted").read_text()
          and mp.main(["--world", str(world), "--no-copies"]) == 0 and len(held_rows) == 1)
    Path(f"{world}.online.json").write_text(json.dumps({"online": [{"wallet": ACCT, "agent": False}]}))
    check("an account online gets its copy held on the platform",
          mp.main(["--world", str(world), "--now", "2026-11-01T00:00:00+00:00"]) == 0
          and held_rows[-1] == {"account": ACCT, "game": "gates", "kind": "copy", "ref": "gates:join"}
          and Path(f"{world}.copies").read_text() == f"{ACCT} held locker\n")
    mp.post_hold = lambda row: "unreachable"
    Path(f"{world}.mints").write_text(f"400 {ACCT} 10\n")
    check("a hold the platform did not take is retried, never logged",
          mp.main(["--world", str(world), "--no-copies"]) == 1
          and "400" not in Path(f"{world}.minted").read_text())

# ── a 404 is final only when the platform names the account unknown ─────────
import io  # noqa: E402
import os  # noqa: E402
import urllib.error  # noqa: E402
import urllib.request  # noqa: E402


def hold_answer(code, body):
    def urlopen(req, timeout=None):
        raise urllib.error.HTTPError(req.full_url, code, "no", {}, io.BytesIO(body))
    real, urllib.request.urlopen = urllib.request.urlopen, urlopen
    os.environ["ELO_LOCKER_SECRET"] = "s" * 32
    try:
        return REAL_POST_HOLD({"account": ACCT, "game": "gates", "kind": "copy", "ref": "gates:join"})
    finally:
        urllib.request.urlopen = real


check("a 404 naming the account unknown is gone", hold_answer(404, b'{"error":"unknown_account"}') == "gone")
check("a bare 404 is retried", hold_answer(404, b"") == "http-404")
check("a proxy's 404 page is retried", hold_answer(404, b"<html>404 Not Found</html>") == "http-404")
check("a 404 for something else is retried", hold_answer(404, b'{"error":"not found"}') == "http-404")
check("a 500 is retried", hold_answer(500, b'{"error":"unknown_account"}') == "http-500")
with tempfile.TemporaryDirectory() as d:
    world = Path(d) / "island.world"
    mp.post_hold = lambda row: "http-404"
    Path(f"{world}.mints").write_text(f"500 {ACCT} 10\n")
    check("a sale answered with a bare 404 is not logged, so it is held next run",
          mp.main(["--world", str(world), "--no-copies"]) == 1
          and not Path(f"{world}.minted").exists())
os.environ.pop("ELO_LOCKER_SECRET", None)
import importlib  # noqa: E402
check("with no locker secret, nothing is held", importlib.reload(mp).post_hold({}) == "no-locker-secret")

print("\nall minter checks pass" if not FAILS else f"\n{len(FAILS)} FAILED")
sys.exit(1 if FAILS else 0)
