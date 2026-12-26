"""Convert every page template in the app's source tree (read only) through the server module and
report what fails, so a page that falls back to its variables on the board is caught here.
    python3 tools/templates_check.py [APPTREE]   (default: $HOM3_DEVTREE, else ~/hom3-desktop)
Templates are Jinja, not rendered pages, so some noise is expected; a failure names its page."""
import io, os, sys
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "server"))
import hom3os_screens as v  # noqa: E402
v.SAY_UNMAPPED = False  # the sweep reports in its own lines  # noqa: E402

import glob
import json
import re
# where the HOM3 app's source is looked for when neither an argument nor HOM3_DEVTREE names it
CANDIDATES = [os.path.expanduser("~/hom3-desktop")]


def find_devtree():
    for pat in CANDIDATES:
        for d in sorted(glob.glob(pat)):
            if os.path.isdir(d):
                return d
    return None


def main(argv):
    named = argv[0] if argv else os.environ.get("HOM3_DEVTREE")
    dev = named or find_devtree()
    if not dev or not os.path.isdir(dev):
        if named:
            print("TEMPLATES: %s is not a folder (the app's source tree, from the command or HOM3_DEVTREE); skipped" % named)
        else:
            print("TEMPLATES: the app's source tree was not given (set HOM3_DEVTREE=/path/to/it; looked at %s); skipped" % ", ".join(CANDIDATES))
        return 0
    pages, static = [], []
    for dp, dn, fn in os.walk(dev):
        dn[:] = [d for d in dn if d not in (".git", "node_modules", "__pycache__", ".venv", "venv")
                 and not (d == "data" and os.path.abspath(dp) == os.path.abspath(dev))]  # the app's data: backups, not pages
        if os.path.basename(dp) == "static":
            static.append(("/static", dp))
        if "templates" in dp.split(os.sep):
            pages += [os.path.join(dp, f) for f in fn if f.endswith(".html")]
    bad, empty, files, no_upload = [], [], 0, []
    import inventory
    roots = inventory.template_roots(pages)
    gapmap = inventory.Map(open(v.__file__, encoding="utf-8").read())
    counts = {}
    page_ready_n = 0
    page_js_n = 0
    bridge = []
    # layouts and partials are measured through the pages that use them, not as pages
    used = set()
    for p0 in pages:
        try:
            raw = open(p0, encoding="utf-8", errors="replace").read()
        except OSError:
            continue
        used.update(m.group(1) for m in inventory.EXT_RE.finditer(raw))
        used.update(m.group(1) for m in inventory.INC_RE.finditer(raw))
    for p in sorted(pages):
        # the page as the board renders it: its layout's blocks filled, its includes inlined
        html = inventory.resolve(p, roots) or open(p, encoding="utf-8", errors="replace").read()
        err = io.StringIO()
        old = sys.stderr
        sys.stderr = err
        try:
            t = v.html_view(html, os.path.basename(p), static[:4])
        except Exception as e:
            t = None
            bad.append("%s: %s: %s" % (os.path.relpath(p, dev), type(e).__name__, e))
        finally:
            sys.stderr = old
        logged = err.getvalue().strip()
        if logged:
            bad.append("%s: %s" % (os.path.relpath(p, dev), logged.splitlines()[0][:160]))
        elif t is not None and not t.get("c"):
            empty.append(os.path.relpath(p, dev))
        rel = os.path.relpath(p, dev)
        counts[rel] = len(list(v._walk_nodes(t))) if t is not None else 0
        pname = "/" + os.path.splitext(os.path.basename(p))[0]
        try:
            if t is not None and v.page_ready(html, pname, js=True):
                page_js_n += 1
        except TypeError:
            pass
        if t is not None and hasattr(v, "page_ready") and v.page_ready(html, pname):
            page_ready_n += 1
            # the bridge: every control the converter acts on must carry its action on the real page
            try:
                pa = v.page_with_actions(html, static[:4]) or ""
                real = len(re.findall(r'data-h3="', pa)) - pa.count("&quot;t&quot;:&quot;form&quot;")
                acts = [n for n in v._walk_nodes(t) if any(n.get(k) for k in ("go", "send", "post", "api", "swap", "submit"))
                        or n.get("t") in ("field", "file", "select", "toggle")]
                bridge.append((rel, len(acts), real, list(v.STATE.get("bridge_lost") or [])[:4]))
            except Exception as e:  # noqa: BLE001
                bridge.append((rel, -1, 0, [type(e).__name__]))
        named = [os.path.relpath(p, r) for r in roots if p.startswith(r + os.sep)]
        if any(nm in used for nm in named):
            pass  # a layout or partial: its gaps count on the pages that carry it
        else:
          try:
            tt = v._Tree()
            tt.feed(html)
            tt.close()
            scripts_text = "\n".join(list(tt.scripts) + list(v.page_script_files(tt.script_srcs, static[:4])))
            gapmap.page(v, rel, html, t, scripts_text, inventory.page_css(v, html, static[:4]))
          except Exception as e:  # noqa: BLE001
            gapmap.add("pages the inventory could not measure (%s)" % type(e).__name__, "engine", rel)
        if t is not None:
            sent = set()
            for n in v._walk_nodes(t):
                steps = n.get("send")
                for step in (steps if isinstance(steps, list) else []):
                    vals = step.get("vals") if isinstance(step, dict) else None
                    for val in (vals.values() if isinstance(vals, dict) else []):
                        if isinstance(val, str) and val.startswith("$file:"):
                            sent.add(val[6:])
            for n in v._walk_nodes(t):
                if n.get("t") == "file":
                    files += 1
                    if not n.get("send") and not n.get("f") and (n.get("id") or n.get("n")) not in sent:
                        no_upload.append((os.path.relpath(p, dev), n.get("x"), n.get("id") or n.get("n")))
    print("TEMPLATES: %d pages converted, %d with a failing element or page, %d with nothing native (partials, chrome)" % (len(pages), len(bad), len(empty)))
    for b in bad[:20]:
        print("   FAIL " + b)
    # pages that lost most of what they showed since the last sweep (the Library page once did)
    cpath = os.path.join(os.path.expanduser("~"), "engine-templates-counts.json")
    try:
        before = json.load(open(cpath))
    except Exception:  # noqa: BLE001
        before = {}
    shrank = [(k, before[k], counts[k]) for k in sorted(counts) if before.get(k, 0) >= 10 and counts[k] * 2 < before[k]]
    for k, a, b in shrank[:12]:
        print("SHRANK: %s: %d -> %d native nodes since the last sweep" % (k, a, b))
    try:
        json.dump(counts, open(cpath, "w"))
    except OSError:
        pass
    rows = gapmap.write(os.path.join(os.path.expanduser("~"), "engine-inventory.txt"))
    print("INVENTORY: %d gaps over %d pages (engine %d, app %d); the full map with every page: ~/engine-inventory.txt" % (
        len(rows), gapmap.pages, sum(1 for r in rows if r[3] == "engine"), sum(1 for r in rows if r[3] == "app")))
    for np, n, label, owner, pg in rows[:18]:
        print("   inv %3d pages  %-6s %s" % (np, owner, label[:110]))
    print("PAGE MODE: %d of %d pages drawn as the app draws them (the rest: HTMX swaps or live regions, or the door)" % (
        page_ready_n, len(pages)))
    print("PAGE MODE WITH JAVASCRIPT: %d of %d (an engine that runs the page's scripts and HTMX; the rest: the door)" % (
        page_js_n, len(pages)))
    if bridge:
        conv_n = sum(max(0, b[1]) for b in bridge)
        real_n = sum(min(b[2], max(0, b[1])) for b in bridge)
        short = sorted([b for b in bridge if b[2] < b[1]], key=lambda b: b[2] - b[1])
        print("BRIDGE: %d of %d controls carry their action on the real page (%d pages short)" % (real_n, conv_n, len(short)))
        for rel, nc, nr, labels in short[:4]:
            print("   bridge %s: %d of %d (lost: %s)" % (rel, nr, nc, ", ".join(l for l in labels if l) or "?"))
    print("UPLOADS: %d file inputs, %d with an upload%s" % (files, files - len(no_upload),
          "" if not no_upload else "; without: " + "; ".join("%s: %s (#%s)" % u for u in no_upload[:6])))
    # how the app wires each one: the lines of its code that name the input (templates and scripts)
    code_files = []
    for dp, dn, fn in os.walk(dev):
        dn[:] = [d for d in dn if d not in (".git", "node_modules", "__pycache__", ".venv", "venv", "data")]
        code_files += [os.path.join(dp, f) for f in fn if f.endswith((".js", ".html"))]
    made = 0
    for cf in sorted(code_files):
        try:
            lines = open(cf, encoding="utf-8", errors="replace").read().splitlines()
        except OSError:
            continue
        for i, line in enumerate(lines, 1):
            if "createElement" in line and "input" in line and made < 6 and "file" in "".join(lines[max(0, i - 2):i + 6]):
                print("   code (a file input made in script): %s:%d: %s" % (os.path.relpath(cf, dev), i, line.strip()[:400]))
                for j in range(max(0, i - 13), min(len(lines), i + 12)):
                    if j != i - 1:
                        print("   code   %s:%d: %s" % (os.path.relpath(cf, dev), j + 1, lines[j].rstrip()[:300]))
                made += 1
    for _tpl, _x, ident in no_upload[:3]:
        shown = 0
        for cf in sorted(code_files):
            try:
                lines = open(cf, encoding="utf-8", errors="replace").read().splitlines()
            except OSError:
                continue
            for i, line in enumerate(lines, 1):
                if ident and ident in line and shown < 6:
                    print("   code #%s: %s:%d: %s" % (ident, os.path.relpath(cf, dev), i, line.strip()[:400]))
                    shown += 1
                    # a tag that goes on over the next lines: print them up to its '>'
                    tail = line[line.rfind("<"):] if "<" in line else ""
                    j = i
                    while tail and ">" not in tail and j < len(lines) and j < i + 6:
                        nxt = lines[j]
                        print("   code #%s: %s:%d: %s" % (ident, os.path.relpath(cf, dev), j + 1, nxt.strip()[:400]))
                        for call in re.findall(r'on(?:change|click|input)="\s*(?:return\s+)?([A-Za-z_$][\w$]*)\s*\(', nxt):
                            line += " " + nxt  # so the function it calls is printed below
                        tail += nxt
                        j += 1
                    # the function a handler on this line calls: its first lines, from the same file
                    for call in re.findall(r'on(?:change|click|input)="\s*(?:return\s+)?([A-Za-z_$][\w$]*)\s*\(', line):
                        pat = r"(?:function\s+%s\s*\(|\b%s\s*=\s*(?:async\s*)?(?:function|\())" % (re.escape(call), re.escape(call))
                        for j, fl in enumerate(lines):
                            if re.search(pat, fl):
                                for k2 in range(j, min(len(lines), j + 10)):
                                    print("   code #%s: %s:%d: %s" % (ident, os.path.relpath(cf, dev), k2 + 1, lines[k2].strip()[:400]))
                                break
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Exception as e:  # noqa: BLE001
        import traceback
        tb = traceback.extract_tb(sys.exc_info()[2])[-1]
        print("TEMPLATES: the sweep itself failed: %s: %s (%s line %d)" % (type(e).__name__, e, os.path.basename(tb.filename), tb.lineno))
        sys.exit(1)
