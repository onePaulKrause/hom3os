"""The layout engine's reference over the sample pages (server/tests): each page laid out by CSS rules
(box model, block and inline flow) without an error. Prints LAYOUT REFERENCE: n pages."""
import os, sys
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "model"))
os.environ.setdefault("HOM3_FONTS", os.path.join(ROOT, "fonts"))
import layout_model as L  # noqa: E402
import nfe_model as M  # noqa: E402


COMPARE = ["sample_header.html", "sample_icons.html", "sample_styled.html", "sample_setup.html", "sample_settings.html", "sample_runs.html", "sample_upload.html", "sample_grid.html", "sample_flex.html", "sample_position.html", "sample_overflow.html", "sample_lengths.html", "sample_hidden.html", "sample_layers.html", "sample_gridfloor.html", "sample_arcade.html", "sample_text.html", "sample_stack.html", "sample_svgcss.html", "sample_secmon.html", "sample_navbar.html", "sample_pct.html", "sample_overlay.html", "sample_tables.html", "sample_type.html", "sample_edges.html", "sample_rowtable.html", "sample_paint.html", "sample_inline.html", "sample_pseudo.html", "sample_grads.html", "sample_scene.html", "sample_strokes.html", "sample_pictures.html", "sample_marks.html", "sample_seetext.html", "sample_backgrounds.html", "sample_scheme.html", "sample_fit.html", "sample_fitrows.html"]


def _same_rows(a, b):
    """How many rows from the top the two images agree on, over their common width."""
    w = min(a[0], b[0])
    for y in range(min(a[1], b[1])):
        ra = a[2][y * a[0] * 4:(y * a[0] + w) * 4]
        rb = b[2][y * b[0] * 4:(y * b[0] + w) * 4]
        if any(ra[i] != rb[i] for i in range(len(ra)) if i % 4 != 3):
            return y
    return min(a[1], b[1])


def compare(rust, fonts, themes, tests):
    """The client's layout engine against the reference, pixel for pixel, on the sample pages
    (the icons page carries inline svg and an image)."""
    import subprocess
    import tempfile
    import png_model as PM
    static = os.path.join(tests, "static")
    tmp = tempfile.mkdtemp(prefix="hom3layout-")
    bad = []
    deltas = []
    boxdiff = []
    for p in COMPARE:
        src = os.path.join(tests, p)
        if not os.path.isfile(src):
            continue
        L.BOXES = []
        cv, h = L.render(open(src, encoding="utf-8").read(), fonts, themes, [("/static", static)])
        ref_boxes, L.BOXES = L.BOXES, None
        saved = M.H
        M.H = len(cv.px) // M.W
        refp = os.path.join(tmp, p + ".ref.png")
        try:
            cv.png(refp)
        finally:
            M.H = saved
        ref = open(refp, "rb").read()
        out = os.path.join(tmp, p + ".png")
        env = dict(os.environ, HOM3_PANEL=os.environ.get("HOM3_PANEL", "%dx%d;%d" % (M.W, M.H, 189)))
        r = subprocess.run([rust, "layout", src, out, static], capture_output=True, text=True, env=env, timeout=120)
        if r.returncode != 0 or not os.path.isfile(out):
            bad.append("%s: the client did not lay it out (%s)" % (p, (r.stderr or r.stdout).strip()[:160]))
            continue
        # the first block box placed differently: where the port leaves its reference
        try:
            cli_boxes = open(out + ".boxes", encoding="utf-8").read().split("\n")
        except OSError:
            cli_boxes = []
        same_boxes = True
        for i in range(max(len(ref_boxes), len(cli_boxes))):
            ra = ref_boxes[i] if i < len(ref_boxes) else "(none)"
            ca = cli_boxes[i] if i < len(cli_boxes) else "(none)"
            if ra != ca:
                boxdiff.append("BOX %s #%d: ref %s | client %s" % (p.replace("sample_", "").replace(".html", ""), i, ra, ca))
                same_boxes = False
                break
        said = [ln.strip() for ln in ((r.stdout or "") + (r.stderr or "")).splitlines() if ln.startswith("layout:") or ln.startswith("laid out")]
        a = PM.decode(ref)
        b = PM.decode(open(out, "rb").read())
        if (a[0], a[1]) != (b[0], b[1]) and same_boxes:
            # every box placed alike, the page a different height: what the port says about it
            boxdiff.append("HEIGHT %s: all %d boxes alike (outermost ref %s | client %s); client: %s" % (
                p.replace("sample_", "").replace(".html", ""), len(ref_boxes), ref_boxes[-1] if ref_boxes else "-",
                cli_boxes[-1] if cli_boxes else "-", " / ".join(said)[:200] or "nothing said"))
        if (a[0], a[1]) != (b[0], b[1]):
            # short, numbers first (the left of a photo is what shows): the height difference
            # and how far down the two agree, which tells an offset from a scale
            same = _same_rows(a, b)
            deltas.append(b[1] - a[1])
            bad.append("h %d/%d (%+d) w %d/%d same to row %d: %s" % (a[1], b[1], b[1] - a[1], a[0], b[0], same, p.replace("sample_", "").replace(".html", "")))
            continue
        pa, pb = a[2], b[2]
        n = 0
        first = None
        for i in range(0, len(pa), 4):
            if pa[i] != pb[i] or pa[i + 1] != pb[i + 1] or pa[i + 2] != pb[i + 2]:
                n += 1
                if first is None:
                    first = ((i // 4) % a[0], (i // 4) // a[0])
        if n:
            bad.append("%s: %d pixels differ, first at %s" % (p, n, first))
        elif not same_boxes:
            # the pictures agree but a box is placed or sized differently (a box with nothing
            # drawn at its edge): still a difference between the two engines
            bad.append("%s: the pictures agree, a box does not (the BOX line below)" % p)
    done = [p for p in COMPARE if os.path.isfile(os.path.join(tests, p))]
    if bad:
        for b in bad:
            print("DIFF " + b)
        if deltas:
            print("LAYOUT heights, client minus reference: " + " ".join("%+d" % d for d in deltas))
        for line in boxdiff:
            print(line)
        print("LAYOUT DIFFER (%d of %d pages): the client port is not the reference yet" % (len(bad), len(done)))
        return 1
    print("LAYOUT MATCH (%d pages: the client lays them out as the reference does)" % len(done))
    return 0


def main():
    fonts = M.load_fonts(os.environ["HOM3_FONTS"])
    themes = M.load_themes(os.path.join(ROOT, "client", "src", "theme.rs"))
    tests = os.path.join(ROOT, "server", "tests")
    pages = sorted(f for f in os.listdir(tests) if f.endswith(".html"))
    bad = 0
    for p in pages:
        try:
            _cv, h = L.render(open(os.path.join(tests, p), encoding="utf-8").read(), fonts, themes, [("/static", os.path.join(tests, "static"))])
            print("ok   %-24s %5d px tall" % (p, h))
        except Exception as e:
            bad += 1
            print("FAIL %-24s %s: %s" % (p, type(e).__name__, e))
    print("LAYOUT REFERENCE: %d pages laid out%s" % (len(pages) - bad, "" if not bad else ", %d failed" % bad))
    if len(sys.argv) > 1 and os.path.isfile(sys.argv[1]):
        try:
            return compare(sys.argv[1], fonts, themes, tests) or (1 if bad else 0)
        except Exception as e:  # noqa: BLE001
            print("LAYOUT DIFFER: the comparison itself failed: %s: %s" % (type(e).__name__, e))
            return 1
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
