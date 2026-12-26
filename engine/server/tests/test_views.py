#!/usr/bin/env python3
"""Native views self-test. Standard library only; uses jinja2 too when it is installed.

Runs twice: once with jinja2 (if present), once with jinja2 blocked (the regex
fallback). A fake Starlette stands in for the app's server: the test needs no
app, no network and no data.
    python3 tests/test_views.py
"""
import datetime
import importlib
import json
import re
import os
import shutil
import sys
import tempfile
import types

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)

TEMPLATES = {
    "_base.html": '<html><body data-theme="{{ theme }}">{% block content %}{% endblock %}'
                  '<div id="vitals" hx-get="/partials/vitals" hx-trigger="every 5s"></div></body></html>',
    "dashboard.html": '{% extends "_base.html" %}{% block content %}<h1>{{ page_title }}</h1>'
                      '{% for t in tiles %}<div>{{ t.name }} {{ t.value }}</div>{% endfor %}'
                      '<span>{{ key_provisioned }}</span><span>{{ tokens_used }}</span><p>{{ api_token }}</p>'
                      '<i>{{ when }}</i><b>{{ blob }}</b><u>{{ owner }}</u><s>{{ note }}</s><em>{{ pin }}</em>'
                      '<div hx-get="/partials/headline" hx-trigger="load, every 10s" id="headline"></div>'
                      '<div hx-get="/partials/{{ x }}" hx-trigger="every 5s"></div>{% endblock %}',
    "room_unlock.html": '{% extends "_base.html" %}{% block content %}<form>{{ room }}</form>{% endblock %}',
    "custom.html": "<p>{{ a }}</p>",
}


class Owner(object):
    def __init__(self):
        self.name = "HOM3"
        self.role = "captain"
        self._internal = "nope"


def context(req):
    return {
        "request": req, "page_title": "Dashboard", "theme": "nautical",
        "tiles": [{"name": "CPU", "value": 12.5, "secret": "zzz-tile-secret"}, {"name": "Mem", "value": 40}],
        "key_provisioned": False, "tokens_used": 1234, "api_token": "tok-abc-SECRET",
        "vault_key": "VK-123-SECRET", "pin": 4242, "when": datetime.datetime(2026, 10, 5, 21, 45, 0),
        "blob": b"\x00\x01\x02", "owner": Owner(), "note": "n" * 900,
        "debug_dump": "UNUSED-BY-TEMPLATE",  # in the context, never on the page
    }


def write_fake_starlette(base, use_jinja):
    pkg = os.path.join(base, "starlette")
    os.makedirs(pkg)
    open(os.path.join(pkg, "__init__.py"), "w").write('__version__ = "0.0-fake"\n')
    open(os.path.join(pkg, "responses.py"), "w").write(
        "class Response(object):\n"
        "    def __init__(self, content=b'', status_code=200, media_type=None, headers=None):\n"
        "        self.body = content if isinstance(content, bytes) else str(content).encode()\n"
        "        self.status_code = status_code\n"
        "        self.media_type = media_type\n"
        "        self.headers = dict(headers or {})\n")
    open(os.path.join(pkg, "templating.py"), "w").write(
        "from starlette.responses import Response\n"
        "class _Loader(object):\n"
        "    def __init__(self, d): self.d = d\n"
        "    def get_source(self, env, name):\n"
        "        if name not in self.d: raise KeyError(name)\n"
        "        return self.d[name], name, lambda: True\n"
        "class _Env(object):\n"
        "    def __init__(self, d): self.loader = _Loader(d)\n"
        "    def parse(self, src): raise RuntimeError('no jinja2 here')\n"
        "class Jinja2Templates(object):\n"
        "    def __init__(self, templates, use_jinja):\n"
        "        if use_jinja:\n"
        "            import jinja2\n"
        "            self.env = jinja2.Environment(loader=jinja2.DictLoader(templates))\n"
        "        else:\n"
        "            self.env = _Env(templates)\n"
        "    def TemplateResponse(self, *args, **kwargs):\n"
        "        if args and isinstance(args[0], str):\n"
        "            name = args[0]\n"
        "        elif args:\n"
        "            name = args[1] if len(args) > 1 else kwargs['name']\n"
        "        else:\n"
        "            name = kwargs['name']\n"
        "        r = Response(('<html>' + name + '</html>').encode(), 200, 'text/html')\n"
        "        r.html = True\n"
        "        return r\n")


class Headers(dict):
    def get(self, k, default=None):
        return dict.get(self, k.lower(), default)


class Req(object):
    def __init__(self, path="/dashboard", query="", host="127.0.0.1", view=True):
        self.headers = Headers({"x-hom3-view": "1"} if view else {})
        self.client = types.SimpleNamespace(host=host)
        self.url = types.SimpleNamespace(path=path, query=query)


CHECKS = []


def ok(cond, label):
    CHECKS.append((bool(cond), label))
    print(("ok   " if cond else "FAIL ") + label)


def run(use_jinja):
    mode = "jinja2" if use_jinja else "no-jinja2"
    tmp = tempfile.mkdtemp(prefix="nfe1_")
    try:
        write_fake_starlette(tmp, use_jinja)
        sys.path[:0] = [tmp, ROOT]
        for m in [k for k in list(sys.modules) if k == "hom3os_screens" or k.startswith("starlette")]:
            del sys.modules[m]
        if not use_jinja:
            sys.modules["jinja2"] = None  # import jinja2 raises ImportError
        v = importlib.import_module("hom3os_screens")
        from starlette.templating import Jinja2Templates
        ok(v.STATE["installed"], mode + ": hook installed")
        first = Jinja2Templates.TemplateResponse
        v.install()
        ok(Jinja2Templates.TemplateResponse is first, mode + ": install is idempotent")
        t = Jinja2Templates(TEMPLATES, use_jinja)

        r = t.TemplateResponse(Req(view=False), "dashboard.html", context(Req(view=False)))
        ok(getattr(r, "html", False), mode + ": browser request still gets HTML")
        r = t.TemplateResponse(Req(host="10.0.0.5"), "dashboard.html", context(Req(host="10.0.0.5")))
        ok(getattr(r, "html", False), mode + ": non-loopback client gets HTML, never a view")

        req = Req()
        r = t.TemplateResponse(req, "dashboard.html", context(req))
        ok(r.media_type == "application/json" and r.status_code == 200, mode + ": loopback + header gets a JSON view")
        ok(r.headers.get("X-HOM3-View-Template") == "dashboard.html", mode + ": view names its template")
        body = r.body.decode()
        tree = json.loads(body)
        ok(tree.get("t") == "screen" and tree.get("x") == "Dashboard" and tree.get("auto"), mode + ": auto view titled from page_title")
        for leak in ("tok-abc-SECRET", "VK-123-SECRET", "zzz-tile-secret", "4242", "nope", "UNUSED-BY-TEMPLATE"):
            ok(leak not in body, mode + ": hidden value absent: " + leak)
        ok('"Tokens used"' in body and "1,234" in body, mode + ": a count about a secret still shows (tokens_used)")
        ok('"Key provisioned"' in body and '"no"' in body, mode + ": key_provisioned flag shows")
        ok('"Theme"' in body, mode + ": variables from the parent template count (theme via extends)")
        ok("2026-10-05T21:45:00" in body, mode + ": datetime as ISO text")
        ok("(binary, 3 bytes)" in body, mode + ": bytes never sent raw")
        ok('"HOM3"' in body and "captain" in body, mode + ": objects become their public fields")
        ok("\u2026" in body or "\\u2026" in body, mode + ": long text is cut")
        tables = [c for c in tree["c"] if c.get("x") == "Tiles"]
        ok(tables and tables[0]["c"][0]["t"] == "table", mode + ": list of records becomes a table")
        regs = sorted((x["go"], x["every"]) for x in tree.get("regions", []))
        ok(regs == [("/partials/headline", 10.0), ("/partials/vitals", 5.0)], mode + ": polled regions found, dynamic path skipped")

        req = Req(path="/room/office", query="next=/dashboard")
        r = t.TemplateResponse(req, "room_unlock.html", {"request": req, "room": "office", "theme": "cyber"})
        d = json.loads(r.body.decode())
        fld = d["c"][0]["c"][1]
        ok(d.get("door") == "office" and fld.get("s") == "secret", mode + ": door template becomes the native PIN screen")
        ok(fld.get("api") == "/api/room/office/unlock" and fld.get("json") == {"pin": "$pin"}, mode + ": PIN posts to the app's own unlock")
        ok(fld.get("next") == "/dashboard", mode + ": door returns to the page that sent you")
        req = Req(path="/room/office", query="next=//evil.example")
        d = json.loads(t.TemplateResponse(req, "room_unlock.html", {"request": req}).body.decode())
        ok(d["c"][0]["c"][1].get("next") == "/", mode + ": door never sends you off the app")

        req = Req()
        r = t.TemplateResponse("dashboard.html", context(req))
        ok(r.media_type == "application/json", mode + ": old call form (name, context) works")
        r = t.TemplateResponse(request=req, name="dashboard.html", context=context(req))
        ok(r.media_type == "application/json", mode + ": keyword call form works")
        r = t.TemplateResponse(req, "dashboard.html", context(req), 404)
        ok(r.status_code == 404, mode + ": the route's status code is kept")

        @v.view("custom.html")
        def _custom(ctx, rq):
            return {"t": "screen", "x": "Custom " + str(ctx.get("a")), "c": []}
        r = t.TemplateResponse(req, "custom.html", {"request": req, "a": 7})
        ok(json.loads(r.body.decode()).get("x") == "Custom 7", mode + ": a registered builder wins over the auto view")

        @v.view("custom.html")
        def _broken(ctx, rq):
            raise ValueError("boom")
        r = t.TemplateResponse(req, "custom.html", {"request": req, "a": 7})
        ok(r.status_code == 500 and r.media_type == "application/json" and b"boom" in r.body,
           mode + ": a failing builder answers with an error view, never HTML")
        ok(v.STATE["views"] >= 6 and v.STATE["errors"] >= 1, mode + ": counters move")
    finally:
        sys.path[:] = [p for p in sys.path if p not in (tmp, ROOT)]
        if not use_jinja:
            del sys.modules["jinja2"]
        shutil.rmtree(tmp, ignore_errors=True)


def import_safety():
    for m in [k for k in list(sys.modules) if k == "hom3os_screens" or k.startswith("starlette")]:
        del sys.modules[m]
    sys.modules["starlette"] = None  # no Starlette at all
    sys.path.insert(0, ROOT)
    try:
        v = importlib.import_module("hom3os_screens")
        ok(not v.STATE["installed"] and v.STATE["error"], "import without Starlette: hook off, reason kept, no exception")
    finally:
        del sys.modules["starlette"]
        sys.path.remove(ROOT)


# ------------------------------------------------------------------ pages and the client start
def v2_checks():
    import types as _t
    sys.path.insert(0, ROOT)
    for m in [k for k in list(sys.modules) if k == "hom3os_screens"]:
        del sys.modules[m]
    v = importlib.import_module("hom3os_screens")
    R = lambda path, methods=("GET",): _t.SimpleNamespace(path=path, methods=set(methods))
    app = _t.SimpleNamespace(router=_t.SimpleNamespace(routes=[
        R("/settings"), R("/"), R("/api/runs"), R("/static/app.js"), R("/ui/{name}"), R("/ui"), R("/logbook"),
        R("/room/{room}"), R("/partials/vitals"), R("/comms"), R("/save", ("POST",)), R("/nav.json"), R("/logbook")]))
    ok(v.app_pages(app) == ["/", "/comms", "/logbook", "/settings"], "v2: page list = plain GET pages, Home first, no API/static/partials/params")
    ok(v.page_label("/") == "Dashboard (home)" and v.page_label("/room/office") == "Room office", "v2: page labels")
    v.STATE.pop("client", None)
    st = v.start_client()
    ok(st.startswith("off: not on a HOM3OS device"), "v2: the client never starts off the device (" + st + ")")
    ok(v.start_client() == st, "v2: start is attempted once")
    sys.path.remove(ROOT)


def v2b_checks():
    sys.path.insert(0, ROOT)
    for m in [k for k in list(sys.modules) if k == "hom3os_screens"]:
        del sys.modules[m]
    v = importlib.import_module("hom3os_screens")
    ok(v.theme_name({"ui_theme": "nautical"}) == "nautical", "v2b: ui_theme is the app's theme key")
    ok(v.theme_name({"current_theme": "theme-gamer"}) == "gamer" and v.theme_name({"ui_theme": "X"}) is None,
       "v2b: theme names normalised, unknown ones ignored")
    js = """<form onsubmit="go(event)"><input id=pin type=password></form><script>
      async function go(e){ e.preventDefault(); const r = await fetch('/api/room/office/status');
        const u = await fetch('/api/room/office/unlock', {method:'POST', headers:{'Content-Type':'application/json'},
          body: JSON.stringify({pin: document.getElementById('pin').value})}); }</script>"""
    ok(v.door_endpoint(js) == ("/api/room/office/unlock", "pin", "json"), "v2b: door endpoint and field read from the door's own script")
    form = """<script>const fd = new FormData(); fd.append('passcode', p); fetch('/login', {method:'POST', body: fd});</script>"""
    ok(v.door_endpoint(form) == ("/login", "passcode", "form"), "v2b: a form-encoded door is detected")
    ok(v.door_endpoint("<p>no script</p>") is None, "v2b: no script, no guess")
    d = v.door_view("login.html", {}, "/login?next=/sales", ("/login", "passcode", "form"))
    f = d["c"][0]["c"][1]
    ok(f["api"] == "/login" and f["json"] == {"passcode": "$pin"} and f.get("enc") == "form" and f["next"] == "/sales",
       "v2b: the native door posts where the app's door posts")
    sys.path.remove(ROOT)


def page_checks():
    """The page itself, natively: the route's rendered HTML as native controls."""
    sys.path.insert(0, ROOT)
    for m in [k for k in list(sys.modules) if k == "hom3os_screens"]:
        del sys.modules[m]
    v = importlib.import_module("hom3os_screens")
    html = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "sample_settings.html")).read()
    t = v.html_view(html)
    flat = []

    def walk(n):
        flat.append(n)
        for c in n.get("c", []):
            walk(c)
    walk(t)
    by = lambda typ: [n for n in flat if n.get("t") == typ]
    s = json.dumps(t)
    ok(t["x"] == "Settings" and t.get("page") is True, "page: title from the page's h1")
    ok(all(x not in s for x in ("BTC 67,000", "Hidden secret", "openModal", "runModal", "v0x", "var a")),
       "page: nav, header, footer, modals, hidden elements and scripts are left out")
    forms = [n for n in flat if isinstance(n.get("form"), dict)]
    ok(len(forms) == 1 and forms[0]["form"] == {"id": "f1", "action": "/settings/appearance", "method": "post", "enc": "form"},
       "page: the form keeps its action and method")
    ok([n["n"] for n in by("hidden")] == ["csrf"] and by("hidden")[0]["v"] == "tok123", "page: hidden values carried, not shown")
    f = dict((n["n"], n) for n in by("field"))
    ok(f["callsign"]["x"] == "Callsign" and f["callsign"]["v"] == "HOM3" and f["pin"].get("s") == "secret",
       "page: fields take their <label for> text; passwords are secret")
    sel = dict((n["n"], n) for n in by("select"))
    ok(sel["theme"]["x"] == "Theme" and sel["theme"]["v"] == "nautical" and len(sel["theme"]["o"]) == 3,
       "page: a select keeps its options and choice; its label is the label's own words")
    ok(sel["lock"]["x"] == "Lock after" and sel["lock"]["v"] == "300" and [o["x"] for o in sel["lock"]["o"]] == ["1 min", "5 min"],
       "page: a radio group becomes one select titled by its legend")
    ok(by("toggle")[0]["n"] == "airgap" and by("toggle")[0]["on"] is True and by("toggle")[0]["x"] == "Airgap",
       "page: checkboxes become toggles")
    btn = dict((n["x"], n) for n in by("button"))
    ok(btn["Save"].get("submit") == "f1", "page: the submit button submits its form")
    ok(btn["Seal vault"]["send"] == {"action": "/api/vault/seal", "method": "post", "enc": "form", "vals": {"now": True}}
       and btn["Seal vault"]["confirm"] == "Seal the vault?", "page: HTMX posts keep their values and confirmation")
    ok(btn["Run agent"].get("s") == "dim" and not any(k in btn["Run agent"] for k in ("go", "send", "submit")),
       "page: a JavaScript-only button is shown dimmed and does nothing")
    rows = by("tr")
    ok([c["x"] for c in rows[1]["c"]] == ["Deck", "active"] and rows[1]["go"] == "/projects/7",
       "page: table cells stay separate; a row with a link opens it")
    ok(any(n.get("t") == "text" and n.get("x") == "External site" and n.get("s") == "muted" for n in flat),
       "page: links that leave the device are shown as text, not followed")
    ok(v.html_view("<html><body><script>x()</script></body></html>") is None, "page: too little content falls back")
    big = "<main>" + "".join("<p>line %d</p>" % i for i in range(5000)) + "</main>"
    ok(len(json.dumps(v.html_view(big))) < 400 * 200, "page: output is bounded")
    ok(v.html_view("<p><b>unclosed <i>tags <table><tr><td>a<td>b</table>") is not None, "page: broken HTML still converts")
    sales = """<main><h1>Sales</h1><section class="card"><h2>Pipeline</h2>
      <div class="stats"><div class="stat"><span>0</span><span>open deals</span></div><div class="stat"><span>$0</span><span>in pipe</span></div>
      <div class="stat"><span>--</span><span>win rate</span></div></div>
      <p>Asked at <strong>every</strong> launch. One PIN, <em>two</em> locks.</p><div>Plain block</div><div>Another block</div>
      <img src="/static/logo.png" alt="HOM3 logo" width="64" height="64"> <img src="/static/photo.jpg" alt="A photo">
      <img src="/static/anim.gif" alt="An animation">
      <form method="post" action="/sales/new"><input name="name" placeholder="Deal name *"><button>add</button></form></section></main>"""
    t2 = v.html_view(sales)
    flat2 = []

    def walk2(n):
        flat2.append(n)
        for c in n.get("c", []):
            walk2(c)
    walk2(t2)
    texts = [n["x"] for n in flat2 if n.get("t") == "text"]
    ok("Asked at every launch. One PIN, two locks." in texts and "Plain block" in texts and "Another block" in texts,
       "page: inline markup folds into one paragraph; separate blocks stay separate")
    rows = [n for n in flat2 if n.get("t") == "row"]
    ok(len(rows) == 1 and len(rows[0]["c"]) == 3 and rows[0]["c"][0]["c"][0]["x"] == "0" and rows[0]["c"][0]["c"][1]["x"] == "open deals",
       "page: a stats grid becomes a row of tiles (value over label)")
    imgs = [n for n in flat2 if n.get("t") == "img"]
    ok(len(imgs) == 2 and imgs[0]["src"] == "/static/logo.png" and imgs[0]["w"] == 64 and imgs[1]["src"] == "/static/photo.jpg"
       and "An animation" in texts and "A photo" not in texts,
       "page: the app's PNG and JPEG images become images; other formats show their alt text")
    fld = [n for n in flat2 if n.get("t") == "field"][0]
    ok(fld["x"] == "" and fld["ph"] == "Deal name *", "page: a label that repeats the placeholder is dropped")
    setup = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "sample_setup.html")).read()
    t3 = v.html_view(setup)
    flat3 = []

    def walk3(n):
        flat3.append(n)
        for c in n.get("c", []):
            walk3(c)
    walk3(t3)
    btn3 = dict((n["x"], n) for n in flat3 if n.get("t") == "button")
    ok(btn3["set PIN"]["send"] == [{"action": "/api/setup/pin", "method": "post", "enc": "json", "vals": {"pin": "$pin", "repeat": "$pin2"}, "after": "/"}],
       "handlers: a button's onclick function is read for its fetch(): URL, JSON body of field values, where it goes after")
    tog3 = [n for n in flat3 if n.get("t") == "toggle"][0]
    ok(tog3["n"] == "lic" and tog3["send"] == [{"action": "/api/setup/license", "method": "post", "enc": "json", "vals": {"accepted": "$lic"}}],
       "handlers: a checkbox's onchange fetch() sends its own state")
    ok(btn3["save keys"]["confirm"] == "Save keys to this machine?" and btn3["save keys"]["send"][0]["vals"] == {"modelkey": "$modelkey"},
       "handlers: confirm() becomes the second-tap confirmation; arrow functions are read too")
    f3 = dict((n["n"], n) for n in flat3 if n.get("t") == "field")
    ok(f3["pin"].get("km") == "num" and f3["pin"].get("s") == "secret" and f3["modelkey"].get("km") is None,
       "handlers: nameless inputs are reached by id; inputmode numeric asks for the number pad")
    ok(v.read_sends("fetch('https://x.example/api')") is None and v.read_sends("fetch(url)") is None
       and v.read_sends("fetch('/a', {method: 'POST', body: JSON.stringify({x: compute()})})") is None,
       "handlers: anything the reader cannot follow is refused (off-device, dynamic URL, computed value)")
    # HTML answers that bypass templates (room doors, HTMLResponse routes) convert on the way out
    room = b"""<html><body data-theme="gamer"><main><h1>Office</h1><p>Enter the room PIN.</p>
      <input type="password" id="rpin" inputmode="numeric" placeholder="room PIN">
      <button onclick="fetch('/api/room/office/unlock',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({pin:document.getElementById('rpin').value})}).then(r=>{if(r.ok){location.href='/'}})">unlock</button>
      </main></body></html>"""
    scope_ok = {"type": "http", "path": "/room/office/unlock", "query_string": b"next=%2F", "client": ("127.0.0.1", 40011),
                "headers": [(b"x-hom3-view", b"1"), (b"host", b"127.0.0.1:8000")]}
    scope_browser = dict(scope_ok, headers=[(b"host", b"127.0.0.1:8000")])
    scope_remote = dict(scope_ok, client=("10.0.0.9", 5))
    ok(v.scope_wants_view(scope_ok) and not v.scope_wants_view(scope_browser) and not v.scope_wants_view(scope_remote),
       "html answers: only loopback requests that ask for a view are converted")
    data = v.html_response_view(scope_ok, room)
    tree = json.loads(data)
    flat4 = []

    def walk4(n):
        flat4.append(n)
        for c in n.get("c", []):
            walk4(c)
    walk4(tree)
    btn4 = [n for n in flat4 if n.get("t") == "button"][0]
    ok(tree["t"] == "screen" and tree["x"] == "Office" and tree["at"] == "/room/office/unlock?next=%2F" and tree["theme"] == "gamer",
       "html answers: a room door page becomes a screen with its path and the page's theme")
    ok(btn4["send"] == [{"action": "/api/room/office/unlock", "method": "post", "enc": "json", "vals": {"pin": "$rpin"}, "after": "/"}],
       "html answers: the room door's own unlock handler is read (fetch, JSON pin, then home)")
    ok(v.html_response_view(scope_browser, room) is None and v.html_response_view(scope_ok, b"<html>" + b"x" * (3 * 1024 * 1024)) is None,
       "html answers: a browser's request, or an oversized page, is left alone")
    import asyncio

    class FakeResp(object):
        def __init__(self, body, ctype):
            self.body, self.status_code = body, 200
            self.headers = {"content-type": ctype}
            self.raw_headers = [(b"content-type", ctype.encode()), (b"content-length", str(len(body)).encode()), (b"set-cookie", b"a=b")]

    async def orig_call(self, scope, receive, send):
        await send({"type": "http.response.body", "body": self.body})

    sent = []

    async def send(m):
        sent.append(m)
    call = v.make_response_wrapper(orig_call)
    r1 = FakeResp(room, "text/html; charset=utf-8")
    asyncio.run(call(r1, scope_ok, None, send))
    r2 = FakeResp(b'{"ok": true}', "application/json")
    asyncio.run(call(r2, scope_ok, None, send))
    r3 = FakeResp(room, "text/html")
    asyncio.run(call(r3, scope_browser, None, send))
    # ---- the app's own CSS
    here = os.path.dirname(os.path.abspath(__file__))
    dirs = [("/static", os.path.join(here, "static"))]
    t5 = v.html_view(open(os.path.join(here, "sample_styled.html")).read(), "X", dirs)
    flat5 = []

    def walk5(n):
        flat5.append(n)
        for c in n.get("c", []):
            walk5(c)
    walk5(t5)
    ok(t5.get("st") == {"bg": "#06141f", "fg": "#dff4ff"},
       "css: the page background and text colour come from the stylesheet, with the theme's custom properties ([data-theme])")
    card5 = [n for n in flat5 if n.get("t") == "card" and n.get("x") == "PIPELINE"][0]
    ok(card5.get("st") == {"bg": "#0d2433", "bd": "#203643", "r": 13},
       "css: a card's background, border (rgba blended over its background) and radius (scaled to the panel)")
    b5 = dict((n["x"], n) for n in flat5 if n.get("t") == "button")
    ok(b5["Add deal"]["st"] == {"fg": "#000000", "bg": "#ffb547", "r": 8, "fs": 17, "fw": 700}
       and b5["Export"]["st"] == {"fg": "#ffb547", "bd": "#ffb547", "r": 8, "fs": 17, "fw": 700},
       "css: buttons take their classes' colours, border, radius and weight, and the browser's own control size (13.33 px, not the page's); :hover is not applied")
    texts5 = dict((n.get("x"), n) for n in flat5 if n.get("t") == "text")
    ok("Only for JavaScript." not in texts5 and texts5["Wide screens."]["st"]["fg"] == "#123456"
       and texts5["Pipeline at a glance."]["st"] == {"fs": 20, "ta": "center"},
       "css: display:none hides, media queries are evaluated for the panel, <style> blocks apply (text-align)")
    ok(texts5["0"]["st"] == {"fs": 29, "fw": 700} and texts5["open deals"]["st"] == {"fg": "#8a94b8", "fs": 17},
       "css: tile values and labels keep their own size, weight and colour (em sizes resolved)")
    lay5 = [n for n in t5["c"] if n.get("t") == "card" and n.get("x") == "LAYOUT"][0]
    grid5, tool5, auto5 = lay5["c"][0], lay5["c"][1], lay5["c"][2]
    ok(lay5["st"].get("pd") == 26 and grid5["t"] == "column" and [len(r["c"]) for r in grid5["c"]] == [3, 3]
       and grid5["c"][1]["c"][1] == {"t": "column", "w": 1} and grid5["c"][0]["st"] == {"gap": 13},
       "layout: a 3-column grid becomes rows of three (the last row padded to keep column widths), with its gap and the card's padding")
    ok(tool5["t"] == "row" and [c["t"] for c in tool5["c"]] == ["button", "field"] and tool5["c"][1].get("w") == 2,
       "layout: a flex toolbar becomes one row; flex: 2 becomes a double-width cell")
    ok([len(r["c"]) for r in auto5["c"]] == [2, 2, 2] and [n.get("x") for n in lay5["c"][3:5]] == ["S1", "S2"],
       "layout: auto-fill minmax(200px) fits two columns on the panel; a column flex stays stacked")
    ok(v.grid_columns("1fr 2fr", 16) == (2, [1, 2]) and v.grid_columns("repeat(6, 1fr)", 16) == (4, [1, 1, 1, 1])
       and v.grid_columns("none", 16) == (None, None),
       "layout: fr weights are kept; at most four columns on the panel")
    # ---- other panels (the custom board's included): the client says which, per request
    def layout_at(panel):
        v.set_panel(panel)
        t7 = v.html_view(open(os.path.join(here, "sample_styled.html")).read(), "X", dirs)
        lay7 = [n for n in t7["c"] if n.get("t") == "card" and n.get("x") == "LAYOUT"][0]
        b7 = [n for n in lay7["c"][1]["c"] if n.get("t") == "button"][0]
        return [len(r["c"]) for r in lay7["c"][2]["c"]], b7["st"]["fs"]
    ok(layout_at("1200x1920;189") == ([4, 4], 17) and layout_at("1200x1920;284") == ([2, 2, 2], 26),
       "panels: a wider panel fits more grid columns; a denser one scales CSS px so things keep their physical size")
    v.set_panel("garbage")
    ok(v.PANEL == {"w": 800, "h": 1280, "ppi": 189.0}, "panels: a malformed panel header keeps the defaults (the reference panel)")
    v.set_panel("720x1280;294")
    ok(v._media_ok("(max-width: 750px)") and not v._media_ok("(min-width: 750px)") and v._media_ok("(orientation: portrait)"),
       "panels: media queries follow the reported panel")
    v.set_panel(None)
    # ---- selectors and gradients
    t8 = v.html_view(open(os.path.join(here, "sample_styled.html")).read(), "X", dirs)
    sel8 = [c for c in t8["c"] if c.get("x") == "SELECTORS"][0]
    it8 = dict((i["x"], i.get("st") or {}) for i in sel8["c"][0]["c"])
    ok(it8["First item"] == {"fg": "#33ff66", "fs": 20} and it8["Second item"] == {"fg": "#8a94b8", "fs": 20, "fw": 700}
       and it8["Third skipped"]["fg"] == "#ff4060" and it8["Fourth item"]["fg"] == "#8a94b8",
       "selectors: :first-child, :nth-child(even), adjacent (+) and general (~) siblings, :not()")
    ps = v.parse_selector
    ok(ps(".a:hover") is None and ps("p::selection") is None and ps(".tabs :is(.on, .active)") is not None
       and ps("input:checked + label") is not None and ps(".x:where(.y)")[1] == (0, 1, 0)
       and ps("#a .b:not(.c)")[1] == (1, 2, 0)
       and ps("p::before")[0][-1][0].get("pe") == 1 and ps("p::before")[1] == (0, 0, 2)
       and ps(".tile:after")[0][-1][0].get("pe") == 2 and ps(".x ::after")[0][-1][0].get("pe") == 2,
       "selectors: interaction states and other pseudo-elements never match; ::before and ::after (and :before, :after) "
       "name the box generated there, counted as a type; :is/:where/:not specificity as in CSS")
    hero = [c for c in t8["c"] if c.get("x") == "HERO"][0]
    go8 = [k for k in hero["c"] if k.get("t") == "button"][0]
    ok(hero["st"]["g1"] == "#1b3a5c" and hero["st"]["g2"] == "#06141f" and hero["st"]["gd"] == "v"
       and go8["st"]["gd"] == "h" and go8["st"]["bg"] == "#ff8f42",
       "gradients: linear-gradient backgrounds become two stops and a direction (midpoint kept for legibility)")
    deep = "<html><head><style>.x{color:red} div div{background:#123}</style></head><body><main>" + \
           "<div class=x>" * 3000 + "deep words" + "</div>" * 3000 + "<p>after</p></main></body></html>"
    t9 = v.html_view(deep)
    ok(t9 is not None and [n.get("x") for n in t9["c"]][:2] == ["deep words", "after"],
       "safety: 3,000 nested elements under a stylesheet convert (no recursion: safe under small thread stacks)")
    # ---- rich text: inline styles and links stay inside the paragraph
    t10 = v.html_view(open(os.path.join(here, "sample_runs.html")).read())
    p10 = t10["c"][0]
    r10 = dict((r["x"], r) for r in p10["r"])
    ok(r10["every"].get("st") == {"fw": 700} and r10["print it"].get("go") == "/account"
       and r10["$1,240"]["st"] == {"fg": "#33ff66", "fw": 700} and r10["bigger words"]["st"] == {"fs": 29}
       and p10["x"] == "".join(r["x"] for r in p10["r"]),
       "rich text: bold (the browser's own sheet), a link inside the sentence, coloured and larger spans as runs")
    t11 = v.html_view("<main><h1>T</h1><h2>Section</h2><p>Plain <span>words</span> only.</p><div><a href='/s'>Standalone</a></div></main>")
    ok([n["t"] for n in t11["c"]] == ["text", "text", "item"] and "r" not in t11["c"][1]
       and t11["c"][0].get("st") == {"fw": 700} and t11["c"][1]["x"] == "Plain words only.",
       "rich text: plain paragraphs stay plain, a lone link stays an item, h2 is bold, no sizes the page never set")
    # ---- from the board (Oct 28): chrome pinned to the screen, labels before controls, squeezed rows, bad elements
    h12 = """<html><head><style>.dock{position:fixed;bottom:0} .bar{display:flex;gap:8px}</style></head><body><main>
    <div class="dock"><button onclick="x()">PWR</button><button class="danger">FORCE</button></div>
    <form action="/f"><label>Kind:</label><select name="kind"><option>all</option></select>
    <label>Limit:</label><input name="limit" value="200"><button type="submit">Apply</button></form>
    <div class="bar"><h1>Library</h1><select name="sort"><option>new</option></select><input name="q" placeholder="search"><button hx-post="/i">Ingest</button></div>
    </main></body></html>"""
    t12 = v.html_view(h12, "X")
    words = " ".join(n.get("x") or "" for n in v._walk_nodes(t12))
    ok("PWR" not in words and "FORCE" not in words, "board: position:fixed/sticky overlays are chrome and stay out")
    f12 = [n for n in t12["c"] if n.get("t") == "card" and n.get("form")][0]["c"]
    ok([n["t"] for n in f12] == ["select", "field", "button"] and f12[0]["x"] == "Kind" and f12[1]["x"] == "Limit",
       "board: a label just before a control names it, without a duplicate line")
    ok(not any(n.get("t") == "row" for n in v._walk_nodes(t12)) and any(n.get("t") == "field" and n.get("n") == "q" for n in v._walk_nodes(t12)),
       "board: a flex row that would squeeze fields and buttons stacks them instead")
    v_el = v._Conv.element
    def boom(self, k, out, kids, ki, form_id, form_root):
        if k.tag == "table":
            raise ValueError("a table that breaks the converter")
        return v_el(self, k, out, kids, ki, form_id, form_root)
    v._Conv.element = boom
    import contextlib, io
    try:
        with contextlib.redirect_stderr(io.StringIO()):  # the logged skip is the point, not noise for the build
            t13 = v.html_view("<main><p>Before</p><table><tr><td>x</td></tr></table><p>After</p></main>")
    finally:
        v._Conv.element = v_el
    ok([n.get("x") for n in t13["c"]] == ["Before", "After"], "board: one element that fails is skipped and logged; the page still shows")
    # ---- a huge page can never stall the app: time budget and script caps
    big = "<main>" + "".join("<p>Paragraph %d with some words in it.</p>" % i for i in range(3000)) + "</main>"
    # (by a clock that goes on a millisecond each time it is read, so a busy PC changes nothing)
    class Clock(object):
        now = 0.0

        def time(self):
            self.now += 0.001
            return self.now
    saved, real = v.PAGE_BUDGET_S, v.time
    v.PAGE_BUDGET_S, v.time = 0.2, Clock()
    try:
        t14 = v.html_view(big)
    finally:
        v.PAGE_BUDGET_S, v.time = saved, real
    ok(t14 is not None and len(t14["c"]) < 3000 and t14["c"][-1]["x"].startswith("The rest of this page was left out"),
       "limits: past the page time budget the rest is left out with a note")
    huge_js = "<script>" + "x" * (v.MAX_SCRIPT_BYTES + 1) + "</script>"
    t15 = v.html_view("<html><body><main>" + huge_js + "<p>Text</p><button onclick=\"go()\">Go</button></main></body></html>")
    ok(t15 is not None and [n["t"] for n in t15["c"]] == ["text", "button"] and t15["c"][1].get("s") == "dim",
       "limits: a script larger than a handler could be is not read; the page still shows")
    # ---- from the board (Oct 29): the Sales IndexError, and narrow nested columns (Media)
    g16 = "<html><head><style>.g{display:grid;grid-template-columns:repeat(3,1fr)}</style></head><body><main><div class=g><p>One</p><p>Two</p></div></main></body></html>"
    t16 = v.html_view(g16)
    ok(t16 is not None and t16["c"][0]["t"] == "row" and len(t16["c"][0]["c"]) == 3 and t16["c"][0]["c"][2] == {"t": "column", "w": 1},
       "board: a 3-column grid with two children pads its row (the Sales IndexError)")
    media = """<html><head><style>.cols{display:grid;grid-template-columns:repeat(4,1fr);gap:16px}
    .head{display:flex;gap:8px} .plat{display:grid;grid-template-columns:repeat(3,1fr)}</style></head><body><main><div class="cols">
    <section class="card"><div class="head"><h3>Media</h3><span>agentic content</span></div><p>Workflows.</p></section>
    <section class="card"><div class="head"><h3>Composer</h3><span>draft</span></div><p>Topic.</p></section>
    <section class="card"><div class="head"><h3>Platforms</h3><span>status</span></div><div class="plat"><div>X</div><div>LinkedIn</div><div>Instagram</div></div></section>
    <section class="card"><div class="head"><h3>Automation</h3><span>queue</span></div><p>Draft.</p></section></div></main></body></html>"""
    t17 = v.html_view(media)
    rows17 = [n for n in v._walk_nodes(t17) if n.get("t") == "row"]
    texts17 = [n.get("x") for n in v._walk_nodes(t17) if n.get("t") == "text"]
    cards_in_rows = [c for r in rows17 for c in r.get("c", []) if c.get("t") == "card"]
    ok(not cards_in_rows and [n["t"] for n in t17["c"]] == ["card"] * 4 and "LinkedIn" in texts17,
       "board: whole cards stack on the portrait panel (full width each); rows inside them get the full width")
    # ---- the monitor (HDMI A): the same page laid out wide, whole cards side by side
    v.set_panel("1360x768;189")
    try:
        t18 = v.html_view(media)
    finally:
        v.set_panel(None)
    rows18 = [n for n in v._walk_nodes(t18) if n.get("t") == "row" and any(c.get("t") == "card" for c in n.get("c", []))]
    ok(len(rows18) == 2 and all(len([c for c in r["c"] if c.get("t") == "card"]) == 2 for r in rows18),
       "monitor: on a 1360 x 768 monitor whole cards sit two to a row (the panel stacks them)")
    # ---- from the board (Nov 2): file inputs wired up by the page's scripts
    lib = """<main><h1>Library</h1><input type="file" id="bundle-file" style="display:none"><button id="import-btn">Import bundle</button>
    <input type="file" id="ingest-file" class="hidden"><button id="ingest-btn">+ INGEST</button>
    <script>const bundleInput = document.getElementById('bundle-file'); const ingestInput = document.getElementById('ingest-file');
    document.getElementById('import-btn').addEventListener('click', () => bundleInput.click());
    document.getElementById('ingest-btn').addEventListener('click', openIngest); function openIngest() { ingestInput.click(); }
    bundleInput.addEventListener('change', async (e) => { const fd = new FormData(); fd.append('bundle', bundleInput.files[0]);
      await fetch('/api/library/import', {method: 'POST', body: fd}); location.href = '/library'; });
    ingestInput.addEventListener('change', uploadIngest);
    async function uploadIngest() { const fd = new FormData(); fd.append('file', ingestInput.files[0]); await fetch('/api/library/ingest', {method: 'POST', body: fd}); }
    </script></main>"""
    f19 = [n for n in v._walk_nodes(v.html_view(lib)) if n.get("t") == "file"]
    ok(len(f19) == 2 and f19[0]["send"][0]["vals"] == {"bundle": "$file:bundle-file"} and f19[0]["send"][0]["after"] == "/library"
       and f19[1]["send"][0]["action"] == "/api/library/ingest" and f19[1]["x"] == "+ INGEST",
       "uploads: click and change listeners through variables and named functions (the Library pattern)")
    lab = """<html><head><style>.hid{display:none}</style></head><body><main><h1>X</h1><label for="up">+ Upload</label>
    <input type="file" id="up" class="hid" onchange="send(this)"><script>function send(input){ const fd = new FormData();
    fd.append('doc', input.files[0]); fetch('/api/up', {method:'POST', body: fd}); }</script></main></body></html>"""
    f20 = [n for n in v._walk_nodes(v.html_view(lab)) if n.get("t") == "file"]
    ok(len(f20) == 1 and f20[0]["x"] == "+ Upload" and f20[0]["send"][0]["vals"] == {"doc": "$file:up"},
       "uploads: a label for a hidden file input is its chooser")
    # ---- the page's own script files (served from its static folder) wire its uploads
    ext = """<html><body><main><h1>Library</h1><button id="ingest-btn">+ INGEST</button>
    <input type="file" id="ingest-input" style="display:none"><label for="bundle-import-input">Import bundle</label>
    <input type="file" id="bundle-import-input"><script src="/static/js/library.js"></script>
    <script src="https://unpkg.com/htmx.org@1.9.10"></script></main></body></html>"""
    f21 = [n for n in v._walk_nodes(v.html_view(ext, "Library", dirs)) if n.get("t") == "file"]
    ok(len(f21) == 2 and f21[0]["x"] == "+ INGEST" and f21[0]["send"][0]["action"] == "/api/library/ingest"
       and f21[1]["send"][0]["vals"] == {"bundle": "$file:bundle-import-input"},
       "uploads: handlers in the page's own script file (static/js) are read; a CDN script is never fetched")
    lib2 = """<main><h1>Library</h1><label for="bundle-import-input">Import bundle</label><input type="file" id="bundle-import-input">
    <button id="ing">+ INGEST</button><input type="file" id="ing-file" style="display:none"><script>
    document.getElementById('bundle-import-input').addEventListener('change', e => importBundle(e.target.files[0]));
    async function importBundle(file) { const r = await fetch('/api/library/bundle/import', {method: 'POST', body: file}); }
    const ingFile = document.getElementById('ing-file'); document.getElementById('ing').onclick = () => ingFile.click();
    ingFile.addEventListener('change', async (ev) => { const f = ev.target.files[0]; const fd = new FormData(); fd.append('file', f);
      await fetch('/api/library/ingest', {method:'POST', body: fd}); });</script></main>"""
    f22 = [n for n in v._walk_nodes(v.html_view(lib2)) if n.get("t") == "file"]
    ok(len(f22) == 2 and f22[0]["send"][0]["enc"] == "file" and f22[0]["send"][0]["vals"] == {"$body": "$file:bundle-import-input"}
       and f22[1]["send"][0]["vals"] == {"file": "$file:ing-file"},
       "uploads: a file handed to a function (e.target.files[0] into its parameter), sent as the body or through a variable")
    ok(v.SAME_ORIGIN_RE.sub("", "http://127.0.0.1:8000/static/js/library.js") == "/static/js/library.js"
       and v.SAME_ORIGIN_RE.sub("", "https://unpkg.com/x.js") == "https://unpkg.com/x.js",
       "uploads: the app's own absolute URLs (as url_for writes them) are local files; other hosts are not")
    mb = """<main><h1>Memorabilia</h1><input type="file" id="mb-csv" accept=".csv"><button onclick="mbImport()">Import CSV</button>
    <script>function mbImport() { var f = document.getElementById('mb-csv').files[0], st = document.getElementById('mb-status');
      var fd = new FormData(); fd.append('file', f); fetch('/api/memorabilia/import', {method: 'POST', body: fd}); }</script></main>"""
    b23 = [n for n in v._walk_nodes(v.html_view(mb)) if n.get("t") == "button" and n.get("send")]
    ok(len(b23) == 1 and b23[0]["send"][0]["vals"] == {"file": "$file:mb-csv"},
       "uploads: a file bound with other names on one line (`var f = X.files[0], st = ...`), sent by a button")
    bun = """<main><h1>Library</h1><button onclick="document.getElementById('bundle-import-input').click()">IMPORT BUNDLE</button>
    <input id="bundle-import-input" type="file" accept=".zip" style="display:none" onchange="importBundle(this)"><script>
    async function importBundle(input) { const file = input.files[0]; if (!file) return; const buf = await file.arrayBuffer();
      await fetch('/api/library/bundle/import', {method: 'POST', body: buf}); }</script></main>"""
    f24 = [n for n in v._walk_nodes(v.html_view(bun)) if n.get("t") == "file"]
    ok(len(f24) == 1 and f24[0]["send"][0]["enc"] == "file" and f24[0]["send"][0]["vals"] == {"$body": "$file:bundle-import-input"},
       "uploads: a file read into bytes in its handler (`await file.arrayBuffer()`) is sent whole")
    dyn = """<main><h1>Library</h1><button id="ingest-btn">+ INGEST</button><script>
    document.getElementById('ingest-btn').addEventListener('click', () => {
      const inp = document.createElement('input'); inp.type = 'file'; inp.accept = '.pdf,.txt';
      inp.onchange = async () => { const fd = new FormData(); fd.append('file', inp.files[0]);
        await fetch('/api/library/ingest', {method: 'POST', body: fd}); location.reload(); };
      inp.click(); });</script></main>"""
    f25 = [n for n in v._walk_nodes(v.html_view(dyn)) if n.get("t") == "file"]
    ok(len(f25) == 1 and f25[0]["x"] == "+ INGEST" and f25[0]["send"][0]["action"] == "/api/library/ingest"
       and list(f25[0]["send"][0]["vals"].values()) == ["$file:" + f25[0]["id"]],
       "uploads: a button that makes its own file input in script is a chooser that sends what it chose")
    xhr = """<main><h1>Library</h1><button onclick="document.getElementById('bundle-import-input').click()">IMPORT BUNDLE</button>
    <input id="bundle-import-input" type="file" accept=".zip"
           style="display:none" onchange="importBundle(this)"><script>
    function importBundle(input) { const file = input.files[0]; const xhr = new XMLHttpRequest();
      xhr.open('POST', '/api/library/bundle/import'); xhr.setRequestHeader('Content-Type', 'application/zip');
      xhr.onload = () => location.reload(); xhr.send(file); }</script></main>"""
    f26 = [n for n in v._walk_nodes(v.html_view(xhr)) if n.get("t") == "file"]
    ok(len(f26) == 1 and f26[0]["send"][0]["action"] == "/api/library/bundle/import" and f26[0]["send"][0]["enc"] == "file",
       "uploads: an XMLHttpRequest upload (open, setRequestHeader, send(file)) is read as the fetch it amounts to")
    tabs = """<main><h1>Tabs</h1><div class="tabs" hx-target="#panel"><button hx-get="/partials/tab/overview">Overview</button>
    <button hx-get="/partials/tab/history">History</button></div><div id="panel"><p>Pick a tab.</p></div>
    <section id="side" class="card"><h2>Side</h2><p>unchanged</p></section><a hx-get="/partials/x" hx-target="#nowhere">Lost</a></main>"""
    t27 = v.html_view(tabs, "Tabs")
    b27 = [n for n in v._walk_nodes(t27) if n.get("t") == "button"]
    panel = [n for n in v._walk_nodes(t27) if n.get("id") == "panel"]
    ok(len(b27) == 3 and b27[0].get("swap") == {"url": "/partials/tab/overview", "target": "panel", "mode": "innerHTML"} and b27[1].get("swap", {}).get("target") == "panel"
       and b27[2].get("go") == "/partials/x" and not b27[2].get("swap") and len(panel) == 1 and panel[0]["t"] == "column",
       "htmx: hx-get with an hx-target (inherited) swaps into the target node in place; a target that is not on the page falls back to a page")
    real = """<main><h1>Library</h1><button onclick="document.getElementById('bundle-import-input').click()">IMPORT BUNDLE</button>
    <input id="bundle-import-input" type="file" accept=".zip" style="display: none;" onchange="doImportBundle(this)"><script>
    async function doImportBundle(inputEl) { const file = inputEl.files && inputEl.files[0]; if (!file) return;
      if (!file.name.toLowerCase().endsWith('.zip')) { alert('Bundle must be a .zip file'); inputEl.value = ''; return; }
      if (!confirm('Import bundle "' + file.name + '"?')) { inputEl.value = ''; return; }
      const fd = new FormData(); fd.append('bundle', file);
      const r = await fetch('/api/library/import_bundle', {method: 'POST', body: fd}); location.reload(); }</script></main>"""
    f28 = [n for n in v._walk_nodes(v.html_view(real)) if n.get("t") == "file"]
    ok(len(f28) == 1 and f28[0]["send"][0] == {"action": "/api/library/import_bundle", "method": "post", "enc": "multipart", "vals": {"bundle": "$file:bundle-import-input"}},
       "uploads: the app's own Import bundle handler (guarded files[0], a name bound to this, confirm, alert, reload) sends the file")
    say = """<main><h1>L</h1><input type="file" id="bf" accept=".zip" onchange="go(this)"><script>
    async function go(inputEl) { const file = inputEl.files && inputEl.files[0]; const fd = new FormData(); fd.append('bundle', file);
      const r = await fetch('/api/library/import_bundle', {method: 'POST', body: fd}); const j = await r.json();
      alert('Imported ' + j.imported + ' artifacts'); }</script></main>"""
    f29 = [n for n in v._walk_nodes(v.html_view(say)) if n.get("t") == "file"]
    ok(len(f29) == 1 and f29[0]["send"][0].get("say") == "Imported {imported} artifacts" and f29[0].get("acc") == ".zip",
       "uploads: the handler's alert after its send is kept as the message to show (filled from the answer); accept is carried")
    hxp = """<main><h1>Tasks</h1><ul id="tasks"><li>one</li></ul>
    <div hx-target="#tasks" hx-swap="beforeend"><button hx-post="/tasks/new" hx-vals='{"title": "two"}'>Add</button>
    <button hx-delete="/tasks/1" hx-confirm="Delete it?" hx-target="#tasks" hx-swap="outerHTML">Delete</button></div></main>"""
    b30 = [n for n in v._walk_nodes(v.html_view(hxp)) if n.get("t") == "button"]
    ok(len(b30) == 2 and b30[0]["send"]["swap"] == {"target": "tasks", "mode": "beforeend"} and b30[0]["send"]["vals"] == {"title": "two"}
       and b30[1]["send"]["method"] == "delete" and b30[1]["send"]["swap"]["mode"] == "outerHTML" and b30[1].get("confirm") == "Delete it?",
       "htmx: hx-post and hx-delete swap their answer into the target (beforeend, outerHTML), hx-confirm and hx-swap inherited")
    live = """<main><h1>Library</h1><input type="search" name="q" placeholder="search title, summary, tags..."
      hx-get="/library/search" hx-trigger="keyup changed delay:300ms" hx-target="#results">
    <select name="kind" hx-get="/library/search" hx-target="#results"><option>all</option><option>pdf</option></select>
    <div id="results"><p>No results yet.</p></div></main>"""
    t31 = v.html_view(live)
    f31 = [n for n in v._walk_nodes(t31) if n.get("t") in ("field", "select")]
    ok(len(f31) == 2 and f31[0]["live"] == {"target": "results", "mode": "innerHTML", "url": "/library/search", "method": "get", "on": "typing", "delay": 300}
       and f31[1]["live"]["on"] == "change" and [n for n in v._walk_nodes(t31) if n.get("id") == "results"],
       "htmx: a search field fetches as you type (keyup, delay) and a select on change, into the target in place")
    two = """<main><h1>Library</h1><button class="btn-ingest">+ INGEST</button><script>
    document.querySelector('.btn-ingest').addEventListener('click', function () {
      var input = document.createElement("input"); input.type = "file"; input.multiple = true;
      input.onchange = function () { var fd = new FormData(); fd.append('file', input.files[0]);
        fetch('/api/library/ingest', {method: 'POST', body: fd}); };
      input.click();
    });
    function openBundle() { var input = document.createElement("input"); input.type = "file"; input.accept = ".zip"; input.click(); }
    </script></main>"""
    f32 = [n for n in v._walk_nodes(v.html_view(two)) if n.get("t") == "file"]
    ok(len(f32) == 1 and f32[0]["x"] == "+ INGEST" and "acc" not in f32[0],
       "uploads: a made input takes only its own accept list (another input's .zip in the same script is not Ingest's)")
    lib = """<html><body><header><canvas id="sky" width="300" height="150"></canvas><script>
    const sky = document.getElementById('sky').getContext('2d');</script></header><main><h1>Library</h1>
    <input id="q" placeholder="search title, summary, tags..."><button id="sel" onclick="pick()">SELECT</button>
    <button id="ing">+ INGEST</button><div id="list">This library has no artifacts yet.</div><span id="count">0 artifacts</span>
    <script>document.getElementById('q'); document.getElementById('list'); document.getElementById('count');</script></main></body></html>"""
    t34 = v.html_view(lib, "Library")
    w34 = json.dumps(t34)
    ok(t34 is not None and "SELECT" in w34 and "+ INGEST" in w34 and "no artifacts yet" in w34 and "0 artifacts" in w34 and '"game"' not in w34,
       "canvas: a page whose layout carries a decorative canvas keeps all its content (the Library page once lost it)")
    login = """<html><body><canvas id="login-sky"></canvas><main><h1>HOM3</h1><input id="pin" type="password" name="pin">
    <button id="go" type="button">Unlock Office</button><script>const c = document.getElementById('login-sky').getContext('2d');
    document.getElementById('go').onclick = () => fetch('/api/office/unlock', {method: 'POST'});</script></main></body></html>"""
    t35 = v.html_view(login, "HOM3")
    b35 = [n for n in v._walk_nodes(t35) if n.get("t") == "button" and n.get("x") == "Unlock Office"]
    ok(len(b35) == 1 and "gclick" not in b35[0] and not [n for n in v._walk_nodes(t35) if n.get("t") == "game"],
       "canvas: the login page's sky canvas is dropped; Unlock Office stays a page button (an earlier version hid it)")
    pa = """<html><head><style>.card{padding:8px}</style></head><body><main><h1>Library</h1><a href="/pages">Pages</a>
    <form method="post" action="/api/library/search"><input name="q"><button type="submit">Search</button></form>
    <button hx-post="/tasks/new" hx-target="#list" hx-swap="beforeend">Add</button><div id="list" class="card">none</div>
    <input id="bf" type="file" accept=".zip" onchange="go(this)"><button onclick="document.getElementById('bf').click()">IMPORT BUNDLE</button>
    <script>async function go(inputEl) { const file = inputEl.files && inputEl.files[0]; const fd = new FormData(); fd.append('bundle', file);
    await fetch('/api/library/import_bundle', {method: 'POST', body: fd}); }</script></main></body></html>"""
    a36 = v.page_with_actions(pa)
    import html as _h
    d36 = [(m.group(1), json.loads(_h.unescape(m.group(2)))) for m in re.finditer(r'<(\w+)[^>]*?data-h3="([^"]*)"', a36)]
    ok(any(tg == "a" and x.get("go") == "/pages" for tg, x in d36) and any(tg == "form" and x.get("action") == "/api/library/search" for tg, x in d36)
       and any(isinstance(x.get("send"), dict) and x["send"].get("swap", {}).get("mode") == "beforeend" for tg, x in d36)
       and sum(1 for tg, x in d36 if x.get("t") == "file") == 2 and ".card{padding:8px}" in a36 and v.html_view(a36, "x") is not None,
       "layout bridge: the real page carries each control's action (link, form, HTMX swap, the upload on its input and on its opener)")
    sc37 = {"type": "http", "headers": [(b"x-hom3-view", b"page")], "client": ("127.0.0.1", 40000), "path": "/library"}
    pg37 = v.html_response_page(sc37, pa.encode())
    far37 = v.html_response_page(dict(sc37, client=("192.168.1.9", 5000)), pa.encode())
    ok(pg37 is not None and b"data-h3=" in pg37 and b".card{padding:8px}" in pg37 and far37 is None
       and v.html_response_page(dict(sc37, headers=[(b"x-hom3-view", b"1")]), pa.encode()) is None and not v.scope_wants_view(sc37),
       "layout bridge: X-HOM3-View: page from this machine answers the real page with its actions; never to another machine")
    from datetime import datetime as _dt, timezone as _tz
    cat38 = {"stars": [{"name": "Polaris", "con": "UMi", "ra_hours": 2.5303, "dec_deg": 89.2641, "mag": 2.0}], "constellation_lines": {}}
    s38 = v.sky_native(32.7157, -117.1611, _dt(2026, 1, 10, 8, 0, tzinfo=_tz.utc), cat38)
    jup = [x for x in s38["planets"] if x["name"] == "Jupiter"][0]
    full = v.sky_native(32.7157, -117.1611, _dt(2026, 1, 3, 10, 3, tzinfo=_tz.utc), cat38)["moon"]["illuminated_fraction"]
    new = v.sky_native(32.7157, -117.1611, _dt(2026, 1, 18, 19, 52, tzinfo=_tz.utc), cat38)["moon"]["illuminated_fraction"]
    ok(abs(s38["stars"][0]["alt"] - 32.7) < 1.2 and 75 < jup["alt"] < 84 and 170 < jup["az"] < 200 and full > 0.98 and new < 0.02,
       "sky: Polaris at the latitude, Jupiter high in the south at its Jan 2026 opposition, the Moon full and new on its dates")
    # the star maths hands back its own kinds of numbers (numpy's): JSON must be able to write them
    class _NpBool(object):
        def __init__(self, b):
            self.b = b

        def item(self):
            return self.b

    class _NpArr(object):
        def item(self):
            raise ValueError("can only convert an array of size 1")

        def tolist(self):
            return [1.5, _NpBool(False)]
    raw = {"available": True, "sun": {"up": _NpBool(True), "alt": 12.5, "bad": float("nan")}, "stars": [{"name": "Vega", "vis": _NpBool(False), "xy": (1, 2)}], "arr": _NpArr()}
    try:
        json.dumps(raw)
        refused = False
    except TypeError:
        refused = True
    plain = v._json_safe(raw)
    ok(refused and json.loads(json.dumps(plain)) == {"available": True, "sun": {"up": True, "alt": 12.5, "bad": None}, "stars": [{"name": "Vega", "vis": False, "xy": [1, 2]}], "arr": [1.5, False]},
       "sky: values the star maths hands back in its own number kinds (the 500 on /ui/sky) are written as plain JSON")
    p38 = v.sky_positions()
    ok(p38.get("available") and "lat" not in p38 and "lon" not in p38 and "lat_arcsec" not in json.dumps(p38) and p38.get("source") in ("skyfield", "engine"),
       "sky: /ui/sky gives positions only (never the location), from Skyfield or the engine's own arithmetic")
    # /ui/sky registers with the shell's page system when it is ready (at install if not at import)
    import types as _types
    sys.modules.pop("hom3os_ui", None)
    v._PAGES_DONE.discard("sky")
    v._register_pages()
    not_ready = v.STATE.get("sky_page", "")
    pages39 = {}
    fake = _types.ModuleType("hom3os_ui")
    fake.page = lambda name, title, nav=True: (lambda fn: pages39.setdefault(name, fn))
    fake.screen = lambda title, *nodes, **kw: {"t": "screen", "x": title, "c": list(nodes)}
    sys.modules["hom3os_ui"] = fake
    v._register_pages()
    got = pages39.get("sky")(None) if "sky" in pages39 else {}
    sky39 = [n for n in got.get("c", []) if isinstance(n, dict) and n.get("t") == "sky"]
    fake.screen = lambda title, *nodes, **kw: (_ for _ in ()).throw(TypeError("not a ui node"))
    plain = pages39.get("sky")(None) if "sky" in pages39 else {}
    ok(not_ready.startswith("not ready") and v.STATE.get("sky_page") == "ready" and sky39 and sky39[0].get("available")
       and plain.get("c", [{}])[0].get("t") == "sky",
       "sky: /ui/sky registers when the shell's page system is ready (at install if not at import), and answers even if its screen helper refuses the node")
    sys.modules.pop("hom3os_ui", None)
    ic = """<html><body><main><h1>Icons</h1>
    <svg width="28" height="28" viewBox="0 0 24 24" fill="none" stroke="currentColor" style="color:#3564b4"><circle cx="12" cy="12" r="9"/></svg>
    <svg viewBox="0 0 48 24"><rect x="2" y="2" width="44" height="20" fill="#33ff66"/></svg>
    <svg><use href="#icon-x"/></svg><svg style="display:none"><circle cx="5" cy="5" r="4"/></svg><p>after</p></main></body></html>"""
    s40 = [n for n in v._walk_nodes(v.html_view(ic, "Icons")) if n.get("t") == "svg"]
    ok(len(s40) == 2 and (s40[0]["w"], s40[0]["h"], s40[0].get("c")) == (28, 28, "#3564b4") and (s40[1]["w"], s40[1]["h"]) == (48, 24)
       and "<circle" in s40[0]["src"],
       "svg: inline icons become svg nodes (their markup, size by attributes or viewBox, colour); sprite references and hidden ones are left out")
    pg = """<html><head><style>.card{padding:8px}</style></head><body><main><h1>Settings</h1>
    <form method="post" action="/api/settings"><input name="model" value="model"><button type="submit">Save</button></form>
    <a href="/library">Library</a></main></body></html>"""
    tr = v.html_view(pg, "Settings")
    pt = v.page_tree(tr, pg)
    node = pt["c"][0] if pt.get("c") else {}
    hid = node.get("c", [])
    ok(node.get("t") == "page" and "data-h3=" in node.get("html", "") and any(h.get("form") for h in hid)
       and any(h.get("n") == "model" and h.get("f") for h in hid) and "&quot;submit&quot;" in node.get("html", "")
       and v.page_ready(pg, "/settings") and not v.page_ready(pg, "/login") and not v.page_ready(pg, "/room/office/unlock")
       and v.page_ready(pg.replace("<main>", "<main><div hx-get='/partials/topbar_ticker' hx-trigger='load, every 30s'></div>"), "/settings")
       and not v.page_ready(pg.replace("<main>", "<main><button hx-post='/x' hx-target='#y'>Go</button>"), "/settings"),
       "page mode: a ready page answers one page node (the page with its actions, the converter's form and field nodes); never the door; live regions fine, interactive swaps not yet")
    ing = """<html><body><main><h1>Library</h1><button onclick="openIngest()">+ INGEST</button><script>
    function openIngest() { const input = document.createElement('input'); input.type = 'file'; input.accept = '.pdf,.md'; input.multiple = true;
      input.onchange = async () => { const fd = new FormData(); for (const f of input.files) fd.append('files', f);
        await fetch('/api/library/ingest', {method: 'POST', body: fd}); location.reload(); }; input.click(); }
    </script></main></body></html>"""
    fs41 = [x for x in v._walk_nodes(v.html_view(ing, "Library")) if x.get("t") == "file"]
    s41 = (fs41[0].get("send") or [{}])[0] if fs41 else {}
    ok(s41.get("action") == "/api/library/ingest" and s41.get("enc") == "multipart" and str(s41.get("vals", {}).get("files", "")).startswith("$file:"),
       "uploads: files appended in a loop over an input's files (for...of, forEach) become the upload of the file chosen")
    cm = """<html><body><main><h1>COM</h1><section class="card"><h3>Satellite</h3><label>Sat port</label>
    <select id="sat-port" name="port"><option>/dev/ttyUSB0</option></select>
    <div><button class="btn" onclick="satConnect()">Connect</button><button class="btn" onclick="satDisconnect()">Disconnect</button>
    <button class="btn" onclick="satSignal()">Check signal</button></div></section>
    <script>async function satConnect() { await fetch('/api/sat/connect', {method: 'POST'}); }
    async function satDisconnect() { await fetch('/api/sat/disconnect', {method: 'POST'}); }
    async function satSignal() { await fetch('/api/sat/signal', {method: 'POST'}); }</script></main></body></html>"""
    b42 = [n for n in v._walk_nodes(v.html_view(cm, "COM")) if n.get("t") == "button" and n.get("send")]
    pa42 = v.page_with_actions(cm)
    import re as _re
    ok(len(b42) == 3 and len(_re.findall(r'data-h3="[^"]*/api/sat/', pa42)) == 3 and "data-h3" in pa42.split(">Connect<")[0].rsplit("<button", 1)[-1],
       "bridge: buttons in a row stay buttons (not tiles), and each carries its own action on the real page")
    sel = """<html><body><main><h1>Research</h1><label>Stock range <select name="range"><option value="1d">1 day</option>
    <option value="5d" selected>5 days</option></select></label><label><input type="checkbox" name="airgap" checked> Airgap</label></main></body></html>"""
    ps43 = v.page_with_actions(sel)
    import html as _h2
    d43 = [json.loads(_h2.unescape(m)) for m in re.findall(r'data-h3="([^"]*)"', ps43)]
    ok(any(x.get("t") == "select" and x.get("n") == "range" and len(x.get("o", [])) == 2 for x in d43)
       and any(x.get("t") == "toggle" and x.get("n") == "airgap" and x.get("on") for x in d43) and v.STATE.get("bridge_lost") == [],
       "bridge: dropdowns carry their options and toggles their state onto the real page; nothing the converter acts on is lost")
    hxp = """<html><body><main><h1>Comms</h1><div hx-get="/partials/vitals" hx-trigger="load">x</div>
    <button hx-post="/api/sat/connect" hx-target="#st">Connect</button><span id="st"></span></main></body></html>"""
    class _Rq:
        def __init__(self, h):
            self.headers = h
            self.client = type("C", (), {"host": "127.0.0.1"})()
    _dn = v.DASH_NATIVE
    v.DASH_NATIVE = os.path.join(tempfile.mkdtemp(), "dash-native")
    dash_page = v.page_ready(hxp, "/", js=True)
    open(v.DASH_NATIVE, "w").close()
    dash_kept = not v.page_ready(hxp, "/", js=True) and v.page_ready(hxp, "/comms", js=True)
    v.DASH_NATIVE = _dn
    ok(not v.page_ready(hxp, "/comms") and v.page_ready(hxp, "/comms", js=True) and not v.page_ready(hxp, "/login", js=True)
       and dash_page and dash_kept
       and v._has_js(_Rq({"x-hom3-js": "1"})) and not v._has_js(_Rq({})) and v._has_js({"headers": [(b"x-hom3-js", b"1")], "client": ("127.0.0.1", 1)}),
       "page mode with JavaScript: an engine that says X-HOM3-JS gets HTMX pages drawn as the app draws them, the dashboard too; the door never; /etc/hom3os/dash-native keeps the dashboard native")
    # the viewport is in CSS px: an 800 px panel at a 1.3 CSS scale is a 615 px wide page
    vwp = v._length("100vw", v.ROOT_PX, v.ROOT_PX)
    ok(v._media_ok("(max-width: 768px)") and not v._media_ok("(min-width: 700px)") and v._media_ok("(min-width: 600px)")
       and not v._media_ok("(max-width: 600px)") and abs(vwp - 800 / 1.3) < 0.01 and abs(v._length("50vh", v.ROOT_PX, v.ROOT_PX) - 640 / 1.3) < 0.01,
       "viewport: media queries and vw/vh see the page in CSS px (615 wide on this panel), as a tablet browser reports it")
    ovp = v.html_view("""<html><head><style>.tabs{display:flex;overflow-x:auto}.clip{overflow:hidden auto}</style></head>
    <body><main><h1>T</h1><div class="tabs"><a href="/a">A</a></div><div class="clip">x</div></main></body></html>""")
    ok(ovp is not None, "overflow: a page with sideways scrollers converts")
    # positioned boxes: the computed position, its sides (inset too), z-index and translate
    posp = """<html><head><style>
    .m{position:fixed;top:50%;left:50%;width:420px;transform:translate(-50%,-50%);z-index:10}
    .u{position:absolute;inset:0 8px;z-index:-1} .r{position:relative;top:6px;left:auto;right:1em}
    .t{transform:rotate(3deg) translateX(12px)} .s{position:static;top:5px}</style></head>
    <body><main><div class="m">a</div><div class="u">b</div><div class="r">c</div><div class="t">d</div><div class="s">e</div></main></body></html>"""
    tp = v._Tree()
    tp.feed(posp)
    tp.close()
    sp = v.styler_for(v.page_sheets(tp.root, tp.scripts, []))
    byc = dict((e.a.get("class"), sp.style(e)) for e in v._walk(tp.root) if e.a.get("class"))
    ok(byc["m"].get("position") == "fixed" and byc["m"].get("pos-top") == ("%", 50.0) and byc["m"].get("pos-left") == ("%", 50.0)
       and byc["m"].get("tx") == ("%", -50.0) and byc["m"].get("ty") == ("%", -50.0) and byc["m"].get("z") == 10 and byc["m"].get("fixed")
       and byc["u"].get("position") == "absolute" and byc["u"].get("pos-top") == 0 and byc["u"].get("pos-right") == 8 and byc["u"].get("pos-bottom") == 0
       and byc["u"].get("pos-left") == 8 and byc["u"].get("z") == -1 and not byc["u"].get("fixed")
       and byc["r"].get("position") == "relative" and byc["r"].get("pos-top") == 6 and "pos-left" not in byc["r"] and byc["r"].get("pos-right") == 16
       and "tx" not in byc["t"] and [n for n, _a in byc["t"].get("tf", [])] == ["rotate", "translatex"] and byc["t"]["tf"][1][1] == [("len", 12.0)]
       and "ty" not in byc["t"] and "position" not in byc["t"] and "position" not in byc["s"] and "pos-top" not in byc["s"],
       "position: fixed, absolute and relative with their sides (inset, auto), z-index and the move in transform are computed (a turn with a move: the whole transform); static gives none")
    ok(v.parse_color("#abc") == (170, 187, 204, 1.0) and v.parse_color("rgba(255, 0, 0, 0.5)") == (255, 0, 0, 0.5)
       and v.parse_color("hsl(120, 100%, 25%)")[:3] == (0, 128, 0) and v.parse_color("transparent")[3] == 0.0
       and v.parse_color("nonsense") is None and v._length("1.5rem", 16, 16) == 24.0 and abs(v._length("clamp(10px, 2vw, 20px)", 16, 16) - 2 * 800 / 1.3 / 100) < 0.001
       and v._length("calc(1rem + 4px)", 16, 16) == 20.0 and v._length("calc(100% * 2)", 16, 16) == 32.0
       and v._length("calc((100% - 4px) / 2)", 16, 16) == 6.0 and v._length("calc(9.85px * 100)", 16, 16) == 985.0
       and v._length("calc(2px * 3px)", 16, 16) is None and v._length("calc(4px / 0)", 16, 16) is None and v._length("calc(3 * 4)", 16, 16) is None
       and v._env("calc(56px + env(safe-area-inset-bottom, 0px))") == "calc(56px + 0px)" and v._env("env(safe-area-inset-top)") == "0px"
       and v._words("calc(4px * 2) 12px  calc(1px + 2px)") == ["calc(4px * 2)", "12px", "calc(1px + 2px)"],
       "css: colours (hex, rgba, hsl, names) and lengths (rem, clamp, calc of sums, products and quotients by a number, brackets) parse; env() is its fallback; a shorthand's words keep their calc(); anything else is refused")
    deep = ":root{--a:var(--b);--b:var(--c);--c:var(--d);--d:var(--e);--e:var(--f);--f:var(--g);--g:var(--h);--h:var(--i);--i:var(--a)} body{color:var(--a)}"
    st6 = v.Styler([deep]).style(v._first(v._Tree.__new__(v._Tree) and _parsed("<html><body><p>x</p></body></html>"), "body"))
    ok("color" not in st6 or st6["color"] == (230, 230, 230, 1.0), "css: var() cycles and deep chains stop at the depth limit")
    ok(v._read_static("/static/../hom3os_screens.py", dirs) is None and v._read_static("/static/css/app.css", dirs) is not None
       and v._read_static("/elsewhere/app.css", dirs) is None,
       "css: stylesheets are read only from the app's own static folders (no path escape)")
    big = "p{color:red}" * 20000
    ok(len(v.parse_css(big)) <= v.MAX_RULES, "css: rule count is bounded")
    h1 = dict(r1.raw_headers)
    ok(json.loads(sent[0]["body"])["t"] == "screen" and h1[b"content-type"].startswith(b"application/json")
       and h1[b"content-length"] == str(len(sent[0]["body"])).encode() and h1[b"set-cookie"] == b"a=b"
       and sent[1]["body"] == b'{"ok": true}' and sent[2]["body"] == room,
       "html answers: the response hook converts HTML for view requests only, keeps cookies; JSON and browser answers pass untouched")
    sys.path.remove(ROOT)


def web_checks():
    """The Portal's web window (web_window, GET/POST /ui/web): asked, opened by the engine,
    closed by the person or the Portal, and taken as closed when no engine picks it up."""
    sys.path.insert(0, ROOT)
    import hom3os_screens as v
    w = v.web_window("https://example.org/", "/data/portal/downloads")
    ok(w.pid is None and w.poll() is None, "web window: no process; open until closed")
    got = v.web_state({"method": "GET"})
    ok(got.get("open") == {"url": "https://example.org/", "downloads": "/data/portal/downloads", "token": w.token},
       "web window: the engine is told the Portal's address and downloads folder once")
    ok("open" not in v.web_state({"method": "GET"}), "web window: told once")
    w.terminate()
    ok(v.web_state({"method": "GET"}).get("close") == w.token, "web window: the Portal's close reaches the engine")
    v.web_state({"method": "POST", "data": {"closed": w.token}})
    ok(w.poll() == 0 and w.wait() == 0, "web window: closed when the engine says so; wait() returns")
    old = v.WEB_PICKUP_S
    v.WEB_PICKUP_S = 0
    w2 = v.web_window("https://example.org/", "")
    w2.asked -= 5
    ok(w2.wait() == 0, "web window: one no engine opened is taken as closed")
    v.WEB_PICKUP_S = old
    w3 = v.web_window("https://example.org/", "")
    w3.terminate()
    ok(w3.wait() == 0 and v.web_state({"method": "GET"}) == {"t": "web"},
       "web window: one the Portal closes before the engine opened it is never opened")
    ok(v.web_state({"method": "POST", "data": {"closed": "nonsense"}}) == {"t": "web"}, "web window: an unknown token changes nothing")
    sys.path.remove(ROOT)


def _parsed(html):
    sys.path.insert(0, ROOT)
    import hom3os_screens as v
    v.SAY_UNMAPPED = False  # the checks need no console notes
    t = v._Tree()
    t.feed(html)
    t.close()
    return t.root


def games_checks():
    """The games screen's two doors here: the page list's item, and the module run by itself."""
    import subprocess
    import types as _types
    import hom3os_screens as v
    pages = {}
    fake = _types.ModuleType("hom3os_ui")
    fake.app = _types.SimpleNamespace(router=_types.SimpleNamespace(routes=[_types.SimpleNamespace(path=p, methods={"GET"}) for p in ("/", "/arcade", "/api/x")]))
    fake.page = lambda name, title, nav=True: (lambda fn: pages.setdefault(name, fn))
    fake.item = lambda label, sub="", go="": (label, go)
    fake.lst = lambda *a: list(a)
    fake.screen = lambda title, *a, **k: a[0]
    fake.muted = lambda t: t
    was = sys.modules.get("hom3os_ui")
    sys.modules["hom3os_ui"] = fake
    try:
        v._pages_page()
        items = pages["pages"](None)
    finally:
        if was is None:
            sys.modules.pop("hom3os_ui", None)
        else:
            sys.modules["hom3os_ui"] = was
    ok(items == [("Dashboard (home)", "/"), ("Games", "hom3games:"), ("Arcade", "/arcade")], "All pages offers the engine's games screen after the Dashboard ({})".format(items))
    r = subprocess.run([sys.executable, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "hom3os_screens.py"), "games"], capture_output=True, text=True, timeout=60)
    ok(r.returncode == 1 and r.stdout.startswith("games: no engine on this device yet"), "run by itself for games it says why it cannot ({})".format((r.stdout + r.stderr).strip()[:120]))


def main():
    try:
        import jinja2  # noqa: F401
        have = True
    except Exception:
        have = False
    if have:
        run(True)
    else:
        print("note: jinja2 not installed here; the jinja2 pass is skipped (the device has it)")
    run(False)
    import_safety()
    v2_checks()
    v2b_checks()
    page_checks()
    web_checks()
    games_checks()
    bad = [label for good, label in CHECKS if not good]
    if bad:
        print("VIEWS SELFTEST FAIL ({} of {} checks)".format(len(bad), len(CHECKS)))
        return 1
    print("VIEWS SELFTEST PASS ({} checks{})".format(len(CHECKS), "" if have else "; jinja2 pass skipped"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
