#!/usr/bin/env python3
"""TLS interop: the engine's own TLS client against OpenSSL (Python's ssl module) on this PC.
    python3 tools/tlscheck.py client/target/release/hom3nfe CERTFOLDER
Each case starts a local TLS server with the test certificates (tools/mkwebfixtures.sh), and
the engine connects (hom3nfe tls ADDR NAME [SUITES] [NOW]), fetches /, and prints what was
settled. Nothing leaves this PC: every server is on 127.0.0.1."""
import hashlib, os, socket, ssl, subprocess, sys, threading, time

BIN, FIX = sys.argv[1], sys.argv[2]
RESULTS = []
BIG = bytes((i * 31 + 7) & 255 for i in range(700_000))


def body_for(name):
    if name == "big":
        return BIG
    return b"hello from other\n" if name == "other" else ("hello from %s\n" % name).encode()


class OtherServer:
    """A server in its own Python, with OpenSSL told which key exchange groups it allows
    (OPENSSL_CONF), so it must ask the engine to start over with another key share."""

    def __init__(self, chain, key, groups, maxv):
        import tempfile
        self.dir = tempfile.mkdtemp(prefix="hom3tls")
        conf = os.path.join(self.dir, "openssl.cnf")
        with open(conf, "w") as f:
            f.write("openssl_conf = c\n[c]\nssl_conf = s\n[s]\nsystem_default = d\n[d]\nGroups = %s\n" % groups)
        portfile = os.path.join(self.dir, "port")
        code = ("import socket,ssl,sys\n"
                "ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);ctx.load_cert_chain(sys.argv[1],sys.argv[2])\n"
                "ctx.maximum_version=getattr(ssl.TLSVersion,sys.argv[4])\n"
                "s=socket.socket();s.bind(('127.0.0.1',0));s.listen(2)\n"
                "open(sys.argv[3],'w').write(str(s.getsockname()[1]))\n"
                "while True:\n"
                " r,_=s.accept()\n"
                " try:\n"
                "  c=ctx.wrap_socket(r,server_side=True);d=b''\n"
                "  while b'\\r\\n\\r\\n' not in d:\n"
                "   g=c.recv(4096)\n"
                "   if not g: break\n"
                "   d+=g\n"
                "  b=b'hello from other\\n';c.sendall(b'HTTP/1.1 200 OK\\r\\nContent-Length: %d\\r\\nConnection: close\\r\\n\\r\\n'%len(b)+b);c.close()\n"
                " except Exception as e:\n"
                "  r.close()\n")
        env = dict(os.environ, OPENSSL_CONF=conf)
        self.proc = subprocess.Popen([sys.executable, "-I", "-c", code, os.path.join(FIX, chain), os.path.join(FIX, key), portfile, maxv], env=env)
        self.port, self.error = 0, ""
        for _ in range(100):
            if os.path.exists(portfile) and open(portfile).read().strip():
                self.port = int(open(portfile).read())
                break
            time.sleep(0.05)

    def close(self):
        self.proc.kill()


class Server:
    def __init__(self, chain, key, minv=None, maxv=None, ciphers=None, verify=None, body="small"):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(os.path.join(FIX, chain), os.path.join(FIX, key))
        if minv:
            ctx.minimum_version = minv
        if maxv:
            ctx.maximum_version = maxv
        if ciphers:
            ctx.set_ciphers(ciphers)
        if verify:
            ctx.verify_mode = verify
            ctx.load_verify_locations(os.path.join(FIX, "roots.pem"))
        self.ctx, self.body = ctx, body_for(body)
        self.sock = socket.socket()
        self.sock.bind(("127.0.0.1", 0))
        self.sock.listen(4)
        self.port = self.sock.getsockname()[1]
        self.error = ""
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            try:
                raw, _ = self.sock.accept()
            except OSError:
                return
            try:
                raw.settimeout(10)
                c = self.ctx.wrap_socket(raw, server_side=True)
                data = b""
                while b"\r\n\r\n" not in data:
                    got = c.recv(4096)
                    if not got:
                        break
                    data += got
                head = b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n" % len(self.body)
                c.sendall(head + self.body)
                try:
                    c.unwrap()
                except Exception:
                    pass
                c.close()
            except Exception as e:  # noqa: BLE001
                self.error = str(e)[:120]
                try:
                    raw.close()
                except Exception:
                    pass

    def close(self):
        self.sock.close()


def run(label, srv, name, suites="-", now=None, want="OK", want_text="", body="small", groups=None):
    args = [BIN, "tls", "127.0.0.1:%d" % srv.port, name, suites] + ([str(now)] if now else [])
    env = dict(os.environ, HOM3_WEB_ROOTS=os.path.join(FIX, "roots.pem"))
    if groups:
        env["HOM3_TLS_GROUPS"] = groups
    try:
        out = subprocess.run(args, capture_output=True, text=True, timeout=30, env=env).stdout.strip()
    except subprocess.TimeoutExpired:
        out = "ERR timed out"
    line = out.splitlines()[-1] if out else "(nothing)"
    good = line.startswith(want) and want_text in line
    if good and want == "OK":
        digest = hashlib.sha256(body_for(body)).hexdigest()
        good = digest in line
    RESULTS.append(good)
    print(("ok   " if good else "FAIL ") + label + ": " + line[:200] + ("" if good or not srv.error else "   (server: %s)" % srv.error))


def main():
    T13, T12 = ssl.TLSVersion.TLSv1_3, ssl.TLSVersion.TLSv1_2
    year_2050 = 2524608000
    s = Server("leafR.pem", "leafR.key", minv=T13)
    run("1.3 RSA, ChaCha20-Poly1305", s, "site.test", "1303", want_text="TLS 1.3 TLS_CHACHA20_POLY1305_SHA256")
    run("1.3 RSA, AES-128-GCM", s, "site.test", "1301", want_text="TLS_AES_128_GCM_SHA256")
    run("1.3 RSA, AES-256-GCM", s, "site.test", "1302", want_text="TLS_AES_256_GCM_SHA384")
    run("1.3 wildcard name", s, "www.site.test", want_text="TLS 1.3")
    run("1.3 a name the certificate does not give", s, "other.test", want="ERR", want_text="is for")
    run("1.3 at a time the certificate has expired", s, "site.test", now=year_2050, want="ERR", want_text="expired")
    s.close()
    s = Server("chainE.pem", "leafE.key", minv=T13)
    run("1.3 P-256 leaf through an issuer", s, "ec.site.test", want_text="TLS 1.3")
    s.close()
    s = Server("chainM.pem", "leafM.key", minv=T13)
    run("1.3 P-384 leaf, RSA root", s, "mixed.site.test", want_text="TLS 1.3")
    s.close()
    s = Server("leafP.pem", "leafP.key", minv=T13)
    run("1.3 certificate signed with RSA-PSS", s, "pss.site.test", want_text="TLS 1.3")
    s.close()
    s = Server("leafE.pem", "leafE.key", minv=T13)
    run("1.3 issuer left out by the server", s, "ec.site.test", want="ERR", want_text="does not trust")
    s.close()
    s = Server("leafX.pem", "leafX.key", minv=T13)
    run("1.3 a root this device does not trust", s, "rogue.site.test", want="ERR", want_text="does not trust")
    s.close()
    s = Server("leafR.pem", "leafR.key", minv=T13, verify=ssl.CERT_OPTIONAL, body="big")
    run("1.3 the server asks for a client certificate; 700 kB answer", s, "site.test", want_text="TLS 1.3", body="big")
    s.close()
    for suite, label in (("ECDHE-RSA-CHACHA20-POLY1305", "ChaCha20-Poly1305"), ("ECDHE-RSA-AES128-GCM-SHA256", "AES-128-GCM"), ("ECDHE-RSA-AES256-GCM-SHA384", "AES-256-GCM")):
        s = Server("leafR.pem", "leafR.key", maxv=T12, ciphers=suite)
        run("1.2 RSA, " + label, s, "site.test", want_text="TLS 1.2 " + suite)
        s.close()
    for suite, label in (("ECDHE-ECDSA-CHACHA20-POLY1305", "ChaCha20-Poly1305"), ("ECDHE-ECDSA-AES128-GCM-SHA256", "AES-128-GCM"), ("ECDHE-ECDSA-AES256-GCM-SHA384", "AES-256-GCM")):
        s = Server("chainE.pem", "leafE.key", maxv=T12, ciphers=suite)
        run("1.2 ECDSA, " + label, s, "ec.site.test", want_text="TLS 1.2 " + suite)
        s.close()
    s = Server("chainM.pem", "leafM.key", maxv=T12, ciphers="ECDHE-ECDSA-AES256-GCM-SHA384", body="big")
    run("1.2 P-384 leaf; 700 kB answer", s, "mixed.site.test", want_text="TLS 1.2", body="big")
    s.close()
    s = Server("leafR.pem", "leafR.key", maxv=T12, ciphers="ECDHE-RSA-AES128-GCM-SHA256", verify=ssl.CERT_OPTIONAL)
    run("1.2 the server asks for a client certificate", s, "site.test", want_text="TLS 1.2")
    s.close()
    s = Server("leafR.pem", "leafR.key", maxv=T12, ciphers="ECDHE-RSA-AES128-GCM-SHA256")
    run("1.2 a name the certificate does not give", s, "other.test", want="ERR", want_text="is for")
    s.close()
    try:
        s = Server("leafR.pem", "leafR.key", minv=ssl.TLSVersion.TLSv1_1, maxv=ssl.TLSVersion.TLSv1_1)
        run("a server that speaks only TLS 1.1 is refused", s, "site.test", want="ERR")
        s.close()
    except (ValueError, ssl.SSLError):
        RESULTS.append(True)
        print("ok   a server that speaks only TLS 1.1: this OpenSSL will not even offer it")
    # the other key exchange groups: forced by the engine's offer, then by the server's choice
    s = Server("leafR.pem", "leafR.key", minv=T13)
    run("1.3 P-256 key exchange", s, "site.test", groups="0017", want_text="P-256")
    run("1.3 P-384 key exchange", s, "site.test", groups="0018", want_text="P-384")
    s.close()
    s = Server("chainE.pem", "leafE.key", maxv=T12, ciphers="ECDHE-ECDSA-AES128-GCM-SHA256")
    run("1.2 P-256 key exchange", s, "ec.site.test", groups="0017", want_text="P-256")
    s.close()
    s = OtherServer("leafR.pem", "leafR.key", "P-256", "TLSv1_3")
    if s.port:
        run("1.3 the server asks to start over with P-256 (HelloRetryRequest)", s, "site.test", want_text="P-256", body="other")
    else:
        RESULTS.append(False)
        print("FAIL a server in its own Python did not start")
    s.close()
    s = OtherServer("chainM.pem", "leafM.key", "P-384", "TLSv1_2")
    if s.port:
        run("1.2 the server chooses P-384 key exchange", s, "mixed.site.test", want_text="P-384", body="other")
    else:
        RESULTS.append(False)
        print("FAIL a server in its own Python did not start")
    s.close()
    bad = RESULTS.count(False)
    print(("TLS PASS (%d connections against OpenSSL %s)" % (len(RESULTS), ssl.OPENSSL_VERSION.split()[1])) if not bad else ("TLS FAIL (%d of %d)" % (bad, len(RESULTS))))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
