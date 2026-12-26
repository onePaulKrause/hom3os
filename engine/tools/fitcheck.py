"""Boxes sized by their content, flexible rows, inline boxes, blocks inside inline elements
(server/tests/sample_fit.html, and random rows of them in sample_fitrows.html): where the engine puts
each one across the page and how wide, against Chromium's (fixtures/fit.txt, measured at this panel's
scale):  python3 tools/fitcheck.py BIN
Prints SIZES MATCH (n boxes as Chromium has them) or each box that differs."""
import os, re, shutil, subprocess, sys, tempfile
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOL = 3.0  # panel px: whole-pixel edges against Chromium's fractions, added up along a row


def main(argv):
    if len(argv) != 1:
        print(__doc__)
        return 2
    tmp = tempfile.mkdtemp(prefix="hom3fit-")
    env = dict(os.environ, HOM3_PANEL="800x1280;189")
    env.setdefault("HOM3_FONTS", os.path.join(ROOT, "fonts"))
    got = {}
    for name in ("sample_fit", "sample_fitrows"):
        out = os.path.join(tmp, name + ".png")
        r = subprocess.run([argv[0], "layout", os.path.join(ROOT, "server", "tests", name + ".html"), out], capture_output=True, text=True, env=env, timeout=120)
        if r.returncode != 0:
            print("SIZES DIFFER: %s was not laid out: %s" % (name, (r.stderr or r.stdout).strip()[:200]))
            return 1
        with open(out + ".boxes", encoding="utf-8") as f:
            for line in f:
                m = re.match(r"\w+#([\w-]+)\S* (-?\d+) -?\d+ (-?\d+) -?\d+$", line.strip())
                if m:
                    got[m.group(1)] = (int(m.group(2)), int(m.group(3)))
    shutil.rmtree(tmp, ignore_errors=True)
    n, bad = 0, []
    with open(os.path.join(ROOT, "fixtures", "fit.txt"), encoding="utf-8") as f:
        for line in f:
            w = line.split()
            if len(w) != 3 or w[0].startswith("#"):
                continue
            want = (float(w[1]), float(w[2]))
            if w[0] not in got:
                bad.append("%s: not laid out as a box" % w[0])
                continue
            n += 1
            g = got[w[0]]
            if abs(g[0] - want[0]) > TOL or abs(g[1] - want[1]) > TOL:
                bad.append("%s: at %d, %d wide (Chromium: at %.1f, %.1f wide)" % (w[0], g[0], g[1], want[0], want[1]))
    if bad:
        print("\n".join(bad[:12]))
        print("SIZES DIFFER (%d of %d boxes)" % (len(bad), n + len(bad)))
        return 1
    print("SIZES MATCH (%d boxes across the page as Chromium has them)" % n)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
