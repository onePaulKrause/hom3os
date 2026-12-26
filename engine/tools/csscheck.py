"""The engine's declared CSS values per element (hom3nfe csscheck) against the server module's
cascade, page by page: python3 tools/csscheck.py BIN [PAGE.html ...]
Prints one line per page and CSS DECLARED MATCH (n pages) or CSS DECLARED DIFFER."""
import json, os, subprocess, sys
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "server"))
import hom3os_screens as v  # noqa: E402
STATIC = os.path.join(ROOT, "server", "tests", "static")


def _hexa(c):
    return "#%02x%02x%02x/%.2f" % (max(0, min(255, c[0])), max(0, min(255, c[1])), max(0, min(255, c[2])), c[3])


def _computed(st):
    d = {"fs": "%.2f" % st.get("font-size", v.ROOT_PX), "fw": st.get("font-weight", 400), "fs_set": bool(st.get("fs_set")),
         "bg_eff": _hexa(st["bg_eff"]), "fd": st.get("flex-direction"), "fwrap": st.get("flex-wrap")}
    for key, out in (("text-transform", "tt"), ("text-align", "ta"), ("display", "display"), ("grid", "grid"),
                     ("grid-column", "gcol"), ("grid-column-start", "gcs"), ("grid-column-end", "gce"), ("ovx", "ovx"), ("ovy", "ovy"),
                     ("grid-rows", "grows"), ("grid-row", "grow_at")):
        if key in st:
            d[out] = st[key]
    for key in ("color", "bg", "bd"):
        if key in st:
            d[key] = _hexa(st[key])
    if st.get("grad"):
        d["grad"] = [_hexa(st["grad"][0]), _hexa(st["grad"][1]), st["grad"][2]]
    if "r" in st:
        d["r"] = st["r"]
    for key in ("rp", "fade"):
        if st.get(key):
            d[key] = st[key]
    if "bga" in st:
        d["bga"] = "%d,%d,%d,%.3f" % tuple(st["bga"])
    if st.get("valign"):
        d["va"] = st["valign"]
    if st.get("collapse"):
        d["bcol"] = True
    if st.get("spacing"):
        d["bsp"] = ["%.2f" % st["spacing"][0], "%.2f" % st["spacing"][1]]
    if st.get("caption-bottom"):
        d["capb"] = True
    if st.get("table-fixed"):
        d["tfix"] = True
    if st.get("ff"):
        d["ff"] = st["ff"]
    if st.get("italic"):
        d["it"] = True
    if "ls" in st:
        d["ls"] = "%.2f" % st["ls"]
    if st.get("ellipsis"):
        d["ell"] = True
    if st.get("lst"):
        d["lst"] = st["lst"]
    if st.get("bd4") and any(x is not None for x in st["bd4"]):
        d["bd4"] = " ".join("%d,%d,%d" % tuple(x[:3]) if x is not None else "-" for x in st["bd4"])
    if st.get("deco"):
        d["td"] = st["deco"]
    if st.get("deco-c"):
        d["tdc"] = "%d,%d,%d" % tuple(st["deco-c"][:3])
    for key in ("hidden", "fixed", "invisible", "inert", "nowrap"):
        if st.get(key):
            d[key] = True
    if st.get("ws"):
        d["ws"] = st["ws"]
    for key in ("grow", "gap", "padding"):
        if key in st:
            d[key] = "%.2f" % st[key]
    if st.get("order"):
        d["order"] = st["order"]
    for key in ("snap-x", "snap-al"):
        if st.get(key):
            d[key] = st[key]

    def bl(x):
        if isinstance(x, tuple):
            if x[0] == "%":
                return "%.2f%%" % x[1]
            if x[0] == "lin":
                return "lin(%.2f,%.2f%%)" % (x[1], x[2])
            return "%s(%s)" % (x[0], ",".join("%.2f+%.2f%%" % (a, b) for a, b in x[1]))
        if x == "auto":
            return "auto"
        return "%.2f" % x
    if st.get("tf"):
        d["tf"] = " ".join("%s(%s)" % (n, ",".join(bl(a[1]) if a[0] == "len" else ("%.4f" % a[1] if a[0] == "num" else "%.4frad" % a[1]) for a in args)) for n, args in st["tf"])
    if st.get("tfo"):
        d["tfo"] = "%s %s %.2f" % (bl(st["tfo"][0]), bl(st["tfo"][1]), st["tfo"][2])
    if "persp" in st:
        d["persp"] = "%.2f" % st["persp"]
    if st.get("pso"):
        d["pso"] = "%s %s" % (bl(st["pso"][0]), bl(st["pso"][1]))
    if st.get("bfh"):
        d["bfh"] = True
    if st.get("p3d"):
        d["p3d"] = True
    if st.get("resize-none"):
        d["rsn"] = True
    if st.get("aspect"):
        d["ar"] = "%.4f%s" % (st["aspect"][0], " auto" if st["aspect"][1] else "")
    if st.get("accent"):
        d["accent"] = _hexa(st["accent"])
    if st.get("dark"):
        d["dark"] = "1"
    if st.get("app-none"):
        d["app-none"] = True
    d["margin4"] = [bl(x) for x in st.get("margin4", [0, 0, 0, 0])]
    d["padding4"] = [bl(x) for x in st.get("padding4", [0, 0, 0, 0])]
    d["border4"] = ["%.2f" % x for x in st.get("border4", [0, 0, 0, 0])]
    for key in ("margin-set", "padding-set", "border-set", "fs-own", "color-own", "border-box"):
        if st.get(key):
            d[key] = True
    for key in ("width", "height", "min-width", "max-width", "min-height", "max-height", "basis", "pos-top", "pos-bottom"):
        if key in st:
            d[key] = bl(st[key])
    if "line-height" in st:
        d["line-height"] = "%.2f" % st["line-height"]
    for key in ("justify-content", "align-items", "align-self", "align-content", "justify-items", "justify-self", "position"):
        if key in st:
            d[key] = st[key]
    if st.get("fit"):
        d["fit"] = st["fit"]
    for key in ("shrink", "row-gap"):
        if key in st:
            d[key] = "%.2f" % st[key]
    if st.get("grads"):
        d["grads"] = " / ".join(v.grad_text(g) for g in st["grads"])
    if st.get("bg-geo") and any(g != v.BG_GEO for g in st["bg-geo"]):
        d["bggeo"] = " / ".join(v.geo_text(g) for g in st["bg-geo"])
    if st.get("tsh"):
        d["tsh"] = ";".join("%.2f,%.2f,%.2f,%s" % (a, b, c, ("%d,%d,%d,%.2f" % (col[0], col[1], col[2], col[3])) if col is not None else "-") for a, b, c, col in st["tsh"])
    if st.get("bgc"):
        c = st["bgc"]
        d["bgc"] = "%d,%d,%d,%.2f" % (c[0], c[1], c[2], c[3])
    if st.get("dshadow"):
        a, b, c, col = st["dshadow"]
        d["dsh"] = "%.2f,%.2f,%.2f,%d,%d,%d,%.2f" % (a, b, c, col[0], col[1], col[2], col[3])
    for key, name in (("shadow", "shadows"), ("ishadow", "ishadows")):
        if st.get(name):
            d[key] = ";".join("%.2f,%.2f,%.2f,%.2f,%d,%d,%d,%.2f" % (a, b, c, e, col[0], col[1], col[2], col[3]) for a, b, c, e, col in st[name])
    if st.get("bst") and any(st["bst"]):
        d["bst"] = " ".join(str(k) for k in st["bst"])
    # its ::before and ::after: their styles and the text they generate
    for key, out in (("before", "::before"), ("after", "::after")):
        if st.get(key):
            pd = _computed(st[key])
            pd["gen"] = st[key].get("gen", "")
            d[out] = pd
    return d


def server_declared(html):
    t = v._Tree()
    t.feed(html)
    t.close()
    sheets = v.page_sheets(t.root, t.scripts, [("/static", STATIC)])
    st = v.styler_for(sheets)
    declared, computed = [], []
    for el in v._walk(t.root):
        declared.append({"t": el.tag, "d": dict(st._declared(el))})
        computed.append({"t": el.tag, "c": _computed(st.style(el))})
    return {"declared": declared, "computed": computed}


def main(argv):
    if not argv:
        print(__doc__)
        return 2
    binary = argv[0]
    pages = argv[1:] or sorted(os.path.join(ROOT, "server", "tests", f) for f in os.listdir(os.path.join(ROOT, "server", "tests")) if f.endswith(".html"))
    bad = 0
    for p in pages:
        html = open(p, encoding="utf-8", errors="replace").read()
        want = server_declared(html)
        r = subprocess.run([binary, "csscheck", p, STATIC], capture_output=True, text=True)
        try:
            got = json.loads(r.stdout) if r.returncode == 0 else None
        except ValueError:
            got = None
        if not isinstance(got, dict):
            print("FAIL %-28s %s" % (os.path.basename(p), (r.stderr or r.stdout).strip()[:140]))
            bad += 1
            continue
        d = None
        for part, key in (("declared", "d"), ("computed", "c")):
            g_list, w_list = got.get(part) or [], want[part]
            if len(g_list) != len(w_list):
                d = "%s: %d elements vs %d" % (part, len(g_list), len(w_list))
                break
            for i, (g, w) in enumerate(zip(g_list, w_list)):
                if g["t"] != w["t"] or g[key] != w[key]:
                    diff_keys = sorted(set(g[key]) ^ set(w[key])) or [k for k in sorted(w[key]) if g[key].get(k) != w[key][k]]
                    k0 = diff_keys[0] if diff_keys else "?"
                    d = "%s: element %d <%s>: %s: engine %r vs server %r" % (part, i, w["t"], k0, g[key].get(k0), w[key].get(k0))
                    break
            if d:
                break
        if d:
            print("DIFF %-28s %s" % (os.path.basename(p), d))
            bad += 1
        else:
            print("ok   %-28s %d elements, declared and computed" % (os.path.basename(p), len(want["declared"])))
    print("CSS MATCH (%d pages: declared and computed values)" % len(pages) if not bad else "CSS DIFFER (%d of %d pages)" % (bad, len(pages)))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
