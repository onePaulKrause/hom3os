"""The scroll blit is exact: a frame scrolled by dy equals the previous frame's content rows
moved by dy everywhere outside the newly exposed strip (which the same code draws). Run with
the reference model over real fixtures and scroll pairs; the Rust check is `hom3nfe blitcheck`.
    python3 tools/blitcheck_model.py"""
import json, os, sys
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "model"))
os.environ.setdefault("HOM3_FONTS", os.path.join(ROOT, "fonts"))
import nfe_model as M  # noqa: E402

CASES = [("dashboard.json", {}, [(0, 40), (40, 0), (100, 337), (337, 250)]),
         ("page_styled.json", {}, [(0, 7), (300, 120), (120, 600), (600, 590)]),
         ("page_form.json", {"fields": {"callsign": "Deck one"}, "focus": "callsign"}, [(0, 90), (90, 30)]),
         ("page_runs.json", {}, [(0, 3), (3, 0)])]


def main():
    fonts = M.load_fonts(os.environ["HOM3_FONTS"])
    themes = M.load_themes(os.path.join(ROOT, "client", "src", "theme.rs"))
    total = bad = 0
    for fx, state, pairs in CASES:
        tree = json.load(open(os.path.join(ROOT, "fixtures", fx)))
        for a, b in pairs:
            ca = M.render(fonts, themes, tree, dict(state, scroll=a))[0]
            cb = M.render(fonts, themes, tree, dict(state, scroll=b))[0]
            dy = b - a
            top = M.BAND + M.dp_bar_h() + (M.dp_nav_h() if tree.get("nav") else 0)
            bottom = M.H - (M.dp_kb_h() if state.get("focus") else 0)
            rows = range(top, bottom - dy) if dy > 0 else range(top - dy, bottom)
            diff = sum(1 for y in rows if ca.px[(y + dy) * M.W:(y + dy + 1) * M.W] != cb.px[y * M.W:(y + 1) * M.W])
            total += 1
            bad += 1 if diff else 0
            print("%-18s scroll %4d -> %4d: %s" % (fx, a, b, "exact" if not diff else "%d rows differ" % diff))
    print("BLIT EXACT (%d scrolls)" % total if not bad else "BLIT DIFFERS (%d of %d)" % (bad, total))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
