#!/usr/bin/env python3
"""Test web sites for the web window's checks, on this PC only (127.0.0.1):
    python3 tools/websrv.py PORTFILE CERTFOLDER
an https site (site.test, with the test certificate tools/mkwebfixtures.sh made) and an http
one (plain.test); their two ports are written to PORTFILE as "HTTPS HTTP". The engine reaches
them under those names through HOM3_WEB_HOSTS. Pages with a stylesheet that imports another, a
background image and a picture; links, forms (GET and POST, every kind of field), a redirect, a
page sent packed (gzip), one in chunks, a meta refresh, a cookie, a file to download, a 404."""
import gzip, hashlib, os, socket, ssl, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl, urlsplit

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# the pictures of /many: how many are being sent at this moment, the most at once, how many in
# all, and over how many connections (what /stats reports)
PICS = {"now": 0, "most": 0, "served": 0, "conns": set()}
PICS_LOCK = threading.Lock()
FIX = os.path.join(ROOT, "fixtures")
FILE = bytes((i * 7 + 13) & 255 for i in range(100_000))


def page(title, body, head=""):
    return ("<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>%s</title>%s</head><body>%s</body></html>" % (title, head, body)).encode()


INDEX = page(
    "HOM3 test site",
    "<h1>HOM3 test site</h1><div class=\"box\">A box with a background</div>"
    "<p class=\"more\">Styled by an imported sheet.</p><img src=\"/logo.png\" alt=\"logo\" width=\"240\" height=\"160\">"
    "<ul><li><a href=\"/second\">Second page</a></li><li><a href=\"form\">Forms</a></li><li><a href=\"/file.bin\">The file</a></li>"
    "<li><a href=\"/redirect\">Redirected</a></li><li><a href=\"/gz\">Packed page</a></li><li><a href=\"/chunked\">Chunked page</a></li>"
    "<li><a href=\"/refresh\">Refreshing page</a></li><li><a href=\"http://plain.test/\">The plain site</a></li>"
    "<li><a href=\"javascript:alert(1)\">A script link</a></li></ul><script>document.body.innerHTML = 'scripts ran';</script>",
    "<link rel=\"stylesheet\" href=\"/style.css\">",
)

FORMS = page(
    "Forms",
    "<h1>Forms</h1><form action=\"/got\" method=\"get\"><label>Name <input type=\"text\" name=\"name\" value=\"\"></label>"
    "<label><input type=\"checkbox\" name=\"fast\" value=\"yes\"> Fast</label>"
    "<label><input type=\"radio\" name=\"color\" value=\"red\" checked> Red</label>"
    "<label><input type=\"radio\" name=\"color\" value=\"blue\"> Blue</label>"
    "<select name=\"size\"><option value=\"S\">S</option><option value=\"M\" selected>M</option><option value=\"L\">L</option></select>"
    "<button type=\"submit\" name=\"go\" value=\"search\">Search</button></form>"
    "<form action=\"/posted\" method=\"post\"><input type=\"hidden\" name=\"csrf\" value=\"abc\">"
    "<textarea name=\"note\">first</textarea><input type=\"password\" name=\"secret\" value=\"\"><input type=\"submit\" value=\"Post it\"></form>",
)


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def send(self, code, body, ctype="text/html; charset=utf-8", headers=()):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in headers:
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def https(self):
        return isinstance(self.connection, ssl.SSLSocket)

    def do_GET(self):
        u = urlsplit(self.path)
        p = u.path
        if p == "/":
            secure = "; Secure" if self.https() else ""
            return self.send(200, INDEX, headers=[("Set-Cookie", "seen=1; Path=/" + secure), ("Set-Cookie", "evil=1; Domain=test; Path=/")])
        if p == "/style.css":
            css = b"@import url(\"more.css\");\nbody { background: #f2f7ff } h1 { color: #1f6fd6 } .box { background: url(img/dot.png); padding: 20px }\n"
            return self.send(200, css, "text/css")
        if p == "/more.css":
            return self.send(200, b"p.more { color: #c53049 }\n", "text/css")
        if p == "/logo.png":
            return self.send(200, open(os.path.join(FIX, "images", "sample.png"), "rb").read(), "image/png")
        if p == "/img/dot.png":
            return self.send(200, open(os.path.join(FIX, "images", "wide.png"), "rb").read(), "image/png")
        if p == "/many":
            # a page of many pictures, each answered after a delay (a far server): ?n=40&ms=150
            q = dict(parse_qsl(u.query))
            n, ms = max(1, min(200, int(q.get("n", "40")))), max(0, min(2000, int(q.get("ms", "150"))))
            with PICS_LOCK:
                PICS.update(now=0, most=0, served=0, conns=set())
            imgs = "".join("<img src=\"/pic/%d.png?ms=%d\" width=\"48\" height=\"32\" alt=\"\">" % (i, ms) for i in range(n))
            return self.send(200, page("Many pictures", "<h1>Many pictures</h1><p>%d pictures, each %d ms away.</p>%s" % (n, ms, imgs)))
        if p.startswith("/pic/"):
            with PICS_LOCK:
                PICS["now"] += 1
                PICS["most"] = max(PICS["most"], PICS["now"])
                PICS["conns"].add(self.client_address[1])
            try:
                ms = int(dict(parse_qsl(u.query)).get("ms", "0"))
                threading.Event().wait(max(0, min(2000, ms)) / 1000.0)
                body = open(os.path.join(FIX, "images", "sample.png"), "rb").read()
            finally:
                with PICS_LOCK:
                    PICS["now"] -= 1
                    PICS["served"] += 1
            return self.send(200, body, "image/png")
        if p == "/stats":
            with PICS_LOCK:
                line = "pictures served: %d; most at once: %d; over %d connections" % (PICS["served"], PICS["most"], len(PICS["conns"]))
            return self.send(200, page("Stats", "<p>%s</p>" % line))
        if p == "/second":
            ck = self.headers.get("Cookie", "") or "none"
            return self.send(200, page("Second page", "<h1>Second page</h1><p>This is the second page.</p><p>Cookies sent: %s</p><p><a href=\"/\">Home</a></p>" % ck))
        if p == "/form":
            return self.send(200, FORMS)
        if p == "/mixed":
            # an encrypted page whose picture and stylesheet name plain http addresses: asked
            # for over https (the plain site has none there), never in the clear
            return self.send(200, page("Mixed page", "<h1>Mixed page</h1><img src=\"http://plain.test/logo.png\" width=\"60\" height=\"40\">",
                                       "<link rel=\"stylesheet\" href=\"http://plain.test/style.css\">"))
        if p == "/login":
            # a password form on a plain http page
            return self.send(200, page("Sign in", "<h1>Sign in</h1><form action=\"/signed\" method=\"post\"><input type=\"password\" name=\"pw\"><button>Sign in</button></form>"))
        if p == "/login-get":
            # a password form that sends its password in the address (GET)
            return self.send(200, page("Sign in by address", "<h1>Sign in by address</h1><form action=\"/signed-get\" method=\"get\"><input type=\"password\" name=\"pw\"><button>Send by address</button></form>"))
        if p == "/signed-get":
            return self.send(200, page("Came by address", "<h1>Came by address</h1><p>The address carried a password field: %s.</p>" % ("yes" if "pw=" in (u.query or "") else "no")))
        if p == "/scriptish":
            # tags named like scripts, the engine's own markings, handlers: none may reach the
            # app's page runtime (it never starts in the window)
            return self.send(200, page("Scriptish", "<script-x></script-x><scriptx>x</scriptx><p>Scriptish page</p>"
                             "<div data-j=\"5\" data-cv=\"9\" data-h3='{\"t\":\"link\",\"go\":\"/\"}' onclick=\"fetch('/x')\">tap here</div>"))
        if p == "/got":
            q = sorted(parse_qsl(u.query, keep_blank_values=True))
            return self.send(200, page("Got", "<p>you sent %s</p>" % "&amp;".join("%s=%s" % kv for kv in q)))
        if p == "/posted-ok":
            q = sorted(parse_qsl(u.query, keep_blank_values=True))
            return self.send(200, page("Posted", "<p>posted %s</p>" % "&amp;".join("%s=%s" % kv for kv in q)))
        if p == "/redirect":
            return self.send(302, b"", headers=[("Location", "/second")])
        if p == "/gz":
            data = gzip.compress(page("Packed", "<p>This page came packed and was unpacked.</p>"))
            return self.send(200, data, headers=[("Content-Encoding", "gzip")])
        if p == "/chunked":
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in (b"<html><body><p>Chunks joined: ", b"one ", b"two ", b"three</p></body></html>"):
                self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            self.wfile.write(b"0\r\n\r\n")
            return
        if p == "/refresh":
            return self.send(200, page("Refresh", "<p>Moving on...</p>", "<meta http-equiv=\"refresh\" content=\"0; url=/second\">"))
        if p == "/file.bin":
            return self.send(200, FILE, "application/octet-stream", [("Content-Disposition", "attachment; filename=\"file.bin\"")])
        return self.send(404, page("Not found", "<p>No page here (404).</p>"))

    def do_POST(self):
        u = urlsplit(self.path)
        n = int(self.headers.get("Content-Length", "0") or 0)
        raw = self.rfile.read(n).decode("utf-8", "replace")
        if u.path == "/signed":
            got = dict(parse_qsl(raw, keep_blank_values=True))
            return self.send(200, page("Signed in", "<h1>Signed in</h1><p>A password of %d characters came.</p>" % len(got.get("pw", ""))))
        if u.path == "/posted":
            ok = self.headers.get("Content-Type", "").startswith("application/x-www-form-urlencoded")
            pairs = sorted(parse_qsl(raw, keep_blank_values=True)) if ok else [("not", "a form")]
            from urllib.parse import urlencode
            return self.send(303, b"", headers=[("Location", "/posted-ok?" + urlencode(pairs))])
        return self.send(404, page("Not found", "<p>No page here (404).</p>"))


def main():
    out, certs = sys.argv[1], sys.argv[2]
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(os.path.join(certs, "leafR.pem"), os.path.join(certs, "leafR.key"))
    s1 = ThreadingHTTPServer(("127.0.0.1", 0), H)
    s1.socket = ctx.wrap_socket(s1.socket, server_side=True)
    s2 = ThreadingHTTPServer(("127.0.0.1", 0), H)
    for s in (s1, s2):
        threading.Thread(target=s.serve_forever, daemon=True).start()
    with open(out + ".tmp", "w") as f:
        f.write("%d %d\n" % (s1.server_address[1], s2.server_address[1]))
    os.replace(out + ".tmp", out)
    print("websrv: https %d, http %d; the file's sha256 %s" % (s1.server_address[1], s2.server_address[1], hashlib.sha256(FILE).hexdigest()), flush=True)
    threading.Event().wait()


if __name__ == "__main__":
    main()
