#!/usr/bin/env python3
"""A stand-in for the HOM3 app on the PC: the same answers the native views give,
so the client's door, cookies, forms and refusals can be tested without the app.
    python3 tools/mockapp.py PORT     (127.0.0.1 only; stdlib only; Ctrl+C to stop)"""
import json, os, re, secrets, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, urlsplit, parse_qs, quote

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FIX = lambda n: json.load(open(os.path.join(ROOT, "fixtures", n)))
PIN = "1234"
SESSIONS = set()
SAVED = {}
# the views are made for the reference panel (189 ppi, a CSS px at 1.3); the app's view module
# lays a page out for the client's own density (its X-HOM3-Panel header), so their px follow it
PX_KEYS = ("fs", "gap", "pd", "r")
# the Portal's web mode as the view module serves it on the device (GET/POST /ui/web): the app
# asked for a window when its Portal page opened; the engine answers when the window closes
WEB = {"pending": None, "armed": False, "close": None, "closed": []}


def scale_px(x, k):
    if isinstance(x, bool):
        return x
    if isinstance(x, (int, float)):
        return max(1, int(round(x * k))) if x > 0 else x
    if isinstance(x, list):
        return [scale_px(y, k) for y in x]
    return x


def for_density(v, k):
    if isinstance(v, dict):
        return {key: (scale_px(x, k) if key in PX_KEYS else for_density(x, k)) for key, x in v.items()}
    if isinstance(v, list):
        return [for_density(x, k) for x in v]
    return v


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def density(self):
        m = re.match(r"^\s*\d+x\d+;(\d+(?:\.\d+)?)\s*$", self.headers.get("X-HOM3-Panel", "") or "")
        return float(m.group(1)) / 189.0 if m else 1.0

    def send(self, code, body=None, ctype="application/json", headers=()):
        k = self.density()
        if isinstance(body, dict) and abs(k - 1.0) > 0.01:
            body = for_density(body, k)
        data = b"" if body is None else (body if isinstance(body, bytes) else json.dumps(body).encode())
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        for k, v in headers:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def unlocked(self):
        ck = self.headers.get("Cookie", "")
        return any(p.strip().split("=", 1)[-1] in SESSIONS for p in ck.split(";") if "=" in p)

    def do_GET(self):
        u = urlsplit(self.path)
        view = self.headers.get("X-HOM3-View") == "1"
        if u.path == "/off":
            return self.send(302, b"", "text/plain", [("Location", "http://evil.example/steal")])
        if u.path.startswith("/static/") and u.path.endswith((".png", ".jpg")) and "/.." not in u.path:  # the app's images
            p = os.path.join(ROOT, "fixtures", "images", u.path.rsplit("/", 1)[-1])
            if os.path.isfile(p):
                return self.send(200, open(p, "rb").read(), "image/jpeg" if p.endswith(".jpg") else "image/png")
            return self.send(404, {"detail": "no such image"})
        if u.path == "/room/vault/unlock":  # a room door served as plain HTML by the app, converted on the way out
            return self.send(200, FIX("page_room.json"))
        if u.path == "/ingest":  # a multipart form and a handler upload (fixtures/page_upload.json)
            t = FIX("page_upload.json")
            got = parse_qs(u.query).get("got", [""])[0]
            if got:
                t = json.loads(t) if isinstance(t, (bytes, str)) else t
                t["c"].insert(0, {"t": "text", "x": "Received " + got})
            return self.send(200, t)
        if u.path == "/runs":  # paragraphs with bold, coloured and linked runs (fixtures/page_runs.json)
            return self.send(200, FIX("page_runs.json"))
        if u.path == "/tasks":  # HTMX: a live search field and an hx-post that adds to a list (fixtures/page_tasks.json)
            return self.send(200, FIX("page_tasks.json"))
        if u.path == "/tasks/search":
            q = (parse_qs(u.query).get("q") or [""])[0]
            return self.send(200, {"t": "screen", "x": "found", "c": [{"t": "text", "x": "found: %s" % q}]})
        if u.path == "/tabs":  # HTMX tabs: hx-get buttons swapping a partial into #panel (fixtures/page_tabs.json)
            return self.send(200, FIX("page_tabs.json"))
        if u.path.startswith("/partials/tab/"):
            name = u.path.rsplit("/", 1)[-1]
            return self.send(200, {"t": "screen", "x": name.title(), "c": [{"t": "text", "x": "%s content, swapped in" % name.title()}]})
        if u.path == "/pipeline":  # a page with the app's own stylesheet applied (fixtures/page_styled.json)
            return self.send(200, FIX("page_styled.json"))
        if u.path == "/setup":  # a page whose actions are JavaScript fetch() handlers (fixtures/page_setup.json)
            return self.send(200, FIX("page_setup.json"))
        if u.path == "/account":  # a page converted from its HTML (fixtures/page_form.json)
            if not self.unlocked():
                return self.send(303, b"", "text/plain", [("Location", "/room/office?next=/account")])
            d = FIX("page_form.json")
            if "saved=1" in (u.query or ""):
                d["c"].insert(0, {"t": "text", "x": "Saved: " + SAVED.get("callsign", "?"), "s": "ok"})
            return self.send(200, d)
        if u.path == "/room/office":
            d = FIX("door.json")
            nxt = parse_qs(u.query).get("next", ["/"])[0]
            d["c"][0]["c"][1]["next"] = nxt if nxt.startswith("/") and not nxt.startswith("//") else "/"
            return self.send(200, d)
        if u.path == "/room/garage":  # a door whose page posts a form, not JSON
            d = FIX("door.json")
            f = d["c"][0]["c"][1]
            f["api"], f["enc"], f["next"] = "/api/room/garage/unlock", "form", "/"
            return self.send(200, d)
        if u.path == "/partials/vitals":
            if not self.unlocked():
                return self.send(303, b"", "text/plain", [("Location", "/room/office?next=/")])
            return self.send(200, {"t": "screen", "x": "Vitals", "c": [{"t": "card", "x": "Overview", "c": [
                {"t": "kv", "x": "Cpu", "r": "12%"}, {"t": "kv", "x": "Uptime", "r": "3h 12m"}]}]})
        if u.path == "/portal":  # the Portal page; its web mode asks for a window (the app's hook)
            if not WEB["armed"]:
                WEB["armed"] = True
                WEB["pending"] = {"url": os.environ.get("HOM3_WEB_START", "https://site.test/"),
                                  "downloads": os.environ.get("HOM3_WEB_DOWNLOADS", ""), "token": "portal-1"}
            return self.send(200, {"t": "screen", "x": "Portal", "c": [{"t": "text", "x": "Portal: web mode"}]})
        if u.path == "/ui/web":
            node = {"t": "web"}
            if WEB["pending"]:
                node["open"], WEB["pending"] = WEB["pending"], None
            elif WEB["close"]:
                node["close"], WEB["close"] = WEB["close"], None
            return self.send(200, {"t": "screen", "x": "Web", "c": [node]})
        if u.path == "/mock/web":
            return self.send(200, {"closed": WEB["closed"]})
        if u.path == "/mock/web-close":
            WEB["close"] = (parse_qs(u.query).get("token") or [""])[0]
            return self.send(200, {"ok": True})
        if u.path == "/ui/pages":
            return self.send(200, {"t": "screen", "x": "All pages", "c": [{"t": "list", "c": [
                {"t": "item", "x": "Home", "sub": "/", "go": "/"}, {"t": "item", "x": "Settings", "sub": "/settings", "go": "/settings"}]}]})
        if u.path in ("/", "/settings", "/html"):
            if not self.unlocked():
                return self.send(303, b"", "text/plain", [("Location", "/room/office?next=" + u.path)])
            if not view or u.path == "/html":
                return self.send(200, b"<html>web page</html>", "text/html")
            return self.send(200, FIX("dashboard.json") if u.path == "/" else FIX("widgets.json"))
        return self.send(404, {"detail": "not found"})

    def do_POST(self):
        u = urlsplit(self.path)
        n = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(n) or b""
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        if u.path == "/tasks/new":  # HTMX hx-post: the new item comes back as a partial
            form = dict(parse_qsl(raw.decode("utf-8", "replace"), keep_blank_values=True))
            return self.send(200, {"t": "screen", "x": "new", "partial": True, "c": [{"t": "text", "x": form.get("title", "?")}]})
        if u.path in ("/api/upload", "/api/library/ingest"):  # multipart, as a browser sends it
            ct = self.headers.get("Content-Type", "")
            m = re.search(r"boundary=(\S+)", ct)
            if not ct.startswith("multipart/form-data") or not m:
                return self.send(400, {"detail": "not multipart"})
            parts = raw.split(b"--" + m.group(1).encode())
            names = []
            for p in parts:
                fm = re.search(rb'name="([^"]+)"; filename="([^"]+)"', p)
                if fm:
                    data = p.split(b"\r\n\r\n", 1)[1][:-2] if b"\r\n\r\n" in p else b""
                    names.append("%s %s (%d bytes)" % (fm.group(1).decode(), fm.group(2).decode(), len(data)))
            if u.path == "/api/library/ingest":
                return self.send(200, {"ok": True, "files": names})
            return self.send(303, b"", "text/plain", [("Location", "/ingest?got=" + quote(", ".join(names)))])
        if u.path == "/api/room/vault/unlock":  # the room door's own handler, JSON
            ok = self.headers.get("Content-Type", "").startswith("application/json") and body == {"pin": "4321"}
            return self.send(200 if ok else 401, {"ok": True} if ok else {"detail": "wrong room PIN"})
        if u.path == "/api/setup/license":  # what the page's onchange handler would post
            ok = self.headers.get("Content-Type", "").startswith("application/json") and body == {"accepted": True}
            return self.send(200 if ok else 422, {"ok": True} if ok else {"detail": "expected {accepted: true}, got " + repr(body)})
        if u.path == "/api/setup/pin":  # what setPin() would post, then its window.location.href = '/'
            ok = self.headers.get("Content-Type", "").startswith("application/json") and body == {"pin": "1234", "repeat": "1234"}
            if ok:
                SESSIONS.add("setup-done")
            return self.send(200 if ok else 422, {"ok": True} if ok else {"detail": "expected the two PINs, got " + repr(body)})
        if u.path == "/settings/appearance":  # the page form, posted the way a browser would
            if not self.unlocked():
                return self.send(401, {"detail": "locked"})
            form = dict(parse_qsl(raw.decode("utf-8", "replace"), keep_blank_values=True))
            want = form.get("csrf") == "tok123" and form.get("theme") == "nautical" and form.get("lock") == "300" \
                and form.get("airgap") == "on" and "pin" in form
            if not self.headers.get("Content-Type", "").startswith("application/x-www-form-urlencoded") or not want:
                return self.send(422, {"detail": "form not as the browser sends it: " + repr(sorted(form))})
            SAVED["callsign"] = form.get("callsign", "")
            return self.send(303, b"", "text/plain", [("Location", "/account?saved=1")])
        if u.path == "/api/vault/seal":  # an HTMX post: fixed values, plain answer
            if not self.unlocked() or raw != b"now=true":
                return self.send(422, {"detail": "unexpected body " + raw.decode("utf-8", "replace")})
            return self.send(200, b"<div>sealed</div>", "text/html")
        if u.path == "/api/room/garage/unlock":
            ok = self.headers.get("Content-Type", "").startswith("application/x-www-form-urlencoded") and raw == b"pin=1234"
            if ok:
                s = secrets.token_hex(16)
                SESSIONS.add(s)
                return self.send(200, {"ok": True}, headers=[("Set-Cookie", "hom3_garage=%s; HttpOnly; Path=/" % s)])
            return self.send(401, {"detail": "wrong PIN (form)"})
        if u.path == "/api/room/office/unlock":
            if body.get("pin") == PIN:
                s = secrets.token_hex(16)
                SESSIONS.add(s)
                return self.send(200, {"ok": True}, headers=[("Set-Cookie", "hom3_office=%s; HttpOnly; Path=/; SameSite=Strict" % s)])
            return self.send(401, {"detail": "wrong PIN"})
        if u.path == "/ui/web":
            tok = ((body.get("data") or {}) if isinstance(body, dict) else {}).get("closed")
            if tok:
                WEB["closed"].append(tok)
            return self.send(200, {"t": "screen", "x": "Web", "c": [{"t": "web"}]})
        if u.path == "/ui/demo":
            if not self.unlocked():
                return self.send(403, {"detail": "locked"})
            f = body.get("fields", {})
            kids = [{"t": "kv", "x": k, "r": json.dumps(v)} for k, v in sorted(f.items())]
            return self.send(200, {"t": "screen", "x": "Saved", "c": [{"t": "card", "x": "Received", "c": kids}]})
        return self.send(404, {"detail": "not found"})


def check(port):
    """Every route tools/flow.txt relies on, with the marker the script expects. PASS or the first miss."""
    import http.client
    import threading
    srv = ThreadingHTTPServer(("127.0.0.1", port), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    ck = {}

    def req(m, p, body=None, ctype=None, view=True):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        h = {"X-HOM3-View": "1"} if view else {}
        if ck:
            h["Cookie"] = "; ".join("%s=%s" % kv for kv in ck.items())
        if ctype:
            h["Content-Type"] = ctype
        c.request(m, p, body=body, headers=h)
        r = c.getresponse()
        sc = r.getheader("Set-Cookie")
        if sc:
            k, v = sc.split(";")[0].split("=", 1)
            ck[k] = v
        return r.status, r.getheader("Location") or "", r.read().decode("utf-8", "replace")

    steps = [
        ("GET", "/", None, None, 303, "/room/office"),
        ("GET", "/room/office?next=/", None, None, 200, '"door"'),
        ("POST", "/api/room/office/unlock", '{"pin": "999"}', "application/json", 401, "wrong PIN"),
        ("POST", "/api/room/office/unlock", '{"pin": "1234"}', "application/json", 200, ""),
        ("GET", "/", None, None, 200, "Dashboard"),
        ("GET", "/partials/vitals", None, None, 200, "Cpu"),
        ("GET", "/ui/pages", None, None, 200, "All pages"),
        ("GET", "/settings", None, None, 200, "Settings demo"),
        ("POST", "/ui/demo", '{"fields": {"callsign": "HOMX"}, "toggles": {"airgap": false}, "selects": {"theme": "cyber"}}',
         "application/json", 200, "Saved"),
        ("GET", "/off", None, None, 302, "evil.example"),
        ("GET", "/html", None, None, 200, "<html"),
        ("GET", "/room/garage", None, None, 200, '"form"'),
        ("POST", "/api/room/garage/unlock", "pin=1234", "application/x-www-form-urlencoded", 200, ""),
        ("GET", "/account", None, None, 200, "Callsign"),
        ("POST", "/settings/appearance", "csrf=tok123&callsign=HOM3X&theme=nautical&airgap=on&lock=300&pin=",
         "application/x-www-form-urlencoded", 303, "/account?saved=1"),
        ("GET", "/account?saved=1", None, None, 200, "Saved: HOM3X"),
        ("POST", "/api/vault/seal", "now=true", "application/x-www-form-urlencoded", 200, "sealed"),
        ("GET", "/setup", None, None, 200, "set PIN"),
        ("GET", "/pipeline", None, None, 200, "Pipeline at a glance"),
        ("GET", "/tabs", None, None, 200, "Pick a tab"),
        ("GET", "/tasks", None, None, 200, "task one"),
        ("GET", "/tasks/search?q=ab", None, None, 200, "found: ab"),
        ("GET", "/partials/tab/overview", None, None, 200, "Overview content"),
        ("GET", "/runs", None, None, 200, "print it"),
        ("GET", "/ingest", None, None, 200, "Ingest from USB"),
        ("GET", "/room/vault/unlock?next=%2F", None, None, 200, "unlock"),
        ("POST", "/api/room/vault/unlock", '{"pin": "4321"}', "application/json", 200, "ok"),
        ("POST", "/api/setup/license", '{"accepted": true}', "application/json", 200, "ok"),
        ("POST", "/api/setup/pin", '{"pin": "1234", "repeat": "1234"}', "application/json", 200, "ok"),
        ("POST", "/api/setup/pin", '{"pin": "1234", "repeat": "9999"}', "application/json", 422, "expected"),
    ]
    for m, p, body, ctype, want_status, marker in steps:
        st, loc, text = req(m, p, body.encode() if body else None, ctype)
        hay = text + " " + loc
        if st != want_status or marker not in hay:
            print("MOCK CHECK FAIL: %s %s -> %d (wanted %d), marker %r missing; got: %s" % (m, p, st, want_status, marker, hay[:160]))
            return 1
    print("MOCK CHECK PASS (%d routes)" % len(steps))
    return 0


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--check":
        sys.exit(check(int(sys.argv[2]) if len(sys.argv) > 2 else 8129))
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8123
    srv = ThreadingHTTPServer(("127.0.0.1", port), H)
    print("mockapp on 127.0.0.1:%d (PIN %s)" % (port, PIN), flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
