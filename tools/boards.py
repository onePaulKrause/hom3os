#!/usr/bin/env python3
"""Builds the board tables in BOARDS.md and README.md from os/boards/.

    python3 tools/boards.py           write the tables
    python3 tools/boards.py --check   change nothing; say what is wrong or out of date

Each board has a folder in os/boards/ with a board.toml. Boards nobody has tried are listed in
os/boards/untested.toml, and the boards hom3.org has an official image for in tools/images.toml.
Needs Python 3.11 or later and nothing else.
"""
import datetime
import re
import sys
from pathlib import Path

try:
    import tomllib
except ImportError:
    sys.exit("tools/boards.py needs Python 3.11 or later")

ROOT = Path(__file__).resolve().parent.parent
BOARDS = ROOT / "os" / "boards"
IMAGES = ROOT / "tools" / "images.toml"

STATUS = {"tested": "Tested", "community": "Community", "in progress": "In progress"}
FEATURES = [
    ("card", "Starts from a microSD card"),
    ("serial", "Serial console"),
    ("panel", "Touch panel"),
    ("hdmi", "HDMI monitor"),
    ("mouse", "USB mouse"),
    ("keyboard", "USB keyboard"),
    ("sound", "Sound"),
    ("app", "HOM3 app"),
    ("linux_window", "HOM3 Linux in a window"),
    ("linux_full", "HOM3 Linux on the whole machine"),
    ("storage", "eMMC or NVMe storage"),
    ("network", "Wired network under HOM3OS"),
    ("wifi_bt", "Wi-Fi and Bluetooth under HOM3OS"),
    ("mesh", "Mesh radio under HOM3OS"),
]
STATES = {"yes": "Yes", "partly": "Partly", "no": "No", "planned": "Planned", "untested": "No report yet"}
NUMBERS = ["no", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"]


def number(n):
    return NUMBERS[n] if n < len(NUMBERS) else str(n)


def load(problems):
    """Every board.toml, in the order the tables show them, and the untested list."""
    boards = []
    for path in sorted(BOARDS.glob("*/board.toml")):
        where = path.relative_to(ROOT).as_posix()
        try:
            b = tomllib.loads(path.read_text(encoding="utf-8"))
        except (tomllib.TOMLDecodeError, UnicodeDecodeError) as e:
            problems.append("%s cannot be read: %s" % (where, e))
            continue
        for key in ("name", "chip", "status", "kept_by"):
            if not isinstance(b.get(key), str) or not b[key].strip():
                problems.append('%s needs a line  %s = "..."' % (where, key))
        if b.get("status") not in STATUS:
            problems.append("%s: status is one of: %s" % (where, ", ".join(STATUS)))
        works = b.get("works", {})
        known = {k for k, _ in FEATURES}
        for key, v in works.items():
            if key not in known:
                problems.append("%s: [works] has %r, which is not one of: %s" % (where, key, ", ".join(sorted(known))))
            elif not isinstance(v, dict) or v.get("state") not in STATES:
                problems.append("%s: %s needs a state, one of: %s" % (where, key, ", ".join(STATES)))
            elif v["state"] in ("yes", "partly") and not isinstance(v.get("seen"), datetime.date):
                problems.append("%s: %s is %r, so it needs the day it was last seen, like  seen = 2026-12-24" % (where, key, v["state"]))
        if b.get("status") in ("tested", "community"):
            if not b.get("ram_tested"):
                problems.append('%s: a %s board needs  ram_tested = ["16 GB"]' % (where, b["status"]))
            if "card" not in works:
                problems.append("%s: [works] needs at least the line for card" % where)
        b["where"] = where
        boards.append(b)
    order = list(STATUS)
    boards.sort(key=lambda b: (order.index(b["status"]) if b.get("status") in order else 9, b.get("place", 99), b.get("name", "").lower()))
    try:
        untested = tomllib.loads((BOARDS / "untested.toml").read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as e:
        problems.append("os/boards/untested.toml cannot be read: %s" % e)
        untested = {}
    try:
        on_sale = tomllib.loads(IMAGES.read_text(encoding="utf-8")).get("on_sale", [])
    except (OSError, tomllib.TOMLDecodeError) as e:
        problems.append("tools/images.toml cannot be read: %s" % e)
        on_sale = []
    for b in boards:
        if b.get("image") and b.get("name") not in on_sale:
            b["image"] = "Next"
    here = {b.get("name", "").lower() for b in boards}
    for chip, makers in untested.items():
        if isinstance(makers, dict):
            for maker, names in makers.items():
                for n in names:
                    if (maker + " " + n).lower() in here:
                        problems.append("%s %s has its own folder now: take it out of os/boards/untested.toml" % (maker, n))
    return boards, untested


def count_untested(untested):
    return sum(len(names) for makers in untested.values() if isinstance(makers, dict) for names in makers.values())


def cell(text):
    return str(text).replace("|", "\\|").replace("\n", " ")


def table(rows):
    out = ["| " + " | ".join(rows[0]) + " |", "|" + "---|" * len(rows[0])]
    return out + ["| " + " | ".join(r) + " |" for r in rows[1:]]


def text_count(boards, untested):
    running = sum(b["status"] in ("tested", "community") for b in boards)
    coming = sum(b["status"] == "in progress" for b in boards)
    s = "HOM3OS runs on %s board%s today." % (number(running), "" if running == 1 else "s")
    if coming:
        s += " %s more %s being brought up." % (number(coming).capitalize(), "is" if coming == 1 else "are")
    n = count_untested(untested)
    if n:
        chips = [c for c, makers in untested.items() if isinstance(makers, dict)]
        s += " Another %s use the %s, and nobody has tried them yet." % (number(n), " or the ".join(chips))
    return [s]


def text_works(boards, untested):
    show = [b for b in boards if b["status"] in ("tested", "community")]
    notes, rows = [], [[""] + [cell(b["name"]) for b in show]]
    rows.append(["Status"] + [STATUS[b["status"]] for b in show])
    rows.append(["Official image, from hom3.org"] + [cell(b.get("image", "No")) for b in show])
    rows.append(["Chip"] + [cell(b["chip"]) for b in show])
    rows.append(["Memory tested"] + [cell(", ".join(b["ram_tested"])) for b in show])
    rows.append(["Kept by"] + [keeper(b) for b in show])
    for key, label in FEATURES:
        if not any(key in b["works"] for b in show):
            continue                                       # nobody has said anything about this yet
        row = [label]
        for b in show:
            v = b["works"].get(key, {"state": "untested"})
            text = STATES[v["state"]]
            if v.get("note"):
                notes.append("%s, %s: %s" % (b["name"], label[0].lower() + label[1:] if label[1:2].islower() else label, v["note"]))
                text += " (%d)" % len(notes)
            row.append(text)
        rows.append(row)
    out = table(rows)
    if notes:
        out += [""] + ["%d. %s" % (i, n) for i, n in enumerate(notes, 1)]
    coming = [b for b in boards if b["status"] == "in progress"]
    if coming:
        out += ["", "Being brought up now: " + "; ".join("**%s** (%s, by %s)" % (b["name"], b["chip"], keeper(b)) for b in coming) + "."]
    return out


def keeper(b):
    who = b["kept_by"]
    who = "[%s](https://github.com/%s)" % (who, who[1:]) if re.fullmatch(r"@[A-Za-z0-9-]+", who) else cell(who)
    return "%s, [in a fork](%s)" % (who, b["more"]) if b.get("more") else who


def text_untested(boards, untested):
    out = []
    for chip, makers in untested.items():
        if not isinstance(makers, dict):
            continue
        n = sum(len(v) for v in makers.values())
        out += ["### %s, %d boards" % (chip, n), ""]
        out += table([["Maker", "Boards"]] + [[cell(m), cell(", ".join(v))] for m, v in makers.items()]) + [""]
    if untested.get("source"):
        out.append("The list comes from [%s](%s). Something missing? Tell us." % (untested["source"], untested.get("source_url", "")))
    return out


def text_short(boards, untested):
    return table([["Board", "Chip", "Status", "Image", "Kept by"]]
                 + [[cell(b["name"]), cell(b["chip"]), STATUS[b["status"]], cell(b.get("image", "No")), keeper(b)] for b in boards])


PARTS = {"count": text_count, "works": text_works, "untested": text_untested, "boards": text_short}
MARK = re.compile(r"(<!-- (\w+):start -->\n)(.*?)(<!-- \2:end -->)", re.S)


def fill(text, boards, untested):
    def one(m):
        if m.group(2) not in PARTS:
            return m.group(0)
        return m.group(1) + "\n".join(PARTS[m.group(2)](boards, untested)).rstrip() + "\n" + m.group(4)
    return MARK.sub(one, text)


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        sys.exit(__doc__)
    problems = []
    boards, untested = load(problems)
    if problems:
        print("\n".join(problems))
        sys.exit("Fix these first; nothing was written.")
    stale = []
    for name in ("BOARDS.md", "README.md"):
        path = ROOT / name
        old = path.read_bytes().decode("utf-8")
        new = fill(old, boards, untested)
        if new != old:
            stale.append(name)
            if not check:
                path.write_bytes(new.encode("utf-8"))
    if check and stale:
        sys.exit("Out of date: %s. Run  python3 tools/boards.py" % ", ".join(stale))
    print("%d boards, %d untested. %s" % (len(boards), count_untested(untested),
                                          "Up to date." if check or not stale else "Wrote " + " and ".join(stale) + "."))


if __name__ == "__main__":
    main()
