"""The engine's HTML tree (hom3nfe htmlcheck) against the server module's _Tree, page by page.
    python3 tools/htmlcheck.py BIN [PAGE.html ...]      (default: the sample pages in server/tests)
Prints one line per page and HTML TREES MATCH (n pages) or HTML TREES DIFFER."""
import json, os, subprocess, sys
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "server"))
import hom3os_screens as v  # noqa: E402


def dump(el):
    kids, text = [], ""
    for k in el.kids:
        if isinstance(k, str):
            text += k
        else:
            if text:
                kids.append(text)
                text = ""
            kids.append(dump(k))
    if text:
        kids.append(text)
    return {"t": el.tag, "a": dict(el.a), "c": kids}


def server_tree(html):
    t = v._Tree()
    t.feed(html)
    t.close()
    return dump(t.root)


def first_difference(a, b, path="root"):
    if type(a) != type(b):
        return "%s: %s vs %s" % (path, type(a).__name__, type(b).__name__)
    if isinstance(a, dict):
        if a["t"] != b["t"] or a["a"] != b["a"]:
            return "%s: <%s %s> vs <%s %s>" % (path, a["t"], a["a"], b["t"], b["a"])
        for i, (x, y) in enumerate(zip(a["c"], b["c"])):
            d = first_difference(x, y, "%s/%s[%d]" % (path, a["t"], i))
            if d:
                return d
        if len(a["c"]) != len(b["c"]):
            return "%s: %d vs %d children" % (path, len(a["c"]), len(b["c"]))
        return None
    if a != b:
        return "%s: text %r vs %r" % (path, a[:60], b[:60])
    return None


def main(argv):
    if not argv:
        print(__doc__)
        return 2
    binary = argv[0]
    pages = argv[1:] or sorted(os.path.join(ROOT, "server", "tests", f) for f in os.listdir(os.path.join(ROOT, "server", "tests")) if f.endswith(".html"))
    bad = 0
    for p in pages:
        html = open(p, encoding="utf-8", errors="replace").read()
        want = server_tree(html)
        r = subprocess.run([binary, "htmlcheck", p], capture_output=True, text=True)
        if r.returncode != 0:
            print("FAIL %-28s %s" % (os.path.basename(p), r.stderr.strip()[:120]))
            bad += 1
            continue
        try:
            got = json.loads(r.stdout)
        except ValueError as e:
            print("FAIL %-28s bad JSON from the engine: %s" % (os.path.basename(p), e))
            bad += 1
            continue
        d = first_difference(got, want)
        if d:
            print("DIFF %-28s %s" % (os.path.basename(p), d))
            bad += 1
        else:
            print("ok   %-28s %d bytes" % (os.path.basename(p), len(html)))
    print("HTML TREES MATCH (%d pages)" % len(pages) if not bad else "HTML TREES DIFFER (%d of %d pages)" % (bad, len(pages)))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
