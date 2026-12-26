#!/usr/bin/env python3
"""Pages that run their own scripts, through the engine on the PC (the engine built with QuickJS).

    python3 tools/pagecheck.py BIN own             this repository's test pages (server/tests) through
                                                   tools/flow_js.txt; exit 1 when a check fails
    python3 tools/pagecheck.py BIN app [APPTREE]   every page of the app's source tree (read only),
                                                   drawn with empty data; exit 1 only when the
                                                   engine stops on a page

The pages are served by tools/appserve.py inside this process (127.0.0.1, a free port), the way
the board hands a page to the engine. Pictures: /tmp/engine-pagejs, /tmp/engine-apppages."""
import json
import os
import re
import subprocess
import sys
import threading

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "tools"))
import appserve  # noqa: E402

# what a page's scripts said that is a fault (the rest is the page's own messages)
FAULT = re.compile(r"\berror\b|\berr\b|not available here|nobody caught|exception|is not a function|not defined|undefined", re.I)


def start(own, dev=None):
    srv, what = appserve.serve(0, dev, own)
    if srv is None:
        return None, what
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, what


def engine(bin_, port, flow, out, store=None, timeout=600, full_size=False):
    """(exit code, everything the engine printed in order, whether it ran out of time)"""
    env = dict(os.environ)
    env["HOM3_FONTS"] = os.path.join(ROOT, "fonts")
    if store:
        env["HOM3_PAGE_STORE"] = store
    if full_size:
        # 3D canvases at their own size however slow this PC is (the test pages' pictures are checked)
        env["HOM3_GL_SCALE"] = "1"
    os.makedirs(out, exist_ok=True)
    try:
        p = subprocess.run([bin_, "script", str(port), flow, out], stdout=subprocess.PIPE,
                           stderr=subprocess.STDOUT, env=env, timeout=timeout)
        return p.returncode, p.stdout.decode("utf-8", "replace"), False
    except subprocess.TimeoutExpired as e:
        return -1, (e.stdout or b"").decode("utf-8", "replace"), True


def own(bin_):
    srv, what = start(True)
    if srv is None:
        print("PAGE SCRIPTS FAIL: " + what)
        return 1
    rc, out, late = engine(bin_, srv.server_address[1], os.path.join(ROOT, "tools", "flow_js.txt"), "/tmp/engine-pagejs", timeout=180, full_size=True)
    srv.shutdown()
    sys.stdout.write(out)
    m = re.search(r"^SCRIPT (PASS|FAIL) \((.*)\)\s*$", out, re.M)
    if late:
        print("PAGE SCRIPTS FAIL (the engine did not finish in 180 s)")
        return 1
    said = log_said(out)
    if said:
        print("PAGE SCRIPTS FAIL (the log of a page's requests: %s)" % said)
        return 1
    if m and m.group(1) == "PASS" and rc == 0:
        n = re.match(r"(\d+) checks", m.group(2))
        print("PAGE SCRIPTS PASS (%s)" % ("%d checks" % (int(n.group(1)) + 1) if n else m.group(2)))
        return 0
    print("PAGE SCRIPTS FAIL (%s)" % (m.group(2) if m else "the engine stopped, exit %d" % rc))
    return 1


def log_said(out):
    """What is wrong with the engine's log of page script requests, or "": a GET said once per
    address while its page is shown, a POST and a failed request every time (the geometry page's
    poll button, tapped twice: 3 GETs of one address, 2 POSTs and 1 missing address each time,
    after the reject button's one missing address)."""
    seen, twice, poll_get, poll_post, none = set(), [], 0, 0, 0
    for ln in out.splitlines():
        if ln.startswith("engine: page scripts running on "):
            seen = set()
            continue
        m = re.match(r"^engine: page script fetch (\S+) (\S+) (\(\d+.*\)|failed: .*)$", ln)
        if not m:
            continue
        method, url, how = m.groups()
        path = re.split(r"[?#]", url)[0]
        if method == "GET" and how.startswith("("):
            if path in seen:
                twice.append(path)
            seen.add(path)
        if path == "/__t/page_geom.html":
            poll_get += 1
        elif path == "/api/poll" and method == "POST" and how.startswith("(200"):
            poll_post += 1
        elif path == "/api/none" and how.startswith("failed: 404"):
            none += 1
    if twice:
        return "said twice while its page was shown: %s" % ", ".join(sorted(set(twice))[:3])
    if (poll_get, poll_post, none) != (1, 4, 3):
        return "the poll said its address %d times (1 wanted), its POST %d (4), its missing address %d (3)" % (poll_get, poll_post, none)
    return ""


def shot_name(path, seen):
    n = re.sub(r"[^a-z0-9]+", "_", path.strip("/").lower()).strip("_") or "home"
    while n in seen:
        n += "_"
    seen.add(n)
    return n


def app(bin_, dev):
    srv, what = start(False, dev)
    if srv is None:
        print("APP PAGES: skipped (%s)" % what)
        return 0
    port = srv.server_address[1]
    pages = srv.app.page_paths()
    out_dir = "/tmp/engine-apppages"
    os.makedirs(out_dir, exist_ok=True)
    store = os.path.join(out_dir, "store.json")
    with open(store, "w") as f:  # the app's own first-run screens stay closed, as on a set-up board
        json.dump({"launch_skip": "1", "h3.kbd.mode": "off"}, f)
    seen = set()
    names = [shot_name(p, seen) for p in pages]
    said, stopped, i = {}, [], 0
    while i < len(pages):
        flow = os.path.join(out_dir, "flow.txt")
        with open(flow, "w") as f:
            for p, n in zip(pages[i:], names[i:]):
                f.write("go %s\nwait 250\nshot %s\n" % (p, n))
        rc, out, late = engine(bin_, port, flow, out_dir, store, timeout=60 + 10 * (len(pages) - i))
        cur, k = [], i
        for line in out.splitlines():  # what was printed up to a page's picture belongs to that page
            m = re.match(r"^(?:ok|FAIL) +shot (\S+)", line)
            if m and k < len(pages) and m.group(1) == names[k]:
                said[pages[k]], cur, k = cur, [], k + 1
                continue
            cur.append(line)
        if k >= len(pages):
            break
        said[pages[k]] = cur  # the engine stopped (or ran out of time) on this page
        stopped.append((pages[k], [ln for ln in cur if ln.strip()][-6:], late))
        i = k + 1
    srv.shutdown()
    faults, notes = {}, 0
    for p in pages:
        for ln in said.get(p, []):
            if ln.startswith("engine: page layout:"):
                notes += 1
            elif ln.startswith("engine: page script: ") and FAULT.search(ln[21:]):
                faults.setdefault(re.sub(r"\(<input>:\d+:\d+\)", "", ln[21:]).strip()[:150], []).append(p)
    bad = sorted({p for ps in faults.values() for p in ps})
    print("APP PAGES: %d of %d drawn with empty data (pictures in %s), %d with script errors, %d stopped the engine, %d layout notes"
          % (len(pages) - len(stopped), len(pages), out_dir, len(bad), len(stopped), notes))
    for p, tail, late in stopped:
        print("   STOPPED on %s%s:" % (p, " (out of time)" if late else ""))
        for ln in tail:
            print("      " + ln[:200])
    for msg, ps in sorted(faults.items(), key=lambda kv: -len(kv[1]))[:8]:
        print("   %s: %s" % (", ".join(sorted(set(ps))[:4]) + (" +%d" % (len(set(ps)) - 4) if len(set(ps)) > 4 else ""), msg))
    print()
    for p, n in zip(pages, names):  # everything, page by page, for the log
        lines = [ln for ln in said.get(p, []) if ln.startswith("engine:") and "page scripts running" not in ln]
        print("%s (%s.png)%s" % (p, n, "" if lines else ": quiet"))
        for ln in lines:
            print("   " + ln[:240])
    return 1 if stopped else 0


def main(argv):
    if len(argv) < 2 or argv[1] not in ("own", "app"):
        print(__doc__)
        return 2
    bin_ = os.path.abspath(argv[0])
    if not os.path.isfile(bin_):
        print("pagecheck: no engine at %s" % bin_)
        return 1
    return own(bin_) if argv[1] == "own" else app(bin_, argv[2] if len(argv) > 2 else None)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
