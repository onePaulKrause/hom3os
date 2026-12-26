"""HOM3OS native views.

The app's own pages, as data for the native front end. Nothing in the app
changes: this file rides in the device image (imported by hom3os_ui.mount
through hom3os_shell) and never in the app's own source tree.

How it works
  A page route of the app, requested from loopback with the header
  `X-HOM3-View: 1`, answers with a view tree (JSON) instead of HTML. The route
  itself runs exactly as it does for the browser: its room and PIN gates, its
  redirects (the door) and its data loading are the app's own. Only the last
  step changes: instead of Jinja rendering the template, the template's
  context goes to a builder.

  Builders   @view("name.html") functions turn a page's context into a tree in
             the hom3os_ui vocabulary (the same one the kernel's DESK draws).
  Auto view  a page with no builder yet still gets a native screen: only the
             context values its template actually uses (Jinja's own parser
             lists them, through extends and includes), secrets dropped,
             lists of records as tables. Read-only.
  The door   the app's Office unlock, natively: a PIN field the client posts
             to the app's own unlock endpoint itself, so the session cookie
             lands in the client and nowhere else.
  Regions    parts the web page refreshes (HTMX hx-get + "every Ns") are listed
             with the tree; the native client refreshes them on its own.

Safety
  - Views answer loopback clients only, and only with the header.
  - The route's gates run first; a view never shows more than its page shows.
  - Import never raises: if anything is missing, the hook stays off and
    GET /ui/views says why. The app keeps serving HTML either way.

Contract check (PC, code only, no app run):
  python3 hom3os_screens.py --check APP_SOURCE_TREE [--out REPORT.md]
"""

import hashlib
import html as html_lib
import json
import math
import os
import re
import sys
import time
import traceback

VERSION = "native views"
try:
    BUILD = hashlib.sha256(open(__file__, "rb").read()).hexdigest()[:12]
except Exception:
    BUILD = "?"
VIEW_HEADER = "x-hom3-view"
LOOPBACK = ("127.0.0.1", "::1", "localhost")
MAX_LIST = 200
MAX_ROWS = 50
MAX_KEYS = 60
MAX_STR = 500
MAX_DEPTH = 4

SECRET_NAME = re.compile(
    r"(^|_)(pin|pins|password|passwd|passphrase|secret|secrets|token|tokens|seed|mnemonic|salt|"
    r"cookie|cookies|private|privkey|apikey|vdk|xprv|wif|nonce|otp|totp|cvv)(_|$)", re.I)
SECRET_KEY_SUFFIX = re.compile(r"(^|_)(key|keys)$", re.I)  # *_key holding a value; *_key booleans stay
HIDE_ALWAYS = {"request", "self", "app", "templates", "env", "db", "conn", "session"}
DOOR_TEMPLATE = re.compile(r"(^|/)(room_?unlock|unlock|door|login|lock(screen)?|room_?gate)[\w-]*\.html?$", re.I)
EVERY = re.compile(r"every\s+(\d+(?:\.\d+)?)\s*(ms|s|m)\b", re.I)

STATE = {
    "installed": False, "error": "", "starlette": "", "jinja": "", "since": time.time(),
    "views": 0, "errors": 0, "recent": [], "templates": set(),
}
_BUILDERS = {}       # template name -> fn(ctx, req) -> tree
_VARS_CACHE = {}     # template name -> set of variable names (whole page)
_REGIONS_CACHE = {}  # template name -> [{"go": path, "every": seconds}]


# ------------------------------------------------------------------ vocabulary
def _n(t, x=None, kids=None, **kw):
    d = {"t": t}
    if x is not None:
        d["x"] = x if isinstance(x, str) else _fmt(x)
    if kids:
        d["c"] = [k for k in kids if k]
    for k, v in kw.items():
        if v is not None:
            d[k] = v
    return d


def view(*names):
    """Register a builder for one or more templates: fn(ctx, req) -> tree."""
    def deco(fn):
        for name in names:
            _BUILDERS[name] = fn
        return fn
    return deco


# ------------------------------------------------------------------ values
def _label(k):
    s = str(k).replace("_", " ").replace("-", " ").strip()
    return s[:1].upper() + s[1:] if s else str(k)


STATUS_SUFFIX = re.compile(
    r"_(set|enabled|disabled|required|count|counts|attempts|tries|len|length|ok|valid|provisioned|"
    r"present|exists|known|configured|locked|unlocked|age|ttl|expires|expiry|used|total)$", re.I)


def _hidden(k, v):
    """Never leaves the server: internals, and anything named like a secret. A status about a
    secret (pin_set, tokens_used, key_count) may show, but only as a flag or a number."""
    k = str(k)
    if k in HIDE_ALWAYS or k.startswith("_"):
        return True
    if SECRET_NAME.search(k) or SECRET_KEY_SUFFIX.search(k):
        if STATUS_SUFFIX.search(k) and isinstance(v, (bool, int, float)):
            return False
        return True
    return False


def _fmt(v):
    if v is None:
        return ""
    if isinstance(v, bool):
        return "yes" if v else "no"
    if isinstance(v, float):
        return "{:,.2f}".format(v)
    if isinstance(v, int):
        return "{:,}".format(v)
    s = v if isinstance(v, str) else str(v)
    return s if len(s) <= MAX_STR else s[:MAX_STR] + "\u2026"


def _plain(v, depth=0):
    """Context value -> JSON-safe data. Secrets by name are dropped on the way."""
    if v is None or isinstance(v, (bool, int, float)):
        return v
    if isinstance(v, str):
        return v if len(v) <= MAX_STR else v[:MAX_STR] + "\u2026"
    if isinstance(v, (bytes, bytearray, memoryview)):
        return "(binary, {} bytes)".format(len(v))
    if depth >= MAX_DEPTH:
        return _fmt(v)[:120]
    if hasattr(v, "isoformat") and callable(getattr(v, "isoformat")):
        try:
            return v.isoformat()
        except Exception:
            return str(v)
    if type(v).__name__ == "Decimal":
        return float(v)
    if isinstance(v, dict):
        out = {}
        for k, x in list(v.items())[:MAX_KEYS]:
            if _hidden(k, x):
                continue
            out[str(k)] = _plain(x, depth + 1)
        return out
    if isinstance(v, (list, tuple, set, frozenset)):
        items = list(v)[:MAX_LIST]
        return [_plain(x, depth + 1) for x in items]
    for attr in ("model_dump", "dict", "_asdict"):  # pydantic, namedtuple
        fn = getattr(v, attr, None)
        if callable(fn):
            try:
                d = fn()
                if isinstance(d, dict):
                    return _plain(d, depth)
            except Exception:
                pass
    if hasattr(v, "__dataclass_fields__"):
        try:
            import dataclasses
            return _plain(dataclasses.asdict(v), depth)
        except Exception:
            pass
    if hasattr(v, "keys") and hasattr(v, "__getitem__"):  # sqlite3.Row and friends
        try:
            return _plain({k: v[k] for k in v.keys()}, depth)
        except Exception:
            pass
    d = getattr(v, "__dict__", None)
    if isinstance(d, dict):
        return _plain({k: x for k, x in d.items() if not k.startswith("_") and not callable(x)}, depth)
    return _fmt(v)[:200]


# ------------------------------------------------------------------ templates
REF_RE = re.compile(r"{%-?\s*(?:extends|include|import|from)\s+[\"']([^\"']+)[\"']")


def _template_vars(env, name, depth=0, seen=None):
    """Every variable the whole page uses: the template, its parents and includes."""
    if depth == 0 and name in _VARS_CACHE:
        return _VARS_CACHE[name]
    seen = set() if seen is None else seen
    seen.add(name)
    names = set()
    try:
        src = env.loader.get_source(env, name)[0]
    except Exception:
        src = None
    if src is not None:
        refs = []
        try:
            from jinja2 import meta
            ast = env.parse(src)
            names = set(meta.find_undeclared_variables(ast))
            refs = [r for r in meta.find_referenced_templates(ast) if r]
        except Exception:
            names = regex_template_vars(src)
            refs = REF_RE.findall(src)
        for ref in refs:
            if ref not in seen and depth < 8:
                names |= _template_vars(env, ref, depth + 1, seen)
    if depth == 0:
        _VARS_CACHE[name] = names
    return names


def _template_regions(env, name, depth=0, seen=None):
    if depth == 0 and name in _REGIONS_CACHE:
        return _REGIONS_CACHE[name]
    seen = set() if seen is None else seen
    seen.add(name)
    out = []
    try:
        src = env.loader.get_source(env, name)[0]
        out = regions_in_source(src)
        for ref in REF_RE.findall(src):
            if ref not in seen and depth < 8:
                out += _template_regions(env, ref, depth + 1, seen)
    except Exception:
        pass
    if depth == 0:
        uniq, keys = [], set()
        for r in out:
            key = (r["go"], r["every"])
            if key not in keys:
                keys.add(key)
                uniq.append(r)
        out = uniq
        _REGIONS_CACHE[name] = out
    return out


TAG_RE = re.compile(r"<[a-zA-Z][^>]*\bhx-get\s*=\s*[\"']([^\"']+)[\"'][^>]*>", re.S)


def regions_in_source(src):
    """Elements that poll: hx-get + hx-trigger with 'every Ns' (static paths only)."""
    out = []
    for m in TAG_RE.finditer(src):
        tag, path = m.group(0), m.group(1).strip()
        if "{{" in path or "{%" in path or not path.startswith("/"):
            continue
        trig = re.search(r"\bhx-trigger\s*=\s*[\"']([^\"']+)[\"']", tag)
        if not trig:
            continue
        ev = EVERY.search(trig.group(1))
        if not ev:
            continue
        n, unit = float(ev.group(1)), ev.group(2).lower()
        secs = n / 1000.0 if unit == "ms" else (n * 60 if unit == "m" else n)
        rid = re.search(r"\bid\s*=\s*[\"']([^\"'{}]+)[\"']", tag)
        out.append({"go": path, "every": secs, "id": rid.group(1) if rid else None})
    return out


JINJA_WORDS = {
    "if", "else", "elif", "endif", "for", "endfor", "in", "not", "and", "or", "is", "set", "endset",
    "block", "endblock", "extends", "include", "import", "from", "as", "with", "without", "context",
    "macro", "endmacro", "call", "endcall", "filter", "endfilter", "raw", "endraw", "true", "false",
    "none", "True", "False", "None", "loop", "super", "self", "caller", "varargs", "kwargs", "range",
    "lipsum", "dict", "cycler", "joiner", "namespace", "defined", "undefined", "recursive", "ignore",
    "missing", "autoescape", "endautoescape", "do", "continue", "break", "trans", "endtrans", "pluralize",
}


def regex_template_vars(src):
    """Approximate Jinja variable use without jinja2 (contract check fallback)."""
    names, local = set(), set()
    for m in re.finditer(r"{%-?\s*for\s+([\w\s,()]+?)\s+in\b", src):
        local |= set(re.findall(r"[A-Za-z_]\w*", m.group(1)))
    for m in re.finditer(r"{%-?\s*set\s+([A-Za-z_]\w*)", src):
        local.add(m.group(1))
    for m in re.finditer(r"{%-?\s*macro\s+\w+\s*\(([^)]*)\)", src):
        local |= set(re.findall(r"([A-Za-z_]\w*)\s*(?:=|,|$)", m.group(1)))
    for m in re.finditer(r"{{(.*?)}}|{%(.*?)%}", src, re.S):
        expr = m.group(1) if m.group(1) is not None else m.group(2)
        expr = re.sub(r"\"[^\"]*\"|'[^']*'", " ", expr)
        expr = re.sub(r"\|\s*[A-Za-z_]\w*", " ", expr)      # filters
        expr = re.sub(r"\bis\s+(?:not\s+)?[A-Za-z_]\w*", " ", expr)  # tests
        for tok in re.finditer(r"(?<![\w.])([A-Za-z_]\w*)", expr):
            w = tok.group(1)
            nxt = expr[tok.end():tok.end() + 1]
            if w in JINJA_WORDS or w in local or nxt == "=":
                continue
            names.add(w)
    return names


# ------------------------------------------------------------------ views
def _title(name, ctx):
    for k in ("page_title", "title", "heading"):
        v = ctx.get(k)
        if isinstance(v, str) and v.strip() and not _hidden(k, v):
            return v.strip()[:60]
    base = os.path.basename(name).rsplit(".", 1)[0].strip("_")
    return _label(base) if base else "HOM3"


def _is_scalar(v):
    return v is None or isinstance(v, (str, int, float, bool))


def _table_from_records(rows, title):
    cols = []
    for r in rows[:20]:
        for k, v in r.items():
            if k not in cols and _is_scalar(v):
                cols.append(k)
    cols = cols[:6]
    if not cols:
        return _n("card", title, [_n("text", "{} entries".format(len(rows)), s="muted")])
    trs = [_n("tr", None, [_n("text", _label(c)) for c in cols], s="head")]
    for r in rows[:MAX_ROWS]:
        trs.append(_n("tr", None, [_n("text", _fmt(r.get(c))) for c in cols]))
    kids = [_n("table", None, trs)]
    if len(rows) > MAX_ROWS:
        kids.append(_n("text", "{} more".format(len(rows) - MAX_ROWS), s="muted"))
    return _n("card", title, kids)


def _block(k, v):
    title = _label(k)
    if isinstance(v, dict):
        kvs = [_n("kv", _label(a), r=_fmt(b)) for a, b in v.items() if _is_scalar(b)]
        kids = list(kvs)
        for a, b in v.items():
            if isinstance(b, list) and b and all(isinstance(x, dict) for x in b[:20]):
                kids.append(_table_from_records(b, _label(a)))
            elif isinstance(b, list) and b:
                kids.append(_n("kv", _label(a), r="{} items".format(len(b))))
        return _n("card", title, kids or [_n("text", "empty", s="muted")])
    if isinstance(v, list):
        if not v:
            return _n("card", title, [_n("text", "none yet", s="muted")])
        if all(isinstance(x, dict) for x in v[:20]):
            return _table_from_records([x for x in v if isinstance(x, dict)], title)
        items = [_n("item", _fmt(x)) for x in v[:MAX_ROWS]]
        return _n("card", title, [_n("list", None, items)])
    return None


def auto_view(name, ctx, used):
    fields = {}
    for k in sorted(ctx):
        v = ctx[k]
        if k not in used or _hidden(k, v):
            continue
        fields[k] = _plain(v)
    scal = [(k, v) for k, v in fields.items() if _is_scalar(v)]
    kids = []
    if scal:
        kids.append(_n("card", "Overview", [_n("kv", _label(k), r=_fmt(v)) for k, v in scal]))
    for k, v in fields.items():
        b = _block(k, v)
        if b:
            kids.append(b)
    if not kids:
        kids.append(_n("card", None, [_n("text", "Nothing to show on this page yet.", s="muted")]))
    return _n("screen", _title(name, ctx), kids, auto=True)


THEMES = ("cyber", "corporate", "nautical", "gamer", "celestial")
THEME_KEYS = ("ui_theme", "current_theme", "theme")


def theme_name(ctx):
    """The app's theme for this page (ui_theme in _base.html), as one of the five names."""
    for k in THEME_KEYS:
        v = ctx.get(k)
        if isinstance(v, str):
            low = v.strip().lower()
            for t in THEMES:
                if t in low:
                    return t
    return None


FETCH_RE = re.compile(r"""fetch\(\s*[`'"](/[^`'"\s?#]+)""")
_DOOR_EP = {}


def door_endpoint(src):
    """Where the app's own door posts the PIN: (path, field, encoding), read from its script."""
    urls = [u for u in FETCH_RE.findall(src or "") if "${" not in u and "{{" not in u]
    path = None
    for word in ("unlock", "login", "auth"):
        for u in urls:
            if word in u.lower():
                path = u
                break
        if path:
            break
    if not path:
        return None
    i = src.find(path)
    after = src[i:i + 900]
    around = src[max(0, i - 600):i + 900]
    key = re.search(r"JSON\.stringify\(\s*\{\s*([A-Za-z_]\w*)", after)
    if key:
        field, enc = key.group(1), "json"
    elif re.search(r"\bFormData\b|\bURLSearchParams\b|x-www-form-urlencoded", around):
        app = re.search(r"""\.(?:append|set)\(\s*['"](\w+)['"]""", around)
        field, enc = (app.group(1) if app else "pin"), "form"
    else:
        field, enc = "pin", "json"
    return path, field, enc


def door_endpoint_for(env, name):
    if name not in _DOOR_EP:
        try:
            _DOOR_EP[name] = door_endpoint(env.loader.get_source(env, name)[0])
        except Exception:
            _DOOR_EP[name] = None
    return _DOOR_EP[name]


def door_view(name, ctx, req_path, ep=None):
    room = ctx.get("room") if isinstance(ctx.get("room"), str) else None
    m = re.search(r"/room/([\w-]+)", req_path or "")
    room = room or (m.group(1) if m else "office")
    nxt = ctx.get("next") if isinstance(ctx.get("next"), str) else None
    if not nxt:
        q = re.search(r"[?&]next=([^&]+)", req_path or "")
        nxt = q.group(1) if q else "/"
    if not nxt.startswith("/") or nxt.startswith("//"):
        nxt = "/"  # never leave the app
    title = _title(name, ctx) if ctx.get("title") else "HOM3"
    path, field, enc = ep if ep else ("/api/room/{}/unlock".format(room), "pin", "json")
    pin = _n("field", "PIN", n="pin", s="secret", ph="PIN", api=path, json={field: "$pin"}, next=nxt,
             enc=enc if enc == "form" else None)
    return _n("screen", title, [
        _n("card", _label(room), [_n("text", "Enter your PIN to open HOM3.", s="sub"), pin]),
    ], door=room)



# ------------------------------------------------------------------ the page itself, natively
# For pages without a hand-built screen, the app's own route renders its HTML exactly as for
# the browser; that HTML is turned into native controls: headings, text, links, lists, tables,
# forms (fields, checkboxes, selects, hidden values, submit), HTMX buttons. Scripts never run:
# a control that only works through JavaScript is shown dimmed. Site chrome (nav, header,
# footer, overlays, modals) is left out; the native client has its own Pages list.

from html.parser import HTMLParser as _HP

VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"}
DROP = {"script", "style", "template", "noscript", "svg", "canvas", "iframe", "object", "embed", "audio",
        "video", "head", "title", "meta", "link", "math"}
CHROME_TAGS = {"nav", "header", "footer", "dialog"}
CHROME_RE = re.compile(r"(^|[\s_-])(nav|navbar|topbar|ticker|sidebar|overlay|modal|toast|drawer|kbd|keyboard|"
                       r"hom3kbd|launch|screensaver|backdrop|tooltip|dropdown-menu)([\s_-]|$)", re.I)
HIDDEN_RE = re.compile(r"display\s*:\s*none|visibility\s*:\s*hidden", re.I)
AUTO_CLOSE = {"p": {"p", "div", "ul", "ol", "table", "form", "h1", "h2", "h3", "h4", "h5", "h6", "section"},
              "li": {"li"}, "option": {"option"}, "tr": {"tr", "tbody", "thead", "tfoot"},
              "td": {"td", "th", "tr", "tbody", "thead", "tfoot"}, "th": {"td", "th", "tr", "tbody", "thead", "tfoot"},
              "tbody": {"tbody", "thead", "tfoot"}, "thead": {"tbody", "thead", "tfoot"}, "tfoot": {"tbody", "thead", "tfoot"},
              "dt": {"dt", "dd"}, "dd": {"dt", "dd"}}
MAX_NODES = 400
MAX_DEPTH = 40  # nesting the converter follows; deeper markup becomes plain text
MAX_HTML_BYTES = 2 * 1024 * 1024
MAX_IMAGES = 12
INLINE = {"span", "strong", "b", "em", "i", "small", "u", "s", "sup", "sub", "code", "kbd", "abbr", "time", "mark",
          "cite", "q", "var", "samp", "br", "wbr", "font", "big", "tt", "bdi", "bdo", "data", "dfn", "ins", "del"}
TEXT_INPUTS = {"text", "password", "number", "email", "search", "tel", "url", "date", "time",
               "datetime-local", "month", "week", "color", ""}


class _El(object):
    __slots__ = ("tag", "a", "kids", "up")

    def __init__(self, tag, attrs, up):
        self.tag, self.a, self.kids, self.up = tag, attrs, [], up


class _Tree(_HP):
    def __init__(self):
        _HP.__init__(self, convert_charrefs=True)
        self.root = _El("root", {}, None)
        self.cur = self.root
        self.scripts = []
        self.script_srcs = []  # <script src> of the page, in order

    def handle_starttag(self, tag, attrs):
        tag = tag.lower()
        if tag == "script":
            src = dict((k.lower(), v) for k, v in attrs if k).get("src")
            if src and len(self.script_srcs) < 32:
                self.script_srcs.append(src)
        # an element whose end tag may be left out ends where the next one starts, and so on up
        # (a row ends a cell and the row before it: <tr><td>a<tr><td>b)
        closes = AUTO_CLOSE.get(self.cur.tag)
        while closes and tag in closes and self.cur is not self.root:
            self.cur = self.cur.up or self.root
            closes = AUTO_CLOSE.get(self.cur.tag)
        a = {}
        for k, v in attrs:
            a[(k or "").lower()] = v if v is not None else ""
        el = _El(tag, a, self.cur)
        self.cur.kids.append(el)
        if tag not in VOID:
            self.cur = el

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag.lower() not in VOID and self.cur.tag == tag.lower():
            self.cur = self.cur.up or self.root

    def handle_endtag(self, tag):
        tag = tag.lower()
        n = self.cur
        while n is not None and n.tag != tag:
            n = n.up
        if n is not None and n.up is not None:
            self.cur = n.up

    def handle_data(self, data):
        self.cur.kids.append(data)
        if self.cur.tag == "script" and not self.cur.a.get("src"):
            self.scripts.append(data)


def _text(el):
    """The visible words of an element (iterative: any nesting depth, any stack)."""
    out = []
    stack = [iter(el.kids)]
    while stack:
        try:
            k = next(stack[-1])
        except StopIteration:
            stack.pop()
            continue
        if isinstance(k, str):
            out.append(k)
        elif k.tag not in DROP and not _hidden_el(k):
            if k.tag == "br":
                out.append(" ")
            stack.append(iter(k.kids))
    t = re.sub(r"\s+", " ", "".join(out)).strip()
    return t if len(t) <= MAX_STR else t[:MAX_STR] + "\u2026"


def _label_text(el):
    """A <label>'s own words, without the controls (and their options) inside it."""
    out = []

    def walk(n):
        for k in n.kids:
            if isinstance(k, str):
                out.append(k)
            elif k.tag not in DROP and k.tag not in ("input", "select", "textarea", "option", "button") and not _hidden_el(k):
                walk(k)
    walk(el)
    return re.sub(r"\s+", " ", "".join(out)).strip()[:MAX_STR]


def _walk_nodes(tree):
    """Every node of a view tree, depth first (for checks)."""
    out, stack = [], [tree]
    while stack:
        n = stack.pop()
        if isinstance(n, dict):
            out.append(n)
            stack.extend(reversed(n.get("c") or []))
    return out


def _where():
    """' at line N in func' for the exception being handled."""
    try:
        import traceback
        fr = traceback.extract_tb(sys.exc_info()[2])[-1]
        return " at line %d in %s" % (fr.lineno, fr.name)
    except Exception:
        return ""


def _log(msg):
    try:
        sys.stderr.write("hom3os_screens: %s\n" % msg)
    except Exception:
        pass


def _hidden_el(el):
    a = el.a
    if "hidden" in a or a.get("aria-hidden") == "true" or HIDDEN_RE.search(a.get("style", "")):
        return True
    cls = " " + a.get("class", "") + " "
    return " hidden " in cls or " d-none " in cls or (el.tag == "input" and a.get("type", "").lower() == "hidden" and False)


def _chrome(el):
    if el.tag in CHROME_TAGS:
        return True
    return bool(CHROME_RE.search(el.a.get("id", "")) or CHROME_RE.search(el.a.get("class", "")))


def _local(href):
    href = (href or "").strip()
    if href.startswith("/") and not href.startswith("//"):
        return href
    return None


class _Conv(object):
    def __init__(self, scripts=None, styler=None):
        self.scripts = [sc for sc in (scripts or []) if len(sc) <= MAX_SCRIPT_BYTES][:MAX_SCRIPTS]
        self.hx_targets = set()
        self.t0 = time.time()
        self.styler = styler
        self.body_fg = None
        self.nodes = 0
        self.forms = 0
        self.title = None
        self.radios = set()
        self.images = 0
        self.depth = 0
        self.form_sends = {}
        self.failed = None
        self.over = False
        self.root = None
        self.avail = [content_w()]  # the width the current content lays out in (cells and cards narrow it)

    def sty(self, el, kind, base=None):
        if self.styler is None or self.styler.over_budget:
            return None
        st = self.styler.node_style(el, kind, base)
        if st and kind != "screen" and st.get("fg") and st.get("fg") == self.body_fg:
            del st["fg"]  # the screen's own text colour already
        return st or None

    def svg_node(self, k):
        """An inline <svg> as an icon node: its own markup, its size in CSS px (attributes, else
        the viewBox's shape at 24 px tall), its CSS colour for currentColor. None for an svg with
        nothing drawable (a sprite reference by <use>), past MAX_SVGS, or too large."""
        if getattr(self, "svgs", 0) >= MAX_SVGS:
            return None
        if not any(n.tag in SVG_DRAWN for n in _walk(k)):
            return None
        buf = []
        _ser(_Wrap(k), buf)
        markup = "".join(buf)
        if len(markup) > MAX_SVG_BYTES:
            return None
        w, h = _num(k.a.get("width")), _num(k.a.get("height"))
        vb = [x for x in re.split(r"[\s,]+", (k.a.get("viewBox") or k.a.get("viewbox") or "").strip()) if x]
        try:
            vw, vh = (float(vb[2]), float(vb[3])) if len(vb) == 4 else (24.0, 24.0)
        except ValueError:
            vw, vh = 24.0, 24.0
        if not h and not w:
            h = 24
            w = int(round(24 * vw / vh)) if vh > 0 else 24
        elif not h:
            h = int(round(w * vh / vw)) if vw > 0 else w
        elif not w:
            w = int(round(h * vw / vh)) if vh > 0 else h
        w, h = max(4, min(int(w), 400)), max(4, min(int(h), 400))
        self.svgs = getattr(self, "svgs", 0) + 1
        node = _n("svg", None, src=markup, w=w, h=h)
        try:
            col = self.styler.style(k).get("color")
            if col:
                node["c"] = _hex(col)
        except Exception:  # noqa: BLE001
            pass
        return node

    def css_hidden(self, el):
        if self.styler is None or self.styler.over_budget:
            return False
        try:
            st = self.styler.style(el)
            return bool(st.get("hidden")) or bool(st.get("fixed"))
        except Exception:
            return False

    def styled(self, node, el, kind, base=None):
        st = self.sty(el, kind, base)
        if st and isinstance(node, dict):
            node["st"] = st
        if isinstance(node, dict) and kind in ("text", "button", "item") and isinstance(node.get("x"), str) \
                and self.styler is not None and not self.styler.over_budget:
            try:
                tt = self.styler.style(el).get("text-transform")
            except Exception:
                tt = None
            if tt == "uppercase":
                node["x"] = node["x"].upper()
            elif tt == "lowercase":
                node["x"] = node["x"].lower()
            elif tt == "capitalize":
                node["x"] = " ".join(w[:1].upper() + w[1:] for w in node["x"].split(" "))
        return node

    def in_text(self, run, kids, ki):
        """A link stands inside a sentence when words come right before or right after it."""
        if any(t.strip() for t, _e, _h in run):
            return True
        nxt = kids[ki + 1] if ki + 1 < len(kids) else None
        return isinstance(nxt, str) and bool(nxt.strip())

    def inline_segments(self, k, href):
        """(text, styling element, link) for an inline subtree, in order (iterative)."""
        out = []
        stack = [(iter(k.kids), k, href)]
        while stack:
            it, sel, h = stack[-1]
            try:
                c = next(it)
            except StopIteration:
                stack.pop()
                continue
            if isinstance(c, str):
                out.append((c, sel, h))
            elif c.tag not in DROP and not _hidden_el(c) and not self.css_hidden(c):
                if c.tag == "br":
                    out.append((" ", sel, h))
                    continue
                h2 = h or (_local(c.a.get("href")) if c.tag == "a" else None)
                stack.append((iter(c.kids), c, h2))
        return out

    def make_runs(self, segs, el):
        """Styled runs of a paragraph, only where a run differs (style or link); None if plain."""
        base = (self.sty(el, "text", 21) or {}) if self.styler is not None else {}
        items = []
        for t, e, h in segs:
            st = base if e is el else ((self.sty(e, "text", 21) or {}) if self.styler is not None else {})
            d = {}
            for key in ("fg", "fs", "fw"):
                bv, rv = base.get(key), st.get(key)
                if rv == bv:
                    continue
                if rv is None:
                    rv = {"fg": self.body_fg, "fs": 21, "fw": 400}[key]
                if rv is not None:
                    d[key] = rv
            items.append([t, d, h])
        out, at_space = [], True
        for t, d, h in items:
            t2 = re.sub(r"\s+", " ", t)
            if at_space and t2.startswith(" "):
                t2 = t2[1:]
            if not t2:
                continue
            at_space = t2.endswith(" ")
            if out and out[-1][1] == d and out[-1][2] == h:
                out[-1][0] += t2
            else:
                out.append([t2, d, h])
        while out and not out[-1][0].rstrip():
            out.pop()
        if out:
            out[-1][0] = out[-1][0].rstrip()
        if not out or not any(d or h for _t, d, h in out):
            return None
        tt = None
        if self.styler is not None and not self.styler.over_budget:
            try:
                tt = self.styler.style(el).get("text-transform")
            except Exception:
                tt = None
        res = []
        for t, d, h in out:
            if tt == "uppercase":
                t = t.upper()
            elif tt == "lowercase":
                t = t.lower()
            r = {"x": t}
            if d:
                r["st"] = d
            if h:
                r["go"] = h
            res.append(r)
        return res

    def layout(self, el, form_id, form_root):
        """A flex row or a grid with several children, as rows of cells side by side (or None)."""
        if self.styler is None or self.styler.over_budget or el.tag in NO_LAYOUT:
            return None
        try:
            st = self.styler.style(el)
        except Exception:
            return None
        disp = st.get("display", "")
        if disp not in ("flex", "inline-flex", "grid", "inline-grid"):
            return None
        kids = [k for k in el.kids if isinstance(k, _El) and k.tag not in DROP and not _hidden_el(k)
                and not _chrome(k) and not self.css_hidden(k)]
        if len(kids) < 2 or len(kids) > MAX_CELLS:
            return None
        gap = int(round(st["gap"] * css_scale())) if "gap" in st else GAP_DEFAULT
        avail = self.avail[-1]
        if disp.endswith("flex"):
            if st.get("flex-direction", "row").startswith("column"):
                return None
            if len(kids) <= 3:
                per = len(kids)
            else:
                per = 3 if st.get("flex-wrap", "nowrap").startswith("wrap") or len(kids) > 4 else len(kids)
            if per >= 2 and any(k.tag in CONTROL_TAGS or _has_control(k) for k in kids) and avail / per < MIN_CONTROL_CELL:
                return None  # fields, selects and buttons need their width: one under the other
            weights = []
            for k in kids:
                try:
                    g = self.styler.style(k).get("grow", 0.0)
                except Exception:
                    g = 0.0
                weights.append(max(1, int(round(g))) if g else 1)
        else:
            per, weights_cols = grid_columns(st.get("grid"), gap, avail)
            if per is None or per < 2:
                return None
        # cells narrower than their content can live in: fewer per row (one under the other below
        # two). Whole cards (their own headings, forms, grids) need a phone-width column.
        need = MIN_CARD_CELL if any(_cardish(k) for k in kids) else MIN_TEXT_CELL
        while per >= 2 and (avail - gap * (per - 1)) / per < need:
            per -= 1
        if per < 2:
            return None
        if not disp.endswith("flex"):
            weights_cols = (weights_cols or [1])[:per] + [1] * max(0, per - len(weights_cols or [1]))
            weights = [weights_cols[i % per] for i in range(len(kids))]
        else:
            weights_cols = [1] * per
        cell_w = (avail - gap * (per - 1)) / per
        cells = []
        for i, k in enumerate(kids):
            frag = _El("frag", {}, None)
            frag.kids = [k]
            sub = []
            self.avail.append(cell_w)  # what is inside a cell lays out for the cell's width
            try:
                self.block(frag, sub, form_id, form_root)
            finally:
                self.avail.pop()
            if not sub:
                continue
            cell = sub[0] if len(sub) == 1 else _n("column", None, sub)
            if weights[i] != 1:
                cell["w"] = weights[i]
            cells.append(cell)
        if len(cells) < 2:
            return None
        rows = []
        grid = disp.endswith("grid")
        for i in range(0, len(cells), per):
            chunk = cells[i:i + per]
            if grid and len(chunk) < per:
                # a grid's last row keeps the column widths: empty cells fill it out
                chunk = chunk + [{"t": "column", "w": weights_cols[(len(chunk) + j) % per]} for j in range(per - len(chunk))]
            row = _n("row", None, chunk)
            if gap != GAP_DEFAULT:
                row["st"] = {"gap": max(0, min(48, gap))}
            rows.append(row)
        self.nodes += len(rows)
        return rows[0] if len(rows) == 1 else _n("column", None, rows)

    def add(self, out, node):
        if self.nodes < MAX_NODES and node:
            out.append(node)
            self.nodes += 1
            el = getattr(self, "making", None)
            if el is not None and el.tag == "a" and isinstance(node, dict) and node.get("go") and getattr(self, "marks", None) is not None:
                self.marks.append((el, node))

    def label_for(self, el, form_root):
        """A field's label: <label for=id>, a wrapping <label>, the <label> just before it, aria-label, placeholder, name."""
        prev = _prev_element(el)
        if prev is not None and prev.tag == "label" and not prev.a.get("for"):
            t = _label_text(prev)
            if t:
                return t.rstrip(":").strip()
        fid = el.a.get("id")
        if fid and form_root is not None:
            stack = [form_root]
            while stack:
                n = stack.pop()
                for k in n.kids:
                    if isinstance(k, _El):
                        if k.tag == "label" and k.a.get("for") == fid:
                            return _text(k)
                        stack.append(k)
        up = el.up
        while up is not None and up.tag not in ("form", "root"):
            if up.tag == "label":
                t = _label_text(up)
                if t:
                    return t
            up = up.up
        for k in ("aria-label", "placeholder", "title", "name"):
            if el.a.get(k):
                return el.a[k] if k != "name" else _label(el.a[k])
        return ""

    def button(self, el, form_id):
        a = el.a
        label = _text(el) or a.get("value", "") or a.get("aria-label", "") or a.get("title", "") or "Go"
        typ = a.get("type", "submit" if form_id else "button").lower()
        if a.get("disabled") is not None and "disabled" in a:
            return _n("button", label, s="dim")
        if a.get("onclick"):
            sends = read_sends(handler_text(a["onclick"], self.scripts))
            if sends:
                cm = CONFIRM_RE.search(handler_text(a["onclick"], self.scripts))
                return _n("button", label, send=sends, confirm=(cm.group(1) or cm.group(2)) if cm else None, s="primary")
        hx_method = "post"
        hx_post = a.get("hx-post") or a.get("data-hx-post")
        for verb in ("put", "patch", "delete"):
            if not hx_post and (a.get("hx-" + verb) or a.get("data-hx-" + verb)):
                hx_post, hx_method = a.get("hx-" + verb) or a.get("data-hx-" + verb), verb
        hx_get = a.get("hx-get") or a.get("data-hx-get")
        if hx_post and _local(hx_post):
            vals = {}
            raw = a.get("hx-vals") or a.get("data-hx-vals") or ""
            if raw and not raw.strip().startswith(("js:", "javascript:")):
                try:
                    v = json.loads(raw)
                    if isinstance(v, dict):
                        vals = dict((str(k), x if isinstance(x, (str, int, float, bool)) else str(x)) for k, x in v.items())
                except Exception:
                    pass
            if a.get("name"):
                vals[a["name"]] = a.get("value", "")
            step = {"action": _local(hx_post), "method": hx_method, "enc": "form", "vals": vals}
            if form_id:
                step["form"] = form_id  # HTMX sends the enclosing form's fields too
            sw = self.hx_swap_of(el)
            if sw:
                step["swap"] = sw
            return _n("button", label, send=step, confirm=hx_confirm_of(el) or None)
        if hx_get and _local(hx_get) and "every" not in (a.get("hx-trigger") or "") and "load" not in (a.get("hx-trigger") or ""):
            sw = self.hx_swap_of(el)
            if sw:
                # a tab: the partial goes into the target in place (HTMX hx-get + hx-target + hx-swap)
                return _n("button", label, swap=dict(sw, url=_local(hx_get)))
            return _n("button", label, go=_local(hx_get))
        if form_id and typ == "submit":
            if form_id in self.form_sends:
                return _n("button", label, send=self.form_sends[form_id], s="primary")
            return _n("button", label, submit=form_id, bn=a.get("name") or None, bv=a.get("value") if a.get("name") else None,
                      s="primary")
        if el.tag == "a" and _local(a.get("href")):
            return _n("button", label, go=_local(a.get("href")))
        return _n("button", label, s="dim")  # works only through JavaScript

    def field(self, el, form_id, form_root, out):
        before = len(out)
        self._field(el, form_id, form_root, out)
        live = self.hx_live(el)
        if live:
            for n in out[before:]:
                if isinstance(n, dict) and n.get("t") in ("field", "select"):
                    n["live"] = live

    def _field(self, el, form_id, form_root, out):
        a = el.a
        name = a.get("name") or a.get("id") or ""  # scripts reach nameless inputs by id
        if el.tag == "select":
            opts = []
            cur = None
            for k in _walk(el):
                if k.tag == "option":
                    v = k.a.get("value", _text(k))
                    opts.append({"v": v, "x": _text(k) or v})
                    if "selected" in k.a and cur is None:
                        cur = v
            if cur is None and opts:
                cur = opts[0]["v"]
            self.add(out, _n("select", self.label_for(el, form_root) or _label(name), n=name, v=cur, o=opts, f=form_id))
            return
        if el.tag == "textarea":
            label, ph = self.label_for(el, form_root), a.get("placeholder") or None
            if ph and label.strip().lower() == ph.strip().lower():
                label = ""
            self.add(out, _n("field", label, n=name, v=_text(el), ph=ph, f=form_id))
            return
        typ = a.get("type", "text").lower()
        if typ == "hidden":
            if name:
                self.add(out, _n("hidden", None, n=name, v=a.get("value", ""), f=form_id))
            return
        if typ == "checkbox":
            label = self.label_for(el, form_root) or _label(name)
            node = _n("toggle", label, n=name, on="checked" in a, val=a.get("value", "on"), f=form_id)
            if a.get("onchange") or a.get("onclick"):
                sends = read_sends(handler_text(a.get("onchange") or a.get("onclick"), self.scripts), self_name=name)
                if sends:
                    node["send"] = sends
            self.add(out, node)
            return
        if typ == "radio":
            key = (form_id, name)
            if not name or key in self.radios:
                return
            self.radios.add(key)
            scope = form_root if form_root is not None else el.up
            opts, cur = [], None
            for k in (_walk(scope) if scope is not None else []):
                if k.tag == "input" and k.a.get("type", "").lower() == "radio" and k.a.get("name") == name:
                    v = k.a.get("value", "on")
                    opts.append({"v": v, "x": self.label_for(k, form_root) or v})
                    if "checked" in k.a and cur is None:
                        cur = v
            title = _label(name)
            fs = el.up
            while fs is not None and fs.tag not in ("fieldset", "form", "root"):
                fs = fs.up
            if fs is not None and fs.tag == "fieldset":
                lg = _first(fs, "legend")
                if lg is not None and _text(lg):
                    title = _text(lg)
            self.add(out, _n("select", title, n=name, v=cur if cur is not None else (opts[0]["v"] if opts else None),
                             o=opts, f=form_id))
            return
        if typ in ("submit", "button", "image", "reset"):
            if typ != "reset":
                self.add(out, self.button(el, form_id if typ in ("submit", "image") else None))
            return
        if typ == "file":
            self.add(out, self.file_node(el, form_id, form_root))
            return
        if typ in TEXT_INPUTS:
            label, ph = self.label_for(el, form_root), a.get("placeholder") or None
            if ph and label.strip().lower() == ph.strip().lower():
                label = ""  # the placeholder says it already
            numeric = a.get("inputmode", "").lower() in ("numeric", "tel", "decimal") or typ in ("number", "tel")
            self.add(out, _n("field", label, n=name, v=a.get("value", ""), ph=ph,
                             s="secret" if typ == "password" else None, f=form_id, km="num" if numeric else None))

    def block(self, el, out, form_id=None, form_root=None):
        self.depth += 1
        try:
            if self.depth > MAX_DEPTH:
                t = _text(el) if el.tag != "frag" else " ".join(_text(k) if isinstance(k, _El) else k for k in el.kids)
                t = re.sub(r"\s+", " ", t).strip()
                if t:
                    self.add(out, _n("text", t[:MAX_STR]))
                return
            self._block(el, out, form_id, form_root)
        finally:
            self.depth -= 1

    def _block(self, el, out, form_id=None, form_root=None):
        run = []  # this block's inline content: (text, element it is styled by, link)

        def flush():
            segs = [x for x in run if x[0]]
            del run[:]
            full = re.sub(r"\s+", " ", "".join(t for t, _e, _h in segs)).strip()
            if not full:
                return
            if len(full) > MAX_STR:
                self.add(out, self.styled(_n("text", full[:MAX_STR] + "\u2026"), el, "text", 21))
                return
            node = self.styled(_n("text", full), el, "text", 21)
            try:
                runs = self.make_runs(segs, el)
            except Exception as e:
                self.note("runs", e)
                runs = None
            if runs:
                node["r"] = runs
                node["x"] = "".join(r["x"] for r in runs)
            self.add(out, node)

        try:
            lay = self.layout(el, form_id, form_root)
        except Exception as e:
            self.note("layout", e)
            lay = None
        if lay is not None:
            self.add(out, lay)
            return
        try:
            tiles = self.tiles(el)
        except Exception as e:
            self.note("tiles", e)
            tiles = None
        if tiles is not None:
            self.add(out, tiles)
            return
        kids = el.kids
        for ki, k in enumerate(kids):
            if self.nodes >= MAX_NODES or time.time() - self.t0 > PAGE_BUDGET_S:
                flush()
                if not self.over:
                    self.over = True
                    out.append(_n("text", "The rest of this page was left out (it is large).", s="muted"))
                return
            if isinstance(k, str):
                run.append((k, el, None))
                continue
            if k.tag == "svg" and not (_hidden_el(k) or _chrome(k) or self.css_hidden(k)):
                node = self.svg_node(k)
                if node:
                    flush()
                    self.add(out, node)
                continue
            if k.tag in DROP or _hidden_el(k) or _chrome(k) or self.css_hidden(k):
                continue
            if getattr(self, "marks", None) is not None and k.tag in MARK_TAGS:
                self.making = k  # the nodes made next come from this control
            if k.tag in INLINE and not _has_control(k) and not _has_block(k):
                run.extend(self.inline_segments(k, None))
                continue
            if k.tag == "a" and _local(k.a.get("href")) and not _has_block(k) and self.in_text(run, kids, ki) \
                    and not any(c.tag in ("button", "input", "select", "textarea", "form") for c in _walk(k)):
                run.extend(self.inline_segments(k, _local(k.a.get("href"))))  # a link inside a sentence
                continue
            flush()
            try:
                self.element(k, out, kids, ki, form_id, form_root)
            except Exception as e:  # one element's trouble must not lose the page
                self.note("element <%s class=%r>" % (k.tag, k.a.get("class", "")), e)
        flush()

    def hx_swap_of(self, el):
        """Where and how an HTMX answer goes: {"target": id, "mode": innerHTML...}, or None
        when the target is not a node on this page."""
        tid = hx_target_id(el)
        if not tid or tid not in self.hx_targets:
            return None
        mode = (hx_attr(el, "hx-swap") or "innerHTML").split()[0]
        if mode not in HX_MODES:
            mode = "innerHTML"
        return {"target": tid, "mode": mode}

    def hx_live(self, el):
        """A field that fetches as it is used (HTMX hx-get or hx-post on an input, select or
        text area, with a target on the page): the url, method, target and mode, and whether it
        fires while typing (keyup, input, search) or when the value is changed."""
        a = el.a
        url, method = None, "get"
        for verb in ("get", "post", "put", "patch", "delete"):
            u = a.get("hx-" + verb) or a.get("data-hx-" + verb)
            if u and _local(u):
                url, method = _local(u), verb
                break
        if not url:
            return None
        sw = self.hx_swap_of(el)
        if not sw:
            return None
        trig = (a.get("hx-trigger") or a.get("data-hx-trigger") or "").lower()
        typing = any(w in trig for w in ("keyup", "input", "search", "keydown"))
        live = dict(sw, url=url, method=method, on="typing" if typing else "change")
        m = re.search(r"delay:\s*(\d+)\s*ms", trig)
        if m:
            live["delay"] = int(m.group(1))
        return live

    def made_input(self, k):
        """A button whose handler makes its own file input in script (createElement('input'),
        type 'file', a change handler, .click()): a chooser whose choice is sent as that
        handler sends it. Returns the file node, or None."""
        oc = k.a.get("onclick") or ""
        text = handler_text(oc, self.scripts) if oc else listener_text(self.scripts, k.a.get("id"), ("click",), self.listeners(), k)
        if not text or "createElement" not in text:
            return None
        m = re.search(r"""\b([A-Za-z_$][\w$]*)\s*=\s*document\.createElement\(\s*['"]input['"]\s*\)""", text)
        if not m or not re.search(r"""\b%s\s*\.\s*type\s*=\s*['"]file['"]""" % re.escape(m.group(1)), text):
            return None
        var = m.group(1)
        self.made = getattr(self, "made", 0) + 1
        ident = "made-file-%d" % self.made
        node = {"t": "file", "x": _text(k) or "File", "n": ident, "id": ident}
        # this input's own setup only: from its createElement to its .click() (a script file
        # can make several inputs under the same name, each with its own accept list)
        seg_end = re.search(r"\b%s\s*\.\s*click\s*\(" % re.escape(var), text[m.end():])
        seg = text[m.end():m.end() + seg_end.start()] if seg_end else text[m.end():m.end() + 1200]
        acc = re.search(r"""\b%s\s*\.\s*accept\s*=\s*['"]([^'"]*)['"]""" % re.escape(var), seg)
        if acc:
            node["acc"] = acc.group(1)
        for pat in (r"\b%s\s*\.\s*addEventListener\(\s*['\"]change['\"]\s*,\s*" % re.escape(var),
                    r"\b%s\s*\.\s*onchange\s*=\s*(?!=)" % re.escape(var)):
            cm = re.search(pat, text)
            if cm:
                body = _handler_expr(text, cm.end())
                if body:
                    body = handler_text(body, self.scripts)
                    body = re.sub(r"\b%s\s*\.\s*files\b" % re.escape(var), "this.files", body)  # the made input is `this`
                    sends = read_sends(body, self_name=ident, scripts=self.scripts)
                    if sends:
                        node["send"] = sends
                break
        return node

    def listeners(self):
        """The page's script listeners, indexed once per page."""
        if getattr(self, "_listeners", None) is None:
            try:
                self._listeners = listener_index(self.scripts)
            except Exception as e:
                self.note("script listeners", e)
                self._listeners = {}
        return self._listeners

    def file_node(self, el, form_id, form_root, label=None):
        """<input type=file>: a native chooser over the USB sticks; with an onchange upload, sent at once."""
        name = el.a.get("name") or el.a.get("id") or "file"
        node = _n("file", label or self.label_for(el, form_root) or "File", n=name, id=el.a.get("id") or None, f=form_id,
                  acc=(el.a.get("accept") or None))
        text = handler_text(el.a["onchange"], self.scripts) if el.a.get("onchange") else \
            listener_text(self.scripts, el.a.get("id"), ("change", "input"), self.listeners(), el)
        if text:
            sends = read_sends(text, self_name=el.a.get("id") or name, scripts=self.scripts)
            if sends:
                node["send"] = sends
        if "send" not in node and not form_id:
            self.unmapped = getattr(self, "unmapped", []) + [(el, text)]
        return node

    def picked_input(self, k):
        """The file input a button opens (its onclick or click listener clicks it), or None."""
        oc = k.a.get("onclick") or ""
        text = handler_text(oc, self.scripts) if oc else listener_text(self.scripts, k.a.get("id"), ("click",), self.listeners(), k)
        want = picks_input(text, self.scripts)
        if not want or self.root is None:
            return None
        for el in _walk(self.root):
            if el.tag == "input" and el.a.get("type", "").lower() == "file" and el.a.get("id") == want:
                return el
        return None

    def note(self, stage, e):
        """One line per page for the first stage that failed: what, where (file line), in which function."""
        if self.failed:
            return
        self.failed = "%s: %s" % (type(e).__name__, e)
        _log("%s skipped: %s%s" % (stage, self.failed, _where()))

    def element(self, k, out, kids, ki, form_id, form_root):
        """One block-level element into nodes (the body of the old loop)."""
        if True:
            tag = k.tag
            if tag in ("h1", "h2", "h3", "h4", "h5", "h6"):
                t = _text(k)
                if t:
                    if tag == "h1" and self.title is None:
                        self.title = t
                    sty = "h1" if tag == "h1" else ("h2" if tag in ("h2", "h3") else "sub")
                    self.add(out, self.styled(_n("text", t, s=sty), k, "text", {"h1": 34, "h2": 21, "sub": 21}[sty]))
            elif tag == "form":
                self.forms += 1
                fid = "f{}".format(self.forms)
                action = _local(k.a.get("action") or k.a.get("hx-post") or "") or None
                if action is None and k.a.get("onsubmit"):
                    sends = read_sends(handler_text(k.a["onsubmit"], self.scripts))
                    if sends:
                        self.form_sends[fid] = sends
                method = (k.a.get("method") or ("post" if k.a.get("hx-post") else "get")).lower()
                inner = []
                self.avail.append(max(120, self.avail[-1] - CARD_INSET))
                try:
                    self.block(k, inner, fid, k)
                finally:
                    self.avail.pop()
                has_file = any(e.tag == "input" and e.a.get("type", "").lower() == "file" for e in _walk(k))
                enc = "multipart" if ("multipart" in (k.a.get("enctype") or "") or has_file) else "form"
                card = _n("card", None, inner, form={"id": fid, "action": action, "method": method, "enc": enc})
                self.add(out, card)
            elif tag in ("input", "select", "textarea"):
                self.field(k, form_id, form_root, out)
            elif tag == "button" and self.picked_input(k) is not None:
                inp = self.picked_input(k)
                self.add(out, self.file_node(inp, form_id, form_root, label=_text(k) or None))
            elif tag == "button" and self.made_input(k) is not None:
                self.add(out, self.made_input(k))
            elif tag == "button" or (tag == "a" and (k.a.get("hx-post") or k.a.get("hx-get"))):
                self.add(out, self.styled(self.button(k, form_id), k, "button", 21))
            elif tag == "a":
                href = _local(k.a.get("href"))
                t = _text(k)
                if href and t:
                    self.add(out, self.styled(_n("item", t, go=href), k, "item", 21))
                elif t:
                    self.add(out, _n("text", t, s="muted"))
            elif tag in ("ul", "ol"):
                items = []
                for li in k.kids:
                    if isinstance(li, _El) and li.tag == "li" and not _hidden_el(li):
                        link = _first(li, "a")
                        t = _text(li)
                        if not t:
                            continue
                        go = _local(link.a.get("href")) if link is not None else None
                        item = self.styled(_n("item", t, go=go) if go else _n("item", t), li, "item", 21)
                        if go and getattr(self, "marks", None) is not None:
                            self.marks.append((link if link is not None else li, item))
                        items.append(item)
                        self.nodes += 1
                if items:
                    self.add(out, _n("list", None, items))
            elif tag == "table":
                rows = []
                for tr in _walk(k):
                    if tr.tag != "tr":
                        continue
                    cells = [c for c in tr.kids if isinstance(c, _El) and c.tag in ("td", "th")]
                    if not cells:
                        continue
                    head = all(c.tag == "th" for c in cells)
                    link = _first(tr, "a")
                    go = _local(link.a.get("href")) if link is not None else None
                    rows.append(_n("tr", None, [_n("text", _text(c)) for c in cells[:8]], s="head" if head else None, go=go))
                    self.nodes += 1
                    if len(rows) >= MAX_ROWS:
                        break
                if rows:
                    ncols = max(len(r["c"]) for r in rows)
                    head = rows[0] if rows[0].get("s") == "head" else None
                    if ncols > 4 and head is not None and len(rows) > 1:
                        # too wide for the panel: one card per row, each cell under its heading
                        names = [c["x"] for c in head["c"]]
                        cards = []
                        for r in rows[1:]:
                            kvs = [_n("kv", names[i] if i < len(names) else "", r=c["x"]) for i, c in enumerate(r["c"]) if c["x"]]
                            if kvs:
                                cards.append(_n("card", kvs[0]["r"], kvs[1:], go=r.get("go")) if r.get("go") else _n("card", kvs[0]["r"], kvs[1:]))
                        self.add(out, _n("column", None, cards))
                    else:
                        self.add(out, _n("table", None, rows))
            elif k.a.get("id") and k.a["id"] in self.hx_targets and tag in ("div", "section", "article", "main", "aside", "span", "ul", "tbody", "table"):
                inner = []
                self.avail.append(max(120, self.avail[-1] - CARD_INSET))
                try:
                    self.block(k, inner, form_id, form_root)
                finally:
                    self.avail.pop()
                cardish = tag in ("section", "article", "aside") or re.search(r"(^|\s)(card|panel|tile|box)(\s|$)", k.a.get("class", ""))
                if cardish:
                    title = None
                    if inner and inner[0].get("t") == "text" and inner[0].get("s") in ("h1", "h2", "sub"):
                        title = inner.pop(0).get("x")
                    node = self.styled(_n("card", title, inner or [_n("text", "", s="muted")]), k, "card")
                else:
                    node = _n("column", None, inner)
                node["id"] = k.a["id"]
                self.add(out, node)
            elif tag in ("section", "article", "fieldset", "aside") or re.search(r"(^|\s)(card|panel|tile|box)(\s|$)", k.a.get("class", "")):
                inner = []
                self.avail.append(max(120, self.avail[-1] - CARD_INSET))
                try:
                    self.block(k, inner, form_id, form_root)
                finally:
                    self.avail.pop()
                title = None
                if inner and inner[0].get("t") == "text" and inner[0].get("s") in ("h1", "h2", "sub"):
                    title = inner.pop(0).get("x")
                if inner or title:
                    self.add(out, self.styled(_n("card", title, inner or [_n("text", "", s="muted")]), k, "card"))
            elif tag in ("img",):
                alt = (k.a.get("alt") or "").strip()
                src = _local(k.a.get("src"))
                if src and src.lower().split("?")[0].endswith((".png", ".jpg", ".jpeg")) and self.images < MAX_IMAGES:
                    self.images += 1
                    self.add(out, _n("img", alt or None, src=src, w=_num(k.a.get("width")), h=_num(k.a.get("height"))))
                elif alt and len(alt) > 2:
                    self.add(out, _n("text", alt, s="muted"))
            elif tag == "legend":
                fs = k.up
                has_radio = fs is not None and any(c.tag == "input" and c.a.get("type", "").lower() == "radio" for c in _walk(fs))
                t = _text(k)
                if t and not has_radio:
                    self.add(out, _n("text", t, s="sub"))
            elif tag == "hr":
                self.add(out, _n("divider"))
            elif tag in ("p", "label", "dt", "dd", "blockquote", "pre", "code", "summary", "figcaption", "caption", "li"):
                if tag == "label" and any(isinstance(c, _El) and c.tag in ("input", "select", "textarea") for c in _walk(k)):
                    for c in _walk(k):  # the control inside carries the label's words
                        if c.tag in ("input", "select", "textarea") and not _hidden_el(c):
                            self.field(c, form_id, form_root, out)
                    return
                if any(isinstance(c, _El) and c.tag in ("a", "button", "input", "select", "textarea", "form", "ul", "ol", "table")
                       for c in _walk(k)):
                    self.block(k, out, form_id, form_root)
                    return
                if tag == "label" and k.a.get("for") and self.root is not None:
                    target = next((e for e in _walk(self.root) if e.a.get("id") == k.a["for"]), None)
                    if target is not None and target.tag == "input" and target.a.get("type", "").lower() == "file" \
                            and (self.css_hidden(target) or _hidden_el(target)):
                        self.add(out, self.file_node(target, form_id, form_root, label=_text(k) or None))
                        return
                if tag == "label" and (k.a.get("for") or _names_next_control(k, kids, ki)):
                    return  # the field it names carries these words
                if tag not in ("pre", "code"):
                    self.block(k, out, form_id, form_root)  # its words, with their own inline styles
                    return
                t = _text(k)
                if t:
                    self.add(out, self.styled(_n("text", t, s="mono"), k, "text", 15))
            else:
                self.block(k, out, form_id, form_root)

    def tiles(self, el):
        """A grid of small tiles (stats, metrics, KPI boxes) as rows of small cards, or None."""
        cls = el.a.get("class", "")
        kids = [k for k in el.kids if isinstance(k, _El) and k.tag not in DROP and not _hidden_el(k)]
        if el.tag not in ("div", "section", "ul") or not (2 <= len(kids) <= 8):
            return None
        if any(_cardish(k) for k in kids):
            return None  # whole cards are not tiles: their headings, fields and grids stay theirs
        hinted = bool(re.search(r"(^|\s)(grid|tiles?|stats?|metrics?|kpis?|cards)(\s|$)", cls, re.I))
        same = len(set((k.tag, k.a.get("class", "")) for k in kids)) == 1 and bool(kids[0].a.get("class"))
        if not (hinted or same):
            return None
        tiles = []
        for k in kids:
            if (k.tag in ("button", "input", "select", "textarea") or (k.tag == "a" and any(k.a.get(h) for h in ("onclick", "hx-get", "hx-post")))
                    or _has_control(k) or any(c.tag in ("table", "ul", "ol", "form", "img") for c in _walk(k))):
                return None
            parts = [(c, _text(c)) for c in k.kids if isinstance(c, _El) and c.tag not in DROP and not _hidden_el(c)]
            parts = [(c, p) for (c, p) in parts if p]
            whole = _text(k)
            if not whole or len(whole) > 80 or len(parts) > 3:
                return None
            if len(parts) >= 2:
                body = [self.styled(_n("text", parts[0][1], s="h2"), parts[0][0], "text", 21)] + \
                       [self.styled(_n("text", p, s="muted"), c, "text", 15) for (c, p) in parts[1:]]
            else:
                body = [self.styled(_n("text", whole, s="h2"), k, "text", 21)]
            link = _first(k, "a")
            go = _local(link.a.get("href")) if link is not None else None
            tiles.append(self.styled(_n("card", None, body, go=go) if go else _n("card", None, body), k, "card"))
        per = 3 if len(tiles) >= 3 else 2
        per = max(1, min(per, int((self.avail[-1] + GAP_DEFAULT) // (MIN_TILE + GAP_DEFAULT))))
        if per < 2:
            return None
        rows = [_n("row", None, tiles[i:i + per]) for i in range(0, len(tiles), per)]
        self.nodes += len(tiles) + len(rows)
        return rows[0] if len(rows) == 1 else _n("column", None, rows)


NO_LAYOUT = {"form", "table", "ul", "ol", "select", "button", "a", "label", "p", "h1", "h2", "h3", "h4", "h5", "h6",
             "nav", "header", "footer", "frag"}
MAX_CELLS = 24
MIN_CONTROL_CELL = 300  # px of cell width a control needs before a row is worth it
MIN_TEXT_CELL = 200  # px of cell width text needs to read as words, not letters
MIN_CARD_CELL = 480  # px a whole card needs (its heading, fields and grids); narrower: cards stack
MIN_TILE = 150  # px a stat tile needs
CARD_INSET = 36  # a card's padding and border on both sides, in panel px
CONTROL_TAGS = ("a", "button", "input", "select", "textarea", "form")
GAP_DEFAULT = 12


def grid_columns(v, gap, avail=None):
    """grid-template-columns -> (columns, [weight per column]) for the width available, or (None, None)."""
    avail = content_w() if avail is None else avail
    v = (v or "").strip().lower()
    if not v or v == "none":
        return None, None
    m = re.match(r"^repeat\(\s*(\d+)\s*,\s*(.+)\)$", v)
    if m:
        n = max(1, min(4, int(m.group(1))))
        return n, [1] * n
    m = re.match(r"^repeat\(\s*auto-(?:fill|fit)\s*,\s*minmax\(\s*([^,]+),", v)
    if m:
        mn = _length(m.group(1).strip(), ROOT_PX, avail)
        if mn is None or mn <= 0:
            return None, None
        mn *= css_scale()
        n = int((avail + gap) // (mn + gap))
        n = max(1, min(4, n))
        return n, [1] * n
    toks = [t for t in re.split(r"\s+", v) if t]
    if not toks or len(toks) > 6:
        return None, None
    weights = []
    for t in toks:
        fm = re.match(r"^([\d.]+)fr$", t)
        if fm:
            weights.append(max(1, int(round(float(fm.group(1))))))
            continue
        px = _length(t, ROOT_PX, avail)
        weights.append(max(1, int(round(px / 100.0))) if px else 1)
    n = min(4, len(weights))
    return n, weights[:n]


def _num(v):
    try:
        n = int(float(str(v).strip().rstrip("px")))
        return n if 0 < n < 4096 else None
    except (TypeError, ValueError):
        return None


BLOCKISH = {"div", "p", "table", "ul", "ol", "form", "section", "article", "img", "pre", "blockquote",
            "h1", "h2", "h3", "h4", "h5", "h6", "li", "tr", "fieldset", "hr", "dl", "nav", "header", "footer", "main"}


def _cardish(el):
    """A whole card (its own heading, fields, lists or tables, or a paragraph's worth of words),
    as opposed to a small tile of a word or two."""
    if not isinstance(el, _El):
        return False
    inner = [k for k in _walk(el) if k is not el]
    if any(k.tag in ("h1", "h2", "h3", "h4") for k in inner):
        return True
    if _has_control(el) or any(k.tag in ("table", "ul", "ol", "form", "select", "textarea") for k in inner):
        return True
    return len(_text(el)) > 160


def _prev_element(el):
    """The element just before el among its parent's children (skipping whitespace), or None."""
    p = el.up
    if p is None:
        return None
    prev = None
    for k in p.kids:
        if k is el:
            return prev
        if isinstance(k, _El):
            prev = k
        elif k.strip():
            prev = None
    return None


def _names_next_control(label, kids, ki):
    """A <label> with no `for` right before a control labels that control."""
    for k in kids[ki + 1:]:
        if isinstance(k, str):
            if k.strip():
                return False
            continue
        return k.tag in ("input", "select", "textarea") and k.a.get("type", "").lower() not in ("hidden", "submit", "button")
    return False


def _has_block(el):
    return any(c.tag in BLOCKISH for c in _walk(el))


def _has_control(el):
    return any(c.tag in ("a", "button", "input", "select", "textarea", "form") for c in _walk(el))


# ------------------------------------------------------------------ handlers, read not run
# Pages wire buttons and checkboxes to fetch() in onclick/onchange handlers or in small
# functions in inline <script>s. Nothing runs: the handler's text is read for its fetch()
# calls (local URL, method, a JSON body of field values, where it goes afterwards), and the
# control gets a native "send" that posts the same thing. Anything the reader cannot follow
# leaves the control dimmed, as before.

FETCH_CALL_RE = re.compile(r"""\bfetch\s*\(\s*(?:'([^'\n]*)'|"([^"\n]*)"|`([^`\n]*)`)\s*(,|\))""")
FN_DEF_RE = r"""(?:(?:async\s+)?function\s+{name}\s*\([^)]*\)\s*\{{|(?:const|let|var)\s+{name}\s*=\s*(?:async\s*)?(?:function\s*)?\([^)]*\)\s*(?:=>\s*)?\{{|{name}\s*=\s*(?:async\s*)?\([^)]*\)\s*=>\s*\{{)"""
HANDLER_CALL_RE = re.compile(r"""^\s*(?:return\s+)?(?:await\s+)?([A-Za-z_$][\w$]*)\s*\((.*)\)\s*;?\s*$""", re.S)
ID_VALUE_RE = re.compile(r"""^(?:document\.getElementById\(\s*['"]([^'"]+)['"]\s*\)|document\.querySelector\(\s*['"]#([^'"]+)['"]\s*\)|\$\(\s*['"]#([^'"]+)['"]\s*\))\s*\.(value|checked|val\(\))\s*(?:\.trim\(\))?$""")
LOCAL_RE = re.compile(r"""(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(?:document\.getElementById\(\s*['"]([^'"]+)['"]\s*\)|document\.querySelector\(\s*['"]#([^'"]+)['"]\s*\)|\$\(\s*['"]#([^'"]+)['"]\s*\))(\s*\.(?:value|checked|val\(\))(?:\s*\.trim\(\))?)?""")
AFTER_RE = re.compile(r"""(?:window\.)?location(?:\.href)?\s*=\s*['"](/[^'"\s]*)['"]|location\.(?:assign|replace)\(\s*['"](/[^'"\s]*)['"]""")
CONFIRM_RE = re.compile(r"""confirm\(\s*(?:'([^']*)'|"([^"]*)")\s*\)""")
MAX_HANDLER = 6000


def _balanced(text, start, open_ch="{", close_ch="}"):
    """text[start] is open_ch: the text up to its matching close, or None."""
    depth, i, q = 0, start, None
    while i < len(text):
        ch = text[i]
        if q:
            if ch == "\\":
                i += 1
            elif ch == q:
                q = None
        elif ch in ("'", '"', "`"):
            q = ch
        elif ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return text[start:i + 1]
        i += 1
    return None


def _call_args(text, i):
    """The argument text of the call whose '(' is at text[i], or None."""
    inner = _balanced(text, i, "(", ")")
    return inner[1:-1] if inner else None


_FAMILY_MONO = set(['monospace', 'ui-monospace', 'jetbrains mono', 'menlo', 'consolas', 'courier', 'courier new', 'sf mono', 'sfmono-regular', 'cascadia code', 'cascadia mono', 'fira code', 'fira mono', 'source code pro', 'dejavu sans mono', 'liberation mono', 'monaco', 'roboto mono', 'ibm plex mono', 'ubuntu mono', 'lucida console', 'andale mono', 'noto sans mono', 'hack', 'inconsolata'])
_FAMILY_SERIF = set(['serif', 'ui-serif', 'georgia', 'times', 'times new roman', 'iowan old style', 'palatino', 'palatino linotype', 'garamond', 'cambria', 'dejavu serif', 'liberation serif', 'noto serif', 'book antiqua', 'baskerville', 'charter', 'constantia'])
_FAMILY_SANS = set(['sans-serif', 'ui-sans-serif', 'system-ui', '-apple-system', 'blinkmacsystemfont', 'segoe ui', 'roboto', 'helvetica', 'helvetica neue', 'arial', 'inter', 'space grotesk', 'work sans', 'dejavu sans', 'liberation sans', 'noto sans', 'verdana', 'tahoma', 'ubuntu', 'cantarell', 'open sans', 'lato', 'source sans pro'])


LIST_TYPES = ("none", "disc", "circle", "square", "decimal", "decimal-leading-zero", "lower-alpha", "upper-alpha",
              "lower-latin", "upper-latin", "lower-roman", "upper-roman")


def _family_of(v):
    """A font-family list as the engine's faces: 1 mono, 2 serif, 0 sans (the first name it
    knows decides; none known: sans)."""
    for name in _split_top(v, ","):
        n = name.strip().strip("\"'").strip().lower()
        if n in _FAMILY_MONO:
            return 1
        if n in _FAMILY_SERIF:
            return 2
        if n in _FAMILY_SANS:
            return 0
    return 0


def _flex_parts(v):
    """`flex` as (how it grows, how it shrinks, its basis or None for auto); a part left out is 1, 1
    and 0%; None: not one a browser reads (css.rs flex_parts)."""
    ws = _words((v or "").strip().lower())
    ws = [w for w in ws if w]
    known = {"none": (0.0, 0.0, None), "auto": (1.0, 1.0, None), "initial": (0.0, 1.0, None)}
    if not ws:
        return None
    if len(ws) == 1 and ws[0] in known:
        return known[ws[0]]
    nums, basis = [], None
    for w in ws:
        x = None
        if re.match(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$", w):
            x = float(w)
        if x is not None and len(nums) < 2 and x >= 0:
            nums.append(x)
        elif basis is None:
            basis = w
        else:
            return None
    basis = basis or "0%"
    return (nums[0] if nums else 1.0, nums[1] if len(nums) > 1 else 1.0, None if basis in ("auto", "content") else basis)


def _fit_word(v):
    """`width` said by what is in the box: 1 min-content, 2 max-content, 3 fit-content, 0 any other
    (css.rs fit_word)."""
    v = re.sub(r"^(?:-webkit-|-moz-)", "", (v or "").strip().lower())
    return {"min-content": 1, "max-content": 2, "fit-content": 3}.get(v, 0)


def _with_current(v, c):
    """The text's own colour where a box's colour is currentColor (css.rs with_current)."""
    low = v.lower()
    if "currentcolor" not in low:
        return v
    a = "%g" % c[3] if c[3] != int(c[3]) else "%d" % c[3]
    return low.replace("currentcolor", "rgba(%d, %d, %d, %s)" % (c[0], c[1], c[2], a))


def _words(v):
    """A value's words at bracket depth 0: calc(4px * 2) 12px is two words, not four."""
    return _split_top(re.sub(r"\s+", " ", (v or "").strip()), " ")


def _split_top(text, sep=","):
    """Split on sep at bracket depth 0, outside strings."""
    out, depth, q, cur = [], 0, None, []
    for ch in text:
        if q:
            cur.append(ch)
            if ch == q:
                q = None
            continue
        if ch in ("'", '"', "`"):
            q = ch
        elif ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        if ch == sep and depth == 0:
            out.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    out.append("".join(cur))
    return [x.strip() for x in out if x.strip()]


def _object_fields(obj):
    """{a: expr, b: expr} -> [(a, expr text)] (quoted keys and shorthand handled)."""
    body = obj.strip()
    if not (body.startswith("{") and body.endswith("}")):
        return None
    fields = []
    for part in _split_top(body[1:-1]):
        m = re.match(r"""^(?:['"]([^'"]+)['"]|([A-Za-z_$][\w$]*))\s*:\s*(.+)$""", part, re.S)
        if m:
            fields.append((m.group(1) or m.group(2), m.group(3).strip()))
        elif re.match(r"^[A-Za-z_$][\w$]*$", part):
            fields.append((part, part))  # shorthand {pin}
        else:
            return None
    return fields


def _value_ref(expr, locals_, self_name):
    """A body value: "$field" for an element's value/checked, "$self" for this, or a literal."""
    e = expr.strip()
    m = ID_VALUE_RE.match(e)
    if m:
        return "$" + (m.group(1) or m.group(2) or m.group(3))
    if e in locals_ and e in locals_.get("__direct__", ()):
        return "$" + locals_[e]  # const a = document.getElementById('pin').value; ... a
    m = re.match(r"""^([A-Za-z_$][\w$]*)\.(value|checked)\s*(?:\.trim\(\))?$""", e)
    if m and m.group(1) in locals_ and m.group(1) != "__direct__":
        return "$" + locals_[m.group(1)]
    if m and m.group(1) in ("this", "e", "ev", "event") and self_name:
        return "$" + self_name
    if re.match(r"""^(?:this|event\.target|e\.target|ev\.target)\.(value|checked)$""", e) and self_name:
        return "$" + self_name
    if e in ("true", "false"):
        return e == "true"
    if re.match(r"^-?\d+(\.\d+)?$", e):
        return float(e) if "." in e else int(e)
    m = re.match(r"""^(?:'([^']*)'|"([^"]*)")$""", e)
    if m:
        return m.group(1) if m.group(1) is not None else m.group(2)
    return None


XHR_NEW_RE = re.compile(r"\b([A-Za-z_$][\w$]*)\s*=\s*new\s+XMLHttpRequest\s*\(\s*\)")


def _xhr_as_fetch(text):
    """XMLHttpRequest uploads written as the fetch they amount to (open's method and URL,
    send's body, a Content-Type header), so the one reader understands both."""
    if not text or "XMLHttpRequest" not in text:
        return text
    extra = []
    for m in XHR_NEW_RE.finditer(text):
        var = re.escape(m.group(1))
        om = re.search(r"\b%s\s*\.\s*open\(\s*(['\"])(\w+)\1\s*,\s*([^,)]+)" % var, text)
        if not om:
            continue
        sm = re.search(r"\b%s\s*\.\s*send\(\s*([^)]*?)\s*\)" % var, text)
        body = sm.group(1) if sm else ""
        hm = re.search(r"\b%s\s*\.\s*setRequestHeader\(\s*['\"]Content-Type['\"]\s*,\s*(['\"][^'\"]+['\"])\s*\)" % var, text, re.I)
        opts = "method: '%s'" % om.group(2).upper()
        if hm:
            opts += ", headers: {'Content-Type': %s}" % hm.group(1)
        if body:
            opts += ", body: %s" % body
        extra.append("fetch(%s, {%s});" % (om.group(3).strip(), opts))
    return text + ("\n" + "\n".join(extra) if extra else "")


def _alert_template(text, i):
    """An alert's argument as a template: string literals kept, `name.field` as {field}; None
    when it has no words of its own."""
    depth, k = 0, i
    while k < len(text):
        ch = text[k]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            if depth == 0:
                break
            depth -= 1
        elif ch in "'\"`":
            q = ch
            k += 1
            while k < len(text) and text[k] != q:
                k += 2 if text[k] == "\\" else 1
        k += 1
    expr = text[i:k]
    out, words = [], False
    for part in _split_plus(expr):
        part = part.strip()
        m = re.match(r"""^(['"])(.*)\1$""", part, re.S)
        if m:
            out.append(m.group(2).replace("\\n", " ").replace("\\'", "'").replace('\\"', '"'))
            words = words or bool(m.group(2).strip())
            continue
        f = re.match(r"^[A-Za-z_$][\w$]*((?:\.[A-Za-z_$][\w$]*)+)$", part)
        if f:
            out.append("{%s}" % f.group(1)[1:])
            continue
        b = re.match(r"""^[A-Za-z_$][\w$]*\[\s*['"]([\w-]+)['"]\s*\]$""", part)
        if b:
            out.append("{%s}" % b.group(1))
    t = " ".join("".join(out).split())
    return t if words and t else None


def _split_plus(expr):
    """Top-level `+` pieces of an expression (quotes and brackets respected)."""
    parts, depth, cur, k = [], 0, "", 0
    while k < len(expr):
        ch = expr[k]
        if ch in "'\"`":
            q = ch
            j = k + 1
            while j < len(expr) and expr[j] != q:
                j += 2 if expr[j] == "\\" else 1
            cur += expr[k:j + 1]
            k = j + 1
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        if ch == "+" and depth == 0:
            parts.append(cur)
            cur = ""
        else:
            cur += ch
        k += 1
    parts.append(cur)
    return parts


def read_sends(text, self_name=None, scripts=()):
    """Every fetch() the handler text makes, in order, as native sends; None if any part
    cannot be followed (then the control stays dimmed)."""
    text = _xhr_as_fetch(text)
    text = (text or "")[:MAX_HANDLER]
    locals_ = {}   # local name -> element id (the element, or already its value)
    direct = set()  # locals that already hold the value
    for m in LOCAL_RE.finditer(text):
        locals_[m.group(1)] = m.group(2) or m.group(3) or m.group(4)
        if m.group(5):
            direct.add(m.group(1))
    locals_["__direct__"] = direct
    sends = []
    for m in FETCH_CALL_RE.finditer(text):
        url = m.group(1) if m.group(1) is not None else (m.group(2) if m.group(2) is not None else m.group(3))
        if url is None or "${" in url or not _local(url):
            return None
        method, vals, enc = "get", {}, "json"
        if m.group(4) == ",":
            # the options object: from after the comma to the call's end
            start = text.find("(", m.start())
            args = _call_args(text, start)
            if args is None:
                return None
            parts = _split_top(args)
            if len(parts) >= 2:
                opts = _object_fields(parts[1])
                if opts is None:
                    return None
                for k, v in opts:
                    if k == "method":
                        mm = re.match(r"""^['"]([A-Za-z]+)['"]$""", v)
                        if not mm:
                            return None
                        method = mm.group(1).lower()
                    elif k == "body":
                        bm = re.match(r"^JSON\.stringify\((.*)\)$", v, re.S)
                        if bm:
                            fields = _object_fields(bm.group(1))
                            if fields is None:
                                return None
                            for fk, fv in fields:
                                r = _value_ref(fv, locals_, self_name)
                                if r is None:
                                    return None
                                vals[fk] = r
                        elif re.match(r"^new\s+FormData\(", v):
                            enc = "form"  # the page's form fields, sent as a browser would
                        elif _file_ref(v, text, self_name, scripts):
                            vals["$body"] = "$file:" + _file_ref(v, text, self_name, scripts)
                            enc = "file"  # the file itself is the body
                        elif re.match(r"^[A-Za-z_$][\w$]*$", v) and re.search(r"\b%s\s*=\s*new\s+FormData\(\s*\)" % re.escape(v), text):
                            appended = _form_appends(text, v, locals_, self_name, scripts)
                            if appended is None:
                                return None
                            vals.update(appended)
                            enc = "multipart" if any(str(x).startswith("$file:") for x in appended.values()) else "form"
                        else:
                            return None
                    elif k in ("headers", "credentials", "cache", "mode", "signal", "keepalive", "redirect", "referrer"):
                        continue
                    else:
                        return None
        sends.append({"action": _local(url), "method": method, "enc": enc, "vals": vals})
    if not sends:
        return None
    after = AFTER_RE.search(text)
    if after:
        sends[-1]["after"] = after.group(1) or after.group(2)
    # what the handler shows after its last send: alert('Imported ' + j.imported + ' artifacts')
    if sends:
        last = text.rfind("fetch(")
        am = re.search(r"\balert\(", text[last:]) if last >= 0 else None
        if am:
            tpl = _alert_template(text, last + am.end())
            if tpl:
                sends[-1]["say"] = tpl
    return sends


FILE_REF_RE = re.compile(r"""^(?:([A-Za-z_$][\w$]*)|document\.getElementById\(\s*['"]([\w-]+)['"]\s*\)|(this|(?:e|ev|evt|event)\.(?:target|currentTarget)))\.files\s*\[\s*0\s*\]$""")
PICK_RE = re.compile(r"""document\.(?:getElementById\(\s*['"]([\w-]+)['"]\s*\)|querySelector\(\s*['"]#([\w-]+)['"]\s*\))\.click\(\s*\)""")


_SAID = set()
SAY_UNMAPPED = True  # the sweep turns this off (its stderr counts as failures)


def _say_unmapped(el, text, scripts):
    """Once per input: the console shows how the page wires a file input the engine could not
    map (its handler, and the script lines naming it), so the next board log carries it."""
    ident = el.a.get("id") or el.a.get("name") or "?"
    if ident in _SAID or not SAY_UNMAPPED:
        return
    _SAID.add(ident)
    try:
        lines = ["hom3os_screens: file input #%s: no upload found; attrs: %s" % (ident, " ".join("%s=%r" % (k, val) for k, val in el.a.items() if k != "class")[:300])]
        if text:
            lines.append("hom3os_screens:   its handler: %s" % " ".join(text.split())[:400])
        shown = 0
        for src in scripts:
            for ln in src.splitlines():
                if ident in ln and shown < 6:
                    lines.append("hom3os_screens:   script: %s" % ln.strip()[:300])
                    shown += 1
        sys.stderr.write("\n".join(lines) + "\n")
        sys.stderr.flush()
    except Exception:
        pass


def _handler_expr(src, i):
    """The handler at src[i:] (after `addEventListener('x',` or `onchange =`): its body text."""
    m = re.match(r"\s*(async\s+)?", src[i:])
    j = i + m.end()
    if src.startswith("function", j):
        k = src.find("{", j)
        return _balanced(src, k) if k >= 0 else None
    arrow = re.match(r"(\([^)]*\)|[A-Za-z_$][\w$]*)\s*=>\s*", src[j:])
    if arrow:
        k = j + arrow.end()
        if k < len(src) and src[k] == "{":
            return _balanced(src, k)
        depth, end = 0, k  # a one-expression arrow, up to the listener call's own close
        while end < len(src):
            ch = src[end]
            if ch in "([{":
                depth += 1
            elif ch in ")]}":
                if depth == 0:
                    break
                depth -= 1
            elif ch == "," and depth == 0:
                break
            end += 1
        return src[k:end].strip() if end > k else None
    name = re.match(r"([A-Za-z_$][\w$]*)\s*[,)]", src[j:])
    if name:
        return "%s()" % name.group(1)  # a named function: handler_text resolves it
    return None


LISTEN_RE = re.compile(r"""(?:document\.(?:getElementById\(\s*['"]([\w-]+)['"]\s*\)|querySelector\(\s*['"]([^'"]+)['"]\s*\))|\b([A-Za-z_$][\w$]*))\s*\.\s*(?:addEventListener\(\s*['"](\w+)['"]\s*,\s*|on(\w+)\s*=\s*(?!=))""")
VAR_EL_RE = re.compile(r"""\b([A-Za-z_$][\w$]*)\s*=\s*document\.(?:getElementById\(\s*['"]([\w-]+)['"]\s*\)|querySelector\(\s*['"]([^'"]+)['"]\s*\))""")


def _selector_keys(el):
    """The simple selectors an element answers to: #id, .class, tag.class, tag, [data-x]."""
    keys = []
    if el.a.get("id"):
        keys.append("#" + el.a["id"])
    for c in (el.a.get("class") or "").split():
        keys.append("." + c)
        keys.append("%s.%s" % (el.tag, c))
    keys.append(el.tag)
    for k in el.a:
        if k.startswith("data-"):
            keys.append("[%s]" % k)
    return keys


def listener_index(scripts):
    """One pass over the page's scripts: {(element id, event): handler text}, for listeners
    added with addEventListener or on<event> = on an element by id or through a variable."""
    var_id = {}
    for src in scripts:
        for m in VAR_EL_RE.finditer(src):
            sel = m.group(2) and ("#" + m.group(2)) or (m.group(3) or "").strip()
            var_id.setdefault(m.group(1), sel)
    index = {}
    for src in scripts:
        for m in LISTEN_RE.finditer(src):
            el = (m.group(1) and "#" + m.group(1)) or (m.group(2) or "").strip() or var_id.get(m.group(3) or "")
            ev = m.group(4) or m.group(5)
            if not el or not ev or (el, ev) in index:
                continue
            body = _handler_expr(src, m.end())
            if body:
                index[(el, ev)] = handler_text(body, scripts)
    return index


def listener_text(scripts, el_id, events, index=None, el=None):
    """The code a page's scripts run on an element's event (found by its id, a class or
    attribute selector, or a variable holding it), or None."""
    keys = _selector_keys(el) if el is not None else (["#" + el_id] if el_id else [])
    if not keys:
        return None
    if index is None:
        index = listener_index(scripts)
    for key in keys:
        for ev in events:
            if (key, ev) in index:
                return index[(key, ev)]
    return None


def picks_input(text, scripts):
    """The id of the file input a click handler opens (`x.click()` on a file input), or None."""
    if not text:
        return None
    m = PICK_RE.search(text)
    if m:
        return m.group(1) or m.group(2)
    for v in re.finditer(r"\b([A-Za-z_$][\w$]*)\s*\.\s*click\(\s*\)", text):
        var = v.group(1)
        for src in [text] + list(scripts):
            d = re.search(r"\b%s\s*=\s*document\.(?:getElementById\(\s*['\"]([\w-]+)['\"]\s*\)|querySelector\(\s*['\"]#([\w-]+)['\"]\s*\))" % re.escape(var), src)
            if d:
                return d.group(1) or d.group(2)
    return None


def _file_ref(expr, text, self_name, scripts=(), depth=0):
    """The id of the file input an expression stands for (X.files[0], e.target.files[0],
    this.files[0], or a name bound to one of those), or None."""
    expr = expr.strip().rstrip(";")
    # guarded forms of the same thing: `x.files && x.files[0]`, `x.files?.[0]`, `(x.files || [])[0]`
    gm = re.match(r"^(?:\(?\s*)?([A-Za-z_$][\w$.]*?)\.files\s*(?:&&\s*\1\.files\s*\[\s*0\s*\]|\?\.\[\s*0\s*\]|\|\|\s*\[\s*\]\s*\)\s*\[\s*0\s*\])\s*$", expr)
    if gm:
        expr = gm.group(1) + ".files[0]"
    fm = FILE_REF_RE.match(expr)
    if fm:
        if fm.group(2):
            return fm.group(2)
        if fm.group(3) or fm.group(1) == "this":
            return self_name  # `this.files[0]` in the element's own handler
        var = fm.group(1)
        for src in [text] + list(scripts):
            lm = re.search(r"\b%s\s*=\s*document\.(?:getElementById\(\s*['\"]([\w-]+)['\"]\s*\)|querySelector\(\s*['\"]#([\w-]+)['\"]\s*\))"
                           % re.escape(var), src)
            if lm:
                return lm.group(1) or lm.group(2)
        # a name the handler gave the element itself (`const inputEl = this`, a parameter bound to it)
        if self_name and re.search(r"\b%s\s*=\s*(?:this|(?:e|ev|evt|event)\.(?:target|currentTarget))\s*;" % re.escape(var), text):
            return self_name
        return self_name if var in ("input", "el", "e", "fileInput", "file", "inp") and self_name else None
    raw = re.match(r"^(?:await\s+)?([A-Za-z_$][\w$.\[\]0-9]*?)\.(?:arrayBuffer|text|stream|slice)\(\s*\)$", expr)
    if raw and depth < 3:
        # the file's own bytes (`await file.arrayBuffer()`): the same file, sent whole
        return _file_ref(raw.group(1), text, self_name, scripts, depth + 1)
    if depth < 3 and re.match(r"^[A-Za-z_$][\w$]*$", expr):
        # a name a loop binds to each of an input's files: `for (const f of input.files)`,
        # `Array.from(input.files).forEach(f => ...)`, `[...input.files].forEach((f) => ...)`
        # (the engine sends the file chosen)
        nm = re.escape(expr)
        lm = (re.search(r"\bfor\s*\(\s*(?:const|let|var)\s+%s\s+of\s+([A-Za-z_$][\w$.]*?)\.files\b" % nm, text)
              or re.search(r"(?:Array\.from\(\s*([A-Za-z_$][\w$.]*?)\.files\s*\)|\[\s*\.\.\.\s*([A-Za-z_$][\w$.]*?)\.files\s*\])"
                           r"\s*\.forEach\(\s*(?:async\s*)?\(?\s*%s\s*[,)=]" % nm, text))
        if lm:
            owner = next(g for g in lm.groups() if g)
            return _file_ref(owner + ".files[0]", text, self_name, scripts, depth + 1)
        # a name bound to a file: `const file = input.files[0]` (or a parameter given one)
        bm = re.search(r"\b%s\s*=\s*([^;\n]+)" % re.escape(expr), text)
        if bm:
            first = (_split_top(bm.group(1)) or [bm.group(1)])[0]  # `var f = X.files[0], st = ...`
            return _file_ref(first, text, self_name, scripts, depth + 1)
    return None


def _form_appends(text, var, locals_, self_name, scripts=()):
    """fd.append('key', value) calls for one FormData variable: {key: field ref, literal or $file:input}."""
    out = {}
    for m in re.finditer(r"\b%s\.append\(\s*['\"]([\w\-\[\]]+)['\"]\s*,\s*" % re.escape(var), text):
        start = m.end()
        depth, i = 0, start
        while i < len(text):
            ch = text[i]
            if ch in "([{":
                depth += 1
            elif ch in ")]}":
                if depth == 0:
                    break
                depth -= 1
            elif ch == "," and depth == 0:
                break
            i += 1
        expr = text[start:i].strip()
        ref = _file_ref(expr, text, self_name, scripts)
        if ref:
            out[m.group(1)] = "$file:" + ref
            continue
        fm = FILE_REF_RE.match(expr)
        if fm:
            ref = fm.group(2) or (self_name if fm.group(3) else None)
            if fm.group(1):
                ref = None
                for src in [text] + list(scripts):
                    lm = re.search(r"\b%s\s*=\s*document\.(?:getElementById\(\s*['\"]([\w-]+)['\"]\s*\)|querySelector\(\s*['\"]#([\w-]+)['\"]\s*\))"
                                   % re.escape(fm.group(1)), src)
                    if lm:
                        ref = lm.group(1) or lm.group(2)
                        break
                if ref is None and fm.group(1) in ("input", "el", "e", "fileInput", "file") and self_name:
                    ref = self_name
            if not ref:
                return None
            out[m.group(1)] = "$file:" + ref
            continue
        r = _value_ref(expr, locals_, self_name)
        if r is None:
            return None
        out[m.group(1)] = r
    return out


def hx_target_id(el):
    """The id an element's hx-get swaps into: its own or an ancestor's hx-target="#id"."""
    e = el
    while e is not None:
        t = e.a.get("hx-target") or e.a.get("data-hx-target")
        if t:
            t = t.strip()
            return t[1:] if t.startswith("#") and len(t) > 1 and " " not in t else None
        e = e.up
    return None


HX_MODES = ("innerHTML", "outerHTML", "beforeend", "afterbegin", "beforebegin", "afterend", "delete", "none")


def hx_attr(el, name):
    """An HTMX attribute on the element or inherited from an ancestor (hx-target, hx-swap and
    hx-confirm inherit in HTMX)."""
    e = el
    while e is not None:
        v = e.a.get(name) or e.a.get("data-" + name)
        if v:
            return v
        e = e.up
    return None


def hx_confirm_of(el):
    return hx_attr(el, "hx-confirm")


def hx_targets_of(root):
    """Ids that hx-get elements on the page swap into (and that exist on the page)."""
    ids = set(e.a["id"] for e in _walk(root) if e.a.get("id"))
    out = set()
    for e in _walk(root):
        if e.a.get("hx-get") or e.a.get("data-hx-get"):
            t = hx_target_id(e)
            if t and t in ids:
                out.add(t)
        for verb in ("post", "put", "patch", "delete"):
            if e.a.get("hx-" + verb) or e.a.get("data-hx-" + verb):
                t = hx_target_id(e)
                if t and t in ids:
                    out.add(t)
    return out


def handler_text(attr_value, scripts):
    """The code behind an on* attribute: inline, or the named function's body from the page's scripts."""
    v = (attr_value or "").strip()
    if not v:
        return ""
    if "fetch(" in v:
        return v
    m = HANDLER_CALL_RE.match(v)
    if not m:
        return v
    name = m.group(1)
    for src in scripts:
        fm = re.search(FN_DEF_RE.format(name=re.escape(name)), src)
        if fm:
            body = _balanced(src, src.find("{", fm.start()))
            if body:
                # the call's arguments bound to the function's parameters, so a value handed in
                # (`upload(e.target.files[0])` into `function upload(file)`) can be followed
                pm = re.search(r"\(([^)]*)\)", src[fm.start():fm.end()])
                params = [re.match(r"\s*([A-Za-z_$][\w$]*)", x) for x in (pm.group(1).split(",") if pm else [])]
                args = _split_top(m.group(2) or "")
                prelude = "".join("const %s = %s;\n" % (p.group(1), a) for p, a in zip(params, args) if p and a)
                return prelude + body
    return v


def _walk(el):
    stack = list(reversed([k for k in el.kids if isinstance(k, _El)]))
    while stack:
        n = stack.pop()
        yield n
        stack.extend(reversed([k for k in n.kids if isinstance(k, _El)]))


def _first(el, tag):
    for n in _walk(el):
        if n.tag == tag:
            return n
    return None


def _merge_text(nodes):
    """Adjacent plain text nodes become one paragraph."""
    out = []
    for n in nodes:
        if out and n.get("t") == "text" and not n.get("s") and out[-1].get("t") == "text" and not out[-1].get("s") \
                and not n.get("go") and not out[-1].get("go"):
            out[-1]["x"] = (out[-1]["x"] + " " + n["x"]).strip()
        else:
            if n.get("c") and n.get("t") != "tr":
                n["c"] = _merge_text(n["c"])
            out.append(n)
    return out



# ------------------------------------------------------------------ styles: the app's own CSS
# The page's stylesheets (its <link rel=stylesheet> files from the app's own static folder,
# and its <style> blocks) are parsed and cascaded over the converted page: colours,
# backgrounds, borders, corner radius, font size and weight, text transform and alignment,
# display:none. Custom properties (var()) resolve per element, so the active theme's values
# apply. Only static selectors match (types, classes, ids, attributes, :root, descendant and
# child); state selectors (:hover, :checked...) and generated content are skipped. Bounded:
# file size, rule count, var() depth and a time budget; anything unexpected leaves the page
# unstyled. /etc/hom3os/styles-off switches styling off on the device.

STYLES_OFF = "/etc/hom3os/styles-off"
MAX_CSS_FILE = 1024 * 1024
MAX_CSS_TOTAL = 3 * 1024 * 1024
MAX_RULES = 12000
MAX_VAR_DEPTH = 8
STYLE_BUDGET_S = 0.6
PAGE_BUDGET_S = 1.5  # after this the rest of the page is left out, with a note (the app must keep answering)
MAX_SCRIPT_BYTES = 48 * 1024  # a script this big is an application, not a handler
MAX_SCRIPTS = 40

ROOT_PX = 16.0
# one rem in CSS px for the page being styled: its root element's own font size (a page whose
# html says 13px has rems of 13px); the initial 16 for the root's own lengths and media queries
_REM = [ROOT_PX]
# The panel the client draws for, from its X-HOM3-Panel header ("WxH;PPI"); the defaults are
# the reference panel, the Surenoo SDSO080A 8.0-inch 800 x 1280 (189 ppi), which every board run
# has used. CSS px scale with density: 189 ppi -> 1.3 (about 0.17 mm per CSS px, as on phones).
PANEL = {"w": 800, "h": 1280, "ppi": 189.0}
BASE_PPI, BASE_SCALE = 189.0, 1.3


def set_panel(value):
    """Take the client's panel description for this request; anything malformed keeps the defaults."""
    w, h, ppi = 800, 1280, 189.0
    try:
        m = re.match(r"^\s*(\d{3,4})x(\d{3,4})(?:;(\d{2,4}(?:\.\d)?))?\s*$", value or "")
        if m:
            w0, h0 = int(m.group(1)), int(m.group(2))
            if 240 <= w0 <= 4096 and 240 <= h0 <= 4096:
                w, h = w0, h0
            if m.group(3):
                p0 = float(m.group(3))
                if 50 <= p0 <= 800:
                    ppi = p0
    except Exception:
        pass
    PANEL["w"], PANEL["h"], PANEL["ppi"] = w, h, ppi


def css_scale():
    return BASE_SCALE * PANEL["ppi"] / BASE_PPI


def content_w():
    return max(200, PANEL["w"] - 40)
INHERITED = {"color", "font-size", "font-weight", "text-transform", "text-align", "visibility"}
# what a stylesheet can say of an SVG shape's paint: kept per element (st["svg"]) and written onto
# the shape as attributes for the drawing (stylesheet over attribute, inline style over both)
_DIM_UNITS = ("px", "em", "rem", "ex", "ch", "vw", "vh", "vmin", "vmax", "cm", "mm", "in", "pt", "pc", "%")


def _svg_dim(v):
    """An svg's width or height attribute as a CSS length, a bare number px; None where it is not
    one (css.rs svg_dim)."""
    t = (v or "").strip(" \t\n\r\x0c")
    i, n = 0, len(t)
    if i < n and t[i] == "+":
        i += 1
    st = i
    while i < n and t[i] in "0123456789":
        i += 1
    digits = i > st
    if i < n and t[i] == ".":
        i += 1
        f = i
        while i < n and t[i] in "0123456789":
            i += 1
        digits = digits or i > f
    if not digits:
        return None
    if i < n and t[i] in "eE":
        j = i + 1
        if j < n and t[j] in "+-":
            j += 1
        e = j
        while j < n and t[j] in "0123456789":
            j += 1
        if j > e:
            i = j
    unit = t[i:].lower()
    if not unit:
        return t + "px"
    if unit in _DIM_UNITS:
        return t
    return None


def _img_dim(v):
    """An image's width or height attribute as a CSS length, as HTML reads a dimension (css.rs
    img_dim)."""
    t = (v or "").lstrip(" \t\n\r\x0c")
    i, n = 0, len(t)
    while i < n and t[i] in "0123456789":
        i += 1
    digits = i > 0
    if i < n and t[i] == ".":
        f = i + 1
        j = f
        while j < n and t[j] in "0123456789":
            j += 1
        if j > f:
            digits = True
            i = j
    if not digits:
        return None
    return t[:i] + ("%" if i < n and t[i] == "%" else "px")


def _pres_hints(el):
    """The presentational hints of an element: an svg's and an image's width and height
    attributes (css.rs pres_hints)."""
    if el.tag == "svg":
        dim = _svg_dim
    elif el.tag == "img":
        dim = _img_dim
    else:
        return []
    out = []
    for k in ("width", "height"):
        if el.a.get(k) is not None:
            v = dim(el.a[k])
            if v is not None:
                out.append((k, v))
    return out


SVG_PAINT = ("fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stop-color", "stop-opacity", "opacity")

STYLED = {"color", "background", "background-color", "border", "border-color", "border-width", "border-style",
          "border-radius", "font-size", "font-weight", "text-transform", "text-align", "display", "visibility", "font", "position",
          "flex-direction", "flex-wrap", "flex-flow", "flex", "flex-grow", "order", "scroll-snap-type", "scroll-snap-align", "grid-template-columns", "grid-template-rows", "gap", "column-gap",
          "grid-column", "grid-column-start", "grid-column-end", "grid-row", "grid-row-start", "overflow", "overflow-x", "overflow-y", "opacity", "pointer-events", "animation", "animation-name", "white-space",
          "left", "right", "inset", "z-index", "transform", "transform-origin", "perspective", "perspective-origin", "backface-visibility", "transform-style", "resize", "object-fit", "aspect-ratio",
          # a checkbox's and a radio button's colour, and whether the browser draws a control at all;
          # the colours the browser draws its controls and the page's canvas in
          "accent-color", "appearance", "-webkit-appearance", "color-scheme",
          "fill", "stroke", "stroke-width", "fill-opacity", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stop-color", "stop-opacity",
          "grid-gap", "grid-column-gap", "padding",
          # the box model, for the layout engine
          "margin", "margin-top", "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right", "padding-bottom", "padding-left", "border-top", "border-right", "border-bottom", "border-left", "border-top-width", "border-right-width", "border-bottom-width", "border-left-width", "width", "height", "min-width", "max-width", "min-height", "max-height", "line-height", "box-sizing",
          # flexible boxes, for the layout engine
          "justify-content", "align-items", "align-self", "align-content", "place-items", "justify-items", "place-self", "justify-self", "flex-shrink", "flex-basis", "row-gap",
          "top", "bottom",
          # tables, for the layout engine
          "vertical-align", "border-collapse", "border-spacing", "table-layout", "caption-side",
          # text, for the layout engine
          "font-family", "font-style", "letter-spacing", "text-decoration", "text-decoration-line",
          "text-decoration-color",
          # each side's border colour
          "border-top-color", "border-right-color", "border-bottom-color", "border-left-color",
          "text-overflow", "list-style", "list-style-type",
          # whether a word too long for its line may be cut there
          "overflow-wrap", "word-wrap", "word-break",
          # a picture behind a box, and one that shapes it (an icon drawn in the box's colour)
          "background-size", "background-position", "mask", "mask-image", "mask-size", "mask-position",
          # each background layer's repeat, the box it is placed in and drawn in, whether fixed
          "background-repeat", "background-origin", "background-clip", "background-attachment",
          "-webkit-mask", "-webkit-mask-image", "-webkit-mask-size", "-webkit-mask-position",
          # what a ::before or ::after generates; a box's shadows; its filter (a drop shadow)
          "content", "box-shadow", "filter",
          # each side's line style
          "border-top-style", "border-right-style", "border-bottom-style", "border-left-style",
          # a picture, a gradient or a backdrop of lines behind the box
          "background-image",
          # the glow or shadow behind its text (inherited)
          "text-shadow"}

NAMED_COLORS = {
    "black": (0, 0, 0), "white": (255, 255, 255), "red": (255, 0, 0), "green": (0, 128, 0), "blue": (0, 0, 255),
    "yellow": (255, 255, 0), "orange": (255, 165, 0), "purple": (128, 0, 128), "gray": (128, 128, 128),
    "grey": (128, 128, 128), "silver": (192, 192, 192), "maroon": (128, 0, 0), "navy": (0, 0, 128),
    "teal": (0, 128, 128), "olive": (128, 128, 0), "lime": (0, 255, 0), "aqua": (0, 255, 255), "cyan": (0, 255, 255),
    "fuchsia": (255, 0, 255), "magenta": (255, 0, 255), "gold": (255, 215, 0), "pink": (255, 192, 203),
    "crimson": (220, 20, 60), "tomato": (255, 99, 71), "coral": (255, 127, 80), "salmon": (250, 128, 114),
    "khaki": (240, 230, 140), "indigo": (75, 0, 130), "violet": (238, 130, 238), "brown": (165, 42, 42),
    "darkgray": (169, 169, 169), "darkgrey": (169, 169, 169), "lightgray": (211, 211, 211),
    "lightgrey": (211, 211, 211), "dimgray": (105, 105, 105), "whitesmoke": (245, 245, 245),
    "gainsboro": (220, 220, 220), "slategray": (112, 128, 144), "darkslategray": (47, 79, 79),
    "steelblue": (70, 130, 180), "royalblue": (65, 105, 225), "dodgerblue": (30, 144, 255),
    "deepskyblue": (0, 191, 255), "skyblue": (135, 206, 235), "seagreen": (46, 139, 87),
    "limegreen": (50, 205, 50), "forestgreen": (34, 139, 34), "darkgreen": (0, 100, 0),
    "goldenrod": (218, 165, 32), "darkorange": (255, 140, 0), "orangered": (255, 69, 0),
    "firebrick": (178, 34, 34), "darkred": (139, 0, 0), "midnightblue": (25, 25, 112),
    "rebeccapurple": (102, 51, 153), "beige": (245, 245, 220), "ivory": (255, 255, 240),
}
_CSS_CACHE = {}
# What a browser applies before the page's own CSS (the parts that change how text reads).
CONTROL_PX = 13.333  # a form control's own font size in CSS px (font: -webkit-small-control)

UA_CSS = """b, strong { font-weight: bold } h1, h2, h3, h4, h5, h6, th { font-weight: bold }
h1 { font-size: 2em } h2 { font-size: 1.5em } h3 { font-size: 1.17em } h5 { font-size: 0.83em } h6 { font-size: 0.67em }
small { font-size: smaller }
[hidden] { display: none }
dialog:not([open]) { display: none }
details:not([open]) > :not(summary) { display: none !important }
[popover]:not([data-popover-open]) { display: none }
dialog { position: fixed; top: 0; right: 0; bottom: 0; left: 0; margin: auto; max-width: calc(100% - 38px); max-height: 90vh; overflow: auto; padding: 16px; border: 1px solid #777777; background: #161616; color: #eeeeee; z-index: 2147483000 }
table { display: table; border-spacing: 2px; border-collapse: separate; box-sizing: border-box }
caption { display: table-caption; text-align: center }
thead { display: table-header-group; vertical-align: middle } tbody { display: table-row-group; vertical-align: middle } tfoot { display: table-footer-group; vertical-align: middle }
tr { display: table-row; vertical-align: middle } td, th { display: table-cell; vertical-align: inherit; padding: 1px } th { text-align: center }
col { display: table-column } colgroup { display: table-column-group }
a[href] { text-decoration: underline } u, ins { text-decoration: underline } s, strike, del { text-decoration: line-through }
i, em, cite, var, dfn, address { font-style: italic } code, kbd, samp, tt, pre { font-family: monospace } pre, listing, xmp, plaintext { white-space: pre }
ul, menu { list-style-type: disc } ol { list-style-type: decimal } ul ul, ol ul, menu ul, ul menu { list-style-type: circle } ul ul ul, ol ul ul, ul ol ul, ol ol ul { list-style-type: square }
ul ul, ul ol, ul menu, ul dl, ol ul, ol ol, ol menu, ol dl, menu ul, menu ol, menu menu, menu dl, dl ul, dl ol, dl menu, dl dl { margin-top: 0; margin-bottom: 0 }
button, select, input[type=button], input[type=submit], input[type=reset], input[type=search], input[type=color], input[type=checkbox], input[type=radio] { box-sizing: border-box }"""


def _strip_comments(t):
    return re.sub(r"/\*.*?\*/", "", t, flags=re.S)


def _block_end(t, i):
    """t[i] == '{': index just past its matching '}' (strings respected), or len(t)."""
    depth, q, n = 0, None, len(t)
    while i < n:
        ch = t[i]
        if q:
            if ch == "\\":
                i += 1
            elif ch == q:
                q = None
        elif ch in "\"'":
            q = ch
        elif ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n


def _media_ok(cond):
    """A media query as the panel sees it (800 x 1280 screen); unknown features: no."""
    c = cond.strip().lower()
    if not c:
        return True
    for part in c.split(","):
        part = part.strip()
        ok = True
        if part.startswith("not ") or part.startswith("print") or " print" in part:
            ok = False
        for feat, val in re.findall(r"\(\s*([a-z-]+)\s*:\s*([^)]+)\)", part):
            page_rem, _REM[0] = _REM[0], ROOT_PX  # a media query's rems are the initial 16px
            px = _length(val.strip(), ROOT_PX, ROOT_PX)
            _REM[0] = page_rem
            # the viewport in CSS px: the panel's pixels over the CSS scale (800 px at 1.3 is a
            # 615 px wide page, as a tablet browser reports it)
            vw_css, vh_css = PANEL["w"] / css_scale(), PANEL["h"] / css_scale()
            if feat == "max-width":
                ok = ok and px is not None and vw_css <= px
            elif feat == "min-width":
                ok = ok and px is not None and vw_css >= px
            elif feat == "max-height":
                ok = ok and px is not None and vh_css <= px
            elif feat == "min-height":
                ok = ok and px is not None and vh_css >= px
            elif feat == "orientation":
                ok = ok and val.strip() == ("portrait" if PANEL["h"] >= PANEL["w"] else "landscape")
            elif feat == "prefers-color-scheme":
                ok = ok and val.strip() == "dark"
            elif feat == "prefers-reduced-motion":
                # this screen cannot animate a page's decoration: pages are told so
                ok = ok and val.strip() == "reduce"
            elif feat in ("hover", "pointer"):
                ok = ok and val.strip() in ("none", "coarse")
            else:
                ok = False
        if re.search(r"\b(and\s+)?\(\s*[a-z-]+\s*\)", part) and not re.search(r":", part):
            ok = False
        if ok:
            return True
    return False


def parse_css(text, order0=0):
    """[(selector text, {prop: (value, important)}, order)] in source order; bounded."""
    t = _strip_comments(text or "")
    rules, i, n, order = [], 0, len(t), order0
    while i < n and len(rules) < MAX_RULES:
        j = t.find("{", i)
        if j < 0:
            break
        head = t[i:j].strip()
        semi = head.rfind(";")
        if semi >= 0 and head.startswith("@"):  # @import/@charset before the block
            head = head[semi + 1:].strip()
        end = _block_end(t, j)
        body = t[j + 1:end - 1]
        i = end
        if head.startswith("@"):
            low = head.lower()
            if low.startswith("@media"):
                if _media_ok(head[6:]):
                    sub = parse_css(body, order)
                    rules.extend(sub)
                    order += len(sub)
            elif low.startswith("@supports") or low.startswith("@layer") or low.startswith("@container"):
                sub = parse_css(body, order)
                rules.extend(sub)
                order += len(sub)
            continue  # @font-face, @keyframes, @page, ...: not styling
        decls = {}
        for d in _split_decls(body):
            if ":" not in d:
                continue
            k, v = d.split(":", 1)
            k = k.strip().lower()
            v = v.strip()
            imp = False
            if v.lower().endswith("!important"):
                v, imp = v[:-10].strip(), True
            if k.startswith("--") or k in STYLED:
                decls[k] = (v, imp)
        if decls:
            rules.append((head, decls, order))
            order += 1
    return rules


def _split_decls(body):
    out, cur, depth, q = [], [], 0, None
    for ch in body:
        if q:
            cur.append(ch)
            if ch == q:
                q = None
            continue
        if ch in "\"'":
            q = ch
        elif ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        if ch == ";" and depth == 0:
            out.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    out.append("".join(cur))
    return [x.strip() for x in out if x.strip()]


STATE_PSEUDO = {"hover", "focus", "active", "visited", "focus-within", "focus-visible", "target", "link", "any-link",
                "placeholder-shown", "invalid", "valid", "default", "indeterminate", "read-only", "read-write", "required",
                "optional", "in-range", "out-of-range", "fullscreen", "modal", "open"}


def _sel_tokens(sel):
    """Split a complex selector into compounds and combinators, outside () and []."""
    toks, cur, depth, brk, i = [], [], 0, 0, 0
    while i < len(sel):
        ch = sel[i]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        elif ch == "[":
            brk += 1
        elif ch == "]":
            brk -= 1
        if depth == 0 and brk == 0 and (ch.isspace() or ch in ">+~"):
            if cur:
                toks.append("".join(cur))
                cur = []
            if ch in ">+~":
                toks.append(ch)
            i += 1
            continue
        cur.append(ch)
        i += 1
    if cur:
        toks.append("".join(cur))
    if depth != 0 or brk != 0:
        return None
    return toks


def _parse_nth(arg):
    a = arg.strip().lower().replace(" ", "")
    if a == "odd":
        return (2, 1)
    if a == "even":
        return (2, 0)
    m = re.match(r"^([+-]?\d*)n([+-]\d+)?$", a)
    if m:
        k = m.group(1)
        k = 1 if k in ("", "+") else (-1 if k == "-" else int(k))
        return (k, int(m.group(2) or 0))
    if re.match(r"^[+-]?\d+$", a):
        return (0, int(a))
    return None


def _parse_compound(tok):
    """tag#id.class[attr]:pseudo(args) -> dict, or None when it cannot match statically."""
    i, n = 0, len(tok)
    c = {"tag": "", "ids": [], "classes": [], "attrs": [], "root": False, "pseudo": [], "spec": [0, 0, 0]}
    m = re.match(r"\*|[a-zA-Z][\w-]*", tok)
    if m:
        if m.group(0) != "*":
            c["tag"] = m.group(0).lower()
            c["spec"][2] += 1
        i = m.end()
    while i < n:
        ch = tok[i]
        if ch == "#" or ch == ".":
            m = re.match(r"[\w-]+", tok[i + 1:])
            if not m:
                return None
            (c["ids"] if ch == "#" else c["classes"]).append(m.group(0))
            c["spec"][0 if ch == "#" else 1] += 1
            i += 1 + m.end()
        elif ch == "[":
            j = tok.find("]", i)
            if j < 0:
                return None
            am = re.match(r"""^\s*([\w-]+)\s*(?:([~|^$*]?=)\s*["']?([^"'\]]*)["']?)?\s*(?:\s[iIsS])?\s*$""", tok[i + 1:j])
            if not am:
                return None
            c["attrs"].append((am.group(1).lower(), am.group(2), am.group(3)))
            c["spec"][1] += 1
            i = j + 1
        elif ch == ":":
            if tok[i:i + 2] == "::":
                return None  # pseudo-elements: generated content, not static
            m = re.match(r"[\w-]+", tok[i + 1:])
            if not m:
                return None
            name = m.group(0).lower()
            i += 1 + m.end()
            arg = None
            if i < n and tok[i] == "(":
                depth, j = 0, i
                while j < n:
                    if tok[j] == "(":
                        depth += 1
                    elif tok[j] == ")":
                        depth -= 1
                        if depth == 0:
                            break
                    j += 1
                if j >= n:
                    return None
                arg = tok[i + 1:j]
                i = j + 1
            if name in STATE_PSEUDO:
                return None  # depends on interaction: never matches the page as drawn
            if name == "root":
                c["root"] = True
                c["spec"][1] += 1
            elif name in ("first-child", "last-child", "only-child", "first-of-type", "last-of-type",
                          "only-of-type", "empty", "checked", "disabled", "enabled"):
                c["pseudo"].append((name, None))
                c["spec"][1] += 1
            elif name in ("nth-child", "nth-last-child", "nth-of-type", "nth-last-of-type"):
                ab = _parse_nth(arg or "")
                if ab is None:
                    return None
                c["pseudo"].append((name, ab))
                c["spec"][1] += 1
            elif name in ("not", "is", "where", "matches"):
                subs = []
                for part in _split_top(arg or ""):
                    sub = _parse_compound(part.strip())
                    if sub is None:
                        if name == "not":
                            continue  # a :not() of something dynamic: assume it holds
                        continue
                    subs.append(sub)
                if not subs:
                    if name == "not":
                        continue
                    return None
                c["pseudo"].append((name, subs))
                if name != "where":
                    sp = max(subs, key=lambda x: tuple(x["spec"]))["spec"]
                    c["spec"] = [c["spec"][k] + sp[k] for k in range(3)]
            else:
                return None
        else:
            return None
    return c


def _pseudo_element(sel):
    """A selector's pseudo-element at its end (::before, ::after, :before, :after): (the selector
    without it, 1 before / 2 after), 0 when it names none (css.rs pseudo_element)."""
    low = sel.lower()
    for suffix, pe in (("::before", 1), ("::after", 2), (":before", 1), (":after", 2)):
        if low.endswith(suffix):
            rest = sel[:len(sel) - len(suffix)]
            if not rest or rest[-1].isspace() or rest[-1] in ">+~":
                rest += "*"  # nothing before it in its part: any element's
            return rest, pe
    return sel, 0


def parse_selector(sel):
    """'main .card > h2:first-child' -> ([(compound, combinator to its left)], specificity) or None.
    A pseudo-element at the end is the last compound's "pe" (1 ::before, 2 ::after)."""
    sel = sel.strip()
    if not sel or len(sel) > 300:
        return None
    sel, pe = _pseudo_element(sel)
    toks = _sel_tokens(sel)
    if not toks:
        return None
    parts, comb = [], " "
    for tok in toks:
        if tok in (">", "+", "~"):
            comb = tok
            continue
        cpd = _parse_compound(tok)
        if cpd is None:
            return None
        parts.append((cpd, comb))
        comb = " "
    if not parts or len(parts) > 12:
        return None
    if pe:
        parts[-1][0]["pe"] = pe
        parts[-1][0]["spec"][2] += 1  # the pseudo-element counts as a type selector does
    spec = tuple(sum(p[0]["spec"][k] for p in parts) for k in range(3))
    return parts, spec


def _siblings(el):
    p = el.up
    if p is None:
        return [el]
    return [k for k in p.kids if isinstance(k, _El)]


def _prev_el(el):
    sib = _siblings(el)
    for i, k in enumerate(sib):
        if k is el:
            return sib[i - 1] if i > 0 else None
    return None


def _nth_ok(pos, ab):
    a, b = ab
    if a == 0:
        return pos == b
    return (pos - b) % a == 0 and (pos - b) // a >= 0


def _match_compound(el, c):
    if el.tag in ("root", "frag"):
        return False
    if c["tag"] and el.tag != c["tag"]:
        return False
    if c["root"] and el.tag != "html":
        return False
    a = el.a
    if c["ids"] and a.get("id") not in c["ids"]:
        return False
    if c["classes"]:
        have = set(a.get("class", "").split())
        if not all(x in have for x in c["classes"]):
            return False
    for name, op, val in c["attrs"]:
        if name not in a:
            return False
        v = a.get(name) or ""
        if op is None:
            continue
        if op == "=" and v != val:
            return False
        if op == "~=" and val not in v.split():
            return False
        if op == "^=" and not v.startswith(val):
            return False
        if op == "$=" and not v.endswith(val):
            return False
        if op == "*=" and val not in v:
            return False
        if op == "|=" and not (v == val or v.startswith(val + "-")):
            return False
    for name, arg in c["pseudo"]:
        if name in ("not", "is", "where", "matches"):
            hit = any(_match_compound(el, sub) for sub in arg)
            if (name == "not") == hit:
                return False
            continue
        if name in ("checked", "disabled"):
            if name not in a:
                return False
            continue
        if name == "enabled":
            if "disabled" in a:
                return False
            continue
        if name == "empty":
            if any(isinstance(k, _El) or (isinstance(k, str) and k.strip()) for k in el.kids):
                return False
            continue
        sib = _siblings(el)
        if name.endswith("of-type"):
            sib = [k for k in sib if k.tag == el.tag]
        idx = next((i for i, k in enumerate(sib) if k is el), 0)
        pos, rpos = idx + 1, len(sib) - idx
        if name in ("first-child", "first-of-type") and pos != 1:
            return False
        if name in ("last-child", "last-of-type") and rpos != 1:
            return False
        if name in ("only-child", "only-of-type") and len(sib) != 1:
            return False
        if name in ("nth-child", "nth-of-type") and not _nth_ok(pos, arg):
            return False
        if name in ("nth-last-child", "nth-last-of-type") and not _nth_ok(rpos, arg):
            return False
    return True


def _matches(el, parts, i=None):
    """Right to left with backtracking over ancestors and earlier siblings."""
    if i is None:
        i = len(parts) - 1
    cpd, comb = parts[i]
    if not _match_compound(el, cpd):
        return False
    if i == 0:
        return True
    if comb == ">":
        p = el.up
        return p is not None and _matches(p, parts, i - 1)
    if comb == " ":
        p = el.up
        while p is not None and p.tag not in ("root", "frag"):
            if _matches(p, parts, i - 1):
                return True
            p = p.up
        return False
    if comb == "+":
        s = _prev_el(el)
        return s is not None and _matches(s, parts, i - 1)
    s = _prev_el(el)
    while s is not None:
        if _matches(s, parts, i - 1):
            return True
        s = _prev_el(s)
    return False


def _fade_of(opacity):
    """How far an opacity fades a box, of 255: 0 for none given, for 1 and above, and for 0
    (which is either a box that shows nothing, or one an animation brings in)."""
    op = (opacity or "").strip().lower()
    if not op:
        return 0
    try:
        n = float(op[:-1].strip()) / 100.0 if op.endswith("%") else float(op)
    except ValueError:
        return 0
    if n != n or not (0.0 < n < 1.0):
        return 0
    return 255 - max(0, min(255, int(round(n * 255.0))))


def _invisible_style(val):
    """True when the declared style shows nothing: opacity 0 with no animation that could bring
    the box back, or a transform that scales it to nothing."""
    op = (val.get("opacity") or "").strip().lower()
    if op:
        try:
            zero = (float(op[:-1]) if op.endswith("%") else float(op)) == 0.0
        except ValueError:
            zero = False
        an = ((val.get("animation") or "") + " " + (val.get("animation-name") or "")).strip().lower()
        if zero and an in ("", "none"):
            return True
    tr = (val.get("transform") or "").lower()
    if tr and re.search(r"scale(?:x|y|3d)?\(\s*0(?:\.0+)?\s*[,)]", tr):
        return True
    return False


_TF_NAMES = ("translate", "translatex", "translatey", "translatez", "translate3d", "scale", "scalex", "scaley", "scalez", "scale3d", "rotate",
             "rotatex", "rotatey", "rotatez", "rotate3d", "skew", "skewx", "skewy", "matrix", "matrix3d", "perspective")


def _transform_ops(tr, em):
    """css.rs transform_ops: a transform's functions as written, [(name, [arg, ...])], each arg
    ("len", box length) | ("num", n) | ("ang", radians); None when one cannot be read."""
    out, rest = [], tr.strip()
    while rest:
        open_ = rest.find("(")
        if open_ < 0:
            return None
        name = rest[:open_].strip()
        if name not in _TF_NAMES:
            return None
        depth, close = 0, None
        for i in range(open_, len(rest)):
            if rest[i] == "(":
                depth += 1
            elif rest[i] == ")":
                depth -= 1
                if depth == 0:
                    close = i
                    break
        if close is None:
            return None
        args = []
        for a in _split_top(rest[open_ + 1:close], ","):
            a = a.strip()
            if not a:
                return None
            x = _tf_arg(a, em)
            if x is None:
                return None
            args.append(x)
        out.append((name, args))
        rest = rest[close + 1:].lstrip()
    return out or None


def _f64(t):
    """Rust's str::parse::<f64> for what a style holds (None when it does not read, or is not
    finite)."""
    t = t.strip()
    if not re.match(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$", t):
        return None
    return float(t)


def _tf_arg(a, em):
    """css.rs tf_arg: an angle in radians, a plain number, or a length."""
    for unit, k in (("deg", math.pi / 180.0), ("grad", math.pi / 200.0), ("rad", 1.0), ("turn", 2.0 * math.pi)):
        if a.endswith(unit):
            v_ = _f64(a[:-len(unit)])
            if v_ is not None:
                return ("ang", v_ * k)
    v_ = _f64(a)
    if v_ is not None:
        return ("num", v_)
    b = _box_len(a, em)
    if b is None or b == "auto":
        return None
    return ("len", b)


def _moves_only(ops):
    """css.rs moves_only: translate, translateX, translateY, translate3d with no depth."""
    def zero(args):
        return len(args) < 3 or args[2] in (("num", 0.0), ("len", 0.0))
    return all(n in ("translate", "translatex", "translatey") or (n == "translate3d" and zero(a)) for n, a in ops)


def _origin_of(v_, em, depth):
    """css.rs origin_of: (across, down, depth in CSS px) of a transform-origin or a
    perspective-origin; None when it cannot be read."""
    w = _words(v_.strip().lower())
    if not w or len(w) > 3:
        return None
    x = y = None
    z = 0.0
    loose = []
    for i, t in enumerate(w):
        if t == "left":
            x = ("%", 0.0)
        elif t == "right":
            x = ("%", 100.0)
        elif t == "top":
            y = ("%", 0.0)
        elif t == "bottom":
            y = ("%", 100.0)
        elif t == "center":
            loose.append(("%", 50.0))
        elif i == 2:
            if not depth:
                return None
            b = _box_len(t, em)
            if b is None or isinstance(b, tuple) or b == "auto":
                return None
            z = float(b)
        else:
            b = _box_len(t, em)
            if b is None or b == "auto":
                return None
            loose.append(b)
    for l_ in loose:
        if x is None:
            x = l_
        elif y is None:
            y = l_
    return (x if x is not None else ("%", 50.0), y if y is not None else ("%", 50.0), z)


def _translate_of(tr, em):
    """The move in a transform: (x, y) from translate(a[, b]), translate3d(a, b, c), translateX(a)
    and translateY(b), each a box length (a percentage is of the box's own size) or None."""
    tx = ty = None
    for name, args in re.findall(r"([a-z0-9]+)\(([^)]*)\)", tr):
        parts = [a.strip() for a in args.split(",")]

        def at(k):
            if k < len(parts) and parts[k]:
                x = _box_len(parts[k], em)
                if x is not None and x != "auto":
                    return x
            return None
        if name in ("translate", "translate3d"):
            a, b = at(0), at(1)
            tx = a if a is not None else tx
            ty = b if b is not None else ty
        elif name == "translatex":
            a = at(0)
            tx = a if a is not None else tx
        elif name == "translatey":
            a = at(0)
            ty = a if a is not None else ty
    return tx, ty


_CALC_TOK = re.compile(r"\s*(?:(calc\(|\()|(\))|([*/+-])|((?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?(?:[a-z]+|%)?))")


def _calc_lin(expr, em):
    """What is inside calc() as (CSS px, percent of the containing block): sums and differences
    of lengths and percentages, products and quotients by a plain number, brackets and calc()
    inside them. None when it cannot be read (min(), max() or anything else inside, a length
    times a length, a plain number where a length belongs)."""
    toks, pos, expr = [], 0, expr.strip()
    while pos < len(expr):
        m = _CALC_TOK.match(expr, pos)
        if not m or m.end() == pos:
            return None
        toks.append(m.group(1) and "(" or m.group(2) or m.group(3) or ("n", m.group(4)))
        pos = m.end()
    at = [0]

    def peek():
        return toks[at[0]] if at[0] < len(toks) else None

    def operand():  # (px, pct, a plain number?)
        t = peek()
        at[0] += 1
        if t in ("-", "+"):
            x = operand()
            return None if x is None else ((-x[0], -x[1], x[2]) if t == "-" else x)
        if t == "(":
            x = total()
            if peek() != ")":
                return None
            at[0] += 1
            return x
        if not isinstance(t, tuple):
            return None
        mm = re.match(r"^((?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)([a-z]+|%)?$", t[1])
        if not mm:
            return None
        num = float(mm.group(1))
        if mm.group(2) is None:
            return (num, 0.0, True)
        if mm.group(2) == "%":
            return (0.0, num, False)
        x = _length(t[1], em, 0)
        return None if x is None else (x, 0.0, False)

    def product():
        x = operand()
        while x is not None and peek() in ("*", "/"):
            op = peek()
            at[0] += 1
            y = operand()
            if y is None:
                return None
            if op == "*":
                if x[2]:
                    x = (y[0] * x[0], y[1] * x[0], y[2])
                elif y[2]:
                    x = (x[0] * y[0], x[1] * y[0], False)
                else:
                    return None
            else:
                if not y[2] or y[0] == 0:
                    return None
                x = (x[0] / y[0], x[1] / y[0], x[2])
        return x

    def total():
        x = product()
        while x is not None and peek() in ("+", "-"):
            op = peek()
            at[0] += 1
            y = product()
            if y is None or (x[2] != y[2] and not (x[2] and x[0] == 0) and not (y[2] and y[0] == 0)):
                return None
            k = -1.0 if op == "-" else 1.0
            x = (x[0] + k * y[0], x[1] + k * y[1], x[2] and y[2])
        return x
    x = total()
    if x is None or at[0] != len(toks) or (x[2] and x[0] != 0):
        return None
    return (x[0], x[1])


def _env(v):
    """env(name[, fallback]): the panel has no notch, title bar or inset of its own, so every one
    is its fallback, else 0px."""
    if v is None or "env(" not in v:
        return v
    out, i = [], 0
    while True:
        j = v.find("env(", i)
        if j < 0 or (j > 0 and (v[j - 1].isalnum() or v[j - 1] in "-_")):
            if j < 0:
                out.append(v[i:])
                break
            out.append(v[i:j + 4])
            i = j + 4
            continue
        out.append(v[i:j])
        end = _balanced(v, j + 3, "(", ")")
        if end is None:
            return None
        _name, _, fb = end[1:-1].partition(",")
        out.append(_env(fb.strip()) if fb.strip() else "0px")
        i = j + 3 + len(end)
    return "".join(out)


def _lin(v, em):
    """A length as (CSS px, percent of the containing block): a plain length, a percentage, or a
    calc() of them. None when it cannot be read."""
    v = (v or "").strip().lower()
    m = re.match(r"^calc\((.*)\)$", v, re.S)
    if m:
        return _calc_lin(m.group(1), em)
    if v.endswith("%"):
        try:
            return (0.0, float(v[:-1]))
        except ValueError:
            return None
    x = _length(v, em, 0)
    return None if x is None else (x, 0.0)


def _box_len(v, em):
    """A box length: px (number), ("%", n) of the containing block, or "auto"; a percentage
    inside calc(), min(), max() or clamp() is kept as written until the layout knows the
    containing block: ("lin", px, pct), or ("min" | "max" | "clamp", ((px, pct), ...)). (Worked
    out against nothing, calc(100% - 2rem) was -32 px and min(100%, 720px) was 0: a box of no
    width.) None when unreadable."""
    v = (v or "").strip().lower()
    if v == "auto":
        return "auto"
    if v.endswith("%"):
        try:
            return ("%", float(v[:-1]))
        except ValueError:
            return None
    if "%" in v:
        m = re.match(r"^(min|max|clamp)\((.*)\)$", v, re.S)
        if m:
            args = [_lin(x, em) for x in _split_top(m.group(2)) if x.strip()]
            if not args or len(args) > 3 or any(x is None for x in args) or (m.group(1) == "clamp" and len(args) != 3):
                return None
            return (m.group(1), tuple(args))
        lin = _lin(v, em)
        return None if lin is None else ("lin", lin[0], lin[1])
    return _length(v, em, 0)


def _sides(v, em):
    """1 to 4 values (CSS order top, right, bottom, left) to four, or None."""
    parts = [_box_len(x, em) for x in _words(v)][:4]
    if not parts or any(x is None for x in parts):
        return None
    if len(parts) == 1:
        parts = parts * 4
    elif len(parts) == 2:
        parts = [parts[0], parts[1], parts[0], parts[1]]
    elif len(parts) == 3:
        parts = [parts[0], parts[1], parts[2], parts[1]]
    return parts


def _border_width(v, em):
    """A border shorthand's width: its px, 0 for none/hidden, 3 for medium (as browsers draw it)."""
    v = (v or "").strip().lower()
    if not v or v in ("none", "0", "0px") or " none" in " " + v or "hidden" in v:
        return 0.0
    for w in _words(v):
        if w in ("thin", "medium", "thick"):
            return {"thin": 1.0, "medium": 3.0, "thick": 5.0}[w]
        px = _length(w, em, 0)
        if px is not None:
            return px
    return 3.0


def _box_model(st, val, pfs):
    """Margins, paddings, border widths per side, sizes, line height and box sizing, for the
    layout engine. Longhands win over their shorthand (the usual way pages write them)."""
    em = st.get("font-size", ROOT_PX)
    sides = ("top", "right", "bottom", "left")
    margin = _sides(val["margin"], em) if val.get("margin") else None
    margin = margin or [0.0, 0.0, 0.0, 0.0]
    pad = _sides(val["padding"], em) if val.get("padding") else None
    pad = pad or [0.0, 0.0, 0.0, 0.0]
    bw = [0.0, 0.0, 0.0, 0.0]
    if val.get("border"):
        bw = [_border_width(val["border"], em)] * 4
    if val.get("border-width"):
        w = _sides(val["border-width"], em)
        if w and all(not isinstance(x, (tuple, str)) for x in w):
            bw = list(w)
    if (val.get("border-style") or "").strip().lower() in ("none", "hidden"):
        bw = [0.0, 0.0, 0.0, 0.0]
    for i, side in enumerate(sides):
        if val.get("margin-" + side):
            x = _box_len(val["margin-" + side], em)
            if x is not None:
                margin[i] = x
        if val.get("padding-" + side):
            x = _box_len(val["padding-" + side], em)
            if x is not None and x != "auto":
                pad[i] = x
        if val.get("border-" + side):
            bw[i] = _border_width(val["border-" + side], em)
        if val.get("border-%s-width" % side):
            x = _length(val["border-%s-width" % side], em, 0)
            if x is not None:
                bw[i] = x
    st["margin4"], st["padding4"], st["border4"] = margin, pad, bw
    # each side's line: 0 solid, 1 dashed, 2 dotted (css.rs Computed.bst)
    style_of = {"dashed": 1, "dotted": 2, "solid": 0, "double": 0, "groove": 0, "ridge": 0, "inset": 0, "outset": 0}
    bst = [0, 0, 0, 0]
    if val.get("border"):
        ks = [style_of[w] for w in _words(val["border"].lower()) if w in style_of]
        if ks:
            bst = [ks[0]] * 4
    if val.get("border-style"):
        ks = [style_of[w] for w in _words(val["border-style"].lower()) if w in style_of]
        if len(ks) == 1:
            bst = [ks[0]] * 4
        elif len(ks) == 2:
            bst = [ks[0], ks[1], ks[0], ks[1]]
        elif len(ks) == 3:
            bst = [ks[0], ks[1], ks[2], ks[1]]
        elif len(ks) == 4:
            bst = ks[:4]
    for i, side in enumerate(sides):
        if val.get("border-" + side):
            ks = [style_of[w] for w in _words(val["border-" + side].lower()) if w in style_of]
            if ks:
                bst[i] = ks[0]
        if val.get("border-%s-style" % side):
            w = val["border-%s-style" % side].strip().lower()
            if w in style_of:
                bst[i] = style_of[w]
    if any(bst):
        st["bst"] = bst
    if val.get("margin") or any(val.get("margin-" + sd) for sd in sides):
        st["margin-set"] = True  # the page set its margins: the browser's own ones no longer apply
    # what the page set on this element itself (form controls keep the browser's look otherwise)
    if val.get("padding") or any(val.get("padding-" + sd) for sd in sides):
        st["padding-set"] = True
    if any(val.get(k) for k in ("border", "border-width", "border-style", "border-color") + tuple("border-" + sd for sd in sides)):
        st["border-set"] = True
    if val.get("font-size") or val.get("font"):
        st["fs-own"] = True
    for k in ("width", "height", "min-width", "max-width", "min-height", "max-height"):
        if val.get(k):
            if k == "width" and _fit_word(val[k]):
                st["fit"] = _fit_word(val[k])  # a width by what is in the box
            x = _box_len(val[k], em)
            if x is not None and not (k.startswith(("min", "max")) and x == "auto"):
                st[k] = x
    # line height (inherited): a bare number is kept as one, so each element's own font scales
    # it; a length is worked out where it is said
    lh = (val.get("line-height") or "").strip().lower()
    if lh == "normal":
        st.pop("lh-f", None)
        st.pop("line-height", None)
    elif lh and lh != "inherit":
        try:
            st["lh-f"] = float(lh)
            st["line-height"] = float(lh) * em  # a bare number scales with the font
        except ValueError:
            x = _length(lh, em, em)
            if x is not None:
                st.pop("lh-f", None)
                st["line-height"] = x
    elif st.get("lh-f") is not None:
        st["line-height"] = st["lh-f"] * em
    if (val.get("box-sizing") or "").strip().lower() == "border-box":
        st["border-box"] = True
    # place-items and place-self: down, then across (the one value both ways) (css.rs)
    for k, items in (("place-items", True), ("place-self", False)):
        if val.get(k):
            w_ = val[k].strip().lower().split()
            if w_:
                a_, j_ = w_[0], (w_[1] if len(w_) > 1 else w_[0])
                if items:
                    st["align-items"], st["justify-items"] = a_, j_
                else:
                    st["align-self"], st["justify-self"] = a_, j_
    for k in ("justify-content", "align-items", "align-self", "align-content", "justify-items", "justify-self"):
        if val.get(k):
            st[k] = val[k].strip().lower()
    flex = _flex_parts(val["flex"]) if val.get("flex") else None
    if flex:
        st["shrink"] = flex[1]
        x = _box_len(flex[2], em) if flex[2] else None
        if x is not None and x != "auto":
            st["basis"] = x
    if val.get("flex-shrink"):
        try:
            st["shrink"] = max(0.0, float(val["flex-shrink"].split()[0]))
        except ValueError:
            pass
    if val.get("flex-basis"):
        if val["flex-basis"].strip().lower() in ("auto", "content"):
            st.pop("basis", None)
        else:
            x = _box_len(val["flex-basis"], em)
            if x is not None:
                st["basis"] = x
    if val.get("row-gap") or val.get("gap"):
        g = _words(val.get("row-gap") or val.get("gap"))[0]
        x = _length(g, em, pfs)
        if x is not None:
            st["row-gap"] = x


# "0"'s advance in ems in each family's face (sans, mono, serif: the DejaVu faces in fonts/), and the
# x-height in ems (css.rs CH_OF, EX_EM); _CH: the element being styled's
CH_OF = (0.63623046875, 0.60205078125, 0.63623046875)
EX_EM = 0.546875
_CH = [CH_OF[0]]


def _length(v, em, parent_px):
    """A CSS length in px (px, rem, em, %, vw, vh, pt; calc/min/max/clamp of those), or None."""
    v = (v or "").strip().lower()
    if not v:
        return None
    m = re.match(r"^(min|max|clamp)\((.*)\)$", v, re.S)
    if m:
        args = [_length(x, em, parent_px) for x in _split_top(m.group(2))]
        if any(x is None for x in args) or not args:
            return None
        if m.group(1) == "min":
            return min(args)
        if m.group(1) == "max":
            return max(args)
        if len(args) != 3:
            return None
        return max(args[0], min(args[1], args[2]))
    m = re.match(r"^calc\((.*)\)$", v, re.S)
    if m:
        lin = _calc_lin(m.group(1), em)
        return None if lin is None else lin[0] + lin[1] * parent_px / 100.0
    m = re.match(r"^(-?[\d.]+)(px|rem|em|%|vw|vh|pt|ch|ex|vmin|vmax|svw|lvw|dvw|svh|lvh|dvh|cm|mm|q|in|pc)?$", v)
    if not m:
        return None
    try:
        num = float(m.group(1))
    except ValueError:
        return None
    unit = m.group(2) or ("px" if num == 0 else None)
    if unit is None:
        return None
    if unit in ("svw", "lvw", "dvw"):
        unit = "vw"
    elif unit in ("svh", "lvh", "dvh"):
        unit = "vh"
    return {"px": num, "rem": num * _REM[0], "em": num * em, "%": num * parent_px / 100.0,
            "vw": num * PANEL["w"] / css_scale() / 100.0, "vh": num * PANEL["h"] / css_scale() / 100.0,
            "vmin": num * min(PANEL["w"], PANEL["h"]) / css_scale() / 100.0,
            "vmax": num * max(PANEL["w"], PANEL["h"]) / css_scale() / 100.0, "pt": num * 4.0 / 3.0,
            "ch": num * em * _CH[0], "ex": num * em * EX_EM, "cm": num * 96.0 / 2.54,
            "mm": num * 96.0 / 25.4, "q": num * 96.0 / 101.6, "in": num * 96.0, "pc": num * 16.0}[unit]


FONT_KEYWORDS = {"xx-small": 9, "x-small": 10, "small": 13, "medium": 16, "large": 18, "x-large": 24,
                 "xx-large": 32, "smaller": None, "larger": None}


def parse_color(v):
    """(r, g, b, a 0..1) or None."""
    v = (v or "").strip().lower()
    if not v:
        return None
    if v == "transparent":
        return (0, 0, 0, 0.0)
    if v in NAMED_COLORS:
        r, g, b = NAMED_COLORS[v]
        return (r, g, b, 1.0)
    m = re.match(r"^#([0-9a-f]{3,8})$", v)
    if m:
        h = m.group(1)
        if len(h) in (3, 4):
            h = "".join(c * 2 for c in h)
        if len(h) not in (6, 8):
            return None
        a = int(h[6:8], 16) / 255.0 if len(h) == 8 else 1.0
        return (int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16), a)
    m = re.match(r"^(rgba?|hsla?)\((.*)\)$", v)
    if m:
        parts = [x for x in re.split(r"[\s,/]+", m.group(2).strip()) if x]
        if len(parts) < 3:
            return None
        try:
            def num(x, scale):
                return float(x[:-1]) * scale / 100.0 if x.endswith("%") else float(x)
            a = 1.0
            if len(parts) >= 4:
                a = num(parts[3], 1.0) if parts[3].endswith("%") else float(parts[3])
            if m.group(1).startswith("rgb"):
                r, g, b = (max(0, min(255, int(round(num(x, 255))))) for x in parts[:3])
            else:
                hh = float(parts[0].replace("deg", "")) % 360 / 360.0
                ss = num(parts[1], 1.0) if parts[1].endswith("%") else float(parts[1])
                ll = num(parts[2], 1.0) if parts[2].endswith("%") else float(parts[2])
                import colorsys
                rr, gg, bb = colorsys.hls_to_rgb(hh, ll, ss)
                r, g, b = int(round(rr * 255)), int(round(gg * 255)), int(round(bb * 255))
            return (r, g, b, max(0.0, min(1.0, a)))
        except ValueError:
            return None
    return None


def _gradient(v):
    """linear-gradient(...) -> (first colour, last colour, "v" or "h"), or None."""
    m = re.search(r"linear-gradient\((.*)\)", v or "", re.I | re.S)
    if not m:
        return None
    args = _split_top(m.group(1))
    if len(args) < 2:
        return None
    d, rev = "v", False
    first = args[0].strip().lower()
    if first.startswith("to ") or re.match(r"^-?[\d.]+(deg|turn|rad)$", first):
        args = args[1:]
        if first.startswith("to "):
            words = first[3:].split()
            if words == ["top"]:
                rev = True
            elif words == ["right"]:
                d = "h"
            elif words == ["left"]:
                d, rev = "h", True
        else:
            mm = re.match(r"^(-?[\d.]+)(deg|turn|rad)$", first)
            ang = float(mm.group(1)) * {"deg": 1.0, "turn": 360.0, "rad": 57.29578}[mm.group(2)] % 360
            if 45 <= ang < 135:
                d = "h"
            elif 225 <= ang < 315:
                d, rev = "h", True
            elif ang >= 315 or ang < 45:
                rev = True
    cols = []
    for a in args:
        c = _first_color(a.strip().split(" ")[0] if not a.strip().startswith(("rgb", "hsl")) else a.strip().rsplit(")", 1)[0] + ")")
        if c is not None:
            cols.append(c)
    if len(cols) < 2:
        return None
    c1, c2 = (cols[-1], cols[0]) if rev else (cols[0], cols[-1])
    return (c1, c2, d)


def _first_color(v):
    """The first colour in a background or border value (gradients: their first stop)."""
    for tok in re.findall(r"#[0-9a-fA-F]{3,8}\b|(?:rgba?|hsla?)\([^)]*\)|\b[a-zA-Z]+\b", v or ""):
        c = parse_color(tok)
        if c is not None:
            return c
    return None


def _hex(c):
    return "#{:02x}{:02x}{:02x}".format(*c[:3])


def _over(c, under):
    """c (with alpha) over an opaque colour."""
    a = c[3]
    return tuple(int(round(c[i] * a + under[i] * (1 - a))) for i in range(3)) + (1.0,)


def line_pattern(v, em):
    """A background-image of hard-stop line gradients (a page's grid): [(place 0 top, 1 left,
    2 bottom, 3 right, thickness CSS px, colour)], or None (css.rs line_pattern)."""
    out = []
    for piece in _split_top((v or "").strip(), ","):
        low = piece.strip().lower()
        if not (low.startswith("linear-gradient(") and low.endswith(")")):
            return None
        args = _split_top(low[len("linear-gradient("):-1], ",")
        if not args:
            return None
        first = args[0].strip()
        place = {"to bottom": 0, "180deg": 0, "to right": 1, "90deg": 1, "to top": 2, "0deg": 2, "360deg": 2, "to left": 3, "270deg": 3}.get(first)
        if place is not None:
            args = args[1:]
        elif first.startswith("to ") or first.endswith(("deg", "turn", "rad")):
            return None
        else:
            place = 0
        if len(args) != 2:
            return None

        def stop(a):
            ws = _split_top(a.strip(), " ")
            if len(ws) != 2:
                return None
            c = parse_color(ws[0])
            ln = _length(ws[1], em, em)
            if c is None or ln is None:
                return None
            return c, ln
        s1, s2 = stop(args[0]), stop(args[1])
        if s1 is None or s2 is None:
            return None
        (c, t), (c2, _t2) = s1, s2
        if c2[3] > 0 or t <= 0:
            return None
        if c[3] > 0:
            out.append((place, t, c))
    return out or None


_NUM_RE = re.compile(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$")


def _gnum(t):
    """A plain number as css.rs reads one (finite only), or None."""
    t = t.strip()
    if not _NUM_RE.match(t):
        return None
    v = float(t)
    return v if math.isfinite(v) else None


def _glen(t, em):
    """css.rs glen: a gradient length, ("p", percent), ("x", CSS px) or ("c", CSS px, percent) for
    a calc() of both, or None."""
    t = t.strip()
    low = t.lower()
    if low.startswith("calc(") and low.endswith(")"):
        r = _calc_lin(low[5:-1], em)
        if r is None or not (math.isfinite(r[0]) and math.isfinite(r[1])):
            return None
        return ("c", r[0], r[1])
    if t.endswith("%"):
        v = _gnum(t[:-1])
        return ("p", v) if v is not None else None
    v = _length(t, em, em)
    return ("x", v) if v is not None and math.isfinite(v) else None


def _angle_deg(t):
    """css.rs angle_deg: an angle in degrees (deg, grad, rad, turn), or None."""
    t = t.strip()
    for unit, k in (("deg", 1.0), ("grad", 0.9), ("rad", 180.0 / math.pi), ("turn", 360.0)):
        if t.endswith(unit):
            v = _gnum(t[:-len(unit)])
            return v * k if v is not None else None
    return None


def grads_of(v, em):
    """css.rs grads_of: background(-image)'s gradient layers, the top one first: dicts of dir
    (("deg", d) or ("corner", sx, sy)), radial (None or (circle, size, at x, at y)), repeating,
    stops [(colour, position or None)]."""
    out = []
    for li, layer in enumerate(_split_top(v or "", ",")):
        # the layer's picture: its gradient among the shorthand's other words (css.rs)
        img = _layer_image(layer)
        if img is None:
            continue
        low = img.lower()
        if low.startswith("repeating-linear-gradient("):
            rep_, radial, op = True, False, 25
        elif low.startswith("linear-gradient("):
            rep_, radial, op = False, False, 15
        elif low.startswith("repeating-radial-gradient("):
            rep_, radial, op = True, True, 25
        elif low.startswith("radial-gradient("):
            rep_, radial, op = False, True, 15
        else:
            continue
        body = _balanced(low, op, "(", ")")
        if body is None:
            continue
        args = _split_top(body[1:-1], ",")
        if not args:
            continue
        first_tok = (_split_top(args[0], " ") or [""])[0]
        d = ("deg", 180.0)
        shape = None
        if radial:
            circle, size, lens, at, seen = None, None, [], (("p", 50.0), ("p", 50.0)), False
            if parse_color(first_tok) is None:
                toks = _split_top(args[0], " ")
                cut = toks.index("at") if "at" in toks else len(toks)
                for t in toks[:cut]:
                    if t == "circle":
                        circle = True
                    elif t == "ellipse":
                        circle = False
                    elif t in ("closest-side", "farthest-side", "closest-corner", "farthest-corner"):
                        size = {"closest-side": "cs", "farthest-side": "fs", "closest-corner": "cc", "farthest-corner": "fc"}[t]
                    else:
                        g = _glen(t, em)
                        if g is not None:
                            lens.append(g)
                if cut < len(toks):
                    ps = toks[cut + 1:]

                    def kw(t):
                        return {"left": ("p", 0.0), "top": ("p", 0.0), "center": ("p", 50.0), "right": ("p", 100.0), "bottom": ("p", 100.0)}.get(t) or _glen(t, em)
                    if len(ps) == 1:
                        if ps[0] in ("top", "bottom"):
                            at = (("p", 50.0), kw(ps[0]) or ("p", 50.0))
                        else:
                            at = (kw(ps[0]) or ("p", 50.0), ("p", 50.0))
                    elif len(ps) >= 2:
                        a, b = (ps[1], ps[0]) if (ps[0] in ("top", "bottom") or ps[1] in ("left", "right")) else (ps[0], ps[1])
                        at = (kw(a) or ("p", 50.0), kw(b) or ("p", 50.0))
                seen = True
            if seen:
                args = args[1:]
            circle = (len(lens) == 1) if circle is None else circle
            if size is None:
                if len(lens) >= 2 and not circle:
                    size = ("L", lens[0], lens[1])
                elif lens:
                    size = ("L", lens[0], lens[0])
                else:
                    size = "fc"
            shape = (circle, size, at[0], at[1])
        elif args[0].startswith("to "):
            sx = sy = 0
            for w_ in args[0][3:].split():
                if w_ == "left":
                    sx = -1
                elif w_ == "right":
                    sx = 1
                elif w_ == "top":
                    sy = -1
                elif w_ == "bottom":
                    sy = 1
            d = {(0, -1): ("deg", 0.0), (1, 0): ("deg", 90.0), (0, 1): ("deg", 180.0), (-1, 0): ("deg", 270.0), (0, 0): ("deg", 180.0)}.get((sx, sy)) or ("corner", sx, sy)
            args = args[1:]
        else:
            a = _angle_deg(args[0])
            if a is not None:
                d = ("deg", a)
                args = args[1:]
        stops = []
        for a in args:
            toks = _split_top(a, " ")
            c = parse_color(toks[0]) if toks else None
            if c is None:
                continue
            ps = [g for g in (_glen(t, em) for t in toks[1:]) if g is not None][:2]
            if not ps:
                stops.append((c, None))
            elif len(ps) == 1:
                stops.append((c, ps[0]))
            else:
                stops.append((c, ps[0]))
                stops.append((c, ps[1]))
        if len(stops) >= 2:
            out.append({"dir": d, "radial": shape, "repeating": rep_, "stops": stops, "layer": li})
    return out


def text_shadows_of(v, em):
    """css.rs text_shadows_of: text-shadow's shadows [(x, y, blur CSS px, colour or None)], the
    first on top."""
    out = []
    low = (v or "").strip().lower()
    if low == "none":
        return out
    for part in _split_top(low, ","):
        lens, col, ok = [], None, True
        for t in _split_top(part.strip(), " "):
            c = parse_color(t)
            if c is not None:
                col = c
                continue
            ln = _length(t, em, em)
            if ln is not None:
                lens.append(ln)
                continue
            ok = False
            break
        if not ok or len(lens) < 2 or len(lens) > 3:
            continue
        if col is not None and col[3] <= 0:
            continue
        out.append((lens[0], lens[1], max(0.0, lens[2] if len(lens) > 2 else 0.0), col))
    return out


def grad_text(g):
    """css.rs grad_text: a gradient layer as text."""
    def gl(l):
        if l[0] == "c":
            return "c%.2f,%.2f" % (l[1], l[2])
        return ("p%.2f" % l[1]) if l[0] == "p" else ("x%.2f" % l[1])
    if g["radial"] is None:
        d = g["dir"]
        head = ("lin:deg=%.2f" % d[1]) if d[0] == "deg" else ("lin:corner=%d,%d" % (d[1], d[2]))
    else:
        circle, size, ax, ay = g["radial"]
        sz = ("L:%s,%s" % (gl(size[1]), gl(size[2]))) if isinstance(size, tuple) else size
        head = "rad:circle=%d|size=%s|at=%s,%s" % (1 if circle else 0, sz, gl(ax), gl(ay))
    stops = ["%d,%d,%d,%.2f@%s" % (c[0], c[1], c[2], c[3], gl(p) if p is not None else "-") for c, p in g["stops"]]
    return "%s|rep=%d|stops=%s|layer=%d" % (head, 1 if g["repeating"] else 0, ";".join(stops), g["layer"])


def _flat(t):
    """css.rs: a value's newlines, tabs and returns as spaces."""
    return t.replace("\n", " ").replace("\t", " ").replace("\r", " ")


def _layer_image(layer):
    """css.rs layer_image: a background layer's picture, the word of it that is a gradient or a
    url(), else None."""
    for t in _split_top(_flat(layer), " "):
        low = t.lower()
        if low.startswith("url(") or low.startswith(("linear-gradient(", "radial-gradient(", "repeating-linear-gradient(", "repeating-radial-gradient(")):
            return t
    return None


def _layer_color(layer):
    """css.rs layer_color: the colour a background shorthand's last layer gives, else None."""
    for t in _split_top(_flat(layer), " "):
        low = t.lower()
        if low.startswith("url(") or "gradient(" in low:
            continue
        c = parse_color(t)
        if c is not None:
            return c
    return None


# css.rs BG_GEO: a layer's geometry when nothing is said of it
BG_GEO = {"fit": 0, "w": None, "h": None, "x": (False, ("p", 0.0)), "y": (False, ("p", 0.0)), "rep": (0, 0), "origin": 0, "clip": 0, "fixed": False}


def _bg_size(t, em):
    """css.rs bg_size_of: (fit, w, h) or None."""
    low = t.strip().lower()
    if low == "cover":
        return (2, None, None)
    if low == "contain":
        return (1, None, None)
    ws = _split_top(low, " ")
    if not ws or len(ws) > 2:
        return None

    def one(w):
        if w == "auto":
            return (True, None)
        g = _glen(w, em)
        if g is None or (g[0] != "c" and g[1] < 0.0):
            return (False, None)
        return (True, g)
    a = one(ws[0])
    if not a[0]:
        return None
    b = (True, None)
    if len(ws) == 2:
        b = one(ws[1])
        if not b[0]:
            return None
    return (0, a[1], b[1])


def _bg_pos(ws, em):
    """css.rs bg_pos_of: ((far, len) across, (far, len) down) or None."""
    kws = ("left", "right", "top", "bottom", "center")
    mid = (False, ("p", 50.0))

    def val(w):
        if w in ("left", "top"):
            return (False, ("p", 0.0))
        if w in ("right", "bottom"):
            return (False, ("p", 100.0))
        if w == "center":
            return mid
        g = _glen(w, em)
        return (False, g) if g is not None else None
    if len(ws) == 1:
        w = ws[0]
        v_ = val(w)
        if v_ is None:
            return None
        return (mid, v_) if w in ("top", "bottom") else (v_, mid)
    if len(ws) == 2:
        a, b = ws[0], ws[1]
        swap = a in ("top", "bottom") or b in ("left", "right")
        h, vv = (b, a) if swap else (a, b)
        if h in ("top", "bottom") or vv in ("left", "right"):
            return None
        hx, vy = val(h), val(vv)
        if hx is None or vy is None:
            return None
        return (hx, vy)
    if len(ws) in (3, 4):
        pairs = []
        i = 0
        while i < len(ws):
            k = ws[i]
            if k not in kws:
                return None
            off = None
            if i + 1 < len(ws) and ws[i + 1] not in kws:
                if k == "center":
                    return None
                off = _glen(ws[i + 1], em)
                if off is None:
                    return None
                i += 1
            pairs.append((k, off))
            i += 1
        hx = vy = None
        for k, off in pairs:
            far = k in ("right", "bottom")
            v_ = (far, off) if off is not None else (False, ("p", 100.0 if far else 0.0))
            if k in ("left", "right"):
                if hx is not None:
                    return None
                hx = v_
            elif k in ("top", "bottom"):
                if vy is not None:
                    return None
                vy = v_
        for k, _o in pairs:
            if k == "center":
                if hx is None:
                    hx = mid
                elif vy is None:
                    vy = mid
                else:
                    return None
        return (hx if hx is not None else mid, vy if vy is not None else mid)
    return None


def _bg_rep(ws):
    """css.rs bg_rep_of: (across, down) of 0 repeat, 1 no-repeat, 2 round, 3 space, or None."""
    one = {"repeat": 0, "no-repeat": 1, "round": 2, "space": 3}
    if len(ws) == 1:
        if ws[0] == "repeat-x":
            return (0, 1)
        if ws[0] == "repeat-y":
            return (1, 0)
        k = one.get(ws[0])
        return (k, k) if k is not None else None
    if len(ws) == 2:
        a, b = one.get(ws[0]), one.get(ws[1])
        return (a, b) if a is not None and b is not None else None
    return None


def _layer_words(layer):
    """css.rs layer_words: a layer's words, lower case, each slash a word of its own."""
    out = []
    for t in _split_top(_flat(layer).lower(), " "):
        if "(" in t:
            out.append(t)
            continue
        parts = t.split("/")
        for j, part in enumerate(parts):
            if j:
                out.append("/")
            if part:
                out.append(part)
    return out


def _bg_layer_geo(layer, em):
    """css.rs bg_layer_geo: what one layer of the background shorthand says of its geometry."""
    g = dict(BG_GEO)
    pos, size, rep_ = [], [], []
    boxes = 0
    sizing = False
    for w in _layer_words(layer):
        if w == "/":
            sizing = True
            continue
        if sizing:
            if len(size) < 2 and (w in ("auto", "cover", "contain") or _glen(w, em) is not None):
                size.append(w)
                if w in ("cover", "contain"):
                    sizing = False
                continue
            sizing = False
        if w in ("repeat", "no-repeat", "repeat-x", "repeat-y", "round", "space"):
            rep_.append(w)
        elif w == "fixed":
            g["fixed"] = True
        elif w in ("scroll", "local"):
            pass
        elif w in ("border-box", "padding-box", "content-box"):
            o, c = {"border-box": (1, 0), "padding-box": (0, 1)}.get(w, (2, 2))
            if boxes == 0:
                g["origin"] = o
            g["clip"] = c
            boxes += 1
        elif w in ("left", "right", "top", "bottom", "center"):
            pos.append(w)
        elif "(" not in w and _glen(w, em) is not None:
            pos.append(w)
    xy = _bg_pos(pos, em)
    if xy is not None:
        g["x"], g["y"] = xy
    if size:
        sz = _bg_size(" ".join(size), em)
        if sz is not None:
            g["fit"], g["w"], g["h"] = sz
    r_ = _bg_rep(rep_)
    if r_ is not None:
        g["rep"] = r_
    return g


def _bg_geos(n, short, longs, em):
    """css.rs bg_geos: each of n background layers' geometry, top first: the shorthand's layer by
    layer, then what the longhands say (their lists repeated over the layers)."""
    shs = [_bg_layer_geo(l_, em) for l_ in (_split_top(short, ",") if short else [])]
    out = [dict(shs[i % len(shs)]) if shs else dict(BG_GEO) for i in range(n)]
    for k, v_ in enumerate(longs):
        if not v_:
            continue
        items = _split_top(v_, ",")
        if not items:
            continue
        for i, g in enumerate(out):
            item = _flat(items[i % len(items)]).lower()
            ws = _split_top(item, " ")
            if k == 0:
                sz = _bg_size(item, em)
                if sz is not None:
                    g["fit"], g["w"], g["h"] = sz
            elif k == 1:
                xy = _bg_pos(ws, em)
                if xy is not None:
                    g["x"], g["y"] = xy
            elif k == 2:
                r_ = _bg_rep(ws)
                if r_ is not None:
                    g["rep"] = r_
            elif k in (3, 4):
                b = {"border-box": 1, "padding-box": 0, "content-box": 2}.get(item.strip())
                if b is not None:
                    if k == 3:
                        g["origin"] = b
                    else:
                        g["clip"] = {1: 0, 0: 1}.get(b, 2)
            else:
                g["fixed"] = item.strip() == "fixed"
    return out


def geo_text(g):
    """css.rs geo_text: a layer's geometry as text."""
    def gl(l):
        if l is None:
            return "auto"
        if l[0] == "c":
            return "c%.2f,%.2f" % (l[1], l[2])
        return ("p%.2f" % l[1]) if l[0] == "p" else ("x%.2f" % l[1])

    def ax(a):
        return ("far:" if a[0] else "") + gl(a[1])
    return "fit=%d|size=%s,%s|at=%s,%s|rep=%d,%d|origin=%d|clip=%d|fixed=%d" % (
        g["fit"], gl(g["w"]), gl(g["h"]), ax(g["x"]), ax(g["y"]), g["rep"][0], g["rep"][1], g["origin"], g["clip"], 1 if g["fixed"] else 0)


def shadows_of(v, em, color, inner=False):
    """box-shadow: its outer shadows [(x, y, blur, spread CSS px, colour)], the first on top
    (with inner, its inset ones instead); the text colour when one names none (css.rs
    shadows_of)."""
    out = []
    low = (v or "").strip().lower()
    if low == "none":
        return out
    for part in _split_top(low, ","):
        lens, col, inset, ok = [], None, False, True
        for t in _split_top(part.strip(), " "):
            t = t.strip()
            if not t:
                continue
            if t == "inset":
                inset = True
                continue
            c = parse_color(t)
            if c is not None:
                col = c
                continue
            ln = _length(t, em, em)
            if ln is not None:
                lens.append(ln)
                continue
            ok = False
            break
        if not ok or inset != inner or len(lens) < 2 or len(lens) > 4:
            continue
        c = col if col is not None else (color if color is not None else (0, 0, 0, 1.0))
        if c[3] <= 0:
            continue
        out.append((lens[0], lens[1], max(0.0, lens[2]) if len(lens) > 2 else 0.0, lens[3] if len(lens) > 3 else 0.0, c))
    return out


def aspect_of(v):
    """aspect-ratio: (width over height, whether a picture's own shape comes first: "auto 16/9");
    None for auto alone or a ratio with a side not above zero (css.rs aspect_of)."""
    ws = v.strip().lower().split()
    auto = "auto" in ws
    rest = " ".join(w for w in ws if w != "auto")
    if not rest:
        return None
    if "/" in rest:
        k = rest.find("/")
        a, b = rest[:k].strip(), rest[k + 1:].strip()
    else:
        a, b = rest.strip(), "1"
    if "_" in a or "_" in b:
        return None  # Rust's number reading takes no digit separators
    try:
        a, b = float(a), float(b)
    except ValueError:
        return None
    if not (math.isfinite(a) and math.isfinite(b)) or a <= 0.0 or b <= 0.0:
        return None
    return (a / b, auto)


def drop_shadow_of(v, em, color):
    """filter: its drop shadow (x, y, blur CSS px, colour; the text colour when it names none),
    the first one written; None when it has none (css.rs drop_shadow_of)."""
    low = (v or "").strip().lower()
    at = low.find("drop-shadow(")
    if at < 0:
        return None
    rest = low[at + len("drop-shadow("):]
    depth, end = 0, None
    for i, ch in enumerate(rest):
        if ch == "(":
            depth += 1
        elif ch == ")":
            if depth == 0:
                end = i
                break
            depth -= 1
    if end is None:
        return None
    lens, col = [], None
    for t in _split_top(rest[:end].strip(), " "):
        t = t.strip()
        if not t:
            continue
        c = parse_color(t)
        if c is not None:
            col = c
            continue
        ln = _length(t, em, em)
        if ln is None:
            return None
        lens.append(ln)
    if len(lens) < 2 or len(lens) > 3:
        return None
    c = col if col is not None else (color if color is not None else (0, 0, 0, 1.0))
    if c[3] <= 0:
        return None
    return (lens[0], lens[1], max(0.0, lens[2]) if len(lens) > 2 else 0.0, c)


class _PseudoEl(object):
    """What a ::before or ::after is styled as: no tag of an element, no attributes."""
    tag = "::pseudo"
    a = {}
    up = None
    kids = ()


_PSEUDO_EL = _PseudoEl()


def generated(v, attrs):
    """The text a pseudo-element's content generates, or None when it generates no box
    (css.rs generated): its strings joined with their escapes read, attr(name) the element's
    attribute; counters and quotes give nothing."""
    if v is None:
        return None
    t = v.strip()
    low = t.lower()
    if not low or low in ("none", "normal"):
        return None
    out, i, any_ = [], 0, False
    n = len(t)
    while i < n:
        c = t[i]
        if c in "\"'":
            q = c
            i += 1
            while i < n and t[i] != q:
                if t[i] == "\\" and i + 1 < n:
                    i += 1
                    hx = ""
                    while i < n and len(hx) < 6 and t[i] in "0123456789abcdefABCDEF":
                        hx += t[i]
                        i += 1
                    if not hx:
                        if t[i] != "\n":
                            out.append(t[i])
                        i += 1
                    else:
                        u = int(hx, 16)
                        if 0 < u <= 0x10FFFF and not (0xD800 <= u <= 0xDFFF):
                            out.append(chr(u))
                        if i < n and t[i] in " \t\n":
                            i += 1
                    continue
                out.append(t[i])
                i += 1
            i += 1
            any_ = True
        elif c.isspace():
            i += 1
        else:
            start, depth = i, 0
            while i < n and (depth > 0 or not t[i].isspace()):
                if t[i] == "(":
                    depth += 1
                elif t[i] == ")":
                    depth -= 1
                i += 1
            wl = t[start:i].lower()
            if wl.startswith("attr(") and wl.endswith(")"):
                name = wl[5:-1].strip()
                for ak, av in (attrs or {}).items():
                    if ak.lower() == name:
                        out.append(av)
                        break
                any_ = True
            elif wl.startswith("counter") or wl.endswith("quote") or wl.startswith("url("):
                any_ = True
    return "".join(out) if any_ else None


def _font_resets(out, imp, ua):
    """The font shorthand sets every part of the font: what was said of its parts before it
    gives way, unless that was important and the shorthand is not (css.rs font_resets)."""
    for p in ("font-size", "font-family", "font-weight", "font-style", "line-height"):
        if p in out and (imp or not out[p][1]):
            del out[p]
            ua.discard(p)


def _bg_resets(out, imp, ua):
    """The background shorthand sets every part of the background: what was said of its parts
    before it gives way, unless that was important and the shorthand is not (css.rs bg_resets)."""
    for p in ("background-image", "background-color", "background-size", "background-position", "background-repeat",
              "background-attachment", "background-origin", "background-clip"):
        if p in out and (imp or not out[p][1]):
            del out[p]
            ua.discard(p)


def _meta_scheme(el):
    """The page's <meta name="color-scheme"> content (the first in the document), or None
    (css.rs compute_all)."""
    top = el
    while top.up is not None:
        top = top.up
    stack = [top]
    while stack:
        n = stack.pop()
        if n.tag == "meta" and (n.a.get("name") or "").strip().lower() == "color-scheme":
            return n.a.get("content")
        stack.extend(reversed([k for k in n.kids if isinstance(k, _El)]))
    return None


class Styler(object):
    """The page's cascade over the parsed tree; computed lazily per element."""

    def __init__(self, sheets):
        self.t0 = time.time()
        self.buckets = {"id": {}, "class": {}, "tag": {}, "any": []}
        self.memo = {}
        self.over_budget = False
        # this page's rem: the initial 16px until its root element is styled
        self.rem = ROOT_PX
        self.rooted = False
        _REM[0] = ROOT_PX
        order = 0
        ua_rules = parse_css(UA_CSS, 0)
        self.ua_orders = set(o for _h, _d, o in ua_rules)
        order = len(ua_rules)
        for head, decls, o in ua_rules:
            for sel in _split_top(head):
                ps = parse_selector(sel)
                if ps is None:
                    continue
                parts, spec = ps
                last = parts[-1][0]
                rule = (parts, spec, o, decls)
                if last["tag"]:
                    self.buckets["tag"].setdefault(last["tag"], []).append(rule)
                else:
                    self.buckets["any"].append(rule)
        for text in sheets:
            for head, decls, o in parse_css(text, order):
                order = max(order, o + 1)
                for sel in _split_top(head):
                    ps = parse_selector(sel)
                    if ps is None:
                        continue
                    parts, spec = ps
                    last = parts[-1][0]
                    rule = (parts, spec, o, decls)
                    if last["ids"]:
                        self.buckets["id"].setdefault(last["ids"][0], []).append(rule)
                    elif last["classes"]:
                        self.buckets["class"].setdefault(last["classes"][0], []).append(rule)
                    elif last["tag"]:
                        self.buckets["tag"].setdefault(last["tag"], []).append(rule)
                    else:
                        self.buckets["any"].append(rule)

    def fresh(self):
        """The same parsed rules, a new page: empty memo, new time budget."""
        other = Styler.__new__(Styler)
        other.buckets = self.buckets
        other.ua_orders = self.ua_orders
        other.memo = {}
        other.t0 = time.time()
        other.over_budget = False
        other.rem = ROOT_PX
        other.rooted = False
        _REM[0] = ROOT_PX
        return other

    def _declared(self, el):
        return self._declared_all(el)[0]

    def _declared_all(self, el):
        """The element's declared values, and those of its ::before and ::after (None when no
        rule names one) (css.rs declared_all)."""
        cands = list(self.buckets["any"])
        cands += self.buckets["tag"].get(el.tag, [])
        if el.a.get("id"):
            cands += self.buckets["id"].get(el.a["id"], [])
        for c in el.a.get("class", "").split():
            cands += self.buckets["class"].get(c, [])
        hits = []
        pe_hits = ([], [])
        seen = set()
        for parts, spec, o, decls in cands:
            key = (id(parts), o)
            if key in seen:
                continue
            seen.add(key)
            if _matches(el, parts):
                pe = parts[-1][0].get("pe", 0)
                if pe:
                    pe_hits[pe - 1].append((spec, o, decls))
                else:
                    hits.append((spec, o, decls))
        pes = [None, None]
        for k in (0, 1):
            if pe_hits[k]:
                pe_hits[k].sort(key=lambda h: (h[1] not in self.ua_orders, h[0], h[1]))
                pout = {}
                for _spec, _o, decls in pe_hits[k]:
                    for n_, (v_, imp) in decls.items():
                        if imp or not pout.get(n_, (None, False))[1]:
                            pout[n_] = (v_, imp)
                pes[k] = dict((n_, v_) for n_, (v_, _i) in pout.items())
        hits.sort(key=lambda h: (h[1] not in self.ua_orders, h[0], h[1]))  # the browser's own sheet first, always
        out = {}
        self.last_ua = set()
        # an svg's and an image's width and height attributes: under every author rule
        # (css.rs pres_hints)
        hints = _pres_hints(el)
        hinted = not hints

        def apply_hints():
            for k, v in hints:
                if not out.get(k, (None, False))[1]:
                    out[k] = (v, False)
                self.last_ua.discard(k)

        for spec, o, decls in hits:
            if o not in self.ua_orders and not hinted:
                apply_hints()
                hinted = True
            for k, (v, imp) in decls.items():
                if imp or not out.get(k, (None, False))[1]:
                    out[k] = (v, imp)
                    if o in self.ua_orders:
                        self.last_ua.add(k)
                    else:
                        self.last_ua.discard(k)
                    if k == "font":
                        _font_resets(out, imp, self.last_ua)
                    if k == "background":
                        _bg_resets(out, imp, self.last_ua)
        if not hinted:
            apply_hints()
        inline = el.a.get("style")
        if inline:
            for d in _split_decls(inline):
                if ":" in d:
                    k, v = d.split(":", 1)
                    k, v = k.strip().lower(), v.strip()
                    imp = v.lower().endswith("!important")
                    if imp:
                        v = v[:-10].strip()
                    if (k.startswith("--") or k in STYLED) and (imp or not out.get(k, (None, False))[1]):
                        out[k] = (v, imp)
                        if k == "font":
                            _font_resets(out, imp, self.last_ua)
                        elif k == "background":
                            _bg_resets(out, imp, self.last_ua)
        return dict((k, v) for k, (v, _i) in out.items()), pes

    ROOT_STYLE = {"vars": {}, "font-size": ROOT_PX, "font-weight": 400, "bg_eff": (0, 0, 0, 1.0)}  # no colour: the theme's until the page sets one

    def style(self, el):
        """Computed style: custom properties, inherited values, colours (r,g,b,a), px numbers.
        Ancestors are computed top-down without recursion, so any nesting depth is safe."""
        if el is None or el.tag == "root":
            return Styler.ROOT_STYLE
        k = id(el)
        if k in self.memo:
            _REM[0] = self.rem
            return self.memo[k]
        chain, n = [], el
        while n is not None and n.tag != "root" and id(n) not in self.memo:
            chain.append(n)
            n = n.up
        for node in reversed(chain):
            up = node.up
            top = up is None or up.tag == "root"
            parent = Styler.ROOT_STYLE if top else self.memo[id(up)]
            _REM[0] = self.rem
            self.memo[id(node)] = self._compute(node, parent)
            if top and not self.rooted and node.tag == "html":
                # the root element's own font size is the page's rem from here on
                self.rooted = True
                fs = self.memo[id(node)].get("font-size", ROOT_PX)
                self.rem = fs if fs and fs > 0 else ROOT_PX
        _REM[0] = self.rem
        return self.memo[k]

    def _compute(self, el, parent):
        """The element's computed style, with the boxes its ::before and ::after generate
        (st["before"], st["after"]: their styles, each with its text in "gen") (css.rs compute)."""
        if time.time() - self.t0 > STYLE_BUDGET_S:
            self.over_budget = True
        if self.over_budget:
            decl, pes = {}, [None, None]
        else:
            decl, pes = self._declared_all(el)
        ua = getattr(self, "last_ua", set()) if decl else set()
        st = self._compute_from(el, parent, decl, ua)
        own = dict(st)
        for k, pd in enumerate(pes):
            if pd is None:
                continue
            ps = self._compute_from(_PSEUDO_EL, own, pd, set())
            text = generated(ps.get("content"), el.a)
            if text is None or ps.get("display") == "none":
                continue
            ps["gen"] = text
            st["before" if k == 0 else "after"] = ps
        return st

    def _compute_from(self, el, parent, decl, ua):
        """The computed style from declared values, given the parent's (el: its tag and
        attributes say which are form controls)."""
        k = id(el)
        st = {"vars": dict(parent["vars"])}
        if parent.get("fs_set"):
            st["fs_set"] = True
        for p in INHERITED:
            if p in parent:
                st[p] = parent[p]
        if parent.get("inert"):
            st["inert"] = True  # pointer-events is inherited: taps pass through the whole subtree
        if parent.get("nowrap"):
            st["nowrap"] = True  # white-space is inherited: the text stays on one line
        if parent.get("ws"):
            st["ws"] = parent["ws"]  # and the white space it keeps (css.rs Computed.ws)
        if parent.get("wrap_any"):
            st["wrap_any"] = True  # overflow-wrap and word-break are inherited
        for p in ("collapse", "spacing", "caption-bottom"):
            if p in parent:
                st[p] = parent[p]  # border-collapse, border-spacing and caption-side are inherited
        for p in ("ff", "italic", "ls", "tsh", "deco", "deco-c", "lh-f", "line-height", "lst"):
            if p in parent:
                st[p] = parent[p]  # font family, style, letter-spacing and line height are inherited; decorations reach the text inside
        if "accent" in parent:
            st["accent"] = parent["accent"]  # accent-color is inherited
        if parent.get("dark"):
            st["dark"] = True  # color-scheme is inherited
        for name, v in decl.items():
            if name.startswith("--"):
                st["vars"][name] = v
        val = dict((n, _env(self._var(v, st["vars"], 0))) for n, v in decl.items() if not n.startswith("--"))
        # a border whose var() names a property never set (no fallback) is invalid where it is
        # computed: unset, so none, as a browser takes it (css.rs)
        for n_ in ("border", "border-top", "border-right", "border-bottom", "border-left"):
            if n_ in val and val[n_] is None:
                val[n_] = "none"
        if val.get("content"):
            st["content"] = val["content"]  # what a pseudo-element generates
        svgp = dict((k, val[k]) for k in SVG_PAINT if val.get(k))
        if svgp:
            st["svg"] = svgp
        if "font" in val and "font-size" not in val:
            fm = re.search(r"((?:\d+(?:\.\d+)?|\.\d+)(?:px|rem|em|%|pt))", val["font"] or "")
            if fm:
                val["font-size"] = fm.group(1)
            if re.search(r"\bbold\b|\b[6-9]00\b", val["font"] or ""):
                val.setdefault("font-weight", "700")
        if "font" in val:
            # the shorthand's family (after its size and line height) and its style
            # (the page's shorthand wins over the browser's own longhand: code's monospace, em's
            # italic; and it sets the style either way)
            wins = "font" not in ua
            fam = re.search(r"(?:\d+(?:\.\d+)?|\.\d+)(?:px|rem|em|%|pt)(?:\s*/\s*\S+)?\s+(.+)$", (val["font"] or "").strip())
            if fam and ("font-family" not in val or ("font-family" in ua and wins)):
                val["font-family"] = fam.group(1)
            # (font: inherit says nothing of the style: it is the parent's, as the rest is)
            if (val["font"] or "").strip().lower() != "inherit" and ("font-style" not in val or ("font-style" in ua and wins)):
                val["font-style"] = "italic" if re.search(r"\b(?:italic|oblique)\b", (val["font"] or "").lower()) else "normal"
            flh = re.search(r"(?:\d+(?:\.\d+)?|\.\d+)(?:px|rem|em|%|pt)\s*/\s*(\S+)", val["font"] or "")
            if flh and "line-height" not in val:
                val["line-height"] = flh.group(1)
            elif "line-height" not in val and re.search(r"((?:\d+(?:\.\d+)?|\.\d+)(?:px|rem|em|%|pt))", val["font"] or ""):
                # the shorthand sets every part of the font: with no line height of its own the
                # line height is the font's again, not the one handed down
                val["line-height"] = "normal"
        pfs = parent.get("font-size", ROOT_PX)
        if val.get("font-size"):
            fv = val["font-size"].strip().lower()
            px = FONT_KEYWORDS.get(fv) if fv in FONT_KEYWORDS else _length(fv, pfs, pfs)
            if fv == "smaller":
                px = pfs / 1.2
            elif fv == "larger":
                px = pfs * 1.2
            if px and 6 <= px <= 200:
                st["font-size"] = px
                if "font-size" not in ua:
                    st["fs_set"] = True  # the page itself sized this text (or an ancestor)
        ctl = el.tag in ("button", "input", "select", "textarea")
        font_inherit = (val.get("font") or "").strip().lower() == "inherit"
        if ctl and not font_inherit and "font-size" not in val:
            # a form control's text is the browser's own size (font: -webkit-small-control), not
            # its parent's: what its em lengths are of, and what is handed down inside it
            st["font-size"] = CONTROL_PX
        if val.get("font-weight"):
            w = val["font-weight"].strip().lower()
            st["font-weight"] = {"bold": 700, "bolder": 700, "normal": 400, "lighter": 300}.get(w) or (
                int(w) if w.isdigit() else st.get("font-weight", 400))
        if val.get("text-transform"):
            tt = val["text-transform"].strip().lower()
            if tt in ("initial", "none"):
                st.pop("text-transform", None)
            elif tt not in ("inherit", "unset"):
                st["text-transform"] = tt
        if val.get("text-align"):
            ta = val["text-align"].strip().lower()
            if ta == "initial":
                st.pop("text-align", None)
            elif ta not in ("inherit", "unset"):
                st["text-align"] = ta
        if val.get("color"):
            cv = val["color"].strip().lower()
            c = parent.get("color") if cv in ("inherit", "currentcolor") else parse_color(cv)
            if c is not None:
                st["color"] = c
        if st.get("color") is not None:
            for n_ in val:
                if val[n_] and (n_.startswith(("border", "background", "outline")) or n_ in ("box-shadow", "text-shadow")):
                    val[n_] = _with_current(val[n_], st["color"])
        # color-scheme: dark where the page offers dark (the panel prefers dark); html's from the
        # page's <meta name="color-scheme"> where no rule says; html's dark: the page's text
        # white unless the page colours it (css.rs)
        cs_ = val.get("color-scheme")
        if cs_ is None and el.tag == "html":
            cs_ = _meta_scheme(el)
        if cs_ is not None:
            ws_ = _words(cs_.lower())
            if ws_ and ws_[0] in ("inherit", "unset"):
                dk_ = bool(parent.get("dark"))
            else:
                dk_ = "dark" in ws_
            if dk_:
                st["dark"] = True
            else:
                st.pop("dark", None)
        if el.tag == "html" and st.get("dark") and val.get("color") is None:
            st["color"] = (255, 255, 255, 1.0)
        # accent-color: auto is the browser's own (none here); currentColor is the text's (css.rs)
        if val.get("accent-color"):
            av = val["accent-color"].strip().lower()
            if av in ("auto", "initial"):
                ac = None
            elif av in ("inherit", "unset"):
                ac = parent.get("accent")
            elif av == "currentcolor":
                ac = st.get("color")
            else:
                ac = parse_color(av)
                if ac is None:
                    ac = st.get("accent")
            if ac is None:
                st.pop("accent", None)
            else:
                st["accent"] = ac
        # text: the font family (sans, mono, serif), italic, letter-spacing (CSS px), the lines
        # drawn with it (underline 1, line-through 2, overline 4) and their colour
        if val.get("font-family"):
            fv = val["font-family"].strip().lower()
            if fv != "inherit":
                st["ff"] = _family_of(fv)
        # the lengths after this in "ch" are of this element's face (css.rs)
        _CH[0] = CH_OF[min(2, st.get("ff", 0) or 0)]
        if val.get("font-style"):
            fs_ = val["font-style"].strip().lower()
            if fs_ in ("italic", "oblique") or fs_.startswith("oblique"):
                st["italic"] = True
            elif fs_ == "normal":
                st.pop("italic", None)
        if val.get("text-shadow"):
            if val["text-shadow"].strip() != "inherit":
                tsh = text_shadows_of(val["text-shadow"], st.get("font-size", ROOT_PX))
                if tsh:
                    st["tsh"] = tsh
                else:
                    st.pop("tsh", None)
        if val.get("letter-spacing"):
            lv = val["letter-spacing"].strip().lower()
            if lv == "normal":
                st.pop("ls", None)
            elif lv != "inherit":
                lx = _length(lv, st.get("font-size", ROOT_PX), st.get("font-size", ROOT_PX))
                if lx is not None:
                    st["ls"] = lx
        dline = val.get("text-decoration-line") or val.get("text-decoration")
        if dline:
            words = _words(dline.lower())
            bits = sum(b for w_, b in (("underline", 1), ("line-through", 2), ("overline", 4)) if w_ in words)
            dc = parse_color(val["text-decoration-color"].strip().lower()) if val.get("text-decoration-color") else None
            if dc is None and val.get("text-decoration"):
                for w_ in _words(val["text-decoration"].lower()):
                    if w_ not in ("underline", "line-through", "overline", "none", "solid", "double", "dotted", "dashed", "wavy"):
                        dc = parse_color(w_) or dc
            if bits:
                st["deco"] = st.get("deco", 0) | bits
                st["deco-c"] = dc or st.get("color")
        bg = None
        # the page said this box has no background of its own (background: none, transparent):
        # a control then has no face of its own either
        said = [(val.get(n) or "").strip().lower() for n in ("background-color", "background")]
        if any(x in ("none", "transparent", "none transparent", "transparent none", "0 0", "rgba(0,0,0,0)", "rgba(0, 0, 0, 0)") for x in said):
            st["bg-none"] = True
        # each background layer's size, place and repeat (css.rs bg_geos): where it has a picture
        short_ = val.get("background")
        imgs_ = val.get("background-image") or short_
        layers_ = _split_top(imgs_, ",") if imgs_ else []
        # (a box whose colour alone is clipped to its content box: its one layer's too)
        clipped_ = val.get("background-clip") is not None or (short_ is not None and "content-box" in short_.lower())
        n_ = 1 if (not layers_ and clipped_) else len(layers_)
        if n_ > 0 and (clipped_ or any(_layer_image(l_) is not None for l_ in layers_)):
            st["bg-geo"] = _bg_geos(n_, short_, [val.get(k_) for k_ in ("background-size", "background-position", "background-repeat", "background-origin", "background-clip", "background-attachment")], st.get("font-size", ROOT_PX))
        # the gradient layers (background-image's, else the shorthand's) and the colour under
        # them; the shorthand first: a longhand left beside it after the cascade was said after
        # it, and wins (css.rs)
        grads, bgc = [], None
        for name in ("background", "background-color", "background-image"):
            if val.get(name):
                if name == "background-color":
                    bgc = _first_color(val[name])
                elif name == "background":
                    grads = grads_of(val[name], st.get("font-size", ROOT_PX))
                    last = (_split_top(val[name], ",") or [""])[-1]
                    bgc = _layer_color(last)
                if name == "background-image":
                    if line_pattern(val[name], st.get("font-size", ROOT_PX)) is not None:
                        # lines tiled over the box (a grid): its layers drawn in their tiles, the
                        # box's colour still its own (not one gradient across it) (css.rs)
                        grads = grads_of(val[name], st.get("font-size", ROOT_PX))
                        continue
                    grads = grads_of(val[name], st.get("font-size", ROOT_PX))
                    # one gradient across the box only when its top layer is a plain linear one
                    # (a repeating or radial layer, a texture, is not drawn)
                    top = (_split_top(val[name], ",") or [""])[0]
                    if not top.strip().lower().startswith("linear-gradient("):
                        continue
                    g = _gradient(top)
                    if g is not None:
                        st["grad"] = g
                        bg = None
                    continue
                g = _gradient(val[name])
                if g is not None:
                    st["grad"] = g
                    bg = None
                    continue
                c = _first_color(val[name])
                if c is not None and name != "background-image":
                    bg = c
                    st.pop("grad", None)
        if grads:
            st["grads"] = grads
        if bgc is not None and bgc[3] > 0:
            st["bgc"] = bgc
        if st.get("grad"):
            c1, c2, d = st["grad"]
            if c1[3] < 1 or c2[3] < 1:
                # a gradient with a see-through end keeps one colour and how see-through it is
                # (its ends weighed by how solid each is): a layer laid over the page is mixed
                # into what is under it, not painted as a solid wall
                wsum = c1[3] + c2[3]
                st["bga"] = (tuple(int(round((c1[i] * c1[3] + c2[i] * c2[3]) / wsum)) for i in range(3)) + (wsum / 2.0,)) if wsum > 0 else (0, 0, 0, 0.0)
            c1 = _over(c1, parent["bg_eff"]) if c1[3] < 1 else c1
            c2 = _over(c2, parent["bg_eff"]) if c2[3] < 1 else c2
            st["grad"] = (c1, c2, d)
            mid = tuple((c1[i] + c2[i]) // 2 for i in range(3)) + (1.0,)
            st["bg"] = mid  # for legibility checks under it
            st["bg_eff"] = mid
        elif bg is not None and bg[3] > 0:
            if bg[3] < 1:
                st["bga"] = bg  # the see-through colour as written, for a layer laid over the page
            st["bg"] = _over(bg, parent["bg_eff"]) if bg[3] < 1 else bg
            st["bg_eff"] = st["bg"]
        else:
            st["bg_eff"] = parent["bg_eff"]
        bw, bc = None, None
        if val.get("border"):
            b = val["border"].strip().lower()
            if b in ("none", "0", "0px"):
                bw = 0
            else:
                lm = re.search(r"(\d+(?:\.\d+)?)px", b)
                bw = float(lm.group(1)) if lm else 1.0
                bc = _first_color(b)
        if val.get("border-width"):
            bw = _length(_words(val["border-width"])[0], st.get("font-size", ROOT_PX), pfs)
        if val.get("border-color"):
            bc = _first_color(val["border-color"])
        if val.get("border-style", "").strip().lower() in ("none", "hidden"):
            bw = 0
        if bw and bc is not None and bc[3] > 0:
            st["bd"] = _over(bc, st["bg_eff"]) if bc[3] < 1 else bc
        # each side's colour (top, right, bottom, left): the border's, then border-color's one to
        # four, then a side's own (its shorthand, then its -color); none said: the text's colour
        cur = st.get("color")
        sc4 = [None, None, None, None]
        if val.get("border"):
            c0 = _first_color(val["border"].strip().lower())
            sc4 = [c0 or cur] * 4
        if val.get("border-color"):
            cs = [parse_color(w_) for w_ in _words(val["border-color"].lower())]
            if cs and len(cs) <= 4 and all(c is not None for c in cs):
                sc4 = [cs[0], cs[1 % len(cs)], cs[2 % len(cs)] if len(cs) > 2 else cs[0], cs[3] if len(cs) > 3 else cs[1 % len(cs)]]
        for i, side in enumerate(("top", "right", "bottom", "left")):
            if val.get("border-" + side):
                sc4[i] = _first_color(val["border-" + side].strip().lower()) or cur
            if val.get("border-%s-color" % side):
                c = parse_color(val["border-%s-color" % side].strip().lower())
                if c is not None:
                    sc4[i] = c
        if any(c is not None for c in sc4):
            st["bd4"] = [(_over(c, st["bg_eff"]) if c[3] < 1 else c) if (c is not None and c[3] > 0) else None for c in sc4]
        if val.get("border-radius"):
            first = _words(val["border-radius"])[0].split("/")[0]
            st.pop("rp", None)
            pc = None
            if first.endswith("%"):
                try:
                    pc = float(first[:-1].strip())
                except ValueError:
                    pc = None
                if pc is not None and (pc != pc or pc in (float("inf"), float("-inf"))):
                    pc = None
            if pc is not None:
                # a percentage is of the box: half makes a circle of a square, a pill of a bar
                st.pop("r", None)
                rp = max(0, min(50, int(round(pc))))
                if rp:
                    st["rp"] = rp
            else:
                r = _length(first, st.get("font-size", ROOT_PX), 0)
                if r is not None:
                    st["r"] = max(0, min(64, int(round(r))))
        if (val.get("display") or "").strip().lower() == "none" or (val.get("visibility") or "").strip().lower() == "hidden":
            st["hidden"] = True
        pos = (val.get("position") or "").strip().lower()
        if pos in ("fixed", "sticky"):
            st["fixed"] = True  # an overlay pinned to the screen: the page's chrome, not its content
        if pos in ("fixed", "sticky", "absolute", "relative"):
            st["position"] = pos  # the layout engine places it: out of the flow, pinned, kept in view, or nudged
            # inset: top right bottom left (1 to 4 values, as margin); a side of its own wins
            ins = _words(val.get("inset") or "")
            from_inset = {}
            if ins:
                i_t = ins[0]
                i_r = ins[1] if len(ins) > 1 else i_t
                i_b = ins[2] if len(ins) > 2 else i_t
                i_l = ins[3] if len(ins) > 3 else i_r
                from_inset = {"top": i_t, "right": i_r, "bottom": i_b, "left": i_l}
            for side in ("top", "right", "bottom", "left"):
                raw = val.get(side) or from_inset.get(side)
                if raw:
                    x = _box_len(raw, st.get("font-size", ROOT_PX))
                    if x is not None and x != "auto":
                        st["pos-" + side] = x
            zi = (val.get("z-index") or "").strip()
            if re.match(r"^[+-]?\d+$", zi):
                st["z"] = int(zi)
        tr = (val.get("transform") or "").strip().lower()
        if tr and tr != "none":
            ops = _transform_ops(tr, st.get("font-size", ROOT_PX))
            if ops is not None and not _moves_only(ops):
                # more than a move: drawn through its matrix where the box is drawn (css.rs)
                st["tf"] = ops
            else:
                t_x, t_y = _translate_of(tr, st.get("font-size", ROOT_PX))
                if t_x is not None:
                    st["tx"] = t_x
                if t_y is not None:
                    st["ty"] = t_y
        if val.get("transform-origin"):
            o = _origin_of(val["transform-origin"], st.get("font-size", ROOT_PX), True)
            if o is not None:
                st["tfo"] = o
            else:
                st.pop("tfo", None)
        if val.get("perspective"):
            d_ = val["perspective"].strip().lower()
            pv = None if d_ == "none" else _length(d_, st.get("font-size", ROOT_PX), 0)
            if pv is not None and pv > 0:
                st["persp"] = pv
            else:
                st.pop("persp", None)
        if val.get("perspective-origin"):
            o = _origin_of(val["perspective-origin"], st.get("font-size", ROOT_PX), False)
            if o is not None:
                st["pso"] = (o[0], o[1])
            else:
                st.pop("pso", None)
        if val.get("backface-visibility"):
            st["bfh"] = val["backface-visibility"].strip().lower() == "hidden"
        if val.get("transform-style"):
            st["p3d"] = val["transform-style"].strip().lower() == "preserve-3d"
        if val.get("resize"):
            st["resize-none"] = val["resize"].strip().lower() == "none"
        if val.get("aspect-ratio"):
            ar = aspect_of(val["aspect-ratio"])
            if ar is None:
                st.pop("aspect", None)
            else:
                st["aspect"] = ar
        app = val.get("appearance") or val.get("-webkit-appearance")
        if app:
            st["app-none"] = app.strip().lower() == "none"
        if val.get("display"):
            st["display"] = val["display"].strip().lower()
        flow = (val.get("flex-flow") or "").lower()
        st["flex-direction"] = (val.get("flex-direction") or ("column" if "column" in flow else "row")).strip().lower()
        st["flex-wrap"] = (val.get("flex-wrap") or ("wrap" if "wrap" in flow and "nowrap" not in flow else "nowrap")).strip().lower()
        if val.get("order"):
            # where it goes among its flex or grid container's items (css.rs)
            try:
                st["order"] = int(val["order"].strip())
            except ValueError:
                pass
        if val.get("scroll-snap-type"):
            # a scroller that settles on its items sideways: 1 proximity, 2 mandatory (css.rs)
            w = val["scroll-snap-type"].lower().split()
            if w and w[0] in ("x", "both", "inline"):
                st["snap-x"] = 2 if "mandatory" in w else 1
        if val.get("scroll-snap-align"):
            # the edge of an item it settles on sideways: two values down then across (css.rs)
            w = val["scroll-snap-align"].lower().split()
            al = {"start": 1, "center": 2, "end": 3}.get(w[1] if len(w) > 1 else (w[0] if w else ""), 0)
            if al:
                st["snap-al"] = al
        flex = _flex_parts(val["flex"]) if val.get("flex") else None
        if flex:
            st["grow"] = flex[0]
        if val.get("flex-grow"):
            try:
                st["grow"] = max(0.0, float(val["flex-grow"].split()[0]))
            except (ValueError, IndexError):
                pass
        if val.get("grid-template-columns"):
            st["grid"] = val["grid-template-columns"].strip()
        if val.get("grid-template-rows"):
            st["grid-rows"] = val["grid-template-rows"].strip().lower()
        if val.get("grid-row") or val.get("grid-row-start"):
            st["grid-row"] = (val.get("grid-row") or val.get("grid-row-start")).strip().lower()
        # a box that clips or scrolls sideways (overflow-x, or overflow's first value)
        ov = (val.get("overflow-x") or "").strip().lower() or (val.get("overflow") or "").strip().split(" ")[0].lower()
        if ov in ("auto", "scroll", "hidden", "clip"):
            st["ovx"] = ov
        # ... and down the page (overflow-y, or overflow's second value, or its only one)
        ovs = (val.get("overflow") or "").strip().lower().split()
        oy = (val.get("overflow-y") or "").strip().lower() or (ovs[1] if len(ovs) > 1 else (ovs[0] if ovs else ""))
        if oy in ("auto", "scroll", "hidden", "clip"):
            st["ovy"] = oy
        # a box that is there but shows nothing: faded to nothing with no animation to bring it
        # back, or scaled to nothing (a drawer, a toast, a tooltip waiting to be opened); it keeps
        # its place and cannot be tapped
        if _invisible_style(val):
            st["invisible"] = True
        # partly faded: drawn, then mixed into what is under it by this much
        fade = _fade_of(val.get("opacity"))
        if fade:
            st["fade"] = fade
        pe = (val.get("pointer-events") or "").strip().lower()
        if pe == "none":
            st["inert"] = True
        elif pe:
            st.pop("inert", None)
        ws = (val.get("white-space") or "").strip().lower()
        if ws in ("nowrap", "pre"):
            st["nowrap"] = True
        elif ws:
            st.pop("nowrap", None)
        if ws:
            # the white space it keeps: 2 spaces and line ends (pre), 3 the same wrapping
            # (pre-wrap, break-spaces), 4 line ends alone (pre-line) (css.rs)
            keep = {"pre": 2, "pre-wrap": 3, "break-spaces": 3, "pre-line": 4}.get(ws, 0)
            if keep:
                st["ws"] = keep
            else:
                st.pop("ws", None)
        # a word too long for its line may be cut there (else it is kept whole, as a browser's)
        for k_ in ("overflow-wrap", "word-wrap", "word-break"):
            wv = (val.get(k_) or "").strip().lower()
            if wv in ("anywhere", "break-word", "break-all"):
                st["wrap_any"] = True
            elif wv in ("normal", "keep-all"):
                st.pop("wrap_any", None)
        if (val.get("text-overflow") or "").strip().lower() == "ellipsis":
            st["ellipsis"] = True  # a line cut short at the box's edge ends in an ellipsis
        # a list item's marker (inherited): disc, circle, square, decimal or none (the shorthand's
        # first word that names one)
        lt_, sh_ = val.get("list-style-type"), val.get("list-style")
        lsv = sh_ if (sh_ and (not lt_ or ("list-style-type" in ua and "list-style" not in ua))) else (lt_ or sh_)
        if lsv:
            for w_ in _words(lsv.lower()):
                if w_ in LIST_TYPES:
                    st["lst"] = w_
                    break
        # tables: a cell's vertical-align (inherit: its row's), how the borders meet, the space
        # between cells, fixed column widths, a caption under the table
        va = (val.get("vertical-align") or "").strip().lower()
        if va == "inherit":
            if parent.get("valign"):
                st["valign"] = parent["valign"]
        elif va:
            st["valign"] = va
        bcol = (val.get("border-collapse") or "").strip().lower()
        if bcol == "collapse":
            st["collapse"] = True
        elif bcol:
            st.pop("collapse", None)
        bsp = _words(val.get("border-spacing") or "")
        if bsp:
            hs = _length(bsp[0], st.get("font-size", ROOT_PX), pfs)
            vs = _length(bsp[1], st.get("font-size", ROOT_PX), pfs) if len(bsp) > 1 else hs
            if hs is not None and vs is not None and hs >= 0 and vs >= 0:
                st["spacing"] = (hs, vs)
        tl = (val.get("table-layout") or "").strip().lower()
        if tl == "fixed":
            st["table-fixed"] = True
        cside = (val.get("caption-side") or "").strip().lower()
        if cside == "bottom":
            st["caption-bottom"] = True
        elif cside:
            st.pop("caption-bottom", None)
        # where a grid item sits: grid-column (span N, a / b, 1 / -1) or its start and end
        for gk in ("grid-column", "grid-column-start", "grid-column-end"):
            if val.get(gk):
                st[gk] = val[gk].strip().lower()
        gap = val.get("column-gap") or val.get("grid-column-gap") or val.get("gap") or val.get("grid-gap")
        if gap:
            g = _length(_words(gap)[-1], st.get("font-size", ROOT_PX), pfs)
            if g is not None:
                st["gap"] = g
        if val.get("padding"):
            pd = _length(_words(val["padding"])[0], st.get("font-size", ROOT_PX), pfs)
            if pd is not None:
                st["padding"] = pd
        try:
            _box_model(st, val, pfs)
        except Exception:
            pass
        if ctl:
            # a form control has the browser's own font (font: -webkit-small-control;
            # letter-spacing: normal) unless the page gives it one, inherit included (font:
            # inherit gives it the whole of its parent's)
            # (in val: the page's styles name the property for this control at all. One it names
            # with a variable that is not set is not the browser's default either: it is the
            # parent's value, as a browser has it.)
            if "font-family" not in val and not font_inherit:
                st.pop("ff", None)
                if el.tag == "textarea":
                    st["ff"] = 1
            if "font-style" not in val and not font_inherit:
                st.pop("italic", None)
            if "letter-spacing" not in val:
                st.pop("ls", None)
            # ... and the browser's own weight, case, line height, alignment and colour: none of
            # them its parent's unless the page says so on the control itself (css.rs)
            if "font-weight" not in val and not font_inherit:
                st["font-weight"] = 400
            if "text-transform" not in val:
                st.pop("text-transform", None)
            if "line-height" not in val and not font_inherit:
                st.pop("line-height", None)
                st.pop("lh-f", None)
            typ = (el.a.get("type") or "").lower()
            button = el.tag == "button" or (el.tag == "input" and typ in ("submit", "button", "reset"))
            if "text-align" not in val:
                if button:
                    st["text-align"] = "center"
                else:
                    st.pop("text-align", None)
            if "color" not in val:
                # black (white where its color-scheme is dark); greyed as a browser greys it
                # when the control is disabled
                dk_ = bool(st.get("dark"))
                if "disabled" not in el.a:
                    st["color"] = (255, 255, 255, 1.0) if dk_ else (0, 0, 0, 1.0)
                elif button:
                    st["color"] = (255, 255, 255, 0.3) if dk_ else (16, 16, 16, 0.3)
                elif dk_:
                    st["color"] = (170, 170, 170, 1.0)
                elif el.tag == "select":
                    st["color"] = (128, 128, 128, 1.0)
                else:
                    st["color"] = (84, 84, 84, 1.0)
            else:
                st["color-own"] = True
        if parent.get("deco") and (ctl or (st.get("display") or "").startswith("inline-") or st.get("position") in ("absolute", "fixed")):
            # a decoration does not reach into a box laid out on its own (an inline block, a box
            # out of the flow): only what it says itself
            own = 0
            dline = val.get("text-decoration-line") or val.get("text-decoration")
            if dline:
                words = _words(dline.lower())
                own = sum(b for w_, b in (("underline", 1), ("line-through", 2), ("overline", 4)) if w_ in words)
            if own:
                st["deco"] = own
            else:
                st.pop("deco", None)
                st.pop("deco-c", None)
        if val.get("box-shadow"):
            for key_, inner_ in (("shadows", False), ("ishadows", True)):
                sh = shadows_of(val["box-shadow"], st.get("font-size", ROOT_PX), st.get("color"), inner_)
                if sh:
                    st[key_] = sh
        if val.get("filter"):
            ds = drop_shadow_of(val["filter"], st.get("font-size", ROOT_PX), st.get("color"))
            if ds is not None:
                st["dshadow"] = ds
        return st

    def _var(self, v, vars_, depth):
        if v is None or "var(" not in v or depth >= MAX_VAR_DEPTH:
            return v if (v is None or "var(" not in v) else None
        out, i = [], 0
        while True:
            j = v.find("var(", i)
            if j < 0:
                out.append(v[i:])
                break
            out.append(v[i:j])
            end = _balanced(v, j + 3, "(", ")")
            if end is None:
                return None
            inner = end[1:-1]
            name, _, fb = inner.partition(",")
            rep = vars_.get(name.strip())
            if rep is None:
                rep = fb.strip() if fb else None
            if rep is None:
                return None
            rep = self._var(rep, vars_, depth + 1)
            if rep is None:
                return None
            out.append(rep)
            i = j + 3 + len(end)
        return "".join(out)

    def node_style(self, el, kind, base=None):
        """The keys a native node uses, only where they differ from what it would get anyway."""
        if el is None:
            return None
        try:
            st = self.style(el)
        except Exception:
            return None
        out = {}
        if kind in ("text", "button", "item", "kv") and "color" in st:
            out["fg"] = _hex(_over(st["color"], st["bg_eff"]) if st["color"][3] < 1 else st["color"])
        if kind in ("card", "button", "screen") and "bg" in st:
            out["bg"] = _hex(st["bg"])
        if kind in ("card", "button") and st.get("grad"):
            c1, c2, d = st["grad"]
            out["g1"], out["g2"], out["gd"] = _hex(c1), _hex(c2), d
        if kind in ("card", "button") and "bd" in st:
            out["bd"] = _hex(st["bd"])
        if kind in ("card", "button") and "r" in st:
            out["r"] = min(48, int(round(st["r"] * css_scale())))
        if kind in ("text", "button", "item", "kv") and st.get("fs_set"):
            fs = int(round(st.get("font-size", ROOT_PX) * css_scale()))
            if base is None or abs(fs - base) >= 1:
                out["fs"] = max(9, min(192, fs))  # a 96 CSS px heading on a 4K monitor (a CSS px at 2)
        if kind in ("text", "button", "item", "kv") and st.get("font-weight", 400) >= 600:
            out["fw"] = 700
        if kind == "card" and st.get("padding") is not None:
            out["pd"] = max(4, min(40, int(round(st["padding"] * css_scale()))))
        if kind == "text" and st.get("text-align") in ("center", "right"):
            out["ta"] = st["text-align"]
        if kind == "screen" and "color" in st:
            out["fg"] = _hex(st["color"])
        return out or None


_STYLERS = {}


def styler_for(sheets):
    """Parsed stylesheets are kept (by content), so each page only pays for its own cascade."""
    import hashlib as _h
    key = _h.sha256("\x00".join(sheets).encode("utf-8", "replace")).hexdigest() + "|{w}x{h};{ppi}".format(**PANEL)
    base = _STYLERS.get(key)
    if base is None:
        if len(_STYLERS) >= 8:
            _STYLERS.clear()
        base = Styler(sheets)
        _STYLERS[key] = base
    return base.fresh()


def _template_static(templates):
    """Fallback when the app object is not at hand: a static folder beside the templates."""
    try:
        for d in getattr(templates.env.loader, "searchpath", []) or []:
            sd = os.path.join(os.path.dirname(os.path.normpath(d)), "static")
            if os.path.isdir(sd):
                return [("/static", sd)]
    except Exception:
        pass
    return []


def _static_dirs(app):
    """(url prefix, directory) of the app's StaticFiles mounts."""
    out = []
    try:
        for r in getattr(app, "routes", []) or []:
            sub = getattr(r, "app", None)
            dirs = getattr(sub, "all_directories", None) or ([getattr(sub, "directory", None)] if getattr(sub, "directory", None) else [])
            if dirs and hasattr(r, "path"):
                for d in dirs:
                    out.append((r.path.rstrip("/"), str(d)))
    except Exception:
        pass
    return out


MAX_SCRIPT_FILE = 256 * 1024  # a page's own script file read for its handlers
MAX_SCRIPT_FILES = 12


def page_script_files(srcs, dirs):
    """The page's own script files (served by the app from its static folders; never a CDN),
    for the handler reader: Library-style pages wire their buttons and uploads there."""
    out = []
    for src in srcs:
        if len(out) >= MAX_SCRIPT_FILES:
            break
        text = _read_static(src, dirs, limit=MAX_SCRIPT_FILE)
        if text:
            out.append(text)
    return out


SAME_ORIGIN_RE = re.compile(r"^(?:https?:)?//(?:127\.0\.0\.1|localhost)(?::\d+)?(?=/)", re.I)


def _read_static(href, dirs, limit=None):
    href = SAME_ORIGIN_RE.sub("", (href or "").strip()).split("?")[0].split("#")[0]
    if not href.startswith("/") or ".." in href:
        return None
    for prefix, d in dirs:
        if prefix and href.startswith(prefix + "/"):
            p = os.path.normpath(os.path.join(d, href[len(prefix) + 1:]))
            if not p.startswith(os.path.normpath(d) + os.sep) or not os.path.isfile(p):
                continue
            try:
                st = os.stat(p)
                if st.st_size > (limit or MAX_CSS_FILE):
                    return None
                key = (p, st.st_mtime, st.st_size)
                if key not in _CSS_CACHE:
                    if len(_CSS_CACHE) > 64:
                        _CSS_CACHE.clear()
                    _CSS_CACHE[key] = open(p, encoding="utf-8", errors="replace").read()
                return _CSS_CACHE[key]
            except OSError:
                return None
    return None


def page_sheets(tree_root, scripts_tree, static_dirs):
    """The page's stylesheets in document order: linked files from the app's static folder, then
    <style> blocks where they stand (bounded in total)."""
    sheets, total = [], 0
    for el in _walk(tree_root):
        text = None
        if el.tag == "link" and "stylesheet" in (el.a.get("rel") or "").lower():
            if _media_ok(el.a.get("media") or ""):
                text = _read_static(el.a.get("href"), static_dirs)
        elif el.tag == "style" and _media_ok(el.a.get("media") or ""):
            text = "".join(k for k in el.kids if isinstance(k, str))
        if text:
            total += len(text)
            if total > MAX_CSS_TOTAL:
                break
            sheets.append(text)
    return sheets


MARK_TAGS = {"a", "button", "input", "select", "textarea", "form"}
# what a native control does, as the converter resolved it: the keys the engine acts on
ACTION_KEYS = ("go", "post", "api", "json", "send", "swap", "live", "f", "confirm", "pick", "acc", "n", "s", "say",
               "submit", "bn", "bv", "next", "enc", "d", "km", "o", "on")


def _ser(el, out):
    """An element tree back to HTML (the parser's tree: tags, attributes, text)."""
    for k in el.kids:
        if isinstance(k, str):
            out.append(k if el.tag in ("script", "style") else html_lib.escape(k, quote=False))
            continue
        attrs = "".join(' %s="%s"' % (a, html_lib.escape(str(val), quote=True)) for a, val in k.a.items())
        out.append("<%s%s>" % (k.tag, attrs))
        if k.tag in VOID:
            continue
        _ser(k, out)
        out.append("</%s>" % k.tag)


def page_with_actions(html, static_dirs=None):
    """The page itself, for the engine's own layout: every control the converter understood
    carries what it does as data-h3 (JSON with the same keys as its native node: a link's
    page, a form's or button's send, an HTMX swap or live fetch, a file chooser's upload, a
    confirm). The layout engine draws the real page and acts on these; nothing else changes.
    None when the page cannot be read."""
    t = _Tree()
    try:
        t.feed(html)
        t.close()
    except Exception:  # noqa: BLE001
        return None
    root = t.root
    sheets = []
    try:
        sheets = page_sheets(root, t.scripts, static_dirs or [])
    except Exception:  # noqa: BLE001
        sheets = []
    styler = styler_for(sheets)
    conv = _Conv(t.scripts, styler)
    conv.scripts = conv.scripts + page_script_files(t.script_srcs, static_dirs or [])
    conv.hx_targets = hx_targets_of(root)
    conv.marks = []
    conv.making = None
    _b, _f, _fn = conv.button, conv.field, conv.file_node

    def _button(el, form_id):
        node = _b(el, form_id)
        if isinstance(node, dict):
            conv.marks.append((el, node))
        return node

    def _field(el, form_id, form_root, out):
        n0 = len(out)
        r = _f(el, form_id, form_root, out)
        for node in out[n0:]:
            if isinstance(node, dict):
                conv.marks.append((el, node))
        return r

    def _file(el, form_id, form_root, label=None):
        node = _fn(el, form_id, form_root, label)
        if isinstance(node, dict):
            conv.marks.append((el, node))
        return node
    conv.button, conv.field, conv.file_node = _button, _field, _file
    bodyel = _first(root, "body") or root
    out = []
    try:
        conv.block(bodyel, out)
    except Exception as e:  # noqa: BLE001
        conv.note("actions", e)
    seen = set()
    carried = set()
    for el, node in conv.marks:
        if id(el) in seen:
            continue
        acts = {k: node[k] for k in ACTION_KEYS if k in node and node[k] not in (None, "", [], {})}
        if (any(k in acts for k in ("go", "post", "api", "send", "swap", "live", "f", "pick", "submit")) or node.get("t") == "file"
                or (node.get("t") in ("field", "select", "toggle") and node.get("n"))):  # fields, dropdowns, toggles outside forms too
            acts["t"] = node.get("t")
            if el.tag == "input" and (el.a.get("type") or "").strip().lower() == "range":
                # a slider: the engine moves its value with the finger (min, max, step as written)
                acts["t"] = "range"
                for k in ("min", "max", "step"):
                    if el.a.get(k):
                        acts[k] = el.a.get(k)
            el.a["data-h3"] = json.dumps(acts, separators=(",", ":"))
            seen.add(id(el))
            carried.add(id(node))
    # what the converter acts on that did not reach the real page (the sweep names them)
    lost = []

    def _gather(nodes):
        for nd in nodes or []:
            if not isinstance(nd, dict):
                continue
            act = any(nd.get(k) for k in ("go", "send", "post", "api", "swap", "submit")) or nd.get("t") in ("field", "file", "select", "toggle")
            if act and id(nd) not in carried and not nd.get("form"):
                lost.append(str(nd.get("x") or nd.get("n") or nd.get("t"))[:24])
            _gather(nd.get("c"))
    _gather(out)
    STATE["bridge_lost"] = lost[:12]
    # forms: their own send (a submit button inside acts through its form)
    for el, node in conv.marks:
        fid = node.get("f") if isinstance(node, dict) else None
        if not fid:
            continue
        f = el
        while f is not None and f.tag != "form":
            f = f.up
        if f is not None and "data-h3" not in f.a:
            acts = {"t": "form", "f": fid, "action": _local(f.a.get("action") or "") or None,
                    "method": (f.a.get("method") or "get").lower()}
            sends = getattr(conv, "form_sends", {}).get(fid)
            if sends:
                acts["send"] = sends
            f.a["data-h3"] = json.dumps({k: x for k, x in acts.items() if x is not None}, separators=(",", ":"))
    # an opener (a button whose handler clicks a hidden file input) carries that input's upload
    files = {}
    for n in _walk(root):
        if n.tag == "input" and n.a.get("id") and "data-h3" in n.a and '"t":"file"' in n.a["data-h3"]:
            files[n.a["id"]] = n.a["data-h3"]
    if files:
        for n in _walk(root):
            if n.tag in ("button", "a", "label") and "data-h3" not in n.a:
                code = n.a.get("onclick") or ""
                m = re.search(r"""getElementById\(\s*['"]([\w-]+)['"]\s*\)\s*\.click\(""", code)
                target = (m.group(1) if m else None) or (n.a.get("for") if n.tag == "label" else None)
                if target in files:
                    n.a["data-h3"] = files[target]
    buf = ["<!doctype html>"]
    _ser(root, buf)
    return "".join(buf)


MAX_SVGS = 40  # icons per page
MAX_SVG_BYTES = 16384  # an icon's markup
SVG_DRAWN = {"path", "circle", "rect", "line", "polyline", "polygon", "ellipse"}


class _Wrap(object):
    """One element as the only child of a nameless parent, for _ser (it writes the children)."""

    def __init__(self, el):
        self.tag = ""
        self.kids = [el]


# Page mode: the engine draws the app's real page with its layout engine. A page is drawn so when
# every control on it works there; the rest keep the converter until they do.
PAGE_SKIP = ("/login", "/logout", "/room/", "/setup", "/onboard", "/unlock", "/door", "/ui/", "/partials/")
_HX_ATTR = re.compile(r"\shx-(get|post|put|patch|delete|trigger|target|swap)\b")


# pages an engine with JavaScript still gets from the converter. None now: the Dashboard, the
# last one held back, is drawn as the app draws it like the rest. A name put here on the device
# gives that page the converter's view again:
PAGE_JS_HOLD = ()
DASH_NATIVE = "/etc/hom3os/dash-native"


def page_ready(html, path, js=False):
    """True when the page can be drawn as the app draws it: never the door (login, unlock, setup:
    never risk the way in). An engine with JavaScript (X-HOM3-JS: 1) runs the page's own scripts
    and its HTMX swaps and live regions; without it, a page with those keeps the converter."""
    p = (path or "/").split("?")[0] or "/"
    for sk in PAGE_SKIP:
        if p == sk.rstrip("/") or p.startswith(sk):
            return False
    if js:
        # every page but the door, the home screen too (unless the device keeps it native)
        return p not in PAGE_JS_HOLD and not (p == "/" and os.path.exists(DASH_NATIVE))
    if not _HX_ATTR.search(html or ""):
        return True
    # live regions (fetched on load or on a timer) are drawn with what the server put in them;
    # an interactive swap (a control that posts, or fetches into a target) waits for page mode
    t = _Tree()
    try:
        t.feed(html)
        t.close()
    except Exception:  # noqa: BLE001
        return False
    for el in _walk(t.root):
        a = el.a
        if any(a.get(m) for m in ("hx-post", "hx-put", "hx-patch", "hx-delete")):
            return False
        if a.get("hx-get"):
            trig = (a.get("hx-trigger") or "").lower()
            live = "load" in trig or "every" in trig or "revealed" in trig
            if not live and (el.tag in ("button", "a", "input", "select", "textarea", "form") or a.get("hx-target")):
                return False
    return True


def page_tree(tree, html, static_dirs=None):
    """The view answer for a page drawn as the app draws it: the converter's answer with its
    content replaced by one page node: the page itself with each control's action (data-h3),
    the static folders its styles and images come from, and the converter's own form and field
    nodes, not drawn, so submitting and typing work as before."""
    page = page_with_actions(html, static_dirs)
    if not page or not isinstance(tree, dict):
        return tree
    hidden = []
    for n in _walk_nodes(tree):
        if not isinstance(n, dict):
            continue
        if n.get("form"):
            hidden.append({"t": "form", "form": n["form"]})
        elif n.get("f") and n.get("n"):
            hidden.append({k: val for k, val in n.items() if k != "c"})
    node = {"t": "page", "html": page, "static": [[pfx, d] for pfx, d in (static_dirs or [])], "c": hidden}
    out = dict(tree)
    out["c"] = [node]
    return out


def _has_js(obj):
    """The engine runs the page's own scripts (X-HOM3-JS: 1, from this machine)."""
    try:
        if obj is None:
            return False
        if isinstance(obj, dict):  # an ASGI scope
            ok = any(k.lower() == b"x-hom3-js" and val == b"1" for k, val in obj.get("headers") or [])
            client = obj.get("client") or (None, None)
            return ok and client[0] in LOOPBACK
        return obj.headers.get("x-hom3-js") == "1" and getattr(getattr(obj, "client", None), "host", None) in LOOPBACK
    except Exception:  # noqa: BLE001
        return False


def _wants_page(obj):
    """The engine draws real pages (X-HOM3-Page: 1, from this machine)."""
    try:
        if obj is None:
            return False
        if isinstance(obj, dict):  # an ASGI scope
            ok = any(k.lower() == b"x-hom3-page" and val == b"1" for k, val in obj.get("headers") or [])
            client = obj.get("client") or (None, None)
            return ok and client[0] in LOOPBACK
        return obj.headers.get("x-hom3-page") == "1" and getattr(getattr(obj, "client", None), "host", None) in LOOPBACK
    except Exception:  # noqa: BLE001
        return False


def html_view(html, fallback_title="HOM3", static_dirs=None):
    """The page's HTML as a native screen, or None when it holds too little to be useful."""
    t = _Tree()
    try:
        t.feed(html)
        t.close()
    except Exception:
        return None
    root = t.root
    styler = None
    if not os.path.exists(STYLES_OFF):
        try:
            sheets = page_sheets(root, t.scripts, static_dirs or [])
            styler = styler_for(sheets)
        except Exception:
            styler = None
    main = None
    for n in _walk(root):
        if n.tag == "main" or n.a.get("role") == "main":
            main = n
            break
    body = main or _first(root, "body") or root
    conv = _Conv(t.scripts, styler)
    conv.scripts = conv.scripts + page_script_files(t.script_srcs, static_dirs or [])
    conv.root = root
    conv.hx_targets = hx_targets_of(root)
    bodyel = _first(root, "body") or body
    try:
        sst = conv.sty(bodyel, "screen")
    except Exception as e:
        conv.note("page style", e)
        sst = None
    conv.body_fg = (sst or {}).get("fg")
    out = []
    conv.block(body, out)
    # file inputs no action on this page sends: say on the console how the page wires them
    if getattr(conv, "unmapped", None):
        sent = set()
        for n in _walk_nodes({"c": out}):
            steps = n.get("send")
            for step in (steps if isinstance(steps, list) else []):
                vals = step.get("vals") if isinstance(step, dict) else None
                for val in (vals.values() if isinstance(vals, dict) else []):
                    if isinstance(val, str) and val.startswith("$file:"):
                        sent.add(val[6:])
        for el, text in conv.unmapped:
            if (el.a.get("id") or el.a.get("name")) not in sent:
                _say_unmapped(el, text, conv.scripts)
    if conv.nodes < 2:
        return None
    title = conv.title
    if title and out and out[0].get("t") == "text" and out[0].get("x") == title:
        out = out[1:]
    scr = _n("screen", (title or fallback_title)[:60], out, page=True)
    if sst:
        scr["st"] = sst
    return scr


def build_view(templates, name, ctx, req_path, html=None):
    fn = _BUILDERS.get(name)
    tree = None
    if fn is not None:
        tree = fn(ctx, {"path": req_path})
    elif DOOR_TEMPLATE.search(name or ""):
        tree = door_view(name, ctx, req_path, door_endpoint_for(templates.env, name))
    else:
        if html and not os.path.exists(PAGES_OFF):
            try:
                dirs = _static_dirs(STATE.get("app")) or _template_static(templates)
                tree = html_view(html, _title(name, ctx), dirs)
                req0 = ctx.get("request") if isinstance(ctx, dict) else None
                if tree is not None and _wants_page(req0) and page_ready(html, _req_path(req0), js=_has_js(req0)):
                    tree = page_tree(tree, html, dirs)
            except Exception as e:
                _log("%s: page conversion failed, variables shown instead: %s: %s%s" % (name, type(e).__name__, e, _where()))
                tree = None
        if tree is None:
            tree = auto_view(name, ctx, _template_vars(templates.env, name))
    if not isinstance(tree, dict) or tree.get("t") != "screen":
        tree = _n("screen", _title(name, ctx), [tree] if isinstance(tree, dict) else [])
    tree["tpl"] = name
    tree.setdefault("at", req_path)
    th = theme_name(ctx)
    if th:
        tree.setdefault("theme", th)  # the page's own theme, so the native screen matches
    regions = _template_regions(templates.env, name)
    if regions:
        tree["regions"] = regions
    return tree


# ------------------------------------------------------------------ hook
def _parse_args(args, kwargs):
    """Starlette TemplateResponse, old (name, context) and new (request, name, context) forms."""
    request, name, ctx, status = None, None, {}, 200
    if args and isinstance(args[0], str):
        name = args[0]
        ctx = args[1] if len(args) > 1 else kwargs.get("context") or {}
        status = args[2] if len(args) > 2 else kwargs.get("status_code", 200)
        request = ctx.get("request") if isinstance(ctx, dict) else None
    elif args:
        request = args[0]
        name = args[1] if len(args) > 1 else kwargs.get("name")
        ctx = args[2] if len(args) > 2 else kwargs.get("context") or {}
        status = args[3] if len(args) > 3 else kwargs.get("status_code", 200)
    else:
        name = kwargs.get("name")
        ctx = kwargs.get("context") or {}
        request = kwargs.get("request") or (ctx.get("request") if isinstance(ctx, dict) else None)
        status = kwargs.get("status_code", 200)
    if not isinstance(ctx, dict):
        ctx = {}
    return request, name, ctx, status if isinstance(status, int) else 200


def scope_wants_view(scope):
    """The same test as wants_view, on a raw ASGI scope (any Response on its way out)."""
    try:
        if scope.get("type") != "http":
            return False
        want = False
        for k, v in scope.get("headers") or []:
            if k.lower() == VIEW_HEADER.encode() and v == b"1":
                want = True
        if not want:
            return False
        client = scope.get("client") or (None, None)
        return client[0] in LOOPBACK
    except Exception:
        return False


def scope_wants_page(scope):
    """A request from this machine for the page itself with its controls' actions
    (X-HOM3-View: page): the engine's own layout draws the real page from it."""
    try:
        if scope.get("type") != "http":
            return False
        want = any(k.lower() == VIEW_HEADER.encode() and v == b"page" for k, v in scope.get("headers") or [])
        client = scope.get("client") or (None, None)
        return want and client[0] in LOOPBACK
    except Exception:
        return False


def html_response_page(scope, body):
    """An HTML answer to a page request: the page with each control's action as data-h3
    (page_with_actions), as UTF-8 bytes; None leaves the answer as it is."""
    if not scope_wants_page(scope) or not isinstance(body, (bytes, bytearray)) or len(body) > MAX_HTML_BYTES:
        return None
    try:
        page = page_with_actions(bytes(body).decode("utf-8", "replace"), _static_dirs(scope.get("app")))
    except Exception:  # noqa: BLE001
        STATE["errors"] += 1
        return None
    return page.encode("utf-8") if page else None


def scope_path(scope):
    try:
        p = scope.get("path") or "/"
        q = (scope.get("query_string") or b"").decode("utf-8", "replace")
        return p + ("?" + q if q else "")
    except Exception:
        return "/"


def theme_from_html(html):
    """The page's theme from <body data-theme="..."> or a theme-* class, as one of the five names."""
    m = re.search(r"""<(?:body|html)[^>]*\b(?:data-theme|class)\s*=\s*["']([^"']*)["']""", html[:4000] if html else "", re.I)
    if not m:
        return None
    low = m.group(1).lower()
    for t in THEMES:
        if t in low:
            return t
    return None


def html_response_view(scope, body, status=200):
    """An HTML page that is not a TemplateResponse, as a native view (JSON bytes), or None to
    leave it as it is. Used for every Response with an HTML content type answering a view
    request: the room doors and other HTMLResponse routes, and HTML partials."""
    if not scope_wants_view(scope) or os.path.exists(PAGES_OFF):
        return None
    if not isinstance(body, (bytes, bytearray)) or len(body) > MAX_HTML_BYTES:
        return None
    html = bytes(body).decode("utf-8", "replace")
    path = scope_path(scope)
    panel = None
    for k, v in scope.get("headers") or []:
        if k.lower() == b"x-hom3-panel":
            panel = v.decode("latin-1", "replace")
    set_panel(panel)
    try:
        app = scope.get("app")
        if app is not None:
            STATE["app"] = app
        tree = html_view(html, _label(path.strip("/").split("/")[-1].split("?")[0] or "HOM3"), _static_dirs(app))
        if tree is not None and _wants_page(scope) and page_ready(html, path, js=_has_js(scope)):
            tree = page_tree(tree, html, _static_dirs(app))
    except Exception as e:
        _log("%s: conversion failed: %s: %s%s" % (path, type(e).__name__, e, _where()))
        tree = None
    if tree is None:
        tree = _n("screen", "HOM3", [])  # nothing native in it (chrome only, or no content): an empty screen
    tree.setdefault("at", path)
    th = theme_from_html(html)
    if th:
        tree.setdefault("theme", th)
    _note(path, status, 0.0)
    return json.dumps(tree, separators=(",", ":")).encode("utf-8")


def make_response_wrapper(orig_call):
    """Response.__call__ with HTML answers to view requests converted (never raises)."""
    async def __call__(self, scope, receive, send):
        try:
            ctype = (self.headers.get("content-type") or "").lower() if hasattr(self, "headers") else ""
            if "text/html" in ctype and scope_wants_page(scope):
                data = html_response_page(scope, getattr(self, "body", b""))
                if data is not None:
                    self.body = data
                    keep = [(k, val) for (k, val) in (getattr(self, "raw_headers", None) or [])
                            if k.lower() not in (b"content-length", b"cache-control")]
                    self.raw_headers = keep + [(b"content-length", str(len(data)).encode("latin-1")),
                                               (b"cache-control", b"no-store")]
            elif "text/html" in ctype and scope_wants_view(scope):
                data = html_response_view(scope, getattr(self, "body", b""), getattr(self, "status_code", 200))
                if data is not None:
                    self.body = data
                    keep = [(k, val) for (k, val) in (getattr(self, "raw_headers", None) or [])
                            if k.lower() not in (b"content-type", b"content-length", b"cache-control")]
                    self.raw_headers = keep + [(b"content-type", b"application/json; charset=utf-8"),
                                               (b"content-length", str(len(data)).encode("latin-1")),
                                               (b"cache-control", b"no-store")]
        except Exception:
            STATE["errors"] += 1
        return await orig_call(self, scope, receive, send)
    __call__._hom3os_view = True
    return __call__


def wants_view(request):
    try:
        if request.headers.get(VIEW_HEADER) != "1":
            return False
        host = getattr(getattr(request, "client", None), "host", None)
        return host in LOOPBACK
    except Exception:
        return False


def _req_path(request):
    try:
        u = request.url
        return u.path + (("?" + u.query) if u.query else "")
    except Exception:
        return "/"


def _note(name, status, ms):
    STATE["views"] += 1
    STATE["templates"].add(name)
    STATE["recent"] = (STATE["recent"] + [(time.strftime("%H:%M:%S"), name, status, round(ms, 1))])[-12:]


def make_wrapper(orig, response_cls):
    def TemplateResponse(self, *args, **kwargs):
        request, name, ctx, status = _parse_args(args, kwargs)
        if request is None or not wants_view(request):
            return orig(self, *args, **kwargs)
        t0 = time.time()
        path = _req_path(request)
        try:
            set_panel(request.headers.get("x-hom3-panel"))
        except Exception:
            set_panel(None)
        try:
            if STATE.get("app") is None:
                STATE["app"] = request.scope.get("app")
        except Exception:
            pass
        try:
            html = None
            if name not in _BUILDERS and not DOOR_TEMPLATE.search(name or "") and not os.path.exists(PAGES_OFF):
                try:  # the page exactly as the browser would get it
                    r = orig(self, *args, **kwargs)
                    body = getattr(r, "body", b"")
                    html = body.decode("utf-8", "replace") if isinstance(body, (bytes, bytearray)) else None
                except Exception:
                    html = None
            tree = build_view(self, name, ctx, path, html)
            body = json.dumps(tree, ensure_ascii=True, separators=(",", ":"))
            _note(name, status, (time.time() - t0) * 1000)
            return response_cls(body, status_code=status, media_type="application/json",
                                headers={"Cache-Control": "no-store", "X-HOM3-View-Template": str(name)})
        except Exception as e:  # a view request never falls back to HTML
            STATE["errors"] += 1
            tb = traceback.format_exc().strip().splitlines()[-6:]
            tree = _n("screen", "View error", [_n("card", str(name), [
                _n("text", "{}: {}".format(type(e).__name__, e), s="bad"),
                _n("text", "\n".join(tb), s="mono")])], at=path, tpl=name)
            return response_cls(json.dumps(tree, ensure_ascii=True), status_code=500,
                                media_type="application/json", headers={"Cache-Control": "no-store"})
    TemplateResponse._hom3os_view = True
    TemplateResponse._hom3os_orig = orig
    return TemplateResponse


def install():
    """Patch Starlette's Jinja2Templates.TemplateResponse once. Never raises."""
    try:
        import starlette
        from starlette.templating import Jinja2Templates
        from starlette.responses import Response
        STATE["starlette"] = getattr(starlette, "__version__", "?")
        try:
            import jinja2
            STATE["jinja"] = getattr(jinja2, "__version__", "?")
        except Exception:
            STATE["jinja"] = "missing (regex fallback)"
        cur = Jinja2Templates.TemplateResponse
        if getattr(cur, "_hom3os_view", False):
            STATE["installed"] = True
            return True
        Jinja2Templates.TemplateResponse = make_wrapper(cur, Response)
        # HTML that does not come through a template (HTMLResponse, plain text/html) goes
        # through the page converter on its way out
        try:
            call = Response.__call__
            if not getattr(call, "_hom3os_view", False):
                Response.__call__ = make_response_wrapper(call)
        except Exception as e:
            STATE["error"] = "html responses: {}: {}".format(type(e).__name__, e)
        STATE["installed"] = True
        if not STATE["error"].startswith("html responses"):
            STATE["error"] = ""
        _register_pages(say=True)  # the shell is ready now, if it was not at import
        return True
    except Exception as e:
        STATE["installed"] = False
        STATE["error"] = "{}: {}".format(type(e).__name__, e)
        return False


def _status_page():
    """GET /ui/views on the device: is the hook in, and what has it served (no data)."""
    try:
        import hom3os_ui as ui
    except Exception:
        return
    try:
        @ui.page("views", "Native views", nav=False)
        def _views(req):
            up = int(time.time() - STATE["since"])
            rows = [ui.tr(t, n, s, "{} ms".format(ms)) for (t, n, s, ms) in reversed(STATE["recent"])]
            return ui.screen(
                "Native views",
                ui.card(
                    ui.kv("Hook", "on" if STATE["installed"] else "off", s="ok" if STATE["installed"] else "bad"),
                    ui.kv("Why off", STATE["error"]) if STATE["error"] else None,
                    ui.kv("Starlette", STATE["starlette"]), ui.kv("Jinja", STATE["jinja"]),
                    ui.kv("Views served", STATE["views"]), ui.kv("View errors", STATE["errors"]),
                    ui.kv("Pages seen", len(STATE["templates"])),
                    ui.kv("Native client", STATE.get("client") or "not checked"),
                    ui.kv("Up", "{}m {}s".format(up // 60, up % 60)),
                    title="build " + BUILD,
                ),
                ui.table(["Time", "Template", "Status", "Built in"], rows) if rows else ui.muted("No views requested yet."),
                nav=False, refresh=10,
            )
    except Exception:
        pass


# ------------------------------------------------------------------ the sky (the native screensaver)
# Positions only, as the app's own celestial and stars modules give them: the location stays in
# this process. The app's Skyfield computation when the device has it; otherwise the engine's own
# (stars from the app's bundled catalog, the Sun and Moon by the standard low-precision formulas,
# the planets by JPL's approximate Keplerian elements): close enough to draw the sky right.
_PLANET_ELEMENTS = {  # JPL "Keplerian Elements for Approximate Positions of the Major Planets", 1800-2050:
    # a (au), e, I, L, long. perihelion, long. node (deg) at J2000, and their rates per century
    "Mercury": ((0.38709927, 0.20563593, 7.00497902, 252.25032350, 77.45779628, 48.33076593),
                (0.00000037, 0.00001906, -0.00594749, 149472.67411175, 0.16047689, -0.12534081)),
    "Venus": ((0.72333566, 0.00677672, 3.39467605, 181.97909950, 131.60246718, 76.67984255),
              (0.00000390, -0.00004107, -0.00078890, 58517.81538729, 0.00268329, -0.27769418)),
    "Earth": ((1.00000261, 0.01671123, -0.00001531, 100.46457166, 102.93768193, 0.0),
              (0.00000562, -0.00004392, -0.01294668, 35999.37244981, 0.32327364, 0.0)),
    "Mars": ((1.52371034, 0.09339410, 1.84969142, -4.55343205, -23.94362959, 49.55953891),
             (0.00001847, 0.00007882, -0.00813131, 19140.30268499, 0.44441088, -0.29257343)),
    "Jupiter": ((5.20288700, 0.04838624, 1.30439695, 34.39644051, 14.72847983, 100.47390909),
                (-0.00011607, -0.00013253, -0.00183714, 3034.74612775, 0.21252668, 0.20469106)),
    "Saturn": ((9.53667594, 0.05386179, 2.48599187, 49.95424423, 92.59887831, 113.66242448),
               (-0.00125060, -0.00050991, 0.00193609, 1222.49362201, -0.41897216, -0.28867794)),
}
_OBLIQUITY = 23.43928


def _jd(when):
    return when.timestamp() / 86400.0 + 2440587.5


def _altaz(ra_deg, dec_deg, lat, lst):
    """Equatorial (degrees) to altitude and azimuth (degrees; azimuth east of north)."""
    ha = math.radians(lst - ra_deg)
    d, f = math.radians(dec_deg), math.radians(lat)
    alt = math.asin(max(-1.0, min(1.0, math.sin(d) * math.sin(f) + math.cos(d) * math.cos(f) * math.cos(ha))))
    az = math.atan2(-math.cos(d) * math.sin(ha), math.sin(d) * math.cos(f) - math.cos(d) * math.sin(f) * math.cos(ha))
    return math.degrees(alt), math.degrees(az) % 360.0


def _ecl_to_eq(lam, beta):
    e, l, b = math.radians(_OBLIQUITY), math.radians(lam), math.radians(beta)
    x = math.cos(b) * math.cos(l)
    y = math.cos(b) * math.sin(l) * math.cos(e) - math.sin(b) * math.sin(e)
    z = math.cos(b) * math.sin(l) * math.sin(e) + math.sin(b) * math.cos(e)
    return math.degrees(math.atan2(y, x)) % 360.0, math.degrees(math.asin(max(-1.0, min(1.0, z))))


def _helio(name, T):
    (a0, e0, i0, l0, w0, o0), (a1, e1, i1, l1, w1, o1) = _PLANET_ELEMENTS[name]
    a, e, inc, L, wbar, node = a0 + a1 * T, e0 + e1 * T, i0 + i1 * T, l0 + l1 * T, w0 + w1 * T, o0 + o1 * T
    M = math.radians((L - wbar + 180.0) % 360.0 - 180.0)
    E = M + e * math.sin(M)
    for _ in range(12):
        E -= (E - e * math.sin(E) - M) / (1 - e * math.cos(E))
    xp, yp = a * (math.cos(E) - e), a * math.sqrt(1 - e * e) * math.sin(E)
    w, o, i = math.radians(wbar - node), math.radians(node), math.radians(inc)
    x = (math.cos(w) * math.cos(o) - math.sin(w) * math.sin(o) * math.cos(i)) * xp + (-math.sin(w) * math.cos(o) - math.cos(w) * math.sin(o) * math.cos(i)) * yp
    y = (math.cos(w) * math.sin(o) + math.sin(w) * math.cos(o) * math.cos(i)) * xp + (-math.sin(w) * math.sin(o) + math.cos(w) * math.cos(o) * math.cos(i)) * yp
    z = math.sin(w) * math.sin(i) * xp + math.cos(w) * math.sin(i) * yp
    return x, y, z


def sky_native(lat, lon, when, catalog):
    """The sky by the engine's own arithmetic: the same shape as the app's compute_sky and
    compute_stars together (alt/az in degrees, positions only)."""
    jd = _jd(when)
    n = jd - 2451545.0
    T = n / 36525.0
    lst = (280.46061837 + 360.98564736629 * n + 0.000387933 * T * T + lon) % 360.0
    # the Sun (about 0.01 degree)
    g = math.radians((357.528 + 0.9856003 * n) % 360)
    sun_lam = (280.460 + 0.9856474 * n + 1.915 * math.sin(g) + 0.020 * math.sin(2 * g)) % 360
    s_alt, s_az = _altaz(*_ecl_to_eq(sun_lam, 0.0), lat, lst)
    # the Moon (about 0.3 degree; topocentric by its parallax)
    Lm, Mm, Fm = (218.316 + 13.176396 * n) % 360, math.radians((134.963 + 13.064993 * n) % 360), math.radians((93.272 + 13.229350 * n) % 360)
    D = math.radians((297.850 + 12.190749 * n) % 360)
    Ms = g
    m_lam = (Lm + 6.289 * math.sin(Mm) + 1.274 * math.sin(2 * D - Mm) + 0.658 * math.sin(2 * D)
             + 0.214 * math.sin(2 * Mm) - 0.186 * math.sin(Ms) - 0.114 * math.sin(2 * Fm)) % 360
    m_beta = 5.128 * math.sin(Fm)
    m_alt, m_az = _altaz(*_ecl_to_eq(m_lam, m_beta), lat, lst)
    m_alt -= 0.95 * math.cos(math.radians(m_alt))
    elong = math.degrees(math.acos(max(-1.0, min(1.0, math.cos(math.radians(m_beta)) * math.cos(math.radians(m_lam - sun_lam))))))
    illum = (1 - math.cos(math.radians(elong))) / 2
    # the planets, seen from the Earth
    ex, ey, ez = _helio("Earth", T)
    planets = []
    for name in ("Mercury", "Venus", "Mars", "Jupiter", "Saturn"):
        px, py, pz = _helio(name, T)
        x, y, z = px - ex, py - ey, pz - ez
        lam = math.degrees(math.atan2(y, x)) % 360
        beta = math.degrees(math.atan2(z, math.hypot(x, y)))
        a, zz = _altaz(*_ecl_to_eq(lam, beta), lat, lst)
        planets.append({"name": name, "alt": round(a, 2), "az": round(zz, 2), "visible": a > 0})
    stars = []
    for st in (catalog or {}).get("stars", []):
        try:
            a, zz = _altaz(float(st["ra_hours"]) * 15.0, float(st["dec_deg"]), lat, lst)
        except (KeyError, TypeError, ValueError):
            continue
        stars.append({"name": st.get("name", ""), "con": st.get("con", ""), "alt": round(a, 2), "az": round(zz, 2),
                      "mag": float(st.get("mag", 5.0)), "above_horizon": a > 0})
    return {
        "available": True,
        "sun": {"alt": round(s_alt, 2), "az": round(s_az, 2), "up": s_alt > 0},
        "moon": {"alt": round(m_alt, 2), "az": round(m_az, 2), "up": m_alt > 0, "phase_angle": round(elong, 2),
                 "illuminated_fraction": round(illum, 3), "waxing": (m_lam - sun_lam) % 360 < 180},
        "planets": planets,
        "is_daytime": s_alt > -0.833,
        "stars": stars,
        "constellation_lines": (catalog or {}).get("constellation_lines", {}),
    }


def _app_mod(name):
    try:
        import importlib
        return importlib.import_module(name)
    except Exception:  # noqa: BLE001
        return None


def _stars_mod():
    """The app module that computes the catalog stars (it has compute_stars)."""
    for name in ("app.stars", "app.starfield", "app.star_catalog", "app.starcat", "app.sky"):
        m = _app_mod(name)
        if m is not None and hasattr(m, "compute_stars"):
            return m
    try:
        import app as _pkg
        base = os.path.dirname(getattr(_pkg, "__file__", "") or "")
        for f in sorted(os.listdir(base)) if base else []:
            if f.endswith(".py"):
                try:
                    with open(os.path.join(base, f), encoding="utf-8", errors="replace") as fh:
                        if "def compute_stars" not in fh.read():
                            continue
                except OSError:
                    continue
                m = _app_mod("app." + f[:-3])
                if m is not None and hasattr(m, "compute_stars"):
                    return m
    except Exception:  # noqa: BLE001
        pass
    return None


def _catalog():
    sm = _stars_mod()
    if sm is not None and hasattr(sm, "load_catalog"):
        try:
            return sm.load_catalog()
        except Exception:  # noqa: BLE001
            pass
    base = os.environ.get("LLM_OPS_DATA_DIR") or "data"
    for cand in (os.path.join(base, "starcat_v2.json"), os.path.join("app", "static", "starcat_v2.json"),
                 os.path.join(base, "starcat_v1.json")):
        try:
            with open(cand, encoding="utf-8") as fh:
                return json.load(fh)
        except (OSError, ValueError):
            continue
    return {"stars": [], "constellation_lines": {}}


def sky_positions(when=None):
    """The sky now, positions only: what the native screensaver draws."""
    from datetime import datetime, timezone
    when = when or datetime.now(timezone.utc)
    cel = _app_mod("app.celestial")
    loc = None
    if cel is not None and hasattr(cel, "load_location"):
        try:
            loc = cel.load_location()
        except Exception:  # noqa: BLE001
            loc = None
    lat = getattr(loc, "lat_deg", 0.0) if loc is not None else 0.0
    lon = getattr(loc, "lon_deg", 0.0) if loc is not None else 0.0
    placeholder = bool(getattr(loc, "is_placeholder", True)) if loc is not None else True
    out = None
    if cel is not None and hasattr(cel, "compute_sky"):
        try:
            sky = cel.compute_sky(when)
            sm = _stars_mod()
            stars = sm.compute_stars(when) if sm is not None else {"available": False}
            if sky.get("available") and stars.get("available"):
                out = dict(sky)
                out["stars"] = stars.get("stars", [])
                out["constellation_lines"] = stars.get("constellation_lines", {})
                out["source"] = "skyfield"
        except Exception:  # noqa: BLE001
            out = None
    if out is None:
        out = sky_native(lat, lon, when, _catalog())
        out["source"] = "engine"
    out["is_placeholder"] = placeholder
    out["label"] = getattr(loc, "label", "") if loc is not None else ""
    out["computed_at"] = when.isoformat(timespec="seconds")
    out.pop("lat", None)
    out.pop("lon", None)
    return out


def _json_safe(x, depth=0):
    """A value as JSON can write it. The star maths hands back its own kinds of numbers and
    truths (numpy's), which JSON refuses: they become plain Python ones; a number that is not a
    number (NaN, infinity) becomes null; anything else unknown its text."""
    if x is None or isinstance(x, (bool, int, str)):
        return x
    if isinstance(x, float):
        return float(x) if x == x and x not in (float("inf"), float("-inf")) else None
    if depth > 12:
        return None
    if isinstance(x, dict):
        return {str(k): _json_safe(val, depth + 1) for k, val in x.items()}
    if isinstance(x, (list, tuple, set)):
        return [_json_safe(val, depth + 1) for val in x]
    for how in ("item", "tolist"):
        fn = getattr(x, how, None)
        if callable(fn):
            try:
                return _json_safe(fn(), depth + 1)
            except Exception:  # noqa: BLE001 - an array has no single item: its list is next
                continue
    return str(x)


def _sky_page():
    """GET /ui/sky on the device: the sky's positions for the native screensaver and HOM3OS's
    lock-screen sky. True once registered with the shell."""
    try:
        import hom3os_ui as ui
        page = ui.page
    except Exception as e:  # noqa: BLE001 - the shell's page system not ready (yet)
        STATE["sky_page"] = "not ready: {}: {}".format(type(e).__name__, e)
        return False

    def _sky(req):
        node = {"t": "sky"}
        try:
            node.update(_json_safe(sky_positions()))
        except Exception as e:  # noqa: BLE001
            node.update({"available": False, "reason": "{}: {}".format(type(e).__name__, e)})
        try:
            return ui.screen("Sky", node, nav=False)
        except Exception:  # noqa: BLE001 - a screen of one node, plainly
            return {"t": "screen", "x": "Sky", "c": [node]}
    try:
        page("sky", "Sky", nav=False)(_sky)
    except Exception as e:  # noqa: BLE001
        STATE["sky_page"] = "not registered: {}: {}".format(type(e).__name__, e)
        return False
    STATE["sky_page"] = "ready"
    return True


# ------------------------------------------------------------------ the web window (the Portal)
# The app's Portal opens its web mode in "a quarantined engine window" (app/portal.py). On the
# device that window is the engine's own (browse.rs): web_window() is what the Portal starts
# there instead of a browser process, and it behaves as that process would for the Portal: its
# wait() returns when the person closes the window (the Portal then burns the session's folder
# and signs the close), its terminate() asks the engine to close it. The engine looks at
# GET /ui/web once a second while the Portal or a window is shown, and says POST /ui/web
# {"data": {"closed": token}} when a window closes. The URL and the downloads folder are the
# Portal's; nothing else passes.
import threading as _threading
import secrets as _secrets

_WEB_LOCK = _threading.Lock()
_WEB_PENDING = []   # windows asked for, not yet opened by the engine
_WEB_OPEN = {}      # token -> window (asked for or open)
WEB_PICKUP_S = 10   # a window the engine has not opened by then is taken as closed


class WebWindow(object):
    """The engine's web window for one Portal session, with the parts of a process the Portal
    uses: pid (None: not a process), wait(), poll(), terminate()."""
    pid = None

    def __init__(self, url, downloads=""):
        self.token = _secrets.token_hex(8)
        self.url = str(url or "")
        self.downloads = str(downloads or "")
        self.asked = time.time()
        self.opened = False
        self.close_asked = False
        self._done = _threading.Event()

    def wait(self, timeout=None):
        while not self._done.wait(1.0 if timeout is None else timeout):
            if timeout is not None:
                return None
            if not self.opened and time.time() - self.asked > WEB_PICKUP_S:
                _web_closed(self.token)
        return 0

    def poll(self):
        return 0 if self._done.is_set() else None

    def terminate(self):
        # one the engine has not opened yet is closed here (never opened afterwards)
        with _WEB_LOCK:
            self.close_asked = True
            never = not self.opened
        if never:
            _web_closed(self.token)

    kill = terminate


def web_window(url, downloads=""):
    """A web window for the Portal's web mode (the device's engine opens it)."""
    w = WebWindow(url, downloads)
    with _WEB_LOCK:
        _WEB_OPEN[w.token] = w
        _WEB_PENDING.append(w.token)
    return w


def _web_closed(token):
    with _WEB_LOCK:
        w = _WEB_OPEN.pop(token, None)
        if token in _WEB_PENDING:
            _WEB_PENDING.remove(token)
    if w is not None:
        w._done.set()


def web_state(req=None):
    """GET /ui/web: a window to open, or one the Portal asked to close. POST: one closed."""
    req = req or {}
    if req.get("method") == "POST":
        data = req.get("data") if isinstance(req.get("data"), dict) else {}
        tok = str((data or {}).get("closed") or "")
        if tok:
            _web_closed(tok)
        return {"t": "web"}
    node = {"t": "web"}
    with _WEB_LOCK:
        if _WEB_PENDING:
            tok = _WEB_PENDING.pop(0)
            w = _WEB_OPEN.get(tok)
            if w is not None:
                w.opened = True
                node["open"] = {"url": w.url, "downloads": w.downloads, "token": w.token}
        else:
            for tok, w in list(_WEB_OPEN.items()):
                if w.close_asked and w.opened:
                    node["close"] = tok
                    break
    return node


def _web_page():
    try:
        import hom3os_ui as ui
        page = ui.page
    except Exception as e:  # noqa: BLE001
        STATE["web_page"] = "not ready: {}: {}".format(type(e).__name__, e)
        return False

    def _web(req):
        node = web_state(req)
        try:
            return ui.screen("Web", node, nav=False)
        except Exception:  # noqa: BLE001
            return {"t": "screen", "x": "Web", "c": [node]}
    try:
        page("web", "Web", nav=False)(_web)
    except Exception as e:  # noqa: BLE001
        STATE["web_page"] = "not registered: {}: {}".format(type(e).__name__, e)
        return False
    STATE["web_page"] = "ready"
    return True


def _register_pages(say=False):
    """The engine's /ui/ pages (views, sky, web), once: at import, and again when the shell
    calls install() (its page system may not have been ready at import). Said on the console."""
    for name, fn in (("views", _status_page), ("sky", _sky_page), ("web", _web_page)):
        if name in _PAGES_DONE:
            continue
        try:
            ok = fn()
        except Exception as e:  # noqa: BLE001
            ok = False
            STATE["{}_page".format(name)] = "{}: {}".format(type(e).__name__, e)
        if ok is not False:
            _PAGES_DONE.add(name)
    try:
        import sys as _sys
        st = STATE.get("sky_page", "?")
        # said on the board (the shell is there); off it (tests, the sweep) only a real error
        if say and (st == "ready" or "hom3os_ui" not in st):
            _sys.stderr.write("[hom3os_screens] /ui/sky: {}\n".format(st))
    except Exception:  # noqa: BLE001
        pass


_PAGES_DONE = set()


# ------------------------------------------------------------------ pages and the client (device)
SKIP_PAGES = ("/api", "/static", "/ui", "/partials", "/ws", "/docs", "/redoc", "/openapi", "/favicon",
              "/health", "/healthz", "/metrics", "/_")
CAPS_FILE = "/etc/hom3/caps.json"          # written by the HOM3OS stage: present on the device only
PAGES_OFF = "/etc/hom3os/pages-off"  # this file present: pages show their variables view, not their HTML
NFE_LIB = "/usr/lib/hom3os/libhom3nfe.so"  # the native client: in the image, or sent over serial
NFE_OFF = "/etc/hom3os/nfe-off"            # create this file to keep the client off


def app_pages(app):
    """The app's own pages: GET routes with plain paths (no parameters, no API, no files)."""
    out = []
    for r in getattr(getattr(app, "router", None), "routes", []) or []:
        path = getattr(r, "path", "") or ""
        methods = getattr(r, "methods", None) or set()
        if "GET" not in methods or not path.startswith("/") or "{" in path:
            continue
        if any(path == p or path.startswith(p + "/") or (p.endswith("_") and path.startswith(p)) for p in SKIP_PAGES):
            continue
        if re.search(r"\.(json|js|css|png|jpg|ico|txt|xml|map|svg|webmanifest|woff2?)$", path):
            continue
        if path not in out:
            out.append(path)
    out.sort(key=lambda p: (p != "/", p))
    return out


def page_label(path):
    return "Dashboard (home)" if path == "/" else _label(path.strip("/").replace("/", " "))


def _pages_page():
    try:
        import hom3os_ui as ui
    except Exception:
        return
    try:
        @ui.page("pages", "All pages", nav=False)
        def _pages(req):
            paths = app_pages(ui.app)
            items = [ui.item(page_label(p), sub=p, go=p) for p in paths]
            # HOM3OS's own games screen: the packs on the device and on USB sticks
            items.insert(1 if items else 0, ui.item("Games", sub="played by HOM3OS itself", go="hom3games:"))
            return ui.screen("All pages", ui.lst(*items) if items else ui.muted("No pages found."), nav=False)
    except Exception:
        pass


def start_client():
    """On the device only: load the native client into this process and start it."""
    if STATE.get("client"):
        return STATE["client"]
    why = None
    if not os.path.exists(CAPS_FILE):
        why = "not on a HOM3OS device"
    elif os.path.exists(NFE_OFF):
        why = "switched off (" + NFE_OFF + ")"
    elif not os.path.exists(NFE_LIB):
        why = "no client library yet (" + NFE_LIB + ")"
    if why:
        STATE["client"] = "off: " + why
        return STATE["client"]
    try:
        import ctypes
        lib = ctypes.CDLL(NFE_LIB)
        port = int(os.environ.get("HOM3OS_PORT", "8000"))
        rc = lib.hom3nfe_start(ctypes.c_uint16(port))
        STATE["client"] = "started on port {}".format(port) if rc == 0 else "start failed ({})".format(rc)
    except Exception as e:
        STATE["client"] = "start failed: {}: {}".format(type(e).__name__, e)
    return STATE["client"]


def run_games():
    """The games screen by itself, in the app's place: /usr/bin/python3 /app/hom3os_screens.py games
    (what HOM3OS runs for GAMES on its BOOT tab and in its startup menu). It has the screen until it
    is closed: 0 closed, 1 it could not run (the reason is said)."""
    os.environ.setdefault("LLM_OPS_DATA_DIR", os.path.join(os.path.dirname(os.path.abspath(__file__)), "data"))
    if not os.path.exists(NFE_LIB):
        print("games: no engine on this device yet ({})".format(NFE_LIB))
        return 1
    try:
        import ctypes
        lib = ctypes.CDLL(NFE_LIB)
        games = getattr(lib, "hom3nfe_games", None)
        if games is None:
            print("games: this engine is older than its games screen")
            return 1
        games.argtypes, games.restype = [], ctypes.c_int
        return int(games())
    except Exception as e:  # noqa: BLE001
        print("games: did not start: {}: {}".format(type(e).__name__, e))
        return 1


# ------------------------------------------------------------------ contract check (PC)
def check(root, out_path):
    """Code-only: per template, what a native view would use. No app run, no data read."""
    tdir = os.path.join(root, "app", "templates")
    if not os.path.isdir(tdir):
        print("ERROR: no app/templates under {}".format(root))
        return 2
    try:
        import jinja2
        from jinja2 import meta
        env = jinja2.Environment(loader=jinja2.FileSystemLoader(tdir))
        mode = "jinja2 {}".format(getattr(jinja2, "__version__", "?"))
    except Exception:
        env, meta, mode = None, None, "regex fallback (approximate: jinja2 not installed here)"
    names = []
    for dp, dn, fn in os.walk(tdir, followlinks=False):
        dn[:] = sorted(d for d in dn if not os.path.islink(os.path.join(dp, d)))
        for f in sorted(fn):
            if f.lower().endswith((".html", ".htm", ".j2", ".jinja", ".jinja2")):
                names.append(os.path.relpath(os.path.join(dp, f), tdir).replace(os.sep, "/"))
    rows = []
    for name in names:
        src = open(os.path.join(tdir, name), encoding="utf-8", errors="replace").read()
        if env is not None:
            try:
                used = sorted(meta.find_undeclared_variables(env.parse(src)))
            except Exception as e:
                used = sorted(regex_template_vars(src)) + ["(jinja parse: {})".format(type(e).__name__)]
        else:
            used = sorted(regex_template_vars(src))
        secret = [u for u in used if _hidden(u, None)]
        kind = "builder" if name in _BUILDERS else ("door" if DOOR_TEMPLATE.search(name) else "auto")
        regions = ["{} every {:g}s".format(r["go"], r["every"]) for r in regions_in_source(src)]
        parent = re.search(r"{%-?\s*extends\s+[\"']([^\"']+)[\"']", src)
        rows.append((name, kind, parent.group(1) if parent else "-", ", ".join(u for u in used if u not in secret) or "-",
                     ", ".join(secret) or "-", "; ".join(regions) or "-"))
    lines = ["# Views report", "",
             "Code-only check of `app/templates` under `{}` ({}).".format(root, mode), "",
             "Kind: door = native PIN screen; auto = automatic native screen from the variables the template uses; "
             "builder = hand-built native screen. Hidden = names that never leave the server.", "",
             "| Template | Kind | Extends | Variables used | Hidden | Polled regions |",
             "| --- | --- | --- | --- | --- | --- |"]
    for r in rows:
        lines.append("| " + " | ".join(str(c).replace("|", "\\|") for c in r) + " |")
    doors = [r[0] for r in rows if r[1] == "door"]
    lines += ["", "Templates: {}. Door candidates: {}.".format(len(rows), ", ".join(doors) or "none found"), ""]
    for d in doors:
        ep = door_endpoint(open(os.path.join(tdir, d), encoding="utf-8", errors="replace").read())
        lines.append("Door {} posts the PIN to: {}".format(d, "{} (field {}, {})".format(*ep) if ep else
                                                           "not found in its script; the native door uses /api/room/office/unlock"))
    with open(out_path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines))
    print("templates {} . door candidates {} . mode {}".format(len(rows), len(doors), mode))
    for d in doors:
        ep = door_endpoint(open(os.path.join(tdir, d), encoding="utf-8", errors="replace").read())
        print("door {} posts to {}".format(d, "{} (field {}, {})".format(*ep) if ep else "(not found; default /api/room/office/unlock)"))
    print("REPORT {}".format(out_path))
    return 0


# ------------------------------------------------------------------ import
if __name__ == "__main__" and sys.argv[1:2] == ["games"]:
    sys.exit(run_games())
install()
_register_pages()
_pages_page()
if __name__ != "__main__":
    try:
        start_client()
    except Exception:
        pass

if __name__ == "__main__":
    if "--check" in sys.argv:
        i = sys.argv.index("--check")
        if i + 1 >= len(sys.argv) or sys.argv[i + 1].startswith("--"):
            print("usage: python3 hom3os_screens.py --check APP_SOURCE_TREE [--out REPORT.md]")
            sys.exit(2)
        root = sys.argv[i + 1]
        out = os.path.join(os.path.expanduser("~"), "views_report-{}.md".format(time.strftime("%Y%m%d-%H%M%S")))
        if "--out" in sys.argv:
            out = sys.argv[sys.argv.index("--out") + 1]
        if os.path.abspath(out).startswith(os.path.abspath(root) + os.sep):
            print("ERROR: refusing to write inside the app tree: {}".format(out))
            sys.exit(2)
        sys.exit(check(root, out))
    print(__doc__)
