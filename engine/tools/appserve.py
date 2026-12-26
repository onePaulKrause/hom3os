#!/usr/bin/env python3
"""The app's own pages on the PC, without running the app.

Every page template of the app's source tree is rendered by Jinja with empty data (a fresh
install's pages), its static files are served from that tree, and each page is answered to the engine
exactly as the board answers it: through the device view module's own build_view, so the
engine gets the page with its stylesheets and scripts the way the board hands them over.
What is not real: the data. A route's own Python never runs; a script's request to the app
gets an empty answer ({}, or no markup where it asks for a fragment), a fragment built in
Python gets its literal markup.

    python3 tools/appserve.py PORT [APPTREE]     (127.0.0.1 only; Ctrl+C to stop)
    python3 tools/appserve.py PORT --own         this repository's test pages only (no app, no Jinja)

The repository's own test pages (server/tests) are served at /__t/NAME in both modes, their pictures that
a route would make at /__made/NAME.
HOM3_APP_FIX=basecss: each page as it would be once the app links its overlay stylesheet
(static/overlay/base.css, which the page layout does not link); the app's tree is not changed.
HOM3_APP_DATA=DIR: answers for the app's routes from DIR, for checks that need a page with data
(a game with a character): GET /api/x/y is answered from DIR/api_x_y.json, POST from
DIR/POST_api_x_y.json, when the file is there.

Only reads the app's tree. Needs Jinja: this PC's own, or the app tree's vendored wheel (read
in place, nothing is installed)."""
import ast
import glob
import json
import mimetypes
import os
import re
import sys
import types
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TEST_PAGES = os.environ.get("HOM3_TEST_PAGES") or os.path.join(ROOT, "server", "tests")
sys.path.insert(0, os.path.join(ROOT, "server"))
sys.path.insert(0, os.path.join(ROOT, "tools"))


def load_jinja(dev):
    """Jinja from this PC, or from the app tree's vendored wheels read as they are."""
    try:
        import jinja2  # noqa: F401
        return jinja2
    except ImportError:
        pass
    for pat in ("vendored-wheels/markupsafe-*.whl", "vendored-wheels/[jJ]inja2-*.whl"):
        for w in sorted(glob.glob(os.path.join(dev, pat)))[:1]:
            sys.path.insert(0, w)
    try:
        import jinja2  # noqa: F401
        return jinja2
    except ImportError:
        return None


def make_blank(jinja2):
    class Blank(jinja2.Undefined):
        """A value the app would have supplied: empty text, an empty list, zero, false."""
        __slots__ = ()

        def __str__(self):
            return ""

        def __iter__(self):
            return iter(())

        def __len__(self):
            return 0

        def __bool__(self):
            return False

        def __call__(self, *a, **k):
            return self

        def __getattr__(self, name):
            if name.startswith("__"):
                raise AttributeError(name)
            return self

        def __getitem__(self, key):
            return self

        def __int__(self):
            return 0

        __index__ = __int__

        def __float__(self):
            return 0.0

        def __round__(self, n=None):
            return 0

        def __eq__(self, other):
            return isinstance(other, jinja2.Undefined)

        def __ne__(self, other):
            return not self.__eq__(other)

        def __hash__(self):
            return 0

        def _cmp(self, other):
            return False

        __lt__ = __le__ = __gt__ = __ge__ = _cmp

        def _num(self, other=None):
            return 0

        __add__ = __radd__ = __sub__ = __rsub__ = __mul__ = __rmul__ = _num
        __truediv__ = __rtruediv__ = __floordiv__ = __rfloordiv__ = __mod__ = __rmod__ = _num
        __neg__ = __pos__ = __abs__ = _num

        def __contains__(self, item):
            return False

        def __format__(self, spec):
            # "{:,.2f}".format(total): the number the app would have had, as zero
            if not spec:
                return ""
            try:
                return format(0.0 if spec[-1:] in "eEfFgG%" else 0, spec)
            except ValueError:
                return ""
    return Blank


ROUTE_RE = re.compile(
    r'^@(?:app|router)\.(get|post)\(\s*"([^"]+)"[^\n]*\n(?:@[^\n]*\n)*(?:async\s+)?def\s+(\w+)\s*\((.*?)(?=^@(?:app|router)\.|^(?:async\s+)?def\s|^class\s|\Z)',
    re.S | re.M)
TPL_RE = re.compile(r'TemplateResponse\(\s*(?:request\s*,\s*)?"([\w/.-]+\.html)"')
FRAG_CALL_RE = re.compile(r"\b(render_\w*fragment|render_fragment)\(\)")


class App(object):
    """What of the app the stand-in reads: its routes' templates, its literal fragments."""

    def __init__(self, dev):
        self.dev = dev
        self.app = os.path.join(dev, "app")
        self.static = os.path.join(self.app, "static")
        self.pages = {}      # exact path -> template name
        self.patterns = []   # (regex, template name) for paths with parameters
        self.fragments = {}  # exact path -> html text
        self.posts = set()
        self.gets = []       # every GET route of the app, as a regex (an address outside them is a 404)
        for py in sorted(glob.glob(os.path.join(self.app, "*.py"))):
            try:
                src = open(py, encoding="utf-8", errors="replace").read()
            except OSError:
                continue
            lits = self._literal_fragments(src)
            for m in ROUTE_RE.finditer(src):
                method, path, _fn, body = m.group(1), m.group(2), m.group(3), m.group(4)
                if method == "post":
                    self.posts.add(path)
                    continue
                self.gets.append(re.compile("^" + re.sub(r"\\\{[^}]*\\\}", "[^/]+", re.escape(path.rstrip("/") or "/")) + "$"))
                t = TPL_RE.search(body)
                f = FRAG_CALL_RE.search(body)
                if t:
                    if "{" in path:
                        rx = "^" + re.sub(r"\\\{[^}]*\\\}", "[^/]+", re.escape(path)) + "$"
                        self.patterns.append((re.compile(rx), t.group(1)))
                    else:
                        self.pages.setdefault(path, t.group(1))
                elif f and f.group(1) in lits and "{" not in path:
                    self.fragments[path] = lits[f.group(1)]

    @staticmethod
    def _literal_fragments(src):
        """Functions named render_*fragment whose answer is one literal string."""
        out = {}
        if "fragment" not in src:
            return out
        try:
            tree = ast.parse(src)
        except SyntaxError:
            return out
        for node in tree.body:
            if isinstance(node, ast.FunctionDef) and node.name.startswith("render_") and node.name.endswith("fragment"):
                rets = [n for n in ast.walk(node) if isinstance(n, ast.Return)]
                if len(rets) == 1 and isinstance(rets[0].value, ast.Constant) and isinstance(rets[0].value.value, str):
                    out[node.name] = rets[0].value.value
        return out

    def template_for(self, path):
        p = path.rstrip("/") or "/"
        if p in self.pages:
            return self.pages[p]
        for rx, name in self.patterns:
            if rx.match(p):
                return name
        return None

    def has_route(self, path):
        p = path.rstrip("/") or "/"
        return any(rx.match(p) for rx in self.gets)

    def page_paths(self):
        """Every address that is a whole page (its template extends the base, or stands alone)."""
        return sorted(self.pages)


class OwnPages(object):
    """No app: only this repository's test pages (their files under server/tests/static)."""
    def __init__(self):
        self.dev = None; self.app = None; self.static = os.path.join(TEST_PAGES, "static")
        self.pages = {}; self.patterns = []; self.fragments = {}; self.posts = set(); self.gets = []
    def template_for(self, path): return None
    def has_route(self, path): return False
    def page_paths(self): return []


class Req(object):
    """The request a template's context carries, as far as templates and the module read it."""

    def __init__(self, path, headers, blank):
        self.headers = dict((k.lower(), v) for k, v in headers.items())
        self.client = types.SimpleNamespace(host="127.0.0.1", port=0)
        self.url = types.SimpleNamespace(path=path, query="", scheme="http", hostname="127.0.0.1")
        self.query_params = {}
        self.cookies = {}
        self.path_params = {}
        self.scope = {"type": "http", "path": path, "headers": [(k.lower().encode(), v.encode()) for k, v in headers.items()],
                      "client": ("127.0.0.1", 0)}
        self._blank = blank

    def __getattr__(self, name):
        if name.startswith("__"):
            raise AttributeError(name)
        return self._blank()


def make_handler(app, env, v, blank):
    templates = types.SimpleNamespace(env=env)
    mount = types.SimpleNamespace(path="/static", app=types.SimpleNamespace(directory=app.static, all_directories=[app.static]))
    v.STATE["app"] = types.SimpleNamespace(routes=[mount])
    dirs = [("/static", app.static)]

    fixes = set((os.environ.get("HOM3_APP_FIX") or "").replace(",", " ").split())
    data_dir = os.environ.get("HOM3_APP_DATA") or ""

    def canned(method, path):
        """The answer a check put in HOM3_APP_DATA for this route, or None."""
        if not data_dir:
            return None
        name = ("POST_" if method == "POST" else "") + path.strip("/").replace("/", "_") + ".json"
        f = os.path.join(data_dir, name)
        if os.path.isfile(f):
            return open(f, "rb").read()
        return None

    def render(name, path, headers, theme):
        ctx = {"request": Req(path, headers, blank), "ui_theme": theme}
        html = env.get_template(name).render(**ctx)
        if "basecss" in fixes and "/static/overlay/base.css" not in html:
            k = html.lower().find("</head>")
            if k >= 0:
                html = html[:k] + '<link rel="stylesheet" href="/static/overlay/base.css">' + html[k:]
        return ctx, html

    class H(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def send(self, code, body, ctype="application/json"):
            data = body if isinstance(body, bytes) else (body.encode("utf-8") if isinstance(body, str) else json.dumps(body).encode())
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            u = urlsplit(self.path)
            q = parse_qs(u.query)
            theme = (q.get("__theme") or [os.environ.get("HOM3_THEME") or "cyber"])[0]
            path = u.path
            # the page's address as the app's view module gives it (with its query: a page's
            # scripts read location.search), less the harness's own parameters
            kept = "&".join(p for p in u.query.split("&") if p and not p.startswith("__theme=") and p != "__page" and not p.startswith("__page="))
            at = path + ("?" + kept if kept else "")
            if path.startswith("/static/"):
                p = os.path.normpath(os.path.join(app.static, path[len("/static/"):]))
                if not p.startswith(app.static) or not os.path.isfile(p):
                    return self.send(404, {"detail": "Not Found"})
                ct = mimetypes.guess_type(p)[0] or "application/octet-stream"
                return self.send(200, open(p, "rb").read(), ct)
            name = app.template_for(path)
            if name:
                try:
                    ctx, html = render(name, path, dict(self.headers.items()), theme)
                except Exception as e:  # noqa: BLE001
                    sys.stderr.write("appserve: %s (%s) did not render: %s: %s\n" % (path, name, type(e).__name__, e))
                    return self.send(500, {"detail": "template did not render: %s" % e})
                if self.headers.get("X-HOM3-View") == "1":
                    v.set_panel(self.headers.get("X-HOM3-Panel"))
                    force = os.environ.get("HOM3_APP_PAGES") == "all" or "__page" in q
                    try:
                        if force:  # every page as the page itself, the home screen too
                            tree = v.html_view(html, v._title(name, ctx), dirs)
                            tree = v.page_tree(tree, html, dirs) if tree is not None else None
                            if tree is None:
                                tree = v._n("screen", "HOM3", [])
                            tree["tpl"] = name
                            tree.setdefault("at", at)
                            tree.setdefault("theme", theme)
                        else:
                            tree = v.build_view(templates, name, ctx, at, html)
                    except Exception as e:  # noqa: BLE001
                        sys.stderr.write("appserve: %s (%s): the view module failed: %s: %s\n" % (path, name, type(e).__name__, e))
                        return self.send(500, {"detail": "view failed: %s" % e})
                    return self.send(200, json.dumps(tree, separators=(",", ":")))
                return self.send(200, html, "text/html; charset=utf-8")
            if path in app.fragments:
                return self.send(200, app.fragments[path], "text/html; charset=utf-8")
            if path == "/__pages":
                return self.send(200, {"pages": app.page_paths(), "fragments": sorted(app.fragments)})
            if path.startswith("/__t/"):  # one of the repository's test pages, handed over as a page of the app would be
                f = os.path.normpath(os.path.join(TEST_PAGES, path[len("/__t/"):]))
                if not f.startswith(TEST_PAGES) or not os.path.isfile(f):
                    return self.send(404, {"detail": "Not Found"})
                html = open(f, encoding="utf-8").read()
                if self.headers.get("X-HOM3-View") != "1":
                    return self.send(200, html, "text/html; charset=utf-8")
                v.set_panel(self.headers.get("X-HOM3-Panel"))
                tree = v.html_view(html, "Test", dirs)
                tree = v.page_tree(tree, html, dirs) if tree is not None else v._n("screen", "HOM3", [])
                tree.setdefault("at", at)
                return self.send(200, json.dumps(tree, separators=(",", ":")))
            if path.startswith("/__made/"):  # a picture as a route of the app makes one: no file of its static folder
                f = os.path.join(TEST_PAGES, os.path.basename(path))
                if not f.endswith(".png") or not os.path.isfile(f):
                    return self.send(404, {"detail": "Not Found"})
                return self.send(200, open(f, "rb").read(), "image/png")
            got = canned("GET", path)
            if got is not None:
                return self.send(200, got)
            if app.has_route(path) or path.startswith("/ui/"):
                # a route of the app whose Python does not run here: an empty answer (no markup
                # where the page asks for a fragment)
                if "fragment" in path or "partial" in path:
                    return self.send(200, "", "text/html; charset=utf-8")
                return self.send(200, {})
            return self.send(404, {"detail": "Not Found"})

        def do_POST(self):
            n = int(self.headers.get("Content-Length") or 0)
            if n:
                self.rfile.read(n)
            got = canned("POST", urlsplit(self.path).path)
            if got is not None:
                return self.send(200, got)
            return self.send(200, {"ok": True})

    return H


def build(dev):
    """(App, Jinja environment, the view module, the blank value) for an app source tree, or a reason."""
    jinja2 = load_jinja(dev)
    if jinja2 is None:
        return None, "Jinja is not on this PC and the app's tree has no vendored wheel of it"
    import hom3os_screens as v
    v.SAY_UNMAPPED = False
    blank = make_blank(jinja2)
    app = App(dev)
    env = jinja2.Environment(loader=jinja2.FileSystemLoader(os.path.join(app.app, "templates")),
                             autoescape=jinja2.select_autoescape(["html", "xml"]), undefined=blank)
    # filters the app registers at start: unknown here, so they pass their value through
    known = set(env.filters)
    for f in glob.glob(os.path.join(app.app, "templates", "**", "*.html"), recursive=True):
        try:
            for m in re.finditer(r"\|\s*([a-zA-Z_]\w*)", open(f, encoding="utf-8", errors="replace").read()):
                if m.group(1) not in known:
                    known.add(m.group(1))
                    env.filters[m.group(1)] = lambda value, *a, **k: value
        except OSError:
            pass
    env.filters["tojson"] = lambda value, *a, **k: jinja2.utils.htmlsafe_json_dumps(None if isinstance(value, jinja2.Undefined) else value)
    return (app, env, v, blank), None


def serve(port, dev=None, own=False):
    """(server, what it serves) or (None, why not). own: this repository's test pages only. port 0: any free port."""
    if own:
        import hom3os_screens as v
        v.SAY_UNMAPPED = False
        app, env, blank = OwnPages(), None, None
        what = "the test pages from %s" % TEST_PAGES
    else:
        from templates_check import find_devtree
        dev = dev or os.environ.get("HOM3_DEVTREE") or find_devtree()
        if not dev or not os.path.isdir(os.path.join(dev, "app", "templates")):
            return None, "the app's source tree was not found (set HOM3_DEVTREE=/path/to/it)"
        got, why = build(dev)
        if got is None:
            return None, why
        app, env, v, blank = got
        what = "%d pages, %d literal fragments from %s" % (len(app.pages), len(app.fragments), dev)
    srv = ThreadingHTTPServer(("127.0.0.1", port), make_handler(app, env, v, blank))
    srv.app = app
    return srv, what


def main(argv):
    if not argv:
        print(__doc__)
        return 2
    port = int(argv[0])
    own = len(argv) > 1 and argv[1] == "--own"
    srv, what = serve(port, None if own or len(argv) < 2 else argv[1], own)
    if srv is None:
        print("appserve: " + what)
        return 1
    print("appserve: %s on 127.0.0.1:%d" % (what, srv.server_address[1]))
    sys.stdout.flush()
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
