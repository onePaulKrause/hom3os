"""The engine's gap map: everything in the app's pages that the native engine drops, approximates
or cannot run, counted over every page and ranked by how many pages it touches, each gap with
whose it is to close (the engine's, or the app's by making the page declarative). What the engine
supports is read from the server module's own code, not kept by hand here.

Also: template resolution ({% extends %} layouts and {% include %} partials, textually), so the
sweep sees each page with what the board's rendered page carries.

Used by tools/templates_check.py; the full list goes to ~/engine-inventory.txt.
Read only: nothing in the app's source tree is written."""
import os
import re

EXT_RE = re.compile(r"""{%-?\s*extends\s+["']([^"']+)["']\s*-?%}""")
INC_RE = re.compile(r"""{%-?\s*include\s+["']([^"']+)["'][^%]*-?%}""")
BLOCK_RE = re.compile(r"""{%-?\s*block\s+(\w+)\s*-?%}(.*?){%-?\s*endblock(?:\s+\w+)?\s*-?%}""", re.S)


def template_roots(pages):
    """The folders templates are named from (each path up to its 'templates' folder)."""
    roots = []
    for p in pages:
        parts = p.split(os.sep)
        if "templates" in parts:
            i = len(parts) - 1 - parts[::-1].index("templates")
            r = os.sep.join(parts[:i + 1])
            if r not in roots:
                roots.append(r)
    return roots


def _find(name, roots):
    for r in roots:
        p = os.path.join(r, name)
        if os.path.isfile(p):
            return p
    return None


def resolve(path, roots, depth=0):
    """A template's text with its layout's blocks filled and its includes inlined."""
    try:
        text = open(path, encoding="utf-8", errors="replace").read()
    except OSError:
        return ""
    return resolve_text(text, roots, depth)


def resolve_text(text, roots, depth=0):
    if depth > 6:
        return text
    m = EXT_RE.search(text)
    if m:
        base = _find(m.group(1), roots)
        if base:
            child = {b.group(1): b.group(2) for b in BLOCK_RE.finditer(text)}
            try:
                btext = open(base, encoding="utf-8", errors="replace").read()
                btext = BLOCK_RE.sub(lambda b: child.get(b.group(1), b.group(2)), btext)
                text = resolve_text(btext, roots, depth + 1)
            except OSError:
                pass

    def inc(mm):
        p = _find(mm.group(1), roots)
        return resolve(p, roots, depth + 1) if p else ""
    return INC_RE.sub(inc, text)


# ---------------------------------------------------------------- what the engine supports

CSS_UNIVERSE = set("""
align-content align-items align-self animation animation-delay animation-duration animation-name
animation-iteration-count animation-timing-function appearance aspect-ratio backdrop-filter
background background-attachment background-clip background-color background-image background-position
background-repeat background-size border border-bottom border-bottom-color border-bottom-left-radius
border-bottom-right-radius border-bottom-width border-collapse border-color border-left border-left-color
border-left-width border-radius border-right border-right-color border-right-width border-spacing border-style
border-top border-top-color border-top-left-radius border-top-right-radius border-top-width border-width bottom
box-shadow box-sizing caret-color clear clip-path color column-count column-gap columns content cursor direction
display filter flex flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap float font font-family
font-feature-settings font-size font-style font-variant font-variant-numeric font-weight gap grid grid-area
grid-auto-columns grid-auto-flow grid-auto-rows grid-column grid-column-end grid-column-start grid-gap grid-row
grid-row-end grid-row-start grid-template grid-template-areas grid-template-columns grid-template-rows height hyphens
inset isolation justify-content justify-items justify-self left letter-spacing line-height list-style
list-style-type margin margin-bottom margin-left margin-right margin-top mask max-height max-width min-height
min-width mix-blend-mode object-fit object-position opacity order outline outline-offset overflow overflow-wrap
overflow-x overflow-y padding padding-bottom padding-left padding-right padding-top place-content place-items
place-self pointer-events position resize right row-gap scroll-behavior scroll-snap-type tab-size table-layout
text-align text-decoration text-indent text-overflow text-shadow text-transform top touch-action transform
transform-origin transition transition-delay transition-duration transition-property transition-timing-function
user-select vertical-align visibility white-space width will-change word-break word-spacing writing-mode z-index
""".split())

HX_SUPPORTED = {"hx-get", "hx-post", "hx-put", "hx-patch", "hx-delete", "hx-target", "hx-swap", "hx-trigger",
                "hx-vals", "hx-confirm"}
INPUT_SHOWN = {"", "text", "search", "email", "tel", "url", "password", "number", "checkbox", "radio", "file",
               "hidden", "submit", "button", "reset", "image"}
EXPECTED_DROPS = {"script", "style", "template", "noscript", "head", "title", "meta", "link"}
IMAGE_OK = {"png", "jpg", "jpeg"}
ACTION_KEYS = ("go", "post", "api", "send", "swap", "f", "gclick", "pick", "toggle", "sel", "key", "back")

# script behaviour the engine does not run: (label, owner, pattern)
SCRIPT_GAPS = [
    ("content built or changed by script (innerHTML, createElement, appendChild, textContent writes)", "app",
     r"\.innerHTML\s*=|\.outerHTML\s*=|insertAdjacentHTML|createElement\(|appendChild\(|replaceChildren\(|\.textContent\s*="),
    ("timers in script (setInterval, setTimeout)", "app", r"\bset(?:Interval|Timeout)\s*\("),
    ("live connections (WebSocket, EventSource)", "engine", r"\bnew\s+(?:WebSocket|EventSource)\b"),
    ("canvas drawing in 3D (WebGL)", "app", r"getContext\(\s*['\"](?:webgl2?|experimental-webgl)"),
    ("browser storage (localStorage, sessionStorage, IndexedDB)", "app", r"\b(?:localStorage|sessionStorage|indexedDB)\b"),
    ("sound in script (Web Audio, audio elements)", "app", r"AudioContext|webkitAudioContext|new\s+Audio\("),
    ("camera, microphone and speech in script", "engine", r"getUserMedia|MediaRecorder|speechSynthesis|SpeechRecognition"),
    ("navigation by script (location, window.open, history)", "app",
     r"location\.(?:href|assign|replace)|window\.open\(|history\.(?:push|replace)State"),
    ("script modules and dynamic imports", "app", r"""type=["']module["']|\bimport\s*\("""),
    ("dialogs by script (alert, confirm, prompt)", "app", r"\b(?:alert|confirm|prompt)\s*\("),
    ("drag and drop", "engine", r"""['"](?:drag(?:start|over|enter|leave)?|drop)['"]|ondrop|ondragover|draggable"""),
    ("animation frames", "app", r"requestAnimationFrame\("),
]


def _supported_css(server_src):
    names = set(re.findall(r"""["']([a-z]+(?:-[a-z]+)*)["']""", server_src))
    return CSS_UNIVERSE & names


def _supported_funcs(server_src):
    return {f for f in ("var", "calc", "clamp", "min", "max", "env", "rgb", "rgba", "hsl", "hsla", "linear-gradient",
                        "radial-gradient", "url") if ("%s(" % f) in server_src}


# ---------------------------------------------------------------- the measurement

class Map:
    def __init__(self, server_src):
        self.css_ok = _supported_css(server_src)
        self.fn_ok = _supported_funcs(server_src)
        self.gaps = {}   # (label, owner) -> {"pages": set, "n": count}
        self.pages = 0

    def add(self, label, owner, page, n=1):
        g = self.gaps.setdefault((label, owner), {"pages": set(), "n": 0})
        g["pages"].add(page)
        g["n"] += n

    def page(self, v, rel, html, tree, scripts_text, css_text):
        self.pages += 1
        t = v._Tree()
        try:
            t.feed(html)
            t.close()
        except Exception:  # noqa: BLE001
            self.add("pages the engine could not read at all", "engine", rel)
            return
        # elements
        for n in v._walk(t.root):
            tag = n.tag
            if tag == "svg" and hasattr(v._Conv, "svg_node"):
                # inline icons are drawn; one with nothing of its own to draw (a sprite by <use>) is not
                if not any(k.tag in getattr(v, "SVG_DRAWN", ()) for k in v._walk(n)):
                    self.add("<svg> sprite references (<use>) not shown", "engine", rel)
            elif tag in v.DROP and tag not in EXPECTED_DROPS:
                self.add("<%s> not shown" % tag, "engine", rel)
            elif tag in ("dialog", "details", "progress", "meter", "picture", "datalist", "output", "marquee"):
                self.add("<%s> shown only as plain content" % tag, "engine", rel)
            if tag == "input":
                typ = (n.a.get("type") or "").lower()
                if typ not in INPUT_SHOWN:
                    self.add("input type=%s shown as a text field" % typ, "engine", rel)
            if tag == "select" and "multiple" in n.a:
                self.add("multiple-choice select shown as single", "engine", rel)
            for k in n.a:
                kk = k[5:] if k.startswith("data-hx-") else k
                if kk.startswith("hx-") and kk not in HX_SUPPORTED:
                    self.add("HTMX %s not read" % kk, "engine", rel)
                if k.startswith("on") and len(k) > 2 and k[2:].isalpha():
                    self.add("inline handlers (on%s=...)" % ("click" if k == "onclick" else "*"), "app", rel)
            if tag == "img":
                ext = (n.a.get("src") or "").split("?")[0].rsplit(".", 1)[-1].lower()
                if ext and ext not in IMAGE_OK and "{{" not in (n.a.get("src") or ""):
                    self.add("images in %s (PNG and JPEG are drawn)" % ext, "engine", rel)
            if tag == "script" and n.a.get("src") and re.match(r"(?i)^(https?:)?//", n.a.get("src")):
                self.add("scripts from another host (never loaded on HOM3OS)", "app", rel)
            if tag == "link" and re.match(r"(?i)^(https?:)?//", n.a.get("href") or "") and "stylesheet" in (n.a.get("rel") or ""):
                self.add("stylesheets from another host (never loaded on HOM3OS)", "app", rel)
        # behaviour in script
        for label, owner, pat in SCRIPT_GAPS:
            hits = len(re.findall(pat, scripts_text))
            if hits:
                self.add(label, owner, rel, hits)
        # what the engine made of it
        if tree is None:
            self.add("pages with too little native content (they fall back to a data view)", "engine", rel)
        else:
            dead = 0
            for n in v._walk_nodes(tree):
                if n.get("t") == "button" and not any(n.get(k) for k in ACTION_KEYS) and n.get("s") == "dim":
                    dead += 1
            if dead:
                self.add("buttons that do nothing natively (wired only by script)", "app", rel, dead)
        # CSS
        props = set()
        for m in re.finditer(r"(?<![\w-])(-?[a-z][a-z-]*)\s*:", re.sub(r"/\*.*?\*/", "", css_text, flags=re.S)):
            props.add(m.group(1))
        for p in sorted(props):
            if p.startswith("-"):
                continue
            if p in CSS_UNIVERSE and p not in self.css_ok:
                self.add("CSS %s ignored" % p, "engine", rel)
        for at in ("keyframes", "font-face", "supports", "import", "container"):
            if re.search(r"@%s\b" % at, css_text) and at not in ("font-face",):
                self.add("CSS @%s ignored" % at, "engine", rel)
        if re.search(r"@font-face", css_text):
            self.add("page fonts (@font-face): the engine draws its own fonts", "engine", rel)
        for fn in ("calc", "clamp", "min", "max", "env", "var"):
            if re.search(r"(?<![\w-])%s\(" % fn, css_text) and fn not in self.fn_ok:
                self.add("CSS %s() ignored" % fn, "engine", rel)

    def ranked(self):
        rows = []
        for (label, owner), g in self.gaps.items():
            rows.append((len(g["pages"]), g["n"], label, owner, sorted(g["pages"])))
        rows.sort(key=lambda r: (-r[0], -r[1], r[2]))
        return rows

    def write(self, path):
        rows = self.ranked()
        with open(path, "w", encoding="utf-8") as fh:
            fh.write("The engine's gap map: %d gaps over %d pages, ranked by pages touched.\n" % (len(rows), self.pages))
            fh.write("pages  count  owner   gap\n")
            for np, n, label, owner, pages in rows:
                fh.write("%5d  %5d  %-6s  %s\n" % (np, n, owner, label))
                fh.write("              %s\n" % ", ".join(pages[:40] + (["..."] if len(pages) > 40 else [])))
        return rows


def page_css(v, html, static):
    """A page's CSS: its <style> blocks, its style attributes, its own linked stylesheets."""
    out = []
    t = v._Tree()
    try:
        t.feed(html)
        t.close()
    except Exception:  # noqa: BLE001
        return ""
    for n in v._walk(t.root):
        if n.tag == "style":
            out.append("".join(k for k in n.kids if isinstance(k, str)))
        if n.a.get("style"):
            out.append("x{%s}" % n.a.get("style"))
        if n.tag == "link" and "stylesheet" in (n.a.get("rel") or ""):
            href = (n.a.get("href") or "").split("?")[0]
            for prefix, d in static:
                if href.startswith(prefix + "/"):
                    p = os.path.join(d, href[len(prefix) + 1:])
                    if os.path.isfile(p):
                        try:
                            out.append(open(p, encoding="utf-8", errors="replace").read()[:512 * 1024])
                        except OSError:
                            pass
                    break
    return "\n".join(out)
