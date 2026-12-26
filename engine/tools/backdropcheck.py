#!/usr/bin/env python3
"""A page's own background fixed to the screen (background-attachment: fixed) stays where it is
while the page scrolls over it: the engine's frames of fixtures/page_backdrop.json scrolled to
two places are alike where only the sky shows (the strip left of the page's cards), the sky is
there (its top and bottom differ), and the cards moved.
    python3 tools/backdropcheck.py RUST_BIN OUTDIR"""
import json, os, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, os.path.join(ROOT, "model"))
import png_model as PM  # noqa: E402

SCROLLS = (0, 300)
STRIP = 24  # px from the left: only the sky (the cards start 40 CSS px in, the pinned bar 20)


def main():
    rust, out = sys.argv[1], sys.argv[2]
    os.makedirs(out, exist_ok=True)
    env = dict(os.environ, HOM3_FONTS=os.path.join(ROOT, "fonts"))
    shots = []
    for s in SCROLLS:
        st = os.path.join(out, "backdrop_%d.json" % s)
        with open(st, "w") as f:
            json.dump({"scroll": s}, f)
        png = os.path.join(out, "backdrop_%d.png" % s)
        r = subprocess.run([rust, "render", os.path.join(ROOT, "fixtures", "page_backdrop.json"), png, st], capture_output=True, text=True, env=env, timeout=120)
        if r.returncode != 0 or not os.path.isfile(png):
            print("BACKDROP FAIL: the engine did not draw the page scrolled to %d (%s)" % (s, (r.stderr or r.stdout).strip()[:160]))
            return 1
        shots.append(PM.decode(open(png, "rb").read()))
    (w, h, a), (w2, h2, b) = shots[0][:3], shots[1][:3]
    if (w, h) != (w2, h2):
        print("BACKDROP FAIL: the two frames are different sizes")
        return 1
    top = 120  # under the engine's band and bar
    moved = 0
    for y in range(top, h):
        for x in range(w):
            i = (y * w + x) * 4
            if a[i:i + 3] != b[i:i + 3]:
                if x < STRIP:
                    print("BACKDROP FAIL: the sky moved with the page (row %d, column %d)" % (y, x))
                    return 1
                moved += 1
    first = a[(top * w) * 4:(top * w) * 4 + 3]
    last = a[((h - 1) * w) * 4:((h - 1) * w) * 4 + 3]
    if first == last:
        print("BACKDROP FAIL: no sky under the page")
        return 1
    if moved == 0:
        print("BACKDROP FAIL: the page did not scroll")
        return 1
    print("BACKDROP STILL (%d scrolls: the page moved over a sky that did not)" % len(SCROLLS))
    return 0


if __name__ == "__main__":
    sys.exit(main())
