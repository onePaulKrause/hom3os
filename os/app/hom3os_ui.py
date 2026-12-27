"""HOM3OS native screens: the view-tree vocabulary and the /ui router.

The HOM3OS DESK (the kernel's own UI engine) draws these trees on the panel;
no browser is involved. A screen is a function of the request that returns
a tree built from the helpers below:

    import hom3os_ui as ui

    @ui.page("sales", "Sales")
    async def sales(req):
        data = await ui.api("GET", "/api/sales/summary")   # the app's own JSON API
        return ui.screen("Sales",
            ui.card(ui.kv("Today", data["today"]), title="Summary"),
            ui.table(["Date", "Item", "Amount"], rows, w=[2, 4, 2]),
            ui.button("Refresh", post="/ui/sales", d={"op": "refresh"}, s="primary"))

GET /ui/<name> renders a screen. A control with post="/ui/<name>" sends every
field, toggle and select on the screen as
    {"fields": {name: value}, "data": d, "from": "/ui/<current>"}
and the screen the page returns is shown. Pages see req = {"method", "name",
"path", "query", "fields", "data", "from"}. Pages registered with nav=True
form the chip row at the top of every screen. Pages may be sync or async.

It lies beside the app on the device, and the app itself is not modified:
hom3os_shell.py imports the app and calls mount(app).
"""
import contextvars
import inspect
import json
import os
import platform
import sys
import time
import traceback

_T0 = time.time()
_PAGES = {}  # name -> {"title", "fn", "nav", "group", "home"}
_ORDER = []
_GROUP = contextvars.ContextVar("hom3os_ui_group", default="hom3")
app = None  # the mounted FastAPI app (set by mount)


# ------------------------------------------------------------------ helpers
def _s(v):
    if v is None:
        return ""
    if isinstance(v, bool):
        return "yes" if v else "no"
    if isinstance(v, float):
        return f"{v:,.2f}"
    return v if isinstance(v, str) else str(v)


def _kids(items):
    out = []
    for it in items:
        if it is None or it is False:
            continue
        if isinstance(it, (list, tuple)):
            out.extend(_kids(it))
        elif isinstance(it, dict):
            out.append(it)
        else:
            out.append({"t": "text", "x": _s(it)})
    return out


def _node(t, x=None, kids=None, **kw):
    d = {"t": t}
    if x is not None:
        d["x"] = _s(x)
    if kids:
        d["c"] = kids
    for k, v in kw.items():
        if v is None:
            continue
        d[k] = v
    return d


# ------------------------------------------------------------------ vocabulary
def screen(title, *children, refresh=None, at=None, nav=True):
    """The root of every response. refresh: seconds between automatic reloads."""
    d = _node("screen", title, _kids(children), refresh=refresh, at=at)
    if nav:
        g = _GROUP.get()
        chips = [{"t": "chip", "x": _PAGES[n]["title"], "go": "/ui/" + n} for n in _ORDER if _PAGES[n]["nav"] and _PAGES[n]["group"] == g]
        if chips:
            d["nav"] = chips
    return d


def column(*children):
    return _node("column", None, _kids(children))


def row(*children, w=None):
    """Side by side; w=[2, 1, 1] sets relative widths."""
    kids = _kids(children)
    if w:
        for k, wt in zip(kids, w):
            k["w"] = int(wt)
    return _node("row", None, kids)


def card(*children, title=None, go=None, post=None, d=None):
    return _node("card", title, _kids(children), go=go, post=post, d=d)


def text(x, s=None, go=None):
    return _node("text", x, s=s, go=go)


def h1(x):
    return text(x, "h1")


def h2(x):
    return text(x, "h2")


def sub(x):
    return text(x, "sub")


def muted(x):
    return text(x, "muted")


def kv(label, value, s=None, go=None):
    """A label on the left, its value on the right."""
    return _node("kv", label, r=_s(value), s=s, go=go)


def lst(*items):
    """A list of item(...) rows with dividers."""
    return _node("list", None, _kids(items))


def item(x, sub=None, right=None, go=None, post=None, d=None, s=None):
    return _node("item", x, sub=None if sub is None else _s(sub), r=None if right is None else _s(right), go=go, post=post, d=d, s=s)


def cell(x, s=None):
    """A table cell with a style (ok, bad, warn, accent, muted)."""
    return _node("text", x, s=s)


def tr(*cells, go=None, post=None, d=None, s=None):
    kids = [c if isinstance(c, dict) else {"t": "text", "x": _s(c)} for c in cells]
    return _node("tr", None, kids, go=go, post=post, d=d, s=s)


def table(head, rows, w=None):
    """head: column titles (or None); rows: lists of cells or tr(...); w: relative widths."""
    out = []
    if head:
        h = tr(*head, s="head")
        out.append(h)
    for r in rows:
        out.append(r if isinstance(r, dict) else tr(*r))
    if w and out:
        for c, wt in zip(out[0].get("c", []), w):
            c["w"] = int(wt)
    return _node("table", None, out)


def button(x, go=None, post=None, d=None, s=None):
    """s="primary" for the main action, "warn" for destructive ones."""
    return _node("button", x, go=go, post=post, d=d, s=s)


def field(name, label, value="", ph=None, secret=False, post=None, d=None):
    """Text input (on-screen keyboard). post= submits when the edit is done."""
    return _node("field", label, n=name, v=_s(value), ph=ph, s="secret" if secret else None, post=post, d=d)


def toggle(name, label, on=False, post=None, d=None):
    return _node("toggle", label, n=name, on=bool(on), post=post, d=d)


def select(name, label, options, value=None, post=None, d=None):
    """options: ["a", "b"] or [("value", "Label"), ...]; tap cycles."""
    opts = []
    for o in options:
        if isinstance(o, (list, tuple)):
            opts.append({"t": "option", "v": _s(o[0]), "x": _s(o[1] if len(o) > 1 else o[0])})
        else:
            opts.append({"t": "option", "v": _s(o), "x": _s(o)})
    return _node("select", label, n=name, v=None if value is None else _s(value), o=opts, post=post, d=d)


def divider():
    return {"t": "divider"}


def spacer(h=None):
    return _node("spacer", h=h)


def badge(x, s=None, go=None):
    return _node("badge", x, s=s, go=go)


def progress(pct, label=None, s=None):
    try:
        p = int(round(float(pct)))
    except (TypeError, ValueError):
        p = 0
    return _node("progress", label, p=max(0, min(100, p)), s=s)


def image(alt):
    """Placeholder until the DESK decodes images."""
    return _node("image", alt)


# ------------------------------------------------------------------ registry
def page(name, title=None, nav=True, group="hom3", home=False):
    """Register a screen at /ui/<name>. The function gets req and returns a tree.
    group: the device tab it belongs to ("hom3" or "mesh"); its nav chips only
    list pages of the same group. home=True makes it the landing screen (/ui/)."""
    def deco(fn):
        if name not in _PAGES:
            _ORDER.append(name)
        _PAGES[name] = {"title": title or name.replace("_", " ").title(), "fn": fn, "nav": nav, "group": group, "home": home}
        return fn
    return deco


async def api(method, path, json_body=None, **params):
    """Call the app's own HTTP API in-process (no network, no browser): the
    screens reuse exactly the endpoints the web front-end uses."""
    import httpx
    transport = httpx.ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://hom3os.local") as client:
        r = await client.request(method, path, json=json_body, params=params or None)
        r.raise_for_status()
        ctype = r.headers.get("content-type", "")
        return r.json() if "json" in ctype else r.text


def _index(req):
    rows = [item(_PAGES[n]["title"], go="/ui/" + n) for n in _ORDER]
    rows.append(item("Device status", sub="Python, uptime, routes", go="/ui/status"))
    about = card(
        text("HOM3 app: running"),
        text("TERM, MESH and SYS are the device's own screens.", "dim"),
        title="HOM3",
    )
    return screen("HOM3", about, lst(*rows))


def _mesh(req):
    """What HOM3OS's MESH tab asks for, as long as nobody registers a page of that name."""
    return screen("Mesh", card(text("HOM3's own mesh is planned. This HOM3OS doesn't have it yet.")), at=req["path"])


def _status(req):
    up = int(time.time() - _T0)
    routes = len(getattr(getattr(app, "router", None), "routes", []) or [])
    return screen(
        "Device status",
        card(
            kv("App uptime", f"{up // 3600}h {up % 3600 // 60}m {up % 60}s"),
            kv("Python", platform.python_version()),
            kv("System", platform.system()),
            kv("Routes", routes),
            kv("Native screens", len(_PAGES)),
            kv("Process", os.getpid()),
            title="HOM3OS",
        ),
        button("Refresh", go="/ui/status", s="primary"),
        refresh=10,
    )


async def _build(name, req):
    try:
        landing = [n for n in _ORDER if _PAGES[n]["home"]]
        if name == "" and landing:
            name = landing[0]
            req["name"] = name
            req["path"] = "/ui/" + name  # so its nav chip shows as selected
        if name == "":
            fn = _index
        elif name in _PAGES:
            fn = _PAGES[name]["fn"]
            _GROUP.set(_PAGES[name]["group"])
        elif name == "status":
            fn = _status
        elif name == "mesh":
            fn = _mesh
        else:
            return screen("Not found", card(text(f"No screen named '{name}'.", "warn")), button("Home", go="/ui/"), at=req["path"])
        res = fn(req)
        if inspect.isawaitable(res):
            res = await res
        if not isinstance(res, dict) or res.get("t") != "screen":
            title = _PAGES[name]["title"] if name in _PAGES else "HOM3"
            res = screen(title, *_kids([res]))
        res.setdefault("at", req["path"])
        return res
    except Exception as e:  # show it on the device instead of a blank screen
        tb = traceback.format_exc().strip().splitlines()
        return screen(
            "Error",
            card(text(f"{type(e).__name__}: {e}", "bad"), title=f"/ui/{name}"),
            card(text("\n".join(tb[-12:]), "mono"), title="Traceback"),
            button("Home", go="/ui/"),
            at=req["path"],
        )


def _load_screens():
    """The per-app screens live in hom3os_screens.py next to this file."""
    try:
        import hom3os_screens  # noqa: F401  (registers pages on import)
    except ModuleNotFoundError as e:
        if e.name != "hom3os_screens":
            raise


def mount(target):
    """Add GET/POST /ui/* to the app, ahead of its own routes (so a catch-all
    route or a static mount at / cannot shadow them)."""
    global app
    app = target
    from fastapi import Request
    from fastapi.responses import Response

    async def serve(request, name, method):
        q = dict(request.query_params)
        path = "/ui/" + name + (("?" + str(request.url.query)) if (method == "GET" and request.url.query) else "")
        req = {"method": method, "name": name, "path": path, "query": q, "fields": {}, "data": None, "from": None}
        if method == "POST":
            try:
                body = await request.json()
            except Exception:
                body = {}
            if isinstance(body, dict):
                req["fields"] = body.get("fields") or {}
                req["data"] = body.get("data")
                req["from"] = body.get("from")
        tree = await _build(name, req)
        return Response(json.dumps(tree, ensure_ascii=True, separators=(",", ":")), media_type="application/json")

    async def ui_index(request: Request):
        return await serve(request, "", "GET")

    async def ui_get(name: str, request: Request):
        return await serve(request, name, "GET")

    async def ui_post(name: str, request: Request):
        return await serve(request, name, "POST")

    before = len(app.router.routes)
    app.add_api_route("/ui", ui_index, methods=["GET"], include_in_schema=False)
    app.add_api_route("/ui/", ui_index, methods=["GET"], include_in_schema=False)
    app.add_api_route("/ui/{name}", ui_get, methods=["GET"], include_in_schema=False)
    app.add_api_route("/ui/{name}", ui_post, methods=["POST"], include_in_schema=False)
    added = app.router.routes[before:]
    del app.router.routes[before:]
    app.router.routes[0:0] = added
    _load_screens()
    return app
