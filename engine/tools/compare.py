#!/usr/bin/env python3
"""Pixel check: the Rust client and the Python model must draw every case identically,
with the same TrueType fonts (fonts/).
    python3 tools/compare.py RUST_BIN OUTDIR"""
import json, os, struct, subprocess, sys, zlib

WALLPAPER = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "fixtures", "images", "wallpaper.jpg")

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
CASES = [  # (name, fixture, state)
    ("door_plain", "door.json", {}),
    ("door_pin", "door.json", {"focus": "pin", "kb_pin": True, "fields": {"pin": "424"}, "toast": "wrong PIN"}),
    ("dashboard", "dashboard.json", {}),
    ("dashboard_scrolled", "dashboard.json", {"scroll": 300, "back": True}),
    ("dashboard_gamer", "dashboard.json", {"theme": 3}),
    ("widgets", "widgets.json", {}),
    ("unicode", "unicode.json", {}),
    ("page_form", "page_form.json", {}),
    ("page_icons", "page_icons.json", {}),
    ("page_setup", "page_setup.json", {"focus": "pin", "kb_pin": True, "fields": {"pin": "12"}}),
    ("page_room", "page_room.json", {}),
    ("page_styled", "page_styled.json", {}),
    ("page_runs", "page_runs.json", {}),
    ("dashboard_wall", "dashboard.json", {"wallpaper": WALLPAPER}),
    ("door_wall", "door.json", {"focus": "pin", "kb_pin": True, "fields": {"pin": "42"}, "wallpaper": WALLPAPER}),
    ("page_form_typing", "page_form.json", {"fields": {"callsign": "Deck one"}, "focus": "callsign", "toggles": {"airgap": False},
                                          "selects": {"lock": "60"}, "toast": "Seal the vault? Tap again to confirm."}),
    ("widgets_typing", "widgets.json", {"focus": "callsign", "shift": True, "fields": {"callsign": "HOM3 Deck"},
                                        "toggles": {"airgap": False}, "selects": {"theme": "gamer"}}),
]
THEMED = [("t%d" % i, "dashboard.json", {"theme": i}) for i in range(5)]


def pixels(path):
    d = open(path, "rb").read()
    i, idat, w, h = 8, b"", 0, 0
    while i < len(d):
        n = struct.unpack(">I", d[i:i + 4])[0]
        t = d[i + 4:i + 8]
        if t == b"IHDR":
            w, h = struct.unpack(">II", d[i + 8:i + 16])
        elif t == b"IDAT":
            idat += d[i + 8:i + 8 + n]
        i += 12 + n
    raw = zlib.decompress(idat)
    stride = w * 3 + 1
    return w, h, b"".join(raw[y * stride + 1:(y + 1) * stride] for y in range(h))


PANELS = ["720x1280;294", "800x1280;149", "1200x1920;224", "1360x768;189"]  # the last: a monitor (HDMI), landscape  # 5-inch, 10.1-inch 800 x 1280, 10-inch high-res (189 ppi is the reference)
SIZED = [
    ("door_pin", "door.json", {"focus": "pin", "kb_pin": True, "fields": {"pin": "424"}, "toast": "wrong PIN"}),
    ("styled", "page_styled.json", {}),
    ("form_typing", "page_form.json", {"fields": {"callsign": "Deck one"}, "focus": "callsign"}),
    ("runs", "page_runs.json", {}),
    ("form_hwkb", "page_form.json", {"fields": {"callsign": "Deck one"}, "focus": "callsign", "hw_kb": True}),
    ("styled_wall", "page_styled.json", {"wallpaper": WALLPAPER}),
]


def main(rust, out):
    os.makedirs(out, exist_ok=True)
    env = dict(os.environ, HOM3_FONTS=os.path.join(ROOT, "fonts"), HOM3_IMAGES=os.path.join(ROOT, "fixtures", "images"))
    model = os.path.join(ROOT, "model", "nfe_model.py")
    bad = 0
    cases = CASES + [(n, f, s) for (n, f, s) in THEMED if (n, f) not in [(c[0], c[1]) for c in CASES]]
    cases = [(n, f, s, None) for (n, f, s) in cases]
    # the same engine on other panels: a 5-inch 720 x 1280 and a 1200 x 1920 (the custom board
    # or any other panel reports its own size; nothing in the engine is fixed to 800 x 1280)
    for size in PANELS:
        for (n, f, s) in SIZED:
            cases.append(("%s_%s" % (n, size.split(";")[0] + "_" + size.split(";")[1]), f, s, size))
    for name, fx, st, size in cases:
        env = dict(env)
        if size:
            env["HOM3_PANEL"] = size
        else:
            env.pop("HOM3_PANEL", None)
        tree = os.path.join(ROOT, "fixtures", fx)
        if "theme" in st:  # the fixture names a theme; drop it so the state's theme applies
            t = json.load(open(tree))
            t.pop("theme", None)
            tree = os.path.join(out, name + "_tree.json")
            json.dump(t, open(tree, "w"))
        sp = os.path.join(out, name + "_state.json")
        json.dump(st, open(sp, "w"))
        mp, rp = os.path.join(out, name + "_model.png"), os.path.join(out, name + "_rust.png")
        m = subprocess.run([sys.executable, model, tree, mp, sp], capture_output=True, text=True, env=env)
        r = subprocess.run([rust, "render", tree, rp, sp], capture_output=True, text=True, env=env)
        if m.returncode or r.returncode:
            print("FAIL %-20s model rc %d, rust rc %d: %s %s" % (name, m.returncode, r.returncode, m.stderr.strip()[-200:], r.stderr.strip()[-200:]))
            bad += 1
            continue
        ms = m.stdout.strip().split("(")[-1]
        rs = r.stdout.strip().split("(")[-1]
        mw, mh, mpx = pixels(mp)
        rw, rh, rpx = pixels(rp)
        diff = sum(1 for k in range(0, min(len(mpx), len(rpx)), 3) if mpx[k:k + 3] != rpx[k:k + 3])
        same = (mw, mh) == (rw, rh) and diff == 0 and ms == rs
        print("%s %-20s %s | pixels differing: %d" % ("ok  " if same else "FAIL", name, rs, diff))
        bad += 0 if same else 1
    print(("PIXELS MATCH (%d cases)" % len(cases)) if not bad else ("PIXELS DIFFER (%d of %d cases)" % (bad, len(cases))))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:3]))
